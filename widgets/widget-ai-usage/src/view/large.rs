//! 4×4 與 6×4：不只列出各服務的額度，還回答「哪一項先用完、什麼時候重置、用得快不快」。
//!
//! - 4×4 三、四個服務是使用者指定的版面：一個服務一個區塊，倒數都在進度條下方。
//!   兩個服務時上方加一行「剩餘最少」、下方加走勢或對照表；五個以上時一個服務一列。
//! - 6×4 左側是各服務區塊與用量和時間的對照，右側是剩餘最少的一項與重置時間表；
//!   五個以上的服務改為左右兩欄，重置時間橫排在下方。
//! - 只有一個服務時每項額度各佔一欄，寫出全部細節。
//!
//! 哪些部分放得下以估算的高度決定，服務區塊優先；沒有資料的部分直接省略。

use super::compact::Critical;
use super::facts;
#[allow(clippy::wildcard_imports)]
use super::*;

/// 一般小字與一列事實的字級。
const SMALL: f32 = FONT_CAPTION_MIN_DIP;
const FACT: f32 = FONT_SECONDARY_MIN_DIP;
/// 一列事實的估計高度 (DIP)。
const FACT_ROW: f32 = 18.0;
/// 重置時間表一列的估計高度 (DIP)，包含列距。
pub(super) const RESET_ROW: f32 = 22.0;
/// 4×4 的內容寬度與頁尾以外的高度 (DIP)。
const LARGE_WIDTH: f32 = 336.0 - 2.0 * PADDING;
const LARGE_BUDGET: f32 = LARGE_WIDTH - ROW - STACK_GAP;
/// 走勢圖與標題的估計高度 (DIP)。
const CHART: f32 = 62.0;
/// 6×4 右欄的寬度 (DIP)。
const RAIL: f32 = 136.0;
/// 重置時間橫排的估計高度 (DIP)：標題、時刻、時段。
const STRIP: f32 = 51.0;

/// 卡片最上方「剩餘最少」的寫法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Top {
    /// 圖示、名稱、百分比、進度條與重置時間
    Full,
    /// 只有一行
    Line,
    None,
}

impl Top {
    const fn height(self) -> f32 {
        match self {
            Self::Full => 62.0 + SEPARATOR,
            Self::Line => 19.0 + SEPARATOR,
            Self::None => 0.0,
        }
    }
}

/// 一個還沒到的重置時間。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Reset {
    provider: Provider,
    label: String,
    at_s: u64,
}

/// `名稱 …… 數值` 一列。
fn fact(name: &str, value: String, color: SemanticColor) -> UiNode {
    hstack(
        1.0,
        vec![
            note(name, FACT),
            UiNode::Spacer,
            text(value, FACT, 600, color, false),
        ],
    )
}

/// 固定寬度、靠右對齊的表格欄。
fn column_right(content: UiNode, width: f32) -> UiNode {
    hstack(0.0, vec![UiNode::Spacer, content]).with_width(width)
}

fn caption(content: &str) -> UiNode {
    note(content, SMALL)
}

fn strong(content: impl Into<String>, size: f32, color: SemanticColor) -> UiNode {
    text(content, size, 600, color, false)
}

fn count(n: usize) -> f32 {
    f32::from(u8::try_from(n).unwrap_or(u8::MAX))
}

impl<'a> View<'a> {
    const fn least_title(&self) -> &'static str {
        match self.mode {
            MetricMode::Remaining => "剩餘最少",
            MetricMode::Used => "用得最多",
        }
    }

    /// 接下來的重置時間，由近到遠；同一個服務同時重置的只列一次。
    pub(super) fn resets(&self, sections: &[Section<'_>]) -> Vec<Reset> {
        let mut found: Vec<Reset> = Vec::new();
        for section in sections {
            for quota in &section.usage.quotas {
                let Some(at_s) = quota.reset_s.filter(|at| *at > self.now_ms / 1_000) else {
                    continue;
                };
                let known = |r: &Reset| r.provider.id == section.provider.id && r.at_s == at_s;
                if !found.iter().any(known) {
                    found.push(Reset {
                        provider: section.provider,
                        label: quota.window.label(),
                        at_s,
                    });
                }
            }
        }
        found.sort_by_key(|r| r.at_s);
        found
    }

    /// 重置的時刻；不知道時區時改寫還有多久。
    fn when(&self, at_s: u64) -> String {
        facts::clock(at_s, self.now_ms, self.tz_offset_min)
            .or_else(|| short_reset_phrase(Some(at_s), self.now_ms))
            .unwrap_or_default()
    }

    /// `2 小時後`、`3 天後`。
    fn in_time(&self, at_s: u64) -> String {
        let phrase = short_reset_phrase(Some(at_s), self.now_ms).unwrap_or_default();
        phrase.strip_suffix("重置").unwrap_or(&phrase).to_string()
    }

    /// 剩餘最少的一項，放在 4×4 的最上方。
    fn least(&self, section: &Section<'_>, quota: &Quota, top: Top) -> UiNode {
        let provider = section.provider;
        let (pct, color) = self.mode.metric(quota.used_pct, provider.color);
        let name = format!("{} {}", provider.short, quota_label(quota));
        let clock = facts::reset_clock(quota, self.now_ms, self.tz_offset_min);
        if top == Top::Line {
            let mut row = vec![
                caption(self.least_title()),
                service_icon(provider, 16.0),
                text(name.clone(), FACT, 600, SemanticColor::Primary, true),
                UiNode::Spacer,
            ];
            let used = text_ems(&name) * FACT * 1.05 + 46.0 + 16.0 + 46.0 + 5.0 * 6.0;
            if let Some(clock) = clock.map(|c| format!("{c} 重置"))
                && used + text_ems(&clock) * SMALL <= 336.0 - 2.0 * PADDING
            {
                row.push(caption(&clock));
            }
            row.push(self.value(pct, FONT_BODY_MIN_DIP));
            return hstack(6.0, row);
        }
        let names = vec![
            caption(self.least_title()),
            text(name, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary, true),
        ];
        let mut children = vec![
            hstack(
                8.0,
                vec![
                    service_icon(provider, 28.0),
                    vstack(0.0, names).with_flex_share(1.0),
                    self.value(pct, 24.0),
                ],
            ),
            Self::bar(pct, color),
        ];
        if let Some(reset) = reset_phrase(quota.reset_s, self.now_ms) {
            let mut row = vec![caption(&reset), UiNode::Spacer];
            row.extend(clock.map(|c| caption(&c)));
            children.push(hstack(1.0, row));
        }
        vstack(1.0, children)
    }

    /// 接下來的重置時間橫排：時刻在上，圖示與時段在下，各欄等寬。
    fn strip(&self, resets: &[Reset], columns: usize) -> UiNode {
        let mut cells: Vec<UiNode> = resets
            .iter()
            .take(columns)
            .map(|reset| {
                let window = format!(
                    "{}\u{200a}·\u{200a}{}",
                    reset.label,
                    self.in_time(reset.at_s)
                );
                let line = vec![
                    service_icon(reset.provider, 14.0),
                    strong(self.when(reset.at_s), FACT, SemanticColor::Primary),
                    UiNode::Spacer,
                ];
                vstack(0.0, vec![hstack(4.0, line), caption(&window)]).with_flex_share(1.0)
            })
            .collect();
        while cells.len() < columns {
            cells.push(vstack(0.0, vec![UiNode::Spacer]).with_flex_share(1.0));
        }
        vstack(
            2.0,
            vec![caption("接下來重置"), hstack(CARD_GAP_COMPACT_DIP, cells)],
        )
    }

    /// 重置時間表：圖示、時段與時刻一列；`two_lines` 時下一行寫還有多久。
    pub(super) fn reset_list(&self, resets: &[Reset], rows: usize, two_lines: bool) -> UiNode {
        let mut list = vec![caption("接下來重置")];
        list.extend(resets.iter().take(rows).map(|reset| {
            let label = reset.label.clone();
            let first = hstack(
                4.0,
                vec![
                    service_icon(reset.provider, 14.0),
                    text(label, SMALL, 500, SemanticColor::Secondary, true),
                    UiNode::Spacer,
                    strong(self.when(reset.at_s), FACT, SemanticColor::Primary),
                ],
            );
            if two_lines {
                let second = vec![UiNode::Spacer, caption(&self.in_time(reset.at_s))];
                vstack(0.0, vec![first, hstack(0.0, second)])
            } else {
                first
            }
        }));
        vstack(4.0, list)
    }

    /// 6×4 的右欄：剩餘最少的一項，下方是重置時間表。
    fn rail(&self, critical: Option<&Critical<'_>>, resets: &[Reset], budget: f32) -> UiNode {
        let mut children = Vec::new();
        let mut room = budget;
        match critical {
            Some(Critical::Quota(section, quota)) => {
                let provider = section.provider;
                let (pct, color) = self.mode.metric(quota.used_pct, provider.color);
                let mut hero = vec![
                    caption(self.least_title()),
                    hstack(
                        5.0,
                        vec![
                            service_icon(provider, Scale::NORMAL.icon),
                            text(
                                provider.short,
                                FONT_BODY_MIN_DIP,
                                600,
                                SemanticColor::Primary,
                                true,
                            ),
                            UiNode::Spacer,
                        ],
                    ),
                    self.value(pct, 26.0),
                    Self::bar(pct, color),
                    caption(&quota_label(quota)),
                ];
                hero.extend(reset_phrase(quota.reset_s, self.now_ms).map(|r| caption(&r)));
                room -= 16.0 + 19.0 + 37.0 + BAR + 34.0 + 18.0;
                children.push(vstack(1.0, hero));
            }
            Some(Critical::Balance(section, balance)) => {
                room -= 60.0;
                children.push(vstack(
                    1.0,
                    vec![
                        caption(section.provider.short),
                        caption(balance_label(section.usage, false)),
                        text(balance.text(), 20.0, 700, SemanticColor::Primary, true),
                    ],
                ));
            }
            None => {}
        }
        if let Some(Critical::Quota(section, quota)) = critical
            && let Some(chart) = self.trend(section.provider, quota, self.mode.word_long(), false)
        {
            room -= CHART + SEPARATOR;
            children.extend([UiNode::divider(), chart]);
        }
        if !resets.is_empty() {
            room -= 24.0;
            // 筆數少時每筆兩行，多寫還有多久
            let two_lines = count(resets.len()) * 38.0 <= room;
            let row = if two_lines { 38.0 } else { RESET_ROW };
            let fits = (1..=resets.len()).filter(|n| count(*n) * row <= room);
            let list = self.reset_list(resets, fits.max().unwrap_or(0), two_lines);
            if !children.is_empty() {
                children.push(UiNode::divider());
            }
            children.push(list);
        }
        children.push(UiNode::Spacer);
        vstack(8.0, children).with_width(RAIL)
    }

    /// 用量與時間對照表：一項額度一列，欄寬固定、靠右對齊。
    /// `clock` 時寫重置時刻（旁邊沒有時間表），否則寫百分比；`icons` 時標出服務；`wide` 時多一欄每天或每小時可用。
    fn pace_table(
        &self,
        sections: &[Section<'_>],
        max_rows: usize,
        clock: bool,
        icons: bool,
        wide: bool,
    ) -> Option<UiNode> {
        let widths = [if clock { 82.0 } else { 40.0 }, 58.0, 44.0, 82.0];
        let mut quotas: Vec<(&Section<'_>, &Quota)> = sections
            .iter()
            .flat_map(|s| s.usage.quotas.iter().map(move |q| (s, q)))
            .filter(|(_, q)| facts::elapsed_pct(q, self.now_ms).is_some())
            .collect();
        if quotas.is_empty() || max_rows == 0 {
            return None;
        }
        // 放不下全部時留下用得最多的，順序不變
        while quotas.len() > max_rows {
            let spare = (0..quotas.len()).min_by_key(|&i| quotas[i].1.used_pct)?;
            quotas.remove(spare);
        }
        let first = if clock {
            "重置時間"
        } else {
            self.mode.word_long()
        };
        let titles = [first, "週期已過", "用量", "可用"];
        let head = titles
            .into_iter()
            .zip(widths)
            .take(if wide { 4 } else { 3 });
        let mut header = vec![caption("用量與時間"), UiNode::Spacer];
        header.extend(head.map(|(title, width)| column_right(caption(title), width)));
        let mut rows = vec![hstack(4.0, header)];
        for (section, quota) in quotas {
            let elapsed = facts::elapsed_pct(quota, self.now_ms).unwrap_or(0);
            let pace = facts::pace(quota, self.now_ms).unwrap_or(facts::Pace::Even);
            let (pct, _) = self.mode.metric(quota.used_pct, section.provider.color);
            let value = if clock {
                facts::reset_clock(quota, self.now_ms, self.tz_offset_min)
                    .unwrap_or_else(|| self.in_time(quota.reset_s.unwrap_or(0)))
            } else {
                format!("{pct}%")
            };
            let mut row = Vec::new();
            if icons {
                row.push(service_icon(section.provider, 14.0));
            }
            row.extend([
                text(
                    quota_label(quota),
                    FACT,
                    500,
                    SemanticColor::Secondary,
                    true,
                )
                .with_flex_share(1.0),
                column_right(strong(value, FACT, SemanticColor::Primary), widths[0]),
                column_right(
                    strong(format!("{elapsed}%"), FACT, SemanticColor::Primary),
                    widths[1],
                ),
                column_right(strong(pace.word(), FACT, pace.color()), widths[2]),
            ]);
            if wide {
                let share = facts::allowance(quota, self.now_ms)
                    .map(|(name, share)| format!("{} {share}", name.trim_end_matches("可用")))
                    .unwrap_or_default();
                row.push(column_right(
                    strong(share, FACT, SemanticColor::Primary),
                    widths[3],
                ));
            }
            rows.push(hstack(4.0, row));
        }
        Some(vstack(3.0, rows))
    }

    /// 一項額度的全部細節：百分比、進度條、倒數，再加上重置時刻、週期進度、用量快慢與每天或每小時可用。
    /// `max_facts` 是最多幾列事實。
    pub(super) fn detail(&self, section: &Section<'_>, quota: &Quota, max_facts: usize) -> UiNode {
        const SCALE: Scale = Scale::LARGE;
        let label = quota.window.label();
        let below = reset_phrase(quota.reset_s, self.now_ms);
        let cell = self.cell(section.provider, quota, label, below, SCALE);
        let primary = SemanticColor::Primary;
        let mut facts: Vec<UiNode> = Vec::new();
        let mut push = |name: &str, value: Option<String>, color| {
            facts.extend(value.map(|value| fact(name, value, color)));
        };
        let pace = facts::pace(quota, self.now_ms);
        push(
            "重置",
            facts::reset_clock(quota, self.now_ms, self.tz_offset_min),
            primary,
        );
        push(
            "週期已過",
            facts::elapsed_pct(quota, self.now_ms).map(|pct| format!("{pct}%")),
            primary,
        );
        push(
            "用量",
            pace.map(|p| p.word().to_string()),
            pace.map_or(primary, facts::Pace::color),
        );
        if let Some((name, share)) = facts::allowance(quota, self.now_ms) {
            push(name, Some(share), primary);
        }
        push("開始", self.started(quota), primary);
        facts.truncate(max_facts);
        let mut children = vec![cell];
        if !facts.is_empty() {
            children.push(vstack(1.0, facts));
        }
        vstack(6.0, children)
    }

    /// 每項額度一欄，由上而下三段：額度、時間進度與快慢、走勢圖；還沒有走勢時是開始與重置的時刻。
    fn solo_columns(
        &self,
        section: &Section<'_>,
        charts: Option<UiNode>,
        width: f32,
    ) -> Vec<UiNode> {
        let quotas = &section.usage.quotas;
        // 6×4 只有一項額度：名稱與數值不要隔著整張卡片，事實分成左右兩半
        let wide = width > LARGE_WIDTH && quotas.len() == 1;
        // 4×4 還沒有走勢圖時空間有餘：多寫平均用量與另一種口徑
        let roomy = width <= LARGE_WIDTH && charts.is_none();
        let halves = |mut left: Vec<UiNode>, at: usize| {
            let right = left.split_off(at.min(left.len()));
            let half = |rows| vstack(3.0, rows).with_flex_share(1.0);
            hstack(2.0 * COLUMN_GAP, vec![half(left), half(right)])
        };
        let across = |build: &dyn Fn(&Quota) -> Vec<UiNode>| {
            let cells: Vec<Vec<UiNode>> = quotas.iter().map(build).collect();
            let empty = cells.iter().all(Vec::is_empty);
            let cells = cells.into_iter().map(|cell| {
                let cell = if cell.is_empty() {
                    vec![UiNode::Spacer]
                } else {
                    cell
                };
                vstack(3.0, cell).with_flex_share(1.0)
            });
            (!empty).then(|| hstack(CELL_GAP + 6.0, cells.collect()))
        };
        let primary = SemanticColor::Primary;
        let figures = across(&|quota| {
            let below = reset_phrase(quota.reset_s, self.now_ms);
            let label = quota.window.label();
            vec![self.cell(section.provider, quota, label, below, Scale::LARGE)]
        });
        let pace = across(&|quota| {
            let Some(elapsed) = facts::elapsed_pct(quota, self.now_ms) else {
                return Vec::new();
            };
            let gray = SemanticColor::Secondary;
            let mut rows = vec![vstack(
                0.0,
                vec![
                    fact("週期已過", format!("{elapsed}%"), primary),
                    Self::bar(elapsed, gray),
                ],
            )];
            let pace = facts::pace(quota, self.now_ms);
            rows.extend(pace.map(|p| fact("用量", p.word().to_string(), p.color())));
            let share = facts::allowance(quota, self.now_ms);
            rows.extend(share.map(|(name, share)| fact(name, share, primary)));
            if roomy {
                let used = facts::average(quota, self.now_ms);
                rows.extend(used.map(|(name, share)| fact(name, share, primary)));
                let used = quota.used_pct.min(100);
                let (name, pct) = match self.mode {
                    MetricMode::Remaining => ("已用", used),
                    MetricMode::Used => ("剩餘", 100 - used),
                };
                rows.push(fact(name, format!("{pct}%"), primary));
            }
            if wide {
                rows = vec![halves(rows, 1)];
            }
            rows
        });
        let times = across(&|quota| {
            let mut rows = Vec::new();
            rows.extend(self.started(quota).map(|at| fact("開始", at, primary)));
            let reset = facts::reset_clock(quota, self.now_ms, self.tz_offset_min);
            rows.extend(reset.map(|at| fact("重置", at, primary)));
            if wide && !rows.is_empty() {
                rows = vec![halves(rows, 1)];
            }
            rows
        });
        [figures, pace, charts.or(times)]
            .into_iter()
            .flatten()
            .collect()
    }

    /// 一項額度的走勢圖：標題寫明是哪一項、涵蓋多久，縱軸固定是 0–100%。
    pub(super) fn trend(
        &self,
        provider: Provider,
        quota: &Quota,
        name: &str,
        icon: bool,
    ) -> Option<UiNode> {
        let trend = self.history.trend(provider.id, quota, self.now_ms)?;
        let shown = |used: &u8| f32::from(self.mode.metric(*used, provider.color).0) / 100.0;
        let chart = UiNode::Sparkline {
            points: trend.used.iter().map(shown).collect(),
            secondary: None,
            auto_scale: false,
            color: provider.color,
        }
        .with_grid_lines(3);
        let secondary = SemanticColor::Secondary;
        let mut title = Vec::new();
        if icon {
            title.push(service_icon(provider, 14.0));
        }
        title.extend([
            text(name, SMALL, 500, secondary, true),
            UiNode::Spacer,
            text(trend.span(), SMALL, 500, secondary, false),
        ]);
        Some(vstack(2.0, vec![hstack(4.0, title), chart]))
    }

    /// 走勢圖：兩個以上的服務各畫最緊的一項並以圖示區分；一個服務畫各項，太多時留最緊的。
    fn trends(&self, sections: &[Section<'_>], max: usize) -> Vec<UiNode> {
        if let [only] = sections {
            let mut quotas: Vec<&Quota> = only.usage.quotas.iter().collect();
            let all = quotas.len() <= max;
            if !all {
                quotas.sort_by_key(|q| std::cmp::Reverse(q.used_pct));
            }
            let charts = quotas.into_iter().filter_map(|quota| {
                let mut name = quota_label(quota);
                if all {
                    name.push_str(self.mode.word_long());
                }
                self.trend(only.provider, quota, &name, false)
            });
            return charts.take(max).collect();
        }
        let charts = sections.iter().filter_map(|section| {
            let quotas = section.usage.quotas.iter().rev();
            let quota = quotas.max_by_key(|q| q.used_pct)?;
            self.trend(section.provider, quota, &quota_label(quota), true)
        });
        charts.take(max).collect()
    }

    /// 走勢圖並排成一列；一張也沒有時為 `None`。
    fn trend_row(&self, sections: &[Section<'_>]) -> Option<UiNode> {
        let charts: Vec<UiNode> = self
            .trends(sections, 2)
            .into_iter()
            .map(|chart| chart.with_flex_share(1.0))
            .collect();
        (!charts.is_empty()).then(|| hstack(CELL_GAP, charts))
    }

    /// 6×4 只有一個服務、兩項額度：一項一列。左半是額度，右半是走勢；還沒有走勢時是用量與時間。
    fn solo_bands(&self, section: &Section<'_>, width: f32) -> Vec<UiNode> {
        let primary = SemanticColor::Primary;
        let mut children = vec![self.head(section, Scale::MEDIUM, width, true, false)];
        for quota in &section.usage.quotas {
            let below = reset_phrase(quota.reset_s, self.now_ms);
            let label = quota.window.label();
            let trend = self.trend(
                section.provider,
                quota,
                &format!("{label}{}", self.mode.word_long()),
                false,
            );
            let elapsed = facts::elapsed_pct(quota, self.now_ms);
            let pace = facts::pace(quota, self.now_ms);
            let pace = pace.map(|p| fact("用量", p.word().to_string(), p.color()));
            let share = facts::allowance(quota, self.now_ms);
            let share = share.map(|(name, share)| fact(name, share, primary));
            let started = self.started(quota).map(|at| fact("開始", at, primary));
            let reset = facts::reset_clock(quota, self.now_ms, self.tz_offset_min)
                .map(|at| fact("重置", at, primary));
            let passed = elapsed.map(|elapsed| {
                let line = fact("週期已過", format!("{elapsed}%"), primary);
                let track = Self::bar(elapsed, SemanticColor::Secondary);
                vstack(0.0, vec![line, track])
            });
            let mut left = vec![self.cell(section.provider, quota, label, below, Scale::LARGE)];
            let right = if let Some(trend) = trend {
                left.extend([reset, pace, share].into_iter().flatten());
                trend
            } else {
                left.extend([started, reset].into_iter().flatten());
                let rows: Vec<UiNode> = [passed, pace, share].into_iter().flatten().collect();
                vstack(4.0, rows)
            };
            children.extend([UiNode::Spacer, UiNode::divider(), UiNode::Spacer]);
            children.push(hstack(
                2.0 * COLUMN_GAP,
                vec![
                    vstack(1.0, left).with_flex_share(1.0),
                    right.with_flex_share(1.0),
                ],
            ));
        }
        children.push(UiNode::Spacer);
        children
    }

    /// 這段時間開始的時刻。
    fn started(&self, quota: &Quota) -> Option<String> {
        facts::elapsed_pct(quota, self.now_ms)?;
        let Window::Seconds(length) = quota.window else {
            return None;
        };
        facts::clock(
            quota.reset_s?.checked_sub(length)?,
            self.now_ms,
            self.tz_offset_min,
        )
    }

    /// 只有一個服務：兩項以內每項一欄寫出全部細節；更多時是額度格子加上對照表。
    fn solo(
        &self,
        section: &Section<'a>,
        width: f32,
        budget: f32,
        clock: bool,
    ) -> (Vec<UiNode>, usize) {
        let quotas = &section.usage.quotas;
        let head = self.head(section, Scale::MEDIUM, width, true, false);
        if quotas.len() <= 2 && quotas.iter().all(|q| q.group.is_empty()) {
            let mut parts = vec![head];
            if !quotas.is_empty() {
                let charts = self.trend_row(std::slice::from_ref(section));
                parts.extend(self.solo_columns(section, charts, width));
            } else if let Some(balance) = section.usage.balance {
                parts.push(vstack(
                    0.0,
                    vec![
                        note(BALANCE_LABEL, FACT),
                        text(balance.text(), 30.0, 700, SemanticColor::Primary, true),
                    ],
                ));
                parts.extend(Self::balance_parts(section.usage, FACT));
            }
            // 名稱與額度屬於同一段，中間不畫分隔線
            let mut rest = parts.split_off(1);
            let first = rest.remove(0);
            parts.extend([UiNode::Spacer, first]);
            for part in rest {
                parts.extend([UiNode::Spacer, UiNode::divider(), UiNode::Spacer, part]);
            }
            return (parts, 0);
        }
        let scales = [Scale::ROOMY, Scale::COZY, Scale::NORMAL];
        let column = scales
            .into_iter()
            .map(|scale| Column::new(std::slice::from_ref(section), false, width, scale))
            .find(|column| column.height() + 5.0 * FACT_ROW <= budget)
            .unwrap_or_else(|| Self::blocks(std::slice::from_ref(section), false, width, budget).0);
        let left = budget - column.height() - SEPARATOR - 20.0;
        let charts = self.trend_row(std::slice::from_ref(section));
        let left = left - charts.as_ref().map_or(0.0, |_| CHART + SEPARATOR);
        let rows = Self::table_rows(left);
        let shares = column.shares();
        let mut parts: Vec<UiNode> = column
            .blocks
            .iter()
            .map(|b| self.block(b, column.scale, shares, true, Spacing::Top, false))
            .collect();
        let wide = width > LARGE_WIDTH;
        let table = self.pace_table(std::slice::from_ref(section), rows, clock, false, wide);
        if table.is_some() && !wide {
            // 對照表沒有「可用」欄：還有空間時另外列出
            let left = left - count(rows.min(quotas.len())) * (FACT_ROW + 3.0) - SEPARATOR;
            parts.extend(table);
            parts.extend(self.allowances(quotas, left));
        } else {
            parts.extend(table);
        }
        parts.extend(charts);
        (separated(parts), column.hidden)
    }

    /// 每項額度平均還能用多少，一項一列；剛開始的時段還看不出來，不列。`left` 的高度放不下
    /// 全部時整段不列。
    fn allowances(&self, quotas: &[Quota], left: f32) -> Option<UiNode> {
        let rows: Vec<UiNode> = quotas
            .iter()
            .filter(|quota| facts::pace(quota, self.now_ms) != Some(facts::Pace::New))
            .filter_map(|quota| {
                let (name, share) = facts::allowance(quota, self.now_ms)?;
                let name = format!("{} {name}", quota_label(quota));
                Some(fact(&name, share, SemanticColor::Primary))
            })
            .collect();
        let fits = !rows.is_empty() && count(rows.len()) * (FACT_ROW + 1.0) <= left;
        fits.then(|| vstack(1.0, rows))
    }

    /// `left` 的高度放得下幾列對照表；少於兩列時不放。
    fn table_rows(left: f32) -> usize {
        let rows = (1..=8).filter(|n| count(*n) * (FACT_ROW + 3.0) <= left);
        rows.max().filter(|n| *n >= 2).unwrap_or(0)
    }

    /// 四個以內的服務區塊：每項倒數都在進度條下方各佔一行。放不下時先收緊區塊之間的距離
    /// （第二個回傳值，見 [`Self::stack_gap`]），額度異常多時才把倒數接在時段後面並收起額度。
    fn blocks(
        sections: &[Section<'a>],
        quiet: bool,
        width: f32,
        budget: f32,
    ) -> (Column<'a>, bool) {
        let whole = [Scale::ROOMY, Scale::COZY, Scale::NORMAL]
            .into_iter()
            .map(|scale| Column::new(sections, quiet, width, scale))
            .find(|column| column.height() <= budget);
        if let Some(column) = whole {
            return (column, false);
        }
        let column = Column::new(sections, quiet, width, Scale::NORMAL);
        let gaps = (sections.len() + usize::from(quiet)).saturating_sub(1);
        if column.height() - count(gaps) * 4.0 * STACK_GAP <= budget {
            return (column, true);
        }
        (column.with_inline_resets().shrink_to(budget), false)
    }

    /// 區塊、分隔線與彈性間隔之間的距離：四個服務的倒數全部寫出時是 0。
    const fn stack_gap(tight: bool) -> f32 {
        if tight { 0.0 } else { STACK_GAP }
    }

    /// 4×4。
    pub fn large(&self, page: &Page, rest: &[usize]) -> UiNode {
        let sections = self.sections(&page.data);
        let quiet = !rest.is_empty();
        let mut tight = false;
        let (mut children, hidden) = match sections.as_slice() {
            [only] if !quiet => self.solo(only, LARGE_WIDTH, LARGE_BUDGET, true),
            [_] | [_, _] => self.large_pair(&sections, page, rest),
            many if many.len() > DETAILED_MAX => (self.large_rows(many, page, rest), 0),
            many => {
                // 三、四個服務：只有各服務的區塊，與使用者指定的版面相同
                let (column, close) = Self::blocks(many, quiet, LARGE_WIDTH, LARGE_BUDGET);
                tight = close;
                let parts = self.column_parts(&column, rest, false);
                (separated(parts), column.hidden)
            }
        };
        children.push(UiNode::Spacer);
        children.push(self.footer(
            self.updated_text(),
            hidden,
            page.others,
            FONT_SECONDARY_MIN_DIP,
        ));
        card(Self::stack_gap(tight), children)
    }

    /// 剩餘最少的一項額度，放在最上方的一行或一段。
    fn top(&self, page: &Page, top: Top) -> Option<UiNode> {
        match self.critical(&page.data)? {
            Critical::Quota(section, quota) if top != Top::None => {
                Some(self.least(&section, quota, top))
            }
            _ => None,
        }
    }

    /// 4×4 兩個服務：各服務的區塊，剩下的高度依序給走勢或對照表、最上方的「剩餘最少」。
    fn large_pair(
        &self,
        sections: &[Section<'a>],
        page: &Page,
        rest: &[usize],
    ) -> (Vec<UiNode>, usize) {
        let quiet = !rest.is_empty();
        let normal = Column::new(sections, quiet, LARGE_WIDTH, Scale::NORMAL);
        let left = LARGE_BUDGET - normal.height();
        let charts = self.trend_row(sections);
        let extra = |left: f32| {
            let left = left - SEPARATOR;
            if let Some(charts) = &charts {
                return (left >= CHART).then(|| charts.clone());
            }
            let rows = Self::table_rows(left - 20.0);
            self.pace_table(sections, rows, true, true, false)
        };
        // 只有一個服務有資料時，下方的區塊就是剩餘最少的一項
        let line = (sections.len() > 1)
            .then(|| self.top(page, Top::Line))
            .flatten();
        if let Some(line) = line
            && let Some(extra) = extra(left - Top::Line.height())
        {
            let mut parts = vec![line];
            parts.extend(self.column_parts(&normal, rest, false));
            parts.push(extra);
            return (separated(parts), 0);
        }
        if let Some(extra) = extra(left) {
            let mut parts = self.column_parts(&normal, rest, false);
            parts.push(extra);
            return (separated(parts), 0);
        }
        let column = Self::fit(sections, quiet, LARGE_WIDTH, LARGE_BUDGET);
        let parts = self.column_parts(&column, rest, false);
        (separated(parts), column.hidden)
    }

    /// 4×4 五個以上的服務：剩餘最少的一項，下方一個服務一列，放得下時再加倒數與重置時間。
    fn large_rows(&self, sections: &[Section<'a>], page: &Page, rest: &[usize]) -> Vec<UiNode> {
        const STRIP_COLUMNS: usize = 3;
        let quiet = !rest.is_empty();
        let resets = self.resets(sections);
        let rows = count(sections.len());
        let main = |notes: bool| {
            let row = Scale::NORMAL.row() + if notes { line(SMALL) } else { 0.0 };
            let (quiet, gaps) = if quiet {
                (ROW, rows)
            } else {
                (0.0, rows - 1.0)
            };
            rows * row + quiet + gaps * SEPARATOR
        };
        // 由資訊最多的開始：先保留倒數，再保留最上方，最後才是重置時間
        let plans = [true, false].into_iter().flat_map(|notes| {
            [Top::Full, Top::Line, Top::None]
                .into_iter()
                .flat_map(move |top| [true, false].map(|strip| (notes, top, strip)))
        });
        let (notes, top, strip) = plans
            .filter(|&(notes, top, strip)| {
                (!notes || top != Top::None) && (!strip || resets.len() >= 2)
            })
            .find(|&(notes, top, strip)| {
                let strip = if strip { STRIP + SEPARATOR } else { 0.0 };
                main(notes) + top.height() + strip <= LARGE_BUDGET
            })
            .unwrap_or((false, Top::None, false));
        let mut parts: Vec<UiNode> = self.top(page, top).into_iter().collect();
        parts.extend(sections.iter().map(|s| self.compact_row(s, notes)));
        if quiet {
            parts.push(self.quiet_row(rest));
        }
        if strip {
            parts.push(self.strip(&resets, STRIP_COLUMNS));
        }
        separated(parts)
    }

    /// 6×4。
    pub fn xlarge(&self, page: &Page, rest: &[usize]) -> UiNode {
        const WIDTH: f32 = 512.0 - 2.0 * PADDING;
        const HEIGHT: f32 = 336.0 - 2.0 * PADDING;
        const HALF: f32 = (WIDTH - 2.0 * COLUMN_GAP) / 2.0;
        const MAIN: f32 = WIDTH - RAIL - 2.0 * COLUMN_GAP - 1.0;
        const BUDGET: f32 = HEIGHT - ROW - CARD_GAP_TIGHT_DIP;
        let sections = self.sections(&page.data);
        let quiet = !rest.is_empty();
        let resets = self.resets(&sections);
        let footer = |hidden| {
            self.footer(
                self.updated_text(),
                hidden,
                page.others,
                FONT_SECONDARY_MIN_DIP,
            )
        };
        if sections.len() > DETAILED_MAX {
            // 依序嘗試：最緊的一項與重置時間都寫、只寫一個、都不寫
            let critical = match self.critical(&page.data) {
                Some(Critical::Quota(section, quota)) => Some((section, quota)),
                _ => None,
            };
            let found = [(true, true), (true, false), (false, true)]
                .into_iter()
                .filter(|&(line, strip)| {
                    (!line || critical.is_some()) && (!strip || resets.len() >= 2)
                })
                .find_map(|(line, strip)| {
                    let top = if line { Top::Line.height() } else { 0.0 };
                    let bottom = if strip { STRIP + SEPARATOR } else { 0.0 };
                    let grid = Grid::whole(&sections, quiet, HALF, BUDGET - top - bottom)?;
                    Some((grid, line, strip))
                });
            let (grid, line, strip) = found.unwrap_or_else(|| {
                let grid = Grid::fit(&sections, quiet, HALF, BUDGET);
                (grid, false, false)
            });
            let hidden = grid.left.hidden + grid.right.hidden;
            let divided = || [UiNode::Spacer, UiNode::divider(), UiNode::Spacer];
            let mut children = Vec::new();
            if let Some((section, quota)) = critical.filter(|_| line) {
                children.push(self.least(&section, quota, Top::Line));
                children.extend(divided());
            }
            children.extend(self.grid(&grid, rest));
            if strip {
                children.extend(divided());
                children.push(self.strip(&resets, 4));
            }
            children.extend([UiNode::Spacer, footer(hidden)]);
            return card(STACK_GAP, children);
        }
        if let ([only], false) = (sections.as_slice(), quiet) {
            // 只有一個服務：沒有「剩餘最少」與時間表，同一個數值不寫兩次
            let bands = only.usage.quotas.len() == 2
                && only.usage.quotas.iter().all(|q| q.group.is_empty());
            let (body, hidden) = if bands {
                (self.solo_bands(only, WIDTH), 0)
            } else {
                let (mut parts, hidden) = self.solo(only, WIDTH, BUDGET, true);
                parts.push(UiNode::Spacer);
                (parts, hidden)
            };
            let body = vstack(STACK_GAP, body);
            return card(CARD_GAP_TIGHT_DIP, vec![body, footer(hidden)]);
        }
        // 沒有頁尾上方的間距時多 4 DIP：四個服務的倒數才全部放得下
        let (mut main, hidden, tight) = {
            let budget = BUDGET + CARD_GAP_TIGHT_DIP;
            let (mut column, tight) = Self::blocks(&sections, quiet, MAIN, budget);
            let table =
                |column: &Column<'_>| Self::table_rows(BUDGET - column.height() - SEPARATOR - 20.0);
            // 間距收小一點就放得下對照表時，以對照表優先
            let normal = Column::new(&sections, quiet, MAIN, Scale::NORMAL);
            if table(&column) == 0 && table(&normal) > 0 {
                column = normal;
            }
            let mut parts = self.column_parts(&column, rest, false);
            let rows = table(&column);
            parts.extend(self.pace_table(&sections, rows, false, true, false));
            (separated(parts), column.hidden, tight)
        };
        main.push(UiNode::Spacer);
        let critical = self.critical(&page.data);
        let columns = hstack(
            COLUMN_GAP,
            vec![
                vstack(Self::stack_gap(tight), main).with_flex_share(1.0),
                UiNode::v_divider(),
                self.rail(critical.as_ref(), &resets, BUDGET),
            ],
        );
        card(0.0, vec![columns, footer(hidden)])
    }
}
