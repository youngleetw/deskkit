//! 應用程式內更新（`FP-24`）在磁碟與登錄上使用的名稱：唯一的定義處。
//!
//! `scripts/install.ps1` 與 `scripts/uninstall.ps1` 也必須認得這些名稱（停止更新程式、清掉換版殘留、清除
//! 含憑證的設定副本）；本檔的測試會讀取兩個腳本，確認名稱與清除規則沒有和這裡分歧。改名時兩邊一起改。

#![forbid(unsafe_code)]

/// 安裝目錄的擁有權標記（`install.ps1` 與更新程式寫入；只有帶標記的資料夾才會被改名或刪除）。
pub const OWNER_MARKER: &str = ".deskkit-install";
/// 安裝目錄的完成標記：新版完整放入後**最後**寫入；沒有它的安裝目錄視為複製到一半。
pub const COMPLETE_MARKER: &str = ".deskkit-complete";
/// 結果檔名（`updates` 資料夾）。
pub const RESULT_FILE_NAME: &str = "last-result.txt";
/// 換版日誌檔名（`updates` 資料夾）。
pub const JOURNAL_FILE_NAME: &str = "swap-state.txt";
/// 新版的就緒標記檔名（`updates` 資料夾；新版主迴圈開始時寫入自己的版本號）。
pub const READY_FILE_NAME: &str = "ready.txt";
/// 「已可安裝」的紀錄（`updates` 資料夾）。
pub const PENDING_FILE_NAME: &str = "pending-install.txt";
/// 資料快照資料夾（`updates` 資料夾）。
pub const SNAPSHOT_DIR_NAME: &str = "data-snapshot";
/// 建立中的資料快照（完成後才改名為 [`SNAPSHOT_DIR_NAME`]）。
pub const SNAPSHOT_STAGING_DIR_NAME: &str = "data-snapshot.tmp";
/// 還原前另存目前檔案的副檔名（完整名稱見 [`pre_rollback_name`]）。
pub const PRE_ROLLBACK_SUFFIX: &str = "pre-rollback";
/// 還原時的暫存檔副檔名（完整名稱見 [`restore_tmp_name`]）。
pub const RESTORE_TMP_SUFFIX: &str = "restore-tmp";
/// 更新程式暫存複本的資料夾前綴（`updates\updater-<pid>\`）。
pub const UPDATER_DIR_PREFIX: &str = "updater-";
/// 登入時 `--recover` 固定使用的執行檔複本資料夾（`updates\recover\`）。
pub const RECOVER_DIR_NAME: &str = "recover";
/// 更新程式執行期間持有的互斥鎖（`--recover` 與主程式看到它就不碰日誌）。
pub const UPDATER_MUTEX_NAME: &str = "Local\\DeskKit.Updater";
/// `RunOnce` 的值名稱。
pub const RUNONCE_VALUE_NAME: &str = "DeskKitUpdateRecovery";
/// `RunOnce` 的登錄機碼（`HKCU`）。
pub const RUNONCE_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";

/// 還原前另存的副本：`<檔名>.<換版編號>.pre-rollback`（綁定這次換版）。
#[must_use]
pub fn pre_rollback_name(name: &str, swap_id: &str) -> String {
    format!("{name}.{swap_id}.{PRE_ROLLBACK_SUFFIX}")
}

/// 還原時寫在旁邊的暫存檔：`<檔名>.restore-tmp`。
#[must_use]
pub fn restore_tmp_name(name: &str) -> String {
    format!("{name}.{RESTORE_TMP_SUFFIX}")
}

/// 這個行程的更新程式複本資料夾名稱。
#[must_use]
pub fn updater_dir_name(pid: u32) -> String {
    format!("{UPDATER_DIR_PREFIX}{pid}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn script(name: &str) -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts")
            .join(name);
        std::fs::read_to_string(&path).unwrap_or_else(|e| unreachable!("{}: {e}", path.display()))
    }

    /// 兩個腳本都要認得的名稱（停止更新程式與清掉換版殘留的段落在兩個腳本中相同）。
    #[test]
    fn both_scripts_know_every_update_file_and_folder_name() {
        let shared = [
            JOURNAL_FILE_NAME,
            READY_FILE_NAME,
            PENDING_FILE_NAME,
            SNAPSHOT_DIR_NAME,
            SNAPSHOT_STAGING_DIR_NAME,
            UPDATER_MUTEX_NAME,
            RUNONCE_VALUE_NAME,
            RUNONCE_SUBKEY,
            OWNER_MARKER,
        ];
        for file in ["install.ps1", "uninstall.ps1"] {
            let text = script(file);
            for name in shared {
                assert!(text.contains(name), "{file} does not know {name}");
            }
            // 更新程式與 `--recover` 的複本：`updates\updater-*\`、`updates\recover\`
            assert!(
                text.contains(&format!("\\{UPDATER_DIR_PREFIX}'")),
                "{file}: updater copies"
            );
            assert!(
                text.contains(&format!("\\{RECOVER_DIR_NAME}\\")),
                "{file}: recover copy"
            );
        }
        assert!(script("install.ps1").contains(COMPLETE_MARKER));
        let uninstall = script("uninstall.ps1");
        assert!(uninstall.contains(&format!("\"{UPDATER_DIR_PREFIX}*\"")));
        assert!(uninstall.contains(&format!("\"{RECOVER_DIR_NAME}\"")));
        assert!(uninstall.contains(&format!("updates\\{SNAPSHOT_DIR_NAME}\\configs")));
    }

    /// 保留資料的解除安裝：實際執行腳本中清除憑證的段落（不執行其餘部分），備份裡的副本也要清掉。
    #[test]
    fn uninstall_scrubs_credentials_from_the_migration_backups() {
        use std::fs;

        let text = script("uninstall.ps1");
        let from = text.find("    # 登入憑證不隨設定保留").unwrap();
        let to = text.find("    # 應用程式內更新的快取").unwrap();
        let root = std::env::temp_dir().join(format!("deskkit-uninstall-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        let backup = "backups/before-widget-merge-2026-09-21-221320";
        let kept = format!("{backup}/superseded/0123456789ab");
        let secret = "[values]\nics_url = \"dpapi:v1:x\"\n";
        let plain = "[values]\nmode = \"clock\"\nics_url = \"\"\n";
        let mut gone = Vec::new();
        let mut stays = Vec::new();
        for base in ["", backup, kept.as_str(), "updates/data-snapshot"] {
            let mut write = |rel: &str, body: &str, removed: bool| {
                let path = data.join(base).join(rel);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, body).unwrap();
                if removed { &mut gone } else { &mut stays }.push(path);
            };
            if !base.starts_with("updates") {
                write("secrets/calendar-google.bin", "cipher", true);
            }
            write("configs/com.deskkit.calendar.toml", secret, true);
            write("configs/com.deskkit.calendar.toml.bak", secret, true);
            write("configs/com.deskkit.clock.toml", plain, false);
            write("widget-data/com.deskkit.notes-todo/kv.json", "{}", false);
            write("layout.json", "{}", false);
        }
        // 不是 DeskKit 建立的備份不動
        let other = data.join("backups/mine/secrets/a.bin");
        fs::create_dir_all(other.parent().unwrap()).unwrap();
        fs::write(&other, "x").unwrap();
        stays.push(other);

        let run = root.join("scrub.ps1");
        let body = format!(
            "\u{feff}$ErrorActionPreference = 'Stop'\r\n$userData = '{}'\r\n{}\r\nWrite-Output $script:removedConfigs\r\n",
            data.display(),
            &text[from..to]
        );
        fs::write(&run, body).unwrap();
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&run)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "8");
        for path in &gone {
            assert!(!path.exists(), "{}", path.display());
        }
        for path in &stays {
            assert!(path.exists(), "{}", path.display());
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// 解除安裝時清除含憑證的設定檔：規則必須涵蓋還原舊版時另存的副本與暫存檔（以 .NET 規則實際比對）。
    #[test]
    fn the_uninstall_scrub_matches_every_config_copy_name() {
        let text = script("uninstall.ps1");
        let marker = "$_.Name -match '";
        let start = text.find(marker).map_or_else(
            || unreachable!("scrub rule not found"),
            |i| i + marker.len(),
        );
        let pattern = &text[start..start + text[start..].find('\'').unwrap_or(0)];
        assert_ne!(pattern, "");
        let config = "com.deskkit.clock.toml";
        let names = [
            config.to_string(),
            format!("{config}.bak"),
            pre_rollback_name(config, "1a2b3c-42"),
            restore_tmp_name(config),
        ];
        let checks: Vec<String> = names
            .iter()
            .map(|n| format!("[int]('{n}' -match '{pattern}')"))
            .collect();
        let output = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!("({}) -join ''", checks.join(",")))
            .output()
            .unwrap_or_else(|e| unreachable!("powershell: {e}"));
        let flags = String::from_utf8_lossy(&output.stdout).trim().to_string();
        assert_eq!(flags, "1".repeat(names.len()), "{pattern} vs {names:?}");
    }
}
