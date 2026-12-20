//! 官方內建小工具：網路狀態（即時上下傳速度 / 雙線自適應曲線 / 單位切換 / 直播隱私模式）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    AlignMode, FlatNodeKind, FlatUiNode, FrameContext, MaskedTelemetryBatch, RingBuffer,
    SemanticColor, UiNode, Widget, WidgetSize, host_clipboard_write_text,
};

const HISTORY_LEN: usize = 40;

/// 網速顯示單位（位元組速率 `KB/s` / `MB/s` 或位元速率 `Kbps` / `Mbps`）。
///
/// 位元組速率沿用 Windows 慣例：以 1024 為進位計算，標籤顯示為 `KB/s` / `MB/s`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedUnit {
    /// 位元組速率 (`KB/s`, `MB/s`；以 1024 進位計算)
    BinaryBytesPerSec,
    /// 十進位位元速率 (`Kbps`, `Mbps`)
    DecimalBitsPerSec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetworkStyle {
    Sparkline,
    SpeedGauges,
    CompactCards,
}

/// 網路狀態：尚未取得（第一筆遙測前）、已連線、已斷線。
///
/// 初始為 [`NetState::Waiting`]：卡片在收到第一筆遙測前顯示「等待中」標題與次要色
/// 「等待資料」提示，與遙測回報的「已斷線」（警示色）在文案與顏色上明確區分；
/// 收到第一筆遙測後才進入連線／斷線渲染。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetState {
    /// 尚未取得網路狀態（第一筆遙測前，提示文案為「等待資料」）。
    Waiting,
    /// 已連線。
    Connected,
    /// 已斷線（遙測回報未連線）。
    Disconnected,
}

/// 網路狀態小工具實例狀態。
#[derive(Debug)]
pub struct NetworkStatusWidget {
    config_memory: deskkit_sdk::ConfigMemory,
    interface_name: String,
    state: NetState,
    rx_bytes_per_sec: u64,
    tx_bytes_per_sec: u64,
    peak_rx_bps: u64,
    peak_tx_bps: u64,
    local_ipv4: Option<String>,
    wifi_ssid: Option<String>,
    latency_ms: Option<f32>,
    unit: SpeedUnit,
    style: NetworkStyle,
    privacy_mask: bool,
    rx_history: RingBuffer<f32, HISTORY_LEN>,
    tx_history: RingBuffer<f32, HISTORY_LEN>,
}

/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用（見 `deskkit_sdk::ConfigMemory`），
/// 宿主推送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["display_style", "decimal_bits", "privacy_mask"];

impl Default for NetworkStatusWidget {
    fn default() -> Self {
        Self {
            config_memory: deskkit_sdk::ConfigMemory::default(),
            interface_name: String::from("偵測中"),
            state: NetState::Waiting,
            rx_bytes_per_sec: 0,
            tx_bytes_per_sec: 0,
            peak_rx_bps: 0,
            peak_tx_bps: 0,
            local_ipv4: None,
            wifi_ssid: None,
            latency_ms: None,
            unit: SpeedUnit::BinaryBytesPerSec,
            style: NetworkStyle::Sparkline,
            privacy_mask: false,
            rx_history: RingBuffer::new(),
            tx_history: RingBuffer::new(),
        }
    }
}

/// 吞吐量數值的三位有效數字寫法 `(數值, 單位)`（與磁碟活動同一規則）。
///
/// `value` 為最小單位（`units[0]`）之前一級的原始量（位元組或位元），每 `base` 進一級單位；
/// 數值四捨五入後達 1000 即改用下一級單位，因此整數部分至多三位。
/// 小於 10 顯示兩位小數（`1.76`、`6.90`）、10–99.9 顯示一位小數（`12.3`）、
/// 100 以上顯示整數（`645`）；恰為 0 時寫 `0`。
fn three_sig_rate(value: f64, base: f64, units: [&'static str; 3]) -> (String, &'static str) {
    let mut scaled = value.max(0.0) / base;
    let mut idx = 0;
    while idx + 1 < units.len() && scaled >= 999.5 {
        scaled /= base;
        idx += 1;
    }
    let number = if scaled <= 0.0 {
        "0".to_string()
    } else if scaled < 9.995 {
        format!("{scaled:.2}")
    } else if scaled < 99.95 {
        format!("{scaled:.1}")
    } else {
        format!("{scaled:.0}")
    };
    (number, units[idx])
}

impl NetworkStatusWidget {
    /// 依目前單位模式格式化網速（位元組速率 `KB/s`/`MB/s`/`GB/s` 或位元速率 `Kbps`/`Mbps`/`Gbps`），
    /// 數值一律三位有效數字（見 [`three_sig_rate`]）。
    #[must_use]
    pub fn format_speed(&self, bytes_per_sec: u64) -> String {
        let (number, unit) = self.compact_speed(bytes_per_sec);
        format!("{number} {unit}")
    }

    /// 大數字用的精簡速率 `(數值, 單位)`：三位有效數字（如 `1.76`、`14.8`、`113`），
    /// 數值至多 4 個字元，焦點數字在最小卡片也不會溢出。
    fn compact_speed(&self, bytes_per_sec: u64) -> (String, &'static str) {
        #[allow(clippy::cast_precision_loss)]
        let bytes = bytes_per_sec as f64;
        match self.unit {
            SpeedUnit::BinaryBytesPerSec => three_sig_rate(bytes, 1024.0, ["KB/s", "MB/s", "GB/s"]),
            SpeedUnit::DecimalBitsPerSec => {
                three_sig_rate(bytes * 8.0, 1000.0, ["Kbps", "Mbps", "Gbps"])
            }
        }
    }

    /// 卡面上的速率顯示：等待中為 `--`（不用 0 冒充），其餘狀態為格式化速率。
    fn speed_display(&self, bytes_per_sec: u64) -> String {
        if self.state == NetState::Waiting {
            "--".to_string()
        } else {
            self.format_speed(bytes_per_sec)
        }
    }

    /// 大數字用的 `(數值, 單位)`：等待中為 `--`（無單位），其餘見 [`Self::compact_speed`]。
    fn speed_or_waiting(&self, bytes_per_sec: u64) -> (String, &'static str) {
        if self.state == NetState::Waiting {
            ("--".to_string(), "")
        } else {
            self.compact_speed(bytes_per_sec)
        }
    }

    /// 非連線狀態的提示小字：等待中為三級色「等待資料」（資料尚未抵達，不是錯誤，
    /// 不用警示色），已斷線為警示色「已斷線」；已連線時為 `None`（同一位置改由峰值、
    /// 延遲或 IP 小字佔用）。
    fn state_caption(&self) -> Option<UiNode> {
        match self.state {
            NetState::Waiting => Some(UiNode::caption("等待資料", 11.0, true)),
            NetState::Disconnected => Some(UiNode::Text {
                content: "已斷線".to_string(),
                size: 11.0,
                weight: 500,
                color: SemanticColor::Danger,
                tabular_nums: false,
                ellipsis: true,
            }),
            NetState::Connected => None,
        }
    }

    /// 走勢圖時間窗內下載與上傳兩序列的最大值（每秒位元組）；尚無資料時為 `None`。
    fn window_peak(&self) -> Option<u64> {
        if self.rx_history.is_empty() && self.tx_history.is_empty() {
            return None;
        }
        let peak = self
            .rx_history
            .iter()
            .chain(self.tx_history.iter())
            .fold(0.0_f32, f32::max);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some(peak.max(0.0).round() as u64)
    }

    /// 走勢圖的刻度參考「峰值 3.62 MB/s」（11 DIP 三級色）：依峰值自動縮放的走勢圖頂端代表的速率；
    /// 尚無資料時為 `None`。
    fn peak_caption(&self) -> Option<UiNode> {
        self.window_peak()
            .map(|peak| UiNode::caption(format!("峰值 {}", self.format_speed(peak)), 11.0, true))
    }

    /// 以下載與上傳兩序列的共同最大值把一條歷史正規化至 `0.0..=1.0`（頂端同樣保留 15% 留白，
    /// 與引擎自動縮放一致）：兩張分開的走勢圖因此共用同一刻度，與單一「峰值」標示相符。
    fn shared_scale(&self, history: &RingBuffer<f32, HISTORY_LEN>) -> Vec<f32> {
        let peak = self
            .rx_history
            .iter()
            .chain(self.tx_history.iter())
            .filter(|v| v.is_finite())
            .fold(0.0_f32, f32::max);
        let top = (peak * 1.15).max(0.001);
        history.iter().map(|v| (v / top).clamp(0.0, 1.0)).collect()
    }

    fn apply_config(&mut self, config: &str) {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "decimal_bits" => {
                        self.unit = if val == "true" || val == "1" {
                            SpeedUnit::DecimalBitsPerSec
                        } else {
                            SpeedUnit::BinaryBytesPerSec
                        };
                    }
                    "privacy_mask" => self.privacy_mask = val == "true" || val == "1",
                    "display_style" => {
                        self.style = match val {
                            "speed_gauges" => NetworkStyle::SpeedGauges,
                            "compact_cards" => NetworkStyle::CompactCards,
                            _ => NetworkStyle::Sparkline,
                        };
                    }
                    _ => {}
                }
            }
        }
    }
}

impl Widget for NetworkStatusWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.network-status"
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
        let Some(ref net) = batch.network else {
            return false;
        };

        let state = if net.is_connected {
            NetState::Connected
        } else {
            NetState::Disconnected
        };
        let changed = self.state != state
            || self.rx_bytes_per_sec != net.rx_bytes_per_sec
            || self.tx_bytes_per_sec != net.tx_bytes_per_sec
            || self.interface_name != net.interface_name
            || self.local_ipv4 != net.local_ipv4
            || self.wifi_ssid != net.wifi_ssid;

        self.state = state;
        self.rx_bytes_per_sec = net.rx_bytes_per_sec;
        self.tx_bytes_per_sec = net.tx_bytes_per_sec;
        self.peak_rx_bps = self.peak_rx_bps.max(net.rx_bytes_per_sec);
        self.peak_tx_bps = self.peak_tx_bps.max(net.tx_bytes_per_sec);
        self.local_ipv4.clone_from(&net.local_ipv4);
        self.wifi_ssid.clone_from(&net.wifi_ssid);
        self.latency_ms = net.latency_ms;
        if !net.interface_name.is_empty() {
            self.interface_name.clone_from(&net.interface_name);
        }

        #[allow(clippy::cast_precision_loss)]
        {
            self.rx_history.push(net.rx_bytes_per_sec as f32);
            self.tx_history.push(net.tx_bytes_per_sec as f32);
        }

        // 僅在狀態變動或有非零流量推動曲線時才標記 dirty，靜止 0 KB/s 時維持 0 FPS 省電
        changed
            || self.rx_history.len() <= 2
            || self.rx_bytes_per_sec >= 1024
            || self.tx_bytes_per_sec >= 1024
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "toggle_unit" => {
                self.unit = match self.unit {
                    SpeedUnit::BinaryBytesPerSec => SpeedUnit::DecimalBitsPerSec,
                    SpeedUnit::DecimalBitsPerSec => SpeedUnit::BinaryBytesPerSec,
                };
                true
            }
            "toggle_privacy" => {
                self.privacy_mask = !self.privacy_mask;
                true
            }
            "cycle_style" => {
                self.style = match self.style {
                    NetworkStyle::Sparkline => NetworkStyle::SpeedGauges,
                    NetworkStyle::SpeedGauges => NetworkStyle::CompactCards,
                    NetworkStyle::CompactCards => NetworkStyle::Sparkline,
                };
                true
            }
            "copy_ip" => {
                if let Some(ref ip) = self.local_ipv4 {
                    let _ = host_clipboard_write_text(ip);
                }
                false
            }
            _ => false,
        }
    }

    /// 4×4 / 6×4：複製鈕所在標題列的格線依卡片寬度分配（見 [`header_shares`]），複製鈕收成
    /// 30 DIP 圓鍵並與標題垂直置中；6×4 左欄不伸展（寬度由定寬空白列決定，恰為半寬）。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        if matches!(ctx.size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) {
            fit_copy_key_header(&mut flat, ctx.size, ctx.width_dip);
        }
        if ctx.size == WidgetSize::XLarge6x4 {
            let root = flat.first().map(|n| n.id);
            if let Some(left) = flat.iter_mut().find(|n| root.is_some() && n.parent == root) {
                left.style.flex_grow = 0.0;
            }
            // 左欄標題列頂端對齊：標題不被列尾墊高的空白文字撐高後往下置中，仍在左上 16 DIP 處
            let title_row = flat
                .iter()
                .find(|n| {
                    matches!(n.kind, FlatNodeKind::Text { weight: 600, size, .. } if (size - 13.0).abs() < 0.01)
                })
                .and_then(|n| n.parent);
            if let Some(row) = flat
                .iter_mut()
                .find(|n| Some(n.id) == title_row && matches!(n.kind, FlatNodeKind::HStack))
            {
                row.style.align = AlignMode::Start;
            }
        }
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => match self.style {
                NetworkStyle::Sparkline => self.render_medium(),
                NetworkStyle::SpeedGauges => self.render_medium_gauges(),
                NetworkStyle::CompactCards => self.render_medium_cards(),
            },
            WidgetSize::Large4x4 => self.render_large(),
            WidgetSize::XLarge6x4 => self.render_xlarge(ctx.width_dip),
        }
    }
}

/// 速率大數字：數值後接約 0.45 倍字級、次要色的單位。
///
/// 橫列只能垂直置中；字級夠大時在單位上方墊一個空白文字，把單位往下推到數字基線。
/// 數字與單位的間距隨字級等比放大（約 0.15 倍字級、至少 5 DIP）：大字數字的字身留白較少，
/// 固定間距會讓 52 DIP 的「1.76MB/s」看起來比 34 DIP 的「645 KB/s」更擠。
fn speed_number(number: String, unit: &str, size: f32) -> UiNode {
    let unit_node = UiNode::caption(unit, (size * 0.45).round().max(11.0), false);
    let unit_slot = if size >= 33.0 {
        UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::caption("", size * 0.346, false), unit_node],
        }
    } else {
        unit_node
    };
    UiNode::HStack {
        gap: (size * 0.15).max(5.0),
        padding: 0.0,
        children: vec![
            UiNode::Text {
                content: number,
                size,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            },
            unit_slot,
            UiNode::Spacer,
        ],
    }
}

/// 下載或上傳其中一個方向的箭頭、走勢線方向色與名稱。
///
/// Quiet Glass §5.3／§9.3：標籤旁的小圖示（上傳／下載箭頭）為單色微透明白，
/// 不隨方向染色；[`Direction::color`] 只供迷你走勢線使用（§6.2 數據線保留語意色）。
#[derive(Debug, Clone, Copy)]
struct Direction {
    icon: &'static str,
    color: SemanticColor,
    label: &'static str,
}

/// ↓ 下載：走勢線強調藍（與磁碟活動的 ↓ 讀取同一方向色規則）。
const DOWN: Direction = Direction {
    icon: "[down]",
    color: RX_COLOR,
    label: "下載",
};

/// ↑ 上傳：走勢線成功綠（與磁碟活動的 ↑ 寫入同一方向色規則）。
const UP: Direction = Direction {
    icon: "[up]",
    color: TX_COLOR,
    label: "上傳",
};

/// 方向箭頭（11 DIP、三級白單色：Quiet Glass §5.3 標籤旁小圖示不染色）。
fn direction_arrow(direction: Direction) -> UiNode {
    UiNode::Text {
        content: direction.icon.to_string(),
        size: 11.0,
        weight: 600,
        color: SemanticColor::Tertiary,
        tabular_nums: false,
        ellipsis: false,
    }
}

/// 速率上方的標籤列：三級白箭頭 + 11 DIP 三級白方向名稱（靠左，Quiet Glass §9.3 降亮度）。
fn direction_label(direction: Direction) -> UiNode {
    UiNode::HStack {
        gap: 4.0,
        padding: 0.0,
        children: vec![
            direction_arrow(direction),
            UiNode::caption(direction.label, 11.0, false),
            UiNode::Spacer,
        ],
    }
}

/// 6×4 左右兩欄之間的間距 (DIP)：加上左欄右緣與右欄主體各 [`HEADER_LIFT`] 的內距，視覺間距為 20 DIP。
const XLARGE_COLUMN_GAP: f32 = 8.0;

/// 卡片內距 (DIP)：標題落在左上 16 DIP 內距處。
const CARD_PADDING: f32 = 16.0;

/// 複製鈕高出標題文字的一半 (DIP)：30 DIP 圓鍵與約 18 DIP 高的標題垂直置中時的上下差。
const HEADER_LIFT: f32 = 6.0;

/// 4×4 / 6×4 根節點的內距：比卡片內距少 [`HEADER_LIFT`]，讓複製圓鍵能與標題垂直置中；
/// 其餘內容再包一層 [`HEADER_LIFT`] 內距，四邊仍落在 16 DIP 內距線上。
const LIFTED_PADDING: f32 = CARD_PADDING - HEADER_LIFT;

/// 標題列右上複製圓鍵的邊長 (DIP)：宿主純圖示鈕的最小寬度，與高度相同即為圓形。
const COPY_KEY_DIP: f32 = 30.0;

/// 標題區（含 IP 小字）與複製圓鍵之間的間距 (DIP)。
const COPY_KEY_GAP: f32 = 8.0;

/// 6×4 左欄標題列尾端空白文字的字級：該列約 24 DIP 高，與右欄 30 DIP 高的標題列（上移 6 DIP）同一底線。
const XLARGE_TITLE_PAD_SIZE: f32 = 18.0;

/// 6×4 左欄標題最多顯示的字元數：過長的 Wi-Fi 名稱不撐寬左欄（左欄恰為半寬才能算出右欄格線）。
const XLARGE_TITLE_MAX_CHARS: usize = 24;

/// 宿主量測空字串文字的寬度與字級之比（與字型無關），定寬空白列依此排滿指定寬度。
const EMPTY_TEXT_WIDTH_RATIO: f32 = 1.1;

/// 6×4 每欄的寬度 (DIP)：左欄由定寬空白列撐成這個寬度且不伸展，右欄取得其餘相同寬度。
fn xlarge_column_width(card_width: f32) -> f32 {
    ((card_width - 2.0 * LIFTED_PADDING - XLARGE_COLUMN_GAP) / 2.0).max(0.0)
}

/// 不可見的定寬空白列：一列空字串文字，寬度合計恰為 `width`（宿主量測空字串為 1.1 倍字級寬，
/// 與字型無關）。放在 6×4 左欄當寬度下限：橫列中的直欄寬度依內容而定，左欄不伸展時就恰為此寬。
fn width_strut(width: f32) -> UiNode {
    let per_text = 11.0 * EMPTY_TEXT_WIDTH_RATIO;
    let count = (width.max(1.0) / per_text).ceil().max(1.0);
    let size = width.max(1.0) / (count * EMPTY_TEXT_WIDTH_RATIO);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let count = count as usize;
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: (0..count)
            .map(|_| UiNode::caption("", size, false))
            .collect(),
    }
}

/// 4×4 / 6×4 標題列：單欄格線依序為（4×4 才有的左緣留白）、標題區、間距、複製圓鍵、右緣留白。
///
/// 格線在橫列中只依伸展係數分配寬度，`on_render_flat` 依卡片寬度設定各格係數（見 [`header_shares`]），
/// 複製鈕所在格恰為 [`COPY_KEY_DIP`] 寬而呈圓形；整列垂直置中，圓鍵與標題同一中線。
fn key_header(title_area: Vec<UiNode>, leading_edge: bool) -> UiNode {
    let cell = |children: Vec<UiNode>| UiNode::Grid {
        columns: 1,
        gap: 0.0,
        padding: 0.0,
        children,
    };
    let mut cells = Vec::with_capacity(5);
    if leading_edge {
        cells.push(cell(Vec::new()));
    }
    cells.push(cell(vec![UiNode::HStack {
        gap: 8.0,
        padding: 0.0,
        children: title_area,
    }]));
    cells.push(cell(Vec::new()));
    cells.push(cell(vec![symbol_button("copy_ip", "copy")]));
    cells.push(cell(Vec::new()));
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: cells,
    }
}

/// 標題列各格的伸展係數（格寬與係數成正比，總和即標題列寬度 DIP）。
///
/// 4×4 標題列橫跨整張卡片（五格）；6×4 標題列在右欄（四格，標題在左欄）。
fn header_shares(size: WidgetSize, card_width: f32) -> Vec<f32> {
    if size == WidgetSize::XLarge6x4 {
        let row = xlarge_column_width(card_width);
        vec![
            (row - COPY_KEY_GAP - COPY_KEY_DIP - HEADER_LIFT).max(1.0),
            COPY_KEY_GAP,
            COPY_KEY_DIP,
            HEADER_LIFT,
        ]
    } else {
        let row = (card_width - 2.0 * LIFTED_PADDING).max(0.0);
        vec![
            HEADER_LIFT,
            (row - 2.0 * HEADER_LIFT - COPY_KEY_GAP - COPY_KEY_DIP).max(1.0),
            COPY_KEY_GAP,
            COPY_KEY_DIP,
            HEADER_LIFT,
        ]
    }
}

/// 依 [`header_shares`] 設定複製鈕所在標題列的格線係數，並讓格內的標題區橫列垂直置中
/// （11 DIP 的 IP 小字與 13 DIP 標題同一中線）。
fn fit_copy_key_header(flat: &mut [FlatUiNode], size: WidgetSize, card_width: f32) {
    let key_cell = flat
        .iter()
        .find(
            |n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "copy_ip"),
        )
        .and_then(|n| n.parent);
    let Some(header) = flat
        .iter()
        .find(|n| Some(n.id) == key_cell)
        .and_then(|n| n.parent)
    else {
        return;
    };
    let cells: Vec<u32> = flat
        .iter()
        .filter(|n| n.parent == Some(header))
        .map(|n| n.id)
        .collect();
    let mut shares = header_shares(size, card_width).into_iter();
    for node in flat.iter_mut() {
        if node.parent == Some(header) {
            if let Some(share) = shares.next() {
                node.style.flex_grow = share;
            }
        } else if node.parent.is_some_and(|p| cells.contains(&p))
            && matches!(node.kind, FlatNodeKind::HStack)
        {
            node.style.align = AlignMode::Center;
        }
    }
}

/// 下載與上傳速率的字級（Quiet Glass §4 Hero Metric 上限 36 DIP）：
/// 兩條通道等高並列，數值同字級（同 4×2 / 4×4 / 6×4）。
const XLARGE_SPEED_SIZE: f32 = 36.0;

/// 6×4 兩條通道之間的間距 (DIP)：左欄速率區塊與右欄走勢圖用同一間距，上下緣才對齊。
const XLARGE_LANE_GAP: f32 = 16.0;

/// 6×4 右欄標題列與走勢圖之間的間距 (DIP)：左欄標題列約 24 DIP 高、其下間距 16，右欄標題列
/// 30 DIP 高（上移 6 DIP）、走勢圖外框另有 6 DIP 內距，間距 10 時兩欄的第一條通道同一上緣。
const XLARGE_RIGHT_GAP: f32 = 10.0;

/// 下載走勢的語意色（強調藍，與 4×2「速度」樣式一致）。
const RX_COLOR: SemanticColor = SemanticColor::Accent;

/// 上傳走勢的語意色（成功綠，與合併走勢圖的次折線同色）。
const TX_COLOR: SemanticColor = SemanticColor::Success;

/// 純圖示按鈕（4×4 / 6×4 標題列的複製鈕，格寬 30 DIP 時為圓鍵）。
fn symbol_button(action_id: &str, icon: &str) -> UiNode {
    UiNode::Button {
        action_id: action_id.to_string(),
        label: String::new(),
        icon: Some(icon.to_string()),
    }
}

/// 「標籤 …… 數值」純數字列（峰值與延遲沒有上限語意，不使用進度條）。
fn stat_row(label: &str, value: String) -> UiNode {
    UiNode::HStack {
        gap: 8.0,
        padding: 0.0,
        children: vec![
            UiNode::caption(label, 12.0, false),
            UiNode::Spacer,
            UiNode::Text {
                content: value,
                size: 12.0,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            },
        ],
    }
}

impl NetworkStatusWidget {
    /// 標題：連線類型或 Wi-Fi 名稱（純文字、不帶前置圖示，也不以 IP 位址作為標題）。
    fn title_node(&self) -> UiNode {
        self.title_clipped(usize::MAX)
    }

    /// 標題，名稱超過 `max_chars` 個字元時截短並加「…」。
    fn title_clipped(&self, max_chars: usize) -> UiNode {
        // 等待中與已斷線各有獨立文案：第一筆遙測前標題為「等待中」，不預設成「未連線」
        let name = match self.state {
            NetState::Waiting => "等待中".to_string(),
            NetState::Disconnected => "未連線".to_string(),
            NetState::Connected => {
                let lower = self.interface_name.to_ascii_lowercase();
                let is_wifi = self.wifi_ssid.is_some()
                    || lower.contains("wi-fi")
                    || lower.contains("wifi")
                    || lower.contains("wlan")
                    || lower.contains("wireless");
                if let Some(ssid) = self.wifi_ssid.as_deref().filter(|s| !s.is_empty()) {
                    ssid.to_string()
                } else if is_wifi {
                    "Wi-Fi".to_string()
                } else if lower.contains("ethernet") || self.interface_name.contains("乙太") {
                    "乙太網路".to_string()
                } else {
                    self.interface_name.clone()
                }
            }
        };
        let content = if name.chars().count() > max_chars {
            let mut short: String = name.chars().take(max_chars.saturating_sub(1)).collect();
            short.push('…');
            short
        } else {
            name
        };
        UiNode::Text {
            content,
            size: 13.0,
            weight: 600,
            // Quiet Glass Card Title 一律次要色（斷線時本就無強調色可用）
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 2×2 貼底小字「延遲 12 ms」（11 DIP 次要色）；非已連線或沒有延遲資料時回傳 `None`。
    fn latency_caption(&self) -> Option<UiNode> {
        if self.state != NetState::Connected {
            return None;
        }
        let ms = self.latency_ms?;
        Some(UiNode::caption(format!("延遲 {ms:.0} ms"), 11.0, true))
    }

    /// 次要小字：本機 IP（隱私模式下遮蔽）；非已連線或無位址時回傳 `None`。
    fn ip_caption(&self) -> Option<UiNode> {
        if self.state != NetState::Connected {
            return None;
        }
        let ip = self.local_ipv4.as_deref()?;
        let shown = if self.privacy_mask {
            "••••"
        } else {
            ip
        };
        Some(UiNode::caption(shown, 11.0, true))
    }

    /// 6×4 右欄標題列小字：延遲與本機 IP 以「 · 」相連（如「延遲 9 ms · 192.168.1.50」）；
    /// 兩者缺一時只顯示另一項，都沒有時回傳 `None`。
    fn xlarge_header_caption(&self) -> Option<UiNode> {
        let latency = self
            .latency_ms
            .filter(|_| self.state == NetState::Connected)
            .map(|ms| format!("延遲 {ms:.0} ms"));
        let ip = match self.ip_caption() {
            Some(UiNode::Text { content, .. }) => Some(content),
            _ => None,
        };
        let text = match (latency, ip) {
            (Some(latency), Some(ip)) => format!("{latency} · {ip}"),
            (Some(only), None) | (None, Some(only)) => only,
            (None, None) => return None,
        };
        Some(UiNode::caption(text, 11.0, true))
    }

    /// 4×2 標題列：左為連線名稱，右上為狀態提示（等待中／已斷線，見 [`Self::state_caption`]）
    /// 或走勢圖時間窗內的峰值（見 [`Self::peak_caption`]）；IP 位址只在 4×4 以上顯示。
    fn header_row(&self) -> UiNode {
        let mut children = vec![self.title_node(), UiNode::Spacer];
        children.extend(self.state_caption().or_else(|| self.peak_caption()));
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children,
        }
    }

    /// 速率區塊：方向標籤列（三級白箭頭 + 三級白名稱）在上，下方為大數字 + 小字單位。
    fn speed_block(direction: Direction, (number, unit): (String, &str), size: f32) -> UiNode {
        UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![direction_label(direction), speed_number(number, unit, size)],
        }
    }

    /// 「三級白箭頭 + 名稱 速率」單行圖例（11 DIP 次要色，寫法同磁碟活動的另一方向速率）。
    fn rate_legend(&self, direction: Direction, bytes_per_sec: u64) -> UiNode {
        UiNode::HStack {
            gap: 4.0,
            padding: 0.0,
            children: vec![
                direction_arrow(direction),
                UiNode::Text {
                    content: format!("{} {}", direction.label, self.speed_display(bytes_per_sec)),
                    size: 11.0,
                    weight: 500,
                    color: SemanticColor::Secondary,
                    tabular_nums: true,
                    ellipsis: true,
                },
                UiNode::Spacer,
            ],
        }
    }

    /// 下載與上傳並列的速率列：兩欄等寬、同字級，數字落在同一條基線上；
    /// 等待中兩欄皆為 `--`（不用 0 冒充）。
    fn speeds_row(&self, number_size: f32) -> UiNode {
        UiNode::HStack {
            gap: 16.0,
            padding: 0.0,
            children: vec![
                Self::speed_block(
                    DOWN,
                    self.speed_or_waiting(self.rx_bytes_per_sec),
                    number_size,
                ),
                Self::speed_block(
                    UP,
                    self.speed_or_waiting(self.tx_bytes_per_sec),
                    number_size,
                ),
            ],
        }
    }

    fn chart(&self) -> UiNode {
        UiNode::Sparkline {
            points: self.rx_history.to_ordered_vec(),
            secondary: Some(self.tx_history.to_ordered_vec()),
            auto_scale: true,
            color: SemanticColor::Accent,
        }
        .with_grid_lines(3)
    }

    fn stat_rows(&self) -> Vec<UiNode> {
        let mut rows = vec![
            stat_row("下載峰值", self.speed_display(self.peak_rx_bps)),
            stat_row("上傳峰值", self.speed_display(self.peak_tx_bps)),
        ];
        if let Some(ms) = self.latency_ms {
            rows.push(stat_row("延遲", format!("{ms:.0} ms")));
        }
        rows
    }

    /// 2×2：比照磁碟活動 2×2 的垂直節奏——標題下緊接方向標籤、下載大數字與上傳圖例，
    /// 延遲小字貼底；沒有延遲資料時改放本機 IP（4×2 右上改為峰值，IP 不再出現在 4×2）。
    fn render_small(&self) -> UiNode {
        let (rx_number, rx_unit) = self.speed_or_waiting(self.rx_bytes_per_sec);
        let mut children = vec![
            self.title_node(),
            direction_label(DOWN),
            // 30 DIP：與磁碟活動 2×2 相同，標題、方向、大數字、另一方向速率與貼底小字五列放得進內容高度
            speed_number(rx_number, rx_unit, 30.0),
            self.rate_legend(UP, self.tx_bytes_per_sec),
            UiNode::Spacer,
        ];
        // 等待中／已斷線時貼底顯示狀態提示；已連線時有延遲資料貼底顯示延遲，沒有時改放本機 IP
        children.extend(
            self.state_caption()
                .or_else(|| self.latency_caption())
                .or_else(|| self.ip_caption()),
        );
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children,
        }
    }

    fn render_medium(&self) -> UiNode {
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children: vec![self.header_row(), self.speeds_row(34.0), self.chart()],
        }
    }

    /// 「速度圓環」樣式（4×2）：流量沒有上限，圓環的滿刻度會誤導，
    /// 因此改為下載、上傳各一欄的「大數字 + 迷你走勢線」，與 4×4 / 6×4 的呈現一致。
    ///
    /// 右上只有一個「峰值」標示，兩張迷你走勢線因此共用同一刻度（見 [`Self::shared_scale`]），
    /// 不各自縮放——否則較小的上傳線也會頂到圖頂，看起來像同樣達到峰值。
    fn render_medium_gauges(&self) -> UiNode {
        let lane = |direction: Direction, bps: u64, history: Vec<f32>| {
            let (number, unit) = self.speed_or_waiting(bps);
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    direction_label(direction),
                    speed_number(number, unit, 28.0),
                    UiNode::Sparkline {
                        points: history,
                        secondary: None,
                        auto_scale: false,
                        color: direction.color,
                    },
                ],
            }
        };
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children: vec![
                self.header_row(),
                UiNode::HStack {
                    gap: 16.0,
                    padding: 0.0,
                    children: vec![
                        lane(
                            DOWN,
                            self.rx_bytes_per_sec,
                            self.shared_scale(&self.rx_history),
                        ),
                        lane(
                            UP,
                            self.tx_bytes_per_sec,
                            self.shared_scale(&self.tx_history),
                        ),
                    ],
                },
            ],
        }
    }

    /// 精簡數字樣式：速率與峰值皆為純數字。
    fn render_medium_cards(&self) -> UiNode {
        let mut children = vec![self.header_row(), self.speeds_row(32.0), UiNode::Spacer];
        children.extend(self.stat_rows().into_iter().take(2));
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children,
        }
    }

    /// 4×4：標題列橫跨整張卡片，右側為 IP 位址與複製圓鍵（與 6×4 一致，複製鈕不孤懸於卡片底部）。
    /// 其下為下載與上傳速率、圖右上方的共同「峰值」標示與雙線走勢圖（有延遲資料時另列延遲）。
    ///
    /// 根直欄內距少 [`HEADER_LIFT`]，複製圓鍵與標題垂直置中；主體再包一層 [`HEADER_LIFT`] 內距。
    fn render_large(&self) -> UiNode {
        let mut title_area = vec![self.title_node(), UiNode::Spacer];
        title_area.extend(self.state_caption().or_else(|| self.ip_caption()));
        // 下載、上傳同為 36 DIP：至多四個字元的數值加單位（如「1.76 MB/s」）放得進半張卡片
        let mut body = vec![self.speeds_row(36.0)];
        // 與磁碟活動一致：單圖雙線共用刻度，圖的右上方以一個「峰值」標示時間窗內兩序列的
        // 共同最大值；圖下方不再列「下載峰值／上傳峰值」，讓出的高度給走勢圖
        body.extend(self.peak_caption().map(|caption| UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Spacer, caption],
        }));
        body.push(self.chart());
        if let Some(ms) = self.latency_ms {
            body.push(stat_row("延遲", format!("{ms:.0} ms")));
        }
        UiNode::VStack {
            gap: 8.0,
            padding: LIFTED_PADDING,
            children: vec![
                key_header(title_area, true),
                UiNode::VStack {
                    gap: 8.0,
                    padding: HEADER_LIFT,
                    children: body,
                },
            ],
        }
    }

    /// 6×4：左欄為標題與下載、上傳兩條等高通道（方向、同字級速率、該方向峰值）；
    /// 右欄標題列為延遲與 IP 位址及複製圓鍵，其下下載、上傳兩張等高的獨立走勢圖，
    /// 上下緣各與左欄對應通道對齊。
    ///
    /// 根橫列內距少 [`HEADER_LIFT`]：左欄再補回同量內距，標題仍在左上 16 DIP 處；右欄標題列
    /// 貼著根內距，30 DIP 高的複製圓鍵與標題垂直置中。左欄以定寬空白列撐成半寬且不伸展，
    /// 右欄標題列的格線係數因此可依卡片寬度算出（見 [`header_shares`]）。
    fn render_xlarge(&self, card_width: f32) -> UiNode {
        let strut_width = xlarge_column_width(card_width) - 2.0 * HEADER_LIFT;
        // 每條通道：方向標籤、速率大數字、該方向峰值小字，底端是定寬空白列（撐出半寬）。
        // 兩條通道內容同高（數值同字級），伸展後等高，與右欄兩張走勢圖一一對齊
        let lane = |direction: Direction, bps: u64, peak: u64| {
            let (number, unit) = self.speed_or_waiting(bps);
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    direction_label(direction),
                    speed_number(number, unit, XLARGE_SPEED_SIZE),
                    UiNode::caption(format!("峰值 {}", self.speed_display(peak)), 11.0, true),
                    UiNode::Spacer,
                    width_strut(strut_width),
                ],
            }
        };
        let left = vec![
            // 標題列尾端墊一個空白文字：列高與右欄標題列同一底線
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    self.title_clipped(XLARGE_TITLE_MAX_CHARS),
                    UiNode::Spacer,
                    UiNode::caption("", XLARGE_TITLE_PAD_SIZE, false),
                ],
            },
            lane(DOWN, self.rx_bytes_per_sec, self.peak_rx_bps),
            lane(UP, self.tx_bytes_per_sec, self.peak_tx_bps),
        ];

        let mut header_area = vec![UiNode::Spacer];
        header_area.extend(
            self.state_caption()
                .or_else(|| self.xlarge_header_caption()),
        );
        // 下載、上傳各一張獨立走勢圖（皆有面積填色與端點圓點），等高、相隔一個通道間距
        let lane_chart = |history: Vec<f32>, color: SemanticColor| UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Sparkline {
                points: history,
                secondary: None,
                auto_scale: true,
                color,
            }],
        };
        let right = vec![
            key_header(header_area, false),
            UiNode::VStack {
                gap: XLARGE_LANE_GAP,
                padding: HEADER_LIFT,
                children: vec![
                    lane_chart(self.rx_history.to_ordered_vec(), RX_COLOR),
                    lane_chart(self.tx_history.to_ordered_vec(), TX_COLOR),
                ],
            },
        ];
        UiNode::HStack {
            gap: XLARGE_COLUMN_GAP,
            padding: LIFTED_PADDING,
            children: vec![
                UiNode::VStack {
                    gap: XLARGE_LANE_GAP,
                    padding: HEADER_LIFT,
                    children: left,
                },
                UiNode::VStack {
                    gap: XLARGE_RIGHT_GAP,
                    padding: 0.0,
                    children: right,
                },
            ],
        }
    }
}

deskkit_sdk::export_widget!(NetworkStatusWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{NetworkSnapshot, ThemeMode};

    use super::*;

    /// 往上數 `levels` 層父節點。
    fn ancestor(flat: &[deskkit_sdk::FlatUiNode], id: Option<u32>, levels: usize) -> Option<u32> {
        (0..levels).fold(id, |cur, _| {
            flat.iter()
                .find(|n| Some(n.id) == cur)
                .and_then(|n| n.parent)
        })
    }

    fn assert_wide_header_holds_ip(flat: &[deskkit_sdk::FlatUiNode]) {
        // 6x4：IP 位址在右欄標題列（與複製鈕同列），不夾在左欄標題與「下載」之間
        let id_of = |pred: &dyn Fn(&deskkit_sdk::FlatNodeKind) -> bool| {
            flat.iter().find(|n| pred(&n.kind)).map(|n| n.id)
        };
        // IP 小字 → 標題區橫列 → 格線 → 標題列；複製鈕 → 格線 → 標題列
        let ip_text = id_of(&|k| {
            matches!(k, deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                if (*size - 11.0).abs() < 0.01
                    && (content.contains('.') || content.contains('•'))
                    && !content.contains('/'))
        });
        let ip_row = ancestor(flat, ip_text, 3);
        let copy_row = ancestor(
            flat,
            id_of(&|k| matches!(k, deskkit_sdk::FlatNodeKind::Button { .. })),
            2,
        );
        let download_row = ancestor(
            flat,
            id_of(
                &|k| matches!(k, deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "下載"),
            ),
            1,
        );
        assert!(copy_row.is_some());
        assert_eq!(ip_row, copy_row);
        assert_ne!(ip_row, download_row);
    }

    fn assert_medium_styles_never_use_rings(widget: &mut NetworkStatusWidget, ctx: &FrameContext) {
        // 4x2 任何樣式都不使用圓環（流量無上限）；「速度圓環」樣式為兩欄大數字 + 迷你走勢線
        for style in ["sparkline", "speed_gauges", "compact_cards"] {
            assert!(
                widget
                    .on_config_changed(&format!("display_style = {style}"))
                    .is_ok()
            );
            let flat = widget.on_render(ctx).to_flat_nodes();
            assert!(!flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::RingGauge { .. }
                    | deskkit_sdk::FlatNodeKind::ArcGauge { .. }
            )));
            let sparks = flat
                .iter()
                .filter(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::Sparkline { .. }))
                .count();
            assert_eq!(
                sparks,
                match style {
                    "sparkline" => 1,
                    "speed_gauges" => 2,
                    _ => 0,
                },
                "{style}"
            );
        }
        assert!(
            widget
                .on_config_changed("display_style = sparkline")
                .is_ok()
        );
    }

    /// IP 位址只在 4×4 以上顯示（次要色小字）；2×2 與 4×2 不出現。
    fn assert_ip_only_on_large_sizes(widget: &NetworkStatusWidget) {
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            // 6×4 右上與延遲同一行（「延遲 12 ms · 192.168.1.50」）
            let shown = flat.iter().any(|n| {
                matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Text { content, color: SemanticColor::Tertiary, .. }
                        if content == "192.168.1.50"
                            || (size == WidgetSize::XLarge6x4
                                && content == "延遲 12 ms · 192.168.1.50")
                )
            });
            let any_ip = flat.iter().any(|n| {
                matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Text { content, .. } if content.contains("192.168")
                )
            });
            let large = matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4);
            assert_eq!((shown, any_ip), (large, large), "{size:?}");
        }
    }

    #[test]
    fn formats_units_and_toggles_privacy_mode() {
        let mut widget = NetworkStatusWidget::default();
        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1000,
            network: Some(NetworkSnapshot {
                interface_name: "Wi-Fi".to_string(),
                is_connected: true,
                rx_bytes_per_sec: 2 * 1024 * 1024,
                tx_bytes_per_sec: 512 * 1024,
                wifi_ssid: None,
                wifi_signal_pct: None,
                latency_ms: Some(12.0),
                local_ipv4: Some("192.168.1.50".to_string()),
            }),
            ..MaskedTelemetryBatch::default()
        };
        assert!(widget.on_telemetry(&batch));
        assert_eq!(widget.format_speed(2 * 1024 * 1024), "2.00 MB/s");

        assert!(widget.on_action("toggle_unit"));
        assert_eq!(widget.format_speed(1_000_000), "8.00 Mbps");

        // 焦點大數字至多 4 個字元，極端速率在 2x2 也不溢出
        assert_eq!(
            widget.compact_speed(1_000_000),
            ("8.00".to_string(), "Mbps")
        );
        assert_eq!(
            widget.compact_speed(14_000_000),
            ("112".to_string(), "Mbps")
        );
        assert!(widget.on_action("toggle_unit"));
        assert_eq!(
            widget.compact_speed(118 * 1024 * 1024),
            ("118".to_string(), "MB/s")
        );
        assert_eq!(
            widget.compact_speed(12 * 1024 * 1024 + 512 * 1024),
            ("12.5".to_string(), "MB/s")
        );
        // 1022 KB/s 四捨五入後達四位數：改用 MB/s（三位有效數字）
        assert_eq!(
            widget.compact_speed(1_047_000),
            ("1.00".to_string(), "MB/s")
        );

        // 標題為連線類型；4×2 右上為峰值，IP 只在 4×4 以上為次要小字（13 以下、次要色）
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&ctx).to_flat_nodes();
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, weight: 600, .. } if content == "Wi-Fi"
        )));
        assert_ip_only_on_large_sizes(&widget);

        // 隱私模式：所有尺寸皆不得出現 IP 位址
        assert!(widget.on_action("toggle_privacy"));
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = widget.on_render(&ctx).to_flat_nodes();
            assert!(!flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Text { content, .. } if content.contains("192.168")
            )));
        }
        let large = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        assert!(
            widget
                .on_render(&large)
                .to_flat_nodes()
                .iter()
                .any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Text { content, .. } if content.contains("••••")
                ))
        );

        assert_medium_styles_never_use_rings(&mut widget, &ctx);

        // 大尺寸卡面只留一顆複製 IP 鈕（單位與隱私切換改由設定與動作觸發），且峰值不以進度條呈現
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let buttons: Vec<String> = widget
                .on_render(&ctx)
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    deskkit_sdk::FlatNodeKind::Button { action_id, .. } => Some(action_id),
                    _ => None,
                })
                .collect();
            assert_eq!(buttons, ["copy_ip"], "{size:?}");
        }
        let ctx = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&ctx).to_flat_nodes();
        assert!(
            !flat
                .iter()
                .any(|n| matches!(&n.kind, deskkit_sdk::FlatNodeKind::ProgressBar { .. }))
        );

        assert_wide_header_holds_ip(&flat);
    }

    #[test]
    fn download_and_upload_share_one_size_and_copy_key_is_centred() {
        let mut widget = NetworkStatusWidget::default();
        assert!(widget.on_telemetry(&MaskedTelemetryBatch {
            timestamp_ms: 1000,
            network: Some(NetworkSnapshot {
                interface_name: "Ethernet".to_string(),
                is_connected: true,
                rx_bytes_per_sec: 2 * 1024 * 1024,
                tx_bytes_per_sec: 512 * 1024,
                wifi_ssid: None,
                wifi_signal_pct: None,
                latency_ms: None,
                local_ipv4: Some("192.168.1.50".to_string()),
            }),
            ..MaskedTelemetryBatch::default()
        }));
        // 4x2 / 4x4：下載與上傳的數值同字級（單位亦同），並列在同一列
        for size in [WidgetSize::Medium4x2, WidgetSize::Large4x4] {
            let flat = widget.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0));
            let size_of = |wanted: &str| {
                flat.iter().find_map(|n| match &n.kind {
                    FlatNodeKind::Text { content, size, .. } if content == wanted => Some(*size),
                    _ => None,
                })
            };
            let (down, up) = (size_of("2.00"), size_of("512"));
            assert!(down.is_some() && down == up, "{size:?}: {down:?} {up:?}");
            assert_eq!(size_of("MB/s"), size_of("KB/s"), "{size:?}");
        }
        // 4x4 / 6x4：複製鈕為 30 DIP 圓鍵，與標題垂直置中
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert_copy_key_is_round_and_centred(&widget, size);
        }
        assert_xlarge_lanes_are_separate_charts(&widget);
    }

    /// 4×4 / 6×4：複製鈕所在標題列為單欄格線（伸展係數依卡片寬度，複製鈕所在格 30 DIP），
    /// 標題區橫列垂直置中；根節點內距少 6 DIP，內容再補回 6 DIP。6×4 左欄不伸展，
    /// 以定寬空白列撐成半寬。
    fn assert_copy_key_is_round_and_centred(widget: &NetworkStatusWidget, size: WidgetSize) {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        let flat = widget.on_render_flat(&ctx);
        let button = flat
            .iter()
            .find(|n| matches!(n.kind, FlatNodeKind::Button { .. }));
        let key_cell = button.and_then(|n| n.parent);
        let header = ancestor(&flat, key_cell, 1);
        let cells: Vec<&FlatUiNode> = flat
            .iter()
            .filter(|n| header.is_some() && n.parent == header)
            .collect();
        assert!(
            cells
                .iter()
                .all(|n| matches!(n.kind, FlatNodeKind::Grid { columns: 1 }))
        );
        let shares: Vec<f32> = cells.iter().map(|n| n.style.flex_grow).collect();
        assert_eq!(shares, header_shares(size, ctx.width_dip), "{size:?}");
        let key_share = cells
            .iter()
            .find(|n| Some(n.id) == key_cell)
            .map(|n| n.style.flex_grow);
        assert_eq!(key_share, Some(COPY_KEY_DIP), "{size:?}");
        // 標題區橫列（IP 小字所在）垂直置中
        assert!(flat.iter().any(|n| {
            matches!(n.kind, FlatNodeKind::HStack)
                && n.style.align == AlignMode::Center
                && cells.iter().any(|c| Some(c.id) == n.parent)
        }));
        assert!((flat[0].style.padding - LIFTED_PADDING).abs() < 0.01);
        if size == WidgetSize::Large4x4 {
            assert!((shares.iter().sum::<f32>() - (ctx.width_dip - 20.0)).abs() < 0.01);
            return;
        }
        // 6×4：四格總和為右欄寬度；左欄不伸展、內距 6，定寬空白列寬度為半寬扣左右內距
        let column = xlarge_column_width(ctx.width_dip);
        assert!((shares.iter().sum::<f32>() - column).abs() < 0.01);
        assert!((column * 2.0 + XLARGE_COLUMN_GAP - (ctx.width_dip - 20.0)).abs() < 0.01);
        let left = flat.iter().find(|n| n.parent == Some(flat[0].id));
        assert!(left.is_some_and(|n| n.style.flex_grow.abs() < f32::EPSILON
            && (n.style.padding - HEADER_LIFT).abs() < 0.01));
        // 兩條通道底端各一列定寬空白列（兩條通道內容同高）
        let strut: f32 = flat
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { content, size, .. } if content.is_empty() => {
                    let row = flat.iter().find(|r| Some(r.id) == n.parent);
                    let siblings = flat.iter().filter(|s| s.parent == n.parent).count();
                    (siblings > 3 && row.is_some()).then_some(*size * EMPTY_TEXT_WIDTH_RATIO)
                }
                _ => None,
            })
            .sum();
        assert!(
            (strut - 2.0 * (column - 2.0 * HEADER_LIFT)).abs() < 0.01,
            "{strut}"
        );
    }

    /// 6×4：下載（藍）與上傳（綠）為兩張獨立走勢圖（皆為主序列，因此都有填色與端點圓點），
    /// 各包在一個外框直欄內、伸展係數相同（等高），同一欄以通道間距分開；左欄兩條通道同結構、
    /// 數值同字級，與走勢圖用同一間距，上下緣一一對齊。
    fn assert_xlarge_lanes_are_separate_charts(widget: &NetworkStatusWidget) {
        let flat = widget.on_render_flat(&FrameContext::for_size(
            WidgetSize::XLarge6x4,
            ThemeMode::Dark,
            1.0,
        ));
        let charts: Vec<(SemanticColor, Option<u32>)> = flat
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Sparkline {
                    color, secondary, ..
                } => {
                    assert!(secondary.is_none());
                    Some((*color, n.parent))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            charts.iter().map(|c| c.0).collect::<Vec<_>>(),
            [SemanticColor::Accent, SemanticColor::Success]
        );
        let wrapper = |id: Option<u32>| flat.iter().find(|n| Some(n.id) == id);
        let (rx, tx) = (wrapper(charts[0].1), wrapper(charts[1].1));
        assert!(rx.is_some_and(|n| (n.style.flex_grow - 1.0).abs() < 0.01));
        assert!(tx.is_some_and(|n| (n.style.flex_grow - 1.0).abs() < 0.01));
        let column = rx.and_then(|n| n.parent);
        assert!(tx.is_some_and(|n| n.parent == column));
        assert!(
            wrapper(column).is_some_and(|n| (n.style.gap - XLARGE_LANE_GAP).abs() < 0.01),
            "兩張走勢圖之間為通道間距"
        );
        // 左欄：下載與上傳的數值同字級，兩條通道同為伸展的直欄，間距與走勢圖相同
        let size_of = |wanted: &str| {
            flat.iter().find_map(|n| match &n.kind {
                FlatNodeKind::Text { content, size, .. } if content == wanted => Some(*size),
                _ => None,
            })
        };
        assert_eq!(size_of("2.00"), Some(XLARGE_SPEED_SIZE));
        assert_eq!(size_of("512"), Some(XLARGE_SPEED_SIZE));
        let left = flat.iter().find(|n| n.parent == Some(flat[0].id));
        assert!(left.is_some_and(|n| (n.style.gap - XLARGE_LANE_GAP).abs() < 0.01));
        let lanes: Vec<&FlatUiNode> = flat
            .iter()
            .filter(|n| {
                left.is_some_and(|l| n.parent == Some(l.id))
                    && matches!(n.kind, FlatNodeKind::VStack)
            })
            .collect();
        assert_eq!(lanes.len(), 2);
        assert!(lanes.iter().all(|n| (n.style.flex_grow - 1.0).abs() < 0.01));
        // 峰值移入各自通道；舊的「下載峰值／上傳峰值」統計列不再出現
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, .. } if content == "峰值 2.00 MB/s"
        )));
        assert!(!flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, .. } if content == "下載峰值"
        )));
    }

    /// 方向色規則（同磁碟活動）：↓ 箭頭為強調藍、↑ 箭頭為成功綠，方向名稱維持次要色；
    /// 2×2 比照磁碟活動的節奏：標題下緊接方向標籤、大數字、上傳圖例，延遲小字貼底。
    #[test]
    fn arrows_use_direction_colours_and_small_follows_disk_rhythm() {
        let mut widget = NetworkStatusWidget::default();
        assert!(widget.on_telemetry(&MaskedTelemetryBatch {
            timestamp_ms: 1000,
            network: Some(NetworkSnapshot {
                interface_name: "Ethernet".to_string(),
                is_connected: true,
                rx_bytes_per_sec: 1_845_494,
                tx_bytes_per_sec: 645 * 1024,
                wifi_ssid: None,
                wifi_signal_pct: None,
                latency_ms: Some(9.0),
                local_ipv4: Some("192.168.1.50".to_string()),
            }),
            ..MaskedTelemetryBatch::default()
        }));
        for style in ["sparkline", "speed_gauges", "compact_cards"] {
            assert!(
                widget
                    .on_config_changed(&format!("display_style = {style}"))
                    .is_ok()
            );
            for size in [
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
                WidgetSize::Large4x4,
                WidgetSize::XLarge6x4,
            ] {
                let flat =
                    widget.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0));
                // Quiet Glass §5.3／§9.3：方向箭頭為單色微透明白（三級），不隨方向染色
                for (arrow, expected) in [
                    ("[down]", SemanticColor::Tertiary),
                    ("[up]", SemanticColor::Tertiary),
                ] {
                    let colours: Vec<SemanticColor> = flat
                        .iter()
                        .filter_map(|n| match &n.kind {
                            FlatNodeKind::Text { content, color, .. } if content == arrow => {
                                Some(*color)
                            }
                            _ => None,
                        })
                        .collect();
                    assert!(!colours.is_empty(), "{style} {size:?} {arrow}");
                    assert!(colours.iter().all(|c| *c == expected), "{style} {size:?}");
                }
                // 箭頭不與名稱同一個文字節點（名稱維持次要色）
                assert!(!flat.iter().any(|n| matches!(
                    &n.kind,
                    FlatNodeKind::Text { content, .. } if content.starts_with('[') && content.contains(' ')
                )));
            }
        }
        let small = widget.on_render(&FrameContext::for_size(
            WidgetSize::Small2x2,
            ThemeMode::Dark,
            1.0,
        ));
        assert!(matches!(
            &small,
            UiNode::VStack { gap, children, .. } if (gap - 4.0).abs() < f32::EPSILON
                && matches!(
                    children.as_slice(),
                    [
                        UiNode::Text { weight: 600, .. },
                        UiNode::HStack { .. },
                        UiNode::HStack { .. },
                        UiNode::HStack { .. },
                        UiNode::Spacer,
                        UiNode::Text { content, .. },
                    ] if content == "延遲 9 ms"
                )
        ));
        let texts: Vec<String> = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Small2x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Text { content, .. } => Some(content),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"上傳 645 KB/s".to_string()), "{texts:?}");
        assert!(texts.contains(&"1.76".to_string()), "{texts:?}");
    }

    /// 吞吐量三位有效數字：< 10 兩位小數、10–99.9 一位小數、≥ 100 整數，達 1000 進下一級單位。
    #[test]
    fn throughput_uses_three_significant_digits() {
        let bytes = |v: f64| three_sig_rate(v, 1024.0, ["KB/s", "MB/s", "GB/s"]);
        let pair = |n: &str, u: &'static str| (n.to_string(), u);
        assert_eq!(bytes(0.0), pair("0", "KB/s"));
        assert_eq!(bytes(512.0), pair("0.50", "KB/s"));
        assert_eq!(bytes(6.9 * 1024.0), pair("6.90", "KB/s"));
        assert_eq!(bytes(12.34 * 1024.0), pair("12.3", "KB/s"));
        assert_eq!(bytes(645.0 * 1024.0), pair("645", "KB/s"));
        // 9.996 不寫成四位數的「10.00」；999.6 KB/s 不寫成「1000 KB/s」
        assert_eq!(bytes(9.996 * 1024.0), pair("10.0", "KB/s"));
        assert_eq!(bytes(999.6 * 1024.0), pair("0.98", "MB/s"));
        assert_eq!(bytes(1_845_494.0), pair("1.76", "MB/s"));
        assert_eq!(bytes(99.96 * 1_048_576.0), pair("100", "MB/s"));
        assert_eq!(bytes(3.5 * 1_073_741_824.0), pair("3.50", "GB/s"));
        let bits = |v: f64| three_sig_rate(v, 1000.0, ["Kbps", "Mbps", "Gbps"]);
        assert_eq!(bits(940_000_000.0), pair("940", "Mbps"));
        assert_eq!(bits(1_250_000_000.0), pair("1.25", "Gbps"));
        let widget = NetworkStatusWidget::default();
        assert_eq!(widget.format_speed(3_796_000), "3.62 MB/s");
        assert_eq!(widget.format_speed(645 * 1024), "645 KB/s");
    }

    /// 4×2 右上角為 11 DIP 次要色「峰值 …」：走勢圖時間窗內下載與上傳兩序列的最大值，
    /// 尚無資料時不顯示；IP 只在 4×4 以上出現。
    #[test]
    fn medium_header_shows_window_peak_instead_of_ip() {
        let mut widget = NetworkStatusWidget::default();
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let peaks = |widget: &NetworkStatusWidget| -> Vec<(String, f32, SemanticColor)> {
            widget
                .on_render(&ctx)
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    FlatNodeKind::Text {
                        content,
                        size,
                        color,
                        ..
                    } if content.starts_with("峰值") => Some((content, size, color)),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(peaks(&widget), []);
        for (rx, tx) in [(3_796_000_u64, 200_000_u64), (1_000_000, 2_500_000)] {
            assert!(widget.on_telemetry(&MaskedTelemetryBatch {
                timestamp_ms: 1000,
                network: Some(NetworkSnapshot {
                    interface_name: "Ethernet".to_string(),
                    is_connected: true,
                    rx_bytes_per_sec: rx,
                    tx_bytes_per_sec: tx,
                    wifi_ssid: None,
                    wifi_signal_pct: None,
                    latency_ms: None,
                    local_ipv4: Some("192.168.1.50".to_string()),
                }),
                ..MaskedTelemetryBatch::default()
            }));
        }
        assert_eq!(
            peaks(&widget),
            [("峰值 3.62 MB/s".to_string(), 11.0, SemanticColor::Tertiary)]
        );
        for style in ["speed_gauges", "compact_cards"] {
            assert!(
                widget
                    .on_config_changed(&format!("display_style = {style}"))
                    .is_ok()
            );
            assert_eq!(peaks(&widget).len(), 1, "{style}");
        }
    }

    /// 4×4 與磁碟活動一致：走勢圖正上方右側一個 11 DIP 次要色「峰值 …」（兩序列共同最大值），
    /// 圖下方不再有「下載峰值／上傳峰值」兩列。
    #[test]
    fn large_shows_one_shared_peak_above_the_chart() {
        let mut widget = NetworkStatusWidget::default();
        for (rx, tx) in [(3_796_000_u64, 200_000_u64), (1_000_000, 2_500_000)] {
            assert!(widget.on_telemetry(&MaskedTelemetryBatch {
                timestamp_ms: 1000,
                network: Some(NetworkSnapshot {
                    interface_name: "Ethernet".to_string(),
                    is_connected: true,
                    rx_bytes_per_sec: rx,
                    tx_bytes_per_sec: tx,
                    wifi_ssid: None,
                    wifi_signal_pct: None,
                    latency_ms: None,
                    local_ipv4: Some("192.168.1.50".to_string()),
                }),
                ..MaskedTelemetryBatch::default()
            }));
        }
        let flat = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        let peak = flat.iter().position(|n| {
            matches!(
                &n.kind,
                FlatNodeKind::Text { content, size, color: SemanticColor::Tertiary, .. }
                    if content == "峰值 3.62 MB/s" && (*size - 11.0).abs() < 0.01
            )
        });
        let chart = flat
            .iter()
            .position(|n| matches!(n.kind, FlatNodeKind::Sparkline { .. }));
        assert!(peak.is_some() && peak < chart, "峰值在走勢圖之上");
        assert!(!flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, .. } if content.ends_with("峰值")
        )));
    }

    /// 4×2「速度」樣式只有一個「峰值」標示：下載與上傳兩張迷你走勢線共用同一刻度
    /// （以兩序列共同最大值正規化、不再各自自動縮放），較小的上傳線不會頂到圖頂。
    #[test]
    fn medium_lane_charts_share_one_scale() {
        let mut widget = NetworkStatusWidget::default();
        assert!(
            widget
                .on_config_changed("display_style = speed_gauges")
                .is_ok()
        );
        for (rx, tx) in [(3_796_000_u64, 200_000_u64), (1_000_000, 645 * 1024)] {
            widget.on_telemetry(&MaskedTelemetryBatch {
                timestamp_ms: 1000,
                network: Some(NetworkSnapshot {
                    interface_name: "Ethernet".to_string(),
                    is_connected: true,
                    rx_bytes_per_sec: rx,
                    tx_bytes_per_sec: tx,
                    wifi_ssid: None,
                    wifi_signal_pct: None,
                    latency_ms: None,
                    local_ipv4: None,
                }),
                ..MaskedTelemetryBatch::default()
            });
        }
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let lanes: Vec<(Vec<f32>, bool)> = widget
            .on_render_flat(&ctx)
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Sparkline {
                    primary,
                    auto_scale,
                    ..
                } => Some((primary, auto_scale)),
                _ => None,
            })
            .collect();
        assert_eq!(lanes.len(), 2);
        assert!(lanes.iter().all(|(_, auto)| !auto), "不各自自動縮放");
        let top = |points: &[f32]| points.iter().copied().fold(0.0_f32, f32::max);
        // 共同峰值（下載 3.62 MB/s）頂到 1 / 1.15；上傳最高 645 KB/s 只到同一刻度的對應高度
        assert!((top(&lanes[0].0) - 1.0 / 1.15).abs() < 1e-4);
        let expected_tx = 645.0 * 1024.0 / (3_796_000.0 * 1.15);
        assert!((top(&lanes[1].0) - expected_tx).abs() < 1e-4);
        assert!(top(&lanes[1].0) < top(&lanes[0].0));
    }

    /// 數字與單位的間距隨字級等比放大：52 DIP 與 34 DIP 的數字看起來一樣鬆。
    #[test]
    fn number_unit_gap_scales_with_the_number_size() {
        let gap_of = |size: f32| match speed_number("1.76".to_string(), "MB/s", size) {
            UiNode::HStack { gap, .. } => gap,
            _ => 0.0,
        };
        assert!((gap_of(52.0) - 7.8).abs() < 0.01);
        assert!((gap_of(34.0) - 5.1).abs() < 0.01);
        assert!((gap_of(28.0) - 5.0).abs() < 0.01);
    }

    /// 指定尺寸卡面上的所有文字 `(內容, 顏色)`，供五狀態文案與語意色檢查。
    fn text_colors(widget: &NetworkStatusWidget, size: WidgetSize) -> Vec<(String, SemanticColor)> {
        widget
            .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Text { content, color, .. } => Some((content, color)),
                _ => None,
            })
            .collect()
    }

    /// 一筆乙太網路遙測（`connected` 決定上線與否）；上線時帶流量與本機 IP。
    fn ethernet_batch(connected: bool) -> MaskedTelemetryBatch {
        MaskedTelemetryBatch {
            timestamp_ms: 1000,
            network: Some(NetworkSnapshot {
                interface_name: "Ethernet".to_string(),
                is_connected: connected,
                rx_bytes_per_sec: u64::from(connected) * 2 * 1024 * 1024,
                tx_bytes_per_sec: u64::from(connected) * 512 * 1024,
                wifi_ssid: None,
                wifi_signal_pct: None,
                latency_ms: None,
                local_ipv4: Some("192.168.1.50".to_string()),
            }),
            ..MaskedTelemetryBatch::default()
        }
    }

    const ALL_SIZES: [WidgetSize; 4] = [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ];

    /// 五狀態「載入中」：第一筆遙測前，所有尺寸為「等待中」——標題「等待中」、三級色
    /// 「等待資料」、速率以 `--` 呈現（不用 0 冒充），不出現「未連線／已斷線」
    /// 文案，也不用警示色。
    #[test]
    fn initial_state_is_waiting_not_disconnected() {
        let widget = NetworkStatusWidget::default();
        for size in ALL_SIZES {
            let texts = text_colors(&widget, size);
            assert!(texts.iter().any(|(c, _)| c == "等待中"), "{size:?}");
            assert!(
                texts
                    .iter()
                    .any(|(c, col)| c == "等待資料" && *col == SemanticColor::Tertiary),
                "{size:?}: 等待狀態提示為三級色"
            );
            assert!(
                !texts.iter().any(|(c, _)| c == "未連線" || c == "已斷線"),
                "{size:?}: 等待中不該看起來像已斷線"
            );
            assert!(
                !texts
                    .iter()
                    .any(|(_, color)| *color == SemanticColor::Danger),
                "{size:?}: 等待中不是錯誤，不用警示色"
            );
            assert!(
                texts.iter().any(|(c, _)| c == "--"),
                "{size:?}: 速率不以 0 冒充"
            );
        }
    }

    /// 4×2 三種樣式（雙線走勢／分欄速度／統計摘要）都正確處理等待狀態：
    /// 標題「等待中」、狀態提示小字、速率 `--`，無斷線文案與警示色。
    #[test]
    fn all_medium_styles_handle_the_waiting_state() {
        let mut widget = NetworkStatusWidget::default();
        for style in ["sparkline", "speed_gauges", "compact_cards"] {
            assert!(
                widget
                    .on_config_changed(&format!("display_style = {style}"))
                    .is_ok()
            );
            let texts = text_colors(&widget, WidgetSize::Medium4x2);
            assert!(texts.iter().any(|(c, _)| c == "等待中"), "{style}");
            assert!(
                texts
                    .iter()
                    .any(|(c, col)| c == "等待資料" && *col == SemanticColor::Tertiary),
                "{style}"
            );
            assert!(
                !texts
                    .iter()
                    .any(|(c, _)| c == "未連線" || c == "已斷線" || c == "0 KB/s"),
                "{style}: 等待中不以 0 或斷線文案冒充"
            );
            assert!(
                !texts
                    .iter()
                    .any(|(_, color)| *color == SemanticColor::Danger),
                "{style}"
            );
        }
    }

    /// 收到第一筆上線遙測後才進入「已連線」渲染：標題為介面名稱、右上為峰值，
    /// 等待與斷線文案消失、警示色不出現。
    #[test]
    fn first_telemetry_enters_connected_rendering() {
        let mut widget = NetworkStatusWidget::default();
        assert!(widget.on_telemetry(&ethernet_batch(true)));
        for size in ALL_SIZES {
            let texts = text_colors(&widget, size);
            assert!(
                !texts
                    .iter()
                    .any(|(c, _)| c == "等待中" || c == "等待資料" || c == "已斷線"),
                "{size:?}: 上線後不殘留等待／斷線文案"
            );
            // 乙太介面命名：標題為「乙太網路」（Quiet Glass §3.1 卡片標題次要色）
            assert!(
                texts
                    .iter()
                    .any(|(c, col)| c == "乙太網路" && *col == SemanticColor::Secondary),
                "{size:?}"
            );
        }
        // 4×2：上線後右上角為走勢圖時間窗內的峰值
        let texts = text_colors(&widget, WidgetSize::Medium4x2);
        assert!(texts.iter().any(|(c, _)| c == "峰值 2.00 MB/s"));
    }

    /// 收到斷線遙測後進入「已斷線」渲染，並與等待狀態逐尺寸比對：標題文案不同
    /// （「等待中」vs「未連線」）、狀態提示不同（次要色「等待資料」vs
    /// 警示色「已斷線」），且等待不用警示色、斷線才有。
    #[test]
    fn disconnected_after_telemetry_differs_from_waiting() {
        let waiting = NetworkStatusWidget::default();
        let mut offline = NetworkStatusWidget::default();
        assert!(offline.on_telemetry(&ethernet_batch(false)));
        for size in ALL_SIZES {
            let w = text_colors(&waiting, size);
            let d = text_colors(&offline, size);
            // 等待：三級色提示，無警示色
            assert!(w.iter().any(|(c, _)| c == "等待中"), "{size:?}");
            assert!(
                w.iter()
                    .any(|(c, col)| c == "等待資料" && *col == SemanticColor::Tertiary),
                "{size:?}"
            );
            assert!(
                !w.iter().any(|(_, color)| *color == SemanticColor::Danger),
                "{size:?}"
            );
            // 斷線：「未連線」標題＋警示色「已斷線」
            assert!(d.iter().any(|(c, _)| c == "未連線"), "{size:?}");
            assert!(
                d.iter()
                    .any(|(c, col)| c == "已斷線" && *col == SemanticColor::Danger),
                "{size:?}"
            );
            // 兩者文案互不出現
            assert!(
                !w.iter().any(|(c, _)| c == "未連線" || c == "已斷線"),
                "{size:?}"
            );
            assert!(
                !d.iter().any(|(c, _)| c == "等待中" || c == "等待資料"),
                "{size:?}"
            );
        }
    }
}
