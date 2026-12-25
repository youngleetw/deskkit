//! 官方套件與模式的靜態註冊表：15 個深度整合套件（每個家族恰好一個套件）、28 個內建模式，
//! 以及依 ID／實例鍵的查詢與模糊搜尋。
//!
//! 這是官方套件、類別與模式的唯一真相來源：
//! - [`FAMILIES`] 依管理中心預設展示順序排列，每項對應一個官方套件與一個內建類別；
//! - [`VARIANTS`] 是各套件支援的模式（[`WidgetVariant::id`] 即設定鍵 [`MODE_CONFIG_KEY`] 的值），
//!   同一套件的**第一個**模式為預設模式；
//! - 整併前的 22 個舊套件 ID 仍可查詢（經 [`crate::family::migration::LEGACY_MIGRATION_MAP`]
//!   解析到對應模式），因此遷移前後的實例鍵都能使用同一組查詢函數；
//! - [`FAMILY_OTHER`]（未分類）是第三方未宣告家族時的後備，**不**列入 [`FAMILIES`]。

#![forbid(unsafe_code)]

use crate::family::migration::{LEGACY_MIGRATION_MAP, legacy_package};
use crate::instance::package_of;

/// 記錄實例目前模式的設定鍵（值為 [`WidgetVariant::id`]）。
pub const MODE_CONFIG_KEY: &str = "mode";

/// 小工具家族（管理中心側邊欄的展示單位；每個官方家族恰好對應一個官方套件）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetFamily {
    /// 穩定識別鍵（供 Manifest、搜尋與持久化使用，全小寫連字號）
    pub id: &'static str,
    /// 管理中心顯示名稱（繁體中文）
    pub name: &'static str,
    /// 所屬內建類別的識別鍵（見 [`crate::category`]）
    pub category_id: &'static str,
    /// 官方套件 ID（後備家族 [`FAMILY_OTHER`] 為空字串）
    pub package_id: &'static str,
    /// 搜尋與相容別名（不區分大小寫子字串比對）
    pub aliases: &'static [&'static str],
    /// 是否為官方家族（`false` 僅供後備家族 [`FAMILY_OTHER`]）
    pub official: bool,
}

/// 小工具款式：官方套件支援的一種模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetVariant {
    /// 穩定識別鍵（全域唯一；即 [`MODE_CONFIG_KEY`] 的值）
    pub id: &'static str,
    /// 管理中心顯示名稱（繁體中文）
    pub name: &'static str,
    /// 圖示名稱。側邊欄、小工具庫、堆疊與通知清單都用這一個；設定頁的內容圖塊寫在 manifest
    /// （`picture = "icon:<名稱>"`），由測試確認相同
    pub icon: &'static str,
    /// 所屬官方套件 ID（如 `com.deskkit.system-monitor`；同套件的模式共用）
    pub package_id: &'static str,
    /// 所屬家族的 [`WidgetFamily::id`]
    pub family_id: &'static str,
    /// 搜尋與相容別名（不區分大小寫子字串比對）
    pub aliases: &'static [&'static str],
}

/// 15 個官方家族／套件（依管理中心預設展示順序排列）。
pub const FAMILIES: &[WidgetFamily] = &[
    WidgetFamily {
        id: "hardware-performance",
        name: "系統監測",
        category_id: "system",
        package_id: "com.deskkit.system-monitor",
        aliases: &["硬體效能", "硬體", "效能"],
        official: true,
    },
    WidgetFamily {
        id: "controls",
        name: "快速控制",
        category_id: "system",
        package_id: "com.deskkit.controls",
        aliases: &["控制中心", "開關"],
        official: true,
    },
    WidgetFamily {
        id: "storage-network",
        name: "磁碟與網路",
        category_id: "storage",
        package_id: "com.deskkit.io-network",
        aliases: &["磁碟", "網路", "儲存"],
        official: true,
    },
    WidgetFamily {
        id: "power-devices",
        name: "電力與裝置",
        category_id: "power",
        package_id: "com.deskkit.power",
        aliases: &["電力", "電源", "電量"],
        official: true,
    },
    WidgetFamily {
        id: "home",
        name: "家庭",
        category_id: "power",
        package_id: "com.deskkit.home",
        aliases: &["智慧家庭", "家電"],
        official: true,
    },
    WidgetFamily {
        id: "date-time",
        name: "日期與時間",
        category_id: "time",
        package_id: "com.deskkit.time",
        aliases: &["時間", "日期", "時間效率"],
        official: true,
    },
    WidgetFamily {
        id: "alarm",
        name: "鬧鐘",
        category_id: "time",
        package_id: "com.deskkit.alarm",
        aliases: &["鬧鈴", "起床"],
        official: true,
    },
    WidgetFamily {
        id: "focus-tasks",
        name: "待辦",
        category_id: "focus",
        package_id: "com.deskkit.focus",
        aliases: &["專注與待辦"],
        official: true,
    },
    WidgetFamily {
        id: "timer",
        name: "計時",
        category_id: "focus",
        package_id: "com.deskkit.timer",
        aliases: &["計時器"],
        official: true,
    },
    WidgetFamily {
        id: "sticky",
        name: "便條紙",
        category_id: "focus",
        package_id: "com.deskkit.sticky",
        aliases: &["便利貼", "便條"],
        official: true,
    },
    WidgetFamily {
        id: "media-audio",
        name: "媒體與音效",
        category_id: "media",
        package_id: "com.deskkit.media",
        aliases: &["媒體", "音效", "音樂"],
        official: true,
    },
    WidgetFamily {
        id: "weather",
        name: "天氣與生活",
        category_id: "life",
        package_id: "com.deskkit.weather",
        aliases: &["天氣", "天氣預報"],
        official: true,
    },
    WidgetFamily {
        id: "album",
        name: "相簿",
        category_id: "life",
        package_id: "com.deskkit.album",
        aliases: &["照片", "相片"],
        official: true,
    },
    WidgetFamily {
        id: "stocks",
        name: "財經市場",
        category_id: "finance",
        package_id: "com.deskkit.stocks",
        aliases: &["股市", "股票", "股市資訊"],
        official: true,
    },
    WidgetFamily {
        id: "ai-usage",
        name: "AI 與開發",
        category_id: "ai",
        package_id: "com.deskkit.ai-usage",
        aliases: &["AI", "Codex", "Claude", "AI 使用量"],
        official: true,
    },
    WidgetFamily {
        id: "launcher",
        name: "系統工具",
        category_id: "tools",
        package_id: "com.deskkit.launcher",
        aliases: &["啟動器", "啟動", "快速啟動", "快速啟動器"],
        official: true,
    },
];

/// 第三方未宣告家族時的後備家族（未分類；不在 [`FAMILIES`] 的 13 項官方家族之內）。
pub const FAMILY_OTHER: WidgetFamily = WidgetFamily {
    id: "other",
    name: "未分類",
    category_id: crate::category::CATEGORY_OTHER,
    package_id: "",
    aliases: &[],
    official: false,
};

/// 28 個內建模式（依套件分組；每組第一個為該套件的預設模式）。
pub const VARIANTS: &[WidgetVariant] = &[
    // com.deskkit.system-monitor
    WidgetVariant {
        id: "overview",
        name: "系統總覽",
        icon: "activity",
        package_id: "com.deskkit.system-monitor",
        family_id: "hardware-performance",
        aliases: &["系統使用量", "效能總覽"],
    },
    WidgetVariant {
        id: "cpu",
        name: "處理器",
        icon: "cpu",
        package_id: "com.deskkit.system-monitor",
        family_id: "hardware-performance",
        aliases: &["CPU", "CPU 核心", "處理器核心"],
    },
    WidgetVariant {
        id: "memory",
        name: "記憶體",
        icon: "ram",
        package_id: "com.deskkit.system-monitor",
        family_id: "hardware-performance",
        aliases: &["RAM"],
    },
    WidgetVariant {
        id: "gpu",
        name: "顯示卡",
        icon: "gpu",
        package_id: "com.deskkit.system-monitor",
        family_id: "hardware-performance",
        aliases: &["GPU", "顯示卡監測"],
    },
    WidgetVariant {
        id: "processes",
        name: "程式排行",
        icon: "processes",
        package_id: "com.deskkit.system-monitor",
        family_id: "hardware-performance",
        aliases: &["處理序排行", "程序", "工作管理員"],
    },
    // com.deskkit.controls
    WidgetVariant {
        id: "controls",
        name: "快速控制",
        icon: "switch_on",
        package_id: "com.deskkit.controls",
        family_id: "controls",
        aliases: &[
            "控制中心",
            "開關",
            "Wi-Fi",
            "藍牙",
            "亮度",
            "深色模式",
            "HDR",
        ],
    },
    // com.deskkit.io-network
    WidgetVariant {
        id: "disk-io",
        name: "磁碟活動",
        icon: "disk_io",
        package_id: "com.deskkit.io-network",
        family_id: "storage-network",
        aliases: &["磁碟輸送量", "IO"],
    },
    WidgetVariant {
        id: "disk-space",
        name: "儲存空間",
        icon: "drive",
        package_id: "com.deskkit.io-network",
        family_id: "storage-network",
        aliases: &["磁碟", "硬碟", "磁碟儲存空間"],
    },
    WidgetVariant {
        id: "network",
        name: "網路狀態",
        icon: "wifi",
        package_id: "com.deskkit.io-network",
        family_id: "storage-network",
        aliases: &["網路", "網速", "流量"],
    },
    // com.deskkit.power
    WidgetVariant {
        id: "multi-device",
        name: "裝置電量",
        icon: "devices",
        package_id: "com.deskkit.power",
        family_id: "power-devices",
        aliases: &["電池", "筆電電池", "週邊電量", "多裝置總覽", "所有裝置"],
    },
    WidgetVariant {
        id: "single-device",
        name: "單一裝置",
        icon: "battery",
        package_id: "com.deskkit.power",
        family_id: "power-devices",
        aliases: &["單一裝置電量", "藍牙裝置", "滑鼠電量"],
    },
    // com.deskkit.time
    WidgetVariant {
        id: "calendar",
        name: "行事曆",
        icon: "calendar",
        package_id: "com.deskkit.time",
        family_id: "date-time",
        aliases: &["日曆", "事件"],
    },
    WidgetVariant {
        id: "clock",
        name: "時鐘",
        icon: "clock",
        package_id: "com.deskkit.time",
        family_id: "date-time",
        aliases: &["時鐘與農曆", "農曆", "時間", "干支"],
    },
    WidgetVariant {
        id: "countdown",
        name: "倒數日",
        icon: "hourglass",
        package_id: "com.deskkit.time",
        family_id: "date-time",
        aliases: &["倒數", "紀念日"],
    },
    WidgetVariant {
        id: "progress",
        name: "時間進度",
        icon: "progress",
        package_id: "com.deskkit.time",
        family_id: "date-time",
        aliases: &["年度進度", "進度條", "今年進度"],
    },
    // com.deskkit.alarm
    WidgetVariant {
        id: "alarm",
        name: "鬧鐘",
        icon: "bell",
        package_id: "com.deskkit.alarm",
        family_id: "alarm",
        aliases: &["鬧鈴", "起床", "提醒", "Alarm"],
    },
    // com.deskkit.focus
    WidgetVariant {
        id: "todo",
        name: "待辦",
        icon: "checklist",
        package_id: "com.deskkit.focus",
        family_id: "focus-tasks",
        aliases: &["待辦便條", "便條", "備忘錄", "Todo", "待辦清單"],
    },
    // com.deskkit.timer
    WidgetVariant {
        id: "timer",
        name: "倒數計時",
        icon: "timer",
        package_id: "com.deskkit.timer",
        family_id: "timer",
        aliases: &["計時器", "倒數", "Timer"],
    },
    WidgetVariant {
        id: "stopwatch",
        name: "碼錶",
        icon: "stopwatch",
        package_id: "com.deskkit.timer",
        family_id: "timer",
        aliases: &["馬表", "計次", "Stopwatch"],
    },
    WidgetVariant {
        id: "pomodoro",
        name: "番茄鐘",
        icon: "tomato",
        package_id: "com.deskkit.timer",
        family_id: "timer",
        aliases: &["專注番茄鐘", "番茄", "專注"],
    },
    // com.deskkit.sticky
    WidgetVariant {
        id: "sticky",
        name: "便條紙",
        icon: "note",
        package_id: "com.deskkit.sticky",
        family_id: "sticky",
        aliases: &["便利貼", "便條", "筆記", "Sticky Notes"],
    },
    // com.deskkit.media
    WidgetVariant {
        id: "now-playing",
        name: "正在播放",
        icon: "music",
        package_id: "com.deskkit.media",
        family_id: "media-audio",
        aliases: &["音樂", "媒體", "播放器", "媒體正在播放"],
    },
    WidgetVariant {
        id: "volume-mixer",
        name: "音量",
        icon: "speaker",
        package_id: "com.deskkit.media",
        family_id: "media-audio",
        aliases: &["音量與混音器", "混音器", "音量輸出"],
    },
    // com.deskkit.weather
    WidgetVariant {
        id: "forecast",
        name: "天氣預報",
        icon: "cloud_sun",
        package_id: "com.deskkit.weather",
        family_id: "weather",
        aliases: &["天氣", "溫度", "預報"],
    },
    // com.deskkit.album
    WidgetVariant {
        id: "album",
        name: "相簿",
        icon: "photo",
        package_id: "com.deskkit.album",
        family_id: "album",
        aliases: &["照片", "相片", "圖片", "幻燈片", "相框", "Photos"],
    },
    // com.deskkit.home
    WidgetVariant {
        id: "home",
        name: "家庭",
        icon: "home",
        package_id: "com.deskkit.home",
        family_id: "home",
        aliases: &["智慧家庭", "家電", "電燈", "插座", "場景", "Smart Home"],
    },
    // com.deskkit.stocks
    WidgetVariant {
        id: "watchlist",
        name: "股市資訊",
        icon: "stocks",
        package_id: "com.deskkit.stocks",
        family_id: "stocks",
        aliases: &["股票", "大盤", "加權指數", "台股"],
    },
    // com.deskkit.ai-usage
    WidgetVariant {
        id: "usage",
        name: "AI 使用量",
        icon: "spark",
        package_id: "com.deskkit.ai-usage",
        family_id: "ai-usage",
        aliases: &["AI 用量", "Codex 用量", "Claude 用量", "額度"],
    },
    // com.deskkit.launcher
    WidgetVariant {
        id: "grid",
        name: "啟動器",
        icon: "app_grid",
        package_id: "com.deskkit.launcher",
        family_id: "launcher",
        aliases: &["快速啟動器", "啟動", "快速啟動", "程式啟動"],
    },
];

/// 依家族 ID 查詢官方家族；找不到時回傳 `None`（後備家族 [`FAMILY_OTHER`] 亦不含在 [`FAMILIES`] 內）。
#[must_use]
pub fn family_by_id(id: &str) -> Option<&'static WidgetFamily> {
    FAMILIES.iter().find(|family| family.id == id)
}

/// 依款式 ID 查詢內建款式；找不到時回傳 `None`。
#[must_use]
pub fn variant_by_id(id: &str) -> Option<&'static WidgetVariant> {
    VARIANTS.iter().find(|variant| variant.id == id)
}

/// 依套件 ID（或含 `#n` 後綴的實例鍵）查詢所屬家族與款式。
///
/// 舊套件 ID 對應固定的模式；整合後的多模式套件回傳**預設模式**——需要實例實際的模式時，
/// 請以設定值呼叫 [`resolve_variant`]。
#[must_use]
pub fn family_of_package(package: &str) -> Option<(&'static WidgetFamily, &'static WidgetVariant)> {
    let variant = resolve_variant(package, None)?;
    Some((family_by_id(variant.family_id)?, variant))
}

/// 依套件 ID（或含 `#n` 後綴的實例鍵）查詢款式（語意同 [`family_of_package`]）；找不到時回傳 `None`。
#[must_use]
pub fn variant_of_package(package: &str) -> Option<&'static WidgetVariant> {
    resolve_variant(package, None)
}

/// 官方套件支援的模式，依展示順序排列（第一個為預設模式）；非整合後的官方套件時為空。
pub fn modes_of_package(package: &str) -> impl Iterator<Item = &'static WidgetVariant> + use<> {
    let family_id = FAMILIES
        .iter()
        .find(|family| family.package_id == package_of(package))
        .map(|family| family.id);
    VARIANTS
        .iter()
        .filter(move |variant| Some(variant.family_id) == family_id)
}

/// 解析實例實際的模式：`mode` 為實例設定的 [`MODE_CONFIG_KEY`] 值。
///
/// - 整合後的套件：`mode` 屬於該套件時採用，未設定或不認得時退回預設模式；
/// - 整併前的舊套件：模式由套件 ID 決定，忽略 `mode`；
/// - 非官方套件：`None`。
#[must_use]
pub fn resolve_variant(instance_key: &str, mode: Option<&str>) -> Option<&'static WidgetVariant> {
    modes_of_package(instance_key)
        .find(|variant| Some(variant.id) == mode)
        .or_else(|| modes_of_package(instance_key).next())
        .or_else(|| legacy_package(instance_key).and_then(|legacy| variant_by_id(legacy.mode)))
}

/// 官方家族數量（恒為 [`FAMILIES`] 的長度，供測試與 UI 斷言）。
#[must_use]
pub const fn official_family_count() -> usize {
    let mut count = 0;
    let mut index = 0;
    while index < FAMILIES.len() {
        if FAMILIES[index].official {
            count += 1;
        }
        index += 1;
    }
    count
}

/// 搜尋命中：家族，以及家族命中時附上的第一個款式（或有款式直接命中時的該款式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchHit {
    /// 命中的家族
    pub family: &'static WidgetFamily,
    /// 一歩定位用的款式（家族有多個款式時為第一個；無款式時為 `None`）
    pub variant: Option<&'static WidgetVariant>,
}

/// 比對字串是否含於查詢（不區分大小寫的子字串比對）。
fn matches(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(needle)
}

/// 套件 ID 的尾段（最後一個 `.` 之後）。
fn package_tail(package_id: &str) -> &str {
    package_id
        .rsplit_once('.')
        .map_or(package_id, |(_, tail)| tail)
}

/// 某款式的第一個家族命中款式（供家族命中時一歩定位）。
fn first_variant_of(family_id: &str) -> Option<&'static WidgetVariant> {
    VARIANTS.iter().find(|v| v.family_id == family_id)
}

/// 管理中心模糊搜尋：不區分大小寫子字串比對家族 ID／名稱／別名，
/// 與款式的 ID／名稱／別名／整併前舊套件 ID 的尾段（最後一個 `.` 之後的部分）；
/// 家族另比對整合後套件 ID 的尾段。
///
/// - 家族命中時附上其**第一個**款式（若有）以便一歩定位；同一家族只出現一次。
/// - 空查詢（或純空白）回傳全部 15 個官方家族；比對不到任何項目時回傳空 Vec。
#[must_use]
pub fn search(query: &str) -> Vec<SearchHit> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return FAMILIES
            .iter()
            .map(|family| SearchHit {
                family,
                variant: first_variant_of(family.id),
            })
            .collect();
    }
    let mut hits: Vec<SearchHit> = Vec::new();
    let mut hit_families: Vec<&str> = Vec::new();
    for family in FAMILIES {
        let family_hit = matches(family.id, &needle)
            || matches(family.name, &needle)
            || matches(package_tail(family.package_id), &needle)
            || family.aliases.iter().any(|alias| matches(alias, &needle));
        if family_hit {
            hit_families.push(family.id);
            hits.push(SearchHit {
                family,
                variant: first_variant_of(family.id),
            });
        }
    }
    for variant in VARIANTS {
        if hit_families.contains(&variant.family_id) {
            continue;
        }
        let variant_hit = matches(variant.id, &needle)
            || matches(variant.name, &needle)
            || variant.aliases.iter().any(|alias| matches(alias, &needle))
            || LEGACY_MIGRATION_MAP.iter().any(|legacy| {
                legacy.mode == variant.id && matches(package_tail(legacy.legacy_id), &needle)
            });
        if variant_hit {
            if let Some(family) = family_by_id(variant.family_id) {
                hits.push(SearchHit {
                    family,
                    variant: Some(variant),
                });
                hit_families.push(family.id);
            }
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variants_of(family_id: &str) -> Vec<&'static WidgetVariant> {
        VARIANTS
            .iter()
            .filter(|variant| variant.family_id == family_id)
            .collect()
    }

    #[test]
    fn 註冊表完整性_家族十六個且唯一() {
        assert_eq!(official_family_count(), 16);
        assert_eq!(FAMILIES.len(), 16);
        let mut ids: Vec<&str> = FAMILIES.iter().map(|family| family.id).collect();
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total);
        assert!(FAMILIES.iter().all(|family| family.official));
        const { assert!(!FAMILY_OTHER.official) };
        assert_eq!(FAMILY_OTHER.id, "other");
        assert_eq!(FAMILY_OTHER.name, "未分類");
        assert!(family_by_id(FAMILY_OTHER.id).is_none());
    }

    #[test]
    fn 註冊表完整性_模式二十九個且全域唯一() {
        assert_eq!(VARIANTS.len(), 29);
        for variant in VARIANTS {
            let family = family_by_id(variant.family_id).expect("款式的家族必存在");
            assert_eq!(variant.package_id, family.package_id, "{}", variant.id);
        }
        assert!(
            VARIANTS
                .iter()
                .all(|variant| family_by_id(variant.family_id).is_some())
        );
        let mut variant_ids: Vec<&str> = VARIANTS.iter().map(|variant| variant.id).collect();
        let total = variant_ids.len();
        variant_ids.sort_unstable();
        variant_ids.dedup();
        assert_eq!(variant_ids.len(), total);
    }

    /// 規格表：16 個套件的名稱、類別與模式清單（順序即展示順序，第一個為預設模式）。
    #[test]
    fn 官方套件的類別與模式符合規格() {
        let spec: &[(&str, &str, &[&str])] = &[
            (
                "com.deskkit.system-monitor",
                "系統監測",
                &["overview", "cpu", "memory", "gpu", "processes"],
            ),
            ("com.deskkit.controls", "快速控制", &["controls"]),
            (
                "com.deskkit.io-network",
                "磁碟與網路",
                &["disk-io", "disk-space", "network"],
            ),
            (
                "com.deskkit.power",
                "電力與裝置",
                &["multi-device", "single-device"],
            ),
            ("com.deskkit.home", "家庭", &["home"]),
            (
                "com.deskkit.time",
                "日期與時間",
                &["calendar", "clock", "countdown", "progress"],
            ),
            ("com.deskkit.alarm", "鬧鐘", &["alarm"]),
            ("com.deskkit.focus", "待辦", &["todo"]),
            (
                "com.deskkit.timer",
                "計時",
                &["timer", "stopwatch", "pomodoro"],
            ),
            ("com.deskkit.sticky", "便條紙", &["sticky"]),
            (
                "com.deskkit.media",
                "媒體與音效",
                &["now-playing", "volume-mixer"],
            ),
            ("com.deskkit.weather", "天氣與生活", &["forecast"]),
            ("com.deskkit.album", "相簿", &["album"]),
            ("com.deskkit.stocks", "財經市場", &["watchlist"]),
            ("com.deskkit.ai-usage", "AI 與開發", &["usage"]),
            ("com.deskkit.launcher", "系統工具", &["grid"]),
        ];
        assert_eq!(spec.len(), FAMILIES.len());
        for (family, (package, name, modes)) in FAMILIES.iter().zip(spec) {
            assert_eq!(family.package_id, *package);
            assert_eq!(family.name, *name);
            assert!(
                crate::category::find_builtin_category(family.category_id).is_some(),
                "{package}: 家族的內建類別必存在"
            );
            let actual: Vec<&str> = modes_of_package(package).map(|mode| mode.id).collect();
            assert_eq!(actual, *modes, "{package}");
        }
    }

    #[test]
    fn 模式解析_設定值優先_未知退回預設_舊套件固定() {
        let id = |key: &str, mode: Option<&str>| resolve_variant(key, mode).map(|v| v.id);
        assert_eq!(
            id("com.deskkit.system-monitor#12", Some("gpu")),
            Some("gpu")
        );
        assert_eq!(id("com.deskkit.system-monitor", None), Some("overview"));
        // 其他套件的模式或亂值不可混入
        assert_eq!(
            id("com.deskkit.system-monitor", Some("clock")),
            Some("overview")
        );
        assert_eq!(id("com.deskkit.cpu-cores#2", Some("gpu")), Some("cpu"));
        assert_eq!(id("com.other.x", Some("gpu")), None);
        assert_eq!(modes_of_package("com.other.x").count(), 0);
        assert_eq!(modes_of_package("").count(), 0);
    }

    #[test]
    fn 註冊表完整性_每家族款式數() {
        assert_eq!(variants_of("hardware-performance").len(), 5);
        assert_eq!(variants_of("storage-network").len(), 3);
        assert_eq!(variants_of("power-devices").len(), 2);
        assert_eq!(variants_of("date-time").len(), 4);
        assert_eq!(variants_of("timer").len(), 3);
        assert_eq!(variants_of("media-audio").len(), 2);
        for family_id in [
            "alarm",
            "focus-tasks",
            "sticky",
            "controls",
            "weather",
            "album",
            "home",
            "stocks",
            "ai-usage",
            "launcher",
        ] {
            assert_eq!(variants_of(family_id).len(), 1, "{family_id}");
        }
    }

    #[test]
    fn 查詢_家族款式與實例鍵() {
        let family = family_by_id("date-time").expect("date-time");
        assert_eq!(family.name, "日期與時間");
        assert!(family_by_id("nope").is_none());
        assert!(variant_by_id("clock").is_some());
        assert!(variant_by_id("nope").is_none());
        let (family, variant) = family_of_package("com.deskkit.weather").expect("weather");
        assert_eq!((family.id, variant.id), ("weather", "forecast"));
        let (family, variant) =
            family_of_package("com.deskkit.notes-todo#5").expect("notes-todo#5");
        assert_eq!((family.id, variant.id), ("focus-tasks", "todo"));
        assert!(family_of_package("com.other.x").is_none());
        assert_eq!(
            variant_of_package("com.deskkit.top-processes").map(|variant| variant.id),
            Some("processes")
        );
        assert_eq!(
            variant_of_package("com.deskkit.gpu-monitor#2").map(|variant| variant.id),
            Some("gpu")
        );
        assert!(variant_of_package("com.other.x").is_none());
    }

    #[test]
    fn 搜尋驗收錨點() {
        let cases: &[(&str, &str, &str)] = &[
            ("處理序排行", "hardware-performance", "processes"),
            ("單一裝置電量", "power-devices", "single-device"),
            ("農曆", "date-time", "clock"),
            ("GPU", "hardware-performance", "gpu"),
            ("番茄鐘", "timer", "pomodoro"),
            ("碼錶", "timer", "stopwatch"),
            ("鬧鈴", "alarm", "alarm"),
            ("相片", "album", "album"),
            ("智慧家庭", "home", "home"),
        ];
        for (query, family_id, variant_id) in cases {
            let hits = search(query);
            assert_eq!(hits.len(), 1, "{query}");
            assert_eq!(hits[0].family.id, *family_id, "{query}");
            assert_eq!(
                hits[0].variant.map(|variant| variant.id),
                Some(*variant_id),
                "{query}"
            );
        }
    }

    #[test]
    fn 搜尋大小寫不敏感與空查詢() {
        let hits = search("gpu");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].family.id, "hardware-performance");
        assert_eq!(hits[0].variant.map(|variant| variant.id), Some("gpu"));
        let hits = search("  ");
        assert_eq!(hits.len(), 16);
        assert!(hits.iter().all(|hit| hit.family.official));
        assert!(hits.iter().all(|hit| hit.variant.is_some()));
        assert_eq!(search("zzz-不存在-zzz").len(), 0);
    }

    #[test]
    fn 搜尋套件尾段與同家族去重() {
        // 套件 ID 尾段比對（top-processes）
        let hits = search("top-processes");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].variant.map(|variant| variant.id), Some("processes"));
        // 家族與款式同時命中時只出現一次（家族命中優先）
        let hits = search("硬體效能");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].family.id, "hardware-performance");
        assert_eq!(hits[0].variant.map(|variant| variant.id), Some("overview"));
    }
}
