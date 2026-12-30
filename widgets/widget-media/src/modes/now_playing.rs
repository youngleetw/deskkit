//! 正在播放模式（`now-playing`）：曲目資訊與播放控制（Windows 11 原生 SMTC）。
//!
//! 透過 `media.now_playing` 與 `audio.volume` 權限接收 Windows 11 SMTC 播放會話與主音量快照，
//! 並經由授權之 `deskkit-action://media/{prev,play-pause,next}` 與音訊指令控制播放。

#![forbid(unsafe_code)]

use std::cell::Cell;

use deskkit_sdk::media_timeline::{MediaTimeline, STATE_KEY};
use deskkit_sdk::{
    CARD_PADDING_DIP, FONT_SECONDARY_MIN_DIP, FlatUiNode, FrameContext, MaskedTelemetryBatch,
    MediaSnapshot, SemanticColor, UiNode, Widget, WidgetSize, host_open_uri,
};

use crate::outputs::{self, OUTPUT_KEY_DIP, OutputPicker};
use crate::panel::preset_payload;
use crate::shared::{
    MixerDevice, PACKAGE_ID, adjust_listed_device, apply_device_push, card, centered, column,
    fit_font_size, flatten, icon_button, label, row, sync_default_device, text_fits,
    trailing_value, value, volume_color, volume_from_payload, volume_slider, wrap_title,
};

mod compact;
mod large;
mod live;
mod lyrics;
mod playhead;

pub use playhead::IDLE_WAKE_MS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlayerStyle {
    Classic,
    Minimal,
    Studio,
    /// 唱片
    Vinyl,
    /// 歌詞
    Lyrics,
    /// 頻譜
    Spectrum,
}

/// 媒體正在播放小工具（支援全部七種尺寸；1×2、2×1、2×2 與 2×4 在 `compact`）。
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // 各自獨立的設定與狀態
pub struct NowPlayingMode {
    media: Option<MediaSnapshot>,
    /// 播放位置的時間軸；播放器沒有回報總長時為 `None`
    timeline: Option<MediaTimeline>,
    /// 最近一次的畫面有沒有播放進度：沒有時不必每秒更新
    timeline_drawn: Cell<bool>,
    /// 正在拖曳播放位置
    scrub: playhead::Scrub,
    /// 位置可以往回走：換了一段內容，或播放器回報往回跳
    may_go_back: bool,
    /// 卡片正在顯示另一個模式
    hidden: bool,
    /// 主音量；尚未收到音訊遙測或裝置清單時為 `None`
    volume_pct: Option<u8>,
    muted: bool,
    style: PlayerStyle,
    show_source_app: bool,
    show_timeline: bool,
    devices: Vec<MixerDevice>,
    outputs: OutputPicker,
    /// 調整單一裝置時每次增減的百分比
    volume_step: u8,
    /// 宿主找到的歌詞
    lyrics: lyrics::Lyrics,
    /// 最近一次找完的結果是沒有歌詞
    wordless: bool,
    /// 這次聽過的其他歌，新的在前
    recent: Vec<(String, String)>,
}

impl Default for NowPlayingMode {
    fn default() -> Self {
        Self {
            media: None,
            timeline: None,
            timeline_drawn: Cell::new(true),
            scrub: playhead::Scrub::default(),
            may_go_back: false,
            hidden: false,
            volume_pct: None,
            muted: false,
            style: PlayerStyle::Classic,
            show_source_app: true,
            show_timeline: true,
            devices: Vec::new(),
            outputs: OutputPicker::default(),
            volume_step: 5,
            lyrics: lyrics::Lyrics::default(),
            wordless: false,
            recent: Vec::new(),
        }
    }
}

impl NowPlayingMode {
    /// 關閉卡片內的裝置清單。
    pub fn close_outputs(&mut self) {
        self.outputs.close();
    }

    /// 格式化時間：`mm:ss`，滿一小時為 `h:mm:ss`。
    #[must_use]
    pub fn format_mm_ss(secs: u32) -> String {
        let (hours, mins, rem) = (secs / 3_600, secs / 60 % 60, secs % 60);
        if hours > 0 {
            format!("{hours}:{mins:02}:{rem:02}")
        } else {
            format!("{mins:02}:{rem:02}")
        }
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
                            "vinyl" => PlayerStyle::Vinyl,
                            "lyrics" => PlayerStyle::Lyrics,
                            "spectrum" => PlayerStyle::Spectrum,
                            _ => PlayerStyle::Classic,
                        };
                    }
                    "lyrics_state" => {
                        self.lyrics = lyrics::Lyrics::parse(val);
                        self.wordless = self.lyrics.wordless().unwrap_or(self.wordless);
                    }
                    "show_source_app" => {
                        self.show_source_app = val == "true" || val == "1";
                    }
                    "show_timeline" => {
                        self.show_timeline = val == "true" || val == "1";
                    }
                    "volume_step" => {
                        if let Ok(step) = val.parse::<u8>() {
                            self.volume_step = step.clamp(2, 20);
                        }
                    }
                    STATE_KEY => self.apply_timeline(val),
                    "audio_devices_state" => {
                        self.parse_devices_state(val);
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

    fn artist(&self) -> &str {
        self.media.as_ref().map_or("", |m| m.artist.as_str())
    }

    fn album(&self) -> &str {
        self.media.as_ref().map_or("", |m| m.album.as_str())
    }

    /// 演出者與專輯合成一行；缺少任一項時只列另一項，皆無時為空字串。
    fn artist_album(&self) -> String {
        [self.artist(), self.album()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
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
        self.timeline_drawn.set(true);
        match &self.media {
            Some(m) if m.duration_secs > 0 => (
                Self::format_mm_ss(m.position_secs),
                Self::format_mm_ss(m.duration_secs),
            ),
            _ => (String::new(), String::new()),
        }
    }

    /// 2×4 以下是否顯示播放進度：大封面、沒有播放會話與總長未知（播放器沒有回報）時不顯示。
    fn timeline_visible(&self) -> bool {
        self.style != PlayerStyle::Minimal && self.has_length()
    }

    /// 有開啟播放進度，而且知道總長。4×4 與 6×4 的每種風格都依此顯示進度。
    fn has_length(&self) -> bool {
        self.show_timeline && self.media.as_ref().is_some_and(|m| m.duration_secs > 0)
    }

    /// 專輯封面：像素由宿主填入，沒有封面時宿主畫音符；沒有曲目時不要求封面，只畫灰色音符。
    fn cover(&self, side: u16) -> UiNode {
        let asset_id = if self.media.is_some() {
            format!("cover@{side}")
        } else {
            format!("icon:music:secondary@{side}")
        };
        UiNode::Image {
            asset_id,
            corner_radius: (f32::from(side) * 0.1).clamp(8.0, 14.0),
        }
    }

    /// 來源播放器（例：`Spotify`），暫停時加上狀態（`Spotify · 已暫停`）：播放中看播放鍵就知道。
    /// 都沒有時為空字串。
    /// 剛才的裝置切換失敗時，短暫改為「無法切換」。
    fn source_line(&self) -> String {
        if self.outputs.failed() {
            return SWITCH_FAILED.to_string();
        }
        self.source_state()
    }

    /// 來源與播放狀態，不管切換裝置有沒有失敗（同一張卡片上的裝置清單會說明）。
    fn source_state(&self) -> String {
        let status = if self.media.is_some() && !self.is_playing() {
            "已暫停"
        } else {
            ""
        };
        let source = self.source_name();
        match (source.is_empty(), status.is_empty()) {
            (false, false) => format!("{source} · {status}"),
            (false, true) => source.to_string(),
            (true, _) => status.to_string(),
        }
    }

    /// 來源列的顏色：平時為 `usual`，說明「無法切換」時為警示色。
    const fn source_color(&self, usual: SemanticColor) -> SemanticColor {
        if self.outputs.failed() {
            SemanticColor::Warning
        } else {
            usual
        }
    }

    /// 曲名為主色；「未在播放」是說明，用次要色。
    const fn title_color(&self) -> SemanticColor {
        if self.media.is_some() {
            SemanticColor::Primary
        } else {
            SemanticColor::Secondary
        }
    }

    /// 曲名：依可用寬度縮小字級，仍放不下時由排版引擎省略。
    fn title_node(&self, width_dip: f32, sizes: &[f32]) -> UiNode {
        let title = self.track_title();
        label(
            title,
            fit_font_size(title, width_dip, sizes),
            600,
            self.title_color(),
        )
    }

    /// 曲名，最多 `max_lines` 行：用整個曲名放得下的最大字級，都放不下時用最小的，
    /// 最後一行由排版引擎省略。
    fn title_block(&self, width_dip: f32, sizes: &[f32], max_lines: usize, center: bool) -> UiNode {
        let title = self.track_title();
        let (size, lines) = wrap_title(title, width_dip, sizes, max_lines);
        let mut nodes: Vec<UiNode> = lines
            .into_iter()
            .map(|line| {
                let line = if center {
                    format!("[center]{line}")
                } else {
                    line
                };
                label(line, size, 600, self.title_color())
            })
            .collect();
        match (nodes.len(), nodes.pop()) {
            (1, Some(only)) => only,
            (_, last) => {
                nodes.extend(last);
                column(0.0, nodes)
            }
        }
    }

    /// 播放進度條；播放器允許改變位置時有旋鈕，可以拖曳。
    fn progress_bar(&self) -> UiNode {
        self.timeline_drawn.set(true);
        if self.seekable() {
            return UiNode::Slider {
                action_id: playhead::SEEK.to_string(),
                label: "播放位置".to_string(),
                ratio: self.progress_ratio(),
                color: SemanticColor::Accent,
            };
        }
        UiNode::ProgressBar {
            label: String::new(),
            ratio: self.progress_ratio(),
            value_text: String::new(),
            color: SemanticColor::Accent,
        }
    }

    fn time_node(text: String) -> UiNode {
        value(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)
    }

    /// 進度條，其下兩端為已播與總長。
    fn timeline(&self) -> UiNode {
        let (elapsed, total) = self.timeline_ends();
        column(
            1.0,
            vec![
                self.progress_bar(),
                row(
                    8.0,
                    vec![
                        Self::time_node(elapsed),
                        UiNode::Spacer,
                        Self::time_node(total),
                    ],
                ),
            ],
        )
    }

    /// 播放鍵的圖示：有曲目時為強調色實心膠囊；沒有可播放的曲目時為一般灰底，不引導按下。
    fn play_icon(&self) -> &'static str {
        if self.is_playing() {
            "pause:primary"
        } else if self.media.is_some() {
            "play:primary"
        } else {
            "play"
        }
    }

    /// 上一首／播放暫停／下一首：只有播放鍵有底色（有曲目時為強調色實心膠囊），副鍵為無底色圖示。
    /// 沒有曲目時只有播放鍵。
    fn transport(&self, keys: TransportKeys) -> UiNode {
        let key = |action: &str, icon: &str, width: f32| {
            let button = icon_button(action, icon).with_width(width);
            match keys.height {
                Some(height) => button.with_size_hint(height),
                None => button,
            }
        };
        let play = key("play_pause", self.play_icon(), keys.main);
        if self.media.is_none() {
            return row(0.0, vec![play]);
        }
        row(
            keys.gap,
            vec![
                key("prev", "prev:plain", keys.side),
                play,
                key("next", "next:plain", keys.side),
            ],
        )
    }

    /// 音量滑桿列：喇叭圖示、滑桿與百分比；滑桿佔滿其餘寬度，方便拖曳。
    fn volume_row(&self) -> UiNode {
        let icon = if self.muted {
            "[speaker_mute]"
        } else {
            "[speaker]"
        };
        row(
            8.0,
            vec![
                value(icon, 13.0, 500, SemanticColor::Secondary),
                volume_slider(self.volume_pct, self.muted).with_flex_share(1.0),
                trailing_value(
                    value(self.volume_text(), 13.0, 600, volume_color(self.muted)),
                    VOLUME_TEXT_WIDTH,
                ),
            ],
        )
    }

    fn volume_text(&self) -> String {
        self.volume_pct
            .map_or_else(String::new, |pct| format!("{pct}%"))
    }

    fn parse_devices_state(&mut self, raw: &str) {
        let (raw, failed) = outputs::split_failed(raw);
        let mut live = self.volume_pct.map(|pct| (pct, self.muted));
        apply_device_push(&mut self.devices, raw, &mut live);
        self.volume_pct = live.map(|(pct, _)| pct);
        if let Some((_, muted)) = live {
            self.muted = muted;
        }
        self.outputs.on_devices(&self.devices, failed);
    }

    /// 設定主音量，並同步使用中裝置列的百分比。
    fn set_master(&mut self, volume_pct: Option<u8>, muted: bool) {
        self.volume_pct = volume_pct;
        self.muted = muted;
        if let Some(pct) = volume_pct {
            sync_default_device(&mut self.devices, pct, muted);
        }
    }

    /// 處理音量拖曳／點擊載荷：`pos:<rx>:<ry>`（rx／ry 為游標在 Button 矩形內的位置，0.0000–1.0000）。
    /// 水平條以 rx 為音量軸；同一個值可能在同一幀抵達最多三次（拖曳取樣、放開與純點擊），此處具冪等性。
    fn set_volume_from_payload(&mut self, payload: Option<&str>) -> bool {
        let Some(pct) = volume_from_payload(payload) else {
            return false;
        };
        let changed = self.volume_pct != Some(pct) || (pct > 0 && self.muted);
        if !changed {
            return false;
        }
        self.set_master(Some(pct), self.muted && pct == 0);
        let _ = host_open_uri(&format!("deskkit-action://audio/set-volume?{pct}"));
        true
    }

    /// 封面旁的文字欄，最多 `max_lines` 行：曲名、演出者與專輯、來源。
    /// 演出者與專輯合成一行放不下時拆成兩行；行數不夠時先省去來源。
    fn track_column(
        &self,
        width: f32,
        title_sizes: &[f32],
        max_lines: usize,
        source: &str,
    ) -> UiNode {
        let line = |text: &str, color: SemanticColor| {
            let size = fit_font_size(text, width, &[13.0, FONT_SECONDARY_MIN_DIP]);
            label(text, size, 500, color)
        };
        let mut lines = vec![self.title_node(width, title_sizes)];
        let combined = self.artist_album();
        if text_fits(&combined, width, FONT_SECONDARY_MIN_DIP) {
            if !combined.is_empty() {
                lines.push(line(&combined, SemanticColor::Secondary));
            }
        } else {
            for part in [self.artist(), self.album()] {
                if !part.is_empty() {
                    lines.push(line(part, SemanticColor::Secondary));
                }
            }
        }
        if !source.is_empty() {
            // 「無法切換」不能因為行數不夠而看不到；裝置清單已經說明時，這裡是一般的來源
            let color = if source == SWITCH_FAILED {
                lines.truncate(max_lines.saturating_sub(1));
                SemanticColor::Warning
            } else {
                SemanticColor::Tertiary
            };
            lines.push(line(source, color));
        }
        lines.truncate(max_lines);
        column(1.0, lines).with_flex_share(1.0)
    }

    /// 封面在左、曲目資訊在右的標頭列。
    fn header_row(
        &self,
        width: f32,
        cover: u16,
        title_sizes: &[f32],
        max_lines: usize,
        source: &str,
        key: Option<UiNode>,
    ) -> UiNode {
        let mut text_width = width - f32::from(cover) - HEADER_GAP_DIP;
        if key.is_some() {
            text_width -= OUTPUT_KEY_DIP + HEADER_GAP_DIP;
        }
        let mut children = vec![
            self.cover(cover),
            self.track_column(text_width, title_sizes, max_lines, source),
        ];
        children.extend(key);
        row(HEADER_GAP_DIP, children)
    }

    /// 四格高的卡片選輸出裝置時，留在清單上方的曲目與音量，以及它們的高度。
    fn above_outputs(&self, width: f32) -> (UiNode, f32) {
        const COVER: u16 = 44;
        let header = self.header_row(width, COVER, &[15.0, 14.0, 13.0], 2, "", None);
        let mut items = vec![header];
        let mut height = f32::from(COVER);
        if self.volume_pct.is_some() {
            items.push(self.volume_row());
            height += 6.0 + VOLUME_ROW_DIP;
        }
        (column(6.0, items), height)
    }

    /// 4×2：封面與曲目資訊在上，進度與控制列貼底。
    /// 極簡曲目改為滿高封面；錄音室混音以全寬音量滑桿取代進度條，播放時間仍在控制列兩端。
    fn render_medium(&self, width: f32) -> UiNode {
        if self.media.is_none() {
            return if self.volume_pct.is_some() {
                self.render_medium_idle(width)
            } else {
                self.render_waiting(WidgetSize::Medium4x2)
            };
        }
        if self.style == PlayerStyle::Minimal {
            return self.render_medium_minimal(width);
        }
        let studio = self.style == PlayerStyle::Studio;
        let timeline = self.timeline_visible();
        let mut items = vec![
            self.header_row(
                width,
                MEDIUM_COVER_DIP,
                &[17.0, 15.0, 14.0, 13.0],
                3,
                self.source_name(),
                outputs::output_key(&self.devices),
            ),
            UiNode::Spacer,
        ];
        if studio {
            items.push(self.volume_row());
        } else if timeline {
            items.push(self.progress_bar());
        }
        let keys = self.transport(TransportKeys {
            side: 36.0,
            main: 52.0,
            gap: 10.0,
            height: None,
        });
        if timeline {
            let (elapsed, total) = self.timeline_ends();
            items.push(row(
                8.0,
                vec![
                    Self::time_node(elapsed),
                    UiNode::Spacer,
                    keys,
                    UiNode::Spacer,
                    Self::time_node(total),
                ],
            ));
        } else {
            items.push(centered(keys));
        }
        card(if studio { 2.0 } else { 4.0 }, items)
    }

    /// 4×2 極簡曲目：封面用滿卡片高度，右欄為曲目資訊與控制鍵。
    fn render_medium_minimal(&self, width: f32) -> UiNode {
        let text_width = width - f32::from(FULL_COVER_DIP) - 16.0;
        UiNode::HStack {
            gap: 16.0,
            padding: CARD_PADDING_DIP,
            children: vec![
                // 兩欄都是直欄時才等高：曲目貼頂、按鍵貼底，和封面對齊
                column(0.0, vec![self.cover(FULL_COVER_DIP)]).with_width(f32::from(FULL_COVER_DIP)),
                column(
                    0.0,
                    vec![
                        row(
                            0.0,
                            vec![self.track_column(
                                text_width,
                                &[17.0, 15.0, 14.0, 13.0],
                                4,
                                self.source_name(),
                            )],
                        ),
                        UiNode::Spacer,
                        centered(self.transport(TransportKeys {
                            side: 36.0,
                            main: 60.0,
                            gap: 8.0,
                            height: None,
                        })),
                    ],
                )
                .with_flex_share(1.0),
            ],
        }
    }
}

/// 改用輸出裝置失敗時的說明。
const SWITCH_FAILED: &str = "無法切換";

/// 傳輸控制鍵的尺寸 (DIP)。
#[derive(Debug, Clone, Copy)]
struct TransportKeys {
    /// 上一首／下一首的寬度
    side: f32,
    /// 播放／暫停的寬度
    main: f32,
    /// 鍵距
    gap: f32,
    /// 指定高度；`None` 為宿主標準高度
    height: Option<f32>,
}

/// 2×2 的傳輸控制鍵。
const SMALL_KEYS: TransportKeys = TransportKeys {
    side: 34.0,
    main: 48.0,
    gap: 6.0,
    height: None,
};

/// 2×2 封面邊長 (DIP)。
const SMALL_COVER_DIP: u16 = 48;
/// 4×2 標頭封面邊長 (DIP)。
const MEDIUM_COVER_DIP: u16 = 56;
/// 4×2 極簡曲目的封面邊長 (DIP)：卡片扣除上下內距的高度。
const FULL_COVER_DIP: u16 = 128;
/// 封面與曲目文字的間距 (DIP)。
const HEADER_GAP_DIP: f32 = 12.0;
/// 音量百分比的固定寬度 (DIP)：數字變動時滑桿長度不變。
const VOLUME_TEXT_WIDTH: f32 = 40.0;
/// 音量列的高度 (DIP)：宿主滑桿的標準高度。
const VOLUME_ROW_DIP: f32 = 28.0;

impl Widget for NowPlayingMode {
    fn id(&self) -> &'static str {
        PACKAGE_ID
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
        let mut changed = self.outputs.tick(batch.timestamp_ms);
        changed |= self.update_media(batch.media.as_ref(), batch.timestamp_ms);
        if let Some(ref audio) = batch.audio {
            if self.volume_pct != Some(audio.volume_pct) || self.muted != audio.muted {
                self.set_master(Some(audio.volume_pct), audio.muted);
                changed = true;
            }
        }
        changed
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        self.tick(timestamp_ms)
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        if let Some(changed) = self.outputs.on_action(action_id, &mut self.devices) {
            if let Some(dev) = self.devices.iter().find(|d| d.is_default) {
                (self.volume_pct, self.muted) = (Some(dev.volume_pct), dev.muted);
            }
            return changed;
        }
        if let Some(payload) = preset_payload(action_id) {
            return self.set_volume_from_payload(Some(&payload));
        }
        if action_id.contains(':') {
            let changed = adjust_listed_device(&mut self.devices, action_id, self.volume_step);
            if let Some(dev) = self
                .devices
                .iter()
                .find(|d| d.is_default)
                .filter(|_| changed)
            {
                (self.volume_pct, self.muted) = (Some(dev.volume_pct), dev.muted);
            }
            return changed;
        }
        match action_id {
            "play_pause" => {
                // 沒有媒體時，翻轉不影響任何狀態；只有實際存在媒體才回報「畫面會變」
                let changed = if let Some(ref mut m) = self.media {
                    m.is_playing = !m.is_playing;
                    true
                } else {
                    false
                };
                let _ = host_open_uri("deskkit-action://media/play-pause");
                changed
            }
            "prev" => {
                // 曲目變化由 SMTC 遙測送回，on_telemetry 偵測到差異時才重繪
                let _ = host_open_uri("deskkit-action://media/prev");
                false
            }
            "next" => {
                let _ = host_open_uri("deskkit-action://media/next");
                false
            }
            "vol_down" => {
                // 與宿主 AdjustVolumePercent 同步：每次 10%
                self.set_master(
                    self.volume_pct.map(|pct| pct.saturating_sub(10)),
                    self.muted,
                );
                let _ = host_open_uri("deskkit-action://audio/vol-down");
                true
            }
            "vol_up" => {
                let next = self.volume_pct.map(|pct| pct.saturating_add(10).min(100));
                self.set_master(next, false);
                let _ = host_open_uri("deskkit-action://audio/vol-up");
                true
            }
            "toggle_mute" => {
                self.set_master(self.volume_pct, !self.muted);
                let _ = host_open_uri("deskkit-action://audio/mute");
                true
            }
            "cycle_style" => {
                self.style = match self.style {
                    PlayerStyle::Classic => PlayerStyle::Minimal,
                    PlayerStyle::Minimal => PlayerStyle::Studio,
                    _ => PlayerStyle::Classic,
                };
                true
            }
            "pick_lyrics" => {
                let _ = host_open_uri("deskkit-action://lyrics/pick-folder");
                false
            }
            "refresh_devices" => {
                let _ = host_open_uri("deskkit-action://audio/refresh-devices");
                // 本地無狀態變化；裝置清單由宿主掃描後重新注入
                false
            }
            _ => false,
        }
    }

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        if action_id == "volume_set" {
            return self.set_volume_from_payload(payload);
        }
        if action_id == playhead::SEEK {
            return self.on_seek(payload);
        }
        self.on_action(action_id)
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = flatten(&self.on_render(ctx));
        playhead::slim_seek_bar(&mut flat);
        // 按鈕上的名稱可能縮短過：螢幕閱讀器仍唸完整名稱
        outputs::name_buttons(&mut flat, &self.devices);
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        self.timeline_drawn.set(false);
        // 1×2 與 2×1 放不下清單
        if self.outputs.is_open(&self.devices) && !ctx.size.is_slim() {
            let width = ctx.width_dip - 2.0 * CARD_PADDING_DIP;
            let above = (ctx.height_dip > 200.0).then(|| self.above_outputs(width));
            // 四格寬以上仍可換歌與暫停
            let below = matches!(ctx.size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4)
                .then(|| (self.large_keys(), large::KEYS_DIP));
            return self.outputs.render(ctx, &self.devices, above, below);
        }
        let width = ctx.width_dip - 2.0 * ctx.size.card_padding();
        if matches!(
            self.style,
            PlayerStyle::Vinyl | PlayerStyle::Lyrics | PlayerStyle::Spectrum
        ) {
            return self.render_live(ctx.size, width);
        }
        match ctx.size {
            WidgetSize::Narrow1x2 => self.render_narrow(width),
            WidgetSize::Short2x1 => self.render_short(width),
            WidgetSize::Small2x2 => self.render_small(width),
            WidgetSize::Tall2x4 => self.render_tall(width),
            WidgetSize::Medium4x2 => self.render_medium(width),
            WidgetSize::Large4x4 => self.render_large(width),
            WidgetSize::XLarge6x4 => self.render_xlarge(width),
        }
    }
}

#[cfg(test)]
mod tests;
