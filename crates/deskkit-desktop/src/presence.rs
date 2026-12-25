//! 有沒有人在用這個工作階段（唯讀查詢）：螢幕開啟或重新連線的通知萬一沒有收到，用來確認使用者已經回來。

#![allow(unsafe_code)]

use windows::Win32::System::RemoteDesktop::{
    WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SESSION, WTSActive, WTSConnectState, WTSFreeMemory,
    WTSQuerySessionInformationW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::core::PWSTR;

/// 這個工作階段最後一次輸入的時間（`GetTickCount`，約 49 天繞回一次）；讀不到時為 `None`。
#[must_use]
pub fn last_input_tick() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: u32::try_from(std::mem::size_of::<LASTINPUTINFO>()).unwrap_or(0),
        dwTime: 0,
    };
    // SAFETY: 傳入大小正確的區域結構；唯讀查詢。
    unsafe { GetLastInputInfo(&raw mut info) }
        .as_bool()
        .then_some(info.dwTime)
}

/// 這個工作階段是否已連線且使用中；讀不到時當作使用中。
#[must_use]
pub fn session_is_active() -> bool {
    let mut buffer = PWSTR::null();
    let mut bytes = 0;
    // SAFETY: 兩個輸出參數都有效；成功時讀取前先確認長度，緩衝區只釋放一次。
    unsafe {
        let read = WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSConnectState,
            &raw mut buffer,
            &raw mut bytes,
        );
        if read.is_err() || buffer.is_null() {
            return true;
        }
        let fits = usize::try_from(bytes)
            .is_ok_and(|len| len >= std::mem::size_of::<WTS_CONNECTSTATE_CLASS>());
        let active =
            !fits || buffer.0.cast::<WTS_CONNECTSTATE_CLASS>().read_unaligned() == WTSActive;
        WTSFreeMemory(buffer.0.cast());
        active
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_queries_answer() {
        // 只確認查得到；結果依執行測試的工作階段而定
        let _ = super::session_is_active();
        let _ = super::last_input_tick();
    }
}
