use std::path::PathBuf;

use super::*;
use crate::secret_store::{Claim, load, save};

const TIME: &str = "com.deskkit.time";
const FOCUS: &str = "com.deskkit.focus";
const AI: &str = "com.deskkit.ai-usage";

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("deskkit-signins-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        Self(dir)
    }

    fn write(&self, path: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(path, "x").expect("write");
    }

    fn has(&self, path: &str) -> bool {
        self.0.join(path).exists()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn name_of(account: Account, package: &str) -> String {
    credential_of(account, package).expect("credential").name
}

/// 每個服務都對應到憑證；每個套件的登入都分開存放，AI 只有一個小工具在用。
#[test]
fn every_service_has_a_credential_and_none_is_shared_today() {
    let mut seen: Vec<String> = Vec::new();
    for group in account_services::groups() {
        let own = sign_ins_of(group.package);
        assert_eq!(own.len(), group.services.len(), "{}", group.package);
        assert_eq!(own_sign_ins(group.package, &|_| true).len(), own.len());
        for (_, _, credential) in own {
            assert!(!seen.contains(&credential.name), "{}", credential.name);
            seen.push(credential.name);
        }
    }
    assert_eq!(
        names("com.example.notes", Path::new("x"), &|_| true),
        [] as [&str; 0]
    );
}

#[test]
fn only_the_sign_ins_of_the_removed_widget_go() {
    let dir = Dir::new("own");
    let calendar = name_of(Account::CalendarGoogle, TIME);
    let tasks = name_of(Account::TodoGoogle, FOCUS);
    save(&dir.0, &calendar, "calendar-token").expect("save");
    save(&dir.0, &tasks, "tasks-token").expect("save");
    // 整併前的名稱、整併備份與它的舊版副本
    let copies = [
        "secrets/calendar-google--com_ddeskkit_dcalendar.bin".to_string(),
        "secrets/calendar-google.bin".to_string(),
        format!("backups/b/secrets/{calendar}.bin"),
        format!("backups/b/superseded/2/secrets/{calendar}.bin"),
    ];
    for copy in &copies {
        dir.write(copy);
    }
    assert_eq!(names(TIME, &dir.0, &|_| true), ["Google 日曆"]);
    forget(TIME, &dir.0, &|_| true).expect("forget");
    assert_eq!(names(TIME, &dir.0, &|_| true), [] as [&str; 0]);
    for copy in &copies {
        assert!(!dir.has(copy), "{copy}");
    }
    assert_eq!(load(&dir.0, &tasks).as_deref(), Some("tasks-token"));
}

/// 進行中的換發、已經開始的登入，以及之後才開始的登入都不能把憑證寫回來；重新安裝後可以再登入。
#[test]
fn work_under_way_never_writes_a_sign_in_back() {
    let dir = Dir::new("late");
    let name = name_of(Account::TodoMicrosoft, FOCUS);
    save(&dir.0, &name, "old").expect("save");
    let (_, mut refresh) = Claim::open(&dir.0, &name).expect("open");
    let mut sign_in = Claim::begin(&dir.0, &name).expect("begin");
    forget(FOCUS, &dir.0, &|_| true).expect("forget");
    assert!(refresh.commit(Some("rotated"), || {}).is_err());
    assert!(sign_in.commit(Some("new"), || {}).is_err());
    assert!(Claim::begin(&dir.0, &name).is_none(), "不再開始登入");
    assert!(save(&dir.0, &name, "direct").is_err());
    assert!(!dir.has(&format!("secrets/{name}.bin")));
    reopen(FOCUS, &dir.0);
    assert!(refresh.commit(Some("rotated"), || {}).is_err());
    assert!(sign_in.commit(Some("new"), || {}).is_err());
    let mut again = Claim::begin(&dir.0, &name).expect("begin");
    assert!(again.commit(Some("again"), || {}).is_ok());
    assert_eq!(load(&dir.0, &name).as_deref(), Some("again"));
}

#[test]
fn a_locked_sign_in_is_reported_not_used_and_tried_again() {
    let dir = Dir::new("locked");
    let name = name_of(Account::CalendarMicrosoft, TIME);
    save(&dir.0, &name, "token").expect("save");
    let held = secret_store::tests::lock(&dir.0.join(format!("secrets/{name}.bin")));
    assert_eq!(names(TIME, &dir.0, &|_| true), ["Microsoft 365"]);
    assert!(forget(TIME, &dir.0, &|_| true).is_err());
    drop(held);
    assert_eq!(load(&dir.0, &name), None, "說好要刪的登入不再使用");
    forget(TIME, &dir.0, &|_| true).expect("again");
    assert!(!dir.has(&format!("secrets/{name}.bin")));
}

/// AI 用量：每個服務的登入與金鑰、這台電腦的識別碼、用量快取與備份副本；晚到的結果不會重建快取。
#[test]
fn ai_usage_leaves_nothing_behind() {
    let _turn = crate::local_program::TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = Dir::new("ai");
    for service in ["codex", "openrouter", "poe"] {
        save(&dir.0, &ai_login::secret_name(service), "{}").expect("save");
    }
    save(&dir.0, "ai-host-id", "id").expect("save");
    dir.write("ai-usage.json");
    dir.write("backups/b/secrets/ai-codex.bin");
    dir.write("ai-usage-notes.txt");
    // 官方程式的選擇與工作資料夾也是 DeskKit 的
    crate::ai_login::choose_local_for_test("gemini", &dir.0).expect("choose");
    dir.write("ai-local-work/left.txt");
    assert_eq!(
        names(AI, &dir.0, &|_| true),
        ["ChatGPT / Codex", "OpenRouter", "Poe"]
    );
    forget(AI, &dir.0, &|_| true).expect("forget");
    ai_login::record_late_result(&dir.0, "codex");
    let left: Vec<_> = std::fs::read_dir(dir.0.join("secrets"))
        .expect("secrets")
        .collect();
    assert!(left.is_empty(), "{left:?}");
    assert!(!dir.has("ai-usage.json") && !dir.has("backups/b/secrets/ai-codex.bin"));
    assert!(dir.has("ai-usage-notes.txt"));
    // 解除安裝前已經開始的選擇：現在才完成也不會寫回來
    assert!(crate::ai_login::choose_local_for_test("gemini", &dir.0).is_err());
    assert!(!dir.has("ai-local-sources.json") && !dir.has("ai-local-work"));
    // 重新安裝後照常記錄
    reopen(AI, &dir.0);
    ai_login::record_late_result(&dir.0, "codex");
    assert!(dir.has("ai-usage.json"));
}

/// `secrets` 被換成指向別處的連結：不刪外面的檔案，回報失敗。
#[test]
fn a_secrets_folder_that_leads_outside_is_left_alone() {
    let dir = Dir::new("link");
    let outside = Dir::new("link-outside");
    let name = name_of(Account::CalendarGoogle, TIME);
    outside.write(&format!("{name}.bin"));
    let link = dir.0.join("backups").join("b").join("secrets");
    std::fs::create_dir_all(link.parent().expect("parent")).expect("dir");
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(&outside.0)
        .stdout(std::process::Stdio::null())
        .status();
    assert!(made.is_ok_and(|s| s.success()), "junction");
    assert!(forget(TIME, &dir.0, &|_| true).is_err());
    assert!(outside.has(&format!("{name}.bin")));
    std::fs::remove_dir(&link).expect("unlink");
}
