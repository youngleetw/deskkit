//! 小工具敏感設定之 Windows DPAPI 加解密實作（`FP-26`）。
//!
//! 以目前 Windows 使用者範圍（`CryptProtectData` / `CryptUnprotectData` + `CRYPTPROTECT_UI_FORBIDDEN`）
//! 將 `configs/<widget-id>.toml` 中的敏感鍵（`client_secret`、`ics_url`、`token`、`api_key` 等）
//! 加密為 `dpapi:v1:<base64>` 落地保存，確保設定檔磁碟零明文機密，同時完全向下相容舊版明文自動遷移。

#![allow(unsafe_code)] // Win32 DPAPI FFI 邊界；每個 unsafe 區塊均附 // SAFETY: 說明

use deskkit_common::widget_config::{ConfigSecretCipher, DPAPI_VALUE_PREFIX};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

/// Windows 目前使用者範圍的 DPAPI 加密器（實作 [`ConfigSecretCipher`]）。
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsDpapiCipher;

impl ConfigSecretCipher for WindowsDpapiCipher {
    fn protect(&self, plaintext: &str) -> Result<String, String> {
        let encrypted = dpapi_transform(plaintext.as_bytes(), true)?;
        Ok(format!("{DPAPI_VALUE_PREFIX}{}", base64_encode(&encrypted)))
    }

    fn unprotect(&self, stored: &str) -> Option<String> {
        let b64 = stored.strip_prefix(DPAPI_VALUE_PREFIX)?;
        let cipher_bytes = base64_decode(b64)?;
        let plain_bytes = dpapi_transform(&cipher_bytes, false).ok()?;
        String::from_utf8(plain_bytes).ok()
    }
}

fn dpapi_transform(input: &[u8], protect: bool) -> Result<Vec<u8>, String> {
    let len = u32::try_from(input.len()).map_err(|_| "機密內容過長".to_string())?;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `in_blob` 指向存活至呼叫結束的唯讀緩衝區（API 不會修改輸入）；
    // `out_blob` 由作業系統以 `LocalAlloc` 配置，複製為 `Vec<u8>` 後立即呼叫 `LocalFree` 釋放。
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
        result.map_err(|e| format!("DPAPI 加解密失敗: {e}"))?;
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

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(B64_TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.chunks_exact(4) {
        let v0 = b64_val(chunk[0])?;
        let v1 = b64_val(chunk[1])?;
        let pad2 = chunk[2] == b'=';
        let pad3 = chunk[3] == b'=';
        let v2 = if pad2 { 0 } else { b64_val(chunk[2])? };
        let v3 = if pad3 { 0 } else { b64_val(chunk[3])? };
        if pad2 && !pad3 {
            return None;
        }
        let triple =
            (u32::from(v0) << 18) | (u32::from(v1) << 12) | (u32::from(v2) << 6) | u32::from(v3);
        out.push(((triple >> 16) & 0xFF) as u8);
        if !pad2 {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if !pad3 {
            out.push((triple & 0xFF) as u8);
        }
    }
    Some(out)
}

const fn b64_val(ch: u8) -> Option<u8> {
    match ch {
        b'A'..=b'Z' => Some(ch - b'A'),
        b'a'..=b'z' => Some(ch - b'a' + 26),
        b'0'..=b'9' => Some(ch - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;

    use deskkit_common::WidgetManifest;
    use deskkit_common::widget_config::{
        load_widget_config_with_cipher, save_user_edited_widget_config_with_cipher,
    };

    use super::*;

    #[test]
    fn dpapi_round_trips_ascii_and_cjk_secrets() {
        let cipher = WindowsDpapiCipher;
        let secret = "GOCSPX-super-secret-繁體中文-2026!";
        let stored = cipher.protect(secret).expect("protect");
        assert!(stored.starts_with(DPAPI_VALUE_PREFIX));
        assert!(!stored.contains("GOCSPX"));
        assert_eq!(cipher.unprotect(&stored).as_deref(), Some(secret));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn widget_config_stores_secrets_encrypted_without_plaintext_leak_and_migrates_legacy() {
        let root = std::env::temp_dir().join(format!("deskkit-dpapi-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let manifest = WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.example.calendar"
name = "Calendar"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000

[[config]]
key = "google_client_secret"
label = "Secret"
kind = "text"
default = ""

[[config]]
key = "ics_url"
label = "ICS"
kind = "text"
default = ""

[[config]]
key = "city"
label = "City"
kind = "text"
default = "Taipei"
"#,
        )
        .expect("manifest");
        let defaults = manifest.default_config_map();
        let cipher = WindowsDpapiCipher;

        let mut values = defaults.clone();
        values.insert(
            "google_client_secret".to_string(),
            "my-very-secret-key-999".to_string(),
        );
        values.insert(
            "ics_url".to_string(),
            "https://calendar.example.com/private-feed-abc.ics".to_string(),
        );
        values.insert("city".to_string(), "Tainan".to_string());

        let newly = save_user_edited_widget_config_with_cipher(
            &root,
            &manifest.widget.id,
            &defaults,
            &values,
            Some(&cipher),
        )
        .expect("save encrypted");
        assert!(newly.contains(&"google_client_secret".to_string()));
        assert!(newly.contains(&"ics_url".to_string()));

        // 驗證磁碟檔案內絕不包含任何明文機密（FP-26 驗收標準）
        let cfg_path = root.join("com.example.calendar.toml");
        let on_disk = fs::read_to_string(&cfg_path).expect("read on disk");
        assert!(!on_disk.contains("my-very-secret-key-999"));
        assert!(!on_disk.contains("private-feed-abc.ics"));
        assert!(on_disk.contains(DPAPI_VALUE_PREFIX));
        assert!(on_disk.contains("Tainan"));

        // 讀取自動解密還原明文
        let loaded = load_widget_config_with_cipher(&root, &manifest, Some(&cipher));
        assert_eq!(
            loaded.get("google_client_secret").map(String::as_str),
            Some("my-very-secret-key-999")
        );
        assert_eq!(
            loaded.get("ics_url").map(String::as_str),
            Some("https://calendar.example.com/private-feed-abc.ics")
        );

        // 重複儲存相同明文時保留原本密文，不無故重寫磁碟檔
        save_user_edited_widget_config_with_cipher(
            &root,
            &manifest.widget.id,
            &defaults,
            &values,
            Some(&cipher),
        )
        .expect("save unchanged");
        let on_disk_after = fs::read_to_string(&cfg_path).expect("read after");
        assert_eq!(on_disk, on_disk_after);

        // 模擬舊版明文檔案：讀取照常相容，再次儲存即自動升級成 DPAPI 密文
        let legacy_toml = "[values]\ngoogle_client_secret = \"legacy-plain-secret\"\ncity = \"Taipei\"\n# deskkit-config-end\n";
        fs::write(&cfg_path, legacy_toml).expect("write legacy");
        let loaded_legacy = load_widget_config_with_cipher(&root, &manifest, Some(&cipher));
        assert_eq!(
            loaded_legacy
                .get("google_client_secret")
                .map(String::as_str),
            Some("legacy-plain-secret")
        );
        let mut upgraded = BTreeMap::new();
        upgraded.insert(
            "google_client_secret".to_string(),
            "legacy-plain-secret".to_string(),
        );
        upgraded.insert("city".to_string(), "Taipei".to_string());
        save_user_edited_widget_config_with_cipher(
            &root,
            &manifest.widget.id,
            &defaults,
            &upgraded,
            Some(&cipher),
        )
        .expect("upgrade legacy");
        let migrated_disk = fs::read_to_string(&cfg_path).expect("read migrated");
        assert!(!migrated_disk.contains("legacy-plain-secret"));
        assert!(migrated_disk.contains(DPAPI_VALUE_PREFIX));

        let _ = fs::remove_dir_all(&root);
    }
}
