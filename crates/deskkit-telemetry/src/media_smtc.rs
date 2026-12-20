//! Windows 11 原生 SMTC（System Media Transport Controls）媒體播放遙測與控制。
//!
//! 透過 `WinRT` `GlobalSystemMediaTransportControlsSessionManager` 免管理員權限讀取目前播放曲目、
//! 創作者、專輯、來源 App、播放狀態與進度，並提供上一首 / 播放暫停 / 下一首控制。

#![allow(unsafe_code)]

use deskkit_common::MediaSnapshot;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};

/// 媒體播放控制指令（經 Windows 11 SMTC 傳送至目前作用中的媒體會話）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaControlCommand {
    /// 切換播放 / 暫停
    PlayPause,
    /// 下一首
    Next,
    /// 上一首
    Previous,
}

/// 採集目前 Windows 11 SMTC 作用中媒體會話快照。
///
/// 嚴禁於 UI 執行緒直接呼叫（應由背景 `TelemetryWorker` 執行）；若目前無任何播放會話則回傳 `None`。
#[must_use]
pub(crate) fn sample_current_media() -> Option<MediaSnapshot> {
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .ok()?
        .get()
        .ok()?;
    let session = manager.GetCurrentSession().ok()?;

    let props = session.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
    let title = props.Title().map(|s| s.to_string()).unwrap_or_default();
    let artist = props.Artist().map(|s| s.to_string()).unwrap_or_default();
    let album = props
        .AlbumTitle()
        .map(|s| s.to_string())
        .unwrap_or_default();

    let raw_app = session
        .SourceAppUserModelId()
        .map(|s| s.to_string())
        .unwrap_or_default();
    let source_app = normalize_source_app_name(&raw_app);

    let is_playing = session
        .GetPlaybackInfo()
        .ok()
        .and_then(|info| info.PlaybackStatus().ok())
        .is_some_and(|st| st == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);

    let (position_secs, duration_secs) =
        session.GetTimelineProperties().ok().map_or((0, 0), |tl| {
            let start = tl.StartTime().map_or(0, |t| t.Duration);
            let end = tl.EndTime().map_or(0, |t| t.Duration);
            let pos = tl.Position().map_or(0, |t| t.Duration);
            (
                ticks_100ns_to_secs(pos.saturating_sub(start)),
                ticks_100ns_to_secs(end.saturating_sub(start)),
            )
        });

    if title.trim().is_empty() && artist.trim().is_empty() && source_app.is_empty() {
        return None;
    }

    Some(MediaSnapshot {
        title: title.trim().to_string(),
        artist: artist.trim().to_string(),
        album: album.trim().to_string(),
        source_app,
        is_playing,
        position_secs: if duration_secs > 0 {
            position_secs.min(duration_secs)
        } else {
            position_secs
        },
        duration_secs,
    })
}

/// 透過 Windows 11 SMTC 對目前作用中的媒體會話送出播放控制命令。
///
/// 回傳 `true` 代表命令已成功接受執行。
#[must_use]
pub fn control_media_playback(cmd: MediaControlCommand) -> bool {
    let Ok(op) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync() else {
        return false;
    };
    let Ok(manager) = op.get() else {
        return false;
    };
    let Ok(session) = manager.GetCurrentSession() else {
        return false;
    };

    match cmd {
        MediaControlCommand::PlayPause => session
            .TryTogglePlayPauseAsync()
            .ok()
            .and_then(|res| res.get().ok())
            .unwrap_or(false),
        MediaControlCommand::Next => session
            .TrySkipNextAsync()
            .ok()
            .and_then(|res| res.get().ok())
            .unwrap_or(false),
        MediaControlCommand::Previous => session
            .TrySkipPreviousAsync()
            .ok()
            .and_then(|res| res.get().ok())
            .unwrap_or(false),
    }
}

/// 將 `WinRT` `TimeSpan.Duration`（100 奈秒刻度）安全轉為秒數。
#[must_use]
pub fn ticks_100ns_to_secs(ticks: i64) -> u32 {
    if ticks <= 0 {
        return 0;
    }
    u32::try_from(ticks / 10_000_000).unwrap_or(u32::MAX)
}

/// 將 Windows `SourceAppUserModelId` 正規化為易讀的友善應用程式名稱。
#[must_use]
pub fn normalize_source_app_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("spotify") {
        return "Spotify".to_string();
    }
    if lower.contains("applemusic") || lower.contains("appleinc.applemusic") {
        return "Apple Music".to_string();
    }
    if lower.contains("itunes") {
        return "iTunes".to_string();
    }
    if lower.contains("chrome") {
        return "Chrome".to_string();
    }
    if lower.contains("msedge") || lower.contains("edge") {
        return "Edge".to_string();
    }
    if lower.contains("firefox") {
        return "Firefox".to_string();
    }
    if lower.contains("brave") {
        return "Brave".to_string();
    }
    if lower.contains("vlc") {
        return "VLC".to_string();
    }
    if lower.contains("foobar2000") {
        return "foobar2000".to_string();
    }
    if lower.contains("zune") || lower.contains("mediaplayer") {
        return "Media Player".to_string();
    }
    if lower.contains("youtube") {
        return "YouTube Music".to_string();
    }
    if lower.contains("tidal") {
        return "TIDAL".to_string();
    }
    if lower.contains("kkbox") {
        return "KKBOX".to_string();
    }

    // 擷取檔案名稱或 UWP AppID 前綴
    let base = trimmed
        .rsplit(['\\', '/', '!'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches(".exe")
        .trim_end_matches(".EXE");
    let clean = base.split('_').next().unwrap_or(base).trim();
    if clean.is_empty() {
        "Media".to_string()
    } else {
        clean.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_common_source_app_ids() {
        assert_eq!(normalize_source_app_name("Spotify.exe"), "Spotify");
        assert_eq!(
            normalize_source_app_name("AppleInc.AppleMusicWin_nzyj5cx40ttqa!App"),
            "Apple Music"
        );
        assert_eq!(normalize_source_app_name("msedge.exe"), "Edge");
        assert_eq!(
            normalize_source_app_name("C:\\Program Files\\Google\\Chrome\\chrome.exe"),
            "Chrome"
        );
        assert_eq!(
            normalize_source_app_name("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"),
            "Media Player"
        );
        assert_eq!(
            normalize_source_app_name("CustomPlayer.exe"),
            "CustomPlayer"
        );
        assert_eq!(normalize_source_app_name(""), "");
    }

    #[test]
    fn converts_100ns_ticks_safely() {
        assert_eq!(ticks_100ns_to_secs(-100), 0);
        assert_eq!(ticks_100ns_to_secs(0), 0);
        assert_eq!(ticks_100ns_to_secs(1_850_000_000), 185);
    }
}
