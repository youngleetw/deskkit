//! 把藍牙耳機的排程接到 Windows：開啟連線之前的最後確認都在這裡。

#![allow(unsafe_code)]

use std::time::Instant;

use deskkit_battery::buds::{OpenError, Radio, Service, Stream};
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionManager2, IMMDeviceEnumerator,
    MMDeviceEnumerator, eCapture,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

use super::{Cancel, bluetooth, gatt, rfcomm};

pub(super) struct WindowsRadio<'a> {
    pub(super) cancel: &'a Cancel,
    pub(super) clock: Instant,
}

impl Radio for WindowsRadio<'_> {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn is_calm(&mut self) -> bool {
        // 查不出來時當作正在使用
        !self.cancel.is_set() && microphone_in_use() == Ok(false)
    }

    fn is_connected(&mut self, address: u64) -> bool {
        bluetooth::is_connected(address)
    }

    fn open(
        &mut self,
        address: u64,
        service: u128,
        wait_ms: u64,
    ) -> Result<Box<dyn Stream + '_>, OpenError> {
        let channel = rfcomm::Channel::open(address, service, wait_ms, self.cancel, self.clock)?;
        Ok(Box::new(channel))
    }

    fn open_le(
        &mut self,
        address: u64,
        service: Service,
        wait_ms: u64,
    ) -> Result<Box<dyn Stream + '_>, OpenError> {
        let channel = gatt::Channel::open(address, service, wait_ms, self.cancel, self.clock)?;
        Ok(Box::new(channel))
    }
}

/// 是否有程式正在使用任何一個麥克風（通話、會議、錄音）。只查詢狀態，不開啟麥克風。
fn microphone_in_use() -> windows::core::Result<bool> {
    // SAFETY: 目前執行緒已初始化 COM；所有介面由 windows crate 管理參考計數。
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let microphones = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        for index in 0..microphones.GetCount()? {
            let manager: IAudioSessionManager2 =
                microphones.Item(index)?.Activate(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            for session in 0..sessions.GetCount()? {
                if sessions.GetSession(session)?.GetState()? == AudioSessionStateActive {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wireless::system::Apartment;

    /// 只查詢這台電腦的麥克風狀態；結束中的程式不開啟任何連線。
    #[test]
    fn a_closing_program_opens_nothing() {
        let _apartment = Apartment::enter();
        println!("麥克風使用中：{:?}", microphone_in_use());
        let cancel = Cancel::new().expect("事件");
        cancel.0.signal();
        let mut radio = WindowsRadio {
            cancel: &cancel,
            clock: Instant::now(),
        };
        assert!(!radio.is_calm());
        assert!(!radio.is_connected(0), "沒有這個位址");
    }
}
