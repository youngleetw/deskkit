//! 倒數日的 4×4 與 6×4：主要的日子、換算、一年的刻度，以及接下來的其他日子。

use deskkit_sdk::time::civil_from_days;
use deskkit_sdk::{CARD_GAP_COMPACT_DIP, FONT_BODY_MIN_DIP, SemanticColor, UiNode};

use super::{Countdown, Style, Target, fit_digits, short_date};
use crate::almanac::{
    Moment, date_with_weekday, fact, holidays_from, iso_week, moment_line, moment_row, section,
    segments, tile, weekdays_between,
};
use crate::shared::{caption, card, card_row, flexible_text, hstack, subtitle, text, vstack};

/// 清單裡小圓環的直徑 (DIP)。
const SMALL_RING_DIP: f32 = 46.0;

impl Countdown {
    pub(super) fn render_large(&self, target: &Target) -> UiNode {
        match self.style {
            _ if self.is_ring(target) => self.ring_large(target),
            Style::Precise if target.days_left > 0 => self.precise_large(target),
            // 到了或過了的日子沒有時與分
            _ => self.days_large(target),
        }
    }

    pub(super) fn render_xlarge(&self, target: &Target) -> UiNode {
        match self.style {
            _ if self.is_ring(target) => self.ring_wide(target),
            Style::Precise if target.days_left > 0 => self.precise_wide(target),
            _ => self.days_wide(target),
        }
    }

    // ---- 資料 ----

    /// 其他日子：使用者加的排在最前面，空位再補上接下來的節日；兩組各依日期排列。
    pub(super) fn moments(&self, target: &Target, count: usize) -> Vec<Moment> {
        let today = Self::today(target);
        let mut moments: Vec<Moment> = self
            .more_days
            .iter()
            .map(|(name, day)| Moment {
                name: name.clone(),
                // 過去的日期視為每年的紀念日
                day: if *day < today {
                    Self::next_yearly_occurrence(*day, today)
                } else {
                    *day
                },
            })
            .collect();
        moments.sort_by_key(|moment| moment.day);
        moments.truncate(count);
        // 主角與使用者的日子已經列出，不重複同一天的節日
        let listed: Vec<i64> = moments.iter().map(|moment| moment.day).collect();
        let free = count - moments.len();
        moments.extend(
            holidays_from(today, count + listed.len() + 1)
                .into_iter()
                .filter(|moment| moment.day != target.epoch_day && !listed.contains(&moment.day))
                .take(free),
        );
        moments
    }

    const fn today(target: &Target) -> i64 {
        target.epoch_day - target.days_left
    }

    /// 由目標日換算的資訊：還沒到時為剩餘的週數與平日，過了則為下一個週年。
    pub(super) fn facts(target: &Target) -> Vec<(&'static str, String)> {
        let today = Self::today(target);
        let weeks = |days: i64| match (days / 7, days % 7) {
            (0, rest) => format!("{rest} 天"),
            (weeks, 0) => format!("{weeks} 週"),
            (weeks, rest) => format!("{weeks} 週 {rest} 天"),
        };
        if target.days_left > 0 {
            let workdays = weekdays_between(today, target.epoch_day);
            let mut facts = vec![
                ("換算", weeks(target.days_left)),
                ("平日", format!("{workdays} 天")),
                ("週末", format!("{} 天", target.days_left - workdays)),
            ];
            // 還有一年以上時沒有「已過」可說
            if Self::has_progress(target) {
                facts.push(("已過", Self::elapsed_text(target).replace("已過 ", "")));
            }
            facts.push(("週數", format!("第 {} 週", iso_week(target.epoch_day))));
            return facts;
        }
        let next = Self::next_yearly_occurrence(target.epoch_day, today + 1);
        let years = civil_from_days(next).0 - civil_from_days(target.epoch_day).0;
        let mut facts = Vec::with_capacity(4);
        if target.days_left < 0 {
            facts.push(("換算", weeks(-target.days_left)));
        }
        facts.push(("下個週年", format!("第 {years} 年")));
        facts.push(("日期", short_date(next)));
        facts.push(("還有", format!("{} 天", next - today)));
        facts
    }

    pub(super) fn fact_column(target: &Target, count: usize) -> UiNode {
        vstack(5.0, Self::fact_rows(target, count))
    }

    /// 三格並排的換算；放在沒有進度條的 4×2 底部。
    pub(super) fn fact_tiles(target: &Target) -> UiNode {
        hstack(
            12.0,
            Self::facts(target)
                .into_iter()
                .take(3)
                .map(|(label, value)| tile(label, value, 15.0).with_flex_share(1.0))
                .collect(),
        )
    }

    fn fact_rows(target: &Target, count: usize) -> Vec<UiNode> {
        Self::facts(target)
            .into_iter()
            .take(count)
            .map(|(label, value)| fact(label, value))
            .collect()
    }

    // ---- 積木 ----

    /// 起算日到目標日的十二個月；已經過去、或還有一年以上的日子沒有刻度。
    fn months(target: &Target, width: f32) -> Option<UiNode> {
        if !Self::has_progress(target) {
            return None;
        }
        let (_, month, _) = civil_from_days(Self::span_start(target));
        let labels: Vec<String> = (0..12)
            .map(|index| ((month - 1 + index) % 12 + 1).to_string())
            .collect();
        Some(segments(&labels, Self::elapsed_ratio(target) * 12.0, width))
    }

    /// 小圓環加名稱與日期；圓環是一年之中已過的比例，越近越滿。
    fn ring_cell(moment: &Moment, today: i64) -> UiNode {
        let days = moment.day - today;
        let target = Target {
            epoch_day: moment.day,
            days_left: days,
            minutes_left: days * 1_440,
        };
        let number = days.to_string();
        let ring = if Self::has_progress(&target) {
            UiNode::RingGauge {
                label: String::new(),
                ratio: Self::elapsed_ratio(&target),
                value_text: number,
                color: SemanticColor::Accent,
            }
        } else {
            // 還有一年以上：只寫數字，不畫空環
            let size = fit_digits(17.0, number.len(), SMALL_RING_DIP);
            text(
                format!("[center]{number}"),
                size,
                600,
                SemanticColor::Primary,
            )
        };
        hstack(
            8.0,
            vec![
                ring.with_width(SMALL_RING_DIP),
                vstack(
                    0.0,
                    vec![
                        flexible_text(
                            &*moment.name,
                            FONT_BODY_MIN_DIP,
                            600,
                            SemanticColor::Primary,
                        ),
                        caption(date_with_weekday(moment.day, today)),
                    ],
                ),
            ],
        )
    }

    /// 小圓環排成兩欄。
    fn ring_rows(&self, target: &Target, count: usize) -> Vec<UiNode> {
        let today = Self::today(target);
        self.moments(target, count)
            .chunks(2)
            .map(|pair| {
                hstack(
                    16.0,
                    pair.iter()
                        .map(|moment| {
                            vstack(0.0, vec![Self::ring_cell(moment, today)]).with_flex_share(1.0)
                        })
                        .collect(),
                )
            })
            .collect()
    }

    fn spaced(mut children: Vec<UiNode>, rows: Vec<UiNode>) -> Vec<UiNode> {
        for (index, row) in rows.into_iter().enumerate() {
            if index > 0 {
                children.push(UiNode::Spacer);
            }
            children.push(row);
        }
        children
    }

    // ---- 天數 ----

    fn days_large(&self, target: &Target) -> UiNode {
        let today = Self::today(target);
        let mut children = vec![
            self.header(target),
            hstack(
                16.0,
                vec![
                    vstack(0.0, vec![self.headline_node(target, 56.0, 156.0)]).with_flex_share(1.0),
                    Self::fact_column(target, 4).with_width(130.0),
                ],
            ),
        ];
        // 沒有刻度時多出一行的位置
        let scale = Self::months(target, 304.0);
        let count = if scale.is_some() { 5 } else { 6 };
        children.extend(scale);
        children.push(UiNode::divider());
        let rows = self
            .moments(target, count)
            .iter()
            .map(|moment| moment_line(moment, today))
            .collect();
        children.push(vstack(if count == 5 { 9.0 } else { 11.0 }, rows));
        card(CARD_GAP_COMPACT_DIP, children)
    }

    /// 左：主要的日子；右：接下來的七個日子，各兩行。
    fn days_wide(&self, target: &Target) -> UiNode {
        let today = Self::today(target);
        let mut left = vec![vstack(
            0.0,
            vec![
                self.title_node(),
                subtitle(self.date_text(target)),
                self.headline_node(target, 56.0, 216.0),
            ],
        )];
        if let Some(months) = Self::months(target, 216.0) {
            left.push(Self::elapsed_row(target));
            left.push(months);
        }
        left.push(UiNode::divider());
        // 列與列之間平分剩下的高度：沒有刻度時才不會空出下半欄
        left.push(UiNode::Spacer);
        // 「已過」已經寫在刻度上方
        let facts = Self::facts(target)
            .into_iter()
            .filter(|(label, _)| *label != "已過")
            .map(|(label, value)| fact(label, value))
            .collect();
        left = Self::spaced(left, facts);
        left.push(UiNode::Spacer);
        let rows = self
            .moments(target, 7)
            .iter()
            .map(|moment| moment_row(moment, today))
            .collect();
        let right = Self::spaced(vec![section("接下來的日子"), UiNode::Spacer], rows);
        card_row(
            20.0,
            vec![
                vstack(4.0, left).with_width(216.0),
                UiNode::v_divider(),
                vstack(0.0, right).with_flex_share(1.0),
            ],
        )
    }

    // ---- 圓環 ----

    fn ring_large(&self, target: &Target) -> UiNode {
        let facts = Self::fact_rows(target, 5);
        // 圓環跟著右欄的高度縮放：少一列時由列距補足
        let gap = if facts.len() > 4 { 5.0 } else { 12.0 };
        let top = hstack(
            18.0,
            vec![
                vstack(
                    0.0,
                    vec![
                        self.ring_node(target)
                            .with_value_font_size(34.0)
                            .with_width(108.0),
                    ],
                )
                .with_width(108.0),
                vstack(gap, facts).with_flex_share(1.0),
            ],
        );
        card(
            CARD_GAP_COMPACT_DIP,
            vec![
                self.header(target),
                top,
                UiNode::divider(),
                vstack(6.0, self.ring_rows(target, 6)),
            ],
        )
    }

    fn ring_wide(&self, target: &Target) -> UiNode {
        let left = vec![
            vstack(
                0.0,
                vec![self.title_node(), subtitle(self.date_text(target))],
            ),
            self.ring_node(target).with_value_font_size(44.0),
            Self::fact_column(target, 4),
        ];
        let right = Self::spaced(
            vec![section("接下來的日子"), UiNode::Spacer],
            self.ring_rows(target, 10),
        );
        card_row(
            18.0,
            vec![
                vstack(8.0, left).with_width(150.0),
                UiNode::v_divider(),
                vstack(0.0, right).with_flex_share(1.0),
            ],
        )
    }

    // ---- 精確到分 ----

    /// 天、時、分三格。
    fn parts_row(target: &Target, size: f32, width: f32) -> UiNode {
        let (widths, size) = Self::part_columns(target, size, width - 24.0, 0.0);
        hstack(
            12.0,
            Self::precise_parts(target)
                .into_iter()
                .zip(["天", "小時", "分鐘"])
                .zip(widths)
                .map(|(((value, _), label), width)| {
                    tile(label, value.to_string(), size).with_width(width)
                })
                .collect(),
        )
    }

    /// 全部換算成同一個單位。
    fn totals(target: &Target) -> Vec<(&'static str, String)> {
        let mut totals = vec![
            ("總時數", format!("{} 小時", target.minutes_left / 60)),
            ("總分鐘", format!("{} 分鐘", target.minutes_left)),
        ];
        totals.extend(Self::facts(target).into_iter().take(4));
        totals
    }

    fn total_rows(target: &Target, columns: usize, count: usize) -> Vec<UiNode> {
        let mut totals = Self::totals(target);
        totals.truncate(count);
        totals
            .chunks(columns)
            .map(|row| {
                hstack(
                    24.0,
                    row.iter()
                        .map(|(label, value)| {
                            vstack(0.0, vec![fact(label, &**value)]).with_flex_share(1.0)
                        })
                        .collect(),
                )
            })
            .collect()
    }

    fn precise_large(&self, target: &Target) -> UiNode {
        let today = Self::today(target);
        let mut children = vec![
            self.header(target),
            Self::parts_row(target, 44.0, 304.0),
            UiNode::divider(),
            vstack(5.0, Self::total_rows(target, 2, 6)),
        ];
        children.extend(Self::months(target, 304.0));
        children.push(UiNode::divider());
        // 沒有刻度時多兩行
        let (count, gap) = if Self::has_progress(target) {
            (3, 8.0)
        } else {
            (5, 5.0)
        };
        let rows = self
            .moments(target, count)
            .iter()
            .map(|moment| moment_line(moment, today))
            .collect();
        children.push(vstack(gap, rows));
        card(6.0, children)
    }

    fn precise_wide(&self, target: &Target) -> UiNode {
        let today = Self::today(target);
        let mut children = vec![
            self.header(target),
            Self::parts_row(target, 44.0, 480.0),
            vstack(5.0, Self::total_rows(target, 3, 6)),
        ];
        children.extend(Self::months(target, 480.0));
        children.push(UiNode::divider());
        let rows = self
            .moments(target, if Self::has_progress(target) { 4 } else { 6 })
            .chunks(2)
            .map(|pair| {
                hstack(
                    28.0,
                    pair.iter()
                        .map(|moment| {
                            vstack(0.0, vec![moment_row(moment, today)]).with_flex_share(1.0)
                        })
                        .collect(),
                )
            })
            .collect();
        children.push(vstack(6.0, rows));
        card(CARD_GAP_COMPACT_DIP, children)
    }
}
