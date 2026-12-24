//! 對一部已連接的藍牙裝置開啟一個 RFCOMM 服務。
//!
//! 只有 [`super::radio`] 在確認裝置已配對、已連接，而且使用者開啟了開關之後才會用到。
//! 不要求配對或驗證，通道號碼交給 Windows 由服務識別碼查出。

#![allow(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_battery::buds::{Frame, OpenError, Stream, StreamError};
use windows::Win32::Devices::Bluetooth::{AF_BTH, BTHPROTO_RFCOMM, SOCKADDR_BTH};
use windows::Win32::Networking::WinSock::{
    FD_CLOSE, FD_CONNECT, FD_CONNECT_BIT, FD_READ, SEND_RECV_FLAGS, SOCK_STREAM, SOCKADDR, SOCKET,
    WSA_ERROR, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED, WSACleanup, WSADATA, WSAEADDRINUSE,
    WSAEVENT, WSAEWOULDBLOCK, WSAEnumNetworkEvents, WSAEventSelect, WSAGetLastError,
    WSANETWORKEVENTS, WSASocketW, WSAStartup, closesocket, connect, recv, send,
};
use windows::core::GUID;

use super::Cancel;
use super::hid::{Waited, wait_any};
use crate::worker::SharedEventGuard;

/// Winsock 的使用權，離開時歸還。
struct Winsock;

impl Winsock {
    fn start() -> Option<Self> {
        let mut data = WSADATA::default();
        // SAFETY: `data` 為有效輸出位置；成功時由 `Drop` 對應歸還。
        (unsafe { WSAStartup(0x0202, &raw mut data) } == 0).then_some(Self)
    }
}

impl Drop for Winsock {
    fn drop(&mut self) {
        // SAFETY: 與 `start` 中成功的呼叫成對。
        unsafe {
            WSACleanup();
        }
    }
}

struct Socket(SOCKET);

impl Drop for Socket {
    fn drop(&mut self) {
        // SAFETY: 通訊端由這個物件獨自持有，只關閉一次。
        unsafe {
            closesocket(self.0);
        }
    }
}

/// 一條開著的連線；釋放時立即關閉。欄位依序釋放：通訊端、事件、Winsock。
pub(super) struct Channel<'a> {
    socket: Socket,
    event: SharedEventGuard,
    _winsock: Winsock,
    cancel: &'a Cancel,
    clock: Instant,
}

/// 對齊到通用位址結構所需的邊界。
#[repr(C, align(8))]
struct Target(SOCKADDR_BTH);

/// 小的旗標與編號，不會超出範圍。
fn signed(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(0)
}

/// 連接失敗的原因。只有「通道已被使用」表示這台電腦上的其他程式正在使用。
fn refusal(error: WSA_ERROR) -> OpenError {
    if error == WSAEADDRINUSE {
        OpenError::InUse
    } else {
        OpenError::Refused
    }
}

impl<'a> Channel<'a> {
    pub(super) fn open(
        address: u64,
        service: u128,
        wait_ms: u64,
        cancel: &'a Cancel,
        clock: Instant,
    ) -> Result<Self, OpenError> {
        let winsock = Winsock::start().ok_or(OpenError::Refused)?;
        let event = SharedEventGuard::create(true).ok_or(OpenError::Refused)?;
        // SAFETY: 參數為固定的藍牙通訊端種類；取得的通訊端交由 RAII 關閉。
        let socket = unsafe {
            WSASocketW(
                i32::from(AF_BTH),
                SOCK_STREAM.0,
                signed(BTHPROTO_RFCOMM),
                None,
                0,
                WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT,
            )
        }
        .map(Socket)
        .map_err(|_| OpenError::Refused)?;
        let channel = Self {
            socket,
            event,
            _winsock: winsock,
            cancel,
            clock,
        };
        channel.connect(address, service, wait_ms)?;
        Ok(channel)
    }

    fn wsa_event(&self) -> WSAEVENT {
        WSAEVENT(self.event.raw().0 as isize)
    }

    fn connect(&self, address: u64, service: u128, wait_ms: u64) -> Result<(), OpenError> {
        let target = Target(SOCKADDR_BTH {
            addressFamily: AF_BTH,
            btAddr: address,
            serviceClassId: GUID::from_u128(service),
            port: 0,
        });
        let interest = signed(FD_CONNECT | FD_READ | FD_CLOSE);
        // SAFETY: 通訊端與事件有效；此後通訊端為非阻塞模式。
        if unsafe { WSAEventSelect(self.socket.0, Some(self.wsa_event()), interest) } != 0 {
            return Err(OpenError::Refused);
        }
        // SAFETY: `target` 在呼叫期間有效，長度與結構一致。
        let started = unsafe {
            connect(
                self.socket.0,
                (&raw const target).cast::<SOCKADDR>(),
                i32::try_from(size_of::<SOCKADDR_BTH>()).unwrap_or(0),
            )
        };
        if started == 0 {
            return Ok(());
        }
        // SAFETY: 讀取這個執行緒剛才的錯誤碼。
        let error = unsafe { WSAGetLastError() };
        if error != WSAEWOULDBLOCK {
            return Err(refusal(error));
        }
        match wait_any(Some(self.cancel), &[self.event.raw()], wait_ms) {
            Waited::Cancelled => Err(OpenError::Cancelled),
            // 逾時：關閉通訊端即放棄這次連接
            Waited::TimedOut => Err(OpenError::Refused),
            Waited::Ready(_) => match self.events() {
                Some(events) if events.lNetworkEvents & signed(FD_CONNECT) != 0 => {
                    let at = usize::try_from(FD_CONNECT_BIT).unwrap_or(0);
                    match events.iErrorCode.get(at) {
                        Some(0) => Ok(()),
                        Some(code) => Err(refusal(WSA_ERROR(*code))),
                        None => Err(OpenError::Refused),
                    }
                }
                _ => Err(OpenError::Refused),
            },
        }
    }

    /// 取出發生的事件，並把事件物件還原為未觸發。
    fn events(&self) -> Option<WSANETWORKEVENTS> {
        let mut events = WSANETWORKEVENTS::default();
        // SAFETY: 通訊端與事件有效，`events` 為有效輸出位置。
        let status =
            unsafe { WSAEnumNetworkEvents(self.socket.0, self.wsa_event(), &raw mut events) };
        (status == 0).then_some(events)
    }
}

impl Stream for Channel<'_> {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn send(&mut self, frame: &Frame) -> Result<(), StreamError> {
        if self.cancel.is_set() {
            return Err(StreamError::Cancelled);
        }
        let bytes = frame.bytes();
        // SAFETY: 通訊端有效，長度由切片提供。
        let sent = unsafe { send(self.socket.0, bytes, SEND_RECV_FLAGS(0)) };
        // 訊框都很短；放不進空的傳送緩衝區就表示連線有問題
        if usize::try_from(sent) == Ok(bytes.len()) {
            Ok(())
        } else {
            Err(StreamError::Closed)
        }
    }

    fn receive(&mut self, wait_ms: u64) -> Result<Option<Vec<u8>>, StreamError> {
        let end = Instant::now() + Duration::from_millis(wait_ms.min(60_000));
        let mut buffer = vec![0; 1_024];
        loop {
            // SAFETY: 通訊端有效，長度由切片提供。
            let count = unsafe { recv(self.socket.0, &mut buffer, SEND_RECV_FLAGS(0)) };
            if let Ok(count) = usize::try_from(count) {
                if count == 0 {
                    return Err(StreamError::Closed);
                }
                buffer.truncate(count);
                return Ok(Some(buffer));
            }
            // SAFETY: 讀取這個執行緒剛才的錯誤碼。
            if unsafe { WSAGetLastError() } != WSAEWOULDBLOCK {
                return Err(StreamError::Closed);
            }
            let left = end.saturating_duration_since(Instant::now()).as_millis();
            let left = u64::try_from(left).unwrap_or(0);
            match wait_any(Some(self.cancel), &[self.event.raw()], left) {
                Waited::Cancelled => return Err(StreamError::Cancelled),
                Waited::TimedOut => return Ok(None),
                Waited::Ready(_) => {
                    self.events().ok_or(StreamError::Closed)?;
                }
            }
        }
    }

    fn pause(&mut self, ms: u64) -> Result<(), StreamError> {
        if self.cancel.wait(u32::try_from(ms).unwrap_or(0)) {
            Err(StreamError::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_busy_channel_counts_as_in_use() {
        assert_eq!(refusal(WSAEADDRINUSE), OpenError::InUse);
        for code in [10_013, 10_051, 10_060, 10_064, 10_101] {
            assert_eq!(refusal(WSA_ERROR(code)), OpenError::Refused);
        }
        assert_eq!(size_of::<SOCKADDR_BTH>(), 30);
    }
}
