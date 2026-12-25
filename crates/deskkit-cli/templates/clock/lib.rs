//! 時間型小工具：每分鐘才醒來一次。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::time::{LocalDateTime, config_pairs, parse_host_tz};
use deskkit_sdk::{
    CARD_GAP_DIP, FrameContext, SemanticColor, UiNode, Widget, WidgetSize, host_request_wakeup,
};

const MINUTE_MS: u64 = 60_000;
const WEEKDAYS: [&str; 7] = ["週一", "週二", "週三", "週四", "週五", "週六", "週日"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Style {
    #[default]
    Digits,
    Dial,
}

#[derive(Debug)]
pub struct ClockWidget {
    style: Style,
    show_date: bool,
    offset_min: i32,
    /// 畫面上的這一分鐘（UNIX 毫秒，整分）；還沒醒來過時為 `None`
    minute_ms: Option<u64>,
}

impl Default for ClockWidget {
    fn default() -> Self {
        Self {
            style: Style::default(),
            show_date: true,
            offset_min: 0,
            minute_ms: None,
        }
    }
}

impl ClockWidget {
    fn apply_config(&mut self, config: &str) {
        if let Some(offset) = parse_host_tz(config) {
            self.offset_min = offset;
        }
        for (key, value) in config_pairs(config) {
            match key {
                "display_style" => {
                    self.style = if value == "dial" {
                        Style::Dial
                    } else {
                        Style::Digits
                    };
                }
                "show_date" => self.show_date = value != "false",
                // 不認得的鍵一律忽略：宿主可能附加自己的鍵
                _ => {}
            }
        }
    }

    fn digits(now: &LocalDateTime, size: f32) -> UiNode {
        UiNode::text(format!("{:02}:{:02}", now.hour, now.minute), size, true)
    }

    fn date(now: &LocalDateTime) -> UiNode {
        let weekday = usize::try_from(now.weekday)
            .ok()
            .and_then(|i| WEEKDAYS.get(i))
            .copied()
            .unwrap_or_default();
        UiNode::Text {
            content: format!("{} 月 {} 日 {weekday}", now.month, now.day),
            size: 13.0,
            weight: 500,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }
    }
}

impl Widget for ClockWidget {
    fn id(&self) -> &'static str {
        "{{ID}}"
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
        let minute = timestamp_ms - timestamp_ms % MINUTE_MS;
        // 下一個整分才需要更新；在那之前宿主不會叫醒這個小工具
        let _ = host_request_wakeup(minute + MINUTE_MS);
        let changed = self.minute_ms != Some(minute);
        self.minute_ms = Some(minute);
        changed
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let now_ms = self.minute_ms.unwrap_or(ctx.timestamp_ms);
        let now = LocalDateTime::from_unix_ms(now_ms, self.offset_min);
        let padding = ctx.size.card_padding();
        if ctx.size == WidgetSize::Short2x1 {
            return UiNode::VStack {
                gap: 0.0,
                padding,
                children: vec![UiNode::Spacer, Self::digits(&now, 34.0), UiNode::Spacer],
            };
        }
        if self.style == Style::Dial {
            let dial = UiNode::AnalogClock {
                hour: u8::try_from(now.hour).unwrap_or(0),
                minute: u8::try_from(now.minute).unwrap_or(0),
                second: 0,
                show_seconds: false,
                minimal_face: false,
            };
            if ctx.size != WidgetSize::Medium4x2 {
                return UiNode::VStack {
                    gap: 0.0,
                    padding,
                    children: vec![dial],
                };
            }
            let mut side = vec![UiNode::Spacer, Self::digits(&now, 40.0)];
            if self.show_date {
                side.push(Self::date(&now));
            }
            side.push(UiNode::Spacer);
            return UiNode::HStack {
                gap: 16.0,
                padding,
                children: vec![
                    dial.with_width(128.0),
                    UiNode::VStack {
                        gap: CARD_GAP_DIP,
                        padding: 0.0,
                        children: side,
                    }
                    .with_flex_share(1.0),
                ],
            };
        }
        let size = if ctx.size == WidgetSize::Medium4x2 {
            64.0
        } else {
            44.0
        };
        let mut children = vec![UiNode::Spacer, Self::digits(&now, size)];
        if self.show_date {
            children.push(Self::date(&now));
        }
        children.push(UiNode::Spacer);
        UiNode::VStack {
            gap: CARD_GAP_DIP,
            padding,
            children,
        }
    }
}

deskkit_sdk::export_widget!(ClockWidget);

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_sdk::{ThemeMode, WidgetManifest};

    /// 2026-01-02 03:04:05 UTC，星期五。
    const NOW_MS: u64 = 1_767_323_045_000;

    fn drawn(widget: &ClockWidget, size: WidgetSize) -> String {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        format!("{:?}", widget.on_render(&ctx))
    }

    #[test]
    fn the_manifest_is_valid_and_has_the_same_id() {
        let manifest =
            WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("manifest");
        assert_eq!(manifest.widget.id, ClockWidget::default().id());
    }

    #[test]
    fn redraws_once_a_minute() {
        let mut w = ClockWidget::default();
        assert!(w.on_wakeup(NOW_MS));
        assert!(!w.on_wakeup(NOW_MS + 10_000));
        assert!(w.on_wakeup(NOW_MS + MINUTE_MS));
    }

    #[test]
    fn uses_the_time_zone_from_the_host() {
        let mut w = ClockWidget::default();
        w.on_init("host_tz_offset_min = 480").expect("init");
        w.on_wakeup(NOW_MS);
        let small = drawn(&w, WidgetSize::Small2x2);
        assert!(small.contains("11:04"), "{small}");
        assert!(small.contains("1 月 2 日 週五"), "{small}");
    }

    #[test]
    fn every_size_and_style_draws_the_time() {
        for (style, sizes) in [
            (
                "digits",
                &[
                    WidgetSize::Short2x1,
                    WidgetSize::Small2x2,
                    WidgetSize::Medium4x2,
                ][..],
            ),
            ("dial", &[WidgetSize::Medium4x2][..]),
        ] {
            let mut w = ClockWidget::default();
            w.on_init(&format!("display_style = {style}\nshow_date = false"))
                .expect("init");
            w.on_wakeup(NOW_MS);
            for size in sizes {
                let text = drawn(&w, *size);
                assert!(text.contains("03:04"), "{style} {size:?}");
                assert!(!text.contains('月'), "{style} {size:?}");
            }
        }
    }
}
