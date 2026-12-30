//! 輸出裝置的選擇：裝置按鈕、卡片內的清單，以及切換的狀態（兩種模式共用）。
//!
//! 按鈕的動作直接帶宿主的裝置代碼（`set_device:<代碼>`），不用清單順序：清單在按下的同時改變，
//! 也不會切到別的裝置。小工具只送出目前清單裡有的代碼，宿主再以 Windows 當下的清單檢查一次。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_PADDING_DIP, FONT_SECONDARY_MIN_DIP, FlatNodeKind, FlatUiNode, FrameContext,
    SemanticColor, UiNode, WidgetSize, host_open_uri,
};

use crate::panel::{self, Detail, ROW_DIP, ROW_GAP_DIP, TALL_ROW_DIP};
use crate::shared::{MixerDevice, card, column, icon_button, label, name_with_suffix, row, value};

/// 改用某個裝置的動作前綴，後面接宿主的裝置代碼。
pub const SET_DEVICE: &str = "set_device:";
/// 打開卡片內的裝置清單。
pub const OPEN: &str = "outputs_open";
/// 不選擇、回到原來的畫面。
const CLOSE: &str = "outputs_close";
/// 清單的上一頁與下一頁。
const PREV_PAGE: &str = "outputs_prev";
const NEXT_PAGE: &str = "outputs_next";
/// 宿主附在裝置清單後面的標記：剛才的切換沒有成功。
const FAILED_MARK: &str = "!switch-failed";
/// 「無法切換」顯示多久。
const FAILED_SHOWN_MS: u64 = 4_000;
/// 裝置按鈕內，文字以外的寬度 (DIP)：左側圖示與間距 32，右側內距 10。
const LABEL_INSET_DIP: f32 = 42.0;
/// 沒有圖示的按鈕內，文字以外的寬度 (DIP)。
const NAME_INSET_DIP: f32 = 22.0;
/// 清單標題列的高度 (DIP)。
const HEADER_DIP: f32 = 28.0;
/// 標題列左右圖示鍵的寬度 (DIP)。
const HEADER_KEY_DIP: f32 = 28.0;
/// 頁數「1/2」的寬度 (DIP)。
const PAGE_COUNT_DIP: f32 = 30.0;
/// 名稱與圖示後面表示「可以選擇」的小箭頭。
const CHEVRON: &str = "\u{25be}";

/// 拆出宿主附上的「切換失敗」標記；回傳（裝置清單, 是否失敗）。
#[must_use]
pub fn split_failed(raw: &str) -> (&str, bool) {
    raw.trim()
        .strip_suffix(FAILED_MARK)
        .map_or((raw, false), |list| (list.trim_end_matches(';'), true))
}

/// 卡片內的裝置清單與進行中的切換。
#[derive(Debug, Default)]
pub struct OutputPicker {
    open: bool,
    /// 從使用中的裝置所在的那一頁翻了幾頁；往前為負
    turned: i32,
    /// 已送出、還沒收到結果的切換；值為是否從卡片內的清單選的
    requested: Option<bool>,
    failed: bool,
    /// 開始顯示「無法切換」的時間（失敗後的第一批遙測）
    failed_since_ms: Option<u64>,
}

impl OutputPicker {
    /// 清單是否正在顯示；只剩一個裝置時沒有東西可選，不顯示。
    #[must_use]
    pub const fn is_open(&self, devices: &[MixerDevice]) -> bool {
        self.open && devices.len() > 1
    }

    /// 最近的切換失敗，正在說明「無法切換」。
    #[must_use]
    pub const fn failed(&self) -> bool {
        self.failed
    }

    /// 關閉清單（切換顯示內容時）。
    pub fn close(&mut self) {
        self.open = false;
    }

    /// 處理裝置相關的動作；不是這裡的動作時回傳 `None`，否則回傳是否需要重繪。
    ///
    /// 改用裝置時勾號立刻移過去，再請宿主切換；實際結果隨下一份清單回來。
    pub fn on_action(&mut self, action_id: &str, devices: &mut [MixerDevice]) -> Option<bool> {
        match action_id {
            OPEN => {
                self.open = devices.len() > 1;
                self.turned = 0;
                self.clear_failure();
                Some(self.open)
            }
            CLOSE => {
                self.clear_failure();
                Some(std::mem::take(&mut self.open))
            }
            PREV_PAGE | NEXT_PAGE => {
                self.turned += if action_id == NEXT_PAGE { 1 } else { -1 };
                Some(self.open)
            }
            _ => {
                let id = action_id.strip_prefix(SET_DEVICE)?;
                Some(self.choose(id, devices))
            }
        }
    }

    fn choose(&mut self, id: &str, devices: &mut [MixerDevice]) -> bool {
        let Some(active) = devices.iter().find(|d| d.id == id).map(|d| d.is_default) else {
            return false;
        };
        self.clear_failure();
        let from_list = std::mem::take(&mut self.open);
        if active {
            // 卡片上已經是它：仍請宿主確認，Windows 只換了一半時才修得回來；沒有要改時宿主不做事
            self.request(id, from_list);
            return from_list;
        }
        for device in devices.iter_mut() {
            device.is_default = device.id == id;
        }
        self.request(id, from_list);
        true
    }

    fn request(&mut self, id: &str, from_list: bool) {
        self.requested = Some(from_list);
        let _ = host_open_uri(&format!("deskkit-action://audio/set-default?{id}"));
    }

    /// 收到宿主的裝置清單：失敗時（勾號已隨清單回到原來的裝置）回到選擇的地方並說明。
    pub fn on_devices(&mut self, devices: &[MixerDevice], failed: bool) {
        if let Some(from_list) = self.requested.take() {
            if failed {
                self.failed = true;
                self.failed_since_ms = None;
                self.open = from_list;
            }
        }
        if devices.len() <= 1 {
            self.open = false;
        }
    }

    /// 遙測的時間：到期後收掉「無法切換」；回傳是否需要重繪。
    pub fn tick(&mut self, now_ms: u64) -> bool {
        if !self.failed {
            return false;
        }
        let since = *self.failed_since_ms.get_or_insert(now_ms);
        let expired = now_ms.saturating_sub(since) >= FAILED_SHOWN_MS;
        if expired {
            self.clear_failure();
        }
        expired
    }

    fn clear_failure(&mut self) {
        self.failed = false;
        self.failed_since_ms = None;
    }

    /// 清單標題：「輸出裝置」，切換失敗時短暫改為「無法切換」。
    #[must_use]
    pub fn title(&self) -> UiNode {
        if self.failed {
            label(
                "無法切換",
                FONT_SECONDARY_MIN_DIP,
                600,
                SemanticColor::Warning,
            )
        } else {
            label(
                "輸出裝置",
                FONT_SECONDARY_MIN_DIP,
                600,
                SemanticColor::Secondary,
            )
        }
    }

    /// 裝置清單：關閉、標題與翻頁在上，每個裝置一顆按鈕。
    ///
    /// `above` 與 `below` 是四格高的卡片留在清單上方與底部的內容與高度：
    /// 選裝置時仍看得到正在播什麼與音量，也按得到控制鍵。
    #[must_use]
    pub fn render(
        &self,
        ctx: &FrameContext,
        devices: &[MixerDevice],
        above: Option<(UiNode, f32)>,
        below: Option<(UiNode, f32)>,
    ) -> UiNode {
        let width = ctx.width_dip - 2.0 * CARD_PADDING_DIP;
        // 四格高的窄卡片每台兩行：名稱與音量
        let tall = ctx.size == WidgetSize::Tall2x4;
        let row_dip = if tall { TALL_ROW_DIP } else { ROW_DIP };
        // 四格寬、兩格高與六格寬的卡片一欄放不下時分成兩欄
        let wide = matches!(ctx.size, WidgetSize::Medium4x2 | WidgetSize::XLarge6x4);
        // 清單能用的高度：扣掉上下的內容、分隔線、標題列與之間的距離
        let taken = above.as_ref().map_or(0.0, |(_, dip)| dip + 1.0);
        let whole = ctx.height_dip - 2.0 * CARD_PADDING_DIP - taken - HEADER_DIP - 4.0 * GAP_DIP;
        let count = |room: f32, gap: f32| {
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            let rows = ((room + gap) / (row_dip + gap)) as usize;
            rows.clamp(MIN_ROWS, MAX_ROWS)
        };
        let one_page = |rows: usize| devices.len() <= if wide { 2 * rows } else { rows };
        let (mut room, mut rows) = (whole, count(whole, GAP_DIP));
        // 底部的控制鍵：只有它會害清單多翻一頁時才不留；放不下時列與列先貼近一點
        let below = below.filter(|(_, dip)| {
            let left = whole - dip - GAP_DIP;
            let (loose, tight) = (count(left, GAP_DIP), count(left, 0.0));
            if one_page(rows) && !one_page(tight) {
                return false;
            }
            room = left;
            rows = if devices.len() <= loose { loose } else { tight };
            true
        });
        let columns = if wide && devices.len() > rows { 2 } else { 1 };
        let per_page = rows * columns;
        let pages = devices.len().div_ceil(per_page).max(1);
        let active = devices.iter().position(|d| d.is_default).unwrap_or(0);
        let page = turned_page(active / per_page, self.turned, pages);
        let key = |action: &str, icon: &str| {
            icon_button(action, icon)
                .with_size_hint(HEADER_DIP)
                .with_width(HEADER_KEY_DIP)
        };
        let mut header = vec![key(CLOSE, "close:plain")];
        // 2×2 與 2×4 的標題列放不下標題與翻頁：平時留翻頁，要說明「無法切換」時留標題
        let small = width < NARROW_LIST_DIP;
        if pages == 1 || !small || self.failed {
            header.push(self.title().with_flex_share(1.0));
        } else {
            header.push(UiNode::Spacer);
        }
        if pages > 1 && !(small && self.failed) {
            let count = value(
                format!("{}/{pages}", page + 1),
                FONT_SECONDARY_MIN_DIP,
                600,
                SemanticColor::Secondary,
            );
            header.extend([
                key(PREV_PAGE, "chevron_left:plain"),
                row(0.0, vec![UiNode::Spacer, count, UiNode::Spacer]).with_width(PAGE_COUNT_DIP),
                key(NEXT_PAGE, "chevron_right:plain"),
            ]);
        }
        let columns_f = if columns == 2 { 2.0 } else { 1.0 };
        let column_width = (width - COLUMN_GAP_DIP * (columns_f - 1.0)) / columns_f;
        // 和收合時同樣的欄位；最窄的欄只寫名稱，勾號已經標示使用中
        let line = |idx: usize, device: &MixerDevice| match column_width {
            _ if tall => panel::tall_row(device, column_width),
            w if w < DETAIL_MIN_DIP => device_button(device, w, ROW_DIP),
            w if w < LEVEL_MIN_DIP => panel::block(idx, device, w, Detail::Mute),
            w if w < WIDE_MIN_DIP => panel::block(idx, device, w, Detail::Level),
            w => panel::block(idx, device, w, Detail::Wide),
        };
        let shown: Vec<(usize, &MixerDevice)> = devices
            .iter()
            .enumerate()
            .skip(page * per_page)
            .take(per_page)
            .collect();
        // 底部有控制鍵時清單只在中段：台數少就拉開，台數多就貼近
        #[allow(clippy::cast_precision_loss)]
        let gap = if below.is_some() {
            let lines = devices.len().min(rows) as f32;
            ((room - GAP_DIP - lines * row_dip) / (lines - 1.0).max(1.0)).clamp(0.0, LOOSE_GAP_DIP)
        } else {
            GAP_DIP
        };
        let mut lists: Vec<UiNode> = shown
            .chunks(rows)
            .map(|part| {
                let lines = part.iter().map(|(idx, device)| line(*idx, device));
                column(gap, lines.collect())
            })
            .collect();
        while lists.len() < columns {
            lists.push(column(0.0, Vec::new()).with_width(column_width));
        }
        let list = if columns == 1 {
            column(0.0, lists)
        } else {
            row(COLUMN_GAP_DIP, lists)
        };
        let mut items = Vec::with_capacity(6);
        if let Some((node, _)) = above {
            items.extend([node, UiNode::divider()]);
        }
        items.extend([row(2.0, header), list, UiNode::Spacer]);
        items.extend(below.map(|(node, _)| node));
        card(GAP_DIP, items)
    }
}

/// 從第 `start` 頁翻 `turned` 頁後的頁數（從 0 起算），頭尾相接。
fn turned_page(start: usize, turned: i32, pages: usize) -> usize {
    let wrap = |value: i64| usize::try_from(value).unwrap_or(0);
    let pages = i64::try_from(pages.max(1)).unwrap_or(1);
    let start = i64::try_from(start).unwrap_or(0);
    wrap((start + i64::from(turned)).rem_euclid(pages))
}

/// 清單比這更窄時，標題列只放得下標題或翻頁其中之一。
const NARROW_LIST_DIP: f32 = 200.0;
/// 一欄最少與最多幾個裝置。
const MIN_ROWS: usize = 3;
const MAX_ROWS: usize = 6;
const GAP_DIP: f32 = ROW_GAP_DIP;
/// 裝置少時，列與列之間最多拉開到這麼寬 (DIP)。
const LOOSE_GAP_DIP: f32 = 16.0;
const COLUMN_GAP_DIP: f32 = 10.0;
/// 一欄至少這麼寬才放得下靜音鍵與百分比、音量條，以及每台的加減鍵。
const DETAIL_MIN_DIP: f32 = 200.0;
const LEVEL_MIN_DIP: f32 = 280.0;
const WIDE_MIN_DIP: f32 = 400.0;

/// 一個裝置的按鈕：使用中為勾號，其餘為裝置圖示；名稱過長時只縮短名稱的尾端。
#[must_use]
pub fn device_button(device: &MixerDevice, width: f32, height: f32) -> UiNode {
    UiNode::Button {
        action_id: format!("{SET_DEVICE}{}", device.id),
        label: name_with_suffix(
            &device.name,
            "",
            width - LABEL_INSET_DIP,
            FONT_SECONDARY_MIN_DIP,
        )
        .trim_end()
        .to_string(),
        icon: Some(
            // 沒有底色的列：勾號或圖示加名稱，滑鼠移上去才浮現按鈕
            format!(
                "{}:plain",
                if device.is_default {
                    "check"
                } else {
                    device.icon()
                }
            ),
        ),
    }
    .with_size_hint(height)
    .with_width(width)
}

/// 目前輸出裝置的名稱按鈕（名稱後面接小箭頭），按下打開清單。
#[must_use]
pub fn name_button(name: &str, width: f32, height: f32) -> UiNode {
    UiNode::Button {
        action_id: OPEN.to_string(),
        label: name_with_suffix(
            name,
            CHEVRON,
            width - NAME_INSET_DIP,
            FONT_SECONDARY_MIN_DIP,
        ),
        icon: None,
    }
    .with_size_hint(height)
}

/// 打開清單的小按鈕：目前裝置的種類圖示加小箭頭，和靜音用的喇叭分得開；
/// 沒有其他裝置可選時為 `None`。
#[must_use]
pub fn output_key(devices: &[MixerDevice]) -> Option<UiNode> {
    if devices.len() <= 1 {
        return None;
    }
    let current = devices.iter().find(|d| d.is_default);
    Some(
        UiNode::Button {
            action_id: OPEN.to_string(),
            label: CHEVRON.to_string(),
            icon: Some(
                current
                    .map_or("speaker", MixerDevice::kind_icon)
                    .to_string(),
            ),
        }
        .with_width(OUTPUT_KEY_DIP),
    )
}

/// 輸出裝置按鈕的寬度 (DIP)。
pub const OUTPUT_KEY_DIP: f32 = 54.0;

/// 只列得下 `max` 個時要列哪些：依清單順序，但使用中的裝置一定在內。
#[must_use]
pub fn shown_devices(devices: &[MixerDevice], max: usize) -> Vec<usize> {
    let mut shown: Vec<usize> = (0..devices.len().min(max)).collect();
    if let Some(active) = devices.iter().position(|d| d.is_default)
        && active >= max
        && let Some(last) = shown.last_mut()
    {
        *last = active;
    }
    shown
}

/// 替裝置相關的按鈕加上螢幕閱讀器的名稱。
pub fn name_buttons(flat: &mut [FlatUiNode], devices: &[MixerDevice]) {
    let current = devices.iter().find(|d| d.is_default);
    for node in flat {
        let FlatNodeKind::Button {
            action_id, icon, ..
        } = &node.kind
        else {
            continue;
        };
        let name = match action_id.as_str() {
            OPEN => Some(current.map_or_else(
                || "選擇輸出裝置".to_string(),
                |d| format!("選擇輸出裝置，目前是 {}", d.name),
            )),
            CLOSE => Some("關閉裝置清單".to_string()),
            // 靜音鍵的圖示也可能是裝置種類：朗讀按下後的結果
            "toggle_mute" => Some(
                if icon
                    .as_deref()
                    .is_some_and(|i| i.starts_with("speaker_mute"))
                {
                    "取消靜音"
                } else {
                    "靜音"
                }
                .to_string(),
            ),
            PREV_PAGE => Some("上一頁".to_string()),
            NEXT_PAGE => Some("下一頁".to_string()),
            id => {
                if let Some(id) = id.strip_prefix(SET_DEVICE) {
                    devices.iter().find(|d| d.id == id).map(|d| {
                        if d.is_default {
                            let muted = if d.muted { "，靜音" } else { "" };
                            format!("{}，使用中，{}{muted}", d.name, d.value_text())
                        } else {
                            format!("改用 {}", d.name)
                        }
                    })
                } else if let Some(idx) = id.strip_prefix("toggle_mute:") {
                    let device = idx.parse().ok().and_then(|i: usize| devices.get(i));
                    device.map(|d| {
                        if d.muted {
                            format!("取消 {} 的靜音", d.name)
                        } else {
                            format!("將 {} 靜音", d.name)
                        }
                    })
                } else if let Some((action, idx)) = id.split_once(':') {
                    let device = idx.parse().ok().and_then(|i: usize| devices.get(i));
                    device.and_then(|d| match action {
                        "vol_up" => Some(format!("提高 {} 的音量", d.name)),
                        "vol_down" => Some(format!("降低 {} 的音量", d.name)),
                        _ => None,
                    })
                } else {
                    None
                }
            }
        };
        if name.is_some() {
            node.accessible_label = name;
        }
    }
}

#[cfg(test)]
mod tests;
