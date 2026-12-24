//! Apple 風格「小工具色調自訂」控制項（精選色盤、色相光譜滑桿、著色強度與玻璃不透明度滑桿、材質與邊框分段控制、強調色覆寫與即時預覽）。
//!
//! 同時支援「外觀與螢幕」全域色調與單一小工具設定頁的色調覆寫；支援滑鼠拖曳、鍵盤微調與無障礙聚焦。

#![allow(unsafe_code)]

use deskkit_common::tone::BorderStrength;
use deskkit_common::{
    ColorRgba, TINT_SWATCHES, ThemeMode, WidgetToneConfig, concentric_radius, font_display_name,
    hsl_to_rgba, sanitize_font_family,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    ID2D1DeviceContext, ID2D1Geometry, ID2D1RenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::core::Interface;
use windows_numerics::{Matrix3x2, Vector2};

pub use super::tone_model::{
    ACCENT_SOURCE_LABELS, GLASS_CHOICES, PREVIEW_ROW_H, SLIDER_ROW_H, SWATCH_DIAMETER,
    SWATCH_PITCH, SWATCH_ROW_H, ToneSliderKind, ToneTarget, apply_slider_ratio, glass_choice,
    step_slider, tone_summary_text,
};
use super::{
    ButtonKind, CARD_PAD, CONTROL_H, HitId, HitZone, ManagerUiState, PageCtx, ROW_H, ROW_H_CAPTION,
    draw_gaussian_shadow, draw_ui_text, measure_ui_text, scale_alpha, solid, stroke_inset_rounded,
    tiles, to_d2d,
};
use super::{a11y, font_ui};
use crate::RenderError;
use crate::backdrop::BackdropRange;
use crate::device::classify_dx_error;
use crate::glass;
use crate::option_art::COMPACT_H;
use crate::theme::ThemePalette;
use crate::typography::FontSystem;

/// 完整色調控制區（色盤、三條滑桿、玻璃、邊框、陰影、強調色來源；自訂強調色時再加一條色相滑桿）的高度。
fn tone_rows_height(tone: WidgetToneConfig, transparency: bool) -> f32 {
    let accent_slider = if tone.accent_hue_deg.is_some() {
        SLIDER_ROW_H
    } else {
        0.0
    };
    let note = if glass_note(transparency).is_some() {
        GLASS_NOTE_H
    } else {
        0.0
    };
    SWATCH_ROW_H + SLIDER_ROW_H * 3.0 + LOOK_ROW_H * 2.0 + ROW_H * 2.0 + accent_slider + note
}

/// Windows 關閉透明效果時，「玻璃」底下的一句說明（否則使用者不知道選「透明」為什麼沒有變化）。
const fn glass_note(transparency: bool) -> Option<&'static str> {
    if transparency {
        None
    } else {
        Some("Windows 的「透明效果」已關閉，卡片會顯示成不透明。")
    }
}

/// 上述說明的高度；緊接在圖磚下方。
const GLASS_NOTE_H: f32 = 24.0;

/// 陰影開關的標題。
pub(super) const SHADOW_LABEL: &str = "陰影";

/// 以圖片選擇的一列（玻璃、邊框）的高度：至多四張較矮的圖磚，最窄的視窗也放得下一列。
const LOOK_ROW_H: f32 = COMPACT_H + tiles::LABEL_H + tiles::PAD_Y * 2.0;

/// 滑桿軌道寬度（DIP）：4 DIP 網格的 54 倍。
const SLIDER_TRACK_W: f32 = 216.0;
/// 滑桿軌道高度（DIP）：4 DIP 網格的 1 倍；三條滑桿統一，並符合 4–6 DIP 輕軌語彙。
const SLIDER_TRACK_H: f32 = 4.0;
/// 右側等寬讀數寬度（DIP）：4 DIP 網格的 10 倍。
const SLIDER_VALUE_W: f32 = 40.0;
/// 滑桿軌道與數值讀數的間距（DIP）：4 DIP 網格的 2 倍。
const SLIDER_VALUE_GAP: f32 = 8.0;
/// 滑桿拇指半徑（DIP）：4 DIP 網格的 2 倍。
const SLIDER_THUMB_R: f32 = 8.0;

/// 滑桿軌道中性底色，Dark（Quiet Glass `--track-neutral`）：白 12%。
const TRACK_NEUTRAL_DARK: ColorRgba = ColorRgba::new(1.0, 1.0, 1.0, 0.12);
/// 滑桿軌道中性底色，Light（`--track-neutral` 淺色對應）：`rgb(60, 60, 67)` 14%。
const TRACK_NEUTRAL_LIGHT: ColorRgba = ColorRgba::new(0.235, 0.235, 0.263, 0.14);

impl ManagerUiState {
    /// 這個目標目前生效的色調（沒有個別設定的小工具跟隨全域）。
    pub(super) fn tone_of(&self, target: ToneTarget) -> WidgetToneConfig {
        match target {
            ToneTarget::Global => self.widget_tone,
            ToneTarget::Widget(w) => self
                .widgets
                .get(w)
                .and_then(|entry| entry.tone_override)
                .unwrap_or(self.widget_tone),
        }
    }
}

/// 依滑鼠 X 座標與滑桿軌道矩形計算新色調。
#[must_use]
pub fn tone_from_pointer_x(
    tone: WidgetToneConfig,
    kind: ToneSliderKind,
    track: D2D_RECT_F,
    x_dip: f32,
) -> WidgetToneConfig {
    let width = (track.right - track.left).max(1.0);
    let ratio = ((x_dip - track.left) / width).clamp(0.0, 1.0);
    apply_slider_ratio(tone, kind, ratio)
}

/// 繪製「外觀與螢幕」分頁的「小工具色調」群組。回傳群組底端的 Y 座標。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn paint_global_tone_group(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段。
    unsafe {
        let y = page.group_header("小工具色調", y)?;
        if ui.system_high_contrast {
            page.card(y, ROW_H_CAPTION)?;
            page.row_label(
                y,
                ROW_H_CAPTION,
                page.x1 - CARD_PAD,
                "自訂色調與透明度",
                "由系統高對比控制，以確保文字對比度",
                page.colors.text_secondary,
            )?;
            return Ok(y + ROW_H_CAPTION);
        }

        let tone = ui.widget_tone;
        let card_h = tone_rows_height(tone, ui.system_transparency) + PREVIEW_ROW_H;
        page.card(y, card_h)?;

        let cy = paint_tone_rows(page, ui, ToneTarget::Global, tone, y)?;
        page.divider(cy)?;

        paint_live_preview_row(page, ui, tone, cy)?;
        Ok(y + card_h)
    }
}

/// 繪製完整色調控制區（全域與個別覆寫共用），回傳底端的 Y 座標。
unsafe fn paint_tone_rows(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    target: ToneTarget,
    tone: WidgetToneConfig,
    y: f32,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段。
    unsafe {
        paint_swatch_row(page, ui, target, tone, y)?;
        let mut cy = y + SWATCH_ROW_H;
        for kind in [ToneSliderKind::Hue, ToneSliderKind::Strength] {
            page.divider(cy)?;
            paint_slider_row(page, ui, target, kind, tone, cy)?;
            cy += SLIDER_ROW_H;
        }
        page.divider(cy)?;
        // 圖磚就是目前的色調換上該選項，差別與實際卡片相同
        let looks = GLASS_CHOICES
            .map(|(name, glass_pct)| (name, Look::Card(WidgetToneConfig { glass_pct, ..tone })));
        let selected = usize::from(glass_choice(tone));
        paint_look_row(
            page,
            ui,
            (target, ToneSliderKind::Glass),
            &looks,
            selected,
            cy,
        )?;
        cy += LOOK_ROW_H;
        if let Some(note) = glass_note(ui.system_transparency) {
            let rect = D2D_RECT_F {
                left: page.x0 + CARD_PAD,
                top: cy - 8.0,
                right: page.x1 - CARD_PAD,
                bottom: cy + GLASS_NOTE_H - 8.0,
            };
            let color = page.colors.text_secondary;
            draw_ui_text(page.ctx, page.dwrite(), note, 12.0, 400, rect, color, 0)?;
            ui.info_zones.push(a11y::InfoZone {
                key: "glass-note".to_string(),
                name: note.to_string(),
                help: String::new(),
                rect: crate::focus::FocusRect::new(rect.left, rect.top, rect.right, rect.bottom),
                live: false,
            });
            cy += GLASS_NOTE_H;
        }
        page.divider(cy)?;
        paint_slider_row(page, ui, target, ToneSliderKind::Opacity, tone, cy)?;
        cy += SLIDER_ROW_H;
        page.divider(cy)?;
        let looks = BorderStrength::ALL.map(|border| {
            (
                border.label(),
                Look::Corner(WidgetToneConfig { border, ..tone }),
            )
        });
        let selected = usize::from(tone.border.index());
        paint_look_row(
            page,
            ui,
            (target, ToneSliderKind::Border),
            &looks,
            selected,
            cy,
        )?;
        cy += LOOK_ROW_H;
        page.divider(cy)?;
        let id = HitId::ToneShadow(target);
        let anim = ui.spring_value(
            &format!("tone_shadow:{id:?}"),
            if tone.shadow { 1.0 } else { 0.0 },
        );
        page.toggle_row(cy, SHADOW_LABEL, "", page.colors.text_secondary, anim)?;
        ui.hits.push(HitZone {
            id,
            rect: D2D_RECT_F {
                left: page.x0,
                top: cy,
                right: page.x1,
                bottom: cy + ROW_H,
            },
        });
        cy += ROW_H;
        page.divider(cy)?;
        paint_option_row(
            page,
            ui,
            target,
            ToneSliderKind::AccentSource,
            &ACCENT_SOURCE_LABELS,
            u8::from(tone.accent_hue_deg.is_some()),
            cy,
        )?;
        cy += ROW_H;
        if tone.accent_hue_deg.is_some() {
            page.divider(cy)?;
            paint_slider_row(page, ui, target, ToneSliderKind::Accent, tone, cy)?;
            cy += SLIDER_ROW_H;
        }
        Ok(cy)
    }
}

/// 繪製離散選項列（分段控制）。整段控制項登記為一個滑桿命中區：點選、拖曳、方向鍵與 UIA 數值
/// 都走 [`ToneSliderKind`] 的既有流程。
unsafe fn paint_option_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    target: ToneTarget,
    kind: ToneSliderKind,
    labels: &[&str],
    selected: u8,
    y: f32,
) -> Result<(), RenderError> {
    let id = HitId::ToneSlider(target, kind);
    let anim = ui.spring_value(&format!("tone_opt:{id:?}"), f32::from(selected));
    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段。
    let zones = unsafe { page.choice_row(y, kind.label(), labels, anim, 0.0)? };
    if let (Some(first), Some(last)) = (zones.first(), zones.last()) {
        let rect = D2D_RECT_F {
            right: last.right,
            ..*first
        };
        ui.slider_tracks.insert((target, kind), rect);
        ui.hits.push(HitZone { id, rect });
    }
    Ok(())
}

/// 玻璃與邊框圖磚裡的示意圖；底色、模糊、邊框與投影都取自實際的卡片配色。
#[derive(Debug, Clone, Copy, PartialEq)]
enum Look {
    /// 整張迷你卡片
    Card(WidgetToneConfig),
    /// 放大的卡片左上角（邊框很細，縮小後看不出差別）
    Corner(WidgetToneConfig),
}

/// 迷你桌布的明暗範圍（不含圓點；示意文字不會壓在圓點上）。
const fn mini_wallpaper_range(theme: ThemeMode) -> BackdropRange {
    let (lo, hi) = if matches!(theme, ThemeMode::Light) {
        (0.68, 0.79)
    } else {
        (0.25, 0.38)
    };
    BackdropRange {
        lo,
        mean: f32::midpoint(lo, hi),
        hi,
        soft: (lo, hi),
    }
}

/// 迷你桌布上這張卡片的配色。
fn mini_palette(theme: ThemeMode, tone: WidgetToneConfig) -> ThemePalette {
    let range = mini_wallpaper_range(theme);
    let toned = ThemePalette::for_mode(theme).apply_widget_tone_with_backdrop(
        theme,
        tone,
        Some(range.mean),
    );
    glass::apply(&toned, theme, tone, Some(range)).0
}

/// 迷你桌布上的圓點：在卡片外是銳利的，毛玻璃底下是糊開的，看得出玻璃透不透明。
unsafe fn fill_mini_disc(
    ctx: &ID2D1DeviceContext,
    theme: ThemeMode,
    center: Vector2,
    radius: f32,
    blurred: bool,
) -> Result<(), RenderError> {
    let color = if theme == ThemeMode::Light {
        ColorRgba::new(0.16, 0.36, 0.86, 1.0)
    } else {
        ColorRgba::new(0.98, 0.72, 0.34, 1.0)
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if !blurred {
            let disc = D2D1_ELLIPSE {
                point: center,
                radiusX: radius,
                radiusY: radius,
            };
            ctx.FillEllipse(&raw const disc, &solid(ctx, color)?);
            return Ok(());
        }
        let outer = radius * 2.1;
        let stops = [(0.0, 0.62), (0.35, 0.44), (0.7, 0.12), (1.0, 0.0)].map(|(position, a)| {
            D2D1_GRADIENT_STOP {
                position,
                color: to_d2d(ColorRgba { a, ..color }),
            }
        });
        let gradient = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        )
        .map_err(|e| classify_dx_error("CreateGradientStopCollection(look)", &e))?;
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            center,
            gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 },
            radiusX: outer,
            radiusY: outer,
        };
        let brush = ctx
            .CreateRadialGradientBrush(&raw const props, None, &gradient)
            .map_err(|e| classify_dx_error("CreateRadialGradientBrush(look)", &e))?;
        let disc = D2D1_ELLIPSE {
            point: center,
            radiusX: outer,
            radiusY: outer,
        };
        ctx.FillEllipse(&raw const disc, &brush);
    }
    Ok(())
}

/// 在 `stage` 上畫迷你桌布與一張卡片的底（投影、模糊、底色與邊框），傳回卡片的配色。
unsafe fn paint_mini_glass(
    ctx: &ID2D1DeviceContext,
    theme: ThemeMode,
    tone: WidgetToneConfig,
    (stage, stage_radius): (D2D_RECT_F, f32),
    (card, radius): (D2D_RECT_F, f32),
    line: f32,
) -> Result<ThemePalette, RenderError> {
    let palette = mini_palette(theme, tone);
    let rr = D2D1_ROUNDED_RECT {
        rect: card,
        radiusX: radius,
        radiusY: radius,
    };
    let clip = |rect: D2D_RECT_F, radius: f32, opacity: f32| {
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: 由有效的 context 取得工廠並建立幾何；`rr` 在呼叫期間存活。
        let shape = unsafe {
            ctx.GetFactory()
                .and_then(|factory| factory.CreateRoundedRectangleGeometry(&raw const rr))
                .and_then(|shape| shape.cast::<ID2D1Geometry>())
        };
        shape
            .map(|shape| D2D1_LAYER_PARAMETERS1 {
                contentBounds: rect,
                geometricMask: std::mem::ManuallyDrop::new(Some(shape)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            })
            .map_err(|e| classify_dx_error("CreateRoundedRectangleGeometry(look)", &e))
    };
    // SAFETY: 呼叫端確保位於有效繪製階段；每次 `PushLayer` 都有對應的 `PopLayer`。
    unsafe {
        let disc = Vector2 {
            X: card.right.min(stage.right) - 9.0,
            Y: card.top + 6.0,
        };
        let backdrop = |blurred: bool| {
            fill_mini_wallpaper(ctx, theme, stage, stage_radius);
            fill_mini_disc(ctx, theme, disc, 11.0, blurred)
        };
        let outer = clip(stage, stage_radius, 1.0)?;
        ctx.PushLayer(&raw const outer, None);
        let res = (|| {
            backdrop(false)?;
            if palette.shadow_alpha > 0.001 {
                draw_gaussian_shadow(ctx, &rr, 3.0, palette.shadow_alpha, 2.0);
                // 投影只留在卡片外圍：半透明的卡片透出的是桌布，不是投影
                let inner = clip(card, radius, 1.0)?;
                ctx.PushLayer(&raw const inner, None);
                let again = backdrop(false);
                ctx.PopLayer();
                drop(std::mem::ManuallyDrop::into_inner(inner.geometricMask));
                again?;
            }
            let blur = 1.0 - tone.clear_factor();
            if blur > 0.001 {
                let inner = clip(card, radius, blur)?;
                ctx.PushLayer(&raw const inner, None);
                let soft = backdrop(true);
                ctx.PopLayer();
                drop(std::mem::ManuallyDrop::into_inner(inner.geometricMask));
                soft?;
            }
            ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, palette.surface_bg)?);
            if palette.surface_edge_shadow.a > 0.001 {
                stroke_inset_rounded(ctx, card, radius, palette.surface_edge_shadow, line)?;
            }
            if palette.surface_border.a > 0.001 {
                let inner = D2D_RECT_F {
                    left: card.left + line,
                    top: card.top + line,
                    right: card.right - line,
                    bottom: card.bottom - line,
                };
                stroke_inset_rounded(ctx, inner, radius - line, palette.surface_border, line)?;
            }
            Ok(())
        })();
        ctx.PopLayer();
        drop(std::mem::ManuallyDrop::into_inner(outer.geometricMask));
        res.map(|()| palette)
    }
}

/// 以圖磚繪製離散選項列。整排登記為一個滑桿命中區（同 [`paint_option_row`]）；
/// 命中區左右各多出半個間距，等分後每一段正好對準一張圖磚。
unsafe fn paint_look_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    (target, kind): (ToneTarget, ToneSliderKind),
    looks: &[(&str, Look)],
    selected: usize,
    y: f32,
) -> Result<(), RenderError> {
    let left = page.x0 + CARD_PAD;
    let right = page.x1 - CARD_PAD;
    let title_w = measure_ui_text(page.dwrite(), kind.label(), 13.0, 500);
    let (grid, _) = tiles::TileGrid::place(looks.len(), true, title_w, right - left);
    let origin = (right - grid.width(), y + tiles::PAD_Y);
    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段。
    unsafe {
        page.row_label(
            y,
            LOOK_ROW_H,
            origin.0 - 12.0,
            kind.label(),
            "",
            page.colors.text_secondary,
        )?;
        for (i, (label, look)) in looks.iter().enumerate() {
            let rect = grid.tile(origin, i);
            let picture = D2D_RECT_F {
                bottom: rect.bottom - tiles::LABEL_H,
                ..rect
            };
            paint_look(page, ui.theme, *look, picture)?;
            tiles::paint_frame(page, rect, label, i == selected, false)?;
        }
    }
    let rect = D2D_RECT_F {
        left: origin.0 - tiles::GAP_X * 0.5,
        top: origin.1,
        right: right + tiles::GAP_X * 0.5,
        bottom: origin.1 + grid.height(),
    };
    ui.slider_tracks.insert((target, kind), rect);
    ui.hits.push(HitZone {
        id: HitId::ToneSlider(target, kind),
        rect,
    });
    Ok(())
}

/// 畫一張玻璃或邊框的示意圖。
unsafe fn paint_look(
    page: &PageCtx<'_>,
    theme: ThemeMode,
    look: Look,
    rect: D2D_RECT_F,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let (tone, card, radius, line) = match look {
        Look::Card(tone) => (
            tone,
            D2D_RECT_F {
                left: rect.left + 11.0,
                top: rect.top + 8.0,
                right: rect.right - 11.0,
                bottom: rect.bottom - 8.0,
            },
            6.0,
            1.0,
        ),
        Look::Corner(tone) => (
            tone,
            D2D_RECT_F {
                left: rect.left + 14.0,
                top: rect.top + 12.0,
                right: rect.right + 60.0,
                bottom: rect.bottom + 60.0,
            },
            16.0,
            2.0,
        ),
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let palette = paint_mini_glass(
            ctx,
            theme,
            tone,
            (rect, tiles::RADIUS),
            (card, radius),
            line,
        )?;
        if matches!(look, Look::Card(_)) {
            for (row, width, ink) in [
                (0.0, 16.0, palette.text_primary),
                (7.0, 25.0, palette.text_secondary),
            ] {
                let line = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: card.left + 6.0,
                        top: card.top + 7.0 + row,
                        right: card.left + 6.0 + width,
                        bottom: card.top + 10.0 + row,
                    },
                    radiusX: 1.5,
                    radiusY: 1.5,
                };
                ctx.FillRoundedRectangle(&raw const line, &solid(ctx, scale_alpha(ink, 0.8))?);
            }
        }
    }
    Ok(())
}

/// 繪製單一小工具設定頁的「卡片外觀」內容本體（色調覆寫 + 字型覆寫 + 區塊內即時預覽，對應 B3）。
///
/// 合併原「卡片色調」與「卡片字型」兩個獨立區塊為單一卡片，並將即時質感與字型預覽固定在區塊底部，
/// 讓調整滑桿與切換字型時不必捲回頁首即可一眼看到兩者疊加效果。
///
/// 外層「外觀與字型」揭密列（跟隨全域／自訂）由呼叫端（`manager_center` 設定頁）繪製；
/// 本函式只畫卡片本體，自 `y` 起。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
#[allow(clippy::too_many_lines)]
pub unsafe fn paint_widget_appearance_body(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    y: f32,
) -> Result<f32, RenderError> {
    let Some(entry) = ui.widgets.get(w_idx).cloned() else {
        return Ok(y);
    };
    let tone_custom = !ui.system_high_contrast && entry.tone_override.is_some();
    let effective_tone = entry.tone_override.unwrap_or(ui.widget_tone);
    let font_custom_family = entry.font_override.clone();
    let font_custom = font_custom_family.is_some();
    let effective_font = font_custom_family
        .as_deref()
        .unwrap_or(ui.widget_font.as_str())
        .to_string();

    let inner_left = page.x0 + CARD_PAD;
    let right = page.x1 - CARD_PAD;
    let inner_w = (right - inner_left).max(120.0);

    let _ = font_ui::ensure_specimen_fonts(page, ui);
    let specimen = ui.specimen_fonts.take();
    let fonts = specimen.as_ref().map(|(_, f)| f);

    let tone_section_h = if ui.system_high_contrast {
        ROW_H_CAPTION
    } else if tone_custom {
        ROW_H + tone_rows_height(effective_tone, ui.system_transparency)
    } else {
        ROW_H
    };

    let (font_pills, font_rel, font_pills_h) = if let Some(fam) = font_custom_family.as_deref() {
        let pills = font_ui::build_font_pills(ui, fam, Some(w_idx));
        let (rel, h) = font_ui::layout_font_pills(page, fonts, &pills, inner_w);
        (pills, rel, h + font_ui::PILL_BLOCK_PAD_Y * 2.0)
    } else {
        (Vec::new(), Vec::new(), 0.0)
    };
    let font_caption = font_ui::widget_font_caption(ui, font_custom_family.as_deref());
    let mode_labels = ["跟隨全域", "自訂"];
    let font_source_h = page.choice_row_height_captioned("字型來源", &font_caption, &mode_labels);
    let show_inline_preview = tone_custom || font_custom;
    let preview_h = if show_inline_preview {
        PREVIEW_ROW_H
    } else {
        0.0
    };
    let card_h = tone_section_h + font_source_h + font_pills_h + preview_h;

    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段。
    let result = unsafe {
        let mut cur_y = y;
        page.card(cur_y, card_h)?;

        // 上半部：色調來源（與色盤／滑桿）
        if ui.system_high_contrast {
            page.row_label(
                cur_y,
                ROW_H_CAPTION,
                right,
                "色調來源",
                "由系統高對比控制",
                page.colors.text_secondary,
            )?;
            cur_y += ROW_H_CAPTION;
        } else {
            let tone_anim = ui.spring_value(
                &format!("w_tone_mode:{w_idx}"),
                if tone_custom { 1.0 } else { 0.0 },
            );
            let zones = page.choice_row(cur_y, "色調來源", &mode_labels, tone_anim, 0.0)?;
            for (i, rect) in zones.into_iter().enumerate() {
                ui.hits.push(HitZone {
                    id: HitId::WidgetToneMode(w_idx, i),
                    rect,
                });
            }
            cur_y += ROW_H;
            if tone_custom {
                let target = ToneTarget::Widget(w_idx);
                page.divider(cur_y)?;
                cur_y = paint_tone_rows(page, ui, target, effective_tone, cur_y)?;
            }
        }

        // 中半部：字型來源（與自訂字型膠囊）
        page.divider(cur_y)?;
        let font_anim = ui.spring_value(
            &format!("w_font_mode:{w_idx}"),
            if font_custom { 1.0 } else { 0.0 },
        );
        let font_zones =
            page.choice_row_captioned(cur_y, "字型來源", &font_caption, &mode_labels, font_anim)?;
        for (m_i, rect) in font_zones.into_iter().enumerate() {
            ui.hits.push(HitZone {
                id: HitId::WidgetFontMode(w_idx, m_i),
                rect,
            });
        }
        cur_y += font_source_h;

        if font_custom {
            page.divider(cur_y)?;
            font_ui::draw_font_pill_block(
                page,
                ui,
                fonts,
                &font_pills,
                &font_rel,
                inner_left,
                cur_y + font_ui::PILL_BLOCK_PAD_Y,
            )?;
            cur_y += font_pills_h;
        }

        // 下半部：固定在區塊內的即時外觀預覽（同時呈現目前色調與字型）
        if show_inline_preview {
            page.divider(cur_y)?;
            paint_live_preview_row_for(
                page,
                ui,
                ToneTarget::Widget(w_idx),
                effective_tone,
                fonts,
                &effective_font,
                tone_custom,
                cur_y,
            )?;
            cur_y += preview_h;
        }
        Ok(cur_y)
    };
    ui.specimen_fonts = specimen;
    result
}

/// 繪製單一精選色盤圓點（含懸停微環、原色稜鏡漸層與選中白點）。
#[allow(clippy::too_many_arguments)]
unsafe fn draw_swatch_dot(
    ctx: &ID2D1DeviceContext,
    cx: f32,
    cy: f32,
    radius: f32,
    idx: usize,
    rgb: (u8, u8, u8),
    is_selected: bool,
    is_hovered: bool,
    dark_ui: bool,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if is_hovered && !is_selected {
            let halo = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: radius + 2.0,
                radiusY: radius + 2.0,
            };
            let halo_col = if dark_ui {
                ColorRgba::new(1.0, 1.0, 1.0, 0.24)
            } else {
                ColorRgba::new(0.0, 0.0, 0.0, 0.14)
            };
            ctx.DrawEllipse(&raw const halo, &solid(ctx, halo_col)?, 1.4, None);
        }

        if idx == 0 {
            draw_multicolor_swatch(ctx, cx, cy, radius, dark_ui)?;
        } else {
            let fill_col = ColorRgba::new(
                f32::from(rgb.0) / 255.0,
                f32::from(rgb.1) / 255.0,
                f32::from(rgb.2) / 255.0,
                1.0,
            );
            let dot = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: radius,
                radiusY: radius,
            };
            ctx.FillEllipse(&raw const dot, &solid(ctx, fill_col)?);
            let is_frost = TINT_SWATCHES.get(idx).is_some_and(|s| s.frost_white);
            let rim_col = if is_frost {
                if dark_ui {
                    ColorRgba::new(1.0, 1.0, 1.0, 0.42)
                } else {
                    ColorRgba::new(0.0, 0.0, 0.0, 0.24)
                }
            } else if dark_ui {
                ColorRgba::new(1.0, 1.0, 1.0, 0.16)
            } else {
                ColorRgba::new(0.0, 0.0, 0.0, 0.13)
            };
            let rim = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: radius - 0.4,
                radiusY: radius - 0.4,
            };
            ctx.DrawEllipse(
                &raw const rim,
                &solid(ctx, rim_col)?,
                if is_frost { 1.0 } else { 0.8 },
                None,
            );
        }

        if is_selected {
            let is_frost = TINT_SWATCHES.get(idx).is_some_and(|s| s.frost_white);
            let dark_center = (idx == 0 && !dark_ui) || is_frost;
            let shadow = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy + 0.4 },
                radiusX: 3.7,
                radiusY: 3.7,
            };
            let shadow_col = if dark_center {
                ColorRgba::new(1.0, 1.0, 1.0, 0.72)
            } else {
                ColorRgba::new(0.0, 0.0, 0.0, 0.24)
            };
            ctx.FillEllipse(&raw const shadow, &solid(ctx, shadow_col)?);
            let inner = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: 3.3,
                radiusY: 3.3,
            };
            let dot_col = if dark_center {
                ColorRgba::new(0.18, 0.19, 0.23, 0.94)
            } else {
                ColorRgba::new(1.0, 1.0, 1.0, 0.98)
            };
            ctx.FillEllipse(&raw const inner, &solid(ctx, dot_col)?);
        }
    }
    Ok(())
}

/// 繪製精選色盤列（左側標題 + 右側 12 顆 Apple 圓點色盤）。
unsafe fn paint_swatch_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    target: ToneTarget,
    tone: WidgetToneConfig,
    y: f32,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    let matched = tone.matched_swatch();
    let count = TINT_SWATCHES.len();
    #[allow(clippy::cast_precision_loss)]
    let total_w = (count.saturating_sub(1) as f32) * SWATCH_PITCH + SWATCH_DIAMETER;
    let right_edge = page.x1 - CARD_PAD;
    let first_cx = right_edge - total_w + SWATCH_DIAMETER * 0.5;
    let cy = y + SWATCH_ROW_H * 0.5;
    let radius = SWATCH_DIAMETER * 0.5;

    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            ctx,
            page.dwrite(),
            "精選色盤",
            13.0,
            400,
            D2D_RECT_F {
                left: page.x0 + CARD_PAD,
                top: y,
                right: first_cx - radius - 12.0,
                bottom: y + SWATCH_ROW_H,
            },
            colors.text_primary,
            0,
        )?;

        let dark_ui = colors.window_bg.r < 0.5;
        for (idx, sw) in TINT_SWATCHES.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let cx = first_cx + (idx as f32) * SWATCH_PITCH;
            let hit_id = HitId::ToneSwatch(target, idx);
            let is_selected = matched == Some(idx);
            let is_hovered = ui.hovered.as_ref() == Some(&hit_id);

            // 命中區：色點每側外扩 2 DIP、上下對稱（對齊 4 DIP 網格）
            let hit_half = radius + 2.0;
            ui.hits.push(HitZone {
                id: hit_id,
                rect: D2D_RECT_F {
                    left: cx - hit_half,
                    top: cy - hit_half,
                    right: cx + hit_half,
                    bottom: cy + hit_half,
                },
            });
            draw_swatch_dot(
                ctx,
                cx,
                cy,
                radius,
                idx,
                sw.preview_rgb,
                is_selected,
                is_hovered,
                dark_ui,
            )?;
        }
    }
    Ok(())
}

/// 繪製「原色／自動」多彩玻璃圓點（對齊 macOS 外觀設定第一顆 Multicolor 色盤）。
unsafe fn draw_multicolor_swatch(
    ctx: &ID2D1DeviceContext,
    cx: f32,
    cy: f32,
    radius: f32,
    dark_ui: bool,
) -> Result<(), RenderError> {
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: to_d2d(ColorRgba::new(0.24, 0.62, 1.0, 1.0)),
        },
        D2D1_GRADIENT_STOP {
            position: 0.36,
            color: to_d2d(ColorRgba::new(0.69, 0.38, 0.96, 1.0)),
        },
        D2D1_GRADIENT_STOP {
            position: 0.70,
            color: to_d2d(ColorRgba::new(1.0, 0.48, 0.36, 1.0)),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: to_d2d(ColorRgba::new(0.26, 0.82, 0.48, 1.0)),
        },
    ];
    let outer = D2D1_ELLIPSE {
        point: Vector2 { X: cx, Y: cy },
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 {
                    X: cx - radius,
                    Y: cy - radius,
                },
                endPoint: Vector2 {
                    X: cx + radius,
                    Y: cy + radius,
                },
            };
            if let Ok(grad) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                ctx.FillEllipse(&raw const outer, &grad);
            }
        }
        // 中央柔霧玻璃核（一眼辨識為「無額外著色／跟隨系統原色」）
        let core_col = if dark_ui {
            ColorRgba::new(0.22, 0.22, 0.24, 0.92)
        } else {
            ColorRgba::new(0.95, 0.95, 0.96, 0.92)
        };
        let core = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: radius - 2.6,
            radiusY: radius - 2.6,
        };
        ctx.FillEllipse(&raw const core, &solid(ctx, core_col)?);
        let rim = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: radius - 0.4,
            radiusY: radius - 0.4,
        };
        let rim_col = if dark_ui {
            ColorRgba::new(1.0, 1.0, 1.0, 0.18)
        } else {
            ColorRgba::new(0.0, 0.0, 0.0, 0.12)
        };
        ctx.DrawEllipse(&raw const rim, &solid(ctx, rim_col)?, 0.8, None);
    }
    Ok(())
}

/// 繪製不透明度滑桿的漸層活性軌道。
unsafe fn draw_opacity_track(
    ctx: &ID2D1DeviceContext,
    track_rect: D2D_RECT_F,
    track_r: f32,
    thumb_x: f32,
    base_col: ColorRgba,
    seg_track: ColorRgba,
    ratio: f32,
) -> Result<(), RenderError> {
    let rr = D2D1_ROUNDED_RECT {
        rect: track_rect,
        radiusX: track_r,
        radiusY: track_r,
    };
    let track_h = track_rect.bottom - track_rect.top;
    let cy = f32::midpoint(track_rect.top, track_rect.bottom);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, seg_track)?);
        if ratio <= 0.005 {
            return Ok(());
        }
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d(ColorRgba::new(base_col.r, base_col.g, base_col.b, 0.35)),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: to_d2d(ColorRgba::new(base_col.r, base_col.g, base_col.b, 0.96)),
            },
        ];
        let fill_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: track_rect.left,
                top: track_rect.top,
                right: thumb_x.max(track_rect.left + track_h),
                bottom: track_rect.bottom,
            },
            radiusX: track_r,
            radiusY: track_r,
        };
        if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 {
                    X: track_rect.left,
                    Y: cy,
                },
                endPoint: Vector2 {
                    X: track_rect.right,
                    Y: cy,
                },
            };
            if let Ok(grad) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                ctx.FillRoundedRectangle(&raw const fill_rr, &grad);
            }
        }
    }
    Ok(())
}

/// 繪製 Apple 圓形滑桿拇指（克制風格：無多餘陰影、純白圓鈕、微邊框與色相核點）。
/// `muted` 時（該列目前沒有作用）圓鈕改為淡灰，與標籤、軌道一起呈現停用狀態。
#[allow(clippy::too_many_arguments)]
unsafe fn draw_slider_thumb(
    ctx: &ID2D1DeviceContext,
    thumb_x: f32,
    cy: f32,
    kind: ToneSliderKind,
    tone: WidgetToneConfig,
    (is_hovered, is_dragging): (bool, bool),
    dark_ui: bool,
    muted: bool,
) -> Result<(), RenderError> {
    let thumb_r = if is_dragging {
        SLIDER_THUMB_R + 0.8
    } else if is_hovered {
        SLIDER_THUMB_R + 0.4
    } else {
        SLIDER_THUMB_R
    };
    let knob_col = match (dark_ui, muted) {
        (_, false) => ColorRgba::new(1.0, 1.0, 1.0, 0.99),
        (true, true) => ColorRgba::new(0.56, 0.57, 0.61, 1.0),
        (false, true) => ColorRgba::new(0.97, 0.97, 0.98, 1.0),
    };
    let rim_col = if dark_ui {
        ColorRgba::new(0.0, 0.0, 0.0, 0.25)
    } else {
        ColorRgba::new(0.0, 0.0, 0.0, 0.15)
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        // 克制：無陰影圖層，圓鈕本身即為唯一視覺主體
        let thumb = D2D1_ELLIPSE {
            point: Vector2 { X: thumb_x, Y: cy },
            radiusX: thumb_r,
            radiusY: thumb_r,
        };
        ctx.FillEllipse(&raw const thumb, &solid(ctx, knob_col)?);
        ctx.DrawEllipse(&raw const thumb, &solid(ctx, rim_col)?, 0.8, None);

        if matches!(kind, ToneSliderKind::Hue | ToneSliderKind::Accent) {
            let s = tone.sanitized();
            let hue_dot_col = if matches!(kind, ToneSliderKind::Accent) {
                s.accent_hue_deg
                    .map_or(ColorRgba::new(0.62, 0.63, 0.67, 0.85), |h| {
                        hsl_to_rgba(f32::from(h), 0.78, 0.54, 1.0)
                    })
            } else if !s.enabled || s.strength_pct == 0 {
                ColorRgba::new(0.62, 0.63, 0.67, 0.85)
            } else {
                hsl_to_rgba(
                    f32::from(s.hue_deg),
                    f32::from(s.saturation_pct) / 100.0,
                    0.54,
                    1.0,
                )
            };
            let core = D2D1_ELLIPSE {
                point: Vector2 { X: thumb_x, Y: cy },
                radiusX: 3.6,
                radiusY: 3.6,
            };
            ctx.FillEllipse(&raw const core, &solid(ctx, hue_dot_col)?);
        }
    }
    Ok(())
}

/// 繪製單一 Apple 風格滑桿列（左側標籤 + 中右側軌道與圓形拇指 + 最右側等寬讀數）。
#[allow(clippy::too_many_lines)]
unsafe fn paint_slider_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    target: ToneTarget,
    kind: ToneSliderKind,
    tone: WidgetToneConfig,
    y: f32,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    let right_edge = page.x1 - CARD_PAD;
    let value_left = right_edge - SLIDER_VALUE_W;
    let track_right = value_left - SLIDER_VALUE_GAP;
    let track_left = track_right - SLIDER_TRACK_W;
    let cy = y + SLIDER_ROW_H * 0.5;
    let track_h = SLIDER_TRACK_H;
    let track_r = track_h * 0.5;
    let track_rect = D2D_RECT_F {
        left: track_left,
        top: cy - track_h * 0.5,
        right: track_right,
        bottom: cy + track_h * 0.5,
    };

    let hit_id = HitId::ToneSlider(target, kind);
    let is_dragging = ui
        .dragging_slider
        .is_some_and(|(t, k, _)| t == target && k == kind);
    let is_hovered = ui.hovered.as_ref() == Some(&hit_id) || is_dragging;

    ui.hits.push(HitZone {
        id: hit_id,
        rect: D2D_RECT_F {
            left: track_left - 8.0,
            top: y + 4.0,
            right: track_right + 8.0,
            bottom: y + SLIDER_ROW_H - 4.0,
        },
    });
    ui.slider_tracks.insert((target, kind), track_rect);

    let ratio = kind.normalized(tone);
    let thumb_x = track_left + (track_right - track_left) * ratio;
    let dark_ui = colors.window_bg.r < 0.5;
    // 軌道中性底色（Quiet Glass `--track-neutral`）；高對比跟隨系統色
    let track_col = if colors.high_contrast {
        colors.seg_track
    } else if dark_ui {
        TRACK_NEUTRAL_DARK
    } else {
        TRACK_NEUTRAL_LIGHT
    };
    // 填色條用系統強調色（`accent_ui`：經對比守門、對卡片至少 3:1，`FP-23`）；
    // 該列未作用時改用克制淡灰（與拇指 muted 同一套停用語彙）
    // 不透明度與著色與否無關，永遠有作用
    let fill_col = if tone.enabled || matches!(kind, ToneSliderKind::Opacity) {
        colors.accent_ui
    } else if dark_ui {
        ColorRgba::new(0.58, 0.60, 0.66, 0.45)
    } else {
        ColorRgba::new(0.52, 0.54, 0.60, 0.42)
    };

    // 色相目前沒有作用（未著色、霜白或石墨）：標籤改次要色、軌道再淡一階（滑鈕照畫，
    // 與未著色時的「著色強度」同一套停用樣式）；點選軌道仍可直接挑一個色相
    let hue_idle = matches!(kind, ToneSliderKind::Hue)
        && !(tone.enabled && !tone.is_frost_white() && !tone.is_graphite())
        && !is_hovered;
    // 整列停用（色相無作用，或未著色時的著色強度）：標籤、圓鈕與讀數一起變淡
    let row_muted =
        hue_idle || (matches!(kind, ToneSliderKind::Strength) && !tone.enabled && !is_hovered);

    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            ctx,
            page.dwrite(),
            kind.label(),
            13.0,
            400,
            D2D_RECT_F {
                left: page.x0 + CARD_PAD,
                top: y,
                right: track_left - 12.0,
                bottom: y + SLIDER_ROW_H,
            },
            // 未著色時著色強度沒有作用：標籤與色相一樣改次要色（軌道已是灰色填色）
            if row_muted {
                colors.text_secondary
            } else {
                colors.text_primary
            },
            0,
        )?;

        match kind {
            ToneSliderKind::Hue => draw_hue_spectrum_track(
                ctx,
                track_rect,
                track_r,
                dark_ui,
                if hue_idle {
                    HueTrackState::Idle
                } else if tone.enabled
                    && tone.strength_pct > 0
                    && !tone.is_frost_white()
                    && !tone.is_graphite()
                {
                    HueTrackState::Active
                } else {
                    HueTrackState::Muted
                },
            )?,
            ToneSliderKind::Accent => {
                draw_hue_spectrum_track(ctx, track_rect, track_r, dark_ui, HueTrackState::Active)?;
            }
            // 離散選項由 `paint_option_row` 以分段控制繪製，不會走到滑桿列
            ToneSliderKind::Glass | ToneSliderKind::Border | ToneSliderKind::AccentSource => {
                return Ok(());
            }
            ToneSliderKind::Strength => {
                let rr = D2D1_ROUNDED_RECT {
                    rect: track_rect,
                    radiusX: track_r,
                    radiusY: track_r,
                };
                ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, track_col)?);
                if ratio > 0.005 {
                    let fill_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: track_left,
                            top: track_rect.top,
                            right: thumb_x.max(track_left + track_h),
                            bottom: track_rect.bottom,
                        },
                        radiusX: track_r,
                        radiusY: track_r,
                    };
                    ctx.FillRoundedRectangle(&raw const fill_rr, &solid(ctx, fill_col)?);
                }
            }
            ToneSliderKind::Opacity => {
                draw_opacity_track(
                    ctx, track_rect, track_r, thumb_x, fill_col, track_col, ratio,
                )?;
            }
        }

        draw_slider_thumb(
            ctx,
            thumb_x,
            cy,
            kind,
            tone,
            (is_hovered, is_dragging),
            dark_ui,
            row_muted,
        )?;

        let val_str = kind.format_value(tone);
        draw_ui_text(
            ctx,
            page.dwrite(),
            &val_str,
            12.0,
            400,
            D2D_RECT_F {
                left: value_left,
                top: y,
                right: right_edge,
                bottom: y + SLIDER_ROW_H,
            },
            if row_muted {
                ColorRgba {
                    a: colors.text_secondary.a * 0.55,
                    ..colors.text_secondary
                }
            } else {
                colors.text_secondary
            },
            2,
        )?;
    }
    Ok(())
}

/// 色相光譜軌道的呈現狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HueTrackState {
    /// 色相正在套用
    Active,
    /// 已著色但強度為零：柔化提示
    Muted,
    /// 色相目前沒有作用（未著色、霜白或石墨）：明顯淡化、不畫滑鈕
    Idle,
}

/// 繪製 0°–360° 連續平滑色相光譜軌道（未套用色相時依狀態淡化）。
unsafe fn draw_hue_spectrum_track(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    radius: f32,
    dark_ui: bool,
    state: HueTrackState,
) -> Result<(), RenderError> {
    let alpha = match state {
        HueTrackState::Active => 1.0,
        HueTrackState::Muted => 0.52,
        HueTrackState::Idle => 0.28,
    };
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: to_d2d(hsl_to_rgba(0.0, 0.90, 0.56, alpha)),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0 / 6.0,
            color: to_d2d(hsl_to_rgba(60.0, 0.92, 0.54, alpha)),
        },
        D2D1_GRADIENT_STOP {
            position: 2.0 / 6.0,
            color: to_d2d(hsl_to_rgba(120.0, 0.72, 0.50, alpha)),
        },
        D2D1_GRADIENT_STOP {
            position: 3.0 / 6.0,
            color: to_d2d(hsl_to_rgba(180.0, 0.78, 0.50, alpha)),
        },
        D2D1_GRADIENT_STOP {
            position: 4.0 / 6.0,
            color: to_d2d(hsl_to_rgba(240.0, 0.88, 0.60, alpha)),
        },
        D2D1_GRADIENT_STOP {
            position: 5.0 / 6.0,
            color: to_d2d(hsl_to_rgba(300.0, 0.82, 0.58, alpha)),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: to_d2d(hsl_to_rgba(360.0, 0.90, 0.56, alpha)),
        },
    ];
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 {
                    X: rect.left,
                    Y: rect.top,
                },
                endPoint: Vector2 {
                    X: rect.right,
                    Y: rect.top,
                },
            };
            if let Ok(grad) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                ctx.FillRoundedRectangle(&raw const rr, &grad);
            }
        }
        let border = if dark_ui {
            ColorRgba::new(1.0, 1.0, 1.0, 0.14)
        } else {
            ColorRgba::new(0.0, 0.0, 0.0, 0.12)
        };
        stroke_inset_rounded(ctx, rect, radius, border, 0.75)?;
    }
    Ok(())
}

/// 繪製柔和的 macOS 桌布漸層舞台（供小工具設定頁頂端預覽背板使用，調整玻璃不透明度時可直覺看見透光感）。
///
/// # Safety
/// 呼叫端必須確保 `ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn draw_preview_wallpaper_stage(
    ctx: &ID2D1DeviceContext,
    theme: ThemeMode,
    stage_rect: D2D_RECT_F,
    radius: f32,
) {
    let stops = if theme == ThemeMode::Light {
        [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d(ColorRgba::new(0.68, 0.80, 0.96, 0.42)),
            },
            D2D1_GRADIENT_STOP {
                position: 0.55,
                color: to_d2d(ColorRgba::new(0.82, 0.74, 0.95, 0.36)),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: to_d2d(ColorRgba::new(0.96, 0.80, 0.76, 0.38)),
            },
        ]
    } else {
        [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d(ColorRgba::new(0.14, 0.28, 0.48, 0.44)),
            },
            D2D1_GRADIENT_STOP {
                position: 0.55,
                color: to_d2d(ColorRgba::new(0.28, 0.18, 0.42, 0.40)),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: to_d2d(ColorRgba::new(0.14, 0.36, 0.40, 0.42)),
            },
        ]
    };
    let rr = D2D1_ROUNDED_RECT {
        rect: stage_rect,
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 {
                    X: stage_rect.left,
                    Y: stage_rect.top,
                },
                endPoint: Vector2 {
                    X: stage_rect.right,
                    Y: stage_rect.bottom,
                },
            };
            if let Ok(grad) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                ctx.FillRoundedRectangle(&raw const rr, &grad);
            }
        }
    }
}

/// 縮圖背後的迷你桌布（不透明漸層）。
///
/// # Safety
/// 呼叫端必須確保 `ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
unsafe fn fill_mini_wallpaper(
    ctx: &ID2D1DeviceContext,
    theme: ThemeMode,
    rect: D2D_RECT_F,
    radius: f32,
) {
    let wp_stops = if theme == ThemeMode::Light {
        [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d(ColorRgba::new(0.54, 0.74, 0.96, 1.0)),
            },
            D2D1_GRADIENT_STOP {
                position: 0.55,
                color: to_d2d(ColorRgba::new(0.76, 0.64, 0.94, 1.0)),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: to_d2d(ColorRgba::new(0.96, 0.72, 0.66, 1.0)),
            },
        ]
    } else {
        [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d(ColorRgba::new(0.14, 0.30, 0.52, 1.0)),
            },
            D2D1_GRADIENT_STOP {
                position: 0.55,
                color: to_d2d(ColorRgba::new(0.32, 0.20, 0.48, 1.0)),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: to_d2d(ColorRgba::new(0.16, 0.42, 0.46, 1.0)),
            },
        ]
    };
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &wp_stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 {
                    X: rect.left,
                    Y: rect.top,
                },
                endPoint: Vector2 {
                    X: rect.right,
                    Y: rect.bottom,
                },
            };
            if let Ok(grad) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                ctx.FillRoundedRectangle(&raw const rr, &grad);
            }
        }
    }
}

/// 繪製迷你桌布背景與其上的色調＋字型小工具卡片縮影。
#[allow(clippy::too_many_lines)]
unsafe fn draw_mini_preview_card(
    page: &PageCtx<'_>,
    theme: ThemeMode,
    tone: WidgetToneConfig,
    fonts: Option<&FontSystem>,
    font_family: &str,
    preview_rect: D2D_RECT_F,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let mini = D2D_RECT_F {
            left: preview_rect.left + 8.0,
            top: preview_rect.top + 8.0,
            right: preview_rect.right - 8.0,
            bottom: preview_rect.bottom - 8.0,
        };
        // 同心圓角：內嵌層半徑 = concentric_radius(外層舞台半徑, 內嵌距)，而非任意值
        let mini_radius = concentric_radius(10.0, 8.0);
        let card_pal = paint_mini_glass(
            ctx,
            theme,
            tone,
            (preview_rect, 10.0),
            (mini, mini_radius),
            1.0,
        )?;
        stroke_inset_rounded(ctx, preview_rect, 10.0, page.colors.card_border, 1.0)?;

        let center = Vector2 {
            X: mini.left + 16.0,
            Y: f32::midpoint(mini.top, mini.bottom),
        };
        let ring_el = D2D1_ELLIPSE {
            point: center,
            radiusX: 8.0,
            radiusY: 8.0,
        };
        let track_col = ColorRgba::new(
            card_pal.accent.r,
            card_pal.accent.g,
            card_pal.accent.b,
            0.26,
        );
        ctx.DrawEllipse(&raw const ring_el, &solid(ctx, track_col)?, 2.6, None);
        if let Ok(path) = page.gpu.d2d_factory.CreatePathGeometry() {
            if let Ok(sink) = path.Open() {
                let rad = 8.0_f32;
                let start = -std::f32::consts::FRAC_PI_2;
                let end = start + std::f32::consts::TAU * 0.72;
                sink.BeginFigure(
                    Vector2 {
                        X: center.X + rad * start.cos(),
                        Y: center.Y + rad * start.sin(),
                    },
                    D2D1_FIGURE_BEGIN_HOLLOW,
                );
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: Vector2 {
                        X: center.X + rad * end.cos(),
                        Y: center.Y + rad * end.sin(),
                    },
                    size: D2D_SIZE_F {
                        width: rad,
                        height: rad,
                    },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_LARGE,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                let _ = sink.Close();
                ctx.DrawGeometry(&path, &solid(ctx, card_pal.accent)?, 2.6, page.stroke);
            }
        }

        let label_rect = D2D_RECT_F {
            left: mini.left + 32.0,
            top: mini.top + 4.0,
            right: mini.right - 8.0,
            bottom: mini.top + 20.0,
        };
        let clean_fam = sanitize_font_family(font_family);
        let fam_opt = (!clean_fam.is_empty()).then_some(clean_fam.as_str());
        let drew_custom = if let (Some(fs), Some(fam)) = (fonts, fam_opt) {
            if let Ok(format) =
                fs.create_format_for_family(&page.gpu.dwrite_factory, Some(fam), 11.0, 600)
            {
                let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let wide: Vec<u16> = "Aa 72%".encode_utf16().collect();
                if let Ok(layout) = page.gpu.dwrite_factory.CreateTextLayout(
                    &wide,
                    &format,
                    (label_rect.right - label_rect.left).max(1.0),
                    (label_rect.bottom - label_rect.top).max(1.0),
                ) {
                    fs.refine_custom_layout(&layout, &wide, 11.0, true);
                    ctx.DrawTextLayout(
                        Vector2 {
                            X: label_rect.left,
                            Y: label_rect.top,
                        },
                        &layout,
                        &solid(ctx, card_pal.text_primary)?,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                    true
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        };
        if !drew_custom {
            draw_ui_text(
                ctx,
                page.dwrite(),
                "Aa 72%",
                11.0,
                600,
                label_rect,
                card_pal.text_primary,
                0,
            )?;
        }
        let bar_y = mini.bottom - 8.0;
        let bar_track = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: mini.left + 32.0,
                top: bar_y,
                right: mini.right - 8.0,
                bottom: bar_y + 4.0,
            },
            radiusX: 2.0,
            radiusY: 2.0,
        };
        ctx.FillRoundedRectangle(&raw const bar_track, &solid(ctx, card_pal.gauge_track)?);
        let bar_fill = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: mini.left + 32.0,
                top: bar_y,
                right: mini.left + 32.0 + (mini.right - 8.0 - (mini.left + 32.0)) * 0.72,
                bottom: bar_y + 4.0,
            },
            radiusX: 2.0,
            radiusY: 2.0,
        };
        ctx.FillRoundedRectangle(&raw const bar_fill, &solid(ctx, card_pal.accent)?);
    }
    Ok(())
}

/// 繪製底部即時毛玻璃質感與字型預覽列（供全域「小工具色調」呼叫）。
unsafe fn paint_live_preview_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    tone: WidgetToneConfig,
    y: f32,
) -> Result<(), RenderError> {
    let font_family = ui.widget_font.clone();
    let _ = font_ui::ensure_specimen_fonts(page, ui);
    let specimen = ui.specimen_fonts.take();
    let fonts = specimen.as_ref().map(|(_, f)| f);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    let res = unsafe {
        paint_live_preview_row_for(
            page,
            ui,
            ToneTarget::Global,
            tone,
            fonts,
            &font_family,
            true,
            y,
        )
    };
    ui.specimen_fonts = specimen;
    res
}

/// 繪製全域或單一小工具即時外觀預覽列（同時套用色調、不透明度與目前生效字型）。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
unsafe fn paint_live_preview_row_for(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    target: ToneTarget,
    tone: WidgetToneConfig,
    fonts: Option<&FontSystem>,
    font_family: &str,
    show_reset: bool,
    y: f32,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    let preview_rect = D2D_RECT_F {
        left: page.x0 + CARD_PAD,
        top: y + 8.0,
        right: page.x0 + CARD_PAD + 132.0,
        bottom: y + PREVIEW_ROW_H - 8.0,
    };

    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_mini_preview_card(page, ui.theme, tone, fonts, font_family, preview_rect)?;

        let reset_left = if show_reset {
            let is_neutral = tone.is_neutral();
            let reset_id = HitId::ToneReset(target);
            let btn_rect = if is_neutral {
                let btn = page.button_right(
                    page.x1 - CARD_PAD,
                    y + (PREVIEW_ROW_H - CONTROL_H) * 0.5,
                    CONTROL_H,
                    "還原預設",
                    ButtonKind::Disabled,
                    false,
                )?;
                ui.inert_hits.push(HitZone {
                    id: reset_id,
                    rect: btn,
                });
                btn
            } else {
                let btn = page.button_right(
                    page.x1 - CARD_PAD,
                    y + (PREVIEW_ROW_H - CONTROL_H) * 0.5,
                    CONTROL_H,
                    "還原預設",
                    ButtonKind::Normal,
                    ui.hovered.as_ref() == Some(&reset_id),
                )?;
                ui.hits.push(HitZone {
                    id: reset_id,
                    rect: btn,
                });
                btn
            };
            btn_rect.left - 12.0
        } else {
            page.x1 - CARD_PAD
        };

        let clean_font = sanitize_font_family(font_family);
        let font_label = if clean_font.is_empty() {
            "系統預設".to_string()
        } else {
            font_display_name(&clean_font).to_string()
        };
        let is_widget = matches!(target, ToneTarget::Widget(_));
        let heading = if is_widget {
            "即時外觀預覽"
        } else {
            "即時質感預覽"
        };
        let summary = if is_widget {
            let short_tone = if tone.is_neutral() {
                "預設色調".to_string()
            } else {
                tone_summary_text(tone)
            };
            format!("{short_tone} · 字型：{font_label}")
        } else {
            tone_summary_text(tone)
        };
        let text_left = preview_rect.right + 16.0;
        let text_right = reset_left.max(text_left + 20.0);
        draw_ui_text(
            ctx,
            page.dwrite(),
            heading,
            12.5,
            600,
            D2D_RECT_F {
                left: text_left,
                top: y + 8.0,
                right: text_right,
                bottom: y + 32.0,
            },
            colors.text_primary,
            0,
        )?;
        draw_ui_text(
            ctx,
            page.dwrite(),
            &summary,
            11.5,
            400,
            D2D_RECT_F {
                left: text_left,
                top: y + 32.0,
                right: text_right,
                bottom: y + PREVIEW_ROW_H - 8.0,
            },
            colors.text_secondary,
            0,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{manager_input_stub, paint_offscreen};
    use super::super::{MANAGER_TAB_APPEARANCE, ManagerUiState, TITLE_BAR_H};
    use super::*;
    use crate::device::SharedGpuDevice;

    fn appearance(gpu: &SharedGpuDevice, scroll: f32) -> ManagerUiState {
        let mut ui =
            ManagerUiState::from_input(&manager_input_stub(), false, MANAGER_TAB_APPEARANCE);
        ui.window_width_dip = 740.0;
        ui.window_height_dip = 1600.0;
        ui.content_scroll = super::super::SpringVal::new(scroll);
        paint_offscreen(gpu, &mut ui);
        ui
    }

    #[test]
    fn the_glass_row_says_why_cards_are_opaque() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP");
        let mut ui = appearance(&gpu, 0.0);
        let mut look = |transparency: bool| {
            ui.system_transparency = transparency;
            paint_offscreen(&gpu, &mut ui);
            let row = ui.slider_tracks[&(ToneTarget::Global, ToneSliderKind::Glass)];
            let next = ui.slider_tracks[&(ToneTarget::Global, ToneSliderKind::Opacity)];
            let note = ui
                .info_zones
                .iter()
                .find(|z| z.key == "glass-note")
                .cloned();
            (row.bottom, next.top, note)
        };
        let (_, usual_top, hidden) = look(true);
        assert!(hidden.is_none());
        let (row, next, note) = look(false);
        let note = note.expect("說明");
        // 在玻璃與透明度兩列之間，不蓋到任何一列
        assert!(note.rect.top >= row && note.rect.bottom <= next, "{note:?}");
        assert!((next - usual_top - GLASS_NOTE_H).abs() < 0.01);
        assert!(note.name.contains("透明效果"));
    }

    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn each_look_tile_sits_in_its_own_share_of_the_hit_zone() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP");
        let ui = appearance(&gpu, 0.0);
        for (kind, count) in [
            (ToneSliderKind::Glass, GLASS_CHOICES.len()),
            (ToneSliderKind::Border, BorderStrength::ALL.len()),
        ] {
            let track = ui.slider_tracks[&(ToneTarget::Global, kind)];
            let width = track.right - track.left;
            let (grid, _) = tiles::TileGrid::place(count, true, 40.0, 600.0);
            assert!((width - grid.width() - tiles::GAP_X).abs() < 0.01);
            for i in 0..count {
                let tile = grid.tile((track.left + tiles::GAP_X * 0.5, track.top), i);
                for x in [tile.left + 0.5, tile.right - 0.5] {
                    let share = (x - track.left) / width * count as f32;
                    assert!(share > i as f32 && share < (i + 1) as f32, "{kind:?} {i}");
                }
            }
        }
    }

    #[test]
    fn looks_differ_from_each_other() {
        // 圖磚用的就是實際配色：任兩個選項畫出來的底色或邊框必須不同
        let base = WidgetToneConfig::default();
        for theme in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted] {
            let face = |tone: WidgetToneConfig| {
                let p = mini_palette(theme, tone);
                (p.surface_bg, p.surface_border, tone.clear_factor())
            };
            let glass =
                GLASS_CHOICES.map(|(_, glass_pct)| face(WidgetToneConfig { glass_pct, ..base }));
            assert!(glass[0] != glass[1] && glass[1] != glass[2] && glass[0] != glass[2]);
            let border =
                BorderStrength::ALL.map(|border| face(WidgetToneConfig { border, ..base }));
            assert!(border[0] != border[1] && border[1] != border[2]);
        }
    }

    #[test]
    fn shadow_switch_is_on_the_page_and_reads_as_a_switch() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP");
        let ui = appearance(&gpu, 0.0);
        let id = HitId::ToneShadow(ToneTarget::Global);
        assert!(ui.hits.iter().any(|zone| zone.id == id));
        assert!(ui.tone_of(ToneTarget::Global).shadow);
    }

    #[test]
    fn title_bar_appears_only_after_scrolling_and_covers_the_content() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP");
        assert!(appearance(&gpu, 0.0).title_bar_rect.is_none());
        let ui = appearance(&gpu, 200.0);
        let bar = ui.title_bar_rect.expect("title bar");
        assert!((bar.bottom - TITLE_BAR_H).abs() < 0.01);
        for x in [bar.left + 60.0, bar.right - 160.0] {
            assert_eq!(ui.hit_at(x, 20.0), None);
        }
    }
}
