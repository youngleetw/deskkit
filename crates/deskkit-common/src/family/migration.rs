//! 舊 22 套件 → 新 10 套件的無損遷移：[`LEGACY_MIGRATION_MAP`] 對照表與純函數遷移計畫。
//!
//! # 契約
//! - **版面與設定一起遷移**：[`migrate_instances`] 同時改寫實例鍵與該實例的設定（寫入
//!   [`MODE_CONFIG_KEY`]），版面資料（座標、尺寸、色調…）與其餘設定值原樣帶著走。以實例鍵為索引的
//!   其他資料（堆疊成員、情境、通知、KV 資料夾、各螢幕位置…）由呼叫端以
//!   [`MigrationPlan::new_key`] 換鍵。
//! - **絕不覆寫**：已使用新套件 ID 的實例保留原鍵並先佔位；舊實例只會分到未使用的鍵。
//! - **確定性**：啟用中的實例依清單順序分配，其餘依（套件 ID、序號）排序後分配，與呼叫端的
//!   走訪順序無關。
//! - **冪等**：輸出再遷移一次不會有任何變動。
//! - ID 未改變的套件（`weather`／`stocks`／`ai-usage`／`launcher`）、第三方套件與無法解析的鍵
//!   一律原樣保留，不重新編號、不加設定。
//!
//! 本模組不做 I/O，也不會自動執行：宿主須在新套件可載入後、清除「不在啟用清單中的額外實例」
//! 之前呼叫，並負責落盤順序（先寫新鍵的設定與資料 → 原子儲存版面 → 最後才刪除舊鍵檔案）。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::WidgetManifest;
use crate::family::registry::{
    FAMILIES, FAMILY_OTHER, MODE_CONFIG_KEY, WidgetFamily, WidgetVariant, family_by_id,
    family_of_package, modes_of_package,
};
use crate::instance::{InstanceKey, next_free_index, package_of};

/// 一個整併前的官方套件，以及它在新架構中的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyPackage {
    /// 舊套件 ID
    pub legacy_id: &'static str,
    /// 整合後的套件 ID（四個獨立領域套件與舊 ID 相同）
    pub package_id: &'static str,
    /// 整合後的模式（[`WidgetVariant::id`]）
    pub mode: &'static str,
    /// 舊 Manifest 宣告的款式 ID（舊套件退役前仍須通過 [`check_manifest_family`]）
    pub legacy_variant: &'static str,
}

impl LegacyPackage {
    /// 套件 ID 是否在整併中改變（`false` 的實例不需遷移）。
    #[must_use]
    pub fn is_renamed(&self) -> bool {
        self.legacy_id != self.package_id
    }
}

/// 舊套件 ID →（新套件 ID、模式）的確定性對照表（22 條，涵蓋全部舊官方套件）。
pub const LEGACY_MIGRATION_MAP: &[LegacyPackage] = &[
    LegacyPackage {
        legacy_id: "com.deskkit.system-usage",
        package_id: "com.deskkit.system-monitor",
        mode: "overview",
        legacy_variant: "overview",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.cpu-cores",
        package_id: "com.deskkit.system-monitor",
        mode: "cpu",
        legacy_variant: "cpu-cores",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.memory",
        package_id: "com.deskkit.system-monitor",
        mode: "memory",
        legacy_variant: "memory",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.gpu-monitor",
        package_id: "com.deskkit.system-monitor",
        mode: "gpu",
        legacy_variant: "gpu",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.top-processes",
        package_id: "com.deskkit.system-monitor",
        mode: "processes",
        legacy_variant: "processes",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.storage",
        package_id: "com.deskkit.io-network",
        mode: "disk-space",
        legacy_variant: "disk-space",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.disk-activity",
        package_id: "com.deskkit.io-network",
        mode: "disk-io",
        legacy_variant: "disk-io",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.network-status",
        package_id: "com.deskkit.io-network",
        mode: "network",
        legacy_variant: "network",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.battery",
        package_id: "com.deskkit.power",
        mode: "multi-device",
        legacy_variant: "multi-device",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.device-battery",
        package_id: "com.deskkit.power",
        mode: "single-device",
        legacy_variant: "single-device",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.calendar",
        package_id: "com.deskkit.time",
        mode: "calendar",
        legacy_variant: "calendar",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.clock",
        package_id: "com.deskkit.time",
        mode: "clock",
        legacy_variant: "clock-lunar",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.countdown",
        package_id: "com.deskkit.time",
        mode: "countdown",
        legacy_variant: "countdown",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.time-progress",
        package_id: "com.deskkit.time",
        mode: "progress",
        legacy_variant: "time-progress",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.notes-todo",
        package_id: "com.deskkit.focus",
        mode: "todo",
        legacy_variant: "todo",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.pomodoro",
        package_id: "com.deskkit.focus",
        mode: "pomodoro",
        legacy_variant: "pomodoro",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.media-player",
        package_id: "com.deskkit.media",
        mode: "now-playing",
        legacy_variant: "now-playing",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.quick-actions",
        package_id: "com.deskkit.media",
        mode: "volume-mixer",
        legacy_variant: "volume-mixer",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.weather",
        package_id: "com.deskkit.weather",
        mode: "forecast",
        legacy_variant: "weather",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.stocks",
        package_id: "com.deskkit.stocks",
        mode: "watchlist",
        legacy_variant: "stocks",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.ai-usage",
        package_id: "com.deskkit.ai-usage",
        mode: "usage",
        legacy_variant: "ai-usage",
    },
    LegacyPackage {
        legacy_id: "com.deskkit.launcher",
        package_id: "com.deskkit.launcher",
        mode: "grid",
        legacy_variant: "launcher",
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
fn renamed_legacy(key: &str) -> Option<&'static LegacyPackage> {
    InstanceKey::parse(key)?;
    legacy_package(key).filter(|legacy| legacy.is_renamed())
}

/// 單一實例的換鍵結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMigration {
    /// 舊實例鍵
    pub old_key: String,
    /// 新實例鍵
    pub new_key: String,
    /// 要寫入該實例設定 [`MODE_CONFIG_KEY`] 的模式
    pub mode: &'static str,
}

/// 遷移計畫：哪些實例鍵要換成什麼（不含未變動的鍵）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
pub struct MigrationPlan {
    /// 要換鍵的實例，依分配順序排列
    pub entries: Vec<KeyMigration>,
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
pub fn plan_instance_migration(enabled: &[String], others: &[String]) -> MigrationPlan {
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
    for key in &ordered {
        let Some(legacy) = renamed_legacy(key) else {
            continue;
        };
        let taken = used.entry(legacy.package_id).or_default();
        let index = if taken.contains(&1) {
            next_free_index(taken.iter().copied())
        } else {
            Some(1)
        };
        let Some(new_key) = index.and_then(|n| InstanceKey::new(legacy.package_id, n)) else {
            plan.unallocated.push((*key).to_string());
            continue;
        };
        taken.insert(new_key.index());
        plan.entries.push(KeyMigration {
            old_key: (*key).to_string(),
            new_key: new_key.to_string(),
            mode: legacy.mode,
        });
    }
    plan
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
    /// 該實例設定檔的鍵值（沒有設定檔時為 `None`）
    pub config: Option<BTreeMap<String, String>>,
}

/// 遷移一組實例：換鍵、寫入模式，版面與其餘設定值原樣保留；數量與順序不變。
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
    let plan = plan_instance_migration(&keys(true), &keys(false));
    let migrated = instances
        .into_iter()
        .map(|mut item| {
            if let Some(entry) = plan.entry(&item.instance_key) {
                item.instance_key.clone_from(&entry.new_key);
                item.config
                    .get_or_insert_default()
                    .insert(MODE_CONFIG_KEY.to_string(), entry.mode.to_string());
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
        let mut members = LEGACY_MIGRATION_MAP
            .iter()
            .filter(|legacy| legacy.package_id == family.package_id && legacy.is_renamed())
            .peekable();
        let all_removed = members.peek().is_some()
            && members.all(|legacy| removed.iter().any(|id| id == legacy.legacy_id));
        if all_removed && !out.iter().any(|id| id == family.package_id) {
            out.push(family.package_id.to_string());
        }
    }
    out
}

/// 解析實例鍵（含 `#n` 後綴）成（家族、款式）；多模式套件回傳預設模式（見 [`family_of_package`]）。
///
/// 未知套件回傳 `None`（呼叫端應使用後備家族 [`FAMILY_OTHER`]）。
#[must_use]
pub fn resolve_instance_key(key: &str) -> Option<(&'static WidgetFamily, &'static WidgetVariant)> {
    family_of_package(key)
}

/// 驗證 Manifest 宣告的 `family`／`variant` 與註冊表的一致性。
///
/// 規則：
/// - 兩者皆空＝未宣告（向後相容），直接通過；
/// - 僅宣告其一 → 錯誤（必須成對出現；[`WidgetManifest::validate`] 亦會先擋下）；
/// - 家族 ID 必須是 10 個官方家族之一或後備家族 `other`；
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
            "未知的家族 ID '{family_id}'：必須是 10 個官方家族之一，或後備家族 '{}'",
            FAMILY_OTHER.id
        ));
    }
    let package_id = manifest.widget.id.as_str();
    if let Some((family, _)) = family_of_package(package_id) {
        let mut allowed: Vec<&str> = modes_of_package(package_id).map(|mode| mode.id).collect();
        if let Some(legacy) = legacy_package(package_id) {
            allowed.push(legacy.legacy_variant);
        }
        if family_id != family.id || !allowed.contains(&variant_id) {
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
    use crate::family::registry::{VARIANTS, variant_by_id};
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
            config: Some(BTreeMap::from([(
                "display_style".to_string(),
                format!("style-{layout}"),
            )])),
        }
    }

    fn mode_of(item: &StoredInstance<u32>) -> Option<&str> {
        item.config
            .as_ref()
            .and_then(|config| config.get(MODE_CONFIG_KEY))
            .map(String::as_str)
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
            ("com.deskkit.pomodoro", "com.deskkit.focus", "pomodoro"),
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
            let variant = variant_by_id(mode).expect("模式必存在於註冊表");
            assert_eq!(variant.package_id, package_id, "{legacy_id}");
        }
        // 每個模式恰好有一個來源
        let modes: BTreeSet<&str> = LEGACY_MIGRATION_MAP.iter().map(|l| l.mode).collect();
        assert_eq!(modes.len(), VARIANTS.len());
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
                let mut config = after[0].config.clone().expect("config");
                config.remove(MODE_CONFIG_KEY);
                assert_eq!(Some(config), before.config);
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
            for (key, value) in old.config.iter().flatten() {
                assert_eq!(new.config.as_ref().and_then(|c| c.get(key)), Some(value));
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
        let plan = plan_instance_migration(&enabled, &forward);
        assert_eq!(plan, plan_instance_migration(&enabled, &backward));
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
        let plan = plan_instance_migration(&enabled, &[]);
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
            config: Vec::new(),
            actions: Vec::new(),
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
        // FAMILIES 的 10 個 ID 皆可通过 family_by_id 找回（注册表自洽）
        for family in FAMILIES {
            assert_eq!(
                family_by_id(family.id).map(|found| found.id),
                Some(family.id)
            );
        }
    }
}
