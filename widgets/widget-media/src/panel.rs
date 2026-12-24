//! 大尺寸共用的區塊：輸出裝置面板、事實列、快速設定與分隔線。
//!
//! 裝置一台一列、沒有底色：圖示、名稱、類型與音量各在固定的欄位，每台左右對齊，使用中的打勾。
//! 音量條與「− / + / 靜音」只在需要調整每台音量的卡片出現；放不下時最後一列打開完整清單。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
};

use crate::outputs::{self, OutputPicker};
use crate::shared::{DeviceKind, MixerDevice, column, icon_button, label, row, value};

/// 直接設定主音量的動作前綴，後面接百分比。
pub const PRESET: &str = "volume_preset:";
/// 快速設定的音量；不含 100%，避免誤按時突然很大聲。
const PRESETS: [u8; 4] = [20, 40, 60, 80];
/// 裝置按鈕與快速設定鍵的高度 (DIP)。
const ROW_DIP: f32 = 28.0;
/// 裝置列小圖示鍵的寬度 (DIP)。
const KEY_DIP: f32 = 26.0;
/// 裝置列內欄位的間距 (DIP)。
const CELL_GAP_DIP: f32 = 4.0;
/// 第二行（類型與音量條）的高度 (DIP)。
const LEVEL_DIP: f32 = 16.0;
/// 名稱從列首算起的位置 (DIP)：宿主的按鈕在圖示後面留的空間；第二行對齊這裡。
const NAME_LEFT_DIP: f32 = 32.0;
/// 類型的欄寬 (DIP)：最長的「音訊輸出」。
const KIND_DIP: f32 = 50.0;
/// 一列完整寫法中，名稱的欄寬 (DIP)。
const WIDE_NAME_DIP: f32 = 190.0;
/// 標題列與下方間距的高度 (DIP)。
pub const TITLE_DIP: f32 = 24.0;
/// 百分比的固定寬度 (DIP)：數字變動時音量條長度不變。
const VALUE_DIP: f32 = 36.0;
/// 區塊之間（含分隔線）最少需要的高度 (DIP)。
pub const SECTION_DIP: f32 = 13.0;

/// 拉開裝置間距前先留給區塊間距的高度 (DIP)。
const SPARE_DIP: f32 = 26.0;

/// 每台裝置寫多少。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    /// 名稱、類型與音量
    Plain,
    /// 名稱、靜音鍵與音量（窄欄）
    Mute,
    /// 名稱、「− / + / 靜音」與音量
    Keys,
    /// 同 `Keys`，第二行是類型與音量條
    Bars,
    /// 全寬一列：名稱、類型、音量條、「− / + / 靜音」與音量
    Wide,
}

impl Detail {
    /// (一台的高度, 間距)
    const fn metrics(self) -> (f32, f32) {
        match self {
            Self::Bars => (ROW_DIP + LEVEL_DIP, 6.0),
            _ => (ROW_DIP, 4.0),
        }
    }

    /// 音量條放不下時只留按鍵。
    fn fitting(self, count: usize, height: f32) -> Self {
        if self == Self::Bars && self.height(count) > height {
            Self::Keys
        } else {
            self
        }
    }

    /// 用多出來的高度把間距拉開，最多加 8 DIP，並留一些給上方的分隔線。
    #[allow(clippy::cast_precision_loss)]
    fn gap(self, count: usize, height: f32) -> f32 {
        let spare = (height - SPARE_DIP - self.height(count)).max(0.0);
        self.metrics().1 + (spare / count.saturating_sub(1).max(1) as f32).min(8.0)
    }

    #[allow(clippy::cast_precision_loss)]
    fn height(self, count: usize) -> f32 {
        let (each, gap) = self.metrics();
        each + (each + gap) * count.saturating_sub(1) as f32
    }
}

/// 裝置種類；Windows 沒有明確回報時不猜是喇叭。
#[must_use]
pub const fn kind_text(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Speaker => "音訊輸出",
        DeviceKind::Headset => "耳機",
        DeviceKind::Display => "螢幕",
    }
}

/// 使用中、靜音或待用。
#[must_use]
pub const fn state_text(device: &MixerDevice) -> &'static str {
    match (device.is_default, device.muted) {
        (true, true) => "使用中 · 靜音",
        (true, false) => "使用中",
        (false, true) => "靜音",
        (false, false) => "未使用",
    }
}

/// 區塊之間的髮絲線，上下平分剩餘空間。
pub fn section_break(items: &mut Vec<UiNode>) {
    items.extend([UiNode::Spacer, UiNode::divider(), UiNode::Spacer]);
}

/// 「標題 …… 數值」一列。
#[must_use]
pub fn heading(title: UiNode, trailing: Option<UiNode>) -> UiNode {
    let mut children = vec![title, UiNode::Spacer];
    children.extend(trailing);
    row(8.0, children)
}

/// 事實列：說明在左、內容靠右；內容過長時由排版引擎省略。
#[must_use]
pub fn fact(name: &str, content: impl Into<String>) -> UiNode {
    row(
        10.0,
        vec![
            value(name, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Tertiary),
            UiNode::Spacer,
            label(content, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Primary),
        ],
    )
}

/// 快速設定：四個常用音量，一次按到位。
#[must_use]
pub fn presets() -> UiNode {
    row(
        6.0,
        PRESETS
            .iter()
            .map(|pct| {
                UiNode::Button {
                    action_id: format!("{PRESET}{pct}"),
                    label: format!("{pct}%"),
                    icon: None,
                }
                .with_size_hint(ROW_DIP)
                .with_flex_share(1.0)
            })
            .collect(),
    )
}

/// 快速設定的動作換成拖曳滑桿的載荷；不是快速設定時為 `None`。
#[must_use]
pub fn preset_payload(action_id: &str) -> Option<String> {
    let pct = action_id.strip_prefix(PRESET)?.parse::<u8>().ok()?;
    Some(format!("pos:{}:0.5", f32::from(pct.min(100)) / 100.0))
}

/// 輸出裝置面板：標題列（右邊可放主音量）與裝置。`height` 是整個面板可用的高度。
/// 只有一台時沒有東西可選，寫出它的種類與狀態。
#[must_use]
pub fn output_panel(
    picker: &OutputPicker,
    devices: &[MixerDevice],
    width: f32,
    height: f32,
    trailing: Option<UiNode>,
    detail: Detail,
) -> Option<UiNode> {
    let blocks = match devices {
        [] => return None,
        [only] => column(
            8.0,
            vec![
                fact("名稱", only.name.clone()),
                fact("類型", kind_text(only.kind)),
                fact("狀態", state_text(only)),
            ],
        ),
        all => device_blocks(all, width, height - TITLE_DIP, detail),
    };
    Some(column(6.0, vec![heading(picker.title(), trailing), blocks]))
}

/// 每台裝置一列；放不下時最後一列打開完整的清單。
#[must_use]
fn device_blocks(devices: &[MixerDevice], width: f32, height: f32, detail: Detail) -> UiNode {
    let detail = detail.fitting(devices.len(), height);
    let (each, gap) = detail.metrics();
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    let rows = (((height + gap) / (each + gap)) as usize).max(2);
    let overflow = devices.len() > rows;
    let max = if overflow { rows - 1 } else { devices.len() };
    let shown = outputs::shown_devices(devices, max);
    let mut nodes = blocks(devices, &shown, width, detail);
    if overflow {
        nodes.push(more_key(devices.len() - shown.len(), width));
    }
    column(detail.gap(nodes.len(), height), nodes)
}

fn blocks(devices: &[MixerDevice], shown: &[usize], width: f32, detail: Detail) -> Vec<UiNode> {
    shown
        .iter()
        .filter_map(|&idx| Some(block(idx, devices.get(idx)?, width, detail)))
        .collect()
}

/// 兩欄清單的左欄與右欄，依清單順序先左後右；一欄最多 `rows` 台。
#[must_use]
pub fn two_columns(
    devices: &[MixerDevice],
    width: f32,
    height: f32,
    rows: usize,
) -> (UiNode, UiNode) {
    let overflow = devices.len() > 2 * rows;
    let shown = outputs::shown_devices(devices, 2 * rows - usize::from(overflow));
    let per_column = devices.len().min(2 * rows).div_ceil(2);
    let detail = Detail::Mute;
    let mut left = blocks(devices, &shown, width, detail);
    if overflow {
        left.push(more_key(devices.len() - shown.len(), width));
    }
    let right = left.split_off(per_column);
    let gap = detail.gap(per_column, height);
    (
        column(gap, left).with_width(width),
        column(gap, right).with_width(width),
    )
}

/// 2×4 最多列出的裝置數。
const TALL_ROWS: usize = 3;

/// 2×4 的輸出裝置：按下改用；其他裝置在下方寫自己的音量，使用中的就是主音量。
/// 放不下時最後一列打開完整的清單；只有一台時寫出它的類型與狀態。
#[must_use]
pub fn tall_panel(picker: &OutputPicker, devices: &[MixerDevice], width: f32) -> UiNode {
    if let [only] = devices {
        return column(
            6.0,
            vec![
                label(&only.name, FONT_BODY_MIN_DIP, 500, SemanticColor::Primary),
                fact("類型", kind_text(only.kind)),
                fact("狀態", state_text(only)),
            ],
        );
    }
    let overflow = devices.len() > TALL_ROWS;
    let shown = outputs::shown_devices(devices, TALL_ROWS - usize::from(overflow));
    let mut rows: Vec<UiNode> = shown
        .iter()
        .filter_map(|&idx| {
            let dev = devices.get(idx)?;
            let button = outputs::device_button(dev, width, ROW_DIP, false);
            if dev.is_default {
                return Some(button);
            }
            let indent = column(0.0, Vec::new()).with_width(NAME_LEFT_DIP);
            let level = column(0.0, vec![level_bar(dev)]).with_flex_share(1.0);
            Some(column(
                0.0,
                vec![button, row(0.0, vec![indent, level, level_text(dev)])],
            ))
        })
        .collect();
    if overflow {
        rows.push(more_key(devices.len() - shown.len(), width));
    }
    column(6.0, vec![picker.title(), column(8.0, rows)])
}

/// 「其他 N 台裝置」：打開完整的清單。
#[must_use]
pub fn more_key(hidden: usize, width: f32) -> UiNode {
    UiNode::Button {
        action_id: outputs::OPEN.to_string(),
        label: if width < 160.0 {
            format!("其他 {hidden} 台")
        } else {
            format!("其他 {hidden} 台裝置")
        },
        icon: Some("more:plain".to_string()),
    }
    .with_size_hint(ROW_DIP)
    .with_width(width)
}

fn key(action: &str, idx: usize, icon: &str) -> UiNode {
    icon_button(format!("{action}:{idx}"), &format!("{icon}:plain"))
        .with_size_hint(ROW_DIP)
        .with_width(KEY_DIP)
}

fn mute_key(idx: usize, dev: &MixerDevice) -> UiNode {
    key(
        "toggle_mute",
        idx,
        if dev.muted { "speaker_mute" } else { "speaker" },
    )
}

/// 裝置自己的音量條：使用中為強調色，其餘為中性色。
#[must_use]
pub fn level_bar(dev: &MixerDevice) -> UiNode {
    UiNode::ProgressBar {
        label: String::new(),
        ratio: dev.ratio(),
        value_text: String::new(),
        color: if dev.is_default {
            SemanticColor::Accent
        } else {
            SemanticColor::Secondary
        },
    }
}

/// 靠右、欄寬固定的音量文字；使用中的那一台較醒目。
#[must_use]
pub fn level_text(dev: &MixerDevice) -> UiNode {
    let (weight, color) = if dev.is_default {
        (600, SemanticColor::Primary)
    } else {
        (500, SemanticColor::Secondary)
    };
    crate::shared::trailing_value(
        value(dev.value_text(), FONT_SECONDARY_MIN_DIP, weight, color),
        VALUE_DIP,
    )
}

fn kind_cell(dev: &MixerDevice) -> UiNode {
    let text = label(
        kind_text(dev.kind),
        FONT_CAPTION_MIN_DIP,
        500,
        SemanticColor::Tertiary,
    );
    row(0.0, vec![text]).with_width(KIND_DIP)
}

/// 一台裝置。按下名稱改用；名稱、類型、音量條與百分比在每一列都是同一個位置。
fn block(idx: usize, dev: &MixerDevice, width: f32, detail: Detail) -> UiNode {
    let keys = |with_volume: bool| {
        let mut keys = Vec::with_capacity(3);
        if with_volume {
            keys.push(key("vol_down", idx, "vol_down"));
            keys.push(key("vol_up", idx, "vol_up"));
        }
        keys.push(mute_key(idx, dev));
        keys
    };
    // (名稱與百分比之間的欄位, 這些欄位的總寬)；`Wide` 的名稱是固定欄寬，其餘給音量條
    let key_dip = KEY_DIP + CELL_GAP_DIP;
    let (cells, used) = match detail {
        Detail::Plain => (vec![kind_cell(dev)], KIND_DIP + CELL_GAP_DIP),
        Detail::Mute => (keys(false), key_dip),
        Detail::Keys | Detail::Bars => (keys(true), 3.0 * key_dip),
        Detail::Wide => {
            let mut cells = vec![
                kind_cell(dev),
                column(0.0, vec![level_bar(dev)]).with_flex_share(1.0),
            ];
            cells.extend(keys(true));
            (cells, width - WIDE_NAME_DIP - VALUE_DIP - CELL_GAP_DIP)
        }
    };
    let name_dip = width - used - VALUE_DIP - CELL_GAP_DIP;
    let mut line = vec![outputs::device_button(dev, name_dip, ROW_DIP, false)];
    line.extend(cells);
    line.push(level_text(dev));
    let line = row(CELL_GAP_DIP, line);
    if detail != Detail::Bars {
        return line;
    }
    column(
        0.0,
        vec![
            line,
            row(
                0.0,
                vec![
                    column(0.0, Vec::new()).with_width(NAME_LEFT_DIP),
                    kind_cell(dev),
                    column(0.0, vec![level_bar(dev)]).with_flex_share(1.0),
                    column(0.0, Vec::new()).with_width(VALUE_DIP + CELL_GAP_DIP),
                ],
            ),
        ],
    )
}

/// 區塊標題的文字。
#[must_use]
pub fn section_title(text: &str) -> UiNode {
    label(text, FONT_BODY_MIN_DIP, 600, SemanticColor::Secondary)
}
