//! 透明玻璃的內容圖層：整張卡片的文字與圖示先畫在透明位圖上（白字一張、深墨字一張，沒用到的不建立），
//! 陰影對每一整層只投一次，相鄰的列因此不會互相疊黑。
//!
//! 順序為：文字陰影 → 圖形（軌道、折線、按鈕底）→ 銳利的文字。陰影在圖形之下，
//! 圓環與折線周圍不會被弄髒。圖形錄在 `ID2D1CommandList` 裡，不必為了分層把原語畫兩次。

#![allow(unsafe_code)]

use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COMPOSITE_MODE_SOURCE_OVER,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1Shadow, D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    D2D1_PROPERTY_TYPE_UNKNOWN, D2D1_SHADOW_OPTIMIZATION_SPEED,
    D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION, D2D1_SHADOW_PROP_COLOR,
    D2D1_SHADOW_PROP_OPTIMIZATION, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1Bitmap1,
    ID2D1DeviceContext, ID2D1Effect,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::{Matrix3x2, Vector2};

use super::{PLACE_NUDGE, PaintResourceCache};
use crate::RenderError;
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::glass::{ShadowLayer, TextShadow};

/// 位圖大小取這個倍數（像素）：拿起、進場的縮放動畫中不必每幀換位圖。
const SIZE_STEP: u32 = 64;
/// 最多保留幾張位圖（不同字色、卡片尺寸與縮放比例各一張）。
const MAX_BITMAPS: usize = 8;

/// 重複使用的繪圖資源；繪製失敗時整組丟掉，下次重建。裝置重建時隨 [`PaintResourceCache`] 一起重建。
pub(super) struct TextLayer {
    /// 畫文字與圖示：白字、深墨字
    inks: [ID2D1DeviceContext; 2],
    /// 錄製圖形
    art: ID2D1DeviceContext,
    contact: ID2D1Effect,
    air: ID2D1Effect,
    bitmaps: Vec<Slot>,
}

struct Slot {
    bitmap: ID2D1Bitmap1,
    dark: usize,
    size: (u32, u32),
    dpi: f32,
}

fn set_value(effect: &ID2D1Effect, prop: i32, value: &[u8]) -> Result<(), RenderError> {
    // SAFETY: `effect` 有效；長度不符時 Direct2D 傳回錯誤而不會越界讀取。
    unsafe {
        effect
            .SetValue(
                u32::try_from(prop).unwrap_or(0),
                D2D1_PROPERTY_TYPE_UNKNOWN,
                value,
            )
            .map_err(|e| classify_dx_error("SetValue(text shadow)", &e))
    }
}

impl TextLayer {
    fn new(gpu: &SharedGpuDevice) -> Result<Self, RenderError> {
        // SAFETY: 內容與效果都由 `gpu` 的裝置建立。
        unsafe {
            let context = || {
                gpu.d2d_device
                    .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                    .map_err(|e| classify_dx_error("CreateDeviceContext(text layer)", &e))
            };
            let (inks, art) = ([context()?, context()?], context()?);
            let shadow = || {
                inks[0]
                    .CreateEffect(&CLSID_D2D1Shadow)
                    .map_err(|e| classify_dx_error("CreateEffect(text shadow)", &e))
            };
            let (contact, air) = (shadow()?, shadow()?);
            // 散開的那層很模糊，用較省的演算法看不出差別
            set_value(
                &air,
                D2D1_SHADOW_PROP_OPTIMIZATION.0,
                &D2D1_SHADOW_OPTIMIZATION_SPEED.0.to_le_bytes(),
            )?;
            Ok(Self {
                inks,
                art,
                contact,
                air,
                bitmaps: Vec::new(),
            })
        }
    }

    /// 至少 `size` 像素的透明位圖。
    fn bitmap(
        &mut self,
        dark: usize,
        size: (u32, u32),
        dpi: f32,
    ) -> Result<ID2D1Bitmap1, RenderError> {
        let size = (
            size.0.next_multiple_of(SIZE_STEP),
            size.1.next_multiple_of(SIZE_STEP),
        );
        if let Some(at) = self
            .bitmaps
            .iter()
            .position(|s| s.dark == dark && s.size == size && (s.dpi - dpi).abs() < 0.01)
        {
            let slot = self.bitmaps.remove(at);
            let bitmap = slot.bitmap.clone();
            self.bitmaps.push(slot);
            return Ok(bitmap);
        }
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
        // SAFETY: 沒有初始像素；`props` 在呼叫期間存活。
        let bitmap = unsafe {
            self.inks[0]
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: size.0,
                        height: size.1,
                    },
                    None,
                    0,
                    &raw const props,
                )
                .map_err(|e| classify_dx_error("CreateBitmap(text layer)", &e))?
        };
        if self.bitmaps.len() >= MAX_BITMAPS {
            self.bitmaps.remove(0);
        }
        self.bitmaps.push(Slot {
            bitmap: bitmap.clone(),
            dark,
            size,
            dpi,
        });
        Ok(bitmap)
    }
}

/// 文字層要畫的部分；動畫中的卡片把不動與會動的分開畫（見 `motion`）。
#[derive(Clone, Copy)]
pub(super) struct Layers {
    /// 散開的陰影
    pub air: bool,
    /// 貼近字緣的陰影、圖形與文字
    pub content: bool,
    /// 文字只在這個範圍內（卡片座標，DIP）；`None` 為整張卡片
    pub bounds: Option<D2D_RECT_F>,
    /// 只會看到這個範圍（卡片座標，DIP）：更外面、陰影也取樣不到的舊內容不必清掉
    pub near: Option<D2D_RECT_F>,
}

impl Layers {
    pub(super) const ALL: Self = Self {
        air: true,
        content: true,
        bounds: None,
        near: None,
    };
}

/// 貼近字緣的陰影取樣最多到多遠（DIP）。
const CONTACT_REACH: f32 = 4.0;
/// 散開的陰影也算在內，另留模糊時縮小取樣的餘地。
const AIR_REACH: f32 = 64.0;

/// 以「文字陰影 → 圖形 → 文字」的順序畫出卡片內容。`content` 以傳入的裝置內容畫圖形；
/// 文字與圖示由 [`PaintResourceCache::ink`] 轉到文字層；`content` 畫每一組之前以 [`PaintResourceCache::inks`] 切換。
/// `shadows` 為白字層與深墨字層的陰影，`None` 表示沒有這種字。
///
/// # Safety
/// `ctx` 必須位於有效的 `BeginDraw`/`EndDraw` 區間、只含縮放與位移的變換，且與 `gpu` 屬於同一個裝置。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) unsafe fn draw(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    (width, height): (f32, f32),
    shadows: &[Option<TextShadow>; 2],
    layers: Layers,
    content: &mut dyn FnMut(
        &ID2D1DeviceContext,
        &mut PaintResourceCache,
    ) -> Result<(), RenderError>,
) -> Result<(), RenderError> {
    // 取出來用，畫完放回；失敗時丟掉，下次重建
    let mut layer = match resources.text_layer.take() {
        Some(ready) => ready,
        None => TextLayer::new(gpu)?,
    };
    // SAFETY: 由呼叫端確保 `ctx` 有效；暫存內容、位圖與效果由同一個裝置建立，`BeginDraw`/`EndDraw`、
    // 裁切與變換都成對還原，效果的輸入在畫完之前都有效。
    unsafe {
        let mut transform = Matrix3x2::identity();
        ctx.GetTransform(&raw mut transform);
        let (mut dpi, mut dpi_y) = (96.0_f32, 96.0_f32);
        ctx.GetDpi(&raw mut dpi, &raw mut dpi_y);
        let scale = dpi / 96.0;
        // 位圖對齊目標的像素格，貼回去時一個像素對一個像素，文字與直接繪製一樣銳利
        // 位移換算成 DIP 有誤差：差一點點就到整數像素時算作那個像素，每次更新才切在同一處
        let whole = |dip: f32| dip.mul_add(scale, PLACE_NUDGE).floor() / scale;
        let (left, top) = (whole(transform.M31), whole(transform.M32));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let px = |dip: f32| ((dip * scale).ceil() + 1.0).clamp(1.0, 8192.0) as u32;
        let size = (px(width * transform.M11), px(height * transform.M22));
        let mut bitmaps = [None, None];
        for (dark, slot) in bitmaps.iter_mut().enumerate() {
            if shadows[dark].is_some() {
                *slot = Some(layer.bitmap(dark, size, dpi)?);
            }
        }
        let list = layer
            .art
            .CreateCommandList()
            .map_err(|e| classify_dx_error("CreateCommandList", &e))?;

        let art = layer.art.clone();
        for (ink, bitmap) in layer.inks.iter().zip(&bitmaps) {
            if let Some(bitmap) = bitmap {
                ink.SetDpi(dpi, dpi);
                ink.SetTarget(bitmap);
                ink.BeginDraw();
                ink.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                ink.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                ink.SetTransform(&(transform * Matrix3x2::translation(-left, -top)));
                // 陰影取樣得到的範圍都要清掉；更外面的舊內容不會用到
                let near = layers.bounds.map(|b| (b, CONTACT_REACH));
                if let Some((b, by)) = near.or(layers.near.map(|b| (b, AIR_REACH))) {
                    let around = super::repaint::grow(b, by);
                    ink.PushAxisAlignedClip(&raw const around, D2D1_ANTIALIAS_MODE_ALIASED);
                    ink.Clear(None);
                    ink.PopAxisAlignedClip();
                } else {
                    ink.Clear(None);
                }
            }
        }
        art.SetDpi(dpi, dpi);
        art.SetTarget(&list);
        art.BeginDraw();
        art.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        art.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        art.SetTransform(&Matrix3x2::identity());

        // 沒有陰影的那種字直接畫在圖形裡：沒有開始繪製的文字層會讓文字無聲消失
        resources.inks = Some(std::array::from_fn(|dark| {
            if bitmaps[dark].is_some() {
                layer.inks[dark].clone()
            } else {
                art.clone()
            }
        }));
        let drawn = content(&art, resources);
        resources.ink = None;
        resources.inks = None;

        let mut ended = Ok(());
        for (ink, bitmap) in layer.inks.iter().zip(&bitmaps) {
            if bitmap.is_some() {
                ended = ended.and(ink.EndDraw(None, None));
                ink.SetTarget(None);
            }
        }
        let art_end = art.EndDraw(None, None);
        art.SetTarget(None);
        drawn?;
        ended.map_err(|e| classify_dx_error("EndDraw(text layer)", &e))?;
        art_end.map_err(|e| classify_dx_error("EndDraw(command list)", &e))?;
        list.Close()
            .map_err(|e| classify_dx_error("CommandList::Close", &e))?;

        // 陰影不超出卡片
        let card = layers.bounds.unwrap_or(D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: width,
            bottom: height,
        });
        let card = D2D_RECT_F {
            left: card.left + PLACE_NUDGE,
            top: card.top + PLACE_NUDGE,
            right: card.right + PLACE_NUDGE,
            bottom: card.bottom + PLACE_NUDGE,
        };
        ctx.PushAxisAlignedClip(&raw const card, D2D1_ANTIALIAS_MODE_ALIASED);
        ctx.SetTransform(&Matrix3x2::translation(left, top));
        let cast: Result<(), RenderError> = (|| {
            for (bitmap, shadow) in bitmaps.iter().zip(shadows) {
                if let (Some(bitmap), Some(shadow)) = (bitmap, shadow) {
                    if let Some(air) = shadow.air.as_ref().filter(|_| layers.air) {
                        cast(ctx, &layer.air, bitmap, air)?;
                    }
                    if layers.content {
                        cast(ctx, &layer.contact, bitmap, &shadow.contact)?;
                    }
                }
            }
            Ok(())
        })();
        ctx.PopAxisAlignedClip();
        if cast.is_ok() && layers.content && !resources.hide_content.get() {
            ctx.SetTransform(&raw const transform);
            ctx.DrawImage(
                &list,
                None,
                None,
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
            if layers.bounds.is_some() {
                ctx.PushAxisAlignedClip(&raw const card, D2D1_ANTIALIAS_MODE_ALIASED);
            }
            ctx.SetTransform(&Matrix3x2::translation(left, top));
            for bitmap in bitmaps.iter().flatten() {
                ctx.DrawBitmap(
                    bitmap,
                    None,
                    1.0,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    None,
                    None,
                );
            }
            if layers.bounds.is_some() {
                ctx.PopAxisAlignedClip();
            }
        }
        ctx.SetTransform(&raw const transform);
        cast?;
    }
    resources.text_layer = Some(layer);
    Ok(())
}

/// 對整個文字層投一層陰影。
///
/// # Safety
/// 同 [`draw`]。
unsafe fn cast(
    ctx: &ID2D1DeviceContext,
    effect: &ID2D1Effect,
    bitmap: &ID2D1Bitmap1,
    layer: &ShadowLayer,
) -> Result<(), RenderError> {
    set_value(
        effect,
        D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION.0,
        &layer.sigma.to_le_bytes(),
    )?;
    let c = layer.color;
    let color: Vec<u8> = [c.r, c.g, c.b, c.a]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    set_value(effect, D2D1_SHADOW_PROP_COLOR.0, &color)?;
    // SAFETY: 由呼叫端確保 `ctx` 有效；`bitmap` 已解除為繪製目標。
    unsafe {
        effect.SetInput(0, bitmap, true);
        let image = effect
            .GetOutput()
            .map_err(|e| classify_dx_error("GetOutput(text shadow)", &e))?;
        let offset = Vector2 {
            X: 0.0,
            Y: layer.dy,
        };
        ctx.DrawImage(
            &image,
            Some(&raw const offset),
            None,
            D2D1_INTERPOLATION_MODE_LINEAR,
            D2D1_COMPOSITE_MODE_SOURCE_OVER,
        );
    }
    Ok(())
}
