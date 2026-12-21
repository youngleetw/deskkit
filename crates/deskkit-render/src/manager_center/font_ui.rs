//! 管理中心「小工具字型」與單一小工具「卡片字型」繪製與互動介面（`FP-29b`）。
//!
//! 遵循 Apple macOS 系統設定的排印美感：
//! - 卡片頂端即時呈現目前字型名稱、來源標籤與實際以該字型繪製的動態字樣預覽（`Aa 12:30 · 台北 26°`）；
//! - 支援一鍵切換「系統預設」、使用者免安裝匯入字型（`.ttf`/`.otf`/`.ttc`）與內建替代字型；
//! - 提供精選開源字型官方安全 `https://` 下載連結（僅由使用者明確點擊才開啟瀏覽器）。

#![allow(unsafe_code)] // Direct2D / DirectWrite 繪圖邊界

use deskkit_common::{
    BUILTIN_ALTERNATE_FONTS, ColorRgba, ImportedFontEntry, RECOMMENDED_OPEN_SOURCE_FONTS,
    font_display_name, sanitize_font_family,
};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ROUNDED_RECT};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER,
};
use windows_numerics::Vector2;

use super::gallery_paint::{
    CAT_PILL_GAP_X, CAT_PILL_GAP_Y, CategoryPillSpec, layout_category_pills,
};
use super::{
    ButtonKind, CARD_PAD, HitId, HitZone, ManagerUiState, PageCtx, ROW_H_CAPTION, draw_ui_text,
    measure_ui_text, solid, stroke_inset_rounded,
};
use crate::RenderError;
use crate::focus::FocusRect;
use crate::typography::FontSystem;

const SPECIMEN_TEXT: &str = "Aa 12:30 · 台北 26°";
/// 字樣預覽字級：比內文大一階，讓換字型的差異一眼可見
const SPECIMEN_SIZE: f32 = 17.0;
/// 字樣預覽最寬（DIP）；實際寬度依字型量測，靠右對齊
const SPECIMEN_MAX_W: f32 = 280.0;
pub(super) const PILL_BLOCK_PAD_Y: f32 = 12.0;
/// 已匯入字型子列左內縮距離（DIP，表現從屬層次）。
const IMPORTED_INDENT_X: f32 = 16.0;
/// 已匯入字型子列左側「Aa」字樣徽章尺寸（DIP）：膠囊形、低飽和克制風格。
const AA_BADGE_W: f32 = 36.0;
const AA_BADGE_H: f32 = 28.0;
/// 徽章與相鄰控制項的間距（DIP）：4 DIP 網格的 2 倍。
const AA_BADGE_GAP: f32 = 8.0;

/// 取得使用者字型庫的內容簽章，用以判斷是否需要重新載入記憶體內字型集合。
pub(super) fn imported_fonts_signature(fonts: &[ImportedFontEntry]) -> String {
    let mut sig = String::new();
    for f in fonts {
        sig.push_str(&f.sha256);
        sig.push(';');
    }
    sig
}

/// 確保管理中心預覽用的 `FontSystem` 已與最新匯入字型同步（無變更時零重載成本）。
pub(super) fn ensure_specimen_fonts<'a>(
    page: &PageCtx<'_>,
    ui: &'a mut ManagerUiState,
) -> &'a FontSystem {
    let sig = imported_fonts_signature(&ui.imported_fonts);
    let needs_reload = ui
        .specimen_fonts
        .as_ref()
        .is_none_or(|(cached_sig, _)| *cached_sig != sig);
    if needs_reload {
        ui.specimen_fonts = None;
    }
    let (_, fs) = ui.specimen_fonts.get_or_insert_with(|| {
        let mut fs = FontSystem::new(&page.gpu.dwrite_factory);
        if let Some(dir) = ui.fonts_dir.as_ref() {
            let paths: Vec<std::path::PathBuf> = ui
                .imported_fonts
                .iter()
                .map(|e| dir.join(&e.file_name))
                .collect();
            fs.reload_custom_fonts(&paths);
        }
        (sig, fs)
    });
    fs
}

/// 產生全域或單一小工具字型挑選膠囊清單（只有選項，動作按鈕另列）。
pub(super) fn build_font_pills(
    ui: &ManagerUiState,
    selected_family: &str,
    widget_idx: Option<usize>,
) -> Vec<CategoryPillSpec> {
    let mut pills = Vec::new();
    let make_hit = |family: String| match widget_idx {
        None => HitId::GlobalFont(family),
        Some(w) => HitId::WidgetFont(w, family),
    };
    let mut push = |label: String, family: String, selected: bool| {
        pills.push(CategoryPillSpec {
            label,
            dot_hue: None,
            selected,
            is_action: false,
            is_danger: false,
            hit: make_hit(family),
        });
    };

    push(
        "系統預設".to_string(),
        String::new(),
        selected_family.is_empty(),
    );

    // 順序：系統預設 → Windows 內建 → 使用者匯入（匯入的字型另在「已匯入的字型」逐列列出）
    let mut seen: Vec<String> = Vec::new();
    for &(family, display, _) in BUILTIN_ALTERNATE_FONTS {
        seen.push(family.to_ascii_lowercase());
        let selected = selected_family.eq_ignore_ascii_case(family);
        push(display.to_string(), family.to_string(), selected);
    }
    for entry in &ui.imported_fonts {
        let key = entry.family_name.to_ascii_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let selected = selected_family.eq_ignore_ascii_case(&entry.family_name);
        push(
            entry.family_name.clone(),
            entry.family_name.clone(),
            selected,
        );
    }
    pills
}

/// 顯示在桌面且使用指定字族的小工具數（全域字型算入所有跟隨全域的小工具）。
pub(super) fn font_usage_count(ui: &ManagerUiState, family: &str) -> usize {
    let global = ui.widget_font.eq_ignore_ascii_case(family);
    ui.widgets
        .iter()
        .filter(|w| w.enabled)
        .filter(|w| match w.font_override.as_deref() {
            Some(f) => f.eq_ignore_ascii_case(family),
            None => global,
        })
        .count()
}

/// 字族是否為使用者匯入的字型。
pub(super) fn is_imported_family(ui: &ManagerUiState, family: &str) -> bool {
    !family.is_empty()
        && ui
            .imported_fonts
            .iter()
            .any(|e| e.family_name.eq_ignore_ascii_case(family))
}

fn size_label(bytes: u64) -> String {
    let kib = bytes.div_ceil(1024);
    if kib >= 1024 {
        #[allow(clippy::cast_precision_loss)]
        let mib = (bytes as f64) / (1024.0 * 1024.0);
        format!("{mib:.1} MB")
    } else {
        format!("{kib} KB")
    }
}

/// 尚未匯入的精選開源字型下載連結（已匯入的字族不再重複提供下載）。
fn build_recommended_font_links(ui: &ManagerUiState) -> Vec<CategoryPillSpec> {
    RECOMMENDED_OPEN_SOURCE_FONTS
        .iter()
        .enumerate()
        .filter(|(_, rec)| {
            !ui.imported_fonts
                .iter()
                .any(|e| e.family_name.eq_ignore_ascii_case(rec.family))
        })
        .map(|(idx, rec)| {
            let label = if rec.direct_download.is_some() {
                format!("{} ↓", rec.display_name)
            } else {
                format!("{} ↗", rec.display_name)
            };
            CategoryPillSpec {
                label,
                dot_hue: None,
                selected: false,
                is_action: false,
                is_danger: false,
                hit: HitId::OpenRecommendedFont(idx),
            }
        })
        .collect()
}

/// 組合目前選用字型的清楚描述副標題（字族 · 分類／來源）。
fn font_status_caption(ui: &ManagerUiState, family: &str) -> String {
    let clean = sanitize_font_family(family);
    if clean.is_empty() {
        return "系統預設 · Segoe UI Variable／微軟正黑體".to_string();
    }
    if let Some(imp) = ui
        .imported_fonts
        .iter()
        .find(|e| e.family_name.eq_ignore_ascii_case(&clean))
    {
        return format!(
            "{} · 已匯入 · {}",
            imp.family_name,
            size_label(imp.size_bytes)
        );
    }
    if let Some(&(_, display, class)) = BUILTIN_ALTERNATE_FONTS
        .iter()
        .find(|&&(fam, _, _)| fam.eq_ignore_ascii_case(&clean))
    {
        return format!("{display} · {class} · Windows 內建");
    }
    format!("{clean} · Windows 字型")
}

/// 以指定字族繪製字樣預覽純文字（靠右對齊於 `right`、垂直置中於 `center_y`）；回傳實際文字寬度。
unsafe fn draw_font_specimen(
    page: &PageCtx<'_>,
    fonts: &FontSystem,
    family: &str,
    right: f32,
    center_y: f32,
    max_w: f32,
) -> Result<f32, RenderError> {
    let ctx = page.ctx;
    let line_h = SPECIMEN_SIZE * 1.6;
    // SAFETY: 呼叫端保證位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內；
    // `wide` 生命週期涵蓋 `CreateTextLayout`、`GetMetrics` 與 `DrawTextLayout`。
    unsafe {
        let family_opt = (!family.trim().is_empty()).then_some(family.trim());
        let format = fonts
            .create_format_for_family(&page.gpu.dwrite_factory, family_opt, SPECIMEN_SIZE, 400)
            .map_err(|e| RenderError::DeviceInit(format!("specimen format: {e}")))?;
        let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
        let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        if let Ok(ellipsis) = page.gpu.dwrite_factory.CreateEllipsisTrimmingSign(&format) {
            let _ = format.SetTrimming(&raw const trimming, &ellipsis);
        }
        let wide: Vec<u16> = SPECIMEN_TEXT.encode_utf16().collect();
        let layout = page
            .gpu
            .dwrite_factory
            .CreateTextLayout(&wide, &format, max_w, line_h)
            .map_err(|e| RenderError::DeviceInit(format!("specimen layout: {e}")))?;
        fonts.refine_layout(&layout, wide.len(), SPECIMEN_SIZE, true);
        if family_opt.is_some() {
            fonts.refine_custom_layout(&layout, &wide, SPECIMEN_SIZE, true);
        }
        fonts.soften_cjk_runs(&layout, &wide, 400);
        let mut metrics = DWRITE_TEXT_METRICS::default();
        let width = if layout.GetMetrics(&raw mut metrics).is_ok() {
            metrics.width.min(max_w)
        } else {
            max_w
        };
        let brush = solid(ctx, page.colors.text_primary)?;
        ctx.DrawTextLayout(
            Vector2 {
                X: right - max_w,
                Y: center_y - line_h * 0.5,
            },
            &layout,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
        );
        Ok(width)
    }
}

/// 字型膠囊標籤字級（比類別膠囊略大，字型差異才看得出來）
const FONT_PILL_TEXT: f32 = 12.0;

/// 膠囊標籤用哪個字族繪製：拉丁字族名稱用該字型本身（像 macOS 字型選單），
/// 「系統預設」與中文名稱維持系統字型。
fn pill_label_family(pill: &CategoryPillSpec) -> Option<String> {
    let family = match &pill.hit {
        HitId::GlobalFont(f) | HitId::WidgetFont(_, f) => f.as_str(),
        _ => return None,
    };
    (!family.is_empty() && pill.label.is_ascii()).then(|| family.to_string())
}

/// 以指定字族量測單行文字寬度（失敗時以系統字型估算）。
fn measure_in_family(
    page: &PageCtx<'_>,
    fonts: &FontSystem,
    family: &str,
    text: &str,
    weight: u16,
) -> f32 {
    let fallback = || measure_ui_text(page.dwrite(), text, FONT_PILL_TEXT, weight);
    let Ok(format) = fonts.create_format_for_family(
        &page.gpu.dwrite_factory,
        Some(family),
        FONT_PILL_TEXT,
        weight,
    ) else {
        return fallback();
    };
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: `wide` 生命週期涵蓋 `CreateTextLayout` 與 `GetMetrics`。
    unsafe {
        let Ok(layout) = page
            .gpu
            .dwrite_factory
            .CreateTextLayout(&wide, &format, 1024.0, 64.0)
        else {
            return fallback();
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&raw mut metrics).is_ok() {
            metrics.widthIncludingTrailingWhitespace.ceil()
        } else {
            fallback()
        }
    }
}

/// 字型膠囊的自動換列排版（標籤寬度以各自字型量測），回傳 `(各膠囊矩形, 總高度)`。
pub(super) fn layout_font_pills(
    page: &PageCtx<'_>,
    fonts: Option<&FontSystem>,
    pills: &[CategoryPillSpec],
    max_w: f32,
) -> (Vec<FocusRect>, f32) {
    let mut rects = Vec::with_capacity(pills.len());
    let (mut x, mut y) = (0.0_f32, 0.0_f32);
    for pill in pills {
        let weight = if pill.selected { 600 } else { 400 };
        let text_w = match (fonts, pill_label_family(pill)) {
            (Some(fonts), Some(family)) => {
                measure_in_family(page, fonts, &family, &pill.label, weight)
            }
            _ => measure_ui_text(page.dwrite(), &pill.label, FONT_PILL_TEXT, weight),
        };
        let w = (text_w + 20.0).clamp(44.0, max_w.max(44.0));
        if x > 0.0 && x + w > max_w + 0.5 {
            x = 0.0;
            y += FONT_PILL_H + CAT_PILL_GAP_Y;
        }
        rects.push(FocusRect::new(x, y, x + w, y + FONT_PILL_H));
        x += w + CAT_PILL_GAP_X;
    }
    let total_h = if rects.is_empty() {
        0.0
    } else {
        y + FONT_PILL_H
    };
    (rects, total_h)
}

/// 字型膠囊高度（比類別膠囊高，指標與觸控都好點）：4 DIP 網格的 7 倍。
const FONT_PILL_H: f32 = 28.0;

/// 字型膠囊半徑（DIP）＝高度/2：對齊 Quiet Glass 膠囊語彙（M02 12→14），
/// 與同心圓角規則一致（全圓端點膠囊）。
const FONT_PILL_RADIUS: f32 = FONT_PILL_H * 0.5;

/// 字型膠囊外殼（Quiet Glass 膠囊語彙）：半徑＝高度/2；
/// 色彩語彙沿用類別膠囊（選中＝強調色＋白色頂高光邊、未選中＝控制底色＋髮絲邊、高對比＝系統色）。
unsafe fn draw_font_pill_shell(
    page: &PageCtx<'_>,
    rect: D2D_RECT_F,
    radius: f32,
    selected: bool,
    hovered: bool,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let (fill, border, border_w) = if colors.high_contrast {
        if selected {
            (colors.accent, colors.text_primary, 1.5)
        } else {
            (colors.window_bg, colors.text_primary, 1.5)
        }
    } else if selected {
        (colors.accent, ColorRgba::new(1.0, 1.0, 1.0, 0.18), 1.0)
    } else if hovered {
        (colors.control_hover, colors.hairline, 1.0)
    } else {
        (colors.control_bg, colors.hairline, 1.0)
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        page.ctx
            .FillRoundedRectangle(&raw const rr, &solid(page.ctx, fill)?);
        stroke_inset_rounded(page.ctx, rect, radius, border, border_w)?;
    }
    Ok(())
}

/// 繪製字型膠囊並註冊命中區：外殼自建（半徑＝高度/2，不再借用類別膠囊固定半徑），標籤改以各自字型繪製。
pub(super) unsafe fn draw_font_pill_block(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    fonts: Option<&FontSystem>,
    pills: &[CategoryPillSpec],
    rel_rects: &[FocusRect],
    origin_x: f32,
    origin_y: f32,
) -> Result<(), RenderError> {
    for (pill, rel) in pills.iter().zip(rel_rects.iter()) {
        let bounds = FocusRect::new(
            origin_x + rel.left,
            origin_y + rel.top,
            origin_x + rel.right,
            origin_y + rel.bottom,
        );
        let rect = D2D_RECT_F {
            left: bounds.left,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.bottom,
        };
        let hovered = ui.hovered.as_ref() == Some(&pill.hit);
        let weight = if pill.selected { 600 } else { 400 };
        let text_col = if pill.selected {
            page.colors.selected_text
        } else {
            page.colors.text_primary
        };
        // SAFETY: 呼叫端確保位於有效繪製階段；`wide` 生命週期涵蓋排版與繪製。
        unsafe {
            draw_font_pill_shell(page, rect, FONT_PILL_RADIUS, pill.selected, hovered)?;
            let custom = fonts
                .zip(pill_label_family(pill))
                .and_then(|(fonts, family)| {
                    fonts
                        .create_format_for_family(
                            &page.gpu.dwrite_factory,
                            Some(&family),
                            FONT_PILL_TEXT,
                            weight,
                        )
                        .ok()
                });
            match custom {
                Some(format) => {
                    let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                    let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    let wide: Vec<u16> = pill.label.encode_utf16().collect();
                    if let Ok(layout) = page.gpu.dwrite_factory.CreateTextLayout(
                        &wide,
                        &format,
                        (rect.right - rect.left).max(1.0),
                        (rect.bottom - rect.top).max(1.0),
                    ) {
                        page.ctx.DrawTextLayout(
                            Vector2 {
                                X: rect.left,
                                Y: rect.top,
                            },
                            &layout,
                            &solid(page.ctx, text_col)?,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP,
                        );
                    }
                }
                None => {
                    draw_ui_text(
                        page.ctx,
                        page.dwrite(),
                        &pill.label,
                        FONT_PILL_TEXT,
                        weight,
                        rect,
                        text_col,
                        1,
                    )?;
                }
            }
        }
        ui.hits.push(HitZone {
            id: pill.hit.clone(),
            rect,
        });
    }
    Ok(())
}

/// 繪製文字連結（強調色、沒有外框；高對比時使用系統超連結色），位置沿用膠囊排版結果。
unsafe fn draw_link_block(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    links: &[CategoryPillSpec],
    rel_rects: &[FocusRect],
    origin_x: f32,
    origin_y: f32,
) -> Result<(), RenderError> {
    for (link, rel) in links.iter().zip(rel_rects.iter()) {
        let rect = D2D_RECT_F {
            left: origin_x + rel.left,
            top: origin_y + rel.top,
            right: origin_x + rel.right,
            bottom: origin_y + rel.bottom,
        };
        let hovered = ui.hovered.as_ref() == Some(&link.hit);
        let color = if hovered && !page.colors.high_contrast {
            page.colors.accent_hover
        } else {
            page.colors.link_text
        };
        // SAFETY: 呼叫端確保位於有效繪製階段。
        unsafe {
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                &link.label,
                13.0,
                400,
                rect,
                color,
                0,
            )?;
            if hovered || page.colors.high_contrast {
                // 底線：滑過時（高對比時一律）標示為可點擊的連結
                let text_w = measure_ui_text(page.dwrite(), &link.label, 13.0, 400);
                let base_y = f32::midpoint(rect.top, rect.bottom) + 8.0;
                let underline = D2D_RECT_F {
                    left: rect.left,
                    top: base_y,
                    right: rect.left + text_w,
                    bottom: base_y + 1.0,
                };
                page.ctx
                    .FillRectangle(&raw const underline, &solid(page.ctx, color)?);
            }
        }
        ui.hits.push(HitZone {
            id: link.hit.clone(),
            rect,
        });
    }
    Ok(())
}

/// 以指定字族在圓角小徽章中繪製「Aa」字樣（供已匯入字型內縮子列快速辨識字形風格）。
unsafe fn draw_imported_aa_badge(
    page: &PageCtx<'_>,
    fonts: Option<&FontSystem>,
    family: &str,
    left: f32,
    center_y: f32,
) -> Result<(), RenderError> {
    let rect = D2D_RECT_F {
        left,
        top: center_y - AA_BADGE_H * 0.5,
        right: left + AA_BADGE_W,
        bottom: center_y + AA_BADGE_H * 0.5,
    };
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: AA_BADGE_H * 0.5,
        radiusY: AA_BADGE_H * 0.5,
    };
    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段；`wide` 生命週期涵蓋排版與繪製。
    unsafe {
        // 克制風格：低飽和控制底色、膠囊半徑＝高度/2、無粗邊（高對比保留系統邊確保辨識）
        page.ctx
            .FillRoundedRectangle(&raw const rr, &solid(page.ctx, page.colors.control_bg)?);
        if page.colors.high_contrast {
            stroke_inset_rounded(
                page.ctx,
                rect,
                AA_BADGE_H * 0.5,
                page.colors.text_primary,
                1.0,
            )?;
        }
        let custom = fonts.and_then(|fs| {
            fs.create_format_for_family(&page.gpu.dwrite_factory, Some(family), 14.0, 500)
                .ok()
        });
        match custom {
            Some(format) => {
                let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let wide: Vec<u16> = "Aa".encode_utf16().collect();
                if let Ok(layout) = page
                    .gpu
                    .dwrite_factory
                    .CreateTextLayout(&wide, &format, AA_BADGE_W, AA_BADGE_H)
                {
                    page.ctx.DrawTextLayout(
                        Vector2 {
                            X: rect.left,
                            Y: rect.top,
                        },
                        &layout,
                        &solid(page.ctx, page.colors.text_primary)?,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                }
            }
            None => {
                draw_ui_text(
                    page.ctx,
                    page.dwrite(),
                    "Aa",
                    14.0,
                    500,
                    rect,
                    page.colors.text_primary,
                    1,
                )?;
            }
        }
    }
    Ok(())
}

/// 繪製「外觀與螢幕」的全域「小工具字型」群組卡片。
///
/// 列 1 目前字型（右側以該字型繪製的字樣）；列 2 字型選項；列 3 已匯入字型（內縮子項附「Aa」字樣與可復原移除）；
/// 列 4 可收合「取得更多字型…」列（預設收合以保持版面俐落，展開後顯示精選開源字型連結）。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
#[allow(clippy::too_many_lines)]
pub unsafe fn paint_global_font_group(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    let selected_family = ui.widget_font.clone();
    let caption = font_status_caption(ui, &selected_family);
    let inner_left = page.x0 + CARD_PAD;
    let right = page.x1 - CARD_PAD;
    let inner_w = (right - inner_left).max(120.0);

    // 預覽用字型系統（含已匯入字型）：膠囊標籤、字樣與已匯入「Aa」都以實際字型繪製；繪製期間暫時取出以免借用衝突
    let _ = ensure_specimen_fonts(page, ui);
    let specimen = ui.specimen_fonts.take();
    let fonts = specimen.as_ref().map(|(_, f)| f);

    let font_pills = build_font_pills(ui, &selected_family, None);
    let (font_rel, font_pills_h) = layout_font_pills(page, fonts, &font_pills, inner_w);
    let pills_row_h = font_pills_h + PILL_BLOCK_PAD_Y * 2.0;

    let links = build_recommended_font_links(ui);
    let links_expanded = ui.font_links_expanded && !links.is_empty();
    let (link_rel, links_h) = if links_expanded {
        layout_category_pills(page.dwrite(), &links, 0.0, 0.0, inner_w)
    } else {
        (Vec::new(), 0.0)
    };
    let links_row_h = if links.is_empty() {
        0.0
    } else if links_expanded {
        ROW_H_CAPTION + links_h + PILL_BLOCK_PAD_Y
    } else {
        ROW_H_CAPTION
    };

    let imported_rows: Vec<(String, String, String)> = ui
        .imported_fonts
        .iter()
        .map(|e| {
            let uses = font_usage_count(ui, &e.family_name);
            let status = if uses > 0 {
                format!("{uses} 個小工具使用中 · {}", size_label(e.size_bytes))
            } else {
                format!("未使用 · {}", size_label(e.size_bytes))
            };
            (e.file_name.clone(), e.family_name.clone(), status)
        })
        .collect();
    #[allow(clippy::cast_precision_loss)]
    let imported_h = ROW_H_CAPTION * (imported_rows.len() as f32);

    let card_h = ROW_H_CAPTION + pills_row_h + ROW_H_CAPTION + imported_h + links_row_h;

    // 以閉包捕捉繪製結果：`?` 的錯誤傳入閉包的 Result，而非直接從函式返回
    // 而跳過下方的 specimen 還原（對照 tone_ui 的正確模式）。
    let result = (|| -> Result<f32, RenderError> {
        // SAFETY: 呼叫端確保位於有效繪製階段。
        unsafe {
            let mut cur_y = page.group_header("小工具字型", y)?;
            page.card(cur_y, card_h)?;

            // 列 1：目前字型 + 右側以該字型繪製的字樣（純文字，不是按鈕）
            let specimen_max = SPECIMEN_MAX_W.min(inner_w * 0.45);
            let specimen_w = match fonts {
                Some(fonts) => draw_font_specimen(
                    page,
                    fonts,
                    &selected_family,
                    right,
                    cur_y + ROW_H_CAPTION * 0.5,
                    specimen_max,
                )?,
                None => 0.0,
            };
            page.row_label(
                cur_y,
                ROW_H_CAPTION,
                right - specimen_w - 16.0,
                "目前字型",
                &caption,
                page.colors.text_secondary,
            )?;
            cur_y += ROW_H_CAPTION;

            // 列 2：字型選項（單選）
            page.divider(cur_y)?;
            draw_font_pill_block(
                page,
                ui,
                fonts,
                &font_pills,
                &font_rel,
                inner_left,
                cur_y + PILL_BLOCK_PAD_Y,
            )?;
            cur_y += pills_row_h;

            // 列 3：已匯入的字型（標題列 + 匯入按鈕；其下為內縮子項，各自附該字型「Aa」與移除按鈕）
            page.divider(cur_y)?;
            let import_rect = page.button_right(
                right,
                cur_y,
                ROW_H_CAPTION,
                "匯入字型…",
                ButtonKind::Normal,
                ui.hovered == Some(HitId::ImportFontFile),
            )?;
            ui.hits.push(HitZone {
                id: HitId::ImportFontFile,
                rect: import_rect,
            });
            page.row_label(
                cur_y,
                ROW_H_CAPTION,
                import_rect.left - 12.0,
                "已匯入的字型",
                if imported_rows.is_empty() {
                    "支援 .ttf、.otf、.ttc，不會安裝到 Windows"
                } else {
                    "只供 DeskKit 使用，不會安裝到 Windows"
                },
                page.colors.text_secondary,
            )?;
            cur_y += ROW_H_CAPTION;
            for (file_name, family, status) in imported_rows {
                // 內縮分隔線強化父子層次（Apple 系統設定階層風格）
                let line = D2D_RECT_F {
                    left: inner_left + IMPORTED_INDENT_X,
                    top: cur_y,
                    right: page.x1 - CARD_PAD,
                    bottom: cur_y + 1.0,
                };
                page.ctx
                    .FillRectangle(&raw const line, &solid(page.ctx, page.colors.hairline)?);

                let hit = HitId::RemoveImportedFont(file_name);
                let remove_rect = page.button_right(
                    right,
                    cur_y,
                    ROW_H_CAPTION,
                    "移除",
                    ButtonKind::Destructive,
                    ui.hovered.as_ref() == Some(&hit),
                )?;
                ui.hits.push(HitZone {
                    id: hit,
                    rect: remove_rect,
                });
                let badge_left = inner_left + IMPORTED_INDENT_X;
                draw_imported_aa_badge(
                    page,
                    fonts,
                    &family,
                    badge_left,
                    cur_y + ROW_H_CAPTION * 0.5,
                )?;
                let text_left = badge_left + AA_BADGE_W + AA_BADGE_GAP;
                let text_right = (remove_rect.left - 12.0).max(text_left + 40.0);
                draw_ui_text(
                    page.ctx,
                    page.dwrite(),
                    &family,
                    13.0,
                    400,
                    D2D_RECT_F {
                        left: text_left,
                        top: cur_y + 8.0,
                        right: text_right,
                        bottom: cur_y + 27.0,
                    },
                    page.colors.text_primary,
                    0,
                )?;
                draw_ui_text(
                    page.ctx,
                    page.dwrite(),
                    &status,
                    11.5,
                    400,
                    D2D_RECT_F {
                        left: text_left,
                        top: cur_y + 27.0,
                        right: text_right,
                        bottom: cur_y + 44.0,
                    },
                    page.colors.text_secondary,
                    0,
                )?;
                cur_y += ROW_H_CAPTION;
            }

            // 列 4：取得更多字型…（預設收合為一列，點擊展開精選開源字型官方下載連結）
            if !links.is_empty() {
                page.divider(cur_y)?;
                let toggle_hit = HitId::ToggleFontLinks;
                let toggle_label = if links_expanded { "收合" } else { "展開" };
                let toggle_rect = page.button_right(
                    right,
                    cur_y,
                    ROW_H_CAPTION,
                    toggle_label,
                    ButtonKind::Normal,
                    ui.hovered.as_ref() == Some(&toggle_hit),
                )?;
                ui.hits.push(HitZone {
                    id: toggle_hit,
                    rect: D2D_RECT_F {
                        left: page.x0,
                        top: cur_y,
                        right: page.x1,
                        bottom: cur_y + ROW_H_CAPTION,
                    },
                });
                page.row_label(
                    cur_y,
                    ROW_H_CAPTION,
                    toggle_rect.left - 12.0,
                    "取得更多字型…",
                    if links_expanded {
                        "帶「↓」可應用程式內一鍵下載（SHA-256 校驗自動匯入）；其餘開啟官網下載頁"
                    } else {
                        "一鍵下載或檢視精選開源字型官方來源"
                    },
                    page.colors.text_secondary,
                )?;
                if links_expanded {
                    draw_link_block(
                        page,
                        ui,
                        &links,
                        &link_rel,
                        inner_left,
                        cur_y + ROW_H_CAPTION - 6.0,
                    )?;
                }
                cur_y += links_row_h;
            }

            Ok(cur_y)
        }
    })();
    ui.specimen_fonts = specimen;
    result
}

/// 單一小工具字型來源列的說明：實際生效的字型與來源（兩種狀態都顯示，列高不跳動）。
pub(super) fn widget_font_caption(ui: &ManagerUiState, override_family: Option<&str>) -> String {
    let name = |family: &str| {
        let clean = sanitize_font_family(family);
        if clean.is_empty() {
            "系統預設".to_string()
        } else {
            font_display_name(&clean).to_string()
        }
    };
    match override_family {
        Some(fam) => format!("目前使用：{}（自訂）", name(fam)),
        None => format!("目前使用：{}（跟隨全域）", name(&ui.widget_font)),
    }
}
