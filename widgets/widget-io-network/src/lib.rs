//! 官方整合小工具：磁碟與網路（磁碟活動、儲存空間、網路狀態）。
//!
//! 宿主只採集目前模式需要的頻道，小工具也只處理目前模式的資料。切換模式時清空新模式的即時資料，
//! 由宿主隨即重新採集的第一筆批次補上，不會顯示上次離開時的舊數值。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod modes;
mod parts;
mod shared;
mod usage_log;

use deskkit_sdk::{
    ConfigMemory, FlatNodeKind, FlatUiNode, FrameContext, MaskedTelemetryBatch, PerformanceBatch,
    UiNode, Widget,
};
use modes::{disk_io::DiskIo, disk_space::DiskSpace, network::Network};

/// 可被卡片動作改變的設定鍵：宿主推送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &[
    "show_free",
    "disk_space_display_style",
    "network_display_style",
    "decimal_bits",
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    DiskIo,
    DiskSpace,
    Network,
}

impl Mode {
    /// 不認得的值退回第一個註冊模式。
    fn parse(value: &str) -> Self {
        match value {
            "disk-space" => Self::DiskSpace,
            "network" => Self::Network,
            _ => Self::DiskIo,
        }
    }
}

/// 磁碟與網路小工具實例狀態。
#[derive(Debug, Default)]
pub struct IoNetworkWidget {
    config_memory: ConfigMemory,
    mode: Mode,
    disk_io: DiskIo,
    disk_space: DiskSpace,
    network: Network,
    /// 最近一筆批次的時間：宿主在同一次呼叫中先送 `on_telemetry` 再送沒有時間戳的 `on_performance`
    batch_ms: u64,
}

impl IoNetworkWidget {
    fn apply_config(&mut self, config: &str) {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        for (key, value) in config.lines().filter_map(|line| line.split_once('=')) {
            let (key, value) = (key.trim(), value.trim().trim_matches('"'));
            if key == "mode" {
                let mode = Mode::parse(value);
                if mode != self.mode {
                    self.mode = mode;
                    match mode {
                        Mode::DiskIo => self.disk_io.reset_live(),
                        Mode::DiskSpace => self.disk_space.reset_live(),
                        Mode::Network => self.network.reset_live(),
                    }
                }
            }
            self.disk_io.configure(key, value);
            self.disk_space.configure(key, value);
            self.network.configure(key, value);
        }
    }
}

impl Widget for IoNetworkWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.io-network"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.disk_space.restore();
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        self.batch_ms = batch.timestamp_ms;
        match self.mode {
            // 磁碟活動的資料隨 `on_performance` 送達，這裡只推進等待的計時
            Mode::DiskIo => self.disk_io.tick(batch.timestamp_ms),
            Mode::DiskSpace => self.disk_space.on_telemetry(batch),
            Mode::Network => self.network.on_telemetry(batch),
        }
    }

    fn on_performance(&mut self, batch: &PerformanceBatch) -> bool {
        self.mode == Mode::DiskIo && self.disk_io.on_performance(batch, self.batch_ms)
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        // 動作只作用於目前模式：看不見的模式不會被改動
        match self.mode {
            Mode::DiskIo => false,
            Mode::DiskSpace => self.disk_space.on_action(action_id),
            Mode::Network => self.network.on_action(action_id),
        }
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match self.mode {
            Mode::DiskIo => self.disk_io.render(ctx.size),
            Mode::DiskSpace => self.disk_space.render(ctx.size),
            Mode::Network => self.network.render(ctx.size),
        }
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut nodes = self.on_render(ctx).to_flat_nodes();
        fit_rows_to_content(&mut nodes);
        nodes
    }
}

/// 直欄中的列與子欄預設會平分剩餘高度，使標題隨內容多寡上下漂移；
/// 改為只取內容高度，剩餘高度全數留給走勢圖、圓環、`Spacer` 與以 `with_flex_share` 標明的列。
fn fit_rows_to_content(nodes: &mut [FlatUiNode]) {
    let columns: Vec<u32> = nodes
        .iter()
        .filter(|n| matches!(n.kind, FlatNodeKind::VStack))
        .map(|n| n.id)
        .collect();
    for node in nodes {
        if matches!(node.kind, FlatNodeKind::HStack | FlatNodeKind::VStack)
            && !node.style.flex_basis_zero
            && node.parent.is_some_and(|p| columns.contains(&p))
        {
            node.style.flex_grow = 0.0;
        }
    }
}

deskkit_sdk::export_widget!(IoNetworkWidget);

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
