//! 從小工具庫把小工具拖到桌面（`T3.1`）：純狀態機，不呼叫任何 Win32 API。
//!
//! 事件進、指令出：呼叫端把滑鼠、按鍵與系統事件轉成 [`DragEvent`]，依序執行回傳的
//! [`DragCommand`]。分身視窗見 [`crate::ghost_window`]，落點框沿用 [`crate::drop_preview`]。
//!
//! 不變式：
//! - 進入拖移後，任何結束路徑都會送出 [`DragCommand::DestroyGhost`]、收起落點框並恢復管理中心
//!   的不透明度；
//! - 落點與搬動既有小工具共用 [`GridConfig::place_strict`]，不與小工具或桌面圖示重疊；
//! - 放下之後一定會送出 [`DragCommand::RevealWidget`]（建立失敗除外），新的小工具不會一直藏著。

#![forbid(unsafe_code)]

use deskkit_common::WidgetSize;

use crate::grid::{GridConfig, RectI32};
use crate::monitors::{MonitorDescriptor, find_monitor_for_rect};
use crate::occlusion::MonitorId;

/// 按住後移動超過這個距離才算拖移（DIP）。
pub const DRAG_THRESHOLD_DIP: f32 = 6.0;
/// 游標離開管理中心後，管理中心淡到這個不透明度。
pub const MANAGER_DRAG_OPACITY: f32 = 0.30;
/// 放開後分身滑到落點的時間（毫秒）。
pub const GLIDE_MS: u64 = 220;
/// 要求顯示小工具後最多等待的時間（毫秒）；逾時就收掉分身，不讓它留在畫面上。
pub const HANDOVER_TIMEOUT_MS: u64 = 3_000;

/// 被拖移的項目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragItem {
    /// 套件識別碼
    pub package_id: String,
    /// 指定的顯示模式（`None` 為套件預設）
    pub mode: Option<String>,
    /// 小工具尺寸
    pub size: WidgetSize,
}

/// 抓取點在卡片上的相對位置（`0.0..=1.0`）。小工具庫的卡片不是 1:1，因此以比例記錄。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrabPoint {
    /// 水平比例（左 `0.0`、右 `1.0`）
    pub fx: f32,
    /// 垂直比例（上 `0.0`、下 `1.0`）
    pub fy: f32,
}

impl Default for GrabPoint {
    fn default() -> Self {
        Self { fx: 0.5, fy: 0.5 }
    }
}

impl GrabPoint {
    /// 由按下的位置與卡片圖片的矩形換算（兩者同一座標系即可）。
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn from_card(point: (i32, i32), card: RectI32) -> Self {
        let ratio = |offset: i32, len: i32| (offset as f32 / len.max(1) as f32).clamp(0.0, 1.0);
        Self {
            fx: ratio(point.0 - card.x, card.width),
            fy: ratio(point.1 - card.y, card.height),
        }
    }

    /// 抓取點在指定像素尺寸的卡片上的偏移。
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn offset(self, (width, height): (i32, i32)) -> (i32, i32) {
        let at = |ratio: f32, len: i32| {
            let safe = if ratio.is_finite() { ratio } else { 0.5 };
            (safe.clamp(0.0, 1.0) * len as f32).round() as i32
        };
        (at(self.fx, width), at(self.fy, height))
    }
}

/// 處理事件時的環境（每次呼叫都傳入目前的值）。座標一律為虛擬桌面實體像素。
#[derive(Debug, Clone, Copy)]
pub struct DragEnv<'a> {
    /// 目前的螢幕清單
    pub monitors: &'a [MonitorDescriptor],
    /// 既有小工具佔用的矩形（滑移中的以終點計）
    pub occupied: &'a [RectI32],
    /// 桌面圖示佔用的矩形
    pub desktop_icons: &'a [RectI32],
    /// 管理中心視窗的矩形（沒有顯示時為 `None`）
    pub manager_rect: Option<RectI32>,
    /// 系統是否要求減少動態效果
    pub reduce_motion: bool,
}

/// 取消拖移的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelReason {
    /// 在管理中心上放開
    DroppedOnManager,
    /// 放開的位置所在螢幕沒有空位
    NoRoom,
    /// 按下 Esc
    Escape,
    /// 失去滑鼠捕捉
    CaptureLost,
    /// 拖移中按下右鍵
    RightClick,
    /// 工作階段鎖定
    SessionLocked,
    /// 螢幕插拔、解析度或縮放比變更
    DisplayChanged,
    /// 管理中心關閉
    ManagerClosed,
    /// 拖移中的小工具已不能使用（例如套件被移除）
    Unavailable,
    /// 又開始了另一次拖移
    Superseded,
}

/// 狀態機的輸入。`now_ms` 為任意起點的單調毫秒時間。
#[derive(Debug, Clone, PartialEq)]
pub enum DragEvent {
    /// 在卡片上按下左鍵，尚未超過門檻
    Press {
        /// 被按下的項目
        item: DragItem,
        /// 抓取點
        grab: GrabPoint,
        /// 游標螢幕座標
        cursor: (i32, i32),
        /// 管理中心視窗的縮放比（門檻換算用）
        dpi_scale: f32,
    },
    /// 呼叫端已自行判斷超過門檻（見 [`exceeds_drag_threshold`]），直接開始拖移
    Start {
        /// 被拖移的項目
        item: DragItem,
        /// 抓取點
        grab: GrabPoint,
        /// 游標螢幕座標
        cursor: (i32, i32),
    },
    /// 游標移動
    Move {
        /// 游標螢幕座標
        cursor: (i32, i32),
    },
    /// 放開左鍵
    Release {
        /// 游標螢幕座標
        cursor: (i32, i32),
        /// 目前時間
        now_ms: u64,
    },
    /// 取消
    Cancel(CancelReason),
    /// 每個影格：拖移中依最新環境重算落點，放開後推進滑移與等待期限
    Tick {
        /// 目前時間
        now_ms: u64,
    },
    /// 新的小工具已經畫出第一個影格並顯示
    WidgetVisible {
        /// 對應的 [`DropResult::drag_id`]
        drag_id: u64,
    },
    /// 新的小工具建立失敗
    WidgetFailed {
        /// 對應的 [`DropResult::drag_id`]
        drag_id: u64,
    },
}

/// 游標目前位置能不能放下。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropState {
    /// 在管理中心上：放開等於取消
    OverManager,
    /// 可以放下
    Allowed,
    /// 這個螢幕沒有空位，不能放下
    Blocked,
}

/// 放下的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropResult {
    /// 這次拖移的識別碼，回報 [`DragEvent::WidgetVisible`] 時帶回
    pub drag_id: u64,
    /// 放下的項目
    pub item: DragItem,
    /// 目標螢幕
    pub monitor: MonitorId,
    /// 目標螢幕的裝置名稱
    pub monitor_device: String,
    /// 網格座標 `(col, row)`
    pub cell: (i32, i32),
    /// 落點的實體像素矩形（以它為準；貼齊工作區邊緣時不一定正好在網格點上）
    pub rect: RectI32,
    /// 小工具視窗應使用的有效 DPI（[`GridConfig::dpi`]）
    pub dpi: u32,
}

/// 狀態機的輸出，必須依序執行。
#[derive(Debug, Clone, PartialEq)]
pub enum DragCommand {
    /// 建立分身視窗（收到第一張圖片之前不會顯示）
    CreateGhost {
        /// 卡片本體的螢幕矩形
        rect: RectI32,
    },
    /// 需要這個尺寸的圖片；提供之前分身先把舊圖縮放成新尺寸
    RequestPicture {
        /// 卡片本體寬度（像素）
        width: i32,
        /// 卡片本體高度（像素）
        height: i32,
        /// 有效 DPI
        dpi: u32,
    },
    /// 移動分身（跨 DPI 時尺寸也會改變）
    MoveGhost {
        /// 卡片本體的螢幕矩形
        rect: RectI32,
    },
    /// 立即銷毀分身
    DestroyGhost,
    /// 管理中心淡出到 [`MANAGER_DRAG_OPACITY`]（`true`）或恢復不透明（`false`）
    SetManagerFaded {
        /// 是否淡出
        faded: bool,
        /// 是否播放淡入淡出（減少動態效果時為 `false`）
        animate: bool,
    },
    /// 顯示或移動落點框
    ShowPreview {
        /// 落點矩形
        rect: RectI32,
        /// 有效縮放比
        dpi_scale: f32,
    },
    /// 收起落點框
    HidePreview,
    /// 可否放下的狀態改變：分身變淡，呼叫端另外設定游標
    SetDropState(DropState),
    /// 已放下：開始建立小工具，但先不要顯示
    Dropped(DropResult),
    /// 分身已到位：顯示小工具，畫出第一個影格後回報 [`DragEvent::WidgetVisible`]
    RevealWidget {
        /// 對應的 [`DropResult::drag_id`]
        drag_id: u64,
    },
    /// 拖移已取消
    Cancelled(CancelReason),
}

/// 游標從 `origin` 移到 `cursor` 是否超過拖移門檻（大於 6 DIP）。
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn exceeds_drag_threshold(origin: (i32, i32), cursor: (i32, i32), dpi_scale: f32) -> bool {
    let scale = if dpi_scale.is_finite() {
        dpi_scale.max(0.5)
    } else {
        1.0
    };
    let (dx, dy) = ((cursor.0 - origin.0) as f32, (cursor.1 - origin.1) as f32);
    dx.hypot(dy) > DRAG_THRESHOLD_DIP * scale
}

/// 目前的落點。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Landing {
    monitor: MonitorId,
    device: String,
    cell: (i32, i32),
    rect: RectI32,
    dpi: u32,
}

/// 拖移中的狀態。後半欄位記錄「已經送出的指令」，只在改變時才送下一個。
#[derive(Debug)]
struct Dragging {
    id: u64,
    item: DragItem,
    grab: GrabPoint,
    cursor: (i32, i32),
    ghost: Option<(RectI32, u32)>,
    landing: Option<Landing>,
    preview: Option<RectI32>,
    faded: bool,
    state: Option<DropState>,
}

/// 放開之後：滑移，然後等小工具顯示。
#[derive(Debug)]
struct Settling {
    id: u64,
    from: RectI32,
    at: RectI32,
    target: RectI32,
    started_ms: u64,
    /// 已要求顯示小工具的時間
    revealed_ms: Option<u64>,
    widget_visible: bool,
}

#[derive(Debug, Default)]
enum Phase {
    #[default]
    Idle,
    Pressed {
        item: DragItem,
        grab: GrabPoint,
        origin: (i32, i32),
        dpi_scale: f32,
    },
    Dragging(Dragging),
    Settling(Settling),
}

/// 從小工具庫拖到桌面的狀態機。
#[derive(Debug, Default)]
pub struct GalleryDrag {
    phase: Phase,
    last_id: u64,
}

impl GalleryDrag {
    /// 建立閒置狀態的狀態機。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否正在拖移（已超過門檻、尚未放開）。放開前為 `false` 表示這次只是點擊。
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        matches!(self.phase, Phase::Dragging(_))
    }

    /// 是否完全閒置（沒有按下、拖移或等待交接）。
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        matches!(self.phase, Phase::Idle)
    }

    /// 是否需要逐影格的 [`DragEvent::Tick`]（拖移中或滑移中）。
    #[must_use]
    pub const fn wants_frames(&self) -> bool {
        match &self.phase {
            Phase::Dragging(_) => true,
            Phase::Settling(s) => s.revealed_ms.is_none(),
            Phase::Idle | Phase::Pressed { .. } => false,
        }
    }

    /// 等待小工具顯示的期限；到期時需要一次 [`DragEvent::Tick`]。
    #[must_use]
    pub fn handover_deadline_ms(&self) -> Option<u64> {
        match &self.phase {
            Phase::Settling(s) => s
                .revealed_ms
                .map(|at| at.saturating_add(HANDOVER_TIMEOUT_MS)),
            _ => None,
        }
    }

    /// 處理一個事件，回傳要依序執行的指令。
    #[must_use = "指令必須依序執行，否則分身或淡出狀態會殘留"]
    pub fn handle(&mut self, event: DragEvent, env: &DragEnv<'_>) -> Vec<DragCommand> {
        let mut out = Vec::new();
        match event {
            DragEvent::Press {
                item,
                grab,
                cursor,
                dpi_scale,
            } => {
                self.supersede(env, &mut out);
                self.phase = Phase::Pressed {
                    item,
                    grab,
                    origin: cursor,
                    dpi_scale,
                };
            }
            DragEvent::Start { item, grab, cursor } => {
                self.supersede(env, &mut out);
                self.begin(item, grab, cursor, env, &mut out);
            }
            DragEvent::Move { cursor } => self.on_move(cursor, env, &mut out),
            DragEvent::Release { cursor, now_ms } => {
                self.on_release(cursor, now_ms, env, &mut out);
            }
            DragEvent::Cancel(reason) => self.on_cancel(reason, env, &mut out),
            DragEvent::Tick { now_ms } => self.on_tick(now_ms, env, &mut out),
            DragEvent::WidgetVisible { drag_id } => {
                if let Phase::Settling(s) = &mut self.phase {
                    if s.id == drag_id {
                        s.widget_visible = true;
                        if s.revealed_ms.is_some() {
                            out.push(DragCommand::DestroyGhost);
                            self.phase = Phase::Idle;
                        }
                    }
                }
            }
            DragEvent::WidgetFailed { drag_id } => {
                if matches!(&self.phase, Phase::Settling(s) if s.id == drag_id) {
                    out.push(DragCommand::DestroyGhost);
                    self.phase = Phase::Idle;
                }
            }
        }
        out
    }

    fn begin(
        &mut self,
        item: DragItem,
        grab: GrabPoint,
        cursor: (i32, i32),
        env: &DragEnv<'_>,
        out: &mut Vec<DragCommand>,
    ) {
        self.last_id += 1;
        self.phase = Phase::Dragging(Dragging {
            id: self.last_id,
            item,
            grab,
            cursor,
            ghost: None,
            landing: None,
            preview: None,
            faded: false,
            state: None,
        });
        self.follow(cursor, env, out);
    }

    fn on_move(&mut self, cursor: (i32, i32), env: &DragEnv<'_>, out: &mut Vec<DragCommand>) {
        match std::mem::take(&mut self.phase) {
            Phase::Pressed {
                item,
                grab,
                origin,
                dpi_scale,
            } if exceeds_drag_threshold(origin, cursor, dpi_scale) => {
                self.begin(item, grab, cursor, env, out);
            }
            other => {
                self.phase = other;
                self.follow(cursor, env, out);
            }
        }
    }

    /// 拖移中：讓分身、落點與管理中心的淡出狀態跟上游標。
    fn follow(&mut self, cursor: (i32, i32), env: &DragEnv<'_>, out: &mut Vec<DragCommand>) {
        let Phase::Dragging(drag) = &mut self.phase else {
            return;
        };
        drag.cursor = cursor;
        if !drag.update(env, out) {
            self.on_cancel(CancelReason::DisplayChanged, env, out);
        }
    }

    fn on_release(
        &mut self,
        cursor: (i32, i32),
        now_ms: u64,
        env: &DragEnv<'_>,
        out: &mut Vec<DragCommand>,
    ) {
        if matches!(self.phase, Phase::Pressed { .. }) {
            // 沒有超過門檻就放開：只是點擊
            self.phase = Phase::Idle;
            return;
        }
        // 以放開當下的位置與佔用情況為準
        self.follow(cursor, env, out);
        let drag = match std::mem::take(&mut self.phase) {
            Phase::Dragging(drag) => drag,
            other => {
                self.phase = other;
                return;
            }
        };
        let (Some(landing), Some((from, _))) = (drag.landing.clone(), drag.ghost) else {
            let reason = if drag.state == Some(DropState::OverManager) {
                CancelReason::DroppedOnManager
            } else {
                CancelReason::NoRoom
            };
            drag.cancel(reason, env, out);
            return;
        };
        drag.clear_feedback(env, out);
        out.push(DragCommand::Dropped(DropResult {
            drag_id: drag.id,
            item: drag.item,
            monitor: landing.monitor,
            monitor_device: landing.device,
            cell: landing.cell,
            rect: landing.rect,
            dpi: landing.dpi,
        }));
        self.phase = Phase::Settling(Settling {
            id: drag.id,
            from,
            at: from,
            target: landing.rect,
            started_ms: now_ms,
            revealed_ms: None,
            widget_visible: false,
        });
        if env.reduce_motion {
            self.on_tick(now_ms, env, out);
        }
    }

    fn on_cancel(&mut self, reason: CancelReason, env: &DragEnv<'_>, out: &mut Vec<DragCommand>) {
        match std::mem::take(&mut self.phase) {
            Phase::Idle | Phase::Pressed { .. } => {}
            Phase::Dragging(drag) => drag.cancel(reason, env, out),
            Phase::Settling(s) => match reason {
                // 已經放下：放開左鍵時的 `ReleaseCapture` 也會走到這裡，不影響結果
                CancelReason::Escape
                | CancelReason::CaptureLost
                | CancelReason::RightClick
                | CancelReason::DroppedOnManager
                | CancelReason::NoRoom => self.phase = Phase::Settling(s),
                CancelReason::SessionLocked
                | CancelReason::DisplayChanged
                | CancelReason::ManagerClosed
                | CancelReason::Unavailable
                | CancelReason::Superseded => s.finish_now(out),
            },
        }
    }

    fn supersede(&mut self, env: &DragEnv<'_>, out: &mut Vec<DragCommand>) {
        self.on_cancel(CancelReason::Superseded, env, out);
    }

    fn on_tick(&mut self, now_ms: u64, env: &DragEnv<'_>, out: &mut Vec<DragCommand>) {
        match &mut self.phase {
            Phase::Dragging(drag) => {
                let cursor = drag.cursor;
                self.follow(cursor, env, out);
            }
            Phase::Settling(s) => {
                if s.step(now_ms, env.reduce_motion, out) {
                    self.phase = Phase::Idle;
                }
            }
            Phase::Idle | Phase::Pressed { .. } => {}
        }
    }
}

impl Dragging {
    /// 依目前游標與環境重算，只送出有變化的部分。沒有任何螢幕時回傳 `false`。
    fn update(&mut self, env: &DragEnv<'_>, out: &mut Vec<DragCommand>) -> bool {
        // 零尺寸矩形的中心就是游標本身
        let point = RectI32::new(self.cursor.0, self.cursor.1, 0, 0);
        let Some(mon) = find_monitor_for_rect(env.monitors, point) else {
            return false;
        };
        let grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
        let (width, height) = grid.widget_pixel_size(self.item.size);
        let (ox, oy) = self.grab.offset((width, height));
        let rect = RectI32::new(self.cursor.0 - ox, self.cursor.1 - oy, width, height);

        match self.ghost {
            None => out.push(DragCommand::CreateGhost { rect }),
            Some((old, _)) if old != rect => out.push(DragCommand::MoveGhost { rect }),
            Some(_) => {}
        }
        if self.ghost.is_none_or(|(_, dpi)| dpi != grid.dpi) {
            out.push(DragCommand::RequestPicture {
                width,
                height,
                dpi: grid.dpi,
            });
        }
        self.ghost = Some((rect, grid.dpi));

        let over_manager = env.manager_rect.is_some_and(|m| contains(m, self.cursor));
        self.landing = if over_manager {
            None
        } else {
            grid.place_strict(
                Some((rect.x, rect.y)),
                self.item.size,
                mon.work_area,
                env.occupied,
                env.desktop_icons,
            )
            .map(|slot| Landing {
                monitor: mon.id,
                device: mon.device_name.clone(),
                cell: grid.rect_to_grid_coords(slot, mon.work_area),
                rect: slot,
                dpi: grid.dpi,
            })
        };

        self.set_faded(!over_manager, env, out);
        let slot = self.landing.as_ref().map(|l| l.rect);
        if slot != self.preview {
            self.preview = slot;
            out.push(
                slot.map_or(DragCommand::HidePreview, |rect| DragCommand::ShowPreview {
                    rect,
                    dpi_scale: grid.scale(),
                }),
            );
        }
        let state = if over_manager {
            DropState::OverManager
        } else if self.landing.is_some() {
            DropState::Allowed
        } else {
            DropState::Blocked
        };
        if self.state != Some(state) {
            self.state = Some(state);
            out.push(DragCommand::SetDropState(state));
        }
        true
    }

    fn set_faded(&mut self, faded: bool, env: &DragEnv<'_>, out: &mut Vec<DragCommand>) {
        if self.faded != faded {
            self.faded = faded;
            out.push(DragCommand::SetManagerFaded {
                faded,
                animate: !env.reduce_motion,
            });
        }
    }

    /// 收起落點框並恢復管理中心。
    fn clear_feedback(&self, env: &DragEnv<'_>, out: &mut Vec<DragCommand>) {
        if self.preview.is_some() {
            out.push(DragCommand::HidePreview);
        }
        if self.faded {
            out.push(DragCommand::SetManagerFaded {
                faded: false,
                animate: !env.reduce_motion,
            });
        }
    }

    fn cancel(&self, reason: CancelReason, env: &DragEnv<'_>, out: &mut Vec<DragCommand>) {
        out.push(DragCommand::DestroyGhost);
        self.clear_feedback(env, out);
        out.push(DragCommand::Cancelled(reason));
    }
}

impl Settling {
    /// 推進一步；回傳是否已結束。
    fn step(&mut self, now_ms: u64, reduce_motion: bool, out: &mut Vec<DragCommand>) -> bool {
        if let Some(at) = self.revealed_ms {
            let expired = now_ms.saturating_sub(at) >= HANDOVER_TIMEOUT_MS;
            if expired {
                out.push(DragCommand::DestroyGhost);
            }
            return expired;
        }
        let elapsed = now_ms.saturating_sub(self.started_ms);
        let arrived = reduce_motion || elapsed >= GLIDE_MS;
        let next = if arrived {
            self.target
        } else {
            glide_rect(self.from, self.target, elapsed)
        };
        if next != self.at {
            self.at = next;
            out.push(DragCommand::MoveGhost { rect: next });
        }
        if arrived {
            self.revealed_ms = Some(now_ms);
            out.push(DragCommand::RevealWidget { drag_id: self.id });
            if self.widget_visible {
                out.push(DragCommand::DestroyGhost);
                return true;
            }
        }
        false
    }

    /// 不再等待：讓小工具顯示並收掉分身。
    fn finish_now(&self, out: &mut Vec<DragCommand>) {
        if self.revealed_ms.is_none() {
            out.push(DragCommand::RevealWidget { drag_id: self.id });
        }
        out.push(DragCommand::DestroyGhost);
    }
}

const fn contains(rect: RectI32, (x, y): (i32, i32)) -> bool {
    x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom()
}

/// 滑移途中的位置（ease-out cubic，不過衝）。尺寸固定為終點尺寸。
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn glide_rect(from: RectI32, target: RectI32, elapsed_ms: u64) -> RectI32 {
    let t = (elapsed_ms as f32 / GLIDE_MS as f32).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - t).powi(3);
    let lerp = |a: i32, b: i32| a + ((b - a) as f32 * eased).round() as i32;
    RectI32::new(
        lerp(from.x, target.x),
        lerp(from.y, target.y),
        target.width,
        target.height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 沒有任何指令（失敗時會印出多出來的指令）。
    const NOTHING: [DragCommand; 0] = [];
    const MANAGER: RectI32 = RectI32::new(300, 200, 800, 600);

    fn monitor(id: isize, bounds: RectI32, dpi: u32) -> MonitorDescriptor {
        #[allow(clippy::cast_precision_loss)]
        let dpi_scale = dpi as f32 / 96.0;
        MonitorDescriptor {
            id: MonitorId(id),
            device_name: format!("\\\\.\\DISPLAY{id}"),
            hardware_id: format!("HW{id}"),
            is_primary: id == 1,
            bounds,
            work_area: RectI32::new(bounds.x, bounds.y, bounds.width, bounds.height - 48),
            dpi,
            dpi_scale,
        }
    }

    /// 主螢幕 100%，左上方另有一台 150% 的 4K（負座標）。
    fn monitors() -> Vec<MonitorDescriptor> {
        vec![
            monitor(1, RectI32::new(0, 0, 1920, 1080), 96),
            monitor(2, RectI32::new(-3840, -600, 3840, 2160), 144),
        ]
    }

    fn env(monitors: &[MonitorDescriptor]) -> DragEnv<'_> {
        DragEnv {
            monitors,
            occupied: &[],
            desktop_icons: &[],
            manager_rect: Some(MANAGER),
            reduce_motion: false,
        }
    }

    fn item() -> DragItem {
        DragItem {
            package_id: "com.deskkit.time".to_string(),
            mode: Some("analog".to_string()),
            size: WidgetSize::Small2x2,
        }
    }

    fn start(drag: &mut GalleryDrag, cursor: (i32, i32), env: &DragEnv<'_>) -> Vec<DragCommand> {
        let event = DragEvent::Start {
            item: item(),
            grab: GrabPoint { fx: 0.25, fy: 0.5 },
            cursor,
        };
        drag.handle(event, env)
    }

    fn mv(drag: &mut GalleryDrag, cursor: (i32, i32), env: &DragEnv<'_>) -> Vec<DragCommand> {
        drag.handle(DragEvent::Move { cursor }, env)
    }

    fn ghost_rect(cmds: &[DragCommand]) -> Option<RectI32> {
        cmds.iter().rev().find_map(|c| match c {
            DragCommand::CreateGhost { rect } | DragCommand::MoveGhost { rect } => Some(*rect),
            _ => None,
        })
    }

    fn dropped(cmds: &[DragCommand]) -> DropResult {
        cmds.iter()
            .find_map(|c| match c {
                DragCommand::Dropped(r) => Some(r.clone()),
                _ => None,
            })
            .expect("dropped")
    }

    #[test]
    fn threshold_is_six_dip_at_every_scale() {
        let mons = monitors();
        for (scale, at_limit) in [(1.0, 6), (1.25, 7), (1.5, 9), (2.0, 12), (3.0, 18)] {
            let mut drag = GalleryDrag::new();
            let press = DragEvent::Press {
                item: item(),
                grab: GrabPoint::default(),
                cursor: (500, 400),
                dpi_scale: scale,
            };
            assert_eq!(drag.handle(press, &env(&mons)), NOTHING);
            assert_eq!(mv(&mut drag, (500 + at_limit, 400), &env(&mons)), NOTHING);
            assert!(!drag.is_dragging(), "scale {scale}: at the limit");
            let cmds = mv(&mut drag, (500, 400 - at_limit - 1), &env(&mons));
            assert!(drag.is_dragging(), "scale {scale}: past the limit");
            assert!(matches!(cmds[0], DragCommand::CreateGhost { .. }));
        }
        // 斜向以直線距離計：5,5 = 7.07
        assert!(exceeds_drag_threshold((0, 0), (5, 5), 1.0));
        assert!(!exceeds_drag_threshold((0, 0), (4, 4), 1.0));
    }

    #[test]
    fn click_without_moving_is_silent() {
        let mons = monitors();
        let mut drag = GalleryDrag::new();
        let press = DragEvent::Press {
            item: item(),
            grab: GrabPoint::default(),
            cursor: (500, 400),
            dpi_scale: 1.0,
        };
        let _ = drag.handle(press.clone(), &env(&mons));
        let release = DragEvent::Release {
            cursor: (502, 401),
            now_ms: 0,
        };
        assert_eq!(drag.handle(release, &env(&mons)), NOTHING);
        assert!(drag.is_idle());
        let _ = drag.handle(press, &env(&mons));
        let esc = DragEvent::Cancel(CancelReason::Escape);
        assert_eq!(drag.handle(esc, &env(&mons)), NOTHING);
        assert!(drag.is_idle());
    }

    #[test]
    fn leaving_and_reentering_the_manager_toggles_feedback_once() {
        let mons = monitors();
        let env = env(&mons);
        let mut drag = GalleryDrag::new();
        let cmds = start(&mut drag, (500, 400), &env);
        assert_eq!(
            cmds,
            vec![
                DragCommand::CreateGhost {
                    rect: RectI32::new(460, 320, 160, 160)
                },
                DragCommand::RequestPicture {
                    width: 160,
                    height: 160,
                    dpi: 96
                },
                DragCommand::SetDropState(DropState::OverManager),
            ]
        );
        let out = mv(&mut drag, (1300, 400), &env);
        assert_eq!(out.len(), 4, "{out:?}");
        assert_eq!(
            out[1],
            DragCommand::SetManagerFaded {
                faded: true,
                animate: true
            }
        );
        assert!(matches!(out[2], DragCommand::ShowPreview { .. }));
        assert_eq!(out[3], DragCommand::SetDropState(DropState::Allowed));
        // 同一格內的小移動只移動分身；完全沒動則沒有指令
        let small = mv(&mut drag, (1301, 400), &env);
        assert!(matches!(small[..], [DragCommand::MoveGhost { .. }]));
        assert_eq!(mv(&mut drag, (1301, 400), &env), NOTHING);
        let back = mv(&mut drag, (500, 400), &env);
        assert_eq!(
            back[1..],
            [
                DragCommand::SetManagerFaded {
                    faded: false,
                    animate: true
                },
                DragCommand::HidePreview,
                DragCommand::SetDropState(DropState::OverManager),
            ]
        );
        // 右邊界不算在管理中心內
        let edge = mv(&mut drag, (MANAGER.right(), 400), &env);
        assert!(edge.contains(&DragCommand::SetDropState(DropState::Allowed)));
    }

    #[test]
    fn crossing_to_a_negative_monitor_rescales_and_keeps_the_grab_point() {
        let mons = monitors();
        let env = env(&mons);
        let mut drag = GalleryDrag::new();
        let _ = start(&mut drag, (500, 400), &env);
        let out = mv(&mut drag, (-2000, -300), &env);
        // 150%：240 px，抓取點 (0.25, 0.5) 仍在游標下
        assert_eq!(ghost_rect(&out), Some(RectI32::new(-2060, -420, 240, 240)));
        assert!(out.contains(&DragCommand::RequestPicture {
            width: 240,
            height: 240,
            dpi: 144
        }));
        // 同一螢幕內不重複要圖
        let again = mv(&mut drag, (-1900, -300), &env);
        assert!(
            !again
                .iter()
                .any(|c| matches!(c, DragCommand::RequestPicture { .. }))
        );
        let release = DragEvent::Release {
            cursor: (-1900, -300),
            now_ms: 0,
        };
        let result = dropped(&drag.handle(release, &env));
        assert_eq!(result.monitor, MonitorId(2));
        assert_eq!(result.monitor_device, "\\\\.\\DISPLAY2");
        assert_eq!(result.dpi, 144);
        assert_eq!(result.item, item());
        let grid = GridConfig::for_monitor(mons[1].work_area, 1.5);
        let expected = grid.snap_to_work_area(-1960, -420, WidgetSize::Small2x2, mons[1].work_area);
        assert_eq!(result.rect, expected);
        assert_eq!(
            grid.grid_coords_to_rect(
                result.cell.0,
                result.cell.1,
                WidgetSize::Small2x2,
                mons[1].work_area
            ),
            expected
        );
        // 回到 100% 螢幕再次要求原尺寸
        let _ = start(&mut drag, (-1900, -300), &env);
        let home = mv(&mut drag, (1500, 500), &env);
        assert!(home.contains(&DragCommand::RequestPicture {
            width: 160,
            height: 160,
            dpi: 96
        }));
    }

    #[test]
    fn occupied_cells_and_icons_are_avoided_like_a_moved_widget() {
        let mons = monitors();
        let grid = GridConfig::for_monitor(mons[0].work_area, 1.0);
        let taken = [grid.snap_to_work_area(1460, 420, WidgetSize::Small2x2, mons[0].work_area)];
        let icons = [RectI32::new(taken[0].right() + 16, taken[0].y, 80, 80)];
        let mut e = env(&mons);
        e.occupied = &taken;
        e.desktop_icons = &icons;
        let mut drag = GalleryDrag::new();
        let _ = start(&mut drag, (1500, 500), &e);
        let release = DragEvent::Release {
            cursor: (1500, 500),
            now_ms: 0,
        };
        let result = dropped(&drag.handle(release, &e));
        assert!(!result.rect.intersects(taken[0]) && !result.rect.intersects(icons[0]));
        assert_eq!(
            Some(result.rect),
            grid.place_strict(
                Some((1460, 420)),
                WidgetSize::Small2x2,
                mons[0].work_area,
                &taken,
                &icons
            )
        );
    }

    #[test]
    fn full_monitor_blocks_even_when_another_has_room() {
        let mons = monitors();
        let full = [mons[0].work_area];
        let mut e = env(&mons);
        e.occupied = &full;
        let mut drag = GalleryDrag::new();
        let _ = start(&mut drag, (500, 400), &e);
        let out = mv(&mut drag, (1500, 500), &e);
        assert!(out.contains(&DragCommand::SetDropState(DropState::Blocked)));
        assert!(
            !out.iter()
                .any(|c| matches!(c, DragCommand::ShowPreview { .. }))
        );
        // 移到有空位的螢幕就恢復
        let other = mv(&mut drag, (-2000, 0), &e);
        assert!(other.contains(&DragCommand::SetDropState(DropState::Allowed)));
        let _ = mv(&mut drag, (1500, 500), &e);
        let release = DragEvent::Release {
            cursor: (1500, 500),
            now_ms: 0,
        };
        let end = drag.handle(release, &e);
        assert_eq!(
            end,
            vec![
                DragCommand::DestroyGhost,
                DragCommand::SetManagerFaded {
                    faded: false,
                    animate: true
                },
                DragCommand::Cancelled(CancelReason::NoRoom),
            ]
        );
        assert!(drag.is_idle());
    }

    #[test]
    fn tick_reacts_to_occupancy_changing_under_a_still_cursor() {
        let mons = monitors();
        let mut drag = GalleryDrag::new();
        let _ = start(&mut drag, (1500, 500), &env(&mons));
        let tick = DragEvent::Tick { now_ms: 5 };
        assert_eq!(drag.handle(tick.clone(), &env(&mons)), NOTHING);
        let full = [mons[0].work_area];
        let mut e = env(&mons);
        e.occupied = &full;
        assert_eq!(
            drag.handle(tick, &e),
            vec![
                DragCommand::HidePreview,
                DragCommand::SetDropState(DropState::Blocked)
            ]
        );
    }

    #[test]
    fn every_cancel_route_restores_everything() {
        let mons = monitors();
        for reason in [
            CancelReason::Escape,
            CancelReason::CaptureLost,
            CancelReason::RightClick,
            CancelReason::SessionLocked,
            CancelReason::DisplayChanged,
            CancelReason::ManagerClosed,
        ] {
            let mut drag = GalleryDrag::new();
            let _ = start(&mut drag, (1500, 500), &env(&mons));
            let out = drag.handle(DragEvent::Cancel(reason), &env(&mons));
            assert_eq!(
                out,
                vec![
                    DragCommand::DestroyGhost,
                    DragCommand::HidePreview,
                    DragCommand::SetManagerFaded {
                        faded: false,
                        animate: true
                    },
                    DragCommand::Cancelled(reason),
                ]
            );
            assert!(drag.is_idle());
            // 取消後 `ReleaseCapture` 帶來的事件與遲到的滑鼠訊息都不再有作用
            let late = DragEvent::Cancel(CancelReason::CaptureLost);
            assert_eq!(drag.handle(late, &env(&mons)), NOTHING);
            assert_eq!(mv(&mut drag, (10, 10), &env(&mons)), NOTHING);
        }
    }

    #[test]
    fn dropping_back_on_the_manager_cancels() {
        let mons = monitors();
        let mut drag = GalleryDrag::new();
        let _ = start(&mut drag, (1500, 500), &env(&mons));
        let release = DragEvent::Release {
            cursor: (500, 400),
            now_ms: 0,
        };
        let out = drag.handle(release, &env(&mons));
        assert_eq!(
            out.last(),
            Some(&DragCommand::Cancelled(CancelReason::DroppedOnManager))
        );
        for wanted in [
            DragCommand::DestroyGhost,
            DragCommand::HidePreview,
            DragCommand::SetManagerFaded {
                faded: false,
                animate: true,
            },
        ] {
            assert_eq!(out.iter().filter(|c| **c == wanted).count(), 1);
        }
        assert!(drag.is_idle());
    }

    /// 在主螢幕桌面放開，回傳結果。
    fn drop_on_desktop(
        drag: &mut GalleryDrag,
        env: &DragEnv<'_>,
    ) -> (DropResult, Vec<DragCommand>) {
        let _ = start(drag, (1500, 500), env);
        let release = DragEvent::Release {
            cursor: (1500, 500),
            now_ms: 1_000,
        };
        let out = drag.handle(release, env);
        (dropped(&out), out)
    }

    #[test]
    fn drop_glides_then_hands_over() {
        let mons = monitors();
        let env = env(&mons);
        let mut drag = GalleryDrag::new();
        let (result, out) = drop_on_desktop(&mut drag, &env);
        assert_eq!(out[0], DragCommand::HidePreview);
        assert!(drag.wants_frames() && !drag.is_dragging());
        // 放開左鍵造成的捕捉遺失不影響已完成的放下
        for reason in [
            CancelReason::CaptureLost,
            CancelReason::Escape,
            CancelReason::RightClick,
        ] {
            assert_eq!(drag.handle(DragEvent::Cancel(reason), &env), NOTHING);
        }
        let mid = drag.handle(DragEvent::Tick { now_ms: 1_050 }, &env);
        let mid_rect = ghost_rect(&mid).expect("mid glide");
        assert_ne!(mid_rect, result.rect);
        let end = drag.handle(
            DragEvent::Tick {
                now_ms: 1_000 + GLIDE_MS,
            },
            &env,
        );
        assert_eq!(
            end,
            vec![
                DragCommand::MoveGhost { rect: result.rect },
                DragCommand::RevealWidget {
                    drag_id: result.drag_id
                },
            ]
        );
        assert!(!drag.wants_frames());
        let wrong = DragEvent::WidgetVisible {
            drag_id: result.drag_id + 1,
        };
        assert_eq!(drag.handle(wrong, &env), NOTHING);
        let visible = DragEvent::WidgetVisible {
            drag_id: result.drag_id,
        };
        assert_eq!(drag.handle(visible, &env), vec![DragCommand::DestroyGhost]);
        assert!(drag.is_idle());
    }

    #[test]
    fn handover_never_strands_the_ghost() {
        let mons = monitors();
        let env = env(&mons);
        let mut drag = GalleryDrag::new();
        // 小工具在滑移途中就準備好
        let (r, _) = drop_on_desktop(&mut drag, &env);
        let visible = DragEvent::WidgetVisible { drag_id: r.drag_id };
        assert_eq!(drag.handle(visible, &env), NOTHING);
        let out = drag.handle(DragEvent::Tick { now_ms: 2_000 }, &env);
        assert_eq!(out.last(), Some(&DragCommand::DestroyGhost));
        // 小工具一直沒有顯示
        let _ = drop_on_desktop(&mut drag, &env);
        let _ = drag.handle(DragEvent::Tick { now_ms: 2_000 }, &env);
        let deadline = drag.handover_deadline_ms().expect("deadline");
        let early = DragEvent::Tick {
            now_ms: deadline - 1,
        };
        assert_eq!(drag.handle(early, &env), NOTHING);
        let due = DragEvent::Tick { now_ms: deadline };
        assert_eq!(drag.handle(due, &env), vec![DragCommand::DestroyGhost]);
        // 建立失敗
        let (r, _) = drop_on_desktop(&mut drag, &env);
        let failed = DragEvent::WidgetFailed { drag_id: r.drag_id };
        assert_eq!(drag.handle(failed, &env), vec![DragCommand::DestroyGhost]);
        assert!(drag.is_idle());
        // 滑移途中鎖定、螢幕變更或又開始拖移：小工具照樣顯示
        for reason in [CancelReason::SessionLocked, CancelReason::DisplayChanged] {
            let (r, _) = drop_on_desktop(&mut drag, &env);
            assert_eq!(
                drag.handle(DragEvent::Cancel(reason), &env),
                vec![
                    DragCommand::RevealWidget { drag_id: r.drag_id },
                    DragCommand::DestroyGhost
                ]
            );
            assert!(drag.is_idle());
        }
        let (r, _) = drop_on_desktop(&mut drag, &env);
        let next = start(&mut drag, (500, 400), &env);
        assert_eq!(
            next[..2],
            [
                DragCommand::RevealWidget { drag_id: r.drag_id },
                DragCommand::DestroyGhost
            ]
        );
        assert!(matches!(next[2], DragCommand::CreateGhost { .. }));
    }

    #[test]
    fn reduce_motion_skips_glide_and_fades() {
        let mons = monitors();
        let mut e = env(&mons);
        e.reduce_motion = true;
        let mut drag = GalleryDrag::new();
        let start_cmds = start(&mut drag, (1500, 500), &e);
        assert!(start_cmds.contains(&DragCommand::SetManagerFaded {
            faded: true,
            animate: false
        }));
        let release = DragEvent::Release {
            cursor: (1500, 500),
            now_ms: 7,
        };
        let out = drag.handle(release, &e);
        let r = dropped(&out);
        assert_eq!(
            out[out.len() - 2..],
            [
                DragCommand::MoveGhost { rect: r.rect },
                DragCommand::RevealWidget { drag_id: r.drag_id },
            ]
        );
        assert!(!drag.wants_frames());
    }

    #[test]
    fn losing_every_monitor_cancels() {
        let mons = monitors();
        let mut drag = GalleryDrag::new();
        let _ = start(&mut drag, (1500, 500), &env(&mons));
        let out = mv(&mut drag, (1501, 500), &env(&[]));
        assert_eq!(out[0], DragCommand::DestroyGhost);
        assert!(drag.is_idle());
    }

    #[test]
    fn grab_point_is_clamped_to_the_card() {
        let card = RectI32::new(-100, 50, 200, 100);
        let grab = GrabPoint::from_card((-50, 100), card);
        assert_eq!(grab.offset((160, 160)), (40, 80));
        assert_eq!(
            GrabPoint::from_card((-900, 900), card).offset((160, 160)),
            (0, 160)
        );
        let nan = GrabPoint {
            fx: f32::NAN,
            fy: 2.0,
        };
        assert_eq!(nan.offset((160, 160)), (80, 160));
    }
}
