//! 這台電腦目前連上的區域網路（只列舉介面設定，不送出任何封包）。

#![allow(unsafe_code)]

use std::net::Ipv4Addr;

use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
    GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
    IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR, SOCKADDR_IN};

/// 一個區域網路：`(這台電腦的位址, 前綴長度)`。
pub type LanNetwork = (Ipv4Addr, u8);

const MAX_BUFFER: u32 = 1024 * 1024;

/// 有線與無線網路介面上、有預設閘道的 `IPv4` 網路；虛擬機與 VPN 的介面通常沒有閘道或不是這兩種類型。
#[must_use]
pub fn lan_networks() -> Vec<LanNetwork> {
    let flags = GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER
        | GAA_FLAG_INCLUDE_GATEWAYS;
    let mut size: u32 = 16 * 1024;
    // 介面清單可能在兩次呼叫之間變大：最多試幾次
    for _ in 0..4 {
        // 以 `u64` 配置，符合結構的對齊
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `first` 指向至少 `size` 位元組、8 位元組對齊的可寫緩衝區，`size` 為它的長度。
        let status = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_INET.0),
                flags,
                None,
                Some(first),
                &raw mut size,
            )
        };
        if status == ERROR_SUCCESS.0 {
            // SAFETY: 呼叫成功，`first` 是系統寫入 `buffer` 的串列開頭；`buffer` 活到讀取結束。
            return unsafe { read_networks(first) };
        }
        if status != ERROR_BUFFER_OVERFLOW.0 || size > MAX_BUFFER {
            break;
        }
    }
    Vec::new()
}

/// 讀取介面串列。
///
/// # Safety
/// `adapter` 必須是 `GetAdaptersAddresses` 成功後的串列開頭，而且緩衝區在呼叫期間有效。
unsafe fn read_networks(mut adapter: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<LanNetwork> {
    let mut out = Vec::new();
    // SAFETY: 串列中的指標由系統寫入，指向同一個緩衝區內的有效結構，最後一項為空指標。
    while let Some(item) = unsafe { adapter.as_ref() } {
        adapter = item.Next;
        let wired_or_wifi =
            item.IfType == IF_TYPE_ETHERNET_CSMACD || item.IfType == IF_TYPE_IEEE80211;
        if !wired_or_wifi || item.OperStatus != IfOperStatusUp || item.FirstGatewayAddress.is_null()
        {
            continue;
        }
        let mut address = item.FirstUnicastAddress.cast_const();
        // SAFETY: 同上；位址串列也在同一個緩衝區。
        while let Some(unicast) = unsafe { address.as_ref() } {
            address = unicast.Next;
            let socket = unicast.Address.lpSockaddr;
            let length = usize::try_from(unicast.Address.iSockaddrLength).unwrap_or(0);
            // SAFETY: 長度確認過才讀取對應的結構。
            if let Some(ip) = unsafe { ipv4_of(socket, length) } {
                out.push((ip, unicast.OnLinkPrefixLength));
            }
        }
    }
    out
}

/// # Safety
/// `socket` 為空或指向至少 `length` 位元組的有效位址。
unsafe fn ipv4_of(socket: *const SOCKADDR, length: usize) -> Option<Ipv4Addr> {
    if socket.is_null() || length < size_of::<SOCKADDR_IN>() {
        return None;
    }
    // SAFETY: 不為空，長度足夠；以不對齊的方式複製出來。
    let addr = unsafe { socket.cast::<SOCKADDR_IN>().read_unaligned() };
    if addr.sin_family != AF_INET {
        return None;
    }
    // SAFETY: `AF_INET` 位址的 4 個位元組，任何值都有效。
    let bytes = unsafe { addr.sin_addr.S_un.S_addr };
    Some(Ipv4Addr::from(bytes.to_ne_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_networks_is_safe_on_any_machine() {
        // 結果取決於這台電腦；只確認讀取完整、前綴合理，而且沒有本機位址
        for (ip, prefix) in lan_networks() {
            assert!(prefix <= 32 && !ip.is_loopback());
        }
    }
}
