//! 展示架：把卡片拖到桌面（`T3.1`，管理中心這一側）。
//!
//! 管理中心持有滑鼠擷取，把游標、放開與取消轉成 [`ManagerHostEvent::GalleryDrag`] 交給宿主；分身、
//! 落點與放下後的交接都由宿主負責。宿主每次回報「目前狀態」（[`ManagerDragView`]），不是「變化」：
//! 只要拖移不再進行（包含宿主沒有處理這個事件），淡出、游標與滑鼠擷取一定恢復。
//!
//! 按住沒有超過門檻就放開，仍是原本的點擊。

#![allow(unsafe_code)] // 游標、滑鼠擷取與視窗位置查詢，以及 Direct2D 繪圖邊界

use std::collections::BTreeMap;
use std::time::Instant;

use deskkit_common::widget_look::WidgetLook;
use deskkit_common::{WidgetSize, WidgetToneConfig};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1DeviceContext;
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, ReleaseCapture, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, IDC_ARROW, IDC_NO, IsZoomed, LoadCursorW, SetCursor,
};

use super::colors::ManagerColors;
use super::{
    HitId, ManagerHostEvent, ManagerUiState, Presenter, SIDEBAR_WIDTH_DIP, WindowRuntime,
    draw_ui_text, gallery, solid,
};
use crate::RenderError;

/// 按住後移動超過這個距離才算拖移（DIP；與桌面端的 `DRAG_THRESHOLD_DIP` 相同）。
const DRAG_THRESHOLD_DIP: f32 = 6.0;
/// 拖移中管理中心淡到這個不透明度（與桌面端的 `MANAGER_DRAG_OPACITY` 相同）。
const DRAG_OPACITY: f32 = 0.30;
/// 視窗蓋住工作區超過這個比例時，桌面幾乎沒有露出來：只留側邊欄當取消區。
const COVERS_MOST: f64 = 0.70;
/// 側邊欄取消區的文字。
const CANCEL_LABEL: &str = "拖回這裡取消";

/// 拖移取消的原因（管理中心察覺到的）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerDragCancel {
    /// 按下 Esc
    Escape,
    /// 失去滑鼠擷取或視窗離開前景
    CaptureLost,
    /// 拖移中按下右鍵
    RightClick,
    /// 螢幕、縮放比或管理中心視窗的位置大小改變
    DisplayChanged,
    /// 管理中心關閉
    Closed,
}

/// 管理中心告訴宿主的拖移事件。座標一律為螢幕實體像素。
#[derive(Debug, Clone, PartialEq)]
pub enum ManagerDragInput {
    /// 開始拖移一張卡片
    Start(Box<ManagerDragStart>),
    /// 游標移動
    Move {
        /// 游標位置
        cursor: (i32, i32),
    },
    /// 放開左鍵
    Release {
        /// 游標位置
        cursor: (i32, i32),
    },
    /// 取消
    Cancel(ManagerDragCancel),
    /// 每個影格詢問目前狀態（宿主可能自行結束拖移，例如鎖定畫面或套件被移除）
    Poll,
}

/// 被拖移的卡片與起始位置。外觀已換算成「放到桌面後」的樣子。
#[derive(Debug, Clone, PartialEq)]
pub struct ManagerDragStart {
    /// 套件 ID
    pub package: String,
    /// 模式與樣式（沒有指定的使用套件預設）
    pub look: WidgetLook,
    /// 卡片尺寸
    pub size: WidgetSize,
    /// 放下後會使用的設定值（已套用 `look`）
    pub config_values: BTreeMap<String, String>,
    /// 放下後會使用的色調
    pub tone: WidgetToneConfig,
    /// 放下後會使用的字族（`None` 為系統預設）
    pub font_family: Option<String>,
    /// 按下的位置在卡片上的比例（`0.0..=1.0`）
    pub grab: (f32, f32),
    /// 游標位置
    pub cursor: (i32, i32),
    /// 放開等於取消的範圍 `(left, top, width, height)`
    pub cancel_area: Option<(i32, i32, i32, i32)>,
}

/// 宿主回報的目前狀態。預設值（沒有進行中的拖移）會恢復管理中心。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // 彼此獨立的狀態旗標
pub struct ManagerDragView {
    /// 拖移是否仍在進行
    pub active: bool,
    /// 管理中心是否應淡出
    pub faded: bool,
    /// 淡入淡出是否播放動畫（減少動態時為 `false`）
    pub animate: bool,
    /// 目前位置不能放下（顯示禁止游標）
    pub blocked: bool,
    /// 剛剛放下：管理中心接著以與「加入」相同的方式建立小工具
    pub dropped: bool,
    /// 要顯示在狀態列的說明（只出現一次）
    pub notice: Option<String>,
}

/// 拖移中管理中心的呈現方式（`ui` 只需要知道這個）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum DragHint {
    /// 沒有拖移
    #[default]
    None,
    /// 整個視窗都是取消區
    Whole {
        /// 目前是否淡出
        faded: bool,
    },
    /// 只有側邊欄是取消區：側邊欄顯示「拖回這裡取消」
    Sidebar {
        /// 目前是否淡出
        faded: bool,
    },
}

impl DragHint {
    /// 是否淡出（原生輸入欄不會跟著合成層變淡，此時改由 Direct2D 畫出內容）。
    pub(super) const fn faded(self) -> bool {
        matches!(
            self,
            Self::Whole { faded: true } | Self::Sidebar { faded: true }
        )
    }
}

/// 按在卡片上、還沒超過門檻。
#[derive(Debug, Clone)]
struct CardPress {
    hit: HitId,
    at: (f32, f32),
    card: D2D_RECT_F,
}

/// 進行中的拖移。
#[derive(Debug, Clone)]
struct ActiveDrag {
    package: String,
    look: WidgetLook,
    size: WidgetSize,
    /// 只有側邊欄是取消區
    sidebar_only: bool,
    /// 開始時的視窗矩形：之後改變（縮放、最小化、Win+方向鍵）就取消
    window: Option<RECT>,
}

/// 管理中心這一側的拖移狀態。
#[derive(Debug, Default)]
pub(super) struct ShelfDrag {
    press: Option<CardPress>,
    active: Option<ActiveDrag>,
    blocked: bool,
    /// 待於釋放 `RefCell` 借用後呼叫 `ReleaseCapture`
    release_capture: bool,
}

impl ShelfDrag {
    /// 是否正在拖移。
    pub(super) const fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// 是否需要釋放滑鼠擷取（取出後清除）。
    pub(super) fn take_release_capture(&mut self) -> bool {
        std::mem::take(&mut self.release_capture)
    }
}

/// 從 `from` 移到 `to`（DIP）是否超過拖移門檻。
fn past_threshold(from: (f32, f32), to: (f32, f32)) -> bool {
    (to.0 - from.0).hypot(to.1 - from.1) > DRAG_THRESHOLD_DIP
}

/// 按下的位置在卡片上的比例。
fn grab_ratio(at: (f32, f32), card: D2D_RECT_F) -> (f32, f32) {
    let ratio = |v: f32, lo: f32, hi: f32| ((v - lo) / (hi - lo).max(1.0)).clamp(0.0, 1.0);
    (
        ratio(at.0, card.left, card.right),
        ratio(at.1, card.top, card.bottom),
    )
}

/// 取消區 `(矩形, 是否只有側邊欄)`：最大化，或蓋住所在螢幕工作區的大部分時只留側邊欄。
fn cancel_area(
    window: RECT,
    work: RECT,
    maximized: bool,
    scale: f32,
) -> ((i32, i32, i32, i32), bool) {
    let area =
        |r: RECT| f64::from((r.right - r.left).max(0)) * f64::from((r.bottom - r.top).max(0));
    let overlap = RECT {
        left: window.left.max(work.left),
        top: window.top.max(work.top),
        right: window.right.min(work.right),
        bottom: window.bottom.min(work.bottom),
    };
    let sidebar_only = maximized || (area(work) > 0.0 && area(overlap) / area(work) >= COVERS_MOST);
    let full = window.right - window.left;
    #[allow(clippy::cast_possible_truncation)]
    let sidebar = (SIDEBAR_WIDTH_DIP * scale).round() as i32;
    let width = if sidebar_only {
        sidebar.min(full)
    } else {
        full
    };
    (
        (window.left, window.top, width, window.bottom - window.top),
        sidebar_only,
    )
}

/// 這個小工具已達桌面數量上限時的說明。
fn limit_notice(ui: &ManagerUiState, w: usize) -> Option<String> {
    let entry = ui.widgets.get(w)?;
    // 第一個還沒放到桌面：直接啟用它，不算新增
    if !entry.enabled {
        return None;
    }
    let max = deskkit_common::MAX_INSTANCES_PER_WIDGET;
    (super::instance_count(ui, &entry.manifest.widget.id) >= usize::from(max))
        .then(|| format!("「{}」已達上限（{max} 個）", entry.manifest.widget.name))
}

/// 不能開始拖移時的說明。
fn refusal(ui: &ManagerUiState, w: usize) -> Option<String> {
    let entry = ui.widgets.get(w)?;
    if entry.load_failed || (entry.enabled && entry.safe_mode_paused) {
        return Some(format!(
            "「{}」目前無法加入桌面",
            entry.manifest.widget.name
        ));
    }
    limit_notice(ui, w)
}

/// 視窗矩形。
fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: `rect` 在呼叫期間有效；無效視窗回傳錯誤。
    unsafe { GetWindowRect(hwnd, &raw mut rect) }
        .is_ok()
        .then_some(rect)
}

/// 目前視窗的取消區。
fn current_cancel_area(hwnd: HWND, scale: f32) -> Option<((i32, i32, i32, i32), bool)> {
    let window = window_rect(hwnd)?;
    let mut info = MONITORINFO {
        cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: 只查詢本執行緒視窗所在的螢幕；`info` 大小正確且在呼叫期間有效。
    let (work, zoomed) = unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let known = GetMonitorInfoW(monitor, &raw mut info).as_bool();
        (
            if known { info.rcWork } else { window },
            IsZoomed(hwnd).as_bool(),
        )
    };
    Some(cancel_area(window, work, zoomed, scale))
}

/// 滑鼠訊息的用戶端座標換算成螢幕座標（`lparam` 的兩個 16 位元值帶正負號）。
#[allow(clippy::cast_possible_truncation)]
fn screen_cursor(hwnd: HWND, lparam: isize) -> (i32, i32) {
    let mut pt = POINT {
        x: i32::from((lparam & 0xFFFF) as i16),
        y: i32::from(((lparam >> 16) & 0xFFFF) as i16),
    };
    // SAFETY: `pt` 在呼叫期間有效；失敗時座標維持不變。
    let _ = unsafe { ClientToScreen(hwnd, &raw mut pt) };
    (pt.x, pt.y)
}

/// 這個視窗仍持有滑鼠擷取時釋放它（已轉給其他視窗時不干擾）。
pub(super) fn release_own_capture(hwnd: HWND) {
    // SAFETY: 只查詢並釋放本執行緒的滑鼠擷取，沒有指標參數。
    unsafe {
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
    }
}

/// 設定拖移中的游標；放開滑鼠擷取後由系統的 `WM_SETCURSOR` 接手。
fn set_cursor(blocked: bool) {
    // SAFETY: 載入系統內建游標（共用資源，不需釋放）並設為目前游標。
    unsafe {
        if let Ok(cursor) = LoadCursorW(None, if blocked { IDC_NO } else { IDC_ARROW }) {
            SetCursor(Some(cursor));
        }
    }
}

impl WindowRuntime<'_, '_> {
    /// 按下左鍵：記住按在哪一張卡片（其他控制項不參與拖移）。
    pub(super) fn arm_shelf_drag(&mut self, hit: Option<&HitId>, at: (f32, f32)) {
        self.shelf_drag.press = match hit {
            Some(hit @ HitId::ShelfCard(..)) => self
                .ui
                .hits
                .iter()
                .rev()
                .find(|zone| zone.id == *hit)
                .map(|zone| CardPress {
                    hit: hit.clone(),
                    at,
                    card: zone.rect,
                }),
            _ => None,
        };
    }

    /// 滑鼠移動：拖移中（或剛超過門檻）回傳 `true`，呼叫端不再處理滑過狀態。
    pub(super) fn move_shelf_drag(
        &mut self,
        hwnd: HWND,
        at: (f32, f32),
        lparam: isize,
        left_down: bool,
    ) -> bool {
        if self.shelf_drag.is_active() {
            if left_down {
                let cursor = screen_cursor(hwnd, lparam);
                let view = self.send_drag(ManagerDragInput::Move { cursor });
                self.apply_drag_view(hwnd, view);
            } else {
                // 放開的訊息沒有送到這個視窗
                self.cancel_shelf_drag(hwnd, ManagerDragCancel::CaptureLost);
            }
            return true;
        }
        if !left_down || self.ui.press.pressed.is_none() {
            self.shelf_drag.press = None;
            return false;
        }
        let Some(press) = self
            .shelf_drag
            .press
            .take_if(|press| past_threshold(press.at, at))
        else {
            return false;
        };
        self.begin_shelf_drag(hwnd, &press, screen_cursor(hwnd, lparam));
        true
    }

    fn begin_shelf_drag(&mut self, hwnd: HWND, press: &CardPress, cursor: (i32, i32)) {
        // 之後不論能不能拖，這次按下都不再是點擊
        self.ui.press.cancel();
        self.ui.hovered = None;
        // 滑過時傾斜的卡片放平；拖移中不再更新滑過狀態，直到放開後滑鼠再移動
        if self.ui.end_card_hover(Instant::now()) {
            self.redraw(hwnd);
        } else {
            self.ensure_anim_timer(hwnd);
        }
        let HitId::ShelfCard(w, ref look, size) = press.hit else {
            return;
        };
        if let Some(reason) = refusal(&self.ui, w) {
            self.ui.status_banner = Some(reason);
            self.shelf_drag.release_capture = true;
            self.redraw(hwnd);
            return;
        }
        let Some(entry) = self.ui.widgets.get(w) else {
            self.shelf_drag.release_capture = true;
            return;
        };
        let area = current_cancel_area(hwnd, self.dpi_scale);
        // 已在桌面上：放下的是新的一個，用套件預設值與全域外觀；否則沿用使用者先前的設定
        let (config, tone, font) = if entry.enabled {
            (entry.manifest.default_config_map(), None, None)
        } else {
            (
                entry.config_values.clone(),
                entry.tone_override,
                entry.font_override.clone(),
            )
        };
        let start = ManagerDragStart {
            package: entry.manifest.widget.id.clone(),
            look: look.clone(),
            size,
            config_values: gallery::config_for_look(&config, look),
            tone: tone.unwrap_or(self.ui.widget_tone),
            font_family: font
                .or_else(|| (!self.ui.widget_font.is_empty()).then(|| self.ui.widget_font.clone())),
            grab: grab_ratio(press.at, press.card),
            cursor,
            cancel_area: area.map(|(rect, _)| rect),
        };
        self.shelf_drag.active = Some(ActiveDrag {
            package: start.package.clone(),
            look: start.look.clone(),
            size,
            sidebar_only: area.is_some_and(|(_, sidebar)| sidebar),
            window: window_rect(hwnd),
        });
        let view = self.send_drag(ManagerDragInput::Start(Box::new(start)));
        self.apply_drag_view(hwnd, view);
        self.redraw(hwnd);
    }

    /// 放開左鍵：不在拖移中回傳 `false`（照一般點擊處理）。
    pub(super) fn release_shelf_drag(&mut self, hwnd: HWND, lparam: isize) -> bool {
        self.shelf_drag.press = None;
        if !self.shelf_drag.is_active() {
            return false;
        }
        let cursor = screen_cursor(hwnd, lparam);
        self.drop_shelf_drag(hwnd, cursor);
        true
    }

    fn drop_shelf_drag(&mut self, hwnd: HWND, cursor: (i32, i32)) {
        let view = self.send_drag(ManagerDragInput::Release { cursor });
        let Some(drag) = self.shelf_drag.active.take() else {
            return;
        };
        self.finish_drag_look(view.animate);
        if view.notice.is_some() {
            self.ui.status_banner = view.notice;
        }
        if view.dropped {
            // 以套件 ID 找回：拖移期間清單可能重新整理過
            let w = self
                .ui
                .widgets
                .iter()
                .position(|e| e.manifest.widget.id == drag.package);
            if let Some(w) = w {
                self.place_from_shelf(w, &drag.look, drag.size);
            }
        }
        self.redraw(hwnd);
    }

    /// 取消拖移（沒有拖移時只忘記按下的卡片）；一定恢復不透明、游標與滑鼠擷取。
    pub(super) fn cancel_shelf_drag(&mut self, hwnd: HWND, reason: ManagerDragCancel) {
        self.shelf_drag.press = None;
        if !self.shelf_drag.is_active() {
            return;
        }
        let mut view = self.send_drag(ManagerDragInput::Cancel(reason));
        view.active = false;
        // 關閉時的退場動畫從不透明開始，不能與淡入同時進行
        view.animate &= reason != ManagerDragCancel::Closed;
        self.apply_drag_view(hwnd, view);
    }

    /// 每個影格：Esc（焦點可能在原生搜尋欄）、滑鼠擷取與視窗位置，再問宿主拖移是否仍在進行。
    pub(super) fn poll_shelf_drag(&mut self, hwnd: HWND) {
        let Some(active) = self.shelf_drag.active.as_ref() else {
            return;
        };
        // SAFETY: 只查詢按鍵狀態與本執行緒的滑鼠擷取，沒有指標參數。
        let (escape, captured) =
            unsafe { (GetAsyncKeyState(i32::from(VK_ESCAPE.0)) < 0, GetCapture()) };
        let reason = if escape {
            Some(ManagerDragCancel::Escape)
        } else if captured != hwnd {
            Some(ManagerDragCancel::CaptureLost)
        } else if active.window != window_rect(hwnd) {
            Some(ManagerDragCancel::DisplayChanged)
        } else {
            None
        };
        if let Some(reason) = reason {
            self.cancel_shelf_drag(hwnd, reason);
        } else {
            let view = self.send_drag(ManagerDragInput::Poll);
            self.apply_drag_view(hwnd, view);
        }
    }

    fn send_drag(&mut self, input: ManagerDragInput) -> ManagerDragView {
        let mut view = ManagerDragView::default();
        let _ = (self.on_event)(ManagerHostEvent::GalleryDrag {
            input,
            view: &mut view,
        });
        view
    }

    fn apply_drag_view(&mut self, hwnd: HWND, view: ManagerDragView) {
        let mut repaint = false;
        if view.notice.is_some() {
            self.ui.status_banner = view.notice;
            repaint = true;
        }
        if let Some(active) = self.shelf_drag.active.as_ref().filter(|_| view.active) {
            let hint = if active.sidebar_only {
                DragHint::Sidebar { faded: view.faded }
            } else {
                DragHint::Whole { faded: view.faded }
            };
            repaint |= self.set_drag_hint(hint, view.animate);
            if view.blocked || self.shelf_drag.blocked {
                self.shelf_drag.blocked = view.blocked;
                set_cursor(view.blocked);
            }
        } else {
            self.shelf_drag.active = None;
            repaint |= self.finish_drag_look(view.animate);
        }
        if repaint {
            self.redraw(hwnd);
        }
    }

    /// 恢復不透明與游標，並排定釋放滑鼠擷取；回傳是否需要重畫。
    fn finish_drag_look(&mut self, animate: bool) -> bool {
        self.shelf_drag.release_capture = true;
        if std::mem::take(&mut self.shelf_drag.blocked) {
            set_cursor(false);
        }
        self.set_drag_hint(DragHint::None, animate)
    }

    /// 套用呈現方式；回傳是否改變（需要重畫）。
    fn set_drag_hint(&mut self, hint: DragHint, animate: bool) -> bool {
        if self.ui.drag_hint == hint {
            return false;
        }
        let was_faded = self.ui.drag_hint.faded();
        self.ui.drag_hint = hint;
        if hint.faded() {
            // 原生搜尋欄接著會隱藏：這次重畫就由 Direct2D 畫出內容
            self.ui.search_hwnd = 0;
        }
        if was_faded != hint.faded() {
            if let Presenter::Composition(host) = &mut self.presenter {
                let keep_left = matches!(hint, DragHint::Sidebar { .. })
                    .then(|| (SIDEBAR_WIDTH_DIP * self.dpi_scale).round());
                if hint.faded() {
                    host.fade_to(DRAG_OPACITY, keep_left, animate);
                } else {
                    host.fade_to(1.0, None, animate);
                }
            }
        }
        true
    }
}

/// 側邊欄取消區：不透明的底，中央一行文字。
///
/// # Safety
/// 呼叫端必須位於有效的 `BeginDraw`/`EndDraw` 區間。
pub(super) unsafe fn paint_cancel_panel(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    ui: &ManagerUiState,
) -> Result<(), RenderError> {
    if !matches!(ui.drag_hint, DragHint::Sidebar { .. }) {
        return Ok(());
    }
    let h = ui.window_height_dip;
    let radius = if ui.window_maximized {
        0.0
    } else {
        super::MANAGER_RADIUS_DIP
    };
    let mut fill = colors.sheet_bg;
    fill.a = 1.0;
    // SAFETY: 呼叫端保證位於有效的繪製區間；裁切成對推入與彈出。
    unsafe {
        let brush = solid(ctx, fill)?;
        let clip = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: SIDEBAR_WIDTH_DIP,
            bottom: h,
        };
        ctx.PushAxisAlignedClip(
            &raw const clip,
            windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
        );
        // 圓角矩形往右超出側邊欄：只有視窗外側的兩個角是圓的
        let panel = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                right: SIDEBAR_WIDTH_DIP + radius,
                ..clip
            },
            radiusX: radius,
            radiusY: radius,
        };
        ctx.FillRoundedRectangle(&raw const panel, &brush);
        ctx.PopAxisAlignedClip();
        let edge = solid(ctx, colors.separator)?;
        ctx.FillRectangle(
            &D2D_RECT_F {
                left: SIDEBAR_WIDTH_DIP - 1.0,
                ..clip
            },
            &edge,
        );
        draw_ui_text(
            ctx,
            dwrite,
            CANCEL_LABEL,
            13.0,
            600,
            D2D_RECT_F {
                left: 12.0,
                top: h / 2.0 - 12.0,
                right: SIDEBAR_WIDTH_DIP - 12.0,
                bottom: h / 2.0 + 12.0,
            },
            colors.text_primary,
            1,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use super::super::gallery_runtime::ThumbClock;
    use super::super::gallery_runtime::tests::shelf_ui;
    use super::super::{EditColorTable, HitZone, ManagerInstanceAdd};
    use super::*;
    use crate::device::SharedGpuDevice;

    const NO_WINDOW: HWND = HWND(std::ptr::null_mut());
    const CARD: D2D_RECT_F = D2D_RECT_F {
        left: 300.0,
        top: 100.0,
        right: 500.0,
        bottom: 200.0,
    };

    /// 假的宿主：記下拖移事件與要新增的實例，並回覆指定的狀態。
    #[derive(Default)]
    struct Host {
        inputs: Vec<ManagerDragInput>,
        added: Vec<ManagerInstanceAdd>,
        enabled: Vec<String>,
        reply: ManagerDragView,
    }

    impl Host {
        fn on_event(&mut self, event: ManagerHostEvent<'_>) -> bool {
            match event {
                ManagerHostEvent::GalleryDrag { input, view } => {
                    self.inputs.push(input);
                    *view = self.reply.clone();
                }
                ManagerHostEvent::LiveChange(result) => {
                    self.added.extend(result.add_instances.iter().cloned());
                    self.enabled = result
                        .widgets
                        .iter()
                        .filter(|w| w.enabled)
                        .map(|w| w.widget_id.clone())
                        .collect();
                }
                _ => {}
            }
            false
        }
    }

    fn card_hit() -> HitId {
        HitId::ShelfCard(
            0,
            WidgetLook::of_mode(Some("memory")),
            WidgetSize::Medium4x2,
        )
    }

    fn client(x: i16, y: i16) -> isize {
        (isize::from(y) << 16) | (isize::from(x) & 0xFFFF)
    }

    /// 在沒有視窗的執行期狀態上操作：第 0 個小工具的一張卡片可以按。
    fn with_runtime(
        host: &Rc<RefCell<Host>>,
        ui: ManagerUiState,
        run: impl FnOnce(&mut WindowRuntime<'_, '_>),
    ) {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let shared = Rc::clone(host);
        let mut on_event = move |event: ManagerHostEvent<'_>| shared.borrow_mut().on_event(event);
        let mut runtime = WindowRuntime {
            gpu: &gpu,
            presenter: Presenter::Pending,
            shadow_hwnd: None,
            metrics: super::super::HostMetrics {
                card_width: 820.0,
                card_height: 580.0,
                margin: 72.0,
                radius: 16.0,
                scale: 1.0,
            },
            ui,
            dpi_scale: 1.0,
            ui_zoom: 1.0,
            zoom_resizing: false,
            on_event: &mut on_event,
            edit_colors: Rc::new(EditColorTable::default()),
            resizing: false,
            shadow_dirty: false,
            tracking_mouse: false,
            timer_running: false,
            stale_while_hidden: false,
            accepted: false,
            done: false,
            want_material: false,
            shadow_alpha: 0.36,
            uia: None,
            search: None,
            inline_field: None,
            pending_window_cmd: None,
            pending_modal: None,
            thumb_clock: ThumbClock::new(Instant::now()),
            shelf_drag: ShelfDrag::default(),
            retained: super::super::retained::RetainedFrame::default(),
        };
        runtime.ui.hits.push(HitZone {
            id: card_hit(),
            rect: CARD,
        });
        run(&mut runtime);
    }

    fn press(rt: &mut WindowRuntime<'_, '_>) {
        rt.arm_shelf_drag(Some(&card_hit()), (350.0, 150.0));
        assert!(rt.ui.press.press(Some(card_hit())));
        rt.ui.hovered = Some(card_hit());
    }

    fn dragging(faded: bool) -> ManagerDragView {
        ManagerDragView {
            active: true,
            faded,
            ..ManagerDragView::default()
        }
    }

    #[test]
    fn a_press_within_the_threshold_stays_a_click() {
        let host = Rc::new(RefCell::new(Host::default()));
        with_runtime(&host, shelf_ui(), |rt| {
            press(rt);
            assert!(!rt.move_shelf_drag(NO_WINDOW, (355.0, 152.0), client(355, 152), true));
            assert!(!rt.release_shelf_drag(NO_WINDOW, client(355, 152)));
            assert_eq!(rt.ui.press.release(Some(&card_hit())), Some(card_hit()));
        });
        assert_eq!(host.borrow().inputs, Vec::new());
    }

    #[test]
    fn dragging_a_card_ends_hover_and_drops_through_the_add_path() {
        let host = Rc::new(RefCell::new(Host {
            reply: dragging(true),
            ..Host::default()
        }));
        let mut ui = shelf_ui();
        ui.widgets[0].enabled = true;
        with_runtime(&host, ui, |rt| {
            press(rt);
            assert!(rt.move_shelf_drag(NO_WINDOW, (360.0, 150.0), client(360, 150), true));
            assert!(rt.shelf_drag.is_active());
            assert_eq!(rt.ui.hovered, None);
            assert_eq!(rt.ui.press.pressed, None);
            assert!(rt.ui.drag_hint.faded());
            // 桌面上已有一個：放下的是新的一個，用套件預設值，不帶使用者改過的設定
            if let Some(ManagerDragInput::Start(start)) = host.borrow().inputs.first() {
                assert_eq!(start.config_values["mode"], "memory");
                assert_eq!(start.config_values.get("theme"), None);
                assert!((start.grab.0 - 0.25).abs() < 0.01 && (start.grab.1 - 0.5).abs() < 0.01);
                assert_eq!(start.cursor, (360, 150));
            }
            let started = matches!(
                host.borrow().inputs.first(),
                Some(ManagerDragInput::Start(_))
            );
            assert!(started);
            assert!(rt.move_shelf_drag(NO_WINDOW, (700.0, 400.0), client(700, 400), true));
            host.borrow_mut().reply = ManagerDragView {
                dropped: true,
                ..ManagerDragView::default()
            };
            assert!(rt.release_shelf_drag(NO_WINDOW, client(700, 400)));
            assert!(!rt.shelf_drag.is_active());
            assert_eq!(rt.ui.drag_hint, DragHint::None);
            assert!(rt.shelf_drag.take_release_capture());
        });
        assert_eq!(
            host.borrow().added,
            vec![ManagerInstanceAdd {
                package: "com.example.monitor".to_string(),
                size: WidgetSize::Medium4x2,
                look: WidgetLook::of_mode(Some("memory")),
                copy_of: None,
            }]
        );
    }

    #[test]
    fn dragging_a_tilted_card_lays_it_flat_and_keeps_it_flat() {
        let host = Rc::new(RefCell::new(Host {
            reply: dragging(true),
            ..Host::default()
        }));
        with_runtime(&host, shelf_ui(), |rt| {
            let mut now = Instant::now();
            let settle = |rt: &mut WindowRuntime<'_, '_>, now: &mut Instant| {
                for _ in 0..200 {
                    *now += Duration::from_millis(8);
                    rt.ui.step_animations(*now);
                }
            };
            // 滑到靠右上的位置：卡片傾斜
            let at = (480.0, 110.0);
            rt.ui.point_shelf_card(Some(&card_hit()), at, now);
            settle(rt, &mut now);
            assert!(rt.ui.shelf_tilt.deck.hovered().is_some());
            assert_eq!(rt.ui.shelf_tilt.deck.active_cards(), 1);

            rt.arm_shelf_drag(Some(&card_hit()), at);
            assert!(rt.ui.press.press(Some(card_hit())));
            assert!(rt.move_shelf_drag(NO_WINDOW, (490.0, 110.0), client(490, 110), true));
            assert!(rt.shelf_drag.is_active());
            assert!(rt.ui.shelf_tilt.deck.hovered().is_none());
            // 抓取點以平放的卡片計算
            let grab = match host.borrow().inputs.first() {
                Some(ManagerDragInput::Start(start)) => start.grab,
                _ => (-1.0, -1.0),
            };
            assert!((grab.0 - 0.9).abs() < 0.001 && (grab.1 - 0.1).abs() < 0.001);
            // 拖移中再經過卡片：不會重新傾斜，彈簧放平後完全停止
            assert!(rt.move_shelf_drag(NO_WINDOW, (400.0, 150.0), client(400, 150), true));
            assert!(rt.ui.shelf_tilt.deck.hovered().is_none());
            settle(rt, &mut now);
            assert_eq!(rt.ui.shelf_tilt.deck.active_cards(), 0);
        });
    }

    #[test]
    fn dropping_a_widget_that_is_not_on_the_desktop_lets_the_host_pick_the_instance() {
        let host = Rc::new(RefCell::new(Host {
            reply: dragging(true),
            ..Host::default()
        }));
        with_runtime(&host, shelf_ui(), |rt| {
            press(rt);
            assert!(rt.move_shelf_drag(NO_WINDOW, (400.0, 150.0), client(400, 150), true));
            if let Some(ManagerDragInput::Start(start)) = host.borrow().inputs.first() {
                assert_eq!(start.config_values["theme"], "mine");
            }
            host.borrow_mut().reply = ManagerDragView {
                dropped: true,
                ..ManagerDragView::default()
            };
            assert!(rt.release_shelf_drag(NO_WINDOW, client(700, 400)));
        });
        // 停用中的第一個實例可能留有別種內容：由宿主依磁碟上的資料決定沿用哪一個
        assert_eq!(host.borrow().added.len(), 1);
        assert_eq!(host.borrow().added[0].look.mode.as_deref(), Some("memory"));
        assert_eq!(host.borrow().enabled, Vec::<String>::new());
    }

    #[test]
    fn every_way_out_restores_the_manager_and_releases_the_mouse() {
        type Exit = fn(&mut WindowRuntime<'_, '_>, &Rc<RefCell<Host>>);
        let exits: [(&str, Exit); 6] = [
            ("escape", |rt, _| {
                rt.cancel_shelf_drag(NO_WINDOW, ManagerDragCancel::Escape);
            }),
            ("closed", |rt, _| {
                rt.cancel_shelf_drag(NO_WINDOW, ManagerDragCancel::Closed);
            }),
            ("button already up", |rt, _| {
                assert!(rt.move_shelf_drag(NO_WINDOW, (1.0, 1.0), client(1, 1), false));
            }),
            ("host ended it", |rt, host| {
                host.borrow_mut().reply = ManagerDragView::default();
                rt.poll_shelf_drag(NO_WINDOW);
            }),
            ("window moved", |rt, _| {
                if let Some(active) = rt.shelf_drag.active.as_mut() {
                    active.window = Some(RECT::default());
                }
                rt.poll_shelf_drag(NO_WINDOW);
            }),
            ("released with no room", |rt, host| {
                host.borrow_mut().reply = ManagerDragView {
                    notice: Some("這個螢幕沒有空位".to_string()),
                    ..ManagerDragView::default()
                };
                assert!(rt.release_shelf_drag(NO_WINDOW, client(700, 400)));
                assert_eq!(rt.ui.status_banner.as_deref(), Some("這個螢幕沒有空位"));
            }),
        ];
        for (name, exit) in exits {
            // 宿主即使仍回報「進行中且淡出」，取消後管理中心也一定恢復
            let host = Rc::new(RefCell::new(Host {
                reply: dragging(true),
                ..Host::default()
            }));
            with_runtime(&host, shelf_ui(), |rt| {
                press(rt);
                assert!(rt.move_shelf_drag(NO_WINDOW, (400.0, 150.0), client(400, 150), true));
                assert!(rt.ui.drag_hint.faded(), "{name}");
                exit(rt, &host);
                assert!(!rt.shelf_drag.is_active(), "{name}");
                assert_eq!(rt.ui.drag_hint, DragHint::None, "{name}");
                assert!(rt.shelf_drag.take_release_capture(), "{name}");
            });
            assert_eq!(host.borrow().added, Vec::new(), "{name}");
            assert_eq!(host.borrow().enabled, Vec::<String>::new(), "{name}");
        }
    }

    #[test]
    fn a_host_that_ignores_the_event_leaves_nothing_behind() {
        let host = Rc::new(RefCell::new(Host::default()));
        with_runtime(&host, shelf_ui(), |rt| {
            press(rt);
            assert!(rt.move_shelf_drag(NO_WINDOW, (400.0, 150.0), client(400, 150), true));
            assert!(!rt.shelf_drag.is_active());
            assert_eq!(rt.ui.drag_hint, DragHint::None);
            assert!(rt.shelf_drag.take_release_capture());
        });
    }

    #[test]
    fn a_refused_card_never_starts_and_says_why() {
        let max = usize::from(deskkit_common::MAX_INSTANCES_PER_WIDGET);
        let mut full = shelf_ui();
        full.widgets[0].enabled = true;
        for n in 2..=max {
            let mut copy = full.widgets[0].clone();
            copy.instance_key = format!("com.example.monitor#{n}");
            copy.instance_index = n.try_into().unwrap_or_default();
            full.widgets.push(copy);
        }
        let mut broken = shelf_ui();
        broken.widgets[0].load_failed = true;
        for (ui, expected) in [(full, "已達上限"), (broken, "目前無法加入桌面")] {
            let host = Rc::new(RefCell::new(Host {
                reply: dragging(true),
                ..Host::default()
            }));
            with_runtime(&host, ui, |rt| {
                press(rt);
                assert!(rt.move_shelf_drag(NO_WINDOW, (400.0, 150.0), client(400, 150), true));
                assert!(!rt.shelf_drag.is_active());
                assert!(rt.shelf_drag.take_release_capture());
                let banner = rt.ui.status_banner.clone().unwrap_or_default();
                assert!(banner.contains(expected), "{banner}");
            });
            assert_eq!(host.borrow().inputs, Vec::new());
        }
    }

    #[test]
    fn the_cancel_area_is_the_sidebar_only_when_the_window_hides_the_desktop() {
        let rect = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let work = rect(0, 0, 1920, 1040);
        // 一般大小：整個視窗
        let (area, sidebar) = cancel_area(rect(500, 200, 1320, 780), work, false, 1.0);
        assert_eq!((area, sidebar), ((500, 200, 820, 580), false));
        // 最大化、蓋住大部分工作區：只有側邊欄（依縮放比換算）
        let (area, sidebar) = cancel_area(work, work, true, 1.5);
        assert_eq!((area, sidebar), ((0, 0, 336, 1040), true));
        assert!(cancel_area(rect(100, 50, 1800, 1000), work, false, 1.0).1);
        // 大部分在螢幕外：露出的桌面很多，仍是整個視窗
        assert!(!cancel_area(rect(1000, 50, 2700, 1000), work, false, 1.0).1);
    }
}
