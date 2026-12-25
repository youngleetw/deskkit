//! `MIoT` 屬性與動作（以 siid／piid／aiid 定址）。

use std::fmt;
use std::str::FromStr;

use serde_json::{Value, json};

use crate::client::{Client, Error, Retry};

/// 屬性位址，文字寫法為 `siid.piid`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Prop {
    /// 服務編號
    pub siid: u32,
    /// 屬性編號
    pub piid: u32,
}

impl Prop {
    /// 建立位址。
    #[must_use]
    pub const fn new(siid: u32, piid: u32) -> Self {
        Self { siid, piid }
    }
}

impl fmt::Display for Prop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.siid, self.piid)
    }
}

impl FromStr for Prop {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        s.split_once('.')
            .and_then(|(a, b)| Some(Self::new(a.parse().ok()?, b.parse().ok()?)))
            .ok_or(())
    }
}

/// 一次讀取的屬性數：部分裝置超過六個就不回應。
pub const CHUNK: usize = 6;

/// 一個屬性的讀取結果；失敗時為錯誤碼。
pub type PropResult = Result<Value, i64>;

/// 裝置沒有給出數值。
pub const NO_VALUE: i64 = -1;
/// 文字值保留的長度。
const MAX_TEXT_CHARS: usize = 40;

/// 只接受單純的值：布林、有限的數字與短文字；其他一律當作沒有數值。
#[must_use]
pub fn plain_value(v: &Value) -> Option<Value> {
    match v {
        Value::Bool(_) => Some(v.clone()),
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(|_| v.clone()),
        Value::String(s) => Some(crate::state::clean_text(s, MAX_TEXT_CHARS).into()),
        _ => None,
    }
}

/// 批次讀取：每個要求的屬性都有一筆結果。
///
/// # Errors
/// 沒有回覆或整批失敗。
pub fn get(c: &mut Client, props: &[Prop]) -> Result<Vec<(Prop, PropResult)>, Error> {
    let did = c.did()?.to_string();
    let mut out = Vec::with_capacity(props.len());
    for chunk in props.chunks(CHUNK) {
        let params: Vec<Value> = chunk
            .iter()
            .map(|p| json!({"did": did, "siid": p.siid, "piid": p.piid}))
            .collect();
        let reply = c.call("get_properties", &params.into(), Retry::Idempotent)?;
        let items = reply.as_array().ok_or(UNEXPECTED)?;
        for p in chunk {
            let item = items
                .iter()
                .find(|i| number(i, "siid") == Some(p.siid) && number(i, "piid") == Some(p.piid));
            let result = item.map_or(Err(NO_VALUE), |item| match code_of(item) {
                0 => item.get("value").and_then(plain_value).ok_or(NO_VALUE),
                code => Err(code),
            });
            out.push((*p, result));
        }
    }
    Ok(out)
}

const UNEXPECTED: Error = Error::Protocol("裝置的回覆看不懂");

/// 錯誤碼的說明；不認得時為空字串。
#[must_use]
pub const fn explain(code: i64) -> &'static str {
    match code {
        NO_VALUE => "裝置沒有回報數值",
        -4001 | -704_030_013 => "這個項目不能讀取",
        -4002 => "這個項目不能更改",
        -4003 | -704_030_003 => "裝置沒有這個功能",
        -4005 | -704_220_043 => "裝置不接受這個數值",
        -4006 => "裝置不接受這個動作",
        -704_010_000 => "沒有權限",
        -704_042_011 => "裝置離線",
        _ => "",
    }
}

/// 寫入一個屬性。
///
/// # Errors
/// 沒有回覆或裝置拒絕。
pub fn set(c: &mut Client, p: Prop, value: &Value) -> Result<(), Error> {
    let did = c.did()?.to_string();
    let params = json!([{"did": did, "siid": p.siid, "piid": p.piid, "value": value}]);
    let reply = c.call("set_properties", &params, Retry::Idempotent)?;
    check(reply.get(0).ok_or(UNEXPECTED)?)
}

/// 執行沒有參數的動作；不重送，避免重複執行。
///
/// # Errors
/// 沒有回覆或裝置拒絕。
pub fn action(c: &mut Client, siid: u32, aiid: u32) -> Result<(), Error> {
    let did = c.did()?.to_string();
    let params = json!({"did": did, "siid": siid, "aiid": aiid, "in": []});
    check(&c.call("action", &params, Retry::Never)?)
}

fn number(v: &Value, key: &str) -> Option<u32> {
    v.get(key)?.as_u64()?.try_into().ok()
}

fn code_of(item: &Value) -> i64 {
    item.get("code").and_then(Value::as_i64).unwrap_or(0)
}

fn check(item: &Value) -> Result<(), Error> {
    match code_of(item) {
        // 1 = 已接受、稍後完成
        0 | 1 => Ok(()),
        code => Err(Error::Rpc {
            code,
            message: String::new(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_values_are_kept() {
        assert_eq!(plain_value(&json!(true)), Some(json!(true)));
        assert_eq!(plain_value(&json!([1])), None);
        assert_eq!(plain_value(&json!({"a": 1})), None);
        assert_eq!(plain_value(&Value::Null), None);
        let text = plain_value(&json!("x".repeat(900))).unwrap();
        assert!(text.as_str().unwrap().len() <= MAX_TEXT_CHARS);
        assert!("2.x".parse::<Prop>().is_err() && "2".parse::<Prop>().is_err());
        assert_eq!("2.7".parse::<Prop>(), Ok(Prop::new(2, 7)));
    }
}
