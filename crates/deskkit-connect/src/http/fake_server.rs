//! 本機假伺服器：以真正的 `WinHTTP` 測試轉址、大小上限與實際送出的標頭，完全不連到外面。
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

thread_local! {
    static PORT: Cell<Option<u16>> = const { Cell::new(None) };
}

/// 這個執行緒的請求要送到的本機連接埠；沒有假伺服器時為 `None`。
pub(super) fn port() -> Option<u16> {
    PORT.with(Cell::get)
}

/// 收到的一個請求。
#[derive(Debug, Clone)]
pub struct Request {
    /// 請求行與標頭的原文
    pub head: String,
}

impl Request {
    /// 標頭的值（不分大小寫）。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    /// `https://主機/路徑`。
    pub fn url(&self) -> String {
        let path = self.head.split_whitespace().nth(1).unwrap_or_default();
        format!("https://{}{path}", self.header("Host").unwrap_or_default())
    }
}

/// 回應。
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u32,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn status(status: u32) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn with(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

/// 執行中的假伺服器；釋放時停止，這個執行緒恢復正常連線。
pub struct FakeServer {
    seen: Arc<Mutex<Vec<Request>>>,
    stop: Arc<AtomicBool>,
    port: u16,
    worker: Option<JoinHandle<()>>,
}

impl FakeServer {
    /// 啟動，並讓目前執行緒之後的請求都送到這裡。
    pub fn start(answer: impl Fn(&Request) -> Reply + Send + 'static) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (log, stopping) = (Arc::clone(&seen), Arc::clone(&stop));
        let worker = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stopping.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                if let Some(request) = read_request(&stream) {
                    let reply = answer(&request);
                    log.lock().unwrap().push(request);
                    send(stream, &reply);
                }
            }
        });
        PORT.with(|slot| slot.set(Some(port)));
        Self {
            seen,
            stop,
            port,
            worker: Some(worker),
        }
    }

    /// 到目前為止收到的請求。
    pub fn requests(&self) -> Vec<Request> {
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        PORT.with(|slot| slot.set(None));
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn read_request(mut stream: &TcpStream) -> Option<Request> {
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).ok()? == 0 || head.len() > 64 * 1024 {
            return None;
        }
        head.push(byte[0]);
    }
    Some(Request {
        head: String::from_utf8_lossy(&head).into_owned(),
    })
}

fn send(mut stream: TcpStream, reply: &Reply) {
    let mut head = format!("HTTP/1.1 {} X\r\nConnection: close\r\n", reply.status);
    if reply.status != 304 {
        let _ = write!(head, "Content-Length: {}\r\n", reply.body.len());
    }
    for (name, value) in &reply.headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    head.push_str("\r\n");
    // 對方超過上限時會提早關閉連線：寫不完是正常的
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&reply.body);
}
