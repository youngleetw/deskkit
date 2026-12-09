//! 統一原生 GPU 渲染與排版管線（Taffy + DirectWrite 真實量測 + Direct2D + `IDCompositionDevice3`/`IDCompositionSurface` + 自模糊桌布快取 + WARP 離屏驗證）。
//!
//! 遵循「按需重繪（On-Demand Rendering）」、「單一共享 GPU 裝置」與「單次全域 `Commit()` 零 `VSync` 阻塞」原則。

pub mod animator;
pub mod device;
pub mod icons;
pub mod layout;
pub mod manager_center;
pub mod painter;
pub mod theme;
pub mod wallpaper;

use deskkit_common::{FlatUiNode, ThemeMode, UiNode};
use thiserror::Error;

pub use animator::WidgetAnimator;
pub use device::SharedGpuDevice;
pub use layout::{
    ApproxTextMeasurer, DrawPrimitive, FrameDiffCache, LayoutEngine, PrimitiveKind, TextMeasurer,
    compute_layout, compute_layout_flat,
};
pub use manager_center::{
    ManagerActionTrigger, ManagerCenterInput, ManagerCenterResult, ManagerHostCallbacks,
    ManagerWidgetEntry, ManagerWidgetUpdate, render_manager_preview_png, show_manager_center,
};
pub use painter::{OffscreenRenderer, PaintResourceCache, WidgetSurface};
pub use theme::ThemePalette;
pub use wallpaper::WallpaperBlurCache;

/// 渲染引擎錯誤（明確區分 `DeviceLost` 以便觸發 GPU 重建自癒）。
#[derive(Debug, Error)]
pub enum RenderError {
    /// GPU 裝置遺失或驅動重設（`D2DERR_RECREATE_TARGET` / `DXGI_ERROR_DEVICE_REMOVED`），需重建 `SharedGpuDevice` 與 Surface
    #[error("GPU device lost or reset, recreation required: {0}")]
    DeviceLost(String),
    /// GPU 裝置初始化或繪製失敗
    #[error("GPU device operation failed: {0}")]
    DeviceInit(String),
    /// 排版計算失敗
    #[error("layout computation failed: {0}")]
    Layout(String),
}

/// 單幀渲染描述（供 Direct2D / `IDCompositionSurface` / WARP 離屏管線繪製）。
#[derive(Debug, Clone)]
pub struct RenderPacket {
    /// 目標寬度 (DIP)
    pub width_dip: f32,
    /// 目標高度 (DIP)
    pub height_dip: f32,
    /// 視窗 DPI 縮放比
    pub dpi_scale: f32,
    /// 目前主題
    pub theme: ThemeMode,
    /// 視窗於螢幕上的實體像素偏移 `(screen_x_px, screen_y_px)`（供自模糊桌布精準裁切背景）
    pub screen_origin_px: (i32, i32),
    /// 扁平化宣告式 UI 節點清單（WIT 0.2 格式）
    pub nodes: Vec<FlatUiNode>,
    /// 卡片整體透明度（供進場淡入微動畫使用，預設 `1.0`）
    pub opacity: f32,
    /// 目前滑鼠懸停的按鈕 `action_id`（供按鈕微光懸停回饋使用）
    pub hovered_action: Option<String>,
}

impl RenderPacket {
    /// 由樹狀 [`UiNode`] 建立標準渲染封包。
    #[must_use]
    pub fn from_tree(
        width_dip: f32,
        height_dip: f32,
        dpi_scale: f32,
        theme: ThemeMode,
        screen_origin_px: (i32, i32),
        root: &UiNode,
    ) -> Self {
        Self {
            width_dip,
            height_dip,
            dpi_scale,
            theme,
            screen_origin_px,
            nodes: root.to_flat_nodes(),
            opacity: 1.0,
            hovered_action: None,
        }
    }
}
