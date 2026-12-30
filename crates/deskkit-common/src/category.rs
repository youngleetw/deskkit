//! 小工具類別標籤與使用者自訂類別模型（純資料與驗證邏輯，無 Win32 相依）。
//!
//! 支援：
//! - 內建標準類別：10 個官方類別（每個 [`crate::family::registry::FAMILIES`] 屬於其中一個）與 `未分類`
//! - `manifest.toml` 的選填 `[widget].category` 欄位（省略時自動依官方套件 ID 推斷）
//! - 使用者自訂類別（新增、改名、刪除）與單一小工具的類別覆寫（向下相容持久化於 `layout.json`）

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::family::registry::family_of_package;

/// 類別顯示名稱長度上限（字元）。
pub const MAX_CATEGORY_NAME_CHARS: usize = 16;
/// 使用者自訂類別數量上限（確保管理中心篩選列與設定列維持簡潔排版）。
pub const MAX_CUSTOM_CATEGORIES: usize = 12;

/// 內建類別識別鍵：系統監測。
pub(crate) const CATEGORY_SYSTEM: &str = "system";
/// 內建類別識別鍵：磁碟與網路。
pub(crate) const CATEGORY_STORAGE: &str = "storage";
/// 內建類別識別鍵：電力與裝置。
pub(crate) const CATEGORY_POWER: &str = "power";
/// 內建類別識別鍵：日期與時間。
pub(crate) const CATEGORY_TIME: &str = "time";
/// 內建類別識別鍵：專注與待辦。
pub(crate) const CATEGORY_FOCUS: &str = "focus";
/// 內建類別識別鍵：媒體與音效。
pub(crate) const CATEGORY_MEDIA: &str = "media";
/// 內建類別識別鍵：天氣與生活。
pub(crate) const CATEGORY_LIFE: &str = "life";
/// 內建類別識別鍵：財經市場。
pub(crate) const CATEGORY_FINANCE: &str = "finance";
/// 內建類別識別鍵：AI 與開發。
pub(crate) const CATEGORY_AI: &str = "ai";
/// 內建類別識別鍵：系統工具。
pub(crate) const CATEGORY_TOOLS: &str = "tools";
/// 內建類別識別鍵：未分類（第三方未指定或未知類別的後備）。
pub const CATEGORY_OTHER: &str = "other";

/// 內建類別靜態定義。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinCategory {
    /// 穩定識別鍵（供 Manifest、`layout.json` 與篩選使用）
    pub id: &'static str,
    /// 管理中心顯示名稱
    pub name: &'static str,
    /// Apple 標籤識別色相角（0..=360）；`None` 表示中性石墨灰
    pub color_hue: Option<u16>,
}

/// 內建類別清單（依管理中心預設展示順序排列）。
pub(crate) const BUILTIN_CATEGORIES: [BuiltinCategory; 11] = [
    BuiltinCategory {
        id: CATEGORY_SYSTEM,
        name: "系統監測",
        color_hue: Some(211),
    },
    BuiltinCategory {
        id: CATEGORY_STORAGE,
        name: "磁碟與網路",
        color_hue: Some(192),
    },
    BuiltinCategory {
        id: CATEGORY_POWER,
        name: "電力與裝置",
        color_hue: Some(135),
    },
    BuiltinCategory {
        id: CATEGORY_TIME,
        name: "日期與時間",
        color_hue: Some(34),
    },
    BuiltinCategory {
        id: CATEGORY_FOCUS,
        name: "專注與待辦",
        color_hue: Some(4),
    },
    BuiltinCategory {
        id: CATEGORY_MEDIA,
        name: "媒體與音效",
        color_hue: Some(349),
    },
    BuiltinCategory {
        id: CATEGORY_LIFE,
        name: "天氣與生活",
        color_hue: Some(241),
    },
    BuiltinCategory {
        id: CATEGORY_FINANCE,
        name: "財經市場",
        color_hue: Some(160),
    },
    BuiltinCategory {
        id: CATEGORY_AI,
        name: "AI 與開發",
        color_hue: Some(280),
    },
    BuiltinCategory {
        id: CATEGORY_TOOLS,
        name: "系統工具",
        color_hue: Some(48),
    },
    BuiltinCategory {
        id: CATEGORY_OTHER,
        name: "未分類",
        color_hue: None,
    },
];

/// 改版前的內建類別顯示名稱 → 目前的識別鍵（舊 Manifest 可能以顯示名稱宣告類別）。
const RENAMED_CATEGORIES: [(&str, &str); 3] = [
    ("電力裝置", CATEGORY_POWER),
    ("時間效率", CATEGORY_TIME),
    ("生活與工作", CATEGORY_LIFE),
];

/// 自訂類別循環使用的 Apple 質感色相表（建立新類別時自動分配）。
const CUSTOM_CATEGORY_HUES: [u16; 8] = [192, 349, 241, 48, 4, 160, 295, 22];

/// 使用者自訂的小工具類別。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CustomCategory {
    /// 穩定唯一識別鍵（以 `custom:` 開頭）
    pub id: String,
    /// 顯示名稱（1..=16 字元）
    pub name: String,
    /// 標籤識別色相角（0..=360）
    #[serde(default = "default_custom_hue")]
    pub color_hue: u16,
}

const fn default_custom_hue() -> u16 {
    CUSTOM_CATEGORY_HUES[0]
}

/// 統一視圖下的類別資訊（涵蓋內建與使用者自訂類別）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryDescriptor {
    /// 穩定識別鍵
    pub id: String,
    /// 顯示名稱
    pub name: String,
    /// 標籤色相（`None` 表示中性灰）
    pub color_hue: Option<u16>,
    /// 是否為使用者自訂類別（可刪除／改名）
    pub custom: bool,
}

/// 類別操作錯誤。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CategoryError {
    /// 名稱為空或僅含空白
    #[error("類別名稱不能為空白")]
    EmptyName,
    /// 名稱超過長度上限
    #[error("類別名稱最多 {MAX_CATEGORY_NAME_CHARS} 個字")]
    TooLong,
    /// 名稱含換行、控制字元或雙向文字控制符
    #[error("類別名稱不能包含控制字元或換行")]
    InvalidCharacters,
    /// 與既有類別（含「全部」或內建類別）同名
    #[error("已有相同名稱的類別")]
    DuplicateName,
    /// 已達自訂類別數量上限
    #[error("最多可建立 {MAX_CUSTOM_CATEGORIES} 個自訂類別")]
    LimitReached,
    /// 指定的自訂類別不存在
    #[error("找不到指定的自訂類別")]
    NotFound,
}

/// 檢查並正規化使用者輸入的類別名稱（去掉前後空白）。
///
/// # Errors
/// 空白、過長或包含控制／方向控制字元時回傳 [`CategoryError`]。
pub(crate) fn validate_category_name(raw: &str) -> Result<String, CategoryError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CategoryError::EmptyName);
    }
    if trimmed.chars().count() > MAX_CATEGORY_NAME_CHARS {
        return Err(CategoryError::TooLong);
    }
    if trimmed.chars().any(is_disallowed_category_char) {
        return Err(CategoryError::InvalidCharacters);
    }
    Ok(trimmed.to_string())
}

/// 控制字元或可能偽裝顯示方向的 Unicode Bidi 字元。
fn is_disallowed_category_char(ch: char) -> bool {
    ch.is_control() || crate::is_bidi_control(ch)
}

/// 查找內建類別（接受 ID 如 `"system"` 或顯示名稱如 `"系統監測"`，不分大小寫）。
#[must_use]
pub fn find_builtin_category(key_or_name: &str) -> Option<BuiltinCategory> {
    let trimmed = key_or_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let key = RENAMED_CATEGORIES
        .iter()
        .find(|(old_name, _)| *old_name == trimmed)
        .map_or(trimmed, |(_, id)| *id);
    BUILTIN_CATEGORIES
        .iter()
        .copied()
        .find(|c| c.id.eq_ignore_ascii_case(key) || c.name == key)
}

/// 顯示名稱是否與內建類別相同（使用者自訂類別的撞名判斷）。
///
/// 只比對名稱、不比對識別鍵：使用者把類別取名為「AI」「Media」並不等於內建的 `ai`、`media`。
fn builtin_with_name(name: &str) -> Option<&'static BuiltinCategory> {
    BUILTIN_CATEGORIES.iter().find(|c| c.name == name)
}

/// 官方小工具（含整併前的舊套件 ID）的內建類別；非官方套件為 `None`。
fn official_category(widget_id: &str) -> Option<&'static str> {
    family_of_package(widget_id).map(|(family, _)| family.category_id)
}

/// 決定小工具在沒有使用者覆寫時的預設類別識別鍵。
///
/// 官方套件一律以註冊表為準（舊 Manifest 仍宣告改版前較粗的類別），其餘依 Manifest 宣告。
#[must_use]
pub fn default_category_for<'a>(
    widget_id: &str,
    manifest_category: &str,
    custom_categories: &'a [CustomCategory],
) -> &'a str {
    if let Some(official) = official_category(widget_id) {
        return official;
    }
    if let Some(builtin) = find_builtin_category(manifest_category) {
        return builtin.id;
    }
    let trimmed = manifest_category.trim();
    if !trimmed.is_empty() {
        if let Some(custom) = custom_categories
            .iter()
            .find(|c| c.id.eq_ignore_ascii_case(trimmed) || c.name.eq_ignore_ascii_case(trimmed))
        {
            return custom.id.as_str();
        }
    }
    CATEGORY_OTHER
}

/// 計算某小工具目前生效的類別識別鍵（優先使用使用者覆寫；若該覆寫指向已刪除的自訂類別則退回預設）。
#[must_use]
pub fn effective_category_id<'a, S: BuildHasher>(
    widget_id: &str,
    manifest_category: &str,
    custom_categories: &'a [CustomCategory],
    overrides: &'a HashMap<String, String, S>,
) -> &'a str {
    if let Some(ov) = overrides.get(widget_id) {
        if let Some(builtin) = find_builtin_category(ov) {
            return builtin.id;
        }
        if let Some(custom) = custom_categories.iter().find(|c| c.id == *ov) {
            return custom.id.as_str();
        }
    }
    default_category_for(widget_id, manifest_category, custom_categories)
}

/// 依類別 ID 取得顯示名稱與色相（未知時退回「未分類」）。
#[must_use]
pub fn resolve_category_descriptor(
    category_id: &str,
    custom_categories: &[CustomCategory],
) -> CategoryDescriptor {
    if let Some(b) = find_builtin_category(category_id) {
        return CategoryDescriptor {
            id: b.id.to_string(),
            name: b.name.to_string(),
            color_hue: b.color_hue,
            custom: false,
        };
    }
    if let Some(c) = custom_categories.iter().find(|c| c.id == category_id) {
        return CategoryDescriptor {
            id: c.id.clone(),
            name: c.name.clone(),
            color_hue: Some(c.color_hue % 360),
            custom: true,
        };
    }
    CategoryDescriptor {
        id: CATEGORY_OTHER.to_string(),
        name: "未分類".to_string(),
        color_hue: None,
        custom: false,
    }
}

/// 列出所有可用類別（官方類別 → 使用者自訂類別 → 未分類），供管理中心篩選與設定使用。
#[must_use]
pub fn all_category_descriptors(custom_categories: &[CustomCategory]) -> Vec<CategoryDescriptor> {
    let mut out = Vec::with_capacity(BUILTIN_CATEGORIES.len() + custom_categories.len());
    for b in BUILTIN_CATEGORIES.iter().filter(|b| b.id != CATEGORY_OTHER) {
        out.push(CategoryDescriptor {
            id: b.id.to_string(),
            name: b.name.to_string(),
            color_hue: b.color_hue,
            custom: false,
        });
    }
    for c in custom_categories {
        out.push(CategoryDescriptor {
            id: c.id.clone(),
            name: c.name.clone(),
            color_hue: Some(c.color_hue % 360),
            custom: true,
        });
    }
    out.push(CategoryDescriptor {
        id: CATEGORY_OTHER.to_string(),
        name: "未分類".to_string(),
        color_hue: None,
        custom: false,
    });
    out
}

/// 檢查名稱是否與保留詞、內建類別或既有自訂類別衝突（`ignore_id` 用於改名時排除自身）。
fn is_duplicate_name(
    name: &str,
    custom_categories: &[CustomCategory],
    ignore_id: Option<&str>,
) -> bool {
    if name == "全部" || name.eq_ignore_ascii_case("all") {
        return true;
    }
    if builtin_with_name(name).is_some() {
        return true;
    }
    let lower = name.to_lowercase();
    custom_categories
        .iter()
        .any(|c| ignore_id.is_none_or(|id| c.id != id) && c.name.to_lowercase() == lower)
}

/// 新增一個使用者自訂類別（自動分配唯一 `custom:N` ID 與 Apple 識別色相）。
///
/// # Errors
/// 名稱不合法、重複或已達上限時回傳 [`CategoryError`]。
pub fn add_custom_category(
    custom_categories: &mut Vec<CustomCategory>,
    raw_name: &str,
) -> Result<CustomCategory, CategoryError> {
    if custom_categories.len() >= MAX_CUSTOM_CATEGORIES {
        return Err(CategoryError::LimitReached);
    }
    let name = validate_category_name(raw_name)?;
    if is_duplicate_name(&name, custom_categories, None) {
        return Err(CategoryError::DuplicateName);
    }
    // 採單調遞增（max_seq + 1）而非填補空缺，避免刪除舊類別後新類別重用同一 ID 而誤綁暫未載入小工具的殘留覆寫
    let max_seq = custom_categories
        .iter()
        .filter_map(|c| c.id.strip_prefix("custom:"))
        .filter_map(|n| n.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    let used_ids: HashSet<&str> = custom_categories.iter().map(|c| c.id.as_str()).collect();
    let mut seq = max_seq.saturating_add(1);
    let id = loop {
        let candidate = format!("custom:{seq}");
        if !used_ids.contains(candidate.as_str()) {
            break candidate;
        }
        seq = seq.saturating_add(1);
    };
    // 優先挑選尚未被現有自訂類別使用的 Apple 色相，避免刪除再新增後連續撞色
    let hue = CUSTOM_CATEGORY_HUES
        .iter()
        .copied()
        .find(|candidate| !custom_categories.iter().any(|c| c.color_hue == *candidate))
        .unwrap_or(CUSTOM_CATEGORY_HUES[custom_categories.len() % CUSTOM_CATEGORY_HUES.len()]);
    let created = CustomCategory {
        id,
        name,
        color_hue: hue,
    };
    custom_categories.push(created.clone());
    Ok(created)
}

/// 重新命名既有的使用者自訂類別。
///
/// # Errors
/// 找不到類別、名稱不合法或與其他類別重複時回傳 [`CategoryError`]。
pub fn rename_custom_category(
    custom_categories: &mut [CustomCategory],
    category_id: &str,
    raw_name: &str,
) -> Result<(), CategoryError> {
    let name = validate_category_name(raw_name)?;
    if is_duplicate_name(&name, custom_categories, Some(category_id)) {
        return Err(CategoryError::DuplicateName);
    }
    let Some(entry) = custom_categories.iter_mut().find(|c| c.id == category_id) else {
        return Err(CategoryError::NotFound);
    };
    entry.name = name;
    Ok(())
}

/// 刪除一個使用者自訂類別，並自動清除指向它的所有小工具覆寫（讓它們退回預設類別）。
/// 回傳是否真的刪除了一筆項目。
pub fn remove_custom_category<S: BuildHasher>(
    custom_categories: &mut Vec<CustomCategory>,
    overrides: &mut HashMap<String, String, S>,
    category_id: &str,
) -> bool {
    let before = custom_categories.len();
    custom_categories.retain(|c| c.id != category_id);
    if custom_categories.len() == before {
        return false;
    }
    overrides.retain(|_, v| v != category_id);
    true
}

/// 清洗從外部設定檔載入的自訂類別與小工具覆寫（移除非法、重複、超量與懸空參照）。
///
/// 自訂類別若與內建類別同名（例如使用者早已自建「磁碟與網路」），會併入該內建類別並改寫指向它的覆寫，
/// 不遺失使用者的分類。
pub fn sanitize_categories<S: BuildHasher>(
    custom_categories: &mut Vec<CustomCategory>,
    overrides: &mut HashMap<String, String, S>,
) {
    let mut seen_ids = HashSet::new();
    let mut seen_names = HashSet::new();
    let mut cleaned = Vec::new();
    for item in custom_categories.drain(..) {
        if cleaned.len() >= MAX_CUSTOM_CATEGORIES {
            break;
        }
        let id = item.id.trim().to_string();
        if !id.starts_with("custom:") || id.len() <= "custom:".len() || id.len() > 32 {
            continue;
        }
        let Ok(name) = validate_category_name(&item.name) else {
            continue;
        };
        if name == "全部" || name.eq_ignore_ascii_case("all") {
            continue;
        }
        if let Some(builtin) = builtin_with_name(&name) {
            for target in overrides.values_mut().filter(|target| **target == id) {
                *target = builtin.id.to_string();
            }
            continue;
        }
        let lower = name.to_lowercase();
        if !seen_ids.insert(id.clone()) || !seen_names.insert(lower) {
            continue;
        }
        cleaned.push(CustomCategory {
            id,
            name,
            color_hue: item.color_hue % 360,
        });
    }
    *custom_categories = cleaned;

    overrides.retain(|_, cat_id| {
        find_builtin_category(cat_id).is_some() || custom_categories.iter().any(|c| c.id == *cat_id)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_inference_covers_official_widgets_and_falls_back_to_other() {
        let category =
            |id: &str, manifest: &str| default_category_for(id, manifest, &[]).to_string();
        // 每個官方家族都屬於內建類別，除了「其他」每一類都有家族；一個類別可以有多個家族
        let mut official: Vec<&str> = BUILTIN_CATEGORIES.iter().map(|c| c.id).collect();
        official.retain(|id| *id != CATEGORY_OTHER);
        official.sort_unstable();
        let mut families: Vec<&str> = crate::family::registry::FAMILIES
            .iter()
            .map(|f| f.category_id)
            .collect();
        families.sort_unstable();
        families.dedup();
        assert_eq!(official, families);
        assert_eq!(category("com.deskkit.system-monitor", ""), CATEGORY_SYSTEM);
        // 舊套件的 Manifest 仍宣告改版前的類別：以註冊表為準
        assert_eq!(category("com.deskkit.storage", "system"), CATEGORY_STORAGE);
        assert_eq!(category("com.deskkit.stocks", "life"), CATEGORY_FINANCE);
        assert_eq!(category("com.deskkit.alarm", ""), CATEGORY_TIME);
        assert_eq!(category("com.deskkit.timer", ""), CATEGORY_TIME);
        assert_eq!(category("com.deskkit.album", ""), CATEGORY_MEDIA);
        assert_eq!(category("com.deskkit.home", ""), CATEGORY_TOOLS);
        assert_eq!(category("com.example.thirdparty", ""), CATEGORY_OTHER);
        // 第三方以舊顯示名稱宣告仍可對應
        assert_eq!(
            category("com.example.thirdparty", "時間效率"),
            CATEGORY_TIME
        );
    }

    #[test]
    fn custom_categories_named_like_a_builtin_id_are_kept() {
        let mut custom = Vec::new();
        for name in ["AI", "Media", "Tools", "Focus", "Storage", "Finance"] {
            add_custom_category(&mut custom, name).expect(name);
        }
        let before = custom.clone();
        let mut overrides: HashMap<String, String> = custom
            .iter()
            .map(|c| (format!("com.example.{}", c.color_hue), c.id.clone()))
            .collect();
        let overrides_before = overrides.clone();
        sanitize_categories(&mut custom, &mut overrides);
        assert_eq!(custom, before);
        assert_eq!(overrides, overrides_before);
        rename_custom_category(&mut custom, "custom:1", "system").expect("rename");
        assert_eq!(
            add_custom_category(&mut custom, "AI 與開發"),
            Err(CategoryError::DuplicateName)
        );
    }

    #[test]
    fn sanitize_merges_custom_category_that_now_matches_a_builtin_name() {
        let mut custom = vec![CustomCategory {
            id: "custom:1".into(),
            name: "磁碟與網路".into(),
            color_hue: 10,
        }];
        let mut overrides = HashMap::from([("com.example.x".to_string(), "custom:1".to_string())]);
        sanitize_categories(&mut custom, &mut overrides);
        assert_eq!(custom.len(), 0);
        assert_eq!(
            overrides.get("com.example.x").map(String::as_str),
            Some(CATEGORY_STORAGE)
        );
    }

    #[test]
    fn custom_category_lifecycle_validates_dedupes_and_cleans_overrides() {
        let mut custom = Vec::new();
        let mut overrides = HashMap::new();

        let work = add_custom_category(&mut custom, "  工作儀表板  ").expect("add work");
        assert_eq!(work.id, "custom:1");
        assert_eq!(work.name, "工作儀表板");

        // 重複或保留詞會被拒
        assert_eq!(
            add_custom_category(&mut custom, "工作儀表板"),
            Err(CategoryError::DuplicateName)
        );
        assert_eq!(
            add_custom_category(&mut custom, "系統監測"),
            Err(CategoryError::DuplicateName)
        );
        assert_eq!(
            add_custom_category(&mut custom, "全部"),
            Err(CategoryError::DuplicateName)
        );
        assert_eq!(
            add_custom_category(&mut custom, "bad\nname"),
            Err(CategoryError::InvalidCharacters)
        );
        assert_eq!(
            add_custom_category(&mut custom, "   "),
            Err(CategoryError::EmptyName)
        );

        overrides.insert("com.deskkit.weather".to_string(), work.id.clone());
        assert_eq!(
            effective_category_id("com.deskkit.weather", "life", &custom, &overrides),
            work.id.as_str()
        );

        rename_custom_category(&mut custom, &work.id, "日常必看").expect("rename");
        assert_eq!(
            resolve_category_descriptor(&work.id, &custom).name,
            "日常必看"
        );

        assert!(remove_custom_category(
            &mut custom,
            &mut overrides,
            &work.id
        ));
        assert!(overrides.is_empty());
        assert_eq!(
            effective_category_id("com.deskkit.weather", "life", &custom, &overrides),
            CATEGORY_LIFE
        );
    }

    #[test]
    fn sanitize_drops_invalid_duplicates_and_dangling_overrides() {
        let mut custom = vec![
            CustomCategory {
                id: "custom:1".into(),
                name: "工作".into(),
                color_hue: 400,
            },
            CustomCategory {
                id: "bad-id".into(),
                name: "無效".into(),
                color_hue: 10,
            },
            CustomCategory {
                id: "custom:2".into(),
                name: "工作".into(), // 重複名稱
                color_hue: 20,
            },
            CustomCategory {
                id: "custom:3".into(),
                name: "系統監測".into(), // 內建名稱衝突
                color_hue: 30,
            },
        ];
        let mut overrides = HashMap::from([
            ("com.deskkit.clock".into(), "custom:1".into()),
            ("com.deskkit.weather".into(), "custom:999".into()),
        ]);

        sanitize_categories(&mut custom, &mut overrides);
        assert_eq!(custom.len(), 1);
        assert_eq!(custom[0].color_hue, 40);
        assert_eq!(overrides.len(), 1);
        assert_eq!(
            overrides.get("com.deskkit.clock").map(String::as_str),
            Some("custom:1")
        );
    }

    #[test]
    fn custom_category_avoids_hue_collision_and_id_reuse_after_delete() {
        let mut custom = Vec::new();
        let mut overrides = HashMap::new();
        let a = add_custom_category(&mut custom, "一號").expect("add a");
        let b = add_custom_category(&mut custom, "二號").expect("add b");
        assert_ne!(a.color_hue, b.color_hue);
        assert!(remove_custom_category(&mut custom, &mut overrides, &a.id));
        let c = add_custom_category(&mut custom, "三號").expect("add c");
        assert_eq!(c.id, "custom:3");
        assert_ne!(c.color_hue, b.color_hue);
    }
}
