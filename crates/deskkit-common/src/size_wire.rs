//! 卡片尺寸在存檔中的寫法（`layout.json`、情境與版面檔）。
//!
//! 0.7 與更早的版本只認得 `2x2`、`4x2`、`4x4`、`6x4`，讀到其他名稱時整份檔案都讀不進來。
//! 所以後來才有的尺寸寫成兩個欄位：原本的欄位放舊版看得懂的尺寸，另一個欄位（舊版會略過）放
//! 實際的尺寸。讀取時以實際的尺寸優先，看不懂的名稱（更新的版本寫出的）退回原本的欄位。
//!
//! 用法：`#[serde(flatten, with = "deskkit_common::size_wire::one")]`（單一尺寸，欄位 `size`）與
//! `...::size_wire::by_key`（依實例鍵的表，欄位 `widget_sizes`）。

#![forbid(unsafe_code)]

use serde::{Deserialize, Deserializer};

use crate::WidgetSize;

/// 讀不懂的名稱為 `None`，不讓整份檔案失敗。
#[derive(Debug, Clone, Copy)]
struct Known(Option<WidgetSize>);

impl<'de> Deserialize<'de> for Known {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        crate::lenient(from).map(Self)
    }
}

/// 舊版讀不懂時才需要另外寫出實際的尺寸。
fn exact(size: WidgetSize) -> Option<WidgetSize> {
    (size.known_to_old_versions() != size).then_some(size)
}

/// 單一尺寸：`size`，以及需要時的 `size_exact`。
pub mod one {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{Known, WidgetSize, exact};

    #[derive(Serialize)]
    struct Write {
        size: WidgetSize,
        #[serde(skip_serializing_if = "Option::is_none")]
        size_exact: Option<WidgetSize>,
    }

    #[derive(Deserialize)]
    struct Read {
        size: Known,
        #[serde(default)]
        size_exact: Option<Known>,
    }

    /// 寫出尺寸。
    ///
    /// # Errors
    /// 序列化失敗時回傳錯誤。
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub fn serialize<S: Serializer>(size: &WidgetSize, to: S) -> Result<S::Ok, S::Error> {
        Write {
            size: size.known_to_old_versions(),
            size_exact: exact(*size),
        }
        .serialize(to)
    }

    /// 讀取尺寸；兩個欄位都看不懂時為小型 2×2。
    ///
    /// # Errors
    /// 沒有 `size` 欄位時回傳錯誤。
    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<WidgetSize, D::Error> {
        let read = Read::deserialize(from)?;
        Ok(read
            .size_exact
            .and_then(|known| known.0)
            .or(read.size.0)
            .unwrap_or(WidgetSize::Small2x2))
    }
}

/// 依實例鍵的尺寸表：`widget_sizes`，以及需要時的 `widget_sizes_exact`。
pub mod by_key {
    use std::collections::{BTreeMap, HashMap};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{Known, WidgetSize, exact};

    /// 以排序過的表寫出：同樣的內容每次都是同樣的位元組。
    #[derive(Serialize)]
    struct Write<'a> {
        widget_sizes: BTreeMap<&'a str, WidgetSize>,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        widget_sizes_exact: BTreeMap<&'a str, WidgetSize>,
    }

    #[derive(Deserialize)]
    struct Read {
        #[serde(default)]
        widget_sizes: HashMap<String, Known>,
        #[serde(default)]
        widget_sizes_exact: HashMap<String, Known>,
    }

    /// 寫出尺寸表。
    ///
    /// # Errors
    /// 序列化失敗時回傳錯誤。
    #[allow(clippy::implicit_hasher)]
    pub fn serialize<S: Serializer>(
        sizes: &HashMap<String, WidgetSize>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        Write {
            widget_sizes: sizes
                .iter()
                .map(|(key, size)| (key.as_str(), size.known_to_old_versions()))
                .collect(),
            widget_sizes_exact: sizes
                .iter()
                .filter_map(|(key, size)| Some((key.as_str(), exact(*size)?)))
                .collect(),
        }
        .serialize(to)
    }

    /// 讀取尺寸表；看不懂的項目略過（使用套件的預設尺寸）。
    ///
    /// # Errors
    /// 欄位不是表格時回傳錯誤。
    pub fn deserialize<'de, D: Deserializer<'de>>(
        from: D,
    ) -> Result<HashMap<String, WidgetSize>, D::Error> {
        let read = Read::deserialize(from)?;
        Ok(read
            .widget_sizes
            .into_iter()
            .chain(read.widget_sizes_exact)
            .filter_map(|(key, size)| Some((key, size.0?)))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde::{Deserialize, Serialize};

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Saved {
        name: String,
        #[serde(flatten, with = "one")]
        size: WidgetSize,
        #[serde(flatten, with = "by_key")]
        sizes: HashMap<String, WidgetSize>,
    }

    fn saved(size: WidgetSize) -> Saved {
        Saved {
            name: "a".into(),
            size,
            sizes: WidgetSize::ALL
                .into_iter()
                .map(|s| (s.short_label().to_string(), s))
                .collect(),
        }
    }

    #[test]
    fn every_size_survives_and_old_versions_only_see_names_they_know() {
        let old = ["small_2x2", "medium_4x2", "large_4x4", "xlarge_6x4"];
        for size in WidgetSize::ALL {
            let value = serde_json::to_value(saved(size)).expect("json");
            assert!(old.contains(&value["size"].as_str().expect("size")));
            for shown in value["widget_sizes"].as_object().expect("map").values() {
                assert!(old.contains(&shown.as_str().expect("size")), "{shown}");
            }
            assert_eq!(
                serde_json::from_value::<Saved>(value).expect("read"),
                saved(size)
            );
        }
        // 舊有的尺寸維持原本的格式，沒有多餘的欄位
        let value = serde_json::to_value(saved(WidgetSize::Large4x4)).expect("json");
        assert!(value.get("size_exact").is_none());
    }

    #[test]
    fn unknown_names_from_a_newer_version_do_not_fail_the_file() {
        let read: Saved = serde_json::from_str(
            r#"{"name":"a","size":"medium_4x2","size_exact":"huge_8x8",
                "widget_sizes":{"x":"2x2","y":"huge_8x8","z":"4x2"},
                "widget_sizes_exact":{"x":"huge_8x8","z":"2x4"}}"#,
        )
        .expect("read");
        assert_eq!(read.size, WidgetSize::Medium4x2);
        assert_eq!(
            read.sizes,
            HashMap::from([
                ("x".to_string(), WidgetSize::Small2x2),
                ("z".to_string(), WidgetSize::Tall2x4),
            ])
        );
        let unknown: Saved =
            serde_json::from_str(r#"{"name":"a","size":"huge_8x8"}"#).expect("read");
        assert_eq!(unknown.size, WidgetSize::Small2x2);
        assert!(serde_json::from_str::<Saved>(r#"{"name":"a"}"#).is_err());
    }
}
