//! 舊款裝置（只支援 `get_prop`／`set_xxx`，不懂 `MIoT`）：以規格的屬性名稱對應舊方法。

use serde_json::{Value, json};

use crate::client::{Client, Error, Retry};
use crate::miot::{NO_VALUE, Prop, PropResult};
use crate::spec::Spec;
use crate::yeelink::Driver;

/// 一款舊裝置的存取方式。
#[derive(Debug, Clone, Copy)]
pub enum Profile {
    /// 屬性與方法一對一
    Table(&'static [Mapping]),
    /// 一對一不夠用的機型
    Driver(Driver),
}

/// 一個屬性對應的舊方法。
#[derive(Debug, Clone, Copy)]
pub struct Mapping {
    name: &'static str,
    get: &'static str,
    set: Set,
}

#[derive(Debug, Clone, Copy)]
enum Set {
    ReadOnly,
    /// 一個方法，值為第一個參數
    One(&'static str),
    /// 同上，另外附加漸變時間
    Smooth(&'static str),
    /// 開與關是兩個沒有參數的方法
    OnOff(&'static str, &'static str),
}

const fn map(name: &'static str, get: &'static str, set: Set) -> Mapping {
    Mapping { name, get, set }
}

const PLUG_V1: &[Mapping] = &[map("on", "on", Set::OnOff("set_on", "set_off"))];
const PLUG_V3: &[Mapping] = &[map("on", "on", Set::One("set_power"))];
const PLUG: &[Mapping] = &[
    map("on", "power", Set::One("set_power")),
    map("temperature", "temperature", Set::ReadOnly),
];
const YEELIGHT: &[Mapping] = &[
    map("on", "power", Set::Smooth("set_power")),
    map("brightness", "bright", Set::Smooth("set_bright")),
    map("color-temperature", "ct", Set::Smooth("set_ct_abx")),
];

/// 型號適用的舊協定；沒有時為 `None`。
#[must_use]
pub fn find(model: &str) -> Option<Profile> {
    Some(match model {
        "yeelink.bhf_light.v13" => Profile::Driver(Driver::BathHeater),
        "yeelink.ven_fan.vf3" => Profile::Driver(Driver::VentFan),
        "chuangmi.plug.v1" => Profile::Table(PLUG_V1),
        "chuangmi.plug.v3" => Profile::Table(PLUG_V3),
        m if m.starts_with("chuangmi.plug.") => Profile::Table(PLUG),
        m if m.starts_with("yeelink.light.") => Profile::Table(YEELIGHT),
        _ => return None,
    })
}

/// 裝置是否以「沒有這個方法」拒絕 `MIoT` 呼叫。
#[must_use]
pub fn is_unsupported(e: &Error) -> bool {
    matches!(e, Error::Rpc { code, message }
        if *code == -32601 || message.to_ascii_lowercase().contains("method not found"))
}

impl Mapping {
    fn request(&self, value: &Value) -> Option<(&'static str, Value)> {
        let arg = match value {
            Value::Bool(on) => json!(if *on { "on" } else { "off" }),
            v => v.clone(),
        };
        Some(match self.set {
            Set::ReadOnly => return None,
            Set::One(method) => (method, json!([arg])),
            Set::Smooth(method) => (method, json!([arg, "smooth", 500])),
            Set::OnOff(on, off) => (if value.as_bool()? { on } else { off }, json!([])),
        })
    }
}

impl Profile {
    fn mapping(self, spec: &Spec, p: Prop) -> Option<Mapping> {
        let Self::Table(table) = self else {
            return None;
        };
        // 只對應主電源，以免把指示燈的開關當成電源
        let name = spec.property(p)?.name();
        if name == "on" && spec.power() != Some(p) {
            return None;
        }
        table.iter().find(|m| m.name == name).copied()
    }

    /// 讀取；沒有對應方法的屬性不在結果裡。
    ///
    /// # Errors
    /// 裝置沒有回覆或拒絕。
    pub fn get(
        self,
        c: &mut Client,
        spec: &Spec,
        props: &[Prop],
    ) -> Result<Vec<(Prop, PropResult)>, Error> {
        if let Self::Driver(driver) = self {
            let values = get_prop(c, driver.fields())?;
            let one = |p: &Prop| {
                let name = spec.property(*p)?.name();
                let read = driver.read(&values, spec.service_name(p.siid), name)?;
                Some((*p, read.ok_or(NO_VALUE)))
            };
            return Ok(props.iter().filter_map(one).collect());
        }
        let maps: Vec<(Prop, Mapping)> = props
            .iter()
            .filter_map(|p| Some((*p, self.mapping(spec, *p)?)))
            .collect();
        if maps.is_empty() {
            return Ok(Vec::new());
        }
        let names: Vec<&str> = maps.iter().map(|(_, m)| m.get).collect();
        let values = get_prop(c, &names)?;
        Ok(maps
            .iter()
            .zip(&values)
            .map(|((p, _), v)| {
                let format = spec.property(*p).map_or("", |x| x.format.as_str());
                (*p, normalize(format, v).ok_or(NO_VALUE))
            })
            .collect())
    }

    /// 寫入。
    ///
    /// # Errors
    /// 沒有對應的方法、裝置沒有回覆或拒絕。
    pub fn set(self, c: &mut Client, spec: &Spec, p: Prop, value: &Value) -> Result<(), Error> {
        if let Self::Driver(driver) = self {
            let values = get_prop(c, driver.fields())?;
            let name = spec.property(p).map_or("", |x| x.name());
            let calls = driver
                .write(&values, spec.service_name(p.siid), name, value)
                .map_err(Error::Protocol)?;
            // 前一步失敗就停止；沒有錯誤即視為接受，由之後的回讀確認
            for (method, params) in calls {
                c.call(method, &params, Retry::Idempotent)?;
            }
            return Ok(());
        }
        let (method, params) = self
            .mapping(spec, p)
            .and_then(|m| m.request(value))
            .ok_or(Error::Protocol("這款裝置不支援這個功能"))?;
        let reply = c.call(method, &params, Retry::Idempotent)?;
        // 通常是 ["ok"]，少數方法回傳 0
        let first = reply.get(0).unwrap_or(&reply);
        if first == "ok" || first == 0 {
            Ok(())
        } else {
            Err(Error::Protocol("裝置的回覆看不懂"))
        }
    }
}

fn get_prop(c: &mut Client, names: &[&str]) -> Result<Vec<Value>, Error> {
    match c.call("get_prop", &json!(names), Retry::Idempotent)? {
        Value::Array(values) if values.len() == names.len() => Ok(values),
        _ => Err(Error::Protocol("裝置的回覆看不懂")),
    }
}

/// 舊裝置常把數字與開關以文字回傳。
fn normalize(format: &str, v: &Value) -> Option<Value> {
    if format == "bool" {
        return match v {
            Value::Bool(_) => Some(v.clone()),
            Value::String(s) if s == "on" => Some(true.into()),
            Value::String(s) if s == "off" => Some(false.into()),
            _ => None,
        };
    }
    match v {
        Value::String(s) if format != "string" => {
            let n: f64 = s.parse().ok()?;
            #[allow(clippy::cast_possible_truncation)] // 沒有小數，而且在 i64 之內
            let whole = (n.fract().abs() < f64::EPSILON && n.abs() < 1e15).then_some(n as i64);
            Some(whole.map_or_else(|| json!(n), Value::from))
        }
        v => crate::miot::plain_value(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_map_to_their_own_methods() {
        let on = |model| match find(model).unwrap() {
            Profile::Table(t) => t[0],
            Profile::Driver(_) => unreachable!(),
        };
        assert_eq!(
            on("chuangmi.plug.m3").request(&json!(true)),
            Some(("set_power", json!(["on"])))
        );
        assert_eq!(
            on("chuangmi.plug.v1").request(&json!(false)),
            Some(("set_off", json!([])))
        );
        assert_eq!(on("chuangmi.plug.v3").get, "on");
        assert!(find("zhimi.fan.v1").is_none());
    }

    #[test]
    fn text_values_are_normalized() {
        assert_eq!(normalize("bool", &json!("on")), Some(json!(true)));
        assert_eq!(normalize("bool", &json!("")), None);
        assert_eq!(normalize("uint8", &json!("42")), Some(json!(42)));
        assert_eq!(normalize("uint8", &json!({"a": 1})), None);
    }
}
