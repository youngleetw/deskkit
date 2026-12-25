//! 家用網路的連線品質：向預設閘道（路由器）送一次回應要求，量來回時間。
//!
//! 只到區域網路的下一站，不送到網際網路；多久測一次由呼叫端決定（見 `deskkit-app` 的 `net_quality`）。

#![allow(unsafe_code)]

use std::net::Ipv4Addr;
use std::time::Duration;

use windows::Win32::NetworkManagement::IpHelper::{
    GetBestRoute2, ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
    MIB_IPFORWARD_ROW2,
};
use windows::Win32::Networking::WinSock::{
    AF_INET, IN_ADDR, IN_ADDR_0, SOCKADDR_IN, SOCKADDR_INET,
};

/// 超過這麼久沒有回應就算遺失。
const TIMEOUT: Duration = Duration::from_millis(1_000);

/// 一次測試的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PingResult {
    /// 沒有連上網路（沒有預設閘道）
    NoRoute,
    /// 沒有回應
    Lost,
    /// 來回時間（毫秒；不到 1 毫秒為 0）
    Delay(u16),
}

/// 目前的預設閘道；只查路由表，不送出任何封包。
#[must_use]
pub fn default_gateway() -> Option<Ipv4Addr> {
    let mut target = SOCKADDR_INET::default();
    target.Ipv4 = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: 0,
        sin_addr: IN_ADDR {
            S_un: IN_ADDR_0 {
                S_addr: u32::from_ne_bytes([1, 1, 1, 1]),
            },
        },
        sin_zero: [0; 8],
    };
    let mut route = MIB_IPFORWARD_ROW2::default();
    let mut source = SOCKADDR_INET::default();
    // SAFETY: 所有輸入與輸出都是有效的區域變數；這是唯讀的路由查詢。聯集依 `si_family` 判斷後才讀取。
    unsafe {
        GetBestRoute2(
            None,
            0,
            None,
            &raw const target,
            0,
            &raw mut route,
            &raw mut source,
        )
        .ok()
        .ok()?;
        if route.NextHop.si_family != AF_INET {
            return None;
        }
        let addr = Ipv4Addr::from(route.NextHop.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes());
        (!addr.is_unspecified()).then_some(addr)
    }
}

/// 向預設閘道送一次回應要求（最多等 1 秒；只能在背景執行緒呼叫）。
#[must_use]
pub fn ping_gateway() -> PingResult {
    default_gateway().map_or(PingResult::NoRoute, ping)
}

fn ping(addr: Ipv4Addr) -> PingResult {
    /// 回覆緩衝：一筆回覆、8 位元組的資料與系統要求的餘裕；以 `u64` 配置確保對齊
    const WORDS: usize = (size_of::<ICMP_ECHO_REPLY>() + 8 + 64) / 8;
    let mut reply = [0_u64; WORDS];
    let data = [0_u8; 8];
    // SAFETY: 代碼用完即關閉；資料與回覆緩衝在呼叫期間有效，長度如實傳入。回覆數大於 0 時緩衝開頭
    // 是完整的 `ICMP_ECHO_REPLY`，`u64` 陣列的對齊足夠。
    unsafe {
        let Ok(handle) = IcmpCreateFile() else {
            return PingResult::Lost;
        };
        let count = IcmpSendEcho(
            handle,
            u32::from_ne_bytes(addr.octets()),
            data.as_ptr().cast(),
            8,
            None,
            reply.as_mut_ptr().cast(),
            u32::try_from(size_of_val(&reply)).unwrap_or(0),
            u32::try_from(TIMEOUT.as_millis()).unwrap_or(1_000),
        );
        let _ = IcmpCloseHandle(handle);
        if count == 0 {
            return PingResult::Lost;
        }
        let first = std::ptr::read(reply.as_ptr().cast::<ICMP_ECHO_REPLY>());
        if first.Status == 0 {
            PingResult::Delay(u16::try_from(first.RoundTripTime).unwrap_or(u16::MAX))
        } else {
            PingResult::Lost
        }
    }
}
