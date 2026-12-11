//! 官方內建小工具：媒體正在播放（Apple Music 風格 + Windows 11 原生 SMTC）。
//!
//! 透過 `media.now_playing` 與 `audio.volume` 權限接收 Windows 11 SMTC 播放會話與主音量快照，
//! 並經由授權之 `deskkit-action://media/{prev,play-pause,next}` 與音訊指令控制播放。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, MaskedTelemetryBatch, MediaSnapshot, SemanticColor, UiNode, Widget, WidgetSize,
    host_open_uri,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlayerStyle {
    Classic,
    Minimal,
    Studio,
}

/// 媒體正在播放小工具（支援 2×2 / 4×2 / 4×4 / 6×4）。
#[derive(Debug)]
pub struct MediaPlayerWidget {
    media: Option<MediaSnapshot>,
    volume_pct: u8,
    muted: bool,
    style: PlayerStyle,
    show_source_app: bool,
    show_timeline: bool,
}

impl Default for MediaPlayerWidget {
    fn default() -> Self {
        Self {
            media: None,
            volume_pct: 65,
            muted: false,
            style: PlayerStyle::Classic,
            show_source_app: true,
            show_timeline: true,
        }
    }
}

impl MediaPlayerWidget {
    /// 格式化 `mm:ss` 時間文字。
    #[must_use]
    pub fn format_mm_ss(secs: u32) -> String {
        let mins = secs / 60;
        let rem = secs % 60;
        format!("{mins:02}:{rem:02}")
    }

    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "display_style" => {
                        self.style = match val {
                            "minimal" => PlayerStyle::Minimal,
                            "studio" => PlayerStyle::Studio,
                            _ => PlayerStyle::Classic,
                        };
                    }
                    "show_source_app" => {
                        self.show_source_app = val == "true" || val == "1";
                    }
                    "show_timeline" => {
                        self.show_timeline = val == "true" || val == "1";
                    }
                    _ => {}
                }
            }
        }
    }

    fn track_title(&self) -> &str {
        self.media
            .as_ref()
            .map(|m| m.title.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("未在播放")
    }

    /// 演出者（＋專輯）單行文字；無資料時回傳空字串（不以說明文字填補）。
    fn track_artist(&self, with_album: bool) -> String {
        match &self.media {
            Some(m) if !m.artist.is_empty() && !m.album.is_empty() && with_album => {
                format!("{} — {}", m.artist, m.album)
            }
            Some(m) if !m.artist.is_empty() => m.artist.clone(),
            Some(m) if !m.album.is_empty() => m.album.clone(),
            _ => String::new(),
        }
    }

    /// 來源播放器名稱（未開啟顯示或無會話時為空）。
    fn source_name(&self) -> &str {
        if !self.show_source_app {
            return "";
        }
        self.media.as_ref().map_or("", |m| m.source_app.as_str())
    }

    fn is_playing(&self) -> bool {
        self.media.as_ref().is_some_and(|m| m.is_playing)
    }

    fn progress_ratio(&self) -> f32 {
        match &self.media {
            Some(m) if m.duration_secs > 0 => {
                #[allow(clippy::cast_precision_loss)]
                let ratio = m.position_secs as f32 / m.duration_secs as f32;
                ratio.clamp(0.0, 1.0)
            }
            _ => 0.0,
        }
    }

    /// 進度條下方左右兩端的「已播 / 總長」文字。
    fn timeline_ends(&self) -> (String, String) {
        match &self.media {
            Some(m) if m.duration_secs > 0 => (
                Self::format_mm_ss(m.position_secs),
                Self::format_mm_ss(m.duration_secs),
            ),
            Some(m) if m.is_playing => ("LIVE".to_string(), String::new()),
            _ => ("--:--".to_string(), "--:--".to_string()),
        }
    }

    fn timeline_visible(&self) -> bool {
        self.show_timeline && self.style != PlayerStyle::Minimal
    }

    fn icon_button(action: &str, icon: &str) -> UiNode {
        UiNode::Button {
            action_id: action.to_string(),
            label: String::new(),
            icon: Some(icon.to_string()),
        }
    }

    /// 封面佔位：圓角色塊 + 音符圖示（目前無專輯圖片來源）。
    fn cover() -> UiNode {
        UiNode::Image {
            asset_id: "icon:music".to_string(),
            corner_radius: 8.0,
        }
    }

    /// 放大為主視覺的封面佔位（`@<邊長>` 指定顯示尺寸，DIP）。
    fn hero_cover(side: u16) -> UiNode {
        UiNode::Image {
            asset_id: format!("icon:music@{side}"),
            corner_radius: (f32::from(side) * 0.08).max(8.0),
        }
    }

    /// 來源播放器與播放狀態（例：`Spotify  ·  正在播放`）；兩者皆無時為空字串。
    fn source_line(&self) -> String {
        let status = if self.is_playing() {
            "正在播放"
        } else if self.media.is_some() {
            "已暫停"
        } else {
            ""
        };
        let source = self.source_name();
        match (source.is_empty(), status.is_empty()) {
            (false, false) => format!("{source}  ·  {status}"),
            (false, true) => source.to_string(),
            (true, _) => status.to_string(),
        }
    }

    /// 音量純顯示：圖示 + 百分比文字（不畫音量條，避免與播放進度條爭主次；
    /// 卡面常駐按鈕只留三顆傳輸控制，音量調整動作仍由 `on_action` 提供）。
    fn volume_caption(&self, size: f32) -> UiNode {
        UiNode::caption(
            format!("{} {}", self.volume_icon(), self.volume_text()),
            size,
            true,
        )
    }

    fn title_node(&self, size: f32) -> UiNode {
        UiNode::Text {
            content: self.track_title().to_string(),
            size,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 進度區：純進度條，其下左右兩端小字為已播 / 總長。
    fn timeline_nodes(&self) -> [UiNode; 2] {
        let (elapsed, total) = self.timeline_ends();
        [
            UiNode::ProgressBar {
                label: String::new(),
                ratio: self.progress_ratio(),
                value_text: String::new(),
                color: SemanticColor::Accent,
            },
            UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: vec![
                    UiNode::caption(elapsed, 11.0, true),
                    UiNode::Spacer,
                    UiNode::caption(total, 11.0, true),
                ],
            },
        ]
    }

    fn transport_buttons(&self) -> [UiNode; 3] {
        let play_icon = if self.is_playing() { "pause" } else { "play" };
        [
            Self::icon_button("prev", "prev"),
            Self::icon_button("play_pause", play_icon),
            Self::icon_button("next", "next"),
        ]
    }

    /// 傳輸控制列：一律採純圖示膠囊（Apple「播放中」慣例）。
    fn transport_row(&self, centered: bool) -> UiNode {
        let controls = self.transport_buttons();
        UiNode::HStack {
            gap: if centered { 12.0 } else { 6.0 },
            padding: 0.0,
            children: if centered {
                let mut row = Vec::with_capacity(5);
                row.push(UiNode::Spacer);
                row.extend(controls);
                row.push(UiNode::Spacer);
                row
            } else {
                controls.into()
            },
        }
    }

    /// 有主次的傳輸控制列（4×4 / 6×4）：播放／暫停為主鍵（標準膠囊），
    /// 上一首／下一首收窄為 [`SIDE_KEY_DIP`] 寬的小圓鍵。
    ///
    /// 按鈕節點無法自訂寬度，因此把副鍵各包進單欄格線（格線在橫列中只取用剩餘寬度的均分份額），
    /// 再以彈性間隔補足份數，讓每份恰為副鍵寬度；`avail_dip` 為此列可用寬度。
    fn ranked_transport_row(&self, avail_dip: f32, centered: bool) -> UiNode {
        let [prev, play, next] = self.transport_buttons();
        let side_key = |button: UiNode| UiNode::Grid {
            columns: 1,
            gap: 0.0,
            padding: 0.0,
            children: vec![button],
        };
        // 均分份數 = 兩顆副鍵 + 彈性間隔數；每份寬 = 副鍵寬，其餘寬度化為間距。
        // 份數取「間距不超過 14 DIP」的最小值；置中時需為偶數（左右間隔數相同），
        // 奇數則減一（間距略寬，但每份寬度不會小於副鍵而溢出）
        let free = (avail_dip - MAIN_KEY_DIP).max(0.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let mut shares = ((free / (SIDE_KEY_DIP + 14.0)).ceil() as usize).clamp(2, 12);
        if centered && shares % 2 == 1 {
            shares -= 1;
        }
        #[allow(clippy::cast_precision_loss)]
        let gap = (free / shares as f32 - SIDE_KEY_DIP).max(4.0);
        let spacers = shares.saturating_sub(2);
        let leading = if centered { spacers / 2 } else { 0 };
        let mut children = Vec::with_capacity(shares + 1);
        children.extend(std::iter::repeat_n(UiNode::Spacer, leading));
        children.push(side_key(prev));
        children.push(play);
        children.push(side_key(next));
        children.extend(std::iter::repeat_n(UiNode::Spacer, spacers - leading));
        UiNode::HStack {
            gap,
            padding: 0.0,
            children,
        }
    }

    /// 音量圖示（行內圖示文字，依靜音狀態切換）。
    const fn volume_icon(&self) -> &'static str {
        if self.muted {
            "[speaker_mute]"
        } else {
            "[speaker]"
        }
    }

    fn volume_text(&self) -> String {
        if self.muted {
            "靜音".to_string()
        } else {
            format!("{}%", self.volume_pct)
        }
    }

    /// 2×2：封面、曲名、演出者，傳輸控制貼底（共四層）。
    fn render_small(&self) -> UiNode {
        let mut items = vec![
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![Self::cover(), UiNode::Spacer],
            },
            self.title_node(13.0),
        ];
        let artist = self.track_artist(false);
        if !artist.is_empty() {
            items.push(UiNode::caption(artist, 11.0, false));
        }
        items.push(UiNode::Spacer);
        items.push(self.transport_row(false));
        UiNode::VStack {
            gap: 3.0,
            padding: 16.0,
            children: items,
        }
    }

    /// 封面 + 曲名 / 演出者 + 右上角附加節點（來源名稱）的標頭列。
    fn header_row(&self, title_size: f32, trailing: Option<UiNode>) -> UiNode {
        let mut text_col = vec![self.title_node(title_size)];
        let artist = self.track_artist(true);
        if !artist.is_empty() {
            text_col.push(UiNode::caption(artist, 12.0, false));
        }
        let mut children = vec![
            Self::cover(),
            UiNode::VStack {
                gap: 1.0,
                padding: 0.0,
                children: text_col,
            },
        ];
        children.extend(trailing);
        UiNode::HStack {
            gap: 10.0,
            padding: 0.0,
            children,
        }
    }

    /// 4×2：封面與曲目資訊在上，進度條（下方兩端時間）與控制列貼底。
    fn render_medium(&self) -> UiNode {
        let source = self.source_name();
        let trailing = (!source.is_empty()).then(|| UiNode::caption(source, 11.0, false));
        let mut items = vec![self.header_row(15.0, trailing), UiNode::Spacer];
        if self.timeline_visible() {
            items.extend(self.timeline_nodes());
        }
        if self.style == PlayerStyle::Studio {
            // 錄音室樣式：傳輸控制靠左，右側以純文字顯示目前音量
            let mut row: Vec<UiNode> = self.transport_buttons().into();
            row.push(UiNode::Spacer);
            row.push(self.volume_caption(12.0));
            items.push(UiNode::HStack {
                gap: 6.0,
                padding: 0.0,
                children: row,
            });
        } else {
            items.push(self.transport_row(true));
        }
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children: items,
        }
    }

    /// 4×4：封面置中在上作為主視覺，其下曲目資訊置中、進度與傳輸控制（播放鍵為主鍵），
    /// 底部一列為來源（左）與音量（右）；各組之間以彈性間隔均分剩餘高度。
    fn render_large(&self, width_dip: f32) -> UiNode {
        let mut items = vec![
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![UiNode::Spacer, Self::hero_cover(120), UiNode::Spacer],
            },
            UiNode::Spacer,
            UiNode::Text {
                content: format!("[center]{}", self.track_title()),
                size: 20.0,
                weight: 600,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            },
        ];
        let artist = self.track_artist(true);
        if !artist.is_empty() {
            items.push(UiNode::caption(format!("[center]{artist}"), 13.0, false));
        }
        items.push(UiNode::Spacer);
        if self.timeline_visible() {
            items.extend(self.timeline_nodes());
        }
        items.push(self.ranked_transport_row(width_dip - 2.0 * CARD_PADDING_DIP, true));
        items.push(UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::caption(self.source_line(), 11.0, false),
                UiNode::Spacer,
                self.volume_caption(11.0),
            ],
        });
        UiNode::VStack {
            gap: 6.0,
            padding: CARD_PADDING_DIP,
            children: items,
        }
    }

    /// 6×4：左欄只放大封面（垂直置中）；右欄分上下兩組——上方為曲名、演出者、專輯，
    /// 下方貼齊欄底依序為進度條與時間、傳輸控制列、來源（左）與音量（右）同列，
    /// 兩組之間以彈性間隔吸收剩餘高度。
    ///
    /// 橫列中的直欄寬度隨內容伸縮，因此右欄文字先依可用寬度（約 236 DIP）截短，
    /// 避免過長曲名把左欄壓窄而讓封面溢出欄位。
    fn render_xlarge(&self, width_dip: f32) -> UiNode {
        let left = vec![
            UiNode::Spacer,
            Self::hero_cover(WIDE_COVER_DIP),
            UiNode::Spacer,
        ];

        let mut right = vec![UiNode::Text {
            content: truncate_to_width(self.track_title(), 9.5),
            size: 22.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }];
        let (artist, album) = self
            .media
            .as_ref()
            .map_or(("", ""), |m| (m.artist.as_str(), m.album.as_str()));
        if !artist.is_empty() {
            right.push(UiNode::Text {
                content: truncate_to_width(artist, 14.5),
                size: 15.0,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            });
        }
        if !album.is_empty() {
            right.push(UiNode::caption(truncate_to_width(album, 17.0), 13.0, false));
        }
        right.push(UiNode::Spacer);
        let right_width =
            width_dip - 2.0 * CARD_PADDING_DIP - f32::from(WIDE_COVER_DIP) - WIDE_COLUMN_GAP_DIP;
        // 零高度的定寬支撐列：橫列中的直欄寬度隨內容伸縮（剩餘寬度由兩欄均分），
        // 以一段等於右欄應有寬度的欄距把右欄內容寬度撐滿，右欄才會恰為 `right_width`，
        // 傳輸控制列依此寬度計算的鍵寬與間距也才準確（左欄維持封面寬度）
        right.push(UiNode::HStack {
            gap: right_width - 1.0,
            padding: 0.0,
            children: vec![UiNode::Spacer, UiNode::Spacer],
        });
        if self.timeline_visible() {
            right.extend(self.timeline_nodes());
        }
        right.push(self.ranked_transport_row(right_width, false));
        right.push(UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::caption(truncate_to_width(&self.source_line(), 12.0), 12.0, false),
                UiNode::Spacer,
                self.volume_caption(12.0),
            ],
        });

        UiNode::HStack {
            gap: WIDE_COLUMN_GAP_DIP,
            padding: CARD_PADDING_DIP,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: left,
                },
                UiNode::VStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: right,
                },
            ],
        }
    }
}

/// 6×4 左欄封面邊長 (DIP)。
const WIDE_COVER_DIP: u16 = 224;

/// 6×4 左右兩欄間距 (DIP)。
const WIDE_COLUMN_GAP_DIP: f32 = 20.0;

/// 卡片內距 (DIP)。
const CARD_PADDING_DIP: f32 = 16.0;

/// 純圖示主鍵（播放／暫停）的標準寬度 (DIP)。
const MAIN_KEY_DIP: f32 = 44.0;

/// 副鍵（上一首／下一首）寬度 (DIP)：與按鈕高度相同，呈小圓鍵。
const SIDE_KEY_DIP: f32 = 30.0;

/// 依估算字寬（全形字 1、半形字約 0.56）將文字截短至 `budget` 個全形字寬，超出時以「…」結尾。
fn truncate_to_width(text: &str, budget: f32) -> String {
    let width_of = |ch: char| if ch.is_ascii() { 0.56_f32 } else { 1.0_f32 };
    let total: f32 = text.chars().map(width_of).sum();
    if total <= budget {
        return text.to_string();
    }
    let mut used = 1.0_f32;
    let mut out = String::new();
    for ch in text.chars() {
        used += width_of(ch);
        if used > budget {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

impl Widget for MediaPlayerWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.media-player"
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
        let mut changed = false;
        if self.media != batch.media {
            self.media.clone_from(&batch.media);
            changed = true;
        }
        if let Some(ref audio) = batch.audio {
            if self.volume_pct != audio.volume_pct || self.muted != audio.muted {
                self.volume_pct = audio.volume_pct;
                self.muted = audio.muted;
                changed = true;
            }
        }
        changed
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "play_pause" => {
                if let Some(ref mut m) = self.media {
                    m.is_playing = !m.is_playing;
                }
                let _ = host_open_uri("deskkit-action://media/play-pause");
                true
            }
            "prev" => {
                let _ = host_open_uri("deskkit-action://media/prev");
                true
            }
            "next" => {
                let _ = host_open_uri("deskkit-action://media/next");
                true
            }
            "vol_down" => {
                self.volume_pct = self.volume_pct.saturating_sub(5);
                let _ = host_open_uri("deskkit-action://audio/vol-down");
                true
            }
            "vol_up" => {
                self.volume_pct = self.volume_pct.saturating_add(5).min(100);
                self.muted = false;
                let _ = host_open_uri("deskkit-action://audio/vol-up");
                true
            }
            "toggle_mute" => {
                self.muted = !self.muted;
                let _ = host_open_uri("deskkit-action://audio/mute");
                true
            }
            "cycle_style" => {
                self.style = match self.style {
                    PlayerStyle::Classic => PlayerStyle::Minimal,
                    PlayerStyle::Minimal => PlayerStyle::Studio,
                    PlayerStyle::Studio => PlayerStyle::Classic,
                };
                true
            }
            _ => false,
        }
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(),
            WidgetSize::Large4x4 => self.render_large(ctx.width_dip),
            WidgetSize::XLarge6x4 => self.render_xlarge(ctx.width_dip),
        }
    }
}

deskkit_sdk::export_widget!(MediaPlayerWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{AudioSnapshot, FlatNodeKind, ThemeMode};

    use super::*;

    fn assert_large_sizes_use_hero_cover(w: &MediaPlayerWidget) {
        // 4x4 / 6x4：封面放大為主視覺；音量為「圖示 + 百分比」文字，卡面只有一條進度條
        for (size, cover) in [
            (WidgetSize::Large4x4, "icon:music@120"),
            (WidgetSize::XLarge6x4, "icon:music@224"),
        ] {
            let flat = w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.5));
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Image { asset_id, .. } if asset_id == cover
            )));
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, .. } if content == "[speaker] 72%"
            )));
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, .. } if content == "Spotify  ·  正在播放"
            )));
            let bars = flat
                .iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }))
                .count();
            assert_eq!(bars, 1, "{size:?}");
            // 首個子節點不是置中用的間隔（內容自頂端起排）
            let root_children: Vec<&FlatNodeKind> = flat
                .iter()
                .filter(|n| n.parent == Some(0))
                .map(|n| &n.kind)
                .collect();
            assert!(!matches!(root_children.first(), Some(FlatNodeKind::Spacer)));
            // 主次：上一首／下一首各包在單欄格線內收窄，播放鍵直接置於控制列
            let parent_kind = |action: &str| {
                flat.iter()
                    .find(|n| {
                        matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == action)
                    })
                    .and_then(|n| n.parent)
                    .and_then(|pid| flat.iter().find(|p| p.id == pid))
                    .map(|p| p.kind.clone())
            };
            for side in ["prev", "next"] {
                assert_eq!(
                    parent_kind(side),
                    Some(FlatNodeKind::Grid { columns: 1 }),
                    "{size:?}"
                );
            }
            assert_eq!(parent_kind("play_pause"), Some(FlatNodeKind::HStack));
        }
        // 6x4：過長文字先截短，封面欄不被擠壓
        assert_eq!(truncate_to_width("Midnight City", 9.5), "Midnight City");
        assert_eq!(
            truncate_to_width("Hurry Up, We're Dreaming (Deluxe Edition)", 9.5),
            "Hurry Up, We're…"
        );
    }

    #[test]
    fn renders_idle_and_playing_states_across_all_sizes() {
        let mut w = MediaPlayerWidget::default();
        w.on_init("display_style = classic\nshow_source_app = true\nshow_timeline = true")
            .expect("init");

        let idle_ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.5);
        assert!(w.on_render_flat(&idle_ctx).len() >= 3);

        let batch = MaskedTelemetryBatch {
            media: Some(MediaSnapshot {
                title: "Midnight City".to_string(),
                artist: "M83".to_string(),
                album: "Hurry Up, We're Dreaming".to_string(),
                source_app: "Spotify".to_string(),
                is_playing: true,
                position_secs: 98,
                duration_secs: 243,
            }),
            audio: Some(AudioSnapshot {
                volume_pct: 72,
                muted: false,
            }),
            ..MaskedTelemetryBatch::default()
        };
        assert!(w.on_telemetry(&batch));
        assert!(!w.on_telemetry(&batch));

        // 各尺寸卡面只留三顆傳輸控制（純圖示鈕）；樣式與音量動作不上卡面
        let actions_of = |size: WidgetSize| -> Vec<String> {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.5);
            w.on_render_flat(&ctx)
                .into_iter()
                .filter_map(|n| match n.kind {
                    FlatNodeKind::Button {
                        action_id,
                        label,
                        icon,
                    } => {
                        assert!(label.is_empty() && icon.is_some());
                        Some(action_id)
                    }
                    _ => None,
                })
                .collect()
        };
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            assert_eq!(actions_of(size), ["prev", "play_pause", "next"]);
        }

        assert_large_sizes_use_hero_cover(&w);

        // 4x2：封面佔位 + 進度條下方兩端的已播 / 總長
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.5);
        let flat = w.on_render_flat(&ctx);
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Image { asset_id, .. } if asset_id == "icon:music"
        )));
        for expected in ["Midnight City", "01:38", "04:03"] {
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, .. } if content == expected
            )));
        }
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::ProgressBar { label, value_text, .. }
                if label.is_empty() && value_text.is_empty()
        )));

        assert!(w.on_action("play_pause"));
        assert!(!w.is_playing());
        // 不在卡面上的動作仍保留行為
        for action in ["cycle_style", "toggle_mute", "vol_down", "vol_up"] {
            assert!(w.on_action(action));
        }
        assert_eq!(MediaPlayerWidget::format_mm_ss(243), "04:03");
    }
}
