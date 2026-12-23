//! 透明玻璃上的可讀性處理：文字與圖形外圍的光暈，以及有色文字（漲跌、降雨機率）底下的小襯底。
//!
//! 只在桌布讓內容讀不清楚時才畫，而且逐列決定深度；卡片其他地方保持透明，所以不用整片底色。
//! 光暈的做法是把內容先畫進與卡片同大小的暫存位圖，經高斯模糊後放大不透明度，再畫在內容之下。

#![allow(unsafe_code)]

use deskkit_common::{ColorRgba, SemanticColor};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COMPOSITE_MODE_SOURCE_OVER,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1ColorMatrix, CLSID_D2D1GaussianBlur, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_COLORMATRIX_PROP_CLAMP_OUTPUT,
    D2D1_COLORMATRIX_PROP_COLOR_MATRIX, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_PROPERTY_TYPE_UNKNOWN, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    ID2D1DeviceContext,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use super::{
    CardLook, DirectWriteMeasurer, PaintResourceCache, RenderPacket, draw_primitive, make_brush,
    split_inline_icon,
};
use crate::RenderError;
use crate::backdrop::BackdropRange;
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::layout::{DrawPrimitive, PrimitiveKind, TextMeasurer};
use crate::theme::ThemePalette;
use crate::wallpaper::WallpaperBlurCache;

/// 模糊半徑（DIP）。
const SIGMA: f32 = 2.4;
/// 模糊後的不透明度倍率：細筆畫模糊後很淡，放大後文字附近才會達到整片的深度。
const GAIN: f32 = 10.0;
/// 光暈深度分級：同一級的內容一起模糊，一張卡片通常只有一兩級。
const LEVEL: f32 = 0.15;
/// 有色文字襯底比文字多出的邊（左右、上下）與圓角。
const CHIP_PAD: (f32, f32) = (4.0, 1.0);
const CHIP_RADIUS: f32 = 5.0;

/// 單一原語的可讀性處理。
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Local {
    /// 光暈深度（`0` 為不需要）
    halo: f32,
    /// 有色文字的襯底位置
    chip: Option<D2D_RECT_F>,
    /// 襯底或光暈的顏色與不透明度
    scrim: Option<ColorRgba>,
    text_override: Option<ColorRgba>,
}

impl Local {
    /// 畫這個原語時使用的配色。
    pub(super) const fn palette(&self, base: &ThemePalette) -> ThemePalette {
        ThemePalette {
            text_override: self.text_override,
            ..*base
        }
    }
}

/// 這個原語裡要保證可讀的東西。
struct Needs {
    /// 沒有顏色意義的文字中最淡的一級
    text: Option<ColorRgba>,
    /// 圖形的顏色
    graphics: [Option<ColorRgba>; 2],
}

/// 只有圖示、沒有字。
fn is_icon_only(content: &str) -> bool {
    let (icon, text) = split_inline_icon(content);
    icon.is_some() && text.trim().is_empty()
}

fn needs(primitive: &DrawPrimitive, palette: &ThemePalette) -> Needs {
    let kind = &primitive.kind;
    // 標誌與圖示要看得見；專輯封面這類大圖自己就是底
    let is_small = primitive.width.max(primitive.height) <= 40.0;
    let of = |c: SemanticColor| Some(palette.resolve_semantic(c));
    let (secondary, primary) = (Some(palette.text_secondary), Some(palette.text_primary));
    let none = Needs {
        text: None,
        graphics: [None; 2],
    };
    match kind {
        PrimitiveKind::Text { content, color, .. } => {
            if content == "[bar]" || content.starts_with("[today]") || is_icon_only(content) {
                Needs {
                    graphics: [of(*color), None],
                    ..none
                }
            } else {
                Needs {
                    text: Some(palette.resolve_text_semantic(*color)),
                    ..none
                }
            }
        }
        PrimitiveKind::RingGauge {
            label,
            value_text,
            color,
            ..
        }
        | PrimitiveKind::ArcGauge {
            label,
            value_text,
            color,
            ..
        }
        | PrimitiveKind::ProgressBar {
            label,
            value_text,
            color,
            ..
        } => Needs {
            text: secondary.filter(|_| !label.is_empty() || !value_text.is_empty()),
            graphics: [of(*color), None],
        },
        PrimitiveKind::RangeBar {
            start_color,
            end_color,
            ..
        } => Needs {
            graphics: [of(*start_color), of(*end_color)],
            ..none
        },
        PrimitiveKind::Sparkline { color, .. } | PrimitiveKind::Slider { color, .. } => Needs {
            graphics: [of(*color), None],
            ..none
        },
        PrimitiveKind::AnalogClock { .. } | PrimitiveKind::Button { .. } => Needs {
            text: primary,
            ..none
        },
        PrimitiveKind::Image { .. } if is_small => Needs {
            graphics: [primary, None],
            ..none
        },
        PrimitiveKind::Divider { .. } | PrimitiveKind::Image { .. } => none,
    }
}

/// 有意義的文字顏色（不是主、次、第三層文字）。
fn is_coloured(kind: &PrimitiveKind) -> bool {
    matches!(
        kind,
        PrimitiveKind::Text { color, content, .. }
            if !is_icon_only(content) && !matches!(
                color,
                SemanticColor::Primary | SemanticColor::Secondary | SemanticColor::Tertiary
            )
    )
}

/// 逐一決定每個原語要不要光暈或襯底；不通透的卡片傳回空清單。
pub(super) fn plan(
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    packet: &RenderPacket,
    primitives: &[DrawPrimitive],
    look: &CardLook,
    wallpaper: Option<&WallpaperBlurCache>,
) -> Vec<Local> {
    let Some(glass) = look.glass else {
        return Vec::new();
    };
    let range = |p: &DrawPrimitive| {
        let Some((wp, src)) = wallpaper.zip(look.src_rect) else {
            return BackdropRange::UNKNOWN;
        };
        let sx = (src.right - src.left) / packet.width_dip.max(1.0);
        let sy = (src.bottom - src.top) / packet.height_dip.max(1.0);
        wp.range_behind(&D2D_RECT_F {
            left: src.left + p.x * sx,
            top: src.top + p.y * sy,
            right: src.left + (p.x + p.width) * sx,
            bottom: src.top + (p.y + p.height) * sy,
        })
    };
    // 同一張卡片的有色文字用同一種深度的襯底，不會有的有、有的沒有
    let chip = primitives
        .iter()
        .filter(|p| is_coloured(&p.kind))
        .filter_map(|p| Some((needs(p, &look.palette).text?, range(p))))
        .map(|(color, behind)| glass.text_scrim(color, behind))
        .fold(0.0_f32, f32::max);
    let measurer = DirectWriteMeasurer {
        dwrite: &gpu.dwrite_factory,
        formats: &resources.formats,
        fonts: &resources.fonts,
        audit_family: None,
    };
    primitives
        .iter()
        .map(|p| {
            let behind = range(p);
            let needs = needs(p, &look.palette);
            if let (true, Some(color)) = (is_coloured(&p.kind), needs.text) {
                return Local {
                    halo: 0.0,
                    chip: (chip > 0.01).then(|| chip_rect(p, &measurer)).flatten(),
                    scrim: Some(glass.scrim_color(chip)),
                    text_override: Some(glass.text_color(color, behind, chip)),
                };
            }
            let text = needs.text.map(|c| glass.text_scrim(c, behind));
            let graphics = needs.graphics.into_iter().flatten();
            let halo = graphics
                .map(|c| glass.graphic_scrim(c, behind))
                .chain(text)
                .fold(0.0_f32, f32::max);
            let halo = ((halo / LEVEL).ceil() * LEVEL).min(0.9);
            Local {
                halo,
                scrim: Some(glass.scrim_color(halo)),
                ..Local::default()
            }
        })
        .collect()
}

/// 有色文字實際著墨的範圍再加上留邊。
fn chip_rect(p: &DrawPrimitive, measurer: &DirectWriteMeasurer<'_>) -> Option<D2D_RECT_F> {
    let PrimitiveKind::Text {
        content,
        size,
        weight,
        tabular_nums,
        ..
    } = &p.kind
    else {
        return None;
    };
    if content.trim().is_empty() {
        return None;
    }
    let (width, height) = measurer.measure_text(content, *size, *weight, *tabular_nums, None);
    let (width, height) = (width.min(p.width), height.min(p.height));
    let centered = content.starts_with("[center]") || content.starts_with("[dot]");
    let left = if centered {
        p.x + (p.width - width) * 0.5
    } else {
        p.x
    };
    let top = p.y + (p.height - height) * 0.5;
    Some(D2D_RECT_F {
        left: left - CHIP_PAD.0,
        top: top - CHIP_PAD.1,
        right: left + width + CHIP_PAD.0,
        bottom: top + height + CHIP_PAD.1,
    })
}

/// 畫出所有光暈與襯底（在內容之下）。
///
/// # Safety
/// `ctx` 必須位於有效的 `BeginDraw`/`EndDraw` 區間，且與 `gpu` 屬於同一個裝置。
pub(super) unsafe fn draw(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    packet: &RenderPacket,
    primitives: &[DrawPrimitive],
    palette: &ThemePalette,
    locals: &[Local],
) -> Result<(), RenderError> {
    let mut drawn: Vec<f32> = Vec::new();
    for local in locals.iter().filter(|l| l.halo > 0.01) {
        if drawn.iter().any(|h| (h - local.halo).abs() < 0.01) {
            continue;
        }
        drawn.push(local.halo);
        let mut content = |scratch: &ID2D1DeviceContext, resources: &mut PaintResourceCache| {
            for (p, _) in primitives
                .iter()
                .zip(locals)
                .filter(|(_, l)| (l.halo - local.halo).abs() < 0.01)
            {
                // SAFETY: `scratch` 位於 `draw_level` 的 `BeginDraw`/`EndDraw` 區間內。
                unsafe {
                    draw_primitive(
                        scratch,
                        gpu,
                        resources,
                        p,
                        palette,
                        &packet.button_states,
                        packet.tile_images.as_deref(),
                    )?;
                }
            }
            Ok(())
        };
        if let Some(color) = local.scrim {
            // SAFETY: 由呼叫端確保 `ctx` 有效。
            unsafe {
                draw_level(
                    ctx,
                    gpu,
                    resources,
                    (packet.width_dip, packet.height_dip),
                    packet.dpi_scale.max(0.5),
                    color,
                    &mut content,
                )?;
            }
        }
    }
    for local in locals {
        if let (Some(rect), Some(color)) = (local.chip, local.scrim) {
            let shape = D2D1_ROUNDED_RECT {
                rect,
                radiusX: CHIP_RADIUS,
                radiusY: CHIP_RADIUS,
            };
            // SAFETY: 由呼叫端確保 `ctx` 有效；`shape` 在呼叫期間存活。
            unsafe {
                let brush = make_brush(ctx, color)?;
                ctx.FillRoundedRectangle(&raw const shape, &brush);
            }
        }
    }
    Ok(())
}

/// 把 `content` 畫出的外形變成一層光暈，畫在 `ctx` 目前的位置。
///
/// # Safety
/// `ctx` 必須位於有效的 `BeginDraw`/`EndDraw` 區間，且與 `gpu` 屬於同一個裝置。
#[allow(clippy::type_complexity, clippy::too_many_lines)]
unsafe fn draw_level(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    (width, height): (f32, f32),
    scale: f32,
    color: ColorRgba,
    content: &mut dyn FnMut(
        &ID2D1DeviceContext,
        &mut PaintResourceCache,
    ) -> Result<(), RenderError>,
) -> Result<(), RenderError> {
    let dpi = scale * 96.0;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let px = |dip: f32| (dip * scale).ceil().clamp(1.0, 8192.0) as u32;
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: dpi,
        dpiY: dpi,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        ..Default::default()
    };
    // SAFETY: 暫存內容與位圖由同一個裝置建立並只在此使用；`BeginDraw`/`EndDraw` 成對；
    // 效果的輸入在畫完之前都有效。
    unsafe {
        let scratch = gpu
            .d2d_device
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
            .map_err(|e| classify_dx_error("CreateDeviceContext(halo)", &e))?;
        scratch.SetDpi(dpi, dpi);
        let shape = scratch
            .CreateBitmap(
                D2D_SIZE_U {
                    width: px(width),
                    height: px(height),
                },
                None,
                0,
                &raw const props,
            )
            .map_err(|e| classify_dx_error("CreateBitmap(halo)", &e))?;
        scratch.SetTarget(&shape);
        scratch.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        scratch.BeginDraw();
        scratch.Clear(None);
        let drawn = content(&scratch, resources);
        let ended = scratch
            .EndDraw(None, None)
            .map_err(|e| classify_dx_error("EndDraw(halo)", &e));
        drawn?;
        ended?;

        let effect = |id| {
            ctx.CreateEffect(id)
                .map_err(|e| classify_dx_error("CreateEffect(halo)", &e))
        };
        let set =
            |target: &windows::Win32::Graphics::Direct2D::ID2D1Effect, prop: i32, v: &[u8]| {
                target
                    .SetValue(
                        u32::try_from(prop).unwrap_or(0),
                        D2D1_PROPERTY_TYPE_UNKNOWN,
                        v,
                    )
                    .map_err(|e| classify_dx_error("SetValue(halo)", &e))
            };
        let blur = effect(&CLSID_D2D1GaussianBlur)?;
        blur.SetInput(0, &shape, true);
        set(
            &blur,
            D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0,
            &SIGMA.to_le_bytes(),
        )?;
        // 顏色一律換成光暈色，不透明度放大後截在 1，再乘上光暈的深度
        let recolor = effect(&CLSID_D2D1ColorMatrix)?;
        let matrix: [[f32; 4]; 5] = [
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [0.0, 0.0, 0.0, GAIN],
            [color.r, color.g, color.b, 0.0],
        ];
        let bytes: Vec<u8> = matrix
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        set(&recolor, D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0, &bytes)?;
        set(
            &recolor,
            D2D1_COLORMATRIX_PROP_CLAMP_OUTPUT.0,
            &1_u32.to_le_bytes(),
        )?;
        let blurred = blur
            .GetOutput()
            .map_err(|e| classify_dx_error("GetOutput(halo blur)", &e))?;
        recolor.SetInput(0, &blurred, true);
        let fade = effect(&CLSID_D2D1ColorMatrix)?;
        let scaled: [[f32; 4]; 5] = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, color.a],
            [0.0; 4],
        ];
        let bytes: Vec<u8> = scaled
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        set(&fade, D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0, &bytes)?;
        let full = recolor
            .GetOutput()
            .map_err(|e| classify_dx_error("GetOutput(halo color)", &e))?;
        fade.SetInput(0, &full, true);
        let image = fade
            .GetOutput()
            .map_err(|e| classify_dx_error("GetOutput(halo)", &e))?;
        ctx.DrawImage(
            &image,
            None,
            None,
            D2D1_INTERPOLATION_MODE_LINEAR,
            D2D1_COMPOSITE_MODE_SOURCE_OVER,
        );
    }
    Ok(())
}
