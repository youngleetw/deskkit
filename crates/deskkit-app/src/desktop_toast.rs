//! 桌面輕量提示的宿主端（`FP-69`；`FP-68` 的移除副本復原也用它）。
//!
//! 一次只顯示一則提示：新的提示直接取代舊的（舊的復原機會隨之失效，與 macOS 相同）。
//! 提示只知道「主文字／動作／說明」與一份不透明的 `payload`：使用者點了動作時原樣交回宿主，
//! 由宿主決定要做什麼（例如堆疊的一步復原）。視窗與繪圖表面在第一次顯示時才建立、之後重複使用；
//! 隱藏時不畫、不醒來，常駐成本為零。
//!
//! - 點擊本體（「復原」以外）或往遠離卡片的方向拖曳 24 DIP 以上放開即關閉；拖曳時以橡皮筋跟隨，
//!   不夠遠放開則彈回（`FP-105`）。拖曳只移動視窗，不重畫內容。
//! - 進退場的位移、縮放與淡入淡出由 DirectComposition 的轉換與不透明度驅動，內容只在懸停或按下
//!   改變時重畫（`FP-100`）；不支援時改回 Direct2D 逐幀重畫。
//! - 材質依系統的淺色／深色模式（`FP-97`），底下的桌布裁切降低飽和度、每次顯示快取一次（`FP-110`）。
//! - 螢幕閱讀器朗讀提示文字，「復原」可以 Invoke（`FP-91`）。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_common::ThemeMode;
use deskkit_desktop::{RectI32, ToastShape, ToastWindow, Win32Hwnd};
use deskkit_render::toast::{
    self, ACTION_WEIGHT, DETAIL_SIZE, MESSAGE_SIZE, MESSAGE_WEIGHT, ToastLayout, ToastMaterial,
    ToastMotion, ToastPacket, ToastTimeline,
};
use deskkit_render::toast_gesture::{self, ToastRelease, VelocityTracker};
use deskkit_render::{
    HighContrastPalette, PaintResourceCache, SharedGpuDevice, ToastDrawCache, WallpaperBlurCache,
    WidgetSurface,
};

/// 提示的文字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastContent {
    /// 主文字（「已疊成堆疊」）
    pub message: String,
    /// 動作（「復原」）；沒有時只是一則訊息
    pub action: Option<String>,
    /// 一次性說明（第一次疊放時）
    pub detail: Option<String>,
}

/// 提示要出現在哪張卡片旁。
#[derive(Debug, Clone, PartialEq)]
pub struct ToastAnchor {
    /// 卡片的視窗（`None` = 卡片已不在桌面上，例如剛被移除）。以視窗而非實例鍵追蹤：堆疊換成員時
    /// 視窗不變，提示留著；卡片被拖移、移動或關閉時提示淡出。提示的 Z 順序也緊貼在它之上
    pub window: Option<Win32Hwnd>,
    /// 提示在 Z 順序上緊貼在哪張卡片之上（通常與 `window` 相同；不追蹤時仍給附近的卡片，
    /// 讓提示留在卡片層；`None` = 桌面上沒有卡片，放在最底層）
    pub layer: Option<Win32Hwnd>,
    /// 卡片的螢幕矩形（實體像素，不含投影外擴邊）
    pub rect: RectI32,
    /// 卡片所在螢幕的工作區
    pub work_area: RectI32,
    /// 卡片所在螢幕的縮放比
    pub scale: f32,
    /// 桌面圖示的矩形：提示優先放在不會蓋住它們的一側
    pub avoid: Vec<RectI32>,
}

/// 顯示中的提示。
struct ActiveToast<T> {
    content: ToastContent,
    layout: ToastLayout,
    timeline: ToastTimeline,
    payload: Option<T>,
    scale: f32,
    /// 本體左上角的螢幕座標（自模糊桌布裁切用；拖曳時不變，裁切每次顯示只做一次）
    body_origin_px: (i32, i32),
    /// 視窗（含投影外擴邊）原位的左上角；拖曳時視窗由這裡位移
    window_origin_px: (i32, i32),
    last_tick: Instant,
    /// 上次畫的內容 (動作懸停, 按下)；沒變就不重畫
    last_content: Option<(bool, bool)>,
    /// 上次套用的動態（DirectComposition 路徑）或上次畫的動態（Direct2D 路徑）
    last_motion: Option<ToastMotion>,
    hovered: bool,
    /// 遠離卡片的方向（進場、退場位移與拖曳關閉，見 `toast_gesture::away_from_card`）
    away: (f32, f32),
    anchor: ToastAnchor,
    /// 這則提示的幾何、文字版面與降低飽和度的桌布裁切快取（第一幀建立）
    cache: ToastDrawCache,
    /// 高對比的系統色（顯示時讀取；系統設定改變時由 [`DesktopToast::refresh_system_colors`] 更新）
    high_contrast: Option<HighContrastPalette>,
    /// 系統的「動畫效果」開著（關閉時進退場只淡入淡出，不位移、不縮放）
    motion: bool,
    /// 淺色／深色材質（`FP-97`，跟著卡片的主題：淺色主題用淺色，深色、桌布著色用深色）
    material: ToastMaterial,
    /// 拖曳狀態（`FP-105`）
    drag: ToastDrag,
    /// 進退場由 DirectComposition 的轉換與不透明度驅動（`FP-100`）；不支援時改回逐幀重畫
    composition: bool,
}

/// 彈回原位：(放開時的位移, 放開速度, 已經過的時間)。
type Spring = ((f32, f32), (f32, f32), Duration);

/// 提示的拖曳狀態（`FP-105`）。
#[derive(Debug, Clone, PartialEq, Default)]
struct ToastDrag {
    /// 視窗目前相對原位的位移 (DIP，橡皮筋之後)
    offset: (f32, f32),
    /// 拖曳中的不透明度倍率（往關閉方向拖越遠越淡）
    fade: f32,
    /// 正在彈回原位：(放開時的位移, 放開速度, 已經過的時間)
    spring: Option<Spring>,
    /// 被丟出去（拖曳或甩出關閉）：(放開時的位移, 放開時的淡化, 已經過的時間)
    fling: Option<((f32, f32), f32, Duration)>,
    /// 按住中
    pressing: bool,
    /// 這次按壓曾超過點擊的範圍（之後放開不再是點擊）
    moved: bool,
    /// 按下時提示的位移（彈回途中按住：從那裡接著拖，不跳回原位）
    base: (f32, f32),
    /// 按下後經過的時間（速度取樣用）
    held: Duration,
    /// 游標移動量的取樣（放開速度）
    velocity: VelocityTracker,
    /// 視窗目前實際的位移（實體像素；沒變就不移動視窗）
    moved_px: (i32, i32),
}

/// 這一輪視窗回報的輸入。
struct ToastInput {
    hover: Option<(f32, f32)>,
    pressed: bool,
    drag: Option<(f32, f32)>,
    release: Option<deskkit_desktop::ToastPointerRelease>,
    invoked: bool,
}

/// 桌面輕量提示（見模組說明）。`T` 是點了動作時交回宿主的資料。
pub struct DesktopToast<T> {
    owner: Option<Win32Hwnd>,
    // 欄位依宣告順序釋放：先釋放提示狀態與繪圖表面（綁著視窗），最後才銷毀視窗
    active: Option<ActiveToast<T>>,
    surface: Option<WidgetSurface>,
    window: Option<ToastWindow>,
    /// 卡片目前實際的主題（宿主每輪以 [`Self::set_card_theme`] 同步）：提示的材質跟著卡片，而不是
    /// Windows 的應用程式模式（DeskKit 設成深色時，淺色模式的 Windows 上提示仍是深色）
    card_theme: ThemeMode,
}

impl<T> DesktopToast<T> {
    /// 尚未建立視窗的提示（第一次 [`Self::show`] 時建立）。`owner` 為桌面宿主視窗。
    pub const fn new(owner: Option<Win32Hwnd>) -> Self {
        Self {
            owner,
            active: None,
            surface: None,
            window: None,
            card_theme: ThemeMode::Dark,
        }
    }

    /// 同步卡片實際的主題（`FP-97`）：改變時顯示中的提示立即換材質。
    pub fn set_card_theme(&mut self, theme: ThemeMode) {
        if self.card_theme != theme {
            self.card_theme = theme;
            self.refresh_system_colors();
        }
    }

    /// 在卡片旁顯示提示，取代目前的提示。視窗或表面建立失敗時只記錄日誌並收起（提示是輔助資訊，
    /// 失敗不影響操作本身）。回傳是否已顯示。
    pub fn show(
        &mut self,
        (gpu, resources, wallpaper): (
            &SharedGpuDevice,
            &PaintResourceCache,
            Option<&WallpaperBlurCache>,
        ),
        content: ToastContent,
        anchor: ToastAnchor,
        lifetime: Duration,
        payload: Option<T>,
    ) -> bool {
        // 先收起舊的提示（視窗隱藏），新內容的第一幀提交後才再顯示：不會閃一下舊內容
        self.hide();
        let scale = anchor.scale.max(0.5);
        let layout = measure_layout(gpu, resources, &content);
        let px = |dip: f32| px_i32(dip * scale);
        let (bw, bh) = (px(layout.width), px(layout.height));
        let outset = px(toast::SHADOW_OUTSET);
        let (card, work) = (anchor.rect, anchor.work_area);
        let card_t = (card.x, card.y, card.width, card.height);
        let (bx, by) = toast::place_near_card(
            card_t,
            (bw, bh),
            (work.x, work.y, work.width, work.height),
            scale,
            &anchor
                .avoid
                .iter()
                .map(|r| (r.x, r.y, r.width, r.height))
                .collect::<Vec<_>>(),
        );
        let rect = RectI32::new(bx - outset, by - outset, bw + 2 * outset, bh + 2 * outset);
        let shape = ToastShape {
            body: RectI32::new(outset, outset, bw, bh),
            radius_px: layout.radius * scale,
        };
        if !self.prepare_window(gpu, rect, shape, anchor.layer) {
            self.hide();
            return false;
        }
        self.describe_for_accessibility(&content, &layout, scale, outset);
        self.active = Some(ActiveToast {
            content,
            layout,
            timeline: ToastTimeline::new(lifetime),
            payload,
            scale,
            body_origin_px: (bx, by),
            window_origin_px: (rect.x, rect.y),
            last_tick: Instant::now(),
            last_content: None,
            last_motion: None,
            hovered: false,
            away: toast_gesture::away_from_card(card_t, (bx, by, bw, bh)),
            anchor,
            cache: ToastDrawCache::new(),
            high_contrast: high_contrast_for(self.card_theme),
            motion: !deskkit_common::system_prefs::reduce_motion(),
            material: toast::themed_material(self.card_theme == ThemeMode::Light),
            drag: ToastDrag {
                fade: 1.0,
                ..ToastDrag::default()
            },
            composition: true,
        });
        // 第一幀（完全透明）提交後才顯示視窗
        if !self.render(gpu, resources, wallpaper, (false, false)) {
            return false;
        }
        let above = self.active.as_ref().and_then(|a| a.anchor.layer);
        let spoken = self.active.as_ref().map(|a| spoken_text(&a.content));
        if let Some(window) = self.window.as_mut() {
            window.show(above);
            if let Some(text) = spoken {
                window.announce(&text);
            }
        }
        true
    }

    /// 把提示文字與「復原」交給 UI Automation（`FP-91`）。
    fn describe_for_accessibility(
        &mut self,
        content: &ToastContent,
        layout: &ToastLayout,
        scale: f32,
        outset_px: i32,
    ) {
        let Some(window) = self.window.as_mut() else {
            return;
        };
        let action = content
            .action
            .as_deref()
            .zip(layout.action_hit)
            .map(|(label, r)| (label, r.left, r.top, r.right - r.left, r.bottom - r.top));
        window.set_accessible(&spoken_text(content), action, scale, outset_px);
    }

    /// 建立（第一次）或移動視窗並準備繪圖表面；失敗時回傳 `false`。
    fn prepare_window(
        &mut self,
        gpu: &SharedGpuDevice,
        rect: RectI32,
        shape: ToastShape,
        above: Option<Win32Hwnd>,
    ) -> bool {
        if self.window.is_none() {
            match ToastWindow::create(self.owner) {
                Ok(w) => self.window = Some(w),
                Err(err) => {
                    tracing::warn!(error = %err, "無法建立桌面提示視窗");
                    return false;
                }
            }
        }
        let Some(window) = self.window.as_mut() else {
            return false;
        };
        window.place(rect, shape, above);
        let (sw, sh) = (
            u32::try_from(rect.width).unwrap_or(1),
            u32::try_from(rect.height).unwrap_or(1),
        );
        match self.surface.as_mut() {
            Some(surface) => surface.resize(gpu, sw, sh).is_ok(),
            None => match WidgetSurface::attach(gpu, window.hwnd(), sw, sh) {
                Ok(surface) => {
                    self.surface = Some(surface);
                    true
                }
                Err(err) => {
                    tracing::warn!(error = %err, "無法建立桌面提示的繪圖表面");
                    false
                }
            },
        }
    }

    /// 顯示中（含淡出中）的提示所依附的卡片。
    pub fn anchor(&self) -> Option<&ToastAnchor> {
        self.active.as_ref().map(|a| &a.anchor)
    }

    /// 顯示中、還能按「復原」的提示交回的資料（Ctrl+Z 優先復原它，`FP-91`）。
    pub fn action_payload(&self) -> Option<&T> {
        self.active
            .as_ref()
            .filter(|a| !a.timeline.finished())
            .and_then(|a| a.payload.as_ref())
    }

    /// 以鍵盤（Ctrl+Z）按下「復原」（`FP-91`）：交回操作資料、提示淡出，之後 [`Self::action_payload`]
    /// 為 `None`（連按兩次不會復原兩次）。
    pub fn take_action(&mut self) -> Option<T> {
        let active = self.active.as_mut()?;
        let payload = active.payload.take();
        active.timeline.dismiss();
        payload
    }

    /// 取走「提示有鍵盤焦點時按了 Ctrl+Z」。
    pub fn take_undo_key(&mut self) -> bool {
        self.window.as_mut().is_some_and(ToastWindow::take_undo_key)
    }

    /// 把提示重新貼到依附的卡片之上（卡片或其他視窗改變 Z 順序後；遮蔽檢查時呼叫）。
    pub fn restack(&self) {
        if let (Some(window), Some(active)) = (self.window.as_ref(), self.active.as_ref()) {
            window.restack(active.anchor.layer);
        }
    }

    /// 顯示中的提示本體的螢幕矩形（實體像素；前景遮蔽判斷與卡片矩形合併使用）。
    pub fn body_rect(&self) -> Option<RectI32> {
        let a = self.active.as_ref()?;
        let px = |dip: f32| px_i32(dip * a.scale);
        Some(RectI32::new(
            a.body_origin_px.0,
            a.body_origin_px.1,
            px(a.layout.width),
            px(a.layout.height),
        ))
    }

    /// 是否有提示（含淡入、淡出中）。
    pub const fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// 每幀推進：處理懸停、點擊、拖曳與螢幕閱讀器的 Invoke，推進時間軸並在外觀改變時更新。使用者按了
    /// 動作時回傳 `payload`（提示同時開始淡出）；點擊本體其他地方、往遠離卡片的方向拖曳 24 DIP 以上或
    /// 甩出時關閉提示（`FP-105`；之後 60 秒內仍可從右鍵選單與系統匣復原）。
    pub fn tick(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &PaintResourceCache,
        wallpaper: Option<&WallpaperBlurCache>,
        now: Instant,
    ) -> Option<T> {
        let input = self.read_input()?;
        let active = self.active.as_mut()?;
        let dt = now.saturating_duration_since(active.last_tick);
        active.last_tick = now;
        let chosen = active.apply_pointer(&input, dt);
        active.advance_spring(dt);
        active.hovered = input.hover.is_some() || input.pressed;
        active.timeline.advance(dt, active.hovered);
        // 被丟出去時以甩出的動畫為準（比淡出長一點），結束才收起
        let done = match active.advance_fling(dt) {
            Some(flung) => flung,
            None => active.timeline.finished(),
        };
        if done {
            self.hide();
            return chosen;
        }
        // 拖曳過（即使拖回原處）或丟出途中不顯示「復原」的懸停膠囊：放開不會按到它
        let action_hover = !(active.drag.pressing && active.drag.moved)
            && input
                .drag
                .is_none_or(|d| d.0.hypot(d.1) < toast_gesture::TAP_SLOP)
            && active.drag.fling.is_none()
            && input
                .hover
                .is_some_and(|(x, y)| active.layout.hits_action(x, y));
        let action_pressed = input.pressed && action_hover;
        self.follow_drag();
        let _ = self.render(gpu, resources, wallpaper, (action_hover, action_pressed));
        chosen
    }

    /// 讀取視窗這一輪的輸入（實體像素換成 DIP）。
    fn read_input(&mut self) -> Option<ToastInput> {
        let (window, active) = (self.window.as_mut()?, self.active.as_ref()?);
        #[allow(clippy::cast_precision_loss)]
        let to_dip = |(x, y): (i32, i32)| (x as f32 / active.scale, y as f32 / active.scale);
        Some(ToastInput {
            hover: window.hover_px().map(to_dip),
            pressed: window.is_pressed(),
            drag: window.drag_px().map(to_dip),
            release: window.take_release(),
            invoked: window.take_invoke(),
        })
    }

    /// 拖曳中或彈回途中：把視窗移到原位加上目前的位移（不重畫內容；位移沒變時不動）。
    fn follow_drag(&mut self) {
        let (Some(window), Some(active)) = (self.window.as_ref(), self.active.as_mut()) else {
            return;
        };
        let (dx, dy) = active.drag.offset;
        let moved = (round_i32(dx * active.scale), round_i32(dy * active.scale));
        if moved != active.drag.moved_px {
            active.drag.moved_px = moved;
            let (x, y) = active.window_origin_px;
            window.move_to(x + moved.0, y + moved.1);
        }
    }

    /// 更新這一幀（外觀沒變時不做事）。進退場的位移、縮放與不透明度優先以 DirectComposition 的轉換
    /// 套用，內容只在懸停或按下改變時重畫（`FP-100`）；不支援時以 Direct2D 逐幀重畫。失敗時收起提示
    /// 並回傳 `false`。
    fn render(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &PaintResourceCache,
        wallpaper: Option<&WallpaperBlurCache>,
        content: (bool, bool),
    ) -> bool {
        let (Some(surface), Some(active)) = (self.surface.as_mut(), self.active.as_mut()) else {
            return false;
        };
        let mut frame = toast::motion(&active.timeline, active.motion, active.away);
        frame.alpha *= active.drag.fade;
        if let Some((from, fade_from, elapsed)) = active.drag.fling {
            // 被丟出去：位移由視窗移動表現，不再疊加退場的漂移與縮放
            let (_, alpha) = toast_gesture::fling(from, active.away, fade_from, elapsed);
            frame = ToastMotion {
                alpha,
                offset: (0.0, 0.0),
                scale: 1.0,
            };
        }
        let result = if active.composition {
            render_composed(surface, gpu, resources, wallpaper, active, (content, frame))
        } else {
            render_redrawn(surface, gpu, resources, wallpaper, active, (content, frame))
        };
        match result {
            Ok(true) => gpu.commit().is_ok() || self.fail(),
            Ok(false) => true,
            Err(err) => {
                // 裝置遺失等：收起提示（主迴圈會重建 GPU 資源後呼叫 `reset_gpu`）
                tracing::debug!(error = %err, "桌面提示繪製失敗，已收起");
                self.fail()
            }
        }
    }

    /// 繪製或提交失敗：收起提示並回傳 `false`。
    fn fail(&mut self) -> bool {
        self.hide();
        false
    }

    /// 已建立的提示視窗（虛擬桌面自我檢查用；尚未顯示過時為 `None`）。
    pub fn window_hwnd(&self) -> Option<Win32Hwnd> {
        self.window.as_ref().map(ToastWindow::hwnd)
    }

    /// 改掛到新的桌面宿主（`explorer.exe` 重啟或自我檢查發現 Owner 失效）；之後建立的視窗也用它。
    pub fn reattach_owner(&mut self, owner: Win32Hwnd) {
        self.owner = Some(owner);
        if let Some(window) = self.window.as_ref() {
            window.set_owner(owner);
        }
    }

    /// 立即收起（不淡出）；復原機會隨之失效。
    pub fn hide(&mut self) {
        if let Some(window) = self.window.as_mut() {
            window.hide();
        }
        self.active = None;
    }

    /// 系統的高對比設定、色彩（含強調色，`FP-23`）或動畫效果改變，或卡片的主題改變：重新讀取並重畫。
    pub fn refresh_system_colors(&mut self) {
        let theme = self.card_theme;
        if let Some(active) = self.active.as_mut() {
            active.high_contrast = high_contrast_for(theme);
            active.motion = !deskkit_common::system_prefs::reduce_motion();
            active.material = toast::themed_material(theme == ThemeMode::Light);
            // 投影的濃淡隨材質改變：快取重建
            active.cache = ToastDrawCache::new();
            active.last_content = None;
            active.last_motion = None;
        }
    }

    /// 開始淡出（例如隱藏全部小工具時）。
    pub fn dismiss(&mut self) {
        if let Some(active) = self.active.as_mut() {
            active.timeline.dismiss();
            active.payload = None;
        }
    }

    /// 是否正在淡入淡出、彈回、丟出或拖曳（主迴圈以畫面更新率推進）。拖曳也算：主迴圈改以垂直同步
    /// 的步調一次處理這一幀累積的游標訊息，視窗移動與提交每幀最多一次，而不是每則滑鼠訊息一次
    /// （與卡片拖曳相同）。只是懸停不算：游標移動與離開都會送來視窗訊息喚醒主迴圈。
    pub fn is_animating(&self) -> bool {
        self.active.as_ref().is_some_and(|a| {
            a.timeline.is_animating()
                || a.drag.spring.is_some()
                || a.drag.fling.is_some()
                || (a.drag.pressing && a.drag.moved)
        })
    }

    /// 主迴圈最多等多久要再推進提示（沒有提示時 `None`）：距離開始淡出的時間，但顯示期間最多
    /// [`COVER_CHECK_MS`]，讓前景遮蔽與全螢幕檢查準時執行（懸停中同樣如此）。
    pub fn wait_ms(&self) -> Option<u32> {
        let active = self.active.as_ref()?;
        let left = active
            .timeline
            .until_fade_out(active.hovered)
            .map_or(u32::MAX, |d| {
                u32::try_from(d.as_millis()).unwrap_or(u32::MAX)
            });
        Some(left.clamp(1, COVER_CHECK_MS))
    }

    /// GPU 裝置重建後：舊的視窗與繪圖表面綁著舊裝置，全部丟掉（下次顯示時重新建立）。
    pub fn reset_gpu(&mut self) {
        self.active = None;
        self.surface = None;
        self.window = None;
    }
}

impl<T> ActiveToast<T> {
    /// 處理放開、拖曳與螢幕閱讀器的 Invoke（`FP-105`、`FP-91`）。按了「復原」時回傳 `payload`。
    fn apply_pointer(&mut self, input: &ToastInput, dt: Duration) -> Option<T> {
        let live = !self.timeline.finished();
        if input.invoked && live && self.layout.action.is_some() {
            return self.choose();
        }
        if self.drag.fling.is_some() {
            // 已經丟出去：不再接受操作
            return None;
        }
        if let Some(release) = input.release {
            self.begin_press();
            self.drag.pressing = false;
            #[allow(clippy::cast_precision_loss)]
            let pointer = (
                release.travel.0 as f32 / self.scale,
                release.travel.1 as f32 / self.scale,
            );
            let moved = self.drag.moved || pointer.0.hypot(pointer.1) >= toast_gesture::TAP_SLOP;
            let offset = (self.drag.base.0 + pointer.0, self.drag.base.1 + pointer.1);
            // 放開的位置也是一筆取樣：拖到一半停住再放開時速度為 0（不會被當成甩出）
            self.drag.held += dt;
            self.drag.velocity.push(self.drag.held, pointer);
            let velocity = self.drag.velocity.velocity();
            match toast_gesture::release_gesture((pointer, moved), offset, velocity, self.away) {
                ToastRelease::Tap if release.inside && live => {
                    #[allow(clippy::cast_precision_loss)]
                    let (x, y) = (
                        release.at.0 as f32 / self.scale,
                        release.at.1 as f32 / self.scale,
                    );
                    if self.layout.hits_action(x, y) {
                        return self.choose();
                    }
                    // 點在本體其他地方：關閉提示（復原仍可在 60 秒內從右鍵選單與系統匣執行）
                    self.close();
                }
                ToastRelease::Dismiss if live => self.fling_away(),
                _ => self.spring_back(velocity),
            }
            return None;
        }
        match input.drag.filter(|_| input.pressed) {
            Some(drag) if live => {
                self.begin_press();
                self.drag.held += dt;
                self.drag.velocity.push(self.drag.held, drag);
                self.drag.moved |= drag.0.hypot(drag.1) >= toast_gesture::TAP_SLOP;
                let band = toast_gesture::rubber_band(drag, self.away);
                self.drag.offset = (self.drag.base.0 + band.0, self.drag.base.1 + band.1);
                self.drag.fade = toast_gesture::drag_alpha(self.drag.offset, self.away);
            }
            // 拖曳中失去捕捉（沒有放開）：彈回原位
            _ if self.drag.pressing => {
                self.drag.pressing = false;
                self.spring_back((0.0, 0.0));
            }
            _ => {}
        }
        None
    }

    /// 按下（第一次看到這次按壓時）：從目前的位移接著拖，停止彈回（`C9`）。
    fn begin_press(&mut self) {
        if self.drag.pressing {
            return;
        }
        self.drag.pressing = true;
        self.drag.moved = false;
        self.drag.base = self.drag.offset;
        self.drag.held = Duration::ZERO;
        self.drag.velocity.clear();
        self.drag.spring = None;
    }

    /// 使用者按了「復原」：交回資料並開始淡出。
    fn choose(&mut self) -> Option<T> {
        let chosen = self.payload.take();
        self.timeline.dismiss();
        chosen
    }

    /// 點擊本體關閉提示：開始淡出（提示上的「復原」隨之消失；60 秒內仍可從右鍵選單與系統匣復原）。
    /// 視窗停在原處，往遠離卡片的方向漂移淡出。
    fn close(&mut self) {
        self.payload = None;
        self.timeline.dismiss();
    }

    /// 拖曳或甩出關閉：沿遠離卡片的方向再丟出 32 DIP，從拖曳時的淡化淡到 0（`FP-105`）。
    fn fling_away(&mut self) {
        self.close();
        self.drag.fling = Some((self.drag.offset, self.drag.fade, Duration::ZERO));
    }

    /// 從目前的位移以阻尼彈簧彈回原位（`velocity` 為放開速度，只取遠離卡片方向的分量：其他方向的
    /// 位移有橡皮筋抵抗，游標的速度不代表提示的速度）。系統關閉「動畫效果」時立即回到原位。
    fn spring_back(&mut self, velocity: (f32, f32)) {
        self.drag.fade = 1.0;
        if !self.motion {
            self.drag.offset = (0.0, 0.0);
            self.drag.spring = None;
        } else if self.drag.offset != (0.0, 0.0) {
            let along = velocity.0.mul_add(self.away.0, velocity.1 * self.away.1);
            let seed = (along * self.away.0, along * self.away.1);
            self.drag.spring = Some((self.drag.offset, seed, Duration::ZERO));
        }
    }

    /// 推進彈回原位。
    fn advance_spring(&mut self, dt: Duration) {
        if let Some((from, velocity, elapsed)) = self.drag.spring {
            let elapsed = elapsed + dt;
            self.drag.offset = toast_gesture::spring_back(from, velocity, elapsed);
            self.drag.spring =
                (elapsed < toast_gesture::SPRING_SETTLE).then_some((from, velocity, elapsed));
        }
    }

    /// 推進被丟出去的動畫：`None` = 沒有在丟；`Some(結束了)`。系統關閉「動畫效果」時停在放開的
    /// 位置只淡出（與進退場一致）。
    fn advance_fling(&mut self, dt: Duration) -> Option<bool> {
        let (from, fade_from, elapsed) = self.drag.fling?;
        let elapsed = elapsed + dt;
        let away = if self.motion { self.away } else { (0.0, 0.0) };
        let (offset, alpha) = toast_gesture::fling(from, away, fade_from, elapsed);
        self.drag.offset = offset;
        self.drag.fade = alpha;
        self.drag.fling = Some((from, fade_from, elapsed));
        Some(elapsed >= toast_gesture::FLING)
    }

    /// 這一幀的繪製內容。`frame` 為 `None` 時以靜止的外觀繪製（動態交給 DirectComposition）。
    fn packet(
        &self,
        (hover, pressed): (bool, bool),
        frame: Option<ToastMotion>,
    ) -> ToastPacket<'_> {
        let m = frame.unwrap_or(ToastMotion {
            alpha: 1.0,
            offset: (0.0, 0.0),
            scale: 1.0,
        });
        ToastPacket {
            layout: &self.layout,
            message: &self.content.message,
            action: self.content.action.as_deref(),
            detail: self.content.detail.as_deref(),
            dpi_scale: self.scale,
            screen_origin_px: self.body_origin_px,
            alpha: m.alpha,
            offset_x: m.offset.0,
            offset_y: m.offset.1,
            scale: m.scale,
            action_hover: hover,
            action_pressed: pressed,
            material: self.material,
            high_contrast: self.high_contrast,
            cache: Some(&self.cache),
        }
    }
}

/// 一幀的外觀：(內容的 (動作懸停, 按下), 動態)。
type FrameState = ((bool, bool), ToastMotion);

/// DirectComposition 路徑（`FP-100`）：內容以靜止外觀畫一次（懸停改變時重畫），進退場的位移、縮放與
/// 不透明度設定在視覺物件上。回傳是否需要提交。視覺物件不支援時改用 Direct2D 路徑。
fn render_composed<T>(
    surface: &mut WidgetSurface,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    wallpaper: Option<&WallpaperBlurCache>,
    active: &mut ActiveToast<T>,
    (content, frame): FrameState,
) -> Result<bool, deskkit_render::RenderError> {
    let motion_changed = active.last_motion.is_none_or(|m| motion_differs(m, frame));
    if motion_changed {
        let body = (active.layout.width, active.layout.height);
        if surface
            .apply_toast_motion(frame, body, active.scale)
            .is_err()
        {
            tracing::debug!("提示的視覺物件不支援 DirectComposition 動態，改以 Direct2D 逐幀重畫");
            active.composition = false;
            active.last_content = None;
            active.last_motion = None;
            return render_redrawn(surface, gpu, resources, wallpaper, active, (content, frame));
        }
        active.last_motion = Some(frame);
    }
    let content_changed = active.last_content != Some(content);
    if content_changed {
        active.last_content = Some(content);
        surface.draw_toast(gpu, resources, &active.packet(content, None), wallpaper)?;
    }
    Ok(motion_changed || content_changed)
}

/// Direct2D 路徑：外觀（含不透明度、位移與縮放）改變時整幀重畫。回傳是否需要提交。
fn render_redrawn<T>(
    surface: &mut WidgetSurface,
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    wallpaper: Option<&WallpaperBlurCache>,
    active: &mut ActiveToast<T>,
    (content, frame): FrameState,
) -> Result<bool, deskkit_render::RenderError> {
    let unchanged = active.last_content == Some(content)
        && active
            .last_motion
            .is_some_and(|m| !motion_differs(m, frame));
    if unchanged {
        return Ok(false);
    }
    active.last_content = Some(content);
    active.last_motion = Some(frame);
    surface.draw_toast(
        gpu,
        resources,
        &active.packet(content, Some(frame)),
        wallpaper,
    )?;
    Ok(true)
}

/// 兩幀的動態是否看得出差別（不透明度 0.002、位移 0.01 DIP、縮放 0.0005）。
fn motion_differs(a: ToastMotion, b: ToastMotion) -> bool {
    (a.alpha - b.alpha).abs() >= 0.002
        || (a.offset.0 - b.offset.0).abs() >= 0.01
        || (a.offset.1 - b.offset.1).abs() >= 0.01
        || (a.scale - b.scale).abs() >= 0.0005
}

/// 依文字量測提示的版面。
fn measure_layout(
    gpu: &SharedGpuDevice,
    resources: &PaintResourceCache,
    content: &ToastContent,
) -> ToastLayout {
    toast::layout(
        // 太長時以省略號截斷，膠囊寬度依截斷後實際的寬度（左右內距相等）
        resources.measure_trimmed_width(
            gpu,
            &content.message,
            MESSAGE_SIZE,
            MESSAGE_WEIGHT,
            toast::MESSAGE_MAX_W,
        ),
        content
            .action
            .as_deref()
            .map(|a| resources.measure_text_width(gpu, a, MESSAGE_SIZE, ACTION_WEIGHT)),
        // 說明換行時各行等寬（最後一行不會只剩幾個字）
        content.detail.as_deref().map(|d| {
            resources.measure_balanced_wrap(gpu, d, DETAIL_SIZE, 400, toast::DETAIL_MAX_W)
        }),
    )
}

/// 螢幕閱讀器朗讀的文字：主文字；有「復原」時接一句簡短的說明（`FP-91`），有一次性說明時再接在後面
/// （說明的手動換行改為空白）。
fn spoken_text(content: &ToastContent) -> String {
    let mut text = content.message.clone();
    if content.action.is_some() {
        text.push('。');
        text.push_str(deskkit_common::ui_copy::TOAST_UNDO_SPOKEN_HINT);
    }
    if let Some(detail) = content.detail.as_deref() {
        text.push('。');
        text.push_str(&detail.replace('\n', " "));
    }
    text
}

/// 提示顯示期間檢查前景遮蔽與全螢幕的間隔（毫秒）。
pub const COVER_CHECK_MS: u32 = 250;

/// 提示的高對比色：卡片是高對比主題（使用者選的或系統高對比）或系統開著高對比時用系統色。
fn high_contrast_for(theme: ThemeMode) -> Option<HighContrastPalette> {
    (theme == ThemeMode::HighContrast || deskkit_desktop::is_system_high_contrast())
        .then(HighContrastPalette::from_system)
}

/// 四捨五入成整數像素（可為負；拖曳位移用）。
#[allow(clippy::cast_possible_truncation)]
fn round_i32(value: f32) -> i32 {
    value.round() as i32
}

/// DIP × 縮放比換算成實體像素（四捨五入、至少 1）。
#[allow(clippy::cast_possible_truncation)]
fn px_i32(value: f32) -> i32 {
    (value.round() as i32).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spoken_text_mentions_undo_only_when_there_is_an_action() {
        let content = |action: bool, detail: Option<&str>| ToastContent {
            message: "已疊成堆疊".to_string(),
            action: action.then(|| "復原".to_string()),
            detail: detail.map(str::to_string),
        };
        assert_eq!(spoken_text(&content(false, None)), "已疊成堆疊");
        assert_eq!(
            spoken_text(&content(true, None)),
            "已疊成堆疊。可按「復原」還原這個操作"
        );
        assert_eq!(
            spoken_text(&content(true, Some("第一行\n第二行"))),
            "已疊成堆疊。可按「復原」還原這個操作。第一行 第二行"
        );
    }
}
