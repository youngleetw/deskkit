//! 音量的 4×4 與 6×4：主音量、快速設定，以及每台輸出裝置自己的音量。
//!
//! 4×4 由上而下是主音量與裝置清單；6×4 上方是橫跨整張卡片的主音量，下方每台裝置一列，
//! 名稱、類型、音量條、按鍵與百分比各在自己的欄位（六台以上改為兩欄清單）。

use deskkit_sdk::{
    CARD_PADDING_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
};

use super::{ActiveOutput, VolumeMixerMode, mute_state_icon};
use crate::panel::{
    self, Detail, SECTION_DIP, fact, kind_text, output_panel, presets, section_break,
    section_title, state_text,
};
use crate::shared::{MixerDevice, card, column, icon_button, label, row};

const CONTENT_DIP: f32 = 304.0;
/// 主音量大數字 (DIP)：各尺寸相同，不隨卡片放大。
const HERO_DIP: f32 = 36.0;
/// 4×4 主音量區塊（標題、大數字與按鍵、滑桿）的高度 (DIP)。
const MASTER_DIP: f32 = 94.0;
/// 6×4 主音量區塊（一列主音量、一列快速設定）的高度 (DIP)。
const WIDE_MASTER_DIP: f32 = 94.0;
/// 6×4 一台一列最多幾台。
const WIDE_ROWS: usize = 5;
/// 快速設定列與上方間距 (DIP)。
const PRESET_DIP: f32 = 34.0;
/// 「− / 靜音 / +」整組寬度 (DIP)。
const KEYS_WIDTH: f32 = 124.0;
/// 6×4 欄與分隔線的間距 (DIP)。
const GUTTER_DIP: f32 = 16.0;

impl VolumeMixerMode {
    /// 主音量的「− / 靜音 / +」：只有圖示、不畫底色，讓大數字與滑桿最醒目。
    fn quiet_keys(out: &ActiveOutput) -> UiNode {
        let key = |action: &str, icon: &str| {
            icon_button(action, &format!("{icon}:plain"))
                .with_size_hint(32.0)
                .with_flex_share(1.0)
        };
        row(
            8.0,
            vec![
                key("vol_down", "vol_down"),
                key("toggle_mute", mute_state_icon(out.muted)),
                key("vol_up", "vol_up"),
            ],
        )
    }

    /// 標題列右邊寫目前的輸出裝置。
    fn master_heading(out: &ActiveOutput) -> UiNode {
        row(
            12.0,
            vec![
                Self::title(),
                UiNode::Spacer,
                label(
                    &out.name,
                    FONT_SECONDARY_MIN_DIP,
                    500,
                    SemanticColor::Secondary,
                ),
            ],
        )
    }

    /// 4×4。
    pub(super) fn render_large(&self, width: f32) -> UiNode {
        let out = self.active_output();
        let mut items = vec![column(
            2.0,
            vec![
                Self::master_heading(&out),
                row(
                    0.0,
                    vec![
                        Self::hero(&out, HERO_DIP),
                        UiNode::Spacer,
                        Self::quiet_keys(&out).with_width(KEYS_WIDTH),
                    ],
                ),
                out.slider(),
            ],
        )];
        let mut height = CONTENT_DIP - MASTER_DIP - SECTION_DIP;
        // 裝置不多時才放快速設定，裝置多時空間留給清單
        if self.devices.len() <= 2 {
            items.push(presets());
            height -= PRESET_DIP;
        }
        if let [only] = self.devices.as_slice() {
            section_break(&mut items);
            items.push(Self::single_facts(only, 8.0));
            items.extend([UiNode::Spacer, Self::single_note()]);
        } else if let Some(panel) = output_panel(
            &self.outputs,
            &self.devices,
            width,
            height,
            None,
            Detail::Bars,
        ) {
            section_break(&mut items);
            items.push(panel);
        }
        card(0.0, items)
    }

    /// 6×4。
    pub(super) fn render_xlarge(&self, width: f32) -> UiNode {
        let out = self.active_output();
        if self.devices.len() <= 1 {
            return self.render_xlarge_single(&out, width);
        }
        let mut items = vec![column(
            6.0,
            vec![
                row(
                    20.0,
                    vec![
                        column(0.0, vec![Self::title(), Self::hero(&out, HERO_DIP)])
                            .with_width(92.0),
                        column(
                            2.0,
                            vec![
                                label(
                                    &out.name,
                                    FONT_SECONDARY_MIN_DIP,
                                    500,
                                    SemanticColor::Secondary,
                                ),
                                out.slider(),
                            ],
                        )
                        .with_flex_share(1.0),
                        Self::quiet_keys(&out).with_width(KEYS_WIDTH),
                    ],
                ),
                presets(),
            ],
        )];
        section_break(&mut items);
        let height = CONTENT_DIP - WIDE_MASTER_DIP - SECTION_DIP;
        if self.devices.len() <= WIDE_ROWS {
            items.extend(output_panel(
                &self.outputs,
                &self.devices,
                width,
                height,
                None,
                Detail::Wide,
            ));
        } else {
            items.push(self.device_grid(width, height));
        }
        card(0.0, items)
    }

    /// 6×4 只有一台裝置：左欄是主音量與快速設定，右欄是裝置資料與說明。
    fn render_xlarge_single(&self, out: &ActiveOutput, width: f32) -> UiNode {
        const LEFT: f32 = 220.0;
        let right_width = width - LEFT - 2.0 * GUTTER_DIP - 1.0;
        // 兩欄都從頂端填到底端；中間只有一條直線，不在空白處畫分隔線
        let master = vec![
            Self::title(),
            Self::hero(out, HERO_DIP),
            out.slider(),
            Self::quiet_keys(out),
            UiNode::Spacer,
            section_title("快速設定"),
            column(0.0, vec![presets()]),
        ];
        let mut right: Vec<UiNode> = self
            .devices
            .first()
            .map(|only| Self::single_facts(only, 32.0))
            .into_iter()
            .collect();
        right.push(UiNode::Spacer);
        right.push(Self::single_note());
        UiNode::HStack {
            gap: GUTTER_DIP,
            padding: CARD_PADDING_DIP,
            children: vec![
                column(18.0, master).with_width(LEFT),
                UiNode::v_divider(),
                column(0.0, right).with_width(right_width),
            ],
        }
    }

    fn single_facts(only: &MixerDevice, gap: f32) -> UiNode {
        column(
            gap,
            vec![
                section_title("輸出裝置"),
                fact("名稱", only.name.clone()),
                fact("類型", kind_text(only.kind)),
                fact("狀態", state_text(only)),
            ],
        )
    }

    /// 只找到一台裝置時：說明其他裝置會出現在哪裡，並可重新掃描。
    fn single_note() -> UiNode {
        column(
            8.0,
            vec![
                label(
                    "接上其他裝置後可在這裡切換",
                    FONT_SECONDARY_MIN_DIP,
                    500,
                    SemanticColor::Tertiary,
                ),
                UiNode::Button {
                    action_id: "refresh_devices".to_string(),
                    label: "重新掃描".to_string(),
                    icon: Some("refresh".to_string()),
                }
                .with_size_hint(28.0),
            ],
        )
    }

    /// 六台以上：兩欄清單，依清單順序先左後右。
    fn device_grid(&self, width: f32, height: f32) -> UiNode {
        let each = (width - 2.0 * GUTTER_DIP - 1.0) / 2.0;
        let (left, right) = panel::two_columns(&self.devices, each, height - panel::TITLE_DIP, 4);
        column(
            6.0,
            vec![
                self.outputs.title(),
                row(GUTTER_DIP, vec![left, UiNode::v_divider(), right]),
            ],
        )
    }

    /// 2×4 只有一台裝置：主音量、快速設定與裝置資料。
    pub(super) fn render_tall_single(&self, out: &ActiveOutput) -> UiNode {
        let preset = |pct: [u8; 2]| {
            row(
                8.0,
                pct.iter()
                    .map(|pct| {
                        UiNode::Button {
                            action_id: format!("{}{pct}", panel::PRESET),
                            label: format!("{pct}%"),
                            icon: None,
                        }
                        .with_size_hint(28.0)
                        .with_flex_share(1.0)
                    })
                    .collect(),
            )
        };
        let mut items = vec![
            Self::title(),
            Self::hero(out, HERO_DIP),
            out.slider(),
            row(8.0, Self::volume_keys(out, true)),
        ];
        section_break(&mut items);
        items.push(column(
            6.0,
            vec![
                section_title("快速設定"),
                preset([20, 40]),
                preset([60, 80]),
            ],
        ));
        if let Some(only) = self.devices.first() {
            section_break(&mut items);
            items.push(column(
                6.0,
                vec![
                    label(&only.name, FONT_BODY_MIN_DIP, 500, SemanticColor::Primary),
                    fact("類型", kind_text(only.kind)),
                    fact("狀態", state_text(only)),
                ],
            ));
        }
        card(0.0, items)
    }
}
