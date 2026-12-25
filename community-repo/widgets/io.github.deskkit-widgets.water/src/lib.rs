//! 喝水紀錄：點一下記一杯，過了當地午夜重新開始。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use std::collections::BTreeMap;

use deskkit_sdk::time::{LocalDateTime, config_pairs, parse_host_tz};
use deskkit_sdk::{
    CARD_GAP_DIP, FrameContext, SemanticColor, UiNode, Widget, WidgetSize, host_kv_get,
    host_kv_set, host_request_wakeup,
};

const DAY_MS: u64 = 86_400_000;
/// 記住幾天。
const DAYS: usize = 7;
const DEFAULT_GOAL: u32 = 8;
/// 一天最多記幾杯。
const MAX_CUPS: u32 = 99;
/// 鍵值儲存：每行 `<當地日期的天數>:<杯數>`。
const KEY: &str = "days";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Style {
    #[default]
    Ring,
    Cups,
    Week,
}

#[derive(Debug)]
pub struct WaterWidget {
    style: Style,
    goal: u32,
    offset_min: i32,
    now_ms: u64,
    /// 當地日期的天數 → 杯數
    days: BTreeMap<i64, u32>,
}

impl Default for WaterWidget {
    fn default() -> Self {
        Self {
            style: Style::default(),
            goal: DEFAULT_GOAL,
            offset_min: 0,
            now_ms: 0,
            days: BTreeMap::new(),
        }
    }
}

impl WaterWidget {
    fn apply_config(&mut self, config: &str) {
        if let Some(offset) = parse_host_tz(config) {
            self.offset_min = offset;
        }
        for (key, value) in config_pairs(config) {
            match key {
                "display_style" => {
                    self.style = match value {
                        "cups" => Style::Cups,
                        "week" => Style::Week,
                        _ => Style::Ring,
                    };
                }
                "goal" => self.goal = value.parse().unwrap_or(DEFAULT_GOAL).clamp(1, 20),
                _ => {}
            }
        }
    }

    fn now(&self) -> LocalDateTime {
        LocalDateTime::from_unix_ms(self.now_ms, self.offset_min)
    }

    fn cups(&self) -> u32 {
        self.days.get(&self.now().epoch_day).copied().unwrap_or(0)
    }

    fn load(&mut self) {
        self.days = host_kv_get(KEY)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let (day, cups) = line.split_once(':')?;
                Some((day.parse().ok()?, cups.parse::<u32>().ok()?.min(MAX_CUPS)))
            })
            .collect();
    }

    fn save(&mut self) {
        while self.days.len() > DAYS {
            self.days.pop_first();
        }
        let wire: Vec<String> = self.days.iter().map(|(d, c)| format!("{d}:{c}")).collect();
        let _ = host_kv_set(KEY, &wire.join("\n"));
    }

    fn color(&self) -> SemanticColor {
        if self.cups() >= self.goal {
            SemanticColor::Success
        } else {
            SemanticColor::Accent
        }
    }

    fn ring(&self) -> UiNode {
        #[allow(clippy::cast_precision_loss)]
        let ratio = (self.cups() as f32 / self.goal as f32).min(1.0);
        UiNode::RingGauge {
            label: "今天".to_string(),
            ratio,
            value_text: format!("{}/{}", self.cups(), self.goal),
            color: self.color(),
        }
    }

    fn big_number(&self) -> UiNode {
        UiNode::VStack {
            gap: 2.0,
            padding: 0.0,
            children: vec![
                UiNode::text(format!("{} 杯", self.cups()), 34.0, true),
                UiNode::caption(format!("目標 {} 杯", self.goal), 13.0, true),
            ],
        }
    }

    /// 最近七天；圖的高度以目標為準，超過目標時跟著長高。
    fn week(&self) -> UiNode {
        let today = self.now().epoch_day;
        let cups: Vec<u32> = (0..7)
            .rev()
            .map(|ago| self.days.get(&(today - ago)).copied().unwrap_or(0))
            .collect();
        let top = cups.iter().copied().max().unwrap_or(0).max(self.goal);
        #[allow(clippy::cast_precision_loss)]
        let points = cups.iter().map(|c| *c as f32 / top as f32).collect();
        UiNode::VStack {
            gap: 4.0,
            padding: 0.0,
            children: vec![
                UiNode::caption("最近七天", 13.0, false),
                UiNode::Sparkline {
                    points,
                    secondary: None,
                    auto_scale: false,
                    color: self.color(),
                },
            ],
        }
    }

    fn buttons() -> UiNode {
        let button = |action: &str, icon: &str| UiNode::Button {
            action_id: action.to_string(),
            label: String::new(),
            icon: Some(icon.to_string()),
        };
        UiNode::HStack {
            gap: CARD_GAP_DIP,
            padding: 0.0,
            children: vec![button("remove", "minus"), button("add", "plus")],
        }
    }
}

impl Widget for WaterWidget {
    fn id(&self) -> &'static str {
        "io.github.deskkit-widgets.water"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.load();
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        let before = self.now().epoch_day;
        self.now_ms = timestamp_ms;
        let now = self.now();
        // 只需要在當地午夜醒來
        let elapsed = u64::from(now.seconds_of_day()) * 1_000 + timestamp_ms % 1_000;
        let _ = host_request_wakeup(timestamp_ms + DAY_MS - elapsed);
        now.epoch_day != before
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        // 還不知道今天是哪一天
        if self.now_ms == 0 {
            return false;
        }
        let today = self.now().epoch_day;
        let cups = self.cups();
        let next = match action_id {
            "add" => (cups + 1).min(MAX_CUPS),
            "remove" => cups.saturating_sub(1),
            _ => return false,
        };
        if next == cups {
            return false;
        }
        self.days.insert(today, next);
        self.save();
        true
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let padding = ctx.size.card_padding();
        let column = |children| UiNode::VStack {
            gap: CARD_GAP_DIP,
            padding,
            children,
        };
        let wide = ctx.size == WidgetSize::Medium4x2;
        let main = match self.style {
            Style::Ring => self.ring(),
            Style::Cups => self.big_number(),
            Style::Week => self.week(),
        };
        if !wide {
            return column(vec![main, UiNode::Spacer, Self::buttons()]);
        }
        let side = match self.style {
            Style::Week => self.big_number(),
            _ => self.week(),
        };
        UiNode::HStack {
            gap: 16.0,
            padding,
            children: vec![
                UiNode::VStack {
                    gap: CARD_GAP_DIP,
                    padding: 0.0,
                    children: vec![main],
                }
                .with_flex_share(1.0),
                UiNode::VStack {
                    gap: CARD_GAP_DIP,
                    padding: 0.0,
                    children: vec![side, UiNode::Spacer, Self::buttons()],
                }
                .with_width(120.0),
            ],
        }
    }
}

deskkit_sdk::export_widget!(WaterWidget);

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_sdk::{ThemeMode, WidgetManifest};

    /// 2026-01-02 03:04:05 UTC。
    const NOW_MS: u64 = 1_767_323_045_000;

    fn widget(config: &str) -> WaterWidget {
        let mut widget = WaterWidget::default();
        widget.apply_config(config);
        widget.on_wakeup(NOW_MS);
        widget
    }

    #[test]
    fn the_manifest_is_valid_and_has_the_same_id() {
        let manifest =
            WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("manifest");
        assert_eq!(manifest.widget.id, WaterWidget::default().id());
    }

    #[test]
    fn cups_go_up_and_down_and_start_over_the_next_day() {
        let mut w = widget("");
        assert!(!w.on_action("remove"));
        assert!(w.on_action("add") && w.on_action("add") && w.on_action("remove"));
        assert_eq!(w.cups(), 1);
        assert!(!w.on_action("other"));
        assert!(!w.on_wakeup(NOW_MS + 60_000));
        assert!(w.on_wakeup(NOW_MS + DAY_MS));
        assert_eq!(w.cups(), 0);
    }

    #[test]
    fn the_day_follows_the_local_time_zone() {
        let mut w = widget("host_tz_offset_min = -480");
        w.on_action("add");
        // 舊金山此時是 1 月 1 日 19:04，五小時後換日
        assert!(!w.on_wakeup(NOW_MS + 4 * 3_600_000));
        assert!(w.on_wakeup(NOW_MS + 5 * 3_600_000));
    }

    #[test]
    fn only_the_last_week_is_kept() {
        let mut w = widget("");
        for day in 0..10 {
            w.on_wakeup(NOW_MS + day * DAY_MS);
            w.on_action("add");
        }
        assert_eq!(w.days.len(), DAYS);
    }

    #[test]
    fn every_style_and_size_shows_the_buttons() {
        for style in ["ring", "cups", "week"] {
            let w = widget(&format!("display_style = {style}\ngoal = 5"));
            for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
                let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
                let text = format!("{:?}", w.on_render(&ctx));
                assert!(text.contains("\"add\""), "{style} {size:?}");
            }
        }
    }
}
