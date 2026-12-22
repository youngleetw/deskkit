//! 整合小工具：系統監測（系統總覽、處理器核心、記憶體、顯示卡監測、處理序排行）。
//!
//! 一個小工具只顯示一個模式，但每個模式都持續收下自己的遙測：切換模式後立即有完整資料。
//! 各模式的狀態互不共用，設定鍵也只由所屬模式解析。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use std::cell::RefCell;

use deskkit_sdk::time::config_pairs;
use deskkit_sdk::{
    ConfigMemory, FlatUiNode, FrameContext, MaskedTelemetryBatch, PerformanceBatch, UiNode, Widget,
    WidgetSize, host_open_uri,
};

mod modes;
mod shared;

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
    /// 上一次交給宿主的畫面：新資料產生的畫面與它相同時不要求重繪
    drawn: RefCell<Option<(WidgetSize, UiNode)>>,
}

impl SystemMonitorWidget {
    fn apply_config(&mut self, config: &str) {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        for (key, value) in config_pairs(&config) {
            if key == "mode" {
                self.mode = Mode::parse(value);
                continue;
            }
            self.overview.apply(key, value);
            self.cpu.apply(key, value);
            self.memory.apply(key, value);
            self.gpu.apply(key, value);
            self.processes.apply(key, value);
        }
    }

    fn render(&self, size: WidgetSize) -> UiNode {
        match self.mode {
            Mode::Overview => self.overview.render(size),
            Mode::Cpu => self.cpu.render(size),
            Mode::Memory => self.memory.render(size),
            Mode::Gpu => self.gpu.render(size),
            Mode::Processes => self.processes.render(size),
        }
    }

    /// 目前資料產生的畫面是否與上一次交出的不同（從未繪製過也算不同）。
    fn picture_changed(&self) -> bool {
        self.drawn
            .borrow()
            .as_ref()
            .is_none_or(|(size, tree)| self.render(*size) != *tree)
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
        self.overview.telemetry(batch);
        self.cpu.telemetry(batch);
        self.memory.telemetry(batch);
        self.picture_changed()
    }

    fn on_performance(&mut self, batch: &PerformanceBatch) -> bool {
        self.cpu.performance(batch);
        self.memory.performance(batch);
        self.gpu.performance(batch);
        self.processes.performance(batch);
        self.picture_changed()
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
        let tree = self.render(ctx.size);
        *self.drawn.borrow_mut() = Some((ctx.size, tree.clone()));
        tree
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
