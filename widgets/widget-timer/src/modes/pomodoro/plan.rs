//! 番茄鐘的明細區（2×4、4×4、6×4）：這一組的進度、接下來的步驟、今天與最近 7 天的紀錄。
//!
//! 每個階段都列出一樣多的步驟，長休息之後接下一組，切換階段時上下都不移動。

use deskkit_sdk::{FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize};

use super::{PomodoroMode, PomodoroPhase, ROUNDS_PER_SET};
use crate::canvas::{Canvas, Rect};
use crate::frame::hint;
use crate::history::{Clock, Day, minutes_text};
use crate::sections::{heading, rule, stats, timeline, week_chart};
use crate::shared::{label, ratio, row, value};

/// 一組的步驟數：四次專注，其間三次短休息，最後一次長休息。
const SET_STEPS: usize = 8;

/// 最近 7 天的專注紀錄。
struct Record {
    week: [Day; 7],
    today: Day,
    streak: u32,
}

impl Record {
    fn week_minutes(&self) -> u32 {
        self.week.iter().map(|d| d.minutes).sum()
    }

    fn has_any(&self) -> bool {
        self.week.iter().any(|d| d.count > 0)
    }
}

impl PomodoroMode {
    fn record(&self, clock: &Clock) -> Record {
        let today = clock.today().unwrap_or(0);
        Record {
            week: self.log.week(today),
            today: self.log.on(today),
            streak: self.log.streak(today),
        }
    }

    /// 目前在一組中的第幾步（0 起算，見 [`SET_STEPS`]）。
    fn step(&self) -> usize {
        let done = usize::try_from(self.completed_sessions % ROUNDS_PER_SET).unwrap_or(0);
        match self.phase {
            PomodoroPhase::Focus => done * 2,
            PomodoroPhase::ShortBreak => (done * 2).max(2) - 1,
            PomodoroPhase::LongBreak => SET_STEPS - 1,
        }
    }

    /// 某一步的階段與名稱；超過這一組的步驟屬於下一組。
    fn step_info(step: usize) -> (PomodoroPhase, String) {
        let within = step % SET_STEPS;
        if within == SET_STEPS - 1 {
            (PomodoroPhase::LongBreak, "長休息".to_string())
        } else if within % 2 == 1 {
            (PomodoroPhase::ShortBreak, "短休息".to_string())
        } else if step >= SET_STEPS && within == 0 {
            (PomodoroPhase::Focus, "下一組專注".to_string())
        } else {
            (
                PomodoroPhase::Focus,
                format!("第 {} 輪專注", within / 2 + 1),
            )
        }
    }

    /// 目前階段之後要做什麼（「接下來短休息 5 分鐘」）。
    pub(super) fn next_text(&self) -> String {
        let (phase, _) = Self::step_info(self.step() + 1);
        format!("接下來{} {} 分鐘", phase.title(), self.minutes_of(phase))
    }

    /// 這一組從現在到長休息結束還要多久（分鐘，無條件進位）。
    fn set_minutes_left(&self) -> u32 {
        let later: u32 = (self.step() + 1..SET_STEPS)
            .map(|step| self.minutes_of(Self::step_info(step).0))
            .sum();
        self.remaining_secs.div_ceil(60) + later
    }

    /// 時間軸各段的比例：走過的填滿，正在進行的依進度填。
    fn timeline_parts(&self) -> [f32; 4] {
        let set_done = self.completed_sessions % ROUNDS_PER_SET;
        // 剛滿一組、還在休息時四段全滿
        let done =
            if set_done == 0 && self.completed_sessions > 0 && self.phase != PomodoroPhase::Focus {
                ROUNDS_PER_SET
            } else {
                set_done
            };
        let mut parts = [0.0; 4];
        for (round, part) in (0..ROUNDS_PER_SET).zip(&mut parts) {
            if round < done {
                *part = 1.0;
            } else if round == done && self.phase == PomodoroPhase::Focus && !self.is_idle() {
                *part = 1.0 - ratio(self.remaining_secs, self.run_secs());
            }
        }
        parts
    }

    /// 固定 `count` 列：目前這一步與接下來的步驟。
    fn plan_rows(&self, c: &mut Canvas, (x, y, width): (f32, f32, f32), count: usize, pitch: f32) {
        let first = self.step();
        let mut top = y;
        for step in first..first + count {
            let (phase, name) = Self::step_info(step);
            let current = step == first;
            let (icon, icon_color) = if current {
                ("[play]", phase.color())
            } else if phase == PomodoroPhase::Focus {
                ("[stopwatch]", SemanticColor::Tertiary)
            } else {
                ("[coffee]", SemanticColor::Tertiary)
            };
            let (color, weight) = if current {
                (SemanticColor::Primary, 600)
            } else {
                (SemanticColor::Secondary, 500)
            };
            let cells = vec![
                value(icon, FONT_SECONDARY_MIN_DIP, 500, icon_color).with_width(14.0),
                label(name, FONT_BODY_MIN_DIP, weight, color).with_flex_share(1.0),
                value(
                    format!("{} 分", self.minutes_of(phase)),
                    FONT_SECONDARY_MIN_DIP,
                    weight,
                    color,
                ),
            ];
            c.put(Rect::new(x, top, width, pitch), row(6.0, cells));
            top += pitch;
        }
    }

    /// 各尺寸的明細區。
    pub(super) fn details(&self, c: &mut Canvas, size: WidgetSize, clock: &Clock) {
        let round = format!("第 {}/{ROUNDS_PER_SET} 輪", self.current_round());
        match size {
            WidgetSize::Tall2x4 => {
                let today = self.record(clock).today.count;
                let note = (today > 0).then(|| format!("今天 {today} 顆"));
                heading(c, (0.0, 172.0, 128.0), "這一組", note);
                self.plan_rows(c, (0.0, 193.0, 128.0), 3, 22.0);
            }
            WidgetSize::Large4x4 => {
                heading(c, (0.0, 119.0, 144.0), round, None);
                timeline(c, 0.0, 146.0, 144.0, self.timeline_parts());
                self.plan_rows(c, (0.0, 160.0, 144.0), 4, 24.0);
                c.put(Rect::new(152.0, 120.0, 1.0, 136.0), UiNode::v_divider());
                self.week_block(c, clock);
            }
            WidgetSize::XLarge6x4 => {
                let left = format!("這組還要 {}", minutes_text(self.set_minutes_left()));
                heading(c, (172.0, 0.0, 308.0), round, Some(left));
                timeline(c, 172.0, 27.0, 308.0, self.timeline_parts());
                self.plan_rows(c, (172.0, 37.0, 308.0), 4, 20.0);
                rule(c, 172.0, 124.0, 308.0);
                self.wide_record(c, clock);
            }
            _ => {}
        }
    }

    /// 4×4 右半：今天與最近 7 天。
    fn week_block(&self, c: &mut Canvas, clock: &Clock) {
        let record = self.record(clock);
        if !record.has_any() {
            heading(c, (160.0, 119.0, 144.0), "最近 7 天", None);
            empty_note(c, 160.0, 168.0, 144.0, "完成第一顆番茄後，");
            empty_note(c, 160.0, 186.0, 144.0, "這裡會顯示最近 7 天");
            return;
        }
        let today = format!("今天 {}", minutes_text(record.today.minutes));
        heading(c, (160.0, 119.0, 144.0), today, None);
        week_chart(c, (160.0, 144.0, 144.0), 68.0, &record.week, |d| d.minutes);
        c.put(
            Rect::new(160.0, 238.0, 144.0, 18.0),
            hint(format!("近 7 天 {}", minutes_text(record.week_minutes()))),
        );
    }

    /// 6×4 右側下半：一列統計與最近 7 天。
    fn wide_record(&self, c: &mut Canvas, clock: &Clock) {
        let record = self.record(clock);
        let items = [
            (format!("{} 分", record.today.minutes), "今天專注"),
            (record.today.count.to_string(), "今天完成"),
            (record.streak.to_string(), "連續天數"),
            (format!("{} 分", record.week_minutes() / 7), "每天平均"),
        ];
        stats(c, (172.0, 132.0, 308.0), &items);
        rule(c, 172.0, 179.0, 308.0);
        let any = record.has_any();
        let total = any.then(|| minutes_text(record.week_minutes()));
        heading(c, (172.0, 187.0, 308.0), "最近 7 天", total);
        if any {
            week_chart(c, (172.0, 210.0, 308.0), 72.0, &record.week, |d| d.minutes);
        } else {
            empty_note(
                c,
                172.0,
                232.0,
                308.0,
                "完成第一顆番茄後，這裡會顯示最近 7 天",
            );
        }
    }
}

fn empty_note(c: &mut Canvas, x: f32, y: f32, width: f32, text: &str) {
    let text = label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Tertiary);
    c.put(Rect::new(x, y, width, 17.0), text);
}
