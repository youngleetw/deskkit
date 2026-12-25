//! 與單一裝置的請求與回應。
//!
//! 收到的每個封包都不可信：通訊端只收目標位址的封包；長度、校驗碼、裝置編號、請求編號與巢狀深度
//! 有一項不符就丟掉、繼續等，直到逾時。

use std::fmt;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::addr::Reach;
use crate::packet::{self, HelloReply, MAX_PACKET, PacketError, Token};

/// 一次請求等待回覆的時間。
pub const TIMEOUT: Duration = Duration::from_millis(1500);
/// 回覆的巢狀深度上限（正常回覆是三層）。
const MAX_DEPTH: usize = 12;
/// 一次等待最多看幾個封包：有人一直送垃圾時不會佔住執行緒。
const MAX_DATAGRAMS: usize = 64;
/// 裝置錯誤說明保留的長度。
const MAX_MESSAGE_CHARS: usize = 60;
/// 請求編號的範圍（成熟實作使用的範圍）。
const MAX_ID: u32 = 9998;
/// 裝置暫時性的錯誤碼，重試通常會成功。
const TRANSIENT: [i64; 2] = [-30001, -9999];

/// 與裝置通訊失敗的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// 位址不是區域網路
    NotAllowed,
    /// 沒有回應握手：離線、位址改變或被防火牆擋下
    Offline,
    /// 指令已送出但沒有回覆，裝置可能執行了也可能沒有
    NoReply,
    /// 裝置有回應，但金鑰不正確
    BadToken,
    /// 這個位址上是另一台裝置
    WrongDevice,
    /// 裝置拒絕
    Rpc {
        /// 錯誤碼
        code: i64,
        /// 說明（已截短）
        message: String,
    },
    /// 回覆不合格式，或這個功能不支援
    Protocol(&'static str),
    /// 這台電腦的網路錯誤
    Io(ErrorKind),
}

impl fmt::Display for Error {
    /// 給使用者看的一句話；不含位址與編號。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotAllowed => "只能連線到家裡網路內的裝置",
            Self::Offline => "裝置沒有回應",
            Self::NoReply => "沒有收到裝置的確認",
            Self::BadToken => "Token 不正確或已變更",
            Self::WrongDevice => "這個位址現在是另一台裝置",
            Self::Rpc { code, message } => match crate::miot::explain(*code) {
                "" if message.is_empty() => "裝置拒絕了這個操作",
                "" => message,
                known => known,
            },
            Self::Protocol(text) => text,
            Self::Io(_) => "網路無法使用",
        })
    }
}

impl std::error::Error for Error {}

impl From<PacketError> for Error {
    fn from(_: PacketError) -> Self {
        Self::Protocol("指令太長")
    }
}

/// 沒有回覆時能不能重送。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retry {
    /// 讀取或寫入固定的值：重送無害
    Idempotent,
    /// 有副作用的動作：寧可回報不確定，也不重複執行
    Never,
}

/// 一次工作期間與一台裝置的連線；丟棄時關閉通訊端。
pub struct Client {
    reach: Reach,
    addr: SocketAddrV4,
    token: Token,
    expected: Option<u64>,
    timeout: Duration,
    session: Option<Session>,
    next_id: u32,
}

struct Session {
    socket: UdpSocket,
    did: u64,
    stamp: u32,
    at: Instant,
}

impl Client {
    /// 建立（還沒有連線）。`expected` 為加入時記下的裝置編號。
    #[must_use]
    pub fn new(reach: Reach, addr: SocketAddrV4, token: Token, expected: Option<u64>) -> Self {
        // 起點取自時鐘，避免重新啟動後沿用剛用過的編號
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.subsec_micros() % MAX_ID + 1);
        Self {
            reach,
            addr,
            token,
            expected,
            timeout: TIMEOUT,
            session: None,
            next_id: seed,
        }
    }

    /// 改用其他等待時間。
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// 回應握手的裝置編號。
    ///
    /// # Errors
    /// 沒有回應、是另一台裝置或位址不允許。
    pub fn did(&mut self) -> Result<u64, Error> {
        self.connect().map(|s| s.did)
    }

    fn connect(&mut self) -> Result<&mut Session, Error> {
        let session = if let Some(session) = self.session.take() {
            session
        } else {
            let socket = open(self.reach, self.addr)?;
            let reply = hello_on(&socket, self.timeout)?;
            if self.expected.is_some_and(|did| did != reply.did) {
                return Err(Error::WrongDevice);
            }
            Session {
                socket,
                did: reply.did,
                stamp: reply.stamp,
                at: Instant::now(),
            }
        };
        Ok(self.session.insert(session))
    }

    /// 呼叫裝置，回傳 `result`。
    ///
    /// # Errors
    /// 見 [`Error`]。
    pub fn call(&mut self, method: &str, params: &Value, retry: Retry) -> Result<Value, Error> {
        // 不能重送的動作改成等久一點
        let (attempts, timeout) = match retry {
            Retry::Idempotent => (2, self.timeout),
            Retry::Never => (1, self.timeout * 2),
        };
        let mut last = Error::NoReply;
        for _ in 0..attempts {
            match self.call_once(method, params, timeout) {
                Err(e @ Error::NoReply) => {
                    self.session = None;
                    last = e;
                }
                Err(Error::Rpc { code, message }) if TRANSIENT.contains(&code) => {
                    last = Error::Rpc { code, message };
                }
                Err(e) => {
                    if !matches!(e, Error::Rpc { .. }) {
                        self.session = None;
                    }
                    return Err(e);
                }
                ok => return ok,
            }
        }
        Err(last)
    }

    fn call_once(
        &mut self,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<Value, Error> {
        let id = self.next_id;
        self.next_id = if id >= MAX_ID { 1 } else { id + 1 };
        let token = self.token.clone();
        let session = self.connect()?;
        let mut plain = json!({"id": id, "method": method, "params": params})
            .to_string()
            .into_bytes();
        plain.push(0);
        // 請求的時間戳要比裝置回報的新
        let passed = u32::try_from(session.at.elapsed().as_secs()).unwrap_or(u32::MAX);
        let stamp = session.stamp.wrapping_add(passed).wrapping_add(1);
        let request = packet::encode(session.did, stamp, &token, &plain)?;
        session.socket.send(&request).map_err(|e| io(&e))?;

        let deadline = Instant::now() + timeout;
        let mut buf = vec![0u8; MAX_PACKET + 1];
        for _ in 0..MAX_DATAGRAMS {
            let Some((n, _)) = receive_from(&session.socket, &mut buf, deadline)? else {
                break;
            };
            let Ok(message) = packet::decode(buf.get(..n).unwrap_or_default(), &token) else {
                continue;
            };
            if message.did != session.did {
                continue;
            }
            let Some(reply) = parse_reply(&message.plain) else {
                continue;
            };
            if reply.get("id").and_then(Value::as_u64) != Some(u64::from(id)) {
                continue;
            }
            session.stamp = message.stamp;
            session.at = Instant::now();
            if let Some(error) = reply.get("error") {
                return Err(rpc_error(error));
            }
            return Ok(reply.get("result").cloned().unwrap_or(Value::Null));
        }
        Err(Error::NoReply)
    }

    /// 確認金鑰有效，並盡量取得型號（可能是空字串）。
    ///
    /// 沒有連上雲端的裝置可能不回應 `miIO.info`，所以再試 `MIoT` 與舊協定。裝置只回應金鑰正確的
    /// 請求，因此連錯誤回覆也足以證明金鑰有效。
    ///
    /// # Errors
    /// 裝置有回應握手、但對加密的指令都沒有反應時為 [`Error::BadToken`]。
    pub fn identify(&mut self) -> Result<String, Error> {
        let mut proven = false;
        for (method, params) in [
            ("miIO.info", json!([])),
            (
                "get_properties",
                json!([{"did": "model", "siid": 1, "piid": 2}]),
            ),
            ("get_prop", json!(["power"])),
        ] {
            match self.call(method, &params, Retry::Never) {
                Ok(v) => {
                    proven = true;
                    let model = match method {
                        "miIO.info" => v.get("model"),
                        "get_properties" => v.get(0).and_then(|item| item.get("value")),
                        _ => None,
                    };
                    let model = model.and_then(Value::as_str);
                    if let Some(model) = model.filter(|m| crate::spec::valid_model(m)) {
                        return Ok(model.to_string());
                    }
                }
                Err(Error::Rpc { .. }) => proven = true,
                Err(Error::NoReply) => {}
                Err(e) => return Err(e),
            }
        }
        if proven {
            Ok(String::new())
        } else {
            Err(Error::BadToken)
        }
    }
}

fn rpc_error(error: &Value) -> Error {
    let message = error.get("message").and_then(Value::as_str).unwrap_or("");
    Error::Rpc {
        code: error.get("code").and_then(Value::as_i64).unwrap_or(-1),
        message: crate::state::clean_text(message, MAX_MESSAGE_CHARS),
    }
}

/// 巢狀深度是否在上限內（在解析之前檢查，不受字串內的括號影響）。
fn shallow(bytes: &[u8]) -> bool {
    let (mut depth, mut in_text, mut escaped) = (0usize, false, false);
    for byte in bytes {
        if in_text {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_text = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_text = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return false;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    true
}

/// 解析回覆。部分韌體會送出不合法的 JSON，逐一嘗試已知的修補方式。
fn parse_reply(plain: &[u8]) -> Option<Value> {
    if !shallow(plain) {
        return None;
    }
    if let Ok(v) = serde_json::from_slice(plain) {
        return Some(v);
    }
    let text = String::from_utf8_lossy(plain);
    // 內容之後混入 NUL 與殘留資料
    let head = text.split('\0').next().unwrap_or_default();
    if let Ok(v) = serde_json::from_str(head) {
        return Some(v);
    }
    [
        (r#""result":,"#, ""),
        (r#""value":00"#, r#""value":0"#),
        (",,", ","),
    ]
    .iter()
    .filter(|(bad, _)| text.contains(bad))
    .find_map(|(bad, good)| serde_json::from_str(&text.replace(bad, good)).ok())
}

fn open(reach: Reach, addr: SocketAddrV4) -> Result<UdpSocket, Error> {
    if !reach.allows(addr) {
        return Err(Error::NotAllowed);
    }
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(|e| io(&e))?;
    // 連線之後系統只會交付來自這個位址的封包
    socket.connect(addr).map_err(|e| io(&e))?;
    Ok(socket)
}

fn hello_on(socket: &UdpSocket, timeout: Duration) -> Result<HelloReply, Error> {
    let start = Instant::now();
    let mut buf = [0u8; 256];
    // UDP 會掉封包：等待期間平均送三次
    for i in 1..=3u32 {
        socket.send(&packet::hello()).map_err(|e| io(&e))?;
        let until = start + timeout * i / 3;
        for _ in 0..MAX_DATAGRAMS {
            let Some((n, _)) = receive_from(socket, &mut buf, until)? else {
                break;
            };
            if let Ok(reply) = packet::parse_hello_reply(buf.get(..n).unwrap_or_default()) {
                return Ok(reply);
            }
        }
    }
    Err(Error::Offline)
}

/// 收一個封包；到期為 `None`。
pub(crate) fn receive_from(
    socket: &UdpSocket,
    buf: &mut [u8],
    deadline: Instant,
) -> Result<Option<(usize, SocketAddr)>, Error> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        socket
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .map_err(|e| io(&e))?;
        match socket.recv_from(buf) {
            Ok(received) => return Ok(Some(received)),
            Err(e) => match e.kind() {
                ErrorKind::WouldBlock | ErrorKind::TimedOut => return Ok(None),
                ErrorKind::Interrupted => {}
                // Windows 把「連接埠沒有人收」回報在 UDP 通訊端上
                ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                // WSAEMSGSIZE：比緩衝區還長的封包，系統已經截斷，丟掉
                _ if e.raw_os_error() == Some(10040) => {}
                _ => return Err(io(&e)),
            },
        }
    }
}

pub(crate) fn io(e: &std::io::Error) -> Error {
    Error::Io(e.kind())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairs_known_malformed_replies() {
        for (text, ok) in [
            (r#"{"id":1,"result":{"life":1,,"otu_stat":[0]}}"#, true),
            (
                r#"{"id":1,"result":[{"siid":2,"piid":1,"code":0,"value":00}]}"#,
                true,
            ),
            (r#"{"id":1,"result":,"error":{"code":-1}}"#, true),
            ("{\"id\":1,\"result\":[]}\0garbage", true),
            (r#"{"id":1,"result":"#, false),
            ("", false),
        ] {
            let parsed = parse_reply(text.as_bytes());
            assert_eq!(parsed.is_some(), ok, "{text}");
            assert!(parsed.is_none_or(|v| v["id"] == 1));
        }
    }

    #[test]
    fn deeply_nested_replies_are_dropped_before_parsing() {
        let deep = format!(
            "{{\"id\":1,\"result\":{}{}}}",
            "[".repeat(2000),
            "]".repeat(2000)
        );
        assert!(parse_reply(deep.as_bytes()).is_none());
        // 字串裡的括號不算
        let text = format!("{{\"id\":1,\"result\":[\"{}\\\"[\"]}}", "[".repeat(50));
        assert!(parse_reply(text.as_bytes()).is_some());
    }

    #[test]
    fn other_addresses_are_refused_before_a_socket_is_opened() {
        for ip in ["8.8.8.8", "127.0.0.1", "169.254.0.9"] {
            let addr = SocketAddrV4::new(ip.parse().unwrap(), crate::addr::PORT);
            let mut client = Client::new(Reach::Lan, addr, Token::new([1; 16]), None);
            assert_eq!(client.did(), Err(Error::NotAllowed), "{ip}");
        }
    }

    #[test]
    fn device_messages_are_shortened_and_cleaned() {
        let long = json!({"code": -5, "message": format!("a\n{}", "x".repeat(500))});
        let text = rpc_error(&long).to_string();
        assert!(text.chars().count() <= MAX_MESSAGE_CHARS && !text.contains('\n'));
    }
}
