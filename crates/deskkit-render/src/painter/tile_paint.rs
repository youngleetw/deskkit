//! 圖示磚按鈕（`Button.icon` 為 `tile:` 編碼，見 `deskkit_common::tile_icon`）的繪製：
//! 上方是圖示，下方一行置中、省略號截斷的名稱。
//!
//! - 宿主提供了點陣圖示（[`crate::TileImage`]，例如啟動器的 App 圖示）時畫那張圖示本身：
//!   四角不透明的滿版圖示（例如小算盤）裁成與鄰居相同的圓角方形；有透明外形的圖示（資料夾、
//!   大多數 App）縮到 [`TRANSPARENT_ICON_SCALE`]，視覺大小與玻璃圖示磚一致。
//! - 否則畫圓角方形底（色調漸層、中性霜玻璃或淡色）與字符。
//!
//! 互動回饋與一般按鈕一致：懸停時整格淡淡亮起，按壓時圖示等比縮小並略微變暗（Apple 觸控回饋）。
//! 高對比模式不畫色調與玻璃，改以系統前景色描邊與單色字符繪製（點陣圖示照常顯示，與檔案總管一致）。
//!
//! 漸層筆刷依「玻璃（深／淺）或色調」快取，每次繪製只移動起訖點；點陣圖示的 GPU 點陣圖與筆刷
//! 依像素緩衝區快取，宿主換掉圖示後舊的那份在下次建立時釋放。

use std::collections::HashMap;
use std::sync::Arc;

use deskkit_common::tile_icon::{
    TILE_LABEL_GAP_DIP, TILE_LABEL_LINE_DIP, TILE_LABEL_SIZE_DIP, TILE_TOP_INSET_DIP, TileFill,
    TileGlyph, TileIcon,
};
use deskkit_common::{ColorRgba, concentric_radius};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_BRUSH_PROPERTIES1, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
    D2D1_BRUSH_PROPERTIES, D2D1_EXTEND_MODE_CLAMP, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_ROUNDED_RECT, ID2D1Bitmap1, ID2D1BitmapBrush1, ID2D1DeviceContext,
    ID2D1LinearGradientBrush,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::{Matrix3x2, Vector2};

use super::{
    PaintResourceCache, draw_text, linear_gradient_brush, make_brush, mix_color, to_d2d_color,
};
use crate::device::SharedGpuDevice;
use crate::icons::{IconSurface, draw_vector_icon_on};
use crate::layout::DrawPrimitive;
use crate::theme::ThemePalette;
use crate::{RenderError, TileImage};

/// 圖示磚底槽（懸停整格底色）的圓角半徑（Quiet Glass §3.2 列／底槽類 8.0–10.0 DIP）。
const TILE_WASH_RADIUS_DIP: f32 = 10.0;
/// 按壓到底時圖示縮小的比例。
const PRESS_SHRINK: f32 = 0.08;
/// 按壓到底時圖示疊加的暗度。
const PRESS_DIM_ALPHA: f32 = 0.22;
/// 懸停到底時整格底色的不透明度（以前景色淡疊）。
const HOVER_WASH_ALPHA: f32 = 0.07;
/// 懸停到底時玻璃圖示磚額外疊上的白（深色卡片／淺色卡片）。
const GLASS_HOVER_ALPHA: (f32, f32) = (0.05, 0.06);
/// 按壓到底時點陣圖示降低的不透明度（圖示外形不一定是方形，不能疊暗色方塊）。
const PRESS_IMAGE_FADE: f32 = 0.28;
/// 有透明外形的點陣圖示相對圖示磚的大小（系統圖示本身沒有留白，滿版時看起來比玻璃磚大）。
pub(super) const TRANSPARENT_ICON_SCALE: f32 = 0.86;
/// GPU 點陣圖快取的上限（一張卡片最多 16 個圖示；超過時先釋放沒人用的，再不行才整批清空）。
const MAX_CACHED_BITMAPS: usize = 64;

/// 漸層筆刷的快取鍵：起訖點每次繪製時移動，顏色只依主題或色調。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum GradientKey {
    /// 霜玻璃（`true` 為深色卡片）
    Glass(bool),
    /// 色調 `0xRRGGBB`
    Tint(u32),
}

/// 一張點陣圖示在 GPU 上的資源。
struct CachedBitmap {
    /// 像素緩衝區（保留一份，位址在快取期間不會被重用；只剩快取持有時代表宿主已換掉它）
    pixels: Arc<[u8]>,
    bitmap: ID2D1Bitmap1,
    /// 裁成圓角方形用的點陣圖筆刷（第一次需要時建立）
    brush: Option<ID2D1BitmapBrush1>,
}

/// 圖示磚的繪圖資源快取：點陣圖示的 GPU 點陣圖（鍵為像素緩衝區的位址）與漸層筆刷。
/// 所有繪圖內容都來自同一個共用 `ID2D1Device`，資源可跨卡片與離屏繪製共用；裝置重建時
/// 整個 `PaintResourceCache` 跟著重建。
#[derive(Default)]
pub(super) struct TileBitmapCache {
    entries: HashMap<usize, CachedBitmap>,
    gradients: HashMap<GradientKey, ID2D1LinearGradientBrush>,
}

impl TileBitmapCache {
    /// 取得（必要時建立）`image` 的 GPU 點陣圖快取項目。
    ///
    /// # Safety
    /// `ctx` 必須是有效的裝置內容。
    unsafe fn entry(
        &mut self,
        ctx: &ID2D1DeviceContext,
        image: &TileImage,
    ) -> Result<&mut CachedBitmap, RenderError> {
        let key = Arc::as_ptr(&image.bgra).cast::<u8>() as usize;
        if !self.entries.contains_key(&key) {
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
            // SAFETY: `TileImage::new` 保證像素長度為 `寬 × 高 × 4`，`pitch` 為一列的位元組數；
            // Direct2D 只在呼叫期間讀取來源緩衝區（複製到 GPU）。
            let bitmap = unsafe {
                ctx.CreateBitmap(
                    D2D_SIZE_U {
                        width: image.width,
                        height: image.height,
                    },
                    Some(image.bgra.as_ptr().cast()),
                    image.width.saturating_mul(4),
                    &raw const props,
                )
            }
            .map_err(|e| crate::device::classify_dx_error("CreateBitmap(tile icon)", &e))?;
            self.evict_stale();
            self.entries.insert(
                key,
                CachedBitmap {
                    pixels: Arc::clone(&image.bgra),
                    bitmap,
                    brush: None,
                },
            );
        }
        self.entries
            .get_mut(&key)
            .ok_or_else(|| RenderError::DeviceInit("tile icon cache".to_string()))
    }

    /// 釋放宿主已經換掉的圖示（只剩快取持有像素緩衝區）；仍超過上限時整批清空。
    fn evict_stale(&mut self) {
        self.entries
            .retain(|_, cached| Arc::strong_count(&cached.pixels) > 1);
        if self.entries.len() >= MAX_CACHED_BITMAPS {
            self.entries.clear();
        }
    }

    /// 取得（必要時建立）漸層筆刷並把起訖點移到 `shape` 的上下緣。
    ///
    /// # Safety
    /// `ctx` 必須是有效的裝置內容。
    unsafe fn gradient(
        &mut self,
        ctx: &ID2D1DeviceContext,
        key: GradientKey,
        stops: &[D2D1_GRADIENT_STOP; 2],
        shape: &D2D1_ROUNDED_RECT,
    ) -> Option<ID2D1LinearGradientBrush> {
        let top = (0.0, shape.rect.top);
        let bottom = (0.0, shape.rect.bottom);
        if let Some(brush) = self.gradients.get(&key) {
            // SAFETY: 快取的筆刷來自同一個共用裝置；只更新起訖點。
            unsafe {
                brush.SetStartPoint(Vector2 { X: top.0, Y: top.1 });
                brush.SetEndPoint(Vector2 {
                    X: bottom.0,
                    Y: bottom.1,
                });
            }
            return Some(brush.clone());
        }
        // SAFETY: 由呼叫端保證 `ctx` 有效。
        let brush = unsafe { linear_gradient_brush(ctx, stops, top, bottom) }?;
        // 色調只有少數幾種；異常成長時整批清空
        if self.gradients.len() >= 32 {
            self.gradients.clear();
        }
        self.gradients.insert(key, brush.clone());
        Some(brush)
    }
}

/// 單一圖示磚的互動狀態與內容。
pub(super) struct TileDraw<'a> {
    pub primitive: &'a DrawPrimitive,
    pub tile: &'a TileIcon,
    pub label: &'a str,
    pub hover: f32,
    pub press: f32,
    /// 宿主提供的點陣圖示（有時取代底與字符）
    pub image: Option<&'a TileImage>,
}

/// 繪製一個圖示磚。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
pub(super) unsafe fn draw_tile(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    palette: &ThemePalette,
    draw: &TileDraw<'_>,
) -> Result<(), RenderError> {
    let p = draw.primitive;
    let side = f32::from(draw.tile.side_dip);
    // SAFETY: 呼叫端確保位於有效繪製階段；以下僅建立筆刷並繪製於 `ctx`。
    unsafe {
        if draw.hover > 0.01 {
            let wash = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: p.x,
                    top: p.y,
                    right: p.x + p.width,
                    bottom: p.y + p.height,
                },
                radiusX: TILE_WASH_RADIUS_DIP,
                radiusY: TILE_WASH_RADIUS_DIP,
            };
            let fg = palette.text_primary;
            let brush = make_brush(
                ctx,
                ColorRgba::new(fg.r, fg.g, fg.b, HOVER_WASH_ALPHA * draw.hover),
            )?;
            ctx.FillRoundedRectangle(&raw const wash, &brush);
        }

        let scaled = side * (1.0 - PRESS_SHRINK * draw.press);
        let cx = p.x + p.width * 0.5;
        let cy = p.y + TILE_TOP_INSET_DIP + side * 0.5;
        // 同心圓角（Quiet Glass §3.2）：圖示磚嵌在懸停底槽（容器）內，內圓角以底槽半徑減
        // 兩層最小間距收斂（垂直間距固定為頂部內距、水平間距為兩側半寬差），取代舊版
        // Apple 比例與底槽半徑幾乎相等的做法，讓內外弧線平行不打架。
        let gap_x = ((p.width - scaled) * 0.5).max(0.0);
        let gap = TILE_TOP_INSET_DIP.min(gap_x);
        let shape_radius = tile_shape_radius(TILE_WASH_RADIUS_DIP, gap);
        let shape = rounded_square(cx, cy, scaled, shape_radius);
        if let Some(image) = draw.image {
            draw_image(ctx, resources, image, &shape, draw.press)?;
        } else {
            let glyph_color = fill_icon(ctx, resources, palette, draw, &shape)?;
            draw_glyph(
                ctx,
                gpu,
                resources,
                palette,
                draw.tile,
                shape.rect,
                glyph_color,
            )?;
            if draw.press > 0.01 {
                let dim = make_brush(
                    ctx,
                    ColorRgba::new(0.0, 0.0, 0.0, PRESS_DIM_ALPHA * draw.press),
                )?;
                ctx.FillRoundedRectangle(&raw const shape, &dim);
            }
        }

        let label_top = p.y + TILE_TOP_INSET_DIP + side + TILE_LABEL_GAP_DIP;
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
                left: p.x + 2.0,
                top: label_top,
                right: p.x + p.width - 2.0,
                bottom: label_top + TILE_LABEL_LINE_DIP,
            },
            palette.text_primary,
            1,
        )?;
    }
    Ok(())
}

/// 圖示磚同心圓角半徑（Quiet Glass §3.2）：圖示磚嵌在底槽（容器）內，內圓角以
/// `max(底槽半徑 − 兩層最小間距, 8 DIP)` 同心收斂，讓內外弧線平行不打架。
/// `gap_dip` 為圖示磚邊緣到底槽邊緣的最小距離（DIP）。
fn tile_shape_radius(wash_radius: f32, gap_dip: f32) -> f32 {
    concentric_radius(wash_radius, gap_dip)
}

/// 以 `(cx, cy)` 為中心、邊長 `side`、圓角半徑 `radius` 的圓角方形。
fn rounded_square(cx: f32, cy: f32, side: f32, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: cx - side * 0.5,
            top: cy - side * 0.5,
            right: cx + side * 0.5,
            bottom: cy + side * 0.5,
        },
        radiusX: radius,
        radiusY: radius,
    }
}

/// 點陣圖示：四角不透明（滿版方形）時裁成圓角方形，否則縮到 [`TRANSPARENT_ICON_SCALE`] 置中。
/// 按壓時淡化（圖示外形不一定是方形，不疊暗色方塊）。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_image(
    ctx: &ID2D1DeviceContext,
    resources: &PaintResourceCache,
    image: &TileImage,
    shape: &D2D1_ROUNDED_RECT,
    press: f32,
) -> Result<(), RenderError> {
    let opacity = 1.0 - PRESS_IMAGE_FADE * press;
    let rect = shape.rect;
    let side = rect.right - rect.left;
    let mut cache = resources.tile_bitmaps.borrow_mut();
    // SAFETY: 呼叫端確保位於有效繪製階段；快取的資源來自同一個共用裝置。
    unsafe {
        let cached = cache.entry(ctx, image)?;
        if image.has_opaque_corners() {
            if cached.brush.is_none() {
                let props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                };
                let brush_props = D2D1_BRUSH_PROPERTIES {
                    opacity: 1.0,
                    transform: Matrix3x2::identity(),
                };
                cached.brush = Some(
                    ctx.CreateBitmapBrush(
                        &cached.bitmap,
                        Some(&raw const props),
                        Some(&raw const brush_props),
                    )
                    .map_err(|e| {
                        crate::device::classify_dx_error("CreateBitmapBrush(tile icon)", &e)
                    })?,
                );
            }
            if let Some(brush) = &cached.brush {
                #[allow(clippy::cast_precision_loss)]
                let (sx, sy) = (side / image.width as f32, side / image.height as f32);
                let transform = Matrix3x2 {
                    M11: sx,
                    M12: 0.0,
                    M21: 0.0,
                    M22: sy,
                    M31: rect.left,
                    M32: rect.top,
                };
                brush.SetTransform(&raw const transform);
                brush.SetOpacity(opacity);
                ctx.FillRoundedRectangle(shape, brush);
            }
        } else {
            let inset = side * (1.0 - TRANSPARENT_ICON_SCALE) * 0.5;
            let dest = D2D_RECT_F {
                left: rect.left + inset,
                top: rect.top + inset,
                right: rect.right - inset,
                bottom: rect.bottom - inset,
            };
            ctx.DrawBitmap(
                &cached.bitmap,
                Some(&raw const dest),
                opacity,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                None,
                None,
            );
        }
    }
    Ok(())
}

/// 填滿圖示底色，回傳字符應使用的顏色。
///
/// - 色調：由上而下略亮到原色的漸層，下方一道極淡投影讓圖示浮在卡片上，白色字符
/// - 霜玻璃：前景色極淡的漸層與一道細邊（深色卡片上偏亮、淺色卡片上偏白），主要文字色字符
/// - 淡色（例如「新增」）：按鈕底色，懸停時加深，次要文字色字符
/// - 高對比：按鈕底色加前景色描邊，前景色字符
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
unsafe fn fill_icon(
    ctx: &ID2D1DeviceContext,
    resources: &PaintResourceCache,
    palette: &ThemePalette,
    draw: &TileDraw<'_>,
    shape: &D2D1_ROUNDED_RECT,
) -> Result<ColorRgba, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let fill = if palette.high_contrast {
            TileFill::Plain
        } else {
            draw.tile.fill
        };
        match fill {
            TileFill::Plain => {
                let bg = mix_color(palette.button_bg, palette.button_hover_bg, draw.hover);
                let bg_brush = make_brush(ctx, bg)?;
                ctx.FillRoundedRectangle(shape, &bg_brush);
                let border = if palette.high_contrast {
                    palette.text_primary
                } else {
                    palette.button_border
                };
                if border.a > 0.001 {
                    let border_brush = make_brush(ctx, border)?;
                    ctx.DrawRoundedRectangle(shape, &border_brush, 1.0, None);
                }
                Ok(
                    if palette.high_contrast || draw.tile.fill != TileFill::Plain {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    },
                )
            }
            TileFill::Glass => {
                fill_glass(ctx, resources, palette, draw.hover, shape)?;
                Ok(palette.text_primary)
            }
            TileFill::Tint(rgb) => {
                fill_tint(ctx, resources, rgb, shape)?;
                Ok(ColorRgba::new(1.0, 1.0, 1.0, 0.98))
            }
        }
    }
}

/// 卡片是深色（主要文字偏亮）。
fn dark_card(palette: &ThemePalette) -> bool {
    let t = palette.text_primary;
    t.r * 0.299 + t.g * 0.587 + t.b * 0.114 > 0.5
}

/// 霜玻璃漸層的上下不透明度與細邊顏色（深色卡片／淺色卡片）。
fn glass_style(dark: bool) -> (f32, f32, ColorRgba) {
    if dark {
        (0.20, 0.11, ColorRgba::new(1.0, 1.0, 1.0, 0.10))
    } else {
        (0.92, 0.70, ColorRgba::new(0.0, 0.0, 0.0, 0.07))
    }
}

/// 兩個停駐點的垂直漸層。
fn two_stops(top: ColorRgba, bottom: ColorRgba) -> [D2D1_GRADIENT_STOP; 2] {
    [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: to_d2d_color(top),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: to_d2d_color(bottom),
        },
    ]
}

/// 圖示下方一道極淡投影。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
unsafe fn drop_shadow(
    ctx: &ID2D1DeviceContext,
    shape: &D2D1_ROUNDED_RECT,
    alpha: f32,
) -> Result<(), RenderError> {
    let shadow = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            top: shape.rect.top + 1.0,
            bottom: shape.rect.bottom + 1.0,
            ..shape.rect
        },
        ..*shape
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let brush = make_brush(ctx, ColorRgba::new(0.0, 0.0, 0.0, alpha))?;
        ctx.FillRoundedRectangle(&raw const shadow, &brush);
    }
    Ok(())
}

/// 中性霜玻璃底：深色卡片上是由上而下漸淡的白，淺色卡片上是近乎不透明的白並帶極淡投影；
/// 一道細邊勾出外形。懸停時疊上一層淡白。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
unsafe fn fill_glass(
    ctx: &ID2D1DeviceContext,
    resources: &PaintResourceCache,
    palette: &ThemePalette,
    hover: f32,
    shape: &D2D1_ROUNDED_RECT,
) -> Result<(), RenderError> {
    let dark = dark_card(palette);
    let (top_a, bottom_a, border) = glass_style(dark);
    let white = |a: f32| ColorRgba::new(1.0, 1.0, 1.0, a);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if !dark {
            drop_shadow(ctx, shape, 0.06)?;
        }
        let stops = two_stops(white(top_a), white(bottom_a));
        let gradient = resources.tile_bitmaps.borrow_mut().gradient(
            ctx,
            GradientKey::Glass(dark),
            &stops,
            shape,
        );
        if let Some(gradient) = gradient {
            ctx.FillRoundedRectangle(shape, &gradient);
        } else {
            let solid = make_brush(ctx, white(bottom_a))?;
            ctx.FillRoundedRectangle(shape, &solid);
        }
        if hover > 0.01 {
            let lift = if dark {
                GLASS_HOVER_ALPHA.0
            } else {
                GLASS_HOVER_ALPHA.1
            };
            let wash = make_brush(ctx, white(lift * hover))?;
            ctx.FillRoundedRectangle(shape, &wash);
        }
        let border_brush = make_brush(ctx, border)?;
        ctx.DrawRoundedRectangle(shape, &border_brush, 1.0, None);
    }
    Ok(())
}

/// 色調漸層色塊與極淡投影。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
unsafe fn fill_tint(
    ctx: &ID2D1DeviceContext,
    resources: &PaintResourceCache,
    rgb: u32,
    shape: &D2D1_ROUNDED_RECT,
) -> Result<(), RenderError> {
    let tint = rgb_to_color(rgb);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        drop_shadow(ctx, shape, 0.14)?;
        let top = mix_color(tint, ColorRgba::new(1.0, 1.0, 1.0, 1.0), 0.20);
        let stops = two_stops(top, tint);
        let gradient = resources.tile_bitmaps.borrow_mut().gradient(
            ctx,
            GradientKey::Tint(rgb & 0x00FF_FFFF),
            &stops,
            shape,
        );
        if let Some(gradient) = gradient {
            ctx.FillRoundedRectangle(shape, &gradient);
        } else {
            let solid = make_brush(ctx, tint)?;
            ctx.FillRoundedRectangle(shape, &solid);
        }
    }
    Ok(())
}

/// 圖示中央的字符：內建向量圖示，或 1–2 個字的字母圖示。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_glyph(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    palette: &ThemePalette,
    tile: &TileIcon,
    icon_rect: D2D_RECT_F,
    color: ColorRgba,
) -> Result<(), RenderError> {
    let side = icon_rect.right - icon_rect.left;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        match &tile.glyph {
            TileGlyph::Symbol(name) => {
                let inset = side * 0.24;
                draw_vector_icon_on(
                    ctx,
                    gpu,
                    resources.round_stroke.as_ref(),
                    name,
                    D2D_RECT_F {
                        left: icon_rect.left + inset,
                        top: icon_rect.top + inset,
                        right: icon_rect.right - inset,
                        bottom: icon_rect.bottom - inset,
                    },
                    color,
                    IconSurface {
                        high_contrast: palette.high_contrast,
                        light_surface: false,
                    },
                )
            }
            TileGlyph::Text(text) => {
                let ratio = if text.chars().count() > 1 { 0.36 } else { 0.46 };
                draw_text(
                    ctx,
                    gpu,
                    resources,
                    text,
                    side * ratio,
                    600,
                    false,
                    false,
                    icon_rect,
                    color,
                    1,
                )
            }
        }
    }
}

fn rgb_to_color(rgb: u32) -> ColorRgba {
    let channel = |shift: u32| f32::from(u8::try_from((rgb >> shift) & 0xFF).unwrap_or(0)) / 255.0;
    ColorRgba::new(channel(16), channel(8), channel(0), 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_channels_are_unpacked() {
        let c = rgb_to_color(0x00FF_8000);
        assert!((c.r - 1.0).abs() < 1e-6);
        assert!((c.g - 128.0 / 255.0).abs() < 1e-6);
        assert!(c.b.abs() < 1e-6);
        assert!((c.a - 1.0).abs() < 1e-6);
    }

    #[test]
    fn tile_radius_is_concentric_with_its_container() {
        // Quiet Glass §3.2：內圓角 = max(底槽半徑 − 間距, 8 DIP)
        assert_eq!(tile_shape_radius(10.0, 2.0), 8.0);
        assert_eq!(tile_shape_radius(10.0, 0.0), 10.0);
        // 貼合（gap 0）與底槽同徑；間距過大收斂至 8 DIP 下限
        assert_eq!(tile_shape_radius(10.0, 24.0), 8.0);
        assert_eq!(tile_shape_radius(24.0, 16.0), 8.0);
    }
}
