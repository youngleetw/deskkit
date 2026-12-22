//! 版面稽核與離屏預覽要走過的「模式 × 樣式」組合。
//!
//! 整合套件以 `mode` 切換內容，各模式的樣式鍵為 `<模式>_display_style`；只檢查預設模式會漏掉其餘版面。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use deskkit_common::family::registry::MODE_CONFIG_KEY;
use deskkit_common::{ConfigFieldType, WidgetManifest, is_config_field_visible};

/// 一組要檢查的設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyleCase {
    /// 顯示名稱（`預設`、`mode=cpu`、`mode=cpu,cpu_display_style=ring`）
    pub name: String,
    /// 完整設定值
    pub config: BTreeMap<String, String>,
    /// 是否為某個模式的預設樣式（另外稽核替代字型與全部縮放比）
    pub is_base: bool,
}

/// 會改變版面的選項鍵。
fn affects_layout(key: &str) -> bool {
    key.ends_with("display_style")
        || matches!(
            key,
            "chart_style" | "display_mode" | "view_mode" | "metric_mode" | "active_provider"
        )
}

/// 列出套件的所有模式，以及每個模式下可見樣式欄位的每個非預設選項。
#[must_use]
pub fn style_cases(manifest: &WidgetManifest, base: &BTreeMap<String, String>) -> Vec<StyleCase> {
    let modes = manifest
        .config
        .iter()
        .find(|f| f.key == MODE_CONFIG_KEY && f.field_type == ConfigFieldType::Choice);
    // 每項為（名稱前綴、該模式的設定）；沒有模式的套件只有一項
    let bases: Vec<(String, BTreeMap<String, String>)> = modes.map_or_else(
        || vec![(String::new(), base.clone())],
        |field| {
            field
                .options
                .iter()
                .map(|option| {
                    let mut config = base.clone();
                    config.insert(field.key.clone(), option.value.clone());
                    (format!("{}={}", field.key, option.value), config)
                })
                .collect()
        },
    );
    let mut cases = Vec::new();
    for (prefix, config) in bases {
        cases.push(StyleCase {
            name: if prefix.is_empty() {
                "預設".to_string()
            } else {
                prefix.clone()
            },
            config: config.clone(),
            is_base: true,
        });
        let separator = if prefix.is_empty() { "" } else { "," };
        for field in manifest.config.iter().filter(|f| {
            f.field_type == ConfigFieldType::Choice
                && affects_layout(&f.key)
                && is_config_field_visible(&manifest.config, &config, f)
        }) {
            for option in field.options.iter().filter(|o| o.value != field.default) {
                let mut styled = config.clone();
                styled.insert(field.key.clone(), option.value.clone());
                cases.push(StyleCase {
                    name: format!("{prefix}{separator}{}={}", field.key, option.value),
                    config: styled,
                    is_base: false,
                });
            }
        }
    }
    cases
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cases(schema: &str) -> Vec<StyleCase> {
        let manifest = WidgetManifest::from_toml_str(&format!(
            "[widget]\nid = \"com.example.modes\"\nname = \"N\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n{schema}"
        ))
        .expect("manifest");
        style_cases(&manifest, &manifest.default_config_map())
    }

    const STYLE: &str = "type = \"choice\"\ndefault = \"a\"\noptions = [{ value = \"a\", label = \"A\" }, { value = \"b\", label = \"B\" }]\n";

    #[test]
    fn every_mode_is_covered_with_only_its_own_styles() {
        let schema = format!(
            "\n[[config]]\nkey = \"mode\"\nlabel = \"M\"\ntype = \"choice\"\ndefault = \"cpu\"\noptions = [{{ value = \"cpu\", label = \"C\" }}, {{ value = \"gpu\", label = \"G\" }}]\n\n[[config]]\nkey = \"cpu_display_style\"\nlabel = \"S\"\n{STYLE}visible_when = {{ key = \"mode\", equals = \"cpu\" }}\n"
        );
        let list = cases(&schema);
        let names: Vec<(&str, bool)> = list.iter().map(|c| (c.name.as_str(), c.is_base)).collect();
        assert_eq!(
            names,
            [
                ("mode=cpu", true),
                ("mode=cpu,cpu_display_style=b", false),
                ("mode=gpu", true)
            ]
        );
        assert_eq!(list[1].config["cpu_display_style"], "b");
        assert_eq!(list[2].config["mode"], "gpu");
    }

    #[test]
    fn packages_without_modes_keep_the_default_case() {
        let list = cases(&format!(
            "\n[[config]]\nkey = \"display_style\"\nlabel = \"S\"\n{STYLE}"
        ));
        let names: Vec<&str> = list.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["預設", "display_style=b"]);
    }
}
