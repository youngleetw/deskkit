//! 以 Windows DPAPI（目前使用者範圍）加密保存的憑證檔。
//!
//! 權杖只以密文落地於 `%LOCALAPPDATA%\DeskKit\secrets\<name>.bin`，只有同一位 Windows
//! 使用者可解密；明文不寫入設定檔、不進入記錄、也不會傳給沙盒內的小工具。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::fs;
use std::path::{Path, PathBuf};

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

/// 加密並保存一筆憑證（覆寫同名項目）。
///
/// # Errors
/// 名稱不合法、加密失敗或檔案寫入失敗。
pub fn save(data_dir: &Path, name: &str, plaintext: &str) -> Result<(), String> {
    let path = secret_path(data_dir, name).ok_or_else(|| "憑證名稱無效".to_string())?;
    let cipher = transform(plaintext.as_bytes(), true)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("建立憑證目錄失敗: {e}"))?;
    }
    fs::write(&path, cipher).map_err(|e| format!("寫入憑證失敗: {e}"))
}

/// 讀取並解密一筆憑證；不存在或無法解密時回傳 `None`。
#[must_use]
pub fn load(data_dir: &Path, name: &str) -> Option<String> {
    let path = secret_path(data_dir, name)?;
    let cipher = fs::read(path).ok()?;
    let plain = transform(&cipher, false).ok()?;
    String::from_utf8(plain).ok()
}

/// 刪除一筆憑證（不存在視為成功）。
pub fn delete(data_dir: &Path, name: &str) {
    if let Some(path) = secret_path(data_dir, name) {
        let _ = fs::remove_file(path);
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
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_bad_names() {
        let dir = std::env::temp_dir().join(format!("deskkit-secret-test-{}", std::process::id()));
        assert!(save(&dir, "../evil", "x").is_err());
        assert_eq!(save(&dir, "unit_test", "tok-123 祕密"), Ok(()));
        let raw = fs::read(dir.join("secrets").join("unit_test.bin")).unwrap_or_default();
        assert!(!raw.windows(7).any(|w| w == b"tok-123"));
        assert_eq!(load(&dir, "unit_test").as_deref(), Some("tok-123 祕密"));
        delete(&dir, "unit_test");
        assert_eq!(load(&dir, "unit_test"), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
