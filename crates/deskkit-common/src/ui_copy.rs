//! 全程式共用的介面用詞（系統匣選單、卡片右鍵選單、管理中心與輔助視窗單一真相來源）。
//!
//! 區分「從桌面移除」（暫時隱藏，套件保留）與「解除安裝」（刪除套件），
//! 並統一外觀主題與桌面操作名稱，避免跨介面用詞分歧。

#![forbid(unsafe_code)]

use crate::ThemeMode;

/// 自動跟隨 Windows 系統外觀的顯示名稱。
pub const THEME_AUTO_LABEL: &str = "自動（跟隨系統）";
/// 「重新排列小工具」動作名稱（管理中心與系統匣共用）。
pub const LABEL_REARRANGE_WIDGETS: &str = "重新排列小工具";
/// 將小工具自桌面隱藏（不刪除套件）的動作名稱。
pub const LABEL_REMOVE_FROM_DESKTOP: &str = "從桌面移除";
/// 刪除套件的精簡按鈕名稱。
pub const LABEL_UNINSTALL: &str = "解除安裝";
/// 刪除套件的完整動作名稱。
pub const LABEL_UNINSTALL_WIDGET: &str = "解除安裝小工具";
/// 重新安裝套件的按鈕名稱。
pub const LABEL_REINSTALL: &str = "重新安裝…";

/// 取得 [`ThemeMode`] 的統一繁體中文顯示名稱。
#[must_use]
pub const fn theme_mode_label(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::Light => "淺色",
        ThemeMode::Dark => "深色",
        ThemeMode::Tinted => "桌布著色",
        ThemeMode::HighContrast => "高對比",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_labels_are_concise_and_consistent() {
        assert_eq!(theme_mode_label(ThemeMode::Dark), "深色");
        assert_eq!(theme_mode_label(ThemeMode::Light), "淺色");
        assert_eq!(theme_mode_label(ThemeMode::Tinted), "桌布著色");
        assert_eq!(theme_mode_label(ThemeMode::HighContrast), "高對比");
        assert_ne!(LABEL_REMOVE_FROM_DESKTOP, LABEL_UNINSTALL);
    }
}
