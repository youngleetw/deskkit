//! 唱片與頻譜，以及歌詞共用的部分：真正的專輯封面由 DeskKit 畫上，小工具看不到圖片。
//!
//! 唱片轉到哪裡、頻譜每一條多高也由 DeskKit 填入，不必重新產生卡片。

use deskkit_sdk::{
    CARD_PADDING_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, MediaSnapshot, SemanticColor,
    UiNode, WidgetSize,
};

use super::compact::{SHORT_KEYS, TALL_KEYS};
use super::{NowPlayingMode, PlayerStyle, SMALL_KEYS, TransportKeys};
use crate::outputs;
use crate::panel::{Detail, fact, output_panel, section_title};
use crate::shared::{card, centered, column, label, row, slim_card};

/// 「最近播放」記得幾首、列出幾首。
const RECENT: usize = 5;
const SHOWN_RECENT: usize = 3;
/// 6×4 唱片右欄的寬度 (DIP)。
const FACTS_DIP: f32 = 196.0;
/// 6×4 唱片左欄的寬度 (DIP)。
const DISC_COLUMN_DIP: f32 = 264.0;
/// 2×2 的唱片邊長 (DIP)：下方還要放歌名、演出者與控制鍵。
const SMALL_DISC_DIP: u16 = 56;

impl NowPlayingMode {
    /// 換歌時記下剛才那一首；只在記憶體。
    pub(super) fn remember_song(&mut self, next: Option<&MediaSnapshot>) {
        let song = |m: &MediaSnapshot| (m.title.clone(), m.artist.clone());
        let next = next.map(song);
        if let Some(old) = self.media.as_ref().map(song) {
            if next.as_ref() != Some(&old) && !old.0.is_empty() {
                self.recent.retain(|other| *other != old);
                self.recent.insert(0, old);
            }
        }
        if let Some(next) = next {
            self.recent.retain(|other| *other != next);
        }
        self.recent.truncate(RECENT);
    }

    /// 「最近播放」：標題與最多 `most` 首歌；還沒換過歌時為空。
    pub(super) fn recent_songs(&self, most: usize) -> Vec<UiNode> {
        if self.recent.is_empty() {
            return Vec::new();
        }
        let songs = self.recent.iter().take(most).map(|(title, artist)| {
            let name = label(title, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Primary);
            let by = label(artist, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Tertiary);
            row(8.0, vec![name, UiNode::Spacer, by])
        });
        std::iter::once(section_title("最近播放"))
            .chain(songs)
            .collect()
    }

    /// 唱片；點一下播放或暫停。
    fn disc(side: u16) -> UiNode {
        UiNode::Image {
            asset_id: format!("vinyl@{side}"),
            corner_radius: 0.0,
        }
        .clickable("play_pause")
        .with_width(f32::from(side))
    }

    fn bars(count: u8, width: u16, height: u16) -> UiNode {
        UiNode::Image {
            asset_id: format!("bars:{count}@{width}x{height}"),
            corner_radius: 0.0,
        }
    }

    pub(super) fn render_live(&self, size: WidgetSize, width: f32) -> UiNode {
        match self.style {
            PlayerStyle::Lyrics => self.render_lyrics(size, width),
            PlayerStyle::Spectrum => self.render_spectrum(size, width),
            _ => self.render_vinyl(size, width),
        }
    }

    /// 1×2：上面一張圖，歌名兩行，播放鍵貼底。
    pub(super) fn live_narrow(&self, picture: UiNode) -> UiNode {
        slim_card(
            0.0,
            vec![
                picture,
                UiNode::Spacer,
                self.title_block(52.0, &[FONT_SECONDARY_MIN_DIP], 2, true),
                UiNode::Spacer,
                self.play_key(52.0, 32.0),
            ],
        )
    }

    /// 封面在左，歌名、演出者與來源在右。
    pub(super) fn live_header(&self, side: u16, width: f32) -> UiNode {
        let text_width = width - f32::from(side) - 12.0;
        let mut lines = vec![self.title_block(text_width, &[16.0, 15.0, 14.0, 13.0], 1, false)];
        lines.extend(self.byline(FONT_SECONDARY_MIN_DIP, false));
        if side >= 48 {
            lines.extend(self.source_node());
        }
        let mut children = vec![self.cover(side), column(1.0, lines).with_flex_share(1.0)];
        children.extend(outputs::output_key(&self.devices).filter(|_| width > 200.0));
        row(12.0, children)
    }

    /// 6×4 的左欄：圖、歌名、演出者、進度與控制鍵。
    pub(super) fn live_side(&self, picture: UiNode, width: f32) -> UiNode {
        let mut items = vec![
            picture,
            UiNode::Spacer,
            self.title_block(width, &[16.0, 15.0, 14.0, 13.0], 2, false),
        ];
        items.extend(self.byline(FONT_SECONDARY_MIN_DIP, false));
        items.push(UiNode::Spacer);
        if self.has_length() {
            items.push(self.timeline());
            items.push(UiNode::Spacer);
        }
        items.push(centered(self.transport(TransportKeys {
            side: 38.0,
            main: 58.0,
            gap: 6.0,
            height: Some(34.0),
        })));
        column(0.0, items).with_width(width)
    }

    /// 歌名、演出者、專輯置中排列。
    fn centered_song(&self, width: f32) -> Vec<UiNode> {
        let mut items = vec![self.title_block(width, &[16.0, 15.0, 14.0, 13.0], 1, true)];
        items.extend(self.byline(FONT_SECONDARY_MIN_DIP, true));
        items
    }

    fn render_vinyl(&self, size: WidgetSize, width: f32) -> UiNode {
        match size {
            WidgetSize::Narrow1x2 => self.live_narrow(Self::disc(52)),
            WidgetSize::Short2x1 => slim_card(
                0.0,
                vec![row(
                    10.0,
                    vec![
                        Self::disc(52),
                        column(
                            4.0,
                            vec![
                                self.title_block(width - 62.0, &[FONT_BODY_MIN_DIP], 1, false),
                                self.transport(SHORT_KEYS),
                            ],
                        )
                        .with_flex_share(1.0),
                    ],
                )],
            ),
            WidgetSize::Small2x2 => {
                let mut top = vec![Self::disc(SMALL_DISC_DIP), UiNode::Spacer];
                top.extend(outputs::output_key(&self.devices));
                let mut items = vec![
                    row(0.0, top),
                    UiNode::Spacer,
                    self.title_block(width, &[14.0, FONT_BODY_MIN_DIP], 1, false),
                ];
                items.extend(self.byline(FONT_SECONDARY_MIN_DIP, false));
                items.extend([UiNode::Spacer, centered(self.transport(SMALL_KEYS))]);
                card(0.0, items)
            }
            WidgetSize::Medium4x2 => {
                let text = width - 128.0 - 18.0;
                let mut items = vec![self.title_block(text, &[16.0, 15.0, 14.0, 13.0], 2, false)];
                items.extend(self.byline(FONT_SECONDARY_MIN_DIP, false));
                items.push(UiNode::Spacer);
                if self.has_length() {
                    items.push(self.timeline());
                    items.push(UiNode::Spacer);
                } else if self.media.is_none() && self.volume_pct.is_some() {
                    items.extend([self.volume_line(), UiNode::Spacer]);
                }
                items.push(centered(self.transport(TransportKeys {
                    side: 34.0,
                    main: 58.0,
                    gap: 8.0,
                    height: Some(32.0),
                })));
                UiNode::HStack {
                    gap: 18.0,
                    padding: CARD_PADDING_DIP,
                    children: vec![Self::disc(128), column(0.0, items).with_flex_share(1.0)],
                }
            }
            WidgetSize::Tall2x4 => {
                let mut items = vec![Self::disc(128), UiNode::Spacer];
                items.push(self.title_block(width, &[15.0, 14.0, 13.0], 1, true));
                items.extend(self.byline(FONT_SECONDARY_MIN_DIP, true));
                if !self.artist().is_empty() && !self.album().is_empty() {
                    items.push(label(
                        format!("[center]{}", self.album()),
                        FONT_SECONDARY_MIN_DIP,
                        500,
                        SemanticColor::Tertiary,
                    ));
                }
                items.push(UiNode::Spacer);
                if self.has_length() {
                    items.push(self.timeline());
                    items.push(UiNode::Spacer);
                }
                items.push(centered(self.transport(TALL_KEYS)));
                if self.volume_pct.is_some() {
                    items.extend([UiNode::Spacer, self.slim_volume()]);
                }
                card(0.0, items)
            }
            WidgetSize::Large4x4 => card(0.0, self.vinyl_column(width)),
            WidgetSize::XLarge6x4 => UiNode::HStack {
                gap: 20.0,
                padding: CARD_PADDING_DIP,
                children: vec![
                    column(0.0, self.vinyl_column(DISC_COLUMN_DIP)).with_width(DISC_COLUMN_DIP),
                    self.vinyl_facts(),
                ],
            },
        }
    }

    /// 4×4，也是 6×4 的左欄。
    fn vinyl_column(&self, width: f32) -> Vec<UiNode> {
        let mut items = vec![centered(Self::disc(176)), UiNode::Spacer];
        items.extend(self.centered_song(width));
        items.push(UiNode::Spacer);
        if self.has_length() {
            items.push(self.timeline());
            items.push(UiNode::Spacer);
        }
        items.push(self.large_keys());
        items
    }

    /// 6×4 右欄：專輯與來源、音量、輸出裝置，以及這次聽過的歌。
    ///
    /// 還沒換過歌時沒有「最近播放」，空間給輸出裝置。
    fn vinyl_facts(&self) -> UiNode {
        let mut items = Vec::with_capacity(12);
        if self.media.is_some() {
            items.push(section_title("正在播放"));
        }
        for (name, text) in [
            ("專輯", self.album().to_string()),
            ("來源", self.source_name().to_string()),
        ] {
            if !text.is_empty() {
                items.push(fact(name, text));
            }
        }
        if self.volume_pct.is_some() {
            if !items.is_empty() {
                items.push(UiNode::Spacer);
            }
            items.extend([section_title("音量"), self.volume_line()]);
        }
        let songs = self.recent.len().min(SHOWN_RECENT);
        #[allow(clippy::cast_precision_loss)]
        let songs_dip = if songs == 0 {
            0.0
        } else {
            songs as f32 * 20.0 + 32.0
        };
        let panel = output_panel(
            &self.outputs,
            &self.devices,
            FACTS_DIP,
            160.0 - songs_dip,
            None,
            Detail::Mute,
        );
        if let Some(panel) = panel {
            // 沒有曲目時只有兩段：靠上排在一起，留白集中在下面
            let gap = if self.media.is_some() {
                UiNode::Spacer
            } else {
                column(12.0, vec![column(0.0, Vec::new()), column(0.0, Vec::new())])
            };
            items.extend([gap, panel]);
        }
        if songs > 0 {
            items.push(UiNode::Spacer);
            items.extend(self.recent_songs(SHOWN_RECENT));
        }
        column(4.0, items).with_width(FACTS_DIP)
    }

    fn output_name(&self) -> String {
        self.devices
            .iter()
            .find(|d| d.is_default)
            .map_or_else(String::new, |d| d.name.clone())
    }

    #[allow(clippy::too_many_lines)]
    fn render_spectrum(&self, size: WidgetSize, width: f32) -> UiNode {
        match size {
            WidgetSize::Narrow1x2 => slim_card(
                0.0,
                vec![
                    Self::bars(8, 52, 56),
                    UiNode::Spacer,
                    self.title_block(52.0, &[FONT_SECONDARY_MIN_DIP], 2, true),
                    UiNode::Spacer,
                    self.play_key(52.0, 32.0),
                ],
            ),
            WidgetSize::Short2x1 => slim_card(
                0.0,
                vec![
                    UiNode::Spacer,
                    row(
                        10.0,
                        vec![
                            column(
                                3.0,
                                vec![
                                    self.title_block(96.0, &[FONT_SECONDARY_MIN_DIP], 1, false),
                                    Self::bars(14, 96, 30),
                                ],
                            )
                            .with_flex_share(1.0),
                            self.play_key(34.0, 34.0),
                        ],
                    ),
                    UiNode::Spacer,
                ],
            ),
            WidgetSize::Small2x2 => card(
                0.0,
                vec![
                    self.live_header(36, width),
                    UiNode::Spacer,
                    Self::bars(18, 128, 46),
                    UiNode::Spacer,
                    centered(self.transport(SMALL_KEYS)),
                ],
            ),
            WidgetSize::Medium4x2 => card(
                0.0,
                vec![
                    self.live_header(38, width),
                    UiNode::Spacer,
                    Self::bars(42, 304, 46),
                    UiNode::Spacer,
                    centered(self.transport(TransportKeys {
                        side: 36.0,
                        main: 60.0,
                        gap: 10.0,
                        height: Some(30.0),
                    })),
                ],
            ),
            WidgetSize::Tall2x4 => {
                let mut items = vec![self.cover(128), UiNode::Spacer];
                items.push(self.title_block(width, &[15.0, 14.0, 13.0], 1, false));
                items.extend(self.byline(FONT_SECONDARY_MIN_DIP, false));
                items.extend([
                    UiNode::Spacer,
                    Self::bars(18, 128, 72),
                    UiNode::Spacer,
                    centered(self.transport(TALL_KEYS)),
                ]);
                card(0.0, items)
            }
            WidgetSize::Large4x4 => {
                let mut items = vec![
                    self.live_header(56, width),
                    UiNode::Spacer,
                    Self::bars(42, 304, 144),
                    UiNode::Spacer,
                ];
                if self.has_length() {
                    items.push(self.timeline());
                    items.push(UiNode::Spacer);
                }
                items.push(self.large_keys());
                card(0.0, items)
            }
            WidgetSize::XLarge6x4 => {
                let mut right = vec![Self::bars(38, 306, 216), UiNode::Spacer];
                for (name, text) in [
                    ("來源", self.source_name().to_string()),
                    ("輸出", self.output_name()),
                ] {
                    if !text.is_empty() {
                        right.push(fact(name, text));
                    }
                }
                if self.volume_pct.is_some() {
                    right.push(self.volume_line());
                }
                UiNode::HStack {
                    gap: 24.0,
                    padding: CARD_PADDING_DIP,
                    children: vec![
                        self.live_side(self.cover(150), 150.0),
                        column(5.0, right).with_flex_share(1.0),
                    ],
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use deskkit_sdk::{
        FlatNodeKind, FlatUiNode, FrameContext, MaskedTelemetryBatch, ThemeMode, Widget,
    };

    use super::*;

    fn song(title: &str) -> MaskedTelemetryBatch {
        MaskedTelemetryBatch {
            media: Some(MediaSnapshot {
                title: title.to_string(),
                artist: "某人".to_string(),
                is_playing: true,
                position_secs: 30,
                duration_secs: 200,
                ..MediaSnapshot::default()
            }),
            ..MaskedTelemetryBatch::default()
        }
    }

    fn nodes(mode: &NowPlayingMode, size: WidgetSize) -> Vec<FlatUiNode> {
        mode.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
    }

    fn assets(nodes: &[FlatUiNode]) -> Vec<&str> {
        nodes
            .iter()
            .filter_map(|node| match &node.kind {
                FlatNodeKind::Image { asset_id, .. } => Some(asset_id.as_str()),
                _ => None,
            })
            .collect()
    }

    fn texts(nodes: &[FlatUiNode]) -> String {
        nodes
            .iter()
            .filter_map(|node| match &node.kind {
                FlatNodeKind::Text { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    fn mode(config: &str) -> NowPlayingMode {
        let mut mode = NowPlayingMode::default();
        assert!(mode.on_init(config).is_ok());
        mode.on_telemetry(&song("Song"));
        mode
    }

    #[test]
    fn each_style_draws_its_picture_and_keeps_the_play_key() {
        for (style, picture) in [("vinyl", "vinyl@"), ("spectrum", "bars:")] {
            let mode = mode(&format!("display_style = {style}"));
            for size in WidgetSize::ALL {
                let nodes = nodes(&mode, size);
                assert!(
                    assets(&nodes).iter().any(|a| a.starts_with(picture)),
                    "{style} {size:?}"
                );
                let play = nodes.iter().any(|node| {
                    matches!(&node.kind, FlatNodeKind::Button { action_id, icon: Some(icon), .. }
                        if action_id == "play_pause" && icon == "pause:primary")
                });
                assert!(play, "{style} {size:?}");
            }
        }
    }

    /// 經典、大封面與含音量顯示真正的封面，但沒有會動的圖；沒有曲目時不向宿主要封面。
    #[test]
    fn still_styles_show_the_cover_and_nothing_that_moves() {
        for style in ["classic", "minimal", "studio", "unknown"] {
            let mode = mode(&format!("display_style = {style}"));
            for size in WidgetSize::ALL {
                assert!(
                    assets(&nodes(&mode, size))
                        .iter()
                        .all(|a| a.starts_with("cover@")),
                    "{style} {size:?}"
                );
            }
            let idle = NowPlayingMode {
                media: None,
                ..mode
            };
            for size in WidgetSize::ALL {
                assert!(
                    assets(&nodes(&idle, size))
                        .iter()
                        .all(|a| a.starts_with("icon:music")),
                    "{style} {size:?}"
                );
            }
        }
    }

    #[test]
    fn recent_songs_are_only_what_was_really_played() {
        let mut mode = mode("display_style = vinyl");
        let text = |mode: &NowPlayingMode| texts(&nodes(mode, WidgetSize::XLarge6x4));
        assert!(!text(&mode).contains("最近播放"));
        mode.on_telemetry(&song("Second"));
        mode.on_telemetry(&song("Third"));
        mode.on_telemetry(&song("Song"));
        // 目前這首不重複列出
        let listed: Vec<&str> = mode.recent.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(listed, ["Third", "Second"]);
        assert!(text(&mode).contains("最近播放"));
        for i in 0..20 {
            mode.on_telemetry(&song(&format!("n{i}")));
        }
        assert_eq!(mode.recent.len(), RECENT);
    }

    #[test]
    fn lyrics_say_what_is_missing() {
        let shown = |state: &str, size| {
            texts(&nodes(
                &mode(&format!("display_style = lyrics\nlyrics_state = {state}")),
                size,
            ))
        };
        for size in WidgetSize::ALL {
            let words = shown("ok;1;前一行\u{1f}這一行\u{1f}下一行", size);
            assert_eq!(
                words.contains("這一行"),
                size != WidgetSize::Narrow1x2,
                "{size:?} {words}"
            );
            if !size.is_slim() {
                assert!(shown("none;-1;", size).contains("找不到"), "{size:?}");
            }
        }
        let folder = |state: &str| {
            nodes(
                &mode(&format!("display_style = lyrics\nlyrics_state = {state}")),
                WidgetSize::Medium4x2,
            )
            .iter()
            .any(|node| {
                matches!(&node.kind, FlatNodeKind::Button { action_id, .. } if action_id == "pick_lyrics")
            })
        };
        assert!(folder("pick;-1;"));
        assert!(!folder("none;-1;"));
        assert!(shown("still;-1;第一行", WidgetSize::Medium4x2).contains("無播放位置"));
        assert!(shown("still;-1;第一行", WidgetSize::XLarge6x4).contains("沒有提供播放位置"));
    }

    /// 4×4：正在找歌詞時沿用上一次的版面，每換一首歌才不會來回跳；沒有歌詞時不畫第二條滑桿。
    #[test]
    fn looking_for_lyrics_keeps_the_layout() {
        let devices = "audio_devices_state = a|A|62|0|1;b|B|50|0|0";
        let mut mode = mode(&format!("display_style = lyrics\n{devices}"));
        let mut cover = |state: &str| {
            assert!(
                mode.on_config_changed(&format!("lyrics_state = {state}"))
                    .is_ok()
            );
            let shown = nodes(&mode, WidgetSize::Large4x4);
            let sliders = shown.iter().filter_map(|node| match &node.kind {
                FlatNodeKind::Slider { action_id, .. } => Some(action_id.as_str()),
                _ => None,
            });
            assert!(!sliders.into_iter().any(|id| id == "volume_set"), "{state}");
            assert!(texts(&shown).contains("00:30"), "{state}");
            assets(&shown)[0].to_string()
        };
        assert_eq!(cover("look;-1;"), "cover@48");
        assert_eq!(cover("none;-1;"), "cover@112");
        assert_eq!(cover("look;-1;"), "cover@112");
        assert_eq!(cover("ok;0;一"), "cover@48");
        assert_eq!(cover("look;-1;"), "cover@48");
    }

    /// 換行時目前這一行留在同一格，下面的控制鍵不移動。
    #[test]
    fn the_lyrics_area_never_changes_height() {
        let rows = |state: &str| {
            nodes(
                &mode(&format!("display_style = lyrics\nlyrics_state = {state}")),
                WidgetSize::Large4x4,
            )
            .iter()
            .filter(|node| matches!(node.kind, FlatNodeKind::HStack))
            .count()
        };
        let long = "很長的一行歌詞".repeat(6);
        let expected = rows("ok;0;一\u{1f}二");
        for state in [
            "ok;-1;一\u{1f}二",
            "ok;1;一\u{1f}二",
            &format!("ok;0;{long}\u{1f}二"),
        ] {
            assert_eq!(rows(state), expected, "{state}");
        }
    }
}
