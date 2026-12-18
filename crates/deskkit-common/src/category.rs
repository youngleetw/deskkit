//! 小工具類別標籤與使用者自訂類別模型（純資料與驗證邏輯，無 Win32 相依）。
//!
//! 支援：
//! - 內建標準類別（`系統監測`、`電力裝置`、`時間效率`、`生活與工作`、`未分類`）
//! - `manifest.toml` 的選填 `[widget].category` 欄位（省略時自動依官方套件 ID 推斷）
//! - 使用者自訂類別（新增、改名、刪除）與單一小工具的類別覆寫（向下相容持久化於 `layout.json`）

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// 類別顯示名稱長度上限（字元）。
pub(crate) const MAX_CATEGORY_NAME_CHARS: usize = 16;
/// 使用者自訂類別數量上限（確保管理中心篩選列與設定列維持簡潔排版）。
pub const MAX_CUSTOM_CATEGORIES: usize = 12;

/// 內建類別識別鍵：系統監測。
pub(crate) const CATEGORY_SYSTEM: &str = "system";
/// 內建類別識別鍵：電力裝置。
pub(crate) const CATEGORY_POWER: &str = "power";
/// 內建類別識別鍵：時間效率。
pub(crate) const CATEGORY_TIME: &str = "time";
/// 內建類別識別鍵：生活與工作。
pub(crate) const CATEGORY_LIFE: &str = "life";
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
pub(crate) const BUILTIN_CATEGORIES: [BuiltinCategory; 5] = [
    BuiltinCategory {
        id: CATEGORY_SYSTEM,
        name: "系統監測",
        color_hue: Some(211),
    },
    BuiltinCategory {
        id: CATEGORY_POWER,
        name: "電力裝置",
        color_hue: Some(135),
    },
    BuiltinCategory {
        id: CATEGORY_TIME,
        name: "時間效率",
        color_hue: Some(34),
    },
    BuiltinCategory {
        id: CATEGORY_LIFE,
        name: "生活與工作",
        color_hue: Some(280),
    },
    BuiltinCategory {
        id: CATEGORY_OTHER,
        name: "未分類",
        color_hue: None,
    },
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
    BUILTIN_CATEGORIES
        .iter()
        .copied()
        .find(|c| c.id.eq_ignore_ascii_case(trimmed) || c.name == trimmed)
}

/// 依官方小工具 ID 推斷預設內建類別（向下相容尚未宣告 `category` 的舊版 Manifest）。
#[must_use]
pub(crate) fn infer_builtin_category(widget_id: &str) -> &'static str {
    match widget_id {
        "com.deskkit.system-usage"
        | "com.deskkit.cpu-cores"
        | "com.deskkit.memory"
        | "com.deskkit.gpu-monitor"
        | "com.deskkit.disk-activity"
        | "com.deskkit.storage"
        | "com.deskkit.top-processes"
        | "com.deskkit.network-status" => CATEGORY_SYSTEM,
        "com.deskkit.battery" | "com.deskkit.device-battery" => CATEGORY_POWER,
        "com.deskkit.clock"
        | "com.deskkit.calendar"
        | "com.deskkit.countdown"
        | "com.deskkit.time-progress"
        | "com.deskkit.pomodoro" => CATEGORY_TIME,
        "com.deskkit.notes-todo"
        | "com.deskkit.quick-actions"
        | "com.deskkit.launcher"
        | "com.deskkit.media-player"
        | "com.deskkit.weather"
        | "com.deskkit.stocks"
        | "com.deskkit.ai-usage" => CATEGORY_LIFE,
        _ => CATEGORY_OTHER,
    }
}

/// 決定小工具在沒有使用者覆寫時的預設類別識別鍵。
#[must_use]
pub fn default_category_for<'a>(
    widget_id: &str,
    manifest_category: &str,
    custom_categories: &'a [CustomCategory],
) -> &'a str {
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
    infer_builtin_category(widget_id)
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

/// 列出所有可用類別（內建前 4 類 → 使用者自訂類別 → 未分類），供管理中心篩選與設定使用。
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
    if find_builtin_category(name).is_some() {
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
        if name == "全部"
            || name.eq_ignore_ascii_case("all")
            || find_builtin_category(&name).is_some()
        {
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
        assert_eq!(
            infer_builtin_category("com.deskkit.system-usage"),
            CATEGORY_SYSTEM
        );
        assert_eq!(
            infer_builtin_category("com.deskkit.battery"),
            CATEGORY_POWER
        );
        assert_eq!(infer_builtin_category("com.deskkit.clock"), CATEGORY_TIME);
        assert_eq!(infer_builtin_category("com.deskkit.weather"), CATEGORY_LIFE);
        assert_eq!(
            infer_builtin_category("com.example.thirdparty"),
            CATEGORY_OTHER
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
