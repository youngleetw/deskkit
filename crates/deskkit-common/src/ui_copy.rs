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
/// Smart Stack：自動輪替的開關（與宿主的輪替間隔一致）。
pub const LABEL_AUTO_ROTATE_STACK: &str = "自動輪替（每 15 分鐘）";
/// 自動輪替的間隔（分鐘）；與 [`LABEL_AUTO_ROTATE_STACK`] 的文字一致（有測試守住）。
pub const STACK_AUTO_ROTATE_MINUTES: u64 = 15;
/// Smart Stack：在堆疊中時尺寸選項的前綴。
pub const LABEL_STACK_SIZE: &str = "堆疊大小";
/// Smart Stack：移出堆疊（`{name}` 為小工具名稱）。
pub const LABEL_UNSTACK_NAMED: &str = "將「{name}」移出堆疊";
/// Smart Stack：與鄰近的小工具疊成新堆疊。
pub const LABEL_STACK_WITH: &str = "與「{name}」疊成堆疊";
/// Smart Stack：加入鄰近小工具所在的堆疊。
pub const LABEL_JOIN_STACK_OF: &str = "加入「{name}」所在的堆疊";
/// Smart Stack：整組改尺寸時，有成員不支援這個尺寸。
pub const LABEL_SIZE_UNSUPPORTED_BY: &str = "·「{name}」不支援";
/// Smart Stack：「顯示」子選單中目前無法顯示的成員（安全模式暫停、套件找不到）。
pub const LABEL_MEMBER_UNAVAILABLE: &str = "{name}（目前無法顯示）";
/// Smart Stack：列出堆疊成員、直接選擇要顯示哪一個的子選單。
pub const LABEL_SHOW_IN_STACK: &str = "顯示";
/// Smart Stack：一次把整組堆疊拆開，成員各自回到桌面上。
pub const LABEL_DISSOLVE_STACK: &str = "解散堆疊";
/// Smart Stack：拖移對準另一個小工具時的提示。
pub const HINT_DROP_TO_STACK: &str = "放開以疊成堆疊";
/// Smart Stack：拖移對準一個已在堆疊中的小工具時的提示。
pub const HINT_DROP_TO_JOIN_STACK: &str = "放開以加入堆疊";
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
