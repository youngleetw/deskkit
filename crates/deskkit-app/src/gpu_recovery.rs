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

use super::{ActiveWidget, CliOptions, RetryBackoff, backdrop_sync};

/// 重建後自動再打開管理中心的最短間隔：顯示卡反覆出錯時不讓視窗一直關閉又打開。
const MANAGER_REOPEN_INTERVAL: Duration = Duration::from_secs(60);

/// 管理中心因裝置遺失而關閉後，重建完成時要不要再打開。
#[derive(Default)]
pub(super) struct ManagerReopen {
    pub wanted: bool,
    last: Option<Instant>,
}

impl ManagerReopen {
    /// 取走要求；距離上次自動打開太近時不再打開（使用者仍可自己打開）。
    pub fn take(&mut self, now: Instant) -> bool {
        let reopen = std::mem::take(&mut self.wanted)
            && self
                .last
                .is_none_or(|last| now.duration_since(last) >= MANAGER_REOPEN_INTERVAL);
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
    for w in widgets.iter_mut() {
        w.surface = None;
    }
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

/// 有卡片還沒有繪圖表面。
pub(super) fn any_missing(widgets: &[ActiveWidget]) -> bool {
    widgets.iter().any(|w| w.surface.is_none())
}

/// 退避時間到了就補上還沒有表面的卡片（主迴圈與管理中心開啟時共用）。裝置又遺失時回傳原因。
pub(super) fn retry_missing(
    gpu: &SharedGpuDevice,
    widgets: &mut [ActiveWidget],
    retry: &mut RetryBackoff,
) -> Option<String> {
    let now = Instant::now();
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
            w.dirty = true;
            Ok(())
        },
    )
}

/// 逐一處理還缺的項目：一個失敗不影響其他的，只有裝置遺失才中止。回傳失敗的個數。
fn attach_each<T>(
    items: &mut [T],
    missing: impl Fn(&T) -> bool,
    mut attach: impl FnMut(&mut T) -> Result<(), RenderError>,
) -> Result<usize, RenderError> {
    let mut failed = 0;
    for item in items.iter_mut().filter(|item| missing(item)) {
        match attach(item) {
            Ok(()) => {}
            Err(err @ RenderError::DeviceLost(_)) => return Err(err),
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
            attach_each(cards, Option::is_none, |card| {
                let i = missing[n];
                n += 1;
                tries[i] += 1;
                if broken == Some(i) {
                    return Err(RenderError::DeviceInit("CreateTargetForHwnd".into()));
                }
                *card = Some(i);
                Ok(())
            })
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
    }

    #[test]
    fn losing_the_device_again_stops_the_round() {
        let mut cards = [None::<()>, None];
        let mut tries = 0;
        let result = attach_each(&mut cards, Option::is_none, |_| {
            tries += 1;
            Err(RenderError::DeviceLost("removed".into()))
        });
        assert!(matches!(result, Err(RenderError::DeviceLost(_))));
        assert_eq!(tries, 1);
    }
}
