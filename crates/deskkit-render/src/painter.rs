//! `IDCompositionSurface` 統一原生渲染器（零 `VSync` 阻塞、單次全域 `Commit()`、資源快取、`DeviceLost` 偵測與 WARP 離屏 PNG 渲染）。

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::f32::consts::PI;
use std::path::Path;

use deskkit_common::{CARD_CORNER_RADIUS_DIP, ColorRgba, SemanticColor};
use windows::Win32::Foundation::{GENERIC_WRITE, HWND, POINT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT,
    D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_ROUND, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LAYER_PARAMETERS1, D2D1_LINE_JOIN_ROUND,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_MAP_OPTIONS_READ, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1DeviceContext, ID2D1Factory, ID2D1RenderTarget,
    ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionSurface, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteFactory,
    IDWriteTextFormat, IDWriteTypography,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{HSTRING, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::icons::{draw_vector_icon, split_inline_icon};
use crate::layout::{DrawPrimitive, LayoutEngine, PrimitiveKind, TextMeasurer};
use crate::theme::ThemePalette;
use crate::wallpaper::WallpaperBlurCache;
use crate::{RenderError, RenderPacket};

/// 快取之 `IDWriteTextFormat` 查表鍵（區分純數字/拉丁圓體與中文字體）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TextFormatKey {
    size_tenths: u32,
    weight: u16,
    align: u8,
    ellipsis: bool,
    is_cjk: bool,
}

/// 系統已安裝字型自動探測（優先圓潤字型，讓數字與中文皆呈現溫潤 Apple Rounded 質感）。
fn pick_installed_font(dwrite: &IDWriteFactory, candidates: &[&str], fallback: &str) -> HSTRING {
    // SAFETY: 唯讀查詢 DirectWrite 系統字型集合以自動挑選最圓潤之可用字型。
    unsafe {
        let mut collection = None;
        if dwrite
            .GetSystemFontCollection(&raw mut collection, false)
            .is_ok()
        {
            if let Some(col) = collection {
                for name in candidates {
                    let h = HSTRING::from(*name);
                    let mut idx = 0u32;
                    let mut exists = windows::core::BOOL(0);
                    if col
                        .FindFamilyName(&h, &raw mut idx, &raw mut exists)
                        .is_ok()
                        && exists.as_bool()
                    {
                        return h;
                    }
                }
            }
        }
    }
    HSTRING::from(fallback)
}

/// 將過硬的粗體權重 (`700+`) 柔化為溫潤的 Apple Semibold (`600`)，避免數字與標題顯得生硬方正。
const fn soften_weight(weight: u16) -> u16 {
    if weight >= 680 {
        600
    } else if weight >= 560 {
        500
    } else {
        weight
    }
}

/// 可重用繪圖資源快取（圓潤字型族、`IDWriteTextFormat`、`tnum` Typography、圓頭筆畫樣式與 `TaffyTree`），
/// 杜絕每幀重複建立與釋放 DirectWrite/Direct2D COM 物件。
pub struct PaintResourceCache {
    formats: std::cell::RefCell<HashMap<TextFormatKey, IDWriteTextFormat>>,
    rounded_latin_font: HSTRING,
    rounded_cjk_font: HSTRING,
    tabular_typography: Option<IDWriteTypography>,
    round_stroke: Option<ID2D1StrokeStyle>,
    layout_engine: LayoutEngine,
}

impl PaintResourceCache {
    /// 建立資源快取，自動偵測本機最圓潤之拉丁/中文雙字型族並預建 `tnum` 與圓頭筆畫樣式。
    #[must_use]
    pub fn new(gpu: &SharedGpuDevice) -> Self {
        let rounded_latin_font = pick_installed_font(
            &gpu.dwrite_factory,
            &[
                "SF Pro Rounded",
                "Nunito",
                "Quicksand",
                "Varela Round",
                "Arial Rounded MT Bold",
                "Calibri",
            ],
            "Calibri",
        );
        let rounded_cjk_font = pick_installed_font(
            &gpu.dwrite_factory,
            &[
                "PingFang TC",
                "GenSenRounded TW",
                "jf-openhuninn-2.0",
                "Noto Sans TC",
                "Yu Gothic UI",
                "Microsoft JhengHei UI",
            ],
            "Noto Sans TC",
        );

        // SAFETY: `dwrite_factory` 與 `d2d_factory` 為有效共享工廠。
        let (tabular_typography, round_stroke) = unsafe {
            let typo = gpu.dwrite_factory.CreateTypography().ok().inspect(|t| {
                let _ = t.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                    parameter: 1,
                });
            });
            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let stroke =
                ID2D1Factory::CreateStrokeStyle(&gpu.d2d_factory, &raw const stroke_props, None)
                    .ok();
            (typo, stroke)
        };

        Self {
            formats: std::cell::RefCell::new(HashMap::with_capacity(24)),
            rounded_latin_font,
            rounded_cjk_font,
            tabular_typography,
            round_stroke,
            layout_engine: LayoutEngine::new(),
        }
    }

    /// 取得或建立快取的 `IDWriteTextFormat`。
    ///
    /// # Errors
    /// DirectWrite 建立格式失敗時回傳 [`RenderError::DeviceInit`]。
    #[allow(clippy::too_many_arguments)]
    fn get_text_format(
        &mut self,
        dwrite: &IDWriteFactory,
        size: f32,
        weight: u16,
        align: u8,
        ellipsis: bool,
        is_cjk: bool,
    ) -> Result<IDWriteTextFormat, RenderError> {
        let soft_w = soften_weight(weight.clamp(100, 900));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let key = TextFormatKey {
            size_tenths: (size.clamp(6.0, 96.0) * 10.0).round() as u32,
            weight: soft_w,
            align,
            ellipsis,
            is_cjk,
        };
        if let Some(cached) = self.formats.borrow().get(&key) {
            return Ok(cached.clone());
        }

        let font_family = if is_cjk {
            &self.rounded_cjk_font
        } else {
            &self.rounded_latin_font
        };
        // SAFETY: 透過有效 `dwrite` 建立溫潤圓滑字型格式並設定對齊與省略號截斷。
        let fmt = unsafe {
            let format = dwrite
                .CreateTextFormat(
                    font_family,
                    None,
                    DWRITE_FONT_WEIGHT(i32::from(key.weight)),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size.clamp(6.0, 96.0),
                    w!("zh-TW"),
                )
                .map_err(|e| RenderError::DeviceInit(format!("CreateTextFormat: {e}")))?;

            let text_align = match align {
                1 => DWRITE_TEXT_ALIGNMENT_CENTER,
                2 => DWRITE_TEXT_ALIGNMENT_TRAILING,
                _ => DWRITE_TEXT_ALIGNMENT_LEADING,
            };
            let _ = format.SetTextAlignment(text_align);
            let _ = format.SetParagraphAlignment(if align == 1 {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            });
            let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);

            if ellipsis {
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                if let Ok(ellipsis_sign) = dwrite.CreateEllipsisTrimmingSign(&format) {
                    let _ = format.SetTrimming(&raw const trimming, &ellipsis_sign);
                }
            }
            format
        };

        self.formats.borrow_mut().insert(key, fmt.clone());
        Ok(fmt)
    }
}

/// 真實 DirectWrite 文字寬高量測器（複用快取之圓潤字型 `IDWriteTextFormat`，同步考量行內向量圖示寬度）。
struct DirectWriteMeasurer<'a> {
    dwrite: &'a IDWriteFactory,
    formats: &'a std::cell::RefCell<HashMap<TextFormatKey, IDWriteTextFormat>>,
    rounded_latin_font: &'a HSTRING,
    rounded_cjk_font: &'a HSTRING,
    tabular_typography: Option<&'a IDWriteTypography>,
}

impl TextMeasurer for DirectWriteMeasurer<'_> {
    fn measure_text(
        &self,
        content: &str,
        size: f32,
        weight: u16,
        tabular_nums: bool,
        max_width: Option<f32>,
    ) -> (f32, f32) {
        let (icon_opt, raw_text) = split_inline_icon(content);
        let text_part = raw_text
            .strip_prefix("[today]")
            .or_else(|| raw_text.strip_prefix("[center]"))
            .map_or(raw_text, str::trim);
        let icon_extra_w = if icon_opt.is_some() {
            size * 1.15 + if text_part.is_empty() { 0.0 } else { 5.0 }
        } else {
            0.0
        };
        if text_part.is_empty() {
            return (icon_extra_w.max(size * 1.1), (size * 1.32).max(15.0));
        }
        let is_cjk = !text_part.is_ascii();
        let wide: Vec<u16> = text_part.encode_utf16().collect();
        let avail_w = max_width
            .filter(|w| w.is_finite() && *w > 0.0)
            .map_or(2048.0, |w| (w - icon_extra_w).max(1.0));
        let soft_w = soften_weight(weight.clamp(100, 900));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let key = TextFormatKey {
            size_tenths: (size.clamp(6.0, 96.0) * 10.0).round() as u32,
            weight: soft_w,
            align: 0,
            ellipsis: false,
            is_cjk,
        };
        // SAFETY: `wide` 生命週期涵蓋 `CreateTextLayout` 與 `GetMetrics` 呼叫；`formats` 僅於單一 UI 執行緒借用。
        #[allow(clippy::cast_precision_loss)]
        unsafe {
            let fmt = {
                let mut map = self.formats.borrow_mut();
                if let Some(cached) = map.get(&key) {
                    cached.clone()
                } else {
                    let font_family = if is_cjk {
                        self.rounded_cjk_font
                    } else {
                        self.rounded_latin_font
                    };
                    let Ok(created) = self.dwrite.CreateTextFormat(
                        font_family,
                        None,
                        DWRITE_FONT_WEIGHT(i32::from(key.weight)),
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size.clamp(6.0, 96.0),
                        w!("zh-TW"),
                    ) else {
                        return (
                            icon_extra_w + (text_part.len() as f32) * size * 0.6,
                            size * 1.35,
                        );
                    };
                    let _ = created.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                    map.insert(key, created.clone());
                    created
                }
            };
            let Ok(layout) = self.dwrite.CreateTextLayout(&wide, &fmt, avail_w, 256.0) else {
                return (
                    icon_extra_w + (text_part.len() as f32) * size * 0.6,
                    size * 1.35,
                );
            };
            if tabular_nums {
                if let Some(typo) = self.tabular_typography {
                    let _ = layout.SetTypography(
                        typo,
                        DWRITE_TEXT_RANGE {
                            startPosition: 0,
                            length: u32::try_from(wide.len()).unwrap_or(0),
                        },
                    );
                }
            }
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&raw mut metrics).is_ok() {
                (
                    (icon_extra_w + metrics.widthIncludingTrailingWhitespace)
                        .ceil()
                        .max(1.0),
                    metrics.height.ceil().max(size * 1.24),
                )
            } else {
                (
                    icon_extra_w + (text_part.len() as f32) * size * 0.6,
                    size * 1.35,
                )
            }
        }
    }
}

/// 單一小工具視窗之 `IDCompositionSurface` 渲染表面（無每視窗 SwapChain、零 `VSync` 阻塞、共享繪圖資源快取）。
pub struct WidgetSurface {
    dcomp_target: IDCompositionTarget,
    dcomp_visual: IDCompositionVisual,
    dcomp_surface: IDCompositionSurface,
    width_px: u32,
    height_px: u32,
}

impl WidgetSurface {
    /// 為指定 `HWND` 建立 `IDCompositionSurface` 合成目標（建立後由呼叫端於幀尾呼叫 `gpu.commit()`）。
    ///
    /// # Errors
    /// 建立 DirectComposition Target / Visual / Surface 失敗時回傳 [`RenderError`]。
    pub fn attach(
        gpu: &SharedGpuDevice,
        hwnd: HWND,
        width_px: u32,
        height_px: u32,
    ) -> Result<Self, RenderError> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        let dcomp = gpu.dcomp_desktop()?;

        // SAFETY: 所有 DirectComposition 物件透過共享 `IDCompositionDesktopDevice` 建立並綁定於 `WidgetSurface`。
        unsafe {
            let dcomp_target = dcomp
                .CreateTargetForHwnd(hwnd, true)
                .map_err(|e| classify_dx_error("CreateTargetForHwnd", &e))?;
            let dcomp_visual = dcomp
                .CreateVisual()
                .map_err(|e| classify_dx_error("CreateVisual", &e))?;
            let dcomp_surface = dcomp
                .CreateSurface(
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_PREMULTIPLIED,
                )
                .map_err(|e| classify_dx_error("CreateSurface", &e))?;

            dcomp_visual
                .SetContent(&dcomp_surface)
                .map_err(|e| classify_dx_error("SetContent", &e))?;
            dcomp_target
                .SetRoot(&dcomp_visual)
                .map_err(|e| classify_dx_error("SetRoot", &e))?;

            Ok(Self {
                dcomp_target,
                dcomp_visual: dcomp_visual.into(),
                dcomp_surface,
                width_px: w,
                height_px: h,
            })
        }
    }

    /// DPI 變更或尺寸改變時重建對應像素大小的 `IDCompositionSurface`。
    ///
    /// # Errors
    /// 重建表面失敗或裝置遺失時回傳 [`RenderError`]。
    pub fn resize(
        &mut self,
        gpu: &SharedGpuDevice,
        width_px: u32,
        height_px: u32,
    ) -> Result<(), RenderError> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        if w == self.width_px && h == self.height_px {
            return Ok(());
        }
        let dcomp = gpu.dcomp_desktop()?;
        // SAFETY: 重新建立新尺寸 `IDCompositionSurface` 並更新至既有 `dcomp_visual`。
        unsafe {
            let new_surface = dcomp
                .CreateSurface(
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_PREMULTIPLIED,
                )
                .map_err(|e| classify_dx_error("CreateSurface(resize)", &e))?;
            self.dcomp_visual
                .SetContent(&new_surface)
                .map_err(|e| classify_dx_error("SetContent(resize)", &e))?;
            let _ = &self.dcomp_target;
            self.dcomp_surface = new_surface;
            self.width_px = w;
            self.height_px = h;
            Ok(())
        }
    }

    /// 繪製單幀至 `IDCompositionSurface`（**不呼叫 `Commit()`**，由呼叫端畫完所有變動小工具後統一 `gpu.commit()`）。
    ///
    /// 回傳本幀排版後的 [`DrawPrimitive`] 清單（可供宿主快取按鈕座標進行點擊 Hit-Test）。
    ///
    /// # Errors
    /// 排版、Direct2D 繪製或裝置遺失時回傳 [`RenderError`]。
    pub fn draw_frame(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &mut PaintResourceCache,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> Result<Vec<DrawPrimitive>, RenderError> {
        let measurer = DirectWriteMeasurer {
            dwrite: &gpu.dwrite_factory,
            formats: &resources.formats,
            rounded_latin_font: &resources.rounded_latin_font,
            rounded_cjk_font: &resources.rounded_cjk_font,
            tabular_typography: resources.tabular_typography.as_ref(),
        };
        let primitives = resources.layout_engine.compute_flat(
            &packet.nodes,
            packet.width_dip,
            packet.height_dip,
            &measurer,
        )?;

        let dpi_scale = packet.dpi_scale.max(0.5);
        let dpi = dpi_scale * 96.0;
        let mut offset = POINT::default();

        // SAFETY: `IDCompositionSurface::BeginDraw` 與 `EndDraw` 成對執行；回傳的 `ID2D1DeviceContext` 必須在 `EndDraw` 前釋放。
        unsafe {
            let ctx: ID2D1DeviceContext = self
                .dcomp_surface
                .BeginDraw(None, &raw mut offset)
                .map_err(|e| classify_dx_error("IDCompositionSurface::BeginDraw", &e))?;

            ctx.SetDpi(dpi, dpi);
            #[allow(clippy::cast_precision_loss)]
            let tx = (offset.x as f32) / dpi_scale;
            #[allow(clippy::cast_precision_loss)]
            let ty = (offset.y as f32) / dpi_scale;
            ctx.SetTransform(&Matrix3x2::translation(tx, ty));

            let draw_res = draw_packet_into_context(
                &ctx,
                gpu,
                resources,
                packet,
                &primitives,
                wallpaper,
                self.width_px,
                self.height_px,
            );

            // 必須先 drop `ID2D1DeviceContext` 再呼叫 `IDCompositionSurface::EndDraw`
            drop(ctx);

            let end_res = self
                .dcomp_surface
                .EndDraw()
                .map_err(|e| classify_dx_error("IDCompositionSurface::EndDraw", &e));

            draw_res?;
            end_res?;
            Ok(primitives)
        }
    }

    /// 取得目前表面像素尺寸 `(width_px, height_px)`。
    #[must_use]
    pub const fn pixel_size(&self) -> (u32, u32) {
        (self.width_px, self.height_px)
    }

    /// 供同 crate 內建非卡片表面（例如 macOS 管理中心視窗）開始 Direct2D 繪製。
    ///
    /// # Safety
    /// 呼叫端必須在釋放回傳之 `ID2D1DeviceContext` 後成對呼叫 [`Self::end_draw_raw`]。
    pub(crate) unsafe fn begin_draw_raw(
        &self,
        offset: *mut POINT,
    ) -> Result<ID2D1DeviceContext, RenderError> {
        // SAFETY: 由呼叫端保證成對 `BeginDraw` / `EndDraw`。
        unsafe {
            self.dcomp_surface
                .BeginDraw(None, offset)
                .map_err(|e| classify_dx_error("IDCompositionSurface::BeginDraw(raw)", &e))
        }
    }

    /// 結束由 [`Self::begin_draw_raw`] 啟動的繪製區段。
    ///
    /// # Safety
    /// 必須於先前取回之 `ID2D1DeviceContext` 已被 `drop` 後呼叫。
    pub(crate) unsafe fn end_draw_raw(&self) -> Result<(), RenderError> {
        // SAFETY: 呼叫端保證已釋放 `ID2D1DeviceContext`。
        unsafe {
            self.dcomp_surface
                .EndDraw()
                .map_err(|e| classify_dx_error("IDCompositionSurface::EndDraw(raw)", &e))
        }
    }
}

/// 離屏渲染結果（BGRA 32bpp 預乘像素緩衝區）。
pub struct OffscreenFrame {
    /// 實體像素寬度
    pub width_px: u32,
    /// 實體像素高度
    pub height_px: u32,
    /// 緊密排列 BGRA 像素緩衝區（長度 = `width_px * height_px * 4`）
    pub bgra_pixels: Vec<u8>,
}

impl OffscreenFrame {
    /// 讀取指定座標 `(x, y)` 的 `(b, g, r, a)` 像素值。
    #[must_use]
    pub fn pixel_bgra(&self, x: u32, y: u32) -> Option<(u8, u8, u8, u8)> {
        if x >= self.width_px || y >= self.height_px {
            return None;
        }
        let idx = ((y * self.width_px + x) * 4) as usize;
        Some((
            *self.bgra_pixels.get(idx)?,
            *self.bgra_pixels.get(idx + 1)?,
            *self.bgra_pixels.get(idx + 2)?,
            *self.bgra_pixels.get(idx + 3)?,
        ))
    }

    /// 透過 Windows WIC 將離屏畫面存成標準 PNG 檔案（供視覺比對與 Golden Image 快照驗證）。
    ///
    /// # Errors
    /// WIC 編碼或檔案寫入失敗時回傳 [`RenderError::DeviceInit`]。
    pub fn save_png(&self, path: &Path) -> Result<(), RenderError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        // SAFETY: 標準 WIC PNG 編碼流程，將 `self.bgra_pixels` 寫入指定路徑。
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_ALL)
                    .map_err(|e| RenderError::DeviceInit(format!("WIC factory: {e}")))?;

            let stream = wic
                .CreateStream()
                .map_err(|e| RenderError::DeviceInit(format!("WIC CreateStream: {e}")))?;
            let wide_path = HSTRING::from(path.as_os_str());
            stream
                .InitializeFromFilename(&wide_path, GENERIC_WRITE.0)
                .map_err(|e| RenderError::DeviceInit(format!("WIC InitializeFromFilename: {e}")))?;

            let encoder = wic
                .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
                .map_err(|e| RenderError::DeviceInit(format!("WIC CreateEncoder: {e}")))?;
            encoder
                .Initialize(&stream, WICBitmapEncoderNoCache)
                .map_err(|e| RenderError::DeviceInit(format!("WIC Encoder Initialize: {e}")))?;

            let mut frame_opt = None;
            encoder
                .CreateNewFrame(&raw mut frame_opt, std::ptr::null_mut())
                .map_err(|e| RenderError::DeviceInit(format!("WIC CreateNewFrame: {e}")))?;
            let frame = frame_opt
                .ok_or_else(|| RenderError::DeviceInit("WIC frame handle is null".into()))?;
            frame
                .Initialize(None)
                .map_err(|e| RenderError::DeviceInit(format!("WIC Frame Initialize: {e}")))?;
            frame
                .SetSize(self.width_px, self.height_px)
                .map_err(|e| RenderError::DeviceInit(format!("WIC SetSize: {e}")))?;

            let mut pixel_format = GUID_WICPixelFormat32bppBGRA;
            frame
                .SetPixelFormat(&raw mut pixel_format)
                .map_err(|e| RenderError::DeviceInit(format!("WIC SetPixelFormat: {e}")))?;

            let stride = self.width_px * 4;
            frame
                .WritePixels(self.height_px, stride, &self.bgra_pixels)
                .map_err(|e| RenderError::DeviceInit(format!("WIC WritePixels: {e}")))?;
            frame
                .Commit()
                .map_err(|e| RenderError::DeviceInit(format!("WIC Frame Commit: {e}")))?;
            encoder
                .Commit()
                .map_err(|e| RenderError::DeviceInit(format!("WIC Encoder Commit: {e}")))?;
            Ok(())
        }
    }
}

/// WARP / 硬體離屏渲染器（供無頭 CI 自動化快照測試與本地視覺預覽輸出）。
pub struct OffscreenRenderer {
    resources: PaintResourceCache,
}

impl OffscreenRenderer {
    /// 建立離屏渲染器。
    #[must_use]
    pub fn new(gpu: &SharedGpuDevice) -> Self {
        Self {
            resources: PaintResourceCache::new(gpu),
        }
    }

    /// 將 [`RenderPacket`] 繪製至離屏 Direct2D Bitmap 並回讀 BGRA 像素緩衝區。
    ///
    /// # Errors
    /// 排版、繪製或 CPU 回讀失敗時回傳 [`RenderError`]。
    #[allow(clippy::too_many_lines)]
    pub fn render_to_frame(
        &mut self,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> Result<OffscreenFrame, RenderError> {
        let dpi_scale = packet.dpi_scale.max(0.5);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let width_px = (packet.width_dip * dpi_scale).round().max(1.0) as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let height_px = (packet.height_dip * dpi_scale).round().max(1.0) as u32;
        let dpi = dpi_scale * 96.0;

        let measurer = DirectWriteMeasurer {
            dwrite: &gpu.dwrite_factory,
            formats: &self.resources.formats,
            rounded_latin_font: &self.resources.rounded_latin_font,
            rounded_cjk_font: &self.resources.rounded_cjk_font,
            tabular_typography: self.resources.tabular_typography.as_ref(),
        };
        let primitives = self.resources.layout_engine.compute_flat(
            &packet.nodes,
            packet.width_dip,
            packet.height_dip,
            &measurer,
        )?;

        // SAFETY: 於共用 `d2d_device` 建立離屏目標位圖與 CPU-read 暫存位圖，成對呼叫 `BeginDraw`/`EndDraw` 與 `Map`/`Unmap`。
        unsafe {
            let ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| classify_dx_error("CreateDeviceContext(offscreen)", &e))?;

            let target_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                ..Default::default()
            };
            let target_bmp = ctx
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: width_px,
                        height: height_px,
                    },
                    None,
                    0,
                    &raw const target_props,
                )
                .map_err(|e| classify_dx_error("CreateBitmap(target)", &e))?;

            ctx.SetTarget(&target_bmp);
            ctx.SetDpi(dpi, dpi);
            ctx.BeginDraw();

            let draw_res = draw_packet_into_context(
                &ctx,
                gpu,
                &mut self.resources,
                packet,
                &primitives,
                wallpaper,
                width_px,
                height_px,
            );
            let end_res = ctx
                .EndDraw(None, None)
                .map_err(|e| classify_dx_error("EndDraw(offscreen)", &e));

            draw_res?;
            end_res?;

            let staging_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let staging = ctx
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: width_px,
                        height: height_px,
                    },
                    None,
                    0,
                    &raw const staging_props,
                )
                .map_err(|e| classify_dx_error("CreateBitmap(staging)", &e))?;

            staging
                .CopyFromBitmap(None, &target_bmp, None)
                .map_err(|e| classify_dx_error("CopyFromBitmap", &e))?;

            let mapped = staging
                .Map(D2D1_MAP_OPTIONS_READ)
                .map_err(|e| classify_dx_error("Map staging bitmap", &e))?;

            let row_bytes = (width_px * 4) as usize;
            let pitch = mapped.pitch as usize;
            let mut pixels = vec![0u8; row_bytes * (height_px as usize)];
            let src_slice = std::slice::from_raw_parts(mapped.bits, pitch * (height_px as usize));
            for y in 0..(height_px as usize) {
                let src_row = &src_slice[y * pitch..y * pitch + row_bytes];
                let dst_row = &mut pixels[y * row_bytes..(y + 1) * row_bytes];
                dst_row.copy_from_slice(src_row);
            }
            let _ = staging.Unmap();

            Ok(OffscreenFrame {
                width_px,
                height_px,
                bgra_pixels: pixels,
            })
        }
    }
}

/// 單幀共用的小工具繪製主程序（同時服務實機 `IDCompositionSurface` 與 WARP 離屏快照）。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
unsafe fn draw_packet_into_context(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    packet: &RenderPacket,
    primitives: &[DrawPrimitive],
    wallpaper: Option<&WallpaperBlurCache>,
    width_px: u32,
    height_px: u32,
) -> Result<(), RenderError> {
    let palette = ThemePalette::for_mode_with_tint(
        packet.theme,
        wallpaper.map(WallpaperBlurCache::dominant_tint),
    );

    // SAFETY: 呼叫端保證位於有效的 `BeginDraw` / `EndDraw` 區間內。
    unsafe {
        ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        ctx.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));

        let opacity = packet.opacity.clamp(0.0, 1.0);
        let pushed_opacity_layer = if opacity < 0.999 {
            let layer_params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: packet.width_dip,
                    bottom: packet.height_dip,
                },
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
            };
            ctx.PushLayer(&raw const layer_params, None);
            let mut owned = layer_params;
            std::mem::ManuallyDrop::drop(&mut owned.geometricMask);
            std::mem::ManuallyDrop::drop(&mut owned.opacityBrush);
            true
        } else {
            false
        };

        let card_rect = D2D_RECT_F {
            left: 1.0,
            top: 1.0,
            right: (packet.width_dip - 1.0).max(2.0),
            bottom: (packet.height_dip - 1.0).max(2.0),
        };
        let card = D2D1_ROUNDED_RECT {
            rect: card_rect,
            radiusX: CARD_CORNER_RADIUS_DIP,
            radiusY: CARD_CORNER_RADIUS_DIP,
        };

        // 1. 自模糊桌布毛玻璃底層（若有快取則精準裁切螢幕對應位置並以 20 DIP 圓角幾何遮罩）
        let glass_tint = if let Some(wp) = wallpaper {
            let clip_geo = gpu
                .d2d_factory
                .CreateRoundedRectangleGeometry(&raw const card)
                .map_err(|e| classify_dx_error("CreateRoundedRectangleGeometry", &e))?;
            let layer_params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: card_rect,
                geometricMask: std::mem::ManuallyDrop::new(Some(clip_geo.into())),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
            };
            ctx.PushLayer(&raw const layer_params, None);
            let src_rect = wp.source_rect_for_window(
                packet.screen_origin_px.0,
                packet.screen_origin_px.1,
                width_px,
                height_px,
            );
            ctx.DrawBitmap(
                wp.bitmap(),
                Some(&raw const card_rect),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                Some(&raw const src_rect),
                None,
            );
            ctx.PopLayer();
            // 釋放 ManuallyDrop 內 COM 參考避免洩漏
            let mut owned_params = layer_params;
            std::mem::ManuallyDrop::drop(&mut owned_params.geometricMask);
            std::mem::ManuallyDrop::drop(&mut owned_params.opacityBrush);
            palette.surface_bg
        } else {
            palette.surface_bg_fallback
        };

        // 2. 毛玻璃半透明疊加層 + Apple 頂部鏡面柔光漸層 + 立體折射漸層邊框
        let bg_brush = make_brush(ctx, glass_tint)?;
        ctx.FillRoundedRectangle(&raw const card, &bg_brush);

        if palette.surface_top_sheen.a > 0.001 {
            let sheen_stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: to_d2d_color(palette.surface_top_sheen),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.45,
                    color: to_d2d_color(ColorRgba::new(1.0, 1.0, 1.0, 0.0)),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: to_d2d_color(ColorRgba::new(0.0, 0.0, 0.0, 0.0)),
                },
            ];
            if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
                ctx,
                &sheen_stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2 {
                        X: card_rect.left,
                        Y: card_rect.top,
                    },
                    endPoint: Vector2 {
                        X: card_rect.left,
                        Y: card_rect.bottom,
                    },
                };
                if let Ok(sheen_brush) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc)
                {
                    ctx.FillRoundedRectangle(&raw const card, &sheen_brush);
                }
            }
        }

        let inner_card = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 1.75,
                top: 1.75,
                right: (packet.width_dip - 1.75).max(3.0),
                bottom: (packet.height_dip - 1.75).max(3.0),
            },
            radiusX: (CARD_CORNER_RADIUS_DIP - 0.75).max(1.0),
            radiusY: (CARD_CORNER_RADIUS_DIP - 0.75).max(1.0),
        };
        let highlight_brush = make_brush(ctx, palette.surface_inner_highlight)?;
        ctx.DrawRoundedRectangle(&raw const inner_card, &highlight_brush, 0.65, None);

        let border_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d_color(palette.surface_border),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: to_d2d_color(palette.surface_border_bottom),
            },
        ];
        if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &border_stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 {
                    X: card_rect.left,
                    Y: card_rect.top,
                },
                endPoint: Vector2 {
                    X: card_rect.left,
                    Y: card_rect.bottom,
                },
            };
            if let Ok(grad_border) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                ctx.DrawRoundedRectangle(&raw const card, &grad_border, 1.0, None);
            } else {
                let border_brush = make_brush(ctx, palette.surface_border)?;
                ctx.DrawRoundedRectangle(&raw const card, &border_brush, 1.0, None);
            }
        }

        // 3. 逐一繪製排版後的扁平原語
        let hovered = packet.hovered_action.as_deref();
        for primitive in primitives {
            draw_primitive(ctx, gpu, resources, primitive, &palette, hovered)?;
        }

        if pushed_opacity_layer {
            ctx.PopLayer();
        }

        Ok(())
    }
}

#[allow(clippy::too_many_lines)]
unsafe fn draw_primitive(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    primitive: &DrawPrimitive,
    palette: &ThemePalette,
    hovered_action: Option<&str>,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        match &primitive.kind {
            PrimitiveKind::Text {
                content,
                size,
                weight,
                color,
                tabular_nums,
                ellipsis,
            } => {
                let col = palette.resolve_semantic(*color);
                if let Some(badge_text) = content.strip_prefix("[today]").map(str::trim) {
                    // Apple 行事曆今日紅色實心圓形徽章
                    let diameter = primitive.height.min(primitive.width).clamp(15.0, 26.0);
                    let badge_el = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: primitive.x + primitive.width * 0.5,
                            Y: primitive.y + primitive.height * 0.5,
                        },
                        radiusX: diameter * 0.5,
                        radiusY: diameter * 0.5,
                    };
                    let badge_brush = make_brush(ctx, col)?;
                    ctx.FillEllipse(&raw const badge_el, &badge_brush);
                    draw_text(
                        ctx,
                        gpu,
                        resources,
                        badge_text,
                        *size,
                        600,
                        *tabular_nums,
                        false,
                        D2D_RECT_F {
                            left: primitive.x,
                            top: primitive.y,
                            right: primitive.x + primitive.width,
                            bottom: primitive.y + primitive.height,
                        },
                        ColorRgba::new(1.0, 1.0, 1.0, 0.98),
                        1,
                    )?;
                } else if let Some(centered_text) = content.strip_prefix("[center]").map(str::trim)
                {
                    draw_text(
                        ctx,
                        gpu,
                        resources,
                        centered_text,
                        *size,
                        *weight,
                        *tabular_nums,
                        *ellipsis,
                        D2D_RECT_F {
                            left: primitive.x,
                            top: primitive.y,
                            right: primitive.x + primitive.width,
                            bottom: primitive.y + primitive.height,
                        },
                        col,
                        1,
                    )?;
                } else {
                    let (icon_opt, text_part) = split_inline_icon(content);
                    let mut left_x = primitive.x;
                    if let Some(icon_name) = icon_opt {
                        let icon_sz = (*size * 1.12).clamp(11.0, 22.0);
                        let iy = primitive.y + (primitive.height - icon_sz).max(0.0) * 0.5;
                        draw_vector_icon(
                            ctx,
                            gpu,
                            resources.round_stroke.as_ref(),
                            icon_name,
                            D2D_RECT_F {
                                left: left_x,
                                top: iy,
                                right: left_x + icon_sz,
                                bottom: iy + icon_sz,
                            },
                            col,
                        )?;
                        left_x += icon_sz + 5.0;
                    }
                    if !text_part.is_empty() {
                        draw_text(
                            ctx,
                            gpu,
                            resources,
                            text_part,
                            *size,
                            *weight,
                            *tabular_nums,
                            *ellipsis,
                            D2D_RECT_F {
                                left: left_x,
                                top: primitive.y,
                                right: primitive.x + primitive.width,
                                bottom: primitive.y + primitive.height,
                            },
                            col,
                            0,
                        )?;
                    }
                }
            }
            PrimitiveKind::RingGauge {
                label,
                ratio,
                value_text,
                color,
            } => {
                draw_radial_gauge(
                    ctx, gpu, resources, primitive, label, *ratio, value_text, *color, palette,
                    false,
                )?;
            }
            PrimitiveKind::ArcGauge {
                label,
                ratio,
                value_text,
                color,
            } => {
                draw_radial_gauge(
                    ctx, gpu, resources, primitive, label, *ratio, value_text, *color, palette,
                    true,
                )?;
            }
            PrimitiveKind::ProgressBar {
                label,
                ratio,
                value_text,
                color,
            } => {
                let sem_col = palette.resolve_semantic(*color);
                let (icon_opt, label_text) = split_inline_icon(label);
                let mut label_x = primitive.x;
                if let Some(icon_name) = icon_opt {
                    draw_vector_icon(
                        ctx,
                        gpu,
                        resources.round_stroke.as_ref(),
                        icon_name,
                        D2D_RECT_F {
                            left: label_x,
                            top: primitive.y + 0.5,
                            right: label_x + 13.5,
                            bottom: primitive.y + 14.0,
                        },
                        sem_col,
                    )?;
                    label_x += 18.0;
                }
                if !label_text.is_empty() {
                    let text_rect = D2D_RECT_F {
                        left: label_x,
                        top: primitive.y,
                        right: primitive.x + primitive.width * 0.68,
                        bottom: primitive.y + 16.0,
                    };
                    draw_text(
                        ctx,
                        gpu,
                        resources,
                        label_text,
                        11.5,
                        500,
                        false,
                        true,
                        text_rect,
                        palette.text_secondary,
                        0,
                    )?;
                }
                let (val_icon, val_text) = split_inline_icon(value_text);
                if let Some(v_icon) = val_icon {
                    #[allow(clippy::cast_precision_loss)]
                    let approx_vw = (val_text.chars().count() as f32) * 6.8;
                    let icon_x = (primitive.x + primitive.width - approx_vw - 15.0)
                        .max(primitive.x + primitive.width * 0.52);
                    draw_vector_icon(
                        ctx,
                        gpu,
                        resources.round_stroke.as_ref(),
                        v_icon,
                        D2D_RECT_F {
                            left: icon_x,
                            top: primitive.y + 1.0,
                            right: icon_x + 12.5,
                            bottom: primitive.y + 13.5,
                        },
                        sem_col,
                    )?;
                    let val_rect = D2D_RECT_F {
                        left: icon_x + 14.0,
                        top: primitive.y,
                        right: primitive.x + primitive.width,
                        bottom: primitive.y + 16.0,
                    };
                    draw_text(
                        ctx,
                        gpu,
                        resources,
                        val_text,
                        11.5,
                        600,
                        true,
                        false,
                        val_rect,
                        palette.text_primary,
                        2,
                    )?;
                } else {
                    let val_rect = D2D_RECT_F {
                        left: primitive.x + primitive.width * 0.55,
                        top: primitive.y,
                        right: primitive.x + primitive.width,
                        bottom: primitive.y + 16.0,
                    };
                    draw_text(
                        ctx,
                        gpu,
                        resources,
                        value_text,
                        11.5,
                        600,
                        true,
                        false,
                        val_rect,
                        palette.text_primary,
                        2,
                    )?;
                }

                let is_bar_only = label.is_empty() && value_text.is_empty();
                let bar_h = if is_bar_only { 10.0 } else { 8.0 };
                let bar_y = if is_bar_only {
                    primitive.y + (primitive.height - bar_h) * 0.5
                } else {
                    primitive.y + 19.0
                };
                let bar_r = bar_h * 0.5;
                let track = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: primitive.x,
                        top: bar_y,
                        right: primitive.x + primitive.width,
                        bottom: bar_y + bar_h,
                    },
                    radiusX: bar_r,
                    radiusY: bar_r,
                };
                let track_brush = make_brush(ctx, palette.gauge_track)?;
                ctx.FillRoundedRectangle(&raw const track, &track_brush);

                let fill_w = (primitive.width * ratio.clamp(0.0, 1.0)).max(bar_h);
                if *ratio > 0.005 {
                    let fill_right = (primitive.x + fill_w).min(primitive.x + primitive.width);
                    let fill = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: primitive.x,
                            top: bar_y,
                            right: fill_right,
                            bottom: bar_y + bar_h,
                        },
                        radiusX: bar_r,
                        radiusY: bar_r,
                    };
                    let base_col = sem_col;
                    let hi_col = ThemePalette::highlight_tint(base_col);
                    let stops = [
                        D2D1_GRADIENT_STOP {
                            position: 0.0,
                            color: to_d2d_color(base_col),
                        },
                        D2D1_GRADIENT_STOP {
                            position: 1.0,
                            color: to_d2d_color(hi_col),
                        },
                    ];
                    if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
                        ctx,
                        &stops,
                        D2D1_GAMMA_2_2,
                        D2D1_EXTEND_MODE_CLAMP,
                    ) {
                        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                            startPoint: Vector2 {
                                X: primitive.x,
                                Y: bar_y,
                            },
                            endPoint: Vector2 {
                                X: fill_right,
                                Y: bar_y,
                            },
                        };
                        if let Ok(gb) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                            ctx.FillRoundedRectangle(&raw const fill, &gb);
                        } else {
                            let fill_brush = make_brush(ctx, base_col)?;
                            ctx.FillRoundedRectangle(&raw const fill, &fill_brush);
                        }
                    }
                }
            }
            PrimitiveKind::Sparkline {
                primary,
                secondary,
                auto_scale,
                color,
            } => {
                let mut max_val = if *auto_scale { 0.001_f32 } else { 1.0_f32 };
                if *auto_scale {
                    for &v in primary {
                        if v.is_finite() && v > max_val {
                            max_val = v;
                        }
                    }
                    if let Some(sec) = secondary {
                        for &v in sec {
                            if v.is_finite() && v > max_val {
                                max_val = v;
                            }
                        }
                    }
                    // 頂部保留 15% 緩衝空間，避免峰值貼頂切齊
                    max_val *= 1.15;
                }

                // 繪製柔和的水平參考中線
                let grid_brush = make_brush(ctx, palette.gauge_track)?;
                let mid_y = primitive.y + primitive.height * 0.5;
                ctx.DrawLine(
                    Vector2 {
                        X: primitive.x,
                        Y: mid_y,
                    },
                    Vector2 {
                        X: primitive.x + primitive.width,
                        Y: mid_y,
                    },
                    &grid_brush,
                    0.75,
                    None,
                );

                // 次折線（例如上傳速率，採成功色或次要柔和色）
                if let Some(sec) = secondary {
                    draw_sparkline_series(
                        ctx,
                        gpu,
                        resources,
                        primitive,
                        sec,
                        max_val,
                        palette.success,
                        false,
                    )?;
                }

                // 主折線（含底部柔和半透明面積填充）
                draw_sparkline_series(
                    ctx,
                    gpu,
                    resources,
                    primitive,
                    primary,
                    max_val,
                    palette.resolve_semantic(*color),
                    true,
                )?;
            }
            PrimitiveKind::Button {
                action_id,
                label,
                icon,
            } => {
                let is_hovered = hovered_action == Some(action_id.as_str());
                let pill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: primitive.x,
                        top: primitive.y,
                        right: primitive.x + primitive.width,
                        bottom: primitive.y + primitive.height,
                    },
                    radiusX: primitive.height * 0.5,
                    radiusY: primitive.height * 0.5,
                };
                let bg_color = if is_hovered {
                    palette.button_hover_bg
                } else {
                    palette.button_bg
                };
                let bg_brush = make_brush(ctx, bg_color)?;
                let outline_brush = make_brush(ctx, palette.button_border)?;
                ctx.FillRoundedRectangle(&raw const pill, &bg_brush);
                ctx.DrawRoundedRectangle(&raw const pill, &outline_brush, 0.85, None);

                let (inline_icon, clean_label) = split_inline_icon(label);
                let chosen_icon = icon.as_deref().or(inline_icon);

                if let Some(icon_name) = chosen_icon {
                    let icon_col = match icon_name {
                        "check" => palette.success,
                        "circle" => palette.text_secondary,
                        "play" => palette.accent,
                        _ => palette.text_primary,
                    };
                    if clean_label.is_empty() {
                        let sz = (primitive.height * 0.56).clamp(12.0, 18.0);
                        let ix = primitive.x + (primitive.width - sz) * 0.5;
                        let iy = primitive.y + (primitive.height - sz) * 0.5;
                        draw_vector_icon(
                            ctx,
                            gpu,
                            resources.round_stroke.as_ref(),
                            icon_name,
                            D2D_RECT_F {
                                left: ix,
                                top: iy,
                                right: ix + sz,
                                bottom: iy + sz,
                            },
                            icon_col,
                        )?;
                    } else {
                        let sz = (primitive.height * 0.48).clamp(11.0, 15.0);
                        let ix = primitive.x + 12.0;
                        let iy = primitive.y + (primitive.height - sz) * 0.5;
                        draw_vector_icon(
                            ctx,
                            gpu,
                            resources.round_stroke.as_ref(),
                            icon_name,
                            D2D_RECT_F {
                                left: ix,
                                top: iy,
                                right: ix + sz,
                                bottom: iy + sz,
                            },
                            icon_col,
                        )?;
                        draw_text(
                            ctx,
                            gpu,
                            resources,
                            clean_label,
                            11.5,
                            500,
                            false,
                            true,
                            D2D_RECT_F {
                                left: ix + sz + 8.0,
                                top: primitive.y + (primitive.height - 15.0) * 0.5,
                                right: primitive.x + primitive.width - 10.0,
                                bottom: primitive.y + primitive.height,
                            },
                            palette.text_primary,
                            0,
                        )?;
                    }
                } else {
                    draw_text(
                        ctx,
                        gpu,
                        resources,
                        label,
                        11.5,
                        500,
                        false,
                        false,
                        pill.rect,
                        palette.text_primary,
                        1,
                    )?;
                }
            }
            PrimitiveKind::Image {
                asset_id,
                corner_radius,
            } => {
                let rect = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: primitive.x,
                        top: primitive.y,
                        right: primitive.x + primitive.width,
                        bottom: primitive.y + primitive.height,
                    },
                    radiusX: *corner_radius,
                    radiusY: *corner_radius,
                };
                if let Some(rest) = asset_id.strip_prefix("icon:") {
                    let (icon_name, sem_col) = if let Some((n, c)) = rest.split_once(':') {
                        let col = match c {
                            "success" => palette.success,
                            "warning" => palette.warning,
                            "danger" => palette.danger,
                            "primary" => palette.text_primary,
                            "secondary" => palette.text_secondary,
                            _ => palette.accent,
                        };
                        (n, col)
                    } else {
                        (rest, palette.accent)
                    };
                    let badge_bg =
                        make_brush(ctx, ColorRgba::new(sem_col.r, sem_col.g, sem_col.b, 0.16))?;
                    ctx.FillRoundedRectangle(&raw const rect, &badge_bg);
                    let pad = (primitive.width.min(primitive.height) * 0.20).max(2.0);
                    draw_vector_icon(
                        ctx,
                        gpu,
                        resources.round_stroke.as_ref(),
                        icon_name,
                        D2D_RECT_F {
                            left: primitive.x + pad,
                            top: primitive.y + pad,
                            right: primitive.x + primitive.width - pad,
                            bottom: primitive.y + primitive.height - pad,
                        },
                        sem_col,
                    )?;
                } else {
                    let brush = make_brush(ctx, palette.button_bg)?;
                    ctx.FillRoundedRectangle(&raw const rect, &brush);
                }
            }
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
unsafe fn draw_radial_gauge(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    primitive: &DrawPrimitive,
    label: &str,
    ratio: f32,
    value_text: &str,
    color: SemanticColor,
    palette: &ThemePalette,
    open_arc: bool,
) -> Result<(), RenderError> {
    let diameter = (primitive.width.min(primitive.height - 16.0) - 10.0).max(32.0);
    let radius = (diameter * 0.5).max(16.0);
    let stroke_w = (radius * 0.22).clamp(6.0, 9.5);
    let cx = primitive.x + primitive.width * 0.5;
    let cy = primitive.y + (primitive.height - 15.0) * 0.5 + 2.0;

    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        let track_brush = make_brush(ctx, palette.gauge_track)?;
        let accent_brush = make_brush(ctx, palette.resolve_semantic(color))?;

        let (start_angle, max_sweep) = if open_arc {
            (150.0_f32.to_radians(), 240.0_f32.to_radians())
        } else {
            (-PI * 0.5, 2.0 * PI)
        };

        if open_arc {
            draw_arc_path(
                ctx,
                gpu,
                resources,
                cx,
                cy,
                radius,
                start_angle,
                max_sweep,
                stroke_w,
                &track_brush,
            )?;
        } else {
            let ellipse = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: radius,
                radiusY: radius,
            };
            ctx.DrawEllipse(&raw const ellipse, &track_brush, stroke_w, None);
        }

        let clamped = ratio.clamp(0.01, 0.998);
        let sweep = clamped * max_sweep;

        // 柔和底光暈（Apple Watch / macOS Sonoma 儀表立體感）
        let sem_color = palette.resolve_semantic(color);
        let glow_brush = make_brush(
            ctx,
            ColorRgba::new(sem_color.r, sem_color.g, sem_color.b, sem_color.a * 0.22),
        )?;
        draw_arc_path(
            ctx,
            gpu,
            resources,
            cx,
            cy,
            radius,
            start_angle,
            sweep,
            stroke_w + 3.2,
            &glow_brush,
        )?;

        draw_arc_path(
            ctx,
            gpu,
            resources,
            cx,
            cy,
            radius,
            start_angle,
            sweep,
            stroke_w,
            &accent_brush,
        )?;

        // 弧線末端微高光點，強化 Apple 圓環儀表精細感
        let end_angle = start_angle + sweep;
        let tip_x = cx + radius * end_angle.cos();
        let tip_y = cy + radius * end_angle.sin();
        let tip_col = ThemePalette::highlight_tint(sem_color);
        let tip_brush = make_brush(ctx, ColorRgba::new(tip_col.r, tip_col.g, tip_col.b, 0.72))?;
        let tip_dot = D2D1_ELLIPSE {
            point: Vector2 { X: tip_x, Y: tip_y },
            radiusX: (stroke_w * 0.34).max(1.8),
            radiusY: (stroke_w * 0.34).max(1.8),
        };
        ctx.FillEllipse(&raw const tip_dot, &tip_brush);

        let (val_icon, val_text) = split_inline_icon(value_text);
        if let Some(icon_name) = val_icon {
            if val_text.is_empty() {
                let isz = (radius * 0.92).clamp(16.0, 34.0);
                draw_vector_icon(
                    ctx,
                    gpu,
                    resources.round_stroke.as_ref(),
                    icon_name,
                    D2D_RECT_F {
                        left: cx - isz * 0.5,
                        top: cy - isz * 0.5,
                        right: cx + isz * 0.5,
                        bottom: cy + isz * 0.5,
                    },
                    sem_color,
                )?;
            } else {
                let value_font = (radius * 0.44).clamp(13.0, 22.0);
                draw_text(
                    ctx,
                    gpu,
                    resources,
                    val_text,
                    value_font,
                    600,
                    true,
                    false,
                    D2D_RECT_F {
                        left: cx - radius + 4.0,
                        top: cy - value_font * 0.72,
                        right: cx + radius - 4.0,
                        bottom: cy + value_font * 0.72,
                    },
                    palette.text_primary,
                    1,
                )?;
            }
        } else {
            let value_font = (radius * 0.46).clamp(13.5, 23.0);
            draw_text(
                ctx,
                gpu,
                resources,
                value_text,
                value_font,
                600,
                true,
                false,
                D2D_RECT_F {
                    left: cx - radius + 4.0,
                    top: cy - value_font * 0.72,
                    right: cx + radius - 4.0,
                    bottom: cy + value_font * 0.72,
                },
                palette.text_primary,
                1,
            )?;
        }

        let (lbl_icon, lbl_text) = split_inline_icon(label);
        let lbl_top = cy + radius + 5.0;
        if let Some(icon_name) = lbl_icon {
            if lbl_text.is_empty() {
                let isz = 14.0_f32;
                draw_vector_icon(
                    ctx,
                    gpu,
                    resources.round_stroke.as_ref(),
                    icon_name,
                    D2D_RECT_F {
                        left: cx - isz * 0.5,
                        top: lbl_top,
                        right: cx + isz * 0.5,
                        bottom: lbl_top + isz,
                    },
                    sem_color,
                )?;
            } else {
                let isz = 12.5_f32;
                #[allow(clippy::cast_precision_loss)]
                let approx_w = (lbl_text.chars().count() as f32) * 7.2 + isz + 4.0;
                let start_x = (cx - approx_w * 0.5).max(primitive.x);
                draw_vector_icon(
                    ctx,
                    gpu,
                    resources.round_stroke.as_ref(),
                    icon_name,
                    D2D_RECT_F {
                        left: start_x,
                        top: lbl_top + 0.5,
                        right: start_x + isz,
                        bottom: lbl_top + 0.5 + isz,
                    },
                    sem_color,
                )?;
                draw_text(
                    ctx,
                    gpu,
                    resources,
                    lbl_text,
                    11.0,
                    500,
                    false,
                    true,
                    D2D_RECT_F {
                        left: start_x + isz + 4.0,
                        top: lbl_top,
                        right: primitive.x + primitive.width,
                        bottom: (primitive.y + primitive.height).max(lbl_top + 16.0),
                    },
                    palette.text_secondary,
                    0,
                )?;
            }
        } else {
            draw_text(
                ctx,
                gpu,
                resources,
                label,
                11.0,
                500,
                false,
                true,
                D2D_RECT_F {
                    left: primitive.x,
                    top: lbl_top,
                    right: primitive.x + primitive.width,
                    bottom: (primitive.y + primitive.height).max(lbl_top + 16.0),
                },
                palette.text_secondary,
                1,
            )?;
        }

        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_arc_path(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    cx: f32,
    cy: f32,
    radius: f32,
    start_angle: f32,
    sweep: f32,
    stroke_w: f32,
    brush: &ID2D1SolidColorBrush,
) -> Result<(), RenderError> {
    let end_angle = start_angle + sweep;
    let start_pt = Vector2 {
        X: cx + radius * start_angle.cos(),
        Y: cy + radius * start_angle.sin(),
    };
    let end_pt = Vector2 {
        X: cx + radius * end_angle.cos(),
        Y: cy + radius * end_angle.sin(),
    };

    // SAFETY: 建立弧線 `ID2D1PathGeometry` 並立即於有效 `ctx` 繪製。
    unsafe {
        let path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("CreatePathGeometry", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("PathGeometry Open", &e))?;
        sink.BeginFigure(start_pt, D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: end_pt,
            size: D2D_SIZE_F {
                width: radius,
                height: radius,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: if sweep > PI {
                D2D1_ARC_SIZE_LARGE
            } else {
                D2D1_ARC_SIZE_SMALL
            },
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()
            .map_err(|e| classify_dx_error("PathGeometry Close", &e))?;

        ctx.DrawGeometry(&path, brush, stroke_w, resources.round_stroke.as_ref());
        Ok(())
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
unsafe fn draw_sparkline_series(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    primitive: &DrawPrimitive,
    points: &[f32],
    max_val: f32,
    color: ColorRgba,
    fill_area: bool,
) -> Result<(), RenderError> {
    if points.len() < 2 || primitive.width <= 1.0 || primitive.height <= 1.0 {
        return Ok(());
    }

    let safe_max = max_val.max(0.0001);
    #[allow(clippy::cast_precision_loss)]
    let step_x = primitive.width / ((points.len() - 1) as f32);
    let bottom_y = primitive.y + primitive.height;

    // 預先計算所有點位座標，轉為平滑 Catmull-Rom 三次貝茲曲線（macOS Stocks / Activity Monitor 質感）
    let mut coords: Vec<Vector2> = Vec::with_capacity(points.len());
    for (idx, val) in points.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let px = primitive.x + (idx as f32) * step_x;
        let norm = (val / safe_max).clamp(0.0, 1.0);
        let py = primitive.y + (primitive.height - 4.0) * (1.0 - norm) + 2.0;
        coords.push(Vector2 { X: px, Y: py });
    }

    // SAFETY: 於有效 `ctx` 建立平滑三次貝茲折線與選配半透明漸層填色路徑。
    unsafe {
        let line_path = gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("sparkline line path", &e))?;
        let line_sink = line_path
            .Open()
            .map_err(|e| classify_dx_error("sparkline line open", &e))?;

        let area_path_and_sink = if fill_area {
            let p = gpu
                .d2d_factory
                .CreatePathGeometry()
                .map_err(|e| classify_dx_error("sparkline area path", &e))?;
            let s = p
                .Open()
                .map_err(|e| classify_dx_error("sparkline area open", &e))?;
            Some((p, s))
        } else {
            None
        };

        let first = coords[0];
        line_sink.BeginFigure(first, D2D1_FIGURE_BEGIN_HOLLOW);
        if let Some((_, ref area_sink)) = area_path_and_sink {
            area_sink.BeginFigure(
                Vector2 {
                    X: first.X,
                    Y: bottom_y,
                },
                D2D1_FIGURE_BEGIN_FILLED,
            );
            area_sink.AddLine(first);
        }

        let min_y = primitive.y + 1.0;
        let max_y = bottom_y - 1.0;
        let last_idx = coords.len() - 1;
        for i in 0..last_idx {
            let p0 = if i == 0 { coords[0] } else { coords[i - 1] };
            let p1 = coords[i];
            let p2 = coords[i + 1];
            let p3 = if i + 2 <= last_idx {
                coords[i + 2]
            } else {
                coords[last_idx]
            };
            // Catmull-Rom 轉三次貝茲控制點（張力係數 1/6，避免過衝）
            let cp1 = Vector2 {
                X: p1.X + (p2.X - p0.X) / 6.0,
                Y: (p1.Y + (p2.Y - p0.Y) / 6.0).clamp(min_y, max_y),
            };
            let cp2 = Vector2 {
                X: p2.X - (p3.X - p1.X) / 6.0,
                Y: (p2.Y - (p3.Y - p1.Y) / 6.0).clamp(min_y, max_y),
            };
            let seg = D2D1_BEZIER_SEGMENT {
                point1: cp1,
                point2: cp2,
                point3: p2,
            };
            line_sink.AddBezier(&raw const seg);
            if let Some((_, ref area_sink)) = area_path_and_sink {
                area_sink.AddBezier(&raw const seg);
            }
        }

        line_sink.EndFigure(D2D1_FIGURE_END_OPEN);
        line_sink
            .Close()
            .map_err(|e| classify_dx_error("sparkline line close", &e))?;

        if let Some((area_path, area_sink)) = area_path_and_sink {
            area_sink.AddLine(Vector2 {
                X: primitive.x + primitive.width,
                Y: bottom_y,
            });
            area_sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            area_sink
                .Close()
                .map_err(|e| classify_dx_error("sparkline area close", &e))?;
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: to_d2d_color(ColorRgba::new(color.r, color.g, color.b, 0.34)),
                },
                D2D1_GRADIENT_STOP {
                    position: 0.65,
                    color: to_d2d_color(ColorRgba::new(color.r, color.g, color.b, 0.09)),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: to_d2d_color(ColorRgba::new(color.r, color.g, color.b, 0.0)),
                },
            ];
            if let Ok(stop_collection) = ID2D1RenderTarget::CreateGradientStopCollection(
                ctx,
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) {
                let grad_props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2 {
                        X: primitive.x,
                        Y: primitive.y,
                    },
                    endPoint: Vector2 {
                        X: primitive.x,
                        Y: bottom_y,
                    },
                };
                if let Ok(grad_brush) =
                    ctx.CreateLinearGradientBrush(&raw const grad_props, None, &stop_collection)
                {
                    ctx.FillGeometry(&area_path, &grad_brush, None);
                }
            }
        }

        // 柔和發光描邊 + 主曲線
        if fill_area {
            let glow_brush = make_brush(ctx, ColorRgba::new(color.r, color.g, color.b, 0.24))?;
            ctx.DrawGeometry(
                &line_path,
                &glow_brush,
                4.2,
                resources.round_stroke.as_ref(),
            );
        }
        let stroke_brush = make_brush(ctx, color)?;
        ctx.DrawGeometry(
            &line_path,
            &stroke_brush,
            2.1,
            resources.round_stroke.as_ref(),
        );

        // 最新資料點微光圓點（僅主曲線）
        if fill_area {
            if let Some(&last_pt) = coords.last() {
                let halo_brush = make_brush(ctx, ColorRgba::new(color.r, color.g, color.b, 0.30))?;
                let halo = D2D1_ELLIPSE {
                    point: last_pt,
                    radiusX: 4.5,
                    radiusY: 4.5,
                };
                ctx.FillEllipse(&raw const halo, &halo_brush);
                let dot_brush = make_brush(ctx, ThemePalette::highlight_tint(color))?;
                let dot = D2D1_ELLIPSE {
                    point: last_pt,
                    radiusX: 2.3,
                    radiusY: 2.3,
                };
                ctx.FillEllipse(&raw const dot, &dot_brush);
            }
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_text(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    content: &str,
    font_size: f32,
    weight: u16,
    tabular_nums: bool,
    ellipsis: bool,
    rect: D2D_RECT_F,
    color: ColorRgba,
    align: u8,
) -> Result<(), RenderError> {
    if content.is_empty() {
        return Ok(());
    }
    let is_cjk = !content.is_ascii();
    let wide: Vec<u16> = content.encode_utf16().collect();
    let format = resources.get_text_format(
        &gpu.dwrite_factory,
        font_size,
        weight,
        align,
        ellipsis,
        is_cjk,
    )?;

    // SAFETY: `wide` 生命週期涵蓋 `CreateTextLayout` 與 `DrawTextLayout` 完整呼叫。
    unsafe {
        let layout = gpu
            .dwrite_factory
            .CreateTextLayout(
                &wide,
                &format,
                (rect.right - rect.left).max(1.0),
                (rect.bottom - rect.top).max(1.0),
            )
            .map_err(|e| RenderError::DeviceInit(format!("CreateTextLayout: {e}")))?;

        if tabular_nums {
            if let Some(ref typography) = resources.tabular_typography {
                let _ = layout.SetTypography(
                    typography,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: u32::try_from(wide.len()).unwrap_or(0),
                    },
                );
            }
        }

        let brush = make_brush(ctx, color)?;
        ctx.DrawTextLayout(
            Vector2 {
                X: rect.left,
                Y: rect.top,
            },
            &layout,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
        );
        Ok(())
    }
}

unsafe fn make_brush(
    ctx: &ID2D1DeviceContext,
    color: ColorRgba,
) -> Result<ID2D1SolidColorBrush, RenderError> {
    // SAFETY: `ctx` 為有效 Direct2D 裝置內容。
    unsafe {
        ctx.CreateSolidColorBrush(&to_d2d_color(color), None)
            .map_err(|e| classify_dx_error("CreateSolidColorBrush", &e))
    }
}

const fn to_d2d_color(c: ColorRgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

#[cfg(test)]
mod tests {
    use deskkit_common::{ThemeMode, UiNode};

    use super::*;

    #[test]
    fn warp_offscreen_renders_rounded_card_with_transparent_corners_and_valid_png() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);

        let ui = UiNode::VStack {
            gap: 8.0,
            padding: 14.0,
            children: vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::text("系統效能", 12.0, false),
                        UiNode::Button {
                            action_id: "toggle".to_string(),
                            label: "MiB/s".to_string(),
                            icon: None,
                        },
                    ],
                },
                UiNode::HStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::RingGauge {
                            label: "CPU".to_string(),
                            ratio: 0.42,
                            value_text: "42%".to_string(),
                            color: SemanticColor::Accent,
                        },
                        UiNode::RingGauge {
                            label: "RAM".to_string(),
                            ratio: 0.68,
                            value_text: "68%".to_string(),
                            color: SemanticColor::Warning,
                        },
                    ],
                },
            ],
        };

        let packet = RenderPacket::from_tree(336.0, 160.0, 1.0, ThemeMode::Dark, (0, 0), &ui);
        let frame = renderer
            .render_to_frame(&gpu, &packet, None)
            .expect("WARP render succeeds");

        assert_eq!(frame.width_px, 336);
        assert_eq!(frame.height_px, 160);

        // 驗證圓角外 (0, 0) 為 100% 透明 (alpha == 0)
        let corner = frame.pixel_bgra(0, 0).expect("corner pixel");
        assert_eq!(
            corner.3, 0,
            "expected transparent corner outside rounded rect"
        );

        // 驗證卡片內部中心像素非透明
        let center = frame.pixel_bgra(168, 80).expect("center pixel");
        assert!(
            center.3 > 100,
            "expected opaque/translucent card interior, got alpha={}",
            center.3
        );

        // 驗證 WIC PNG 編碼
        let out_path = std::env::temp_dir().join("deskkit_warp_test_card.png");
        frame.save_png(&out_path).expect("save png");
        let bytes = std::fs::read(&out_path).expect("read png");
        assert!(bytes.len() > 100);
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let _ = std::fs::remove_file(&out_path);
    }
}
