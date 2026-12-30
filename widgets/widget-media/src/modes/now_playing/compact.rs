//! 正在播放的小尺寸版面：1×2、2×1、2×2 與 2×4。
//!
//! 1×2 與 2×1 只放「在播什麼」與播放鍵，再依風格加一樣東西：經典是播放進度（1×2 為封面）、
//! 大封面在 2×1 是上一首與下一首、含音量是音量滑桿。2×4 由上而下為封面、曲目、進度、控制鍵與輸出裝置。

use super::{NowPlayingMode, PlayerStyle, SMALL_COVER_DIP, SMALL_KEYS, TransportKeys, value};
use crate::outputs;
use crate::panel::section_title;
use crate::shared::{
    card, centered, column, icon_button, label, row, slim_card, text_fits, trailing_value,
    volume_color, volume_slider, wrap_lines, wrap_title,
};
use deskkit_sdk::{
    FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
    WidgetSize,
};

/// 1×2 與 2×1 封面邊長 (DIP)：內容區的短邊。
const SLIM_COVER_DIP: u16 = 52;
/// 2×1 曲目文字與右側播放鍵或左側封面的間距 (DIP)。
const SHORT_GAP_DIP: f32 = 10.0;
/// 2×1 播放鍵與 1×2 圓形播放鍵的邊長 (DIP)。
const SHORT_PLAY_DIP: f32 = 34.0;
/// 2×2「大封面」的封面邊長 (DIP)。
const SMALL_BIG_COVER_DIP: u16 = 64;
/// 2×4 的封面佔滿欄寬 (DIP)。
const TALL_COVER_DIP: u16 = 128;
/// 2×4「含音量」的封面邊長 (DIP)。
const TALL_SIDE_COVER_DIP: u16 = 68;
/// 2×2「含音量」：曲目旁的封面邊長 (DIP)。
const SMALL_SIDE_COVER_DIP: u16 = 40;
/// 滑桿旁打開裝置清單的鍵 (DIP)。
const SOURCE_KEY_DIP: f32 = 24.0;

/// 2×1「大封面」的三顆鍵。
pub(super) const SHORT_KEYS: TransportKeys = TransportKeys {
    side: 24.0,
    main: 30.0,
    gap: 0.0,
    height: Some(28.0),
};
/// 2×4 的三顆鍵。
pub(super) const TALL_KEYS: TransportKeys = TransportKeys {
    side: 34.0,
    main: 48.0,
    gap: 6.0,
    height: Some(34.0),
};
/// 2×4「經典」有進度時的三顆鍵。
const TIGHT_KEYS: TransportKeys = TransportKeys {
    height: Some(30.0),
    ..TALL_KEYS
};

impl NowPlayingMode {
    /// 演出者；沒有時為專輯，都沒有時為 `None`。
    pub(super) fn byline(&self, size: f32, center: bool) -> Option<UiNode> {
        let text = [self.artist(), self.album()]
            .into_iter()
            .find(|text| !text.is_empty())?;
        let text = if center {
            format!("[center]{text}")
        } else {
            text.to_string()
        };
        Some(label(text, size, 500, SemanticColor::Secondary))
    }

    pub(super) fn play_key(&self, width: f32, height: f32) -> UiNode {
        icon_button("play_pause", self.play_icon())
            .with_size_hint(height)
            .with_width(width)
    }

    /// 1×2。
    pub(super) fn render_narrow(&self, width: f32) -> UiNode {
        let title = |max| {
            self.title_block(
                width,
                &[FONT_SECONDARY_MIN_DIP, FONT_CAPTION_MIN_DIP],
                max,
                true,
            )
        };
        let play = self.play_key(width, 32.0);
        match self.style {
            PlayerStyle::Classic
            | PlayerStyle::Vinyl
            | PlayerStyle::Lyrics
            | PlayerStyle::Spectrum => slim_card(
                0.0,
                vec![
                    self.cover(SLIM_COVER_DIP),
                    UiNode::Spacer,
                    title(2),
                    UiNode::Spacer,
                    play,
                ],
            ),
            // 和經典同樣內容，播放鍵改為圓形
            PlayerStyle::Minimal => slim_card(
                0.0,
                vec![
                    self.cover(SLIM_COVER_DIP),
                    UiNode::Spacer,
                    title(2),
                    UiNode::Spacer,
                    centered(self.play_key(SHORT_PLAY_DIP, SHORT_PLAY_DIP)),
                ],
            ),
            PlayerStyle::Studio => {
                let volume = self.volume_text();
                let mut items = vec![title(2), UiNode::Spacer, play, UiNode::Spacer];
                items.push(volume_slider(self.volume_pct, self.muted));
                if !volume.is_empty() {
                    let mut line = vec![UiNode::Spacer];
                    line.extend(self.muted_mark());
                    line.push(value(
                        volume,
                        FONT_BODY_MIN_DIP,
                        600,
                        volume_color(self.muted),
                    ));
                    line.push(UiNode::Spacer);
                    items.push(row(2.0, line));
                }
                slim_card(0.0, items)
            }
        }
    }

    /// 2×1。
    pub(super) fn render_short(&self, width: f32) -> UiNode {
        match self.style {
            PlayerStyle::Classic
            | PlayerStyle::Vinyl
            | PlayerStyle::Lyrics
            | PlayerStyle::Spectrum => {
                let text_width = width - SHORT_PLAY_DIP - SHORT_GAP_DIP;
                let mut lines =
                    vec![self.title_block(text_width, &[14.0, FONT_BODY_MIN_DIP], 1, false)];
                lines.extend(self.byline(FONT_SECONDARY_MIN_DIP, false));
                let mut items = vec![
                    UiNode::Spacer,
                    row(
                        SHORT_GAP_DIP,
                        vec![
                            column(0.0, lines).with_flex_share(1.0),
                            self.play_key(SHORT_PLAY_DIP, SHORT_PLAY_DIP),
                        ],
                    ),
                    UiNode::Spacer,
                ];
                if self.timeline_visible() {
                    items.push(self.progress_bar());
                }
                slim_card(0.0, items)
            }
            PlayerStyle::Minimal => {
                let text_width = width - f32::from(SLIM_COVER_DIP) - SHORT_GAP_DIP;
                slim_card(
                    0.0,
                    vec![row(
                        SHORT_GAP_DIP,
                        vec![
                            self.cover(SLIM_COVER_DIP),
                            column(
                                4.0,
                                vec![
                                    self.title_block(text_width, &[FONT_BODY_MIN_DIP], 1, false),
                                    self.transport(SHORT_KEYS),
                                ],
                            )
                            .with_flex_share(1.0),
                        ],
                    )],
                )
            }
            PlayerStyle::Studio => {
                let text_width = width - SHORT_PLAY_DIP - SHORT_GAP_DIP;
                let lines = vec![
                    self.title_block(text_width, &[14.0, FONT_BODY_MIN_DIP], 1, false),
                    self.slider_row(false),
                ];
                slim_card(
                    0.0,
                    vec![
                        UiNode::Spacer,
                        row(
                            SHORT_GAP_DIP,
                            vec![
                                column(0.0, lines).with_flex_share(1.0),
                                self.play_key(SHORT_PLAY_DIP, SHORT_PLAY_DIP),
                            ],
                        ),
                        UiNode::Spacer,
                    ],
                )
            }
        }
    }

    /// 2×2：封面右側的空位放輸出裝置鍵，曲名在下，控制鍵貼底。大封面省去演出者；
    /// 含音量把曲目移到封面旁，中間放音量滑桿；沒有播放時每種風格都是這樣。
    pub(super) fn render_small(&self, width: f32) -> UiNode {
        let idle = self.media.is_none();
        if idle && self.volume_pct.is_none() {
            return self.render_waiting(WidgetSize::Small2x2);
        }
        let keys = centered(self.transport(SMALL_KEYS));
        if idle || self.style == PlayerStyle::Studio {
            let text_width = width - f32::from(SMALL_SIDE_COVER_DIP) - 8.0;
            let mut lines =
                vec![self.title_block(text_width, &[14.0, FONT_BODY_MIN_DIP], 1, false)];
            lines.extend(self.byline(FONT_SECONDARY_MIN_DIP, false));
            return card(
                0.0,
                vec![
                    row(
                        8.0,
                        vec![
                            self.cover(SMALL_SIDE_COVER_DIP),
                            column(1.0, lines).with_flex_share(1.0),
                        ],
                    ),
                    UiNode::Spacer,
                    self.slider_row(true),
                    UiNode::Spacer,
                    keys,
                ],
            );
        }
        let big = self.style == PlayerStyle::Minimal;
        let mut top = vec![
            self.cover(if big {
                SMALL_BIG_COVER_DIP
            } else {
                SMALL_COVER_DIP
            }),
            UiNode::Spacer,
        ];
        top.extend(outputs::output_key(&self.devices));
        let mut items = vec![
            row(0.0, top),
            UiNode::Spacer,
            self.title_block(width, &[15.0, 14.0, FONT_BODY_MIN_DIP], 1, false),
        ];
        if !big {
            items.extend(self.byline(FONT_SECONDARY_MIN_DIP, false));
        }
        items.extend([UiNode::Spacer, keys]);
        card(0.0, items)
    }

    /// 窄欄的音量：滑桿盡量長，不寫百分比。左邊是目前輸出裝置的圖示（靜音時為劃線喇叭），
    /// 卡片放得下清單（`list`）而且有其他裝置可選時按下打開。
    fn slider_row(&self, list: bool) -> UiNode {
        let current = self.devices.iter().find(|d| d.is_default);
        let icon = match current {
            _ if self.muted => "speaker_mute",
            Some(device) => device.kind_icon(),
            None => "speaker",
        };
        let lead = if list && self.devices.len() > 1 {
            icon_button(outputs::OPEN, &format!("{icon}:plain"))
                .with_size_hint(SOURCE_KEY_DIP)
                .with_width(SOURCE_KEY_DIP)
        } else {
            value(format!("[{icon}]"), 14.0, 500, SemanticColor::Secondary)
        };
        row(
            6.0,
            vec![
                lead,
                volume_slider(self.volume_pct, self.muted).with_flex_share(1.0),
            ],
        )
    }

    /// 2×4。
    pub(super) fn render_tall(&self, width: f32) -> UiNode {
        if self.media.is_none() {
            return if self.volume_pct.is_some() {
                self.render_tall_idle(width)
            } else {
                self.render_waiting(WidgetSize::Tall2x4)
            };
        }
        let studio = self.style == PlayerStyle::Studio;
        let center = self.style == PlayerStyle::Minimal;
        let cover = if studio {
            let mut top = vec![self.cover(TALL_SIDE_COVER_DIP), UiNode::Spacer];
            top.extend(outputs::output_key(&self.devices));
            row(0.0, top)
        } else {
            self.cover(TALL_COVER_DIP)
        };
        let lines = if studio || center {
            self.tall_song(width, center)
        } else {
            self.tall_song_short(width)
        };
        let mut items = vec![column(8.0, vec![cover, column(2.0, lines)]), UiNode::Spacer];
        let mut player = Vec::with_capacity(2);
        if self.timeline_visible() {
            player.push(self.timeline());
        }
        // 經典同時有滿寬封面與進度：按鍵矮一點，各段之間才有空隙
        let tight = !studio && self.timeline_visible();
        let (keys, gap, output) = if tight {
            (TIGHT_KEYS, 4.0, 24.0)
        } else {
            (TALL_KEYS, 8.0, 28.0)
        };
        player.push(centered(self.transport(keys)));
        items.push(column(gap, player));
        if studio {
            items.push(UiNode::Spacer);
            items.push(self.volume_block());
        } else if let Some(key) = self.output_name_key(width, output) {
            items.push(UiNode::Spacer);
            items.push(key);
        }
        card(0.0, items)
    }

    /// 2×4 的曲目：曲名、演出者、專輯與來源各自一行。
    fn tall_song(&self, width: f32, center: bool) -> Vec<UiNode> {
        let mut lines = vec![self.title_block(width, &[17.0, 15.0, 14.0], 2, center)];
        lines.extend(self.byline(FONT_BODY_MIN_DIP, center));
        // 沒有演出者時，上一行已經是專輯
        if !self.artist().is_empty() && !self.album().is_empty() {
            let mark = if center { "[center]" } else { "" };
            lines.push(label(
                format!("{mark}{}", self.album()),
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Secondary,
            ));
        }
        lines.extend(self.short_source(width, center));
        lines
    }

    /// 2×4「經典」的曲目：封面佔滿欄寬，下面最多三行。專輯與來源合成一行，曲名要兩行時省去；
    /// 「無法切換」一定看得到。
    fn tall_song_short(&self, width: f32) -> Vec<UiNode> {
        const SIZES: [f32; 3] = [16.0, 15.0, 14.0];
        let title_rows = wrap_title(self.track_title(), width, &SIZES, 2).1.len();
        let mut lines = vec![self.title_block(width, &SIZES, 2, false)];
        lines.extend(self.byline(FONT_SECONDARY_MIN_DIP, false));
        let last = if self.outputs.failed() {
            self.short_source(width, false)
        } else {
            self.album_source(width)
        };
        if let Some(last) = last {
            let room = 3 - title_rows;
            if self.outputs.failed() {
                lines.truncate(room);
            }
            if lines.len() <= room {
                lines.push(last);
            }
        }
        lines
    }

    /// 專輯與來源合成一行；放不下時只寫專輯。沒有演出者時專輯已寫在曲名下，只寫來源。
    fn album_source(&self, width: f32) -> Option<UiNode> {
        let (album, source) = (self.album(), self.source_name());
        if self.artist().is_empty() || album.is_empty() {
            return self.short_source(width, false);
        }
        let both = format!("{album} · {source}");
        let text =
            if source.is_empty() || wrap_lines(&both, width, FONT_SECONDARY_MIN_DIP, 2).len() > 1 {
                album
            } else {
                &both
            };
        Some(label(
            text,
            FONT_SECONDARY_MIN_DIP,
            500,
            SemanticColor::Tertiary,
        ))
    }

    /// 窄欄的來源列：連同播放狀態放不下時只寫來源；都沒有時為 `None`。
    pub(super) fn short_source(&self, width: f32, center: bool) -> Option<UiNode> {
        let mut source = self.source_line();
        if !text_fits(&source, width, FONT_SECONDARY_MIN_DIP) && !self.source_name().is_empty() {
            source = self.source_name().to_string();
        }
        if source.is_empty() {
            return None;
        }
        if center {
            source.insert_str(0, "[center]");
        }
        Some(label(
            source,
            FONT_SECONDARY_MIN_DIP,
            500,
            self.source_color(SemanticColor::Tertiary),
        ))
    }

    /// 旁邊沒有喇叭鍵的音量數字：靜音時前面加劃線喇叭。
    fn muted_mark(&self) -> Option<UiNode> {
        self.muted
            .then(|| value("[speaker_mute]", 13.0, 500, SemanticColor::Secondary))
    }

    /// 2×4「含音量」的音量：標題與百分比一行，滑桿佔滿欄寬。
    pub(super) fn volume_block(&self) -> UiNode {
        let mut heading = vec![section_title("音量"), UiNode::Spacer];
        heading.extend(self.muted_mark());
        heading.push(trailing_value(
            value(
                self.volume_text(),
                FONT_BODY_MIN_DIP,
                600,
                volume_color(self.muted),
            ),
            super::VOLUME_TEXT_WIDTH,
        ));
        column(
            0.0,
            vec![
                row(0.0, heading),
                volume_slider(self.volume_pct, self.muted),
            ],
        )
    }

    /// 目前輸出裝置的名稱按鈕，按下打開清單；沒有其他裝置可選時為 `None`。
    pub(super) fn output_name_key(&self, width: f32, height: f32) -> Option<UiNode> {
        if self.devices.len() <= 1 {
            return None;
        }
        let device = self
            .devices
            .iter()
            .find(|d| d.is_default)
            .or_else(|| self.devices.first())?;
        Some(column(
            0.0,
            vec![outputs::name_button(&device.name, width, height)],
        ))
    }
}
