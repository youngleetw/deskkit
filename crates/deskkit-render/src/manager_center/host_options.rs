//! 由宿主提供的下拉選項（`options_from`，見 [`deskkit_common::host_options`]）：開啟選單時與宿主的清單
//! 改變時併進欄位的選項。清單來自宿主已有的資料，這裡只詢問版本，不會另外讀取裝置。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_common::host_options::{HostOptionList, fill};

use super::{
    ManagerHostEvent, ManagerUiState, MenuOwner, WindowRuntime, config_choice_menu, field_value,
};

/// 多久向宿主詢問一次有沒有新的清單。
const POLL_EVERY: Duration = Duration::from_millis(500);

/// 管理中心手上的清單。
#[derive(Debug, Clone, Default)]
pub(super) struct HostOptions {
    revision: u64,
    asked_at: Option<Instant>,
    lists: Vec<HostOptionList>,
}

impl HostOptions {
    /// 一個來源目前的清單；宿主還沒提供時為 `None`。
    pub(super) fn list(&self, source: &str) -> Option<&HostOptionList> {
        self.lists.iter().find(|list| list.source == source)
    }
}

impl ManagerUiState {
    /// 換上新的清單並更新所有欄位。
    pub(super) fn set_host_options(&mut self, lists: Vec<HostOptionList>) {
        self.host_options.lists = lists;
        self.fill_host_options();
    }

    /// 把目前的清單併進每個使用它的欄位。舊的設定值換成新的寫法時只改畫面上的值，不算使用者的修改
    /// （宿主自己會更新設定檔）。
    pub(super) fn fill_host_options(&mut self) {
        for entry in &mut self.widgets {
            for field in &mut entry.manifest.config {
                if field.options_from.is_empty() {
                    continue;
                }
                let before = field_value(field, &entry.config_values).to_string();
                let mut value = before.clone();
                fill(field, &mut value, &self.host_options.lists);
                if value != before {
                    entry.config_values.insert(field.key.clone(), value);
                }
            }
        }
    }

    /// 開啟中的選單如果列的是宿主的選項，換成最新內容。
    fn refresh_host_menu(&mut self) {
        let Some(MenuOwner::ConfigChoice(w_idx, key)) = self.menu.as_ref().map(|m| m.owner.clone())
        else {
            return;
        };
        let live = self.widgets.get(w_idx).is_some_and(|entry| {
            let mut fields = entry.manifest.config.iter();
            fields.any(|f| f.key == key && !f.options_from.is_empty())
        });
        if !live {
            return;
        }
        let fresh = config_choice_menu(self, w_idx, &key);
        if let (Some(menu), Some(fresh)) = (self.menu.as_mut(), fresh) {
            menu.update_live(fresh.entries);
            self.sync_menu_focus();
        }
    }
}

impl WindowRuntime<'_, '_> {
    /// 向宿主詢問清單；有改變時回傳 `true`（需要重繪）。`now` 為 `None` 時立即詢問。
    pub(super) fn poll_host_options(&mut self, now: Option<Instant>) -> bool {
        let state = &mut self.ui.host_options;
        if let Some(now) = now {
            let recent = |at| now.saturating_duration_since(at) < POLL_EVERY;
            if state.asked_at.is_some_and(recent) {
                return false;
            }
            state.asked_at = Some(now);
        }
        let mut fresh: Option<(u64, Vec<HostOptionList>)> = None;
        let seen = state.revision;
        let _ = (self.on_event)(ManagerHostEvent::QueryHostOptions(seen, &mut fresh));
        let Some((revision, lists)) = fresh else {
            return false;
        };
        self.ui.host_options.revision = revision;
        self.ui.set_host_options(lists);
        self.ui.refresh_host_menu();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use deskkit_common::host_options::power_devices;
    use deskkit_common::{WirelessDeviceBattery, WirelessDeviceKind};
    use windows::Win32::Foundation::HWND;

    use super::super::HitId;
    use super::super::keyboard::NavKey;
    use super::super::tests::{form_ui, with_runtime};
    use super::*;

    const KEY: &str = "style";

    fn lists(names: &[&str]) -> Vec<HostOptionList> {
        let devices: Vec<_> = names
            .iter()
            .map(|name| WirelessDeviceBattery {
                name: (*name).to_string(),
                kind: WirelessDeviceKind::Mouse,
                percent: 74,
                ..WirelessDeviceBattery::default()
            })
            .collect();
        vec![power_devices(None, &devices, 0)]
    }

    fn labels(rt: &WindowRuntime<'_, '_>) -> Vec<(String, bool)> {
        let menu = rt.ui.menu.as_ref().expect("menu");
        let row = |(_, i): (usize, &super::super::MenuItem)| {
            (
                format!("{} {}", i.label, i.detail).trim().to_string(),
                !i.disabled,
            )
        };
        menu.items().map(row).collect()
    }

    /// 開啟時列出目前的裝置；開啟期間裝置增減時選單不關閉、列不移動，選了的裝置斷線後仍然留著。
    #[test]
    fn the_open_list_follows_the_devices() {
        let hwnd = HWND::default();
        let mut ui = form_ui(&[]);
        for field in &mut ui.widgets[0].manifest.config {
            if field.key == KEY {
                field.options.truncate(1);
                field.options_from = deskkit_common::host_options::POWER_DEVICES.to_string();
            }
        }
        let first = ui.widgets[0]
            .manifest
            .config
            .iter()
            .find(|f| f.key == KEY)
            .map(|f| f.options[0].label.clone())
            .expect("option");
        let host = RefCell::new((1_u64, lists(&["B"])));
        let on_event = &mut |event: ManagerHostEvent<'_>| {
            if let ManagerHostEvent::QueryHostOptions(seen, slot) = event {
                let host = host.borrow();
                *slot = (seen != host.0).then(|| host.clone());
            }
            false
        };
        let set = |names: &[&str]| {
            let mut host = host.borrow_mut();
            host.0 += 1;
            host.1 = lists(names);
        };
        with_runtime(ui, on_event, |rt| {
            let open = HitId::ConfigDropdown(0, KEY.to_string());
            rt.handle_click(hwnd, open.clone());
            let row = |text: &str, on: bool| (text.to_string(), on);
            assert_eq!(labels(rt), [row(&first, true), row("B 74%", true)]);
            rt.handle_nav_key(hwnd, NavKey::Down, false);

            // 新的裝置排序在前面，也不把指標下的列推開；反白不變
            set(&["A", "B"]);
            assert!(rt.poll_host_options(None));
            assert!(!rt.poll_host_options(None), "沒有改變");
            assert_eq!(labels(rt)[1..], [row("B 74%", true), row("A 74%", true)]);
            assert_eq!(rt.ui.menu.as_ref().and_then(|m| m.highlighted), Some(1));
            set(&["A"]);
            assert!(rt.poll_host_options(None));
            assert_eq!(
                labels(rt)[1..],
                [row("B 沒有連線", false), row("A 74%", true)]
            );

            // 選定之後那一部不見了：仍然是目前的值
            rt.handle_nav_key(hwnd, NavKey::End, false);
            rt.handle_nav_key(hwnd, NavKey::Enter, false);
            assert!(rt.ui.menu.is_none());
            assert_eq!(rt.ui.widgets[0].config_values[KEY], "device:A");
            set(&[]);
            rt.handle_click(hwnd, open.clone());
            assert_eq!(
                labels(rt)[1..],
                [
                    row("A（沒有連線）", true),
                    row("目前沒有偵測到無線裝置", false)
                ]
            );
            assert_eq!(rt.ui.widgets[0].config_values[KEY], "device:A");
        });
    }
}
