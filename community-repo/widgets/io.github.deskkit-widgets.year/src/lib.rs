//! 年度進度：今年過了百分之幾、還剩幾天；每天當地午夜更新一次。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::time::{LocalDateTime, config_pairs, days_from_civil, parse_host_tz};
use deskkit_sdk::{
    CARD_GAP_DIP, FrameContext, SemanticColor, UiNode, Widget, WidgetSize, host_request_wakeup,
};

const DAY_MS: u64 = 86_400_000;

#[derive(Debug, Default)]
pub struct YearWidget {
    bar: bool,
    offset_min: i32,
    now_ms: Option<u64>,
}

/// 今年的進度。
#[derive(Debug, PartialEq, Eq)]
struct Progress {
    year: i64,
    /// 過完的天數（今天不算）
    passed: u32,
    /// 全年天數
    total: u32,
}

impl Progress {
    fn at(now: &LocalDateTime) -> Self {
        let total = days_from_civil(now.year + 1, 1, 1) - days_from_civil(now.year, 1, 1);
        Self {
            year: now.year,
            passed: now.day_of_year() - 1,
            total: u32::try_from(total).unwrap_or(365),
        }
    }

    fn percent(&self) -> u32 {
        self.passed * 100 / self.total
    }

    #[allow(clippy::cast_precision_loss)]
    fn ratio(&self) -> f32 {
        self.passed as f32 / self.total as f32
    }

    /// 含今天。
    fn left(&self) -> u32 {
        self.total - self.passed
    }
}

impl YearWidget {
    fn apply_config(&mut self, config: &str) {
        if let Some(offset) = parse_host_tz(config) {
            self.offset_min = offset;
        }
        for (key, value) in config_pairs(config) {
            if key == "display_style" {
                self.bar = value == "bar";
            }
        }
    }
}

fn percent_text(progress: &Progress) -> String {
    format!("{}%", progress.percent())
}

fn bar(progress: &Progress) -> UiNode {
    UiNode::ProgressBar {
        label: String::new(),
        ratio: progress.ratio(),
        value_text: String::new(),
        color: SemanticColor::Accent,
    }
}

fn big_text(progress: &Progress, size: f32) -> UiNode {
    UiNode::text(percent_text(progress), size, true)
}

impl Widget for YearWidget {
    fn id(&self) -> &'static str {
        "io.github.deskkit-widgets.year"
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
        let day = |ms| LocalDateTime::from_unix_ms(ms, self.offset_min).epoch_day;
        let changed = self
            .now_ms
            .is_none_or(|before| day(before) != day(timestamp_ms));
        let now = LocalDateTime::from_unix_ms(timestamp_ms, self.offset_min);
        let elapsed = u64::from(now.seconds_of_day()) * 1_000 + timestamp_ms % 1_000;
        // 只需要在當地午夜醒來
        let _ = host_request_wakeup(timestamp_ms + DAY_MS - elapsed);
        self.now_ms = Some(timestamp_ms);
        changed
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let now_ms = self.now_ms.unwrap_or(ctx.timestamp_ms);
        let progress = Progress::at(&LocalDateTime::from_unix_ms(now_ms, self.offset_min));
        let padding = ctx.size.card_padding();
        let left = format!("還剩 {} 天", progress.left());
        let column = |children| UiNode::VStack {
            gap: CARD_GAP_DIP,
            padding,
            children,
        };
        if ctx.size == WidgetSize::Short2x1 {
            return UiNode::HStack {
                gap: CARD_GAP_DIP,
                padding,
                children: vec![
                    big_text(&progress, 28.0).with_width(56.0),
                    UiNode::caption(format!("剩 {} 天", progress.left()), 13.0, true),
                ],
            };
        }
        if self.bar {
            return column(vec![
                UiNode::Spacer,
                big_text(&progress, 44.0),
                bar(&progress),
                UiNode::caption(left, 13.0, true),
            ]);
        }
        let ring = UiNode::RingGauge {
            label: format!("{}", progress.year),
            ratio: progress.ratio(),
            value_text: percent_text(&progress),
            color: SemanticColor::Accent,
        };
        if ctx.size != WidgetSize::Medium4x2 {
            return column(vec![ring]);
        }
        UiNode::HStack {
            gap: 16.0,
            padding,
            children: vec![
                ring.with_width(128.0),
                UiNode::VStack {
                    gap: CARD_GAP_DIP,
                    padding: 0.0,
                    children: vec![
                        UiNode::Spacer,
                        UiNode::text(left, 26.0, true),
                        UiNode::caption(
                            format!("已過 {}／{} 天", progress.passed, progress.total),
                            13.0,
                            true,
                        ),
                        UiNode::Spacer,
                    ],
                }
                .with_flex_share(1.0),
            ],
        }
    }
}

deskkit_sdk::export_widget!(YearWidget);

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_sdk::{ThemeMode, WidgetManifest};

    fn at(year: i64, month: u32, day: u32) -> u64 {
        u64::try_from(days_from_civil(year, month, day)).expect("after 1970") * DAY_MS
    }

    fn progress(ms: u64) -> Progress {
        Progress::at(&LocalDateTime::from_unix_ms(ms, 0))
    }

    #[test]
    fn the_manifest_is_valid_and_has_the_same_id() {
        let manifest =
            WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("manifest");
        assert_eq!(manifest.widget.id, YearWidget::default().id());
    }

    #[test]
    fn progress_covers_the_whole_year_and_leap_years() {
        let first = progress(at(2026, 1, 1));
        assert_eq!((first.percent(), first.left()), (0, 365));
        let last = progress(at(2028, 12, 31));
        assert_eq!((last.percent(), last.left(), last.total), (99, 1, 366));
    }

    #[test]
    fn redraws_only_when_the_local_day_changes() {
        let mut w = YearWidget::default();
        w.apply_config("host_tz_offset_min = 480");
        assert!(w.on_wakeup(at(2026, 3, 1)));
        assert!(!w.on_wakeup(at(2026, 3, 1) + 15 * 3_600_000));
        assert!(w.on_wakeup(at(2026, 3, 1) + 16 * 3_600_000));
    }

    #[test]
    fn every_style_and_size_shows_the_percentage() {
        for style in ["ring", "bar"] {
            let mut w = YearWidget::default();
            w.apply_config(&format!("display_style = {style}"));
            w.on_wakeup(at(2026, 7, 2));
            for size in [
                WidgetSize::Short2x1,
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
            ] {
                let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
                let text = format!("{:?}", w.on_render(&ctx));
                assert!(text.contains("49%"), "{style} {size:?}");
            }
        }
    }
}
