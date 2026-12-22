//! 契約的 [`WidgetInstance`] 視圖模型：把呼叫端從 `layout.json`（`PersistedLayout`）
//! 與各實例設定檔組裝出的「事實」（[`InstanceFacts`]）轉成管理中心與小工具適配層共用的
//! [`WidgetInstance`]（familyId＋variantId＋instanceId＋size＋enabled＋position＋appearanceOverride＋options）。
//!
//! 本 crate 不依賴 deskkit-desktop：[`InstanceFacts`] 由呼叫端（desktop／render）自行組裝，
//! 這裡只做純轉換與排序。未知套件不丟資料、不 panic——歸入後備家族 `other`、款式為 `None`，
//! 其餘欄位原樣保留。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crate::WidgetSize;
use crate::family::registry::{FAMILIES, FAMILY_OTHER, MODE_CONFIG_KEY, resolve_variant};
use crate::instance::package_of;

/// 呼叫端從版面（`PersistedLayout`）與設定檔組裝出的單一實例原始事實。
#[derive(Debug, Clone)]
pub struct InstanceFacts<'a> {
    /// 實例鍵（如 `com.deskkit.weather` 或 `com.deskkit.weather#3`）
    pub instance_key: &'a str,
    /// 是否啟用（`layout.json` 的 `enabled_widgets`）
    pub enabled: bool,
    /// 卡片尺寸（`widget_sizes`；未設定時為 `None`）
    pub size: Option<WidgetSize>,
    /// 桌面位置（監視器裝置、格線行、格線列；來自 `WidgetPlacement`）
    pub placement: Option<(String, i32, i32)>,
    /// 是否有色調／外觀覆寫（`widget_tones`）
    pub appearance_override: bool,
    /// 該實例設定檔的鍵值對（原樣保留）
    pub options: BTreeMap<String, String>,
}

/// 契約的 [`WidgetInstance`]：管理中心與小工具適配層共用的實例視圖模型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetInstance {
    /// 實例鍵（即 `instanceId`；第一個實例為套件 ID，其餘為 `套件 ID#n`）
    pub instance_id: String,
    /// 家族 ID；未知套件為後備家族 `"other"`
    pub family_id: String,
    /// 款式 ID；未知套件為 `None`
    pub variant_id: Option<String>,
    /// 套件 ID（實例鍵去掉 `#n` 後綴）
    pub package_id: String,
    /// 卡片尺寸（未設定時為 `None`）
    pub size: Option<WidgetSize>,
    /// 是否啟用
    pub enabled: bool,
    /// 桌面位置（監視器裝置、格線行、格線列；未配置時為 `None`）
    pub position: Option<(String, i32, i32)>,
    /// 是否有色調／外觀覆寫
    pub appearance_override: bool,
    /// 該實例設定檔的鍵值對
    pub options: BTreeMap<String, String>,
}

/// 由事實組裝契約實例：家族／款式經註冊表與實例設定的 [`MODE_CONFIG_KEY`] 推導；未知套件歸入 `other`／`None`，
/// 所有欄位原樣保留（零遺失）。
#[must_use]
pub fn build_instances(facts: &[InstanceFacts]) -> Vec<WidgetInstance> {
    facts
        .iter()
        .map(|fact| {
            let package = package_of(fact.instance_key);
            let mode = fact.options.get(MODE_CONFIG_KEY).map(String::as_str);
            let (family_id, variant_id) = match resolve_variant(package, mode) {
                Some(variant) => (variant.family_id.to_string(), Some(variant.id.to_string())),
                None => (FAMILY_OTHER.id.to_string(), None),
            };
            WidgetInstance {
                instance_id: fact.instance_key.to_string(),
                family_id,
                variant_id,
                package_id: package.to_string(),
                size: fact.size,
                enabled: fact.enabled,
                position: fact.placement.clone(),
                appearance_override: fact.appearance_override,
                options: fact.options.clone(),
            }
        })
        .collect()
}

/// 家族在 [`FAMILIES`] 的展示順序索引；非官方（含 `other` 與未知 ID）排最後。
fn family_rank(family_id: &str) -> usize {
    FAMILIES
        .iter()
        .position(|family| family.id == family_id)
        .unwrap_or(FAMILIES.len())
}

/// 排序鍵：（家族展示順序、款式 ID）；未配置款式時以空字串排前。
fn sort_key(instance: &WidgetInstance) -> (usize, &str) {
    (
        family_rank(&instance.family_id),
        instance.variant_id.as_deref().unwrap_or(""),
    )
}

/// 供管理中心使用的穩定排序：回傳依「家族展示順序＋款式 ID」排序後的原始索引。
///
/// 同鍵（同家族同款式）的實例維持輸入順序（穩定排序）。
#[must_use]
pub fn sort_by_family(instances: &[WidgetInstance]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..instances.len()).collect();
    order.sort_by(|&a, &b| {
        sort_key(&instances[a])
            .cmp(&sort_key(&instances[b]))
            .then(a.cmp(&b))
    });
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(key: &'static str, enabled: bool) -> InstanceFacts<'static> {
        InstanceFacts {
            instance_key: key,
            enabled,
            size: Some(WidgetSize::Medium4x2),
            placement: Some(("\\\\DISPLAY1".to_string(), 3, 7)),
            appearance_override: true,
            options: BTreeMap::from([("theme".to_string(), "dark".to_string())]),
        }
    }

    #[test]
    fn build_instances_全部欄位保留() {
        let facts = [
            make("com.deskkit.weather", true),
            make("com.deskkit.notes-todo#2", false),
        ];
        let built = build_instances(&facts);
        assert_eq!(built.len(), 2);
        let weather = &built[0];
        assert_eq!(weather.instance_id, "com.deskkit.weather");
        assert_eq!(weather.family_id, "weather");
        assert_eq!(weather.variant_id.as_deref(), Some("forecast"));
        assert_eq!(weather.package_id, "com.deskkit.weather");
        assert_eq!(weather.size, Some(WidgetSize::Medium4x2));
        assert!(weather.enabled);
        assert_eq!(weather.position, Some(("\\\\DISPLAY1".to_string(), 3, 7)));
        assert!(weather.appearance_override);
        assert_eq!(
            weather.options.get("theme").map(String::as_str),
            Some("dark")
        );
        let todo = &built[1];
        assert_eq!(todo.instance_id, "com.deskkit.notes-todo#2");
        assert_eq!(todo.family_id, "focus-tasks");
        assert_eq!(todo.variant_id.as_deref(), Some("todo"));
        assert_eq!(todo.package_id, "com.deskkit.notes-todo");
        assert!(!todo.enabled);
    }

    #[test]
    fn build_instances_同套件的實例依設定區分模式() {
        let mut cpu = make("com.deskkit.system-monitor", true);
        cpu.options
            .insert(MODE_CONFIG_KEY.to_string(), "cpu".to_string());
        let mut gpu = make("com.deskkit.system-monitor#2", true);
        gpu.options
            .insert(MODE_CONFIG_KEY.to_string(), "gpu".to_string());
        let built = build_instances(&[cpu, gpu, make("com.deskkit.system-monitor#3", true)]);
        let modes: Vec<Option<&str>> = built.iter().map(|i| i.variant_id.as_deref()).collect();
        assert_eq!(modes, [Some("cpu"), Some("gpu"), Some("overview")]);
        assert!(built.iter().all(|i| i.family_id == "hardware-performance"));
    }

    #[test]
    fn build_instances_未知套件回退other且不丟資料() {
        let facts = [make("com.other.x#2", true)];
        let built = build_instances(&facts);
        assert_eq!(built[0].family_id, "other");
        assert_eq!(built[0].variant_id, None);
        // 零遺失：所有欄位原樣保留
        assert_eq!(built[0].instance_id, "com.other.x#2");
        assert_eq!(built[0].package_id, "com.other.x");
        assert_eq!(built[0].size, Some(WidgetSize::Medium4x2));
        assert!(built[0].enabled);
        assert_eq!(built[0].position, Some(("\\\\DISPLAY1".to_string(), 3, 7)));
        assert!(built[0].appearance_override);
        assert_eq!(built[0].options.len(), 1);
    }

    #[test]
    fn sort_by_family_依註冊表順序且穩定() {
        // 亂序輸入：weather（第 7 家族）、clock（date-time 第 4）、unknown（other 最後）、
        // hardware-performance 兩個款式（依款式 ID 字母序：cpu < overview）
        let facts = [
            make("com.deskkit.weather", true),
            make("com.deskkit.clock", true),
            make("com.other.zzz", true),
            make("com.deskkit.system-usage", true),
            make("com.deskkit.cpu-cores", true),
        ];
        let built = build_instances(&facts);
        let order = sort_by_family(&built);
        let ids: Vec<&str> = order
            .iter()
            .map(|&index| built[index].instance_id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "com.deskkit.cpu-cores",
                "com.deskkit.system-usage",
                "com.deskkit.clock",
                "com.deskkit.weather",
                "com.other.zzz",
            ]
        );
    }

    #[test]
    fn sort_by_family_同鍵維持輸入順序() {
        let facts = [
            make("com.deskkit.weather#2", true),
            make("com.deskkit.weather#3", true),
        ];
        let built = build_instances(&facts);
        assert_eq!(sort_by_family(&built), vec![0, 1]);
        assert_eq!(sort_by_family(&[]), Vec::<usize>::new());
    }
}
