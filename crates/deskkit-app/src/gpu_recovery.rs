//! GPU 裝置遺失後的重建：共用裝置、繪圖資源、自模糊桌布與每張卡片的繪圖表面。
//!
//! Windows 規定一個視窗同時只能有一個合成目標，所以**先釋放所有舊表面，再建立新的**。個別卡片建立失敗時
//! 只有那一張暫時沒有表面（繪製時略過），其他卡片照常顯示，之後依退避時間只補那幾張。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use anyhow::Result;
use deskkit_desktop::RectI32;
use deskkit_render::{
    FrameDiffCache, PaintResourceCache, RenderError, SharedGpuDevice, WallpaperBlurCache,
    WidgetSurface,
};

use super::draw_fault::DrawFault;
use super::{ActiveWidget, CliOptions, RetryBackoff, backdrop_sync};

/// 重建後自動再打開管理中心的最短間隔：顯示卡反覆出錯時不讓視窗一直關閉又打開。
const MANAGER_REOPEN_INTERVAL: Duration = Duration::from_secs(60);
/// 等待重試的時間：第一次、以及每次加倍後的上限。
const RETRY_BASE: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// 重建後撐過這麼久才算穩定；在那之前又遺失，下一次重建要等得更久。
const STABLE_AFTER: Duration = Duration::from_secs(60);

/// 重建裝置與補上個別卡片的時程。
pub(super) struct Recovery {
    rebuild: RetryBackoff,
    attach: RetryBackoff,
    rebuilt_at: Option<Instant>,
}

impl Default for Recovery {
    fn default() -> Self {
        Self {
            rebuild: RetryBackoff::new(RETRY_BASE, RETRY_MAX),
            attach: RetryBackoff::new(RETRY_BASE, RETRY_MAX),
            rebuilt_at: None,
        }
    }
}

impl Recovery {
    /// 每一幀之後：記下剛發現的裝置遺失（`found`），否則補上還沒有表面的卡片。
    pub fn watch(
        &mut self,
        gpu: &SharedGpuDevice,
        widgets: &mut [ActiveWidget],
        lost: &mut Option<String>,
        found: Option<String>,
    ) {
        if lost.is_some() {
            return;
        }
        let now = Instant::now();
        *lost = found.or_else(|| retry_missing(gpu, widgets, &mut self.attach, now));
        if let Some(reason) = lost {
            let wait = self.lost(now);
            tracing::warn!(reason = %reason, wait_ms = wait.as_millis(), "偵測到 GPU 裝置遺失，將重建所有表面");
        }
    }

    /// 裝置剛遺失：回傳要等多久才重建。上次重建後穩定了一段時間就立即重建。
    fn lost(&mut self, now: Instant) -> Duration {
        match self.rebuilt_at.take() {
            Some(at) if now.duration_since(at) < STABLE_AFTER => self.rebuild.record_failure(now),
            _ => {
                self.rebuild.record_success();
                Duration::ZERO
            }
        }
    }

    pub fn rebuild_due(&self, now: Instant) -> bool {
        self.rebuild.due(now)
    }

    /// 使用者在等：這一次不再等待（之後的間隔照樣加長）。
    pub const fn rush(&mut self) {
        self.rebuild.next_at = None;
    }

    pub fn rebuild_failed(&mut self, now: Instant) -> Duration {
        self.rebuild.record_failure(now)
    }

    /// 重建完成；`missing` 為還有卡片沒有表面。
    pub fn rebuilt(&mut self, missing: bool, now: Instant) {
        self.rebuilt_at = Some(now);
        self.attach.record_success();
        if missing {
            let _ = self.attach.record_failure(now);
        }
    }

    /// 主迴圈下一次要為重建、補上表面或重畫失敗的卡片醒來的時間。
    pub fn next_due(&self, lost: bool, widgets: &[ActiveWidget], now: Instant) -> Option<Instant> {
        if lost {
            return Some(self.rebuild.next_due(now));
        }
        if any_missing(widgets) {
            return Some(self.attach.next_due(now));
        }
        widgets
            .iter()
            .filter(|w| !w.covered && !w.behind.hidden())
            .flat_map(|w| [w.draw_fault.next_retry(), w.content_fault.next_retry()])
            .flatten()
            .min()
    }
}

/// 管理中心因裝置遺失而關閉後，重建完成時要不要再打開。
#[derive(Default)]
pub(super) struct ManagerReopen {
    pub wanted: bool,
    /// 使用者在重建完成前要求打開：不受間隔限制
    pub asked: bool,
    last: Option<Instant>,
}

impl ManagerReopen {
    /// 取走要求；距離上次自動打開太近時不再打開（使用者仍可自己打開）。
    pub fn take(&mut self, now: Instant) -> bool {
        let reopen = std::mem::take(&mut self.wanted)
            && self
                .last
                .is_none_or(|last| now.duration_since(last) >= MANAGER_REOPEN_INTERVAL);
        let reopen = std::mem::take(&mut self.asked) || reopen;
        if reopen {
            self.last = Some(now);
        }
        reopen
    }
}

/// 重建後的共用資源。
pub(super) struct Rebuilt {
    pub gpu: SharedGpuDevice,
    pub paint_resources: PaintResourceCache,
    pub wallpaper: Option<WallpaperBlurCache>,
}

/// 重建共用裝置、繪圖資源、自模糊桌布與所有卡片的表面。`Ok` 時仍可能有卡片沒有表面
/// （見 [`any_missing`]），由 [`retry_missing`] 補上。
pub(super) fn rebuild(
    opts: &CliOptions,
    wallpaper_area: RectI32,
    backdrop_sync: &mut backdrop_sync::BackdropSync,
    widgets: &mut [ActiveWidget],
) -> Result<Rebuilt> {
    widgets.iter_mut().for_each(detach);
    let gpu = SharedGpuDevice::new()?;
    let paint_resources = PaintResourceCache::new(&gpu);
    // 舊的桌布屬於遺失的裝置，不能沿用
    let wallpaper = backdrop_sync.build(opts, &gpu, wallpaper_area, None);
    attach_missing(&gpu, widgets)?;
    Ok(Rebuilt {
        gpu,
        paint_resources,
        wallpaper,
    })
}

/// 放掉一張卡片的表面。
fn detach(w: &mut ActiveWidget) {
    w.surface = None;
}

/// 有卡片還沒有繪圖表面。
pub(super) fn any_missing(widgets: &[ActiveWidget]) -> bool {
    widgets.iter().any(|w| w.surface.is_none())
}

/// 退避時間到了就補上還沒有表面的卡片。裝置又遺失時回傳原因。
fn retry_missing(
    gpu: &SharedGpuDevice,
    widgets: &mut [ActiveWidget],
    retry: &mut RetryBackoff,
    now: Instant,
) -> Option<String> {
    if !any_missing(widgets) || !retry.due(now) {
        return None;
    }
    match attach_missing(gpu, widgets) {
        Ok(0) => retry.record_success(),
        Ok(_) => {
            let _ = retry.record_failure(now);
        }
        Err(err) => return Some(err.to_string()),
    }
    None
}

/// 為沒有表面的卡片建立表面並整張重繪；回傳仍然沒有的張數。
///
/// # Errors
/// 裝置又遺失時回傳 [`RenderError::DeviceLost`]：再試其他卡片沒有意義，要重建裝置。
fn attach_missing(
    gpu: &SharedGpuDevice,
    widgets: &mut [ActiveWidget],
) -> Result<usize, RenderError> {
    attach_each(
        widgets,
        |w| w.surface.is_none(),
        |w| {
            let (width, height) = w.window.surface_size_px();
            w.surface = Some(WidgetSurface::attach(gpu, w.window.hwnd(), width, height)?);
            w.diff_cache = FrameDiffCache::default();
            w.draw_fault = DrawFault::default();
            w.dirty = true;
            // 被管理中心擋住也先畫一次，不留下空白的卡片
            w.behind.repaint(Instant::now());
            Ok(())
        },
        detach,
    )
}

/// 逐一處理還缺的項目：一個失敗不影響其他的，只有裝置遺失才中止，並全部放掉（剛建立的也屬於遺失的裝置，
/// 留著會占住視窗）。回傳失敗的個數。
fn attach_each<T>(
    items: &mut [T],
    missing: impl Fn(&T) -> bool,
    mut attach: impl FnMut(&mut T) -> Result<(), RenderError>,
    detach: impl FnMut(&mut T),
) -> Result<usize, RenderError> {
    let mut failed = 0;
    for item in items.iter_mut().filter(|item| missing(item)) {
        match attach(item) {
            Ok(()) => {}
            Err(err @ RenderError::DeviceLost(_)) => {
                items.iter_mut().for_each(detach);
                return Err(err);
            }
            Err(err) => {
                tracing::warn!(error = %err, "卡片的繪圖表面建立失敗，稍後重試");
                failed += 1;
            }
        }
    }
    Ok(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_failed_card_is_retried_without_losing_the_others() {
        let mut cards = [None, None, None];
        let mut tries = [0; 3];
        let mut attempt = |cards: &mut [Option<usize>], broken: Option<usize>| {
            let mut n = 0;
            let missing: Vec<usize> = (0..cards.len()).filter(|i| cards[*i].is_none()).collect();
            attach_each(
                cards,
                Option::is_none,
                |card| {
                    let i = missing[n];
                    n += 1;
                    tries[i] += 1;
                    if broken == Some(i) {
                        return Err(RenderError::DeviceInit("CreateTargetForHwnd".into()));
                    }
                    *card = Some(i);
                    Ok(())
                },
                |card| *card = None,
            )
        };
        // 中間那張失敗：後面的照常建立
        assert!(matches!(attempt(&mut cards, Some(1)), Ok(1)));
        assert_eq!(cards, [Some(0), None, Some(2)]);
        // 重試只碰還缺的那張
        assert!(matches!(attempt(&mut cards, None), Ok(0)));
        assert_eq!(cards, [Some(0), Some(1), Some(2)]);
        assert_eq!(tries, [1, 2, 1]);
    }

    #[test]
    fn the_manager_reopens_once_but_never_flaps() {
        let mut reopen = ManagerReopen::default();
        let start = Instant::now();
        assert!(!reopen.take(start), "沒有因此關閉過");
        reopen.wanted = true;
        assert!(reopen.take(start));
        assert!(!reopen.take(start));
        reopen.wanted = true;
        assert!(!reopen.take(start + Duration::from_secs(5)));
        reopen.wanted = true;
        assert!(reopen.take(start + MANAGER_REOPEN_INTERVAL));
        // 使用者自己要求的一定打開
        reopen.asked = true;
        assert!(reopen.take(start + MANAGER_REOPEN_INTERVAL));
        assert!(!reopen.take(start + MANAGER_REOPEN_INTERVAL * 2));
    }

    #[test]
    fn losing_the_device_again_leaves_no_surface_behind() {
        // 第一張已接上新裝置，第二張發現它又遺失：全部放掉，下一次重建才接得上
        let mut cards = [None, None, None];
        let mut tries = 0;
        let result = attach_each(
            &mut cards,
            Option::is_none,
            |card| {
                tries += 1;
                if tries == 2 {
                    return Err(RenderError::DeviceLost("removed".into()));
                }
                *card = Some(tries);
                Ok(())
            },
            |card| *card = None,
        );
        assert!(matches!(result, Err(RenderError::DeviceLost(_))));
        assert_eq!((tries, cards), (2, [None, None, None]));
    }

    #[test]
    fn an_unstable_adapter_is_rebuilt_less_and_less_often() {
        let mut recovery = Recovery::default();
        let mut now = Instant::now();
        assert_eq!(recovery.lost(now), Duration::ZERO, "第一次立即重建");
        let mut waits = Vec::new();
        for _ in 0..7 {
            assert!(recovery.rebuild_due(now));
            recovery.rebuilt(false, now);
            // 重建成功後馬上又遺失
            let wait = recovery.lost(now);
            assert!(!recovery.rebuild_due(now));
            waits.push(wait.as_secs());
            now += wait;
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30]);
        // 使用者要打開管理中心：這一次不等
        recovery.rebuilt(false, now);
        let _ = recovery.lost(now);
        recovery.rush();
        assert!(recovery.rebuild_due(now));
        // 撐過一段時間：下一次又立即重建
        recovery.rebuilt(false, now);
        now += STABLE_AFTER;
        assert_eq!(recovery.lost(now), Duration::ZERO);
        assert!(recovery.rebuild_due(now));
        recovery.rebuilt(false, now);
        assert_eq!(recovery.lost(now), RETRY_BASE);
    }
}
