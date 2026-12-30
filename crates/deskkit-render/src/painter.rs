//! `IDCompositionSurface` 統一原生渲染器（零 `VSync` 阻塞、單次全域 `Commit()`、資源快取、`DeviceLost` 偵測與 WARP 離屏 PNG 渲染）。

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::f32::consts::PI;
use std::path::Path;

use deskkit_common::{CARD_CORNER_RADIUS_DIP, ColorRgba, SemanticColor};
use windows::Win32::Foundation::{GENERIC_WRITE, HWND, POINT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT,
    D2D1_COLOR_F, D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1GaussianBlur, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT,
    D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_BITMAP_BRUSH_PROPERTIES1,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_BRUSH_PROPERTIES, D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_ROUND,
    D2D1_COMBINE_MODE_EXCLUDE, D2D1_DASH_STYLE_CUSTOM, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED, D2D1_GAUSSIANBLUR_PROP_BORDER_MODE,
    D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LAYER_PARAMETERS1, D2D1_LINE_JOIN_ROUND,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_MAP_OPTIONS_READ, D2D1_PROPERTY_TYPE_UNKNOWN,
    D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1Bitmap1, ID2D1BitmapBrush1, ID2D1DeviceContext,
    ID2D1Factory, ID2D1Factory1, ID2D1Geometry, ID2D1LinearGradientBrush, ID2D1PathGeometry1,
    ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionSurface, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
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
use windows::core::HSTRING;
use windows_numerics::{Matrix3x2, Vector2};

use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::glass;
use crate::icons::{
    ButtonStyle, IconSurface, button_style, draw_vector_icon_on, split_inline_icon,
};
use crate::layout::{
    DrawPrimitive, LayoutEngine, LayoutIssue, PrimitiveKind, TextMeasurer,
    audit_primitives_with_padding,
};
use crate::theme::ThemePalette;
use crate::typography::{FontSystem, soften_weight};
use crate::wallpaper::WallpaperBlurCache;
use crate::{ButtonVisualState, RenderError, RenderPacket};
use ink_looks::{
    BlockLooks, GAUGE_LABEL_BAND, InkMemory, block_looks, caption_rect, heavier_for, quiet_type,
};

mod album;
mod bench_surface;
mod control_paint;
mod ink_looks;
mod live_paint;
mod moon_paint;
mod motion;
mod photo_paint;
mod poster_paint;
mod reach;
mod repaint;
mod scene_paint;
mod text_layer;
mod tile_ink;
mod tile_paint;

pub use bench_surface::BenchSurface;
pub use repaint::Drawn;

/// 快取之 `IDWriteTextFormat` 查表鍵（含選配自訂字族，切換字型即時生效）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TextFormatKey {
    family: String,
    size_tenths: u32,
    weight: u16,
    align: u8,
    ellipsis: bool,
}

impl TextFormatKey {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn new(family: Option<&str>, size: f32, weight: u16, align: u8, ellipsis: bool) -> Self {
        Self {
            family: family.unwrap_or_default().to_string(),
            size_tenths: (clamp_font_size(size) * 10.0).round() as u32,
            weight: soften_weight(weight.clamp(100, 900)),
            align,
            ellipsis,
        }
    }
}

/// 可繪製字級範圍（DIP）。
const fn clamp_font_size(size: f32) -> f32 {
    size.clamp(6.0, 160.0)
}

type FormatCache = std::cell::RefCell<HashMap<TextFormatKey, IDWriteTextFormat>>;

/// 取得或建立快取的 `IDWriteTextFormat`（量測與繪製共用同一份快取，確保排版與實際筆畫完全一致）。
#[allow(clippy::too_many_arguments)]
fn cached_text_format(
    dwrite: &IDWriteFactory,
    fonts: &FontSystem,
    formats: &FormatCache,
    family: Option<&str>,
    size: f32,
    weight: u16,
    align: u8,
    ellipsis: bool,
) -> Result<IDWriteTextFormat, RenderError> {
    let key = TextFormatKey::new(family, size, weight, align, ellipsis);
    if let Some(cached) = formats.borrow().get(&key) {
        return Ok(cached.clone());
    }
    let format = fonts
        .create_format_for_family(dwrite, family, clamp_font_size(size), key.weight)
        .map_err(|e| RenderError::DeviceInit(format!("CreateTextFormat: {e}")))?;
    // SAFETY: `format` 為剛建立之有效文字格式，僅設定對齊與省略號截斷屬性。
    unsafe {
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
    }
    let mut cache = formats.borrow_mut();
    if cache.len() >= 128 {
        cache.clear();
    }
    cache.insert(key, format.clone());
    Ok(format)
}

/// 可重用繪圖資源快取（共用字體系統、`IDWriteTextFormat`、圓頭筆畫樣式與 `TaffyTree`），
/// 杜絕每幀重複建立與釋放 DirectWrite/Direct2D COM 物件。
pub struct PaintResourceCache {
    formats: FormatCache,
    fonts: FontSystem,
    /// 目前這組字型的編號：重新載入後不同，畫面上的文字都要重畫
    fonts_epoch: u64,
    round_stroke: Option<ID2D1StrokeStyle>,
    /// 走勢圖參考格線用的虛線筆畫樣式（`FP-164`）
    dashed_stroke: Option<ID2D1StrokeStyle>,
    layout_engine: LayoutEngine,
    /// 卡片外形幾何快取（鍵為矩形與半徑的 1/4 DIP 量化值）；幾何與裝置無關，
    /// 拖移或動畫期間逐幀重繪時不必重建貝茲路徑
    squircles: HashMap<[i32; 5], ID2D1PathGeometry1>,
    /// 沿超橢圓外形的真高斯模糊投影位圖快取（`FP-166`）：鍵為 `(寬 DIP, 高 DIP, 外擴 DIP, DPI×4, 是否淺色卡)`，
    /// 每種尺寸與 DPI 只執行一次 Direct2D `CLSID_D2D1GaussianBlur`，逐幀僅單次 `DrawBitmap`。
    shadow_bitmaps: HashMap<(u16, u16, u16, u16, bool), ID2D1Bitmap1>,
    /// 卡片外部投影遮罩幾何（外擴矩形扣除卡片超橢圓）：確保半透明玻璃卡內部絕不透出黑影。
    shadow_clips: HashMap<(u16, u16, u16), ID2D1PathGeometry1>,
    /// 本幀透明卡片的字重補償（`0` 為不加；見 [`glass::clear_type`]）
    heavier: std::cell::Cell<glass::Heavier>,
    /// 透明卡片繪製中：文字與圖示改畫到這裡（見 `text_layer`）
    ink: Option<ID2D1DeviceContext>,
    /// 透明卡片繪製中：白字與深墨字各自的文字層
    inks: Option<[ID2D1DeviceContext; 2]>,
    /// 目前這張卡片的專輯封面
    cover: Option<std::sync::Arc<crate::photo::PhotoImage>>,
    /// 目前這張卡片上一次選的字色；桌面視窗畫每一幀前後換入換出，離屏繪製不保留
    held: InkMemory,
    /// 透明卡片上，目前這個圓環下方標籤的配色與字色（可與圓環不同）
    caption: Option<(ThemePalette, bool)>,
    /// 接下來這段文字開頭的 ▲▼ 用的顏色（數字已經改用一般字色時）
    glyph: std::cell::Cell<Option<ColorRgba>>,
    /// 量測對比時只畫背景、內容的底板與文字陰影，不畫內容
    hide_content: std::cell::Cell<bool>,
    /// 透明卡片底下要自己畫上的清楚桌布（只有管理中心的預覽圖使用）
    under_glass: crate::wallpaper::SharpWallpapers,
    /// 透明玻璃的文字層重複使用的資源（第一次需要時建立）
    text_layer: Option<text_layer::TextLayer>,
    /// 本幀作用中的自訂字族名稱（空字串代表系統預設）
    active_font_family: std::cell::RefCell<String>,
    /// 自訂字型縮放後的字級快取（見 [`fit_custom_font_size`]）
    fitted_sizes: std::cell::RefCell<HashMap<FitKey, f32>>,
    /// 量過的文字筆畫範圍（見 `reach`）
    inks_seen: reach::InkCache,
    /// 圖示磚點陣圖示的 GPU 點陣圖快取（見 `tile_paint`）
    tile_bitmaps: std::cell::RefCell<tile_paint::TileBitmapCache>,
    /// 相簿照片的 GPU 點陣圖快取（見 `photo_paint`）
    photo_bitmaps: std::cell::RefCell<photo_paint::PhotoBitmapCache>,
    /// 打好光的月亮（見 `moon_paint`）
    moons: std::cell::RefCell<moon_paint::MoonCache>,
    /// 算好的唱片（見 `live_paint`）
    discs: std::cell::RefCell<live_paint::DiscCache>,
}

/// 每次呼叫都不同，不同的繪圖資源之間也不會重複。
fn next_epoch() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// [`fit_custom_font_size`] 的快取鍵。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FitKey {
    family: String,
    content: String,
    size_tenths: i32,
    weight: u16,
    tabular_nums: bool,
    avail_tenths: i32,
    heavier: glass::Heavier,
}

impl PaintResourceCache {
    /// 取得（必要時建立並快取）指定矩形的連續曲率圓角幾何。
    fn squircle(
        &mut self,
        factory: &ID2D1Factory1,
        rect: D2D_RECT_F,
        radius: f32,
    ) -> Result<ID2D1PathGeometry1, RenderError> {
        #[allow(clippy::cast_possible_truncation)]
        let quantize = |v: f32| (v * 4.0).round() as i32;
        let key = [
            quantize(rect.left),
            quantize(rect.top),
            quantize(rect.right),
            quantize(rect.bottom),
            quantize(radius),
        ];
        if let Some(cached) = self.squircles.get(&key) {
            return Ok(cached.clone());
        }
        // SAFETY: `factory` 為有效共享工廠；幾何建立不依賴繪製狀態。
        let geometry = unsafe { squircle_geometry(factory, rect, radius)? };
        // 尺寸種類有限（每種卡片尺寸兩個外形）；異常成長時整批清空避免無上限累積
        if self.squircles.len() >= 32 {
            self.squircles.clear();
        }
        self.squircles.insert(key, geometry.clone());
        Ok(geometry)
    }

    /// 建立資源快取，偵測本機字型建立共用字體系統並預建圓頭筆畫樣式。
    #[must_use]
    pub fn new(gpu: &SharedGpuDevice) -> Self {
        let fonts = FontSystem::new(&gpu.dwrite_factory);

        // SAFETY: `d2d_factory` 為有效共享工廠。
        let (round_stroke, dashed_stroke) = unsafe {
            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let round =
                ID2D1Factory::CreateStrokeStyle(&gpu.d2d_factory, &raw const stroke_props, None)
                    .ok();
            let dash_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_FLAT,
                endCap: D2D1_CAP_STYLE_FLAT,
                dashCap: D2D1_CAP_STYLE_FLAT,
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                ..Default::default()
            };
            let dash_pattern = [2.5_f32, 3.0_f32];
            let dashed = ID2D1Factory::CreateStrokeStyle(
                &gpu.d2d_factory,
                &raw const dash_props,
                Some(&dash_pattern),
            )
            .ok();
            (round, dashed)
        };

        Self {
            formats: std::cell::RefCell::new(HashMap::with_capacity(24)),
            fonts,
            fonts_epoch: next_epoch(),
            round_stroke,
            dashed_stroke,
            layout_engine: LayoutEngine::new(),
            squircles: HashMap::with_capacity(8),
            shadow_bitmaps: HashMap::with_capacity(8),
            shadow_clips: HashMap::with_capacity(8),
            heavier: std::cell::Cell::new(0),
            ink: None,
            inks: None,
            cover: None,
            held: InkMemory::default(),
            caption: None,
            glyph: std::cell::Cell::new(None),
            hide_content: std::cell::Cell::new(false),
            under_glass: crate::wallpaper::SharpWallpapers::default(),
            text_layer: None,
            active_font_family: std::cell::RefCell::new(String::new()),
            fitted_sizes: std::cell::RefCell::new(HashMap::new()),
            inks_seen: reach::InkCache::default(),
            tile_bitmaps: std::cell::RefCell::new(tile_paint::TileBitmapCache::default()),
            photo_bitmaps: std::cell::RefCell::new(photo_paint::PhotoBitmapCache::default()),
            discs: std::cell::RefCell::new(live_paint::DiscCache::default()),
            moons: std::cell::RefCell::default(),
        }
    }

    /// 釋放已經沒有卡片使用的照片點陣圖（卡片移除、收起或換掉資料夾之後）。
    pub fn trim_photos(&mut self) {
        self.photo_bitmaps.borrow_mut().evict_stale();
    }

    /// 釋放下次繪製時會自動重新產生的點陣圖（投影、文字層、照片與圖示的複本）：桌面長時間看不到時使用。
    /// 卡片目前的畫面不受影響。只留在 GPU 上的相簿照片不釋放，否則回來時沒有像素可畫。
    pub fn release_rebuildable(&mut self) {
        self.text_layer = None;
        self.shadow_bitmaps.clear();
        self.tile_bitmaps = std::cell::RefCell::default();
        self.photo_bitmaps.borrow_mut().release_rebuildable();
        self.discs = std::cell::RefCell::default();
        self.moons = std::cell::RefCell::default();
    }

    /// 重新載入使用者免安裝字型檔並清空文字格式快取，使新匯入或刪除的字型立即於下一幀生效。
    pub fn reload_custom_fonts(&mut self, font_files: &[std::path::PathBuf]) {
        self.formats.borrow_mut().clear();
        self.fitted_sizes.borrow_mut().clear();
        self.inks_seen.clear();
        self.fonts.reload_custom_fonts(font_files);
        self.fonts_epoch = next_epoch();
    }

    /// 以系統字型量測單行文字寬度 (DIP)：與繪製同一套 DirectWrite 量測（桌面輕量提示的版面用）。
    #[must_use]
    pub fn measure_text_width(
        &self,
        gpu: &SharedGpuDevice,
        text: &str,
        size: f32,
        weight: u16,
    ) -> f32 {
        let measurer = DirectWriteMeasurer {
            dwrite: &gpu.dwrite_factory,
            formats: &self.formats,
            fonts: &self.fonts,
            audit_family: None,
            heavier: 0,
        };
        measurer.measure_text(text, size, weight, false, None).0
    }

    /// 以系統字型量測在 `max_width` 內換行後的 `(最寬一行, 行數)`（桌面輕量提示的說明文字）。
    #[must_use]
    pub fn measure_wrapped_text(
        &self,
        gpu: &SharedGpuDevice,
        text: &str,
        size: f32,
        weight: u16,
        max_width: f32,
    ) -> (f32, u32) {
        let Ok(layout) = wrapped_text_layout(gpu, self, text, size, weight, max_width) else {
            return (max_width, 1);
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        // SAFETY: `layout` 為剛建立的有效文字版面；輸出參數為區域變數。
        if unsafe { layout.GetMetrics(&raw mut metrics) }.is_err() {
            return (max_width, 1);
        }
        (
            metrics.widthIncludingTrailingWhitespace.min(max_width),
            metrics.lineCount.max(1),
        )
    }

    /// 與 [`Self::measure_wrapped_text`] 相同，但在需要換行時把各行寬度平均：先算出在 `max_width`
    /// 內需要幾行，再以「總寬 ÷ 行數」（多留一個字）重新換行，最後一行不會只剩幾個字。
    /// 行數變多時退回 `max_width` 的結果。文字自己用 `\n` 分行時照原樣換行（見 [`balance_wrap`]）。
    #[must_use]
    pub fn measure_balanced_wrap(
        &self,
        gpu: &SharedGpuDevice,
        text: &str,
        size: f32,
        weight: u16,
        max_width: f32,
    ) -> (f32, u32) {
        let greedy = self.measure_wrapped_text(gpu, text, size, weight, max_width);
        if greedy.1 <= 1 || !balance_wrap(text) {
            return greedy;
        }
        let total = self.measure_text_width(gpu, text, size, weight);
        #[allow(clippy::cast_precision_loss)]
        let target = (total / greedy.1 as f32 + size).ceil().min(max_width);
        let balanced = self.measure_wrapped_text(gpu, text, size, weight, target);
        if balanced.1 == greedy.1 {
            balanced
        } else {
            greedy
        }
    }

    /// 單行文字在 `max_width` 內以省略號截斷後實際的寬度 (DIP)：提示的主文字以它決定膠囊寬度，
    /// 截斷後左右內距仍相等。
    #[must_use]
    pub fn measure_trimmed_width(
        &self,
        gpu: &SharedGpuDevice,
        text: &str,
        size: f32,
        weight: u16,
        max_width: f32,
    ) -> f32 {
        let full = self.measure_text_width(gpu, text, size, weight);
        if full <= max_width {
            return full;
        }
        let Ok(layout) = single_line_layout(gpu, self, text, (size, weight), (max_width, 100.0))
        else {
            return max_width;
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        // SAFETY: `layout` 為剛建立的有效文字版面；輸出參數為區域變數。
        if unsafe { layout.GetMetrics(&raw mut metrics) }.is_err() {
            return max_width;
        }
        metrics.width.clamp(0.0, max_width)
    }
}

/// 自訂字型比系統字型寬時，繪製階段最多縮小到原字級的這個比例；再放不下才省略。
const CUSTOM_FONT_MIN_FIT_SCALE: f32 = 0.78;

/// 真實 DirectWrite 文字寬高量測器（複用快取之 `IDWriteTextFormat`，同步考量行內向量圖示寬度）。
///
/// **排版一律以系統字型度量**：卡片版面是依系統字型設計的，使用者換字型不應改變版面；
/// 自訂字型在繪製時才縮放放入同一位置（見 [`draw_text`]）。`audit_family` 只供版面稽核：
/// 回報「自訂字型縮到下限後」與系統字型兩者較寬的寬度，用來找出縮放後仍放不下的文字。
struct DirectWriteMeasurer<'a> {
    dwrite: &'a IDWriteFactory,
    formats: &'a FormatCache,
    fonts: &'a FontSystem,
    audit_family: Option<&'a str>,
    /// 透明卡片的字重補償（與繪製相同）
    heavier: glass::Heavier,
}

impl DirectWriteMeasurer<'_> {
    /// 以指定字族量測單行文字（`None` 為系統預設字型）；失敗回傳 `None`。
    fn measure_with(
        &self,
        family: Option<&str>,
        wide: &[u16],
        size: f32,
        weight: u16,
        tabular_nums: bool,
        avail_w: f32,
    ) -> Option<(f32, f32)> {
        let fmt = cached_text_format(
            self.dwrite,
            self.fonts,
            self.formats,
            family,
            size,
            weight,
            0,
            false,
        )
        .ok()?;
        // SAFETY: `wide` 生命週期涵蓋 `CreateTextLayout` 與 `GetMetrics` 呼叫；`formats` 僅於單一 UI 執行緒借用。
        unsafe {
            let layout = self
                .dwrite
                .CreateTextLayout(wide, &fmt, avail_w, 256.0)
                .ok()?;
            self.fonts
                .refine_layout(&layout, wide.len(), clamp_font_size(size), tabular_nums);
            if family.is_some_and(|f| !f.is_empty()) {
                self.fonts
                    .refine_custom_layout(&layout, wide, clamp_font_size(size), tabular_nums);
            }
            let eff_weight = self.fonts.effective_weight_for_family(family, weight);
            self.fonts.soften_cjk_runs(
                &layout,
                wide,
                glass::clear_cjk_weight(self.heavier, eff_weight),
            );
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&raw mut metrics).ok()?;
            Some((metrics.widthIncludingTrailingWhitespace, metrics.height))
        }
    }
}

impl TextMeasurer for DirectWriteMeasurer<'_> {
    /// 字重補償不同的卡片寬度也不同：同樣的內容不可沿用另一種濃度的排版。
    fn variant(&self) -> u8 {
        self.heavier
    }

    fn measure_text(
        &self,
        content: &str,
        size: f32,
        weight: u16,
        tabular_nums: bool,
        max_width: Option<f32>,
    ) -> (f32, f32) {
        // 行程的彩色細直條與直條圖的一根：高度由字級決定；`[col]` 的寬度另由節點指定
        if content == "[col]" {
            return (3.0, size * 1.25);
        }
        if content == "[bar]" {
            return (3.0, (size * 1.25).max(14.0));
        }
        let (icon_opt, raw_text) = split_inline_icon(content);
        let text_part = raw_text
            .strip_prefix("[today]")
            .or_else(|| raw_text.strip_prefix("[center]"))
            .or_else(|| raw_text.strip_prefix("[dot]"))
            .map_or(raw_text, str::trim);
        let icon_extra_w = if icon_opt.is_some() {
            inline_icon_size(size)
                + if text_part.is_empty() {
                    0.0
                } else {
                    INLINE_ICON_GAP
                }
        } else {
            0.0
        };
        if text_part.is_empty() {
            // 排版座標取整數：寬度也取整數，圖示才不會因所在位置少掉 1 DIP
            return (icon_extra_w.max(size * 1.1).ceil(), (size * 1.32).max(15.0));
        }
        #[allow(clippy::cast_precision_loss)]
        let approx = (
            icon_extra_w + (text_part.chars().count() as f32) * size * 0.6,
            size * 1.35,
        );
        let (weight, tabular_nums) =
            glass::clear_type(self.heavier, text_part, weight, tabular_nums);
        let wide: Vec<u16> = text_part.encode_utf16().collect();
        let avail_w = max_width
            .filter(|w| w.is_finite() && *w > 0.0)
            .map_or(2048.0, |w| (w - icon_extra_w).max(1.0));
        let Some((mut width, height)) =
            self.measure_with(None, &wide, size, weight, tabular_nums, avail_w)
        else {
            return approx;
        };
        // 繪製時最壞縮到下限字級：直接以下限字級量測（字級連動字距讓小字較鬆，不能用線性比例估算）
        if let Some((floor_w, _)) = self.audit_family.and_then(|fam| {
            self.measure_with(
                Some(fam),
                &wide,
                size * CUSTOM_FONT_MIN_FIT_SCALE,
                weight,
                tabular_nums,
                4096.0,
            )
        }) {
            width = width.max(floor_w);
        }
        (
            (icon_extra_w + width).ceil().max(1.0),
            height.ceil().max(size * 1.24),
        )
    }
}

/// 行內圖示與後方文字的固定間距 (DIP)。
const INLINE_ICON_GAP: f32 = 5.0;

/// 行內向量圖示邊長（依字級連動，量測與繪製共用同一公式）。
fn inline_icon_size(font_size: f32) -> f32 {
    (font_size * 1.12).clamp(11.0, 22.0)
}

/// 單一小工具視窗之 `IDCompositionSurface` 渲染表面（無每視窗 SwapChain、零 `VSync` 阻塞、共享繪圖資源快取）。
pub struct WidgetSurface {
    dcomp_target: IDCompositionTarget,
    dcomp_visual: IDCompositionVisual,
    dcomp_surface: IDCompositionSurface,
    width_px: u32,
    height_px: u32,
    /// 視覺物件的不透明度介面（[`Self::set_composition_motion`] 第一次使用時取得並快取）
    motion: CompositionMotion,
    /// 每一格要畫多少（見 `repaint`）
    frames: repaint::CardFrames,
}

/// [`WidgetSurface`] 的 DirectComposition 動態支援（第一次使用時判斷，之後沿用）。
enum CompositionMotion {
    /// 還沒用過
    Unknown,
    /// 可用：`IDCompositionVisual3`（`SetOpacity2`）
    Ready(windows::Win32::Graphics::DirectComposition::IDCompositionVisual3),
    /// 不支援或曾經失敗：呼叫端改以 Direct2D 逐幀重畫
    Unsupported,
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
        Self::attach_layer(gpu, hwnd, width_px, height_px, true)
    }

    /// 同 [`Self::attach`]，但畫在子視窗後面：原生的輸入欄疊在自繪的面板上。
    pub(crate) fn attach_behind_children(
        gpu: &SharedGpuDevice,
        hwnd: HWND,
        width_px: u32,
        height_px: u32,
    ) -> Result<Self, RenderError> {
        Self::attach_layer(gpu, hwnd, width_px, height_px, false)
    }

    fn attach_layer(
        gpu: &SharedGpuDevice,
        hwnd: HWND,
        width_px: u32,
        height_px: u32,
        topmost: bool,
    ) -> Result<Self, RenderError> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        let dcomp = gpu.dcomp_desktop()?;

        // SAFETY: 所有 DirectComposition 物件透過共享 `IDCompositionDesktopDevice` 建立並綁定於 `WidgetSurface`。
        unsafe {
            let dcomp_target = dcomp
                .CreateTargetForHwnd(hwnd, topmost)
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
                motion: CompositionMotion::Unknown,
                frames: repaint::CardFrames::default(),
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
            self.frames.forget();
            self.width_px = w;
            self.height_px = h;
            Ok(())
        }
    }

    /// 以 DirectComposition 設定整個表面的不透明度與 2D 轉換（實體像素；**不呼叫 `Commit()`**）。
    /// 桌面輕量提示的進場、退場以它做位移、縮放與淡入淡出，內容不必逐幀重畫（`FP-100`）。
    ///
    /// # Errors
    /// 視覺物件不支援 `IDCompositionVisual3`（不透明度）或設定失敗時回傳 [`RenderError`]；呼叫端
    /// 應改回以 Direct2D 逐幀重畫。
    pub fn set_composition_motion(
        &mut self,
        opacity: f32,
        transform: &Matrix3x2,
    ) -> Result<(), RenderError> {
        use windows::Win32::Graphics::DirectComposition::IDCompositionVisual3;
        use windows::core::Interface;
        if matches!(self.motion, CompositionMotion::Unknown) {
            let visual3: windows::core::Result<IDCompositionVisual3> = self.dcomp_visual.cast();
            self.motion = visual3.map_or(CompositionMotion::Unsupported, CompositionMotion::Ready);
        }
        let visual3 = match &self.motion {
            CompositionMotion::Ready(v) => v.clone(),
            CompositionMotion::Unknown | CompositionMotion::Unsupported => {
                return Err(RenderError::DeviceInit(
                    "IDCompositionVisual3 unavailable".to_string(),
                ));
            }
        };
        // SAFETY: `dcomp_visual` 與 `visual3`（同一個視覺物件）於 `self` 存活期間有效；只設定屬性，
        // 下一次 `Commit()` 才生效。
        let result = unsafe {
            visual3
                .SetOpacity2(opacity.clamp(0.0, 1.0))
                .map_err(|e| classify_dx_error("SetOpacity2(toast)", &e))
                .and_then(|()| {
                    self.dcomp_visual
                        .SetTransform2(std::ptr::from_ref(transform))
                        .map_err(|e| classify_dx_error("SetTransform2(toast)", &e))
                })
        };
        if result.is_err() {
            // 盡量還原成不透明、沒有轉換（呼叫端改以 Direct2D 重畫），之後不再嘗試
            let identity = IDENTITY_TRANSFORM;
            // SAFETY: 同上；`identity` 在呼叫期間存活。
            unsafe {
                let _ = visual3.SetOpacity2(1.0);
                let _ = self.dcomp_visual.SetTransform2(&raw const identity);
            }
            self.motion = CompositionMotion::Unsupported;
        }
        result
    }

    /// 卡片離開桌面：整個表面淡出並以中心縮小，內容不重畫（**不呼叫 `Commit()`**）。
    ///
    /// # Errors
    /// 見 [`Self::set_composition_motion`]。
    pub fn set_exit_motion(&mut self, opacity: f32, scale: f32) -> Result<(), RenderError> {
        #[allow(clippy::cast_precision_loss)]
        let shift = |px: u32| px as f32 * 0.5 * (1.0 - scale);
        let shrunk = Matrix3x2 {
            M11: scale,
            M12: 0.0,
            M21: 0.0,
            M22: scale,
            M31: shift(self.width_px),
            M32: shift(self.height_px),
        };
        self.set_composition_motion(opacity, &shrunk)
    }

    /// 桌面輕量提示這一幀的進退場動態（[`crate::toast::composition_matrix`]；**不呼叫 `Commit()`**）。
    ///
    /// # Errors
    /// 見 [`Self::set_composition_motion`]。
    pub fn apply_toast_motion(
        &mut self,
        motion: crate::toast::ToastMotion,
        body: (f32, f32),
        dpi_scale: f32,
    ) -> Result<(), RenderError> {
        let [m11, m12, m21, m22, m31, m32] =
            crate::toast::composition_matrix(motion, body, dpi_scale);
        self.set_composition_motion(
            motion.alpha,
            &Matrix3x2 {
                M11: m11,
                M12: m12,
                M21: m21,
                M22: m22,
                M31: m31,
                M32: m32,
            },
        )
    }

    /// 繪製單幀至 `IDCompositionSurface`（**不呼叫 `Commit()`**，由呼叫端畫完所有變動小工具後統一 `gpu.commit()`）。
    ///
    /// 回傳本幀排版後的 [`DrawPrimitive`] 清單（可供宿主快取按鈕座標進行點擊 Hit-Test）。
    /// `moving` 為數值或走勢圖動畫中的節點索引（[`crate::WidgetAnimator::moving_nodes`]）：
    /// 有的話不動的內容只畫一次，之後每一格只重畫會動的範圍，看不出變化的那幾格不畫。
    /// 其他時候只重畫與畫面上不同的範圍；[`Self::last_draw`] 是這一次實際畫了什麼。
    ///
    /// # Errors
    /// 排版、Direct2D 繪製或裝置遺失時回傳 [`RenderError`]。
    pub fn draw_frame(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &mut PaintResourceCache,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
        moving: &[usize],
    ) -> Result<Vec<DrawPrimitive>, RenderError> {
        let dpi_scale = packet.dpi_scale.max(0.5);
        let surface = &self.dcomp_surface;
        let size = (self.width_px, self.height_px);
        self.frames.draw(
            gpu,
            resources,
            packet,
            wallpaper,
            moving,
            size,
            &mut |rect, paint| {
                let mut offset = POINT::default();
                // SAFETY: `IDCompositionSurface::BeginDraw` 與 `EndDraw` 成對執行；回傳的 `ID2D1DeviceContext` 必須在 `EndDraw` 前釋放。
                // 只更新一部分時，`rect` 在呼叫期間存活且位於表面之內（建立或換尺寸後的第一幀一定整張重畫）。
                unsafe {
                    let ctx: ID2D1DeviceContext = surface
                        .BeginDraw(rect.as_ref().map(std::ptr::from_ref), &raw mut offset)
                        .map_err(|e| classify_dx_error("IDCompositionSurface::BeginDraw", &e))?;
                    ctx.SetDpi(dpi_scale * 96.0, dpi_scale * 96.0);
                    // 傳回的位移對應更新範圍的左上角
                    let (left, top) = rect.map_or((0, 0), |r| (r.left, r.top));
                    #[allow(clippy::cast_precision_loss)]
                    let shift = |px: i32| px as f32 / dpi_scale;
                    ctx.SetTransform(&Matrix3x2::translation(
                        shift(offset.x - left),
                        shift(offset.y - top),
                    ));
                    let drawn = paint(&ctx);
                    // 必須先 drop `ID2D1DeviceContext` 再呼叫 `IDCompositionSurface::EndDraw`
                    drop(ctx);
                    let ended = surface
                        .EndDraw()
                        .map_err(|e| classify_dx_error("IDCompositionSurface::EndDraw", &e));
                    drawn?;
                    ended
                }
            },
        )
    }

    /// 上一次 [`Self::draw_frame`] 實際畫了什麼；[`Drawn::Nothing`] 時不必送出。
    #[must_use]
    pub const fn last_draw(&self) -> Drawn {
        self.frames.last()
    }

    /// 拖移或滑移中：透明卡片只有顏色隨桌布微調時，不必每一格都重畫。
    pub fn set_roaming(&mut self, roaming: bool) {
        self.frames.roam(roaming);
    }

    /// 內容換成另一種樣子時的交叉淡化：`left` 為舊畫面還剩多少（[`crate::WidgetAnimator::content_fade`]），
    /// 每次 [`Self::draw_frame`] 之前設定。大於 0 的第一格把目前的畫面留成一張位圖，回到 0 就釋放。
    pub const fn set_content_fade(&mut self, left: f32) {
        self.frames.fade_from(left);
    }

    /// 釋放交叉淡化留著的舊畫面：桌面長時間看不到時使用，回來後直接畫目前的內容。
    pub fn release_outgoing(&mut self) {
        self.frames.drop_old();
    }

    /// 顏色還沒跟上目前的位置，下一次仍要呼叫 [`Self::draw_frame`]。
    #[must_use]
    pub const fn is_behind(&self) -> bool {
        self.frames.is_behind()
    }

    /// 繪製一幀桌面輕量提示（`FP-69`；**不呼叫 `Commit()`**）。表面尺寸應為提示本體加上
    /// 四周 [`crate::toast::SHADOW_OUTSET`]。
    ///
    /// # Errors
    /// Direct2D 繪製失敗或裝置遺失時回傳 [`RenderError`]。
    pub fn draw_toast(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &PaintResourceCache,
        packet: &crate::toast::ToastPacket<'_>,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> Result<(), RenderError> {
        let dpi_scale = packet.dpi_scale.max(0.5);
        let dpi = dpi_scale * 96.0;
        let mut offset = POINT::default();
        // SAFETY: `BeginDraw` 與 `EndDraw` 成對執行；裝置內容在 `EndDraw` 前釋放。
        unsafe {
            let ctx: ID2D1DeviceContext = self
                .dcomp_surface
                .BeginDraw(None, &raw mut offset)
                .map_err(|e| classify_dx_error("IDCompositionSurface::BeginDraw(toast)", &e))?;
            ctx.SetDpi(dpi, dpi);
            #[allow(clippy::cast_precision_loss)]
            ctx.SetTransform(&Matrix3x2::translation(
                offset.x as f32 / dpi_scale,
                offset.y as f32 / dpi_scale,
            ));
            let draw_res = draw_toast_into(&ctx, gpu, resources, packet, wallpaper);
            drop(ctx);
            let end_res = self
                .dcomp_surface
                .EndDraw()
                .map_err(|e| classify_dx_error("IDCompositionSurface::EndDraw(toast)", &e));
            draw_res?;
            end_res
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

            // Direct2D 離屏目標採預乘 Alpha（Premultiplied BGRA），而標準 PNG (`32bppBGRA`) 為直通 Alpha；
            // 寫出前反預乘半透明邊緣像素，消除淺色卡片外緣的 1px 深灰反鋸齒描邊。
            let mut straight_bgra = self.bgra_pixels.clone();
            for px in straight_bgra.chunks_exact_mut(4) {
                let a = u16::from(px[3]);
                if a > 0 && a < 255 {
                    let half = a / 2;
                    for ch in &mut px[..3] {
                        #[allow(clippy::cast_possible_truncation)]
                        {
                            *ch = ((u16::from(*ch) * 255 + half) / a).min(255) as u8;
                        }
                    }
                }
            }

            let stride = self.width_px * 4;
            frame
                .WritePixels(self.height_px, stride, &straight_bgra)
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

/// 留在共用繪圖裝置上的一張圖（96 DPI）；只能畫在同一個裝置的內容上。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuImage {
    /// 像素寬度
    pub width_px: u32,
    /// 像素高度
    pub height_px: u32,
    pub(crate) bitmap: ID2D1Bitmap1,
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

    /// 重新載入使用者免安裝字型檔（供縮圖與離屏預覽同步使用自訂字型）。
    pub fn reload_custom_fonts(&mut self, font_files: &[std::path::PathBuf]) {
        self.resources.reload_custom_fonts(font_files);
    }

    /// 以實際的 `DirectWrite` 文字量測排版並稽核：回報溢出卡片、被壓扁、重疊或被截斷的內容。
    ///
    /// `font_family` 為卡片字型覆寫（`None` 為系統預設），自訂字型的字寬不同，必須分別稽核。
    ///
    /// # Errors
    /// 排版失敗時回傳 [`RenderError`]。
    pub fn audit_layout(
        &mut self,
        gpu: &SharedGpuDevice,
        nodes: &[deskkit_common::FlatUiNode],
        width_dip: f32,
        height_dip: f32,
        font_family: Option<&str>,
    ) -> Result<Vec<LayoutIssue>, RenderError> {
        let padding = nodes
            .iter()
            .find(|n| n.parent.is_none())
            .map_or(0.0, |root| root.style.padding);
        let mut found: Vec<LayoutIssue> = Vec::new();
        // 透明卡片的字重較重、數字等寬：另外量一次，只列出因此多出來的問題
        for heavier in [0, glass::HEAVIER_FULL] {
            let measurer = DirectWriteMeasurer {
                dwrite: &gpu.dwrite_factory,
                formats: &self.resources.formats,
                fonts: &self.resources.fonts,
                audit_family: font_family,
                heavier,
            };
            let primitives = self
                .resources
                .layout_engine
                .compute_flat(nodes, width_dip, height_dip, &measurer)?;
            let mut issues = audit_primitives_with_padding(
                &primitives,
                width_dip,
                height_dip,
                padding,
                &measurer,
            );
            if heavier > 0 {
                let known = |kind| found.iter().filter(|i| i.kind == kind).count();
                let count =
                    |all: &[LayoutIssue], kind| all.iter().filter(|i| i.kind == kind).count();
                let all = issues.clone();
                issues.retain(|i| count(&all, i.kind) > known(i.kind));
                for issue in &mut issues {
                    issue.detail.insert_str(0, "（全透明）");
                }
            }
            found.append(&mut issues);
        }
        Ok(found)
    }

    /// 量測用：每段文字的內容、位置（卡片 DIP：左、上、右、下）與實際字色。
    ///
    /// # Errors
    /// 排版失敗時回傳 [`RenderError`]。
    pub fn text_inks(
        &mut self,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> Result<Vec<(String, [f32; 4], ColorRgba)>, RenderError> {
        let measurer = DirectWriteMeasurer {
            dwrite: &gpu.dwrite_factory,
            formats: &self.resources.formats,
            fonts: &self.resources.fonts,
            audit_family: None,
            heavier: card_heavier(packet),
        };
        let primitives = self.resources.layout_engine.compute_flat(
            &packet.nodes,
            packet.width_dip,
            packet.height_dip,
            &measurer,
        )?;
        let wallpaper =
            wallpaper.map(|w| w.at(packet.screen_origin_px.0, packet.screen_origin_px.1));
        let look = card_palette(packet, wallpaper, None);
        let blocks = block_looks(
            packet,
            wallpaper,
            &look,
            &primitives,
            &mut InkMemory::default(),
        );
        Ok(primitives
            .into_iter()
            .enumerate()
            .filter_map(|(at, p)| match p.kind {
                PrimitiveKind::Text { content, color, .. } if !content.starts_with('[') => Some((
                    content,
                    [p.x, p.y, p.x + p.width, p.y + p.height],
                    blocks
                        .as_ref()
                        .and_then(|b| b.palette(at))
                        .map_or(&look.palette, |(palette, _)| palette)
                        .resolve_text_semantic(color),
                )),
                PrimitiveKind::RingGauge { ref label, .. } => {
                    let rect = caption_rect(&p)?;
                    let blocks = blocks.as_ref()?;
                    let (_, (palette, _)) = blocks.captions.iter().find(|(of, _)| *of == at)?;
                    Some((label.clone(), rect, palette.text_secondary))
                }
                _ => None,
            })
            .collect())
    }

    /// 量測用：同一張卡片只畫內容以外的部分（底色、文字陰影與邊框）。
    ///
    /// # Errors
    /// 排版、繪製或 CPU 回讀失敗時回傳 [`RenderError`]。
    pub fn render_without_content(
        &mut self,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> Result<OffscreenFrame, RenderError> {
        self.resources.hide_content.set(true);
        let frame = self.render_to_frame(gpu, packet, wallpaper);
        self.resources.hide_content.set(false);
        frame
    }

    /// 管理中心的預覽圖：透明卡片在桌面上透出真正的桌布，這裡把同一塊清楚的桌布畫在卡片裡，
    /// 否則字色依桌布選擇、底下卻是管理中心的底色。
    ///
    /// # Errors
    /// 排版、繪製或 CPU 回讀失敗時回傳 [`RenderError`]。
    pub fn render_over_wallpaper(
        &mut self,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> Result<OffscreenFrame, RenderError> {
        self.prepare_under_glass(gpu, packet, wallpaper);
        self.render_to_frame(gpu, packet, wallpaper)
    }

    /// 這張透明卡片要用、還沒解碼的清楚桌布。先在背景執行緒 [`SharpSource::decode`] 再交給
    /// [`Self::put_wallpaper`]，繪製時就不必停下來解碼。
    ///
    /// [`SharpSource::decode`]: crate::wallpaper::SharpSource::decode
    #[must_use]
    pub fn missing_wallpaper(
        &self,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> Option<crate::wallpaper::SharpSource> {
        let here = wallpaper.map(|w| w.at(packet.screen_origin_px.0, packet.screen_origin_px.1));
        here.filter(|_| card_palette(packet, here, None).blur < 0.999)
            .and_then(|here| self.resources.under_glass.missing(here))
    }

    /// 放入背景解碼好的清楚桌布。
    pub fn put_wallpaper(&mut self, gpu: &SharedGpuDevice, pixels: &crate::wallpaper::SharpPixels) {
        self.resources.under_glass.put(gpu, pixels);
    }

    /// 先排好版面；接著繪製同一個 `packet` 時直接沿用。
    ///
    /// # Errors
    /// 排版失敗時回傳 [`RenderError`]。
    pub fn lay_out(
        &mut self,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
    ) -> Result<(), RenderError> {
        self.primitives_of(gpu, packet).map(drop)
    }

    fn primitives_of(
        &mut self,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
    ) -> Result<Vec<DrawPrimitive>, RenderError> {
        let measurer = DirectWriteMeasurer {
            dwrite: &gpu.dwrite_factory,
            formats: &self.resources.formats,
            fonts: &self.resources.fonts,
            audit_family: None,
            heavier: card_heavier(packet),
        };
        self.resources.layout_engine.compute_flat(
            &packet.nodes,
            packet.width_dip,
            packet.height_dip,
            &measurer,
        )
    }

    fn prepare_under_glass(
        &mut self,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
    ) {
        let here = wallpaper.map(|w| w.at(packet.screen_origin_px.0, packet.screen_origin_px.1));
        let clear = here.filter(|_| card_palette(packet, here, None).blur < 0.999);
        if let (Some(all), Some(here)) = (wallpaper, clear) {
            self.resources.under_glass.prepare(gpu, all, here);
        }
    }

    /// 將 [`RenderPacket`] 繪製至離屏 Direct2D Bitmap 並回讀 BGRA 像素緩衝區。
    ///
    /// # Errors
    /// 排版、繪製或 CPU 回讀失敗時回傳 [`RenderError`]。
    pub fn render_to_frame(
        &mut self,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> Result<OffscreenFrame, RenderError> {
        self.render_with(gpu, packet, |resources, size, dpi, primitives| {
            // SAFETY: `capture_offscreen` 在有效的 `BeginDraw`/`EndDraw` 區間內呼叫繪製函式。
            unsafe {
                capture_offscreen(gpu, size.0, size.1, dpi, &mut |ctx| {
                    draw_packet_into_context(ctx, gpu, resources, packet, primitives, wallpaper)
                })
            }
        })
    }

    /// 與 [`Self::render_over_wallpaper`] 相同的圖，留在共用繪圖裝置上：不回讀像素，
    /// 呼叫端的執行緒不必停下來等繪圖裝置畫完。
    ///
    /// # Errors
    /// 排版或繪製失敗時回傳 [`RenderError`]。
    pub fn render_over_wallpaper_on_gpu(
        &mut self,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> Result<GpuImage, RenderError> {
        self.prepare_under_glass(gpu, packet, wallpaper);
        self.render_with(gpu, packet, |resources, size, dpi, primitives| {
            // SAFETY: `draw_offscreen` 在有效的 `BeginDraw`/`EndDraw` 區間內呼叫繪製函式。
            let (_, bitmap) = unsafe {
                draw_offscreen(gpu, size, (dpi, 96.0), &mut |ctx| {
                    draw_packet_into_context(ctx, gpu, resources, packet, primitives, wallpaper)
                })
            }?;
            Ok(GpuImage {
                width_px: size.0,
                height_px: size.1,
                bitmap,
            })
        })
    }

    /// 排版後交給 `draw`（像素尺寸、DPI 與排好的原語）。
    fn render_with<T>(
        &mut self,
        gpu: &SharedGpuDevice,
        packet: &RenderPacket,
        draw: impl FnOnce(
            &mut PaintResourceCache,
            (u32, u32),
            f32,
            &[DrawPrimitive],
        ) -> Result<T, RenderError>,
    ) -> Result<T, RenderError> {
        let dpi_scale = packet.dpi_scale.max(0.5);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let width_px = ((packet.width_dip + 2.0 * packet.outset_dip) * dpi_scale)
            .round()
            .max(1.0) as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let height_px = ((packet.height_dip + 2.0 * packet.outset_dip) * dpi_scale)
            .round()
            .max(1.0) as u32;
        let dpi = dpi_scale * 96.0;

        let primitives = self.primitives_of(gpu, packet)?;

        let resources = &mut self.resources;
        // 每張離屏圖互不相關，不沿用上一張的字色
        resources.held = InkMemory::default();
        draw(resources, (width_px, height_px), dpi, &primitives)
    }

    /// 離屏繪製一張桌面輕量提示（`--render-preview` 的驗證圖，`FP-69`）；含四周投影外擴邊。
    ///
    /// # Errors
    /// 繪製或 CPU 回讀失敗時回傳 [`RenderError`]。
    pub fn render_toast_to_frame(
        &mut self,
        gpu: &SharedGpuDevice,
        packet: &crate::toast::ToastPacket<'_>,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> Result<OffscreenFrame, RenderError> {
        let scale = packet.dpi_scale.max(0.5);
        let outset = crate::toast::SHADOW_OUTSET;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let width_px = ((packet.layout.width + 2.0 * outset) * scale)
            .round()
            .max(1.0) as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let height_px = ((packet.layout.height + 2.0 * outset) * scale)
            .round()
            .max(1.0) as u32;
        let resources = &self.resources;
        // SAFETY: `capture_offscreen` 在有效的 `BeginDraw`/`EndDraw` 區間內呼叫繪製函式。
        unsafe {
            capture_offscreen(gpu, width_px, height_px, scale * 96.0, &mut |ctx| {
                draw_toast_into(ctx, gpu, resources, packet, wallpaper)
            })
        }
    }

    /// 以系統字型量測單行文字寬度 (DIP)（桌面輕量提示的版面用）。
    #[must_use]
    pub fn measure_text_width(
        &self,
        gpu: &SharedGpuDevice,
        text: &str,
        size: f32,
        weight: u16,
    ) -> f32 {
        self.resources.measure_text_width(gpu, text, size, weight)
    }

    /// 以系統字型量測換行後的 `(最寬一行, 行數)`（見 [`PaintResourceCache::measure_wrapped_text`]）。
    #[must_use]
    pub fn measure_wrapped_text(
        &self,
        gpu: &SharedGpuDevice,
        text: &str,
        size: f32,
        weight: u16,
        max_width: f32,
    ) -> (f32, u32) {
        self.resources
            .measure_wrapped_text(gpu, text, size, weight, max_width)
    }

    /// 平均各行寬度的換行量測（見 [`PaintResourceCache::measure_balanced_wrap`]）。
    #[must_use]
    pub fn measure_balanced_wrap(
        &self,
        gpu: &SharedGpuDevice,
        text: &str,
        size: f32,
        weight: u16,
        max_width: f32,
    ) -> (f32, u32) {
        self.resources
            .measure_balanced_wrap(gpu, text, size, weight, max_width)
    }
}

/// 建立離屏目標位圖（`dpi` 為繪製與位圖本身的 DPI），呼叫 `draw` 繪製後連同裝置內容回傳。
///
/// # Safety
/// `draw` 只能在傳入的裝置內容上繪製（呼叫期間位於 `BeginDraw`/`EndDraw` 區間內）。
unsafe fn draw_offscreen(
    gpu: &SharedGpuDevice,
    (width, height): (u32, u32),
    dpi: (f32, f32),
    draw: &mut dyn FnMut(&ID2D1DeviceContext) -> Result<(), RenderError>,
) -> Result<(ID2D1DeviceContext, ID2D1Bitmap1), RenderError> {
    // SAFETY: 於共用 `d2d_device` 建立離屏目標位圖，成對呼叫 `BeginDraw`/`EndDraw`。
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
            dpiX: dpi.1,
            dpiY: dpi.1,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            ..Default::default()
        };
        let target = ctx
            .CreateBitmap(
                D2D_SIZE_U { width, height },
                None,
                0,
                &raw const target_props,
            )
            .map_err(|e| classify_dx_error("CreateBitmap(target)", &e))?;

        ctx.SetTarget(&target);
        ctx.SetDpi(dpi.0, dpi.0);
        ctx.BeginDraw();

        let draw_res = draw(&ctx);
        let end_res = ctx
            .EndDraw(None, None)
            .map_err(|e| classify_dx_error("EndDraw(offscreen)", &e));

        draw_res?;
        end_res?;
        ctx.SetTarget(None);
        Ok((ctx, target))
    }
}

/// 建立離屏目標位圖，呼叫 `draw` 繪製後回讀成 BGRA 像素。
///
/// # Safety
/// `draw` 只能在傳入的裝置內容上繪製（呼叫期間位於 `BeginDraw`/`EndDraw` 區間內）。
pub(crate) unsafe fn capture_offscreen(
    gpu: &SharedGpuDevice,
    width_px: u32,
    height_px: u32,
    dpi: f32,
    draw: &mut dyn FnMut(&ID2D1DeviceContext) -> Result<(), RenderError>,
) -> Result<OffscreenFrame, RenderError> {
    // SAFETY: 繪製由呼叫端保證；成對呼叫 `Map`/`Unmap`，讀回的範圍在位圖之內。
    unsafe {
        let (ctx, target_bmp) = draw_offscreen(gpu, (width_px, height_px), (dpi, dpi), draw)?;
        read_back(&ctx, &target_bmp, dpi)
    }
}

/// 把畫好的位圖讀回成 BGRA 像素。
///
/// # Safety
/// `ctx` 與 `bitmap` 屬於同一個裝置，且不在 `BeginDraw`/`EndDraw` 區間內。
unsafe fn read_back(
    ctx: &ID2D1DeviceContext,
    bitmap: &ID2D1Bitmap1,
    dpi: f32,
) -> Result<OffscreenFrame, RenderError> {
    // SAFETY: 建立同尺寸的 CPU 可讀位圖並複製；`Map`/`Unmap` 成對，只在其間讀取 `pitch × 高` 個位元組。
    unsafe {
        let D2D_SIZE_U {
            width: width_px,
            height: height_px,
        } = bitmap.GetPixelSize();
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
            .CopyFromBitmap(None, bitmap, None)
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

/// 這張卡片在目前位置的配色。
struct CardLook {
    palette: ThemePalette,
    /// 透明的卡片才有：整張卡片的字色（`true` 為深墨字）
    ink: Option<bool>,
    /// 換成透明卡片的配色之前
    toned: ThemePalette,
    /// 卡片後方桌布的平均色
    average: Option<ColorRgba>,
    /// 模糊桌布的不透明度（`0` 時只透出真正的桌面）
    blur: f32,
    /// 卡片在模糊桌布上的範圍
    src_rect: Option<D2D_RECT_F>,
}

/// 卡片實際使用的外觀：Windows 關閉透明效果（或省電模式）時不使用玻璃。
fn card_tone(packet: &RenderPacket) -> deskkit_common::WidgetToneConfig {
    let mut tone = packet.tone;
    if !deskkit_common::system_prefs::current().transparency {
        tone.glass_pct = 100;
    }
    tone
}

/// 這張卡片的字重補償；排版與繪製共用。
fn card_heavier(packet: &RenderPacket) -> glass::Heavier {
    glass::heavier(packet.theme, card_tone(packet))
}

fn card_palette(
    packet: &RenderPacket,
    wallpaper: Option<&WallpaperBlurCache>,
    held: Option<bool>,
) -> CardLook {
    let tone = card_tone(packet);
    // 高對比：卡片與管理中心同樣取自 Windows 的系統色（預覽可注入固定配色）
    let dominant_tint = wallpaper.map(WallpaperBlurCache::dominant_tint);
    let base_palette = if packet.theme == deskkit_common::ThemeMode::HighContrast {
        ThemePalette::high_contrast_from(
            &packet
                .high_contrast
                .unwrap_or_else(crate::HighContrastPalette::from_system),
        )
    } else {
        ThemePalette::for_mode_with_tint(packet.theme, dominant_tint)
    };
    let backdrop_luma = dominant_tint.map(|c| c.r * 0.299 + c.g * 0.587 + c.b * 0.114);
    // 桌布裁切一律以卡片本體（不含外擴邊）的螢幕矩形為準
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let px = |dip: f32| (dip * packet.dpi_scale.max(0.5)).round().max(1.0) as u32;
    let src_rect = wallpaper.map(|wp| {
        wp.source_rect_for_window(
            packet.screen_origin_px.0,
            packet.screen_origin_px.1,
            px(packet.width_dip),
            px(packet.height_dip),
        )
    });
    let toned = base_palette.apply_widget_tone_with_backdrop(packet.theme, tone, backdrop_luma);
    let average = wallpaper
        .zip(src_rect.as_ref())
        .and_then(|(wp, src)| wp.average_behind(src));
    // 便條紙蓋住整張卡片：深色字，不看桌布。全透明玻璃與高對比沒有紙
    if !toned.high_contrast && tone.clear_factor() < 0.5 && crate::panel::has_paper(&packet.nodes) {
        let dark_theme = !toned.has_dark_ink();
        return CardLook {
            palette: ThemePalette::on_paper(dark_theme).apply_sonoma_fade(packet.sonoma_fade),
            blur: 1.0 - tone.clear_factor(),
            ink: None,
            toned,
            average,
            src_rect,
        };
    }
    let ink = glass::card_ink(&toned, tone, average, held);
    let palette = ink.map_or(toned, |dark| {
        let choice = glass::Choice {
            dark,
            ..glass::Choice::default()
        };
        glass::apply_ink(&toned, packet.theme, tone, average, average, &choice).0
    });
    CardLook {
        palette: palette.apply_sonoma_fade(packet.sonoma_fade),
        blur: if palette.high_contrast {
            1.0
        } else {
            1.0 - tone.clear_factor()
        },
        ink,
        toned,
        average,
        src_rect,
    }
}

/// 把點陣圖的一塊畫滿卡片外形。
///
/// # Safety
/// 呼叫端保證位於有效的 `BeginDraw` / `EndDraw` 區間內。
unsafe fn fill_shape_with_bitmap(
    ctx: &ID2D1DeviceContext,
    shape: &ID2D1Geometry,
    card_rect: D2D_RECT_F,
    bitmap: &ID2D1Bitmap1,
    src: D2D_RECT_F,
    opacity: f32,
) -> Result<(), RenderError> {
    // SAFETY: 由呼叫端保證位於繪製區間內。
    unsafe {
        let brush = bitmap_brush(ctx, bitmap, src, card_rect, opacity)?;
        // 直邊落在半個像素上時，圖的邊緣也要淡出一半：少了這一步，卡片四邊會多一條較深的線
        ctx.PushAxisAlignedClip(&raw const card_rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        ctx.FillGeometry(shape, &brush, None);
        ctx.PopAxisAlignedClip();
    }
    Ok(())
}

/// 把點陣圖的 `src` 對到 `dest` 的筆刷：直接填進形狀，不必為了裁切另開圖層。
///
/// # Safety
/// `ctx` 必須是有效的裝置內容，與 `bitmap` 屬於同一個裝置。
unsafe fn bitmap_brush(
    ctx: &ID2D1DeviceContext,
    bitmap: &ID2D1Bitmap1,
    src: D2D_RECT_F,
    dest: D2D_RECT_F,
    opacity: f32,
) -> Result<ID2D1BitmapBrush1, RenderError> {
    let (x, y) = (
        (dest.right - dest.left) / (src.right - src.left).max(0.001),
        (dest.bottom - dest.top) / (src.bottom - src.top).max(0.001),
    );
    let sampling = D2D1_BITMAP_BRUSH_PROPERTIES1 {
        extendModeX: D2D1_EXTEND_MODE_CLAMP,
        extendModeY: D2D1_EXTEND_MODE_CLAMP,
        interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
    };
    let place = D2D1_BRUSH_PROPERTIES {
        opacity,
        transform: Matrix3x2 {
            M11: x,
            M12: 0.0,
            M21: 0.0,
            M22: y,
            M31: src.left.mul_add(-x, dest.left),
            M32: src.top.mul_add(-y, dest.top),
        },
    };
    // SAFETY: 由呼叫端保證；兩組屬性在呼叫期間存活。
    unsafe {
        ctx.CreateBitmapBrush(bitmap, Some(&raw const sampling), Some(&raw const place))
            .map_err(|e| classify_dx_error("CreateBitmapBrush(card)", &e))
    }
}

/// 單幀共用的小工具繪製主程序（同時服務實機 `IDCompositionSurface` 與 WARP 離屏快照）。
///
/// # Safety
/// 呼叫端保證位於有效的 `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_packet_into_context(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    packet: &RenderPacket,
    primitives: &[DrawPrimitive],
    wallpaper: Option<&WallpaperBlurCache>,
) -> Result<(), RenderError> {
    let look = frame_look(resources, packet, primitives, wallpaper);
    // SAFETY: 由呼叫端保證。
    unsafe {
        draw_part(
            ctx,
            gpu,
            resources,
            packet,
            primitives,
            wallpaper,
            &look,
            Part::All,
        )
    }
}

/// 這一幀的配色與字色。
struct FrameLook {
    card: CardLook,
    blocks: Option<std::sync::Arc<BlockLooks>>,
}

/// 依後方的桌布決定配色與字色；上一次的字色由 [`PaintResourceCache::held`] 帶入並更新。
fn frame_look(
    resources: &mut PaintResourceCache,
    packet: &RenderPacket,
    primitives: &[DrawPrimitive],
    wallpaper: Option<&WallpaperBlurCache>,
) -> FrameLook {
    let wallpaper = wallpaper.map(|w| w.at(packet.screen_origin_px.0, packet.screen_origin_px.1));
    let card = card_palette(packet, wallpaper, resources.held.card);
    let mut held = std::mem::take(&mut resources.held);
    // 照片蓋住玻璃：字色看照片，不看桌布
    let blocks = if photo_paint::PhotoScene::new(primitives).is_some() {
        None
    } else {
        block_looks(packet, wallpaper, &card, primitives, &mut held)
    };
    resources.held = held;
    FrameLook { card, blocks }
}

/// 要畫卡片的哪一部分。
#[derive(Clone, Copy)]
enum Part<'a> {
    All,
    /// 會動的原語以外的全部
    Still(&'a [bool]),
    /// 只有會動的原語（畫在已經貼好的底圖上）
    Moving(&'a [bool]),
    /// 底色與標出的原語，畫在裁切好的範圍裡（卡片座標，DIP；其他的不會碰到那個範圍）
    Only(&'a [bool], D2D_RECT_F),
    /// 底色與照片，標出的格子除外；沒有其他內容
    Under(&'a [bool]),
    /// 標出的格子的照片與標出的原語（畫在已經貼好的底圖上）
    Over(&'a [bool], &'a [bool]),
    /// 底色、桌布、投影與邊框，沒有內容
    Glass,
    /// 只有內容，畫在透明的底上
    Content,
}

impl Part<'_> {
    fn draws(self, primitive: usize) -> bool {
        match self {
            Part::All | Part::Content => true,
            Part::Under(_) | Part::Glass => false,
            Part::Still(moving) => !moving.get(primitive).copied().unwrap_or(false),
            Part::Moving(wanted) | Part::Only(wanted, _) | Part::Over(_, wanted) => {
                wanted.get(primitive).copied().unwrap_or(false)
            }
        }
    }
}

/// 以決定好的配色畫出卡片的一部分。
///
/// # Safety
/// 呼叫端保證位於有效的 `BeginDraw` / `EndDraw` 區間內。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
unsafe fn draw_part(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    packet: &RenderPacket,
    primitives: &[DrawPrimitive],
    wallpaper: Option<&WallpaperBlurCache>,
    FrameLook { card: look, blocks }: &FrameLook,
    part: Part<'_>,
) -> Result<(), RenderError> {
    let wallpaper = wallpaper.map(|w| w.at(packet.screen_origin_px.0, packet.screen_origin_px.1));
    let clears = !matches!(part, Part::Moving(_) | Part::Over(..));
    let backdrop = clears && !matches!(part, Part::Content);
    let (palette, src_rect) = (look.palette, look.src_rect);
    let blur_opacity = look.blur;
    {
        let mut active = resources.active_font_family.borrow_mut();
        active.clear();
        if let Some(fam) = packet.font_family.as_deref() {
            active.push_str(fam);
        }
    }

    // SAFETY: 呼叫端保證位於有效的 `BeginDraw` / `EndDraw` 區間內。
    unsafe {
        ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        if clears {
            ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }

        // 卡片原點內縮至外擴邊之內：四周透明區域供投影與拿起放大使用
        let outset = packet.outset_dip.max(0.0);
        let mut base_transform = Matrix3x2::identity();
        ctx.GetTransform(&raw mut base_transform);
        let card_origin = Matrix3x2::translation(outset, outset) * base_transform;
        ctx.SetTransform(&raw const card_origin);

        let opacity = packet.opacity.clamp(0.0, 1.0);
        let pushed_opacity_layer = if opacity < 0.999 {
            let layer_params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F {
                    left: -outset,
                    top: -outset,
                    right: packet.width_dip + outset,
                    bottom: packet.height_dip + outset,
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

        // 整卡彈簧縮放與所有圖層繪製皆包在閉包內，確保任何錯誤提早返回時 `PopLayer` 必成對執行
        let draw_res = (|| -> Result<(), RenderError> {
            let scale = packet.scale.clamp(0.5, 1.25);
            if (scale - 1.0).abs() > 0.0005 {
                let scale_about_center = Matrix3x2 {
                    M11: scale,
                    M12: 0.0,
                    M21: 0.0,
                    M22: scale,
                    M31: packet.width_dip * 0.5 * (1.0 - scale),
                    M32: packet.height_dip * 0.5 * (1.0 - scale),
                };
                ctx.SetTransform(&(scale_about_center * card_origin));
            }

            // 卡片外形：Apple 連續曲率圓角（Squircle），外緣保留 0.5 DIP 供邊緣陰影髮絲線反鋸齒
            let card_rect = D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: (packet.width_dip - 0.5).max(2.0),
                bottom: (packet.height_dip - 0.5).max(2.0),
            };
            let card_shape =
                resources.squircle(&gpu.d2d_factory, card_rect, CARD_CORNER_RADIUS_DIP)?;

            // 0. 沿超橢圓外形的真高斯模糊投影（`FP-166`）：依物理 DPI 執行 `CLSID_D2D1GaussianBlur`
            // 並以「外框扣除卡片超橢圓」幾何遮罩裁切，確保半透明卡片內部絕不滲入黑影
            if backdrop && outset > 1.0 && palette.shadow_alpha > 0.001 {
                let light_card =
                    palette.text_primary.r + palette.text_primary.g + palette.text_primary.b < 1.5;
                draw_card_shadow(
                    ctx,
                    gpu,
                    resources,
                    &card_shape,
                    (packet.width_dip, packet.height_dip),
                    outset,
                    packet.dpi_scale.max(0.75),
                    packet.lift.clamp(0.0, 1.0),
                    palette.shadow_alpha,
                    light_card,
                )?;
            }

            let rim_shape = resources.squircle(
                &gpu.d2d_factory,
                D2D_RECT_F {
                    left: card_rect.left + 1.0,
                    top: card_rect.top + 1.0,
                    right: (card_rect.right - 1.0).max(card_rect.left + 2.0),
                    bottom: (card_rect.bottom - 1.0).max(card_rect.top + 2.0),
                },
                (CARD_CORNER_RADIUS_DIP - 1.0).max(1.0),
            )?;

            if backdrop {
                // 1. 自模糊桌布毛玻璃底層（依螢幕座標精準裁切，並以卡片外形幾何遮罩）
                let card_geometry: ID2D1Geometry = card_shape.clone().into();
                let glass_tint = if let Some((wp, src_rect)) = wallpaper.zip(src_rect) {
                    // 完全透明時不畫：由 DirectComposition 直接透出桌面
                    let sharp = resources
                        .under_glass
                        .get(wp)
                        .filter(|_| blur_opacity < 0.999);
                    if let Some(sharp) = sharp {
                        let src = sharp.source_rect(&src_rect);
                        fill_shape_with_bitmap(
                            ctx,
                            &card_geometry,
                            card_rect,
                            sharp.bitmap(),
                            src,
                            1.0,
                        )?;
                    }
                    if blur_opacity > 0.001 {
                        fill_shape_with_bitmap(
                            ctx,
                            &card_geometry,
                            card_rect,
                            wp.bitmap(),
                            src_rect,
                            blur_opacity,
                        )?;
                    }
                    palette.surface_bg
                } else if blur_opacity <= 0.001 {
                    palette.surface_bg
                } else {
                    palette.surface_bg_fallback
                };

                // 2. 霧面材質著色層（單一均勻色，沒有鏡面高光）
                let bg_brush = make_brush(ctx, glass_tint)?;
                ctx.FillGeometry(&card_shape, &bg_brush, None);

                // 3. 邊緣定義：外緣極淡陰影髮絲線（讓卡片在亮色桌布上仍有清晰輪廓）+ 內緣四周均勻的髮絲邊框
                if palette.surface_edge_shadow.a > 0.001 {
                    let edge_brush = make_brush(ctx, palette.surface_edge_shadow)?;
                    ctx.DrawGeometry(&card_shape, &edge_brush, 1.0, None);
                }
                if palette.surface_border.a > 0.001 {
                    let border_brush = make_brush(ctx, palette.surface_border)?;
                    ctx.DrawGeometry(&rim_shape, &border_brush, 1.0, None);
                }
            }

            // 4. 逐一繪製排版後的扁平原語；透明的卡片把文字合併成一層，整層只投一次陰影
            resources.heavier.set(card_heavier(packet));
            // Smart Stack 換成員：只有內容沿捲動方向滑動淡入淡出（裁在卡片外形內），外框與陰影不動
            let content_alpha = packet.stack.content_alpha.clamp(0.0, 1.0);
            let content_offset = packet.stack.content_offset_dip;
            let content_layer = content_alpha < 0.999 || content_offset.abs() > 0.01;
            let mut content_base = Matrix3x2::identity();
            if content_layer {
                ctx.GetTransform(&raw mut content_base);
                let layer_params = D2D1_LAYER_PARAMETERS1 {
                    contentBounds: card_rect,
                    geometricMask: std::mem::ManuallyDrop::new(Some(card_shape.clone().into())),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: content_alpha,
                    opacityBrush: std::mem::ManuallyDrop::new(None),
                    layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
                };
                ctx.PushLayer(&raw const layer_params, None);
                let mut owned = layer_params;
                std::mem::ManuallyDrop::drop(&mut owned.geometricMask);
                std::mem::ManuallyDrop::drop(&mut owned.opacityBrush);
                ctx.SetTransform(&(Matrix3x2::translation(0.0, content_offset) * content_base));
            }
            let photo_scene = photo_paint::PhotoScene::new(primitives);
            resources.cover.clone_from(&packet.cover);
            let cells = match part {
                Part::Moving(_) | Part::Glass => None,
                Part::Under(changing) => Some(photo_paint::Cells::Except(changing)),
                Part::Over(changing, _) => Some(photo_paint::Cells::Only(changing)),
                _ => Some(photo_paint::Cells::All),
            };
            if let Some((scene, cells)) = photo_scene.as_ref().zip(cells) {
                let caption = primitives
                    .iter()
                    .find(|p| matches!(p.kind, PrimitiveKind::Text { .. }));
                let to = (ctx, &card_shape);
                let drawn = scene.draw(to, resources, packet, &palette, caption, cells);
                if let Err(e) = drawn {
                    if content_layer {
                        ctx.SetTransform(&raw const content_base);
                        ctx.PopLayer();
                    }
                    return Err(e);
                }
            }
            if matches!(part, Part::Under(_) | Part::Glass) {
                return Ok(());
            }
            let accents = crate::panel::accent_areas(primitives);
            let only_air = std::cell::Cell::new(false);
            let only_plates = std::cell::Cell::new(false);
            let lit = control_paint::LitPanels::new(primitives);
            let mut content = |target: &ID2D1DeviceContext, resources: &mut PaintResourceCache| {
                for (at, primitive) in primitives.iter().enumerate() {
                    // 散開的陰影一次投完整張卡片的文字，會動的也算在內
                    let wanted = if only_air.get() {
                        motion::has_text(primitive)
                    } else {
                        part.draws(at)
                    };
                    // 點亮的底板自己就是淺色底，上面的字不必、也不該再有陰影
                    let on_lit = lit.holds(primitive);
                    if !wanted
                        || (on_lit && only_air.get())
                        || (only_plates.get() && !ink_looks::is_plate(primitive))
                    {
                        continue;
                    }
                    let own = blocks.as_ref().and_then(|b| b.palette(at));
                    resources.caption = blocks.as_ref().and_then(|b| {
                        let found = b.captions.iter().find(|(of, _)| *of == at);
                        found.map(|(_, look)| *look)
                    });
                    if let (Some(inks), Some((_, dark))) = (&resources.inks, own) {
                        resources.ink = Some(inks[usize::from(*dark)].clone());
                    }
                    let mut palette = own.map_or(palette, |(palette, _)| *palette);
                    if !accents.is_empty()
                        && matches!(
                            primitive.kind,
                            PrimitiveKind::Text { .. } | PrimitiveKind::Image { .. }
                        )
                        && crate::panel::is_on(&accents, primitive)
                    {
                        palette = palette.on_accent_tile();
                        if let Some(inks) = &resources.inks {
                            resources.ink = Some(inks[0].clone());
                        }
                    }
                    if photo_scene.is_some() {
                        match &primitive.kind {
                            // 照片已經畫在底下
                            PrimitiveKind::Image { asset_id, .. }
                                if asset_id.starts_with("photo:") =>
                            {
                                continue;
                            }
                            PrimitiveKind::Button {
                                action_id, label, ..
                            } if label.is_empty() => {
                                let state = button_visual_state(&packet.button_states, action_id);
                                let hover = packet.card_hover;
                                photo_paint::draw_key(
                                    target, gpu, resources, &palette, primitive, state, hover,
                                )?;
                                continue;
                            }
                            PrimitiveKind::Text { .. } if palette.high_contrast => {
                                photo_paint::draw_text_plate(
                                    target, gpu, resources, &palette, primitive,
                                )?;
                            }
                            _ => {}
                        }
                        palette = photo_paint::text_palette(&palette);
                    } else if let PrimitiveKind::Button { icon, .. } = &primitive.kind {
                        if crate::icons::is_hover_only(icon.as_deref()) {
                            if packet.card_hover <= 0.004 {
                                continue;
                            }
                            let shown = packet.card_hover.min(1.0);
                            palette = photo_paint::hover_palette(&palette, shown);
                        }
                    }
                    if on_lit {
                        palette = control_paint::lit_palette(&palette);
                        resources.ink = None;
                    }
                    if blocks.is_some() {
                        let heavier = if on_lit {
                            0
                        } else {
                            heavier_for(&palette, packet)
                        };
                        resources.heavier.set(heavier);
                    }
                    draw_primitive(
                        target,
                        gpu,
                        resources,
                        primitive,
                        &palette,
                        &packet.button_states,
                        packet.tile_images.as_deref(),
                    )?;
                }
                Ok(())
            };
            // 沒有文字陰影的卡片（毛玻璃）不經過文字層：文字層只替有陰影的字準備位圖，
            // 會動的數字若仍送過去就沒有地方畫，動畫期間會消失
            let mut shadows = blocks
                .as_ref()
                .map(|b| b.shadows)
                .filter(|s| s.iter().any(Option::is_some));
            if let (Some([light, dark]), Part::Moving(moving) | Part::Only(moving, _)) =
                (&mut shadows, part)
            {
                // 只有圖形時不必動用文字層；仍經由同一種圖層畫，邊緣的像素才與整張重畫完全相同
                let used = motion::inks_used(primitives, moving, |at| {
                    let own = blocks.as_ref().and_then(|b| b.palette(at));
                    own.map(|(_, dark)| *dark)
                });
                *light = light.take().filter(|_| used[0]);
                *dark = dark.take().filter(|_| used[1]);
            }
            // 動畫中散開的陰影留在底圖上，每一格只畫會動的文字與它貼近字緣的陰影
            let mut layers = text_layer::Layers::ALL;
            if let (Some(_), Part::Only(_, area)) = (&shadows, part) {
                layers.near = Some(area);
            }
            match (&shadows, part) {
                (Some(_), Part::Moving(moving)) => {
                    layers.air = false;
                    layers.bounds = motion::text_extent(primitives, moving);
                }
                (Some(shadows), Part::Still(moving))
                    if motion::text_extent(primitives, moving).is_some() =>
                {
                    only_air.set(true);
                    let air = text_layer::Layers {
                        content: false,
                        ..layers
                    };
                    let size = (packet.width_dip, packet.height_dip);
                    text_layer::draw(ctx, gpu, resources, size, shadows, air, &mut content)?;
                    only_air.set(false);
                    layers.air = false;
                }
                _ => {}
            }
            let draw_result: Result<(), RenderError> = match shadows.as_ref() {
                Some(shadows) => text_layer::draw(
                    ctx,
                    gpu,
                    resources,
                    (packet.width_dip, packet.height_dip),
                    shadows,
                    layers,
                    &mut content,
                ),
                None if resources.hide_content.get() => Ok(()),
                None => content(ctx, resources),
            };
            let draw_result = if resources.hide_content.get() {
                only_plates.set(true);
                draw_result.and_then(|()| content(ctx, resources))
            } else {
                draw_result
            };
            resources.heavier.set(0);
            if content_layer {
                ctx.SetTransform(&raw const content_base);
                ctx.PopLayer();
            }
            draw_result?;

            if matches!(part, Part::Moving(_)) {
                return Ok(());
            }
            // 5. Smart Stack：右側留白正中的頁碼圓點，以及拖移時「放開以疊成堆疊」提示膠囊
            if let Some(indicator) = packet.stack.indicator {
                if indicator.total > 1 && indicator.alpha > 0.004 {
                    draw_smart_stack_indicator(
                        ctx,
                        packet.width_dip,
                        packet.height_dip,
                        packet.dpi_scale,
                        indicator,
                    )?;
                }
            }
            if packet.stack.drop_hint_alpha > 0.004 {
                draw_stack_drop_hint(
                    ctx,
                    gpu,
                    resources,
                    packet.width_dip,
                    packet.height_dip,
                    packet.dpi_scale,
                    packet.stack.drop_hint_alpha,
                    packet.stack.drop_hint_joins,
                    packet.stack.drop_hint_above,
                )?;
            }
            Ok(())
        })();

        ctx.SetTransform(&raw const base_transform);
        if pushed_opacity_layer {
            ctx.PopLayer();
        }

        draw_res
    }
}

/// 按鈕目前的 `(懸停, 按壓)` 進度（`0.0..=1.0`）；沒有互動狀態時為 `(0, 0)`。
fn button_visual_state(button_states: &[ButtonVisualState], action_id: &str) -> (f32, f32) {
    button_states
        .iter()
        .find(|b| b.action_id == action_id)
        .map_or((0.0, 0.0), |b| {
            (b.hover.clamp(0.0, 1.0), b.press.clamp(0.0, 1.0))
        })
}

/// 更新按鈕目前的 `(轉動圈數, 勾號不透明度)`。
fn button_busy_state(button_states: &[ButtonVisualState], action_id: &str) -> (Option<f32>, f32) {
    button_states
        .iter()
        .find(|b| b.action_id == action_id)
        .map_or((None, 0.0), |b| (b.spin, b.check.clamp(0.0, 1.0)))
}

/// 以 `(cx, cy)` 為中心轉 `turns` 圈，再套用 `base`。
fn spin_transform(base: &Matrix3x2, turns: f32, (cx, cy): (f32, f32)) -> Matrix3x2 {
    let (sin, cos) = (turns * std::f32::consts::TAU).sin_cos();
    let around = Matrix3x2 {
        M11: cos,
        M12: sin,
        M21: -sin,
        M22: cos,
        M31: cx - cx * cos + cy * sin,
        M32: cy - cx * sin - cy * cos,
    };
    around * *base
}

/// 由卡片調色盤推導圖示繪製表面語境（高對比強制單色；淺色／高霧白卡自動切換深對比雲色）。
fn icon_surface_for(palette: &ThemePalette) -> IconSurface {
    IconSurface::behind(palette.text_primary, palette.high_contrast)
}

#[allow(clippy::too_many_lines)]
unsafe fn draw_primitive(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    primitive: &DrawPrimitive,
    palette: &ThemePalette,
    button_states: &[ButtonVisualState],
    tile_images: Option<&crate::TileImages>,
) -> Result<(), RenderError> {
    let icon_surface = icon_surface_for(palette);
    // 圖示磚按鈕（啟動器等 App 圖示網格）由獨立模組繪製
    if let PrimitiveKind::Button {
        action_id,
        label,
        icon: Some(icon),
        ..
    } = &primitive.kind
    {
        if let Some(tile) = deskkit_common::tile_icon::TileIcon::parse(icon) {
            let (hover, press) = button_visual_state(button_states, action_id);
            let draw = tile_paint::TileDraw {
                primitive,
                tile: &tile,
                label,
                hover,
                press,
                image: tile_images.and_then(|images| images.get(action_id)),
            };
            // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
            return unsafe { tile_paint::draw_tile(ctx, gpu, resources, palette, &draw) };
        }
        if let Some(poster) = deskkit_common::poster_tile::PosterTile::parse(icon) {
            let (hover, press) = button_visual_state(button_states, action_id);
            let draw = poster_paint::PosterDraw {
                primitive,
                poster: &poster,
                label,
                hover,
                press,
                image: tile_images.and_then(|images| images.get(action_id)),
            };
            // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
            return unsafe { poster_paint::draw_poster(ctx, gpu, resources, palette, &draw) };
        }
    }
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
                // `col` 給今日圓形徽章、行程色條等圖形；文字一律用 `text_col`（淺色卡面壓暗的語意色）
                let col = palette.resolve_semantic(*color);
                let text_col = palette.resolve_text_semantic(*color);
                let (weight, tabular_nums) = quiet_type(palette, content, *weight, *tabular_nums);
                let glyph = palette.status_ink(*color).map(|ink| ink.glyph);
                resources.glyph.set(glyph.filter(|g| *g != text_col));
                if let Some(badge_text) = content.strip_prefix("[today]").map(str::trim) {
                    // Apple 行事曆今日紅色實心圓形徽章
                    // 直徑取字級的 1.9 倍（接近 Apple 行事曆的今日圓），但不超出格子
                    let diameter = (*size * 1.9)
                        .clamp(15.0, 34.0)
                        .min(primitive.width.max(15.0))
                        .min((primitive.height * 1.25).max(15.0));
                    let badge_el = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: primitive.x + primitive.width * 0.5,
                            Y: primitive.y + primitive.height * 0.5,
                        },
                        radiusX: diameter * 0.5,
                        radiusY: diameter * 0.5,
                    };
                    let badge_brush = make_brush(ctx, col)?;
                    let ink = palette.solid_ink(*color);
                    ctx.FillEllipse(&raw const badge_el, &badge_brush);
                    draw_text(
                        ctx,
                        gpu,
                        resources,
                        badge_text,
                        *size,
                        600,
                        tabular_nums,
                        false,
                        D2D_RECT_F {
                            left: primitive.x,
                            top: primitive.y,
                            right: primitive.x + primitive.width,
                            bottom: primitive.y + primitive.height,
                        },
                        ink.unwrap_or(ColorRgba::new(1.0, 1.0, 1.0, 0.98)),
                        1,
                    )?;
                } else if content == "[bar]" {
                    // Apple 行事曆行程列的彩色細直條（圓頭膠囊）
                    let bar = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: primitive.x,
                            top: primitive.y + 1.0,
                            right: primitive.x + 3.0,
                            bottom: primitive.y + primitive.height - 1.0,
                        },
                        radiusX: 1.5,
                        radiusY: 1.5,
                    };
                    let bar_brush = make_brush(ctx, col)?;
                    ctx.FillRoundedRectangle(&raw const bar, &bar_brush);
                } else if content == "[col]" {
                    control_paint::draw_column(ctx, gpu, primitive, col)?;
                } else if let Some(dotted_text) = content.strip_prefix("[dot]").map(str::trim) {
                    // 月曆上有行程的日期：置中數字 + 下方小圓點
                    draw_text(
                        ctx,
                        gpu,
                        resources,
                        dotted_text,
                        *size,
                        weight,
                        tabular_nums,
                        *ellipsis,
                        D2D_RECT_F {
                            left: primitive.x,
                            top: primitive.y,
                            right: primitive.x + primitive.width,
                            bottom: primitive.y + primitive.height,
                        },
                        text_col,
                        1,
                    )?;
                    let radius = (*size * 0.13).clamp(1.25, 2.0);
                    let dot = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: primitive.x + primitive.width * 0.5,
                            Y: primitive.y + primitive.height * 0.5 + *size * 0.72 + radius,
                        },
                        radiusX: radius,
                        radiusY: radius,
                    };
                    let dot_brush =
                        make_brush(ctx, palette.resolve_semantic(SemanticColor::Secondary))?;
                    ctx.FillEllipse(&raw const dot, &dot_brush);
                } else {
                    let (icon, job) =
                        text_job(primitive, content, *size, weight, tabular_nums, *ellipsis);
                    if let Some((name, rect)) = icon {
                        let color = glyph.unwrap_or(text_col);
                        draw_icon(ctx, gpu, resources, name, rect, color, icon_surface)?;
                    }
                    draw_text_job(ctx, gpu, resources, &job, text_col)?;
                }
            }
            PrimitiveKind::RingGauge {
                label,
                ratio,
                value_text,
                color,
                value_font_size,
                stroke_width,
            } => {
                draw_radial_gauge(
                    ctx,
                    gpu,
                    resources,
                    primitive,
                    label,
                    *ratio,
                    value_text,
                    *color,
                    *value_font_size,
                    *stroke_width,
                    palette,
                    false,
                )?;
            }
            PrimitiveKind::ArcGauge {
                label,
                ratio,
                value_text,
                color,
                value_font_size,
                stroke_width,
            } => {
                draw_radial_gauge(
                    ctx,
                    gpu,
                    resources,
                    primitive,
                    label,
                    *ratio,
                    value_text,
                    *color,
                    *value_font_size,
                    *stroke_width,
                    palette,
                    true,
                )?;
            }
            PrimitiveKind::AnalogClock {
                hour,
                minute,
                second,
                show_seconds,
                minimal_face,
            } => {
                draw_analog_clock(
                    ctx,
                    gpu,
                    resources,
                    primitive,
                    *hour,
                    *minute,
                    *second,
                    *show_seconds,
                    *minimal_face,
                    palette,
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
                    // Quiet Glass §5.3／§9.2：進度條標籤旁的小圖示（硬碟等）為單色微透明白，
                    // 不隨進度條語意色染色；硬碟圖示依 §9.2 降為三級白（38%）。
                    let icon_col = if icon_name == "drive" {
                        palette.text_tertiary
                    } else {
                        palette.text_secondary
                    };
                    draw_icon(
                        ctx,
                        gpu,
                        resources,
                        icon_name,
                        D2D_RECT_F {
                            left: label_x,
                            top: primitive.y + 0.5,
                            right: label_x + 13.5,
                            bottom: primitive.y + 14.0,
                        },
                        icon_col,
                        icon_surface,
                    )?;
                    label_x += 18.0;
                }
                // 先量測右側數值實際寬度，標籤讓出空間並自行省略；數值永不被裁切
                let (val_icon, val_text) = split_inline_icon(value_text);
                let val_w = text_width(gpu, resources, val_text, 11.5, 600, true);
                let val_icon_w = if val_icon.is_some() { 16.0 } else { 0.0 };
                let right_edge = primitive.x + primitive.width;
                let val_left = (right_edge - val_w - 1.0).max(label_x);
                if !label_text.is_empty() {
                    let label_right = if value_text.is_empty() {
                        right_edge
                    } else {
                        (val_left - val_icon_w - 8.0).max(label_x + 1.0)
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
                        D2D_RECT_F {
                            left: label_x,
                            top: primitive.y,
                            right: label_right,
                            bottom: primitive.y + 16.0,
                        },
                        palette.text_secondary,
                        0,
                    )?;
                }
                if let Some(v_icon) = val_icon {
                    let icon_x = (val_left - val_icon_w).max(label_x);
                    draw_icon(
                        ctx,
                        gpu,
                        resources,
                        v_icon,
                        D2D_RECT_F {
                            left: icon_x,
                            top: primitive.y + 1.0,
                            right: icon_x + 12.5,
                            bottom: primitive.y + 13.5,
                        },
                        sem_col,
                        icon_surface,
                    )?;
                }
                draw_text(
                    ctx,
                    gpu,
                    resources,
                    val_text,
                    11.5,
                    600,
                    true,
                    false,
                    D2D_RECT_F {
                        left: val_left - 1.0,
                        top: primitive.y,
                        // 與下方軌道的右緣切齊
                        right: right_edge,
                        bottom: primitive.y + 16.0,
                    },
                    palette.text_primary,
                    2,
                )?;

                let is_bar_only = label.is_empty() && value_text.is_empty();
                let bar_h = bar_height(is_bar_only);
                let bar_y = if is_bar_only {
                    primitive.y + (primitive.height - bar_h) * 0.5
                } else {
                    primitive.y + BAR_TOP + 1.0
                };
                let bar_r = bar_h * 0.5;
                let track = track_shape(palette, primitive, bar_y, bar_h);
                if palette.high_contrast {
                    // 高對比：軌道僅畫前景色外框（與背景清楚區隔，避免兩個飽和實心色黏在一起）
                    let outline = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: primitive.x + 0.5,
                            top: bar_y + 0.5,
                            right: (primitive.x + primitive.width - 0.5).max(primitive.x + 1.5),
                            bottom: (bar_y + bar_h - 0.5).max(bar_y + 1.5),
                        },
                        radiusX: (bar_r - 0.5).max(1.0),
                        radiusY: (bar_r - 0.5).max(1.0),
                    };
                    let outline_brush = make_brush(ctx, palette.text_primary)?;
                    ctx.DrawRoundedRectangle(&raw const outline, &outline_brush, 1.0, None);
                } else {
                    let track_brush = make_brush(ctx, palette.gauge_track)?;
                    ctx.FillRoundedRectangle(&raw const track, &track_brush);
                }

                let fill_w = filled_width(*ratio, primitive.width, bar_h);
                if fill_w > 0.0 {
                    let fill = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: primitive.x,
                            top: bar_y,
                            right: (primitive.x + fill_w).min(primitive.x + primitive.width),
                            bottom: bar_y + bar_h,
                        },
                        radiusX: bar_r,
                        radiusY: bar_r,
                    };
                    let fill_brush = make_brush(ctx, sem_col)?;
                    ctx.FillRoundedRectangle(&raw const fill, &fill_brush);
                }
            }
            PrimitiveKind::RangeBar {
                start,
                end,
                marker,
                start_color,
                end_color,
            } => {
                draw_range_bar(
                    ctx,
                    primitive,
                    *start,
                    *end,
                    *marker,
                    *start_color,
                    *end_color,
                    palette,
                )?;
            }
            PrimitiveKind::Divider { vertical } => {
                let brush = make_brush(ctx, palette.separator)?;
                let thickness = if palette.high_contrast { 1.0 } else { 0.75 };
                if *vertical {
                    let x = primitive.x + primitive.width * 0.5;
                    ctx.DrawLine(
                        Vector2 {
                            X: x,
                            Y: primitive.y,
                        },
                        Vector2 {
                            X: x,
                            Y: primitive.y + primitive.height,
                        },
                        &brush,
                        thickness,
                        None,
                    );
                } else {
                    let y = primitive.y + primitive.height * 0.5;
                    ctx.DrawLine(
                        Vector2 {
                            X: primitive.x,
                            Y: y,
                        },
                        Vector2 {
                            X: primitive.x + primitive.width,
                            Y: y,
                        },
                        &brush,
                        thickness,
                        None,
                    );
                }
            }
            PrimitiveKind::Sparkline {
                primary,
                secondary,
                auto_scale,
                color,
                grid_lines,
            } => {
                if *grid_lines >= 2 {
                    draw_sparkline_grid(ctx, resources, primitive, *grid_lines, palette)?;
                }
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

                // 次折線（例如上傳速率，採成功色或次要柔和色）
                if let Some(sec) = secondary {
                    draw_sparkline_series(
                        ctx,
                        gpu,
                        resources,
                        primitive,
                        sec,
                        max_val,
                        palette.resolve_line_semantic(SemanticColor::Success),
                        None,
                        glass::chart_stroke(palette, false),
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
                    palette.resolve_line_semantic(*color),
                    Some(palette.resolve_semantic(*color)),
                    glass::chart_stroke(palette, true),
                )?;
            }
            PrimitiveKind::Button {
                action_id,
                label,
                icon,
                ..
            } => {
                let (icon_base, style) = button_style(icon.as_deref());
                let disabled = style == ButtonStyle::Disabled;
                let (hover, press) = if disabled {
                    (0.0, 0.0)
                } else {
                    button_visual_state(button_states, action_id)
                };
                if let Some(panel) = crate::icons::panel(icon.as_deref()) {
                    let (hover, press) = if panel.clickable {
                        (hover, press)
                    } else {
                        (0.0, 0.0)
                    };
                    control_paint::draw_panel(ctx, primitive, palette, panel.lit, hover, press)?;
                    return Ok(());
                }
                if style == ButtonStyle::Cover {
                    control_paint::draw_cover(ctx, primitive, palette, hover, press)?;
                    return Ok(());
                }
                let (inline_icon, clean_label) = split_inline_icon(label);
                let chosen_icon = icon_base.or(inline_icon);
                // 按壓時整顆按鈕等比縮小，圖示與膠囊一起；有文字的鍵縮得少
                let shrink = press
                    * if clean_label.is_empty() {
                        control_paint::PRESS_ICON
                    } else {
                        control_paint::PRESS_SOFT
                    };
                let shrink_x = shrink * primitive.width * 0.5;
                let shrink_y = shrink * primitive.height * 0.5;
                let pill_rect = D2D_RECT_F {
                    left: primitive.x + shrink_x,
                    top: primitive.y + shrink_y,
                    right: primitive.x + primitive.width - shrink_x,
                    bottom: primitive.y + primitive.height - shrink_y,
                };
                // 圖示名稱的樣式後綴：`:primary` 強調色實心膠囊＋白色圖示與文字；`:plain` 只有圖示、
                // 平時不畫底色（懸停／按下才淡淡浮現）；`:disabled` 變淡且不回應。
                // 純文字按鈕以 `icon = ":primary"` 標示主要動作。
                let danger = style == ButtonStyle::Danger;
                let primary = style == ButtonStyle::Primary || danger;
                let solid = if danger {
                    SemanticColor::Danger
                } else {
                    SemanticColor::Accent
                };
                let on_solid = palette
                    .solid_ink(solid)
                    .unwrap_or(ColorRgba::new(1.0, 1.0, 1.0, 1.0));
                let quiet = matches!(
                    style,
                    ButtonStyle::Quiet | ButtonStyle::Busy | ButtonStyle::Done
                );
                // 沒有底色的鍵停用時也沒有底色，按下前後外形一致
                let no_fill = disabled && crate::icons::is_plain_disabled(icon.as_deref());
                let plain = style == ButtonStyle::Plain || quiet || no_fill;
                let checkbox = label.is_empty() && matches!(icon_base, Some("check" | "circle"));
                let pill_radius = ((pill_rect.bottom - pill_rect.top)
                    .min(pill_rect.right - pill_rect.left))
                    * 0.5;
                let pill = D2D1_ROUNDED_RECT {
                    rect: pill_rect,
                    radiusX: pill_radius,
                    radiusY: pill_radius,
                };
                let bg_color = if primary {
                    // 懸停略亮、按下略暗（實心按鈕不能沿用灰色控制項的疊色）
                    let lit = mix_color(
                        if danger {
                            palette.danger
                        } else {
                            control_paint::accent_fill(palette)
                        },
                        ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                        hover * 0.12,
                    );
                    mix_color(lit, ColorRgba::new(0.0, 0.0, 0.0, 1.0), press * 0.16)
                } else {
                    mix_color(
                        mix_color(palette.button_bg, palette.button_hover_bg, hover),
                        palette.button_pressed_bg,
                        press,
                    )
                };
                let bg_color = if disabled {
                    ColorRgba::new(bg_color.r, bg_color.g, bg_color.b, bg_color.a * 0.5)
                } else {
                    bg_color
                };
                if checkbox {
                    // 勾選圈不畫膠囊；僅在懸停或按壓時以淡圓底提示可點
                    let emphasis = hover.max(press);
                    if emphasis > 0.01 {
                        let halo = D2D1_ELLIPSE {
                            point: Vector2 {
                                X: primitive.x + primitive.width * 0.5,
                                Y: primitive.y + primitive.height * 0.5,
                            },
                            radiusX: 14.0,
                            radiusY: 14.0,
                        };
                        let halo_brush = make_brush(
                            ctx,
                            ColorRgba::new(
                                bg_color.r,
                                bg_color.g,
                                bg_color.b,
                                bg_color.a * emphasis,
                            ),
                        )?;
                        ctx.FillEllipse(&raw const halo, &halo_brush);
                    }
                } else if plain {
                    let emphasis = hover.max(press);
                    if emphasis > 0.01 {
                        let bg_brush = make_brush(
                            ctx,
                            ColorRgba {
                                a: bg_color.a * emphasis,
                                ..bg_color
                            },
                        )?;
                        ctx.FillRoundedRectangle(&raw const pill, &bg_brush);
                    }
                } else {
                    let bg_brush = make_brush(ctx, bg_color)?;
                    ctx.FillRoundedRectangle(&raw const pill, &bg_brush);
                }
                if let Some(edge) =
                    control_paint::accent_edge(palette, bg_color).filter(|_| primary)
                {
                    control_paint::draw_edge(ctx, &pill, edge)?;
                }
                if !checkbox && !primary && !plain && palette.button_border.a > 0.001 {
                    let outline_brush = make_brush(ctx, palette.button_border)?;
                    ctx.DrawRoundedRectangle(&raw const pill, &outline_brush, 1.0, None);
                }

                if let Some(icon_name) = chosen_icon.filter(|_| quiet && clean_label.is_empty()) {
                    // 更新按鈕：14 DIP 的淡色圖示，滑鼠移上去才變清楚；更新中轉動，完成時短暫換成勾號
                    let (spin, check) = button_busy_state(button_states, action_id);
                    let half = 7.0 * (1.0 - shrink);
                    let center = (
                        primitive.x + primitive.width * 0.5,
                        primitive.y + primitive.height * 0.5,
                    );
                    let bounds = D2D_RECT_F {
                        left: center.0 - half,
                        top: center.1 - half,
                        right: center.0 + half,
                        bottom: center.1 + half,
                    };
                    let rest = mix_color(
                        palette.text_tertiary,
                        palette.text_primary,
                        hover.max(press),
                    );
                    // 更新中但沒有轉動（減少動態效果）：變淡表示正在進行
                    let still_busy = style == ButtonStyle::Busy && spin.is_none();
                    let arrow = rest.a * if still_busy { 0.5 } else { 1.0 - check };
                    if arrow > 0.01 {
                        let mut base = Matrix3x2::default();
                        ctx.GetTransform(&raw mut base);
                        if let Some(turns) = spin {
                            let turned = spin_transform(&base, turns, center);
                            ctx.SetTransform(&raw const turned);
                        }
                        let drawn = draw_vector_icon_on(
                            ctx,
                            gpu,
                            resources.round_stroke.as_ref(),
                            icon_name,
                            bounds,
                            ColorRgba { a: arrow, ..rest },
                            icon_surface,
                        );
                        ctx.SetTransform(&raw const base);
                        drawn?;
                    }
                    if check > 0.01 {
                        draw_vector_icon_on(
                            ctx,
                            gpu,
                            resources.round_stroke.as_ref(),
                            "checkmark",
                            bounds,
                            ColorRgba {
                                a: palette.success.a * check,
                                ..palette.success
                            },
                            icon_surface,
                        )?;
                    }
                } else if let Some(on) = chosen_icon.and_then(crate::animator::switch_state) {
                    let sliding = button_states.iter().find(|b| b.action_id == *action_id);
                    let on = sliding
                        .and_then(|b| b.toggle)
                        .unwrap_or(f32::from(u8::from(on)));
                    control_paint::draw_switch(ctx, primitive, palette, on, disabled, press)?;
                } else if let Some(icon_name) = chosen_icon {
                    let icon_col = match icon_name {
                        _ if primary => on_solid,
                        "check" => palette.success,
                        "circle" => palette.text_secondary,
                        _ if disabled => ColorRgba::new(
                            palette.text_tertiary.r,
                            palette.text_tertiary.g,
                            palette.text_tertiary.b,
                            palette.text_tertiary.a * (0.7 + 0.2 * palette.clear),
                        ),
                        _ => palette.text_primary,
                    };
                    if clean_label.is_empty() {
                        let size = if checkbox {
                            22.0
                        } else if plain {
                            // 無底色的圖示按鈕只靠圖形本身辨識：比膠囊內的圖示大一階
                            (primitive.height * 0.62).clamp(14.0, 24.0)
                        } else {
                            (primitive.height * 0.52).clamp(12.0, 22.0)
                        };
                        let sz = size * (1.0 - shrink);
                        let ix = primitive.x + (primitive.width - sz) * 0.5;
                        let iy = primitive.y + (primitive.height - sz) * 0.5;
                        draw_icon(
                            ctx,
                            gpu,
                            resources,
                            icon_name,
                            D2D_RECT_F {
                                left: ix,
                                top: iy,
                                right: ix + sz,
                                bottom: iy + sz,
                            },
                            icon_col,
                            icon_surface,
                        )?;
                    } else {
                        let sz = (primitive.height * 0.48).clamp(11.0, 15.0);
                        let ix = primitive.x + 12.0;
                        let iy = primitive.y + (primitive.height - sz) * 0.5;
                        draw_icon(
                            ctx,
                            gpu,
                            resources,
                            icon_name,
                            D2D_RECT_F {
                                left: ix,
                                top: iy,
                                right: ix + sz,
                                bottom: iy + sz,
                            },
                            icon_col,
                            icon_surface,
                        )?;
                        draw_text(
                            ctx,
                            gpu,
                            resources,
                            clean_label,
                            BUTTON_LABEL_SIZE,
                            500,
                            false,
                            true,
                            D2D_RECT_F {
                                left: ix + sz + 7.0,
                                top: primitive.y + (primitive.height - 16.0) * 0.5,
                                right: primitive.x + primitive.width - 10.0,
                                bottom: primitive.y + primitive.height,
                            },
                            if primary {
                                on_solid
                            } else {
                                palette.text_primary
                            },
                            0,
                        )?;
                    }
                } else {
                    draw_text(
                        ctx,
                        gpu,
                        resources,
                        label,
                        BUTTON_LABEL_SIZE,
                        500,
                        false,
                        false,
                        pill.rect,
                        if primary {
                            on_solid
                        } else if disabled {
                            palette.text_tertiary
                        } else {
                            palette.text_primary
                        },
                        1,
                    )?;
                }
            }
            // 只占位置的照片（`:probe`），或照片卡片以外的繪製路徑
            PrimitiveKind::Image { asset_id, .. } if asset_id.starts_with("photo:") => {}
            PrimitiveKind::Image {
                asset_id,
                corner_radius,
            } => {
                if let Some((art, _)) = crate::scene_art::parse(asset_id) {
                    return scene_paint::Scene {
                        ctx: resources.ink.as_ref().unwrap_or(ctx),
                        gpu,
                        resources,
                        palette,
                    }
                    .paint(&art, primitive);
                }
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
                if let Some(art) = crate::live_art::LiveArt::parse(asset_id) {
                    let stage = live_paint::Stage {
                        ctx,
                        gpu,
                        resources,
                        palette,
                        surface: icon_surface,
                    };
                    return stage.draw(&art, resources.cover.as_deref(), primitive, *corner_radius);
                }
                if let Some(panel) = crate::panel::PanelAsset::parse(asset_id) {
                    return draw_panel(ctx, gpu, resources, &rect, panel.look(palette));
                }
                let (asset_id, _) = crate::layout::split_asset_size(asset_id);
                if let Some(rest) = asset_id.strip_prefix("icon:") {
                    // `icon:<名稱>[:<色調>][:plain]`：預設畫在淡色圓角色塊上（像 App 圖示）；
                    // 加上 `plain` 時不畫色塊、圖形撐滿整個方框（例如天氣主圖示與溫度並排）
                    let mut parts = rest.split(':');
                    let icon_name = parts.next().unwrap_or_default();
                    let mut sem_col = palette.accent;
                    let mut plain = false;
                    for part in parts {
                        match part {
                            "plain" => plain = true,
                            "success" => sem_col = palette.success,
                            "warning" => sem_col = palette.warning,
                            "danger" => sem_col = palette.danger,
                            "primary" => sem_col = palette.text_primary,
                            "secondary" => sem_col = palette.text_secondary,
                            "tertiary" => sem_col = palette.text_tertiary,
                            "water" => sem_col = palette.water,
                            "coral" => sem_col = palette.coral,
                            _ => {}
                        }
                    }
                    let side = primitive.width.min(primitive.height);
                    let pad = if plain {
                        0.0
                    } else {
                        draw_plate(ctx, &rect, palette, sem_col)?;
                        // 放大作為主視覺時加大內距，圖示不至於撐滿整塊色塊
                        (side * if side > 60.0 { 0.30 } else { 0.20 }).max(2.0)
                    };
                    draw_icon(
                        ctx,
                        gpu,
                        resources,
                        icon_name,
                        D2D_RECT_F {
                            left: primitive.x + pad,
                            top: primitive.y + pad,
                            right: primitive.x + primitive.width - pad,
                            bottom: primitive.y + primitive.height - pad,
                        },
                        sem_col,
                        icon_surface,
                    )?;
                } else {
                    let brush = make_brush(ctx, palette.button_bg)?;
                    ctx.FillRoundedRectangle(&raw const rect, &brush);
                }
            }
            PrimitiveKind::Slider {
                action_id,
                ratio,
                color,
            } => {
                // Apple 風格滑桿：膠囊軌道＋語意色填充＋圓形旋鈕；按壓時旋鈕放大、填充提亮
                let (_, press) = button_visual_state(button_states, action_id);
                // 矮滑桿（播放位置）與純進度條一樣粗
                let slim = primitive.height < 20.0;
                let (track_h, knob) = if slim { (8.0_f32, 7.0) } else { (10.0, 10.0) };
                let track_y = primitive.y + (primitive.height - track_h) * 0.5;
                // `warmth_…`：色溫沒有「多少」，軌道畫成由暖到冷，不填色
                let warmth = action_id.starts_with("warmth_") && !palette.high_contrast;
                if warmth {
                    let track = track_shape(palette, primitive, track_y, track_h);
                    let held = *color == SemanticColor::Tertiary;
                    control_paint::draw_warmth(ctx, &track, held)?;
                } else if palette.high_contrast {
                    // 高對比：軌道僅畫外框（與 ProgressBar 一致，避免飽和色黏在一起）
                    let outline = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: primitive.x + 0.5,
                            top: track_y + 0.5,
                            right: (primitive.x + primitive.width - 0.5).max(primitive.x + 1.5),
                            bottom: (track_y + track_h - 0.5).max(track_y + 1.5),
                        },
                        radiusX: (track_h * 0.5 - 0.5).max(1.0),
                        radiusY: (track_h * 0.5 - 0.5).max(1.0),
                    };
                    let outline_brush = make_brush(ctx, palette.text_primary)?;
                    ctx.DrawRoundedRectangle(&raw const outline, &outline_brush, 1.0, None);
                } else {
                    let track = track_shape(palette, primitive, track_y, track_h);
                    let track_brush = make_brush(ctx, palette.gauge_track)?;
                    ctx.FillRoundedRectangle(&raw const track, &track_brush);
                }

                let clamped = ratio.clamp(0.0, 1.0);
                let knob_r = knob * (1.0 + press * 0.25);
                let knob_x = if primitive.width >= 2.0 * knob_r {
                    (primitive.x + primitive.width * clamped)
                        .clamp(primitive.x + knob_r, primitive.x + primitive.width - knob_r)
                } else {
                    primitive.x + primitive.width * 0.5
                };
                if clamped > 0.005 && !warmth {
                    let fill_col = mix_color(
                        palette.resolve_semantic(*color),
                        ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                        press * 0.25,
                    );
                    let fill = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: primitive.x,
                            top: track_y,
                            right: knob_x.max(primitive.x + track_h * 0.5),
                            bottom: track_y + track_h,
                        },
                        radiusX: track_h * 0.5,
                        radiusY: track_h * 0.5,
                    };
                    let fill_brush = make_brush(ctx, fill_col)?;
                    ctx.FillRoundedRectangle(&raw const fill, &fill_brush);
                }
                // 旋鈕：柔和陰影＋近白色圓形（Apple 樣式），按壓時等比放大
                let knob_cy = track_y + track_h * 0.5;
                let shadow = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: knob_x,
                        Y: knob_cy + 1.5,
                    },
                    radiusX: knob_r + 0.5,
                    radiusY: knob_r + 0.5,
                };
                let shadow_brush = make_brush(ctx, shade(palette, 0.22))?;
                ctx.FillEllipse(&raw const shadow, &shadow_brush);
                let knob = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: knob_x,
                        Y: knob_cy,
                    },
                    radiusX: knob_r,
                    radiusY: knob_r,
                };
                // 高對比白的底色也是白色：旋鈕改用前景色
                let knob_color = if palette.high_contrast {
                    palette.text_primary
                } else {
                    ColorRgba::new(1.0, 1.0, 1.0, 1.0)
                };
                let knob_brush = make_brush(ctx, knob_color)?;
                ctx.FillEllipse(&raw const knob, &knob_brush);
            }
        }
        Ok(())
    }
}

/// 浮起元件底下的影子；透明卡片上取桌布的深色，不用純黑。
fn shade(palette: &ThemePalette, alpha: f32) -> ColorRgba {
    ColorRgba {
        a: alpha,
        ..palette.shade
    }
}

/// 水平軌道的外形：與填色同一條中線，透明卡片上略細。
fn track_shape(
    palette: &ThemePalette,
    primitive: &DrawPrimitive,
    top: f32,
    height: f32,
) -> D2D1_ROUNDED_RECT {
    let thin = glass::track_width(palette, height);
    let top = top + (height - thin) * 0.5;
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: primitive.x,
            top,
            right: primitive.x + primitive.width,
            bottom: top + thin,
        },
        radiusX: thin * 0.5,
        radiusY: thin * 0.5,
    }
}

/// 語意色塊（圖示底、狀態標籤）：淡底，透明卡片上再加一道同色細邊。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_plate(
    ctx: &ID2D1DeviceContext,
    rect: &D2D1_ROUNDED_RECT,
    palette: &ThemePalette,
    color: ColorRgba,
) -> Result<(), RenderError> {
    let (fill, border) = glass::plate(palette, color);
    // SAFETY: 由呼叫端保證位於繪製區間內。
    unsafe {
        ctx.FillRoundedRectangle(rect, &make_brush(ctx, fill)?);
        if let Some(border) = border {
            let inner = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: rect.rect.left + 0.5,
                    top: rect.rect.top + 0.5,
                    right: rect.rect.right - 0.5,
                    bottom: rect.rect.bottom - 0.5,
                },
                radiusX: (rect.radiusX - 0.5).max(0.0),
                radiusY: (rect.radiusY - 0.5).max(0.0),
            };
            ctx.DrawRoundedRectangle(&raw const inner, &make_brush(ctx, border)?, 1.0, None);
        }
    }
    Ok(())
}

/// 色底：與卡片相同的連續曲率圓角，細邊畫在範圍內。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_panel(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    rect: &D2D1_ROUNDED_RECT,
    look: crate::panel::PanelLook,
) -> Result<(), RenderError> {
    // SAFETY: 由呼叫端保證位於繪製區間內；幾何與筆刷由同一個工廠與 ctx 建立。
    unsafe {
        let side = (rect.rect.right - rect.rect.left).min(rect.rect.bottom - rect.rect.top);
        if let Some(fill) = look.fill {
            let brush = make_brush(ctx, fill)?;
            // 圓點與膠囊要是真正的半圓；連續曲率的圓角會變成圓角方形
            if rect.radiusX * 2.0 >= side - 0.1 {
                ctx.FillRoundedRectangle(rect, &brush);
            } else {
                let shape = resources.squircle(&gpu.d2d_factory, rect.rect, rect.radiusX)?;
                ctx.FillGeometry(&shape, &brush, None);
            }
        }
        if let Some(mark) = look.mark {
            // 全透明玻璃：紙不見了，只在左緣留一小條顏色
            let top = rect.rect.top + (rect.radiusX * 0.75).max(14.0);
            let strip = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: rect.rect.left + 5.0,
                    top,
                    right: rect.rect.left + 8.0,
                    bottom: top + 24.0,
                },
                radiusX: 1.5,
                radiusY: 1.5,
            };
            ctx.FillRoundedRectangle(&raw const strip, &make_brush(ctx, mark)?);
        }
        if let Some((color, width)) = look.line {
            let half = width * 0.5;
            let inner = D2D_RECT_F {
                left: rect.rect.left + half,
                top: rect.rect.top + half,
                right: rect.rect.right - half,
                bottom: rect.rect.bottom - half,
            };
            let radius = (rect.radiusX - half).max(0.0);
            let brush = make_brush(ctx, color)?;
            if rect.radiusX * 2.0 >= side - 0.1 {
                let round = D2D1_ROUNDED_RECT {
                    rect: inner,
                    radiusX: radius,
                    radiusY: radius,
                };
                ctx.DrawRoundedRectangle(&raw const round, &brush, width, None);
            } else {
                let shape = resources.squircle(&gpu.d2d_factory, inner, radius)?;
                ctx.DrawGeometry(&shape, &brush, width, None);
            }
        }
    }
    Ok(())
}

/// 畫向量圖示；透明卡片上與文字同一層。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_icon(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    name: &str,
    rect: D2D_RECT_F,
    color: ColorRgba,
    surface: IconSurface,
) -> Result<(), RenderError> {
    let ctx = resources.ink.as_ref().unwrap_or(ctx);
    // SAFETY: 由呼叫端保證位於繪製區間內；文字層在整段內容繪製期間也位於繪製區間。
    unsafe {
        draw_vector_icon_on(
            ctx,
            gpu,
            resources.round_stroke.as_ref(),
            name,
            rect,
            color,
            surface,
        )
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
    value_font_size: Option<f32>,
    stroke_width: Option<f32>,
    palette: &ThemePalette,
    open_arc: bool,
) -> Result<(), RenderError> {
    // 幾何：下方保留標籤列高度；圓環線寬支援小工具自訂，預設採較纖細的 Apple Watch 比例（上限 12 DIP，FP-175）
    let label_band = if label.is_empty() {
        0.0
    } else {
        GAUGE_LABEL_BAND
    };
    let avail = primitive.width.min(primitive.height - label_band);
    let crate::layout::GaugeRoom {
        stroke: stroke_w,
        radius,
        inner: inner_width,
    } = crate::layout::gauge_room(avail, stroke_width);
    // 基準字級支援小工具指定，預設約直徑 22%（FP-162）
    let value_font = value_font_size.filter(|s| s.is_finite()).map_or_else(
        || (avail * 0.22).clamp(13.0, 42.0),
        |s| s.clamp(deskkit_common::design::FONT_CAPTION_MIN_DIP, 56.0),
    );
    let cx = primitive.x + primitive.width * 0.5;
    let cy = primitive.y + (primitive.height - label_band) * 0.5;

    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        let sem_color = palette.resolve_semantic(color);
        // 高對比不用半透明：以細線前景色描出軌道，已用弧段維持粗線 Highlight 色，比例一眼可辨
        let (track_brush, track_w) = if palette.high_contrast {
            (make_brush(ctx, palette.text_primary)?, 1.5_f32)
        } else {
            // Quiet Glass：底軌統一中性白 --track-neutral（rgba(255,255,255,0.12)），
            // 不再以語意色同色系染軌；色彩語意完全由頂層弧段表達
            (
                make_brush(ctx, palette.gauge_track)?,
                glass::track_width(palette, stroke_w),
            )
        };
        let accent_brush = make_brush(ctx, sem_color)?;

        let (start_angle, max_sweep) = if open_arc {
            (135.0_f32.to_radians(), 270.0_f32.to_radians())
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
                track_w,
                &track_brush,
            )?;
        } else {
            let ellipse = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: radius,
                radiusY: radius,
            };
            ctx.DrawEllipse(&raw const ellipse, &track_brush, track_w, None);
        }

        if let Some(edge) = control_paint::accent_edge(palette, sem_color).filter(|_| ratio > 0.004)
        {
            // 透明卡片：已完成段外圍一圈細邊，強調色在同色的桌布上也看得出範圍
            draw_arc_path(
                ctx,
                gpu,
                resources,
                cx,
                cy,
                radius,
                start_angle,
                ratio.clamp(0.004, 0.999) * max_sweep,
                stroke_w + 2.0,
                &make_brush(ctx, edge)?,
            )?;
        }
        if ratio > 0.004 {
            if !open_arc && ratio >= 0.998 {
                let ellipse = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: radius,
                    radiusY: radius,
                };
                ctx.DrawEllipse(&raw const ellipse, &accent_brush, stroke_w, None);
            } else {
                let sweep = ratio.clamp(0.004, 1.0) * max_sweep;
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
            }
        }

        let icon_surface = icon_surface_for(palette);
        let (val_icon, val_text) = split_inline_icon(value_text);
        if let Some(icon_name) = val_icon {
            if val_text.is_empty() {
                // 圓環中央只放圖示時約佔環內徑 40%（Apple「電池」小工具的比例）：一眼認得出裝置，又不撐滿環內。
                // 環內裝置圖示與主文字同色，不隨圓環語意色染：深淺色卡面、高對比與淡化狀態都維持對比。
                let icon_color = palette.text_primary;
                let isz = (radius * 0.76).clamp(16.0, 36.0);
                draw_icon(
                    ctx,
                    gpu,
                    resources,
                    icon_name,
                    D2D_RECT_F {
                        left: cx - isz * 0.5,
                        top: cy - isz * 0.5,
                        right: cx + isz * 0.5,
                        bottom: cy + isz * 0.5,
                    },
                    icon_color,
                    icon_surface,
                )?;
            } else {
                draw_gauge_value(
                    ctx,
                    gpu,
                    resources,
                    val_text,
                    cx,
                    cy,
                    inner_width,
                    value_font,
                    palette,
                )?;
            }
        } else {
            draw_gauge_value(
                ctx,
                gpu,
                resources,
                value_text,
                cx,
                cy,
                inner_width,
                value_font,
                palette,
            )?;
        }

        let (lbl_icon, lbl_text) = split_inline_icon(label);
        let lbl_top = cy + radius + stroke_w * 0.5 + 4.0;
        // 標籤落在另一塊桌布上時可以用另一種字色
        let caption = resources.caption.take();
        if let (Some((_, dark)), Some(inks)) = (&caption, &resources.inks) {
            resources.ink = Some(inks[usize::from(*dark)].clone());
        }
        let palette = caption.as_ref().map_or(palette, |(palette, _)| palette);
        let icon_surface = icon_surface_for(palette);
        // Quiet Glass §5.3／§9.1／§9.2：圓環下方標籤旁的清單圖示（裝置、硬碟）為單色微透明白，
        // 不隨圓環語意色染色；裝置清單用二級白（≈65%），硬碟圖示依 §9.2 降為三級白（38%）。
        // 例外（§10 登記簿）：充電閃電是狀態指示而非清單圖示，維持圓環語意色（Success 綠）。
        let lbl_icon_col = match lbl_icon {
            Some("drive") => palette.text_tertiary,
            Some("bolt") => sem_color,
            _ => palette.text_secondary,
        };
        if let Some(icon_name) = lbl_icon {
            if lbl_text.is_empty() {
                let isz = 14.0_f32;
                draw_icon(
                    ctx,
                    gpu,
                    resources,
                    icon_name,
                    D2D_RECT_F {
                        left: cx - isz * 0.5,
                        top: lbl_top,
                        right: cx + isz * 0.5,
                        bottom: lbl_top + isz,
                    },
                    lbl_icon_col,
                    icon_surface,
                )?;
            } else {
                let isz = 12.5_f32;
                let approx_w = text_width(gpu, resources, lbl_text, 11.5, 500, false) + isz + 4.0;
                let start_x = (cx - approx_w * 0.5).max(primitive.x);
                draw_icon(
                    ctx,
                    gpu,
                    resources,
                    icon_name,
                    D2D_RECT_F {
                        left: start_x,
                        top: lbl_top + 0.5,
                        right: start_x + isz,
                        bottom: lbl_top + 0.5 + isz,
                    },
                    lbl_icon_col,
                    icon_surface,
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
    fill: Option<ColorRgba>,
    stroke: f32,
) -> Result<(), RenderError> {
    if points.len() < 2 || primitive.width <= 1.0 || primitive.height <= 1.0 {
        return Ok(());
    }

    let safe_max = max_val.max(0.0001);
    #[allow(clippy::cast_precision_loss)]
    // 右側保留資料點標記半徑，避免最新點圓點被卡片內距裁切
    let plot_w = (primitive.width - 3.0).max(1.0);
    #[allow(clippy::cast_precision_loss)]
    let step_x = plot_w / ((points.len() - 1) as f32);
    let bottom_y = primitive.y + primitive.height;

    // 還沒有資料的部分在最前面（帶負號）：沿著底部再平順爬升到第一筆讀數，粗細與顏色和其他部分相同
    let points = crate::chart_motion::with_ramp(points);
    let has_reading = points.iter().any(|v| !crate::chart_motion::is_blank(*v));
    let coords: Vec<Vector2> = points
        .iter()
        .enumerate()
        .map(|(idx, val)| {
            #[allow(clippy::cast_precision_loss)]
            let px = primitive.x + (idx as f32) * step_x;
            let norm = (val.abs() / safe_max).clamp(0.0, 1.0);
            Vector2 {
                X: px,
                Y: primitive.y + (primitive.height - 4.0) * (1.0 - norm) + 2.0,
            }
        })
        .collect();
    let tangents = monotone_tangents(&coords);
    let curve = Curve {
        coords: &coords,
        tangents: &tangents,
        min_y: primitive.y + 1.0,
        max_y: (bottom_y - 1.0).max(primitive.y + 1.0),
    };
    let gradient = |color: ColorRgba, stops: &[(f32, f32)], start: Vector2, end: Vector2| {
        let stops: Vec<D2D1_GRADIENT_STOP> = stops
            .iter()
            .map(|(position, alpha)| D2D1_GRADIENT_STOP {
                position: *position,
                color: to_d2d_color(ColorRgba::new(color.r, color.g, color.b, color.a * alpha)),
            })
            .collect();
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: start,
            endPoint: end,
        };
        // SAFETY: `ctx` 有效；停駐點在呼叫期間存活。
        unsafe {
            ID2D1RenderTarget::CreateGradientStopCollection(
                ctx,
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .and_then(|stops| ctx.CreateLinearGradientBrush(&raw const props, None, &stops))
            .map_err(|e| classify_dx_error("sparkline gradient", &e))
        }
    };

    // SAFETY: 於有效 `ctx` 建立平滑三次貝茲折線與選配半透明漸層填色路徑。
    unsafe {
        let end = coords.len() - 1;
        if let Some(fill) = fill {
            let area = curve.path(gpu, 0..=end, Some(bottom_y))?;
            // 漸層從折線最高點起算往下淡出：數值長期偏高時填色也不會變成一整塊實心色
            let crest_y = coords
                .iter()
                .map(|c| c.Y)
                .fold(bottom_y, f32::min)
                .min(bottom_y - 1.0);
            let at = |y: f32| Vector2 {
                X: primitive.x,
                Y: y,
            };
            // 面積填色由頂端 0.22 往下淡到透明；約一半處就接近透明，像 Apple 股市的面積圖，而不是實心色塊
            let fill = gradient(
                fill,
                &[(0.0, 0.22), (0.45, 0.07), (0.85, 0.0), (1.0, 0.0)],
                at(crest_y),
                at(bottom_y),
            )?;
            ctx.FillGeometry(&area, &fill, None);
        }

        // 主曲線：俐落細線、圓頭圓角接合（不加光暈，維持 Apple 圖表的銳利感）
        let stroke_brush = make_brush(ctx, color)?;
        let line = curve.path(gpu, 0..=end, None)?;
        ctx.DrawGeometry(
            &line,
            &stroke_brush,
            stroke,
            resources.round_stroke.as_ref(),
        );
        if !has_reading {
            return Ok(());
        }
        // 最新資料點標記：主、次曲線都畫（次曲線略小），兩條線的樣式才一致
        let radius = if fill.is_some() { 2.6 } else { 2.2 };
        let dot = D2D1_ELLIPSE {
            point: coords[end],
            radiusX: radius,
            radiusY: radius,
        };
        ctx.FillEllipse(&raw const dot, &stroke_brush);
        Ok(())
    }
}

/// 相鄰兩點比這個距離（DIP）近時不必再用曲線連接。
const DENSE_STEP: f32 = 1.5;

/// 走勢圖的平滑曲線：單調三次插值，峰谷處切線為零（峰頂圓滑、沒有尖角），
/// 各段保持單調，不會過衝出資料範圍（例如畫出低於零的值）。
struct Curve<'a> {
    coords: &'a [Vector2],
    tangents: &'a [f32],
    min_y: f32,
    max_y: f32,
}

impl Curve<'_> {
    /// 其中一段；`floor` 有值時往下封閉到那個高度，用來填面積。
    fn path(
        &self,
        gpu: &SharedGpuDevice,
        range: std::ops::RangeInclusive<usize>,
        floor: Option<f32>,
    ) -> Result<ID2D1PathGeometry1, RenderError> {
        let (coords, tangents) = (&self.coords[range.clone()], &self.tangents[range]);
        // SAFETY: 幾何由共用工廠建立，路徑在 `Close` 前只由這裡寫入；呼叫端保證範圍不為空。
        unsafe {
            let path = gpu
                .d2d_factory
                .CreatePathGeometry()
                .map_err(|e| classify_dx_error("sparkline path", &e))?;
            let sink = path
                .Open()
                .map_err(|e| classify_dx_error("sparkline open", &e))?;
            let (first, last) = (coords[0], coords[coords.len() - 1]);
            if let Some(floor) = floor {
                sink.BeginFigure(
                    Vector2 {
                        X: first.X,
                        Y: floor,
                    },
                    D2D1_FIGURE_BEGIN_FILLED,
                );
                sink.AddLine(first);
            } else {
                sink.BeginFigure(first, D2D1_FIGURE_BEGIN_HOLLOW);
            }
            // 滑動中的曲線已經取樣得很密，直接連線就夠平滑
            #[allow(clippy::cast_precision_loss)]
            let dense = last.X - first.X < DENSE_STEP * (coords.len() - 1) as f32;
            if dense {
                sink.AddLines(&coords[1..]);
            }
            let curved = if dense { &[] } else { coords };
            for (pair, slope) in curved.windows(2).zip(tangents.windows(2)) {
                let (p1, p2) = (pair[0], pair[1]);
                let third = (p2.X - p1.X) / 3.0;
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: Vector2 {
                        X: p1.X + third,
                        Y: (slope[0] * third + p1.Y).clamp(self.min_y, self.max_y),
                    },
                    point2: Vector2 {
                        X: p2.X - third,
                        Y: (-slope[1] * third + p2.Y).clamp(self.min_y, self.max_y),
                    },
                    point3: p2,
                });
            }
            if let Some(floor) = floor {
                sink.AddLine(Vector2 {
                    X: last.X,
                    Y: floor,
                });
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            } else {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()
                .map_err(|e| classify_dx_error("sparkline close", &e))?;
            Ok(path)
        }
    }
}

/// 有標籤的進度條：標題列以下、長條開始的位置（DIP，含 1 DIP 的反鋸齒）。
const BAR_TOP: f32 = 20.0;

/// 進度條的粗細（DIP）；`alone` 為沒有標題列。
const fn bar_height(alone: bool) -> f32 {
    if alone { 8.0 } else { 6.0 }
}

/// 進度條填滿的長度（DIP）；接近空的時候不畫。
fn filled_width(ratio: f32, width: f32, height: f32) -> f32 {
    if ratio > 0.005 {
        (width * ratio.clamp(0.0, 1.0)).max(height)
    } else {
        0.0
    }
}

/// 要畫的一段文字與它的框。
struct TextJob<'a> {
    content: &'a str,
    size: f32,
    weight: u16,
    tabular_nums: bool,
    ellipsis: bool,
    rect: D2D_RECT_F,
    /// 0 靠左、1 置中、2 靠右
    align: u8,
}

/// 一般文字（可帶行內圖示）與 `[center]` 文字：圖示的名稱與位置，以及其後的文字。
fn text_job<'a>(
    p: &DrawPrimitive,
    content: &'a str,
    size: f32,
    weight: u16,
    tabular_nums: bool,
    ellipsis: bool,
) -> (Option<(&'a str, D2D_RECT_F)>, TextJob<'a>) {
    let mut rect = D2D_RECT_F {
        left: p.x,
        top: p.y,
        right: p.x + p.width,
        bottom: p.y + p.height,
    };
    let centered = content.strip_prefix("[center]").map(str::trim);
    let (icon, text) = centered.map_or_else(|| split_inline_icon(content), |text| (None, text));
    let icon = icon.map(|name| {
        let edge = inline_icon_size(size);
        let top = p.y + (p.height - edge).max(0.0) * 0.5;
        let place = D2D_RECT_F {
            left: p.x,
            top,
            right: p.x + edge,
            bottom: top + edge,
        };
        rect.left += edge + INLINE_ICON_GAP;
        (name, place)
    });
    let job = TextJob {
        content: text,
        size,
        weight,
        tabular_nums,
        ellipsis,
        rect,
        align: u8::from(centered.is_some()),
    };
    (icon, job)
}

/// 以像素為單位畫文字：96 DPI、縮放放在變換裡、位移為整數像素，畫完還原。
///
/// 高 DPI 的裝置內容會把文字基線連同 DIP 位移一起對齊，同一段文字因此隨表面在共用材質裡的位置
/// （系統每次更新都給不同的位置）上下跳一個像素；換成像素之後，在哪裡畫都對齊到同一列。
///
/// # Safety
/// `ctx` 必須位於有效的 `BeginDraw`/`EndDraw` 區間內。
unsafe fn in_pixels(ctx: &ID2D1DeviceContext, draw: impl FnOnce()) {
    // SAFETY: 由呼叫端保證；DPI 與變換成對還原。
    unsafe {
        let (mut dpi, mut dpi_y) = (96.0_f32, 96.0_f32);
        ctx.GetDpi(&raw mut dpi, &raw mut dpi_y);
        let mut own = Matrix3x2::identity();
        ctx.GetTransform(&raw mut own);
        let scale = dpi / 96.0;
        let pixels = |dip: f32| whole_pixel(dip * scale);
        ctx.SetDpi(96.0, 96.0);
        ctx.SetTransform(&Matrix3x2 {
            M11: own.M11 * scale,
            M12: own.M12 * scale,
            M21: own.M21 * scale,
            M22: own.M22 * scale,
            M31: pixels(own.M31),
            M32: pixels(own.M32),
        });
        draw();
        ctx.SetDpi(dpi, dpi_y);
        ctx.SetTransform(&raw const own);
    }
}

/// 由 DIP 換算回來的位移與整數像素只差浮點誤差時，就是那個整數。
fn whole_pixel(px: f32) -> f32 {
    let near = px.round();
    if (px - near).abs() < 0.01 { near } else { px }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_text(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    content: &str,
    font_size: f32,
    weight: u16,
    tabular_nums: bool,
    ellipsis: bool,
    rect: D2D_RECT_F,
    color: ColorRgba,
    align: u8,
) -> Result<(), RenderError> {
    let job = TextJob {
        content,
        size: font_size,
        weight,
        tabular_nums,
        ellipsis,
        rect,
        align,
    };
    // SAFETY: 由呼叫端保證位於繪製區間內。
    unsafe { draw_text_job(ctx, gpu, resources, &job, color) }
}

/// 排好一段文字；傳回版面與實際的框（自訂字型縮小時往下移一點）。
fn lay_text(
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    job: &TextJob<'_>,
) -> Result<(IDWriteTextLayout, D2D_RECT_F), RenderError> {
    let &TextJob {
        content,
        size: font_size,
        weight,
        tabular_nums,
        ellipsis,
        rect,
        align,
    } = job;
    let wide: Vec<u16> = content.encode_utf16().collect();
    let active_family = resources.active_font_family.borrow();
    let family_opt = (!active_family.is_empty()).then_some(active_family.as_str());
    // 版面依系統字型度量：自訂字型較寬時縮小字級放入同一位置（下限 78%），維持置中
    let rect_w = (rect.right - rect.left).max(1.0);
    let fitted_size = family_opt.map_or(font_size, |fam| {
        fit_custom_font_size(
            gpu,
            resources,
            fam,
            content,
            font_size,
            weight,
            tabular_nums,
            rect_w,
        )
    });
    // 置中對齊（`align == 1`）的格式已垂直置中，縮小後不需再下移
    let rect = if align == 1 {
        rect
    } else {
        D2D_RECT_F {
            top: rect.top + (font_size - fitted_size) * 0.6,
            ..rect
        }
    };
    let font_size = fitted_size;
    let heavier = resources.heavier.get();
    let (weight, tabular_nums) = glass::clear_type(heavier, content, weight, tabular_nums);
    let format = cached_text_format(
        &gpu.dwrite_factory,
        &resources.fonts,
        &resources.formats,
        family_opt,
        font_size,
        weight,
        align,
        ellipsis,
    )?;
    let eff_weight = resources
        .fonts
        .effective_weight_for_family(family_opt, weight);
    let is_custom = family_opt.is_some();
    drop(active_family);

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
        resources.fonts.refine_layout(
            &layout,
            wide.len(),
            clamp_font_size(font_size),
            tabular_nums,
        );
        if is_custom {
            resources.fonts.refine_custom_layout(
                &layout,
                &wide,
                clamp_font_size(font_size),
                tabular_nums,
            );
        }
        resources.fonts.soften_cjk_runs(
            &layout,
            &wide,
            glass::clear_cjk_weight(heavier, eff_weight),
        );
        Ok((layout, rect))
    }
}

/// 畫一段文字；透明卡片上畫到文字層。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_text_job(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    job: &TextJob<'_>,
    color: ColorRgba,
) -> Result<(), RenderError> {
    if job.content.is_empty() {
        return Ok(());
    }
    let ctx = resources.ink.as_ref().unwrap_or(ctx);
    let (layout, rect) = match resources.inks_seen.take(resources, job) {
        Some(ready) => ready,
        None => lay_text(gpu, resources, job)?,
    };
    // SAFETY: 由呼叫端保證位於繪製區間內；`layout` 在呼叫期間有效。
    unsafe {
        let brush = make_brush(ctx, color)?;
        if let (Some(glyph), Some('▲' | '▼')) = (resources.glyph.get(), job.content.chars().next())
        {
            let glyph = make_brush(ctx, glyph)?;
            let first = DWRITE_TEXT_RANGE {
                startPosition: 0,
                length: 1,
            };
            // 設定失敗時整段用同一種顏色
            let _ = layout.SetDrawingEffect(&glyph, first);
        }
        in_pixels(ctx, || {
            ctx.DrawTextLayout(
                Vector2 {
                    X: rect.left,
                    Y: rect.top,
                },
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        });
        Ok(())
    }
}

/// 繪製類比時鐘表面：外環、60 刻度、1–12 數字與時／分／秒指針（主題語意色）。
///
/// 極簡表面省略刻度與數字，僅保留外環、指針與中心軸。指針角度由本地時區時間分量推算；
/// 分針隨秒數平滑移動，秒針僅在 `show_seconds` 為 true 時繪製。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
unsafe fn draw_analog_clock(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    primitive: &DrawPrimitive,
    hour: u8,
    minute: u8,
    second: u8,
    show_seconds: bool,
    minimal_face: bool,
    palette: &ThemePalette,
) -> Result<(), RenderError> {
    let avail = primitive.width.min(primitive.height);
    if !avail.is_finite() || avail < 24.0 {
        return Ok(());
    }
    let cx = primitive.x + primitive.width * 0.5;
    let cy = primitive.y + primitive.height * 0.5;
    let radius = (avail * 0.5 - 1.0).max(10.0);
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        // 12 點鐘方向 = -90 度；分針含秒數小數以呈現平滑移動
        let minute_angle =
            (f32::from(minute) + f32::from(second) / 60.0) / 60.0 * 2.0 * PI - PI * 0.5;
        let hour_angle =
            ((f32::from(hour) % 12.0) + f32::from(minute) / 60.0) / 12.0 * 2.0 * PI - PI * 0.5;
        let second_angle = f32::from(second) / 60.0 * 2.0 * PI - PI * 0.5;
        let pt = |angle: f32, dist: f32| Vector2 {
            X: cx + angle.cos() * dist,
            Y: cy + angle.sin() * dist,
        };
        let hand_color = palette.text_primary;
        // 外環：細髮絲線（高對比改以前景色強化輪廓）；指針與圓環風格一律繪製
        let ring_color = if palette.high_contrast {
            palette.text_primary
        } else {
            palette.separator
        };
        let ring_brush = make_brush(ctx, ring_color)?;
        let ellipse = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        ctx.DrawEllipse(
            &raw const ellipse,
            &ring_brush,
            if palette.high_contrast { 1.5 } else { 1.0 },
            None,
        );
        if minimal_face {
            // 只有指針的錶面：十二、三、六、九點四個刻度，看得出方向
            let tick_brush = make_brush(ctx, palette.text_secondary)?;
            let width = (radius * 0.05).clamp(1.5, 3.0);
            for quarter in 0..4_u8 {
                let angle = f32::from(quarter) * PI * 0.5;
                ctx.DrawLine(
                    pt(angle, radius * 0.86),
                    pt(angle, radius * 0.96),
                    &tick_brush,
                    width,
                    None,
                );
            }
        } else {
            // 刻度：60 分刻度 + 12 時刻度（每五格加重加長）
            let hour_tick_brush = make_brush(ctx, hand_color)?;
            let minute_tick_color = if palette.high_contrast {
                palette.text_primary
            } else {
                palette.text_tertiary
            };
            let minute_tick_brush = make_brush(ctx, minute_tick_color)?;
            for i in 0..60_u8 {
                let angle = f32::from(i) / 60.0 * 2.0 * PI - PI * 0.5;
                let is_hour = i % 5 == 0;
                let inner = if is_hour {
                    radius * 0.86
                } else {
                    radius * 0.93
                };
                let width = if is_hour {
                    (radius * 0.035).clamp(1.5, 3.0)
                } else {
                    1.0
                };
                ctx.DrawLine(
                    pt(angle, inner),
                    pt(angle, radius - 1.5),
                    if is_hour {
                        &hour_tick_brush
                    } else {
                        &minute_tick_brush
                    },
                    width,
                    None,
                );
            }
            // 1–12 數字：置於時刻度內側（0.71R），於各自位置水平垂直置中（前景色，
            // 與高對比外環同色，維持高對比下的可讀性）
            let number_color = palette.text_primary;
            let number_font_size = (radius * 0.2).clamp(9.0, 22.0);
            let number_box = radius * 0.36;
            for n in 1..=12_u8 {
                let angle = f32::from(n) / 12.0 * 2.0 * PI - PI * 0.5;
                let center = pt(angle, radius * 0.71);
                let rect = D2D_RECT_F {
                    left: center.X - number_box * 0.5,
                    top: center.Y - number_box * 0.5,
                    right: center.X + number_box * 0.5,
                    bottom: center.Y + number_box * 0.5,
                };
                draw_text(
                    ctx,
                    gpu,
                    resources,
                    &n.to_string(),
                    number_font_size,
                    500,
                    false,
                    false,
                    rect,
                    number_color,
                    1,
                )?;
            }
        }
        // 指針：時、分（皆前景色，圓頭筆觸）；秒針採危險紅（Apple 時鐘傳統）
        let hand_brush = make_brush(ctx, hand_color)?;
        let hour_w = (radius * 0.075).clamp(2.5, 8.0);
        ctx.DrawLine(
            pt(hour_angle, -radius * 0.12),
            pt(hour_angle, radius * 0.50),
            &hand_brush,
            hour_w,
            resources.round_stroke.as_ref(),
        );
        let minute_w = (radius * 0.055).clamp(2.0, 6.0);
        ctx.DrawLine(
            pt(minute_angle, -radius * 0.16),
            pt(minute_angle, radius * 0.72),
            &hand_brush,
            minute_w,
            resources.round_stroke.as_ref(),
        );
        if show_seconds {
            let sec_brush = make_brush(ctx, palette.danger)?;
            let sec_w = (radius * 0.022).clamp(1.0, 2.5);
            ctx.DrawLine(
                pt(second_angle, -radius * 0.22),
                pt(second_angle, radius * 0.82),
                &sec_brush,
                sec_w,
                resources.round_stroke.as_ref(),
            );
        }
        // 中心軸：前景色圓點疊加強調色小芯
        let cap_r = (radius * 0.055).clamp(2.5, 6.0);
        let cap = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: cap_r,
            radiusY: cap_r,
        };
        let cap_brush = make_brush(ctx, hand_color)?;
        ctx.FillEllipse(&raw const cap, &cap_brush);
        let dot_r = (radius * 0.025).clamp(1.2, 3.0);
        let dot = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: dot_r,
            radiusY: dot_r,
        };
        let dot_brush = make_brush(ctx, palette.accent)?;
        ctx.FillEllipse(&raw const dot, &dot_brush);
    }
    Ok(())
}

/// 單色比例條底軌的不透明度（相對於填色）。
const SOLID_TRACK_ALPHA: f32 = 0.24;

/// 繪製 Apple Weather 風格區間條（4.5 DIP 圓角底軌、漸層區間膠囊與選配目前位置白圓點，`FP-163`）。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
unsafe fn draw_range_bar(
    ctx: &ID2D1DeviceContext,
    primitive: &DrawPrimitive,
    start: f32,
    end: f32,
    marker: Option<f32>,
    start_color: SemanticColor,
    end_color: SemanticColor,
    palette: &ThemePalette,
) -> Result<(), RenderError> {
    if !primitive.width.is_finite() || primitive.width < 4.0 {
        return Ok(());
    }
    let start = if start.is_finite() { start } else { 0.0 };
    let end = if end.is_finite() { end } else { start };
    // 起訖同色、且由終點 0 倒寫到起點：單色的比例條（溫標區間的終點一定大於起點，不會是 0）。
    // 底軌用該色的淡色，比例為 0 時不畫填色
    let solid = start_color == end_color && end <= 0.0;
    let solid_color = palette.resolve_semantic(start_color);
    let empty = solid && (end - start).abs() <= 0.005;
    let marker = marker.filter(|m| m.is_finite());
    let bar_h = 4.5_f32;
    let bar_r = bar_h * 0.5;
    let bar_y = primitive.y + (primitive.height - bar_h) * 0.5;
    let track = track_shape(palette, primitive, bar_y, bar_h);
    let s = start.min(end).clamp(0.0, 1.0);
    let e = start.max(end).clamp(0.0, 1.0);
    let seg_left = primitive.x + primitive.width * s;
    let seg_right = (primitive.x + primitive.width * e)
        .max(seg_left + bar_h)
        .min(primitive.x + primitive.width);
    let seg_left = seg_left.min((seg_right - bar_h).max(primitive.x));
    let capsule = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: seg_left,
            top: bar_y,
            right: seg_right,
            bottom: bar_y + bar_h,
        },
        radiusX: bar_r,
        radiusY: bar_r,
    };
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        if palette.high_contrast {
            let outline_brush = make_brush(ctx, palette.text_primary)?;
            ctx.DrawRoundedRectangle(&raw const track, &outline_brush, 1.0, None);
            if !empty {
                let fill = if solid { solid_color } else { palette.accent };
                let fill_brush = make_brush(ctx, fill)?;
                ctx.FillRoundedRectangle(&raw const capsule, &fill_brush);
            }
        } else if solid {
            let track_brush = make_brush(
                ctx,
                ColorRgba {
                    a: solid_color.a * SOLID_TRACK_ALPHA,
                    ..solid_color
                },
            )?;
            ctx.FillRoundedRectangle(&raw const track, &track_brush);
            if !empty {
                let fill_brush = make_brush(ctx, solid_color)?;
                ctx.FillRoundedRectangle(&raw const capsule, &fill_brush);
            }
        } else {
            let track_brush = make_brush(ctx, palette.gauge_track)?;
            ctx.FillRoundedRectangle(&raw const track, &track_brush);
            // Apple Weather 連續溫標漸層（依整條軌道 x 座標對齊色帶，確保同溫跨列色相一致）：
            // 冷藍 → 柔薄荷綠 → 暖金黃 → 橘 → 珊瑚紅，避免過飽和螢光綠或相鄰度數跳色
            let c_start = palette.resolve_semantic(start_color);
            let c_end = palette.resolve_semantic(end_color);
            let thermal_mint = ColorRgba::new(0.42, 0.80, 0.56, 1.0);
            let thermal_gold = ColorRgba::new(0.98, 0.82, 0.28, 1.0);
            let thermal_orange = ColorRgba::new(0.99, 0.56, 0.16, 1.0);
            let thermal_coral = ColorRgba::new(0.98, 0.34, 0.24, 1.0);
            let stops: Vec<D2D1_GRADIENT_STOP> = match (start_color, end_color) {
                (SemanticColor::Accent, SemanticColor::Warning | SemanticColor::Danger) => vec![
                    D2D1_GRADIENT_STOP {
                        position: 0.0,
                        color: to_d2d_color(ColorRgba::new(0.24, 0.72, 0.98, 1.0)),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 0.45,
                        color: to_d2d_color(thermal_gold),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.0,
                        color: to_d2d_color(if end_color == SemanticColor::Danger {
                            thermal_coral
                        } else {
                            thermal_orange
                        }),
                    },
                ],
                (SemanticColor::Success, SemanticColor::Warning | SemanticColor::Danger) => vec![
                    D2D1_GRADIENT_STOP {
                        position: 0.0,
                        color: to_d2d_color(thermal_mint),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 0.42,
                        color: to_d2d_color(thermal_gold),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 0.78,
                        color: to_d2d_color(thermal_orange),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.0,
                        color: to_d2d_color(if end_color == SemanticColor::Danger {
                            thermal_coral
                        } else {
                            thermal_orange
                        }),
                    },
                ],
                (SemanticColor::Warning, SemanticColor::Danger) => vec![
                    D2D1_GRADIENT_STOP {
                        position: 0.0,
                        color: to_d2d_color(thermal_gold),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 0.55,
                        color: to_d2d_color(thermal_orange),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.0,
                        color: to_d2d_color(thermal_coral),
                    },
                ],
                _ => vec![
                    D2D1_GRADIENT_STOP {
                        position: 0.0,
                        color: to_d2d_color(c_start),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.0,
                        color: to_d2d_color(c_end),
                    },
                ],
            };
            if let Some(grad) = linear_gradient_brush(
                ctx,
                &stops,
                (primitive.x, bar_y),
                (primitive.x + primitive.width, bar_y),
            ) {
                ctx.FillRoundedRectangle(&raw const capsule, &grad);
            } else {
                let fallback = make_brush(ctx, c_end)?;
                ctx.FillRoundedRectangle(&raw const capsule, &fallback);
            }
        }

        if let Some(m) = marker {
            let mx = (primitive.x + primitive.width * m.clamp(0.0, 1.0))
                // 最短的膠囊兩端相等，捨入後可能顛倒：不能用 `clamp`
                .max(seg_left + bar_r)
                .min(seg_right - bar_r);
            let my = bar_y + bar_r;
            let dot_r = 3.0_f32;
            let halo = D2D1_ELLIPSE {
                point: Vector2 { X: mx, Y: my },
                radiusX: dot_r + 1.0,
                radiusY: dot_r + 1.0,
            };
            let dot = D2D1_ELLIPSE {
                point: Vector2 { X: mx, Y: my },
                radiusX: dot_r,
                radiusY: dot_r,
            };
            let halo_col = if palette.high_contrast {
                palette.surface_bg_fallback
            } else {
                shade(palette, 0.28)
            };
            let dot_col = if palette.high_contrast {
                palette.text_primary
            } else {
                ColorRgba::new(1.0, 1.0, 1.0, 0.98)
            };
            let halo_brush = make_brush(ctx, halo_col)?;
            let dot_brush = make_brush(ctx, dot_col)?;
            ctx.FillEllipse(&raw const halo, &halo_brush);
            ctx.FillEllipse(&raw const dot, &dot_brush);
        }
        Ok(())
    }
}

/// 繪製走勢圖水平虛線參考格線（`FP-164`）：均勻分佈於圖區內部（例如 3 條即 25%／50%／75%），
/// 不另畫實心底線以免與下方 `Divider` 疊成雙重平行線。
unsafe fn draw_sparkline_grid(
    ctx: &ID2D1DeviceContext,
    resources: &PaintResourceCache,
    primitive: &DrawPrimitive,
    grid_lines: u8,
    palette: &ThemePalette,
) -> Result<(), RenderError> {
    let lines = usize::from(grid_lines.clamp(1, 5));
    let top_y = primitive.y + 2.0;
    let bottom_y = (primitive.y + primitive.height - 2.0).max(top_y + 1.0);
    let plot_w = (primitive.width - 2.0).max(1.0);
    let dash_col = palette.chart_grid.unwrap_or(ColorRgba {
        a: if palette.high_contrast {
            0.40
        } else {
            (palette.separator.a * 0.75).clamp(0.06, 0.16)
        },
        ..palette.separator
    });
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        let dash_brush = make_brush(ctx, dash_col)?;
        #[allow(clippy::cast_precision_loss)]
        let denom = (lines + 1) as f32;
        #[allow(clippy::cast_precision_loss)]
        for i in 1..=lines {
            let t = (i as f32) / denom;
            let y = top_y + (bottom_y - top_y) * t;
            ctx.DrawLine(
                Vector2 {
                    X: primitive.x,
                    Y: y,
                },
                Vector2 {
                    X: primitive.x + plot_w,
                    Y: y,
                },
                &dash_brush,
                0.75,
                resources.dashed_stroke.as_ref(),
            );
        }
        Ok(())
    }
}

/// 取得（必要時建立並快取）外擴區域扣除卡片超橢圓的外部遮罩幾何：
/// 讓投影僅繪製於卡片之外，徹底杜絕半透明卡片內部滲入黑影。
fn get_or_build_shadow_clip(
    factory: &ID2D1Factory1,
    resources: &mut PaintResourceCache,
    card_shape: &ID2D1PathGeometry1,
    (width, height): (f32, f32),
    outset: f32,
) -> Option<ID2D1PathGeometry1> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let key = (
        width.round().clamp(1.0, 4096.0) as u16,
        height.round().clamp(1.0, 4096.0) as u16,
        outset.round().clamp(1.0, 256.0) as u16,
    );
    if let Some(cached) = resources.shadow_clips.get(&key) {
        return Some(cached.clone());
    }
    let pad = outset + 16.0;
    let outer_rect = D2D_RECT_F {
        left: -pad,
        top: -pad,
        right: width + pad,
        bottom: height + pad,
    };
    // SAFETY: `factory` 與 `card_shape` 為有效 COM 物件；`CombineWithGeometry` 輸出至獨立新建 `PathGeometry`。
    let clip = unsafe {
        let outer = factory
            .CreateRectangleGeometry(&raw const outer_rect)
            .ok()?;
        let path = factory.CreatePathGeometry().ok()?;
        let sink = path.Open().ok()?;
        let card_geom: ID2D1Geometry = card_shape.clone().into();
        let combine_ok = outer
            .CombineWithGeometry(&card_geom, D2D1_COMBINE_MODE_EXCLUDE, None, 0.25, &sink)
            .is_ok();
        let close_ok = sink.Close().is_ok();
        if !combine_ok || !close_ok {
            return None;
        }
        path
    };
    if resources.shadow_clips.len() >= 16 {
        resources.shadow_clips.clear();
    }
    resources.shadow_clips.insert(key, clip.clone());
    Some(clip)
}

/// 繪製卡片投影：以 Direct2D `CLSID_D2D1GaussianBlur` 依物理 DPI 對超橢圓遮罩做真高斯模糊並快取（`FP-166`），
/// 再以「外框扣除卡片本體」遮罩裁切，確保半透明卡片內部乾淨透亮。
#[allow(clippy::too_many_arguments)]
unsafe fn draw_card_shadow(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    card_shape: &ID2D1PathGeometry1,
    (width, height): (f32, f32),
    outset: f32,
    dpi_scale: f32,
    lift: f32,
    base_alpha: f32,
    light_card: bool,
) -> Result<(), RenderError> {
    if let Some(bmp) = get_or_build_gaussian_shadow(
        gpu,
        resources,
        card_shape,
        (width, height),
        outset,
        dpi_scale,
        light_card,
    ) {
        let clip_geom = get_or_build_shadow_clip(
            &gpu.d2d_factory,
            resources,
            card_shape,
            (width, height),
            outset,
        );
        let expand = lift * 5.0;
        let shift_y = lift * 6.0;
        let dest = D2D_RECT_F {
            left: -outset - expand,
            top: -outset - expand + shift_y,
            right: width + outset + expand,
            bottom: height + outset + expand + shift_y,
        };
        let opacity = (base_alpha + 0.14 * lift).clamp(0.0, 1.0);
        // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間；`bmp` 與 `ctx` 共用同一個 `ID2D1Device`。
        unsafe {
            if let Some(clip) = clip_geom {
                let D2D_SIZE_F {
                    width: right,
                    height: bottom,
                } = bmp.GetSize();
                let whole = D2D_RECT_F {
                    right,
                    bottom,
                    ..D2D_RECT_F::default()
                };
                let brush = bitmap_brush(ctx, &bmp, whole, dest, opacity)?;
                // 投影圖以外的地方沒有投影，不可把圖的邊緣拉出去
                ctx.PushAxisAlignedClip(&raw const dest, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                ctx.FillGeometry(&clip, &brush, None);
                ctx.PopAxisAlignedClip();
            } else {
                ctx.DrawBitmap(
                    &bmp,
                    Some(&raw const dest),
                    opacity,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            }
        }
        return Ok(());
    }
    // 軟體驅動或特效建立失敗時的安全降級路徑
    let (contact_blur, contact_offset, contact_alpha, contact_steps) = if light_card {
        (7.0, 2.0, base_alpha * 0.22, 6)
    } else {
        (4.0, 1.0, base_alpha * 0.5, 4)
    };
    let ambient_blur = (26.0 + 8.0 * lift).min(outset - 2.0).max(2.0);
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        draw_shadow_layer(
            ctx,
            (width, height, CARD_CORNER_RADIUS_DIP),
            ambient_blur,
            8.0 + 6.0 * lift,
            base_alpha * 0.64 + 0.12 * lift,
            16,
        )?;
        draw_shadow_layer(
            ctx,
            (width, height, CARD_CORNER_RADIUS_DIP),
            contact_blur,
            contact_offset,
            contact_alpha,
            contact_steps,
        )
    }
}

/// 取得（必要時建立並快取）沿超橢圓外形的真高斯模糊投影位圖（依物理 DPI 繪製，環境層＋接觸層，`FP-166`）。
#[allow(clippy::too_many_lines)]
fn get_or_build_gaussian_shadow(
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    card_shape: &ID2D1PathGeometry1,
    (width, height): (f32, f32),
    outset: f32,
    dpi_scale: f32,
    light_card: bool,
) -> Option<ID2D1Bitmap1> {
    let scale = dpi_scale.clamp(0.75, 2.5);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let dpi_q = (scale * 4.0).round().clamp(3.0, 10.0) as u16;
    let snapped_scale = f32::from(dpi_q) * 0.25;
    let dpi = snapped_scale * 96.0;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let key = (
        width.round().clamp(1.0, 4096.0) as u16,
        height.round().clamp(1.0, 4096.0) as u16,
        outset.round().clamp(1.0, 256.0) as u16,
        dpi_q,
        light_card,
    );
    if let Some(cached) = resources.shadow_bitmaps.get(&key) {
        return Some(cached.clone());
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let bmp_w = ((width + 2.0 * outset) * snapped_scale)
        .round()
        .clamp(4.0, 4096.0) as u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let bmp_h = ((height + 2.0 * outset) * snapped_scale)
        .round()
        .clamp(4.0, 4096.0) as u32;
    let bmp_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: dpi,
        dpiY: dpi,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        ..Default::default()
    };
    let size = D2D_SIZE_U {
        width: bmp_w,
        height: bmp_h,
    };
    // SAFETY: 於獨立暫存 `ID2D1DeviceContext` 以目標 DPI 建立遮罩與模糊結果位圖（不干擾主畫布 `BeginDraw`），
    // 成對執行 `BeginDraw`/`EndDraw`，產出的 `ID2D1Bitmap1` 與共享 `d2d_device` 綁定並可安全跨 context 繪製。
    let shadow_bmp = unsafe {
        let scratch = gpu
            .d2d_device
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
            .ok()?;
        scratch.SetDpi(dpi, dpi);
        let mask_bmp = scratch
            .CreateBitmap(size, None, 0, &raw const bmp_props)
            .ok()?;
        let out_bmp = scratch
            .CreateBitmap(size, None, 0, &raw const bmp_props)
            .ok()?;
        let blur = scratch.CreateEffect(&CLSID_D2D1GaussianBlur).ok()?;
        let border_soft: u32 = 0;
        let _ = blur.SetValue(
            u32::try_from(D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0).unwrap_or(2),
            D2D1_PROPERTY_TYPE_UNKNOWN,
            &border_soft.to_le_bytes(),
        );
        let opt_balanced: u32 =
            u32::try_from(D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0).unwrap_or(1);
        let _ = blur.SetValue(
            u32::try_from(D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0).unwrap_or(1),
            D2D1_PROPERTY_TYPE_UNKNOWN,
            &opt_balanced.to_le_bytes(),
        );

        let clear = D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        };
        let shift_to_outset = Matrix3x2::translation(outset, outset);

        // 先清空最終投影位圖
        scratch.SetTarget(&out_bmp);
        scratch.BeginDraw();
        scratch.Clear(Some(&raw const clear));
        scratch.EndDraw(None, None).ok()?;

        // 雙層真高斯模糊（數值以 base_alpha = 1.0 正規化，實際繪製時以 DrawBitmap opacity 縮放）：
        // 1. 環境層：柔和廣域懸浮感；2. 接觸層：貼合超橢圓四角輪廓、淺色卡更柔更淡
        let ambient_sigma = ((outset - 8.0) * 0.34).clamp(4.0, 11.5);
        let (contact_sigma, contact_y, contact_weight) = if light_card {
            (3.2_f32, 2.0_f32, 0.24_f32)
        } else {
            (2.2_f32, 1.2_f32, 0.42_f32)
        };
        for (sigma, offset_y, weight) in [
            (ambient_sigma, 7.0_f32, 0.72_f32),
            (contact_sigma, contact_y, contact_weight),
        ] {
            // 解除前輪輸入綁定再將 mask_bmp 設為繪圖目標，遵守 Direct2D 資源綁定規範
            blur.SetInput(0, None, true);
            scratch.SetTarget(&mask_bmp);
            scratch.BeginDraw();
            scratch.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            scratch.Clear(Some(&raw const clear));
            scratch.SetTransform(&raw const shift_to_outset);
            let mask_brush = scratch
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: weight,
                    },
                    None,
                )
                .ok()?;
            scratch.FillGeometry(card_shape, &mask_brush, None);
            scratch.SetTransform(&Matrix3x2::identity());
            scratch.EndDraw(None, None).ok()?;

            // 執行真實高斯模糊並疊加至投影結果位圖
            blur.SetInput(0, &mask_bmp, true);
            let _ = blur.SetValue(
                u32::try_from(D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0).unwrap_or(0),
                D2D1_PROPERTY_TYPE_UNKNOWN,
                &sigma.to_le_bytes(),
            );
            let output_img = blur.GetOutput().ok()?;
            scratch.SetTarget(&out_bmp);
            scratch.BeginDraw();
            scratch.DrawImage(
                &output_img,
                Some(&Vector2 {
                    X: 0.0,
                    Y: offset_y,
                }),
                None,
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
            scratch.EndDraw(None, None).ok()?;
        }
        blur.SetInput(0, None, true);
        out_bmp
    };

    if resources.shadow_bitmaps.len() >= 16 {
        resources.shadow_bitmaps.clear();
    }
    resources.shadow_bitmaps.insert(key, shadow_bmp.clone());
    Some(shadow_bmp)
}

/// 以多層漸擴圓角矩形近似單一高斯投影層。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
/// [`draw_shadow_layer`] 的各層（顏色與圓角矩形；提示以它建立快取）。
fn shadow_layers(
    (width, height, radius): (f32, f32, f32),
    blur: f32,
    offset_y: f32,
    total_alpha: f32,
    steps: u8,
) -> Vec<(ColorRgba, D2D1_ROUNDED_RECT)> {
    let weight_sum: f32 = (0..steps)
        .map(|i| 1.0 - f32::from(i) / f32::from(steps))
        .sum();
    (0..steps)
        .map(|i| {
            let t = f32::from(i + 1) / f32::from(steps);
            let spread = blur * t;
            let weight = 1.0 - f32::from(i) / f32::from(steps);
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 1.0 - spread,
                    top: 1.0 - spread + offset_y,
                    right: width - 1.0 + spread,
                    bottom: height - 1.0 + spread + offset_y,
                },
                radiusX: radius + spread,
                radiusY: radius + spread,
            };
            (
                ColorRgba::new(0.0, 0.0, 0.0, total_alpha * weight / weight_sum),
                rr,
            )
        })
        .collect()
}

unsafe fn draw_shadow_layer(
    ctx: &ID2D1DeviceContext,
    size: (f32, f32, f32),
    blur: f32,
    offset_y: f32,
    total_alpha: f32,
    steps: u8,
) -> Result<(), RenderError> {
    // 各層權重向外線性遞減，疊加後的衰減曲線近似高斯尾部
    for (color, rr) in shadow_layers(size, blur, offset_y, total_alpha, steps) {
        // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
        unsafe {
            let brush = make_brush(ctx, color)?;
            ctx.FillRoundedRectangle(&raw const rr, &brush);
        }
    }
    Ok(())
}

/// 自訂字型放入依系統字型排定的寬度 `avail_w`：回傳實際使用的字級（下限為原字級的 78%）。
///
/// - 系統字型本身就放不下（需要省略號的長文字）時，只縮到與系統字型同寬，其餘交給省略號，
///   不會因此一律縮到下限而比旁邊的文字小一號；
/// - 字級連動字距會讓縮小後的文字相對變鬆，因此每次縮小後重新量測，最多四輪；
/// - 結果依（字族、內容、字級、字重、寬度）快取，並取 0.5 DIP 級距，逐秒重繪不再重複量測，
///   也不會讓文字格式快取被連續字級塞滿。
#[allow(clippy::too_many_arguments)]
fn fit_custom_font_size(
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    family: &str,
    content: &str,
    font_size: f32,
    weight: u16,
    tabular_nums: bool,
    avail_w: f32,
) -> f32 {
    #[allow(clippy::cast_possible_truncation)]
    let key = FitKey {
        family: family.to_string(),
        content: content.to_string(),
        size_tenths: (font_size * 10.0).round() as i32,
        weight,
        tabular_nums,
        avail_tenths: (avail_w * 10.0).round() as i32,
        heavier: resources.heavier.get(),
    };
    if let Some(&cached) = resources.fitted_sizes.borrow().get(&key) {
        return cached;
    }
    let measure = |fam: Option<&str>, size: f32| {
        text_width_with(gpu, resources, fam, content, size, weight, tabular_nums)
    };
    let floor = font_size * CUSTOM_FONT_MIN_FIT_SCALE;
    let mut size = font_size;
    let mut width = measure(Some(family), size);
    if width > avail_w + 0.5 {
        // 系統字型也放不下時，目標寬度放寬為系統字型寬度（之後由省略號處理）
        let target = avail_w.max(measure(None, font_size));
        for _ in 0..4 {
            if width <= target + 0.5 || size <= floor {
                break;
            }
            // 多縮 1% 吸收字距與取整誤差，再取 0.5 DIP 級距（向下取，確保放得下）
            size = ((size * (target / width) * 0.99 * 2.0).floor() / 2.0).max(floor);
            width = measure(Some(family), size);
        }
    }
    let mut cache = resources.fitted_sizes.borrow_mut();
    if cache.len() >= 512 {
        cache.clear();
    }
    cache.insert(key, size);
    size
}

/// 以實際字型量測單行文字寬度（DIP）；失敗時退回保守估算。
fn text_width(
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    content: &str,
    font_size: f32,
    weight: u16,
    tabular_nums: bool,
) -> f32 {
    let active_family = resources.active_font_family.borrow();
    let family_opt = (!active_family.is_empty()).then_some(active_family.as_str());
    text_width_with(
        gpu,
        resources,
        family_opt,
        content,
        font_size,
        weight,
        tabular_nums,
    )
}

/// 以指定字族（`None` 為系統預設）量測單行文字寬度（DIP）；失敗時退回保守估算。
fn text_width_with(
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    family: Option<&str>,
    content: &str,
    font_size: f32,
    weight: u16,
    tabular_nums: bool,
) -> f32 {
    if content.is_empty() {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let approx = (content.chars().count() as f32) * font_size * 0.62;
    let heavier = resources.heavier.get();
    let (weight, tabular_nums) = glass::clear_type(heavier, content, weight, tabular_nums);
    let Ok(format) = cached_text_format(
        &gpu.dwrite_factory,
        &resources.fonts,
        &resources.formats,
        family,
        font_size,
        weight,
        0,
        false,
    ) else {
        return approx;
    };
    let wide: Vec<u16> = content.encode_utf16().collect();
    // SAFETY: `wide` 生命週期涵蓋 `CreateTextLayout` 與 `GetMetrics` 呼叫。
    unsafe {
        let Ok(layout) = gpu
            .dwrite_factory
            .CreateTextLayout(&wide, &format, 4096.0, 256.0)
        else {
            return approx;
        };
        resources.fonts.refine_layout(
            &layout,
            wide.len(),
            clamp_font_size(font_size),
            tabular_nums,
        );
        if family.is_some_and(|f| !f.is_empty()) {
            resources.fonts.refine_custom_layout(
                &layout,
                &wide,
                clamp_font_size(font_size),
                tabular_nums,
            );
        }
        let eff_weight = resources.fonts.effective_weight_for_family(family, weight);
        resources.fonts.soften_cjk_runs(
            &layout,
            &wide,
            glass::clear_cjk_weight(heavier, eff_weight),
        );
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&raw mut metrics).is_ok() {
            metrics.widthIncludingTrailingWhitespace.ceil()
        } else {
            approx
        }
    }
}

/// 圓環數值的字級：超過可用寬度時等比縮小（取整數字級），但不低於輔助標註下限。
fn gauge_value_font(
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    content: &str,
    base_font: f32,
    inner_width: f32,
) -> f32 {
    let w = text_width(gpu, resources, content, base_font, GAUGE_VALUE_WEIGHT, true);
    let font = if w > inner_width {
        (base_font * inner_width / w).floor()
    } else {
        base_font
    };
    font.max(deskkit_common::design::FONT_CAPTION_MIN_DIP)
}

/// 圓環數值字重：與卡片其他資料型主數字統一（FP-162）。
const GAUGE_VALUE_WEIGHT: u16 = 540;

/// 於圓環中心繪製數值：先量測再等比縮字；仍放不下且含單位時拆成「數值 / 單位」兩行，永不裁切。
#[allow(clippy::too_many_arguments)]
unsafe fn draw_gauge_value(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    text: &str,
    cx: f32,
    cy: f32,
    inner_width: f32,
    base_font: f32,
    palette: &ThemePalette,
) -> Result<(), RenderError> {
    let weight = GAUGE_VALUE_WEIGHT;
    // 「數值 單位」一律拆成大字數值（約直徑 22%、540 字重）+ 小字單位（11.5 DIP 次要色），同一排圓環版式一致
    let split = text
        .rsplit_once(' ')
        .filter(|(number, unit)| !number.contains(' ') && !unit.is_empty());
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        if let Some((number, unit)) = split {
            let number_font = gauge_value_font(gpu, resources, number, base_font, inner_width);
            let unit_font = (number_font * 0.48).clamp(11.5, 13.0);
            let top = cy - f32::midpoint(number_font * 1.2, unit_font * 1.25);
            draw_text(
                ctx,
                gpu,
                resources,
                number,
                number_font,
                weight,
                true,
                false,
                D2D_RECT_F {
                    left: cx - inner_width * 0.5 - 2.0,
                    top,
                    right: cx + inner_width * 0.5 + 2.0,
                    bottom: top + number_font * 1.2,
                },
                palette.text_primary,
                1,
            )?;
            draw_text(
                ctx,
                gpu,
                resources,
                unit,
                unit_font,
                500,
                false,
                false,
                D2D_RECT_F {
                    left: cx - inner_width * 0.5 - 2.0,
                    top: top + number_font * 1.2,
                    right: cx + inner_width * 0.5 + 2.0,
                    bottom: top + number_font * 1.2 + unit_font * 1.25,
                },
                palette.text_secondary,
                1,
            )
        } else {
            let font = gauge_value_font(gpu, resources, text, base_font, inner_width);
            draw_text(
                ctx,
                gpu,
                resources,
                text,
                font,
                weight,
                true,
                false,
                D2D_RECT_F {
                    left: cx - inner_width * 0.5 - 2.0,
                    top: cy - font * 0.72,
                    right: cx + inner_width * 0.5 + 2.0,
                    bottom: cy + font * 0.72,
                },
                palette.text_primary,
                1,
            )
        }
    }
}

/// Fritsch–Carlson 單調三次插值的各點切線（dy/dx）。
///
/// 相鄰兩段斜率異號或任一為零（峰、谷、平台）時切線為零；其餘取加權調和平均，
/// 保證每一段曲線都落在兩端點的縱座標之間。
fn monotone_tangents(points: &[Vector2]) -> Vec<f32> {
    let slope = |a: Vector2, b: Vector2| {
        let dx = b.X - a.X;
        if dx.abs() < f32::EPSILON {
            0.0
        } else {
            (b.Y - a.Y) / dx
        }
    };
    let n = points.len();
    let mut tangents = vec![0.0; n];
    if n < 2 {
        return tangents;
    }
    tangents[0] = slope(points[0], points[1]);
    tangents[n - 1] = slope(points[n - 2], points[n - 1]);
    for k in 1..n - 1 {
        let (prev, cur, next) = (points[k - 1], points[k], points[k + 1]);
        let (d0, d1) = (slope(prev, cur), slope(cur, next));
        if d0 * d1 <= 0.0 {
            continue;
        }
        let (h0, h1) = (cur.X - prev.X, next.X - cur.X);
        tangents[k] = 3.0 * (h0 + h1) / ((2.0 * h1 + h0) / d0 + (h1 + 2.0 * h0) / d1);
    }
    // 端點切線不可與相鄰段反向，也不可陡於該段的三倍（否則第一段會過衝）
    for (k, neighbour) in [(0, 1), (n - 1, n - 2)] {
        let d = slope(points[k.min(neighbour)], points[k.max(neighbour)]);
        if tangents[k] * d <= 0.0 {
            tangents[k] = 0.0;
        } else if tangents[k].abs() > 3.0 * d.abs() {
            tangents[k] = 3.0 * d;
        }
    }
    tangents
}

/// 對齊裝置像素。
fn snap_px(value: f32, scale: f32) -> f32 {
    (value * scale).round() / scale
}

/// 繪製 Smart Stack 頁碼：卡片外側（右方，或依 `side` 改在左方）的半透明深色襯底與白色圓點（作用中為膠囊），
/// 任何桌布與卡片色調上對比都一致；版面見 [`crate::stack_dots`]。
unsafe fn draw_smart_stack_indicator(
    ctx: &ID2D1DeviceContext,
    width_dip: f32,
    height_dip: f32,
    dpi_scale: f32,
    indicator: crate::StackIndicator,
) -> Result<(), RenderError> {
    let scale = dpi_scale.max(0.5);
    let alpha = indicator.alpha.clamp(0.0, 1.0);
    let layout = crate::stack_dots::layout_on(
        width_dip,
        height_dip,
        indicator.total,
        indicator.position,
        indicator.side,
    );
    let cx = snap_px(layout.center_x, scale);
    let (_, top, _, bottom) = layout.platter;
    // 襯底寬度與圓點直徑的像素數同奇偶：圓點左右留白相等（不差半個像素）
    let dot_px = (4.0 * scale).round();
    let mut platter_px = (crate::stack_dots::PLATTER_WIDTH * scale).round();
    if (platter_px - dot_px).rem_euclid(2.0) > 0.5 {
        platter_px += 1.0;
    }
    let half_w = platter_px / scale * 0.5;
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        // 淺色桌布上也看得清楚：襯底黑色 48%＋0.5 DIP 內描邊，一般圓點白色 62%
        let platter_brush = make_brush(ctx, ColorRgba::new(0.0, 0.0, 0.0, 0.48 * alpha))?;
        let platter = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: cx - half_w,
                top: snap_px(top, scale),
                right: cx + half_w,
                bottom: snap_px(bottom, scale),
            },
            radiusX: half_w,
            radiusY: half_w,
        };
        ctx.FillRoundedRectangle(&raw const platter, &platter_brush);
        // 白色 10% 細線：深色桌布上也看得出襯底輪廓
        let stroke_brush = make_brush(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.10 * alpha))?;
        let inset = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: platter.rect.left + 0.25,
                top: platter.rect.top + 0.25,
                right: platter.rect.right - 0.25,
                bottom: platter.rect.bottom - 0.25,
            },
            radiusX: half_w - 0.25,
            radiusY: half_w - 0.25,
        };
        ctx.DrawRoundedRectangle(&raw const inset, &stroke_brush, 0.5, None);
        // 所有圓點共用一支筆刷，逐顆換不透明度
        let brush = make_brush(ctx, ColorRgba::new(1.0, 1.0, 1.0, 1.0))?;
        for dot in &layout.dots {
            // 一般圓點白色 62%，作用中 95%；兩端「還有更多」的圓點縮小並以整數像素直徑繪製
            let a = (0.62 + 0.33 * dot.emphasis) * dot.alpha * alpha;
            brush.SetOpacity(a);
            let diameter_px = (4.0 * dot.scale * scale).round().max(2.0);
            let r = diameter_px / scale * 0.5;
            let h = (dot.height - 4.0).max(0.0) + r * 2.0;
            let top = snap_px(dot.center_y - h * 0.5, scale);
            let pill = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - r,
                    top,
                    right: cx + r,
                    bottom: top + snap_px(h, scale),
                },
                radiusX: r,
                radiusY: r,
            };
            ctx.FillRoundedRectangle(&raw const pill, &brush);
        }
    }
    Ok(())
}

/// 拖移時「放開以疊成堆疊」提示膠囊：卡片正下方外側置中（不蓋住內容；位於投影外擴邊內），
/// 深色半透明材質白字，任何桌布上都清楚。
#[allow(clippy::too_many_arguments)]
unsafe fn draw_stack_drop_hint(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    width_dip: f32,
    height_dip: f32,
    dpi_scale: f32,
    alpha: f32,
    joins_stack: bool,
    above: bool,
) -> Result<(), RenderError> {
    let scale = dpi_scale.max(0.5);
    let alpha = alpha.clamp(0.0, 1.0);
    let text = if joins_stack {
        deskkit_common::ui_copy::HINT_DROP_TO_JOIN_STACK
    } else {
        deskkit_common::ui_copy::HINT_DROP_TO_STACK
    };
    // 寬度依字數（12 DIP 全形字）加左右各 16 DIP 內距
    #[allow(clippy::cast_precision_loss)]
    let w = text.chars().count() as f32 * 12.0 + 32.0;
    let h = 26.0_f32;
    let left = snap_px((width_dip - w) * 0.5, scale);
    // 卡片下方到工作區底的空間不夠（最下面一排，會被工作列擋住）時改畫在卡片上方
    let top = if above {
        snap_px(-8.0 - h, scale)
    } else {
        snap_px(height_dip + 8.0, scale)
    };
    let rect = D2D_RECT_F {
        left,
        top,
        right: left + w,
        bottom: top + h,
    };
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        let fill = make_brush(ctx, ColorRgba::new(0.0, 0.0, 0.0, 0.62 * alpha))?;
        let capsule = D2D1_ROUNDED_RECT {
            rect,
            radiusX: h * 0.5,
            radiusY: h * 0.5,
        };
        ctx.FillRoundedRectangle(&raw const capsule, &fill);
        draw_text(
            ctx,
            gpu,
            resources,
            text,
            12.0,
            590,
            false,
            false,
            rect,
            ColorRgba::new(1.0, 1.0, 1.0, alpha),
            1,
        )
    }
}

/// 是否要平均各行寬度：文字自己以 `\n` 分行（每行一句）時照原樣換行，不另外平均
/// （平均會把句子從中間拆開，例如「切／換」）。
#[must_use]
pub fn balance_wrap(text: &str) -> bool {
    !text.contains('\n')
}

/// 單位轉換（DirectComposition 動態失敗時還原用）。
const IDENTITY_TRANSFORM: Matrix3x2 = Matrix3x2 {
    M11: 1.0,
    M12: 0.0,
    M21: 0.0,
    M22: 1.0,
    M31: 0.0,
    M32: 0.0,
};

/// 一則桌面輕量提示的繪圖快取（`FP-69`）：本體的圓角幾何與三段文字版面，在這則提示顯示期間
/// 不變，第一幀建立後每幀重用（淡入淡出、懸停只改顏色與不透明度）。每次顯示新的提示時換一個新的。
#[derive(Default)]
pub struct ToastDrawCache {
    inner: std::cell::RefCell<Option<ToastCached>>,
    /// 降低飽和度的桌布裁切（`FP-110`；第一幀建立，之後每幀重用）
    crop: std::cell::RefCell<Option<crate::toast_crop::CachedCrop>>,
}

/// [`ToastDrawCache`] 的內容。
struct ToastCached {
    shape: windows::Win32::Graphics::Direct2D::ID2D1RoundedRectangleGeometry,
    message: windows::Win32::Graphics::DirectWrite::IDWriteTextLayout,
    action: Option<windows::Win32::Graphics::DirectWrite::IDWriteTextLayout>,
    detail: Option<windows::Win32::Graphics::DirectWrite::IDWriteTextLayout>,
    /// 單行文字（主文字與動作）的垂直修正 (DIP)：讓字的 em 框置中，而不是行框（`Z3`）
    line_dy: f32,
    /// 筆刷（每一種用途一個，每幀只 `SetColor`，不重新建立；`F5`）
    brushes: ToastBrushes,
    /// 投影的各層（筆刷已含該層的不透明度與本體大小，每幀直接填）
    shadow: Vec<(ID2D1SolidColorBrush, D2D1_ROUNDED_RECT)>,
}

/// 提示每幀用到的筆刷（顏色依高對比、懸停與按下在繪製時以 `SetColor` 設定）。
struct ToastBrushes {
    tint: ID2D1SolidColorBrush,
    edge: ID2D1SolidColorBrush,
    rim: ID2D1SolidColorBrush,
    text: ID2D1SolidColorBrush,
    divider: ID2D1SolidColorBrush,
    pill: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    detail: ID2D1SolidColorBrush,
}

/// 把筆刷改成 `color`（不重新建立）。
///
/// # Safety
/// `brush` 必須是有效的 Direct2D 筆刷。
unsafe fn set_brush(brush: &ID2D1SolidColorBrush, color: ColorRgba) -> &ID2D1SolidColorBrush {
    // SAFETY: 呼叫端保證筆刷有效；只改顏色。
    let c = to_d2d_color(color);
    unsafe { brush.SetColor(&raw const c) };
    brush
}

impl ToastDrawCache {
    /// 空的快取（第一幀時建立內容）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for ToastDrawCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToastDrawCache")
            .field("built", &self.inner.borrow().is_some())
            .field(
                "crop",
                &self.crop.borrow().as_ref().map(|c| c.get().is_some()),
            )
            .finish()
    }
}

/// 建立提示的幾何與文字版面（見 [`ToastDrawCache`]）。
fn build_toast_cached(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    packet: &crate::toast::ToastPacket<'_>,
) -> Result<ToastCached, RenderError> {
    use crate::toast::{ACTION_WEIGHT, DETAIL_SIZE, MESSAGE_SIZE, MESSAGE_WEIGHT};
    let l = packet.layout;
    let body = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: l.width,
            bottom: l.height,
        },
        radiusX: l.radius,
        radiusY: l.radius,
    };
    // SAFETY: `body` 為區域變數；工廠方法只讀取它。
    let shape = unsafe {
        gpu.d2d_factory
            .CreateRoundedRectangleGeometry(&raw const body)
    }
    .map_err(|e| classify_dx_error("CreateRoundedRectangleGeometry(toast)", &e))?;
    let line = |text: &str, weight: u16, r: crate::toast::ToastRect| {
        single_line_layout(
            gpu,
            resources,
            text,
            (MESSAGE_SIZE, weight),
            (r.right - r.left, r.bottom - r.top),
        )
    };
    let message = line(packet.message, MESSAGE_WEIGHT, l.message)?;
    let line_dy = {
        let mut metrics =
            [windows::Win32::Graphics::DirectWrite::DWRITE_LINE_METRICS::default(); 1];
        let mut count = 0;
        // SAFETY: 輸出緩衝區為區域陣列；單行版面只有一行（失敗或多行時不修正）。
        let ok = unsafe { message.GetLineMetrics(Some(&mut metrics), &raw mut count) }.is_ok();
        if ok && count == 1 {
            em_box_dy(
                l.message.bottom - l.message.top,
                metrics[0].height,
                metrics[0].baseline,
                MESSAGE_SIZE,
            )
        } else {
            0.0
        }
    };
    let action = match (packet.action, l.action) {
        (Some(text), Some(r)) => Some(line(text, ACTION_WEIGHT, r)?),
        _ => None,
    };
    let detail = match (packet.detail, l.detail) {
        // 以說明框的寬度換行：與量測時相同，行數一致
        (Some(text), Some(r)) => Some(wrapped_text_layout(
            gpu,
            resources,
            text,
            DETAIL_SIZE,
            400,
            r.right - r.left + 0.5,
        )?),
        _ => None,
    };
    let clear = ColorRgba::new(0.0, 0.0, 0.0, 0.0);
    // SAFETY: `ctx` 為有效 Direct2D 裝置內容（筆刷屬於同一個裝置，提示的每個繪製內容都可用）。
    let brush = || unsafe { make_brush(ctx, clear) };
    let brushes = ToastBrushes {
        tint: brush()?,
        edge: brush()?,
        rim: brush()?,
        text: brush()?,
        divider: brush()?,
        pill: brush()?,
        accent: brush()?,
        detail: brush()?,
    };
    let mut shadow = Vec::new();
    let depth = packet.material.shadow;
    for (blur, offset_y, total_alpha, steps) in [(10.0, 3.0, 0.30, 10), (2.0, 0.5, 0.16, 3)] {
        for (color, rr) in shadow_layers(
            (l.width, l.height, l.radius),
            blur,
            offset_y,
            total_alpha * depth,
            steps,
        ) {
            // SAFETY: 同上。
            shadow.push((unsafe { make_brush(ctx, color) }?, rr));
        }
    }
    Ok(ToastCached {
        shape,
        message,
        action,
        detail,
        line_dy,
        brushes,
        shadow,
    })
}

/// 表意字 em 框在基線以上所佔的比例（`OpenType` 的 ideographic em box：基線上 0.88、下 0.12）。
const EM_BOX_ASCENT: f32 = 0.88;

/// 在 `box_h` 高的框中、段落垂直置中的單行文字要再移動多少，字的 em 框才會置中（`Z3`）。
/// 行框含行距與下伸部，置中行框時中文字會偏低約 1 DIP；`line_h`／`baseline` 來自 `GetLineMetrics`。
fn em_box_dy(box_h: f32, line_h: f32, baseline: f32, size: f32) -> f32 {
    let line_top = (box_h - line_h) * 0.5;
    let em_center = line_top + baseline - size * (EM_BOX_ASCENT - 0.5);
    box_h * 0.5 - em_center
}

/// 把 1 實體像素寬的直線的 X 座標（DIP）對齊實體像素中心（`Z4`）：`m11`／`m31` 為目前轉換的
/// 水平縮放與位移（DIP → 實體像素）。回傳 `(對齊後的 X, 1 實體像素的線寬)`。
fn snap_hairline(x: f32, m11: f32, m31: f32) -> (f32, f32) {
    if m11 <= 0.0 {
        return (x, 1.0);
    }
    let device = (x * m11 + m31).floor() + 0.5;
    ((device - m31) / m11, 1.0 / m11)
}

/// 單行文字版面：在 `(寬, 高)` 內靠左、垂直置中、不換行，放不下時以省略號結尾（截斷後的寬度
/// 由 [`PaintResourceCache::measure_trimmed_width`] 量測，版面寬度與它一致，左右內距相等）。
fn single_line_layout(
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    text: &str,
    (size, weight): (f32, u16),
    (width, height): (f32, f32),
) -> Result<windows::Win32::Graphics::DirectWrite::IDWriteTextLayout, RenderError> {
    let format = cached_text_format(
        &gpu.dwrite_factory,
        &resources.fonts,
        &resources.formats,
        None,
        size,
        weight,
        0,
        true,
    )?;
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: `wide` 在呼叫期間有效；換行設定只作用於這個新建立的版面，不影響快取中的格式。
    unsafe {
        let layout = gpu
            .dwrite_factory
            .CreateTextLayout(&wide, &format, width.max(1.0), height.max(1.0))
            .map_err(|e| RenderError::DeviceInit(format!("CreateTextLayout(line): {e}")))?;
        let _ = layout
            .SetWordWrapping(windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_NO_WRAP);
        let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        resources
            .fonts
            .refine_layout(&layout, wide.len(), clamp_font_size(size), false);
        Ok(layout)
    }
}

/// 提示本體在自模糊桌布快取中的來源矩形（快取像素）。
fn toast_wallpaper_source(
    wp: &WallpaperBlurCache,
    packet: &crate::toast::ToastPacket<'_>,
) -> D2D_RECT_F {
    let scale = packet.dpi_scale.max(0.5);
    let l = packet.layout;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    wp.source_rect_for_window(
        packet.screen_origin_px.0,
        packet.screen_origin_px.1,
        (l.width * scale).round().max(1.0) as u32,
        (l.height * scale).round().max(1.0) as u32,
    )
}

/// 建立提示本體那一塊降低飽和度的桌布裁切（失敗時 `None`：改畫原本的裁切）。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內，且沒有推入的圖層或裁切。
unsafe fn toast_wallpaper_crop(
    ctx: &ID2D1DeviceContext,
    wp: &WallpaperBlurCache,
    packet: &crate::toast::ToastPacket<'_>,
) -> Option<crate::toast_crop::DesaturatedCrop> {
    let src = toast_wallpaper_source(wp, packet);
    // SAFETY: 呼叫端保證位於有效繪製區間且沒有推入圖層。
    let crop =
        unsafe { crate::toast_crop::desaturated_crop(ctx, wp, src, packet.material.saturation) };
    crop.ok()
}

/// 繪製桌面輕量提示（`FP-69`）：柔和投影、自模糊桌布上的深色半透明膠囊、白字與強調色的「復原」。
/// 原點為表面左上角；本體內縮 [`crate::toast::SHADOW_OUTSET`]（外擴邊只畫投影，命中測試一律透傳）。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_toast_into(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    packet: &crate::toast::ToastPacket<'_>,
    wallpaper: Option<&WallpaperBlurCache>,
) -> Result<(), RenderError> {
    let l = packet.layout;
    let alpha = packet.alpha.clamp(0.0, 1.0);
    // 系統字型（提示不跟隨小工具的自訂字型）
    resources.active_font_family.borrow_mut().clear();
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        ctx.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        if alpha <= 0.004 {
            return Ok(());
        }
        // 降低飽和度的桌布裁切：要切換繪製目標，必須在推入任何圖層之前建立（每則提示一次）
        let fresh_crop;
        let borrowed_crop;
        let crop = match (wallpaper, packet.high_contrast) {
            (Some(wp), None) => {
                if let Some(cache) = packet.cache {
                    if cache.crop.borrow().is_none() {
                        let built = toast_wallpaper_crop(ctx, wp, packet).map_or(
                            crate::toast_crop::CachedCrop::Unavailable,
                            crate::toast_crop::CachedCrop::Ready,
                        );
                        *cache.crop.borrow_mut() = Some(built);
                    }
                    borrowed_crop = cache.crop.borrow();
                    borrowed_crop
                        .as_ref()
                        .and_then(crate::toast_crop::CachedCrop::get)
                } else {
                    fresh_crop = toast_wallpaper_crop(ctx, wp, packet);
                    fresh_crop.as_ref()
                }
            }
            _ => None,
        };
        let mut base = Matrix3x2::identity();
        ctx.GetTransform(&raw mut base);
        let outset = crate::toast::SHADOW_OUTSET;
        // 進場：以本體中心縮放（0.97 → 1）並朝最終位置位移
        let (cx, cy) = (packet.layout.width * 0.5, packet.layout.height * 0.5);
        let scale = packet.scale.clamp(0.5, 1.0);
        let entrance = Matrix3x2::translation(-cx, -cy)
            * Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: 0.0,
                M32: 0.0,
            }
            * Matrix3x2::translation(cx + packet.offset_x, cy + packet.offset_y);
        ctx.SetTransform(&(entrance * Matrix3x2::translation(outset, outset) * base));
        let opacity_layer = D2D1_LAYER_PARAMETERS1 {
            contentBounds: D2D_RECT_F {
                left: -outset,
                top: -outset,
                right: l.width + outset,
                bottom: l.height + outset,
            },
            geometricMask: std::mem::ManuallyDrop::new(None),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity: alpha,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
        };
        ctx.PushLayer(&raw const opacity_layer, None);
        let result = draw_toast_body(ctx, gpu, resources, packet, (wallpaper, crop));
        ctx.PopLayer();
        ctx.SetTransform(&raw const base);
        result
    }
}

/// [`draw_toast_into`] 的本體（座標原點為提示本體左上角）。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_toast_body(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    packet: &crate::toast::ToastPacket<'_>,
    (wallpaper, crop): (
        Option<&WallpaperBlurCache>,
        Option<&crate::toast_crop::DesaturatedCrop>,
    ),
) -> Result<(), RenderError> {
    let l = packet.layout;
    let body = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: l.width,
            bottom: l.height,
        },
        radiusX: l.radius,
        radiusY: l.radius,
    };
    // 幾何與文字版面：有快取時第一幀建立、之後重用；沒有快取（離屏預覽）時這一幀建立
    let fresh;
    let borrowed;
    let cached: &ToastCached = if let Some(cache) = packet.cache {
        if cache.inner.borrow().is_none() {
            let built = build_toast_cached(ctx, gpu, resources, packet)?;
            *cache.inner.borrow_mut() = Some(built);
        }
        borrowed = cache.inner.borrow();
        match borrowed.as_ref() {
            Some(c) => c,
            None => return Ok(()),
        }
    } else {
        fresh = build_toast_cached(ctx, gpu, resources, packet)?;
        &fresh
    };
    let shape = &cached.shape;
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        if packet.high_contrast.is_none() {
            for (brush, rr) in &cached.shadow {
                ctx.FillRoundedRectangle(rr, brush);
            }
        }
        // 毛玻璃：自模糊桌布裁成提示的形狀，再蓋一層深色（任何桌布上白字都清楚）
        let tint = if let Some(hc) = packet.high_contrast {
            hc.window
        } else if let Some(wp) = wallpaper {
            let mask = D2D1_LAYER_PARAMETERS1 {
                contentBounds: body.rect,
                geometricMask: std::mem::ManuallyDrop::new(Some(shape.clone().into())),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
            };
            ctx.PushLayer(&raw const mask, None);
            // 降低飽和度的裁切（`FP-110`）；建立失敗時退回原本的裁切
            if let Some(crop) = crop {
                ctx.DrawBitmap(
                    &crop.bitmap,
                    Some(&raw const body.rect),
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    Some(&raw const crop.source),
                    None,
                );
            } else {
                let src = toast_wallpaper_source(wp, packet);
                ctx.DrawBitmap(
                    wp.bitmap(),
                    Some(&raw const body.rect),
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    Some(&raw const src),
                    None,
                );
            }
            ctx.PopLayer();
            let mut owned = mask;
            std::mem::ManuallyDrop::drop(&mut owned.geometricMask);
            std::mem::ManuallyDrop::drop(&mut owned.opacityBrush);
            // 鮮豔的桌布上也維持中性（不偏藍、偏紅）
            packet.material.tint_over_wallpaper
        } else {
            packet.material.tint_solid
        };
        let b = &cached.brushes;
        ctx.FillGeometry(shape, set_brush(&b.tint, tint), None);
        // 外緣暗色髮絲線（淺色桌布上的輪廓）＋內緣白色細線（深色桌布上的輪廓）
        let edge = if let Some(hc) = packet.high_contrast {
            hc.window_text
        } else {
            packet.material.edge
        };
        ctx.DrawRoundedRectangle(&raw const body, set_brush(&b.edge, edge), 1.0, None);
        if packet.high_contrast.is_none() {
            let inner = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 1.0,
                    top: 1.0,
                    right: l.width - 1.0,
                    bottom: l.height - 1.0,
                },
                radiusX: (l.radius - 1.0).max(0.0),
                radiusY: (l.radius - 1.0).max(0.0),
            };
            let rim = set_brush(&b.rim, packet.material.rim);
            ctx.DrawRoundedRectangle(&raw const inner, rim, 0.5, None);
        }
        draw_toast_texts(ctx, packet, cached);
        Ok(())
    }
}

/// 提示的文字：主文字、分隔線（單行時）、強調色的動作（懸停時襯淡色膠囊）與一次性說明。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
unsafe fn draw_toast_texts(
    ctx: &ID2D1DeviceContext,
    packet: &crate::toast::ToastPacket<'_>,
    cached: &ToastCached,
) {
    let l = packet.layout;
    // 材質的強調色（懸停、按住時膠囊與文字一起改變，對比維持 ≥ 4.5:1，見 `toast::action_colors`）；
    // 高對比用系統的連結色、不畫膠囊
    let (pill, accent) = match packet.high_contrast {
        Some(hc) => (None, hc.hot_light),
        None => crate::toast::action_colors(
            &packet.material,
            packet.action_hover,
            packet.action_pressed,
        ),
    };
    let text = packet
        .high_contrast
        .map_or(packet.material.text, |hc| hc.window_text);
    let brushes = &cached.brushes;
    let at = |r: crate::toast::ToastRect| Vector2 {
        X: r.left,
        Y: r.top + cached.line_dy,
    };
    let none = windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE;
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        // 主文字：版面寬度即量測寬度（最寬 280 DIP，超過以省略號結尾）、垂直置中
        let paint = set_brush(&brushes.text, text);
        in_pixels(ctx, || {
            ctx.DrawTextLayout(at(l.message), &cached.message, paint, none);
        });
        let mid = f32::midpoint(l.message.top, l.message.bottom);
        if let Some(x) = l.divider_x {
            // 對齊實體像素：150% 時不跨兩個像素而變糊（`Z4`）
            let mut transform = Matrix3x2::default();
            ctx.GetTransform(&raw mut transform);
            let (x, w) = snap_hairline(x, transform.M11, transform.M31);
            let line = set_brush(&brushes.divider, ColorRgba { a: 0.22, ..text });
            ctx.DrawLine(
                Vector2 { X: x, Y: mid - 8.0 },
                Vector2 { X: x, Y: mid + 8.0 },
                line,
                w,
                None,
            );
        }
        if let (Some(action), Some(label)) = (l.action, cached.action.as_ref()) {
            if let (Some((r, radius)), Some(pill_color)) = (crate::toast::action_pill(l), pill) {
                // 與本體同心的膠囊（上、下、右緣內縮 5 DIP），「復原」置中
                let pill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: r.left,
                        top: r.top,
                        right: r.right,
                        bottom: r.bottom,
                    },
                    radiusX: radius,
                    radiusY: radius,
                };
                ctx.FillRoundedRectangle(&raw const pill, set_brush(&brushes.pill, pill_color));
            }
            let paint = set_brush(&brushes.accent, accent);
            in_pixels(ctx, || ctx.DrawTextLayout(at(action), label, paint, none));
        }
        if let (Some(detail), Some(layout)) = (l.detail, cached.detail.as_ref()) {
            let color = packet
                .high_contrast
                .map_or(packet.material.detail, |hc| hc.window_text);
            // 說明是多行文字：不套單行的 em 框修正
            let origin = Vector2 {
                X: detail.left,
                Y: detail.top,
            };
            let paint = set_brush(&brushes.detail, color);
            in_pixels(ctx, || ctx.DrawTextLayout(origin, layout, paint, none));
        }
    }
}

/// 以系統字型建立在 `max_width` 內換行的文字版面（提示的說明；量測與繪製共用，行數一致）。
fn wrapped_text_layout(
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    text: &str,
    size: f32,
    weight: u16,
    max_width: f32,
) -> Result<windows::Win32::Graphics::DirectWrite::IDWriteTextLayout, RenderError> {
    let format = cached_text_format(
        &gpu.dwrite_factory,
        &resources.fonts,
        &resources.formats,
        None,
        size,
        weight,
        0,
        false,
    )?;
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: `wide` 在呼叫期間有效；換行設定只作用於這個新建立的版面，不影響快取中的格式。
    unsafe {
        let layout = gpu
            .dwrite_factory
            .CreateTextLayout(&wide, &format, max_width.max(1.0), 1000.0)
            .map_err(|e| RenderError::DeviceInit(format!("CreateTextLayout(wrapped): {e}")))?;
        let _ = layout
            .SetWordWrapping(windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_WRAP);
        resources
            .fonts
            .refine_layout(&layout, wide.len(), clamp_font_size(size), false);
        Ok(layout)
    }
}

/// 按鈕文字字級 (DIP)。
const BUTTON_LABEL_SIZE: f32 = 12.0;

/// Apple 連續曲率圓角（Squircle）三段貝茲係數（以圓角半徑為單位，自邊緣切點至圓角頂點）。
const SQUIRCLE_EXTENT: f32 = 1.528_665;
const SQUIRCLE_SEGMENTS: [[(f32, f32); 3]; 3] = [
    [(1.088_493, 0.0), (0.868_407, 0.0), (0.631_494, 0.074_911)],
    [
        (0.372_824, 0.169_060),
        (0.169_060, 0.372_824),
        (0.074_911, 0.631_494),
    ],
    [(0.0, 0.868_407), (0.0, 1.088_493), (0.0, SQUIRCLE_EXTENT)],
];

/// 建立 Apple 連續曲率圓角矩形路徑（圓角自邊緣提早 1.53 倍半徑處開始平滑過渡，消除圓弧與直線交界的曲率突變）。
unsafe fn squircle_geometry(
    factory: &ID2D1Factory1,
    rect: D2D_RECT_F,
    radius: f32,
) -> Result<ID2D1PathGeometry1, RenderError> {
    let w = (rect.right - rect.left).max(1.0);
    let h = (rect.bottom - rect.top).max(1.0);
    let r = radius.min(w.min(h) * 0.5 / SQUIRCLE_EXTENT).max(0.01);
    // 順時針四角：(圓角頂點, 進入邊行進方向, 離開邊行進方向)
    let corners = [
        (
            (rect.right, rect.top),
            (1.0_f32, 0.0_f32),
            (0.0_f32, 1.0_f32),
        ),
        ((rect.right, rect.bottom), (0.0, 1.0), (-1.0, 0.0)),
        ((rect.left, rect.bottom), (-1.0, 0.0), (0.0, -1.0)),
        ((rect.left, rect.top), (0.0, -1.0), (1.0, 0.0)),
    ];
    let point = |corner: (f32, f32), u: (f32, f32), v: (f32, f32), a: f32, b: f32| Vector2 {
        X: corner.0 - u.0 * a * r + v.0 * b * r,
        Y: corner.1 - u.1 * a * r + v.1 * b * r,
    };

    // SAFETY: 於有效 `factory` 建立路徑並成對呼叫 `Open` / `Close`。
    unsafe {
        let path = factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("squircle path", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("squircle open", &e))?;
        sink.BeginFigure(
            Vector2 {
                X: rect.left + SQUIRCLE_EXTENT * r,
                Y: rect.top,
            },
            D2D1_FIGURE_BEGIN_FILLED,
        );
        for (corner, u, v) in corners {
            sink.AddLine(point(corner, u, v, SQUIRCLE_EXTENT, 0.0));
            for seg in SQUIRCLE_SEGMENTS {
                let bezier = D2D1_BEZIER_SEGMENT {
                    point1: point(corner, u, v, seg[0].0, seg[0].1),
                    point2: point(corner, u, v, seg[1].0, seg[1].1),
                    point3: point(corner, u, v, seg[2].0, seg[2].1),
                };
                sink.AddBezier(&raw const bezier);
            }
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("squircle close", &e))?;
        Ok(path)
    }
}

/// 建立線性漸層筆刷（建立失敗時回傳 `None`，由呼叫端降級為純色）。
pub(crate) unsafe fn linear_gradient_brush(
    ctx: &ID2D1DeviceContext,
    stops: &[D2D1_GRADIENT_STOP],
    start: (f32, f32),
    end: (f32, f32),
) -> Option<ID2D1LinearGradientBrush> {
    // SAFETY: `ctx` 為有效 Direct2D 裝置內容。
    unsafe {
        let collection = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        )
        .ok()?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 {
                X: start.0,
                Y: start.1,
            },
            endPoint: Vector2 { X: end.0, Y: end.1 },
        };
        ctx.CreateLinearGradientBrush(&raw const props, None, &collection)
            .ok()
    }
}

fn mix_color(a: ColorRgba, b: ColorRgba, t: f32) -> ColorRgba {
    let k = t.clamp(0.0, 1.0);
    ColorRgba::new(
        a.r + (b.r - a.r) * k,
        a.g + (b.g - a.g) * k,
        a.b + (b.b - a.b) * k,
        a.a + (b.a - a.a) * k,
    )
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
    fn toast_hairlines_land_on_device_pixels() {
        // `Z4`：150% 時分隔線的中心落在實體像素中心、寬 1 實體像素
        for (m11, m31) in [(1.0, 0.0), (1.5, 0.0), (1.5, 10.5), (2.0, 3.0)] {
            let (x, w) = snap_hairline(120.25, m11, m31);
            let device = x * m11 + m31;
            assert!(((device - 0.5).fract()).abs() < 1e-3, "{m11}: {device}");
            assert!((w * m11 - 1.0).abs() < 1e-5);
            assert!((x - 120.25).abs() * m11 <= 1.0, "移動不超過一個像素");
        }
    }

    /// 裝置遺失後的重建順序：舊的合成目標還在時，新裝置無法接手同一個視窗；先釋放才行。
    #[test]
    fn a_new_device_can_take_over_a_window_only_after_the_old_surface_is_gone() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
        };
        let old = SharedGpuDevice::new_warp().expect("old device");
        let new = SharedGpuDevice::new_warp().expect("new device");
        // SAFETY: 以系統內建類別建立隱藏視窗（沒有 WS_VISIBLE），測試結束前銷毀。
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                windows::core::w!("STATIC"),
                windows::core::w!(""),
                WS_POPUP,
                0,
                0,
                100,
                100,
                None,
                None,
                None,
                None,
            )
        }
        .expect("hidden window");
        // 沒有桌面合成的環境（部分 CI）建立不了任何表面：沒有東西可以比較
        if let Ok(first) = WidgetSurface::attach(&old, hwnd, 100, 100) {
            assert!(WidgetSurface::attach(&new, hwnd, 100, 100).is_err());
            drop(first);
            let second = WidgetSurface::attach(&new, hwnd, 100, 100);
            assert!(second.is_ok(), "{:?}", second.err());
        }
        // SAFETY: 本測試建立的視窗。
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn single_line_toast_text_centres_its_em_box() {
        // `Z3`：行框（含下伸部）置中時字偏低；修正後 em 框的中心在框的正中
        let (box_h, line_h, baseline, size) = (34.0, 18.0, 14.0, 13.0);
        let dy = em_box_dy(box_h, line_h, baseline, size);
        let line_top = (box_h - line_h) * 0.5 + dy;
        let em_top = line_top + baseline - size * EM_BOX_ASCENT;
        assert!((em_top + size * 0.5 - box_h * 0.5).abs() < 1e-4);
    }

    #[test]
    fn the_first_stack_tip_breaks_only_between_its_sentences() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let renderer = OffscreenRenderer::new(&gpu);
        let tip = deskkit_common::ui_copy::TOAST_FIRST_STACK_TIP;
        assert!(!balance_wrap(tip), "自行分行的文字不另外平均");
        let (_, lines) = renderer.measure_balanced_wrap(
            &gpu,
            tip,
            crate::toast::DETAIL_SIZE,
            400,
            crate::toast::DETAIL_MAX_W,
        );
        assert_eq!(lines, 2, "每句一行，各自放得下");
        let layout = wrapped_text_layout(
            &gpu,
            &renderer.resources,
            tip,
            crate::toast::DETAIL_SIZE,
            400,
            crate::toast::DETAIL_MAX_W,
        )
        .expect("layout");
        let mut metrics =
            [windows::Win32::Graphics::DirectWrite::DWRITE_LINE_METRICS::default(); 4];
        let mut count = 0;
        // SAFETY: 輸出緩衝區為區域陣列。
        let _ = unsafe { layout.GetLineMetrics(Some(&mut metrics), &raw mut count) };
        let wide: Vec<u16> = tip.encode_utf16().collect();
        let mut start = 0usize;
        for m in metrics.iter().take(count as usize) {
            let first = String::from_utf16_lossy(&wide[start..(start + 1).min(wide.len())]);
            assert_ne!(first, "換", "不從「切換」中間斷行");
            start += m.length as usize;
        }
    }

    #[test]
    fn trimmed_messages_report_the_visible_width() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let renderer = OffscreenRenderer::new(&gpu);
        let long = "已從桌面移除「全球主要城市天氣預報與空氣品質即時資訊 3」";
        let full = renderer.resources.measure_text_width(&gpu, long, 13.0, 500);
        let trimmed = renderer.resources.measure_trimmed_width(
            &gpu,
            long,
            13.0,
            500,
            crate::toast::MESSAGE_MAX_W,
        );
        assert!(full > crate::toast::MESSAGE_MAX_W);
        assert!(trimmed <= crate::toast::MESSAGE_MAX_W && trimmed > 200.0);
    }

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

    #[test]
    fn shrunken_gauge_values_stay_inside_the_ring() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let renderer = OffscreenRenderer::new(&gpu);
        // 版面引擎保證圓環至少 64 DIP；扣掉標籤列後最小可用直徑為 46 DIP
        for avail in [46.0_f32, 56.0, 64.0, 90.0] {
            let stroke_w = (avail * 0.092).clamp(5.0, 12.0);
            let hole = 2.0 * ((avail - stroke_w) * 0.5 - 1.0 - stroke_w * 0.5);
            let inner_width = hole - 10.0;
            for base in [11.5, 13.0, 24.0] {
                for text in ["7%", "42%", "100%", "25:00", "—"] {
                    let font = gauge_value_font(&gpu, &renderer.resources, text, base, inner_width);
                    assert!(font >= deskkit_common::design::FONT_CAPTION_MIN_DIP);
                    let w = text_width(
                        &gpu,
                        &renderer.resources,
                        text,
                        font,
                        GAUGE_VALUE_WEIGHT,
                        true,
                    );
                    // 文字框的對角線必須落在圓環內圈，數字才不會碰到筆畫
                    let diagonal = w.hypot(font * 0.72);
                    assert!(
                        diagonal <= hole,
                        "{avail} {text} @{font}: {diagonal} > {hole}"
                    );
                }
            }
        }
    }

    #[test]
    fn card_surface_has_no_vertical_sheen_in_any_theme_or_tone() {
        use deskkit_common::{ThemeMode, WidgetToneConfig};
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);
        let empty = UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: Vec::new(),
        };
        for theme in [
            ThemeMode::Dark,
            ThemeMode::Light,
            ThemeMode::Tinted,
            ThemeMode::HighContrast,
        ] {
            for shadow in [true, false] {
                for (swatch, glass_pct) in [(0, 80), (0, 0), (0, 10), (1, 26), (3, 70), (0, 100)] {
                    let mut packet =
                        RenderPacket::from_tree(120.0, 120.0, 1.0, theme, (0, 0), &empty);
                    packet.high_contrast = Some(crate::HighContrastPalette::high_contrast_black());
                    packet.tone = WidgetToneConfig {
                        shadow,
                        glass_pct,
                        strength_pct: 100,
                        ..WidgetToneConfig::default()
                    }
                    .with_swatch(swatch);
                    let frame = renderer
                        .render_to_frame(&gpu, &packet, None)
                        .expect("WARP render succeeds");
                    let reference = frame.pixel_bgra(60, 110).expect("bottom pixel");
                    for y in 5..115 {
                        assert_eq!(
                            frame.pixel_bgra(60, y).expect("pixel"),
                            reference,
                            "{theme:?} {:?} y={y}",
                            packet.tone
                        );
                    }
                    // 邊框四周均勻：上下緣中央像素相同
                    for inset in 0..4 {
                        assert_eq!(
                            frame.pixel_bgra(60, inset),
                            frame.pixel_bgra(60, 119 - inset),
                            "{theme:?} {:?} inset={inset}",
                            packet.tone
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_glass_choice_draws_a_different_card() {
        use deskkit_common::{BorderStrength, ThemeMode, WidgetToneConfig};
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);
        let empty = UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: Vec::new(),
        };
        // 四種舊材質曾經算出相同的卡片：每個選項在最低與最高刻度都要看得出不同
        for theme in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted] {
            let mut frame = |tone: WidgetToneConfig| {
                let mut packet = RenderPacket::from_tree(120.0, 120.0, 1.0, theme, (0, 0), &empty);
                packet.outset_dip = 24.0;
                packet.tone = tone;
                renderer
                    .render_to_frame(&gpu, &packet, None)
                    .expect("render")
                    .bgra_pixels
            };
            let base = WidgetToneConfig::default();
            let glass = [0, 10, 20, 50, 80, 100]
                .map(|glass_pct| frame(WidgetToneConfig { glass_pct, ..base }));
            for (i, a) in glass.iter().enumerate() {
                assert!(!glass[i + 1..].contains(a), "{theme:?} glass {i}");
            }
            for glass_pct in [0, 100] {
                let at = WidgetToneConfig { glass_pct, ..base };
                // 全透明的卡片一律沒有外陰影（透過玻璃會看到一圈黑），開關只影響有底色的卡片
                let without = frame(WidgetToneConfig {
                    shadow: false,
                    ..at
                });
                assert_eq!(
                    frame(at) == without,
                    glass_pct == 0,
                    "{theme:?} {glass_pct}"
                );
                let borders =
                    BorderStrength::ALL.map(|border| frame(WidgetToneConfig { border, ..at }));
                assert!(borders[0] != borders[1] && borders[1] != borders[2]);
            }
        }
    }

    /// 筆刷填出來的圖與直接畫點陣圖在同一個位置、同樣的縮放，形狀以外沒有東西。
    #[test]
    fn a_bitmap_filled_into_a_shape_lands_where_the_bitmap_would() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut packet = RenderPacket::from_tree(
            160.0,
            120.0,
            1.0,
            deskkit_common::ThemeMode::Dark,
            (0, 0),
            &UiNode::text("", 12.0, false),
        );
        packet.outset_dip = 0.0;
        let bitmap = motion::target(&gpu, &packet).expect("bitmap");
        let rect = |left, top, right, bottom| D2D_RECT_F {
            left,
            top,
            right,
            bottom,
        };
        motion::draw_on(&gpu, &packet, &bitmap, &mut |ctx| {
            for at in 0..20_u8 {
                let (left, shade) = (f32::from(at) * 8.0, f32::from(at) / 20.0);
                let color = ColorRgba::new(shade, 1.0 - shade, 0.5, 1.0);
                // SAFETY: `draw_on` 在有效的繪製區間內呼叫，裝置相同。
                unsafe {
                    let brush = make_brush(ctx, color)?;
                    ctx.FillRectangle(&rect(left, 0.0, left + 8.0, 120.0), &brush);
                }
            }
            Ok(())
        })
        .expect("stripes");
        for (src, dest) in [
            (rect(0.0, 0.0, 100.0, 80.0), rect(20.0, 10.0, 120.0, 90.0)),
            (rect(13.0, 7.0, 63.0, 47.0), rect(20.0, 10.0, 120.0, 90.0)),
        ] {
            let paint = |filled: bool| {
                // SAFETY: `capture_offscreen` 在有效的繪製區間內呼叫，裝置相同。
                unsafe {
                    capture_offscreen(&gpu, 160, 120, 96.0, &mut |ctx| {
                        ctx.Clear(None);
                        if filled {
                            let shape = gpu
                                .d2d_factory
                                .CreateRectangleGeometry(&raw const dest)
                                .map_err(|e| classify_dx_error("geometry", &e))?;
                            let brush = bitmap_brush(ctx, &bitmap, src, dest, 0.8)?;
                            ctx.FillGeometry(&shape, &brush, None);
                        } else {
                            ctx.DrawBitmap(
                                &bitmap,
                                Some(&raw const dest),
                                0.8,
                                D2D1_INTERPOLATION_MODE_LINEAR,
                                Some(&raw const src),
                                None,
                            );
                        }
                        Ok(())
                    })
                }
                .expect("frame")
            };
            let (a, b) = (paint(true), paint(false));
            let pairs = a.bgra_pixels.iter().zip(&b.bgra_pixels);
            let worst = pairs.map(|(a, b)| a.abs_diff(*b)).max();
            assert!(worst <= Some(2), "{src:?} → {dest:?}：差 {worst:?}");
        }
    }

    /// 卡片直邊落在半個像素上：直接填進形狀與用圖層裁切的邊緣相同，四邊才沒有較深的線。
    #[test]
    fn a_card_side_on_half_a_pixel_fades_as_it_does_inside_a_layer() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut packet = RenderPacket::from_tree(
            40.0,
            40.0,
            1.0,
            deskkit_common::ThemeMode::Dark,
            (0, 0),
            &UiNode::text("", 12.0, false),
        );
        packet.outset_dip = 0.0;
        let bitmap = motion::target(&gpu, &packet).expect("bitmap");
        let whole = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: 40.0,
            bottom: 40.0,
        };
        motion::draw_on(&gpu, &packet, &bitmap, &mut |ctx| {
            // SAFETY: `draw_on` 在有效的繪製區間內呼叫，裝置相同。
            unsafe {
                let brush = make_brush(ctx, ColorRgba::new(1.0, 1.0, 1.0, 1.0))?;
                ctx.FillRectangle(&raw const whole, &brush);
            }
            Ok(())
        })
        .expect("white");
        let card = D2D_RECT_F {
            left: 10.5,
            top: 10.5,
            right: 50.5,
            bottom: 50.5,
        };
        let paint = |layered: bool| {
            // SAFETY: `capture_offscreen` 在有效的繪製區間內呼叫，裝置相同；遮罩在最後釋放。
            unsafe {
                capture_offscreen(&gpu, 60, 60, 96.0, &mut |ctx| {
                    ctx.Clear(None);
                    let shape: ID2D1Geometry = gpu
                        .d2d_factory
                        .CreateRectangleGeometry(&raw const card)
                        .map_err(|e| classify_dx_error("geometry", &e))?
                        .into();
                    if !layered {
                        return fill_shape_with_bitmap(ctx, &shape, card, &bitmap, whole, 1.0);
                    }
                    let mut mask = D2D1_LAYER_PARAMETERS1 {
                        contentBounds: card,
                        geometricMask: std::mem::ManuallyDrop::new(Some(shape)),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: Matrix3x2::identity(),
                        opacity: 1.0,
                        opacityBrush: std::mem::ManuallyDrop::new(None),
                        layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
                    };
                    ctx.PushLayer(&raw const mask, None);
                    ctx.DrawBitmap(
                        &bitmap,
                        Some(&raw const card),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        Some(&raw const whole),
                        None,
                    );
                    ctx.PopLayer();
                    std::mem::ManuallyDrop::drop(&mut mask.geometricMask);
                    std::mem::ManuallyDrop::drop(&mut mask.opacityBrush);
                    Ok(())
                })
            }
            .expect("frame")
            .bgra_pixels
        };
        let (direct, layered) = (paint(false), paint(true));
        let alpha = |frame: &[u8], x: usize, y: usize| frame[(y * 60 + x) * 4 + 3];
        for (x, y) in [(10, 30), (50, 30), (30, 10), (30, 50), (30, 30)] {
            let (a, b) = (alpha(&direct, x, y), alpha(&layered, x, y));
            assert!(a.abs_diff(b) <= 2, "({x}, {y})：直接填 {a}、圖層 {b}");
        }
        assert_eq!(alpha(&direct, 30, 30), 255);
    }

    #[test]
    fn previews_of_clear_glass_show_the_sharp_wallpaper() {
        use deskkit_common::{ThemeMode, WidgetToneConfig};
        let file = std::path::Path::new(r"C:\Windows\Web\Wallpaper\Windows\img0.jpg");
        if !file.is_file() {
            return;
        }
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let wallpaper =
            crate::WallpaperBlurCache::build_from_file(&gpu, file.to_path_buf(), 1920, 1080, 28.0)
                .expect("wallpaper");
        let mut renderer = OffscreenRenderer::new(&gpu);
        let empty = UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: Vec::new(),
        };
        let mut packet =
            RenderPacket::from_tree(160.0, 160.0, 1.0, ThemeMode::Dark, (900, 450), &empty);
        let mut alpha = |glass_pct, preview: bool| {
            packet.tone = WidgetToneConfig {
                glass_pct,
                ..WidgetToneConfig::default()
            };
            let frame = if preview {
                renderer.render_over_wallpaper(&gpu, &packet, Some(&wallpaper))
            } else {
                renderer.render_to_frame(&gpu, &packet, Some(&wallpaper))
            };
            frame.expect("render").pixel_bgra(80, 80).expect("px").3
        };
        assert_eq!(alpha(0, false), 0, "桌面上由系統透出桌布");
        assert_eq!(alpha(0, true), 255, "預覽自己畫出桌布");
        assert_eq!(alpha(80, true), 255);
    }

    /// 高對比黑的選取色與警戒色都很亮：今日圓點與實心按鈕上的字要用深色，不能是白色。
    #[test]
    fn high_contrast_text_on_a_solid_fill_is_not_white() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);
        let palette = crate::HighContrastPalette::high_contrast_black();
        let button = |label: &str, icon: &str| UiNode::Button {
            action_id: "a".to_string(),
            label: label.to_string(),
            icon: Some(icon.to_string()),
        };
        let today = UiNode::Text {
            content: "[today] 10".to_string(),
            size: 16.0,
            weight: 600,
            color: SemanticColor::Danger,
            tabular_nums: true,
            ellipsis: false,
        };
        for (what, node, fill) in [
            ("今日", today, palette.hot_light),
            ("文字按鈕", button("加入", ":primary"), palette.highlight),
            ("圖示按鈕", button("", "pause:primary"), palette.highlight),
        ] {
            let card = UiNode::VStack {
                gap: 0.0,
                padding: 30.0,
                children: vec![node],
            };
            let mut packet =
                RenderPacket::from_tree(120.0, 120.0, 2.0, ThemeMode::HighContrast, (0, 0), &card);
            packet.high_contrast = Some(palette);
            let frame = renderer
                .render_to_frame(&gpu, &packet, None)
                .expect("render");
            // 卡片外框也是白色：只看內距以內
            let inside: Vec<[f32; 3]> = (40..200)
                .flat_map(|y| (40..200).map(move |x| (x, y)))
                .filter_map(|(x, y)| frame.pixel_bgra(x, y))
                .map(|(b, g, r, _)| [r, g, b].map(|v| f32::from(v) / 255.0))
                .collect();
            let near =
                |c: &[f32; 3], to: [f32; 3]| c.iter().zip(to).all(|(a, b)| (a - b).abs() < 0.12);
            let count = |to: [f32; 3]| inside.iter().filter(|c| near(c, to)).count();
            assert!(count([fill.r, fill.g, fill.b]) > 100, "{what} 沒有色塊");
            assert_eq!(count([1.0; 3]), 0, "{what} 有白色的字");
        }
    }

    #[test]
    fn fully_clear_glass_leaves_the_middle_of_the_card_untouched() {
        use deskkit_common::{BorderStrength, ThemeMode, WidgetToneConfig};
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);
        let empty = UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: Vec::new(),
        };
        for (theme, middle) in [
            (ThemeMode::Dark, 0),
            (ThemeMode::Light, 0),
            (ThemeMode::Tinted, 0),
            // 高對比永遠不透明
            (ThemeMode::HighContrast, 255),
        ] {
            let mut packet = RenderPacket::from_tree(120.0, 120.0, 1.0, theme, (0, 0), &empty);
            packet.high_contrast = Some(crate::HighContrastPalette::high_contrast_black());
            packet.tone = WidgetToneConfig {
                glass_pct: 0,
                ..WidgetToneConfig::default()
            };
            let frame = renderer
                .render_to_frame(&gpu, &packet, None)
                .expect("render");
            assert_eq!(frame.pixel_bgra(60, 60).expect("px").3, middle, "{theme:?}");
            assert!(
                (0..3).any(|y| frame.pixel_bgra(60, y).expect("px").3 > 0),
                "{theme:?} rim"
            );
            if theme != ThemeMode::HighContrast {
                // 邊框「無」：連玻璃的邊也不畫
                packet.tone.border = BorderStrength::None;
                let bare = renderer
                    .render_to_frame(&gpu, &packet, None)
                    .expect("render");
                assert!((0..4).all(|y| bare.pixel_bgra(60, y).expect("px").3 == 0));
            }
        }
    }

    #[test]
    fn a_picture_left_on_the_gpu_is_identical_to_the_read_back_one() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);
        let ui = UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children: vec![
                UiNode::Text {
                    content: "Apple 元件測試".to_string(),
                    size: 13.0,
                    weight: 600,
                    color: SemanticColor::Primary,
                    tabular_nums: false,
                    ellipsis: true,
                },
                UiNode::divider(),
            ],
        };
        for scale in [1.0_f32, 1.72] {
            let mut packet =
                RenderPacket::from_tree(160.0, 160.0, scale, ThemeMode::Dark, (0, 0), &ui);
            packet.outset_dip = 24.0;
            let read = renderer
                .render_over_wallpaper(&gpu, &packet, None)
                .expect("frame");
            let kept = renderer
                .render_over_wallpaper_on_gpu(&gpu, &packet, None)
                .expect("image");
            assert_eq!(
                (kept.width_px, kept.height_px),
                (read.width_px, read.height_px)
            );
            // SAFETY: 位圖與裝置內容屬於同一個裝置；於 `BeginDraw`/`EndDraw` 區間內繪製。
            let shown = unsafe {
                capture_offscreen(&gpu, kept.width_px, kept.height_px, 96.0, &mut |ctx| {
                    ctx.DrawBitmap(
                        &kept.bitmap,
                        None,
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                    Ok(())
                })
            }
            .expect("copy");
            assert!(shown.bgra_pixels == read.bgra_pixels, "{scale}");
        }
    }

    #[test]
    fn warp_offscreen_renders_apple_primitives_and_gaussian_shadow() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);

        let ui = UiNode::VStack {
            gap: 10.0,
            padding: 16.0,
            children: vec![
                UiNode::Text {
                    content: "Apple 元件測試".to_string(),
                    size: 13.0,
                    weight: 600,
                    color: SemanticColor::Primary,
                    tabular_nums: false,
                    ellipsis: true,
                },
                UiNode::divider(),
                UiNode::HStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::RingGauge {
                            label: String::new(),
                            ratio: 0.72,
                            value_text: "25:00".to_string(),
                            color: SemanticColor::Accent,
                        }
                        .with_value_font_size(28.0)
                        .with_stroke_width(10.0),
                        UiNode::v_divider(),
                        UiNode::VStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: vec![
                                UiNode::temp_range_bar(18.0, 29.0, 14.0, 32.0, Some(25.0)),
                                UiNode::Sparkline {
                                    points: vec![0.1, 0.35, 0.55, 0.42, 0.78, 0.65],
                                    secondary: None,
                                    auto_scale: false,
                                    color: SemanticColor::Accent,
                                }
                                .with_grid_lines(3),
                                UiNode::Button {
                                    action_id: "play".to_string(),
                                    label: String::new(),
                                    icon: Some("play:primary".to_string()),
                                }
                                .with_size_hint(42.0),
                            ],
                        },
                    ],
                },
            ],
        };

        let mut packet = RenderPacket::from_tree(336.0, 336.0, 1.0, ThemeMode::Light, (0, 0), &ui);
        packet.outset_dip = 24.0;
        let frame = renderer
            .render_to_frame(&gpu, &packet, None)
            .expect("WARP render with new primitives succeeds");

        assert_eq!(frame.width_px, 384);
        assert_eq!(frame.height_px, 384);
        // 確認走了真實 CLSID_D2D1GaussianBlur 路徑並成功寫入投影快取
        assert_eq!(
            renderer.resources.shadow_bitmaps.len(),
            1,
            "Gaussian blur shadow bitmap should be cached"
        );
        // 桌面長時間看不到時釋放快取：再畫一次完全相同
        renderer.resources.release_rebuildable();
        gpu.release_unused();
        assert!(renderer.resources.shadow_bitmaps.is_empty());
        let again = renderer
            .render_to_frame(&gpu, &packet, None)
            .expect("renders again after releasing the caches");
        assert!(
            again.bgra_pixels == frame.bgra_pixels,
            "釋放快取前後的畫面必須相同"
        );
        // 確認卡片下方外擴區域有柔和投影 alpha（非 0 且非不透明）
        let below_card = frame.pixel_bgra(192, 366).expect("shadow pixel");
        assert!(
            below_card.3 > 4 && below_card.3 < 140,
            "expected soft gaussian shadow below card, got alpha={}",
            below_card.3
        );
        // 卡片半透明材質（亮色 fallback 0.90 疊合投影底色仍在半透明範圍內）
        let card_bg = frame.pixel_bgra(40, 40).expect("interior pixel");
        assert!(
            card_bg.3 >= 200 && card_bg.3 <= 248,
            "expected translucent light card surface, got alpha={}",
            card_bg.3
        );
    }

    /// 算繪指定 UI 樹（100% DPI、深色主題、無邊距）並回傳墨水重心相對於卡片中線的
    /// 垂直偏移（DIP）。墨水偵測：BGRA 三通道均 > 140 的像素（深色卡面上的白色內容）。
    fn ink_centroid_dy(
        gpu: &SharedGpuDevice,
        renderer: &mut OffscreenRenderer,
        w: f32,
        h: f32,
        ui: &UiNode,
    ) -> f64 {
        let packet = RenderPacket::from_tree(w, h, 1.0, ThemeMode::Dark, (0, 0), ui);
        let frame = renderer
            .render_to_frame(gpu, &packet, None)
            .expect("WARP render");
        let (mut sy, mut n) = (0f64, 0f64);
        for y in 0..frame.height_px {
            for x in 0..frame.width_px {
                let p = frame.pixel_bgra(x, y).expect("pixel");
                if p.0.min(p.1).min(p.2) > 140 {
                    sy += f64::from(y);
                    n += 1.0;
                }
            }
        }
        sy / n - f64::from(h) / 2.0
    }

    /// 純數字風格的墨水重心應緊貼卡片中央：結構與時鐘的純數字風格相同——
    /// 「彈性間距、置中橫列、（大字級時的光學補償空白行）、彈性間距」。
    /// 文字節點的行高下限為 14 DIP，補償空白行恆定把數字組抬高約 7 DIP
    /// （見時鐘模式的 `OPTICAL_PAD_MIN_HERO_DIP`）：小字級（hero < 55）不補償，
    /// 殘留偏移即行距偏移本身（中線下方 ≤ 2.7 DIP）；大字級補償後殘留 ≤ 3.0 DIP。
    #[test]
    fn digits_ink_centroid_stays_near_card_center() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);

        // (卡寬, 卡高, 主時間字級, 字重, 是否加補償空白行)——四種卡片尺寸 × 實際使用的字級
        let cases: [(f32, f32, f32, u16, bool); 8] = [
            (160.0, 160.0, 44.0, 400, false),
            (160.0, 160.0, 26.0, 400, false),
            (336.0, 160.0, 64.0, 300, true),
            (336.0, 160.0, 42.0, 400, false),
            (336.0, 336.0, 104.0, 300, true),
            (336.0, 336.0, 60.0, 400, true),
            (512.0, 336.0, 96.0, 400, true),
            (512.0, 336.0, 80.0, 400, true),
        ];
        for (w, h, hero, weight, has_pad) in cases {
            let pad_size = (hero * 0.10).round();
            let mut children = vec![
                UiNode::Spacer,
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::Spacer,
                        UiNode::Text {
                            content: "19:56".to_string(),
                            size: hero,
                            weight,
                            color: SemanticColor::Primary,
                            tabular_nums: true,
                            ellipsis: false,
                        },
                        UiNode::Spacer,
                    ],
                },
            ];
            if has_pad {
                children.push(UiNode::Text {
                    content: " ".to_string(),
                    size: pad_size,
                    weight: 400,
                    color: SemanticColor::Secondary,
                    tabular_nums: false,
                    ellipsis: false,
                });
            }
            children.push(UiNode::Spacer);
            let ui = UiNode::VStack {
                gap: 0.0,
                padding: 16.0,
                children,
            };
            let dy = ink_centroid_dy(&gpu, &mut renderer, w, h, &ui);
            assert!(
                dy.abs() <= 3.5,
                "{w}x{h} hero={hero} 的墨水重心距卡片中線 {dy:.2} DIP"
            );
        }
    }

    /// 12 小時制：「數字 + AM/PM」組的幾何中心在卡片中線上（外側兩個間距各自吸收一半
    /// 剩餘空間）；AM/PM 墨水面積小，墨水重心會略偏向面積較大的數字側（實測約 10 DIP），
    /// 故只斷言垂直殘留。
    #[test]
    fn digits_twelve_hour_ink_centroid_stays_near_card_center() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);
        let ui = UiNode::VStack {
            gap: 0.0,
            padding: 16.0,
            children: vec![
                UiNode::Spacer,
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::Spacer,
                        UiNode::Text {
                            content: "07:56".to_string(),
                            size: 42.0,
                            weight: 400,
                            color: SemanticColor::Primary,
                            tabular_nums: true,
                            ellipsis: false,
                        },
                        UiNode::Text {
                            content: "PM".to_string(),
                            size: 14.0,
                            weight: 500,
                            color: SemanticColor::Secondary,
                            tabular_nums: false,
                            ellipsis: false,
                        },
                        UiNode::Spacer,
                    ],
                },
                UiNode::Spacer,
            ],
        };
        let dy = ink_centroid_dy(&gpu, &mut renderer, 336.0, 160.0, &ui);
        assert!(dy.abs() <= 3.5, "12 小時制的墨水重心距卡片中線 {dy:.2} DIP");
    }

    /// 「指針」風格（極簡表面）必定有外環：`draw_analog_clock` 無條件繪製外環，
    /// 極簡表面僅省略刻度與數字。對照組為同尺寸的空直列（僅卡片、無時鐘）。
    /// 240×240 → 圓心 (120,120)、半徑 119 → 環的頂部經過 (120,1)；指針指向 3:30（右側）、
    /// 中心軸在圓心，故上方帶狀區域（x∈[116,124], y∈[0,4]）的差異只可能來自外環。
    #[test]
    fn warp_minimal_face_keeps_outer_ring() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);
        let tree = |minimal: bool| UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::AnalogClock {
                hour: 3,
                minute: 30,
                second: 0,
                show_seconds: false,
                minimal_face: minimal,
            }],
        };
        let empty = UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![],
        };
        let packet =
            RenderPacket::from_tree(240.0, 240.0, 1.0, ThemeMode::Dark, (0, 0), &tree(true));
        let frame = renderer
            .render_to_frame(&gpu, &packet, None)
            .expect("WARP render");
        let packet = RenderPacket::from_tree(240.0, 240.0, 1.0, ThemeMode::Dark, (0, 0), &empty);
        let base = renderer
            .render_to_frame(&gpu, &packet, None)
            .expect("WARP render");
        let mut diff = 0usize;
        for y in 0..4u32 {
            for x in 116..124u32 {
                let a = frame.pixel_bgra(x, y).expect("pixel");
                let b = base.pixel_bgra(x, y).expect("pixel");
                if a.0.abs_diff(b.0) > 8 || a.1.abs_diff(b.1) > 8 || a.2.abs_diff(b.2) > 8 {
                    diff += 1;
                }
            }
        }
        assert!(
            diff >= 4,
            "外環帶狀區域僅 {diff} 個像素有差異——極簡表面可能遺漏了外環"
        );
    }

    /// 「圓環」風格必定有 1–12 數字：比較完整表面與極簡表面的幀，
    /// 「12」視窗（x∈[105,135], y∈[22,38]）的差異證明數字已繪製。
    /// 「12」中心 = (120, 120 − 0.76·119 ≈ 29.6)、字型 18 DIP → 字身高約 13 DIP；
    /// 12 時刻度位於 y∈[2.5,17.7] 不在視窗內；指針指向 3:30（右側）、中心軸在圓心，皆遠離視窗。
    #[test]
    fn warp_full_face_draws_dial_numbers() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);
        let tree = |minimal: bool| UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::AnalogClock {
                hour: 3,
                minute: 30,
                second: 0,
                show_seconds: false,
                minimal_face: minimal,
            }],
        };
        let packet =
            RenderPacket::from_tree(240.0, 240.0, 1.0, ThemeMode::Dark, (0, 0), &tree(false));
        let full = renderer
            .render_to_frame(&gpu, &packet, None)
            .expect("WARP render");
        let packet =
            RenderPacket::from_tree(240.0, 240.0, 1.0, ThemeMode::Dark, (0, 0), &tree(true));
        let minimal = renderer
            .render_to_frame(&gpu, &packet, None)
            .expect("WARP render");
        let mut diff = 0usize;
        for y in 22..39u32 {
            for x in 105..136u32 {
                let a = full.pixel_bgra(x, y).expect("pixel");
                let b = minimal.pixel_bgra(x, y).expect("pixel");
                if a.0.abs_diff(b.0) > 8 || a.1.abs_diff(b.1) > 8 || a.2.abs_diff(b.2) > 8 {
                    diff += 1;
                }
            }
        }
        assert!(
            diff > 40,
            "數字視窗僅與極簡表面相差 {diff} 個像素——1–12 數字可能未繪製"
        );
    }

    #[test]
    fn monotone_curve_never_leaves_each_segment_range() {
        let pts: Vec<Vector2> = [10.0_f32, 80.0, 12.0, 12.0, 60.0, 5.0]
            .iter()
            .enumerate()
            .map(|(i, &y)| Vector2 {
                #[allow(clippy::cast_precision_loss)]
                X: i as f32 * 20.0,
                Y: y,
            })
            .collect();
        let m = monotone_tangents(&pts);
        // 峰與谷的切線為零：峰頂圓滑
        assert!(m[1].abs() < 1e-6 && m[2].abs() < 1e-6 && m[4].abs() < 1e-6);
        for (i, pair) in pts.windows(2).enumerate() {
            let third = (pair[1].X - pair[0].X) / 3.0;
            let (lo, hi) = (pair[0].Y.min(pair[1].Y), pair[0].Y.max(pair[1].Y));
            for cy in [m[i] * third + pair[0].Y, -m[i + 1] * third + pair[1].Y] {
                assert!(
                    cy >= lo - 1e-3 && cy <= hi + 1e-3,
                    "第 {i} 段控制點 {cy} 超出 {lo}..{hi}"
                );
            }
        }
    }
}
