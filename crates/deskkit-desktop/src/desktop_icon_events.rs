//! 事件驅動的桌面圖示變動偵測（`FP-13`）：取代閒置時每 2.5～30 秒一次的跨行程 Shell COM 輪詢。
//!
//! 獨立的 STA 執行緒 `deskkit-icon-events` 擁有一個隱藏視窗，閒置時阻塞在訊息等待中：
//! - `SHChangeNotifyRegister`（使用者與公用桌面資料夾）：新增、刪除、改名與資料夾內容更新；
//! - `SetWinEventHook`（**僅** `WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS`，限定 Explorer 行程與桌面
//!   清單檢視所在執行緒，只接受清單檢視視窗的事件）：重新排列（`REORDER`）、項目位置改變
//!   （`LOCATIONCHANGE`，comctl32 對 `LVM_SETITEMPOSITION` 送出：拖移、自動排列、排序）與拖放結束。
//!   新增與刪除由 `SHChangeNotify` 涵蓋，不掛 `CREATE`／`DESTROY`（Explorer 重新整理項目時會大量送出）。
//!   只接收系統送出的通知，**絕不**以 in-context 方式把任何程式碼載入 `explorer.exe`。
//!
//! 事件分兩級（[`EventStrength`]），交給 [`EventCoalescer`]：
//! - 強事件（新增、刪除、改名、移動、重新排列）走前緣：立即查詢，兩次查詢至少相隔 500 ms，
//!   前緣查詢後再做一次只比對數量的收尾；
//! - 資料夾內容更新（`SHCNE_UPDATEDIR`；桌面上的資料夾有檔案寫入時每 1～3 秒一次）走後緣：最後一個
//!   事件後 250 ms（最多 1 秒），先以 `LVM_GETITEMCOUNT`（不跨行程傳遞任何記憶體）比對圖示數量，
//!   數量沒變就不做跨行程的 Shell COM 查詢。位置雜湊需要把緩衝區配置進 Explorer（`LVM_GETITEMPOSITION`），
//!   不做；位置改變改由 `LOCATIONCHANGE` 與定期查詢涵蓋。
//!
//! 兩種註冊都成功時，定期輪詢固定為 30 秒一次的保險查詢（實機確認拖移、自動排列、排序與圖示大小
//! 都有事件之前不再拉長）。暫停（隱藏、鎖定、睡眠、全螢幕）時解除所有註冊並關閉事件視窗，恢復時
//! 重新建立。Explorer 重新啟動（`TaskbarCreated`）、查詢失敗或清單檢視視窗失效時重新註冊。

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_PublicDesktop, KF_FLAG_DEFAULT, SHCNE_CREATE, SHCNE_DELETE,
    SHCNE_INTERRUPT, SHCNE_MKDIR, SHCNE_RENAMEFOLDER, SHCNE_RENAMEITEM, SHCNE_RMDIR,
    SHCNE_UPDATEDIR, SHCNRF_InterruptLevel, SHCNRF_NewDelivery, SHCNRF_SOURCE, SHCNRF_ShellLevel,
    SHChangeNotification_Lock, SHChangeNotification_Unlock, SHChangeNotifyDeregister,
    SHChangeNotifyEntry, SHChangeNotifyRegister, SHGetKnownFolderIDList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_LOCATIONCHANGE,
    EVENT_OBJECT_REORDER, EVENT_SYSTEM_DRAGDROPEND, FindWindowExW, GetWindowThreadProcessId,
    IsWindow, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostThreadMessageW,
    QS_ALLINPUT, RegisterClassExW, RegisterWindowMessageW, SMTO_ABORTIFHUNG, SMTO_BLOCK,
    SendMessageTimeoutW, TranslateMessage, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP,
    WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::desktop_icons::ComScopeGuard;
use crate::host::locate_desktop_shell;

/// 最後一個事件後等這麼久才查詢（拖移、排序會連續產生大量事件）。
pub const ICON_EVENT_DEBOUNCE: Duration = Duration::from_millis(250);
/// 兩次事件觸發的查詢至少相隔這麼久。
pub const ICON_EVENT_MIN_GAP: Duration = Duration::from_millis(500);
/// 從第一個尚未處理的事件起最多延後這麼久（新圖示 1 秒內反映）。
pub const ICON_EVENT_MAX_DELAY: Duration = Duration::from_secs(1);

/// 事件合併器（純邏輯，可單元測試）。
///
/// - 強事件（新增、刪除、改名、移動、重新排列）走**前緣**：立即查詢，只受兩次查詢的最小間隔
///   [`ICON_EVENT_MIN_GAP`] 限制；前緣查詢後再排一次「收尾」比對（[`ICON_EVENT_MIN_GAP`] 後，
///   只比對數量），涵蓋 Explorer 在通知之後才放上圖示的情況；
/// - 弱事件（資料夾內容更新）走**後緣**：最後一個事件後 [`ICON_EVENT_DEBOUNCE`]，最多延後
///   [`ICON_EVENT_MAX_DELAY`]。
#[derive(Debug, Default, Clone)]
pub struct EventCoalescer {
    first_pending: Option<Instant>,
    due: Option<Instant>,
    last_fire: Option<Instant>,
    /// 排定中的批次含強事件（前緣）
    leading: bool,
    /// 排定中的是前緣查詢之後的收尾比對
    settle: bool,
}

impl EventCoalescer {
    /// 記錄一個事件，回傳新的查詢時間。
    pub fn on_event(&mut self, now: Instant, strong: bool) -> Option<Instant> {
        let earliest = self
            .last_fire
            .map_or(now, |last| now.max(last + ICON_EVENT_MIN_GAP));
        let due = if strong {
            self.leading = true;
            self.due.map_or(earliest, |due| due.min(earliest))
        } else if self.leading {
            // 已排定前緣查詢：弱事件不延後它
            self.due.unwrap_or(earliest)
        } else {
            let first = *self.first_pending.get_or_insert(now);
            let due = (now + ICON_EVENT_DEBOUNCE).min(first + ICON_EVENT_MAX_DELAY);
            self.last_fire
                .map_or(due, |last| due.max(last + ICON_EVENT_MIN_GAP))
        };
        self.settle = false;
        self.due = Some(due);
        self.due
    }

    /// 清除尚未觸發的排程（暫停時）。
    pub fn clear(&mut self) {
        self.due = None;
        self.first_pending = None;
        self.leading = false;
        self.settle = false;
    }

    /// 目前排定的查詢時間。
    #[must_use]
    pub const fn due(&self) -> Option<Instant> {
        self.due
    }

    /// 查詢時間已到時回傳 `true`（呼叫端接著要求查詢）；前緣查詢之後自動排定一次收尾比對。
    pub fn fire_if_due(&mut self, now: Instant) -> bool {
        if self.due.is_none_or(|due| now < due) {
            return false;
        }
        let was_leading = self.leading && !self.settle;
        self.first_pending = None;
        self.leading = false;
        self.settle = was_leading;
        self.due = was_leading.then(|| now + ICON_EVENT_MIN_GAP);
        self.last_fire = Some(now);
        true
    }
}

/// 事件種類（統計與除錯日誌用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum IconEventKind {
    /// `SHChangeNotify`（檔案新增、刪除、改名、更新）
    ShellNotify,
    /// `EVENT_OBJECT_REORDER`
    Reorder,
    /// `EVENT_OBJECT_LOCATIONCHANGE`（`LVM_SETITEMPOSITION`：拖移、自動排列、排序）
    LocationChange,
    /// `EVENT_SYSTEM_DRAGDROPEND`
    DragDropEnd,
}

/// 事件對桌面圖示位置的影響程度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventStrength {
    /// 圖示一定可能移動：合併後直接查詢
    Strong,
    /// 可能只是項目重新整理：合併後先比對圖示數量，有變才查詢
    CountCheck,
}

/// `SHChangeNotify` 事件代碼的影響程度（純函式；`None` 表示忽略）。
#[must_use]
pub fn shell_event_strength(event: u32) -> Option<EventStrength> {
    let event = event & !SHCNE_INTERRUPT.0;
    let strong = SHCNE_CREATE.0
        | SHCNE_DELETE.0
        | SHCNE_RENAMEITEM.0
        | SHCNE_RENAMEFOLDER.0
        | SHCNE_MKDIR.0
        | SHCNE_RMDIR.0;
    if event & strong != 0 {
        Some(EventStrength::Strong)
    } else if event & SHCNE_UPDATEDIR.0 != 0 {
        Some(EventStrength::CountCheck)
    } else {
        None
    }
}

/// `WinEvent` 種類的影響程度（純函式）。
#[must_use]
pub const fn win_event_strength(kind: IconEventKind) -> EventStrength {
    match kind {
        IconEventKind::ShellNotify
        | IconEventKind::Reorder
        | IconEventKind::LocationChange
        | IconEventKind::DragDropEnd => EventStrength::Strong,
    }
}

/// 只有「需比對數量」的事件時，是否要查詢：數量取不到（Explorer 忙碌）時保守查詢（純函式）。
#[must_use]
pub fn count_changed(last: Option<usize>, now: Option<usize>) -> bool {
    match now {
        None => true,
        Some(count) => last != Some(count),
    }
}

static EVENT_COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// 送到本行程的 `WinEvent` 回呼次數（含被篩掉的；量測掛勾本身的喚醒成本）。
static RAW_WIN_EVENTS: AtomicU64 = AtomicU64::new(0);

/// 行程啟動以來收到的 `WinEvent` 回呼次數（含被篩掉的）。
#[must_use]
pub fn raw_win_event_count() -> u64 {
    RAW_WIN_EVENTS.load(Ordering::Relaxed)
}

/// 合併後因圖示數量沒變而略過的查詢次數。
static SKIPPED_CHECKS: AtomicU64 = AtomicU64::new(0);

/// 行程啟動以來，合併後比對圖示數量沒變而略過查詢的次數。
#[must_use]
pub fn skipped_icon_checks() -> u64 {
    SKIPPED_CHECKS.load(Ordering::Relaxed)
}

/// 行程啟動以來各種桌面圖示事件的次數（依 [`IconEventKind`] 順序）。
#[must_use]
pub fn icon_event_counts() -> [u64; 4] {
    let mut out = [0; 4];
    for (slot, counter) in out.iter_mut().zip(EVENT_COUNTS.iter()) {
        *slot = counter.load(Ordering::Relaxed);
    }
    out
}

const WM_EVENTS_STOP: u32 = WM_APP + 0x110;
const WM_EVENTS_REREGISTER: u32 = WM_APP + 0x111;
const WM_EVENTS_PAUSE: u32 = WM_APP + 0x113;
const WM_EVENTS_RESUME: u32 = WM_APP + 0x114;
const WM_SHELL_NOTIFY: u32 = WM_APP + 0x112;
const EVENTS_WINDOW_CLASS: PCWSTR = w!("DeskKitIconEventsWindow");
/// 結束時等待事件執行緒的上限。
const STOP_GRACE: Duration = Duration::from_millis(300);

/// 事件執行緒上的狀態（回呼函式沒有使用者資料參數，以執行緒區域變數存放）。
#[derive(Default)]
struct ThreadState {
    coalescer: EventCoalescer,
    listview: isize,
    taskbar_created: u32,
    reregister: bool,
    /// 目前合併中的事件裡有沒有 [`EventStrength::Strong`]
    pending_strong: bool,
    /// 上一次確認的圖示數量
    item_count: Option<usize>,
    /// 暫停要求（`Some(true)` 暫停、`Some(false)` 恢復；由迴圈套用）
    pause_request: Option<bool>,
}

thread_local! {
    static STATE: RefCell<ThreadState> = RefCell::new(ThreadState::default());
}

fn note_event(kind: IconEventKind, strength: EventStrength) {
    if let Some(counter) = EVENT_COUNTS.get(kind as usize) {
        counter.fetch_add(1, Ordering::Relaxed);
    }
    tracing::trace!(?kind, ?strength, "桌面圖示事件");
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        let strong = strength == EventStrength::Strong;
        st.pending_strong |= strong;
        let _ = st.coalescer.on_event(Instant::now(), strong);
    });
}

/// `LVM_GETITEMCOUNT`（`LVM_FIRST + 4`；回傳值即數量，不傳遞任何指標）。
const LVM_GETITEMCOUNT: u32 = 0x1000 + 4;
/// 查詢圖示數量的逾時（Explorer 忙碌時不卡住事件執行緒）。
const ITEM_COUNT_TIMEOUT_MS: u32 = 200;

/// 桌面清單檢視目前的圖示數量；取不到（視窗失效、Explorer 沒回應）時 `None`。
fn listview_item_count(listview: isize) -> Option<usize> {
    if listview == 0 {
        return None;
    }
    let mut result = 0usize;
    // SAFETY: 對 Explorer 的清單檢視送出不帶任何指標的查詢訊息；`SMTO_BLOCK` 等待期間不處理其他
    // 訊息（避免回呼重入），`SMTO_ABORTIFHUNG` 與逾時確保 Explorer 卡住時最多等 200 ms。
    let ok = unsafe {
        SendMessageTimeoutW(
            HWND(listview as *mut c_void),
            LVM_GETITEMCOUNT,
            WPARAM(0),
            LPARAM(0),
            SMTO_BLOCK | SMTO_ABORTIFHUNG,
            ITEM_COUNT_TIMEOUT_MS,
            Some(&raw mut result),
        )
    };
    (ok.0 != 0).then_some(result)
}

/// 合併時間到：決定要不要真的查詢（只有「需比對數量」的事件且數量沒變時略過）。
fn should_query_after_coalesce() -> bool {
    let (strong, listview, last) = STATE.with(|s| {
        let mut st = s.borrow_mut();
        (
            std::mem::take(&mut st.pending_strong),
            st.listview,
            st.item_count,
        )
    });
    let now = listview_item_count(listview);
    STATE.with(|s| s.borrow_mut().item_count = now);
    if strong || count_changed(last, now) {
        return true;
    }
    SKIPPED_CHECKS.fetch_add(1, Ordering::Relaxed);
    tracing::trace!(count = ?now, "桌面圖示數量沒變：略過查詢");
    false
}

/// 執行中的事件來源；`Drop` 時停止執行緒並解除所有註冊。
pub(crate) struct IconEventSource {
    thread_id: Arc<AtomicU32>,
    handle: Option<JoinHandle<()>>,
}

impl IconEventSource {
    /// 啟動事件執行緒。`on_change` 在事件合併後呼叫（在事件執行緒上）；`active` 反映兩種註冊是否都成功。
    pub(crate) fn spawn(
        on_change: impl Fn() + Send + 'static,
        active: Arc<AtomicBool>,
        thread_id: Arc<AtomicU32>,
        paused: Arc<AtomicBool>,
    ) -> Option<Self> {
        let thread_id_bg = Arc::clone(&thread_id);
        let handle = thread::Builder::new()
            .name("deskkit-icon-events".to_string())
            .spawn(move || event_thread(&on_change, &active, &thread_id_bg, &paused))
            .ok()?;
        Some(Self {
            thread_id,
            handle: Some(handle),
        })
    }
}

/// 要求事件執行緒重新註冊（查詢失敗、Explorer 可能已重新啟動）；執行緒尚未啟動時不做事。
pub(crate) fn request_reregister(thread_id: &AtomicU32) {
    post_to(thread_id.load(Ordering::Acquire), WM_EVENTS_REREGISTER);
}

/// 暫停（解除所有註冊，暫停中 Explorer 的事件不再喚醒事件執行緒）或恢復（重新註冊）。
///
/// 要求先記在 `flag`：事件執行緒還沒啟動（ID 仍為 0）時不會遺失，執行緒啟動時讀取。
pub(crate) fn request_paused(thread_id: &AtomicU32, flag: &AtomicBool, paused: bool) {
    let msg = if paused {
        WM_EVENTS_PAUSE
    } else {
        WM_EVENTS_RESUME
    };
    if let Some(id) = latch_pause(flag, thread_id, paused) {
        post_to(id, msg);
    }
}

/// 記下最新的暫停要求；事件執行緒已啟動時回傳要通知的執行緒 ID（純邏輯）。
///
/// 與 [`announce_thread`] 都用 `SeqCst`：要求端先寫旗標再讀 ID、執行緒先寫 ID 再讀旗標，
/// 兩者至少有一方看得到對方，要求不會在啟動期間遺失。
fn latch_pause(flag: &AtomicBool, thread_id: &AtomicU32, paused: bool) -> Option<u32> {
    flag.store(paused, Ordering::SeqCst);
    let id = thread_id.load(Ordering::SeqCst);
    (id != 0).then_some(id)
}

/// 事件執行緒啟動時登記自己的 ID，並回傳啟動前是否已收到暫停要求（純邏輯）。
fn announce_thread(flag: &AtomicBool, thread_id: &AtomicU32, id: u32) -> bool {
    thread_id.store(id, Ordering::SeqCst);
    flag.load(Ordering::SeqCst)
}

fn post_to(thread_id: u32, msg: u32) {
    if thread_id != 0 {
        // SAFETY: 投遞到事件執行緒的訊息佇列；執行緒已結束時呼叫失敗並被忽略。
        unsafe {
            let _ = PostThreadMessageW(thread_id, msg, WPARAM(0), LPARAM(0));
        }
    }
}

impl Drop for IconEventSource {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let started = Instant::now();
            // 執行緒可能還沒建立訊息佇列（投遞失敗）：等待期間重複投遞停止要求
            while !handle.is_finished() && started.elapsed() < STOP_GRACE {
                post_to(self.thread_id.load(Ordering::Acquire), WM_EVENTS_STOP);
                thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

/// 兩種註冊（`Drop` 時解除）。
struct Registrations {
    shell_id: u32,
    hooks: Vec<HWINEVENTHOOK>,
}

impl Registrations {
    fn complete(&self) -> bool {
        self.shell_id != 0 && self.hooks.len() == WIN_EVENT_RANGES.len()
    }
}

impl Drop for Registrations {
    fn drop(&mut self) {
        // SAFETY: 解除本執行緒先前成功建立的註冊；每個代碼只解除一次。
        unsafe {
            if self.shell_id != 0 && !SHChangeNotifyDeregister(self.shell_id).as_bool() {
                tracing::debug!(id = self.shell_id, "SHChangeNotifyDeregister 失敗");
            }
            for hook in self.hooks.drain(..) {
                let _ = UnhookWinEvent(hook);
            }
        }
    }
}

/// 以 `CoTaskMemFree` 釋放的 PIDL。
struct OwnedPidl(*mut ITEMIDLIST);

impl Drop for OwnedPidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 由 `SHGetKnownFolderIDList` 以 COM task allocator 配置。
            unsafe { CoTaskMemFree(Some(self.0.cast::<c_void>())) };
        }
    }
}

const SHELL_EVENTS: u32 = SHCNE_CREATE.0
    | SHCNE_DELETE.0
    | SHCNE_RENAMEITEM.0
    | SHCNE_RENAMEFOLDER.0
    | SHCNE_MKDIR.0
    | SHCNE_RMDIR.0
    | SHCNE_UPDATEDIR.0;

fn register_shell_notify(hwnd: HWND) -> u32 {
    let pidls: Vec<OwnedPidl> = [FOLDERID_Desktop, FOLDERID_PublicDesktop]
        .iter()
        .filter_map(|id| {
            // SAFETY: 查詢已知資料夾的 PIDL；成功時由 `OwnedPidl` 釋放。
            unsafe {
                SHGetKnownFolderIDList(id, u32::try_from(KF_FLAG_DEFAULT.0).unwrap_or(0), None)
            }
            .ok()
            .filter(|p| !p.is_null())
            .map(OwnedPidl)
        })
        .collect();
    if pidls.is_empty() {
        return 0;
    }
    let entries: Vec<SHChangeNotifyEntry> = pidls
        .iter()
        .map(|p| SHChangeNotifyEntry {
            pidl: p.0,
            fRecursive: false.into(),
        })
        .collect();
    // SAFETY: `entries` 與其 PIDL 在呼叫期間有效（系統於註冊時複製）；通知以 `WM_SHELL_NOTIFY`
    // 送到本執行緒擁有的 `hwnd`。
    unsafe {
        SHChangeNotifyRegister(
            hwnd,
            SHCNRF_SOURCE(SHCNRF_ShellLevel.0 | SHCNRF_InterruptLevel.0 | SHCNRF_NewDelivery.0),
            i32::from_ne_bytes(SHELL_EVENTS.to_ne_bytes()),
            WM_SHELL_NOTIFY,
            i32::try_from(entries.len()).unwrap_or(0),
            entries.as_ptr(),
        )
    }
}

/// 桌面清單檢視視窗（`SHELLDLL_DefView` 下的 `SysListView32`）。
fn desktop_listview() -> Option<HWND> {
    let shell = locate_desktop_shell().ok()?;
    // SAFETY: 唯讀查詢子視窗。
    unsafe {
        FindWindowExW(
            Some(shell.shell_dll_def_view),
            None,
            w!("SysListView32"),
            PCWSTR::null(),
        )
    }
    .ok()
    .filter(|h| !h.0.is_null())
}

/// 掛勾的 `WinEvent` 範圍。新增與刪除由 `SHChangeNotify` 涵蓋，不掛 `CREATE`／`DESTROY`
/// （Explorer 重新整理項目時會大量送出）。`LOCATIONCHANGE` 是 comctl32 對 `LVM_SETITEMPOSITION`
/// 送出的事件：拖移、自動排列、排序與圖示大小改變都靠它（系統不保證送出 `DRAGDROPEND`）。
const WIN_EVENT_RANGES: [(u32, u32); 3] = [
    (EVENT_OBJECT_REORDER, EVENT_OBJECT_REORDER),
    (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
    (EVENT_SYSTEM_DRAGDROPEND, EVENT_SYSTEM_DRAGDROPEND),
];

/// 游標與插入點的 `LOCATIONCHANGE`（重新命名時的插入點）與圖示位置無關。
const OBJID_CARET: i32 = -8;
const OBJID_CURSOR: i32 = -9;

fn register_win_events(listview: HWND) -> Vec<HWINEVENTHOOK> {
    let mut pid = 0u32;
    // SAFETY: 唯讀查詢視窗所屬的行程與執行緒。
    let tid = unsafe { GetWindowThreadProcessId(listview, Some(&raw mut pid)) };
    if tid == 0 || pid == 0 {
        return Vec::new();
    }
    WIN_EVENT_RANGES
        .iter()
        .filter_map(|&(min, max)| {
            // SAFETY: Out-of-context 掛勾（不載入任何 DLL 到 Explorer）：通知以訊息送回本執行緒，
            // 由本執行緒的訊息等待迴圈分派到 `win_event_proc`。
            let hook = unsafe {
                SetWinEventHook(
                    min,
                    max,
                    None,
                    Some(win_event_proc),
                    pid,
                    tid,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            (!hook.0.is_null()).then_some(hook)
        })
        .collect()
}

fn register_all(hwnd: HWND) -> Registrations {
    let shell_id = register_shell_notify(hwnd);
    let listview = desktop_listview();
    let listview_raw = listview.map_or(0, |h| h.0 as isize);
    let count = listview_item_count(listview_raw);
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.listview = listview_raw;
        st.item_count = count;
    });
    let hooks = listview.map(register_win_events).unwrap_or_default();
    let reg = Registrations { shell_id, hooks };
    if reg.complete() {
        tracing::debug!("桌面圖示事件已註冊：改為事件驅動，定期查詢固定為每 30 秒一次");
    } else {
        tracing::warn!(
            shell_notify = reg.shell_id != 0,
            win_event_hooks = reg.hooks.len(),
            "桌面圖示事件註冊不完整：維持定期查詢"
        );
    }
    reg
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    RAW_WIN_EVENTS.fetch_add(1, Ordering::Relaxed);
    let listview = STATE.with(|s| s.borrow().listview);
    if listview == 0 || hwnd.0 as isize != listview {
        return;
    }
    let kind = match event {
        EVENT_OBJECT_REORDER => IconEventKind::Reorder,
        EVENT_OBJECT_LOCATIONCHANGE if id_object != OBJID_CARET && id_object != OBJID_CURSOR => {
            IconEventKind::LocationChange
        }
        EVENT_SYSTEM_DRAGDROPEND => IconEventKind::DragDropEnd,
        _ => return,
    };
    note_event(kind, win_event_strength(kind));
}

unsafe extern "system" fn events_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_SHELL_NOTIFY {
        let mut event = 0i32;
        // SAFETY: `SHCNRF_NewDelivery`：wParam 為共用記憶體控制代碼、lParam 為行程 ID；只取事件代碼，
        // 鎖定後立即解鎖以釋放系統配置的通知資料。
        unsafe {
            let lock = SHChangeNotification_Lock(
                HANDLE(wparam.0 as *mut c_void),
                u32::try_from(lparam.0).unwrap_or(0),
                None,
                Some(&raw mut event),
            );
            if !lock.is_invalid() {
                let _ = SHChangeNotification_Unlock(lock);
            }
        }
        let code = u32::from_ne_bytes(event.to_ne_bytes());
        // 取不到代碼（0）時保守視為需要比對數量
        let strength = if code == 0 {
            Some(EventStrength::CountCheck)
        } else {
            shell_event_strength(code)
        };
        tracing::trace!(event = format_args!("{code:#x}"), "SHChangeNotify");
        if let Some(strength) = strength {
            note_event(IconEventKind::ShellNotify, strength);
        }
        return LRESULT(0);
    }
    let taskbar_created = STATE.with(|s| s.borrow().taskbar_created);
    if taskbar_created != 0 && msg == taskbar_created {
        STATE.with(|s| s.borrow_mut().reregister = true);
    }
    // SAFETY: 其餘訊息交給系統預設處理。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_events_window() -> Option<HWND> {
    // SAFETY: 註冊視窗類別並建立不可見的頂層工具視窗（不用 message-only 視窗：
    // 它收不到 `TaskbarCreated` 廣播）；視窗由本執行緒在結束前銷毀。
    unsafe {
        let hinstance = GetModuleHandleW(PCWSTR::null()).ok()?;
        let wc = WNDCLASSEXW {
            cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
            lpfnWndProc: Some(events_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: EVENTS_WINDOW_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&raw const wc);
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        STATE.with(|s| s.borrow_mut().taskbar_created = taskbar_created);
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            EVENTS_WINDOW_CLASS,
            w!("DeskKit Icon Events"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
        .ok()
        .filter(|h| !h.0.is_null())
    }
}

/// 等待下一則訊息或合併器的查詢時間；收到停止要求時回傳 `false`。
fn pump_until_next(due: Option<Instant>) -> bool {
    let timeout = due.map_or(u32::MAX, |at| {
        let ms = at.saturating_duration_since(Instant::now()).as_millis();
        u32::try_from(ms).unwrap_or(u32::MAX - 1)
    });
    let mut msg = MSG::default();
    // SAFETY: 標準訊息等待與分派（本執行緒擁有事件視窗與 WinEvent 掛勾，回呼在此分派）。
    unsafe {
        let _ = MsgWaitForMultipleObjects(None, false, timeout, QS_ALLINPUT);
        while PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            match msg.message {
                WM_EVENTS_STOP => return false,
                WM_EVENTS_REREGISTER => STATE.with(|s| s.borrow_mut().reregister = true),
                WM_EVENTS_PAUSE => STATE.with(|s| s.borrow_mut().pause_request = Some(true)),
                WM_EVENTS_RESUME => STATE.with(|s| s.borrow_mut().pause_request = Some(false)),
                _ => {
                    let _ = TranslateMessage(&raw const msg);
                    DispatchMessageW(&raw const msg);
                }
            }
        }
    }
    true
}

/// 事件迴圈的等待期限：暫停中一律無限等待（只被停止、恢復等訊息叫醒）。
const fn paused_wait_due(paused: bool, due: Option<Instant>) -> Option<Instant> {
    if paused { None } else { due }
}

fn clear_pending() {
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.coalescer.clear();
        st.pending_strong = false;
    });
}

fn listview_stale() -> bool {
    let listview = STATE.with(|s| s.borrow().listview);
    // SAFETY: `IsWindow` 只檢查代碼是否仍指向存在的視窗。
    listview != 0 && !unsafe { IsWindow(Some(HWND(listview as *mut c_void))) }.as_bool()
}

fn event_thread(
    on_change: &dyn Fn(),
    active: &AtomicBool,
    thread_id: &AtomicU32,
    paused_flag: &AtomicBool,
) {
    let _com = ComScopeGuard::enter_sta();
    // SAFETY: 無參數查詢目前執行緒 ID。
    let started_paused = announce_thread(paused_flag, thread_id, unsafe { GetCurrentThreadId() });
    let Some(first_window) = create_events_window() else {
        tracing::warn!("無法建立桌面圖示事件視窗：維持定期查詢");
        return;
    };
    // 暫停中連同事件視窗一起銷毀：實測 `SHChangeNotifyDeregister` 之後 Explorer 仍持續投遞
    // `SHCNE_UPDATEDIR` 到原本的視窗（每 1～3 秒一次），視窗不在了投遞就直接失敗，不會喚醒本執行緒
    let mut hwnd = first_window;
    let mut reg = if started_paused {
        // 啟動期間已要求暫停（例如一啟動就全部隱藏）：先不註冊，恢復時再建立
        // SAFETY: 銷毀本執行緒剛建立的事件視窗（恢復時重新建立）。
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        tracing::debug!("桌面圖示事件：啟動時已在暫停中，延後註冊");
        None
    } else {
        Some(register_all(hwnd))
    };
    active.store(
        reg.as_ref().is_some_and(Registrations::complete),
        Ordering::Release,
    );
    loop {
        // 暫停中不設逾時：解除註冊前已排入佇列的事件仍可能在暫停後分派，不能讓它們的到期時間
        // 變成 0 ms 逾時（暫停中不會觸發查詢，否則會一直立即返回而空轉）
        let due = paused_wait_due(reg.is_none(), STATE.with(|s| s.borrow().coalescer.due()));
        if !pump_until_next(due) {
            break;
        }
        match STATE.with(|s| s.borrow_mut().pause_request.take()) {
            // 暫停（隱藏、鎖定、睡眠、全螢幕）：解除所有註冊，Explorer 的事件不再喚醒本執行緒；
            // 恢復時重新註冊（監看執行緒恢復時本來就會查詢一次）
            Some(true) if reg.is_some() => {
                drop(reg.take());
                // SAFETY: 銷毀本執行緒建立的事件視窗（恢復時重新建立）。
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                clear_pending();
                tracing::debug!("桌面圖示事件：暫停中解除註冊並關閉事件視窗");
                continue;
            }
            Some(false) if reg.is_none() => {
                let Some(window) = create_events_window() else {
                    tracing::warn!("無法重新建立桌面圖示事件視窗：維持定期查詢");
                    active.store(false, Ordering::Release);
                    continue;
                };
                hwnd = window;
                reg = Some(register_all(hwnd));
                active.store(
                    reg.as_ref().is_some_and(Registrations::complete),
                    Ordering::Release,
                );
                continue;
            }
            _ => {}
        }
        if reg.is_none() {
            // 暫停中分派到的殘留事件：丟棄（恢復時監看執行緒本來就會查詢一次）
            clear_pending();
            continue;
        }
        let reregister =
            STATE.with(|s| std::mem::take(&mut s.borrow_mut().reregister)) || listview_stale();
        if reregister {
            drop(reg.take());
            reg = Some(register_all(hwnd));
            active.store(
                reg.as_ref().is_some_and(Registrations::complete),
                Ordering::Release,
            );
            // Explorer 剛重新啟動：圖示可能整個重排，查詢一次
            STATE.with(|s| {
                let mut st = s.borrow_mut();
                st.pending_strong = true;
                let _ = st.coalescer.on_event(Instant::now(), true);
            });
        }
        if STATE.with(|s| s.borrow_mut().coalescer.fire_if_due(Instant::now()))
            && should_query_after_coalesce()
        {
            on_change();
        }
    }
    let window_alive = reg.is_some();
    drop(reg);
    active.store(false, Ordering::Release);
    if window_alive {
        // SAFETY: 銷毀本執行緒建立的事件視窗（暫停中已銷毀時不重複呼叫）。
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalescer_debounces_a_burst_of_weak_events_and_caps_the_delay() {
        let t0 = Instant::now();
        let mut c = EventCoalescer::default();
        assert_eq!(c.on_event(t0, false), Some(t0 + ICON_EVENT_DEBOUNCE));
        // 連續的資料夾更新：最後一個事件後 250 ms，但從第一個事件起最多 1 秒
        for i in 1..=20u64 {
            let _ = c.on_event(t0 + Duration::from_millis(100 * i), false);
        }
        assert_eq!(c.due(), Some(t0 + ICON_EVENT_MAX_DELAY));
        assert!(!c.fire_if_due(t0 + Duration::from_millis(999)));
        assert!(c.fire_if_due(t0 + ICON_EVENT_MAX_DELAY));
        assert_eq!(c.due(), None, "後緣批次不排收尾比對");
        assert!(!c.fire_if_due(t0 + Duration::from_secs(5)), "只觸發一次");
    }

    #[test]
    fn strong_events_fire_on_the_leading_edge_then_settle_once() {
        let t0 = Instant::now();
        let mut c = EventCoalescer::default();
        // 新增檔案／移動圖示：立即查詢
        assert_eq!(c.on_event(t0, true), Some(t0));
        // 同一批的後續事件（強或弱）不延後它
        assert_eq!(c.on_event(t0, false), Some(t0));
        assert!(c.fire_if_due(t0));
        // 前緣之後排一次收尾比對
        let settle = t0 + ICON_EVENT_MIN_GAP;
        assert_eq!(c.due(), Some(settle));
        assert!(c.fire_if_due(settle));
        assert_eq!(c.due(), None, "收尾比對不再自我延續");
        // 已排定弱事件時來了強事件：提前到最小間隔允許的最早時間
        let t1 = settle + Duration::from_secs(5);
        let _ = c.on_event(t1, false);
        assert_eq!(
            c.on_event(t1 + Duration::from_millis(10), true),
            Some(t1 + Duration::from_millis(10))
        );
    }

    #[test]
    fn a_pause_requested_before_the_thread_starts_is_not_lost() {
        let flag = AtomicBool::new(false);
        let thread_id = AtomicU32::new(0);
        // 啟動期間（ID 仍為 0）就要求暫停：不投遞，但記在旗標上
        assert_eq!(latch_pause(&flag, &thread_id, true), None);
        // 執行緒啟動時讀到暫停要求，不註冊
        assert!(announce_thread(&flag, &thread_id, 42));
        // 之後的要求直接投遞到執行緒
        assert_eq!(latch_pause(&flag, &thread_id, false), Some(42));
        assert!(!flag.load(Ordering::SeqCst));
    }

    #[test]
    fn paused_event_loop_never_times_out_on_stale_events() {
        let t0 = Instant::now();
        let mut c = EventCoalescer::default();
        // 解除註冊前已排入的事件在暫停後才分派：到期時間已過
        let _ = c.on_event(t0, true);
        assert_eq!(paused_wait_due(true, c.due()), None, "暫停中無限等待");
        assert_eq!(paused_wait_due(false, c.due()), Some(t0));
        c.clear();
        assert_eq!(c.due(), None);
    }

    #[test]
    fn coalescer_keeps_queries_at_least_half_a_second_apart() {
        let t0 = Instant::now();
        let mut c = EventCoalescer::default();
        let _ = c.on_event(t0, false);
        assert!(c.fire_if_due(t0 + ICON_EVENT_DEBOUNCE));
        let fired_at = t0 + ICON_EVENT_DEBOUNCE;
        // 緊接著又有事件（即使是強事件）：最快在上次查詢後 500 ms
        let next = c.on_event(fired_at + Duration::from_millis(10), true);
        assert_eq!(next, Some(fired_at + ICON_EVENT_MIN_GAP));
        // 拖移中連續的位置事件：前緣查詢後最多每 500 ms 一次
        assert!(c.fire_if_due(fired_at + ICON_EVENT_MIN_GAP));
        let second = fired_at + ICON_EVENT_MIN_GAP;
        let next = c.on_event(second + Duration::from_millis(1), true);
        assert_eq!(next, Some(second + ICON_EVENT_MIN_GAP));
    }

    #[test]
    fn only_structural_shell_events_always_query() {
        for strong in [
            SHCNE_CREATE,
            SHCNE_DELETE,
            SHCNE_RENAMEITEM,
            SHCNE_MKDIR,
            SHCNE_RMDIR,
        ] {
            assert_eq!(
                shell_event_strength(strong.0 | SHCNE_INTERRUPT.0),
                Some(EventStrength::Strong)
            );
        }
        assert_eq!(
            shell_event_strength(SHCNE_UPDATEDIR.0),
            Some(EventStrength::CountCheck)
        );
        // 項目內容更新不影響圖示位置
        assert_eq!(
            shell_event_strength(windows::Win32::UI::Shell::SHCNE_UPDATEITEM.0),
            None
        );
        assert_eq!(
            win_event_strength(IconEventKind::LocationChange),
            EventStrength::Strong
        );
        assert_eq!(
            win_event_strength(IconEventKind::Reorder),
            EventStrength::Strong
        );
    }

    #[test]
    fn count_check_queries_only_when_the_icon_count_changes_or_is_unknown() {
        assert!(!count_changed(Some(7), Some(7)), "項目重新整理：略過");
        assert!(count_changed(Some(7), Some(8)), "新增圖示");
        assert!(count_changed(None, Some(7)), "之前不知道數量");
        assert!(count_changed(Some(7), None), "Explorer 沒回應：保守查詢");
    }

    #[test]
    fn event_source_starts_and_stops_promptly() {
        let active = Arc::new(AtomicBool::new(false));
        let thread_id = Arc::new(AtomicU32::new(0));
        let source = IconEventSource::spawn(
            || {},
            Arc::clone(&active),
            Arc::clone(&thread_id),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(source.is_some());
        thread::sleep(Duration::from_millis(100));
        request_reregister(&thread_id);
        let started = Instant::now();
        drop(source);
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
