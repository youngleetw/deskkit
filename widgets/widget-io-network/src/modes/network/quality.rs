//! 網路品質：到路由器的來回時間、有沒有回應，以及最近 15 分鐘的走勢。
//!
//! 由 DeskKit 每 30 秒量一次（只有這種卡片看得見時），結果以 `net_quality_state` 送來；
//! 沒有量的時間留空，不補值。

use deskkit_sdk::{
    CARD_PADDING_DIP, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    SemanticColor, UiNode, WidgetSize,
};

use super::{CHECK_LINK, Network, OFFLINE};
use crate::parts::{Blank, cells, centered, heading, pad, panes, slim_card, text};
use crate::shared::{big_number, colored, column, detail_row, note, row, secondary, title};

/// 一次測試的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    /// 沒有量
    Gap,
    /// 沒有連上網路
    NoRoute,
    /// 路由器沒有回應
    Lost,
    /// 來回時間（毫秒）
    Delay(u16),
}

/// 連線好不好。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Measuring,
    Good,
    Fair,
    Unstable,
    /// 之前有回應，最近幾乎每次都沒有
    Lost,
    /// 一次都沒有回應：有些路由器不回應這種測試，不能說是斷線
    Silent,
    Offline,
}

impl Verdict {
    const fn text(self) -> &'static str {
        match self {
            Self::Measuring => "測量中…",
            Self::Good => "很好",
            Self::Fair => "普通",
            Self::Unstable => "不穩",
            Self::Silent | Self::Lost => "沒有回應",
            Self::Offline => OFFLINE,
        }
    }

    const fn color(self) -> SemanticColor {
        match self {
            Self::Measuring => SemanticColor::Tertiary,
            Self::Good => SemanticColor::Success,
            Self::Fair => SemanticColor::Primary,
            Self::Silent => SemanticColor::Secondary,
            Self::Lost => SemanticColor::Danger,
            Self::Unstable | Self::Offline => SemanticColor::Warning,
        }
    }
}

/// 宿主送來的紀錄。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Link {
    /// 舊的在前
    probes: Vec<Probe>,
    /// 最近一次有回應的時間（`時:分`）
    last_ok: String,
    /// 最近一小時沒有回應的時間，舊的在前
    lost_at: Vec<String>,
}

impl Link {
    /// 解析 `v1;<紀錄>;<最近有回應>;<沒有回應的時間,…>`；看不懂時當作還沒量過。
    pub fn parse(raw: &str) -> Self {
        let mut parts = raw.split(';');
        if parts.next() != Some("v1") {
            return Self::default();
        }
        let words = |part: Option<&str>, by: char| -> Vec<String> {
            part.unwrap_or("")
                .split(by)
                .filter(|word| !word.is_empty())
                .map(str::to_string)
                .collect()
        };
        Self {
            probes: words(parts.next(), '.')
                .iter()
                .map(|word| match word.as_str() {
                    "x" => Probe::Lost,
                    "n" => Probe::NoRoute,
                    ms => ms.parse().map_or(Probe::Gap, Probe::Delay),
                })
                .collect(),
            last_ok: parts.next().unwrap_or("").to_string(),
            lost_at: words(parts.next(), ','),
        }
    }

    fn delays(&self) -> impl Iterator<Item = u16> + '_ {
        self.probes.iter().filter_map(|probe| match probe {
            Probe::Delay(ms) => Some(*ms),
            _ => None,
        })
    }

    /// 目前的延遲：最近一次量到的那一筆；最近一次沒有回應時為 `None`。
    fn delay(&self) -> Option<u16> {
        match self.last() {
            Some(Probe::Delay(ms)) => Some(ms),
            _ => None,
        }
    }

    fn last(&self) -> Option<Probe> {
        self.probes
            .iter()
            .rev()
            .copied()
            .find(|probe| *probe != Probe::Gap)
    }

    /// 沒有回應的比例（%）；沒有連上網路的時候不算。
    fn loss_pct(&self) -> Option<u32> {
        let lost = self.probes.iter().filter(|p| **p == Probe::Lost).count();
        let all = lost + self.delays().count();
        (all > 0).then(|| u32::try_from((lost * 100).div_ceil(all)).unwrap_or(100))
    }

    fn average(&self) -> Option<u32> {
        let (count, sum) = self
            .delays()
            .fold((0_u32, 0_u32), |(n, sum), ms| (n + 1, sum + u32::from(ms)));
        (count > 0).then(|| (sum + count / 2) / count)
    }

    fn highest(&self) -> Option<u32> {
        self.delays().max().map(u32::from)
    }

    /// 相鄰兩次相差的平均。
    fn jitter(&self) -> Option<u32> {
        let steps: Vec<u32> = self
            .probes
            .windows(2)
            .filter_map(|pair| match pair {
                [Probe::Delay(a), Probe::Delay(b)] => Some(u32::from(a.abs_diff(*b))),
                _ => None,
            })
            .collect();
        let count = u32::try_from(steps.len()).ok().filter(|n| *n > 0)?;
        Some((steps.iter().sum::<u32>() + count / 2) / count)
    }

    /// 每一段回應時間各有幾次，以及佔全部的比例；沒有量的時間不算。
    fn spread(&self) -> [(&'static str, usize, f32); 5] {
        let lost = self.probes.iter().filter(|p| **p == Probe::Lost).count();
        let all = (lost + self.delays().count()).max(1);
        let within =
            |from: u16, to: u16| self.delays().filter(|ms| (from..=to).contains(ms)).count();
        [
            ("5 ms 以內", within(0, 5)),
            ("6–20 ms", within(6, 20)),
            ("21–50 ms", within(21, 50)),
            ("超過 50 ms", within(51, u16::MAX)),
            ("沒有回應", lost),
        ]
        .map(|(name, count)| {
            #[allow(clippy::cast_precision_loss)]
            let share = count as f32 / all as f32;
            (name, count, share)
        })
    }

    fn verdict(&self) -> Verdict {
        let Some(last) = self.last() else {
            return Verdict::Measuring;
        };
        if last == Probe::NoRoute {
            return Verdict::Offline;
        }
        if self.last_ok.is_empty() {
            return Verdict::Silent;
        }
        match (self.average(), self.loss_pct().unwrap_or(0)) {
            (_, 90..) => Verdict::Lost,
            (Some(0..30), 0) => Verdict::Good,
            // 30 次裡少一次還算普通
            (Some(0..100), 0..5) => Verdict::Fair,
            _ => Verdict::Unstable,
        }
    }

    /// 走勢圖；沒有連上網路的時間留空。
    fn chart(&self, width: u16, height: u16) -> UiNode {
        let slots = self.probes.len();
        // 還沒滿 15 分鐘：右邊留白，新的一筆接在後面
        let words: Vec<String> = self
            .probes
            .iter()
            .map(|probe| match probe {
                Probe::Gap | Probe::NoRoute => "_".to_string(),
                Probe::Lost => "x".to_string(),
                Probe::Delay(ms) => ms.to_string(),
            })
            .chain((slots..30).map(|_| "_".to_string()))
            .collect();
        UiNode::Image {
            asset_id: format!("pings:{}@{width}x{height}", words.join(".")),
            corner_radius: 0.0,
        }
    }
}

/// 還沒量到的數值。
const UNKNOWN: &str = "--";

fn ms(value: Option<u32>) -> String {
    value.map_or_else(|| UNKNOWN.to_string(), |ms| format!("{ms} ms"))
}

impl Network {
    /// 斷線時以遙測為準：不必等下一次測試。
    fn link_verdict(&self) -> Verdict {
        if self.net.as_ref().is_some_and(|net| !net.is_connected) {
            Verdict::Offline
        } else {
            self.link.verdict()
        }
    }

    /// 大數字；不到 1 毫秒寫成 `<1`，沒有數值時為「--」。
    fn delay_hero(&self, size: f32) -> UiNode {
        let delay = self
            .link
            .delay()
            .filter(|_| self.link_verdict() != Verdict::Offline);
        match delay {
            Some(0) => big_number("<1", "ms", size),
            Some(ms) => big_number(&ms.to_string(), "ms", size),
            None => big_number(UNKNOWN, "", size),
        }
    }

    fn verdict_node(&self, size: f32) -> UiNode {
        let verdict = self.link_verdict();
        colored_bold(verdict.text(), size, verdict.color())
    }

    /// 沒有回應的比例；斷線時改寫上次正常的時間。
    fn loss_text(&self) -> String {
        match self.link_verdict() {
            Verdict::Measuring => "到路由器".to_string(),
            Verdict::Offline if self.link.last_ok.is_empty() => CHECK_LINK.to_string(),
            Verdict::Offline | Verdict::Lost => format!("上次正常 {}", self.link.last_ok),
            Verdict::Silent => "路由器不回應測試".to_string(),
            _ => format!("遺失 {}%", self.link.loss_pct().unwrap_or(0)),
        }
    }

    fn numbers(&self) -> [(&'static str, String); 3] {
        [
            ("平均", ms(self.link.average())),
            ("最高", ms(self.link.highest())),
            ("抖動", ms(self.link.jitter())),
        ]
    }

    pub(super) fn render_quality(&self, size: WidgetSize, blank: Blank) -> UiNode {
        if self.net.is_none() && self.link.loss_pct().is_none() {
            return blank.waiting(size, &self.wait);
        }
        // 沒有連線，最近 15 分鐘也沒有量到任何一次：沒有東西可畫
        if self.link_verdict() == Verdict::Offline && self.link.loss_pct().is_none() {
            let detail = self.loss_text();
            return blank.card(size, OFFLINE, Some(&detail), SemanticColor::Warning);
        }
        match size {
            WidgetSize::Narrow1x2 => self.quality_narrow(),
            WidgetSize::Short2x1 => self.quality_short(),
            WidgetSize::Small2x2 => card(self.quality_small()),
            WidgetSize::Medium4x2 => card(self.quality_medium()),
            WidgetSize::Tall2x4 => card(self.quality_tall()),
            WidgetSize::Large4x4 => card(self.quality_large(304)),
            WidgetSize::XLarge6x4 => card(vec![panes(
                16.0,
                vec![
                    (
                        288.0,
                        vec![column(2.0, self.quality_large(288)).with_flex_share(1.0)],
                    ),
                    (0.0, self.quality_side()),
                ],
            )]),
        }
    }

    fn quality_narrow(&self) -> UiNode {
        let verdict = self.link_verdict();
        let line =
            |text: String, color| colored(format!("[center]{text}"), FONT_SECONDARY_MIN_DIP, color);
        let number = match self.link.delay().filter(|_| verdict != Verdict::Offline) {
            Some(0) => "<1".to_string(),
            Some(ms) => ms.to_string(),
            None => UNKNOWN.to_string(),
        };
        let mut nodes = vec![
            centered(text("[wifi]", 22.0, 500, verdict.color())),
            UiNode::Spacer,
            text(
                format!("[center]{number}"),
                24.0,
                500,
                SemanticColor::Primary,
            ),
            line("ms".to_string(), SemanticColor::Secondary),
            UiNode::Spacer,
        ];
        if !matches!(
            verdict,
            Verdict::Measuring | Verdict::Offline | Verdict::Silent
        ) {
            // 「遺失 100%」比直條寬
            let loss = if self.link.loss_pct() == Some(100) {
                "全部遺失".to_string()
            } else {
                self.loss_text()
            };
            nodes.push(line(loss, SemanticColor::Secondary));
        }
        nodes.push(line(verdict.text().to_string(), verdict.color()));
        slim_card(nodes)
    }

    fn quality_short(&self) -> UiNode {
        // 一秒以上有四位數
        let long = self.link.delay().is_some_and(|ms| ms >= 1_000);
        let hero = self.delay_hero(if long { 18.0 } else { 26.0 });
        slim_card(vec![
            UiNode::Spacer,
            row(
                8.0,
                vec![
                    column(0.0, vec![hero]).with_width(66.0),
                    column(
                        1.0,
                        vec![
                            self.verdict_node(FONT_BODY_MIN_DIP),
                            secondary(match self.link_verdict() {
                                // 這一欄只放得下五個字
                                Verdict::Offline if !self.link.last_ok.is_empty() => {
                                    self.link.last_ok.clone()
                                }
                                Verdict::Offline => "檢查連線".to_string(),
                                Verdict::Silent => "到路由器".to_string(),
                                _ => self.loss_text(),
                            }),
                        ],
                    )
                    .with_flex_share(1.0),
                ],
            ),
            UiNode::Spacer,
        ])
    }

    fn quality_small(&self) -> Vec<UiNode> {
        vec![
            row(
                4.0,
                vec![
                    column(0.0, vec![title("網路品質")]).with_flex_share(1.0),
                    self.verdict_node(FONT_SECONDARY_MIN_DIP),
                ],
            ),
            UiNode::Spacer,
            self.delay_hero(34.0),
            secondary(self.loss_text()),
            UiNode::Spacer,
            self.link.chart(128, 34),
        ]
    }

    fn quality_medium(&self) -> Vec<UiNode> {
        vec![
            row(
                16.0,
                vec![
                    column(
                        2.0,
                        vec![
                            title("網路品質"),
                            UiNode::Spacer,
                            self.delay_hero(40.0),
                            self.verdict_node(15.0),
                            secondary(self.loss_text()),
                        ],
                    )
                    .with_width(124.0),
                    column(
                        4.0,
                        vec![
                            row(
                                4.0,
                                vec![
                                    note("最近 15 分鐘"),
                                    UiNode::Spacer,
                                    note(format!("最高 {}", ms(self.link.highest()))),
                                ],
                            ),
                            UiNode::Spacer,
                            self.link.chart(164, 100),
                        ],
                    )
                    .with_flex_share(1.0),
                ],
            )
            .with_flex_share(1.0),
        ]
    }

    fn quality_tall(&self) -> Vec<UiNode> {
        let mut nodes = vec![
            title("網路品質"),
            secondary("到路由器"),
            UiNode::Spacer,
            self.delay_hero(40.0),
            self.verdict_node(15.0),
            UiNode::Spacer,
            self.link.chart(128, 72),
            note("最近 15 分鐘"),
            UiNode::Spacer,
        ];
        let mut rows: Vec<UiNode> = Vec::new();
        if self.link_verdict() == Verdict::Offline {
            rows.push(secondary(self.loss_text()));
        } else {
            let loss = self
                .link
                .loss_pct()
                .map_or_else(|| UNKNOWN.to_string(), |pct| format!("{pct}%"));
            rows.push(detail_row("遺失", loss));
        }
        rows.extend(
            self.numbers()
                .into_iter()
                .map(|(name, value)| detail_row(name, value)),
        );
        nodes.push(column(4.0, rows));
        nodes
    }

    /// 4×4，也是 6×4 的左半。
    fn quality_large(&self, width: u16) -> Vec<UiNode> {
        let mut nodes = vec![
            row(
                8.0,
                vec![
                    column(0.0, vec![title("網路品質")]).with_flex_share(1.0),
                    note("到路由器，每 30 秒"),
                ],
            ),
            UiNode::Spacer,
            row(
                8.0,
                vec![
                    column(0.0, vec![self.delay_hero(44.0)]).with_flex_share(1.0),
                    column(
                        2.0,
                        vec![
                            row(0.0, vec![UiNode::Spacer, self.verdict_node(17.0)]),
                            row(0.0, vec![UiNode::Spacer, secondary(self.loss_text())]),
                        ],
                    )
                    .with_flex_share(1.0),
                ],
            ),
            pad(6.0),
            self.link.chart(width, 106),
            row(4.0, vec![note("15 分鐘前"), UiNode::Spacer, note("現在")]),
            UiNode::Spacer,
            cells(&self.numbers(), 3),
            UiNode::Spacer,
            UiNode::divider(),
            UiNode::Spacer,
        ];
        nodes.push(cells(&self.quality_link_facts(), 3));
        nodes
    }

    /// 連線名稱與速度；沒有連線時速度為「--」。
    fn quality_link_facts(&self) -> [(&'static str, String); 3] {
        let speed = |rate: String| {
            if rate.is_empty() {
                UNKNOWN.to_string()
            } else {
                rate
            }
        };
        [
            ("連線", self.name()),
            ("下載", speed(self.download().text())),
            ("上傳", speed(self.upload().text())),
        ]
    }

    /// 6×4 右半：最近一小時沒有回應的時間，以及回應時間的分布。
    fn quality_side(&self) -> Vec<UiNode> {
        let mut nodes = vec![heading("最近一小時", None)];
        if self.link.lost_at.is_empty() {
            nodes.push(secondary(match self.link_verdict() {
                Verdict::Measuring => "測量中…",
                Verdict::Offline => "沒有連線，暫停測量",
                _ => "每次都有回應",
            }));
        } else {
            nodes.extend(self.link.lost_at.iter().rev().take(3).map(|at| {
                row(
                    8.0,
                    vec![
                        text(at, FONT_BODY_MIN_DIP, 500, SemanticColor::Primary),
                        UiNode::Spacer,
                        secondary("沒有回應"),
                    ],
                )
            }));
        }
        nodes.push(pad(12.0));
        nodes.push(heading("回應時間", Some("15 分鐘".to_string())));
        nodes.extend(self.link.spread().into_iter().enumerate().map(
            |(i, (name, count, share))| {
                // 最後兩列是「超過 50 ms」與「沒有回應」
                let slow = i >= 3;
                row(
                    8.0,
                    vec![
                        column(0.0, vec![note(name)]).with_width(62.0),
                        column(
                            0.0,
                            vec![UiNode::ProgressBar {
                                label: String::new(),
                                ratio: share,
                                value_text: String::new(),
                                color: if slow {
                                    SemanticColor::Warning
                                } else {
                                    SemanticColor::Accent
                                },
                            }],
                        )
                        .with_flex_share(1.0),
                        row(0.0, vec![UiNode::Spacer, secondary(count.to_string())])
                            .with_width(20.0),
                    ],
                )
            },
        ));
        nodes.push(UiNode::Spacer);
        if let Some(pct) = self.connected().and_then(|net| net.wifi_signal_pct) {
            nodes.push(detail_row("訊號", format!("{pct}%")));
        }
        if !self.link.last_ok.is_empty() {
            nodes.push(detail_row("上次正常", self.link.last_ok.clone()));
        }
        vec![column(4.0, nodes).with_flex_share(1.0)]
    }
}

fn card(children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap: 2.0,
        padding: CARD_PADDING_DIP,
        children,
    }
}

fn colored_bold(content: &str, size: f32, color: SemanticColor) -> UiNode {
    text(content, size.max(FONT_CAPTION_MIN_DIP), 600, color)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{SIZES, joined};

    fn mode(state: &str) -> Network {
        let mut mode = Network::default();
        mode.configure("network_display_style", "quality");
        mode.configure("net_quality_state", state);
        mode.net = Some(deskkit_sdk::NetworkSnapshot {
            is_connected: true,
            ..Default::default()
        });
        mode
    }

    #[test]
    fn verdicts_follow_delay_and_loss() {
        for (state, wanted) in [
            ("", Verdict::Measuring),
            ("v2;5;;", Verdict::Measuring),
            ("v1;3.4.5;14:02;", Verdict::Good),
            ("v1;40.60;14:02;", Verdict::Fair),
            ("v1;200.180;14:02;", Verdict::Unstable),
            ("v1;3.x.3;14:02;14:01", Verdict::Unstable),
            ("v1;x.x;;14:01", Verdict::Silent),
            // 曾經正常：幾乎全部遺失不只是「不穩」
            ("v1;x.x.x;14:02;14:05", Verdict::Lost),
            ("v1;3.3.n;14:02;14:03", Verdict::Offline),
            // 後面的留空不算最近一次
            ("v1;3._._;14:02;", Verdict::Good),
        ] {
            assert_eq!(Link::parse(state).verdict(), wanted, "{state}");
        }
        let one_in_thirty = format!("v1;{}x;14:02;14:01", "3.".repeat(29));
        assert_eq!(Link::parse(&one_in_thirty).verdict(), Verdict::Fair);
    }

    #[test]
    fn numbers_come_only_from_measured_answers() {
        let link = Link::parse("v1;10.20._.x.40;14:02;14:01");
        assert_eq!(link.average(), Some(23));
        assert_eq!(link.highest(), Some(40));
        assert_eq!(link.jitter(), Some(10), "隔著空白的兩筆不算");
        assert_eq!(link.loss_pct(), Some(25));
        assert_eq!(
            link.spread().map(|(_, count, _)| count),
            [0, 2, 1, 0, 1],
            "每一次只算在一段"
        );
        let empty = Link::parse("v1;n;;");
        assert!(
            empty
                .spread()
                .iter()
                .all(|(_, n, share)| *n == 0 && *share < 0.01)
        );
        assert_eq!(
            (empty.average(), empty.loss_pct(), empty.jitter()),
            (None, None, None)
        );
    }

    #[test]
    fn every_size_is_honest_before_the_first_result_and_when_offline() {
        for size in SIZES {
            let waiting = joined(&mode("").render(size));
            assert!(
                waiting.contains("測量中…") && waiting.contains(UNKNOWN),
                "{size:?} {waiting}"
            );
            assert!(!waiting.contains("0%"), "{size:?} {waiting}");
            let offline = joined(&mode("v1;5.n;14:02;14:03").render(size));
            assert!(offline.contains("沒有連線"), "{size:?} {offline}");
            let good = joined(&mode("v1;5.18;14:02;").render(size));
            assert!(
                good.contains("18") && good.contains("很好"),
                "{size:?} {good}"
            );
        }
    }
}
