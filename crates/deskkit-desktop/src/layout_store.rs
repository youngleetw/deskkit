//! 佈局與使用者狀態之原子化持久化（以「螢幕拓撲指紋 + DIP 網格座標」儲存，絕不儲存實體像素座標）。
//!
//! 嚴格遵守 `ENGINEERING_STANDARDS.md` 第 3.4 與 7.5 節：
//! - 先寫入 `.tmp` 並校驗 JSON 完整性
//! - 保留最多 3 份歷史備份（`.bak.1` ~ `.bak.3`）
//! - 再執行替換，避免斷電或當機導致佈局檔損毀

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use deskkit_common::atomic_file::{commit_replace, sibling_with_suffix, write_synced};
use deskkit_common::package::{PackageRegistry, PackageSource, is_opt_in_bundled};
use deskkit_common::update_rate::UpdateRate;
use deskkit_common::{
    CustomCategory, ThemeMode, WidgetSize, WidgetToneConfig, effective_category_id,
    sanitize_categories, sanitize_font_family,
};
use serde::{Deserialize, Serialize};

/// 持久化佈局格式版本號。
///
/// - v2：首次啟動引導標記、小工具堆疊組。
/// - v3：`enabled_widgets` 改為**明確清單**（空陣列就是「一個都不顯示」，不再代表「全部啟用」），
///   並新增 `removed_bundled`（使用者移除的內建小工具，可還原）。
pub const LAYOUT_SCHEMA_VERSION: u32 = 3;

/// 同格小工具堆疊組（Smart Stack，`FP-31`）：同尺寸的實例疊在同一個位置，桌面上只載入最上面的一個，
/// 以滾輪切換。成員為實例鍵（`套件 ID` 或 `套件 ID#n`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartStackGroup {
    /// 堆疊組唯一識別碼
    pub stack_id: String,
    /// 依序排列的成員實例鍵
    pub widget_ids: Vec<String>,
    /// 目前最上層顯示的小工具索引
    #[serde(default)]
    pub active_index: usize,
    /// 自動輪替（每隔一段時間換到下一個；滑鼠停在上面時不換，`FP-31`）
    #[serde(default)]
    pub auto_rotate: bool,
}

/// 單一小工具之邏輯網格放置資訊（儲存所屬螢幕與邏輯網格 `(col, row)`，與 DPI 無關）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetPlacement {
    /// 實例鍵（例如 `"com.deskkit.time"`；早期版面為 `"widget_system_usage"`，由套件整併換成新的鍵）
    pub stem: String,
    /// 小工具尺寸
    #[serde(flatten, with = "deskkit_common::size_wire::one")]
    pub size: WidgetSize,
    /// 所屬顯示器裝置名稱（例如 `\\.\DISPLAY1`；空字串代表主螢幕）
    #[serde(default)]
    pub monitor_device: String,
    /// 邏輯網格欄索引（由所屬螢幕工作區左緣起算）
    pub grid_col: i32,
    /// 邏輯網格列索引（由所屬螢幕工作區上緣起算）
    pub grid_row: i32,
}

/// 各官方小工具之進階偏好設定（集中於 DeskKit 管理頁面控制，讓桌面卡片維持 macOS 極致簡約外觀）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct WidgetPreferences {
    /// 時鐘是否採 24 小時制（預設 `true`）
    #[serde(default = "default_true")]
    pub clock_use_24h: bool,
    /// 時鐘是否顯示秒數（預設 `false`，維持每分喚醒省電）
    #[serde(default)]
    pub clock_show_seconds: bool,
    /// 時鐘是否顯示農曆與干支紀年（預設 `true`）
    #[serde(default = "default_true")]
    pub clock_show_lunar: bool,
    /// 網路速率是否使用十進位 `Mbps`（`false` 為二進位 `MiB/s`）
    #[serde(default)]
    pub network_decimal_bits: bool,
    /// 網路狀態是否啟用隱私馬賽克（隱藏內網 IP）
    #[serde(default)]
    pub network_privacy_mask: bool,
    /// 磁碟空間是否優先顯示剩餘空間（`false` 顯示 `已用 / 總量`）
    #[serde(default)]
    pub storage_show_free: bool,
    /// 番茄鐘階段模式（`0` = 專注 25m、`1` = 短休 5m、`2` = 長休 15m）
    #[serde(default)]
    pub pomodoro_phase: u8,
}

const fn default_true() -> bool {
    true
}

impl Default for WidgetPreferences {
    fn default() -> Self {
        Self {
            clock_use_24h: true,
            clock_show_seconds: false,
            clock_show_lunar: true,
            network_decimal_bits: false,
            network_privacy_mask: false,
            storage_show_free: false,
            pomodoro_phase: 0,
        }
    }
}

/// 依螢幕拓撲指紋分類之完整桌面佈局配置檔。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct PersistedLayout {
    /// Schema 版本
    pub schema_version: u32,
    /// 是否鎖定佈局（鎖定時停用拖移，僅保留按鈕互動）
    pub locked: bool,
    /// 偏好主題模式（[`Self::theme_follows_system`] 為 `true` 時不使用）
    pub theme: ThemeMode,
    /// 外觀「自動（跟隨系統）」：依 Windows 應用程式模式切換深色／淺色。
    /// 新安裝預設開啟；舊版設定檔沒有此欄位時為 `false`，維持原本選擇的主題。
    #[serde(default)]
    pub theme_follows_system: bool,
    /// 首次啟動的歡迎說明尚未被使用者關閉（關閉後永不再顯示）
    #[serde(default)]
    pub welcome_pending: bool,
    /// 已啟用的小工具套件 ID 清單（明確清單；首次啟動前為空，由宿主填入起始組合）
    #[serde(default)]
    pub enabled_widgets: Vec<String>,
    /// 使用者移除的內建小工具套件 ID（套件檔案隨主程式發行無法刪除，改以此清單隱藏；可在
    /// 「更多小工具」重新安裝）。永遠優先於 [`Self::added_bundled`]
    #[serde(default)]
    pub removed_bundled: Vec<String>,
    /// 使用者安裝的選用內建小工具（預設不安裝的那些，見
    /// [`deskkit_common::package::OPT_IN_BUNDLED_IDS`]）。舊版寫的檔案沒有這個欄位
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_or_default"
    )]
    pub added_bundled: Vec<String>,
    /// 各小工具獨立選用的卡片尺寸（依 `widget.id` 索引）
    #[serde(flatten, with = "deskkit_common::size_wire::by_key")]
    pub widget_sizes: HashMap<String, WidgetSize>,
    /// 各小工具細項偏好（保留供舊版設定檔向後相容）
    #[serde(default)]
    pub widget_prefs: WidgetPreferences,
    /// 依多螢幕拓撲指紋儲存的小工具網格配置表
    #[serde(default)]
    pub monitor_layouts: HashMap<String, Vec<WidgetPlacement>>,
    /// 目前不在桌面上的小工具位置（依實例鍵索引）：停用、解除安裝時位置搬進這裡，
    /// 位置隨 id 走、不隨啟用清單——重新啟用、解除安裝後復原或重新安裝時由生成端
    /// 找回原位；小工具回到桌面後其條目清除（見宿主 [`Self::monitor_layouts`] 的合併邏輯）。
    /// 舊版版面檔沒有此欄位時視為空（向後相容）。
    #[serde(default)]
    pub dormant_placements: HashMap<String, WidgetPlacement>,
    /// 是否啟用 macOS Sonoma 行為：前景開啟應用程式視窗時自動柔和單色化小工具，回到桌面即恢復鮮明（`SC-16a`）
    #[serde(default)]
    pub sonoma_fade: bool,
    /// 「強調色：跟隨系統」（預設）；`false` 為固定 DeskKit 藍（`FP-23`）
    #[serde(default = "default_true")]
    pub accent_follows_system: bool,
    /// 是否已完成首次啟動引導（`P1-04` / `SC-13`）
    #[serde(default)]
    pub onboarding_completed: bool,
    /// 同格小工具堆疊組清單（`SC-14a` Smart Stack 持久化格式）
    #[serde(default)]
    pub smart_stacks: Vec<SmartStackGroup>,
    /// 第一次疊成堆疊時的一次性操作說明是否已顯示過（`FP-69`）
    #[serde(default)]
    pub stack_tip_shown: bool,
    /// 便條 / 待辦清單持久化項目（供待辦小工具重啟後自動還原）
    #[serde(default)]
    pub notes: Vec<String>,
    /// 全域小工具色調自訂（色盤色相、飽和度、著色強度與卡片不透明度）
    #[serde(default)]
    pub widget_tone: WidgetToneConfig,
    /// 單一小工具色調覆寫（依 `widget.id` 索引；未列出的小工具跟隨 [`Self::widget_tone`]）
    #[serde(default)]
    pub widget_tones: HashMap<String, WidgetToneConfig>,
    /// 使用者自訂的小工具類別清單
    #[serde(default)]
    pub custom_categories: Vec<CustomCategory>,
    /// 單一小工具的類別覆寫（依 `widget.id` 索引；值為內建鍵或 `custom:*` ID）
    #[serde(default)]
    pub widget_categories: HashMap<String, String>,
    /// 全域小工具自訂字族名稱（空字串代表使用系統預設 Apple 風格字體）
    #[serde(default)]
    pub widget_font: String,
    /// 單一小工具字族覆寫（依 `widget.id` 索引；未列出則跟隨 [`Self::widget_font`]）
    #[serde(default)]
    pub widget_fonts: HashMap<String, String>,
    /// 停用後仍必須保留設定與資料的額外實例鍵（整併舊套件時由主實例變成 `#n` 者）。啟動清除與
    /// 分配新序號時都視為仍在使用。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retained_instances: Vec<String>,
    /// 已從桌面移除、設定與資料還保留一段時間的額外實例（`#n`）
    #[serde(
        default,
        skip_serializing_if = "RemovedInstances::is_empty",
        deserialize_with = "lenient_or_default"
    )]
    pub removed_instances: RemovedInstances,
    /// 最近一次「舊套件整併」的編號：與整併日誌相同時，代表這份版面已是整併後的內容
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_migration: Option<String>,
    /// 管理中心上次儲存的視窗大小（DIP `[寬, 高]`，對應 `FP-21`／B1；`None` 代表使用預設尺寸）
    #[serde(default)]
    pub manager_window_dip: Option<[u32; 2]>,
    /// 小工具庫上次選的卡片尺寸（`None` 代表使用預設的中型 4×2）
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deskkit_common::lenient"
    )]
    pub manager_shelf_size: Option<WidgetSize>,
    /// 「嘗試讀取未實測的裝置」：允許向沒有公開資料佐證或沒有實測過的無線裝置詢問電量。
    /// 沒有這個欄位或內容看不懂時一律為 `false`；目前只能直接改設定檔，下次啟動生效。
    #[serde(default, deserialize_with = "only_true")]
    pub try_unverified_batteries: bool,
    /// 卡片被其他程式的視窗整張擋住時不播看不到的動畫。只供出問題時關閉：直接在設定檔改成 `false`，
    /// 下次啟動生效；沒有這個欄位或內容看不懂時一律為 `true`。
    #[serde(default = "default_true", deserialize_with = "unless_false")]
    pub rest_behind_windows: bool,
    /// 「顯示手機電量」：讀取「手機連結」的一個本機檔案，只取手機名稱與電量。
    /// 沒有這個欄位或內容看不懂時一律為 `false`。
    #[serde(default, deserialize_with = "only_true")]
    pub phone_link_battery: bool,
    /// 多個品牌共用的接收器：使用者說明之後的讀取方式，以「VID:PID 名稱」為鍵。
    /// 沒有這一項或內容看不懂時完全不碰那個接收器。
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "lenient_or_default"
    )]
    pub battery_receivers: BTreeMap<String, String>,
    /// 「更新速度」：系統數字多久採集一次。沒有這個欄位或內容看不懂時為「標準」。
    #[serde(default, deserialize_with = "known_rate")]
    pub update_rate: UpdateRate,
}

/// 看不懂的更新速度為「標準」，不讓整份檔案失敗。
fn known_rate<'de, D: serde::Deserializer<'de>>(from: D) -> Result<UpdateRate, D::Error> {
    Ok(deskkit_common::lenient(from)?.unwrap_or_default())
}

/// 已移除、等著清除資料的額外實例。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedInstances {
    /// 看過的最晚系統時間（UNIX ms）。系統時間被往回調時以它記錄，之後調回來才不會提早清除
    #[serde(default)]
    pub latest_ms: u64,
    /// 實例鍵 → 從什麼時候開始計算保留期限（UNIX ms）
    #[serde(default)]
    pub since_ms: BTreeMap<String, u64>,
    /// 實例鍵 → 之後實際使用過 DeskKit 的日子（UNIX 日數，不重複）。只看時鐘的話，一次調快就會提早清除
    #[serde(default)]
    pub days: BTreeMap<String, Vec<u64>>,
}

impl RemovedInstances {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// 看不懂的內容當成沒有，不讓整份檔案失敗。
fn lenient_or_default<'de, D, T>(from: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(deskkit_common::lenient(from)?.unwrap_or_default())
}

/// 只有明確寫著 `false` 才算關閉；其他內容不讓整份檔案失敗。
fn unless_false<'de, D: serde::Deserializer<'de>>(from: D) -> Result<bool, D::Error> {
    Ok(deskkit_common::lenient(from)?.unwrap_or(true))
}

/// 只有明確寫著 `true` 才算開啟；其他內容不讓整份檔案失敗。
fn only_true<'de, D: serde::Deserializer<'de>>(from: D) -> Result<bool, D::Error> {
    Ok(deskkit_common::lenient(from)?.unwrap_or(false))
}

impl Default for PersistedLayout {
    fn default() -> Self {
        Self {
            schema_version: LAYOUT_SCHEMA_VERSION,
            locked: false,
            theme: ThemeMode::Dark,
            theme_follows_system: true,
            welcome_pending: false,
            enabled_widgets: Vec::new(),
            removed_bundled: Vec::new(),
            added_bundled: Vec::new(),
            widget_sizes: HashMap::new(),
            widget_prefs: WidgetPreferences::default(),
            monitor_layouts: HashMap::new(),
            dormant_placements: HashMap::new(),
            sonoma_fade: false,
            accent_follows_system: true,
            onboarding_completed: false,
            smart_stacks: Vec::new(),
            stack_tip_shown: false,
            notes: Vec::new(),
            widget_tone: WidgetToneConfig::default(),
            widget_tones: HashMap::new(),
            custom_categories: Vec::new(),
            widget_categories: HashMap::new(),
            widget_font: String::new(),
            widget_fonts: HashMap::new(),
            retained_instances: Vec::new(),
            removed_instances: RemovedInstances::default(),
            package_migration: None,
            manager_window_dip: None,
            manager_shelf_size: None,
            try_unverified_batteries: false,
            rest_behind_windows: true,
            phone_link_battery: false,
            battery_receivers: BTreeMap::new(),
            update_rate: UpdateRate::default(),
        }
    }
}

impl PersistedLayout {
    /// 探索套件，沒有安裝的內建小工具只列為可安裝。
    #[must_use]
    pub fn discover_packages(&self, search_dirs: &[(PathBuf, PackageSource)]) -> PackageRegistry {
        PackageRegistry::discover_installed(search_dirs, &self.removed_bundled, &self.added_bundled)
    }

    /// 還原成先前的版面時，安裝了哪些小工具仍以 `current` 為準：套用情境與匯入都不改它，
    /// 期間安裝或移除的不可跟著被還原。
    pub fn keep_package_choices(&mut self, current: &Self) {
        self.removed_bundled.clone_from(&current.removed_bundled);
        self.added_bundled.clone_from(&current.added_bundled);
    }

    /// 記下「使用者要這個內建小工具」。
    pub fn mark_installed(&mut self, widget_id: &str) {
        self.removed_bundled.retain(|id| id != widget_id);
        if is_opt_in_bundled(widget_id) && !self.added_bundled.iter().any(|id| id == widget_id) {
            self.added_bundled.push(widget_id.to_string());
        }
    }

    /// 記下「使用者移除了這個小工具」：之後的更新都不會把它裝回來。
    pub fn mark_removed(&mut self, widget_id: &str) {
        self.added_bundled.retain(|id| id != widget_id);
        if !self.removed_bundled.iter().any(|id| id == widget_id) {
            self.removed_bundled.push(widget_id.to_string());
        }
    }

    /// 從「更多小工具」安裝內建小工具：只回到小工具庫。沒有安裝時留在啟用清單裡的鍵（切換情境、
    /// 回到舊版再升級）一併拿掉，否則會自己回到桌面上；設定與位置不動。
    pub fn install_to_library(&mut self, widget_id: &str) {
        self.mark_installed(widget_id);
        self.enabled_widgets
            .retain(|key| deskkit_common::package_of(key) != widget_id);
    }

    /// 取得指定小工具實際生效的色調（有單獨覆寫時用覆寫，否則沿用全域色調）。
    #[must_use]
    pub fn effective_tone_for(&self, widget_id: &str) -> WidgetToneConfig {
        self.widget_tones
            .get(widget_id)
            .copied()
            .unwrap_or(self.widget_tone)
            .sanitized()
    }

    /// 取得指定小工具目前生效的類別 ID（有使用者覆寫時優先使用，否則依 Manifest 或內建映射推斷）。
    #[must_use]
    pub fn effective_category_for<'a>(
        &'a self,
        widget_id: &str,
        manifest_category: &str,
    ) -> &'a str {
        effective_category_id(
            widget_id,
            manifest_category,
            &self.custom_categories,
            &self.widget_categories,
        )
    }

    /// 取得指定小工具實際生效的自訂字族名稱（`None` 代表系統預設）。
    #[must_use]
    pub fn effective_font_for(&self, widget_id: &str) -> Option<&str> {
        if let Some(override_font) = self.widget_fonts.get(widget_id) {
            let trimmed = override_font.trim();
            return (!trimmed.is_empty()).then_some(trimmed);
        }
        let global = self.widget_font.trim();
        (!global.is_empty()).then_some(global)
    }

    /// 清理全域與單一小工具字型覆寫（過濾控制字元／雙向字元／超長字串）。
    ///
    /// 單一小工具的空字串覆寫代表「強制系統預設」（即使全域有自訂字型），必須保留。
    pub fn sanitize_fonts(&mut self) {
        self.widget_font = sanitize_font_family(&self.widget_font);
        for fam in self.widget_fonts.values_mut() {
            *fam = sanitize_font_family(fam);
        }
    }
}

/// 依外觀偏好與系統狀態決定實際使用的主題（實作在 `deskkit-common`，管理中心共用同一份）。
pub use deskkit_common::resolve_effective_theme;

/// 產生穩定螢幕拓撲指紋（結合工作區邏輯解析度與螢幕識別字串）。
#[must_use]
#[allow(dead_code)]
pub(crate) fn build_monitor_fingerprint(width: i32, height: i32, dpi: u32) -> String {
    let scale_pct = (u64::from(dpi.max(48)) * 100) / 96;
    format!("primary-{width}x{height}-{scale_pct}pct")
}

/// 預設佈局檔路徑（`%LOCALAPPDATA%\DeskKit\layout.json`）。
#[must_use]
pub fn default_layout_path() -> PathBuf {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        if !local_app_data.trim().is_empty() {
            return PathBuf::from(local_app_data)
                .join("DeskKit")
                .join("layout.json");
        }
    }
    env::temp_dir().join("DeskKit").join("layout.json")
}

/// 載入持久化佈局檔；若主檔損毀則自動嘗試從 `.bak.1` ~ `.bak.3` 復原，
/// 並自動將舊版 Schema（v1）無縫升級至目前 [`LAYOUT_SCHEMA_VERSION`]。
#[must_use]
pub fn load_layout(path: &Path) -> PersistedLayout {
    load_layout_checked(path).0
}

/// 同 [`load_layout`]，另外回報是否真的讀到佈局檔（主檔或備份）。`false` 表示回傳的是預設值
/// （首次執行、檔案全部損毀或為不支援的新版 schema）：呼叫端不可據此清除「不在啟用清單中」的資料。
#[must_use]
pub fn load_layout_checked(path: &Path) -> (PersistedLayout, bool) {
    let mut candidates = vec![path.to_path_buf()];
    for idx in 1..=3 {
        candidates.push(backup_path(path, idx));
    }

    for candidate in candidates {
        if let Ok(raw) = fs::read_to_string(&candidate) {
            if let Some(migrated) = parse_and_migrate_layout(&raw) {
                return (migrated, true);
            }
        }
    }

    (PersistedLayout::default(), false)
}

/// 解析並執行向前相容之佈局 Schema 遷移（支援 v1／v2 → v3，並拒絕不支援的未來版本）。
#[must_use]
pub(crate) fn parse_and_migrate_layout(raw: &str) -> Option<PersistedLayout> {
    let mut parsed = serde_json::from_str::<PersistedLayout>(raw).ok()?;
    match parsed.schema_version {
        1 | 2 => {
            // v1／v2 -> v3：保留全部既有螢幕佈局與使用者設定。
            // 舊版以「空清單」代表啟用全部套件；這不是使用者挑選的結果，而且套件變多後桌面放不下，
            // 故改回尚未引導的狀態，由宿主在下次啟動時填入起始組合。已有明確清單者維持原樣。
            parsed.onboarding_completed = !parsed.enabled_widgets.is_empty();
            parsed.schema_version = LAYOUT_SCHEMA_VERSION;
            sanitize_categories(&mut parsed.custom_categories, &mut parsed.widget_categories);
            parsed.sanitize_fonts();
            Some(parsed)
        }
        v if v == LAYOUT_SCHEMA_VERSION => {
            sanitize_categories(&mut parsed.custom_categories, &mut parsed.widget_categories);
            parsed.sanitize_fonts();
            Some(parsed)
        }
        _ => None,
    }
}

/// 兩次備份輪替之間至少間隔這麼久：拖移卡片時連續儲存不會把三份備份洗成同一個版本。
pub const LAYOUT_BACKUP_MIN_INTERVAL: Duration = Duration::from_secs(60);

/// 原子化寫入佈局檔（耐當機）：寫 `.tmp` 並重新反序列化校驗 → `sync_all` → 必要時輪替備份 →
/// 以 `rename` 原子取代正式檔（任何時刻正式檔都是完整的舊版或新版，不會先刪再改名）。
///
/// 備份輪替（`.bak.1` ~ `.bak.3`）有去抖動：內容與目前正式檔相同時不寫入也不輪替；
/// 距上次輪替（`.bak.1` 的寫入時間）不足 [`LAYOUT_BACKUP_MIN_INTERVAL`] 時只更新正式檔、不輪替。
///
/// # Errors
/// 磁碟目錄建立、寫入或檔案替換失敗時回傳 [`io::Error`]。
pub fn save_layout_atomic(path: &Path, layout: &PersistedLayout) -> io::Result<()> {
    // 存檔次數由 `write_layout_bytes` 在真的寫入時遞增
    save_layout_atomic_at(path, layout, SystemTime::now())
}

/// [`write_layout_bytes`]（含 [`save_layout_atomic`]）真的寫入時遞增（情境據此得知版面可能變了，不必每個畫格比對整份版面）。
static SAVE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 版面儲存的次數（見 [`save_layout_atomic`]；只用來判斷「有沒有變」，數值本身沒有意義）。
#[must_use]
pub fn layout_save_generation() -> u64 {
    SAVE_GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

/// [`save_layout_atomic`] 的可注入時間版本（測試用）。
///
/// # Errors
/// 同 [`save_layout_atomic`]。
pub fn save_layout_atomic_at(
    path: &Path,
    layout: &PersistedLayout,
    now: SystemTime,
) -> io::Result<()> {
    let serialized = serialize_layout(layout)?;
    write_layout_bytes(path, serialized.as_bytes(), now, false).map(|_| ())
}

/// 把佈局序列化成要寫入 `layout.json` 的內容，並先反序列化自檢確保 JSON 合法（`FP-14`：
/// 延後寫入在變更當下就序列化，寫入時不再需要宿主狀態）。
///
/// # Errors
/// 序列化或自檢失敗時回傳 [`io::ErrorKind::InvalidData`]。
pub fn serialize_layout(layout: &PersistedLayout) -> io::Result<String> {
    let serialized = serde_json::to_string_pretty(layout)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let _verified: PersistedLayout = serde_json::from_str(&serialized)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(serialized)
}

/// 把已序列化的佈局寫入 `path`：暫存檔 → `sync_all` → 原子取代，並依 [`LAYOUT_BACKUP_MIN_INTERVAL`]
/// 輪替 `.bak.1` ~ `.bak.3`。回傳是否真的寫入。
///
/// `known_changed` 為 `true` 表示呼叫端已確知內容與磁碟上不同（例如以雜湊比對過上一次寫入），
/// 此時不再讀取正式檔比對內容；需要輪替備份時才讀取目前的正式檔。
///
/// # Errors
/// 磁碟目錄建立、寫入或檔案替換失敗時回傳 [`io::Error`]（暫存檔已清除，正式檔保持原樣）。
pub fn write_layout_bytes(
    path: &Path,
    bytes: &[u8],
    now: SystemTime,
    known_changed: bool,
) -> io::Result<bool> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut current = None;
    if !known_changed {
        current = fs::read(path).ok();
        if current.as_deref() == Some(bytes) {
            return Ok(false);
        }
    }

    let tmp_path = sibling_with_suffix(path, ".tmp");
    write_synced(&tmp_path, bytes).inspect_err(|_| {
        let _ = fs::remove_file(&tmp_path);
    })?;

    let rotate_due = backup_rotation_due(path, now);
    if rotate_due {
        let current = current.or_else(|| fs::read(path).ok());
        if let Some(current) = current {
            if should_rotate_backups(path, &current, now) {
                // 備份失敗不阻止寫入正式檔（正式檔仍是原子取代）；下一次儲存會再嘗試輪替
                if rotate_backups(path, &current).is_ok() {
                    stamp_rotation(path, now);
                }
            }
        }
    }

    commit_replace(&tmp_path, path)?;
    // 延後寫入（`FP-14`）落盤時同樣通知情境（`R-27`）版面變了
    SAVE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(true)
}

/// 距上次輪替（`.bak.1` 的寫入時間）是否已滿 [`LAYOUT_BACKUP_MIN_INTERVAL`]（不讀任何檔案內容，
/// 未滿時寫入路徑完全不必讀取正式檔）。
fn backup_rotation_due(path: &Path, now: SystemTime) -> bool {
    fs::metadata(backup_path(path, 1))
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|at| now.duration_since(at).ok())
        .is_none_or(|elapsed| elapsed >= LAYOUT_BACKUP_MIN_INTERVAL)
}

/// 是否該把目前的正式檔輪替進備份：`.bak.1` 不存在、或內容不同且距上次輪替已滿
/// [`LAYOUT_BACKUP_MIN_INTERVAL`]（時間以 `.bak.1` 的寫入時間為準；時鐘倒退時視為已滿）。
fn should_rotate_backups(path: &Path, current: &[u8], now: SystemTime) -> bool {
    let bak1 = backup_path(path, 1);
    let Ok(meta) = fs::metadata(&bak1) else {
        return true;
    };
    if fs::read(&bak1).is_ok_and(|prev| prev == current) {
        return false;
    }
    meta.modified()
        .ok()
        .and_then(|at| now.duration_since(at).ok())
        .is_none_or(|elapsed| elapsed >= LAYOUT_BACKUP_MIN_INTERVAL)
}

/// `.bak.2 → .bak.3`、`.bak.1 → .bak.2`（以 `rename` 直接覆蓋），再把目前正式檔的內容寫成新的 `.bak.1`
/// （寫入而非複製：`.bak.1` 的寫入時間就是這次輪替的時間）。
fn rotate_backups(path: &Path, current: &[u8]) -> io::Result<()> {
    let bak3 = backup_path(path, 3);
    let bak2 = backup_path(path, 2);
    let bak1 = backup_path(path, 1);
    if bak2.is_file() {
        fs::rename(&bak2, &bak3)?;
    }
    if bak1.is_file() {
        fs::rename(&bak1, &bak2)?;
    }
    let bak1_tmp = sibling_with_suffix(&bak1, ".tmp");
    write_synced(&bak1_tmp, current)?;
    commit_replace(&bak1_tmp, &bak1)
}

/// 把 `.bak.1` 的寫入時間設為這次輪替的時間（正式執行時就是現在；測試注入的時間也一致）。
fn stamp_rotation(path: &Path, now: SystemTime) {
    if let Ok(file) = fs::File::options().write(true).open(backup_path(path, 1)) {
        let _ = file.set_modified(now);
    }
}

/// 整併舊套件後，把仍是整併前內容的 `.bak.1`~`.bak.3` 換成目前的正式檔：否則正式檔損毀時會退回
/// 使用舊實例鍵的版面，而那些鍵的設定與資料已經搬走。重複呼叫不會再有變動。
///
/// # Errors
/// 正式檔不是編號 `migration_id` 的版面，或讀寫失敗時回傳 [`io::Error`]。
pub fn refresh_backups_after_migration(path: &Path, migration_id: &str) -> io::Result<()> {
    let migrated = |bytes: &[u8]| {
        std::str::from_utf8(bytes)
            .ok()
            .and_then(parse_and_migrate_layout)
            .is_some_and(|layout| layout.package_migration.as_deref() == Some(migration_id))
    };
    let current = fs::read(path)?;
    if !migrated(&current) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "layout does not carry the expected migration marker",
        ));
    }
    for index in 1..=3 {
        let backup = backup_path(path, index);
        match fs::read(&backup) {
            Ok(bytes) if migrated(&bytes) => {}
            Ok(_) => {
                let tmp = sibling_with_suffix(&backup, ".tmp");
                write_synced(&tmp, &current)?;
                commit_replace(&tmp, &backup)?;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn backup_path(path: &Path, index: u8) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(format!(".bak.{index}"));
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn checked_load_reports_whether_a_layout_file_was_read() {
        let dir =
            std::env::temp_dir().join(format!("deskkit-layout-checked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("layout.json");
        // 不存在、損毀：回傳預設值且回報沒讀到（呼叫端不可據此清除資料）
        assert!(!load_layout_checked(&path).1);
        std::fs::write(&path, "{ not json").expect("write");
        assert!(!load_layout_checked(&path).1);
        std::fs::write(
            &path,
            serde_json::to_string(&PersistedLayout::default()).expect("json"),
        )
        .expect("write");
        assert!(load_layout_checked(&path).1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 新版寫出、舊版不認得的欄位（更新後還原舊版時會遇到）：舊版照常讀取，不重設佈局（`FP-24`）。
    #[test]
    fn unknown_fields_from_a_newer_build_are_ignored() {
        let layout = PersistedLayout {
            locked: true,
            notes: vec!["保留".to_string()],
            ..PersistedLayout::default()
        };
        let mut value = serde_json::to_value(&layout).expect("json");
        if let Some(map) = value.as_object_mut() {
            map.insert("future_field".into(), serde_json::json!({"nested": [1, 2]}));
            map.insert("another_future_flag".into(), serde_json::json!(true));
        }
        let reloaded =
            parse_and_migrate_layout(&serde_json::to_string(&value).expect("json")).expect("parse");
        assert!(reloaded.locked);
        assert_eq!(reloaded.notes, vec!["保留".to_string()]);
    }

    #[test]
    fn unverified_batteries_stay_off_unless_the_file_says_true() {
        let read = |field: Option<serde_json::Value>| {
            let mut value = serde_json::to_value(PersistedLayout {
                locked: true,
                ..PersistedLayout::default()
            })
            .expect("json");
            let map = value.as_object_mut().expect("object");
            map.remove("try_unverified_batteries");
            map.extend(field.map(|v| ("try_unverified_batteries".to_string(), v)));
            let parsed = parse_and_migrate_layout(&value.to_string()).expect("parse");
            assert!(parsed.locked, "其餘設定照常讀取");
            parsed
        };
        assert!(!read(None).try_unverified_batteries);
        for odd in ["\"true\"", "1", "null", "{}", "false"] {
            let odd = serde_json::from_str(odd).expect("json");
            assert!(!read(Some(odd)).try_unverified_batteries);
        }
        let on = read(Some(true.into()));
        assert!(on.try_unverified_batteries);
        let raw = serde_json::to_string(&on).expect("json");
        assert_eq!(parse_and_migrate_layout(&raw), Some(on));
        // 結構版本不變：舊版不認得這個欄位時略過（見 `unknown_fields_from_a_newer_build_are_ignored`）
        assert!(raw.contains("\"schema_version\":3"));
    }

    #[test]
    fn the_phone_file_is_read_only_when_the_setting_says_true() {
        let read = |field: serde_json::Value| {
            let mut value = serde_json::to_value(PersistedLayout::default()).expect("json");
            let map = value.as_object_mut().expect("object");
            map.insert("phone_link_battery".to_string(), field);
            parse_and_migrate_layout(&value.to_string()).expect("parse")
        };
        assert!(!PersistedLayout::default().phone_link_battery);
        assert!(!read("true".into()).phone_link_battery);
        assert!(!read(1.into()).phone_link_battery);
        let on = read(true.into());
        assert!(on.phone_link_battery && !on.try_unverified_batteries);
    }

    #[test]
    fn empty_font_override_forces_system_default_and_survives_reload() {
        let mut layout = PersistedLayout {
            widget_font: "Consolas".into(),
            ..PersistedLayout::default()
        };
        layout.widget_fonts.insert("a".into(), String::new());
        layout.widget_fonts.insert("b".into(), "Inter".into());
        let raw = serde_json::to_string(&layout).expect("json");
        let reloaded = parse_and_migrate_layout(&raw).expect("parse");
        assert_eq!(reloaded.widget_fonts.get("a").map(String::as_str), Some(""));
        assert_eq!(reloaded.effective_font_for("a"), None);
        assert_eq!(reloaded.effective_font_for("b"), Some("Inter"));
        assert_eq!(reloaded.effective_font_for("c"), Some("Consolas"));
    }

    fn unique_test_file(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        env::temp_dir()
            .join(format!("deskkit_layout_test_{tag}_{nanos}"))
            .join("layout.json")
    }

    #[test]
    fn saves_atomically_rotates_three_backups_and_recovers_on_corruption() {
        let path = unique_test_file("rotate");
        let fp = build_monitor_fingerprint(1920, 1040, 96);

        let mut layout = PersistedLayout {
            locked: true,
            theme: ThemeMode::Light,
            notes: vec!["[ ] 測試項目".to_string()],
            ..PersistedLayout::default()
        };
        layout.monitor_layouts.insert(
            fp.clone(),
            vec![WidgetPlacement {
                stem: "widget_clock".to_string(),
                size: WidgetSize::Small2x2,
                monitor_device: "\\\\.\\DISPLAY1".to_string(),
                grid_col: 18,
                grid_row: 0,
            }],
        );

        // 每次間隔超過輪替間隔、內容不同的 4 次寫入應產生 3 份備份檔
        let base = SystemTime::now();
        for step in 0..4u64 {
            layout.locked = step % 2 == 0;
            save_layout_atomic_at(&path, &layout, base + Duration::from_secs(61 * step))
                .expect("atomic save");
        }

        assert!(backup_path(&path, 1).is_file());
        assert!(backup_path(&path, 2).is_file());
        assert!(backup_path(&path, 3).is_file());

        let loaded = load_layout(&path);
        assert_eq!(loaded, layout);

        // 模擬主檔損毀：應自動從 .bak.1 復原有效資料
        fs::write(&path, "{broken json").expect("corrupt main");
        let recovered = load_layout(&path);
        assert_eq!(recovered.theme, ThemeMode::Light);
        assert!(recovered.monitor_layouts.contains_key(&fp));

        if let Some(dir) = path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn backup_rotation_is_debounced_by_content_and_time() {
        let path = unique_test_file("debounce");
        let base = SystemTime::now();
        let mut layout = PersistedLayout::default();
        let mut written = Vec::new();
        // 10 次儲存，每次間隔 10 秒、內容都不同
        for i in 0..10u64 {
            layout.notes = vec![format!("v{i}")];
            let at = base + Duration::from_secs(10 * i);
            save_layout_atomic_at(&path, &layout, at).expect("save");
            written.push(fs::read(&path).expect("main"));
        }
        // 第 2 次（10 秒）第一次輪替；第 8 次（70 秒）距上次滿 60 秒才再輪替；其餘只更新正式檔
        assert_eq!(fs::read(&path).expect("main"), written[9]);
        assert_eq!(fs::read(backup_path(&path, 1)).expect("bak1"), written[6]);
        assert_eq!(fs::read(backup_path(&path, 2)).expect("bak2"), written[0]);
        assert!(!backup_path(&path, 3).exists(), "只輪替了兩次");
        let stamp = |idx| {
            fs::metadata(backup_path(&path, idx))
                .and_then(|m| m.modified())
                .expect("mtime")
        };
        assert_eq!(stamp(1), base + Duration::from_secs(70));
        // 內容相同的儲存：不寫入、不輪替
        let before = fs::metadata(&path)
            .and_then(|m| m.modified())
            .expect("mtime");
        save_layout_atomic_at(&path, &layout, base + Duration::from_secs(500)).expect("same");
        assert_eq!(
            fs::metadata(&path)
                .and_then(|m| m.modified())
                .expect("mtime"),
            before
        );
        assert_eq!(fs::read(backup_path(&path, 1)).expect("bak1"), written[6]);
        assert!(!sibling_with_suffix(&path, ".tmp").exists());
        if let Some(dir) = path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn existing_theme_choice_is_kept_and_new_installs_follow_system() {
        use ThemeMode::{Dark, HighContrast, Light, Tinted};

        // 舊設定檔沒有 theme_follows_system：維持原本選的主題，不會突然改成跟隨系統
        let old = r#"{"schema_version": 3, "locked": false, "theme": "light"}"#;
        let parsed = parse_and_migrate_layout(old).expect("v3 parses");
        assert!(!parsed.theme_follows_system);
        assert!(!parsed.welcome_pending);
        assert_eq!(parsed.theme, ThemeMode::Light);
        assert!(PersistedLayout::default().theme_follows_system);

        let saved = serde_json::to_string(&PersistedLayout::default()).expect("serialize");
        let round = parse_and_migrate_layout(&saved).expect("round trip");
        assert!(round.theme_follows_system);

        assert_eq!(resolve_effective_theme(true, Dark, true, false), Light);
        assert_eq!(resolve_effective_theme(true, Light, false, false), Dark);
        assert_eq!(resolve_effective_theme(false, Tinted, true, false), Tinted);
        assert_eq!(
            resolve_effective_theme(true, Dark, true, true),
            HighContrast
        );
        assert_eq!(
            resolve_effective_theme(false, Light, false, true),
            HighContrast
        );
    }

    #[test]
    fn accent_choice_defaults_to_follow_system_and_round_trips() {
        // FP-23：沒有 accent_follows_system 的 v3 設定檔讀成「跟隨系統」
        let old = r#"{"schema_version": 3, "locked": false, "theme": "light"}"#;
        let parsed = parse_and_migrate_layout(old).expect("v3 parses");
        assert!(parsed.accent_follows_system);
        // 選了「DeskKit 藍」存檔後讀回仍是 false
        let chosen = PersistedLayout {
            accent_follows_system: false,
            ..PersistedLayout::default()
        };
        let saved = serde_json::to_string(&chosen).expect("serialize");
        let round = parse_and_migrate_layout(&saved).expect("round trip");
        assert!(!round.accent_follows_system);
    }

    #[test]
    fn update_rate_defaults_to_standard_and_round_trips() {
        for old in [
            r#"{"schema_version": 3, "locked": false, "theme": "light"}"#,
            r#"{"schema_version": 3, "locked": false, "theme": "light", "update_rate": "warp"}"#,
            r#"{"schema_version": 3, "locked": false, "theme": "light", "update_rate": 5}"#,
        ] {
            let parsed = parse_and_migrate_layout(old).expect("parses");
            assert_eq!(parsed.update_rate, UpdateRate::Standard, "{old}");
        }
        for update_rate in UpdateRate::ALL {
            let chosen = PersistedLayout {
                update_rate,
                ..PersistedLayout::default()
            };
            let saved = serde_json::to_string(&chosen).expect("serialize");
            let round = parse_and_migrate_layout(&saved).expect("round trip");
            assert_eq!(round.update_rate, update_rate);
        }
    }

    #[test]
    fn shelf_size_is_remembered_and_optional() {
        // 舊設定檔沒有這一項：使用預設尺寸，存檔時也不寫出
        let old = r#"{"schema_version": 3, "locked": false, "theme": "light"}"#;
        let parsed = parse_and_migrate_layout(old).expect("v3 parses");
        assert_eq!(parsed.manager_shelf_size, None);
        let saved = serde_json::to_string(&parsed).expect("serialize");
        assert!(!saved.contains("manager_shelf_size"));
        let chosen = PersistedLayout {
            manager_shelf_size: Some(WidgetSize::Large4x4),
            ..PersistedLayout::default()
        };
        let saved = serde_json::to_string(&chosen).expect("serialize");
        let round = parse_and_migrate_layout(&saved).expect("round trip");
        assert_eq!(round.manager_shelf_size, Some(WidgetSize::Large4x4));
    }

    #[test]
    fn one_odd_value_does_not_reject_the_whole_layout() {
        let raw = r#"{"schema_version": 3, "locked": true, "theme": "light",
            "enabled_widgets": ["com.deskkit.clock"],
            "manager_shelf_size": "gigantic8x8",
            "widget_tone": {"glass_pct": 300}}"#;
        let parsed = parse_and_migrate_layout(raw).expect("layout is kept");
        assert_eq!(parsed.manager_shelf_size, None);
        assert_eq!(parsed.widget_tone.glass_pct, 100);
        assert!(parsed.locked);
        assert_eq!(parsed.enabled_widgets, vec!["com.deskkit.clock"]);
        // JSON 本身壞掉仍然不接受（改讀備份）
        assert_eq!(
            parse_and_migrate_layout(&raw[..raw.len() - 2]).map(|_| ()),
            None
        );
    }

    #[test]
    fn migrates_v1_layout_schema_seamlessly_to_v2() {
        let v1_json = r#"{
            "schema_version": 1,
            "locked": true,
            "theme": "dark",
            "enabled_widgets": ["com.deskkit.clock"],
            "monitor_layouts": {}
        }"#;
        let migrated = parse_and_migrate_layout(v1_json).expect("v1 migrates cleanly");
        assert_eq!(migrated.schema_version, LAYOUT_SCHEMA_VERSION);
        assert!(migrated.locked);
        assert!(migrated.onboarding_completed);
        assert_eq!(migrated.enabled_widgets, vec!["com.deskkit.clock"]);
    }

    #[test]
    fn v2_empty_enabled_list_is_re_onboarded_instead_of_enabling_everything() {
        // 舊版的空清單代表「全部啟用」：遷移後回到未引導狀態，由宿主填入起始組合
        let legacy_all = r#"{
            "schema_version": 2,
            "locked": false,
            "theme": "dark",
            "enabled_widgets": [],
            "onboarding_completed": true
        }"#;
        let migrated = parse_and_migrate_layout(legacy_all).expect("v2 migrates");
        assert_eq!(migrated.schema_version, LAYOUT_SCHEMA_VERSION);
        assert!(!migrated.onboarding_completed);
        assert_eq!(migrated.removed_bundled, Vec::<String>::new());

        // 已有明確清單者不受影響
        let explicit = r#"{
            "schema_version": 2,
            "locked": false,
            "theme": "dark",
            "enabled_widgets": ["com.deskkit.clock", "com.deskkit.weather"],
            "onboarding_completed": true
        }"#;
        let migrated = parse_and_migrate_layout(explicit).expect("v2 migrates");
        assert!(migrated.onboarding_completed);
        assert_eq!(migrated.enabled_widgets.len(), 2);

        // v3 的空清單就是「一個都不顯示」，不再被改寫
        let v3_none = r#"{
            "schema_version": 3,
            "locked": false,
            "theme": "dark",
            "enabled_widgets": [],
            "removed_bundled": ["com.deskkit.stocks"],
            "onboarding_completed": true
        }"#;
        let kept = parse_and_migrate_layout(v3_none).expect("v3 parses");
        assert!(kept.onboarding_completed);
        assert_eq!(kept.enabled_widgets, Vec::<String>::new());
        assert_eq!(kept.removed_bundled, vec!["com.deskkit.stocks"]);
    }

    /// 0.10／0.11 的版面檔沒有「裝過的選用小工具」清單：選用的不安裝，其他照舊；移除過的不會回來。
    #[test]
    fn layouts_from_older_versions_keep_every_choice() {
        use deskkit_common::package::BundledState::{Installed, New, Removed};

        let home = "com.deskkit.home";
        let old = |removed: &str| {
            let raw = format!(
                r#"{{"schema_version": 3, "locked": false, "theme": "dark",
                "enabled_widgets": ["com.deskkit.time"], "removed_bundled": [{removed}],
                "onboarding_completed": true}}"#
            );
            parse_and_migrate_layout(&raw).expect("0.11 layout")
        };
        let state = |layout: &PersistedLayout, id: &str| {
            deskkit_common::package::bundled_state(
                id,
                &layout.removed_bundled,
                &layout.added_bundled,
            )
        };
        let plain = old("");
        assert_eq!(state(&plain, "com.deskkit.stocks"), Installed);
        assert_eq!(state(&plain, home), New);
        assert_eq!(plain.enabled_widgets, ["com.deskkit.time"]);
        let without_stocks = old(r#""com.deskkit.stocks", "com.example.unknown""#);
        assert_eq!(state(&without_stocks, "com.deskkit.stocks"), Removed);
        assert_eq!(state(&without_stocks, "com.deskkit.time"), Installed);

        // 裝了選用的小工具：新版讀回來還在；舊版存檔時不認得的欄位會消失，再升級就是沒裝過
        let mut layout = without_stocks;
        layout.install_to_library(home);
        layout.install_to_library(home);
        assert_eq!(layout.added_bundled, [home]);
        let raw = serde_json::to_string(&layout).expect("json");
        let again = parse_and_migrate_layout(&raw).expect("reload");
        assert_eq!(again, layout);
        let mut older: serde_json::Value = serde_json::from_str(&raw).expect("value");
        assert!(
            older
                .as_object_mut()
                .is_some_and(|o| o.remove("added_bundled").is_some())
        );
        let back = parse_and_migrate_layout(&older.to_string()).expect("downgraded");
        assert_eq!(state(&back, home), New);
        assert_eq!(state(&back, "com.deskkit.stocks"), Removed);
        // 清單內容看不懂時當成沒有，不讓整份版面失敗
        older["added_bundled"] = serde_json::json!({"x": 1});
        let odd = parse_and_migrate_layout(&older.to_string()).expect("odd list");
        assert_eq!(odd.added_bundled, Vec::<String>::new());

        // 移除後再安裝：只回到小工具庫，留在啟用清單裡的鍵不會讓它自己上桌面
        layout.mark_removed(home);
        assert_eq!(state(&layout, home), Removed);
        assert_eq!(layout.added_bundled, Vec::<String>::new());
        layout
            .enabled_widgets
            .extend([home.into(), format!("{home}#2")]);
        layout.install_to_library(home);
        assert_eq!(state(&layout, home), Installed);
        assert_eq!(layout.enabled_widgets, ["com.deskkit.time"]);
    }
}
