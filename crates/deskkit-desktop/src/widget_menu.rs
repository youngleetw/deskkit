//! 桌面小工具的右鍵選單（調整大小、設定此小工具、從桌面移除、開啟管理中心）。
//!
//! 選單項目由純函式 [`build_widget_menu_entries`] 產生（可單元測試）；[`show_widget_context_menu`]
//! 只負責以 `TrackPopupMenuEx` 顯示並回傳使用者的選擇。右鍵訊息只會在卡片本體上收到
//! （圓角外與投影外擴邊在 `WM_NCHITTEST` 已回傳 `HTTRANSPARENT`），桌面圖示的右鍵選單不受影響。

#![allow(unsafe_code)]

use deskkit_common::WidgetSize;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, MENU_ITEM_FLAGS, MF_CHECKED, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, SetForegroundWindow, TPM_LEFTALIGN, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TPM_TOPALIGN, TrackPopupMenuEx,
};
use windows::core::{HSTRING, PCWSTR};

/// 右鍵選單的指令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetMenuCommand {
    /// 改為指定尺寸
    Resize(WidgetSize),
    /// 開啟管理中心並切到此小工具的設定頁
    Configure,
    /// 在桌面上再放一個同樣的小工具（沿用這一個的設定；`FP-30`）
    Duplicate,
    /// 從桌面移除（停用；不刪除套件）
    RemoveFromDesktop,
    /// 開啟管理中心
    OpenManager,
}

/// 一個選單項目；`command` 為 `None` 表示分隔線。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetMenuEntry {
    /// 顯示文字
    pub label: String,
    /// 指令（分隔線為 `None`）
    pub command: Option<WidgetMenuCommand>,
    /// 是否打勾（目前尺寸）
    pub checked: bool,
    /// 是否可點選
    pub enabled: bool,
}

impl WidgetMenuEntry {
    fn item(label: impl Into<String>, command: WidgetMenuCommand) -> Self {
        Self {
            label: label.into(),
            command: Some(command),
            checked: false,
            enabled: true,
        }
    }

    fn separator() -> Self {
        Self {
            label: String::new(),
            command: None,
            checked: false,
            enabled: false,
        }
    }
}

/// 尺寸在選單中的名稱（與管理中心一致）。
#[must_use]
pub const fn size_menu_label(size: WidgetSize) -> &'static str {
    match size {
        WidgetSize::Small2x2 => "小（2×2）",
        WidgetSize::Medium4x2 => "中（4×2）",
        WidgetSize::Large4x4 => "大（4×4）",
        WidgetSize::XLarge6x4 => "寬（6×4）",
    }
}

/// 產生右鍵選單項目：小工具支援多種尺寸時先列出尺寸（目前尺寸打勾），接著是設定、移除與管理中心。
///
/// `can_resize` 為 `false`（例如位置已鎖定）時尺寸項目變成灰色；`can_duplicate` 為 `false`
/// （同一小工具已達數量上限）時「再放一個」變成灰色。
#[must_use]
pub fn build_widget_menu_entries(
    widget_name: &str,
    sizes: &[WidgetSize],
    current: WidgetSize,
    can_resize: bool,
    can_duplicate: bool,
) -> Vec<WidgetMenuEntry> {
    let mut entries = Vec::with_capacity(sizes.len() + 7);
    if sizes.len() > 1 {
        for &size in sizes {
            entries.push(WidgetMenuEntry {
                label: format!("大小：{}", size_menu_label(size)),
                command: Some(WidgetMenuCommand::Resize(size)),
                checked: size == current,
                enabled: can_resize && size != current,
            });
        }
        entries.push(WidgetMenuEntry::separator());
    }
    let name = widget_name.trim();
    let configure = if name.is_empty() {
        "設定此小工具…".to_string()
    } else {
        format!("設定「{name}」…")
    };
    entries.push(WidgetMenuEntry::item(
        configure,
        WidgetMenuCommand::Configure,
    ));
    entries.push(WidgetMenuEntry {
        enabled: can_duplicate,
        ..WidgetMenuEntry::item("再放一個到桌面", WidgetMenuCommand::Duplicate)
    });
    entries.push(WidgetMenuEntry::item(
        deskkit_common::ui_copy::LABEL_REMOVE_FROM_DESKTOP,
        WidgetMenuCommand::RemoveFromDesktop,
    ));
    entries.push(WidgetMenuEntry::separator());
    entries.push(WidgetMenuEntry::item(
        "開啟管理中心…",
        WidgetMenuCommand::OpenManager,
    ));
    entries
}

/// 在螢幕座標 `(x, y)`（實體像素）顯示右鍵選單，回傳使用者選的指令（按 Esc 或點選單外為 `None`）。
///
/// `owner` 為收到右鍵的小工具視窗；選單關閉後立即銷毀，不殘留任何 USER 物件。
#[must_use]
pub fn show_widget_context_menu(
    owner: HWND,
    entries: &[WidgetMenuEntry],
    x: i32,
    y: i32,
) -> Option<WidgetMenuCommand> {
    // SAFETY: 建立暫時性彈出選單，所有字串以 `HSTRING` 保存並存活到 `AppendMenuW` 返回；
    // `TrackPopupMenuEx` 以 `TPM_RETURNCMD` 同步回傳選擇，之後立即 `DestroyMenu`。
    // `SetForegroundWindow` 是 `TrackPopupMenu` 文件要求的步驟（否則點選單外不會關閉選單）。
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for (idx, entry) in entries.iter().enumerate() {
            if entry.command.is_none() {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                continue;
            }
            let mut flags: MENU_ITEM_FLAGS = MF_STRING;
            flags |= if entry.checked {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            if !entry.enabled {
                flags |= MF_GRAYED;
            }
            let label = HSTRING::from(entry.label.as_str());
            // 指令 ID 從 1 開始（0 代表沒有選擇）
            let _ = AppendMenuW(menu, flags, idx + 1, PCWSTR(label.as_ptr()));
        }
        let _ = SetForegroundWindow(owner);
        let chosen = TrackPopupMenuEx(
            menu,
            (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
            x,
            y,
            owner,
            None,
        );
        let _ = DestroyMenu(menu);
        let idx = usize::try_from(chosen.0).ok()?.checked_sub(1)?;
        entries
            .get(idx)
            .filter(|e| e.enabled)
            .and_then(|e| e.command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(entries: &[WidgetMenuEntry]) -> Vec<Option<WidgetMenuCommand>> {
        entries.iter().map(|e| e.command).collect()
    }

    #[test]
    fn lists_supported_sizes_with_current_checked() {
        let entries = build_widget_menu_entries(
            "時鐘",
            &[WidgetSize::Small2x2, WidgetSize::Medium4x2],
            WidgetSize::Medium4x2,
            true,
            true,
        );
        assert_eq!(
            commands(&entries),
            [
                Some(WidgetMenuCommand::Resize(WidgetSize::Small2x2)),
                Some(WidgetMenuCommand::Resize(WidgetSize::Medium4x2)),
                None,
                Some(WidgetMenuCommand::Configure),
                Some(WidgetMenuCommand::Duplicate),
                Some(WidgetMenuCommand::RemoveFromDesktop),
                None,
                Some(WidgetMenuCommand::OpenManager),
            ]
        );
        assert!(!entries[0].checked && entries[0].enabled);
        // 目前尺寸打勾且不可再選
        assert!(entries[1].checked && !entries[1].enabled);
        assert_eq!(entries[0].label, "大小：小（2×2）");
        assert_eq!(entries[3].label, "設定「時鐘」…");
    }

    #[test]
    fn single_size_widget_has_no_size_items_and_locked_greys_sizes() {
        let single = build_widget_menu_entries(
            "  ",
            &[WidgetSize::Small2x2],
            WidgetSize::Small2x2,
            true,
            false,
        );
        // 已達數量上限：「再放一個」變灰色
        assert!(
            single
                .iter()
                .filter(|e| e.command == Some(WidgetMenuCommand::Duplicate))
                .all(|e| !e.enabled)
        );
        assert_eq!(single[0].command, Some(WidgetMenuCommand::Configure));
        assert_eq!(single[0].label, "設定此小工具…");
        assert!(
            single
                .iter()
                .all(|e| !matches!(e.command, Some(WidgetMenuCommand::Resize(_))))
        );

        let locked = build_widget_menu_entries(
            "X",
            &[WidgetSize::Small2x2, WidgetSize::Large4x4],
            WidgetSize::Small2x2,
            false,
            true,
        );
        assert!(
            locked
                .iter()
                .filter(|e| matches!(e.command, Some(WidgetMenuCommand::Resize(_))))
                .all(|e| !e.enabled)
        );
        // 移除與管理中心不受鎖定影響
        assert!(
            locked
                .iter()
                .filter(|e| e.command == Some(WidgetMenuCommand::RemoveFromDesktop))
                .all(|e| e.enabled)
        );
    }
}
