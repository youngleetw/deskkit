use super::*;
use crate::apply_update::{ApplyReason, result_path};
use deskkit_connect::updates::{FetchError, UPDATE_REPO, bundle_name};
use deskkit_render::ManagerUpdateTone;
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}

/// 假端點（不連網）：最新版本、是否竄改安裝包、下載前的延遲。
struct Fake {
    latest: Option<Version>,
    files: HashMap<String, Vec<u8>>,
    delay: Duration,
}

impl Fake {
    fn new(latest: Option<&str>, tamper: bool) -> Self {
        let latest = latest.map(v);
        let mut files = HashMap::new();
        if let Some(version) = &latest {
            let root = format!("DeskKit-{version}-windows-x64");
            let zip = deskkit_common::archive::write_zip(&[
                (&format!("{root}/deskkit-app.exe"), b"MZ"),
                (&format!("{root}/VERSION"), version.to_string().as_bytes()),
            ])
            .unwrap();
            let name = bundle_name(version);
            let prefix = format!("https://github.com/{UPDATE_REPO}/releases/download/v{version}/");
            files.insert(
                format!("{prefix}{name}.sha256"),
                format!("{}  {name}", deskkit_common::trust::sha256_hex(&zip)).into_bytes(),
            );
            let mut served = zip;
            if tamper {
                let last = served.len() - 30;
                served[last] ^= 0x55;
            }
            files.insert(format!("{prefix}{name}"), served);
        }
        Self {
            latest,
            files,
            delay: Duration::ZERO,
        }
    }

    fn json(&self, version: &Version) -> String {
        let name = bundle_name(version);
        let prefix = format!("https://github.com/{UPDATE_REPO}/releases/download/v{version}/");
        let size = self
            .files
            .get(&format!("{prefix}{name}"))
            .map_or(0, Vec::len);
        format!(
            r#"{{"tag_name":"v{version}","draft":false,"prerelease":false,"body":"- 新功能","html_url":"https://github.com/{UPDATE_REPO}/releases/tag/v{version}","assets":[
            {{"name":"{name}","size":{size},"browser_download_url":"{prefix}{name}"}},
            {{"name":"{name}.sha256","size":97,"browser_download_url":"{prefix}{name}.sha256"}}]}}"#
        )
    }
}

impl ReleaseSource for Fake {
    fn latest_release_json(&self) -> Result<String, FetchError> {
        self.latest
            .as_ref()
            .map(|version| self.json(version))
            .ok_or_else(|| FetchError::Offline("no network".to_string()))
    }
    fn fetch_small(&self, url: &str, _max: usize) -> Result<Vec<u8>, FetchError> {
        self.files.get(url).cloned().ok_or(FetchError::Status(404))
    }
    fn download_to(
        &self,
        url: &str,
        _max: u64,
        out: &mut dyn Write,
        cancel: &AtomicBool,
    ) -> Result<u64, FetchError> {
        std::thread::sleep(self.delay);
        if cancel.load(Ordering::Relaxed) {
            return Err(FetchError::Other("canceled".to_string()));
        }
        let body = self.fetch_small(url, 0)?;
        out.write_all(&body)
            .map_err(|e| FetchError::Other(e.to_string()))?;
        Ok(body.len() as u64)
    }
}

fn temp_root(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "deskkit-updater-{tag}-{}-{nanos:x}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn failing_prepare() -> Prepare {
    Arc::new(|_, _| Err(ui_copy::UPDATE_ERROR_SELF_CHECK.to_string()))
}

/// 自我檢查通過、更新程式是一個不存在的路徑（交給更新程式時會失敗，不會真的啟動任何程式）。
fn passing_prepare() -> Prepare {
    Arc::new(|_, dir| Ok(dir.join("missing-updater").join("deskkit-app.exe")))
}

fn service_with(root: &Path, fake: Fake, installed: bool, prepare: Prepare) -> UpdateService {
    let install = installed.then(|| root.join("install"));
    let mut svc =
        UpdateService::with_copier(root, v("0.5.0"), Arc::new(fake), install, false, |dir| {
            Ok(dir.join("missing-updater").join("deskkit-app.exe"))
        })
        .with_prepare(prepare);
    let _ = settle(&mut svc);
    svc
}

fn service(root: &Path, fake: Fake, installed: bool) -> UpdateService {
    service_with(root, fake, installed, failing_prepare())
}

/// 等背景工作（含啟動時的工作）完成（最多 5 秒）。
fn settle(svc: &mut UpdateService) -> Option<UpdateEvent> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while (svc.job.is_some() || svc.startup.is_some()) && Instant::now() < deadline {
        if let Some(ev) = svc.tick() {
            return Some(ev);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

fn check(svc: &mut UpdateService) -> ManagerUpdateView {
    let _ = svc.command(ManagerUpdateCommand::Run(ManagerUpdateAction::Check));
    assert_eq!(svc.view().action, None, "button disabled while checking");
    let _ = settle(svc);
    svc.view()
}

fn run(svc: &mut UpdateService, action: ManagerUpdateAction) -> Option<UpdateEvent> {
    svc.command(ManagerUpdateCommand::Run(action))
}

#[test]
fn four_fake_endpoint_cases_map_to_clear_states_and_copy() {
    // 有新版：兩行版本說明、下載大小、「版本說明」「略過此版本」、側邊欄藍點
    let root = temp_root("newer");
    let mut svc = service(&root, Fake::new(Some("0.6.0"), false), true);
    let view = check(&mut svc);
    assert!(
        view.title.starts_with("有新版本 v0.6.0 · "),
        "{}",
        view.title
    );
    assert!(view.title.ends_with(" MB"));
    assert_eq!(view.caption, "新功能");
    assert_eq!(view.caption_lines, 2);
    assert_eq!(view.button_label, ui_copy::UPDATE_BUTTON_INSTALL);
    assert_eq!(view.action, Some(ManagerUpdateAction::Install));
    assert_eq!(view.tone, ManagerUpdateTone::Highlight);
    assert!(view.badge);
    let actions: Vec<_> = view.links.iter().map(|(_, a)| *a).collect();
    assert_eq!(
        actions,
        vec![
            ManagerUpdateAction::OpenNotes,
            ManagerUpdateAction::SkipVersion
        ]
    );
    let _ = fs::remove_dir_all(root);
    // 已是最新
    let root = temp_root("same");
    let mut svc = service(&root, Fake::new(Some("0.5.0"), false), true);
    let view = check(&mut svc);
    assert_eq!(view.title, ui_copy::UPDATE_LATEST_TITLE);
    assert!(view.caption.starts_with("v0.5.0 · "), "{}", view.caption);
    assert_eq!(view.action, Some(ManagerUpdateAction::Check));
    assert!(!view.badge);
    let _ = fs::remove_dir_all(root);
    // 離線：一般語氣
    let root = temp_root("offline");
    let mut svc = service(&root, Fake::new(None, false), true);
    let view = check(&mut svc);
    assert_eq!(view.title, ui_copy::UPDATE_OFFLINE_TITLE);
    assert_eq!(view.button_label, ui_copy::UPDATE_BUTTON_RETRY);
    assert_eq!(view.tone, ManagerUpdateTone::Normal);
    let _ = fs::remove_dir_all(root);
    // 雜湊不符：下載中可取消、顯示進度；結束後停在「雜湊不符」（警示），不交給更新程式
    let root = temp_root("mismatch");
    let mut svc = service(&root, Fake::new(Some("0.6.0"), true), true);
    let _ = check(&mut svc);
    let _ = run(&mut svc, ManagerUpdateAction::Install);
    assert!(matches!(svc.state(), UpdateState::Downloading(_)));
    let downloading = svc.view();
    assert_eq!(downloading.action, Some(ManagerUpdateAction::Cancel));
    assert!(downloading.progress.is_some());
    let _ = settle(&mut svc);
    assert_eq!(svc.state(), &UpdateState::HashMismatch);
    let view = svc.view();
    assert_eq!(view.title, ui_copy::UPDATE_HASH_MISMATCH_TITLE);
    assert_eq!(view.tone, ManagerUpdateTone::Warning);
    assert!(!svc.exit_requested());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_verified_download_waits_for_restart_consent_and_survives_a_restart() {
    let root = temp_root("ready");
    let mut svc = service_with(
        &root,
        Fake::new(Some("0.6.0"), false),
        true,
        passing_prepare(),
    );
    let _ = check(&mut svc);
    let _ = run(&mut svc, ManagerUpdateAction::Install);
    let event = settle(&mut svc);
    assert!(
        matches!(event, Some(UpdateEvent::Notify(ref t, _)) if t.contains("已可安裝")),
        "{event:?}"
    );
    let view = svc.view();
    assert_eq!(view.title, "v0.6.0 已可安裝");
    assert_eq!(view.button_label, ui_copy::UPDATE_BUTTON_RESTART);
    assert_eq!(view.action, Some(ManagerUpdateAction::RestartToUpdate));
    assert_eq!(
        view.links,
        vec![(
            ui_copy::UPDATE_BUTTON_LATER.to_string(),
            ManagerUpdateAction::Later
        )]
    );
    assert!(!svc.exit_requested(), "no restart without consent");
    // 「稍後」：改為結束時安裝
    let _ = run(&mut svc, ManagerUpdateAction::Later);
    let view = svc.view();
    assert_eq!(view.caption, ui_copy::UPDATE_READY_DEFERRED_CAPTION);
    assert_eq!(view.links, Vec::new());
    // DeskKit 重新開啟（沒有經過正常結束）：仍可安裝
    let mut again = service_with(&root, Fake::new(None, false), true, passing_prepare());
    let _ = settle(&mut again);
    assert!(
        matches!(again.state(), UpdateState::ReadyToInstall { .. }),
        "{:?}",
        again.state()
    );
    // 更新程式不存在：說明原因，不結束
    let _ = run(&mut again, ManagerUpdateAction::RestartToUpdate);
    assert!(matches!(again.state(), UpdateState::Failed(_)));
    assert!(!again.exit_requested());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn cancel_returns_to_available_and_removes_the_partial_download() {
    let root = temp_root("cancel");
    let mut fake = Fake::new(Some("0.6.0"), false);
    fake.delay = Duration::from_millis(300);
    let mut svc = service(&root, fake, true);
    let _ = check(&mut svc);
    let _ = run(&mut svc, ManagerUpdateAction::Install);
    let _ = run(&mut svc, ManagerUpdateAction::Cancel);
    let _ = settle(&mut svc);
    assert!(
        matches!(svc.state(), UpdateState::Available(_)),
        "{:?}",
        svc.state()
    );
    assert!(!root.join("updates").join("v0.6.0").exists());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn dev_builds_get_a_download_page_button_and_failed_self_check_stops() {
    let root = temp_root("dev");
    let mut svc = service(&root, Fake::new(Some("0.6.0"), false), false);
    let view = check(&mut svc);
    assert_eq!(view.title, "v0.6.0 可供下載");
    assert_eq!(view.button_label, ui_copy::UPDATE_BUTTON_OPEN_DOWNLOADS);
    assert_eq!(view.action, Some(ManagerUpdateAction::OpenNotes));
    assert_eq!(view.links, Vec::new(), "no orphan links");
    let _ = run(&mut svc, ManagerUpdateAction::Install);
    assert!(
        matches!(svc.state(), UpdateState::Available(_)),
        "install ignored"
    );
    let _ = fs::remove_dir_all(root);

    let root = temp_root("selfcheck");
    let mut svc = service(&root, Fake::new(Some("0.6.0"), false), true);
    let _ = check(&mut svc);
    let _ = run(&mut svc, ManagerUpdateAction::Install);
    let _ = settle(&mut svc);
    assert!(matches!(svc.state(), UpdateState::Failed(_)));
    assert!(!svc.exit_requested());
    assert!(
        !root.join("updates").join("v0.6.0").exists(),
        "staged files removed"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn skipped_versions_stay_quiet_and_persist() {
    let root = temp_root("skip");
    let mut svc = service(&root, Fake::new(Some("0.6.0"), false), true);
    let _ = check(&mut svc);
    let _ = run(&mut svc, ManagerUpdateAction::SkipVersion);
    let view = svc.view();
    assert!(!view.badge, "no badge for a skipped version");
    assert_eq!(view.caption, ui_copy::UPDATE_SKIPPED_CAPTION);
    assert_eq!(
        view.action,
        Some(ManagerUpdateAction::Install),
        "still installable"
    );
    // 自動檢查找到同一版：不通知
    let mut reloaded = service(&root, Fake::new(Some("0.6.0"), false), true);
    assert_eq!(reloaded.prefs.skipped_version, "0.6.0", "persisted");
    reloaded.start_check(true);
    assert_eq!(settle(&mut reloaded), None);
    assert!(!reloaded.view().badge);
    // 更新的版本仍會通知
    let mut newer = service(&root, Fake::new(Some("0.7.0"), false), true);
    newer.start_check(true);
    assert!(matches!(settle(&mut newer), Some(UpdateEvent::Notify(..))));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn rolled_back_results_show_a_warning_with_a_fixed_reason() {
    let root = temp_root("rolled");
    let updates = root.join("updates");
    fs::create_dir_all(&updates).unwrap();
    fs::write(
        result_path(&updates),
        "outcome=rolled_back\nfrom=0.5.0\nto=0.6.0\nreason=not_ready\ndetail=raw detail\n",
    )
    .unwrap();
    let svc = service(&root, Fake::new(None, false), true);
    let view = svc.view();
    assert_eq!(view.title, ui_copy::UPDATE_RESULT_FAILED_TITLE);
    assert_eq!(view.tone, ManagerUpdateTone::Warning);
    assert!(view.caption.contains("已還原為 v0.5.0"));
    assert!(view.caption.contains(ApplyReason::NotReady.copy()));
    assert!(
        !view.caption.contains("raw detail"),
        "details stay in the log"
    );
    // 下一步：開啟日誌資料夾、回報問題
    let actions: Vec<_> = view.links.iter().map(|(_, a)| *a).collect();
    assert_eq!(
        actions,
        vec![
            deskkit_render::ManagerUpdateAction::OpenLogs,
            deskkit_render::ManagerUpdateAction::ReportIssue
        ]
    );
    assert!(svc.startup_notice().is_some());
    let _ = fs::remove_dir_all(root);

    let root = temp_root("updated");
    let updates = root.join("updates");
    fs::create_dir_all(&updates).unwrap();
    fs::write(
        result_path(&updates),
        "outcome=updated\nfrom=0.4.0\nto=0.5.0\n",
    )
    .unwrap();
    // 主程式（v0.5.0）就是結果裡的新版
    let svc = service(&root, Fake::new(None, false), true);
    assert_eq!(svc.view().title, "已更新到 v0.5.0");
    assert_eq!(svc.view().caption, "版面與設定都已保留");
    assert_eq!(svc.view().tone, ManagerUpdateTone::Success);
    assert!(svc.startup_notice().is_none());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn auto_check_runs_at_most_daily_and_prefs_round_trip() {
    assert!(auto_check_due(0, 1_000_000));
    assert!(!auto_check_due(1_000_000, 1_000_000 + 3600));
    assert!(auto_check_due(1_000_000, 1_000_000 + 86_400));
    assert!(
        auto_check_due(2_000_000, 1_000_000),
        "clock moved backwards"
    );
    let prefs = UpdatePrefs {
        auto_check: false,
        last_check_unix: 42,
        notified_version: "0.6.0".to_string(),
        skipped_version: "0.6.1".to_string(),
    };
    assert_eq!(UpdatePrefs::parse(&prefs.to_text()), prefs);
    assert!(UpdatePrefs::parse("garbage").auto_check, "default on");
    let root = temp_root("prefs");
    let mut svc = service(&root, Fake::new(None, false), true);
    assert!(svc.view().auto_check);
    let before = svc.revision();
    let _ = svc.command(ManagerUpdateCommand::SetAutoCheck(false));
    assert!(!svc.view().auto_check);
    assert!(svc.revision() > before);
    let reloaded = service(&root, Fake::new(None, false), true);
    assert!(!reloaded.view().auto_check, "persisted");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn remaining_time_is_smoothed_and_hidden_when_unknown() {
    assert_eq!(super::eta_secs(0, 100, None), None);
    assert_eq!(
        super::eta_secs(0, 1_048_576, Some(10.0)),
        None,
        "too slow to estimate"
    );
    assert_eq!(super::eta_secs(0, 1_048_576, Some(1_048_576.0)), Some(1));
    // 一次突然變快的樣本不會讓剩餘時間跳動太大
    let rate = super::smooth_rate(Some(1_000_000.0), 4_000_000.0);
    assert!((rate - 1_900_000.0).abs() < 1.0);
}

/// 喚醒計畫（`FP-11`）：主迴圈沒有固定喚醒，自動檢查、下載進度與「N 分鐘前」都要給出確切的到期時間。
#[test]
fn next_due_covers_auto_check_progress_and_the_minute_label() {
    let root = temp_root("next-due");
    let mut svc = service(&root, Fake::new(None, false), true);
    let now = Instant::now();
    // 限時執行與壓測（`auto_allowed = false`）：管理中心關著時沒有任何到期時間
    assert_eq!(svc.next_due(now, false), None);
    // 允許自動檢查、從沒檢查過：啟動 90 秒後才檢查
    svc.auto_allowed = true;
    svc.prefs.last_check_unix = 0;
    assert_eq!(
        svc.next_due(now, false),
        Some(svc.started + AUTO_CHECK_STARTUP_DELAY)
    );
    // 背景執行緒建立失敗後退避 5 分鐘（不在每次喚醒時重試而空轉）
    svc.auto_retry_at = Some(now + AUTO_CHECK_SPAWN_BACKOFF);
    assert_eq!(
        svc.next_due(now, false),
        Some(now + AUTO_CHECK_SPAWN_BACKOFF)
    );
    svc.auto_retry_at = None;
    // 剛檢查過：約 24 小時後
    svc.prefs.last_check_unix = now_unix();
    let due = svc.next_due(now, false).expect("daily check");
    assert!(due + Duration::from_secs(2) >= now + AUTO_CHECK_INTERVAL);
    // 關閉自動檢查：沒有到期時間；管理中心開著且顯示「剛剛檢查」時等到下一個整分
    svc.prefs.auto_check = false;
    assert_eq!(svc.next_due(now, false), None);
    svc.state = UpdateState::UpToDate {
        checked_unix: now_unix(),
    };
    let minute = svc.next_due(now, true).expect("minute label");
    assert!(minute > now && minute <= now + Duration::from_secs(60));
    // 背景工作中：結果由背景執行緒叫醒；只有管理中心開著且在下載時以進度間隔更新
    let (_tx, rx) = mpsc::channel();
    svc.job = Some(rx);
    assert_eq!(svc.next_due(now, true), None);
    svc.progress = Some(Arc::new(DownloadProgress::default()));
    assert_eq!(svc.next_due(now, true), Some(now + PROGRESS_REFRESH));
    assert_eq!(svc.next_due(now, false), None);
    let _ = fs::remove_dir_all(&root);
}
