//! 小工具庫分頁與設定頁預覽的 Direct2D 繪製（版面計算在 [`super::gallery`]）。
//!
//! - 頁首（標題、狀態訊息與搜尋欄）固定不捲動，下方的清單捲動並裁在搜尋欄下緣。
//! - 每個套件一個區塊：圖示、名稱、一句說明、「設定…」與（已在桌面時）「從桌面移除」，
//!   下方是每個支援尺寸的實際縮圖（宿主以獨立沙盒實例離屏渲染）；縮圖完成前畫骨架佔位框。
//! - 已在桌面的尺寸：強調色外框、右上角勾選徽章與強調色的尺寸名稱（不只靠顏色）。

#![allow(unsafe_code)]

use deskkit_common::{CARD_CORNER_RADIUS_DIP, ColorRgba, ThemeMode, WidgetSize};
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
    ButtonKind, CARD_PAD, GROUP_GAP, HitId, HitZone, MANAGER_HEIGHT_DIP, MANAGER_TAB_GALLERY,
    ManagerColors, ManagerUiState, ManagerWidgetEntry, PageCtx, SYS_NAV_LABELS, draw_ui_paragraph,
    draw_ui_text, draw_widget_badge, no_widget_enabled, paint_empty_state_card, paint_welcome_card,
    solid, stroke_inset_rounded,
};
use crate::RenderError;
use crate::focus::FocusRect;

/// 頁首：搜尋欄相對於頁面頂端的位置與高度。
pub const SEARCH_OFFSET: f32 = 34.0;
/// 搜尋欄高度。
pub const SEARCH_H: f32 = 28.0;
/// 搜尋欄圓角。
pub const SEARCH_RADIUS: f32 = 7.0;
/// 搜尋欄左側放大鏡圖示佔用的寬度（原生 `EDIT` 從這裡開始）。
pub const SEARCH_TEXT_INSET_LEFT: f32 = 28.0;
/// 搜尋欄右側留白。
pub const SEARCH_TEXT_INSET_RIGHT: f32 = 10.0;
/// 清單（可捲動）相對於頁面頂端的上緣。
const LIST_OFFSET: f32 = 74.0;
/// 小工具庫清單在視窗中的上緣（未含進場位移）：清單內的項目在此之上被頁首遮住。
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
    /// 是否在可見範圍內（優先產生）
    pub visible: bool,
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
    Some(ThumbKey {
        widget_id: entry.manifest.widget.id.clone(),
        size,
        look: gallery::look_signature(ui.theme, tone, palette.as_deref()),
        config: gallery::config_signature(&entry.config_values),
        content: entry.content_tag.clone(),
        density_milli: gallery::density_milli(ui.dpi_scale),
    })
}

/// 搜尋欄的底色（不透明：原生 `EDIT` 的底色與它相同，兩者才看不出接縫）。
pub fn search_fill(colors: &ManagerColors) -> ColorRgba {
    let base = colors.window_bg;
    if colors.high_contrast {
        return ColorRgba::new(base.r, base.g, base.b, 1.0);
    }
    let over = colors.control_bg;
    let a = over.a.clamp(0.0, 1.0);
    ColorRgba::new(
        base.r * (1.0 - a) + over.r * a,
        base.g * (1.0 - a) + over.g * a,
        base.b * (1.0 - a) + over.b * a,
        1.0,
    )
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
    let pixels = ui.thumbs.take_pixels(key)?;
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
    ui.thumb_bitmaps.insert(key.clone(), bmp.clone());
    Some(bmp)
}

/// 畫一張縮圖（含佔位、失敗與舊縮圖暫代）；`card` 為縮圖卡片（不含陰影）。
unsafe fn draw_thumbnail(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    key: &ThumbKey,
    card: FocusRect,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    let radius = thumb_radius();
    let (image_key, outset, failed) = match ui.thumbs.lookup(key) {
        ThumbLookup::Exact(ThumbState::Ready(img)) => (Some(key.clone()), img.outset_dip, None),
        ThumbLookup::Stale(old, ThumbState::Ready(img)) => {
            (Some(old.clone()), img.outset_dip, None)
        }
        ThumbLookup::Exact(ThumbState::Failed(reason)) => (None, 0.0, Some(reason.clone())),
        _ => (None, 0.0, None),
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if let Some(image_key) = image_key {
            if let Some(bmp) = bitmap_for(ctx, ui, &image_key) {
                let dest = rect(card.inflate(outset));
                ctx.DrawBitmap(
                    &bmp,
                    Some(&raw const dest),
                    1.0,
                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                    None,
                    None,
                );
                return Ok(());
            }
        }
        // 骨架佔位框（產生中）或無法預覽的說明
        let rr = D2D1_ROUNDED_RECT {
            rect: rect(card),
            radiusX: radius,
            radiusY: radius,
        };
        let fill = solid(ctx, colors.control_bg)?;
        ctx.FillRoundedRectangle(&raw const rr, &fill);
        let border = if colors.high_contrast {
            colors.text_muted
        } else {
            colors.hairline
        };
        stroke_inset_rounded(ctx, rect(card), radius, border, 1.0)?;
        if failed.is_some() {
            draw_ui_text(
                ctx,
                page.dwrite(),
                "無法預覽",
                11.5,
                400,
                rect(card.inflate(-6.0)),
                colors.text_secondary,
                1,
            )?;
        }
    }
    Ok(())
}

/// 已在桌面的尺寸：右上角的勾選徽章。
unsafe fn draw_on_desktop_mark(page: &PageCtx<'_>, card: FocusRect) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    // 只畫勾選徽章（加上強調色的尺寸名稱）：外框留給鍵盤焦點環，兩者才不會混淆
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let accent = solid(ctx, colors.accent)?;
        let center = Vector2 {
            X: card.right - 1.0,
            Y: card.top + 1.0,
        };
        let back = solid(ctx, colors.card_bg_opaque())?;
        let outer = circle(center, 10.0);
        ctx.FillEllipse(&raw const outer, &back);
        let inner = circle(center, 8.0);
        ctx.FillEllipse(&raw const inner, &accent);
        let glyph = solid(ctx, colors.accent_text)?;
        ctx.DrawLine(
            Vector2 {
                X: center.X - 3.6,
                Y: center.Y + 0.2,
            },
            Vector2 {
                X: center.X - 1.0,
                Y: center.Y + 2.8,
            },
            &glyph,
            1.8,
            page.stroke,
        );
        ctx.DrawLine(
            Vector2 {
                X: center.X - 1.0,
                Y: center.Y + 2.8,
            },
            Vector2 {
                X: center.X + 3.8,
                Y: center.Y - 2.6,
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
    let ctx = page.ctx;
    let colors = page.colors;
    let center = Vector2 {
        X: card.left + 1.0,
        Y: card.top + 1.0,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let back = solid(ctx, colors.card_bg_opaque())?;
        let outer = circle(center, 10.0);
        ctx.FillEllipse(&raw const outer, &back);
        let fill = solid(
            ctx,
            if colors.high_contrast {
                colors.accent
            } else {
                colors.toggle_on
            },
        )?;
        let inner = circle(center, 8.0);
        ctx.FillEllipse(&raw const inner, &fill);
        let glyph = solid(ctx, colors.accent_text)?;
        ctx.DrawLine(
            Vector2 {
                X: center.X - 4.0,
                Y: center.Y,
            },
            Vector2 {
                X: center.X + 4.0,
                Y: center.Y,
            },
            &glyph,
            1.8,
            page.stroke,
        );
        ctx.DrawLine(
            Vector2 {
                X: center.X,
                Y: center.Y - 4.0,
            },
            Vector2 {
                X: center.X,
                Y: center.Y + 4.0,
            },
            &glyph,
            1.8,
            page.stroke,
        );
    }
    Ok(())
}

/// 小工具庫的區塊（依名稱排序並套用搜尋）與版面。
pub fn gallery_layout(ui: &ManagerUiState, width: f32) -> GalleryLayout {
    let terms = gallery::query_terms(&ui.gallery_query);
    let shown = gallery::filter_gallery(&ui.gallery_order, &terms, |i| {
        ui.widgets.get(i).map(|w| {
            (
                w.manifest.widget.name.as_str(),
                w.manifest.widget.description.as_str(),
                w.manifest.widget.id.as_str(),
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
    let list_clip = fixed_top + LIST_OFFSET;
    ui.list_clip_top = list_clip;
    let list_page = PageCtx {
        ctx: page.ctx,
        gpu: page.gpu,
        stroke: page.stroke,
        colors: page.colors,
        x0: page.x0,
        x1: page.x1,
        top: list_clip + LIST_LEAD - ui.content_scroll.current,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段；裁切區間成對推入與彈出。
    unsafe {
        // 1. 可捲動的清單（裁在搜尋欄下緣）
        ctx.PushAxisAlignedClip(
            &D2D_RECT_F {
                left: page.x0 - 8.0,
                top: list_clip,
                right: page.x1 + 8.0,
                bottom: MANAGER_HEIGHT_DIP,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
        let list_res = paint_gallery_list(&list_page, ui, list_clip);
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
                    X: super::MANAGER_WIDTH_DIP,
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
        let fill = solid(ctx, search_fill(colors))?;
        ctx.FillRoundedRectangle(&raw const rr, &fill);
        let border = if colors.high_contrast {
            colors.text_primary
        } else {
            colors.hairline
        };
        stroke_inset_rounded(ctx, rect(field), SEARCH_RADIUS, border, 1.0)?;
        if ui.search_focused {
            // 文字欄位擁有焦點時一律顯示外框（macOS 慣例，滑鼠點進去也一樣）
            let ring = field.inflate(3.0);
            let ring_color = if colors.high_contrast {
                colors.accent
            } else {
                ColorRgba::new(colors.accent.r, colors.accent.g, colors.accent.b, 0.55)
            };
            stroke_inset_rounded(ctx, rect(ring), SEARCH_RADIUS + 3.0, ring_color, 3.0)?;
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
            if ui.show_welcome {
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
            let visible_block = top + block.height >= list_clip && top <= MANAGER_HEIGHT_DIP;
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
            "請試試其他名稱、說明或套件 ID；按 Esc 清除搜尋。",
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
        if entry.enabled {
            let remove = page.button_right(
                settings.left - 8.0,
                header_y,
                24.0,
                "從桌面移除",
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
            let text_left = page.x0 + CARD_PAD + 40.0;
            draw_ui_text(
                ctx,
                page.dwrite(),
                &manifest.widget.name,
                13.0,
                600,
                D2D_RECT_F {
                    left: text_left,
                    top: top + 11.0,
                    right: text_right,
                    bottom: top + 29.0,
                },
                colors.text_primary,
                0,
            )?;
            draw_ui_text(
                ctx,
                page.dwrite(),
                &manifest.widget.description,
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
            )?;
        }
    }
    Ok(())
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
            "解除安裝",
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
            "重新安裝…",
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
            let visible = card.bottom >= list_clip && card.top <= MANAGER_HEIGHT_DIP;
            ui.thumb_wants.push(ThumbWant {
                key: key.clone(),
                widget: w,
                size: cell.size,
                visible,
            });
            let hit = HitId::GalleryAdd(w, cell.size_idx);
            let on_desktop = entry.enabled && entry.selected_size == cell.size;
            let hovered = ui.hovered.as_ref() == Some(&hit);
            if visible {
                draw_thumbnail(page, ui, &key, card)?;
                if on_desktop {
                    draw_on_desktop_mark(page, card)?;
                } else if hovered {
                    draw_add_badge(page, card)?;
                }
                let (label_color, weight) = if on_desktop {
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
    // 卡片高度依目前選取尺寸調整，避免小尺寸出現過多上下空白
    let (tw, th) = gallery::thumb_dims(entry.selected_size);
    let pad = 12.0;
    let card_h = th + 2.0 * pad + THUMB_LABEL_GAP + THUMB_LABEL_H;
    let center_x = f32::midpoint(page.x0, page.x1);
    // 縮圖與尺寸名稱作為一組，在卡片內垂直置中
    let group_h = th + THUMB_LABEL_GAP + THUMB_LABEL_H;
    let thumb_bottom = y + (card_h - group_h) * 0.5 + th;
    let card = FocusRect::new(
        center_x - tw * 0.5,
        thumb_bottom - th,
        center_x + tw * 0.5,
        thumb_bottom,
    );
    let label = FocusRect::new(
        page.x0,
        thumb_bottom + THUMB_LABEL_GAP,
        page.x1,
        thumb_bottom + THUMB_LABEL_GAP + THUMB_LABEL_H,
    );
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.card(y, card_h)?;
        // 柔和桌布漸層舞台（高對比不畫）：讓使用者拉動「玻璃不透明度」滑桿時一眼看見透出質感
        if !page.colors.high_contrast {
            let stage_rect = D2D_RECT_F {
                left: page.x0 + 6.0,
                top: y + 6.0,
                right: page.x1 - 6.0,
                bottom: thumb_bottom + 6.0,
            };
            super::tone_ui::draw_preview_wallpaper_stage(page.ctx, ui.theme, stage_rect, 8.0);
        }
        if let Some(key) = thumb_key(ui, w_idx, entry.selected_size) {
            ui.thumb_wants.push(ThumbWant {
                key: key.clone(),
                widget: w_idx,
                size: entry.selected_size,
                visible: true,
            });
            draw_thumbnail(page, ui, &key, card)?;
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
