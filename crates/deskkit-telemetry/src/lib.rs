//! 集中式、按需採集（Reference-Counted）系統遙測核心與獨立合併計時器工作執行緒。
//!
//! 所有基礎指標皆採免管理員權限的原生 Windows API（PDH / `GlobalMemoryStatusEx` / `GetIfTable2` + `GetBestRoute2` / `GetSystemPowerStatus`）。

pub mod audio_mixer;
pub mod collectors;
pub mod hub;
pub mod media_smtc;
mod perf_collectors;
pub mod weather_client;
pub mod wireless_battery;
pub mod worker;

pub use audio_mixer::{
    AudioOutputDevice, control_audio_device, enumerate_audio_output_devices,
    serialize_audio_devices_state, try_set_default_audio_device,
};
pub use collectors::{AudioControlCommand, WindowsTelemetryProvider, control_master_audio};
pub use deskkit_common::RingBuffer;
pub use hub::{TelemetryChannel, TelemetryHub, TelemetryProvider};
pub use media_smtc::{MediaControlCommand, control_media_playback, sample_current_media};
pub use weather_client::{DailyForecastItem, WeatherLiveState, fetch_live_weather_state};
pub use wireless_battery::{LOW_BATTERY_THRESHOLD_PCT, collect_wireless_batteries, is_low_battery};
pub use worker::{TelemetryWorker, TelemetryWorkerConfig, WM_APP_TELEMETRY};
