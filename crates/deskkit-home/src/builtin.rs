//! 內建的裝置規格：不必連到任何網站就能使用的基本功能。
//!
//! - `yeelink.light.lamp4` 的編號與範圍已和 `miot-spec.org` 的公開規格核對過（2026-12-25）。
//! - 其他型號依名稱判斷種類，只**猜測**主電源在 2.1：`cuco.plug.v3`、`yeelink.light.mono1` 的公開規格是這樣，
//!   但 `zhimi.airpurifier.ma4` 的 2.1 是故障代碼、電源在 2.2。所以猜測的電源要先讀到開或關，才會顯示與寫入
//!   （見 `runner`）；取得完整規格後就不再用猜的。
//! - [`unsupported`] 的型號不提供任何控制。

use crate::miot::Prop;
use crate::spec::{Property, Service, Spec};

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
                    F::None => None,
                },
                list: None,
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

/// 不支援的型號：主電源的意義和一般裝置不同，猜測會誤控，所以沒有任何控制項，也不能取得規格。
#[must_use]
pub fn unsupported(model: &str) -> bool {
    matches!(model, "yeelink.bhf_light.v13" | "yeelink.ven_fan.vf3")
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
        model if unsupported(model) => (spec("", Vec::new()), true),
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

/// 猜測的主電源位址（測試也使用）。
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

    /// 編號與範圍抄自 `miot-spec.org` 的 `urn:miot-spec-v2:device:light:0000A001:yeelink-lamp4:1`。
    #[test]
    fn the_known_lamp_matches_its_public_spec() {
        let built = for_model("yeelink.light.lamp4", false);
        assert!(built.complete);
        let of = |piid| built.spec.property(Prop::new(2, piid)).unwrap();
        assert_eq!((of(1).name(), of(1).format.as_str()), ("on", "bool"));
        assert_eq!(
            (of(2).name(), of(2).format.as_str()),
            ("brightness", "uint8")
        );
        assert_eq!(of(2).range, Some(vec![1.0, 100.0, 1.0]));
        assert_eq!(
            (of(3).name(), of(3).format.as_str()),
            ("color-temperature", "uint32")
        );
        assert_eq!(of(3).range, Some(vec![2600.0, 5000.0, 1.0]));
    }

    #[test]
    fn unsupported_models_have_no_control_not_even_power() {
        for model in ["yeelink.bhf_light.v13", "yeelink.ven_fan.vf3"] {
            assert!(unsupported(model));
            for legacy in [false, true] {
                let built = for_model(model, legacy);
                assert!(built.complete && built.spec.power().is_none(), "{model}");
                assert!(built.spec.services.is_empty());
            }
            assert!(crate::legacy::find(model).is_none());
        }
        assert!(crate::legacy::find("yeelink.light.mono1").is_some());
    }
}
