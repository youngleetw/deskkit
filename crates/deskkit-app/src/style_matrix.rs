//! 版面稽核與離屏預覽要走過的「模式 × 樣式」組合。
//!
//! 整合套件以 `mode` 切換內容，各模式的樣式鍵為 `<模式>_display_style`；只檢查預設模式會漏掉其餘版面。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use deskkit_common::family::registry::MODE_CONFIG_KEY;
use deskkit_common::{ConfigFieldType, ConfigTier, WidgetManifest, is_config_field_visible};

/// 一組要檢查的設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyleCase {
    /// 顯示名稱（`預設`、`mode=cpu`、`mode=cpu,cpu_display_style=ring`）
    pub name: String,
    /// 完整設定值
    pub config: BTreeMap<String, String>,
    /// 是否為某個模式的預設樣式（另外稽核替代字型與全部縮放比）
    pub is_base: bool,
    /// 是否由開關產生（示意狀態只套用在模式與樣式上，不再與每個開關交叉）
    pub is_toggle: bool,
}

/// 會改變版面的選項鍵（配色與同步間隔之類不影響版面的選項不列入）。
fn affects_layout(key: &str) -> bool {
    is_style(key)
        || matches!(
            key,
            "display_mode"
                | "view_mode"
                | "metric_mode"
                | "active_provider"
                | "sort_by"
                | "shown_devices"
                | "focus_scope"
                | "phase"
                | "todo_layout"
                | "layout"
                | "style"
                | "unit"
        )
}

/// 整張卡片換版面的樣式鍵：開關要與它的每個選項交叉（例如每種時鐘風格各自加上秒數）。
fn is_style(key: &str) -> bool {
    key.ends_with("display_style") || key == "chart_style"
}

/// 列出套件的所有模式、每個模式下可見版面選項的每個非預設值，以及每種樣式下可見開關的相反值。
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
            is_toggle: false,
        });
        push_toggles(&mut cases, manifest, &prefix, &config);
        for field in manifest.config.iter().filter(|f| {
            f.field_type == ConfigFieldType::Choice
                // 只為了讀取舊設定而保留的項目，小工具本身不看
                && f.tier != ConfigTier::Internal
                && affects_layout(&f.key)
                && is_config_field_visible(&manifest.config, &config, f)
        }) {
            for option in field.options.iter().filter(|o| o.value != field.default) {
                let mut styled = config.clone();
                styled.insert(field.key.clone(), option.value.clone());
                let name = join(&prefix, &field.key, &option.value);
                cases.push(StyleCase {
                    name: name.clone(),
                    config: styled.clone(),
                    is_base: false,
                    is_toggle: false,
                });
                if is_style(&field.key) {
                    push_toggles(&mut cases, manifest, &name, &styled);
                }
            }
        }
    }
    cases
}

/// 在 `config` 之上，把每個可見的開關各自切到相反值。
fn push_toggles(
    cases: &mut Vec<StyleCase>,
    manifest: &WidgetManifest,
    prefix: &str,
    config: &BTreeMap<String, String>,
) {
    for field in manifest.config.iter().filter(|f| {
        f.field_type == ConfigFieldType::Bool
            && is_config_field_visible(&manifest.config, config, f)
    }) {
        let flipped = if config.get(&field.key).is_some_and(|v| v == "true") {
            "false"
        } else {
            "true"
        };
        let mut toggled = config.clone();
        toggled.insert(field.key.clone(), flipped.to_string());
        cases.push(StyleCase {
            name: join(prefix, &field.key, flipped),
            config: toggled,
            is_base: false,
            is_toggle: true,
        });
    }
}

/// `前綴,鍵=值`（沒有前綴時只有 `鍵=值`）。
fn join(prefix: &str, key: &str, value: &str) -> String {
    if prefix.is_empty() {
        format!("{key}={value}")
    } else {
        format!("{prefix},{key}={value}")
    }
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

    #[test]
    fn switches_are_crossed_with_every_style_but_not_with_other_choices() {
        let list = cases(&format!(
            "\n[[config]]\nkey = \"display_style\"\nlabel = \"S\"\n{STYLE}\n[[config]]\nkey = \"sort_by\"\nlabel = \"O\"\n{STYLE}\n[[config]]\nkey = \"color_scheme\"\nlabel = \"C\"\n{STYLE}\n[[config]]\nkey = \"show_seconds\"\nlabel = \"B\"\ntype = \"bool\"\ndefault = \"false\"\nvisible_when = {{ key = \"display_style\", equals = \"b\" }}\n\n[[config]]\nkey = \"use_24h\"\nlabel = \"H\"\ntype = \"bool\"\ndefault = \"true\"\n"
        ));
        let names: Vec<(&str, bool)> = list
            .iter()
            .map(|c| (c.name.as_str(), c.is_toggle))
            .collect();
        assert_eq!(
            names,
            [
                ("預設", false),
                ("use_24h=false", true),
                ("display_style=b", false),
                ("display_style=b,show_seconds=true", true),
                ("display_style=b,use_24h=false", true),
                ("sort_by=b", false),
            ]
        );
    }
}
