//! 小工具庫展示架的即時預覽（宿主端）：看得見的卡片用真實遙測、真實時鐘與宿主回寫的資料，每秒更新一次。
//!
//! - **資料來源**（[`LiveFeed`]）：桌面目前的遙測快照，加上桌面小工具已取得的天氣、報價、行程、AI 用量與
//!   音訊裝置。預覽自己不連網、不執行動作：沙盒送出的宿主動作一律丟棄。
//! - **頻道租約**（[`ChannelLeases`]）：預覽的模式需要而桌面沒有訂閱的頻道，只在卡片看得見時訂閱；
//!   [`LEASE_IDLE_MS`] 沒有人要就退訂。租約清單由 [`preview_channels`] 併入遙測執行緒的頻道清單。
//!   第一筆可信的讀數送達前回覆「處理中」，管理中心維持骨架或上一張圖。
//! - **走勢歷史**：開啟期間保留最近 [`HISTORY_LEN`] 筆真實批次，新載入的沙盒重播這些批次；只有一筆讀數時
//!   小工具自己畫成水平線，不補造數值。
//! - **沙盒**：每個「套件＋模式＋樣本」一個暫時性沙盒（KV 只在記憶體、不能發通知），最多 [`MAX_LIVE_SANDBOXES`]
//!   個；同模式的不同尺寸共用。每秒更新時不會為了重新載入沙盒而擠掉其他看得見的卡片。
//! - **內容版次**：UI 節點與背景都沒變時回覆 `unchanged`，不繪製、不回讀、不上傳。
//! - **示意樣本**：尚未登入的 AI 用量與行事曆、還沒有任何資料的天氣與股票使用示意資料，並註明原因
//!   （[`ThumbnailSample`]）；一有真實資料就換掉。樣本與真實資料用不同的沙盒，不會混在一起。
//!
//! 預覽圖不寫入磁碟：內容可能含行程標題等個人資料，而且一秒後就過期。

#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskkit_common::family::registry::MODE_CONFIG_KEY;
use deskkit_common::package::{InstalledWidgetPackage, PackageRegistry, serialize_config_kv};
use deskkit_common::{
    FlatUiNode, MaskedTelemetryBatch, PerformanceBatch, RefreshMode, ThemeMode, WidgetManifest,
    WidgetSize, ui_copy,
};
use deskkit_render::{
    ManagerThumbnailRequest, OffscreenRenderer, SharedGpuDevice, ThumbnailSample, TileImages,
    WallpaperBlurCache,
};
use deskkit_runtime::{ComponentFrameContext, SandboxedComponentWidget, WasmComponentHost};
use deskkit_telemetry::{TelemetryChannel, TelemetryWorker};

use crate::ActiveWidget;
use crate::thumbnails::{Backdrop, RenderFailure, rasterize};

/// 同時保留的沙盒實例上限（每個「套件＋模式」一個）。官方套件共 22 種「套件＋模式」：全部看得見時也不會
/// 為了更新而重新載入；只載入捲到附近的卡片，閒置 [`SANDBOX_IDLE_MS`] 就釋放。記憶體見 `--bench-thumbnails`。
pub const MAX_LIVE_SANDBOXES: usize = 24;
/// 走勢歷史的筆數（每秒一筆，一分鐘）。
const HISTORY_LEN: usize = 60;
/// 頻道多久沒有人要就退訂。
const LEASE_IDLE_MS: u64 = 3_000;
/// 沙盒多久沒有用到就釋放（卡片捲出畫面、切到其他分頁、視窗失去焦點或最小化）。
const SANDBOX_IDLE_MS: u64 = 30_000;
/// 這段時間內用過的沙盒視為「正在畫面上」，每秒更新時不會被擠掉。
const HOT_MS: u64 = 1_500;
/// 來源資料多久後要重新讀取：同一輪更新的卡片共用同一份。
const FEED_MAX_AGE_MS: u64 = 250;
/// 音訊裝置清單重新列舉的間隔（桌面上沒有音量小工具時才由預覽自己列舉）。
const AUDIO_REFRESH_MS: u64 = 10_000;
/// 離屏繪製遺失 GPU 裝置後，等這麼久再重建離屏資源重試。
const DEVICE_RETRY_DELAY: Duration = Duration::from_secs(2);
/// 重建離屏資源的次數上限：仍遺失裝置就回報失敗，不再重試（重新開啟管理中心才再試）。
const MAX_DEVICE_REBUILDS: u32 = 3;
/// 預先準備另一個主題的卡片投影：每隔這麼久最多準備一種尺寸。
const WARM_INTERVAL_MS: u64 = 900;
/// 小工具不在桌面上時，毛玻璃取用桌布的這個位置（螢幕實體像素）。
const DEFAULT_ORIGIN_PX: (i32, i32) = (96, 96);

pub const AI_USAGE_ID: &str = "com.deskkit.ai-usage";
const TIME_ID: &str = "com.deskkit.time";
const WEATHER_ID: &str = "com.deskkit.weather";
const STOCKS_ID: &str = "com.deskkit.stocks";
/// 有待辦清單的套件：預覽只顯示小工具內建的範例，不帶入帳號設定。
const TODO_IDS: [&str; 2] = ["com.deskkit.focus", "com.deskkit.notes"];
/// 待辦的帳號設定。
const TODO_ACCOUNT_KEYS: [&str; 5] = [
    "google_client_id",
    "google_client_secret",
    "ms_client_id",
    "apple_id",
    "apple_app_password",
];
/// 行事曆的來源設定（與 `widget-time` 的 `SOURCE_KEYS` 一致）：任一項有值即視為已連結。
const CALENDAR_SOURCE_KEYS: [&str; 4] = [
    "ics_url",
    "google_client_id",
    "google_client_secret",
    "ms_client_id",
];
pub const AI_STATE_KEY: &str = "ai_live_state";
const AUDIO_STATE_KEY: &str = "audio_devices_state";
const CALENDAR_STATE_KEY: &str = "calendar_events_state";
const WEATHER_STATE_KEY: &str = "weather_live_state";
const STOCKS_STATE_KEY: &str = "stocks_live_state";
/// 由宿主回寫、可以帶進預覽的資料。待辦內容（`notes_raw`、`todo_state`）不在其中。
const HOST_STATE_KEYS: [&str; 6] = [
    WEATHER_STATE_KEY,
    STOCKS_STATE_KEY,
    CALENDAR_STATE_KEY,
    "calendar_account_state",
    AI_STATE_KEY,
    AUDIO_STATE_KEY,
];

thread_local! {
    /// 預覽目前租用的遙測頻道（UI 執行緒；[`ThumbnailHost`] 釋放時清空）。
    static PREVIEW_CHANNELS: RefCell<Vec<TelemetryChannel>> = const { RefCell::new(Vec::new()) };
    /// 目前存在的預覽沙盒數（確認關閉後全部釋放）。
    static LIVE_SANDBOXES: Cell<usize> = const { Cell::new(0) };
}

/// 預覽目前租用的遙測頻道：重新整理遙測執行緒的頻道清單時一併訂閱。
pub fn preview_channels() -> Vec<TelemetryChannel> {
    PREVIEW_CHANNELS.with_borrow(Clone::clone)
}

/// 目前存在的預覽沙盒數。
pub fn live_sandbox_count() -> usize {
    LIVE_SANDBOXES.get()
}

/// 桌面上一個小工具已經取得的資料（唯讀複本）。
#[derive(Debug, Clone, Default)]
pub struct DesktopState {
    /// 套件 ID
    pub package: String,
    /// 設定與宿主回寫的資料
    pub config: BTreeMap<String, String>,
    /// 卡片在螢幕上的位置（實體像素）
    pub origin_px: (i32, i32),
    /// 啟動器的系統圖示
    pub tiles: Option<Arc<TileImages>>,
}

/// 一輪更新用的來源資料。
#[derive(Debug, Clone, Default)]
pub struct LiveFeed {
    /// 現在時間（UTC 毫秒）
    pub now_ms: u64,
    /// 最新的遙測快照
    pub telemetry: MaskedTelemetryBatch,
    /// 最新的進階效能批次
    pub performance: PerformanceBatch,
    /// 桌面小工具目前訂閱的頻道
    pub desktop_channels: Vec<TelemetryChannel>,
    /// 桌面上的小工具
    pub desktop: Vec<DesktopState>,
}

impl LiveFeed {
    /// 從桌面讀取目前的資料（不觸發採集、不碰桌面沙盒）。
    pub fn from_desktop(worker: &TelemetryWorker, widgets: &[ActiveWidget], now_ms: u64) -> Self {
        Self {
            now_ms,
            telemetry: worker.latest_snapshot(),
            performance: worker.latest_performance_snapshot(),
            desktop_channels: crate::telemetry_channels_for(widgets),
            desktop: widgets
                .iter()
                .flat_map(|w| {
                    let rect = w.window.screen_rect();
                    let origin_px = (rect.x, rect.y);
                    let shown = DesktopState {
                        package: w.package_id().to_string(),
                        config: w.config_values.clone(),
                        origin_px,
                        tiles: crate::launcher_host::tile_images(w),
                    };
                    // 堆疊中暫時沒有顯示的成員：資料仍然可用，位置就是整個堆疊的位置
                    let parked =
                        crate::stack_desktop::parked_configs(w).map(move |(package, config)| {
                            DesktopState {
                                package: package.to_string(),
                                config: config.clone(),
                                origin_px,
                                tiles: None,
                            }
                        });
                    std::iter::once(shown).chain(parked)
                })
                .collect(),
        }
    }
}

/// 剛訂閱後的第一筆讀數不可信、要等第二筆的頻道（兩次採集之間的差值）。
const fn needs_second_sample(channel: TelemetryChannel) -> bool {
    matches!(
        channel,
        TelemetryChannel::CpuUtility
            | TelemetryChannel::CpuCores
            | TelemetryChannel::NetworkThroughput
            | TelemetryChannel::DiskIo
            | TelemetryChannel::ProcessTop
            | TelemetryChannel::GpuEngine
            | TelemetryChannel::GpuDetail
    )
}

/// 一個頻道的租約。
#[derive(Debug, Clone, Copy)]
struct Lease {
    channel: TelemetryChannel,
    /// 時間戳不早於這個時間的遙測批次才有這個頻道的可信讀數
    ready_at_ms: u64,
    last_wanted_ms: u64,
}

/// 看得見的預覽需要的遙測頻道；釋放時清空 [`preview_channels`]。
#[derive(Debug, Default)]
struct ChannelLeases {
    leases: Vec<Lease>,
    changed: bool,
}

impl ChannelLeases {
    /// 某張看得見的卡片需要 `channels`；回傳它們都有可信讀數的批次時間。
    fn want(
        &mut self,
        channels: &[TelemetryChannel],
        desktop: &[TelemetryChannel],
        now_ms: u64,
    ) -> u64 {
        // 同時等待多個頻道時批次時間戳可能由較快的頻道推進：多留一拍（250 ms）
        let slack = if channels.len() > 1 { 250 } else { 0 };
        let mut ready_at = 0;
        for &channel in channels {
            if let Some(lease) = self.leases.iter_mut().find(|l| l.channel == channel) {
                lease.last_wanted_ms = now_ms;
                ready_at = ready_at.max(lease.ready_at_ms);
                continue;
            }
            let ready_at_ms = if desktop.contains(&channel) {
                // 桌面早已在採集：目前的快照就可信（0 是「還沒有任何快照」）
                1
            } else if needs_second_sample(channel) {
                now_ms + channel.default_min_interval_ms() + slack
            } else {
                now_ms
            };
            ready_at = ready_at.max(ready_at_ms);
            self.leases.push(Lease {
                channel,
                ready_at_ms,
                last_wanted_ms: now_ms,
            });
            self.publish();
        }
        ready_at
    }

    /// 退訂太久沒有人要的頻道。
    fn expire(&mut self, now_ms: u64) {
        let before = self.leases.len();
        self.leases
            .retain(|l| now_ms.abs_diff(l.last_wanted_ms) < LEASE_IDLE_MS);
        if self.leases.len() != before {
            self.publish();
        }
    }

    fn next_expiry_ms(&self) -> Option<u64> {
        self.leases
            .iter()
            .map(|l| l.last_wanted_ms + LEASE_IDLE_MS)
            .min()
    }

    fn publish(&mut self) {
        self.changed = true;
        let channels = self.leases.iter().map(|l| l.channel).collect();
        PREVIEW_CHANNELS.with_borrow_mut(|slot| *slot = channels);
    }
}

impl Drop for ChannelLeases {
    fn drop(&mut self) {
        PREVIEW_CHANNELS.with_borrow_mut(Vec::clear);
    }
}

/// 最近的真實遙測批次（每筆時間戳遞增）。
#[derive(Debug, Default)]
struct History {
    entries: VecDeque<(MaskedTelemetryBatch, PerformanceBatch)>,
}

impl History {
    fn push(&mut self, telemetry: &MaskedTelemetryBatch, performance: &PerformanceBatch) {
        let ts = telemetry.timestamp_ms;
        match self.entries.back() {
            _ if ts == 0 => return,
            Some((last, _)) if last.timestamp_ms == ts => return,
            // 系統時間被往回調：舊的批次不能再與新的接成同一條走勢
            Some((last, _)) if last.timestamp_ms > ts => self.entries.clear(),
            _ => {}
        }
        if self.entries.len() >= HISTORY_LEN {
            self.entries.pop_front();
        }
        self.entries
            .push_back((telemetry.clone(), performance.clone()));
    }

    /// 晚於 `after_ms`、且不早於 `ready_at_ms` 的批次。
    fn since(
        &self,
        after_ms: u64,
        ready_at_ms: u64,
    ) -> impl Iterator<Item = &(MaskedTelemetryBatch, PerformanceBatch)> {
        self.entries.iter().filter(move |(batch, _)| {
            batch.timestamp_ms > after_ms && batch.timestamp_ms >= ready_at_ms
        })
    }
}

/// 一張預覽要帶進沙盒的設定。
#[derive(Debug, Clone, PartialEq, Eq)]
struct PreviewConfig {
    /// 設定值與宿主回寫的資料
    values: BTreeMap<String, String>,
    /// 內容是不是示意樣本
    sample: ThumbnailSample,
    /// 有宿主回寫的資料或樣本：用來回覆小工具的同步要求
    has_host_state: bool,
}

/// 目前的模式（設定值優先，其次 Manifest 預設；沒有模式的套件為空字串）。
fn mode_of(manifest: &WidgetManifest, values: &BTreeMap<String, String>) -> String {
    values
        .get(MODE_CONFIG_KEY)
        .or_else(|| {
            manifest
                .config
                .iter()
                .find(|field| field.key == MODE_CONFIG_KEY)
                .map(|field| &field.default)
        })
        .cloned()
        .unwrap_or_default()
}

/// 預覽可以使用的設定：只留 Manifest 宣告的設定。執行期回寫的資料另外從桌面取最新的；
/// 待辦內容與待辦帳號不帶入。
fn preview_settings(
    manifest: &WidgetManifest,
    values: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = values
        .iter()
        .filter(|(key, _)| {
            !HOST_STATE_KEYS.contains(&key.as_str())
                && manifest.config.iter().any(|field| field.key == **key)
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if TODO_IDS.contains(&manifest.widget.id.as_str()) {
        for key in TODO_ACCOUNT_KEYS {
            if let Some(value) = out.get_mut(key) {
                value.clear();
            }
        }
    }
    out
}

/// `config` 中是否已有可以顯示的宿主資料。股票全部取得失敗（價格欄全空）不算。
fn has_host_data(config: &BTreeMap<String, String>) -> bool {
    HOST_STATE_KEYS.iter().any(|key| {
        config.get(*key).is_some_and(|wire| {
            if *key == STOCKS_STATE_KEY {
                has_quote(wire)
            } else {
                !wire.is_empty()
            }
        })
    })
}

/// 股票線路資料中至少有一筆報價（`代號|名稱|幣別|價格|…`）。
fn has_quote(wire: &str) -> bool {
    wire.split(';')
        .skip(1)
        .any(|record| record.split('|').nth(3).is_some_and(|p| !p.is_empty()))
}

/// 桌面上最接近這份設定的同套件小工具，已有資料的優先。天氣的城市不同時不採用（資料是另一個城市的）。
fn matching_desktop<'a>(
    package: &str,
    settings: &BTreeMap<String, String>,
    desktop: &'a [DesktopState],
) -> Option<&'a DesktopState> {
    let same = |state: &DesktopState, key: &str| state.config.get(key) == settings.get(key);
    desktop
        .iter()
        .filter(|state| state.package == package)
        .filter(|state| package != WEATHER_ID || same(state, "city"))
        // 相同設定愈多愈好；一樣多時取清單中的第一個（`max_by_key` 取最後一個，所以先反轉）
        .rev()
        .max_by_key(|state| {
            let matching = settings.keys().filter(|key| same(state, key)).count();
            (has_host_data(&state.config), matching)
        })
}

/// AI 用量該顯示真實資料還是哪一種樣本。
///
/// 有明確狀態時以狀態為準：`ok` 與 `error`（登入過、這次連不上）都是真實狀態，全部 `signed_out` 才是未登入；
/// 沒有明確狀態時看有沒有憑證：已登入但從未同步過的是「還沒有資料」。
fn ai_sample_kind(state: Option<&str>, has_credentials: bool) -> ThumbnailSample {
    let statuses: Vec<&str> = state
        .unwrap_or_default()
        .split('|')
        .skip(3)
        .filter_map(|entry| entry.split(',').nth(1))
        .collect();
    if statuses.iter().any(|s| matches!(*s, "ok" | "error")) {
        return ThumbnailSample::None;
    }
    let signed_out = statuses.contains(&"signed_out") && !statuses.contains(&"unknown");
    if has_credentials && !signed_out {
        ThumbnailSample::NoData
    } else {
        ThumbnailSample::SignedOut
    }
}

/// 全部服務都登入後的 AI 用量樣本（格式見 `widget-ai-usage` 的 `apply_live_state`）。
/// 狀態欄 `status` 為 `preview` 時，小工具收到真實資料後會清掉這些數值。
pub fn ai_sample(now_ms: u64, status: &str) -> String {
    let now = now_ms / 1_000;
    let (session, weekly) = (now + 2 * 3_600 + 6 * 60, now + 3 * 86_400 + 11 * 3_600);
    format!(
        "v1|{status}|{now}|codex,ok,42,29,{session},{weekly}|claude,ok,18,36,{},{}\
         |gemini,ok,63,51,{},{}|openrouter,ok,26,,,",
        session + 35 * 60,
        weekly + 86_400,
        session + 80 * 60,
        weekly + 2 * 86_400,
    )
}

/// 登入後的行程樣本：示意行程加上 `preview=1`，小工具會標明是範例，連結來源後自動丟棄。
fn calendar_sample(now_ms: u64) -> String {
    let secs = i64::try_from(now_ms / 1_000).unwrap_or(0);
    deskkit_connect::calendar::preview_events_state(secs).replacen(";st=ok", ";st=ok;preview=1", 1)
}

/// `package` 的示意宿主資料（與版面稽核相同的一般示意資料），去掉開頭的設定鍵。
fn demo_wire(package: &str, now_ms: u64) -> String {
    crate::audit_samples::demo_state_wires(package, now_ms)
        .first()
        .and_then(|wire| wire.split_once(" = "))
        .map(|(_, wire)| wire.to_string())
        .unwrap_or_default()
}

/// 天氣樣本：數值是示意的，城市用使用者設定的城市。
fn weather_sample(wire: &str, city: Option<&String>) -> String {
    let Some((demo_city, rest)) = wire.split_once('|') else {
        return String::new();
    };
    let city = city.map_or("", |c| c.trim());
    let city = if city.is_empty() || city.contains(['|', ';']) {
        demo_city
    } else {
        city
    };
    format!("{city}|{rest}")
}

/// 股票樣本：時間移到現在，否則會被標示為過期。
fn stocks_sample(now_ms: u64) -> String {
    let wire = demo_wire(STOCKS_ID, now_ms);
    let fetched = wire
        .split('|')
        .nth(1)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or_default();
    let shift = (now_ms / 1_000).saturating_sub(fetched);
    wire.split(';')
        .enumerate()
        .map(|(i, record)| {
            // 標頭 `1|取得時間|時區`；報價 `代號|名稱|幣別|價格|昨收|報價時間|走勢`
            let time_column = if i == 0 { 1 } else { 5 };
            record
                .split('|')
                .enumerate()
                .map(|(column, field)| match field.parse::<u64>() {
                    Ok(at) if column == time_column => (at + shift).to_string(),
                    _ => field.to_string(),
                })
                .collect::<Vec<_>>()
                .join("|")
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// 股票樣本涵蓋的代號。
fn sample_symbols(wire: &str) -> String {
    wire.split(';')
        .skip(1)
        .filter_map(|record| record.split('|').next())
        .collect::<Vec<_>>()
        .join(",")
}

/// 示意樣本（同一段時間內固定，避免數值每秒跳動而每秒重畫）。
#[derive(Debug, Default)]
struct Samples {
    /// 產生時間所在的半小時（示意行程以下一個半小時開始）
    half_hour: Option<u64>,
    ai: String,
    calendar: String,
    weather: String,
    stocks: String,
}

impl Samples {
    fn refresh(&mut self, now_ms: u64) {
        let half_hour = now_ms / 1_800_000;
        if self.half_hour != Some(half_hour) {
            self.half_hour = Some(half_hour);
            self.ai = ai_sample(now_ms, "preview");
            self.weather = demo_wire(WEATHER_ID, now_ms);
            self.stocks = stocks_sample(now_ms);
            self.calendar = calendar_sample(now_ms);
        }
    }
}

/// 沒有桌面小工具可參考時，預覽自己從本機得知的狀態。
#[derive(Debug, Clone, Default)]
struct LocalState {
    /// 有任何 AI 服務的憑證檔
    ai_credentials: bool,
    /// 最近一次同步的 AI 用量
    ai_state: Option<String>,
    /// 音訊輸出裝置（時間, 狀態字串）
    audio_devices: Option<(u64, String)>,
}

/// 組出這張預覽的設定：桌面上或本機已有的真實資料；沒有時改用示意樣本並註明原因。
fn preview_config(
    manifest: &WidgetManifest,
    settings: BTreeMap<String, String>,
    desktop: Option<&DesktopState>,
    samples: &Samples,
    local: &LocalState,
) -> PreviewConfig {
    let id = manifest.widget.id.as_str();
    let mut values = settings;
    let mut has_host_state = false;
    if let Some(state) = desktop {
        for key in HOST_STATE_KEYS {
            if let Some(value) = state.config.get(key).filter(|v| !v.is_empty()) {
                values.insert(key.to_string(), value.clone());
                has_host_state = true;
            }
        }
    }
    if let Some((_, devices)) = local
        .audio_devices
        .as_ref()
        .filter(|_| manifest.has_telemetry_permission("audio.volume"))
    {
        values
            .entry(AUDIO_STATE_KEY.to_string())
            .or_insert_with(|| devices.clone());
    }
    let mut sample = ThumbnailSample::None;
    if id == AI_USAGE_ID {
        let kind = |state: Option<&String>| {
            ai_sample_kind(state.map(String::as_str), local.ai_credentials)
        };
        sample = kind(values.get(AI_STATE_KEY));
        if sample != ThumbnailSample::None {
            // 桌面上沒有這個小工具，或它還沒同步過：用最近一次同步的結果
            let last = local.ai_state.as_ref();
            sample = kind(last.or_else(|| values.get(AI_STATE_KEY)));
            let wire = last
                .filter(|_| sample == ThumbnailSample::None)
                .unwrap_or(&samples.ai);
            values.insert(AI_STATE_KEY.to_string(), wire.clone());
            has_host_state = true;
        }
    }
    if id == WEATHER_ID && !values.contains_key(WEATHER_STATE_KEY) {
        let wire = weather_sample(&samples.weather, values.get("city"));
        values.insert(WEATHER_STATE_KEY.to_string(), wire);
        sample = ThumbnailSample::NoData;
    }
    if id == STOCKS_ID && !values.get(STOCKS_STATE_KEY).is_some_and(|w| has_quote(w)) {
        // 只有固定幾檔有示意報價：整份清單換成這幾檔，不為使用者的代號捏造價格
        values.insert("symbols".to_string(), sample_symbols(&samples.stocks));
        values.insert(STOCKS_STATE_KEY.to_string(), samples.stocks.clone());
        sample = ThumbnailSample::NoData;
    }
    if id == TIME_ID && mode_of(manifest, &values) == "calendar" {
        let linked = CALENDAR_SOURCE_KEYS
            .iter()
            .any(|key| values.get(*key).is_some_and(|v| !v.is_empty()));
        if !linked {
            values.insert(CALENDAR_STATE_KEY.to_string(), samples.calendar.clone());
            // 使用者關掉行程顯示時，卡片上沒有任何樣本內容
            if values.get("show_events").is_none_or(|v| v == "true") {
                sample = ThumbnailSample::SignedOut;
            }
        }
    }
    PreviewConfig {
        values,
        sample,
        has_host_state: has_host_state || sample != ThumbnailSample::None,
    }
}

/// 某尺寸最近一次的 UI 節點與版次。
struct Rendered {
    theme: ThemeMode,
    /// 產生節點時的 [`LiveInstance::epoch`]
    epoch: u64,
    nodes: Vec<FlatUiNode>,
    backdrop: u64,
    revision: u64,
}

impl Rendered {
    /// 換上重跑 `on_render` 的節點（`None` 為沒有重跑）與背景；畫面真的不同時才給新版次。
    fn update(
        &mut self,
        nodes: Option<Vec<FlatUiNode>>,
        backdrop: u64,
        revisions: &mut u64,
    ) -> u64 {
        let nodes_changed = nodes.as_ref().is_some_and(|nodes| *nodes != self.nodes);
        if let Some(nodes) = nodes {
            self.nodes = nodes;
        }
        if nodes_changed || self.backdrop != backdrop || self.revision == 0 {
            self.backdrop = backdrop;
            *revisions += 1;
            self.revision = *revisions;
        }
        self.revision
    }
}

/// 一個「套件＋模式＋樣本」的預覽沙盒。
struct LiveInstance {
    package: String,
    mode: String,
    /// 樣本與真實資料分開：小工具會保留舊資料（例如這次沒取得的報價），不能讓示意數值留在真實畫面上
    sample: ThumbnailSample,
    sandbox: SandboxedComponentWidget,
    /// 已送進沙盒的設定
    config: BTreeMap<String, String>,
    /// 已送進沙盒的最新遙測時間
    fed_ts: u64,
    /// 下一次 `on_wakeup` 的時間（0 = 立即）
    wake_due_ms: u64,
    /// 沙盒狀態改變時遞增：相同時不必重跑 `on_render`
    epoch: u64,
    rendered: HashMap<WidgetSize, Rendered>,
    last_used_ms: u64,
}

impl LiveInstance {
    fn load(
        wasm_host: &WasmComponentHost,
        pkg: &InstalledWidgetPackage,
        (mode, sample): (String, ThumbnailSample),
        defaults_dir: &Path,
    ) -> Result<Self, String> {
        let (sandbox, _) =
            crate::load_preview_sandbox(wasm_host, pkg, defaults_dir).map_err(|err| {
                tracing::info!(id = %pkg.id(), error = %err, "小工具庫無法載入套件預覽");
                crate::load_failure_note(&err)
            })?;
        LIVE_SANDBOXES.set(LIVE_SANDBOXES.get() + 1);
        Ok(Self {
            package: pkg.id().to_string(),
            mode,
            sample,
            sandbox,
            config: BTreeMap::new(),
            fed_ts: 0,
            wake_due_ms: 0,
            epoch: 0,
            rendered: HashMap::new(),
            last_used_ms: 0,
        })
    }

    /// 送進最新的設定、遙測與時間（與桌面小工具每秒收到的相同）；沙盒送出的宿主動作全部丟棄。
    fn advance(
        &mut self,
        pkg: &InstalledWidgetPackage,
        config: &PreviewConfig,
        history: &History,
        ready_at_ms: u64,
        now_ms: u64,
    ) {
        if self.config != config.values {
            self.config.clone_from(&config.values);
            self.push_config();
            self.epoch += 1;
            // 設定改變後立即喚醒一次（部分小工具在喚醒時才套用時間）
            self.wake_due_ms = 0;
        }
        if history
            .entries
            .back()
            .is_some_and(|(batch, _)| batch.timestamp_ms < self.fed_ts)
        {
            // 系統時間被往回調：從新的時間重新開始
            self.fed_ts = 0;
        }
        for (batch, performance) in history.since(self.fed_ts, ready_at_ms) {
            self.fed_ts = batch.timestamp_ms;
            if self
                .sandbox
                .on_telemetry_with_performance(batch, performance)
                .is_ok_and(|(dirty, _)| dirty)
            {
                self.epoch += 1;
            }
        }
        // 時鐘被往回調時，先前的預約時間不再可信
        let due =
            now_ms >= self.wake_due_ms || self.wake_due_ms > now_ms + crate::MAX_WAKEUP_DEFER_MS;
        if pkg.manifest.refresh.mode == RefreshMode::OnWakeup && due {
            let _ = self.sandbox.take_next_wakeup_ms();
            if self.sandbox.on_wakeup(now_ms).is_ok_and(|(dirty, _)| dirty) {
                self.epoch += 1;
            }
            self.wake_due_ms = crate::next_wakeup_due(now_ms, self.sandbox.take_next_wakeup_ms());
        }
        // 小工具要求同步：以桌面已有的資料回覆，它才不會等到逾時而顯示「無法更新」
        if !self.sandbox.take_host_actions().is_empty() && config.has_host_state {
            self.push_config();
            let _ = self.sandbox.take_host_actions();
        }
    }

    fn push_config(&mut self) {
        let _ = self
            .sandbox
            .on_config_changed(&serialize_config_kv(&self.config));
    }

    /// 取得 `req` 尺寸的節點與版次；內容與背景都沒變時版次不變。
    fn nodes_for(
        &mut self,
        req: &ManagerThumbnailRequest,
        backdrop: u64,
        now_ms: u64,
        revisions: &mut u64,
    ) -> Result<(&[FlatUiNode], u64), String> {
        let current = self
            .rendered
            .get(&req.size)
            .is_some_and(|r| r.theme == req.theme && r.epoch == self.epoch);
        let fresh = if current {
            None
        } else {
            let (width_dip, height_dip) = req.size.dip_dimensions();
            let (nodes, _) = self
                .sandbox
                .on_render(ComponentFrameContext {
                    size: req.size,
                    width_dip,
                    height_dip,
                    dpi_scale: req.pixels_per_dip,
                    theme: req.theme,
                    accent_rgba: 0x0A84_FFFF,
                    timestamp_ms: now_ms,
                })
                .map_err(|err| {
                    tracing::warn!(id = %self.package, error = %err, "產生小工具預覽失敗");
                    ui_copy::THUMB_RENDER_FAILED.to_string()
                })?;
            Some(nodes)
        };
        let epoch = self.epoch;
        let entry = self.rendered.entry(req.size).or_insert_with(|| Rendered {
            theme: req.theme,
            epoch,
            nodes: Vec::new(),
            backdrop,
            revision: 0,
        });
        entry.theme = req.theme;
        entry.epoch = epoch;
        let revision = entry.update(fresh, backdrop, revisions);
        Ok((&entry.nodes, revision))
    }
}

impl Drop for LiveInstance {
    fn drop(&mut self) {
        LIVE_SANDBOXES.set(LIVE_SANDBOXES.get().saturating_sub(1));
    }
}

/// 使用者可能切換過去的另一個主題；高對比沒有投影，不必準備。
const fn opposite_theme(req: &ManagerThumbnailRequest) -> Option<ThemeMode> {
    match req.theme {
        _ if req.high_contrast.is_some() => None,
        ThemeMode::HighContrast => None,
        ThemeMode::Light => Some(ThemeMode::Dark),
        ThemeMode::Dark | ThemeMode::Tinted => Some(ThemeMode::Light),
    }
}

/// 沙盒已滿時要擠掉哪一個（`last_used` 為各沙盒最近使用的時間）。
///
/// 每秒更新（`refresh`）不擠掉正在畫面上的沙盒：回傳 `None`，那張卡片這一輪維持原圖，
/// 不會變成每一輪都在互相擠掉、重新載入。
fn eviction_victim(last_used: &[u64], now_ms: u64, refresh: bool) -> Option<usize> {
    let (index, oldest) = last_used
        .iter()
        .copied()
        .enumerate()
        .min_by_key(|(_, at)| *at)?;
    (!refresh || now_ms.abs_diff(oldest) >= HOT_MS).then_some(index)
}

/// 預覽產生的計數（記錄用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThumbHostStats {
    /// 實際繪製的張數
    pub rendered: usize,
    /// 內容沒變、沒有繪製的次數
    pub unchanged: usize,
    /// 載入過的沙盒數
    pub sandbox_loads: usize,
    /// 同時存在的沙盒最多幾個
    pub peak_live: usize,
    /// 排版、繪製與回讀的總時間
    pub raster_time: Duration,
}

/// 管理中心一次開啟期間的即時預覽產生器（開啟時建立、關閉時整組釋放）。
pub struct ThumbnailHost {
    offscreen: OffscreenRenderer,
    font_files: Vec<PathBuf>,
    live: Vec<LiveInstance>,
    max_live: usize,
    /// 載入失敗的套件與原因（不重試；重新開啟管理中心或重新安裝套件時才再試）
    failed: HashMap<String, (String, String)>,
    feed: Option<LiveFeed>,
    history: History,
    leases: ChannelLeases,
    samples: Samples,
    /// DeskKit 資料根目錄：只用來確認 AI 服務的憑證檔存不存在（不讀取內容）
    data_dir: PathBuf,
    local: LocalState,
    /// 只用來讀取各套件的預設設定（不存在的資料夾：一律使用預設值）
    defaults_dir: PathBuf,
    revisions: u64,
    /// 已備妥另一個主題投影的（尺寸, 像素密度），以及最近一次準備的時間
    warmed: HashSet<(WidgetSize, u32)>,
    warmed_at_ms: u64,
    device_retry_at: Option<Instant>,
    device_rebuilds: u32,
    device_gave_up: bool,
    stats: ThumbHostStats,
}

impl ThumbnailHost {
    /// 建立預覽產生器。`data_dir` 為 DeskKit 資料根目錄（`configs` 的上一層）。
    pub fn new(gpu: &SharedGpuDevice, data_dir: &Path, max_live: usize) -> Self {
        Self {
            offscreen: OffscreenRenderer::new(gpu),
            font_files: Vec::new(),
            live: Vec::new(),
            max_live: max_live.max(1),
            failed: HashMap::new(),
            feed: None,
            history: History::default(),
            leases: ChannelLeases::default(),
            samples: Samples::default(),
            data_dir: data_dir.to_path_buf(),
            local: LocalState::default(),
            defaults_dir: std::env::temp_dir().join("deskkit-thumbnail-defaults"),
            revisions: 0,
            warmed: HashSet::new(),
            warmed_at_ms: 0,
            device_retry_at: None,
            device_rebuilds: 0,
            device_gave_up: false,
            stats: ThumbHostStats::default(),
        }
    }

    /// 重新載入使用者免安裝字型檔，使預覽立即同步自訂字型（字型檔改變時管理中心的快取鍵跟著改變）。
    pub fn reload_custom_fonts(&mut self, font_files: &[PathBuf]) {
        self.offscreen.reload_custom_fonts(font_files);
        self.font_files = font_files.to_vec();
    }

    /// 目前保留的沙盒數。
    pub fn instance_count(&self) -> usize {
        self.live.len()
    }

    /// 這次開啟以來的計數。
    pub const fn stats(&self) -> ThumbHostStats {
        self.stats
    }

    /// 是否該重新讀取來源資料（一輪更新的卡片共用同一份）。
    pub fn wants_feed(&self, now_ms: u64) -> bool {
        self.feed
            .as_ref()
            .is_none_or(|feed| now_ms.abs_diff(feed.now_ms) >= FEED_MAX_AGE_MS)
    }

    /// 換上最新的來源資料，並記入走勢歷史。
    pub fn observe(&mut self, feed: LiveFeed) {
        self.history.push(&feed.telemetry, &feed.performance);
        self.samples.refresh(feed.now_ms);
        let secrets = self.data_dir.join("secrets");
        self.local.ai_state = deskkit_connect::last_live_state(&self.data_dir);
        self.local.ai_credentials = ["ai-codex", "ai-claude", "ai-gemini", "ai-openrouter"]
            .iter()
            .any(|name| secrets.join(format!("{name}.bin")).is_file());
        self.feed = Some(feed);
    }

    /// 頻道租約自上次詢問後是否改變（呼叫端據此重新整理遙測執行緒的頻道）。
    pub fn take_channels_changed(&mut self) -> bool {
        std::mem::take(&mut self.leases.changed)
    }

    /// 釋放太久沒有用到的頻道與沙盒（卡片捲出畫面、視窗失去焦點、最小化或切到其他分頁）。
    pub fn release_idle(&mut self, now_ms: u64) {
        self.leases.expire(now_ms);
        self.live
            .retain(|i| now_ms.abs_diff(i.last_used_ms) < SANDBOX_IDLE_MS);
    }

    /// 下一次 [`Self::release_idle`] 有東西可釋放的時間。
    pub fn next_release_ms(&self) -> Option<u64> {
        self.live
            .iter()
            .map(|i| i.last_used_ms + SANDBOX_IDLE_MS)
            .chain(self.leases.next_expiry_ms())
            .min()
    }

    /// 產生 `req` 要求的預覽並填入結果；內容與 `known_revision` 相同時只設 `unchanged`，
    /// 還沒有可信的讀數時設 `pending`。呼叫前先以 [`Self::observe`] 提供來源資料。
    pub fn render(
        &mut self,
        gpu: &SharedGpuDevice,
        wasm_host: &WasmComponentHost,
        registry: &PackageRegistry,
        wallpaper: Option<&WallpaperBlurCache>,
        req: &mut ManagerThumbnailRequest,
    ) {
        let Some(pkg) = registry.get(&req.widget_id) else {
            req.result = Some(Err(ui_copy::THUMB_PACKAGE_MISSING.to_string()));
            return;
        };
        if !pkg.manifest.widget.sizes.contains(&req.size) {
            req.result = Some(Err(ui_copy::THUMB_SIZE_UNSUPPORTED.to_string()));
            return;
        }
        if self.device_gave_up {
            // 不再載入沙盒、跑 on_render：繪製結果一定送不到裝置上
            req.result = Some(Err(ui_copy::THUMB_RENDER_FAILED.to_string()));
            return;
        }
        if let Some(at) = self.device_retry_at {
            if Instant::now() < at {
                req.pending = true;
                return;
            }
            // 裝置遺失後重建離屏資源（含自訂字型）再試
            self.offscreen = OffscreenRenderer::new(gpu);
            self.offscreen.reload_custom_fonts(&self.font_files);
            self.warmed.clear();
            self.device_retry_at = None;
            self.device_rebuilds += 1;
        }
        match self.render_package(gpu, wasm_host, pkg, wallpaper, req) {
            Ok(()) => {}
            Err(RenderFailure::DeviceLost) if self.device_rebuilds >= MAX_DEVICE_REBUILDS => {
                // 重建幾次都不行：這次開啟先回報失敗，不再每 2 秒重試
                tracing::warn!(
                    widget = %req.widget_id,
                    rebuilds = self.device_rebuilds,
                    "縮圖離屏繪製重建後仍遺失 GPU 裝置"
                );
                self.device_gave_up = true;
                req.result = Some(Err(ui_copy::THUMB_RENDER_FAILED.to_string()));
            }
            Err(RenderFailure::DeviceLost) => {
                self.device_retry_at = Some(Instant::now() + DEVICE_RETRY_DELAY);
                req.pending = true;
            }
            // 已經有圖的卡片偶爾更新失敗：維持上一張，下一秒再試
            Err(RenderFailure::Message(_)) if req.known_revision.is_some() => req.unchanged = true,
            Err(RenderFailure::Message(reason)) => req.result = Some(Err(reason)),
        }
    }

    fn render_package(
        &mut self,
        gpu: &SharedGpuDevice,
        wasm_host: &WasmComponentHost,
        pkg: &InstalledWidgetPackage,
        wallpaper: Option<&WallpaperBlurCache>,
        req: &mut ManagerThumbnailRequest,
    ) -> Result<(), RenderFailure> {
        let Some(now_ms) = self.feed.as_ref().map(|feed| feed.now_ms) else {
            req.pending = true;
            return Ok(());
        };
        let settings = preview_settings(&pkg.manifest, &req.config_values);
        let channels: Vec<TelemetryChannel> = pkg
            .manifest
            .active_telemetry(&settings)
            .iter()
            .filter_map(|name| TelemetryChannel::from_permission_name(name))
            .collect();
        self.refresh_audio_devices(&pkg.manifest, now_ms);
        let Some(feed) = self.feed.as_ref() else {
            return Ok(());
        };
        let ready_at_ms = self.leases.want(&channels, &feed.desktop_channels, now_ms);
        if !channels.is_empty() && feed.telemetry.timestamp_ms < ready_at_ms {
            req.pending = true;
            return Ok(());
        }
        let desktop = matching_desktop(pkg.id(), &settings, &feed.desktop);
        let backdrop = Backdrop {
            wallpaper,
            origin_px: desktop.map_or(DEFAULT_ORIGIN_PX, |state| state.origin_px),
            // 圖示依項目位置對應：項目設定完全相同時才能借用
            tiles: desktop
                .filter(|state| settings.iter().all(|(k, v)| state.config.get(k) == Some(v)))
                .and_then(|state| state.tiles.clone()),
        };
        let config = preview_config(&pkg.manifest, settings, desktop, &self.samples, &self.local);
        let mode = mode_of(&pkg.manifest, &config.values);
        let kind = (mode, config.sample);
        let Some(index) = self.instance_index(wasm_host, pkg, kind, now_ms, req)? else {
            req.unchanged = true;
            return Ok(());
        };
        let Some(instance) = self.live.get_mut(index) else {
            return Ok(());
        };
        instance.last_used_ms = now_ms;
        instance.advance(pkg, &config, &self.history, ready_at_ms, now_ms);
        let (nodes, revision) = instance
            .nodes_for(
                req,
                backdrop.signature(config.sample),
                now_ms,
                &mut self.revisions,
            )
            .map_err(RenderFailure::Message)?;
        // 卡片投影的模糊依尺寸與深淺各做一次：趁每秒更新先備好另一個主題，切換主題時才不必等
        if let Some(other) = opposite_theme(req).filter(|_| {
            req.known_revision.is_some()
                && now_ms.abs_diff(self.warmed_at_ms) >= WARM_INTERVAL_MS
                && self.warmed.insert((req.size, req.pixels_per_dip.to_bits()))
        }) {
            self.warmed_at_ms = now_ms;
            let warm = ManagerThumbnailRequest {
                theme: other,
                ..req.clone()
            };
            let _ = rasterize(&mut self.offscreen, gpu, &warm, nodes, &backdrop);
        }
        if req.known_revision == Some(revision) {
            req.unchanged = true;
            self.stats.unchanged += 1;
            return Ok(());
        }
        let began = Instant::now();
        let mut thumb = rasterize(&mut self.offscreen, gpu, req, nodes, &backdrop)?;
        self.stats.raster_time += began.elapsed();
        thumb.revision = revision;
        thumb.sample = config.sample;
        self.device_rebuilds = 0;
        self.stats.rendered += 1;
        req.result = Some(Ok(thumb));
        Ok(())
    }

    /// 桌面上沒有音量小工具時，預覽自己列舉音訊輸出裝置（只讀本機，不連網）。
    fn refresh_audio_devices(&mut self, manifest: &WidgetManifest, now_ms: u64) {
        if !manifest.has_telemetry_permission("audio.volume") {
            return;
        }
        let from_desktop = self.feed.as_ref().is_some_and(|feed| {
            feed.desktop.iter().any(|state| {
                state.package == manifest.widget.id && state.config.contains_key(AUDIO_STATE_KEY)
            })
        });
        let fresh = self
            .local
            .audio_devices
            .as_ref()
            .is_some_and(|(at, _)| now_ms.abs_diff(*at) < AUDIO_REFRESH_MS);
        if !from_desktop && !fresh {
            let devices = deskkit_telemetry::enumerate_audio_output_devices();
            self.local.audio_devices = Some((
                now_ms,
                deskkit_telemetry::serialize_audio_devices_state(&devices),
            ));
        }
    }

    /// 取得（必要時載入）這個「套件＋模式」的沙盒；沙盒已滿且都在畫面上、而這只是每秒更新時為 `None`。
    fn instance_index(
        &mut self,
        wasm_host: &WasmComponentHost,
        pkg: &InstalledWidgetPackage,
        kind: (String, ThumbnailSample),
        now_ms: u64,
        req: &ManagerThumbnailRequest,
    ) -> Result<Option<usize>, RenderFailure> {
        // 重新安裝或升級後以新的程式碼重新載入
        self.live.retain(|i| {
            i.package != pkg.id()
                || i.sandbox.manifest().widget.version == pkg.manifest.widget.version
        });
        if let Some(index) = self
            .live
            .iter()
            .position(|i| i.package == pkg.id() && i.mode == kind.0 && i.sample == kind.1)
        {
            return Ok(Some(index));
        }
        if let Some((_, reason)) = self
            .failed
            .get(pkg.id())
            .filter(|(sha, _)| *sha == pkg.manifest_sha256)
        {
            return Err(RenderFailure::Message(reason.clone()));
        }
        if self.live.len() >= self.max_live {
            let used: Vec<u64> = self.live.iter().map(|i| i.last_used_ms).collect();
            match eviction_victim(&used, now_ms, req.known_revision.is_some()) {
                Some(victim) => drop(self.live.swap_remove(victim)),
                None => return Ok(None),
            }
        }
        match LiveInstance::load(wasm_host, pkg, kind, &self.defaults_dir) {
            Ok(instance) => {
                self.live.push(instance);
                self.stats.sandbox_loads += 1;
                self.stats.peak_live = self.stats.peak_live.max(self.live.len());
                Ok(Some(self.live.len() - 1))
            }
            Err(reason) => {
                self.failed.insert(
                    pkg.id().to_string(),
                    (pkg.manifest_sha256.clone(), reason.clone()),
                );
                Err(RenderFailure::Message(reason))
            }
        }
    }
}

impl Backdrop<'_> {
    /// 節點以外會改變像素的背景（桌布、裁切位置、啟動器圖示），以及示意樣本種類的摘要。
    fn signature(&self, sample: ThumbnailSample) -> u64 {
        let mut hasher = DefaultHasher::new();
        sample.hash(&mut hasher);
        if let Some(wallpaper) = self.wallpaper {
            wallpaper.source_path().hash(&mut hasher);
            let tint = wallpaper.dominant_tint();
            for channel in [tint.r, tint.g, tint.b] {
                channel.to_bits().hash(&mut hasher);
            }
            self.origin_px.hash(&mut hasher);
        }
        self.tiles
            .as_ref()
            .map(|tiles| Arc::as_ptr(tiles) as usize)
            .hash(&mut hasher);
        hasher.finish()
    }
}

/// 在背景刪除舊版留下的縮圖磁碟快取（即時預覽不寫磁碟）：只刪 `.dkt` 檔與空的資料夾。
pub fn remove_legacy_disk_cache(dir: PathBuf) {
    if !dir.is_dir() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("deskkit-thumb-cleanup".to_string())
        .spawn(move || {
            for entry in std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
            {
                let path = entry.path();
                if path
                    .extension()
                    .is_some_and(|ext| ext == "dkt" || ext == "tmp")
                {
                    let _ = std::fs::remove_file(path);
                }
            }
            // 還有其他檔案時會失敗並保留
            let _ = std::fs::remove_dir(&dir);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(id: &str) -> WidgetManifest {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../widgets")
            .join(format!("widget-{id}"))
            .join("manifest.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        WidgetManifest::from_toml_str(&text).unwrap()
    }

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    fn batch(timestamp_ms: u64) -> MaskedTelemetryBatch {
        MaskedTelemetryBatch {
            timestamp_ms,
            ..MaskedTelemetryBatch::default()
        }
    }

    fn samples() -> Samples {
        let mut samples = Samples::default();
        samples.refresh(1_796_869_800_000);
        samples
    }

    #[test]
    fn channels_are_leased_for_the_previewed_mode_only_and_released() {
        let manifest = manifest("system-monitor");
        let channels = |mode: &str| -> Vec<TelemetryChannel> {
            manifest
                .active_telemetry(&values(&[(MODE_CONFIG_KEY, mode)]))
                .iter()
                .filter_map(|name| TelemetryChannel::from_permission_name(name))
                .collect()
        };
        let (cpu, memory) = (channels("cpu"), channels("memory"));
        assert!(!cpu.is_empty() && !memory.is_empty());
        assert!(cpu.iter().any(|c| !memory.contains(c)));

        let mut leases = ChannelLeases::default();
        leases.want(&cpu, &[], 10_000);
        assert_eq!(preview_channels(), cpu);
        assert!(std::mem::take(&mut leases.changed));
        // 同一個模式再問：不重新訂閱
        leases.want(&cpu, &[], 11_000);
        assert!(!leases.changed);
        leases.want(&memory, &[], 12_000);
        // 處理器卡片捲出畫面後只剩記憶體的頻道
        leases.expire(11_000 + LEASE_IDLE_MS);
        assert_eq!(preview_channels(), memory);
        drop(leases);
        assert!(preview_channels().is_empty(), "關閉後不留訂閱");
    }

    #[test]
    fn previews_wait_for_the_first_trustworthy_reading() {
        let mut leases = ChannelLeases::default();
        let cpu = [TelemetryChannel::CpuUtility];
        // 桌面已在採集：目前的快照就能用
        assert_eq!(leases.want(&cpu, &cpu, 10_000), 1);
        let mut leases = ChannelLeases::default();
        // 差值類的頻道：第一筆不可信
        assert_eq!(leases.want(&cpu, &[], 10_000), 10_250);
        assert_eq!(leases.want(&cpu, &[], 11_000), 10_250);
        let mut leases = ChannelLeases::default();
        assert_eq!(
            leases.want(&[TelemetryChannel::MemorySummary], &[], 10_000),
            10_000
        );
        assert_eq!(leases.want(&[], &[], 10_000), 0);
    }

    #[test]
    fn history_keeps_only_real_batches_in_order() {
        let mut history = History::default();
        let performance = PerformanceBatch::default();
        history.push(&batch(0), &performance);
        assert!(history.entries.is_empty(), "還沒有任何快照");
        for ts in [1_000, 1_000, 2_000, 3_000] {
            history.push(&batch(ts), &performance);
        }
        let stamps = |after, ready| -> Vec<u64> {
            history
                .since(after, ready)
                .map(|(b, _)| b.timestamp_ms)
                .collect()
        };
        assert_eq!(stamps(0, 0), [1_000, 2_000, 3_000]);
        assert_eq!(stamps(2_000, 0), [3_000]);
        assert_eq!(stamps(0, 2_000), [2_000, 3_000], "訂閱前的讀數不採用");
        for ts in 4..200 {
            history.push(&batch(ts * 1_000), &performance);
        }
        assert_eq!(history.entries.len(), HISTORY_LEN);
        history.push(&batch(5_000), &performance);
        assert_eq!(history.entries.len(), 1, "時鐘回調後重新累積");
    }

    #[test]
    fn ai_usage_shows_a_sample_only_while_signed_out() {
        let manifest = manifest("ai-usage");
        let samples = samples();
        let state = |wire: &str| DesktopState {
            package: AI_USAGE_ID.to_string(),
            config: values(&[(AI_STATE_KEY, wire)]),
            ..DesktopState::default()
        };
        let build = |desktop: Option<&DesktopState>, credentials| {
            preview_config(
                &manifest,
                BTreeMap::new(),
                desktop,
                &samples,
                &LocalState {
                    ai_credentials: credentials,
                    ..LocalState::default()
                },
            )
        };
        let signed_out = state("v1|ok|1|codex,signed_out,,,,|claude,signed_out,,,,");
        let config = build(Some(&signed_out), false);
        assert_eq!(config.sample, ThumbnailSample::SignedOut);
        assert!(config.values[AI_STATE_KEY].starts_with("v1|preview|"));
        assert_eq!(
            config.values[AI_STATE_KEY].matches(",ok,").count(),
            4,
            "每個服務都是登入後的樣子"
        );
        // 任一服務已登入：真實資料；連不上也不拿樣本冒充
        for wire in [
            "v1|ok|1|codex,ok,10,20,1,2|claude,signed_out,,,,",
            "v1|ok|1|codex,error,,,,",
        ] {
            let real = state(wire);
            let config = build(Some(&real), false);
            assert_eq!(config.sample, ThumbnailSample::None, "{wire}");
            assert_eq!(config.values[AI_STATE_KEY], wire);
        }
        // 桌面上沒有 AI 小工具：看有沒有憑證
        assert_eq!(build(None, false).sample, ThumbnailSample::SignedOut);
        assert_eq!(
            build(None, true).sample,
            ThumbnailSample::NoData,
            "已登入但從未同步過"
        );
        // 桌面上沒有，或桌面上的還沒同步過：用最近一次同步的結果
        let last = "v1|ok|1|codex,ok,17,63,,|claude,unknown,,,,";
        let local = LocalState {
            ai_state: Some(last.to_string()),
            ..LocalState::default()
        };
        let waiting = state("v1|ok||codex,unknown,,,,|claude,unknown,,,,");
        for desktop in [None, Some(&waiting)] {
            let config = preview_config(&manifest, BTreeMap::new(), desktop, &samples, &local);
            assert_eq!(config.sample, ThumbnailSample::None);
            assert_eq!(config.values[AI_STATE_KEY], last);
        }
    }

    #[test]
    fn calendar_shows_a_sample_only_until_a_source_is_linked() {
        let manifest = manifest("time");
        let samples = samples();
        let build = |pairs: &[(&str, &str)]| {
            preview_config(
                &manifest,
                values(pairs),
                None,
                &samples,
                &LocalState::default(),
            )
        };
        let unlinked = build(&[(MODE_CONFIG_KEY, "calendar"), ("show_events", "true")]);
        assert_eq!(unlinked.sample, ThumbnailSample::SignedOut);
        assert!(unlinked.values[CALENDAR_STATE_KEY].contains(";st=ok;preview=1;"));
        for key in CALENDAR_SOURCE_KEYS {
            let linked = build(&[(MODE_CONFIG_KEY, "calendar"), (key, "x")]);
            assert_eq!(linked.sample, ThumbnailSample::None, "{key}");
            assert!(!linked.values.contains_key(CALENDAR_STATE_KEY));
        }
        assert_eq!(
            build(&[(MODE_CONFIG_KEY, "digital")]).sample,
            ThumbnailSample::None
        );
    }

    #[test]
    fn weather_and_stocks_show_labelled_samples_until_real_data_arrives() {
        let now_ms = 1_800_000_000_000;
        let mut samples = Samples::default();
        samples.refresh(now_ms);
        let build = |id: &str, pairs: &[(&str, &str)], live: Option<(&str, &str)>| {
            let manifest = manifest(id);
            let desktop = live.map(|live| DesktopState {
                package: manifest.widget.id.clone(),
                config: values(&[live]),
                ..DesktopState::default()
            });
            preview_config(
                &manifest,
                values(pairs),
                desktop.as_ref(),
                &samples,
                &LocalState::default(),
            )
        };
        let weather = build("weather", &[("city", "高雄")], None);
        assert_eq!(weather.sample, ThumbnailSample::NoData);
        assert!(weather.values[WEATHER_STATE_KEY].starts_with("高雄|26|"));
        let real = build("weather", &[], Some((WEATHER_STATE_KEY, "台北|21|")));
        assert_eq!(real.sample, ThumbnailSample::None);
        assert_eq!(real.values[WEATHER_STATE_KEY], "台北|21|");

        let stocks = build("stocks", &[("symbols", "TSLA")], None);
        assert_eq!(stocks.sample, ThumbnailSample::NoData);
        assert_eq!(stocks.values["symbols"], "2330,0050,AAPL,NVDA,^TWII");
        let wire = &stocks.values[STOCKS_STATE_KEY];
        assert!(wire.starts_with("1|1800000000|"), "{wire}");
        assert!(wire.contains(";2330|台積電|TWD|2110|2115|"), "{wire}");
        // 全部取得失敗還是沒有資料；有任何一筆報價就用真實資料與使用者自己的代號
        let failed = (STOCKS_STATE_KEY, "1|1|480;TSLA||||||");
        assert_eq!(
            build("stocks", &[("symbols", "TSLA")], Some(failed)).sample,
            ThumbnailSample::NoData
        );
        let quote = (STOCKS_STATE_KEY, "1|1|480;TSLA|Tesla|USD|300|290|1|");
        let real = build("stocks", &[("symbols", "TSLA")], Some(quote));
        assert_eq!(real.sample, ThumbnailSample::None);
        assert_eq!(real.values["symbols"], "TSLA");
        assert_eq!(real.values[STOCKS_STATE_KEY], quote.1);
    }

    #[test]
    fn private_todo_content_and_accounts_never_reach_previews() {
        let manifest = manifest("focus");
        let settings = preview_settings(
            &manifest,
            &values(&[
                ("notes_raw", "買牛奶"),
                ("todo_state", "secret"),
                ("apple_id", "me@example.com"),
                ("google_client_secret", "s"),
            ]),
        );
        assert!(settings.values().all(String::is_empty), "{settings:?}");
        assert!(!settings.contains_key("notes_raw") && !settings.contains_key("todo_state"));
    }

    #[test]
    fn weather_from_another_city_is_not_used() {
        let state = |city: &str| DesktopState {
            package: WEATHER_ID.to_string(),
            config: values(&[("city", city), ("weather_live_state", city)]),
            ..DesktopState::default()
        };
        let empty = DesktopState {
            package: WEATHER_ID.to_string(),
            config: values(&[("city", "高雄"), ("unit", "celsius")]),
            ..DesktopState::default()
        };
        let desktop = [empty, state("台北"), state("高雄")];
        let found = |city: &str| {
            matching_desktop(WEATHER_ID, &values(&[("city", city)]), &desktop)
                .and_then(|s| s.config.get("city").cloned())
        };
        assert_eq!(found("高雄").as_deref(), Some("高雄"));
        assert_eq!(found("台中"), None);
        // 同城市的兩個小工具：用已經有資料的那一個
        let settings = values(&[("city", "高雄"), ("unit", "celsius")]);
        assert!(
            matching_desktop(WEATHER_ID, &settings, &desktop)
                .is_some_and(|s| s.config.contains_key(WEATHER_STATE_KEY))
        );
    }

    #[test]
    fn identical_content_keeps_its_revision() {
        let node = |text: &str| {
            vec![FlatUiNode {
                id: 0,
                parent: None,
                kind: deskkit_common::FlatNodeKind::VStack,
                style: deskkit_common::StyleProps::default(),
                accessible_label: Some(text.to_string()),
            }]
        };
        let mut revisions = 0;
        let mut card = Rendered {
            theme: ThemeMode::Dark,
            epoch: 0,
            nodes: Vec::new(),
            backdrop: 7,
            revision: 0,
        };
        assert_eq!(card.update(Some(node("12%")), 7, &mut revisions), 1);
        // 沒有重跑，或重跑後節點相同：版次不變（宿主回覆 `unchanged`，不繪製）
        assert_eq!(card.update(None, 7, &mut revisions), 1);
        assert_eq!(card.update(Some(node("12%")), 7, &mut revisions), 1);
        assert_eq!(card.update(Some(node("13%")), 7, &mut revisions), 2);
        assert_eq!(card.update(None, 8, &mut revisions), 3, "桌布改變");
    }

    #[test]
    fn refreshes_never_evict_a_sandbox_that_is_on_screen() {
        let used = [9_500, 9_000, 9_900];
        assert_eq!(eviction_victim(&used, 10_000, true), None);
        // 首圖一定要做得出來；太久沒用的沙盒隨時可以讓出
        assert_eq!(eviction_victim(&used, 10_000, false), Some(1));
        assert_eq!(eviction_victim(&used, 9_000 + HOT_MS, true), Some(1));
        assert_eq!(eviction_victim(&[], 0, false), None);
    }
}
