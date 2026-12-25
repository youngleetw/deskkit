//! 掃描區域網路：在指定的網路上廣播握手。只在使用者按下「掃描」時由宿主呼叫。

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use crate::addr::{PORT, Reach};
use crate::client::{self, Error};
use crate::packet;

/// 一次掃描的時間。
pub const SCAN_TIME: Duration = Duration::from_millis(3000);
/// 最多列出幾台。
pub const MAX_FOUND: usize = 64;
/// 一張網卡一次最多看幾個封包。
const MAX_DATAGRAMS: usize = 512;

/// 掃描到的裝置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// 裝置編號（只在宿主內部比對用，不顯示）
    pub did: u64,
    /// 位址
    pub addr: SocketAddrV4,
}

/// 這台電腦的一個區域網路。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lan {
    /// 這台電腦在這個網路的位址
    pub local: Ipv4Addr,
    /// 網路前綴長度
    pub prefix: u8,
}

impl Lan {
    /// 可以掃描時的廣播位址：私人位址，而且不大於 /16、不是點對點。
    #[must_use]
    pub fn broadcast(self) -> Option<Ipv4Addr> {
        if !self.local.is_private() || !(16..=30).contains(&self.prefix) {
            return None;
        }
        let host = u32::MAX.checked_shr(u32::from(self.prefix)).unwrap_or(0);
        Some(Ipv4Addr::from(u32::from(self.local) | host))
    }
}

/// 在每個區域網路上掃描；回傳依位址排序的裝置。
///
/// # Errors
/// 沒有找到裝置而且有網路失敗時，回傳最後一個錯誤。
pub fn scan(lans: &[Lan]) -> Result<Vec<Found>, Error> {
    let targets: Vec<(Ipv4Addr, SocketAddrV4)> = lans
        .iter()
        .filter_map(|lan| Some((lan.local, SocketAddrV4::new(lan.broadcast()?, PORT))))
        .take(8)
        .collect();
    let results: Vec<Result<Vec<Found>, Error>> = std::thread::scope(|scope| {
        let handles: Vec<_> = targets
            .iter()
            .map(|(local, target)| scope.spawn(|| scan_one(Reach::Lan, *local, *target, SCAN_TIME)))
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let mut all = BTreeMap::new();
    let mut failed = None;
    for result in results {
        match result {
            Ok(found) => all.extend(found.into_iter().map(|f| (f.addr, f))),
            Err(e) => failed = Some(e),
        }
    }
    match failed {
        // 個別虛擬網卡失敗很常見，全部沒有結果時才回報
        Some(e) if all.is_empty() => Err(e),
        _ => Ok(all.into_values().take(MAX_FOUND).collect()),
    }
}

/// 從 `local` 對 `target` 掃描。回覆的位址仍須符合 `reach`；同一個裝置編號只收第一個。
///
/// # Errors
/// 通訊端無法建立或傳送。
pub fn scan_one(
    reach: Reach,
    local: Ipv4Addr,
    target: SocketAddrV4,
    timeout: Duration,
) -> Result<Vec<Found>, Error> {
    let socket = UdpSocket::bind((IpAddr::V4(local), 0)).map_err(|e| client::io(&e))?;
    socket.set_broadcast(true).map_err(|e| client::io(&e))?;
    let mut found: BTreeMap<u64, Found> = BTreeMap::new();
    let mut buf = [0u8; 256];
    let start = Instant::now();
    let mut left = MAX_DATAGRAMS;
    for i in 1..=3u32 {
        socket
            .send_to(&packet::hello(), target)
            .map_err(|e| client::io(&e))?;
        while let Some((n, from)) =
            client::receive_from(&socket, &mut buf, start + timeout * i / 3)?
        {
            left = left.saturating_sub(1);
            if left == 0 || found.len() >= MAX_FOUND {
                return Ok(found.into_values().collect());
            }
            let SocketAddr::V4(addr) = from else { continue };
            let reply = packet::parse_hello_reply(buf.get(..n).unwrap_or_default());
            if let Ok(reply) = reply {
                if reach.allows(addr) {
                    let did = reply.did;
                    found.entry(did).or_insert(Found { did, addr });
                }
            }
        }
    }
    Ok(found.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_private_networks_are_scanned() {
        let lan = |ip: &str, prefix| Lan {
            local: ip.parse().unwrap(),
            prefix,
        };
        assert_eq!(
            lan("192.168.1.9", 24).broadcast(),
            Some(Ipv4Addr::new(192, 168, 1, 255))
        );
        assert_eq!(
            lan("172.16.5.9", 20).broadcast(),
            Some(Ipv4Addr::new(172, 16, 15, 255))
        );
        for bad in [
            lan("203.0.113.5", 24),
            lan("127.0.0.1", 8),
            lan("169.254.3.4", 16),
            lan("10.0.0.2", 32),
            lan("10.0.0.2", 8),
        ] {
            assert_eq!(bad.broadcast(), None, "{bad:?}");
        }
    }
}
