//! 展示架（小工具庫分頁）與設定頁預覽的 Direct2D 繪製（版面計算在 [`super::gallery`]）。
//!
//! - 頁首（標題、狀態訊息與搜尋欄）固定不捲動，下方的清單捲動並裁在搜尋欄下緣。
//! - 每種內容一張等大的卡片：實際的縮圖（宿主以獨立沙盒實例離屏渲染）、圖示、名稱、「+ 加入」與
//!   「桌面 N 個」；縮圖完成前畫骨架佔位框。整頁共用搜尋欄右側選的尺寸。
//! - 點卡片打開這種內容：它的每種尺寸並排，左上角返回。只有「+ 加入」與拖到桌面會改變桌面。

#![allow(unsafe_code)]

use std::time::Instant;

use deskkit_common::{
    CARD_CORNER_RADIUS_DIP, ColorRgba, ThemeMode, WidgetSize, resolve_category_descriptor,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
    D2D1_ELLIPSE, D2D1_ROUNDED_RECT, ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::Vector2;

use super::a11y::InfoZone;
use super::card_tilt::{CardPlace, CardPose, ShelfCardId, draw_static_emphasis};
use super::gallery::{
    self, ShelfCard, ShelfPackage, ShelfSlot, ShelfTile, THUMB_LABEL_GAP, THUMB_LABEL_H,
    THUMB_SCALE, ThumbKey, ThumbLookup, ThumbState,
};
use super::ia;
use super::retained::{CardFrame, culled};
use super::{
    ButtonKind, CARD_PAD, GROUP_GAP, HitId, HitZone, MANAGER_TAB_GALLERY, ManagerColors,
    ManagerUiState, PageCtx, SYS_NAV_LABELS, SpringVal, button_width, compute_max_content_scroll,
    draw_group_card, draw_icon_badge, draw_ui_paragraph, draw_ui_text, instances, measure_ui_text,
    no_widget_enabled, paint_empty_state_card, paint_recovery_card, paint_welcome_card, solid,
    stroke_inset_rounded,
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
    /// 展示架選的模式（`None` 為小工具目前的設定）
    pub mode: Option<String>,
    /// 相對於捲動視窗的位置（看得見的先做、較遠的不做）
    pub priority: gallery::ThumbPriority,
    /// 卡片中央在視窗中的高度（DIP；由近到遠備好較遠的卡片）
    pub center: f32,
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
///
/// `mode` 指定時以該模式取代目前的 `mode` 設定。
pub fn thumb_key(
    ui: &ManagerUiState,
    widget: usize,
    size: WidgetSize,
    mode: Option<&str>,
) -> Option<ThumbKey> {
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
        mode: mode.map(str::to_string),
        look: gallery::look_signature_with_font(
            ui.theme,
            tone,
            palette.as_deref(),
            eff_font,
            &fonts_sig,
            ui.thumb_backdrop.count(),
        ),
        config: gallery::config_signature(&gallery::config_for_mode(&entry.config_values, mode)),
        content: entry.content_tag.clone(),
        density_milli: gallery::density_milli(ui.dpi_scale),
    })
}

/// 這張預覽目前畫的是不是示意內容（沒有真實資料）。
pub fn shows_sample(ui: &ManagerUiState, w: usize, size: WidgetSize, mode: Option<&str>) -> bool {
    thumb_key(ui, w, size, mode).is_some_and(|key| {
        matches!(
            ui.thumbs.lookup(&key),
            ThumbLookup::Exact(ThumbState::Ready(img)) | ThumbLookup::Stale(_, ThumbState::Ready(img))
                if img.sample
        )
    })
}

/// 展示架清單上的卡片（整頁共用的尺寸）是不是示意內容。
pub fn shelf_card_is_sample(ui: &ManagerUiState, w: usize, mode: Option<&str>) -> bool {
    ui.widgets
        .get(w)
        .and_then(|e| gallery::nearest_size(&e.manifest.widget.sizes, ui.shelf.size))
        .is_some_and(|size| shows_sample(ui, w, size, mode))
}

/// 示意內容旁的標記文字。
const SAMPLE_LABEL: &str = "示意";
/// 標記的文字大小與高度，以及與前面文字的距離。
const SAMPLE_TAG: (f32, f32, f32) = (10.5, 16.0, 6.0);

/// 標記的寬度（不含與前面文字的距離）。
fn sample_tag_width(page: &PageCtx<'_>) -> f32 {
    measure_ui_text(page.dwrite(), SAMPLE_LABEL, SAMPLE_TAG.0, 500).ceil() + 12.0
}

/// 「示意」：畫在圖片外、名稱或尺寸後面的淡底小標記，左緣在 `left`，在 `row` 中垂直置中。
unsafe fn draw_sample_tag(
    page: &PageCtx<'_>,
    left: f32,
    row: D2D_RECT_F,
) -> Result<(), RenderError> {
    let (text, height, _) = SAMPLE_TAG;
    let top = f32::midpoint(row.top, row.bottom) - height * 0.5;
    let bounds = FocusRect::new(left, top, left + sample_tag_width(page), top + height);
    let radius = height * 0.5;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if page.colors.high_contrast {
            let border = page.colors.text_primary;
            stroke_inset_rounded(page.ctx, rect(bounds), radius, border, 1.0)?;
        } else {
            let rr = D2D1_ROUNDED_RECT {
                rect: rect(bounds),
                radiusX: radius,
                radiusY: radius,
            };
            let fill = solid(page.ctx, neutral_fill(page.colors, 0.07))?;
            page.ctx.FillRoundedRectangle(&raw const rr, &fill);
        }
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            SAMPLE_LABEL,
            text,
            500,
            rect(bounds),
            page.colors.text_secondary,
            1,
        )
    }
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

/// 畫一張卡片的縮圖（含佔位、失敗與舊縮圖暫代）；`card` 為縮圖卡片（不含陰影），`display_scale` 為它
/// 相對於桌面實際大小的比例。展示架與設定頁預覽的卡片都只由這裡繪製。
///
/// 剛產生的縮圖在骨架佔位框上以約 150 ms 淡入（`FP-15`）；骨架的示意條同時以 `1 - 不透明度` 淡出，
/// 不會從半透明的縮圖底下透出來。舊縮圖暫代時直接換上，不閃爍。`tilt` 為展示架的卡片身分，滑過時依它
/// 傾斜或加上靜態外框（`T2.3`）；設定頁預覽沒有。
unsafe fn draw_thumbnail(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    key: &ThumbKey,
    card: FocusRect,
    display_scale: f32,
    tilt: Option<&ShelfCardId>,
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
            // 骨架與桌面卡片同形：圓角依顯示比例縮小
            let radius = CARD_CORNER_RADIUS_DIP * display_scale;
            draw_thumb_skeleton(page, card, radius, failed.is_some(), 1.0 - opacity)?;
        }
        if let Some(bmp) = bitmap {
            // 快取的陰影外擴以縮圖比例記錄；以其他比例顯示（設定頁預覽）時等比換算
            let place = CardPlace {
                card: rect(card),
                outset: outset * display_scale / THUMB_SCALE,
                radius: CARD_CORNER_RADIUS_DIP * display_scale,
            };
            let pose = tilt.map_or(CardPose::FLAT, |id| ui.shelf_tilt.deck.pose(id));
            let renderer = &mut ui.shelf_tilt.renderer;
            renderer.draw(page.ctx, &bmp, &place, pose, opacity)?;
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
        if tilt.is_some_and(|id| ui.shelf_tilt.deck.emphasized(id)) {
            let place = CardPlace {
                card: rect(card),
                outset: 0.0,
                radius: CARD_CORNER_RADIUS_DIP * display_scale,
            };
            let color = if page.colors.high_contrast {
                page.colors.accent
            } else {
                page.colors.accent_ui
            };
            draw_static_emphasis(page.ctx, &place, color)?;
        }
    }
    Ok(())
}

/// 骨架佔位框：與卡片同形、以小工具卡片表面色填滿的圓角底，加兩條低對比的「標題」與「數值」示意條
/// （高對比與失敗時只畫外框）。`bars_alpha` 為示意條的不透明度倍率（縮圖淡入時跟著淡出）。
unsafe fn draw_thumb_skeleton(
    page: &PageCtx<'_>,
    card: FocusRect,
    radius: f32,
    failed: bool,
    bars_alpha: f32,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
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

/// 展示架上的一種內容：套件的一個模式，或沒有模式的整個套件。
#[derive(Debug, Clone, PartialEq)]
pub struct ShelfContent {
    /// `ui.widgets` 的索引（套件的第一個實例）
    pub widget: usize,
    /// 模式（沒有模式的套件為 `None`）
    pub mode: Option<String>,
    /// 名稱（與側邊欄、設定頁相同）
    pub name: String,
    /// 整頁共用的尺寸，不支援時為最接近的一個；載入失敗的套件為 `None`（整個套件一列，說明原因）
    pub size: Option<WidgetSize>,
}

impl ShelfContent {
    /// 以 `size` 顯示的那張卡片。
    fn card(&self, size: WidgetSize) -> ShelfCard {
        ShelfCard {
            mode: self.mode.clone(),
            size,
        }
    }
}

/// 展示架的一類內容。
#[derive(Debug, Clone, PartialEq)]
pub struct ShelfGroup {
    /// 類別名稱
    pub name: String,
    /// 依套件名稱與模式順序
    pub contents: Vec<ShelfContent>,
}

/// 目前生效的類別：搜尋時找全部；選中的自訂類別已刪除時回到全部。
pub fn active_shelf_category(ui: &ManagerUiState) -> ia::ShelfCategoryRow {
    let rows = shelf_category_rows(ui);
    let searching = !gallery::query_terms(&ui.gallery_query).is_empty();
    rows.iter()
        .find(|row| !searching && row.id == ui.shelf.category)
        .or_else(|| rows.first())
        .cloned()
        .unwrap_or(ia::ShelfCategoryRow {
            id: ia::SHELF_CATEGORY_ALL.to_string(),
            name: String::new(),
            hue: None,
        })
}

/// 「返回」會回到的清單名稱：搜尋結果，或側邊欄選中的那一列（「全部」或類別）。
pub fn list_label(ui: &ManagerUiState) -> String {
    if gallery::query_terms(&ui.gallery_query).is_empty() {
        active_shelf_category(ui).name
    } else {
        "搜尋結果".to_string()
    }
}

/// 側邊欄要標出的類別：小工具庫目前的類別，或開啟中頁面的小工具所屬的類別（清單上沒有它自己的列時）。
pub fn highlighted_category(ui: &ManagerUiState) -> Option<String> {
    if ui.active_tab == super::MANAGER_TAB_GALLERY {
        return Some(active_shelf_category(ui).id);
    }
    let w = ui
        .active_tab
        .checked_sub(super::MANAGER_FIRST_WIDGET_TAB)
        .filter(|w| ui.sidebar.widget_y(*w).is_none())?;
    let entry = ui.widgets.get(w)?;
    Some(ia::shelf_category_of(
        &entry.category_id,
        &ui.custom_categories,
    ))
}

/// 側邊欄列出的類別（有未分類的套件時才有「未分類」）。
pub fn shelf_category_rows(ui: &ManagerUiState) -> Vec<ia::ShelfCategoryRow> {
    let has_other = ui.gallery_order.iter().any(|&w| {
        ui.widgets.get(w).is_some_and(|e| {
            ia::shelf_category_of(&e.category_id, &ui.custom_categories)
                == deskkit_common::CATEGORY_OTHER
        })
    });
    ia::shelf_categories(&ui.custom_categories, has_other)
}

/// 第 `w` 個小工具在展示架上的內容；只列出符合目前搜尋的。
fn package_contents(ui: &ManagerUiState, w: usize) -> Vec<ShelfContent> {
    let Some(entry) = ui.widgets.get(w) else {
        return Vec::new();
    };
    let widget = &entry.manifest.widget;
    let modes = gallery::shelf_modes(&entry.manifest);
    let category = resolve_category_descriptor(&entry.category_id, &ui.custom_categories).name;
    let mut found = gallery::matching_contents(
        &gallery::query_terms(&ui.gallery_query),
        &ShelfPackage {
            id: &widget.id,
            name: &widget.name,
            description: &widget.description,
            category: &category,
            modes: &modes,
        },
    );
    let size = gallery::nearest_size(&widget.sizes, ui.shelf.size).filter(|_| !entry.load_failed);
    if size.is_none() && !found.is_empty() {
        // 整個套件都無法載入：只說明一次
        found = vec![None];
    }
    found
        .into_iter()
        .map(|mode| ShelfContent {
            widget: w,
            name: instances::content_name(&entry.manifest, mode.as_deref()),
            mode,
            size,
        })
        .collect()
}

/// 展示架要列出的內容：符合選中的類別（搜尋時為全部），依類別分組，同一類依套件名稱與模式順序。
pub fn shelf_groups(ui: &ManagerUiState) -> Vec<ShelfGroup> {
    let active = active_shelf_category(ui).id;
    shelf_category_rows(ui)
        .into_iter()
        .filter(|row| active == ia::SHELF_CATEGORY_ALL || active == row.id)
        .map(|row| ShelfGroup {
            contents: ui
                .gallery_order
                .iter()
                .filter(|&&w| {
                    ui.widgets.get(w).is_some_and(|entry| {
                        ia::shelf_category_of(&entry.category_id, &ui.custom_categories) == row.id
                    })
                })
                .flat_map(|&w| package_contents(ui, w))
                .collect(),
            name: row.name,
        })
        .filter(|group| !group.contents.is_empty())
        .collect()
}

/// 版面計算的輸入。
fn shelf_slots(groups: &[ShelfGroup]) -> Vec<Vec<ShelfSlot>> {
    let slot = |c: &ShelfContent| c.size.map_or(ShelfSlot::Notice, ShelfSlot::Card);
    groups
        .iter()
        .map(|group| group.contents.iter().map(slot).collect())
        .collect()
}

/// 換整頁共用的尺寸：卡片高度跟著變，捲動位置移到原本看著的那些卡片。
pub fn choose_size(ui: &mut ManagerUiState, size: WidgetSize) {
    let before = (shelf_slots(&shelf_groups(ui)), ui.shelf.size);
    ui.shelf.size = size;
    let Some((lead, width)) = ui.shelf_view else {
        return;
    };
    let top = ui.content_scroll.target - lead;
    if top <= 0.0 {
        return;
    }
    let after = shelf_slots(&shelf_groups(ui));
    let old = gallery::layout_shelf(&before.0, before.1, width);
    let new = gallery::layout_shelf(&after, size, width);
    let max = compute_max_content_scroll(ui) + new.height - old.height;
    let next = gallery::keep_in_view(&old, &new, top) + lead;
    ui.content_scroll = SpringVal::new(next.min(max).max(0.0));
}

/// 打開中的內容；套件已移除、無法載入或不再支援這個模式時為 `None`（回到清單）。
pub fn opened_content(ui: &ManagerUiState) -> Option<ShelfContent> {
    let opened = ui.shelf.opened.as_ref()?;
    let (w, entry) = ui.gallery_order.iter().find_map(|&w| {
        let entry = ui.widgets.get(w)?;
        (entry.manifest.widget.id == opened.package).then_some((w, entry))
    })?;
    let modes = gallery::shelf_modes(&entry.manifest);
    let known = match &opened.mode {
        Some(mode) => modes.iter().any(|(value, _)| value == mode),
        None => modes.is_empty(),
    };
    if !known || entry.load_failed {
        return None;
    }
    Some(ShelfContent {
        widget: w,
        mode: opened.mode.clone(),
        name: instances::content_name(&entry.manifest, opened.mode.as_deref()),
        size: Some(gallery::nearest_size(
            &entry.manifest.widget.sizes,
            ui.shelf.size,
        )?),
    })
}

/// 桌面上每一個相同內容的尺寸（見 [`gallery::desktop_sizes`]）。
pub fn content_desktop_sizes(ui: &ManagerUiState, w: usize, mode: Option<&str>) -> Vec<WidgetSize> {
    let Some(entry) = ui.widgets.get(w) else {
        return Vec::new();
    };
    let package = &entry.manifest.widget.id;
    gallery::desktop_sizes(
        ui.widgets
            .iter()
            .filter(|e| e.enabled && e.manifest.widget.id == *package)
            .map(|e| {
                (
                    e.manifest.widget.id.as_str(),
                    !e.safe_mode_paused,
                    gallery::instance_mode(&e.manifest, &e.config_values),
                    e.selected_size,
                )
            }),
        package,
        mode,
    )
}

/// 桌面上的都是同一種尺寸、但不是卡片上的 `shown` 時，回傳那個尺寸：「桌面 N 個」後面要寫出來，
/// 才不會以為放的是眼前這一種。
fn placed_in_other_size(placed: &[WidgetSize], shown: WidgetSize) -> Option<WidgetSize> {
    let first = *placed.first()?;
    (first != shown && placed.iter().all(|size| *size == first)).then_some(first)
}

/// 桌面上第一個顯示這種內容的小工具（打開內容時「設定…」前往它的設定頁）。
fn placed_instance(ui: &ManagerUiState, content: &ShelfContent) -> Option<usize> {
    let package = &ui.widgets.get(content.widget)?.manifest.widget.id;
    ui.widgets.iter().position(|e| {
        e.enabled
            && e.manifest.widget.id == *package
            && gallery::instance_mode(&e.manifest, &e.config_values) == content.mode
    })
}

/// 尺寸選擇一段的寬度：每段是照比例畫的卡片外形，名稱由螢幕閱讀器朗讀。
const SIZE_SEG_W: f32 = 34.0;
/// 尺寸選擇的外形中一格的邊長。
const SIZE_CELL: f32 = 4.2;
/// 搜尋欄與尺寸選擇的距離。
const HEADER_CONTROL_GAP: f32 = 12.0;
/// 打開一種內容時，前往設定頁的按鈕文字。
const SETTINGS_LABEL: &str = "設定…";
/// 打開一種內容時的一句說明。
const OPENED_HINT: &str = "拖到桌面，或按「加入」";

/// 單一膠囊項目（字型選擇列共用的換列排版）。
pub struct CategoryPillSpec {
    /// 顯示文字
    pub label: String,
    /// 可選 6 DIP 彩色標籤圓點色相角（`None` 不畫或中性）
    pub dot_hue: Option<u16>,
    /// 是否為目前選中狀態
    pub selected: bool,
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
        // 1. 可捲動的清單（裁在搜尋欄下緣）
        ctx.PushAxisAlignedClip(
            &D2D_RECT_F {
                left: page.x0 - 8.0,
                top: list_clip,
                right: page.x1 + 8.0,
                bottom: ui.window_height_dip,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
        let list_res = paint_gallery_list(&list_page, ui, list_clip);
        ui.frame.list = Some(D2D_RECT_F {
            left: page.x0 - 8.0,
            top: list_clip,
            right: page.x1 + 8.0,
            bottom: ui.window_height_dip,
        });
        ctx.PopAxisAlignedClip();
        let list_end = list_res?;

        // 2. 固定的頁首：標題與狀態訊息
        let header_page = PageCtx {
            top: fixed_top,
            ..list_page
        };
        // 打開一種內容時標題是它的名稱；選了類別時是類別名稱
        let category = active_shelf_category(ui);
        let list_name = if category.id == ia::SHELF_CATEGORY_ALL {
            SYS_NAV_LABELS[MANAGER_TAB_GALLERY]
        } else {
            category.name.as_str()
        };
        let row = FocusRect::new(
            page.x0,
            fixed_top + SEARCH_OFFSET,
            page.x1,
            fixed_top + SEARCH_OFFSET + SEARCH_H,
        );
        if let Some(content) = opened_content(ui) {
            header_page.header(&content.name, 0.0, ui)?;
            paint_opened_bar(page, ui, &content, row)?;
        } else {
            header_page.header(list_name, 0.0, ui)?;
            // 3. 搜尋欄與整頁共用的尺寸
            #[allow(clippy::cast_precision_loss)]
            let sizes_w = SIZE_SEG_W * gallery::SHELF_SIZES.len() as f32;
            let field = FocusRect::new(
                row.left,
                row.top,
                row.right - sizes_w - HEADER_CONTROL_GAP,
                row.bottom,
            );
            paint_search_field(page, ui, field)?;
            ui.search_rect = Some(field);
            ui.hits.push(HitZone {
                id: HitId::GallerySearch,
                rect: rect(field),
            });
            let track = FocusRect::new(row.right - sizes_w, row.top, row.right, row.bottom);
            paint_size_choice(page, ui, track)?;
        }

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

/// 清單內容：打開中的內容，或歡迎說明、空狀態、找不到結果的說明與每種內容的卡片。回傳內容底端的 Y 座標。
unsafe fn paint_gallery_list(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    list_clip: f32,
) -> Result<f32, RenderError> {
    let mut y = page.top;
    let searching = !gallery::query_terms(&ui.gallery_query).is_empty();
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if let Some(content) = opened_content(ui) {
            return paint_opened_sizes(page, ui, &content, y, list_clip);
        }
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
        let groups = shelf_groups(ui);
        if groups.is_empty() {
            return paint_no_results(page, ui, y, searching);
        }
        let slots = shelf_slots(&groups);
        let width = page.x1 - page.x0;
        ui.shelf_view = Some((y + ui.content_scroll.current - list_clip, width));
        let layout = gallery::layout_shelf(&slots, ui.shelf.size, width);
        for (group, top) in groups.iter().zip(&layout.headings) {
            paint_heading(page, ui, &group.name, y + top, list_clip)?;
        }
        let mut cells = Vec::new();
        for (content, tile) in groups
            .iter()
            .flat_map(|group| &group.contents)
            .zip(layout.groups.iter().flatten())
        {
            let tile = offset_tile(tile, page.x0, y);
            match content.size {
                Some(size) => cells.push(ShelfCell {
                    content,
                    size,
                    tile,
                    opened: false,
                }),
                None => paint_notice(page, ui, content.widget, tile.frame, list_clip)?,
            }
        }
        paint_cells(page, ui, &cells, list_clip)?;
        Ok(y + layout.height)
    }
}

/// 沒有任何區塊：搜尋沒有結果、類別裡沒有小工具，或根本沒有安裝任何小工具。
unsafe fn paint_no_results(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
    searching: bool,
) -> Result<f32, RenderError> {
    let category = active_shelf_category(ui);
    let (title, caption) = if searching {
        (
            format!("找不到符合「{}」的小工具", ui.gallery_query.trim()),
            "請試試其他名稱；按 Esc 清除搜尋。",
        )
    } else if category.id != ia::SHELF_CATEGORY_ALL {
        (
            format!("「{}」裡還沒有小工具", category.name),
            "安裝屬於這個類別的小工具後，會出現在這裡。",
        )
    } else {
        (
            "尚未安裝任何小工具".to_string(),
            "到「系統」安裝小工具套件，或還原內建小工具。",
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

/// 展示架上一張卡片這一幀要畫的內容（座標為視窗座標）。
struct ShelfCell<'a> {
    content: &'a ShelfContent,
    size: WidgetSize,
    tile: ShelfTile,
    /// 打開中的內容：名稱列寫尺寸
    opened: bool,
}

/// 清單座標換算成視窗座標。
fn offset_tile(tile: &ShelfTile, dx: f32, dy: f32) -> ShelfTile {
    let place = |r: FocusRect| FocusRect::new(r.left + dx, r.top + dy, r.right + dx, r.bottom + dy);
    ShelfTile {
        frame: place(tile.frame),
        picture: place(tile.picture),
        scale: tile.scale,
        title: place(tile.title),
        action: place(tile.action),
    }
}

/// 類別標題：一行小字，與卡片左緣對齊。
unsafe fn paint_heading(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    name: &str,
    top: f32,
    list_clip: f32,
) -> Result<(), RenderError> {
    let bounds = FocusRect::new(page.x0 + 2.0, top, page.x1, top + gallery::HEADING_H);
    ui.info_zones.push(InfoZone {
        key: format!("shelf:heading:{name}"),
        name: name.to_string(),
        help: String::new(),
        rect: bounds,
        live: false,
    });
    if bounds.bottom < list_clip || bounds.top > ui.window_height_dip {
        return Ok(());
    }
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            name,
            12.5,
            600,
            rect(bounds),
            page.colors.text_secondary,
            0,
        )
    }
}

/// 打開中的內容：它的每種尺寸並排。
unsafe fn paint_opened_sizes(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    content: &ShelfContent,
    y: f32,
    list_clip: f32,
) -> Result<f32, RenderError> {
    let sizes = ui
        .widgets
        .get(content.widget)
        .map(|e| gallery::by_area(&e.manifest.widget.sizes))
        .unwrap_or_default();
    let (tiles, height) = gallery::layout_sizes(&sizes, page.x1 - page.x0);
    let cells: Vec<ShelfCell<'_>> = sizes
        .into_iter()
        .zip(&tiles)
        .map(|(size, tile)| ShelfCell {
            content,
            size,
            tile: offset_tile(tile, page.x0, y),
            opened: true,
        })
        .collect();
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe { paint_cells(page, ui, &cells, list_clip)? };
    Ok(y + height)
}

/// 打開中的內容的頁首：返回清單、一句說明，已在桌面上時另有「設定…」。
unsafe fn paint_opened_bar(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    content: &ShelfContent,
    row: FocusRect,
) -> Result<(), RenderError> {
    let label = format!("‹ {}", list_label(ui));
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let back = page.button_right(
            row.left + button_width(page.dwrite(), &label),
            row.top,
            row.height(),
            &label,
            ButtonKind::Normal,
            ui.hovered == Some(HitId::ShelfBack),
        )?;
        ui.hits.push(HitZone {
            id: HitId::ShelfBack,
            rect: back,
        });
        let mut right = row.right;
        if let Some(w) = placed_instance(ui, content) {
            let settings = page.button_right(
                right,
                row.top,
                row.height(),
                SETTINGS_LABEL,
                ButtonKind::Normal,
                ui.hovered == Some(HitId::GallerySettings(w)),
            )?;
            ui.hits.push(HitZone {
                id: HitId::GallerySettings(w),
                rect: settings,
            });
            right = settings.left;
        }
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            OPENED_HINT,
            12.0,
            400,
            D2D_RECT_F {
                left: back.right + HEADER_CONTROL_GAP,
                right: right - HEADER_CONTROL_GAP,
                ..rect(row)
            },
            page.colors.text_secondary,
            0,
        )
    }
}

/// 整頁共用的尺寸：以卡片外形表示的切換鈕，由小到大。
unsafe fn paint_size_choice(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    track: FocusRect,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if page.colors.high_contrast {
            let border = page.colors.text_primary;
            stroke_inset_rounded(page.ctx, rect(track), VIEW_TOGGLE_RADIUS, border, 1.0)?;
        } else {
            let rr = D2D1_ROUNDED_RECT {
                rect: rect(track),
                radiusX: VIEW_TOGGLE_RADIUS,
                radiusY: VIEW_TOGGLE_RADIUS,
            };
            page.ctx
                .FillRoundedRectangle(&raw const rr, &solid(page.ctx, page.colors.seg_track)?);
        }
        let mut left = track.left;
        for size in gallery::SHELF_SIZES {
            let seg = FocusRect::new(left, track.top, left + SIZE_SEG_W, track.bottom);
            let hit = HitId::ShelfSize(size);
            let hovered = ui.hovered.as_ref() == Some(&hit);
            draw_size_segment(page, size, seg, ui.shelf.size == size, hovered)?;
            ui.hits.push(HitZone {
                id: hit,
                rect: rect(seg),
            });
            left = seg.right;
        }
    }
    Ok(())
}

/// 展示架的卡片：先畫底，再畫小工具的畫面（傾斜中的最後畫），名稱與「加入」疊在最上面，永遠平放且
/// 不被投影蓋住。
unsafe fn paint_cells(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    cells: &[ShelfCell<'_>],
    list_clip: f32,
) -> Result<(), RenderError> {
    let bottom = ui.window_height_dip;
    let shown = |r: FocusRect| r.bottom >= list_clip && r.top <= bottom;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let mut pictures = Vec::new();
        for cell in cells.iter().filter(|cell| shown(cell.tile.frame)) {
            if !culled(&rect(cell.tile.frame)) {
                draw_group_card(page.ctx, rect(cell.tile.frame), page.colors)?;
            }
            let mode = cell.content.mode.as_deref();
            let id = ui.shelf_card_id(cell.content.widget, mode, cell.size);
            let layer = id
                .as_ref()
                .map_or(0, |id| ui.shelf_tilt.deck.paint_layer(id));
            pictures.push((layer, id, cell));
        }
        pictures.sort_by_key(|(layer, ..)| *layer);
        for (_, id, cell) in pictures {
            let mode = cell.content.mode.as_deref();
            if let Some(key) = thumb_key(ui, cell.content.widget, cell.size, mode) {
                let tile = &cell.tile;
                let widget = cell.content.widget;
                let (frame, picture) = (rect(tile.frame), rect(tile.picture));
                let card = CardFrame::new(key.clone(), id.clone(), widget, frame, picture);
                let skip = culled(&card.reach);
                ui.frame.cards.push(card);
                if !skip {
                    draw_thumbnail(page, ui, &key, tile.picture, tile.scale, id.as_ref())?;
                }
            }
        }
        for cell in cells {
            paint_cell_labels(page, ui, cell, shown(cell.tile.frame), list_clip)?;
        }
    }
    Ok(())
}

/// 尺寸選擇的圓角（與側邊欄的分段切換相同）。
const VIEW_TOGGLE_RADIUS: f32 = 6.0;

/// 切換鈕的一段：選中時浮起的底塊，高對比時為實心強調色。
unsafe fn draw_size_segment(
    page: &PageCtx<'_>,
    size: WidgetSize,
    seg: FocusRect,
    selected: bool,
    hovered: bool,
) -> Result<(), RenderError> {
    let colors = page.colors;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if selected {
            let thumb = seg.inflate(-2.0);
            let rr = D2D1_ROUNDED_RECT {
                rect: rect(thumb),
                radiusX: VIEW_TOGGLE_RADIUS - 1.5,
                radiusY: VIEW_TOGGLE_RADIUS - 1.5,
            };
            let fill = if colors.high_contrast {
                colors.accent
            } else {
                colors.seg_thumb
            };
            page.ctx
                .FillRoundedRectangle(&raw const rr, &solid(page.ctx, fill)?);
        }
        let color = match (selected, colors.high_contrast) {
            (true, true) => colors.selected_text,
            (false, false) if !hovered => colors.text_secondary,
            _ => colors.text_primary,
        };
        let (cols, rows) = size.grid_span();
        #[allow(clippy::cast_precision_loss)]
        let (w, h) = (cols as f32 * SIZE_CELL, rows as f32 * SIZE_CELL);
        let center = (
            f32::midpoint(seg.left, seg.right),
            f32::midpoint(seg.top, seg.bottom),
        );
        let shape = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: center.0 - w * 0.5,
                top: center.1 - h * 0.5,
                right: center.0 + w * 0.5,
                bottom: center.1 + h * 0.5,
            },
            radiusX: 1.8,
            radiusY: 1.8,
        };
        page.ctx
            .FillRoundedRectangle(&raw const shape, &solid(page.ctx, color)?);
        Ok(())
    }
}

/// 以主文字色的低透明度當按鈕底色：深色與淺色的卡片底上都看得出來（淺色的控制項底色與卡片同為白色）。
fn neutral_fill(colors: &ManagerColors, alpha: f32) -> ColorRgba {
    let c = colors.text_primary;
    ColorRgba::new(c.r, c.g, c.b, alpha)
}

/// 一張卡片的名稱列與「加入」列。命中區與待產生的縮圖全部登記，只畫看得見的。
///
/// 安全模式暫停中的小工具還不在桌面上：以「載入」取代「加入」。
unsafe fn paint_cell_labels(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    cell: &ShelfCell<'_>,
    visible: bool,
    list_clip: f32,
) -> Result<(), RenderError> {
    let (w, tile) = (cell.content.widget, &cell.tile);
    let ShelfCard { mode, size } = cell.content.card(cell.size);
    let Some(entry) = ui.widgets.get(w) else {
        return Ok(());
    };
    let paused = entry.enabled && entry.safe_mode_paused;
    let icon = instances::content_icon(&entry.manifest.widget.id, mode.as_deref());
    if let Some(key) = thumb_key(ui, w, size, mode.as_deref()) {
        let (top, bottom) = (tile.picture.top, tile.picture.bottom);
        ui.thumb_wants.push(ThumbWant {
            key,
            widget: w,
            size,
            mode: mode.clone(),
            priority: gallery::thumb_priority(top, bottom, list_clip, ui.window_height_dip),
            center: f32::midpoint(top, bottom),
        });
    }
    let open = HitId::ShelfOpen(w, mode.clone());
    let picture = HitId::ShelfCard(w, mode.clone(), size);
    let (label, button) = if paused {
        (LOAD_LABEL, HitId::RetryWidget(w))
    } else {
        (ADD_LABEL, HitId::ShelfAdd(w, mode.clone(), size))
    };
    let button_w = measure_ui_text(page.dwrite(), label, 12.0, 500).ceil() + 22.0;
    let action = tile.action;
    // 與名稱同一列時按鈕靠右、數量在它左邊；否則按鈕靠左、數量在右邊
    let one_row = tile.title.right <= action.left;
    let left = if one_row {
        action.right - button_w
    } else {
        action.left
    };
    let bounds = FocusRect::new(left, action.top, left + button_w, action.bottom);
    if visible {
        let mut placed = content_desktop_sizes(ui, w, mode.as_deref());
        if cell.opened {
            placed.retain(|s| *s == size);
        }
        let lit = [&open, &picture, &button]
            .into_iter()
            .any(|hit| ui.hovered.as_ref() == Some(hit));
        // SAFETY: 呼叫端確保位於有效繪製階段。
        unsafe {
            let sample = shows_sample(ui, w, size, mode.as_deref());
            let title_right = draw_cell_title(page, ui.shelf.size, cell, icon, sample)?;
            // 滑到卡片上時按鈕也亮起：提示要按的是這裡
            draw_add_button(page, label, bounds, lit)?;
            if !placed.is_empty() {
                let width =
                    |text: &str| measure_ui_text(page.dwrite(), text, COUNT_TEXT, 400).ceil() + 1.0;
                let room = if one_row {
                    bounds.left - title_right - 8.0
                } else {
                    action.right - bounds.right
                } - 10.0
                    - COUNT_DOT_W;
                let mut text = format!("桌面 {} 個", placed.len());
                if let Some(other) = placed_in_other_size(&placed, size) {
                    let full = format!("{text} · {}", instances::size_short(other));
                    if width(&full) <= room {
                        text = full;
                    }
                }
                // 名稱後面有「示意」而放不下時只留數量（綠點與朗讀內容不變）
                if width(&text) > room + 3.0 {
                    text = format!("{} 個", placed.len());
                }
                let left = if one_row {
                    bounds.left - 10.0 - COUNT_DOT_W - width(&text)
                } else {
                    bounds.right + 10.0
                };
                draw_count_badge(page, &text, left, action)?;
            }
        }
    }
    if !cell.opened {
        ui.hits.push(HitZone {
            id: open,
            rect: rect(tile.frame),
        });
    }
    ui.hits.push(HitZone {
        id: picture,
        rect: rect(tile.picture),
    });
    ui.hits.push(HitZone {
        id: button,
        rect: rect(bounds),
    });
    Ok(())
}

/// 卡片下方按鈕的文字。
const ADD_LABEL: &str = "+ 加入";
/// 安全模式暫停中，取代「加入」的按鈕文字。
const LOAD_LABEL: &str = "載入";
/// 「桌面 N 個」的文字大小。
const COUNT_TEXT: f32 = 11.5;
/// 「桌面 N 個」前面的綠點與間距。
const COUNT_DOT_W: f32 = 10.0;
/// 名稱列的圖示大小與它到名稱的距離。
const TITLE_ICON: (f32, f32) = (20.0, 7.0);

/// 卡片名稱：圖示與內容名稱，不支援整頁共用的尺寸時後面寫出實際尺寸；打開中的內容只寫尺寸。
/// 畫面是示意內容時最後加上「示意」。回傳文字與標記的右緣。
unsafe fn draw_cell_title(
    page: &PageCtx<'_>,
    shelf_size: WidgetSize,
    cell: &ShelfCell<'_>,
    icon: &str,
    sample: bool,
) -> Result<f32, RenderError> {
    let mut row = rect(cell.tile.title);
    let dwrite = page.dwrite();
    let primary = page.colors.text_primary;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let name = if cell.opened {
            gallery::size_name(cell.size)
        } else {
            let slot = D2D_RECT_F {
                right: row.left + TITLE_ICON.0,
                ..row
            };
            draw_icon_badge(
                page.ctx,
                page.gpu,
                page.stroke,
                icon,
                slot,
                page.colors,
                false,
            )?;
            row.left = slot.right + TITLE_ICON.1;
            cell.content.name.as_str()
        };
        draw_ui_text(page.ctx, dwrite, name, 12.5, 600, row, primary, 0)?;
        let mut right = row.left + measure_ui_text(dwrite, name, 12.5, 600).ceil();
        if !cell.opened && cell.size != shelf_size {
            row.left = right + 6.0;
            let size = instances::size_short(cell.size);
            let muted = page.colors.text_secondary;
            draw_ui_text(page.ctx, dwrite, size, 12.0, 400, row, muted, 0)?;
            right = row.left + measure_ui_text(dwrite, size, 12.0, 400).ceil();
        }
        if sample {
            draw_sample_tag(page, right + SAMPLE_TAG.2, row)?;
            right += SAMPLE_TAG.2 + sample_tag_width(page);
        }
        Ok(right)
    }
}

/// 「+ 加入」：平時是安靜的淡底膠囊，滑鼠移到卡片或按鈕上時變成強調色。
unsafe fn draw_add_button(
    page: &PageCtx<'_>,
    label: &str,
    bounds: FocusRect,
    lit: bool,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let radius = bounds.height() * 0.5;
    let rr = D2D1_ROUNDED_RECT {
        rect: rect(bounds),
        radiusX: radius,
        radiusY: radius,
    };
    let (fill, text) = if lit {
        (Some(colors.accent), colors.accent_text)
    } else if colors.high_contrast {
        (None, colors.text_primary)
    } else {
        (Some(neutral_fill(colors, 0.07)), colors.link_text)
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if let Some(fill) = fill {
            page.ctx
                .FillRoundedRectangle(&raw const rr, &solid(page.ctx, fill)?);
        }
        if colors.high_contrast {
            stroke_inset_rounded(page.ctx, rect(bounds), radius, colors.text_primary, 1.0)?;
        }
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            label,
            12.0,
            500,
            rect(bounds),
            text,
            1,
        )
    }
}

/// 「桌面 N 個」：綠點與側邊欄「顯示在桌面」的標記相同。
unsafe fn draw_count_badge(
    page: &PageCtx<'_>,
    text: &str,
    left: f32,
    row: FocusRect,
) -> Result<(), RenderError> {
    let dot = circle(
        Vector2 {
            X: left + 3.0,
            Y: f32::midpoint(row.top, row.bottom),
        },
        3.0,
    );
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.ctx
            .FillEllipse(&raw const dot, &solid(page.ctx, page.colors.status_on)?);
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            text,
            COUNT_TEXT,
            400,
            D2D_RECT_F {
                left: left + COUNT_DOT_W,
                ..rect(row)
            },
            page.colors.text_secondary,
            0,
        )
    }
}

/// 載入失敗或不相容的套件：整列說明原因，並直接附上「重新安裝…」與「解除安裝」（不畫空白縮圖）。
unsafe fn paint_notice(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w: usize,
    frame: FocusRect,
    list_clip: f32,
) -> Result<(), RenderError> {
    use deskkit_common::ui_copy::{LABEL_REINSTALL, LABEL_UNINSTALL};
    let Some(entry) = ui.widgets.get(w).cloned() else {
        return Ok(());
    };
    let reason = entry
        .status_note
        .clone()
        .unwrap_or_else(|| "這個小工具無法載入，暫時無法預覽或加入桌面。".to_string());
    let icon = FocusRect::new(
        page.x0 + CARD_PAD,
        frame.top + 12.0,
        page.x0 + CARD_PAD + 28.0,
        frame.top + 40.0,
    );
    let text_left = icon.right + 12.0;
    let reason_rect = FocusRect::new(
        text_left,
        frame.top + 32.0,
        page.x1 - CARD_PAD,
        frame.top + 68.0,
    );
    let btn_y = frame.bottom - 12.0 - 24.0;
    let busy = ui.busy_task.is_some();
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if frame.bottom >= list_clip && frame.top <= ui.window_height_dip {
            draw_group_card(page.ctx, rect(frame), page.colors)?;
            draw_icon_badge(
                page.ctx,
                page.gpu,
                page.stroke,
                instances::package_icon(&entry.manifest.widget.id),
                rect(icon),
                page.colors,
                false,
            )?;
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                &entry.manifest.widget.name,
                13.0,
                600,
                D2D_RECT_F {
                    left: text_left,
                    top: frame.top + 11.0,
                    right: page.x1 - CARD_PAD,
                    bottom: frame.top + 31.0,
                },
                page.colors.text_primary,
                0,
            )?;
            draw_ui_paragraph(
                page.ctx,
                page.dwrite(),
                &reason,
                12.0,
                rect(reason_rect),
                page.colors.danger_text,
            )?;
        }
        // 由右往左
        let mut right = page.x1 - CARD_PAD;
        for (id, label) in [
            (HitId::WidgetUninstall(w), LABEL_UNINSTALL),
            (HitId::ReinstallWidget(w), LABEL_REINSTALL),
        ] {
            let kind = if busy {
                ButtonKind::Disabled
            } else {
                ButtonKind::Normal
            };
            let hovered = !busy && ui.hovered.as_ref() == Some(&id);
            let bounds = page.button_right(right, btn_y, 24.0, label, kind, hovered)?;
            right = bounds.left - 8.0;
            let zones = if busy {
                &mut ui.inert_hits
            } else {
                &mut ui.hits
            };
            zones.push(HitZone { id, rect: bounds });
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

/// 設定頁預覽的漸層舞台距卡片邊緣 (DIP)。
const DETAIL_STAGE_INSET: f32 = 6.0;
/// 設定頁預覽卡上下距漸層舞台邊緣 (DIP)：卡片投影完整落在舞台內。
const DETAIL_STAGE_PAD: f32 = 16.0;

/// 設定頁預覽下方的說明；`sample` 時後面接「示意」，兩者一起置中。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
unsafe fn draw_detail_caption(
    page: &PageCtx<'_>,
    caption: &str,
    sample: bool,
    label: FocusRect,
) -> Result<(), RenderError> {
    let caption_w = measure_ui_text(page.dwrite(), caption, 11.5, 400).ceil() + 1.0;
    let tag_w = if sample {
        SAMPLE_TAG.2 + sample_tag_width(page)
    } else {
        0.0
    };
    let left = f32::midpoint(label.left, label.right) - f32::midpoint(caption_w, tag_w);
    let row = D2D_RECT_F {
        left,
        ..rect(label)
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            caption,
            11.5,
            400,
            row,
            page.colors.text_secondary,
            0,
        )?;
        if sample {
            draw_sample_tag(page, left + caption_w + SAMPLE_TAG.2, row)?;
        }
    }
    Ok(())
}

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
        if let Some(key) = thumb_key(ui, w_idx, entry.selected_size, None) {
            ui.thumb_wants.push(ThumbWant {
                key: key.clone(),
                widget: w_idx,
                size: entry.selected_size,
                mode: None,
                priority: gallery::ThumbPriority::Visible,
                center: f32::midpoint(card.top, card.bottom),
            });
            // 整張卡片：縮圖換成即時內容時，底下的「示意」標籤也一起重畫
            let reach = D2D_RECT_F {
                left: page.x0 - 1.0,
                top: y - 1.0,
                right: page.x1 + 1.0,
                bottom: y + card_h + 1.0,
            };
            let skip = culled(&reach);
            ui.frame.cards.push(CardFrame {
                key: key.clone(),
                id: None,
                reach,
                widget: w_idx,
            });
            if !skip {
                draw_thumbnail(page, ui, &key, card, scale, None)?;
            }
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
        let sample = shows_sample(ui, w_idx, entry.selected_size, None);
        draw_detail_caption(page, &caption, sample, label)?;
        ui.info_zones.push(InfoZone {
            key: format!("w{w_idx}:preview"),
            name: if sample {
                format!("預覽（示意）：{}", entry.manifest.widget.name)
            } else {
                format!("預覽：{}", entry.manifest.widget.name)
            },
            help: caption,
            rect: card,
            live: false,
        });
    }
    Ok(y + card_h)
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
