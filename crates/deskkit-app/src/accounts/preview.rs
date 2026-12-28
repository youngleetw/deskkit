//! `--render-preview` 的「帳號」清單：示意狀態，不讀取使用者的登入資料。

use std::path::Path;

use anyhow::Result;
use deskkit_common::ThemeMode;
use deskkit_common::package::PackageRegistry;
use deskkit_render::{
    HighContrastPalette, MANAGER_FIRST_WIDGET_TAB, ManagerAccountNotice, ManagerAccountOffers,
    ManagerAccountState, ManagerAccountStatus, ManagerAccountsView, ManagerCenterInput,
    ManagerKeyState, ManagerLocalNeed, ManagerLocalSource, ManagerPreviewAccounts,
    ManagerPreviewKey, ManagerPreviewOverlay, ManagerSignInWait, ManagerStatusLine,
    ManagerStatusLinePreview, ManagerStatusLineState, SharedGpuDevice,
    render_manager_preview_png_with,
};

use super::{account_services, group};
use crate::PreviewThumbnails;
use crate::audit_samples::account_state_wires;
use crate::thumbnails::DEMO_NOW_MS;

const AI: &str = "com.deskkit.ai-usage";
const TIME: &str = "com.deskkit.time";
const FOCUS: &str = "com.deskkit.focus";

/// 示範中知道名稱的訂閱網址。
const NAMED_FEED: &str = "https://calendar.google.com/a.ics";
/// 示範的訂閱網址。
const FEEDS: &[(&str, &str)] = &[(
    "ics_url",
    "https://calendar.google.com/a.ics https://calendar.google.com/c.ics https://p52-caldav.icloud.com/b.ics",
)];

/// 一張帳號預覽。
struct AccountShot {
    package: &'static str,
    name: &'static str,
    accounts: ManagerPreviewAccounts,
    /// 示範的設定值
    config: &'static [(&'static str, &'static str)],
}

fn view(package: &str, states: &[(&str, ManagerAccountState)]) -> ManagerAccountsView {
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
        // 示範有內建用戶端的版本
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
        local: PROGRAMS
            .into_iter()
            .map(|(service, program, found)| ManagerLocalSource {
                service: service.to_string(),
                program: program.to_string(),
                found,
            })
            .collect(),
        feed_names: vec![(
            deskkit_common::ics_sources::fingerprint(NAMED_FEED),
            "家庭行事曆".to_string(),
        )],
        ..ManagerAccountsView::default()
    }
}

/// 可以直接讀取用量的官方程式，以及示範的電腦上有沒有。
const PROGRAMS: [(&str, &str, bool); 5] = [
    ("codex", "Codex", true),
    ("claude", "Claude Code", true),
    ("gemini", "agy", true),
    ("doubao", "arkcli", false),
    ("muse", "Muse Code", false),
];

/// 預覽中一個官方程式的情況。
#[derive(Clone, Copy)]
enum ProgramState {
    Shown(&'static str),
    Step(u8),
    Need(ManagerLocalNeed),
}

/// 從官方程式讀取的服務各自的狀態；沒有提到的還沒使用。
fn programs(states: &[(&str, ManagerAccountState, ProgramState)]) -> ManagerAccountsView {
    let mut v = view(AI, &[]);
    for (service, state, how) in states {
        let mut shown = ManagerAccountStatus {
            package: AI.to_string(),
            service: (*service).to_string(),
            state: *state,
            local: true,
            ..ManagerAccountStatus::default()
        };
        match how {
            ProgramState::Shown(text) => shown.detail = Some((*text).to_string()),
            ProgramState::Step(step) => shown.step = Some((*step, 3)),
            ProgramState::Need(need) => shown.need = Some(*need),
        }
        v.statuses.push(shown);
    }
    v
}

/// 只找得到這幾個服務的官方程式。
fn only_found(mut v: ManagerAccountsView, found: &[&str]) -> ManagerAccountsView {
    for source in &mut v.local {
        source.found = found.contains(&source.service.as_str());
    }
    v
}

/// 官方程式各種狀態的預覽。
fn program_shots() -> Vec<(&'static str, ManagerAccountsView)> {
    use ManagerAccountState::{Failed, Linked, NoUsage, ReadingUsage};
    use ProgramState::{Need, Shown, Step};
    let codex = Shown("來自 Codex：5 小時剩 82%，每週剩 58%");
    let claude = Shown("來自 Claude Code：5 小時剩 63%，每週剩 92%");
    let agy = Shown("來自 agy：Gemini 5 小時剩 88%，每週剩 97%");
    let shown = [
        ("codex", Linked, codex),
        ("claude", Linked, claude),
        ("gemini", Linked, agy),
    ];
    let signed_out = [
        ("claude", Failed, Need(ManagerLocalNeed::SignIn)),
        ("gemini", Failed, Need(ManagerLocalNeed::Return)),
    ];
    let lost = programs(&[("claude", Failed, Need(ManagerLocalNeed::Locate))]);
    let mut refused = view(AI, &[("claude", NoUsage)]);
    refused.notice = Some(notice(
        AI,
        "gemini",
        "Google Antigravity：授權被拒絕或已取消",
    ));
    let mut copied = programs(&shown[1..2]);
    copied.diagnostics_copied = true;
    vec![
        ("ai_p_found", view(AI, &[])),
        (
            "ai_p_reading",
            programs(&[("claude", ReadingUsage, Step(2))]),
        ),
        ("ai_p_shown", programs(&shown)),
        ("ai_p_signed_out", programs(&signed_out)),
        ("ai_p_not_found", only_found(view(AI, &[]), &[])),
        ("ai_p_some_found", only_found(view(AI, &[]), &["claude"])),
        ("ai_p_lost", only_found(lost, &["codex"])),
        ("ai_p_refused", refused),
        ("ai_p_copied", copied),
    ]
}

/// 「用 Claude Code 的狀態列更新用量」：各種狀態與開啟前的確認。
fn status_line_shots() -> Vec<(&'static str, ManagerPreviewAccounts)> {
    use ManagerStatusLineState::{Changed, Moved, Off, On};
    let shown = |line: ManagerStatusLine, detail: &'static str| {
        let claude = ProgramState::Shown(detail);
        let mut view = only_found(
            programs(&[("claude", ManagerAccountState::Linked, claude)]),
            &["claude", "codex"],
        );
        view.status_line = line;
        ManagerPreviewAccounts {
            view,
            ..ManagerPreviewAccounts::default()
        }
    };
    let state = |state| ManagerStatusLine {
        state,
        ..ManagerStatusLine::default()
    };
    let screen = "來自 Claude Code：5 小時剩 63%，每週剩 92%";
    let confirm = |before: Option<&str>| {
        let line = ManagerStatusLine {
            preview: Some(ManagerStatusLinePreview {
                id: 1,
                path: r"C:\Users\me\.claude\settings.json".to_string(),
                before: before.map(str::to_string),
                helper: r"C:\Users\me\AppData\Local\Programs\DeskKit\deskkit-claude-status.exe"
                    .to_string(),
            }),
            ..ManagerStatusLine::default()
        };
        ManagerPreviewAccounts {
            status_line: true,
            ..shown(line, screen)
        }
    };
    vec![
        ("ai_s_off", shown(state(Off), screen)),
        (
            "ai_s_on",
            shown(
                ManagerStatusLine {
                    captured: Some("14:32".to_string()),
                    ..state(On)
                },
                "狀態列 14:32：5 小時剩 63%，每週剩 92%",
            ),
        ),
        ("ai_s_changed", shown(state(Changed), screen)),
        ("ai_s_moved", shown(state(Moved), screen)),
        (
            "ai_s_confirm",
            confirm(Some("bash ~/.claude/statusline-command.sh")),
        ),
        ("ai_s_confirm_none", confirm(None)),
    ]
}

/// 等待瀏覽器的帳號目前的情況。
fn set_wait(view: &mut ManagerAccountsView, wait: ManagerSignInWait) {
    for status in &mut view.statuses {
        if status.state == ManagerAccountState::WaitingBrowser {
            status.wait = Some(wait);
        }
    }
}

/// 帳號名稱下方的說明。
fn set_detail(view: &mut ManagerAccountsView, service: &str, text: &str, local: bool) {
    for status in view.statuses.iter_mut().filter(|s| s.service == service) {
        status.detail = Some(text.to_string());
        status.local = local;
    }
}

#[allow(clippy::too_many_lines)] // 每張預覽一段資料
fn shots() -> Vec<AccountShot> {
    use ManagerAccountState::{Failed, Linked, NeedsSignIn, NoUsage, ReadingUsage, WaitingBrowser};
    let shot = |package, name, view: ManagerAccountsView| AccountShot {
        package,
        name,
        accounts: ManagerPreviewAccounts {
            view,
            ..ManagerPreviewAccounts::default()
        },
        config: &[],
    };
    let ai_some = view(AI, &[("codex", Linked), ("claude", Linked)]);
    let time_some = view(TIME, &[("calendar_google", Linked)]);
    let focus_some = view(FOCUS, &[("todo_google", Linked), ("todo_apple", Linked)]);
    let ai_many = ["codex", "claude", "gemini", "openrouter", "kimi", "mistral"];
    let mut out: Vec<AccountShot> = program_shots()
        .into_iter()
        .map(|(name, v)| shot(AI, name, v))
        .collect();
    out.extend([
        shot(AI, "ai_six", view(AI, &ai_many.map(|id| (id, Linked)))),
        shot(AI, "ai_none", view("", &[])),
        shot(AI, "ai_one", view(AI, &[("codex", Linked)])),
        shot(AI, "ai_some", ai_some.clone()),
        shot(TIME, "time_none", view("", &[])),
        shot(FOCUS, "focus_none", view("", &[])),
        shot(FOCUS, "focus_some", focus_some.clone()),
        AccountShot {
            config: FEEDS,
            ..shot(TIME, "time_some", time_some.clone())
        },
    ]);
    // 等待瀏覽器
    for (package, name, states) in [
        (
            AI,
            "ai_waiting",
            &[("codex", Linked), ("claude", WaitingBrowser)][..],
        ),
        (
            TIME,
            "time_waiting",
            &[("calendar_google", WaitingBrowser)][..],
        ),
        (
            FOCUS,
            "focus_waiting",
            &[("todo_google", Linked), ("todo_microsoft", WaitingBrowser)][..],
        ),
    ] {
        let mut v = view(package, states);
        v.signing_in = vec![package.to_string()];
        if package == AI {
            set_wait(&mut v, ManagerSignInWait::Fresh);
        }
        out.push(shot(package, name, v));
    }
    // 等了一分鐘，或登入頁回報錯誤
    for (name, wait) in [
        ("ai_waiting_slow", ManagerSignInWait::Slow),
        ("ai_waiting_error", ManagerSignInWait::PageError),
    ] {
        let mut v = view(AI, &[("codex", Linked), ("gemini", WaitingBrowser)]);
        v.signing_in = vec![AI.to_string()];
        set_wait(&mut v, wait);
        out.push(shot(AI, name, v));
    }
    // 要在瀏覽器輸入或核對代碼的登入
    for (name, service, prefilled) in [
        ("ai_waiting_code", "huggingface", false),
        ("ai_waiting_check", "kimi", true),
    ] {
        let mut code = view(AI, &[("codex", Linked), (service, WaitingBrowser)]);
        code.signing_in = vec![AI.to_string()];
        for status in &mut code.statuses {
            if status.state == WaitingBrowser {
                status.code = Some(account_services::DeviceCode {
                    text: "WDJB-MJHT".to_string(),
                    prefilled,
                });
            }
        }
        set_wait(&mut code, ManagerSignInWait::Slow);
        out.push(shot(AI, name, code));
    }
    // 更新失敗與需要重新登入；下方是上一次登入失敗的原因
    let mut ai_failed = view(AI, &[("codex", Failed), ("claude", NeedsSignIn)]);
    ai_failed.notice = Some(notice(
        AI,
        "gemini",
        "Google Antigravity：太久沒有收到登入結果，請重新登入",
    ));
    let mut time_failed = view(
        TIME,
        &[
            ("calendar_google", NeedsSignIn),
            ("calendar_microsoft", Failed),
        ],
    );
    time_failed.failed_feeds = vec![deskkit_common::ics_sources::fingerprint(
        "https://p52-caldav.icloud.com/b.ics",
    )];
    let mut focus_failed = view(FOCUS, &[("todo_google", NeedsSignIn)]);
    focus_failed.notice = Some(notice(
        FOCUS,
        "todo_microsoft",
        "Microsoft To Do：等待授權逾時，請重新連結",
    ));
    out.push(shot(AI, "ai_failed", ai_failed.clone()));
    // 服務拒絕連線：帳號仍連結，最近一次更新失敗
    let mut ai_refused = view(AI, &[("codex", Linked), ("claude", Failed)]);
    ai_refused.notice = Some(notice(
        AI,
        "claude",
        "Claude：服務拒絕了 DeskKit 的連線，無法更新",
    ));
    out.push(shot(AI, "ai_refused", ai_refused));
    // 登入成功：正在取得用量，以及服務不給用量
    let reading = view(AI, &[("codex", Linked), ("gemini", ReadingUsage)]);
    out.push(shot(AI, "ai_reading", reading));
    let mut no_usage = view(AI, &[("codex", Linked), ("gemini", NoUsage)]);
    set_detail(
        &mut no_usage,
        "gemini",
        "服務說要求太頻繁，稍後會再試",
        false,
    );
    out.push(shot(AI, "ai_no_usage", no_usage.clone()));
    // 同一個情況，但這台電腦上沒有官方程式：說明原因
    let mut no_program = no_usage.clone();
    no_program.local.clear();
    out.push(shot(AI, "ai_no_usage_no_program", no_program));
    // 從官方程式讀取的選單
    let mut local = view(AI, &[("gemini", Linked)]);
    set_detail(&mut local, "gemini", "來自 agy：每週剩 97%", true);
    out.push(AccountShot {
        config: FEEDS,
        ..shot(TIME, "time_failed", time_failed)
    });
    out.push(shot(FOCUS, "focus_failed", focus_failed));
    out.extend(
        status_line_shots()
            .into_iter()
            .map(|(name, accounts)| AccountShot {
                accounts,
                ..shot(AI, name, view("", &[]))
            }),
    );
    out.extend(key_shots().into_iter().map(|(name, accounts)| AccountShot {
        accounts,
        ..shot(AI, name, view("", &[]))
    }));
    for (name, text) in [
        ("ai_p_find", ""),
        ("ai_p_find_typed", "open"),
        ("ai_k_find_typed", "月之"),
    ] {
        let mut find = shot(AI, name, ai_some.clone());
        find.accounts.find = Some(text.to_string());
        out.push(find);
    }
    let mut feed = shot(TIME, "time_step_feed", view("", &[]));
    feed.accounts.feed = true;
    out.push(feed);
    // 沒有內建用戶端的版本
    out.push(shot(TIME, "time_no_client", ManagerAccountsView::default()));
    out.push(shot(
        FOCUS,
        "focus_no_client",
        ManagerAccountsView::default(),
    ));
    // 登入前的說明
    for (name, service, about) in [
        ("ai_notice_claude", "claude", false),
        ("ai_notice_antigravity", "gemini", false),
        ("ai_notice_codex", "codex", false),
        ("ai_notice_kimi", "kimi", false),
        ("ai_notice_poe", "poe", false),
        ("ai_about_claude", "claude", true),
    ] {
        let mut s = shot(AI, name, ai_some.clone());
        let shown = Some(service.to_string());
        if about {
            s.accounts.about = shown;
        } else {
            s.accounts.notice = shown;
        }
        out.push(s);
    }
    // 開啟的選單
    for (package, name, v, menu) in [
        (AI, "ai_menu", ai_some.clone(), "claude"),
        (AI, "ai_menu_expired", ai_failed, "claude"),
        (AI, "ai_menu_local", local, "gemini"),
        (AI, "ai_menu_switch", no_usage, "gemini"),
        (TIME, "time_menu", time_some, "calendar_google"),
        (TIME, "time_add", view("", &[]), "add"),
        (FOCUS, "focus_menu", focus_some.clone(), "todo_apple"),
        (FOCUS, "focus_add", view("", &[]), "add"),
    ] {
        let mut s = shot(package, name, v);
        s.accounts.menu = Some(menu.to_string());
        out.push(s);
    }
    // 登出確認
    for (package, name, v, service) in [
        (AI, "ai_confirm", ai_some, "claude"),
        (FOCUS, "focus_confirm", focus_some, "todo_apple"),
    ] {
        let mut s = shot(package, name, v);
        s.accounts.confirm = Some(service.to_string());
        out.push(s);
    }
    out
}

/// 以 API 金鑰連結的服務：貼上金鑰的工作表、加入後的清單、更換與移除。
fn key_shots() -> Vec<(&'static str, ManagerPreviewAccounts)> {
    use ManagerAccountState::{Linked, NeedsSignIn};
    let some = || view(AI, &[("codex", Linked)]);
    let with = |view: ManagerAccountsView| ManagerPreviewAccounts {
        view,
        ..ManagerPreviewAccounts::default()
    };
    let sheet = |view, service: &str, typed, state| ManagerPreviewAccounts {
        key: Some(ManagerPreviewKey {
            service: service.to_string(),
            typed,
            state,
        }),
        ..with(view)
    };
    let refused = "DeepSeek 不接受這個金鑰。請確認複製完整，而且沒有停用。";
    let mut added = view(
        AI,
        &[
            ("codex", Linked),
            ("zai", Linked),
            ("deepseek", Linked),
            ("ollama", Linked),
        ],
    );
    for (service, text) in [
        ("zai", "已儲存金鑰・5 小時剩 82%，每週剩 58%"),
        ("deepseek", "已儲存金鑰・餘額 ¥110.00"),
        ("ollama", "已儲存金鑰・餘額 $12.30"),
    ] {
        set_detail(&mut added, service, text, false);
    }
    let menu = ManagerPreviewAccounts {
        menu: Some("deepseek".to_string()),
        ..with(added.clone())
    };
    let remove = ManagerPreviewAccounts {
        confirm: Some("deepseek".to_string()),
        ..with(added.clone())
    };
    let stopped = view(AI, &[("codex", Linked), ("deepseek", NeedsSignIn)]);
    vec![
        ("ai_k_empty", sheet(some(), "deepseek", 0, None)),
        ("ai_k_pasted", sheet(some(), "deepseek", 35, None)),
        (
            "ai_k_checking",
            sheet(some(), "deepseek", 35, Some(ManagerKeyState::Checking)),
        ),
        (
            "ai_k_refused",
            sheet(
                some(),
                "deepseek",
                35,
                Some(ManagerKeyState::Refused(refused.to_string())),
            ),
        ),
        ("ai_k_scoped", sheet(some(), "elevenlabs", 0, None)),
        ("ai_k_added", with(added.clone())),
        ("ai_k_menu", menu),
        ("ai_k_replace", sheet(added, "deepseek", 0, None)),
        ("ai_k_remove", remove),
        ("ai_k_stopped", with(stopped)),
    ]
}

fn notice(package: &str, service: &str, text: &str) -> ManagerAccountNotice {
    ManagerAccountNotice {
        id: 1,
        package: package.to_string(),
        failed_service: Some(service.to_string()),
        text: text.to_string(),
    }
}

/// 輸出帳號清單的預覽：每個狀態各有深色、淺色與高對比，另有最小視窗與文字大小 150%。
pub fn render_previews(
    gpu: &SharedGpuDevice,
    registry: &PackageRegistry,
    base: &ManagerCenterInput,
    thumbs: &mut PreviewThumbnails,
    (out_dir, wanted): (&Path, &dyn Fn(&str) -> bool),
) -> Result<()> {
    // (標籤, 主題, 視窗大小, 倍率)
    let variants = [
        ("dark", ThemeMode::Dark, None, 1.5),
        ("light", ThemeMode::Light, None, 1.5),
        ("hc", ThemeMode::HighContrast, None, 1.5),
        ("min", ThemeMode::Light, Some((740.0, 480.0)), 1.5),
        // 文字大小 150%：與實機相同，以 DPI 倍率 × 文字倍率整體放大，視窗內可用的寬度變小
        ("text150", ThemeMode::Dark, Some((740.0, 480.0)), 2.25),
    ];
    for shot in shots() {
        let Some(idx) = base
            .widgets
            .iter()
            .position(|w| w.manifest.widget.id == shot.package)
        else {
            continue;
        };
        debug_assert!(group(shot.package).is_some());
        // 會修改別的程式的設定：兩種外觀都要在最小視窗與大字下看過
        let more = [
            ("min_dark", ThemeMode::Dark, Some((740.0, 480.0)), 1.5),
            (
                "text150_light",
                ThemeMode::Light,
                Some((740.0, 480.0)),
                2.25,
            ),
        ];
        let more = more.into_iter().filter(|_| shot.name.starts_with("ai_s_"));
        for (tag, theme, window_size_dip, scale) in variants.into_iter().chain(more) {
            let name = format!("manager_accounts_{}_{tag}", shot.name);
            if !wanted(&name) {
                continue;
            }
            let mut input = base.clone();
            input.theme = theme;
            if theme == ThemeMode::HighContrast {
                input.system_high_contrast = true;
                input.high_contrast_palette = Some(HighContrastPalette::high_contrast_black());
            }
            if let Some(entry) = input.widgets.get_mut(idx) {
                entry.enabled = true;
                for (key, value) in shot.config {
                    entry
                        .config_values
                        .insert((*key).to_string(), (*value).to_string());
                }
                // 卡片縮圖的提示與這張預覽示範的版本一致
                if shot.package == TIME {
                    let offered = shot
                        .accounts
                        .view
                        .offers
                        .iter()
                        .any(|o| o.instance_key == TIME && !o.services.is_empty());
                    entry.config_values.insert(
                        "calendar_sign_in_state".to_string(),
                        if offered { "available" } else { "none" }.to_string(),
                    );
                }
            }
            // 卡片縮圖與這張預覽示範的帳號一致：已連結的帳號有資料，過期的沒有
            if let Some(entry) = input.widgets.get_mut(idx) {
                let linked: Vec<(&str, bool)> = shot
                    .accounts
                    .view
                    .statuses
                    .iter()
                    .filter_map(|s| match s.state {
                        ManagerAccountState::Linked => Some((s.service.as_str(), true)),
                        ManagerAccountState::Failed | ManagerAccountState::NoUsage => {
                            Some((s.service.as_str(), false))
                        }
                        _ => None,
                    })
                    .collect();
                entry.config_values.extend(account_state_wires(
                    shot.package,
                    &linked,
                    !shot.config.is_empty(),
                    DEMO_NOW_MS,
                ));
            }
            let overlay = ManagerPreviewOverlay {
                thumbnails: thumbs.for_input(gpu, registry, &input, None, true),
                window_size_dip,
                accounts: Some(shot.accounts.clone()),
                ..ManagerPreviewOverlay::default()
            };
            let path = out_dir.join(format!("{name}.png"));
            render_manager_preview_png_with(
                gpu,
                &input,
                &overlay,
                MANAGER_FIRST_WIDGET_TAB + idx,
                scale,
                &path,
            )?;
            println!("[PREVIEW] 已輸出 {}", path.display());
        }
    }
    Ok(())
}
