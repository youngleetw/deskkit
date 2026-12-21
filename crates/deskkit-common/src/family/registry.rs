//! 家族與款式的靜態註冊表：10 個官方家族、22 個內建款式，以及依 ID／套件 ID 的查詢與模糊搜尋。
//!
//! 這是管理中心「家族 → 款式」資訊架構的唯一真相來源：
//! - [`FAMILIES`] 依管理中心預設展示順序排列，全部為官方家族；
//! - [`VARIANTS`] 的 `package_id` 對照 [`crate::instance`] 的套件 ID（含 `#n` 實例鍵，
//!   查詢函數會先經 [`crate::instance::package_of`] 解析）；
//! - [`FAMILY_OTHER`]（未分類）是第三方未宣告家族時的後備，**不**列入 [`FAMILIES`]。

#![forbid(unsafe_code)]

use crate::instance::package_of;

/// 小工具家族（管理中心側邊欄的展示單位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetFamily {
    /// 穩定識別鍵（供 Manifest、搜尋與持久化使用，全小寫連字號）
    pub id: &'static str,
    /// 管理中心顯示名稱（繁體中文）
    pub name: &'static str,
    /// 搜尋與相容別名（不區分大小寫子字串比對）
    pub aliases: &'static [&'static str],
    /// 是否為官方家族（`false` 僅供後備家族 [`FAMILY_OTHER`]）
    pub official: bool,
}

/// 小工具款式（家族之下的單一內建小工具型號，對應一個內建套件）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetVariant {
    /// 穩定識別鍵（家族內唯一）
    pub id: &'static str,
    /// 管理中心顯示名稱（繁體中文）
    pub name: &'static str,
    /// 對應的套件 ID（如 `com.deskkit.system-usage`）
    pub package_id: &'static str,
    /// 所屬家族的 [`WidgetFamily::id`]
    pub family_id: &'static str,
    /// 搜尋與相容別名（不區分大小寫子字串比對）
    pub aliases: &'static [&'static str],
}

/// 10 個官方家族（依管理中心預設展示順序排列）。
pub const FAMILIES: &[WidgetFamily] = &[
    WidgetFamily {
        id: "hardware-performance",
        name: "硬體效能",
        aliases: &["硬體", "效能", "系統監測"],
        official: true,
    },
    WidgetFamily {
        id: "storage-network",
        name: "磁碟與網路",
        aliases: &["磁碟", "網路", "儲存"],
        official: true,
    },
    WidgetFamily {
        id: "power-devices",
        name: "電力與裝置",
        aliases: &["電力", "電源", "電量"],
        official: true,
    },
    WidgetFamily {
        id: "date-time",
        name: "日期與時間",
        aliases: &["時間", "日期", "時間效率"],
        official: true,
    },
    WidgetFamily {
        id: "focus-tasks",
        name: "專注與待辦",
        aliases: &["專注", "待辦", "番茄"],
        official: true,
    },
    WidgetFamily {
        id: "media-audio",
        name: "媒體與音效",
        aliases: &["媒體", "音效", "音樂"],
        official: true,
    },
    WidgetFamily {
        id: "weather",
        name: "天氣預報",
        aliases: &["天氣"],
        official: true,
    },
    WidgetFamily {
        id: "stocks",
        name: "股市資訊",
        aliases: &["股市", "股票"],
        official: true,
    },
    WidgetFamily {
        id: "ai-usage",
        name: "AI 使用量",
        aliases: &["AI", "Codex", "Claude"],
        official: true,
    },
    WidgetFamily {
        id: "launcher",
        name: "快速啟動器",
        aliases: &["啟動器", "啟動", "快速啟動"],
        official: true,
    },
];

/// 第三方未宣告家族時的後備家族（未分類；不在 [`FAMILIES`] 的 10 項官方家族之內）。
pub const FAMILY_OTHER: WidgetFamily = WidgetFamily {
    id: "other",
    name: "未分類",
    aliases: &[],
    official: false,
};

/// 22 個內建款式（`package_id` 與 [`FAMILIES`] 的家族歸屬見規格對照表）。
pub const VARIANTS: &[WidgetVariant] = &[
    // hardware-performance 硬體效能（5 個款式）
    WidgetVariant {
        id: "overview",
        name: "系統總覽",
        package_id: "com.deskkit.system-usage",
        family_id: "hardware-performance",
        aliases: &["系統使用量", "效能總覽"],
    },
    WidgetVariant {
        id: "cpu-cores",
        name: "處理器核心",
        package_id: "com.deskkit.cpu-cores",
        family_id: "hardware-performance",
        aliases: &["CPU", "CPU 核心"],
    },
    WidgetVariant {
        id: "memory",
        name: "記憶體",
        package_id: "com.deskkit.memory",
        family_id: "hardware-performance",
        aliases: &["RAM"],
    },
    WidgetVariant {
        id: "gpu",
        name: "顯示卡監測",
        package_id: "com.deskkit.gpu-monitor",
        family_id: "hardware-performance",
        aliases: &["GPU", "顯示卡"],
    },
    WidgetVariant {
        id: "processes",
        name: "處理序排行",
        package_id: "com.deskkit.top-processes",
        family_id: "hardware-performance",
        aliases: &["處理序", "程序", "工作管理員"],
    },
    // storage-network 磁碟與網路（3 個款式）
    WidgetVariant {
        id: "disk-space",
        name: "磁碟儲存空間",
        package_id: "com.deskkit.storage",
        family_id: "storage-network",
        aliases: &["磁碟", "硬碟", "儲存空間"],
    },
    WidgetVariant {
        id: "disk-io",
        name: "磁碟活動",
        package_id: "com.deskkit.disk-activity",
        family_id: "storage-network",
        aliases: &["磁碟輸送量", "IO"],
    },
    WidgetVariant {
        id: "network",
        name: "網路狀態",
        package_id: "com.deskkit.network-status",
        family_id: "storage-network",
        aliases: &["網路", "網速", "流量"],
    },
    // power-devices 電力與裝置（2 個款式）
    WidgetVariant {
        id: "multi-device",
        name: "多裝置總覽",
        package_id: "com.deskkit.battery",
        family_id: "power-devices",
        aliases: &["電池", "筆電電池", "週邊電量"],
    },
    WidgetVariant {
        id: "single-device",
        name: "單一裝置電量",
        package_id: "com.deskkit.device-battery",
        family_id: "power-devices",
        aliases: &["裝置電量", "藍牙裝置", "滑鼠電量"],
    },
    // date-time 日期與時間（4 個款式）
    WidgetVariant {
        id: "calendar",
        name: "行事曆",
        package_id: "com.deskkit.calendar",
        family_id: "date-time",
        aliases: &["日曆", "事件", "行事曆"],
    },
    WidgetVariant {
        id: "clock-lunar",
        name: "時鐘與農曆",
        package_id: "com.deskkit.clock",
        family_id: "date-time",
        aliases: &["時鐘", "農曆", "時間", "干支"],
    },
    WidgetVariant {
        id: "countdown",
        name: "倒數日",
        package_id: "com.deskkit.countdown",
        family_id: "date-time",
        aliases: &["倒數", "紀念日", "倒数日"],
    },
    WidgetVariant {
        id: "time-progress",
        name: "時間進度",
        package_id: "com.deskkit.time-progress",
        family_id: "date-time",
        aliases: &["年度進度", "進度條", "今年進度"],
    },
    // focus-tasks 專注與待辦（2 個款式）
    WidgetVariant {
        id: "todo",
        name: "待辦便條",
        package_id: "com.deskkit.notes-todo",
        family_id: "focus-tasks",
        aliases: &["待辦", "便條", "備忘錄", "Todo", "待辦清單"],
    },
    WidgetVariant {
        id: "pomodoro",
        name: "專注番茄鐘",
        package_id: "com.deskkit.pomodoro",
        family_id: "focus-tasks",
        aliases: &["番茄鐘", "番茄", "专注"],
    },
    // media-audio 媒體與音效（2 個款式）
    WidgetVariant {
        id: "now-playing",
        name: "媒體正在播放",
        package_id: "com.deskkit.media-player",
        family_id: "media-audio",
        aliases: &["音樂", "媒體", "撥放器"],
    },
    WidgetVariant {
        id: "volume-mixer",
        name: "音量與混音器",
        package_id: "com.deskkit.quick-actions",
        family_id: "media-audio",
        aliases: &["音量", "混音器", "音量輸出"],
    },
    // weather 天氣預報（1 個款式）
    WidgetVariant {
        id: "weather",
        name: "天氣預報",
        package_id: "com.deskkit.weather",
        family_id: "weather",
        aliases: &["天氣", "溫度", "預報"],
    },
    // stocks 股市資訊（1 個款式）
    WidgetVariant {
        id: "stocks",
        name: "股市資訊",
        package_id: "com.deskkit.stocks",
        family_id: "stocks",
        aliases: &["股票", "大盤", "加權指數", "台股"],
    },
    // ai-usage AI 使用量（1 個款式）
    WidgetVariant {
        id: "ai-usage",
        name: "AI 使用量",
        package_id: "com.deskkit.ai-usage",
        family_id: "ai-usage",
        aliases: &["AI 用量", "Codex 用量", "Claude 用量", "额度"],
    },
    // launcher 快速啟動器（1 個款式）
    WidgetVariant {
        id: "launcher",
        name: "快速啟動器",
        package_id: "com.deskkit.launcher",
        family_id: "launcher",
        aliases: &["啟動器", "啟動", "快速啟動", "程式啟動"],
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

/// 依套件 ID（或含 `#n` 後綴的實例鍵，先經 [`package_of`] 解析）查詢所屬家族與款式。
#[must_use]
pub fn family_of_package(package: &str) -> Option<(&'static WidgetFamily, &'static WidgetVariant)> {
    let package = package_of(package);
    let variant = VARIANTS.iter().find(|v| v.package_id == package)?;
    let family = FAMILIES
        .iter()
        .find(|f| f.id == variant.family_id)
        .unwrap_or(&FAMILY_OTHER);
    Some((family, variant))
}

/// 依套件 ID（或含 `#n` 後綴的實例鍵）查詢款式；找不到時回傳 `None`。
#[must_use]
pub fn variant_of_package(package: &str) -> Option<&'static WidgetVariant> {
    let package = package_of(package);
    VARIANTS.iter().find(|v| v.package_id == package)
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

/// 某款式的第一個家族命中款式（供家族命中時一歩定位）。
fn first_variant_of(family_id: &str) -> Option<&'static WidgetVariant> {
    VARIANTS.iter().find(|v| v.family_id == family_id)
}

/// 管理中心模糊搜尋：不區分大小寫子字串比對家族 ID／名稱／別名，
/// 與款式的 ID／名稱／別名／套件 ID 尾段（最後一個 `.` 之後的部分）。
///
/// - 家族命中時附上其**第一個**款式（若有）以便一歩定位；同一家族只出現一次。
/// - 空查詢（或純空白）回傳全部 10 個官方家族；比對不到任何項目時回傳空 Vec。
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
        let package_tail = variant
            .package_id
            .rsplit_once('.')
            .map_or(variant.package_id, |(_, tail)| tail);
        let variant_hit = matches(variant.id, &needle)
            || matches(variant.name, &needle)
            || variant.aliases.iter().any(|alias| matches(alias, &needle))
            || matches(package_tail, &needle);
        if variant_hit {
            if let Some(family) = FAMILIES
                .iter()
                .find(|f| f.id == variant.family_id)
                .or(Some(&FAMILY_OTHER))
            {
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
    fn 註冊表完整性_家族十個且唯一() {
        assert_eq!(official_family_count(), 10);
        assert_eq!(FAMILIES.len(), 10);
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
    fn 註冊表完整性_款式二十二個且套件唯一() {
        assert_eq!(VARIANTS.len(), 22);
        let mut packages: Vec<&str> = VARIANTS.iter().map(|variant| variant.package_id).collect();
        let total = packages.len();
        packages.sort_unstable();
        packages.dedup();
        assert_eq!(packages.len(), total);
        assert!(
            VARIANTS
                .iter()
                .all(|variant| variant.package_id.starts_with("com.deskkit."))
        );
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

    #[test]
    fn 註冊表完整性_每家族款式數() {
        assert_eq!(variants_of("hardware-performance").len(), 5);
        assert_eq!(variants_of("storage-network").len(), 3);
        assert_eq!(variants_of("power-devices").len(), 2);
        assert_eq!(variants_of("date-time").len(), 4);
        assert_eq!(variants_of("focus-tasks").len(), 2);
        assert_eq!(variants_of("media-audio").len(), 2);
        for family_id in ["weather", "stocks", "ai-usage", "launcher"] {
            assert_eq!(variants_of(family_id).len(), 1, "{family_id}");
        }
    }

    #[test]
    fn 查詢_家族款式與實例鍵() {
        let family = family_by_id("date-time").expect("date-time");
        assert_eq!(family.name, "日期與時間");
        assert!(family_by_id("nope").is_none());
        assert!(variant_by_id("clock-lunar").is_some());
        assert!(variant_by_id("nope").is_none());
        let (family, variant) = family_of_package("com.deskkit.weather").expect("weather");
        assert_eq!((family.id, variant.id), ("weather", "weather"));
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
            ("農曆", "date-time", "clock-lunar"),
            ("GPU", "hardware-performance", "gpu"),
            ("番茄鐘", "focus-tasks", "pomodoro"),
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
        assert_eq!(hits.len(), 10);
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
