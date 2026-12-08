//! 共用領域模型、宣告式 UI 樹節點、小工具 Manifest、遙測快照契約與主題型別。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// macOS 風格標準網格尺寸。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WidgetSize {
    /// 2x2 小型卡片
    #[serde(rename = "small_2x2", alias = "2x2")]
    Small2x2,
    /// 4x2 橫向中型卡片
    #[serde(rename = "medium_4x2", alias = "4x2")]
    Medium4x2,
    /// 4x4 大型方形卡片
    #[serde(rename = "large_4x4", alias = "4x4")]
    Large4x4,
    /// 6x4 寬幅卡片（選配）
    #[serde(rename = "xlarge_6x4", alias = "6x4")]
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

    /// 回傳該尺寸佔用的基礎網格格數 `(cols, rows)`。
    #[must_use]
    pub const fn grid_span(self) -> (u32, u32) {
        match self {
            Self::Small2x2 => (2, 2),
            Self::Medium4x2 => (4, 2),
            Self::Large4x4 => (4, 4),
            Self::XLarge6x4 => (6, 4),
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

/// RGBA 色彩值（每個通道 `0.0..=1.0`）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ColorRgba {
    /// 紅通道
    pub r: f32,
    /// 綠通道
    pub g: f32,
    /// 藍通道
    pub b: f32,
    /// 透明度通道
    pub a: f32,
}

impl ColorRgba {
    /// 建立 RGBA 色彩。
    #[must_use]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }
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
        /// 數值比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央顯示數值文字
        value_text: String,
    },
    /// 即時折線走勢圖
    Sparkline {
        /// 歷史資料點 (`0.0..=1.0`)
        points: Vec<f32>,
    },
}

impl UiNode {
    /// 序列化為緊湊 JSON 字串（供 `wit/widget.wit` 跨邊界傳遞）。
    ///
    /// # Errors
    /// 序列化失敗時回傳 `serde_json::Error`。
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// 由 JSON 字串還原宣告式 UI 樹。
    ///
    /// # Errors
    /// 反序列化失敗時回傳 `serde_json::Error`。
    pub fn from_json(input: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(input)
    }
}

/// 標準系統遙測快照（跨宿主與 SDK 共用契約）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    /// UNIX 時間戳 (ms)
    pub timestamp_ms: u64,
    /// CPU 總使用率 (`% Processor Utility`)
    pub cpu_utility_pct: f32,
    /// CPU 頻率 (MHz)
    pub cpu_frequency_mhz: u32,
    /// CPU 邏輯核心數
    pub cpu_logical_cores: u16,
    /// 記憶體已使用位元組
    pub mem_used_bytes: u64,
    /// 記憶體總容量位元組
    pub mem_total_bytes: u64,
    /// 記憶體使用百分比 (`0.0..=100.0`)
    pub mem_used_pct: f32,
    /// 活躍網卡名稱
    pub net_interface_name: String,
    /// 網路是否已連線
    pub net_connected: bool,
    /// 下載速率 (Bytes/s)
    pub net_rx_bytes_per_sec: u64,
    /// 上傳速率 (Bytes/s)
    pub net_tx_bytes_per_sec: u64,
    /// 本機電池電量百分比（桌機無電池時為 `None`）
    pub battery_pct: Option<u8>,
    /// 是否接上外部電源
    pub ac_powered: bool,
}

/// `manifest.toml` 解析與驗證錯誤。
#[derive(Debug, Error)]
pub enum ManifestError {
    /// TOML 語法錯誤
    #[error("failed to parse manifest.toml: {0}")]
    Parse(#[from] toml::de::Error),
    /// 欄位內容不合規範
    #[error("invalid manifest field: {0}")]
    Validation(String),
}

/// `manifest.toml` `[widget]` 區段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestWidgetSection {
    /// 唯一識別碼（反網域格式，如 `com.deskkit.system-usage`）
    pub id: String,
    /// 顯示名稱或 `@i18n:` 鍵值
    pub name: String,
    /// 語意化版本號
    pub version: String,
    /// 最低支援宿主版本
    pub min_host_version: String,
    /// 支援的尺寸清單
    pub sizes: Vec<WidgetSize>,
    /// 預設尺寸
    pub default_size: WidgetSize,
}

/// `manifest.toml` `[permissions]` 區段。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestPermissionsSection {
    /// 宣告的遙測訂閱權限
    #[serde(default)]
    pub telemetry: Vec<String>,
    /// 允許連網之網域白名單（預設為空）
    #[serde(default)]
    pub network_http: Vec<String>,
    /// 本機檔案系統權限（預設 `"none"`）
    #[serde(default = "default_fs_none")]
    pub filesystem: String,
}

fn default_fs_none() -> String {
    "none".to_string()
}

/// `manifest.toml` `[refresh]` 區段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestRefreshSection {
    /// 更新模式（`telemetry_push` 或 `interval`）
    pub mode: String,
    /// 偏好的更新間隔 (ms)
    pub preferred_interval_ms: u32,
}

/// 完整小工具套件 Manifest 結構（對應 `manifest.toml`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetManifest {
    /// 基本資訊
    pub widget: ManifestWidgetSection,
    /// 權限宣告
    #[serde(default)]
    pub permissions: ManifestPermissionsSection,
    /// 更新策略
    pub refresh: ManifestRefreshSection,
}

impl WidgetManifest {
    /// 從 `manifest.toml` 字串解析並執行基本安全驗證。
    ///
    /// # Errors
    /// TOML 格式無效或缺少合法欄位時回傳 [`ManifestError`]。
    pub fn from_toml_str(input: &str) -> Result<Self, ManifestError> {
        let manifest: Self = toml::from_str(input)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// 檢查 Manifest 欄位合法性。
    ///
    /// # Errors
    /// 若 `id` 格式錯誤、尺寸清單為空或預設尺寸未包含於支援清單內時回傳錯誤。
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.widget.id.trim().is_empty() || !self.widget.id.contains('.') {
            return Err(ManifestError::Validation(
                "widget.id must be reverse-domain format (e.g. com.deskkit.clock)".to_string(),
            ));
        }
        if self.widget.sizes.is_empty() {
            return Err(ManifestError::Validation(
                "widget.sizes must contain at least one supported size".to_string(),
            ));
        }
        if !self.widget.sizes.contains(&self.widget.default_size) {
            return Err(ManifestError::Validation(
                "widget.default_size must be included in widget.sizes".to_string(),
            ));
        }
        if self.refresh.preferred_interval_ms < 250 {
            return Err(ManifestError::Validation(
                "refresh.preferred_interval_ms must be >= 250ms".to_string(),
            ));
        }
        Ok(())
    }

    /// 檢查此小工具是否宣告了指定的遙測權限。
    #[must_use]
    pub fn has_telemetry_permission(&self, channel: &str) -> bool {
        self.permissions.telemetry.iter().any(|p| p == channel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_manifest() {
        let raw = r#"
[widget]
id = "com.deskkit.system-usage"
name = "系統使用量"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "medium_4x2"

[permissions]
telemetry = ["cpu.utility", "memory.summary"]
network_http = []
filesystem = "none"

[refresh]
mode = "telemetry_push"
preferred_interval_ms = 1000
"#;
        let m = WidgetManifest::from_toml_str(raw).expect("valid manifest");
        assert!(m.has_telemetry_permission("cpu.utility"));
        assert!(!m.has_telemetry_permission("network.throughput"));
    }

    #[test]
    fn rejects_too_fast_refresh_interval() {
        let raw = r#"
[widget]
id = "com.deskkit.bad"
name = "Bad"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[refresh]
mode = "interval"
preferred_interval_ms = 10
"#;
        assert!(WidgetManifest::from_toml_str(raw).is_err());
    }
}
