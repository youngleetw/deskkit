//! 共用領域模型、宣告式 UI 樹節點、小工具 Manifest 與主題型別。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

/// macOS 風格標準網格尺寸。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidgetSize {
    /// 2x2 小型卡片
    Small2x2,
    /// 4x2 橫向中型卡片
    Medium4x2,
    /// 4x4 大型方形卡片
    Large4x4,
    /// 6x4 寬幅卡片（選配）
    XLarge6x4,
}

impl WidgetSize {
    /// 回傳標準 DIP（Device-Independent Pixels）建議尺寸。
    #[must_use]
    pub const fn dip_dimensions(self) -> (f32, f32) {
        match self {
            Self::Small2x2 => (160.0, 160.0),
            Self::Medium4x2 => (336.0, 160.0),
            Self::Large4x4 => (336.0, 336.0),
            Self::XLarge6x4 => (512.0, 336.0),
        }
    }
}

/// 視覺主題模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// 淺色毛玻璃
    Light,
    /// 深色毛玻璃
    Dark,
    /// 單色/桌布取色低干擾模式
    Tinted,
}

/// 基礎宣告式 UI 樹節點（路線 A 宿主 Direct2D 統一渲染契約）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiNode {
    /// 垂直排列容器
    VStack {
        /// 子節點間距 (DIP)
        gap: f32,
        /// 內邊距 (DIP)
        padding: f32,
        /// 子元素
        children: Vec<UiNode>,
    },
    /// 水平排列容器
    HStack {
        /// 子節點間距 (DIP)
        gap: f32,
        /// 內邊距 (DIP)
        padding: f32,
        /// 子元素
        children: Vec<UiNode>,
    },
    /// 文字節點（支援等寬數字防止即時跳動）
    Text {
        /// 顯示文字
        content: String,
        /// 字體大小 (DIP)
        size: f32,
        /// 是否啟用等寬數字 (Tabular Numerals)
        tabular_nums: bool,
    },
    /// 圓環進度表（如 CPU / 電池 / 記憶體）
    RingGauge {
        /// 標題文字
        label: String,
        /// 數值比例 (0.0 ..= 1.0)
        ratio: f32,
        /// 中央顯示數值文字
        value_text: String,
    },
    /// 即時折線走勢圖
    Sparkline {
        /// 歷史資料點 (0.0 ..= 1.0)
        points: Vec<f32>,
    },
}

/// 小工具套件 Manifest 結構（對應 `manifest.toml`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WidgetManifest {
    /// 唯一識別碼（反網域格式，如 `com.core.system-usage`）
    pub id: String,
    /// 顯示名稱或 `@i18n:` 鍵值
    pub name: String,
    /// 語意化版本號
    pub version: String,
    /// 支援的尺寸清單
    pub sizes: Vec<WidgetSize>,
    /// 預設尺寸
    pub default_size: WidgetSize,
    /// 宣告的遙測訂閱權限
    #[serde(default)]
    pub telemetry_permissions: Vec<String>,
}
