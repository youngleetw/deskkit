//! 卡片或桌面提示取得鍵盤焦點時的 Ctrl+Z（`FP-91`）：只在 DeskKit 自己的視窗收到按鍵時判斷，
//! **不註冊全域快速鍵**、不攔截桌面（檔案總管）的 Ctrl+Z。
//!
//! 小工具卡片與提示都是 `WS_EX_NOACTIVATE`，點擊不會取得焦點；右鍵選單關閉後卡片是前景視窗
//! （`TrackPopupMenu` 文件要求先 `SetForegroundWindow`），這時按 Ctrl+Z 就會送到卡片。

#![allow(unsafe_code)]

use windows::Win32::Foundation::WPARAM;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};

/// 虛擬鍵碼 `Z`。
const VK_Z: usize = 0x5A;

/// 是否為「復原」組合鍵（純函式）：只有 Ctrl+Z（不含 Shift、Alt：Ctrl+Shift+Z 慣例為重做，
/// Ctrl+Alt 在部分鍵盤配置是 `AltGr`）。
#[must_use]
pub const fn is_undo_chord(vk: usize, ctrl: bool, shift: bool, alt: bool) -> bool {
    vk == VK_Z && ctrl && !shift && !alt
}

/// `WM_KEYDOWN` 的 `wParam` 加上目前的修飾鍵是否為 Ctrl+Z。
#[must_use]
pub fn undo_chord_pressed(wparam: WPARAM) -> bool {
    // SAFETY: `GetKeyState` 只讀取呼叫執行緒的鍵盤狀態（最高位元 = 按住）。
    let down = |vk: u16| unsafe { GetKeyState(i32::from(vk)) } < 0;
    is_undo_chord(
        wparam.0,
        down(VK_CONTROL.0),
        down(VK_SHIFT.0),
        down(VK_MENU.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_ctrl_z_is_undo() {
        assert!(is_undo_chord(0x5A, true, false, false));
        assert!(!is_undo_chord(0x5A, false, false, false), "只有 Z");
        assert!(
            !is_undo_chord(0x5A, true, true, false),
            "Ctrl+Shift+Z 是重做"
        );
        assert!(!is_undo_chord(0x5A, true, false, true), "AltGr／Ctrl+Alt");
        assert!(!is_undo_chord(0x59, true, false, false), "Ctrl+Y");
    }
}
