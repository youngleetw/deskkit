//! 官方內建小工具：時間進度（今天、本週、本月、今年各自過了多少）。
//!
//! 只在畫面上的整數百分比或剩餘時間改變時才重繪（一天之內約百餘次），其餘時間零成本。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::time::{LocalDateTime, config_pairs, days_in_month, is_leap_year, parse_host_tz};
use deskkit_sdk::{FrameContext, SemanticColor, UiNode, Widget, WidgetSize};

const DAY_SECS: u64 = 86_400;

/// 時間範圍。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Day,
    Week,
    Month,
    Year,
}

const ALL_SCOPES: [Scope; 4] = [Scope::Day, Scope::Week, Scope::Month, Scope::Year];

/// 呈現風格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProgressStyle {
    Bars,
    Rings,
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

    /// 無條件捨去的整數百分比：未真正結束前不顯示 100%。
    fn percent(self) -> u64 {
        (self.elapsed_secs * 100)
            .checked_div(self.total_secs)
            .unwrap_or(0)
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
            Self::Year => "今年",
        }
    }

    fn progress(self, now: &LocalDateTime, week_starts_monday: bool) -> ScopeProgress {
        let secs_today = u64::from(now.seconds_of_day());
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
            Self::Year => (
                u64::from(now.day_of_year().saturating_sub(1)),
                if is_leap_year(now.year) { 366 } else { 365 },
            ),
        };
        ScopeProgress {
            elapsed_secs: days_before * DAY_SECS + secs_today,
            total_secs: total_days * DAY_SECS,
        }
    }

    /// 剩餘時間的口語說明：今天以小時計，其餘以天計（不足一個單位時改用下一級單位）。
    fn remaining_text(self, progress: ScopeProgress) -> String {
        let secs = progress.remaining_secs();
        if self == Self::Day || secs < DAY_SECS {
            let hours = secs / 3_600;
            if hours == 0 {
                format!("還有 {} 分鐘", (secs / 60).max(1))
            } else {
                format!("還有 {hours} 小時")
            }
        } else {
            format!("還有 {} 天", secs / DAY_SECS)
        }
    }
}

/// 時間進度小工具實例狀態。
#[derive(Debug)]
pub struct TimeProgressWidget {
    style: ProgressStyle,
    focus: Scope,
    week_starts_monday: bool,
    local_offset_minutes: i32,
    last_timestamp_ms: u64,
    last_signature: Option<[(u64, u64); 4]>,
}

impl Default for TimeProgressWidget {
    fn default() -> Self {
        Self {
            style: ProgressStyle::Bars,
            focus: Scope::Year,
            week_starts_monday: true,
            local_offset_minutes: 8 * 60,
            last_timestamp_ms: 0,
            last_signature: None,
        }
    }
}

impl TimeProgressWidget {
    fn apply_config(&mut self, config: &str) {
        if let Some(offset) = parse_host_tz(config) {
            self.local_offset_minutes = offset;
        }
        for (key, value) in config_pairs(config) {
            match key {
                "display_style" => {
                    self.style = if value == "rings" {
                        ProgressStyle::Rings
                    } else {
                        ProgressStyle::Bars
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
                "start_monday" => self.week_starts_monday = value != "false",
                _ => {}
            }
        }
        self.last_signature = None;
    }

    fn now(&self, ctx_timestamp_ms: u64) -> LocalDateTime {
        let ts = if self.last_timestamp_ms == 0 {
            ctx_timestamp_ms
        } else {
            self.last_timestamp_ms
        };
        LocalDateTime::from_unix_ms(ts, self.local_offset_minutes)
    }

    fn progress_of(&self, scope: Scope, now: &LocalDateTime) -> ScopeProgress {
        scope.progress(now, self.week_starts_monday)
    }

    /// 畫面上所有會變動的數字（各範圍的整數百分比與剩餘時間的顯示單位數）。
    fn signature(&self, now: &LocalDateTime) -> [(u64, u64); 4] {
        ALL_SCOPES.map(|scope| {
            let progress = self.progress_of(scope, now);
            let remaining = progress.remaining_secs();
            let shown_remaining = if scope == Scope::Day || remaining < DAY_SECS {
                if remaining < 3_600 {
                    remaining / 60
                } else {
                    // 以大數區隔「小時」與「分鐘」兩種單位，避免數值相同時誤判為未變
                    1_000 + remaining / 3_600
                }
            } else {
                10_000 + remaining / DAY_SECS
            };
            (progress.percent(), shown_remaining)
        })
    }

    fn title(text: &str) -> UiNode {
        UiNode::Text {
            content: text.to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    fn focus_number(progress: ScopeProgress, size: f32) -> UiNode {
        UiNode::Text {
            content: format!("{}%", progress.percent()),
            size,
            weight: 500,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 主要範圍的進度條：不帶標籤的粗條（8 DIP），上方配大數字。
    fn focus_bar(scope: Scope, progress: ScopeProgress) -> UiNode {
        Self::bar(scope, progress, false)
    }

    /// 其餘範圍的進度條：帶標籤與數值的細條（6 DIP）。
    ///
    /// 與主要範圍同為強調色（灰色填充看起來像停用狀態）；層級只靠粗細與字級區分。
    fn secondary_bar(scope: Scope, progress: ScopeProgress) -> UiNode {
        Self::bar(scope, progress, true)
    }

    fn bar(scope: Scope, progress: ScopeProgress, labeled: bool) -> UiNode {
        UiNode::ProgressBar {
            label: if labeled {
                scope.label().to_string()
            } else {
                String::new()
            },
            ratio: progress.ratio(),
            value_text: if labeled {
                format!("{}%", progress.percent())
            } else {
                String::new()
            },
            color: SemanticColor::Accent,
        }
    }

    fn ring(scope: Scope, progress: ScopeProgress, labeled: bool) -> UiNode {
        UiNode::RingGauge {
            label: if labeled {
                scope.label().to_string()
            } else {
                String::new()
            },
            ratio: progress.ratio(),
            value_text: format!("{}%", progress.percent()),
            color: SemanticColor::Accent,
        }
    }

    fn render_small(&self, now: &LocalDateTime) -> UiNode {
        let progress = self.progress_of(self.focus, now);
        let children = match self.style {
            ProgressStyle::Rings => vec![
                Self::title(self.focus.label()),
                Self::ring(self.focus, progress, false),
                UiNode::caption(
                    format!("[center]{}", self.focus.remaining_text(progress)),
                    11.0,
                    true,
                ),
            ],
            ProgressStyle::Bars => vec![
                Self::title(self.focus.label()),
                Self::focus_number(progress, 40.0),
                UiNode::caption(self.focus.remaining_text(progress), 11.0, true),
                UiNode::Spacer,
                Self::focus_bar(self.focus, progress),
            ],
        };
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children,
        }
    }

    fn render_medium(&self, now: &LocalDateTime) -> UiNode {
        if self.style == ProgressStyle::Rings {
            return UiNode::HStack {
                gap: 12.0,
                padding: 16.0,
                children: ALL_SCOPES
                    .iter()
                    .map(|&scope| Self::ring(scope, self.progress_of(scope, now), true))
                    .collect(),
            };
        }
        let progress = self.progress_of(self.focus, now);
        let left = UiNode::VStack {
            gap: 2.0,
            padding: 0.0,
            children: vec![
                Self::title(self.focus.label()),
                Self::focus_number(progress, 44.0),
                UiNode::caption(self.focus.remaining_text(progress), 11.0, true),
                // 主要範圍的粗進度條貼在左欄底部，與右欄三條同色細條以粗細形成主從
                UiNode::Spacer,
                Self::focus_bar(self.focus, progress),
            ],
        };
        let right = UiNode::VStack {
            gap: 8.0,
            padding: 0.0,
            children: ALL_SCOPES
                .iter()
                .filter(|&&scope| scope != self.focus)
                .map(|&scope| Self::secondary_bar(scope, self.progress_of(scope, now)))
                .collect(),
        };
        UiNode::HStack {
            gap: 16.0,
            padding: 16.0,
            children: vec![left, right],
        }
    }

    fn render_large(&self, now: &LocalDateTime) -> UiNode {
        let progress = self.progress_of(self.focus, now);
        let header = UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                Self::title("時間進度"),
                // 與時鐘小工具一致的日期寫法（年份已由「今年」進度表達）
                UiNode::caption(format!("{} 月 {} 日", now.month, now.day), 11.0, true),
            ],
        };
        let mut children = vec![header];
        match self.style {
            ProgressStyle::Rings => {
                // 兩列各兩個圓環：每列等分高度，四個圓環大小一致
                for pair in ALL_SCOPES.chunks(2) {
                    children.push(UiNode::HStack {
                        gap: 12.0,
                        padding: 0.0,
                        children: pair
                            .iter()
                            .map(|&scope| Self::ring(scope, self.progress_of(scope, now), true))
                            .collect(),
                    });
                }
            }
            ProgressStyle::Bars => {
                children.push(Self::focus_number(progress, 52.0));
                children.push(UiNode::caption(
                    format!(
                        "{}已過 · {}",
                        self.focus.label(),
                        self.focus.remaining_text(progress)
                    ),
                    12.0,
                    true,
                ));
                children.push(Self::focus_bar(self.focus, progress));
                // 主要範圍已由上方大字呈現，下方只列其餘三個範圍；
                // 四條進度條之間各夾一個彈性間隔，等距排滿到卡片底部
                for &scope in ALL_SCOPES.iter().filter(|&&scope| scope != self.focus) {
                    children.push(UiNode::Spacer);
                    children.push(Self::secondary_bar(scope, self.progress_of(scope, now)));
                }
            }
        }
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children,
        }
    }
}

impl Widget for TimeProgressWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.time-progress"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        // 畫面最快每分鐘才變一次：預約下一個整分，在那之前宿主不必再喚醒
        let _ = deskkit_sdk::host_request_wakeup((timestamp_ms / 60_000 + 1) * 60_000);
        self.last_timestamp_ms = timestamp_ms;
        let now = LocalDateTime::from_unix_ms(timestamp_ms, self.local_offset_minutes);
        let signature = self.signature(&now);
        if self.last_signature == Some(signature) {
            return false;
        }
        self.last_signature = Some(signature);
        true
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let now = self.now(ctx.timestamp_ms);
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(&now),
            WidgetSize::Medium4x2 => self.render_medium(&now),
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => self.render_large(&now),
        }
    }
}

deskkit_sdk::export_widget!(TimeProgressWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, ThemeMode};

    use super::*;

    /// 2026-12-10（週四）18:00 台北時間。
    const NOW_MS: u64 = (20_797 * 86_400 + 10 * 3_600) * 1_000;

    fn widget(config: &str) -> TimeProgressWidget {
        let mut w = TimeProgressWidget::default();
        assert!(
            w.on_init(&format!("{config}\nhost_tz_offset_min=480"))
                .is_ok()
        );
        assert!(w.on_wakeup(NOW_MS));
        w
    }

    fn labels(w: &TimeProgressWidget, size: WidgetSize) -> Vec<String> {
        w.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Text { content, .. } => Some(content),
                FlatNodeKind::RingGauge {
                    label, value_text, ..
                }
                | FlatNodeKind::ProgressBar {
                    label, value_text, ..
                } if !value_text.is_empty() => Some(format!("{label} {value_text}")),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn computes_each_scope_from_local_time() {
        let w = widget("");
        let now = w.now(0);
        // 今天 18:00 = 75%；週四 18:00 = (3 + 0.75) / 7 = 53%；12/10 = (9 + 0.75) / 31 = 31%
        assert_eq!(w.progress_of(Scope::Day, &now).percent(), 75);
        assert_eq!(w.progress_of(Scope::Week, &now).percent(), 53);
        assert_eq!(w.progress_of(Scope::Month, &now).percent(), 31);
        // 第 344 天 18:00 = (343 + 0.75) / 365 = 94%
        assert_eq!(w.progress_of(Scope::Year, &now).percent(), 94);
        // 週日起算時，週四是第 5 天
        let sunday_first = widget("start_monday = false");
        assert_eq!(sunday_first.progress_of(Scope::Week, &now).percent(), 67);
    }

    #[test]
    fn describes_remaining_time_in_natural_units() {
        let w = widget("");
        let now = w.now(0);
        let text = |scope: Scope| scope.remaining_text(w.progress_of(scope, &now));
        assert_eq!(text(Scope::Day), "還有 6 小時");
        assert_eq!(text(Scope::Week), "還有 3 天");
        assert_eq!(text(Scope::Month), "還有 21 天");
        assert_eq!(text(Scope::Year), "還有 21 天");
        // 一年最後一小時內改以分鐘計，且不提前顯示 100%
        let last = ScopeProgress {
            elapsed_secs: 365 * DAY_SECS - 90,
            total_secs: 365 * DAY_SECS,
        };
        assert_eq!(Scope::Year.remaining_text(last), "還有 1 分鐘");
        assert_eq!(last.percent(), 99);
    }

    #[test]
    fn renders_every_style_and_size() {
        let bars = widget("");
        assert_eq!(
            labels(&bars, WidgetSize::Small2x2),
            vec!["今年", "94%", "還有 21 天"]
        );
        let medium = labels(&bars, WidgetSize::Medium4x2);
        assert_eq!(
            medium,
            vec![
                "今年",
                "94%",
                "還有 21 天",
                "今天 75%",
                "本週 53%",
                "本月 31%"
            ]
        );
        let rings = widget("display_style = rings\nfocus_scope = day");
        assert_eq!(
            labels(&rings, WidgetSize::Small2x2),
            vec!["今天", " 75%", "[center]還有 6 小時"]
        );
        assert_eq!(
            labels(&rings, WidgetSize::Large4x4)[2..],
            ["今天 75%", "本週 53%", "本月 31%", "今年 94%"]
        );
    }

    #[test]
    fn large_bars_are_evenly_spaced_and_date_matches_clock_style() {
        let bars = widget("");
        let texts = labels(&bars, WidgetSize::Large4x4);
        assert_eq!(texts[0], "時間進度");
        // 日期為「M 月 D 日」，不使用斜線格式
        assert!(texts[1].ends_with(" 日") && texts[1].contains(" 月 "));
        assert!(!texts[1].contains('/'));

        // 四條進度條之間各夾一個彈性間隔（等距），最後一條貼底、其後沒有間隔
        let flat = bars
            .on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        let sequence: Vec<char> = flat
            .iter()
            .filter(|n| n.parent == Some(0))
            .filter_map(|n| match n.kind {
                FlatNodeKind::ProgressBar { .. } => Some('B'),
                FlatNodeKind::Spacer => Some('S'),
                _ => None,
            })
            .collect();
        assert_eq!(sequence, ['B', 'S', 'B', 'S', 'B', 'S', 'B']);
    }

    #[test]
    fn every_bar_is_accent_and_only_the_focus_bar_is_unlabelled() {
        let bars = widget("");
        for size in [WidgetSize::Medium4x2, WidgetSize::Large4x4] {
            let colors: Vec<(bool, SemanticColor)> = bars
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    FlatNodeKind::ProgressBar { label, color, .. } => {
                        Some((label.is_empty(), color))
                    }
                    _ => None,
                })
                .collect();
            // 主要範圍（今年）：不帶標籤的粗條；其餘三條帶標籤的細條。四條同為強調色（不用灰色）
            assert_eq!(colors.len(), 4, "{size:?}");
            assert_eq!(
                colors
                    .iter()
                    .filter(|c| **c == (true, SemanticColor::Accent))
                    .count(),
                1,
                "{size:?}"
            );
            assert_eq!(
                colors
                    .iter()
                    .filter(|c| **c == (false, SemanticColor::Accent))
                    .count(),
                3,
                "{size:?}"
            );
        }
    }

    #[test]
    fn redraws_only_when_a_visible_number_changes() {
        let mut w = widget("");
        // 18:00 整過後一分鐘，「還有 6 小時」變成「還有 5 小時」
        assert!(w.on_wakeup(NOW_MS + 60_000));
        // 再過一分鐘：所有整數百分比與剩餘單位都沒變
        assert!(!w.on_wakeup(NOW_MS + 120_000));
        // 15 分鐘後：今天由 75% 進到 76%
        assert!(w.on_wakeup(NOW_MS + 15 * 60_000));
        // 設定改變後必定重繪
        assert!(w.on_config_changed("display_style = rings").is_ok());
        assert!(w.on_wakeup(NOW_MS + 15 * 60_000 + 1_000));
    }
}
