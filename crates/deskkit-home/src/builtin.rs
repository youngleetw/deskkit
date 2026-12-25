//! 內建的裝置規格：不必連到任何網站就能使用的基本功能。
//!
//! 只列有把握的項目：認得的型號列出完整功能；其他型號依名稱判斷種類，只提供電源開關
//! （多數裝置的電源都在 2.1），讀不到的項目不會顯示。

use crate::miot::Prop;
use crate::spec::{ListItem, Property, Service, Spec};

/// 一份內建規格。
#[derive(Debug, Clone)]
pub struct Builtin {
    /// 規格
    pub spec: Spec,
    /// 這款裝置的功能是完整的（不需要再下載規格）
    pub complete: bool,
}

struct P(u32, &'static str, &'static str, F);

enum F {
    Range([f64; 3]),
    List(&'static [(i64, &'static str)]),
    None,
}

const ON: P = P(1, "on", "bool", F::None);

fn service(iid: u32, name: &str, props: &[P]) -> Service {
    Service {
        iid,
        urn: format!("urn:deskkit:service:{name}"),
        properties: props
            .iter()
            .map(|P(iid, name, format, limits)| Property {
                iid: *iid,
                urn: format!("urn:deskkit:property:{name}"),
                format: (*format).to_string(),
                access: vec!["read".to_string(), "write".to_string()],
                unit: match *name {
                    "brightness" => Some("percentage".to_string()),
                    "color-temperature" => Some("kelvin".to_string()),
                    _ => None,
                },
                range: match limits {
                    F::Range(r) => Some(r.to_vec()),
                    _ => None,
                },
                list: match limits {
                    F::List(items) => Some(
                        items
                            .iter()
                            .map(|(value, text)| ListItem {
                                value: *value,
                                description: (*text).to_string(),
                            })
                            .collect(),
                    ),
                    _ => None,
                },
            })
            .collect(),
        actions: Vec::new(),
    }
}

fn spec(kind: &str, services: Vec<Service>) -> Spec {
    Spec {
        urn: format!("urn:deskkit:device:{kind}"),
        services,
    }
}

/// 型號的第二段（`品牌.種類.款式`）對應的裝置種類；不認得時為空字串。
fn kind_of(model: &str) -> &'static str {
    let part = model.split('.').nth(1).unwrap_or("");
    [
        ("light", "light"),
        ("bhf_light", "light"),
        ("plug", "outlet"),
        ("switch", "switch"),
        ("fan", "fan"),
        ("airpurifier", "air-purifier"),
        ("airp", "air-purifier"),
        ("humidifier", "humidifier"),
        ("heater", "heater"),
        ("vacuum", "vacuum"),
        ("sensor_ht", "temperature-humidity-sensor"),
        ("airmonitor", "air-monitor"),
    ]
    .iter()
    .find(|(name, _)| *name == part)
    .map_or("", |(_, kind)| kind)
}

/// 某個型號的內建規格。`legacy` 表示這台裝置確定使用舊協定（以名稱而不是編號存取，可以多列功能）。
#[must_use]
pub fn for_model(model: &str, legacy: bool) -> Builtin {
    const PERCENT: F = F::Range([1.0, 100.0, 1.0]);
    let (spec, complete) = match model {
        "yeelink.light.lamp4" => {
            let light = service(
                2,
                "light",
                &[
                    ON,
                    P(2, "brightness", "uint8", PERCENT),
                    P(
                        3,
                        "color-temperature",
                        "uint32",
                        F::Range([2600.0, 5000.0, 1.0]),
                    ),
                ],
            );
            (spec("light", vec![light]), true)
        }
        "yeelink.bhf_light.v13" => {
            let light = service(2, "light", &[ON]);
            let heater = service(
                3,
                "ptc-bath-heater",
                &[
                    P(1, "heating", "bool", F::None),
                    P(2, "blow", "bool", F::None),
                    P(3, "ventilation", "bool", F::None),
                    P(
                        4,
                        "heat-level",
                        "uint8",
                        F::List(&[(1, "Low"), (2, "High")]),
                    ),
                ],
            );
            (spec("light", vec![light, heater]), true)
        }
        "yeelink.ven_fan.vf3" => {
            let fan = service(
                2,
                "ceiling-fan",
                &[
                    ON,
                    P(2, "fan-level", "uint8", F::List(&[(1, "Low"), (2, "High")])),
                    P(3, "vertical-swing", "bool", F::None),
                ],
            );
            let light = service(3, "light", &[ON, P(3, "brightness", "uint8", PERCENT)]);
            (spec("ceiling-fan", vec![fan, light]), true)
        }
        _ => {
            let kind = kind_of(model);
            let mut props = vec![ON];
            if legacy && kind == "light" {
                props.push(P(2, "brightness", "uint8", PERCENT));
            }
            let main = service(2, if kind.is_empty() { "device" } else { kind }, &props);
            (spec(kind, vec![main]), false)
        }
    };
    Builtin { spec, complete }
}

/// 一般裝置的電源位址（測試與場景使用）。
pub const COMMON_POWER: Prop = Prop::new(2, 1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_models_only_get_a_power_switch() {
        for (model, kind) in [
            ("cuco.plug.v3", "outlet"),
            ("zhimi.airpurifier.ma4", "air-purifier"),
            ("someone.gadget.x1", ""),
            ("", ""),
        ] {
            let built = for_model(model, false);
            assert!(!built.complete);
            assert_eq!(built.spec.kind(), kind, "{model}");
            assert_eq!(built.spec.power(), Some(COMMON_POWER));
            assert_eq!(built.spec.services[0].properties.len(), 1);
        }
        let old = for_model("yeelink.light.mono1", true);
        assert!(old.spec.property(Prop::new(2, 2)).is_some());
    }

    #[test]
    fn known_models_are_complete() {
        for model in [
            "yeelink.light.lamp4",
            "yeelink.bhf_light.v13",
            "yeelink.ven_fan.vf3",
        ] {
            assert!(for_model(model, false).complete, "{model}");
        }
    }
}
