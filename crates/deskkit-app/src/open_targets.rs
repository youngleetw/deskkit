//! 點卡片上的磁碟、股票或行程時開啟它：檔案總管或瀏覽器。
//!
//! 呼叫前已由 `execute_host_actions` 確認權限，並確認是使用者點擊。這裡再檢查一次目標：
//!
//! - 磁碟只收代號，而且要是最近一次遙測列出的本機磁碟；
//! - 行程的連結必須就寫在這張卡片的行程資料裡（宿主自己同步回來的），小工具不能送別的網址；
//! - 開啟會等檔案總管或瀏覽器回應，一律在背景執行緒，不卡住桌面。
//!
//! 網址不寫進記錄。

#![forbid(unsafe_code)]

use std::path::PathBuf;

use deskkit_common::host_actions::is_safe_external_uri;
use deskkit_common::host_actions::parse_disk_open;
use deskkit_connect::calendar::event_link;
use deskkit_desktop::{VettedLaunch, launch_vetted};

use super::ActiveWidget;

/// 處理 `disk/open` 與 `calendar/open`；不是這兩個動作時回傳 `false`。
pub(super) fn handle(widget: &ActiveWidget, action_path: &str) -> bool {
    let verb = deskkit_common::host_actions::host_action_verb(action_path);
    match verb {
        "disk/open" => match drive_root(action_path, deskkit_telemetry::is_listed_drive) {
            Some(root) => in_background(VettedLaunch::Folder(root)),
            None => refuse(widget, verb),
        },
        "calendar/open" => match event_link(&widget.config_values, action_path) {
            Some(link) => open_link(link),
            None => refuse(widget, verb),
        },
        _ => return false,
    }
    true
}

/// 在瀏覽器開啟已通過網域檢查的連結。
pub(super) fn open_link(link: &str) {
    if is_safe_external_uri(link) {
        in_background(VettedLaunch::Uri(link.trim().to_string()));
    }
}

fn drive_root(action_path: &str, listed: impl Fn(char) -> bool) -> Option<PathBuf> {
    let letter = parse_disk_open(action_path).filter(|letter| listed(*letter))?;
    Some(PathBuf::from(format!("{letter}:\\")))
}

fn refuse(widget: &ActiveWidget, verb: &str) {
    tracing::warn!(
        widget_id = widget.id(),
        verb,
        "目標不在卡片目前的資料裡，沒有開啟"
    );
}

fn in_background(item: VettedLaunch) {
    let _ = std::thread::Builder::new()
        .name("deskkit-open".to_string())
        .spawn(move || {
            if !launch_vetted(&item) {
                tracing::warn!("Windows 沒有開啟點選的項目");
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_drives_in_the_latest_telemetry_open() {
        let listed = |letter| letter == 'C';
        assert_eq!(
            drive_root("disk/open?C", listed),
            Some(PathBuf::from("C:\\"))
        );
        for bad in ["disk/open?D", "disk/open?C:\\Windows", "disk/open?"] {
            assert_eq!(drive_root(bad, listed), None, "{bad}");
        }
    }
}
