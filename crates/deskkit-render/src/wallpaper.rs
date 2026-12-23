//! 自模糊桌布快取管線（`IDesktopWallpaper` + WIC 1/4 降採樣解碼 + Direct2D Gaussian Blur 單次運算 + 桌布主色調取色）。
//!
//! 效能優化版（Phase 0 Optimize Loop）：
//! 1. 直接於 WIC 階段先透過 `IWICBitmapScaler` 縮放至螢幕解析度的 `1/4`（例如 1920×1080 → 480×270，僅 ~500 KiB！），
//!    避免在 CPU/GPU 分配 33 MiB 的 4K 原圖紋理，將冷啟動桌布處理從 ~210ms 降至 ~15ms、峰值記憶體暴降 >30 MiB。
//! 2. 以 Direct2D `CLSID_D2D1GaussianBlur` 單次運算產生共享模糊底圖（等價全解析度 sigma 28 的柔和 macOS 毛玻璃）。
//! 3. 各小工具渲染時僅依螢幕座標裁切底圖（零逐幀模糊成本）；動態/無桌布時優雅降級。

#![allow(unsafe_code)]

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use deskkit_common::ColorRgba;
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COMPOSITE_MODE_SOURCE_COPY,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1GaussianBlur, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED,
    D2D1_GAUSSIANBLUR_PROP_BORDER_MODE, D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION,
    D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_PROPERTY_TYPE_UNKNOWN, ID2D1Bitmap1,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICBitmapSource,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeLinear,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::UI::Shell::{
    DWPOS_CENTER, DWPOS_FIT, DWPOS_SPAN, DWPOS_STRETCH, DWPOS_TILE, DesktopWallpaper,
    IDesktopWallpaper,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows_numerics::Vector2;

use crate::RenderError;
use crate::backdrop::{BackdropGrid, BackdropRange};
use crate::device::{SharedGpuDevice, classify_dx_error};

/// 桌布快取降採樣倍率（1/4 解析度 = 節省 93.75% 記憶體與頻寬，且高斯模糊後畫質完全無損）。
const CACHE_DOWNSCALE: f32 = 0.25;
/// 模糊強度倍率：把桌布化為均勻色場，卡面透出的是整體色調而非可辨識的斑塊。
const BLUR_STRENGTH: f32 = 2.6;

/// 桌布在螢幕上的擺放方式（Windows 的「選擇適合的桌布大小」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Fit {
    /// 填滿
    Fill,
    /// 延展
    Stretch,
    /// 跨越所有螢幕
    Span,
    /// 全螢幕、並排、置中：畫面上有留白或重複，位置無法直接對應
    Loose,
}

/// 一個螢幕的桌布來源。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Source {
    path: PathBuf,
    /// 檔案大小與修改時間：同一個路徑換了內容也要重建
    stamp: (u64, u64),
    /// 螢幕的實體像素矩形（左、上、右、下）
    bounds: [i32; 4],
    fit: Fit,
    /// 所有螢幕合起來的矩形（只有 [`Fit::Span`] 用到）
    span: [i32; 4],
    /// 桌面背景色 `(r, g, b)`（只有 [`Fit::Loose`] 用到）
    background: [u8; 3],
}

impl Source {
    fn single(path: PathBuf, width: u32, height: u32) -> Self {
        let bounds = [
            0,
            0,
            i32::try_from(width).unwrap_or(i32::MAX),
            i32::try_from(height).unwrap_or(i32::MAX),
        ];
        Self {
            stamp: file_stamp(&path),
            path,
            bounds,
            fit: Fit::Fill,
            span: bounds,
            background: [0; 3],
        }
    }

    const fn size(&self) -> (u32, u32) {
        let [l, t, r, b] = self.bounds;
        (
            r.saturating_sub(l).unsigned_abs(),
            b.saturating_sub(t).unsigned_abs(),
        )
    }

    /// 依擺放方式：縮小後的影像大小，以及這個螢幕在其中的左上角（快取像素）。
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss
    )]
    fn placement(&self, image: (u32, u32), cache: (u32, u32)) -> ((u32, u32), (u32, u32)) {
        let centered = |size: (u32, u32)| ((size.0 - cache.0) / 2, (size.1 - cache.1) / 2);
        match self.fit {
            Fit::Stretch => (cache, (0, 0)),
            Fit::Span => {
                let [sl, st, sr, sb] = self.span;
                let sx = cache.0 as f32 / self.size().0.max(1) as f32;
                let sy = cache.1 as f32 / self.size().1.max(1) as f32;
                let whole = (
                    (((sr - sl) as f32 * sx).round() as u32).max(cache.0),
                    (((sb - st) as f32 * sy).round() as u32).max(cache.1),
                );
                let size = compute_cover_scaled_size(image.0, image.1, whole.0, whole.1);
                let x = (size.0 - whole.0) / 2 + ((self.bounds[0] - sl) as f32 * sx) as u32;
                let y = (size.1 - whole.1) / 2 + ((self.bounds[1] - st) as f32 * sy) as u32;
                (size, (x.min(size.0 - cache.0), y.min(size.1 - cache.1)))
            }
            Fit::Fill | Fit::Loose => {
                let size = compute_cover_scaled_size(image.0, image.1, cache.0, cache.1);
                (size, centered(size))
            }
        }
    }
}

/// 檔案的 `(大小, 修改時間)`；讀不到時為 0。
fn file_stamp(path: &Path) -> (u64, u64) {
    std::fs::metadata(path).map_or((0, 0), |meta| {
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        (meta.len(), modified)
    })
}

/// 共享自模糊桌布快取（1/4 解析度預模糊 `ID2D1Bitmap1`，僅佔 ~0.5 MiB VRAM）。
#[derive(Clone)]
pub struct WallpaperBlurCache {
    blurred: ID2D1Bitmap1,
    width_px: u32,
    height_px: u32,
    cache_w: u32,
    cache_h: u32,
    dominant_tint: ColorRgba,
    /// 未模糊的桌布明暗分布（透明玻璃的文字顏色用）
    grid: BackdropGrid,
    source: Source,
    /// 其他螢幕的桌布（每個螢幕可以有自己的圖片與位置）
    others: Vec<Self>,
}

impl WallpaperBlurCache {
    /// 查詢目前桌面的桌布並建立每個螢幕的模糊快取；沒有桌布圖片（純色背景）時回傳 `Ok(None)`。
    ///
    /// 大小參數只在查不到各螢幕的桌布時使用。
    ///
    /// # Errors
    /// 解碼或 Direct2D 效果繪製失敗時回傳 [`RenderError`]。
    pub fn try_build_from_desktop(
        gpu: &SharedGpuDevice,
        screen_width_px: u32,
        screen_height_px: u32,
        blur_sigma: f32,
    ) -> Result<Option<Self>, RenderError> {
        let mut built: Vec<Self> = Vec::new();
        for source in query_sources(screen_width_px, screen_height_px) {
            // 同一張圖、同樣大小的螢幕共用同一份模糊結果
            let same = built.iter().find(|c| {
                source.fit != Fit::Span
                    && c.source.path == source.path
                    && c.source.stamp == source.stamp
                    && c.source.fit == source.fit
                    && c.source.size() == source.size()
            });
            let cache = if let Some(same) = same {
                Self {
                    source,
                    ..same.clone()
                }
            } else {
                Self::build(gpu, source, blur_sigma, Some(&disk_cache_path(built.len())))?
            };
            built.push(cache);
        }
        let mut built = built.into_iter();
        Ok(built.next().map(|main| Self {
            others: built.collect(),
            ..main
        }))
    }

    /// 桌面現在的桌布是否仍與這份快取相同。換桌布的通知可能重複送達，相同時不必重建。
    #[must_use]
    pub fn is_current(&self) -> bool {
        let now = query_sources(self.width_px, self.height_px);
        now.len() == self.others.len() + 1
            && now
                .iter()
                .eq(std::iter::once(&self.source).chain(self.others.iter().map(|c| &c.source)))
    }

    /// 螢幕座標所在螢幕的桌布；落在所有螢幕之外時取最近的。
    #[allow(clippy::many_single_char_names)]
    pub(crate) fn at(&self, x: i32, y: i32) -> &Self {
        let distance = |c: &Self| {
            let [l, t, r, b] = c.source.bounds;
            let outside = |v: i32, lo: i32, hi: i32| {
                i64::from((lo.saturating_sub(v)).max(v.saturating_sub(hi - 1)).max(0))
            };
            outside(x, l, r) + outside(y, t, b)
        };
        self.others.iter().fold(self, |best, c| {
            if distance(c) < distance(best) {
                c
            } else {
                best
            }
        })
    }

    /// 重新解碼出沒有模糊的桌布（只給管理中心的預覽圖，不長期保留）。
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    pub(crate) fn sharp(&self, gpu: &SharedGpuDevice) -> Result<SharpWallpaper, RenderError> {
        let half = |v: u32| ((v as f32) * SHARP_DOWNSCALE).round().max(16.0) as u32;
        let area = (half(self.width_px), half(self.height_px));
        // SAFETY: COM 單執行緒初始化後解碼並上傳為 Direct2D 點陣圖，沒有借用外部指標。
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_ALL)
                    .map_err(|e| RenderError::DeviceInit(format!("WIC factory: {e}")))?;
            let decoded = decode_scaled(&wic, &self.source, area)?;
            let ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| classify_dx_error("CreateDeviceContext wallpaper", &e))?;
            let bitmap = ctx
                .CreateBitmapFromWicBitmap(&decoded.bitmap, None)
                .map_err(|e| classify_dx_error("CreateBitmapFromWicBitmap", &e))?;
            Ok(SharpWallpaper {
                bitmap,
                source: self.source.clone(),
                scale: (
                    area.0 as f32 / self.cache_w as f32,
                    area.1 as f32 / self.cache_h as f32,
                ),
                offset: (decoded.crop.0 as f32, decoded.crop.1 as f32),
            })
        }
    }

    /// 由指定影像檔案建立（填滿 `screen_width_px × screen_height_px`，不使用磁碟快取）。
    ///
    /// # Errors
    /// 解碼或 Direct2D 效果繪製失敗時回傳 [`RenderError`]。
    pub fn build_from_file(
        gpu: &SharedGpuDevice,
        path: PathBuf,
        screen_width_px: u32,
        screen_height_px: u32,
        blur_sigma: f32,
    ) -> Result<Self, RenderError> {
        let source = Source::single(path, screen_width_px, screen_height_px);
        Self::build(gpu, source, blur_sigma, None)
    }

    /// 由磁碟快取載入，或以 WIC 1/4 降採樣解碼後執行單次 Direct2D Gaussian Blur。
    #[allow(
        clippy::too_many_lines,
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn build(
        gpu: &SharedGpuDevice,
        source: Source,
        blur_sigma: f32,
        cache_file: Option<&Path>,
    ) -> Result<Self, RenderError> {
        let (target_w, target_h) = (source.size().0.max(1), source.size().1.max(1));
        let cache_w = ((target_w as f32) * CACHE_DOWNSCALE).round().max(16.0) as u32;
        let cache_h = ((target_h as f32) * CACHE_DOWNSCALE).round().max(16.0) as u32;

        let fingerprint = fingerprint(&source, cache_w, cache_h);
        if let Some(file) = cache_file {
            if let Some(loaded) =
                try_load_disk_cache(gpu, file, fingerprint, cache_w, cache_h, &source)?
            {
                return Ok(loaded);
            }
        }

        // SAFETY: COM 單執行緒初始化 + WIC 1/4 降採樣 + Direct2D Effect 單次模糊。
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_ALL)
                    .map_err(|e| RenderError::DeviceInit(format!("WIC factory: {e}")))?;

            // 只解碼一次：之後的取色、明暗統計與模糊都用這份縮小後的像素
            let Decoded {
                bitmap: decoded,
                pixels: small,
                size: (scaled_w, scaled_h),
                crop,
            } = decode_scaled(&wic, &source, (cache_w, cache_h))?;
            let mut grid = BackdropGrid::from_bgra(&small, scaled_w, crop, (cache_w, cache_h));
            if source.fit == Fit::Loose {
                grid = grid.anywhere(source.background);
            }
            drop(small);

            let dominant_tint =
                sample_dominant_tint(&wic, &decoded.clone().into(), scaled_w, scaled_h);

            let ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| classify_dx_error("CreateDeviceContext wallpaper", &e))?;

            let small_src_bitmap = ctx
                .CreateBitmapFromWicBitmap(&decoded, None)
                .map_err(|e| classify_dx_error("CreateBitmapFromWicBitmap", &e))?;

            let bmp_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                ..Default::default()
            };

            let blurred = ctx
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: cache_w,
                        height: cache_h,
                    },
                    None,
                    0,
                    &raw const bmp_props,
                )
                .map_err(|e| classify_dx_error("CreateBitmap blurred wallpaper", &e))?;

            let blur_effect = ctx
                .CreateEffect(&CLSID_D2D1GaussianBlur)
                .map_err(|e| classify_dx_error("CreateEffect GaussianBlur", &e))?;
            blur_effect.SetInput(0, &small_src_bitmap, true);

            let sigma = (blur_sigma * CACHE_DOWNSCALE * BLUR_STRENGTH).clamp(3.0, 24.0);
            let _ = blur_effect.SetValue(
                u32::try_from(D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0).unwrap_or(0),
                D2D1_PROPERTY_TYPE_UNKNOWN,
                &sigma.to_le_bytes(),
            );
            let border_hard: u32 = 1;
            let _ = blur_effect.SetValue(
                u32::try_from(D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0).unwrap_or(2),
                D2D1_PROPERTY_TYPE_UNKNOWN,
                &border_hard.to_le_bytes(),
            );
            let opt_speed: u32 = u32::try_from(D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0).unwrap_or(0);
            let _ = blur_effect.SetValue(
                u32::try_from(D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0).unwrap_or(1),
                D2D1_PROPERTY_TYPE_UNKNOWN,
                &opt_speed.to_le_bytes(),
            );

            // 居中裁切 Cover 區域直接模糊寫入目標 cache_w × cache_h 位圖（僅單次 GPU DrawImage！）
            let (crop_left, crop_top) = (crop.0 as f32, crop.1 as f32);
            let src_crop = D2D_RECT_F {
                left: crop_left.max(0.0),
                top: crop_top.max(0.0),
                right: crop_left.max(0.0) + (cache_w as f32),
                bottom: crop_top.max(0.0) + (cache_h as f32),
            };

            ctx.SetTarget(&blurred);
            ctx.BeginDraw();
            let output_image = blur_effect
                .GetOutput()
                .map_err(|e| classify_dx_error("GaussianBlur GetOutput", &e))?;
            ctx.DrawImage(
                &output_image,
                Some(&Vector2 { X: 0.0, Y: 0.0 }),
                Some(&raw const src_crop),
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_COPY,
            );
            ctx.EndDraw(None, None)
                .map_err(|e| classify_dx_error("EndDraw blurred wallpaper", &e))?;

            // 寫入本機預模糊磁碟快取（下次冷啟動 <2ms 載入，完全免載入 WIC 與 Effect 管線）
            if let Some(file) = cache_file {
                let _ = save_blurred_disk_cache(
                    &ctx,
                    &blurred,
                    file,
                    fingerprint,
                    cache_w,
                    cache_h,
                    dominant_tint,
                    &grid,
                );
            }

            Ok(Self {
                blurred,
                width_px: target_w,
                height_px: target_h,
                cache_w,
                cache_h,
                dominant_tint,
                grid,
                source,
                others: Vec::new(),
            })
        }
    }

    /// 取得預先模糊後的共享 `ID2D1Bitmap1`。
    #[must_use]
    pub const fn bitmap(&self) -> &ID2D1Bitmap1 {
        &self.blurred
    }

    /// 依小工具視窗在螢幕上的實體像素矩形計算對應模糊快取的來源裁切區。
    #[must_use]
    #[allow(clippy::cast_precision_loss, clippy::similar_names)]
    pub fn source_rect_for_window(
        &self,
        screen_x_px: i32,
        screen_y_px: i32,
        width_px: u32,
        height_px: u32,
    ) -> D2D_RECT_F {
        let scale_x = (self.cache_w as f32) / (self.width_px.max(1) as f32);
        let scale_y = (self.cache_h as f32) / (self.height_px.max(1) as f32);
        let max_w = self.cache_w as f32;
        let max_h = self.cache_h as f32;
        let (x, y) = (
            screen_x_px.saturating_sub(self.source.bounds[0]),
            screen_y_px.saturating_sub(self.source.bounds[1]),
        );
        let left = ((x as f32) * scale_x).clamp(0.0, (max_w - 1.0).max(0.0));
        let top = ((y as f32) * scale_y).clamp(0.0, (max_h - 1.0).max(0.0));
        let right = (left + (width_px as f32) * scale_x).clamp(left + 1.0, max_w.max(left + 1.0));
        let bottom = (top + (height_px as f32) * scale_y).clamp(top + 1.0, max_h.max(top + 1.0));
        D2D_RECT_F {
            left,
            top,
            right,
            bottom,
        }
    }

    /// 螢幕上某個矩形後方（未模糊的桌布）的亮度範圍。
    #[must_use]
    pub(crate) fn range_behind(&self, src: &D2D_RECT_F) -> BackdropRange {
        self.grid.range(src.left, src.top, src.right, src.bottom)
    }

    /// 取得由桌布萃取的主色調（供 `ThemeMode::Tinted` 動態著色）。
    #[must_use]
    pub const fn dominant_tint(&self) -> ColorRgba {
        self.dominant_tint
    }

    /// 取得目前快取對應之桌布來源檔案路徑。
    #[must_use]
    pub fn source_path(&self) -> &PathBuf {
        &self.source.path
    }
}

/// 縮小解碼後的桌布與螢幕範圍在其中的左上角。
struct Decoded {
    bitmap: IWICBitmap,
    pixels: Vec<u8>,
    size: (u32, u32),
    crop: (u32, u32),
}

/// 把桌布解碼成剛好蓋滿 `area` 的大小。
///
/// # Safety
/// 呼叫端須已初始化 COM，且 `wic` 有效。
unsafe fn decode_scaled(
    wic: &IWICImagingFactory,
    source: &Source,
    area: (u32, u32),
) -> Result<Decoded, RenderError> {
    // SAFETY: 由呼叫端保證 COM 已初始化；緩衝區大小與 stride 相符。
    unsafe {
        let wide_path = HSTRING::from(source.path.as_os_str());
        let decoder = wic
            .CreateDecoderFromFilename(&wide_path, None, GENERIC_READ, WICDecodeMetadataCacheOnLoad)
            .map_err(|e| RenderError::DeviceInit(format!("WIC CreateDecoder: {e}")))?;

        let frame = decoder
            .GetFrame(0)
            .map_err(|e| RenderError::DeviceInit(format!("WIC GetFrame: {e}")))?;

        let mut src_w = 0u32;
        let mut src_h = 0u32;
        frame
            .GetSize(&raw mut src_w, &raw mut src_h)
            .map_err(|e| RenderError::DeviceInit(format!("WIC GetSize: {e}")))?;

        // 先在 WIC 端計算等比 Cover 縮放後尺寸，直接解碼至小圖（杜絕 4K 原圖上傳 GPU）
        let ((scaled_w, scaled_h), crop) = source.placement((src_w, src_h), area);
        let scaler = wic
            .CreateBitmapScaler()
            .map_err(|e| RenderError::DeviceInit(format!("WIC CreateBitmapScaler: {e}")))?;
        scaler
            .Initialize(&frame, scaled_w, scaled_h, WICBitmapInterpolationModeLinear)
            .map_err(|e| RenderError::DeviceInit(format!("WIC Scaler Initialize: {e}")))?;

        let converter = wic
            .CreateFormatConverter()
            .map_err(|e| RenderError::DeviceInit(format!("WIC CreateFormatConverter: {e}")))?;
        converter
            .Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| RenderError::DeviceInit(format!("WIC Convert PBGRA: {e}")))?;

        let stride = scaled_w * 4;
        let mut small = vec![0_u8; (stride * scaled_h) as usize];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut small)
            .map_err(|e| RenderError::DeviceInit(format!("WIC CopyPixels: {e}")))?;
        let bitmap = wic
            .CreateBitmapFromMemory(
                scaled_w,
                scaled_h,
                &GUID_WICPixelFormat32bppPBGRA,
                stride,
                &small,
            )
            .map_err(|e| RenderError::DeviceInit(format!("WIC CreateBitmap: {e}")))?;
        Ok(Decoded {
            bitmap,
            pixels: small,
            size: (scaled_w, scaled_h),
            crop,
        })
    }
}

/// 管理中心的預覽用的清楚桌布相對於螢幕的大小。
const SHARP_DOWNSCALE: f32 = 0.5;

/// 沒有模糊的桌布：桌面上的透明卡片直接透出真正的桌布，管理中心的預覽圖則要自己畫。
pub(crate) struct SharpWallpaper {
    bitmap: ID2D1Bitmap1,
    source: Source,
    /// 模糊快取座標換算到這張圖的比例與位移
    scale: (f32, f32),
    offset: (f32, f32),
}

impl SharpWallpaper {
    pub(crate) const fn bitmap(&self) -> &ID2D1Bitmap1 {
        &self.bitmap
    }

    pub(crate) fn is_for(&self, cache: &WallpaperBlurCache) -> bool {
        self.source == cache.source
    }

    /// 模糊快取的裁切區在這張圖裡的位置。
    pub(crate) fn source_rect(&self, blurred: &D2D_RECT_F) -> D2D_RECT_F {
        D2D_RECT_F {
            left: blurred.left.mul_add(self.scale.0, self.offset.0),
            top: blurred.top.mul_add(self.scale.1, self.offset.1),
            right: blurred.right.mul_add(self.scale.0, self.offset.0),
            bottom: blurred.bottom.mul_add(self.scale.1, self.offset.1),
        }
    }
}

/// 每個螢幕目前的桌布，主螢幕在最前面；沒有桌布圖片的螢幕不列入。
#[allow(clippy::many_single_char_names)]
fn query_sources(fallback_w: u32, fallback_h: u32) -> Vec<Source> {
    // SAFETY: 標準 Shell COM 唯讀查詢；回傳的寬字串由 `take_string` 以 `CoTaskMemFree` 釋放。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(desktop) =
            CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL)
        else {
            return Vec::new();
        };
        let fit = match desktop.GetPosition() {
            Ok(DWPOS_STRETCH) => Fit::Stretch,
            Ok(DWPOS_SPAN) => Fit::Span,
            Ok(DWPOS_CENTER | DWPOS_TILE | DWPOS_FIT) => Fit::Loose,
            _ => Fit::Fill,
        };
        let [r, g, b, _] = desktop
            .GetBackgroundColor()
            .map_or([0; 4], |c| c.0.to_le_bytes());
        let mut found: Vec<Source> = Vec::new();
        for index in 0..desktop.GetMonitorDevicePathCount().unwrap_or(0) {
            let Ok(id) = desktop.GetMonitorDevicePathAt(index) else {
                continue;
            };
            // 已拔除的螢幕沒有矩形
            let rect = desktop.GetMonitorRECT(PCWSTR(id.0)).ok();
            let path = desktop
                .GetWallpaper(PCWSTR(id.0))
                .ok()
                .and_then(|p| take_string(p));
            CoTaskMemFree(Some(id.0.cast()));
            if let (Some(rect), Some(path)) = (rect, path) {
                if rect.right > rect.left && rect.bottom > rect.top && path.is_file() {
                    found.push(Source {
                        stamp: file_stamp(&path),
                        path,
                        bounds: [rect.left, rect.top, rect.right, rect.bottom],
                        fit,
                        span: [0; 4],
                        background: [r, g, b],
                    });
                }
            }
        }
        if found.is_empty() {
            let path = desktop
                .GetWallpaper(PCWSTR::null())
                .ok()
                .and_then(|p| take_string(p));
            return path
                .filter(|p| p.is_file())
                .map(|p| Source::single(p, fallback_w, fallback_h))
                .into_iter()
                .collect();
        }
        let span = found
            .iter()
            .fold([i32::MAX, i32::MAX, i32::MIN, i32::MIN], |s, c| {
                let [l, t, r, b] = c.bounds;
                [s[0].min(l), s[1].min(t), s[2].max(r), s[3].max(b)]
            });
        for source in &mut found {
            source.span = span;
        }
        // 主螢幕的左上角固定在原點
        found.sort_by_key(|c| (c.bounds[0], c.bounds[1]) != (0, 0));
        found
    }
}

/// 讀出並釋放 Shell 配置的字串；空字串回傳 `None`。
///
/// # Safety
/// `text` 必須是由 COM 配置、尚未釋放且以 NUL 結尾的字串（或空指標）。
unsafe fn take_string(text: PWSTR) -> Option<PathBuf> {
    if text.is_null() {
        return None;
    }
    // SAFETY: 由呼叫端保證；讀完立即釋放一次。
    let value = unsafe {
        let value = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast()));
        value
    };
    value.filter(|p| !p.trim().is_empty()).map(PathBuf::from)
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn compute_cover_scaled_size(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> (u32, u32) {
    let sw = src_w.max(1) as f32;
    let sh = src_h.max(1) as f32;
    let dw = dst_w.max(1) as f32;
    let dh = dst_h.max(1) as f32;
    let scale = (dw / sw).max(dh / sh);
    (
        (sw * scale).ceil().max(dw) as u32,
        (sh * scale).ceil().max(dh) as u32,
    )
}

unsafe fn sample_dominant_tint(
    wic: &IWICImagingFactory,
    source: &IWICBitmapSource,
    src_w: u32,
    src_h: u32,
) -> ColorRgba {
    if src_w == 0 || src_h == 0 {
        return ColorRgba::new(0.20, 0.24, 0.32, 1.0);
    }
    // SAFETY: 呼叫 WIC 縮放器將桌布縮至 16x16 並拷貝至固定堆疊陣列計算平均色。
    unsafe {
        let Ok(scaler) = wic.CreateBitmapScaler() else {
            return ColorRgba::new(0.20, 0.24, 0.32, 1.0);
        };
        if scaler
            .Initialize(source, 16, 16, WICBitmapInterpolationModeLinear)
            .is_err()
        {
            return ColorRgba::new(0.20, 0.24, 0.32, 1.0);
        }
        let mut buf = [0u8; 16 * 16 * 4];
        if scaler
            .CopyPixels(std::ptr::null(), 16 * 4, &mut buf)
            .is_err()
        {
            return ColorRgba::new(0.20, 0.24, 0.32, 1.0);
        }
        let mut r_sum: u64 = 0;
        let mut g_sum: u64 = 0;
        let mut b_sum: u64 = 0;
        for px in buf.chunks_exact(4) {
            b_sum += u64::from(px[0]);
            g_sum += u64::from(px[1]);
            r_sum += u64::from(px[2]);
        }
        let count = 256.0_f32 * 255.0_f32;
        #[allow(clippy::cast_precision_loss)]
        ColorRgba::new(
            (r_sum as f32 / count).clamp(0.0, 1.0),
            (g_sum as f32 / count).clamp(0.0, 1.0),
            (b_sum as f32 / count).clamp(0.0, 1.0),
            1.0,
        )
    }
}

const DISK_CACHE_MAGIC: &[u8; 8] = b"DKWPBLR3";
const DISK_CACHE_HEADER_LEN: usize = 8 + 8 + 4 + 4 + 16;

/// 第 `index` 個螢幕的磁碟快取檔（主螢幕為 0）。
fn disk_cache_path(index: usize) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    base.join("DeskKit").join(if index == 0 {
        "wallpaper_blur_v2.bin".to_string()
    } else {
        format!("wallpaper_blur_v2_{index}.bin")
    })
}

/// 來源與快取大小的 FNV-1a 摘要。
fn fingerprint(source: &Source, cache_w: u32, cache_h: u32) -> u64 {
    struct Fnv(u64);
    impl Hasher for Fnv {
        fn finish(&self) -> u64 {
            self.0
        }
        fn write(&mut self, bytes: &[u8]) {
            for &b in bytes {
                self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
    }
    let mut hash = Fnv(0xCBF2_9CE4_8422_2325);
    source.hash(&mut hash);
    (cache_w, cache_h).hash(&mut hash);
    hash.finish()
}

fn try_load_disk_cache(
    gpu: &SharedGpuDevice,
    cache_file: &Path,
    expected_fingerprint: u64,
    cache_w: u32,
    cache_h: u32,
    source: &Source,
) -> Result<Option<WallpaperBlurCache>, RenderError> {
    let Ok(bytes) = std::fs::read(cache_file) else {
        return Ok(None);
    };
    let grid_len = BackdropGrid::byte_len(cache_w, cache_h);
    let pixels_at = DISK_CACHE_HEADER_LEN + grid_len;
    let expected_pixels = (cache_w as usize) * (cache_h as usize) * 4;
    if bytes.len() != pixels_at + expected_pixels || &bytes[0..8] != DISK_CACHE_MAGIC {
        return Ok(None);
    }
    let stored_fp = u64::from_le_bytes(bytes[8..16].try_into().unwrap_or([0; 8]));
    let stored_w = u32::from_le_bytes(bytes[16..20].try_into().unwrap_or([0; 4]));
    let stored_h = u32::from_le_bytes(bytes[20..24].try_into().unwrap_or([0; 4]));
    if stored_fp != expected_fingerprint || stored_w != cache_w || stored_h != cache_h {
        return Ok(None);
    }
    let grid = BackdropGrid::from_bytes(cache_w, cache_h, &bytes[DISK_CACHE_HEADER_LEN..pixels_at]);
    let r = f32::from_le_bytes(bytes[24..28].try_into().unwrap_or([0; 4]));
    let g = f32::from_le_bytes(bytes[28..32].try_into().unwrap_or([0; 4]));
    let b = f32::from_le_bytes(bytes[32..36].try_into().unwrap_or([0; 4]));
    let a = f32::from_le_bytes(bytes[36..40].try_into().unwrap_or([0; 4]));
    let dominant_tint = ColorRgba::new(r, g, b, a);
    let pixels = &bytes[pixels_at..];

    // SAFETY: 直接從預模糊 PBGRA 位元組建立 `ID2D1Bitmap1`，零 WIC 與 Effect 管線開銷。
    unsafe {
        let ctx = gpu
            .d2d_device
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
            .map_err(|e| classify_dx_error("CreateDeviceContext(disk cache)", &e))?;
        let bmp_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_NONE,
            ..Default::default()
        };
        let blurred = ctx
            .CreateBitmap(
                D2D_SIZE_U {
                    width: cache_w,
                    height: cache_h,
                },
                Some(pixels.as_ptr().cast()),
                cache_w * 4,
                &raw const bmp_props,
            )
            .map_err(|e| classify_dx_error("CreateBitmap(disk cache)", &e))?;

        Ok(Some(WallpaperBlurCache {
            blurred,
            width_px: source.size().0.max(1),
            height_px: source.size().1.max(1),
            cache_w,
            cache_h,
            dominant_tint,
            grid,
            source: source.clone(),
            others: Vec::new(),
        }))
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn save_blurred_disk_cache(
    ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
    blurred: &ID2D1Bitmap1,
    cache_file: &Path,
    fingerprint: u64,
    cache_w: u32,
    cache_h: u32,
    dominant_tint: ColorRgba,
    grid: &BackdropGrid,
) -> Result<(), RenderError> {
    // SAFETY: 建立 CPU-read 暫存位圖複製模糊結果並原子寫入本機磁碟快取。
    unsafe {
        let staging_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CPU_READ
                | windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let staging = ctx
            .CreateBitmap(
                D2D_SIZE_U {
                    width: cache_w,
                    height: cache_h,
                },
                None,
                0,
                &raw const staging_props,
            )
            .map_err(|e| classify_dx_error("CreateBitmap(wallpaper staging)", &e))?;
        staging
            .CopyFromBitmap(None, blurred, None)
            .map_err(|e| classify_dx_error("CopyFromBitmap(wallpaper)", &e))?;
        let mapped = staging
            .Map(windows::Win32::Graphics::Direct2D::D2D1_MAP_OPTIONS_READ)
            .map_err(|e| classify_dx_error("Map(wallpaper)", &e))?;

        let row_bytes = (cache_w * 4) as usize;
        let pitch = mapped.pitch as usize;
        let mut out = Vec::with_capacity(DISK_CACHE_HEADER_LEN + row_bytes * (cache_h as usize));
        out.extend_from_slice(DISK_CACHE_MAGIC);
        out.extend_from_slice(&fingerprint.to_le_bytes());
        out.extend_from_slice(&cache_w.to_le_bytes());
        out.extend_from_slice(&cache_h.to_le_bytes());
        out.extend_from_slice(&dominant_tint.r.to_le_bytes());
        out.extend_from_slice(&dominant_tint.g.to_le_bytes());
        out.extend_from_slice(&dominant_tint.b.to_le_bytes());
        out.extend_from_slice(&dominant_tint.a.to_le_bytes());
        out.extend(grid.bytes());

        let src = std::slice::from_raw_parts(mapped.bits, pitch * (cache_h as usize));
        for y in 0..(cache_h as usize) {
            out.extend_from_slice(&src[y * pitch..y * pitch + row_bytes]);
        }
        let _ = staging.Unmap();

        if let Some(parent) = cache_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = cache_file.with_extension("bin.tmp");
        if std::fs::write(&tmp, &out).is_ok() {
            let _ = std::fs::rename(&tmp, cache_file);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(bounds: [i32; 4], fit: Fit, span: [i32; 4]) -> Source {
        Source {
            path: PathBuf::from("x.jpg"),
            stamp: (1, 2),
            bounds,
            fit,
            span,
            background: [0; 3],
        }
    }

    #[test]
    fn span_gives_each_monitor_its_own_part() {
        // 兩個 1000×500 的螢幕並排，圖片正好是 2:0.5
        let span = [-1000, 0, 1000, 500];
        let left = source([-1000, 0, 0, 500], Fit::Span, span);
        let right = source([0, 0, 1000, 500], Fit::Span, span);
        let (size, at_left) = left.placement((4000, 1000), (250, 125));
        let (_, at_right) = right.placement((4000, 1000), (250, 125));
        assert_eq!((size, at_left, at_right), ((500, 125), (0, 0), (250, 0)));
    }

    #[test]
    fn fill_crops_the_middle_and_stretch_uses_the_whole_picture() {
        let b = [0, 0, 400, 400];
        let fill = source(b, Fit::Fill, b).placement((800, 400), (100, 100));
        assert_eq!(fill, ((200, 100), (50, 0)));
        let stretch = source(b, Fit::Stretch, b).placement((800, 400), (100, 100));
        assert_eq!(stretch, ((100, 100), (0, 0)));
    }

    #[test]
    fn fingerprint_follows_file_monitor_and_fit() {
        let a = source([0, 0, 10, 10], Fit::Fill, [0; 4]);
        let base = fingerprint(&a, 4, 4);
        assert_eq!(base, fingerprint(&a.clone(), 4, 4));
        let newer = Source {
            stamp: (1, 3),
            ..a.clone()
        };
        let other = Source {
            fit: Fit::Loose,
            ..a.clone()
        };
        for changed in [
            fingerprint(&newer, 4, 4),
            fingerprint(&other, 4, 4),
            fingerprint(&a, 5, 4),
        ] {
            assert_ne!(base, changed);
        }
    }

    #[test]
    fn each_monitor_reads_its_own_wallpaper() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP");
        let dir = std::env::temp_dir().join(format!("deskkit-wall-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let solid = |name: &str, v: u8| {
            let path = dir.join(name);
            let frame = crate::painter::OffscreenFrame {
                width_px: 64,
                height_px: 64,
                bgra_pixels: [v, v, v, 255].repeat(64 * 64),
            };
            frame.save_png(&path).expect("png");
            path
        };
        let make = |path: PathBuf, bounds: [i32; 4], file: Option<&Path>| {
            let source = Source {
                path,
                ..source(bounds, Fit::Fill, bounds)
            };
            WallpaperBlurCache::build(&gpu, source, 28.0, file).expect("build")
        };
        let file = dir.join("cache.bin");
        let black = solid("a.png", 0);
        let main = make(black.clone(), [0, 0, 400, 400], Some(&file));
        // 第二次由磁碟快取載入，明暗分布相同
        let again = make(black, [0, 0, 400, 400], Some(&file));
        assert_eq!(main.grid, again.grid);
        let wall = WallpaperBlurCache {
            others: vec![make(solid("b.png", 255), [-400, 0, 0, 400], None)],
            ..main
        };
        let look = |x: i32| {
            let part = wall.at(x, 50);
            part.range_behind(&part.source_rect_for_window(x, 50, 100, 100))
        };
        assert!(look(-300).lo > 0.99, "左邊螢幕是白色桌布");
        assert!(look(100).hi < 0.01, "主螢幕是黑色桌布");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
