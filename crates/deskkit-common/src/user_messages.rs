//! 給使用者看的繁體中文錯誤訊息（可行動：說明發生什麼事、接下來可以怎麼做）。
//!
//! 錯誤型別本身的 `Display` 維持英文，供日誌與開發者使用；管理中心、對話框與 `wgt` 傳給 DeskKit 的訊息
//! 一律經過本模組轉換。每個錯誤變體都以完整 `match`（不使用萬用分支）對應，新增變體時編譯器會要求補上文字。

#![forbid(unsafe_code)]

use std::io;

use crate::package::PackageError;
use crate::{CompatibilityError, ManifestError};

/// `wgt` 在標準錯誤輸出中標示「給使用者看的訊息」的前綴；DeskKit 管理中心以此取出要顯示的那一行。
pub const USER_MESSAGE_PREFIX: &str = "deskkit-user-message: ";

/// 從 `wgt` 的標準錯誤輸出取出給使用者看的訊息（沒有時回傳 `None`）。
#[must_use]
pub fn find_user_message(stderr: &str) -> Option<&str> {
    stderr
        .lines()
        .find_map(|line| line.trim().strip_prefix(USER_MESSAGE_PREFIX))
        .map(str::trim)
        .filter(|msg| !msg.is_empty())
}

/// 小工具的預編譯程式碼（`widget.cwasm`）未通過信任驗證時，管理中心「載入失敗」列下方的說明。
pub const WIDGET_UNTRUSTED_ZH: &str = "為了安全沒有載入：這個小工具的程式檔不是在這台電腦上準備的，也不在 DeskKit 的官方清單中。請按「重新安裝…」選擇這個小工具的套件資料夾，或按「解除安裝」。";

/// 小工具檔案無法載入（損毀、不完整或不是 DeskKit 小工具）時，管理中心「載入失敗」列下方的說明。
pub const WIDGET_DAMAGED_ZH: &str = "小工具的檔案可能已損毀或不完整，無法載入。請按「重新安裝…」選擇這個小工具的套件資料夾；如果仍然失敗，請向作者回報。";

fn io_kind_zh(kind: io::ErrorKind) -> &'static str {
    match kind {
        io::ErrorKind::NotFound => "找不到檔案或資料夾",
        io::ErrorKind::PermissionDenied => "沒有存取權限",
        io::ErrorKind::AlreadyExists => "檔案已存在",
        _ => "檔案系統錯誤",
    }
}

/// Manifest 錯誤的使用者訊息。
#[must_use]
pub fn manifest_error_zh(err: &ManifestError) -> String {
    match err {
        ManifestError::Parse(_) => {
            "套件的 manifest.toml 格式錯誤，DeskKit 無法讀取。請向小工具作者回報，或改用作者發布的正式版本。"
                .to_string()
        }
        ManifestError::Validation(_) => {
            "套件的 manifest.toml 內容不符合 DeskKit 的規範（例如 ID 格式、尺寸或權限名稱有誤）。請向小工具作者回報。"
                .to_string()
        }
    }
}

/// 版本不相容的使用者訊息。
#[must_use]
pub fn compatibility_error_zh(err: &CompatibilityError) -> String {
    match err {
        CompatibilityError::HostTooOld { id, required, host } => format!(
            "「{id}」需要 DeskKit {required} 以上的版本，目前是 {host}。請先更新 DeskKit，再安裝這個小工具。"
        ),
        CompatibilityError::WitIncompatible {
            id,
            widget_wit,
            host_wit,
        } => format!(
            "「{id}」是以不相容的 DeskKit SDK 建置的（介面版本 {widget_wit}，這版 DeskKit 支援 {host_wit}）。請向作者索取支援目前 DeskKit 的版本。"
        ),
    }
}

/// 套件安裝／載入錯誤的使用者訊息。
#[must_use]
pub fn package_error_zh(err: &PackageError) -> String {
    match err {
        PackageError::Io(io_err) => format!(
            "存取套件檔案時發生錯誤（{}）。請確認資料夾仍然存在、沒有被其他程式佔用，然後再試一次。",
            io_kind_zh(io_err.kind())
        ),
        PackageError::Manifest(manifest) => manifest_error_zh(manifest),
        PackageError::Incomplete(_) => {
            "這個資料夾不是完整的小工具套件（缺少必要檔案）。請選擇直接包含 manifest.toml 與 widget.wasm 的資料夾。"
                .to_string()
        }
        PackageError::Incompatible(compat) => compatibility_error_zh(compat),
        PackageError::Precompile(_) => {
            "無法在這台電腦上準備小工具程式碼：widget.wasm 可能已損毀，或不是 DeskKit 小工具。請重新下載套件後再試。"
                .to_string()
        }
        PackageError::ReservedId(id) => format!(
            "「{id}」使用了 DeskKit 官方保留的 ID（com.deskkit.），為了安全無法安裝。請向作者確認套件來源。"
        ),
        PackageError::DigestMismatch { file, .. } => format!(
            "套件檔案 {file} 在你同意安裝後被更動，為了安全已取消安裝。請重新選擇資料夾並再次檢視權限。"
        ),
        PackageError::InvalidDigest(_) => {
            "安裝參數有誤，已取消安裝。請重新選擇套件資料夾再試一次。".to_string()
        }
        PackageError::DowngradeRejected {
            id,
            installed,
            candidate,
        } => format!(
            "已安裝較新的「{id}」v{installed}，不能以較舊的 v{candidate} 覆蓋。若確定要降級，請先解除安裝目前的版本。"
        ),
        PackageError::DestinationOwnedByOther { id, existing } => format!(
            "「{id}」的安裝位置已經被另一個小工具「{existing}」使用，為了不覆蓋它已取消安裝。請向作者確認套件來源。"
        ),
    }
}

/// 在錯誤鏈中找出已知的錯誤型別並轉成使用者訊息（找不到時回傳 `None`）。
#[must_use]
pub fn user_message_for_chain<'a>(
    chain: impl IntoIterator<Item = &'a (dyn std::error::Error + 'static)>,
) -> Option<String> {
    chain.into_iter().find_map(|e| {
        if let Some(pkg) = e.downcast_ref::<PackageError>() {
            Some(package_error_zh(pkg))
        } else if let Some(compat) = e.downcast_ref::<CompatibilityError>() {
            Some(compatibility_error_zh(compat))
        } else {
            e.downcast_ref::<ManifestError>().map(manifest_error_zh)
        }
    })
}

#[cfg(test)]
mod tests {
    use semver::Version;

    use super::*;

    fn all_package_errors() -> Vec<PackageError> {
        let parse_err = toml::from_str::<toml::Value>("= broken")
            .err()
            .map(ManifestError::Parse);
        let mut out = vec![
            PackageError::Io(io::Error::from(io::ErrorKind::NotFound)),
            PackageError::Io(io::Error::from(io::ErrorKind::PermissionDenied)),
            PackageError::Manifest(ManifestError::Validation("bad id".into())),
            PackageError::Incomplete("missing widget.wasm".into()),
            PackageError::Incompatible(CompatibilityError::HostTooOld {
                id: "com.example.a".into(),
                required: Version::new(9, 0, 0),
                host: Version::new(0, 1, 0),
            }),
            PackageError::Incompatible(CompatibilityError::WitIncompatible {
                id: "com.example.a".into(),
                widget_wit: Version::new(0, 9, 0),
                host_wit: Version::new(0, 2, 0),
            }),
            PackageError::Precompile("cranelift said no".into()),
            PackageError::ReservedId("com.deskkit.clock".into()),
            PackageError::DigestMismatch {
                file: "widget.wasm",
                expected: "aa".into(),
                actual: "bb".into(),
            },
            PackageError::InvalidDigest("xyz".into()),
            PackageError::DowngradeRejected {
                id: "com.example.a".into(),
                installed: Version::new(2, 0, 0),
                candidate: Version::new(1, 0, 0),
            },
            PackageError::DestinationOwnedByOther {
                id: "com.example.a".into(),
                existing: "com.example.a.".into(),
            },
        ];
        if let Some(parse) = parse_err {
            out.push(PackageError::Manifest(parse));
        }
        out
    }

    fn has_cjk(text: &str) -> bool {
        text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
    }

    #[test]
    fn every_package_error_has_actionable_chinese_text() {
        let errors = all_package_errors();
        assert_eq!(errors.len(), 13, "每個變體（含 Manifest::Parse）都要列入");
        for err in &errors {
            let msg = package_error_zh(err);
            assert!(has_cjk(&msg), "{err}: {msg}");
            assert!(msg.ends_with('。'), "{err}: {msg}");
            // 英文原文只留在日誌，不出現在使用者訊息
            assert_ne!(msg, err.to_string());
            assert!(!msg.contains("error"), "{msg}");
        }
        let downgrade = package_error_zh(&errors[10]);
        assert!(downgrade.contains("v2.0.0") && downgrade.contains("v1.0.0"));
        assert!(package_error_zh(&errors[4]).contains("請先更新 DeskKit"));
    }

    #[test]
    fn finds_known_errors_in_chain_and_user_message_lines() {
        let err = PackageError::ReservedId("com.deskkit.x".into());
        let chain: Vec<&(dyn std::error::Error + 'static)> = vec![&err];
        assert!(
            user_message_for_chain(chain)
                .unwrap_or_default()
                .contains("官方保留")
        );
        let io_err = io::Error::other("x");
        let chain: Vec<&(dyn std::error::Error + 'static)> = vec![&io_err];
        assert!(user_message_for_chain(chain).is_none());

        let stderr = format!("Error: something\n{USER_MESSAGE_PREFIX}請更新。\nCaused by: x");
        assert_eq!(find_user_message(&stderr), Some("請更新。"));
        assert_eq!(find_user_message("Error: plain"), None);
    }
}
