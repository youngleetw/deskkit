//! 小工具 `com.deskkit.home`：家庭裝置與場景。
//!
//! 裝置由宿主經區域網路讀取與控制：小工具只收到名稱、狀態與控制項，拿不到位址與金鑰。
//! 按下之後畫面維持原來的值並標示等待，宿主確認了才改變。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod json;
mod model;
mod overview;
mod scenes;
mod single;
#[cfg(test)]
mod tests;
mod view;

use std::fmt::Write as _;

use deskkit_sdk::time::{HOST_TZ_CONFIG_KEY, config_pairs};
use deskkit_sdk::{FlatUiNode, FrameContext, UiNode, Widget, host_open_uri};

use model::{ControlKind, Device, Home, Link, Pending, STATE_KEY, Status, Waiting};
use view::View;

/// 套件識別碼。
pub const PACKAGE_ID: &str = "com.deskkit.home";

/// 風格。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Style {
    /// 一格一台裝置
    #[default]
    Overview,
    /// 一台裝置與它的控制項
    Device,
    /// 場景
    Scenes,
}

/// 家庭小工具。
#[derive(Debug, Default)]
pub struct HomeWidget {
    style: Style,
    /// 單一裝置風格指定的裝置；空字串為自動
    chosen: String,
    offset_min: i32,
    /// 上一次的狀態原文：沒有改變時不重新解析
    raw: String,
    home: Option<Home>,
    waiting: Waiting,
    page: usize,
    refreshing: bool,
}

/// 查詢字串的一個值。
fn encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// 請宿主執行一個家庭動作。
fn send(verb: &str, query: &[(&str, &str)]) -> bool {
    let mut uri = format!("deskkit-action://home/{verb}");
    for (at, (key, value)) in query.iter().enumerate() {
        let mark = if at == 0 { '?' } else { '&' };
        let _ = write!(uri, "{mark}{key}={}", encoded(value));
    }
    host_open_uri(&uri).is_ok()
}

impl HomeWidget {
    fn read(&mut self, config: &str) {
        for (key, value) in config_pairs(config) {
            match key {
                "style" => {
                    let style = match value {
                        "device" => Style::Device,
                        "scenes" => Style::Scenes,
                        _ => Style::Overview,
                    };
                    if style != self.style {
                        self.page = 0;
                    }
                    self.style = style;
                }
                "device" => self.chosen = value.to_string(),
                HOST_TZ_CONFIG_KEY => self.offset_min = value.parse().unwrap_or(0),
                STATE_KEY => self.apply(value),
                _ => {}
            }
        }
    }

    /// 套用宿主的狀態；讀不懂的內容不採用，畫面維持上一份。
    fn apply(&mut self, raw: &str) {
        if raw == self.raw {
            return;
        }
        if raw.is_empty() {
            self.home = None;
            self.waiting = Waiting::default();
        } else if let Some(home) = Home::parse(raw) {
            self.waiting.settle(&home);
            self.home = Some(home);
        } else {
            return;
        }
        self.refreshing = false;
        raw.clone_into(&mut self.raw);
    }

    /// 單一裝置風格顯示的裝置：指定的那一台；沒有指定時是第一台可以操作的。
    fn device(&self) -> Option<&Device> {
        let home = self.home.as_ref()?;
        if !self.chosen.is_empty() && self.chosen != "auto" {
            return home.device(&self.chosen);
        }
        let usable = home.devices.iter().find(|d| !d.is_sensor());
        usable.or_else(|| home.devices.first())
    }

    fn is_offline(&self) -> bool {
        self.home
            .as_ref()
            .is_none_or(|h| h.status == Status::NetworkOff)
    }

    /// 送出一個控制項的新值，並記下等待中的變更。
    fn set(&mut self, at: usize, make: impl Fn(&ControlKind) -> Option<Change>) -> bool {
        if self.is_offline() {
            return false;
        }
        let Some((id, key, change)) = self.device().and_then(|device| {
            let control = device.controls().get(at)?;
            let change = make(&control.kind)?;
            (device.link == Link::Online).then(|| (device.id.clone(), control.key.clone(), change))
        }) else {
            return false;
        };
        let fresh = self.waiting.add(Pending {
            device: id.clone(),
            key: Some(key.clone()),
            sent: change.sent.clone(),
            target: change.target,
            ratio: change.ratio,
        });
        fresh
            && send(
                "set",
                &[("id", &id), ("key", &key), ("value", &change.sent)],
            )
    }

    fn power(&mut self, id: &str) -> bool {
        if self.is_offline() {
            return false;
        }
        let Some(device) = self.home.as_ref().and_then(|h| h.device(id)) else {
            return false;
        };
        let ready = device.link == Link::Online && !device.busy && !self.waiting.has(id);
        let Some(on) = device.on.filter(|_| ready) else {
            return false;
        };
        self.waiting.add(Pending {
            device: id.to_string(),
            key: None,
            sent: (!on).to_string(),
            target: String::new(),
            ratio: None,
        });
        send("power", &[("id", id), ("on", if on { "0" } else { "1" })])
    }

    fn run(&mut self, at: usize) -> bool {
        if self.is_offline() {
            return false;
        }
        let Some((id, key)) = self.device().and_then(|device| {
            let control = device.controls().get(at)?;
            let ready =
                device.link == Link::Online && !device.busy && !self.waiting.has(&device.id);
            (ready && control.kind == ControlKind::Action)
                .then(|| (device.id.clone(), control.key.clone()))
        }) else {
            return false;
        };
        self.waiting.add(Pending {
            device: id.clone(),
            key: Some(key.clone()),
            sent: String::new(),
            target: String::new(),
            ratio: None,
        });
        send("run", &[("id", &id), ("key", &key)])
    }

    /// 單一裝置的控制項：`range_<n>`（色溫為 `warmth_<n>`）、`choice_<n>_<選項>`、`toggle_<n>` 與 `run_<n>`。
    fn control(&mut self, action: &str, payload: Option<&str>) -> bool {
        let mut parts = action.split('_');
        let verb = parts.next().unwrap_or_default();
        let mut index = || parts.next()?.parse::<usize>().ok();
        let Some(at) = index() else {
            return false;
        };
        let option = index();
        match verb {
            "range" | "warmth" => {
                let Some(ratio) = dragged(payload) else {
                    return false;
                };
                self.set(at, |kind| {
                    let ControlKind::Range(range) = kind else {
                        return None;
                    };
                    let value = range.at(ratio);
                    Some(Change {
                        sent: format!("{value}"),
                        target: range.text(value),
                        ratio: Some(range.ratio(value)),
                    })
                })
            }
            "choice" => self.set(at, |kind| {
                let ControlKind::Choice { value, options } = kind else {
                    return None;
                };
                let (sent, target) = options.get(option?)?;
                (value.as_ref() != Some(sent)).then(|| Change {
                    sent: sent.clone(),
                    target: target.clone(),
                    ratio: None,
                })
            }),
            "toggle" => self.set(at, |kind| match kind {
                ControlKind::Toggle(on) => Some(Change {
                    sent: (*on != Some(true)).to_string(),
                    target: String::new(),
                    ratio: None,
                }),
                _ => None,
            }),
            "run" => self.run(at),
            _ => false,
        }
    }

    fn run_scene(&mut self, id: &str) -> bool {
        let known = self
            .home
            .as_ref()
            .is_some_and(|h| h.scenes.iter().any(|s| s.id == id));
        if self.is_offline() || !known || self.waiting.scene.is_some() {
            return false;
        }
        self.waiting.scene = Some(id.to_string());
        send("scene", &[("id", id)])
    }

    fn tree(&self, ctx: &FrameContext) -> UiNode {
        let add = || view::empty(ctx.size, "home", "還沒有加入裝置", "manage", "加入裝置");
        let Some(home) = self.home.as_ref() else {
            return add();
        };
        if home.devices.is_empty() && home.status == Status::Scanning {
            return view::empty(ctx.size, "home", "尋找裝置中…", "manage", "加入裝置");
        }
        if home.status == Status::NoDevices || (home.devices.is_empty() && home.scenes.is_empty()) {
            return add();
        }
        let shown = View {
            size: ctx.size,
            home,
            waiting: &self.waiting,
            page: self.page,
            refreshing: self.refreshing,
            now_ms: ctx.timestamp_ms,
            offset_min: self.offset_min,
        };
        match self.style {
            Style::Overview if home.devices.is_empty() => {
                view::empty(ctx.size, "home", "沒有要顯示的裝置", "manage", "選擇裝置")
            }
            Style::Overview => overview::build(&shown),
            Style::Device => match self.device() {
                Some(device) => single::build(&shown, device),
                None => view::empty(ctx.size, "device", "選擇要顯示的裝置", "manage", "選擇裝置"),
            },
            Style::Scenes if home.scenes.is_empty() => {
                view::empty(ctx.size, "scene", "還沒有場景", "manage", "建立場景")
            }
            Style::Scenes => scenes::build(&shown),
        }
    }
}

/// 要送出的新值。
struct Change {
    sent: String,
    target: String,
    ratio: Option<f32>,
}

/// 拖曳載荷 `pos:<x>:<y>` 的水平位置。
fn dragged(payload: Option<&str>) -> Option<f32> {
    let (x, _) = payload?.strip_prefix("pos:")?.split_once(':')?;
    x.parse::<f32>().ok().filter(|x| x.is_finite())
}

impl Widget for HomeWidget {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.read(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.read(config);
        Ok(())
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        self.tree(ctx)
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        view::flatten(&self.tree(ctx), self.home.as_ref())
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        self.on_action_with_payload(action_id, None)
    }

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        if let Some((verb, id)) = action_id.split_once(':') {
            return match verb {
                "power" => self.power(id),
                "scene" => self.run_scene(id),
                "page" => {
                    self.page = id.parse().unwrap_or(0);
                    true
                }
                "manage" => {
                    send("manage", &[("id", id)]);
                    false
                }
                _ => false,
            };
        }
        match action_id {
            "refresh" => {
                if self.refreshing || self.home.is_none() {
                    return false;
                }
                self.refreshing = send("refresh", &[]);
            }
            "manage" => {
                send("manage", &[]);
                return false;
            }
            _ => return self.control(action_id, payload),
        }
        true
    }
}

deskkit_sdk::export_widget!(HomeWidget);
