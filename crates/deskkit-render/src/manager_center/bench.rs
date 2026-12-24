//! 量測用：沒有視窗的管理中心（`--bench-thumbnails --bench-scenario manager-…`）。
//!
//! 執行與實機相同的影格、縮圖排程與繪製（[`WindowRuntime::pump_frame`]、[`WindowRuntime::redraw`]），只把
//! 合成表面換成離屏位圖、計時器換成迴圈裡的期限。每次重畫都等繪圖裝置畫完才算完成。

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_U, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_MAP_OPTIONS_READ, ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
};

use super::{
    EditColorTable, HostMetrics, MANAGER_RADIUS_DIP, ManagerCenterInput, ManagerHostEvent,
    ManagerUiState, Presenter, SHADOW_MARGIN_DIP, WindowRuntime, clamp_manager_window_dip,
    compute_max_content_scroll, gallery_runtime, paint_manager_window, shelf_drag,
};
use crate::RenderError;
use crate::device::{SharedGpuDevice, classify_dx_error};

/// `SetTimer` 的 8 ms 在預設時鐘解析度下實際觸發的間隔。
const TIMER_TICK: Duration = Duration::from_micros(15_600);
/// 滾輪每一格之間的時間。
const WHEEL_GAP: Duration = Duration::from_millis(60);
/// 滑鼠移動之間的時間。
const MOVE_GAP: Duration = Duration::from_millis(16);

/// 離屏的視窗內容。
pub(super) struct Canvas {
    ctx: ID2D1DeviceContext,
    target: ID2D1Bitmap1,
    /// 讀回一個像素：等繪圖裝置畫完
    probe: ID2D1Bitmap1,
    /// 每次重畫的開始與畫完
    frames: RefCell<Vec<(Instant, Instant)>>,
}

impl Canvas {
    fn new(gpu: &SharedGpuDevice, width: u32, height: u32, dpi: f32) -> Result<Self, RenderError> {
        // SAFETY: 於共用裝置建立裝置內容與位圖；屬性結構在呼叫期間有效。
        unsafe {
            let ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| classify_dx_error("CreateDeviceContext(bench)", &e))?;
            let bitmap = |width, height, options: D2D1_BITMAP_OPTIONS| {
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dpi,
                    dpiY: dpi,
                    bitmapOptions: options,
                    ..Default::default()
                };
                ctx.CreateBitmap(D2D_SIZE_U { width, height }, None, 0, &raw const props)
                    .map_err(|e| classify_dx_error("CreateBitmap(bench)", &e))
            };
            let target = bitmap(width, height, D2D1_BITMAP_OPTIONS_TARGET)?;
            let read = D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW;
            let probe = bitmap(1, 1, read)?;
            ctx.SetTarget(&target);
            ctx.SetDpi(dpi, dpi);
            Ok(Self {
                ctx,
                target,
                probe,
                frames: RefCell::new(Vec::new()),
            })
        }
    }

    /// 畫一次並等它畫完。
    pub(super) fn draw(
        &self,
        gpu: &SharedGpuDevice,
        ui: &mut ManagerUiState,
    ) -> Result<(), RenderError> {
        let began = Instant::now();
        // SAFETY: `BeginDraw`/`EndDraw` 與 `Map`/`Unmap` 成對；讀回的範圍在目標之內。
        unsafe {
            self.ctx.BeginDraw();
            let painted = paint_manager_window(&self.ctx, gpu, ui, false);
            let ended = self.ctx.EndDraw(None, None);
            let from = D2D_RECT_U {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1,
            };
            if self
                .probe
                .CopyFromBitmap(None, &self.target, Some(&raw const from))
                .is_ok()
                && self.probe.Map(D2D1_MAP_OPTIONS_READ).is_ok()
            {
                let _ = self.probe.Unmap();
            }
            self.frames.borrow_mut().push((began, Instant::now()));
            painted?;
            ended.map_err(|e| classify_dx_error("EndDraw(bench)", &e))
        }
    }
}

/// 量測期間模擬的操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerBenchAct {
    /// 不操作
    Idle,
    /// 連續轉動滾輪：到底後往回
    Scroll,
    /// 滑鼠在卡片上移動
    Hover,
}

/// 一段量測的結果。
#[derive(Debug, Clone, Default)]
pub struct ManagerBenchReport {
    /// 每次重畫視窗花的時間（毫秒，含繪圖裝置畫完）
    pub cost_ms: Vec<f64>,
    /// 前後兩次畫面之間隔多久（毫秒）
    pub interval_ms: Vec<f64>,
    /// 迴圈推進幾次影格
    pub ticks: usize,
    /// 迴圈每一輪最長佔住多久（毫秒）
    pub longest_turn_ms: f64,
}

/// 沒有視窗的管理中心。
pub struct ManagerBench<'a, 'b> {
    runtime: WindowRuntime<'a, 'b>,
    down: bool,
    turns: u32,
}

impl<'a, 'b> ManagerBench<'a, 'b> {
    /// 在分頁 `tab` 開啟（還沒有任何縮圖），並畫出第一個畫格。
    ///
    /// # Errors
    /// 離屏位圖無法建立時回傳 [`RenderError`]。
    pub fn open(
        gpu: &'a SharedGpuDevice,
        input: &ManagerCenterInput,
        tab: usize,
        scale: f32,
        on_event: &'b mut dyn FnMut(ManagerHostEvent<'_>) -> bool,
    ) -> Result<Self, RenderError> {
        let (width, height) = clamp_manager_window_dip(input.window_size_dip);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let px = |dip: f32| (dip * scale).round().max(1.0) as u32;
        let canvas = Canvas::new(gpu, px(width), px(height), scale * 96.0)?;
        let mut ui = ManagerUiState::from_input(input, true, tab);
        ui.window_width_dip = width;
        ui.window_height_dip = height;
        ui.window_active = true;
        let mut runtime = WindowRuntime {
            gpu,
            presenter: Presenter::Offscreen(canvas),
            shadow_hwnd: None,
            metrics: HostMetrics {
                card_width: width,
                card_height: height,
                margin: SHADOW_MARGIN_DIP,
                radius: MANAGER_RADIUS_DIP,
                scale,
            },
            ui,
            dpi_scale: scale,
            ui_zoom: 1.0,
            zoom_resizing: false,
            on_event,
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
            thumb_clock: gallery_runtime::ThumbClock::new(Instant::now()),
            shelf_drag: shelf_drag::ShelfDrag::default(),
        };
        runtime.redraw(HWND::default());
        Ok(Self {
            runtime,
            down: true,
            turns: 0,
        })
    }

    /// 看得見與附近的縮圖都做好了。
    #[must_use]
    pub fn settled(&self) -> bool {
        !self.runtime.ui.thumbnails_outstanding() && !self.runtime.ui.animating
    }

    /// 有幾張縮圖（含失敗）。
    #[must_use]
    pub fn thumbnails(&self) -> usize {
        self.runtime.ui.thumbs.len()
    }

    /// 執行 `act` 一段時間。
    pub fn run(&mut self, act: ManagerBenchAct, length: Duration) -> ManagerBenchReport {
        let start = Instant::now();
        let hwnd = HWND::default();
        self.take_frames();
        let mut report = ManagerBenchReport::default();
        let mut next_input = start;
        let mut next_timer: Option<Instant> = None;
        while start.elapsed() < length {
            let turn = Instant::now();
            drain_messages();
            if act != ManagerBenchAct::Idle && turn >= next_input {
                next_input = turn
                    + match act {
                        ManagerBenchAct::Scroll => WHEEL_GAP,
                        _ => MOVE_GAP,
                    };
                self.input(act);
            }
            if self.runtime.ui.animating {
                let due = *next_timer.get_or_insert(turn + TIMER_TICK);
                if Instant::now() >= due {
                    // 與 `WM_TIMER` 相同：錯過的不補
                    next_timer = Some(Instant::now() + TIMER_TICK);
                    self.runtime.ui.step_animations(Instant::now());
                    self.runtime.redraw(hwnd);
                }
            } else {
                next_timer = None;
            }
            let frame = self.runtime.pump_frame(hwnd);
            report.ticks += 1;
            report.longest_turn_ms = report.longest_turn_ms.max(ms(turn.elapsed()));
            let now = Instant::now();
            let mut wait = Duration::from_millis(u64::from(frame.wait_ms.min(1_000)));
            if act != ManagerBenchAct::Idle {
                wait = wait.min(next_input.saturating_duration_since(now));
            }
            if let Some(due) = next_timer {
                wait = wait.min(due.saturating_duration_since(now));
            }
            wait = wait.min((start + length).saturating_duration_since(now));
            wait_for_messages(wait);
        }
        let frames = self.take_frames();
        report.cost_ms = frames.iter().map(|(a, b)| ms(*b - *a)).collect();
        report.interval_ms = frames
            .iter()
            .zip(frames.iter().skip(1))
            .map(|((_, a), (_, b))| ms(*b - *a))
            .collect();
        report
    }

    fn take_frames(&self) -> Vec<(Instant, Instant)> {
        match &self.runtime.presenter {
            Presenter::Offscreen(canvas) => canvas.frames.take(),
            _ => Vec::new(),
        }
    }

    fn input(&mut self, act: ManagerBenchAct) {
        let hwnd = HWND::default();
        self.turns = self.turns.wrapping_add(1);
        if act == ManagerBenchAct::Scroll {
            let max = compute_max_content_scroll(&self.runtime.ui);
            let at = self.runtime.ui.content_scroll.target;
            if self.down && at >= max - 0.5 {
                self.down = false;
            } else if !self.down && at <= 0.5 {
                self.down = true;
            }
            self.runtime
                .wheel_scroll(hwnd, false, if self.down { 32.0 } else { -32.0 });
            return;
        }
        // 滑過右側內容的一條斜線
        #[allow(clippy::cast_precision_loss)]
        let t = (self.turns % 240) as f32 / 240.0;
        let ui = &mut self.runtime.ui;
        let at = (
            260.0 + (ui.window_width_dip - 300.0) * t,
            120.0 + (ui.window_height_dip - 160.0) * (1.0 - (2.0 * t - 1.0).abs()),
        );
        let hovered = ui.hit_at(at.0, at.1);
        let outline = ui.point_shelf_card(hovered.as_ref(), at, Instant::now());
        if hovered != ui.hovered || outline {
            ui.hovered = hovered;
            self.runtime.redraw(hwnd);
        }
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

fn drain_messages() {
    let mut msg = MSG::default();
    // SAFETY: `msg` 在呼叫期間有效；只取出本執行緒的訊息。
    unsafe {
        while PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&raw const msg);
        }
    }
}

fn wait_for_messages(wait: Duration) {
    let ms = u32::try_from(wait.as_millis()).unwrap_or(1_000);
    // SAFETY: 沒有傳入任何控制代碼，只等本執行緒的訊息。
    unsafe {
        let _ = MsgWaitForMultipleObjects(None, false, ms, QS_ALLINPUT);
    }
}
