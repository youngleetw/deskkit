//! 官方整合小工具：磁碟與網路（磁碟活動、儲存空間、網路狀態）。
//!
//! 三種模式各自保存狀態並持續接收遙測，因此切換模式後走勢立即可用，也不會混入其他模式的資料；
//! 只有目前模式的變化會要求重繪。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod modes;
mod shared;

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
}

impl IoNetworkWidget {
    fn apply_config(&mut self, config: &str) {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        for (key, value) in config.lines().filter_map(|line| line.split_once('=')) {
            let (key, value) = (key.trim(), value.trim().trim_matches('"'));
            if key == "mode" {
                self.mode = Mode::parse(value);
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
        let disk_space = self.disk_space.on_telemetry(batch);
        let network = self.network.on_telemetry(batch);
        match self.mode {
            Mode::DiskIo => false,
            Mode::DiskSpace => disk_space,
            Mode::Network => network,
        }
    }

    fn on_performance(&mut self, batch: &PerformanceBatch) -> bool {
        self.disk_io.on_performance(batch) && self.mode == Mode::DiskIo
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
