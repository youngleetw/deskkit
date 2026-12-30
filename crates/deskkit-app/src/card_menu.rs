//! 右鍵選單中屬於小工具自己的部分：manifest 標了 `menu = true` 的動作與設定（`[[actions]]`、
//! `[[config]]`）。列出什麼由 manifest 與目前設定決定，執行時和卡片上的點擊、管理中心的修改走同一條路。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use deskkit_common::package::serialize_config_kv;
use deskkit_common::{WidgetConfigField, WidgetManifest};
use deskkit_desktop::WidgetMenuSetting;

use super::{
    InstalledApplyEnv, InstalledApplyState, ManagerActionTrigger, Restyled, SpawnContext,
    card_dialogs, dispatch_host_actions, dispatch_manager_actions, save_status,
    sync_telemetry_worker,
};

/// 一張卡片的選單上，小工具自己的項目。索引與選單指令相同。
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct CardMenu {
    /// 動作 ID
    pub actions: Vec<String>,
    /// 動作的顯示名稱（與 `actions` 同順序）
    pub labels: Vec<String>,
    pub settings: Vec<WidgetMenuSetting>,
    /// 每個設定的 (鍵, 選項的值)，與 `settings` 同順序
    values: Vec<(String, Vec<String>)>,
}

impl CardMenu {
    pub(super) fn of(manifest: &WidgetManifest, values: &BTreeMap<String, String>) -> Self {
        let mut menu = Self::default();
        for action in manifest.menu_actions(values) {
            menu.actions.push(action.id.clone());
            menu.labels.push(action.label.trim().to_string());
        }
        for field in manifest.menu_settings(values) {
            let current = current_value(field, values);
            // 只為舊設定保留的選項：是目前的值才列出（與管理中心相同）
            let options: Vec<_> = field
                .options
                .iter()
                .filter(|o| !o.legacy || o.value == current)
                .collect();
            menu.values.push((
                field.key.clone(),
                options.iter().map(|o| o.value.clone()).collect(),
            ));
            menu.settings.push(WidgetMenuSetting {
                label: field.label.clone(),
                options: options
                    .iter()
                    .map(|o| (o.label.clone(), o.value == current))
                    .collect(),
            });
        }
        menu
    }

    /// 第 `setting` 個設定的第 `option` 個選項：(鍵, 值)。
    pub(super) fn option(&self, setting: u8, option: u8) -> Option<(&str, &str)> {
        let (key, values) = self.values.get(usize::from(setting))?;
        Some((key, values.get(usize::from(option))?))
    }
}

fn current_value<'a>(
    field: &'a WidgetConfigField,
    values: &'a BTreeMap<String, String>,
) -> &'a str {
    values
        .get(&field.key)
        .map_or(field.default.as_str(), String::as_str)
}

/// 執行小工具的動作；要輸入文字的先開輸入框，送出後由 [`card_dialogs`] 交回。
pub(super) fn run_action(
    widget_id: &str,
    action_id: &str,
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
) {
    let Some(widget) = state.widgets.iter().find(|w| w.id() == widget_id) else {
        return;
    };
    let action = widget
        .pkg
        .manifest
        .actions
        .iter()
        .find(|a| a.id == action_id);
    if let Some(action) = action.filter(|a| a.prompt_text) {
        card_dialogs::request_action(widget, action, String::new());
        return;
    }
    let trigger = ManagerActionTrigger {
        widget_id: widget_id.to_string(),
        action_id: action_id.to_string(),
        payload: None,
    };
    if dispatch_manager_actions(
        state.widgets,
        &[trigger],
        ctx.configs_dir,
        Some(env_.weather_tx),
    ) {
        state.worker.trigger_refresh();
    }
}

/// 寫入一個設定並立即套用，結果與在管理中心修改相同；值沒有改變時不做事並回傳 `false`。
pub(super) fn set_option(
    widget_id: &str,
    key: &str,
    value: &str,
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
) -> bool {
    let Some(w) = state.widgets.iter_mut().find(|w| w.id() == widget_id) else {
        return false;
    };
    let defaults = w.pkg.manifest.default_config_map();
    let current = w.config_values.get(key).or_else(|| defaults.get(key));
    if current.is_some_and(|v| v == value) {
        return false;
    }
    w.config_values.insert(key.to_string(), value.to_string());
    save_status::check_config(
        w.id(),
        super::save_user_edited_widget_config_dpapi(
            ctx.configs_dir,
            w.id(),
            &defaults,
            &w.config_values,
        )
        .map(|_| ()),
    );
    let _ = w
        .sandbox
        .on_config_changed(&serialize_config_kv(&w.config_values));
    w.card_changed_settings.remove(key);
    w.restyled = Restyled::Settings;
    w.animator.note_user_change();
    w.next_wakeup_due_ms = 0;
    w.dirty = true;
    let follow_up = w.sandbox.take_host_actions();
    let refresh = dispatch_host_actions(w, &follow_up, ctx.configs_dir, Some(env_.weather_tx));
    // 模式可能改變：只採集目前模式需要的頻道
    sync_telemetry_worker(state.worker, state.widgets);
    if refresh {
        state.worker.trigger_refresh();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"
[widget]
id = "com.example.timer"
name = "T"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"
[permissions]
[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000
[[config]]
key = "mode"
label = "模式"
type = "choice"
default = "countdown"
menu = true
[[config.options]]
value = "countdown"
label = "倒數計時"
[[config.options]]
value = "old"
label = "舊模式"
legacy = true
[[config.options]]
value = "stopwatch"
label = "碼錶"
[[actions]]
id = "toggle"
label = "開始／暫停"
menu = true
[[actions]]
id = "lap"
label = "記下時間"
menu = true
visible_when = { key = "mode", equals = "stopwatch" }
[[actions]]
id = "hidden"
label = "不在選單上"
"#;

    fn menu(mode: Option<&str>) -> CardMenu {
        let manifest = WidgetManifest::from_toml_str(MANIFEST).expect("valid");
        let values = mode
            .map(|m| ("mode".to_string(), m.to_string()))
            .into_iter()
            .collect();
        CardMenu::of(&manifest, &values)
    }

    #[test]
    fn the_menu_follows_the_current_settings() {
        let first = menu(None);
        assert_eq!(first.actions, ["toggle"]);
        assert_eq!(
            first.settings[0].options,
            [("倒數計時".to_string(), true), ("碼錶".to_string(), false)]
        );
        // 索引跳過沒列出的舊選項
        assert_eq!(first.option(0, 1), Some(("mode", "stopwatch")));
        assert_eq!(first.option(0, 2), None);
        assert_eq!(first.option(1, 0), None);

        assert_eq!(menu(Some("stopwatch")).actions, ["toggle", "lap"]);
        let old = menu(Some("old"));
        assert_eq!(old.settings[0].options[1], ("舊模式".to_string(), true));
    }
}
