use std::collections::BTreeMap;

use super::*;

/// 假的使用者資料夾：每個環境變數各有一個子資料夾。
struct Home {
    dir: PathBuf,
    path: Vec<PathBuf>,
}

impl Home {
    fn new(name: &str) -> Self {
        let id = std::process::id();
        let dir = std::env::temp_dir().join(format!("deskkit-find-{name}-{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        Self {
            dir,
            path: Vec::new(),
        }
    }

    fn put(&self, file: &str, text: &str) -> PathBuf {
        let file = self.dir.join(file);
        std::fs::create_dir_all(file.parent().expect("parent")).expect("dir");
        std::fs::write(&file, text).expect("write");
        file
    }

    fn find(&self, service: &str, chosen: Option<&Path>) -> Option<(PathBuf, Install)> {
        let var = |name: &str| Some(self.dir.join(name));
        let around = Surroundings {
            var: &var,
            path: self.path.clone(),
            reachable: |path| !path.to_string_lossy().contains("offline"),
        };
        program(service).expect("program").find(chosen, &around)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 每一種安裝方式都找得到，而且是真正的執行檔，不是指令檔。
#[test]
fn every_kind_of_install_is_found() {
    for (service, file, install) in [
        (
            "gemini",
            r"LOCALAPPDATA\agy\bin\agy.exe",
            Install::Installer,
        ),
        (
            "claude",
            r"USERPROFILE\.local\bin\claude.exe",
            Install::Installer,
        ),
        (
            "claude",
            r"LOCALAPPDATA\Microsoft\WinGet\Links\claude.exe",
            Install::WinGet,
        ),
        (
            "claude",
            r"APPDATA\npm\node_modules\@anthropic-ai\claude-code\bin\claude.exe",
            Install::Npm,
        ),
        (
            "codex",
            r"LOCALAPPDATA\Programs\OpenAI\Codex\bin\codex.exe",
            Install::Installer,
        ),
        (
            "codex",
            r"LOCALAPPDATA\Microsoft\WinGet\Links\codex.exe",
            Install::WinGet,
        ),
        (
            "codex",
            r"APPDATA\npm\node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe",
            Install::Npm,
        ),
        (
            "codex",
            r"LOCALAPPDATA\OpenAI\Codex\bin\0a1b2c\codex.exe",
            Install::DesktopApp,
        ),
    ] {
        let home = Home::new("kinds");
        assert_eq!(home.find(service, None), None, "{file}");
        let exe = home.put(file, "MZ");
        assert_eq!(home.find(service, None), Some((exe, install)), "{file}");
        // 同名的指令檔不是執行檔
        home.put(file, "@echo off");
        assert_eq!(home.find(service, None), None, "{file}");
    }
}

/// npm 裝在別的地方：由 `PATH` 中的指令檔找到旁邊的套件；相對路徑與空資料夾不採用。
#[test]
fn a_shim_on_the_path_leads_to_the_native_program() {
    let mut home = Home::new("shim");
    home.path = vec![PathBuf::from("relative"), home.dir.join("node")];
    let native = home.put(
        r"node\node_modules\@anthropic-ai\claude-code\bin\claude.exe",
        "MZ",
    );
    assert_eq!(home.find("claude", None), None, "沒有指令檔就不看");
    let shim = home.put(r"node\claude.cmd", "@echo off");
    let expected = Some((native.clone(), Install::Npm));
    assert_eq!(home.find("claude", None), expected);
    let claude = program("claude").expect("claude");
    assert_eq!(claude.accept(&shim), Some(native.clone()));
    assert_eq!(claude.accept(&native), Some(native));
    assert_eq!(program("codex").expect("codex").accept(&shim), None);
    let other = home.put("claude.exe", "@echo off");
    assert_eq!(claude.accept(&other), None);
    // 執行檔直接放在 `PATH` 裡
    let plain = home.put(r"node\codex.exe", "MZ");
    let expected = Some((plain, Install::Path));
    assert_eq!(home.find("codex", None), expected);
}

/// 離線的網路磁碟機：指令檔、執行檔與選過的位置都不去看，也不會被採用。
#[test]
fn unreachable_places_are_skipped() {
    let mut home = Home::new("far");
    home.path = vec![home.dir.join("offline")];
    home.put(
        r"offline\node_modules\@anthropic-ai\claude-code\bin\claude.exe",
        "MZ",
    );
    home.put(r"offline\claude.cmd", "@echo off");
    let far = home.put(r"offline\codex.exe", "MZ");
    assert_eq!(home.find("claude", None), None);
    assert_eq!(home.find("codex", Some(&far)), None);
    home.put(r"offline\bin\0a\codex.exe", "MZ");
    assert_eq!(home.find("codex", None), None);
}

/// 會把不認得的指令當成問題的程式，一定有最低版本。
#[test]
fn programs_that_take_a_prompt_have_a_minimum_version() {
    for (service, least) in [("codex", [0, 48, 0]), ("claude", [2, 1, 41])] {
        let min = program(service).expect("program").min_version;
        assert!(min.is_some_and(|min| min >= least), "{service}");
    }
}

/// 使用者選的位置優先；檔案不見了就照一般的方式找。
#[test]
fn the_chosen_place_comes_first() {
    let home = Home::new("chosen");
    let usual = home.put(r"LOCALAPPDATA\agy\bin\agy.exe", "MZ");
    let mine = home.put(r"tools\agy.exe", "MZ");
    let found = home.find("gemini", Some(&mine));
    assert_eq!(found, Some((mine.clone(), Install::Chosen)));
    std::fs::remove_file(&mine).expect("remove");
    let found = home.find("gemini", Some(&mine));
    assert_eq!(found, Some((usual, Install::Installer)));
}

/// 新增程式只要加一列：識別碼不重複、都是目錄裡的服務，登入指令不是空的。
#[test]
fn the_table_is_consistent() {
    let mut seen = BTreeMap::new();
    for p in all() {
        assert!(seen.insert(p.service, p.exe).is_none(), "{}", p.service);
        assert!(crate::accounts::Account::from_service(p.service).is_some());
        let extension = Path::new(p.exe).extension();
        assert!(extension.is_some_and(|e| e == "exe") && !p.login.is_empty());
        // 套件裡的執行檔可能依處理器命名，但一定是原生程式
        let native = |file: &&str| Path::new(file).extension().is_some_and(|e| e == "exe");
        assert!(p.npm.iter().all(native));
        assert!(p.places.iter().all(|place| !place.folder.starts_with('\\')));
    }
}
