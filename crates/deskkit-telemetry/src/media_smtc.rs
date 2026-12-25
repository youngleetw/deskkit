//! Windows 11 原生 SMTC（System Media Transport Controls）媒體播放遙測與控制。
//!
//! 透過 `WinRT` `GlobalSystemMediaTransportControlsSessionManager` 免管理員權限讀取目前播放曲目、
//! 創作者、專輯、來源 App、播放狀態與進度，並提供上一首 / 播放暫停 / 下一首控制。

#![allow(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use deskkit_common::MediaSnapshot;
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};

use crate::media_names::{Names, Signs};
use crate::media_watch::MediaSignal;

/// 沒有播放器時多久重新連線一次：媒體服務重新啟動後，舊的連線不會再有工作階段。
const RECONNECT: Duration = Duration::from_secs(60);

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

/// 換成另一個播放器時的通知；丟棄時解除。
struct ManagerHook {
    manager: Manager,
    token: Option<i64>,
    since: Instant,
}

impl ManagerHook {
    fn connect(signal: Option<&Arc<MediaSignal>>) -> Option<Self> {
        let manager = Manager::RequestAsync().ok()?.get().ok()?;
        let token = signal.and_then(|signal| {
            let signal = Arc::clone(signal);
            let handler = TypedEventHandler::new(move |_, _| {
                signal.report_player();
                Ok(())
            });
            manager.CurrentSessionChanged(&handler).ok()
        });
        Some(Self {
            manager,
            token,
            since: Instant::now(),
        })
    }
}

impl Drop for ManagerHook {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            let _ = self.manager.RemoveCurrentSessionChanged(token);
        }
    }
}

/// 目前播放器的曲目與播放狀態改變時的通知；丟棄時解除。
struct SessionHook {
    session: Session,
    app: String,
    properties: Option<i64>,
    playback: Option<i64>,
    /// 曲名等內容改變過，還沒重新讀取
    renamed: Arc<AtomicBool>,
}

fn app_of(session: &Session) -> String {
    session
        .SourceAppUserModelId()
        .map(|id| id.to_string())
        .unwrap_or_default()
}

impl SessionHook {
    fn new(session: Session, signal: &Arc<MediaSignal>) -> Self {
        let on_properties = Arc::clone(signal);
        let renamed = Arc::new(AtomicBool::new(true));
        let on_renamed = Arc::clone(&renamed);
        let properties = session
            .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                on_renamed.store(true, Ordering::Release);
                on_properties.report();
                Ok(())
            }))
            .ok();
        let on_playback = Arc::clone(signal);
        let playback = session
            .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                on_playback.report();
                Ok(())
            }))
            .ok();
        Self {
            app: app_of(&session),
            session,
            properties,
            playback,
            renamed,
        }
    }
}

impl Drop for SessionHook {
    fn drop(&mut self) {
        if let Some(token) = self.properties.take() {
            let _ = self.session.RemoveMediaPropertiesChanged(token);
        }
        if let Some(token) = self.playback.take() {
            let _ = self.session.RemovePlaybackInfoChanged(token);
        }
    }
}

/// 讀取播放中的媒體，並在它改變時通知。
#[derive(Default)]
pub(crate) struct MediaWatch {
    signal: Option<Arc<MediaSignal>>,
    // 先解除播放器的通知，再放掉連線
    session: Option<SessionHook>,
    manager: Option<ManagerHook>,
    names: Names,
}

impl MediaWatch {
    pub(crate) fn new(signal: Option<Arc<MediaSignal>>) -> Self {
        Self {
            signal,
            ..Self::default()
        }
    }

    /// 沒有卡片要媒體了：解除通知、放掉連線。
    pub(crate) fn release(&mut self) {
        self.session = None;
        self.manager = None;
        self.names = Names::default();
    }

    /// 採集目前 Windows 11 SMTC 作用中媒體會話快照。
    ///
    /// 嚴禁於 UI 執行緒直接呼叫（應由背景 `TelemetryWorker` 執行）；若目前無任何播放會話則回傳 `None`。
    pub(crate) fn sample(&mut self) -> Option<MediaSnapshot> {
        if self.manager.is_none() {
            self.manager = ManagerHook::connect(self.signal.as_ref());
        }
        let hook = self.manager.as_ref()?;
        let old = hook.since.elapsed() > RECONNECT;
        let media = hook.manager.GetCurrentSession().ok().and_then(|session| {
            self.listen(&session);
            // 沒有登記到通知時每次都讀
            let told = self.session.as_ref().is_none_or(|hook| {
                hook.properties.is_none() || hook.renamed.swap(false, Ordering::AcqRel)
            });
            read_session(&session, &mut self.names, told)
        });
        if media.is_none() && old {
            self.release();
        }
        media
    }

    /// 換成另一個播放器時改聽新的；同一個播放器不重新登記。
    fn listen(&mut self, session: &Session) {
        let Some(signal) = &self.signal else {
            return;
        };
        let changed = signal.take_player_change();
        let same = self
            .session
            .as_ref()
            .is_some_and(|hook| hook.session == *session || hook.app == app_of(session));
        if changed || !same {
            self.session = None;
            self.session = Some(SessionHook::new(session.clone(), signal));
        }
    }
}

/// `(曲名, 創作者, 專輯)`；要等播放器回應。
fn read_names(session: &Session) -> Option<[String; 3]> {
    let props = session.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
    let text = |value: windows::core::Result<windows::core::HSTRING>| {
        value
            .map(|s| s.to_string().trim().to_string())
            .unwrap_or_default()
    };
    Some([
        text(props.Title()),
        text(props.Artist()),
        text(props.AlbumTitle()),
    ])
}

fn read_session(session: &Session, names: &mut Names, told: bool) -> Option<MediaSnapshot> {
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

    let (position, length) = session.GetTimelineProperties().ok().map_or((0, 0), |tl| {
        let start = tl.StartTime().map_or(0, |t| t.Duration);
        let end = tl.EndTime().map_or(0, |t| t.Duration);
        let pos = tl.Position().map_or(0, |t| t.Duration);
        (pos.saturating_sub(start), end.saturating_sub(start))
    });
    let (position_secs, duration_secs) =
        (ticks_100ns_to_secs(position), ticks_100ns_to_secs(length));

    let signs = Signs {
        app: &raw_app,
        length,
        position,
    };
    let [title, artist, album] = names.get(signs, told, Instant::now(), || read_names(session))?;

    if title.is_empty() && artist.is_empty() && source_app.is_empty() {
        return None;
    }

    Some(MediaSnapshot {
        title,
        artist,
        album,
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
