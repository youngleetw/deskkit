use std::cell::RefCell;
use std::path::Path;

use deskkit_common::package::PackageSource;

use super::super::tests::{manager_input_stub, paint_offscreen, with_runtime};
use super::super::{NavKey, SpringVal, visible_actions};
use super::*;
use crate::SharedGpuDevice;

use ManagerAccountState as S;

const AI: &str = "com.deskkit.ai-usage";
const TIME: &str = "com.deskkit.time";
const FOCUS: &str = "com.deskkit.focus";
const SECRET_URL: &str =
    "https://calendar.google.com/calendar/ical/me%40example.com/private-abc/basic.ics";

fn official(package: &str, values: &[(&str, &str)]) -> ManagerWidgetEntry {
    let dir = package.replace("com.deskkit.", "widget-");
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../widgets")
        .join(dir)
        .join("manifest.toml");
    let text = std::fs::read_to_string(path).expect("manifest");
    let manifest = WidgetManifest::from_toml_str(&text).expect("valid manifest");
    let mut config_values = manifest.default_config_map();
    config_values.extend(
        values
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string())),
    );
    ManagerWidgetEntry {
        instance_key: manifest.widget.id.clone(),
        instance_index: 1,
        selected_size: manifest.widget.default_size,
        manifest,
        source: PackageSource::Bundled,
        enabled: true,
        config_values,
        status_note: None,
        load_failed: false,
        safe_mode_paused: false,
        card_changed_settings: Vec::new(),
        content_tag: String::new(),
        tone_override: None,
        category_id: "other".to_string(),
        font_override: None,
    }
}

/// 顯示帳號清單的模式（行事曆、待辦）。
fn entry(package: &str, values: &[(&str, &str)]) -> ManagerWidgetEntry {
    let e = official(package, values);
    if group_of(&e).is_some() {
        return e;
    }
    let mode = e.manifest.config.iter().find(|f| f.key == "mode");
    mode.into_iter()
        .flat_map(|f| &f.options)
        .map(|option| {
            let mut e = e.clone();
            e.config_values
                .insert("mode".to_string(), option.value.clone());
            e
        })
        .find(|e| group_of(e).is_some())
        .expect("a mode with accounts")
}

fn view(package: &str, states: &[(&str, S)]) -> ManagerAccountsView {
    ManagerAccountsView {
        statuses: states
            .iter()
            .map(|(service, state)| ManagerAccountStatus {
                package: package.to_string(),
                service: (*service).to_string(),
                state: *state,
                can_cancel: package != AI,
            })
            .collect(),
        ..ManagerAccountsView::default()
    }
}

fn labels(entries: &[MenuEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|e| match e {
            MenuEntry::Item(item) => item.label.clone(),
            MenuEntry::Separator => "—".to_string(),
        })
        .collect()
}

fn item<'a>(entries: &'a [MenuEntry], id: &str) -> &'a MenuItem {
    entries
        .iter()
        .find_map(|e| match e {
            MenuEntry::Item(item) if item.id == id => Some(item),
            _ => None,
        })
        .expect(id)
}

fn ui_with(entry: ManagerWidgetEntry, view: ManagerAccountsView) -> ManagerUiState {
    let mut input = manager_input_stub();
    input.widgets = vec![entry];
    let mut ui = ManagerUiState::from_input(&input, false, MANAGER_FIRST_WIDGET_TAB);
    ui.entrance = SpringVal::new(1.0);
    ui.accounts.view = view;
    ui
}

/// 收到的操作與即時變更時的設定值。
#[derive(Default)]
struct Host {
    commands: Vec<ManagerAccountCommand>,
    live: Vec<std::collections::BTreeMap<String, String>>,
    answer: Option<(u64, ManagerAccountsView)>,
}

fn drive(ui: ManagerUiState, test: impl FnOnce(&mut WindowRuntime<'_, '_>, &RefCell<Host>)) {
    let host = RefCell::new(Host::default());
    with_runtime(
        ui,
        &mut |event| {
            let mut host = host.borrow_mut();
            match event {
                ManagerHostEvent::AccountCommand(command) => host.commands.push(command),
                ManagerHostEvent::LiveChange(result) => {
                    assert!(result.widgets[0].config_dirty);
                    host.live.push(result.widgets[0].config_values.clone());
                }
                ManagerHostEvent::QueryAccounts(seen, slot) => {
                    *slot = host.answer.clone().filter(|(v, _)| *v != seen);
                }
                _ => {}
            }
            false
        },
        |rt| test(rt, &host),
    );
}

fn w() -> HWND {
    HWND::default()
}

fn pick(rt: &mut WindowRuntime<'_, '_>, target: &AccountMenu, id: &str) {
    rt.account_menu_picked(w(), 0, target, id);
}

fn service_row(id: &str) -> AccountMenu {
    AccountMenu::Row(AccountRow::Service(id.to_string()))
}

fn type_step(rt: &mut WindowRuntime<'_, '_>, text: &str) {
    rt.ui.inline_edit.as_mut().expect("editing").draft = text.to_string();
}

fn names(ui: &ManagerUiState) -> Vec<String> {
    a11y::collect_items(ui)
        .into_iter()
        .map(|c| c.name)
        .collect()
}

// ── 模型 ─────────────────────────────────────────────────────────────────────

#[test]
fn only_linked_accounts_are_listed_with_their_state() {
    for (package, a, b) in [
        (AI, "codex", "claude"),
        (TIME, "calendar_google", "calendar_microsoft"),
        (FOCUS, "todo_google", "todo_apple"),
    ] {
        let e = entry(package, &[]);
        let group = group_of(&e).expect("group");
        assert_eq!(rows(&ManagerAccountsView::default(), group, &e), []);
        for (state, text) in [
            (S::Linked, "已連結"),
            (S::Connecting, "連線中…"),
            (S::WaitingBrowser, "請在瀏覽器完成登入…"),
            (S::NeedsSignIn, "需要重新登入"),
            (S::Failed, "更新失敗"),
            (S::SigningOut, "登出中…"),
        ] {
            let v = view(package, &[(b, state), (a, S::NotLinked)]);
            let models = rows(&v, group, &e);
            assert_eq!(models.len(), 1);
            assert_eq!(models[0].row, AccountRow::Service(b.to_string()));
            assert_eq!(state_text(models[0].state), text);
            // 已連結的服務不會再出現在新增選單
            assert!(!labels(&add_entries(&v, group, &e)).contains(&models[0].name));
        }
        // 依目錄順序，與宿主回報的順序無關
        let v = view(package, &[(b, S::Linked), (a, S::Linked)]);
        assert_eq!(
            rows(&v, group, &e)[0].row,
            AccountRow::Service(a.to_string())
        );
    }
}

#[test]
fn only_a_linked_account_is_green() {
    let colors = ManagerColors::for_theme(ThemeMode::Dark, false);
    for state in [
        S::NotLinked,
        S::Connecting,
        S::WaitingBrowser,
        S::NeedsSignIn,
        S::Failed,
        S::SigningOut,
    ] {
        assert_ne!(state_color(state, &colors), colors.status_on, "{state:?}");
    }
    assert_eq!(state_color(S::Linked, &colors), colors.status_on);
}

#[test]
fn a_requested_update_shows_progress_but_keeps_problem_states() {
    let e = entry(AI, &[]);
    let group = group_of(&e).expect("group");
    let mut v = view(
        AI,
        &[
            ("codex", S::Linked),
            ("claude", S::Failed),
            ("gemini", S::NeedsSignIn),
        ],
    );
    v.syncing = vec![AI.to_string()];
    let states: Vec<S> = rows(&v, group, &e).iter().map(|m| m.state).collect();
    assert_eq!(states, [S::Connecting, S::Connecting, S::NeedsSignIn]);
    assert!(has_menu(&rows(&v, group, &e)[0], &v, AI));
    let menu = row_entries(&v, group, &e, &AccountRow::Service("codex".into()));
    assert!(item(&menu, ITEM_SYNC).disabled);
}

#[test]
fn feeds_are_named_by_host_and_counted_against_the_limit() {
    let raw =
        format!("{SECRET_URL} https://p1-caldav.icloud.com/secret https://calendar.google.com/x");
    let e = entry(TIME, &[("ics_url", &raw)]);
    let group = group_of(&e).expect("group");
    let mut v = ManagerAccountsView {
        failed_feeds: vec![ics_sources::fingerprint(SECRET_URL)],
        ..ManagerAccountsView::default()
    };
    let models = rows(&v, group, &e);
    assert_eq!(
        models.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        [
            "calendar.google.com",
            "p1-caldav.icloud.com",
            "calendar.google.com（2）"
        ]
    );
    assert_eq!(models[0].state, S::Failed);
    assert_eq!(models[1].state, S::Linked);
    assert!(labels(&add_entries(&v, group, &e)).contains(&"行事曆訂閱網址…".to_string()));
    // 到四個就不能再加；全部都連結時不顯示新增按鈕
    let full = entry(TIME, &[("ics_url", &format!("{raw} https://d.example/x"))]);
    assert!(!labels(&add_entries(&v, group, &full)).contains(&"行事曆訂閱網址…".to_string()));
    v.statuses = view(
        TIME,
        &[
            ("calendar_google", S::Linked),
            ("calendar_microsoft", S::Linked),
        ],
    )
    .statuses;
    assert_eq!(add_entries(&v, group, &full), []);
}

#[test]
fn row_menus_offer_only_what_applies() {
    let e = entry(AI, &[("show_claude", "false")]);
    let group = group_of(&e).expect("group");
    let v = view(AI, &[("codex", S::Linked), ("claude", S::NeedsSignIn)]);
    let codex = row_entries(&v, group, &e, &AccountRow::Service("codex".into()));
    assert_eq!(labels(&codex), ["立即更新", "顯示在卡片上", "—", "登出"]);
    let show = item(&codex, ITEM_SHOW);
    assert!(show.toggle && show.checked);
    assert!(item(&codex, ITEM_SIGN_OUT).destructive);
    let claude = row_entries(&v, group, &e, &AccountRow::Service("claude".into()));
    assert_eq!(
        labels(&claude),
        ["立即更新", "重新登入", "顯示在卡片上", "—", "登出"]
    );
    assert!(!item(&claude, ITEM_SHOW).checked);
    // 沒有顯示在卡片上的帳號不會抓資料
    assert!(item(&claude, ITEM_SYNC).disabled);

    let e = entry(FOCUS, &[]);
    let group = group_of(&e).expect("group");
    let v = view(FOCUS, &[("todo_apple", S::Linked)]);
    let apple = row_entries(&v, group, &e, &AccountRow::Service("todo_apple".into()));
    assert_eq!(labels(&apple), ["立即更新", "—", "中斷連結"]);
    let e = entry(TIME, &[("ics_url", SECRET_URL)]);
    let group = group_of(&e).expect("group");
    let feed = row_entries(&v, group, &e, &AccountRow::Feed(0));
    assert_eq!(labels(&feed), ["立即更新", "—", "移除"]);
}

#[test]
fn another_sign_in_in_progress_disables_new_ones() {
    let e = entry(TIME, &[]);
    let group = group_of(&e).expect("group");
    let mut v = view(TIME, &[("calendar_google", S::WaitingBrowser)]);
    v.signing_in = vec![TIME.to_string()];
    let add = add_entries(&v, group, &e);
    assert!(item(&add, "calendar_microsoft").disabled);
    // 貼網址不需要瀏覽器
    assert!(!item(&add, FEED_ITEM).disabled);
    v.signing_in = vec![AI.to_string()];
    assert!(!item(&add_entries(&v, group, &e), "calendar_microsoft").disabled);
}

#[test]
fn settings_drop_the_replaced_actions_but_the_manifest_keeps_them() {
    for package in [AI, TIME, FOCUS] {
        let e = entry(package, &[]);
        let group = group_of(&e).expect("group");
        let shown = visible_actions(&e.manifest, &e.config_values);
        for id in group.actions {
            assert!(!shown.iter().any(|(_, a)| a.id == *id), "{package} {id}");
            // 卡片上的按鈕仍以同一個動作 ID 觸發
            assert!(e.manifest.actions.iter().any(|a| a.id == *id));
        }
    }
    let weather = official("com.deskkit.weather", &[]);
    assert!(group_of(&weather).is_none());
    assert!(!replaces_action(&weather.manifest, "sync_calendar"));
}

#[test]
fn accounts_disappear_in_modes_that_do_not_use_them() {
    for (package, with, without) in [(TIME, "calendar", "clock"), (FOCUS, "todo", "pomodoro")] {
        assert!(group_of(&official(package, &[("mode", with)])).is_some());
        assert!(group_of(&official(package, &[("mode", without)])).is_none());
    }
}

// ── 操作 ─────────────────────────────────────────────────────────────────────

#[test]
fn picking_a_service_signs_in_at_once_and_shows_it_on_the_card() {
    let ui = ui_with(
        entry(AI, &[("show_claude", "false")]),
        ManagerAccountsView::default(),
    );
    drive(ui, |rt, host| {
        rt.handle_account_click(w(), 0, AccountHit::Add);
        assert!(rt.ui.menu.is_some());
        // 指令選單從第一項開始：打開後直接按 Enter 不會動到有勾選的開關
        rt.ui.accounts.view = view(AI, &[("codex", S::Linked)]);
        rt.handle_account_click(
            w(),
            0,
            AccountHit::More(AccountRow::Service("codex".into())),
        );
        assert_eq!(rt.ui.menu.as_ref().expect("menu").highlighted, Some(0));
        pick(rt, &AccountMenu::Add, "claude");
        let host = host.borrow();
        assert_eq!(host.commands.len(), 1);
        assert_eq!(host.commands[0].action, ManagerAccountAction::SignIn);
        assert_eq!(host.commands[0].service.as_deref(), Some("claude"));
        assert_eq!(host.commands[0].package, AI);
        assert_eq!(host.live.last().expect("live")["show_claude"], "true");
        assert!(rt.ui.accounts.step.is_none());
    });
}

#[test]
fn missing_credentials_are_asked_for_once_and_named() {
    let ui = ui_with(entry(TIME, &[]), ManagerAccountsView::default());
    drive(ui, |rt, host| {
        pick(rt, &AccountMenu::Add, "calendar_google");
        let step = rt.ui.accounts.step.as_ref().expect("step");
        assert_eq!(step.title(), "登入 Google 日曆");
        assert_eq!(
            step.fields.iter().map(|f| f.label).collect::<Vec<_>>(),
            ["用戶端 ID", "用戶端密鑰"]
        );
        type_step(rt, "id-1");
        // Enter：移到下一個空的欄位
        rt.submit_step_field(w());
        let step = rt.ui.accounts.step.as_ref().expect("step");
        assert_eq!(step.active, 1);
        rt.handle_account_click(w(), 0, AccountHit::StepContinue);
        let step = rt.ui.accounts.step.as_ref().expect("step");
        assert_eq!(step.message().as_deref(), Some("請先填入「用戶端密鑰」"));
        assert!(host.borrow().commands.is_empty() && host.borrow().live.is_empty());
        type_step(rt, "secret-1");
        rt.submit_step_field(w());
        assert!(rt.ui.accounts.step.is_none() && rt.ui.inline_edit.is_none());
        let host = host.borrow();
        let live = host.live.last().expect("saved");
        assert_eq!(live["google_client_id"], "id-1");
        assert_eq!(live["google_client_secret"], "secret-1");
        assert_eq!(host.commands[0].action, ManagerAccountAction::SignIn);
    });
    // 都填過了：直接登入
    let ready = entry(
        TIME,
        &[("google_client_id", "a"), ("google_client_secret", "b")],
    );
    drive(
        ui_with(ready.clone(), ManagerAccountsView::default()),
        |rt, host| {
            pick(rt, &AccountMenu::Add, "calendar_google");
            assert!(rt.ui.accounts.step.is_none());
            assert_eq!(host.borrow().commands.len(), 1);
        },
    );
    // 上一次登入失敗：回到輸入步驟修正
    let failed = ManagerAccountsView {
        notice: Some(ManagerAccountNotice {
            id: 1,
            package: TIME.to_string(),
            failed_service: Some("calendar_google".to_string()),
            text: "失敗".to_string(),
        }),
        ..ManagerAccountsView::default()
    };
    drive(ui_with(ready, failed), |rt, host| {
        pick(rt, &AccountMenu::Add, "calendar_google");
        assert!(rt.ui.accounts.step.is_some());
        assert_eq!(host.borrow().commands.len(), 0);
    });
}

#[test]
fn dismissing_the_step_saves_nothing() {
    let ui = ui_with(entry(FOCUS, &[]), ManagerAccountsView::default());
    drive(ui, |rt, host| {
        pick(rt, &AccountMenu::Add, "todo_apple");
        type_step(rt, "someone");
        rt.cancel_inline_edit(w());
        assert!(rt.ui.accounts.step.is_none() && rt.ui.inline_edit.is_none());
        assert!(host.borrow().live.is_empty() && host.borrow().commands.is_empty());
        assert_eq!(
            rt.ui.widgets[0]
                .config_values
                .get("apple_id")
                .map(String::as_str),
            Some("")
        );
    });
}

#[test]
fn feeds_are_validated_added_and_removed() {
    let ui = ui_with(entry(TIME, &[]), ManagerAccountsView::default());
    drive(ui, |rt, host| {
        pick(rt, &AccountMenu::Add, FEED_ITEM);
        for bad in ["", "not a url", "file:///c:/x.ics"] {
            type_step(rt, bad);
            rt.handle_account_click(w(), 0, AccountHit::StepContinue);
            let step = rt.ui.accounts.step.as_ref().expect("still open");
            assert!(step.message().is_some(), "{bad}");
            assert_eq!(host.borrow().live.len(), 0);
        }
        type_step(rt, SECRET_URL);
        rt.submit_step_field(w());
        assert!(rt.ui.accounts.step.is_none());
        assert_eq!(
            host.borrow().live.last().expect("live")["ics_url"],
            SECRET_URL
        );
        assert_eq!(host.borrow().commands[0].action, ManagerAccountAction::Sync);
        // 重複的網址
        pick(rt, &AccountMenu::Add, FEED_ITEM);
        type_step(rt, SECRET_URL);
        rt.submit_step_field(w());
        assert!(rt.ui.accounts.step.is_some());
        rt.close_account_step(w());
        // 移除要先確認
        pick(rt, &AccountMenu::Row(AccountRow::Feed(0)), ITEM_SIGN_OUT);
        let confirm = rt.ui.accounts.confirm.clone().expect("confirm");
        assert_eq!(confirm.title, "要移除 calendar.google.com 嗎？");
        rt.close_account_confirm(w(), false);
        assert_eq!(rt.ui.widgets[0].config_values["ics_url"], SECRET_URL);
        pick(rt, &AccountMenu::Row(AccountRow::Feed(0)), ITEM_SIGN_OUT);
        rt.close_account_confirm(w(), true);
        assert_eq!(rt.ui.widgets[0].config_values["ics_url"], "");
    });
}

#[test]
fn signing_out_asks_once_and_says_every_card_is_affected() {
    let ui = ui_with(entry(AI, &[]), view(AI, &[("claude", S::Linked)]));
    drive(ui, |rt, host| {
        pick(rt, &service_row("claude"), ITEM_SIGN_OUT);
        let confirm = rt.ui.accounts.confirm.clone().expect("confirm");
        assert_eq!(confirm.title, "要登出 Claude 嗎？");
        assert!(confirm.body.contains("所有") && confirm.body.contains("卡片"));
        assert_eq!(host.borrow().commands.len(), 0);
        rt.handle_account_click(w(), 0, AccountHit::Confirm(false));
        assert_eq!(host.borrow().commands.len(), 0);
        pick(rt, &service_row("claude"), ITEM_SIGN_OUT);
        rt.handle_account_click(w(), 0, AccountHit::Confirm(true));
        assert!(!rt.ui.accounts.sheet_open());
        let host = host.borrow();
        assert_eq!(host.commands[0].action, ManagerAccountAction::SignOut);
        assert_eq!(host.commands[0].service.as_deref(), Some("claude"));
    });
}

#[test]
fn show_on_card_flips_the_existing_setting() {
    for (service, key) in [
        ("codex", "show_codex"),
        ("claude", "show_claude"),
        ("gemini", "show_gemini"),
        ("openrouter", "show_openrouter"),
    ] {
        let ui = ui_with(
            entry(AI, &[(key, "true")]),
            view(AI, &[(service, S::Linked)]),
        );
        drive(ui, |rt, host| {
            pick(rt, &service_row(service), ITEM_SHOW);
            assert_eq!(host.borrow().live.last().expect("live")[key], "false");
            pick(rt, &service_row(service), ITEM_SHOW);
            assert_eq!(host.borrow().live.last().expect("live")[key], "true");
            assert_eq!(host.borrow().commands.len(), 0);
        });
    }
}

#[test]
fn cancel_sync_and_reconnect_are_sent_to_the_host() {
    let v = view(TIME, &[("calendar_google", S::WaitingBrowser)]);
    drive(ui_with(entry(TIME, &[]), v), |rt, host| {
        let cancel = AccountHit::Cancel("calendar_google".to_string());
        let id = HitId::Account(0, cancel.clone());
        assert!(rt.ui.hits.iter().any(|z| z.id == id));
        rt.handle_account_click(w(), 0, cancel);
        pick(rt, &service_row("calendar_google"), ITEM_SYNC);
        let actions: Vec<_> = host.borrow().commands.iter().map(|c| c.action).collect();
        assert_eq!(
            actions,
            [ManagerAccountAction::Cancel, ManagerAccountAction::Sync]
        );
    });
    // 不能取消的登入不顯示「取消」
    let v = view(AI, &[("claude", S::WaitingBrowser)]);
    drive(ui_with(entry(AI, &[]), v), |rt, _| {
        assert!(
            !rt.ui
                .hits
                .iter()
                .any(|z| matches!(z.id, HitId::Account(_, AccountHit::Cancel(_))))
        );
    });
}

#[test]
fn status_changes_arrive_while_the_page_is_open() {
    let ui = ui_with(entry(AI, &[]), ManagerAccountsView::default());
    drive(ui, |rt, host| {
        assert!(!rt.poll_accounts(w()));
        let mut waiting = view(AI, &[("claude", S::WaitingBrowser)]);
        waiting.signing_in = vec![AI.to_string()];
        host.borrow_mut().answer = Some((1, waiting));
        assert!(rt.poll_accounts(w()));
        assert!(rt.ui.accounts.busy());
        // 版本沒變：不重繪
        assert!(!rt.poll_accounts(w()));
        // 選單開著時改變：內容跟著更新
        rt.handle_account_click(w(), 0, AccountHit::Add);
        let add = &rt.ui.menu.as_ref().expect("menu").entries;
        assert!(item(add, "codex").disabled);
        host.borrow_mut().answer = Some((2, view(AI, &[("claude", S::Linked)])));
        assert!(rt.poll_accounts(w()));
        let add = &rt.ui.menu.as_ref().expect("menu").entries;
        assert!(!item(add, "codex").disabled);
        assert!(!rt.ui.accounts.busy());
        // 換頁重建輸入後仍保留狀態
        rt.ui.accounts.leave_page();
        assert_eq!(rt.ui.accounts.view.statuses.len(), 1);
    });
}

// ── 無障礙 ───────────────────────────────────────────────────────────────────

#[test]
fn names_say_the_account_and_state_without_secrets() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    let e = entry(
        TIME,
        &[
            ("ics_url", SECRET_URL),
            ("google_client_id", "my-client-id"),
            ("google_client_secret", "my-secret"),
        ],
    );
    let mut ui = ui_with(e, view(TIME, &[("calendar_google", S::Failed)]));
    paint_offscreen(&gpu, &mut ui);
    let all = names(&ui);
    for name in [
        "Google 日曆，更新失敗",
        "Google 日曆：更多動作",
        "calendar.google.com，已連結",
        "calendar.google.com：更多動作",
        "新增帳號",
    ] {
        assert!(all.iter().any(|n| n == name), "{name}: {all:?}");
    }
    let everything = format!("{:?}", a11y::collect_items(&ui));
    for secret in ["private-abc", "example.com", "my-secret", "my-client-id"] {
        assert!(!everything.contains(secret), "{secret}");
    }
}

#[test]
fn nothing_linked_is_one_line_and_one_button() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    for package in [AI, TIME, FOCUS] {
        let mut ui = ui_with(entry(package, &[]), ManagerAccountsView::default());
        paint_offscreen(&gpu, &mut ui);
        let hits: Vec<_> = ui
            .hits
            .iter()
            .filter(|z| matches!(z.id, HitId::Account(..)))
            .collect();
        assert_eq!(hits.len(), 1, "{package}");
        assert_eq!(hits[0].id, HitId::Account(0, AccountHit::Add));
        assert!(names(&ui).iter().any(|n| n == "請登入帳號"), "{package}");
    }
}

#[test]
fn keyboard_goes_down_the_list_and_stays_inside_the_sheet() {
    let v = view(
        FOCUS,
        &[("todo_google", S::Linked), ("todo_apple", S::Linked)],
    );
    drive(ui_with(entry(FOCUS, &[]), v), |rt, _| {
        let order: Vec<String> = a11y::collect_items(&rt.ui)
            .into_iter()
            .map(|c| c.key)
            .filter(|k| {
                k.starts_with("w0:account:") && (k.ends_with(":more") || k.ends_with(":add"))
            })
            .collect();
        assert_eq!(
            order,
            [
                "w0:account:todo_google:more",
                "w0:account:todo_apple:more",
                "w0:account:add"
            ]
        );
        pick(rt, &service_row("todo_apple"), ITEM_SIGN_OUT);
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        paint_offscreen(&gpu, &mut rt.ui);
        assert!(
            rt.ui
                .hits
                .iter()
                .all(|z| matches!(z.id, HitId::Account(_, AccountHit::Confirm(_))))
        );
        // Esc 關閉工作表，不登出
        rt.handle_nav_key(w(), NavKey::Escape, false);
        assert!(!rt.ui.accounts.sheet_open() && !rt.done);
    });
}
