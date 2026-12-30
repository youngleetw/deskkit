//! 舊 22 套件 → 新套件的無損遷移：[`LEGACY_MIGRATION_MAP`] 對照表與純函數遷移計畫。
//!
//! # 契約
//! - **版面與設定一起遷移**：[`migrate_instances`] 同時改寫實例鍵與該實例的設定（寫入
//!   [`MODE_CONFIG_KEY`]，並依 [`LegacyPackage::renamed_keys`] 改名），版面資料與其餘設定值原樣帶著走。
//! - **絕不覆寫**：已使用新套件 ID 的實例保留原鍵並先佔位；舊實例只會分到未使用的鍵。
//! - **確定性**：啟用中的實例依清單順序分配，其餘依（套件 ID、序號）排序後分配，與呼叫端的
//!   走訪順序無關。
//! - **冪等**：輸出再遷移一次不會有任何變動。
//! - ID 未改變的套件（`weather`／`stocks`／`ai-usage`／`launcher`）、第三方套件與無法解析的鍵
//!   一律原樣保留，不重新編號、不加設定。
//!
//! # 從仍在使用的套件分出去的模式
//! [`MODE_SPLITS`] 是另一張表：只搬目前設為該模式的實例（呼叫端以 `splits` 指明），來源套件繼續使用，
//! 其餘實例與以套件 ID 記錄的資料都不受影響。
//!
//! # 停用中的實例：[`MigrationPlan::retained`]
//! 宿主啟動時會刪除「不在啟用清單中的 `#n`」的設定、資料與外觀。舊套件的主實例停用時沒有後綴，
//! 不會被清除；遷移後卻可能變成 `#n`。這些新鍵列在 `retained`，宿主必須：
//! 1. 與新的啟用清單在**同一次原子寫入**中存進版面檔的持久欄位，以**聯集**加入，不可用之後
//!    （通常為空）的計畫取代；
//! 2. **每次啟動**都以 [`instance_keys_to_keep`] 的結果作為清除（設定、KV、外觀、位置、通知排程）的
//!    保留清單，而不是只在遷移那一次；
//! 3. 分配新實例時把它們當成已佔用（[`crate::instance::allocate_instance_key`]），否則新實例會拿到
//!    同一個鍵並清掉它的資料；
//! 4. 只在使用者重新啟用或明確刪除該實例、或解除安裝套件時移出清單。
//!
//! 舊版已移除、等待清除的 `#n` 不列入：它們照原規則在下次清除時刪除。情境使用中的 `#n` 由改寫後的
//! 情境檔保留。
//!
//! # 以實例鍵為索引的資料
//! 一律以 [`MigrationPlan::new_key`] 換鍵：`configs/<鍵>.toml`、`widget-data/<鍵>`、尺寸、色調、字型、
//! 各螢幕位置、休眠位置、堆疊成員、情境實例（設定另以 [`LegacyPackage::migrate_config`] 改寫）與
//! 通知排程。
//!
//! # 以套件 ID 為索引的資料
//! | 資料 | 處理 |
//! | --- | --- |
//! | 內建套件移除清單 | [`migrate_removed_packages`] |
//! | 類別覆寫 | [`migrate_package_categories`] |
//! | 通知開關 | [`migrate_package_notifications`] |
//! | 帳號權杖與 iCloud 密碼（`secrets/`） | [`plan_package_moves`]；檔名含套件 ID，密文不綁定名稱 |
//! | 信任紀錄 | **不可搬移**：它證明的是舊 `.cwasm` 與舊 Manifest 的雜湊，不是套件名稱；新檔案必須由官方清單或本機編譯重新取得信任 |
//! | 安全模式允許清單 | **不搬移**：只是當次復原期間對特定第三方程式碼的允許，新程式碼須重新允許 |
//! | 縮圖與元件快取 | **不搬移**：由套件內容重新產生 |
//!
//! 本模組不做 I/O：落盤順序、備份與當機後的續作由宿主負責（`deskkit-app` 的 `package_migration`）。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::family::registry::{
    FAMILIES, FAMILY_OTHER, MODE_CONFIG_KEY, family_by_id, family_of_package, modes_of_package,
};
use crate::instance::{InstanceKey, next_free_index, package_of};
use crate::{WidgetManifest, WidgetSize};

/// 一個整併前的官方套件，以及它在新架構中的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyPackage {
    /// 舊套件 ID
    pub legacy_id: &'static str,
    /// 整合後的套件 ID（四個獨立領域套件與舊 ID 相同）
    pub package_id: &'static str,
    /// 整合當時的模式（[`WidgetVariant::id`]）；`single-device` 後來併進 `multi-device`，
    /// 仍照舊寫入，讀取時由 [`crate::host_options::upgrade`] 換成新的設定
    pub mode: &'static str,
    /// 舊 Manifest 宣告的款式 ID（舊套件退役前仍須通過 [`check_manifest_family`]）
    pub legacy_variant: &'static str,
    /// 舊 Manifest 的預設尺寸：沒有記錄尺寸的實例一直以它顯示，換鍵時必須明確記下，
    /// 否則會改用整合套件的預設尺寸
    pub legacy_size: WidgetSize,
    /// 需要改名的設定鍵（舊鍵、新鍵）：合併後同名但定義不同的鍵改為
    /// `<模式的 snake_case>_<舊鍵>`；未列出的鍵沿用原名
    pub renamed_keys: &'static [(&'static str, &'static str)],
}

impl LegacyPackage {
    /// 套件 ID 是否在整併中改變（`false` 的實例不需遷移）。
    #[must_use]
    pub fn is_renamed(&self) -> bool {
        self.legacy_id != self.package_id
    }

    /// 舊設定鍵在新套件中的名稱。
    #[must_use]
    pub fn new_config_key<'a>(&self, key: &'a str) -> &'a str
    where
        'static: 'a,
    {
        self.renamed_keys
            .iter()
            .find(|(old, _)| *old == key)
            .map_or(key, |(_, new)| *new)
    }

    /// 把舊套件的一份設定改寫成新套件的格式：改名（含 `user_set`）並寫入模式。
    ///
    /// 值不解讀也不修改，加密值可直接傳入。ID 未改變的套件不做任何事。每份設定只應呼叫一次；
    /// 重複呼叫也不會再有變動。
    pub fn migrate_config(&self, config: &mut StoredConfig) {
        if !self.is_renamed() {
            return;
        }
        for (old, new) in self.renamed_keys {
            if let Some(value) = config.values.remove(*old) {
                config.values.insert((*new).to_string(), value);
            }
            if config.user_set.remove(*old) {
                config.user_set.insert((*new).to_string());
            }
        }
        config
            .values
            .insert(MODE_CONFIG_KEY.to_string(), self.mode.to_string());
    }
}

/// 從仍在使用的套件分出去的一個模式：目前設為 `when_mode` 的實例搬到新套件，其餘留在原處。
///
/// 與 [`LEGACY_MIGRATION_MAP`] 分開：來源套件沒有被取代，以套件 ID 記錄的資料（類別、通知開關、
/// 移除清單）是**複製**而不是搬移，帳號憑證不動。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeSplit {
    /// 來源套件 ID（仍在使用）
    pub from_package: &'static str,
    /// 要搬走的模式
    pub when_mode: &'static str,
    /// 新套件 ID
    pub to_package: &'static str,
    /// 在新套件中的模式
    pub new_mode: &'static str,
    /// 來源套件的預設尺寸（用途同 [`LegacyPackage::legacy_size`]）
    pub legacy_size: WidgetSize,
    /// 新套件沒有的設定鍵：不帶走
    pub dropped_keys: &'static [&'static str],
}

impl ModeSplit {
    /// 把來源套件的一份設定改寫成新套件的格式。可重複呼叫。
    pub fn migrate_config(&self, config: &mut StoredConfig) {
        for key in self.dropped_keys {
            config.values.remove(*key);
            config.user_set.remove(*key);
        }
        config
            .values
            .insert(MODE_CONFIG_KEY.to_string(), self.new_mode.to_string());
    }
}

/// 分出去的模式：番茄鐘由「專注與待辦」搬到「計時」。
pub const MODE_SPLITS: &[ModeSplit] = &[ModeSplit {
    from_package: "com.deskkit.focus",
    when_mode: "pomodoro",
    to_package: "com.deskkit.timer",
    new_mode: "pomodoro",
    legacy_size: WidgetSize::Medium4x2,
    dropped_keys: &[
        "todo_layout",
        "google_client_id",
        "google_client_secret",
        "ms_client_id",
        "apple_id",
        "apple_app_password",
        "notes_raw",
        "todo_state",
        "todo_account_state",
        crate::todo_wire::EDITS_KEY,
    ],
}];

/// 這個實例所屬的套件有模式分出去時的規則（不論實例目前是哪一個模式）；不合法的鍵回傳 `None`。
#[must_use]
pub fn split_source(key: &str) -> Option<&'static ModeSplit> {
    InstanceKey::parse(key)?;
    let package = package_of(key);
    MODE_SPLITS
        .iter()
        .find(|split| split.from_package == package)
}

/// 目前模式為 `mode` 的實例要搬到哪裡；沒有記錄模式的實例是來源套件的第一個模式，不搬。
#[must_use]
pub fn mode_split(key: &str, mode: Option<&str>) -> Option<&'static ModeSplit> {
    split_source(key).filter(|split| mode == Some(split.when_mode))
}

/// 一個實例換鍵的依據。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRule {
    /// 舊套件整併
    Legacy(&'static LegacyPackage),
    /// 模式分出去成為新套件
    Split(&'static ModeSplit),
}

impl KeyRule {
    /// `key` 已確定要換鍵（在計畫或日誌裡）時的依據。
    #[must_use]
    pub fn of_moved(key: &str) -> Option<Self> {
        renamed_legacy(key)
            .map(Self::Legacy)
            .or_else(|| split_source(key).map(Self::Split))
    }

    /// 設定為 `mode` 的實例是否要換鍵。
    #[must_use]
    pub fn for_mode(key: &str, mode: Option<&str>) -> Option<Self> {
        renamed_legacy(key)
            .map(Self::Legacy)
            .or_else(|| mode_split(key, mode).map(Self::Split))
    }

    /// 新套件 ID。
    #[must_use]
    pub const fn package_id(self) -> &'static str {
        match self {
            Self::Legacy(legacy) => legacy.package_id,
            Self::Split(split) => split.to_package,
        }
    }

    /// 新套件中的模式。
    #[must_use]
    pub const fn mode(self) -> &'static str {
        match self {
            Self::Legacy(legacy) => legacy.mode,
            Self::Split(split) => split.new_mode,
        }
    }

    /// 沒有記錄尺寸的實例原本顯示的尺寸。
    #[must_use]
    pub const fn legacy_size(self) -> WidgetSize {
        match self {
            Self::Legacy(legacy) => legacy.legacy_size,
            Self::Split(split) => split.legacy_size,
        }
    }

    /// 把設定改寫成新套件的格式。
    pub fn migrate_config(self, config: &mut StoredConfig) {
        match self {
            Self::Legacy(legacy) => legacy.migrate_config(config),
            Self::Split(split) => split.migrate_config(config),
        }
    }
}

/// 分出去的模式的一個實例要怎麼處理（由宿主依設定與情境的內容判斷）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitScope {
    /// 桌面上的就是要搬走的模式：整個實例搬到新鍵
    Moved,
    /// 桌面上的留在原處，只有情境裡用到要搬走的模式：情境改用新鍵，資料複製一份
    ScenesOnly,
}

/// 一份設定檔的內容（磁碟上的原始值，機密可維持加密）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredConfig {
    /// 設定值
    pub values: BTreeMap<String, String>,
    /// 使用者親自輸入過的鍵（見 [`crate::widget_config`]）
    pub user_set: BTreeSet<String>,
}

/// 舊套件 ID →（新套件 ID、模式）的確定性對照表（22 條，涵蓋全部舊官方套件）。
pub const LEGACY_MIGRATION_MAP: &[LegacyPackage] = &[
    LegacyPackage {
        legacy_id: "com.deskkit.system-usage",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.system-monitor",
        mode: "overview",
        legacy_variant: "overview",
        renamed_keys: &[("high_load_threshold", "overview_high_load_threshold")],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.cpu-cores",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.system-monitor",
        mode: "cpu",
        legacy_variant: "cpu-cores",
        renamed_keys: &[
            ("high_load_threshold", "cpu_high_load_threshold"),
            ("show_temperature", "cpu_show_temperature"),
            ("display_style", "cpu_display_style"),
        ],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.memory",
        legacy_size: WidgetSize::Small2x2,
        package_id: "com.deskkit.system-monitor",
        mode: "memory",
        legacy_variant: "memory",
        renamed_keys: &[("display_style", "memory_display_style")],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.gpu-monitor",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.system-monitor",
        mode: "gpu",
        legacy_variant: "gpu",
        renamed_keys: &[
            ("high_load_threshold", "gpu_high_load_threshold"),
            ("show_temperature", "gpu_show_temperature"),
            ("display_style", "gpu_display_style"),
        ],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.top-processes",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.system-monitor",
        mode: "processes",
        legacy_variant: "processes",
        renamed_keys: &[("display_style", "processes_display_style")],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.storage",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.io-network",
        mode: "disk-space",
        legacy_variant: "disk-space",
        renamed_keys: &[("display_style", "disk_space_display_style")],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.disk-activity",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.io-network",
        mode: "disk-io",
        legacy_variant: "disk-io",
        renamed_keys: &[("display_style", "disk_io_display_style")],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.network-status",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.io-network",
        mode: "network",
        legacy_variant: "network",
        renamed_keys: &[("display_style", "network_display_style")],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.battery",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.power",
        mode: "multi-device",
        legacy_variant: "multi-device",
        renamed_keys: &[("display_style", "multi_device_display_style")],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.device-battery",
        legacy_size: WidgetSize::Small2x2,
        package_id: "com.deskkit.power",
        mode: "single-device",
        legacy_variant: "single-device",
        renamed_keys: &[("display_style", "single_device_display_style")],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.calendar",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.time",
        mode: "calendar",
        legacy_variant: "calendar",
        renamed_keys: &[
            ("show_lunar", "calendar_show_lunar"),
            ("display_style", "calendar_display_style"),
        ],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.clock",
        legacy_size: WidgetSize::Small2x2,
        package_id: "com.deskkit.time",
        mode: "clock",
        legacy_variant: "clock-lunar",
        renamed_keys: &[
            ("show_lunar", "clock_show_lunar"),
            ("display_style", "clock_display_style"),
        ],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.countdown",
        legacy_size: WidgetSize::Small2x2,
        package_id: "com.deskkit.time",
        mode: "countdown",
        legacy_variant: "countdown",
        renamed_keys: &[("display_style", "countdown_display_style")],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.time-progress",
        legacy_size: WidgetSize::Small2x2,
        package_id: "com.deskkit.time",
        mode: "progress",
        legacy_variant: "time-progress",
        renamed_keys: &[("display_style", "progress_display_style")],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.notes-todo",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.focus",
        mode: "todo",
        legacy_variant: "todo",
        renamed_keys: &[],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.pomodoro",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.timer",
        mode: "pomodoro",
        legacy_variant: "pomodoro",
        renamed_keys: &[],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.media-player",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.media",
        mode: "now-playing",
        legacy_variant: "now-playing",
        renamed_keys: &[],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.quick-actions",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.media",
        mode: "volume-mixer",
        legacy_variant: "volume-mixer",
        renamed_keys: &[],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.weather",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.weather",
        mode: "forecast",
        legacy_variant: "weather",
        renamed_keys: &[],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.stocks",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.stocks",
        mode: "watchlist",
        legacy_variant: "stocks",
        renamed_keys: &[],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.ai-usage",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.ai-usage",
        mode: "usage",
        legacy_variant: "ai-usage",
        renamed_keys: &[],
    },
    LegacyPackage {
        legacy_id: "com.deskkit.launcher",
        legacy_size: WidgetSize::Medium4x2,
        package_id: "com.deskkit.launcher",
        mode: "grid",
        legacy_variant: "launcher",
        renamed_keys: &[],
    },
];

/// 依套件 ID（或含 `#n` 後綴的實例鍵）查詢舊套件對照；不是舊官方套件時回傳 `None`。
#[must_use]
pub fn legacy_package(key: &str) -> Option<&'static LegacyPackage> {
    let package = package_of(key);
    LEGACY_MIGRATION_MAP
        .iter()
        .find(|legacy| legacy.legacy_id == package)
}

/// 需要改名的舊實例；ID 未變的套件、第三方套件與不合法的鍵回傳 `None`。
#[must_use]
pub fn renamed_legacy(key: &str) -> Option<&'static LegacyPackage> {
    InstanceKey::parse(key)?;
    legacy_package(key).filter(|legacy| legacy.is_renamed())
}

/// 早期版面檔以 stem 記錄的小工具（`widget_system_usage`）對應的舊套件 ID；不是 ID 有改變的
/// 舊官方小工具時回傳 `None`。只做完整比對：舊套件退役後已無法從註冊表推斷。
#[must_use]
pub fn legacy_id_of_stem(stem: &str) -> Option<&'static str> {
    let tail = stem.strip_prefix("widget_")?.replace('_', "-");
    // 待辦便條的程式庫名稱與套件 ID 不同
    let tail = if tail == "notes" {
        "notes-todo"
    } else {
        tail.as_str()
    };
    LEGACY_MIGRATION_MAP
        .iter()
        .filter(|legacy| legacy.is_renamed())
        .map(|legacy| legacy.legacy_id)
        .find(|id| id.strip_prefix("com.deskkit.") == Some(tail))
}

/// 單一實例的換鍵結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMigration {
    /// 舊實例鍵
    pub old_key: String,
    /// 新實例鍵
    pub new_key: String,
    /// 換鍵的依據（以 [`KeyRule::migrate_config`] 改寫這個實例的設定）
    pub rule: KeyRule,
    /// 舊鍵留在版面上、只有情境改用新鍵（見 [`SplitScope::ScenesOnly`]）
    pub scenes_only: bool,
}

/// 遷移計畫：哪些實例鍵要換成什麼（不含未變動的鍵）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
pub struct MigrationPlan {
    /// 要換鍵的實例，依分配順序排列
    pub entries: Vec<KeyMigration>,
    /// 停用中、但清除流程必須保留的**新**實例鍵（宿主的義務見模組說明）
    pub retained: Vec<String>,
    /// 非官方套件或格式不合法的鍵（原樣保留）
    pub unknown: Vec<String>,
    /// 目標套件的序號已用完而無法換鍵的舊實例（原樣保留，不遺失）
    pub unallocated: Vec<String>,
}

impl MigrationPlan {
    /// 沒有任何鍵需要變動（已遷移完成，或本來就沒有舊套件）。
    #[must_use]
    pub fn is_noop(&self) -> bool {
        self.entries.is_empty()
    }

    /// 舊實例鍵的換鍵結果；不需變動時回傳 `None`。
    #[must_use]
    pub fn entry(&self, key: &str) -> Option<&KeyMigration> {
        self.entries.iter().find(|entry| entry.old_key == key)
    }

    /// 只含版面也要換鍵的項目（不含只有情境換鍵的）。
    pub fn for_layout(&self) -> Self {
        let mut plan = self.clone();
        plan.entries.retain(|entry| !entry.scenes_only);
        plan
    }

    /// 遷移後的實例鍵；不需變動的鍵原樣回傳。
    #[must_use]
    pub fn new_key<'a>(&'a self, key: &'a str) -> &'a str {
        self.entry(key).map_or(key, |entry| entry.new_key.as_str())
    }
}

/// 計算換鍵計畫。
///
/// `enabled` 為啟用清單（順序決定誰優先取得無後綴的鍵）；`others` 為其餘仍有版面或設定資料的
/// 實例鍵（停用中、情境使用中…），順序不影響結果。**所有**仍在使用的鍵都必須傳入，
/// 計畫才能保證不與它們衝突。
///
/// `splits` 為要依 [`MODE_SPLITS`] 處理的實例；它們的舊鍵仍然佔位（來源套件還在使用，不可在這次分給
/// 別的實例）。
pub fn plan_instance_migration(
    enabled: &[String],
    others: &[String],
    splits: &BTreeMap<String, SplitScope>,
) -> MigrationPlan {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut ordered: Vec<&str> = enabled
        .iter()
        .map(String::as_str)
        .filter(|key| seen.insert(key))
        .collect();
    let mut rest: Vec<&str> = others
        .iter()
        .map(String::as_str)
        .filter(|key| seen.insert(key))
        .collect();
    // `#10` 必須排在 `#2` 之後，所以比對序號而不是字串
    rest.sort_by_key(|key| {
        let index = InstanceKey::parse(key).map_or(u16::MAX, |parsed| parsed.index());
        (package_of(key), index, *key)
    });
    ordered.extend(rest);

    let mut plan = MigrationPlan::default();
    // 不換鍵的實例先佔位，舊實例永遠不會蓋掉它們
    let mut used: HashMap<&str, BTreeSet<u16>> = HashMap::new();
    for key in &ordered {
        if renamed_legacy(key).is_none() {
            if let Some(parsed) = InstanceKey::parse(key) {
                used.entry(package_of(key))
                    .or_default()
                    .insert(parsed.index());
            }
            if family_of_package(key).is_none() || InstanceKey::parse(key).is_none() {
                plan.unknown.push((*key).to_string());
            }
        }
    }
    let scope_of = |key: &str| splits.get(key).filter(|_| split_source(key).is_some());
    // 只有情境用到的副本最後分配：桌面上的優先取得無後綴的鍵
    let copies = |key: &&&str| scope_of(key) == Some(&SplitScope::ScenesOnly);
    let (last, first): (Vec<&&str>, Vec<&&str>) = ordered.iter().partition(copies);
    for key in first.into_iter().chain(last) {
        let scope = scope_of(key);
        let rule = match (renamed_legacy(key), scope) {
            (Some(legacy), _) => KeyRule::Legacy(legacy),
            (None, Some(_)) => match split_source(key) {
                Some(split) => KeyRule::Split(split),
                None => continue,
            },
            (None, None) => continue,
        };
        let package_id = rule.package_id();
        let taken = used.entry(package_id).or_default();
        let index = if taken.contains(&1) {
            next_free_index(taken.iter().copied())
        } else {
            Some(1)
        };
        let Some(new_key) = index.and_then(|n| InstanceKey::new(package_id, n)) else {
            plan.unallocated.push((*key).to_string());
            continue;
        };
        taken.insert(new_key.index());
        let scenes_only = scope == Some(&SplitScope::ScenesOnly);
        // 停用的舊主實例原本不會被清除；停用的舊 `#n` 則是已移除、等待清除的實例
        if !new_key.is_primary()
            && !scenes_only
            && package_of(key) == *key
            && !enabled.iter().any(|e| e == key)
        {
            plan.retained.push(new_key.to_string());
        }
        plan.entries.push(KeyMigration {
            old_key: (*key).to_string(),
            new_key: new_key.to_string(),
            rule,
            scenes_only,
        });
    }
    plan
}

/// 啟動清除流程必須保留的實例鍵：啟用中、[`MigrationPlan::retained`] 累積下來的，以及情境使用中的。
#[must_use]
pub fn instance_keys_to_keep<'a>(
    enabled: &'a [String],
    retained: &'a [String],
    scene_keys: &'a [String],
) -> BTreeSet<&'a str> {
    [enabled, retained, scene_keys]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect()
}

/// 一個實例的完整持久化狀態：版面資料與設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredInstance<L> {
    /// 實例鍵
    pub instance_key: String,
    /// 是否啟用
    pub enabled: bool,
    /// 呼叫端的版面資料（座標、尺寸、色調…）；遷移不解讀、不修改
    pub layout: L,
    /// 該實例的設定（沒有設定檔時為 `None`）
    pub config: Option<StoredConfig>,
}

/// 遷移一組實例：換鍵、改寫設定，版面原樣保留；數量與順序不變。
///
/// 純函數且冪等（保證見模組說明）。`instances` 必須包含所有仍有資料的實例。
pub fn migrate_instances<L>(
    instances: Vec<StoredInstance<L>>,
) -> (Vec<StoredInstance<L>>, MigrationPlan) {
    let keys = |enabled: bool| -> Vec<String> {
        instances
            .iter()
            .filter(|item| item.enabled == enabled)
            .map(|item| item.instance_key.clone())
            .collect()
    };
    let splits = instances
        .iter()
        .filter(|item| {
            let mode = item
                .config
                .as_ref()
                .and_then(|c| c.values.get(MODE_CONFIG_KEY));
            mode_split(&item.instance_key, mode.map(String::as_str)).is_some()
        })
        .map(|item| (item.instance_key.clone(), SplitScope::Moved))
        .collect();
    let plan = plan_instance_migration(&keys(true), &keys(false), &splits);
    let migrated = instances
        .into_iter()
        .map(|mut item| {
            if let Some(entry) = plan.entry(&item.instance_key) {
                item.instance_key.clone_from(&entry.new_key);
                entry
                    .rule
                    .migrate_config(item.config.get_or_insert_default());
            }
            item
        })
        .collect();
    (migrated, plan)
}

/// 遷移「使用者移除的內建套件」清單（套件 ID，不是實例鍵）。
///
/// 整合套件只有在它**全部**的舊套件都被移除時才視為已移除；只移除其中幾個時，整合套件必須保留，
/// 否則使用者仍在使用的其他模式會一起消失。其他項目原樣保留。
#[must_use]
pub fn migrate_removed_packages(removed: &[String]) -> Vec<String> {
    let mut out: Vec<String> = removed
        .iter()
        .filter(|id| legacy_package(id).is_none_or(|legacy| !legacy.is_renamed()))
        .cloned()
        .collect();
    for family in FAMILIES {
        let mut members = renamed_members(family.package_id).peekable();
        let all_removed = members.peek().is_some()
            && members.all(|legacy| removed.iter().any(|id| id == legacy.legacy_id));
        if all_removed && !out.iter().any(|id| id == family.package_id) {
            out.push(family.package_id.to_string());
        }
    }
    out
}

/// 某個整合套件的舊成員（只含 ID 有改變的），依對照表順序。
fn renamed_members(package_id: &str) -> impl Iterator<Item = &'static LegacyPackage> + '_ {
    LEGACY_MIGRATION_MAP
        .iter()
        .filter(move |legacy| legacy.package_id == package_id && legacy.is_renamed())
}

/// 遷移類別覆寫（套件 ID → 類別 ID）。
///
/// 整合套件只能有一個類別。多個舊套件的覆寫不同時，依序採用：
/// 1. 整合套件本身已有的覆寫；
/// 2. 使用者自訂類別（`custom:*`）優先於內建類別——那是使用者刻意建立的分類；
/// 3. 其中有實例啟用的套件優先，依啟用清單順序；其餘依對照表順序。
///
/// 沒有覆寫的舊套件不參與：例如 `cpu-cores` 在 `custom:1`、`memory` 維持預設時，整合後的
/// 系統監測歸入 `custom:1`。`enabled` 為遷移**前**的啟用清單。
#[must_use]
pub fn migrate_package_categories(
    overrides: &BTreeMap<String, String>,
    enabled: &[String],
) -> BTreeMap<String, String> {
    let mut out = without_renamed(overrides);
    for family in FAMILIES {
        let winner = renamed_members(family.package_id)
            .filter_map(|legacy| Some((legacy, overrides.get(legacy.legacy_id)?)))
            // `min_by_key` 同分時取第一個，也就是對照表順序
            .min_by_key(|(legacy, category)| {
                let rank = enabled
                    .iter()
                    .position(|key| package_of(key) == legacy.legacy_id)
                    .unwrap_or(usize::MAX);
                (!category.starts_with("custom:"), rank)
            });
        if let Some((_, category)) = winner {
            out.entry(family.package_id.to_string())
                .or_insert_with(|| category.clone());
        }
    }
    out
}

/// 遷移各套件的通知開關。
///
/// 整合套件已有設定時沿用；否則只要有一個舊套件被使用者關閉就關閉——絕不重新開啟使用者關掉的通知。
#[must_use]
pub fn migrate_package_notifications(
    per_package: &BTreeMap<String, bool>,
) -> BTreeMap<String, bool> {
    let mut out = without_renamed(per_package);
    for family in FAMILIES {
        let merged = renamed_members(family.package_id)
            .filter_map(|legacy| per_package.get(legacy.legacy_id).copied())
            .reduce(|a, b| a && b);
        if let Some(on) = merged {
            out.entry(family.package_id.to_string()).or_insert(on);
        }
    }
    out
}

/// 有實例依 [`MODE_SPLITS`] 搬走時，把來源套件的設定（類別、通知開關…）複製給新套件；
/// 新套件已有設定時沿用，來源套件的不動。`moved` 為搬走的舊實例鍵。
pub fn copy_split_records<'k, T: Clone>(
    by_package: &mut BTreeMap<String, T>,
    moved: impl IntoIterator<Item = &'k str>,
) {
    for split in moved.into_iter().filter_map(split_source) {
        if let Some(value) = by_package.get(split.from_package).cloned() {
            by_package
                .entry(split.to_package.to_string())
                .or_insert(value);
        }
    }
}

/// 去掉已改名的舊套件，其餘項目原樣保留。
fn without_renamed<T: Clone>(by_package: &BTreeMap<String, T>) -> BTreeMap<String, T> {
    by_package
        .iter()
        .filter(|(id, _)| legacy_package(id).is_none_or(|legacy| !legacy.is_renamed()))
        .map(|(id, value)| (id.clone(), value.clone()))
        .collect()
}

/// 以套件 ID 命名、不能合併的資料（帳號權杖、iCloud 密碼）該從哪個 ID 搬到哪個 ID。
///
/// `owners` 為目前擁有**同一種**資料的套件 ID（每種憑證分開計算）。目標已有資料時不搬移（絕不覆寫）；
/// 同一目標有多個來源時只搬對照表順序的第一個。未列出的來源原樣留在原處，由呼叫端決定去留。
#[must_use]
pub fn plan_package_moves(owners: &[String]) -> Vec<(&'static str, &'static str)> {
    let owns = |id: &str| owners.iter().any(|owner| owner == id);
    FAMILIES
        .iter()
        .filter(|family| !owns(family.package_id))
        .filter_map(|family| {
            renamed_members(family.package_id)
                .find(|legacy| owns(legacy.legacy_id))
                .map(|legacy| (legacy.legacy_id, legacy.package_id))
        })
        .collect()
}

/// 驗證 Manifest 宣告的 `family`／`variant` 與註冊表的一致性。
///
/// 規則：
/// - 兩者皆空＝未宣告（向後相容），直接通過；
/// - 僅宣告其一 → 錯誤（必須成對出現；[`WidgetManifest::validate`] 亦會先擋下）；
/// - 家族 ID 必須是官方家族之一或後備家族 `other`；
/// - 官方套件的家族必須與註冊表一致，款式必須是該套件的模式之一；
///   尚未退役的舊套件則必須宣告它原本的款式（零漂移）；
/// - 第三方套件（非內建）可歸入 `other`，款式 ID 為任意合法 ID 字串
///   （以英數字開頭結尾、僅含 `a-z`、`0-9`、`-`、`_`）。
///
/// # Errors
/// 違規時回傳繁體中文錯誤說明。
pub fn check_manifest_family(manifest: &WidgetManifest) -> Result<(), String> {
    let family_id = manifest.widget.family.trim();
    let variant_id = manifest.widget.variant.trim();
    if family_id.is_empty() && variant_id.is_empty() {
        return Ok(());
    }
    if family_id.is_empty() || variant_id.is_empty() {
        return Err("widget.family 與 widget.variant 必須成對宣告（只填其中一個）".to_string());
    }
    if family_id != FAMILY_OTHER.id && family_by_id(family_id).is_none() {
        return Err(format!(
            "未知的家族 ID '{family_id}'：必須是官方家族之一，或後備家族 '{}'",
            FAMILY_OTHER.id
        ));
    }
    let package_id = manifest.widget.id.as_str();
    if let Some((family, _)) = family_of_package(package_id) {
        let mut allowed: Vec<&str> = modes_of_package(package_id).map(|mode| mode.id).collect();
        let mut families = vec![family.id];
        if let Some(legacy) = legacy_package(package_id) {
            allowed.push(legacy.legacy_variant);
            // 番茄鐘的舊套件宣告的是當時的家族「專注與待辦」
            if legacy.mode == "pomodoro" {
                families.push("focus-tasks");
            }
        }
        if !families.contains(&family_id) || !allowed.contains(&variant_id) {
            return Err(format!(
                "內建套件 '{package_id}' 宣告的家族／款式（{family_id}/{variant_id}）與註冊表（{}/{}）不一致",
                family.id,
                allowed.join("|")
            ));
        }
        return Ok(());
    }
    if !is_valid_variant_id(variant_id) {
        return Err(format!(
            "第三方套件的款式 ID '{variant_id}' 不合法：必須以英數字開頭與結尾，僅含 a-z、0-9、'-'、'_'，且長度不超過 {}",
            crate::widget_id::MAX_WIDGET_ID_LEN
        ));
    }
    Ok(())
}

/// 第三方款式 ID 的格式檢查（單段英數字識別碼：見 [`crate::widget_id`] 的段規則）。
fn is_valid_variant_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= crate::widget_id::MAX_WIDGET_ID_LEN
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-' || *byte == b'_')
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::family::registry::{VARIANTS, resolve_variant, variant_by_id};
    use crate::instance;
    use crate::{ManifestRefreshSection, ManifestWidgetSection, RefreshMode, WidgetSize};
    use semver::Version;

    fn strings(keys: &[&str]) -> Vec<String> {
        keys.iter().map(ToString::to_string).collect()
    }

    fn stored(key: &str, enabled: bool, layout: u32) -> StoredInstance<u32> {
        StoredInstance {
            instance_key: key.to_string(),
            enabled,
            layout,
            config: Some(StoredConfig {
                values: BTreeMap::from([
                    ("display_style".to_string(), format!("style-{layout}")),
                    ("host_injected".to_string(), layout.to_string()),
                ]),
                user_set: strings(&["display_style"]).into_iter().collect(),
            }),
        }
    }

    fn mode_of(item: &StoredInstance<u32>) -> Option<&str> {
        item.config
            .as_ref()
            .and_then(|config| config.values.get(MODE_CONFIG_KEY))
            .map(String::as_str)
    }

    /// 除了改名與新增的模式之外，設定值與 `user_set` 一個都不能少、不能多。
    fn assert_config_carried_over(
        legacy: &LegacyPackage,
        old: &StoredInstance<u32>,
        new: &StoredInstance<u32>,
    ) {
        let old = old.config.as_ref().expect("old config");
        let new = new.config.as_ref().expect("new config");
        assert_eq!(new.values.len(), old.values.len() + 1);
        assert_eq!(new.user_set.len(), old.user_set.len());
        for (key, value) in &old.values {
            assert_eq!(new.values.get(legacy.new_config_key(key)), Some(value));
        }
        for key in &old.user_set {
            assert!(new.user_set.contains(legacy.new_config_key(key)), "{key}");
        }
    }

    /// 整併前各舊套件的 Manifest 快照（`tests/fixtures/legacy-manifests`）；舊套件目錄退役後仍可核對。
    fn legacy_manifest_fields(legacy_id: &str) -> Vec<crate::WidgetConfigField> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/legacy-manifests")
            .join(format!("{legacy_id}.toml"));
        let raw = std::fs::read_to_string(&path).expect("legacy manifest snapshot");
        WidgetManifest::from_toml_str(&raw)
            .expect("legacy manifest")
            .config
    }

    /// 舊套件的預設尺寸與快照一致，且整合套件支援舊套件的每一種尺寸（桌面上的卡片不會變大變小）。
    #[test]
    fn 舊尺寸全部保留() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let read = |path: std::path::PathBuf| {
            let raw = std::fs::read_to_string(&path).expect("manifest");
            WidgetManifest::from_toml_str(&raw).expect("parse").widget
        };
        for legacy in LEGACY_MIGRATION_MAP.iter().filter(|l| l.is_renamed()) {
            let id = legacy.legacy_id;
            let old = read(
                root.join("tests/fixtures/legacy-manifests")
                    .join(format!("{id}.toml")),
            );
            assert_eq!(old.default_size, legacy.legacy_size, "{id}");
            let dir = legacy.package_id.replace("com.deskkit.", "widget-");
            let new = read(root.join("../../widgets").join(dir).join("manifest.toml"));
            for size in &old.sizes {
                assert!(new.sizes.contains(size), "{id} {size:?}");
            }
        }
    }

    #[test]
    fn 早期版面的名稱對應到舊套件() {
        for (stem, id) in [
            ("widget_system_usage", Some("com.deskkit.system-usage")),
            ("widget_battery", Some("com.deskkit.battery")),
            ("widget_notes", Some("com.deskkit.notes-todo")),
            ("widget_weather", None),
            ("widget_other", None),
            ("com.deskkit.clock", None),
        ] {
            assert_eq!(legacy_id_of_stem(stem), id, "{stem}");
        }
    }

    /// 整合套件的 Manifest 必須接得住遷移過來的設定：每個舊鍵（改名後）都已宣告、型別相同，
    /// 且舊的選項與數值範圍仍然合法。尚未建立的整合套件略過。
    #[test]
    fn 整合套件宣告了所有遷移過來的設定() {
        let widgets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../widgets");
        let mut checked = std::collections::BTreeSet::new();
        for dir in std::fs::read_dir(widgets).expect("widgets").flatten() {
            let Ok(raw) = std::fs::read_to_string(dir.path().join("manifest.toml")) else {
                continue;
            };
            let manifest = WidgetManifest::from_toml_str(&raw).expect("manifest");
            let id = manifest.widget.id.as_str();
            let members: Vec<_> = renamed_members(id).collect();
            if members.is_empty() {
                continue;
            }
            checked.insert(id.to_string());
            let find = |key: &str| manifest.config.iter().find(|f| f.key == key);
            let expected: Vec<&str> = modes_of_package(id).map(|m| m.id).collect();
            match find(MODE_CONFIG_KEY) {
                Some(mode) => {
                    let declared: Vec<&str> =
                        mode.options.iter().map(|o| o.value.as_str()).collect();
                    assert_eq!(declared, expected, "{id} modes");
                }
                // 只有一種內容的套件不必讓使用者選
                None => assert_eq!(expected.len(), 1, "{id} modes"),
            }
            for legacy in members {
                for old in legacy_manifest_fields(legacy.legacy_id) {
                    let key = legacy.new_config_key(&old.key);
                    let new = find(key);
                    assert!(new.is_some(), "{id} 缺少設定 {key}");
                    let Some(new) = new else { continue };
                    assert_eq!(new.field_type, old.field_type, "{id} {key}");
                    // 沒改過這項設定的使用者沿用預設值：預設改變等於默默改變行為
                    assert_eq!(new.default, old.default, "{id} {key} 預設值");
                    assert_eq!(new.step, old.step, "{id} {key} 步進");
                    for option in &old.options {
                        assert!(
                            new.options.iter().any(|o| o.value == option.value),
                            "{id} {key} 不再接受 {}",
                            option.value
                        );
                    }
                    assert!(
                        new.min.is_none_or(|n| old.min.is_some_and(|o| n <= o)),
                        "{id} {key}"
                    );
                    assert!(
                        new.max.is_none_or(|n| old.max.is_some_and(|o| n >= o)),
                        "{id} {key}"
                    );
                }
            }
        }
        let expected: std::collections::BTreeSet<String> = FAMILIES
            .iter()
            .filter(|f| renamed_members(f.package_id).next().is_some())
            .map(|f| f.package_id.to_string())
            .collect();
        assert_eq!(expected.len(), 7);
        assert_eq!(checked, expected);
    }

    /// 以真實 Manifest 核對改名表：合併後共用的鍵必須型別、選項、範圍與預設值都相同；
    /// 改名的鍵必須真的存在、遵守命名規則，且機密判定不變（否則會改以明文落地）。
    #[test]
    fn 改名表與舊_manifest_一致且合併後沒有衝突() {
        for family in FAMILIES {
            let mut merged: BTreeMap<String, crate::WidgetConfigField> = BTreeMap::new();
            for legacy in renamed_members(family.package_id) {
                let fields = legacy_manifest_fields(legacy.legacy_id);
                for (old, new) in legacy.renamed_keys {
                    assert!(fields.iter().any(|f| f.key == *old), "{old}");
                    assert_eq!(*new, format!("{}_{old}", legacy.mode.replace('-', "_")));
                    assert_eq!(
                        crate::is_sensitive_config_key(old),
                        crate::is_sensitive_config_key(new)
                    );
                }
                for field in fields {
                    let key = legacy.new_config_key(&field.key).to_string();
                    assert_ne!(key, MODE_CONFIG_KEY);
                    let Some(other) = merged.get(&key) else {
                        merged.insert(key, field);
                        continue;
                    };
                    let shape = |f: &crate::WidgetConfigField| {
                        let mut f = f.clone();
                        f.description = String::new();
                        format!("{f:?}")
                    };
                    assert_eq!(shape(other), shape(&field), "{} {key}", family.package_id);
                }
            }
        }
    }

    #[test]
    fn 設定改名含使用者輸入標記且重複執行不變() {
        let clock = legacy_package("com.deskkit.clock").expect("clock");
        let mut config = StoredConfig {
            values: BTreeMap::from([
                ("display_style".to_string(), "digits".to_string()),
                ("show_lunar".to_string(), "false".to_string()),
                ("use_24h".to_string(), "false".to_string()),
            ]),
            user_set: strings(&["show_lunar", "use_24h"]).into_iter().collect(),
        };
        clock.migrate_config(&mut config);
        let expected = StoredConfig {
            values: BTreeMap::from([
                ("clock_display_style".to_string(), "digits".to_string()),
                ("clock_show_lunar".to_string(), "false".to_string()),
                ("use_24h".to_string(), "false".to_string()),
                ("mode".to_string(), "clock".to_string()),
            ]),
            user_set: strings(&["clock_show_lunar", "use_24h"])
                .into_iter()
                .collect(),
        };
        assert_eq!(config, expected);
        clock.migrate_config(&mut config);
        assert_eq!(config, expected);
        // ID 未變的套件：設定完全不動
        let weather = legacy_package("com.deskkit.weather").expect("weather");
        let mut untouched = StoredConfig::default();
        weather.migrate_config(&mut untouched);
        assert_eq!(untouched, StoredConfig::default());
    }

    /// 宿主啟動清除規則的模型（deskkit-app `removal::sweep_removed_instances`）：
    /// 刪除磁碟上不在保留清單中的 `#n`；沒有後綴的鍵永遠不刪。
    fn sweep_model(disk: &mut BTreeSet<String>, keep: &BTreeSet<&str>) {
        disk.retain(|key| {
            InstanceKey::parse(key).is_none_or(|k| k.is_primary()) || keep.contains(key.as_str())
        });
    }

    #[test]
    fn 停用中的實例在之後每次啟動的清除中都保留() {
        // 時鐘啟用；行事曆停用但存有訂閱網址；`clock#2` 是上次移除、等待清除的副本
        let (after, plan) = migrate_instances(vec![
            stored("com.deskkit.clock", true, 1),
            stored("com.deskkit.calendar", false, 2),
            stored("com.deskkit.clock#2", false, 3),
        ]);
        assert_eq!(after[1].instance_key, "com.deskkit.time#2");
        assert_eq!(plan.retained, strings(&["com.deskkit.time#2"]));
        let all: BTreeSet<String> = after.iter().map(|i| i.instance_key.clone()).collect();
        let enabled = strings(&["com.deskkit.time"]);

        // 沒有遵守契約時，行事曆的資料確實會被刪除（模型有效）
        let mut naive = all.clone();
        sweep_model(&mut naive, &instance_keys_to_keep(&enabled, &[], &[]));
        assert!(!naive.contains("com.deskkit.time#2"));

        let mut disk = all;
        let mut retained: Vec<String> = Vec::new();
        for launch in 1..=3 {
            // 第一次啟動取得計畫；之後重跑沒有新內容，聯集不會清空既有清單
            let new = if launch == 1 {
                plan.retained.clone()
            } else {
                let again = plan_instance_migration(&enabled, &retained, &BTreeMap::new());
                assert!(again.is_noop());
                again.retained
            };
            retained.extend(new);
            sweep_model(&mut disk, &instance_keys_to_keep(&enabled, &retained, &[]));
            assert_eq!(
                disk.iter().map(String::as_str).collect::<Vec<_>>(),
                ["com.deskkit.time", "com.deskkit.time#2"],
                "第 {launch} 次啟動"
            );
        }
        // 新增的實例不可拿到保留中的鍵
        let occupied = instance_keys_to_keep(&enabled, &retained, &[]);
        let next = instance::allocate_instance_key("com.deskkit.time", occupied);
        assert_eq!(next.map(|k| k.index()), Some(3));
    }

    #[test]
    fn 停用中的實例取得主鍵時不需要保留清單() {
        let plan =
            plan_instance_migration(&[], &strings(&["com.deskkit.calendar"]), &BTreeMap::new());
        assert_eq!(plan.entries[0].new_key, "com.deskkit.time");
        assert_eq!(plan.retained.len(), 0);
    }

    fn owned<T: Clone>(items: &[(&str, T)]) -> BTreeMap<String, T> {
        items
            .iter()
            .map(|(id, value)| ((*id).to_string(), value.clone()))
            .collect()
    }

    #[test]
    fn 類別覆寫的衝突規則() {
        let id = |tail: &str| format!("com.deskkit.{tail}");
        let run = |items: &[(&str, &str)], enabled: &[&str]| {
            let overrides: BTreeMap<String, String> = items
                .iter()
                .map(|(tail, category)| (id(tail), (*category).to_string()))
                .collect();
            let enabled: Vec<String> = enabled.iter().map(|tail| id(tail)).collect();
            let out = migrate_package_categories(&overrides, &enabled);
            assert_eq!(migrate_package_categories(&out, &enabled), out, "冪等");
            assert!(out.keys().all(|key| renamed_legacy(key).is_none()));
            out.get("com.deskkit.system-monitor").cloned()
        };
        // 自訂類別優先於內建類別，即使後者啟用中
        let mixed = [("cpu-cores", "custom:1"), ("memory", "tools")];
        assert_eq!(run(&mixed, &["memory"]).as_deref(), Some("custom:1"));
        // 都是自訂：啟用清單順序決定，其次對照表順序
        let both = [("cpu-cores", "custom:1"), ("memory", "custom:2")];
        let order = ["memory#2", "cpu-cores"];
        assert_eq!(run(&both, &order).as_deref(), Some("custom:2"));
        assert_eq!(run(&both, &[]).as_deref(), Some("custom:1"));
        // 整合套件已有的覆寫不被取代
        let existing = [("cpu-cores", "custom:1"), ("system-monitor", "media")];
        assert_eq!(run(&existing, &[]).as_deref(), Some("media"));
        // 不相關的項目原樣保留
        let other = owned(&[
            ("com.other.x", "custom:9".to_string()),
            ("com.deskkit.weather", "custom:3".to_string()),
        ]);
        assert_eq!(migrate_package_categories(&other, &[]), other);
    }

    #[test]
    fn 通知開關_關閉優先且不重新開啟() {
        let before = owned(&[
            ("com.deskkit.pomodoro", false),
            ("com.deskkit.notes-todo", true),
            ("com.deskkit.countdown", true),
            ("com.other.x", false),
        ]);
        let after = migrate_package_notifications(&before);
        let expected = owned(&[
            ("com.deskkit.timer", false),
            ("com.deskkit.focus", true),
            ("com.deskkit.time", true),
            ("com.other.x", false),
        ]);
        assert_eq!(after, expected);
        assert_eq!(migrate_package_notifications(&after), after);
        // 整合套件已有的開關不被取代
        let decided = owned(&[("com.deskkit.timer", true), ("com.deskkit.pomodoro", false)]);
        assert_eq!(
            migrate_package_notifications(&decided).get("com.deskkit.timer"),
            Some(&true)
        );
    }

    #[test]
    fn 帳號資料搬移不覆寫目標() {
        let owners = strings(&[
            "com.deskkit.notes-todo",
            "com.deskkit.calendar",
            "com.deskkit.ai-usage",
            "com.other.x",
        ]);
        assert_eq!(
            plan_package_moves(&owners),
            [
                ("com.deskkit.calendar", "com.deskkit.time"),
                ("com.deskkit.notes-todo", "com.deskkit.focus"),
            ]
        );
        let taken = strings(&["com.deskkit.calendar", "com.deskkit.time"]);
        assert_eq!(plan_package_moves(&taken).len(), 0);
    }

    /// 規格表逐條鎖定：22 個舊 ID 的去向。
    #[test]
    fn 對照表涵蓋全部舊套件且指向註冊表的模式() {
        let expected = [
            (
                "com.deskkit.system-usage",
                "com.deskkit.system-monitor",
                "overview",
            ),
            ("com.deskkit.cpu-cores", "com.deskkit.system-monitor", "cpu"),
            ("com.deskkit.memory", "com.deskkit.system-monitor", "memory"),
            (
                "com.deskkit.gpu-monitor",
                "com.deskkit.system-monitor",
                "gpu",
            ),
            (
                "com.deskkit.top-processes",
                "com.deskkit.system-monitor",
                "processes",
            ),
            (
                "com.deskkit.storage",
                "com.deskkit.io-network",
                "disk-space",
            ),
            (
                "com.deskkit.disk-activity",
                "com.deskkit.io-network",
                "disk-io",
            ),
            (
                "com.deskkit.network-status",
                "com.deskkit.io-network",
                "network",
            ),
            ("com.deskkit.battery", "com.deskkit.power", "multi-device"),
            (
                "com.deskkit.device-battery",
                "com.deskkit.power",
                "single-device",
            ),
            ("com.deskkit.calendar", "com.deskkit.time", "calendar"),
            ("com.deskkit.clock", "com.deskkit.time", "clock"),
            ("com.deskkit.countdown", "com.deskkit.time", "countdown"),
            ("com.deskkit.time-progress", "com.deskkit.time", "progress"),
            ("com.deskkit.notes-todo", "com.deskkit.focus", "todo"),
            ("com.deskkit.pomodoro", "com.deskkit.timer", "pomodoro"),
            (
                "com.deskkit.media-player",
                "com.deskkit.media",
                "now-playing",
            ),
            (
                "com.deskkit.quick-actions",
                "com.deskkit.media",
                "volume-mixer",
            ),
            ("com.deskkit.weather", "com.deskkit.weather", "forecast"),
            ("com.deskkit.stocks", "com.deskkit.stocks", "watchlist"),
            ("com.deskkit.ai-usage", "com.deskkit.ai-usage", "usage"),
            ("com.deskkit.launcher", "com.deskkit.launcher", "grid"),
        ];
        assert_eq!(LEGACY_MIGRATION_MAP.len(), expected.len());
        for (legacy_id, package_id, mode) in expected {
            let legacy = legacy_package(legacy_id).expect(legacy_id);
            assert_eq!((legacy.package_id, legacy.mode), (package_id, mode));
            // 「單一裝置」已經併進「裝置電量」：讀取設定時由 `host_options::upgrade` 換掉
            if mode == "single-device" {
                assert!(variant_by_id(mode).is_none());
                let shown = resolve_variant(legacy_id, None).expect("內容");
                assert_eq!(shown.id, "multi-device");
                continue;
            }
            let variant = variant_by_id(mode).expect("模式必存在於註冊表");
            assert_eq!(variant.package_id, package_id, "{legacy_id}");
        }
        // 除了這幾個沒有舊套件的新模式，每個模式恰好有一個來源
        let new_modes = [
            "alarm",
            "timer",
            "stopwatch",
            "album",
            "home",
            "sticky",
            "controls",
        ];
        let modes: BTreeSet<&str> = LEGACY_MIGRATION_MAP.iter().map(|l| l.mode).collect();
        assert_eq!(modes.len(), expected.len());
        assert!(new_modes.iter().all(|mode| !modes.contains(mode)));
        assert_eq!(modes.len() + new_modes.len(), VARIANTS.len() + 1);
    }

    #[test]
    fn 每個舊套件單獨遷移都保留版面與設定並寫入模式() {
        for (n, legacy) in (0u32..).zip(LEGACY_MIGRATION_MAP) {
            let before = stored(legacy.legacy_id, true, n);
            let (after, plan) = migrate_instances(vec![before.clone()]);
            assert_eq!(after[0].layout, n);
            assert_eq!(after[0].instance_key, legacy.package_id);
            assert!(plan.unknown.is_empty() && plan.unallocated.is_empty());
            if legacy.is_renamed() {
                assert_eq!(mode_of(&after[0]), Some(legacy.mode));
                assert_config_carried_over(legacy, &before, &after[0]);
            } else {
                assert!(plan.is_noop());
                assert_eq!(after[0], before, "ID 未變的套件不可有任何變動");
            }
        }
    }

    #[test]
    fn 規格範例_同時啟用_cpu_與記憶體() {
        let (after, plan) = migrate_instances(vec![
            stored("com.deskkit.cpu-cores", true, 1),
            stored("com.deskkit.memory", true, 2),
        ]);
        assert_eq!(after[0].instance_key, "com.deskkit.system-monitor");
        assert_eq!((mode_of(&after[0]), after[0].layout), (Some("cpu"), 1));
        assert_eq!(after[1].instance_key, "com.deskkit.system-monitor#2");
        assert_eq!((mode_of(&after[1]), after[1].layout), (Some("memory"), 2));
        assert_eq!(
            plan.new_key("com.deskkit.memory"),
            "com.deskkit.system-monitor#2"
        );
        assert_eq!(plan.new_key("com.other.x"), "com.other.x");
    }

    #[test]
    fn 全部舊套件與多實例一起遷移_零遺失且冪等() {
        let mut input: Vec<StoredInstance<u32>> = (0u32..)
            .zip(LEGACY_MIGRATION_MAP)
            .map(|(n, legacy)| stored(legacy.legacy_id, true, n))
            .collect();
        // 每個舊套件都放滿舊版上限的 9 個實例
        for legacy in LEGACY_MIGRATION_MAP {
            for index in 2..=9u16 {
                let n = u32::try_from(input.len()).expect("small");
                input.push(stored(&format!("{}#{index}", legacy.legacy_id), true, n));
            }
        }
        input.push(stored("com.third.party#3", true, 9_999));
        let (after, plan) = migrate_instances(input.clone());
        assert_eq!(after.len(), input.len());
        assert_eq!(plan.unallocated.len(), 0);
        assert_eq!(plan.unknown, strings(&["com.third.party#3"]));
        let keys: HashSet<&str> = after.iter().map(|i| i.instance_key.as_str()).collect();
        assert_eq!(keys.len(), after.len(), "新鍵必須互不相同");
        for (old, new) in input.iter().zip(&after) {
            assert_eq!(old.layout, new.layout);
            assert!(InstanceKey::parse(&new.instance_key).is_some());
            assert!(renamed_legacy(&new.instance_key).is_none());
            if let Some(legacy) = renamed_legacy(&old.instance_key) {
                assert_config_carried_over(legacy, old, new);
            }
        }
        let (again, second) = migrate_instances(after.clone());
        assert!(second.is_noop());
        assert_eq!(again, after);
    }

    #[test]
    fn 已存在的新實例不被覆寫或重新編號() {
        let existing = stored("com.deskkit.system-monitor", false, 7);
        let (after, _) = migrate_instances(vec![
            stored("com.deskkit.cpu-cores", true, 1),
            existing.clone(),
            stored("com.deskkit.system-monitor#3", true, 8),
            stored("com.deskkit.gpu-monitor#2", true, 2),
        ]);
        let keys: Vec<&str> = after.iter().map(|i| i.instance_key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "com.deskkit.system-monitor#4",
                "com.deskkit.system-monitor",
                "com.deskkit.system-monitor#3",
                "com.deskkit.system-monitor#5",
            ]
        );
        assert_eq!(after[1], existing);
    }

    #[test]
    fn 啟用中的優先取得主鍵_停用中的走訪順序不影響結果() {
        let enabled = strings(&["com.deskkit.memory"]);
        let forward = strings(&[
            "com.deskkit.cpu-cores",
            "com.deskkit.gpu-monitor#10",
            "com.deskkit.gpu-monitor#2",
            "com.deskkit.memory",
        ]);
        let mut backward = forward.clone();
        backward.reverse();
        let plan = plan_instance_migration(&enabled, &forward, &BTreeMap::new());
        assert_eq!(
            plan,
            plan_instance_migration(&enabled, &backward, &BTreeMap::new())
        );
        let news: Vec<(&str, &str)> = plan
            .entries
            .iter()
            .map(|e| (e.old_key.as_str(), e.new_key.as_str()))
            .collect();
        assert_eq!(
            news,
            [
                ("com.deskkit.memory", "com.deskkit.system-monitor"),
                ("com.deskkit.cpu-cores", "com.deskkit.system-monitor#2"),
                ("com.deskkit.gpu-monitor#2", "com.deskkit.system-monitor#3"),
                ("com.deskkit.gpu-monitor#10", "com.deskkit.system-monitor#4"),
            ]
        );
    }

    #[test]
    fn 第三方與不合法的鍵原樣保留() {
        let input = vec![
            stored("com.other.x", true, 1),
            stored("com.other.x#2", false, 2),
            stored("com.deskkit.cpu-cores#02", true, 3),
            stored("widget_system_usage", true, 4),
        ];
        let (after, plan) = migrate_instances(input.clone());
        assert_eq!(after, input);
        assert!(plan.is_noop());
        assert_eq!(plan.unknown.len(), 4);
    }

    #[test]
    fn 沒有設定檔的舊實例也會記下模式() {
        let mut item = stored("com.deskkit.clock", true, 1);
        item.config = None;
        let (after, _) = migrate_instances(vec![item]);
        assert_eq!(after[0].instance_key, "com.deskkit.time");
        assert_eq!(mode_of(&after[0]), Some("clock"));
        let mut kept = stored("com.deskkit.weather", true, 1);
        kept.config = None;
        assert_eq!(migrate_instances(vec![kept.clone()]).0, vec![kept]);
    }

    #[test]
    fn 序號用完時保留舊鍵() {
        let mut enabled: Vec<String> = (1..=instance::MAX_INSTANCES_PER_WIDGET)
            .filter_map(|n| InstanceKey::new("com.deskkit.power", n))
            .map(|key| key.to_string())
            .collect();
        enabled.push("com.deskkit.battery".to_string());
        let plan = plan_instance_migration(&enabled, &[], &BTreeMap::new());
        assert!(plan.is_noop());
        assert_eq!(plan.unallocated, strings(&["com.deskkit.battery"]));
    }

    #[test]
    fn 移除清單_全部舊套件都移除才隱藏整合套件() {
        let partial = strings(&["com.deskkit.battery", "com.deskkit.weather", "com.other.x"]);
        let migrated = migrate_removed_packages(&partial);
        assert_eq!(migrated, strings(&["com.deskkit.weather", "com.other.x"]));
        let full = strings(&["com.deskkit.battery", "com.deskkit.device-battery"]);
        let migrated = migrate_removed_packages(&full);
        assert_eq!(migrated, strings(&["com.deskkit.power"]));
        assert_eq!(migrate_removed_packages(&migrated), migrated);
    }

    fn synth_manifest(id: &str, family: &str, variant: &str) -> WidgetManifest {
        WidgetManifest {
            widget: ManifestWidgetSection {
                id: id.to_string(),
                name: "N".to_string(),
                version: Version::new(1, 0, 0),
                min_host_version: Version::new(0, 1, 0),
                wit_version: None,
                sizes: vec![WidgetSize::Small2x2],
                default_size: WidgetSize::Small2x2,
                description: String::new(),
                author: String::new(),
                accent_color: String::new(),
                category: String::new(),
                family: family.to_string(),
                variant: variant.to_string(),
            },
            permissions: crate::ManifestPermissionsSection::default(),
            refresh: ManifestRefreshSection {
                mode: RefreshMode::OnWakeup,
                preferred_interval_ms: 1000,
                local_time: false,
            },
            notifications: None,
            config: Vec::new(),
            actions: Vec::new(),
            preview: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn 內建宣告通過與漂移錯誤() {
        // 舊套件（退役前）以原本的款式宣告、整合套件以任一模式宣告，都必須通過
        for legacy in LEGACY_MIGRATION_MAP {
            let (family, _) = family_of_package(legacy.legacy_id).expect("family");
            let manifest = synth_manifest(legacy.legacy_id, family.id, legacy.legacy_variant);
            let outcome = check_manifest_family(&manifest);
            assert!(outcome.is_ok(), "{}: {outcome:?}", legacy.legacy_id);
        }
        for variant in VARIANTS {
            let manifest = synth_manifest(variant.package_id, variant.family_id, variant.id);
            let outcome = check_manifest_family(&manifest);
            assert!(outcome.is_ok(), "{}: {outcome:?}", variant.id);
        }
        // 漂移：system-usage 配錯 family
        let drift_family = synth_manifest("com.deskkit.system-usage", "weather", "weather");
        let err = check_manifest_family(&drift_family).expect_err("漂移");
        assert!(err.contains("system-usage"), "{err}");
        // 漂移：正確 family 但錯 variant
        let drift_variant =
            synth_manifest("com.deskkit.system-usage", "hardware-performance", "memory");
        assert!(check_manifest_family(&drift_variant).is_err());
    }

    #[test]
    fn 第三方與未宣告() {
        // 未宣告（向後相容）
        assert!(check_manifest_family(&synth_manifest("com.evil.x", "", "")).is_ok());
        // 第三方：other 家族＋任意合法款式
        assert!(
            check_manifest_family(&synth_manifest("com.evil.x", "other", "custom_mode")).is_ok()
        );
        // 第三方：未知家族 ID
        assert!(
            check_manifest_family(&synth_manifest("com.evil.x", "not-a-family", "custom")).is_err()
        );
        // 僅宣告其一
        assert!(check_manifest_family(&synth_manifest("com.evil.x", "other", "")).is_err());
        assert!(check_manifest_family(&synth_manifest("com.evil.x", "", "custom")).is_err());
        // 第三方：不合法款式 ID
        assert!(check_manifest_family(&synth_manifest("com.evil.x", "other", "-bad-")).is_err());
    }

    fn manifest_template(id: &str, extra: &str) -> String {
        format!(
            "[widget]\nid = \"{id}\"\nname = \"N\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n{extra}\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n"
        )
    }

    fn manifest_with_widget_extra(extra: &str) -> Result<WidgetManifest, crate::ManifestError> {
        WidgetManifest::from_toml_str(&manifest_template("com.example.x", extra))
    }

    #[test]
    fn validate_visible_when_與_group() {
        // visible_when 引用不存在的 key → 錯誤（含按鍵名提示）
        let err = manifest_with_widget_extra(
            "\n[[config]]\nkey = \"account\"\nlabel = \"A\"\ntype = \"text\"\n\n\
             [[config]]\nkey = \"token\"\nlabel = \"T\"\ntype = \"text\"\n\
             visible_when = { key = \"missing\", equals = \"on\" }\n",
        )
        .expect_err("unknown visible_when key");
        assert!(err.to_string().contains("missing"), "{err}");
        // 引用存在 → 通過
        let parsed = manifest_with_widget_extra(
            "\n[[config]]\nkey = \"account\"\nlabel = \"A\"\ntype = \"text\"\n\n\
             [[config]]\nkey = \"token\"\nlabel = \"T\"\ntype = \"text\"\n\
             visible_when = { key = \"account\", equals = \"on\" }\n",
        )
        .expect("valid visible_when");
        assert_eq!(
            parsed.config[1]
                .visible_when
                .as_ref()
                .map(|vw| vw.key.as_str()),
            Some("account")
        );
        // group 過長 → 錯誤
        let long = "a".repeat(17);
        let err = manifest_with_widget_extra(&format!(
            "\n[[config]]\nkey = \"k\"\nlabel = \"K\"\ntype = \"text\"\ngroup = \"{long}\"\n"
        ))
        .expect_err("group too long");
        assert!(err.to_string().contains("group"), "{err}");
        // group 含換行 → 錯誤
        let err = manifest_with_widget_extra(
            "\n[[config]]\nkey = \"k\"\nlabel = \"K\"\ntype = \"text\"\ngroup = \"a\\nb\"\n",
        )
        .expect_err("group with newline");
        assert!(err.to_string().contains("control characters"), "{err}");
        // group 合法 → 通過
        let parsed = manifest_with_widget_extra(
            "\n[[config]]\nkey = \"k\"\nlabel = \"K\"\ntype = \"text\"\ngroup = \"account\"\n",
        )
        .expect("valid group");
        assert_eq!(parsed.config[0].group, "account");
    }

    #[test]
    fn validate_family_variant_成對與註冊表() {
        // family 有而 variant 無 → 錯誤
        let err = manifest_with_widget_extra("family = \"weather\"\n").expect_err("family only");
        assert!(err.to_string().contains("family"), "{err}");
        // variant 有而 family 無 → 錯誤
        let err = manifest_with_widget_extra("variant = \"weather\"\n").expect_err("variant only");
        assert!(err.to_string().contains("variant"), "{err}");
        // 第三方成對且家族已知 → 通過
        assert!(manifest_with_widget_extra("family = \"other\"\nvariant = \"custom\"\n").is_ok());
        // 第三方未知家族 → 錯誤
        assert!(manifest_with_widget_extra("family = \"nope\"\nvariant = \"x\"\n").is_err());
        // 內建 id 漂移 → 錯誤
        let drifted = WidgetManifest::from_toml_str(&manifest_template(
            "com.deskkit.system-usage",
            "family = \"weather\"\nvariant = \"weather\"\n",
        ))
        .expect_err("drift");
        assert!(drifted.to_string().contains("system-usage"), "{drifted}");
        // 內建 id 與註冊表一致 → 通過
        assert!(
            WidgetManifest::from_toml_str(&manifest_template(
                "com.deskkit.system-usage",
                "family = \"hardware-performance\"\nvariant = \"overview\"\n",
            ))
            .is_ok()
        );
    }

    #[test]
    fn 舊格式向後相容解析() {
        // 無 family／variant／visible_when／group 的舊 manifest 照常解析，新欄位缺省為空／None
        let toml = "[widget]\nid = \"com.example.legacy\"\nname = \"舊版小工具\"\n\
                    version = \"1.0.0\"\nmin_host_version = \"0.1.0\"\n\
                    sizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\
                    description = \"舊\"\nauthor = \"某人\"\n\n\
                    [refresh]\nmode = \"interval\"\npreferred_interval_ms = 1000\n\n\
                    [[config]]\nkey = \"use_24h\"\nlabel = \"24 小時制\"\ntype = \"bool\"\ndefault = \"false\"\n";
        let parsed = WidgetManifest::from_toml_str(toml).expect("舊格式必須照常解析");
        assert_eq!(parsed.widget.family, "");
        assert_eq!(parsed.widget.variant, "");
        assert_eq!(parsed.config[0].visible_when, None);
        assert_eq!(parsed.config[0].group, "");
        // 序列化時空欄位不輸出（向後相容的往返）
        let serialized = toml::to_string(&parsed).expect("serialize");
        assert!(!serialized.contains("family"));
        assert!(!serialized.contains("visible_when"));
        assert!(!serialized.contains("group"));
    }

    #[test]
    fn 向後相容_家族清單完整性() {
        // FAMILIES 的每個 ID 皆可通过 family_by_id 找回（注册表自洽）
        for family in FAMILIES {
            assert_eq!(
                family_by_id(family.id).map(|found| found.id),
                Some(family.id)
            );
        }
    }
}
