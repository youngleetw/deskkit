//! 舊設定檔的無痛向後相容遷移：[`LEGACY_MIGRATION_MAP`] 對照表與冪等報告。
//!
//! # 設計決策
//! - **storage 格式不變**：`layout.json`（schema v3，見 deskkit-desktop 的 `layout_store`）不升版。
//!   家族與款式是「載入時推導」——舊設定檔的每個實例鍵經 [`crate::instance::package_of`] ＋
//!   本對照表解析成（家族、款式），因此遷移是純函數、天然冪等、零遺失風險。
//! - 舊版 DeskKit 讀新檔亦不受影響：多出的欄位會被 serde 忽略，實例鍵格式不變。
//! - [`LEGACY_MIGRATION_MAP`] 是確定性對照表（22 條，與 [`crate::family::registry::VARIANTS`]
//!   完全一致），供載入時解析與測試雙向 round-trip 錨定。

#![forbid(unsafe_code)]

use crate::family::registry::{
    FAMILY_OTHER, WidgetFamily, WidgetVariant, family_by_id, family_of_package,
};
use crate::{WidgetManifest, instance::package_of};

/// 舊套件 ID →（家族 ID、款式 ID）的確定性對照表（22 條，與款式註冊表完全一致）。
pub const LEGACY_MIGRATION_MAP: &[(&str, &str, &str)] = &[
    (
        "com.deskkit.system-usage",
        "hardware-performance",
        "overview",
    ),
    ("com.deskkit.cpu-cores", "hardware-performance", "cpu-cores"),
    ("com.deskkit.memory", "hardware-performance", "memory"),
    ("com.deskkit.gpu-monitor", "hardware-performance", "gpu"),
    (
        "com.deskkit.top-processes",
        "hardware-performance",
        "processes",
    ),
    ("com.deskkit.storage", "storage-network", "disk-space"),
    ("com.deskkit.disk-activity", "storage-network", "disk-io"),
    ("com.deskkit.network-status", "storage-network", "network"),
    ("com.deskkit.battery", "power-devices", "multi-device"),
    (
        "com.deskkit.device-battery",
        "power-devices",
        "single-device",
    ),
    ("com.deskkit.calendar", "date-time", "calendar"),
    ("com.deskkit.clock", "date-time", "clock-lunar"),
    ("com.deskkit.countdown", "date-time", "countdown"),
    ("com.deskkit.time-progress", "date-time", "time-progress"),
    ("com.deskkit.notes-todo", "focus-tasks", "todo"),
    ("com.deskkit.pomodoro", "focus-tasks", "pomodoro"),
    ("com.deskkit.media-player", "media-audio", "now-playing"),
    ("com.deskkit.quick-actions", "media-audio", "volume-mixer"),
    ("com.deskkit.weather", "weather", "weather"),
    ("com.deskkit.stocks", "stocks", "stocks"),
    ("com.deskkit.ai-usage", "ai-usage", "ai-usage"),
    ("com.deskkit.launcher", "launcher", "launcher"),
];

/// 一次遷移（或載入時推導）的結果報告。
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct MigrationReport {
    /// 成功解析成（家族、款式）的實例鍵數量
    pub resolved: usize,
    /// 無法解析的實例鍵（非內建 22 個套件；管理中心會歸入「未分類」）
    pub unknown: Vec<String>,
}

/// 解析實例鍵（含 `#n` 後綴；先經 [`package_of`] 取套件 ID）成（家族、款式）。
///
/// 未知套件回傳 `None`（呼叫端應使用後備家族 [`FAMILY_OTHER`]）。
#[must_use]
pub fn resolve_instance_key(key: &str) -> Option<(&'static WidgetFamily, &'static WidgetVariant)> {
    family_of_package(package_of(key))
}

/// 對既有 `enabled_widgets` 清單做無痛向後相容推導：回傳**原清單**（不改值）與報告。
///
/// 純函數、天然冪等：對同一輸入重複呼叫，回傳結果位元組相等。
///
/// （函式層級不再標 `must_use`：回傳型別已含 [`MigrationReport`] 的 `must_use` 標記，
/// 避免 `clippy::double_must_use`。）
pub fn migrate_enabled_widgets(enabled: &[String]) -> (Vec<String>, MigrationReport) {
    let mut resolved = 0usize;
    let mut unknown = Vec::new();
    for key in enabled {
        if resolve_instance_key(key).is_some() {
            resolved += 1;
        } else {
            unknown.push(key.clone());
        }
    }
    (enabled.to_vec(), MigrationReport { resolved, unknown })
}

/// 驗證 Manifest 宣告的 `family`／`variant` 與註冊表的一致性。
///
/// 規則：
/// - 兩者皆空＝未宣告（向後相容），直接通過；
/// - 僅宣告其一 → 錯誤（必須成對出現；[`WidgetManifest::validate`] 亦會先擋下）；
/// - 家族 ID 必須是 10 個官方家族之一或後備家族 `other`；
/// - 對 22 個內建套件，其（家族、款式）必須與 [`VARIANTS`] 註冊表**完全一致**（零漂移）；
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
    if let Some((family, variant)) = family_of_package(&manifest.widget.id) {
        if family_id != family.id || variant_id != variant.id {
            return Err(format!(
                "內建套件 '{}' 宣告的家族／款式（{family_id}/{variant_id}）與註冊表（{}/{}) 不一致",
                manifest.widget.id, family.id, variant.id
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
    use crate::family::registry::{FAMILIES, VARIANTS, variant_by_id};
    use crate::{ManifestRefreshSection, ManifestWidgetSection, RefreshMode, WidgetSize};
    use semver::Version;

    #[test]
    fn 對照表與註冊表雙向一致() {
        assert_eq!(LEGACY_MIGRATION_MAP.len(), 22);
        for &(package, family_id, variant_id) in LEGACY_MIGRATION_MAP {
            assert!(variant_by_id(variant_id).is_some(), "未知款式 {variant_id}");
            let variant = variant_by_id(variant_id).expect("對照表款式必存在於註冊表");
            assert_eq!(
                variant.package_id, package,
                "{variant_id} 的 package_id 不符"
            );
            assert_eq!(
                variant.family_id, family_id,
                "{variant_id} 的 family_id 不符"
            );
            assert!(family_by_id(family_id).is_some(), "未知家族 {family_id}");
            let family = family_by_id(family_id).expect("對照表家族必存在於註冊表");
            assert_eq!(family.id, family_id);
            // round-trip：package →（家族、款式）→ package
            assert!(family_of_package(package).is_some(), "{package} 無法解析");
            let (resolved_family, resolved_variant) =
                family_of_package(package).expect("對照表套件必可解析");
            assert_eq!(resolved_variant.id, variant_id);
            assert_eq!(resolved_family.id, family_id);
        }
        // 覆蓋所有 22 個內建 ID（含易錯的 com.deskkit.notes-todo）
        let mut mapped: Vec<&str> = LEGACY_MIGRATION_MAP.iter().map(|entry| entry.0).collect();
        mapped.sort_unstable();
        let mut registered: Vec<&str> = VARIANTS.iter().map(|variant| variant.package_id).collect();
        registered.sort_unstable();
        assert_eq!(mapped, registered);
        assert!(mapped.contains(&"com.deskkit.notes-todo"));
        assert!(!mapped.contains(&"com.deskkit.notes"));
    }

    #[test]
    fn 實例鍵解析含後綴與未知套件() {
        let (family, variant) = resolve_instance_key("com.deskkit.weather").expect("weather");
        assert_eq!((family.id, variant.id), ("weather", "weather"));
        let (family, variant) = resolve_instance_key("com.deskkit.weather#3").expect("weather#3");
        assert_eq!((family.id, variant.id), ("weather", "weather"));
        assert!(resolve_instance_key("com.other.x").is_none());
        assert!(resolve_instance_key("com.other.x#2").is_none());
    }

    #[test]
    fn 遷移冪等與未知鍵報告() {
        let enabled = vec![
            "com.deskkit.weather".to_string(),
            "com.deskkit.notes-todo#2".to_string(),
            "com.other.x".to_string(),
            "com.other.x#2".to_string(),
        ];
        let (first, report_first) = migrate_enabled_widgets(&enabled);
        let (second, report_second) = migrate_enabled_widgets(&enabled);
        // 冪等：同一輸入兩次呼叫，結果位元組相等
        assert_eq!(first, second);
        assert_eq!(report_first, report_second);
        // 原清單不改值
        assert_eq!(first, enabled);
        assert_eq!(report_first.resolved, 2);
        assert_eq!(
            report_first.unknown,
            vec!["com.other.x".to_string(), "com.other.x#2".to_string()]
        );
        let (empty, empty_report) = migrate_enabled_widgets(&[]);
        assert_eq!(empty.len(), 0);
        assert_eq!(empty_report.resolved, 0);
        assert_eq!(empty_report.unknown.len(), 0);
    }

    /// 驗收標準 4（資料遷移無損）：以含全部 22 個內建套件（外加一個 `#2` 多實例鍵與一個
    /// 第三方鍵）的 Mock 清單執行啟動遷移 — 全部內建鍵解析為註冊表（家族、款式）、
    /// 清單位置與順序 100% 保留（純推導不改值；版面/尺寸/登入狀態/自訂選項存在原
    /// layout.json 與組態檔，遷移不觸碰），且重複執行結果完全一致（冪等）。
    #[test]
    fn 完整遷移_22個內建小工具與多實例_冪等無損() {
        let mut enabled: Vec<String> = VARIANTS.iter().map(|v| v.package_id.to_string()).collect();
        assert_eq!(enabled.len(), 22, "註冊表必須恰好 22 個內建套件");
        enabled.push("com.deskkit.system-usage#2".to_string());
        enabled.push("com.third-party.foo".to_string());

        let (out1, report1) = migrate_enabled_widgets(&enabled);
        // 零遺漏：23 個內建鍵（22 套件＋1 個第二實例）全部解析；第三方鍵如實回報。
        assert_eq!(report1.resolved, 23);
        assert_eq!(report1.unknown, vec!["com.third-party.foo".to_string()]);
        // 位置／順序／值 100% 保留：遷移是純推導，不改寫清單本身。
        assert_eq!(out1, enabled);

        // 冪等：重複執行結果完全一致。
        let (out2, report2) = migrate_enabled_widgets(&out1);
        assert_eq!(out2, out1);
        assert_eq!(report2.resolved, report1.resolved);
        assert_eq!(report2.unknown, report1.unknown);

        // 每個內建鍵確實歸屬某官方家族，且款式與註冊表一致（零漂移）。
        for key in enabled.iter().take(22) {
            let (family, variant) = resolve_instance_key(key).expect("內建鍵必須可解析");
            assert!(
                FAMILIES.iter().any(|f| f.id == family.id),
                "{key} 的家族 {family_id}",
                family_id = family.id
            );
            assert_eq!(
                variant_by_id(variant.id).map(|v| v.package_id),
                Some(package_of(key)),
                "{key} 的款式漂移"
            );
        }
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
        for &(package, family_id, variant_id) in LEGACY_MIGRATION_MAP {
            let manifest = synth_manifest(package, family_id, variant_id);
            let outcome = check_manifest_family(&manifest);
            assert!(outcome.is_ok(), "{package}: {outcome:?}");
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
