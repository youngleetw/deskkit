//! 提示底下的桌布裁切（`FP-110`）：從自模糊桌布快取裁出提示本體那一塊，以 Direct2D 飽和度效果
//! 降低飽和度，畫進一張小點陣圖。每則提示顯示時做一次（快取在 `ToastDrawCache`），之後每幀只畫這張
//! 點陣圖，不每幀套效果。

#![allow(unsafe_code)]

use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
    D2D1_COMPOSITE_MODE_SOURCE_COPY, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1Saturation, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_PROPERTY_TYPE_UNKNOWN, D2D1_SATURATION_PROP_SATURATION,
    ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::{Matrix3x2, Vector2};

use crate::RenderError;
use crate::device::classify_dx_error;
use crate::wallpaper::WallpaperBlurCache;

/// 降低飽和度的桌布裁切與它在自己座標中的來源矩形（整張點陣圖）。
pub(crate) struct DesaturatedCrop {
    /// 裁切後的點陣圖（96 DPI：1 DIP = 1 快取像素）
    pub bitmap: ID2D1Bitmap1,
    /// 點陣圖的完整範圍（`DrawBitmap` 的來源矩形）
    pub source: D2D_RECT_F,
}

/// 一則提示的桌布裁切快取：第一幀建立；建立失敗時記為 `Unavailable`，這則提示改畫原本的裁切，
/// 不每幀重試。
pub(crate) enum CachedCrop {
    /// 已建立
    Ready(DesaturatedCrop),
    /// 建立失敗
    Unavailable,
}

impl CachedCrop {
    /// 可用的裁切。
    pub(crate) const fn get(&self) -> Option<&DesaturatedCrop> {
        match self {
            Self::Ready(crop) => Some(crop),
            Self::Unavailable => None,
        }
    }
}

/// 從 `wallpaper` 裁出 `src`（模糊快取的像素座標）並以 `saturation` 降低飽和度。
///
/// 必須在**沒有推入任何圖層或裁切**時呼叫（暫時切換繪製目標）；繪製目標、轉換與 DPI 呼叫後還原。
///
/// # Errors
/// 建立點陣圖或效果失敗時回傳 [`RenderError`]（呼叫端退回直接畫原本的裁切）。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內，且沒有推入的圖層或裁切。
pub(crate) unsafe fn desaturated_crop(
    ctx: &ID2D1DeviceContext,
    wallpaper: &WallpaperBlurCache,
    src: D2D_RECT_F,
    saturation: f32,
) -> Result<DesaturatedCrop, RenderError> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let size = D2D_SIZE_U {
        width: (src.right - src.left).ceil().max(1.0) as u32,
        height: (src.bottom - src.top).ceil().max(1.0) as u32,
    };
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        ..Default::default()
    };
    // SAFETY: 呼叫端保證位於有效繪製區間且沒有推入圖層；繪製目標、轉換與 DPI 在函式結束前還原。
    unsafe {
        let bitmap = ctx
            .CreateBitmap(size, None, 0, &raw const props)
            .map_err(|e| classify_dx_error("CreateBitmap(toast crop)", &e))?;
        let effect = ctx
            .CreateEffect(&CLSID_D2D1Saturation)
            .map_err(|e| classify_dx_error("CreateEffect(Saturation)", &e))?;
        effect.SetInput(0, wallpaper.bitmap(), true);
        effect
            .SetValue(
                u32::try_from(D2D1_SATURATION_PROP_SATURATION.0).unwrap_or(0),
                D2D1_PROPERTY_TYPE_UNKNOWN,
                &saturation.clamp(0.0, 1.0).to_le_bytes(),
            )
            .map_err(|e| classify_dx_error("Saturation SetValue", &e))?;
        let output = effect
            .GetOutput()
            .map_err(|e| classify_dx_error("Saturation GetOutput", &e))?;
        let previous = ctx
            .GetTarget()
            .map_err(|e| classify_dx_error("GetTarget(toast crop)", &e))?;
        let mut transform = Matrix3x2::default();
        ctx.GetTransform(&raw mut transform);
        let (mut dpi_x, mut dpi_y) = (96.0, 96.0);
        ctx.GetDpi(&raw mut dpi_x, &raw mut dpi_y);
        ctx.SetTarget(&bitmap);
        ctx.SetDpi(96.0, 96.0);
        ctx.SetTransform(&Matrix3x2::identity());
        ctx.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        ctx.DrawImage(
            &output,
            Some(&Vector2 { X: 0.0, Y: 0.0 }),
            Some(&raw const src),
            D2D1_INTERPOLATION_MODE_LINEAR,
            D2D1_COMPOSITE_MODE_SOURCE_COPY,
        );
        ctx.SetTarget(&previous);
        ctx.SetDpi(dpi_x, dpi_y);
        ctx.SetTransform(&raw const transform);
        #[allow(clippy::cast_precision_loss)]
        let source = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: size.width as f32,
            bottom: size.height as f32,
        };
        Ok(DesaturatedCrop { bitmap, source })
    }
}
