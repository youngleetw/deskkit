//! 允許連線的位址：只有私人 `IPv4` 位址與裝置固定使用的連接埠。

use std::net::{Ipv4Addr, SocketAddrV4};

/// 裝置固定使用的 UDP 連接埠。
pub const PORT: u16 = 54321;

/// 可以連到哪裡。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// 區域網路：RFC 1918 私人位址，連接埠固定為 [`PORT`]
    Lan,
    /// 只限本機（測試用的模擬裝置），連接埠不限
    #[cfg(any(test, feature = "sim"))]
    Loopback,
}

impl Reach {
    /// 這個位址是否可以連線。
    #[must_use]
    pub fn allows(self, addr: SocketAddrV4) -> bool {
        match self {
            Self::Lan => is_lan(*addr.ip()) && addr.port() == PORT,
            #[cfg(any(test, feature = "sim"))]
            Self::Loopback => addr.ip().is_loopback(),
        }
    }
}

/// 可能是家中裝置的位址：RFC 1918，且結尾不是 0 或 255（網路與廣播位址）。
#[must_use]
pub fn is_lan(ip: Ipv4Addr) -> bool {
    ip.is_private() && !matches!(ip.octets()[3], 0 | 255)
}

/// 解析使用者輸入的位址；不是區域網路的位址時回傳給使用者看的原因。
///
/// # Errors
/// 格式不正確，或不是私人位址。
pub fn parse_lan(text: &str) -> Result<SocketAddrV4, &'static str> {
    let ip: Ipv4Addr = text
        .trim()
        .parse()
        .map_err(|_| "請輸入裝置的位址，例如 192.168.1.20")?;
    if is_lan(ip) {
        Ok(SocketAddrV4::new(ip, PORT))
    } else {
        Err("只能加入家裡網路內的裝置（192.168、10 或 172.16–31 開頭）")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_private_addresses_on_the_fixed_port() {
        for ok in ["192.168.1.20", " 10.0.0.7 ", "172.31.255.1"] {
            let addr = parse_lan(ok).unwrap();
            assert!(Reach::Lan.allows(addr), "{ok}");
            assert!(!Reach::Lan.allows(SocketAddrV4::new(*addr.ip(), 80)));
        }
        for bad in [
            "8.8.8.8",
            "127.0.0.1",
            "169.254.1.1",
            "172.32.0.1",
            "224.0.0.1",
            "192.168.1.255",
            "192.168.1.0",
            "0.0.0.0",
            "192.168.1.20:80",
            "lamp.local",
            "::1",
            "",
        ] {
            assert!(parse_lan(bad).is_err(), "{bad}");
        }
        assert!(!Reach::Lan.allows(SocketAddrV4::new(Ipv4Addr::LOCALHOST, PORT)));
    }
}
