//! 小工具庫的互動與縮圖排程（實機視窗）。
//!
//! ## 縮圖的執行緒模型與排程（`FP-15`）
//! 小工具是 WASM 元件，宿主的沙盒實例與 Direct2D 離屏渲染都只在 UI 執行緒使用。宿主還在等第一筆真實讀數時
//! 回覆「處理中」（[`ManagerThumbnailRequest::pending`]），稍後再問；期間維持骨架或上一張圖。
//!
//! 管理中心的訊息迴圈每輪處理完所有訊息後呼叫 [`WindowRuntime::pump_thumbnails`]：
//! - 只要**看得見的與上下半個視窗內**的縮圖（[`gallery::thumb_priority`]），看得見的先；較遠的捲到附近才要。
//! - 每個畫格最多花 [`THUMB_FRAME_BUDGET`]：依過去的產生時間估計下一張，估計會超過就留到下一個畫格
//!   （[`ThumbBudget`]；每格至少做一張，沙盒渲染本身無法切開）。佇列中一有輸入就讓出。
//! - 只剩「處理中」的縮圖時迴圈短暫等待（[`THUMB_POLL_WAIT_MS`]，久候後放慢），不空轉。
//! - 新縮圖在骨架佔位框上淡入（[`THUMB_FADE`]）。
//!
//! ## 即時更新（[`RefreshSchedule`]）
//! - 看得見的卡片每秒向宿主確認一次（遙測對齊整秒，在其後 [`REFRESH_OFFSET_MS`] 開始），附上已有的內容版次；
//!   內容沒變時不更新位圖也不重畫。同樣受每格時間預算限制，一輪結束後只重畫一次。
//! - 外觀或設定改變時，看得見的卡片在同一輪內全部重畫（上限 [`RESTYLE_BUDGET`]），不逐張跳動。
//! - 卡片傾斜或捲動期間不更新，停下 [`MOTION_QUIET`] 後再補；每張有改變的卡片之間空出 [`SPREAD_GAP`]，
//!   最久沒更新的先，不連續佔住 UI 執行緒。
//! - 視窗失去焦點、最小化、被遮蔽，桌面暫停，或在其他分頁時不更新，也不喚醒訊息迴圈。還在等讀數的縮圖也不
//!   再詢問（[`WindowRuntime::pump_missing`]）。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_common::widget_look::WidgetLook;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_RETURN, VK_TAB};
use windows::Win32::UI::WindowsAndMessaging::WM_COMMAND;

use super::a11y::Region;
use super::gallery::{self, THUMB_OUTSET_DIP, THUMB_SCALE, ThumbImage, ThumbLookup, ThumbState};
use super::gallery_paint::{self, SEARCH_KEY, ThumbWant};
use super::keyboard::NavKey;
use super::retained::Damage;
use super::search_field::{
    self, EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS, SearchField, SearchStyle, WM_APP_SEARCH_KEY,
    WM_CTLCOLOREDIT,
};
use super::{
    HitId, MANAGER_TAB_GALLERY, ManagerColors, ManagerHostEvent, ManagerInstanceAdd,
    ManagerThumbnail, ManagerThumbnailRequest, ManagerThumbnailStats, Presenter, SpringVal,
    WindowRuntime, WindowVisibility, compute_max_sidebar_scroll,
};

/// 每個畫格花在縮圖上的時間上限：超過就先讓訊息迴圈處理輸入與重繪（120 Hz 一格約 8 ms 的一半）。
pub const THUMB_FRAME_BUDGET: Duration = Duration::from_millis(4);
/// 安靜這麼久之後才開始備好較遠的卡片。
const AHEAD_QUIET: Duration = Duration::from_millis(400);
/// 備好一張（或載入一個小工具）之後，隔這麼久再做下一次。
const AHEAD_GAP: Duration = Duration::from_millis(60);
/// 還在等讀數的卡片，隔這麼久再問。
const AHEAD_RETRY: Duration = Duration::from_millis(500);
/// 較遠的卡片最多問這麼多次。
const AHEAD_TRIES: u8 = 6;
/// 視窗看不到或桌面暫停時，隔這麼久再看一次。
const AHEAD_PAUSED: Duration = Duration::from_secs(5);
/// 只剩等待宿主第一筆讀數的縮圖時，訊息迴圈的等待時間（毫秒）。
pub const THUMB_POLL_WAIT_MS: u32 = 50;
/// 等超過 [`THUMB_POLL_PATIENCE`] 後改用的等待時間（毫秒）。
const THUMB_POLL_SLOW_MS: u32 = 500;
/// 多久沒等到就放慢詢問。
const THUMB_POLL_PATIENCE: Duration = Duration::from_secs(2);
/// 每秒更新在整秒後多久開始：遙測約在整秒後 5 ms 採集。
const REFRESH_OFFSET_MS: u64 = 80;
/// 更新時宿主回覆「處理中」：多久後再問。
const REFRESH_RETRY: Duration = Duration::from_millis(250);
/// 每秒更新時，畫完一張有改變的卡片後空出的時間（至少讓一個畫格與輸入先處理）。
const SPREAD_GAP: Duration = Duration::from_millis(16);
/// 傾斜或捲動停下後多久才繼續更新資料。
const MOTION_QUIET: Duration = Duration::from_millis(150);
/// 更新過的卡片最久多久一定要重畫到視窗上（卡片很多、一輪超過這個時間時分批顯示）。
const REFRESH_REDRAW_MAX: Duration = Duration::from_millis(500);
/// 外觀或設定改變後，一輪內重畫看得見的卡片的時間上限。
const RESTYLE_BUDGET: Duration = Duration::from_millis(100);
/// 新縮圖在骨架佔位框上淡入的時間。
pub const THUMB_FADE: Duration = Duration::from_millis(150);

/// 每個畫格的縮圖時間預算：以最近幾張的產生時間（指數平均）估計下一張要多久，
/// 估計會超過預算就留到下一個畫格。每格至少做一張（否則一張比預算慢的縮圖永遠做不出來）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbBudget {
    budget: Duration,
    estimate: Option<Duration>,
}

impl ThumbBudget {
    /// 每格上限 `budget`。
    #[must_use]
    pub const fn new(budget: Duration) -> Self {
        Self {
            budget,
            estimate: None,
        }
    }

    /// 這一格已花 `spent`、已做 `done` 張時，能不能再開始一張。
    #[must_use]
    pub fn may_start(&self, spent: Duration, done: usize) -> bool {
        done == 0 || spent + self.estimate.unwrap_or_default() <= self.budget
    }

    /// 記錄一張縮圖實際花的時間（指數平均，新值佔一半：快取命中與沙盒渲染交錯時很快跟上）。
    pub fn record(&mut self, took: Duration) {
        self.estimate = Some(match self.estimate {
            Some(prev) => (prev + took) / 2,
            None => took,
        });
    }

    /// 目前對下一張的估計。
    #[cfg(test)]
    #[must_use]
    pub const fn estimate(&self) -> Option<Duration> {
        self.estimate
    }
}

/// 目前時間（UTC 毫秒）。
fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// 一張卡片最近一次更新。
#[derive(Debug, Clone, Copy)]
struct RefreshEntry {
    slot: u64,
    /// 宿主回覆「處理中」：到這個時間再問
    retry_at: Option<Instant>,
}

/// 看得見的卡片的每秒更新：以整秒為格，同一張卡片每格最多問一次（鍵含模式）。
#[derive(Debug, Clone)]
pub struct RefreshSchedule {
    cards: std::collections::HashMap<super::ThumbKey, RefreshEntry>,
    budget: ThumbBudget,
    /// 第一張換了內容、還沒重畫到視窗上的時間
    dirty_since: Option<Instant>,
    /// 換了內容、還沒重畫的卡片
    changed: Vec<super::ThumbKey>,
    /// 這個時間以前不更新（傾斜或捲動中，或剛畫完一張）
    hold_until: Option<Instant>,
    /// 正在每秒更新（決定訊息迴圈要不要在下一格醒來）
    active: bool,
}

/// 卡片背後的狀態（桌布、系統透明效果）換過幾次。看得見的縮圖平常每秒會更新，但視窗不在前景時不會，
/// 捲到畫面外的也不會；列入縮圖快取鍵後，換桌布時全部照外觀改變的流程換新。
#[derive(Debug, Default)]
pub struct BackdropEpoch {
    seen: Option<(u64, bool)>,
    count: u32,
}

impl BackdropEpoch {
    /// 記下目前的狀態；與上次不同時回傳 `true`。第一次只記錄，不算改變。
    fn observe(&mut self, wallpaper: u64, transparency: bool) -> bool {
        let changed = self
            .seen
            .replace((wallpaper, transparency))
            .is_some_and(|old| old != (wallpaper, transparency));
        self.count = self.count.wrapping_add(u32::from(changed));
        changed
    }

    pub const fn count(&self) -> u32 {
        self.count
    }
}

impl Default for RefreshSchedule {
    fn default() -> Self {
        Self {
            cards: std::collections::HashMap::new(),
            budget: ThumbBudget::new(THUMB_FRAME_BUDGET),
            dirty_since: None,
            changed: Vec::new(),
            hold_until: None,
            active: false,
        }
    }
}

impl RefreshSchedule {
    /// `unix_ms` 所在的格。
    const fn slot(unix_ms: u64) -> u64 {
        unix_ms.saturating_sub(REFRESH_OFFSET_MS) / 1_000
    }

    /// 到下一格還有幾毫秒（1..=1000）。
    fn ms_to_next_slot(unix_ms: u64) -> u32 {
        let into = unix_ms.saturating_sub(REFRESH_OFFSET_MS) % 1_000;
        u32::try_from(1_000 - into).unwrap_or(1_000)
    }

    /// `key` 在這一格是否還要更新。
    fn is_due(&self, key: &super::ThumbKey, slot: u64, now: Instant) -> bool {
        self.cards
            .get(key)
            .is_none_or(|entry| entry.slot != slot && entry.retry_at.is_none_or(|at| now >= at))
    }

    /// `key` 這一格已是最新。
    fn done(&mut self, key: super::ThumbKey, slot: u64) {
        let entry = RefreshEntry {
            slot,
            retry_at: None,
        };
        self.cards.insert(key, entry);
    }

    /// 宿主還在等讀數：稍後再問。
    fn retry_later(&mut self, key: super::ThumbKey, slot: u64, now: Instant) {
        let entry = RefreshEntry {
            // 不等於目前的格：仍視為還沒更新
            slot: slot.wrapping_sub(1),
            retry_at: Some(now + REFRESH_RETRY),
        };
        self.cards.insert(key, entry);
    }

    /// 只留下還看得見的卡片。
    fn retain(&mut self, visible: &std::collections::HashSet<super::ThumbKey>) {
        self.cards.retain(|key, _| visible.contains(key));
    }

    /// 到 `until` 以前不更新。
    fn hold(&mut self, until: Instant) {
        self.hold_until = Some(self.hold_until.map_or(until, |at| at.max(until)));
    }

    /// 還要停多久才能更新；時間到了為 `None`。
    fn held(&self, now: Instant) -> Option<Duration> {
        self.hold_until
            .map(|until| until.saturating_duration_since(now))
            .filter(|left| !left.is_zero())
    }

    /// 最近一次更新的格（還沒更新過的最先）。
    fn last_slot(&self, key: &super::ThumbKey) -> u64 {
        self.cards.get(key).map_or(0, |entry| entry.slot)
    }

    /// 換了內容的卡片現在該不該重畫到視窗上：這一輪沒有剩下的，或已經等太久。
    fn should_redraw(&self, left: usize, now: Instant) -> bool {
        self.dirty_since.is_some_and(|since| {
            left == 0 || now.saturating_duration_since(since) >= REFRESH_REDRAW_MAX
        })
    }

    /// 下一次該醒來的等待時間；沒有在更新時為 `None`。
    fn wait_ms(&self, unix_ms: u64, now: Instant) -> Option<u32> {
        if !self.active {
            return None;
        }
        if let Some(left) = self.held(now) {
            let ms = u32::try_from(left.as_millis()).unwrap_or(u32::MAX);
            return Some(ms.saturating_add(1));
        }
        let retry = self
            .cards
            .values()
            .filter_map(|entry| entry.retry_at)
            .map(|at| at.saturating_duration_since(now).as_millis())
            .min()
            .map_or(u32::MAX, |ms| {
                u32::try_from(ms).unwrap_or(u32::MAX).saturating_add(1)
            });
        Some(Self::ms_to_next_slot(unix_ms).min(retry))
    }

    /// 停止更新並放掉紀錄（管理中心關閉）。
    fn clear(&mut self) {
        self.cards.clear();
        self.dirty_since = None;
        self.changed.clear();
        self.hold_until = None;
        self.active = false;
    }
}

/// 可不可以每秒更新：視窗在前景、看得到，而且桌面沒有暫停。
const fn may_refresh(window_active: bool, shown: bool, desktop_paused: bool) -> bool {
    window_active && shown && !desktop_paused
}

/// 還有縮圖沒完成時的下一步：有能做的就繼續，只剩等讀數的在 `live` 時短暫等待，否則不再詢問。
const fn after_missing(runnable: bool, live: bool) -> ThumbPump {
    match (runnable, live) {
        (true, _) => ThumbPump::Busy,
        (false, true) => ThumbPump::Waiting,
        (false, false) => ThumbPump::Idle,
    }
}

/// 縮圖的執行期進度：宿主回覆「處理中」的鍵、淡入中的縮圖與時間預算（管理中心關閉時一併釋放）。
#[derive(Debug, Clone)]
pub struct ThumbProgress {
    /// 宿主正在背景讀取的縮圖（每一格再問一次，拿到結果才移除）
    pending: std::collections::HashSet<super::ThumbKey>,
    /// 淡入開始的時間
    fades: std::collections::HashMap<super::ThumbKey, Instant>,
    /// 預覽圖固定的淡入進度（`--render-preview` 示範淡入中的外觀）
    fade_override: Option<f32>,
    budget: ThumbBudget,
    /// 開始只剩「處理中」的時間（[`Self::poll_wait_ms`]）
    waiting_since: Option<Instant>,
    /// 看得見的卡片每秒更新
    refresh: RefreshSchedule,
    /// 安靜時備好較遠的卡片：下一次可以做的時間；沒有要備的為 `None`
    ahead_at: Option<Instant>,
    /// 較遠的卡片問過幾次還在等讀數
    ahead_asked: std::collections::HashMap<super::ThumbKey, u8>,
}

impl Default for ThumbProgress {
    fn default() -> Self {
        Self {
            pending: std::collections::HashSet::new(),
            fades: std::collections::HashMap::new(),
            fade_override: None,
            budget: ThumbBudget::new(THUMB_FRAME_BUDGET),
            waiting_since: None,
            refresh: RefreshSchedule::default(),
            ahead_at: None,
            ahead_asked: std::collections::HashMap::new(),
        }
    }
}

impl ThumbProgress {
    /// `key` 的縮圖在 `now` 的不透明度（0 → 1，緩出曲線；沒有淡入中的紀錄時為 1）。
    #[must_use]
    pub fn fade_alpha(&self, key: &super::ThumbKey, now: Instant) -> f32 {
        if !self.fades.contains_key(key) {
            return 1.0;
        }
        if let Some(fixed) = self.fade_override {
            return fixed.clamp(0.0, 1.0);
        }
        self.fades.get(key).map_or(1.0, |start| {
            let t = now.saturating_duration_since(*start).as_secs_f32() / THUMB_FADE.as_secs_f32();
            let t = t.clamp(0.0, 1.0);
            // easeOutCubic
            1.0 - (1.0 - t).powi(3)
        })
    }

    /// 卡片正在傾斜或捲動：暫緩每秒更新。
    pub fn hold_refresh(&mut self, now: Instant) {
        self.refresh.hold(now + MOTION_QUIET);
    }

    /// 開始淡入 `key`。
    pub fn start_fade(&mut self, key: super::ThumbKey, now: Instant) {
        self.fades.insert(key, now);
    }

    /// 取出每秒更新中換了內容、還沒重畫的卡片。
    pub fn take_changed(&mut self) -> Vec<super::ThumbKey> {
        self.refresh.dirty_since = None;
        std::mem::take(&mut self.refresh.changed)
    }

    /// `key` 是否正在淡入。
    pub fn is_fading(&self, key: &super::ThumbKey) -> bool {
        self.fades.contains_key(key)
    }

    /// 移除已完成的淡入；還有淡入中的縮圖時回傳 `true`（動畫計時器繼續跑）。
    pub fn step_fades(&mut self, now: Instant) -> bool {
        if self.fade_override.is_some() {
            return false;
        }
        self.fades
            .retain(|_, start| now.saturating_duration_since(*start) < THUMB_FADE);
        !self.fades.is_empty()
    }

    /// 預覽圖：把所有淡入固定在 `progress`。
    pub fn set_fade_override(&mut self, progress: Option<f32>) {
        self.fade_override = progress;
    }

    /// 是否正在等宿主背景讀取 `key`。
    #[must_use]
    pub fn is_pending(&self, key: &super::ThumbKey) -> bool {
        self.pending.contains(key)
    }

    /// 只剩「處理中」時訊息迴圈該等多久；等超過 [`THUMB_POLL_PATIENCE`] 就放慢。
    pub fn poll_wait_ms(&mut self, now: Instant) -> u32 {
        let since = *self.waiting_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= THUMB_POLL_PATIENCE {
            THUMB_POLL_SLOW_MS
        } else {
            THUMB_POLL_WAIT_MS
        }
    }

    /// 全部清掉（管理中心關閉）。
    pub fn clear(&mut self) {
        self.pending.clear();
        self.fades.clear();
        self.waiting_since = None;
        self.refresh.clear();
        self.ahead_at = None;
        self.ahead_asked.clear();
    }
}

/// 一輪縮圖排程的結果（決定訊息迴圈要等多久）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbPump {
    /// 沒有要做的縮圖
    Idle,
    /// 還有可以馬上做的縮圖（不等待）
    Busy,
    /// 只剩宿主還在等讀數的縮圖（短暫等待）
    Waiting,
}

/// 宿主對一張縮圖的回覆。
enum ThumbReply {
    /// 做完一部分：讓出畫格後立刻再問
    Started,
    /// 正在背景準備，完成前可以先做別的
    Preparing,
    /// 還在等讀數
    Pending,
    /// 與已有的內容相同
    Unchanged,
    /// 新內容或失敗原因
    New(ThumbState),
}

/// 縮圖渲染像素密度：一律以設定頁預覽的顯示比例（[`gallery::DETAIL_PREVIEW_SCALE`]）產生，
/// 小工具庫縮小顯示、設定頁放大顯示都銳利清晰（對應 P2-2）。
#[must_use]
fn thumb_pixels_per_dip(_size: deskkit_common::WidgetSize, dpi_scale: f32) -> f32 {
    gallery::DETAIL_PREVIEW_SCALE.max(THUMB_SCALE) * dpi_scale.max(0.5)
}

/// 宿主回傳的結果 → 快取狀態（像素留在 CPU 端，第一次繪製時上傳 GPU 後釋放）。
pub fn thumb_state_from(result: Result<ManagerThumbnail, String>) -> ThumbState {
    match result {
        Ok(t) => ThumbState::Ready(ThumbImage {
            width_px: t.width_px,
            height_px: t.height_px,
            pixels: t.image.is_none().then_some(t.bgra_pixels),
            image: t.image,
            outset_dip: t.outset_dip * THUMB_SCALE,
            revision: t.revision,
            sample: t.sample,
        }),
        Err(reason) => ThumbState::Failed(reason),
    }
}

/// 管理中心在 `dpi_scale` 下開啟 `input` 時會向宿主要求的全部縮圖（每個小工具 × 目前設定與每種樣子 ×
/// 支援尺寸，依清單順序）。
///
/// 供預覽圖（`--render-preview`）先由宿主產生縮圖、再放進 [`super::ManagerPreviewOverlay::thumbnails`]，
/// 與實機使用同一組參數（主題、高對比配色、像素密度、設定值）。
#[must_use]
pub fn manager_thumbnail_requests(
    input: &super::ManagerCenterInput,
    dpi_scale: f32,
) -> Vec<ManagerThumbnailRequest> {
    let mut ui = super::ManagerUiState::from_input(input, false, MANAGER_TAB_GALLERY);
    ui.dpi_scale = dpi_scale.max(0.5);
    let palette = gallery_paint::thumb_palette(&ui);
    let global_font = (!ui.widget_font.is_empty()).then(|| ui.widget_font.clone());
    let more = ui.available.iter().chain(&ui.community.widgets);
    let more = more.map(|more| &more.entry);
    ui.widgets
        .iter()
        .chain(more)
        .flat_map(|entry| {
            let eff_font = entry.font_override.clone().or_else(|| global_font.clone());
            let mut looks = vec![WidgetLook::default()];
            let modes = gallery::shelf_modes(&entry.manifest);
            if modes.is_empty() {
                looks.extend(looks_of(&entry.manifest, None));
            }
            for (mode, _) in &modes {
                looks.extend(looks_of(&entry.manifest, Some(mode)));
            }
            looks.into_iter().flat_map(move |shown| {
                let eff_font = eff_font.clone();
                let config = gallery::config_for_look(&entry.config_values, &shown);
                entry
                    .manifest
                    .widget
                    .sizes
                    .iter()
                    .map(move |&size| ManagerThumbnailRequest {
                        widget_id: entry.manifest.widget.id.clone(),
                        size,
                        theme: ui.theme,
                        high_contrast: palette,
                        tone: entry.tone_override.unwrap_or(ui.widget_tone),
                        font_family: eff_font.clone(),
                        pixels_per_dip: thumb_pixels_per_dip(size, ui.dpi_scale),
                        outset_dip: THUMB_OUTSET_DIP,
                        config_values: config.clone(),
                        shown: shown.clone(),
                        allow_sample: true,
                        known_revision: None,
                        unchanged: false,
                        result: None,
                        may_defer: false,
                        deferred: false,
                        preparing: false,
                        pending: false,
                        on_gpu: false,
                    })
            })
        })
        .collect()
}

/// 一種內容的每種樣子（不分尺寸）；與目前設定不同的才列。
fn looks_of(
    manifest: &deskkit_common::WidgetManifest,
    mode: Option<&str>,
) -> impl Iterator<Item = WidgetLook> {
    gallery::shelf_looks(manifest, mode, None)
        .into_iter()
        .map(|(look, _)| look)
        .filter(|look| *look != WidgetLook::default())
}

/// 縮圖產生的計時：開啟到第一個畫格、每一輪從開始等待到全部完成。
#[derive(Debug, Clone)]
pub struct ThumbClock {
    opened: Instant,
    first_frame: Option<Duration>,
    first_thumbnail: Option<Duration>,
    round_start: Option<Instant>,
    rendered: usize,
    render_time: Duration,
    longest_batch: Duration,
    initial_done: bool,
}

impl ThumbClock {
    /// 管理中心開啟的時間點。
    #[must_use]
    pub const fn new(opened: Instant) -> Self {
        Self {
            opened,
            first_frame: None,
            first_thumbnail: None,
            round_start: None,
            rendered: 0,
            render_time: Duration::ZERO,
            longest_batch: Duration::ZERO,
            initial_done: false,
        }
    }

    /// 第一張縮圖在 `now` 完成（只記錄第一次：開啟到第一張縮圖）。
    pub fn thumbnail_ready_at(&mut self, now: Instant) {
        if self.first_thumbnail.is_none() {
            self.first_thumbnail = Some(now.saturating_duration_since(self.opened));
        }
    }

    /// 記錄一個畫格中縮圖工作花的時間（量測「單批最長」）。
    pub fn add_batch(&mut self, took: Duration) {
        self.longest_batch = self.longest_batch.max(took);
    }

    /// 一個畫格畫完（只記錄第一個）。
    pub fn frame_drawn_at(&mut self, now: Instant) {
        if self.first_frame.is_none() {
            self.first_frame = Some(now.saturating_duration_since(self.opened));
        }
    }

    /// 一個畫格畫完（現在）。
    pub fn frame_drawn(&mut self) {
        self.frame_drawn_at(Instant::now());
    }

    /// 開始等待縮圖（第一輪從開啟時算起）。
    pub fn round_started(&mut self, now: Instant) {
        if self.round_start.is_none() {
            self.round_start = Some(if self.initial_done { now } else { self.opened });
        }
    }

    /// 記錄一張縮圖的產生時間。
    pub fn add_render(&mut self, took: Duration) {
        self.rendered += 1;
        self.render_time += took;
    }

    /// 這一輪全部完成：回傳量測結果並重設（沒有進行中的一輪時回傳 `None`）。
    pub fn settle(
        &mut self,
        now: Instant,
        gpu_bitmaps: usize,
        gpu_bytes: usize,
    ) -> Option<ManagerThumbnailStats> {
        let start = self.round_start.take()?;
        let stats = ManagerThumbnailStats {
            open_to_first_frame: self.first_frame.unwrap_or_default(),
            open_to_first_thumbnail: self.first_thumbnail,
            pending_to_settled: now.saturating_duration_since(start),
            rendered: self.rendered,
            render_time: self.render_time,
            longest_batch: self.longest_batch,
            gpu_bitmaps,
            gpu_bytes,
            cached: 0,
            cpu_bytes: 0,
            initial: !self.initial_done,
        };
        self.initial_done = true;
        self.rendered = 0;
        self.render_time = Duration::ZERO;
        self.longest_batch = Duration::ZERO;
        Some(stats)
    }
}

/// `WM_CHAR` 是否為應該開始搜尋的可見字元（空白、Enter、控制字元除外）。
fn starts_search(ch: usize) -> bool {
    let Ok(code) = u32::try_from(ch) else {
        return false;
    };
    code > 0x20 && code != 0x7F && char::from_u32(code).is_some_and(|c| !c.is_control())
}

/// 第 `w` 個小工具的套件 ID。
fn entry_package(ui: &super::ManagerUiState, w: usize) -> String {
    ui.widgets
        .get(w)
        .map(|e| e.manifest.widget.id.clone())
        .unwrap_or_default()
}

/// 沒有模式的套件：第一個實例還沒放到桌面時，以 `look` 的樣式與 `size` 啟用它並回傳 `true`。
///
/// 有模式的套件一律回傳 `false`、不改任何東西：停用中的第一個實例可能是另一種模式、而且留有內容
/// （例如待辦），要沿用哪一個由宿主依磁碟上的資料決定，這裡不可直接改它的模式。
fn enable_primary(
    ui: &mut super::ManagerUiState,
    w: usize,
    look: &WidgetLook,
    size: deskkit_common::WidgetSize,
) -> bool {
    let Some(entry) = ui
        .widgets
        .get_mut(w)
        .filter(|e| !e.enabled && look.mode.is_none())
    else {
        return false;
    };
    entry.enabled = true;
    entry.selected_size = size;
    let values = gallery::config_for_look(&entry.config_values, look);
    if values != entry.config_values {
        entry.config_values = values;
        let key = entry.instance_key.clone();
        ui.config_dirty_widgets.insert(key);
    }
    true
}

impl WindowRuntime<'_, '_> {
    /// 展示架的控制項：類別與內容的樹、尺寸、展開與收合、加入、搜尋欄。
    /// 回傳是否需要通知宿主（即時生效）。
    pub(super) fn handle_gallery_click(&mut self, hwnd: HWND, hit: &HitId) -> bool {
        match *hit {
            HitId::ShelfCategory(ref id) => {
                self.click_shelf_category(id);
                false
            }
            HitId::ShelfSize(size) => {
                gallery_paint::choose_size(&mut self.ui, size);
                self.ui.animating = true;
                false
            }
            HitId::ShelfSizeLevel(level) => {
                if let Some(size) = level.pick(self.ui.shelf.size, &gallery::SHELF_SIZES) {
                    gallery_paint::choose_size(&mut self.ui, size);
                    self.ui.animating = true;
                }
                false
            }
            HitId::ShelfTree(ref id) => {
                self.toggle_tree(id);
                false
            }
            HitId::ShelfContent(ref id) => {
                self.open_shelf_content(id.clone());
                false
            }
            HitId::ShelfFold(w, ref mode) => {
                let id = gallery::ContentId {
                    package: entry_package(&self.ui, w),
                    mode: mode.clone(),
                };
                gallery_paint::toggle_fold(&mut self.ui, &id);
                false
            }
            HitId::ShelfOthers(w, ref mode) => {
                let id = gallery::ContentId {
                    package: entry_package(&self.ui, w),
                    mode: mode.clone(),
                };
                gallery_paint::toggle_others(&mut self.ui, &id);
                false
            }
            HitId::ShelfInstall(w) => match self.ui.community_widget(w) {
                Some(widget) => {
                    self.press_community_button(w, &widget);
                    false
                }
                None => self.install_from_more(w),
            },
            HitId::CommunityConnect | HitId::CommunityRetry => {
                if self
                    .ui
                    .community
                    .card
                    .as_ref()
                    .is_none_or(|card| !card.busy)
                {
                    self.community_command(super::CommunityCommand::Connect);
                }
                false
            }
            HitId::CommunityLink(w, i) => {
                self.open_community_link(w, i);
                false
            }
            HitId::ShelfFoldAll => {
                gallery_paint::fold_all(&mut self.ui);
                self.ui.animating = true;
                false
            }
            HitId::ShelfCard(..) => {
                self.ui.status_banner = Some("把卡片拖到桌面，或按「加入」".to_string());
                false
            }
            HitId::ShelfAdd(w, ref look, size) => {
                self.add_from_shelf(w, look, size);
                false
            }
            HitId::GallerySearch => {
                self.focus_search(hwnd);
                false
            }
            _ => false,
        }
    }

    /// 「安裝」：請宿主把這個官方小工具放進小工具庫。回傳是否要送出；連按兩下只算一次，不會連
    /// 遞補上來的下一列一起安裝。
    fn install_from_more(&mut self, w: usize) -> bool {
        let Some(widget) = self.ui.more(w).map(|more| &more.entry.manifest.widget) else {
            return false;
        };
        let (id, name) = (widget.id.clone(), widget.name.clone());
        if self.repeated_press(&HitId::ShelfInstall(w)) {
            return false;
        }
        self.clear_all_undos();
        self.ui.install_bundled_ids.push(id);
        self.ui.status_banner = Some(format!("已安裝「{name}」，可以從小工具庫加到桌面"));
        true
    }

    /// 點側邊欄的類別：列出它，同時展開它底下的內容；已經選中時切換展開與收合。
    fn click_shelf_category(&mut self, id: &str) {
        let row = gallery::SidebarRow::Category(id.to_string());
        if self.ui.shelf.content.is_none()
            && gallery_paint::highlighted_row(&self.ui) == Some(row)
            && self.ui.active_tab == MANAGER_TAB_GALLERY
        {
            self.toggle_tree(id);
            return;
        }
        self.ui.shelf.tree_open.insert(id.to_string());
        self.open_shelf_category(id);
    }

    /// 側邊欄的類別展開或收合底下的內容；右邊的清單不變。
    pub(super) fn toggle_tree(&mut self, id: &str) {
        if !self.ui.shelf.tree_open.remove(id) {
            self.ui.shelf.tree_open.insert(id.to_string());
        }
        self.ui.rebuild_sidebar();
        let max = compute_max_sidebar_scroll(&self.ui);
        if self.ui.sidebar_scroll.target > max {
            self.ui.sidebar_scroll.set(max);
        }
        self.ui.animating = true;
    }

    /// 展示架只列出類別 `id`（離開搜尋、回到頂端）；目前在其他頁面時切過去。
    pub(super) fn open_shelf_category(&mut self, id: &str) {
        self.ui.shelf.category = id.to_string();
        self.ui.shelf.content = None;
        self.show_shelf();
    }

    /// 展示架只列出一種內容。
    fn open_shelf_content(&mut self, id: gallery::ContentId) {
        let category = self
            .ui
            .widgets
            .iter()
            .find(|e| e.manifest.widget.id == id.package)
            .map(|e| super::ia::shelf_category_of(&e.category_id, &self.ui.custom_categories));
        let Some(category) = category else {
            return;
        };
        self.ui.shelf.category = category;
        self.ui.shelf.content = Some(id);
        self.show_shelf();
    }

    /// 換了清單：離開搜尋、回到頂端。
    fn show_shelf(&mut self) {
        self.clear_search();
        self.switch_tab(MANAGER_TAB_GALLERY);
        self.ui.rebuild_sidebar();
        self.ui.content_scroll = SpringVal::new(0.0);
        self.ui.animating = true;
    }

    /// 側邊欄清單捲到看得見第 `w` 個小工具的列。
    pub(super) fn reveal_sidebar_row(&mut self, w: usize) {
        let Some(top) = self.ui.sidebar.widget_y(w) else {
            return;
        };
        let bottom = top + super::SIDEBAR_ROW_H;
        let scroll = self.ui.sidebar_scroll.target;
        let view_h = self.ui.sidebar_list_view_h();
        let next = if top < scroll {
            top
        } else if bottom > scroll + view_h {
            bottom - view_h
        } else {
            return;
        };
        let max = compute_max_sidebar_scroll(&self.ui);
        self.ui.sidebar_scroll.set(next.clamp(0.0, max));
        self.ui.animating = true;
    }

    /// 把焦點移到搜尋欄（Ctrl+F、點搜尋欄）：必要時先切到小工具庫。
    pub(super) fn focus_search(&mut self, hwnd: HWND) {
        if self.ui.consent.is_some() {
            return;
        }
        if self.ui.active_tab != MANAGER_TAB_GALLERY {
            self.switch_tab(MANAGER_TAB_GALLERY);
        }
        self.ui.focus.set(Some(SEARCH_KEY.to_string()));
        self.ui.focus.visible = true;
        self.ui.last_frame = Instant::now();
        self.redraw(hwnd);
    }

    /// 清空搜尋欄（回到依類別列出的展示架）。
    fn clear_search(&mut self) {
        if let Some(field) = self.search.as_ref() {
            if !field.text().is_empty() {
                field.clear();
            }
        }
        self.ui.gallery_query.clear();
    }

    /// 焦點移到第一個搜尋結果（搜尋欄按 Enter、Esc 或 ↓）：第一個「加入」。
    fn focus_first_result(&mut self, hwnd: HWND) {
        let first = self
            .ui
            .a11y_items
            .iter()
            .filter(|i| i.region == Region::GalleryList && i.focusable && i.enabled)
            .find(|i| matches!(i.hit, Some(HitId::ShelfAdd(..) | HitId::ShelfInstall(_))))
            .or_else(|| {
                self.ui
                    .a11y_items
                    .iter()
                    .find(|i| i.region == Region::GalleryList && i.focusable && i.enabled)
            })
            .map(|i| i.key.clone());
        match first {
            Some(key) => self.move_focus(hwnd, Some(key)),
            None => self.after_input(hwnd),
        }
    }

    /// 管理中心訊息中與搜尋欄有關者（`WM_COMMAND`、`WM_CTLCOLOREDIT`、搜尋欄轉來的按鍵、直接打字）。
    pub(super) fn handle_search_message(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        match msg {
            WM_COMMAND => {
                let field = self.search.as_ref()?;
                if !field.is(lparam.0) {
                    return None;
                }
                let code = u32::try_from((wparam.0 >> 16) & 0xFFFF).unwrap_or(0);
                match code {
                    EN_CHANGE => {
                        let text = field.text();
                        if text != self.ui.gallery_query {
                            self.ui.gallery_query = text;
                            // 換了字詞：結果重新展開
                            self.ui.forget_search_folds();
                            // 搜尋結果改變：回到清單頂端
                            self.ui.content_scroll = SpringVal::new(0.0);
                            self.after_input(hwnd);
                        }
                    }
                    EN_SETFOCUS => {
                        self.ui.search_focused = true;
                        if self.ui.focus.current.as_deref() != Some(SEARCH_KEY) {
                            self.ui.focus.set(Some(SEARCH_KEY.to_string()));
                        }
                        self.redraw(hwnd);
                    }
                    EN_KILLFOCUS => {
                        self.ui.search_focused = false;
                        self.redraw(hwnd);
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_CTLCOLOREDIT => self.search.as_ref()?.ctl_color(wparam, lparam),
            WM_APP_SEARCH_KEY => {
                let vk = u16::try_from(wparam.0).unwrap_or(0);
                let shift = lparam.0 != 0;
                if vk == VK_TAB.0 {
                    self.handle_nav_key(hwnd, NavKey::Tab { shift }, false);
                } else if vk == VK_ESCAPE.0 {
                    // Esc：清除搜尋並回到清單（搜尋欄已空白時只回到清單）
                    self.clear_search();
                    self.redraw(hwnd);
                    self.focus_first_result(hwnd);
                } else if vk == VK_RETURN.0 || vk == VK_DOWN.0 {
                    self.focus_first_result(hwnd);
                }
                Some(LRESULT(0))
            }
            windows::Win32::UI::WindowsAndMessaging::WM_CHAR => {
                // 在小工具庫直接打字：交給搜尋欄並開始搜尋
                if self.ui.active_tab != MANAGER_TAB_GALLERY
                    || self.ui.consent.is_some()
                    || !starts_search(wparam.0)
                {
                    return None;
                }
                let field = self.search.as_ref().filter(|f| f.visible())?;
                self.ui.focus.set(Some(SEARCH_KEY.to_string()));
                field.focus();
                field.forward_char(wparam, lparam);
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    /// 重繪後同步原生搜尋欄：只在小工具庫（且沒有同意面板）時顯示，位置、字級與配色跟著版面；
    /// 鍵盤焦點與焦點模型一致（焦點模型指向搜尋欄時系統焦點在欄位內，反之亦然）。
    pub(super) fn sync_search_field(&mut self, hwnd: HWND) {
        let field_rect = self
            .ui
            .search_rect
            .filter(|_| self.ui.active_tab == MANAGER_TAB_GALLERY && self.ui.consent.is_none())
            // 原生子視窗不會跟著合成層變淡：拖移淡出期間隱藏，改由 Direct2D 畫出內容
            .filter(|_| !self.ui.drag_hint.faded());
        let Some(field_rect) = field_rect else {
            if let Some(field) = self.search.as_mut() {
                if field.has_focus() {
                    search_field::focus_window(hwnd);
                }
                field.hide();
            }
            self.ui.search_focused = false;
            return;
        };
        if self.search.is_none() {
            self.search = SearchField::create(hwnd, "搜尋小工具");
        }
        let Some(field) = self.search.as_mut() else {
            self.ui.search_hwnd = 0;
            return;
        };
        self.ui.search_hwnd = field.hwnd_value();
        let palette = self
            .ui
            .hc_palette
            .unwrap_or_else(super::HighContrastPalette::from_system);
        let colors = ManagerColors::resolve(self.ui.theme, self.ui.material, &palette);
        let scale = self.dpi_scale.max(0.5);
        // 13 DIP 與自繪文字同字級
        #[allow(clippy::cast_possible_truncation)]
        let font_px = (13.0 * scale).round() as i32;
        // 原生 EDIT 的金屬底色跟隨自繪搜尋欄的懸停態，避免悬停時出現接縫（M346 交接）
        let search_bg = if self.ui.hovered.as_ref() == Some(&HitId::GallerySearch) {
            gallery_paint::search_fill_hovered(&colors)
        } else {
            gallery_paint::search_fill(&colors)
        };
        field.apply_style(SearchStyle {
            font_px,
            background: search_bg,
            text: colors.text_primary,
        });
        // 在 `place()` / `focus()` 觸發同步 `WM_CTLCOLOREDIT` 前先同步無鎖色彩表（對應 P0-2）
        self.edit_colors.set_search(field.color_snapshot());
        #[allow(clippy::cast_precision_loss)]
        let line_dip = (field.line_px() as f32) / scale;
        let text = gallery_paint::search_text_rect(field_rect, line_dip + 2.0 / scale);
        #[allow(clippy::cast_possible_truncation)]
        let px = |v: f32| (v * scale).round() as i32;
        field.place(RECT {
            left: px(text.left),
            top: px(text.top),
            right: px(text.right),
            bottom: px(text.bottom),
        });
        if !self.ui.window_active {
            return;
        }
        let wants_focus = self.ui.focus.current.as_deref() == Some(SEARCH_KEY);
        if wants_focus && !field.has_focus() {
            // 同步更新 `search_focused`：避免 `SetFocus` 觸發重入 `EN_SETFOCUS` 被 `try_borrow_mut` 略過（對應 P0-2）
            self.ui.search_focused = true;
            field.focus();
            field.select_all();
        } else if !wants_focus && field.has_focus() {
            self.ui.search_focused = false;
            search_field::focus_window(hwnd);
        }
    }

    /// 這一個畫格的縮圖工作（UI 執行緒；見模組說明）：回傳訊息迴圈該不該等待。滑桿拖曳期間暫緩，放開即刷新。
    pub(super) fn pump_thumbnails(&mut self, hwnd: HWND) -> ThumbPump {
        if self.ui.dragging_slider.is_some() {
            return ThumbPump::Idle;
        }
        let missing = if !self.ui.thumbnails_outstanding() {
            ThumbPump::Idle
        } else if self.visibility(hwnd) != WindowVisibility::Shown {
            // 最小化或在其他虛擬桌面：回來時再做
            self.ui.thumb_progress.refresh.active = false;
            return ThumbPump::Idle;
        } else {
            let live = may_refresh(self.ui.window_active, true, self.desktop_paused());
            self.pump_missing(hwnd, live)
        };
        if missing != ThumbPump::Waiting {
            self.ui.thumb_progress.waiting_since = None;
        }
        if missing == ThumbPump::Busy {
            return ThumbPump::Busy;
        }
        // 一張卡片還在等讀數時，其他卡片照常更新
        if self.pump_refresh(hwnd) == ThumbPump::Busy {
            return ThumbPump::Busy;
        }
        if missing == ThumbPump::Idle {
            self.pump_ahead(hwnd);
        } else {
            self.ui.thumb_progress.ahead_at = None;
        }
        missing
    }

    /// 附近的縮圖都好了、而且沒有動作時，備好較遠的一張（由近到遠，每次一張、中間留空檔）：
    /// 之後捲動時就不必一邊捲一邊載入小工具。
    fn pump_ahead(&mut self, hwnd: HWND) {
        let now = Instant::now();
        let next = if self.ui.active_tab == MANAGER_TAB_GALLERY {
            let view = f32::midpoint(self.ui.list_clip_top, self.ui.window_height_dip);
            let asked = &self.ui.thumb_progress.ahead_asked;
            let tries = |want: &ThumbWant| asked.get(&want.key).copied().unwrap_or(0);
            let far = |want: &ThumbWant| (want.center - view).abs();
            self.ui
                .thumb_wants
                .iter()
                .filter(|w| !self.ui.thumbs.contains(&w.key) && tries(w) < AHEAD_TRIES)
                .min_by(|a, b| {
                    let order = tries(a).cmp(&tries(b));
                    order.then_with(|| far(a).total_cmp(&far(b)))
                })
                .map(|w| (w.clone(), tries(w)))
        } else {
            None
        };
        let Some((want, tries)) = next else {
            self.ui.thumb_progress.ahead_at = None;
            return;
        };
        let at = *self
            .ui
            .thumb_progress
            .ahead_at
            .get_or_insert(now + AHEAD_QUIET);
        if self.ui.animating
            || search_field::input_pending()
            || self.ui.thumb_progress.refresh.held(now).is_some()
        {
            self.ui.thumb_progress.ahead_at = Some(now + AHEAD_QUIET);
            return;
        }
        if now < at {
            return;
        }
        let shown = self.visibility(hwnd) == WindowVisibility::Shown;
        if !may_refresh(self.ui.window_active, shown, self.desktop_paused()) {
            // 看不到或暫停中：稍後再看，不為此頻繁醒來
            self.ui.thumb_progress.ahead_at = Some(now + AHEAD_PAUSED);
            return;
        }
        match self.render_thumbnail(&want, None, true) {
            ThumbReply::New(state) => self.ui.store_thumbnail(&want.key, state),
            ThumbReply::Started | ThumbReply::Preparing => {}
            // 還在等讀數：先問其他的，全部問過一輪後再回來；幾次都沒有就等捲到附近時再問
            ThumbReply::Pending | ThumbReply::Unchanged => {
                let asked = &mut self.ui.thumb_progress.ahead_asked;
                asked.insert(want.key, tries + 1);
            }
        }
        let gap = if tries == 0 { AHEAD_GAP } else { AHEAD_RETRY };
        self.ui.thumb_progress.ahead_at = Some(Instant::now() + gap);
    }

    /// 下一次備好較遠的卡片以前要等多久（毫秒）；沒有要備的為 `u32::MAX`。
    fn ahead_wait_ms(&self) -> u32 {
        self.ui.thumb_progress.ahead_at.map_or(u32::MAX, |at| {
            let left = at.saturating_duration_since(Instant::now()).as_millis();
            u32::try_from(left).unwrap_or(u32::MAX).saturating_add(1)
        })
    }

    /// 桌布或系統透明效果改變時回傳 `true`（要重畫，縮圖隨之換新）。
    pub(super) fn poll_backdrop(&mut self) -> bool {
        let mut wallpaper = 0;
        let _ = (self.on_event)(ManagerHostEvent::BackdropSignature(&mut wallpaper));
        let transparency = deskkit_common::system_prefs::current().transparency;
        self.ui.thumb_backdrop.observe(wallpaper, transparency)
    }

    /// 每秒更新到下一次該醒來的毫秒數（沒有在更新時為 `u32::MAX`）。
    pub(super) fn refresh_wait_ms(&self) -> u32 {
        self.ui
            .thumb_progress
            .refresh
            .wait_ms(unix_ms(), Instant::now())
            .unwrap_or(u32::MAX)
            .min(self.ahead_wait_ms())
    }

    /// 看得見、已有圖而且宿主提供版次的卡片，以及各自的版次。
    fn live_cards(&self) -> Vec<(ThumbWant, u64)> {
        let mut seen = std::collections::HashSet::new();
        self.ui
            .thumb_wants
            .iter()
            .filter(|want| want.live && want.priority == gallery::ThumbPriority::Visible)
            .filter_map(|want| match self.ui.thumbs.lookup(&want.key) {
                ThumbLookup::Exact(ThumbState::Ready(img)) if img.revision != 0 => {
                    seen.insert(&want.key).then(|| (want.clone(), img.revision))
                }
                _ => None,
            })
            .collect()
    }

    /// 向宿主確認看得見的卡片有沒有新內容（每張每秒最多一次）。
    fn pump_refresh(&mut self, hwnd: HWND) -> ThumbPump {
        let cards = if self.ui.window_active {
            self.live_cards()
        } else {
            Vec::new()
        };
        let slot = RefreshSchedule::slot(unix_ms());
        let start = Instant::now();
        let visible = cards.iter().map(|(want, _)| want.key.clone()).collect();
        let refresh = &mut self.ui.thumb_progress.refresh;
        refresh.retain(&visible);
        let mut due: Vec<(ThumbWant, u64)> = cards
            .into_iter()
            .filter(|(want, _)| refresh.is_due(&want.key, slot, start))
            .collect();
        due.sort_by_key(|(want, _)| refresh.last_slot(&want.key));
        if !due.is_empty() {
            let shown = self.visibility(hwnd) == WindowVisibility::Shown;
            if !may_refresh(self.ui.window_active, shown, self.desktop_paused()) {
                self.ui.thumb_progress.refresh.active = false;
                return ThumbPump::Idle;
            }
        }
        let refresh = &mut self.ui.thumb_progress.refresh;
        refresh.active = !visible.is_empty();
        if refresh.held(start).is_some() {
            return ThumbPump::Idle;
        }
        let total = due.len();
        for (asked, (want, revision)) in due.into_iter().enumerate() {
            let budget = &self.ui.thumb_progress.refresh.budget;
            if !budget.may_start(start.elapsed(), asked)
                || (asked > 0 && search_field::input_pending())
            {
                return ThumbPump::Busy;
            }
            let began = Instant::now();
            let reply = self.render_thumbnail(&want, Some(revision), false);
            let refresh = &mut self.ui.thumb_progress.refresh;
            refresh.budget.record(began.elapsed());
            match reply {
                ThumbReply::Pending | ThumbReply::Preparing | ThumbReply::Started => {
                    refresh.retry_later(want.key, slot, began);
                }
                // 偶爾更新失敗：維持上一張
                ThumbReply::Unchanged | ThumbReply::New(ThumbState::Failed(_)) => {
                    refresh.done(want.key, slot);
                }
                ThumbReply::New(state) => {
                    refresh.done(want.key.clone(), slot);
                    refresh.dirty_since.get_or_insert(began);
                    refresh.changed.push(want.key.clone());
                    self.ui.store_thumbnail(&want.key, state);
                    let left = total - asked - 1;
                    if left > 0 {
                        // 下一張等一下再做，中間讓出畫格
                        self.redraw_refreshed(hwnd, left);
                        let resume = Instant::now() + SPREAD_GAP;
                        self.ui.thumb_progress.refresh.hold(resume);
                        return ThumbPump::Idle;
                    }
                }
            }
        }
        self.redraw_refreshed(hwnd, 0);
        ThumbPump::Idle
    }

    /// 把換了內容的卡片重畫到視窗上；這一輪還剩 `left` 張時先累積，一次重畫。
    fn redraw_refreshed(&mut self, hwnd: HWND, left: usize) {
        let now = Instant::now();
        if self.ui.thumb_progress.refresh.should_redraw(left, now) {
            if !self.ui.animating {
                self.ui.last_frame = now;
            }
            self.redraw_damage(hwnd, &Damage::Areas(Vec::new()));
        }
    }

    /// 產生還沒有的縮圖，以及外觀或設定改變後要換掉的縮圖。
    ///
    /// `live` 為 `false`（視窗不在前景，或桌面暫停）時每張只問一次：畫得出來的照樣換成新的外觀，還在等讀數的
    /// 不再詢問，也不喚醒訊息迴圈；回到前景或恢復後繼續。
    fn pump_missing(&mut self, hwnd: HWND, live: bool) -> ThumbPump {
        let start = Instant::now();
        self.thumb_clock.round_started(start);
        let flags: Vec<(gallery::ThumbPriority, bool)> = self
            .ui
            .thumb_wants
            .iter()
            .map(|w| (w.priority, self.ui.thumbs.contains(&w.key)))
            .collect();
        let order = gallery::thumb_schedule(&flags);
        let mut produced = 0usize;
        let mut changed = Vec::new();
        let mut runnable_left = false;
        let mut preparing = false;
        for (pos, &index) in order.iter().enumerate() {
            let Some(want) = self.ui.thumb_wants.get(index).cloned() else {
                continue;
            };
            // 同一張縮圖可能在這一格稍早已完成（設定頁與清單重複要求）
            if self.ui.thumbs.contains(&want.key)
                || (!live && self.ui.thumb_progress.is_pending(&want.key))
            {
                continue;
            }
            let spent = start.elapsed();
            // 外觀或設定改變：看得見的卡片一次換完，不逐張跳動
            let restyle = want.priority == gallery::ThumbPriority::Visible
                && matches!(self.ui.thumbs.lookup(&want.key), ThumbLookup::Stale(..));
            let in_budget = self.ui.thumb_progress.budget.may_start(spent, produced)
                || (restyle && spent < RESTYLE_BUDGET);
            let out_of_time = !in_budget || (produced > 0 && search_field::input_pending());
            if out_of_time {
                // 處理中的縮圖之後再問；還沒開始的留到下一格
                runnable_left = order.get(pos..).unwrap_or_default().iter().any(|&i| {
                    self.ui
                        .thumb_wants
                        .get(i)
                        .is_some_and(|w| !self.ui.thumb_progress.is_pending(&w.key))
                });
                break;
            }
            let began = Instant::now();
            match self.render_thumbnail(&want, None, !restyle) {
                ThumbReply::New(state) => {
                    let took = began.elapsed();
                    self.thumb_clock.add_render(took);
                    self.ui.thumb_progress.budget.record(took);
                    self.ui.thumb_progress.pending.remove(&want.key);
                    self.ui
                        .thumb_progress
                        .refresh
                        .done(want.key.clone(), RefreshSchedule::slot(unix_ms()));
                    changed.push(want.key.clone());
                    self.store_new_thumbnail(&want.key, state);
                    produced += 1;
                }
                ThumbReply::Started => {
                    runnable_left = true;
                    break;
                }
                // 不論視窗在不在前景都等它做完
                ThumbReply::Preparing => preparing = true,
                ThumbReply::Pending | ThumbReply::Unchanged => {
                    self.ui.thumb_progress.pending.insert(want.key);
                }
            }
        }
        self.thumb_clock.add_batch(start.elapsed());
        if produced > 0 {
            // 還在捲動時不重設 `last_frame`：產生縮圖的時間要算進下一步，捲動才不會變慢
            let damage = self.ui.thumb_damage(changed.iter());
            self.redraw_damage(hwnd, &damage);
        }
        if !self.ui.thumbnails_outstanding() {
            self.settle_thumbnails();
            return ThumbPump::Idle;
        }
        if preparing && !runnable_left && produced == 0 {
            // 只剩背景準備中的：稍後再問
            return ThumbPump::Waiting;
        }
        after_missing(runnable_left || produced > 0, live)
    }

    /// 放入剛產生的縮圖：原本只顯示骨架（沒有舊縮圖暫代）時淡入。
    fn store_new_thumbnail(&mut self, key: &super::ThumbKey, state: ThumbState) {
        let now = Instant::now();
        if matches!(state, ThumbState::Ready(_)) {
            self.thumb_clock.thumbnail_ready_at(now);
            if matches!(self.ui.thumbs.lookup(key), ThumbLookup::Missing) {
                self.ui.thumb_progress.start_fade(key.clone(), now);
                self.ui.animating = true;
            }
        }
        self.ui.store_thumbnail(key, state);
    }

    /// 這一輪要的縮圖全部完成：回報量測結果給宿主（記錄在日誌）。
    fn settle_thumbnails(&mut self) {
        let (count, bytes) = self.gpu_thumbnail_usage();
        if let Some(mut stats) = self.thumb_clock.settle(Instant::now(), count, bytes) {
            stats.cached = self.ui.thumbs.len();
            stats.cpu_bytes = self.ui.thumbs.cpu_bytes();
            let _ = (self.on_event)(ManagerHostEvent::ThumbnailsSettled(stats));
        }
    }

    /// 「+ 加入」：以 `look` 與 `size` 在桌面上放一個。保留著的同模式小工具優先沿用（連同先前的其他設定），
    /// 否則新增一個（`FP-30`）；已在桌面上的、以及設定不同的一律不動。
    /// 同一張卡片連按兩下（系統雙擊間隔內）只算一次。
    fn add_from_shelf(&mut self, w: usize, look: &WidgetLook, size: deskkit_common::WidgetSize) {
        let pressed = HitId::ShelfAdd(w, look.clone(), size);
        let blocked = self
            .ui
            .widgets
            .get(w)
            .is_none_or(|e| e.load_failed || (e.enabled && e.safe_mode_paused));
        if blocked || self.repeated_press(&pressed) {
            return;
        }
        self.place_from_shelf(w, look, size);
    }

    /// 放一個到桌面並回報結果（「加入」與從展示架拖到桌面共用）。
    pub(super) fn place_from_shelf(
        &mut self,
        w: usize,
        look: &WidgetLook,
        size: deskkit_common::WidgetSize,
    ) {
        let Some(entry) = self.ui.widgets.get(w) else {
            return;
        };
        let name = entry.manifest.widget.name.clone();
        let key = if enable_primary(&mut self.ui, w, look, size) {
            self.clear_all_undos();
            self.ui.animating = true;
            self.emit_live_change();
            self.ui.widgets.get(w).map(|e| e.instance_key.clone())
        } else {
            let package = entry_package(&self.ui, w);
            // 第一個實例停用中時它的位置還空著，能不能沿用由宿主判斷
            self.request_instance(
                &name,
                ManagerInstanceAdd {
                    package,
                    size,
                    look: look.clone(),
                    copy_of: None,
                },
            )
        };
        // 套用後才知道桌面上放不放得下（宿主回報的說明）：回報放置結果
        if let Some(key) = key {
            self.report_placed(&key, |name| {
                format!("已加入「{name}」（{}）", gallery::size_name(size))
            });
        }
    }

    /// 請宿主產生一張縮圖。`known_revision` 為已有內容的版次：宿主據此略過沒有改變的內容。
    /// `may_defer` 時宿主可以先做一部分（[`ThumbReply::Started`]）。
    fn render_thumbnail(
        &mut self,
        want: &ThumbWant,
        known_revision: Option<u64>,
        may_defer: bool,
    ) -> ThumbReply {
        let Some(entry) = self.ui.entry(want.widget) else {
            return ThumbReply::New(ThumbState::Failed("小工具已不存在".to_string()));
        };
        let mut request = ManagerThumbnailRequest {
            widget_id: entry.manifest.widget.id.clone(),
            size: want.size,
            theme: self.ui.theme,
            high_contrast: gallery_paint::thumb_palette(&self.ui),
            tone: entry.tone_override.unwrap_or(self.ui.widget_tone),
            font_family: entry
                .font_override
                .clone()
                .or_else(|| (!self.ui.widget_font.is_empty()).then(|| self.ui.widget_font.clone())),
            pixels_per_dip: thumb_pixels_per_dip(want.size, self.ui.dpi_scale),
            outset_dip: THUMB_OUTSET_DIP,
            config_values: gallery::config_for_look(&entry.config_values, &want.shown),
            shown: want.shown.clone(),
            allow_sample: true,
            known_revision,
            unchanged: false,
            result: None,
            may_defer,
            deferred: false,
            preparing: false,
            pending: false,
            // 後備的呈現方式不保證使用同一個繪圖裝置
            on_gpu: matches!(
                self.presenter,
                Presenter::Composition(_) | Presenter::Offscreen(_)
            ),
        };
        let _ = (self.on_event)(ManagerHostEvent::RenderThumbnail(&mut request));
        match request.result {
            Some(result) => ThumbReply::New(thumb_state_from(result)),
            None if request.deferred => ThumbReply::Started,
            None if request.preparing => ThumbReply::Preparing,
            None if request.pending => ThumbReply::Pending,
            None if request.unchanged => ThumbReply::Unchanged,
            None => ThumbReply::New(ThumbState::Failed(
                "這個版本的 DeskKit 無法產生預覽".to_string(),
            )),
        }
    }

    /// GPU 上的縮圖位圖數與位元組數。
    fn gpu_thumbnail_usage(&self) -> (usize, usize) {
        let bytes = self
            .ui
            .thumb_bitmaps
            .keys()
            .filter_map(|k| match self.ui.thumbs.lookup(k) {
                ThumbLookup::Exact(ThumbState::Ready(img)) => {
                    usize::try_from(u64::from(img.width_px) * u64::from(img.height_px) * 4).ok()
                }
                _ => None,
            })
            .sum();
        (self.ui.thumb_bitmaps.len(), bytes)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// 兩個模式的小工具一個（停用），設定裡另有使用者自己的值。
    pub(in crate::manager_center) fn shelf_ui() -> super::super::ManagerUiState {
        let input = shelf_input();
        super::super::ManagerUiState::from_input(&input, false, MANAGER_TAB_GALLERY)
    }

    fn mode(name: &str) -> deskkit_common::widget_look::WidgetLook {
        deskkit_common::widget_look::WidgetLook::of_mode(Some(name))
    }

    /// [`shelf_ui`] 的輸入。
    pub(in crate::manager_center) fn shelf_input() -> super::super::ManagerCenterInput {
        let manifest = deskkit_common::WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.example.monitor"
name = "監測"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"
description = "電腦狀態"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000

[[config]]
key = "mode"
label = "顯示內容"
type = "choice"
default = "cpu"
options = [{ value = "cpu", label = "處理器" }, { value = "memory", label = "記憶體" }]
"#,
        )
        .expect("manifest");
        let mut input = super::super::tests::manager_input_stub();
        input.widgets = vec![super::super::ManagerWidgetEntry {
            instance_key: manifest.widget.id.clone(),
            instance_index: 1,
            manifest,
            source: deskkit_common::package::PackageSource::Bundled,
            enabled: false,
            selected_size: deskkit_common::WidgetSize::Small2x2,
            config_values: [("theme".to_string(), "mine".to_string())].into(),
            status_note: None,
            load_failed: false,
            safe_mode_paused: false,
            card_changed_settings: vec!["mode".to_string()],
            content_tag: String::new(),
            tone_override: None,
            category_id: "system".to_string(),
            font_override: None,
        }];
        input
    }

    #[test]
    fn adding_a_mode_never_changes_the_hidden_primary() {
        use deskkit_common::WidgetSize::{Medium4x2, Small2x2};
        // 停用中的第一個實例可能留有另一種模式的內容：交給宿主決定，這裡什麼都不改
        let mut ui = shelf_ui();
        let before = ui.widgets[0].clone();
        assert!(!enable_primary(&mut ui, 0, &mode("memory"), Medium4x2));
        assert_eq!(ui.widgets[0].config_values, before.config_values);
        assert_eq!(ui.widgets[0].selected_size, before.selected_size);
        assert!(!ui.widgets[0].enabled);
        assert!(ui.config_dirty_widgets.is_empty());
        // 已在桌面上：不改它（由宿主新增一個實例）
        ui.widgets[0].enabled = true;
        assert!(!enable_primary(
            &mut ui,
            0,
            &deskkit_common::widget_look::WidgetLook::default(),
            Medium4x2
        ));
        assert_eq!(ui.widgets[0].selected_size, Small2x2);
        assert!(!enable_primary(
            &mut ui,
            9,
            &deskkit_common::widget_look::WidgetLook::default(),
            Small2x2
        ));
    }

    #[test]
    fn adding_a_package_without_modes_leaves_its_config_alone() {
        let mut ui = shelf_ui();
        assert!(enable_primary(
            &mut ui,
            0,
            &deskkit_common::widget_look::WidgetLook::default(),
            deskkit_common::WidgetSize::Small2x2
        ));
        assert!(!ui.widgets[0].config_values.contains_key("mode"));
        assert!(ui.config_dirty_widgets.is_empty());
    }

    #[test]
    fn shelf_lists_every_content_of_the_selected_category_and_search_ignores_it() {
        let mut ui = shelf_ui();
        let shown = |ui: &super::super::ManagerUiState| -> Vec<Option<String>> {
            gallery_paint::shelf_groups(ui)
                .iter()
                .flat_map(|group| &group.contents)
                .map(|content| content.id.mode.clone())
                .collect()
        };
        let both = [Some("cpu".to_string()), Some("memory".to_string())];
        assert_eq!(shown(&ui), both);
        ui.shelf.category = "system".to_string();
        assert_eq!(shown(&ui), both);
        ui.shelf.category = "time".to_string();
        assert_eq!(shown(&ui).len(), 0);
        // 搜尋找全部類別，只列出符合的內容
        ui.gallery_query = "記憶體".to_string();
        assert_eq!(shown(&ui), [Some("memory".to_string())]);
        assert_eq!(gallery_paint::active_shelf_category(&ui).name, "全部");
        // 選中的自訂類別被刪除：回到全部
        ui.gallery_query.clear();
        ui.shelf.category = "custom:9".to_string();
        assert_eq!(shown(&ui), both);
        // 沒有這個尺寸：用最接近的
        ui.shelf.size = deskkit_common::WidgetSize::XLarge6x4;
        let size =
            |ui: &super::super::ManagerUiState| gallery_paint::shelf_groups(ui)[0].contents[0].size;
        assert_eq!(size(&ui), Some(deskkit_common::WidgetSize::Medium4x2));
        // 載入失敗：整個套件只說明一次
        ui.widgets[0].load_failed = true;
        assert_eq!(shown(&ui), [None]);
        assert_eq!(size(&ui), None);
    }

    #[test]
    fn a_chosen_content_follows_the_package() {
        let mut ui = shelf_ui();
        let id = |mode: &str| gallery::ContentId {
            package: "com.example.monitor".to_string(),
            mode: Some(mode.to_string()),
        };
        let shown = |ui: &super::super::ManagerUiState| {
            let groups = gallery_paint::shelf_groups(ui);
            groups.iter().map(|g| g.contents.len()).sum::<usize>()
        };
        ui.shelf.content = Some(id("memory"));
        assert_eq!(gallery_paint::chosen_content(&ui), Some(&id("memory")));
        assert_eq!(shown(&ui), 1);
        assert!(gallery_paint::is_unfolded(&ui, &id("memory")));
        // 只有它一種：一直是展開的，也不需要「全部展開」
        gallery_paint::toggle_fold(&mut ui, &id("memory"));
        assert!(gallery_paint::is_unfolded(&ui, &id("memory")));
        let groups = gallery_paint::shelf_groups(&ui);
        assert_eq!(gallery_paint::fold_all_opens(&ui, &groups), None);
        // 套件更新後沒有這個模式：回到類別的清單
        ui.shelf.content = Some(id("gone"));
        assert_eq!(gallery_paint::chosen_content(&ui), None);
        assert_eq!(shown(&ui), 2);
    }

    /// 放了 12 種內容的展示架（清單比視窗高，可以捲動）。
    fn long_shelf_ui() -> super::super::ManagerUiState {
        let mut ui = shelf_ui();
        let template = ui.widgets[0].clone();
        ui.widgets = (0..6)
            .map(|i| {
                let mut entry = template.clone();
                entry.manifest.widget.id = format!("com.example.monitor{i}");
                entry.instance_key.clone_from(&entry.manifest.widget.id);
                entry
            })
            .collect();
        ui.gallery_order = (0..6).collect();
        ui
    }

    #[test]
    fn rows_unfold_in_place_and_keep_their_state_per_list() {
        use super::super::{
            HitId,
            tests::{paint_offscreen, with_runtime},
        };
        let hwnd = HWND::default();
        with_runtime(
            long_shelf_ui(),
            &mut |_: ManagerHostEvent<'_>| false,
            |rt| {
                let place = |rt: &super::super::WindowRuntime<'_, '_>, id: &HitId| {
                    let zone = rt.ui.hits.iter().find(|z| z.id == *id);
                    zone.map(|z| z.rect.top)
                };
                let cards = |rt: &super::super::WindowRuntime<'_, '_>| {
                    let hits = rt.ui.hits.iter();
                    hits.filter(|z| matches!(z.id, HitId::ShelfCard(..)))
                        .count()
                };
                let row = |w: usize, mode: &str| HitId::ShelfFold(w, Some(mode.to_string()));
                paint_offscreen(rt.gpu, &mut rt.ui);
                assert_eq!(cards(rt), 0, "「全部」一開始都收合");
                let above = place(rt, &row(0, "memory")).expect("row");
                let clicked = place(rt, &row(1, "cpu")).expect("row");
                rt.handle_gallery_click(hwnd, &row(1, "cpu"));
                rt.ui.snap_motion();
                paint_offscreen(rt.gpu, &mut rt.ui);
                // 點的那一列與上面的都不動，下面多出樣式
                assert_eq!(place(rt, &row(0, "memory")), Some(above));
                assert_eq!(place(rt, &row(1, "cpu")), Some(clicked));
                assert_eq!(cards(rt), 1);
                // 換到別的類別再回來：仍然展開
                rt.open_shelf_category("time");
                paint_offscreen(rt.gpu, &mut rt.ui);
                assert_eq!(cards(rt), 0);
                rt.open_shelf_category("all");
                paint_offscreen(rt.gpu, &mut rt.ui);
                assert_eq!(cards(rt), 1);
                // 全部展開，再全部收合
                rt.handle_gallery_click(hwnd, &HitId::ShelfFoldAll);
                paint_offscreen(rt.gpu, &mut rt.ui);
                assert!(cards(rt) > 1);
                rt.handle_gallery_click(hwnd, &HitId::ShelfFoldAll);
                paint_offscreen(rt.gpu, &mut rt.ui);
                assert_eq!(cards(rt), 0);
            },
        );
    }

    #[test]
    fn a_style_search_hides_the_other_styles_until_asked() {
        let mut ui = shelf_ui();
        let manifest = deskkit_common::WidgetManifest::from_toml_str(include_str!(
            "../../../../widgets/widget-system-monitor/manifest.toml"
        ));
        let entry = &mut ui.widgets[0];
        entry.manifest = manifest.expect("manifest");
        entry.instance_key.clone_from(&entry.manifest.widget.id);
        let id = gallery::ContentId {
            package: ui.widgets[0].manifest.widget.id.clone(),
            mode: Some("memory".to_string()),
        };
        let named = |ui: &super::super::ManagerUiState| -> Vec<String> {
            let groups = gallery_paint::shelf_groups(ui);
            let mut contents = groups.iter().flat_map(|g| &g.contents);
            let content = contents.find(|c| c.id == id).expect("memory");
            content.looks.iter().map(|(_, name)| name.clone()).collect()
        };
        ui.gallery_query = "橫條".to_string();
        assert_eq!(named(&ui), ["橫條"]);
        assert_eq!(gallery_paint::listed_looks(&ui, &id), Some(1));
        let label = gallery_paint::others_label(&ui, &id);
        assert_eq!(label.as_deref(), Some("另外 2 種"));
        gallery_paint::toggle_others(&mut ui, &id);
        assert_eq!(named(&ui), ["橫條", "圓環", "走勢"], "符合的留在原處");
        // 換了搜尋字詞：重新開始
        ui.forget_search_folds();
        assert_eq!(named(&ui), ["橫條"]);
        // 內容自己的名稱：全部列出，沒有「另外 N 種」
        ui.gallery_query = "記憶體".to_string();
        assert_eq!(named(&ui), ["圓環", "橫條", "走勢"]);
        assert_eq!(gallery_paint::others_label(&ui, &id), None);
    }

    #[test]
    fn a_size_icon_names_its_size_on_hover_and_to_assistive_technology() {
        use super::super::{HitId, a11y, tests::paint_offscreen};
        let gpu = crate::SharedGpuDevice::new_warp().expect("warp");
        let mut ui = shelf_ui();
        paint_offscreen(&gpu, &mut ui);
        a11y::refresh(&mut ui);
        assert_eq!(gallery_paint::size_tip(&ui), None);
        for size in gallery::SHELF_SIZES {
            // 先選好那一級，形狀才會列出來
            ui.shelf.size = size;
            paint_offscreen(&gpu, &mut ui);
            a11y::refresh(&mut ui);
            let hit = HitId::ShelfSize(size);
            let item = ui.a11y_items.iter().find(|i| i.hit.as_ref() == Some(&hit));
            let (cols, rows) = size.grid_span();
            let name = &item.expect("size").name;
            assert!(name.contains(&format!("{cols}×{rows}")), "{name}");
            ui.hovered = Some(hit);
            assert_eq!(gallery_paint::size_tip(&ui), Some(size));
            paint_offscreen(&gpu, &mut ui);
        }
    }

    #[test]
    fn the_list_is_built_once_until_a_filter_or_size_changes() {
        let mut ui = shelf_ui();
        let first = gallery_paint::shelf_groups(&ui);
        let same = |ui: &super::super::ManagerUiState| {
            std::rc::Rc::ptr_eq(&first, &gallery_paint::shelf_groups(ui))
        };
        let id = first[0].contents[0].id.clone();
        gallery_paint::toggle_fold(&mut ui, &id);
        ui.content_scroll = SpringVal::new(40.0);
        assert!(gallery_paint::is_unfolded(&ui, &id) && same(&ui));
        // 每一項條件改變都會重算
        let changes: [fn(&mut super::super::ManagerUiState); 5] = [
            |ui| ui.gallery_query = "記憶體".to_string(),
            |ui| ui.shelf.category = "system".to_string(),
            |ui| ui.shelf.size = deskkit_common::WidgetSize::Small2x2,
            |ui| ui.widgets[0].load_failed = true,
            |ui| ui.widgets[0].content_tag = "2".to_string(),
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let mut ui = shelf_ui();
            let before = gallery_paint::shelf_groups(&ui);
            change(&mut ui);
            let after = gallery_paint::shelf_groups(&ui);
            assert!(!std::rc::Rc::ptr_eq(&before, &after), "{i}");
        }
    }

    #[test]
    #[allow(clippy::panic)]
    fn a_folded_row_is_repainted_when_its_preview_arrives_later() {
        use super::super::{retained::Damage, tests::paint_offscreen};
        let gpu = crate::SharedGpuDevice::new_warp().expect("warp");
        let mut ui = shelf_ui();
        paint_offscreen(&gpu, &mut ui);
        assert_ne!(ui.thumb_wants, []);
        for want in ui.thumb_wants.clone() {
            assert!(!want.live, "收合的列不做即時更新");
            let Damage::Areas(areas) = ui.thumb_damage([&want.key].into_iter()) else {
                panic!("只重畫那一列");
            };
            assert!(!areas.is_empty(), "{:?}", want.key);
        }
    }

    #[test]
    fn a_category_with_few_contents_starts_unfolded() {
        let mut ui = shelf_ui();
        let cpu = gallery::ContentId {
            package: "com.example.monitor".to_string(),
            mode: Some("cpu".to_string()),
        };
        assert!(!gallery_paint::is_unfolded(&ui, &cpu));
        ui.shelf.category = "system".to_string();
        assert!(gallery_paint::is_unfolded(&ui, &cpu));
        ui.shelf.category = "all".to_string();
        ui.gallery_query = "處理器".to_string();
        assert!(gallery_paint::is_unfolded(&ui, &cpu), "搜尋結果直接展開");
        let mut many = long_shelf_ui();
        many.shelf.category = "system".to_string();
        let id = gallery_paint::shelf_groups(&many)[0].contents[0].id.clone();
        assert!(!gallery_paint::is_unfolded(&many, &id));
    }

    #[test]
    fn a_new_wallpaper_replaces_every_preview_once() {
        use super::super::tests::{paint_offscreen, with_runtime};
        let signature = std::cell::Cell::new(7);
        with_runtime(
            long_shelf_ui(),
            &mut |ev: ManagerHostEvent<'_>| {
                if let ManagerHostEvent::BackdropSignature(out) = ev {
                    *out = signature.get();
                }
                false
            },
            |rt| {
                // 視窗不在前景也要換：每秒更新只在前景進行
                rt.ui.window_active = false;
                assert!(!rt.poll_backdrop(), "剛開啟時的桌布不算改變");
                paint_offscreen(rt.gpu, &mut rt.ui);
                let keys = |ui: &super::super::ManagerUiState| {
                    ui.thumb_wants
                        .iter()
                        .map(|w| w.key.clone())
                        .collect::<Vec<_>>()
                };
                let old = keys(&rt.ui);
                assert!(!old.is_empty() && !rt.poll_backdrop());
                for key in old.clone() {
                    rt.ui
                        .store_thumbnail(&key, ThumbState::Failed("測試".to_string()));
                }
                assert!(!rt.ui.thumbnails_outstanding());
                signature.set(8);
                assert!(rt.poll_backdrop());
                assert!(!rt.poll_backdrop(), "同一次改變只重畫一次");
                paint_offscreen(rt.gpu, &mut rt.ui);
                let new = keys(&rt.ui);
                assert!(new.len() == old.len() && new.iter().all(|k| !old.contains(k)));
                assert!(rt.ui.thumbnails_outstanding());
                // 新圖畫好前先顯示舊的，不閃成空白
                assert!(matches!(
                    rt.ui.thumbs.lookup(&new[0]),
                    ThumbLookup::Stale(..)
                ));
            },
        );
        // 系統的透明效果開關也算
        let mut epoch = BackdropEpoch::default();
        assert!(!epoch.observe(1, true) && epoch.observe(1, false) && !epoch.observe(1, false));
        assert_eq!(epoch.count(), 1);
    }

    #[test]
    fn the_shelf_size_is_reported_to_the_host_and_restored() {
        use super::super::{
            HitId,
            tests::{paint_offscreen, with_runtime},
        };
        use deskkit_common::WidgetSize::{Medium4x2, Small2x2};
        with_runtime(
            long_shelf_ui(),
            &mut |_: ManagerHostEvent<'_>| false,
            |rt| {
                assert_eq!(rt.ui.to_result().shelf_size, Medium4x2);
                rt.ui.content_scroll = SpringVal::new(300.0);
                paint_offscreen(rt.gpu, &mut rt.ui);
                rt.handle_gallery_click(HWND::default(), &HitId::ShelfSize(Small2x2));
                paint_offscreen(rt.gpu, &mut rt.ui);
                assert_eq!(rt.ui.to_result().shelf_size, Small2x2);
                // 清單變短：不會停在內容底下的空白處
                let max = super::super::compute_max_content_scroll(&rt.ui);
                assert!(rt.ui.content_scroll.target <= max + 0.5);
            },
        );
        let mut input = super::super::tests::manager_input_stub();
        input.shelf_size = Some(Small2x2);
        let ui = super::super::ManagerUiState::from_input(&input, false, MANAGER_TAB_GALLERY);
        assert_eq!(ui.shelf.size, Small2x2);
    }

    #[test]
    fn paused_and_failed_packages_offer_what_can_be_done() {
        use super::super::{HitId, tests::paint_offscreen};
        let gpu = crate::SharedGpuDevice::new_warp().expect("warp");
        let mut ui = shelf_ui();
        ui.widgets[0].enabled = true;
        ui.widgets[0].safe_mode_paused = true;
        paint_offscreen(&gpu, &mut ui);
        let has = |ui: &super::super::ManagerUiState, hit: fn(&HitId) -> bool| {
            ui.hits.iter().any(|zone| hit(&zone.id))
        };
        assert!(has(&ui, |id| matches!(id, HitId::RetryWidget(0))));
        gallery_paint::fold_all(&mut ui);
        paint_offscreen(&gpu, &mut ui);
        assert!(!has(&ui, |id| matches!(id, HitId::ShelfAdd(..))));
        ui.widgets[0].load_failed = true;
        paint_offscreen(&gpu, &mut ui);
        assert!(has(&ui, |id| matches!(id, HitId::ReinstallWidget(0))));
        assert!(has(&ui, |id| matches!(id, HitId::WidgetUninstall(0))));
        assert!(!has(&ui, |id| matches!(
            id,
            HitId::ShelfFold(..) | HitId::ShelfCard(..)
        )));
    }

    #[test]
    fn clock_measures_first_frame_and_rounds() {
        let opened = Instant::now();
        let mut clock = ThumbClock::new(opened);
        clock.frame_drawn_at(opened + Duration::from_millis(40));
        clock.frame_drawn_at(opened + Duration::from_millis(90));
        clock.round_started(opened + Duration::from_millis(45));
        clock.add_render(Duration::from_millis(10));
        clock.add_render(Duration::from_millis(12));
        let first = clock
            .settle(opened + Duration::from_millis(500), 2, 800)
            .unwrap_or_default();
        assert_eq!(first.open_to_first_frame, Duration::from_millis(40));
        // 第一輪從開啟時算起
        assert_eq!(first.pending_to_settled, Duration::from_millis(500));
        assert_eq!(first.rendered, 2);
        assert_eq!(first.render_time, Duration::from_millis(22));
        assert!(first.initial);
        assert_eq!((first.gpu_bitmaps, first.gpu_bytes), (2, 800));
        // 之後的每一輪從開始等待時算起
        assert!(clock.settle(opened, 0, 0).is_none());
        let t = opened + Duration::from_secs(2);
        clock.round_started(t);
        clock.add_render(Duration::from_millis(5));
        let next = clock
            .settle(t + Duration::from_millis(30), 2, 800)
            .unwrap_or_default();
        assert!(!next.initial);
        assert_eq!(next.pending_to_settled, Duration::from_millis(30));
        assert_eq!(next.rendered, 1);
    }

    #[test]
    fn budget_allows_one_item_then_stops_when_the_estimate_would_overrun() {
        let mut budget = ThumbBudget::new(Duration::from_millis(4));
        // 還沒有估計：第一張一定做；之後估計為 0 時只看已花的時間
        assert!(budget.may_start(Duration::from_millis(50), 0));
        assert!(budget.may_start(Duration::from_millis(3), 1));
        assert!(!budget.may_start(Duration::from_millis(5), 1));
        // 一張沙盒渲染 30 ms：之後每格只做一張
        budget.record(Duration::from_millis(30));
        assert_eq!(budget.estimate(), Some(Duration::from_millis(30)));
        assert!(budget.may_start(Duration::ZERO, 0));
        assert!(!budget.may_start(Duration::from_millis(1), 1));
        // 快取命中（約 0.5 ms）連續幾張後估計很快降下來，一格又能做好幾張
        for _ in 0..8 {
            budget.record(Duration::from_micros(500));
        }
        let estimate = budget.estimate().unwrap_or_default();
        assert!(estimate < Duration::from_millis(1), "{estimate:?}");
        assert!(budget.may_start(Duration::from_millis(2), 3));
        assert!(!budget.may_start(Duration::from_millis(4), 3));
    }

    #[test]
    fn fades_ease_in_over_150_ms_and_expire() {
        let key = super::super::ThumbKey {
            widget_id: "a".into(),
            instance: "a".into(),
            size: deskkit_common::WidgetSize::Small2x2,
            shown: deskkit_common::widget_look::WidgetLook::default(),
            look: 0,
            config: 0,
            content: String::new(),
            density_milli: 1000,
        };
        let mut progress = ThumbProgress::default();
        let t0 = Instant::now();
        assert!(
            (progress.fade_alpha(&key, t0) - 1.0).abs() < 1e-6,
            "沒有淡入紀錄時完全不透明"
        );
        progress.start_fade(key.clone(), t0);
        assert!(progress.fade_alpha(&key, t0) < 0.01);
        let mid = progress.fade_alpha(&key, t0 + Duration::from_millis(75));
        assert!(mid > 0.5 && mid < 1.0, "緩出：一半時間已過半 {mid}");
        assert!(progress.step_fades(t0 + Duration::from_millis(100)));
        assert!(!progress.step_fades(t0 + THUMB_FADE));
        assert!((progress.fade_alpha(&key, t0 + THUMB_FADE) - 1.0).abs() < 1e-6);
        progress.start_fade(key.clone(), t0);
        progress.set_fade_override(Some(0.4));
        assert!((progress.fade_alpha(&key, t0 + THUMB_FADE * 4) - 0.4).abs() < 1e-6);
    }

    fn mode_key(mode: &str) -> super::super::ThumbKey {
        super::super::ThumbKey {
            widget_id: "a".into(),
            instance: "a".into(),
            size: deskkit_common::WidgetSize::Small2x2,
            shown: deskkit_common::widget_look::WidgetLook::of_mode(Some(mode)),
            look: 0,
            config: 0,
            content: String::new(),
            density_milli: 1000,
        }
    }

    #[test]
    fn each_mode_refreshes_at_most_once_per_second() {
        let now = Instant::now();
        let mut refresh = RefreshSchedule::default();
        let (cpu, memory) = (mode_key("cpu"), mode_key("memory"));
        // 整秒後 80 ms 才換格
        assert_eq!(
            RefreshSchedule::slot(5_079) + 1,
            RefreshSchedule::slot(5_080)
        );
        assert_eq!(RefreshSchedule::slot(5_080), RefreshSchedule::slot(6_079));
        assert_eq!(RefreshSchedule::ms_to_next_slot(5_080), 1_000);
        assert_eq!(RefreshSchedule::ms_to_next_slot(6_079), 1);
        let slot = RefreshSchedule::slot(5_100);
        assert!(refresh.is_due(&cpu, slot, now));
        refresh.done(cpu.clone(), slot);
        assert!(!refresh.is_due(&cpu, slot, now));
        assert!(
            refresh.is_due(&memory, slot, now),
            "同尺寸的另一個模式分開計算"
        );
        assert!(refresh.is_due(&cpu, slot + 1, now));
        // 系統時間被往回調也會繼續更新
        assert!(refresh.is_due(&cpu, slot - 1, now));
    }

    #[test]
    fn a_pending_refresh_is_asked_again_after_a_short_wait() {
        let now = Instant::now();
        let mut refresh = RefreshSchedule {
            active: true,
            ..RefreshSchedule::default()
        };
        refresh.retry_later(mode_key("cpu"), 5, now);
        assert!(!refresh.is_due(&mode_key("cpu"), 5, now));
        assert!(refresh.is_due(&mode_key("cpu"), 5, now + REFRESH_RETRY));
        assert_eq!(refresh.wait_ms(5_080, now), Some(251));
    }

    #[test]
    fn refresh_stops_waking_the_loop_when_paused_or_closed() {
        assert!(may_refresh(true, true, false));
        assert!(!may_refresh(false, true, false), "失去焦點");
        assert!(!may_refresh(true, false, false), "最小化或被遮蔽");
        assert!(!may_refresh(true, true, true), "桌面暫停");
        let now = Instant::now();
        let mut progress = ThumbProgress::default();
        assert_eq!(progress.refresh.wait_ms(5_080, now), None);
        progress.refresh.active = true;
        progress.refresh.done(mode_key("cpu"), 5);
        assert_eq!(progress.refresh.wait_ms(5_580, now), Some(500));
        // 捲出畫面或切到其他分頁：紀錄放掉
        progress.refresh.retain(&std::collections::HashSet::new());
        assert!(progress.refresh.cards.is_empty());
        progress.clear();
        assert_eq!(progress.refresh.wait_ms(5_580, now), None);
    }

    #[test]
    fn waiting_cards_are_not_polled_while_unfocused_or_paused() {
        for live in [true, false] {
            assert_eq!(after_missing(true, live), ThumbPump::Busy);
        }
        assert_eq!(after_missing(false, true), ThumbPump::Waiting);
        assert_eq!(after_missing(false, false), ThumbPump::Idle);
    }

    #[test]
    fn data_refreshes_wait_for_tilt_and_scroll_and_are_spread_out() {
        let now = Instant::now();
        let mut progress = ThumbProgress::default();
        progress.refresh.active = true;
        progress.hold_refresh(now);
        let almost = now + MOTION_QUIET / 2;
        assert!(progress.refresh.held(almost).is_some());
        assert_eq!(progress.refresh.held(now + MOTION_QUIET), None);
        // 較短的間隔不會提早結束傾斜或捲動的等待；停著時只在時間到了醒來
        progress.refresh.hold(now + SPREAD_GAP);
        assert_eq!(progress.refresh.held(now), Some(MOTION_QUIET));
        assert_eq!(progress.refresh.wait_ms(5_079, now), Some(151));
        // 一輪做完才重畫，太久時先重畫一次
        assert!(!progress.refresh.should_redraw(0, now), "沒有改變");
        progress.refresh.dirty_since = Some(now);
        assert!(!progress.refresh.should_redraw(3, now));
        assert!(progress.refresh.should_redraw(0, now));
        assert!(progress.refresh.should_redraw(3, now + REFRESH_REDRAW_MAX));
        // 上一輪沒輪到的先更新
        progress.refresh.done(mode_key("cpu"), 7);
        progress.refresh.done(mode_key("memory"), 6);
        let last = |mode: &str| progress.refresh.last_slot(&mode_key(mode));
        assert!(last("gpu") < last("memory") && last("memory") < last("cpu"));
    }

    #[test]
    fn long_waits_for_the_first_reading_slow_down() {
        let now = Instant::now();
        let mut progress = ThumbProgress::default();
        assert_eq!(progress.poll_wait_ms(now), THUMB_POLL_WAIT_MS);
        assert_eq!(
            progress.poll_wait_ms(now + THUMB_POLL_PATIENCE),
            THUMB_POLL_SLOW_MS
        );
    }

    #[test]
    fn only_visible_characters_start_a_search() {
        assert!(starts_search(usize::from(b'a')));
        assert!(starts_search('天' as usize));
        assert!(!starts_search(0x20));
        assert!(!starts_search(0x0D));
        assert!(!starts_search(0x1B));
        assert!(!starts_search(0x7F));
    }

    #[test]
    fn host_results_become_cache_states() {
        let ok = thumb_state_from(Ok(ManagerThumbnail {
            width_px: 2,
            height_px: 1,
            bgra_pixels: vec![0; 8],
            image: None,
            outset_dip: 16.0,
            revision: 0,
            sample: false,
        }));
        assert!(matches!(&ok, ThumbState::Ready(img)
            if img.pixels.as_ref().map(Vec::len) == Some(8)
                && (img.outset_dip - 16.0 * THUMB_SCALE).abs() < 1e-4));
        assert_eq!(
            thumb_state_from(Err("x".into())),
            ThumbState::Failed("x".into())
        );
    }

    /// 「更多小工具」：只列出沒安裝的；按「安裝」送出一次，不會同時放到桌面。
    #[test]
    fn the_more_page_installs_once_and_never_places_a_card() {
        let mut input = shelf_input();
        let mut entry = input.widgets[0].clone();
        entry.manifest.widget.id = "com.example.other".to_string();
        entry.manifest.widget.name = "其他".to_string();
        entry.instance_key.clone_from(&entry.manifest.widget.id);
        input.available = vec![super::super::ManagerAvailableWidget {
            entry,
            removed: true,
            community: None,
        }];
        let mut ui = super::super::ManagerUiState::from_input(&input, false, MANAGER_TAB_GALLERY);
        ui.entrance = super::super::SpringVal::new(1.0);
        ui.shelf.category = super::super::ia::SHELF_MORE.to_string();
        let gpu = crate::SharedGpuDevice::new_warp().expect("WARP device");
        super::super::tests::paint_offscreen(&gpu, &mut ui);
        let has = |ui: &super::super::ManagerUiState, test: fn(&HitId) -> bool| {
            ui.hits.iter().any(|z| test(&z.id))
        };
        assert!(has(&ui, |id| matches!(id, HitId::ShelfInstall(_))));
        assert!(!has(&ui, |id| matches!(id, HitId::ShelfAdd(..))));
        let install = ui
            .hits
            .iter()
            .find(|z| matches!(z.id, HitId::ShelfInstall(_)))
            .map(|z| z.id.clone())
            .expect("install");
        let sent = std::cell::RefCell::new(Vec::new());
        super::super::tests::with_runtime(
            ui,
            &mut |event| {
                if let super::super::ManagerHostEvent::LiveChange(result) = event {
                    sent.borrow_mut().push((
                        result.install_bundled_ids.clone(),
                        result.add_instances.len(),
                    ));
                }
                false
            },
            |rt| {
                rt.handle_click(HWND::default(), install.clone());
                rt.handle_click(HWND::default(), install);
                assert_eq!(*sent.borrow(), [(vec!["com.example.other".to_string()], 0)]);
            },
        );
    }
}
