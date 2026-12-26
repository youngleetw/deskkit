//! 集中式、按需採集（Reference-Counted）系統遙測核心與獨立合併計時器工作執行緒。
//!
//! 所有基礎指標皆採免管理員權限的原生 Windows API（PDH / `GlobalMemoryStatusEx` / `GetIfTable2` + `GetBestRoute2` / `GetSystemPowerStatus`）。

pub mod audio_mixer;
pub mod collectors;
pub mod gateway_ping;
pub mod hub;
mod media_clock;
pub mod media_live;
mod media_names;
pub mod media_smtc;
mod media_watch;
mod network_rows;
pub mod pace;
mod perf_collectors;
pub mod spectrum;
mod volume_watch;
pub mod weather_client;
pub mod wireless;
pub mod worker;

pub use audio_mixer::{
    AudioOutputDevice, OutputKind, OutputsUnavailable, SwitchReport, control_audio_device,
    current_output_devices, enumerate_audio_output_devices, last_output_devices,
    recheck_audio_devices, request_output_switch, resume_audio_devices,
    serialize_audio_devices_state, take_audio_devices_changed, take_switch_report,
    watch_audio_devices,
};
pub use collectors::{
    AudioControlCommand, WindowsTelemetryProvider, control_master_audio, is_listed_drive,
};
/// 使用者對無線電量採集的選擇。
pub use deskkit_battery::Policy as WirelessPolicy;
/// 認得的裝置沒有讀數的原因，以及不認得的裝置。
pub use deskkit_battery::registry::{NO_LEVEL, Unknown};
pub use deskkit_battery::{Receiver, ReceiverNote, Unread, Why};
pub use deskkit_common::RingBuffer;
pub use hub::{ChannelSet, SECOND_SAMPLE_MS, TelemetryChannel, TelemetryHub, TelemetryProvider};
pub use media_smtc::{MediaControlCommand, control_media_playback};
pub use media_watch::send_media_command;
pub use weather_client::{DailyForecastItem, WeatherLiveState, fetch_live_weather_state};
pub use wireless::{
    WirelessCollector, WirelessNotes, is_from_phone_link, last_wireless_batteries,
    read_unknown_devices, wireless_notes,
};
pub use worker::{PowerReadings, TelemetryWorker, TelemetryWorkerConfig, WM_APP_TELEMETRY};
