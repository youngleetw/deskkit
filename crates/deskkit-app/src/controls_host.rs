//! 快速控制小工具（`system.controls` 權限）的宿主端：讀取與切換 Wi-Fi、藍牙、HDR 與內建螢幕亮度。
//!
//! - **只有使用者按下才會動作**：三個動詞都要求點擊（`HostActionGate::UserGesture`），而且要切成什麼狀態
//!   寫在動作裡；設定檔與匯入的版面只帶設定值，沒有任何一條路會執行動作。
//! - **目前只開放給內建套件**。
//! - **讀寫都在一條背景執行緒**：平時停在等待指令，沒有計時器也不輪詢；無線電被別處切換時由 Windows 通知。
//!   亮度、HDR 與深色模式在滑鼠移到卡片上、系統設定或螢幕改變時重新讀取。桌面上沒有這張卡片時執行緒結束。
//! - **按下後先顯示「切換中」**，等系統回報才改變；失敗時恢復原狀並說明。

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use deskkit_common::host_actions::PERM_SYSTEM_CONTROLS;
use deskkit_common::package::PackageSource;
use deskkit_desktop::quick_controls::{
    ControlBackend, OnChange, Readings, SettingsPage, SwitchKind, SwitchState, SystemControls,
    open_settings_page,
};
use deskkit_desktop::{current_thread_id, wake_thread};

use crate::ActiveWidget;

/// 傳給小工具的狀態鍵。
const STATE_KEY: &str = "controls_state";
const KINDS: [SwitchKind; 3] = [SwitchKind::Wifi, SwitchKind::Bluetooth, SwitchKind::Hdr];

/// 送給背景執行緒的指令。
enum Command {
    /// 結束執行緒：系統通知也握有指令通道，不能只靠通道關閉
    Stop,
    Read,
    Switch(SwitchKind, bool),
    Brightness(u8),
    Open(SettingsPage),
}

/// 背景執行緒的回報。
enum Reply {
    Readings(Readings),
    Switched(SwitchKind, bool, Readings),
}

/// 在背景執行緒上建立讀取與切換的介面；測試時換成替身。
type Connect = Box<dyn FnOnce(OnChange) -> Box<dyn ControlBackend> + Send>;

struct Worker {
    commands: Sender<Command>,
    replies: Receiver<Reply>,
}

impl Worker {
    fn start(connect: Connect, wake: Arc<dyn Fn() + Send + Sync>) -> Option<Self> {
        let (commands, inbox) = channel();
        let (outbox, replies) = channel();
        // 系統的通知只能「提醒重新讀取」；執行緒結束後送不出去也沒有影響
        let notify = std::sync::Mutex::new(commands.clone());
        let on_change: OnChange = Arc::new(move || {
            if let Ok(sender) = notify.lock() {
                let _ = sender.send(Command::Read);
            }
        });
        std::thread::Builder::new()
            .name("deskkit-controls".to_string())
            .spawn(move || run(connect(on_change), &inbox, &outbox, &*wake))
            .map_err(|err| tracing::warn!(%err, "無法啟動快速控制的執行緒"))
            .ok()?;
        Some(Self { commands, replies })
    }
}

/// 背景執行緒：依序處理指令，沒有指令時不醒。
fn run(
    mut backend: Box<dyn ControlBackend>,
    inbox: &Receiver<Command>,
    outbox: &Sender<Reply>,
    wake: &(dyn Fn() + Send + Sync),
) {
    let mut last = None;
    while let Ok(first) = inbox.recv() {
        let mut read = false;
        let mut brightness = None;
        for command in std::iter::once(first).chain(inbox.try_iter()) {
            match command {
                Command::Stop => return,
                Command::Read => read = true,
                // 拖曳中只套用最新的一個
                Command::Brightness(percent) => brightness = Some(percent),
                Command::Open(page) => {
                    if !open_settings_page(page) {
                        tracing::warn!("無法開啟 Windows 設定");
                    }
                }
                Command::Switch(kind, on) => {
                    let done = backend.switch(kind, on);
                    let readings = backend.read();
                    last = Some(readings);
                    let _ = outbox.send(Reply::Switched(kind, done, readings));
                    wake();
                }
            }
        }
        if let Some(percent) = brightness {
            // 失敗時重新讀取，滑桿回到真正的位置
            read |= !backend.set_brightness(percent);
            last = None;
        }
        if read {
            let readings = backend.read();
            if last != Some(readings) {
                last = Some(readings);
                let _ = outbox.send(Reply::Readings(readings));
                wake();
            }
        }
    }
}

#[derive(Default)]
struct Host {
    worker: Option<Worker>,
    readings: Option<Readings>,
    /// 已經送出、還沒有結果的切換
    pending: HashSet<SwitchKind>,
    /// 上一次沒有成功的切換
    failed: HashSet<SwitchKind>,
    /// 滑鼠正停在其中一張卡片上
    hovered: bool,
}

thread_local! {
    /// 主執行緒專用。
    static HOST: RefCell<Host> = RefCell::new(Host::default());
}

/// 卡片送來的要求。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Request {
    Switch(SwitchKind, bool),
    Brightness(u8),
    Open(SettingsPage),
}

/// 解析 `controls/switch?wifi=on`、`controls/brightness?62` 與 `controls/settings?colors`。
fn parse(action_path: &str) -> Option<Request> {
    let (verb, value) = action_path.trim().split_once('?')?;
    match verb {
        "controls/switch" => {
            let (kind, state) = value.split_once('=')?;
            let kind = match kind {
                "wifi" => SwitchKind::Wifi,
                "bluetooth" => SwitchKind::Bluetooth,
                "hdr" => SwitchKind::Hdr,
                _ => return None,
            };
            match state {
                "on" => Some(Request::Switch(kind, true)),
                "off" => Some(Request::Switch(kind, false)),
                _ => None,
            }
        }
        "controls/brightness" => value
            .parse()
            .ok()
            .filter(|percent| *percent <= 100)
            .map(Request::Brightness),
        "controls/settings" => match value {
            "colors" => Some(Request::Open(SettingsPage::Colors)),
            "display" => Some(Request::Open(SettingsPage::Display)),
            "wifi" => Some(Request::Open(SettingsPage::Wifi)),
            "bluetooth" => Some(Request::Open(SettingsPage::Bluetooth)),
            "sound" => Some(Request::Open(SettingsPage::Sound)),
            _ => None,
        },
        _ => None,
    }
}

fn is_controls(widget: &ActiveWidget) -> bool {
    widget.pkg.source == PackageSource::Bundled
        && widget
            .pkg
            .manifest
            .permissions
            .host_actions
            .iter()
            .any(|p| p == PERM_SYSTEM_CONTROLS)
}

/// 處理 `controls/*` 宿主動作；不是這類動作時回傳 `false`。
///
/// 只能在 `execute_host_actions` 完成權限與觸發條件（使用者點擊）檢查後呼叫。
pub fn handle(widget: &ActiveWidget, action_path: &str) -> bool {
    if !action_path.trim().starts_with("controls/") {
        return false;
    }
    if !is_controls(widget) {
        tracing::warn!(
            widget_id = widget.id(),
            "system.controls 目前只開放給內建小工具，已拒絕"
        );
        return true;
    }
    if let Some(request) = parse(action_path) {
        HOST.with_borrow_mut(|host| host.request(request));
        wake_thread(current_thread_id());
    } else {
        tracing::warn!(widget_id = widget.id(), "不認得的快速控制動作");
    }
    true
}

/// 系統設定、螢幕或電源狀態改變：重新讀取（沒有這張卡片時不做事）。
pub fn refresh() {
    HOST.with_borrow(|host| host.send(Command::Read));
}

/// 主迴圈每一輪呼叫：收下結果並更新卡片。
pub fn step(widgets: &mut [ActiveWidget]) {
    HOST.with_borrow_mut(|host| {
        if !widgets.iter().any(is_controls) {
            // 執行緒收到結束後釋放系統介面
            if host.worker.is_some() {
                host.send(Command::Stop);
                *host = Host::default();
            }
            return;
        }
        if host.worker.is_none() {
            let ui_thread = current_thread_id();
            host.worker = Worker::start(
                Box::new(|on_change| Box::new(SystemControls::new(on_change))),
                Arc::new(move || wake_thread(ui_thread)),
            );
            host.send(Command::Read);
        }
        let hovered = widgets.iter().any(|w| w.stack.hovered && is_controls(w));
        if hovered && !host.hovered {
            host.send(Command::Read);
        }
        host.hovered = hovered;
        host.collect();
        let Some(line) = host.state_line() else {
            return;
        };
        for widget in widgets.iter_mut().filter(|w| is_controls(w)) {
            if widget.sandbox.push_host_state(&line).unwrap_or(false) {
                widget.dirty = true;
            }
        }
    });
}

impl Host {
    fn send(&self, command: Command) {
        if let Some(worker) = &self.worker {
            let _ = worker.commands.send(command);
        }
    }

    fn request(&mut self, request: Request) {
        match request {
            Request::Open(page) => self.send(Command::Open(page)),
            Request::Switch(kind, on) => {
                // 上一次的結果還沒回來：不重複送出
                if self.worker.is_some() && self.pending.insert(kind) {
                    self.failed.remove(&kind);
                    self.send(Command::Switch(kind, on));
                }
            }
            Request::Brightness(percent) => {
                let Some(readings) = &mut self.readings else {
                    return;
                };
                if readings.brightness.is_some() {
                    readings.brightness = Some(percent);
                    self.send(Command::Brightness(percent));
                }
            }
        }
    }

    fn collect(&mut self) {
        let Some(worker) = &self.worker else {
            return;
        };
        for reply in worker.replies.try_iter() {
            match reply {
                Reply::Readings(readings) => self.readings = Some(readings),
                Reply::Switched(kind, done, readings) => {
                    self.pending.remove(&kind);
                    if !done {
                        tracing::warn!(?kind, "Windows 沒有接受切換");
                        self.failed.insert(kind);
                    }
                    self.readings = Some(readings);
                }
            }
        }
    }

    /// 送給小工具的一行：`wifi:on;bluetooth:off~;hdr:none;dark:on;light:62;screen:2560x1440@144`。
    /// `~` 表示切換中，`!` 表示上一次沒有成功。還沒讀到時為 `None`。
    fn state_line(&self) -> Option<String> {
        let readings = self.readings?;
        let mut line = format!("{STATE_KEY}=");
        for kind in KINDS {
            let (name, state) = match kind {
                SwitchKind::Wifi => ("wifi", readings.wifi),
                SwitchKind::Bluetooth => ("bluetooth", readings.bluetooth),
                SwitchKind::Hdr => ("hdr", readings.hdr),
            };
            let state = match state {
                SwitchState::On => "on",
                SwitchState::Off => "off",
                SwitchState::Locked => "locked",
                SwitchState::Missing => "none",
            };
            let mark = if self.pending.contains(&kind) {
                "~"
            } else if self.failed.contains(&kind) {
                "!"
            } else {
                ""
            };
            let _ = write!(line, "{name}:{state}{mark};");
        }
        let _ = write!(line, "dark:{}", if readings.dark { "on" } else { "off" });
        if let Some(percent) = readings.brightness {
            let _ = write!(line, ";light:{percent}");
        }
        if let Some((width, height, hertz)) = readings.screen {
            let _ = write!(line, ";screen:{width}x{height}@{hertz}");
        }
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    /// 替身：記下收到的切換，不碰這台電腦。
    struct Fake {
        now: Readings,
        accept: bool,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl ControlBackend for Fake {
        fn read(&mut self) -> Readings {
            self.now
        }

        fn switch(&mut self, kind: SwitchKind, on: bool) -> bool {
            self.log.lock().expect("log").push(format!("{kind:?}={on}"));
            if self.accept {
                let state = if on {
                    SwitchState::On
                } else {
                    SwitchState::Off
                };
                match kind {
                    SwitchKind::Wifi => self.now.wifi = state,
                    SwitchKind::Bluetooth => self.now.bluetooth = state,
                    SwitchKind::Hdr => self.now.hdr = state,
                }
            }
            self.accept
        }

        fn set_brightness(&mut self, percent: u8) -> bool {
            self.log
                .lock()
                .expect("log")
                .push(format!("light={percent}"));
            self.now.brightness = Some(percent);
            true
        }
    }

    struct Bench {
        host: Host,
        log: Arc<Mutex<Vec<String>>>,
        woken: Receiver<()>,
    }

    impl Bench {
        fn new(accept: bool) -> Self {
            let log = Arc::new(Mutex::new(Vec::new()));
            let (tx, woken) = channel();
            let fake = Fake {
                now: Readings {
                    wifi: SwitchState::On,
                    bluetooth: SwitchState::Off,
                    hdr: SwitchState::Missing,
                    dark: true,
                    brightness: Some(60),
                    screen: Some((2560, 1440, 144)),
                },
                accept,
                log: Arc::clone(&log),
            };
            let tx = Mutex::new(tx);
            let worker = Worker::start(
                Box::new(move |_| Box::new(fake)),
                Arc::new(move || {
                    let _ = tx.lock().expect("wake").send(());
                }),
            );
            let mut bench = Self {
                host: Host {
                    worker,
                    ..Host::default()
                },
                log,
                woken,
            };
            bench.host.send(Command::Read);
            bench.wait();
            bench
        }

        fn wait(&mut self) {
            self.woken
                .recv_timeout(Duration::from_secs(10))
                .expect("reply");
            self.host.collect();
        }

        fn line(&self) -> String {
            self.host.state_line().expect("readings")
        }

        fn log(&self) -> Vec<String> {
            self.log.lock().expect("log").clone()
        }
    }

    #[test]
    fn only_exact_requests_are_understood() {
        assert_eq!(
            parse("controls/switch?wifi=off"),
            Some(Request::Switch(SwitchKind::Wifi, false))
        );
        assert_eq!(
            parse("controls/brightness?62"),
            Some(Request::Brightness(62))
        );
        assert_eq!(
            parse("controls/settings?colors"),
            Some(Request::Open(SettingsPage::Colors))
        );
        for bad in [
            "controls/switch?wifi",
            "controls/switch?wifi=toggle",
            "controls/switch?dark=on",
            "controls/brightness?101",
            "controls/brightness?-1",
            "controls/settings?ms-settings:privacy",
            "controls/settings",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_switch_waits_for_windows_before_it_shows() {
        let mut bench = Bench::new(true);
        assert_eq!(
            bench.line(),
            "controls_state=wifi:on;bluetooth:off;hdr:none;dark:on;light:60;screen:2560x1440@144"
        );
        assert!(bench.log().is_empty(), "讀取不會改變任何東西");
        bench
            .host
            .request(Request::Switch(SwitchKind::Bluetooth, true));
        assert!(bench.line().contains("bluetooth:off~;"));
        // 連按不會送出第二次
        bench
            .host
            .request(Request::Switch(SwitchKind::Bluetooth, false));
        bench.wait();
        assert!(bench.line().contains("bluetooth:on;"));
        assert_eq!(bench.log(), ["Bluetooth=true"]);
    }

    #[test]
    fn a_refused_switch_goes_back_and_says_so() {
        let mut bench = Bench::new(false);
        bench.host.request(Request::Switch(SwitchKind::Wifi, false));
        bench.wait();
        assert!(bench.line().contains("wifi:on!;"));
        // 再試一次時先收掉失敗的標記
        bench.host.request(Request::Switch(SwitchKind::Wifi, false));
        assert!(bench.line().contains("wifi:on~;"));
    }

    #[test]
    fn brightness_follows_the_slider_at_once() {
        let mut bench = Bench::new(true);
        for percent in [61, 65, 70] {
            bench.host.request(Request::Brightness(percent));
        }
        assert!(bench.line().contains("light:70"));
        bench.host.send(Command::Read);
        bench.wait();
        assert!(bench.line().contains("light:70"));
        assert_eq!(bench.log().last().map(String::as_str), Some("light=70"));
        // 沒有內建螢幕時不送出
        bench.host.readings = Some(Readings::default());
        let before = bench.log().len();
        bench.host.request(Request::Brightness(10));
        assert_eq!(bench.log().len(), before);
        assert!(!bench.line().contains("light"));
    }
}
