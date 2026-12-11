//! 小工具 ID 的格式規則。
//!
//! 小工具 ID 會直接成為套件資料夾、設定檔、KV 資料與權杖的檔名。Win32 路徑正規化會去掉
//! 路徑段尾端的點與空白（`com.victim.x.` 與 `com.victim.x` 指向同一個資料夾），而且
//! `con`、`nul`、`com1` 之類的段名會被當成裝置。因此 ID 的每一段都必須以英數字開頭與結尾，
//! 讓「兩個不同的合法 ID」一定對應到「兩個不同的資料夾」。
//!
//! 規則：
//! - 全長 1..=[`MAX_WIDGET_ID_LEN`] 位元組；
//! - 以 `.` 分成至少兩段，每段符合 `[a-z0-9]([a-z0-9_-]*[a-z0-9])?`（因此不會有開頭／結尾的點、`..`、
//!   `.-` 之類的組合，也不允許大寫：Windows 檔案系統不分大小寫）；
//! - 任何一段都不得是 Windows 保留裝置名（`con`、`prn`、`aux`、`nul`、`com0`–`com9`、`lpt0`–`lpt9`）。

#![forbid(unsafe_code)]

/// 小工具 ID 的長度上限（位元組；ID 只允許 ASCII）。
pub const MAX_WIDGET_ID_LEN: usize = 128;

/// Windows 保留的裝置名（任何副檔名都一樣是裝置）。`com0`／`lpt0` 自 Windows 11 起也被保留。
const RESERVED_DEVICE_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
    "com8", "com9", "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// 小工具 ID 不合法的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetIdError {
    /// 空字串
    Empty,
    /// 超過 [`MAX_WIDGET_ID_LEN`]
    TooLong,
    /// 不到兩段（缺少 `.`）
    TooFewSegments,
    /// 某段為空、開頭或結尾不是英數字，或含不允許的字元
    BadSegment,
    /// 某段是 Windows 保留裝置名
    ReservedDeviceName,
}

impl WidgetIdError {
    /// 給開發者看的英文說明（會出現在 `wgt verify` 與安裝錯誤中）。
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Empty => "it is empty",
            Self::TooLong => "it is longer than 128 characters",
            Self::TooFewSegments => "it needs at least two dot-separated parts",
            Self::BadSegment => {
                "every dot-separated part must start and end with a-z or 0-9 and may only contain a-z, 0-9, '-' and '_' (no leading, trailing or doubled dots)"
            }
            Self::ReservedDeviceName => {
                "a part is a reserved Windows device name (con, prn, aux, nul, com0-com9, lpt0-lpt9)"
            }
        }
    }
}

/// 檢查小工具 ID 格式（見模組說明）。
///
/// # Errors
/// 不符合規則時回傳第一個違反的 [`WidgetIdError`]。
pub fn check_widget_id(id: &str) -> Result<(), WidgetIdError> {
    if id.is_empty() {
        return Err(WidgetIdError::Empty);
    }
    if id.len() > MAX_WIDGET_ID_LEN {
        return Err(WidgetIdError::TooLong);
    }
    let mut segments = 0usize;
    for segment in id.split('.') {
        segments += 1;
        if !is_valid_segment(segment) {
            return Err(WidgetIdError::BadSegment);
        }
        if RESERVED_DEVICE_NAMES
            .iter()
            .any(|name| segment.eq_ignore_ascii_case(name))
        {
            return Err(WidgetIdError::ReservedDeviceName);
        }
    }
    if segments < 2 {
        return Err(WidgetIdError::TooFewSegments);
    }
    Ok(())
}

/// 小工具 ID 是否合法（[`check_widget_id`] 的布林版）。
#[must_use]
pub fn is_valid_widget_id(id: &str) -> bool {
    check_widget_id(id).is_ok()
}

/// 單一段是否符合 `[a-z0-9]([a-z0-9_-]*[a-z0-9])?`。
fn is_valid_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    let edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    edge(first) && edge(last) && bytes.iter().all(|&b| edge(b) || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_ordinary_reverse_domain_ids() {
        for ok in [
            "com.example.clock",
            "a.b",
            "com.example.ok-1_x",
            "io.github.user-name.widget2",
            "com.console.x", // 只有整段等於裝置名才拒絕
            "x.com10",
        ] {
            assert_eq!(check_widget_id(ok), Ok(()), "{ok}");
        }
    }

    #[test]
    fn rejects_ids_that_windows_would_alias_or_treat_as_devices() {
        let cases: &[(&str, WidgetIdError)] = &[
            ("", WidgetIdError::Empty),
            ("a.b.", WidgetIdError::BadSegment),
            (".a.b", WidgetIdError::BadSegment),
            ("a..b", WidgetIdError::BadSegment),
            ("a.-b", WidgetIdError::BadSegment),
            ("a.b-", WidgetIdError::BadSegment),
            ("a._b", WidgetIdError::BadSegment),
            ("a.b ", WidgetIdError::BadSegment),
            ("A.b", WidgetIdError::BadSegment),
            ("a/b.c", WidgetIdError::BadSegment),
            ("abc", WidgetIdError::TooFewSegments),
            ("con.x", WidgetIdError::ReservedDeviceName),
            ("com.example.nul", WidgetIdError::ReservedDeviceName),
            ("x.lpt9", WidgetIdError::ReservedDeviceName),
            ("x.com1.y", WidgetIdError::ReservedDeviceName),
            ("aux.prn", WidgetIdError::ReservedDeviceName),
        ];
        for (id, want) in cases {
            assert_eq!(check_widget_id(id), Err(*want), "{id:?}");
        }
    }

    #[test]
    fn length_is_capped_at_128_bytes() {
        let at_limit = format!("a.{}", "b".repeat(MAX_WIDGET_ID_LEN - 2));
        assert_eq!(at_limit.len(), MAX_WIDGET_ID_LEN);
        assert!(is_valid_widget_id(&at_limit));
        let over = format!("{at_limit}c");
        assert_eq!(check_widget_id(&over), Err(WidgetIdError::TooLong));
    }

    /// 記錄 Win32 路徑正規化的實際行為（本專案為何必須擋尾點）：
    /// 以 `std::fs` 建立 `a.b.` 後，`a.b` 就存在且是同一個資料夾。
    #[cfg(windows)]
    #[test]
    fn windows_strips_trailing_dots_from_path_segments() {
        let root = std::env::temp_dir().join(format!(
            "deskkit-trailing-dot-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        std::fs::create_dir(root.join("a.b.")).expect("create a.b.");
        assert!(root.join("a.b").is_dir(), "a.b. aliases a.b on Windows");
        std::fs::write(root.join("a.b.").join("probe.txt"), b"x").expect("write via alias");
        assert!(root.join("a.b").join("probe.txt").is_file());
        let names: Vec<String> = std::fs::read_dir(&root)
            .expect("list")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.b".to_string()], "only one folder exists");
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
