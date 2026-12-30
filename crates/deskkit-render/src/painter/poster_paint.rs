//! 海報按鈕（`Button.icon` 為 `poster:` 編碼，見 `deskkit_common::poster_tile`）的繪製。
//!
//! 有海報時裁切填滿整個方框，不疊字也不加暗角；沒有時是素面格，中間放系統圖示或字符。
//! 滑鼠移上去加一道主要文字色的細邊，按下時略微變淡；大小不變，也不發光。

use deskkit_common::ColorRgba;
use deskkit_common::poster_tile::PosterTile;
use deskkit_common::tile_icon::{TILE_LABEL_LINE_DIP, TILE_LABEL_SIZE_DIP, TileFill, TileIcon};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ROUNDED_RECT, ID2D1DeviceContext};
use windows_numerics::Matrix3x2;

use super::tile_paint::{draw_glyph, draw_image, image_brush, rounded_square};
use super::{PaintResourceCache, draw_text, make_brush};
use crate::RenderError;
use crate::TileImage;
use crate::device::SharedGpuDevice;
use crate::layout::DrawPrimitive;
use crate::theme::ThemePalette;

/// 滑鼠移上去時細邊的粗細 (DIP)。
const HOVER_LINE_DIP: f32 = 1.5;
/// 按壓到底時降低的不透明度。
const PRESS_FADE: f32 = 0.25;
/// 素面格裡的圖示佔短邊的比例與上限 (DIP)。
const ICON_RATIO: f32 = 0.56;
const MAX_ICON_DIP: f32 = 56.0;
/// 短邊小於這個長度的小海報（2×1）用較大的比例，字母才讀得清楚。
const SMALL_PLATE_DIP: f32 = 56.0;
const SMALL_ICON_RATIO: f32 = 0.8;
/// 素面格上的文字與字符。
const ON_PLATE: ColorRgba = ColorRgba::new(1.0, 1.0, 1.0, 0.96);
/// 素面格的名稱離下緣的距離 (DIP)。
const NAME_BOTTOM_DIP: f32 = 8.0;

/// 一張海報與它的互動狀態。
pub(super) struct PosterDraw<'a> {
    pub primitive: &'a DrawPrimitive,
    pub poster: &'a PosterTile,
    pub label: &'a str,
    pub hover: f32,
    pub press: f32,
    pub image: Option<&'a TileImage>,
}

/// 繪製一張海報。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
#[allow(clippy::cast_precision_loss)]
pub(super) unsafe fn draw_poster(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    palette: &ThemePalette,
    draw: &PosterDraw<'_>,
) -> Result<(), RenderError> {
    let p = draw.primitive;
    let radius = f32::from(draw.poster.radius);
    let shape = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: p.x,
            top: p.y,
            right: p.x + p.width,
            bottom: p.y + p.height,
        },
        radiusX: radius,
        radiusY: radius,
    };
    let poster = draw
        .image
        .filter(|image| PosterTile::is_poster_image(image.width, image.height));
    // SAFETY: 呼叫端確保位於有效繪製階段；筆刷與點陣圖由同一個裝置建立。
    unsafe {
        if let Some(image) = poster {
            let brush = image_brush(ctx, resources, image)?;
            let (w, h) = (image.width as f32, image.height as f32);
            let scale = (p.width / w).max(p.height / h);
            let transform = Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: p.x + (p.width - w * scale) * 0.5,
                M32: p.y + (p.height - h * scale) * 0.5,
            };
            brush.SetTransform(&raw const transform);
            brush.SetOpacity(1.0 - PRESS_FADE * draw.press);
            ctx.FillRoundedRectangle(&raw const shape, &brush);
        } else {
            draw_plain(ctx, gpu, resources, palette, draw, &shape)?;
        }
        if draw.hover > 0.01 {
            let half = HOVER_LINE_DIP * 0.5;
            let line = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: shape.rect.left + half,
                    top: shape.rect.top + half,
                    right: shape.rect.right - half,
                    bottom: shape.rect.bottom - half,
                },
                radiusX: (radius - half).max(0.0),
                radiusY: (radius - half).max(0.0),
            };
            let mut ink = palette.text_primary;
            ink.a *= draw.hover;
            let brush = make_brush(ctx, ink)?;
            ctx.DrawRoundedRectangle(&raw const line, &brush, HOVER_LINE_DIP, None);
        }
    }
    Ok(())
}

/// 沒有圖示的項目用的底色：沉靜、彼此分得出來。
const PLATES: [(f32, f32, f32); 6] = [
    (0.24, 0.42, 0.66),
    (0.20, 0.50, 0.50),
    (0.27, 0.49, 0.35),
    (0.62, 0.42, 0.24),
    (0.60, 0.33, 0.42),
    (0.42, 0.36, 0.64),
];

/// 素面格的底色：取自程式自己的圖示，沒有圖示或圖示是灰階時依名稱固定選一種。
fn plate_color(draw: &PosterDraw<'_>) -> ColorRgba {
    let own = draw.image.and_then(icon_tint);
    let (r, g, b) = own.unwrap_or_else(|| {
        let sum = draw.label.chars().fold(0_u32, |sum, c| {
            sum.wrapping_mul(31).wrapping_add(u32::from(c))
        });
        PLATES[sum as usize % PLATES.len()]
    });
    ColorRgba::new(r, g, b, 1.0)
}

/// 圖示的主色，壓到白字看得清楚的深度；鮮豔的像素佔的比重較大。
#[allow(clippy::cast_precision_loss)]
fn icon_tint(image: &TileImage) -> Option<(f32, f32, f32)> {
    let (mut sum, mut weight) = ([0.0_f32; 3], 0.0_f32);
    for pixel in image.bgra.chunks_exact(4).step_by(3) {
        let [b, g, r, a] = [pixel[0], pixel[1], pixel[2], pixel[3]].map(|v| f32::from(v) / 255.0);
        let vivid = r.max(g).max(b) - r.min(g).min(b);
        let share = a * vivid * vivid;
        for (total, v) in sum.iter_mut().zip([r, g, b]) {
            *total += v * share;
        }
        weight += share;
    }
    let pixels = image.bgra.len() as f32 / 12.0;
    if weight < pixels * 0.004 {
        return None;
    }
    let [r, g, b] = sum.map(|v| v / weight);
    let luma = 0.299 * r + 0.587 * g + 0.114 * b;
    let scale = (0.36 / luma.max(0.05)).min(1.25);
    Some((r * scale, g * scale, b * scale)).map(|(r, g, b)| (r.min(0.8), g.min(0.8), b.min(0.8)))
}

/// 素面格：有顏色的底與細邊，中間是系統圖示或字符，需要時下緣寫名稱。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_plain(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    palette: &ThemePalette,
    draw: &PosterDraw<'_>,
    shape: &D2D1_ROUNDED_RECT,
) -> Result<(), RenderError> {
    let p = draw.primitive;
    let named = draw.poster.named && !draw.label.is_empty();
    let name_room = if named {
        TILE_LABEL_LINE_DIP + NAME_BOTTOM_DIP
    } else {
        0.0
    };
    let short = p.width.min(p.height - name_room);
    let ratio = if short < SMALL_PLATE_DIP {
        SMALL_ICON_RATIO
    } else {
        ICON_RATIO
    };
    let side = (short * ratio).min(MAX_ICON_DIP);
    let icon = rounded_square(
        p.x + p.width * 0.5,
        p.y + (p.height - name_room) * 0.5,
        side,
    );
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let fill = if palette.high_contrast {
            palette.button_bg
        } else {
            plate_color(draw)
        };
        ctx.FillRoundedRectangle(shape, &make_brush(ctx, fill)?);
        let border = if palette.high_contrast {
            palette.text_primary
        } else {
            palette.button_border
        };
        if border.a > 0.001 {
            ctx.DrawRoundedRectangle(shape, &make_brush(ctx, border)?, 1.0, None);
        }
        if let Some(image) = draw.image {
            draw_image(ctx, resources, image, &icon, draw.press)?;
        } else {
            let tile = TileIcon {
                side_dip: 44,
                fill: TileFill::Plain,
                glyph: draw.poster.glyph.clone(),
            };
            let ink = if palette.high_contrast {
                palette.text_primary
            } else {
                ON_PLATE
            };
            draw_glyph(ctx, gpu, resources, palette, &tile, icon.rect, ink)?;
        }
        if named {
            let bottom = p.y + p.height - NAME_BOTTOM_DIP;
            draw_text(
                ctx,
                gpu,
                resources,
                draw.label,
                TILE_LABEL_SIZE_DIP,
                500,
                false,
                true,
                D2D_RECT_F {
                    left: p.x + 4.0,
                    top: bottom - TILE_LABEL_LINE_DIP,
                    right: p.x + p.width - 4.0,
                    bottom,
                },
                if palette.high_contrast {
                    palette.text_primary
                } else {
                    ON_PLATE
                },
                1,
            )?;
        }
    }
    Ok(())
}
