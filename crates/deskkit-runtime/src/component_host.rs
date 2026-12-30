//! 真正的 WASM Component Model (`wit/widget.wit` v0.3) 沙盒執行期與 AOT (`.cwasm`) 零 JIT 載入器。
//!
//! 雙重時間防護（Fuel + Epoch Interruption）、8 MiB 記憶體硬上限與 `memory_reservation` 調校、
//! 零權限 WASI p2 沙盒、以及 Manifest 強制權限遮罩。

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use deskkit_common::media_timeline::{self, MediaTimeline};
use deskkit_common::notify_policy::NOTIFY_EVENTS_CONFIG_KEY;
use deskkit_common::trust::{TrustedArtifacts, sha256_hex};
use deskkit_common::{
    AlignMode, BatteryPartKind, FlatNodeKind, FlatUiNode, HOST_ACTION_SCHEME, Hue, JustifyMode,
    MaskedTelemetryBatch, PerformanceBatch, ProcessSample, RefreshMode, SemanticColor, StyleProps,
    ThemeMode, WidgetConfigField, WidgetManifest, WidgetSize, WirelessDeviceKind,
};
use wasmtime::component::{Component, Linker, Resource};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap};
use wasmtime_wasi::p2::DynPollable;
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::call_budget::{CallKind, MAX_RENDER_NODES, check_render_output, slow_call_fault};
use crate::call_clock::{CallClock, Stalled, ThreadCpuClock};
use crate::isolation::{WidgetStorageIsolation, is_blocked_ssrf_host};
use crate::link_policy::{authorize_external_link, parse_https_url};
use crate::notify_sink::{NotifyOrigin, NotifySink, check_notification, check_scheduled};
use crate::widget_log::{WidgetLogLevel, WidgetLogLimiter, emit_widget_log};
use crate::{CircuitState, ExecutionMetrics, RuntimeError, SandboxLimits, WidgetCircuitBreaker};

/// 背景載入 `.cwasm` 的大小上限。
const MAX_CWASM_BYTES: u64 = 64 * 1024 * 1024;

/// 有上限讀取檔案（`Read::take(max_bytes + 1)`），防範竄改超大 `.cwasm` 於驗證前耗盡記憶體。
fn read_bounded_file(path: &std::path::Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("file exceeds {max_bytes} byte limit"),
        ));
    }
    Ok(buf)
}

/// 共用元件快取的鍵：`(widget-id, .cwasm SHA-256)`。以內容雜湊為鍵，同 ID 同版本但內容不同的
/// `.cwasm`（例如重新安裝同版本的修正建置）不會誤用舊的已載入程式碼。
type ComponentCacheKey = (String, String);

#[allow(missing_docs, clippy::all, clippy::pedantic)]
mod wit_host {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "widget",
    });
}

use wit_host::deskkit::widget::{
    host_api, notifications as wit_notify, telemetry as wit_telemetry, types as wit_types,
};

/// 宿主目前的本機時區偏移（相對 UTC 的分鐘數，已含日光節約）；由組裝層定期更新。
static HOST_UTC_OFFSET_MINUTES: AtomicI32 = AtomicI32::new(0);

/// 宿主附加於設定字串之本機時區鍵名（僅提供給 `[refresh] local_time = true` 的小工具）。
pub(crate) const HOST_TZ_CONFIG_KEY: &str = "host_tz_offset_min";

/// 下一次時差變動的 `(時間 UNIX ms, 之後的偏移分鐘)`；沒有時為 `None`。只交給鬧鐘。
static HOST_NEXT_UTC_CHANGE: Mutex<Option<(u64, i32)>> = Mutex::new(None);

/// 下一次時差變動附加於設定字串的鍵名（`時間 ms;之後的偏移分鐘`；只給能預約通知的小工具）。
const HOST_TZ_NEXT_CONFIG_KEY: &str = "host_tz_next";

/// 系統時間被調整的累計量（毫秒），自程式啟動起算。
static HOST_CLOCK_STEP_MS: AtomicI64 = AtomicI64::new(0);

/// 系統時間調整累計量附加於設定字串的鍵名（沒有調整過時不附加；見 `deskkit_sdk::time`）。
const HOST_CLOCK_STEP_CONFIG_KEY: &str = "host_clock_step_ms";

/// 記下系統時間被調整了多少（往前為正、往回為負；不含睡眠經過的時間）。
pub fn add_host_clock_step_ms(step_ms: i64) {
    HOST_CLOCK_STEP_MS.fetch_add(step_ms, Ordering::Relaxed);
}

/// 更新下一次時差變動；回傳是否與先前不同。鬧鐘與行程提醒據此事先排好日光節約前後的時間，不必等到當天醒來。
pub fn set_host_next_utc_change(next: Option<(u64, i32)>) -> bool {
    let mut current = HOST_NEXT_UTC_CHANGE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::mem::replace(&mut *current, next) != next
}

/// 更新宿主本機時區偏移（分鐘，東正西負）；回傳數值是否與先前不同。
pub fn set_host_utc_offset_minutes(minutes: i32) -> bool {
    HOST_UTC_OFFSET_MINUTES.swap(minutes, Ordering::Relaxed) != minutes
}

/// 傳遞給 WASM Component `on-render` 的幀上下文。
#[derive(Debug, Clone, Copy)]
pub struct ComponentFrameContext {
    /// 網格尺寸
    pub size: WidgetSize,
    /// 邏輯寬度 (DIP)
    pub width_dip: f32,
    /// 邏輯高度 (DIP)
    pub height_dip: f32,
    /// 螢幕 DPI 縮放比例
    pub dpi_scale: f32,
    /// 視覺主題
    pub theme: ThemeMode,
    /// 強調色 (`0xRRGGBBAA`)
    pub accent_rgba: u32,
    /// 目前時間戳 (ms)
    pub timestamp_ms: u64,
}

/// 小工具透過已核准 Host API 請求執行的宿主動作（由 `deskkit-app` 檢查並安全派發）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostActionRequest {
    /// 寫入系統剪貼簿（需 `clipboard_write = true`）
    ClipboardWrite(String),
    /// 開啟外部 URI（需 `open_uri = true`）或宿主動作 `deskkit-action://…`
    /// （需在 `[permissions].host_actions` 宣告對應權限）
    OpenUri(String),
}

/// 排隊中的宿主動作請求，連同它的觸發來源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedHostAction {
    /// 請求內容
    pub request: HostActionRequest,
    /// 是否在使用者點擊觸發的 `on-action` 呼叫內產生（`on-init`、`on-wakeup`、`on-telemetry`、
    /// `on-config-changed`、`on-render` 等背景回呼一律為 `false`）。宿主依
    /// [`deskkit_common::host_actions::HostActionGate`] 決定是否接受。
    pub user_gesture: bool,
}

/// 每次回呼最多排隊的宿主動作數。
const MAX_PENDING_ACTIONS: usize = 8;
/// 重建後只補送這麼久以內的遙測（與小工具判定「真的沒有資料」的時間相同）。
const TELEMETRY_REPLAY_MAX_AGE: Duration = Duration::from_secs(5);
/// 一次點擊（一次 `on-action`）每個小工具最多放行的外部連結數。
pub(crate) const MAX_EXTERNAL_LINKS_PER_GESTURE: u8 = 1;
/// 一次點擊（一次 `on-action`）每個小工具最多放行的剪貼簿寫入數（含會寫入剪貼簿的宿主動作）。
pub(crate) const MAX_CLIPBOARD_WRITES_PER_GESTURE: u8 = 1;
/// 宿主動作 URI 與剪貼簿內容的長度上限（位元組）。待辦清單由小工具自行限制在
/// 100 項、約 16 KB 以內，加上動作前綴仍低於此值。
pub(crate) const MAX_HOST_ACTION_BYTES: usize = 16 * 1024;

/// 宿主動作在「一次點擊」預算中的類別。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GestureBudget {
    /// 交給系統瀏覽器開啟的 `https://` 連結
    ExternalLink,
    /// 寫入剪貼簿
    Clipboard,
    /// 其他宿主動作（不另計）
    Other,
}

/// 單一小工具的隔離宿主狀態（含零權限 WASI、持久化受限 KV、隔離資料夾與 HTTP 流量配額）。
struct ComponentStoreState {
    manifest: WidgetManifest,
    limits: StoreLimits,
    wasi: WasiCtx,
    table: ResourceTable,
    storage: WidgetStorageIsolation,
    next_wakeup_ms: Option<u64>,
    pending_actions: Vec<QueuedHostAction>,
    /// 目前是否正在執行使用者點擊觸發的 `on-action`
    in_user_action: bool,
    /// 這次點擊已放行的外部連結數
    gesture_links: u8,
    /// 這次點擊已放行的剪貼簿寫入數
    gesture_clipboard: u8,
    log_limiter: WidgetLogLimiter,
    /// 實例鍵（第一個實例即套件 ID）
    instance_key: String,
    /// 宿主的通知處理（縮圖等離屏實例沒有，通知在權限與內容檢查後靜默丟棄）
    notify_sink: Option<Arc<dyn NotifySink>>,
    /// 目前這次呼叫用掉的處理器時間
    clock: CallClock,
}

impl ComponentStoreState {
    fn notify_origin(&self) -> NotifyOrigin<'_> {
        NotifyOrigin {
            widget_id: &self.manifest.widget.id,
            instance_key: &self.instance_key,
            alarm: self.manifest.rings_like_an_alarm(),
        }
    }

    /// 開始處理一次使用者點擊：重設這次點擊的動作預算。
    fn begin_user_action(&mut self) {
        self.in_user_action = true;
        self.gesture_links = 0;
        self.gesture_clipboard = 0;
    }

    fn queue_action(
        &mut self,
        request: HostActionRequest,
        budget: GestureBudget,
    ) -> Result<(), String> {
        if self.in_user_action && budget != GestureBudget::Other {
            let (used, limit, what) = if budget == GestureBudget::ExternalLink {
                (
                    &mut self.gesture_links,
                    MAX_EXTERNAL_LINKS_PER_GESTURE,
                    "external link",
                )
            } else {
                (
                    &mut self.gesture_clipboard,
                    MAX_CLIPBOARD_WRITES_PER_GESTURE,
                    "clipboard write",
                )
            };
            if *used >= limit {
                tracing::warn!(
                    widget_id = %self.manifest.widget.id,
                    kind = what,
                    limit,
                    "已丟棄超出單次點擊預算的宿主動作"
                );
                return Err(format!("only {limit} {what}(s) allowed per click"));
            }
            *used += 1;
        }
        if self.pending_actions.len() >= MAX_PENDING_ACTIONS {
            tracing::warn!(
                widget_id = %self.manifest.widget.id,
                max = MAX_PENDING_ACTIONS,
                "已丟棄超出單次回呼上限的宿主動作"
            );
            return Err(format!(
                "at most {MAX_PENDING_ACTIONS} host actions per callback"
            ));
        }
        self.pending_actions.push(QueuedHostAction {
            request,
            user_gesture: self.in_user_action,
        });
        Ok(())
    }

    /// 宿主動作請求的長度檢查：超過 [`MAX_HOST_ACTION_BYTES`] 一律拒絕並記錄。
    fn check_request_len(&self, kind: &str, len: usize) -> Result<(), String> {
        if len > MAX_HOST_ACTION_BYTES {
            tracing::warn!(
                widget_id = %self.manifest.widget.id,
                kind,
                bytes = len,
                max = MAX_HOST_ACTION_BYTES,
                "已拒絕過長的宿主動作請求"
            );
            return Err(format!(
                "{kind} is {len} bytes; the limit is {MAX_HOST_ACTION_BYTES} bytes"
            ));
        }
        Ok(())
    }
}

impl WasiView for ComponentStoreState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl wit_types::Host for ComponentStoreState {}

impl wit_notify::Host for ComponentStoreState {
    fn notify(&mut self, n: wit_notify::Notification) -> Result<(), wit_notify::NotifyError> {
        let n = check_notification(&self.manifest, from_wit_notification(n))
            .map_err(|e| self.reject_notification("notify", e))?;
        match &self.notify_sink {
            Some(sink) => sink
                .notify(self.notify_origin(), n)
                .map_err(to_wit_notify_error),
            None => Ok(()),
        }
    }

    fn schedule_notification(
        &mut self,
        id: String,
        at_ms: u64,
        n: wit_notify::Notification,
    ) -> Result<(), wit_notify::NotifyError> {
        let n = check_scheduled(&self.manifest, &id, from_wit_notification(n))
            .map_err(|e| self.reject_notification("schedule-notification", e))?;
        match &self.notify_sink {
            Some(sink) => sink
                .schedule(self.notify_origin(), &id, at_ms, n)
                .map_err(to_wit_notify_error),
            None => Ok(()),
        }
    }

    fn cancel_notification(&mut self, id: String) -> bool {
        self.manifest.permissions.notifications
            && self
                .notify_sink
                .as_ref()
                .is_some_and(|sink| sink.cancel(self.notify_origin(), &id))
    }

    fn cancel_all_notifications(&mut self) {
        if !self.manifest.permissions.notifications {
            return;
        }
        if let Some(sink) = &self.notify_sink {
            sink.cancel_all(self.notify_origin());
        }
    }
}

impl ComponentStoreState {
    /// 記錄沙盒端拒絕的通知並轉成 WIT 錯誤。
    fn reject_notification(
        &self,
        call: &'static str,
        err: deskkit_common::notify_policy::NotifyError,
    ) -> wit_notify::NotifyError {
        tracing::warn!(
            widget_id = %self.manifest.widget.id,
            call,
            reason = %err,
            "已拒絕小工具的通知請求"
        );
        to_wit_notify_error(err)
    }
}

fn from_wit_notification(
    n: wit_notify::Notification,
) -> deskkit_common::notify_policy::Notification {
    use deskkit_common::notify_policy::{ClickAction, Notification, Urgency};
    Notification {
        title: n.title,
        body: n.body,
        urgency: match n.urgency {
            wit_notify::Urgency::Passive => Urgency::Passive,
            wit_notify::Urgency::Normal => Urgency::Normal,
            wit_notify::Urgency::TimeSensitive => Urgency::TimeSensitive,
        },
        on_click: match n.on_click {
            wit_notify::ClickAction::None => ClickAction::None,
            wit_notify::ClickAction::RevealWidget => ClickAction::RevealWidget,
            wit_notify::ClickAction::OpenSettings => ClickAction::OpenSettings,
        },
        expires_after_secs: n.expires_after_secs,
    }
}

const fn to_wit_notify_error(
    err: deskkit_common::notify_policy::NotifyError,
) -> wit_notify::NotifyError {
    use deskkit_common::notify_policy::NotifyError;
    match err {
        NotifyError::PermissionDenied => wit_notify::NotifyError::PermissionDenied,
        NotifyError::Invalid => wit_notify::NotifyError::Invalid,
        NotifyError::RateLimited => wit_notify::NotifyError::RateLimited,
        NotifyError::QuotaExceeded => wit_notify::NotifyError::QuotaExceeded,
    }
}
impl wit_telemetry::Host for ComponentStoreState {}

impl host_api::Host for ComponentStoreState {
    fn kv_get(&mut self, key: String) -> Option<String> {
        self.storage.kv_get(&key)
    }

    fn kv_set(&mut self, key: String, value: String) -> Result<(), String> {
        self.storage.kv_set(key, value)
    }

    fn request_wakeup(&mut self, at_ms: u64) -> Result<(), String> {
        // 喚醒預約只有 `[refresh].mode = "on_wakeup"` 的小工具會消費；輪詢型
        // （Interval／TelemetryPush）的預約永不讀取，直接回報錯誤，避免 `Ok`
        // 暗示「已接受」卻無實際效果。
        if self.manifest.refresh.mode != RefreshMode::OnWakeup {
            return Err(format!(
                "request-wakeup 僅對 [refresh].mode = \"on_wakeup\" 的小工具有效（目前模式：{:?}）",
                self.manifest.refresh.mode
            ));
        }
        self.next_wakeup_ms = Some(at_ms);
        Ok(())
    }

    fn http_fetch(&mut self, req: host_api::HttpRequest) -> Result<host_api::HttpResponse, String> {
        let host = http_fetch_target_host(&self.manifest, &req.url)?;
        // 這一版沒有對外連線：檢查完網址就回報停用，不消耗流量配額（配額只記帳真正送出的請求）
        Err(format!(
            "{HTTP_FETCH_DISABLED_MESSAGE} (request to '{host}' was not sent)"
        ))
    }

    fn clipboard_write_text(&mut self, text: String) -> Result<(), String> {
        if !self.manifest.permissions.clipboard_write {
            return Err("clipboard_write permission denied".to_string());
        }
        self.check_request_len("clipboard text", text.len())?;
        self.queue_action(
            HostActionRequest::ClipboardWrite(text),
            GestureBudget::Clipboard,
        )
    }

    fn open_uri(&mut self, uri: String) -> Result<(), String> {
        self.check_request_len("open-uri request", uri.len())?;
        let budget = if let Some(action_path) = uri.strip_prefix(HOST_ACTION_SCHEME) {
            // 宿主動作：每一類動作需各自宣告的權限（open_uri 不再隱含任何宿主動作）
            match self.manifest.authorize_host_action(action_path) {
                Ok(perm) if perm.requires_clipboard_write => GestureBudget::Clipboard,
                Ok(_) => GestureBudget::Other,
                Err(denied) => {
                    tracing::warn!(
                        widget_id = %self.manifest.widget.id,
                        reason = %denied,
                        "已拒絕小工具請求的未授權宿主動作"
                    );
                    return Err(denied.to_string());
                }
            }
        } else {
            // 外部連結：以正式的 URL 解析器取得主機並比對 open_uri_domains；排入的是正規化後的網址，
            // 宿主開啟的與這裡檢查的永遠是同一個字串
            match authorize_external_link(&self.manifest, &uri) {
                Ok(link) => {
                    return self.queue_action(
                        HostActionRequest::OpenUri(link.url),
                        GestureBudget::ExternalLink,
                    );
                }
                Err(denied) => {
                    tracing::warn!(
                        widget_id = %self.manifest.widget.id,
                        reason = %denied,
                        "已拒絕小工具請求開啟的外部連結"
                    );
                    return Err(denied);
                }
            }
        };
        self.queue_action(HostActionRequest::OpenUri(uri), budget)
    }

    fn locale(&mut self) -> String {
        // 過渡實作：宿主尚未導入語系表，固定回報預設語系。
        "zh-TW".to_string()
    }

    fn i18n_get(&mut self, key: String) -> Option<String> {
        // 過渡實作：尚無語系表可查，直接回傳按鑰（WIT 契約的「找不到回傳
        // None」待導入語系表後才能滿足；屆時未知按鑰應回傳 None）。
        Some(key)
    }

    fn log_info(&mut self, message: String) {
        emit_widget_log(
            &mut self.log_limiter,
            &self.manifest.widget.id,
            WidgetLogLevel::Info,
            &message,
        );
    }

    fn log_warn(&mut self, message: String) {
        emit_widget_log(
            &mut self.log_limiter,
            &self.manifest.widget.id,
            WidgetLogLevel::Warn,
            &message,
        );
    }
}

/// `http-fetch` 一律回報的停用說明（這一版的宿主沒有對外連線）。
pub const HTTP_FETCH_DISABLED_MESSAGE: &str =
    "http_fetch outbound transport is disabled in this DeskKit version";

/// 檢查 `http-fetch` 的目標：`https`、以正式 URL 解析器取得主機（不以字串切割）、非本機／中繼資料位址，
/// 且主機精確列在 `network_http` 白名單內。通過時回傳主機名稱。
fn http_fetch_target_host(manifest: &WidgetManifest, url: &str) -> Result<String, String> {
    let link = parse_https_url(url).map_err(|e| format!("http_fetch rejected URL: {e}"))?;
    if is_blocked_ssrf_host(&link.host) {
        return Err(format!(
            "http_fetch rejected restricted host '{}'",
            link.host
        ));
    }
    let allowed = manifest.permissions.network_http.iter().any(|d| {
        let d = d.trim();
        d.strip_suffix('.')
            .unwrap_or(d)
            .eq_ignore_ascii_case(&link.host)
    });
    if !allowed {
        return Err(format!(
            "network_http permission denied for domain '{}'",
            link.host
        ));
    }
    Ok(link.host)
}

/// 按需喚醒的 Epoch 計時閘道（`FP-11`）：
/// 沒有任何 WASM 呼叫進行時，背景執行緒無限期阻塞於 [`Condvar`]（**閒置／鎖屏 0 次喚醒／秒**）；
/// 僅在有呼叫進入期間每 [`crate::EPOCH_TICK`] 推進一次 wasmtime epoch 確保牆鐘上限。
struct EpochGate {
    state: Mutex<EpochGateState>,
    cvar: Condvar,
}

struct EpochGateState {
    active_calls: usize,
    sleeping: bool,
    stop: bool,
}

impl EpochGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(EpochGateState {
                active_calls: 0,
                sleeping: false,
                stop: false,
            }),
            cvar: Condvar::new(),
        })
    }

    /// 標記一筆 WASM 呼叫進入；僅於背景執行緒確實休眠時才發送喚醒（避免連發短呼叫造成冗餘系統喚醒）。
    fn enter(self: &Arc<Self>) -> EpochCallGuard {
        if let Ok(mut st) = self.state.lock() {
            st.active_calls = st.active_calls.saturating_add(1);
            if st.sleeping {
                st.sleeping = false;
                self.cvar.notify_one();
            }
        }
        EpochCallGuard {
            gate: Arc::clone(self),
        }
    }

    fn stop(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.stop = true;
            st.sleeping = false;
            self.cvar.notify_all();
        }
    }
}

/// 單次 WASM 呼叫的 RAII 計時守衛（離開作用域自動遞減 `active_calls`）。
struct EpochCallGuard {
    gate: Arc<EpochGate>,
}

impl Drop for EpochCallGuard {
    fn drop(&mut self) {
        if let Ok(mut st) = self.gate.state.lock() {
            st.active_calls = st.active_calls.saturating_sub(1);
        }
    }
}

/// 共享 WASM Component Model 宿主引擎（支援 AOT `.cwasm` 零 JIT 毫秒載入、共享元件快取、隔離儲存與 Fuel/Epoch 雙重保護）。
pub struct WasmComponentHost {
    engine: Engine,
    linker: Arc<Linker<ComponentStoreState>>,
    limits: SandboxLimits,
    data_root: Option<PathBuf>,
    component_cache: Arc<Mutex<HashMap<ComponentCacheKey, Component>>>,
    /// 預覽用、已驗證並連結好的程式碼：同一套件的各種內容共用，預覽結束時整組釋放
    preview_code: Arc<Mutex<PreviewCode>>,
    /// 允許反序列化的 `.cwasm`（`(widget-id, .cwasm SHA-256, manifest SHA-256)`）；預設為空，即拒絕所有 `.cwasm`
    trusted: Arc<Mutex<TrustedArtifacts>>,
    epoch_gate: Arc<EpochGate>,
    epoch_thread: Option<JoinHandle<()>>,
    /// 交給之後實例化的小工具的通知處理（[`Self::set_notify_sink`]）
    notify_sink: Mutex<Option<Arc<dyn NotifySink>>>,
    /// 讀取執行緒處理器時間的方法（[`Self::set_thread_cpu_clock`]）
    cpu_clock: Mutex<Option<ThreadCpuClock>>,
}

/// 預覽用的程式碼，鍵為 `(widget-id, manifest SHA-256)`。
#[derive(Default)]
struct PreviewCode {
    /// 每次清除時遞增：清除之前開始的背景載入，完成後不放進來
    generation: u64,
    linked: HashMap<(String, String), LinkedCode>,
}

/// 已驗證、反序列化並連結好的程式碼。
#[derive(Clone)]
struct LinkedCode {
    cwasm_sha256: String,
    pre: wit_host::WidgetPre<ComponentStoreState>,
}

/// 在背景執行緒備好預覽用的程式碼（讀檔、驗證信任、反序列化、連結），UI 執行緒之後只要實例化。
/// 由 [`WasmComponentHost::preview_loader`] 取得；驗證規則與宿主自己載入時相同。
#[derive(Clone)]
pub struct PreviewLoader {
    engine: Engine,
    linker: Arc<Linker<ComponentStoreState>>,
    trusted: Arc<Mutex<TrustedArtifacts>>,
    component_cache: Arc<Mutex<HashMap<ComponentCacheKey, Component>>>,
    preview_code: Arc<Mutex<PreviewCode>>,
    generation: u64,
}

impl PreviewLoader {
    /// 備好一個套件的程式碼。取得這個載入器之後預覽已經釋放、或套件被換掉時，結果直接丟棄。
    ///
    /// # Errors
    /// 讀取失敗、未受信任、或不是相容的元件時回傳 [`RuntimeError`]。
    pub fn prepare(
        &self,
        widget_id: &str,
        manifest_sha256: &str,
        cwasm_path: &std::path::Path,
    ) -> Result<(), RuntimeError> {
        let bytes = read_bounded_file(cwasm_path, MAX_CWASM_BYTES)
            .map_err(|e| RuntimeError::WasmEngine(format!("read {}: {e}", cwasm_path.display())))?;
        let trusted = self
            .trusted
            .lock()
            .map_err(|_| RuntimeError::WasmEngine("trust store lock poisoned".into()))?
            .clone();
        let cwasm_sha256 = sha256_hex(&bytes);
        check_trusted(&trusted, widget_id, &cwasm_sha256, manifest_sha256)?;
        let on_desktop = self.component_cache.lock().ok().and_then(|guard| {
            guard
                .get(&(widget_id.to_string(), cwasm_sha256.clone()))
                .cloned()
        });
        let component = match on_desktop {
            Some(component) => component,
            None => {
                deserialize_verified(&self.engine, &trusted, widget_id, manifest_sha256, &bytes)?.0
            }
        };
        drop(bytes);
        let pre = link(&self.linker, &component)?;
        if let Ok(mut code) = self.preview_code.lock()
            && code.generation == self.generation
        {
            code.linked.insert(
                (widget_id.to_string(), manifest_sha256.to_string()),
                LinkedCode { cwasm_sha256, pre },
            );
        }
        Ok(())
    }
}

fn link(
    linker: &Linker<ComponentStoreState>,
    component: &Component,
) -> Result<wit_host::WidgetPre<ComponentStoreState>, RuntimeError> {
    linker
        .instantiate_pre(component)
        .and_then(wit_host::WidgetPre::new)
        .map_err(|e| classify_component_error(&e))
}

/// 與 [`WasmComponentHost`] 共用引擎組態的 AOT 預編譯器；`Send + Sync`，可移到背景執行緒使用。
///
/// 只負責把 `widget.wasm` 編譯成 `.cwasm` 位元組，**不會**把產物加入任何信任集合。
#[cfg(feature = "jit")]
#[derive(Clone)]
pub struct ComponentPrecompiler {
    engine: Engine,
}

#[cfg(feature = "jit")]
impl ComponentPrecompiler {
    /// 把標準 `wasm32-wasip2` Component `.wasm` 預編譯為本機 AOT `.cwasm`。
    ///
    /// # Errors
    /// WASM Component 格式無效或 AOT 預編譯失敗時回傳 [`RuntimeError::WasmEngine`]。
    pub fn precompile(&self, wasm_bytes: &[u8]) -> Result<Vec<u8>, RuntimeError> {
        self.engine
            .precompile_component(wasm_bytes)
            .map_err(|e| RuntimeError::WasmEngine(format!("AOT precompile failed: {e}")))
    }
}

/// 確認 `(widget_id, .cwasm 雜湊, manifest 雜湊)` 存在於信任集合，否則記錄並回傳
/// [`RuntimeError::UntrustedArtifact`]。
/// WASI 的單調時鐘介面（版本須與 `wasmtime-wasi` 相同，由 `a_widget_cannot_sleep_on_the_ui_thread` 測試）。
const WASI_MONOTONIC_CLOCK: &str = "wasi:clocks/monotonic-clock@0.2.12";

/// 小工具不可在回呼裡睡眠：那會停住 UI 執行緒，而且不用處理器時間，也沒有 epoch 檢查點能中止它。
/// 要在之後醒來應使用 `request-wakeup`。
fn refuse_sleeping(linker: &mut Linker<ComponentStoreState>) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    {
        let mut root = linker.root();
        let mut clock = root.instance(WASI_MONOTONIC_CLOCK)?;
        for name in ["subscribe-instant", "subscribe-duration"] {
            clock.func_wrap(
                name,
                |_, (_when,): (u64,)| -> wasmtime::Result<(Resource<DynPollable>,)> {
                    Err(wasmtime::Error::msg(
                        "widgets may not sleep on the UI thread; use request-wakeup",
                    ))
                },
            )?;
        }
    }
    linker.allow_shadowing(false);
    Ok(())
}

fn check_trusted(
    trusted: &TrustedArtifacts,
    widget_id: &str,
    cwasm_sha256: &str,
    manifest_sha256: &str,
) -> Result<(), RuntimeError> {
    if trusted.is_trusted(widget_id, cwasm_sha256, manifest_sha256) {
        return Ok(());
    }
    tracing::warn!(
        widget_id,
        cwasm_sha256,
        manifest_sha256,
        "拒絕載入未通過信任驗證的 widget.cwasm（或 manifest.toml 在安裝後被改動）"
    );
    Err(RuntimeError::UntrustedArtifact(format!(
        "widget.cwasm of '{widget_id}' (SHA-256 {cwasm_sha256}) together with its manifest.toml (SHA-256 {manifest_sha256}) was not compiled and approved on this machine, and is not in the bundled list shipped with deskkit-app.exe; reinstall the package from its widget.wasm (DeskKit manager or `wgt install <package-dir>`)"
    )))
}

/// 在反序列化前以信任集合驗證 `.cwasm` 位元組（連同所屬 Manifest 的雜湊），通過後才交給
/// `Component::deserialize`。回傳元件與 `.cwasm` 的 SHA-256。
///
/// 這是整個宿主唯一反序列化 `.cwasm` 的地方。
fn deserialize_verified(
    engine: &Engine,
    trusted: &TrustedArtifacts,
    widget_id: &str,
    manifest_sha256: &str,
    cwasm_bytes: &[u8],
) -> Result<(Component, String), RuntimeError> {
    let sha256 = sha256_hex(cwasm_bytes);
    check_trusted(trusted, widget_id, &sha256, manifest_sha256)?;
    // SAFETY: `Component::deserialize` 會把位元組當成原生機器碼載入，因此只接受可信產物。
    // 上方已確認此位元組的 SHA-256 與 `widget_id`（及 Manifest 雜湊）一同存在於信任集合：
    // 該集合只由 (1) 這台電腦的 DeskKit 編譯器從 `widget.wasm` 預編譯時寫入的本機信任紀錄，或
    // (2) 與主程式同目錄、由發行流程產生的官方清單組成（見 `deskkit_common::trust`）。
    // 雜湊比對與反序列化使用同一份記憶體內位元組，不存在檢查後檔案被替換的競態。
    // wasmtime 另會檢查產物的引擎組態與目前處理器相容，不相容時回傳錯誤而非執行。
    #[allow(unsafe_code)]
    let component = unsafe { Component::deserialize(engine, cwasm_bytes) }
        .map_err(|e| RuntimeError::WasmEngine(format!("AOT deserialize failed: {e}")))?;
    Ok((component, sha256))
}

impl WasmComponentHost {
    /// 以新的信任集合取代目前的集合（例如安裝新套件後重新讀取本機信任紀錄）。
    pub fn set_trusted_artifacts(&self, trusted: TrustedArtifacts) {
        if let Ok(mut guard) = self.trusted.lock() {
            *guard = trusted;
        }
    }

    /// 把一個**由本程序剛在本機編譯出**的 `.cwasm`（連同其 Manifest 雜湊）加入信任集合（僅存在記憶體）。
    pub fn trust_artifact(&self, widget_id: &str, cwasm_sha256: &str, manifest_sha256: &str) {
        if let Ok(mut guard) = self.trusted.lock() {
            guard.insert(widget_id, cwasm_sha256, manifest_sha256);
        }
    }

    /// 掛上宿主的通知處理：之後實例化（含陷阱後重建）的小工具，其 `notifications` 呼叫在權限與內容
    /// 檢查後交給它。未掛上時（縮圖等離屏實例）通知在檢查後靜默丟棄。
    pub fn set_notify_sink(&self, sink: Arc<dyn NotifySink>) {
        if let Ok(mut guard) = self.notify_sink.lock() {
            *guard = Some(sink);
        }
    }

    /// 設定讀取執行緒處理器時間的方法，之後建立的小工具以它判斷是自己太慢還是電腦太忙
    /// （見 [`crate::call_clock`]）。未設定時只看牆鐘。
    pub fn set_thread_cpu_clock(&self, clock: ThreadCpuClock) {
        if let Ok(mut guard) = self.cpu_clock.lock() {
            *guard = Some(clock);
        }
    }

    /// 移除某個小工具在共用元件快取中的所有已載入程式碼（安裝、升級、移除後呼叫）。
    pub fn evict_widget(&self, widget_id: &str) {
        if let Ok(mut guard) = self.component_cache.lock() {
            guard.retain(|(id, _), _| id != widget_id);
        }
        if let Ok(mut code) = self.preview_code.lock() {
            code.generation += 1;
            code.linked.retain(|(id, _), _| id != widget_id);
        }
    }

    /// 釋放預覽共用的元件（管理中心關閉、預覽沙盒都放掉之後呼叫）。
    pub fn release_preview_components(&self) {
        if let Ok(mut code) = self.preview_code.lock() {
            code.generation += 1;
            code.linked = HashMap::new();
        }
    }

    /// 取得可移到背景執行緒使用的 [`PreviewLoader`]；用完即丟，不要留到下一次載入。
    #[must_use]
    pub fn preview_loader(&self) -> PreviewLoader {
        PreviewLoader {
            engine: self.engine.clone(),
            linker: Arc::clone(&self.linker),
            trusted: Arc::clone(&self.trusted),
            component_cache: Arc::clone(&self.component_cache),
            preview_code: Arc::clone(&self.preview_code),
            generation: self.preview_code.lock().map_or(0, |code| code.generation),
        }
    }

    /// 這個套件的預覽程式碼是否已備好（[`Self::instantiate_precompiled_ephemeral`] 不必讀檔）。
    #[must_use]
    pub fn preview_is_prepared(&self, widget_id: &str, manifest_sha256: &str) -> bool {
        self.linked_preview(widget_id, manifest_sha256).is_some()
    }

    fn linked_preview(&self, widget_id: &str, manifest_sha256: &str) -> Option<LinkedCode> {
        let key = (widget_id.to_string(), manifest_sha256.to_string());
        self.preview_code.lock().ok()?.linked.get(&key).cloned()
    }

    /// 共用元件快取中屬於指定小工具的項目數（診斷與測試用）。
    #[must_use]
    pub fn cached_component_count(&self, widget_id: &str) -> usize {
        self.component_cache.lock().map_or(0, |guard| {
            guard.keys().filter(|(id, _)| id == widget_id).count()
        })
    }

    fn trusted_snapshot(&self) -> TrustedArtifacts {
        self.trusted
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// 建立共享 WASM Component 沙盒宿主引擎（純記憶體 KV，適用於無頭測試或 `wgt pack`）。
    ///
    /// # Errors
    /// `wasmtime` 引擎或 Host Linker 初始化失敗時回傳 [`RuntimeError::WasmEngine`]。
    pub fn new(limits: SandboxLimits) -> Result<Self, RuntimeError> {
        Self::create(limits, None)
    }

    /// 建立具每小工具磁碟隔離儲存根目錄之共享 WASM Component 沙盒宿主引擎（正式宿主模式）。
    ///
    /// # Errors
    /// `wasmtime` 引擎或 Host Linker 初始化失敗時回傳 [`RuntimeError::WasmEngine`]。
    pub fn with_data_root(limits: SandboxLimits, data_root: PathBuf) -> Result<Self, RuntimeError> {
        Self::create(limits, Some(data_root))
    }

    fn create(limits: SandboxLimits, data_root: Option<PathBuf>) -> Result<Self, RuntimeError> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.consume_fuel(true);
        config.epoch_interruption(true);
        // 精細調校線性記憶體、保護頁與堆疊大小，將 10 個沙盒實例的虛擬與常駐記憶體壓至最低
        config
            .memory_reservation(u64::try_from(limits.max_memory_bytes).unwrap_or(8 * 1024 * 1024));
        config.memory_reservation_for_growth(0);
        config.memory_guard_size(64 * 1024);
        config.memory_init_cow(true);
        config.max_wasm_stack(128 * 1024);
        // 程式碼整份放在私有記憶體：不附只供除錯的「機器碼 → wasm 位移」對照表（約佔 13%）。
        // 附或不附的產物都能載入，已安裝的舊套件不受影響
        config.generate_address_map(false);
        #[cfg(feature = "jit")]
        config.cranelift_opt_level(wasmtime::OptLevel::SpeedAndSize);

        // 預編譯產物（`.cwasm`）要能拿到別台電腦載入：不採用建置機器偵測到的 CPU 擴充指令集，
        // 固定以 Windows 11 硬體需求保證具備的指令集（SSE4.2 / POPCNT）為上限。
        #[cfg(all(feature = "jit", target_arch = "x86_64", target_os = "windows"))]
        {
            config
                .target("x86_64-pc-windows-msvc")
                .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
            for flag in [
                "has_sse3",
                "has_ssse3",
                "has_sse41",
                "has_sse42",
                "has_popcnt",
            ] {
                // SAFETY: 這些指令集是 Windows 11 支援的所有 x86-64 處理器的最低需求；
                // 載入產物時 wasmtime 仍會再檢查一次目前處理器確實具備。
                #[allow(unsafe_code)]
                unsafe {
                    config.cranelift_flag_enable(flag);
                }
            }
        }

        let engine = Engine::new(&config).map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
        let mut linker: Linker<ComponentStoreState> = Linker::new(&engine);

        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
        wit_host::Widget::add_to_linker::<_, wasmtime::component::HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
        refuse_sleeping(&mut linker).map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;

        // 按需喚醒的 Epoch 執行緒（FP-11）：閒置時無限期休眠於 Condvar（0 次喚醒／秒），
        // 僅在有 WASM 呼叫進行期間每 100ms 遞增一次 Epoch 作為牆鐘保底。
        let epoch_gate = EpochGate::new();
        let gate_for_thread = Arc::clone(&epoch_gate);
        let engine_for_epoch = engine.clone();
        let epoch_thread = match thread::Builder::new()
            .name("deskkit-wasm-epoch".to_string())
            .spawn(move || {
                let Ok(mut st) = gate_for_thread.state.lock() else {
                    return;
                };
                loop {
                    while st.active_calls == 0 && !st.stop {
                        st.sleeping = true;
                        let Ok(next) = gate_for_thread.cvar.wait(st) else {
                            return;
                        };
                        st = next;
                        st.sleeping = false;
                    }
                    if st.stop {
                        break;
                    }
                    let Ok((next, wait_res)) =
                        gate_for_thread.cvar.wait_timeout(st, crate::EPOCH_TICK)
                    else {
                        return;
                    };
                    st = next;
                    if st.stop {
                        break;
                    }
                    if wait_res.timed_out() && st.active_calls > 0 {
                        engine_for_epoch.increment_epoch();
                    }
                }
            }) {
            Ok(handle) => Some(handle),
            Err(err) => {
                tracing::error!(
                    error = %err,
                    "failed to spawn deskkit-wasm-epoch thread; wall-clock epoch guard unavailable"
                );
                None
            }
        };

        Ok(Self {
            engine,
            linker: Arc::new(linker),
            limits,
            data_root,
            component_cache: Arc::new(Mutex::new(HashMap::new())),
            preview_code: Arc::new(Mutex::new(PreviewCode::default())),
            trusted: Arc::new(Mutex::new(TrustedArtifacts::new())),
            epoch_gate,
            epoch_thread,
            notify_sink: Mutex::new(None),
            cpu_clock: Mutex::new(None),
        })
    }

    /// 將標準 `wasm32-wasip2` Component `.wasm` 預編譯為本機 AOT `.cwasm` 二進位（供 `wgt pack` 與安裝快取使用）。
    ///
    /// 輸出不會自動加入信任集合；呼叫端須以 [`deskkit_common::trust::record_local_trust`]
    /// 寫入本機信任紀錄，或以 [`Self::trust_artifact`] 只信任於本程序。
    ///
    /// # Errors
    /// WASM Component 格式無效或 AOT 預編譯失敗時回傳 [`RuntimeError::WasmEngine`]。
    #[cfg(feature = "jit")]
    pub fn precompile_component(&self, wasm_bytes: &[u8]) -> Result<Vec<u8>, RuntimeError> {
        self.precompiler().precompile(wasm_bytes)
    }

    /// 取得可移到背景執行緒使用的預編譯器（與本宿主共用同一個引擎組態，產物可由本宿主載入）。
    ///
    /// 用於安裝套件時在背景執行緒編譯，避免阻塞 UI 執行緒。
    #[cfg(feature = "jit")]
    #[must_use]
    pub fn precompiler(&self) -> ComponentPrecompiler {
        ComponentPrecompiler {
            engine: self.engine.clone(),
        }
    }

    /// 驗證信任後載入並實例化預編譯之 AOT `.cwasm` 元件（**零 Cranelift JIT、毫秒級冷啟動**）。
    ///
    /// `.cwasm` 的 SHA-256 必須與 `manifest.widget.id` 及 `manifest_sha256`（`manifest.toml`
    /// 原始內容的 SHA-256）一同存在於信任集合（[`Self::set_trusted_artifacts`] /
    /// [`Self::trust_artifact`]），否則拒絕反序列化。
    ///
    /// # Errors
    /// 未受信任時回傳 [`RuntimeError::UntrustedArtifact`]；反序列化失敗或實例化違反沙盒資源限制時回傳其他 [`RuntimeError`]。
    pub fn instantiate_precompiled(
        &self,
        manifest: WidgetManifest,
        manifest_sha256: &str,
        cwasm_bytes: &[u8],
    ) -> Result<SandboxedComponentWidget, RuntimeError> {
        let (component, cwasm_sha256) = {
            let trusted = self
                .trusted
                .lock()
                .map_err(|_| RuntimeError::WasmEngine("trust store lock poisoned".into()))?;
            deserialize_verified(
                &self.engine,
                &trusted,
                &manifest.widget.id,
                manifest_sha256,
                cwasm_bytes,
            )?
        };
        let storage_key = manifest.widget.id.clone();
        self.instantiate_loaded_component(
            manifest,
            &component,
            cwasm_sha256,
            &storage_key,
            InstanceMode::Resident,
        )
    }

    /// 以多執行緒平行驗證並反序列化多個 AOT `.cwasm` 元件放入快取（冷啟動加速）。
    ///
    /// `entries` 為 `(widget-id, manifest SHA-256, .cwasm 路徑)`。快取以 `(widget-id, .cwasm 內容雜湊)`
    /// 為鍵，之後 [`Self::instantiate_precompiled_cached`] 讀到相同內容時直接命中。未受信任或讀取失敗的
    /// 項目略過（稍後的實例化會回報實際錯誤）。
    pub fn preload_precompiled(&self, entries: &[(String, String, PathBuf)]) {
        let pending: Vec<&(String, String, PathBuf)> = {
            let mut seen = std::collections::HashSet::new();
            entries
                .iter()
                .filter(|(_, _, path)| seen.insert(path.as_path()))
                .collect()
        };
        if pending.len() < 2 {
            return;
        }
        let engine = &self.engine;
        let trusted = self.trusted_snapshot();
        let trusted = &trusted;
        let already_cached: std::collections::HashSet<ComponentCacheKey> = self
            .component_cache
            .lock()
            .map(|guard| guard.keys().cloned().collect())
            .unwrap_or_default();
        let already_cached = &already_cached;
        let loaded: Vec<(ComponentCacheKey, Component)> = std::thread::scope(|scope| {
            let handles: Vec<_> = pending
                .iter()
                .map(|(widget_id, manifest_sha256, path)| {
                    scope.spawn(move || {
                        // 讀入記憶體後再驗證與反序列化（以有上限串流讀取防止竄改超大檔耗盡記憶體，
                        // 不以檔案對映載入以免執行期間鎖住套件檔，也確保驗證與載入的是同一份位元組）。
                        let bytes = read_bounded_file(path, MAX_CWASM_BYTES).ok()?;
                        let key = (widget_id.clone(), sha256_hex(&bytes));
                        if already_cached.contains(&key) {
                            return None;
                        }
                        deserialize_verified(engine, trusted, widget_id, manifest_sha256, &bytes)
                            .ok()
                            .map(|(component, _)| (key, component))
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|handle| handle.join().ok().flatten())
                .collect()
        });
        if let Ok(mut guard) = self.component_cache.lock() {
            for (key, component) in loaded {
                guard.entry(key).or_insert(component);
            }
        }
    }

    /// 載入並實例化 AOT `.cwasm` 元件，以 `(widget-id, .cwasm 內容雜湊)` 共用快取：同類型多個小工具實例
    /// 共享單一 `Component` 程式碼頁，大幅節省冷啟動反序列化時間與常駐記憶體。
    ///
    /// 每次呼叫都會讀入 `.cwasm` 並計算雜湊、比對信任集合（含 `manifest_sha256`）——快取命中也不例外，
    /// 因此安裝後被替換的檔案或改過的 Manifest 不會沿用舊的信任結果，同版本重新安裝的新內容也不會
    /// 誤用舊程式碼。
    ///
    /// # Errors
    /// 載入位元組、信任驗證（[`RuntimeError::UntrustedArtifact`]）、反序列化或實例化失敗時回傳 [`RuntimeError`]。
    pub fn instantiate_precompiled_cached<F>(
        &self,
        manifest: WidgetManifest,
        manifest_sha256: &str,
        load_cwasm: F,
    ) -> Result<SandboxedComponentWidget, RuntimeError>
    where
        F: FnOnce() -> Result<Vec<u8>, RuntimeError>,
    {
        let storage_key = manifest.widget.id.clone();
        self.instantiate_precompiled_instance(manifest, manifest_sha256, &storage_key, load_cwasm)
    }

    /// 與 [`Self::instantiate_precompiled_cached`] 相同，但隔離 KV 與檔案資料改以實例鍵
    /// （`storage_key`，見 [`deskkit_common::InstanceKey::storage_name`]）分開存放（`FP-30`）。
    /// 信任驗證與元件快取仍以套件 ID 為鍵：同一套件的所有實例共用同一份已驗證的程式碼。
    ///
    /// # Errors
    /// 與 [`Self::instantiate_precompiled_cached`] 相同；`storage_key` 不是該套件的合法實例鍵時
    /// 回傳 [`RuntimeError::PermissionDenied`]。
    pub fn instantiate_precompiled_instance<F>(
        &self,
        manifest: WidgetManifest,
        manifest_sha256: &str,
        storage_key: &str,
        load_cwasm: F,
    ) -> Result<SandboxedComponentWidget, RuntimeError>
    where
        F: FnOnce() -> Result<Vec<u8>, RuntimeError>,
    {
        self.instantiate_precompiled_with(
            manifest,
            manifest_sha256,
            storage_key,
            load_cwasm,
            InstanceMode::Resident,
        )
    }

    /// 暫時性的實例（小工具庫縮圖等用完即丟的預覽，`FP-15`）：與桌面實例共用同一個引擎、Linker
    /// 與元件快取（快取命中時不再反序列化），但
    /// - KV 與隔離檔案**一律只在記憶體**，不讀寫小工具在磁碟上的資料；
    /// - 快取未命中時反序列化的元件**不放進共用快取**，只在預覽期間共用：
    ///   [`Self::release_preview_components`] 之後程式碼頁隨實例歸還，
    ///   不會因為開過一次小工具庫就讓常駐記憶體多出沒在桌面上的小工具。
    ///
    /// 信任驗證與 [`Self::instantiate_precompiled_cached`] 相同：每次都以目前的信任集合比對 `.cwasm`
    /// 與 Manifest 的雜湊。同一次預覽期間已驗證並留在記憶體裡的程式碼不再重新讀檔（執行的就是當時
    /// 驗證過的那一份，磁碟上的檔案之後怎麼變都不影響）。
    ///
    /// # Errors
    /// 與 [`Self::instantiate_precompiled_cached`] 相同。
    pub fn instantiate_precompiled_ephemeral<F>(
        &self,
        manifest: WidgetManifest,
        manifest_sha256: &str,
        load_cwasm: F,
    ) -> Result<SandboxedComponentWidget, RuntimeError>
    where
        F: FnOnce() -> Result<Vec<u8>, RuntimeError>,
    {
        let storage_key = manifest.widget.id.clone();
        self.instantiate_precompiled_with(
            manifest,
            manifest_sha256,
            &storage_key,
            load_cwasm,
            InstanceMode::Ephemeral,
        )
    }

    fn instantiate_precompiled_with<F>(
        &self,
        manifest: WidgetManifest,
        manifest_sha256: &str,
        storage_key: &str,
        load_cwasm: F,
        mode: InstanceMode,
    ) -> Result<SandboxedComponentWidget, RuntimeError>
    where
        F: FnOnce() -> Result<Vec<u8>, RuntimeError>,
    {
        // 實例鍵必須屬於這個套件：不可借用其他套件的資料夾
        if deskkit_common::package_of(storage_key) != manifest.widget.id
            || deskkit_common::InstanceKey::parse(storage_key).is_none()
        {
            return Err(RuntimeError::PermissionDenied(format!(
                "instance key '{storage_key}' does not belong to widget '{}'",
                manifest.widget.id
            )));
        }
        if mode == InstanceMode::Ephemeral
            && let Some(code) = self.linked_preview(&manifest.widget.id, manifest_sha256)
            && self.trusted_snapshot().is_trusted(
                &manifest.widget.id,
                &code.cwasm_sha256,
                manifest_sha256,
            )
        {
            return self.instantiate_linked(
                manifest,
                code.pre,
                code.cwasm_sha256,
                storage_key,
                mode,
            );
        }
        let bytes = load_cwasm()?;
        let cwasm_sha256 = sha256_hex(&bytes);
        let key: ComponentCacheKey = (manifest.widget.id.clone(), cwasm_sha256.clone());
        {
            let trusted = self
                .trusted
                .lock()
                .map_err(|_| RuntimeError::WasmEngine("trust store lock poisoned".into()))?;
            check_trusted(
                &trusted,
                &manifest.widget.id,
                &cwasm_sha256,
                manifest_sha256,
            )?;
        }
        let cached = self
            .component_cache
            .lock()
            .ok()
            .and_then(|guard| guard.get(&key).cloned());
        let on_desktop = cached.is_some();
        let component = if let Some(component) = cached {
            component
        } else {
            let trusted = self
                .trusted
                .lock()
                .map_err(|_| RuntimeError::WasmEngine("trust store lock poisoned".into()))?;
            deserialize_verified(
                &self.engine,
                &trusted,
                &manifest.widget.id,
                manifest_sha256,
                &bytes,
            )?
            .0
        };
        drop(bytes);

        let pre = link(&self.linker, &component)?;
        let widget = self.instantiate_linked(
            manifest,
            pre.clone(),
            cwasm_sha256.clone(),
            storage_key,
            mode,
        )?;
        match mode {
            InstanceMode::Resident if !on_desktop => {
                if let Ok(mut guard) = self.component_cache.lock() {
                    guard.insert(key, component);
                }
            }
            InstanceMode::Resident => {}
            InstanceMode::Ephemeral => {
                if let Ok(mut code) = self.preview_code.lock() {
                    code.linked.insert(
                        (key.0, manifest_sha256.to_string()),
                        LinkedCode { cwasm_sha256, pre },
                    );
                }
            }
        }
        Ok(widget)
    }

    /// 編譯並實例化 `.wasm` Component（開發除錯模式使用；正式部署請優先走 [`Self::instantiate_precompiled`]）。
    ///
    /// # Errors
    /// 編譯或實例化失敗時回傳 [`RuntimeError`]。
    #[cfg(feature = "jit")]
    pub fn instantiate_component(
        &self,
        manifest: WidgetManifest,
        wasm_bytes: &[u8],
    ) -> Result<SandboxedComponentWidget, RuntimeError> {
        let component = Component::new(&self.engine, wasm_bytes)
            .map_err(|e| RuntimeError::WasmEngine(format!("Component::new failed: {e}")))?;
        let storage_key = manifest.widget.id.clone();
        self.instantiate_loaded_component(
            manifest,
            &component,
            sha256_hex(wasm_bytes),
            &storage_key,
            InstanceMode::Resident,
        )
    }

    fn instantiate_loaded_component(
        &self,
        manifest: WidgetManifest,
        component: &Component,
        code_sha256: String,
        storage_key: &str,
        mode: InstanceMode,
    ) -> Result<SandboxedComponentWidget, RuntimeError> {
        let pre = link(&self.linker, component)?;
        self.instantiate_linked(manifest, pre, code_sha256, storage_key, mode)
    }

    fn instantiate_linked(
        &self,
        manifest: WidgetManifest,
        pre: wit_host::WidgetPre<ComponentStoreState>,
        code_sha256: String,
        storage_key: &str,
        mode: InstanceMode,
    ) -> Result<SandboxedComponentWidget, RuntimeError> {
        let factory = StoreFactory {
            engine: self.engine.clone(),
            limits: self.limits,
            // 暫時性實例的 KV 只在記憶體：不讀寫桌面實例的資料檔
            data_root: match mode {
                InstanceMode::Resident => self.data_root.clone(),
                InstanceMode::Ephemeral => None,
            },
            manifest: manifest.clone(),
            storage_key: storage_key.to_string(),
            // 暫時性實例沒有通知處理：它與桌面實例同一個 ID，接上會改寫或取消使用者真正的提醒
            notify_sink: match mode {
                InstanceMode::Resident => {
                    self.notify_sink.lock().ok().and_then(|guard| guard.clone())
                }
                InstanceMode::Ephemeral => None,
            },
            cpu_clock: self.cpu_clock.lock().ok().and_then(|guard| *guard),
        };
        let mut store = factory.new_store()?;
        let bindings = {
            let _epoch = self.epoch_gate.enter();
            pre.instantiate(&mut store)
                .map_err(|e| classify_component_error(&e))?
        };

        let breaker = WidgetCircuitBreaker::with_cooldown(
            storage_key.to_string(),
            self.limits.max_consecutive_faults,
            Duration::from_millis(self.limits.circuit_cooldown_ms),
        );

        Ok(SandboxedComponentWidget {
            manifest,
            store,
            bindings,
            pre,
            factory,
            epoch_gate: Arc::clone(&self.epoch_gate),
            poisoned: false,
            last_config: None,
            last_telemetry: None,
            host_state: None,
            media_timeline: None,
            config_generation: next_config_generation(),
            limits: self.limits,
            breaker,
            code_sha256,
            rebuild_not_before: None,
            rebuilds: 0,
            clock_skew: Duration::ZERO,
            #[cfg(test)]
            held: false,
        })
    }
}

/// 實例的生命週期：常駐（桌面小工具）或暫時（預覽，見 [`WasmComponentHost::instantiate_precompiled_ephemeral`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstanceMode {
    /// 依宿主的資料根目錄存放 KV；反序列化的元件放進共用快取
    Resident,
    /// KV 只在記憶體、通知一律丟棄；快取未命中時元件不放進共用快取
    Ephemeral,
}

/// 建立單一小工具 `Store` 所需的一切（首次實例化與陷阱後重建共用）。
struct StoreFactory {
    engine: Engine,
    limits: SandboxLimits,
    data_root: Option<PathBuf>,
    manifest: WidgetManifest,
    /// 隔離 KV／檔案資料的實例鍵（第一個實例即套件 ID）
    storage_key: String,
    /// 宿主的通知處理
    notify_sink: Option<Arc<dyn NotifySink>>,
    cpu_clock: Option<ThreadCpuClock>,
}

impl StoreFactory {
    fn new_store(&self) -> Result<Store<ComponentStoreState>, RuntimeError> {
        let manifest = &self.manifest;
        let store_limits = StoreLimitsBuilder::new()
            .memory_size(self.limits.max_memory_bytes)
            .instances(4)
            .memories(2)
            .tables(4)
            .build();

        // 零權限 WASI 沙盒：不繼承環境變數、不掛載檔案系統、不開啟網路
        let wasi = WasiCtxBuilder::new().build();

        let storage = match self.data_root.as_deref() {
            Some(root) => WidgetStorageIsolation::with_data_root(
                root,
                &self.storage_key,
                manifest.permissions.filesystem,
                self.limits.max_kv_bytes,
                self.limits.max_isolated_dir_bytes,
            )
            .map_err(RuntimeError::PermissionDenied)?,
            None => WidgetStorageIsolation::in_memory(
                self.storage_key.clone(),
                manifest.permissions.filesystem,
                self.limits.max_kv_bytes,
            ),
        };
        let state = ComponentStoreState {
            manifest: manifest.clone(),
            limits: store_limits,
            wasi,
            table: ResourceTable::new(),
            storage,
            next_wakeup_ms: None,
            pending_actions: Vec::new(),
            in_user_action: false,
            gesture_links: 0,
            gesture_clipboard: 0,
            log_limiter: WidgetLogLimiter::default(),
            instance_key: self.storage_key.clone(),
            notify_sink: self.notify_sink.clone(),
            clock: CallClock::new(self.cpu_clock),
        };

        let mut store = Store::new(&self.engine, state);
        store.epoch_deadline_callback(|mut ctx| ctx.data_mut().clock.at_deadline());
        store.limiter(|s| &mut s.limits);
        store
            .set_fuel(self.limits.max_fuel_per_call)
            .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
        store.set_epoch_deadline(self.limits.max_epoch_ticks);
        store
            .data_mut()
            .clock
            .begin(self.limits.occasional_slow_fault_us);
        // 每次從小工具搬進宿主的資料（回傳值與匯入呼叫參數）上限；預設 128 MiB 對 UI 執行緒太大
        store.set_hostcall_fuel(self.limits.max_hostcall_bytes);
        Ok(store)
    }
}

impl Drop for WasmComponentHost {
    fn drop(&mut self) {
        self.epoch_gate.stop();
        if let Some(handle) = self.epoch_thread.take() {
            let _ = handle.join();
        }
    }
}

/// 單一受沙盒隔離的 WIT 0.3.0 WASM Component 小工具實例。
///
/// WASM 陷阱（Fuel／Epoch 逾時、`unreachable`、越界存取等）之後，wasmtime 會把該元件實例標記為
/// 不可再進入。因此發生陷阱後，下一次被熔斷器允許的呼叫會先以預先連結好的 `WidgetPre`
/// 在全新的 `Store` 中重建實例（隔離 KV 與資料夾從磁碟重新載入），並以最近一次的設定重跑
/// `on-init`，熔斷器的冷卻後恢復與使用者「重新啟用」才真的有效。
pub struct SandboxedComponentWidget {
    manifest: WidgetManifest,
    store: Store<ComponentStoreState>,
    bindings: wit_host::Widget,
    pre: wit_host::WidgetPre<ComponentStoreState>,
    factory: StoreFactory,
    epoch_gate: Arc<EpochGate>,
    /// 上一次呼叫發生陷阱，實例已不可再進入，下一次呼叫前須重建
    poisoned: bool,
    /// 最近一次 `on-init` / `on-config-changed` 的設定字串（重建時重跑 `on-init` 用）
    last_config: Option<String>,
    /// 最近一次成功送達的遙測（已依權限遮罩）：重建後補送，卡片才不會空一拍
    last_telemetry: Option<(Instant, MaskedTelemetryBatch, PerformanceBatch)>,
    /// 宿主附加在設定字串末尾的狀態行（`鍵=值`），不會存進設定檔；重建實例時一併重送
    host_state: Option<String>,
    /// 這個實例最近收到的 [`media_timeline::STATE_KEY`]；重建後重送
    media_timeline: Option<String>,
    /// 設定世代：建立與每次 `on-init` / `on-config-changed` 時取得行程內唯一的新值，宿主據此
    /// 判斷設定是否改變，不必每一輪重新比對設定內容
    config_generation: u64,
    limits: SandboxLimits,
    breaker: WidgetCircuitBreaker,
    /// 實際載入的程式碼（`.cwasm`；開發模式為 `.wasm`）之 SHA-256
    code_sha256: String,
    /// 陷阱後的重建退避：此時間之前的呼叫不重建、直接拒絕（不計為故障）
    rebuild_not_before: Option<Instant>,
    /// 累計重建次數（診斷與測試用）
    rebuilds: u32,
    /// 測試用的時間位移（正式執行恆為 0）
    clock_skew: Duration,
    /// 測試用：下一次呼叫一開始就到期限
    #[cfg(test)]
    held: bool,
}

/// 去掉 Manifest 標為 `host_only` 的欄位：這些值（例如資料夾路徑）只留在宿主，不進沙盒。
fn without_host_only<'a>(manifest: &WidgetManifest, config: &'a str) -> Cow<'a, str> {
    let hidden = |line: &str| {
        line.split_once('=').is_some_and(|(key, _)| {
            let key = key.trim();
            manifest
                .config
                .iter()
                .any(|f| f.host_only && f.key.trim() == key)
        })
    };
    if !manifest.config.iter().any(|f| f.host_only) || !config.lines().any(hidden) {
        return Cow::Borrowed(config);
    }
    Cow::Owned(
        config
            .lines()
            .filter(|line| !hidden(line))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// 行程內遞增的設定世代來源（不同實例的世代也不會重複）。
static CONFIG_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_config_generation() -> u64 {
    CONFIG_GENERATION.fetch_add(1, Ordering::Relaxed)
}

impl SandboxedComponentWidget {
    /// 是否接上宿主的通知處理（目前的 `Store` 與陷阱後重建用的工廠都算）。
    #[cfg(test)]
    pub(crate) fn has_notify_sink(&self) -> bool {
        self.store.data().notify_sink.is_some() || self.factory.notify_sink.is_some()
    }

    /// 設定世代：建立實例與每次送出設定（`on-init`、`on-config-changed`）時改變，且在整個行程內
    /// 不重複。值相同代表小工具看到的設定沒有變。
    #[must_use]
    pub const fn config_generation(&self) -> u64 {
        self.config_generation
    }

    /// 此實例實際載入的程式碼之 SHA-256（AOT 模式即 `widget.cwasm` 內容雜湊）。
    /// 宿主用來判斷磁碟上的套件內容是否已變更、需要重建實例。
    #[must_use]
    pub fn code_sha256(&self) -> &str {
        &self.code_sha256
    }

    /// 傳給小工具的設定字串：去掉 `host_only` 的欄位，末尾附加宿主狀態，
    /// 宣告 `[refresh] local_time = true` 時再附加本機時區偏移；
    /// 能預約通知的另外附加下一次時差變動與系統時間的調整量，鬧鐘類再附加宿主記下的通知結果。
    fn with_host_context<'a>(&self, config: &'a str) -> Cow<'a, str> {
        let config = without_host_only(&self.manifest, config);
        let offset = self.manifest.refresh.local_time.then(|| {
            let offset = HOST_UTC_OFFSET_MINUTES.load(Ordering::Relaxed);
            format!("{HOST_TZ_CONFIG_KEY}={offset}")
        });
        if self.host_state.is_none() && offset.is_none() {
            return config;
        }
        let mut out = config.into_owned();
        for line in self.host_state.iter().chain(offset.iter()) {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(line);
        }
        if offset.is_some() && self.manifest.permissions.notifications {
            let next = *HOST_NEXT_UTC_CHANGE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let next = next.map_or_else(String::new, |(at, after)| format!("{at};{after}"));
            let _ = write!(out, "\n{HOST_TZ_NEXT_CONFIG_KEY}={next}");
            let step = HOST_CLOCK_STEP_MS.load(Ordering::Relaxed);
            if step != 0 {
                let _ = write!(out, "\n{HOST_CLOCK_STEP_CONFIG_KEY}={step}");
            }
        }
        if offset.is_some() && self.manifest.rings_like_an_alarm() {
            let state = self.store.data();
            let events = state
                .notify_sink
                .as_ref()
                .and_then(|sink| sink.events(&state.instance_key))
                .unwrap_or_default();
            let _ = write!(out, "\n{NOTIFY_EVENTS_CONFIG_KEY}={events}");
        }
        Cow::Owned(out)
    }

    /// 更新宿主附加的狀態行（`鍵=值`，不含換行）並以現有設定重送一次；內容沒變時不呼叫小工具。
    ///
    /// # Errors
    /// 同 [`Self::on_config_changed`]。
    pub fn push_host_state(&mut self, line: &str) -> Result<bool, RuntimeError> {
        if self.host_state.as_deref() == Some(line) {
            return Ok(false);
        }
        self.host_state = Some(line.to_string());
        let config = self.last_config.clone().unwrap_or_default();
        self.on_config_changed(&config).map(|_| true)
    }

    /// 取得此小工具之 `WidgetManifest`。
    #[must_use]
    pub const fn manifest(&self) -> &WidgetManifest {
        &self.manifest
    }

    /// 取得最近一次小工具透過 `request-wakeup` 預約的喚醒時間戳 (ms)。
    #[must_use]
    pub fn next_wakeup_ms(&self) -> Option<u64> {
        self.store.data().next_wakeup_ms
    }

    /// 取出並清空小工具預約的喚醒時間戳：預約只對下一次喚醒有效，不會殘留到之後。
    pub fn take_next_wakeup_ms(&mut self) -> Option<u64> {
        self.store.data_mut().next_wakeup_ms.take()
    }

    /// 取出並清空小工具呼叫已核准 Host API（`clipboard-write-text` / `open-uri`）所排隊的宿主動作請求，
    /// 每筆附帶是否來自使用者點擊（[`QueuedHostAction::user_gesture`]）。
    pub fn take_host_actions(&mut self) -> Vec<QueuedHostAction> {
        std::mem::take(&mut self.store.data_mut().pending_actions)
    }

    /// 存取熔斷器狀態。
    #[must_use]
    pub const fn circuit_breaker(&self) -> &WidgetCircuitBreaker {
        &self.breaker
    }

    /// 使用者手動重設熔斷器重新啟用小工具（同時取消重建退避）。
    pub fn reset_circuit_breaker(&mut self) {
        self.breaker.reset();
        self.rebuild_not_before = None;
    }

    /// 目前的熔斷狀態（與呼叫時使用同一個時鐘）。
    #[must_use]
    pub fn circuit_state(&self) -> CircuitState {
        self.breaker.state_at(self.now())
    }

    /// 上一次呼叫是否發生陷阱、下一次呼叫前會重建實例。
    #[must_use]
    pub const fn needs_reinstantiate(&self) -> bool {
        self.poisoned
    }

    /// 陷阱後累計重建實例的次數。
    #[must_use]
    pub const fn rebuild_count(&self) -> u32 {
        self.rebuilds
    }

    /// 隔離 KV 實際寫入磁碟的次數（含重建前已被取代的實例；診斷與測試用）。
    #[must_use]
    pub fn kv_disk_writes(&self) -> u64 {
        self.store.data().storage.disk_writes()
    }

    /// 尚未寫入的隔離 KV 下一次會寫入的時間（沒有未寫入的變更時 `None`）。
    #[must_use]
    pub fn storage_flush_due(&self) -> Option<Instant> {
        self.store
            .data()
            .storage
            .flush_due_at()
            .map(|at| at.checked_sub(self.clock_skew).unwrap_or(at))
    }

    /// 立即把尚未寫入的隔離 KV 寫入磁碟（暫停、程式結束、移除前呼叫）。
    pub fn flush_storage(&mut self) {
        self.store.data_mut().storage.flush_now();
    }

    /// 最小寫入間隔已到時，把尚未寫入的隔離 KV 寫入磁碟（宿主主迴圈定期呼叫）。
    pub fn flush_storage_if_due(&mut self) {
        let now = self.now();
        self.store.data_mut().storage.flush_if_due(now);
    }

    fn now(&self) -> Instant {
        Instant::now() + self.clock_skew
    }

    /// 測試用：把這個實例看到的時間往後推（熔斷冷卻、重建退避、KV 寫入間隔）。
    #[cfg(test)]
    pub(crate) const fn hold_next_call(&mut self, held: bool) {
        self.held = held;
    }

    #[cfg(test)]
    pub(crate) fn advance_clock(&mut self, by: Duration) {
        self.clock_skew += by;
    }

    fn prepare_call(&mut self, kind: CallKind) -> Result<EpochCallGuard, RuntimeError> {
        self.prepare_call_with(true, kind)
    }

    /// 熔斷器檢查、必要時重建實例（`replay_init` 為 `true` 時以最近的設定重跑 `on-init`）、
    /// 依呼叫類別重設 Fuel 與 Epoch 期限，並回傳按需喚醒的 [`EpochCallGuard`]。
    ///
    /// 熔斷開路、半開探測進行中，或陷阱後的重建退避尚未到期時回傳 [`RuntimeError::CircuitOpen`]
    /// （不計為新的故障）。
    fn prepare_call_with(
        &mut self,
        replay_init: bool,
        kind: CallKind,
    ) -> Result<EpochCallGuard, RuntimeError> {
        let now = self.now();
        let Some(state) = self.breaker.begin_call_at(now) else {
            return Err(RuntimeError::CircuitOpen(self.manifest.widget.id.clone()));
        };
        if self.poisoned {
            let backing_off = self.rebuild_not_before.is_some_and(|t| now < t);
            if state == CircuitState::Closed && backing_off {
                return Err(RuntimeError::CircuitOpen(self.manifest.widget.id.clone()));
            }
            if let Err(err) = self.reinstantiate(replay_init) {
                tracing::warn!(widget_id = %self.manifest.widget.id, error = %err, "重建沙盒失敗");
                self.record_failure(&err);
                return Err(err);
            }
        }
        if let Err(err) = self.reset_budget(kind) {
            self.record_fault(err.to_string());
            return Err(err);
        }
        Ok(self.epoch_gate.enter())
    }

    /// 這類呼叫的牆鐘期限（epoch tick）。
    const fn epoch_ticks_for(&self, kind: CallKind) -> u64 {
        match kind {
            CallKind::Frequent => self.limits.frequent_epoch_ticks,
            CallKind::Occasional => self.limits.max_epoch_ticks,
        }
    }

    /// 這類呼叫成功時的慢呼叫預算（微秒）。
    const fn slow_budget_us_for(&self, kind: CallKind) -> u64 {
        match kind {
            CallKind::Frequent => self.limits.frequent_slow_fault_us,
            CallKind::Occasional => self.limits.occasional_slow_fault_us,
        }
    }

    /// 呼叫失敗：電腦太忙不是小工具的錯，不計為故障，下一次呼叫就重建。
    fn record_failure(&mut self, err: &RuntimeError) {
        if matches!(err, RuntimeError::Stalled(_)) {
            self.breaker.release_probe();
            self.rebuild_not_before = None;
        } else {
            self.record_fault(err.to_string());
        }
    }

    /// 記錄一次故障並安排下一次重建的最早時間。
    fn record_fault(&mut self, reason: String) {
        let now = self.now();
        let was_open = self.breaker.state_at(now) == CircuitState::Open;
        self.breaker.record_fault_at(reason, now);
        if !was_open && self.breaker.state_at(now) == CircuitState::Open {
            tracing::warn!(
                widget_id = %self.manifest.widget.id,
                instance = %self.factory.storage_key,
                faults_in_minute = self.breaker.faults_in_window_at(now),
                faults_in_hour = self.breaker.faults_in_long_window_at(now),
                cooldown_secs = self.breaker.cooldown_remaining_at(now).map(|d| d.as_secs()),
                error = self.breaker.last_error(),
                "小工具故障次數過多，暫停執行"
            );
        }
        self.rebuild_not_before = Some(now + self.breaker.rebuild_backoff_at(now));
    }

    fn reset_budget(&mut self, kind: CallKind) -> Result<(), RuntimeError> {
        self.store
            .set_fuel(self.limits.max_fuel_per_call)
            .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
        self.store.set_epoch_deadline(self.epoch_ticks_for(kind));
        let budget_us = self.slow_budget_us_for(kind);
        self.store.data_mut().clock.begin(budget_us);
        #[cfg(test)]
        if std::mem::take(&mut self.held) {
            self.store.set_epoch_deadline(0);
        }
        Ok(())
    }

    /// 在全新的 `Store` 中重建實例；成功才替換掉已不可進入的舊實例。
    ///
    /// 新的 `Store` 會從磁碟重新載入隔離 KV，因此先把舊實例尚未寫入的 KV 寫入磁碟。
    fn reinstantiate(&mut self, replay_init: bool) -> Result<(), RuntimeError> {
        self.rebuilds = self.rebuilds.saturating_add(1);
        self.flush_storage();
        let prior_writes = self.kv_disk_writes();
        let mut store = self.factory.new_store()?;
        store.data_mut().storage.carry_disk_writes(prior_writes);
        let _epoch = self.epoch_gate.enter();
        let bindings = self
            .pre
            .instantiate(&mut store)
            .map_err(|e| classify_component_error(&e))?;
        if replay_init {
            if let Some(config) = self.last_config.clone() {
                let config = self.with_host_context(&config).into_owned();
                bindings
                    .call_on_init(&mut store, &config)
                    .map_err(|e| classify_component_error(&e))?
                    .map_err(RuntimeError::WasmEngine)?;
            }
        }
        self.replay_telemetry(&mut store, &bindings)?;
        self.store = store;
        self.bindings = bindings;
        self.poisoned = false;
        self.media_timeline = None;
        tracing::info!(
            widget_id = %self.manifest.widget.id,
            "小工具於 WASM 陷阱後已在新的沙盒實例中重建"
        );
        Ok(())
    }

    /// 把重建前最近的遙測送給新的實例；太久以前的不送，免得把舊數字當成現在的。
    fn replay_telemetry(
        &mut self,
        store: &mut Store<ComponentStoreState>,
        bindings: &wit_host::Widget,
    ) -> Result<(), RuntimeError> {
        // 先取出：若這一批本身就會造成陷阱，下一次重建不再送
        let Some((at, batch, performance)) = self.last_telemetry.take() else {
            return Ok(());
        };
        if self.now().saturating_duration_since(at) >= TELEMETRY_REPLAY_MAX_AGE {
            return Ok(());
        }
        store
            .set_fuel(self.limits.max_fuel_per_call)
            .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
        store.set_epoch_deadline(self.limits.max_epoch_ticks);
        store
            .data_mut()
            .clock
            .begin(self.limits.occasional_slow_fault_us);
        bindings
            .call_on_telemetry(store, &to_wit_batch(&batch, &performance))
            .map_err(|e| classify_component_error(&e))
            .inspect_err(|err| {
                // 不是這一批的錯：留著下一次再送
                if matches!(err, RuntimeError::Stalled(_)) {
                    self.last_telemetry = Some((at, batch.clone(), performance.clone()));
                }
            })?;
        self.last_telemetry = Some((at, batch, performance));
        Ok(())
    }

    fn finish_call<T>(
        &mut self,
        kind: CallKind,
        started: Instant,
        res: Result<T, wasmtime::Error>,
    ) -> Result<(T, ExecutionMetrics), RuntimeError> {
        self.finish_call_checked(kind, started, res, Ok)
    }

    /// 結束一次呼叫並更新熔斷器：
    /// - 陷阱（含 Fuel／Epoch／hostcall fuel 超限）：標記實例需重建並記一次故障；
    /// - 成功但 `accept` 拒絕回傳內容（例如 `on-render` 超過大小上限）：記一次故障並回傳
    ///   [`RuntimeError::ResourceLimitExceeded`]（實例仍可用，不重建）；
    /// - 成功但耗時超過這類呼叫的慢呼叫預算：結果照常回傳，但記一次故障（不算成功，半開探測因此不會關閉熔斷器）。
    fn finish_call_checked<T, U>(
        &mut self,
        kind: CallKind,
        started: Instant,
        res: Result<T, wasmtime::Error>,
        accept: impl FnOnce(T) -> Result<U, String>,
    ) -> Result<(U, ExecutionMetrics), RuntimeError> {
        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let budget_us = self.slow_budget_us_for(kind);
        // 沒超過預算就不必再讀一次處理器時間
        let cpu_us = if elapsed_us > budget_us || res.is_err() {
            let used = self.store.data().clock.used();
            used.map(|d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX))
        } else {
            None
        };
        let remaining = self.store.get_fuel().unwrap_or(0);
        let fuel_consumed = self.limits.max_fuel_per_call.saturating_sub(remaining);
        // 單次回呼內的 kv-set 只標記 dirty：回呼結束後最多寫一次磁碟（且不短於最小寫入間隔）
        self.flush_storage_if_due();

        let val = match res {
            Ok(val) => val,
            Err(err) => {
                // 陷阱後 wasmtime 不允許再進入此實例：標記，下一次呼叫前（退避到期後）重建
                self.poisoned = true;
                let mapped = classify_component_error(&err);
                tracing::warn!(
                    widget_id = %self.manifest.widget.id,
                    instance = %self.factory.storage_key,
                    elapsed_us,
                    cpu_us,
                    fuel_consumed,
                    error = %mapped,
                    "小工具的呼叫中止，下一次呼叫前重建沙盒"
                );
                self.record_failure(&mapped);
                return Err(mapped);
            }
        };
        let accepted = match accept(val) {
            Ok(accepted) => accepted,
            Err(reason) => {
                tracing::warn!(
                    widget_id = %self.manifest.widget.id,
                    reason = %reason,
                    "小工具回傳的內容超過上限，記為一次故障"
                );
                self.record_fault(reason.clone());
                return Err(RuntimeError::ResourceLimitExceeded(reason));
            }
        };
        if let Some(reason) = slow_call_fault(kind, cpu_us.unwrap_or(elapsed_us), budget_us) {
            tracing::warn!(
                widget_id = %self.manifest.widget.id,
                instance = %self.factory.storage_key,
                elapsed_us,
                "{reason}"
            );
            self.record_fault(reason);
        } else {
            self.breaker.record_success_at(self.now());
            if elapsed_us > self.limits.render_warn_us {
                tracing::warn!(
                    widget_id = %self.manifest.widget.id,
                    instance = %self.factory.storage_key,
                    elapsed_us,
                    cpu_us,
                    "WASM component call exceeded soft budget"
                );
            }
        }
        Ok((
            accepted,
            ExecutionMetrics {
                elapsed_us,
                fuel_consumed,
            },
        ))
    }

    /// 呼叫小工具 `on-init(config-toml)`。
    ///
    /// # Errors
    /// 沙盒限額超限、熔斷或小工具初始化回傳錯誤時回傳 [`RuntimeError`]。
    pub fn on_init(&mut self, config_toml: &str) -> Result<ExecutionMetrics, RuntimeError> {
        self.last_config = Some(config_toml.to_string());
        self.media_timeline = None;
        self.config_generation = next_config_generation();
        let epoch = self.prepare_call_with(false, CallKind::Occasional)?;
        let config_toml = self.with_host_context(config_toml);
        let started = Instant::now();
        let res = self.bindings.call_on_init(&mut self.store, &config_toml);
        drop(epoch);
        let (inner, metrics) = self.finish_call(CallKind::Occasional, started, res)?;
        inner.map_err(RuntimeError::WasmEngine)?;
        Ok(metrics)
    }

    /// 呼叫小工具 `on-config-changed(config-toml)`（由系統匣管理中心即時同步進階設定）。
    ///
    /// # Errors
    /// 沙盒限額超限、熔斷或設定解析失敗時回傳 [`RuntimeError`]。
    pub fn on_config_changed(
        &mut self,
        config_toml: &str,
    ) -> Result<ExecutionMetrics, RuntimeError> {
        self.last_config = Some(config_toml.to_string());
        self.config_generation = next_config_generation();
        let epoch = self.prepare_call(CallKind::Occasional)?;
        let config_toml = self.with_host_context(config_toml);
        let started = Instant::now();
        let res = self
            .bindings
            .call_on_config_changed(&mut self.store, &config_toml);
        drop(epoch);
        let (inner, metrics) = self.finish_call(CallKind::Occasional, started, res)?;
        inner.map_err(RuntimeError::WasmEngine)?;
        Ok(metrics)
    }

    /// 推送遙測批次給小工具（**於跨 WASM 邊界前自動依 Manifest 權限遮罩**，未授權欄位一律歸 `None`）。
    ///
    /// # Errors
    /// 沙盒限額超限或執行異常時回傳 [`RuntimeError`]。
    pub fn on_telemetry(
        &mut self,
        full_batch: &MaskedTelemetryBatch,
    ) -> Result<(bool, ExecutionMetrics), RuntimeError> {
        self.on_telemetry_with_performance(full_batch, &PerformanceBatch::default())
    }

    /// 推送基礎遙測批次與進階效能批次給小工具（兩者皆於跨 WASM 邊界前依 Manifest 權限遮罩，
    /// 未宣告 `cpu.cores` / `process.top` / `disk.io` / `gpu.detail` / `memory.detail` / `sensors.thermal` 者一律收到 `None`）。
    ///
    /// # Errors
    /// 沙盒限額超限或執行異常時回傳 [`RuntimeError`]。
    pub fn on_telemetry_with_performance(
        &mut self,
        full_batch: &MaskedTelemetryBatch,
        full_performance: &PerformanceBatch,
    ) -> Result<(bool, ExecutionMetrics), RuntimeError> {
        let masked = full_batch.mask_for_manifest(&self.manifest);
        self.push_media_timeline(masked.media_timeline)?;
        let epoch = self.prepare_call(CallKind::Frequent)?;
        let masked_performance = full_performance.mask_for_manifest(&self.manifest);
        let wit_batch = to_wit_batch(&masked, &masked_performance);
        let started = Instant::now();
        let res = self.bindings.call_on_telemetry(&mut self.store, &wit_batch);
        drop(epoch);
        let done = self.finish_call(CallKind::Frequent, started, res);
        // 電腦太忙而沒送完的這一批也留著：重建後補送，才不會退回更舊的數字
        if matches!(done, Ok(_) | Err(RuntimeError::Stalled(_))) {
            self.last_telemetry = Some((self.now(), masked, masked_performance));
        }
        done
    }

    /// 播放位置的時間軸改變時，先於遙測以 [`media_timeline::STATE_KEY`] 單獨送出這一行設定；
    /// 只給宣告了這個設定鍵的小工具，其他小工具照舊只收到遙測裡的秒數。
    fn push_media_timeline(&mut self, timeline: Option<MediaTimeline>) -> Result<(), RuntimeError> {
        let declared = |f: &WidgetConfigField| f.key.trim() == media_timeline::STATE_KEY;
        if !self.manifest.has_telemetry_permission("media.now_playing")
            || !self.manifest.config.iter().any(declared)
        {
            return Ok(());
        }
        let wire = timeline.map_or_else(|| media_timeline::NONE.to_string(), |t| t.to_wire());
        if self.media_timeline.as_ref() == Some(&wire) {
            return Ok(());
        }
        let epoch = self.prepare_call(CallKind::Occasional)?;
        let line = format!("{} = {wire}", media_timeline::STATE_KEY);
        let started = Instant::now();
        let res = self.bindings.call_on_config_changed(&mut self.store, &line);
        drop(epoch);
        let (inner, _) = self.finish_call(CallKind::Occasional, started, res)?;
        inner.map_err(RuntimeError::WasmEngine)?;
        self.media_timeline = Some(wire);
        Ok(())
    }

    /// 觸發小工具預約喚醒 `on-wakeup(timestamp-ms)`。
    ///
    /// # Errors
    /// 沙盒限額超限或執行異常時回傳 [`RuntimeError`]。
    pub fn on_wakeup(
        &mut self,
        timestamp_ms: u64,
    ) -> Result<(bool, ExecutionMetrics), RuntimeError> {
        let epoch = self.prepare_call(CallKind::Frequent)?;
        let started = Instant::now();
        let res = self.bindings.call_on_wakeup(&mut self.store, timestamp_ms);
        drop(epoch);
        self.finish_call(CallKind::Frequent, started, res)
    }

    /// 派發使用者點擊事件 `on-action(event)`。
    ///
    /// 只有在這次呼叫內排隊的宿主動作會標記為使用者手勢（[`QueuedHostAction::user_gesture`]）；
    /// 宿主只應在使用者實際點擊小工具時呼叫本方法。
    ///
    /// # Errors
    /// 沙盒限額超限或執行異常時回傳 [`RuntimeError`]。
    pub fn on_action(
        &mut self,
        action_id: &str,
        payload: Option<&str>,
    ) -> Result<(bool, ExecutionMetrics), RuntimeError> {
        let epoch = self.prepare_call(CallKind::Occasional)?;
        let event = wit_types::ActionEvent {
            action_id: action_id.to_string(),
            payload: payload.map(str::to_string),
        };
        let started = Instant::now();
        self.store.data_mut().begin_user_action();
        let res = self.bindings.call_on_action(&mut self.store, &event);
        self.store.data_mut().in_user_action = false;
        drop(epoch);
        self.finish_call(CallKind::Occasional, started, res)
    }

    /// 呼叫 `on-render(ctx)` 取得 WIT 0.3.0 扁平化 [`FlatUiNode`] 陣列（零 JSON 解析開銷）。
    ///
    /// 回傳內容受兩層上限保護（見 [`crate::call_budget`]）：wasmtime hostcall fuel
    /// （[`SandboxLimits::max_hostcall_bytes`]）在配置前攔下過大的清單；轉換後再檢查節點數、
    /// 文字總量、單一字串與折線點數。超過任一上限都記為一次故障，不會截斷後照常顯示。
    ///
    /// # Errors
    /// 沙盒限額超限（含回傳內容過大）或執行異常時回傳 [`RuntimeError`]。
    pub fn on_render(
        &mut self,
        ctx: ComponentFrameContext,
    ) -> Result<(Vec<FlatUiNode>, ExecutionMetrics), RuntimeError> {
        let epoch = self.prepare_call(CallKind::Frequent)?;
        let wit_ctx = to_wit_ctx(ctx);
        let started = Instant::now();
        let res = self.bindings.call_on_render(&mut self.store, wit_ctx);
        drop(epoch);
        self.finish_call_checked(CallKind::Frequent, started, res, |wit_nodes| {
            // 先檢查數量再轉換：超量的清單不再額外配置一份
            if wit_nodes.len() > MAX_RENDER_NODES {
                return Err(format!(
                    "on-render returned {} nodes; the limit is {MAX_RENDER_NODES}",
                    wit_nodes.len()
                ));
            }
            let nodes: Vec<FlatUiNode> = wit_nodes.into_iter().map(from_wit_node).collect();
            check_render_output(&nodes).map(|()| nodes)
        })
    }

    /// 通知小工具進入休眠（之後立即把尚未寫入的隔離 KV 寫入磁碟）。
    pub fn on_suspend(&mut self) {
        if let Ok(epoch) = self.prepare_call(CallKind::Frequent) {
            let started = Instant::now();
            let res = self.bindings.call_on_suspend(&mut self.store);
            drop(epoch);
            let _ = self.finish_call(CallKind::Frequent, started, res);
        }
        self.flush_storage();
    }

    /// 通知小工具自休眠恢復。
    pub fn on_resume(&mut self) {
        if let Ok(epoch) = self.prepare_call(CallKind::Frequent) {
            let started = Instant::now();
            let res = self.bindings.call_on_resume(&mut self.store);
            drop(epoch);
            let _ = self.finish_call(CallKind::Frequent, started, res);
        }
    }
}

fn classify_component_error(err: &wasmtime::Error) -> RuntimeError {
    if let Some(stalled) = err.downcast_ref::<Stalled>() {
        return RuntimeError::Stalled(stalled.to_string());
    }
    if let Some(trap) = err.downcast_ref::<Trap>() {
        if *trap == Trap::OutOfFuel {
            return RuntimeError::ResourceLimitExceeded("WASM CPU fuel budget exhausted".into());
        }
        if *trap == Trap::HostcallFuelExhausted {
            return RuntimeError::ResourceLimitExceeded(
                "widget passed more data to the host than allowed in one call (hostcall fuel exhausted)"
                    .into(),
            );
        }
        if *trap == Trap::Interrupt {
            return RuntimeError::ResourceLimitExceeded(
                "WASM wall-clock epoch deadline exceeded".into(),
            );
        }
    }
    // 外層只有呼叫堆疊的說明，原因在內層
    RuntimeError::WasmEngine(format!("{err:#}"))
}

fn to_wit_ctx(ctx: ComponentFrameContext) -> wit_types::FrameContext {
    wit_types::FrameContext {
        size: match ctx.size {
            WidgetSize::Small2x2 => wit_types::WidgetSize::Small2x2,
            WidgetSize::Medium4x2 => wit_types::WidgetSize::Medium4x2,
            WidgetSize::Large4x4 => wit_types::WidgetSize::Large4x4,
            WidgetSize::XLarge6x4 => wit_types::WidgetSize::Xlarge6x4,
            WidgetSize::Narrow1x2 => wit_types::WidgetSize::Narrow1x2,
            WidgetSize::Short2x1 => wit_types::WidgetSize::Short2x1,
            WidgetSize::Tall2x4 => wit_types::WidgetSize::Tall2x4,
        },
        width_dip: ctx.width_dip,
        height_dip: ctx.height_dip,
        dpi_scale: ctx.dpi_scale,
        theme: match ctx.theme {
            ThemeMode::Light => wit_types::ThemeMode::Light,
            ThemeMode::Dark => wit_types::ThemeMode::Dark,
            ThemeMode::Tinted => wit_types::ThemeMode::Tinted,
            ThemeMode::HighContrast => wit_types::ThemeMode::HighContrast,
        },
        accent_rgba: ctx.accent_rgba,
        timestamp_ms: ctx.timestamp_ms,
    }
}

fn to_wit_process(p: &ProcessSample) -> wit_telemetry::ProcessSample {
    wit_telemetry::ProcessSample {
        name: p.name.clone(),
        instances: p.instances,
        cpu_pct: p.cpu_pct,
        memory_bytes: p.memory_bytes,
    }
}

#[allow(clippy::too_many_lines)]
fn to_wit_batch(
    batch: &MaskedTelemetryBatch,
    performance: &PerformanceBatch,
) -> wit_telemetry::MaskedTelemetryBatch {
    wit_telemetry::MaskedTelemetryBatch {
        timestamp_ms: batch.timestamp_ms,
        cpu: batch.cpu.as_ref().map(|c| wit_telemetry::CpuSnapshot {
            total_utility_pct: c.total_utility_pct,
            frequency_mhz: c.frequency_mhz,
            logical_cores: c.logical_cores,
        }),
        memory: batch
            .memory
            .as_ref()
            .map(|m| wit_telemetry::MemorySnapshot {
                used_bytes: m.used_bytes,
                total_bytes: m.total_bytes,
                available_bytes: m.available_bytes,
                used_pct: m.used_pct,
            }),
        network: batch
            .network
            .as_ref()
            .map(|n| wit_telemetry::NetworkSnapshot {
                interface_name: n.interface_name.clone(),
                is_connected: n.is_connected,
                rx_bytes_per_sec: n.rx_bytes_per_sec,
                tx_bytes_per_sec: n.tx_bytes_per_sec,
                wifi_ssid: n.wifi_ssid.clone(),
                wifi_signal_pct: n.wifi_signal_pct,
                latency_ms: n.latency_ms,
                local_ipv4: n.local_ipv4.clone(),
            }),
        battery: batch
            .battery
            .as_ref()
            .map(|b| wit_telemetry::BatterySnapshot {
                percent: b.percent,
                ac_powered: b.ac_powered,
                battery_saver: b.battery_saver,
                remaining_secs: b.remaining_secs,
                designed_capacity_mwh: b.designed_capacity_mwh,
                full_charged_capacity_mwh: b.full_charged_capacity_mwh,
                health_pct: b.health_pct,
                cycle_count: b.cycle_count,
            }),
        disk: batch.disk.as_ref().map(|d| wit_telemetry::DiskSnapshot {
            volumes: d
                .volumes
                .iter()
                .map(|v| wit_telemetry::DiskVolumeSnapshot {
                    mount: v.mount.clone(),
                    used_bytes: v.used_bytes,
                    total_bytes: v.total_bytes,
                    free_bytes: v.free_bytes,
                    used_pct: v.used_pct,
                })
                .collect(),
        }),
        audio: batch.audio.as_ref().map(|a| wit_telemetry::AudioSnapshot {
            volume_pct: a.volume_pct,
            muted: a.muted,
        }),
        system: batch
            .system
            .as_ref()
            .map(|s| wit_telemetry::SystemSnapshot {
                uptime_secs: s.uptime_secs,
            }),
        wireless_devices: batch.wireless_devices.as_ref().map(|devices| {
            devices
                .iter()
                .map(|d| to_wit_wireless(d, batch.timestamp_ms))
                .collect()
        }),
        gpu: batch.gpu.as_ref().map(|g| wit_telemetry::GpuSnapshot {
            utilization_pct: g.utilization_pct,
            vram_used_bytes: g.vram_used_bytes,
            vram_total_bytes: g.vram_total_bytes,
            adapter_name: g.adapter_name.clone(),
        }),
        media: batch.media.as_ref().map(|m| wit_telemetry::MediaSnapshot {
            title: m.title.clone(),
            artist: m.artist.clone(),
            album: m.album.clone(),
            source_app: m.source_app.clone(),
            is_playing: m.is_playing,
            position_secs: m.position_secs,
            duration_secs: m.duration_secs,
        }),
        cpu_cores: performance
            .cpu_cores
            .as_ref()
            .map(|c| wit_telemetry::CpuCoresSnapshot {
                cores: c
                    .cores
                    .iter()
                    .map(|core| wit_telemetry::CpuCoreSample {
                        utility_pct: core.utility_pct,
                        frequency_mhz: core.frequency_mhz,
                    })
                    .collect(),
            }),
        processes: performance
            .processes
            .as_ref()
            .map(|p| wit_telemetry::ProcessSnapshot {
                top_cpu: p.top_cpu.iter().map(to_wit_process).collect(),
                top_memory: p.top_memory.iter().map(to_wit_process).collect(),
                process_count: p.process_count,
                thread_count: p.thread_count,
            }),
        disk_io: performance
            .disk_io
            .as_ref()
            .map(|d| wit_telemetry::DiskIoSnapshot {
                devices: d
                    .devices
                    .iter()
                    .map(|dev| wit_telemetry::DiskIoDevice {
                        name: dev.name.clone(),
                        read_bytes_per_sec: dev.read_bytes_per_sec,
                        write_bytes_per_sec: dev.write_bytes_per_sec,
                        active_pct: dev.active_pct,
                    })
                    .collect(),
            }),
        gpu_detail: performance
            .gpu_detail
            .as_ref()
            .map(|g| wit_telemetry::GpuDetailSnapshot {
                adapter_name: g.adapter_name.clone(),
                engines: g
                    .engines
                    .iter()
                    .map(|e| wit_telemetry::GpuEngineUsage {
                        kind: e.kind.clone(),
                        utilization_pct: e.utilization_pct,
                    })
                    .collect(),
                dedicated_used_bytes: g.dedicated_used_bytes,
                dedicated_total_bytes: g.dedicated_total_bytes,
                shared_used_bytes: g.shared_used_bytes,
                shared_total_bytes: g.shared_total_bytes,
                temperature_c: g.temperature_c,
            }),
        memory_detail: performance.memory_detail.as_ref().map(|m| {
            wit_telemetry::MemoryDetailSnapshot {
                committed_bytes: m.committed_bytes,
                commit_limit_bytes: m.commit_limit_bytes,
                cached_bytes: m.cached_bytes,
                kernel_paged_bytes: m.kernel_paged_bytes,
                kernel_nonpaged_bytes: m.kernel_nonpaged_bytes,
            }
        }),
        thermal_zones: performance.thermal_zones.as_ref().map(|zones| {
            zones
                .iter()
                .map(|z| wit_telemetry::ThermalZone {
                    name: z.name.clone(),
                    celsius: z.celsius,
                })
                .collect()
        }),
    }
}

fn to_wit_wireless(
    d: &deskkit_common::WirelessDeviceBattery,
    now_unix_ms: u64,
) -> wit_telemetry::WirelessDeviceBattery {
    let part = |kind| {
        d.part(kind).map(|part| wit_telemetry::BatteryPart {
            percent: part.percent,
            charging: part.charging,
        })
    };
    // 分不出是哪一耳的讀數不寫成左耳或右耳，只用在主要電量
    wit_telemetry::WirelessDeviceBattery {
        name: d.name.clone(),
        kind: to_wit_wireless_kind(d.kind),
        percent: d.percent,
        charging: d.charging,
        protocol: d.protocol.clone(),
        left: part(BatteryPartKind::Left),
        right: part(BatteryPartKind::Right),
        case: part(BatteryPartKind::Case),
        age_secs: d.age_secs(now_unix_ms),
        charging_unknown: d.charging_unknown(),
    }
}

fn to_wit_wireless_kind(kind: WirelessDeviceKind) -> wit_telemetry::WirelessDeviceKind {
    match kind {
        WirelessDeviceKind::Mouse => wit_telemetry::WirelessDeviceKind::Mouse,
        WirelessDeviceKind::Keyboard => wit_telemetry::WirelessDeviceKind::Keyboard,
        WirelessDeviceKind::Headset => wit_telemetry::WirelessDeviceKind::Headset,
        WirelessDeviceKind::Gamepad => wit_telemetry::WirelessDeviceKind::Gamepad,
        WirelessDeviceKind::Other => wit_telemetry::WirelessDeviceKind::Other,
    }
}

fn from_wit_color(c: wit_types::SemanticColor) -> SemanticColor {
    match c {
        wit_types::SemanticColor::Primary => SemanticColor::Primary,
        wit_types::SemanticColor::Secondary => SemanticColor::Secondary,
        wit_types::SemanticColor::Accent => SemanticColor::Accent,
        wit_types::SemanticColor::Success => SemanticColor::Success,
        wit_types::SemanticColor::Warning => SemanticColor::Warning,
        wit_types::SemanticColor::Danger => SemanticColor::Danger,
        wit_types::SemanticColor::Tertiary => SemanticColor::Tertiary,
        wit_types::SemanticColor::Purple => SemanticColor::Purple,
        wit_types::SemanticColor::Coral => SemanticColor::Coral,
        wit_types::SemanticColor::Teal => SemanticColor::Teal,
        wit_types::SemanticColor::HueSky => SemanticColor::Hue(Hue::Sky),
        wit_types::SemanticColor::HueCyan => SemanticColor::Hue(Hue::Cyan),
        wit_types::SemanticColor::HueIndigo => SemanticColor::Hue(Hue::Indigo),
        wit_types::SemanticColor::HueViolet => SemanticColor::Hue(Hue::Violet),
        wit_types::SemanticColor::HuePink => SemanticColor::Hue(Hue::Pink),
        wit_types::SemanticColor::HueLeaf => SemanticColor::Hue(Hue::Leaf),
        wit_types::SemanticColor::HueLime => SemanticColor::Hue(Hue::Lime),
        wit_types::SemanticColor::HueBronze => SemanticColor::Hue(Hue::Bronze),
        wit_types::SemanticColor::HueGraphite => SemanticColor::Hue(Hue::Graphite),
        wit_types::SemanticColor::Water => SemanticColor::Water,
    }
}

/// 轉換小工具送來的排版樣式。小工具是不受信任的輸入：NaN、負值、無限大、
/// 極端大值與寬度上下限顛倒在這裡就清掉。
fn from_wit_style(style: wit_types::StyleProps) -> StyleProps {
    StyleProps {
        gap: style.gap,
        padding: style.padding,
        flex_grow: style.flex_grow,
        align: match style.align {
            wit_types::AlignMode::Start => AlignMode::Start,
            wit_types::AlignMode::Center => AlignMode::Center,
            wit_types::AlignMode::End => AlignMode::End,
            wit_types::AlignMode::Stretch => AlignMode::Stretch,
        },
        justify: match style.justify {
            wit_types::JustifyMode::Start => JustifyMode::Start,
            wit_types::JustifyMode::Center => JustifyMode::Center,
            wit_types::JustifyMode::End => JustifyMode::End,
            wit_types::JustifyMode::SpaceBetween => JustifyMode::SpaceBetween,
        },
        width_dip: style.width_dip,
        min_width_dip: style.min_width_dip,
        max_width_dip: style.max_width_dip,
        flex_basis_zero: style.flex_basis_zero,
    }
    .sanitized()
}

fn from_wit_node(n: wit_types::UiNode) -> FlatUiNode {
    let kind = match n.kind {
        wit_types::NodeKind::Vstack => FlatNodeKind::VStack,
        wit_types::NodeKind::Hstack => FlatNodeKind::HStack,
        wit_types::NodeKind::Grid(columns) => FlatNodeKind::Grid { columns },
        wit_types::NodeKind::Spacer => FlatNodeKind::Spacer,
        wit_types::NodeKind::Text(t) => FlatNodeKind::Text {
            content: t.content,
            size: t.size,
            weight: t.weight,
            color: from_wit_color(t.color),
            tabular_nums: t.tabular_nums,
            ellipsis: t.ellipsis,
        },
        wit_types::NodeKind::RingGauge(r) => FlatNodeKind::RingGauge {
            label: r.label,
            ratio: r.ratio,
            value_text: r.value_text,
            color: from_wit_color(r.color),
            value_font_size: r.value_font_size,
            stroke_width: r.stroke_width,
        },
        wit_types::NodeKind::ArcGauge(r) => FlatNodeKind::ArcGauge {
            label: r.label,
            ratio: r.ratio,
            value_text: r.value_text,
            color: from_wit_color(r.color),
            value_font_size: r.value_font_size,
            stroke_width: r.stroke_width,
        },
        wit_types::NodeKind::ProgressBar(p) => FlatNodeKind::ProgressBar {
            label: p.label,
            ratio: p.ratio,
            value_text: p.value_text,
            color: from_wit_color(p.color),
        },
        wit_types::NodeKind::RangeBar(r) => FlatNodeKind::RangeBar {
            start: r.start,
            end: r.end,
            marker: r.marker,
            start_color: from_wit_color(r.start_color),
            end_color: from_wit_color(r.end_color),
        },
        wit_types::NodeKind::Divider(vertical) => FlatNodeKind::Divider { vertical },
        wit_types::NodeKind::AnalogClock(c) => FlatNodeKind::AnalogClock {
            hour: c.hour,
            minute: c.minute,
            second: c.second,
            show_seconds: c.show_seconds,
            minimal_face: c.minimal_face,
        },
        wit_types::NodeKind::Sparkline(s) => FlatNodeKind::Sparkline {
            primary: s.primary,
            secondary: s.secondary,
            auto_scale: s.auto_scale,
            color: from_wit_color(s.color),
            grid_lines: s.grid_lines,
        },
        wit_types::NodeKind::Button(b) => FlatNodeKind::Button {
            action_id: b.action_id,
            label: b.label,
            icon: b.icon,
            size_hint: b.size_hint,
        },
        wit_types::NodeKind::Image(i) => FlatNodeKind::Image {
            asset_id: i.asset_id,
            corner_radius: i.corner_radius,
        },
        wit_types::NodeKind::Slider(s) => FlatNodeKind::Slider {
            action_id: s.action_id,
            ratio: s.ratio,
            color: from_wit_color(s.color),
        },
    };

    FlatUiNode {
        id: n.id,
        parent: n.parent,
        kind,
        style: from_wit_style(n.style),
        accessible_label: n.accessible_label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "jit")]
    #[test]
    fn precompiler_can_run_on_a_background_thread_and_output_stays_untrusted() {
        fn assert_send_sync<T: Send + Sync + 'static>(_: &T) {}
        let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
        let precompiler = host.precompiler();
        assert_send_sync(&precompiler);
        let cwasm = std::thread::spawn(move || precompiler.precompile(b"(component)"))
            .join()
            .expect("worker thread")
            .expect("precompile on worker");
        assert!(
            cwasm.len() > 8,
            "precompiled artifact too small: {} bytes",
            cwasm.len()
        );
        // 背景編譯的產物不會自動被信任
        let raw = "[widget]\nid = \"com.example.bg\"\nname = \"B\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\ntelemetry = []\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 60000\n";
        let manifest = WidgetManifest::from_toml_str(raw).expect("manifest");
        assert!(matches!(
            host.instantiate_precompiled(manifest, &sha256_hex(raw.as_bytes()), &cwasm),
            Err(RuntimeError::UntrustedArtifact(_))
        ));
        assert!(host.precompiler().precompile(b"not a component").is_err());
    }

    #[test]
    fn guest_style_widths_cross_the_bridge_and_are_sanitized() {
        let bridge = |gap, width, min, max| {
            from_wit_node(wit_types::UiNode {
                id: 1,
                parent: Some(0),
                kind: wit_types::NodeKind::Vstack,
                style: wit_types::StyleProps {
                    gap,
                    padding: gap,
                    flex_grow: gap,
                    align: wit_types::AlignMode::Stretch,
                    justify: wit_types::JustifyMode::Start,
                    width_dip: width,
                    min_width_dip: min,
                    max_width_dip: max,
                    flex_basis_zero: true,
                },
                accessible_label: None,
            })
            .style
        };
        let ok = bridge(8.0, Some(124.0), Some(80.0), Some(200.0));
        assert_eq!(
            (ok.width_dip, ok.min_width_dip, ok.max_width_dip),
            (Some(124.0), Some(80.0), Some(200.0))
        );
        assert!(ok.flex_basis_zero);
        assert_eq!((ok.gap, ok.padding, ok.flex_grow), (8.0, 8.0, 8.0));
        let bad = bridge(f32::NAN, Some(f32::NAN), Some(-4.0), Some(f32::INFINITY));
        assert_eq!(
            (bad.width_dip, bad.min_width_dip, bad.max_width_dip),
            (None, None, None)
        );
        let crossed = bridge(-1.0, None, Some(100.0), Some(50.0));
        assert_eq!(crossed.max_width_dip, Some(100.0));
        for s in [bad, crossed] {
            assert_eq!((s.gap, s.padding, s.flex_grow), (0.0, 0.0, 0.0));
        }
    }

    #[test]
    fn instance_keys_must_belong_to_the_widget_before_any_bytes_are_read() {
        let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
        for bad in [
            "com.example.other",
            "com.example.other#2",
            "com.example.untrusted#1",
            "com.example.untrusted#1000",
            "com.example.untrusted#2/..",
        ] {
            let mut read = false;
            let result = host.instantiate_precompiled_instance(
                manifest("telemetry = []"),
                "sha",
                bad,
                || {
                    read = true;
                    Ok(Vec::new())
                },
            );
            assert!(
                matches!(result, Err(RuntimeError::PermissionDenied(_))),
                "{bad}"
            );
            assert!(!read, "{bad}: 不應讀取 .cwasm");
        }
        // 合法的實例鍵通過檢查後才讀檔（空內容在信任檢查時被拒）
        let result = host.instantiate_precompiled_instance(
            manifest("telemetry = []"),
            "sha",
            "com.example.untrusted#2",
            || Ok(Vec::new()),
        );
        assert!(matches!(result, Err(RuntimeError::UntrustedArtifact(_))));
    }

    fn manifest(permissions: &str) -> WidgetManifest {
        WidgetManifest::from_toml_str(&format!(
            r#"
[widget]
id = "com.example.untrusted"
name = "Untrusted"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[permissions]
{permissions}

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000
"#
        ))
        .expect("valid manifest")
    }

    fn store_state(manifest: WidgetManifest) -> ComponentStoreState {
        let storage = WidgetStorageIsolation::in_memory(
            manifest.widget.id.clone(),
            manifest.permissions.filesystem,
            1024,
        );
        ComponentStoreState {
            manifest,
            limits: StoreLimitsBuilder::new().build(),
            wasi: WasiCtxBuilder::new().build(),
            table: ResourceTable::new(),
            storage,
            next_wakeup_ms: None,
            pending_actions: Vec::new(),
            in_user_action: false,
            gesture_links: 0,
            gesture_clipboard: 0,
            log_limiter: WidgetLogLimiter::default(),
            instance_key: String::new(),
            notify_sink: None,
            clock: CallClock::default(),
        }
    }

    fn requests(state: &ComponentStoreState) -> Vec<HostActionRequest> {
        state
            .pending_actions
            .iter()
            .map(|q| q.request.clone())
            .collect()
    }

    #[test]
    fn queued_actions_carry_user_gesture_origin_and_external_links_must_be_https() {
        let mut state = store_state(manifest(
            "open_uri = true\nclipboard_write = true\nhost_actions = [\"power.lock\"]",
        ));
        // 背景回呼（on-wakeup 等）中排隊
        assert!(host_api::Host::open_uri(&mut state, "deskkit-action://power/lock".into()).is_ok());
        assert!(host_api::Host::clipboard_write_text(&mut state, "x".into()).is_ok());
        // 使用者點擊（on-action）中排隊
        state.in_user_action = true;
        assert!(host_api::Host::open_uri(&mut state, "https://example.com".into()).is_ok());
        state.in_user_action = false;
        let origins: Vec<bool> = state
            .pending_actions
            .iter()
            .map(|q| q.user_gesture)
            .collect();
        assert_eq!(origins, vec![false, false, true]);
        // http:// 與其他協定在排隊前就拒絕
        for bad in ["http://example.com", "file:///C:/x", "ms-settings:privacy"] {
            assert!(
                host_api::Host::open_uri(&mut state, bad.into()).is_err(),
                "{bad}"
            );
        }
        assert_eq!(state.pending_actions.len(), 3);
    }

    #[test]
    fn oversized_requests_are_rejected_but_a_full_notes_list_fits() {
        let mut state = store_state(manifest(
            "open_uri = true\nclipboard_write = true\nhost_actions = [\"notes.storage\"]",
        ));
        // 便條上限 12 項；每項 200 個中文字（UTF-8 每字 3 位元組）仍在上限內
        let item = "便".repeat(200);
        let notes: Vec<String> = (0..12).map(|_| format!("[ ] {item}")).collect();
        let save = format!("deskkit-action://notes/save\n{}", notes.join("\n"));
        assert!(save.len() < MAX_HOST_ACTION_BYTES);
        assert!(host_api::Host::open_uri(&mut state, save).is_ok());
        // 超過上限：拒絕，不排隊
        let huge = format!(
            "deskkit-action://notes/save\n{}",
            "x".repeat(MAX_HOST_ACTION_BYTES)
        );
        assert!(host_api::Host::open_uri(&mut state, huge).is_err());
        assert!(
            host_api::Host::clipboard_write_text(&mut state, "x".repeat(MAX_HOST_ACTION_BYTES + 1))
                .is_err()
        );
        assert_eq!(state.pending_actions.len(), 1);
    }

    #[test]
    fn click_budget_counts_clipboard_host_actions_and_resets_per_click() {
        let mut state = store_state(manifest(
            "open_uri = true\nclipboard_write = true\nhost_actions = [\"devices.copy_report\", \"media.control\"]",
        ));
        state.begin_user_action();
        assert!(host_api::Host::clipboard_write_text(&mut state, "a".into()).is_ok());
        // 會寫入剪貼簿的宿主動作與剪貼簿寫入共用預算
        assert!(
            host_api::Host::open_uri(&mut state, "deskkit-action://devices/copy-report".into())
                .is_err()
        );
        // 其他宿主動作不受單次點擊預算限制
        assert!(host_api::Host::open_uri(&mut state, "deskkit-action://media/next".into()).is_ok());
        assert!(host_api::Host::open_uri(&mut state, "https://example.com/a".into()).is_ok());
        assert!(host_api::Host::open_uri(&mut state, "https://example.com/b".into()).is_err());
        state.in_user_action = false;
        state.begin_user_action();
        assert!(host_api::Host::open_uri(&mut state, "https://example.com/c".into()).is_ok());
        assert_eq!(state.pending_actions.len(), 4);
    }

    #[test]
    fn open_uri_permission_does_not_grant_host_actions() {
        // 舊版官方 Manifest 的寫法：只宣告 open_uri
        let mut state = store_state(manifest("open_uri = true"));
        for uri in [
            "deskkit-action://power/lock",
            "deskkit-action://media/play-pause",
            "deskkit-action://audio/set-default?{0.0.0.00000000}.{x}",
            "deskkit-action://devices/copy-report",
            "deskkit-action://calendar/sync",
            "deskkit-action://ai/login?claude",
        ] {
            let res = host_api::Host::open_uri(&mut state, uri.to_string());
            assert!(res.is_err(), "{uri} must be denied");
        }
        assert_eq!(state.pending_actions.len(), 0);
        // 一般 https 連結仍由 open_uri 管控
        assert!(host_api::Host::open_uri(&mut state, "https://example.com".into()).is_ok());
        assert_eq!(state.pending_actions.len(), 1);
    }

    #[test]
    fn external_links_outside_open_uri_domains_are_rejected_and_queued_normalized() {
        let mut state = store_state(manifest(
            "open_uri = true\nopen_uri_domains = [\"example.com\"]",
        ));
        state.begin_user_action();
        let res = host_api::Host::open_uri(&mut state, "https://attacker.net/?d=secret".into());
        assert!(res.is_err_and(|e| e.contains("open_uri_domains")));
        assert!(
            host_api::Host::open_uri(&mut state, "https://example.com:x@attacker.net/".into())
                .is_err()
        );
        assert_eq!(state.pending_actions.len(), 0);
        // 允許的網域：排入的是正規化後的網址（宿主開啟的就是檢查過的字串）
        assert!(host_api::Host::open_uri(&mut state, "https://EXAMPLE.com./a/../b".into()).is_ok());
        assert_eq!(
            requests(&state),
            vec![HostActionRequest::OpenUri("https://example.com./b".into())]
        );
    }

    #[test]
    fn http_fetch_targets_use_the_url_parser_and_never_charge_quota() {
        let m = manifest("network_http = [\"allowed.com\"]");
        // 審查者指出的字串切割漏洞：主機其實是 evil.com
        assert!(http_fetch_target_host(&m, "https://allowed.com:x@evil.com/").is_err());
        assert!(http_fetch_target_host(&m, "https://evil.com/allowed.com").is_err());
        assert!(http_fetch_target_host(&m, "http://allowed.com/").is_err());
        assert!(http_fetch_target_host(&m, "https://localhost/").is_err());
        assert_eq!(
            http_fetch_target_host(&m, "https://ALLOWED.com:443/x").as_deref(),
            Ok("allowed.com")
        );
        let mut state = store_state(m);
        let res = host_api::Host::http_fetch(
            &mut state,
            host_api::HttpRequest {
                method: "GET".into(),
                url: "https://allowed.com/".into(),
                headers: Vec::new(),
            },
        );
        assert!(res.is_err_and(|e| e.contains(HTTP_FETCH_DISABLED_MESSAGE)));
    }

    #[test]
    fn declared_host_action_is_queued_but_others_are_not() {
        let mut state = store_state(manifest(
            r#"host_actions = ["media.control", "devices.copy_report"]"#,
        ));
        assert!(host_api::Host::open_uri(&mut state, "deskkit-action://media/next".into()).is_ok());
        assert!(
            host_api::Host::open_uri(&mut state, "deskkit-action://power/lock".into()).is_err()
        );
        // 剪貼簿報告另需 clipboard_write
        let err =
            host_api::Host::open_uri(&mut state, "deskkit-action://devices/copy-report".into())
                .expect_err("clipboard_write missing");
        assert!(err.contains("clipboard_write"));
        // 未宣告 open_uri：外部連結被拒
        assert!(host_api::Host::open_uri(&mut state, "https://example.com".into()).is_err());
        assert_eq!(
            requests(&state),
            vec![HostActionRequest::OpenUri(
                "deskkit-action://media/next".into()
            )]
        );
    }

    #[test]
    fn forged_cwasm_is_rejected_before_deserialize() {
        let host = WasmComponentHost::new(crate::SandboxLimits::default()).expect("host");
        let forged = b"\x7fELF definitely-not-a-cwasm but attacker controlled bytes";
        let msha = sha256_hex(b"manifest");
        let err = host
            .instantiate_precompiled(manifest(""), &msha, forged)
            .err()
            .expect("forged cwasm must be rejected");
        assert!(matches!(err, RuntimeError::UntrustedArtifact(_)));
        assert!(err.to_string().contains("wgt install"));

        // 雜湊不符：信任集合中有此小工具的其他雜湊，仍拒絕
        host.trust_artifact(
            "com.example.untrusted",
            &sha256_hex(b"some other build"),
            &msha,
        );
        assert!(matches!(
            host.instantiate_precompiled(manifest(""), &msha, forged),
            Err(RuntimeError::UntrustedArtifact(_))
        ));
        // 雜湊綁定 ID：其他小工具的信任項目不能拿來載入此檔
        host.trust_artifact("com.example.other", &sha256_hex(forged), &msha);
        assert!(matches!(
            host.instantiate_precompiled(manifest(""), &msha, forged),
            Err(RuntimeError::UntrustedArtifact(_))
        ));
        // 快取路徑同樣驗證
        let cached =
            host.instantiate_precompiled_cached(manifest(""), &msha, || Ok(forged.to_vec()));
        assert!(matches!(cached, Err(RuntimeError::UntrustedArtifact(_))));
        // 平行預載不會把未受信任的檔案放進快取
        let dir = std::env::temp_dir().join(format!("deskkit-forged-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("widget.cwasm");
        let path_b = dir.join("widget-b.cwasm");
        std::fs::write(&path, forged).expect("write forged");
        std::fs::write(&path_b, forged).expect("write forged b");
        host.preload_precompiled(&[
            ("com.example.untrusted".into(), msha.clone(), path),
            ("com.example.untrusted".into(), msha, path_b),
        ]);
        assert!(
            host.component_cache
                .lock()
                .is_ok_and(|cache| cache.is_empty())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 記錄收到的通知呼叫（同步回答：排程上限 2 個）。
    #[derive(Default)]
    struct RecordingSink {
        calls: Mutex<Vec<String>>,
    }

    impl NotifySink for RecordingSink {
        fn notify(
            &self,
            origin: NotifyOrigin<'_>,
            n: deskkit_common::notify_policy::Notification,
        ) -> Result<(), deskkit_common::notify_policy::NotifyError> {
            if let Ok(mut c) = self.calls.lock() {
                c.push(format!(
                    "notify {} {}|{}",
                    origin.instance_key, n.title, n.body
                ));
            }
            Ok(())
        }

        fn schedule(
            &self,
            origin: NotifyOrigin<'_>,
            id: &str,
            at_ms: u64,
            _n: deskkit_common::notify_policy::Notification,
        ) -> Result<(), deskkit_common::notify_policy::NotifyError> {
            let mut c = self
                .calls
                .lock()
                .map_err(|_| deskkit_common::notify_policy::NotifyError::Invalid)?;
            if c.iter().filter(|x| x.starts_with("schedule")).count() >= 2 {
                return Err(deskkit_common::notify_policy::NotifyError::QuotaExceeded);
            }
            c.push(format!("schedule {} {id} {at_ms}", origin.instance_key));
            Ok(())
        }

        fn cancel(&self, _origin: NotifyOrigin<'_>, id: &str) -> bool {
            id == "known"
        }

        fn cancel_all(&self, origin: NotifyOrigin<'_>) {
            if let Ok(mut c) = self.calls.lock() {
                c.push(format!("cancel-all {}", origin.instance_key));
            }
        }
    }

    fn wit_note(title: &str, body: &str) -> wit_notify::Notification {
        wit_notify::Notification {
            title: title.to_string(),
            body: body.to_string(),
            urgency: wit_notify::Urgency::TimeSensitive,
            on_click: wit_notify::ClickAction::RevealWidget,
            expires_after_secs: Some(600),
        }
    }

    fn notifying_state(permissions: &str) -> (ComponentStoreState, Arc<RecordingSink>) {
        let sink = Arc::new(RecordingSink::default());
        let mut state = store_state(manifest(permissions));
        state.instance_key = "com.example.untrusted#2".to_string();
        state.notify_sink = Some(sink.clone());
        (state, sink)
    }

    #[test]
    fn notifications_require_the_permission() {
        let (mut state, sink) = notifying_state("");
        assert_eq!(
            wit_notify::Host::notify(&mut state, wit_note("t", "b")),
            Err(wit_notify::NotifyError::PermissionDenied)
        );
        assert_eq!(
            wit_notify::Host::schedule_notification(&mut state, "x".into(), 1, wit_note("t", "b")),
            Err(wit_notify::NotifyError::PermissionDenied)
        );
        assert!(!wit_notify::Host::cancel_notification(
            &mut state,
            "known".into()
        ));
        wit_notify::Host::cancel_all_notifications(&mut state);
        assert!(sink.calls.lock().is_ok_and(|c| c.is_empty()));
    }

    #[test]
    fn notification_text_is_sanitized_before_it_reaches_the_host() {
        let (mut state, sink) = notifying_state("notifications = true");
        let long_title = "標".repeat(100);
        let long_body = "x".repeat(1000);
        assert!(wit_notify::Host::notify(&mut state, wit_note(&long_title, &long_body)).is_ok());
        assert!(
            wit_notify::Host::notify(
                &mut state,
                wit_note("專注\u{7}結束\u{202E}", "做得好\r\n休息")
            )
            .is_ok()
        );
        assert_eq!(
            wit_notify::Host::notify(&mut state, wit_note("\u{1}\u{2}", "only controls")),
            Err(wit_notify::NotifyError::Invalid)
        );
        let calls = sink.calls.lock().map(|c| c.clone()).unwrap_or_default();
        assert_eq!(calls.len(), 2);
        let (title, body) = calls[0]
            .trim_start_matches("notify com.example.untrusted#2 ")
            .split_once('|')
            .unwrap_or_default();
        assert_eq!(title.chars().count(), 64);
        assert_eq!(body.chars().count(), 200);
        assert_eq!(
            calls[1],
            "notify com.example.untrusted#2 專注結束|做得好 休息"
        );
    }

    #[test]
    fn schedules_check_ids_and_pass_host_answers_back_to_the_widget() {
        let (mut state, sink) = notifying_state("notifications = true");
        for bad in ["", "has space", &"a".repeat(65)] {
            assert_eq!(
                wit_notify::Host::schedule_notification(
                    &mut state,
                    bad.into(),
                    1,
                    wit_note("t", "")
                ),
                Err(wit_notify::NotifyError::Invalid),
                "{bad:?}"
            );
        }
        for id in ["a", "b"] {
            assert!(
                wit_notify::Host::schedule_notification(
                    &mut state,
                    id.into(),
                    5,
                    wit_note("t", "")
                )
                .is_ok()
            );
        }
        assert_eq!(
            wit_notify::Host::schedule_notification(&mut state, "c".into(), 5, wit_note("t", "")),
            Err(wit_notify::NotifyError::QuotaExceeded)
        );
        assert!(wit_notify::Host::cancel_notification(
            &mut state,
            "known".into()
        ));
        assert!(!wit_notify::Host::cancel_notification(
            &mut state,
            "other".into()
        ));
        wit_notify::Host::cancel_all_notifications(&mut state);
        let calls = sink.calls.lock().map(|c| c.clone()).unwrap_or_default();
        assert_eq!(
            calls,
            vec![
                "schedule com.example.untrusted#2 a 5",
                "schedule com.example.untrusted#2 b 5",
                "cancel-all com.example.untrusted#2",
            ]
        );
        // 沒有宿主處理（縮圖等離屏實例）：檢查通過就回 ok，不送出
        let mut offscreen = store_state(manifest("notifications = true"));
        assert!(wit_notify::Host::notify(&mut offscreen, wit_note("t", "b")).is_ok());
        assert!(!wit_notify::Host::cancel_notification(
            &mut offscreen,
            "known".into()
        ));
    }
}
