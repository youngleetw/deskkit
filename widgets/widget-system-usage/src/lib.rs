//! 官方內建小工具：系統使用量（CPU / RAM / GPU / Disk / 電池）。

#![forbid(unsafe_code)]

use deskkit_sdk::{FrameContext, UiNode, Widget};

/// 系統使用量小工具實例狀態。
#[derive(Debug, Default)]
pub struct SystemUsageWidget {
    cpu_pct: f32,
    ram_pct: f32,
}

impl Widget for SystemUsageWidget {
    fn on_init(&mut self, _config_json: &str) -> Result<(), String> {
        Ok(())
    }

    fn on_render(&self, _ctx: &FrameContext) -> UiNode {
        UiNode::HStack {
            gap: 12.0,
            padding: 14.0,
            children: vec![
                UiNode::RingGauge {
                    label: "CPU".to_string(),
                    ratio: (self.cpu_pct / 100.0).clamp(0.0, 1.0),
                    value_text: format!("{:.0}%", self.cpu_pct),
                },
                UiNode::RingGauge {
                    label: "RAM".to_string(),
                    ratio: (self.ram_pct / 100.0).clamp(0.0, 1.0),
                    value_text: format!("{:.0}%", self.ram_pct),
                },
            ],
        }
    }
}
