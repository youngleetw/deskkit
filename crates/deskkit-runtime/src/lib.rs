//! 小工具執行期與安全沙盒（WASM Component Model `wit/widget.wit` v0.2 + AOT `.cwasm` + Fuel/Epoch 雙保護 + 半開恢復熔斷器）。

#![deny(unsafe_code)]

pub mod component_host;
pub mod isolation;
pub mod widget_log;

#[cfg(test)]
#[cfg(feature = "jit")]
mod sandbox_limit_tests;

use std::time::{Duration, Instant};

use deskkit_common::UiNode;
use thiserror::Error;

#[cfg(feature = "jit")]
pub use component_host::ComponentPrecompiler;
pub use component_host::{
    ComponentFrameContext, HOST_TZ_CONFIG_KEY, HostActionRequest, QueuedHostAction,
    SandboxedComponentWidget, WasmComponentHost, set_host_utc_offset_minutes,
};
pub use isolation::{
    DEFAULT_HTTP_WINDOW_SECS, DEFAULT_MAX_HTTP_BYTES_PER_WINDOW,
    DEFAULT_MAX_HTTP_REQUESTS_PER_WINDOW, DEFAULT_MAX_ISOLATED_DIR_BYTES, HttpTrafficQuota,
    WidgetStorageIsolation, default_widget_data_root, is_blocked_ssrf_host,
    sanitize_widget_dir_name,
};
pub use widget_log::{WIDGET_LOG_PREFIX, WIDGET_LOG_TARGET};

/// 單一小工具沙盒資源限額（符合開發技術守則 v2.0 紅線）。
#[derive(Debug, Clone, Copy)]
pub struct SandboxLimits {
    /// 單一小工具最大線性記憶體 (Bytes)，預設 8 MiB
    pub max_memory_bytes: usize,
    /// 單次生命週期呼叫最大 WASM Fuel 步數
    pub max_fuel_per_call: u64,
    /// 單次呼叫牆鐘 Epoch 逾時上限（以 tick 計）。宿主的 epoch 執行緒每 100 ms 遞增一次，
    /// 預設 10 ticks ≈ 1 秒（實際觸發落在 0.9–1.0 秒之間；系統鎖定或睡眠時 epoch 執行緒會暫停）
    pub max_epoch_ticks: u64,
    /// 單次渲染軟性逾時警告閾值 (微秒)
    pub render_warn_us: u64,
    /// 連續異常達到此次數即熔斷停用該小工具
    pub max_consecutive_faults: u8,
    /// 熔斷冷卻時間 (ms)，到期後進入半開（Half-Open）重試狀態
    pub circuit_cooldown_ms: u64,
    /// 單一小工具隔離 KV 儲存配額 (Bytes)，預設 64 KiB
    pub max_kv_bytes: usize,
    /// 單一小工具隔離資料目錄容量上限 (Bytes)，預設 4 MiB
    pub max_isolated_dir_bytes: u64,
    /// 單一小工具每分鐘最大 HTTP 請求次數，預設 30 次
    pub max_http_requests_per_min: usize,
    /// 單一小工具每分鐘最大 HTTP 流量上限 (Bytes)，預設 2 MiB
    pub max_http_bytes_per_min: u64,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: 8 * 1024 * 1024,
            max_fuel_per_call: 2_000_000,
            max_epoch_ticks: 10,
            render_warn_us: 4_000,
            max_consecutive_faults: 3,
            circuit_cooldown_ms: 30_000,
            max_kv_bytes: 64 * 1024,
            max_isolated_dir_bytes: DEFAULT_MAX_ISOLATED_DIR_BYTES,
            max_http_requests_per_min: DEFAULT_MAX_HTTP_REQUESTS_PER_WINDOW,
            max_http_bytes_per_min: DEFAULT_MAX_HTTP_BYTES_PER_WINDOW,
        }
    }
}

/// 執行期錯誤型別。
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// 權限不足（小工具未於 `manifest.toml` 宣告該能力）
    #[error("permission denied for capability: {0}")]
    PermissionDenied(String),
    /// 觸發 WASM Fuel / Epoch 或記憶體限額熔斷
    #[error("widget sandbox resource limit exceeded: {0}")]
    ResourceLimitExceeded(String),
    /// 小工具已進入熔斷保護狀態
    #[error("widget circuit breaker tripped: {0}")]
    CircuitOpen(String),
    /// WASM 編譯、實例化或呼叫失敗
    #[error("wasm execution failed: {0}")]
    WasmEngine(String),
    /// 預編譯 `.cwasm` 不在信任紀錄中（可能是偽造或從別台電腦複製來的原生碼），拒絕反序列化
    #[error("untrusted precompiled widget: {0}")]
    UntrustedArtifact(String),
}

/// 熔斷器三態狀態機（Closed / Open / Half-Open）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    /// 正常運行
    Closed,
    /// 已熔斷隔離（冷卻期內拒絕呼叫）
    Open,
    /// 冷卻期滿，允許單次探針重試
    HalfOpen,
}

/// 單一小工具故障熔斷器（支援冷卻後半開重試與使用者手動重新啟用）。
#[derive(Debug, Clone)]
pub struct WidgetCircuitBreaker {
    widget_id: String,
    consecutive_faults: u8,
    max_faults: u8,
    cooldown: Duration,
    opened_at: Option<Instant>,
    last_error: Option<String>,
}

impl WidgetCircuitBreaker {
    /// 建立熔斷器（預設冷卻 30 秒）。
    #[must_use]
    pub fn new(widget_id: impl Into<String>, max_faults: u8) -> Self {
        Self::with_cooldown(widget_id, max_faults, Duration::from_secs(30))
    }

    /// 建立自訂冷卻時間之熔斷器。
    #[must_use]
    pub fn with_cooldown(widget_id: impl Into<String>, max_faults: u8, cooldown: Duration) -> Self {
        Self {
            widget_id: widget_id.into(),
            consecutive_faults: 0,
            max_faults: max_faults.max(1),
            cooldown,
            opened_at: None,
            last_error: None,
        }
    }

    /// 查詢目前熔斷狀態（若冷卻期已過自動轉為 [`CircuitState::HalfOpen`]）。
    #[must_use]
    pub fn state(&self) -> CircuitState {
        if self.consecutive_faults < self.max_faults {
            return CircuitState::Closed;
        }
        match self.opened_at {
            Some(at) if at.elapsed() >= self.cooldown => CircuitState::HalfOpen,
            _ => CircuitState::Open,
        }
    }

    /// 判斷本次是否允許執行（`Closed` 與冷卻期滿之 `HalfOpen` 允許執行）。
    #[must_use]
    pub fn allow_execution(&self) -> bool {
        !matches!(self.state(), CircuitState::Open)
    }

    /// 記錄一次成功執行，重置連續錯誤計數並關閉熔斷器。
    pub fn record_success(&mut self) {
        self.consecutive_faults = 0;
        self.opened_at = None;
        self.last_error = None;
    }

    /// 記錄一次異常，若達上限則開啟熔斷並重新起算冷卻時間。
    pub fn record_fault(&mut self, reason: impl Into<String>) {
        self.consecutive_faults = self.consecutive_faults.saturating_add(1);
        self.last_error = Some(reason.into());
        if self.consecutive_faults >= self.max_faults {
            self.opened_at = Some(Instant::now());
        }
    }

    /// 使用者手動重新啟用（強制清除熔斷狀態）。
    pub fn reset(&mut self) {
        self.record_success();
    }

    /// 是否處於開啟隔離狀態（尚未達冷卻重試期）。
    #[must_use]
    pub fn is_open(&self) -> bool {
        matches!(self.state(), CircuitState::Open)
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
                UiNode::text(format!("小工具已安全隔離：{}", self.widget_id), 13.0, false),
                UiNode::caption(reason, 11.0, false),
                UiNode::Button {
                    action_id: "retry_widget".to_string(),
                    label: "重新啟用".to_string(),
                    icon: None,
                },
            ],
        }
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

#[cfg(test)]
#[cfg(feature = "jit")]
mod tests {
    use std::path::Path;

    use deskkit_common::{
        CpuSnapshot, MaskedTelemetryBatch, MemorySnapshot, NetworkSnapshot, ThemeMode,
        WidgetManifest, WidgetSize,
    };

    use super::*;

    fn sample_manifest() -> WidgetManifest {
        let raw = r#"
[widget]
id = "com.deskkit.test-wasm"
name = "Test WASM"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "medium_4x2"

[permissions]
telemetry = ["cpu.utility", "memory.summary"]
network_http = []
filesystem = "none"

[refresh]
mode = "telemetry_push"
preferred_interval_ms = 1000
"#;
        WidgetManifest::from_toml_str(raw).expect("valid sample manifest")
    }

    #[test]
    fn circuit_breaker_opens_after_repeated_faults_and_half_opens_after_cooldown() {
        let mut breaker =
            WidgetCircuitBreaker::with_cooldown("com.example.flaky", 2, Duration::from_millis(25));
        assert_eq!(breaker.state(), CircuitState::Closed);
        breaker.record_fault("WASM CPU fuel budget exhausted");
        assert!(breaker.allow_execution());
        breaker.record_fault("WASM CPU fuel budget exhausted");
        // 剛熔斷時處於 Open 狀態並拒絕執行
        assert_eq!(breaker.state(), CircuitState::Open);
        assert!(!breaker.allow_execution());
        assert!(matches!(
            breaker.fallback_error_card(),
            UiNode::VStack { .. }
        ));
        // 冷卻期滿轉為 HalfOpen，允許單次探針重試；成功後回到 Closed
        std::thread::sleep(Duration::from_millis(35));
        assert_eq!(breaker.state(), CircuitState::HalfOpen);
        assert!(breaker.allow_execution());
        breaker.record_success();
        assert_eq!(breaker.state(), CircuitState::Closed);
        // 使用者手動重新啟用
        breaker.record_fault("x");
        breaker.record_fault("x");
        breaker.reset();
        assert!(!breaker.is_open());
    }
    #[test]
    fn real_cwasm_from_elsewhere_needs_trust_before_deserialize() {
        // 另一個引擎（模擬別台電腦）編譯出的真實 .cwasm
        let elsewhere = WasmComponentHost::new(SandboxLimits::default()).expect("host");
        let cwasm = elsewhere
            .precompile_component(b"(component)")
            .expect("precompile empty component");
        let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
        let msha = deskkit_common::trust::sha256_hex(b"manifest");
        assert!(matches!(
            host.instantiate_precompiled(sample_manifest(), &msha, &cwasm),
            Err(RuntimeError::UntrustedArtifact(_))
        ));
        // 只信任 .cwasm 但 Manifest 雜湊不同：仍拒絕
        host.trust_artifact(
            &sample_manifest().widget.id,
            &deskkit_common::trust::sha256_hex(&cwasm),
            &deskkit_common::trust::sha256_hex(b"other manifest"),
        );
        assert!(matches!(
            host.instantiate_precompiled(sample_manifest(), &msha, &cwasm),
            Err(RuntimeError::UntrustedArtifact(_))
        ));
        // 列入信任後才會進入反序列化與實例化（空元件缺少 widget 匯出，因此在實例化階段失敗）
        host.trust_artifact(
            &sample_manifest().widget.id,
            &deskkit_common::trust::sha256_hex(&cwasm),
            &msha,
        );
        let err = host
            .instantiate_precompiled(sample_manifest(), &msha, &cwasm)
            .err()
            .expect("empty component cannot satisfy the widget world");
        assert!(!matches!(err, RuntimeError::UntrustedArtifact(_)));
    }

    #[test]
    fn end_to_end_aot_cwasm_component_lifecycle_if_built() {
        let wasm_path =
            Path::new("../../target/wasm32-wasip2/release-wasm/widget_system_usage.wasm");
        if !wasm_path.is_file() {
            return;
        }
        let wasm_bytes = std::fs::read(wasm_path).expect("read compiled wasm component");
        let host = WasmComponentHost::new(SandboxLimits::default()).expect("component host");

        // 1. AOT 預編譯為 .cwasm，再用零 JIT Deserialize 載入
        let cwasm = host
            .precompile_component(&wasm_bytes)
            .expect("AOT precompile");
        // 未加入信任集合前拒絕載入
        let msha = deskkit_common::trust::sha256_hex(b"manifest");
        assert!(matches!(
            host.instantiate_precompiled(sample_manifest(), &msha, &cwasm),
            Err(RuntimeError::UntrustedArtifact(_))
        ));
        host.trust_artifact(
            &sample_manifest().widget.id,
            &deskkit_common::trust::sha256_hex(&cwasm),
            &msha,
        );
        let mut widget = host
            .instantiate_precompiled(sample_manifest(), &msha, &cwasm)
            .expect("AOT instantiate");

        // 2. 完整跑通 on_init -> on_telemetry(權限遮罩) -> on_render(扁平 WIT UI 樹)
        widget.on_init("").expect("init ok");

        let full_batch = MaskedTelemetryBatch {
            timestamp_ms: 5_000,
            cpu: Some(CpuSnapshot {
                total_utility_pct: 48.5,
                frequency_mhz: 4100,
                logical_cores: 16,
            }),
            memory: Some(MemorySnapshot {
                used_bytes: 12 * 1024 * 1024 * 1024,
                total_bytes: 32 * 1024 * 1024 * 1024,
                available_bytes: 20 * 1024 * 1024 * 1024,
                used_pct: 37.5,
            }),
            network: Some(NetworkSnapshot {
                interface_name: "SecretNet".to_string(),
                is_connected: true,
                rx_bytes_per_sec: 999_999,
                tx_bytes_per_sec: 888_888,
                ..NetworkSnapshot::default()
            }),
            battery: None,
            disk: None,
            audio: None,
            system: None,
            wireless_devices: None,
            gpu: None,
            media: None,
        };

        let (dirty, tel_metrics) = widget.on_telemetry(&full_batch).expect("telemetry ok");
        assert!(dirty);
        assert!(tel_metrics.fuel_consumed > 0);

        let (nodes, render_metrics) = widget
            .on_render(ComponentFrameContext {
                size: WidgetSize::Medium4x2,
                width_dip: 336.0,
                height_dip: 160.0,
                dpi_scale: 1.0,
                theme: ThemeMode::Dark,
                accent_rgba: 0x007A_FFFF,
                timestamp_ms: 5_000,
            })
            .expect("render ok");

        assert!(nodes.len() >= 3);
        assert!(render_metrics.fuel_consumed > 0);
    }
}
