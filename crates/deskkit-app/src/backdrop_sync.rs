//! 桌布、螢幕或系統透明效果改變時，讓桌面卡片的玻璃跟著更新。主迴圈與管理中心開啟期間的背景影格共用。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_desktop::{BackdropMode, MonitorDescriptor, RectI32, TrayCommand};
use deskkit_render::{SharedGpuDevice, WallpaperBlurCache};

use crate::wake_plan::{WakeInput, WakeReason};
use crate::{ActiveWidget, CliOptions, invalidate_all_widgets, primary_monitor_work_area};

/// 換桌布之後過多久再確認一次。通知送達時圖片可能還在寫入：讀不出來，或只讀到一半而沒有錯誤。
/// 沒有改變的桌布直接沿用，再確認一次只是查詢檔案的大小與時間。
const RECHECK_AFTER: Duration = Duration::from_secs(4);
/// 桌布的模糊程度。
const BLUR_SIGMA: f32 = 28.0;

/// 需要更新玻璃的系統通知；管理中心開著時也要立即處理。
#[must_use]
pub const fn is_backdrop_command(cmd: TrayCommand) -> bool {
    matches!(
        cmd,
        TrayCommand::WallpaperChanged
            | TrayCommand::DesktopKeyChanged
            | TrayCommand::DisplayTopologyChanged
    )
}

/// 卡片目前是依哪一種狀態畫的，以及何時再確認桌布。
pub struct BackdropSync {
    recheck_at: Option<Instant>,
    transparency: bool,
}

impl BackdropSync {
    #[must_use]
    pub fn new() -> Self {
        Self {
            recheck_at: None,
            transparency: deskkit_common::system_prefs::current().transparency,
        }
    }

    /// 下一次確認的時間（不必確認時為 `None`）。
    #[must_use]
    pub const fn next_due(&self) -> Option<Instant> {
        self.recheck_at
    }

    /// 主迴圈的到期時間。暫停中（隱藏、鎖定、睡眠、全螢幕）不確認桌布，也就不能為它醒來；恢復後立即補上。
    #[must_use]
    pub const fn wake_input(&self) -> WakeInput {
        WakeInput::active(self.recheck_at, WakeReason::Wallpaper)
    }

    /// 重新讀取桌面的桌布；`previous` 必須是同一個 GPU 裝置建立的。
    pub fn build(
        &mut self,
        opts: &CliOptions,
        gpu: &SharedGpuDevice,
        area: RectI32,
        previous: Option<&WallpaperBlurCache>,
    ) -> Option<WallpaperBlurCache> {
        let built = Self::read(opts, gpu, area, previous);
        self.schedule(
            opts.backdrop == BackdropMode::SelfBlurredWallpaper,
            Instant::now(),
        );
        built
    }

    fn read(
        opts: &CliOptions,
        gpu: &SharedGpuDevice,
        area: RectI32,
        previous: Option<&WallpaperBlurCache>,
    ) -> Option<WallpaperBlurCache> {
        if opts.backdrop != BackdropMode::SelfBlurredWallpaper {
            return None;
        }
        let built = WallpaperBlurCache::build_from_desktop(
            gpu,
            u32::try_from(area.width).unwrap_or(1920),
            u32::try_from(area.height).unwrap_or(1080),
            BLUR_SIGMA,
            previous,
        );
        if let Some(reason) = &built.failure {
            tracing::warn!(%reason, "有桌布讀不出來，那個螢幕先沿用原本的");
        }
        built.cache
    }

    /// 剛換過桌布就排一次確認；確認時沒有再變，就等下一次系統通知。
    fn schedule(&mut self, replaced: bool, now: Instant) {
        self.recheck_at = replaced.then(|| now + RECHECK_AFTER);
    }

    /// 桌布或螢幕可能改變：真的不同時才重建模糊桌布並重畫所有卡片（字色依新桌布重選）。
    pub fn refresh(
        &mut self,
        opts: &CliOptions,
        gpu: &SharedGpuDevice,
        monitors: &[MonitorDescriptor],
        wallpaper: &mut Option<WallpaperBlurCache>,
        widgets: &mut [ActiveWidget],
    ) {
        if opts.backdrop == BackdropMode::SelfBlurredWallpaper
            && !wallpaper
                .as_ref()
                .is_some_and(WallpaperBlurCache::is_current)
        {
            self.replace(opts, gpu, monitors, wallpaper, widgets, false);
        }
    }

    /// 時間到了就再確認一次桌布。
    pub fn recheck_if_due(
        &mut self,
        opts: &CliOptions,
        gpu: &SharedGpuDevice,
        monitors: &[MonitorDescriptor],
        wallpaper: &mut Option<WallpaperBlurCache>,
        widgets: &mut [ActiveWidget],
    ) {
        if self.recheck_at.is_some_and(|at| Instant::now() >= at) {
            self.replace(opts, gpu, monitors, wallpaper, widgets, true);
        }
    }

    fn replace(
        &mut self,
        opts: &CliOptions,
        gpu: &SharedGpuDevice,
        monitors: &[MonitorDescriptor],
        wallpaper: &mut Option<WallpaperBlurCache>,
        widgets: &mut [ActiveWidget],
        is_recheck: bool,
    ) {
        let area = monitors
            .first()
            .map_or_else(primary_monitor_work_area, |m| m.bounds);
        let next = Self::read(opts, gpu, area, wallpaper.as_ref());
        let unchanged = match (wallpaper.as_ref(), next.as_ref()) {
            (Some(old), Some(new)) => old.same_pictures(new),
            (None, None) => true,
            _ => false,
        };
        self.schedule(!is_recheck || !unchanged, Instant::now());
        *wallpaper = next;
        if !unchanged {
            invalidate_all_widgets(widgets);
        }
    }

    /// Windows 的「透明效果」開關改變時重畫所有卡片。
    ///
    /// 與上次畫的狀態比較，而不是與重讀設定前比較：設定可能已在別處（管理中心視窗）先重讀過。
    pub fn follow_transparency(&mut self, widgets: &mut [ActiveWidget]) {
        if self.transparency_changed(deskkit_common::system_prefs::current().transparency) {
            invalidate_all_widgets(widgets);
        }
    }

    const fn transparency_changed(&mut self, now: bool) -> bool {
        let changed = self.transparency != now;
        self.transparency = now;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wake_plan::next_wait;

    #[test]
    fn wallpaper_and_display_changes_are_taken_while_the_manager_is_open() {
        let queue = [
            TrayCommand::WallpaperChanged,
            TrayCommand::OpenManager,
            TrayCommand::DesktopKeyChanged,
            TrayCommand::DisplayTopologyChanged,
            TrayCommand::Quit,
        ];
        let later: Vec<TrayCommand> = queue
            .into_iter()
            .filter(|c| !is_backdrop_command(*c))
            .collect();
        assert_eq!(later, vec![TrayCommand::OpenManager, TrayCommand::Quit]);
    }

    #[test]
    fn a_new_wallpaper_is_checked_again_until_it_stops_changing() {
        let now = Instant::now();
        let mut sync = BackdropSync::new();
        assert_eq!(sync.next_due(), None);
        sync.schedule(true, now);
        assert_eq!(sync.next_due(), Some(now + RECHECK_AFTER));
        // 確認時沒有再變：不留計時器，直到下一次桌布通知
        sync.schedule(false, now);
        assert_eq!(sync.next_due(), None);
    }

    #[test]
    fn a_due_check_does_not_wake_a_paused_desktop() {
        let now = Instant::now();
        let mut sync = BackdropSync::new();
        sync.schedule(true, now);
        let due = now + RECHECK_AFTER;
        // 鎖定或全螢幕時到期：不醒來（否則主迴圈會一直空轉）；恢復後立即處理
        assert_eq!(next_wait(due, true, &[sync.wake_input()]), None);
        assert_eq!(
            next_wait(due, false, &[sync.wake_input()]),
            Some((Duration::ZERO, WakeReason::Wallpaper))
        );
    }

    #[test]
    fn switching_transparency_is_noticed_even_if_the_prefs_were_already_reread() {
        let mut sync = BackdropSync {
            recheck_at: None,
            transparency: true,
        };
        assert!(!sync.transparency_changed(true));
        assert!(sync.transparency_changed(false));
        assert!(!sync.transparency_changed(false), "同一次改變只重畫一次");
        assert!(sync.transparency_changed(true));
    }
}
