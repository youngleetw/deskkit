//! 統一原生 GPU 渲染與排版管線（Taffy + Direct2D + DirectWrite + DirectComposition）。
//!
//! 遵循「按需重繪（On-Demand Rendering）」與「單一共享 GPU 裝置」原則。

use deskkit_common::{ThemeMode, UiNode};
use thiserror::Error;

/// 渲染引擎錯誤。
#[derive(Debug, Error)]
pub enum RenderError {
    /// GPU 裝置初始化或重設失敗
    #[error("GPU device initialization failed: {0}")]
    DeviceInit(String),
    /// 排版計算失敗
    #[error("layout computation failed: {0}")]
    Layout(String),
}

/// 單幀渲染描述（供 Phase 0 Direct2D/DirectComposition 管線串接）。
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
    /// 宣告式 UI 根節點
    pub root: UiNode,
}
