//! 由規格挑出卡片可以顯示與操作的項目：只列認得的名稱，最有用的在前面，最多 [`MAX_CONTROLS`] 個。

use serde::Serialize;
use serde_json::Value;

use crate::miot::Prop;
use crate::spec::{Property, Spec, short_name};
use crate::zh;

/// 每台裝置最多幾個控制項。
pub const MAX_CONTROLS: usize = 8;
/// 一個控制項最多幾個選項。
const MAX_OPTIONS: usize = 12;

/// `(規格名稱, 標籤, 用途)`，依重要性排列。
const KNOWN: &[(&str, &str, &str)] = &[
    ("brightness", "亮度", "brightness"),
    ("target-temperature", "設定溫度", "target_temp"),
    ("fan-level", "風速", "fan_level"),
    ("mode", "模式", "mode"),
    ("color-temperature", "色溫", "color_temp"),
    ("heating", "暖風", "other"),
    ("heat-level", "暖風檔位", "fan_level"),
    ("blow", "涼風", "other"),
    ("ventilation", "換氣", "other"),
    ("target-humidity", "設定濕度", "other"),
    ("temperature", "溫度", "temperature"),
    ("relative-humidity", "濕度", "humidity"),
    ("pm2.5-density", "PM2.5", "pm25"),
    ("electric-power", "功率", "power_w"),
    ("vertical-swing", "上下擺風", "swing"),
    ("horizontal-swing", "左右擺風", "swing"),
    ("battery-level", "電量", "battery"),
    ("filter-life-level", "濾網剩餘", "other"),
    ("water-level", "水位", "other"),
];

/// 可以在卡片上執行的動作（都沒有參數，也不會改變設定）。
const ACTIONS: &[(&str, &str)] = &[
    ("start-sweep", "開始清掃"),
    ("stop-sweeping", "停止清掃"),
    ("start-charge", "回充電座"),
];

/// 控制項的種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlType {
    /// 開關
    Toggle,
    /// 範圍內的數值
    Range,
    /// 幾個選項之一
    Choice,
    /// 執行一次
    Action,
    /// 只能看
    Value,
}

/// 一個選項。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    /// 值
    pub v: i64,
    /// 文字
    pub label: String,
}

/// 傳給卡片的控制項。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Control {
    /// 操作時送回來的鍵：屬性為 `2.2`，動作為 `a2.1`
    pub key: String,
    /// 中文標籤
    pub label: &'static str,
    /// 用途
    pub role: &'static str,
    /// 種類
    #[serde(rename = "type")]
    pub kind: ControlType,
    /// 目前的值；還沒讀到時為 `null`
    pub value: Value,
    /// 最小值
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<Value>,
    /// 最大值
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<Value>,
    /// 間隔
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<Value>,
    /// 單位
    #[serde(skip_serializing_if = "str::is_empty")]
    pub unit: &'static str,
    /// 選項
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<Choice>,
}

/// 卡片送來的鍵指的是什麼。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// 屬性
    Prop(Prop),
    /// 動作 `(siid, aiid)`
    Action(u32, u32),
}

/// 解析控制項的鍵。
#[must_use]
pub fn parse_key(key: &str) -> Option<Target> {
    let (text, action) = key.strip_prefix('a').map_or((key, false), |k| (k, true));
    let p: Prop = text.parse().ok()?;
    Some(if action {
        Target::Action(p.siid, p.piid)
    } else {
        Target::Prop(p)
    })
}

fn describe(p: &Property) -> Option<(&'static str, &'static str, usize)> {
    let at = KNOWN.iter().position(|(name, ..)| *name == p.name())?;
    KNOWN.get(at).map(|(_, label, role)| (*label, *role, at))
}

fn control(prop: Prop, p: &Property) -> Option<(usize, Control)> {
    let (label, role, order) = describe(p)?;
    // 讀不回來就無法確認有沒有成功，不顯示
    if !p.readable() {
        return None;
    }
    let mut out = Control {
        key: prop.to_string(),
        label,
        role,
        kind: ControlType::Value,
        value: Value::Null,
        min: None,
        max: None,
        step: None,
        unit: zh::unit(p.name(), p.unit.as_deref()),
        options: Vec::new(),
    };
    if p.writable() {
        if p.format == "bool" {
            out.kind = ControlType::Toggle;
        } else if let Some(list) = p
            .list
            .as_ref()
            .filter(|l| (2..=MAX_OPTIONS).contains(&l.len()))
        {
            out.kind = ControlType::Choice;
            out.options = list
                .iter()
                .map(|i| Choice {
                    v: i.value,
                    label: match zh::option(&i.description) {
                        text if text.is_empty() => i.value.to_string(),
                        text => text,
                    },
                })
                .collect();
        } else if let Some((min, max, step)) = p.bounds().filter(|_| p.list.is_none()) {
            out.kind = ControlType::Range;
            out.min = Some(p.number(min));
            out.max = Some(p.number(max));
            out.step = Some(p.number(step));
        }
    }
    Some((order, out))
}

/// 這份規格的控制項（不含主電源），依重要性排列。同名的項目只取一個，優先取主要服務的。
#[must_use]
pub fn controls(spec: &Spec) -> Vec<Control> {
    let mut services: Vec<_> = spec.user_services().collect();
    services.sort_by_key(|s| short_name(&s.urn) != spec.kind());
    let mut found: Vec<(usize, Control)> = Vec::new();
    for s in &services {
        for p in &s.properties {
            let Some(item) = control(Prop::new(s.iid, p.iid), p) else {
                continue;
            };
            if found.iter().all(|(order, _)| *order != item.0) {
                found.push(item);
            }
        }
    }
    found.sort_by_key(|(order, _)| *order);
    let actions = services.iter().flat_map(|s| {
        s.actions.iter().filter_map(|a| {
            let name = short_name(&a.urn);
            let (_, label) = ACTIONS.iter().find(|(n, _)| *n == name)?;
            a.input.is_empty().then(|| Control {
                key: format!("a{}.{}", s.iid, a.iid),
                label,
                role: "other",
                kind: ControlType::Action,
                value: Value::Null,
                min: None,
                max: None,
                step: None,
                unit: "",
                options: Vec::new(),
            })
        })
    });
    let actions: Vec<Control> = actions.collect();
    let room = MAX_CONTROLS.saturating_sub(actions.len().min(3));
    let mut out: Vec<Control> = found.into_iter().map(|(_, c)| c).take(room).collect();
    out.extend(actions);
    out.truncate(MAX_CONTROLS);
    out
}

/// 裝置種類（契約裡的 `kind`）。
#[must_use]
pub fn device_kind(spec: &Spec) -> &'static str {
    match spec.kind() {
        "light" => "light",
        "outlet" | "power-strip" => "plug",
        "switch" => "switch",
        "fan" | "ceiling-fan" => "fan",
        "heater" | "bath-heater" => "heater",
        "air-purifier" => "purifier",
        "humidifier" | "dehumidifier" => "humidifier",
        "vacuum" => "vacuum",
        kind if kind.ends_with("sensor") || kind == "air-monitor" => "sensor",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_models_list_their_controls_in_order() {
        let of = |model| controls(&crate::builtin::for_model(model, false).spec);
        let labels = |model| of(model).iter().map(|c| c.label).collect::<Vec<_>>();
        assert_eq!(labels("yeelink.light.lamp4"), ["亮度", "色溫"]);
        assert_eq!(labels("yeelink.ven_fan.vf3"), ["亮度", "風速", "上下擺風"]);
        assert!(labels("cuco.plug.v3").is_empty(), "電源不列在控制項");
        let brightness = &of("yeelink.light.lamp4")[0];
        assert_eq!(brightness.kind, ControlType::Range);
        assert_eq!(brightness.max, Some(100.into()));
        assert_eq!(brightness.unit, "%");
    }

    #[test]
    fn keys_round_trip() {
        assert_eq!(parse_key("2.2"), Some(Target::Prop(Prop::new(2, 2))));
        assert_eq!(parse_key("a3.1"), Some(Target::Action(3, 1)));
        for bad in ["", "a", "2", "b2.1", "2.2.2", "-1.2"] {
            assert_eq!(parse_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn write_only_and_unknown_items_are_left_out() {
        let spec = Spec::parse(
            br#"{"type":"urn:x:device:light:0","services":[{"iid":2,"type":"urn:x:service:light:0",
            "properties":[
              {"iid":1,"type":"urn:x:property:mode:0","format":"uint8","access":["write"],
               "value-list":[{"value":0,"description":"A"},{"value":1,"description":"B"}]},
              {"iid":2,"type":"urn:x:property:secret-thing:0","format":"uint8","access":["read","write"]}],
            "actions":[{"iid":1,"type":"urn:x:action:start-sweep:0","in":[1]},
                       {"iid":2,"type":"urn:x:action:factory-reset:0"}]}]}"#,
        )
        .unwrap();
        assert_eq!(controls(&spec).len(), 0);
    }
}
