//! 從 Claude Code 官方的狀態列（`statusLine`）取得方案用量。
//!
//! Claude Code 更新狀態列時會執行 `settings.json` 裡 `statusLine` 的指令，並從標準輸入交給它一份 JSON；
//! 使用訂閱方案時，裡面有五小時與每週額度的已用百分比與重置時間
//! （<https://code.claude.com/docs/en/statusline>）。
//!
//! - [`record`]：只取出這兩個百分比、重置時間與取得的時間，寫進 `DeskKit` 的資料夾。
//! - [`command`]：交給 Claude Code 執行的指令；使用者原本的狀態列照常執行。
//! - [`settings_text`]、[`settings_file`]：只改 `settings.json` 的 `statusLine`，其他內容一個字都不動。
//! - [`link`]：開啟、還原與目前的狀態。
//!
//! 執行檔 `deskkit-claude-status.exe` 是 Claude Code 執行的小程式；主程式也用這個函式庫開啟與還原。
#![forbid(unsafe_code)]

pub mod command;
pub mod link;
pub mod record;
pub mod settings_file;
pub mod settings_text;

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 執行檔的檔名。
pub const HELPER_EXE: &str = "deskkit-claude-status.exe";
/// 這個功能在 `DeskKit` 資料夾裡的子資料夾。
pub const FOLDER: &str = "claude-status-line";

/// 這個功能的資料夾。
#[must_use]
pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join(FOLDER)
}

/// 現在的 Unix 時間（秒）。
#[must_use]
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Claude Code 使用者設定檔的位置：設了 `CLAUDE_CONFIG_DIR` 時在那裡，否則在 `%USERPROFILE%\.claude`。
#[must_use]
pub fn settings_path(env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let get = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let folder = get("CLAUDE_CONFIG_DIR").or_else(|| Some(get("USERPROFILE")?.join(".claude")))?;
    folder.is_absolute().then(|| folder.join("settings.json"))
}
