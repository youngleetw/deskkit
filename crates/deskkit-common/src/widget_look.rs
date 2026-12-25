//! 小工具的「樣子」：一種顯示內容（`mode`）的一種款式。小工具庫一張卡片就是一種樣子。
//!
//! 款式直接由 manifest 列出（[`style_field`]），新的小工具與新的款式不必另外登記就會出現在小工具庫：
//! - 款式欄位是 `presentation = "tiles"`、鍵名以 `style` 或 `layout` 結尾的 `choice`，而且在該模式下看得見；
//! - 名稱就是選項的 `label`；`legacy` 選項不列；
//! - 選項的 `same_at` 列出「看起來和排在前面的款式相同」的尺寸，那些尺寸只列前面的一個。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crate::family::registry::MODE_CONFIG_KEY;
use crate::widget_config::is_config_field_visible;
use crate::{
    ConfigChoiceOption, ConfigFieldType, ConfigPresentation, WidgetConfigField, WidgetManifest,
    WidgetSize,
};

/// 一種款式：設定鍵與選項值。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StylePick {
    /// 款式的設定鍵（例如 `clock_display_style`）
    pub key: String,
    /// 選項值
    pub value: String,
}

/// 一種樣子：模式與款式。兩者都是 `None` 時為小工具目前的設定。
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WidgetLook {
    /// `mode` 設定值（沒有模式的套件為 `None`）
    pub mode: Option<String>,
    /// 款式（沒有款式可選時為 `None`）
    pub style: Option<StylePick>,
}

impl WidgetLook {
    /// 只指定模式，款式維持目前的設定。
    #[must_use]
    pub fn of_mode(mode: Option<&str>) -> Self {
        Self {
            mode: mode.map(str::to_string),
            style: None,
        }
    }

    /// 把這種樣子寫進設定值；其他設定不變。
    pub fn apply_to(&self, values: &mut BTreeMap<String, String>) {
        if let Some(mode) = &self.mode {
            values.insert(MODE_CONFIG_KEY.to_string(), mode.clone());
        }
        if let Some(style) = &self.style {
            values.insert(style.key.clone(), style.value.clone());
        }
    }

    /// 識別文字：`時鐘的模式/款式`，沒有的部分以 `-` 表示（無障礙識別碼與記錄用）。
    #[must_use]
    pub fn key(&self) -> String {
        let mode = self.mode.as_deref().unwrap_or("-");
        match &self.style {
            Some(style) => format!("{mode}/{}", style.value),
            None => mode.to_string(),
        }
    }
}

/// 新卡片可以選的選項。
fn offered(field: &WidgetConfigField) -> impl Iterator<Item = &ConfigChoiceOption> {
    field.options.iter().filter(|option| !option.legacy)
}

/// `mode` 的款式欄位；沒有兩種以上可選時為 `None`。
#[must_use]
pub fn style_field<'a>(
    manifest: &'a WidgetManifest,
    mode: Option<&str>,
) -> Option<&'a WidgetConfigField> {
    let mut values = manifest.default_config_map();
    WidgetLook::of_mode(mode).apply_to(&mut values);
    manifest.config.iter().find(|field| {
        field.field_type == ConfigFieldType::Choice
            && field.key != MODE_CONFIG_KEY
            && (field.key.ends_with("style") || field.key.ends_with("layout"))
            && field.effective_presentation() == ConfigPresentation::Tiles
            && offered(field).nth(1).is_some()
            && is_config_field_visible(&manifest.config, &values, field)
    })
}

/// `mode` 在 `size` 看得出不同的款式 `(款式, 名稱)`，依 manifest 順序；`size` 為 `None` 時列出全部。
/// 沒有款式可選時為空。
#[must_use]
pub fn styles(
    manifest: &WidgetManifest,
    mode: Option<&str>,
    size: Option<WidgetSize>,
) -> Vec<(StylePick, String)> {
    style_field(manifest, mode)
        .map(|field| {
            offered(field)
                .filter(|option| size.is_none_or(|size| !option.same_at.contains(&size)))
                .map(|option| {
                    let pick = StylePick {
                        key: field.key.clone(),
                        value: option.value.clone(),
                    };
                    (pick, option.label.clone())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 設定值目前是哪一種款式；不認得或舊設定保留的值視為預設款式。
#[must_use]
pub fn current_style(
    manifest: &WidgetManifest,
    mode: Option<&str>,
    values: &BTreeMap<String, String>,
) -> Option<StylePick> {
    let field = style_field(manifest, mode)?;
    let known = |value: &&str| offered(field).any(|option| option.value == **value);
    let value = [
        values.get(&field.key).map(String::as_str),
        Some(field.default.as_str()),
    ]
    .into_iter()
    .flatten()
    .find(known)
    .or_else(|| offered(field).next().map(|option| option.value.as_str()))?;
    Some(StylePick {
        key: field.key.clone(),
        value: value.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> WidgetManifest {
        WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.example.looks"
name = "N"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000

[[config]]
key = "mode"
label = "M"
type = "choice"
presentation = "tiles"
default = "clock"
options = [{ value = "clock", label = "時鐘", description = "現在時間" }, { value = "plain", label = "單純" }]

[[config]]
key = "transition"
label = "T"
type = "choice"
presentation = "tiles"
default = "a"
options = [{ value = "a", label = "A" }, { value = "b", label = "B" }]

[[config]]
key = "clock_display_style"
label = "S"
type = "choice"
presentation = "tiles"
default = "dial"
visible_when = { key = "mode", equals = "clock" }
options = [
  { value = "dial", label = "指針" },
  { value = "digits", label = "數字", same_at = ["small_2x2"] },
  { value = "old", label = "舊", legacy = true },
]
"#,
        )
        .expect("manifest")
    }

    #[test]
    fn styles_come_from_the_visible_style_field_without_legacy_or_look_alikes() {
        let m = manifest();
        let names = |mode, size| {
            styles(&m, Some(mode), size)
                .into_iter()
                .map(|(_, name)| name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names("clock", None), ["指針", "數字"]);
        assert_eq!(
            names("clock", Some(WidgetSize::Medium4x2)),
            ["指針", "數字"]
        );
        assert_eq!(names("clock", Some(WidgetSize::Small2x2)), ["指針"]);
        assert!(names("plain", None).is_empty(), "換片效果不是款式");
    }

    #[test]
    fn look_alikes_must_name_a_supported_size_and_never_the_first_style() {
        let m = manifest();
        let style = m.config.iter().position(|f| f.key == "clock_display_style");
        let style = style.expect("style");
        let mut unsupported = m.clone();
        unsupported.config[style].options[1].same_at = vec![WidgetSize::XLarge6x4];
        assert!(unsupported.validate().is_err());
        let mut first = m.clone();
        first.config[style].options[0].same_at = vec![WidgetSize::Small2x2];
        assert!(first.validate().is_err());
        let mut everywhere = m.clone();
        everywhere.config[style].options[1].same_at = m.widget.sizes.clone();
        assert!(everywhere.validate().is_err(), "每個尺寸都不列出");
        assert!(m.validate().is_ok());
    }

    #[test]
    fn a_look_changes_only_its_own_settings() {
        let m = manifest();
        let mut values = m.default_config_map();
        let pick = styles(&m, Some("clock"), None).remove(1).0;
        let look = WidgetLook {
            mode: Some("clock".to_string()),
            style: Some(pick.clone()),
        };
        look.apply_to(&mut values);
        assert_eq!(values["clock_display_style"], "digits");
        assert_eq!(values["transition"], "a");
        assert_eq!(look.key(), "clock/digits");
        assert_eq!(current_style(&m, Some("clock"), &values), Some(pick));
        // 舊設定保留的值：視為預設款式
        values.insert("clock_display_style".to_string(), "old".to_string());
        let shown = current_style(&m, Some("clock"), &values).expect("style");
        assert_eq!(shown.value, "dial");
        assert_eq!(current_style(&m, Some("plain"), &values), None);
    }
}
