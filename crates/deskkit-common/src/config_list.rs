//! 清單設定（`[[config]] presentation = "list"`）的共用規則：項目怎麼存、怎麼檢查。
//!
//! 清單只是既有文字設定的另一種顯示方式，存檔格式不變：
//! - 一個設定鍵存整份清單，項目以逗號分隔（股市的 `symbols`）。
//! - 宣告 `slots` 時每個項目一個設定鍵（啟動器的 `item_1`、`item_2`…），空字串為沒有項目。
//!
//! 因此舊版寫下的設定直接可用，舊值也不必轉換；小工具照舊讀自己的設定鍵。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    ConfigFieldType, ConfigTier, ManifestError, WidgetConfigField, cities, launcher, ui_copy,
};

/// 一份清單最多可宣告的項目數。
pub const MAX_LIST_ITEMS: usize = 32;
/// 沒有宣告 `max_items` 時的上限。
pub const DEFAULT_LIST_ITEMS: usize = 12;
/// 標籤項目的長度上限（字元）。
pub const MAX_TAG_CHARS: usize = 40;
/// 代號項目的長度上限（字元；與宿主查詢報價的規則相同）。
pub const MAX_SYMBOL_CHARS: usize = 16;
/// 清單為空時的文字長度上限（字元）。
const MAX_EMPTY_CHARS: usize = 24;

/// 清單項目的種類，決定輸入欄與檢查規則。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListItemKind {
    /// 一段文字（不含逗號）
    #[default]
    Tag,
    /// 代號：英數字與 `^ . - =`，存成大寫
    Symbol,
    /// 可開啟的項目：名稱與目標（網址、App、資料夾或檔案），存成 `名稱 | 目標`
    Link,
    /// 世界時鐘的城市：存識別碼，從 [`crate::cities`] 的城市表選擇，不能自由輸入
    City,
}

impl ListItemKind {
    #[allow(clippy::trivially_copy_pass_by_ref)] // serde `skip_serializing_if` 需要參照
    fn is_tag(&self) -> bool {
        *self == Self::Tag
    }
}

/// 清單設定的細節（`[[config]] list = { … }`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigListSpec {
    /// 項目種類；省略時為 `tag`
    #[serde(default, skip_serializing_if = "ListItemKind::is_tag")]
    pub item: ListItemKind,
    /// 最多幾個項目；省略時為 [`DEFAULT_LIST_ITEMS`]
    #[serde(default = "default_max_items")]
    pub max_items: usize,
    /// 每個項目各自存放的設定鍵前綴（`"item_"` → `item_1`、`item_2`…）；
    /// 省略時整份清單存在這個欄位自己的鍵，以逗號分隔
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub slots: String,
    /// 沒有項目時顯示的文字；省略時為「還沒有項目」
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub empty: String,
}

const fn default_max_items() -> usize {
    DEFAULT_LIST_ITEMS
}

impl Default for ConfigListSpec {
    fn default() -> Self {
        Self {
            item: ListItemKind::default(),
            max_items: DEFAULT_LIST_ITEMS,
            slots: String::new(),
            empty: String::new(),
        }
    }
}

impl ConfigListSpec {
    /// 沒有項目時顯示的文字。
    #[must_use]
    pub fn empty_text(&self) -> &str {
        match self.empty.trim() {
            "" => ui_copy::LIST_EMPTY,
            text => text,
        }
    }

    /// 第 `index` 個項目（從 0 起算）的設定鍵；`own` 為欄位自己的鍵。
    fn slot_key(&self, own: &str, index: usize) -> String {
        if self.slots.is_empty() {
            own.to_string()
        } else {
            format!("{}{}", self.slots, index + 1)
        }
    }
}

/// 代號的顯示名稱：指數代號（`^TWII`）看不出是什麼，改用與卡片相同的中文名稱；其他代號照原樣顯示。
/// 只影響顯示，存檔的值不變。
#[must_use]
pub fn index_name(symbol: &str) -> Option<&'static str> {
    Some(match symbol {
        "^TWII" => "加權指數",
        "^TWOII" => "櫃買指數",
        "^GSPC" => "S&P 500",
        "^IXIC" => "那斯達克",
        "^DJI" => "道瓊工業",
        "^SOX" => "費城半導體",
        "^VIX" => "VIX 波動率",
        "^N225" => "日經 225",
        "^HSI" => "恆生指數",
        _ => return None,
    })
}

/// 逐項拆開存在同一個鍵的清單。標籤可以含空白，代號不行。
fn split_joined(kind: ListItemKind, raw: &str) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    let is_separator = |c: char| {
        matches!(c, ',' | ';' | '，' | '、' | '；' | '\n' | '\r')
            || (kind == ListItemKind::Symbol && c.is_whitespace())
    };
    for part in raw.split(is_separator) {
        let item = match kind {
            ListItemKind::Symbol => part.trim().to_ascii_uppercase(),
            ListItemKind::City => part.trim().to_ascii_lowercase(),
            ListItemKind::Tag | ListItemKind::Link => part.trim().to_string(),
        };
        if !item.is_empty() && !items.contains(&item) {
            items.push(item);
        }
    }
    items
}

/// 清單目前的項目，依顯示順序；空的位置略過。格式不正確的舊項目保留，讓使用者看得到、改得掉。
#[must_use]
pub fn read_items(
    field: &WidgetConfigField,
    spec: &ConfigListSpec,
    values: &BTreeMap<String, String>,
) -> Vec<String> {
    if spec.slots.is_empty() {
        let raw = values.get(&field.key).unwrap_or(&field.default);
        return split_joined(spec.item, raw);
    }
    (0..spec.max_items)
        .filter_map(|i| values.get(&spec.slot_key(&field.key, i)))
        .map(|raw| raw.trim())
        .filter(|raw| !raw.is_empty())
        .map(str::to_string)
        .collect()
}

/// 把清單寫回設定：回傳要寫入的 `(鍵, 值)`，用不到的位置寫成空字串。
#[must_use]
pub fn write_items(
    field: &WidgetConfigField,
    spec: &ConfigListSpec,
    items: &[String],
) -> Vec<(String, String)> {
    if spec.slots.is_empty() {
        return vec![(field.key.clone(), items.join(","))];
    }
    (0..spec.max_items)
        .map(|i| {
            let value = items.get(i).cloned().unwrap_or_default();
            (spec.slot_key(&field.key, i), value)
        })
        .collect()
}

/// 檢查輸入並轉成存檔的項目；`others` 為清單中的其他項目。`name` 只用於 [`ListItemKind::Link`]。
///
/// # Errors
/// 輸入不符合項目種類的規則時，回傳給使用者看的一句話。
pub fn check_item(
    kind: ListItemKind,
    others: &[String],
    name: &str,
    text: &str,
) -> Result<String, &'static str> {
    let text = text.trim();
    match kind {
        ListItemKind::Link => {
            let entry = match launcher::parse_entry(text) {
                None => return Err(ui_copy::LAUNCHER_ERR_EMPTY),
                // 目標欄不拆名稱：名稱有自己的欄位
                Some(_) if text.contains(launcher::LABEL_SEPARATOR) => {
                    return Err(ui_copy::LAUNCHER_ERR_INVALID_CHARS);
                }
                Some(Err(e)) => return Err(e.message_zh()),
                Some(Ok(entry)) => entry,
            };
            let name = name.replace(launcher::LABEL_SEPARATOR, " ");
            let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
            Ok(if name.is_empty() {
                entry.target
            } else {
                let name = launcher::truncate_label(&name);
                format!("{name} {} {}", launcher::LABEL_SEPARATOR, entry.target)
            })
        }
        ListItemKind::Symbol => {
            let symbol = text.to_ascii_uppercase();
            if symbol.is_empty() {
                Err(ui_copy::LIST_ERR_SYMBOL_EMPTY)
            } else if !is_symbol(&symbol) {
                Err(ui_copy::LIST_ERR_SYMBOL)
            } else if others.contains(&symbol) {
                Err(ui_copy::LIST_ERR_DUPLICATE)
            } else {
                Ok(symbol)
            }
        }
        ListItemKind::City => {
            if cities::find(text).is_none() {
                Err(ui_copy::LIST_ERR_CITY)
            } else if others.iter().any(|o| o == text) {
                Err(ui_copy::LIST_ERR_DUPLICATE)
            } else {
                Ok(text.to_string())
            }
        }
        ListItemKind::Tag => {
            if text.is_empty() {
                Err(ui_copy::LIST_ERR_TAG_EMPTY)
            } else if text.chars().count() > MAX_TAG_CHARS {
                Err(ui_copy::LIST_ERR_TAG_LONG)
            } else if split_joined(kind, text) != [text] {
                Err(ui_copy::LIST_ERR_TAG_SEPARATOR)
            } else if others.iter().any(|o| o == text) {
                Err(ui_copy::LIST_ERR_DUPLICATE)
            } else {
                Ok(text.to_string())
            }
        }
    }
}

/// 已存的項目是否仍有問題（舊版寫下、格式不正確）；有問題時回傳原因。
#[must_use]
pub fn stored_item_error(kind: ListItemKind, item: &str) -> Option<&'static str> {
    match kind {
        ListItemKind::Link => match launcher::parse_entry(item)? {
            Ok(_) => None,
            Err(e) => Some(e.message_zh()),
        },
        ListItemKind::Symbol => (!is_symbol(item)).then_some(ui_copy::LIST_ERR_SYMBOL),
        ListItemKind::City => cities::find(item)
            .is_none()
            .then_some(ui_copy::LIST_ERR_CITY),
        ListItemKind::Tag => None,
    }
}

fn is_symbol(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_SYMBOL_CHARS
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '^' | '.' | '-' | '='))
}

/// 檢查 `list` 的宣告：只能配合 `presentation = "list"`，使用 `slots` 時每個位置都要有內部欄位。
///
/// # Errors
/// 宣告不完整或互相矛盾時回傳 [`ManifestError::Validation`]。
pub(crate) fn check_declaration(
    field: &WidgetConfigField,
    all: &[WidgetConfigField],
) -> Result<(), ManifestError> {
    let Some(spec) = &field.list else {
        return Ok(());
    };
    let fail = |why: String| {
        Err(ManifestError::Validation(format!(
            "config field '{}' list: {why}",
            field.key
        )))
    };
    if field.presentation != Some(crate::ConfigPresentation::List) {
        return fail("requires presentation = \"list\"".to_string());
    }
    if !(1..=MAX_LIST_ITEMS).contains(&spec.max_items) {
        return fail(format!("max_items must be 1..={MAX_LIST_ITEMS}"));
    }
    crate::check_display_text("config.list.empty", &spec.empty, MAX_EMPTY_CHARS)?;
    if spec.slots.is_empty() {
        return if spec.item == ListItemKind::Link {
            fail("item = \"link\" requires slots".to_string())
        } else {
            Ok(())
        };
    }
    if spec.slot_key(&field.key, 0) != field.key {
        return fail(format!("must be declared on '{}1'", spec.slots));
    }
    for i in 1..spec.max_items {
        let key = spec.slot_key(&field.key, i);
        let declared = all.iter().any(|f| {
            f.key == key && f.field_type == ConfigFieldType::Text && f.tier == ConfigTier::Internal
        });
        if !declared {
            return fail(format!(
                "'{key}' must be a text field with tier = \"internal\""
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{WidgetManifest, launcher::MAX_LAUNCHER_ITEMS};

    fn manifest(config: &str) -> Result<WidgetManifest, ManifestError> {
        WidgetManifest::from_toml_str(&format!(
            "[widget]\nid = \"com.example.x\"\nname = \"N\"\nversion = \"1.0.0\"\n\
             min_host_version = \"0.10.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n\
             [refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n{config}"
        ))
    }

    fn official(dir: &str) -> WidgetManifest {
        let path = format!(
            "{}/../../widgets/{dir}/manifest.toml",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(path).expect("manifest");
        WidgetManifest::from_toml_str(&text).expect("valid manifest")
    }

    fn list_field(m: &WidgetManifest) -> (&WidgetConfigField, &ConfigListSpec) {
        let field = m
            .config
            .iter()
            .find(|f| f.presentation == Some(crate::ConfigPresentation::List))
            .expect("list field");
        (field, field.list.as_ref().expect("list details"))
    }

    #[test]
    fn launcher_items_keep_their_keys_and_close_gaps_on_save() {
        let m = official("widget-launcher");
        let (field, spec) = list_field(&m);
        assert_eq!(
            (spec.item, spec.max_items),
            (ListItemKind::Link, MAX_LAUNCHER_ITEMS)
        );
        for slot in 1..=MAX_LAUNCHER_ITEMS {
            let key = launcher::item_key(slot);
            assert!(
                m.config
                    .iter()
                    .any(|f| f.key == key && f.default.is_empty())
            );
        }
        // 舊設定：有空位、第 9 項以後、格式不正確的項目
        let values: BTreeMap<String, String> = [
            ("item_2", "工作 | https://example.com"),
            ("item_4", " "),
            ("item_9", "C:\\Users"),
            ("item_16", "run.bat"),
            ("item_31", "https://example.org"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let items = read_items(field, spec, &values);
        assert_eq!(
            items,
            [
                "工作 | https://example.com",
                "C:\\Users",
                "run.bat",
                "https://example.org"
            ]
        );
        assert_eq!(stored_item_error(spec.item, &items[0]), None);
        assert!(stored_item_error(spec.item, &items[2]).is_some());
        let written: BTreeMap<String, String> =
            write_items(field, spec, &items).into_iter().collect();
        assert_eq!(written.len(), MAX_LAUNCHER_ITEMS);
        assert_eq!(written["item_1"], items[0]);
        assert_eq!(written["item_3"], items[2]);
        assert_eq!(written["item_9"], "");
        assert_eq!(read_items(field, spec, &written), items);
    }

    #[test]
    fn stock_symbols_stay_comma_separated() {
        let m = official("widget-stocks");
        let (field, spec) = list_field(&m);
        assert_eq!((spec.item, spec.max_items), (ListItemKind::Symbol, 12));
        // 沒有存檔時為預設值
        let items = read_items(field, spec, &BTreeMap::new());
        assert_eq!(items, ["2330", "0050", "AAPL", "NVDA", "^TWII"]);
        assert_eq!(
            write_items(field, spec, &items),
            [("symbols".to_string(), field.default.clone())]
        );
        // 手寫的舊值：全形分隔、小寫、重複
        let old = BTreeMap::from([("symbols".to_string(), "aapl， 2330 AAPL;tsla".to_string())]);
        assert_eq!(read_items(field, spec, &old), ["AAPL", "2330", "TSLA"]);
        // 刻意清空就是空的，不會變回預設值
        let cleared = BTreeMap::from([("symbols".to_string(), String::new())]);
        assert_eq!(read_items(field, spec, &cleared).len(), 0);
    }

    #[test]
    fn world_clock_cities_are_stored_by_id_in_the_chosen_order() {
        let m = official("widget-time");
        let (field, spec) = list_field(&m);
        assert_eq!(spec.item, ListItemKind::City);
        // 預設清單全部找得到，而且還留有新增的位置
        let items = read_items(field, spec, &BTreeMap::new());
        assert!(items.len() < spec.max_items);
        for item in &items {
            assert_eq!(stored_item_error(spec.item, item), None, "{item}");
        }
        let old = BTreeMap::from([(field.key.clone(), "seoul, Paris,atlantis,seoul".to_string())]);
        let items = read_items(field, spec, &old);
        assert_eq!(items, ["seoul", "paris", "atlantis"]);
        assert!(stored_item_error(spec.item, &items[2]).is_some());
        assert_eq!(check_item(spec.item, &items, "", "oslo"), Ok("oslo".into()));
        assert!(check_item(spec.item, &items, "", "paris").is_err());
        assert!(check_item(spec.item, &items, "", "台北").is_err());
    }

    #[test]
    fn input_is_checked_before_it_is_stored() {
        use ListItemKind::{Link, Symbol, Tag};
        let none: &[String] = &[];
        assert_eq!(check_item(Symbol, none, "", " brk-b "), Ok("BRK-B".into()));
        for bad in ["", "2330,0050", "A B", "台積電", "ABCDEFGHIJKLMNOPQ"] {
            assert!(check_item(Symbol, none, "", bad).is_err(), "{bad}");
        }
        assert_eq!(
            check_item(Symbol, &["AAPL".into()], "", "aapl"),
            Err(ui_copy::LIST_ERR_DUPLICATE)
        );
        assert_eq!(
            check_item(Tag, none, "", " 台北 101 "),
            Ok("台北 101".into())
        );
        for bad in ["", "a,b", "a、b", &"長".repeat(MAX_TAG_CHARS + 1)] {
            assert!(check_item(Tag, none, "", bad).is_err(), "{bad}");
        }
        assert_eq!(
            check_item(Link, none, " 公司 | 內網 ", "\"C:\\Users\""),
            Ok("公司 內網 | C:\\Users".into())
        );
        assert_eq!(
            check_item(Link, none, "", "www.example.com"),
            Ok("https://www.example.com".into())
        );
        for bad in ["", "run.bat", "名稱 | https://a.com", "\\\\server\\share"] {
            assert!(check_item(Link, none, "x", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn declarations_are_validated_and_older_manifests_are_unchanged() {
        let ok = manifest(
            "[[config]]\nkey = \"tags\"\nlabel = \"標籤\"\ntype = \"text\"\npresentation = \"list\"\n",
        )
        .expect("list without details");
        assert_eq!(ok.config[0].list, None);
        assert!(
            !toml::to_string(&ok)
                .expect("toml")
                .contains("[config.list]")
        );
        for (config, needle) in [
            (
                "[[config]]\nkey = \"a\"\nlabel = \"A\"\ntype = \"bool\"\npresentation = \"list\"\n",
                "List",
            ),
            (
                "[[config]]\nkey = \"a\"\nlabel = \"A\"\ntype = \"text\"\nlist = { item = \"tag\" }\n",
                "requires presentation",
            ),
            (
                "[[config]]\nkey = \"a\"\nlabel = \"A\"\ntype = \"text\"\npresentation = \"list\"\nlist = { max_items = 99 }\n",
                "max_items",
            ),
            (
                "[[config]]\nkey = \"a\"\nlabel = \"A\"\ntype = \"text\"\npresentation = \"list\"\nlist = { item = \"link\" }\n",
                "requires slots",
            ),
            (
                "[[config]]\nkey = \"a\"\nlabel = \"A\"\ntype = \"text\"\npresentation = \"list\"\nlist = { slots = \"n_\", max_items = 2 }\n",
                "n_1",
            ),
            (
                "[[config]]\nkey = \"n_1\"\nlabel = \"A\"\ntype = \"text\"\npresentation = \"list\"\nlist = { slots = \"n_\", max_items = 2 }\n",
                "n_2",
            ),
        ] {
            let err = manifest(config).expect_err(needle).to_string();
            assert!(err.contains(needle), "{err}");
        }
    }
}
