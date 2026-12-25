//! Yeelink 浴霸與涼霸的舊協定。
//!
//! 這兩款的 `power` 是燈，風與暖風由字串模式 `bh_mode` 控制，寫入內容又取決於目前狀態，
//! 無法用 `legacy.rs` 的一對一對應表達。只實作有依據的指令，其餘回報不支援。

use serde_json::{Value, json};

/// 以專用程式處理的機型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Driver {
    /// `yeelink.bhf_light.v13`
    BathHeater,
    /// `yeelink.ven_fan.vf3`
    VentFan,
}

/// 依序要送出的指令；空的表示裝置已經是這個狀態。
type Calls = Vec<(&'static str, Value)>;

/// 規格 `ptc-bath-heater` 的 mode 值 → 裝置模式。
const HEATER_MODES: [(i64, &str); 4] = [
    (1, "drying"),
    (2, "defog"),
    (3, "fastdefog"),
    (4, "fastwarm"),
];

impl Driver {
    /// `get_prop` 固定讀取的完整清單。
    #[must_use]
    pub fn fields(self) -> &'static [&'static str] {
        match self {
            Self::BathHeater => &[
                "power",
                "bh_mode",
                "bh_cfg_delayoff",
                "bh_delayoff",
                "light_cfg_delayoff",
                "delayoff",
                "gears",
                "aim_temp",
            ],
            Self::VentFan => &[
                "power",
                "bh_mode",
                "gears",
                "swing_action",
                "swing_angle",
                "bright",
                "light_mode",
            ],
        }
    }

    /// 由 `get_prop` 的結果換算規格屬性。外層 `None` 表示不支援，內層表示讀值無法判讀。
    #[must_use]
    pub fn read(self, vals: &[Value], service: &str, prop: &str) -> Option<Option<Value>> {
        let s = State { driver: self, vals };
        Some(match (self, service, prop) {
            (_, "light", "on") => s.light().map(Value::from),
            (Self::BathHeater, "ptc-bath-heater", "mode") => s.modes().map(|m| {
                let known = HEATER_MODES.iter().find(|(_, name)| m.contains(name));
                match known {
                    Some((v, _)) => (*v).into(),
                    None if m.iter().any(|x| *x != "venting") => 5.into(),
                    None => 0.into(),
                }
            }),
            (Self::BathHeater, "ptc-bath-heater", "blow")
            | (Self::VentFan, "ceiling-fan", "on") => s.running("coolwind").map(Value::from),
            (Self::BathHeater, "ptc-bath-heater", "heating") => {
                s.running("warmwind").map(Value::from)
            }
            (Self::BathHeater, "ptc-bath-heater", "ventilation") => {
                s.running("venting").map(Value::from)
            }
            (Self::BathHeater, "ptc-bath-heater", "heat-level") => {
                s.gear("warmwind").map(Value::from)
            }
            (Self::BathHeater, "ptc-bath-heater", "target-temperature") => {
                s.int("aim_temp").map(Value::from)
            }
            (Self::VentFan, "ceiling-fan", "fan-level") => {
                s.gear("coolwind").map(|g| (g + 1).into())
            }
            (Self::VentFan, "ceiling-fan", "vertical-swing") => {
                s.text("swing_action").map(|v| (v == "swing").into())
            }
            (Self::VentFan, "light", "brightness") => s.int("bright").map(Value::from),
            (Self::VentFan, "light", "mode") => match s.text("light_mode") {
                Some("daylight") => Some(0.into()),
                Some("nightlight") => Some(1.into()),
                _ => None,
            },
            _ => return None,
        })
    }

    /// 依目前狀態決定要送出的指令。
    ///
    /// # Errors
    /// 狀態無法判讀，或這個功能沒有已知的方法。
    pub fn write(
        self,
        vals: &[Value],
        service: &str,
        prop: &str,
        value: &Value,
    ) -> Result<Calls, &'static str> {
        const UNKNOWN: &str = "無法判讀裝置目前的狀態";
        const UNSUPPORTED: &str = "這台裝置的這個功能沒有已知的控制方法";
        let s = State { driver: self, vals };
        let on = value.as_bool();
        let num = value.as_i64();
        Ok(match (self, service, prop) {
            (_, "light", "on") => {
                let on = on.ok_or("數值不正確")?;
                vec![(
                    "set_power",
                    json!([if on { "on" } else { "off" }, "smooth", 500]),
                )]
            }
            (Self::BathHeater, "ptc-bath-heater", "blow" | "heating" | "ventilation") => {
                let mode = match prop {
                    "blow" => "coolwind",
                    "heating" => "warmwind",
                    _ => "venting",
                };
                s.switch(mode, on.ok_or("數值不正確")?).ok_or(UNKNOWN)?
            }
            (Self::BathHeater, "ptc-bath-heater", "mode") => match num {
                // 閒置：只停掉目前的模式，不影響同時運轉的換氣。
                Some(0) => {
                    let modes = s.modes().ok_or(UNKNOWN)?;
                    match modes.iter().find(|m| **m != "venting") {
                        Some(m) => s.switch(m, false).ok_or(UNKNOWN)?,
                        None => vec![],
                    }
                }
                n => {
                    let m = HEATER_MODES
                        .iter()
                        .find(|(v, _)| Some(*v) == n)
                        .ok_or(UNSUPPORTED)?;
                    s.switch(m.1, true).ok_or(UNKNOWN)?
                }
            },
            (Self::BathHeater, "ptc-bath-heater", "heat-level") => {
                let level = num
                    .filter(|n| (1..=2).contains(n))
                    .ok_or("檔位只能是 1 或 2")?;
                // 換檔指令同時會啟動暖風，所以沒在運轉時不送。
                if !s.running("warmwind").ok_or(UNKNOWN)? {
                    return Err("請先開啟暖風再調整檔位");
                }
                vec![("set_bh_mode", json!(["warmwind", level]))]
            }
            (Self::VentFan, "ceiling-fan", "on") => s
                .switch("coolwind", on.ok_or("數值不正確")?)
                .ok_or(UNKNOWN)?,
            (Self::VentFan, "ceiling-fan", "fan-level" | "vertical-swing") => {
                if !s.running("coolwind").ok_or(UNKNOWN)? {
                    return Err("請先開啟風扇");
                }
                if prop == "fan-level" {
                    let level = num
                        .filter(|n| (1..=2).contains(n))
                        .ok_or("檔位只能是 1 或 2")?;
                    vec![("set_gears_idx", json!([level - 1]))]
                } else {
                    let on = on.ok_or("數值不正確")?;
                    vec![("set_swing", json!([if on { "swing" } else { "stop" }, 0]))]
                }
            }
            (Self::VentFan, "light", "brightness" | "mode") => {
                if !s.light().ok_or(UNKNOWN)? {
                    return Err("請先開燈");
                }
                let daylight = ("set_power", json!(["on", "smooth", 0, 1]));
                if prop == "mode" {
                    return if num == Some(0) {
                        Ok(vec![daylight])
                    } else {
                        Err(UNSUPPORTED)
                    };
                }
                let level = num
                    .filter(|n| (1..=100).contains(n))
                    .ok_or("亮度需為 1–100")?;
                let bright = ("set_bright", json!([level, "smooth", 500]));
                match s.text("light_mode") {
                    // 夜燈時要先切回日光，亮度才有作用。
                    Some("nightlight") => vec![daylight, bright],
                    Some("daylight") => vec![bright],
                    _ => return Err(UNKNOWN),
                }
            }
            _ => return Err(UNSUPPORTED),
        })
    }
}

struct State<'a> {
    driver: Driver,
    /// 順序與 `Driver::fields` 相同
    vals: &'a [Value],
}

impl<'a> State<'a> {
    fn get(&self, field: &str) -> Option<&'a Value> {
        self.vals
            .get(self.driver.fields().iter().position(|f| *f == field)?)
    }

    fn text(&self, field: &str) -> Option<&'a str> {
        self.get(field)?.as_str()
    }

    /// 數字可能以字串回傳。
    fn int(&self, field: &str) -> Option<i64> {
        let v = self.get(field)?;
        v.as_i64().or_else(|| v.as_str()?.parse().ok())
    }

    fn light(&self) -> Option<bool> {
        match self.text("power")? {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        }
    }

    /// 運轉中的模式；出現不認得的字串時回傳 `None`，不冒險控制。
    fn modes(&self) -> Option<Vec<&'a str>> {
        let known: &[&str] = match self.driver {
            Driver::BathHeater => &[
                "venting",
                "coolwind",
                "warmwind",
                "fastdefog",
                "defog",
                "fastwarm",
                "drying",
            ],
            Driver::VentFan => &["coolwind"],
        };
        let text = self.text("bh_mode")?;
        if text == "bh_off" {
            return Some(vec![]);
        }
        let modes: Vec<_> = text.split('|').collect();
        modes.iter().all(|m| known.contains(m)).then_some(modes)
    }

    /// 是否運轉只看 `bh_mode`；停止後 `gears` 仍可能保留舊值。
    fn running(&self, mode: &str) -> Option<bool> {
        Some(self.modes()?.contains(&mode))
    }

    fn gear(&self, mode: &str) -> Option<i64> {
        let g = self.int("gears")?;
        Some(match (self.driver, mode) {
            (Driver::VentFan, _) => g,
            // 三位數：百位暖風、十位涼風、個位換氣
            (_, "warmwind") => g / 100 % 10,
            (_, "coolwind") => g / 10 % 10,
            (_, "venting") => g % 10,
            _ => 0,
        })
    }

    fn switch(&self, mode: &str, on: bool) -> Option<Calls> {
        let modes = self.modes()?;
        // 已經是目標狀態就不送：多送一次 bh_off 會把其他模式一起關掉。
        if modes.contains(&mode) == on {
            return Some(vec![]);
        }
        let params = if on {
            // 沿用上次的檔位，無效時用最低檔。
            let valid: &[i64] = match (self.driver, mode) {
                (Driver::VentFan, _) => &[0, 1],
                (_, "warmwind") => &[1, 2],
                (_, "coolwind" | "venting") => &[1, 3],
                _ => &[0],
            };
            let gear = self
                .gear(mode)
                .filter(|g| valid.contains(g))
                .unwrap_or(valid[0]);
            json!([mode, gear])
        } else {
            let off = match (modes.len(), mode) {
                (1, _) => "bh_off",
                (_, "venting") => "ventingoff",
                _ => "windoff",
            };
            json!([off, 0])
        };
        Some(vec![("set_bh_mode", params)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bath(mode: &str, gears: Value) -> Vec<Value> {
        vec![
            json!("off"),
            json!(mode),
            json!(30),
            json!(0),
            json!(0),
            json!(0),
            gears,
            json!(38),
        ]
    }

    fn fan(power: &str, mode: &str, light: &str) -> Vec<Value> {
        vec![
            json!(power),
            json!(mode),
            json!("1"),
            json!("stop"),
            json!(90),
            json!(50),
            json!(light),
        ]
    }

    #[test]
    fn bath_heater_reads() {
        let read = |mode, gears, prop| {
            Driver::BathHeater
                .read(&bath(mode, gears), "ptc-bath-heater", prop)
                .unwrap()
        };
        // power=off 是燈關著，與暖風無關。
        assert_eq!(
            read("warmwind|venting", json!(203), "heating"),
            Some(json!(true))
        );
        assert_eq!(
            read("venting|warmwind", json!(203), "heating"),
            Some(json!(true))
        );
        assert_eq!(
            read("warmwind|venting", json!("203"), "heat-level"),
            Some(json!(2))
        );
        // 停止後 gears 仍有值，不可當成運轉中。
        assert_eq!(read("bh_off", json!(111), "heating"), Some(json!(false)));
        for (mode, v) in [
            ("bh_off", 0),
            ("venting", 0),
            ("drying|venting", 1),
            ("fastwarm", 4),
            ("coolwind", 5),
        ] {
            assert_eq!(read(mode, json!(0), "mode"), Some(json!(v)), "{mode}");
        }
        assert_eq!(read("mystery", json!(0), "heating"), None);
        assert_eq!(
            read("bh_off", json!(0), "target-temperature"),
            Some(json!(38))
        );
        assert_eq!(
            Driver::BathHeater.read(&bath("bh_off", json!(0)), "fan-control", "fan-level"),
            None
        );
    }

    #[test]
    fn bath_heater_writes() {
        let write = |mode, gears: i64, prop, v: Value| {
            Driver::BathHeater.write(&bath(mode, json!(gears)), "ptc-bath-heater", prop, &v)
        };
        let bh = |m: &str, g: i64| Ok(vec![("set_bh_mode", json!([m, g]))]);
        assert_eq!(
            write("bh_off", 0, "heating", json!(true)),
            bh("warmwind", 1)
        );
        assert_eq!(
            write("venting", 203, "heating", json!(true)),
            bh("warmwind", 2)
        );
        assert_eq!(write("bh_off", 32, "blow", json!(true)), bh("coolwind", 3));
        // 關閉指令取決於是否還有別的模式在運轉。
        assert_eq!(
            write("warmwind", 100, "heating", json!(false)),
            bh("bh_off", 0)
        );
        assert_eq!(
            write("warmwind|venting", 101, "heating", json!(false)),
            bh("windoff", 0)
        );
        assert_eq!(
            write("warmwind|venting", 101, "ventilation", json!(false)),
            bh("ventingoff", 0)
        );
        // 本來就沒開：不可送 bh_off 誤關暖風。
        assert_eq!(
            write("warmwind", 100, "ventilation", json!(false)),
            Ok(vec![])
        );
        assert_eq!(write("venting", 1, "mode", json!(0)), Ok(vec![]));
        assert_eq!(
            write("drying|venting", 1, "mode", json!(0)),
            bh("windoff", 0)
        );
        assert_eq!(write("bh_off", 0, "mode", json!(3)), bh("fastdefog", 0));
        // 換檔不可意外啟動暖風。
        assert!(write("bh_off", 200, "heat-level", json!(2)).is_err());
        assert_eq!(
            write("warmwind", 100, "heat-level", json!(2)),
            bh("warmwind", 2)
        );
        assert!(write("mystery", 0, "heating", json!(false)).is_err());
        assert!(write("bh_off", 0, "target-temperature", json!(30)).is_err());
        assert!(write("bh_off", 0, "mode", json!(5)).is_err());
    }

    #[test]
    fn vent_fan() {
        let d = Driver::VentFan;
        let running = fan("on", "coolwind", "nightlight");
        assert_eq!(
            d.read(&running, "ceiling-fan", "fan-level"),
            Some(Some(json!(2)))
        );
        assert_eq!(
            d.read(&running, "ceiling-fan", "vertical-swing"),
            Some(Some(json!(false)))
        );
        assert_eq!(d.read(&running, "light", "mode"), Some(Some(json!(1))));
        let stopped = fan("on", "bh_off", "daylight");
        // 燈開著不代表風扇開著。
        assert_eq!(
            d.read(&stopped, "ceiling-fan", "on"),
            Some(Some(json!(false)))
        );

        let w = |s: &[Value], svc, p, v: Value| d.write(s, svc, p, &v);
        let one = |m, p| Ok(vec![(m, p)]);
        assert_eq!(
            w(&stopped, "ceiling-fan", "on", json!(true)),
            one("set_bh_mode", json!(["coolwind", 1]))
        );
        assert_eq!(
            w(&running, "ceiling-fan", "on", json!(false)),
            one("set_bh_mode", json!(["bh_off", 0]))
        );
        assert_eq!(
            w(&running, "ceiling-fan", "fan-level", json!(1)),
            one("set_gears_idx", json!([0]))
        );
        assert!(w(&stopped, "ceiling-fan", "fan-level", json!(1)).is_err());
        assert_eq!(
            w(&running, "ceiling-fan", "vertical-swing", json!(true)),
            one("set_swing", json!(["swing", 0]))
        );
        assert_eq!(
            w(&running, "light", "brightness", json!(30)),
            Ok(vec![
                ("set_power", json!(["on", "smooth", 0, 1])),
                ("set_bright", json!([30, "smooth", 500]))
            ])
        );
        assert_eq!(
            w(&stopped, "light", "brightness", json!(30)),
            one("set_bright", json!([30, "smooth", 500]))
        );
        assert!(
            w(
                &fan("off", "bh_off", "daylight"),
                "light",
                "brightness",
                json!(30)
            )
            .is_err()
        );
        assert!(w(&stopped, "light", "mode", json!(1)).is_err());
        assert_eq!(
            w(&stopped, "light", "on", json!(false)),
            one("set_power", json!(["off", "smooth", 500]))
        );
    }
}
