//! 官方內建小工具：倒數日（距離重要日子還有幾天；日子過了則改為正數的紀念日）。
//!
//! 未設定日期時自動倒數到下一個元旦，放上桌面即可使用，不需要任何設定。
//! 預設每天只重繪一次；只有「天時分」風格才每分鐘更新。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::time::{
    LocalDateTime, civil_from_days, config_pairs, days_from_civil, days_in_month, parse_date,
    parse_host_tz, weekday_from_days,
};
use deskkit_sdk::{FrameContext, SemanticColor, UiNode, Widget, WidgetSize};

const WEEKDAYS: [&str; 7] = ["週一", "週二", "週三", "週四", "週五", "週六", "週日"];

/// 倒數日小工具的呈現風格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountdownStyle {
    /// 大字天數
    Days,
    /// 圓環進度
    Ring,
    /// 天、時、分
    Precise,
}

/// 相對於今天的目標狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Target {
    /// 目標日（由 UNIX Epoch 起算的當地天數）
    epoch_day: i64,
    /// 目標日減今天的天數（負值表示已經過去）
    days_left: i64,
    /// 距離目標日 00:00 的剩餘分鐘數（已過去則為 0）
    minutes_left: i64,
}

/// 倒數日小工具實例狀態。
#[derive(Debug)]
pub struct CountdownWidget {
    title: String,
    target_day: Option<i64>,
    repeat_yearly: bool,
    /// 使用者填了日期但無法解析
    date_invalid: bool,
    style: CountdownStyle,
    local_offset_minutes: i32,
    last_timestamp_ms: u64,
    last_signature: Option<(i64, i64)>,
}

impl Default for CountdownWidget {
    fn default() -> Self {
        Self {
            title: String::new(),
            target_day: None,
            repeat_yearly: false,
            date_invalid: false,
            style: CountdownStyle::Days,
            local_offset_minutes: 8 * 60,
            last_timestamp_ms: 0,
            last_signature: None,
        }
    }
}

impl CountdownWidget {
    fn apply_config(&mut self, config: &str) {
        if let Some(offset) = parse_host_tz(config) {
            self.local_offset_minutes = offset;
        }
        for (key, value) in config_pairs(config) {
            match key {
                "title" => self.title = value.trim().to_string(),
                "target_date" => {
                    // 留空是「未設定」（倒數到元旦）；填了卻解析不出來才是錯誤
                    self.target_day = parse_date(value);
                    self.date_invalid = self.target_day.is_none() && !value.trim().is_empty();
                }
                "repeat_yearly" => self.repeat_yearly = value == "true",
                "display_style" => {
                    self.style = match value {
                        "ring" => CountdownStyle::Ring,
                        "precise" => CountdownStyle::Precise,
                        _ => CountdownStyle::Days,
                    };
                }
                _ => {}
            }
        }
        // 設定改變後下一次喚醒必定重繪
        self.last_signature = None;
    }

    /// 每年重複的日子：回傳今天（含）之後最近的一次。2 月 29 日於平年落在 2 月 28 日。
    fn next_yearly_occurrence(day: i64, today: i64) -> i64 {
        let (_, month, dom) = civil_from_days(day);
        let (this_year, _, _) = civil_from_days(today);
        let in_year = |year: i64| days_from_civil(year, month, dom.min(days_in_month(year, month)));
        let candidate = in_year(this_year);
        if candidate >= today {
            candidate
        } else {
            in_year(this_year + 1)
        }
    }

    fn target_at(&self, now: &LocalDateTime) -> Target {
        let today = now.epoch_day;
        let epoch_day = match self.target_day {
            Some(day) if self.repeat_yearly => Self::next_yearly_occurrence(day, today),
            Some(day) => day,
            // 未設定日期：倒數到下一個元旦
            None => days_from_civil(now.year + 1, 1, 1),
        };
        let days_left = epoch_day - today;
        let minutes_left = (days_left * 1_440 - i64::from(now.hour * 60 + now.minute)).max(0);
        Target {
            epoch_day,
            days_left,
            minutes_left,
        }
    }

    fn now(&self, ctx_timestamp_ms: u64) -> LocalDateTime {
        let ts = if self.last_timestamp_ms == 0 {
            ctx_timestamp_ms
        } else {
            self.last_timestamp_ms
        };
        LocalDateTime::from_unix_ms(ts, self.local_offset_minutes)
    }

    fn display_title(&self) -> &str {
        if !self.title.is_empty() {
            &self.title
        } else if self.target_day.is_none() {
            "新年"
        } else {
            "倒數日"
        }
    }

    fn date_text(target: &Target) -> String {
        let (year, month, day) = civil_from_days(target.epoch_day);
        let weekday = WEEKDAYS[weekday_from_days(target.epoch_day) as usize % 7];
        format!("{year}/{month}/{day} {weekday}")
    }

    /// 焦點數字與其單位說明（例如 `("22", "天後")`、`("今天", "")`、`("128", "天前")`）。
    ///
    /// 「天時分」風格的焦點是完整天數（`21 天`），其餘時分寫在下一行，
    /// 兩個數字相加才是剩餘時間，不會出現「22 天後」與「21 天 4 時」並列的矛盾。
    fn headline(&self, target: &Target) -> (String, &'static str) {
        match target.days_left {
            0 => ("今天".to_string(), ""),
            d if d > 0 && self.style == CountdownStyle::Precise => {
                let days = target.minutes_left / 1_440;
                if days > 0 {
                    (days.to_string(), "天")
                } else {
                    ((target.minutes_left / 60).to_string(), "小時")
                }
            }
            d if d > 0 => (d.to_string(), "天後"),
            d => ((-d).to_string(), "天前"),
        }
    }

    /// 「天時分」風格焦點數字之外的餘數（例如 `4 時 4 分`）；目標已到或已過時回傳 `None`。
    fn precise_remainder(target: &Target) -> Option<String> {
        if target.days_left <= 0 {
            return None;
        }
        let hours = target.minutes_left % 1_440 / 60;
        let minutes = target.minutes_left % 60;
        Some(if target.minutes_left >= 1_440 {
            format!("{hours} 時 {minutes} 分")
        } else {
            format!("{minutes} 分")
        })
    }

    /// 換算為週數的一句話（例如 `還有 3 週又 1 天`）；不足一週或已過去時回傳 `None`。
    ///
    /// 寫成完整的句子：單獨一個「3 週」放在卡面上，看不出它和焦點數字是什麼關係。
    fn weeks_text(target: &Target) -> Option<String> {
        let days = target.days_left;
        if days < 7 {
            return None;
        }
        Some(if days % 7 == 0 {
            format!("還有 {} 週", days / 7)
        } else {
            format!("還有 {} 週又 {} 天", days / 7, days % 7)
        })
    }

    /// 進度條的文字說明（例如 `已過 94%`）：全程是目標日之前的一整年。
    fn elapsed_text(target: &Target) -> String {
        let elapsed = (1.0 - Self::remaining_ratio(target)) * 100.0;
        format!("已過 {elapsed:.0}%")
    }

    /// 焦點數字下方的一行補充：「天時分」風格是餘下的時分，其餘風格是換算週數。
    fn secondary_text(&self, target: &Target) -> Option<String> {
        let base = if self.style == CountdownStyle::Precise {
            Self::precise_remainder(target)
        } else {
            Self::weeks_text(target)
        };
        if self.repeat_yearly && self.target_day.is_some() {
            Some(base.map_or_else(|| "每年".to_string(), |text| format!("{text} · 每年")))
        } else {
            base
        }
    }

    /// 剩餘比例（`1.0` 為整整一年前，`0.0` 為目標日 00:00）。
    ///
    /// 全程固定為「上一個同月同日到目標日」的一年，使用者不需要設定任何東西；
    /// 目標日當天與已過去的日子視為圓滿（`1.0`）。
    fn remaining_ratio(target: &Target) -> f32 {
        if target.days_left <= 0 {
            return 1.0;
        }
        let (year, month, day) = civil_from_days(target.epoch_day);
        let previous = days_from_civil(year - 1, month, day.min(days_in_month(year - 1, month)));
        let span_minutes = (target.epoch_day - previous).max(1) * 1_440;
        #[allow(clippy::cast_precision_loss)]
        let ratio = target.minutes_left as f32 / span_minutes as f32;
        ratio.clamp(0.0, 1.0)
    }

    fn accent(target: &Target) -> SemanticColor {
        if target.days_left == 0 {
            SemanticColor::Accent
        } else {
            SemanticColor::Primary
        }
    }

    fn title_node(&self) -> UiNode {
        UiNode::Text {
            content: self.display_title().to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    fn headline_node(&self, target: &Target, size: f32) -> UiNode {
        let (number, unit) = self.headline(target);
        let number_node = UiNode::Text {
            content: number,
            // 「今天」是文字而非數字，略小一級才不會壓過標題
            size: if target.days_left == 0 {
                size * 0.8
            } else {
                size
            },
            weight: 500,
            color: Self::accent(target),
            tabular_nums: true,
            ellipsis: false,
        };
        if unit.is_empty() {
            return number_node;
        }
        UiNode::HStack {
            gap: 6.0,
            padding: 0.0,
            children: vec![
                number_node,
                UiNode::caption(unit, 13.0, false),
                UiNode::Spacer,
            ],
        }
    }

    /// 圓環顯示剩餘比例：中央是剩餘天數，圓弧隨日子接近而耗盡，兩者說的是同一件事。
    fn ring_node(&self, target: &Target) -> UiNode {
        let (number, unit) = self.headline(target);
        UiNode::RingGauge {
            // 單位緊貼在圓環下方，數字與單位讀起來是一組
            label: unit.to_string(),
            ratio: Self::remaining_ratio(target),
            value_text: number,
            color: SemanticColor::Accent,
        }
    }

    /// 日期填了卻無法解析：明說哪裡不對，不拿別的日子的數字頂替。
    fn render_invalid(&self) -> UiNode {
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children: vec![
                self.title_node(),
                UiNode::Spacer,
                UiNode::Text {
                    content: "日期格式不正確".to_string(),
                    size: 15.0,
                    weight: 600,
                    color: SemanticColor::Primary,
                    tabular_nums: false,
                    ellipsis: true,
                },
                UiNode::caption("請用 2027-03-15 格式", 11.0, true),
            ],
        }
    }

    fn render_small(&self, target: &Target) -> UiNode {
        let children = match self.style {
            // 小尺寸只留名稱與圓環：數字、單位（圓環下方）一組讀完，不再堆第二行說明
            CountdownStyle::Ring => vec![self.title_node(), self.ring_node(target)],
            CountdownStyle::Days | CountdownStyle::Precise => {
                // 焦點數字緊接標題；「天時分」的餘數貼在數字下方，目標日期貼底
                let mut children = vec![self.title_node(), self.headline_node(target, 44.0)];
                if self.style == CountdownStyle::Precise {
                    if let Some(remainder) = Self::precise_remainder(target) {
                        children.push(UiNode::caption(remainder, 11.0, true));
                    }
                }
                children.push(UiNode::Spacer);
                children.push(UiNode::caption(Self::date_text(target), 11.0, true));
                children
            }
        };
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children,
        }
    }

    fn render_medium(&self, target: &Target) -> UiNode {
        if self.style == CountdownStyle::Ring {
            let mut right = vec![
                self.title_node(),
                UiNode::caption(Self::date_text(target), 11.0, true),
                UiNode::Spacer,
            ];
            if let Some(secondary) = self.secondary_text(target) {
                right.push(UiNode::caption(secondary, 11.0, true));
            }
            return UiNode::HStack {
                gap: 16.0,
                padding: 16.0,
                children: vec![
                    self.ring_node(target),
                    UiNode::VStack {
                        gap: 4.0,
                        padding: 0.0,
                        children: right,
                    },
                ],
            };
        }
        // 名稱與日期一列在上；焦點數字與橫跨全寬的進度條由上而下屬於同一組，
        // 進度條下方一列說明它：左端「已過 NN%」、右端換算成週的一句話
        let mut children = vec![
            UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: vec![
                    self.title_node(),
                    UiNode::caption(Self::date_text(target), 11.0, true),
                ],
            },
            UiNode::Spacer,
            // 「精確」樣式在數字下方多一行「時分」：焦點數字縮一級，整組才放得進 4×2 的高度
            self.headline_node(
                target,
                if self.style == CountdownStyle::Precise {
                    28.0
                } else {
                    44.0
                },
            ),
        ];
        let secondary = self.secondary_text(target);
        // 「天時分」的餘數與焦點數字相加才是剩餘時間，必須緊貼在數字下方
        let remainder_first = self.style == CountdownStyle::Precise || target.days_left <= 0;
        let mut below_bar = Vec::with_capacity(2);
        if remainder_first {
            children.extend(
                secondary
                    .clone()
                    .map(|text| UiNode::caption(text, 12.0, true)),
            );
        }
        if target.days_left > 0 {
            children.push(UiNode::ProgressBar {
                label: String::new(),
                ratio: 1.0 - Self::remaining_ratio(target),
                value_text: String::new(),
                color: SemanticColor::Accent,
            });
            below_bar.push(UiNode::caption(Self::elapsed_text(target), 12.0, true));
            if !remainder_first {
                below_bar.extend(secondary.map(|text| UiNode::caption(text, 12.0, true)));
            }
            children.push(UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: below_bar,
            });
        }
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children,
        }
    }
}

impl Widget for CountdownWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.countdown"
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
        let target = self.target_at(&now);
        // 只有畫面上看得見的數字改變才重繪：一般風格每天一次，「天時分」風格每分鐘一次
        let signature = (
            now.epoch_day,
            if self.style == CountdownStyle::Precise {
                target.minutes_left
            } else {
                target.days_left
            },
        );
        if self.last_signature == Some(signature) {
            return false;
        }
        self.last_signature = Some(signature);
        true
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let now = self.now(ctx.timestamp_ms);
        let target = self.target_at(&now);
        if self.date_invalid {
            return self.render_invalid();
        }
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(&target),
            _ => self.render_medium(&target),
        }
    }
}

deskkit_sdk::export_widget!(CountdownWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, ThemeMode};

    use super::*;

    /// 2026-12-10 19:56 台北時間（UTC 11:56）。
    const NOW_MS: u64 = (20_797 * 86_400 + 11 * 3_600 + 56 * 60) * 1_000;

    fn widget(config: &str) -> CountdownWidget {
        let mut w = CountdownWidget::default();
        assert!(
            w.on_init(&format!("{config}\nhost_tz_offset_min=480"))
                .is_ok()
        );
        assert!(w.on_wakeup(NOW_MS));
        w
    }

    fn texts(w: &CountdownWidget, size: WidgetSize) -> Vec<String> {
        w.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Text { content, .. } => Some(content),
                FlatNodeKind::RingGauge { value_text, .. } => Some(value_text),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn defaults_to_next_new_year_without_any_configuration() {
        let w = widget("");
        let all = texts(&w, WidgetSize::Small2x2);
        assert_eq!(all, vec!["新年", "22", "天後", "2027/1/1 週五"]);
    }

    #[test]
    fn counts_down_today_and_past_dates() {
        let today = widget("title = 發表會\ntarget_date = 2026-12-10");
        assert_eq!(
            texts(&today, WidgetSize::Small2x2),
            vec!["發表會", "今天", "2026/12/10 週四"]
        );
        let past = widget("title = 在一起\ntarget_date = 2026-08-04");
        let all = texts(&past, WidgetSize::Small2x2);
        assert!(all.contains(&"128".to_string()) && all.contains(&"天前".to_string()));
        // 無效日期：明說格式不對，保留使用者的名稱，不拿元旦的數字頂替
        let invalid = widget("title = 生日\ntarget_date = 2026-02-30");
        assert_eq!(
            texts(&invalid, WidgetSize::Small2x2),
            vec!["生日", "日期格式不正確", "請用 2027-03-15 格式"]
        );
        // 留空不是錯誤：倒數到元旦
        let blank = widget("target_date = ");
        assert!(texts(&blank, WidgetSize::Small2x2).contains(&"22".to_string()));
        // 1970 年以前的生日照常運作
        let elder = widget("title = 生日\ntarget_date = 1958-03-15\nrepeat_yearly = true");
        let all = texts(&elder, WidgetSize::Small2x2);
        assert!(all.contains(&"95".to_string()), "{all:?}");
    }

    #[test]
    fn yearly_repeat_rolls_to_the_next_occurrence() {
        let birthday = widget("title = 生日\ntarget_date = 1990-03-15\nrepeat_yearly = true");
        let all = texts(&birthday, WidgetSize::Medium4x2);
        assert!(all.contains(&"95".to_string()), "{all:?}");
        assert!(all.contains(&"2027/3/15 週一".to_string()), "{all:?}");
        assert!(
            all.contains(&"還有 13 週又 4 天 · 每年".to_string()),
            "{all:?}"
        );
        // 進度條下方說明已經過了多少：距 3/15 還有 95 天，全程 365 天
        assert!(all.contains(&"已過 74%".to_string()), "{all:?}");
        // 2 月 29 日出生：平年落在 2 月 28 日
        assert_eq!(
            CountdownWidget::next_yearly_occurrence(
                days_from_civil(2000, 2, 29),
                days_from_civil(2026, 12, 10)
            ),
            days_from_civil(2027, 2, 28)
        );
    }

    #[test]
    fn precise_style_shows_days_hours_minutes_and_redraws_per_minute() {
        let mut w = widget("display_style = precise");
        // 距離 2027/1/1 00:00：21 天 4 時 4 分；焦點數字與餘數相加才是剩餘時間，不互相矛盾
        assert_eq!(
            texts(&w, WidgetSize::Small2x2),
            vec!["新年", "21", "天", "4 時 4 分", "2027/1/1 週五"]
        );
        let medium = texts(&w, WidgetSize::Medium4x2);
        assert!(medium.contains(&"21".to_string()) && !medium.contains(&"22".to_string()));
        assert!(!w.on_wakeup(NOW_MS + 20_000));
        assert!(w.on_wakeup(NOW_MS + 60_000));

        let mut daily = widget("");
        assert!(!daily.on_wakeup(NOW_MS + 60_000));
        // 跨過當地午夜才重繪
        assert!(daily.on_wakeup(NOW_MS + 5 * 3_600_000));
    }

    #[test]
    fn ring_drains_as_the_day_approaches_over_one_year() {
        let w = widget("display_style = ring");
        let now = LocalDateTime::from_unix_ms(NOW_MS, 480);
        let target = w.target_at(&now);
        // 剩 21 天 4 時，全程 365 天：約 5.8%
        let remaining = CountdownWidget::remaining_ratio(&target);
        assert!(remaining > 0.055 && remaining < 0.060, "{remaining}");
        assert_eq!(texts(&w, WidgetSize::Small2x2), vec!["新年", "22"]);
        // 目標日當天圓滿
        let today = widget("display_style = ring\ntarget_date = 2026-12-10");
        let target = today.target_at(&now);
        assert!((CountdownWidget::remaining_ratio(&target) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn follows_host_timezone() {
        // 同一瞬間在 UTC-8 仍是 12/10 清晨，距元旦仍是 22 天；在 UTC+14 已是 12/11
        let mut w = CountdownWidget::default();
        assert!(w.on_init("host_tz_offset_min=840").is_ok());
        assert!(w.on_wakeup(NOW_MS));
        assert!(texts(&w, WidgetSize::Small2x2).contains(&"21".to_string()));
    }
}
