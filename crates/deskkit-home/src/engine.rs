//! 背景引擎：一條協調執行緒，工作時才開短暫的執行緒與連線。
//!
//! ## 成本
//!
//! - 建立引擎才有執行緒；宿主只在桌面上有家庭卡片，或管理中心正在顯示家庭頁時建立。
//! - [`Engine::watch`] 為 `false`（被蓋住、暫停、鎖定）時沒有任何到期時間，協調執行緒一直睡著。
//! - 顯示中每 [`Pace::online`]（30 秒）更新一次。有人按牆上開關或用手機操作時，半分鐘內看得到；
//!   一次更新每台約三到六個 200 位元組以下的封包。卡片上的操作不等輪詢，寫入後 0.6 秒回讀確認。
//!   到期時間相近的裝置合併在同一次喚醒。
//! - 離線的裝置依序隔 1、2、4、8、10 分鐘再試；使用者按重新整理或卡片重新出現時馬上試一次。
//! - 最多同時與 [`MAX_JOBS`] 台裝置通訊；每台最多排 [`MAX_QUEUE`] 個操作，同一個控制項只留最新的值。

use std::collections::VecDeque;
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::addr::Reach;
use crate::builtin;
use crate::client::{Client, Error};
use crate::controls::{Target, parse_key};
use crate::discovery::{self, Found, Lan};
use crate::miot::Prop;
use crate::packet::Token;
use crate::runner::{Op, Runner, Text, now_ms};
use crate::spec;
use crate::state::{DeviceView, Link, MAX_NAME_CHARS, SceneView, Snapshot, Status, clean_text};
use crate::store::{
    Cipher, Device, Home, MAX_DEVICES, MAX_SCENES, MAX_STEPS, Scene, Step, Store, new_id,
    scene_icon,
};

/// 最多同時與幾台裝置通訊。
pub const MAX_JOBS: usize = 4;
/// 每台裝置最多排幾個操作。
pub const MAX_QUEUE: usize = 16;
/// 還沒處理的操作總數上限。
const MAX_PENDING: usize = 128;

/// 第二下至少要隔這麼久：連點兩下不算確認。
const ASK_GAP: Duration = Duration::from_millis(400);

/// 更新的步調。
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// 有回應的裝置
    pub online: Duration,
    /// 只有讀數的感測器（變化慢）
    pub sensor: Duration,
    /// 離線後第一次再試；之後每次加倍
    pub offline: Duration,
    /// 離線時最長的間隔，也是金鑰失效時的間隔
    pub longest: Duration,
    /// 操作失敗後多久更新並收起說明
    pub after_error: Duration,
    /// 沒有區域網路時多久再看一次
    pub no_network: Duration,
    /// 剛更新過的裝置不重複更新
    pub fresh: Duration,
    /// 打開電暖器時，要在多久之內再點一次
    pub ask: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            online: Duration::from_secs(30),
            sensor: Duration::from_secs(60),
            offline: Duration::from_secs(60),
            longest: Duration::from_secs(600),
            after_error: Duration::from_secs(6),
            no_network: Duration::from_secs(60),
            fresh: Duration::from_secs(2),
            ask: Duration::from_secs(5),
        }
    }
}

/// 取得這台電腦目前的區域網路。
pub type LanSource = Arc<dyn Fn() -> Vec<Lan> + Send + Sync>;
/// 下載規格的連線函式（見 [`spec::download`]）。
pub type SpecSource = Arc<dyn Fn(&str, usize) -> Result<Vec<u8>, String> + Send + Sync>;

/// 宿主提供的東西。
pub struct Setup {
    /// 存放清單與規格的資料夾
    pub dir: PathBuf,
    /// 可以連到哪裡
    pub reach: Reach,
    /// 金鑰的加密器
    pub cipher: Cipher,
    /// 區域網路
    pub lans: LanSource,
    /// 規格庫的連線函式；只在使用者同意後使用
    pub fetch: SpecSource,
    /// 內容改變時呼叫（在背景執行緒）
    pub changed: Arc<dyn Fn() + Send + Sync>,
    /// 步調
    pub pace: Pace,
}

/// 卡片上的操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// 開關主電源
    Power {
        /// 本機編號
        id: String,
        /// 開或關
        on: bool,
    },
    /// 改變一個控制項
    Set {
        /// 本機編號
        id: String,
        /// 控制項的鍵
        key: String,
        /// 值（文字）
        value: String,
    },
    /// 執行動作
    Run {
        /// 本機編號
        id: String,
        /// 控制項的鍵
        key: String,
    },
    /// 執行場景
    Scene {
        /// 場景的本機編號
        id: String,
    },
    /// 立即更新
    Refresh,
    /// 看不懂的操作：什麼都不做，但仍要回應（卡片在等結果）
    Unknown,
}

/// 管理中心的操作。
#[derive(Debug, Clone)]
pub enum Edit {
    /// 掃描區域網路
    Scan,
    /// 收起掃描結果與訊息
    Dismiss,
    /// 以位址與金鑰加入；同一台已經加入過時改為更新金鑰與位址
    Add {
        /// 位址
        addr: SocketAddrV4,
        /// 金鑰
        token: Token,
        /// 名稱；空白時用型號
        name: String,
        /// 房間
        room: String,
    },
    /// 改名與換房間（`None` 為不變）
    Describe {
        /// 本機編號
        id: String,
        /// 名稱
        name: Option<String>,
        /// 房間
        room: Option<String>,
    },
    /// 移除裝置
    Remove(String),
    /// 下載這台裝置的完整規格：**使用者已同意把型號送到 [`spec::SPEC_HOST`]**
    FetchSpec(String),
    /// 把這些裝置目前的狀態存成場景
    SaveScene {
        /// 名稱
        name: String,
        /// 裝置的本機編號
        devices: Vec<String>,
    },
    /// 場景改名
    RenameScene {
        /// 本機編號
        id: String,
        /// 名稱
        name: String,
    },
    /// 移除場景
    RemoveScene(String),
}

/// 掃描的進度。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ScanState {
    /// 沒有掃描
    #[default]
    Idle,
    /// 掃描中
    Running,
    /// 結果
    Done(Vec<FoundView>),
    /// 無法掃描
    Failed(String),
}

/// 掃描到的一台（只給管理中心顯示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundView {
    /// 位址
    pub addr: String,
    /// 已經加入時的名稱
    pub known: Option<String>,
}

/// 加入或下載的進度。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TaskState {
    /// 沒有工作
    #[default]
    Idle,
    /// 正在確認裝置
    Adding,
    /// 正在下載某台裝置的規格
    Fetching(String),
    /// 完成（說明）
    Done(String),
    /// 失敗（原因）
    Failed(String),
}

/// 只給管理中心的內容。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manage {
    /// 清單已經從檔案讀好
    pub loaded: bool,
    /// 掃描
    pub scan: ScanState,
    /// 加入或下載
    pub task: TaskState,
    /// 已經結束幾次加入或下載：分得出 [`Self::task`] 是不是這一次的結果
    pub finished: u64,
    /// 各裝置只在管理中心顯示的內容
    pub details: Vec<Detail>,
}

/// 只在管理中心顯示的內容。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Detail {
    /// 本機編號
    pub id: String,
    /// 型號；裝置沒有回報時為空字串
    pub model: String,
    /// 位址
    pub addr: String,
}

#[derive(Default)]
struct Shared {
    revision: u64,
    snapshot: Arc<Snapshot>,
    manage: Arc<Manage>,
}

enum Msg {
    Watch(bool),
    Act(Act),
    Edit(Edit),
    Ran {
        runner: Box<Runner>,
        result: Result<(), String>,
        polled: bool,
    },
    Scanned(Result<Vec<Found>, Error>),
    Checked {
        request: Request,
        result: Result<(u64, String), Error>,
    },
    Fetched {
        id: String,
        result: Result<(), String>,
    },
    Stop,
}

struct Request {
    addr: SocketAddrV4,
    token: Token,
    name: String,
    room: String,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 執行中的引擎；丟棄時停止（進行中的通訊在逾時後自行結束，結果不再使用）。
pub struct Engine {
    to: Sender<Msg>,
    shared: Arc<Mutex<Shared>>,
    pending: Arc<AtomicUsize>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.to.send(Msg::Stop);
    }
}

impl Engine {
    /// 啟動；清單在背景讀取。
    ///
    /// # Errors
    /// 無法建立執行緒。
    pub fn start(setup: Setup) -> std::io::Result<Self> {
        let (to, from) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let pending = Arc::new(AtomicUsize::new(0));
        let core = Core {
            store: Store::new(setup.dir.clone(), setup.reach, Arc::clone(&setup.cipher)),
            setup,
            to: to.clone(),
            shared: Arc::clone(&shared),
            slots: Vec::new(),
            scenes: Vec::new(),
            manage: Manage::default(),
            active: false,
            network: true,
            unreadable: false,
            answer: false,
            asked: None,
        };
        let seen = Arc::clone(&pending);
        std::thread::Builder::new()
            .name("deskkit-home".to_string())
            .spawn(move || core.run(&from, &seen))?;
        Ok(Self {
            to,
            shared,
            pending,
        })
    }

    /// 有沒有人在看：`false` 時不輪詢。
    pub fn watch(&self, on: bool) {
        let _ = self.to.send(Msg::Watch(on));
    }

    /// 卡片上的操作；堆積太多時丟掉並回傳 `false`。
    #[must_use]
    pub fn act(&self, act: Act) -> bool {
        self.push(Msg::Act(act))
    }

    /// 管理中心的操作；堆積太多時丟掉並回傳 `false`。
    #[must_use]
    pub fn edit(&self, edit: Edit) -> bool {
        self.push(Msg::Edit(edit))
    }

    fn push(&self, msg: Msg) -> bool {
        if self.pending.fetch_add(1, Ordering::Relaxed) >= MAX_PENDING {
            self.pending.fetch_sub(1, Ordering::Relaxed);
            return false;
        }
        self.to.send(msg).is_ok()
    }

    /// 內容的版本：沒有改變時不必重新讀取。
    #[must_use]
    pub fn revision(&self) -> u64 {
        lock(&self.shared).revision
    }

    /// 目前的裝置與場景。
    #[must_use]
    pub fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&lock(&self.shared).snapshot)
    }

    /// 只給管理中心的內容。
    #[must_use]
    pub fn manage(&self) -> Arc<Manage> {
        Arc::clone(&lock(&self.shared).manage)
    }
}

/// 排隊中的操作；`scene` 為它所屬的場景。
struct Queued {
    op: Op,
    scene: Option<String>,
}

/// 引擎裡的一台裝置。
struct Slot {
    device: Device,
    /// 正在通訊時交給工作執行緒，所以是 `None`
    runner: Option<Box<Runner>>,
    /// 正在執行的操作（輪詢不算）
    running: Option<Queued>,
    /// 使用者按了重新整理，還沒有結果
    refreshing: bool,
    /// 通訊中換了金鑰或規格：回來的結果不用，重新建立
    renew: bool,
    queue: VecDeque<Queued>,
    due: Instant,
    polled: Option<Instant>,
    fails: u32,
    error: String,
    /// 主電源
    power: Option<Prop>,
    view: DeviceView,
    steps: Vec<(String, Value)>,
}

impl Slot {
    fn new(device: Device, runner: Runner) -> Self {
        let mut slot = Self {
            view: DeviceView {
                id: device.id.clone(),
                name: String::new(),
                room: String::new(),
                kind: "other",
                link: Link::Checking,
                on: None,
                busy: false,
                ask: false,
                error: String::new(),
                seen: 0,
                controls: Vec::new(),
                basic: false,
                unsupported: false,
            },
            device,
            runner: None,
            running: None,
            refreshing: false,
            renew: false,
            queue: VecDeque::new(),
            due: Instant::now(),
            polled: None,
            fails: 0,
            error: String::new(),
            power: None,
            steps: Vec::new(),
        };
        slot.settle(Box::new(runner));
        slot
    }

    /// 收回執行狀態並更新要顯示的內容。
    fn settle(&mut self, runner: Box<Runner>) {
        self.view.kind = runner.kind();
        self.view.link = runner.link;
        self.view.on = runner.power();
        self.view.seen = runner.seen;
        self.view.controls = runner.shown_controls();
        self.view.basic = runner.basic;
        self.power = runner.power_prop();
        self.steps = runner.scene_steps();
        self.runner = Some(runner);
    }

    fn busy(&self) -> bool {
        self.refreshing || self.running.is_some() || !self.queue.is_empty()
    }

    /// 目前沒有開著的電暖器：打開前要再確認一次。
    fn is_cold_heater(&self) -> bool {
        self.view.kind == "heater" && self.view.on != Some(true) && self.view.link == Link::Online
    }

    fn runs_scene(&self, id: &str) -> bool {
        self.running
            .iter()
            .chain(&self.queue)
            .any(|q| q.scene.as_deref() == Some(id))
    }

    fn push(&mut self, queued: Queued) {
        // 拖曳會連續送出同一個控制項：只留最新的值
        if let Op::Set(p, _) = &queued.op {
            let same = |q: &&mut Queued| {
                matches!(&q.op, Op::Set(other, _) if other == p) && q.scene == queued.scene
            };
            if let Some(waiting) = self.queue.iter_mut().find(same) {
                *waiting = queued;
                return;
            }
        }
        if self.queue.len() >= MAX_QUEUE {
            self.error = "操作太多，請稍候再試".to_string();
            return;
        }
        self.queue.push_back(queued);
    }

    fn interval(&self, pace: &Pace) -> Duration {
        match self.view.link {
            Link::Online if self.view.kind == "sensor" => pace.sensor,
            Link::Online | Link::Checking => pace.online,
            Link::Offline => {
                let doubled = pace.offline * (1 << self.fails.saturating_sub(1).min(8));
                doubled.min(pace.longest)
            }
            Link::TokenInvalid => pace.longest,
        }
    }
}

#[allow(clippy::struct_excessive_bools)] // 互不相關的狀態
struct Core {
    setup: Setup,
    store: Store,
    to: Sender<Msg>,
    shared: Arc<Mutex<Shared>>,
    slots: Vec<Slot>,
    scenes: Vec<Scene>,
    manage: Manage,
    active: bool,
    network: bool,
    /// 清單檔案讀不出來：不可寫回去蓋掉
    unreadable: bool,
    /// 使用者的操作有了進展：即使內容相同也要送出新的狀態（卡片在等回應）
    answer: bool,
    /// 等使用者再點一次才會執行的操作，以及第一下的時間
    asked: Option<(Act, Instant)>,
}

impl Core {
    fn run(mut self, from: &Receiver<Msg>, pending: &AtomicUsize) {
        match self.store.load() {
            Ok(home) => {
                self.scenes = home.scenes;
                for device in home.devices {
                    self.insert(device);
                }
            }
            Err(e) => {
                tracing::warn!("家庭的裝置清單讀不出來");
                self.unreadable = true;
                self.manage.task = TaskState::Failed(e);
            }
        }
        self.manage.loaded = true;
        self.publish();
        loop {
            self.dispatch();
            self.forget_ask();
            if self.answer {
                self.publish();
            }
            let msg = match self.next_due() {
                None => from.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(at) => from.recv_timeout(at.saturating_duration_since(Instant::now())),
            };
            match msg {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
                Ok(msg) => {
                    if matches!(msg, Msg::Act(_) | Msg::Edit(_)) {
                        pending.fetch_sub(1, Ordering::Relaxed);
                    }
                    self.handle(msg);
                    self.publish();
                }
            }
        }
    }

    fn insert(&mut self, device: Device) {
        let runner = Runner::new(device.clone(), self.setup.reach, self.store.specs_dir());
        self.slots.push(Slot::new(device, runner));
    }

    /// 下一次輪詢；沒有人在看時為 `None`。
    ///
    /// 等使用者再點一次時，另外只有那一次的期限。
    fn next_due(&self) -> Option<Instant> {
        let idle = self.slots.iter().filter(|s| s.runner.is_some());
        let polls = idle.filter(|_| self.active).map(|s| s.due);
        let asked = self.asked.iter().map(|(_, at)| *at + self.setup.pace.ask);
        polls.chain(asked).min()
    }

    /// 沒有再點第二下：恢復原狀。
    fn forget_ask(&mut self) {
        let over = |(_, at): &(Act, Instant)| at.elapsed() >= self.setup.pace.ask;
        if self.asked.as_ref().is_some_and(over) {
            self.asked = None;
            self.answer = true;
        }
    }

    /// 這個操作會不會打開目前關著的電暖器。種類還不知道的裝置無法判斷。
    fn starts_heating(&self, act: &Act) -> bool {
        let cold = |id: &str| {
            let slot = self.slots.iter().find(|s| s.device.id == id);
            slot.filter(|s| s.is_cold_heater())
        };
        let is_power = |slot: &Slot, key: &str| {
            slot.power
                .is_some_and(|p| parse_key(key) == Some(Target::Prop(p)))
        };
        match act {
            Act::Power { id, on } => *on && cold(id).is_some(),
            Act::Set { id, key, value } => {
                cold(id).is_some_and(|s| is_power(s, key) && value.trim() != "false")
            }
            // 動作可能就是「切換」或「啟動」
            Act::Run { id, .. } => cold(id).is_some(),
            Act::Scene { id } => self.scene_starts_heating(id),
            Act::Refresh | Act::Unknown => false,
        }
    }

    fn scene_starts_heating(&self, id: &str) -> bool {
        let scene = self.scenes.iter().find(|s| s.id == id);
        scene.into_iter().flat_map(|s| &s.steps).any(|step| {
            let slot = self.slots.iter().find(|s| s.device.id == step.device);
            slot.filter(|s| s.is_cold_heater()).is_some_and(|s| {
                step.value == Value::Bool(true)
                    && s.power
                        .is_some_and(|p| parse_key(&step.key) == Some(Target::Prop(p)))
            })
        })
    }

    /// 可以執行時回傳 `true`；要再點一次時記下這一下。
    fn confirmed(&mut self, act: &Act) -> bool {
        let first = self.asked.take().filter(|(asked, _)| asked == act);
        if !self.starts_heating(act) {
            return true;
        }
        match first {
            Some((_, at)) if at.elapsed() >= self.setup.pace.ask => {
                self.asked = Some((act.clone(), Instant::now()));
                false
            }
            Some((_, at)) if at.elapsed() >= ASK_GAP => true,
            Some(first) => {
                self.asked = Some(first);
                false
            }
            None => {
                self.asked = Some((act.clone(), Instant::now()));
                false
            }
        }
    }

    fn dispatch(&mut self) {
        let now = Instant::now();
        // 稍後就要到期的一起處理，合併成一次喚醒
        let soon = now + self.setup.pace.online / 10;
        let any_due = self.active
            && self
                .slots
                .iter()
                .any(|s| s.runner.is_some() && s.due <= now);
        if any_due {
            let network = (self.setup.lans)().iter().any(|l| l.local.is_private())
                || self.setup.reach != Reach::Lan;
            if network != self.network {
                self.network = network;
                self.publish();
            }
        }
        let mut running = self.slots.iter().filter(|s| s.runner.is_none()).count();
        for i in 0..self.slots.len() {
            if running >= MAX_JOBS {
                // 有工作完成時會再來一次；先把到期時間往後推，不要空轉
                for s in &mut self.slots {
                    if s.runner.is_some() {
                        s.due = s.due.max(now + Duration::from_millis(500));
                    }
                }
                return;
            }
            let Some(slot) = self.slots.get_mut(i) else {
                return;
            };
            let due = any_due && slot.due <= soon;
            if slot.runner.is_none() || (slot.queue.is_empty() && !due) {
                continue;
            }
            let queued = slot.queue.pop_front();
            if queued.is_none() && !self.network {
                slot.due = now + self.setup.pace.no_network;
                self.answer |= std::mem::take(&mut slot.refreshing);
                continue;
            }
            let op = queued.as_ref().map_or(Op::Poll, |q| q.op.clone());
            slot.running = queued;
            let Some(mut runner) = slot.runner.take() else {
                continue;
            };
            let to = self.to.clone();
            running += 1;
            let id = slot.device.id.clone();
            let job = move || {
                let result = runner.run(&op);
                let polled = op == Op::Poll;
                let _ = to.send(Msg::Ran {
                    runner,
                    result,
                    polled,
                });
            };
            if !spawn("deskkit-home-io", job) {
                self.rebuild(&id);
                let again = now + self.setup.pace.after_error;
                if let Some(slot) = self.slot(&id) {
                    slot.error = "電腦目前太忙，請再試一次".to_string();
                    slot.due = again;
                }
                self.answer = true;
            }
        }
    }

    /// 重新建立一台裝置的執行狀態（換了金鑰或規格）。
    fn rebuild(&mut self, id: &str) {
        let (reach, specs) = (self.setup.reach, self.store.specs_dir());
        if let Some(slot) = self.slots.iter_mut().find(|s| s.device.id == id) {
            slot.running = None;
            slot.refreshing = false;
            slot.renew = false;
            slot.fails = 0;
            slot.due = Instant::now();
            slot.settle(Box::new(Runner::new(slot.device.clone(), reach, specs)));
        }
    }

    /// 換了金鑰或規格：正在通訊時等它回來再重新建立。
    fn renew(&mut self, id: &str) {
        let waiting = self
            .slots
            .iter_mut()
            .find(|s| s.device.id == id)
            .filter(|s| s.runner.is_none());
        match waiting {
            Some(slot) => slot.renew = true,
            None => self.rebuild(id),
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Watch(on) => self.watch(on),
            Msg::Act(act) => self.act(act),
            Msg::Edit(edit) => self.edit(edit),
            Msg::Ran {
                runner,
                result,
                polled,
            } => self.finished(runner, result, polled),
            Msg::Scanned(result) => self.scanned(result),
            Msg::Checked { request, result } => {
                self.manage.finished += 1;
                self.checked(&request, result);
            }
            Msg::Fetched { id, result } => {
                self.manage.finished += 1;
                self.manage.task = match result {
                    Ok(()) => TaskState::Done("已取得完整功能".to_string()),
                    Err(e) => TaskState::Failed(e),
                };
                self.renew(&id);
            }
            Msg::Stop => {}
        }
    }

    fn watch(&mut self, on: bool) {
        if on && !self.active {
            self.poll_soon();
        }
        self.active = on;
        if !on {
            self.answer |= self.asked.take().is_some();
            for slot in &mut self.slots {
                self.answer |= std::mem::take(&mut slot.refreshing);
            }
        }
    }

    /// 重新出現：剛更新過的不重複。
    fn poll_soon(&mut self) {
        let now = Instant::now();
        for slot in &mut self.slots {
            let fresh = slot
                .polled
                .is_some_and(|at| now.duration_since(at) < self.setup.pace.fresh);
            if !fresh {
                slot.due = now;
            }
        }
    }

    fn slot(&mut self, id: &str) -> Option<&mut Slot> {
        self.slots.iter_mut().find(|s| s.device.id == id)
    }

    fn enqueue(&mut self, id: &str, op: Op, scene: Option<String>) {
        if let Some(slot) = self.slot(id) {
            slot.error.clear();
            slot.push(Queued { op, scene });
        }
    }

    fn act(&mut self, act: Act) {
        self.answer = true;
        if !self.confirmed(&act) {
            return;
        }
        match act {
            Act::Unknown => {}
            Act::Refresh => {
                // 沒有人在看時不輪詢，也就不會有結果
                for slot in self.slots.iter_mut().filter(|_| self.active) {
                    slot.refreshing = true;
                    slot.due = Instant::now();
                }
            }
            Act::Power { id, on } => self.enqueue(&id, Op::Power(on), None),
            Act::Set { id, key, value } => {
                if let Some(Target::Prop(p)) = parse_key(&key) {
                    self.enqueue(&id, Op::Set(p, Text::Raw(value)), None);
                }
            }
            Act::Run { id, key } => {
                if let Some(Target::Action(siid, aiid)) = parse_key(&key) {
                    self.enqueue(&id, Op::Run(siid, aiid), None);
                }
            }
            Act::Scene { id } => {
                let Some(scene) = self.scenes.iter().find(|s| s.id == id).cloned() else {
                    return;
                };
                for step in scene.steps {
                    if let Some(Target::Prop(p)) = parse_key(&step.key) {
                        let op = Op::Set(p, Text::Value(step.value));
                        self.enqueue(&step.device, op, Some(id.clone()));
                    }
                }
            }
        }
    }

    fn finished(&mut self, runner: Box<Runner>, result: Result<(), String>, polled: bool) {
        let now = Instant::now();
        let pace = self.setup.pace;
        let id = runner.device.id.clone();
        // 通訊期間被移除
        let Some(slot) = self.slot(&id) else {
            return;
        };
        let ran = slot.running.take().is_some();
        let answered = ran || (polled && std::mem::take(&mut slot.refreshing));
        if slot.renew {
            self.answer |= answered;
            self.rebuild(&id);
            return;
        }
        let moved = slot.device.addr != runner.device.addr;
        let changed = moved || slot.device.model != runner.device.model;
        if changed {
            slot.device.addr = runner.device.addr;
            slot.device.model.clone_from(&runner.device.model);
        }
        slot.settle(runner);
        if slot.view.link == Link::Offline {
            slot.fails = slot.fails.saturating_add(1);
            // 其餘的操作也不會成功，不讓使用者一個一個等
            slot.queue.clear();
        } else {
            slot.fails = 0;
        }
        slot.due = now + slot.interval(&pace);
        if polled {
            slot.polled = Some(now);
            slot.error.clear();
        }
        if let Err(reason) = result {
            slot.error = reason;
            slot.due = now + pace.after_error;
        }
        // 操作期間按了重新整理：接著就更新，不等下一次輪詢
        if moved || slot.refreshing {
            slot.due = now;
        }
        self.answer |= answered;
        if changed {
            let _ = self.save();
        }
    }

    // ── 管理中心 ─────────────────────────────────────────────────────────────

    fn save(&mut self) -> bool {
        if self.unreadable {
            self.manage.task =
                TaskState::Failed("裝置清單讀不出來，這次的變更沒有儲存".to_string());
            return false;
        }
        let home = Home {
            devices: self.slots.iter().map(|s| s.device.clone()).collect(),
            scenes: self.scenes.clone(),
        };
        match self.store.save(&home) {
            Ok(()) => true,
            Err(e) => {
                self.manage.task = TaskState::Failed(e);
                false
            }
        }
    }

    fn working(&self) -> bool {
        matches!(self.manage.task, TaskState::Adding | TaskState::Fetching(_))
    }

    fn edit(&mut self, edit: Edit) {
        match edit {
            Edit::Scan => self.scan(),
            Edit::Dismiss => {
                if self.manage.scan != ScanState::Running {
                    self.manage.scan = ScanState::Idle;
                }
                if !self.working() {
                    self.manage.task = TaskState::Idle;
                }
            }
            Edit::Add {
                addr,
                token,
                name,
                room,
            } => self.add(Request {
                addr,
                token,
                name,
                room,
            }),
            Edit::Describe { id, name, room } => {
                if let Some(slot) = self.slot(&id) {
                    let name = name.map(|n| clean_text(&n, MAX_NAME_CHARS));
                    if let Some(name) = name.filter(|n| !n.is_empty()) {
                        slot.device.name = name;
                    }
                    if let Some(room) = room {
                        slot.device.room = clean_text(&room, MAX_NAME_CHARS);
                    }
                    self.save();
                }
            }
            Edit::Remove(id) => {
                let mut home = Home {
                    devices: Vec::new(),
                    scenes: std::mem::take(&mut self.scenes),
                };
                home.remove_device(&id);
                self.scenes = home.scenes;
                self.slots.retain(|s| s.device.id != id);
                self.save();
            }
            Edit::FetchSpec(id) => self.fetch_spec(id),
            Edit::SaveScene { name, devices } => self.save_scene(&name, &devices),
            Edit::RenameScene { id, name } => {
                let name = clean_text(&name, MAX_NAME_CHARS);
                if let Some(scene) = self.scenes.iter_mut().find(|s| s.id == id) {
                    if !name.is_empty() {
                        scene.name = name;
                        self.save();
                    }
                }
            }
            Edit::RemoveScene(id) => {
                self.scenes.retain(|s| s.id != id);
                self.save();
            }
        }
    }

    fn save_scene(&mut self, name: &str, devices: &[String]) {
        let name = clean_text(name, MAX_NAME_CHARS);
        if name.is_empty() || self.scenes.len() >= MAX_SCENES {
            self.manage.task = TaskState::Failed(if name.is_empty() {
                "請輸入場景的名稱".to_string()
            } else {
                format!("最多 {MAX_SCENES} 個場景")
            });
            return;
        }
        let steps: Vec<Step> = self
            .slots
            .iter()
            .filter(|s| devices.contains(&s.device.id) && s.view.link == Link::Online)
            .flat_map(|s| {
                s.steps.iter().map(|(key, value)| Step {
                    device: s.device.id.clone(),
                    key: key.clone(),
                    value: value.clone(),
                })
            })
            .take(MAX_STEPS)
            .collect();
        if steps.is_empty() {
            self.manage.task = TaskState::Failed("現在沒有連上的裝置，無法記下狀態".to_string());
            return;
        }
        self.scenes.push(Scene {
            id: new_id(),
            name,
            steps,
        });
        if self.save() {
            self.manage.task = TaskState::Done("已儲存場景".to_string());
        }
    }

    fn scan(&mut self) {
        if self.manage.scan == ScanState::Running {
            return;
        }
        let lans: Vec<Lan> = (self.setup.lans)()
            .into_iter()
            .filter(|l| l.broadcast().is_some())
            .collect();
        if lans.is_empty() {
            self.manage.scan = ScanState::Failed("這台電腦沒有連上可以掃描的區域網路".to_string());
            return;
        }
        let to = self.to.clone();
        let job = move || {
            let _ = to.send(Msg::Scanned(discovery::scan(&lans)));
        };
        self.manage.scan = if spawn("deskkit-home-scan", job) {
            ScanState::Running
        } else {
            ScanState::Failed("無法開始掃描".to_string())
        };
    }

    fn scanned(&mut self, result: Result<Vec<Found>, Error>) {
        let found = match result {
            Ok(found) => found,
            Err(e) => {
                self.manage.scan = ScanState::Failed(e.to_string());
                return;
            }
        };
        let mut list = Vec::with_capacity(found.len());
        for f in found {
            let known = self.slots.iter_mut().find(|s| s.device.did == f.did);
            list.push(FoundView {
                addr: f.addr.ip().to_string(),
                known: known.as_ref().map(|s| s.device.name.clone()),
            });
            // 換了位址的裝置：以金鑰確認是同一台才更新
            if let Some(slot) = known.filter(|s| s.device.addr != f.addr) {
                slot.push(Queued {
                    op: Op::Move(f.addr),
                    scene: None,
                });
            }
        }
        self.manage.scan = ScanState::Done(list);
    }

    fn add(&mut self, request: Request) {
        if self.working() {
            return;
        }
        let reach = self.setup.reach;
        let to = self.to.clone();
        let job = move || {
            let mut client = Client::new(reach, request.addr, request.token.clone(), None);
            let result = client
                .did()
                .and_then(|did| client.identify().map(|model| (did, model)));
            let _ = to.send(Msg::Checked { request, result });
        };
        self.manage.task = if spawn("deskkit-home-add", job) {
            TaskState::Adding
        } else {
            TaskState::Failed("無法開始連線".to_string())
        };
    }

    fn checked(&mut self, request: &Request, result: Result<(u64, String), Error>) {
        let (did, model) = match result {
            Ok(found) => found,
            Err(e) => {
                self.manage.task = TaskState::Failed(match e {
                    Error::Offline => "裝置沒有回應，請確認它和這台電腦在同一個網路".to_string(),
                    e => e.to_string(),
                });
                return;
            }
        };
        let done = match self.accept(request, did, &model) {
            Ok(text) => text,
            Err(e) => {
                self.manage.task = TaskState::Failed(e);
                return;
            }
        };
        if self.save() {
            self.manage.task = TaskState::Done(done.to_string());
            if let ScanState::Done(found) = &mut self.manage.scan {
                let addr = request.addr.ip().to_string();
                let name = self.slots.iter().find(|s| s.device.did == did);
                if let Some(f) = found.iter_mut().find(|f| f.addr == addr) {
                    f.known = name.map(|s| s.device.name.clone());
                }
            }
        }
    }

    /// 加入新的裝置，或更新已經加入的那一台。
    fn accept(&mut self, request: &Request, did: u64, model: &str) -> Result<&'static str, String> {
        let store = self.store.clone();
        let name = clean_text(&request.name, MAX_NAME_CHARS);
        if let Some(slot) = self.slots.iter_mut().find(|s| s.device.did == did) {
            store.set_token(&mut slot.device, request.addr, &request.token)?;
            if !name.is_empty() {
                slot.device.name = name;
            }
            let id = slot.device.id.clone();
            self.renew(&id);
            return Ok("已更新這台裝置");
        }
        if self.slots.len() >= MAX_DEVICES {
            return Err(format!("最多加入 {MAX_DEVICES} 台裝置"));
        }
        let mut device = store.device(did, request.addr, &request.token, model)?;
        device.name = match name {
            name if !name.is_empty() => name,
            _ => default_name(&device.model).to_string(),
        };
        device.room = clean_text(&request.room, MAX_NAME_CHARS);
        self.insert(device);
        Ok("已加入裝置")
    }

    fn fetch_spec(&mut self, id: String) {
        let Some(slot) = self.slots.iter().find(|s| s.device.id == id) else {
            return;
        };
        if self.working() || builtin::unsupported(&slot.device.model) {
            return;
        }
        let model = slot.device.model.clone();
        let (dir, fetch, to) = (
            self.store.specs_dir(),
            Arc::clone(&self.setup.fetch),
            self.to.clone(),
        );
        let target = id.clone();
        let job = move || {
            let result = spec::download(&dir, &model, &*fetch).map(|_| ());
            let _ = to.send(Msg::Fetched { id: target, result });
        };
        self.manage.task = if spawn("deskkit-home-spec", job) {
            TaskState::Fetching(id)
        } else {
            TaskState::Failed("無法開始下載".to_string())
        };
    }

    // ── 對外的內容 ───────────────────────────────────────────────────────────

    /// 有改變時換上新的內容並通知宿主。
    fn publish(&mut self) {
        let answer = std::mem::take(&mut self.answer);
        // 只有還會打開電暖器時才問（可能已經從別的地方打開、離線或移除）
        let asked = self.asked.as_ref().map(|(act, _)| act);
        let asked = asked.filter(|act| self.starts_heating(act));
        let asked_device = match asked {
            Some(Act::Power { id, .. } | Act::Set { id, .. } | Act::Run { id, .. }) => id.as_str(),
            _ => "",
        };
        let asked_scene = match asked {
            Some(Act::Scene { id }) => id.as_str(),
            _ => "",
        };
        let mut devices: Vec<DeviceView> = self
            .slots
            .iter()
            .map(|s| {
                let unsupported = builtin::unsupported(&s.device.model);
                DeviceView {
                    name: s.device.name.clone(),
                    room: s.device.room.clone(),
                    busy: s.busy(),
                    ask: s.device.id == asked_device,
                    error: if unsupported {
                        "不支援這款裝置".to_string()
                    } else {
                        s.error.clone()
                    },
                    unsupported,
                    ..s.view.clone()
                }
            })
            .collect();
        // 沒有房間的排在最後
        devices.sort_by(|a, b| {
            (a.room.is_empty(), &a.room, &a.name, &a.id).cmp(&(
                b.room.is_empty(),
                &b.room,
                &b.name,
                &b.id,
            ))
        });
        let scenes = self
            .scenes
            .iter()
            .map(|s| SceneView {
                id: s.id.clone(),
                name: s.name.clone(),
                icon: scene_icon(&s.name),
                busy: self.slots.iter().any(|slot| slot.runs_scene(&s.id)),
                ask: s.id == asked_scene,
            })
            .collect();
        self.manage.details = self
            .slots
            .iter()
            .map(|s| Detail {
                id: s.device.id.clone(),
                model: s.device.model.clone(),
                addr: s.device.addr.ip().to_string(),
            })
            .collect();
        let mut next = Snapshot {
            status: match (devices.is_empty(), self.network) {
                (true, _) => Status::NoDevices,
                (false, true) => Status::Ok,
                (false, false) => Status::NetworkOff,
            },
            updated: 0,
            devices,
            scenes,
        };
        {
            let mut shared = lock(&self.shared);
            // 只有「剛才有回應」的時間不同：不算改變，卡片不必重畫
            let old = Arc::clone(&shared.snapshot);
            for d in &mut next.devices {
                let before = old.devices.iter().find(|o| o.id == d.id);
                if let Some(before) = before.filter(|_| d.link == Link::Online) {
                    if before.link == Link::Online {
                        d.seen = before.seen;
                    }
                }
            }
            next.updated = old.updated;
            let same = *old == next && old.updated != 0 && !answer;
            if same && *shared.manage == self.manage {
                return;
            }
            if !same {
                next.updated = now_ms().max(old.updated + 1);
                shared.snapshot = Arc::new(next);
            }
            shared.manage = Arc::new(self.manage.clone());
            shared.revision += 1;
        }
        (self.setup.changed)();
    }
}

/// 沒有輸入名稱時的預設名稱。
fn default_name(model: &str) -> &'static str {
    match crate::controls::device_kind(&builtin::for_model(model, false).spec) {
        "light" => "燈",
        "plug" => "插座",
        "switch" => "開關",
        "fan" => "風扇",
        "heater" => "電暖器",
        "purifier" => "空氣清淨機",
        "humidifier" => "加濕器",
        "vacuum" => "掃地機器人",
        "sensor" => "感測器",
        _ => "新裝置",
    }
}

fn spawn(name: &str, job: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(job)
        .is_ok()
}
