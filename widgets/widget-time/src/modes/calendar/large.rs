//! 行事曆的 4×4 與 6×4：月曆、接下來的行程、節日與節氣各占一區。
//!
//! 行程少的時候，空出來的位置給節日與節氣（本機推算，不需要登入）。

use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    SemanticColor, UiNode,
};

use super::{Calendar, GridSpec, PanelSpec, Style, Today, day_node, event_row, month_name, opens};
use crate::almanac::{
    DayStyle, Moment, current_term, date_with_weekday, days_word, fact, holidays_from, iso_week,
    moment_line, moment_row, month, moon_phase, section, terms_from, week, weeks_in_month,
};
use crate::events::{EventRow, fit, text_units};
use crate::shared::{caption, card, card_row, flexible_text, hstack, text, title, vstack};

/// 4×4 右欄：標題與時間各一行。
const SPLIT_LARGE: PanelSpec = PanelSpec {
    max_rows: 6,
    title_units: 1_000,
    detail_units: 1_080,
};
/// 6×4 兩欄行程的其中一欄。
const SPLIT_WIDE: PanelSpec = PanelSpec {
    max_rows: 12,
    title_units: 1_020,
    detail_units: 1_110,
};

impl Calendar {
    pub(super) fn render_large(&self, today: &Today) -> UiNode {
        match self.style {
            Style::AppleSplit | Style::LunarVertical => self.split_large(today),
            Style::MonthGrid => self.month_large(today),
            Style::LunarFocus => self.lunar_large(today),
        }
    }

    pub(super) fn render_xlarge(&self, today: &Today) -> UiNode {
        match self.style {
            Style::AppleSplit | Style::LunarVertical => self.split_wide(today),
            Style::MonthGrid => self.month_wide(today),
            Style::LunarFocus => self.lunar_wide(today),
        }
    }

    // ---- 資料 ----

    /// 可列出的行程；關閉行程、或正在顯示同步訊息時為空。
    fn listed(&self, today: &Today) -> Vec<&EventRow> {
        if !self.show_events || self.account.fresh_message(today.unix_secs).is_some() {
            return Vec::new();
        }
        self.upcoming(today)
    }

    /// 沒有行程可列時的說明：同步訊息、請登入帳號，或「近期沒有行程」等狀態。
    fn notice(&self, today: &Today, spec: PanelSpec) -> Vec<UiNode> {
        if !self.listed(today).is_empty() || !self.show_events {
            return Vec::new();
        }
        self.agenda(today, spec)
            .or_else(|| self.sign_in_hint(today).map(|hint| vec![hint]))
            .or_else(|| {
                self.status(today)
                    .map(|status| vec![caption(status.text())])
            })
            .unwrap_or_default()
    }

    /// 接下來的節日與節氣，依日期排列。
    pub(super) fn occasions(&self, today: &Today, count: usize) -> Vec<Moment> {
        let day = today.date.epoch_day;
        let mut moments = holidays_from(day, count);
        if self.show_lunar {
            let mut terms = terms_from(day, count);
            // 清明同時是節氣與節日：只留節日那一筆
            terms.retain(|term| term.name != "清明");
            moments.extend(terms);
        }
        moments.sort_by_key(|moment| moment.day);
        moments.truncate(count);
        moments
    }

    /// 行程一行：色條、標題、時間。`units` 為標題的寬度預算。
    fn event_line(row: &EventRow, today: i64, units: u32) -> UiNode {
        let (name, when) = match row.press_text(units) {
            Some((label, host)) => (host, label.to_string()),
            None => (fit(&row.title, units), row.time_label(today)),
        };
        let line = hstack(
            6.0,
            vec![
                text("[bar]", FONT_SECONDARY_MIN_DIP, 400, row.color()),
                flexible_text(name, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
                UiNode::Spacer,
                caption(when),
            ],
        );
        opens(row, units, line)
    }

    /// 先列行程、再以節日補滿 `count` 行。
    fn lines(&self, today: &Today, count: usize, units: u32, spec: PanelSpec) -> Vec<UiNode> {
        let day = today.date.epoch_day;
        let mut lines = self.notice(today, spec);
        lines.extend(
            self.listed(today)
                .into_iter()
                .take(count)
                .map(|row| Self::event_line(row, day, units)),
        );
        let left = count.saturating_sub(lines.len());
        lines.extend(
            self.occasions(today, left)
                .iter()
                .map(|moment| moment_line(moment, day)),
        );
        lines
    }

    fn marks(&self) -> impl Fn(i64) -> bool + '_ {
        |day| self.show_events && self.events.has_mark(day)
    }

    fn noted_month(&self, today: &Today, (year, number): (i64, u32), min_weeks: usize) -> UiNode {
        month(
            year,
            number,
            self.start_monday,
            DayStyle {
                today: today.date.epoch_day,
                notes: self.show_lunar,
                sparse: false,
                min_weeks,
                marked: &self.marks(),
            },
        )
    }

    /// 日期的補充資訊；農曆相關的依設定顯示。
    fn facts(&self, today: &Today) -> Vec<(&'static str, String)> {
        let day = today.date.epoch_day;
        let mut facts = Vec::with_capacity(5);
        if self.show_lunar {
            facts.extend(moon_phase(day).map(|phase| ("月相", phase.to_string())));
            facts.extend(current_term(day).map(|term| ("節氣", term.to_string())));
        }
        facts.push(("週數", format!("第 {} 週", iso_week(day))));
        facts.push(("今年", format!("第 {} 天", today.date.day_of_year())));
        facts
    }

    /// 干支年；關閉農曆時為年月。
    fn sub_heading(&self, today: &Today) -> UiNode {
        caption(self.year_month_and_ganzhi(today))
    }

    // ---- 日期與行程 ----

    /// 左欄：今天的日期與小月曆。
    fn date_and_month(&self, today: &Today, size: f32) -> UiNode {
        vstack(
            CARD_GAP_COMPACT_DIP,
            vec![
                vstack(
                    0.0,
                    vec![
                        self.weekday_header(today),
                        day_node(today, size),
                        self.quiet_caption(self.month_and_lunar(today)),
                    ],
                ),
                UiNode::divider(),
                self.this_month(
                    today,
                    GridSpec {
                        dots: false,
                        ..GridSpec::new(FONT_SECONDARY_MIN_DIP, FONT_CAPTION_MIN_DIP, 0.0)
                    },
                ),
            ],
        )
    }

    /// 兩行一筆的清單：行程在前，剩下的位置放節日與節氣。
    fn stacked_rows(&self, today: &Today, spec: PanelSpec) -> Vec<UiNode> {
        let day = today.date.epoch_day;
        let events = self.listed(today);
        let mut rows = self.notice(today, spec);
        rows.extend(
            events
                .iter()
                .take(spec.max_rows)
                .map(|row| narrow_row(row, day, spec)),
        );
        let left = spec.max_rows.saturating_sub(rows.len());
        // 只剩一行時放不下標題加一筆節日
        if left > 1 {
            if !rows.is_empty() {
                rows.push(UiNode::divider());
            }
            rows.extend(
                self.occasions(today, left - 1)
                    .iter()
                    .map(|moment| moment_row(moment, day)),
            );
        }
        rows
    }

    fn split_large(&self, today: &Today) -> UiNode {
        let mut right = vec![section("接下來")];
        for row in self.stacked_rows(today, SPLIT_LARGE) {
            right.push(UiNode::Spacer);
            right.push(row);
        }
        card_row(
            12.0,
            vec![
                self.date_and_month(today, 48.0).with_width(136.0),
                UiNode::v_divider(),
                vstack(0.0, right).with_flex_share(1.0),
            ],
        )
    }

    /// 左：日期與月曆；中右：接下來的行程依日期分組，排成兩欄。
    fn split_wide(&self, today: &Today) -> UiNode {
        let day = today.date.epoch_day;
        let events = self.listed(today);
        let mut columns: [Vec<UiNode>; 2] = [Vec::new(), Vec::new()];
        // 每欄的高度預算 (DIP)：分組標題 24、每筆 40
        let mut used = [0.0_f32; 2];
        let mut column = 0;
        let mut last_day = None;
        for row in &events {
            let heading = last_day != Some(row.day);
            let need = if heading { 64.0 } else { 40.0 };
            if used[column] + need > 304.0 {
                if column == 1 {
                    break;
                }
                column = 1;
                last_day = None;
            }
            if last_day != Some(row.day) {
                columns[column].push(Self::day_heading(row.day, day));
                used[column] += 24.0;
                last_day = Some(row.day);
            }
            columns[column].push(narrow_row(
                &EventRow {
                    // 日期已寫在分組標題
                    day,
                    ..(*row).clone()
                },
                day,
                SPLIT_WIDE,
            ));
            used[column] += 40.0;
        }
        let rows = |moments: Vec<Moment>| {
            moments
                .iter()
                .map(|moment| moment_row(moment, day))
                .collect::<Vec<_>>()
        };
        if columns[0].is_empty() {
            // 沒有行程：左欄是說明與節氣，右欄是節日
            columns[0].push(section("行程"));
            columns[0].extend(self.notice(today, SPLIT_WIDE));
            if columns[0].len() == 1 {
                columns[0][0] = section("今天");
            }
            columns[0].push(UiNode::divider());
            columns[0].extend(
                self.facts(today)
                    .into_iter()
                    .map(|(label, value)| fact(label, value)),
            );
            if self.show_lunar {
                columns[0].push(UiNode::divider());
                columns[0].extend(rows(terms_from(day + 1, 3)));
            }
            columns[1].push(section("節日"));
            columns[1].extend(rows(holidays_from(day, 6)));
        } else if column == 0 {
            // 行程排不滿第二欄
            columns[1].push(section("節日與節氣"));
            columns[1].extend(rows(self.occasions(today, 6)));
        }
        let [mut first, mut second] = columns;
        first.push(UiNode::Spacer);
        second.push(UiNode::Spacer);
        card_row(
            16.0,
            vec![
                self.date_and_month(today, 56.0).with_width(144.0),
                UiNode::v_divider(),
                vstack(6.0, first).with_flex_share(1.0),
                vstack(6.0, second).with_flex_share(1.0),
            ],
        )
    }

    /// 分組標題：`明天 12/25 週五`。
    fn day_heading(day: i64, today: i64) -> UiNode {
        let date = date_with_weekday(day, today);
        section(&if day - today < 2 {
            format!("{} {date}", days_word(day - today))
        } else {
            date
        })
    }

    // ---- 月曆 ----

    fn month_large(&self, today: &Today) -> UiNode {
        let this = (today.date.year, today.date.month);
        let mut children = vec![
            self.month_header(today),
            self.noted_month(today, this, 0),
            UiNode::divider(),
        ];
        // 橫跨六週的月份只放得下一行
        let rows = if weeks_in_month(this.0, this.1, self.start_monday) > 5 {
            1
        } else {
            2
        };
        children.extend(self.lines(today, rows, 1_150, SPLIT_LARGE));
        card(6.0, children)
    }

    /// 上：兩個月，日期下方是農曆、節日與節氣；下：行程與節日，兩欄。
    fn month_wide(&self, today: &Today) -> UiNode {
        let (year, number) = (today.date.year, today.date.month);
        let following = if number == 12 {
            (year + 1, 1)
        } else {
            (year, number + 1)
        };
        // 兩個月的列數一致，日期才會對齊
        let weeks = weeks_in_month(year, number, self.start_monday).max(weeks_in_month(
            following.0,
            following.1,
            self.start_monday,
        ));
        let rows = if weeks > 5 { 1 } else { 2 };
        let column = |heading: UiNode, grid: UiNode| {
            vstack(CARD_GAP_COMPACT_DIP, vec![heading, grid]).with_flex_share(1.0)
        };
        let months = vec![
            column(
                title(month_name(number)),
                self.noted_month(today, (year, number), weeks),
            ),
            column(
                self.header(
                    title(month_name(following.1)),
                    self.note().map(str::to_string),
                ),
                self.noted_month(today, following, weeks),
            ),
        ];
        let mut lines = self.lines(today, rows * 2, 780, SPLIT_WIDE).into_iter();
        let half = |lines: Vec<UiNode>| vstack(6.0, lines).with_flex_share(1.0);
        let first = half(lines.by_ref().take(rows).collect());
        let second = half(lines.collect());
        card(
            CARD_GAP_COMPACT_DIP,
            vec![
                hstack(28.0, months).with_flex_share(1.0),
                UiNode::divider(),
                hstack(28.0, vec![first, second]),
            ],
        )
    }

    // ---- 今日焦點 ----

    /// 農曆日（關閉農曆時為國曆日期）與年份。
    fn focus_heading(&self, today: &Today) -> UiNode {
        let heading = self.lunar_short(today).map_or_else(
            || title(month_name(today.date.month)),
            |lunar| Self::moon_line(&lunar, 17.0),
        );
        vstack(
            0.0,
            vec![
                self.weekday_header(today),
                hstack(
                    12.0,
                    vec![
                        day_node(today, 52.0),
                        vstack(0.0, vec![heading, self.sub_heading(today)]),
                    ],
                ),
            ],
        )
    }

    fn week_strip(&self, today: &Today) -> UiNode {
        week(
            today.date.epoch_day,
            DayStyle {
                today: today.date.epoch_day,
                notes: self.show_lunar,
                sparse: false,
                min_weeks: 0,
                marked: &self.marks(),
            },
        )
    }

    /// 兩欄的補充資訊。
    fn fact_pairs(&self, today: &Today) -> Vec<UiNode> {
        self.facts(today)
            .chunks(2)
            .map(|pair| {
                hstack(
                    24.0,
                    pair.iter()
                        .map(|(label, value)| {
                            vstack(0.0, vec![fact(label, &**value)]).with_flex_share(1.0)
                        })
                        .collect(),
                )
            })
            .collect()
    }

    fn lunar_large(&self, today: &Today) -> UiNode {
        let mut children = vec![
            self.focus_heading(today),
            vstack(4.0, self.fact_pairs(today)),
            UiNode::divider(),
            self.week_strip(today),
            UiNode::divider(),
        ];
        children.push(vstack(9.0, self.lines(today, 3, 1_150, SPLIT_LARGE)));
        card(CARD_GAP_COMPACT_DIP, children)
    }

    /// 左：今天與節日；右：接下來七天與行程。
    fn lunar_wide(&self, today: &Today) -> UiNode {
        let day = today.date.epoch_day;
        let mut left = vec![self.focus_heading(today), UiNode::divider()];
        left.extend(
            self.facts(today)
                .into_iter()
                .map(|(label, value)| fact(label, value)),
        );
        left.push(UiNode::divider());
        left.extend(
            self.occasions(today, 4)
                .iter()
                .map(|moment| moment_line(moment, day)),
        );
        let mut right = vec![self.week_strip(today), UiNode::divider()];
        let events = self.listed(today);
        if events.is_empty() {
            right.extend(self.notice(today, SPLIT_WIDE));
            right.push(self.noted_or_plain_month(today));
        } else {
            for row in events.into_iter().take(5) {
                right.push(event_row(
                    row,
                    day,
                    PanelSpec {
                        max_rows: 5,
                        title_units: 1_750,
                        detail_units: 1_900,
                    },
                ));
            }
            right.push(UiNode::Spacer);
        }
        card_row(
            16.0,
            vec![
                vstack(7.0, left).with_width(204.0),
                UiNode::v_divider(),
                vstack(7.0, right).with_flex_share(1.0),
            ],
        )
    }

    /// 沒有行程時補上整個月。
    fn noted_or_plain_month(&self, today: &Today) -> UiNode {
        self.this_month(
            today,
            GridSpec::new(FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, 0.0),
        )
    }
}

/// 窄欄的行程：時間加地點放不下時只寫開始時間，把位置讓給地點。
fn narrow_row(row: &EventRow, today: i64, spec: PanelSpec) -> UiNode {
    let units = text_units(&row.time_label(today)) + text_units(" · ") + text_units(&row.location);
    if !row.location.is_empty() && units > spec.detail_units {
        return event_row(
            &EventRow {
                end: None,
                ..row.clone()
            },
            today,
            spec,
        );
    }
    event_row(row, today, spec)
}
