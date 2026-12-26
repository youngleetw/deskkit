//! 共用領域模型、單一網格 DIP 常數、零配置 `RingBuffer`、WIT 0.2 扁平 UI 樹、強型別 Manifest 與分段遙測契約。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crate::category::MAX_CATEGORY_NAME_CHARS;

use semver::Version;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// 寬鬆讀取設定檔的一個欄位（`deserialize_with`）：型別不對或名稱看不懂時為 `None`，不讓整份檔案失敗。
///
/// # Errors
/// 資料本身不是合法的格式（例如 JSON 語法錯誤）時回傳錯誤。
pub fn lenient<'de, D, T>(from: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Field<T> {
        Known(T),
        Unknown(serde::de::IgnoredAny),
    }
    Ok(match Field::deserialize(from)? {
        Field::Known(value) => Some(value),
        Field::Unknown(_) => None,
    })
}

/// 小工具獨立套件探索、安裝、升級、移除與每小工具獨立設定檔儲存（僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod package;

/// 宿主動作（`deskkit-action://`）權限註冊表與授權檢查。
pub mod host_actions;

/// 安裝同意視窗的權限白話說明（純文字，供管理中心與 `wgt install` 共用）。
pub mod consent;

/// 預編譯 `.cwasm` 的信任紀錄（僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod trust;

/// 給使用者看的繁體中文錯誤訊息（套件錯誤的白話與可行動說明；僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod user_messages;

/// 跨行程排他鎖檔（信任紀錄與套件安裝的讀改寫；僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod fs_lock;

/// 每個小工具獨立設定檔：耐當機寫入、備份還原與使用者輸入標記（僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod widget_config;

/// 小工具的樣子（模式與款式）：小工具庫列出的每一張卡片（僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod widget_look;

/// 社群倉庫的上架資料：樣式、預覽圖檔名與預覽設定（僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod store_listing;

/// 耐當機的原子檔案寫入（暫存檔 → `sync_all` → 原子取代，可保留 `.bak`；僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod atomic_file;

/// 強化的 zip 讀寫（`.dkwidget` 單檔套件與更新安裝包；僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod archive;

/// 社群小工具預覽圖的 PNG 解碼（純 Rust，只收固定的格式與大小；僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod preview_png;

/// 社群小工具清單：驗簽、解析、防重放與撤銷比對（僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod store_index;

/// 宿主對外連線的位址檢查（只允許公開位址的 https；僅於原生宿主目標編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod net_guard;

/// 行事曆訂閱網址（ICS）清單的拆解、檢查與顯示名稱。
#[cfg(not(target_arch = "wasm32"))]
pub mod ics_sources;

/// 「帳號」清單的服務目錄（官方小工具可以連結哪些服務）。
#[cfg(not(target_arch = "wasm32"))]
pub mod account_services;

/// 使用者剛輸入的秘密（API 金鑰）。
#[cfg(not(target_arch = "wasm32"))]
mod secret_text;
#[cfg(not(target_arch = "wasm32"))]
pub use secret_text::SecretText;

/// 小工具 ID 格式規則（擋 Win32 尾點別名與保留裝置名）。
pub mod widget_id;

/// 同一小工具的多個實例：實例鍵格式與驗證（`FP-30`）。
pub mod instance;

/// 小工具「家族 → 款式 → 實例」核心資料契約：靜態家族／款式註冊表、舊設定無痛遷移與實例視圖模型。
pub mod family;

/// 小工具卡片色調自訂模型（色盤預設、HSL 色相、著色強度與卡片不透明度）。
pub mod tone;

/// 小工具類別標籤與使用者自訂類別模型（內建類別、Manifest 標籤、自訂類別與單一卡片覆寫）。
pub mod category;

/// 全程式共用的介面用詞常數與外觀主題顯示名稱。
pub mod ui_copy;

/// Windows 系統偏好（強調色、減少動態、文字大小）的快取與純邏輯（`FP-23`）。
pub mod system_prefs;

/// 相簿的照片資料夾規則。
pub mod photo_folder;

/// 啟動器小工具的項目格式、目標驗證與分類（小工具與宿主共用；檔案系統檢查僅於原生宿主編譯）。
pub mod launcher;

/// 清單設定（`presentation = "list"`）的存檔格式與輸入檢查。
pub mod config_list;

/// 世界時鐘的城市表
pub mod cities;

/// 日出日落與月相的本機推算。
pub mod sky;

/// 由宿主提供的設定選項（`options_from`）：目前連線的裝置。
pub mod host_options;

/// AI 服務的對照表。
pub mod ai_providers;

/// 按鈕的「圖示磚」外觀編碼（`Button.icon` 以 `tile:` 開頭時宿主畫成 App 圖示磚）。
pub mod poster_tile;
pub mod tile_icon;

/// Quiet Glass 共享設計系統常數、同心圓角幾何公式與硬體裝置名稱清洗工具。
pub mod design;

/// 「立即更新」的結果與說法（小工具與宿主共用）。
pub mod refresh;

/// 卡片尺寸在存檔中的寫法：新增的尺寸不讓舊版本讀不了整份檔案。
pub mod size_wire;

/// 「更新速度」設定。
pub mod update_rate;

/// 播放位置的時間軸（宿主與小工具共用）。
pub mod media_timeline;

/// 使用者打的時間文字（`25`、`3:30`、`7:30 起床`；輸入框與小工具共用）。
pub mod time_text;

/// 帳號待辦的線路文字編碼
pub mod todo_wire;
/// 無線裝置電量的細項（左右耳、充電盒、過時的讀數）。
pub mod wireless_details;

/// 官方小工具自己的資料：解除安裝時刪除什麼、確認文字怎麼說。
#[cfg(not(target_arch = "wasm32"))]
pub mod widget_data;

/// 小工具通知（`FP-34`）：內容清理、頻率上限、宿主保存的排程與 `notifications.json` 格式。
pub mod notify_policy;

/// 小工具自訂字型與開源字型免安裝管理（`FP-29b`：魔數與 `name` 表驗證、去重匯入與官方導引；僅於原生宿主編譯）。
#[cfg(not(target_arch = "wasm32"))]
pub mod font;

/// Manifest 的版本欄位使用的 `semver` crate（重新匯出，讓下游不必另外相依）。
pub use instance::{InstanceKey, MAX_INSTANCES_PER_WIDGET, package_of, slots_in_use};
pub use semver;

pub use category::{
    BuiltinCategory, CATEGORY_OTHER, CategoryDescriptor, CategoryError, CustomCategory,
    MAX_CUSTOM_CATEGORIES, add_custom_category, all_category_descriptors, default_category_for,
    effective_category_id, find_builtin_category, remove_custom_category, rename_custom_category,
    resolve_category_descriptor, sanitize_categories,
};
#[cfg(not(target_arch = "wasm32"))]
pub use font::{
    BUILTIN_ALTERNATE_FONTS, DirectFontDownload, FontError, FontNames, ImportedFontEntry,
    MAX_FONT_FILE_BYTES, OpenSourceFontRecommendation, RECOMMENDED_OPEN_SOURCE_FONTS,
    font_display_name, fonts_dir, import_font_file, list_imported_fonts, parse_font_names,
    purge_staged_removed_fonts, remove_imported_font, restore_removed_font, sanitize_font_family,
    stage_remove_imported_font, verify_and_import_font_bytes,
};
pub use tone::{
    BorderStrength, DEFAULT_GLASS_PCT, DEFAULT_TINT_SATURATION_PCT, FROSTED_GLASS_PCT,
    TINT_SWATCHES, TintSwatch, WidgetToneConfig, glass_from_opacity, hsl_to_rgba,
};
#[cfg(not(target_arch = "wasm32"))]
pub use widget_config::{
    is_config_field_visible, is_sensitive_config_key, sweep_plaintext_secrets,
};

pub use consent::{
    ConsentSummary, PermissionCategory, PermissionItem, build_consent_summary,
    format_consent_summary_text, format_permission_consent_text,
};
pub use design::{
    CARD_GAP_COMPACT_DIP, CARD_GAP_DIP, CARD_GAP_TIGHT_DIP, CARD_INNER_MIN_RADIUS_DIP,
    CARD_PADDING_COMPACT_DIP, CARD_PADDING_DIP, CARD_PADDING_RELAXED_DIP, CARD_PADDING_SLIM_DIP,
    DARK_TEXT_SECONDARY_MIN_ALPHA, DARK_TEXT_TERTIARY_MIN_ALPHA, FONT_BODY_MIN_DIP,
    FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP, SPACING_UNIT_DIP, clean_hardware_name,
    concentric_radius, snap_to_4px,
};
pub use host_actions::{HOST_ACTION_SCHEME, HostActionDenied, HostActionPermission};
pub use wireless_details::{BatteryEvidence, BatteryPart, BatteryPartKind, WirelessBatteryDetails};

/// 宿主（`DeskKit` 主程式）版本，與工作區 `[workspace.package] version` 一致；
/// 用於比對 Manifest 的 `min_host_version`。
pub const HOST_VERSION: &str = env!("CARGO_PKG_VERSION");

/// `wit/widget.wit`（唯一真相來源）的原始內容；宿主支援的 WIT 介面版本由其 `package` 宣告解析而來。
const WIDGET_WIT_SOURCE: &str = include_str!("../../../wit/widget.wit");

/// 尚未加入 `widget.wit_version` 欄位前的套件一律視為針對此 WIT 版本建置（該欄位引入時唯一存在過的版本）。
pub const LEGACY_WIT_VERSION: Version = Version::new(0, 2, 0);

/// 宿主的語意化版本。
#[must_use]
pub fn host_version() -> Version {
    Version::parse(HOST_VERSION).unwrap_or_else(|_| Version::new(0, 0, 0))
}

/// 宿主實作的 WIT 介面版本（解析 `wit/widget.wit` 的 `package deskkit:widget@X.Y.Z;`）。
#[must_use]
pub fn host_wit_version() -> Version {
    parse_wit_package_version(WIDGET_WIT_SOURCE).unwrap_or(LEGACY_WIT_VERSION)
}

fn parse_wit_package_version(source: &str) -> Option<Version> {
    source.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("package ")?;
        let (_, version) = rest.trim_end_matches(';').trim().split_once('@')?;
        Version::parse(version.trim()).ok()
    })
}

/// 小工具宣告的 WIT 介面版本是否能由宿主的 WIT 版本載入。
///
/// 規則（SemVer）：主版號必須相同；`0.x` 期間次版號也必須相同（`0.x` 的次版號變更視為破壞性變更）；
/// 小工具要求的版本不得高於宿主。
#[must_use]
pub(crate) fn is_wit_version_compatible(widget_wit: &Version, host_wit: &Version) -> bool {
    widget_wit.major == host_wit.major
        && (host_wit.major > 0 || widget_wit.minor == host_wit.minor)
        && widget_wit <= host_wit
}

/// 套件與宿主版本不相容的原因。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CompatibilityError {
    /// 套件需要較新的宿主
    #[error(
        "widget '{id}' requires DeskKit {required} or newer, but this host is {host}; update DeskKit first"
    )]
    HostTooOld {
        /// 套件 ID
        id: String,
        /// 套件要求的最低宿主版本
        required: Version,
        /// 目前宿主版本
        host: Version,
    },
    /// 套件建置所用的 WIT 介面版本與宿主不相容
    #[error(
        "widget '{id}' was built against WIT interface {widget_wit}, which this host (WIT {host_wit}) cannot load; rebuild the widget with a matching DeskKit SDK"
    )]
    WitIncompatible {
        /// 套件 ID
        id: String,
        /// 套件宣告的 WIT 版本
        widget_wit: Version,
        /// 宿主的 WIT 版本
        host_wit: Version,
    },
}

/// macOS 風格單一基礎網格單元尺寸（DIP，唯一真相來源）。
///
/// 對應標準尺寸：
/// - `1x2` = `72 x 160 DIP`、`2x1` = `160 x 72 DIP`
/// - `2x2` = `2 * 72 + 1 * 16 = 160 DIP`
/// - `4x2` = `4 * 72 + 3 * 16 = 336 x 160 DIP`
/// - `2x4` = `160 x 336 DIP`、`4x4` = `336 x 336 DIP`
/// - `6x4` = `6 * 72 + 5 * 16 = 512 x 336 DIP`
pub const GRID_CELL_DIP: f32 = 72.0;

/// 相鄰網格單元間距（DIP，唯一真相來源）。
pub const GRID_GAP_DIP: f32 = 16.0;

/// 螢幕工作區安全外邊距（DIP，唯一真相來源）。
pub const GRID_MARGIN_DIP: f32 = 20.0;

/// 小工具卡片圓角半徑（DIP，對齊 macOS Sonoma / iOS 18 溫潤圓角，與 `WM_NCHITTEST` 透傳幾何共用）。
pub const CARD_CORNER_RADIUS_DIP: f32 = 24.0;
/// 卡片四周保留的透明外擴邊（DIP）：供投影與拿起放大使用。視窗與繪圖表面比卡片大此邊距，
/// 但網格對位、命中測試與桌布裁切一律以卡片本體矩形為準。
pub const CARD_SHADOW_OUTSET_DIP: f32 = 40.0;

/// 系統合法遙測頻道註冊表（所有 `manifest.toml` `[permissions].telemetry` 必須屬於此表）。
const KNOWN_TELEMETRY_CHANNELS: &[&str] = &[
    "cpu.utility",
    "memory.summary",
    "network.throughput",
    "network.interfaces",
    "network.wifi",
    "network.latency",
    "power.battery",
    "power.wireless_devices",
    "gpu.engine",
    "disk.io",
    "disk.space",
    "audio.volume",
    "media.now_playing",
    "system.uptime",
    "cpu.cores",
    "process.top",
    "gpu.detail",
    "memory.detail",
    "sensors.thermal",
];

/// 檢查指定的遙測頻道名稱是否存在於合法頻道註冊表中。
#[must_use]
pub fn is_known_telemetry_channel(channel: &str) -> bool {
    KNOWN_TELEMETRY_CHANNELS.contains(&channel)
}

/// 固定容量零配置環形緩衝區（供宿主與各小工具共用，避免重複手寫與每次配置）。
#[derive(Debug, Clone)]
pub struct RingBuffer<T, const N: usize> {
    data: [T; N],
    head: usize,
    len: usize,
}

impl<T: Copy + Default, const N: usize> Default for RingBuffer<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy + Default, const N: usize> RingBuffer<T, N> {
    /// 建立空環形緩衝區。
    #[must_use]
    pub fn new() -> Self {
        Self {
            data: [T::default(); N],
            head: 0,
            len: 0,
        }
    }

    /// 寫入新樣本，滿載時覆蓋最舊樣本。
    pub fn push(&mut self, value: T) {
        if N == 0 {
            return;
        }
        self.data[self.head] = value;
        self.head = (self.head + 1) % N;
        if self.len < N {
            self.len += 1;
        }
    }

    /// 目前已儲存樣本數。
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// 是否為空。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 零配置依時間順序（最舊到最新）疊代所有樣本。
    #[must_use]
    pub fn iter(&self) -> RingBufferIter<'_, T, N> {
        let start = if self.len == N { self.head } else { 0 };
        RingBufferIter {
            buf: self,
            start,
            index: 0,
        }
    }

    /// 依時間順序複製輸出為 `Vec<T>`。
    #[must_use]
    pub fn to_ordered_vec(&self) -> Vec<T> {
        self.iter().collect()
    }
}

/// [`RingBuffer`] 的零配置順序疊代器。
pub struct RingBufferIter<'a, T, const N: usize> {
    buf: &'a RingBuffer<T, N>,
    start: usize,
    index: usize,
}

impl<'a, T: Copy + Default, const N: usize> IntoIterator for &'a RingBuffer<T, N> {
    type Item = T;
    type IntoIter = RingBufferIter<'a, T, N>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<T: Copy, const N: usize> Iterator for RingBufferIter<'_, T, N> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.buf.len || N == 0 {
            return None;
        }
        let pos = (self.start + self.index) % N;
        self.index += 1;
        Some(self.buf.data[pos])
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.buf.len.saturating_sub(self.index);
        (rem, Some(rem))
    }
}

impl<T: Copy, const N: usize> ExactSizeIterator for RingBufferIter<'_, T, N> {}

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
    /// 1x2 直條卡片（72 × 160 DIP）
    #[serde(rename = "narrow_1x2", alias = "1x2")]
    Narrow1x2,
    /// 2x1 橫條卡片（160 × 72 DIP）
    #[serde(rename = "short_2x1", alias = "2x1")]
    Short2x1,
    /// 2x4 直向高型卡片（160 × 336 DIP）
    #[serde(rename = "tall_2x4", alias = "2x4")]
    Tall2x4,
}

impl WidgetSize {
    /// 全部尺寸，由小到大（選單、圖片選擇與稽核共用的順序）。
    pub const ALL: [Self; 7] = [
        Self::Narrow1x2,
        Self::Short2x1,
        Self::Small2x2,
        Self::Medium4x2,
        Self::Tall2x4,
        Self::Large4x4,
        Self::XLarge6x4,
    ];

    /// 給使用者看的名稱（「中型 4×2」）；全介面只有這一種寫法。
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Narrow1x2 => "直條 1×2",
            Self::Short2x1 => "橫條 2×1",
            Self::Small2x2 => "小型 2×2",
            Self::Medium4x2 => "中型 4×2",
            Self::Tall2x4 => "高型 2×4",
            Self::Large4x4 => "大型 4×4",
            Self::XLarge6x4 => "寬型 6×4",
        }
    }

    /// 尺寸的短寫（「4×2」，欄 × 列）。
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Narrow1x2 => "1×2",
            Self::Short2x1 => "2×1",
            Self::Small2x2 => "2×2",
            Self::Medium4x2 => "4×2",
            Self::Tall2x4 => "2×4",
            Self::Large4x4 => "4×4",
            Self::XLarge6x4 => "6×4",
        }
    }

    /// 只有一格寬或一格高的尺寸（`1x2`、`2x1`）：內距、間距與內容量另有規定。
    #[must_use]
    pub const fn is_slim(self) -> bool {
        matches!(self, Self::Narrow1x2 | Self::Short2x1)
    }

    /// 這個尺寸的標準卡片內距：`1x2`、`2x1` 為 [`CARD_PADDING_SLIM_DIP`]，其餘為 [`CARD_PADDING_DIP`]。
    #[must_use]
    pub const fn card_padding(self) -> f32 {
        if self.is_slim() {
            CARD_PADDING_SLIM_DIP
        } else {
            CARD_PADDING_DIP
        }
    }

    /// 扣掉標準內距後內容可用的 `(寬, 高)`（DIP）。
    #[must_use]
    pub const fn content_dimensions(self) -> (f32, f32) {
        let (w, h) = self.dip_dimensions();
        let pad = self.card_padding();
        (w - 2.0 * pad, h - 2.0 * pad)
    }

    /// 支援的尺寸中形狀最接近 `self` 的一個：寬與高各差幾倍的總和最小；一樣近時取較小的。
    #[must_use]
    pub fn nearest_in(self, sizes: &[Self]) -> Option<Self> {
        let (w, h) = self.dip_dimensions();
        let distance = |size: Self| {
            let (sw, sh) = size.dip_dimensions();
            (sw / w).ln().abs() + (sh / h).ln().abs()
        };
        Self::ALL
            .into_iter()
            .filter(|size| sizes.contains(size))
            .fold(None, |best: Option<Self>, size| match best {
                Some(b) if distance(b) <= distance(size) + 1e-4 => Some(b),
                _ => Some(size),
            })
    }

    /// 舊版 DeskKit（只認得 `2x2`、`4x2`、`4x4`、`6x4`）讀得懂的尺寸；見 [`size_wire`]。
    #[must_use]
    pub(crate) const fn known_to_old_versions(self) -> Self {
        match self {
            Self::Narrow1x2 | Self::Short2x1 | Self::Tall2x4 => Self::Small2x2,
            known => known,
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
            Self::Narrow1x2 => (1, 2),
            Self::Short2x1 => (2, 1),
            Self::Tall2x4 => (2, 4),
        }
    }

    /// 依唯一網格 DIP 常數計算標準尺寸 `(width_dip, height_dip)`。
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub const fn dip_dimensions(self) -> (f32, f32) {
        let (cols, rows) = self.grid_span();
        let w = (cols as f32) * GRID_CELL_DIP + ((cols - 1) as f32) * GRID_GAP_DIP;
        let h = (rows as f32) * GRID_CELL_DIP + ((rows - 1) as f32) * GRID_GAP_DIP;
        (w, h)
    }
}

/// 走勢圖裡「還沒有資料」的點：值是 0，但帶負號，畫成很淡的一段，不算讀數。
///
/// 即時走勢用它補滿前面還沒發生的時間，點數從頭到尾固定，新的讀數才能由右邊平移進來。
pub const NO_SAMPLE: f32 = -0.0;

/// 視覺主題模式（對應 `wit/widget.wit` `theme-mode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// 淺色毛玻璃
    Light,
    /// 深色毛玻璃
    Dark,
    /// 單色/桌布取色低干擾模式
    Tinted,
    /// Windows 高對比無障礙模式
    HighContrast,
}

/// 依外觀偏好與系統狀態決定實際使用的主題（純函式；宿主與管理中心共用）。
///
/// 系統高對比優先於一切設定；其次為「自動（跟隨系統）」（依 Windows 應用程式模式選深色或淺色）；
/// 否則使用 `preferred`。
#[must_use]
pub const fn resolve_effective_theme(
    follows_system: bool,
    preferred: ThemeMode,
    system_light: bool,
    system_high_contrast: bool,
) -> ThemeMode {
    if system_high_contrast {
        ThemeMode::HighContrast
    } else if follows_system {
        if system_light {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        }
    } else {
        preferred
    }
}

/// 語意色彩（對應 `wit/widget.wit` `semantic-color`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticColor {
    /// 主前景色
    #[default]
    Primary,
    /// 次要說明文字色
    Secondary,
    /// 強調色（Apple Blue / System Accent）
    Accent,
    /// 正常 / 良好（綠色）
    Success,
    /// 警戒（琥珀黃 / 橘色）
    Warning,
    /// 高負載 / 錯誤（紅色）
    Danger,
    /// 第三層次要文字色（Apple tertiaryLabel，用於次要輔助標註）
    Tertiary,
    /// 紫色（Apple System Purple）
    Purple,
    /// 珊瑚／陶土色（分類用色，沒有狀態含意）
    Coral,
    /// 藍綠色（分類用色，沒有狀態含意）
    Teal,
    /// 其餘分類用色（沒有狀態含意）
    Hue(Hue),
    /// 水藍色（降雨機率與濕度；隨主題調整深淺，當文字也有足夠對比）
    Water,
}

/// 分類用的具名色相：同一張卡片上並列許多來源時各用一種（例：AI 服務）。
///
/// 以顏色命名而不是以品牌命名，新增來源時從這裡挑選即可。實際色值由主題決定；
/// 刻意不含橘、紅與琥珀黃，不會與警戒色混淆。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hue {
    /// 天空藍
    Sky,
    /// 青色
    Cyan,
    /// 靛藍
    Indigo,
    /// 藍紫
    Violet,
    /// 桃紅
    Pink,
    /// 葉綠
    Leaf,
    /// 萊姆綠
    Lime,
    /// 古銅（低彩度）
    Bronze,
    /// 石墨（接近文字色的中性色）
    Graphite,
}

impl Hue {
    /// 全部色相（順序與宣告相同）。
    pub const ALL: [Self; 9] = [
        Self::Sky,
        Self::Cyan,
        Self::Indigo,
        Self::Violet,
        Self::Pink,
        Self::Leaf,
        Self::Lime,
        Self::Bronze,
        Self::Graphite,
    ];
}

/// 容器交錯軸對齊模式（對應 `wit/widget.wit` `align-mode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlignMode {
    /// 靠起點對齊
    Start,
    /// 置中對齊
    Center,
    /// 靠終點對齊
    End,
    /// 延展填滿
    #[default]
    Stretch,
}

/// 容器主軸分佈模式（對應 `wit/widget.wit` `justify-mode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JustifyMode {
    /// 靠起點
    #[default]
    Start,
    /// 置中
    Center,
    /// 靠終點
    End,
    /// 兩端對齊
    SpaceBetween,
}

/// 節點排版樣式屬性（對應 `wit/widget.wit` `style-props`）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StyleProps {
    /// 子元素間距 (DIP)
    pub gap: f32,
    /// 內邊距 (DIP)
    pub padding: f32,
    /// 彈性伸展係數
    pub flex_grow: f32,
    /// 交錯軸對齊
    pub align: AlignMode,
    /// 主軸分佈
    pub justify: JustifyMode,
    /// 固定寬度 (DIP)：位於橫列時不伸展也不收縮，欄寬不隨內容長短改變
    #[serde(default)]
    pub width_dip: Option<f32>,
    /// 最小寬度 (DIP)；`None` 時採節點種類的內建下限
    #[serde(default)]
    pub min_width_dip: Option<f32>,
    /// 最大寬度 (DIP)；小於最小寬度時以最小寬度為準
    #[serde(default)]
    pub max_width_dip: Option<f32>,
    /// 位於橫列且 `flex_grow` 大於 0 時，寬度只依 `flex_grow` 比例分配、不看內容長度
    /// （同時指定 `width_dip` 時以 `width_dip` 為準）
    #[serde(default)]
    pub flex_basis_zero: bool,
}

/// 節點寬度、間距與內距的上限 (DIP)：遠大於最寬的卡片，只用來擋下會讓排版溢位的極端值。
pub const MAX_STYLE_WIDTH_DIP: f32 = 4096.0;

/// `flex_grow` 的上限：官方小工具用到 1000（把留白全部推給 `Spacer`），只擋下極端值。
pub const MAX_STYLE_FLEX_GROW: f32 = 1_000_000.0;

impl StyleProps {
    /// 清理全部數值欄位：`gap`、`padding`、`flex_grow` 的非有限值與負值歸零並夾到上限，
    /// 寬度屬性同 [`Self::with_sanitized_widths`]。合法的樣式原樣回傳。
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        let clean = |v: f32, max: f32| {
            if v.is_finite() {
                v.clamp(0.0, max)
            } else {
                0.0
            }
        };
        self.gap = clean(self.gap, MAX_STYLE_WIDTH_DIP);
        self.padding = clean(self.padding, MAX_STYLE_WIDTH_DIP);
        self.flex_grow = clean(self.flex_grow, MAX_STYLE_FLEX_GROW);
        self.with_sanitized_widths()
    }

    /// 清理寬度屬性：非有限值或負值視為未指定、過大值夾到 [`MAX_STYLE_WIDTH_DIP`]；
    /// 最大值小於最小值時以最小值為準，固定寬度再夾入兩者之間。其他欄位不變。
    #[must_use]
    pub fn with_sanitized_widths(mut self) -> Self {
        let clean = |w: Option<f32>| {
            w.filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| v.min(MAX_STYLE_WIDTH_DIP))
        };
        self.min_width_dip = clean(self.min_width_dip);
        let floor = self.min_width_dip.unwrap_or(0.0);
        self.max_width_dip = clean(self.max_width_dip).map(|max| max.max(floor));
        let ceiling = self.max_width_dip.unwrap_or(MAX_STYLE_WIDTH_DIP);
        self.width_dip = clean(self.width_dip).map(|w| w.max(floor).min(ceiling));
        self
    }
}

impl Default for StyleProps {
    fn default() -> Self {
        Self {
            gap: 0.0,
            padding: 0.0,
            flex_grow: 0.0,
            align: AlignMode::Stretch,
            justify: JustifyMode::Start,
            width_dip: None,
            min_width_dip: None,
            max_width_dip: None,
            flex_basis_zero: false,
        }
    }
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

    /// 轉為封裝的 `0xRRGGBBAA` 32 位元整數（對應 WIT `accent-rgba`）。
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn to_packed_rgba(self) -> u32 {
        let r = (self.r.clamp(0.0, 1.0) * 255.0).round() as u32;
        let g = (self.g.clamp(0.0, 1.0) * 255.0).round() as u32;
        let b = (self.b.clamp(0.0, 1.0) * 255.0).round() as u32;
        let a = (self.a.clamp(0.0, 1.0) * 255.0).round() as u32;
        (r << 24) | (g << 16) | (b << 8) | a
    }

    /// 由 `0xRRGGBBAA` 32 位元整數還原。
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn from_packed_rgba(packed: u32) -> Self {
        Self {
            r: ((packed >> 24) & 0xFF) as f32 / 255.0,
            g: ((packed >> 16) & 0xFF) as f32 / 255.0,
            b: ((packed >> 8) & 0xFF) as f32 / 255.0,
            a: (packed & 0xFF) as f32 / 255.0,
        }
    }
}

/// 扁平化 UI 節點類型（1:1 對應 `wit/widget.wit` `node-kind`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FlatNodeKind {
    /// 垂直堆疊容器
    VStack,
    /// 水平排列容器
    HStack,
    /// 多欄網格容器（參數為欄數）
    Grid {
        /// 網格欄數
        columns: u8,
    },
    /// 彈性留白間隔
    Spacer,
    /// 文字節點
    Text {
        /// 顯示文字
        content: String,
        /// 字體大小 (DIP)
        size: f32,
        /// 字重（例如 400=Regular, 600=SemiBold, 700=Bold）
        weight: u16,
        /// 語意色
        color: SemanticColor,
        /// 是否啟用等寬數字 (`tnum`)
        tabular_nums: bool,
        /// 超寬時是否省略號截斷
        ellipsis: bool,
    },
    /// 完整圓環進度表
    RingGauge {
        /// 標題文字
        label: String,
        /// 比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央數值文字
        value_text: String,
        /// 語意色
        color: SemanticColor,
        /// 選配中央主數字字級 (DIP)；`None` 依圓環直徑自動計算（約 22% 直徑）
        #[serde(default)]
        value_font_size: Option<f32>,
        /// 選配圓環線寬 (DIP)；`None` 依直徑自動計算
        #[serde(default)]
        stroke_width: Option<f32>,
    },
    /// 開口弧形儀表
    ArcGauge {
        /// 標題文字
        label: String,
        /// 比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央數值文字
        value_text: String,
        /// 語意色
        color: SemanticColor,
        /// 選配中央主數字字級 (DIP)；`None` 依直徑自動計算
        #[serde(default)]
        value_font_size: Option<f32>,
        /// 選配弧線寬度 (DIP)；`None` 依直徑自動計算
        #[serde(default)]
        stroke_width: Option<f32>,
    },
    /// 類比時鐘表面（圓形表盤與時／分／秒指針）
    AnalogClock {
        /// 目前小時（0..=23，本地時區）
        hour: u8,
        /// 目前分鐘（0..=59，本地時區）
        minute: u8,
        /// 目前秒數（0..=59，本地時區；`show_seconds` 為 false 時僅供分針平滑移動）
        second: u8,
        /// 是否顯示秒針（false 時分針隨秒數平滑移動）
        #[serde(default = "default_show_seconds")]
        show_seconds: bool,
        /// 極簡表面：省略刻度與數字，僅保留外環、指針與中心軸
        #[serde(default)]
        minimal_face: bool,
    },
    /// 橫條進度條
    ProgressBar {
        /// 標題文字
        label: String,
        /// 比例 (`0.0..=1.0`)
        ratio: f32,
        /// 右側數值文字
        value_text: String,
        /// 語意色
        color: SemanticColor,
    },
    /// 區間條（Apple Weather 溫度區間條與通用範圍膠囊）。
    ///
    /// `end` 為 0 且起訖同色時是單色的細比例條：由左填到 `start`，底軌是同色系的淡色。
    RangeBar {
        /// 區間起點比例 (`0.0..=1.0`)
        start: f32,
        /// 區間終點比例 (`0.0..=1.0`)
        end: f32,
        /// 選配目前數值圓點位置 (`0.0..=1.0`)
        #[serde(default)]
        marker: Option<f32>,
        /// 漸層起點語意色
        start_color: SemanticColor,
        /// 漸層終點語意色
        end_color: SemanticColor,
    },
    /// 髮絲分隔線（水平或垂直）
    Divider {
        /// `false` = 水平分隔線（於 `VStack`），`true` = 垂直分隔線（於 `HStack`）
        #[serde(default)]
        vertical: bool,
    },
    /// 即時折線走勢圖（支援雙線、參考格線與 Y 軸自動縮放）
    Sparkline {
        /// 主折線序列
        primary: Vec<f32>,
        /// 選配次折線序列（如網路上傳）
        secondary: Option<Vec<f32>>,
        /// 是否依序列峰值自動縮放 Y 軸
        auto_scale: bool,
        /// 語意色
        color: SemanticColor,
        /// 水平參考格線條數（0 = 無；2 = 底線與頂線；3 = 底線、中線、頂線）
        #[serde(default)]
        grid_lines: u8,
    },
    /// 可點擊互動按鈕
    Button {
        /// 動作識別碼（點擊時回傳給小工具 `on_action`）
        action_id: String,
        /// 按鈕顯示文字
        label: String,
        /// 選配圖示名稱
        icon: Option<String>,
        /// 選配按鈕高度提示 (DIP，限制 24..=52)
        #[serde(default)]
        size_hint: Option<f32>,
    },
    /// 影像 / 封面節點
    Image {
        /// 資源識別碼
        asset_id: String,
        /// 圓角半徑 (DIP)
        corner_radius: f32,
    },
    /// 拖曳調整滑桿（Apple 風格軌道＋填充＋圓形旋鈕；拖曳取樣以 `pos:{rx}:{ry}` 經 `on_action` 回傳）
    Slider {
        /// 動作識別碼（拖曳或點擊時回傳給小工具 `on_action`）
        action_id: String,
        /// 目前值比例 (`0.0..=1.0`)
        ratio: f32,
        /// 填充段語意色（例如靜音狀態改傳 warning 以顯示狀態差異）
        color: SemanticColor,
    },
}

/// 扁平化宣告式 UI 節點（1:1 對應 `wit/widget.wit` v0.2 `ui-node`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlatUiNode {
    /// 節點 ID（於單一幀內唯一，根節點通常為 `0`）
    pub id: u32,
    /// 父節點 ID（根節點為 `None`）
    pub parent: Option<u32>,
    /// 節點類型與屬性
    pub kind: FlatNodeKind,
    /// 排版樣式
    pub style: StyleProps,
    /// 螢幕閱讀器（Windows UI Automation）朗讀標籤
    pub accessible_label: Option<String>,
}

/// 樹狀宣告式 UI 節點（Rust 開發者友善構建語法，可零損轉為 WIT 0.2 [`FlatUiNode`] 陣列）。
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
    /// 多欄網格容器
    Grid {
        /// 欄數
        columns: u8,
        /// 間距 (DIP)
        gap: f32,
        /// 內邊距 (DIP)
        padding: f32,
        /// 子元素
        children: Vec<UiNode>,
    },
    /// 彈性間隔
    Spacer,
    /// 文字節點（支援等寬數字與語意色）
    Text {
        /// 顯示文字
        content: String,
        /// 字體大小 (DIP)
        size: f32,
        /// 字重（預設 600）
        #[serde(default = "default_font_weight")]
        weight: u16,
        /// 語意色
        #[serde(default)]
        color: SemanticColor,
        /// 是否啟用等寬數字 (`tnum`)
        tabular_nums: bool,
        /// 超寬時是否省略號截斷
        #[serde(default)]
        ellipsis: bool,
    },
    /// 圓環進度表（如 CPU / 電池 / 記憶體）
    RingGauge {
        /// 標題文字
        label: String,
        /// 數值比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央顯示數值文字
        value_text: String,
        /// 語意色
        #[serde(default = "default_accent_color")]
        color: SemanticColor,
    },
    /// 開口弧形儀表
    ArcGauge {
        /// 標題文字
        label: String,
        /// 數值比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央顯示數值文字
        value_text: String,
        /// 語意色
        #[serde(default = "default_accent_color")]
        color: SemanticColor,
    },
    /// 類比時鐘表面（圓形表盤與時／分／秒指針；時間為本地時區分量）
    AnalogClock {
        /// 目前小時（0..=23，本地時區）
        hour: u8,
        /// 目前分鐘（0..=59，本地時區）
        minute: u8,
        /// 目前秒數（0..=59，本地時區）
        second: u8,
        /// 是否顯示秒針（false 時分針隨秒數平滑移動）
        #[serde(default = "default_show_seconds")]
        show_seconds: bool,
        /// 極簡表面：省略刻度與數字，僅保留外環、指針與中心軸
        #[serde(default)]
        minimal_face: bool,
    },
    /// 橫條進度條
    ProgressBar {
        /// 標題文字
        label: String,
        /// 數值比例 (`0.0..=1.0`)
        ratio: f32,
        /// 右側顯示數值文字
        value_text: String,
        /// 語意色
        #[serde(default = "default_accent_color")]
        color: SemanticColor,
    },
    /// 即時折線走勢圖（支援雙線與 Y 軸自動縮放）
    Sparkline {
        /// 主折線資料點
        points: Vec<f32>,
        /// 選配次折線資料點
        #[serde(default)]
        secondary: Option<Vec<f32>>,
        /// 是否自動依峰值縮放 Y 軸
        #[serde(default)]
        auto_scale: bool,
        /// 語意色
        #[serde(default = "default_accent_color")]
        color: SemanticColor,
    },
    /// 可點擊互動按鈕
    Button {
        /// 動作識別碼
        action_id: String,
        /// 按鈕文字
        label: String,
        /// 選配圖示名稱
        #[serde(default)]
        icon: Option<String>,
    },
    /// 圖片節點
    Image {
        /// 圖片資源 ID
        asset_id: String,
        /// 圓角半徑 (DIP)
        corner_radius: f32,
    },
    /// 區間條（如 Apple 天氣預報溫度條）
    RangeBar {
        /// 區間起點比例 (`0.0..=1.0`)
        start: f32,
        /// 區間終點比例 (`0.0..=1.0`)
        end: f32,
        /// 選配目前數值圓點 (`0.0..=1.0`)
        #[serde(default)]
        marker: Option<f32>,
        /// 起點語意色
        #[serde(default = "default_accent_color")]
        start_color: SemanticColor,
        /// 終點語意色
        #[serde(default = "default_warning_color")]
        end_color: SemanticColor,
    },
    /// 髮絲分隔線
    Divider {
        /// `false` = 水平分隔線，`true` = 垂直分隔線
        #[serde(default)]
        vertical: bool,
    },
    /// 具自訂字級或線寬之圓環進度表（由 [`UiNode::with_value_font_size`] / [`UiNode::with_stroke_width`] 建立）
    RingGaugeStyled {
        /// 標題文字
        label: String,
        /// 數值比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央數值文字
        value_text: String,
        /// 語意色
        #[serde(default = "default_accent_color")]
        color: SemanticColor,
        /// 中央主數字字級 (DIP)
        #[serde(default)]
        value_font_size: Option<f32>,
        /// 圓環線寬 (DIP)
        #[serde(default)]
        stroke_width: Option<f32>,
    },
    /// 具自訂字級或線寬之開口弧形儀表
    ArcGaugeStyled {
        /// 標題文字
        label: String,
        /// 數值比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央數值文字
        value_text: String,
        /// 語意色
        #[serde(default = "default_accent_color")]
        color: SemanticColor,
        /// 中央主數字字級 (DIP)
        #[serde(default)]
        value_font_size: Option<f32>,
        /// 弧線寬度 (DIP)
        #[serde(default)]
        stroke_width: Option<f32>,
    },
    /// 具參考格線設定之走勢圖（由 [`UiNode::with_grid_lines`] 建立）
    SparklineStyled {
        /// 主折線資料點
        points: Vec<f32>,
        /// 選配次折線資料點
        #[serde(default)]
        secondary: Option<Vec<f32>>,
        /// 是否自動依峰值縮放 Y 軸
        #[serde(default)]
        auto_scale: bool,
        /// 語意色
        #[serde(default = "default_accent_color")]
        color: SemanticColor,
        /// 水平參考格線條數（0 = 無；2 = 底與頂；3 = 底、中、頂）
        #[serde(default)]
        grid_lines: u8,
    },
    /// 具自訂高度提示之按鈕（由 [`UiNode::with_size_hint`] 建立）
    ButtonStyled {
        /// 動作識別碼
        action_id: String,
        /// 按鈕文字
        label: String,
        /// 選配圖示名稱
        #[serde(default)]
        icon: Option<String>,
        /// 高度提示 (DIP，限制 24..=52)
        #[serde(default)]
        size_hint: Option<f32>,
    },
    /// 拖曳調整滑桿（Apple 風格：軌道＋填充＋圓形旋鈕，可直接拖曳調整數值）
    Slider {
        /// 動作識別碼
        action_id: String,
        /// 無障礙朗讀標籤（例如「音量」）
        label: String,
        /// 數值比例 (`0.0..=1.0`)
        ratio: f32,
        /// 填充段語意色（例如靜音狀態改傳 warning 以顯示狀態差異）
        #[serde(default = "default_accent_color")]
        color: SemanticColor,
    },
    /// 帶寬度屬性的節點（由 [`UiNode::with_width`]、[`UiNode::with_width_range`] 或
    /// [`UiNode::with_flex_share`] 建立）；扁平化後不會多出一層節點
    Sized {
        /// 被包住的節點
        node: Box<UiNode>,
        /// 寬度屬性
        width: NodeWidth,
    },
}

/// 樹狀節點的寬度屬性（未指定的欄位沿用節點種類的預設排版）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeWidth {
    /// 固定寬度 (DIP)，對應 [`StyleProps::width_dip`]
    pub fixed_dip: Option<f32>,
    /// 最小寬度 (DIP)，對應 [`StyleProps::min_width_dip`]
    pub min_dip: Option<f32>,
    /// 最大寬度 (DIP)，對應 [`StyleProps::max_width_dip`]
    pub max_dip: Option<f32>,
    /// 橫列中只依此比例分配寬度，對應 `flex_grow` 加上 [`StyleProps::flex_basis_zero`]
    pub flex_share: Option<f32>,
}

const fn default_warning_color() -> SemanticColor {
    SemanticColor::Warning
}

const fn default_font_weight() -> u16 {
    600
}

const fn default_accent_color() -> SemanticColor {
    SemanticColor::Accent
}

const fn default_show_seconds() -> bool {
    true
}

impl UiNode {
    /// 建立標準文字節點的便捷建構子。
    #[must_use]
    pub fn text(content: impl Into<String>, size: f32, tabular_nums: bool) -> Self {
        Self::Text {
            content: content.into(),
            size,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums,
            ellipsis: true,
        }
    }

    /// 建立輔助說明文字節點（Quiet Glass：Caption/Helper 層級 → `--text-tertiary` 38%）。
    #[must_use]
    pub fn caption(content: impl Into<String>, size: f32, tabular_nums: bool) -> Self {
        Self::Text {
            content: content.into(),
            size,
            weight: 500,
            color: SemanticColor::Tertiary,
            tabular_nums,
            ellipsis: true,
        }
    }

    /// 建立第三層輔助標註文字節點（Quiet Glass `Tertiary` 語意色，字級為輔助標註下限、字重 `400`、超寬省略）。
    #[must_use]
    pub fn tertiary_caption(content: impl Into<String>) -> Self {
        Self::Text {
            content: content.into(),
            size: FONT_CAPTION_MIN_DIP,
            weight: 400,
            color: SemanticColor::Tertiary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 建立數據單位文字節點（Quiet Glass `Tertiary` 語意色、字重 `400`、不省略截斷）。
    #[must_use]
    pub fn metric_unit(content: impl Into<String>, size: f32) -> Self {
        Self::Text {
            content: content.into(),
            size,
            weight: 400,
            color: SemanticColor::Tertiary,
            tabular_nums: false,
            ellipsis: false,
        }
    }

    /// 建立水平髮絲分隔線（用於 `VStack` 分段）。
    #[must_use]
    pub const fn divider() -> Self {
        Self::Divider { vertical: false }
    }

    /// 建立垂直髮絲分隔線（用於 `HStack` 分欄）。
    #[must_use]
    pub const fn v_divider() -> Self {
        Self::Divider { vertical: true }
    }

    /// 建立類比時鐘表面節點（預設顯示秒針與完整表盤）。
    #[must_use]
    pub const fn analog_clock(hour: u8, minute: u8, second: u8) -> Self {
        Self::AnalogClock {
            hour,
            minute,
            second,
            show_seconds: true,
            minimal_face: false,
        }
    }

    /// 建立 Apple 天氣風格的溫度區間條：依一週最低／最高溫計算膠囊起訖與選配目前氣溫圓點。
    #[must_use]
    pub fn temp_range_bar(
        day_low_c: f32,
        day_high_c: f32,
        week_low_c: f32,
        week_high_c: f32,
        current_c: Option<f32>,
    ) -> Self {
        let span = (week_high_c - week_low_c).max(1.0);
        let norm = |t: f32| ((t - week_low_c) / span).clamp(0.0, 1.0);
        let start = norm(day_low_c.min(day_high_c));
        let end = norm(day_low_c.max(day_high_c));
        let marker = current_c.map(norm);
        // 依全週溫域 (`week_low_c..week_high_c`) 決定軌道漸層兩端色，讓相鄰各日共用同一條
        // 連續的 Apple Weather 溫標色帶，不會因差一度跨門檻而跳色。
        let start_color = if week_low_c < 14.0 {
            SemanticColor::Accent
        } else if week_low_c < 22.0 {
            SemanticColor::Success
        } else {
            SemanticColor::Warning
        };
        let end_color = if week_high_c >= 30.0 {
            SemanticColor::Danger
        } else if week_high_c >= 20.0 {
            SemanticColor::Warning
        } else {
            SemanticColor::Success
        };
        Self::RangeBar {
            start,
            end,
            marker,
            start_color,
            end_color,
        }
    }

    /// 鎖定寬度 (DIP)：位於 `HStack` 時不伸展也不收縮，內容再長再短欄寬都不變。
    ///
    /// 對 `Spacer`、`Divider` 與最外層節點無效。
    #[must_use]
    pub fn with_width(self, width_dip: f32) -> Self {
        self.map_width(|w| w.fixed_dip = Some(width_dip))
    }

    /// 限制寬度範圍 (DIP)；`None` 表示該側不限制。對 `Spacer`、`Divider` 與最外層節點無效。
    #[must_use]
    pub fn with_width_range(self, min_dip: Option<f32>, max_dip: Option<f32>) -> Self {
        self.map_width(|w| {
            w.min_dip = min_dip;
            w.max_dip = max_dip;
        })
    }

    /// 位於 `HStack` 時只依 `share` 的比例分配寬度，不看內容長度（`share` 須大於 0）。
    ///
    /// 對 `Spacer`、`Divider` 與最外層節點無效。
    #[must_use]
    pub fn with_flex_share(self, share: f32) -> Self {
        self.map_width(|w| w.flex_share = Some(share))
    }

    /// 整塊可以點：滑鼠移上去時變淡色，點擊時送出 `action_id`；排版不變。
    ///
    /// 直欄與橫列直接加上點擊範圍，其他節點先包一層直欄。裡面原有的按鈕會被蓋住，不能一起用。
    #[must_use]
    pub fn clickable(self, action_id: impl Into<String>) -> Self {
        let cover = Self::Button {
            action_id: action_id.into(),
            label: String::new(),
            icon: Some(":cover".to_string()),
        };
        match self {
            Self::Sized { node, width } => {
                Self::map_sized(*node, width, |node| node.with_cover(cover))
            }
            // 會隨空間放大的圖形：外面那一層也要跟著放大，圖形才維持原來的大小
            node @ (Self::RingGauge { .. } | Self::ArcGauge { .. } | Self::Sparkline { .. }) => {
                node.with_cover(cover).with_flex_share(1.0)
            }
            node => node.with_cover(cover),
        }
    }

    fn with_cover(mut self, cover: Self) -> Self {
        match &mut self {
            Self::VStack { children, .. } | Self::HStack { children, .. } => children.push(cover),
            _ => {
                return Self::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![self, cover],
                };
            }
        }
        self
    }

    /// 修改寬度屬性；已經包過一層時直接改那一層。
    fn map_width(self, edit: impl FnOnce(&mut NodeWidth)) -> Self {
        let (node, mut width) = match self {
            Self::Sized { node, width } => (node, width),
            other => (Box::new(other), NodeWidth::default()),
        };
        edit(&mut width);
        Self::Sized { node, width }
    }

    /// 讓其他 `with_*` 建構子作用在被 [`UiNode::Sized`] 包住的節點上。
    fn map_sized(node: Self, width: NodeWidth, edit: impl FnOnce(Self) -> Self) -> Self {
        Self::Sized {
            node: Box::new(edit(node)),
            width,
        }
    }

    /// 指定圓環或弧形儀表中央主數字的字級 (DIP)。
    #[must_use]
    pub fn with_value_font_size(self, size: f32) -> Self {
        match self {
            Self::Sized { node, width } => {
                Self::map_sized(*node, width, |n| n.with_value_font_size(size))
            }
            Self::RingGauge {
                label,
                ratio,
                value_text,
                color,
            } => Self::RingGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size: Some(size),
                stroke_width: None,
            },
            Self::RingGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                stroke_width,
                ..
            } => Self::RingGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size: Some(size),
                stroke_width,
            },
            Self::ArcGauge {
                label,
                ratio,
                value_text,
                color,
            } => Self::ArcGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size: Some(size),
                stroke_width: None,
            },
            Self::ArcGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                stroke_width,
                ..
            } => Self::ArcGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size: Some(size),
                stroke_width,
            },
            other => other,
        }
    }

    /// 指定圓環或弧形儀表的線寬 (DIP)。
    #[must_use]
    pub fn with_stroke_width(self, width: f32) -> Self {
        match self {
            Self::Sized { node, width: size } => {
                Self::map_sized(*node, size, |n| n.with_stroke_width(width))
            }
            Self::RingGauge {
                label,
                ratio,
                value_text,
                color,
            } => Self::RingGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size: None,
                stroke_width: Some(width),
            },
            Self::RingGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size,
                ..
            } => Self::RingGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size,
                stroke_width: Some(width),
            },
            Self::ArcGauge {
                label,
                ratio,
                value_text,
                color,
            } => Self::ArcGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size: None,
                stroke_width: Some(width),
            },
            Self::ArcGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size,
                ..
            } => Self::ArcGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size,
                stroke_width: Some(width),
            },
            other => other,
        }
    }

    /// 為走勢圖加上水平參考格線（`2` = 底與頂，`3` = 底、中、頂）。
    #[must_use]
    pub fn with_grid_lines(self, grid_lines: u8) -> Self {
        match self {
            Self::Sized { node, width } => {
                Self::map_sized(*node, width, |n| n.with_grid_lines(grid_lines))
            }
            Self::Sparkline {
                points,
                secondary,
                auto_scale,
                color,
            }
            | Self::SparklineStyled {
                points,
                secondary,
                auto_scale,
                color,
                ..
            } => Self::SparklineStyled {
                points,
                secondary,
                auto_scale,
                color,
                grid_lines,
            },
            other => other,
        }
    }

    /// 指定按鈕高度提示 (DIP，限制 24..=52)。
    #[must_use]
    pub fn with_size_hint(self, height_dip: f32) -> Self {
        match self {
            Self::Sized { node, width } => {
                Self::map_sized(*node, width, |n| n.with_size_hint(height_dip))
            }
            Self::Button {
                action_id,
                label,
                icon,
            }
            | Self::ButtonStyled {
                action_id,
                label,
                icon,
                ..
            } => Self::ButtonStyled {
                action_id,
                label,
                icon,
                size_hint: Some(height_dip),
            },
            other => other,
        }
    }

    /// 將樹狀 [`UiNode`] 扁平化為 WIT 0.3 相容之 [`FlatUiNode`] 陣列。
    #[must_use]
    pub fn to_flat_nodes(&self) -> Vec<FlatUiNode> {
        let mut out = Vec::new();
        self.flatten_into(None, &mut out);
        out
    }

    #[allow(clippy::too_many_lines)]
    fn flatten_into(&self, parent: Option<u32>, out: &mut Vec<FlatUiNode>) {
        let id = u32::try_from(out.len()).unwrap_or(u32::MAX);
        match self {
            Self::Sized { node, width } => {
                let index = out.len();
                node.flatten_into(parent, out);
                // 被包住的節點就是剛推入的第一個，子節點排在它後面
                if let Some(flat) = out.get_mut(index) {
                    let style = &mut flat.style;
                    style.width_dip = width.fixed_dip;
                    style.min_width_dip = width.min_dip;
                    style.max_width_dip = width.max_dip;
                    if let Some(share) = width.flex_share {
                        style.flex_grow = share;
                        style.flex_basis_zero = true;
                    }
                }
            }
            Self::VStack {
                gap,
                padding,
                children,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::VStack,
                    style: StyleProps {
                        gap: *gap,
                        padding: *padding,
                        flex_grow: if parent.is_none() { 0.0 } else { 1.0 },
                        align: AlignMode::Stretch,
                        justify: JustifyMode::Start,
                        ..StyleProps::default()
                    },
                    accessible_label: None,
                });
                for child in children {
                    child.flatten_into(Some(id), out);
                }
            }
            Self::HStack {
                gap,
                padding,
                children,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::HStack,
                    style: StyleProps {
                        gap: *gap,
                        padding: *padding,
                        flex_grow: if parent.is_none() { 0.0 } else { 1.0 },
                        align: AlignMode::Center,
                        justify: JustifyMode::SpaceBetween,
                        ..StyleProps::default()
                    },
                    accessible_label: None,
                });
                for child in children {
                    child.flatten_into(Some(id), out);
                }
            }
            Self::Grid {
                columns,
                gap,
                padding,
                children,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::Grid { columns: *columns },
                    style: StyleProps {
                        gap: *gap,
                        padding: *padding,
                        flex_grow: if parent.is_none() { 0.0 } else { 1.0 },
                        align: AlignMode::Stretch,
                        justify: JustifyMode::Start,
                        ..StyleProps::default()
                    },
                    accessible_label: None,
                });
                for child in children {
                    child.flatten_into(Some(id), out);
                }
            }
            Self::Spacer => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::Spacer,
                    style: StyleProps {
                        flex_grow: 1.0,
                        ..StyleProps::default()
                    },
                    accessible_label: None,
                });
            }
            Self::Text {
                content,
                size,
                weight,
                color,
                tabular_nums,
                ellipsis,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::Text {
                        content: content.clone(),
                        size: *size,
                        weight: *weight,
                        color: *color,
                        tabular_nums: *tabular_nums,
                        ellipsis: *ellipsis,
                    },
                    style: StyleProps::default(),
                    accessible_label: Some(content.clone()),
                });
            }
            Self::RingGauge {
                label,
                ratio,
                value_text,
                color,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::RingGauge {
                        label: label.clone(),
                        ratio: *ratio,
                        value_text: value_text.clone(),
                        color: *color,
                        value_font_size: None,
                        stroke_width: None,
                    },
                    style: StyleProps {
                        flex_grow: 1.0,
                        ..StyleProps::default()
                    },
                    accessible_label: Some(format!("{label}: {value_text}")),
                });
            }
            Self::RingGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size,
                stroke_width,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::RingGauge {
                        label: label.clone(),
                        ratio: *ratio,
                        value_text: value_text.clone(),
                        color: *color,
                        value_font_size: *value_font_size,
                        stroke_width: *stroke_width,
                    },
                    style: StyleProps {
                        flex_grow: 1.0,
                        ..StyleProps::default()
                    },
                    accessible_label: Some(format!("{label}: {value_text}")),
                });
            }
            Self::ArcGauge {
                label,
                ratio,
                value_text,
                color,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::ArcGauge {
                        label: label.clone(),
                        ratio: *ratio,
                        value_text: value_text.clone(),
                        color: *color,
                        value_font_size: None,
                        stroke_width: None,
                    },
                    style: StyleProps {
                        flex_grow: 1.0,
                        ..StyleProps::default()
                    },
                    accessible_label: Some(format!("{label}: {value_text}")),
                });
            }
            Self::ArcGaugeStyled {
                label,
                ratio,
                value_text,
                color,
                value_font_size,
                stroke_width,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::ArcGauge {
                        label: label.clone(),
                        ratio: *ratio,
                        value_text: value_text.clone(),
                        color: *color,
                        value_font_size: *value_font_size,
                        stroke_width: *stroke_width,
                    },
                    style: StyleProps {
                        flex_grow: 1.0,
                        ..StyleProps::default()
                    },
                    accessible_label: Some(format!("{label}: {value_text}")),
                });
            }
            Self::AnalogClock {
                hour,
                minute,
                second,
                show_seconds,
                minimal_face,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::AnalogClock {
                        hour: *hour,
                        minute: *minute,
                        second: *second,
                        show_seconds: *show_seconds,
                        minimal_face: *minimal_face,
                    },
                    style: StyleProps {
                        flex_grow: 1.0,
                        ..StyleProps::default()
                    },
                    accessible_label: None,
                });
            }
            Self::ProgressBar {
                label,
                ratio,
                value_text,
                color,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::ProgressBar {
                        label: label.clone(),
                        ratio: *ratio,
                        value_text: value_text.clone(),
                        color: *color,
                    },
                    style: StyleProps::default(),
                    accessible_label: Some(format!("{label}: {value_text}")),
                });
            }
            Self::RangeBar {
                start,
                end,
                marker,
                start_color,
                end_color,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::RangeBar {
                        start: *start,
                        end: *end,
                        marker: *marker,
                        start_color: *start_color,
                        end_color: *end_color,
                    },
                    style: StyleProps {
                        flex_grow: 1.0,
                        ..StyleProps::default()
                    },
                    accessible_label: None,
                });
            }
            Self::Divider { vertical } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::Divider {
                        vertical: *vertical,
                    },
                    style: StyleProps::default(),
                    accessible_label: None,
                });
            }
            Self::Sparkline {
                points,
                secondary,
                auto_scale,
                color,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::Sparkline {
                        primary: points.clone(),
                        secondary: secondary.clone(),
                        auto_scale: *auto_scale,
                        color: *color,
                        grid_lines: 0,
                    },
                    style: StyleProps {
                        flex_grow: 1.0,
                        ..StyleProps::default()
                    },
                    accessible_label: Some("歷史走勢圖".to_string()),
                });
            }
            Self::SparklineStyled {
                points,
                secondary,
                auto_scale,
                color,
                grid_lines,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::Sparkline {
                        primary: points.clone(),
                        secondary: secondary.clone(),
                        auto_scale: *auto_scale,
                        color: *color,
                        grid_lines: *grid_lines,
                    },
                    style: StyleProps {
                        flex_grow: 1.0,
                        ..StyleProps::default()
                    },
                    accessible_label: Some("歷史走勢圖".to_string()),
                });
            }
            Self::Button {
                action_id,
                label,
                icon,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::Button {
                        action_id: action_id.clone(),
                        label: label.clone(),
                        icon: icon.clone(),
                        size_hint: None,
                    },
                    style: StyleProps::default(),
                    accessible_label: Some(label.clone()),
                });
            }
            Self::ButtonStyled {
                action_id,
                label,
                icon,
                size_hint,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::Button {
                        action_id: action_id.clone(),
                        label: label.clone(),
                        icon: icon.clone(),
                        size_hint: *size_hint,
                    },
                    style: StyleProps::default(),
                    accessible_label: Some(label.clone()),
                });
            }
            Self::Image {
                asset_id,
                corner_radius,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::Image {
                        asset_id: asset_id.clone(),
                        corner_radius: *corner_radius,
                    },
                    style: StyleProps::default(),
                    accessible_label: Some(asset_id.clone()),
                });
            }
            Self::Slider {
                action_id,
                label,
                ratio,
                color,
            } => {
                out.push(FlatUiNode {
                    id,
                    parent,
                    kind: FlatNodeKind::Slider {
                        action_id: action_id.clone(),
                        ratio: *ratio,
                        color: *color,
                    },
                    style: StyleProps {
                        flex_grow: 1.0,
                        ..StyleProps::default()
                    },
                    accessible_label: Some(label.clone()),
                });
            }
        }
    }

    /// 序列化為緊湊 JSON 字串（除錯/快照用途）。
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

/// CPU 遙測分段快照（對應 `wit/widget.wit` `cpu-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CpuSnapshot {
    /// Windows `% Processor Utility` (`0.0..=100.0`)
    pub total_utility_pct: f32,
    /// CPU 估算/即時頻率 (MHz)；無法取得時為 `0`
    pub frequency_mhz: u32,
    /// CPU 邏輯核心數
    pub logical_cores: u16,
}

/// 記憶體遙測分段快照（對應 `wit/widget.wit` `memory-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MemorySnapshot {
    /// 已使用實體記憶體 (Bytes)
    pub used_bytes: u64,
    /// 總實體記憶體 (Bytes)
    pub total_bytes: u64,
    /// 可用實體記憶體 (Bytes)
    pub available_bytes: u64,
    /// 已使用百分比 (`0.0..=100.0`)
    pub used_pct: f32,
}

/// 網路遙測分段快照（對應 `wit/widget.wit` `network-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NetworkSnapshot {
    /// 預設路由主網卡名稱
    pub interface_name: String,
    /// 是否已連線
    pub is_connected: bool,
    /// 下載速率 (Bytes/s)
    pub rx_bytes_per_sec: u64,
    /// 上傳速率 (Bytes/s)
    pub tx_bytes_per_sec: u64,
    /// Wi-Fi SSID（無權限或非無線時為 `None`）
    pub wifi_ssid: Option<String>,
    /// Wi-Fi 訊號強度 (`0..=100`)
    pub wifi_signal_pct: Option<u8>,
    /// Ping 延遲 (ms)
    pub latency_ms: Option<f32>,
    /// 本機 `IPv4` 位址
    pub local_ipv4: Option<String>,
}

/// 電池與電源遙測分段快照（對應 `wit/widget.wit` `battery-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BatterySnapshot {
    /// 電量百分比（桌機無電池時為 `None`）
    pub percent: Option<u8>,
    /// 是否連接外部電源
    pub ac_powered: bool,
    /// 是否啟用 Windows 省電模式
    pub battery_saver: bool,
    /// 預估剩餘電池使用秒數（插電、無電池或未知時為 `None`）
    #[serde(default)]
    pub remaining_secs: Option<u32>,
    /// 設計容量 (mWh)；不支援或無電池時為 `None`
    #[serde(default)]
    pub designed_capacity_mwh: Option<u32>,
    /// 滿電容量 (mWh)；不支援或無電池時為 `None`
    #[serde(default)]
    pub full_charged_capacity_mwh: Option<u32>,
    /// 電池健康度百分比 (`0..=100`)；無法取得硬體容量時為 `None`
    #[serde(default)]
    pub health_pct: Option<u8>,
    /// 充電循環次數；硬體未提供時為 `None`
    #[serde(default)]
    pub cycle_count: Option<u32>,
}

/// 單一邏輯磁碟機空間快照（對應 `wit/widget.wit` `disk-volume-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DiskVolumeSnapshot {
    /// 掛載路徑（如 `"C:\\"`）
    pub mount: String,
    /// 已使用空間 (Bytes)
    pub used_bytes: u64,
    /// 總空間 (Bytes)
    pub total_bytes: u64,
    /// 可用空間 (Bytes)
    pub free_bytes: u64,
    /// 已使用百分比 (`0.0..=100.0`)
    pub used_pct: f32,
}

/// 磁碟空間遙測分段快照（對應 `wit/widget.wit` `disk-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DiskSnapshot {
    /// 本機固定邏輯磁碟機清單
    pub volumes: Vec<DiskVolumeSnapshot>,
}

/// 系統音訊主輸出遙測快照（對應 `wit/widget.wit` `audio-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSnapshot {
    /// 主輸出音量百分比 (`0..=100`)
    pub volume_pct: u8,
    /// 是否處於靜音狀態
    pub muted: bool,
}

/// 系統基本狀態遙測快照（對應 `wit/widget.wit` `system-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemSnapshot {
    /// 開機以來累計運行秒數
    pub uptime_secs: u64,
}

/// 無線週邊裝置類型（對應 `wit/widget.wit` `wireless-device-kind`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WirelessDeviceKind {
    /// 無線滑鼠
    Mouse,
    /// 無線鍵盤
    Keyboard,
    /// 無線耳機或音響
    Headset,
    /// 無線遊戲手把
    Gamepad,
    /// 其他無線週邊裝置
    #[default]
    Other,
}

/// 單一無線週邊裝置電量快照（對應 `wit/widget.wit` `wireless-device-battery`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirelessDeviceBattery {
    /// 裝置顯示名稱
    pub name: String,
    /// 裝置類型分類
    pub kind: WirelessDeviceKind,
    /// 電量百分比 (`0..=100`)；來源只給刻度或字詞時為該等級的代表值，
    /// 供排序與低電量判斷使用，顯示一律用 [`Self::level_text`]
    pub percent: u8,
    /// 是否處於充電狀態
    pub charging: bool,
    /// 偵測協定來源（如 `"Bluetooth"`、`"XInput"`、`"HID++"`），電量不是實測百分比時附有
    /// `;step` 或 `;level`，見 [`Self::precision`] 與 [`Self::source`]
    pub protocol: String,
    /// 左右耳與充電盒、過時的讀數等細項；沒有細項時為 `None`。查證程度只供宿主使用，不傳給小工具
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<WirelessBatteryDetails>,
}

/// 無線裝置電量的精確程度。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum BatteryPrecision {
    /// 只有「低／中／高」這類字詞
    Level,
    /// 固定刻度（例如每 10% 一格）
    Step,
    /// 裝置回報的百分比
    #[default]
    Exact,
}

impl BatteryPrecision {
    /// 附在 [`WirelessDeviceBattery::protocol`] 後面的標記；精確百分比沒有標記，
    /// 舊資料因此一律視為精確。
    const fn mark(self) -> &'static str {
        match self {
            Self::Exact => "",
            Self::Step => ";step",
            Self::Level => ";level",
        }
    }
}

impl WirelessDeviceBattery {
    /// 電量的精確程度。
    #[must_use]
    pub fn precision(&self) -> BatteryPrecision {
        [BatteryPrecision::Step, BatteryPrecision::Level]
            .into_iter()
            .find(|p| self.protocol.ends_with(p.mark()))
            .unwrap_or_default()
    }

    /// 不含精確程度標記的協定來源。
    #[must_use]
    pub fn source(&self) -> &str {
        self.protocol
            .strip_suffix(self.precision().mark())
            .unwrap_or(&self.protocol)
    }

    /// 寫入協定來源與電量的精確程度。
    pub fn set_source(&mut self, source: &str, precision: BatteryPrecision) {
        self.protocol = format!("{source}{}", precision.mark());
    }

    /// 給人看的電量：`85%`、`約 70%`，只有字詞等級時為 `低`、`中`、`高`。
    #[must_use]
    pub fn level_text(&self) -> String {
        match self.precision() {
            BatteryPrecision::Exact => format!("{}%", self.percent),
            BatteryPrecision::Step => format!("約 {}%", self.percent),
            BatteryPrecision::Level => match self.percent {
                0..=49 => "低",
                50..=79 => "中",
                _ => "高",
            }
            .to_string(),
        }
    }

    /// 圓環與電量條的填滿比例；字詞等級以三等分表示，不畫成看似實測的長度。
    #[must_use]
    pub fn level_ratio(&self) -> f32 {
        match self.precision() {
            BatteryPrecision::Exact | BatteryPrecision::Step => {
                f32::from(self.percent.min(100)) / 100.0
            }
            BatteryPrecision::Level => match self.percent {
                0..=49 => 1.0 / 3.0,
                50..=79 => 2.0 / 3.0,
                _ => 1.0,
            },
        }
    }
}

/// 百分比欄位讀不到數值時的內容；讀取端以 [`known_pct`] 判斷，顯示為「--」。
pub const UNKNOWN_PCT: f32 = -1.0;

/// 百分比欄位的有效讀數；負值或非有限值代表讀不到。
#[must_use]
pub fn known_pct(value: f32) -> Option<f32> {
    (value.is_finite() && value >= 0.0).then(|| value.min(100.0))
}

/// GPU 引擎使用率與視訊記憶體快照（對應 `wit/widget.wit` `gpu-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuSnapshot {
    /// Windows GPU 引擎使用率 (`0.0..=100.0`)
    pub utilization_pct: f32,
    /// 已使用專屬 VRAM (Bytes)
    pub vram_used_bytes: u64,
    /// 總專屬 VRAM (Bytes)
    pub vram_total_bytes: u64,
    /// 主顯示卡友善名稱
    pub adapter_name: String,
}

/// Windows SMTC 正在播放媒體遙測快照（對應 `wit/widget.wit` `media-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaSnapshot {
    /// 目前曲目或影片標題
    pub title: String,
    /// 歌手 / 創作者名稱
    pub artist: String,
    /// 專輯名稱
    pub album: String,
    /// 播放來源應用程式名稱（如 `"Spotify"`、`"Chrome"`、`"Edge"`）
    pub source_app: String,
    /// 是否正在播放中
    pub is_playing: bool,
    /// 目前播放秒數
    pub position_secs: u32,
    /// 總時長秒數（未知時為 `0`）
    pub duration_secs: u32,
}

/// 分段式系統遙測批次（對應 `wit/widget.wit` `masked-telemetry-batch`）。
///
/// 宿主推送給每個小工具前，必須呼叫 [`Self::mask_for_manifest`] 過濾未授權頻道，
/// 確保未宣告權限之欄位一律為 `None`。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MaskedTelemetryBatch {
    /// UNIX 時間戳 (ms)
    pub timestamp_ms: u64,
    /// CPU 分段快照（需 `cpu.utility` 權限）
    pub cpu: Option<CpuSnapshot>,
    /// 記憶體分段快照（需 `memory.summary` 權限）
    pub memory: Option<MemorySnapshot>,
    /// 網路分段快照（需 `network.throughput` 權限）
    pub network: Option<NetworkSnapshot>,
    /// 電池分段快照（需 `power.battery` 權限）
    pub battery: Option<BatterySnapshot>,
    /// 磁碟空間分段快照（需 `disk.space` 權限）
    #[serde(default)]
    pub disk: Option<DiskSnapshot>,
    /// 音訊音量分段快照（需 `audio.volume` 權限）
    #[serde(default)]
    pub audio: Option<AudioSnapshot>,
    /// 系統運行時間分段快照（需 `system.uptime` 權限）
    #[serde(default)]
    pub system: Option<SystemSnapshot>,
    /// 無線週邊裝置電量清單（需 `power.wireless_devices` 權限）
    #[serde(default)]
    pub wireless_devices: Option<Vec<WirelessDeviceBattery>>,
    /// GPU 引擎使用率與 VRAM 快照（需 `gpu.engine` 權限）
    #[serde(default)]
    pub gpu: Option<GpuSnapshot>,
    /// 媒體正在播放快照（需 `media.now_playing` 權限）
    #[serde(default)]
    pub media: Option<MediaSnapshot>,
    /// 播放位置的時間軸（需 `media.now_playing` 權限）。只在宿主端有值：不經由 WIT 傳遞，
    /// 而是以設定鍵 [`media_timeline::STATE_KEY`] 交給有宣告它的小工具
    #[serde(default)]
    pub media_timeline: Option<media_timeline::MediaTimeline>,
}

impl MaskedTelemetryBatch {
    /// 依小工具 `manifest.toml` 已核准權限遮罩遙測快照（未授權欄位強制歸 `None`）。
    #[must_use]
    pub fn mask_for_manifest(&self, manifest: &WidgetManifest) -> Self {
        let network = if manifest.has_telemetry_permission("network.throughput") {
            self.network.as_ref().map(|net| {
                let mut filtered = net.clone();
                if !manifest.has_telemetry_permission("network.wifi") {
                    filtered.wifi_ssid = None;
                    filtered.wifi_signal_pct = None;
                }
                if !manifest.has_telemetry_permission("network.latency") {
                    filtered.latency_ms = None;
                }
                if !manifest.has_telemetry_permission("network.interfaces") {
                    filtered.local_ipv4 = None;
                }
                filtered
            })
        } else {
            None
        };

        Self {
            timestamp_ms: self.timestamp_ms,
            cpu: if manifest.has_telemetry_permission("cpu.utility") {
                self.cpu.clone()
            } else {
                None
            },
            memory: if manifest.has_telemetry_permission("memory.summary") {
                self.memory.clone()
            } else {
                None
            },
            network,
            battery: if manifest.has_telemetry_permission("power.battery") {
                self.battery.clone()
            } else {
                None
            },
            disk: if manifest.has_telemetry_permission("disk.space") {
                self.disk.clone()
            } else {
                None
            },
            audio: if manifest.has_telemetry_permission("audio.volume") {
                self.audio.clone()
            } else {
                None
            },
            system: if manifest.has_telemetry_permission("system.uptime") {
                self.system.clone()
            } else {
                None
            },
            wireless_devices: if manifest.has_telemetry_permission("power.wireless_devices") {
                self.wireless_devices.clone()
            } else {
                None
            },
            gpu: if manifest.has_telemetry_permission("gpu.engine") {
                self.gpu.clone()
            } else {
                None
            },
            media: if manifest.has_telemetry_permission("media.now_playing") {
                self.media.clone()
            } else {
                None
            },
            media_timeline: self
                .media_timeline
                .filter(|_| manifest.has_telemetry_permission("media.now_playing")),
        }
    }
}

/// 單一邏輯處理器即時取樣（對應 `wit/widget.wit` `cpu-core-sample`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CpuCoreSample {
    /// 該邏輯處理器之 `% Processor Utility` (`0.0..=100.0`)
    pub utility_pct: f32,
    /// 該邏輯處理器目前頻率 (MHz)；無法取得時為 `0`
    pub frequency_mhz: u32,
}

/// 每邏輯處理器使用率與頻率快照（對應 `wit/widget.wit` `cpu-cores-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CpuCoresSnapshot {
    /// 依處理器群組與編號排序之邏輯處理器清單
    pub cores: Vec<CpuCoreSample>,
}

/// 依映像名稱彙總之單一處理序排行項目（對應 `wit/widget.wit` `process-sample`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessSample {
    /// 映像名稱（已去除 `.exe` 副檔名）
    pub name: String,
    /// 同名處理序數量
    pub instances: u16,
    /// 佔全系統處理器容量之百分比 (`0.0..=100.0`)；尚無基線可計算時為 [`UNKNOWN_PCT`]
    pub cpu_pct: f32,
    /// 私有工作集記憶體 (Bytes)
    pub memory_bytes: u64,
}

/// 處理序排行快照（對應 `wit/widget.wit` `process-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessSnapshot {
    /// 處理器使用率最高之項目（由高至低）
    pub top_cpu: Vec<ProcessSample>,
    /// 記憶體用量最高之項目（由高至低）
    pub top_memory: Vec<ProcessSample>,
    /// 系統處理序總數
    pub process_count: u32,
    /// 系統執行緒總數
    pub thread_count: u32,
}

/// 單一實體磁碟讀寫活動（對應 `wit/widget.wit` `disk-io-device`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DiskIoDevice {
    /// 實體磁碟顯示名稱（如 `"0 C:"`）
    pub name: String,
    /// 讀取速率 (Bytes/s)
    pub read_bytes_per_sec: u64,
    /// 寫入速率 (Bytes/s)
    pub write_bytes_per_sec: u64,
    /// 活動時間百分比 (`0.0..=100.0`)；計數器沒有回報時為 [`UNKNOWN_PCT`]
    pub active_pct: f32,
}

/// 實體磁碟讀寫活動快照（對應 `wit/widget.wit` `disk-io-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DiskIoSnapshot {
    /// 各實體磁碟清單（不含 `_Total` 合計列）
    pub devices: Vec<DiskIoDevice>,
}

/// 單一類型 GPU 引擎使用率（對應 `wit/widget.wit` `gpu-engine-usage`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuEngineUsage {
    /// 引擎類型原始名稱（如 `"3D"`、`"Copy"`、`"VideoDecode"`、`"VideoEncode"`、`"Compute"`）
    pub kind: String,
    /// 該類型引擎使用率 (`0.0..=100.0`)
    pub utilization_pct: f32,
}

/// GPU 各引擎與視訊記憶體細項快照（對應 `wit/widget.wit` `gpu-detail-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuDetailSnapshot {
    /// 主顯示卡友善名稱
    pub adapter_name: String,
    /// 各類型引擎使用率（由高至低）
    pub engines: Vec<GpuEngineUsage>,
    /// 已使用專用視訊記憶體 (Bytes)
    pub dedicated_used_bytes: u64,
    /// 專用視訊記憶體總量 (Bytes)
    pub dedicated_total_bytes: u64,
    /// 已使用共用視訊記憶體 (Bytes)
    pub shared_used_bytes: u64,
    /// 共用視訊記憶體總量 (Bytes)
    pub shared_total_bytes: u64,
    /// 顯示卡溫度 (°C)；驅動未回報時為 `None`（絕不估算造假）
    #[serde(default)]
    pub temperature_c: Option<f32>,
}

/// 記憶體細項快照（對應 `wit/widget.wit` `memory-detail-snapshot`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryDetailSnapshot {
    /// 已認可記憶體 (Bytes)
    pub committed_bytes: u64,
    /// 認可上限（實體記憶體 + 分頁檔）(Bytes)
    pub commit_limit_bytes: u64,
    /// 系統快取 (Bytes)
    pub cached_bytes: u64,
    /// 核心分頁集區 (Bytes)
    pub kernel_paged_bytes: u64,
    /// 核心非分頁集區 (Bytes)
    pub kernel_nonpaged_bytes: u64,
}

/// 單一 ACPI 溫度區域讀數（對應 `wit/widget.wit` `thermal-zone`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThermalZone {
    /// 溫度區域名稱
    pub name: String,
    /// 攝氏溫度
    pub celsius: f32,
}

/// 進階效能遙測批次（對應 `wit/widget.wit` `masked-telemetry-batch` 之進階效能欄位）。
///
/// 與 [`MaskedTelemetryBatch`] 分開存放，讓既有小工具不受新欄位影響；
/// 跨越沙盒邊界前同樣必須呼叫 [`Self::mask_for_manifest`]。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PerformanceBatch {
    /// 每邏輯處理器使用率與頻率（需 `cpu.cores` 權限）
    #[serde(default)]
    pub cpu_cores: Option<CpuCoresSnapshot>,
    /// 處理序排行（需 `process.top` 權限）
    #[serde(default)]
    pub processes: Option<ProcessSnapshot>,
    /// 實體磁碟讀寫活動（需 `disk.io` 權限）
    #[serde(default)]
    pub disk_io: Option<DiskIoSnapshot>,
    /// GPU 各引擎與視訊記憶體細項（需 `gpu.detail` 權限）
    #[serde(default)]
    pub gpu_detail: Option<GpuDetailSnapshot>,
    /// 記憶體細項（需 `memory.detail` 權限）
    #[serde(default)]
    pub memory_detail: Option<MemoryDetailSnapshot>,
    /// ACPI 溫度區域清單（需 `sensors.thermal` 權限；硬體未提供時為空清單）
    #[serde(default)]
    pub thermal_zones: Option<Vec<ThermalZone>>,
}

impl PerformanceBatch {
    /// 是否不含任何分段資料。
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.cpu_cores.is_none()
            && self.processes.is_none()
            && self.disk_io.is_none()
            && self.gpu_detail.is_none()
            && self.memory_detail.is_none()
            && self.thermal_zones.is_none()
    }

    /// 依小工具 `manifest.toml` 已核准權限遮罩進階效能快照（未授權欄位強制歸 `None`）。
    #[must_use]
    pub fn mask_for_manifest(&self, manifest: &WidgetManifest) -> Self {
        let keep = |channel: &str| manifest.has_telemetry_permission(channel);
        Self {
            cpu_cores: self.cpu_cores.clone().filter(|_| keep("cpu.cores")),
            processes: self.processes.clone().filter(|_| keep("process.top")),
            disk_io: self.disk_io.clone().filter(|_| keep("disk.io")),
            gpu_detail: self.gpu_detail.clone().filter(|_| keep("gpu.detail")),
            memory_detail: self.memory_detail.clone().filter(|_| keep("memory.detail")),
            thermal_zones: self
                .thermal_zones
                .clone()
                .filter(|_| keep("sensors.thermal")),
        }
    }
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

/// `manifest.toml` `[permissions].filesystem` 強型別權限等級。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesystemPermission {
    /// 禁止任何本機檔案系統存取（預設最安全）
    #[default]
    None,
    /// 僅允許存取該小工具專屬隔離資料目錄
    IsolatedData,
}

/// `manifest.toml` `[refresh].mode` 強型別更新模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshMode {
    /// 由宿主集中遙測匯流排按訂閱主動推送
    TelemetryPush,
    /// 依固定間隔合併計時器喚醒
    Interval,
    /// 僅於預約時間點 (`request-wakeup`) 或事件發生時喚醒（如時鐘、番茄鐘）
    OnWakeup,
}

/// 小工具單一設定選項型別（宣告於 `manifest.toml` `[[config]]`，由管理中心自動渲染對應 macOS 控制項）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigFieldType {
    /// 布林開關（渲染為 macOS 綠色撥動開關）
    #[default]
    Bool,
    /// 多選一（渲染為 macOS 滑動式分段控制器 Segmented Control）
    Choice,
    /// 純文字輸入（透過原生中文 IME 輸入框編輯）
    Text,
    /// 整數數值（渲染為 `− / 數值 / +` 微調列）
    Number,
}

/// 設定欄位的揭露層級（`[[config]] tier`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigTier {
    /// 直接顯示在實例主設定頁
    #[default]
    Basic,
    /// 收納於可摺疊的「進階設定」區塊
    Advanced,
    /// 由宿主或小工具自行維護的內部狀態：照常儲存與傳遞，但不在設定頁列出
    Internal,
}

impl ConfigTier {
    #[allow(clippy::trivially_copy_pass_by_ref)] // serde `skip_serializing_if` 需要參照
    fn is_basic(&self) -> bool {
        *self == Self::Basic
    }
}

/// 設定欄位的控制項樣式（`[[config]] presentation`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigPresentation {
    /// 下拉選單（`choice`）
    Dropdown,
    /// 分段控制（`choice`，至多 [`MAX_SEGMENTED_OPTIONS`] 項）
    Segmented,
    /// 圖磚（`choice`）：上方示意圖、下方標籤，用於「選了看起來會不同」的選項；
    /// 圖片由各選項的 [`ConfigChoiceOption::picture`] 指定
    Tiles,
    /// 開關（`bool`）
    Toggle,
    /// 微調列（`number`）
    Stepper,
    /// 文字輸入（`text`）
    Text,
    /// 帳號／資料來源清單的一列（`number` 以外的型別）
    AccountSource,
    /// 可增減的項目清單（`text`）；細節由 [`WidgetConfigField::list`] 指定
    List,
    /// 資料夾選擇列（`text`，必須同時寫 `host_only = true`）：顯示路徑與「選擇資料夾…」按鈕
    Folder,
}

/// 分段控制最多容納的選項數。
pub const MAX_SEGMENTED_OPTIONS: usize = 3;

/// `ConfigFieldType::Choice` 的單一候選項目。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigChoiceOption {
    /// 寫入設定檔並傳給小工具 `on_config_changed` 的值
    pub value: String,
    /// 管理中心顯示名稱
    pub label: String,
    /// 僅為舊設定保留的選項：管理中心只在它是目前值時列出，新卡片不提供；小工具仍須照常處理這個值
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy: bool,
    /// `presentation = "tiles"` 時的示意圖名稱（清單見 `docs/SDK_GUIDE.md`）；
    /// 省略或管理中心不認得時改以文字顯示
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub picture: String,
    /// 選填：一句話說明這個選項顯示什麼。`mode` 的選項寫了，小工具庫就列在名稱下面；省略時用套件的說明
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// 選填：款式選項在這些尺寸看起來與排在前面的款式相同，小工具庫在那些尺寸不重複列出
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub same_at: Vec<WidgetSize>,
    /// 宿主在執行期補上的內容（見 [`host_options`]）；資訊清單不能宣告
    #[serde(skip)]
    pub extra: host_options::OptionExtra,
}

/// 宣告於 `manifest.toml` `[[config]]` 的小工具專屬獨立設定項目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetConfigField {
    /// 設定鍵名（如 `"use_24h"`、`"show_lunar"`、`"phase"`）
    pub key: String,
    /// 顯示名稱
    pub label: String,
    /// 選配說明文字
    #[serde(default)]
    pub description: String,
    /// 控制項型別（對應 TOML 欄位 `type`）
    #[serde(rename = "type", default)]
    pub field_type: ConfigFieldType,
    /// 預設值字串（例如 `"true"`、`"work"`、`"25"`）
    #[serde(default)]
    pub default: String,
    /// 當 `field_type == Choice` 時的選項清單
    #[serde(default)]
    pub options: Vec<ConfigChoiceOption>,
    /// 另外由宿主提供的選項來源（`choice` 專用，見 [`host_options`]）；接在 `options` 後面，
    /// 不認得的來源沒有額外選項。空＝沒有
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub options_from: String,
    /// 當 `field_type == Number` 時的最小值
    #[serde(default)]
    pub min: Option<i64>,
    /// 當 `field_type == Number` 時的最大值
    #[serde(default)]
    pub max: Option<i64>,
    /// 當 `field_type == Number` 時的步進值
    #[serde(default)]
    pub step: Option<i64>,
    /// 條件式顯示：僅當同一 Manifest 內 `key` 的值等於 `equals` 時，管理中心才顯示此欄位；
    /// `key` 必須存在於同一 Manifest 的 `[[config]]` 清單（見 [`VisibleWhen`]）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_when: Option<VisibleWhen>,
    /// 分組標籤（如 `"account"`）：管理中心將同 `group` 的欄位渲染為「整合型服務帳號列」；
    /// 空＝不分組
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// 揭露層級；省略時為 [`ConfigTier::Basic`]
    #[serde(default, skip_serializing_if = "ConfigTier::is_basic")]
    pub tier: ConfigTier,
    /// 指定的控制項樣式；繪製時請用 [`Self::effective_presentation`]（省略時依型別推導）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<ConfigPresentation>,
    /// `presentation = "list"` 的細節；省略時為最多 12 個文字標籤（見 [`config_list`]）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<config_list::ConfigListSpec>,
    /// 為 `true` 時在卡片的右鍵選單列成子選單（目前的值打勾，選了就等同在管理中心修改）；
    /// 只限 `choice`，最多列出 [`MAX_MENU_SETTINGS`] 個
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub menu: bool,
    /// 為 `true` 時值只留在宿主：照常儲存並顯示在管理中心，但不會出現在傳給小工具的設定字串
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_only: bool,
}

impl WidgetConfigField {
    /// 實際使用的控制項樣式：未指定時依型別推導，3 項以上的 `choice` 為下拉選單、其餘為分段控制。
    #[must_use]
    pub fn effective_presentation(&self) -> ConfigPresentation {
        self.presentation.unwrap_or(match self.field_type {
            ConfigFieldType::Bool => ConfigPresentation::Toggle,
            ConfigFieldType::Number => ConfigPresentation::Stepper,
            ConfigFieldType::Text => ConfigPresentation::Text,
            ConfigFieldType::Choice if self.options.len() >= 3 || !self.options_from.is_empty() => {
                ConfigPresentation::Dropdown
            }
            ConfigFieldType::Choice => ConfigPresentation::Segmented,
        })
    }

    /// 檢查指定的 `presentation` 是否適用於此欄位的型別與選項數。
    fn check_presentation(&self) -> Result<(), ManifestError> {
        let Some(presentation) = self.presentation else {
            return Ok(());
        };
        let supported = match presentation {
            ConfigPresentation::Dropdown | ConfigPresentation::Tiles => {
                self.field_type == ConfigFieldType::Choice
            }
            ConfigPresentation::Segmented => {
                self.field_type == ConfigFieldType::Choice
                    && self.options.len() <= MAX_SEGMENTED_OPTIONS
            }
            ConfigPresentation::Toggle => self.field_type == ConfigFieldType::Bool,
            ConfigPresentation::Stepper => self.field_type == ConfigFieldType::Number,
            ConfigPresentation::Text | ConfigPresentation::List => {
                self.field_type == ConfigFieldType::Text
            }
            // 路徑含使用者名稱：只有宿主自己讀的欄位才能用資料夾選擇列
            ConfigPresentation::Folder => {
                self.field_type == ConfigFieldType::Text && self.host_only
            }
            ConfigPresentation::AccountSource => self.field_type != ConfigFieldType::Number,
        };
        if supported {
            return Ok(());
        }
        Err(ManifestError::Validation(format!(
            "config field '{}' presentation {presentation:?} does not support type {:?} with {} option(s) \
             (segmented allows at most {MAX_SEGMENTED_OPTIONS})",
            self.key,
            self.field_type,
            self.options.len()
        )))
    }
}

/// `[[config]].visible_when` 的條件式顯示條件：指定鍵的值等於 `equals`，或為 `any_of` 其中之一時，
/// 管理中心才顯示該設定欄位（兩者擇一填寫；判斷見 `widget_config::is_config_field_visible`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisibleWhen {
    /// 引用的設定鍵名（必須存在於同一 Manifest 的 `[[config]]` 清單）
    pub key: String,
    /// 觸發顯示的單一比較值
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub equals: String,
    /// 觸發顯示的多個比較值（任一相符即顯示）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub any_of: Vec<String>,
}

/// `[[config]].group` 分組標籤的長度上限（字元）：管理中心帳號列的標籤寬度固定，過長會被截斷。
pub const MAX_CONFIG_GROUP_CHARS: usize = 16;

/// 宣告於 `manifest.toml` `[[actions]]` 的小工具專屬管理中心動作按鈕。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
// 各自獨立的清單旗標，直接對應 manifest 的欄位
#[allow(clippy::struct_excessive_bools)]
pub struct WidgetActionDecl {
    /// 動作識別碼（呼叫小工具 `on_action(id)` 或觸發宿主動作）
    pub id: String,
    /// 按鈕文字
    pub label: String,
    /// 選配動作說明
    #[serde(default)]
    pub description: String,
    /// 若為 `true`，點擊時先以原生中文 IME 輸入框取得文字並帶入 `payload`
    #[serde(default)]
    pub prompt_text: bool,
    /// 輸入框標題（僅 `prompt_text == true` 時使用）
    #[serde(default)]
    pub prompt_title: String,
    /// 是否以強調主按鈕（Apple Blue）呈現
    #[serde(default)]
    pub primary: bool,
    /// 管理中心按鈕上的動詞（例如「登入」「同步」「切換」）；省略時顯示 [`DEFAULT_ACTION_BUTTON_LABEL`]
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub button_label: String,
    /// 這個動作只是快速切換某個設定（例如「切換顯示風格」對應 `display_style`）：管理中心已經直接顯示
    /// 該設定，所以不在動作區重複列出；小工具卡片上的點擊行為不受影響。必須指向已宣告的 `[[config]]` 鍵。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mirrors_setting: String,
    /// 為 `true` 時這個動作是卡片內拖曳動作（供音量條、刷具等使用）：按鈕須以可點擊節點呈現；
    /// 在其內按住拖曳時宿主抑制視窗移動，並持續派發 `on_action(id)` 且帶負載
    /// `pos:<rx>:<ry>`（點擊位置相對按鈕矩形的比例，0.0–1.0，四位小數）；放開時再派發一次最終位置；
    /// 純點擊也帶相同負載（點擊即設定）。
    #[serde(default)]
    pub drag: bool,
    /// 與 `drag` 一起使用，放開才生效的拖曳（例如播放位置）：放開時的負載改為 `end:<rx>:<ry>`，
    /// 拖曳中斷時為 `cancel`；純點擊是一次 `pos:` 加一次 `end:`，不再另外送一次
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drag_end: bool,
    /// 條件式顯示：僅當指定設定的值相符時，管理中心才列出這個動作（例如只屬於某個 `mode` 的動作）；
    /// 規則與 `[[config]].visible_when` 相同，不影響卡片上的點擊
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_when: Option<VisibleWhen>,
    /// 為 `true` 時只在卡片上使用（例如「下一首」），管理中心不列出；卡片上的點擊不受影響
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub card_only: bool,
    /// 這個動作是「立即更新」：重新取得外部資訊。卡片上以 SDK 的 `Refresh` 按鈕呈現，右鍵選單也會
    /// 列出「立即更新」（條件與 `visible_when` 相同），宿主以 [`refresh::RESULT_KEY`] 送回結果
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refresh: bool,
    /// 為 `true` 時列在卡片的右鍵選單（依宣告順序，最多同時列出 [`MAX_MENU_ACTIONS`] 個，遵守
    /// `visible_when`）；帶 `prompt_text` 的動作先開輸入框
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub menu: bool,
    /// 輸入框空白時的提示字（僅 `prompt_text == true` 時使用）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt_placeholder: String,
    /// 輸入框的確認按鈕，最多 [`MAX_ACTION_BUTTON_LABEL_CHARS`] 字；省略時為「確定」
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt_confirm: String,
    /// 輸入框怎麼檢查輸入的文字
    #[serde(default, skip_serializing_if = "PromptKind::is_text")]
    pub prompt_kind: PromptKind,
}

/// 輸入框檢查文字的方式（`[[actions]] prompt_kind`）；小工具以 [`time_text`] 的同一個函式解析結果。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptKind {
    /// 任何非空白的文字
    #[default]
    Text,
    /// 時間長度（[`time_text::parse_duration`]）
    Duration,
    /// 時刻與標籤（[`time_text::parse_clock`]）
    Clock,
}

impl PromptKind {
    #[allow(clippy::trivially_copy_pass_by_ref)] // serde `skip_serializing_if` 需要參照
    fn is_text(&self) -> bool {
        *self == Self::Text
    }

    /// 檢查輸入的文字；`None` 表示可以送出，否則為要顯示的說明。空白文字由輸入框自己擋下。
    #[must_use]
    pub fn problem(self, text: &str) -> Option<&'static str> {
        match self {
            Self::Text => None,
            Self::Duration => time_text::parse_duration(text).err(),
            Self::Clock => time_text::parse_clock(text).err(),
        }
    }
}

/// 對話框視窗的類別名稱（`deskkit-render` 註冊，`deskkit-desktop` 判斷前景視窗時要認得它）。
pub const SHEET_WINDOW_CLASS_NAME: &str = "DeskKitSheetWindowClass";

/// 右鍵選單最多同時列出的小工具動作數。
pub const MAX_MENU_ACTIONS: usize = 6;
/// 右鍵選單最多列出的設定子選單數。
pub const MAX_MENU_SETTINGS: usize = 2;
/// 輸入框標題與提示字的長度上限（字元）：對話框寬度固定。
const MAX_PROMPT_TEXT_CHARS: usize = 40;

/// 動作未宣告 `button_label` 時，管理中心按鈕顯示的文字。
const DEFAULT_ACTION_BUTTON_LABEL: &str = "執行";
/// `[[actions]].button_label` 的長度上限（字元）：按鈕寬度固定，過長會被截斷。
const MAX_ACTION_BUTTON_LABEL_CHARS: usize = 6;

impl WidgetActionDecl {
    /// 管理中心按鈕實際顯示的文字（未宣告或只有空白時使用 [`DEFAULT_ACTION_BUTTON_LABEL`]）。
    #[must_use]
    pub fn effective_button_label(&self) -> &str {
        let label = self.button_label.trim();
        if label.is_empty() {
            DEFAULT_ACTION_BUTTON_LABEL
        } else {
            label
        }
    }

    /// 輸入框的標題：`prompt_title`，省略時為動作的 `label`（去掉結尾的「…」）。
    #[must_use]
    pub fn prompt_heading(&self) -> &str {
        let title = self.prompt_title.trim();
        if title.is_empty() {
            self.label.trim().trim_end_matches('…')
        } else {
            title
        }
    }

    /// 輸入框的確認按鈕文字。
    #[must_use]
    pub fn effective_prompt_confirm(&self) -> &str {
        let confirm = self.prompt_confirm.trim();
        if confirm.is_empty() {
            ui_copy::PROMPT_CONFIRM_DEFAULT
        } else {
            confirm
        }
    }

    /// 管理中心是否在動作區顯示這個動作（快速切換某個設定的動作與只在卡片上使用的動作不顯示）。
    #[must_use]
    pub fn shown_in_manager(&self) -> bool {
        !self.card_only && self.mirrors_setting.trim().is_empty()
    }
}

/// `manifest.toml` `[widget]` 區段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestWidgetSection {
    /// 唯一識別碼（反網域格式，如 `com.deskkit.system-usage`）
    pub id: String,
    /// 顯示名稱或 `@i18n:` 鍵值
    pub name: String,
    /// 語意化版本號 (`SemVer`)
    pub version: Version,
    /// 最低支援宿主版本 (`SemVer`)；高於目前宿主版本時拒絕安裝與載入
    pub min_host_version: Version,
    /// 建置時使用的 WIT 介面版本（`wit/widget.wit` 的 `package deskkit:widget@X.Y.Z`）；
    /// 省略時視為 [`LEGACY_WIT_VERSION`]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wit_version: Option<Version>,
    /// 支援的尺寸清單
    pub sizes: Vec<WidgetSize>,
    /// 預設尺寸
    pub default_size: WidgetSize,
    /// 小工具簡短功能說明（顯示於管理中心與套件清單）
    #[serde(default)]
    pub description: String,
    /// 作者或組織名稱（例如 `"DeskKit Official"`）
    #[serde(default)]
    pub author: String,
    /// 管理中心側邊欄識別色（十六進位 `#RRGGBB`，未填預設 Apple Blue）
    #[serde(default)]
    pub accent_color: String,
    /// 小工具預設類別標籤（內建鍵如 `"system"`、`"power"`、`"time"`、`"life"`，或簡短顯示名稱；
    /// 省略時依官方套件 ID 推斷，第三方套件歸類於「未分類」）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    /// 家族 ID（如 `"hardware-performance"`；見 [`family::registry::FAMILIES`]）；
    /// 空＝未宣告（向後相容，載入時由 [`family::migration`] 推導）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub family: String,
    /// 款式 ID（如 `"processes"`；見 [`family::registry::VARIANTS`]）；
    /// 空＝未宣告（向後相容）；必須與 `family` 成對出現
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub variant: String,
}

/// `manifest.toml` `[permissions]` 區段。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestPermissionsSection {
    /// 宣告的遙測訂閱權限（必須存在於 [`KNOWN_TELEMETRY_CHANNELS`]）
    #[serde(default)]
    pub telemetry: Vec<String>,
    /// 允許連網之網域白名單（預設為空）
    #[serde(default)]
    pub network_http: Vec<String>,
    /// 本機檔案系統權限（預設 [`FilesystemPermission::None`]）
    #[serde(default)]
    pub filesystem: FilesystemPermission,
    /// 是否允許寫入系統剪貼簿
    #[serde(default)]
    pub clipboard_write: bool,
    /// 是否允許請宿主開啟外部 `https://` 連結（不含任何 `deskkit-action://` 宿主動作）
    #[serde(default)]
    pub open_uri: bool,
    /// 外部連結可以前往的網域（精確比對，或 `*.example.com` 比對所有子網域；國際化網域請寫 `xn--` 形式）。
    /// 留空時可開啟任何網站，安裝同意面板會標示為較高風險
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_uri_domains: Vec<String>,
    /// 允許請宿主執行的 `deskkit-action://` 宿主動作類別
    /// （必須存在於 [`host_actions::KNOWN_HOST_ACTION_PERMISSIONS`]）
    #[serde(default)]
    pub host_actions: Vec<String>,
    /// 是否可以傳送通知（WIT 0.2.1 `notifications` 介面；`FP-34`）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notifications: bool,
    /// 什麼時候會提醒（顯示在管理中心「通知」群組該小工具的開關下方；留空時用通用說明）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notifications_usage: Option<String>,
    /// 各 `mode` 實際需要的遙測頻道（`[permissions.telemetry_by_mode]`，鍵為 `mode` 選項值，
    /// 值必須是 `telemetry` 的子集）。宿主只採集目前模式列出的頻道；未列出的模式沿用整份 `telemetry`。
    /// 只影響採集，不擴大權限
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub telemetry_by_mode: BTreeMap<String, Vec<String>>,
    /// 各 `mode` 在哪些尺寸不顯示某個頻道（`[permissions.telemetry_hidden_at.<mode>]`，
    /// `頻道 = [尺寸]`）：宿主在這些尺寸不為這張卡片採集它。只影響採集，不擴大也不縮小權限
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub telemetry_hidden_at: BTreeMap<String, BTreeMap<String, Vec<WidgetSize>>>,
    /// 只有某個設定是指定的值時才需要的頻道（`[permissions.telemetry_when."<頻道>"]`，寫法與
    /// `visible_when` 相同，例如只有某種顯示風格才畫的資料）。只影響採集，不擴大也不縮小權限
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub telemetry_when: BTreeMap<String, VisibleWhen>,
}

/// `manifest.toml` `[refresh]` 區段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestRefreshSection {
    /// 更新模式（強型別 [`RefreshMode`]）
    pub mode: RefreshMode,
    /// 偏好的更新間隔 (ms)
    pub preferred_interval_ms: u32,
    /// 是否需要宿主提供本機時區：為 `true` 時宿主於設定字串末尾附加
    /// `host_tz_offset_min=<相對 UTC 的分鐘偏移，已含日光節約>`，時區或日光節約變動時重新推送
    #[serde(default)]
    pub local_time: bool,
}

/// 通知的呈現方式（`[notifications] style`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationStyle {
    /// 一般通知
    #[default]
    Standard,
    /// 鬧鐘：留在畫面上、鈴聲持續到使用者處理，結果回報給小工具
    Alarm,
}

/// 鬧鐘通知上的按鈕（`[notifications] actions`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlarmButton {
    /// 稍後提醒：宿主把同一個排程往後延
    Snooze,
    /// 關閉
    Dismiss,
}

/// `manifest.toml` `[notifications]` 區段（選用；沒有這一段時都是一般通知）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ManifestNotificationsSection {
    /// 呈現方式；`alarm` 只開放給官方小工具
    #[serde(default)]
    pub style: NotificationStyle,
    /// 通知上的按鈕
    #[serde(default)]
    pub actions: Vec<AlarmButton>,
    /// 稍後提醒的分鐘數取自哪一個設定
    #[serde(default)]
    pub snooze_setting: String,
    /// 聲音（`alarm`、`chime`、`silent`）取自哪一個設定
    #[serde(default)]
    pub sound_setting: String,
    /// 玩全螢幕遊戲時不響（`true`／`false`）取自哪一個設定；沒有填時照常響
    #[serde(default)]
    pub games_setting: String,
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
    /// 該小工具專屬的獨立設定選項 Schema（`[[config]]`）
    #[serde(default)]
    pub config: Vec<WidgetConfigField>,
    /// 該小工具專屬的管理中心快捷動作（`[[actions]]`）
    #[serde(default)]
    pub actions: Vec<WidgetActionDecl>,
    /// 通知的呈現方式（`[notifications]`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notifications: Option<ManifestNotificationsSection>,
    /// 倉庫預覽圖用的設定值（`[preview.<樣式>]`，`[preview.all]` 套用到全部樣式）。
    /// 只影響 `wgt preview` 產生的圖片，不影響安裝後的小工具（見 `store_listing`）
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub preview: BTreeMap<String, BTreeMap<String, String>>,
}

impl ManifestPermissionsSection {
    /// 驗證 `[permissions]`：遙測頻道與宿主動作必須是已知名稱、網域格式正確，
    /// `open_uri_domains` 需搭配 `open_uri = true`。
    ///
    /// # Errors
    /// 任一項目不合法時回傳 [`ManifestError::Validation`]。
    pub fn validate(&self) -> Result<(), ManifestError> {
        for channel in &self.telemetry {
            if !is_known_telemetry_channel(channel) {
                return Err(ManifestError::Validation(format!(
                    "unknown telemetry permission channel: '{channel}'"
                )));
            }
        }
        for name in &self.host_actions {
            if !host_actions::is_known_host_action_permission(name) {
                return Err(ManifestError::Validation(format!(
                    "unknown host_actions permission: '{name}'"
                )));
            }
        }
        for domain in &self.network_http {
            let trimmed = domain.trim();
            if trimmed.is_empty() || trimmed.contains("://") || trimmed.contains('/') {
                return Err(ManifestError::Validation(format!(
                    "network_http whitelist entry must be bare domain name, got '{domain}'"
                )));
            }
        }
        if let Some(usage) = &self.notifications_usage {
            if !self.notifications {
                return Err(ManifestError::Validation(
                    "notifications_usage requires notifications = true".to_string(),
                ));
            }
            check_display_text(
                "permissions.notifications_usage",
                usage,
                MAX_NOTIFICATIONS_USAGE_CHARS,
            )?;
            // 看不見的字元（零寬、標籤字元等）可讓說明在管理中心看起來與實際內容不同
            if usage.chars().any(notify_policy::is_stripped) {
                return Err(ManifestError::Validation(
                    "permissions.notifications_usage must not contain invisible characters"
                        .to_string(),
                ));
            }
        }
        if !self.open_uri_domains.is_empty() && !self.open_uri {
            return Err(ManifestError::Validation(
                "open_uri_domains requires open_uri = true".to_string(),
            ));
        }
        for pattern in &self.open_uri_domains {
            if !host_actions::is_valid_link_domain_pattern(pattern) {
                return Err(ManifestError::Validation(format!(
                    "open_uri_domains entry must be a domain like 'example.com' or '*.example.com' \
                     (ASCII; use the xn-- form for international names), got '{pattern}'"
                )));
            }
        }
        Ok(())
    }
}

impl WidgetManifest {
    /// 從 `manifest.toml` 字串解析並執行嚴格強型別與權限註冊表驗證。
    ///
    /// # Errors
    /// TOML 格式無效、SemVer 格式無效、未知遙測頻道或欄位違規時回傳 [`ManifestError`]。
    pub fn from_toml_str(input: &str) -> Result<Self, ManifestError> {
        let manifest: Self = toml::from_str(input)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// 檢查 Manifest 欄位合法性。
    ///
    /// # Errors
    /// 若 `id` 格式錯誤、尺寸清單為空、預設尺寸不在清單內、更新間隔過短或宣告未知遙測頻道時回傳錯誤。
    pub fn validate(&self) -> Result<(), ManifestError> {
        // ID 會成為套件、設定、資料與權杖的檔名：Windows 檔案系統不分大小寫、會去掉路徑段尾端的點，
        // 且把 `con`／`nul` 等段名當成裝置，因此每段必須以英數字開頭結尾、只允許小寫（見 [`widget_id`]），
        // 避免兩個不同的 ID 寫進同一個資料夾
        let id = self.widget.id.as_str();
        if let Err(reason) = widget_id::check_widget_id(id) {
            return Err(ManifestError::Validation(format!(
                "widget.id must be lowercase reverse-domain ASCII like com.example.clock, but {}; got '{id}'",
                reason.describe()
            )));
        }
        check_display_text("widget.name", &self.widget.name, MAX_WIDGET_NAME_CHARS)?;
        check_display_text(
            "widget.author",
            &self.widget.author,
            MAX_WIDGET_AUTHOR_CHARS,
        )?;
        check_display_text(
            "widget.description",
            &self.widget.description,
            MAX_WIDGET_DESCRIPTION_CHARS,
        )?;
        check_display_text(
            "widget.category",
            &self.widget.category,
            MAX_CATEGORY_NAME_CHARS,
        )?;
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
        self.permissions.validate()?;
        for field in &self.config {
            let key = field.key.trim();
            if key.is_empty()
                || key
                    .bytes()
                    .any(|b| !(b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
            {
                return Err(ManifestError::Validation(format!(
                    "config field key must be ASCII identifier, got '{}'",
                    field.key
                )));
            }
            if field.field_type == ConfigFieldType::Choice && field.options.is_empty() {
                return Err(ManifestError::Validation(format!(
                    "choice config field '{}' must declare at least one option",
                    field.key
                )));
            }
            field.check_presentation()?;
            if field.menu && field.field_type != ConfigFieldType::Choice {
                return Err(ManifestError::Validation(format!(
                    "config field '{}' has menu = true but only type \"choice\" can be listed in the card menu",
                    field.key
                )));
            }
            self.check_options_from(field)?;
            self.check_option_details(field)?;
            config_list::check_declaration(field, &self.config)?;
            if !field.group.is_empty() {
                check_display_text("config.group", &field.group, MAX_CONFIG_GROUP_CHARS)?;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        widget_config::check_config_visibility(&self.config)?;
        self.check_telemetry_by_mode()?;
        self.check_notifications()?;
        #[cfg(not(target_arch = "wasm32"))]
        store_listing::check_preview(self)?;
        let (family, variant) = (self.widget.family.trim(), self.widget.variant.trim());
        if family.is_empty() != variant.is_empty() {
            return Err(ManifestError::Validation(
                "widget.family and widget.variant must be declared together".to_string(),
            ));
        }
        if !family.is_empty() {
            family::migration::check_manifest_family(self).map_err(ManifestError::Validation)?;
        }
        self.check_actions()
    }

    /// 是否以鬧鐘的方式響（宿主回報結果、不受連發限制）。
    #[must_use]
    pub fn rings_like_an_alarm(&self) -> bool {
        self.notifications
            .as_ref()
            .is_some_and(|n| n.style == NotificationStyle::Alarm)
    }

    /// 檢查 `[notifications]`：需要通知權限、鬧鐘只開放給官方小工具、引用的設定要存在。
    fn check_notifications(&self) -> Result<(), ManifestError> {
        let Some(section) = &self.notifications else {
            return Ok(());
        };
        if !self.permissions.notifications {
            return Err(ManifestError::Validation(
                "[notifications] requires permissions.notifications = true".to_string(),
            ));
        }
        if section.style == NotificationStyle::Alarm
            && !self.widget.id.starts_with(consent::OFFICIAL_ID_PREFIX)
        {
            return Err(ManifestError::Validation(
                "notifications.style = \"alarm\" is only available to official widgets".to_string(),
            ));
        }
        for key in [
            &section.snooze_setting,
            &section.sound_setting,
            &section.games_setting,
        ] {
            if !key.is_empty() && !self.config.iter().any(|f| f.key == *key) {
                return Err(ManifestError::Validation(format!(
                    "[notifications] refers to undeclared config key '{key}'"
                )));
            }
        }
        Ok(())
    }

    /// 檢查 `[[actions]]`：文字長度、顯示條件與引用的設定。
    fn check_actions(&self) -> Result<(), ManifestError> {
        for action in &self.actions {
            check_display_text(
                "actions.button_label",
                &action.button_label,
                MAX_ACTION_BUTTON_LABEL_CHARS,
            )?;
            check_display_text(
                "actions.prompt_confirm",
                &action.prompt_confirm,
                MAX_ACTION_BUTTON_LABEL_CHARS,
            )?;
            check_display_text(
                "actions.prompt_placeholder",
                &action.prompt_placeholder,
                MAX_PROMPT_TEXT_CHARS,
            )?;
            if action.menu && action.label.trim().is_empty() {
                return Err(ManifestError::Validation(format!(
                    "action '{}' has menu = true but no label",
                    action.id
                )));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(cond) = &action.visible_when {
                widget_config::check_visibility_condition(
                    &self.config,
                    &format!("action '{}'", action.id),
                    cond,
                )?;
            }
            let mirrored = action.mirrors_setting.trim();
            if !mirrored.is_empty() && !self.config.iter().any(|f| f.key.trim() == mirrored) {
                return Err(ManifestError::Validation(format!(
                    "action '{}' mirrors_setting '{}' is not a declared config key",
                    action.id, action.mirrors_setting
                )));
            }
        }
        Ok(())
    }

    /// 目前設定下「立即更新」的動作 ID（`[[actions]]` 中 `refresh = true` 且 `visible_when` 成立的
    /// 第一個）；沒有時為 `None`。雲端待辦還沒有連結帳號時也是 `None`：沒有東西可以更新。
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn refresh_action(&self, values: &BTreeMap<String, String>) -> Option<&str> {
        let syncs_todo = self
            .permissions
            .host_actions
            .iter()
            .any(|name| name == host_actions::PERM_TODO_SYNC);
        let linked = values
            .get(todo_wire::ACCOUNTS_KEY)
            .is_some_and(|wire| todo_wire::any_linked(wire));
        if syncs_todo && !linked {
            return None;
        }
        self.actions
            .iter()
            .find(|action| {
                action.refresh
                    && widget_config::is_condition_met(
                        &self.config,
                        values,
                        action.visible_when.as_ref(),
                    )
            })
            .map(|action| action.id.as_str())
    }

    /// 右鍵選單要列出的動作：`menu = true` 且 `visible_when` 成立，依宣告順序，最多
    /// [`MAX_MENU_ACTIONS`] 個。`refresh` 動作已經是選單上的「立即更新」，不重複列出。
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn menu_actions(&self, values: &BTreeMap<String, String>) -> Vec<&WidgetActionDecl> {
        self.actions
            .iter()
            .filter(|a| {
                a.menu
                    && !a.refresh
                    && widget_config::is_condition_met(
                        &self.config,
                        values,
                        a.visible_when.as_ref(),
                    )
            })
            .take(MAX_MENU_ACTIONS)
            .collect()
    }

    /// 右鍵選單要列成子選單的設定：`menu = true` 的 `choice` 且目前可見，最多 [`MAX_MENU_SETTINGS`] 個。
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn menu_settings(&self, values: &BTreeMap<String, String>) -> Vec<&WidgetConfigField> {
        self.config
            .iter()
            .filter(|f| {
                f.menu
                    && f.field_type == ConfigFieldType::Choice
                    && widget_config::is_config_field_visible(&self.config, values, f)
            })
            .take(MAX_MENU_SETTINGS)
            .collect()
    }

    /// 小工具宣告的 WIT 介面版本（省略時為 [`LEGACY_WIT_VERSION`]）。
    #[must_use]
    pub fn effective_wit_version(&self) -> Version {
        self.widget
            .wit_version
            .clone()
            .unwrap_or(LEGACY_WIT_VERSION)
    }

    /// 以指定的宿主版本與 WIT 版本檢查此套件能否安裝與載入。
    ///
    /// # Errors
    /// `min_host_version` 高於宿主版本，或 WIT 介面版本不相容時回傳 [`CompatibilityError`]。
    pub fn check_compatibility_with(
        &self,
        host: &Version,
        host_wit: &Version,
    ) -> Result<(), CompatibilityError> {
        // 只比較 major.minor.patch：宿主的預發行版（如 0.2.0-rc.1）可以載入要求 0.2.0 的套件
        let host_core = Version::new(host.major, host.minor, host.patch);
        if self.widget.min_host_version > host_core {
            return Err(CompatibilityError::HostTooOld {
                id: self.widget.id.clone(),
                required: self.widget.min_host_version.clone(),
                host: host.clone(),
            });
        }
        let widget_wit = self.effective_wit_version();
        if !is_wit_version_compatible(&widget_wit, host_wit) {
            return Err(CompatibilityError::WitIncompatible {
                id: self.widget.id.clone(),
                widget_wit,
                host_wit: host_wit.clone(),
            });
        }
        Ok(())
    }

    /// 以目前宿主（[`HOST_VERSION`] 與 [`host_wit_version`]）檢查此套件能否安裝與載入。
    ///
    /// # Errors
    /// 見 [`Self::check_compatibility_with`]。
    pub fn check_host_compatibility(&self) -> Result<(), CompatibilityError> {
        self.check_compatibility_with(&host_version(), &host_wit_version())
    }

    /// `options_from` 只能用在下拉選單，而且要有讀取那項資料的權限。
    fn check_options_from(&self, field: &WidgetConfigField) -> Result<(), ManifestError> {
        if field.options_from.is_empty() {
            return Ok(());
        }
        if field.field_type != ConfigFieldType::Choice
            || field.effective_presentation() != ConfigPresentation::Dropdown
        {
            return Err(ManifestError::Validation(format!(
                "config field '{}': options_from requires a dropdown choice",
                field.key
            )));
        }
        let permission = host_options::POWER_DEVICES_PERMISSION;
        if field.options_from == host_options::POWER_DEVICES
            && !self.permissions.telemetry.iter().any(|t| t == permission)
        {
            return Err(ManifestError::Validation(format!(
                "config field '{}': options_from requires the '{permission}' telemetry permission",
                field.key
            )));
        }
        Ok(())
    }

    /// 選項的說明可以顯示；`same_at` 只列支援的尺寸，排在最前面的選項每個尺寸都列得出來，其他的至少有一個尺寸。
    fn check_option_details(&self, field: &WidgetConfigField) -> Result<(), ManifestError> {
        let first = field.options.iter().position(|option| !option.legacy);
        for (i, option) in field.options.iter().enumerate() {
            if !option.description.is_empty() {
                check_display_text(
                    "config.options.description",
                    &option.description,
                    MAX_WIDGET_DESCRIPTION_CHARS,
                )?;
            }
            let known = option
                .same_at
                .iter()
                .all(|size| self.widget.sizes.contains(size));
            // 每個尺寸都標成相同的話，小工具庫就完全找不到這個選項
            let hidden = (self.widget.sizes.iter()).all(|size| option.same_at.contains(size));
            if !known || hidden || (Some(i) == first && !option.same_at.is_empty()) {
                return Err(ManifestError::Validation(format!(
                    "config field '{}': option '{}' has an invalid same_at",
                    field.key, option.value
                )));
            }
        }
        Ok(())
    }

    /// `[permissions.telemetry_by_mode]` 的鍵必須是 `mode` 的選項，頻道必須已在 `telemetry` 宣告。
    fn check_telemetry_by_mode(&self) -> Result<(), ManifestError> {
        let modes = self
            .config
            .iter()
            .find(|f| f.key == family::registry::MODE_CONFIG_KEY)
            .map_or(&[][..], |f| f.options.as_slice());
        for (mode, channels) in &self.permissions.telemetry_by_mode {
            if !modes.iter().any(|o| o.value == *mode) {
                return Err(ManifestError::Validation(format!(
                    "permissions.telemetry_by_mode: '{mode}' is not an option of config 'mode'"
                )));
            }
            if let Some(extra) = channels
                .iter()
                .find(|c| !self.permissions.telemetry.contains(c))
            {
                return Err(ManifestError::Validation(format!(
                    "permissions.telemetry_by_mode.{mode}: '{extra}' is not declared in permissions.telemetry"
                )));
            }
        }
        for (mode, channels) in &self.permissions.telemetry_hidden_at {
            if !modes.iter().any(|o| o.value == *mode) {
                return Err(ManifestError::Validation(format!(
                    "permissions.telemetry_hidden_at: '{mode}' is not an option of config 'mode'"
                )));
            }
            for (channel, sizes) in channels {
                if !self.permissions.telemetry.contains(channel) {
                    return Err(ManifestError::Validation(format!(
                        "permissions.telemetry_hidden_at.{mode}: '{channel}' is not declared in permissions.telemetry"
                    )));
                }
                if let Some(size) = sizes.iter().find(|s| !self.widget.sizes.contains(s)) {
                    return Err(ManifestError::Validation(format!(
                        "permissions.telemetry_hidden_at.{mode}.\"{channel}\": {size:?} is not in widget.sizes"
                    )));
                }
            }
        }
        for (channel, when) in &self.permissions.telemetry_when {
            if !self.permissions.telemetry.contains(channel) {
                return Err(ManifestError::Validation(format!(
                    "permissions.telemetry_when: '{channel}' is not declared in permissions.telemetry"
                )));
            }
            let known = self.config.iter().find(|f| f.key == when.key);
            let options = known.map_or(&[][..], |f| f.options.as_slice());
            let mut wanted = when
                .any_of
                .iter()
                .chain(Some(&when.equals))
                .filter(|v| !v.is_empty())
                .peekable();
            if wanted.peek().is_none() || !wanted.all(|v| options.iter().any(|o| o.value == *v)) {
                return Err(ManifestError::Validation(format!(
                    "permissions.telemetry_when.\"{channel}\": '{}' has no such option",
                    when.key
                )));
            }
        }
        Ok(())
    }

    /// 頻道的設定條件（[`ManifestPermissionsSection::telemetry_when`]）現在是否成立；沒有條件時一律成立。
    fn telemetry_wanted(&self, channel: &str, values: &BTreeMap<String, String>) -> bool {
        let Some(when) = self.permissions.telemetry_when.get(channel) else {
            return true;
        };
        let value = values.get(&when.key).map(String::as_str).or_else(|| {
            let field = self.config.iter().find(|f| f.key == when.key)?;
            Some(field.default.as_str())
        });
        value.is_some_and(|v| v == when.equals || when.any_of.iter().any(|o| o == v))
    }

    /// 以目前設定值實際需要採集的遙測頻道（見 [`ManifestPermissionsSection::telemetry_by_mode`]）。
    #[must_use]
    pub fn active_telemetry(&self, values: &BTreeMap<String, String>) -> &[String] {
        self.active_mode(values)
            .and_then(|mode| self.permissions.telemetry_by_mode.get(mode))
            .unwrap_or(&self.permissions.telemetry)
    }

    /// 以目前設定值與卡片尺寸真正會顯示的遙測頻道
    /// （見 [`ManifestPermissionsSection::telemetry_hidden_at`]）。
    pub fn shown_telemetry<'a>(
        &'a self,
        values: &'a BTreeMap<String, String>,
        size: WidgetSize,
    ) -> impl Iterator<Item = &'a String> + use<'a> {
        let hidden = self
            .active_mode(values)
            .and_then(|mode| self.permissions.telemetry_hidden_at.get(mode));
        self.active_telemetry(values).iter().filter(move |channel| {
            !hidden
                .and_then(|channels| channels.get(*channel))
                .is_some_and(|sizes| sizes.contains(&size))
                && self.telemetry_wanted(channel, values)
        })
    }

    /// 目前的 `mode`（還沒有設定時為它的預設值；沒有模式的小工具為 `None`）。
    fn active_mode<'a>(&'a self, values: &'a BTreeMap<String, String>) -> Option<&'a String> {
        let key = family::registry::MODE_CONFIG_KEY;
        values.get(key).or_else(|| {
            self.config
                .iter()
                .find(|f| f.key == key)
                .map(|f| &f.default)
        })
    }

    /// 檢查此小工具是否宣告了指定的遙測權限。
    #[must_use]
    pub fn has_telemetry_permission(&self, channel: &str) -> bool {
        self.permissions.telemetry.iter().any(|p| p == channel)
    }

    /// 依 `[[config]]` 宣告產出該小工具的預設設定鍵值對。
    #[must_use]
    pub fn default_config_map(&self) -> BTreeMap<String, String> {
        self.config
            .iter()
            .map(|f| (f.key.clone(), f.default.clone()))
            .collect()
    }

    /// 解析 `widget.accent_color`（如 `"#0A84FF"`）為 [`ColorRgba`]，格式缺省或無效時回退 Apple Blue。
    #[must_use]
    pub fn accent_rgba(&self) -> ColorRgba {
        parse_hex_rgb(&self.widget.accent_color).unwrap_or(ColorRgba::new(0.16, 0.59, 1.0, 1.0))
    }
}

/// `widget.name` 的長度上限（字元）。同意視窗是系統訊息框，過長的名稱會把權限清單擠出畫面。
pub(crate) const MAX_WIDGET_NAME_CHARS: usize = 64;
/// `widget.author` 的長度上限（字元）。
const MAX_WIDGET_AUTHOR_CHARS: usize = 64;
/// `widget.description` 的長度上限（字元）。
pub(crate) const MAX_WIDGET_DESCRIPTION_CHARS: usize = 200;
/// `permissions.notifications_usage` 的長度上限（字元）：管理中心「通知」群組一列的說明。
pub const MAX_NOTIFICATIONS_USAGE_CHARS: usize = 40;

/// 會改變文字顯示方向、可用來偽裝同意視窗或類別名稱內容的 Unicode 雙向控制字元。
pub(crate) fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// 檢查顯示在同意視窗與管理中心的文字欄位：長度上限與不得含控制字元（含換行）。
pub(crate) fn check_display_text(
    field: &str,
    value: &str,
    max_chars: usize,
) -> Result<(), ManifestError> {
    let count = value.chars().count();
    if count > max_chars {
        return Err(ManifestError::Validation(format!(
            "{field} must be at most {max_chars} characters, got {count}"
        )));
    }
    if value.chars().any(|c| c.is_control() || is_bidi_control(c)) {
        return Err(ManifestError::Validation(format!(
            "{field} must not contain control characters or line breaks"
        )));
    }
    Ok(())
}

fn parse_hex_rgb(raw: &str) -> Option<ColorRgba> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(ColorRgba::new(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        1.0,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_with_widget_fields(id: &str, extra: &str) -> Result<WidgetManifest, ManifestError> {
        WidgetManifest::from_toml_str(&format!(
            "[widget]\nid = \"{id}\"\nname = \"N\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n{extra}\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n"
        ))
    }

    #[test]
    fn widget_id_must_be_lowercase() {
        assert!(manifest_with_widget_fields("com.example.ok-1_x", "").is_ok());
        for bad in [
            "Com.Example.X",
            "com.example.Clock",
            "COM.DESKKIT.CALENDAR",
            " com.example.x",
            "com.example.x ",
            "com.example/x",
            "noreversedomain",
            "",
            // Win32 會把這些當成另一個 ID 的資料夾或裝置
            "a.b.",
            ".a.b",
            "a..b",
            "a.-b",
            "con.x",
        ] {
            let err = manifest_with_widget_fields(bad, "").expect_err(bad);
            assert!(err.to_string().contains("widget.id"), "{bad}: {err}");
        }
    }

    #[test]
    fn actions_mirroring_a_setting_are_hidden_and_must_name_a_config_key() {
        let manifest = |mirrors: &str| {
            WidgetManifest::from_toml_str(&format!(
                "[widget]\nid = \"com.example.x\"\nname = \"N\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n\n[[config]]\nkey = \"display_style\"\nlabel = \"顯示風格\"\ntype = \"choice\"\ndefault = \"a\"\noptions = [{{ value = \"a\", label = \"A\" }}]\n\n[[actions]]\nid = \"cycle_style\"\nlabel = \"切換顯示風格\"\nmirrors_setting = \"{mirrors}\"\n\n[[actions]]\nid = \"refresh\"\nlabel = \"立即更新\""
            ))
        };
        let parsed = manifest("display_style").expect("valid");
        let shown: Vec<&str> = parsed
            .actions
            .iter()
            .filter(|a| a.shown_in_manager())
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(shown, vec!["refresh"]);
        let err = manifest("no_such_key").expect_err("unknown key");
        assert!(err.to_string().contains("mirrors_setting"));
    }

    #[test]
    fn action_button_label_defaults_and_is_length_limited() {
        let with_actions = |actions: &str| {
            WidgetManifest::from_toml_str(&format!(
                "[widget]\nid = \"com.example.x\"\nname = \"N\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n\n{actions}"
            ))
        };
        let parsed = with_actions(
            "[[actions]]\nid = \"a\"\nlabel = \"A\"\n\n[[actions]]\nid = \"b\"\nlabel = \"B\"\nbutton_label = \"登入\"\n\n[[actions]]\nid = \"c\"\nlabel = \"C\"\nbutton_label = \"  \"",
        )
        .expect("valid actions");
        let labels: Vec<&str> = parsed
            .actions
            .iter()
            .map(WidgetActionDecl::effective_button_label)
            .collect();
        assert_eq!(
            labels,
            [
                DEFAULT_ACTION_BUTTON_LABEL,
                "登入",
                DEFAULT_ACTION_BUTTON_LABEL
            ]
        );
        let too_long = with_actions(&format!(
            "[[actions]]\nid = \"a\"\nlabel = \"A\"\nbutton_label = \"{}\"",
            "長".repeat(MAX_ACTION_BUTTON_LABEL_CHARS + 1)
        ));
        assert!(
            too_long
                .expect_err("label too long")
                .to_string()
                .contains("actions.button_label")
        );
    }

    #[test]
    fn display_fields_are_length_limited_and_single_line() {
        // 上限內（以字元計，中文一字算一字）
        let name64 = "名".repeat(MAX_WIDGET_NAME_CHARS);
        let ok = format!(
            "author = \"{}\"\ndescription = \"{}\"",
            "a".repeat(MAX_WIDGET_AUTHOR_CHARS),
            "說".repeat(MAX_WIDGET_DESCRIPTION_CHARS)
        );
        assert!(manifest_with_widget_fields("com.example.ok", &ok).is_ok());
        let long_name = WidgetManifest::from_toml_str(&format!(
            "[widget]\nid = \"com.example.x\"\nname = \"{name64}名\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n"
        ));
        assert!(
            long_name
                .expect_err("name too long")
                .to_string()
                .contains("widget.name")
        );
        for (extra, field) in [
            (
                format!("author = \"{}\"", "a".repeat(MAX_WIDGET_AUTHOR_CHARS + 1)),
                "widget.author",
            ),
            (
                format!(
                    "description = \"{}\"",
                    "d".repeat(MAX_WIDGET_DESCRIPTION_CHARS + 1)
                ),
                "widget.description",
            ),
            ("author = \"Evil\\nCorp\"".to_string(), "widget.author"),
            (
                "description = \"a\\u0007b\"".to_string(),
                "widget.description",
            ),
            (
                "author = \"abc\\u202Efdp.exe\"".to_string(),
                "widget.author",
            ),
        ] {
            let err = manifest_with_widget_fields("com.example.x", &extra).expect_err(&extra);
            assert!(err.to_string().contains(field), "{extra}: {err}");
        }
        let multiline_name = WidgetManifest::from_toml_str(
            "[widget]\nid = \"com.example.x\"\nname = \"A\\r\\nB\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n",
        );
        assert!(multiline_name.is_err());
    }

    #[test]
    fn all_official_manifests_pass_validation() {
        let widgets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../widgets");
        let mut checked = 0;
        for entry in std::fs::read_dir(&widgets).expect("widgets dir").flatten() {
            let path = entry.path().join("manifest.toml");
            if !path.is_file() {
                continue;
            }
            let raw = std::fs::read_to_string(&path).expect("read manifest");
            let parsed = WidgetManifest::from_toml_str(&raw);
            assert!(
                parsed.is_ok(),
                "{}: {:?}",
                path.display(),
                parsed.as_ref().err()
            );
            if let Ok(manifest) = parsed {
                assert!(manifest.widget.id.starts_with("com.deskkit."));
            }
            checked += 1;
        }
        assert_eq!(checked, 16);
    }

    #[test]
    fn telemetry_follows_the_active_mode() {
        let manifest = |by_mode: &str| {
            WidgetManifest::from_toml_str(&format!(
                "[widget]\nid = \"com.example.x\"\nname = \"X\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\ntelemetry = [\"cpu.utility\", \"disk.space\"]\n\n[permissions.telemetry_by_mode]\n{by_mode}\n\n[refresh]\nmode = \"telemetry_push\"\npreferred_interval_ms = 1000\n\n[[config]]\nkey = \"mode\"\nlabel = \"模式\"\ntype = \"choice\"\ndefault = \"disk\"\noptions = [{{ value = \"disk\", label = \"D\" }}, {{ value = \"all\", label = \"A\", legacy = true }}]\n"
            ))
        };
        let parsed = manifest("disk = [\"disk.space\"]").expect("valid");
        assert!(parsed.config[0].options[1].legacy);
        let with = |mode: &str| BTreeMap::from([("mode".to_string(), mode.to_string())]);
        assert_eq!(parsed.active_telemetry(&BTreeMap::new()), ["disk.space"]);
        assert_eq!(parsed.active_telemetry(&with("disk")), ["disk.space"]);
        assert_eq!(parsed.active_telemetry(&with("all")).len(), 2);
        assert!(manifest("other = []").is_err());
        assert!(manifest("disk = [\"cpu.cores\"]").is_err());

        // 這個尺寸看不到的頻道不採集；其他模式不受影響
        let hidden = |table: &str| {
            manifest(&format!(
                "disk = [\"disk.space\"]\n\n[permissions.telemetry_hidden_at.{table}"
            ))
        };
        let parsed = hidden("all]\n\"cpu.utility\" = [\"small_2x2\"]").expect("valid");
        let shown = |mode: &str, size| -> Vec<String> {
            let values = with(mode);
            let found = parsed.shown_telemetry(&values, size);
            found.cloned().collect()
        };
        assert_eq!(shown("all", WidgetSize::Small2x2), ["disk.space"]);
        assert_eq!(shown("all", WidgetSize::Large4x4).len(), 2);
        assert_eq!(shown("disk", WidgetSize::Small2x2), ["disk.space"]);
        assert!(parsed.has_telemetry_permission("cpu.utility"));
        for wrong in [
            "other]\n\"cpu.utility\" = [\"small_2x2\"]",
            "all]\n\"cpu.cores\" = [\"small_2x2\"]",
            "all]\n\"cpu.utility\" = [\"large_4x4\"]",
        ] {
            assert!(hidden(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_channel_can_depend_on_a_setting() {
        let manifest = |when: &str| {
            WidgetManifest::from_toml_str(&format!(
                "[widget]\nid = \"com.example.x\"\nname = \"X\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\ntelemetry = [\"cpu.utility\", \"disk.space\"]\n\n[permissions.telemetry_when.{when}\n\n[refresh]\nmode = \"telemetry_push\"\npreferred_interval_ms = 1000\n\n[[config]]\nkey = \"look\"\nlabel = \"風格\"\ntype = \"choice\"\ndefault = \"a\"\noptions = [{{ value = \"a\", label = \"A\" }}, {{ value = \"b\", label = \"B\" }}]\n"
            ))
        };
        let parsed = manifest("\"disk.space\"]\nkey = \"look\"\nequals = \"b\"").expect("valid");
        let shown = |values: &BTreeMap<String, String>| {
            parsed.shown_telemetry(values, WidgetSize::Small2x2).count()
        };
        let look = |value: &str| BTreeMap::from([("look".to_string(), value.to_string())]);
        // 還沒存過設定時以預設值判斷
        assert_eq!(shown(&BTreeMap::new()), 1);
        assert_eq!(shown(&look("a")), 1);
        assert_eq!(shown(&look("b")), 2);
        for wrong in [
            "\"disk.space\"]\nkey = \"look\"\nequals = \"c\"",
            "\"disk.space\"]\nkey = \"other\"\nequals = \"b\"",
            "\"cpu.cores\"]\nkey = \"look\"\nequals = \"b\"",
        ] {
            assert!(manifest(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn grid_dip_constants_match_standard_widget_sizes() {
        assert_eq!(WidgetSize::Small2x2.dip_dimensions(), (160.0, 160.0));
        assert_eq!(WidgetSize::Medium4x2.dip_dimensions(), (336.0, 160.0));
        assert_eq!(WidgetSize::Large4x4.dip_dimensions(), (336.0, 336.0));
        assert_eq!(WidgetSize::XLarge6x4.dip_dimensions(), (512.0, 336.0));
        assert_eq!(WidgetSize::Narrow1x2.dip_dimensions(), (72.0, 160.0));
        assert_eq!(WidgetSize::Short2x1.dip_dimensions(), (160.0, 72.0));
        assert_eq!(WidgetSize::Tall2x4.dip_dimensions(), (160.0, 336.0));
        assert_eq!(WidgetSize::Narrow1x2.content_dimensions(), (52.0, 140.0));
        assert_eq!(WidgetSize::Tall2x4.content_dimensions(), (128.0, 304.0));
        for size in WidgetSize::ALL {
            let (cols, rows) = size.grid_span();
            assert_eq!(size.short_label(), format!("{cols}×{rows}"));
            assert!(size.display_name().ends_with(size.short_label()));
        }
    }

    #[test]
    fn nearest_size_compares_shapes() {
        use WidgetSize::{Large4x4, Medium4x2, Narrow1x2, Short2x1, Small2x2, Tall2x4, XLarge6x4};
        let old = [Large4x4, Small2x2, XLarge6x4, Medium4x2];
        assert_eq!(Narrow1x2.nearest_in(&old), Some(Small2x2));
        assert_eq!(Short2x1.nearest_in(&old), Some(Small2x2));
        assert_eq!(Tall2x4.nearest_in(&old), Some(Small2x2));
        // 直的找直的，橫的找橫的
        assert_eq!(Tall2x4.nearest_in(&[Medium4x2, Large4x4]), Some(Large4x4));
        assert_eq!(
            Medium4x2.nearest_in(&[Tall2x4, Small2x2, XLarge6x4]),
            Some(Small2x2)
        );
        for size in WidgetSize::ALL {
            assert_eq!(size.nearest_in(&WidgetSize::ALL), Some(size));
            assert_eq!(size.nearest_in(&[]), None);
        }
    }

    #[test]
    fn ring_buffer_iterates_in_order_without_allocation() {
        let mut rb = RingBuffer::<u32, 3>::new();
        assert!(rb.is_empty());
        rb.push(10);
        rb.push(20);
        rb.push(30);
        rb.push(40);
        assert_eq!(rb.len(), 3);
        let collected: Vec<u32> = rb.iter().collect();
        assert_eq!(collected, vec![20, 30, 40]);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn parses_valid_manifest_and_masks_telemetry() {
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
        assert_eq!(m.refresh.mode, RefreshMode::TelemetryPush);
        assert_eq!(m.permissions.filesystem, FilesystemPermission::None);

        let full = MaskedTelemetryBatch {
            timestamp_ms: 1234,
            cpu: Some(CpuSnapshot {
                total_utility_pct: 42.0,
                frequency_mhz: 3600,
                logical_cores: 16,
            }),
            memory: Some(MemorySnapshot {
                used_bytes: 8_000,
                total_bytes: 16_000,
                available_bytes: 8_000,
                used_pct: 50.0,
            }),
            network: Some(NetworkSnapshot {
                interface_name: "Wi-Fi".to_string(),
                is_connected: true,
                rx_bytes_per_sec: 1000,
                tx_bytes_per_sec: 500,
                wifi_ssid: Some("HomeWiFi".to_string()),
                wifi_signal_pct: Some(90),
                latency_ms: Some(12.5),
                local_ipv4: Some("192.168.1.10".to_string()),
            }),
            battery: Some(BatterySnapshot {
                percent: Some(85),
                ac_powered: true,
                battery_saver: false,
                remaining_secs: None,
                ..BatterySnapshot::default()
            }),
            disk: Some(DiskSnapshot {
                volumes: vec![DiskVolumeSnapshot {
                    mount: "C:\\".to_string(),
                    used_bytes: 100_000,
                    total_bytes: 200_000,
                    free_bytes: 100_000,
                    used_pct: 50.0,
                }],
            }),
            audio: Some(AudioSnapshot {
                volume_pct: 65,
                muted: false,
            }),
            system: Some(SystemSnapshot { uptime_secs: 3600 }),
            wireless_devices: Some(vec![WirelessDeviceBattery {
                name: "MX Master 3S".to_string(),
                kind: WirelessDeviceKind::Mouse,
                percent: 82,
                charging: false,
                protocol: "Bluetooth".to_string(),
                details: None,
            }]),
            gpu: Some(GpuSnapshot {
                utilization_pct: 33.0,
                vram_used_bytes: 2_000,
                vram_total_bytes: 8_000,
                adapter_name: "RTX 4070".to_string(),
            }),
            media: Some(MediaSnapshot {
                title: "Midnight City".to_string(),
                artist: "M83".to_string(),
                album: String::new(),
                source_app: "Spotify".to_string(),
                is_playing: true,
                position_secs: 40,
                duration_secs: 240,
            }),
            media_timeline: Some(media_timeline::MediaTimeline::default()),
        };

        let masked = full.mask_for_manifest(&m);
        assert!(masked.media_timeline.is_none());
        assert!(masked.cpu.is_some());
        assert!(masked.memory.is_some());
        assert!(masked.network.is_none());
        assert!(masked.battery.is_none());
        assert!(masked.disk.is_none());
        assert!(masked.audio.is_none());
        assert!(masked.system.is_none());
        assert!(masked.wireless_devices.is_none());
        assert!(masked.gpu.is_none());
        assert!(masked.media.is_none());
    }

    #[test]
    fn coarse_battery_levels_are_not_shown_as_measured_percentages() {
        let mut dev = WirelessDeviceBattery {
            name: "手把".to_string(),
            percent: 70,
            protocol: "XInput".to_string(),
            details: None,
            ..WirelessDeviceBattery::default()
        };
        // 沒有標記的舊資料一律是精確百分比
        assert_eq!(dev.precision(), BatteryPrecision::Exact);
        assert_eq!((dev.level_text().as_str(), dev.source()), ("70%", "XInput"));
        dev.set_source("DualSense HID", BatteryPrecision::Step);
        assert_eq!(dev.precision(), BatteryPrecision::Step);
        assert_eq!(dev.level_text(), "約 70%");
        assert_eq!(dev.source(), "DualSense HID");
        for (percent, text, ratio) in [
            (10, "低", 1.0 / 3.0),
            (55, "中", 2.0 / 3.0),
            (90, "高", 1.0),
        ] {
            dev.percent = percent;
            dev.set_source("XInput", BatteryPrecision::Level);
            assert_eq!(dev.level_text(), text);
            assert!((dev.level_ratio() - ratio).abs() < 1e-6);
            assert_eq!(dev.source(), "XInput");
        }
        assert_eq!(known_pct(UNKNOWN_PCT), None);
        assert_eq!(known_pct(f32::NAN), None);
        assert_eq!(known_pct(0.0), Some(0.0));
    }

    #[test]
    fn permits_wireless_devices_only_when_declared() {
        let full = MaskedTelemetryBatch {
            timestamp_ms: 2345,
            cpu: Some(CpuSnapshot::default()),
            battery: Some(BatterySnapshot::default()),
            wireless_devices: Some(vec![WirelessDeviceBattery {
                name: "MX Master 3S".to_string(),
                kind: WirelessDeviceKind::Mouse,
                percent: 82,
                charging: false,
                protocol: "Bluetooth".to_string(),
                details: None,
            }]),
            ..MaskedTelemetryBatch::default()
        };

        let wireless_manifest = WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.deskkit.battery"
name = "電池"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[permissions]
telemetry = ["power.battery", "power.wireless_devices"]

[refresh]
mode = "telemetry_push"
preferred_interval_ms = 10000
"#,
        )
        .expect("valid wireless manifest");
        let masked_wireless = full.mask_for_manifest(&wireless_manifest);
        assert!(masked_wireless.battery.is_some());
        assert_eq!(
            masked_wireless.wireless_devices.as_ref().map(Vec::len),
            Some(1)
        );
        assert!(masked_wireless.cpu.is_none());
    }

    #[test]
    fn performance_batch_masks_undeclared_channels() {
        let full = PerformanceBatch {
            cpu_cores: Some(CpuCoresSnapshot {
                cores: vec![CpuCoreSample {
                    utility_pct: 40.0,
                    frequency_mhz: 3600,
                }],
            }),
            processes: Some(ProcessSnapshot::default()),
            disk_io: Some(DiskIoSnapshot::default()),
            gpu_detail: Some(GpuDetailSnapshot::default()),
            memory_detail: Some(MemoryDetailSnapshot::default()),
            thermal_zones: Some(Vec::new()),
        };
        assert!(!full.is_empty());
        let manifest = WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.deskkit.cpu-cores"
name = "處理器核心"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[permissions]
telemetry = ["cpu.cores", "sensors.thermal"]

[refresh]
mode = "telemetry_push"
preferred_interval_ms = 1000
"#,
        )
        .expect("valid manifest");
        let masked = full.mask_for_manifest(&manifest);
        assert!(masked.cpu_cores.is_some());
        assert!(masked.thermal_zones.is_some());
        assert!(masked.processes.is_none());
        assert!(masked.disk_io.is_none());
        assert!(masked.gpu_detail.is_none());
        assert!(masked.memory_detail.is_none());
        assert!(PerformanceBatch::default().is_empty());
    }

    #[test]
    fn rejects_unknown_telemetry_channel_and_bad_semver() {
        let bad_channel = r#"
[widget]
id = "com.deskkit.bad"
name = "Bad"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[permissions]
telemetry = ["cpu.steal_passwords"]

[refresh]
mode = "interval"
preferred_interval_ms = 1000
"#;
        assert!(WidgetManifest::from_toml_str(bad_channel).is_err());

        let bad_semver = r#"
[widget]
id = "com.deskkit.bad"
name = "Bad"
version = "not-a-version"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[refresh]
mode = "interval"
preferred_interval_ms = 1000
"#;
        assert!(WidgetManifest::from_toml_str(bad_semver).is_err());
    }

    #[test]
    fn flattens_ui_tree_to_wit_v2_nodes() {
        let tree = UiNode::VStack {
            gap: 8.0,
            padding: 14.0,
            children: vec![
                UiNode::text("CPU", 14.0, true),
                UiNode::Button {
                    action_id: "toggle".to_string(),
                    label: "切換".to_string(),
                    icon: None,
                },
            ],
        };
        let flat = tree.to_flat_nodes();
        assert_eq!(flat.len(), 3);
        assert_eq!(flat[0].parent, None);
        assert_eq!(flat[1].parent, Some(0));
        assert_eq!(flat[2].parent, Some(0));
    }

    fn versioned_manifest(min_host: &str, wit: Option<&str>) -> WidgetManifest {
        let wit_line = wit
            .map(|w| format!("wit_version = \"{w}\"\n"))
            .unwrap_or_default();
        WidgetManifest::from_toml_str(&format!(
            r#"
[widget]
id = "com.example.versioned"
name = "Versioned"
version = "1.0.0"
min_host_version = "{min_host}"
{wit_line}sizes = ["small_2x2"]
default_size = "small_2x2"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000
"#
        ))
        .expect("valid manifest")
    }

    #[test]
    fn host_wit_version_comes_from_widget_wit() {
        assert_eq!(
            parse_wit_package_version("// c\npackage deskkit:widget@0.2.0;\n"),
            Some(Version::new(0, 2, 0))
        );
        assert_eq!(parse_wit_package_version("interface x {}"), None);
        // 宿主的 WIT 版本必須由 wit/widget.wit 解析得到，不能是預設值的巧合
        assert!(parse_wit_package_version(WIDGET_WIT_SOURCE).is_some());
        assert!(Version::parse(HOST_VERSION).is_ok());
    }

    #[test]
    fn rejects_packages_requiring_newer_host() {
        let host = Version::new(0, 1, 0);
        let wit = Version::new(0, 2, 0);
        assert!(
            versioned_manifest("0.1.0", None)
                .check_compatibility_with(&host, &wit)
                .is_ok()
        );
        let err = versioned_manifest("0.3.0", None)
            .check_compatibility_with(&host, &wit)
            .expect_err("host too old");
        assert!(matches!(err, CompatibilityError::HostTooOld { .. }));
        assert!(err.to_string().contains("requires DeskKit 0.3.0"));
        // 宿主的預發行版可以載入要求同一正式版號的套件
        let rc = Version::parse("0.3.0-rc.1").expect("semver");
        assert!(
            versioned_manifest("0.3.0", None)
                .check_compatibility_with(&rc, &wit)
                .is_ok()
        );
        // 實際宿主版本：要求 99.0.0 的套件一律拒絕
        assert!(
            versioned_manifest("99.0.0", None)
                .check_host_compatibility()
                .is_err()
        );
    }

    #[test]
    fn rejects_incompatible_wit_versions() {
        let host = Version::new(0, 2, 0);
        let host_wit = Version::new(0, 2, 1);
        let ok = |wit: Option<&str>| {
            versioned_manifest("0.1.0", wit)
                .check_compatibility_with(&host, &host_wit)
                .is_ok()
        };
        assert!(ok(None)); // 省略欄位 = 0.2.0
        assert!(ok(Some("0.2.0")));
        assert!(ok(Some("0.2.1")));
        assert!(!ok(Some("0.2.2"))); // 比宿主新
        assert!(!ok(Some("0.1.0"))); // 0.x 次版號不同 = 破壞性變更
        assert!(!ok(Some("0.3.0")));
        assert!(!ok(Some("1.0.0")));
        assert!(is_wit_version_compatible(
            &Version::new(1, 0, 0),
            &Version::new(1, 4, 0)
        ));
        assert!(!is_wit_version_compatible(
            &Version::new(1, 5, 0),
            &Version::new(1, 4, 0)
        ));
    }

    #[test]
    fn wit_0_6_0_host_enforces_minor_version_compatibility() {
        // 寬度鎖定屬性（style-props）把 WIT 升到 0.6.0；0.5.x 與更早的小工具套件皆不相容
        assert_eq!(host_wit_version(), Version::new(0, 6, 0));
        assert!(is_wit_version_compatible(
            &Version::new(0, 6, 0),
            &host_wit_version()
        ));
        assert!(!is_wit_version_compatible(
            &Version::new(0, 5, 0),
            &host_wit_version()
        ));
        assert!(!is_wit_version_compatible(
            &Version::new(0, 4, 0),
            &host_wit_version()
        ));
        assert!(!is_wit_version_compatible(
            &Version::new(0, 3, 0),
            &host_wit_version()
        ));
        assert!(!is_wit_version_compatible(
            &Version::new(0, 2, 1),
            &host_wit_version()
        ));
        assert!(is_wit_version_compatible(
            &Version::new(0, 2, 0),
            &Version::new(0, 2, 1)
        ));
        assert!(!is_wit_version_compatible(
            &Version::new(0, 2, 1),
            &Version::new(0, 2, 0)
        ));
    }

    #[test]
    fn style_widths_are_sanitized() {
        let widths = |width, min, max| {
            let s = StyleProps {
                width_dip: width,
                min_width_dip: min,
                max_width_dip: max,
                flex_grow: 2.0,
                flex_basis_zero: true,
                ..StyleProps::default()
            }
            .with_sanitized_widths();
            // 其他欄位不受影響
            assert!((s.flex_grow - 2.0).abs() < f32::EPSILON && s.flex_basis_zero);
            (s.width_dip, s.min_width_dip, s.max_width_dip)
        };
        assert_eq!(widths(None, None, None), (None, None, None));
        assert_eq!(
            widths(Some(124.0), Some(60.0), Some(200.0)),
            (Some(124.0), Some(60.0), Some(200.0))
        );
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            assert_eq!(
                widths(Some(bad), Some(bad), Some(bad)),
                (None, None, None),
                "{bad}"
            );
        }
        // 最小值大於最大值：以最小值為準
        assert_eq!(
            widths(Some(80.0), Some(100.0), Some(50.0)),
            (Some(100.0), Some(100.0), Some(100.0))
        );
        assert_eq!(widths(Some(300.0), None, Some(90.0)).0, Some(90.0));
        assert_eq!(
            widths(Some(f32::MAX), None, None).0,
            Some(MAX_STYLE_WIDTH_DIP)
        );
    }

    #[test]
    fn only_official_widgets_can_ring_like_an_alarm() {
        let manifest = |id: &str, permission: bool, setting: &str| {
            WidgetManifest::from_toml_str(&format!(
                "[widget]\nid = \"{id}\"\nname = \"A\"\nversion = \"1.0.0\"\n\
                 min_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\
                 [permissions]\nnotifications = {permission}\n\
                 [refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n\
                 [notifications]\nstyle = \"alarm\"\nactions = [\"snooze\", \"dismiss\"]\n\
                 {setting}\n"
            ))
        };
        assert!(manifest("com.deskkit.x", true, "").is_ok_and(|m| m.rings_like_an_alarm()));
        assert!(manifest("com.example.x", true, "").is_err());
        assert!(manifest("com.deskkit.x", false, "").is_err());
        for key in ["snooze_setting", "sound_setting", "games_setting"] {
            let line = format!("{key} = \"missing\"");
            assert!(manifest("com.deskkit.x", true, &line).is_err(), "{key}");
        }
    }

    #[test]
    fn sanitized_style_keeps_valid_values_and_clears_bad_ones() {
        let valid = StyleProps {
            gap: 12.0,
            padding: 18.0,
            flex_grow: 1_000.0,
            width_dip: Some(124.0),
            ..StyleProps::default()
        };
        assert_eq!(valid.sanitized(), valid);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -3.0] {
            let s = StyleProps {
                gap: bad,
                padding: bad,
                flex_grow: bad,
                width_dip: Some(bad),
                ..StyleProps::default()
            };
            assert_eq!(s.sanitized(), StyleProps::default(), "{bad}");
        }
        let huge = StyleProps {
            gap: f32::MAX,
            padding: f32::MAX,
            flex_grow: f32::MAX,
            ..StyleProps::default()
        }
        .sanitized();
        assert_eq!(
            (huge.gap, huge.padding, huge.flex_grow),
            (
                MAX_STYLE_WIDTH_DIP,
                MAX_STYLE_WIDTH_DIP,
                MAX_STYLE_FLEX_GROW
            )
        );
    }

    #[test]
    fn tree_nodes_carry_width_props_without_an_extra_flat_node() {
        let tree = |speed: UiNode, chart: UiNode| UiNode::HStack {
            gap: 12.0,
            padding: 16.0,
            children: vec![speed, chart],
        };
        let column = |text: &str| UiNode::VStack {
            gap: 4.0,
            padding: 0.0,
            children: vec![UiNode::text(text, 28.0, true)],
        };
        let spark = UiNode::Sparkline {
            points: vec![1.0, 2.0],
            secondary: None,
            auto_scale: true,
            color: SemanticColor::Accent,
        };
        let plain = tree(column("0 KB/s"), spark.clone().with_grid_lines(2)).to_flat_nodes();
        // 其他建構子套在寬度屬性之後也有效
        let sized = tree(
            column("0 KB/s")
                .with_width(124.0)
                .with_width_range(Some(80.0), None),
            spark.with_flex_share(2.0).with_grid_lines(2),
        );
        let flat = sized.to_flat_nodes();
        assert_eq!(flat.len(), plain.len());
        assert_eq!(flat[1].style.width_dip, Some(124.0));
        assert_eq!(flat[1].style.min_width_dip, Some(80.0));
        assert!((flat[3].style.flex_grow - 2.0).abs() < f32::EPSILON);
        assert!(flat[3].style.flex_basis_zero);
        // 除了寬度屬性，其餘與未包裝時完全相同（id、父子關係、內容）
        let mut stripped = flat;
        stripped[1].style = plain[1].style;
        stripped[3].style = plain[3].style;
        assert_eq!(stripped, plain);
        let json = sized.to_json().expect("json");
        assert_eq!(UiNode::from_json(&json).expect("round trip"), sized);
    }

    #[test]
    fn style_props_saved_without_width_fields_still_deserialize() {
        let raw =
            r#"{"gap":4.0,"padding":0.0,"flex_grow":1.0,"align":"stretch","justify":"start"}"#;
        let full = serde_json::to_value(StyleProps::default()).expect("serialize");
        let mut old: serde_json::Value = serde_json::from_str(raw).expect("json");
        old["align"] = full["align"].clone();
        old["justify"] = full["justify"].clone();
        let style: StyleProps = serde_json::from_value(old).expect("old style props");
        assert_eq!(style.width_dip, None);
        assert!(!style.flex_basis_zero);
    }

    #[test]
    fn manifests_without_the_notifications_permission_still_parse() {
        let m = versioned_manifest("0.1.0", Some("0.2.0"));
        assert!(!m.permissions.notifications);
        let raw = "[widget]\nid = \"com.example.n\"\nname = \"N\"\nversion = \"0.1.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\nnotifications = true\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n";
        let m = WidgetManifest::from_toml_str(raw).expect("valid manifest");
        assert!(m.permissions.notifications);
        assert_eq!(m.permissions.notifications_usage, None);
        let raw = raw.replace(
            "notifications = true\n",
            "notifications = true\nnotifications_usage = \"專注結束時提醒你\"\n",
        );
        let m = WidgetManifest::from_toml_str(&raw).expect("valid manifest");
        assert_eq!(
            m.permissions.notifications_usage.as_deref(),
            Some("專注結束時提醒你")
        );
        // 說明過長、含換行或看不見的字元，或沒有宣告通知權限：安裝時就拒絕
        for bad in [
            "notifications = true\nnotifications_usage = \"一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十多\"\n",
            "notifications = true\nnotifications_usage = \"專注結束\\n時提醒你\"\n",
            "notifications = true\nnotifications_usage = \"專注\\u200B結束時提醒你\"\n",
            "notifications = true\nnotifications_usage = \"專注\\u202E結束時提醒你\"\n",
            "notifications = false\nnotifications_usage = \"專注結束時提醒你\"\n",
        ] {
            let raw = raw_base(bad);
            assert!(
                matches!(
                    WidgetManifest::from_toml_str(&raw),
                    Err(ManifestError::Validation(_))
                ),
                "{bad}"
            );
        }
        let forty = "一".repeat(MAX_NOTIFICATIONS_USAGE_CHARS);
        let ok = raw_base(&format!(
            "notifications = true\nnotifications_usage = \"{forty}\"\n"
        ));
        assert!(WidgetManifest::from_toml_str(&ok).is_ok());
    }

    #[test]
    fn tertiary_caption_and_metric_unit_build_expected_text_nodes() {
        let caption = UiNode::tertiary_caption("已更新於 1 分鐘前");
        assert_eq!(
            caption,
            UiNode::Text {
                content: "已更新於 1 分鐘前".to_string(),
                size: FONT_CAPTION_MIN_DIP,
                weight: 400,
                color: SemanticColor::Tertiary,
                tabular_nums: false,
                ellipsis: true,
            }
        );
        let flat_caption = caption.to_flat_nodes();
        assert_eq!(flat_caption.len(), 1);
        assert_eq!(
            flat_caption[0].kind,
            FlatNodeKind::Text {
                content: "已更新於 1 分鐘前".to_string(),
                size: FONT_CAPTION_MIN_DIP,
                weight: 400,
                color: SemanticColor::Tertiary,
                tabular_nums: false,
                ellipsis: true,
            }
        );

        let unit = UiNode::metric_unit("GB", 12.0);
        assert_eq!(
            unit,
            UiNode::Text {
                content: "GB".to_string(),
                size: 12.0,
                weight: 400,
                color: SemanticColor::Tertiary,
                tabular_nums: false,
                ellipsis: false,
            }
        );
        let flat_unit = unit.to_flat_nodes();
        assert_eq!(flat_unit.len(), 1);
        assert_eq!(
            flat_unit[0].kind,
            FlatNodeKind::Text {
                content: "GB".to_string(),
                size: 12.0,
                weight: 400,
                color: SemanticColor::Tertiary,
                tabular_nums: false,
                ellipsis: false,
            }
        );
    }

    /// 只有 `[permissions]` 內容不同的清單。
    fn raw_base(permissions: &str) -> String {
        format!(
            "[widget]\nid = \"com.example.n\"\nname = \"N\"\nversion = \"0.1.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\n{permissions}\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n"
        )
    }

    #[test]
    fn menu_and_prompt_fields_are_optional_and_checked() {
        let head = r#"
[widget]
id = "com.example.menu"
name = "M"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"
[permissions]
[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000
"#;
        let mode = r#"
[[config]]
key = "mode"
label = "模式"
type = "choice"
default = "a"
menu = true
[[config.options]]
value = "a"
label = "A"
[[config.options]]
value = "b"
label = "B"
"#;
        let action = |id: &str, extra: &str| {
            format!("[[actions]]\nid = \"{id}\"\nlabel = \"{id}…\"\n{extra}\n")
        };
        let raw = [
            head.to_string(),
            mode.to_string(),
            action("plain", ""),
            action("again", "menu = true\nrefresh = true"),
            action("only_b", "menu = true\nvisible_when = { key = \"mode\", equals = \"b\" }"),
            action(
                "set",
                "menu = true\nprompt_text = true\nprompt_kind = \"duration\"\nprompt_confirm = \"設定\"",
            ),
        ]
        .concat();
        let manifest = WidgetManifest::from_toml_str(&raw).expect("valid");
        let ids = |mode: &str| -> Vec<String> {
            let values = BTreeMap::from([("mode".to_string(), mode.to_string())]);
            let actions = manifest.menu_actions(&values);
            actions.iter().map(|a| a.id.clone()).collect()
        };
        assert_eq!(ids("a"), ["set"]);
        assert_eq!(ids("b"), ["only_b", "set"]);
        assert_eq!(manifest.menu_settings(&BTreeMap::new()).len(), 1);
        let set = &manifest.actions[3];
        assert_eq!(set.prompt_heading(), "set");
        assert_eq!(set.effective_prompt_confirm(), "設定");
        assert_eq!(set.prompt_kind.problem("3:30"), None);
        assert_eq!(set.prompt_kind.problem("x"), Some(time_text::DURATION_HELP));
        // 沒宣告的動作不受影響，也不會寫回多餘的欄位
        let plain = &manifest.actions[0];
        assert!(!plain.menu && plain.prompt_kind == PromptKind::Text);
        assert_eq!(
            plain.effective_prompt_confirm(),
            ui_copy::PROMPT_CONFIRM_DEFAULT
        );

        // 同時列出的有上限
        let many: String = (0..9)
            .map(|i| action(&format!("a{i}"), "menu = true"))
            .collect();
        let many = WidgetManifest::from_toml_str(&format!("{head}{many}")).expect("valid");
        assert_eq!(many.menu_actions(&BTreeMap::new()).len(), MAX_MENU_ACTIONS);

        for bad in [
            "[[config]]\nkey = \"t\"\nlabel = \"T\"\ntype = \"text\"\nmenu = true\n".to_string(),
            action("x", "prompt_confirm = \"一二三四五六七\""),
            action("x", "prompt_kind = \"number\""),
        ] {
            assert!(
                WidgetManifest::from_toml_str(&format!("{head}{bad}")).is_err(),
                "{bad}"
            );
        }
    }
}
