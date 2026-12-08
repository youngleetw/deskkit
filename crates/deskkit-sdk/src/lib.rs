//! DeskKit 官方原生小工具開發 SDK（Rust）。
//!
//! 開發者實作 [`Widget`] trait，透過宣告式 [`UiNode`] 構建介面，
//! 由宿主統一以 Direct2D/DirectComposition 原生 GPU 管線高效渲染。

#![forbid(unsafe_code)]

pub use deskkit_common::{
    ColorRgba, TelemetrySnapshot, ThemeMode, UiNode, WidgetManifest, WidgetSize,
};

/// 渲染幀上下文。
#[derive(Debug, Clone, Copy)]
pub struct FrameContext {
    /// 當前小工具網格尺寸
    pub size: WidgetSize,
    /// 邏輯寬度 (DIP)
    pub width_dip: f32,
    /// 邏輯高度 (DIP)
    pub height_dip: f32,
    /// 螢幕 DPI 縮放比例
    pub dpi_scale: f32,
    /// 當前視覺主題
    pub theme: ThemeMode,
}

impl FrameContext {
    /// 依標準網格尺寸建立預設測試或渲染上下文。
    #[must_use]
    pub const fn for_size(size: WidgetSize, theme: ThemeMode, dpi_scale: f32) -> Self {
        let (width_dip, height_dip) = size.dip_dimensions();
        Self {
            size,
            width_dip,
            height_dip,
            dpi_scale,
            theme,
        }
    }
}

/// 所有 DeskKit 小工具皆須實作的標準生命週期介面。
pub trait Widget {
    /// 回傳此小工具之唯一識別碼。
    fn id(&self) -> &'static str;

    /// 初始化小工具並套用設定。
    ///
    /// # Errors
    /// 設定解析失敗或初始化異常時回傳錯誤訊息。
    fn on_init(&mut self, config_json: &str) -> Result<(), String>;

    /// 接收宿主推送的最新系統遙測快照；回傳 `true` 表示狀態有顯著變動需觸發重繪。
    fn on_telemetry(&mut self, _snapshot: &TelemetrySnapshot) -> bool {
        false
    }

    /// 根據目前狀態與渲染上下文產出宣告式 UI 樹。
    fn on_render(&self, ctx: &FrameContext) -> UiNode;

    /// 處理互動動作，回傳 `true` 表示需要觸發畫面重繪。
    fn on_action(&mut self, _action_id: &str) -> bool {
        false
    }

    /// 當進入全螢幕遊戲或鎖屏休眠時呼叫。
    fn on_suspend(&mut self) {}

    /// 當從休眠恢復時呼叫。
    fn on_resume(&mut self) {}
}
