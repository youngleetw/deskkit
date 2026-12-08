//! 小工具執行期與安全沙盒（WASM `wasmtime` Fuel 限時、線性記憶體硬上限、權限白名單與故障熔斷器）。

#![forbid(unsafe_code)]

use std::time::Instant;

use deskkit_common::{UiNode, WidgetManifest};
use thiserror::Error;
use wasmtime::{Config, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, Trap};

/// 單一小工具沙盒資源限額（符合開發技術守則紅線）。
#[derive(Debug, Clone, Copy)]
pub struct SandboxLimits {
    /// 單一小工具最大線性記憶體 (Bytes)，預設 8 MiB
    pub max_memory_bytes: usize,
    /// 單次生命週期呼叫最大 WASM Fuel 步數
    pub max_fuel_per_call: u64,
    /// 單次渲染軟性逾時警告閾值 (微秒)
    pub render_warn_us: u64,
    /// 連續異常達到此次數即熔斷停用該小工具
    pub max_consecutive_faults: u8,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: 8 * 1024 * 1024,
            max_fuel_per_call: 2_000_000,
            render_warn_us: 4_000,
            max_consecutive_faults: 3,
        }
    }
}

/// 執行期錯誤型別。
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// 權限不足（小工具未於 `manifest.toml` 宣告該能力）
    #[error("permission denied for capability: {0}")]
    PermissionDenied(String),
    /// 觸發 WASM Fuel 或記憶體限額熔斷
    #[error("widget sandbox resource limit exceeded: {0}")]
    ResourceLimitExceeded(String),
    /// 小工具已進入熔斷保護狀態
    #[error("widget circuit breaker tripped: {0}")]
    CircuitOpen(String),
    /// WASM 編譯、實例化或呼叫失敗
    #[error("wasm execution failed: {0}")]
    WasmEngine(String),
}

/// 單一小工具故障熔斷器（防止單一壞掉的小工具拖垮整個桌面宿主）。
#[derive(Debug, Clone)]
pub struct WidgetCircuitBreaker {
    widget_id: String,
    consecutive_faults: u8,
    max_faults: u8,
    last_error: Option<String>,
}

impl WidgetCircuitBreaker {
    /// 建立熔斷器。
    #[must_use]
    pub fn new(widget_id: impl Into<String>, max_faults: u8) -> Self {
        Self {
            widget_id: widget_id.into(),
            consecutive_faults: 0,
            max_faults: max_faults.max(1),
            last_error: None,
        }
    }

    /// 記錄一次成功執行，重置連續錯誤計數。
    pub fn record_success(&mut self) {
        self.consecutive_faults = 0;
        self.last_error = None;
    }

    /// 記錄一次異常，若達上限則自動開啟熔斷。
    pub fn record_fault(&mut self, reason: impl Into<String>) {
        self.consecutive_faults = self.consecutive_faults.saturating_add(1);
        self.last_error = Some(reason.into());
    }

    /// 是否已熔斷停用。
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.consecutive_faults >= self.max_faults
    }

    /// 產出隔離錯誤卡片 UI，替代崩潰小工具顯示於桌面。
    #[must_use]
    pub fn fallback_error_card(&self) -> UiNode {
        let reason = self
            .last_error
            .as_deref()
            .unwrap_or("unknown sandbox error");
        UiNode::VStack {
            gap: 6.0,
            padding: 14.0,
            children: vec![
                UiNode::Text {
                    content: format!("小工具已安全隔離：{}", self.widget_id),
                    size: 13.0,
                    tabular_nums: false,
                },
                UiNode::Text {
                    content: reason.to_string(),
                    size: 11.0,
                    tabular_nums: false,
                },
            ],
        }
    }
}

struct SandboxStoreState {
    limits: StoreLimits,
}

/// 共享 WASM 沙盒引擎（所有 WASM 小工具共用同一 `Engine` 節省記憶體）。
pub struct WasmSandboxRuntime {
    engine: Engine,
    limits: SandboxLimits,
}

impl WasmSandboxRuntime {
    /// 初始化啟用 Fuel 計量之 `wasmtime` 引擎。
    ///
    /// # Errors
    /// 引擎組態初始化失敗時回傳 [`RuntimeError::WasmEngine`]。
    pub fn new(limits: SandboxLimits) -> Result<Self, RuntimeError> {
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;
        Ok(Self { engine, limits })
    }

    /// 載入並實例化一個受限 WASM 小工具模組（支援 `.wasm` 二進位或測試用 `.wat`）。
    ///
    /// # Errors
    /// 模組編譯或實例化違反沙盒限制時回傳 [`RuntimeError`]。
    pub fn instantiate(
        &self,
        manifest: WidgetManifest,
        wasm_bytes: &[u8],
    ) -> Result<SandboxedWasmWidget, RuntimeError> {
        let module = Module::new(&self.engine, wasm_bytes)
            .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;

        let store_limits = StoreLimitsBuilder::new()
            .memory_size(self.limits.max_memory_bytes)
            .instances(1)
            .memories(1)
            .tables(2)
            .build();

        let mut store = Store::new(
            &self.engine,
            SandboxStoreState {
                limits: store_limits,
            },
        );
        store.limiter(|state| &mut state.limits);
        store
            .set_fuel(self.limits.max_fuel_per_call)
            .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;

        let linker = Linker::new(&self.engine);
        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| classify_wasm_error(&e))?;

        let breaker = WidgetCircuitBreaker::new(
            manifest.widget.id.clone(),
            self.limits.max_consecutive_faults,
        );

        Ok(SandboxedWasmWidget {
            manifest,
            store,
            instance,
            limits: self.limits,
            breaker,
        })
    }
}

/// 執行效能遙測回報。
#[derive(Debug, Clone, Copy)]
pub struct ExecutionMetrics {
    /// 本次執行耗時 (微秒)
    pub elapsed_us: u64,
    /// 本次消耗之 WASM Fuel 步數
    pub fuel_consumed: u64,
}

/// 單一受沙盒隔離之 WASM 小工具實例。
pub struct SandboxedWasmWidget {
    manifest: WidgetManifest,
    store: Store<SandboxStoreState>,
    instance: wasmtime::Instance,
    limits: SandboxLimits,
    breaker: WidgetCircuitBreaker,
}

impl SandboxedWasmWidget {
    /// 權限閘道：驗證該小工具是否在 `manifest.toml` 中宣告指定遙測頻道。
    ///
    /// # Errors
    /// 若未宣告權限則回傳 [`RuntimeError::PermissionDenied`]。
    pub fn require_telemetry_permission(&self, channel: &str) -> Result<(), RuntimeError> {
        if self.manifest.has_telemetry_permission(channel) {
            Ok(())
        } else {
            Err(RuntimeError::PermissionDenied(format!(
                "{} lacks telemetry permission '{channel}'",
                self.manifest.widget.id
            )))
        }
    }

    /// 以受限 Fuel 呼叫 WASM 匯出之 `i32 -> i32` 函式（Phase 0 沙盒驗證與效能計量通道）。
    ///
    /// # Errors
    /// 熔斷器已開啟、逾時耗盡 Fuel 或發生 WASM Trap 時回傳 [`RuntimeError`]。
    pub fn call_i32_hook(
        &mut self,
        export_name: &str,
        arg: i32,
    ) -> Result<(i32, ExecutionMetrics), RuntimeError> {
        if self.breaker.is_open() {
            return Err(RuntimeError::CircuitOpen(self.manifest.widget.id.clone()));
        }

        self.store
            .set_fuel(self.limits.max_fuel_per_call)
            .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;

        let func = self
            .instance
            .get_typed_func::<i32, i32>(&mut self.store, export_name)
            .map_err(|e| RuntimeError::WasmEngine(e.to_string()))?;

        let started = Instant::now();
        let result = func.call(&mut self.store, arg);
        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        let remaining_fuel = self.store.get_fuel().unwrap_or(0);
        let fuel_consumed = self.limits.max_fuel_per_call.saturating_sub(remaining_fuel);

        match result {
            Ok(val) => {
                self.breaker.record_success();
                if elapsed_us > self.limits.render_warn_us {
                    tracing::warn!(
                        widget_id = %self.manifest.widget.id,
                        elapsed_us,
                        "widget execution exceeded soft render budget"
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
                let mapped = classify_wasm_error(&err);
                self.breaker.record_fault(mapped.to_string());
                Err(mapped)
            }
        }
    }

    /// 存取熔斷器狀態。
    #[must_use]
    pub const fn circuit_breaker(&self) -> &WidgetCircuitBreaker {
        &self.breaker
    }
}

fn classify_wasm_error(err: &wasmtime::Error) -> RuntimeError {
    if let Some(trap) = err.downcast_ref::<Trap>() {
        if *trap == Trap::OutOfFuel {
            return RuntimeError::ResourceLimitExceeded("WASM CPU fuel budget exhausted".into());
        }
    }
    RuntimeError::WasmEngine(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest() -> WidgetManifest {
        let raw = r#"
[widget]
id = "com.deskkit.test-wasm"
name = "Test WASM"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[permissions]
telemetry = ["cpu.utility"]
network_http = []
filesystem = "none"

[refresh]
mode = "telemetry_push"
preferred_interval_ms = 1000
"#;
        WidgetManifest::from_toml_str(raw).expect("valid sample manifest")
    }

    #[test]
    fn executes_valid_wasm_widget_and_enforces_permissions() {
        let runtime = WasmSandboxRuntime::new(SandboxLimits::default()).expect("engine");
        let wat = r#"
(module
  (func (export "on_tick") (param i32) (result i32)
    local.get 0
    i32.const 10
    i32.add))
"#;
        let mut widget = runtime
            .instantiate(sample_manifest(), wat.as_bytes())
            .expect("instantiate");

        assert!(widget.require_telemetry_permission("cpu.utility").is_ok());
        assert!(matches!(
            widget.require_telemetry_permission("network.throughput"),
            Err(RuntimeError::PermissionDenied(_))
        ));

        let (ret, metrics) = widget.call_i32_hook("on_tick", 32).expect("call ok");
        assert_eq!(ret, 42);
        assert!(metrics.fuel_consumed > 0);
        assert!(!widget.circuit_breaker().is_open());
    }

    #[test]
    fn traps_infinite_loop_and_trips_circuit_breaker() {
        let limits = SandboxLimits {
            max_fuel_per_call: 50_000,
            max_consecutive_faults: 3,
            ..SandboxLimits::default()
        };
        let runtime = WasmSandboxRuntime::new(limits).expect("engine");
        let infinite_loop_wat = r#"
(module
  (func (export "on_tick") (param i32) (result i32)
    (loop $forever
      br $forever)
    i32.const 0))
"#;
        let mut widget = runtime
            .instantiate(sample_manifest(), infinite_loop_wat.as_bytes())
            .expect("instantiate");

        for _ in 0..3 {
            let res = widget.call_i32_hook("on_tick", 0);
            assert!(matches!(res, Err(RuntimeError::ResourceLimitExceeded(_))));
        }

        // 第 4 次呼叫應直接被熔斷器擋下並提供錯誤卡片
        assert!(widget.circuit_breaker().is_open());
        assert!(matches!(
            widget.call_i32_hook("on_tick", 0),
            Err(RuntimeError::CircuitOpen(_))
        ));
        let card = widget.circuit_breaker().fallback_error_card();
        assert!(matches!(card, UiNode::VStack { .. }));
    }

    #[test]
    fn blocks_wasm_memory_growth_beyond_sandbox_cap() {
        let limits = SandboxLimits {
            max_memory_bytes: 2 * 64 * 1024, // 128 KiB (2 WASM pages)
            ..SandboxLimits::default()
        };
        let runtime = WasmSandboxRuntime::new(limits).expect("engine");
        let memory_bomb_wat = r#"
(module
  (memory 1)
  (func (export "try_grow") (param i32) (result i32)
    local.get 0
    memory.grow))
"#;
        let mut widget = runtime
            .instantiate(sample_manifest(), memory_bomb_wat.as_bytes())
            .expect("instantiate");

        // 嘗試擴充 100 頁 (6.4 MiB) 必須被 StoreLimits 拒絕並回傳 -1
        let (grow_result, _) = widget.call_i32_hook("try_grow", 100).expect("call ok");
        assert_eq!(grow_result, -1);
    }
}
