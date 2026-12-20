//! 預編譯 `.cwasm` 的信任紀錄。
//!
//! `.cwasm` 是 wasmtime 產生的**原生機器碼**：反序列化一份偽造的 `.cwasm` 等於執行任意原生程式碼，
//! 會繞過整個 WASM 沙盒。因此宿主只反序列化下列兩種來源的 `.cwasm`：
//!
//! 1. **本機信任紀錄**（`%LOCALAPPDATA%\DeskKit\trusted-packages.sha256`）：只有在這台電腦上由
//!    DeskKit 的編譯器（`wgt` 或含 JIT 的宿主）從 `widget.wasm` 預編譯出 `.cwasm` 時才會寫入。
//!    WASM 位元碼本身受沙盒語意約束，本機編譯出的機器碼因此可信，不論 `.wasm` 來自何處。
//! 2. **隨主程式發行的官方清單**（主程式執行檔同一目錄的 `bundled-packages.sha256`）：由發行流程
//!    `scripts/package-release.ps1` 依實際打包的檔案產生。它與 `deskkit-app.exe` 位於同一目錄，
//!    能替換它的人本來就能直接替換主程式；套件資料夾內的任何檔案都不會被當成信任來源。
//!
//! **信任綁定 Manifest**：每個項目同時記錄 `.cwasm` 與 `manifest.toml` 的 SHA-256。權限宣告在
//! `manifest.toml`，使用者同意的是那一份內容；事後改寫已安裝套件的 Manifest（例如偷加權限）會讓
//! 雜湊不符，宿主即拒絕載入（`UntrustedArtifact`），必須重新安裝並再次同意。
//!
//! 檔案格式（兩者相同）：每行 `<.cwasm SHA-256>  <manifest.toml SHA-256>  <widget-id>`
//! （皆為 64 位小寫十六進位），`#` 開頭為註解。舊版只有兩欄（`<SHA-256>  <widget-id>`）的行
//! 一律略過、視為不受信任：重新執行 `scripts\build-widgets-aot.ps1` 或重新安裝即會寫入新格式。
//!
//! 本機信任紀錄的讀改寫以 `<檔名>.lock` 跨行程排他（見 [`crate::fs_lock`]），主程式啟動的 `wgt.exe`
//! 與使用者另開的 `wgt` 同時安裝不會互相覆蓋。

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::fs_lock::{FileLock, lock_path_for};

/// 等待本機信任紀錄鎖的上限。
const TRUST_LOCK_TIMEOUT: Duration = Duration::from_secs(10);
/// 鎖檔存在超過這麼久即視為遺留（持有者被強制結束）。持有鎖的區段只做一次小檔案讀改寫。
const TRUST_LOCK_STALE_AFTER: Duration = Duration::from_secs(30);

/// 隨主程式發行之官方套件雜湊清單檔名（位於主程式執行檔同一目錄）。
pub const BUNDLED_TRUST_FILE: &str = "bundled-packages.sha256";
/// 本機信任紀錄檔名（位於 `%LOCALAPPDATA%\DeskKit\`）。
pub const LOCAL_TRUST_FILE: &str = "trusted-packages.sha256";
/// 本機信任紀錄中，每個小工具 ID 最多保留的雜湊數（開發時反覆重建不會讓檔案無限成長）。
pub const MAX_LOCAL_ENTRIES_PER_WIDGET: usize = 16;

/// 計算位元組的 SHA-256，回傳 64 位小寫十六進位字串。
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_valid_widget_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// 一筆信任項目：小工具 ID、`.cwasm` 雜湊、`manifest.toml` 雜湊（雜湊皆為小寫）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TrustEntry {
    widget_id: String,
    cwasm_sha256: String,
    manifest_sha256: String,
}

impl TrustEntry {
    fn new(widget_id: &str, cwasm_sha256: &str, manifest_sha256: &str) -> Self {
        Self {
            widget_id: widget_id.to_string(),
            cwasm_sha256: cwasm_sha256.to_ascii_lowercase(),
            manifest_sha256: manifest_sha256.to_ascii_lowercase(),
        }
    }
}

/// 解析信任清單文字；格式不符的行（含舊版兩欄格式）直接略過（絕不因此放寬信任）。
fn parse_entries(text: &str) -> Vec<TrustEntry> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let cwasm = parts.next()?.to_ascii_lowercase();
            let manifest = parts.next()?.to_ascii_lowercase();
            let id = parts.next()?;
            (parts.next().is_none()
                && is_sha256_hex(&cwasm)
                && is_sha256_hex(&manifest)
                && is_valid_widget_id(id))
            .then(|| TrustEntry::new(id, &cwasm, &manifest))
        })
        .collect()
}

/// 可被宿主反序列化的 `.cwasm` 集合（以 `(widget-id, .cwasm SHA-256, manifest.toml SHA-256)` 為鍵）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedArtifacts {
    entries: HashSet<TrustEntry>,
}

impl TrustedArtifacts {
    /// 空集合（不信任任何 `.cwasm`）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 由清單文字解析。
    #[must_use]
    pub fn parse(text: &str) -> Self {
        Self {
            entries: parse_entries(text).into_iter().collect(),
        }
    }

    /// 讀取清單檔；檔案不存在或無法讀取時回傳空集合。
    #[must_use]
    pub fn load_file(path: &Path) -> Self {
        fs::read_to_string(path)
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// 載入宿主執行時的完整信任集合：`exe_dir` 內的官方清單 + 本機信任紀錄。
    #[must_use]
    pub fn load_for_host(exe_dir: Option<&Path>, local_trust_path: &Path) -> Self {
        let mut trusted = Self::load_file(local_trust_path);
        if let Some(dir) = exe_dir {
            trusted.extend(Self::load_file(&dir.join(BUNDLED_TRUST_FILE)));
        }
        trusted
    }

    /// 加入單一項目（雜湊以小寫儲存）。
    pub fn insert(&mut self, widget_id: &str, cwasm_sha256: &str, manifest_sha256: &str) {
        self.entries
            .insert(TrustEntry::new(widget_id, cwasm_sha256, manifest_sha256));
    }

    /// 併入另一個集合。
    pub fn extend(&mut self, other: Self) {
        self.entries.extend(other.entries);
    }

    /// 指定小工具的 `.cwasm` 與 `manifest.toml` 組合是否受信任（三者必須同時相符）。
    #[must_use]
    pub fn is_trusted(&self, widget_id: &str, cwasm_sha256: &str, manifest_sha256: &str) -> bool {
        self.entries
            .contains(&TrustEntry::new(widget_id, cwasm_sha256, manifest_sha256))
    }

    /// 項目數。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否為空集合。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// 本機信任紀錄的預設位置（`%LOCALAPPDATA%\DeskKit\trusted-packages.sha256`）。
#[must_use]
pub fn default_local_trust_path() -> PathBuf {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        let trimmed = local_app_data.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join("DeskKit")
                .join(LOCAL_TRUST_FILE);
        }
    }
    PathBuf::from(LOCAL_TRUST_FILE)
}

/// 把一個**由本機編譯器產生**的 `.cwasm` 雜湊連同它所屬 `manifest.toml` 的雜湊寫入本機信任紀錄。
///
/// 只應在本機剛以 `precompile_component` 從 `widget.wasm` 編譯出 `.cwasm` 後呼叫；
/// 絕不可用於從外部取得的 `.cwasm`。同一小工具最多保留最近 [`MAX_LOCAL_ENTRIES_PER_WIDGET`] 筆。
///
/// 讀改寫以 `<path>.lock` 跨行程排他，寫入採同目錄暫存檔再 `rename` 覆蓋（不會留下半份檔案）。
///
/// # Errors
/// 參數格式不符、等待鎖逾時或檔案寫入失敗時回傳 [`io::Error`]。
pub fn record_local_trust(
    path: &Path,
    widget_id: &str,
    cwasm_sha256: &str,
    manifest_sha256: &str,
) -> io::Result<()> {
    let entry = TrustEntry::new(widget_id, cwasm_sha256, manifest_sha256);
    if !is_valid_widget_id(widget_id)
        || !is_sha256_hex(&entry.cwasm_sha256)
        || !is_sha256_hex(&entry.manifest_sha256)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid widget id or SHA-256 for trust record",
        ));
    }
    let _lock = FileLock::acquire(
        &lock_path_for(path),
        TRUST_LOCK_TIMEOUT,
        TRUST_LOCK_STALE_AFTER,
    )?;
    let existing = fs::read_to_string(path).unwrap_or_default();
    let mut entries: Vec<TrustEntry> = parse_entries(&existing)
        .into_iter()
        .filter(|e| *e != entry)
        .collect();
    entries.push(entry);
    // 每個 ID 只保留最近幾筆（新項目在後）
    let mut kept: Vec<&TrustEntry> = Vec::with_capacity(entries.len());
    for (idx, current) in entries.iter().enumerate() {
        let newer_same_id = entries[idx + 1..]
            .iter()
            .filter(|e| e.widget_id == current.widget_id)
            .count();
        if newer_same_id < MAX_LOCAL_ENTRIES_PER_WIDGET {
            kept.push(current);
        }
    }

    write_entries_atomic(path, &kept)
}

/// 以同目錄暫存檔再 `rename` 的方式重寫信任紀錄（呼叫端須已持有鎖）。
fn write_entries_atomic(path: &Path, entries: &[&TrustEntry]) -> io::Result<()> {
    let mut text = String::from(
        "# DeskKit 本機信任紀錄：只列出這台電腦從 widget.wasm 預編譯出的 widget.cwasm\n# 格式：<widget.cwasm SHA-256>  <manifest.toml SHA-256>  <widget-id>\n",
    );
    for e in entries {
        let _ = writeln!(
            text,
            "{}  {}  {}",
            e.cwasm_sha256, e.manifest_sha256, e.widget_id
        );
    }
    // 走 crate 統一的 atomic_file（同目錄 tmp → sync_all → rename 覆蓋），
    // 確保斷電後信任檔不會殘留空或舊內容；失敗時清掉暫存檔。
    if let Some(err) = crate::atomic_file::write_atomic(path, text.as_bytes(), false)? {
        return Err(err);
    }
    Ok(())
}

/// 從本機信任紀錄移除指定小工具的全部項目（移除第三方套件時呼叫）；回傳移除了幾筆。
///
/// 檔案不存在或沒有該 ID 的項目時不寫檔、回傳 `0`。
///
/// # Errors
/// ID 格式不符、等待鎖逾時或檔案寫入失敗時回傳 [`io::Error`]。
pub fn remove_local_trust(path: &Path, widget_id: &str) -> io::Result<usize> {
    if !is_valid_widget_id(widget_id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid widget id for trust record",
        ));
    }
    if !path.is_file() {
        return Ok(0);
    }
    let _lock = FileLock::acquire(
        &lock_path_for(path),
        TRUST_LOCK_TIMEOUT,
        TRUST_LOCK_STALE_AFTER,
    )?;
    let existing = fs::read_to_string(path)?;
    let entries = parse_entries(&existing);
    let kept: Vec<&TrustEntry> = entries
        .iter()
        .filter(|e| e.widget_id != widget_id)
        .collect();
    let removed = entries.len() - kept.len();
    if removed > 0 {
        write_entries_atomic(path, &kept)?;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HASH_M: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn parse_ignores_malformed_and_legacy_lines() {
        let text = format!(
            "# comment\n{HASH_A}  {HASH_M}  com.example.a\n{HASH_A}  com.example.legacy\nnot-a-hash {HASH_M} com.example.b\n{HASH_A}\n{HASH_A} {HASH_M} ../evil\n{HASH_A} {HASH_M} com.x extra\n"
        );
        let trusted = TrustedArtifacts::parse(&text);
        assert_eq!(trusted.len(), 1);
        assert!(trusted.is_trusted("com.example.a", HASH_A, HASH_M));
        // 雜湊綁定 ID：同一份檔案冒用其他 ID 不受信任
        assert!(!trusted.is_trusted("com.example.b", HASH_A, HASH_M));
        // 綁定 Manifest：同一份 .cwasm 配上改過的 manifest.toml 不受信任
        assert!(!trusted.is_trusted("com.example.a", HASH_A, &sha256_hex(b"edited")));
        // 舊版兩欄格式的項目不受信任
        assert!(!trusted.is_trusted("com.example.legacy", HASH_A, HASH_M));
    }

    #[test]
    fn record_rewrites_legacy_file_into_the_new_format() {
        let dir = env::temp_dir().join(format!("deskkit-trust-legacy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(LOCAL_TRUST_FILE);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(&path, format!("{HASH_A}  com.example.legacy\n")).expect("legacy");
        assert!(TrustedArtifacts::load_file(&path).is_empty());
        record_local_trust(&path, "com.example.legacy", HASH_A, HASH_M).expect("record");
        let loaded = TrustedArtifacts::load_file(&path);
        assert_eq!(loaded.len(), 1);
        assert!(loaded.is_trusted("com.example.legacy", HASH_A, HASH_M));
        assert!(!lock_path_for(&path).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_drops_only_the_given_widget() {
        let dir = env::temp_dir().join(format!("deskkit-trust-remove-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(LOCAL_TRUST_FILE);
        assert_eq!(
            remove_local_trust(&path, "com.example.a").expect("no file"),
            0
        );
        record_local_trust(&path, "com.example.a", HASH_A, HASH_M).expect("a");
        let other = sha256_hex(b"other");
        record_local_trust(&path, "com.example.a", &other, HASH_M).expect("a2");
        record_local_trust(&path, "com.example.b", HASH_A, HASH_M).expect("b");
        assert!(remove_local_trust(&path, "../evil").is_err());
        assert_eq!(
            remove_local_trust(&path, "com.example.a").expect("remove"),
            2
        );
        let loaded = TrustedArtifacts::load_file(&path);
        assert_eq!(loaded.len(), 1);
        assert!(loaded.is_trusted("com.example.b", HASH_A, HASH_M));
        assert_eq!(
            remove_local_trust(&path, "com.example.a").expect("again"),
            0
        );
        assert!(!lock_path_for(&path).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_round_trips_and_prunes_per_widget() {
        let dir = env::temp_dir().join(format!("deskkit-trust-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(LOCAL_TRUST_FILE);
        assert!(record_local_trust(&path, "com.example.a", "zz", HASH_M).is_err());
        assert!(record_local_trust(&path, "com.example.a", HASH_A, "zz").is_err());
        assert!(record_local_trust(&path, "../evil", HASH_A, HASH_M).is_err());

        record_local_trust(&path, "com.example.a", HASH_A, HASH_M).expect("record");
        record_local_trust(&path, "com.example.a", HASH_A, HASH_M).expect("record twice");
        let loaded = TrustedArtifacts::load_file(&path);
        assert_eq!(loaded.len(), 1);
        assert!(loaded.is_trusted(
            "com.example.a",
            &HASH_A.to_ascii_uppercase(),
            &HASH_M.to_ascii_uppercase()
        ));

        for i in 0..(MAX_LOCAL_ENTRIES_PER_WIDGET + 4) {
            let hash = sha256_hex(format!("build-{i}").as_bytes());
            record_local_trust(&path, "com.example.b", &hash, HASH_M).expect("record b");
        }
        let loaded = TrustedArtifacts::load_file(&path);
        assert_eq!(loaded.len(), 1 + MAX_LOCAL_ENTRIES_PER_WIDGET);
        assert!(!loaded.is_trusted("com.example.b", &sha256_hex(b"build-0"), HASH_M));
        let newest = sha256_hex(format!("build-{}", MAX_LOCAL_ENTRIES_PER_WIDGET + 3).as_bytes());
        assert!(loaded.is_trusted("com.example.b", &newest, HASH_M));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_records_from_many_threads_are_all_kept() {
        const THREADS: usize = 4;
        const PER_THREAD: usize = 50;
        let dir = env::temp_dir().join(format!("deskkit-trust-race-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(LOCAL_TRUST_FILE);
        std::thread::scope(|scope| {
            for t in 0..THREADS {
                let path = &path;
                scope.spawn(move || {
                    for i in 0..PER_THREAD {
                        // 每筆用不同 ID，不受每 ID 最多 16 筆的限制影響
                        let id = format!("com.example.t{t}-{i}");
                        let hash = sha256_hex(id.as_bytes());
                        record_local_trust(path, &id, &hash, HASH_M).expect("record");
                    }
                });
            }
        });
        let loaded = TrustedArtifacts::load_file(&path);
        assert_eq!(loaded.len(), THREADS * PER_THREAD);
        for t in 0..THREADS {
            for i in 0..PER_THREAD {
                let id = format!("com.example.t{t}-{i}");
                assert!(
                    loaded.is_trusted(&id, &sha256_hex(id.as_bytes()), HASH_M),
                    "{id} lost"
                );
            }
        }
        assert!(!lock_path_for(&path).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_trust_only_reads_bundled_list_from_exe_dir() {
        let dir = env::temp_dir().join(format!("deskkit-trust-host-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let exe_dir = dir.join("app");
        let packages = exe_dir.join("packages").join("com.example.a");
        fs::create_dir_all(&packages).expect("mkdir");
        // 套件資料夾內的清單不是信任來源
        fs::write(
            packages.join(BUNDLED_TRUST_FILE),
            format!("{HASH_A}  {HASH_M}  com.example.a\n"),
        )
        .expect("write");
        let local = dir.join("local").join(LOCAL_TRUST_FILE);
        let trusted = TrustedArtifacts::load_for_host(Some(&exe_dir), &local);
        assert!(trusted.is_empty());

        fs::write(
            exe_dir.join(BUNDLED_TRUST_FILE),
            format!("{HASH_A}  {HASH_M}  com.example.a\n"),
        )
        .expect("write");
        let trusted = TrustedArtifacts::load_for_host(Some(&exe_dir), &local);
        assert!(trusted.is_trusted("com.example.a", HASH_A, HASH_M));
        let _ = fs::remove_dir_all(&dir);
    }
}
