//! USB 虛擬序列埠的傳輸參數。埠由 `hid.rs` 獨占開啟，只開啟對照表列出的耳機。

#![allow(unsafe_code)]

use windows::Win32::Devices::Communication::{
    COMMTIMEOUTS, DCB, NOPARITY, ONESTOPBIT, PURGE_RXCLEAR, PURGE_TXCLEAR, PurgeComm, SetCommState,
    SetCommTimeouts,
};
use windows::Win32::Foundation::HANDLE;
use windows::core::GUID;

/// 序列埠的裝置介面類別（`GUID_DEVINTERFACE_COMPORT`）。
pub(super) const PORT_CLASS: GUID = GUID::from_u128(0x86E0_D1E0_8089_11D0_9CE4_0800_3E30_1F73);

/// 9600、8N1、開啟 DTR 與 RTS，沒有流量控制。
fn settings() -> DCB {
    const BINARY: u32 = 1;
    const DTR_ON: u32 = 1 << 4;
    const RTS_ON: u32 = 1 << 12;
    DCB {
        DCBlength: u32::try_from(size_of::<DCB>()).unwrap_or(0),
        BaudRate: 9_600,
        _bitfield: BINARY | DTR_ON | RTS_ON,
        ByteSize: 8,
        Parity: NOPARITY,
        StopBits: ONESTOPBIT,
        ..Default::default()
    }
}

/// 套用傳輸參數並清掉舊資料。讀取要等到整個封包收完才算完成，時限由呼叫端控制。
pub(super) fn configure(port: HANDLE) -> Option<()> {
    let state = settings();
    let timeouts = COMMTIMEOUTS::default();
    // SAFETY: 控制代碼由呼叫端持有且有效，兩個結構在呼叫期間有效。
    unsafe {
        SetCommState(port, &raw const state).ok()?;
        SetCommTimeouts(port, &raw const timeouts).ok()?;
        PurgeComm(port, PURGE_RXCLEAR | PURGE_TXCLEAR).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_settings_match_the_specification() {
        let state = settings();
        assert_eq!((state.BaudRate, state.ByteSize), (9_600, 8));
        assert_eq!(state._bitfield, 0x1011);
        assert_eq!((state.Parity, state.StopBits), (NOPARITY, ONESTOPBIT));
    }
}
