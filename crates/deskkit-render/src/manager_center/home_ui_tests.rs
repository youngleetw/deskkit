use std::cell::RefCell;

use deskkit_common::WidgetManifest;
use deskkit_common::package::PackageSource;

use super::super::tests::{manager_input_stub, paint_offscreen, with_runtime};
use super::super::{NavKey, SpringVal};
use super::*;
use crate::SharedGpuDevice;

const MANIFEST: &str = r##"
[widget]
id = "com.deskkit.home"
name = "家庭"
version = "0.1.0"
min_host_version = "0.1.0"
wit_version = "0.6.0"
sizes = ["medium_4x2"]
default_size = "medium_4x2"
description = "看家裡的裝置"
author = "DeskKit Official"
accent_color = "#F59E0B"

[permissions]
telemetry = []
network_http = []
filesystem = "none"
host_actions = ["home.control"]

[refresh]
mode = "telemetry_push"
preferred_interval_ms = 60000

[[config]]
key = "home_hidden"
label = "不顯示的裝置"
type = "text"
default = ""
tier = "internal"
host_only = true
"##;
const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const LAMP: &str = "00000000000000aa";
const PLUG: &str = "00000000000000bb";
const NIGHT: &str = "00000000000000cc";

fn entry() -> ManagerWidgetEntry {
    let manifest = WidgetManifest::from_toml_str(MANIFEST).expect("valid manifest");
    ManagerWidgetEntry {
        instance_key: manifest.widget.id.clone(),
        instance_index: 1,
        selected_size: manifest.widget.default_size,
        config_values: manifest.default_config_map(),
        manifest,
        source: PackageSource::Bundled,
        enabled: true,
        status_note: None,
        load_failed: false,
        safe_mode_paused: false,
        card_changed_settings: Vec::new(),
        content_tag: String::new(),
        tone_override: None,
        category_id: "life".to_string(),
        font_override: None,
    }
}

fn view() -> ManagerHomeView {
    let device = |id: &str, name: &str, room: &str, state| ManagerHomeDevice {
        id: id.to_string(),
        name: name.to_string(),
        room: room.to_string(),
        kind: "light",
        state,
        addr: "192.168.1.20".to_string(),
        model: "yeelink.light.lamp4".to_string(),
        can_fetch: id == PLUG,
    };
    ManagerHomeView {
        loaded: true,
        devices: vec![
            device(LAMP, "檯燈", "書房", ManagerHomeState::On),
            device(PLUG, "插座", "", ManagerHomeState::Offline),
        ],
        scenes: vec![ManagerHomeScene {
            id: NIGHT.to_string(),
            name: "睡前".to_string(),
            icon: "moon",
        }],
        ..ManagerHomeView::default()
    }
}

#[derive(Default)]
struct Host {
    commands: Vec<ManagerHomeCommand>,
    refuse: Option<String>,
    hidden: Vec<String>,
    view: ManagerHomeView,
    revision: u64,
    /// 每次詢問時已看過的版本；外層 `None` 表示沒有人在看
    #[allow(clippy::option_option)]
    asked: Vec<Option<Option<u64>>>,
}

fn drive(view: ManagerHomeView, test: impl FnOnce(&mut WindowRuntime<'_, '_>, &RefCell<Host>)) {
    let mut input = manager_input_stub();
    input.widgets = vec![entry()];
    let mut ui = ManagerUiState::from_input(&input, false, MANAGER_FIRST_WIDGET_TAB);
    ui.entrance = SpringVal::new(1.0);
    let host = RefCell::new(Host {
        view,
        revision: 1,
        ..Host::default()
    });
    with_runtime(
        ui,
        &mut |event| {
            let mut host = host.borrow_mut();
            match event {
                ManagerHostEvent::HomeCommand(command, problem) => {
                    problem.clone_from(&host.refuse);
                    host.commands.push(command);
                }
                ManagerHostEvent::QueryHome(seen, slot) => {
                    host.asked.push(seen);
                    if seen.is_some_and(|seen| seen != Some(host.revision)) {
                        *slot = Some((host.revision, host.view.clone()));
                    }
                }
                ManagerHostEvent::LiveChange(result) => {
                    let values = &result.widgets[0].config_values;
                    host.hidden.push(values[HIDDEN_KEY].clone());
                }
                _ => {}
            }
            false
        },
        |rt| {
            rt.poll_home(w());
            test(rt, &host);
        },
    );
}

fn w() -> HWND {
    HWND::default()
}

fn update(host: &RefCell<Host>, change: impl FnOnce(&mut ManagerHomeView)) {
    let mut host = host.borrow_mut();
    change(&mut host.view);
    host.revision += 1;
}

fn type_into(rt: &mut WindowRuntime<'_, '_>, index: usize, text: &str) {
    rt.handle_home_click(w(), 0, HomeHit::Field(index));
    rt.ui.inline_edit.as_mut().expect("editing").draft = text.to_string();
}

fn labels(entries: &[MenuEntry]) -> Vec<String> {
    entries
        .iter()
        .filter_map(|e| match e {
            MenuEntry::Item(item) => Some(item.label.clone()),
            MenuEntry::Separator => None,
        })
        .collect()
}

#[test]
fn adding_waits_for_the_answer_and_keeps_the_token_private() {
    drive(view(), |rt, host| {
        rt.home_menu_picked(w(), 0, &HomeMenu::Add, ITEM_ADDRESS);
        assert_eq!(rt.ui.inline_edit.as_ref().and_then(step_field), Some(0));
        type_into(rt, 0, "192.168.1.30");
        // Token 還沒填：跳過去，不送出
        rt.submit_home_step(w());
        assert_eq!(host.borrow().commands, []);
        let edit = rt.ui.inline_edit.as_ref().expect("token field");
        assert!(edit.sensitive && step_field(edit) == Some(1));
        type_into(rt, 1, TOKEN);
        // 宿主不接受：原因寫在步驟裡，內容保留
        host.borrow_mut().refuse = Some("Token 應該是 32 個 0–9、a–f 的字元".to_string());
        rt.submit_home_step(w());
        let step = rt.ui.home.step.as_ref().expect("still open");
        assert!(step.message.is_some() && step.fields[1].value == TOKEN);
        host.borrow_mut().refuse = None;
        rt.submit_home_step(w());
        assert_eq!(rt.ui.home.step.as_ref().and_then(|s| s.waiting), Some(0));
        assert!(!format!("{:?}", host.borrow().commands).contains("0123"));
        // 朗讀內容與畫面項目都沒有 Token
        let spoken = describe(&rt.ui, &HomeHit::Field(1)).expect("field");
        assert_eq!(spoken.1, "已填");
        // 失敗後可以再試，成功時收起
        update(host, |v| {
            v.finished = 1;
            v.task = ManagerHomeTask::Failed("裝置沒有回應".to_string());
        });
        assert!(rt.poll_home(w()));
        let step = rt.ui.home.step.as_ref().expect("failed step stays");
        assert!(step.waiting.is_none() && step.message.as_deref() == Some("裝置沒有回應"));
        rt.submit_home_step(w());
        update(host, |v| {
            v.finished = 2;
            v.task = ManagerHomeTask::Done("已加入裝置".to_string());
        });
        assert!(rt.poll_home(w()) && rt.ui.home.step.is_none());
    });
}

#[test]
fn scanning_removing_and_sending_the_model_need_a_choice() {
    drive(view(), |rt, host| {
        assert!(host.borrow().commands.is_empty(), "打開頁面不做任何事");
        rt.home_menu_picked(w(), 0, &HomeMenu::Add, ITEM_SCAN);
        assert_eq!(host.borrow().commands, [ManagerHomeCommand::Scan]);
        for (item, command) in [
            (ITEM_FETCH, ManagerHomeCommand::FetchSpec(PLUG.to_string())),
            (ITEM_REMOVE, ManagerHomeCommand::Remove(PLUG.to_string())),
        ] {
            host.borrow_mut().commands.clear();
            let menu = HomeMenu::Device(PLUG.to_string());
            rt.home_menu_picked(w(), 0, &menu, item);
            assert!(rt.ui.accounts.sheet_open());
            let (_, body) = super::super::accounts::sheet_text(&rt.ui).expect("sheet");
            if item == ITEM_FETCH {
                assert!(body.contains(SPEC_SITE) && body.contains("yeelink.light.lamp4"));
            }
            rt.close_account_confirm(w(), false);
            assert!(host.borrow().commands.is_empty(), "取消就什麼都不做");
            rt.home_menu_picked(w(), 0, &menu, item);
            rt.close_account_confirm(w(), true);
            assert_eq!(host.borrow().commands, [command]);
        }
    });
}

#[test]
fn each_card_chooses_what_it_shows() {
    drive(view(), |rt, host| {
        rt.home_menu_picked(w(), 0, &HomeMenu::Device(LAMP.to_string()), ITEM_SHOW);
        rt.home_menu_picked(w(), 0, &HomeMenu::Scene(NIGHT.to_string()), ITEM_SHOW);
        rt.home_menu_picked(w(), 0, &HomeMenu::Device(LAMP.to_string()), ITEM_SHOW);
        let both = format!("{LAMP},{NIGHT}");
        assert_eq!(host.borrow().hidden, [LAMP, both.as_str(), NIGHT]);
        // 場景只記下這張卡片上的裝置
        rt.home_menu_picked(w(), 0, &HomeMenu::Device(PLUG.to_string()), ITEM_SHOW);
        rt.handle_home_click(w(), 0, HomeHit::AddScene);
        type_into(rt, 0, "看書");
        rt.submit_home_step(w());
        assert_eq!(
            host.borrow().commands,
            [ManagerHomeCommand::SaveScene {
                name: "看書".to_string(),
                devices: vec![LAMP.to_string()],
            }]
        );
        assert!(rt.ui.home.step.is_none());
    });
}

#[test]
fn rooms_are_picked_from_the_existing_ones() {
    drive(view(), |rt, host| {
        let target = HomeMenu::Room(PLUG.to_string());
        let menu = build_menu(&rt.ui, 0, &target).expect("menu");
        assert_eq!(labels(&menu.entries), ["沒有房間", "書房", "新增房間…"]);
        rt.home_menu_picked(w(), 0, &target, "in:書房");
        rt.home_menu_picked(w(), 0, &target, ITEM_NEW_ROOM);
        type_into(rt, 0, "陽台");
        rt.submit_home_step(w());
        let room = |room: &str| ManagerHomeCommand::Room {
            id: PLUG.to_string(),
            room: room.to_string(),
        };
        assert_eq!(host.borrow().commands, [room("書房"), room("陽台")]);
    });
}

#[test]
fn the_host_knows_when_nobody_is_looking() {
    drive(view(), |rt, host| {
        rt.poll_home(w());
        assert_eq!(host.borrow().asked, [Some(None), Some(Some(1))]);
        rt.switch_tab(super::super::MANAGER_TAB_GALLERY);
        rt.poll_home(w());
        assert_eq!(host.borrow().asked.last(), Some(&None));
    });
}

#[test]
fn every_state_paints_with_unique_names() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    let mut scanned = view();
    scanned.scan = ManagerHomeScan::Done(vec![
        ManagerHomeFound {
            addr: "192.168.1.20".to_string(),
            known: Some("檯燈".to_string()),
        },
        ManagerHomeFound {
            addr: "192.168.1.31".to_string(),
            known: None,
        },
    ]);
    let empty = ManagerHomeView {
        loaded: true,
        ..ManagerHomeView::default()
    };
    for (view, expected, absent) in [
        (view(), "檯燈，書房，開啟", "還沒有加入裝置"),
        (scanned, "加入 192.168.1.31", "還沒有加入裝置"),
        (empty, "還沒有加入裝置", "新增場景"),
    ] {
        drive(view, |rt, _| {
            paint_offscreen(&gpu, &mut rt.ui);
            let names: Vec<String> = a11y::collect_items(&rt.ui)
                .into_iter()
                .map(|c| c.name)
                .collect();
            assert!(names.iter().any(|n| n == expected), "{expected}: {names:?}");
            assert!(!names.iter().any(|n| n == absent), "{absent}");
        });
    }
}

#[test]
fn escape_closes_the_step_before_the_window() {
    drive(view(), |rt, _| {
        rt.home_menu_picked(w(), 0, &HomeMenu::Scene(NIGHT.to_string()), ITEM_RENAME);
        assert_eq!(rt.ui.inline_edit.as_ref().expect("edit").draft, "睡前");
        rt.handle_nav_key(w(), NavKey::Escape, false);
        assert!(rt.ui.home.step.is_none() && rt.ui.inline_edit.is_none() && !rt.done);
    });
}

/// 沒有安裝家庭小工具：不論開著哪一頁，都不查詢，也沒有任何家庭項目。
#[test]
fn without_the_package_the_manager_has_nothing_about_home() {
    let input = manager_input_stub();
    assert!(input.widgets.iter().all(|e| !is_home(e)));
    for tab in 0..MANAGER_FIRST_WIDGET_TAB + input.widgets.len() {
        let ui = ManagerUiState::from_input(&input, false, tab);
        let asked = RefCell::new(Vec::new());
        with_runtime(
            ui,
            &mut |event| {
                if let ManagerHostEvent::QueryHome(seen, _) = event {
                    asked.borrow_mut().push(seen);
                }
                false
            },
            |rt| {
                assert!(!rt.poll_home(w()));
                assert!(rt.ui.home.step.is_none());
            },
        );
        assert!(asked.borrow().iter().all(Option::is_none), "{tab}");
    }
}
