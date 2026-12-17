//! 更新程式測試共用的小工具。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deskkit_common::semver::Version;

use super::{APP_EXE_NAME, RetryPolicy, VERSION_FILE_NAME};

/// 不重試、不等待。
pub const FAST: RetryPolicy = RetryPolicy {
    attempts: 1,
    delay: Duration::ZERO,
    deadline: None,
};

/// 全新的暫存資料夾。
pub fn temp_root(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "deskkit-apply-{tag}-{}-{nanos:x}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 建立一份假的 DeskKit（主程式內容為 `marker`）。
pub fn make_build(dir: &Path, version: &str, marker: &str) {
    fs::create_dir_all(dir.join("packages")).unwrap();
    fs::write(dir.join(APP_EXE_NAME), marker).unwrap();
    fs::write(dir.join(VERSION_FILE_NAME), format!("{version}\r\n")).unwrap();
    fs::write(dir.join("packages").join("marker.txt"), marker).unwrap();
}

/// 解析版本號。
pub fn v(text: &str) -> Version {
    Version::parse(text).unwrap()
}
