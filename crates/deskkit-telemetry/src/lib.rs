//! 集中式、按需採集（Reference-Counted）系統遙測核心與獨立合併計時器工作執行緒。
//!
//! 所有基礎指標皆採免管理員權限的原生 Windows API（PDH / `GlobalMemoryStatusEx` / `GetIfTable2` + `GetBestRoute2` / `GetSystemPowerStatus`）。

pub mod audio_mixer;
pub mod collectors;
pub mod hub;
pub mod media_smtc;
mod perf_collectors;
mod rapoo_battery;
pub mod weather_client;
pub mod wireless_battery;
pub mod worker;

pub use audio_mixer::{
    AudioOutputDevice, OutputEndpoints, OutputKind, SystemOutputs, control_audio_device,
    enumerate_audio_output_devices, serialize_audio_devices_state, switch_output,
    take_audio_devices_changed, watch_audio_devices,
};
pub use collectors::{AudioControlCommand, WindowsTelemetryProvider, control_master_audio};
pub use deskkit_common::RingBuffer;
pub use hub::{TelemetryChannel, TelemetryHub, TelemetryProvider};
pub use media_smtc::{MediaControlCommand, control_media_playback};
pub use weather_client::{DailyForecastItem, WeatherLiveState, fetch_live_weather_state};
pub use wireless_battery::collect_wireless_batteries;
pub use worker::{TelemetryWorker, TelemetryWorkerConfig, WM_APP_TELEMETRY};
