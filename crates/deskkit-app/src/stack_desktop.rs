//! Smart Stack 的桌面行為（`FP-31`）：滾輪／點圓點換成員、拖移疊放、移出堆疊、自動輪替。
//!
//! - 換成員在**同一個視窗**內進行：卡片外框與陰影不動，只有內容沿捲動方向滑動（與 iOS／macOS 相同）。
//! - 剛換走的成員暫存（最多 [`MAX_PARKED`] 個、[`PARK_TTL`] 後釋放）：來回切換不重新載入、不重新連網，
//!   宿主動作的頻率限制與即時資料（天氣等）都跟著保留。暫存期間不喚醒、不訂閱遙測。
//! - 純資料規則在 [`crate::smart_stack`]；這裡是視窗、沙盒與主迴圈的部分。

#![forbid(unsafe_code)]

use super::*;
use crate::desktop_toast::{DesktopToast, ToastAnchor, ToastContent};
use crate::smart_stack::{self, CardSpot, DeskBefore, StackOp, StackOpKind, StackSnapshot};
use crate::stack_ops::{
    self, NoticeAnchor, QueuedStackOp, StackNotice, StackOps, ValidEdit, scope_fingerprint,
};
use deskkit_desktop::SmartStackGroup;
use deskkit_render::ManagerStackNoticeKind;
use deskkit_render::stack_dots::DotSide;
use deskkit_render::{StackIndicator, StackVisual};

/// 滾輪累積到一格（`WHEEL_DELTA`）才換成員；觸控板一次只送很小的量，累積後同樣是一格一個。
const STACK_WHEEL_STEP: i32 = 120;
/// 換成員後忽略滾輪的時間；冷卻期間持續收到滾輪（觸控板慣性）就延長，滾輪停下來才再開放。
const STACK_SWITCH_COOLDOWN: Duration = Duration::from_millis(280);
/// 冷卻期間每收到一次滾輪延長的時間。
const STACK_INERTIA_EXTEND: Duration = Duration::from_millis(160);
/// 開啟「自動輪替」的堆疊多久換下一個。
pub(super) const STACK_AUTO_ROTATE_INTERVAL: Duration =
    Duration::from_secs(deskkit_common::ui_copy::STACK_AUTO_ROTATE_MINUTES * 60);
/// 各堆疊自動輪替的錯開間隔（不會所有堆疊在同一秒一起換）。
const STACK_ROTATE_STAGGER: Duration = Duration::from_secs(37);
/// 游標停在堆疊上時自動輪替延後的時間。
const STACK_ROTATE_HOVER_DELAY: Duration = Duration::from_secs(60);
/// 換成員後頁碼圓點停留的時間（自動輪替與滾輪都讓使用者知道「換到第幾個」）。
const STACK_REVEAL: Duration = Duration::from_millis(1200);
/// 拖移時對準另一個小工具多久才進入「疊放」（避免想擠開別人時誤疊）。
const STACK_DROP_DWELL: Duration = Duration::from_millis(380);
/// 最多暫存幾個剛換走的成員。
const MAX_PARKED: usize = 2;
/// 暫存成員多久後釋放。
const PARK_TTL: Duration = Duration::from_secs(90);
/// 換成員後版面檔延後寫入的時間（連續捲動只寫一次）。
pub(super) const STACK_SAVE_DELAY: Duration = Duration::from_secs(3);
/// 超過這段時間沒有滾輪，累積量歸零（觸控板隔很久的兩次小量滑動不會湊成一次切換）。
const STACK_WHEEL_IDLE_RESET: Duration = Duration::from_millis(400);

/// 小工具在 Smart Stack 中的桌面互動狀態。
/// 各個布林值是互相獨立的瞬時旗標（不是狀態機），保持平鋪較清楚。
#[derive(Default)]
#[allow(clippy::struct_excessive_bools)]
pub(super) struct StackUi {
    /// 頁碼：(顯示中成員的位置, 可用成員數)；不在堆疊中為 `None`
    pub(super) indicator: Option<(usize, usize)>,
    /// 新建立或堆疊改變，頁碼尚未重算（主迴圈看到就重算）
    pub(super) stale: bool,
    /// 游標停在卡片上
    pub(super) hovered: bool,
    /// 累積中的滾輪量
    wheel_accum: i32,
    /// 上一次收到滾輪的時間
    last_wheel_at: Option<Instant>,
    /// 下一次頁碼位置直接就位（自動輪替繞回第一個時）
    snap_indicator: bool,
    /// 目前交給視窗的頁碼點擊區（卡片外側；避免每幀重設）
    dot_hit_rect: Option<(f32, f32, f32, f32)>,
    /// 拖移中對準的小工具已在堆疊中（提示改為「放開以加入堆疊」）
    drop_joins: bool,
    /// 提示畫在卡片上方（下方到工作區底不夠放）
    drop_hint_above: bool,
    /// 這個時間之前的滾輪不換成員
    cooldown_until: Option<Instant>,
    /// 等待主迴圈處理的要求
    pub(super) request: Option<StackRequest>,
    /// 換成員轉場中正在收起的上一個成員的內容
    pub(super) outgoing: Vec<FlatUiNode>,
    /// 剛換走的成員（同一個堆疊；換回來時直接沿用）
    parked: Vec<ParkedMember>,
    /// 頁碼圓點顯示到這個時間（換成員後）
    reveal_until: Option<Instant>,
    /// 下一次自動輪替的時間（堆疊開啟自動輪替時）
    next_rotate_at: Option<Instant>,
    /// 拖移中：正對準的小工具與開始對準的時間
    drop_target: Option<(String, Instant)>,
    /// 頁碼畫在卡片的哪一側（`FP-83`；繪製、點擊與點擊區共用）
    pub(super) dot_side: DotSide,
    /// 拖移放開（或右鍵「與…疊成」）前的位置與螢幕：疊放後「復原」把它放回這裡（`FP-69`）
    pub(super) origin: Option<(RectI32, String)>,
}

impl StackUi {
    /// 剛建立的小工具：頁碼待主迴圈重算。
    pub(super) fn for_new_widget() -> Self {
        Self {
            stale: true,
            ..Self::default()
        }
    }
}

/// 桌面上產生、交給主迴圈處理的 Smart Stack 要求。
pub(super) enum StackRequest {
    /// 滾輪：換到下一個（正）或上一個（負）成員；到兩端時回彈，不繞回
    Step(i32),
    /// 自動輪替：換到下一個，最後一個之後繞回第一個
    Rotate,
    /// 頁碼圓點：顯示可用成員中的第 n 個
    ShowAvailable(usize),
    /// 右鍵「顯示 ▸」：顯示指定的成員
    Show(String),
    /// 把這個小工具疊到另一個實例上（拖移放開、右鍵「與…疊成堆疊」）
    Onto(String),
}

/// 剛換走、暫存中的成員。
struct ParkedMember {
    pkg: InstalledWidgetPackage,
    instance_key: String,
    sandbox: SandboxedComponentWidget,
    config_values: BTreeMap<String, String>,
    action_gate: HostActionThrottle<HostActionRequest>,
    last_nodes: Vec<FlatUiNode>,
    card_changed_settings: BTreeSet<String>,
    parked_at: Instant,
}

/// 暫存中成員的實例鍵；第一個是剛換走的那一個。
pub(super) fn parked_keys(w: &ActiveWidget) -> impl Iterator<Item = &str> {
    w.stack.parked.iter().map(|m| m.instance_key.as_str())
}

/// 可以顯示在桌面上的實例鍵（已啟用、套件存在、沒有被安全模式暫停），不論是否在堆疊中被蓋住。
/// 不複製套件資料（每次換成員都會用到）。
pub(super) fn available_instance_keys(
    registry: &PackageRegistry,
    persisted: &PersistedLayout,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in &persisted.enabled_widgets {
        let Some(key) = deskkit_common::InstanceKey::parse(entry) else {
            continue;
        };
        let Some(pkg) = registry.get(key.package()) else {
            continue;
        };
        if pkg.source == PackageSource::UserInstalled && store_desk::loading_blocked(pkg.id()) {
            continue;
        }
        if !out.iter().any(|k| k == entry) {
            out.push(entry.clone());
        }
    }
    out
}

/// 管理中心「堆疊」群組的內容（`FP-70`）。
pub(super) fn manager_stack_views(
    registry: &PackageRegistry,
    (persisted, configs_dir): (&PersistedLayout, &Path),
    notes: &WidgetNotes,
) -> Vec<deskkit_render::ManagerStackView> {
    let available = available_instance_keys(registry, persisted);
    persisted
        .smart_stacks
        .iter()
        .map(|g| deskkit_render::ManagerStackView {
            stack_id: g.stack_id.clone(),
            members: g
                .widget_ids
                .iter()
                .map(|key| deskkit_render::ManagerStackMember {
                    key: key.clone(),
                    name: desktop_name(registry, persisted, configs_dir, key),
                    available: available.contains(key) && !failed_to_load(notes, key),
                    reason: unavailable_reason(registry, notes, key),
                })
                .collect(),
            active: g.active_index.min(g.widget_ids.len().saturating_sub(1)),
            auto_rotate: g.auto_rotate,
        })
        .collect()
}

/// 所有暫存中成員的沙盒（KV 定期寫入、結束前寫入與「有沒有未寫入資料」都要算進去，
/// 否則暫存期間的寫入只會在釋放時才落盤）。
pub(super) fn parked_sandboxes_mut(
    widgets: &mut [ActiveWidget],
) -> impl Iterator<Item = &mut SandboxedComponentWidget> {
    widgets
        .iter_mut()
        .flat_map(|w| w.stack.parked.iter_mut().map(|p| &mut p.sandbox))
}

/// 重新推送設定並喚醒一個暫存中的成員（鬧鐘的結果要讓它排下一次）；沒有暫存時回傳 `false`。
pub(super) fn wake_parked(widgets: &mut [ActiveWidget], instance_key: &str, now_ms: u64) -> bool {
    let member = widgets
        .iter_mut()
        .flat_map(|w| w.stack.parked.iter_mut())
        .find(|p| p.instance_key == instance_key);
    member.is_some_and(|p| {
        let kv = crate::serialize_config_kv(&p.config_values);
        let _ = p.sandbox.on_config_changed(&kv);
        let _ = p.sandbox.on_wakeup(now_ms);
        true
    })
}

/// 時區或系統時間變動：重新推送設定並喚醒暫存中、會預約通知的成員，讓它們調整自己的預約。
pub(super) fn sync_parked_clock(widget: &mut ActiveWidget, now_ms: u64) {
    for p in &mut widget.stack.parked {
        let manifest = &p.pkg.manifest;
        if manifest.refresh.local_time && manifest.permissions.notifications {
            let kv = crate::serialize_config_kv(&p.config_values);
            let _ = p.sandbox.on_config_changed(&kv);
            let _ = p.sandbox.on_wakeup(now_ms);
        }
    }
}

/// 暫存中成員的（套件 ID, 設定與宿主回寫的資料）；唯讀，供小工具庫的預覽取用已有的資料。
pub(super) fn parked_configs(
    widget: &ActiveWidget,
) -> impl Iterator<Item = (&str, &BTreeMap<String, String>)> {
    widget
        .stack
        .parked
        .iter()
        .map(|p| (p.pkg.id(), &p.config_values))
}

/// 暫存成員是否還該留著：仍可用、仍與顯示它的卡片在**同一個**堆疊中，而且沒有被另一張卡片顯示
/// （同一個實例鍵同時只能有一個活的沙盒，否則兩邊各自寫 KV 會互相覆蓋）。
fn keep_parked(
    stacks: &[deskkit_desktop::SmartStackGroup],
    parked_key: &str,
    host_key: &str,
    available: &impl Fn(&str) -> bool,
    mounted: &impl Fn(&str) -> bool,
) -> bool {
    let stack = smart_stack::stack_index_of(stacks, parked_key);
    available(parked_key)
        && stack.is_some()
        && stack == smart_stack::stack_index_of(stacks, host_key)
        && !mounted(parked_key)
}

/// 釋放已不該留著的暫存成員（見 [`keep_parked`]）；`drop_all` 時全部釋放（套件重新探索後，
/// 暫存成員可能在跑舊版程式碼）。釋放時先寫入 KV。
fn release_parked_where(
    persisted: &PersistedLayout,
    widgets: &mut [ActiveWidget],
    is_available: &impl Fn(&str) -> bool,
    drop_all: bool,
) {
    if widgets.iter().all(|w| w.stack.parked.is_empty()) {
        return;
    }
    let mounted: Vec<String> = widgets.iter().map(|w| w.id().to_string()).collect();
    let is_mounted = |k: &str| mounted.iter().any(|m| m == k);
    for w in widgets.iter_mut() {
        let host = w.instance_key.clone();
        w.stack.parked.retain_mut(|p| {
            let keep = !drop_all
                && keep_parked(
                    &persisted.smart_stacks,
                    &p.instance_key,
                    &host,
                    is_available,
                    &is_mounted,
                );
            if !keep {
                p.sandbox.flush_storage();
            }
            keep
        });
    }
}

/// 管理中心套用、安裝或移除套件後、**重建小工具之前**同步呼叫：重建可能為同一個實例建立新沙盒
/// 或清除它的資料，舊的暫存沙盒必須先釋放，同一個實例鍵同時只有一個活沙盒。
pub(super) fn release_orphan_parked(
    registry: &PackageRegistry,
    persisted: &PersistedLayout,
    widgets: &mut [ActiveWidget],
    drop_all: bool,
) {
    let available = available_instance_keys(registry, persisted);
    release_parked_where(
        persisted,
        widgets,
        &|k: &str| available.iter().any(|a| a == k),
        drop_all,
    );
}

/// 卡片又被抓起來拖移：之前「滑到對方位置後疊放」的要求作廢。
pub(super) fn cancel_pending_stack_drop(w: &mut ActiveWidget) {
    if matches!(w.stack.request, Some(StackRequest::Onto(_))) {
        w.stack.request = None;
        // 拖移前的位置只對這一次疊放有意義
        w.stack.origin = None;
    }
}

/// 重新計算頁碼、自動輪替時間，並釋放已不可用（停用、解除安裝）的暫存成員。
pub(super) fn refresh_stack_indicators(
    registry: &PackageRegistry,
    persisted: &PersistedLayout,
    widgets: &mut [ActiveWidget],
    notes: &WidgetNotes,
) {
    let available = if persisted.smart_stacks.is_empty() {
        Vec::new()
    } else {
        available_instance_keys(registry, persisted)
    };
    let is_available = |k: &str| available.iter().any(|a| a == k);
    release_parked_where(persisted, widgets, &is_available, false);
    // 頁碼不畫這次工作階段已載入失敗的成員（點了也換不過去）
    let is_available = |k: &str| is_available(k) && !failed_to_load(notes, k);
    let now = Instant::now();
    for w in widgets.iter_mut() {
        w.stack.indicator =
            smart_stack::indicator_for(&persisted.smart_stacks, w.id(), &is_available);
        let rotating = smart_stack::stack_index_of(&persisted.smart_stacks, w.id())
            .filter(|&i| persisted.smart_stacks[i].auto_rotate && w.stack.indicator.is_some());
        w.stack.next_rotate_at = match (rotating, w.stack.next_rotate_at) {
            (None, _) => None,
            (Some(_), Some(at)) => Some(at),
            (Some(i), None) => Some(now + STACK_AUTO_ROTATE_INTERVAL + stagger(i)),
        };
        w.stack.stale = false;
    }
}

/// 依目前位置決定每個堆疊的頁碼畫在哪一側（`FP-83`）：卡片在最右欄、或右側緊貼另一個堆疊時
/// 改畫在左側。只看已確定的落點（`home`），拖移與滑移中不改，不會一路閃來閃去；不呼叫系統 API。
pub(super) fn update_dot_sides(
    widgets: &mut [ActiveWidget],
    stacks: &[deskkit_desktop::SmartStackGroup],
    monitors: &[MonitorDescriptor],
) {
    for i in 0..widgets.len() {
        if widgets[i].stack.indicator.is_none()
            || widgets[i].glide.is_some()
            || widgets[i].window.is_dragging()
        {
            continue;
        }
        let me = widgets[i].home;
        let Some(mon) = monitors
            .iter()
            .find(|m| m.device_name == widgets[i].monitor_device)
            .or_else(|| find_monitor_for_rect(monitors, me))
        else {
            continue;
        };
        let neighbours: Vec<RectI32> = widgets
            .iter()
            .enumerate()
            .filter(|(j, o)| *j != i && smart_stack::stack_index_of(stacks, o.id()).is_some())
            .map(|(_, o)| o.home)
            .collect();
        let side = dot_side_for(me, mon.work_area, mon.dpi_scale, &neighbours);
        if side != widgets[i].stack.dot_side {
            widgets[i].stack.dot_side = side;
            // 頁碼顯示中時改到另一側要重畫（點擊區由 `update_stack_visual` 下一幀跟著換）
            widgets[i].dirty = true;
        }
    }
}

/// 一個堆疊的頁碼畫在哪一側：`me` 為卡片、`stacked` 為其他堆疊的卡片（螢幕實體像素）。
fn dot_side_for(me: RectI32, work_area: RectI32, scale: f32, stacked: &[RectI32]) -> DotSide {
    let column_dip = deskkit_common::GRID_CELL_DIP + deskkit_common::GRID_GAP_DIP;
    let scale = scale.max(0.5);
    #[allow(clippy::cast_precision_loss)]
    let to_dip = |px: i32| px as f32 / scale;
    let room_right = to_dip(work_area.x + work_area.width - (me.x + me.width));
    let mut right: Option<f32> = None;
    let mut left: Option<f32> = None;
    for o in stacked {
        let overlaps = o.y < me.y + me.height && me.y < o.y + o.height;
        if !overlaps {
            continue;
        }
        if o.x >= me.x + me.width {
            let d = to_dip(o.x - (me.x + me.width));
            right = Some(right.map_or(d, |r: f32| r.min(d)));
        } else if o.x + o.width <= me.x {
            let d = to_dip(me.x - (o.x + o.width));
            left = Some(left.map_or(d, |l: f32| l.min(d)));
        }
    }
    deskkit_render::stack_dots::choose_side(room_right, column_dip, right, left)
}

/// 第 `i` 個堆疊的自動輪替錯開時間。
fn stagger(i: usize) -> Duration {
    STACK_ROTATE_STAGGER * u32::try_from(i % 16).unwrap_or(0)
}

/// 在堆疊中、目前沒有顯示在桌面上的已啟用實例與它在堆疊中的位置 (第幾個, 共幾個)。
pub(super) fn stacked_out_of_view<'a>(
    persisted: &'a PersistedLayout,
    widgets: &'a [ActiveWidget],
) -> impl Iterator<Item = (&'a String, usize, usize)> {
    persisted.smart_stacks.iter().flat_map(move |s| {
        let n = s.widget_ids.len();
        s.widget_ids.iter().enumerate().filter_map(move |(i, k)| {
            (persisted.enabled_widgets.contains(k) && !widgets.iter().any(|w| w.id() == *k))
                .then_some((k, i + 1, n))
        })
    })
}

/// 管理中心對堆疊中沒有顯示在最上面的實例的說明。
pub(super) fn in_stack_note(position: usize, total: usize) -> String {
    format!("堆疊中第 {position} 個（共 {total} 個）· 在桌面上捲動或點圓點即可切換")
}

/// 堆疊相關、主迴圈要準時醒來處理的最近時間（自動輪替、頁碼圓點收起、延後的版面寫入）。
/// 暫停中（隱藏、鎖定、睡眠、全螢幕）不列入：那時不會處理，列入只會讓主迴圈空轉。
pub(super) fn stack_wait_ms(
    paused: bool,
    widgets: &[ActiveWidget],
    save_due: Option<Instant>,
    now: Instant,
) -> Option<u32> {
    earliest_wait_ms(
        paused,
        widgets
            .iter()
            .flat_map(|w| [w.stack.next_rotate_at, w.stack.reveal_until])
            .chain([save_due])
            .flatten(),
        now,
    )
}

/// 最近的到期時間距現在幾毫秒（至少 1）；暫停中或沒有到期時間時 `None`。
fn earliest_wait_ms(
    paused: bool,
    deadlines: impl Iterator<Item = Instant>,
    now: Instant,
) -> Option<u32> {
    if paused {
        return None;
    }
    deadlines.min().map(|due| {
        u32::try_from(due.saturating_duration_since(now).as_millis())
            .unwrap_or(u32::MAX)
            .max(1)
    })
}

/// 到期的自動輪替排入「換下一個」。暫停中（隱藏、鎖定、睡眠）、游標停在上面、正在拖移或被
/// 全螢幕蓋住時延後（暫停中不呼叫小工具）；無論換不換，下一次的時間都往後推，因此不會反覆到期
/// 而讓主迴圈空轉。
pub(super) fn queue_auto_rotation(widgets: &mut [ActiveWidget], now: Instant, paused: bool) {
    for w in widgets.iter_mut() {
        let Some(due) = w.stack.next_rotate_at else {
            continue;
        };
        if now < due {
            continue;
        }
        if paused
            || w.stack.hovered
            || w.covered
            || w.behind.by_windows()
            || w.window.is_dragging()
            || w.glide.is_some()
        {
            w.stack.next_rotate_at = Some(now + STACK_ROTATE_HOVER_DELAY);
        } else {
            w.stack.request = Some(StackRequest::Rotate);
            w.stack.next_rotate_at = Some(now + STACK_AUTO_ROTATE_INTERVAL);
        }
    }
}

/// 把滾輪量累積到堆疊上：滿一格就要求換成員（往下捲換下一個，與 macOS 堆疊相同）。
/// 冷卻期間持續捲動（觸控板慣性）只延長冷卻，滾輪停下來後下一次捲動才再換。
pub(super) fn accumulate_stack_wheel(w: &mut ActiveWidget, delta: i16) {
    if delta == 0 || w.stack.indicator.is_none() {
        return;
    }
    let now = Instant::now();
    if w.stack
        .last_wheel_at
        .is_some_and(|at| now.duration_since(at) > STACK_WHEEL_IDLE_RESET)
    {
        w.stack.wheel_accum = 0;
    }
    w.stack.last_wheel_at = Some(now);
    if let Some(until) = w.stack.cooldown_until {
        if now < until {
            w.stack.wheel_accum = 0;
            w.stack.cooldown_until = Some(until.max(now + STACK_INERTIA_EXTEND));
            return;
        }
    }
    w.stack.wheel_accum += i32::from(delta);
    if w.stack.wheel_accum.abs() >= STACK_WHEEL_STEP {
        w.stack.request = Some(StackRequest::Step(-w.stack.wheel_accum.signum()));
        w.stack.wheel_accum = 0;
        w.stack.cooldown_until = Some(now + STACK_SWITCH_COOLDOWN);
    }
}

/// 點在頁碼圓點上（卡片外側、圓點顯示中）時回傳要顯示的是第幾個可用成員；點在目前這一個上為 `None`。
/// 圓點在卡片外側，因此不會搶走小工具自己的按鈕。
pub(super) fn stack_dot_click(w: &ActiveWidget, x: f32, y: f32) -> Option<usize> {
    let (current, total) = w.stack.indicator?;
    let (position, alpha) = w.animator.stack_indicator();
    if alpha < 0.5 {
        return None;
    }
    let (w_dip, h_dip) = w.size.dip_dimensions();
    deskkit_render::stack_dots::member_at_on(w_dip, h_dip, total, position, w.stack.dot_side, x, y)
        .filter(|&m| m != current)
}

/// 頁碼顯示中時，卡片外側要接收滑鼠的範圍（襯底左右各多 3 DIP）。
#[allow(clippy::many_single_char_names)]
fn dot_hit_rect(w: &ActiveWidget, shown: bool) -> Option<(f32, f32, f32, f32)> {
    let (current, total) = w.stack.indicator?;
    if !shown {
        return None;
    }
    let (w_dip, h_dip) = w.size.dip_dimensions();
    #[allow(clippy::cast_precision_loss)]
    let (l, t, r, b) = deskkit_render::stack_dots::platter_on(
        w_dip,
        h_dip,
        total,
        current as f32,
        w.stack.dot_side,
    );
    Some((l - 3.0, t, r + 3.0, b))
}

/// 每幀更新卡片的堆疊視覺：頁碼圓點顯示與位置、換成員後的停留、轉場結束後釋放舊內容、
/// 釋放逾時的暫存成員。
pub(super) fn update_stack_visual(w: &mut ActiveWidget, now: Instant) {
    if w.stack.reveal_until.is_some_and(|until| now >= until) {
        w.stack.reveal_until = None;
    }
    let showing = w.stack.hovered || w.stack.reveal_until.is_some();
    let index = w.stack.indicator.map_or(0, |(i, _)| i);
    let snap = std::mem::take(&mut w.stack.snap_indicator);
    let _ = w
        .animator
        .set_stack_indicator(showing && w.stack.indicator.is_some(), index, snap);
    // 圓點在卡片外側：只在顯示時讓那一小塊接收滑鼠，其餘時間外擴邊照常透傳給桌面
    // 自動輪替後的短暫顯示（游標不在）不開點擊區：不會吞掉桌面上的點擊
    // 與點擊判定同一個門檻（不透明度 ≥ 0.5）：淡入初期的點擊照常透傳給桌面
    let mut open = w.stack.hovered && w.animator.stack_indicator().1 >= 0.5;
    // 失效保護（「不影響桌面圖示」底線）：要開放卡片外的點擊區前，以游標實際位置複核懸停；
    // 懸停狀態卡住（例如拖移後沒有收到 `WM_MOUSELEAVE`）時清掉，點擊區照常關閉
    if open && w.stack.dot_hit_rect.is_none() && !w.window.cursor_over_window() {
        w.stack.hovered = false;
        open = false;
    }
    let hit = dot_hit_rect(w, open);
    if hit != w.stack.dot_hit_rect {
        w.stack.dot_hit_rect = hit;
        w.window.set_extra_hit_rect_dip(hit);
    }
    if !w.stack.outgoing.is_empty() && !w.animator.content_transition().2 {
        w.stack.outgoing = Vec::new();
    }
    if w.stack
        .parked
        .iter()
        .any(|p| now.duration_since(p.parked_at) >= PARK_TTL)
    {
        w.stack
            .parked
            .retain(|p| now.duration_since(p.parked_at) < PARK_TTL);
    }
}

/// 游標離開堆疊：延後自動輪替（剛看過的不會馬上被換走）。
pub(super) fn on_stack_hover_end(w: &mut ActiveWidget) {
    if w.stack.next_rotate_at.is_some() {
        w.stack.next_rotate_at = Some(Instant::now() + STACK_ROTATE_HOVER_DELAY);
    }
}

/// 這一幀要繪製的堆疊視覺，以及換成員轉場中要畫的節點（`None` = 照常畫最新的節點）。
pub(super) fn stack_visual(w: &ActiveWidget) -> (StackVisual, bool) {
    let (offset, alpha, outgoing) = w.animator.content_transition();
    let indicator = w.stack.indicator.and_then(|(_, total)| {
        let (position, a) = w.animator.stack_indicator();
        (a > 0.004).then_some(StackIndicator {
            position,
            total,
            alpha: a,
            side: w.stack.dot_side,
        })
    });
    (
        StackVisual {
            indicator,
            content_offset_dip: offset,
            content_alpha: alpha,
            drop_hint_alpha: w.animator.drop_hint_alpha(),
            drop_hint_joins: w.stack.drop_joins,
            drop_hint_above: w.stack.drop_hint_above,
        },
        outgoing && !w.stack.outgoing.is_empty(),
    )
}

/// 天氣等背景結果送到暫存中的成員（換回來時直接是最新資料）。回傳是否有送達。
pub(super) fn deliver_to_parked(widgets: &mut [ActiveWidget], update: &LiveUpdate) -> bool {
    let mut delivered = false;
    for p in widgets
        .iter_mut()
        .flat_map(|w| w.stack.parked.iter_mut())
        .filter(|p| update.reaches(p.pkg.id(), &p.instance_key))
    {
        p.config_values
            .insert(update.key.clone(), update.value.clone());
        let kv = serialize_config_kv(&p.config_values);
        let _ = p.sandbox.on_config_changed(&kv);
        delivered = true;
    }
    delivered
}

/// 輸出裝置改變時，一併更新堆疊中暫存的成員（換回來時直接是目前的裝置）。
pub(super) fn push_audio_to_parked(
    w: &mut ActiveWidget,
    devices: &[deskkit_telemetry::AudioOutputDevice],
) {
    for p in &mut w.stack.parked {
        if p.pkg.manifest.has_telemetry_permission("audio.volume") {
            let kv = super::audio_devices_push(&mut p.config_values, Some(devices), false);
            let _ = p.sandbox.on_config_changed(&kv);
        }
    }
}

/// 拖移中的小工具正對準另一個同尺寸的小工具（中心落在對方中央一半的範圍內）時回傳對方的索引。
/// 拖移的小工具本身已在堆疊中（整組一起搬）、對方正在滑移或對方的堆疊已滿時不疊。
fn stack_drop_target(
    widgets: &[ActiveWidget],
    stacks: &[deskkit_desktop::SmartStackGroup],
    dragged: usize,
) -> Option<usize> {
    let d = widgets.get(dragged)?;
    if smart_stack::stack_index_of(stacks, d.id()).is_some() {
        return None;
    }
    let r = d.window.screen_rect();
    let (cx, cy) = (r.x + r.width / 2, r.y + r.height / 2);
    widgets.iter().enumerate().position(|(i, w)| {
        if i == dragged || w.size != d.size || w.glide.is_some() {
            return false;
        }
        let t = w.window.screen_rect();
        let centered = cx >= t.x + t.width / 4
            && cx <= t.x + t.width * 3 / 4
            && cy >= t.y + t.height / 4
            && cy <= t.y + t.height * 3 / 4;
        centered
            && smart_stack::stack_index_of(stacks, w.id())
                .is_none_or(|s| stacks[s].widget_ids.len() < smart_stack::MAX_STACK_MEMBERS)
    })
}

/// 拖移中每幀：對準同一個小工具超過 [`STACK_DROP_DWELL`] 才進入「疊放」，並讓對方下沉變淡、
/// 拖移的卡片出現「放開以疊成堆疊」提示。回傳進入疊放的對象索引。
pub(super) fn update_stack_drop_dwell(
    widgets: &mut [ActiveWidget],
    stacks: &[deskkit_desktop::SmartStackGroup],
    dragged: usize,
    monitors: &[MonitorDescriptor],
) -> Option<usize> {
    let candidate = stack_drop_target(widgets, stacks, dragged);
    // 卡片下方到工作區底不足 40 DIP（提示 8＋26 再留一點）時，提示改畫在卡片上方
    let r = widgets[dragged].window.screen_rect();
    let scale = widgets[dragged].window.dpi_scale();
    widgets[dragged].stack.drop_hint_above = find_monitor_for_rect(monitors, r).is_some_and(|m| {
        let room = m.work_area.y + m.work_area.height - (r.y + r.height);
        #[allow(clippy::cast_precision_loss)]
        let room_dip = room as f32 / scale.max(0.5);
        room_dip < 40.0
    });
    let now = Instant::now();
    // 對準同一個時不重新配置字串（拖移中每幀呼叫）
    let same = match (&widgets[dragged].stack.drop_target, candidate) {
        (Some((current, _)), Some(t)) => current == widgets[t].id(),
        _ => false,
    };
    if !same {
        widgets[dragged].stack.drop_target = candidate.map(|t| (widgets[t].id().to_string(), now));
    }
    let since = widgets[dragged]
        .stack
        .drop_target
        .as_ref()
        .map_or(now, |(_, since)| *since);
    widgets[dragged].stack.drop_joins =
        candidate.is_some_and(|t| smart_stack::stack_index_of(stacks, widgets[t].id()).is_some());
    let armed = candidate.filter(|_| now.duration_since(since) >= STACK_DROP_DWELL);
    for (i, w) in widgets.iter_mut().enumerate() {
        if i != dragged {
            let _ = w.animator.set_stack_target(Some(i) == armed);
        }
    }
    let _ = widgets[dragged].animator.set_drop_hint(armed.is_some());
    armed
}

/// 拖移放開：回傳已進入疊放的對象索引（並清掉提示）；沒有時讓所有卡片恢復原狀。
pub(super) fn take_armed_drop_target(
    widgets: &mut [ActiveWidget],
    dragged: usize,
) -> Option<usize> {
    let armed = widgets[dragged]
        .stack
        .drop_target
        .take()
        .filter(|(_, since)| since.elapsed() >= STACK_DROP_DWELL)
        .and_then(|(key, _)| widgets.iter().position(|w| w.id() == key))
        .filter(|&t| t != dragged);
    let _ = widgets[dragged].animator.set_drop_hint(false);
    for (i, w) in widgets.iter_mut().enumerate() {
        if i != dragged {
            let _ = w.animator.set_stack_target(Some(i) == armed);
        }
    }
    armed
}

/// 右鍵「與…疊成堆疊」的候選：桌面上同尺寸、離這一個最近的三個（這一個已在堆疊中時沒有）。
pub(super) fn stack_menu_candidates(
    widgets: &[ActiveWidget],
    stacks: &[deskkit_desktop::SmartStackGroup],
    idx: usize,
    name_of: &dyn Fn(&str) -> String,
) -> Vec<(String, String, bool)> {
    let Some(me) = widgets.get(idx) else {
        return Vec::new();
    };
    if smart_stack::stack_index_of(stacks, me.id()).is_some() {
        return Vec::new();
    }
    let r = me.window.screen_rect();
    let mut found: Vec<(i64, String, bool)> = widgets
        .iter()
        .enumerate()
        .filter(|(i, w)| *i != idx && w.size == me.size && w.monitor_device == me.monitor_device)
        .filter_map(|(_, w)| {
            let stacked = smart_stack::stack_index_of(stacks, w.id());
            if stacked.is_some_and(|s| stacks[s].widget_ids.len() >= smart_stack::MAX_STACK_MEMBERS)
            {
                return None;
            }
            let t = w.window.screen_rect();
            let dx = i64::from(t.x - r.x);
            let dy = i64::from(t.y - r.y);
            // 只列附近的（兩張卡片寬以內）：不會選到螢幕另一頭的卡片然後整張滑過去
            let reach = i64::from(r.width.max(r.height)) * 2;
            if dx * dx + dy * dy > reach * reach {
                return None;
            }
            Some((dx * dx + dy * dy, w.id().to_string(), stacked.is_some()))
        })
        .collect();
    found.sort_by_key(|(d, ..)| *d);
    found
        .into_iter()
        .take(3)
        .map(|(_, key, stacked)| {
            let name = name_of(&key);
            (key, name, stacked)
        })
        .collect()
}

/// 右鍵「與…疊成堆疊」：這一個滑到對方的位置，滑到之後主迴圈疊成一組。
pub(super) fn stack_with(
    gpu: &SharedGpuDevice,
    widgets: &mut [ActiveWidget],
    monitors: &[MonitorDescriptor],
    key: &str,
    target: &str,
) {
    let (Some(idx), Some(t)) = (
        widgets.iter().position(|w| w.id() == key),
        widgets.iter().position(|w| w.id() == target),
    ) else {
        return;
    };
    let rect = widgets[t].window.screen_rect();
    let Some(mon) = monitors
        .iter()
        .find(|m| m.device_name == widgets[t].monitor_device)
        .or_else(|| find_monitor_for_rect(monitors, rect))
    else {
        return;
    };
    let _ = widgets[t].animator.set_stack_target(true);
    widgets[idx].stack.origin = Some((widgets[idx].home, widgets[idx].monitor_device.clone()));
    move_widget_to(gpu, &mut widgets[idx], mon, rect, (0.0, 0.0));
    widgets[idx].stack.request = Some(StackRequest::Onto(target.to_string()));
}

/// 換成員的結果。
enum SwitchOutcome {
    /// 已換成
    Switched,
    /// 暫時不能換（已顯示在別處、尺寸不符、套件暫時找不到）：不算載入失敗
    Skipped,
    /// 沙盒載入失敗：記住，這次工作階段不再嘗試
    LoadFailed,
}

/// 為一個成員建立新的沙盒與設定（未暫存時）。
fn load_member(
    ctx: SpawnContext<'_>,
    registry: &PackageRegistry,
    persisted: &PersistedLayout,
    key: &str,
    size: WidgetSize,
) -> Result<ParkedMember, SwitchOutcome> {
    let Some((pkg, member_size, _)) = resolve_enabled_instances(registry, persisted, true)
        .into_iter()
        .find(|(_, _, k)| k == key)
    else {
        return Err(SwitchOutcome::Skipped);
    };
    if member_size != size {
        return Err(SwitchOutcome::Skipped);
    }
    let (mut sandbox, mut config_values) =
        match load_package_sandbox(ctx.wasm_host, &pkg, key, ctx.configs_dir) {
            Ok(loaded) => loaded,
            Err(err) => {
                tracing::warn!(id = key, error = %format!("{err:#}"), "堆疊成員載入失敗");
                return Err(SwitchOutcome::LoadFailed);
            }
        };
    inject_audio_devices(&pkg, &mut sandbox, &mut config_values);
    Ok(ParkedMember {
        pkg,
        instance_key: key.to_string(),
        sandbox,
        config_values,
        action_gate: HostActionThrottle::new(),
        last_nodes: Vec::new(),
        card_changed_settings: BTreeSet::new(),
        parked_at: Instant::now(),
    })
}

/// 把 `widgets[idx]` 就地換成堆疊中的 `next`：同一個視窗與表面，只換沙盒與設定；
/// 舊成員暫存起來，內容沿方向滑出、新內容滑入。
fn switch_stack_member(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    idx: usize,
    next: &str,
    direction: i32,
) -> SwitchOutcome {
    let Some(w) = state.widgets.get(idx) else {
        return SwitchOutcome::Skipped;
    };
    // 同一個實例鍵只能有一個活的沙盒：已顯示在另一張卡片上時不換
    if state.widgets.iter().any(|x| x.id() == next) {
        return SwitchOutcome::Skipped;
    }
    let size = w.size;
    let parked_pos = w.stack.parked.iter().position(|p| p.instance_key == next);
    let incoming = match parked_pos {
        Some(pos) => {
            let mut member = state.widgets[idx].stack.parked.remove(pos);
            // 暫存期間在管理中心改過的設定：換回來時套用（保留執行期注入的即時資料）
            let fresh = merge_runtime_config(
                load_widget_config_dpapi(ctx.configs_dir, &member.pkg.manifest, next),
                &member.config_values,
            );
            if fresh != member.config_values {
                let _ = member
                    .sandbox
                    .on_config_changed(&serialize_config_kv(&fresh));
                member.config_values = fresh;
            }
            member
        }
        None => match load_member(ctx, state.registry, state.persisted, next, size) {
            Ok(member) => member,
            Err(outcome) => return outcome,
        },
    };
    let w = &mut state.widgets[idx];
    let old_key = std::mem::replace(&mut w.instance_key, incoming.instance_key);
    w.stack.outgoing.clone_from(&w.last_nodes);
    let outgoing = ParkedMember {
        pkg: std::mem::replace(&mut w.pkg, incoming.pkg),
        instance_key: old_key.clone(),
        sandbox: std::mem::replace(&mut w.sandbox, incoming.sandbox),
        config_values: std::mem::replace(&mut w.config_values, incoming.config_values),
        action_gate: std::mem::replace(&mut w.action_gate, incoming.action_gate),
        last_nodes: std::mem::replace(&mut w.last_nodes, incoming.last_nodes),
        card_changed_settings: std::mem::replace(
            &mut w.card_changed_settings,
            incoming.card_changed_settings,
        ),
        parked_at: Instant::now(),
    };
    // 暫存前先把 KV 寫入：暫存期間沒有人會因為「最小寫入間隔到期」而替它寫
    let mut outgoing = outgoing;
    outgoing.sandbox.flush_storage();
    w.stack.parked.insert(0, outgoing);
    w.stack.parked.truncate(MAX_PARKED);
    // 上一個成員的儀表彈簧與按鈕狀態不帶到新成員
    w.animator.reset_content_state();
    w.diff_cache = FrameDiffCache::default();
    w.last_primitives.clear();
    w.isolated_shown = false;
    w.next_wakeup_due_ms = 0;
    w.tone = state.persisted.effective_tone_for(next);
    w.font_family = state.persisted.effective_font_for(next).map(str::to_string);
    let now = Instant::now();
    w.stack.cooldown_until = Some(
        w.stack
            .cooldown_until
            .map_or(now + STACK_SWITCH_COOLDOWN, |c| {
                c.max(now + STACK_SWITCH_COOLDOWN)
            }),
    );
    w.stack.reveal_until = Some(now + STACK_REVEAL);
    if w.stack.next_rotate_at.is_some() {
        w.stack.next_rotate_at = Some(now + STACK_AUTO_ROTATE_INTERVAL);
    }
    w.animator.start_content_transition(direction);
    activate_widget(
        w,
        env_.showing(),
        &state.worker.latest_readings(),
        ctx.configs_dir,
        env_.weather_tx,
    );
    let new_spec = (w.pkg.clone(), size, next.to_string());
    // 原地替換：`active_specs` 的順序不變，管理中心下次存檔不會誤判為「清單改變」而整批重建
    if let Some(spec) = state.active_specs.iter_mut().find(|s| s.2 == old_key) {
        *spec = new_spec;
    } else {
        state.active_specs.push(new_spec);
    }
    SwitchOutcome::Switched
}

/// 這一個工作階段中載入失敗、暫時不再嘗試的成員（管理中心的說明已寫上「無法載入」）。
fn failed_to_load(notes: &WidgetNotes, key: &str) -> bool {
    notes.get(key).is_some_and(|n| n == NOTE_LOAD_FAILED)
}

/// 依序嘗試換成 `candidates` 中的成員，第一個載入成功的就是新的最上面一個。
/// 載入失敗的寫上說明並跳過（之後不再嘗試），不會卡在壞掉的成員上。回傳換到的成員。
fn switch_to_first_loadable(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    idx: usize,
    from: &str,
    candidates: &[String],
) -> Option<String> {
    for next in candidates {
        if failed_to_load(state.widget_notes, next) {
            continue;
        }
        let direction = smart_stack::direction_between(&state.persisted.smart_stacks, from, next);
        match switch_stack_member(ctx, state, env_, idx, next, direction) {
            SwitchOutcome::Switched => {
                smart_stack::set_active(&mut state.persisted.smart_stacks, next);
                return Some(next.clone());
            }
            SwitchOutcome::Skipped => {}
            SwitchOutcome::LoadFailed => {
                state
                    .widget_notes
                    .insert(next.clone(), NOTE_LOAD_FAILED.to_string());
            }
        }
    }
    None
}

/// 換成員的要求轉成依序嘗試的候選。回傳 (候選, 是否為「到底回彈」的方向)。
fn switch_candidates(
    request: &StackRequest,
    stacks: &[deskkit_desktop::SmartStackGroup],
    key: &str,
    available: &impl Fn(&str) -> bool,
) -> (Vec<String>, Option<i32>) {
    match request {
        StackRequest::Step(delta) => {
            let c = smart_stack::next_members(stacks, key, *delta, available, false);
            let bounce = c.is_empty().then_some(*delta);
            (c, bounce)
        }
        StackRequest::Rotate => (
            smart_stack::next_members(stacks, key, 1, available, true),
            None,
        ),
        StackRequest::ShowAvailable(i) => (
            smart_stack::available_member_at(stacks, key, *i, available)
                .filter(|k| k != key)
                .into_iter()
                .collect(),
            None,
        ),
        StackRequest::Show(target) => (
            (target != key && available(target))
                .then(|| target.clone())
                .into_iter()
                .collect(),
            None,
        ),
        StackRequest::Onto(_) => (Vec::new(), None),
    }
}

/// 處理桌面上的 Smart Stack 要求。回傳 (堆疊或桌面是否改變, 是否只需延後寫入版面檔)。
/// 疊成的堆疊以 [`StackNotice::Done`] 回報（宿主顯示「已疊成堆疊 · 復原」）。
fn process_stack_requests(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    ops: &mut StackOps,
) -> (bool, bool) {
    let mut changed = false;
    let mut save_now = false;
    let mut save_later = false;
    // 疊放等滑移到位、而且沒有又被抓起來拖移時才處理；換成員優先於疊放
    let ready = |w: &ActiveWidget| match &w.stack.request {
        Some(StackRequest::Onto(_)) => w.glide.is_none() && !w.window.is_dragging(),
        Some(_) => true,
        None => false,
    };
    let is_switch = |w: &ActiveWidget| {
        w.stack.request.is_some() && !matches!(w.stack.request, Some(StackRequest::Onto(_)))
    };
    while let Some(idx) = state
        .widgets
        .iter()
        .position(is_switch)
        .or_else(|| state.widgets.iter().position(ready))
    {
        let Some(request) = state.widgets[idx].stack.request.take() else {
            continue;
        };
        let key = state.widgets[idx].id().to_string();
        if let StackRequest::Onto(target) = request {
            if let Some(snapshot) = stack_dropped_widget(ctx, state, env_, idx, &key, &target) {
                if let Some(w) = state.widgets.iter().find(|w| w.id() == key) {
                    ops.notify(StackNotice::Done {
                        snapshot,
                        anchor: anchor_of(w),
                        name: None,
                        manager_position: None,
                        takeover_failed: false,
                    });
                }
            }
            changed = true;
            save_now = true;
            continue;
        }
        let available = available_instance_keys(state.registry, state.persisted);
        let notes = &*state.widget_notes;
        // 這次工作階段已載入失敗的成員不算可用（點了也換不過去）
        let is_available = |k: &str| available.iter().any(|a| a == k) && !failed_to_load(notes, k);
        let (candidates, bounce) =
            switch_candidates(&request, &state.persisted.smart_stacks, &key, &is_available);
        if let Some(direction) = bounce {
            // 到底了：內容輕推回彈、圓點亮一下，告訴使用者沒有下一個
            let w = &mut state.widgets[idx];
            w.animator.start_content_bounce(direction);
            w.stack.reveal_until = Some(Instant::now() + STACK_REVEAL);
            continue;
        }
        let rotating = matches!(request, StackRequest::Rotate);
        if let Some(next) = switch_to_first_loadable(ctx, state, env_, idx, &key, &candidates) {
            // 自動輪替從最後一個繞回第一個：頁碼直接就位，不讓膠囊反向掃過整排
            if rotating
                && smart_stack::direction_between(&state.persisted.smart_stacks, &key, &next) < 0
            {
                state.widgets[idx].stack.snap_indicator = true;
            }
            changed = true;
            save_later = true;
        }
    }
    if changed {
        sync_telemetry_worker(state.worker, state.widgets);
        *state.last_telemetry_ts = 0;
        sync_all_widget_exclusions(state.widgets, env_.desktop_icons);
    }
    if save_now {
        persist_widget_positions(
            env_.layout_path,
            state.persisted,
            env_.monitor_fp,
            state.widgets,
            env_.monitors,
        );
    }
    (changed, save_later && !save_now)
}

/// 拖移（或右鍵「與…疊成堆疊」）的卡片已滑到對方的位置：疊成一組。被蓋住的對方不卸載，
/// 而是暫存在新的最上面一個裡（它是最可能被換回來的，換回來不必重新載入）。
/// 對方已不在桌面上（例如剛被換走）時滑到旁邊的空位，不疊在別人上面。
/// 疊成時回傳操作前的快照（`FP-69` 一步復原；被拖過去的那一個記拖移前的位置）。
fn stack_dropped_widget(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    idx: usize,
    key: &str,
    target: &str,
) -> Option<StackSnapshot> {
    // 對方仍在原地（沒有被拖走或正在滑移），而且這一張確實落在對方上面，才疊放
    let target_idx = state
        .widgets
        .iter()
        .position(|w| w.id() == target)
        .filter(|&t| {
            let tw = &state.widgets[t];
            let r = state.widgets[idx].window.screen_rect();
            let tr = tw.window.screen_rect();
            let (cx, cy) = (r.x + r.width / 2, r.y + r.height / 2);
            !tw.window.is_dragging()
                && tw.glide.is_none()
                && cx >= tr.x + tr.width / 4
                && cx <= tr.x + tr.width * 3 / 4
                && cy >= tr.y + tr.height / 4
                && cy <= tr.y + tr.height * 3 / 4
        });
    let origin = state.widgets[idx].stack.origin.take();
    let op = StackOp::Onto {
        dragged: key.to_string(),
        target: target.to_string(),
    };
    let snapshot = target_idx.map(|_| {
        smart_stack::snapshot_before(
            &op,
            &state.persisted.smart_stacks,
            &state.persisted.enabled_widgets,
            &|k: &str| {
                if k == key {
                    if let Some((rect, device)) = &origin {
                        return Some(placement_for_rect(
                            k,
                            state.widgets[idx].size,
                            *rect,
                            device,
                            env_.monitors,
                        ));
                    }
                }
                current_placement(
                    state.widgets,
                    state.persisted,
                    (env_.monitors, env_.monitor_fp),
                    k,
                )
            },
        )
    });
    let stacked = target_idx.is_some()
        && smart_stack::reduce(&mut state.persisted.smart_stacks, &op, &|_: &str| true).changed;
    let (true, Some(t)) = (stacked, target_idx) else {
        replace_on_free_spot(ctx.gpu, state.widgets, env_, idx);
        if let Some(t) = state.widgets.iter().position(|w| w.id() == target) {
            let _ = state.widgets[t].animator.set_stack_target(false);
        }
        return None;
    };
    let covered = state.widgets.remove(t);
    let me = if t < idx { idx - 1 } else { idx };
    let ActiveWidget {
        pkg,
        instance_key,
        mut sandbox,
        config_values,
        action_gate,
        last_nodes,
        card_changed_settings,
        stack,
        ..
    } = covered;
    sandbox.flush_storage();
    let mut parked = vec![ParkedMember {
        pkg,
        instance_key,
        sandbox,
        config_values,
        action_gate,
        last_nodes,
        card_changed_settings,
        parked_at: Instant::now(),
    }];
    // 它原本暫存的成員（原本就是堆疊）也交給新的最上面一個
    parked.extend(stack.parked);
    let top = &mut state.widgets[me].stack;
    top.parked.extend(parked);
    top.parked.truncate(MAX_PARKED);
    top.reveal_until = Some(Instant::now() + STACK_REVEAL);
    state.active_specs.retain(|(_, _, k)| *k != target);
    snapshot
}

/// Smart Stack 的每輪維護（主迴圈與管理中心開啟時的 `DesktopTick` 共用）：
/// 自動輪替、處理滾輪／圓點／疊放要求、延後寫入版面檔、重算頁碼。
pub(super) fn run_stack_upkeep(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    save_due: &mut Option<Instant>,
    paused: bool,
    ops: &mut StackOps,
) {
    queue_auto_rotation(state.widgets, Instant::now(), paused);
    if state.widgets.iter().any(|w| w.stack.request.is_some()) {
        let (changed, save_later) = process_stack_requests(ctx, state, env_, ops);
        if changed {
            for w in state.widgets.iter_mut() {
                w.stack.stale = true;
            }
        }
        // 換成員只改了顯示中的是哪一個：連續捲動時延後一次寫入
        if save_later {
            save_due.get_or_insert_with(|| Instant::now() + STACK_SAVE_DELAY);
        }
    }
    // 延後寫入交給寫入佇列（`FP-14`）：連續換成員只在最後一次變更後 0.5 秒（最多 2 秒）寫一次
    if save_due.take().is_some() {
        save_status::check_layout(persist::save_layout_debounced(
            env_.layout_path,
            state.persisted,
        ));
    }
    // 移出、解散、移除、復原與管理中心的變更：等轉場、滑移與拖移都結束才做，期間收到的依序排隊
    while let Some(op) = ops.next_ready(stack_motion_settled(state.widgets)) {
        run_queued_op(ctx, state, env_, op, ops, save_due);
    }
    // 每輪一次（`F6`）：剛完成的操作（含剛疊成的堆疊，`X4`）記下它涉及範圍的現況；之前記過的與現況
    // 不同（再放一個、拖移、改尺寸…等堆疊佇列以外的變更）時復原失效。本輪自己的操作若完成，
    // 會換成新的最後一個操作，不會被誤判為外部變更
    if ops.watched_members().is_some() {
        observe_undo_scope(state, ops);
    }
    if state.widgets.iter().any(|w| w.stack.stale) {
        refresh_stack_indicators(
            state.registry,
            state.persisted,
            state.widgets,
            state.widget_notes,
        );
    }
    if !state.persisted.smart_stacks.is_empty()
        && ops.dot_sides_due(dot_sides_key(
            state.widgets,
            &state.persisted.smart_stacks,
            env_.monitors,
        ))
    {
        update_dot_sides(state.widgets, &state.persisted.smart_stacks, env_.monitors);
    }
}

/// 比對最後一個可復原操作涉及的範圍（`K8`／`K9`，見 [`scope_fingerprint`]）。
fn observe_undo_scope(state: &InstalledApplyState<'_>, ops: &mut StackOps) {
    let Some(members) = ops.watched_members() else {
        return;
    };
    let stacks = &state.persisted.smart_stacks;
    let widgets: &[ActiveWidget] = state.widgets;
    let slot_of = |key: &str| {
        let shown = widgets.iter().find(|w| w.id() == key).or_else(|| {
            let i = smart_stack::stack_index_of(stacks, key)?;
            widgets
                .iter()
                .find(|w| stacks[i].widget_ids.iter().any(|k| k == w.id()))
        })?;
        let r = settled_rect(shown);
        Some(((r.x, r.y, r.width, r.height), shown.size))
    };
    let scope = scope_fingerprint(members, &state.persisted.enabled_widgets, stacks, &slot_of);
    let _ = ops.observe_scope(scope, Instant::now());
}

/// 頁碼左右所依據的桌面狀態摘要（堆疊成員與每張卡片的落點、拖移與滑移，以及每個螢幕的
/// 工作區與縮放：工作列移動或改變縮放時重算）。
fn dot_sides_key(
    widgets: &[ActiveWidget],
    stacks: &[deskkit_desktop::SmartStackGroup],
    monitors: &[MonitorDescriptor],
) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    for m in monitors {
        m.device_name.hash(&mut h);
        let a = m.work_area;
        (a.x, a.y, a.width, a.height).hash(&mut h);
        m.dpi_scale.to_bits().hash(&mut h);
    }
    for s in stacks {
        s.widget_ids.hash(&mut h);
    }
    for w in widgets {
        w.id().hash(&mut h);
        (w.home.x, w.home.y, w.home.width, w.home.height).hash(&mut h);
        w.monitor_device.hash(&mut h);
        w.stack.indicator.is_some().hash(&mut h);
        w.glide.is_some().hash(&mut h);
        w.window.is_dragging().hash(&mut h);
    }
    h.finish()
}

/// 卡片已確定的位置（滑移中取終點）。
fn settled_rect(w: &ActiveWidget) -> RectI32 {
    w.glide.map_or_else(|| w.window.screen_rect(), |g| g.target)
}

/// 卡片目前的提示位置（追蹤這張卡片：被拖移、滑走或收起時提示淡出）。
fn anchor_of(w: &ActiveWidget) -> NoticeAnchor {
    NoticeAnchor {
        rect: settled_rect(w),
        device: w.monitor_device.clone(),
        window: Some(w.window.hwnd()),
    }
}

/// 啟動器的提示（項目無法開啟、項目已滿）：顯示在那張卡片旁；卡片已不在桌面上時略過。
pub(super) fn notify_launcher(
    widgets: &[ActiveWidget],
    ops: &mut StackOps,
    notice: crate::launcher_host::LauncherNotice,
) {
    if let Some(w) = widgets.iter().find(|w| w.id() == notice.widget_id) {
        ops.notify(StackNotice::Info {
            message: notice.message,
            detail: notice.detail,
            anchor: anchor_of(w),
        });
    }
}

/// 提示多久檢查一次全螢幕與前景視窗（`K7`）。
const TOAST_COVER_CHECK: Duration =
    Duration::from_millis(crate::desktop_toast::COVER_CHECK_MS as u64);

/// 堆疊操作的提示（`FP-69`）：把待提示的結果顯示成卡片旁的輕量提示，推進提示；使用者按了「復原」
/// 時排入那一個操作的復原。卡片被拖移、移動或關閉、版面有其他變更、隱藏全部、全螢幕程式在前景、
/// 其他程式的視窗蓋住卡片或管理中心在前景時提示淡出。
pub(super) fn run_stack_feedback(
    ctx: SpawnContext<'_>,
    resources: &PaintResourceCache,
    wallpaper: Option<&WallpaperBlurCache>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    ops: &mut StackOps,
    toast: &mut StackToast,
) {
    if ops.take_undo_ran() {
        toast.toast.dismiss();
    }
    if let Some(notice) = ops.take_notices().pop() {
        show_stack_notice(
            ctx,
            (resources, wallpaper),
            state,
            env_,
            (notice, ops),
            toast,
        );
    }
    if toast.toast.is_active() && toast_should_fade(state.widgets, env_, ops, toast) {
        toast.toast.dismiss();
    }
    if let Some(op_id) = toast
        .toast
        .tick(ctx.gpu, resources, wallpaper, Instant::now())
    {
        ops.push(QueuedStackOp::Undo(op_id));
    }
    // 卡片或提示有鍵盤焦點時的 Ctrl+Z（`FP-91`；不註冊全域快速鍵）：每個視窗的旗標都要取走
    let mut pressed = toast.toast.take_undo_key();
    for w in state.widgets.iter_mut() {
        pressed |= w.window.take_undo_key();
    }
    let toast_op = toast.toast.action_payload().copied();
    let last = ops.last_undo(Instant::now());
    if let Some(op_id) = stack_ops::route_undo_key(pressed, !env_.locked, toast_op, last) {
        if toast_op == Some(op_id) {
            // 與按「復原」相同：提示交出操作並淡出（第二次 Ctrl+Z 不會再排入同一個復原）
            toast.toast.take_action();
        }
        ops.push(QueuedStackOp::Undo(op_id));
    }
}

/// 桌面上的提示與它的狀態。
pub(super) struct StackToast {
    /// 提示元件（點了「復原」時交回操作識別）
    pub(super) toast: DesktopToast<u64>,
    /// 顯示時的版面世代：之後世代前進（其他操作、復原、失敗、外部變更）時淡出
    generation: u64,
    /// 上一則提示的位置（「無法復原」沿用）
    last_anchor: Option<NoticeAnchor>,
    /// 上一次檢查全螢幕與前景視窗的時間（每 250 ms 一次）
    last_cover_check: Option<Instant>,
    /// Peek 模式中（卡片暫時置頂）：不顯示提示
    peeking: bool,
}

impl StackToast {
    /// 尚未建立視窗的提示。
    pub(super) const fn new(owner: Option<Win32Hwnd>) -> Self {
        Self {
            toast: DesktopToast::new(owner),
            generation: 0,
            last_anchor: None,
            last_cover_check: None,
            peeking: false,
        }
    }

    /// Peek 模式開始或結束：收起提示（卡片的 Z 順序改變，提示不留在置頂層，也不會被卡片蓋住）。
    pub(super) fn set_peeking(&mut self, peeking: bool) {
        if self.peeking != peeking {
            self.peeking = peeking;
            self.toast.hide();
        }
    }
}

/// 提示是否不該出現在 `rect` 卡片旁：隱藏全部、全螢幕程式在前景、管理中心在前景，
/// 或其他程式的視窗蓋住卡片。
fn toast_blocked(hidden_all: bool, rect: RectI32) -> bool {
    hidden_all
        || deskkit_desktop::query_fullscreen_pause_state().should_suspend()
        || deskkit_desktop::foreground_cover(rect) != deskkit_desktop::ForegroundCover::Clear
}

/// 提示是否該淡出：世代前進、依附的卡片被拖移、移動或關閉（換成員不算：以視窗追蹤），
/// 或（每 250 ms 檢查一次）隱藏全部、全螢幕、管理中心或其他程式在前景蓋住卡片。
fn toast_should_fade(
    widgets: &[ActiveWidget],
    env_: &InstalledApplyEnv<'_>,
    ops: &StackOps,
    toast: &mut StackToast,
) -> bool {
    if ops.generation() != toast.generation || env_.hidden_all {
        return true;
    }
    let Some(anchor) = toast.toast.anchor() else {
        return false;
    };
    let rect = anchor.rect;
    if let Some(window) = anchor.window {
        let cards = widgets
            .iter()
            .map(|w| (w.window.hwnd(), settled_rect(w), w.window.is_dragging()));
        if stack_ops::anchor_lost(window, rect, cards) {
            return true;
        }
    }
    let now = Instant::now();
    if toast
        .last_cover_check
        .is_some_and(|at| now.saturating_duration_since(at) < TOAST_COVER_CHECK)
    {
        return false;
    }
    toast.last_cover_check = Some(now);
    // 卡片或其他視窗改變過 Z 順序時重新貼齊（`F2`）
    toast.toast.restack();
    let area = toast
        .toast
        .body_rect()
        .map_or(rect, |body| union_rect(body, rect));
    toast_blocked(env_.hidden_all, area)
}

/// 兩個矩形的外接矩形（提示與卡片一起做前景遮蔽判斷）。
fn union_rect(a: RectI32, b: RectI32) -> RectI32 {
    let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
    let (x1, y1) = (
        (a.x + a.width).max(b.x + b.width),
        (a.y + a.height).max(b.y + b.height),
    );
    RectI32::new(x0, y0, x1 - x0, y1 - y0)
}

/// 離 `rect` 最近的卡片視窗（提示的 Z 順序依附用；桌面上沒有卡片時 `None`）。
fn nearest_card(widgets: &[ActiveWidget], rect: RectI32) -> Option<Win32Hwnd> {
    let center = |r: RectI32| {
        (
            i64::from(r.x) * 2 + i64::from(r.width),
            i64::from(r.y) * 2 + i64::from(r.height),
        )
    };
    let (cx, cy) = center(rect);
    widgets
        .iter()
        .min_by_key(|w| {
            let (x, y) = center(settled_rect(w));
            (x - cx).pow(2) + (y - cy).pow(2)
        })
        .map(|w| w.window.hwnd())
}

/// 完成的操作的提示主文字。
fn done_message(kind: StackOpKind, name: Option<&str>) -> String {
    use deskkit_common::ui_copy;
    match kind {
        StackOpKind::Stacked => ui_copy::TOAST_STACKED.to_string(),
        StackOpKind::Joined => ui_copy::TOAST_JOINED_STACK.to_string(),
        StackOpKind::Unstacked => ui_copy::TOAST_UNSTACKED.to_string(),
        StackOpKind::Dissolved => ui_copy::TOAST_DISSOLVED.to_string(),
        StackOpKind::Rearranged => ui_copy::TOAST_REARRANGED.to_string(),
        StackOpKind::Removed => {
            ui_copy::with_name(ui_copy::TOAST_REMOVED_NAMED, name.unwrap_or_default())
        }
    }
}

/// 一則結果要顯示的提示（純函式）：`(內容, 位置, 復原識別, 是否附上第一次的說明)`。
/// 管理中心發起的操作（管理中心以群組內的橫幅回饋）與沒有位置可依附的「無法復原」回傳 `None`。
/// `tip_shown` 為版面檔記錄的「第一次的說明已顯示過」，`last_anchor` 為上一則提示的位置。
fn notice_content(
    notice: StackNotice,
    tip_shown: bool,
    last_anchor: Option<NoticeAnchor>,
) -> Option<(ToastContent, NoticeAnchor, Option<u64>, bool)> {
    use deskkit_common::ui_copy;
    let message_only = |message: &str, detail: Option<&str>| ToastContent {
        message: message.to_string(),
        action: None,
        detail: detail.map(str::to_string),
    };
    let mut tip = false;
    let (content, anchor, payload) = match notice {
        // 由管理中心解散：管理中心以卡片內的「已解散堆疊 · 復原」回饋，桌面上不顯示
        StackNotice::Done {
            manager_position: Some(_),
            ..
        } => return None,
        StackNotice::Done {
            snapshot,
            anchor,
            name,
            manager_position: None,
            takeover_failed,
        } => {
            let message = done_message(snapshot.kind, name.as_deref());
            // 第一次疊成堆疊時附上一次性的操作說明（真的顯示了才記在版面檔）
            tip = matches!(snapshot.kind, StackOpKind::Stacked) && !tip_shown;
            let content = ToastContent {
                message,
                action: Some(ui_copy::TOAST_UNDO.to_string()),
                detail: if takeover_failed {
                    Some(ui_copy::NOTICE_TAKEOVER_NO_ROOM.to_string())
                } else {
                    tip.then(|| ui_copy::TOAST_FIRST_STACK_TIP.to_string())
                },
            };
            (content, anchor, Some(snapshot.op_id))
        }
        StackNotice::NoRoom { dissolve, anchor } => {
            let title = if dissolve {
                ui_copy::NOTICE_DISSOLVE_NO_ROOM_TITLE
            } else {
                ui_copy::NOTICE_UNSTACK_NO_ROOM_TITLE
            };
            (
                message_only(title, Some(ui_copy::NOTICE_NO_ROOM_BODY)),
                anchor,
                None,
            )
        }
        StackNotice::UndoNoRoom(anchor) => (
            message_only(ui_copy::TOAST_UNDO_NO_ROOM, None),
            anchor,
            None,
        ),
        StackNotice::Info {
            message,
            detail,
            anchor,
        } => (message_only(&message, detail.as_deref()), anchor, None),
        StackNotice::UndoStale(anchor) => {
            // 沒有卡片可依附時沿用上一則提示的位置
            let anchor = anchor.or(last_anchor)?;
            (message_only(ui_copy::TOAST_UNDO_STALE, None), anchor, None)
        }
    };
    Some((content, anchor, payload, tip))
}

/// 一則結果的提示文字與顯示位置。
fn show_stack_notice(
    ctx: SpawnContext<'_>,
    (resources, wallpaper): (&PaintResourceCache, Option<&WallpaperBlurCache>),
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    (notice, ops): (StackNotice, &mut StackOps),
    toast: &mut StackToast,
) {
    let Some((content, anchor, payload, tip)) = notice_content(
        notice,
        state.persisted.stack_tip_shown,
        toast.last_anchor.clone(),
    ) else {
        return;
    };
    // 隱藏全部、Peek、全螢幕、管理中心在前景或其他程式蓋住卡片時不顯示（操作本身已完成）；
    // 沒有卡片可依附（成員都不在桌面上）時同樣不顯示
    let gate = stack_ops::NoticeGate {
        has_anchor: anchor.rect.width > 0,
        peeking: toast.peeking,
        blocked: anchor.rect.width > 0 && toast_blocked(env_.hidden_all, anchor.rect),
    };
    if !stack_ops::should_show_notice(gate) {
        return;
    }
    let Some(mon) = env_
        .monitors
        .iter()
        .find(|m| m.device_name == anchor.device)
        .or_else(|| find_monitor_for_rect(env_.monitors, anchor.rect))
        .or_else(|| env_.monitors.first())
    else {
        return;
    };
    let lifetime = if content.detail.is_some() {
        deskkit_render::toast::LIFETIME_WITH_DETAIL
    } else {
        deskkit_render::toast::LIFETIME
    };
    let shown = toast.toast.show(
        (ctx.gpu, resources, wallpaper),
        content,
        ToastAnchor {
            window: anchor.window,
            // 不追蹤的提示也留在卡片層：緊貼在最近的卡片之上
            layer: anchor
                .window
                .or_else(|| nearest_card(state.widgets, anchor.rect)),
            rect: anchor.rect,
            work_area: mon.work_area,
            scale: mon.dpi_scale,
            avoid: env_.desktop_icons.to_vec(),
        },
        lifetime,
        payload,
    );
    // 提示本身的位置也要檢查：卡片沒被蓋住、但提示的位置被其他程式蓋住時同樣收起
    let shown = shown && {
        let blocked = toast
            .toast
            .body_rect()
            .is_some_and(|body| toast_blocked(env_.hidden_all, union_rect(body, anchor.rect)));
        if blocked {
            toast.toast.hide();
        }
        !blocked
    };
    toast.generation = ops.generation();
    toast.last_anchor = Some(anchor);
    toast.last_cover_check = Some(Instant::now());
    if stack_ops::record_tip(tip, shown) {
        state.persisted.stack_tip_shown = true;
        // 這個疊放被復原時說明再出現一次（`V11`）
        ops.set_tip_op(payload);
        save_status::check_layout(persist::save_layout_debounced(
            env_.layout_path,
            state.persisted,
        ));
    }
}

/// 桌面上沒有進行中的轉場、滑移、拖移或待處理的換成員要求。
fn stack_motion_settled(widgets: &[ActiveWidget]) -> bool {
    stack_ops::motion_settled(widgets.iter().map(|w| {
        (
            w.glide.is_some(),
            w.window.is_dragging(),
            w.animator.content_transition_active(),
            w.stack.request.is_some(),
        )
    }))
}

/// 實例目前的位置（在桌面上時以已確定的落點計算，否則取版面檔中的紀錄）。
fn current_placement(
    widgets: &[ActiveWidget],
    persisted: &PersistedLayout,
    (monitors, monitor_fp): (&[MonitorDescriptor], &str),
    key: &str,
) -> Option<WidgetPlacement> {
    if let Some(w) = widgets.iter().find(|w| w.id() == key) {
        let rect = w.glide.map_or_else(|| w.window.screen_rect(), |g| g.target);
        return Some(placement_for_rect(
            key,
            w.size,
            rect,
            &w.monitor_device,
            monitors,
        ));
    }
    persisted
        .monitor_layouts
        .get(monitor_fp)
        .and_then(|list| list.iter().find(|p| p.stem == key))
        .cloned()
}

/// 依操作前的資料做快照（移出、解散、從桌面移除用；疊放在 [`stack_dropped_widget`] 內）。
pub(super) fn snapshot_for(
    state: &InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    op: &StackOp,
) -> StackSnapshot {
    smart_stack::snapshot_before(
        op,
        &state.persisted.smart_stacks,
        &state.persisted.enabled_widgets,
        &|k: &str| {
            current_placement(
                state.widgets,
                state.persisted,
                (env_.monitors, env_.monitor_fp),
                k,
            )
        },
    )
}

/// 執行一個排隊的操作。失敗或被拒絕的操作讓之前的復原失效（`K1`）。
fn run_queued_op(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    op: QueuedStackOp,
    ops: &mut StackOps,
    save_due: &mut Option<Instant>,
) {
    match op {
        QueuedStackOp::Unstack(key) => run_unstack(ctx, state, env_, (&key, false, None), ops),
        QueuedStackOp::Dissolve(key) => run_unstack(ctx, state, env_, (&key, true, None), ops),
        QueuedStackOp::Remove(key) => run_remove(ctx, state, env_, &key, ops),
        QueuedStackOp::Undo(op_id) => run_undo(ctx, state, env_, (op_id, None), ops),
        QueuedStackOp::Manager(edit) => {
            match stack_ops::validate_edit(&state.persisted.smart_stacks, &edit) {
                Ok(ValidEdit::Dissolve { position, key }) => {
                    // 與右鍵「解散堆疊」相同（可復原）；成功後管理中心顯示卡片內的復原
                    run_unstack(ctx, state, env_, (&key, true, Some(position)), ops);
                }
                Ok(ValidEdit::Undo(op_id)) => {
                    // 說明顯示在被解散的那個堆疊原本的位置
                    let position = ops.manager_position_of(op_id).unwrap_or(0);
                    run_undo(ctx, state, env_, (op_id, Some(position)), ops);
                }
                Ok(valid) => apply_manager_edit(state, valid, save_due),
                Err(reason) => {
                    tracing::debug!(
                        ?reason,
                        "管理中心的堆疊變更被拒絕（桌面上的堆疊已改變或無效）"
                    );
                    // 面板與桌面不同步：重送清單（`X1`）；成員已改變時說明並讓相關的復原失效
                    ops.force_view_refresh();
                    if reason == stack_ops::EditRejected::Stale {
                        let members = stack_ops::edit_members(&edit);
                        ops.fail_touching(members);
                        let position =
                            stack_ops::stack_position_of(&state.persisted.smart_stacks, members);
                        ops.notify_manager(ManagerStackNoticeKind::Stale, position);
                    }
                }
            }
        }
    }
    for w in state.widgets.iter_mut() {
        w.stack.stale = true;
    }
}

/// 移出或解散（右鍵或管理中心；`manager_position` 為管理中心解散的堆疊位置），
/// 完成時記下可復原的結果。
fn run_unstack(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    (key, dissolve, manager_position): (&str, bool, Option<usize>),
    ops: &mut StackOps,
) {
    let stack_op = if dissolve {
        StackOp::Dissolve(key.to_string())
    } else {
        StackOp::Unstack(key.to_string())
    };
    let snapshot = snapshot_for(state, env_, &stack_op);
    let before = state
        .widgets
        .iter()
        .find(|w| snapshot.members.iter().any(|m| m == w.id()))
        .map(anchor_of);
    let outcome = if dissolve {
        dissolve_stack(ctx, state, env_, key)
    } else {
        unstack_widget(ctx, state, env_, key)
    };
    match outcome {
        UnstackOutcome::Done => {
            // 移出：提示在被移出的卡片旁；解散：在堆疊原本的位置（留在原位的那張卡片）
            let anchor = if dissolve {
                before.map(|b| {
                    let stays = state.widgets.iter().find(|w| {
                        snapshot.members.iter().any(|m| m == w.id()) && settled_rect(w) == b.rect
                    });
                    NoticeAnchor {
                        window: stays.map(|w| w.window.hwnd()),
                        ..b
                    }
                })
            } else {
                state
                    .widgets
                    .iter()
                    .find(|w| w.id() == key)
                    .map(anchor_of)
                    .or(before)
            };
            ops.notify(StackNotice::Done {
                snapshot,
                anchor: anchor.unwrap_or_else(|| NoticeAnchor {
                    rect: RectI32::new(0, 0, 0, 0),
                    device: String::new(),
                    window: None,
                }),
                name: None,
                manager_position,
                takeover_failed: false,
            });
        }
        UnstackOutcome::NoRoom => {
            ops.fail_touching(&snapshot.members);
            match manager_position {
                // 管理中心在前景時桌面上不顯示提示：在群組內說明（`X2`）
                Some(position) => {
                    ops.notify_manager(ManagerStackNoticeKind::DissolveNoRoom, position);
                }
                None => {
                    if let Some(anchor) = before {
                        ops.notify(StackNotice::NoRoom { dissolve, anchor });
                    }
                }
            }
        }
        UnstackOutcome::NotStacked => {
            ops.fail_touching(&[key.to_string()]);
            if let Some(position) = manager_position {
                ops.notify_manager(ManagerStackNoticeKind::Stale, position);
            }
        }
    }
}

/// 右鍵「從桌面移除」堆疊中的成員（`FP-69`）：堆疊的下一個（可用的）成員在原位接手，可一步復原。
fn run_remove(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    key: &str,
    ops: &mut StackOps,
) {
    let in_stack = smart_stack::stack_index_of(&state.persisted.smart_stacks, key).is_some();
    let Some(w) = state
        .widgets
        .iter()
        .find(|w| w.id() == key)
        .filter(|_| in_stack)
    else {
        ops.fail_touching(&[key.to_string()]);
        return;
    };
    let removed_at = anchor_of(w);
    let name = w.display_name();
    let op = StackOp::Remove(key.to_string());
    let snapshot = snapshot_for(state, env_, &op);
    let available = available_instance_keys(state.registry, state.persisted);
    let is_available = |k: &str| k != key && available.iter().any(|a| a == k);
    let _ = smart_stack::reduce(&mut state.persisted.smart_stacks, &op, &is_available);
    state.persisted.enabled_widgets.retain(|k| k != key);
    // 接手的成員沒有空位顯示時，提示附上說明（`X6`；移除本身已完成，仍可復原）
    let complete = remount_after_restore(ctx, state, env_, &snapshot.members);
    // 提示依附在原位接手的卡片上（沒有接手的卡片時不追蹤，Z 順序仍留在卡片層）
    let anchor = state
        .widgets
        .iter()
        .find(|w| {
            snapshot.members.iter().any(|m| m == w.id()) && settled_rect(w) == removed_at.rect
        })
        .map_or(
            NoticeAnchor {
                window: None,
                ..removed_at
            },
            anchor_of,
        );
    ops.notify(StackNotice::Done {
        snapshot,
        anchor,
        name: Some(name),
        manager_position: None,
        takeover_failed: !complete,
    });
}

/// 右鍵「從桌面移除」不在堆疊中的卡片**之前**呼叫：移除完成後要給使用者的提示與復原資料。
pub(super) fn removal_notice(
    state: &InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    key: &str,
) -> Option<StackNotice> {
    let w = state.widgets.iter().find(|w| w.id() == key)?;
    Some(StackNotice::Done {
        snapshot: snapshot_for(state, env_, &StackOp::Remove(key.to_string())),
        anchor: NoticeAnchor {
            window: None,
            ..anchor_of(w)
        },
        name: Some(w.display_name()),
        manager_position: None,
        takeover_failed: false,
    })
}

/// 桌面上每張卡片目前（滑移中的取終點）的位置。
pub(super) fn card_spots(widgets: &[ActiveWidget]) -> Vec<CardSpot> {
    widgets
        .iter()
        .map(|w| {
            (
                w.id().to_string(),
                w.monitor_device.clone(),
                settled_rect(w),
            )
        })
        .collect()
}

/// 把卡片移回記下的位置（系統匣與管理中心的「重新排列」復原共用）。
pub(super) fn move_cards_back(
    gpu: &SharedGpuDevice,
    widgets: &mut [ActiveWidget],
    stacks: &[SmartStackGroup],
    monitors: &[MonitorDescriptor],
    cards: &[CardSpot],
) {
    for w in widgets.iter_mut() {
        let Some((_, device, rect)) = smart_stack::spot_of(cards, stacks, w.id()) else {
            continue;
        };
        let monitor = monitors
            .iter()
            .find(|m| m.device_name == *device)
            .or_else(|| find_monitor_for_rect(monitors, *rect))
            .or_else(|| monitors.first());
        if let Some(monitor) = monitor {
            move_widget_to(gpu, w, monitor, *rect, (0.0, 0.0));
        }
    }
}

/// 系統匣「重新排列小工具」完成：在一張沒有被其他視窗蓋住的卡片旁提示，並提供復原。
pub(super) fn notify_rearranged(
    widgets: &[ActiveWidget],
    ops: &mut StackOps,
    snapshot: StackSnapshot,
) {
    let Some(card) = widgets
        .iter()
        .find(|w| !toast_blocked(false, settled_rect(w)))
        .or_else(|| widgets.first())
    else {
        return;
    };
    ops.notify(StackNotice::Done {
        snapshot,
        anchor: anchor_of(card),
        name: None,
        manager_position: None,
        takeover_failed: false,
    });
}

/// 復原「重新排列」：卡片全部滑回原位；重新排列後才出現、佔住這些位置的卡片讓開，再與被撤下的卡片
/// 一起找空位。原本在桌面上的每一張都回來時回傳 `true`。
fn undo_rearrange(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    desk: &DeskBefore,
) -> bool {
    let stacks = &state.persisted.smart_stacks;
    move_cards_back(ctx.gpu, state.widgets, stacks, env_.monitors, &desk.cards);
    state.widgets.retain_mut(|w| {
        let rect = settled_rect(w);
        let keep = smart_stack::spot_of(&desk.cards, stacks, w.id()).is_some()
            || !desk.cards.iter().any(|(_, _, spot)| spot.intersects(rect));
        if !keep {
            w.sandbox.flush_storage();
            for p in &mut w.stack.parked {
                p.sandbox.flush_storage();
            }
        }
        keep
    });
    state
        .persisted
        .monitor_layouts
        .insert(desk.monitor_fp.clone(), desk.placements.clone());
    mount_missing_after_restore(ctx, state, env_, &desk.placements);
    let stacks = &state.persisted.smart_stacks;
    desk.cards.iter().all(|card| {
        state
            .widgets
            .iter()
            .any(|w| smart_stack::spot_of(&desk.cards, stacks, w.id()) == Some(card))
    })
}

/// 復原 `op_id` 那一個操作；它不是最後一個、已過期或之後有其他變更時拒絕並說明。
fn run_undo(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    (op_id, manager_position): (u64, Option<usize>),
    ops: &mut StackOps,
) {
    // 管理中心發起的「復原」被拒絕或不完整時在群組內說明（管理中心在前景，桌面上不顯示提示）
    let Ok(snapshot) = ops.take_undo(op_id, Instant::now()) else {
        if let Some(position) = manager_position {
            ops.notify_manager(ManagerStackNoticeKind::Stale, position);
        } else {
            ops.notify(StackNotice::UndoStale(None));
        }
        return;
    };
    let anchor = |widgets: &[ActiveWidget]| {
        widgets
            .iter()
            .find(|w| snapshot.members.iter().any(|m| m == w.id()))
            .map(|w| NoticeAnchor {
                window: None,
                ..anchor_of(w)
            })
    };
    if let Some(desk) = &snapshot.desk {
        // 換過螢幕：舊位置可能在畫面外，不復原
        if desk.monitor_fp != env_.monitor_fp {
            ops.notify(StackNotice::UndoStale(anchor(state.widgets)));
            return;
        }
        let complete = undo_rearrange(ctx, state, env_, desk);
        ops.mark_undo_ran();
        if let Some(anchor) = anchor(state.widgets).filter(|_| !complete) {
            ops.notify(StackNotice::UndoNoRoom(anchor));
        }
        return;
    }
    // 先確認每個要回到桌面的成員都放得下：放不下時什麼都不改（`F3`；不留下改到一半的版面）
    if !undo_fits(state, env_, &snapshot) {
        // 復原已取走（之後要騰出空位本身就是桌面變更，舊的復原不再適用）
        if let Some(position) = manager_position {
            ops.notify_manager(ManagerStackNoticeKind::UndoNoRoom, position);
        } else if let Some(anchor) = anchor(state.widgets) {
            ops.notify(StackNotice::UndoNoRoom(anchor));
        }
        return;
    }
    let complete = undo_stack_op(ctx, state, env_, &snapshot);
    ops.mark_undo_ran();
    // 第一次疊成堆疊（附說明的那一次）被復原：之後再疊時說明再出現一次（`V11`）
    if ops.take_tip_op() == Some(op_id) && state.persisted.stack_tip_shown {
        state.persisted.stack_tip_shown = false;
        save_status::check_layout(persist::save_layout_debounced(
            env_.layout_path,
            state.persisted,
        ));
    }
    if !complete {
        if let Some(position) = manager_position {
            ops.notify_manager(ManagerStackNoticeKind::UndoNoRoom, position);
        } else if let Some(anchor) = anchor(state.widgets) {
            ops.notify(StackNotice::UndoNoRoom(anchor));
        }
    }
}

/// 復原前的空位檢查（`F3`）：在版面資料的副本上套用快照，模擬 [`remount_after_restore`] 的放置
/// （留在桌面上的其他卡片佔住的位置不變），每個應顯示的成員都找得到空位才回傳 `true`。
fn undo_fits(
    state: &InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    snapshot: &StackSnapshot,
) -> bool {
    let mut persisted = state.persisted.clone();
    let placements = persisted
        .monitor_layouts
        .entry(env_.monitor_fp.to_string())
        .or_default();
    let _ = smart_stack::restore(
        snapshot,
        &mut persisted.smart_stacks,
        &mut persisted.enabled_widgets,
        placements,
    );
    let specs = resolve_active_packages(state.registry, &mut persisted);
    let shown = |k: &str| specs.iter().any(|(_, _, s)| s == k);
    let is_member = |k: &str| snapshot.members.iter().any(|m| m == k);
    let occupied: Vec<RectI32> = state
        .widgets
        .iter()
        .filter(|w| shown(w.id()) && !is_member(w.id()))
        .map(settled_rect)
        .collect();
    let saved = persisted
        .monitor_layouts
        .get(env_.monitor_fp)
        .cloned()
        .unwrap_or_default();
    // 應顯示的成員與它的尺寸（與重新掛載時相同，取自解析結果）與記錄的位置
    let needed: Vec<(WidgetSize, Option<&WidgetPlacement>)> = specs
        .iter()
        .filter(|(_, _, k)| is_member(k))
        .map(|(_, size, k)| (*size, saved.iter().find(|p| p.stem == *k)))
        .collect();
    stack_ops::all_fit(&needed, occupied, |(size, p), occupied| {
        let anchor = p.map_or(PlacementAnchor::Auto, |p| PlacementAnchor::Grid {
            device: &p.monitor_device,
            col: p.grid_col,
            row: p.grid_row,
        });
        find_free_placement(env_.monitors, anchor, *size, occupied, env_.desktop_icons)
            .map(|(_, rect)| rect)
    })
}

/// 一步復原（`FP-69`）：資料回到快照（純資料，[`smart_stack::restore`]），再依新的資料重新掛載。
/// 有成員因為沒有空位而沒有回到桌面時回傳 `false`。
fn undo_stack_op(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    snapshot: &StackSnapshot,
) -> bool {
    let placements = state
        .persisted
        .monitor_layouts
        .entry(env_.monitor_fp.to_string())
        .or_default();
    let changed = smart_stack::restore(
        snapshot,
        &mut state.persisted.smart_stacks,
        &mut state.persisted.enabled_widgets,
        placements,
    );
    if !changed {
        return true;
    }
    remount_after_restore(ctx, state, env_, &snapshot.members)
}

/// 版面資料改變（復原）後讓桌面與資料一致：收起不該顯示的卡片、受影響的卡片滑回記錄的位置、
/// 其餘在記錄的位置重新掛載。回傳受影響且應顯示的成員是否都回到了桌面上。
fn remount_after_restore(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    members: &[String],
) -> bool {
    let specs = resolve_active_packages(state.registry, state.persisted);
    // 1. 又被疊住的成員收起（先寫入 KV），騰出原本的位置
    state.widgets.retain_mut(|w| {
        let keep = specs.iter().any(|(_, _, k)| k == w.id());
        if !keep {
            w.sandbox.flush_storage();
            for p in &mut w.stack.parked {
                p.sandbox.flush_storage();
            }
        }
        keep
    });
    release_orphan_parked(state.registry, state.persisted, state.widgets, false);
    // 2. 還在桌面上的受影響卡片滑回記錄的位置
    let saved: Vec<WidgetPlacement> = state
        .persisted
        .monitor_layouts
        .get(env_.monitor_fp)
        .cloned()
        .unwrap_or_default();
    for key in members {
        let Some(idx) = state.widgets.iter().position(|w| w.id() == *key) else {
            continue;
        };
        let Some(p) = saved.iter().find(|p| p.stem == *key) else {
            continue;
        };
        let others = occupied_rects(state.widgets, Some(idx));
        let anchor = PlacementAnchor::Grid {
            device: &p.monitor_device,
            col: p.grid_col,
            row: p.grid_row,
        };
        if let Some((mon, rect)) = find_free_placement(
            env_.monitors,
            anchor,
            state.widgets[idx].size,
            &others,
            env_.desktop_icons,
        ) {
            move_widget_to(ctx.gpu, &mut state.widgets[idx], mon, rect, (0.0, 0.0));
        }
    }
    // 3. 其餘（被疊住、沒有視窗的成員）在記錄的位置重新掛載
    *state.active_specs = specs;
    mount_missing_after_restore(ctx, state, env_, &saved);
    stack_ops::remount_complete(
        members,
        &|k: &str| state.active_specs.iter().any(|(_, _, s)| s == k),
        &|k: &str| state.widgets.iter().any(|w| w.id() == k),
    )
}

/// [`remount_after_restore`] 的第 3 步：建立尚未在桌面上的卡片並讓它們開始運作。
fn mount_missing_after_restore(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    saved: &[WidgetPlacement],
) {
    let first_new = state.widgets.len();
    let fresh = spawn_missing_widgets(
        ctx,
        state.widgets,
        state.active_specs,
        env_.monitors,
        env_.desktop_icons,
        Some(saved),
        &state.persisted.dormant_placements,
        false,
    );
    merge_widget_notes(state.widget_notes, fresh, state.widgets, state.active_specs);
    for w in state.widgets.iter_mut().skip(first_new) {
        w.tone = state.persisted.effective_tone_for(w.id());
        w.font_family = state
            .persisted
            .effective_font_for(w.id())
            .map(str::to_string);
    }
    activate_new_widgets(
        state.widgets,
        first_new,
        env_.showing(),
        &state.worker.latest_readings(),
        ctx.configs_dir,
        env_.weather_tx,
    );
    sync_telemetry_worker(state.worker, state.widgets);
    *state.last_telemetry_ts = 0;
    sync_all_widget_exclusions(state.widgets, env_.desktop_icons);
    persist_widget_positions(
        env_.layout_path,
        state.persisted,
        env_.monitor_fp,
        state.widgets,
        env_.monitors,
    );
}

/// 套用驗證過的管理中心變更（`FP-70`；解散與復原在 [`run_queued_op`] 走右鍵相同的路徑）。
fn apply_manager_edit(
    state: &mut InstalledApplyState<'_>,
    edit: ValidEdit,
    save_due: &mut Option<Instant>,
) {
    let stacks = &mut state.persisted.smart_stacks;
    let changed = match edit {
        ValidEdit::Move { stack_id, from, to } => {
            smart_stack::move_member(stacks, &stack_id, from, to)
        }
        ValidEdit::AutoRotate { stack_id, on } => {
            smart_stack::set_auto_rotate(stacks, &stack_id, on)
        }
        ValidEdit::ShowOnTop { key } => {
            // 桌面上顯示這個堆疊的卡片就地換成員（與點圓點相同的轉場與暫存）
            let members = smart_stack::stack_index_of(stacks, &key)
                .map(|i| stacks[i].widget_ids.clone())
                .unwrap_or_default();
            if let Some(w) = state
                .widgets
                .iter_mut()
                .find(|w| members.iter().any(|k| k == w.id()))
            {
                if w.id() != key {
                    w.stack.request = Some(StackRequest::Show(key));
                }
                false
            } else {
                smart_stack::set_active(stacks, &key);
                true
            }
        }
        ValidEdit::Dissolve { .. } | ValidEdit::Undo(_) => false,
    };
    if changed {
        save_due.get_or_insert_with(Instant::now);
    }
}

/// 成員無法顯示時宿主知道的原因（`G5`；不知道時 `None`，管理中心只說「目前無法顯示」）。
fn unavailable_reason(
    registry: &PackageRegistry,
    notes: &WidgetNotes,
    key: &str,
) -> Option<&'static str> {
    use deskkit_common::ui_copy;
    let package = deskkit_common::package_of(key);
    if failed_to_load(notes, key) {
        Some(ui_copy::MANAGER_STACK_REASON_LOAD_FAILED)
    } else if store_desk::blocked_reason(package).is_some() {
        Some(ui_copy::MANAGER_STACK_REASON_DISABLED)
    } else if crash_recovery::safe_mode_blocks(package) {
        Some(ui_copy::MANAGER_STACK_REASON_PAUSED)
    } else if registry.get(package).is_none() {
        Some(ui_copy::MANAGER_STACK_REASON_MISSING)
    } else {
        None
    }
}

/// 管理中心「堆疊」清單（`FP-70`／`FP-90`）：內容的摘要與管理中心看過的版本相同時不複製
/// （`K4`：管理中心開著時每輪都會問）。
pub(super) fn manager_stacks_update(
    registry: &PackageRegistry,
    (persisted, configs_dir): (&PersistedLayout, &Path),
    notes: &WidgetNotes,
    ops: &mut StackOps,
    seen: u64,
) -> Option<deskkit_render::ManagerStacksUpdate> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let now = Instant::now();
    let undo = ops.manager_undo(now);
    // 說明只送一次（`Y2`）：送出後摘要改變，下一次查詢拿到沒有說明的清單
    let notice = ops.take_manager_notice(now);
    let mut h = DefaultHasher::new();
    undo.hash(&mut h);
    notice.map(|n| n.id).hash(&mut h);
    for g in &persisted.smart_stacks {
        (&g.stack_id, &g.widget_ids, g.active_index, g.auto_rotate).hash(&mut h);
        for key in &g.widget_ids {
            let package = deskkit_common::package_of(key);
            let pkg = registry.get(package);
            pkg.map(|p| {
                (
                    &p.manifest.widget.name,
                    p.source == PackageSource::UserInstalled,
                )
            })
            .hash(&mut h);
            (
                persisted.enabled_widgets.contains(key),
                store_desk::loading_blocked(package),
                failed_to_load(notes, key),
            )
                .hash(&mut h);
        }
    }
    let revision = ops.view_revision(h.finish());
    (revision != seen).then(|| {
        // 被解散的堆疊：解散前顯示中的成員名稱與成員數
        let group = ops.last_group();
        let name = group
            .and_then(|g| {
                g.widget_ids
                    .get(g.active_index)
                    .or_else(|| g.widget_ids.first())
            })
            .map_or_else(String::new, |key| {
                desktop_name(registry, persisted, configs_dir, key)
            });
        let count = group.map_or(0, |g| g.widget_ids.len());
        deskkit_render::ManagerStacksUpdate {
            revision,
            stacks: manager_stack_views(registry, (persisted, configs_dir), notes),
            undo: undo.map(|(op_id, position)| deskkit_render::ManagerStackUndo {
                op_id,
                position,
                name,
                count,
            }),
            notice,
        }
    })
}

/// 把 `widgets[idx]` 移到它附近的空位（找不到時留在原地）。
fn replace_on_free_spot(
    gpu: &SharedGpuDevice,
    widgets: &mut [ActiveWidget],
    env_: &InstalledApplyEnv<'_>,
    idx: usize,
) {
    let rect = widgets[idx].window.screen_rect();
    let others = occupied_rects(widgets, Some(idx));
    if let Some((mon, slot)) = find_free_placement(
        env_.monitors,
        PlacementAnchor::Near { device: "", rect },
        widgets[idx].size,
        &others,
        env_.desktop_icons,
    ) {
        move_widget_to(gpu, &mut widgets[idx], mon, slot, (0.0, 0.0));
    }
}

/// 在堆疊的位置載入一個成員（新的視窗；色調、字型、首幀喚醒與遙測一併套上），並加入 `active_specs`。
fn mount_stack_member(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    key: &str,
    size: WidgetSize,
    rect: RectI32,
    monitor_device: &str,
) -> Option<ActiveWidget> {
    let (pkg, member_size, _) = resolve_enabled_instances(state.registry, state.persisted, true)
        .into_iter()
        .find(|(_, _, k)| k == key)?;
    if member_size != size {
        return None;
    }
    let mon = env_
        .monitors
        .iter()
        .find(|m| m.device_name == monitor_device)
        .or_else(|| find_monitor_for_rect(env_.monitors, rect))
        .or_else(|| env_.monitors.first())?;
    let mut w = match mount_widget(
        ctx,
        &pkg,
        key,
        size,
        mon,
        rect,
        WidgetAnimator::new_with_entrance(true),
    ) {
        Ok(w) => w,
        Err(err) => {
            tracing::warn!(id = key, error = %format!("{err:#}"), "堆疊成員載入失敗");
            return None;
        }
    };
    w.tone = state.persisted.effective_tone_for(key);
    w.font_family = state.persisted.effective_font_for(key).map(str::to_string);
    activate_widget(
        &mut w,
        env_.showing(),
        &state.worker.latest_readings(),
        ctx.configs_dir,
        env_.weather_tx,
    );
    state.active_specs.push((pkg, size, key.to_string()));
    Some(w)
}

/// 右鍵「移出堆疊」的結果。
pub(super) enum UnstackOutcome {
    /// 已移出
    Done,
    /// 桌面上沒有空位，沒有移出
    NoRoom,
    /// 不在堆疊中
    NotStacked,
}

/// 右鍵「移出堆疊」：這個小工具滑到旁邊的空位，堆疊中的下一個（可用的）出現在原來的位置；
/// 接替者載入失敗時依序改用其他成員。
pub(super) fn unstack_widget(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    key: &str,
) -> UnstackOutcome {
    let Some(idx) = state.widgets.iter().position(|w| w.id() == key) else {
        return UnstackOutcome::NotStacked;
    };
    if smart_stack::stack_index_of(&state.persisted.smart_stacks, key).is_none() {
        return UnstackOutcome::NotStacked;
    }
    let w = &state.widgets[idx];
    let rect = w.glide.map_or_else(|| w.window.screen_rect(), |g| g.target);
    let (size, device) = (w.size, w.monitor_device.clone());
    // 原位置留給接替的成員
    let mut occupied = occupied_rects(state.widgets, Some(idx));
    occupied.push(rect);
    let Some((mon, slot)) = find_free_placement(
        env_.monitors,
        PlacementAnchor::Near { device: "", rect },
        size,
        &occupied,
        env_.desktop_icons,
    ) else {
        return UnstackOutcome::NoRoom;
    };
    let available = available_instance_keys(state.registry, state.persisted);
    let is_available = |k: &str| available.iter().any(|a| a == k);
    let candidates = smart_stack::reduce(
        &mut state.persisted.smart_stacks,
        &StackOp::Unstack(key.to_string()),
        &is_available,
    )
    .successors;
    move_widget_to(ctx.gpu, &mut state.widgets[idx], mon, slot, (0.0, 0.0));
    let mut parked = std::mem::take(&mut state.widgets[idx].stack.parked);
    state.widgets[idx].stack.indicator = None;
    // 暫存成員先寫入 KV 並釋放：接替者重新載入時讀到的是最新資料，同一個實例鍵不會有兩個活沙盒
    for p in &mut parked {
        p.sandbox.flush_storage();
    }
    drop(parked);
    let candidates: Vec<String> = candidates
        .into_iter()
        .filter(|k| is_available(k) && !failed_to_load(state.widget_notes, k))
        .collect();
    for successor in &candidates {
        if let Some(next) = mount_stack_member(ctx, state, env_, successor, size, rect, &device) {
            smart_stack::set_active(&mut state.persisted.smart_stacks, successor);
            state.widgets.push(next);
            break;
        }
        state
            .widget_notes
            .insert(successor.clone(), NOTE_LOAD_FAILED.to_string());
    }
    sync_telemetry_worker(state.worker, state.widgets);
    *state.last_telemetry_ts = 0;
    sync_all_widget_exclusions(state.widgets, env_.desktop_icons);
    persist_widget_positions(
        env_.layout_path,
        state.persisted,
        env_.monitor_fp,
        state.widgets,
        env_.monitors,
    );
    UnstackOutcome::Done
}

/// 右鍵「解散堆疊」：最上面的成員依序滑到附近的空位，最後一個留在原位。
/// 桌面上沒有空位時停下（已移出的保留），回傳 [`UnstackOutcome::NoRoom`]。
pub(super) fn dissolve_stack(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
    key: &str,
) -> UnstackOutcome {
    let Some(stack) = smart_stack::stack_index_of(&state.persisted.smart_stacks, key) else {
        return UnstackOutcome::NotStacked;
    };
    let stack_id = state.persisted.smart_stacks[stack].stack_id.clone();
    // 先確認每個要移出的成員都有空位：不夠時整個不做，不會拆到一半
    // 只為可用的成員找空位（安全模式暫停中的不會出現在桌面上）
    let available = available_instance_keys(state.registry, state.persisted);
    let members = state.persisted.smart_stacks[stack]
        .widget_ids
        .iter()
        .filter(|k| available.contains(k))
        .count();
    let Some(top) = state.widgets.iter().position(|w| {
        state.persisted.smart_stacks[stack]
            .widget_ids
            .iter()
            .any(|k| k == w.id())
    }) else {
        return UnstackOutcome::NotStacked;
    };
    let w = &state.widgets[top];
    let rect = w.glide.map_or_else(|| w.window.screen_rect(), |g| g.target);
    let mut occupied = occupied_rects(state.widgets, None);
    for _ in 1..members {
        let Some((_, slot)) = find_free_placement(
            env_.monitors,
            PlacementAnchor::Near { device: "", rect },
            w.size,
            &occupied,
            env_.desktop_icons,
        ) else {
            return UnstackOutcome::NoRoom;
        };
        occupied.push(slot);
    }
    // 每移出一個，接替者就出現在原位；堆疊剩一個時自動解散
    for _ in 0..smart_stack::MAX_STACK_MEMBERS {
        let Some(top) = state
            .persisted
            .smart_stacks
            .iter()
            .find(|s| s.stack_id == stack_id)
            .and_then(|s| {
                state
                    .widgets
                    .iter()
                    .find(|w| s.widget_ids.iter().any(|k| k == w.id()))
            })
            .map(|w| w.id().to_string())
        else {
            break;
        };
        match unstack_widget(ctx, state, env_, &top) {
            UnstackOutcome::Done => {}
            other => return other,
        }
    }
    // 剩下暫停中的成員也一併離開堆疊：之後恢復時各自單獨出現，不會以堆疊的形式回來
    state
        .persisted
        .smart_stacks
        .retain(|s| s.stack_id != stack_id);
    save_status::check_layout(persist::save_layout_debounced(
        env_.layout_path,
        state.persisted,
    ));
    UnstackOutcome::Done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor_at(x: i32) -> NoticeAnchor {
        NoticeAnchor {
            rect: RectI32::new(x, 0, 100, 100),
            device: String::new(),
            window: None,
        }
    }

    fn stacked(manager_position: Option<usize>) -> StackNotice {
        StackNotice::Done {
            snapshot: StackSnapshot {
                kind: StackOpKind::Stacked,
                members: Vec::new(),
                groups: Vec::new(),
                placements: Vec::new(),
                enabled_entry: None,
                desk: None,
                op_id: 7,
            },
            anchor: anchor_at(0),
            name: None,
            manager_position,
            takeover_failed: false,
        }
    }

    /// 不在堆疊中的卡片被移除、系統匣「重新排列」：和堆疊操作相同的提示與 60 秒復原。
    #[test]
    fn removing_a_card_and_rearranging_offer_the_same_undo() {
        let keys = ["a".to_string(), "b".to_string()];
        let place = |key: &str, col| WidgetPlacement {
            stem: key.to_string(),
            size: WidgetSize::Small2x2,
            monitor_device: "m".to_string(),
            grid_col: col,
            grid_row: 0,
        };
        let removed = smart_stack::snapshot_before(
            &StackOp::Remove("a".to_string()),
            &[],
            &keys,
            &|k: &str| Some(place(k, 3)),
        );
        let rearranged = smart_stack::snapshot_rearrange(
            DeskBefore {
                monitor_fp: "fp".to_string(),
                cards: vec![("a".into(), "m".into(), RectI32::new(0, 0, 10, 10))],
                placements: vec![place("a", 3)],
            },
            &[],
        );
        for (snapshot, name, message, label) in [
            (removed, Some("時鐘"), "已從桌面移除「時鐘」", "復原移除"),
            (rearranged, None, "已重新排列小工具", "復原重新排列"),
        ] {
            let mut ops = StackOps::default();
            ops.notify(StackNotice::Done {
                snapshot,
                anchor: anchor_at(0),
                name: name.map(str::to_string),
                manager_position: None,
                takeover_failed: false,
            });
            let last = ops.last_undo_entry(Instant::now()).expect("可以復原");
            assert_eq!(stack_ops::undo_label(last.kind), label);
            let notice = ops.take_notices().pop().expect("notice");
            let (content, _, payload, tip) =
                notice_content(notice, false, None).expect("桌面上的提示");
            assert_eq!(content.message, message);
            assert!(content.action.is_some() && !tip);
            assert_eq!(payload, Some(last.op_id));
            assert!(ops.take_undo(last.op_id, Instant::now()).is_ok());
        }
    }

    #[test]
    fn cards_go_back_even_when_their_stack_shows_another_member() {
        let stacks = [SmartStackGroup {
            stack_id: "s".into(),
            widget_ids: vec!["a".into(), "b".into()],
            active_index: 0,
            auto_rotate: true,
        }];
        let desk = DeskBefore {
            monitor_fp: "fp".into(),
            cards: vec![
                ("a".into(), "m".into(), RectI32::new(0, 0, 10, 10)),
                ("c".into(), "m".into(), RectI32::new(50, 0, 10, 10)),
            ],
            placements: Vec::new(),
        };
        let x = |key: &str| smart_stack::spot_of(&desk.cards, &stacks, key).map(|c| c.2.x);
        // 期間自動輪替到「b」：它回到「a」原本的位置
        assert_eq!((x("a"), x("b"), x("c")), (Some(0), Some(0), Some(50)));
        assert_eq!(x("new"), None, "重新排列後才出現的卡片");
        let members = smart_stack::snapshot_rearrange(desk.clone(), &stacks).members;
        assert_eq!(members, ["a", "b", "c"]);
    }

    #[test]
    fn notice_content_decides_what_the_desktop_shows() {
        // 第一次疊放附上說明；已顯示過就不附
        let first = notice_content(stacked(None), false, None);
        assert!(first.as_ref().is_some_and(|(c, _, id, tip)| *tip
            && *id == Some(7)
            && c.detail.as_deref() == Some(deskkit_common::ui_copy::TOAST_FIRST_STACK_TIP)));
        let again = notice_content(stacked(None), true, None);
        assert!(again.is_some_and(|(c, _, _, tip)| !tip && c.detail.is_none()));
        // 管理中心發起：桌面上不顯示
        assert!(notice_content(stacked(Some(0)), false, None).is_none());
        // 「無法復原」沒有卡片可依附：沿用上一則的位置，連上一則都沒有時不顯示
        assert!(notice_content(StackNotice::UndoStale(None), false, None).is_none());
        let reused = notice_content(StackNotice::UndoStale(None), false, Some(anchor_at(40)));
        assert!(
            reused
                .is_some_and(|(c, a, id, _)| a.rect.x == 40 && id.is_none() && c.action.is_none())
        );
        // 只有文字的提示（啟動器）：沒有復原、不附第一次的說明
        let info = notice_content(
            StackNotice::Info {
                message: "無法開啟「工作」".to_string(),
                detail: Some("找不到".to_string()),
                anchor: anchor_at(12),
            },
            false,
            None,
        );
        assert!(
            info.is_some_and(|(c, a, id, tip)| c.message == "無法開啟「工作」"
                && c.detail.as_deref() == Some("找不到")
                && c.action.is_none()
                && a.rect.x == 12
                && id.is_none()
                && !tip)
        );
    }

    #[test]
    fn parked_members_never_shadow_a_mounted_or_unstacked_instance() {
        use deskkit_desktop::SmartStackGroup;
        let stacks = vec![SmartStackGroup {
            stack_id: "stack-1".into(),
            widget_ids: vec!["a.b.c".into(), "a.b.d".into()],
            active_index: 0,
            auto_rotate: false,
        }];
        let all = |_: &str| true;
        let none = |_: &str| false;
        assert!(keep_parked(&stacks, "a.b.d", "a.b.c", &all, &none));
        // 已顯示在另一張卡片上：釋放（同一個實例鍵只能有一個活沙盒）
        assert!(!keep_parked(&stacks, "a.b.d", "a.b.c", &all, &all));
        // 堆疊解散後兩邊都不在堆疊中：釋放（以前 None == None 會被留下）
        assert!(!keep_parked(&[], "a.b.d", "a.b.c", &all, &none));
        // 停用或解除安裝：釋放
        assert!(!keep_parked(&stacks, "a.b.d", "a.b.c", &none, &none));
    }

    #[test]
    fn paused_hosts_never_spin_on_overdue_stack_deadlines() {
        let now = Instant::now();
        let overdue = now.checked_sub(Duration::from_secs(5)).unwrap_or(now);
        // 全螢幕等暫停中：到期的自動輪替不列入等待，主迴圈不會以 1 ms 空轉
        assert_eq!(earliest_wait_ms(true, [overdue].into_iter(), now), None);
        assert_eq!(earliest_wait_ms(false, [overdue].into_iter(), now), Some(1));
        assert_eq!(
            earliest_wait_ms(
                false,
                [now + Duration::from_secs(2), now + Duration::from_secs(9)].into_iter(),
                now
            ),
            Some(2000)
        );
        assert_eq!(earliest_wait_ms(false, std::iter::empty(), now), None);
    }

    #[test]
    fn the_auto_rotate_label_matches_the_interval() {
        let minutes = STACK_AUTO_ROTATE_INTERVAL.as_secs() / 60;
        assert!(
            deskkit_common::ui_copy::LABEL_AUTO_ROTATE_STACK
                .contains(&format!("每 {minutes} 分鐘"))
        );
    }

    #[test]
    fn rotation_staggers_stacks() {
        assert_eq!(stagger(0), Duration::ZERO);
        assert_eq!(stagger(2), Duration::from_secs(74));
    }

    #[test]
    fn dots_go_left_in_the_last_column_or_beside_another_stack() {
        let work = RectI32::new(0, 0, 1920, 1040);
        let card = RectI32::new(800, 100, 240, 240);
        assert_eq!(dot_side_for(card, work, 1.5, &[]), DotSide::Right);
        // 最右欄：右側不到一欄
        let last = RectI32::new(1920 - 260, 100, 240, 240);
        assert_eq!(dot_side_for(last, work, 1.5, &[]), DotSide::Left);
        // 右側 24 DIP（36 px）內有另一個堆疊
        let beside = RectI32::new(800 + 240 + 24, 100, 240, 240);
        assert_eq!(dot_side_for(card, work, 1.5, &[beside]), DotSide::Left);
        // 不同一排的堆疊不算
        let below = RectI32::new(800 + 240 + 24, 600, 240, 240);
        assert_eq!(dot_side_for(card, work, 1.5, &[below]), DotSide::Right);
        // 兩側都擠：留在右側
        let left_side = RectI32::new(800 - 240 - 24, 100, 240, 240);
        assert_eq!(
            dot_side_for(card, work, 1.5, &[beside, left_side]),
            DotSide::Right
        );
    }

    #[test]
    fn in_stack_note_names_the_position() {
        assert_eq!(
            in_stack_note(2, 3),
            "堆疊中第 2 個（共 3 個）· 在桌面上捲動或點圓點即可切換"
        );
    }
}
