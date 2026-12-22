//! 同一小工具的多個實例（`FP-30`）：實例鍵的格式與驗證。
//!
//! - 第一個實例沿用**無後綴**的套件 ID（`com.deskkit.weather`），既有的版面、設定檔、KV 資料
//!   不需遷移；舊版 DeskKit 讀到新版版面時只會忽略多出的實例，不會重設版面。
//! - 其餘實例為 `<套件 ID>#<n>`（`n` 為 2..=[`MAX_INSTANCES_PER_WIDGET`]，不允許前導零）。
//!   `#` 不是合法套件 ID 字元（見 [`crate::widget_id`]），因此實例鍵與任何套件 ID 都不會撞名；
//!   在 Windows 檔名中 `#` 是合法字元，實例鍵可直接作為設定檔與 KV 資料夾名稱
//!   （[`InstanceKey::storage_name`]）。
//! - 信任紀錄、元件快取、安全模式允許清單、已移除的內建套件清單等**一律以套件 ID 為鍵**，
//!   不得傳入實例鍵；只有設定、KV、桌面位置、色調、字型、連線狀態等使用者資料以實例鍵區分。

#![forbid(unsafe_code)]

use std::fmt;

use crate::widget_id::check_widget_id;

/// 實例序號的上限。使用上等同不限數量（桌面放不下這麼多），只用來限制損毀或惡意版面檔的
/// 序號範圍，並讓「逐一清除所有序號」之類的迴圈有界。
pub const MAX_INSTANCES_PER_WIDGET: u16 = 999;

/// 套件 ID 與實例序號之間的分隔字元。
pub const INSTANCE_SEPARATOR: char = '#';

/// 驗證過的小工具實例鍵。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InstanceKey {
    package: String,
    index: u16,
}

impl InstanceKey {
    /// 套件的第一個實例（鍵即套件 ID）。套件 ID 不合法時回傳 `None`。
    #[must_use]
    pub fn primary(package_id: &str) -> Option<Self> {
        Self::new(package_id, 1)
    }

    /// 指定序號的實例（1 為第一個）。套件 ID 不合法或序號超出範圍時回傳 `None`。
    #[must_use]
    pub fn new(package_id: &str, index: u16) -> Option<Self> {
        if !(1..=MAX_INSTANCES_PER_WIDGET).contains(&index) || check_widget_id(package_id).is_err()
        {
            return None;
        }
        Some(Self {
            package: package_id.to_string(),
            index,
        })
    }

    /// 解析實例鍵（`com.x.y` 或 `com.x.y#2`）；格式不合法時回傳 `None`。
    #[must_use]
    pub fn parse(key: &str) -> Option<Self> {
        match key.split_once(INSTANCE_SEPARATOR) {
            None => Self::primary(key),
            Some((package, suffix)) => {
                // 只接受 2..=上限的十進位數字、不允許前導零與正負號：同一實例只有一種寫法
                if suffix.is_empty()
                    || suffix.starts_with('0')
                    || !suffix.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                let index: u16 = suffix.parse().ok()?;
                if index < 2 {
                    return None;
                }
                Self::new(package, index)
            }
        }
    }

    /// 套件 ID（信任、快取、安全模式等一律使用這個）。
    #[must_use]
    pub fn package(&self) -> &str {
        &self.package
    }

    /// 實例序號（1 為第一個）。
    #[must_use]
    pub const fn index(&self) -> u16 {
        self.index
    }

    /// 是否為第一個實例（鍵即套件 ID）。
    #[must_use]
    pub const fn is_primary(&self) -> bool {
        self.index == 1
    }

    /// 作為設定檔、KV 資料夾名稱的字串（與 [`fmt::Display`] 相同；套件 ID 已驗證、後綴只有數字）。
    #[must_use]
    pub fn storage_name(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for InstanceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.index == 1 {
            f.write_str(&self.package)
        } else {
            write!(f, "{}{INSTANCE_SEPARATOR}{}", self.package, self.index)
        }
    }
}

/// 實例鍵（或套件 ID）所屬的套件 ID；不驗證格式。
#[must_use]
pub fn package_of(key: &str) -> &str {
    key.split_once(INSTANCE_SEPARATOR)
        .map_or(key, |(package, _)| package)
}

/// 下一個可用的實例序號：接在目前（啟用中）最大的序號之後，到上限才回頭補空號；全部用完時回傳
/// `None`。序號 1 永遠保留給第一個實例。被移除的最大序號可能被重用，呼叫端須先清除它的殘留資料。
#[must_use]
pub fn next_free_index(used: impl IntoIterator<Item = u16>) -> Option<u16> {
    let used: Vec<u16> = used.into_iter().collect();
    let max = used.iter().copied().max().unwrap_or(1).max(1);
    if max < MAX_INSTANCES_PER_WIDGET {
        return Some(max + 1);
    }
    (2..=MAX_INSTANCES_PER_WIDGET).find(|n| !used.contains(n))
}

/// 為套件分配一個未使用的實例鍵：沒有任何實例時是無後綴的鍵，之後為 `#2`、`#3`…
/// 模式與尺寸不影響分配，同模式同尺寸也能重複放置。
///
/// `existing_keys` 應包含停用中但仍保留設定的實例，否則會分到它們的鍵。套件 ID 不合法或序號用完時
/// 回傳 `None`。
#[must_use]
pub fn allocate_instance_key<'a>(
    package_id: &str,
    existing_keys: impl IntoIterator<Item = &'a str>,
) -> Option<InstanceKey> {
    let used: Vec<u16> = existing_keys
        .into_iter()
        .filter_map(InstanceKey::parse)
        .filter(|key| key.package() == package_id)
        .map(|key| key.index())
        .collect();
    let index = if used.contains(&1) {
        next_free_index(used)?
    } else {
        1
    };
    InstanceKey::new(package_id, index)
}

/// 同一小工具已佔用的實例數：第一個實例的位置永遠保留（停用時也保留它的設定），再加上啟用中的
/// 其他實例。管理中心與桌面右鍵選單共用這個規則判斷是否已達 [`MAX_INSTANCES_PER_WIDGET`]。
#[must_use]
pub fn slots_in_use<'a>(enabled_keys: impl IntoIterator<Item = &'a str>, package: &str) -> usize {
    let mut copies: Vec<u16> = enabled_keys
        .into_iter()
        .filter_map(InstanceKey::parse)
        .filter(|k| k.package() == package && !k.is_primary())
        .map(|k| k.index())
        .collect();
    copies.sort_unstable();
    copies.dedup();
    1 + copies.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_instance_key_is_the_bare_package_id() {
        let key = InstanceKey::primary("com.deskkit.weather");
        assert_eq!(
            key.as_ref().map(ToString::to_string).as_deref(),
            Some("com.deskkit.weather")
        );
        assert!(key.is_some_and(|k| k.is_primary()));
        assert_eq!(InstanceKey::primary("Bad ID"), None);
    }

    #[test]
    fn parses_only_canonical_instance_suffixes() {
        let key = InstanceKey::parse("com.deskkit.weather#2");
        assert_eq!(key.as_ref().map(InstanceKey::index), Some(2));
        assert_eq!(
            key.as_ref().map(InstanceKey::package),
            Some("com.deskkit.weather")
        );
        assert_eq!(
            key.map(|k| k.storage_name()).as_deref(),
            Some("com.deskkit.weather#2")
        );
        for bad in [
            "com.deskkit.weather#",
            "com.deskkit.weather#1",
            "com.deskkit.weather#02",
            "com.deskkit.weather#+3",
            "com.deskkit.weather#1000",
            "com.deskkit.weather#65537",
            "com.deskkit.weather#2#3",
            "com.deskkit.weather#x",
            "#2",
            "../evil#2",
        ] {
            assert_eq!(InstanceKey::parse(bad), None, "{bad}");
        }
        assert_eq!(
            InstanceKey::parse("com.deskkit.clock").map(|k| k.index()),
            Some(1)
        );
    }

    #[test]
    fn package_of_strips_the_instance_suffix() {
        assert_eq!(package_of("com.deskkit.weather#3"), "com.deskkit.weather");
        assert_eq!(package_of("com.deskkit.weather"), "com.deskkit.weather");
    }

    #[test]
    fn next_free_index_appends_then_fills_gaps_at_the_limit() {
        assert_eq!(next_free_index([]), Some(2));
        assert_eq!(next_free_index([1]), Some(2));
        // 不立刻重用剛空出來的 2
        assert_eq!(next_free_index([1, 4]), Some(5));
        // 到上限才補空號
        assert_eq!(next_free_index([1, 3, MAX_INSTANCES_PER_WIDGET]), Some(2));
        assert_eq!(next_free_index(1..=MAX_INSTANCES_PER_WIDGET), None);
    }

    #[test]
    fn allocates_many_instances_of_the_same_package() {
        let mut keys: Vec<String> = Vec::new();
        for n in 1..=100u16 {
            let key = allocate_instance_key("com.deskkit.time", keys.iter().map(String::as_str))
                .expect("free key");
            assert_eq!(key.index(), n);
            assert_eq!(InstanceKey::parse(&key.to_string()), Some(key.clone()));
            keys.push(key.to_string());
        }
        assert_eq!(keys[0], "com.deskkit.time");
        assert_eq!(keys[11], "com.deskkit.time#12");
        // 其他套件的實例不影響分配；主鍵空著時優先使用
        let others = ["com.deskkit.time#2", "com.deskkit.power"];
        assert_eq!(
            allocate_instance_key("com.deskkit.time", others).map(|k| k.to_string()),
            Some("com.deskkit.time".to_string())
        );
        assert_eq!(allocate_instance_key("Bad ID", []), None);
    }

    #[test]
    fn slots_count_the_reserved_first_instance_and_enabled_copies() {
        let keys = [
            "com.example.a#2",
            "com.example.a#2",
            "com.example.a#5",
            "com.example.z#3",
            "com.example.a",
        ];
        assert_eq!(slots_in_use(keys, "com.example.a"), 3);
        assert_eq!(slots_in_use([], "com.example.a"), 1);
    }
}
