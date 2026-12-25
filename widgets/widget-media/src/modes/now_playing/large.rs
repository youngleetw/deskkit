//! 正在播放的 4×4 與 6×4：曲目、進度與控制之外，同時調整音量與輸出裝置。
//!
//! 三種風格的編排不同：經典是「曲目在上、裝置在下」；大封面以封面為主，曲目資訊在旁邊或下方；
//! 含音量是小型播放器加上每台裝置自己的音量。沒有播放時，音量與裝置用掉曲目的空間。

use deskkit_sdk::{
    CARD_PADDING_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
};

use super::{NowPlayingMode, PlayerStyle, SMALL_KEYS, TransportKeys, VOLUME_TEXT_WIDTH};
use crate::panel::{
    self, Detail, SECTION_DIP, fact, heading, output_panel, section_break, section_title,
};
use crate::shared::{
    card, centered, column, icon_button, label, row, trailing_value, value, volume_slider,
};

/// 4×4 與 6×4 的內容高度 (DIP)。
const CONTENT_DIP: f32 = 304.0;
/// 6×4 左右兩欄之間、中央有分隔線時的單側間距 (DIP)。
const GUTTER_DIP: f32 = 20.0;
/// 進度條與時間列的高度 (DIP)。
const TIMELINE_DIP: f32 = 34.0;
/// 音量列的高度 (DIP)。
const VOLUME_DIP: f32 = 28.0;

pub(super) const KEYS: TransportKeys = TransportKeys {
    side: 40.0,
    main: 64.0,
    gap: 14.0,
    height: Some(36.0),
};
const KEYS_DIP: f32 = 36.0;

impl NowPlayingMode {
    fn has_volume(&self) -> bool {
        self.volume_pct.is_some()
    }

    /// 卡片上另有裝置清單時，切換失敗由清單的標題說明，這裡維持來源與狀態。
    fn panel_source(&self) -> String {
        if self.devices.len() > 1 {
            self.source_state()
        } else {
            self.source_line()
        }
    }

    pub(super) fn source_node(&self) -> UiNode {
        label(
            self.panel_source(),
            FONT_SECONDARY_MIN_DIP,
            500,
            SemanticColor::Tertiary,
        )
    }

    /// 進度條，其下為已播、剩餘與總長。
    fn full_timeline(&self) -> UiNode {
        let (elapsed, total) = self.timeline_ends();
        let mut ends = vec![Self::time_node(elapsed), UiNode::Spacer];
        if let Some(left) = self.remaining() {
            ends.push(value(
                format!("剩餘 {left}"),
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Tertiary,
            ));
            ends.push(UiNode::Spacer);
        }
        ends.push(Self::time_node(total));
        column(1.0, vec![self.progress_bar(), row(8.0, ends)])
    }

    /// 還有多久播完；長度未知時為 `None`。
    fn remaining(&self) -> Option<String> {
        let media = self.media.as_ref().filter(|m| m.duration_secs > 0)?;
        self.timeline_drawn.set(true);
        Some(Self::format_mm_ss(
            media.duration_secs.saturating_sub(media.position_secs),
        ))
    }

    /// 靜音鍵、滑桿與百分比。
    pub(super) fn volume_line(&self) -> UiNode {
        row(
            6.0,
            vec![
                self.mute_key(),
                volume_slider(self.volume_pct, self.muted).with_flex_share(1.0),
                trailing_value(self.percent(), VOLUME_TEXT_WIDTH),
            ],
        )
    }

    /// 窄卡片的音量：靜音鍵與滑桿，放不下百分比。
    pub(super) fn slim_volume(&self) -> UiNode {
        row(
            4.0,
            vec![
                self.mute_key(),
                volume_slider(self.volume_pct, self.muted).with_flex_share(1.0),
            ],
        )
    }

    fn percent(&self) -> UiNode {
        value(
            self.volume_text(),
            FONT_BODY_MIN_DIP,
            600,
            SemanticColor::Primary,
        )
    }

    /// 音量區塊：標題與百分比，下面是靜音鍵與滑桿。
    fn volume_section(&self) -> UiNode {
        column(
            4.0,
            vec![
                heading(section_title("音量"), Some(self.percent())),
                row(
                    6.0,
                    vec![
                        volume_slider(self.volume_pct, self.muted).with_flex_share(1.0),
                        self.mute_key(),
                    ],
                ),
            ],
        )
    }

    fn mute_key(&self) -> UiNode {
        let icon = if self.muted {
            "speaker_mute:plain"
        } else {
            "speaker:plain"
        };
        icon_button("toggle_mute", icon)
            .with_size_hint(28.0)
            .with_width(26.0)
    }

    fn panel(&self, width: f32, height: f32, detail: Detail) -> Option<UiNode> {
        output_panel(&self.outputs, &self.devices, width, height, None, detail)
    }

    /// 進度（沒有時不留空）與控制鍵。
    fn player_controls(&self, items: &mut Vec<UiNode>) -> f32 {
        let mut used = KEYS_DIP;
        if self.has_length() {
            items.push(self.full_timeline());
            items.push(UiNode::Spacer);
            used += TIMELINE_DIP;
        }
        items.push(centered(self.transport(KEYS)));
        used
    }

    /// 4×4。
    pub(super) fn render_large(&self, width: f32) -> UiNode {
        if self.media.is_none() {
            return self.render_idle(width, Detail::Bars);
        }
        match self.style {
            PlayerStyle::Minimal => self.render_large_cover(width),
            PlayerStyle::Studio => self.render_large_studio(width),
            _ => self.render_large_classic(width),
        }
    }

    /// 經典：曲目與控制在上，輸出裝置在下。
    fn render_large_classic(&self, width: f32) -> UiNode {
        const COVER: u16 = 72;
        let mut items = vec![
            self.header_row(
                width,
                COVER,
                &[20.0, 17.0, 15.0],
                4,
                &self.panel_source(),
                None,
            ),
            UiNode::Spacer,
        ];
        let used = f32::from(COVER) + self.player_controls(&mut items) + SECTION_DIP + 6.0;
        if self.has_volume() {
            section_break(&mut items);
            // 只有一台裝置時沒有清單，空間給音量滑桿
            if self.devices.len() <= 1 {
                items.push(self.volume_line());
                items.push(UiNode::Spacer);
            }
            items.extend(self.panel(width, CONTENT_DIP - used, Detail::Plain));
        } else {
            items.push(UiNode::Spacer);
        }
        card(0.0, items)
    }

    /// 大封面：封面與曲目並排佔上半部，下面是進度、控制、音量與輸出裝置各一列。
    fn render_large_cover(&self, width: f32) -> UiNode {
        const COVER: u16 = 120;
        let text_width = width - f32::from(COVER) - 12.0;
        let mut items = vec![
            row(
                12.0,
                vec![
                    self.cover(COVER),
                    self.track_details(
                        text_width,
                        &[20.0, 17.0, 15.0],
                        3,
                        self.short_source(text_width, false),
                    ),
                ],
            ),
            UiNode::Spacer,
        ];
        self.player_controls(&mut items);
        if self.has_volume() {
            section_break(&mut items);
            items.push(self.volume_line());
            items.push(UiNode::Spacer);
        }
        match self.output_name_key(width) {
            Some(key) => {
                items.push(key);
                items.push(UiNode::Spacer);
                items.extend(self.other_outputs());
            }
            None => items.extend(
                self.devices
                    .first()
                    .map(|only| fact("輸出裝置", only.name.clone())),
            ),
        }
        card(0.0, items)
    }

    /// 其他輸出裝置與音量，合成一行；要改用時按上方的鍵。
    fn other_outputs(&self) -> Option<UiNode> {
        let others: Vec<String> = self
            .devices
            .iter()
            .filter(|d| !d.is_default)
            .map(|d| format!("{} {}", d.name, d.value_text()))
            .collect();
        (!others.is_empty()).then(|| {
            label(
                format!("[center]{}", others.join(" · ")),
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Tertiary,
            )
        })
    }

    /// 含音量：小型播放器、主音量，以及每台裝置自己的音量。
    fn render_large_studio(&self, width: f32) -> UiNode {
        const COVER: u16 = 56;
        let mut items = vec![
            self.header_row(
                width,
                COVER,
                &[17.0, 15.0, 14.0],
                3,
                &self.panel_source(),
                None,
            ),
            UiNode::Spacer,
        ];
        let mut used = f32::from(COVER) + 30.0 + VOLUME_DIP + SECTION_DIP;
        let keys = self.transport(TransportKeys {
            height: Some(30.0),
            ..SMALL_KEYS
        });
        if self.has_length() {
            let (elapsed, total) = self.timeline_ends();
            items.push(self.progress_bar());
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
            used += 16.0;
        } else {
            items.push(centered(keys));
        }
        section_break(&mut items);
        items.push(self.volume_line());
        if !self.devices.is_empty() {
            section_break(&mut items);
            let height = CONTENT_DIP - used - SECTION_DIP;
            items.extend(self.panel(width, height, Detail::Keys));
        }
        card(0.0, items)
    }

    /// 沒有播放：曲目縮成一列，其餘是音量與輸出裝置。
    fn render_idle(&self, width: f32, detail: Detail) -> UiNode {
        const COVER: u16 = 52;
        if !self.has_volume() {
            return self.render_waiting(width);
        }
        let header = row(
            12.0,
            vec![
                self.cover(COVER),
                column(0.0, vec![self.title_node(112.0, &[15.0])]).with_flex_share(1.0),
                self.transport(SMALL_KEYS).with_width(SMALL_KEYS_WIDTH),
            ],
        );
        let mut items = vec![header];
        section_break(&mut items);
        items.push(self.volume_line());
        section_break(&mut items);
        let height = CONTENT_DIP - f32::from(COVER) - VOLUME_DIP - 2.0 * SECTION_DIP;
        items.extend(self.panel(width, height, detail));
        card(0.0, items)
    }

    /// 還沒有任何資料：封面、說明與控制鍵置中。
    fn render_waiting(&self, width: f32) -> UiNode {
        let title = self.track_title();
        card(
            12.0,
            vec![
                UiNode::Spacer,
                centered(self.cover(72)),
                label(
                    format!("[center]{title}"),
                    crate::shared::fit_font_size(title, width, &[17.0, 15.0]),
                    600,
                    self.title_color(),
                ),
                centered(self.transport(KEYS)),
                UiNode::Spacer,
            ],
        )
    }

    /// 曲名（可換行）、演出者、專輯與來源。
    fn track_details(
        &self,
        width: f32,
        sizes: &[f32],
        title_lines: usize,
        source: Option<UiNode>,
    ) -> UiNode {
        let mut lines = vec![self.title_block(width, sizes, title_lines, false)];
        for (text, color) in [
            (self.artist(), SemanticColor::Primary),
            (self.album(), SemanticColor::Secondary),
        ] {
            if !text.is_empty() {
                lines.push(label(text, FONT_BODY_MIN_DIP, 500, color));
            }
        }
        lines.extend(source);
        column(3.0, lines).with_flex_share(1.0)
    }

    /// 6×4。
    pub(super) fn render_xlarge(&self, width: f32) -> UiNode {
        if self.media.is_none() {
            return self.render_idle(width, Detail::Wide);
        }
        match self.style {
            PlayerStyle::Minimal => self.render_xlarge_cover(width),
            PlayerStyle::Studio => self.render_xlarge_studio(width),
            _ => self.render_xlarge_classic(width),
        }
    }

    /// 經典：上方是曲目、進度與控制，下方左邊是音量與來源、右邊是輸出裝置。
    fn render_xlarge_classic(&self, width: f32) -> UiNode {
        const COVER: u16 = 128;
        const LEFT: f32 = 204.0;
        /// 曲名兩行時上半部的高度 (DIP)
        const PLAYER_DIP: f32 = 156.0;
        let text_width = width - f32::from(COVER) - 16.0;
        let mut track = vec![self.title_block(text_width, &[22.0, 20.0, 17.0], 2, false)];
        let byline = self.artist_album();
        if !byline.is_empty() {
            track.push(label(
                byline,
                FONT_BODY_MIN_DIP,
                500,
                SemanticColor::Secondary,
            ));
        }
        track.push(UiNode::Spacer);
        if self.has_length() {
            track.push(self.full_timeline());
        }
        track.push(centered(self.transport(KEYS)));
        let mut items = vec![row(
            16.0,
            vec![self.cover(COVER), column(4.0, track).with_flex_share(1.0)],
        )];
        if !self.has_volume() {
            items.insert(0, UiNode::Spacer);
            items.push(UiNode::Spacer);
            return card(0.0, items);
        }
        section_break(&mut items);
        let right_width = width - LEFT - 2.0 * GUTTER_DIP - 1.0;
        let left = vec![
            self.volume_section(),
            UiNode::Spacer,
            column(9.0, self.source_facts()),
        ];
        let mut columns = vec![column(0.0, left).with_width(LEFT)];
        let height = CONTENT_DIP - PLAYER_DIP - SECTION_DIP;
        if let Some(panel) = self.panel(right_width, height, Detail::Plain) {
            columns.push(UiNode::v_divider());
            columns.push(column(0.0, vec![panel]).with_width(right_width));
        }
        items.push(row(GUTTER_DIP, columns));
        card(0.0, items)
    }

    /// 來源與播放狀態兩列；不知道來源時只有狀態。
    fn source_facts(&self) -> Vec<UiNode> {
        let mut facts = Vec::with_capacity(2);
        let source = self.source_name();
        if !source.is_empty() {
            facts.push(fact("來源", source.to_string()));
        }
        facts.push(fact("狀態", self.state_name()));
        facts
    }

    fn state_name(&self) -> &'static str {
        if self.is_playing() {
            "正在播放"
        } else {
            "已暫停"
        }
    }

    /// 大封面：左欄是封面與曲目，右欄是進度、控制、音量與輸出裝置。
    fn render_xlarge_cover(&self, width: f32) -> UiNode {
        const COVER: u16 = 160;
        let left_width = 168.0;
        let right_width = width - left_width - 2.0 * GUTTER_DIP - 1.0;
        let left = column(
            10.0,
            vec![
                self.cover(COVER),
                column(
                    0.0,
                    vec![self.track_details(
                        left_width,
                        &[17.0, 15.0],
                        2,
                        Some(self.source_node()),
                    )],
                ),
                UiNode::Spacer,
            ],
        )
        .with_width(left_width);
        let mut right = Vec::with_capacity(10);
        let used = self.player_controls(&mut right) + VOLUME_DIP + SECTION_DIP + 6.0;
        if self.has_volume() {
            section_break(&mut right);
            right.push(self.volume_line());
            right.push(UiNode::Spacer);
        }
        right.extend(self.panel(right_width, CONTENT_DIP - used, Detail::Plain));
        UiNode::HStack {
            gap: GUTTER_DIP,
            padding: CARD_PADDING_DIP,
            children: vec![
                left,
                UiNode::v_divider(),
                column(0.0, right).with_width(right_width),
            ],
        }
    }

    /// 含音量：上半部左邊是播放器、右邊是曲目資料與主音量；下半部每台裝置一列，可各自調整。
    fn render_xlarge_studio(&self, width: f32) -> UiNode {
        const COVER: u16 = 60;
        const LEFT: f32 = 236.0;
        let right_width = width - LEFT - 2.0 * GUTTER_DIP - 1.0;
        let text_width = LEFT - f32::from(COVER) - 12.0;
        let mut lines = vec![self.title_block(text_width, &[20.0, 17.0, 15.0], 2, false)];
        lines.extend(self.byline(FONT_BODY_MIN_DIP, false));
        let mut left = vec![row(
            12.0,
            vec![self.cover(COVER), column(1.0, lines).with_flex_share(1.0)],
        )];
        left.push(UiNode::Spacer);
        if self.has_length() {
            left.push(self.timeline());
            left.push(UiNode::Spacer);
        }
        left.push(centered(self.transport(KEYS)));
        let mut right = vec![column(9.0, self.track_facts())];
        if self.has_volume() {
            right.push(UiNode::Spacer);
            right.push(self.volume_line());
        }
        let mut items = vec![row(
            GUTTER_DIP,
            vec![
                column(4.0, left).with_width(LEFT),
                UiNode::v_divider(),
                column(0.0, right).with_width(right_width),
            ],
        )];
        let height = CONTENT_DIP - 150.0 - SECTION_DIP;
        if let Some(panel) = self.panel(width, height, Detail::Wide) {
            section_break(&mut items);
            items.push(panel);
        } else {
            items.insert(0, UiNode::Spacer);
            items.push(UiNode::Spacer);
        }
        card(0.0, items)
    }

    /// 曲目資料表：專輯、來源、狀態與剩餘時間；沒有的不列。
    fn track_facts(&self) -> Vec<UiNode> {
        // 沒有演出者時專輯已寫在曲名下
        let album = if self.artist().is_empty() {
            ""
        } else {
            self.album()
        };
        let remaining = self.show_timeline.then(|| self.remaining()).flatten();
        [
            ("專輯", album.to_string()),
            ("來源", self.source_name().to_string()),
            ("狀態", self.state_name().to_string()),
            ("剩餘", remaining.unwrap_or_default()),
        ]
        .into_iter()
        .filter(|(_, content)| !content.is_empty())
        .map(|(name, content)| fact(name, content))
        .collect()
    }

    /// 2×4 沒有播放：說明與控制鍵、音量，以及每台裝置的音量。
    pub(super) fn render_tall_idle(&self, width: f32) -> UiNode {
        let mut items = vec![
            row(
                8.0,
                vec![
                    self.cover(44),
                    column(0.0, vec![self.title_node(width - 52.0, &[15.0, 14.0])])
                        .with_flex_share(1.0),
                ],
            ),
            UiNode::Spacer,
            centered(self.transport(SMALL_KEYS)),
            UiNode::Spacer,
            self.volume_block(),
        ];
        if !self.devices.is_empty() {
            section_break(&mut items);
            items.push(panel::tall_panel(&self.outputs, &self.devices, width));
        }
        card(0.0, items)
    }
}

/// [`SMALL_KEYS`] 整組的寬度 (DIP)。
const SMALL_KEYS_WIDTH: f32 = 128.0;
