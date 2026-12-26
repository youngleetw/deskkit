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
///
/// # Errors
/// 有檔案刪不掉。
pub(crate) fn forget_everywhere(
    data_dir: &Path,
    prefix: &str,
    package_id: &str,
) -> Result<(), String> {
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
    forget_files(data_dir, &names)
}

/// 刪除名稱固定的憑證（例如 AI 帳號的 `ai-codex`），連同整併備份裡的副本。
///
/// # Errors
/// 有檔案刪不掉。
pub(crate) fn forget_secret(data_dir: &Path, name: &str) -> Result<(), String> {
    let deleted = crate::secret_store::delete(data_dir, name);
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    if name.is_empty() || !name.chars().all(plain) {
        return deleted;
    }
    deleted.and(forget_files(data_dir, &[format!("{name}.bin")]))
}

/// 從資料資料夾與每一份整併備份（含 `superseded`）刪除這些憑證檔；一個刪不掉時仍繼續刪其他的。
fn forget_files(data_dir: &Path, names: &[String]) -> Result<(), String> {
    let mut result = Ok(());
    for base in bases(data_dir) {
        for name in names {
            let removed = crate::secret_store::remove(&base.join(SECRETS_DIR).join(name));
            if let Err(err) = removed {
                tracing::warn!(error = %err, "刪除帳號憑證失敗");
                result = Err(err);
            }
        }
    }
    result
}

/// 可能有憑證檔的地方：資料資料夾、每一份整併備份與它的 `superseded`。
fn bases(data_dir: &Path) -> Vec<std::path::PathBuf> {
    let mut bases = vec![data_dir.to_path_buf()];
    for backup in folders_in(&data_dir.join("backups")) {
        let superseded = folders_in(&backup.join("superseded"));
        bases.push(backup);
        bases.extend(superseded);
    }
    bases
}

/// 每一個 `secrets` 資料夾解析連結之後都還在資料資料夾裡：解除安裝不可以刪到外面的檔案。
///
/// # Errors
/// 有一個指向別處，或無法確認。
pub(crate) fn secrets_stay_inside(data_dir: &Path) -> Result<(), String> {
    let fail = |err: &dyn std::fmt::Display| format!("無法確認登入資料的位置: {err}");
    let root = fs::canonicalize(data_dir).map_err(|err| fail(&err))?;
    for base in bases(data_dir) {
        match fs::canonicalize(base.join(SECRETS_DIR)) {
            Ok(real) if real.starts_with(&root) => {}
            Ok(_) => return Err(fail(&"資料夾指向 DeskKit 以外的地方")),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(fail(&err)),
        }
    }
    Ok(())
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
        crate::calendar::oauth::disconnect("com.example.third", Provider::Microsoft, &dir).unwrap();
        assert!(dir.join(backup).join(&gone[0]).exists());
        crate::calendar::oauth::disconnect(TIME, Provider::Microsoft, &dir).unwrap();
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

    /// 登出 AI 帳號：備份裡的權杖也刪除。名稱取自服務對照表，新增服務時自動涵蓋。
    #[test]
    fn 登出_ai_帳號也刪除備份裡的權杖() {
        use deskkit_common::ai_providers::AI_PROVIDERS;
        // 目錄裡有的才能連結；開放登入的一定都在目錄裡
        let services: Vec<&str> = AI_PROVIDERS
            .iter()
            .filter(|p| {
                let listed = crate::accounts::Account::from_service(p.id).is_some();
                assert!(listed || !p.offered, "{}", p.id);
                // 只從官方程式讀取的服務沒有憑證檔
                let local = deskkit_common::account_services::groups()
                    .iter()
                    .flat_map(|g| g.services)
                    .any(|s| s.id == p.id && !s.sign_in && s.key.is_none());
                listed && !local
            })
            .map(|p| p.id)
            .collect();
        assert!(services.len() >= 11, "{services:?}");

        let dir = temp("ai");
        let bases = [
            "",
            "backups/before-widget-merge-2026-09-21-221320",
            "backups/before-widget-merge-2026-09-21-221320/superseded/0123456789ab",
            "backups/before-widget-merge-2026-09-22-080000",
        ];
        let folder = |base: &str| dir.join(base).join(SECRETS_DIR);
        let path = |base: &str, id: &str| folder(base).join(format!("ai-{id}.bin"));
        // `ai-host-id` 是安裝識別碼，不是登入憑證
        let fill = || {
            for base in bases {
                std::fs::create_dir_all(folder(base)).unwrap();
                for id in services.iter().chain(&["host-id"]) {
                    std::fs::write(path(base, id), b"cipher").unwrap();
                }
            }
        };
        fill();
        for (done, id) in services.iter().enumerate() {
            crate::ai_login::logout(id, &dir).unwrap();
            for base in bases {
                assert!(!path(base, id).exists(), "{base}/{id}");
                let left = &services[done + 1..];
                assert!(left.iter().all(|other| path(base, other).exists()));
                assert!(path(base, "host-id").exists());
            }
        }
        // 全部登出
        fill();
        crate::ai_login::logout("all", &dir).unwrap();
        for base in bases {
            assert_eq!(
                std::fs::read_dir(folder(base)).unwrap().count(),
                1,
                "{base}"
            );
        }
        // 名稱不可用來跳出憑證資料夾
        std::fs::write(dir.join("keep.bin"), b"x").unwrap();
        forget_secret(&dir, "../keep").unwrap();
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
