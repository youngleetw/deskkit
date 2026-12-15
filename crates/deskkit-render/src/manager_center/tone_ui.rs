//! Apple 風格「小工具色調自訂」控制項（精選色盤、色相光譜滑桿、著色強度滑桿、玻璃不透明度滑桿與即時預覽）。
//!
//! 同時支援「外觀與螢幕」全域色調與單一小工具設定頁的色調覆寫；支援滑鼠拖曳、鍵盤微調與無障礙聚焦。

#![allow(unsafe_code)]

use deskkit_common::{ColorRgba, TINT_SWATCHES, ThemeMode, WidgetToneConfig, hsl_to_rgba};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    ID2D1DeviceContext, ID2D1RenderTarget,
};
use windows_numerics::Vector2;

pub use super::tone_model::{
    PREVIEW_ROW_H, SLIDER_ROW_H, SWATCH_DIAMETER, SWATCH_PITCH, SWATCH_ROW_H, ToneSliderKind,
    ToneTarget, apply_slider_ratio, step_slider, tone_summary_text, widget_tone_card_height,
};
use super::{
    ButtonKind, CARD_PAD, CONTROL_H, HitId, HitZone, ManagerUiState, PageCtx, ROW_H, ROW_H_CAPTION,
    draw_ui_text, solid, stroke_inset_rounded, to_d2d,
};
use crate::RenderError;
use crate::theme::ThemePalette;

/// 滑桿軌道寬度（DIP）與右側等寬讀數寬度（DIP）。
const SLIDER_TRACK_W: f32 = 216.0;
const SLIDER_VALUE_W: f32 = 42.0;
const SLIDER_VALUE_GAP: f32 = 10.0;
const SLIDER_THUMB_R: f32 = 7.5;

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

        let card_h = SWATCH_ROW_H + SLIDER_ROW_H * 3.0 + PREVIEW_ROW_H;
        page.card(y, card_h)?;

        let tone = ui.widget_tone;
        let mut cy = y;
        paint_swatch_row(page, ui, ToneTarget::Global, tone, cy)?;
        cy += SWATCH_ROW_H;
        page.divider(cy)?;

        paint_slider_row(page, ui, ToneTarget::Global, ToneSliderKind::Hue, tone, cy)?;
        cy += SLIDER_ROW_H;
        page.divider(cy)?;

        paint_slider_row(
            page,
            ui,
            ToneTarget::Global,
            ToneSliderKind::Strength,
            tone,
            cy,
        )?;
        cy += SLIDER_ROW_H;
        page.divider(cy)?;

        paint_slider_row(
            page,
            ui,
            ToneTarget::Global,
            ToneSliderKind::Opacity,
            tone,
            cy,
        )?;
        cy += SLIDER_ROW_H;
        page.divider(cy)?;

        paint_live_preview_row(page, ui, tone, cy)?;
        Ok(y + card_h)
    }
}

/// 繪製單一小工具設定頁的「卡片色調」群組（支援「跟隨全域」與「自訂」獨立覆寫）。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn paint_widget_tone_group(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    y: f32,
) -> Result<f32, RenderError> {
    let Some(entry) = ui.widgets.get(w_idx).cloned() else {
        return Ok(y);
    };
    let custom = entry.tone_override.is_some();
    let effective_tone = entry.tone_override.unwrap_or(ui.widget_tone);

    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段。
    unsafe {
        let y = page.group_header("卡片色調", y)?;
        if ui.system_high_contrast {
            page.card(y, ROW_H_CAPTION)?;
            page.row_label(
                y,
                ROW_H_CAPTION,
                page.x1 - CARD_PAD,
                "個別色調覆寫",
                "由系統高對比控制",
                page.colors.text_secondary,
            )?;
            return Ok(y + ROW_H_CAPTION);
        }

        let card_h = widget_tone_card_height(custom, false);
        page.card(y, card_h)?;

        let mode_labels = ["跟隨全域", "自訂"];
        let mode_anim = ui.spring_value(
            &format!("w_tone_mode:{w_idx}"),
            if custom { 1.0 } else { 0.0 },
        );
        let zones = page.choice_row(y, "色調來源", &mode_labels, mode_anim, 0.0)?;
        for (i, rect) in zones.into_iter().enumerate() {
            ui.hits.push(HitZone {
                id: HitId::WidgetToneMode(w_idx, i),
                rect,
            });
        }

        if !custom {
            return Ok(y + card_h);
        }

        let target = ToneTarget::Widget(w_idx);
        let mut cy = y + ROW_H;
        page.divider(cy)?;
        paint_swatch_row(page, ui, target, effective_tone, cy)?;
        cy += SWATCH_ROW_H;
        page.divider(cy)?;
        paint_slider_row(page, ui, target, ToneSliderKind::Hue, effective_tone, cy)?;
        cy += SLIDER_ROW_H;
        page.divider(cy)?;
        paint_slider_row(
            page,
            ui,
            target,
            ToneSliderKind::Strength,
            effective_tone,
            cy,
        )?;
        cy += SLIDER_ROW_H;
        page.divider(cy)?;
        paint_slider_row(
            page,
            ui,
            target,
            ToneSliderKind::Opacity,
            effective_tone,
            cy,
        )?;
        cy += SLIDER_ROW_H;
        page.divider(cy)?;
        paint_widget_tone_reset_row(page, ui, target, effective_tone, cy)?;
        Ok(y + card_h)
    }
}

/// 繪製單一小工具色調覆寫卡片底部的摘要與「還原預設」列。
unsafe fn paint_widget_tone_reset_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    target: ToneTarget,
    tone: WidgetToneConfig,
    y: f32,
) -> Result<(), RenderError> {
    let is_neutral = tone.is_neutral();
    let reset_id = HitId::ToneReset(target);
    // SAFETY: 呼叫端確保位於有效 Direct2D 繪製階段。
    unsafe {
        let btn_rect = if is_neutral {
            let btn = page.button_right(
                page.x1 - CARD_PAD,
                y + (ROW_H - CONTROL_H) * 0.5,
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
                y + (ROW_H - CONTROL_H) * 0.5,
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
        let summary = tone_summary_text(tone);
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &summary,
            12.0,
            400,
            D2D_RECT_F {
                left: page.x0 + CARD_PAD,
                top: y,
                right: (btn_rect.left - 12.0).max(page.x0 + CARD_PAD + 20.0),
                bottom: y + ROW_H,
            },
            page.colors.text_secondary,
            0,
        )
    }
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
                right: first_cx - radius - 14.0,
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

            ui.hits.push(HitZone {
                id: hit_id,
                rect: D2D_RECT_F {
                    left: cx - 11.5,
                    top: cy - 12.0,
                    right: cx + 11.5,
                    bottom: cy + 12.0,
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

/// 繪製 Apple 圓形滑桿拇指（柔影、純白圓鈕、微邊框與色相核點）。
#[allow(clippy::too_many_arguments)]
unsafe fn draw_slider_thumb(
    ctx: &ID2D1DeviceContext,
    thumb_x: f32,
    cy: f32,
    kind: ToneSliderKind,
    tone: WidgetToneConfig,
    is_hovered: bool,
    is_dragging: bool,
    dark_ui: bool,
) -> Result<(), RenderError> {
    let thumb_r = if is_dragging {
        SLIDER_THUMB_R + 0.8
    } else if is_hovered {
        SLIDER_THUMB_R + 0.4
    } else {
        SLIDER_THUMB_R
    };
    let shadow_col = if dark_ui {
        ColorRgba::new(0.0, 0.0, 0.0, 0.44)
    } else {
        ColorRgba::new(0.0, 0.0, 0.0, 0.20)
    };
    let rim_col = if dark_ui {
        ColorRgba::new(0.0, 0.0, 0.0, 0.25)
    } else {
        ColorRgba::new(0.0, 0.0, 0.0, 0.15)
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let thumb_shadow = D2D1_ELLIPSE {
            point: Vector2 {
                X: thumb_x,
                Y: cy + 1.1,
            },
            radiusX: thumb_r + 0.4,
            radiusY: thumb_r + 0.4,
        };
        ctx.FillEllipse(&raw const thumb_shadow, &solid(ctx, shadow_col)?);

        let thumb = D2D1_ELLIPSE {
            point: Vector2 { X: thumb_x, Y: cy },
            radiusX: thumb_r,
            radiusY: thumb_r,
        };
        ctx.FillEllipse(
            &raw const thumb,
            &solid(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.99))?,
        );
        ctx.DrawEllipse(&raw const thumb, &solid(ctx, rim_col)?, 0.8, None);

        if matches!(kind, ToneSliderKind::Hue) {
            let s = tone.sanitized();
            let hue_dot_col = if !s.enabled || s.strength_pct == 0 {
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
    let track_h = if matches!(kind, ToneSliderKind::Hue) {
        6.0
    } else {
        5.0
    };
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
            left: track_left - 10.0,
            top: y + 4.0,
            right: track_right + 10.0,
            bottom: y + SLIDER_ROW_H - 4.0,
        },
    });
    ui.slider_tracks.insert((target, kind), track_rect);

    let ratio = kind.normalized(tone);
    let thumb_x = track_left + (track_right - track_left) * ratio;
    let dark_ui = colors.window_bg.r < 0.5;
    let active_col = if tone.is_frost_white() {
        if dark_ui {
            ColorRgba::new(0.86, 0.90, 0.96, 1.0)
        } else {
            // 淺色模式下避免白字白軌隱形：改用清透冷銀藍 Slate，維持 Apple 質感與高辨識度
            ColorRgba::new(0.36, 0.46, 0.60, 1.0)
        }
    } else if tone.enabled {
        tone.representative_color()
    } else {
        colors.accent
    };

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
                right: track_left - 14.0,
                bottom: y + SLIDER_ROW_H,
            },
            colors.text_primary,
            0,
        )?;

        match kind {
            ToneSliderKind::Hue => draw_hue_spectrum_track(
                ctx,
                track_rect,
                track_r,
                dark_ui,
                tone.enabled
                    && tone.strength_pct > 0
                    && !tone.is_frost_white()
                    && !tone.is_graphite(),
            )?,
            ToneSliderKind::Strength => {
                let rr = D2D1_ROUNDED_RECT {
                    rect: track_rect,
                    radiusX: track_r,
                    radiusY: track_r,
                };
                ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, colors.seg_track)?);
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
                    ctx.FillRoundedRectangle(&raw const fill_rr, &solid(ctx, active_col)?);
                }
            }
            ToneSliderKind::Opacity => {
                draw_opacity_track(
                    ctx,
                    track_rect,
                    track_r,
                    thumb_x,
                    active_col,
                    colors.seg_track,
                    ratio,
                )?;
            }
        }

        draw_slider_thumb(
            ctx,
            thumb_x,
            cy,
            kind,
            tone,
            is_hovered,
            is_dragging,
            dark_ui,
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
            colors.text_secondary,
            2,
        )?;
    }
    Ok(())
}

/// 繪製 0°–360° 連續平滑色相光譜軌道（未啟用自訂著色時柔化為半飽和提示）。
unsafe fn draw_hue_spectrum_track(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    radius: f32,
    dark_ui: bool,
    active: bool,
) -> Result<(), RenderError> {
    let alpha = if active { 1.0 } else { 0.52 };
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

/// 繪製迷你桌布背景與其上的色調小工具卡片縮影。
#[allow(clippy::too_many_lines)]
unsafe fn draw_mini_preview_card(
    page: &PageCtx<'_>,
    theme: ThemeMode,
    tone: WidgetToneConfig,
    preview_rect: D2D_RECT_F,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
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
    let wp_rr = D2D1_ROUNDED_RECT {
        rect: preview_rect,
        radiusX: 10.0,
        radiusY: 10.0,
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
                    X: preview_rect.left,
                    Y: preview_rect.top,
                },
                endPoint: Vector2 {
                    X: preview_rect.right,
                    Y: preview_rect.bottom,
                },
            };
            if let Ok(grad) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                ctx.FillRoundedRectangle(&raw const wp_rr, &grad);
            }
        }
        stroke_inset_rounded(ctx, preview_rect, 10.0, page.colors.card_border, 1.0)?;

        let preview_back_luma = Some(if page.colors.window_bg.r < 0.5 {
            0.24
        } else {
            0.62
        });
        let card_pal = ThemePalette::for_mode(theme).apply_widget_tone_with_backdrop(
            theme,
            tone,
            preview_back_luma,
        );
        let mini = D2D_RECT_F {
            left: preview_rect.left + 8.0,
            top: preview_rect.top + 6.0,
            right: preview_rect.right - 8.0,
            bottom: preview_rect.bottom - 6.0,
        };
        let mini_rr = D2D1_ROUNDED_RECT {
            rect: mini,
            radiusX: 8.5,
            radiusY: 8.5,
        };
        ctx.FillRoundedRectangle(&raw const mini_rr, &solid(ctx, card_pal.surface_bg)?);
        if card_pal.surface_top_sheen.a > 0.01 {
            let sheen_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: mini.left + 1.0,
                    top: mini.top + 1.0,
                    right: mini.right - 1.0,
                    bottom: mini.top + (mini.bottom - mini.top) * 0.44,
                },
                radiusX: 7.5,
                radiusY: 7.5,
            };
            ctx.FillRoundedRectangle(
                &raw const sheen_rr,
                &solid(ctx, card_pal.surface_top_sheen)?,
            );
        }
        stroke_inset_rounded(ctx, mini, 8.5, card_pal.surface_border, 1.0)?;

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

        draw_ui_text(
            ctx,
            page.dwrite(),
            "72%",
            10.5,
            600,
            D2D_RECT_F {
                left: mini.left + 30.0,
                top: mini.top + 3.0,
                right: mini.right - 8.0,
                bottom: mini.top + 18.0,
            },
            card_pal.text_primary,
            0,
        )?;
        let bar_y = mini.bottom - 9.0;
        let bar_track = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: mini.left + 30.0,
                top: bar_y,
                right: mini.right - 10.0,
                bottom: bar_y + 3.5,
            },
            radiusX: 1.75,
            radiusY: 1.75,
        };
        ctx.FillRoundedRectangle(&raw const bar_track, &solid(ctx, card_pal.gauge_track)?);
        let bar_fill = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: mini.left + 30.0,
                top: bar_y,
                right: mini.left + 30.0 + (mini.right - 10.0 - (mini.left + 30.0)) * 0.72,
                bottom: bar_y + 3.5,
            },
            radiusX: 1.75,
            radiusY: 1.75,
        };
        ctx.FillRoundedRectangle(&raw const bar_fill, &solid(ctx, card_pal.accent)?);
    }
    Ok(())
}

/// 繪製底部即時毛玻璃質感預覽列（迷你桌布背景 + 實際套用 `ThemePalette::apply_widget_tone` 的卡片 + 還原預設按鈕）。
unsafe fn paint_live_preview_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    tone: WidgetToneConfig,
    y: f32,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    let preview_rect = D2D_RECT_F {
        left: page.x0 + CARD_PAD,
        top: y + 9.0,
        right: page.x0 + CARD_PAD + 132.0,
        bottom: y + PREVIEW_ROW_H - 9.0,
    };

    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_mini_preview_card(page, ui.theme, tone, preview_rect)?;

        let is_neutral = tone.is_neutral();
        let reset_id = HitId::ToneReset(ToneTarget::Global);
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

        let summary = tone_summary_text(tone);
        let text_left = preview_rect.right + 14.0;
        let text_right = (btn_rect.left - 12.0).max(text_left + 20.0);
        draw_ui_text(
            ctx,
            page.dwrite(),
            "即時質感預覽",
            12.5,
            600,
            D2D_RECT_F {
                left: text_left,
                top: y + 12.0,
                right: text_right,
                bottom: y + 30.0,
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
                top: y + 30.0,
                right: text_right,
                bottom: y + 48.0,
            },
            colors.text_secondary,
            0,
        )?;
    }
    Ok(())
}
