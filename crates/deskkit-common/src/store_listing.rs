//! 社群倉庫的上架資料：樣式清單、預覽圖檔名、預覽用的設定與名稱比對。
//!
//! 規格見 `docs/WIDGET_STORE_DESIGN.md` 3.2、3.9 與 4.2。`wgt check`、`wgt preview`、
//! `deskkit-app --render-store-previews` 共用這裡的函式，倉庫索引裡的樣式與檔名因此只有一種算法。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use crate::family::registry::MODE_CONFIG_KEY;
use crate::widget_look::{self, WidgetLook};
use crate::{ConfigFieldType, ManifestError, ThemeMode, WidgetManifest, WidgetSize, notify_policy};

/// `[preview.all]`：套用到全部樣式的設定。
pub const PREVIEW_ALL: &str = "all";
/// 沒有模式也沒有樣式可選的小工具在索引裡的樣式值。
pub const DEFAULT_STYLE_VALUE: &str = "default";
/// 單一 `.dkwidget`、`widget.wasm` 與 `previews.zip` 各自的大小上限。
pub const MAX_STORE_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// 樣式數上限。
pub const MAX_STORE_STYLES: usize = 16;
/// 樣式值的長度上限（位元組）。
pub const MAX_STYLE_VALUE_BYTES: usize = 64;
/// 樣式名稱的長度上限（字元）。
pub const MAX_STYLE_LABEL_CHARS: usize = 32;
/// 預覽圖的主題，也是檔名的結尾。
pub const PREVIEW_THEMES: [(&str, ThemeMode); 2] =
    [("dark", ThemeMode::Dark), ("light", ThemeMode::Light)];

/// 上架資料裡的一種樣式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedStyle {
    /// 索引的 `value`，也是預覽圖檔名的開頭
    pub value: String,
    /// 顯示名稱
    pub label: String,
    /// 看得出不同的尺寸，依 [`WidgetSize::ALL`] 的順序
    pub sizes: Vec<WidgetSize>,
    /// 對應的模式與樣式設定
    pub look: WidgetLook,
}

/// 尺寸在資訊清單、索引與檔名中的寫法。
#[must_use]
pub const fn size_key(size: WidgetSize) -> &'static str {
    match size {
        WidgetSize::Narrow1x2 => "narrow_1x2",
        WidgetSize::Short2x1 => "short_2x1",
        WidgetSize::Small2x2 => "small_2x2",
        WidgetSize::Medium4x2 => "medium_4x2",
        WidgetSize::Tall2x4 => "tall_2x4",
        WidgetSize::Large4x4 => "large_4x4",
        WidgetSize::XLarge6x4 => "xlarge_6x4",
    }
}

/// 預覽圖的檔名（`<樣式>_<尺寸>_<dark|light>.png`）。
#[must_use]
pub fn preview_file_name(style: &str, size: WidgetSize, theme: &str) -> String {
    format!("{style}_{}_{theme}.png", size_key(size))
}

/// 列出小工具的每一種樣式（模式 × 款式，不含 `legacy` 選項）。
#[must_use]
pub fn listed_styles(manifest: &WidgetManifest) -> Vec<ListedStyle> {
    let sizes = |keep: &dyn Fn(WidgetSize) -> bool| -> Vec<WidgetSize> {
        WidgetSize::ALL
            .into_iter()
            .filter(|size| manifest.widget.sizes.contains(size) && keep(*size))
            .collect()
    };
    let mode_field = manifest
        .config
        .iter()
        .find(|f| f.key == MODE_CONFIG_KEY && f.field_type == ConfigFieldType::Choice);
    let modes: Vec<Option<(&str, &str)>> = mode_field.map_or_else(
        || vec![None],
        |field| {
            field
                .options
                .iter()
                .filter(|option| !option.legacy)
                .map(|option| Some((option.value.as_str(), option.label.as_str())))
                .collect()
        },
    );
    let mut out = Vec::new();
    for mode in modes {
        let mode_value = mode.map(|(value, _)| value);
        let styles = widget_look::styles(manifest, mode_value, None);
        if styles.is_empty() {
            let (value, label) = mode.unwrap_or((DEFAULT_STYLE_VALUE, "預設"));
            out.push(ListedStyle {
                value: value.to_string(),
                label: label.to_string(),
                sizes: sizes(&|_| true),
                look: WidgetLook::of_mode(mode_value),
            });
            continue;
        }
        for (pick, label) in styles {
            let shown = sizes(&|size| {
                widget_look::styles(manifest, mode_value, Some(size))
                    .iter()
                    .any(|(other, _)| *other == pick)
            });
            let (value, label) = match mode {
                Some((mode, mode_label)) => (
                    format!("{mode}-{}", pick.value),
                    format!("{mode_label}・{label}"),
                ),
                None => (pick.value.clone(), label),
            };
            out.push(ListedStyle {
                value,
                label,
                sizes: shown,
                look: WidgetLook {
                    mode: mode_value.map(str::to_string),
                    style: Some(pick),
                },
            });
        }
    }
    out
}

/// 值相同（不分大小寫）的兩種樣式：它們的預覽圖會是同一個檔名。
#[must_use]
pub fn clashing_styles(styles: &[ListedStyle]) -> Option<(&ListedStyle, &ListedStyle)> {
    styles.iter().enumerate().find_map(|(i, a)| {
        styles
            .iter()
            .skip(i + 1)
            .find(|b| a.value.eq_ignore_ascii_case(&b.value))
            .map(|b| (a, b))
    })
}

/// 預覽 `style` 時的完整設定：預設值 → `[preview.all]` → `[preview.<樣式>]` → 樣式。
#[must_use]
pub fn preview_config(manifest: &WidgetManifest, style: &ListedStyle) -> BTreeMap<String, String> {
    let mut values = manifest.default_config_map();
    for section in [PREVIEW_ALL, style.value.as_str()] {
        if let Some(extra) = manifest.preview.get(section) {
            values.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
    }
    // 樣式最後寫入：預覽設定不能把這張圖換成另一種樣式
    style.look.apply_to(&mut values);
    values
}

/// 檢查 `[preview]`：樣式要存在，設定鍵要有宣告，值要符合型別。
pub(crate) fn check_preview(manifest: &WidgetManifest) -> Result<(), ManifestError> {
    if manifest.preview.is_empty() {
        return Ok(());
    }
    let known: BTreeSet<String> = listed_styles(manifest)
        .into_iter()
        .map(|s| s.value)
        .collect();
    for (section, values) in &manifest.preview {
        if section != PREVIEW_ALL && !known.contains(section) {
            return Err(ManifestError::Validation(format!(
                "[preview.{section}] is not a style of this widget; use 'all' or one of: {}",
                known.iter().cloned().collect::<Vec<_>>().join(", ")
            )));
        }
        for (key, value) in values {
            let Some(field) = manifest.config.iter().find(|f| f.key == *key) else {
                return Err(ManifestError::Validation(format!(
                    "[preview.{section}] sets '{key}', which is not a declared config key"
                )));
            };
            let fits = match field.field_type {
                ConfigFieldType::Bool => value == "true" || value == "false",
                ConfigFieldType::Choice => field.options.iter().any(|o| o.value == *value),
                ConfigFieldType::Number => value.parse::<i64>().is_ok_and(|n| {
                    field.min.is_none_or(|min| n >= min) && field.max.is_none_or(|max| n <= max)
                }),
                ConfigFieldType::Text => !value.contains(['\r', '\n']),
            };
            if !fits {
                return Err(ManifestError::Validation(format!(
                    "[preview.{section}] '{key}' has a value the setting does not accept: '{value}'"
                )));
            }
        }
    }
    Ok(())
}

/// 文字裡是否有看不見的字元（控制字元、零寬、雙向控制、標籤字元）。
#[must_use]
pub fn has_invisible_chars(text: &str) -> bool {
    text.chars().any(notify_policy::is_stripped)
}

/// 比對名稱用的寫法：去掉空白、標點與看不見的字元，不分大小寫與全半形。
#[must_use]
pub fn fold_name(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(c) - 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .filter(|c| {
            !c.is_whitespace()
                && !notify_policy::is_stripped(*c)
                && !c.is_ascii_punctuation()
                && !matches!(
                    c,
                    '・' | '·' | '•' | '‧' | '、' | '。' | '「' | '」' | '–' | '—' | '‐' | '‑'
                )
        })
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    const HEAD: &str = r#"
[widget]
id = "com.example.listing"
name = "N"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["medium_4x2", "small_2x2"]
default_size = "small_2x2"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000
"#;

    const STYLED: &str = r#"
[[config]]
key = "display_style"
label = "S"
type = "choice"
presentation = "tiles"
default = "ring"
options = [
  { value = "ring", label = "圓環" },
  { value = "week", label = "本週", same_at = ["small_2x2"] },
  { value = "old", label = "舊", legacy = true },
]

[[config]]
key = "goal"
label = "G"
type = "number"
default = "8"
min = 1
max = 20
"#;

    fn manifest(extra: &str) -> Result<WidgetManifest, ManifestError> {
        WidgetManifest::from_toml_str(&format!("{HEAD}{extra}"))
    }

    fn values(manifest: &WidgetManifest) -> Vec<String> {
        listed_styles(manifest)
            .into_iter()
            .map(|s| s.value)
            .collect()
    }

    /// 模式 `modes` 各有一個樣式設定（鍵 `<模式>_style`），選項為 `styles`。
    fn with_modes(modes: [&str; 2], styles: [[&str; 2]; 2]) -> WidgetManifest {
        let mut text = format!(
            "\n[[config]]\nkey = \"mode\"\nlabel = \"M\"\ntype = \"choice\"\npresentation = \"tiles\"\ndefault = \"{0}\"\noptions = [{{ value = \"{0}\", label = \"甲\" }}, {{ value = \"{1}\", label = \"乙\" }}]\n",
            modes[0], modes[1]
        );
        for (mode, [x, y]) in modes.iter().zip(styles) {
            write!(
                text,
                "\n[[config]]\nkey = \"{mode}_style\"\nlabel = \"S\"\ntype = \"choice\"\npresentation = \"tiles\"\ndefault = \"{x}\"\noptions = [{{ value = \"{x}\", label = \"X\" }}, {{ value = \"{y}\", label = \"Y\" }}]\nvisible_when = {{ key = \"mode\", equals = \"{mode}\" }}\n"
            )
            .expect("write");
        }
        manifest(&text).expect("manifest")
    }

    #[test]
    fn styles_skip_legacy_and_look_alike_sizes() {
        let m = manifest(STYLED).expect("manifest");
        let styles = listed_styles(&m);
        assert_eq!(values(&m), ["ring", "week"]);
        // 尺寸依固定順序，不看清單怎麼寫
        assert_eq!(
            styles[0].sizes,
            [WidgetSize::Small2x2, WidgetSize::Medium4x2]
        );
        assert_eq!(styles[1].sizes, [WidgetSize::Medium4x2]);
        assert_eq!(
            preview_file_name("week", WidgetSize::Medium4x2, "dark"),
            "week_medium_4x2_dark.png"
        );
    }

    #[test]
    fn a_plain_widget_has_one_default_style_and_modes_prefix_theirs() {
        assert_eq!(values(&manifest("").expect("m")), ["default"]);
        let m = with_modes(["a", "b"], [["x", "y"], ["x", "z"]]);
        assert_eq!(values(&m), ["a-x", "a-y", "b-x", "b-z"]);
        let styles = listed_styles(&m);
        assert_eq!(styles[1].label, "甲・Y");
        let config = preview_config(&m, &styles[1]);
        assert_eq!(config["mode"], "a");
        assert_eq!(config["a_style"], "y");
        assert!(clashing_styles(&styles).is_none());
    }

    #[test]
    fn joined_values_that_collide_are_found() {
        let m = with_modes(["a", "a-b"], [["b-c", "d"], ["C", "e"]]);
        let styles = listed_styles(&m);
        let (one, two) = clashing_styles(&styles).expect("clash");
        assert_eq!((one.label.as_str(), two.label.as_str()), ("甲・X", "乙・X"));
    }

    #[test]
    fn preview_values_layer_and_never_change_the_style() {
        let m = manifest(&format!(
            "{STYLED}\n[preview.all]\ngoal = \"10\"\ndisplay_style = \"week\"\n\n[preview.ring]\ngoal = \"12\"\n"
        ))
        .expect("m");
        let styles = listed_styles(&m);
        assert_eq!(preview_config(&m, &styles[0])["goal"], "12");
        assert_eq!(preview_config(&m, &styles[0])["display_style"], "ring");
        assert_eq!(preview_config(&m, &styles[1])["goal"], "10");
    }

    #[test]
    fn preview_rejects_unknown_styles_keys_and_values() {
        for (section, expected) in [
            ("[preview.nope]\ngoal = \"3\"", "not a style"),
            ("[preview.old]\ngoal = \"3\"", "not a style"),
            ("[preview.all]\nother = \"3\"", "not a declared config key"),
            ("[preview.all]\ngoal = \"99\"", "does not accept"),
            ("[preview.all]\ndisplay_style = \"nope\"", "does not accept"),
        ] {
            let err = manifest(&format!("{STYLED}\n{section}\n")).expect_err(section);
            assert!(err.to_string().contains(expected), "{section}: {err}");
        }
    }

    #[test]
    fn names_fold_case_width_spaces_and_punctuation() {
        assert_eq!(fold_name("Ｗａｔｅｒ　Log"), "waterlog");
        assert_eq!(fold_name("water-log"), fold_name("WATER\u{200B}LOG"));
        assert_eq!(fold_name("喝水・紀錄"), "喝水紀錄");
        assert_ne!(fold_name("喝水紀錄"), fold_name("喝水記錄"));
        assert!(has_invisible_chars("a\u{200B}b"));
        assert!(!has_invisible_chars("喝水 紀錄"));
    }
}
