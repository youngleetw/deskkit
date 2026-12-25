//! 模擬裝置（只給測試；只綁定本機位址）。
//!
//! 模擬端與引擎共用同一份封包程式，兩邊會一起錯；封包本身另以獨立實作算出的向量驗證（見 [`crate::packet`]）。

use std::collections::BTreeMap;
use std::net::{SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use deskkit_common::widget_config::ConfigSecretCipher;
use serde_json::{Value, json};

use crate::miot::Prop;
use crate::packet::{self, HEADER_LEN, Token};
use crate::spec::Spec;

/// 測試用的加密器：不是加密，只確認內容經過它。
#[derive(Debug, Clone, Copy)]
pub struct TestCipher;

impl ConfigSecretCipher for TestCipher {
    fn protect(&self, plaintext: &str) -> Result<String, String> {
        Ok(format!(
            "test:{}",
            plaintext
                .chars()
                .rev()
                .map(|c| char::from_u32(c as u32 + 1).unwrap_or(c))
                .collect::<String>()
        ))
    }

    fn unprotect(&self, stored: &str) -> Option<String> {
        let text = stored.strip_prefix("test:")?;
        Some(
            text.chars()
                .rev()
                .map(|c| char::from_u32(c as u32 - 1).unwrap_or(c))
                .collect(),
        )
    }
}

/// 模擬裝置要做的壞事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hostile {
    /// 每個回覆之前先送各種不合格的封包
    Garbage,
    /// 回覆裡的請求編號是錯的
    WrongId,
    /// 回覆標頭裡的裝置編號是別台
    WrongDid,
    /// 巢狀極深的 JSON
    Deep,
    /// 回覆的 `result` 是別的型別
    OddShape,
}

/// 模擬裝置的內容。
pub struct SimState {
    /// 裝置編號
    pub did: u64,
    /// 金鑰
    pub token: Token,
    /// 型號
    pub model: String,
    /// 屬性的值
    pub values: BTreeMap<Prop, Value>,
    /// 規格（檢查寫入的值）
    pub spec: Spec,
    /// 只懂舊協定
    pub legacy: bool,
    /// 不回應任何封包
    pub mute: bool,
    /// 接受寫入但不改變
    pub stuck: bool,
    /// 和其他屬性一起讀時讓整批失敗的屬性
    pub poison: Option<Prop>,
    /// 接下來要丟掉的回覆數
    pub drop_replies: usize,
    /// 壞事
    pub hostile: Option<Hostile>,
    /// 收到的呼叫
    pub calls: Vec<(String, Value)>,
}

/// 一台執行中的模擬裝置；丟棄時停止。
pub struct Sim {
    /// 位址（本機）
    pub addr: SocketAddrV4,
    state: Arc<Mutex<SimState>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Sim {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Sim {
    /// 在本機的隨機連接埠啟動。
    ///
    /// # Errors
    /// 無法建立通訊端。
    pub fn start(did: u64, token: Token, model: &str) -> std::io::Result<Self> {
        let socket = UdpSocket::bind("127.0.0.1:0")?;
        socket.set_read_timeout(Some(Duration::from_millis(50)))?;
        let std::net::SocketAddr::V4(addr) = socket.local_addr()? else {
            return Err(std::io::ErrorKind::Unsupported.into());
        };
        let spec = crate::builtin::for_model(model, true).spec;
        let values = spec
            .services
            .iter()
            .flat_map(|s| s.properties.iter().map(|p| (Prop::new(s.iid, p.iid), p)))
            .map(|(at, p)| {
                let value = match (&p.range, &p.list) {
                    _ if p.format == "bool" => json!(false),
                    (Some(r), _) => p.number(r[0].midpoint(r[1])),
                    (_, Some(l)) => json!(l[0].value),
                    _ => json!(0),
                };
                (at, value)
            })
            .collect();
        let state = Arc::new(Mutex::new(SimState {
            did,
            token,
            model: model.to_string(),
            values,
            spec,
            legacy: false,
            mute: false,
            stuck: false,
            poison: None,
            drop_replies: 0,
            hostile: None,
            calls: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopped) = (Arc::clone(&state), Arc::clone(&stop));
        std::thread::spawn(move || serve(&socket, &shared, &stopped));
        Ok(Self { addr, state, stop })
    }

    /// 讀寫裝置的內容。
    pub fn state(&self) -> MutexGuard<'_, SimState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 收到幾次某個方法。
    #[must_use]
    pub fn count(&self, method: &str) -> usize {
        self.state()
            .calls
            .iter()
            .filter(|(m, _)| m == method)
            .count()
    }
}

fn hello_reply(did: u64, stamp: u32) -> [u8; HEADER_LEN] {
    let mut p = [0u8; HEADER_LEN];
    p[..4].copy_from_slice(&[0x21, 0x31, 0x00, 0x20]);
    p[4..12].copy_from_slice(&did.to_be_bytes());
    p[12..16].copy_from_slice(&stamp.to_be_bytes());
    p
}

fn serve(socket: &UdpSocket, state: &Mutex<SimState>, stop: &AtomicBool) {
    let boot = Instant::now();
    let mut buf = vec![0u8; 65536];
    while !stop.load(Ordering::Relaxed) {
        let Ok((n, from)) = socket.recv_from(&mut buf) else {
            continue;
        };
        let stamp = 1000 + u32::try_from(boot.elapsed().as_secs()).unwrap_or(0);
        let mut st = state.lock().unwrap_or_else(PoisonError::into_inner);
        if st.mute {
            continue;
        }
        if buf[..n] == packet::hello() {
            if st.hostile == Some(Hostile::Garbage) {
                let _ = socket.send_to(&[0x21; 7], from);
                let _ = socket.send_to(&[0xFF; 32], from);
                let _ = socket.send_to(&[0u8; 9000], from);
            }
            let _ = socket.send_to(&hello_reply(st.did, stamp), from);
            continue;
        }
        // 金鑰錯誤時沉默，與真的裝置相同
        let Ok(message) = packet::decode(&buf[..n], &st.token) else {
            continue;
        };
        let Ok(request) = serde_json::from_slice::<Value>(&message.plain) else {
            continue;
        };
        let method = request["method"].as_str().unwrap_or_default().to_string();
        st.calls.push((method.clone(), request["params"].clone()));
        let mut reply = handle(&mut st, &method, &request["params"]).map_or_else(
            || json!({"error": {"code": -32601, "message": "Method not found."}}),
            |result| json!({"result": result}),
        );
        reply["id"] = request["id"].clone();
        if st.drop_replies > 0 {
            st.drop_replies -= 1;
            continue;
        }
        let mut did = st.did;
        let mut text = reply.to_string();
        match st.hostile {
            Some(Hostile::Garbage) => {
                let good = packet::encode(did, stamp, &st.token, text.as_bytes());
                if let Ok(mut bad) = good {
                    let _ = socket.send_to(&bad[..bad.len() - 5], from);
                    if let Some(last) = bad.last_mut() {
                        *last ^= 0x55;
                    }
                    let _ = socket.send_to(&bad, from);
                }
                for junk in ["", "not json", "[]", "{\"id\":\"x\"}"] {
                    if let Ok(p) = packet::encode(did, stamp, &st.token, junk.as_bytes()) {
                        let _ = socket.send_to(&p, from);
                    }
                }
            }
            Some(Hostile::WrongId) => {
                reply["id"] = json!(request["id"].as_u64().unwrap_or(0) + 7);
                text = reply.to_string();
            }
            Some(Hostile::WrongDid) => did += 1,
            Some(Hostile::Deep) => {
                let deep = ("[".repeat(900), "]".repeat(900));
                text = format!(
                    "{{\"id\":{},\"result\":{}{}}}",
                    request["id"], deep.0, deep.1
                );
            }
            Some(Hostile::OddShape) => {
                text = json!({"id": request["id"], "result": {"x": [1, {"y": null}]}}).to_string();
            }
            None => {}
        }
        text.push('\0');
        if let Ok(p) = packet::encode(did, stamp, &st.token, text.as_bytes()) {
            let _ = socket.send_to(&p, from);
        }
    }
}

fn prop_of(v: &Value) -> Prop {
    let n = |k: &str| u32::try_from(v[k].as_u64().unwrap_or(0)).unwrap_or(0);
    Prop::new(n("siid"), n("piid"))
}

fn handle(st: &mut SimState, method: &str, params: &Value) -> Option<Value> {
    let item = |p: Prop, code: i64| json!({"siid": p.siid, "piid": p.piid, "code": code});
    match method {
        "miIO.info" => Some(json!({"model": st.model, "fw_ver": "1.0.0", "life": 1})),
        "get_prop" if st.legacy => {
            let on = st.values.get(&Prop::new(2, 1)) == Some(&json!(true));
            let one = |name: &Value| match name.as_str() {
                Some("power") => json!(if on { "on" } else { "off" }),
                Some("bright") => json!("50"),
                _ => Value::Null,
            };
            Some(params.as_array()?.iter().map(one).collect())
        }
        "set_power" if st.legacy => {
            st.values.insert(Prop::new(2, 1), json!(params[0] == "on"));
            Some(json!(["ok"]))
        }
        _ if st.legacy => None,
        "get_properties" => {
            let list = params.as_array()?;
            let fails = list.len() > 1
                && st
                    .poison
                    .is_some_and(|bad| list.iter().any(|v| prop_of(v) == bad));
            let one = |v: &Value| {
                let p = prop_of(v);
                match st.values.get(&p) {
                    _ if fails => item(p, -704_220_043),
                    Some(value) => {
                        let mut out = item(p, 0);
                        out["value"] = value.clone();
                        out
                    }
                    None => item(p, -4001),
                }
            };
            Some(list.iter().map(one).collect())
        }
        "set_properties" => {
            let mut out = Vec::new();
            for v in params.as_array()? {
                let p = prop_of(v);
                let ok = st
                    .spec
                    .property(p)
                    .is_some_and(|x| x.check(&v["value"]).is_ok());
                if ok && !st.stuck {
                    st.values.insert(p, v["value"].clone());
                }
                out.push(item(p, if ok { 0 } else { -4005 }));
            }
            Some(out.into())
        }
        "action" => Some(json!({"code": 0, "out": []})),
        _ => None,
    }
}
