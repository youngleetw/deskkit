//! 正在播放模式（`now-playing`）：曲目資訊與播放控制（Windows 11 原生 SMTC）。
//!
//! 透過 `media.now_playing` 與 `audio.volume` 權限接收 Windows 11 SMTC 播放會話與主音量快照，
//! 並經由授權之 `deskkit-action://media/{prev,play-pause,next}` 與音訊指令控制播放。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_GAP_DIP, CARD_PADDING_DIP, FONT_SECONDARY_MIN_DIP, FlatUiNode, FrameContext,
    MaskedTelemetryBatch, MediaSnapshot, SemanticColor, UiNode, Widget, WidgetSize, host_open_uri,
};

use crate::outputs::{self, LABEL_INSET_DIP, OUTPUT_KEY_DIP, OutputPicker, SET_DEVICE};
use crate::shared::{
    MixerDevice, PACKAGE_ID, apply_device_push, card, centered, column, fit_font_size, flatten,
    icon_button, label, name_with_suffix, row, sync_default_device, text_fits, trailing_value,
    value, volume_from_payload, volume_slider, volume_text,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlayerStyle {
    Classic,
    Minimal,
    Studio,
}

/// 媒體正在播放小工具（支援 2×2 / 4×2 / 4×4 / 6×4）。
#[derive(Debug)]
pub struct NowPlayingMode {
    media: Option<MediaSnapshot>,
    /// 主音量；尚未收到音訊遙測或裝置清單時為 `None`
    volume_pct: Option<u8>,
    muted: bool,
    style: PlayerStyle,
    show_source_app: bool,
    show_timeline: bool,
    devices: Vec<MixerDevice>,
    outputs: OutputPicker,
}

impl Default for NowPlayingMode {
    fn default() -> Self {
        Self {
            media: None,
            volume_pct: None,
            muted: false,
            style: PlayerStyle::Classic,
            show_source_app: true,
            show_timeline: true,
            devices: Vec::new(),
            outputs: OutputPicker::default(),
        }
    }
}

impl NowPlayingMode {
    /// 關閉卡片內的裝置清單。
    pub fn close_outputs(&mut self) {
        self.outputs.close();
    }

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
        match &self.media {
            Some(m) if m.duration_secs > 0 => (
                Self::format_mm_ss(m.position_secs),
                Self::format_mm_ss(m.duration_secs),
            ),
            _ => (String::new(), String::new()),
        }
    }

    /// 是否顯示播放進度：極簡曲目、沒有播放會話與總長未知（播放器沒有回報）時不顯示。
    fn timeline_visible(&self) -> bool {
        self.show_timeline
            && self.style != PlayerStyle::Minimal
            && self.media.as_ref().is_some_and(|m| m.duration_secs > 0)
    }

    /// 封面佔位（目前沒有專輯圖片來源）：`@<邊長>` 指定顯示尺寸，圓角隨邊長放大；沒有曲目時為灰色。
    fn cover(&self, side: u16) -> UiNode {
        let tone = if self.media.is_some() {
            ""
        } else {
            ":secondary"
        };
        UiNode::Image {
            asset_id: format!("icon:music{tone}@{side}"),
            corner_radius: (f32::from(side) * 0.21).clamp(10.0, 20.0),
        }
    }

    /// 來源播放器與播放狀態（例：`Spotify · 正在播放`）；兩者皆無時為空字串。
    /// 剛才的裝置切換失敗時，短暫改為「無法切換」。
    fn source_line(&self) -> String {
        if self.outputs.failed() {
            return "無法切換".to_string();
        }
        let status = if self.is_playing() {
            "正在播放"
        } else if self.media.is_some() {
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

    /// 播放進度條。
    fn progress_bar(&self) -> UiNode {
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

    /// 上一首／播放暫停／下一首：只有播放鍵有底色（有曲目時為強調色實心膠囊），副鍵為無底色圖示。
    fn transport(&self, keys: TransportKeys) -> UiNode {
        let key = |action: &str, icon: &str, width: f32| {
            let button = icon_button(action, icon).with_width(width);
            match keys.height {
                Some(height) => button.with_size_hint(height),
                None => button,
            }
        };
        let play_icon = if self.is_playing() {
            "pause:primary"
        } else if self.media.is_some() {
            "play:primary"
        } else {
            // 沒有可播放的曲目：一般灰底，不以強調色引導按下
            "play"
        };
        row(
            keys.gap,
            vec![
                key("prev", "prev:plain", keys.side),
                key("play_pause", play_icon, keys.main),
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
                    value(self.volume_text(), 13.0, 600, SemanticColor::Primary),
                    VOLUME_TEXT_WIDTH,
                ),
            ],
        )
    }

    /// 音量純顯示（沒有滑桿的版面）。
    fn volume_caption(&self) -> UiNode {
        let icon = if self.muted {
            "[speaker_mute]"
        } else {
            "[speaker]"
        };
        value(
            format!("{icon} {}", self.volume_text()).trim_end(),
            FONT_SECONDARY_MIN_DIP,
            500,
            SemanticColor::Secondary,
        )
    }

    fn volume_text(&self) -> String {
        self.volume_pct
            .map_or_else(String::new, |pct| volume_text(pct, self.muted))
    }

    /// 輸出裝置列：每列一顆按鈕，點擊改用那個裝置；放不下全部時第二列旁邊有打開清單的鍵。
    /// 按鈕鎖定寬度，過長的名稱縮短後音量仍看得見。只有一個裝置時只寫名稱。
    fn device_rows(&self, width_dip: f32) -> UiNode {
        if let [only] = self.devices.as_slice() {
            return row(
                8.0,
                vec![
                    value(
                        format!("[{}]", only.icon()),
                        13.0,
                        500,
                        SemanticColor::Secondary,
                    ),
                    label(
                        &only.name,
                        FONT_SECONDARY_MIN_DIP,
                        500,
                        SemanticColor::Secondary,
                    )
                    .with_flex_share(1.0),
                ],
            );
        }
        let shown = outputs::shown_devices(&self.devices, DEVICE_ROW_MAX);
        let more = self.devices.len() > shown.len();
        let rows = shown
            .iter()
            .enumerate()
            .filter_map(|(at, &idx)| {
                let dev = self.devices.get(idx)?;
                let with_more = more && at + 1 == shown.len();
                let width = if with_more {
                    width_dip - outputs::MORE_KEY_DIP - DEVICE_GAP_DIP
                } else {
                    width_dip
                };
                let icon = if dev.is_default { "check" } else { dev.icon() };
                let button = UiNode::Button {
                    action_id: format!("{SET_DEVICE}{}", dev.id),
                    label: name_with_suffix(
                        &dev.name,
                        &dev.value_text(),
                        width - LABEL_INSET_DIP,
                        FONT_SECONDARY_MIN_DIP,
                    ),
                    icon: Some(icon.to_string()),
                }
                .with_width(width);
                Some(if with_more {
                    let key =
                        icon_button(outputs::OPEN, "more:plain").with_width(outputs::MORE_KEY_DIP);
                    row(DEVICE_GAP_DIP, vec![button, key])
                } else {
                    button
                })
            })
            .collect();
        column(6.0, rows)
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

    /// 2×2：封面、曲名、演出者，傳輸控制貼底；封面右側的空位放輸出裝置鍵。
    fn render_small(&self, width: f32) -> UiNode {
        let mut top = vec![self.cover(SMALL_COVER_DIP), UiNode::Spacer];
        top.extend(outputs::output_key(&self.devices));
        let mut items = vec![
            row(0.0, top),
            UiNode::Spacer,
            self.title_node(width, &[15.0, 14.0, 13.0]),
        ];
        let artist = if self.artist().is_empty() {
            self.album()
        } else {
            self.artist()
        };
        if !artist.is_empty() {
            items.push(label(
                artist,
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Secondary,
            ));
        }
        items.push(UiNode::Spacer);
        items.push(centered(self.transport(TransportKeys {
            side: 34.0,
            main: 48.0,
            gap: 6.0,
            height: None,
        })));
        card(0.0, items)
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
            lines.push(line(source, self.source_color(SemanticColor::Tertiary)));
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

    /// 4×2：封面與曲目資訊在上，進度與控制列貼底。
    /// 極簡曲目改為滿高封面；錄音室混音以全寬音量滑桿取代進度條，播放時間仍在控制列兩端。
    fn render_medium(&self, width: f32) -> UiNode {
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
                self.cover(FULL_COVER_DIP),
                column(
                    10.0,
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
                        self.transport(TransportKeys {
                            side: 36.0,
                            main: 60.0,
                            gap: 8.0,
                            height: None,
                        }),
                    ],
                )
                .with_flex_share(1.0),
            ],
        }
    }

    /// 4×4 底部置中的一行：來源、播放狀態與音量。
    fn large_footer(&self) -> UiNode {
        let source = self.source_line();
        let mut children = vec![UiNode::Spacer];
        if !source.is_empty() {
            children.push(label(
                source,
                FONT_SECONDARY_MIN_DIP,
                500,
                self.source_color(SemanticColor::Secondary),
            ));
        }
        children.push(self.volume_caption());
        children.push(UiNode::Spacer);
        row(12.0, children)
    }

    /// 4×4：有輸出裝置時封面與曲目並排，騰出下半部給控制與裝置；沒有時封面置中作為主視覺。
    fn render_large(&self, width: f32) -> UiNode {
        let has_devices = !self.devices.is_empty();
        let studio = self.style == PlayerStyle::Studio;
        let mut items = Vec::with_capacity(9);
        if has_devices && self.style != PlayerStyle::Minimal {
            // 錄音室混音沒有頁尾：來源與播放狀態放在標頭；其他風格放在頁尾
            let source = if studio {
                self.source_line()
            } else {
                String::new()
            };
            items.push(self.header_row(
                width,
                SIDE_COVER_DIP,
                &[20.0, 17.0, 15.0, 14.0, 13.0],
                4,
                &source,
                None,
            ));
        } else {
            let cover = if has_devices || studio {
                SIDE_COVER_DIP
            } else {
                HERO_COVER_DIP
            };
            items.push(centered(self.cover(cover)));
            items.push(UiNode::Spacer);
            let title = self.track_title();
            items.push(label(
                format!("[center]{title}"),
                fit_font_size(title, width, &[20.0, 17.0, 15.0]),
                600,
                self.title_color(),
            ));
            let artist = self.artist_album();
            if !artist.is_empty() {
                items.push(label(
                    format!("[center]{artist}"),
                    fit_font_size(&artist, width, &[14.0, 13.0, FONT_SECONDARY_MIN_DIP]),
                    500,
                    SemanticColor::Secondary,
                ));
            }
        }
        items.push(UiNode::Spacer);
        if self.timeline_visible() {
            items.push(self.timeline());
        }
        items.push(centered(self.transport(LARGE_KEYS)));
        if studio {
            items.push(self.volume_row());
        }
        items.push(UiNode::Spacer);
        let mut bottom = Vec::with_capacity(2);
        if has_devices {
            bottom.push(self.device_rows(width));
        }
        if !studio {
            bottom.push(self.large_footer());
        }
        if !bottom.is_empty() {
            items.push(column(CARD_GAP_DIP, bottom));
        }
        if studio && !has_devices {
            items.push(centered(label(
                self.source_line(),
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Secondary,
            )));
        }
        card(4.0, items)
    }

    /// 6×4：左欄為大封面與來源，右欄由上而下為曲目資訊、播放控制，底部為輸出裝置與音量。
    fn render_xlarge(&self, width: f32) -> UiNode {
        let right_width = width - f32::from(WIDE_COVER_DIP) - WIDE_COLUMN_GAP_DIP;
        let left = column(
            0.0,
            vec![
                self.cover(WIDE_COVER_DIP),
                UiNode::Spacer,
                label(
                    self.source_line(),
                    13.0,
                    500,
                    self.source_color(SemanticColor::Secondary),
                ),
            ],
        )
        .with_width(f32::from(WIDE_COVER_DIP));

        let mut right = vec![self.title_node(right_width, &[24.0, 20.0, 17.0, 15.0, 14.0])];
        for (text, size, color) in [
            (self.artist(), 15.0, SemanticColor::Primary),
            (self.album(), 13.0, SemanticColor::Secondary),
        ] {
            if !text.is_empty() {
                right.push(label(
                    text,
                    fit_font_size(text, right_width, &[size, 13.0, FONT_SECONDARY_MIN_DIP]),
                    500,
                    color,
                ));
            }
        }
        right.push(UiNode::Spacer);
        if self.timeline_visible() {
            right.push(self.timeline());
        }
        right.push(centered(self.transport(LARGE_KEYS)));
        right.push(UiNode::Spacer);
        let studio = self.style == PlayerStyle::Studio;
        if studio {
            right.push(self.volume_row());
        }
        let mut bottom = Vec::with_capacity(2);
        if !self.devices.is_empty() {
            bottom.push(self.device_rows(right_width));
        }
        if !studio {
            bottom.push(row(0.0, vec![UiNode::Spacer, self.volume_caption()]));
        }
        if !bottom.is_empty() {
            right.push(column(CARD_GAP_DIP, bottom));
        }
        UiNode::HStack {
            gap: WIDE_COLUMN_GAP_DIP,
            padding: CARD_PADDING_DIP,
            children: vec![left, column(4.0, right).with_width(right_width)],
        }
    }
}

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

/// 4×4 / 6×4 的傳輸控制鍵。
const LARGE_KEYS: TransportKeys = TransportKeys {
    side: 40.0,
    main: 68.0,
    gap: 16.0,
    height: Some(40.0),
};

/// 2×2 封面邊長 (DIP)。
const SMALL_COVER_DIP: u16 = 48;
/// 4×2 標頭封面邊長 (DIP)。
const MEDIUM_COVER_DIP: u16 = 56;
/// 4×2 極簡曲目的封面邊長 (DIP)：卡片扣除上下內距的高度。
const FULL_COVER_DIP: u16 = 128;
/// 4×4 與曲目並排、或下方還有裝置清單時的封面邊長 (DIP)。
const SIDE_COVER_DIP: u16 = 96;
/// 4×4 置中主視覺封面邊長 (DIP)。
const HERO_COVER_DIP: u16 = 124;
/// 6×4 左欄封面邊長 (DIP)：宿主圖片節點允許的上限。
const WIDE_COVER_DIP: u16 = 240;
/// 封面與曲目文字的間距 (DIP)。
const HEADER_GAP_DIP: f32 = 12.0;
/// 6×4 左右兩欄間距 (DIP)。
const WIDE_COLUMN_GAP_DIP: f32 = 20.0;
/// 音量百分比的固定寬度 (DIP)：數字變動時滑桿長度不變。
const VOLUME_TEXT_WIDTH: f32 = 40.0;
/// 裝置按鈕與打開清單的鍵之間 (DIP)。
const DEVICE_GAP_DIP: f32 = 6.0;
/// 卡面最多列出的輸出裝置數。
const DEVICE_ROW_MAX: usize = 2;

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
        if self.media != batch.media {
            self.media.clone_from(&batch.media);
            changed = true;
        }
        if let Some(ref audio) = batch.audio {
            if self.volume_pct != Some(audio.volume_pct) || self.muted != audio.muted {
                self.set_master(Some(audio.volume_pct), audio.muted);
                changed = true;
            }
        }
        changed
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        if let Some(changed) = self.outputs.on_action(action_id, &mut self.devices) {
            if let Some(dev) = self.devices.iter().find(|d| d.is_default) {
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
                    PlayerStyle::Studio => PlayerStyle::Classic,
                };
                true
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
        self.on_action(action_id)
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = flatten(&self.on_render(ctx));
        // 按鈕上的名稱可能縮短過：螢幕閱讀器仍唸完整名稱
        outputs::name_buttons(&mut flat, &self.devices);
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        if self.outputs.is_open(&self.devices) {
            return self.outputs.render(ctx, &self.devices);
        }
        let width = ctx.width_dip - 2.0 * CARD_PADDING_DIP;
        match ctx.size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => self.render_small(width),
            WidgetSize::Medium4x2 => self.render_medium(width),
            WidgetSize::Large4x4 => self.render_large(width),
            WidgetSize::XLarge6x4 => self.render_xlarge(width),
        }
    }
}

#[cfg(test)]
mod tests;
