//! 以管理中心的顏色、字型與按鈕畫出對話框。座標為 DIP，面板的左上角在 ([`MARGIN`], [`MARGIN`])。

#![allow(unsafe_code)]

use deskkit_common::launcher::TargetKind;
use deskkit_common::{ColorRgba, ThemeMode, ui_copy};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_PROPERTIES1, D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_ROUNDED_RECT, ID2D1DeviceContext,
};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::Vector2;

use super::super::colors::{HighContrastPalette, ManagerColors};
use super::super::gallery_paint::search_fill;
use super::super::inline_field::INLINE_TEXT_INSET_X;
use super::super::{
    ButtonKind, SHEET_RADIUS_DIP, SHEET_SHADOW_ALPHA_DARK, SHEET_SHADOW_ALPHA_LIGHT,
    SHEET_SHADOW_OFFSET_Y, SHEET_SHADOW_SIGMA, draw_gaussian_shadow, draw_mac_button, draw_ui_text,
    focus_ring, measure_ui_text, scale_alpha, solid, stroke_inset_rounded,
};
use super::model::{Control, Layout, Message, Model};
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::focus::FocusRect;
use crate::icons_actions::{IconPen, draw_action_icon};
use crate::{RenderError, TileImage};

/// 面板四周留給投影的透明邊（DIP）。
pub(super) const MARGIN: f32 = 36.0;
const FIELD_RADIUS: f32 = 7.0;
const ICON_RADIUS: f32 = 7.0;

/// 面板的配色。
pub(super) fn colors_for(theme: ThemeMode, palette: &HighContrastPalette) -> ManagerColors {
    ManagerColors::resolve(theme, false, palette)
}

/// 以實際字型量測按鈕後排出版面。
pub(super) fn layout_for(dwrite: &IDWriteFactory, model: &Model) -> Layout {
    let widths = Control::BUTTONS.map(|c| measure_ui_text(dwrite, model.label(c), 13.0, 400));
    Layout::new(model.is_launcher(), widths)
}

const fn on_sheet(r: FocusRect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left + MARGIN,
        top: r.top + MARGIN,
        right: r.right + MARGIN,
        bottom: r.bottom + MARGIN,
    }
}

const fn rounded(rect: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    }
}

/// 畫出整個對話框。
///
/// # Safety
/// 呼叫端必須位於 `ctx` 有效的 `BeginDraw`/`EndDraw` 區間內。
pub(super) unsafe fn paint(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    model: &Model,
    layout: &Layout,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let dwrite = &gpu.dwrite_factory;
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        ctx.Clear(None);
        paint_panel(ctx, layout, colors)?;
        draw_ui_text(
            ctx,
            dwrite,
            &model.request.title,
            15.0,
            600,
            on_sheet(layout.title),
            colors.text_primary,
            0,
        )?;
        paint_field(
            ctx,
            dwrite,
            layout.field,
            (&model.text, &model.request.placeholder),
            model.focus == Control::Field,
            colors,
        )?;
        let message_color = if matches!(model.message, Message::Error(_)) {
            colors.danger_text
        } else {
            colors.text_secondary
        };
        draw_ui_text(
            ctx,
            dwrite,
            model.message.text(),
            12.0,
            400,
            on_sheet(layout.message),
            message_color,
            0,
        )?;
        if let Some((icon, name)) = layout.name {
            paint_icon(ctx, gpu, icon, model, colors)?;
            paint_field(
                ctx,
                dwrite,
                name,
                (&model.name, ui_copy::LAUNCHER_NAME_PLACEHOLDER),
                model.focus == Control::Name,
                colors,
            )?;
        }
        for (control, rect) in &layout.buttons {
            paint_button(ctx, dwrite, model, *control, on_sheet(*rect), colors)?;
        }
    }
    Ok(())
}

/// 投影、底色與邊線（與管理中心的面板相同；高對比沒有投影，改為 2 的實線邊）。
unsafe fn paint_panel(
    ctx: &ID2D1DeviceContext,
    layout: &Layout,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let light = colors.sheet_bg.r > 0.5;
    let rect = on_sheet(FocusRect::new(0.0, 0.0, layout.width, layout.height));
    let panel = rounded(rect, SHEET_RADIUS_DIP);
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if !colors.high_contrast {
            let alpha = if light {
                SHEET_SHADOW_ALPHA_LIGHT
            } else {
                SHEET_SHADOW_ALPHA_DARK
            };
            let _ = draw_gaussian_shadow(
                ctx,
                &panel,
                SHEET_SHADOW_SIGMA,
                alpha,
                SHEET_SHADOW_OFFSET_Y,
            );
        }
        ctx.FillRoundedRectangle(&raw const panel, &solid(ctx, colors.sheet_bg)?);
        let (edge, width) = if colors.high_contrast {
            (colors.card_border, 2.0)
        } else if light {
            (ColorRgba::new(0.0, 0.0, 0.0, 0.08), 1.0)
        } else {
            (ColorRgba::new(1.0, 1.0, 1.0, 0.10), 1.0)
        };
        stroke_inset_rounded(ctx, rect, SHEET_RADIUS_DIP, edge, width)
    }
}

/// 欄位的框、底色與文字。原生 `EDIT` 顯示後會蓋住文字的部分。
unsafe fn paint_field(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    rect: FocusRect,
    (text, placeholder): (&str, &str),
    focused: bool,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let rect = on_sheet(rect);
    let (border, width) = if focused {
        (
            colors.accent_ui,
            if colors.high_contrast { 2.0 } else { 1.5 },
        )
    } else {
        (colors.control_border, 1.0)
    };
    let (shown, color) = if text.is_empty() {
        (placeholder, colors.text_muted)
    } else {
        (text, colors.text_primary)
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let shape = rounded(rect, FIELD_RADIUS);
        ctx.FillRoundedRectangle(&raw const shape, &solid(ctx, search_fill(colors))?);
        stroke_inset_rounded(ctx, rect, FIELD_RADIUS, border, width)?;
        draw_ui_text(
            ctx,
            dwrite,
            shown,
            13.0,
            400,
            D2D_RECT_F {
                left: rect.left + INLINE_TEXT_INSET_X,
                right: rect.right - INLINE_TEXT_INSET_X,
                ..rect
            },
            color,
            0,
        )
    }
}

unsafe fn paint_button(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    model: &Model,
    control: Control,
    rect: D2D_RECT_F,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let kind = match control {
        Control::Confirm if model.can_confirm() => ButtonKind::Primary,
        Control::Confirm => ButtonKind::Disabled,
        _ => ButtonKind::Normal,
    };
    let radius = (rect.bottom - rect.top) * 0.5;
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_mac_button(
            ctx,
            dwrite,
            rect,
            model.label(control),
            kind,
            model.hover == Some(control),
            colors,
        )?;
        if model.pressed == Some(control) && model.hover == model.pressed {
            let tint = if colors.high_contrast { 0.0 } else { 0.12 };
            let shape = rounded(rect, radius);
            ctx.FillRoundedRectangle(
                &raw const shape,
                &solid(ctx, ColorRgba::new(0.0, 0.0, 0.0, tint))?,
            );
        }
        if model.ring && model.focus == control {
            // 1 的間隙外再畫 3 寬
            let outset = 1.0 + 1.5;
            let ring = rounded(
                D2D_RECT_F {
                    left: rect.left - outset,
                    top: rect.top - outset,
                    right: rect.right + outset,
                    bottom: rect.bottom + outset,
                },
                radius + outset,
            );
            let color = if colors.high_contrast {
                colors.text_primary
            } else {
                scale_alpha(colors.accent_ui, focus_ring::RING_ALPHA)
            };
            ctx.DrawRoundedRectangle(&raw const ring, &solid(ctx, color)?, 3.0, None);
        }
    }
    Ok(())
}

/// 圖示預覽：系統圖示；還沒有時依種類畫通用圖示；還讀不懂時是空框。
unsafe fn paint_icon(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    rect: FocusRect,
    model: &Model,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let d2d = on_sheet(rect);
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if let Some(image) = &model.icon {
            return draw_image(ctx, image, d2d);
        }
        let failed = matches!(model.message, Message::Error(_));
        let kind = model.kind.filter(|_| !failed);
        let online = matches!(kind, Some(TargetKind::Web | TargetKind::Mail));
        let (fill, ink) = if online {
            (colors.accent, colors.accent_text)
        } else {
            (colors.control_bg, colors.text_primary)
        };
        let shape = rounded(d2d, ICON_RADIUS);
        ctx.FillRoundedRectangle(&raw const shape, &solid(ctx, fill)?);
        if colors.high_contrast {
            stroke_inset_rounded(ctx, d2d, ICON_RADIUS, colors.control_border, 1.0)?;
        }
        let Some(kind) = kind else {
            return Ok(());
        };
        let brush = solid(ctx, ink)?;
        let pen = IconPen {
            ctx,
            gpu,
            stroke: None,
            brush: &brush,
            cx: f32::midpoint(d2d.left, d2d.right),
            cy: f32::midpoint(d2d.top, d2d.bottom),
            r: 7.0,
            sw: 1.4,
        };
        match kind {
            TargetKind::Web => {
                pen.arc(0.95, 0.0, 359.9)?;
                let meridian = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: pen.cx,
                        Y: pen.cy,
                    },
                    radiusX: pen.r * 0.42,
                    radiusY: pen.r * 0.95,
                };
                ctx.DrawEllipse(&raw const meridian, &brush, pen.sw, None);
                pen.line(-0.95, 0.0, 0.95, 0.0);
            }
            TargetKind::Mail => {
                draw_action_icon(&pen, "envelope")?;
            }
            TargetKind::Folder => {
                draw_action_icon(&pen, "folder")?;
            }
            TargetKind::App => {
                draw_action_icon(&pen, "app_grid")?;
            }
            TargetKind::Document => {
                // 右上角折起的一頁
                for (x1, y1, x2, y2) in [
                    (0.15, -0.95, -0.70, -0.95),
                    (-0.70, -0.95, -0.70, 0.95),
                    (-0.70, 0.95, 0.70, 0.95),
                    (0.70, 0.95, 0.70, -0.40),
                    (0.70, -0.40, 0.15, -0.95),
                    (0.15, -0.95, 0.15, -0.40),
                    (0.15, -0.40, 0.70, -0.40),
                ] {
                    pen.line(x1, y1, x2, y2);
                }
            }
        }
    }
    Ok(())
}

unsafe fn draw_image(
    ctx: &ID2D1DeviceContext,
    image: &TileImage,
    dest: D2D_RECT_F,
) -> Result<(), RenderError> {
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    // SAFETY: 呼叫端保證位於有效繪製階段；`TileImage::new` 保證像素長度為 `寬 × 高 × 4`，
    // Direct2D 只在呼叫期間讀取來源緩衝區。
    unsafe {
        let bitmap = ctx
            .CreateBitmap(
                D2D_SIZE_U {
                    width: image.width,
                    height: image.height,
                },
                Some(image.bgra.as_ptr().cast()),
                image.width.saturating_mul(4),
                &raw const props,
            )
            .map_err(|e| classify_dx_error("CreateBitmap(sheet icon)", &e))?;
        ctx.DrawBitmap(
            &bitmap,
            Some(&raw const dest),
            1.0,
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            None,
            None,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
