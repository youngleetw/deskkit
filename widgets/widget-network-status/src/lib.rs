//! 官方內建小工具：網路狀態（即時上下傳速度 / 網卡 / Wi-Fi / 延遲 / IP）。

#![forbid(unsafe_code)]

use deskkit_sdk::{FrameContext, UiNode, Widget};

/// 網路狀態小工具實例狀態。
#[derive(Debug, Default)]
pub struct NetworkStatusWidget {
    rx_mbps: f32,
    tx_mbps: f32,
}

impl Widget for NetworkStatusWidget {
    fn on_init(&mut self, _config_json: &str) -> Result<(), String> {
        Ok(())
    }

    fn on_render(&self, _ctx: &FrameContext) -> UiNode {
        UiNode::VStack {
            gap: 8.0,
            padding: 14.0,
            children: vec![
                UiNode::Text {
                    content: "網路狀態".to_string(),
                    size: 13.0,
                    tabular_nums: false,
                },
                UiNode::Text {
                    content: format!("↓ {:.2} MB/s   ↑ {:.2} MB/s", self.rx_mbps, self.tx_mbps),
                    size: 16.0,
                    tabular_nums: true,
                },
            ],
        }
    }
}
