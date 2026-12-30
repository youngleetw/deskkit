//! 時間進度的 4×4 與 6×4：五個範圍、各自的剩餘時間，以及一年十二個月的刻度。

use deskkit_sdk::time::{LocalDateTime, days_from_civil, days_in_month};
use deskkit_sdk::{CARD_GAP_COMPACT_DIP, FONT_BODY_MIN_DIP, SemanticColor, UiNode};

use super::{LARGE_SCOPES, Progress, Scope, ScopeProgress, header};
use crate::almanac::{
    fact, holidays_from, iso_week, moment_line, section, segments, week_column, weekdays_between,
};
use crate::shared::{caption, card, card_row, hstack, subtitle, text, title, vstack, weekday_text};

impl Progress {
    /// 主要範圍以外的四個範圍。
    fn large_others(&self) -> impl Iterator<Item = Scope> + '_ {
        LARGE_SCOPES
            .into_iter()
            .filter(|&scope| scope != self.focus)
    }

    /// `已過 68% · 還剩 8 天` 的細條。
    pub(super) fn detailed_bar(scope: Scope, progress: ScopeProgress) -> UiNode {
        UiNode::ProgressBar {
            label: scope.label().to_string(),
            ratio: progress.ratio(),
            value_text: format!(
                "已過 {}% · {}",
                progress.percent(),
                scope.remaining_text(progress)
            ),
            color: SemanticColor::Accent,
        }
    }

    /// 主要範圍切成自然的小格：今天每兩小時、本週七天、本月各週、今年十二個月。
    fn scale(&self, now: &LocalDateTime, width: f32) -> UiNode {
        let ratio = self.of(self.focus, now).ratio();
        let labels: Vec<String> = match self.focus {
            Scope::Day => (0..12).map(|index| (index * 2).to_string()).collect(),
            Scope::Week => {
                let first = now.epoch_day
                    - i64::try_from(week_column(now.epoch_day, self.week_starts_monday))
                        .unwrap_or(0);
                (first..first + 7)
                    .map(|day| weekday_text(day).trim_start_matches('週').to_string())
                    .collect()
            }
            Scope::Month => {
                // 每格一天太密：以七天為一格，最後一格是剩下的日子
                let days = days_in_month(now.year, now.month);
                let labels: Vec<String> = (0..days.div_ceil(7))
                    .map(|index| format!("{} 日", index * 7 + 1))
                    .collect();
                #[allow(clippy::cast_precision_loss)]
                let elapsed = ratio * days as f32;
                let whole = (elapsed / 7.0).floor();
                #[allow(clippy::cast_precision_loss)]
                let length = (days as f32 - whole * 7.0).clamp(1.0, 7.0);
                return segments(&labels, whole + (elapsed - whole * 7.0) / length, width);
            }
            Scope::Quarter | Scope::Year => return Self::year_scale(now, width),
        };
        #[allow(clippy::cast_precision_loss)]
        let count = labels.len() as f32;
        segments(&labels, ratio * count, width)
    }

    /// 一年十二格，目前的月份填到今天。
    fn year_scale(now: &LocalDateTime, width: f32) -> UiNode {
        let labels: Vec<String> = (1..=12).map(|month: u32| month.to_string()).collect();
        segments(&labels, Self::month_position(now), width)
    }

    fn month_position(now: &LocalDateTime) -> f32 {
        let month = Scope::Month.progress(now, false).ratio();
        f32::from(u8::try_from(now.month.saturating_sub(1)).unwrap_or(0)) + month
    }

    /// 今天在各範圍裡的位置。
    pub(super) fn facts(now: &LocalDateTime) -> Vec<(&'static str, String)> {
        // 到今年結束的天數，含今天
        let next_year = days_from_civil(now.year + 1, 1, 1);
        let left = next_year - now.epoch_day;
        let weekdays = weekdays_between(now.epoch_day, next_year);
        vec![
            (
                "日期",
                format!("{}/{} {}", now.month, now.day, weekday_text(now.epoch_day)),
            ),
            ("週數", format!("第 {} 週", iso_week(now.epoch_day))),
            ("季度", format!("第 {} 季", (now.month - 1) / 3 + 1)),
            ("平日", format!("剩 {weekdays} 天")),
            ("週末", format!("剩 {} 天", left - weekdays)),
        ]
    }

    fn fact_column(now: &LocalDateTime, count: usize) -> UiNode {
        vstack(
            5.0,
            Self::facts(now)
                .into_iter()
                .take(count)
                .map(|(label, value)| fact(label, value))
                .collect(),
        )
    }

    fn focus_text(&self, progress: ScopeProgress) -> UiNode {
        subtitle(self.focus.remaining_text(progress))
    }

    // ---- 進度條 ----

    pub(super) fn bars_large(&self, now: &LocalDateTime) -> UiNode {
        let progress = self.of(self.focus, now);
        let bars = self
            .large_others()
            .map(|scope| Self::detailed_bar(scope, self.of(scope, now)))
            .collect();
        card(
            9.0,
            vec![
                hstack(
                    18.0,
                    vec![
                        vstack(
                            0.0,
                            vec![
                                title(self.focus.label()),
                                Self::number(progress, 44.0),
                                self.focus_text(progress),
                            ],
                        )
                        .with_flex_share(1.0),
                        Self::fact_column(now, 4).with_width(126.0),
                    ],
                ),
                self.scale(now, 304.0),
                UiNode::divider(),
                vstack(CARD_GAP_COMPACT_DIP, bars),
            ],
        )
    }

    /// 左：主要範圍與其他四個範圍；右：今年走到哪裡、還剩多少，以及接下來的節日。
    pub(super) fn bars_wide(&self, now: &LocalDateTime) -> UiNode {
        let progress = self.of(self.focus, now);
        let mut left = vec![vstack(
            0.0,
            vec![
                title(self.focus.label()),
                Self::number(progress, 44.0),
                self.focus_text(progress),
            ],
        )];
        for scope in self.large_others() {
            left.push(UiNode::Spacer);
            left.push(Self::detailed_bar(scope, self.of(scope, now)));
        }
        let right = vec![
            section(&format!("{} 年", now.year)),
            Self::year_scale(now, 236.0),
            Self::fact_pairs(now, 0..4),
            UiNode::divider(),
            section("接下來的節日"),
            vstack(CARD_GAP_COMPACT_DIP, Self::holiday_lines(now, 5)),
        ];
        card_row(
            20.0,
            vec![
                vstack(2.0, left).with_width(204.0),
                UiNode::v_divider(),
                vstack(10.0, right).with_flex_share(1.0),
            ],
        )
    }

    /// 資訊排成兩欄。
    fn fact_pairs(now: &LocalDateTime, range: std::ops::Range<usize>) -> UiNode {
        vstack(
            5.0,
            Self::facts(now)[range]
                .chunks(2)
                .map(|pair| {
                    hstack(
                        20.0,
                        pair.iter()
                            .map(|(label, value)| {
                                vstack(0.0, vec![fact(label, &**value)]).with_flex_share(1.0)
                            })
                            .collect(),
                    )
                })
                .collect(),
        )
    }

    fn holiday_lines(now: &LocalDateTime, count: usize) -> Vec<UiNode> {
        holidays_from(now.epoch_day, count)
            .iter()
            .map(|moment| moment_line(moment, now.epoch_day))
            .collect()
    }

    // ---- 圓環 ----

    /// 圓環下方是範圍名稱與剩餘時間。
    pub(super) fn labelled_ring(scope: Scope, progress: ScopeProgress) -> UiNode {
        let (amount, unit) = scope.remaining(progress);
        vstack(
            0.0,
            vec![
                Self::ring("", progress).with_width(RING_DIP),
                text(
                    format!("[center]{}", scope.label()),
                    FONT_BODY_MIN_DIP,
                    600,
                    SemanticColor::Primary,
                ),
                caption(format!("[center]剩 {amount} {unit}")),
            ],
        )
        .with_flex_share(1.0)
    }

    pub(super) fn rings_large(&self, now: &LocalDateTime) -> UiNode {
        let progress = self.of(self.focus, now);
        let mut right = vec![vstack(
            0.0,
            vec![
                text(self.focus.label(), 17.0, 600, SemanticColor::Primary),
                self.focus_text(progress),
            ],
        )];
        right.push(Self::fact_column(now, 4));
        card(
            9.0,
            vec![
                hstack(
                    20.0,
                    vec![
                        vstack(
                            0.0,
                            vec![
                                Self::ring("", progress)
                                    .with_value_font_size(30.0)
                                    .with_width(124.0),
                            ],
                        )
                        .with_width(124.0),
                        vstack(8.0, right).with_flex_share(1.0),
                    ],
                ),
                UiNode::divider(),
                hstack(
                    12.0,
                    self.large_others()
                        .map(|scope| Self::labelled_ring(scope, self.of(scope, now)))
                        .collect(),
                ),
                UiNode::divider(),
                self.scale(now, 304.0),
            ],
        )
    }

    /// 左：主要範圍的圓環與今天的位置；右：四個範圍各一列，圓環加兩行說明；下方為今年的十二個月與接下來的節日。
    pub(super) fn rings_wide(&self, now: &LocalDateTime) -> UiNode {
        let progress = self.of(self.focus, now);
        let left = vec![
            header(now),
            Self::ring("", progress).with_value_font_size(36.0),
            hstack(
                CARD_GAP_COMPACT_DIP,
                vec![
                    text(
                        self.focus.label(),
                        FONT_BODY_MIN_DIP,
                        600,
                        SemanticColor::Primary,
                    ),
                    UiNode::Spacer,
                    self.focus_text(progress),
                ],
            ),
        ];
        let others: Vec<Scope> = self.large_others().collect();
        let cells = others
            .chunks(2)
            .map(|pair| {
                hstack(
                    16.0,
                    pair.iter()
                        .map(|&scope| {
                            let progress = self.of(scope, now);
                            let (amount, unit) = scope.remaining(progress);
                            vstack(
                                0.0,
                                vec![hstack(
                                    10.0,
                                    vec![
                                        Self::ring("", progress).with_width(RING_DIP),
                                        vstack(
                                            0.0,
                                            vec![
                                                text(
                                                    scope.label(),
                                                    FONT_BODY_MIN_DIP,
                                                    600,
                                                    SemanticColor::Primary,
                                                ),
                                                caption(format!("剩 {amount} {unit}")),
                                            ],
                                        ),
                                    ],
                                )],
                            )
                            .with_flex_share(1.0)
                        })
                        .collect(),
                )
            })
            .collect::<Vec<_>>();
        let mut right = cells;
        right.push(UiNode::divider());
        right.push(Self::fact_pairs(now, 1..5));
        let mut lines = Self::holiday_lines(now, 4).into_iter();
        let half = |lines: Vec<UiNode>| vstack(5.0, lines).with_flex_share(1.0);
        let first = half(lines.by_ref().take(2).collect());
        let second = half(lines.collect());
        card(
            11.0,
            vec![
                hstack(
                    20.0,
                    vec![
                        vstack(6.0, left).with_width(176.0),
                        vstack(8.0, right).with_flex_share(1.0),
                    ],
                )
                .with_flex_share(1.0),
                UiNode::divider(),
                Self::year_scale(now, 480.0),
                hstack(28.0, vec![first, second]),
            ],
        )
    }
}

/// 次要範圍圓環的直徑 (DIP)。
const RING_DIP: f32 = 64.0;
