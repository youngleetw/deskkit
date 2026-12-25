//! 家庭小工具（`home.control` 權限）的宿主端：引擎的生命週期、卡片的狀態與動作，以及管理中心的家庭頁。
//!
//! - **沒有家庭卡片就沒有成本**：桌面上沒有家庭卡片、管理中心也沒有開著家庭頁時，沒有執行緒、通訊端與計時器。
//! - **沒有安裝就什麼都沒有**：套件不在時不會有家庭卡片，管理中心的查詢也一律不理會（[`query`]）；
//!   已經存下的裝置與加密的 Token 在這裡不讀取也不修改。解除安裝時先結束引擎（[`uninstalled`]），
//!   復原時限過了才由 `own_data` 刪除。
//! - **沒有人看就不連線**：卡片全部被蓋住、隱藏、鎖定或睡眠時停止輪詢（[`set_paused`]、[`step`]）。
//!   引擎在內容改變時叫醒主迴圈，主迴圈沒有自己的到期時間。
//! - **只有使用者能操作**：動作只從 `execute_host_actions` 進來（已確認權限與使用者點擊），而且只接受內建套件。
//!   版面檔與設定裡只有「不顯示哪些」與「顯示哪一台」的隨機編號，不能加入裝置，也不能觸發動作。
//! - Token、位址與裝置原本的編號只在 `deskkit-home` 與管理中心之間，不進入卡片的狀態與日誌。

#![forbid(unsafe_code)]

pub mod preview;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use deskkit_common::host_actions::PERM_HOME_CONTROL;
use deskkit_common::host_options::{HostOptionList, home_devices};
use deskkit_common::package::PackageSource;
use deskkit_desktop::{WindowsDpapiCipher, current_thread_id, lan_networks, wake_thread};
use deskkit_home::discovery::Lan;
use deskkit_home::engine::{Act, Edit, Engine, Manage, Pace, ScanState, Setup, TaskState};
use deskkit_home::state::{CardChoice, DeviceView, Link, Snapshot};
use deskkit_home::{Reach, Token, addr, spec};
use deskkit_render::{
    ManagerHomeCommand, ManagerHomeDevice, ManagerHomeFound, ManagerHomeScan, ManagerHomeScene,
    ManagerHomeState, ManagerHomeTask, ManagerHomeView,
};

use crate::ActiveWidget;

/// 家庭小工具的套件。
pub const PACKAGE: &str = "com.deskkit.home";
/// 傳給小工具的狀態鍵。
const STATE_KEY: &str = "home_state";
/// 這張卡片不顯示的裝置與場景（只有宿主使用）。
const HIDDEN_KEY: &str = "home_hidden";
/// 「單一裝置」樣式顯示哪一台。
const DEVICE_KEY: &str = "device";

/// 一張卡片目前的狀態行，以及它是由什麼產生的。
struct Line {
    revision: u64,
    hidden: String,
    device: String,
    text: String,
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)] // 互不相關的狀態
struct Host {
    engine: Option<Engine>,
    lines: HashMap<String, Line>,
    /// 最近一次告訴引擎的 [`Self::watching`]
    watched: bool,
    /// 桌面上有家庭卡片
    has_cards: bool,
    /// 至少一張家庭卡片看得到
    visible: bool,
    /// 桌面暫停（隱藏、全螢幕…）
    paused: bool,
    /// 鎖定或睡眠：管理中心開著也不連線
    asleep: bool,
    /// 管理中心正顯示家庭頁
    managing: bool,
    /// 卡片要求開啟設定頁的實例
    page: Option<String>,
}

thread_local! {
    /// 主執行緒專用。
    static HOST: RefCell<Host> = RefCell::new(Host::default());
}

/// 是可以控制家庭裝置的小工具（內建套件）。
fn is_home(widget: &ActiveWidget) -> bool {
    widget.pkg.source == PackageSource::Bundled
        && widget.package_id() == PACKAGE
        && widget
            .pkg
            .manifest
            .permissions
            .host_actions
            .iter()
            .any(|p| p == PERM_HOME_CONTROL)
}

/// 處理 `home/*` 宿主動作；不是家庭動作時回傳 `false`。
///
/// 只能在 `execute_host_actions` 完成權限與觸發條件（使用者點擊）檢查後呼叫。
pub fn handle(widget: &ActiveWidget, action_path: &str) -> bool {
    let Some(action) = action_path.trim().strip_prefix("home/") else {
        return false;
    };
    if !is_home(widget) {
        tracing::warn!(
            widget_id = widget.id(),
            "home.control 目前只開放給內建的家庭小工具，已拒絕"
        );
        return true;
    }
    HOST.with_borrow_mut(|host| {
        if action.split('?').next() == Some("manage") {
            host.page = Some(widget.id().to_string());
            return;
        }
        // 看不懂的也交給引擎：卡片在等結果，一定要有新的狀態
        let act = parse_act(action).unwrap_or(Act::Unknown);
        let accepted = host.engine.as_ref().is_some_and(|engine| engine.act(act));
        if !accepted {
            tracing::warn!(widget_id = widget.id(), "家庭動作沒有執行");
        }
    });
    wake_thread(current_thread_id());
    true
}

/// `set?id=…&key=…&value=…` → 引擎的操作；不認得時為 `None`。
fn parse_act(action: &str) -> Option<Act> {
    let (verb, query) = action.split_once('?').unwrap_or((action, ""));
    let arg = |name: &str| {
        let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        let (_, value) = pairs.find(|(key, _)| *key == name)?;
        decode(value).filter(|v| v.len() <= 64)
    };
    Some(match verb {
        "refresh" => Act::Refresh,
        "power" => Act::Power {
            id: arg("id")?,
            on: match arg("on")?.as_str() {
                "1" => true,
                "0" => false,
                _ => return None,
            },
        },
        "set" => Act::Set {
            id: arg("id")?,
            key: arg("key")?,
            value: arg("value")?,
        },
        "run" => Act::Run {
            id: arg("id")?,
            key: arg("key")?,
        },
        "scene" => Act::Scene { id: arg("id")? },
        _ => return None,
    })
}

/// 百分號編碼；不合規則或不是 UTF-8 時為 `None`。
fn decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let mut digit = || char::from(bytes.next()?).to_digit(16);
            let value = digit()? * 16 + digit()?;
            out.push(u8::try_from(value).ok()?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

/// 桌面暫停或恢復（隱藏、全螢幕、鎖定、睡眠）：立即停止或恢復輪詢。
pub fn set_paused(paused: bool, asleep: bool) {
    HOST.with_borrow_mut(|host| {
        host.paused = paused;
        host.asleep = asleep;
        host.settle();
    });
}

/// 主迴圈每一輪呼叫（桌面未暫停時）：需要時建立或結束引擎，並把新的狀態送給卡片。
pub fn step(widgets: &mut [ActiveWidget], configs_dir: &Path) {
    HOST.with_borrow_mut(|host| {
        host.has_cards = widgets.iter().any(is_home);
        if !host.has_cards && host.engine.is_none() {
            return;
        }
        host.visible = widgets
            .iter()
            .any(|w| is_home(w) && !w.covered && !w.behind.hidden());
        if host.has_cards {
            host.start(configs_dir);
        }
        host.settle();
        let Some(engine) = &host.engine else {
            return;
        };
        // 清單還沒讀好：不要先說沒有裝置
        if !engine.manage().loaded {
            return;
        }
        // 先記版本再取內容：之間又改變時下一輪會再送一次
        let revision = engine.revision();
        let snapshot = engine.snapshot();
        for widget in widgets.iter_mut().filter(|w| is_home(w)) {
            let value = |key: &str| widget.config_values.get(key).map_or("", String::as_str);
            let hidden = value(HIDDEN_KEY);
            // 其他樣式不受「顯示哪一台」影響
            let device = match value("style") {
                "device" => value(DEVICE_KEY),
                _ => "",
            };
            let current = host.lines.get(widget.id()).filter(|line| {
                line.revision == revision && line.hidden == hidden && line.device == device
            });
            if current.is_none() {
                let state = snapshot.card_json(&CardChoice::new(hidden, device));
                let line = Line {
                    revision,
                    hidden: hidden.to_string(),
                    device: device.to_string(),
                    text: format!("{STATE_KEY}={state}"),
                };
                host.lines.insert(widget.id().to_string(), line);
            }
            // 內容相同時不會呼叫小工具；重新載入過的卡片會在這裡補上
            let Some(line) = host.lines.get(widget.id()) else {
                continue;
            };
            if widget.sandbox.push_host_state(&line.text).unwrap_or(false) {
                widget.dirty = true;
            }
        }
        host.lines
            .retain(|key, _| widgets.iter().any(|w| w.id() == key));
    });
}

/// 卡片要求開啟設定頁的實例。
pub fn take_page() -> Option<String> {
    HOST.with_borrow_mut(|host| host.page.take())
}

/// 管理中心關閉。
pub fn manager_closed() {
    HOST.with_borrow_mut(|host| {
        host.managing = false;
        host.settle();
    });
}

/// 小工具已解除安裝：立即結束引擎，不等下一輪；桌面暫停時也一樣。復原後由 [`step`] 重新開始。
pub fn uninstalled() {
    HOST.with_borrow_mut(|host| {
        host.has_cards = false;
        host.visible = false;
        host.managing = false;
        host.page = None;
        host.settle();
    });
}

/// 「單一裝置」可以選擇的裝置；引擎沒有執行時為 `None`。
pub fn options() -> Option<HostOptionList> {
    HOST.with_borrow(|host| Some(device_options(&host.engine.as_ref()?.snapshot())))
}

fn device_options(snapshot: &Snapshot) -> HostOptionList {
    let devices = snapshot.devices.iter();
    home_devices(devices.map(|d| (d.id.as_str(), d.name.as_str(), d.room.as_str())))
}

/// 管理中心查詢家庭頁；`seen` 為 `None` 表示這一頁沒有顯示。沒有安裝家庭小工具時一律當作沒有顯示。
#[allow(clippy::option_option)] // 外層：這一頁有沒有顯示；內層：看過的版本
pub fn query(
    installed: bool,
    seen: Option<Option<u64>>,
    configs_dir: &Path,
) -> Option<(u64, ManagerHomeView)> {
    let seen = seen.filter(|_| installed);
    HOST.with_borrow_mut(|host| {
        host.managing = seen.is_some();
        if host.managing {
            host.start(configs_dir);
        }
        host.settle();
        let engine = host.engine.as_ref()?;
        let revision = engine.revision();
        if seen? == Some(revision) {
            return None;
        }
        Some((revision, manager_view(&engine.snapshot(), &engine.manage())))
    })
}

/// 管理中心的操作；不能接受時回傳要顯示的原因。
pub fn command(command: ManagerHomeCommand) -> Option<String> {
    let edit = match edit_of(command) {
        Ok(edit) => edit,
        Err(reason) => return Some(reason),
    };
    HOST.with_borrow(|host| {
        let accepted = host.engine.as_ref().is_some_and(|engine| engine.edit(edit));
        (!accepted).then(|| "現在太忙，請稍候再試".to_string())
    })
}

fn edit_of(command: ManagerHomeCommand) -> Result<Edit, String> {
    Ok(match command {
        ManagerHomeCommand::Scan => Edit::Scan,
        ManagerHomeCommand::Dismiss => Edit::Dismiss,
        ManagerHomeCommand::Add {
            addr: address,
            token,
            name,
            room,
        } => Edit::Add {
            addr: addr::parse_lan(&address).map_err(str::to_string)?,
            token: Token::from_hex(token.0.trim())
                .ok_or("Token 應該是 32 個 0–9、a–f 的字元".to_string())?,
            name,
            room,
        },
        ManagerHomeCommand::Rename { id, name } => Edit::Describe {
            id,
            name: Some(name),
            room: None,
        },
        ManagerHomeCommand::Room { id, room } => Edit::Describe {
            id,
            name: None,
            room: Some(room),
        },
        ManagerHomeCommand::Remove(id) => Edit::Remove(id),
        ManagerHomeCommand::FetchSpec(id) => Edit::FetchSpec(id),
        ManagerHomeCommand::SaveScene { name, devices } => Edit::SaveScene { name, devices },
        ManagerHomeCommand::RenameScene { id, name } => Edit::RenameScene { id, name },
        ManagerHomeCommand::RemoveScene(id) => Edit::RemoveScene(id),
    })
}

fn state_of(device: &DeviceView) -> ManagerHomeState {
    match (device.link, device.on) {
        (Link::Checking, _) => ManagerHomeState::Checking,
        (Link::Offline, _) => ManagerHomeState::Offline,
        (Link::TokenInvalid, _) => ManagerHomeState::TokenInvalid,
        (Link::Online, _) if device.unsupported => ManagerHomeState::Unsupported,
        (Link::Online, Some(true)) => ManagerHomeState::On,
        (Link::Online, Some(false)) => ManagerHomeState::Off,
        (Link::Online, None) => ManagerHomeState::Online,
    }
}

fn manager_view(snapshot: &Snapshot, manage: &Manage) -> ManagerHomeView {
    ManagerHomeView {
        loaded: manage.loaded,
        devices: snapshot
            .devices
            .iter()
            .map(|d| {
                let detail = manage.details.iter().find(|x| x.id == d.id);
                ManagerHomeDevice {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    room: d.room.clone(),
                    kind: d.kind,
                    state: state_of(d),
                    addr: detail.map(|x| x.addr.clone()).unwrap_or_default(),
                    model: detail.map(|x| x.model.clone()).unwrap_or_default(),
                    can_fetch: d.basic && detail.is_some_and(|x| !x.model.is_empty()),
                }
            })
            .collect(),
        scenes: snapshot
            .scenes
            .iter()
            .map(|s| ManagerHomeScene {
                id: s.id.clone(),
                name: s.name.clone(),
                icon: s.icon,
            })
            .collect(),
        scan: match &manage.scan {
            ScanState::Idle => ManagerHomeScan::Idle,
            ScanState::Running => ManagerHomeScan::Running,
            ScanState::Done(found) => ManagerHomeScan::Done(
                found
                    .iter()
                    .map(|f| ManagerHomeFound {
                        addr: f.addr.clone(),
                        known: f.known.clone(),
                    })
                    .collect(),
            ),
            ScanState::Failed(reason) => ManagerHomeScan::Failed(reason.clone()),
        },
        task: match &manage.task {
            TaskState::Idle => ManagerHomeTask::Idle,
            TaskState::Adding => ManagerHomeTask::Busy("正在連線…".to_string()),
            TaskState::Fetching(_) => ManagerHomeTask::Busy("正在取得完整功能…".to_string()),
            TaskState::Done(text) => ManagerHomeTask::Done(text.clone()),
            TaskState::Failed(reason) => ManagerHomeTask::Failed(reason.clone()),
        },
        finished: manage.finished,
    }
}

fn networks() -> Vec<Lan> {
    let found = lan_networks().into_iter();
    found.map(|(local, prefix)| Lan { local, prefix }).collect()
}

/// 只連到規格庫；使用者同意之後才會由引擎呼叫。
fn fetch_spec(path: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let url = format!("https://{}{path}", spec::SPEC_HOST);
    deskkit_connect::http::download_https_bytes(&url, max_bytes)
        .map_err(|_| format!("無法從 {} 取得資料，請稍後再試", spec::SPEC_HOST))
}

fn setup(dir: PathBuf) -> Setup {
    let main_thread = current_thread_id();
    Setup {
        dir,
        reach: Reach::Lan,
        cipher: Arc::new(WindowsDpapiCipher),
        lans: Arc::new(networks),
        fetch: Arc::new(fetch_spec),
        changed: Arc::new(move || {
            wake_thread(main_thread);
        }),
        pace: Pace::default(),
    }
}

impl Host {
    fn start(&mut self, configs_dir: &Path) {
        if self.engine.is_some() {
            return;
        }
        let Some(data_dir) = configs_dir.parent() else {
            return;
        };
        match Engine::start(setup(data_dir.join("home"))) {
            Ok(engine) => {
                self.lines.clear();
                self.watched = false;
                self.engine = Some(engine);
            }
            Err(e) => tracing::warn!(error = %e, "無法啟動家庭小工具的背景工作"),
        }
    }

    const fn watching(&self) -> bool {
        !self.asleep && (self.managing || (self.has_cards && self.visible && !self.paused))
    }

    /// 沒有卡片也沒有家庭頁：結束引擎；否則依有沒有人在看決定要不要輪詢。
    fn settle(&mut self) {
        if !self.has_cards && !self.managing {
            self.engine = None;
            self.lines.clear();
            return;
        }
        let watching = self.watching();
        if let Some(engine) = self.engine.as_ref().filter(|_| self.watched != watching) {
            engine.watch(watching);
            self.watched = watching;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_render::HomeToken;

    #[test]
    fn card_actions_are_parsed_strictly() {
        let id = "00000000000000aa".to_string();
        assert_eq!(
            parse_act("set?id=00000000000000aa&key=2.2&value=1%30"),
            Some(Act::Set {
                id: id.clone(),
                key: "2.2".to_string(),
                value: "10".to_string()
            })
        );
        assert_eq!(
            parse_act("power?id=00000000000000aa&on=1"),
            Some(Act::Power { id, on: true })
        );
        assert_eq!(parse_act("refresh"), Some(Act::Refresh));
        for bad in [
            "",
            "power?id=x",
            "power?id=x&on=yes",
            "set?id=x&key=2.2",
            "set?id=%F&key=2.2&value=1",
            "set?id=%FF&key=2.2&value=1",
            "add?addr=192.168.1.2",
            "scan",
        ] {
            assert_eq!(parse_act(bad), None, "{bad}");
        }
        let long = format!("scene?id={}", "a".repeat(65));
        assert_eq!(parse_act(&long), None);
    }

    #[test]
    fn only_home_addresses_and_whole_tokens_are_accepted() {
        let add = |address: &str, token: &str| {
            edit_of(ManagerHomeCommand::Add {
                addr: address.to_string(),
                token: HomeToken(token.to_string()),
                name: String::new(),
                room: String::new(),
            })
        };
        let token = "00112233445566778899aabbccddeeff";
        assert!(add("192.168.1.20", token).is_ok());
        for address in [
            "8.8.8.8",
            "127.0.0.1",
            "miot-spec.org",
            "192.168.1.20:80",
            "",
        ] {
            assert!(add(address, token).is_err(), "{address}");
        }
        assert!(add("192.168.1.20", "0011").is_err());
    }

    /// 「裝置」下拉選單列出每一台：值是本機編號，附上房間。
    #[test]
    fn the_device_menu_lists_every_device() {
        let device = |id: &str, name: &str, room: &str| DeviceView {
            id: id.to_string(),
            name: name.to_string(),
            room: room.to_string(),
            kind: "light",
            link: Link::Offline,
            on: None,
            busy: false,
            ask: false,
            error: String::new(),
            seen: 0,
            controls: Vec::new(),
            basic: false,
            unsupported: false,
        };
        let snapshot = Snapshot {
            devices: vec![
                device("00000000000000aa", "落地燈", "客廳"),
                device("00000000000000bb", "插座", ""),
            ],
            ..Snapshot::default()
        };
        let list = device_options(&snapshot);
        assert_eq!(list.source, "home.devices");
        let shown: Vec<_> = list
            .options
            .iter()
            .map(|o| (o.value.as_str(), o.label.as_str()))
            .collect();
        assert_eq!(
            shown,
            [("00000000000000aa", "落地燈"), ("00000000000000bb", "插座")]
        );
        assert_eq!(list.options[0].extra.detail, "客廳");
    }

    #[test]
    fn nothing_runs_without_a_card_or_an_open_page() {
        let mut host = Host::default();
        assert!(!host.watching());
        host.has_cards = true;
        host.visible = true;
        assert!(host.watching());
        host.paused = true;
        assert!(!host.watching());
        host.managing = true;
        assert!(host.watching(), "隱藏桌面時仍可以在管理中心設定");
        host.asleep = true;
        assert!(!host.watching());
        HOST.with_borrow(|host| assert!(host.engine.is_none()));
        assert_eq!(options(), None);
    }

    /// 沒有安裝家庭小工具：任何入口都不建立引擎（沒有引擎就沒有執行緒、通訊端、計時與連線），
    /// 已經存下的檔案一個位元組都不動。
    #[test]
    fn without_the_package_nothing_starts_and_stored_devices_stay_untouched() {
        let running = || HOST.with_borrow(|host| host.engine.is_some());
        let root = std::env::temp_dir().join(format!("deskkit-home-absent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (configs, home) = (root.join("configs"), root.join("home"));
        std::fs::create_dir_all(&configs).expect("configs");
        std::fs::create_dir_all(&home).expect("home");
        let stored = home.join("home.json");
        std::fs::write(&stored, b"stored before the package was removed").expect("write");

        for paused in [true, false] {
            set_paused(paused, false);
            step(&mut [], &configs);
            for seen in [None, Some(None), Some(Some(0))] {
                assert!(query(false, seen, &configs).is_none());
            }
            for refused in [
                ManagerHomeCommand::Scan,
                ManagerHomeCommand::FetchSpec("00000000000000aa".to_string()),
            ] {
                assert!(command(refused).is_some(), "沒有引擎時拒絕");
            }
            assert_eq!(options(), None);
            assert!(!running());
        }
        manager_closed();
        let files: Vec<_> = std::fs::read_dir(&home)
            .expect("dir")
            .map(|e| e.expect("entry").path())
            .collect();
        assert_eq!(files, std::slice::from_ref(&stored));
        assert_eq!(
            std::fs::read(&stored).expect("read"),
            b"stored before the package was removed"
        );

        // 對照：裝了才會開始，開著設定頁時移除就結束（空的清單，不會送出任何封包）
        let empty = root.join("empty").join("configs");
        std::fs::create_dir_all(&empty).expect("empty");
        let _ = query(true, Some(None), &empty);
        assert!(running());
        let _ = query(false, Some(None), &empty);
        assert!(!running());

        // 解除安裝：引擎馬上結束，時限過了連同加密的 Token 一起刪除；桌面暫停時也一樣
        let _ = query(true, Some(None), &empty);
        set_paused(true, false);
        assert!(running());
        uninstalled();
        assert!(!running());
        crate::own_data::note_removed(&root, PACKAGE);
        assert!(stored.exists(), "時限內不刪");
        assert_eq!(
            crate::own_data::delete(&root, PACKAGE, &|_| true),
            crate::own_data::Outcome::Done
        );
        assert!(!home.exists());
        set_paused(false, false);
        let _ = std::fs::remove_dir_all(&root);
    }
}
