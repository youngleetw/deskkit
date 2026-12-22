//! 帳號憑證檔（`secrets\*.bin`）在套件 ID 改變時的搬移計畫。
//!
//! 憑證檔的檔名含套件 ID，內容則是不含任何 ID 的密文：DPAPI 加密時沒有額外熵值與描述
//! （見 [`crate::secret_store`]），明文只有 refresh token 或 iCloud 應用程式密碼。因此**原樣複製
//! 檔案**就能讓新的套件沿用已連結的帳號，不需要解密。
//!
//! 本模組只列出「哪個檔案要變成哪個檔案」，不讀內容、不寫檔。

#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::Path;

use deskkit_common::family::migration::{LEGACY_MIGRATION_MAP, plan_package_moves};

use crate::calendar::oauth::{LEGACY_TOKEN_OWNER, Provider, encode_widget_id_suffix};
use crate::todo::APPLE_SECRET_PREFIX;

/// 憑證資料夾（`<資料目錄>\secrets`）。
pub const SECRETS_DIR: &str = "secrets";

/// 一個要改名的憑證檔（`secrets` 內的檔名）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialMove {
    /// 舊檔名
    pub from: String,
    /// 新檔名（計畫當下不存在）
    pub to: String,
}

/// 依套件 ID 分開存放的憑證種類：檔名前綴，以及是否有更早期「所有小工具共用一份」的舊檔。
fn kinds() -> [(&'static str, bool); 5] {
    [
        (Provider::Google.legacy_secret_name(), true),
        (Provider::Microsoft.legacy_secret_name(), true),
        (Provider::GoogleTasks.legacy_secret_name(), false),
        (Provider::MicrosoftTodo.legacy_secret_name(), false),
        (APPLE_SECRET_PREFIX, false),
    ]
}

fn file_name(prefix: &str, package_id: &str) -> Option<String> {
    Some(format!(
        "{prefix}--{}.bin",
        encode_widget_id_suffix(package_id)?
    ))
}

/// 使用者中斷了帳號連結：`package_id` 的這一種憑證（檔名前綴 `prefix`）連同整併前的舊名稱，以及
/// 整併備份（`backups\*`）裡的副本一併刪除，否則備份會留下仍可使用的權杖。
pub(crate) fn forget_everywhere(data_dir: &Path, prefix: &str, package_id: &str) {
    let had_shared_file = kinds()
        .iter()
        .any(|(kind, shared)| *kind == prefix && *shared);
    let mut names: Vec<String> = file_name(prefix, package_id).into_iter().collect();
    for legacy in LEGACY_MIGRATION_MAP
        .iter()
        .filter(|legacy| legacy.package_id == package_id || legacy.legacy_id == package_id)
    {
        names.extend(file_name(prefix, legacy.legacy_id));
        names.extend(file_name(prefix, legacy.package_id));
        if had_shared_file && legacy.legacy_id == LEGACY_TOKEN_OWNER {
            names.push(format!("{prefix}.bin"));
        }
    }
    forget_files(data_dir, &names);
}

/// 刪除名稱固定的憑證（例如 AI 帳號的 `ai-codex`），連同整併備份裡的副本。
pub(crate) fn forget_secret(data_dir: &Path, name: &str) {
    crate::secret_store::delete(data_dir, name);
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    if !name.is_empty() && name.chars().all(plain) {
        forget_files(data_dir, &[format!("{name}.bin")]);
    }
}

/// 從資料資料夾與每一份整併備份（含 `superseded`）刪除這些憑證檔。
fn forget_files(data_dir: &Path, names: &[String]) {
    let forget_in = |base: &Path| {
        for name in names {
            let path = base.join(SECRETS_DIR).join(name);
            match fs::remove_file(&path) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => {
                    tracing::warn!(error = %err, "刪除備份中的帳號憑證失敗");
                }
                _ => {}
            }
        }
    };
    forget_in(data_dir);
    for backup in folders_in(&data_dir.join("backups")) {
        forget_in(&backup);
        for kept in folders_in(&backup.join("superseded")) {
            forget_in(&kept);
        }
    }
}

fn folders_in(dir: &Path) -> Vec<std::path::PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

/// 列出舊官方套件的憑證檔要改成的檔名。新套件已有同一種憑證時不搬（絕不覆寫）；`is_held` 為
/// `true` 的舊套件 ID 不參與。
///
/// # Errors
/// 無法確認檔案是否存在時回傳 I/O 錯誤。
pub fn plan_credential_moves(
    data_dir: &Path,
    is_held: &dyn Fn(&str) -> bool,
) -> io::Result<Vec<CredentialMove>> {
    let secrets = data_dir.join(SECRETS_DIR);
    let mut moves = Vec::new();
    if !secrets.try_exists()? {
        return Ok(moves);
    }
    for (prefix, had_shared_file) in kinds() {
        let shared = format!("{prefix}.bin");
        let mut owners: Vec<String> = Vec::new();
        let mut from_shared = false;
        for legacy in LEGACY_MIGRATION_MAP.iter().filter(|l| l.is_renamed()) {
            for id in [legacy.legacy_id, legacy.package_id] {
                let is_old = id == legacy.legacy_id;
                if (is_old && is_held(id)) || owners.iter().any(|owner| owner == id) {
                    continue;
                }
                let Some(name) = file_name(prefix, id) else {
                    continue;
                };
                if secrets.join(name).try_exists()? {
                    owners.push(id.to_string());
                } else if had_shared_file
                    && id == LEGACY_TOKEN_OWNER
                    && secrets.join(&shared).try_exists()?
                {
                    // 尚未改成各自一份的舊檔：只屬於官方行事曆
                    owners.push(id.to_string());
                    from_shared = true;
                }
            }
        }
        for (old, new) in plan_package_moves(&owners) {
            let from = if from_shared && old == LEGACY_TOKEN_OWNER {
                Some(shared.clone())
            } else {
                file_name(prefix, old)
            };
            if let (Some(from), Some(to)) = (from, file_name(prefix, new)) {
                moves.push(CredentialMove { from, to });
            }
        }
    }
    Ok(moves)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::oauth::is_connected;
    use crate::secret_store;
    use std::path::PathBuf;

    const CALENDAR: &str = "com.deskkit.calendar";
    const NOTES: &str = "com.deskkit.notes-todo";
    const TIME: &str = "com.deskkit.time";
    const FOCUS: &str = "com.deskkit.focus";

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("deskkit-cred-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn apply(dir: &Path, moves: &[CredentialMove]) {
        let secrets = dir.join(SECRETS_DIR);
        for m in moves {
            std::fs::copy(secrets.join(&m.from), secrets.join(&m.to)).unwrap();
        }
    }

    /// 真正以 DPAPI 加密的權杖：原樣複製檔案後，新的套件讀得到同一個帳號。
    #[test]
    fn 複製密文後新套件仍連結同一帳號() {
        let dir = temp("all");
        let save = |provider: Provider, id: &str, value: &str| {
            secret_store::save(&dir, &provider.secret_name(id).unwrap(), value).unwrap();
        };
        save(Provider::Google, CALENDAR, "g-cal");
        save(Provider::Microsoft, CALENDAR, "m-cal");
        save(Provider::GoogleTasks, NOTES, "g-todo");
        save(Provider::MicrosoftTodo, NOTES, "m-todo");
        let apple = |id: &str| {
            format!(
                "{APPLE_SECRET_PREFIX}--{}",
                encode_widget_id_suffix(id).unwrap()
            )
        };
        secret_store::save(&dir, &apple(NOTES), "apple-pw").unwrap();

        let moves = plan_credential_moves(&dir, &|_| false).unwrap();
        assert_eq!(moves.len(), 5);
        apply(&dir, &moves);
        for (provider, id, value) in [
            (Provider::Google, TIME, "g-cal"),
            (Provider::Microsoft, TIME, "m-cal"),
            (Provider::GoogleTasks, FOCUS, "g-todo"),
            (Provider::MicrosoftTodo, FOCUS, "m-todo"),
        ] {
            assert!(is_connected(id, provider, &dir));
            let name = provider.secret_name(id).unwrap();
            assert_eq!(secret_store::load(&dir, &name).as_deref(), Some(value));
        }
        assert_eq!(
            secret_store::load(&dir, &apple(FOCUS)).as_deref(),
            Some("apple-pw")
        );
        // 已經搬過：不再列出（不覆寫之後輪替過的權杖）
        assert_eq!(plan_credential_moves(&dir, &|_| false).unwrap(), Vec::new());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 中斷連結後，備份裡不可留下仍可使用的權杖；別的帳號與別的小工具不受影響。
    #[test]
    fn 中斷連結時一併刪除備份中的權杖() {
        let dir = temp("forget");
        let secret = |provider: Provider, id: &str| {
            format!("secrets/{}.bin", provider.secret_name(id).unwrap())
        };
        let backup = "backups/before-widget-merge-2026-09-21-221320";
        let superseded = format!("{backup}/superseded/0123456789ab");
        let bases = ["", backup, superseded.as_str()];
        let gone = [
            secret(Provider::Microsoft, CALENDAR),
            secret(Provider::Microsoft, TIME),
            "secrets/calendar-microsoft.bin".to_string(),
        ];
        let kept = [
            secret(Provider::Google, CALENDAR),
            secret(Provider::MicrosoftTodo, NOTES),
            secret(Provider::Microsoft, "com.example.other"),
            "secrets/calendar-google.bin".to_string(),
            "configs/com.deskkit.calendar.toml".to_string(),
        ];
        for base in bases {
            for rel in gone.iter().chain(&kept) {
                let path = dir.join(base).join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"cipher").unwrap();
            }
        }
        // 第三方小工具中斷自己的帳號：備份中官方行事曆的不受影響
        crate::calendar::oauth::disconnect("com.example.third", Provider::Microsoft, &dir);
        assert!(dir.join(backup).join(&gone[0]).exists());
        crate::calendar::oauth::disconnect(TIME, Provider::Microsoft, &dir);
        for base in bases {
            for rel in &gone {
                assert!(!dir.join(base).join(rel).exists(), "{base}/{rel}");
            }
            for rel in &kept {
                assert!(dir.join(base).join(rel).exists(), "{base}/{rel}");
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 登出 AI 帳號：備份裡的權杖也刪除。名稱取自 `ai_login.rs` 本身，新增供應商時自動涵蓋。
    #[test]
    fn 登出_ai_帳號也刪除備份裡的權杖() {
        let source = include_str!("ai_login.rs");
        let production = source.split("mod tests {").next().unwrap();
        // 不是登入憑證：安裝識別碼、執行緒名稱
        let others = ["ai-host-id", "ai-login", "ai-usage"];
        let names: std::collections::BTreeSet<&str> = production
            .split('"')
            .filter(|text| {
                text.strip_prefix("ai-").is_some_and(|rest| {
                    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                }) && !others.contains(text)
            })
            .collect();
        assert!(
            names.contains("ai-codex") && names.contains("ai-openrouter") && names.len() >= 4,
            "{names:?}"
        );

        // 設定頁列出的每一個服務都在內
        for service in deskkit_common::account_services::groups()
            .iter()
            .filter(|group| group.package == "com.deskkit.ai-usage")
            .flat_map(|group| group.services)
        {
            let name = format!("ai-{}", service.id);
            assert!(names.contains(name.as_str()), "{name}");
        }

        let dir = temp("ai");
        let bases = [
            "",
            "backups/before-widget-merge-2026-09-21-221320",
            "backups/before-widget-merge-2026-09-21-221320/superseded/0123456789ab",
            "backups/before-widget-merge-2026-09-22-080000",
        ];
        let path =
            |base: &str, name: &str| dir.join(base).join(SECRETS_DIR).join(format!("{name}.bin"));
        for base in bases {
            for name in names.iter().chain(&["ai-host-id"]) {
                std::fs::create_dir_all(path(base, name).parent().unwrap()).unwrap();
                std::fs::write(path(base, name), b"cipher").unwrap();
            }
        }
        let mut left = names.clone();
        for name in &names {
            crate::ai_login::delete_credential(&dir, name);
            left.remove(name);
            for base in bases {
                assert!(!path(base, name).exists(), "{base}/{name}");
                assert!(left.iter().all(|other| path(base, other).exists()));
                assert!(path(base, "ai-host-id").exists());
            }
        }
        // 名稱不可用來跳出憑證資料夾
        std::fs::write(dir.join("keep.bin"), b"x").unwrap();
        forget_secret(&dir, "../keep");
        assert!(dir.join("keep.bin").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn 早期共用的行事曆權杖也會搬且保留中的套件不動() {
        let dir = temp("shared");
        assert_eq!(plan_credential_moves(&dir, &|_| false).unwrap(), Vec::new());
        secret_store::save(&dir, "calendar-microsoft", "shared-rt").unwrap();
        assert_eq!(
            plan_credential_moves(&dir, &|id| id == CALENDAR).unwrap(),
            Vec::new()
        );
        let moves = plan_credential_moves(&dir, &|_| false).unwrap();
        assert_eq!(
            moves,
            vec![CredentialMove {
                from: "calendar-microsoft.bin".to_string(),
                to: "calendar-microsoft--com_ddeskkit_dtime.bin".to_string(),
            }]
        );
        apply(&dir, &moves);
        assert!(is_connected(TIME, Provider::Microsoft, &dir));
        let _ = std::fs::remove_dir_all(dir);
    }
}
