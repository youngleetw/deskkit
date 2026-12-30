//! 照片卡片（相簿）的繪製：滿版照片、換片效果、日期的字色與照片上的播放鍵。
//!
//! 照片以點陣圖筆刷填進卡片外形，格子的直邊用矩形裁切，換片時不建立圖層。GPU 點陣圖依照片
//! 快取，宿主換掉照片後在下一次畫照片時釋放。桌面上的照片只留 GPU 這一份。

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use deskkit_common::ColorRgba;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_BRUSH_PROPERTIES1, D2D1_BITMAP_OPTIONS_NONE,
    D2D1_BITMAP_PROPERTIES1, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_ROUNDED_RECT, ID2D1BitmapBrush1, ID2D1DeviceContext, ID2D1PathGeometry1,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::{Matrix3x2, Vector2};

use super::{PaintResourceCache, draw_icon, linear_gradient_brush, make_brush, mix_color};
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::icons::{ButtonStyle, IconSurface, button_style, is_hover_only};
use crate::layout::{DrawPrimitive, PrimitiveKind};
use crate::photo::{
    MAX_PHOTO_CELLS, PhotoAsset, PhotoImage, PhotoPixels, PhotoPose, PhotoSet, cover,
};
use crate::theme::ThemePalette;
use crate::{RenderError, RenderPacket};

/// 照片上的日期一律是白字；比這個暗的照片不必壓暗。
const DARK_PHOTO: f32 = 0.35;
/// 按鈕底的顏色。
const INK: [f32; 3] = [12.0 / 255.0, 18.0 / 255.0, 32.0 / 255.0];
/// 日期後方壓暗的高度：格高的比例與上下限 (DIP)。
const SHADE_SHARE: f32 = 0.45;
const SHADE_DIP: (f32, f32) = (72.0, 96.0);
/// 由下往上的漸層：（位置, 強度的比例）。兩端都平緩，看不出從哪裡開始變暗。
const SHADE_CURVE: [(f32, f32); 6] = [
    (0.0, 1.0),
    (0.25, 0.94),
    (0.45, 0.72),
    (0.65, 0.38),
    (0.85, 0.08),
    (1.0, 0.0),
];
/// 壓暗的強度：剛好需要壓暗的照片與全白的照片。
const SHADE_STRENGTH: (f32, f32) = (0.24, 0.66);
/// 播放鍵圖示的邊長 (DIP)。
const KEY_ICON_DIP: f32 = 16.0;

const fn white(a: f32) -> ColorRgba {
    ColorRgba::new(1.0, 1.0, 1.0, a)
}

const fn ink(a: f32) -> ColorRgba {
    ColorRgba::new(INK[0], INK[1], INK[2], a)
}

/// 照片的 GPU 點陣圖筆刷（鍵為 [`PhotoPixels`] 的位址；弱參考保證位址不被重複使用）。
#[derive(Default)]
pub(super) struct PhotoBitmapCache {
    entries: HashMap<usize, (Weak<PhotoPixels>, ID2D1BitmapBrush1)>,
}

impl PhotoBitmapCache {
    /// 釋放宿主已經換掉的照片。
    pub(super) fn evict_stale(&mut self) {
        self.entries
            .retain(|_, (photo, _)| photo.strong_count() > 0);
    }

    /// 釋放還能由記憶體重新產生的複本；像素已經放掉的照片只剩 GPU 這一份，要留著。
    pub(super) fn release_rebuildable(&mut self) {
        self.entries
            .retain(|_, (photo, _)| photo.upgrade().is_some_and(|photo| photo.only_on_gpu()));
    }

    /// 照片的筆刷；GPU 上沒有、像素也已經放掉（裝置剛重建）時為 `None`。
    ///
    /// # Safety
    /// `ctx` 必須是有效的裝置內容。
    pub(super) unsafe fn brush(
        &mut self,
        ctx: &ID2D1DeviceContext,
        photo: &PhotoImage,
    ) -> Result<Option<ID2D1BitmapBrush1>, RenderError> {
        let key = Arc::as_ptr(&photo.pixels) as usize;
        if let Some((_, brush)) = self.entries.get(&key) {
            return Ok(Some(brush.clone()));
        }
        let (width, height) = photo.size();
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
        let brush_props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
            extendModeX: D2D1_EXTEND_MODE_CLAMP,
            extendModeY: D2D1_EXTEND_MODE_CLAMP,
            interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
        };
        // SAFETY: `PhotoImage::new` 保證像素長度為 `寬 × 高 × 4`；Direct2D 只在呼叫期間讀取來源。
        let brush = photo.upload(|bgra| unsafe {
            let bitmap = ctx
                .CreateBitmap(
                    D2D_SIZE_U { width, height },
                    Some(bgra.as_ptr().cast()),
                    width.saturating_mul(4),
                    &raw const props,
                )
                .map_err(|e| classify_dx_error("CreateBitmap(photo)", &e))?;
            ctx.CreateBitmapBrush(&bitmap, Some(&raw const brush_props), None)
                .map_err(|e| classify_dx_error("CreateBitmapBrush(photo)", &e))
        })?;
        if let Some(brush) = &brush {
            self.entries
                .insert(key, (Arc::downgrade(&photo.pixels), brush.clone()));
        }
        Ok(brush)
    }
}

/// 一張照片卡片的格子。
pub(super) struct PhotoScene {
    cells: Vec<(PhotoAsset, D2D_RECT_F)>,
}

/// 要畫哪幾格。
#[derive(Clone, Copy)]
pub(super) enum Cells<'a> {
    All,
    /// 標出的以外；不畫壓暗與邊線
    Except(&'a [bool]),
    /// 只有標出的，加上壓暗與邊線
    Only(&'a [bool]),
}

impl PhotoScene {
    /// 標出的格子的位置（對齊像素之後）。
    pub(super) fn places(
        &self,
        packet: &RenderPacket,
        wanted: [bool; MAX_PHOTO_CELLS],
    ) -> Vec<D2D_RECT_F> {
        let cells = self.cells.iter().filter(|(asset, _)| wanted[asset.slot]);
        cells.map(|(_, cell)| snap(cell, packet)).collect()
    }

    /// 卡片上有照片時回傳格子；只占位置的（`:probe`）不算。
    pub(super) fn new(primitives: &[DrawPrimitive]) -> Option<Self> {
        let cells: Vec<_> = primitives
            .iter()
            .filter_map(|p| match &p.kind {
                PrimitiveKind::Image { asset_id, .. } => {
                    let asset = PhotoAsset::parse(asset_id).filter(|a| !a.probe)?;
                    let rect = D2D_RECT_F {
                        left: p.x,
                        top: p.y,
                        right: p.x + p.width,
                        bottom: p.y + p.height,
                    };
                    Some((asset, rect))
                }
                _ => None,
            })
            .collect();
        (!cells.is_empty()).then_some(Self { cells })
    }

    /// 原語後方照片的平均亮度；沒有照片時為 `None`。
    pub(super) fn luma_behind(&self, photos: Option<&PhotoSet>, p: &DrawPrimitive) -> Option<f32> {
        let photos = photos?;
        let (mut sum, mut weight) = (0.0_f32, 0.0_f32);
        for (asset, cell) in &self.cells {
            let (w, h) = (cell.right - cell.left, cell.bottom - cell.top);
            let x0 = p.x.max(cell.left);
            let y0 = p.y.max(cell.top);
            let x1 = (p.x + p.width).min(cell.right);
            let y1 = (p.y + p.height).min(cell.bottom);
            let area = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
            let photo = photos.cells.get(asset.slot).and_then(|c| c.ink_source());
            if let Some(photo) = photo.filter(|_| area > 0.0) {
                let part = [
                    (x0 - cell.left) / w,
                    (y0 - cell.top) / h,
                    (x1 - cell.left) / w,
                    (y1 - cell.top) / h,
                ];
                sum += photo.luma_under((w, h), part) * area;
                weight += area;
            }
        }
        (weight > 0.0).then_some(sum / weight)
    }

    /// 畫出所有格子與卡片邊緣的細線。
    ///
    /// # Safety
    /// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
    pub(super) unsafe fn draw(
        &self,
        (ctx, shape): (&ID2D1DeviceContext, &ID2D1PathGeometry1),
        resources: &PaintResourceCache,
        packet: &RenderPacket,
        palette: &ThemePalette,
        caption: Option<&DrawPrimitive>,
        wanted: Cells<'_>,
    ) -> Result<(), RenderError> {
        let photos = packet.photos.as_deref();
        let mut cache = resources.photo_bitmaps.borrow_mut();
        cache.evict_stale();
        // SAFETY: 由呼叫端保證；裁切成對推入與取出，中途出錯也先取出。
        unsafe {
            for (asset, cell) in &self.cells {
                let marked = |cells: &[bool]| cells.get(asset.slot).copied().unwrap_or(false);
                let draws = match wanted {
                    Cells::All => true,
                    Cells::Except(cells) => !marked(cells),
                    Cells::Only(cells) => marked(cells),
                };
                if !draws {
                    continue;
                }
                let snapped = snap(cell, packet);
                let layers = photos
                    .and_then(|p| p.cells.get(asset.slot))
                    .map(crate::photo::PhotoCell::layers)
                    .unwrap_or_default();
                let mut brushes = Vec::with_capacity(layers.len());
                for (photo, pose) in layers {
                    if let Some(brush) = cache.brush(ctx, photo)? {
                        brushes.push((photo, brush, pose));
                    }
                }
                if brushes.is_empty() {
                    clipped(ctx, &snapped, || {
                        let brush = make_brush(ctx, palette.button_bg)?;
                        ctx.FillGeometry(shape, &brush, None);
                        Ok(())
                    })?;
                    continue;
                }
                for (photo, brush, pose) in brushes {
                    draw_photo(ctx, photo, &brush, pose, &snapped, shape)?;
                }
            }
            if matches!(wanted, Cells::Except(_)) {
                return Ok(());
            }
            if let (Some(photos), Some(caption), false) = (photos, caption, palette.high_contrast) {
                self.draw_shade(ctx, photos, caption, packet, shape)?;
            }
            // 照片邊緣的細線：和玻璃卡片一樣看得出外形
            let line = if palette.high_contrast {
                palette.text_primary
            } else {
                white(0.14)
            };
            let brush = make_brush(ctx, line)?;
            ctx.DrawGeometry(shape, &brush, 1.0, None);
        }
        Ok(())
    }

    /// 夠亮的照片：日期後方由下緣往上漸層壓暗。
    ///
    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn draw_shade(
        &self,
        ctx: &ID2D1DeviceContext,
        photos: &PhotoSet,
        caption: &DrawPrimitive,
        packet: &RenderPacket,
        shape: &ID2D1PathGeometry1,
    ) -> Result<(), RenderError> {
        let Some((asset, cell)) = self.cells.iter().find(|(asset, _)| asset.shade) else {
            return Ok(());
        };
        let photo = photos.cells.get(asset.slot).and_then(|c| c.ink_source());
        let (Some(photo), Some(y)) = (photo, self.luma_behind(Some(photos), caption)) else {
            return Ok(());
        };
        if y <= DARK_PHOTO {
            return Ok(());
        }
        let tone = darkened(photo.average());
        // 越亮壓得越深，白字在整個範圍內都讀得清楚
        let strength = shade_strength(y);
        let depth = ((cell.bottom - cell.top) * SHADE_SHARE).clamp(SHADE_DIP.0, SHADE_DIP.1);
        let stop = |position: f32, a: f32| D2D1_GRADIENT_STOP {
            position,
            color: super::to_d2d_color(ColorRgba::new(tone[0], tone[1], tone[2], a)),
        };
        let stops = SHADE_CURVE.map(|(at, share)| stop(at, strength * share));
        // SAFETY: 由呼叫端保證。
        unsafe {
            let from = (cell.left, cell.bottom);
            let to = (cell.left, cell.bottom - depth);
            let Some(brush) = linear_gradient_brush(ctx, &stops, from, to) else {
                return Ok(());
            };
            clipped(ctx, &snap(cell, packet), || {
                ctx.FillGeometry(shape, &brush, None);
                Ok(())
            })
        }
    }
}

/// 亮度 `y` 的照片要壓多深。
fn shade_strength(y: f32) -> f32 {
    let (least, most) = SHADE_STRENGTH;
    let share = ((y - DARK_PHOTO) / (1.0 - DARK_PHOTO)).clamp(0.0, 1.0);
    (most - least).mul_add(share, least)
}

/// 格子邊緣對齊實體像素，兩格之間的細縫才清楚。
fn snap(rect: &D2D_RECT_F, packet: &RenderPacket) -> D2D_RECT_F {
    let scale = packet.dpi_scale.max(0.5);
    let to = |v: f32| (v * scale).round() / scale;
    D2D_RECT_F {
        left: to(rect.left),
        top: to(rect.top),
        right: to(rect.right),
        bottom: to(rect.bottom),
    }
}

/// 裁切在 `rect` 內繪製。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
unsafe fn clipped(
    ctx: &ID2D1DeviceContext,
    rect: &D2D_RECT_F,
    draw: impl FnOnce() -> Result<(), RenderError>,
) -> Result<(), RenderError> {
    // SAFETY: 由呼叫端保證；推入與取出成對。
    unsafe {
        ctx.PushAxisAlignedClip(std::ptr::from_ref(rect), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let drawn = draw();
        ctx.PopAxisAlignedClip();
        drawn
    }
}

/// 把一張照片填滿格子。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_photo(
    ctx: &ID2D1DeviceContext,
    photo: &PhotoImage,
    brush: &ID2D1BitmapBrush1,
    pose: PhotoPose,
    cell: &D2D_RECT_F,
    shape: &ID2D1PathGeometry1,
) -> Result<(), RenderError> {
    let (w, h) = (cell.right - cell.left, cell.bottom - cell.top);
    let (width, height) = photo.size();
    let (sx, sy, sw, sh) = cover(width, height, (w, h));
    let scale = pose.scale * (w / sw.max(1.0)).max(h / sh.max(1.0));
    let shift = pose.shift * w;
    let (cx, cy) = (w.mul_add(0.5, cell.left) + shift, h.mul_add(0.5, cell.top));
    let transform = Matrix3x2 {
        M11: scale,
        M12: 0.0,
        M21: 0.0,
        M22: scale,
        M31: cx - sw.mul_add(0.5, sx) * scale,
        M32: cy - sh.mul_add(0.5, sy) * scale,
    };
    // 滑動中只畫這張照片露出來的部分
    let visible = D2D_RECT_F {
        left: (cell.left + shift).max(cell.left),
        right: (cell.right + shift).min(cell.right),
        ..*cell
    };
    if visible.right <= visible.left {
        return Ok(());
    }
    // SAFETY: 由呼叫端保證。
    unsafe {
        brush.SetTransform(&raw const transform);
        brush.SetOpacity(pose.opacity);
        clipped(ctx, &visible, || {
            ctx.FillGeometry(shape, brush, None);
            Ok(())
        })
    }
}

/// 同色相、明度 18% 的顏色。
fn darkened(average: [f32; 3]) -> [f32; 3] {
    const LIGHTNESS: f32 = 0.18;
    let max = average.iter().copied().fold(0.0_f32, f32::max);
    let min = average.iter().copied().fold(1.0_f32, f32::min);
    let light = f32::midpoint(max, min);
    let span = 1.0 - 2.0_f32.mul_add(light, -1.0).abs();
    let saturation = if span > 0.001 {
        ((max - min) / span).min(1.0)
    } else {
        0.0
    };
    if max - min < 0.001 {
        return [LIGHTNESS; 3];
    }
    let chroma = saturation * 2.0 * LIGHTNESS;
    average.map(|v| ((v - min) / (max - min)).mul_add(chroma, LIGHTNESS - chroma * 0.5))
}

/// 照片上的文字用的配色：不論照片多亮都是白字，同一張照片在每個尺寸看起來才一致。
pub(super) fn text_palette(palette: &ThemePalette) -> ThemePalette {
    let mut own = *palette;
    if own.high_contrast {
        return own;
    }
    own.text_primary = white(0.96);
    own.text_secondary = white(0.86);
    own.text_tertiary = own.text_secondary;
    own
}

/// 高對比：文字後方墊上系統視窗色。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
pub(super) unsafe fn draw_text_plate(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    palette: &ThemePalette,
    p: &DrawPrimitive,
) -> Result<(), RenderError> {
    let PrimitiveKind::Text {
        content,
        size,
        weight,
        ..
    } = &p.kind
    else {
        return Ok(());
    };
    let width = resources
        .measure_text_width(gpu, content, *size, *weight)
        .min(p.width);
    let plate = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: p.x - 4.0,
            top: p.y - 2.0,
            right: p.x + width + 4.0,
            bottom: p.y + p.height + 2.0,
        },
        radiusX: 4.0,
        radiusY: 4.0,
    };
    // SAFETY: 由呼叫端保證。
    unsafe {
        let base = ColorRgba {
            a: 1.0,
            ..palette.surface_bg
        };
        ctx.FillRoundedRectangle(&raw const plate, &make_brush(ctx, base)?);
    }
    Ok(())
}

/// 照片上的按鈕：底色、圖示與外緣細線。
///
/// 固定用深色半透明底加白色圖示，不隨照片換色：亮的天空上底色夠深，暗的照片上由細線看出外形。
fn key_colors(hover: f32, press: f32) -> (ColorRgba, ColorRgba, ColorRgba) {
    (
        ink(0.56 + 0.12 * hover + 0.08 * press),
        white(0.96),
        white(0.22),
    )
}

/// 照片上的圓形播放鍵。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn draw_key(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    palette: &ThemePalette,
    p: &DrawPrimitive,
    (hover, press): (f32, f32),
    card_hover: f32,
) -> Result<(), RenderError> {
    let PrimitiveKind::Button { icon, .. } = &p.kind else {
        return Ok(());
    };
    let (base, style) = button_style(icon.as_deref());
    let shown = if is_hover_only(icon.as_deref()) {
        card_hover.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let Some(name) = base.filter(|_| shown > 0.004) else {
        return Ok(());
    };
    let disabled = style == ButtonStyle::Disabled;
    let (hover, press) = if disabled { (0.0, 0.0) } else { (hover, press) };
    let (circle, glyph, edge) = if palette.high_contrast {
        (
            ColorRgba {
                a: 1.0,
                ..palette.surface_bg
            },
            palette.text_primary,
            palette.text_primary,
        )
    } else {
        key_colors(hover, press)
    };
    let faded = |c: ColorRgba, by: f32| ColorRgba { a: c.a * by, ..c };
    let dim = if disabled { 0.38 } else { 1.0 };
    let radius = p.width.min(p.height) * 0.5 * (1.0 - 0.04 * press);
    let (cx, cy) = (p.x + p.width * 0.5, p.y + p.height * 0.5);
    let half = KEY_ICON_DIP * 0.5 * (1.0 - 0.04 * press) * (p.width.min(p.height) / 32.0);
    let disc = D2D1_ELLIPSE {
        point: Vector2 { X: cx, Y: cy },
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 由呼叫端保證。
    unsafe {
        let by = if disabled { shown * 0.6 } else { shown };
        ctx.FillEllipse(&raw const disc, &make_brush(ctx, faded(circle, by))?);
        ctx.DrawEllipse(
            &raw const disc,
            &make_brush(ctx, faded(edge, by))?,
            1.0,
            None,
        );
        draw_icon(
            ctx,
            gpu,
            resources,
            name,
            D2D_RECT_F {
                left: cx - half,
                top: cy - half,
                right: cx + half,
                bottom: cy + half,
            },
            faded(glyph, shown * dim),
            IconSurface::behind(glyph, palette.high_contrast),
        )
    }
}

/// 一般卡片上只在滑鼠停留時出現的按鈕：整組顏色依進度變淡。
pub(super) fn hover_palette(palette: &ThemePalette, shown: f32) -> ThemePalette {
    let mut own = *palette;
    let clear = ColorRgba::new(0.0, 0.0, 0.0, 0.0);
    for color in [
        &mut own.button_bg,
        &mut own.button_hover_bg,
        &mut own.button_pressed_bg,
        &mut own.button_border,
        &mut own.text_primary,
        &mut own.text_secondary,
        &mut own.text_tertiary,
    ] {
        *color = ColorRgba {
            a: mix_color(clear, *color, shown).a,
            ..*color
        };
    }
    own
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo::luma;

    #[test]
    fn keys_are_readable_on_any_photo() {
        let over = |top: ColorRgba, under: [f32; 3]| {
            let mix = |c: f32, u: f32| c.mul_add(top.a, u * (1.0 - top.a));
            [
                mix(top.r, under[0]),
                mix(top.g, under[1]),
                mix(top.b, under[2]),
            ]
        };
        let light = |c: [f32; 3]| {
            let [r, g, b] = c.map(|v| {
                if v <= 0.040_45 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (disc, glyph, _) = key_colors(0.0, 0.0);
        // 白雲、天空、陽光、草地、夜景
        for photo in [
            [1.0; 3],
            [0.62, 0.82, 0.98],
            [1.0, 0.92, 0.6],
            [0.4, 0.6, 0.3],
            [0.02; 3],
        ] {
            let back = over(disc, photo);
            let contrast = (light(over(glyph, back)) + 0.05) / (light(back) + 0.05);
            assert!(contrast >= 4.0, "{photo:?}: {contrast}");
        }
    }

    #[test]
    fn a_desktop_photo_lives_only_on_the_gpu_and_looks_the_same() {
        use deskkit_common::{ThemeMode, UiNode};

        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let bytes: Vec<u8> = (0..160_u8)
            .flat_map(|y| (0..160_u8).flat_map(move |x| [x, y, x ^ y, 255]))
            .collect();
        let kept = PhotoImage::new(160, 160, bytes).expect("photo");
        let size = kept.byte_len();
        let tree = UiNode::Image {
            asset_id: "photo:0:fill".into(),
            corner_radius: 0.0,
        };
        let packet = |photo: &PhotoImage| RenderPacket {
            photos: Some(Arc::new(PhotoSet::still([Arc::new(photo.clone())]))),
            ..RenderPacket::from_tree(160.0, 160.0, 1.0, ThemeMode::Dark, (0, 0), &tree)
        };
        let mut offscreen = crate::painter::OffscreenRenderer::new(&gpu);
        let mut draw = |photo: &PhotoImage| {
            let frame = offscreen.render_to_frame(&gpu, &packet(photo), None);
            frame.expect("draw").bgra_pixels
        };
        let expected = draw(&kept);
        assert_eq!(kept.byte_len(), size, "示意圖片可以畫在好幾個地方");

        let once = kept.release_after_upload();
        assert_eq!(once.byte_len(), size, "畫之前還在");
        assert!(draw(&once) == expected);
        assert_eq!(once.byte_len(), 0, "畫過之後只留 GPU 的那份");
        assert!(draw(&once) == expected, "之後照樣能畫");
        // 桌面長時間看不到而釋放快取：只剩 GPU 這一份的照片要留著
        offscreen.resources.release_rebuildable();
        let back = offscreen.render_to_frame(&gpu, &packet(&once), None);
        assert!(
            back.expect("draw").bgra_pixels == expected,
            "釋放快取之後相簿不能變成空白"
        );

        // 換了裝置：沒有像素時畫中性底色，不出錯
        let mut fresh = crate::painter::OffscreenRenderer::new(&gpu);
        let blank = fresh.render_to_frame(&gpu, &packet(&once), None);
        assert!(blank.expect("draw").bgra_pixels != expected);
    }

    /// 亮照片的下緣：越往下越暗、相鄰兩列差很少（看不到硬邊），上半部完全不動，日期讀得清楚。
    #[test]
    fn the_shade_rises_smoothly_from_the_bottom() {
        use deskkit_common::{SemanticColor, ThemeMode, UiNode};

        const SIDE: usize = 160;
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let white = PhotoImage::new(160, 160, vec![255; SIDE * SIDE * 4]).expect("photo");
        let image = |flag: &str| UiNode::Image {
            asset_id: format!("photo:0:fill{flag}"),
            corner_radius: 0.0,
        };
        let caption = UiNode::Text {
            content: "2024".to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: false,
        };
        let mut offscreen = crate::painter::OffscreenRenderer::new(&gpu);
        let mut rows = |flag: &str| -> Vec<i32> {
            let tree = UiNode::VStack {
                gap: 0.0,
                padding: 12.0,
                children: vec![image(flag), UiNode::Spacer, caption.clone()],
            };
            let packet = RenderPacket {
                photos: Some(Arc::new(PhotoSet::still([Arc::new(white.clone())]))),
                ..RenderPacket::from_tree(160.0, 160.0, 1.0, ThemeMode::Dark, (0, 0), &tree)
            };
            let frame = offscreen.render_to_frame(&gpu, &packet, None);
            let pixels = frame.expect("draw").bgra_pixels;
            // 沒有文字的一直行
            (2..SIDE - 2)
                .map(|y| i32::from(pixels[(y * SIDE + 110) * 4 + 1]))
                .collect()
        };
        let (plain, shaded) = (rows(""), rows(":shade"));
        assert_eq!(plain[..80], shaded[..80]);
        for pair in shaded.windows(2) {
            assert!(
                (0..=6).contains(&(pair[0] - pair[1])),
                "{pair:?} {shaded:?}"
            );
        }
        // 日期那一行：白字和背景的對比
        let behind = f64::from(shaded[137]) / 255.0;
        let light = ((behind + 0.055) / 1.055).powf(2.4);
        assert!(1.05 / (light + 0.05) >= 3.5, "{behind}");
    }

    #[test]
    fn shade_keeps_the_hue_and_darkens() {
        let shade = darkened([0.6, 0.75, 0.9]);
        assert!(shade[2] > shade[1] && shade[1] > shade[0]);
        let light = f32::midpoint(shade[2], shade[0]);
        assert!((light - 0.18).abs() < 0.01);
        assert_eq!(darkened([0.5; 3]), [0.18; 3]);
        // 白字在壓暗後的中等亮度照片上仍有足夠對比
        assert!(luma(shade) < 0.25);
    }

    /// 到目前為止使用的 CPU 時間（毫秒）：(整個行程含驅動程式的執行緒, 只有目前執行緒)。
    fn cpu_ms() -> (f64, f64) {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{
            GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes,
        };
        let ms = |t: &FILETIME| {
            f64::from(t.dwHighDateTime).mul_add(4_294_967_296.0, f64::from(t.dwLowDateTime)) / 1e4
        };
        let (mut a, mut b) = ([FILETIME::default(); 4], [FILETIME::default(); 4]);
        let [c0, e0, k0, u0] = &mut a;
        let [c1, e1, k1, u1] = &mut b;
        // SAFETY: 目前行程與執行緒的偽代碼不需關閉；所有輸出都是有效的可寫結構。
        unsafe {
            GetProcessTimes(GetCurrentProcess(), c0, e0, k0, u0).expect("process");
            GetThreadTimes(GetCurrentThread(), c1, e1, k1, u1).expect("thread");
        }
        (ms(k0) + ms(u0), ms(k1) + ms(u1))
    }

    /// 量測：6×4 拼貼在 200% 縮放、每秒 60 幀轉場時的 CPU（重複使用同一個繪圖目標，與桌面表面相同，
    /// 不含回讀與 DWM 合成）。沒有顯示卡的電腦由軟體填像素，整個行程的時間會高很多。`cargo test -p deskkit-render transition_cpu -- --ignored --nocapture`
    #[test]
    #[ignore = "量測用：需要實際的顯示卡，時間依機器而定"]
    #[allow(clippy::too_many_lines)]
    fn transition_cpu() {
        use std::time::{Duration, Instant};

        use deskkit_common::{UiNode, WidgetToneConfig};
        use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
        use windows::Win32::Graphics::Direct2D::{
            D2D1_BITMAP_OPTIONS_TARGET, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
        };

        use crate::photo::{PhotoCell, PhotoMotion, PhotoTransition};

        const FRAMES: u16 = 600;
        let gpu = SharedGpuDevice::new().expect("gpu");
        // SAFETY: 唯讀查詢這個裝置的顯示卡名稱。
        let name = unsafe {
            use windows::core::Interface as _;
            let dxgi: windows::Win32::Graphics::Dxgi::IDXGIDevice =
                gpu.d3d_device.cast().expect("dxgi");
            let desc = dxgi.GetAdapter().expect("adapter").GetDesc().expect("desc");
            String::from_utf16_lossy(&desc.Description)
        };
        println!("顯示卡：{}", name.trim_end_matches('\0'));
        let mut resources = PaintResourceCache::new(&gpu);
        let picture = |w: u32, h: u32, shade: u8| {
            let bytes = vec![shade; usize::try_from(w * h * 4).expect("size")];
            Arc::new(PhotoImage::new(w, h, bytes).expect("photo"))
        };
        let cells = [(0, 0, 336, 336), (338, 0, 174, 167), (338, 169, 174, 167)];
        let nodes = UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: cells
                .iter()
                .enumerate()
                .map(|(i, (x, y, w, h))| UiNode::Image {
                    asset_id: format!("photo:{i}:{x},{y},{w},{h}"),
                    corner_radius: 0.0,
                })
                .collect(),
        }
        .to_flat_nodes();
        let photos: Vec<_> = cells
            .iter()
            .map(|(_, _, w, h)| (picture(w * 2, h * 2, 90), picture(w * 2, h * 2, 170)))
            .collect();
        let primitives =
            crate::compute_layout_flat(&nodes, 512.0, 336.0, &crate::ApproxTextMeasurer)
                .expect("layout");
        // SAFETY: 測試執行緒獨占的裝置內容與目標；`BeginDraw`／`EndDraw` 成對。
        unsafe {
            let ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .expect("context");
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 192.0,
                dpiY: 192.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                ..Default::default()
            };
            let size = D2D_SIZE_U {
                width: 1100,
                height: 760,
            };
            let target = ctx
                .CreateBitmap(size, None, 0, &raw const props)
                .expect("target");
            ctx.SetTarget(&target);
            ctx.SetDpi(192.0, 192.0);
            for kind in [
                PhotoTransition::None,
                PhotoTransition::Fade,
                PhotoTransition::Slide,
                PhotoTransition::Zoom,
            ] {
                let (mut started, mut before) = (Instant::now(), (0.0, 0.0));
                for frame in 0..FRAMES + 30 {
                    if frame == 30 {
                        (started, before) = (Instant::now(), cpu_ms());
                    }
                    let time = f32::from(frame % 36) / 36.0;
                    let set = PhotoSet {
                        cells: photos
                            .iter()
                            .enumerate()
                            .map(|(i, (old, new))| PhotoCell {
                                current: Some(Arc::clone(new)),
                                motion: (i == 0).then(|| PhotoMotion {
                                    previous: Arc::clone(old),
                                    kind,
                                    time,
                                    forward: true,
                                }),
                            })
                            .collect(),
                    };
                    let packet = RenderPacket {
                        width_dip: 512.0,
                        height_dip: 336.0,
                        dpi_scale: 2.0,
                        theme: deskkit_common::ThemeMode::Dark,
                        screen_origin_px: (0, 0),
                        nodes: nodes.clone().into(),
                        opacity: 1.0,
                        sonoma_fade: 0.0,
                        stack: crate::StackVisual::default(),
                        scale: 1.0,
                        outset_dip: 16.0,
                        lift: 0.0,
                        button_states: Vec::new(),
                        high_contrast: None,
                        tone: WidgetToneConfig::default(),
                        font_family: None,
                        tile_images: None,
                        photos: Some(Arc::new(set)),
                        cover: None,
                        card_hover: 0.0,
                    };
                    ctx.BeginDraw();
                    crate::painter::draw_packet_into_context(
                        &ctx,
                        &gpu,
                        &mut resources,
                        &packet,
                        &primitives,
                        None,
                    )
                    .expect("draw");
                    ctx.EndDraw(None, None).expect("end");
                    if frame >= 30 {
                        let due = started + Duration::from_micros(16_667) * u32::from(frame - 29);
                        std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    }
                }
                let after = cpu_ms();
                let (used, own) = (after.0 - before.0, after.1 - before.1);
                let wall = started.elapsed().as_secs_f64() * 1000.0;
                println!(
                    "{kind:?}: 行程 {:.1}%、繪圖執行緒 {:.1}% 一個核心（{:.1} fps）",
                    used / wall * 100.0,
                    own / wall * 100.0,
                    f64::from(FRAMES) * 1000.0 / wall
                );
            }
        }
    }
}
