//! 小工具庫展示架的即時預覽（宿主端）：看得見的卡片用真實遙測、真實時鐘與宿主回寫的資料，每秒更新一次。
//!
//! - **資料來源**（[`LiveFeed`]）：桌面目前的遙測快照，加上桌面小工具已取得的天氣、報價、行程、AI 用量與
//!   音訊裝置。預覽自己不連網、不執行動作：沙盒送出的宿主動作一律丟棄。
//! - **頻道租約**（[`ChannelLeases`]）：預覽的模式需要而桌面沒有訂閱的頻道，只在卡片看得見時訂閱；
//!   [`LEASE_IDLE_MS`] 沒有人要就退訂。租約清單由 [`preview_channels`] 併入遙測執行緒的頻道清單。
//!   第一筆可信的讀數送達前回覆「處理中」，管理中心維持骨架或上一張圖；換外觀時若先前已有可信的讀數
//!   （[`ChannelLeases::trusts`]），先用它們立刻重畫，新的讀數由每秒更新另外取得。
//! - **本機狀態**（[`LocalProbe`]）：音訊裝置與 AI 用量的快取在背景執行緒讀取，UI 執行緒只讀結果。
//! - **背景準備**（[`Preparer`]）：套件程式碼、清楚的桌布與相簿示意圖片在背景執行緒備好；載入沙盒、取得內容、排版與繪製分成
//!   幾次做，中間讓出畫格。
//! - **走勢歷史**：開啟期間保留最近 [`HISTORY_LEN`] 筆真實批次，新載入的沙盒重播這些批次；只有一筆讀數時
//!   小工具自己畫成水平線，不補造數值。
//! - **沙盒**：每個「套件＋模式」一個暫時性沙盒（KV 只在記憶體、不能發通知），最多 [`MAX_LIVE_SANDBOXES`]
//!   個；同模式的不同尺寸共用。每秒更新時不會為了重新載入沙盒而擠掉其他看得見的卡片。
//! - **內容版次**：UI 節點與背景都沒變時回覆 `unchanged`，不繪製、不回讀、不上傳。
//! - **沒有資料時**：改畫固定的示意內容（[`crate::sample_previews`]），並在回覆中標明
//!   （[`deskkit_render::ManagerThumbnail::sample`]），由管理中心標示「示意」；真實資料一到就換回即時預覽。示意內容
//!   只送進這裡的暫時性沙盒，不會到桌面、設定檔、快取或帳號。
//!
//! 預覽圖不寫入磁碟：內容可能含行程標題等個人資料，而且一秒後就過期。

#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use deskkit_common::family::registry::MODE_CONFIG_KEY;
use deskkit_common::package::{InstalledWidgetPackage, PackageRegistry, serialize_config_kv};
use deskkit_common::widget_look::StylePick;
use deskkit_common::{
    FlatUiNode, MaskedTelemetryBatch, PerformanceBatch, RefreshMode, ThemeMode, WidgetManifest,
    WidgetSize, ui_copy,
};
use deskkit_render::{
    ManagerThumbnailRequest, OffscreenRenderer, SharedGpuDevice, TileImages, WallpaperBlurCache,
};
use deskkit_runtime::{ComponentFrameContext, SandboxedComponentWidget, WasmComponentHost};
use deskkit_telemetry::{SECOND_SAMPLE_MS, TelemetryChannel, TelemetryWorker};

use crate::ActiveWidget;
use crate::sample_previews::{self, REAL_GRACE_MS, Readings, Sample};
use crate::thumb_prepare::Preparer;
use crate::thumbnails::{Backdrop, RenderFailure, packet_of, rasterize};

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
/// 本機的 AI 用量快取與登入狀態重新讀取的間隔。
const AI_REFRESH_MS: u64 = 1_000;
/// 離屏繪製遺失 GPU 裝置後，等這麼久再重建離屏資源重試。
const DEVICE_RETRY_DELAY: Duration = Duration::from_secs(2);
/// 重建離屏資源的次數上限：仍遺失裝置就回報失敗，不再重試（重新開啟管理中心才再試）。
const MAX_DEVICE_REBUILDS: u32 = 3;
/// 預先準備另一個主題的卡片投影：每隔這麼久最多準備一種尺寸。
const WARM_INTERVAL_MS: u64 = 900;
/// 可以分次做時，一步超過這麼久就先讓出畫格，下一次才做下一步。
const STEP: Duration = Duration::from_millis(2);
/// 小工具不在桌面上時，毛玻璃取用桌布的這個位置（螢幕實體像素）。
const DEFAULT_ORIGIN_PX: (i32, i32) = (96, 96);

const ALBUM_ID: &str = "com.deskkit.album";
/// 示意的專輯封面與相簿用同一組圖片
const MEDIA_ID: &str = "com.deskkit.media";
pub const AI_USAGE_ID: &str = "com.deskkit.ai-usage";
const WEATHER_ID: &str = "com.deskkit.weather";
const STOCKS_ID: &str = "com.deskkit.stocks";
/// 有待辦清單的套件：預覽不帶入待辦內容與帳號設定，只顯示空清單。
const TODO_IDS: [&str; 2] = ["com.deskkit.focus", "com.deskkit.notes"];
/// 待辦的帳號設定。
const TODO_ACCOUNT_KEYS: [&str; 5] = [
    "google_client_id",
    "google_client_secret",
    "ms_client_id",
    "apple_id",
    "apple_app_password",
];
pub const AI_STATE_KEY: &str = "ai_live_state";
const AUDIO_STATE_KEY: &str = "audio_devices_state";
const CALENDAR_STATE_KEY: &str = "calendar_events_state";
const CALENDAR_ACCOUNT_KEY: &str = "calendar_account_state";
const CALENDAR_ID: &str = "com.deskkit.time";
const WEATHER_STATE_KEY: &str = "weather_live_state";
const STOCKS_STATE_KEY: &str = "stocks_live_state";
/// 天氣與股票的狀態：宿主沒有資料，也沒有正在進行的更新。
const NO_DATA_WIRE: &str = "none";
/// 由宿主回寫、可以帶進預覽的資料。待辦內容（`notes_raw`、`todo_state`）不在其中。
const HOST_STATE_KEYS: [&str; 6] = [
    WEATHER_STATE_KEY,
    STOCKS_STATE_KEY,
    CALENDAR_STATE_KEY,
    CALENDAR_ACCOUNT_KEY,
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

/// 剛訂閱的頻道最晚多久會有第二筆讀數；行程的第二筆由 [`deskkit_telemetry::TelemetryHub`] 提早讀取，
/// 最慢在訂閱 `SECOND_SAMPLE_MS` 之後的下一個整秒。
fn second_sample_after_ms(channel: TelemetryChannel) -> u64 {
    let interval = channel.default_min_interval_ms();
    if channel == TelemetryChannel::ProcessTop {
        interval.min(SECOND_SAMPLE_MS + 1_000)
    } else {
        interval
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

/// 已退訂的頻道曾經有可信讀數的期間（批次時間戳，含頭尾）。
#[derive(Debug, Clone, Copy)]
struct PastSpan {
    channel: TelemetryChannel,
    from_ms: u64,
    to_ms: u64,
}

/// 看得見的預覽需要的遙測頻道；釋放時清空 [`preview_channels`]。
#[derive(Debug, Default)]
struct ChannelLeases {
    leases: Vec<Lease>,
    /// 退訂前的可信期間：走勢歷史中這段時間的批次仍可重播
    past: Vec<PastSpan>,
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
                now_ms + second_sample_after_ms(channel) + slack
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
        let (kept, expired): (Vec<Lease>, Vec<Lease>) = self
            .leases
            .iter()
            .copied()
            .partition(|l| now_ms.abs_diff(l.last_wanted_ms) < LEASE_IDLE_MS);
        if expired.is_empty() {
            return;
        }
        self.leases = kept;
        self.past.extend(
            expired
                .iter()
                .filter(|l| l.ready_at_ms <= now_ms)
                .map(|l| PastSpan {
                    channel: l.channel,
                    from_ms: l.ready_at_ms,
                    to_ms: now_ms,
                }),
        );
        self.publish();
    }

    /// `ts` 的批次是否有 `channels` 全部的可信讀數（目前的租約，或退訂以前的期間）。
    fn trusts(&self, channels: &[TelemetryChannel], ts: u64) -> bool {
        channels.iter().all(|channel| {
            self.leases
                .iter()
                .any(|l| l.channel == *channel && l.ready_at_ms <= ts)
                || self
                    .past
                    .iter()
                    .any(|p| p.channel == *channel && (p.from_ms..=p.to_ms).contains(&ts))
        })
    }

    /// 放掉早於 `oldest_ms`（走勢歷史最舊的一筆）的期間。
    fn forget_before(&mut self, oldest_ms: u64) {
        self.past.retain(|p| p.to_ms >= oldest_ms);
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

    /// 晚於 `after_ms`、且 `channels` 都有可信讀數的批次。
    fn since<'a>(
        &'a self,
        after_ms: u64,
        channels: &'a [TelemetryChannel],
        leases: &'a ChannelLeases,
    ) -> impl Iterator<Item = &'a (MaskedTelemetryBatch, PerformanceBatch)> {
        self.entries.iter().filter(move |(batch, _)| {
            batch.timestamp_ms > after_ms && leases.trusts(channels, batch.timestamp_ms)
        })
    }

    /// 最舊一筆的時間（沒有任何一筆時為 `None`）。
    fn oldest_ms(&self) -> Option<u64> {
        self.entries.front().map(|(batch, _)| batch.timestamp_ms)
    }
}

/// 一張預覽的讀數狀況。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readiness {
    /// 目前的批次就有可信的讀數
    Fresh,
    /// 新的讀數還沒到，但有先前的可以立刻重畫
    Earlier,
    /// 從來沒有可信的讀數
    Nothing,
}

/// 換外觀（沒有已知版次）時有先前的讀數就先畫；每秒更新只收新的讀數。
const fn may_draw(readiness: Readiness, refresh: bool) -> bool {
    match readiness {
        Readiness::Fresh => true,
        Readiness::Earlier => !refresh,
        Readiness::Nothing => false,
    }
}

/// 一張預覽要帶進沙盒的設定。
#[derive(Debug, Clone, PartialEq, Eq)]
struct PreviewConfig {
    /// 設定值與宿主回寫的資料
    values: BTreeMap<String, String>,
    /// 有宿主回寫的狀態：用來回覆小工具的同步要求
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
pub fn has_quote(wire: &str) -> bool {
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

/// AI 用量的狀態中，各服務是否有任何一個符合 `wanted`（`v2|<宿主狀態>|<時間>|<服務>;<狀態>;…`；
/// 舊版 `v1` 以逗號分欄）。
fn ai_any_status(wire: &str, wanted: &[&str]) -> bool {
    wire.split('|')
        .skip(3)
        .filter_map(|entry| entry.split([';', ',']).nth(1))
        .any(|status| wanted.contains(&status))
}

/// AI 用量的真實狀態。`ok` 與 `error`（登入過、這次連不上）都是結果；依序取桌面上的結果、桌面上明確的
/// 未登入、最近一次同步的結果。都沒有時只回報登入狀態：沒有憑證是未登入，有憑證是還沒有資料
/// （正在取得時為更新中）。
///
/// 桌面上的「未登入」可能是登入之前留下的：本機已有憑證時不採用，預覽不會和帳號清單互相矛盾。
fn ai_state(desktop: Option<&String>, local: &LocalState) -> String {
    let has_result = |wire: &&String| ai_any_status(wire, &["ok", "error", "refused"]);
    let signed_out =
        |wire: &&String| ai_any_status(wire, &["signed_out"]) && !ai_any_status(wire, &["unknown"]);
    desktop
        .filter(|wire| has_result(wire) || (local.ai_credentials.is_empty() && signed_out(wire)))
        .or_else(|| local.ai_state.as_ref().filter(has_result))
        .cloned()
        .unwrap_or_else(|| {
            // 有憑證但登入已過期；正在登入或取得時以憑證為準
            let expired = |id: &str| {
                !local.ai_busy
                    && local
                        .ai_state
                        .as_ref()
                        .is_some_and(|wire| wire.contains(&format!("|{id};signed_out;")))
            };
            let mut waiting = false;
            let providers: Vec<String> = deskkit_common::ai_providers::offered_ai_providers()
                .map(|provider| {
                    let linked =
                        local.ai_credentials.contains(&provider.id) && !expired(provider.id);
                    waiting |= linked;
                    let status = if linked { "unknown" } else { "signed_out" };
                    format!("{};{status};", provider.id)
                })
                .collect();
            let host = if waiting && local.ai_busy {
                "syncing"
            } else {
                "ok"
            };
            format!("v2|{host}||{}", providers.join("|"))
        })
}

/// 沒有桌面小工具可參考時，預覽自己從本機得知的狀態。
#[derive(Debug, Clone, Default)]
struct LocalState {
    /// 有憑證檔的 AI 服務
    ai_credentials: Vec<&'static str>,
    /// 最近一次同步的 AI 用量
    ai_state: Option<String>,
    /// 正在登入或取得 AI 用量
    ai_busy: bool,
    /// 已連結的行事曆帳號（`calendar_account_state`）
    calendar_accounts: Option<String>,
    /// 音訊輸出裝置的狀態字串
    audio_devices: Option<String>,
}

/// 請背景執行緒讀取的本機狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalQuery {
    /// 最近一次同步的 AI 用量與登入狀態
    Ai,
    /// 已連結的行事曆帳號
    Calendar,
    /// 音訊輸出裝置
    Audio,
}

/// 背景執行緒的回覆。
#[derive(Debug, Clone, PartialEq, Eq)]
enum LocalAnswer {
    Ai {
        credentials: Vec<&'static str>,
        state: Option<String>,
        busy: bool,
    },
    Calendar(Option<String>),
    /// 讀不到時為 `None`
    Audio(Option<String>),
}

/// 一種本機狀態的查詢進度。
#[derive(Debug, Clone, Copy, Default)]
struct QueryProgress {
    /// 最近一次詢問的時間
    asked_ms: Option<u64>,
    waiting: bool,
    answered: bool,
}

impl QueryProgress {
    /// 該不該再問一次。
    fn is_due(&self, now_ms: u64, every_ms: u64) -> bool {
        !self.waiting
            && self
                .asked_ms
                .is_none_or(|at| now_ms.abs_diff(at) >= every_ms)
    }
}

/// 在背景執行緒讀取本機狀態（Core Audio 列舉、AI 快取與憑證檔）：UI 執行緒只送出要求與收回覆，不等待。
/// 釋放時要求通道關閉，執行緒自行結束。
struct LocalProbe {
    ask: Option<Sender<LocalQuery>>,
    answers: Receiver<LocalAnswer>,
    ai: QueryProgress,
    calendar: QueryProgress,
    audio: QueryProgress,
}

impl LocalProbe {
    fn spawn(answer: impl Fn(LocalQuery) -> LocalAnswer + Send + 'static) -> Self {
        let (ask, queries) = mpsc::channel::<LocalQuery>();
        let (reply, answers) = mpsc::channel();
        let started = std::thread::Builder::new()
            .name("deskkit-preview-local".to_string())
            .spawn(move || {
                for query in queries {
                    if reply.send(answer(query)).is_err() {
                        break;
                    }
                }
            });
        if let Err(err) = &started {
            tracing::warn!(error = %err, "無法啟動預覽的本機狀態執行緒");
        }
        Self {
            ask: started.is_ok().then_some(ask),
            answers,
            ai: QueryProgress::default(),
            calendar: QueryProgress::default(),
            audio: QueryProgress::default(),
        }
    }

    /// 收下已完成的回覆。
    fn collect(&mut self, local: &mut LocalState) {
        while let Ok(answer) = self.answers.try_recv() {
            let progress = match answer {
                LocalAnswer::Ai {
                    credentials,
                    state,
                    busy,
                } => {
                    local.ai_credentials = credentials;
                    local.ai_state = state;
                    local.ai_busy = busy;
                    &mut self.ai
                }
                LocalAnswer::Calendar(accounts) => {
                    local.calendar_accounts = accounts;
                    &mut self.calendar
                }
                LocalAnswer::Audio(devices) => {
                    // 讀不到時保留上一次的清單
                    local.audio_devices = devices.or(local.audio_devices.take());
                    &mut self.audio
                }
            };
            progress.waiting = false;
            progress.answered = true;
        }
    }

    /// 需要 `query`：太舊時請背景重新讀取。回傳是否已有結果可用（背景執行緒無法使用時不再等待）。
    fn want(&mut self, query: LocalQuery, now_ms: u64) -> bool {
        let (progress, every_ms) = match query {
            LocalQuery::Ai => (&mut self.ai, AI_REFRESH_MS),
            LocalQuery::Calendar => (&mut self.calendar, AI_REFRESH_MS),
            LocalQuery::Audio => (&mut self.audio, AUDIO_REFRESH_MS),
        };
        if progress.is_due(now_ms, every_ms) {
            progress.asked_ms = Some(now_ms);
            if self.ask.as_ref().is_some_and(|ask| ask.send(query).is_ok()) {
                progress.waiting = true;
            } else {
                self.ask = None;
            }
        }
        progress.answered || self.ask.is_none()
    }
}

/// 讀取本機狀態（背景執行緒）：只讀本機，不連網；憑證檔只確認存不存在。
fn read_local(data_dir: &Path, query: LocalQuery) -> LocalAnswer {
    match query {
        LocalQuery::Ai => {
            let secrets = data_dir.join("secrets");
            LocalAnswer::Ai {
                credentials: deskkit_common::ai_providers::offered_ai_providers()
                    .map(|p| p.id)
                    .filter(|id| secrets.join(format!("ai-{id}.bin")).is_file())
                    .collect(),
                state: deskkit_connect::last_live_state(data_dir),
                busy: deskkit_connect::accounts::ai_busy(),
            }
        }
        LocalQuery::Calendar => LocalAnswer::Calendar(
            deskkit_connect::accounts::linked_state(CALENDAR_ID, data_dir).map(|(_, wire)| wire),
        ),
        LocalQuery::Audio => LocalAnswer::Audio(
            deskkit_telemetry::enumerate_audio_output_devices()
                .ok()
                .map(|devices| deskkit_telemetry::serialize_audio_devices_state(&devices)),
        ),
    }
}

/// 組出這張預覽的設定：桌面上或本機已有的真實資料；沒有時如實告知小工具。
fn preview_config(
    manifest: &WidgetManifest,
    settings: BTreeMap<String, String>,
    desktop: Option<&DesktopState>,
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
    if let Some(devices) = local
        .audio_devices
        .as_ref()
        .filter(|_| manifest.has_telemetry_permission("audio.volume"))
    {
        values
            .entry(AUDIO_STATE_KEY.to_string())
            .or_insert_with(|| devices.clone());
    }
    if id == AI_USAGE_ID {
        let state = ai_state(values.get(AI_STATE_KEY), local);
        values.insert(AI_STATE_KEY.to_string(), state);
        has_host_state = true;
    }
    // 桌面上沒有行事曆小工具：本機已有連結的帳號時不說還沒連結
    if let Some(accounts) = local
        .calendar_accounts
        .as_ref()
        .filter(|_| id == CALENDAR_ID)
    {
        values
            .entry(CALENDAR_ACCOUNT_KEY.to_string())
            .or_insert_with(|| accounts.clone());
    }
    // 沒有連結行事曆時的提示與桌面卡片一致
    crate::accounts::apply_sign_in_state(&mut values, manifest);
    // 預覽不會去取得天氣與報價：明確告知沒有資料，小工具才不會一直等到逾時
    let feed_key = match id {
        WEATHER_ID => Some(WEATHER_STATE_KEY),
        STOCKS_ID => Some(STOCKS_STATE_KEY),
        _ => None,
    };
    if let Some(key) = feed_key {
        values
            .entry(key.to_string())
            .or_insert_with(|| NO_DATA_WIRE.to_string());
        has_host_state = true;
    }
    PreviewConfig {
        values,
        has_host_state,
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

/// 沙盒顯示的內容；示意內容與真實資料各用一個沙盒，不會混在一起。
enum Content {
    Real,
    /// 已送入的示意內容；還沒送入時為 `None`
    Sample(Option<Sample>),
}

/// 一個「套件＋模式＋樣式」的預覽沙盒。
struct LiveInstance {
    package: String,
    mode: String,
    /// 展示架上的樣式：每種樣式各有自己的沙盒，每秒更新時不必來回換設定
    style: Option<StylePick>,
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
    content: Content,
    /// 這個尺寸做到哪一步就讓出了；同一步不會讓出第二次
    paused_at: Option<(WidgetSize, Step)>,
}

/// 可以分次做的預覽，讓出畫格之前完成的一步。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Content,
    Layout,
}

impl LiveInstance {
    fn load(
        wasm_host: &WasmComponentHost,
        pkg: &InstalledWidgetPackage,
        (mode, style): (String, Option<StylePick>),
        sample: bool,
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
            style,
            sandbox,
            config: BTreeMap::new(),
            fed_ts: 0,
            wake_due_ms: 0,
            epoch: 0,
            rendered: HashMap::new(),
            last_used_ms: 0,
            paused_at: None,
            content: if sample {
                Content::Sample(None)
            } else {
                Content::Real
            },
        })
    }

    /// 送進最新的設定、遙測與時間（與桌面小工具每秒收到的相同）；沙盒送出的宿主動作全部丟棄。
    fn advance(
        &mut self,
        pkg: &InstalledWidgetPackage,
        config: &PreviewConfig,
        readings: (&History, &ChannelLeases, &[TelemetryChannel]),
        now_ms: u64,
    ) {
        let (history, leases, channels) = readings;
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
        for (batch, performance) in history.since(self.fed_ts, channels, leases) {
            self.fed_ts = batch.timestamp_ms;
            if self
                .sandbox
                .on_telemetry_with_performance(batch, performance)
                .is_ok_and(|(dirty, _)| dirty)
            {
                self.epoch += 1;
            }
        }
        if let Some(at) = self.sandbox.take_next_wakeup_ms() {
            self.wake_due_ms = self
                .wake_due_ms
                .min(crate::next_wakeup_due(now_ms, Some(at)));
        }
        let due = crate::policy::wakeup_is_due(now_ms, self.wake_due_ms);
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

    /// 送進示意內容（設定改變或時間太舊時才重新送入）；回傳內容的時間。之後的繪製固定在這個時間，
    /// 所以每秒確認時內容不變、不會重畫。
    fn show_sample(
        &mut self,
        manifest: &WidgetManifest,
        settings: &BTreeMap<String, String>,
        now_ms: u64,
    ) -> u64 {
        let shown = match &self.content {
            Content::Sample(shown) => shown.as_ref(),
            Content::Real => None,
        };
        let at_ms = shown
            .map(|s| s.at_ms)
            .filter(|at| now_ms.abs_diff(*at) < sample_previews::REFRESH_MS)
            .unwrap_or(now_ms);
        let next = Sample::new(manifest, settings, at_ms);
        if shown != Some(&next) {
            next.feed(&mut self.sandbox, &self.mode);
            self.content = Content::Sample(Some(next));
            self.epoch += 1;
        }
        at_ms
    }

    fn push_config(&mut self) {
        let _ = self
            .sandbox
            .on_config_changed(&serialize_config_kv(&self.config));
    }

    /// `req` 尺寸的節點不必重跑 `on_render`。
    fn is_current(&self, req: &ManagerThumbnailRequest) -> bool {
        self.rendered
            .get(&req.size)
            .is_some_and(|r| r.theme == req.theme && r.epoch == self.epoch)
    }

    /// 取得 `req` 尺寸的節點與版次；內容與背景都沒變時版次不變。
    fn nodes_for(
        &mut self,
        req: &ManagerThumbnailRequest,
        backdrop: u64,
        now_ms: u64,
        revisions: &mut u64,
    ) -> Result<(&[FlatUiNode], u64), String> {
        let fresh = if self.is_current(req) {
            None
        } else {
            let (width_dip, height_dip) = req.size.dip_dimensions();
            let (mut nodes, _) = self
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
            if matches!(self.content, Content::Sample(_)) {
                crate::media_host::dress_sample(&mut nodes);
            }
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

/// 沒有真實資料（`empty`）時要不要換成示意內容。讀數短暫中斷（`momentary`：資料來自遙測，例如換歌）
/// 時先維持真實的畫面。
fn shows_sample(
    last_real_ms: &mut HashMap<(String, String), u64>,
    content: (&str, &str),
    empty: bool,
    momentary: bool,
    now_ms: u64,
) -> bool {
    let key = (content.0.to_string(), content.1.to_string());
    if !empty {
        last_real_ms.insert(key, now_ms);
        return false;
    }
    !(momentary
        && last_real_ms
            .get(&key)
            .is_some_and(|at| now_ms.abs_diff(*at) < REAL_GRACE_MS))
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
    /// 最久的一次：載入沙盒
    pub longest_load: Duration,
    /// 最久的一次：送進資料並取得內容
    pub longest_content: Duration,
    /// 最久的一次：排版、繪製與回讀
    pub longest_raster: Duration,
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
    /// 各「套件＋模式」最近一次有真實資料的時間
    last_real_ms: HashMap<(String, String), u64>,
    /// 背景執行緒最近一次讀到的本機狀態
    local: LocalState,
    probe: LocalProbe,
    prepare: Preparer,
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
        let data_dir = data_dir.to_path_buf();
        Self {
            offscreen: OffscreenRenderer::new(gpu),
            font_files: Vec::new(),
            live: Vec::new(),
            max_live: max_live.max(1),
            failed: HashMap::new(),
            feed: None,
            history: History::default(),
            leases: ChannelLeases::default(),
            last_real_ms: HashMap::new(),
            local: LocalState {
                // 讀到結果以前不宣稱未登入
                ai_credentials: deskkit_common::ai_providers::offered_ai_providers()
                    .map(|p| p.id)
                    .collect(),
                ..LocalState::default()
            },
            probe: LocalProbe::spawn(move |query| read_local(&data_dir, query)),
            prepare: Preparer::spawn(),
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
        if let Some(oldest) = self.history.oldest_ms() {
            self.leases.forget_before(oldest);
        }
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
        if !self
            .live
            .iter()
            .any(|i| i.package == ALBUM_ID || i.package == MEDIA_ID)
        {
            self.prepare.release_photos();
        }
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
        let Some(pkg) = registry.get_or_available(&req.widget_id) else {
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

    /// 宿主手上最新的資料裡，這種內容是否沒有東西可以顯示。讀數還沒到時不下結論（`false`）。
    fn has_no_data(
        &self,
        package: &str,
        mode: &str,
        values: &BTreeMap<String, String>,
        channels: &[TelemetryChannel],
        readiness: Readiness,
    ) -> bool {
        let latest = if readiness == Readiness::Fresh {
            self.feed.as_ref().map(|f| (&f.telemetry, &f.performance))
        } else {
            let trusted = self.history.since(0, channels, &self.leases).last();
            trusted.map(|(telemetry, performance)| (telemetry, performance))
        };
        latest.is_some_and(|(telemetry, performance)| {
            let readings = Readings {
                telemetry,
                performance,
            };
            sample_previews::needs_sample(package, mode, values, readings)
        })
    }

    #[allow(clippy::too_many_lines)] // 依序：資料是否就緒、載入、送資料、繪製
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
            .shown_telemetry(&settings, req.size)
            .filter_map(|name| TelemetryChannel::from_permission_name(name))
            .collect();
        let local_ready = self.want_local_state(&pkg.manifest, now_ms);
        let Some(feed) = self.feed.as_ref() else {
            return Ok(());
        };
        let ready_at_ms = self.leases.want(&channels, &feed.desktop_channels, now_ms);
        let mode = mode_of(&pkg.manifest, &settings);
        let readiness = if channels.is_empty() || feed.telemetry.timestamp_ms >= ready_at_ms {
            Readiness::Fresh
        } else if self
            .live
            .iter()
            .any(|i| i.package == pkg.id() && i.mode == mode && i.fed_ts > 0)
            || self
                .history
                .since(0, &channels, &self.leases)
                .next()
                .is_some()
        {
            Readiness::Earlier
        } else {
            Readiness::Nothing
        };
        if !local_ready || !may_draw(readiness, req.known_revision.is_some()) {
            req.pending = true;
            return Ok(());
        }
        let desktop = matching_desktop(pkg.id(), &settings, &feed.desktop);
        let backdrop = Backdrop {
            wallpaper,
            origin_px: desktop.map_or(DEFAULT_ORIGIN_PX, |state| state.origin_px),
            // 圖示依項目位置對應：項目設定完全相同時才能借用
            // 樣式不影響圖示
            tiles: desktop
                .filter(|state| {
                    let style = req.shown.style.as_ref().map(|s| s.key.as_str());
                    settings
                        .iter()
                        .all(|(k, v)| Some(k.as_str()) == style || state.config.get(k) == Some(v))
                })
                .and_then(|state| state.tiles.clone()),
        };
        let config = preview_config(&pkg.manifest, settings.clone(), desktop, &self.local);
        let empty = self.has_no_data(pkg.id(), &mode, &config.values, &channels, readiness);
        let sample = shows_sample(
            &mut self.last_real_ms,
            (pkg.id(), &mode),
            empty,
            !channels.is_empty(),
            now_ms,
        ) && req.allow_sample;
        if req.may_defer {
            let code = self.prepare.code_ready(wasm_host, pkg);
            // 提早開始解碼：等得到內容時多半已經好了
            let packet = packet_of(req, &[], &backdrop);
            self.prepare
                .wallpaper_ready(&mut self.offscreen, gpu, &packet, wallpaper);
            if !code {
                req.preparing = true;
                return Ok(());
            }
        }
        let loaded = self.stats.sandbox_loads;
        let Some(index) = self.instance_index(wasm_host, pkg, (mode, sample), now_ms, req)? else {
            req.unchanged = true;
            return Ok(());
        };
        if req.may_defer && self.stats.sandbox_loads != loaded {
            // 剛載入：先讓管理中心處理輸入與畫格，下一次再繪製
            if let Some(instance) = self.live.get_mut(index) {
                instance.last_used_ms = now_ms;
            }
            req.deferred = true;
            return Ok(());
        }
        let Some(instance) = self.live.get_mut(index) else {
            return Ok(());
        };
        instance.last_used_ms = now_ms;
        let began = Instant::now();
        let at_ms = if sample {
            instance.show_sample(&pkg.manifest, &settings, now_ms)
        } else {
            let readings = (&self.history, &self.leases, channels.as_slice());
            instance.advance(pkg, &config, readings, now_ms);
            now_ms
        };
        let fresh = !instance.is_current(req);
        let paused = instance
            .paused_at
            .filter(|(size, _)| *size == req.size)
            .map(|(_, step)| step);
        let (nodes, revision) = instance
            .nodes_for(req, backdrop.signature(), at_ms, &mut self.revisions)
            .map_err(RenderFailure::Message)?;
        let took = began.elapsed();
        self.stats.longest_content = self.stats.longest_content.max(took);
        if req.may_defer {
            let pictures = crate::album_host::shows_photos(nodes)
                || crate::media_host::shows_sample_cover(nodes);
            if pictures && !self.prepare.photos_ready() {
                req.preparing = true;
                return Ok(());
            }
            if fresh && paused.is_none() && took > STEP {
                instance.paused_at = Some((req.size, Step::Content));
                req.deferred = true;
                return Ok(());
            }
            let packet = packet_of(req, nodes, &backdrop);
            if !self
                .prepare
                .wallpaper_ready(&mut self.offscreen, gpu, &packet, wallpaper)
            {
                req.preparing = true;
                return Ok(());
            }
            let began = Instant::now();
            // 失敗時由繪製回報原因
            let laid_out = self.offscreen.lay_out(gpu, &packet).is_ok();
            if laid_out && paused != Some(Step::Layout) && began.elapsed() > STEP {
                instance.paused_at = Some((req.size, Step::Layout));
                req.deferred = true;
                return Ok(());
            }
        }
        // 卡片投影的模糊依尺寸與深淺各做一次：趁每秒更新先備好另一個主題，切換主題時才不必等
        if let Some(other) = opposite_theme(req).filter(|_| {
            req.known_revision.is_some()
                && now_ms.abs_diff(self.warmed_at_ms) >= WARM_INTERVAL_MS
                && self.warmed.insert((req.size, req.pixels_per_dip.to_bits()))
        }) {
            self.warmed_at_ms = now_ms;
            let warm = ManagerThumbnailRequest {
                theme: other,
                on_gpu: true,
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
        let took = began.elapsed();
        self.stats.raster_time += took;
        self.stats.longest_raster = self.stats.longest_raster.max(took);
        instance.paused_at = None;
        thumb.revision = revision;
        thumb.sample = sample;
        self.device_rebuilds = 0;
        self.stats.rendered += 1;
        req.result = Some(Ok(thumb));
        Ok(())
    }

    /// 這個套件需要的本機狀態：收下背景讀到的結果，太舊時請背景重新讀取；回傳是否已有結果可用。
    /// 桌面上已有音量小工具時用它的裝置清單，預覽不另外列舉。
    fn want_local_state(&mut self, manifest: &WidgetManifest, now_ms: u64) -> bool {
        self.probe.collect(&mut self.local);
        if manifest.widget.id == AI_USAGE_ID {
            return self.probe.want(LocalQuery::Ai, now_ms);
        }
        if manifest.widget.id == CALENDAR_ID {
            return self.probe.want(LocalQuery::Calendar, now_ms);
        }
        let from_desktop = self.feed.as_ref().is_some_and(|feed| {
            feed.desktop.iter().any(|state| {
                state.package == manifest.widget.id && state.config.contains_key(AUDIO_STATE_KEY)
            })
        });
        !manifest.has_telemetry_permission("audio.volume")
            || from_desktop
            || self.probe.want(LocalQuery::Audio, now_ms)
    }

    /// 取得（必要時載入）這個「套件＋模式＋樣式」的沙盒（`sample` 為示意內容用的那一個）；沙盒已滿且都在畫面上、而這只是每秒更新時為 `None`。
    fn instance_index(
        &mut self,
        wasm_host: &WasmComponentHost,
        pkg: &InstalledWidgetPackage,
        (mode, sample): (String, bool),
        now_ms: u64,
        req: &ManagerThumbnailRequest,
    ) -> Result<Option<usize>, RenderFailure> {
        // 重新安裝或升級後以新的程式碼重新載入
        self.live.retain(|i| {
            i.package != pkg.id()
                || i.sandbox.manifest().widget.version == pkg.manifest.widget.version
        });
        if let Some(index) = self.live.iter().position(|i| {
            i.package == pkg.id()
                && i.mode == mode
                && i.style == req.shown.style
                && matches!(i.content, Content::Sample(_)) == sample
        }) {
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
        let began = Instant::now();
        let loaded = LiveInstance::load(
            wasm_host,
            pkg,
            (mode, req.shown.style.clone()),
            sample,
            &self.defaults_dir,
        );
        self.stats.longest_load = self.stats.longest_load.max(began.elapsed());
        match loaded {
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
    /// 節點以外會改變像素的背景（桌布、裁切位置、啟動器圖示）的摘要。
    fn signature(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        deskkit_common::system_prefs::current()
            .transparency
            .hash(&mut hasher);
        if let Some(wallpaper) = self.wallpaper {
            wallpaper.signature().hash(&mut hasher);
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

#[cfg(all(test, feature = "jit"))]
#[path = "preview_isolation_tests.rs"]
mod isolation_tests;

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
        // 兩個模式共用的頻道（最耗資源的程式）保留原本的位置，只比對內容
        let left = preview_channels();
        assert_eq!(left.len(), memory.len(), "{left:?}");
        assert!(memory.iter().all(|c| left.contains(c)), "{left:?}");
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
        // 行程排行的第二筆提早讀取：不必等完整的 2 秒間隔
        let mut leases = ChannelLeases::default();
        assert_eq!(
            leases.want(&[TelemetryChannel::ProcessTop], &[], 10_000),
            11_500
        );
        let mut leases = ChannelLeases::default();
        assert_eq!(
            leases.want(&[TelemetryChannel::MemorySummary], &[], 10_000),
            10_000
        );
        assert_eq!(leases.want(&[], &[], 10_000), 0);
    }

    /// 視窗離開前景 35 秒：頻道已退訂、沙盒已釋放。回來換外觀時先用先前的讀數立刻重畫，新的讀數另外取得。
    #[test]
    fn a_restyle_after_35_seconds_draws_from_the_earlier_readings() {
        let cpu = [TelemetryChannel::CpuUtility];
        let performance = PerformanceBatch::default();
        let (mut leases, mut history) = (ChannelLeases::default(), History::default());
        for second in 10..=14 {
            leases.want(&cpu, &[], second * 1_000);
            history.push(&batch(second * 1_000), &performance);
        }
        leases.expire(17_000);
        assert!(preview_channels().is_empty(), "看不見時不訂閱");
        // 期間其他頻道仍有批次：其中沒有這個頻道的讀數
        history.push(&batch(30_000), &performance);
        leases.forget_before(10_000);

        let back = 49_000;
        let ready_at = leases.want(&cpu, &[], back);
        assert!(ready_at > back, "新的讀數還沒到");
        assert_eq!(preview_channels(), cpu, "同時重新訂閱");
        let replayed = |leases: &ChannelLeases, history: &History| -> Vec<u64> {
            history
                .since(0, &cpu, leases)
                .map(|(b, _)| b.timestamp_ms)
                .collect()
        };
        // 第一筆（10 秒）是剛訂閱時的讀數，不可信
        assert_eq!(
            replayed(&leases, &history),
            [11_000, 12_000, 13_000, 14_000]
        );
        history.push(&batch(back + 250), &performance);
        assert_eq!(replayed(&leases, &history).last(), Some(&(back + 250)));

        assert!(may_draw(Readiness::Earlier, false), "換外觀立刻重畫");
        assert!(!may_draw(Readiness::Earlier, true), "每秒更新等新的讀數");
        assert!(!may_draw(Readiness::Nothing, false));
        assert!(may_draw(Readiness::Fresh, true));
        // 走勢歷史不再有那段時間：一併放掉
        leases.forget_before(18_000);
        assert!(leases.past.is_empty());
    }

    #[test]
    fn local_state_is_read_off_the_ui_thread() {
        let ui = std::thread::current().id();
        let mut probe = LocalProbe::spawn(move |query| {
            assert_ne!(std::thread::current().id(), ui);
            match query {
                LocalQuery::Ai => LocalAnswer::Ai {
                    credentials: vec!["kimi"],
                    state: Some("v2|ok".to_string()),
                    busy: true,
                },
                LocalQuery::Calendar => LocalAnswer::Calendar(None),
                LocalQuery::Audio => LocalAnswer::Audio(Some("1|喇叭".to_string())),
            }
        });
        let mut local = LocalState::default();
        assert!(!probe.want(LocalQuery::Audio, 1_000), "還沒有結果：不等待");
        assert!(!probe.want(LocalQuery::Ai, 1_000));
        let started = Instant::now();
        while !(probe.audio.answered && probe.ai.answered) {
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
            probe.collect(&mut local);
        }
        assert_eq!(local.audio_devices.as_deref(), Some("1|喇叭"));
        assert_eq!(local.ai_state.as_deref(), Some("v2|ok"));
        assert_eq!(local.ai_credentials, ["kimi"]);
        assert!(local.ai_busy);
        // 有結果後一直可用；到期才在背景重新讀取
        assert!(probe.want(LocalQuery::Audio, 5_000));
        assert_eq!(probe.audio.asked_ms, Some(1_000));
        assert!(probe.want(LocalQuery::Audio, 1_000 + AUDIO_REFRESH_MS));
        assert_eq!(probe.audio.asked_ms, Some(1_000 + AUDIO_REFRESH_MS));
        // 背景執行緒無法使用：不無限等待
        probe.ask = None;
        probe.ai = QueryProgress::default();
        assert!(probe.want(LocalQuery::Ai, 1_000));
    }

    /// 對照表裡每個開放的服務都確認憑證檔存不存在。
    #[test]
    fn local_state_covers_every_offered_ai_service() {
        let dir = std::env::temp_dir().join(format!("deskkit-local-ai-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("secrets")).unwrap();
        for provider in deskkit_common::ai_providers::offered_ai_providers() {
            let file = dir.join("secrets").join(format!("ai-{}.bin", provider.id));
            std::fs::write(&file, b"x").unwrap();
            let answer = read_local(&dir, LocalQuery::Ai);
            assert!(
                matches!(&answer, LocalAnswer::Ai { credentials, .. } if *credentials == [provider.id]),
                "{answer:?}"
            );
            std::fs::remove_file(&file).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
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
        let cpu = [TelemetryChannel::CpuUtility];
        let mut leases = ChannelLeases::default();
        let stamps = |after, leases: &ChannelLeases| -> Vec<u64> {
            history
                .since(after, &cpu, leases)
                .map(|(b, _)| b.timestamp_ms)
                .collect()
        };
        assert!(stamps(0, &leases).is_empty(), "沒有訂閱過");
        leases.want(&cpu, &[], 1_750);
        assert_eq!(stamps(0, &leases), [2_000, 3_000], "訂閱前的讀數不採用");
        assert_eq!(stamps(2_000, &leases), [3_000]);
        let mut desktop = ChannelLeases::default();
        desktop.want(&cpu, &cpu, 3_000);
        assert_eq!(stamps(0, &desktop), [1_000, 2_000, 3_000]);
        for ts in 4..200 {
            history.push(&batch(ts * 1_000), &performance);
        }
        assert_eq!(history.entries.len(), HISTORY_LEN);
        history.push(&batch(5_000), &performance);
        assert_eq!(history.entries.len(), 1, "時鐘回調後重新累積");
    }

    #[test]
    fn ai_usage_reports_the_true_state() {
        let manifest = manifest("ai-usage");
        let build = |wire: Option<&str>, local: &LocalState| {
            let desktop = wire.map(|wire| DesktopState {
                package: AI_USAGE_ID.to_string(),
                config: values(&[(AI_STATE_KEY, wire)]),
                ..DesktopState::default()
            });
            let config = preview_config(&manifest, BTreeMap::new(), desktop.as_ref(), local);
            assert!(config.has_host_state);
            config.values[AI_STATE_KEY].clone()
        };
        let nobody = LocalState::default();
        let signed_in = LocalState {
            ai_credentials: vec!["claude"],
            ..LocalState::default()
        };
        // 任一服務有結果，或明確未登入：照桌面上的狀態
        for wire in [
            "v2|ok|1|codex;ok;Plus;,18000,10,1;,604800,20,2|claude;signed_out;",
            "v2|ok|1|codex;error;",
            "v2|ok|1|codex;signed_out;|claude;signed_out;",
            // 舊版格式仍可讀
            "v1|ok|1|codex,ok,10,20,1,2|claude,signed_out,,,,",
        ] {
            assert_eq!(build(Some(wire), &nobody), wire);
        }
        // 桌面上沒有 AI 小工具：只看得出有沒有登入，沒有任何數值
        for (local, status) in [(&nobody, "signed_out"), (&signed_in, "unknown")] {
            let wire = build(None, local);
            let start = format!(
                "v2|ok||gemini;signed_out;|claude;{status};|codex;signed_out;|openrouter;signed_out;|"
            );
            assert!(wire.starts_with(&start), "{wire}");
        }
        // 桌面上沒有，或桌面上的還沒同步過：用最近一次同步的結果
        let last = "v2|ok|1|codex;ok;;,18000,17,;,604800,63,|claude;unknown;";
        let local = LocalState {
            ai_state: Some(last.to_string()),
            ..LocalState::default()
        };
        // 剛登入：桌面上的卡片還停在登入之前。帳號清單已連結時預覽不能說「請登入帳號」；
        // 正在取得第一次用量時是更新中
        let before = "v2|ok|1|codex;signed_out;|claude;signed_out;";
        for (busy, host) in [(false, "ok"), (true, "syncing")] {
            let local = LocalState {
                ai_busy: busy,
                ..signed_in.clone()
            };
            let wire = build(Some(before), &local);
            assert!(wire.starts_with(&format!("v2|{host}||")), "{wire}");
            assert!(wire.contains("|claude;unknown;"), "{wire}");
        }
        // 沒有任何憑證時，登入中（還在瀏覽器）照樣是未登入
        let browsing = LocalState {
            ai_busy: true,
            ..LocalState::default()
        };
        assert_eq!(build(Some(before), &browsing), before);
        // 登入已過期（帳號清單是「需要重新登入」）
        let expired = LocalState {
            ai_state: Some("v2|ok|1|codex;unknown;|claude;signed_out;".to_string()),
            ..signed_in.clone()
        };
        assert!(build(None, &expired).contains("|claude;signed_out;"));
        let waiting = "v2|ok||codex;unknown;|claude;unknown;";
        for desktop in [None, Some(waiting)] {
            assert_eq!(build(desktop, &local), last);
        }
    }

    /// 桌面上沒有行事曆小工具時，預覽也知道本機已連結的帳號；桌面上有的以桌面為準。
    #[test]
    fn calendar_preview_knows_the_linked_accounts() {
        let manifest = manifest("time");
        let local = LocalState {
            calendar_accounts: Some("v1;g=connected;m=none".to_string()),
            ..LocalState::default()
        };
        let build = |desktop: Option<&DesktopState>, local: &LocalState| {
            preview_config(&manifest, BTreeMap::new(), desktop, local)
                .values
                .get(CALENDAR_ACCOUNT_KEY)
                .cloned()
        };
        assert_eq!(build(None, &LocalState::default()), None);
        assert_eq!(build(None, &local), local.calendar_accounts);
        let desktop = DesktopState {
            package: CALENDAR_ID.to_string(),
            config: values(&[(CALENDAR_ACCOUNT_KEY, "v1;g=error;m=none")]),
            ..DesktopState::default()
        };
        assert_eq!(
            build(Some(&desktop), &local).as_deref(),
            Some("v1;g=error;m=none")
        );
    }

    #[test]
    fn previews_never_invent_weather_quotes_or_events() {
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
                &LocalState::default(),
            )
        };
        // 沒有資料：明確告知，城市與代號仍是使用者自己的
        let weather = build("weather", &[("city", "高雄")], None);
        assert_eq!(weather.values[WEATHER_STATE_KEY], NO_DATA_WIRE);
        assert_eq!(weather.values["city"], "高雄");
        assert!(weather.has_host_state, "同步要求要立即得到回覆");
        let stocks = build("stocks", &[("symbols", "TSLA")], None);
        assert_eq!(stocks.values[STOCKS_STATE_KEY], NO_DATA_WIRE);
        assert_eq!(stocks.values["symbols"], "TSLA");
        // 桌面上的真實狀態原樣使用，包括全部取得失敗
        for (id, key, wire) in [
            ("weather", WEATHER_STATE_KEY, "台北|21|"),
            ("stocks", STOCKS_STATE_KEY, "1|1|480;TSLA||||||"),
            (
                "stocks",
                STOCKS_STATE_KEY,
                "1|1|480;TSLA|Tesla|USD|300|290|1|",
            ),
            // 更新失敗、沿用上一次的報價
            (
                "stocks",
                STOCKS_STATE_KEY,
                "1|9|480;TSLA|Tesla|USD|300|290|1||5",
            ),
        ] {
            assert_eq!(build(id, &[], Some((key, wire))).values[key], wire);
        }
        // 沒有連結行事曆：不帶任何行程，由小工具顯示真實日期與登入提示
        let calendar = build("time", &[(MODE_CONFIG_KEY, "calendar")], None);
        assert!(!calendar.values.contains_key(CALENDAR_STATE_KEY));
        assert!(!calendar.has_host_state);
        // 提示用的狀態由宿主決定：存過自己的用戶端就能登入
        let saved = [("google_client_id", "id"), ("google_client_secret", "s")];
        let calendar = build("time", &saved, None);
        assert_eq!(calendar.values["calendar_sign_in_state"], "available");
        let plain = build("time", &[], None);
        assert!(plain.values.contains_key("calendar_sign_in_state"));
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
    fn a_short_gap_keeps_the_real_preview_and_real_data_returns_at_once() {
        let mut last = HashMap::new();
        let mut ask = |empty, momentary, now| {
            shows_sample(
                &mut last,
                ("com.deskkit.media", "now-playing"),
                empty,
                momentary,
                now,
            )
        };
        // 開啟時就沒有在播放：立刻顯示示意內容
        assert!(ask(true, true, 1_000));
        // 開始播放：立刻換成真實內容
        assert!(!ask(false, true, 2_000));
        // 換歌的空檔不閃回示意內容，真的停了才換
        assert!(!ask(true, true, 2_000 + REAL_GRACE_MS - 1));
        assert!(ask(true, true, 2_000 + REAL_GRACE_MS));
        // 宿主回寫的狀態（換城市、登出）沒有空檔可言
        assert!(!ask(false, false, 9_000));
        assert!(ask(true, false, 9_001));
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
