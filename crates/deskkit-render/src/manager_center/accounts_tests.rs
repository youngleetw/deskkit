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
                ..ManagerAccountStatus::default()
            })
            .collect(),
        offers: account_services::groups()
            .iter()
            .map(|g| ManagerAccountOffers {
                instance_key: g.package.to_string(),
                services: g
                    .services
                    .iter()
                    .filter(|s| s.sign_in)
                    .map(|s| s.id.to_string())
                    .collect(),
            })
            .collect(),
        ..ManagerAccountsView::default()
    }
}

/// 沒有連結任何帳號，全部服務都可以登入。
fn nothing_linked() -> ManagerAccountsView {
    view("", &[])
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
        assert_eq!(rows(&nothing_linked(), group, &e), []);
        for (state, text) in [
            (S::Linked, "已連結"),
            (S::Connecting, "連線中…"),
            (S::WaitingBrowser, "請在瀏覽器完成登入"),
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
        ..nothing_linked()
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
    // 知道行事曆名稱時以名稱為標題，主機放第二行
    v.feed_names = vec![(ics_sources::fingerprint(SECRET_URL), "工作".to_string())];
    let models = rows(&v, group, &e);
    assert_eq!(models[0].name, "工作");
    assert_eq!(models[0].detail.as_deref(), Some("calendar.google.com"));
    assert!(models[1].detail.is_none());
    assert_eq!(models[2].name, "calendar.google.com");
    let confirm = build_confirm(&v, &e, group, &AccountRow::Feed(0)).expect("confirm");
    assert_eq!(confirm.title, "要移除 工作 嗎？");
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
    let with_notice = ["立即更新", "顯示在卡片上", "關於這個登入…", "—", "登出"];
    assert_eq!(labels(&codex), with_notice);
    let plain = view(AI, &[("openrouter", S::Linked)]);
    let plain = row_entries(&plain, group, &e, &AccountRow::Service("openrouter".into()));
    assert_eq!(labels(&plain), ["立即更新", "顯示在卡片上", "—", "登出"]);
    let show = item(&codex, ITEM_SHOW);
    assert!(show.toggle && show.checked);
    assert!(item(&codex, ITEM_SIGN_OUT).destructive);
    let claude = row_entries(&v, group, &e, &AccountRow::Service("claude".into()));
    assert_eq!(
        labels(&claude),
        ["重新登入", "顯示在卡片上", "關於這個登入…", "—", "登出"]
    );
    assert!(!item(&claude, ITEM_SHOW).checked);
    // 沒有顯示在卡片上的帳號不會抓資料
    let hidden = view(AI, &[("claude", S::Linked)]);
    let hidden = row_entries(&hidden, group, &e, &AccountRow::Service("claude".into()));
    assert!(item(&hidden, ITEM_SYNC).disabled);

    let e = entry(FOCUS, &[]);
    let group = group_of(&e).expect("group");
    for state in [S::Linked, S::Failed, S::NeedsSignIn] {
        // iCloud 不能再登入：只能更新或中斷連結，也不會出現在新增選單
        let v = view(FOCUS, &[("todo_apple", state)]);
        assert_eq!(rows(&v, group, &e).len(), 1);
        let apple = row_entries(&v, group, &e, &AccountRow::Service("todo_apple".into()));
        assert_eq!(labels(&apple), ["立即更新", "—", "中斷連結"]);
    }
    assert_eq!(
        labels(&add_entries(&nothing_linked(), group, &e)),
        ["Google 工作", "Microsoft To Do"]
    );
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
    assert!(group_of(&official(TIME, &[("mode", "calendar")])).is_some());
    assert!(group_of(&official(TIME, &[("mode", "clock")])).is_none());
    // 待辦只有一種內容，帳號一直都在
    assert!(group_of(&official(FOCUS, &[])).is_some());
}

// ── 操作 ─────────────────────────────────────────────────────────────────────

#[test]
fn picking_a_service_signs_in_at_once_and_shows_it_on_the_card() {
    let ui = ui_with(entry(AI, &[("show_openrouter", "false")]), nothing_linked());
    drive(ui, |rt, host| {
        rt.handle_account_click(w(), 0, AccountHit::Add);
        assert!(rt.ui.accounts.step.is_some());
        // 指令選單從第一項開始：打開後直接按 Enter 不會動到有勾選的開關
        rt.ui.accounts.view = view(AI, &[("codex", S::Linked)]);
        rt.handle_account_click(
            w(),
            0,
            AccountHit::More(AccountRow::Service("codex".into())),
        );
        assert_eq!(rt.ui.menu.as_ref().expect("menu").highlighted, Some(0));
        rt.handle_account_click(w(), 0, AccountHit::Pick("openrouter".to_string()));
        let host = host.borrow();
        assert_eq!(host.commands.len(), 1);
        assert_eq!(host.commands[0].action, sign_in(false));
        assert_eq!(host.commands[0].service.as_deref(), Some("openrouter"));
        assert_eq!(host.commands[0].package, AI);
        assert_eq!(host.live.last().expect("live")["show_openrouter"], "true");
        assert!(rt.ui.accounts.step.is_none() && !rt.ui.accounts.sheet_open());
    });
}

fn sign_in(notice_accepted: bool) -> ManagerAccountAction {
    ManagerAccountAction::SignIn { notice_accepted }
}

/// 除了訂閱網址，沒有任何項目會開啟輸入欄；選了服務就直接請宿主開啟瀏覽器。
#[test]
fn no_service_ever_opens_a_form() {
    for package in [AI, TIME, FOCUS] {
        let listed = group_of(&entry(package, &[])).expect("group").services;
        let browser = listed.iter().filter(|s| s.sign_in && s.key.is_none());
        for AccountService { id, untested, .. } in browser {
            let service = id;
            // 上一次失敗過也一樣
            let mut v = nothing_linked();
            v.notice = Some(ManagerAccountNotice {
                id: 1,
                package: package.to_string(),
                failed_service: Some((*service).to_string()),
                text: "失敗".to_string(),
            });
            drive(ui_with(entry(package, &[]), v), |rt, host| {
                pick(rt, &AccountMenu::Add, service);
                let risky = rt.ui.accounts.sheet_open();
                let notice = account_services::notice_for(service).is_some();
                assert_eq!(risky, notice || *untested);
                assert!(rt.ui.accounts.step.is_none() && rt.ui.inline_edit.is_none());
                if risky {
                    assert_eq!(host.borrow().commands.len(), 0);
                    rt.handle_account_click(w(), 0, AccountHit::Confirm(true));
                    assert!(rt.ui.accounts.step.is_none() && rt.ui.inline_edit.is_none());
                }
                let host = host.borrow();
                assert_eq!(host.commands.len(), 1);
                assert_eq!(host.commands[0].action, sign_in(risky));
                assert_eq!(host.commands[0].service.as_deref(), Some(*service));
            });
        }
    }
    // 設定頁的其他區塊也沒有憑證欄位
    for package in [TIME, FOCUS] {
        let mut ui = ui_with(entry(package, &[]), nothing_linked());
        ui.advanced_open.insert(package.to_string());
        paint_offscreen(&SharedGpuDevice::new_warp().expect("WARP device"), &mut ui);
        for name in names(&ui) {
            for word in ["用戶端", "密鑰", "密碼", "Apple ID", "應用程式 ID"] {
                assert!(!name.contains(word), "{package}: {name}");
            }
        }
    }
}

#[test]
fn services_without_a_client_are_hidden() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    let mut v = ManagerAccountsView::default();
    let time = entry(TIME, &[]);
    let group = group_of(&time).expect("group");
    assert_eq!(labels(&add_entries(&v, group, &time)), ["行事曆訂閱網址…"]);
    // 這個實例存過自己的用戶端：只有它看得到；沒有列出的實例比照套件
    v.offers = vec![
        ManagerAccountOffers {
            instance_key: "com.deskkit.time#2".to_string(),
            services: vec!["calendar_google".to_string()],
        },
        ManagerAccountOffers {
            instance_key: TIME.to_string(),
            services: Vec::new(),
        },
    ];
    let mut second = time.clone();
    second.instance_key = "com.deskkit.time#2".to_string();
    assert!(v.offers_sign_in(&second, "calendar_google"));
    assert!(!v.offers_sign_in(&time, "calendar_google"));
    second.instance_key = "com.deskkit.time#3".to_string();
    assert!(!v.offers_sign_in(&second, "calendar_google"));
    // 待辦沒有任何可以新增的帳號：整個區塊不出現，不留下沒有作用的按鈕
    let mut ui = ui_with(entry(FOCUS, &[]), ManagerAccountsView::default());
    paint_offscreen(&gpu, &mut ui);
    assert!(!ui.hits.iter().any(|z| matches!(z.id, HitId::Account(..))));
    assert!(!names(&ui).iter().any(|n| n == "請登入帳號"));
    // 需要重新登入但這個版本不能登入：不顯示「重新登入」
    v.statuses = view(TIME, &[("calendar_google", S::NeedsSignIn)]).statuses;
    let menu = row_entries(
        &v,
        group,
        &time,
        &AccountRow::Service("calendar_google".into()),
    );
    assert_eq!(labels(&menu), ["立即更新", "—", "中斷連結"]);
}

#[test]
fn risky_sign_ins_show_the_notice_every_time_and_cancel_starts_nothing() {
    for (service, company) in [("claude", "Anthropic"), ("gemini", "Google")] {
        drive(ui_with(entry(AI, &[]), nothing_linked()), |rt, host| {
            for _ in 0..2 {
                pick(rt, &AccountMenu::Add, service);
                let sheet = rt.ui.accounts.confirm.clone().expect("notice");
                assert_eq!(sheet.title, "登入前請先了解");
                assert!(sheet.body.starts_with(company) && sheet.body.contains("由你自行決定"));
                assert!(sheet.body.contains("加密保存在這台電腦"));
                // 預設按鈕是「取消」；按 Esc 也是取消
                assert_eq!(
                    a11y::hit_key(&HitId::Account(0, AccountHit::Confirm(false))),
                    confirm_key(false)
                );
                rt.handle_nav_key(w(), NavKey::Escape, false);
                assert!(!rt.ui.accounts.sheet_open() && !rt.done);
                pick(rt, &AccountMenu::Add, service);
                rt.handle_account_click(w(), 0, AccountHit::Confirm(false));
                assert!(!rt.ui.accounts.sheet_open());
            }
            assert!(host.borrow().commands.is_empty() && host.borrow().live.is_empty());
            pick(rt, &AccountMenu::Add, service);
            rt.handle_account_click(w(), 0, AccountHit::Confirm(true));
            assert_eq!(host.borrow().commands[0].action, sign_in(true));
            // 重新登入也一樣，不記住上次的選擇；取消後焦點回到按下的那一個
            rt.ui.accounts.view = view(AI, &[(service, S::NeedsSignIn)]);
            pick(rt, &service_row(service), ITEM_SIGN_IN);
            assert!(rt.ui.accounts.sheet_open());
            rt.handle_account_click(w(), 0, AccountHit::Confirm(false));
            let button = AccountHit::SignIn(service.to_string());
            rt.handle_account_click(w(), 0, button.clone());
            assert!(rt.ui.accounts.sheet_open());
            assert_eq!(host.borrow().commands.len(), 1);
            rt.handle_account_click(w(), 0, AccountHit::Confirm(false));
            assert_eq!(
                rt.ui.focus.current.as_ref(),
                Some(&a11y::hit_key(&HitId::Account(0, button)))
            );
            // 立即更新不需要說明
            rt.ui.accounts.view = view(AI, &[(service, S::Linked)]);
            pick(rt, &service_row(service), ITEM_SYNC);
            assert!(!rt.ui.accounts.sheet_open());
            assert_eq!(host.borrow().commands[1].action, ManagerAccountAction::Sync);
        });
    }
}

#[test]
fn an_existing_sign_in_can_show_the_same_text_without_doing_anything() {
    let v = view(AI, &[("claude", S::Linked), ("codex", S::Linked)]);
    drive(ui_with(entry(AI, &[]), v), |rt, host| {
        pick(rt, &service_row("claude"), ITEM_ABOUT);
        let sheet = rt.ui.accounts.confirm.clone().expect("about");
        assert_eq!(
            Some(sheet.body.as_str()),
            account_services::notice_for("claude")
        );
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        paint_offscreen(&gpu, &mut rt.ui);
        let buttons: Vec<String> = a11y::collect_items(&rt.ui)
            .into_iter()
            .filter(|i| i.key.starts_with("account-sheet:") && !i.key.ends_with("title"))
            .map(|i| i.name)
            .collect();
        assert_eq!(buttons, ["關閉"]);
        rt.handle_account_click(w(), 0, AccountHit::Confirm(true));
        assert!(!rt.ui.accounts.sheet_open());
        assert_eq!(host.borrow().commands.len(), 0);
    });
}

/// 卡片上的登入與「新增帳號」按鈕：宿主要求開啟這一頁。
#[test]
fn a_request_from_the_card_shows_the_notice_or_the_menu_once() {
    let mut ui = ui_with(entry(AI, &[]), nothing_linked());
    ui.active_tab = super::super::MANAGER_TAB_APPEARANCE;
    drive(ui, |rt, host| {
        let page = |id, service: Option<&str>| {
            let mut v = nothing_linked();
            v.page = Some(ManagerAccountPage {
                id,
                instance_key: AI.to_string(),
                service: service.map(str::to_string),
            });
            Some((id, v))
        };
        host.borrow_mut().answer = page(1, Some("claude"));
        assert!(rt.poll_accounts(w()));
        assert_eq!(rt.ui.active_tab, MANAGER_FIRST_WIDGET_TAB);
        assert!(rt.ui.accounts.sheet_open());
        assert_eq!(host.borrow().commands.len(), 0);
        rt.close_account_confirm(w(), false);
        // 同一個要求只處理一次
        assert!(!rt.poll_accounts(w()));
        assert!(!rt.ui.accounts.sheet_open());
        host.borrow_mut().answer = page(2, None);
        assert!(rt.poll_accounts(w()));
        let step = rt.ui.accounts.step.as_ref().expect("list");
        assert_eq!(step.kind, StepKind::Find);
        assert!(!rt.ui.accounts.sheet_open());
        assert_eq!(host.borrow().commands.len(), 0);
    });
}

#[test]
fn disconnecting_icloud_clears_the_saved_login() {
    let e = entry(
        FOCUS,
        &[("apple_id", "someone"), ("apple_app_password", "secret")],
    );
    let v = view(FOCUS, &[("todo_apple", S::Linked)]);
    drive(ui_with(e, v), |rt, host| {
        pick(rt, &service_row("todo_apple"), ITEM_SIGN_OUT);
        rt.handle_account_click(w(), 0, AccountHit::Confirm(false));
        assert_eq!(rt.ui.widgets[0].config_values["apple_id"], "someone");
        pick(rt, &service_row("todo_apple"), ITEM_SIGN_OUT);
        rt.handle_account_click(w(), 0, AccountHit::Confirm(true));
        let host = host.borrow();
        assert_eq!(host.commands[0].action, ManagerAccountAction::SignOut);
        let live = host.live.last().expect("live");
        assert!(live["apple_id"].is_empty() && live["apple_app_password"].is_empty());
    });
}

#[test]
fn dismissing_the_feed_step_saves_nothing() {
    drive(ui_with(entry(TIME, &[]), nothing_linked()), |rt, host| {
        pick(rt, &AccountMenu::Add, FEED_ITEM);
        type_step(rt, SECRET_URL);
        rt.cancel_inline_edit(w());
        assert!(rt.ui.accounts.step.is_none() && rt.ui.inline_edit.is_none());
        assert!(host.borrow().live.is_empty() && host.borrow().commands.is_empty());
    });
}

#[test]
fn feeds_are_validated_added_and_removed() {
    let ui = ui_with(entry(TIME, &[]), nothing_linked());
    drive(ui, |rt, host| {
        pick(rt, &AccountMenu::Add, FEED_ITEM);
        for bad in ["", "not a url", "file:///c:/x.ics"] {
            type_step(rt, bad);
            rt.handle_account_click(w(), 0, AccountHit::FeedAdd);
            let step = rt.ui.accounts.step.as_ref().expect("still open");
            assert!(step.message.is_some(), "{bad}");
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
    // AI 帳號也一樣，而且等待中的那一列只有「取消」
    let v = view(AI, &[("claude", S::WaitingBrowser)]);
    drive(ui_with(entry(AI, &[]), v), |rt, _| {
        let on_row = |z: &&HitZone| {
            matches!(
                &z.id,
                HitId::Account(_, AccountHit::Cancel(_) | AccountHit::More(_))
            )
        };
        let hits: Vec<_> = rt.ui.hits.iter().filter(on_row).collect();
        assert_eq!(hits.len(), 1);
        assert!(matches!(
            hits[0].id,
            HitId::Account(_, AccountHit::Cancel(_))
        ));
    });
}

/// 登入過期的列直接有「重新登入」；不能登入的版本、進行中的登入與正常的列沒有。
#[test]
fn an_expired_row_offers_to_sign_in_again() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    let sign_ins = |ui: &ManagerUiState| {
        ui.hits
            .iter()
            .filter(|z| matches!(z.id, HitId::Account(_, AccountHit::SignIn(_))))
            .count()
    };
    for (package, service) in [
        (AI, "openrouter"),
        (TIME, "calendar_google"),
        (FOCUS, "todo_microsoft"),
    ] {
        let v = view(package, &[(service, S::NeedsSignIn)]);
        let mut ui = ui_with(entry(package, &[]), v.clone());
        paint_offscreen(&gpu, &mut ui);
        assert_eq!(sign_ins(&ui), 1, "{package}");
        // 按鍵順序：先「重新登入」，再「更多動作」
        let said = names(&ui);
        let at = |start: &str| said.iter().position(|n| n.starts_with(start));
        let more = said.iter().position(|n| n.ends_with("：更多動作"));
        assert!(at("重新登入 ").expect("button") < more.expect("more"));

        for state in [S::Linked, S::Failed, S::WaitingBrowser] {
            let mut ui = ui_with(entry(package, &[]), view(package, &[(service, state)]));
            paint_offscreen(&gpu, &mut ui);
            assert_eq!(sign_ins(&ui), 0, "{package} {state:?}");
        }
        let mut no_client = v.clone();
        no_client.offers.clear();
        let mut ui = ui_with(entry(package, &[]), no_client);
        paint_offscreen(&gpu, &mut ui);
        assert_eq!(sign_ins(&ui), 0);

        let button = AccountHit::SignIn(service.to_string());
        drive(ui_with(entry(package, &[]), v), |rt, host| {
            rt.handle_account_click(w(), 0, button.clone());
            assert_eq!(host.borrow().commands[0].action, sign_in(false));
            // 登入進行中再按不會重複送出
            rt.ui.accounts.view.signing_in = vec![package.to_string()];
            rt.handle_account_click(w(), 0, button.clone());
            assert_eq!(host.borrow().commands.len(), 1);
        });
    }
}

#[test]
fn a_device_code_can_be_read_and_copied_but_not_typed() {
    let mut v = view(AI, &[("codex", S::WaitingBrowser), ("claude", S::Linked)]);
    let code = |prefilled| {
        Some(account_services::DeviceCode {
            text: "WDJB-MJHT".to_string(),
            prefilled,
        })
    };
    for status in &mut v.statuses {
        status.code = code(false);
    }
    drive(ui_with(entry(AI, &[]), v), |rt, host| {
        let all = names(&rt.ui);
        for name in [
            "ChatGPT / Codex，請在瀏覽器輸入代碼 WDJB-MJHT",
            "複製代碼",
            "取消登入 ChatGPT / Codex",
            // 已經完成登入的帳號不再顯示代碼
            "Claude，已連結",
        ] {
            assert!(all.iter().any(|n| n == name), "{name}: {all:?}");
        }
        rt.handle_account_click(w(), 0, AccountHit::CopyCode("codex".to_string()));
        assert_eq!(
            host.borrow().commands[0].action,
            ManagerAccountAction::CopyCode
        );
        assert!(rt.ui.inline_edit.is_none());
    });
    // 網頁已經填好代碼：只要核對
    let mut v = view(AI, &[("kimi", S::WaitingBrowser)]);
    v.statuses[0].code = code(true);
    drive(ui_with(entry(AI, &[]), v), |rt, _| {
        let all = names(&rt.ui);
        let wanted = "Kimi Code，請在瀏覽器確認代碼 WDJB-MJHT";
        assert!(all.iter().any(|n| n == wanted), "{all:?}");
    });
}

/// 「預設顯示的服務」：少於兩個已連結時不列出；列出的選項都能登入或已經連結。
#[test]
fn the_service_picker_lists_only_usable_services() {
    let widget = entry(AI, &[]);
    let field = widget
        .manifest
        .config
        .iter()
        .find(|f| f.key == "active_provider")
        .cloned()
        .expect("picker");
    let listed = |v: ManagerAccountsView| -> Option<Vec<String>> {
        let ui = ui_with(widget.clone(), v);
        let shown = super::super::visible_form(&ui, &widget)
            .basic
            .iter()
            .any(|s| s.fields.iter().any(|f| f.key == field.key));
        let options = service_options(&ui, &widget, &field)?;
        assert_eq!(shown, options.len() > 1);
        let menu = super::super::config_choice_menu(&ui, 0, &field.key);
        assert_eq!(menu.map_or(0, |m| m.entries.len()), options.len());
        Some(
            options
                .into_iter()
                .map(|i| field.options[i].value.clone())
                .collect(),
        )
    };
    assert_eq!(listed(nothing_linked()), Some(Vec::new()));
    assert_eq!(listed(view(AI, &[("codex", S::Linked)])), Some(Vec::new()));
    let mut v = view(AI, &[("claude", S::Failed), ("poe", S::Linked)]);
    v.offers = vec![ManagerAccountOffers {
        instance_key: AI.to_string(),
        services: vec!["codex".to_string(), "claude".to_string()],
    }];
    // Poe 在這個版本不能登入，但已經連結
    let expected = ["codex", "claude", "poe"].map(str::to_string);
    assert_eq!(listed(v), Some(expected.to_vec()));
    // 其他選項設定不受影響
    let plain = widget
        .manifest
        .config
        .iter()
        .find(|f| f.key == "metric_mode");
    let ui = ui_with(widget.clone(), nothing_linked());
    assert_eq!(service_options(&ui, &widget, plain.expect("mode")), None);
}

/// 服務變多時選單可以捲動，方向鍵走得到最後一項。
#[test]
fn a_long_service_menu_scrolls_to_the_last_item() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    let mut ui = ui_with(entry(AI, &[]), nothing_linked());
    ui.window_width_dip = 740.0;
    ui.window_height_dip = 480.0;
    paint_offscreen(&gpu, &mut ui);
    let mut menu = build_menu(&ui, 0, &AccountMenu::Add).expect("menu");
    menu.entries.truncate(12);
    for n in menu.entries.len()..16 {
        menu.entries.push(MenuEntry::Item(MenuItem {
            icon: Some("spark"),
            ..MenuItem::new(format!("s{n}"), format!("服務 {n}"))
        }));
    }
    menu.anim.snap();
    ui.menu = Some(menu);
    ui.sync_menu_focus();
    drive(ui, |rt, _| {
        rt.handle_nav_key(w(), NavKey::End, false);
        paint_offscreen(&gpu, &mut rt.ui);
        assert_eq!(rt.ui.menu.as_ref().expect("menu").highlighted, Some(15));
        let last = a11y::collect_items(&rt.ui)
            .into_iter()
            .find(|i| i.name == "服務 15")
            .expect("last item");
        assert!(last.rect.bottom <= rt.ui.window_height_dip && last.rect.top >= 0.0);
    });
}

#[test]
fn status_changes_arrive_while_the_page_is_open() {
    let ui = ui_with(entry(AI, &[]), nothing_linked());
    drive(ui, |rt, host| {
        assert!(!rt.poll_accounts(w()));
        let mut waiting = view(AI, &[("claude", S::WaitingBrowser)]);
        waiting.signing_in = vec![AI.to_string()];
        host.borrow_mut().answer = Some((1, waiting));
        assert!(rt.poll_accounts(w()));
        assert!(rt.ui.accounts.busy());
        // 版本沒變：不重繪
        assert!(!rt.poll_accounts(w()));
        // 清單開著時改變：內容跟著更新，清單不會收起
        rt.handle_account_click(w(), 0, AccountHit::Add);
        host.borrow_mut().answer = Some((2, view(AI, &[("claude", S::Linked)])));
        assert!(rt.poll_accounts(w()));
        assert!(rt.ui.accounts.step.is_some());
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
    ui.accounts.view.feed_names = vec![(ics_sources::fingerprint(SECRET_URL), "工作".to_string())];
    paint_offscreen(&gpu, &mut ui);
    assert!(names(&ui).contains(&"工作，calendar.google.com，已連結".to_string()));
    assert!(names(&ui).contains(&"工作：更多動作".to_string()));
    ui.accounts.view.feed_names.clear();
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
        let mut ui = ui_with(entry(package, &[]), nothing_linked());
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

/// 等待瀏覽器：一開始就有「取消」與「重新開啟登入頁」，提示改變時按鈕與下面的內容都不移動；
/// 這時可以直接開始別的登入。
#[test]
fn a_waiting_sign_in_can_be_reopened_and_nothing_moves() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    for code in [None, Some("WDJB-MJHT")] {
        let mut places = Vec::new();
        for wait in ManagerSignInWait::ALL {
            let mut v = view(AI, &[("claude", S::WaitingBrowser)]);
            v.signing_in = vec![AI.to_string()];
            v.statuses[0].wait = Some(wait);
            v.statuses[0].code = code.map(|text| DeviceCode {
                text: text.to_string(),
                prefilled: true,
            });
            let mut ui = ui_with(entry(AI, &[]), v);
            ui.window_width_dip = 740.0;
            ui.window_height_dip = 480.0;
            paint_offscreen(&gpu, &mut ui);
            assert!(names(&ui).iter().any(|n| n == wait.hint()));
            let zones: Vec<(HitId, [f32; 4])> = ui
                .hits
                .iter()
                .filter(|z| matches!(z.id, HitId::Account(..)))
                .map(|z| {
                    let r = z.rect;
                    (z.id.clone(), [r.left, r.top, r.right, r.bottom])
                })
                .collect();
            assert_eq!(zones.len(), if code.is_some() { 4 } else { 3 });
            // 說明不會壓到按鈕
            let hint = ui.info_zones.iter().find(|z| z.name == wait.hint());
            let hint = hint.expect("hint").rect;
            assert!(zones.iter().all(|(id, r)| {
                matches!(id, HitId::Account(_, AccountHit::Add)) || r[0] >= hint.right
            }));
            assert!(hint.right - hint.left >= 120.0);
            places.push(zones);
        }
        assert!(places.windows(2).all(|p| p[0] == p[1]));
    }
    let mut v = view(AI, &[("claude", S::WaitingBrowser)]);
    v.signing_in = vec![AI.to_string()];
    v.statuses[0].wait = Some(ManagerSignInWait::Slow);
    drive(ui_with(entry(AI, &[]), v), |rt, host| {
        rt.handle_account_click(w(), 0, AccountHit::Reopen("claude".to_string()));
        pick(rt, &AccountMenu::Add, "openrouter");
        let host = host.borrow();
        let sent: Vec<_> = host.commands.iter().map(|c| c.action).collect();
        assert_eq!(sent, [ManagerAccountAction::Reopen, sign_in(false)]);
        let group = group_of(&rt.ui.widgets[0]).expect("group");
        let add = add_entries(&rt.ui.accounts.view, group, &rt.ui.widgets[0]);
        assert!(!item(&add, "codex").disabled);
    });
}

/// 登入成功但讀不到用量：仍是已登入的一列，狀態寫明是用量的問題。
#[test]
fn an_ai_account_without_usage_says_so() {
    let e = entry(AI, &[]);
    let group = group_of(&e).expect("group");
    let failed = rows(&view(AI, &[("codex", S::Failed)]), group, &e);
    assert_eq!(failed[0].status_text(), "用量無法取得");
    let e = entry(TIME, &[]);
    let group = group_of(&e).expect("group");
    let failed = rows(&view(TIME, &[("calendar_google", S::Failed)]), group, &e);
    assert_eq!(failed[0].status_text(), "更新失敗");
}

/// 三個官方程式，只找得到其中幾個。
fn programs(found: &[&str]) -> Vec<ManagerLocalSource> {
    [
        ("codex", "Codex"),
        ("claude", "Claude Code"),
        ("gemini", "agy"),
    ]
    .map(|(service, program)| ManagerLocalSource {
        service: service.to_string(),
        program: program.to_string(),
        found: found.contains(&service),
    })
    .to_vec()
}

fn local_status(service: &str, state: S, need: Option<ManagerLocalNeed>) -> ManagerAccountStatus {
    ManagerAccountStatus {
        package: AI.to_string(),
        service: service.to_string(),
        state,
        local: true,
        need,
        ..ManagerAccountStatus::default()
    }
}

/// 「在這台電腦找到」：每一列最多一個按鈕，狀態不同按鈕就不同；找不到的合成一句。
#[test]
fn official_programs_come_first_with_one_button_each() {
    let e = entry(AI, &[]);
    let group = group_of(&e).expect("group");
    let mut v = ManagerAccountsView {
        local: programs(&["codex", "gemini"]),
        ..nothing_linked()
    };
    let shown = |v: &ManagerAccountsView| {
        let rows = local_rows(v, group);
        rows.iter()
            .map(|m| {
                let label = m.button.as_ref().map(|(_, label)| label.clone());
                (row_key(&m.row), label.unwrap_or_default())
            })
            .collect::<Vec<_>>()
    };
    let row = |id: &str, label: &str| (id.to_string(), label.to_string());
    let found = [row("codex", "顯示用量"), row("gemini", "顯示用量")];
    assert_eq!(shown(&v), found);
    assert_eq!(rows(&v, group, &e).len(), 0);
    assert_eq!(missing_programs(&v, group), ["Claude Code"]);
    let models = local_rows(&v, group);
    assert!(!models[0].has_status() && !has_menu(&models[0], &v, AI));
    // 瀏覽器登入沒有完成：同一列說明可以改用
    v.notice = Some(ManagerAccountNotice {
        id: 1,
        package: AI.to_string(),
        failed_service: Some("gemini".to_string()),
        text: "授權被拒絕或已取消".to_string(),
    });
    let detail = local_rows(&v, group)[1].detail.clone().expect("detail");
    assert!(detail.starts_with("瀏覽器登入沒有完成"));
    for (need, label, status) in [
        (ManagerLocalNeed::SignIn, "在終端機登入", "還沒登入"),
        (ManagerLocalNeed::Return, "我登入好了", "等你登入"),
        (ManagerLocalNeed::Locate, "選擇程式位置…", "找不到程式"),
    ] {
        v.statuses = vec![local_status("claude", S::Failed, Some(need))];
        assert_eq!(shown(&v)[1], row("claude", label));
        let model = &local_rows(&v, group)[1];
        assert_eq!(model.status_text(), status);
        assert!(has_menu(model, &v, AI));
    }
    // 讀取中：說明進行到哪裡，沒有按鈕
    let mut reading = local_status("claude", S::ReadingUsage, None);
    reading.step = Some((2, 3));
    v.statuses = vec![reading];
    assert_eq!(shown(&v)[1], row("claude", ""));
    assert_eq!(local_rows(&v, group)[1].status_text(), "正在確認登入…");
    // 讀到了：數字在第二行；選單沒有登入說明，也不是登出
    let mut done = local_status("claude", S::Linked, None);
    done.detail = Some("來自 Claude Code：每週剩 92%".to_string());
    v.statuses = vec![done];
    let model = local_rows(&v, group)[1].clone();
    assert_eq!(
        model.detail.as_deref(),
        Some("來自 Claude Code：每週剩 92%")
    );
    let row = AccountRow::Service("claude".into());
    let menu = |v: &ManagerAccountsView| labels(&row_entries(v, group, &e, &row));
    assert_eq!(menu(&v), ["立即更新", "顯示在卡片上", "—", "移除"]);
    v.statuses[0].signed_in = true;
    let both = menu(&v);
    assert!(both.contains(&"改回瀏覽器登入".to_string()) && both.contains(&"登出".to_string()));
    v.statuses[0].signed_in = false;
    let confirm = build_confirm(&v, &e, group, &row).expect("confirm");
    assert!(confirm.body.contains("本身的登入不受影響"));
    // 其他小工具沒有這一段
    let time = entry(TIME, &[]);
    assert_eq!(local_rows(&v, group_of(&time).expect("group")).len(), 0);
}

/// 「顯示用量」按一下就開始，沒有風險說明；隱藏的服務重新顯示。
#[test]
fn showing_usage_takes_one_press() {
    let v = ManagerAccountsView {
        local: programs(&["gemini"]),
        ..nothing_linked()
    };
    let e = entry(AI, &[("show_gemini", "false")]);
    drive(ui_with(e, v), |rt, host| {
        let press = |rt: &mut WindowRuntime<'_, '_>, hit| rt.handle_account_click(w(), 0, hit);
        press(rt, AccountHit::UseLocal("gemini".to_string()));
        assert!(rt.ui.accounts.confirm.is_none());
        press(rt, AccountHit::OpenTerminal("gemini".to_string()));
        press(rt, AccountHit::Recheck("gemini".to_string()));
        press(rt, AccountHit::CopyDiagnostics);
        press(rt, AccountHit::PickProgram(None));
        assert!(rt.pending_modal.is_some());
        rt.program_picked(w(), 0, None, None);
        rt.program_picked(w(), 0, None, Some("C:\\x\\agy.exe".into()));
        let host = host.borrow();
        let sent: Vec<_> = host
            .commands
            .iter()
            .map(|c| (c.action, c.service.is_some()))
            .collect();
        assert_eq!(
            sent,
            [
                (ManagerAccountAction::UseLocal, true),
                (ManagerAccountAction::OpenTerminal, true),
                (ManagerAccountAction::Recheck, true),
                (ManagerAccountAction::CopyDiagnostics, false),
                (ManagerAccountAction::PickProgram, false),
            ]
        );
        assert!(host.commands[4].path.is_some());
        assert_eq!(host.live[0]["show_gemini"], "true");
    });
}

/// 失敗的原因寫在那個服務自己的列，不另外多一行；太長或不屬於任何一列時才另外顯示。
#[test]
fn a_reason_is_shown_once_in_its_own_row() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    let zones = |service: Option<&str>, reason: &str| {
        let v = ManagerAccountsView {
            local: programs(&["claude", "gemini"]),
            notice: Some(ManagerAccountNotice {
                id: 1,
                package: AI.to_string(),
                failed_service: service.map(str::to_string),
                text: format!("Google Antigravity：{reason}"),
            }),
            ..nothing_linked()
        };
        let mut ui = ui_with(entry(AI, &[]), v);
        paint_offscreen(&gpu, &mut ui);
        let shown = ui.info_zones.iter().filter(|z| z.name.contains(reason));
        shown
            .map(|z| (z.key.clone(), z.name.clone()))
            .collect::<Vec<_>>()
    };
    let shown = zones(Some("gemini"), "授權被拒絕或已取消");
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(shown[0].0.ends_with("account:gemini"));
    assert!(
        shown[0]
            .1
            .contains("瀏覽器登入沒有完成：授權被拒絕或已取消")
    );
    for (service, reason) in [
        (Some("gemini"), "很長的原因".repeat(30)),
        (None, "原因".into()),
    ] {
        let shown = zones(service, &reason);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(!shown[0].0.ends_with("account:gemini"));
    }
}

/// 從終端機回到視窗：只有等待登入的程式再讀取一次。
#[test]
fn returning_to_the_window_checks_the_sign_in_again() {
    let statuses = vec![
        local_status("claude", S::Failed, Some(ManagerLocalNeed::SignIn)),
        local_status("gemini", S::Failed, Some(ManagerLocalNeed::Return)),
    ];
    let v = ManagerAccountsView {
        statuses,
        local: programs(&["claude", "gemini"]),
        ..nothing_linked()
    };
    drive(ui_with(entry(AI, &[]), v), |rt, host| {
        rt.recheck_local_programs(w());
        let host = host.borrow();
        assert_eq!(host.commands.len(), 1);
        assert_eq!(host.commands[0].service.as_deref(), Some("gemini"));
        assert_eq!(host.commands[0].action, ManagerAccountAction::Recheck);
    });
}

/// 「加入其他服務…」：清單可以搜尋；選了就照原本的方式登入，已連結的不列。
#[test]
fn other_services_are_added_from_a_searchable_list() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    let v = ManagerAccountsView {
        local: programs(&["claude"]),
        ..view(AI, &[("codex", S::Linked)])
    };
    let e = entry(AI, &[]);
    let group = group_of(&e).expect("group");
    let find = |text: &str| -> Vec<&str> {
        find_matches(&v, group, &e, text)
            .iter()
            .map(|s| s.id)
            .collect()
    };
    assert!(!find("").contains(&"codex") && find("").contains(&"claude"));
    assert_eq!(find(" OPENR "), ["openrouter"]);
    assert_eq!(find("agy zzz"), Vec::<&str>::new());
    let mut ui = ui_with(e.clone(), v.clone());
    paint_offscreen(&gpu, &mut ui);
    let picks = |ui: &ManagerUiState| {
        ui.hits
            .iter()
            .filter(|z| matches!(z.id, HitId::Account(_, AccountHit::Pick(_))))
            .count()
    };
    assert_eq!(picks(&ui), 0, "平常不展開");
    drive(ui_with(e, v), |rt, host| {
        rt.handle_account_click(w(), 0, AccountHit::Add);
        assert!(rt.ui.menu.is_none());
        assert_eq!(
            rt.ui
                .inline_edit
                .as_ref()
                .map(|e| (e.key.as_str(), e.sensitive)),
            Some(("account:find", false))
        );
        paint_offscreen(&gpu, &mut rt.ui);
        assert!(picks(&rt.ui) > 5);
        rt.handle_account_click(w(), 0, AccountHit::Pick("openrouter".to_string()));
        assert!(rt.ui.accounts.step.is_none());
        let host = host.borrow();
        assert!(matches!(
            host.commands[0].action,
            ManagerAccountAction::SignIn {
                notice_accepted: false
            }
        ));
    });
}

/// 清單依加入的方式分段；金鑰服務最多人用的在前，其他依名稱；別名也找得到。
#[test]
fn the_list_is_grouped_and_ordered() {
    let v = ManagerAccountsView {
        local: vec![ManagerLocalSource {
            service: "doubao".to_string(),
            program: "arkcli".to_string(),
            found: false,
        }],
        ..nothing_linked()
    };
    let e = entry(AI, &[]);
    let group = group_of(&e).expect("group");
    let found = find_groups(&v, group, &e, "");
    let titles: Vec<&str> = found.iter().map(|(title, _)| *title).collect();
    assert_eq!(titles, ["用瀏覽器登入", "用官方程式讀取", "用 API 金鑰"]);
    let keys: Vec<&str> = found[2].1.iter().map(|s| s.id).collect();
    assert_eq!(keys[..KNOWN.len()], *KNOWN);
    let names: Vec<String> = found[2].1[KNOWN.len()..]
        .iter()
        .map(|s| s.name.to_lowercase())
        .collect();
    assert!(names.is_sorted() && names.len() > 10, "{names:?}");
    let ids = |text: &str| -> Vec<&str> {
        let groups = find_groups(&v, group, &e, text);
        groups.into_iter().flat_map(|g| g.1).map(|s| s.id).collect()
    };
    assert_eq!(ids("深度求索"), ["deepseek"]);
    assert_eq!(ids("豆包"), ["doubao"]);
}

/// 「用 Claude Code 的狀態列更新用量」：先看更動，按了確認才請宿主寫入；取消什麼都不做。
#[test]
fn the_status_line_is_changed_only_after_the_change_was_shown() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    let with = |state, preview: Option<u64>| ManagerAccountsView {
        statuses: vec![local_status("claude", S::Linked, None)],
        local: programs(&["claude"]),
        status_line: ManagerStatusLine {
            state,
            preview: preview.map(|id| ManagerStatusLinePreview {
                id,
                path: r"C:\Users\me\.claude\settings.json".to_string(),
                before: Some("old-line --flag".to_string()),
                helper: "helper".to_string(),
            }),
            ..ManagerStatusLine::default()
        },
        ..nothing_linked()
    };
    // 還沒用 Claude Code 讀取用量：不提
    let mut unused = with(ManagerStatusLineState::Off, None);
    unused.statuses.clear();
    let mut ui = ui_with(entry(AI, &[]), unused);
    paint_offscreen(&gpu, &mut ui);
    assert!(!names(&ui).join("\n").contains(STATUS_LINE_TITLE));

    let off = with(ManagerStatusLineState::Off, None);
    drive(ui_with(entry(AI, &[]), off), |rt, host| {
        let actions = || -> Vec<ManagerAccountAction> {
            host.borrow().commands.iter().map(|c| c.action).collect()
        };
        paint_offscreen(&gpu, &mut rt.ui);
        assert!(names(&rt.ui).join("\n").contains("狀態列更新用量：關閉"));
        for (id, accept) in [(1, false), (2, true)] {
            host.borrow_mut().commands.clear();
            host.borrow_mut().answer = Some((id, with(ManagerStatusLineState::Off, Some(id))));
            rt.handle_account_click(w(), 0, AccountHit::StatusLine);
            assert_eq!(actions(), [ManagerAccountAction::StatusLinePreview]);
            let confirm = rt.ui.accounts.confirm.clone().expect("dialog");
            for wanted in [
                "settings.json",
                "statusLine",
                "old-line --flag",
                "備份",
                "還原",
            ] {
                assert!(confirm.body.contains(wanted), "{wanted}");
            }
            paint_offscreen(&gpu, &mut rt.ui);
            rt.handle_account_click(w(), 0, AccountHit::Confirm(accept));
            assert!(!rt.ui.accounts.sheet_open());
            // 同一個更動不會再跳出來
            let _ = rt.poll_accounts(w());
            assert!(!rt.ui.accounts.sheet_open());
            assert_eq!(
                actions().contains(&ManagerAccountAction::StatusLineEnable),
                accept
            );
        }
        host.borrow_mut().commands.clear();
        host.borrow_mut().answer = Some((3, with(ManagerStatusLineState::On, None)));
        let _ = rt.poll_accounts(w());
        rt.handle_account_click(w(), 0, AccountHit::StatusLine);
        assert_eq!(actions(), [ManagerAccountAction::StatusLineDisable]);
    });
}

const KEY: &str = "sk-KEYSECRET-0123456789";

fn key_check(id: u64, state: ManagerKeyState) -> (u64, ManagerAccountsView) {
    let mut v = nothing_linked();
    v.key_check = Some(ManagerKeyCheck {
        id,
        service: "deepseek".to_string(),
        state,
    });
    (id, v)
}

/// 貼上金鑰：先問、檢查、被拒絕可以再改、成功後關閉；金鑰只出現在送給宿主的那一次。
#[test]
fn a_key_is_pasted_checked_and_never_shown() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    drive(ui_with(entry(AI, &[]), nothing_linked()), |rt, host| {
        rt.handle_account_click(w(), 0, AccountHit::Add);
        rt.handle_account_click(w(), 0, AccountHit::Pick("deepseek".to_string()));
        assert!(rt.ui.accounts.sheet_open());
        assert_eq!(host.borrow().commands.len(), 0);
        let edit = rt.ui.inline_edit.as_ref().expect("field");
        assert!(edit.sensitive && edit.draft.is_empty());
        paint_offscreen(&gpu, &mut rt.ui);
        let hit = |rt: &WindowRuntime<'_, '_>, hit: AccountHit| {
            let id = HitId::Account(0, hit);
            rt.ui.hits.iter().any(|z| z.id == id)
        };
        // 只有工作表自己的按鈕；還沒貼上時不能加入
        assert!(!hit(rt, AccountHit::Confirm(true)) && hit(rt, AccountHit::Confirm(false)));
        assert!(hit(rt, AccountHit::KeyField) && !hit(rt, AccountHit::Add));
        let spoken = names(&rt.ui).join("\n");
        for wanted in [
            "加入 DeepSeek",
            "依官方文件製作，尚未實測",
            "在瀏覽器建立金鑰",
        ] {
            assert!(spoken.contains(wanted), "{wanted}\n{spoken}");
        }
        rt.handle_account_click(w(), 0, AccountHit::KeyPage);
        assert_eq!(
            host.borrow().commands[0].action,
            ManagerAccountAction::OpenKeyPage
        );
        // 空白不送出
        rt.handle_account_click(w(), 0, AccountHit::Confirm(true));
        assert_eq!(host.borrow().commands.len(), 1);
        type_step(rt, KEY);
        host.borrow_mut().answer = Some(key_check(1, ManagerKeyState::Checking));
        paint_offscreen(&gpu, &mut rt.ui);
        assert!(!names(&rt.ui).join("\n").contains("KEYSECRET"));
        rt.handle_account_click(w(), 0, AccountHit::Confirm(true));
        {
            let host = host.borrow();
            let sent = host.commands.last().expect("sent");
            assert_eq!(sent.action, ManagerAccountAction::AddKey);
            assert_eq!(sent.service.as_deref(), Some("deepseek"));
            assert_eq!(sent.secret.as_ref().map(SecretText::expose), Some(KEY));
            assert!(!format!("{sent:?}").contains("KEYSECRET"));
            let saved = |values: &std::collections::BTreeMap<String, String>| {
                values.values().any(|v| v.contains("KEYSECRET"))
            };
            assert!(!host.live.iter().any(saved), "不會進入設定值");
        }
        // 檢查中不能再送一次
        let count = host.borrow().commands.len();
        rt.handle_account_click(w(), 0, AccountHit::Confirm(true));
        assert_eq!(host.borrow().commands.len(), count);
        // 被拒絕：留在工作表並朗讀原因
        let refusal = "DeepSeek 不接受這個金鑰".to_string();
        host.borrow_mut().answer = Some(key_check(2, ManagerKeyState::Refused(refusal.clone())));
        assert!(rt.poll_accounts(w()));
        paint_offscreen(&gpu, &mut rt.ui);
        assert!(rt.ui.accounts.sheet_open());
        let live = rt.ui.info_zones.iter().find(|z| z.live).expect("reason");
        assert_eq!(live.name, refusal);
        // 再試一次成功：關閉，什麼都不留
        type_step(rt, KEY);
        host.borrow_mut().answer = Some(key_check(3, ManagerKeyState::Checking));
        rt.handle_account_click(w(), 0, AccountHit::Confirm(true));
        host.borrow_mut().answer = Some(key_check(4, ManagerKeyState::Added));
        assert!(rt.poll_accounts(w()));
        assert!(!rt.ui.accounts.sheet_open() && rt.ui.inline_edit.is_none());
        assert!(!format!("{:?}", rt.ui.accounts).contains("KEYSECRET"));
    });
}

/// 取消：關閉工作表；檢查還在進行時請宿主放棄。
#[test]
fn cancelling_a_key_check_tells_the_host() {
    drive(ui_with(entry(AI, &[]), nothing_linked()), |rt, host| {
        for (submit, sent) in [(false, 0), (true, 2)] {
            host.borrow_mut().commands.clear();
            rt.handle_account_click(w(), 0, AccountHit::Add);
            rt.handle_account_click(w(), 0, AccountHit::Pick("deepseek".to_string()));
            type_step(rt, KEY);
            if submit {
                rt.handle_account_click(w(), 0, AccountHit::Confirm(true));
            }
            rt.handle_account_click(w(), 0, AccountHit::Confirm(false));
            assert!(!rt.ui.accounts.sheet_open() && rt.ui.inline_edit.is_none());
            let host = host.borrow();
            assert_eq!(host.commands.len(), sent);
            if let Some(last) = host.commands.last() {
                assert_eq!(last.action, ManagerAccountAction::CancelKey);
            }
        }
    });
}

/// 已加入的金鑰服務：可以更換或移除，沒有「重新登入」。
#[test]
fn a_saved_key_can_be_replaced_or_removed() {
    drive(
        ui_with(entry(AI, &[]), view(AI, &[("deepseek", S::Linked)])),
        |rt, host| {
            let menu = build_menu(&rt.ui, 0, &service_row("deepseek")).expect("menu");
            let listed = labels(&menu.entries).join("\n");
            assert!(
                listed.contains("更換金鑰") && listed.contains("移除"),
                "{listed}"
            );
            assert!(!listed.contains("登入"), "{listed}");
            assert_eq!(host.borrow().commands.len(), 0);
        },
    );
}

/// 瀏覽器登入成功之後：先寫正在取得用量，服務不給時仍寫已登入。
#[test]
fn a_finished_sign_in_says_so() {
    let e = entry(AI, &[]);
    let group = group_of(&e).expect("group");
    for (state, text) in [
        (S::ReadingUsage, "已登入，正在取得用量…"),
        (S::NoUsage, "已登入，但服務暫時不提供用量"),
    ] {
        let models = rows(&view(AI, &[("gemini", state)]), group, &e);
        assert_eq!(models[0].status_text(), text);
    }
}

/// 登入成功但服務不給用量：同一列就有「改用…」一個按鈕；找不到程式時只說明原因。
#[test]
fn a_refused_usage_offers_the_official_program_in_the_row() {
    let gpu = SharedGpuDevice::new_warp().expect("WARP device");
    let mut v = view(AI, &[("gemini", S::NoUsage)]);
    v.statuses[0].detail = Some("原因".to_string());
    v.statuses[0].signed_in = true;
    let source = |found| ManagerLocalSource {
        service: "gemini".to_string(),
        program: "agy".to_string(),
        found,
    };
    let hit = HitId::Account(0, AccountHit::UseLocal("gemini".to_string()));
    for (found, detail) in [(false, "原因"), (true, "改用這台電腦上的 agy 讀取")] {
        v.local = vec![source(found)];
        let e = entry(AI, &[]);
        let group = group_of(&e).expect("group");
        let models = all_rows(&v, group, &e);
        assert_eq!(
            (models.len(), models[0].detail.as_deref()),
            (1, Some(detail))
        );
        assert_eq!(
            local_rows(&v, group).len(),
            usize::from(found),
            "移到最上面"
        );
        let mut ui = ui_with(e, v.clone());
        paint_offscreen(&gpu, &mut ui);
        assert_eq!(ui.hits.iter().any(|z| z.id == hit), found);
    }
    // 更新失敗一次可能只是網路不穩：連續失敗才移到上面
    let group = account_services::groups()
        .iter()
        .find(|g| g.package == AI)
        .expect("AI");
    v.statuses[0].state = S::Failed;
    assert_eq!(local_rows(&v, group).len(), 0);
    v.statuses[0].failing = true;
    assert_eq!(local_rows(&v, group).len(), 1);
    drive(ui_with(entry(AI, &[]), v), |rt, host| {
        rt.handle_account_click(w(), 0, AccountHit::UseLocal("gemini".to_string()));
        assert!(rt.ui.accounts.confirm.is_none(), "一次就好");
        let action = host.borrow().commands[0].action;
        assert_eq!(action, ManagerAccountAction::UseLocal);
    });
}

#[test]
fn uninstalling_asks_first_and_says_what_is_lost() {
    let host = RefCell::new(Vec::<Vec<String>>::new());
    let edits = std::cell::Cell::new(false);
    with_runtime(
        ui_with(official(FOCUS, &[]), nothing_linked()),
        &mut |event| {
            match event {
                ManagerHostEvent::LiveChange(result) => {
                    host.borrow_mut().push(result.uninstall_widget_ids.clone());
                }
                ManagerHostEvent::AskUninstallFacts { widget_id, facts } => {
                    assert_eq!(widget_id, FOCUS);
                    facts.unsent = edits.get();
                    if edits.get() {
                        facts.sign_ins = vec!["Google 工作".into(), "Microsoft To Do".into()];
                    }
                }
                _ => {}
            }
            false
        },
        |rt| {
            rt.ask_uninstall(0);
            let confirm = rt.ui.accounts.confirm.clone().expect("sheet");
            assert_eq!(confirm.title, "要解除安裝「待辦」嗎？");
            assert!(confirm.body.contains("待辦事項與完成統計會全部刪除"));
            assert!(
                confirm
                    .body
                    .contains("Google、Microsoft 或 iCloud 帳號裡的待辦不受影響")
            );
            assert!(confirm.body.contains("從桌面移除"));
            assert!(!confirm.body.contains("還沒寫回"), "沒有未送出的修改就不提");
            assert!(!confirm.body.contains("登入"), "沒有登入就不提");
            assert_eq!(confirm.dismiss_label(), "取消");
            // 取消：什麼都沒有發生
            rt.handle_account_click(w(), 0, AccountHit::Confirm(false));
            assert!(rt.ui.undo.is_none() && host.borrow().is_empty());
            // 每次打開都問目前的狀態
            edits.set(true);
            rt.ask_uninstall(0);
            let confirm = rt.ui.accounts.confirm.clone().expect("sheet");
            assert!(
                confirm
                    .body
                    .contains("還沒寫回帳號的修改會一併刪除。這個小工具的帳號登入也會移除：Google 工作、Microsoft To Do。Google、Microsoft"),
                "{}",
                confirm.body
            );
            rt.handle_account_click(w(), 0, AccountHit::Confirm(true));
            assert_eq!(*host.borrow(), [vec![FOCUS.to_string()]]);
            let undo = rt.ui.undo.as_ref().expect("undo");
            // 停在原分頁也準時收起：之後資料真的會刪除
            assert!(!undo.is_over(std::time::Instant::now()));
            assert!(undo.is_over(undo.until));
        },
    );
}

#[test]
fn a_widget_without_data_does_not_mention_any() {
    let facts = UninstallFacts::default();
    let plain = uninstall_confirm(&official("com.deskkit.media", &[]), 0, &facts);
    assert!(!plain.body.contains("刪除。"), "{}", plain.body);
    // 從「正在播放」的分頁打開：先說這個小工具還包含什麼
    assert_eq!(plain.title, "要解除安裝「媒體與音效」嗎？");
    assert!(
        plain.body.starts_with("包含：正在播放、音量。\n外觀"),
        "{}",
        plain.body
    );
    let two = uninstall_confirm(&official("com.deskkit.media", &[]), 2, &facts);
    assert!(two.body.contains("\n桌面上的 2 張卡片會收起。"));
    let single = uninstall_confirm(&official("com.deskkit.weather", &[]), 1, &facts);
    assert!(!single.body.contains("包含："), "{}", single.body);
    assert!(single.body.contains("選好的城市會清除。已儲存的情境"));
    let mut mine = official("com.deskkit.media", &[]);
    mine.source = PackageSource::UserInstalled;
    assert!(
        uninstall_confirm(&mine, 1, &facts)
            .body
            .contains("設定與資料會一起刪除")
    );
}

/// 登出會捨棄還沒存回帳號的待辦修改：先說有幾項；沒有時不提。
#[test]
fn signing_out_warns_about_unsaved_edits() {
    let e = entry("com.deskkit.focus", &[("mode", "todo")]);
    let group = group_of(&e).expect("group");
    let id = "todo_google";
    let row = AccountRow::Service(id.to_string());
    let mut v = view(group.package, &[(id, S::Linked)]);
    let body = |v: &ManagerAccountsView| build_confirm(v, &e, group, &row).expect("confirm").body;
    assert!(!body(&v).contains("還沒存"));
    v.statuses[0].unsaved = 3;
    assert!(body(&v).contains("有 3 項修改還沒存到這個帳號"));
}
