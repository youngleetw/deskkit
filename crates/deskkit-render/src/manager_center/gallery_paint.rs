//! 小工具庫分頁與設定頁預覽的 Direct2D 繪製（版面計算在 [`super::gallery`]）。
//!
//! - 頁首（標題、狀態訊息與搜尋欄）固定不捲動，下方的清單捲動並裁在搜尋欄下緣。
//! - 每個套件一個區塊：圖示、名稱、一句說明、「設定…」與（已在桌面時）「從桌面移除」，
//!   下方是每個支援尺寸的實際縮圖（宿主以獨立沙盒實例離屏渲染）；縮圖完成前畫骨架佔位框。
//! - 已在桌面的尺寸：強調色外框、右上角勾選徽章與強調色的尺寸名稱（不只靠顏色）。

#![allow(unsafe_code)]

use std::time::Instant;

use deskkit_common::{
    CARD_CORNER_RADIUS_DIP, ColorRgba, ThemeMode, WidgetSize,
    family::registry::{FAMILY_OTHER, family_by_id},
    hsl_to_rgba, resolve_category_descriptor,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
    D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_ROUNDED_RECT, ID2D1Bitmap1,
    ID2D1DeviceContext,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::Vector2;

use super::a11y::InfoZone;
use super::gallery::{
    self, GalleryItem, GalleryLayout, THUMB_LABEL_GAP, THUMB_LABEL_H, THUMB_SCALE, ThumbKey,
    ThumbLookup, ThumbState,
};
use super::{
    ButtonKind, CARD_PAD, GROUP_GAP, HitId, HitZone, MANAGER_TAB_GALLERY, ManagerColors,
    ManagerUiState, ManagerWidgetEntry, PageCtx, SYS_NAV_LABELS, draw_ui_paragraph, draw_ui_text,
    draw_widget_badge, measure_ui_text, no_widget_enabled, paint_empty_state_card,
    paint_recovery_card, paint_welcome_card, solid, stroke_inset_rounded,
};
use crate::RenderError;
use crate::focus::FocusRect;

/// 頁首：搜尋欄相對於頁面頂端的位置與高度。
pub const SEARCH_OFFSET: f32 = 34.0;
/// 搜尋欄高度。
pub const SEARCH_H: f32 = 28.0;
/// 搜尋欄圓角。
pub const SEARCH_RADIUS: f32 = 7.0;
/// 搜尋欄聚焦外框的線寬（DIP；`FP-23`，原本 3 DIP 比 macOS 重）。
pub const SEARCH_RING_WIDTH: f32 = 2.0;
/// 搜尋欄左側放大鏡圖示佔用的寬度（原生 `EDIT` 從這裡開始）。
pub const SEARCH_TEXT_INSET_LEFT: f32 = 28.0;
/// 搜尋欄右側留白。
pub const SEARCH_TEXT_INSET_RIGHT: f32 = 10.0;
/// 類別膠囊高度（DIP）。
pub const CAT_PILL_H: f32 = 24.0;
/// 膠囊圓角半徑語彙（DIP）：對齊 Quiet Glass 膠囊語彙（M02④ 移交，12→14）——字型膠囊為
/// 28 DIP 全圓端（半徑＝高度/2＝14）。類別膠囊（24 DIP）繪製時以
/// `min(CAT_PILL_RADIUS, 高度/2)` 鉗制為全圓端膠囊；共用此常數的按下疊層
/// （`press_overlay_radius`）同樣以高度/2 鉗制，避免半徑超過高度一半。
pub const CAT_PILL_RADIUS: f32 = 14.0;
/// 類別膠囊水平／垂直間距（DIP；確保 `CompactOutset` 焦點環與高對比雙環絕不重疊）。
pub const CAT_PILL_GAP_X: f32 = 8.0;
/// 類別膠囊換列垂直間距（DIP）。
pub const CAT_PILL_GAP_Y: f32 = 8.0;
/// 搜尋欄下方的預設清單上緣偏移（搜尋欄底端＋間距）。
const LIST_OFFSET: f32 = SEARCH_OFFSET + SEARCH_H + 10.0;
/// 小工具庫清單在視窗中的預設上緣（未含進場位移）：清單內的項目在此之上被頁首遮住。
pub const GALLERY_LIST_TOP: f32 = 8.0 + LIST_OFFSET;
/// 清單頂端與第一個項目之間的距離。
const LIST_LEAD: f32 = 4.0;
/// 家族檢視各區段（返回列、標題、款式膠囊、款式區塊）之間的垂直間距（DIP）。
const FAM_SECTION_GAP: f32 = 12.0;
/// 家族檢視家族標題列高度（DIP）。
const FAM_TITLE_H: f32 = 24.0;
/// 家族檢視款式區塊標題列高度（DIP）。
const FAM_VAR_HEADER_H: f32 = 28.0;
/// 家族檢視單一已安裝個體列高度（DIP）。
const FAM_INST_ROW_H: f32 = 30.0;
/// 家族檢視提示文字列高度（DIP）。
const FAM_HINT_H: f32 = 20.0;
/// 搜尋欄的無障礙識別碼（焦點模型與原生欄位同步用）。
pub const SEARCH_KEY: &str = "gallery:search";

/// 這一幀需要的縮圖（繪製時記錄，排程器據此產生）。
#[derive(Debug, Clone, PartialEq)]
pub struct ThumbWant {
    /// 快取鍵
    pub key: ThumbKey,
    /// `ui.widgets` 的索引
    pub widget: usize,
    /// 尺寸
    pub size: WidgetSize,
    /// 相對於捲動視窗的位置（看得見的先做、較遠的不做）
    pub priority: gallery::ThumbPriority,
}

/// 高對比系統色攤平成數列（外觀摘要用）。
fn palette_floats(p: &super::HighContrastPalette) -> Vec<f32> {
    [
        p.window,
        p.window_text,
        p.highlight,
        p.highlight_text,
        p.gray_text,
        p.button_text,
        p.hot_light,
    ]
    .iter()
    .flat_map(|c| [c.r, c.g, c.b, c.a])
    .collect()
}

/// 縮圖產生時使用的高對比系統色（非高對比主題為 `None`）。
pub fn thumb_palette(ui: &ManagerUiState) -> Option<super::HighContrastPalette> {
    (ui.theme == ThemeMode::HighContrast).then(|| {
        ui.hc_palette
            .unwrap_or_else(super::HighContrastPalette::from_system)
    })
}

/// 某小工具某尺寸目前外觀的快取鍵（主題、色調、高對比系統色、設定、套件內容與像素密度）。
pub fn thumb_key(ui: &ManagerUiState, widget: usize, size: WidgetSize) -> Option<ThumbKey> {
    let entry = ui.widgets.get(widget)?;
    let palette = thumb_palette(ui).map(|p| palette_floats(&p));
    let tone = entry.tone_override.unwrap_or(ui.widget_tone);
    let eff_font = entry
        .font_override
        .as_deref()
        .unwrap_or(ui.widget_font.as_str());
    let fonts_sig = super::font_ui::imported_fonts_signature(&ui.imported_fonts);
    Some(ThumbKey {
        widget_id: entry.manifest.widget.id.clone(),
        instance: entry.instance_key.clone(),
        size,
        look: gallery::look_signature_with_font(
            ui.theme,
            tone,
            palette.as_deref(),
            eff_font,
            &fonts_sig,
        ),
        config: gallery::config_signature(&entry.config_values),
        content: entry.content_tag.clone(),
        density_milli: gallery::density_milli(ui.dpi_scale),
    })
}

/// 把半透明色 `over` 不透明合成到 `base` 上（維持 alpha=1.0：原生 `EDIT` 的底色契約）。
fn opaque_composite(base: ColorRgba, over: ColorRgba) -> ColorRgba {
    let a = over.a.clamp(0.0, 1.0);
    ColorRgba::new(
        base.r * (1.0 - a) + over.r * a,
        base.g * (1.0 - a) + over.g * a,
        base.b * (1.0 - a) + over.b * a,
        1.0,
    )
}

/// 搜尋欄的底色（不透明：原生 `EDIT` 的底色與它相同，兩者才看不出接縫）。
/// Elevated 玻璃語彙靜止態：`control_bg`（Dark 0.08／Light 0.12）合成於視窗底色。
pub fn search_fill(colors: &ManagerColors) -> ColorRgba {
    let base = colors.window_bg;
    if colors.high_contrast {
        return ColorRgba::new(base.r, base.g, base.b, 1.0);
    }
    opaque_composite(base, colors.control_bg)
}

/// 搜尋欄的懸停底色：同 [`search_fill`] 的不透明合成契約，改用 `control_hover`
/// （Dark 0.14／Light 0.22）——Elevated 三態（靜止 0.08／懸停 0.14／按下由全域
/// `paint_pressed_overlay` 疊加）的懸停態。高對比與 [`search_fill`] 相同（系統色）。
pub fn search_fill_hovered(colors: &ManagerColors) -> ColorRgba {
    let base = colors.window_bg;
    if colors.high_contrast {
        return ColorRgba::new(base.r, base.g, base.b, 1.0);
    }
    opaque_composite(base, colors.control_hover)
}

/// 搜尋欄內原生 `EDIT` 的範圍（DIP）：放大鏡右側到右緣留白，垂直置中、高度 `text_h`。
pub fn search_text_rect(field: FocusRect, text_h: f32) -> FocusRect {
    let top = field.top + ((field.height() - text_h) * 0.5).max(0.0);
    FocusRect::new(
        field.left + SEARCH_TEXT_INSET_LEFT,
        top,
        field.right - SEARCH_TEXT_INSET_RIGHT,
        top + text_h.min(field.height()),
    )
}

/// 縮圖卡片的圓角（與桌面卡片同比例縮小）。
fn thumb_radius() -> f32 {
    CARD_CORNER_RADIUS_DIP * THUMB_SCALE
}

/// 以 `center` 為圓心、半徑 `r` 的圓。
const fn circle(center: Vector2, r: f32) -> D2D1_ELLIPSE {
    D2D1_ELLIPSE {
        point: center,
        radiusX: r,
        radiusY: r,
    }
}

fn rect(r: FocusRect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// 確保縮圖已上傳成 GPU 位圖（上傳後即釋放 CPU 端像素）；沒有可用的影像時回傳 `None`。
fn bitmap_for(
    ctx: &ID2D1DeviceContext,
    ui: &mut ManagerUiState,
    key: &ThumbKey,
) -> Option<ID2D1Bitmap1> {
    if let Some(bmp) = ui.thumb_bitmaps.get(key) {
        return Some(bmp.clone());
    }
    let (width, height) = match ui.thumbs.lookup(key) {
        ThumbLookup::Exact(ThumbState::Ready(img)) => (img.width_px, img.height_px),
        _ => return None,
    };
    let pixels = ui.thumbs.pixels(key)?;
    let expected = usize::try_from(u64::from(width) * u64::from(height) * 4).ok()?;
    if width == 0 || height == 0 || pixels.len() < expected {
        return None;
    }
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        ..Default::default()
    };
    // SAFETY: `pixels` 長度至少為 寬 × 高 × 4（上面已檢查），在呼叫期間有效；Direct2D 會複製像素。
    let bmp = unsafe {
        ctx.CreateBitmap(
            D2D_SIZE_U { width, height },
            Some(pixels.as_ptr().cast()),
            width * 4,
            &raw const props,
        )
    }
    .ok()?;
    // 上傳成功才釋放 CPU 端像素（失敗時留著，下一個畫格再試）
    let _ = ui.thumbs.take_pixels(key);
    ui.thumb_bitmaps.insert(key.clone(), bmp.clone());
    Some(bmp)
}

/// 畫一張縮圖（含佔位、失敗與舊縮圖暫代）；`card` 為縮圖卡片（不含陰影）。
///
/// 剛產生的縮圖在骨架佔位框上以約 150 ms 淡入（`FP-15`）；骨架的示意條同時以 `1 - 不透明度` 淡出，
/// 不會從半透明的縮圖底下透出來。舊縮圖暫代時直接換上，不閃爍。
unsafe fn draw_thumbnail(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    key: &ThumbKey,
    card: FocusRect,
    display_scale: f32,
) -> Result<(), RenderError> {
    let (image_key, outset, failed) = match ui.thumbs.lookup(key) {
        ThumbLookup::Exact(ThumbState::Ready(img)) => (Some(key.clone()), img.outset_dip, None),
        ThumbLookup::Stale(old, ThumbState::Ready(img)) => {
            (Some(old.clone()), img.outset_dip, None)
        }
        ThumbLookup::Exact(ThumbState::Failed(reason)) => (None, 0.0, Some(reason.clone())),
        _ => (None, 0.0, None),
    };
    let bitmap = image_key.and_then(|k| bitmap_for(page.ctx, ui, &k));
    let opacity = if bitmap.is_some() {
        ui.thumb_progress.fade_alpha(key, Instant::now())
    } else {
        0.0
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if opacity < 1.0 {
            draw_thumb_skeleton(page, card, failed.is_some(), 1.0 - opacity)?;
        }
        if let Some(bmp) = bitmap {
            // 快取的陰影外擴以縮圖比例記錄；以其他比例顯示（設定頁預覽）時等比換算
            let dest = rect(card.inflate(outset * display_scale / THUMB_SCALE));
            page.ctx.DrawBitmap(
                &bmp,
                Some(&raw const dest),
                opacity,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                None,
                None,
            );
        } else if failed.is_some() {
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                "無法預覽",
                11.5,
                400,
                rect(card.inflate(-6.0)),
                page.colors.text_secondary,
                1,
            )?;
        }
    }
    Ok(())
}

/// 骨架佔位框：與卡片同形、以小工具卡片表面色填滿的圓角底，加兩條低對比的「標題」與「數值」示意條
/// （高對比與失敗時只畫外框）。`bars_alpha` 為示意條的不透明度倍率（縮圖淡入時跟著淡出）。
unsafe fn draw_thumb_skeleton(
    page: &PageCtx<'_>,
    card: FocusRect,
    failed: bool,
    bars_alpha: f32,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    let radius = thumb_radius();
    let rr = D2D1_ROUNDED_RECT {
        rect: rect(card),
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let fill = solid(ctx, colors.thumb_surface)?;
        ctx.FillRoundedRectangle(&raw const rr, &fill);
        let border = if colors.high_contrast {
            colors.text_muted
        } else {
            colors.hairline
        };
        stroke_inset_rounded(ctx, rect(card), radius, border, 1.0)?;
        if failed || colors.high_contrast || bars_alpha <= 0.0 {
            return Ok(());
        }
        let mut bar_color = colors.hairline;
        bar_color.a *= bars_alpha.clamp(0.0, 1.0);
        let bar = solid(ctx, bar_color)?;
        for (left, top, width, height) in skeleton_bars(card) {
            let r = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left,
                    top,
                    right: left + width,
                    bottom: top + height,
                },
                radiusX: height * 0.5,
                radiusY: height * 0.5,
            };
            ctx.FillRoundedRectangle(&raw const r, &bar);
        }
    }
    Ok(())
}

/// 骨架上的示意條（左上的標題列與其下較粗的數值列），位置隨卡片大小等比縮放。
fn skeleton_bars(card: FocusRect) -> [(f32, f32, f32, f32); 2] {
    let w = card.right - card.left;
    let h = card.bottom - card.top;
    let inset = (w.min(h) * 0.13).clamp(8.0, 18.0);
    let line = (h * 0.065).clamp(5.0, 8.0);
    let left = card.left + inset;
    let top = card.top + inset;
    [
        (left, top, (w * 0.42).min(96.0), line),
        (left, top + line * 2.2, (w * 0.28).min(72.0), line * 1.6),
    ]
}

/// 縮圖上的徽章：已在桌面的勾選（只有其他實例用這個尺寸時淡化）、尚未加入時滑過的「加入」、
/// 已在桌面時的「再放一個」（`FP-30`）。
unsafe fn draw_cell_badges(
    page: &PageCtx<'_>,
    ui: &ManagerUiState,
    entry: &ManagerWidgetEntry,
    card: FocusRect,
    size: WidgetSize,
    hovered: bool,
    show_another: bool,
) -> Result<(), RenderError> {
    let on_desktop = entry.enabled && entry.selected_size == size;
    // 只有其他實例用這個尺寸時也打勾（淡化），與標題的「桌面上 N 個」一致
    let copy_on_size = !on_desktop
        && ui.widgets.iter().any(|e| {
            e.enabled && e.selected_size == size && e.manifest.widget.id == entry.manifest.widget.id
        });
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if copy_on_size {
            draw_on_desktop_mark(page, card, true)?;
            if hovered {
                draw_add_badge(page, card)?;
            }
        } else if on_desktop {
            draw_on_desktop_mark(page, card, entry.safe_mode_paused)?;
            if show_another {
                draw_add_badge_at(page, another_badge_center(card), 0.88)?;
            }
        } else if hovered {
            draw_add_badge(page, card)?;
        }
    }
    Ok(())
}

/// 「再放一個」徽章的點擊範圍：以徽章圓心為中心 24×24 DIP（比徽章大，容易按中）。
fn add_badge_hit_rect(card: FocusRect) -> D2D_RECT_F {
    let c = another_badge_center(card);
    D2D_RECT_F {
        left: c.X - 12.0,
        top: c.Y - 12.0,
        right: c.X + 12.0,
        bottom: c.Y + 12.0,
    }
}

/// 已在桌面的尺寸：右上角的勾選徽章。
///
/// `dimmed`：安全模式暫停中（已選用此尺寸但目前不在桌面上）——勾選徽章以 40% 不透明度顯示。
unsafe fn draw_on_desktop_mark(
    page: &PageCtx<'_>,
    card: FocusRect,
    dimmed: bool,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    let alpha = if dimmed { 0.4 } else { 1.0 };
    let fade = |c: ColorRgba| ColorRgba::new(c.r, c.g, c.b, c.a * alpha);
    // 只畫勾選徽章（加上強調色的尺寸名稱）：外框留給鍵盤焦點環，兩者才不會混淆
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let accent = solid(ctx, fade(colors.accent))?;
        // 跨在卡片右上角上（與「加入」徽章同一套位置），不蓋住縮圖裡的文字；
        // 外圈以卡片底色描邊，與焦點環或縮圖邊緣交會時仍清楚分開
        let center = Vector2 {
            X: card.right - 1.0,
            Y: card.top + 1.0,
        };
        let back = solid(ctx, colors.card_bg_opaque())?;
        let outer = circle(center, 8.8);
        ctx.FillEllipse(&raw const outer, &back);
        let inner = circle(center, 7.0);
        ctx.FillEllipse(&raw const inner, &accent);
        let glyph = solid(ctx, fade(colors.accent_text))?;
        ctx.DrawLine(
            Vector2 {
                X: center.X - 3.2,
                Y: center.Y + 0.2,
            },
            Vector2 {
                X: center.X - 0.8,
                Y: center.Y + 2.5,
            },
            &glyph,
            1.7,
            page.stroke,
        );
        ctx.DrawLine(
            Vector2 {
                X: center.X - 0.8,
                Y: center.Y + 2.5,
            },
            Vector2 {
                X: center.X + 3.4,
                Y: center.Y - 2.4,
            },
            &glyph,
            1.8,
            page.stroke,
        );
    }
    Ok(())
}

/// 滑鼠停在未加入的縮圖上：左上角的「加入」徽章（與 macOS 編輯小工具相同的提示）。
unsafe fn draw_add_badge(page: &PageCtx<'_>, card: FocusRect) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_add_badge_at(
            page,
            Vector2 {
                X: card.left + 1.0,
                Y: card.top + 1.0,
            },
            1.0,
        )
    }
}

/// 已在桌面的縮圖上「再放一個」的「+」圓心：與右上角的勾選徽章左右對稱、同樣跨在卡片角上，
/// 畫在焦點環之上，外圈卡片底色描邊讓兩者清楚分開。
fn another_badge_center(card: FocusRect) -> Vector2 {
    Vector2 {
        X: card.left + 1.0,
        Y: card.top + 1.0,
    }
}

/// `scale`：1.0 為跨在卡片角上的「加入」徽章；內縮的「再放一個」用 0.88（與勾選徽章同大）。
unsafe fn draw_add_badge_at(
    page: &PageCtx<'_>,
    center: Vector2,
    scale: f32,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let back = solid(ctx, colors.card_bg_opaque())?;
        let outer = circle(center, 10.0 * scale);
        ctx.FillEllipse(&raw const outer, &back);
        let fill = solid(
            ctx,
            if colors.high_contrast {
                colors.accent
            } else {
                colors.status_on
            },
        )?;
        let inner = circle(center, 8.0 * scale);
        ctx.FillEllipse(&raw const inner, &fill);
        // 綠色狀態徽章上一律白勾（不跟隨強調色的文字色）
        let glyph = solid(
            ctx,
            if colors.high_contrast {
                colors.accent_text
            } else {
                ColorRgba::new(1.0, 1.0, 1.0, 1.0)
            },
        )?;
        ctx.DrawLine(
            Vector2 {
                X: center.X - 4.0 * scale,
                Y: center.Y,
            },
            Vector2 {
                X: center.X + 4.0 * scale,
                Y: center.Y,
            },
            &glyph,
            1.8,
            page.stroke,
        );
        ctx.DrawLine(
            Vector2 {
                X: center.X,
                Y: center.Y - 4.0 * scale,
            },
            Vector2 {
                X: center.X,
                Y: center.Y + 4.0 * scale,
            },
            &glyph,
            1.8,
            page.stroke,
        );
    }
    Ok(())
}

/// 小工具庫的區塊（依名稱排序，套用搜尋）與版面。
///
/// 搜尋為聯集：舊有名稱／說明／套件 ID／類別比對，加上家族註冊表搜尋
/// （家族與款式的 ID、名稱、別名）——見 [`gallery::search_gallery`]。
pub fn gallery_layout(ui: &ManagerUiState, width: f32) -> GalleryLayout {
    let keys: Vec<&str> = ui.widgets.iter().map(|w| w.instance_key.as_str()).collect();
    let cat_names: Vec<String> = ui
        .widgets
        .iter()
        .map(|w| resolve_category_descriptor(&w.category_id, &ui.custom_categories).name)
        .collect();
    let (_hits, shown) =
        gallery::search_gallery(&ui.gallery_query, &ui.gallery_order, &keys, |i| {
            ui.widgets.get(i).map(|w| {
                let cat_name = cat_names.get(i).map_or("", String::as_str);
                (
                    w.manifest.widget.name.as_str(),
                    w.manifest.widget.description.as_str(),
                    w.manifest.widget.id.as_str(),
                    w.category_id.as_str(),
                    cat_name,
                )
            })
        });
    let items: Vec<GalleryItem> = shown
        .iter()
        .filter_map(|&i| {
            ui.widgets.get(i).map(|w| GalleryItem {
                widget: i,
                sizes: w.manifest.widget.sizes.clone(),
                failed: w.load_failed,
            })
        })
        .collect();
    gallery::layout_gallery(&items, width)
}

/// 單一類別膠囊項目（供小工具庫篩選列與單一小工具設定頁共用排版與繪製）。
pub struct CategoryPillSpec {
    /// 顯示文字
    pub label: String,
    /// 可選 6 DIP 彩色標籤圓點色相角（`None` 不畫或中性）
    pub dot_hue: Option<u16>,
    /// 是否為目前選中狀態
    pub selected: bool,
    /// 是否為次要動作鈕（例如「+ 新增類別」／「刪除類別」）
    pub is_action: bool,
    /// 是否為破壞性動作（例如「刪除類別」）
    pub is_danger: bool,
    /// 命中區識別碼
    pub hit: HitId,
}

/// 計算一組類別膠囊在給定寬度 `max_w` 內的自動換列排版，回傳 `(各膠囊矩形, 總高度)`。
pub fn layout_category_pills(
    dwrite: &windows::Win32::Graphics::DirectWrite::IDWriteFactory,
    pills: &[CategoryPillSpec],
    left: f32,
    top: f32,
    max_w: f32,
) -> (Vec<FocusRect>, f32) {
    let mut rects = Vec::with_capacity(pills.len());
    let mut x = left;
    let mut y = top;
    let right_limit = left + max_w.max(60.0);
    for pill in pills {
        let dot_w = if pill.dot_hue.is_some() { 11.0 } else { 0.0 };
        let weight = if pill.selected { 600 } else { 400 };
        let text_w = measure_ui_text(dwrite, &pill.label, 11.5, weight);
        let w = (text_w + dot_w + 18.0).clamp(44.0, max_w.max(44.0));
        if x > left && x + w > right_limit + 0.5 {
            x = left;
            y += CAT_PILL_H + CAT_PILL_GAP_Y;
        }
        rects.push(FocusRect::new(x, y, x + w, y + CAT_PILL_H));
        x += w + CAT_PILL_GAP_X;
    }
    let total_h = if rects.is_empty() {
        0.0
    } else {
        (y + CAT_PILL_H) - top
    };
    (rects, total_h)
}

/// 計算單顆類別膠囊的 `(背景, 外框, 文字, 標籤圓點)` 配色（同時處理一般深淺色、懸停、破壞性與高對比）。
fn category_pill_colors(
    colors: &ManagerColors,
    pill: &CategoryPillSpec,
    hovered: bool,
) -> (ColorRgba, ColorRgba, ColorRgba, ColorRgba) {
    if colors.high_contrast {
        return if pill.selected {
            (
                colors.accent,
                colors.text_primary,
                colors.selected_text,
                colors.selected_text,
            )
        } else {
            (
                colors.window_bg,
                colors.text_primary,
                if pill.is_danger {
                    colors.danger_text
                } else {
                    colors.text_primary
                },
                colors.accent,
            )
        };
    }
    if pill.selected {
        return (
            colors.accent,
            ColorRgba::new(1.0, 1.0, 1.0, 0.18),
            colors.selected_text,
            ColorRgba::new(1.0, 1.0, 1.0, 0.96),
        );
    }
    if pill.is_danger {
        let d = colors.danger_text;
        let fill = ColorRgba::new(d.r, d.g, d.b, if hovered { 0.18 } else { 0.10 });
        return (fill, ColorRgba::new(d.r, d.g, d.b, 0.28), d, d);
    }
    let fill = if hovered {
        colors.control_hover
    } else {
        colors.control_bg
    };
    let border_col = if pill.is_action {
        ColorRgba::new(colors.accent.r, colors.accent.g, colors.accent.b, 0.36)
    } else {
        colors.hairline
    };
    let txt = if pill.is_action {
        colors.link_text
    } else {
        colors.text_primary
    };
    let dot = pill.dot_hue.map_or(colors.text_muted, |h| {
        hsl_to_rgba(f32::from(h), 0.78, 0.56, 1.0)
    });
    (fill, border_col, txt, dot)
}

/// 繪製一顆 Apple 風格類別標籤膠囊（支援彩色圓點、選中強調色、懸停微亮與高對比模式）。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn draw_category_pill(
    page: &PageCtx<'_>,
    pill: &CategoryPillSpec,
    bounds: FocusRect,
    hovered: bool,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    let (bg, border, text_col, dot_col) = category_pill_colors(colors, pill, hovered);

    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        // 全圓端膠囊：半徑鉗制至高度一半（`CAT_PILL_RADIUS` 為 14 DIP 字型膠囊語彙，
        // 類別膠囊高 24 DIP → 半徑 12）
        let radius = CAT_PILL_RADIUS.min(bounds.height() * 0.5);
        let rr = D2D1_ROUNDED_RECT {
            rect: rect(bounds),
            radiusX: radius,
            radiusY: radius,
        };
        ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, bg)?);
        stroke_inset_rounded(
            ctx,
            rect(bounds),
            radius,
            border,
            if colors.high_contrast { 1.5 } else { 1.0 },
        )?;
        // Quiet Glass §2.1：膠囊頂緣 1 DIP 微高光（Elevated 玻璃語彙，模擬上方光源）；
        // 高對比不畫。頂部直線段自兩端以圓角半徑向內縮，避免跨越弧線。
        let hl = colors.button_top_highlight;
        if !colors.high_contrast && hl.a > 0.001 {
            let y = bounds.top + 0.5;
            let left = bounds.left + radius;
            let right = bounds.right - radius;
            if right - left > 1.0 {
                let brush = solid(ctx, hl)?;
                ctx.DrawLine(
                    Vector2 { X: left, Y: y },
                    Vector2 { X: right, Y: y },
                    &brush,
                    1.0,
                    None,
                );
            }
        }
        let mut text_left = bounds.left + 9.0;
        if pill.dot_hue.is_some() {
            let dot_el = circle(
                Vector2 {
                    X: bounds.left + 11.5,
                    Y: f32::midpoint(bounds.top, bounds.bottom),
                },
                3.0,
            );
            ctx.FillEllipse(&raw const dot_el, &solid(ctx, dot_col)?);
            text_left = bounds.left + 18.5;
        }
        draw_ui_text(
            ctx,
            page.dwrite(),
            &pill.label,
            11.5,
            if pill.selected { 600 } else { 400 },
            D2D_RECT_F {
                left: text_left,
                top: bounds.top,
                right: bounds.right - 7.0,
                bottom: bounds.bottom,
            },
            text_col,
            u8::from(pill.dot_hue.is_none()),
        )?;
    }
    Ok(())
}

/// 「小工具庫」分頁。回傳內容底端的 Y 座標。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn paint_tab_gallery(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    slide_y: f32,
) -> Result<f32, RenderError> {
    let _ = slide_y;
    let ctx = page.ctx;
    let colors = page.colors;
    let fixed_top = page.top + ui.content_scroll.current;
    let list_clip = fixed_top + SEARCH_OFFSET + SEARCH_H + 10.0;
    ui.list_clip_top = list_clip;
    let list_page = PageCtx {
        ctx: page.ctx,
        gpu: page.gpu,
        stroke: page.stroke,
        colors: page.colors,
        x0: page.x0,
        x1: page.x1,
        top: list_clip + LIST_LEAD - ui.content_scroll.current,
        hovered_row: super::hovered_toggle_rect(ui),
    };
    // SAFETY: 呼叫端確保位於有效繪製階段；裁切區間成對推入與彈出。
    unsafe {
        // 1. 可捲動的清單（裁在類別列下緣）
        ctx.PushAxisAlignedClip(
            &D2D_RECT_F {
                left: page.x0 - 8.0,
                top: list_clip,
                right: page.x1 + 8.0,
                bottom: ui.window_height_dip,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
        // 家族檢視（側邊欄家族列開啟）：以家族→款式→實例三層內容取代一般清單；
        // 搜尋中則維持一般清單（搜尋直接命中家族＋款式，不經過家族檢視）
        let family_view = ui.family_view.is_some() && ui.gallery_query.trim().is_empty();
        let list_res = if family_view {
            paint_family_inspector(&list_page, ui, list_clip)
        } else {
            paint_gallery_list(&list_page, ui, list_clip)
        };
        ctx.PopAxisAlignedClip();
        let list_end = list_res?;

        // 2. 固定的頁首：標題與狀態訊息
        let header_page = PageCtx {
            top: fixed_top,
            ..list_page
        };
        header_page.header(SYS_NAV_LABELS[MANAGER_TAB_GALLERY], ui)?;

        // 3. 搜尋欄
        let field = FocusRect::new(
            page.x0,
            fixed_top + SEARCH_OFFSET,
            page.x1,
            fixed_top + SEARCH_OFFSET + SEARCH_H,
        );
        paint_search_field(page, ui, field)?;
        ui.search_rect = Some(field);
        ui.hits.push(HitZone {
            id: HitId::GallerySearch,
            rect: rect(field),
        });

        // 清單捲動後，頁首下緣出現一條分隔線（與 macOS 工具列相同）
        if ui.content_scroll.current > 0.5 {
            let line = solid(ctx, colors.hairline)?;
            ctx.DrawLine(
                Vector2 {
                    X: super::SIDEBAR_WIDTH_DIP + 1.0,
                    Y: list_clip - 0.5,
                },
                Vector2 {
                    X: ui.window_width_dip,
                    Y: list_clip - 0.5,
                },
                &line,
                1.0,
                None,
            );
        }
        Ok(list_end)
    }
}

/// 搜尋欄：圓角底、放大鏡、（離屏預覽時）文字或提示，以及擁有焦點時的強調色外框。
unsafe fn paint_search_field(
    page: &PageCtx<'_>,
    ui: &ManagerUiState,
    field: FocusRect,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect: rect(field),
            radiusX: SEARCH_RADIUS,
            radiusY: SEARCH_RADIUS,
        };
        let hovered = ui.hovered.as_ref() == Some(&HitId::GallerySearch);
        let fill_col = if hovered {
            search_fill_hovered(colors)
        } else {
            search_fill(colors)
        };
        let fill = solid(ctx, fill_col)?;
        ctx.FillRoundedRectangle(&raw const rr, &fill);
        let border = if colors.high_contrast {
            colors.text_primary
        } else {
            colors.hairline
        };
        stroke_inset_rounded(ctx, rect(field), SEARCH_RADIUS, border, 1.0)?;
        // Quiet Glass §2.1：搜尋欄頂緣 1 DIP 微高光（與按鈕頂高光同一語彙，模擬上方光源）；
        // 高對比不畫。膠囊頂部直線段自兩端以圓角半徑向內縮，避免跨越弧線。
        let hl = colors.button_top_highlight;
        if !colors.high_contrast && hl.a > 0.001 {
            let y = field.top + 0.5;
            let left = field.left + SEARCH_RADIUS;
            let right = field.right - SEARCH_RADIUS;
            if right - left > 1.0 {
                let brush = solid(ctx, hl)?;
                ctx.DrawLine(
                    Vector2 { X: left, Y: y },
                    Vector2 { X: right, Y: y },
                    &brush,
                    1.0,
                    None,
                );
            }
        }
        if ui.search_focused {
            // 文字欄位擁有焦點時一律顯示外框（macOS 慣例，滑鼠點進去也一樣）；與焦點環同色同不透明度，
            // 對卡片至少 3:1（原本 55% 的柔和外框只有約 2:1）。2 DIP 緊貼欄位外緣，比 3 DIP 輕，
            // 對比度只取決於顏色與不透明度，不受線寬影響
            let ring = field.inflate(SEARCH_RING_WIDTH);
            let ring_color = if colors.high_contrast {
                colors.accent
            } else {
                ColorRgba::new(
                    colors.accent_ui.r,
                    colors.accent_ui.g,
                    colors.accent_ui.b,
                    super::focus_ring::RING_ALPHA,
                )
            };
            stroke_inset_rounded(
                ctx,
                rect(ring),
                SEARCH_RADIUS + SEARCH_RING_WIDTH,
                ring_color,
                SEARCH_RING_WIDTH,
            )?;
        }
        // 放大鏡
        let glyph = solid(ctx, colors.text_secondary)?;
        let cx = field.left + 14.0;
        let cy = f32::midpoint(field.top, field.bottom) - 1.0;
        let lens = circle(Vector2 { X: cx, Y: cy }, 4.6);
        ctx.DrawEllipse(&raw const lens, &glyph, 1.5, None);
        ctx.DrawLine(
            Vector2 {
                X: cx + 3.4,
                Y: cy + 3.4,
            },
            Vector2 {
                X: cx + 6.6,
                Y: cy + 6.6,
            },
            &glyph,
            1.6,
            page.stroke,
        );
        if ui.search_hwnd == 0 {
            // 離屏預覽：沒有原生欄位，自行畫出內容（與原生欄位的字型與位置一致）
            let text_rect = search_text_rect(field, field.height());
            let (text, color) = if ui.gallery_query.is_empty() {
                ("搜尋", colors.text_muted)
            } else {
                (ui.gallery_query.as_str(), colors.text_primary)
            };
            draw_ui_text(
                ctx,
                page.dwrite(),
                text,
                13.0,
                400,
                rect(text_rect),
                color,
                0,
            )?;
        }
    }
    Ok(())
}

/// 家族檢視內容：返回膠囊、家族標題、款式膠囊，以及每個款式一個區塊。
///
/// 已安裝款式列出其實例（名稱、狀態、「設定…」與桌面動作）；未安裝款式顯示
/// 「尚未安裝 — 可於『套件與診斷』安裝」提示。家族檢視與一般清單共用外層捲動，
/// 不產生第二層巢狀捲動。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
unsafe fn paint_family_inspector(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    list_clip: f32,
) -> Result<f32, RenderError> {
    let Some(fv) = ui.family_view.clone() else {
        return Ok(page.top);
    };
    let family = family_by_id(&fv.family_id).unwrap_or(&FAMILY_OTHER);
    let keys: Vec<&str> = ui.widgets.iter().map(|w| w.instance_key.as_str()).collect();
    let rows = gallery::family_variant_rows(&keys, &fv.family_id);
    let ctx = page.ctx;
    let colors = page.colors;
    let dwrite = page.dwrite();
    let max_w = page.x1 - page.x0;
    let mut y = page.top;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        // 1. 返回膠囊（與類別膠囊同一語彙）
        let back = CategoryPillSpec {
            label: "‹ 返回小工具庫".to_string(),
            dot_hue: None,
            selected: false,
            is_action: true,
            is_danger: false,
            hit: HitId::FamilyViewBack,
        };
        let (back_rects, _) =
            layout_category_pills(dwrite, std::slice::from_ref(&back), page.x0, y, max_w);
        if let Some(b) = back_rects.first().copied() {
            let hovered = ui.hovered.as_ref() == Some(&back.hit);
            draw_category_pill(page, &back, b, hovered)?;
            let hit = back.hit.clone();
            ui.hits.push(HitZone {
                id: hit,
                rect: rect(b),
            });
        }
        y += CAT_PILL_H + FAM_SECTION_GAP;

        // 2. 家族標題
        draw_ui_text(
            ctx,
            dwrite,
            family.name,
            15.0,
            600,
            D2D_RECT_F {
                left: page.x0,
                top: y,
                right: page.x1,
                bottom: y + FAM_TITLE_H,
            },
            colors.text_primary,
            1,
        )?;
        y += FAM_TITLE_H + FAM_SECTION_GAP;

        // 3. 款式膠囊（選中款式強調；點擊已安裝款式→個體檢視、未安裝→預選）
        let pills: Vec<CategoryPillSpec> = rows
            .iter()
            .filter(|r| !r.variant_id.is_empty())
            .map(|r| CategoryPillSpec {
                label: r.variant_name.clone(),
                dot_hue: None,
                selected: fv.selected_variant.as_deref() == Some(r.variant_id.as_str()),
                is_action: false,
                is_danger: false,
                hit: HitId::FamilyVariant(r.variant_id.clone()),
            })
            .collect();
        if !pills.is_empty() {
            let (pill_rects, pills_h) = layout_category_pills(dwrite, &pills, page.x0, y, max_w);
            for (pill, pr) in pills.iter().zip(pill_rects.iter()) {
                let hovered = ui.hovered.as_ref() == Some(&pill.hit);
                draw_category_pill(page, pill, *pr, hovered)?;
                let hit = pill.hit.clone();
                ui.hits.push(HitZone {
                    id: hit,
                    rect: rect(*pr),
                });
            }
            y += pills_h + FAM_SECTION_GAP;
        }

        // 4. 款式區塊
        for row in &rows {
            y = paint_family_variant_block(page, ui, row, y, list_clip)?;
        }
        if rows.is_empty() {
            draw_ui_text(
                ctx,
                dwrite,
                "這個家族還沒有任何個體。",
                12.0,
                400,
                D2D_RECT_F {
                    left: page.x0,
                    top: y,
                    right: page.x1,
                    bottom: y + FAM_HINT_H,
                },
                colors.text_muted,
                1,
            )?;
            y += FAM_HINT_H;
        }
        Ok(y)
    }
}

/// 家族檢視的單一款式區塊：卡片標題列＋各已安裝個體列（或尚未安裝提示）。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
#[allow(clippy::too_many_lines)]
unsafe fn paint_family_variant_block(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    row: &gallery::FamilyVariantRow,
    top: f32,
    list_clip: f32,
) -> Result<f32, RenderError> {
    #[allow(clippy::cast_precision_loss)]
    let body_h = if row.instances.is_empty() {
        FAM_HINT_H
    } else {
        row.instances.len() as f32 * FAM_INST_ROW_H
    };
    let height = gallery::BLOCK_PAD * 2.0 + FAM_VAR_HEADER_H + body_h;
    let visible_block = top + height >= list_clip && top <= ui.window_height_dip;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if visible_block {
            page.card(top, height)?;
        }
        let text_left = page.x0 + gallery::BLOCK_PAD;
        let text_right = page.x1 - gallery::BLOCK_PAD;
        // 款式標題
        if visible_block {
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                &row.variant_name,
                13.0,
                600,
                D2D_RECT_F {
                    left: text_left,
                    top: top + gallery::BLOCK_PAD,
                    right: text_right,
                    bottom: top + gallery::BLOCK_PAD + FAM_VAR_HEADER_H,
                },
                page.colors.text_primary,
                1,
            )?;
        }
        if row.instances.is_empty() {
            // 尚未安裝：提示到「套件與診斷」安裝（與標題列同樣只在可見時繪製；此列無 hit）
            if visible_block {
                let hint_top = top + gallery::BLOCK_PAD + FAM_VAR_HEADER_H;
                draw_ui_text(
                    page.ctx,
                    page.dwrite(),
                    "尚未安裝 — 可於「套件與診斷」安裝",
                    12.0,
                    400,
                    D2D_RECT_F {
                        left: text_left,
                        top: hint_top,
                        right: text_right,
                        bottom: hint_top + FAM_HINT_H,
                    },
                    page.colors.text_muted,
                    1,
                )?;
            }
            return Ok(top + height + gallery::BLOCK_GAP);
        }
        let mut row_y = top + gallery::BLOCK_PAD + FAM_VAR_HEADER_H;
        for &w in &row.instances {
            let Some(entry) = ui.widgets.get(w) else {
                row_y += FAM_INST_ROW_H;
                continue;
            };
            let name = entry.display_name();
            let status = if entry.enabled {
                "顯示中"
            } else if entry.safe_mode_paused {
                "安全模式暫停中"
            } else {
                "未加入桌面"
            };
            // 右側動作鈕：一律提供「設定…」；已在桌面再加「移除」、暫停中改「載入」
            let settings = page.button_right(
                page.x1 - gallery::BLOCK_PAD,
                row_y + 3.0,
                24.0,
                "設定…",
                ButtonKind::Normal,
                ui.hovered == Some(HitId::GallerySettings(w)),
            )?;
            ui.hits.push(HitZone {
                id: HitId::GallerySettings(w),
                rect: settings,
            });
            let mut text_right = settings.left - 12.0;
            if entry.enabled && entry.safe_mode_paused {
                let load = page.button_right(
                    settings.left - 8.0,
                    row_y + 3.0,
                    24.0,
                    "載入",
                    ButtonKind::Normal,
                    ui.hovered == Some(HitId::RetryWidget(w)),
                )?;
                ui.hits.push(HitZone {
                    id: HitId::RetryWidget(w),
                    rect: load,
                });
                text_right = load.left - 12.0;
            } else if entry.enabled {
                let label = if super::on_desktop_count(ui, &entry.manifest.widget.id) > 1 {
                    std::borrow::Cow::Owned(format!("移除「{}」", entry.manifest.widget.name))
                } else {
                    std::borrow::Cow::Borrowed(deskkit_common::ui_copy::LABEL_REMOVE_FROM_DESKTOP)
                };
                let remove = page.button_right(
                    settings.left - 8.0,
                    row_y + 3.0,
                    24.0,
                    &label,
                    ButtonKind::Normal,
                    ui.hovered == Some(HitId::GalleryRemove(w)),
                )?;
                ui.hits.push(HitZone {
                    id: HitId::GalleryRemove(w),
                    rect: remove,
                });
                text_right = remove.left - 12.0;
            }
            if visible_block {
                let name_w = measure_ui_text(page.dwrite(), &name, 12.5, 500);
                draw_ui_text(
                    page.ctx,
                    page.dwrite(),
                    &name,
                    12.5,
                    500,
                    D2D_RECT_F {
                        left: text_left,
                        top: row_y,
                        right: (text_left + name_w + 8.0).min(text_right),
                        bottom: row_y + FAM_INST_ROW_H,
                    },
                    page.colors.text_primary,
                    1,
                )?;
                draw_ui_text(
                    page.ctx,
                    page.dwrite(),
                    status,
                    11.5,
                    400,
                    D2D_RECT_F {
                        left: text_left + name_w + 8.0,
                        top: row_y,
                        right: text_right,
                        bottom: row_y + FAM_INST_ROW_H,
                    },
                    if entry.enabled {
                        page.colors.accent
                    } else {
                        page.colors.text_muted
                    },
                    1,
                )?;
            }
            row_y += FAM_INST_ROW_H;
        }
        Ok(top + height + gallery::BLOCK_GAP)
    }
}

/// 清單內容：歡迎說明、空狀態、找不到結果的說明與每個套件的區塊。回傳內容底端的 Y 座標。
unsafe fn paint_gallery_list(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    list_clip: f32,
) -> Result<f32, RenderError> {
    let mut y = page.top;
    let searching = !gallery::query_terms(&ui.gallery_query).is_empty();
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if !searching {
            // 暫時取出提示（不複製字串）：收合動畫結束時不放回
            if let Some(notice) = ui.recovery_notice.take() {
                let painted = paint_recovery_card(page, ui, &notice, y);
                if !matches!(painted, Ok((_, false))) {
                    ui.recovery_notice = Some(notice);
                }
                y = painted?.0;
            }
            // 已經在復原說明：不再疊一張歡迎說明（兩張資訊卡片會把內容推得太遠）
            let recovered = matches!(
                ui.recovery_notice,
                Some(super::ManagerRecoveryNotice::Recovered { .. })
            );
            if ui.show_welcome && !recovered {
                y = paint_welcome_card(page, ui, y)? + GROUP_GAP;
            }
            if no_widget_enabled(&ui.widgets) {
                y = paint_empty_state_card(page, y)? + GROUP_GAP;
            }
        }
        let layout = gallery_layout(ui, page.x1 - page.x0);
        if layout.blocks.is_empty() {
            return paint_no_results(page, ui, y, searching);
        }
        for block in &layout.blocks {
            let top = y + block.top;
            let visible_block = top + block.height >= list_clip && top <= ui.window_height_dip;
            paint_block(page, ui, block, top, list_clip, visible_block)?;
        }
        Ok(y + layout.height)
    }
}

/// 沒有任何區塊：搜尋沒有結果，或根本沒有安裝任何小工具。
unsafe fn paint_no_results(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
    searching: bool,
) -> Result<f32, RenderError> {
    let (title, caption) = if searching {
        (
            format!("找不到符合「{}」的小工具", ui.gallery_query.trim()),
            "請試試其他名稱、類別、說明或套件 ID；按 Esc 清除搜尋。",
        )
    } else {
        (
            "尚未安裝任何小工具".to_string(),
            "到「套件與診斷」安裝小工具套件，或還原內建小工具。",
        )
    };
    let top = y + 40.0;
    let title_rect = FocusRect::new(page.x0, top, page.x1, top + 22.0);
    let caption_rect = FocusRect::new(page.x0, top + 24.0, page.x1, top + 42.0);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &title,
            15.0,
            600,
            rect(title_rect),
            page.colors.text_secondary,
            1,
        )?;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            caption,
            12.0,
            400,
            rect(caption_rect),
            page.colors.text_muted,
            1,
        )?;
    }
    // 搜尋結果改變時螢幕閱讀器主動朗讀
    ui.info_zones.push(InfoZone {
        key: "gallery:empty".to_string(),
        name: title,
        help: caption.to_string(),
        rect: title_rect,
        live: true,
    });
    Ok(top + 60.0)
}

/// 一個套件的區塊：標題列，加上各尺寸的預覽或載入失敗的原因。
unsafe fn paint_block(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    block: &gallery::GalleryBlock,
    top: f32,
    list_clip: f32,
    visible_block: bool,
) -> Result<(), RenderError> {
    let Some(entry) = ui.widgets.get(block.widget).cloned() else {
        return Ok(());
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        paint_block_header(page, ui, &entry, block, top, visible_block)?;
        if block.failed {
            paint_block_failure(page, ui, &entry, block.widget, top, visible_block)
        } else {
            paint_block_cells(page, ui, &entry, block, top, list_clip)
        }
    }
}

/// 區塊標題列：徽章、名稱、說明，以及「設定…」與（已在桌面時）「從桌面移除」。
unsafe fn paint_block_header(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    entry: &ManagerWidgetEntry,
    block: &gallery::GalleryBlock,
    top: f32,
    visible_block: bool,
) -> Result<(), RenderError> {
    let w = block.widget;
    let ctx = page.ctx;
    let colors = page.colors;
    let manifest = &entry.manifest;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if visible_block {
            page.card(top, block.height)?;
            draw_widget_badge(
                ctx,
                page.gpu,
                page.stroke,
                manifest,
                D2D_RECT_F {
                    left: page.x0 + CARD_PAD,
                    top: top + 13.0,
                    right: page.x0 + CARD_PAD + 28.0,
                    bottom: top + 41.0,
                },
                colors,
                false,
            )?;
        }
        // 右上角的按鈕：「設定…」，已在桌面時左邊再加「從桌面移除」
        let header_y = top + 14.0;
        let settings = page.button_right(
            page.x1 - CARD_PAD,
            header_y,
            24.0,
            "設定…",
            ButtonKind::Normal,
            ui.hovered == Some(HitId::GallerySettings(w)),
        )?;
        ui.hits.push(HitZone {
            id: HitId::GallerySettings(w),
            rect: settings,
        });
        let mut text_right = settings.left - 12.0;
        if entry.enabled && entry.safe_mode_paused {
            // 安全模式暫停中（`FP-18`）：還不在桌面上，所以提供「載入」而非「從桌面移除」
            let load = page.button_right(
                settings.left - 8.0,
                header_y,
                24.0,
                "載入",
                ButtonKind::Normal,
                ui.hovered == Some(HitId::RetryWidget(w)),
            )?;
            ui.hits.push(HitZone {
                id: HitId::RetryWidget(w),
                rect: load,
            });
            text_right = load.left - 12.0;
        } else if entry.enabled {
            // 桌面上還有其他實例時，這顆按鈕只移除第一個：直接寫在按鈕上（`FP-30`）
            // 以側邊欄上的名稱指明是哪一個
            let label = if super::on_desktop_count(ui, &manifest.widget.id) > 1 {
                std::borrow::Cow::Owned(format!("移除「{}」", manifest.widget.name))
            } else {
                std::borrow::Cow::Borrowed(deskkit_common::ui_copy::LABEL_REMOVE_FROM_DESKTOP)
            };
            let remove = page.button_right(
                settings.left - 8.0,
                header_y,
                24.0,
                &label,
                ButtonKind::Normal,
                ui.hovered == Some(HitId::GalleryRemove(w)),
            )?;
            ui.hits.push(HitZone {
                id: HitId::GalleryRemove(w),
                rect: remove,
            });
            text_right = remove.left - 12.0;
        }
        if visible_block {
            paint_block_header_text(page, ui, entry, top, text_right)?;
        }
    }
    Ok(())
}

/// 繪製小工具庫區塊標題列的名稱、內嵌類別標籤與單行說明。
unsafe fn paint_block_header_text(
    page: &PageCtx<'_>,
    ui: &ManagerUiState,
    entry: &ManagerWidgetEntry,
    top: f32,
    text_right: f32,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    let manifest = &entry.manifest;
    let text_left = page.x0 + CARD_PAD + 40.0;
    let name_w = measure_ui_text(page.dwrite(), &manifest.widget.name, 13.0, 600);
    let cat_desc = resolve_category_descriptor(&entry.category_id, &ui.custom_categories);
    let tag_text_w = measure_ui_text(page.dwrite(), &cat_desc.name, 10.0, 400);
    let tag_dot_w = if cat_desc.color_hue.is_some() {
        9.0
    } else {
        0.0
    };
    let tag_w = tag_text_w + tag_dot_w + 12.0;
    let tag_left = text_left + name_w + 8.0;
    let show_tag = tag_left + tag_w <= text_right;
    let name_right = if show_tag {
        (tag_left - 6.0).max(text_left + 20.0)
    } else {
        text_right
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            ctx,
            page.dwrite(),
            &manifest.widget.name,
            13.0,
            600,
            D2D_RECT_F {
                left: text_left,
                top: top + 11.0,
                right: name_right,
                bottom: top + 29.0,
            },
            colors.text_primary,
            0,
        )?;
        if show_tag {
            draw_inline_category_badge(page, &cat_desc, tag_left, top + 12.0, tag_w)?;
        }
        // 桌面上有幾個（`FP-30`）：放了不只一個，或第一個已移除但其他實例仍在時，寫在說明前面
        let on_desktop = super::on_desktop_count(ui, &manifest.widget.id);
        let description = if entry.enabled && entry.safe_mode_paused {
            "已暫停 · 安全模式".to_string()
        } else if on_desktop > 1 || (on_desktop == 1 && !entry.enabled) {
            format!("桌面上 {on_desktop} 個 · {}", manifest.widget.description)
        } else {
            manifest.widget.description.clone()
        };
        draw_ui_text(
            ctx,
            page.dwrite(),
            &description,
            12.0,
            400,
            D2D_RECT_F {
                left: text_left,
                top: top + 28.0,
                right: text_right,
                bottom: top + 44.0,
            },
            colors.text_secondary,
            0,
        )
    }
}

/// 繪製小工具庫區塊標題旁的小巧類別標籤徽章。
unsafe fn draw_inline_category_badge(
    page: &PageCtx<'_>,
    cat_desc: &deskkit_common::CategoryDescriptor,
    left: f32,
    top: f32,
    width: f32,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    let tag_rect = D2D_RECT_F {
        left,
        top,
        right: left + width,
        bottom: top + 16.0,
    };
    let tag_rr = D2D1_ROUNDED_RECT {
        rect: tag_rect,
        radiusX: 8.0,
        radiusY: 8.0,
    };
    let (tag_bg, tag_border, tag_txt) = if colors.high_contrast {
        (colors.window_bg, colors.text_primary, colors.text_primary)
    } else {
        (colors.control_bg, colors.hairline, colors.text_secondary)
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        ctx.FillRoundedRectangle(&raw const tag_rr, &solid(ctx, tag_bg)?);
        stroke_inset_rounded(ctx, tag_rect, 8.0, tag_border, 0.8)?;
        let mut t_left = tag_rect.left + 6.0;
        if let Some(hue) = cat_desc.color_hue {
            let dot_col = if colors.high_contrast {
                colors.accent
            } else {
                hsl_to_rgba(f32::from(hue), 0.78, 0.56, 1.0)
            };
            let dot = circle(
                Vector2 {
                    X: tag_rect.left + 8.5,
                    Y: f32::midpoint(tag_rect.top, tag_rect.bottom),
                },
                2.5,
            );
            ctx.FillEllipse(&raw const dot, &solid(ctx, dot_col)?);
            t_left = tag_rect.left + 14.0;
        }
        draw_ui_text(
            ctx,
            page.dwrite(),
            &cat_desc.name,
            10.0,
            400,
            D2D_RECT_F {
                left: t_left,
                top: tag_rect.top,
                right: tag_rect.right - 4.0,
                bottom: tag_rect.bottom,
            },
            tag_txt,
            0,
        )
    }
}

/// 載入失敗或不相容：顯示原因，並直接附上「重新安裝…」與「解除安裝」按鈕（不畫空白縮圖）。
unsafe fn paint_block_failure(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    entry: &ManagerWidgetEntry,
    w: usize,
    top: f32,
    visible_block: bool,
) -> Result<(), RenderError> {
    let reason = entry
        .status_note
        .clone()
        .unwrap_or_else(|| "這個小工具無法載入，暫時無法預覽或加入桌面。".to_string());
    let text_left = page.x0 + CARD_PAD + 40.0;
    let reason_rect = FocusRect::new(
        text_left,
        top + gallery::BLOCK_HEADER_H,
        page.x1 - CARD_PAD,
        top + gallery::BLOCK_HEADER_H + 40.0,
    );
    let btn_y = top + gallery::BLOCK_HEADER_H + 44.0;
    let busy = ui.busy_task.is_some();
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if visible_block {
            draw_ui_paragraph(
                page.ctx,
                page.dwrite(),
                &reason,
                12.0,
                rect(reason_rect),
                page.colors.danger_text,
            )?;
        }
        let uninstall = page.button_right(
            page.x1 - CARD_PAD,
            btn_y,
            24.0,
            deskkit_common::ui_copy::LABEL_UNINSTALL,
            if busy {
                ButtonKind::Disabled
            } else {
                ButtonKind::Normal
            },
            !busy && ui.hovered == Some(HitId::WidgetUninstall(w)),
        )?;
        if busy {
            ui.inert_hits.push(HitZone {
                id: HitId::WidgetUninstall(w),
                rect: uninstall,
            });
        } else {
            ui.hits.push(HitZone {
                id: HitId::WidgetUninstall(w),
                rect: uninstall,
            });
        }
        let reinstall = page.button_right(
            uninstall.left - 8.0,
            btn_y,
            24.0,
            deskkit_common::ui_copy::LABEL_REINSTALL,
            if busy {
                ButtonKind::Disabled
            } else {
                ButtonKind::Normal
            },
            !busy && ui.hovered == Some(HitId::ReinstallWidget(w)),
        )?;
        if busy {
            ui.inert_hits.push(HitZone {
                id: HitId::ReinstallWidget(w),
                rect: reinstall,
            });
        } else {
            ui.hits.push(HitZone {
                id: HitId::ReinstallWidget(w),
                rect: reinstall,
            });
        }
    }
    ui.info_zones.push(InfoZone {
        key: format!("g{w}:reason"),
        name: format!("「{}」無法載入", entry.manifest.widget.name),
        help: reason,
        rect: reason_rect,
        live: false,
    });
    Ok(())
}

/// 各尺寸的預覽、尺寸名稱與已在桌面的標記（只畫可見的；命中區與待產生清單全部登記）。
unsafe fn paint_block_cells(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    entry: &ManagerWidgetEntry,
    block: &gallery::GalleryBlock,
    top: f32,
    list_clip: f32,
) -> Result<(), RenderError> {
    let w = block.widget;
    let ctx = page.ctx;
    let colors = page.colors;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        for cell in &block.cells {
            let card = FocusRect::new(
                page.x0 + cell.card.left,
                top + cell.card.top,
                page.x0 + cell.card.right,
                top + cell.card.bottom,
            );
            let label = FocusRect::new(
                page.x0 + cell.label.left,
                top + cell.label.top,
                page.x0 + cell.label.right,
                top + cell.label.bottom,
            );
            let Some(key) = thumb_key(ui, w, cell.size) else {
                continue;
            };
            let priority =
                gallery::thumb_priority(card.top, card.bottom, list_clip, ui.window_height_dip);
            let visible = priority == gallery::ThumbPriority::Visible;
            ui.thumb_wants.push(ThumbWant {
                key: key.clone(),
                widget: w,
                size: cell.size,
                priority,
            });
            let hit = HitId::GalleryAdd(w, cell.size_idx);
            let another = HitId::GalleryAddAnother(w, cell.size_idx);
            let on_desktop = entry.enabled && entry.selected_size == cell.size;
            let hovered = ui.hovered.as_ref() == Some(&hit);
            // 已在桌面的尺寸：滑鼠移上去時左上角出現「+」（與尚未加入時同一個位置與樣式），按它再放一個
            let can_add_another = on_desktop
                && !entry.safe_mode_paused
                && super::instance_count(ui, &entry.manifest.widget.id)
                    < usize::from(deskkit_common::MAX_INSTANCES_PER_WIDGET);
            // 鍵盤焦點的鍵與 `a11y::hit_key` 相同（縮圖 `g{w}:size:{s}`、「+」`g{w}:another:{s}`）
            let focus_key = ui.focus.current.as_deref().filter(|_| ui.focus.visible);
            let focused_thumb =
                focus_key.is_some_and(|k| k == format!("g{w}:size:{}", cell.size_idx));
            let focused_another =
                focus_key.is_some_and(|k| k == format!("g{w}:another:{}", cell.size_idx));
            // 鍵盤焦點在縮圖或「+」上時也顯示「+」並登記，Tab 可以走到它
            let show_another = can_add_another
                && (hovered
                    || ui.hovered.as_ref() == Some(&another)
                    || focused_thumb
                    || focused_another);
            if visible {
                draw_thumbnail(page, ui, &key, card, THUMB_SCALE)?;
                draw_cell_badges(page, ui, entry, card, cell.size, hovered, show_another)?;
                let compact_size =
                    matches!(cell.size, WidgetSize::Small2x2 | WidgetSize::Medium4x2);
                let scroll_settled =
                    (ui.content_scroll.current - ui.content_scroll.target).abs() <= 1.0;
                if compact_size
                    && scroll_settled
                    && ((hovered && ui.hover_preview_ready) || focused_thumb)
                    && ui.consent.is_none()
                {
                    ui.gallery_hover_card = Some((w, cell.size, card));
                }
                let (label_color, weight) = if on_desktop && entry.safe_mode_paused {
                    (colors.text_secondary, 600)
                } else if on_desktop {
                    if colors.high_contrast {
                        (colors.accent, 700)
                    } else {
                        (colors.link_text, 600)
                    }
                } else {
                    (colors.text_secondary, 400)
                };
                draw_ui_text(
                    ctx,
                    page.dwrite(),
                    gallery::size_name(cell.size),
                    11.5,
                    weight,
                    rect(label),
                    label_color,
                    1,
                )?;
            }
            ui.hits.push(HitZone {
                id: hit,
                rect: rect(card),
            });
            // 後登記者優先於整張縮圖
            if show_another {
                ui.hits.push(HitZone {
                    id: another,
                    rect: add_badge_hit_rect(card),
                });
            }
        }
    }
    Ok(())
}

/// 設定頁預覽的漸層舞台距卡片邊緣 (DIP)。
const DETAIL_STAGE_INSET: f32 = 6.0;
/// 設定頁預覽卡上下距漸層舞台邊緣 (DIP)：卡片投影完整落在舞台內。
const DETAIL_STAGE_PAD: f32 = 16.0;

/// 設定頁頂端的預覽：目前尺寸與設定的實際外觀（與小工具庫共用縮圖與快取）。回傳卡片底端的 Y 座標。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn paint_detail_preview(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    y: f32,
) -> Result<f32, RenderError> {
    let Some(entry) = ui.widgets.get(w_idx).cloned() else {
        return Ok(y);
    };
    if entry.load_failed {
        return Ok(y - GROUP_GAP);
    }
    // 預覽接近實際尺寸（上限 [`gallery::DETAIL_PREVIEW_SCALE`]），寬型卡在窄視窗時等比縮到放得下；
    // 卡片高度依目前選取尺寸緊密調整，避免小尺寸出現過多上下空白（B8）
    let (full_w, full_h) = entry.selected_size.dip_dimensions();
    let stage_w = (page.x1 - page.x0 - 2.0 * (DETAIL_STAGE_INSET + DETAIL_STAGE_PAD)).max(1.0);
    let scale = (stage_w / full_w.max(1.0)).clamp(THUMB_SCALE, gallery::DETAIL_PREVIEW_SCALE);
    let (tw, th) = (full_w * scale, full_h * scale);
    // 預覽卡在漸層舞台內上下各留 16 DIP：卡片投影完整落在舞台內，不會貼邊被切掉
    let pad = 10.0;
    let card_h = DETAIL_STAGE_INSET
        + DETAIL_STAGE_PAD
        + th
        + DETAIL_STAGE_PAD
        + THUMB_LABEL_GAP
        + THUMB_LABEL_H
        + pad;
    let center_x = f32::midpoint(page.x0, page.x1);
    let thumb_bottom = y + DETAIL_STAGE_INSET + DETAIL_STAGE_PAD + th;
    let stage_bottom = thumb_bottom + DETAIL_STAGE_PAD;
    let card = FocusRect::new(
        center_x - tw * 0.5,
        thumb_bottom - th,
        center_x + tw * 0.5,
        thumb_bottom,
    );
    let label = FocusRect::new(
        page.x0,
        stage_bottom + THUMB_LABEL_GAP,
        page.x1,
        stage_bottom + THUMB_LABEL_GAP + THUMB_LABEL_H,
    );
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.card(y, card_h)?;
        // 柔和桌布漸層舞台（高對比不畫）：讓使用者拉動「玻璃不透明度」滑桿時一眼看見透出質感
        if !page.colors.high_contrast {
            let stage_rect = D2D_RECT_F {
                left: page.x0 + DETAIL_STAGE_INSET,
                top: y + DETAIL_STAGE_INSET,
                right: page.x1 - DETAIL_STAGE_INSET,
                bottom: stage_bottom,
            };
            super::tone_ui::draw_preview_wallpaper_stage(page.ctx, ui.theme, stage_rect, 8.0);
        }
        if let Some(key) = thumb_key(ui, w_idx, entry.selected_size) {
            ui.thumb_wants.push(ThumbWant {
                key: key.clone(),
                widget: w_idx,
                size: entry.selected_size,
                priority: gallery::ThumbPriority::Visible,
            });
            draw_thumbnail(page, ui, &key, card, scale)?;
        }
        let caption = format!(
            "{}{}",
            gallery::size_name(entry.selected_size),
            if entry.enabled {
                "（已在桌面）"
            } else {
                ""
            }
        );
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &caption,
            11.5,
            400,
            rect(label),
            page.colors.text_secondary,
            1,
        )?;
        ui.info_zones.push(InfoZone {
            key: format!("w{w_idx}:preview"),
            name: format!("預覽：{}", entry.manifest.widget.name),
            help: caption,
            rect: card,
            live: false,
        });
    }
    Ok(y + card_h)
}

/// 繪製小工具庫縮圖的 Apple Quick Look 風格放大預覽彈層（對應 B2，繪於捲動裁切之外、不搶指標事件）。
///
/// 僅在該縮圖 GPU 位圖已就緒時呈現，以近 `0.90x` 實機比例清晰呈現文字細節，底部附上名稱、尺寸與點擊提示。
///
/// # Safety
/// 呼叫端必須確保 `ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
#[allow(clippy::too_many_lines)]
pub unsafe fn paint_gallery_hover_preview(
    ctx: &ID2D1DeviceContext,
    gpu: &crate::device::SharedGpuDevice,
    ui: &mut ManagerUiState,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    if ui.active_tab != MANAGER_TAB_GALLERY || ui.consent.is_some() {
        return Ok(());
    }
    let Some((w_idx, size, anchor)) = ui.gallery_hover_card else {
        return Ok(());
    };
    let Some(entry) = ui.widgets.get(w_idx).cloned() else {
        return Ok(());
    };
    let Some(key) = thumb_key(ui, w_idx, size) else {
        return Ok(());
    };
    let (image_key, outset_thumb) = match ui.thumbs.lookup(&key) {
        ThumbLookup::Exact(ThumbState::Ready(img)) => (key.clone(), img.outset_dip),
        ThumbLookup::Stale(old, ThumbState::Ready(img)) => (old.clone(), img.outset_dip),
        _ => return Ok(()),
    };
    let Some(bmp) = bitmap_for(ctx, ui, &image_key) else {
        return Ok(());
    };

    let bottom_reserve = if super::use_floating_toast(ui) {
        58.0
    } else {
        0.0
    };
    let viewport = FocusRect::new(
        super::SIDEBAR_WIDTH_DIP + 1.0,
        0.0,
        ui.window_width_dip,
        (ui.window_height_dip - bottom_reserve).max(160.0),
    );
    let layout = gallery::compute_hover_preview_layout(anchor, size, viewport);
    let pop_rect = rect(layout.popover);
    // 同心圓角（與 `HoverPreviewLayout::popover_radius` 同源）：外徑＝內嵌卡片可見半徑＋內距，
    // 修復圓角倒置
    let radius = layout.popover_radius;
    let dark_ui = !matches!(ui.theme, ThemeMode::Light);
    let (bg_col, border_col, border_w) = if colors.high_contrast {
        (colors.window_bg, colors.text_primary, 2.0)
    } else if dark_ui {
        (
            ColorRgba::new(0.145, 0.15, 0.17, 0.97),
            ColorRgba::new(1.0, 1.0, 1.0, 0.16),
            1.0,
        )
    } else {
        (
            ColorRgba::new(0.995, 0.995, 1.0, 0.98),
            ColorRgba::new(0.0, 0.0, 0.0, 0.12),
            1.0,
        )
    };

    let scale_ratio = layout.card.width() / gallery::thumb_dims(size).0.max(1.0);
    let dest = rect(layout.card.inflate(outset_thumb * scale_ratio));
    let on_desktop = entry.enabled && entry.selected_size == size;
    let title = format!(
        "{} · {}",
        entry.manifest.widget.name,
        gallery::size_name(size)
    );
    // 三態精準提示文案（對應 P1-1，與 handle_gallery_click 實際行為完全一致）
    let at_limit = super::instance_count(ui, &entry.manifest.widget.id)
        >= usize::from(deskkit_common::MAX_INSTANCES_PER_WIDGET);
    let limit_hint = format!(
        "已在桌面 · 已達上限（{} 個）",
        deskkit_common::MAX_INSTANCES_PER_WIDGET
    );
    let hint = if on_desktop && entry.safe_mode_paused {
        "已在桌面"
    } else if on_desktop && at_limit {
        limit_hint.as_str()
    } else if on_desktop {
        "已在桌面 · 按縮圖左上角的 + 再放一個"
    } else if entry.enabled {
        "按一下切換為此尺寸"
    } else {
        "按一下立即加入桌面"
    };

    // SAFETY: 呼叫端保證位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間。
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect: pop_rect,
            radiusX: radius,
            radiusY: radius,
        };
        if !colors.high_contrast {
            let max_alpha = if dark_ui { 0.44 } else { 0.18 };
            if !super::draw_gaussian_shadow(ctx, &rr, 10.0, max_alpha, 6.0) {
                for (spread, alpha) in super::smooth_shadow_layers(14.0, max_alpha, 14) {
                    let sh_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: pop_rect.left - spread,
                            top: pop_rect.top - spread + 6.0,
                            right: pop_rect.right + spread,
                            bottom: pop_rect.bottom + spread + 6.0,
                        },
                        radiusX: radius + spread,
                        radiusY: radius + spread,
                    };
                    ctx.FillRoundedRectangle(
                        &raw const sh_rr,
                        &solid(ctx, ColorRgba::new(0.0, 0.0, 0.0, alpha))?,
                    );
                }
            }
        }
        ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, bg_col)?);
        stroke_inset_rounded(ctx, pop_rect, radius, border_col, border_w)?;

        // 放大後的實際卡片預覽圖（高階雙三次插值）
        ctx.DrawBitmap(
            &bmp,
            Some(&raw const dest),
            1.0,
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            None,
            None,
        );

        let dwrite = &gpu.dwrite_factory;
        draw_ui_text(
            ctx,
            dwrite,
            &title,
            12.0,
            600,
            D2D_RECT_F {
                left: layout.footer.left,
                top: layout.footer.top,
                right: layout.footer.right,
                bottom: layout.footer.top + 17.0,
            },
            colors.text_primary,
            1,
        )?;
        draw_ui_text(
            ctx,
            dwrite,
            hint,
            11.0,
            400,
            D2D_RECT_F {
                left: layout.footer.left,
                top: layout.footer.top + 17.0,
                right: layout.footer.right,
                bottom: layout.footer.bottom,
            },
            if on_desktop {
                colors.link_text
            } else {
                colors.text_secondary
            },
            1,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_text_is_vertically_centred_inside_the_field_after_the_icon() {
        let field = FocusRect::new(100.0, 40.0, 500.0, 68.0);
        let text = search_text_rect(field, 18.0);
        assert!((text.left - (100.0 + SEARCH_TEXT_INSET_LEFT)).abs() < 0.01);
        assert!((text.right - (500.0 - SEARCH_TEXT_INSET_RIGHT)).abs() < 0.01);
        assert!(((text.top - field.top) - (field.bottom - text.bottom)).abs() < 0.01);
        // 字比欄位高時不超出欄位
        let tall = search_text_rect(field, 40.0);
        assert!(tall.top >= field.top && tall.bottom <= field.bottom);
    }

    #[test]
    fn search_fill_is_opaque_so_the_native_edit_blends_in() {
        let colors = ManagerColors::for_theme(ThemeMode::Dark, true);
        assert!((search_fill(&colors).a - 1.0).abs() < f32::EPSILON);
        let colors = ManagerColors::for_theme(ThemeMode::Light, false);
        assert!((search_fill(&colors).a - 1.0).abs() < f32::EPSILON);
    }
}
