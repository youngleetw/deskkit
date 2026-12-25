//! 以 Windows DPAPI（目前使用者範圍）加密保存的憑證檔。
//!
//! 權杖只以密文落地於 `%LOCALAPPDATA%\DeskKit\secrets\<name>.bin`，只有同一位 Windows
//! 使用者可解密；明文不寫入設定檔、不進入記錄、也不會傳給沙盒內的小工具。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use deskkit_common::atomic_file;

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

fn secret_path(data_dir: &Path, name: &str) -> Option<PathBuf> {
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    valid.then(|| data_dir.join("secrets").join(format!("{name}.bin")))
}

/// 憑證檔的異動紀錄。所有寫入與刪除都先取得這把鎖，不會在連網時持有。
struct Ledger {
    /// 每個憑證檔被刪除過幾次
    deletions: BTreeMap<PathBuf, u64>,
    /// 每個憑證檔換過幾次內容
    writes: BTreeMap<PathBuf, u64>,
    /// 寫不進磁碟的新權杖：先留在記憶體，下次讀取時再寫一次
    unsaved: BTreeMap<PathBuf, String>,
    /// 已封存的憑證檔（小工具解除安裝了）：當成沒有，也不能再寫入
    closed: BTreeSet<PathBuf>,
}

static LEDGER: Mutex<Ledger> = Mutex::new(Ledger {
    deletions: BTreeMap::new(),
    writes: BTreeMap::new(),
    unsaved: BTreeMap::new(),
    closed: BTreeSet::new(),
});

fn ledger() -> MutexGuard<'static, Ledger> {
    LEDGER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 沒有讀到憑證的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Missing {
    /// 沒有這個憑證檔
    Absent,
    /// 檔案還在，但現在打不開（例如被掃毒或備份程式鎖住）：不代表已登出
    Unreadable,
    /// 打得開但無法解密
    Damaged,
}

impl Ledger {
    fn read(&mut self, path: &Path) -> Result<String, Missing> {
        if self.closed.contains(path) {
            return Err(Missing::Absent);
        }
        if let Some(text) = self.unsaved.get(path).cloned() {
            if write(path, &text).is_ok() {
                self.unsaved.remove(path);
            }
            return Ok(text);
        }
        let cipher = fs::read(path).map_err(|err| match err.kind() {
            ErrorKind::NotFound => Missing::Absent,
            _ => Missing::Unreadable,
        })?;
        let plain = transform(&cipher, false).map_err(|_| Missing::Damaged)?;
        String::from_utf8(plain).map_err(|_| Missing::Damaged)
    }

    fn deletions(&self, path: &Path) -> u64 {
        self.deletions.get(path).copied().unwrap_or(0)
    }

    fn writes(&self, path: &Path) -> u64 {
        self.writes.get(path).copied().unwrap_or(0)
    }

    fn count_write(&mut self, path: &Path) {
        *self.writes.entry(path.to_path_buf()).or_default() += 1;
    }
}

/// 加密後以「暫存檔、落盤、改名」寫入：中途失敗時舊的憑證檔保持原樣。
fn write(path: &Path, plaintext: &str) -> Result<(), String> {
    let cipher = transform(plaintext.as_bytes(), true)?;
    atomic_file::write_atomic(path, &cipher, false)
        .map(|_| ())
        .map_err(|e| format!("寫入憑證失敗: {e}"))
}

/// [`Claim::commit`] 沒有寫入的原因。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CommitError {
    /// 這段期間憑證已被刪除（登出）或換成另一次登入的
    Gone,
    /// 寫入失敗
    Io(String),
}

/// 一次「讀取憑證、連網、寫回」：寫回前確認這段期間沒有登出，也沒有換成別的登入。
///
/// 刻意不實作 `Debug`，避免權杖進入記錄。
pub(crate) struct Claim {
    path: PathBuf,
    deletions: u64,
    writes: u64,
    /// 開始時的內容；登入時不比對內容，為 `None`
    seen: Option<String>,
}

impl Claim {
    /// 讀取現有的憑證，準備換成新的。
    ///
    /// # Errors
    /// 沒有憑證，或現在讀不到。
    pub(crate) fn open(data_dir: &Path, name: &str) -> Result<(String, Self), Missing> {
        let path = secret_path(data_dir, name).ok_or(Missing::Absent)?;
        let mut ledger = ledger();
        let text = ledger.read(&path)?;
        let claim = Self {
            deletions: ledger.deletions(&path),
            writes: ledger.writes(&path),
            seen: Some(text.clone()),
            path,
        };
        Ok((text, claim))
    }

    /// 開始一次登入：可以取代現有的憑證，但登入途中登出就不再寫入。
    pub(crate) fn begin(data_dir: &Path, name: &str) -> Option<Self> {
        let path = secret_path(data_dir, name)?;
        let ledger = ledger();
        if ledger.closed.contains(&path) {
            return None;
        }
        Some(Self {
            deletions: ledger.deletions(&path),
            writes: ledger.writes(&path),
            seen: None,
            path,
        })
    }

    /// 憑證仍是開始時的那一份時寫入 `plaintext`（`None` 表示內容不變），並在同一把鎖內執行 `then`。
    ///
    /// 更新權杖後寫不進磁碟時仍算成功：舊權杖多半已作廢，新的先留在記憶體，下次讀取時再寫。
    ///
    /// # Errors
    /// 憑證已被刪除或取代；或登入取得的憑證寫入失敗。這兩種情形都不執行 `then`。
    pub(crate) fn commit(
        &mut self,
        plaintext: Option<&str>,
        then: impl FnOnce(),
    ) -> Result<(), CommitError> {
        let mut ledger = ledger();
        if ledger.closed.contains(&self.path) || ledger.deletions(&self.path) != self.deletions {
            return Err(CommitError::Gone);
        }
        if let Some(seen) = &self.seen {
            let same = match ledger.read(&self.path) {
                Ok(text) => text == *seen,
                Err(Missing::Absent) => false,
                // 檔案還在但一時讀不到，不等於換了登入：以異動次數判斷
                Err(Missing::Unreadable | Missing::Damaged) => {
                    ledger.writes(&self.path) == self.writes
                }
            };
            if !same {
                return Err(CommitError::Gone);
            }
        }
        if let Some(text) = plaintext {
            match write(&self.path, text) {
                Ok(()) => {
                    ledger.unsaved.remove(&self.path);
                }
                Err(err) if self.seen.is_some() => {
                    tracing::warn!(error = %err, "更新後的登入資料沒有寫入磁碟，先留在記憶體");
                    ledger.unsaved.insert(self.path.clone(), text.to_string());
                }
                Err(err) => return Err(CommitError::Io(err)),
            }
            ledger.count_write(&self.path);
            self.writes = ledger.writes(&self.path);
            self.seen = Some(text.to_string());
        }
        then();
        Ok(())
    }

    /// 憑證仍是這一份（沒有登出，也沒有換成別的登入）。
    pub(crate) fn holds(&mut self) -> bool {
        self.commit(None, || {}).is_ok()
    }
}

/// 加密並保存一筆憑證（覆寫同名項目）。
///
/// # Errors
/// 名稱不合法、加密失敗或檔案寫入失敗。
pub fn save(data_dir: &Path, name: &str, plaintext: &str) -> Result<(), String> {
    let path = secret_path(data_dir, name).ok_or_else(|| "憑證名稱無效".to_string())?;
    let mut ledger = ledger();
    if ledger.closed.contains(&path) {
        return Err("這個小工具已經解除安裝".to_string());
    }
    write(&path, plaintext)?;
    ledger.count_write(&path);
    ledger.unsaved.remove(&path);
    Ok(())
}

/// 封存（`true`）或重新開放一筆憑證：封存後讀不到也寫不回去，檔案本身由 [`delete`] 刪除。
pub(crate) fn set_closed(data_dir: &Path, name: &str, closed: bool) {
    let Some(path) = secret_path(data_dir, name) else {
        return;
    };
    let mut ledger = ledger();
    if closed {
        ledger.closed.insert(path);
    } else {
        ledger.closed.remove(&path);
    }
}

/// 這筆憑證是否已封存。
pub(crate) fn is_closed(data_dir: &Path, name: &str) -> bool {
    secret_path(data_dir, name).is_some_and(|path| ledger().closed.contains(&path))
}

/// 有沒有這筆憑證；檔案現在打不開也算有。
pub(crate) fn exists(data_dir: &Path, name: &str) -> bool {
    secret_path(data_dir, name).is_some_and(|path| {
        let ledger = ledger();
        ledger.unsaved.contains_key(&path) || path.exists()
    })
}

/// 讀取並解密一筆憑證；不存在或無法解密時回傳 `None`。
#[must_use]
pub fn load(data_dir: &Path, name: &str) -> Option<String> {
    ledger().read(&secret_path(data_dir, name)?).ok()
}

/// 刪除一筆憑證（不存在視為成功）；進行中的更新之後不會再寫回。
///
/// # Errors
/// 檔案還在磁碟上（例如被其他程式鎖住）。
pub fn delete(data_dir: &Path, name: &str) -> Result<(), String> {
    let Some(path) = secret_path(data_dir, name) else {
        return Ok(());
    };
    let mut ledger = ledger();
    *ledger.deletions.entry(path.clone()).or_default() += 1;
    ledger.unsaved.remove(&path);
    // 寫到一半就結束的程式可能留下暫存檔
    let leftover = remove(&atomic_file::sibling_with_suffix(&path, ".tmp"));
    remove(&path).and(leftover)
}

/// 刪除一個憑證檔（不存在視為成功）。
///
/// # Errors
/// 無法刪除。
pub(crate) fn remove(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(format!("刪除登入資料失敗: {err}")),
        _ => Ok(()),
    }
}

fn transform(input: &[u8], protect: bool) -> Result<Vec<u8>, String> {
    let len = u32::try_from(input.len()).map_err(|_| "憑證內容過大".to_string())?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `in_blob` 指向存活至呼叫結束的唯讀緩衝區（API 不會寫入輸入）；`out_blob` 由系統
    // 以 `LocalAlloc` 配置，複製後立即以 `LocalFree` 釋放。
    unsafe {
        let result = if protect {
            CryptProtectData(
                &raw const in_blob,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &raw mut out_blob,
            )
        } else {
            CryptUnprotectData(
                &raw const in_blob,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &raw mut out_blob,
            )
        };
        result.map_err(|e| format!("DPAPI 失敗: {e}"))?;
        let out_len = usize::try_from(out_blob.cbData).unwrap_or(0);
        let bytes = if out_blob.pbData.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(out_blob.pbData, out_len).to_vec()
        };
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData.cast())));
        Ok(bytes)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_bad_names() {
        let dir = std::env::temp_dir().join(format!("deskkit-secret-test-{}", std::process::id()));
        assert!(save(&dir, "../evil", "x").is_err());
        assert_eq!(save(&dir, "unit_test", "tok-123 祕密"), Ok(()));
        let raw = fs::read(dir.join("secrets").join("unit_test.bin")).unwrap_or_default();
        assert!(!raw.windows(7).any(|w| w == b"tok-123"));
        assert_eq!(load(&dir, "unit_test").as_deref(), Some("tok-123 祕密"));
        assert_eq!(delete(&dir, "unit_test"), Ok(()));
        assert_eq!(load(&dir, "unit_test"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 以不共用的方式開啟檔案：放開之前別人讀不到、也換不掉。
    pub(crate) fn lock(file: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(file)
            .expect("lock")
    }

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("deskkit-secret-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// 更新途中登出、登出後又登入、或換成別的登入：舊的更新都不能寫回。
    #[test]
    fn an_older_update_never_replaces_a_newer_change() {
        let dir = temp("claim");
        let mut ran = false;
        assert_eq!(Claim::open(&dir, "a").err(), Some(Missing::Absent));
        save(&dir, "a", "old").expect("save");

        let (text, mut claim) = Claim::open(&dir, "a").expect("open");
        assert_eq!(text, "old");
        assert_eq!(claim.commit(Some("new"), || ran = true), Ok(()));
        assert!(ran && claim.holds());
        // 自己寫入之後可以再寫一次
        assert_eq!(claim.commit(Some("newer"), || {}), Ok(()));
        assert_eq!(load(&dir, "a").as_deref(), Some("newer"));

        for signed_in_again in [false, true] {
            let (_, mut refresh) = Claim::open(&dir, "a").expect("open");
            let mut sign_in = Claim::begin(&dir, "a").expect("begin");
            delete(&dir, "a").expect("delete");
            if signed_in_again {
                save(&dir, "a", "newer").expect("save");
            }
            let kept = load(&dir, "a");
            for claim in [&mut refresh, &mut sign_in] {
                let result = claim.commit(Some("stale"), || ran = false);
                assert_eq!(result, Err(CommitError::Gone));
            }
            assert!(ran, "沒有寫入時不執行後續動作");
            assert_eq!(load(&dir, "a"), kept);
            save(&dir, "a", "newer").expect("save");
        }

        let (_, mut refresh) = Claim::open(&dir, "a").expect("open");
        let mut sign_in = Claim::begin(&dir, "a").expect("begin");
        assert_eq!(sign_in.commit(Some("other account"), || {}), Ok(()));
        assert_eq!(refresh.commit(Some("stale"), || {}), Err(CommitError::Gone));
        assert_eq!(load(&dir, "a").as_deref(), Some("other account"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// 檔案還在但被別的程式鎖住：不當成已登出，更新後的權杖先留在記憶體；
    /// 這時若換了另一次登入，舊的更新仍不能蓋過它。
    #[test]
    fn a_locked_file_is_neither_gone_nor_replaced() {
        let dir = temp("locked");
        save(&dir, "a", "old").expect("save");
        let file = dir.join("secrets").join("a.bin");
        let (_, mut refresh) = Claim::open(&dir, "a").expect("open");
        let (_, mut older) = Claim::open(&dir, "a").expect("open");
        let lock = lock(&file);
        assert_eq!(Claim::open(&dir, "a").err(), Some(Missing::Unreadable));
        assert!(refresh.holds());
        assert_eq!(refresh.commit(Some("rotated"), || {}), Ok(()));
        assert_eq!(older.commit(Some("stale"), || {}), Err(CommitError::Gone));
        assert_eq!(load(&dir, "a").as_deref(), Some("rotated"));
        drop(lock);
        assert!(refresh.holds(), "解除鎖定後補寫");
        assert!(!ledger().unsaved.contains_key(&file));

        save(&dir, "a", "other account").expect("save");
        let relock = self::lock(&file);
        assert_eq!(refresh.commit(Some("stale"), || {}), Err(CommitError::Gone));
        drop(relock);
        assert_eq!(load(&dir, "a").as_deref(), Some("other account"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// 寫不進磁碟：舊檔保持原樣；更新後的權杖留在記憶體，之後補寫；登入則回報失敗。
    #[test]
    fn a_failed_write_keeps_the_old_file_and_the_new_token() {
        let dir = temp("disk");
        save(&dir, "a", "old").expect("save");
        let file = dir.join("secrets").join("a.bin");
        let before = fs::read(&file).expect("file");
        // 暫存檔的位置被資料夾佔住：寫入一定失敗
        let blocker = dir.join("secrets").join("a.bin.tmp");
        fs::create_dir_all(blocker.join("x")).expect("block");
        assert!(save(&dir, "a", "other").is_err());
        let mut sign_in = Claim::begin(&dir, "a").expect("begin");
        assert!(matches!(
            sign_in.commit(Some("other"), || {}),
            Err(CommitError::Io(_))
        ));
        let (_, mut refresh) = Claim::open(&dir, "a").expect("open");
        assert_eq!(refresh.commit(Some("rotated"), || {}), Ok(()));
        assert_eq!(fs::read(&file).expect("file"), before);
        assert_eq!(load(&dir, "a").as_deref(), Some("rotated"));
        assert!(refresh.holds());

        fs::remove_dir_all(&blocker).expect("unblock");
        assert_eq!(load(&dir, "a").as_deref(), Some("rotated"));
        assert_ne!(fs::read(&file).expect("file"), before, "補寫到磁碟");
        assert!(!blocker.exists());

        // 刪不掉時要回報，記憶體裡的也不再使用
        fs::remove_file(&file).expect("remove");
        fs::create_dir_all(file.join("x")).expect("block");
        assert!(delete(&dir, "a").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
