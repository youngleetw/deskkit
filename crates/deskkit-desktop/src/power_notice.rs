//! 向 Windows 登記電源設定的通知（`RegisterPowerSettingNotification`），不必輪詢。
//!
//! 登記後 Windows 立即送出目前的值，之後只在改變時再送；訊息為 `WM_POWERBROADCAST` 加
//! `PBT_POWERSETTINGCHANGE`，由系統匣控制視窗接收。

#![allow(unsafe_code)]

use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::Power::{
    GetSystemPowerStatus, HPOWERNOTIFY, POWERBROADCAST_SETTING, RegisterPowerSettingNotification,
    SYSTEM_POWER_STATUS, UnregisterPowerSettingNotification,
};
use windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_WINDOW_HANDLE;
use windows::core::GUID;

use crate::tray::TrayCommand;

/// 省電模式是否開啟（`winnt.h`）。
const GUID_POWER_SAVING_STATUS: GUID = GUID::from_u128(0xe00958c0_c213_4ace_ac77_fecced2eeea5);
/// 這個工作階段的螢幕狀態（`winnt.h`）。
const GUID_SESSION_DISPLAY_STATUS: GUID = GUID::from_u128(0x2b84c20e_ad23_4ddf_93db_05ffbd7efca5);

/// 一項登記；釋放時取消。
struct Notice(HPOWERNOTIFY);

impl Notice {
    fn register(hwnd: HWND, setting: &GUID) -> Option<Self> {
        // SAFETY: `hwnd` 為本執行緒剛建立的有效視窗，`setting` 在呼叫期間有效；代碼由 `Drop` 取消一次。
        unsafe {
            RegisterPowerSettingNotification(HANDLE(hwnd.0), setting, DEVICE_NOTIFY_WINDOW_HANDLE)
        }
        .ok()
        .map(Self)
    }
}

impl Drop for Notice {
    fn drop(&mut self) {
        // SAFETY: 取消本結構登記的通知一次。
        unsafe {
            let _ = UnregisterPowerSettingNotification(self.0);
        }
    }
}

/// 系統匣控制視窗的電源設定登記。
pub(crate) struct PowerNotices {
    saver: Option<Notice>,
    _display: Option<Notice>,
}

impl PowerNotices {
    /// 登記；失敗的項目沒有通知，見 [`Self::reports_saver`]。
    pub(crate) fn register(hwnd: HWND) -> Self {
        let notices = Self {
            saver: Notice::register(hwnd, &GUID_POWER_SAVING_STATUS),
            // 這個設定以工作階段為準：遠端桌面看的是用戶端，不是主機的螢幕
            _display: Notice::register(hwnd, &GUID_SESSION_DISPLAY_STATUS),
        };
        if notices.saver.is_none() {
            tracing::warn!("無法登記省電模式的通知，改在電源狀態改變時讀取");
        }
        notices
    }

    /// 省電模式改變時是否會收到通知。
    pub(crate) const fn reports_saver(&self) -> bool {
        self.saver.is_some()
    }
}

/// 電源設定改變成 `value` 時要做的事；不認得的設定為 `None`。
fn command_for(setting: &GUID, value: u32) -> Option<TrayCommand> {
    match *setting {
        GUID_POWER_SAVING_STATUS => Some(TrayCommand::BatterySaverChanged(value != 0)),
        // 0 = 關閉、1 = 開啟、2 = 變暗；變暗時仍看得到
        GUID_SESSION_DISPLAY_STATUS => Some(TrayCommand::DisplayOn(value != 0)),
        _ => None,
    }
}

/// 讀出 `PBT_POWERSETTINGCHANGE` 的內容。
///
/// # Safety
/// `lparam` 必須是該訊息附帶的指標（Windows 保證指向完整的 `POWERBROADCAST_SETTING`）或 0。
pub(crate) unsafe fn command_from_message(lparam: isize) -> Option<TrayCommand> {
    let setting = lparam as *const POWERBROADCAST_SETTING;
    if setting.is_null() {
        return None;
    }
    // SAFETY: 呼叫端保證指標有效；值依 `DataLength` 確認有 4 個位元組才讀，且不假設對齊。
    unsafe {
        let length = (&raw const (*setting).DataLength).read_unaligned();
        if length < 4 {
            return None;
        }
        let id = (&raw const (*setting).PowerSetting).read_unaligned();
        let value = (&raw const (*setting).Data).cast::<u32>().read_unaligned();
        command_for(&id, value)
    }
}

/// Windows 省電模式現在是否開啟；讀不到時當作沒有開啟。
#[must_use]
pub fn is_battery_saver_on() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: 傳入有效的區域結構；唯讀查詢。
    let read = unsafe { GetSystemPowerStatus(&raw mut status) };
    read.is_ok() && status.SystemStatusFlag & 1 != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_power_saving_notice_carries_the_new_state() {
        let on = |value| command_for(&GUID_POWER_SAVING_STATUS, value);
        assert_eq!(on(1), Some(TrayCommand::BatterySaverChanged(true)));
        assert_eq!(on(0), Some(TrayCommand::BatterySaverChanged(false)));
        assert_eq!(command_for(&GUID::zeroed(), 1), None);
    }

    #[test]
    fn only_a_display_that_is_off_counts_as_off() {
        let display = |value| command_for(&GUID_SESSION_DISPLAY_STATUS, value);
        assert_eq!(display(0), Some(TrayCommand::DisplayOn(false)));
        assert_eq!(display(1), Some(TrayCommand::DisplayOn(true)));
        assert_eq!(display(2), Some(TrayCommand::DisplayOn(true)), "變暗");
    }

    #[test]
    fn the_message_is_read_only_when_it_is_complete() {
        let mut message = [0u32; 6];
        // SAFETY: 緩衝區 24 個位元組，足以容納 GUID、長度與 4 個位元組的值。
        unsafe {
            message
                .as_mut_ptr()
                .cast::<GUID>()
                .write_unaligned(GUID_POWER_SAVING_STATUS);
        }
        message[4] = 4;
        message[5] = 1;
        let read = |message: &[u32; 6]| {
            // SAFETY: 指向測試建立的完整內容。
            unsafe { command_from_message(message.as_ptr() as isize) }
        };
        assert_eq!(read(&message), Some(TrayCommand::BatterySaverChanged(true)));
        message[4] = 1;
        assert_eq!(read(&message), None);
        // SAFETY: 空指標是允許的輸入。
        assert_eq!(unsafe { command_from_message(0) }, None);
    }
}
