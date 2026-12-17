//! 桌面輕量提示的宿主端（`FP-69`；`FP-68` 的移除副本復原也用它）。
//!
//! 一次只顯示一則提示：新的提示直接取代舊的（舊的復原機會隨之失效，與 macOS 相同）。
//! 提示只知道「主文字／動作／說明」與一份不透明的 `payload`：使用者點了動作時原樣交回宿主，
//! 由宿主決定要做什麼（例如堆疊的一步復原）。視窗與繪圖表面在第一次顯示時才建立、之後重複使用；
//! 隱藏時不畫、不醒來，常駐成本為零。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_desktop::{RectI32, ToastShape, ToastWindow, Win32Hwnd};
use deskkit_render::toast::{
    self, ACTION_WEIGHT, DETAIL_SIZE, MESSAGE_SIZE, MESSAGE_WEIGHT, ToastLayout, ToastPacket,
    ToastTimeline,
};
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
    /// 本體左上角的螢幕座標（自模糊桌布裁切用）
    body_origin_px: (i32, i32),
    last_tick: Instant,
    /// 上次畫的 (不透明度, 動作懸停, 按下)；沒變就不重畫
    last_drawn: Option<(f32, bool, bool)>,
    hovered: bool,
    /// 提示在卡片下方（進場由下往上）；否則在上方（由上往下）
    below: bool,
    anchor: ToastAnchor,
    /// 這則提示的幾何與文字版面快取（第一幀建立）
    cache: ToastDrawCache,
    /// 高對比的系統色（顯示時讀取；系統設定改變時由 [`DesktopToast::refresh_system_colors`] 更新）
    high_contrast: Option<HighContrastPalette>,
    /// 系統的「動畫效果」開著（關閉時進退場只淡入淡出，不位移、不縮放）
    motion: bool,
}

/// 桌面輕量提示（見模組說明）。`T` 是點了動作時交回宿主的資料。
pub struct DesktopToast<T> {
    owner: Option<Win32Hwnd>,
    // 欄位依宣告順序釋放：先釋放提示狀態與繪圖表面（綁著視窗），最後才銷毀視窗
    active: Option<ActiveToast<T>>,
    surface: Option<WidgetSurface>,
    window: Option<ToastWindow>,
}

impl<T> DesktopToast<T> {
    /// 尚未建立視窗的提示（第一次 [`Self::show`] 時建立）。`owner` 為桌面宿主視窗。
    pub const fn new(owner: Option<Win32Hwnd>) -> Self {
        Self {
            owner,
            active: None,
            surface: None,
            window: None,
        }
    }

    /// 在卡片旁顯示提示，取代目前的提示。視窗或表面建立失敗時只記錄日誌並收起（提示是輔助資訊，
    /// 失敗不影響操作本身）。回傳是否已顯示。
    pub fn show(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &PaintResourceCache,
        content: ToastContent,
        anchor: ToastAnchor,
        lifetime: Duration,
        payload: Option<T>,
    ) -> bool {
        // 先收起舊的提示（視窗隱藏），新內容的第一幀提交後才再顯示：不會閃一下舊內容
        self.hide();
        let scale = anchor.scale.max(0.5);
        let layout = toast::layout(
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
        );
        let px = |dip: f32| px_i32(dip * scale);
        let (bw, bh) = (px(layout.width), px(layout.height));
        let outset = px(toast::SHADOW_OUTSET);
        let (card, work) = (anchor.rect, anchor.work_area);
        let (bx, by) = toast::place_near_card(
            (card.x, card.y, card.width, card.height),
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
        if !self.prepare_window(
            gpu,
            rect,
            ToastShape {
                body: RectI32::new(outset, outset, bw, bh),
                radius_px: layout.radius * scale,
            },
            anchor.layer,
        ) {
            self.hide();
            return false;
        }
        self.active = Some(ActiveToast {
            content,
            layout,
            timeline: ToastTimeline::new(lifetime),
            payload,
            scale,
            body_origin_px: (bx, by),
            last_tick: Instant::now(),
            last_drawn: None,
            hovered: false,
            below: by >= card.y + card.height,
            anchor,
            cache: ToastDrawCache::new(),
            high_contrast: system_high_contrast(),
            motion: deskkit_desktop::client_area_animations_enabled(),
        });
        // 第一幀（完全透明）提交後才顯示視窗
        if !self.draw(gpu, resources, None, false, false) {
            return false;
        }
        let above = self.active.as_ref().and_then(|a| a.anchor.layer);
        if let Some(window) = self.window.as_ref() {
            window.show(above);
        }
        true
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

    /// 每幀推進：處理懸停與點擊、推進時間軸並在外觀改變時重畫。使用者點了動作時回傳 `payload`
    /// （提示同時開始淡出）。
    pub fn tick(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &PaintResourceCache,
        wallpaper: Option<&WallpaperBlurCache>,
        now: Instant,
    ) -> Option<T> {
        let (window, active) = (self.window.as_mut()?, self.active.as_mut()?);
        let to_dip = |(x, y): (i32, i32)| {
            #[allow(clippy::cast_precision_loss)]
            let p = (x as f32 / active.scale, y as f32 / active.scale);
            p
        };
        let hover = window.hover_px().map(to_dip);
        let pressed = window.is_pressed();
        let mut chosen = None;
        if let Some((x, y)) = window.take_click_px().map(to_dip) {
            if active.layout.hits_action(x, y) && !active.timeline.finished() {
                chosen = active.payload.take();
                active.timeline.dismiss();
            }
        }
        let dt = now.saturating_duration_since(active.last_tick);
        active.last_tick = now;
        active.hovered = hover.is_some() || pressed;
        active.timeline.advance(dt, active.hovered);
        if active.timeline.finished() {
            self.hide();
            return chosen;
        }
        let action_hover = hover.is_some_and(|(x, y)| active.layout.hits_action(x, y));
        let action_pressed = pressed && action_hover;
        let _ = self.draw(gpu, resources, wallpaper, action_hover, action_pressed);
        chosen
    }

    /// 畫目前這一幀（外觀沒變時不畫）。繪製失敗時收起提示並回傳 `false`。
    fn draw(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &PaintResourceCache,
        wallpaper: Option<&WallpaperBlurCache>,
        action_hover: bool,
        action_pressed: bool,
    ) -> bool {
        let (Some(surface), Some(active)) = (self.surface.as_mut(), self.active.as_mut()) else {
            return false;
        };
        let alpha = active.timeline.alpha();
        let state = (alpha, action_hover, action_pressed);
        if active.last_drawn.is_some_and(|(a, h, p)| {
            (a - alpha).abs() < 0.002 && h == action_hover && p == action_pressed
        }) {
            return true;
        }
        active.last_drawn = Some(state);
        // 進場：朝最終位置移動 6 DIP（在卡片下方時由下往上）並由 0.97 放大到 1；
        // 退場：淡出並往遠離卡片的方向漂移 4 DIP（在下方時往下）
        let rest = if active.motion {
            1.0 - active.timeline.entrance()
        } else {
            0.0
        };
        let drift = if active.motion {
            toast::EXIT_DRIFT * active.timeline.exit()
        } else {
            0.0
        };
        let direction = if active.below { 1.0 } else { -1.0 };
        let shift = toast::ENTRANCE_SHIFT.mul_add(rest, drift);
        let packet = ToastPacket {
            layout: &active.layout,
            message: &active.content.message,
            action: active.content.action.as_deref(),
            detail: active.content.detail.as_deref(),
            dpi_scale: active.scale,
            screen_origin_px: active.body_origin_px,
            alpha,
            offset_y: direction * shift,
            scale: 1.0 - (1.0 - toast::ENTRANCE_SCALE) * rest,
            action_hover,
            action_pressed,
            high_contrast: active.high_contrast,
            cache: Some(&active.cache),
        };
        let drawn = surface
            .draw_toast(gpu, resources, &packet, wallpaper)
            .and_then(|()| gpu.commit());
        if let Err(err) = drawn {
            // 裝置遺失等：收起提示（主迴圈會重建 GPU 資源後呼叫 `reset_gpu`）
            tracing::debug!(error = %err, "桌面提示繪製失敗，已收起");
            self.hide();
            return false;
        }
        true
    }

    /// 立即收起（不淡出）；復原機會隨之失效。
    pub fn hide(&mut self) {
        if let Some(window) = self.window.as_mut() {
            window.hide();
        }
        self.active = None;
    }

    /// 系統的高對比設定或色彩改變（`WM_SETTINGCHANGE`）：重新讀取系統色並重畫。
    pub fn refresh_system_colors(&mut self) {
        if let Some(active) = self.active.as_mut() {
            active.high_contrast = system_high_contrast();
            active.motion = deskkit_desktop::client_area_animations_enabled();
            active.last_drawn = None;
        }
    }

    /// 開始淡出（例如隱藏全部小工具時）。
    pub fn dismiss(&mut self) {
        if let Some(active) = self.active.as_mut() {
            active.timeline.dismiss();
            active.payload = None;
        }
    }

    /// 是否正在淡入淡出（主迴圈以畫面更新率推進）。懸停不算：游標移動與離開都會送來視窗訊息
    /// 喚醒主迴圈，停在上面不動時不必逐幀重畫。
    pub fn is_animating(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|a| a.timeline.is_animating())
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

/// 提示顯示期間檢查前景遮蔽與全螢幕的間隔（毫秒）。
pub const COVER_CHECK_MS: u32 = 250;

/// 目前的高對比系統色（未開啟高對比時 `None`）。
fn system_high_contrast() -> Option<HighContrastPalette> {
    deskkit_desktop::is_system_high_contrast().then(HighContrastPalette::from_system)
}

/// DIP × 縮放比換算成實體像素（四捨五入、至少 1）。
#[allow(clippy::cast_possible_truncation)]
fn px_i32(value: f32) -> i32 {
    (value.round() as i32).max(1)
}
