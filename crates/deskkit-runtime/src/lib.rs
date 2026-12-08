//! 小工具執行期與安全沙盒（WASM Component Model / Fuel & 記憶體上限 / Native C-ABI 通道）。

use thiserror::Error;

/// 單一小工具沙盒資源限額（符合開發技術守則紅線）。
#[derive(Debug, Clone, Copy)]
pub struct SandboxLimits {
    /// 單一小工具最大線性記憶體 (Bytes)，預設 8 MiB
    pub max_memory_bytes: usize,
    /// 單次生命週期呼叫最大 WASM Fuel 步數
    pub max_fuel_per_call: u64,
    /// 單次渲染軟性逾時警告閾值 (微秒)
    pub render_warn_us: u64,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: 8 * 1024 * 1024,
            max_fuel_per_call: 2_000_000,
            render_warn_us: 4_000,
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
}
