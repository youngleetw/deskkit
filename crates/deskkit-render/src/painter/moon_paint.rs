//! 月亮的點陣圖：解開內建的月面照片、依月相打光（見 [`crate::moon_bake`]），結果留在快取裡。
//!
//! 同一個月相、大小與深淺色只算一次；月相每小時才換一次，平常重畫只是貼圖。

#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1, D2D1_INTERPOLATION_MODE_LINEAR,
    ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat8bppGray, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows_numerics::Matrix3x2;

use crate::RenderError;
use crate::device::classify_dx_error;
use crate::layout::DrawPrimitive;
use crate::moon_bake::{Ground, Surface, TEXTURE_SIDE, bake};

/// 月面照片（NASA CGI Moon Kit，來源與條款見 `docs/THIRD_PARTY_ASSETS.md`）。
const PHOTO: &[u8] = include_bytes!("../../assets/moon.jpg");
/// 小於這個邊長 (DIP) 時只畫乾淨的月相：月海在這個大小只會變成髒點。
const PHOTO_FROM_DIP: f32 = 24.0;
/// 6×4 一張卡片有 31 個月亮，換日時新舊兩份同時存在。
const MOST_MOONS: usize = 72;

/// 影響外觀的全部條件：`(像素, 月相的千分之幾, 傾角, 深淺, 有沒有照片)`。
type Key = (u16, u16, i16, Ground, bool);

/// 算好的月亮，最舊的在前。
#[derive(Default)]
pub(super) struct MoonCache {
    entries: VecDeque<(Key, ID2D1Bitmap1)>,
}

/// 第一次畫月亮時解開照片；解不開時退回沒有照片的月相。
fn surface() -> Option<&'static Surface> {
    static SURFACE: OnceLock<Option<Surface>> = OnceLock::new();
    SURFACE
        .get_or_init(|| match decode() {
            Ok(gray) => Surface::new(&gray),
            Err(error) => {
                tracing::warn!(%error, "月面照片無法解開，改畫簡單的月相");
                None
            }
        })
        .as_ref()
}

fn decode() -> windows::core::Result<Vec<u8>> {
    let side = TEXTURE_SIDE;
    let mut gray = vec![0_u8; side * side * 2];
    // SAFETY: 標準 WIC 記憶體解碼；`PHOTO` 是靜態資料，活得比解碼器久。緩衝區大小與一列的位元組數
    // 相符，尺寸不對的照片由 `CopyPixels` 回報錯誤。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_ALL)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromMemory(PHOTO)?;
        let decoder =
            wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        let converter = wic.CreateFormatConverter()?;
        converter.Initialize(
            &decoder.GetFrame(0)?,
            &GUID_WICPixelFormat8bppGray,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        converter.CopyPixels(
            std::ptr::null(),
            u32::try_from(side).unwrap_or(0),
            &mut gray,
        )?;
    }
    Ok(gray)
}

impl MoonCache {
    /// 在 `p` 的中央畫出月亮。
    ///
    /// # Safety
    /// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
    pub(super) unsafe fn draw(
        &mut self,
        ctx: &ID2D1DeviceContext,
        p: &DrawPrimitive,
        (phase, tilt_deg): (f32, f32),
        ground: Ground,
    ) -> Result<(), RenderError> {
        let side = p.width.min(p.height);
        let (mut dpi_x, mut dpi_y) = (96.0_f32, 96.0_f32);
        let mut transform = Matrix3x2::identity();
        // SAFETY: 由呼叫端保證 `ctx` 有效；輸出指標皆為區域變數。
        unsafe {
            ctx.GetDpi(&raw mut dpi_x, &raw mut dpi_y);
            ctx.GetTransform(&raw mut transform);
        }
        let scale = (transform.M11.hypot(transform.M12) * dpi_x / 96.0).clamp(0.5, 8.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let key: Key = (
            (side * scale).round().clamp(8.0, 1_024.0) as u16,
            (phase.rem_euclid(1.0) * 1_000.0).round() as u16,
            tilt_deg.rem_euclid(360.0).round() as i16,
            ground,
            side >= PHOTO_FROM_DIP,
        );
        let bitmap = if let Some((_, bitmap)) = self.entries.iter().find(|(at, _)| *at == key) {
            bitmap.clone()
        } else {
            // SAFETY: 由呼叫端保證 `ctx` 有效。
            let bitmap = unsafe { upload(ctx, key)? };
            if self.entries.len() >= MOST_MOONS {
                self.entries.pop_front();
            }
            self.entries.push_back((key, bitmap.clone()));
            bitmap
        };
        let (x, y) = (p.x + (p.width - side) * 0.5, p.y + (p.height - side) * 0.5);
        let rect = D2D_RECT_F {
            left: x,
            top: y,
            right: x + side,
            bottom: y + side,
        };
        // SAFETY: 由呼叫端保證位於繪製區間內；點陣圖由同一個裝置建立。
        unsafe {
            ctx.DrawBitmap(
                &bitmap,
                Some(&raw const rect),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
        Ok(())
    }
}

/// 打光並上傳成 GPU 點陣圖。
///
/// # Safety
/// `ctx` 必須是有效的裝置內容。
unsafe fn upload(
    ctx: &ID2D1DeviceContext,
    (side, phase, tilt, ground, photo): Key,
) -> Result<ID2D1Bitmap1, RenderError> {
    let surface = if photo { surface() } else { None };
    let phase = f32::from(phase) / 1_000.0;
    let pixels = bake(surface, usize::from(side), phase, f32::from(tilt), ground);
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
    let extent = D2D_SIZE_U {
        width: u32::from(side),
        height: u32::from(side),
    };
    // SAFETY: `bake` 傳回 `side × side × 4` 個位元組，`pitch` 為一列的位元組數；Direct2D 只在呼叫期間讀取。
    unsafe {
        ctx.CreateBitmap(
            extent,
            Some(pixels.as_ptr().cast()),
            u32::from(side) * 4,
            &raw const props,
        )
    }
    .map_err(|e| classify_dx_error("CreateBitmap(moon)", &e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 內建的照片解得開，亮度也對：靜海比第谷坑附近的高地暗。
    #[test]
    fn the_built_in_photo_decodes() {
        let gray = decode().expect("月面照片");
        let at = |x: usize, y: usize| gray[y * TEXTURE_SIDE + x];
        assert!(
            at(395, 210) + 40 < at(215, 440),
            "{} {}",
            at(395, 210),
            at(215, 440)
        );
        assert!(Surface::new(&gray).is_some());
    }
}
