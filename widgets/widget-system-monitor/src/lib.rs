//! 整合小工具：系統監測（系統總覽、處理器核心、記憶體、顯示卡監測、處理序排行）。
//!
//! 宿主只採集目前模式需要的頻道，小工具也只把資料交給目前的模式；切換模式時捨棄舊讀數，
//! 等下一批資料（不到一秒）再顯示。各模式的狀態互不共用，設定鍵也只由所屬模式解析。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::time::config_pairs;
use deskkit_sdk::{
    ConfigMemory, DataWait, FlatUiNode, FrameContext, MaskedTelemetryBatch, PerformanceBatch,
    UiNode, Widget, host_open_uri,
};

mod gap;
mod history;
mod modes;
mod ranking;
mod shared;
mod slim;

use modes::{cpu::Cpu, gpu::Gpu, memory::Memory, overview::Overview, processes::Processes};

/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用，
/// 宿主重送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["display_mode", "chart_style", "sort_by"];

/// 目前顯示的監測模式（代號與順序同 `deskkit-common` 的家族註冊表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    #[default]
    Overview,
    Cpu,
    Memory,
    Gpu,
    Processes,
}

impl Mode {
    /// 未知的代號一律回到第一個註冊的模式。
    fn parse(value: &str) -> Self {
        match value {
            "cpu" => Self::Cpu,
            "memory" => Self::Memory,
            "gpu" => Self::Gpu,
            "processes" => Self::Processes,
            _ => Self::Overview,
        }
    }
}

/// 系統監測小工具實例狀態。
#[derive(Debug, Default)]
pub struct SystemMonitorWidget {
    config_memory: ConfigMemory,
    mode: Mode,
    overview: Overview,
    cpu: Cpu,
    memory: Memory,
    gpu: Gpu,
    processes: Processes,
    /// 目前模式等待首筆資料的計時
    wait: DataWait,
}

impl SystemMonitorWidget {
    fn apply_config(&mut self, config: &str) {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        for (key, value) in config_pairs(&config) {
            if key == "mode" {
                self.switch_to(Mode::parse(value));
                continue;
            }
            self.overview.apply(key, value);
            self.cpu.apply(key, value);
            self.memory.apply(key, value);
            self.gpu.apply(key, value);
            self.processes.apply(key, value);
        }
    }

    /// 切換模式：離開的模式不再收到資料，舊讀數一併捨棄，切回來時不會先閃出過期的數字。
    fn switch_to(&mut self, mode: Mode) {
        if mode == self.mode {
            return;
        }
        match self.mode {
            Mode::Overview => self.overview.suspend(),
            Mode::Cpu => self.cpu.suspend(),
            Mode::Memory => self.memory.suspend(),
            Mode::Gpu => self.gpu.suspend(),
            Mode::Processes => self.processes.suspend(),
        }
        self.mode = mode;
        self.wait.restart();
    }

    /// 目前的模式是否已有可顯示的資料。
    fn has_data(&self) -> bool {
        match self.mode {
            Mode::Overview => self.overview.has_data(),
            Mode::Cpu => self.cpu.has_data(),
            Mode::Memory => self.memory.has_data(),
            Mode::Gpu => self.gpu.has_data(),
            Mode::Processes => self.processes.has_data(),
        }
    }
}

impl Widget for SystemMonitorWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.system-monitor"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let changed = match self.mode {
            Mode::Overview => self.overview.telemetry(batch),
            Mode::Cpu => self.cpu.telemetry(batch),
            Mode::Memory => self.memory.telemetry(batch),
            Mode::Gpu => self.gpu.telemetry(batch),
            Mode::Processes => self.processes.telemetry(batch),
        };
        // 進階資料稍後才送達：這裡判斷的是到上一批為止有沒有資料
        self.wait.observe(batch.timestamp_ms, self.has_data()) || changed
    }

    /// 與同一批的 [`Self::on_telemetry`] 各自比較自己收下的數值，任一回傳 `true` 宿主就重繪。
    fn on_performance(&mut self, batch: &PerformanceBatch) -> bool {
        match self.mode {
            Mode::Overview => self.overview.performance(batch),
            Mode::Cpu => self.cpu.performance(batch),
            Mode::Memory => self.memory.performance(batch),
            Mode::Gpu => self.gpu.performance(batch),
            Mode::Processes => self.processes.performance(batch),
        }
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        if action_id == "open_taskmgr" {
            // 宿主拒絕時沒有可顯示的狀態，卡片維持原樣
            let _ = host_open_uri("deskkit-action://system/taskmgr");
            return false;
        }
        // 切換類動作只屬於正在顯示的模式，不改動看不見的模式
        match self.mode {
            Mode::Overview => self.overview.action(action_id),
            Mode::Processes => self.processes.action(action_id),
            Mode::Cpu | Mode::Memory | Mode::Gpu => false,
        }
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let waiting = match self.wait.label() {
            deskkit_sdk::NO_DATA_TEXT => shared::UNREADABLE,
            updating => updating,
        };
        match self.mode {
            Mode::Overview => self.overview.render(ctx.size, waiting),
            Mode::Cpu => self.cpu.render(ctx.size, waiting),
            Mode::Memory => self.memory.render(ctx.size, waiting),
            Mode::Gpu => self.gpu.render(ctx.size, waiting),
            Mode::Processes => self.processes.render(ctx.size, waiting),
        }
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        shared::settle_rows(&mut flat);
        flat
    }
}

deskkit_sdk::export_widget!(SystemMonitorWidget);

#[cfg(test)]
mod tests;
