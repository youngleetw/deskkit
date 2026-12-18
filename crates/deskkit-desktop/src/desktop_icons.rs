//! Windows 桌面圖標位置合法查詢（透過 Shell COM `IShellWindows` → `SWC_DESKTOP` → `IFolderView::GetItemPosition`）。
//!
//! 嚴格遵守 `ENGINEERING_STANDARDS.md` 第 3.6 節與 `AGENTS.md` 不可妥協底線：
//! - **100% 使用公開合法 Windows Shell COM 介面**，絕不對 `explorer.exe` 使用 `OpenProcess`、`VirtualAllocEx`、
//!   `WriteProcessMemory` 或 `ReadProcessMemory` 等跨行程記憶體操作；
//! - 所有 COM 指標、`ITEMIDLIST` (`CoTaskMemFree`) 與 `CoUninitialize` 生命週期均以 RAII 嚴格管理。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::Foundation::{POINT, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CSIDL_DESKTOP, FOLDERVIEWMODE, IFolderView, IFolderView2, IShellBrowser, IShellWindows,
    SID_STopLevelBrowser, SVGIO_ALLVIEW, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, PostThreadMessageW, WM_APP};
use windows::core::{Interface, PCWSTR, w};

use crate::desktop_icon_events::{IconEventSource, request_paused, request_reregister};
use crate::grid::RectI32;
use crate::host::{DesktopShellHandles, locate_desktop_shell};

/// 單次查詢安全上限，防止異常桌面項目數造成延遲。
const MAX_DESKTOP_ICONS: i32 = 256;
/// 圖示四周安全保護外距 (px)，確保小工具邊緣不貼近桌面圖示陰影或文字。
const ICON_SAFE_MARGIN_PX: i32 = 6;
/// 無法取得桌面網格間距時的保守預設圖示格寬高 (px)。
const DEFAULT_ICON_CELL_W: i32 = 76;
const DEFAULT_ICON_CELL_H: i32 = 96;

/// RAII 封裝 COM 初始化（STA 或 MTA），僅在本次呼叫實際初始化成功時於離開作用域呼叫 `CoUninitialize`。
pub(crate) struct ComScopeGuard {
    should_uninit: bool,
}

impl ComScopeGuard {
    pub(crate) fn enter_sta() -> Option<Self> {
        Self::enter(COINIT_APARTMENTTHREADED)
    }

    /// 背景執行緒使用 MTA：不需要訊息迴圈（STA 執行緒若不處理訊息，會拖住對它廣播的其他行程）。
    pub(crate) fn enter_mta() -> Option<Self> {
        Self::enter(COINIT_MULTITHREADED)
    }

    fn enter(model: windows::Win32::System::Com::COINIT) -> Option<Self> {
        // SAFETY: 呼叫標準 COM 初始化；若執行緒已初始化為相容/不相容模式皆正確分類處理。
        let hr = unsafe { CoInitializeEx(None, model) };
        if hr.is_ok() {
            Some(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // 執行緒已被其他元件以 MTA 初始化，仍可呼叫 out-of-proc LocalServer COM，但不得呼叫 CoUninitialize
            Some(Self {
                should_uninit: false,
            })
        } else {
            None
        }
    }
}

impl Drop for ComScopeGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: 與 `CoInitializeEx` 成對呼叫，僅在本次呼叫實際遞增 COM 參考計數時執行。
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// RAII 封裝由 `IFolderView::Item` 配置之 `ITEMIDLIST` 指標，確保透過 `CoTaskMemFree` 釋放。
struct PidlGuard(*mut ITEMIDLIST);

impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` 由 `IFolderView::Item` 以 COM task allocator 配置。
            unsafe {
                CoTaskMemFree(Some(self.0.cast::<c_void>()));
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// 替桌面圖示矩形加上安全保護邊距，避免小工具貼齊覆蓋圖示陰影或文字。
#[must_use]
pub(crate) const fn inflate_icon_rect(raw: RectI32, margin_px: i32) -> RectI32 {
    RectI32::new(
        raw.x - margin_px,
        raw.y - margin_px,
        raw.width + margin_px * 2,
        raw.height + margin_px * 2,
    )
}

/// 計算桌面圖示矩形清單的穩定指紋（用於背景低頻變動偵測，零額外配置）。
#[must_use]
pub(crate) fn desktop_icon_fingerprint(rects: &[RectI32]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x0100_0000_01b3);
    };
    mix(&mut hash, rects.len() as u64);
    for r in rects {
        for v in [r.x, r.y, r.width, r.height] {
            mix(&mut hash, u64::from(u32::from_ne_bytes(v.to_ne_bytes())));
        }
    }
    hash
}

/// 桌面圖示的原始排列資訊（全部來自公開 Shell COM 介面的唯讀查詢）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesktopIconLayout {
    /// 各圖示的位置（螢幕座標，實體像素）；`IFolderView::GetItemPosition` 回報的是圖示圖像的左上角
    pub positions: Vec<(i32, i32)>,
    /// 圖示格的寬高（`IFolderView::GetSpacing`；取不到時為保守預設值）
    pub cell: (i32, i32),
    /// 圖示圖像邊長（`IFolderView2::GetViewModeAndIconSize`；取不到時為 `None`）
    pub icon_size: Option<i32>,
}

impl DesktopIconLayout {
    /// 每個圖示實際佔用的格子（含安全邊距），供小工具放置時避讓。
    #[must_use]
    pub fn occupied_rects(&self) -> Vec<RectI32> {
        self.positions
            .iter()
            .map(|&pos| {
                inflate_icon_rect(
                    icon_cell_rect(pos, self.cell, self.icon_size),
                    ICON_SAFE_MARGIN_PX,
                )
            })
            .collect()
    }
}

/// 由圖示圖像左上角推回它所在的整個圖示格。
///
/// 圖示圖像在格子內水平置中，文字標籤會佔滿整個格寬；只從圖像左上角往右下延伸的話，
/// 標籤左半邊會落在保護範圍外、右側則多佔一截。已知圖像邊長時把格子往左推回
/// `(格寬 - 圖像邊長) / 2`（實機 Win11 26300、100% 縮放：格寬 77、圖像 48、位置 x = 14，推回後恰為 0）。
#[must_use]
pub(crate) const fn icon_cell_rect(
    pos: (i32, i32),
    cell: (i32, i32),
    icon_size: Option<i32>,
) -> RectI32 {
    let inset = match icon_size {
        Some(size) if size > 0 && size < cell.0 => (cell.0 - size) / 2,
        _ => 0,
    };
    RectI32::new(pos.0 - inset, pos.1, cell.0, cell.1)
}

/// 透過合法 Shell COM（`IShellWindows` → `SWC_DESKTOP` → `IFolderView::GetItemPosition`）
/// 查詢目前 Windows 桌面所有圖標的螢幕座標邊界矩形。
///
/// 全程不涉及任何跨行程記憶體存取或注入；若系統處於無頭 CI 環境或 `explorer.exe` 暫未就緒，
/// 安全回傳空 `Vec` 絕不崩潰或阻塞。
#[must_use]
pub fn enumerate_desktop_icon_rects(shell: Option<DesktopShellHandles>) -> Vec<RectI32> {
    query_desktop_icon_layout(shell).map_or_else(Vec::new, |layout| layout.occupied_rects())
}

/// 行程啟動以來的桌面圖示查詢次數（效能報告 `io.icon_queries`）。
static ICON_QUERIES: AtomicU64 = AtomicU64::new(0);
/// 行程啟動以來桌面圖示查詢的累計耗時（微秒）。
static ICON_QUERY_US: AtomicU64 = AtomicU64::new(0);

/// 行程啟動以來的桌面圖示查詢統計：（次數, 累計耗時微秒）。
#[must_use]
pub fn icon_query_stats() -> (u64, u64) {
    (
        ICON_QUERIES.load(Ordering::Relaxed),
        ICON_QUERY_US.load(Ordering::Relaxed),
    )
}

/// 查詢桌面圖示的原始排列資訊；無法取得桌面檢視時回傳 `None`。
#[must_use]
pub fn query_desktop_icon_layout(shell: Option<DesktopShellHandles>) -> Option<DesktopIconLayout> {
    let started = Instant::now();
    let layout = query_desktop_icon_layout_uncounted(shell);
    ICON_QUERIES.fetch_add(1, Ordering::Relaxed);
    tracing::trace!(
        icons = layout.as_ref().map(|l| l.positions.len()),
        elapsed_us = started.elapsed().as_micros(),
        "桌面圖示查詢"
    );
    ICON_QUERY_US.fetch_add(
        u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
        Ordering::Relaxed,
    );
    layout
}

fn query_desktop_icon_layout_uncounted(
    shell: Option<DesktopShellHandles>,
) -> Option<DesktopIconLayout> {
    let _com_guard = ComScopeGuard::enter_sta()?;

    let handles = shell.or_else(|| locate_desktop_shell().ok());

    // SAFETY: 全程透過公開 Windows Shell COM 介面（Out-of-proc `ShellWindows` LocalServer）進行唯讀查詢，
    // 所有 COM 介面均由智慧指標釋放，所有 `ITEMIDLIST` 皆以 `PidlGuard` 透過 `CoTaskMemFree` 釋放。
    unsafe {
        let shell_windows: IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).ok()?;

        let loc = VARIANT::from(i32::try_from(CSIDL_DESKTOP).unwrap_or(0));
        let empty = VARIANT::default();
        let mut desktop_hwnd: i32 = 0;

        let disp = shell_windows
            .FindWindowSW(
                &raw const loc,
                &raw const empty,
                SWC_DESKTOP,
                &raw mut desktop_hwnd,
                SWFO_NEEDDISPATCH,
            )
            .ok()?;

        let service_provider: IServiceProvider = disp.cast().ok()?;
        let browser: IShellBrowser = service_provider.QueryService(&SID_STopLevelBrowser).ok()?;
        let shell_view = browser.QueryActiveShellView().ok()?;
        let folder_view: IFolderView = shell_view.cast().ok()?;

        // 查詢桌面圖示網格間距作為每個圖示的合理佔位尺寸（並限制於安全區間防止極端值）
        let mut spacing = POINT::default();
        let cell =
            if folder_view.GetSpacing(&raw mut spacing).is_ok() && spacing.x > 24 && spacing.y > 24
            {
                (spacing.x.clamp(48, 440), spacing.y.clamp(56, 480))
            } else {
                (DEFAULT_ICON_CELL_W, DEFAULT_ICON_CELL_H)
            };

        // 圖示圖像邊長（用來把圖像左上角推回整個圖示格）
        let icon_size = shell_view.cast::<IFolderView2>().ok().and_then(|fv2| {
            let mut mode = FOLDERVIEWMODE::default();
            let mut size = 0i32;
            fv2.GetViewModeAndIconSize(&raw mut mode, &raw mut size)
                .ok()
                .and_then(|()| (size > 0).then_some(size))
        });

        let mut layout = DesktopIconLayout {
            positions: Vec::new(),
            cell,
            icon_size,
        };

        let raw_count = folder_view.ItemCount(SVGIO_ALLVIEW).ok()?;
        if raw_count <= 0 {
            return Some(layout);
        }
        let count = raw_count.min(MAX_DESKTOP_ICONS);

        // 找出圖示座標所屬的客戶區視窗（優先 `SysListView32`，否則退回 `SHELLDLL_DefView`）
        let coord_hwnd = handles.and_then(|h| {
            FindWindowExW(
                Some(h.shell_dll_def_view),
                None,
                w!("SysListView32"),
                PCWSTR::null(),
            )
            .ok()
            .filter(|lv| !lv.0.is_null())
            .or(Some(h.shell_dll_def_view))
        });

        layout
            .positions
            .reserve(usize::try_from(count).unwrap_or(0));
        for idx in 0..count {
            let Ok(pidl_raw) = folder_view.Item(idx) else {
                continue;
            };
            if pidl_raw.is_null() {
                continue;
            }
            let pidl = PidlGuard(pidl_raw);

            let Ok(mut pt) = folder_view.GetItemPosition(pidl.0) else {
                continue;
            };

            if let Some(hwnd) = coord_hwnd {
                let mut pts = [pt];
                let _ = MapWindowPoints(Some(hwnd), None, &mut pts);
                pt = pts[0];
            }
            layout.positions.push((pt.x, pt.y));
        }

        Some(layout)
    }
}

/// 背景圖示查詢有新結果時投遞給 UI 執行緒的執行緒訊息（`WM_APP + 0x102`），只用來喚醒主迴圈。
pub(crate) const WM_APP_DESKTOP_ICONS: u32 = WM_APP + 0x102;

/// 桌面圖示變動偵測的基本輪詢間隔。
const ICON_POLL_BASE: Duration = Duration::from_millis(2500);
/// 長時間沒有變動時的最長輪詢間隔（指數退避上限）。使用者操作（拖移、重新排列、螢幕改變、
/// 恢復顯示）都會立即查詢，因此閒置時拉長到 30 秒不影響反應速度，只減少對 Explorer 的跨行程呼叫。
const ICON_POLL_MAX: Duration = Duration::from_secs(30);
/// 桌面圖示事件（`SHChangeNotify` + `WinEvent`）都註冊成功時的保險輪詢間隔（`FP-13`）：
/// 變動由事件即時觸發，定期查詢只為了萬一漏掉的事件。拖移、自動排列、排序與圖示大小改變是否
/// 都會送出 `LOCATIONCHANGE`／`REORDER` 尚未在實機確認前，維持與沒有事件時的退避上限相同（30 秒），
/// 漏掉的移動最晚 30 秒內補上（與事件化之前相同）。
pub const ICON_POLL_WITH_EVENTS: Duration = ICON_POLL_MAX;
/// 連續幾次沒有變動後開始拉長間隔。
const STABLE_POLLS_BEFORE_BACKOFF: u32 = 4;
/// 結束時等待查詢執行緒的上限；Explorer 卡住時不等它（行程結束時系統回收）。
const WATCHER_STOP_GRACE: Duration = Duration::from_millis(300);

/// 下一次輪詢間隔：有變動時回到基本間隔，連續沒有變動時逐步加倍到上限（純函式，可單元測試）。
/// 事件來源運作中（`events_active`）時固定為 [`ICON_POLL_WITH_EVENTS`]。
#[must_use]
pub(crate) fn next_icon_poll_interval(
    current: Duration,
    changed: bool,
    stable_polls: u32,
    events_active: bool,
) -> Duration {
    if events_active {
        ICON_POLL_WITH_EVENTS
    } else if changed {
        ICON_POLL_BASE
    } else if stable_polls >= STABLE_POLLS_BEFORE_BACKOFF {
        current.saturating_mul(2).min(ICON_POLL_MAX)
    } else {
        current
    }
}

#[derive(Default)]
struct WatcherState {
    stop: bool,
    paused: bool,
    /// 明確要求重新查詢的累計次數（拖移開始、重新排列、螢幕改變）
    requested: u64,
    /// 已完成的最後一次要求編號
    completed: u64,
    /// 尚未被 UI 執行緒取走的新結果（只在內容改變時產生）
    pending: Option<Vec<RectI32>>,
    /// 最近一次成功查詢的結果
    latest: Vec<RectI32>,
    /// 最近一次查詢是否成功（失敗時 `latest` 是較舊的結果，不能當成「最新」交給呼叫端）
    last_query_ok: bool,
    last_fp: Option<u64>,
}

struct WatcherShared {
    state: Mutex<WatcherState>,
    cv: Condvar,
    /// `state.pending` 有值（讓 UI 執行緒每一幀免取鎖就能判斷）
    has_pending: AtomicBool,
    /// 事件來源的兩種註冊都成功（定期查詢退到 [`ICON_POLL_WITH_EVENTS`]）
    events_active: Arc<AtomicBool>,
    /// 事件來源執行緒 ID（查詢失敗時由輪詢執行緒要求它重新註冊）
    events_thread: Arc<AtomicU32>,
    /// 最新的暫停要求（事件執行緒啟動前的要求也不會遺失）
    events_paused: Arc<AtomicBool>,
}

impl WatcherShared {
    /// 事件觸發的查詢要求（暫停或停止中忽略）。
    fn request_unless_paused(&self) {
        let mut st = self.lock();
        if st.paused || st.stop {
            return;
        }
        st.requested = st.requested.wrapping_add(1);
        drop(st);
        self.cv.notify_all();
    }

    fn lock(&self) -> MutexGuard<'_, WatcherState> {
        // 狀態只含純資料：即使另一端在持鎖時 panic，資料仍一致，繼續使用
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// 在背景執行緒查詢桌面圖示位置（`FP-13`／`A10`）。
///
/// Shell COM 是跨行程呼叫，Explorer 忙碌或卡住時可能阻塞數秒；過去在 UI 執行緒每 2.5 秒查詢一次，
/// 會讓拖移小工具一起卡住。現在由獨立的 MTA 背景執行緒負責：
/// - 定期輪詢（沒有變動時由 2.5 秒逐步退到 30 秒），只在內容改變時通知 UI 執行緒；
/// - 暫停（隱藏、鎖定、睡眠、全螢幕）時完全不輪詢；
/// - UI 執行緒只讀取快取結果，需要最新結果的使用者操作以 [`Self::refresh_blocking`] 設定等待上限。
pub struct DesktopIconWatcher {
    shared: Arc<WatcherShared>,
    handle: Option<JoinHandle<()>>,
    events: Option<IconEventSource>,
}

impl DesktopIconWatcher {
    /// 在呼叫端（UI）執行緒上建立；新結果以 [`WM_APP_DESKTOP_ICONS`] 執行緒訊息喚醒呼叫端。
    #[must_use]
    pub fn spawn() -> Self {
        // SAFETY: 無參數查詢目前執行緒 ID。
        let ui_thread_id = unsafe { GetCurrentThreadId() };
        let shared = Arc::new(WatcherShared {
            state: Mutex::new(WatcherState::default()),
            cv: Condvar::new(),
            has_pending: AtomicBool::new(false),
            events_active: Arc::new(AtomicBool::new(false)),
            events_thread: Arc::new(AtomicU32::new(0)),
            events_paused: Arc::new(AtomicBool::new(false)),
        });
        // 事件驅動（`FP-13`）：桌面圖示變動時才查詢；暫停中忽略（恢復時本來就會查詢一次）
        let shared_events = Arc::clone(&shared);
        let events = IconEventSource::spawn(
            move || shared_events.request_unless_paused(),
            Arc::clone(&shared.events_active),
            Arc::clone(&shared.events_thread),
            Arc::clone(&shared.events_paused),
        );
        let shared_bg = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("deskkit-desktop-icons".to_string())
            .spawn(move || watcher_loop(&shared_bg, ui_thread_id))
            .ok();
        if handle.is_none() {
            tracing::warn!("無法建立桌面圖示查詢執行緒；小工具將不會自動避開桌面圖示");
        }
        Self {
            shared,
            handle,
            events,
        }
    }

    /// 桌面圖示事件是否正在運作（兩種註冊都成功）。
    #[must_use]
    pub fn events_active(&self) -> bool {
        self.shared.events_active.load(Ordering::Acquire)
    }

    /// 要求盡快重新查詢一次（不等待結果；結果改變時由 [`Self::take_update`] 取得）。
    pub fn request_refresh(&self) {
        let mut st = self.shared.lock();
        st.requested = st.requested.wrapping_add(1);
        drop(st);
        self.shared.cv.notify_all();
    }

    /// 要求重新查詢並最多等待 `timeout`。回傳（目前已知的圖示矩形, 是否在時限內取得最新結果）。
    /// Explorer 卡住時逾時並回傳上一次的結果，UI 執行緒最多停頓 `timeout`。
    #[must_use]
    pub fn refresh_blocking(&self, timeout: Duration) -> (Vec<RectI32>, bool) {
        let mut st = self.shared.lock();
        st.requested = st.requested.wrapping_add(1);
        let target = st.requested;
        self.shared.cv.notify_all();
        if self.handle.is_none() {
            return (st.latest.clone(), false);
        }
        let deadline = Instant::now() + timeout;
        while st.completed < target && !st.stop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            st = self
                .shared
                .cv
                .wait_timeout(st, deadline - now)
                .map_or_else(|e| e.into_inner().0, |(guard, _)| guard);
        }
        let fresh = st.completed >= target && st.last_query_ok;
        // 這次結果已直接交給呼叫端；不必再由主迴圈當作「變動」處理一次
        if fresh {
            st.pending = None;
            self.shared.has_pending.store(false, Ordering::Release);
        }
        (st.latest.clone(), fresh)
    }

    /// 取走上次取用後的新結果（只在桌面圖示實際改變時有值）。
    #[must_use]
    pub fn take_update(&self) -> Option<Vec<RectI32>> {
        // 每一幀都會呼叫：沒有新結果時不取鎖
        if !self.shared.has_pending.load(Ordering::Acquire) {
            return None;
        }
        let mut st = self.shared.lock();
        self.shared.has_pending.store(false, Ordering::Release);
        st.pending.take()
    }

    /// 暫停或恢復定期輪詢；恢復時立即查詢一次（暫停期間圖示可能已改變）。
    pub fn set_paused(&self, paused: bool) {
        let mut st = self.shared.lock();
        if st.paused == paused {
            return;
        }
        st.paused = paused;
        if !paused {
            st.requested = st.requested.wrapping_add(1);
        }
        drop(st);
        // 暫停中解除事件註冊：Explorer 的事件不再喚醒事件執行緒（恢復時重新註冊，監看執行緒會查詢一次）
        request_paused(
            &self.shared.events_thread,
            &self.shared.events_paused,
            paused,
        );
        self.shared.cv.notify_all();
    }
}

impl Drop for DesktopIconWatcher {
    fn drop(&mut self) {
        drop(self.events.take());
        self.shared.lock().stop = true;
        self.shared.cv.notify_all();
        if let Some(handle) = self.handle.take() {
            let started = Instant::now();
            while !handle.is_finished() && started.elapsed() < WATCHER_STOP_GRACE {
                thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                tracing::warn!("桌面圖示查詢仍在等待 Explorer 回應；不等待它結束");
            }
        }
    }
}

fn watcher_loop(shared: &WatcherShared, ui_thread_id: u32) {
    // 整條執行緒維持一個 MTA（不需訊息迴圈），避免每次查詢重新載入 COM；
    // `query_desktop_icon_layout` 內的 STA 初始化會得到 `RPC_E_CHANGED_MODE` 並沿用此 MTA
    let _com = ComScopeGuard::enter_mta();
    let mut interval = ICON_POLL_BASE;
    let mut stable_polls: u32 = 0;
    // 下一次定期查詢的時間點：無關的喚醒（暫停切換、其他通知）不會把它往後推
    let mut next_poll_at = Instant::now() + interval;
    loop {
        let target = {
            let mut st = shared.lock();
            loop {
                if st.stop {
                    return;
                }
                if st.requested != st.completed {
                    break;
                }
                if st.paused {
                    st = shared
                        .cv
                        .wait(st)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    continue;
                }
                let now = Instant::now();
                if now >= next_poll_at {
                    break;
                }
                let (guard, _) = shared
                    .cv
                    .wait_timeout(st, next_poll_at - now)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                st = guard;
            }
            st.requested
        };

        // 可能阻塞（Explorer 忙碌）：只阻塞這條執行緒
        let layout = query_desktop_icon_layout(None);

        if layout.is_none() {
            // Explorer 可能已重新啟動：事件來源重新註冊（下一次事件迴圈處理）
            request_reregister(&shared.events_thread);
        }
        let mut st = shared.lock();
        st.completed = target;
        st.last_query_ok = layout.is_some();
        let mut changed = false;
        if let Some(layout) = layout {
            let rects = layout.occupied_rects();
            let fp = desktop_icon_fingerprint(&rects);
            if st.last_fp != Some(fp) {
                changed = true;
                st.last_fp = Some(fp);
                st.latest.clone_from(&rects);
                st.pending = Some(rects);
                shared.has_pending.store(true, Ordering::Release);
            }
        }
        drop(st);
        shared.cv.notify_all();
        if changed {
            // SAFETY: 投遞到建立者（UI）執行緒的訊息佇列；執行緒已結束時呼叫失敗並被忽略。
            unsafe {
                let _ =
                    PostThreadMessageW(ui_thread_id, WM_APP_DESKTOP_ICONS, WPARAM(0), LPARAM(0));
            }
        }
        stable_polls = if changed {
            0
        } else {
            stable_polls.saturating_add(1)
        };
        interval = next_icon_poll_interval(
            interval,
            changed,
            stable_polls,
            shared.events_active.load(Ordering::Acquire),
        );
        next_poll_at = Instant::now() + interval;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_interval_backs_off_when_stable_and_resets_on_change() {
        let mut interval = ICON_POLL_BASE;
        for polls in 1..STABLE_POLLS_BEFORE_BACKOFF {
            interval = next_icon_poll_interval(interval, false, polls, false);
            assert_eq!(interval, ICON_POLL_BASE);
        }
        interval = next_icon_poll_interval(interval, false, STABLE_POLLS_BEFORE_BACKOFF, false);
        assert_eq!(interval, ICON_POLL_BASE * 2);
        for polls in 0..10 {
            interval = next_icon_poll_interval(
                interval,
                false,
                STABLE_POLLS_BEFORE_BACKOFF + polls,
                false,
            );
        }
        assert_eq!(interval, ICON_POLL_MAX);
        assert_eq!(
            next_icon_poll_interval(interval, true, 0, false),
            ICON_POLL_BASE
        );
        // 事件來源運作中：無論有無變動都只做保險查詢（變動由事件即時觸發）
        assert_eq!(
            next_icon_poll_interval(ICON_POLL_BASE, true, 0, true),
            ICON_POLL_WITH_EVENTS
        );
        assert_eq!(
            next_icon_poll_interval(ICON_POLL_MAX, false, 9, true),
            ICON_POLL_WITH_EVENTS
        );
    }

    #[test]
    fn watcher_answers_blocking_refresh_and_stops_promptly() {
        let watcher = DesktopIconWatcher::spawn();
        // 無頭 CI 上查詢失敗也必須在時限內回覆，不得卡住
        let started = Instant::now();
        let (rects, _fresh) = watcher.refresh_blocking(Duration::from_secs(5));
        assert!(started.elapsed() < Duration::from_secs(6));
        for r in &rects {
            assert!(r.width > 0 && r.height > 0);
        }
        watcher.set_paused(true);
        watcher.request_refresh();
        watcher.set_paused(false);
        let _ = watcher.take_update();
        let stop_started = Instant::now();
        drop(watcher);
        assert!(stop_started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn inflates_icon_rect_and_computes_stable_fingerprint() {
        let base = RectI32::new(20, 30, 76, 92);
        let inflated = inflate_icon_rect(base, 6);
        assert_eq!(inflated, RectI32::new(14, 24, 88, 104));

        let fp_a = desktop_icon_fingerprint(&[inflated]);
        let fp_b = desktop_icon_fingerprint(&[inflated]);
        let fp_c = desktop_icon_fingerprint(&[RectI32::new(120, 24, 88, 104)]);
        assert_eq!(fp_a, fp_b);
        assert_ne!(fp_a, fp_c);
    }

    #[test]
    fn icon_cell_covers_the_full_label_width() {
        // 100% 縮放、中圖示：圖像 48px 在 76px 寬的格子內置中，圖像左上角在格子左緣右方 14px
        let cell = icon_cell_rect((35, 2), (76, 100), Some(48));
        assert_eq!(cell, RectI32::new(21, 2, 76, 100));
        // 實機量測值：格寬 77、圖像 48、第一欄位置 x = 14，格子左緣恰為螢幕左緣
        assert_eq!(icon_cell_rect((14, 2), (77, 105), Some(48)).x, 0);
        // 取不到圖像邊長時不往左推
        assert_eq!(
            icon_cell_rect((35, 2), (76, 100), None),
            RectI32::new(35, 2, 76, 100)
        );
        // 異常值（圖像比格子寬）不產生負寬度
        assert_eq!(
            icon_cell_rect((35, 2), (76, 100), Some(256)),
            RectI32::new(35, 2, 76, 100)
        );
        let layout = DesktopIconLayout {
            positions: vec![(35, 2), (35, 102)],
            cell: (76, 100),
            icon_size: Some(48),
        };
        let rects = layout.occupied_rects();
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0], RectI32::new(15, -4, 88, 112));
    }

    #[test]
    fn shell_com_enumeration_executes_safely_without_memory_injection() {
        // 在本機 Windows 桌面或無頭 CI 上呼叫合法 Shell COM 查詢皆不得崩潰或洩漏資源
        if let Some(layout) = query_desktop_icon_layout(None) {
            println!(
                "desktop icons: count={} cell={:?} icon_size={:?} first={:?}",
                layout.positions.len(),
                layout.cell,
                layout.icon_size,
                layout.positions.iter().take(12).collect::<Vec<_>>()
            );
        }
        let rects = enumerate_desktop_icon_rects(None);
        for r in &rects {
            assert!(r.width > 0 && r.height > 0);
        }
    }
}
