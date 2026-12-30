//! 音量的小尺寸版面（1×2、2×1、2×4），以及所有尺寸共用的「沒有音量可調」畫面。

use deskkit_sdk::{
    FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize, empty_state,
};

use super::{ActiveOutput, VolumeMixerMode, mute_state_icon};
use crate::panel;
use crate::shared::{
    card, centered, column, icon_button, label, row, slim_card, value, volume_color,
};

/// 1×2 加減鍵的高度 (DIP)。
const ROCKER_DIP: f32 = 34.0;
/// 1×2 與 2×1 靜音鍵的邊長 (DIP)。
const SLIM_MUTE_DIP: f32 = 24.0;

impl VolumeMixerMode {
    /// 1×2：像音量搖桿，上為加、下為減，中間是百分比與輸出裝置的圖示（按下靜音）。
    pub(super) fn render_narrow(&self, width: f32) -> UiNode {
        let out = self.active_output();
        let key = |action: &str| {
            icon_button(action, action)
                .with_size_hint(ROCKER_DIP)
                .with_width(width)
        };
        // 靜音時為劃線喇叭，否則為輸出裝置的種類
        let kind = match self.selected_device() {
            Some(device) if !out.muted => device.kind_icon(),
            _ => mute_state_icon(out.muted),
        };
        slim_card(
            0.0,
            vec![
                key("vol_up"),
                UiNode::Spacer,
                value(
                    format!("[center]{}", out.value_text()),
                    20.0,
                    600,
                    volume_color(out.muted),
                ),
                centered(
                    icon_button("toggle_mute", &format!("{kind}:plain"))
                        .with_size_hint(28.0)
                        .with_width(width),
                ),
                UiNode::Spacer,
                key("vol_down"),
            ],
        )
    }

    /// 2×1：靜音鍵、裝置名稱與百分比一行，下面是全寬滑桿。
    pub(super) fn render_short(&self) -> UiNode {
        let out = self.active_output();
        let mute = icon_button("toggle_mute", mute_state_icon(out.muted))
            .with_size_hint(SLIM_MUTE_DIP)
            .with_width(SLIM_MUTE_DIP);
        slim_card(
            0.0,
            vec![
                row(
                    6.0,
                    vec![
                        mute,
                        label(
                            &out.name,
                            FONT_SECONDARY_MIN_DIP,
                            500,
                            SemanticColor::Secondary,
                        )
                        .with_flex_share(1.0),
                        value(
                            out.value_text(),
                            FONT_BODY_MIN_DIP,
                            600,
                            volume_color(out.muted),
                        ),
                    ],
                ),
                UiNode::Spacer,
                out.slider(),
            ],
        )
    }

    /// 2×4：上半部為主音量，下半部為輸出裝置清單；只有一台裝置時改放快速設定與裝置資料。
    pub(super) fn render_tall(&self, width: f32) -> UiNode {
        let out = self.active_output();
        if self.devices.len() <= 1 {
            return self.render_tall_single(&out);
        }
        card(
            0.0,
            vec![
                Self::title(),
                Self::hero(&out),
                out.slider(),
                row(8.0, Self::volume_keys(&out, true)),
                UiNode::Spacer,
                panel::tall_panel(&self.outputs, &self.devices, width),
            ],
        )
    }

    /// 沒有音量可調（沒有輸出裝置，或資料還沒來）：只置中說明，不放不能用的滑桿與按鍵。
    pub(super) fn render_empty(&self, out: &ActiveOutput, size: WidgetSize) -> UiNode {
        let icon = |side: u16| UiNode::Image {
            asset_id: format!(
                "icon:{}:tertiary:plain@{side}",
                mute_state_icon(self.no_devices)
            ),
            corner_radius: 0.0,
        };
        let line = |text: &str, size: f32| {
            label(
                format!("[center]{text}"),
                size,
                500,
                SemanticColor::Secondary,
            )
        };
        match size {
            WidgetSize::Narrow1x2 => {
                let lines: &[&str] = if self.no_devices {
                    &["沒有", "輸出裝置"]
                } else {
                    &[&out.name]
                };
                slim_card(
                    0.0,
                    vec![
                        UiNode::Spacer,
                        centered(icon(28)),
                        column(
                            0.0,
                            lines
                                .iter()
                                .map(|text| line(text, FONT_SECONDARY_MIN_DIP))
                                .collect(),
                        ),
                        UiNode::Spacer,
                    ],
                )
            }
            WidgetSize::Short2x1 => slim_card(
                0.0,
                vec![
                    UiNode::Spacer,
                    row(
                        8.0,
                        vec![
                            UiNode::Spacer,
                            icon(24),
                            label(&out.name, FONT_BODY_MIN_DIP, 500, SemanticColor::Secondary),
                            UiNode::Spacer,
                        ],
                    ),
                    UiNode::Spacer,
                ],
            ),
            _ => {
                let hint = self.no_devices.then_some("請接上喇叭或耳機");
                let symbol = mute_state_icon(self.no_devices);
                card(0.0, vec![empty_state(size, symbol, &out.name, hint, None)])
            }
        }
    }
}
