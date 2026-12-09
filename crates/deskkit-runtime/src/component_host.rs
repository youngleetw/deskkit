//! 真正的 WASM Component Model (`wit/widget.wit` v0.2) 沙盒執行期與 AOT (`.cwasm`) 零 JIT 載入器。
//!
//! 雙重時間防護（Fuel + Epoch Interruption）、8 MiB 記憶體硬上限與 `memory_reservation` 調校、
//! 零權限 WASI p2 沙盒、以及 Manifest 強制權限遮罩。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use deskkit_common::{
    AlignMode, FlatNodeKind, FlatUiNode, JustifyMode, MaskedTelemetryBatch, SemanticColor,
    StyleProps, ThemeMode, WidgetManifest, WidgetSize, WirelessDeviceKind,
};
use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap};
use wasmtime_wasi::{ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::{ExecutionMetrics, RuntimeError, SandboxLimits, WidgetCircuitBreaker};

#[allow(missing_docs, clippy::all, clippy::pedantic)]
mod wit_host {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "widget",
    });
}

use wit_host::deskkit::widget::{host_api, telemetry as wit_telemetry, types as wit_types};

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
    /// 開啟外部 URI 或宿主內建安全動作（需 `open_uri = true`）
    OpenUri(String),
}

/// 單一小工具的隔離宿主狀態（含零權限 WASI、受限 KV 與權限白名單）。
struct ComponentStoreState {
    manifest: WidgetManifest,
    limits: StoreLimits,
    wasi: WasiCtx,
    table: ResourceTable,
    kv: HashMap<String, String>,
    kv_bytes: usize,
    max_kv_bytes: usize,
    next_wakeup_ms: Option<u64>,
    pending_actions: Vec<HostActionRequest>,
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
impl wit_telemetry::Host for ComponentStoreState {}

impl host_api::Host for ComponentStoreState {
    fn kv_get(&mut self, key: String) -> Option<String> {
        self.kv.get(&key).cloned()
    }

    fn kv_set(&mut self, key: String, value: String) -> Result<(), String> {
        let prev_size = self.kv.get(&key).map_or(0, |old| key.len() + old.len());
        let next_size = key.len() + value.len();
        let projected = self
            .kv_bytes
            .saturating_sub(prev_size)
            .saturating_add(next_size);
        if projected > self.max_kv_bytes {
            return Err(format!(
                "KV quota exceeded ({projected} > {} bytes)",
                self.max_kv_bytes
            ));
        }
        self.kv_bytes = projected;
        self.kv.insert(key, value);
        Ok(())
    }

    fn request_wakeup(&mut self, at_ms: u64) -> Result<(), String> {
        self.next_wakeup_ms = Some(at_ms);
        Ok(())
    }

    fn http_fetch(&mut self, req: host_api::HttpRequest) -> Result<host_api::HttpResponse, String> {
        let host = extract_domain(&req.url).ok_or_else(|| "invalid URL".to_string())?;
        let allowed = self
            .manifest
            .permissions
            .network_http
            .iter()
            .any(|d| d.eq_ignore_ascii_case(host));
        if !allowed {
            return Err(format!(
                "network_http permission denied for domain '{host}'"
            ));
        }
        Err("http_fetch proxy not enabled in Phase 0".to_string())
    }

    fn clipboard_write_text(&mut self, text: String) -> Result<(), String> {
        if !self.manifest.permissions.clipboard_write {
            return Err("clipboard_write permission denied".to_string());
        }
        if self.pending_actions.len() < 8 {
            self.pending_actions
                .push(HostActionRequest::ClipboardWrite(text));
        }
        Ok(())
    }

    fn open_uri(&mut self, uri: String) -> Result<(), String> {
        if !self.manifest.permissions.open_uri {
            return Err("open_uri permission denied".to_string());
        }
        if self.pending_actions.len() < 8 {
            self.pending_actions.push(HostActionRequest::OpenUri(uri));
        }
        Ok(())
    }

    fn locale(&mut self) -> String {
        "zh-TW".to_string()
    }

    fn i18n_get(&mut self, key: String) -> Option<String> {
        Some(key)
    }

    fn log_info(&mut self, message: String) {
        tracing::info!(widget_id = %self.manifest.widget.id, "{message}");
    }

    fn log_warn(&mut self, message: String) {
        tracing::warn!(widget_id = %self.manifest.widget.id, "{message}");
    }
}

fn extract_domain(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host_port = rest.split('/').next()?;
    let host = host_port.split(':').next()?;
    (!host.is_empty()).then_some(host)
}

/// 共享 WASM Component Model 宿主引擎（支援 AOT `.cwasm` 零 JIT 毫秒載入、共享元件快取與 Fuel/Epoch 雙重保護）。
pub struct WasmComponentHost {
    engine: Engine,
    linker: Linker<ComponentStoreState>,
    limits: SandboxLimits,
    component_cache: Mutex<HashMap<String, Component>>,
    epoch_stop: Arc<AtomicBool>,
    epoch_thread: Option<JoinHandle<()>>,
}

impl WasmComponentHost {
    /// 建立共享 WASM Component 沙盒宿主引擎並啟動低喚醒頻率 Epoch 牆鐘監控執行緒。
    ///
    /// # Errors
    /// `wasmtime` 引擎或 Host Linker 初始化失敗時回傳 [`RuntimeError::WasmEngine`]。
    pub fn new(limits: SandboxLimits) -> Result<Self, RuntimeError> {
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

        let engine = Engine::new(&config).map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
        let mut linker: Linker<ComponentStoreState> = Linker::new(&engine);

        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
        wit_host::Widget::add_to_linker::<_, wasmtime::component::HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;

        // 每 100ms 遞增一次 Epoch（僅 10Hz，幾乎 0.00% CPU；Fuel 已於 <0.5ms 攔截無窮迴圈，Epoch 負責牆鐘保底）
        let epoch_stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&epoch_stop);
        let engine_for_epoch = engine.clone();
        let epoch_thread = thread::Builder::new()
            .name("deskkit-wasm-epoch".to_string())
            .spawn(move || {
                while !stop_flag.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(100));
                    engine_for_epoch.increment_epoch();
                }
            })
            .ok();

        Ok(Self {
            engine,
            linker,
            limits,
            component_cache: Mutex::new(HashMap::new()),
            epoch_stop,
            epoch_thread,
        })
    }

    /// 將標準 `wasm32-wasip2` Component `.wasm` 預編譯為本機 AOT `.cwasm` 二進位（供 `wgt pack` 與安裝快取使用）。
    ///
    /// # Errors
    /// WASM Component 格式無效或 AOT 預編譯失敗時回傳 [`RuntimeError::WasmEngine`]。
    #[cfg(feature = "jit")]
    pub fn precompile_component(&self, wasm_bytes: &[u8]) -> Result<Vec<u8>, RuntimeError> {
        self.engine
            .precompile_component(wasm_bytes)
            .map_err(|e| RuntimeError::WasmEngine(format!("AOT precompile failed: {e}")))
    }

    /// 載入並實例化預編譯之 AOT `.cwasm` 元件（**零 Cranelift JIT、毫秒級冷啟動**）。
    ///
    /// # Errors
    /// 反序列化失敗或實例化違反沙盒資源限制時回傳 [`RuntimeError`]。
    pub fn instantiate_precompiled(
        &self,
        manifest: WidgetManifest,
        cwasm_bytes: &[u8],
    ) -> Result<SandboxedComponentWidget, RuntimeError> {
        // SAFETY: `.cwasm` 產物由本機同版本 `WasmComponentHost::precompile_component` 預編譯產生（或經簽章校驗）。
        #[allow(unsafe_code)]
        let component = unsafe { Component::deserialize(&self.engine, cwasm_bytes) }
            .map_err(|e| RuntimeError::WasmEngine(format!("AOT deserialize failed: {e}")))?;
        self.instantiate_loaded_component(manifest, &component)
    }

    /// 透過快取鍵載入並實例化 AOT `.cwasm` 元件：同類型多個小工具實例共享單一 `Component` 程式碼頁，
    /// 大幅節省冷啟動反序列化時間與常駐記憶體。
    ///
    /// # Errors
    /// 載入位元組、反序列化或實例化失敗時回傳 [`RuntimeError`]。
    pub fn instantiate_precompiled_cached<F>(
        &self,
        cache_key: &str,
        manifest: WidgetManifest,
        load_cwasm: F,
    ) -> Result<SandboxedComponentWidget, RuntimeError>
    where
        F: FnOnce() -> Result<Vec<u8>, RuntimeError>,
    {
        if let Ok(guard) = self.component_cache.lock() {
            if let Some(cached) = guard.get(cache_key) {
                return self.instantiate_loaded_component(manifest, cached);
            }
        }

        let bytes = load_cwasm()?;
        // SAFETY: `.cwasm` 產物由本機同版本 `WasmComponentHost::precompile_component` 預編譯產生（或經簽章校驗）。
        #[allow(unsafe_code)]
        let component = unsafe { Component::deserialize(&self.engine, &bytes) }
            .map_err(|e| RuntimeError::WasmEngine(format!("AOT deserialize failed: {e}")))?;
        drop(bytes);

        let widget = self.instantiate_loaded_component(manifest, &component)?;
        if let Ok(mut guard) = self.component_cache.lock() {
            guard.insert(cache_key.to_string(), component);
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
        self.instantiate_loaded_component(manifest, &component)
    }

    fn instantiate_loaded_component(
        &self,
        manifest: WidgetManifest,
        component: &Component,
    ) -> Result<SandboxedComponentWidget, RuntimeError> {
        let store_limits = StoreLimitsBuilder::new()
            .memory_size(self.limits.max_memory_bytes)
            .instances(4)
            .memories(2)
            .tables(4)
            .build();

        // 零權限 WASI 沙盒：不繼承環境變數、不掛載檔案系統、不開啟網路
        let wasi = WasiCtxBuilder::new().build();

        let state = ComponentStoreState {
            manifest: manifest.clone(),
            limits: store_limits,
            wasi,
            table: ResourceTable::new(),
            kv: HashMap::new(),
            kv_bytes: 0,
            max_kv_bytes: self.limits.max_kv_bytes,
            next_wakeup_ms: None,
            pending_actions: Vec::new(),
        };

        let mut store = Store::new(&self.engine, state);
        store.limiter(|s| &mut s.limits);
        store
            .set_fuel(self.limits.max_fuel_per_call)
            .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
        store.set_epoch_deadline(self.limits.max_epoch_ticks);

        let bindings = wit_host::Widget::instantiate(&mut store, component, &self.linker)
            .map_err(|e| classify_component_error(&e))?;

        let breaker = WidgetCircuitBreaker::with_cooldown(
            manifest.widget.id.clone(),
            self.limits.max_consecutive_faults,
            Duration::from_millis(self.limits.circuit_cooldown_ms),
        );

        Ok(SandboxedComponentWidget {
            manifest,
            store,
            bindings,
            limits: self.limits,
            breaker,
        })
    }
}

impl Drop for WasmComponentHost {
    fn drop(&mut self) {
        self.epoch_stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.epoch_thread.take() {
            let _ = handle.join();
        }
    }
}

/// 單一受沙盒隔離的 WIT 0.2 WASM Component 小工具實例。
pub struct SandboxedComponentWidget {
    manifest: WidgetManifest,
    store: Store<ComponentStoreState>,
    bindings: wit_host::Widget,
    limits: SandboxLimits,
    breaker: WidgetCircuitBreaker,
}

impl SandboxedComponentWidget {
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

    /// 取出並清空小工具呼叫已核准 Host API（`clipboard-write-text` / `open-uri`）所排隊的宿主動作請求。
    pub fn take_host_actions(&mut self) -> Vec<HostActionRequest> {
        std::mem::take(&mut self.store.data_mut().pending_actions)
    }

    /// 存取熔斷器狀態。
    #[must_use]
    pub const fn circuit_breaker(&self) -> &WidgetCircuitBreaker {
        &self.breaker
    }

    /// 使用者手動重設熔斷器重新啟用小工具。
    pub fn reset_circuit_breaker(&mut self) {
        self.breaker.reset();
    }

    fn prepare_call(&mut self) -> Result<(), RuntimeError> {
        if !self.breaker.allow_execution() {
            return Err(RuntimeError::CircuitOpen(self.manifest.widget.id.clone()));
        }
        self.store
            .set_fuel(self.limits.max_fuel_per_call)
            .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
        self.store.set_epoch_deadline(self.limits.max_epoch_ticks);
        Ok(())
    }

    fn finish_call<T>(
        &mut self,
        started: Instant,
        res: Result<T, wasmtime::Error>,
    ) -> Result<(T, ExecutionMetrics), RuntimeError> {
        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let remaining = self.store.get_fuel().unwrap_or(0);
        let fuel_consumed = self.limits.max_fuel_per_call.saturating_sub(remaining);

        match res {
            Ok(val) => {
                self.breaker.record_success();
                if elapsed_us > self.limits.render_warn_us {
                    tracing::warn!(
                        widget_id = %self.manifest.widget.id,
                        elapsed_us,
                        "WASM component call exceeded soft budget"
                    );
                }
                Ok((
                    val,
                    ExecutionMetrics {
                        elapsed_us,
                        fuel_consumed,
                    },
                ))
            }
            Err(err) => {
                let mapped = classify_component_error(&err);
                self.breaker.record_fault(mapped.to_string());
                Err(mapped)
            }
        }
    }

    /// 呼叫小工具 `on-init(config-toml)`。
    ///
    /// # Errors
    /// 沙盒限額超限、熔斷或小工具初始化回傳錯誤時回傳 [`RuntimeError`]。
    pub fn on_init(&mut self, config_toml: &str) -> Result<ExecutionMetrics, RuntimeError> {
        self.prepare_call()?;
        let started = Instant::now();
        let res = self.bindings.call_on_init(&mut self.store, config_toml);
        let (inner, metrics) = self.finish_call(started, res)?;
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
        self.prepare_call()?;
        let started = Instant::now();
        let res = self
            .bindings
            .call_on_config_changed(&mut self.store, config_toml);
        let (inner, metrics) = self.finish_call(started, res)?;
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
        self.prepare_call()?;
        let masked = full_batch.mask_for_manifest(&self.manifest);
        let wit_batch = to_wit_batch(&masked);
        let started = Instant::now();
        let res = self.bindings.call_on_telemetry(&mut self.store, &wit_batch);
        self.finish_call(started, res)
    }

    /// 觸發小工具預約喚醒 `on-wakeup(timestamp-ms)`。
    ///
    /// # Errors
    /// 沙盒限額超限或執行異常時回傳 [`RuntimeError`]。
    pub fn on_wakeup(
        &mut self,
        timestamp_ms: u64,
    ) -> Result<(bool, ExecutionMetrics), RuntimeError> {
        self.prepare_call()?;
        let started = Instant::now();
        let res = self.bindings.call_on_wakeup(&mut self.store, timestamp_ms);
        self.finish_call(started, res)
    }

    /// 派發互動點擊事件 `on-action(event)`。
    ///
    /// # Errors
    /// 沙盒限額超限或執行異常時回傳 [`RuntimeError`]。
    pub fn on_action(
        &mut self,
        action_id: &str,
        payload: Option<&str>,
    ) -> Result<(bool, ExecutionMetrics), RuntimeError> {
        self.prepare_call()?;
        let event = wit_types::ActionEvent {
            action_id: action_id.to_string(),
            payload: payload.map(str::to_string),
        };
        let started = Instant::now();
        let res = self.bindings.call_on_action(&mut self.store, &event);
        self.finish_call(started, res)
    }

    /// 呼叫 `on-render(ctx)` 取得 WIT 0.2 扁平化 [`FlatUiNode`] 陣列（零 JSON 解析開銷）。
    ///
    /// # Errors
    /// 沙盒限額超限或執行異常時回傳 [`RuntimeError`]。
    pub fn on_render(
        &mut self,
        ctx: ComponentFrameContext,
    ) -> Result<(Vec<FlatUiNode>, ExecutionMetrics), RuntimeError> {
        self.prepare_call()?;
        let wit_ctx = to_wit_ctx(ctx);
        let started = Instant::now();
        let res = self.bindings.call_on_render(&mut self.store, wit_ctx);
        let (wit_nodes, metrics) = self.finish_call(started, res)?;
        let nodes = wit_nodes.into_iter().map(from_wit_node).collect();
        Ok((nodes, metrics))
    }

    /// 通知小工具進入休眠。
    pub fn on_suspend(&mut self) {
        if self.prepare_call().is_ok() {
            let _ = self.bindings.call_on_suspend(&mut self.store);
        }
    }

    /// 通知小工具自休眠恢復。
    pub fn on_resume(&mut self) {
        if self.prepare_call().is_ok() {
            let _ = self.bindings.call_on_resume(&mut self.store);
        }
    }
}

fn classify_component_error(err: &wasmtime::Error) -> RuntimeError {
    if let Some(trap) = err.downcast_ref::<Trap>() {
        if *trap == Trap::OutOfFuel {
            return RuntimeError::ResourceLimitExceeded("WASM CPU fuel budget exhausted".into());
        }
        if *trap == Trap::Interrupt {
            return RuntimeError::ResourceLimitExceeded(
                "WASM wall-clock epoch deadline exceeded".into(),
            );
        }
    }
    RuntimeError::WasmEngine(err.to_string())
}

fn to_wit_ctx(ctx: ComponentFrameContext) -> wit_types::FrameContext {
    wit_types::FrameContext {
        size: match ctx.size {
            WidgetSize::Small2x2 => wit_types::WidgetSize::Small2x2,
            WidgetSize::Medium4x2 => wit_types::WidgetSize::Medium4x2,
            WidgetSize::Large4x4 => wit_types::WidgetSize::Large4x4,
            WidgetSize::XLarge6x4 => wit_types::WidgetSize::Xlarge6x4,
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

fn to_wit_batch(batch: &MaskedTelemetryBatch) -> wit_telemetry::MaskedTelemetryBatch {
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
                .map(|d| wit_telemetry::WirelessDeviceBattery {
                    name: d.name.clone(),
                    kind: to_wit_wireless_kind(d.kind),
                    percent: d.percent,
                    charging: d.charging,
                    protocol: d.protocol.clone(),
                })
                .collect()
        }),
        gpu: batch.gpu.as_ref().map(|g| wit_telemetry::GpuSnapshot {
            utilization_pct: g.utilization_pct,
            vram_used_bytes: g.vram_used_bytes,
            vram_total_bytes: g.vram_total_bytes,
            adapter_name: g.adapter_name.clone(),
        }),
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
    }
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
        },
        wit_types::NodeKind::ArcGauge(r) => FlatNodeKind::ArcGauge {
            label: r.label,
            ratio: r.ratio,
            value_text: r.value_text,
            color: from_wit_color(r.color),
        },
        wit_types::NodeKind::ProgressBar(p) => FlatNodeKind::ProgressBar {
            label: p.label,
            ratio: p.ratio,
            value_text: p.value_text,
            color: from_wit_color(p.color),
        },
        wit_types::NodeKind::Sparkline(s) => FlatNodeKind::Sparkline {
            primary: s.primary,
            secondary: s.secondary,
            auto_scale: s.auto_scale,
            color: from_wit_color(s.color),
        },
        wit_types::NodeKind::Button(b) => FlatNodeKind::Button {
            action_id: b.action_id,
            label: b.label,
            icon: b.icon,
        },
        wit_types::NodeKind::Image(i) => FlatNodeKind::Image {
            asset_id: i.asset_id,
            corner_radius: i.corner_radius,
        },
    };

    FlatUiNode {
        id: n.id,
        parent: n.parent,
        kind,
        style: StyleProps {
            gap: n.style.gap,
            padding: n.style.padding,
            flex_grow: n.style.flex_grow,
            align: match n.style.align {
                wit_types::AlignMode::Start => AlignMode::Start,
                wit_types::AlignMode::Center => AlignMode::Center,
                wit_types::AlignMode::End => AlignMode::End,
                wit_types::AlignMode::Stretch => AlignMode::Stretch,
            },
            justify: match n.style.justify {
                wit_types::JustifyMode::Start => JustifyMode::Start,
                wit_types::JustifyMode::Center => JustifyMode::Center,
                wit_types::JustifyMode::End => JustifyMode::End,
                wit_types::JustifyMode::SpaceBetween => JustifyMode::SpaceBetween,
            },
        },
        accessible_label: n.accessible_label,
    }
}
