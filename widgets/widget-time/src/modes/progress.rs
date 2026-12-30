//! 時間進度模式：今天、本週、本月、今年各自過了多少。
//!
//! 只在畫面上的整數百分比或剩餘時間改變時才重繪。

mod dots;
mod large;

use deskkit_sdk::time::{LocalDateTime, config_pairs, days_in_month, is_leap_year};
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_SLIM_DIP, ConfigMemory, FONT_BODY_MIN_DIP,
    FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize,
};

use crate::shared::{
    Env, caption, card, card_row, centered_caption, centered_row, hstack, is_on, middle_column,
    slim_card, subtitle, text, title, vstack,
};

const DAY_SECS: u64 = 86_400;

/// 可被卡片動作改變的設定鍵（見 [`ConfigMemory`]）。
const ACTION_MIRRORED_KEYS: &[&str] = &["progress_display_style"];

/// 時間範圍。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Day,
    Week,
    Month,
    /// 只出現在 4×4 與 6×4
    Quarter,
    Year,
}

const ALL_SCOPES: [Scope; 4] = [Scope::Day, Scope::Week, Scope::Month, Scope::Year];

/// 大尺寸列出的範圍。
const LARGE_SCOPES: [Scope; 5] = [
    Scope::Day,
    Scope::Week,
    Scope::Month,
    Scope::Quarter,
    Scope::Year,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Bars,
    Rings,
    /// 一天一點的一年
    YearDots,
}

/// 單一時間範圍目前的進度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScopeProgress {
    elapsed_secs: u64,
    total_secs: u64,
}

impl ScopeProgress {
    fn ratio(self) -> f32 {
        if self.total_secs == 0 {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let ratio = (self.elapsed_secs as f64 / self.total_secs as f64) as f32;
        ratio.clamp(0.0, 1.0)
    }

    /// 四捨五入的整數百分比；0% 與 100% 只出現在範圍的確切起點與終點。
    fn percent(self) -> u64 {
        if self.total_secs == 0 || self.elapsed_secs == 0 {
            return 0;
        }
        if self.elapsed_secs >= self.total_secs {
            return 100;
        }
        let rounded = (self.elapsed_secs * 200 + self.total_secs) / (self.total_secs * 2);
        rounded.clamp(1, 99)
    }

    const fn remaining_secs(self) -> u64 {
        self.total_secs.saturating_sub(self.elapsed_secs)
    }
}

impl Scope {
    const fn label(self) -> &'static str {
        match self {
            Self::Day => "今天",
            Self::Week => "本週",
            Self::Month => "本月",
            Self::Quarter => "本季",
            Self::Year => "今年",
        }
    }

    fn progress(self, now: &LocalDateTime, week_starts_monday: bool) -> ScopeProgress {
        let (days_before, total_days) = match self {
            Self::Day => (0, 1),
            Self::Week => {
                let index = if week_starts_monday {
                    now.weekday
                } else {
                    (now.weekday + 1) % 7
                };
                (u64::from(index), 7)
            }
            Self::Month => (
                u64::from(now.day.saturating_sub(1)),
                u64::from(days_in_month(now.year, now.month)),
            ),
            Self::Quarter => {
                let first = (now.month.saturating_sub(1)) / 3 * 3 + 1;
                let days = |months: std::ops::Range<u32>| -> u64 {
                    months
                        .map(|month| u64::from(days_in_month(now.year, month)))
                        .sum()
                };
                (
                    days(first..now.month) + u64::from(now.day.saturating_sub(1)),
                    days(first..first + 3),
                )
            }
            Self::Year => (
                u64::from(now.day_of_year().saturating_sub(1)),
                if is_leap_year(now.year) { 366 } else { 365 },
            ),
        };
        ScopeProgress {
            elapsed_secs: days_before * DAY_SECS + u64::from(now.seconds_of_day()),
            total_secs: total_days * DAY_SECS,
        }
    }

    /// 剩餘時間：今天以小時計，其餘以天計；最後一天改用小時，最後一小時改用分鐘。
    ///
    /// 天數與倒數日同一規則：今天到範圍結束日（下一個起點）的日期差，不足一天算一天。
    /// 12 月 10 日不論幾點，今年都「還剩 22 天」，與倒數元旦的「22 天後」一致。
    fn remaining(self, progress: ScopeProgress) -> (u64, &'static str) {
        let secs = progress.remaining_secs();
        if self != Self::Day && secs >= DAY_SECS {
            (secs.div_ceil(DAY_SECS), "天")
        } else if secs >= 3_600 {
            (secs / 3_600, "小時")
        } else {
            ((secs / 60).max(1), "分鐘")
        }
    }

    /// 窄欄用：`剩 7 天`。
    fn short_remaining(self, progress: ScopeProgress) -> String {
        let (amount, unit) = self.remaining(progress);
        format!("剩 {amount} {unit}")
    }

    fn remaining_text(self, progress: ScopeProgress) -> String {
        let (amount, unit) = self.remaining(progress);
        format!("還剩 {amount} {unit}")
    }
}

/// 畫面上會變動的數字：每個範圍的百分比與剩餘時間。
type Signature = [(u64, (u64, &'static str)); 5];

/// 時間進度模式的狀態。
#[derive(Debug)]
pub(crate) struct Progress {
    memory: ConfigMemory,
    style: Style,
    focus: Scope,
    week_starts_monday: bool,
    last_signature: Option<Signature>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            memory: ConfigMemory::default(),
            style: Style::Bars,
            focus: Scope::Year,
            week_starts_monday: false,
            last_signature: None,
        }
    }
}

impl Progress {
    pub(crate) fn configure(&mut self, config: &str) {
        let config = self.memory.changed_only(config, ACTION_MIRRORED_KEYS);
        for (key, value) in config_pairs(&config) {
            match key {
                "progress_display_style" => {
                    self.style = match value {
                        "rings" => Style::Rings,
                        "year_dots" => Style::YearDots,
                        _ => Style::Bars,
                    };
                }
                "focus_scope" => {
                    self.focus = match value {
                        "day" => Scope::Day,
                        "week" => Scope::Week,
                        "month" => Scope::Month,
                        _ => Scope::Year,
                    };
                }
                "start_monday" => self.week_starts_monday = is_on(value),
                _ => {}
            }
        }
        self.last_signature = None;
    }

    pub(crate) const fn cycle_style(&mut self) -> bool {
        self.style = match self.style {
            Style::Bars => Style::Rings,
            Style::Rings => Style::YearDots,
            Style::YearDots => Style::Bars,
        };
        true
    }

    pub(crate) fn wakeup(&mut self, env: Env) -> bool {
        let now = LocalDateTime::from_unix_ms(env.now_ms, env.offset_minutes);
        let signature = Some(LARGE_SCOPES.map(|scope| {
            let progress = self.of(scope, &now);
            (progress.percent(), scope.remaining(progress))
        }));
        let changed = self.last_signature != signature;
        self.last_signature = signature;
        changed
    }

    fn of(&self, scope: Scope, now: &LocalDateTime) -> ScopeProgress {
        scope.progress(now, self.week_starts_monday)
    }

    pub(crate) fn render(&self, size: WidgetSize, env: Env) -> UiNode {
        let now = LocalDateTime::from_unix_ms(env.now_ms, env.offset_minutes);
        match (size, self.style) {
            (_, Style::YearDots) => self.year_dots(size, &now),
            (WidgetSize::Small2x2, _) => self.render_small(&now),
            (WidgetSize::Narrow1x2, _) => self.render_narrow(&now),
            (WidgetSize::Short2x1, _) => self.render_short(&now),
            (WidgetSize::Tall2x4, Style::Bars) => self.render_tall_bars(&now),
            (WidgetSize::Tall2x4, Style::Rings) => self.render_tall_rings(&now),
            (WidgetSize::Medium4x2, Style::Bars) => self.render_medium_bars(&now),
            (WidgetSize::Medium4x2, Style::Rings) => self.render_medium_rings(&now),
            (WidgetSize::Large4x4, Style::Bars) => self.bars_large(&now),
            (WidgetSize::Large4x4, Style::Rings) => self.rings_large(&now),
            (WidgetSize::XLarge6x4, Style::Bars) => self.bars_wide(&now),
            (WidgetSize::XLarge6x4, Style::Rings) => self.rings_wide(&now),
        }
    }

    fn number(progress: ScopeProgress, size: f32) -> UiNode {
        text(
            format!("{}%", progress.percent()),
            size,
            500,
            SemanticColor::Primary,
        )
    }

    /// 主要範圍的粗條：不帶標籤，上方配大數字。
    fn focus_bar(progress: ScopeProgress) -> UiNode {
        UiNode::ProgressBar {
            label: String::new(),
            ratio: progress.ratio(),
            value_text: String::new(),
            color: SemanticColor::Accent,
        }
    }

    /// 其餘範圍的細條：帶標籤與百分比。
    fn secondary_bar(scope: Scope, progress: ScopeProgress) -> UiNode {
        UiNode::ProgressBar {
            label: scope.label().to_string(),
            ratio: progress.ratio(),
            value_text: format!("{}%", progress.percent()),
            color: SemanticColor::Accent,
        }
    }

    fn ring(label: &str, progress: ScopeProgress) -> UiNode {
        UiNode::RingGauge {
            label: label.to_string(),
            ratio: progress.ratio(),
            value_text: format!("{}%", progress.percent()),
            color: SemanticColor::Accent,
        }
    }

    /// 四個範圍並排，各有剩餘時間；整組在卡片高度的中央。
    fn render_medium_rings(&self, now: &LocalDateTime) -> UiNode {
        let rings = ALL_SCOPES.map(|scope| Self::labelled_ring(scope, self.of(scope, now)));
        card(
            0.0,
            vec![UiNode::Spacer, hstack(12.0, rings.into()), UiNode::Spacer],
        )
    }

    fn others(&self) -> impl Iterator<Item = Scope> + '_ {
        ALL_SCOPES.into_iter().filter(|&scope| scope != self.focus)
    }

    /// 直條：主要範圍與另一個範圍上下兩塊。
    fn render_narrow(&self, now: &LocalDateTime) -> UiNode {
        let second = if self.focus == Scope::Day {
            Scope::Year
        } else {
            Scope::Day
        };
        let block = |scope: Scope| {
            let progress = self.of(scope, now);
            vstack(
                0.0,
                match self.style {
                    Style::Rings => {
                        vec![
                            centered_row(0.0, vec![Self::slim_ring(progress).with_width(48.0)]),
                            centered_caption(scope.label()),
                        ]
                    }
                    Style::Bars | Style::YearDots => vec![
                        caption(scope.label()),
                        Self::number(progress, 20.0),
                        Self::focus_bar(progress),
                    ],
                },
            )
        };
        slim_card(0.0, vec![block(self.focus), UiNode::Spacer, block(second)])
    }

    /// 橫條：主要範圍的名稱、百分比與進度。
    fn render_short(&self, now: &LocalDateTime) -> UiNode {
        let progress = self.of(self.focus, now);
        let label = text(
            self.focus.label(),
            FONT_BODY_MIN_DIP,
            600,
            SemanticColor::Primary,
        );
        match self.style {
            Style::Rings => UiNode::HStack {
                gap: 12.0,
                padding: CARD_PADDING_SLIM_DIP,
                children: vec![
                    Self::slim_ring(progress),
                    middle_column(
                        0.0,
                        vec![label, caption(self.focus.remaining_text(progress))],
                    )
                    .with_flex_share(1.0),
                ],
            },
            Style::Bars | Style::YearDots => slim_card(
                2.0,
                vec![
                    hstack(
                        6.0,
                        vec![label, UiNode::Spacer, Self::number(progress, 22.0)],
                    ),
                    Self::focus_bar(progress),
                ],
            ),
        }
    }

    /// 52 DIP 的小圓環，百分比在中央。
    fn slim_ring(progress: ScopeProgress) -> UiNode {
        Self::ring("", progress)
            .with_value_font_size(14.0)
            .with_width(52.0)
    }

    /// 高型長條：主要範圍在上，其餘三個範圍各一條。
    fn render_tall_bars(&self, now: &LocalDateTime) -> UiNode {
        let progress = self.of(self.focus, now);
        let mut children = vec![vstack(
            0.0,
            vec![
                title(self.focus.label()),
                Self::number(progress, 44.0),
                subtitle(self.focus.remaining_text(progress)),
                Self::focus_bar(progress),
            ],
        )];
        for scope in self.others() {
            let progress = self.of(scope, now);
            children.push(UiNode::Spacer);
            children.push(vstack(
                2.0,
                vec![
                    Self::secondary_bar(scope, progress),
                    caption(scope.remaining_text(progress)),
                ],
            ));
        }
        card(0.0, children)
    }

    /// 高型圓環：四個範圍各一列，左為圓環，右為名稱與剩餘時間。
    fn render_tall_rings(&self, now: &LocalDateTime) -> UiNode {
        let mut children = vec![title("時間進度")];
        for scope in ALL_SCOPES {
            let progress = self.of(scope, now);
            let (amount, unit) = scope.remaining(progress);
            children.push(hstack(
                10.0,
                vec![
                    Self::slim_ring(progress),
                    vstack(
                        0.0,
                        vec![
                            text(
                                scope.label(),
                                FONT_BODY_MIN_DIP,
                                600,
                                SemanticColor::Primary,
                            ),
                            // 「還剩 13 小時」放不進右欄
                            text(
                                format!("剩 {amount} {unit}"),
                                FONT_SECONDARY_MIN_DIP,
                                500,
                                SemanticColor::Secondary,
                            ),
                        ],
                    ),
                ],
            ));
        }
        card(CARD_GAP_COMPACT_DIP, children)
    }

    fn render_small(&self, now: &LocalDateTime) -> UiNode {
        let progress = self.of(self.focus, now);
        let remaining = self.focus.remaining_text(progress);
        card(
            4.0,
            match self.style {
                Style::Rings => vec![
                    title(self.focus.label()),
                    Self::ring("", progress),
                    caption(format!("[center]{remaining}")),
                ],
                Style::Bars | Style::YearDots => vec![
                    title(self.focus.label()),
                    Self::number(progress, 40.0),
                    subtitle(remaining),
                    UiNode::Spacer,
                    Self::focus_bar(progress),
                ],
            },
        )
    }

    fn render_medium_bars(&self, now: &LocalDateTime) -> UiNode {
        let progress = self.of(self.focus, now);
        let left = vstack(
            2.0,
            vec![
                title(self.focus.label()),
                Self::number(progress, 40.0),
                subtitle(self.focus.remaining_text(progress)),
                UiNode::Spacer,
                Self::focus_bar(progress),
            ],
        );
        // 右欄三列上下撐滿。帶標籤細條的條底距列底 3 DIP、左欄粗條 4 DIP：欄底墊 1 DIP 對齊
        let mut right = Vec::with_capacity(6);
        for scope in self.others() {
            if !right.is_empty() {
                right.push(UiNode::Spacer);
            }
            right.push(Self::secondary_bar(scope, self.of(scope, now)));
        }
        right.push(UiNode::HStack {
            gap: 0.0,
            padding: 0.5,
            children: Vec::new(),
        });
        card_row(
            20.0,
            vec![
                left.with_flex_share(1.0),
                vstack(0.0, right).with_flex_share(1.0),
            ],
        )
    }
}

fn date_text(now: &LocalDateTime) -> String {
    format!("{} 月 {} 日", now.month, now.day)
}

fn header(now: &LocalDateTime) -> UiNode {
    hstack(
        CARD_GAP_COMPACT_DIP,
        vec![title("時間進度"), UiNode::Spacer, caption(date_text(now))],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::visible_texts;

    /// 2026-12-10（週四）18:00 台北時間。
    const NOW_MS: u64 = (20_797 * 86_400 + 10 * 3_600) * 1_000;

    fn env(now_ms: u64) -> Env {
        Env {
            now_ms,
            offset_minutes: 480,
        }
    }

    fn widget(config: &str) -> Progress {
        let mut w = Progress::default();
        w.configure(config);
        assert!(w.wakeup(env(NOW_MS)));
        w
    }

    fn now(now_ms: u64) -> LocalDateTime {
        LocalDateTime::from_unix_ms(now_ms, 480)
    }

    #[test]
    fn computes_each_scope_from_local_time() {
        let w = widget("");
        let at = now(NOW_MS);
        assert_eq!(
            ALL_SCOPES.map(|s| w.of(s, &at).percent()),
            // 今天 18/24；週日起算 4.75/7；9.75/31；343.75/365
            [75, 68, 31, 94]
        );
        let monday_first = widget("start_monday = true");
        assert_eq!(monday_first.of(Scope::Week, &at).percent(), 54);
        // 週日 00:00 是「本週 0%」；週一起算時已過 6/7
        let sunday = now(NOW_MS + (2 * 86_400 + 6 * 3_600) * 1_000);
        assert_eq!(w.of(Scope::Week, &sunday).percent(), 0);
        assert_eq!(monday_first.of(Scope::Week, &sunday).percent(), 86);
    }

    #[test]
    fn percent_rounds_but_never_shows_the_end_points_early() {
        let p = |elapsed_secs: u64, total_secs: u64| {
            ScopeProgress {
                elapsed_secs,
                total_secs,
            }
            .percent()
        };
        assert_eq!((p(2, 3), p(505, 1_000), p(314, 1_000)), (67, 51, 31));
        assert_eq!((p(996, 1_000), p(1_000, 1_000)), (99, 100));
        assert_eq!((p(3, 1_000), p(0, 1_000), p(5, 0)), (1, 0, 0));
    }

    #[test]
    fn describes_remaining_time_in_natural_units() {
        let w = widget("");
        let at = now(NOW_MS);
        assert_eq!(
            ALL_SCOPES.map(|s| s.remaining_text(w.of(s, &at))),
            ["還剩 6 小時", "還剩 3 天", "還剩 22 天", "還剩 22 天"]
        );
        let last = ScopeProgress {
            elapsed_secs: 365 * DAY_SECS - 90,
            total_secs: 365 * DAY_SECS,
        };
        assert_eq!(Scope::Year.remaining_text(last), "還剩 1 分鐘");
    }

    #[test]
    fn every_size_and_style_shows_the_focus_and_the_other_scopes() {
        for style in ["bars", "rings"] {
            let w = widget(&format!(
                "progress_display_style = {style}\nfocus_scope = month"
            ));
            let small = visible_texts(&w.render(WidgetSize::Small2x2, env(NOW_MS)));
            assert_eq!(small[0], "本月");
            assert_eq!(small[1], "31%");
            assert!(small[2].ends_with("還剩 22 天"));
            let narrow = visible_texts(&w.render(WidgetSize::Narrow1x2, env(NOW_MS))).join("|");
            let short = visible_texts(&w.render(WidgetSize::Short2x1, env(NOW_MS))).join("|");
            for expected in ["本月", "31%"] {
                assert!(narrow.contains(expected) && short.contains(expected));
            }
            assert!(narrow.contains("75%"), "另一塊是今天：{narrow}");
            for size in [
                WidgetSize::Tall2x4,
                WidgetSize::Medium4x2,
                WidgetSize::Large4x4,
                WidgetSize::XLarge6x4,
            ] {
                let all = visible_texts(&w.render(size, env(NOW_MS))).join("|");
                for expected in ["今天", "75%", "本週", "68%", "本月", "31%", "今年", "94%"]
                {
                    assert!(all.contains(expected), "{style} {size:?}: {all}");
                }
                if style == "rings" {
                    for expected in ["剩 6 小時", "剩 3 天", "剩 22 天"] {
                        assert!(all.contains(expected), "{size:?}: {all}");
                    }
                }
            }
        }
    }

    /// 百分比是已過的部分，和「還剩」寫在一起時要說明，才不會讀成還剩 75%。
    #[test]
    fn a_percentage_next_to_the_time_left_says_it_is_elapsed() {
        let w = widget("progress_display_style = bars\nfocus_scope = month");
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let all = visible_texts(&w.render(size, env(NOW_MS))).join("|");
            assert!(all.contains("已過 75% · 還剩 6 小時"), "{size:?}: {all}");
        }
    }

    #[test]
    fn redraws_only_when_a_visible_number_changes() {
        let mut w = widget("");
        // 18:00 過後一分鐘，「還剩 6 小時」變成「還剩 5 小時」
        assert!(w.wakeup(env(NOW_MS + 60_000)));
        assert!(!w.wakeup(env(NOW_MS + 120_000)));
        assert!(w.wakeup(env(NOW_MS + 15 * 60_000)));
        w.configure("progress_display_style = rings");
        assert!(w.wakeup(env(NOW_MS + 15 * 60_000 + 1_000)));
    }
}
