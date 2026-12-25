//! 從小工具庫拖到桌面（`T3.1`）的宿主端：把管理中心的拖移事件交給桌面端的狀態機，並負責
//! 「放下 → 建立小工具（先不顯示）→ 分身滑到落點 → 顯示小工具 → 收掉分身」的交接。
//!
//! - 小工具由管理中心以與「加入」相同的 `LiveChange` 建立；這裡只補上落點
//!   （[`GalleryDrop::place_new_instance`]）與暫時不顯示（[`GalleryDrop::holds`]）。
//! - 每個影格呼叫 [`GalleryDrop::tick`]：鎖定畫面、套件被移除時取消，並推進滑移與交接期限。
//!   建立失敗（載入失敗、放不下、達上限）時立刻收掉分身。
//! - 對管理中心只回報目前狀態；拖移不在進行中，管理中心就會恢復不透明並放開滑鼠。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::time::Instant;

use deskkit_common::package::PackageRegistry;
use deskkit_common::widget_look::WidgetLook;
use deskkit_common::{CARD_SHADOW_OUTSET_DIP, ThemeMode, WidgetSize, WidgetToneConfig, package_of};
use deskkit_desktop::{
    CancelReason, DragCommand, DragEnv, DragEvent, DragItem, DropPreviewWindow, DropResult,
    DropState, GalleryDrag, GhostPicture, GhostWindow, GrabPoint, MonitorDescriptor,
    PersistedLayout, RectI32, WidgetPlacement, apply_window_command,
};
use deskkit_render::{
    ManagerDragCancel, ManagerDragInput, ManagerDragStart, ManagerDragView, ManagerThumbnailRequest,
};

use crate::ActiveWidget;

/// 分身圖片的更新間隔。
const PICTURE_INTERVAL_MS: u64 = 1_000;
/// 還沒有圖片（等第一筆讀數）時多久再問一次。
const PICTURE_RETRY_MS: u64 = 100;
/// 顯示小工具後，等系統合成器畫出它再收掉分身的時間。
const REVEAL_SETTLE_MS: u64 = 48;

const NOTE_NO_ROOM: &str = "這個螢幕沒有空位";
const NOTE_UNAVAILABLE: &str = "這個小工具目前無法使用，沒有加入桌面";
/// 螢幕組合在管理中心開啟後改變：小工具還沒有依新的組合重排，不能決定落點。
pub const NOTE_DISPLAY_CHANGED: &str = "螢幕設定剛改變，請重新開啟小工具庫再拖移";

/// 分身與落點框（測試時換成假的）。
pub trait DragLayer {
    /// 執行屬於視窗的指令（建立、移動、銷毀分身，顯示、收起落點框）。
    fn apply(&mut self, command: &DragCommand);
    /// 換上分身的圖片。
    fn set_picture(&mut self, picture: GhostPicture);
}

/// 真正的分身視窗與落點框。
pub struct WindowLayer<'a> {
    pub ghost: &'a mut Option<GhostWindow>,
    pub preview: Option<&'a mut DropPreviewWindow>,
}

impl DragLayer for WindowLayer<'_> {
    fn apply(&mut self, command: &DragCommand) {
        let _ = apply_window_command(command, self.ghost, self.preview.as_deref_mut());
    }

    fn set_picture(&mut self, picture: GhostPicture) {
        if let Some(ghost) = self.ghost.as_mut() {
            ghost.set_picture(picture);
        }
    }
}

/// 目前桌面的狀況。
#[derive(Debug, Clone, Copy)]
pub struct Surroundings<'a> {
    pub monitors: &'a [MonitorDescriptor],
    pub occupied: &'a [RectI32],
    pub desktop_icons: &'a [RectI32],
    pub reduce_motion: bool,
}

/// 被拖移的卡片放到桌面後的外觀。
#[derive(Debug, Clone)]
struct Look {
    package: String,
    shown: WidgetLook,
    size: WidgetSize,
    config: BTreeMap<String, String>,
    tone: WidgetToneConfig,
    font: Option<String>,
}

/// 分身需要的圖片。
#[derive(Debug, Clone, Copy)]
struct Picture {
    width: i32,
    dpi: u32,
    next_at_ms: u64,
    revision: Option<u64>,
}

/// 已放下、等待交接的小工具。
#[derive(Debug)]
struct Pending {
    result: DropResult,
    /// 新實例的鍵（`LiveChange` 建立時填入）
    key: Option<String>,
    /// 分身已到位，小工具可以顯示
    revealed: bool,
    /// 小工具顯示後，這個時間回報給狀態機
    report_at_ms: Option<u64>,
}

/// 從小工具庫拖到桌面的宿主端狀態。
#[derive(Debug, Default)]
pub struct GalleryDrop {
    machine: GalleryDrag,
    cancel_area: Option<RectI32>,
    look: Option<Look>,
    picture: Option<Picture>,
    pending: Option<Pending>,
    faded: bool,
    blocked: bool,
    /// 等待管理中心取走的一次性回報
    dropped: bool,
    notice: Option<String>,
    /// 可以顯示、尚未顯示的實例
    to_show: Vec<String>,
    /// 放開的時間；下一個影格才是滑移的起點
    released_at_ms: Option<u64>,
    /// 狀態機時間比實際時間慢多少：建立小工具佔用的時間不算進滑移
    clock_lag_ms: u64,
}

const fn cancel_reason(reason: ManagerDragCancel) -> CancelReason {
    match reason {
        ManagerDragCancel::Escape => CancelReason::Escape,
        ManagerDragCancel::CaptureLost => CancelReason::CaptureLost,
        ManagerDragCancel::RightClick => CancelReason::RightClick,
        ManagerDragCancel::DisplayChanged => CancelReason::DisplayChanged,
        ManagerDragCancel::Closed => CancelReason::ManagerClosed,
    }
}

impl GalleryDrop {
    /// 是否正在拖移（落點框由拖移控制，桌面影格不要收起它）。
    pub const fn is_dragging(&self) -> bool {
        self.machine.is_dragging()
    }

    /// 沒有拖移也沒有等待交接：不必推進。
    pub const fn is_idle(&self) -> bool {
        self.machine.is_idle() && self.pending.is_none()
    }

    /// 處理管理中心的事件並回報目前狀態。
    pub fn on_input(
        &mut self,
        input: ManagerDragInput,
        now_ms: u64,
        around: &Surroundings<'_>,
        layer: &mut dyn DragLayer,
    ) -> ManagerDragView {
        let event = match input {
            ManagerDragInput::Start(start) => Some(self.start(*start)),
            ManagerDragInput::Move { cursor } => Some(DragEvent::Move { cursor }),
            ManagerDragInput::Release { cursor } => {
                self.released_at_ms = Some(now_ms);
                Some(DragEvent::Release {
                    cursor,
                    now_ms: self.machine_time(now_ms),
                })
            }
            ManagerDragInput::Cancel(reason) => Some(DragEvent::Cancel(cancel_reason(reason))),
            ManagerDragInput::Poll => None,
        };
        if let Some(event) = event {
            self.send(event, now_ms, around, layer);
        }
        self.view(around.reduce_motion)
    }

    fn start(&mut self, start: ManagerDragStart) -> DragEvent {
        self.cancel_area = start
            .cancel_area
            .map(|(x, y, width, height)| RectI32::new(x, y, width, height));
        let item = DragItem {
            package_id: start.package.clone(),
            mode: start.look.mode.clone(),
            size: start.size,
        };
        self.look = Some(Look {
            package: start.package,
            shown: start.look,
            size: start.size,
            config: start.config_values,
            tone: start.tone,
            font: start.font_family,
        });
        DragEvent::Start {
            item,
            grab: GrabPoint {
                fx: start.grab.0,
                fy: start.grab.1,
            },
            cursor: start.cursor,
        }
    }

    const fn machine_time(&self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.clock_lag_ms)
    }

    fn view(&mut self, reduce_motion: bool) -> ManagerDragView {
        let active = self.machine.is_dragging();
        ManagerDragView {
            active,
            faded: active && self.faded,
            animate: !reduce_motion,
            blocked: active && self.blocked,
            dropped: std::mem::take(&mut self.dropped),
            notice: self.notice.take(),
        }
    }

    fn send(
        &mut self,
        event: DragEvent,
        now_ms: u64,
        around: &Surroundings<'_>,
        layer: &mut dyn DragLayer,
    ) {
        let env = DragEnv {
            monitors: around.monitors,
            occupied: around.occupied,
            desktop_icons: around.desktop_icons,
            manager_rect: self.cancel_area,
            reduce_motion: around.reduce_motion,
        };
        for command in self.machine.handle(event, &env) {
            layer.apply(&command);
            match command {
                DragCommand::RequestPicture { width, dpi, .. } => {
                    self.picture = Some(Picture {
                        width,
                        dpi,
                        next_at_ms: now_ms,
                        revision: None,
                    });
                }
                DragCommand::SetManagerFaded { faded, .. } => self.faded = faded,
                DragCommand::SetDropState(state) => self.blocked = state == DropState::Blocked,
                DragCommand::Dropped(result) => {
                    self.dropped = true;
                    self.pending = Some(Pending {
                        result,
                        key: None,
                        revealed: false,
                        report_at_ms: None,
                    });
                }
                DragCommand::RevealWidget { drag_id } => self.reveal(drag_id),
                DragCommand::DestroyGhost => {
                    self.picture = None;
                    // 分身已收掉而小工具也可以顯示：交接結束
                    self.pending.take_if(|p| p.revealed);
                }
                DragCommand::Cancelled(reason) => {
                    self.notice = match reason {
                        CancelReason::NoRoom => Some(NOTE_NO_ROOM.to_string()),
                        CancelReason::Unavailable => Some(NOTE_UNAVAILABLE.to_string()),
                        _ => None,
                    };
                }
                DragCommand::CreateGhost { .. }
                | DragCommand::MoveGhost { .. }
                | DragCommand::ShowPreview { .. }
                | DragCommand::HidePreview => {}
            }
        }
    }

    fn reveal(&mut self, drag_id: u64) {
        if let Some(pending) = self
            .pending
            .as_mut()
            .filter(|p| p.result.drag_id == drag_id && !p.revealed)
        {
            pending.revealed = true;
            self.to_show.extend(pending.key.clone());
        }
    }

    /// 每個影格推進一次。`usable` 為拖移中的套件目前能不能用，`present` 為實例是否已在桌面上，
    /// `suspended` 為鎖定或睡眠。回傳是否需要逐影格繼續。
    pub fn tick(
        &mut self,
        now_ms: u64,
        around: &Surroundings<'_>,
        layer: &mut dyn DragLayer,
        suspended: bool,
        usable: &dyn Fn(&str, WidgetSize) -> bool,
        present: &dyn Fn(&str) -> bool,
    ) -> bool {
        if let Some(released) = self.released_at_ms.take() {
            // 放開後同步建立小工具可能花上百毫秒：滑移從這個影格開始算
            self.clock_lag_ms += now_ms.saturating_sub(released);
        }
        let lost = self.is_dragging()
            && self
                .look
                .as_ref()
                .is_some_and(|look| !usable(&look.package, look.size));
        if suspended {
            self.send(
                DragEvent::Cancel(CancelReason::SessionLocked),
                now_ms,
                around,
                layer,
            );
        } else if lost {
            self.send(
                DragEvent::Cancel(CancelReason::Unavailable),
                now_ms,
                around,
                layer,
            );
        }
        if let Some(pending) = &self.pending {
            let drag_id = pending.result.drag_id;
            if !pending.key.as_deref().is_some_and(present) {
                // 沒有建立成功（載入失敗、放不下、達上限），或交接期間被移除
                self.pending = None;
                self.send(DragEvent::WidgetFailed { drag_id }, now_ms, around, layer);
            } else if pending.report_at_ms.is_some_and(|at| now_ms >= at) {
                self.send(DragEvent::WidgetVisible { drag_id }, now_ms, around, layer);
            }
        }
        self.send(
            DragEvent::Tick {
                now_ms: self.machine_time(now_ms),
            },
            now_ms,
            around,
            layer,
        );
        if let Some(pending) = self.pending.as_mut().filter(|p| p.revealed) {
            pending
                .report_at_ms
                .get_or_insert(now_ms.saturating_add(REVEAL_SETTLE_MS));
        }
        self.machine.wants_frames() || self.pending.is_some()
    }

    /// 管理中心已關閉：取消拖移，或讓放下的小工具立即顯示。
    pub fn finish(&mut self, now_ms: u64, around: &Surroundings<'_>, layer: &mut dyn DragLayer) {
        self.send(
            DragEvent::Cancel(CancelReason::ManagerClosed),
            now_ms,
            around,
            layer,
        );
        self.pending = None;
        self.dropped = false;
        self.notice = None;
    }

    /// `LiveChange` 把放下的小工具加進 `persisted` 之後：記下它的鍵，並把放開的位置與尺寸寫進目前
    /// 螢幕組合的佈局。沿用保留的小工具時，取代它以前的位置。
    pub fn place_new_instance(
        &mut self,
        persisted: &mut PersistedLayout,
        previously: &[String],
        monitor_fp: &str,
    ) {
        let Some(placement) = self.bind_new_instance(&persisted.enabled_widgets, previously) else {
            return;
        };
        persisted.dormant_placements.remove(&placement.stem);
        persisted
            .widget_sizes
            .insert(placement.stem.clone(), placement.size);
        let saved = persisted
            .monitor_layouts
            .entry(monitor_fp.to_string())
            .or_default();
        saved.retain(|p| p.stem != placement.stem);
        saved.push(placement);
    }

    /// 找出剛加入的實例的鍵，回傳它在桌面上的位置。
    fn bind_new_instance(
        &mut self,
        enabled: &[String],
        previously: &[String],
    ) -> Option<WidgetPlacement> {
        let pending = self.pending.as_mut().filter(|p| p.key.is_none())?;
        let result = &pending.result;
        let key = enabled
            .iter()
            .rev()
            .find(|k| !previously.contains(k) && package_of(k) == result.item.package_id)?
            .clone();
        let placement = WidgetPlacement {
            stem: key.clone(),
            size: result.item.size,
            monitor_device: result.monitor_device.clone(),
            grid_col: result.cell.0,
            grid_row: result.cell.1,
        };
        pending.key = Some(key);
        Some(placement)
    }

    /// 正等分身到位、先不要顯示的實例。
    pub fn held(&self) -> Option<&str> {
        self.pending
            .as_ref()
            .filter(|p| !p.revealed)
            .and_then(|p| p.key.as_deref())
    }

    /// 這個實例正等分身到位，先不要顯示。
    pub fn holds(&self, key: &str) -> bool {
        self.held() == Some(key)
    }

    /// 剛放下的實例與它應在的矩形（貼齊工作區邊緣時不一定正好在網格點上）。
    pub fn landing(&self) -> Option<(&str, &str, RectI32)> {
        let pending = self.pending.as_ref()?;
        Some((
            pending.key.as_deref()?,
            pending.result.monitor_device.as_str(),
            pending.result.rect,
        ))
    }

    /// 取出現在可以顯示的實例。
    pub fn take_to_show(&mut self) -> Vec<String> {
        std::mem::take(&mut self.to_show)
    }

    /// 分身需要新圖片時回傳要求；完成後交給 [`Self::picture_ready`]。
    pub fn picture_due(&self, now_ms: u64, theme: ThemeMode) -> Option<ManagerThumbnailRequest> {
        let picture = self.picture.filter(|p| now_ms >= p.next_at_ms)?;
        let look = self.look.as_ref()?;
        #[allow(clippy::cast_precision_loss)] // DPI 遠小於 f32 的精確整數範圍
        let pixels_per_dip = picture.dpi as f32 / 96.0;
        Some(ManagerThumbnailRequest {
            widget_id: look.package.clone(),
            size: look.size,
            theme,
            high_contrast: None,
            tone: look.tone,
            font_family: look.font.clone(),
            pixels_per_dip,
            outset_dip: CARD_SHADOW_OUTSET_DIP,
            config_values: look.config.clone(),
            shown: look.shown.clone(),
            // 這張圖會畫在桌面上：不用示意內容
            allow_sample: false,
            known_revision: picture.revision,
            unchanged: false,
            result: None,
            may_defer: false,
            deferred: false,
            preparing: false,
            pending: false,
            on_gpu: false,
        })
    }

    /// 收到圖片：換到分身上，並排定下一次更新。失敗時分身維持原樣，稍後再試。
    pub fn picture_ready(
        &mut self,
        request: ManagerThumbnailRequest,
        now_ms: u64,
        layer: &mut dyn DragLayer,
    ) {
        let Some(picture) = self.picture.as_mut() else {
            return;
        };
        picture.next_at_ms = now_ms
            + if request.pending {
                PICTURE_RETRY_MS
            } else {
                PICTURE_INTERVAL_MS
            };
        let Some(Ok(image)) = request.result else {
            return;
        };
        let (Ok(width), Ok(height)) = (
            i32::try_from(image.width_px),
            i32::try_from(image.height_px),
        ) else {
            return;
        };
        // 圖片含四周等寬的陰影外擴：扣掉卡片本體就是兩側的外擴
        let outset = ((width - picture.width) / 2).max(0);
        if let Some(ghost) = GhostPicture::new(width, height, outset, image.bgra_pixels) {
            picture.revision = Some(image.revision).filter(|r| *r != 0);
            layer.set_picture(ghost);
        }
    }
}

/// 拖移用的單調時間（毫秒）：系統時間被調整時，滑移與期限不受影響。
pub fn clock_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// 套件目前能不能以這個尺寸放到桌面。
pub fn package_usable(registry: &PackageRegistry, package: &str, size: WidgetSize) -> bool {
    registry
        .get(package)
        .is_some_and(|pkg| pkg.manifest.widget.sizes.contains(&size))
}

/// 剛建立的小工具移到分身的確切落點（網格換算可能差幾個像素；與其他小工具重疊時保留原位）。
pub fn place_landed_widget(drop: &GalleryDrop, widgets: &mut [ActiveWidget]) {
    let Some((key, device, rect)) = drop.landing() else {
        return;
    };
    let Some(idx) = widgets.iter().position(|w| w.id() == key) else {
        return;
    };
    let free = crate::occupied_rects(widgets, Some(idx))
        .iter()
        .all(|other| !other.intersects(rect));
    let widget = &mut widgets[idx];
    let now = widget.window.screen_rect();
    if now != rect
        && free
        && widget.monitor_device == device
        && (now.width, now.height) == (rect.width, rect.height)
    {
        widget.window.move_to(rect);
        widget.home = rect;
        widget.glide = None;
    }
}

/// 顯示分身已到位的小工具（全部隱藏時不顯示）。
pub fn show_revealed(drop: &mut GalleryDrop, widgets: &[ActiveWidget], hidden_all: bool) {
    let keys = drop.take_to_show();
    if hidden_all {
        return;
    }
    for widget in widgets.iter().filter(|w| keys.iter().any(|k| k == w.id())) {
        widget.window.show_no_activate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::{RemovedInstance, ReservedKeys, tests as instance_tests};
    use deskkit_desktop::MonitorId;
    use deskkit_render::ManagerThumbnail;

    const PACKAGE: &str = instance_tests::PACKAGE;
    const MANAGER: (i32, i32, i32, i32) = (1000, 100, 600, 500);
    /// 桌面空白處
    const DESKTOP: (i32, i32) = (400, 400);

    /// 假的視窗層：只記錄分身與落點框是否存在。
    #[derive(Default)]
    struct FakeLayer {
        ghost: Option<RectI32>,
        preview: bool,
        pictures: usize,
    }

    impl DragLayer for FakeLayer {
        fn apply(&mut self, command: &DragCommand) {
            match command {
                DragCommand::CreateGhost { rect } | DragCommand::MoveGhost { rect } => {
                    self.ghost = Some(*rect);
                }
                DragCommand::DestroyGhost => self.ghost = None,
                DragCommand::ShowPreview { .. } => self.preview = true,
                DragCommand::HidePreview => self.preview = false,
                _ => {}
            }
        }

        fn set_picture(&mut self, _: GhostPicture) {
            self.pictures += 1;
        }
    }

    /// 測試用的宿主：目前時間、桌面狀況與已建立的小工具。
    struct Desk {
        drop: GalleryDrop,
        layer: FakeLayer,
        monitors: Vec<MonitorDescriptor>,
        occupied: Vec<RectI32>,
        reduce_motion: bool,
        installed: bool,
        locked: bool,
        widgets: Vec<String>,
        shown: Vec<String>,
        now: u64,
    }

    impl Desk {
        fn new() -> Self {
            let area = RectI32::new(0, 0, 1920, 1080);
            Self {
                drop: GalleryDrop::default(),
                layer: FakeLayer::default(),
                monitors: vec![MonitorDescriptor {
                    id: MonitorId(1),
                    device_name: "D1".to_string(),
                    hardware_id: "HW1".to_string(),
                    is_primary: true,
                    bounds: area,
                    work_area: area,
                    dpi: 96,
                    dpi_scale: 1.0,
                }],
                occupied: Vec::new(),
                reduce_motion: false,
                installed: true,
                locked: false,
                widgets: Vec::new(),
                shown: Vec::new(),
                now: 10_000,
            }
        }

        fn input(&mut self, input: ManagerDragInput) -> ManagerDragView {
            let around = Surroundings {
                monitors: &self.monitors,
                occupied: &self.occupied,
                desktop_icons: &[],
                reduce_motion: self.reduce_motion,
            };
            let view = self
                .drop
                .on_input(input, self.now, &around, &mut self.layer);
            self.shown.extend(self.drop.take_to_show());
            view
        }

        fn tick(&mut self, advance_ms: u64) -> bool {
            self.now += advance_ms;
            let around = Surroundings {
                monitors: &self.monitors,
                occupied: &self.occupied,
                desktop_icons: &[],
                reduce_motion: self.reduce_motion,
            };
            let (installed, widgets) = (self.installed, self.widgets.clone());
            let busy = self.drop.tick(
                self.now,
                &around,
                &mut self.layer,
                self.locked,
                &|_, _| installed,
                &|key| widgets.iter().any(|w| w == key),
            );
            self.shown.extend(self.drop.take_to_show());
            busy
        }

        fn start(&mut self) -> ManagerDragView {
            self.input(ManagerDragInput::Start(Box::new(ManagerDragStart {
                package: PACKAGE.to_string(),
                look: WidgetLook::of_mode(Some("memory")),
                size: WidgetSize::Small2x2,
                config_values: BTreeMap::new(),
                tone: WidgetToneConfig::default(),
                font_family: None,
                grab: (0.5, 0.5),
                cursor: (1300, 300),
                cancel_area: Some(MANAGER),
            })))
        }

        /// 拖到桌面放開，並模擬 `LiveChange` 建立 `key`。
        fn drop_on_desktop(&mut self, key: &str) -> WidgetPlacement {
            self.start();
            self.input(ManagerDragInput::Move { cursor: DESKTOP });
            let view = self.input(ManagerDragInput::Release { cursor: DESKTOP });
            assert!(view.dropped && !view.active && !view.faded);
            let placement = self
                .drop
                .bind_new_instance(&[PACKAGE.to_string(), key.to_string()], &old_keys(key))
                .expect("the new instance is recognised");
            self.widgets.push(key.to_string());
            placement
        }

        /// 不論怎麼結束：沒有分身、沒有落點框、不淡出、不需要影格。
        fn assert_clean(&mut self, name: &str) {
            assert_eq!(self.layer.ghost, None, "{name}");
            assert!(!self.layer.preview, "{name}");
            assert!(self.drop.is_idle(), "{name}");
            let view = self.input(ManagerDragInput::Poll);
            assert!(!view.active && !view.faded && !view.blocked, "{name}");
        }
    }

    /// 建立 `key` 之前的啟用清單。
    fn old_keys(key: &str) -> Vec<String> {
        if key == PACKAGE {
            Vec::new()
        } else {
            vec![PACKAGE.to_string()]
        }
    }

    #[test]
    fn a_drop_hands_over_from_the_ghost_to_the_new_widget() {
        let key = format!("{PACKAGE}#2");
        let mut desk = Desk::new();
        let view = desk.start();
        assert!(view.active && !view.faded, "還在管理中心上");
        let view = desk.input(ManagerDragInput::Move { cursor: DESKTOP });
        assert!(view.active && view.faded && view.animate && desk.layer.preview);
        let view = desk.input(ManagerDragInput::Release { cursor: DESKTOP });
        assert!(view.dropped);
        let placement = desk
            .drop
            .bind_new_instance(&[PACKAGE.to_string(), key.clone()], &old_keys(&key))
            .expect("bound");
        assert_eq!(
            (placement.stem.as_str(), placement.size),
            (key.as_str(), WidgetSize::Small2x2)
        );
        assert_eq!(placement.monitor_device, "D1");
        desk.widgets.push(key.clone());
        assert!(desk.drop.holds(&key));
        // 建立花了 400 ms：滑移仍從下一個影格開始，不會直接跳到終點
        assert!(desk.tick(400));
        let first = desk.layer.ghost;
        assert!(desk.tick(100));
        assert_ne!(desk.layer.ghost, first);
        assert_eq!(desk.shown, Vec::<String>::new());
        // 到位：先顯示小工具，稍後才收掉分身
        assert!(desk.tick(150));
        assert_eq!(desk.shown, vec![key.clone()]);
        assert!(!desk.drop.holds(&key));
        assert_eq!(
            desk.layer.ghost,
            desk.drop.landing().map(|(_, _, rect)| rect)
        );
        assert!(!desk.tick(REVEAL_SETTLE_MS));
        desk.assert_clean("handover");
        assert_eq!(desk.shown, vec![key]);
    }

    /// 拖到桌面時沿用保留的小工具（連同設定）：放在放開的位置、用拖移的尺寸，不回到以前的位置；
    /// 移除後「復原」也回到放開的位置。
    #[test]
    fn a_retained_instance_lands_where_it_was_dropped_and_undo_returns_it_there() {
        // 整併後保留的額外實例，以及停用中的第一個實例
        let (first, second, third) = (
            PACKAGE.to_string(),
            format!("{PACKAGE}#2"),
            format!("{PACKAGE}#3"),
        );
        retained_drop("drop-extra", &third, &first);
        retained_drop("drop-first", &first, &second);
    }

    /// `key` 停用但保留著設定，`other` 在桌面上：把同一種小工具拖到桌面。
    fn retained_drop(tag: &str, key: &str, other: &str) {
        let (root, registry, paths) = instance_tests::fixture(tag);
        let key = key.to_string();
        instance_tests::write_config(&paths, &key, "[values]\nmode = \"memory\"\n");
        let old = WidgetPlacement {
            stem: key.clone(),
            size: WidgetSize::Medium4x2,
            monitor_device: "D1".to_string(),
            grid_col: 0,
            grid_row: 0,
        };
        let mut persisted = PersistedLayout {
            enabled_widgets: vec![other.to_string()],
            retained_instances: vec![key.clone()],
            widget_sizes: [(key.clone(), WidgetSize::Medium4x2)].into(),
            monitor_layouts: [("fp".to_string(), vec![old.clone()])].into(),
            dormant_placements: [(key.clone(), old.clone())].into(),
            ..PersistedLayout::default()
        };
        let mut desk = Desk::new();
        desk.start();
        desk.input(ManagerDragInput::Move { cursor: DESKTOP });
        desk.input(ManagerDragInput::Release { cursor: DESKTOP });
        let before = persisted.enabled_widgets.clone();
        let mut host = instance_tests::adder(&registry, &paths, &[other]);
        host.reserved = ReservedKeys::collect(&before, &persisted.retained_instances, &paths);
        let added = host.add(&mut persisted, &instance_tests::request("memory"));
        assert_eq!(added.as_deref(), Some(key.as_str()));
        desk.drop.place_new_instance(&mut persisted, &before, "fp");
        assert_eq!(desk.drop.held(), Some(key.as_str()));
        assert_eq!(persisted.widget_sizes[&key], WidgetSize::Small2x2);
        assert!(persisted.dormant_placements.is_empty());
        let dropped = persisted.monitor_layouts["fp"].clone();
        assert_eq!(dropped.len(), 1);
        assert_eq!(
            (&dropped[0].stem, dropped[0].size),
            (&key, WidgetSize::Small2x2)
        );
        assert_ne!((dropped[0].grid_col, dropped[0].grid_row), (0, 0));

        // 還在滑移時就移除：分身收掉；復原後照常顯示在放開的位置
        let before = persisted.enabled_widgets.clone();
        persisted.enabled_widgets.retain(|k| *k != key);
        let undo = RemovedInstance::find(&before, &persisted, &[], "fp").expect("removed");
        persisted.monitor_layouts.clear();
        assert!(!desk.tick(8));
        desk.assert_clean("removed while gliding");
        undo.restore(&mut persisted, "fp");
        assert_eq!(persisted.enabled_widgets, before);
        assert_eq!(persisted.monitor_layouts["fp"], dropped);
        assert_eq!(desk.drop.held(), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_first_instance_is_bound_by_its_package_id() {
        let mut desk = Desk::new();
        let placement = desk.drop_on_desktop(PACKAGE);
        assert_eq!(placement.stem, PACKAGE);
        // 沒有新增任何東西的變更不會再綁一次
        assert_eq!(
            desk.drop.bind_new_instance(&[PACKAGE.to_string()], &[]),
            None
        );
    }

    #[test]
    fn reduce_motion_shows_the_widget_without_a_glide() {
        let key = format!("{PACKAGE}#2");
        let mut desk = Desk::new();
        desk.reduce_motion = true;
        desk.drop_on_desktop(&key);
        // 已經到位：建立時就照常顯示
        assert!(!desk.drop.holds(&key));
        assert!(desk.tick(8));
        assert!(!desk.tick(REVEAL_SETTLE_MS));
        desk.assert_clean("reduce motion");
    }

    #[test]
    fn a_widget_that_was_not_created_removes_the_ghost() {
        // 沒有新實例（達上限、套件已移除）
        let mut desk = Desk::new();
        desk.start();
        desk.input(ManagerDragInput::Move { cursor: DESKTOP });
        assert!(
            desk.input(ManagerDragInput::Release { cursor: DESKTOP })
                .dropped
        );
        assert!(!desk.tick(8));
        desk.assert_clean("not created");
        // 有新實例但載入失敗，沒有出現在桌面上
        let mut desk = Desk::new();
        desk.drop_on_desktop(&format!("{PACKAGE}#2"));
        desk.widgets.clear();
        assert!(!desk.tick(8));
        desk.assert_clean("load failed");
        assert_eq!(desk.shown, Vec::<String>::new());
    }

    #[test]
    fn everything_that_interrupts_a_drag_cleans_up() {
        type Interrupt = fn(&mut Desk);
        let cases: [(&str, Interrupt, Option<&str>); 6] = [
            (
                "escape",
                |d| {
                    d.input(ManagerDragInput::Cancel(ManagerDragCancel::Escape));
                },
                None,
            ),
            (
                "session locked",
                |d| {
                    d.locked = true;
                    d.tick(8);
                },
                None,
            ),
            (
                "package removed",
                |d| {
                    d.installed = false;
                    d.tick(8);
                },
                Some(NOTE_UNAVAILABLE),
            ),
            (
                "no monitor left",
                |d| {
                    d.monitors.clear();
                    d.tick(8);
                },
                None,
            ),
            (
                "back on the manager",
                |d| {
                    d.input(ManagerDragInput::Move {
                        cursor: (1300, 300),
                    });
                    d.input(ManagerDragInput::Release {
                        cursor: (1300, 300),
                    });
                },
                None,
            ),
            (
                "manager closed",
                |d| {
                    let around = Surroundings {
                        monitors: &d.monitors,
                        occupied: &[],
                        desktop_icons: &[],
                        reduce_motion: false,
                    };
                    d.drop.finish(d.now, &around, &mut d.layer);
                },
                None,
            ),
        ];
        for (name, interrupt, notice) in cases {
            let mut desk = Desk::new();
            desk.start();
            let view = desk.input(ManagerDragInput::Move { cursor: DESKTOP });
            assert!(view.faded && desk.layer.ghost.is_some(), "{name}");
            interrupt(&mut desk);
            assert_eq!(desk.drop.notice.as_deref(), notice, "{name}");
            assert!(!desk.drop.dropped, "{name}");
            desk.assert_clean(name);
        }
    }

    #[test]
    fn a_dropped_widget_is_shown_when_the_handover_is_cut_short() {
        let key = format!("{PACKAGE}#2");
        for name in ["closed", "locked", "another drag"] {
            let mut desk = Desk::new();
            desk.drop_on_desktop(&key);
            desk.tick(8);
            assert_eq!(desk.shown, Vec::<String>::new(), "{name}");
            match name {
                "closed" => {
                    let around = Surroundings {
                        monitors: &desk.monitors,
                        occupied: &[],
                        desktop_icons: &[],
                        reduce_motion: false,
                    };
                    desk.drop.finish(desk.now, &around, &mut desk.layer);
                    desk.shown.extend(desk.drop.take_to_show());
                }
                "locked" => {
                    desk.locked = true;
                    desk.tick(8);
                }
                _ => {
                    assert!(desk.start().active);
                    desk.input(ManagerDragInput::Cancel(ManagerDragCancel::Escape));
                }
            }
            assert_eq!(desk.shown, vec![key.clone()], "{name}");
            desk.assert_clean(name);
        }
    }

    #[test]
    fn a_full_monitor_blocks_the_drop_and_says_why() {
        let mut desk = Desk::new();
        desk.occupied = vec![RectI32::new(0, 0, 1920, 1080)];
        desk.start();
        let view = desk.input(ManagerDragInput::Move { cursor: DESKTOP });
        assert!(view.active && view.blocked);
        let view = desk.input(ManagerDragInput::Release { cursor: DESKTOP });
        assert!(!view.active && !view.dropped);
        assert_eq!(view.notice.as_deref(), Some(NOTE_NO_ROOM));
        desk.assert_clean("full");
    }

    #[test]
    fn the_ghost_picture_is_one_to_one_and_refreshes_every_second() {
        let picture = |revision: u64| ManagerThumbnail {
            width_px: 4,
            height_px: 4,
            bgra_pixels: vec![0; 64],
            image: None,
            outset_dip: CARD_SHADOW_OUTSET_DIP,
            revision,
            sample: false,
        };
        let mut desk = Desk::new();
        assert!(desk.drop.picture_due(desk.now, ThemeMode::Dark).is_none());
        desk.start();
        let mut request = desk
            .drop
            .picture_due(desk.now, ThemeMode::Light)
            .expect("the first picture is due at once");
        assert!(!request.allow_sample, "示意內容不出現在桌面上");
        assert!((request.pixels_per_dip - 1.0).abs() < f32::EPSILON);
        assert_eq!(request.theme, ThemeMode::Light);
        assert_eq!(request.known_revision, None);
        // 還在等第一筆讀數：很快再問
        request.pending = true;
        desk.drop.picture_ready(request, desk.now, &mut desk.layer);
        assert!(
            desk.drop
                .picture_due(desk.now + 50, ThemeMode::Light)
                .is_none()
        );
        let mut request = desk
            .drop
            .picture_due(desk.now + PICTURE_RETRY_MS, ThemeMode::Light)
            .expect("retry");
        request.result = Some(Ok(picture(7)));
        desk.drop.picture_ready(request, desk.now, &mut desk.layer);
        assert_eq!(desk.layer.pictures, 1);
        assert!(
            desk.drop
                .picture_due(desk.now + 900, ThemeMode::Light)
                .is_none()
        );
        let mut request = desk
            .drop
            .picture_due(desk.now + PICTURE_INTERVAL_MS, ThemeMode::Light)
            .expect("refresh");
        assert_eq!(request.known_revision, Some(7));
        // 內容沒變：不換圖
        request.unchanged = true;
        desk.drop.picture_ready(request, desk.now, &mut desk.layer);
        assert_eq!(desk.layer.pictures, 1);
        // 換到 150% 的螢幕：立即要一張新密度的圖，不沿用舊版次
        desk.monitors[0].dpi = 144;
        desk.monitors[0].dpi_scale = 1.5;
        desk.tick(8);
        let request = desk
            .drop
            .picture_due(desk.now, ThemeMode::Light)
            .expect("new density");
        assert!(request.pixels_per_dip > 1.0);
        assert_eq!(request.known_revision, None);
    }
}
