//! 預編譯 `.cwasm` 的信任紀錄。
//!
//! `.cwasm` 是 wasmtime 產生的**原生機器碼**：反序列化一份偽造的 `.cwasm` 等於執行任意原生程式碼，
//! 會繞過整個 WASM 沙盒。因此宿主只反序列化下列兩種來源的 `.cwasm`（以 `(widget-id, SHA-256)` 比對）：
//!
//! 1. **本機信任紀錄**（`%LOCALAPPDATA%\DeskKit\trusted-packages.sha256`）：只有在這台電腦上由
//!    DeskKit 的編譯器（`wgt` 或含 JIT 的宿主）從 `widget.wasm` 預編譯出 `.cwasm` 時才會寫入。
//!    WASM 位元碼本身受沙盒語意約束，本機編譯出的機器碼因此可信，不論 `.wasm` 來自何處。
//! 2. **隨主程式發行的官方清單**（主程式執行檔同一目錄的 `bundled-packages.sha256`）：由發行流程
//!    `scripts/package-release.ps1` 依實際打包的檔案產生。它與 `deskkit-app.exe` 位於同一目錄，
//!    能替換它的人本來就能直接替換主程式；套件資料夾內的任何檔案都不會被當成信任來源。
//!
//! 檔案格式（兩者相同）：每行 `<64 位小寫十六進位 SHA-256>  <widget-id>`，`#` 開頭為註解。

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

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

/// 解析信任清單文字；格式不符的行直接略過（絕不因此放寬信任）。
fn parse_entries(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?.to_ascii_lowercase();
            let id = parts.next()?;
            (parts.next().is_none() && is_sha256_hex(&hash) && is_valid_widget_id(id))
                .then(|| (id.to_string(), hash))
        })
        .collect()
}

/// 可被宿主反序列化的 `.cwasm` 集合（以 `(widget-id, SHA-256)` 為鍵）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedArtifacts {
    entries: HashSet<(String, String)>,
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
    pub fn insert(&mut self, widget_id: &str, sha256: &str) {
        self.entries
            .insert((widget_id.to_string(), sha256.to_ascii_lowercase()));
    }

    /// 併入另一個集合。
    pub fn extend(&mut self, other: Self) {
        self.entries.extend(other.entries);
    }

    /// 指定小工具的 `.cwasm` 雜湊是否受信任。
    #[must_use]
    pub fn is_trusted(&self, widget_id: &str, sha256: &str) -> bool {
        self.entries
            .contains(&(widget_id.to_string(), sha256.to_ascii_lowercase()))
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

/// 把一個**由本機編譯器產生**的 `.cwasm` 雜湊寫入本機信任紀錄（原子 `.tmp` 替換）。
///
/// 只應在本機剛以 `precompile_component` 從 `widget.wasm` 編譯出 `.cwasm` 後呼叫；
/// 絕不可用於從外部取得的 `.cwasm`。同一小工具最多保留最近 [`MAX_LOCAL_ENTRIES_PER_WIDGET`] 筆。
///
/// # Errors
/// 參數格式不符或檔案寫入失敗時回傳 [`io::Error`]。
pub fn record_local_trust(path: &Path, widget_id: &str, sha256: &str) -> io::Result<()> {
    let hash = sha256.to_ascii_lowercase();
    if !is_valid_widget_id(widget_id) || !is_sha256_hex(&hash) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid widget id or SHA-256 for trust record",
        ));
    }
    let existing = fs::read_to_string(path).unwrap_or_default();
    let mut entries: Vec<(String, String)> = parse_entries(&existing)
        .into_iter()
        .filter(|(id, h)| !(id == widget_id && *h == hash))
        .collect();
    entries.push((widget_id.to_string(), hash));
    // 每個 ID 只保留最近幾筆（新項目在後）
    let mut kept: Vec<(String, String)> = Vec::with_capacity(entries.len());
    for (idx, entry) in entries.iter().enumerate() {
        let newer_same_id = entries[idx + 1..]
            .iter()
            .filter(|(id, _)| *id == entry.0)
            .count();
        if newer_same_id < MAX_LOCAL_ENTRIES_PER_WIDGET {
            kept.push(entry.clone());
        }
    }

    let mut text = String::from(
        "# DeskKit 本機信任紀錄：只列出這台電腦從 widget.wasm 預編譯出的 widget.cwasm（SHA-256  widget-id）\n",
    );
    for (id, h) in &kept {
        let _ = writeln!(text, "{h}  {id}");
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = path.with_extension("sha256.tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn parse_ignores_malformed_lines() {
        let text = format!(
            "# comment\n{HASH_A}  com.example.a\nnot-a-hash com.example.b\n{HASH_A}\n{HASH_A} ../evil\n{HASH_A} com.x extra\n"
        );
        let trusted = TrustedArtifacts::parse(&text);
        assert_eq!(trusted.len(), 1);
        assert!(trusted.is_trusted("com.example.a", HASH_A));
        // 雜湊綁定 ID：同一份檔案冒用其他 ID 不受信任
        assert!(!trusted.is_trusted("com.example.b", HASH_A));
    }

    #[test]
    fn record_round_trips_and_prunes_per_widget() {
        let dir = env::temp_dir().join(format!("deskkit-trust-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(LOCAL_TRUST_FILE);
        assert!(record_local_trust(&path, "com.example.a", "zz").is_err());
        assert!(record_local_trust(&path, "../evil", HASH_A).is_err());

        record_local_trust(&path, "com.example.a", HASH_A).expect("record");
        record_local_trust(&path, "com.example.a", HASH_A).expect("record twice");
        let loaded = TrustedArtifacts::load_file(&path);
        assert_eq!(loaded.len(), 1);
        assert!(loaded.is_trusted("com.example.a", &HASH_A.to_ascii_uppercase()));

        for i in 0..(MAX_LOCAL_ENTRIES_PER_WIDGET + 4) {
            let hash = sha256_hex(format!("build-{i}").as_bytes());
            record_local_trust(&path, "com.example.b", &hash).expect("record b");
        }
        let loaded = TrustedArtifacts::load_file(&path);
        assert_eq!(loaded.len(), 1 + MAX_LOCAL_ENTRIES_PER_WIDGET);
        assert!(!loaded.is_trusted("com.example.b", &sha256_hex(b"build-0")));
        let newest = sha256_hex(format!("build-{}", MAX_LOCAL_ENTRIES_PER_WIDGET + 3).as_bytes());
        assert!(loaded.is_trusted("com.example.b", &newest));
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
            format!("{HASH_A}  com.example.a\n"),
        )
        .expect("write");
        let local = dir.join("local").join(LOCAL_TRUST_FILE);
        let trusted = TrustedArtifacts::load_for_host(Some(&exe_dir), &local);
        assert!(trusted.is_empty());

        fs::write(
            exe_dir.join(BUNDLED_TRUST_FILE),
            format!("{HASH_A}  com.example.a\n"),
        )
        .expect("write");
        let trusted = TrustedArtifacts::load_for_host(Some(&exe_dir), &local);
        assert!(trusted.is_trusted("com.example.a", HASH_A));
        let _ = fs::remove_dir_all(&dir);
    }
}
