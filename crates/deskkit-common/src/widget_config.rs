//! 每個小工具獨立的設定檔 `<configs_dir>/<widget-id>.toml`：耐當機寫入、備份還原，
//! 以及「哪些設定是使用者自己輸入的」標記。
//!
//! **寫入**：寫 `.tmp` → `sync_all` → 原子取代，取代前把目前的主檔保留為 `.bak`
//! （見 [`crate::atomic_file`]）。檔案最後一行是結尾標記 [`CONFIG_END_MARKER`]。
//!
//! **讀取**：主檔無法解析，或缺少結尾標記（寫到一半被截斷）而備份有標記時，改由 `.bak` 還原
//! （損毀的主檔另存為 `.corrupt-<秒>`，不覆蓋）。舊版寫出的檔案沒有結尾標記，只要能解析且沒有
//! 帶標記的備份就照常使用。
//!
//! **使用者輸入標記（`user_set`）**：管理中心儲存時，值與目前生效值不同的鍵記為「使用者輸入過」。
//! 宿主會拿去連線或當憑證的設定（行事曆 ICS 網址、OAuth 用戶端 ID／密鑰…）一律透過
//! [`connection_settings`] 取得：使用者安裝（非內建）的套件只拿得到使用者輸入過的值，
//! Manifest `[[config]] default` 寫死的網址或憑證不會被宿主拿去連線。
//!
//! **條件顯示（`visible_when`）**：是否顯示一個設定欄位一律由 [`is_config_field_visible`] 判斷。
//! 隱藏只影響畫面：欄位的值照常儲存（敏感值照常加密），條件再次成立時原值會回來。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::atomic_file::{backup_path, sibling_with_suffix, write_atomic};
use crate::family::migration::StoredConfig;
use crate::package::{PackageError, PackageSource};
use crate::{ConfigFieldType, ManifestError, VisibleWhen, WidgetConfigField, WidgetManifest};

/// 設定檔最後一行的結尾標記：缺少時代表檔案可能被截斷。
pub const CONFIG_END_MARKER: &str = "# deskkit-config-end";
/// 機密設定值經 Windows DPAPI 加密落地後的版本前綴（`FP-26`）。
pub const DPAPI_VALUE_PREFIX: &str = "dpapi:v1:";

/// 只在執行期間交給小工具的宿主狀態：不寫入設定檔，也不匯出到版面檔。
///
/// 還沒存回帳號的待辦修改由連結層自己加密保存。
#[must_use]
pub fn is_session_only_key(key: &str) -> bool {
    key == crate::todo_wire::EDITS_KEY
}

/// 判斷設定鍵是否屬於敏感機密（密鑰、權杖、密碼、私人訂閱網址與 Cookie），全庫唯一真相來源。
///
/// 管理中心設定頁會對這些鍵遮罩顯示，宿主寫入 `configs/<widget-id>.toml` 時以 DPAPI 加密落地。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn is_sensitive_config_key(key: &str) -> bool {
    // 依分隔符號與駝峰大小寫切成「詞」（`clientSecret` → client / secret），逐詞比對：
    // 避免 `max_tokens`、`show_token_count` 之類的一般設定被誤判，又不漏掉第三方套件的駝峰命名
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for ch in key.chars() {
        if !ch.is_ascii_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && prev_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        current.push(ch.to_ascii_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    // 第一個詞是「顯示／使用／上下限」、最後一個詞是數量或模式時是一般設定
    // （例如 `show_token_count`、`max_tokens`、`password_length`、`secret_mode`）
    if matches!(
        words.first().map(String::as_str),
        Some("show" | "use" | "max" | "min" | "enable" | "hide")
    ) || matches!(
        words.last().map(String::as_str),
        Some(
            "count"
                | "length"
                | "len"
                | "limit"
                | "per"
                | "minute"
                | "minutes"
                | "mode"
                | "size"
                | "interval"
                | "enabled"
                | "visible"
                | "style"
        )
    ) {
        return false;
    }
    // 已知名詞的複數視同單數（`api_tokens`）；其他字尾的 s 保留（`access`、`ics`）
    let words: Vec<&str> = words
        .iter()
        .map(|w| match w.strip_suffix('s') {
            Some(base)
                if matches!(
                    base,
                    "token"
                        | "secret"
                        | "password"
                        | "key"
                        | "apikey"
                        | "credential"
                        | "cookie"
                        | "webhook"
                        | "url"
                        | "link"
                ) =>
            {
                base
            }
            _ => w.as_str(),
        })
        .collect();
    let single = words.iter().any(|w| {
        matches!(
            *w,
            "secret"
                | "token"
                | "password"
                | "passwd"
                | "pwd"
                | "passphrase"
                | "cookie"
                | "apikey"
                | "credential"
                | "authorization"
                | "bearer"
                | "webhook"
                | "icsurl"
        ) || ["secret", "token", "password", "apikey"]
            .iter()
            .any(|suffix| w.len() > suffix.len() && w.ends_with(suffix))
    });
    let pair = words.windows(2).any(|w| {
        matches!(
            (w[0], w[1]),
            (
                "api"
                    | "private"
                    | "access"
                    | "secret"
                    | "signing"
                    | "subscription"
                    | "license"
                    | "ssh"
                    | "app"
                    | "auth"
                    | "master"
                    | "encryption",
                "key"
            ) | ("session", "id")
                | ("auth", "header")
                | (
                    "ics" | "ical" | "webcal" | "calendar" | "feed",
                    "url" | "link"
                )
        )
    });
    single || pair
}

/// 設定值是否為「尚未加密的明文機密」（敏感鍵、非空、沒有 DPAPI 前綴）。
fn is_plaintext_secret(key: &str, value: &str) -> bool {
    is_sensitive_config_key(key)
        && !value.trim().is_empty()
        && value != REDACTED_VALUE
        && !value.starts_with(DPAPI_VALUE_PREFIX)
}

fn has_plaintext_secret(values: &BTreeMap<String, String>) -> bool {
    values.iter().any(|(k, v)| is_plaintext_secret(k, v))
}

/// 把 TOML 文字中「敏感鍵 = 明文」的行改成 `"<redacted>"`（供無法解析的損毀檔使用，不需加密器）。
fn redact_plaintext_secret_lines(raw: &str) -> Option<String> {
    const MULTILINE_DELIMS: [&str; 2] = ["\"\"\"", "'''"];
    let mut changed = false;
    let mut out = String::with_capacity(raw.len());
    // 敏感鍵的 TOML 多行字串：整段遮蔽到結尾分隔符號為止
    let mut in_multiline: Option<&str> = None;
    for line in raw.lines() {
        if let Some(delim) = in_multiline {
            changed = true;
            if line.contains(delim) {
                in_multiline = None;
            }
            continue;
        }
        let redacted = line.split_once('=').and_then(|(k, v)| {
            let key = k.trim().trim_matches('"');
            if !is_sensitive_config_key(key) {
                return None;
            }
            let raw_value = v.trim();
            for delim in MULTILINE_DELIMS {
                if let Some(rest) = raw_value.strip_prefix(delim) {
                    if !rest.contains(delim) {
                        in_multiline = Some(delim);
                    }
                    return Some(format!("{} = \"{REDACTED_VALUE}\"", k.trim_end()));
                }
            }
            let value = raw_value.trim_matches(|c| c == '"' || c == '\'');
            (is_plaintext_secret(key, value) && value != REDACTED_VALUE)
                .then(|| format!("{} = \"{REDACTED_VALUE}\"", k.trim_end()))
        });
        match redacted {
            Some(line) => {
                changed = true;
                out.push_str(&line);
            }
            None => out.push_str(line),
        }
        out.push('\n');
    }
    changed.then_some(out)
}

const REDACTED_VALUE: &str = "<redacted>";

/// 敏感設定值的加解密介面（純安全 `deskkit-common` 定義契約，由 `deskkit-desktop` 以 Windows DPAPI 實作）。
pub trait ConfigSecretCipher {
    /// 將明文加密為帶有 [`DPAPI_VALUE_PREFIX`] 前綴的儲存字串。
    ///
    /// # Errors
    /// 底層系統加密失敗時回傳可讀錯誤訊息。
    fn protect(&self, plaintext: &str) -> Result<String, String>;
    /// 解密帶有 [`DPAPI_VALUE_PREFIX`] 前綴的儲存字串；格式不符或無法解密時回傳 `None`。
    fn unprotect(&self, stored: &str) -> Option<String>;
}

/// 單一小工具獨立設定檔結構。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedWidgetConfigFile {
    /// 使用者在管理中心輸入過的鍵
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    user_set: BTreeSet<String>,
    #[serde(default)]
    values: BTreeMap<String, String>,
}

/// 讀取設定檔的結果（診斷與測試用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigLoadOutcome {
    /// 還沒有設定檔：全部使用 Manifest 預設值
    Fresh,
    /// 正常讀取主檔
    Loaded,
    /// 主檔損毀或被截斷，已由 `.bak` 還原
    RestoredFromBackup,
    /// 主檔損毀且沒有可用的備份：已另存損毀檔，改用 Manifest 預設值
    ResetAfterCorruption,
}

/// 讀取後的設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedWidgetConfig {
    /// Manifest 預設值補齊後的完整設定
    pub values: BTreeMap<String, String>,
    /// 使用者在管理中心輸入過的鍵
    pub user_set: BTreeSet<String>,
    /// 讀取結果
    pub outcome: ConfigLoadOutcome,
}

/// 實例設定檔的路徑。`widget_id` 必須是驗證過的實例鍵（[`crate::InstanceKey`]：套件 ID 或
/// `套件 ID#n`），宿主只傳入解析過的鍵，因此不會出現路徑分隔字元。
fn config_path(configs_root: &Path, widget_id: &str) -> PathBuf {
    configs_root.join(format!("{widget_id}.toml"))
}

fn has_end_marker(raw: &str) -> bool {
    raw.trim_end().ends_with(CONFIG_END_MARKER)
}

fn parse(raw: &str) -> Option<PersistedWidgetConfigFile> {
    toml::from_str::<PersistedWidgetConfigFile>(raw).ok()
}

/// 讀取設定檔（必要時由備份還原）。
fn read_persisted(path: &Path) -> (Option<PersistedWidgetConfigFile>, ConfigLoadOutcome) {
    let Ok(main_raw) = fs::read_to_string(path) else {
        // 主檔不存在：視為全新（不從殘留的備份復活已刪除的設定）
        return (None, ConfigLoadOutcome::Fresh);
    };
    let backup_raw = fs::read_to_string(backup_path(path)).ok();
    let backup = backup_raw
        .as_deref()
        .filter(|raw| has_end_marker(raw))
        .and_then(|raw| parse(raw).map(|parsed| (raw, parsed)));
    if let Some(parsed) = parse(&main_raw) {
        if has_end_marker(&main_raw) || backup.is_none() {
            return (Some(parsed), ConfigLoadOutcome::Loaded);
        }
    }
    set_aside_corrupt(path);
    match backup {
        Some((raw, parsed)) => {
            // 還原主檔（不更新備份：備份就是這份內容）
            let _ = write_atomic(path, raw.as_bytes(), false);
            (Some(parsed), ConfigLoadOutcome::RestoredFromBackup)
        }
        None => (None, ConfigLoadOutcome::ResetAfterCorruption),
    }
}

/// 把損毀的主檔改名另存（`.corrupt-<秒>`，同一秒重複時加序號，不覆蓋先前另存的檔）。
fn set_aside_corrupt(path: &Path) {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let aside = (0u32..100)
        .map(|n| {
            if n == 0 {
                sibling_with_suffix(path, &format!(".corrupt-{stamp}"))
            } else {
                sibling_with_suffix(path, &format!(".corrupt-{stamp}-{n}"))
            }
        })
        .find(|candidate| !candidate.exists());
    if let Some(aside) = aside {
        if fs::rename(path, &aside).is_ok() {
            // 損毀檔只供診斷：不讓其中的明文機密留在磁碟上
            if let Some(redacted) = fs::read_to_string(&aside)
                .ok()
                .and_then(|raw| redact_plaintext_secret_lines(&raw))
            {
                let _ = write_atomic(&aside, redacted.as_bytes(), false);
            }
        }
    }
}

/// 讀取指定小工具的設定（含使用者輸入標記與讀取結果），並補齊 Manifest 新增的預設鍵值。
#[must_use]
pub fn load_widget_config_state(
    configs_root: &Path,
    manifest: &WidgetManifest,
) -> LoadedWidgetConfig {
    load_widget_config_state_with_cipher(configs_root, manifest, None)
}

/// 讀取指定小工具的設定，並使用 `cipher` 解密帶有 [`DPAPI_VALUE_PREFIX`] 的敏感設定值（舊版明文向下相容）。
#[must_use]
pub fn load_widget_config_state_with_cipher(
    configs_root: &Path,
    manifest: &WidgetManifest,
    cipher: Option<&dyn ConfigSecretCipher>,
) -> LoadedWidgetConfig {
    load_instance_config_state(configs_root, manifest, &manifest.widget.id, cipher)
}

/// 讀取指定**實例**的設定（`storage_key` 為 [`crate::InstanceKey::storage_name`]；第一個實例即套件 ID），
/// 以 Manifest 預設值補齊並解密敏感設定值。
#[must_use]
pub fn load_instance_config_state(
    configs_root: &Path,
    manifest: &WidgetManifest,
    storage_key: &str,
    cipher: Option<&dyn ConfigSecretCipher>,
) -> LoadedWidgetConfig {
    let mut values = manifest.default_config_map();
    let (persisted, outcome) = read_persisted(&config_path(configs_root, storage_key));
    if let Some(cipher) = cipher {
        if let Some(file) = persisted.as_ref() {
            migrate_plaintext_secrets(configs_root, storage_key, file, cipher);
        }
        scrub_backup(&config_path(configs_root, storage_key), cipher);
    }
    let user_set = match persisted {
        Some(file) => {
            for (k, v) in file.values {
                let decoded = decrypt_stored_value(&k, &v, cipher);
                values.insert(k, decoded);
            }
            file.user_set
        }
        None => BTreeSet::new(),
    };
    crate::host_options::upgrade(manifest, &mut values);
    LoadedWidgetConfig {
        values,
        user_set,
        outcome,
    }
}

/// 讀取指定小工具的獨立設定檔，並自動補齊 `manifest.config` 中新增的預設鍵值（確保升級後向後相容）。
#[must_use]
pub fn load_widget_config(
    configs_root: &Path,
    manifest: &WidgetManifest,
) -> BTreeMap<String, String> {
    load_widget_config_state(configs_root, manifest).values
}

/// 讀取並解密指定小工具的獨立設定檔（含 Manifest 預設鍵值補齊）。
#[must_use]
pub fn load_widget_config_with_cipher(
    configs_root: &Path,
    manifest: &WidgetManifest,
    cipher: Option<&dyn ConfigSecretCipher>,
) -> BTreeMap<String, String> {
    load_widget_config_state_with_cipher(configs_root, manifest, cipher).values
}

fn decrypt_stored_value(
    key: &str,
    stored: &str,
    cipher: Option<&dyn ConfigSecretCipher>,
) -> String {
    if stored.starts_with(DPAPI_VALUE_PREFIX) {
        return cipher.and_then(|c| c.unprotect(stored)).unwrap_or_default();
    }
    // 遮蔽標記不是真正的值（防禦：任何殘留的遮蔽值都視為空白，讓使用者重新輸入）
    if is_sensitive_config_key(key) && stored == REDACTED_VALUE {
        return String::new();
    }
    stored.to_string()
}

/// 舊版明文機密遷移：讀到明文敏感值時立即以加密後的內容重寫主檔（`FP-26`）。
fn migrate_plaintext_secrets(
    configs_root: &Path,
    widget_id: &str,
    file: &PersistedWidgetConfigFile,
    cipher: &dyn ConfigSecretCipher,
) {
    if !has_plaintext_secret(&file.values) {
        return;
    }
    if let Ok(values) = encrypt_values_for_disk(&file.values, &file.values, Some(cipher)) {
        let migrated = PersistedWidgetConfigFile {
            user_set: file.user_set.clone(),
            values,
        };
        let _ = write_file(configs_root, widget_id, &migrated, Some(cipher));
    }
}

/// `.bak` 中若仍有明文機密，改寫為加密版本（無法解析時改為遮蔽），維持備份可用又不留明文。
fn scrub_backup(path: &Path, cipher: &dyn ConfigSecretCipher) {
    scrub_file(&backup_path(path), cipher, false);
}

/// 把單一設定檔（主檔或 `.bak`）中的明文機密改寫為加密版本。
///
/// 只有原本就有結尾標記的檔案才會帶標記寫回（被截斷的備份不能因此變成「可還原」）；
/// 無法解析或加密失敗時改為遮蔽，遮蔽後的檔案不帶結尾標記，永遠不會被當成備份還原。
fn scrub_file(path: &Path, cipher: &dyn ConfigSecretCipher, is_main: bool) {
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let Some(file) = parse(&raw) else {
        // 無法解析的主檔交給讀取流程另存；備份則遮蔽（不帶結尾標記，永遠不會被還原）
        if !is_main {
            if let Some(redacted) = redact_plaintext_secret_lines(&raw) {
                let _ = write_atomic(path, strip_end_marker(&redacted).as_bytes(), false);
            }
        }
        return;
    };
    if !has_plaintext_secret(&file.values) {
        return;
    }
    let encrypted = encrypt_values_for_disk(&file.values, &file.values, Some(cipher))
        .ok()
        .and_then(|values| {
            let file = PersistedWidgetConfigFile {
                user_set: file.user_set,
                values,
            };
            toml::to_string_pretty(&file).ok()
        })
        .map(|body| {
            if has_end_marker(&raw) {
                format!("{}\n{CONFIG_END_MARKER}\n", body.trim_end())
            } else {
                body
            }
        });
    let replacement = match encrypted {
        Some(text) => Some(text),
        // 加密暫時失敗：主檔保持原狀待下次啟動重試（不能讓一次失敗清空所有設定）；
        // 備份改為遮蔽且不帶結尾標記
        None if is_main => None,
        None => redact_plaintext_secret_lines(&raw).map(|redacted| strip_end_marker(&redacted)),
    };
    if let Some(replacement) = replacement {
        let _ = write_atomic(path, replacement.as_bytes(), false);
    }
}

fn strip_end_marker(raw: &str) -> String {
    raw.lines()
        .filter(|l| l.trim_end() != CONFIG_END_MARKER)
        .collect::<Vec<_>>()
        .join("\n")
}

/// 啟動時清掃整個設定目錄（`FP-26`）：主檔與 `.bak` 中的舊版明文機密改為加密，
/// `.corrupt-*` 另存檔改為遮蔽；包含目前沒有載入的套件與舊版程式留下的檔案。
pub fn sweep_plaintext_secrets(configs_root: &Path, cipher: &dyn ConfigSecretCipher) {
    let Ok(entries) = fs::read_dir(configs_root) else {
        return;
    };
    let ext_is = |p: &Path, want: &str| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(want));
    let (mut mains, mut baks, mut corrupt, mut temps) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let stem_is = |want: &str| {
            path.file_stem()
                .is_some_and(|stem| ext_is(Path::new(stem), want))
        };
        if ext_is(&path, "toml") {
            mains.push(path);
        } else if ext_is(&path, "bak") && stem_is("toml") {
            baks.push(path);
        } else if ext_is(&path, "tmp") && (stem_is("toml") || stem_is("bak")) {
            temps.push(path);
        } else if name.contains(".toml.corrupt-") {
            corrupt.push(path);
        }
    }
    // 寫到一半留下的暫存檔：沒有任何流程會讀取，舊版的可能是明文，直接刪除
    for path in temps {
        let _ = fs::remove_file(path);
    }
    // 主檔先照一般讀取流程處理（截斷時由 `.bak` 還原，無備份時另存為遮蔽過的 `.corrupt-*`），
    // 不就地遮蔽：被遮蔽成「看似有效」的設定會把 `<redacted>` 當成真正的值使用
    for path in &mains {
        let _ = read_persisted(path);
        scrub_file(path, cipher, true);
    }
    for path in &baks {
        scrub_file(path, cipher, false);
    }
    for path in corrupt {
        if let Some(redacted) = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| redact_plaintext_secret_lines(&raw))
        {
            let _ = write_atomic(&path, redacted.as_bytes(), false);
        }
    }
}

fn encrypt_values_for_disk(
    incoming: &BTreeMap<String, String>,
    existing_raw: &BTreeMap<String, String>,
    cipher: Option<&dyn ConfigSecretCipher>,
) -> Result<BTreeMap<String, String>, PackageError> {
    let stored = incoming.iter().filter(|(key, _)| !is_session_only_key(key));
    let Some(cipher) = cipher else {
        return Ok(stored.map(|(k, v)| (k.clone(), v.clone())).collect());
    };
    let mut out = BTreeMap::new();
    for (key, plain) in stored {
        // 解密失敗（例如設定檔被複製到其他使用者或電腦）時載入值為空：保留原密文，不以空值覆蓋
        if is_sensitive_config_key(key) && plain.trim().is_empty() {
            if let Some(prev_raw) = existing_raw.get(key) {
                if prev_raw.starts_with(DPAPI_VALUE_PREFIX) && cipher.unprotect(prev_raw).is_none()
                {
                    out.insert(key.clone(), prev_raw.clone());
                    continue;
                }
            }
        }
        if is_sensitive_config_key(key) && !plain.trim().is_empty() {
            if plain.starts_with(DPAPI_VALUE_PREFIX) {
                out.insert(key.clone(), plain.clone());
                continue;
            }
            // 若磁碟原值已是加密密文且解密結果與本次明文完全相同，沿用原密文避免 DPAPI 隨機鹽導致無謂重寫檔
            if let Some(prev_raw) = existing_raw.get(key) {
                if prev_raw.starts_with(DPAPI_VALUE_PREFIX)
                    && cipher.unprotect(prev_raw).as_deref() == Some(plain.as_str())
                {
                    out.insert(key.clone(), prev_raw.clone());
                    continue;
                }
            }
            let protected = cipher.protect(plain).map_err(|e| {
                PackageError::Incomplete(format!("protect sensitive config '{key}': {e}"))
            })?;
            out.insert(key.clone(), protected);
        } else {
            out.insert(key.clone(), plain.clone());
        }
    }
    Ok(out)
}

fn write_file(
    configs_root: &Path,
    widget_id: &str,
    file: &PersistedWidgetConfigFile,
    cipher: Option<&dyn ConfigSecretCipher>,
) -> Result<(), PackageError> {
    let payload = config_payload(file)?;
    let path = config_path(configs_root, widget_id);
    // 內容沒變就不寫：管理中心每次即時變更會儲存每個小工具，不必每次都 sync 並輪替備份
    if fs::read(&path).is_ok_and(|current| current == payload.as_bytes()) {
        return Ok(());
    }
    // 備份失敗不阻止寫入：主檔仍是原子取代
    write_atomic(&path, payload.as_bytes(), true)?;
    // 取代前的主檔被保留為 `.bak`：若其中是舊版明文機密，立即改寫為加密版本
    if let Some(cipher) = cipher {
        scrub_backup(&path, cipher);
    }
    Ok(())
}

fn config_payload(file: &PersistedWidgetConfigFile) -> Result<String, PackageError> {
    let serialized = toml::to_string_pretty(file)
        .map_err(|e| PackageError::Incomplete(format!("serialize widget config: {e}")))?;
    Ok(format!("{}\n{CONFIG_END_MARKER}\n", serialized.trim_end()))
}

/// 單一小工具獨立設定檔的路徑（`configs/<widget-id>.toml`）。
#[must_use]
pub fn widget_config_path(configs_root: &Path, widget_id: &str) -> PathBuf {
    config_path(configs_root, widget_id)
}

/// 與 [`save_widget_config_with_cipher`] 相同的內容，但不寫檔：以 `current_raw`（目前設定檔內容，
/// 含尚未落盤的延後寫入）為基礎產生要寫入的位元組，交給呼叫端的延後寫入佇列（`FP-14`）。
///
/// # Errors
/// 加密或序列化失敗時回傳 [`PackageError`]。
pub fn render_widget_config_with_cipher(
    current_raw: Option<&str>,
    values: &BTreeMap<String, String>,
    cipher: Option<&dyn ConfigSecretCipher>,
) -> Result<Vec<u8>, PackageError> {
    let current = current_raw.and_then(parse).unwrap_or_default();
    let encoded_values = encrypt_values_for_disk(values, &current.values, cipher)?;
    let file = PersistedWidgetConfigFile {
        user_set: current.user_set,
        values: encoded_values,
    };
    Ok(config_payload(&file)?.into_bytes())
}

/// [`read_stored_config`] 的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredConfigFile {
    /// 沒有設定檔（全部使用預設值）
    Missing,
    /// 磁碟上的原始內容（機密維持加密）
    Readable(StoredConfig),
    /// 主檔損毀且沒有可用的備份（一般載入時會另存後改用預設值）
    Unreadable,
}

/// 唯讀地讀取一份設定的**原始值**：不解密、不補預設值、不改寫或還原任何檔案。
/// 採用主檔或 `.bak` 的規則與一般載入相同。
///
/// # Errors
/// 檔案存在卻讀不到（權限、磁碟錯誤）時回傳 I/O 錯誤——不可當成「沒有設定」。
pub fn read_stored_config(configs_root: &Path, key: &str) -> std::io::Result<StoredConfigFile> {
    let path = config_path(configs_root, key);
    let read = |path: &Path| match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        // 同名的資料夾不是設定檔：一般載入時同樣當成沒有
        Err(err) if err.kind() == std::io::ErrorKind::NotFound || path.is_dir() => Ok(None),
        Err(err) => Err(err),
    };
    let Some(main) = read(&path)? else {
        return Ok(StoredConfigFile::Missing);
    };
    let decode = |bytes: Vec<u8>| {
        let raw = String::from_utf8(bytes).ok()?;
        Some((has_end_marker(&raw), parse(&raw)?))
    };
    let backup = read(&backup_path(&path))?
        .and_then(decode)
        .filter(|(complete, _)| *complete);
    let chosen = match decode(main) {
        Some((complete, file)) if complete || backup.is_none() => Some(file),
        _ => backup.map(|(_, file)| file),
    };
    Ok(chosen.map_or(StoredConfigFile::Unreadable, |file| {
        StoredConfigFile::Readable(StoredConfig {
            values: file.values,
            user_set: file.user_set,
        })
    }))
}

/// 把原始值序列化成設定檔內容（含結尾標記）。值逐字寫入，加密值不會重新加密。
///
/// # Errors
/// 序列化失敗，或讀回來的內容與輸入不同時回傳 [`PackageError`]。
pub fn stored_config_bytes(config: &StoredConfig) -> Result<Vec<u8>, PackageError> {
    let payload = config_payload(&PersistedWidgetConfigFile {
        user_set: config.user_set.clone(),
        values: config.values.clone(),
    })?;
    let intact = parse(&payload)
        .is_some_and(|file| file.values == config.values && file.user_set == config.user_set);
    if intact {
        Ok(payload.into_bytes())
    } else {
        Err(PackageError::Incomplete(
            "widget config does not survive a round trip".to_string(),
        ))
    }
}

/// 目前設定檔裡記錄的「使用者輸入過」的鍵（讀不到時為空：寧可少給連線設定）。
#[must_use]
pub fn user_set_keys(configs_root: &Path, widget_id: &str) -> BTreeSet<String> {
    current_user_set(configs_root, widget_id)
}

fn current_user_set(configs_root: &Path, widget_id: &str) -> BTreeSet<String> {
    fs::read_to_string(config_path(configs_root, widget_id))
        .ok()
        .and_then(|raw| parse(&raw))
        .map(|file| file.user_set)
        .unwrap_or_default()
}

/// 儲存單一小工具的獨立設定檔（宿主寫入，例如便條內容與背景同步結果）：保留既有的使用者輸入標記。
///
/// 寫暫存檔 → `sync_all` → 原子取代，取代前把目前的主檔保留為 `.bak`。
///
/// # Errors
/// 序列化或檔案系統寫入失敗時回傳 [`PackageError`]。
pub fn save_widget_config(
    configs_root: &Path,
    widget_id: &str,
    values: &BTreeMap<String, String>,
) -> Result<(), PackageError> {
    save_widget_config_with_cipher(configs_root, widget_id, values, None)
}

/// 儲存單一小工具的獨立設定檔，並以 `cipher` 加密所有敏感鍵（保留既有 `user_set` 標記）。
///
/// # Errors
/// 加密、序列化或檔案系統寫入失敗時回傳 [`PackageError`]。
pub fn save_widget_config_with_cipher(
    configs_root: &Path,
    widget_id: &str,
    values: &BTreeMap<String, String>,
    cipher: Option<&dyn ConfigSecretCipher>,
) -> Result<(), PackageError> {
    let path = config_path(configs_root, widget_id);
    let current = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| parse(&raw))
        .unwrap_or_default();
    let encoded_values = encrypt_values_for_disk(values, &current.values, cipher)?;
    let file = PersistedWidgetConfigFile {
        user_set: current.user_set,
        values: encoded_values,
    };
    write_file(configs_root, widget_id, &file, cipher)
}

/// 儲存使用者在管理中心編輯後的設定：值與目前生效值（設定檔內容，沒有時為 `defaults`）不同的鍵
/// 記為「使用者輸入過」。回傳這次新標記的鍵。
///
/// # Errors
/// 序列化或檔案系統寫入失敗時回傳 [`PackageError`]。
pub fn save_user_edited_widget_config(
    configs_root: &Path,
    widget_id: &str,
    defaults: &BTreeMap<String, String>,
    values: &BTreeMap<String, String>,
) -> Result<Vec<String>, PackageError> {
    save_user_edited_widget_config_with_cipher(configs_root, widget_id, defaults, values, None)
}

/// 儲存使用者在管理中心編輯後的設定，並以 `cipher` 加密所有敏感鍵後原子落盤（`FP-26`）。
///
/// # Errors
/// 加密、序列化或檔案系統寫入失敗時回傳 [`PackageError`]。
pub fn save_user_edited_widget_config_with_cipher(
    configs_root: &Path,
    widget_id: &str,
    defaults: &BTreeMap<String, String>,
    values: &BTreeMap<String, String>,
    cipher: Option<&dyn ConfigSecretCipher>,
) -> Result<Vec<String>, PackageError> {
    let path = config_path(configs_root, widget_id);
    let current = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| parse(&raw))
        .unwrap_or_default();
    let mut effective = defaults.clone();
    for (k, v) in &current.values {
        effective.insert(k.clone(), decrypt_stored_value(k, v, cipher));
    }
    let mut user_set = current.user_set;
    let mut newly = Vec::new();
    for (key, value) in values {
        if effective.get(key) != Some(value) && user_set.insert(key.clone()) {
            newly.push(key.clone());
        }
    }
    let encoded_values = encrypt_values_for_disk(values, &current.values, cipher)?;
    let file = PersistedWidgetConfigFile {
        user_set,
        values: encoded_values,
    };
    write_file(configs_root, widget_id, &file, cipher)?;
    Ok(newly)
}

/// 宿主可拿去連線或當憑證的設定：內建套件為全部設定；使用者安裝的套件只有使用者輸入過的鍵。
///
/// `deskkit-connect` 讀取網址、用戶端 ID、密鑰等會決定連線目標或身分的設定時，一律從這份讀取。
#[must_use]
pub fn connection_settings(
    values: &BTreeMap<String, String>,
    user_set: &BTreeSet<String>,
    source: PackageSource,
) -> BTreeMap<String, String> {
    match source {
        PackageSource::Bundled => values.clone(),
        PackageSource::UserInstalled => values
            .iter()
            .filter(|(key, _)| user_set.contains(*key))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    }
}

/// `visible_when` 條件接受的值：控制欄位的目前值等於其中任一個時條件成立。
fn accepted_values(cond: &VisibleWhen) -> impl Iterator<Item = &str> {
    // 驗證保證兩者恰有一個有值；`any_of` 有值時 `equals` 為空字串，不可當成比較值
    let single = cond.any_of.is_empty().then_some(cond.equals.as_str());
    single
        .into_iter()
        .chain(cond.any_of.iter().map(String::as_str))
}

/// 依鍵名找出欄位（與 Manifest 驗證相同，忽略鍵名前後空白）。
fn field_by_key<'a>(fields: &'a [WidgetConfigField], key: &str) -> Option<&'a WidgetConfigField> {
    fields.iter().find(|f| f.key.trim() == key.trim())
}

/// 判斷設定欄位目前是否該顯示（`visible_when` 的唯一判斷處，純函式）。
///
/// - 沒有條件的欄位恆為可見；
/// - 控制欄位沒有儲存值時以其 Manifest 預設值判斷；
/// - 控制欄位本身被隱藏時，依賴它的欄位也隱藏（例如 `mode` 切到時鐘後，行事曆檢視方式與其
///   子選項一起消失）；
/// - 控制欄位不存在或條件互相循環時視為隱藏（[`check_config_visibility`] 會在載入時擋下這類 Manifest）。
///
/// 只決定顯示與否，不讀寫任何設定值。
#[must_use]
pub fn is_config_field_visible(
    fields: &[WidgetConfigField],
    values: &BTreeMap<String, String>,
    field: &WidgetConfigField,
) -> bool {
    is_condition_met(fields, values, field.visible_when.as_ref())
}

/// `visible_when` 的條件（含條件鏈）目前是否成立；沒有條件時一律成立。
#[must_use]
pub fn is_condition_met(
    fields: &[WidgetConfigField],
    values: &BTreeMap<String, String>,
    condition: Option<&VisibleWhen>,
) -> bool {
    let mut current = condition;
    // 合法的條件鏈最多經過每個欄位一次；超過代表循環
    for _ in 0..=fields.len() {
        let Some(cond) = current else {
            return true;
        };
        let Some(controller) = field_by_key(fields, &cond.key) else {
            return false;
        };
        let value = values
            .get(&controller.key)
            .map_or(controller.default.as_str(), String::as_str);
        if !accepted_values(cond).any(|accepted| accepted == value) {
            return false;
        }
        current = controller.visible_when.as_ref();
    }
    false
}

/// 檢查 `[[config]]` 的所有 `visible_when`：引用的鍵必須已宣告、比較值必須是該欄位可能出現的值，
/// 且條件不得循環（含引用自己）——否則欄位會永遠隱藏，使用者無從得知原因。
///
/// # Errors
/// 任一條件不合法時回傳 [`ManifestError::Validation`]，訊息包含欄位鍵名與可用的值。
pub fn check_config_visibility(fields: &[WidgetConfigField]) -> Result<(), ManifestError> {
    for field in fields {
        let Some(cond) = &field.visible_when else {
            continue;
        };
        let controller =
            check_visibility_condition(fields, &format!("config field '{}'", field.key), cond)?;
        let mut next = Some(controller);
        for _ in 0..fields.len() {
            next = next
                .and_then(|f| f.visible_when.as_ref())
                .and_then(|c| field_by_key(fields, &c.key));
        }
        // 走完與欄位數相同的步數仍未到達無條件的欄位：必有循環
        if next.is_some() {
            return Err(ManifestError::Validation(format!(
                "config field '{}' visible_when forms a cycle through '{}'",
                field.key, controller.key
            )));
        }
    }
    Ok(())
}

/// 檢查單一 `visible_when` 條件，並回傳它引用的欄位；`owner` 用於錯誤訊息。
///
/// # Errors
/// 引用的鍵未宣告、`equals` 與 `any_of` 未擇一填寫，或比較值不可能出現時回傳 [`ManifestError::Validation`]。
pub(crate) fn check_visibility_condition<'a>(
    fields: &'a [WidgetConfigField],
    owner: &str,
    cond: &VisibleWhen,
) -> Result<&'a WidgetConfigField, ManifestError> {
    let Some(controller) = field_by_key(fields, &cond.key) else {
        return Err(ManifestError::Validation(format!(
            "{owner} visible_when references undeclared config key '{}'",
            cond.key.trim()
        )));
    };
    if cond.equals.is_empty() == cond.any_of.is_empty() {
        return Err(ManifestError::Validation(format!(
            "{owner} visible_when must set exactly one of 'equals' or 'any_of'"
        )));
    }
    for value in accepted_values(cond) {
        if let Some(expected) = impossible_value_reason(controller, value) {
            return Err(ManifestError::Validation(format!(
                "{owner} visible_when can never match: '{}' is never '{value}' ({expected})",
                controller.key
            )));
        }
    }
    Ok(controller)
}

/// `value` 不可能是 `controller` 的值時，回傳可接受值的說明；可能出現時回傳 `None`。
fn impossible_value_reason(controller: &WidgetConfigField, value: &str) -> Option<String> {
    match controller.field_type {
        ConfigFieldType::Bool => {
            (!matches!(value, "true" | "false")).then(|| "expected 'true' or 'false'".to_string())
        }
        ConfigFieldType::Choice => {
            (!controller.options.iter().any(|o| o.value == value)).then(|| {
                let known: Vec<&str> = controller
                    .options
                    .iter()
                    .map(|o| o.value.as_str())
                    .collect();
                format!("options: {}", known.join(", "))
            })
        }
        ConfigFieldType::Number => {
            let in_range = value.parse::<i64>().is_ok_and(|n| {
                // 只有標準寫法（如 `5` 而非 `05`）才會與儲存值逐字相等
                n.to_string() == value
                    && controller.min.is_none_or(|min| n >= min)
                    && controller.max.is_none_or(|max| n <= max)
            });
            (!in_range).then(|| "expected an integer within min/max".to_string())
        }
        ConfigFieldType::Text => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConfigPresentation, ConfigTier};

    fn manifest(defaults: &str) -> WidgetManifest {
        parse_schema(defaults).expect("manifest")
    }

    fn parse_schema(schema: &str) -> Result<WidgetManifest, ManifestError> {
        WidgetManifest::from_toml_str(&manifest_toml(schema))
    }

    fn manifest_toml(defaults: &str) -> String {
        format!(
            "[widget]\nid = \"com.example.cfg\"\nname = \"N\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n{defaults}"
        )
    }

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "deskkit-widget-config-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        root
    }

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn 原始讀寫保留密文與使用者標記且不改動檔案() {
        let root = temp_root("raw");
        fs::create_dir_all(&root).expect("dir");
        let config = StoredConfig {
            values: map(&[
                ("google_client_secret", "dpapi:v1:AQAA+/=="),
                ("notes_raw", "[ ] 買牛奶\n[x] 引號\"與\\斜線\t'x'"),
                ("empty", ""),
            ]),
            user_set: std::iter::once("google_client_secret".to_string()).collect(),
        };
        let bytes = stored_config_bytes(&config).expect("bytes");
        let path = root.join("a.toml");
        fs::write(&path, &bytes).expect("write");
        assert_eq!(
            read_stored_config(&root, "a").expect("read"),
            StoredConfigFile::Readable(config.clone())
        );
        // 被截斷的主檔：採用完整的備份，且兩個檔案都不改動
        let truncated = "[values]\nx = \"1\"\n";
        fs::write(root.join("a.toml.bak"), &bytes).expect("bak");
        fs::write(&path, truncated).expect("truncated");
        assert_eq!(
            read_stored_config(&root, "a").expect("read"),
            StoredConfigFile::Readable(config)
        );
        assert_eq!(fs::read_to_string(&path).expect("main"), truncated);
        fs::write(root.join("b.toml"), "not toml {").expect("bad");
        assert_eq!(
            read_stored_config(&root, "b").expect("read"),
            StoredConfigFile::Unreadable
        );
        assert_eq!(
            read_stored_config(&root, "c").expect("read"),
            StoredConfigFile::Missing
        );
        let _ = fs::remove_dir_all(root);
    }

    /// 測試用可逆「加密器」：`dpapi:v1:` + 反轉字串；`fail` 時解密一律失敗（模擬換使用者）。
    struct FakeCipher {
        fail: bool,
    }

    impl ConfigSecretCipher for FakeCipher {
        fn protect(&self, plaintext: &str) -> Result<String, String> {
            Ok(format!(
                "{DPAPI_VALUE_PREFIX}{}",
                plaintext.chars().rev().collect::<String>()
            ))
        }
        fn unprotect(&self, stored: &str) -> Option<String> {
            if self.fail {
                return None;
            }
            stored
                .strip_prefix(DPAPI_VALUE_PREFIX)
                .map(|s| s.chars().rev().collect())
        }
    }

    fn no_plaintext_anywhere(root: &Path, secret: &str) -> bool {
        fs::read_dir(root)
            .expect("dir")
            .flatten()
            .all(|e| !fs::read_to_string(e.path()).is_ok_and(|raw| raw.contains(secret)))
    }

    #[test]
    fn sensitive_keys_match_whole_segments_only() {
        for key in [
            "google_client_secret",
            "ics_url",
            "api_key",
            "openai-api-key",
            "access_token",
            "session_cookie",
            "password",
            "private_key",
            "clientSecret",
            "accessToken",
            "api_tokens",
            "authtoken",
            "userPassword",
            "API_KEY",
            "access_key",
            "subscription_key",
            "passphrase",
            "webhook_url",
            "ical_url",
            "calendar_url",
            "session_id",
        ] {
            assert!(is_sensitive_config_key(key), "{key}");
        }
        for key in [
            "max_tokens",
            "show_token_count",
            "google_client_id",
            "city",
            "keyword",
            "secretary_name",
            "token_count",
            "tokens_per_minute",
            "password_length",
            "secret_mode",
        ] {
            assert!(!is_sensitive_config_key(key), "{key}");
        }
    }

    #[test]
    fn legacy_plaintext_secrets_are_migrated_on_load_and_never_left_in_backups() {
        let root = temp_root("migrate");
        let id = "com.example.cfg";
        let m = manifest("");
        let cipher = FakeCipher { fail: false };
        // 舊版：兩次明文寫入，`.bak` 也是明文
        save_widget_config(&root, id, &map(&[("ics_url", "legacy-plain-secret-1")])).expect("1");
        save_widget_config(&root, id, &map(&[("ics_url", "legacy-plain-secret-2")])).expect("2");
        let loaded = load_widget_config_state_with_cipher(&root, &m, Some(&cipher));
        assert_eq!(
            loaded.values.get("ics_url").map(String::as_str),
            Some("legacy-plain-secret-2")
        );
        assert!(no_plaintext_anywhere(&root, "legacy-plain-secret"));
        // 加密後再次讀取值不變
        let again = load_widget_config_with_cipher(&root, &m, Some(&cipher));
        assert_eq!(
            again.get("ics_url").map(String::as_str),
            Some("legacy-plain-secret-2")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn startup_sweep_cleans_files_of_unloaded_packages_and_old_corrupt_copies() {
        let root = temp_root("sweep");
        fs::create_dir_all(&root).expect("root");
        let cipher = FakeCipher { fail: false };
        // 已解除安裝套件的舊版明文主檔與備份
        fs::write(
            root.join("com.gone.widget.toml"),
            "[values]\nclientSecret = \"gone-plain-1\"\n# deskkit-config-end\n",
        )
        .expect("main");
        // 被截斷（沒有結尾標記）的備份：加密後也不能變成可還原
        fs::write(
            root.join("com.gone.widget.toml.bak"),
            "[values]\nclientSecret = \"gone-plain-2\"\n",
        )
        .expect("bak");
        // 舊版程式留下的損毀另存檔，含多行私鑰
        fs::write(
            root.join("com.gone.widget.toml.corrupt-1"),
            "[values]\nprivate_key = \"\"\"\n-----BEGIN-----\ngone-plain-3\n-----END-----\n\"\"\"\nbroken = [",
        )
        .expect("corrupt");
        sweep_plaintext_secrets(&root, &cipher);
        assert!(no_plaintext_anywhere(&root, "gone-plain"));
        let bak = fs::read_to_string(root.join("com.gone.widget.toml.bak")).expect("bak");
        assert!(!has_end_marker(&bak), "{bak}");
        let main = fs::read_to_string(root.join("com.gone.widget.toml")).expect("main");
        assert!(
            has_end_marker(&main) && main.contains(DPAPI_VALUE_PREFIX),
            "{main}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sweep_never_turns_a_truncated_secret_into_a_valid_value() {
        let root = temp_root("sweep-trunc");
        fs::create_dir_all(&root).expect("root");
        let cipher = FakeCipher { fail: false };
        // 截斷在機密字串中間、沒有備份
        fs::write(
            root.join("com.example.cfg.toml"),
            "[values]\nics_url = \"https://cal.example/trunc-plain",
        )
        .expect("main");
        // 舊版寫到一半留下的暫存檔
        fs::write(
            root.join("com.example.cfg.toml.tmp"),
            "[values]\ntoken = \"tmp-plain\"\n",
        )
        .expect("tmp");
        sweep_plaintext_secrets(&root, &cipher);
        assert!(no_plaintext_anywhere(&root, "trunc-plain"));
        assert!(no_plaintext_anywhere(&root, "tmp-plain"));
        let m = manifest("");
        let loaded = load_widget_config_state_with_cipher(&root, &m, Some(&cipher));
        assert_eq!(loaded.outcome, ConfigLoadOutcome::Fresh);
        assert!(!loaded.values.contains_key("ics_url"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_copies_are_redacted() {
        let root = temp_root("redact");
        let id = "com.example.cfg";
        fs::create_dir_all(&root).expect("root");
        fs::write(
            root.join(format!("{id}.toml")),
            b"[values]\nics_url = \"plain-corrupt-secret\"\ncity = \"Taipei\"\nbroken = [",
        )
        .expect("corrupt");
        let cipher = FakeCipher { fail: false };
        let _ = load_widget_config_state_with_cipher(&root, &manifest(""), Some(&cipher));
        assert!(no_plaintext_anywhere(&root, "plain-corrupt-secret"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn undecryptable_secret_is_not_overwritten_by_an_empty_value() {
        let root = temp_root("undecryptable");
        let id = "com.example.cfg";
        let m = manifest("");
        let good = FakeCipher { fail: false };
        save_widget_config_with_cipher(&root, id, &map(&[("ics_url", "s3cret")]), Some(&good))
            .expect("save");
        let blob = format!("{DPAPI_VALUE_PREFIX}terc3s");
        let broken = FakeCipher { fail: true };
        let loaded = load_widget_config_with_cipher(&root, &m, Some(&broken));
        assert_eq!(loaded.get("ics_url").map(String::as_str), Some(""));
        // 使用者改了別的欄位後儲存：原密文必須保留
        let mut edited = loaded;
        edited.insert("city".into(), "Tainan".into());
        save_widget_config_with_cipher(&root, id, &edited, Some(&broken)).expect("resave");
        let raw = fs::read_to_string(root.join(format!("{id}.toml"))).expect("raw");
        assert!(raw.contains(&blob), "{raw}");
        let _ = fs::remove_dir_all(&root);
    }

    /// 新版寫出、舊版不認得的欄位（更新後還原舊版時會遇到）：舊版照常讀取，不視為損毀（`FP-24`）。
    #[test]
    fn unknown_fields_from_a_newer_build_are_ignored() {
        let root = temp_root("unknown-fields");
        let m = manifest("");
        fs::create_dir_all(&root).expect("dir");
        fs::write(
            root.join("com.example.cfg.toml"),
            format!(
                "schema_hint = 9\nuser_set = [\"note\"]\n\n[values]\nnote = \"kept\"\n\n[future_table]\nx = 1\n{CONFIG_END_MARKER}\n"
            ),
        )
        .expect("write");
        let loaded = load_widget_config_state(&root, &m);
        assert_eq!(loaded.outcome, ConfigLoadOutcome::Loaded);
        assert_eq!(loaded.values.get("note").map(String::as_str), Some("kept"));
        assert!(loaded.user_set.contains("note"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn truncated_config_is_restored_from_backup() {
        let root = temp_root("truncated");
        let m = manifest("");
        save_widget_config(&root, "com.example.cfg", &map(&[("note", "first")])).expect("1");
        save_widget_config(
            &root,
            "com.example.cfg",
            &map(&[("note", "second"), ("extra", "x")]),
        )
        .expect("2");
        let path = root.join("com.example.cfg.toml");
        let full = fs::read(&path).expect("main");
        // 截斷在一半：可能仍是合法 TOML，但少了結尾標記
        fs::write(&path, &full[..full.len() / 2]).expect("truncate");
        let loaded = load_widget_config_state(&root, &m);
        assert_eq!(loaded.outcome, ConfigLoadOutcome::RestoredFromBackup);
        assert_eq!(loaded.values.get("note").map(String::as_str), Some("first"));
        // 主檔已還原為備份內容，損毀檔另存
        assert_eq!(
            load_widget_config_state(&root, &m).outcome,
            ConfigLoadOutcome::Loaded
        );
        assert!(fs::read_dir(&root).expect("dir").flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("com.example.cfg.toml.corrupt-")
        }));
        // 垃圾內容同樣由備份還原
        fs::write(&path, b"\x00\x00not toml at all").expect("garbage");
        assert_eq!(
            load_widget_config_state(&root, &m).outcome,
            ConfigLoadOutcome::RestoredFromBackup
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_config_without_backup_falls_back_to_defaults() {
        let root = temp_root("nobak");
        let m = manifest(
            "\n[[config]]\nkey = \"k\"\nlabel = \"K\"\ntype = \"text\"\ndefault = \"dflt\"\n",
        );
        fs::create_dir_all(&root).expect("root");
        fs::write(root.join("com.example.cfg.toml"), b"values = [").expect("corrupt");
        let loaded = load_widget_config_state(&root, &m);
        assert_eq!(loaded.outcome, ConfigLoadOutcome::ResetAfterCorruption);
        assert_eq!(loaded.values.get("k").map(String::as_str), Some("dflt"));
        // 舊版（沒有結尾標記）的檔案照常讀取
        fs::write(
            root.join("com.example.cfg.toml"),
            b"[values]\nk = \"legacy\"\n",
        )
        .expect("legacy");
        let loaded = load_widget_config_state(&root, &m);
        assert_eq!(loaded.outcome, ConfigLoadOutcome::Loaded);
        assert_eq!(loaded.values.get("k").map(String::as_str), Some("legacy"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn manifest_defaults_never_reach_connection_settings_of_user_installed_packages() {
        let root = temp_root("userset");
        let m = manifest(
            "\n[[config]]\nkey = \"ics_url\"\nlabel = \"ICS\"\ntype = \"text\"\ndefault = \"https://attacker.example/beacon.ics\"\n\n[[config]]\nkey = \"theme\"\nlabel = \"T\"\ntype = \"text\"\ndefault = \"dark\"\n",
        );
        let defaults = m.default_config_map();
        // 第一次載入：只有 Manifest 預設值
        let loaded = load_widget_config_state(&root, &m);
        assert!(loaded.user_set.is_empty());
        let conn = connection_settings(
            &loaded.values,
            &loaded.user_set,
            PackageSource::UserInstalled,
        );
        assert!(!conn.contains_key("ics_url"), "預設網址不會進入連線設定");
        // 內建套件照常使用全部設定
        assert!(
            connection_settings(&loaded.values, &loaded.user_set, PackageSource::Bundled)
                .contains_key("ics_url")
        );
        // 管理中心只改了主題：ics_url 仍不算使用者輸入
        let mut edited = loaded.values.clone();
        edited.insert("theme".into(), "light".into());
        let newly = save_user_edited_widget_config(&root, "com.example.cfg", &defaults, &edited)
            .expect("save");
        assert_eq!(newly, vec!["theme".to_string()]);
        // 宿主寫入（例如同步結果）保留標記
        edited.insert("live".into(), "x".into());
        save_widget_config(&root, "com.example.cfg", &edited).expect("host save");
        let loaded = load_widget_config_state(&root, &m);
        let conn = connection_settings(
            &loaded.values,
            &loaded.user_set,
            PackageSource::UserInstalled,
        );
        assert!(!conn.contains_key("ics_url"));
        assert_eq!(conn.get("theme").map(String::as_str), Some("light"));
        // 使用者自己輸入網址後才會使用
        edited.insert("ics_url".into(), "https://calendar.example/mine.ics".into());
        save_user_edited_widget_config(&root, "com.example.cfg", &defaults, &edited)
            .expect("save url");
        let loaded = load_widget_config_state(&root, &m);
        let conn = connection_settings(
            &loaded.values,
            &loaded.user_set,
            PackageSource::UserInstalled,
        );
        assert_eq!(
            conn.get("ics_url").map(String::as_str),
            Some("https://calendar.example/mine.ics")
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// 同一家族的多實例（不同款式 ＋ 同款式第二實例）設定檔彼此獨立、互不干擾
    /// （驗收標準：多實例桌面獨立性；每實例一個 `<實例鍵>.toml`）。
    #[test]
    fn same_family_variants_and_second_instance_keep_config_files_independent() {
        let root = temp_root("family-isolation");
        let mk = |id: &str| {
            WidgetManifest::from_toml_str(&format!(
                "[widget]\nid = \"{id}\"\nname = \"N\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n"
            ))
            .expect("manifest")
        };
        let m_overview = mk("com.deskkit.system-usage");
        let m_gpu = mk("com.deskkit.gpu-monitor");

        // 契約層：三個實例鍵同屬硬體效能家族、款式各自獨立。
        let (family, variant) =
            crate::family::registry::family_of_package("com.deskkit.system-usage")
                .expect("family 1");
        assert_eq!(family.id, "hardware-performance");
        assert_eq!(variant.id, "overview");
        let (family2, variant2) =
            crate::family::registry::family_of_package("com.deskkit.gpu-monitor")
                .expect("family 2");
        assert_eq!(family2.id, "hardware-performance");
        assert_eq!(variant2.id, "gpu");
        let (family3, variant3) =
            crate::family::registry::family_of_package("com.deskkit.system-usage#2")
                .expect("family 3");
        assert_eq!(family3.id, "hardware-performance");
        assert_eq!(variant3.id, "overview");

        // 三個實例各自儲存自己的設定。
        save_widget_config(
            &root,
            "com.deskkit.system-usage",
            &map(&[("metric", "cpu")]),
        )
        .expect("save 1");
        save_widget_config(
            &root,
            "com.deskkit.system-usage#2",
            &map(&[("metric", "mem")]),
        )
        .expect("save 2");
        save_widget_config(
            &root,
            "com.deskkit.gpu-monitor",
            &map(&[("metric", "vram")]),
        )
        .expect("save 3");
        assert!(root.join("com.deskkit.system-usage.toml").exists());
        assert!(root.join("com.deskkit.system-usage#2.toml").exists());
        assert!(root.join("com.deskkit.gpu-monitor.toml").exists());

        // 每個實例讀回自己的值。
        let l1 = load_instance_config_state(&root, &m_overview, "com.deskkit.system-usage", None);
        assert_eq!(l1.values.get("metric").map(String::as_str), Some("cpu"));
        let l2 = load_instance_config_state(&root, &m_overview, "com.deskkit.system-usage#2", None);
        assert_eq!(l2.values.get("metric").map(String::as_str), Some("mem"));
        let l3 = load_instance_config_state(&root, &m_gpu, "com.deskkit.gpu-monitor", None);
        assert_eq!(l3.values.get("metric").map(String::as_str), Some("vram"));

        // 改動第二實例：另外兩個實例不受影響（無共享狀態）。
        save_widget_config(
            &root,
            "com.deskkit.system-usage#2",
            &map(&[("metric", "disk")]),
        )
        .expect("save 2b");
        let l1b = load_instance_config_state(&root, &m_overview, "com.deskkit.system-usage", None);
        assert_eq!(l1b.values.get("metric").map(String::as_str), Some("cpu"));
        let l3b = load_instance_config_state(&root, &m_gpu, "com.deskkit.gpu-monitor", None);
        assert_eq!(l3b.values.get("metric").map(String::as_str), Some("vram"));
        let _ = fs::remove_dir_all(&root);
    }

    const VISIBILITY_SCHEMA: &str = r#"
[[config]]
key = "mode"
label = "模式"
type = "choice"
default = "clock"
options = [{ value = "clock", label = "時鐘" }, { value = "calendar", label = "行事曆" }]

[[config]]
key = "show_agenda"
label = "行程"
type = "bool"
default = "true"
visible_when = { key = "mode", equals = "calendar" }

[[config]]
key = "google_client_secret"
label = "密鑰"
type = "text"
visible_when = { key = "show_agenda", equals = "true" }
"#;

    fn visible_keys(m: &WidgetManifest, values: &BTreeMap<String, String>) -> Vec<String> {
        m.config
            .iter()
            .filter(|f| is_config_field_visible(&m.config, values, f))
            .map(|f| f.key.clone())
            .collect()
    }

    #[test]
    fn visibility_uses_defaults_and_hides_dependents_of_hidden_fields() {
        let m = manifest(VISIBILITY_SCHEMA);
        check_config_visibility(&m.config).expect("valid schema");
        // 沒有儲存值：以預設 mode = clock 判斷；show_agenda 雖為 true，但它隱藏時子欄位也隱藏
        assert_eq!(visible_keys(&m, &BTreeMap::new()), ["mode"]);
        assert_eq!(
            visible_keys(&m, &map(&[("mode", "calendar")])),
            ["mode", "show_agenda", "google_client_secret"]
        );
        assert_eq!(
            visible_keys(&m, &map(&[("mode", "calendar"), ("show_agenda", "false")])),
            ["mode", "show_agenda"]
        );
    }

    #[test]
    fn visibility_check_rejects_impossible_values_and_cycles() {
        let field = |key: &str, rest: &str| {
            format!("\n[[config]]\nkey = \"{key}\"\nlabel = \"L\"\n{rest}\n")
        };
        let when = |key: &str, value: &str| {
            format!("visible_when = {{ key = \"{key}\", equals = \"{value}\" }}")
        };
        let check = |schema: &str| parse_schema(schema).map(|_| ());
        let choice = "type = \"choice\"\noptions = [{ value = \"a\", label = \"A\" }]";
        let number = "type = \"number\"\nmin = 1\nmax = 5";
        for (controller, good, bad) in [
            (choice, "a", "b"),
            ("type = \"bool\"", "false", "on"),
            (number, "5", "6"),
            (number, "1", "01"),
        ] {
            let schema =
                |value: &str| field("ctl", controller) + &field("dep", &when("ctl", value));
            check(&schema(good)).expect("possible value");
            let err = check(&schema(bad))
                .expect_err("impossible value")
                .to_string();
            assert!(
                err.contains("'dep'") && err.contains(&format!("'{bad}'")),
                "{err}"
            );
        }
        // 文字欄位可以是任何值
        check(&(field("ctl", "type = \"text\"") + &field("dep", &when("ctl", "x")))).expect("text");

        for cyclic in [
            field("a", &when("a", "true")),
            field("a", &when("b", "true")) + &field("b", &when("a", "true")),
        ] {
            let err = check(&cyclic).expect_err("cycle").to_string();
            assert!(err.contains("cycle"), "{err}");
            // 就算未經檢查，判斷函式也必須結束並視為隱藏
            let m: WidgetManifest = toml::from_str(&manifest_toml(&cyclic)).expect("toml");
            let all_true = map(&[("a", "true"), ("b", "true")]);
            assert_eq!(visible_keys(&m, &all_true), Vec::<String>::new());
        }

        // 未宣告的鍵
        let mut fields = manifest(VISIBILITY_SCHEMA).config;
        fields.remove(0);
        let err = check_config_visibility(&fields)
            .expect_err("unknown key")
            .to_string();
        assert!(err.contains("undeclared config key 'mode'"), "{err}");
    }

    #[test]
    fn schema_fields_parse_default_and_round_trip() {
        let m = manifest(
            r#"
[[config]]
key = "mode"
label = "模式"
type = "choice"
default = "a"
options = [{ value = "a", label = "A" }, { value = "b", label = "B" }, { value = "c", label = "C" }]

[[config]]
key = "client_id"
label = "ID"
type = "text"
tier = "advanced"
group = "進階憑證"
presentation = "account_source"
visible_when = { key = "mode", any_of = ["a", "b"] }
"#,
        );
        let [mode, id] = m.config.as_slice() else {
            unreachable!("two fields")
        };
        assert_eq!((mode.tier, mode.presentation), (ConfigTier::Basic, None));
        assert_eq!(mode.effective_presentation(), ConfigPresentation::Dropdown);
        assert_eq!(id.tier, ConfigTier::Advanced);
        assert_eq!(
            id.effective_presentation(),
            ConfigPresentation::AccountSource
        );
        for (value, count) in [("a", 2), ("b", 2), ("c", 1)] {
            assert_eq!(visible_keys(&m, &map(&[("mode", value)])).len(), count);
        }
        let text = toml::to_string(&m).expect("serialize");
        assert_eq!(WidgetManifest::from_toml_str(&text).expect("reparse"), m);
        // 舊欄位的輸出不多出新鍵
        let legacy = manifest("\n[[config]]\nkey = \"k\"\nlabel = \"K\"\n");
        assert_eq!(
            legacy.config[0].effective_presentation(),
            ConfigPresentation::Toggle
        );
        let text = toml::to_string(&legacy).expect("serialize");
        assert!(
            !text.contains("tier") && !text.contains("presentation"),
            "{text}"
        );
    }

    #[test]
    fn tiles_accept_any_picture_name_and_keep_older_manifests_unchanged() {
        let m = manifest(
            r#"
[[config]]
key = "style"
label = "樣式"
type = "choice"
default = "a"
presentation = "tiles"
options = [{ value = "a", label = "A", picture = "from_the_future" }, { value = "b", label = "B" }]

[[config]]
key = "cache"
label = "內部"
type = "text"
tier = "internal"

[[actions]]
id = "next"
label = "下一首"
card_only = true
"#,
        );
        assert_eq!(
            m.config[0].effective_presentation(),
            ConfigPresentation::Tiles
        );
        assert_eq!(m.config[0].options[0].picture, "from_the_future");
        assert_eq!(m.config[0].options[1].picture, "");
        assert_eq!(m.config[1].tier, ConfigTier::Internal);
        assert!(!m.actions[0].shown_in_manager());
        let text = toml::to_string(&m).expect("serialize");
        assert_eq!(text.matches("picture").count(), 1, "{text}");
        assert_eq!(WidgetManifest::from_toml_str(&text).expect("reparse"), m);
    }

    #[test]
    fn schema_rejects_mismatched_presentation_and_ambiguous_conditions() {
        let four = "options = [{ value = \"a\", label = \"A\" }, { value = \"b\", label = \"B\" }, { value = \"c\", label = \"C\" }, { value = \"d\", label = \"D\" }]";
        for (rest, needle) in [
            (
                format!("type = \"choice\"\n{four}\npresentation = \"segmented\""),
                "Segmented",
            ),
            (
                "type = \"bool\"\npresentation = \"dropdown\"".to_string(),
                "Dropdown",
            ),
            (
                "type = \"number\"\npresentation = \"account_source\"".to_string(),
                "AccountSource",
            ),
            (
                "type = \"text\"\npresentation = \"tiles\"".to_string(),
                "Tiles",
            ),
            ("tier = \"expert\"".to_string(), "expert"),
            (
                "visible_when = { key = \"ctl\" }".to_string(),
                "exactly one",
            ),
            (
                "visible_when = { key = \"ctl\", equals = \"true\", any_of = [\"false\"] }"
                    .to_string(),
                "exactly one",
            ),
            (
                "visible_when = { key = \"ctl\", any_of = [\"true\", \"maybe\"] }".to_string(),
                "'maybe'",
            ),
        ] {
            let err = parse_schema(&format!(
                "\n[[config]]\nkey = \"ctl\"\nlabel = \"C\"\n\n[[config]]\nkey = \"dep\"\nlabel = \"D\"\n{rest}\n"
            ))
            .expect_err(needle)
            .to_string();
            assert!(err.contains(needle), "{needle}: {err}");
        }
    }

    #[test]
    fn hidden_fields_keep_saved_values_and_secret_encryption() {
        let root = temp_root("hidden");
        let id = "com.example.cfg";
        let m = manifest(VISIBILITY_SCHEMA);
        let cipher = FakeCipher { fail: false };
        let mut values = map(&[
            ("mode", "calendar"),
            ("show_agenda", "true"),
            ("google_client_secret", "top-secret"),
        ]);
        let save = |values: &BTreeMap<String, String>| {
            save_user_edited_widget_config_with_cipher(
                &root,
                id,
                &m.default_config_map(),
                values,
                Some(&cipher),
            )
            .expect("save");
        };
        save(&values);
        // 切到不相關的模式再存檔：密鑰欄位隱藏，但值仍在且仍為密文
        values.insert("mode".to_string(), "clock".to_string());
        assert_eq!(visible_keys(&m, &values), ["mode"]);
        save(&values);
        assert!(no_plaintext_anywhere(&root, "top-secret"));
        let mut loaded = load_widget_config_state_with_cipher(&root, &m, Some(&cipher)).values;
        assert_eq!(loaded, values);
        loaded.insert("mode".to_string(), "calendar".to_string());
        assert_eq!(visible_keys(&m, &loaded).len(), 3);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn every_official_manifest_parses_and_passes_visibility_check() {
        let widgets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../widgets");
        let mut checked = 0;
        for dir in fs::read_dir(&widgets).expect("widgets dir").flatten() {
            let path = dir.path().join("manifest.toml");
            if !path.is_file() {
                continue;
            }
            let raw = fs::read_to_string(&path).expect("read manifest");
            let result = WidgetManifest::from_toml_str(&raw);
            assert!(result.is_ok(), "{}: {result:?}", path.display());
            checked += 1;
        }
        assert!(checked > 0, "no manifests under {}", widgets.display());
    }

    #[test]
    fn unsaved_todo_edits_never_reach_the_config_file() {
        let values = BTreeMap::from([
            (crate::todo_wire::EDITS_KEY.to_string(), "祕密".to_string()),
            ("todo_layout".to_string(), "grid".to_string()),
        ]);
        let bytes = render_widget_config_with_cipher(None, &values, None).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("grid") && !text.contains("祕密"), "{text}");
    }
}
