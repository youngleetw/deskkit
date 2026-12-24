//! 番茄鐘高四格的版面（2×4、4×4、6×4）：計時、這一組的進度、今天與最近 7 天的紀錄、待辦。
//!
//! 紀錄從空白開始：還沒有任何完成的番茄時不畫空的圖表，空間留給這一組的步驟與待辦。

use super::{PomodoroMode, PomodoroPhase, PomodoroStyle, ROUNDS_PER_SET, padded};
use crate::history::{Day, minutes_text};
use crate::modes::todo::TodoMode;
use crate::sections::{divided, facts, heading, label, space, stack, stat, value, week_columns};
use crate::shared::{card_title, column, row};
use deskkit_sdk::{FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize};

/// 一組的步驟數：四次專注，其間三次短休息，最後一次長休息。
const SET_STEPS: usize = 8;
/// 沒有待辦可列時，最多列出接下來的幾步。
const PLAN_STEPS: usize = 4;
/// 高四格卡片的計時圓環直徑 (DIP)；圓環不隨卡片變大。
const RING_4X4_DIP: f32 = 104.0;
/// 6×4 左欄寬 (DIP)。
const SIDE_WIDTH: f32 = 140.0;
/// 6×4 其餘內容的寬度 (DIP)。
const MAIN_WIDTH: f32 = 307.0;

/// 有專注紀錄時的摘要。
struct Record {
    week: [Day; 7],
    today: Day,
    streak: u32,
}

impl Record {
    fn week_minutes(&self) -> u32 {
        self.week.iter().map(|d| d.minutes).sum()
    }

    /// 最近 7 天的專注分鐘數；`name` 與 `note` 為小標題。
    fn chart(&self, height: f32, name: &str, note: Option<String>) -> UiNode {
        week_columns(&self.week, |d| d.minutes, height, heading(name, note))
    }

    /// 小標題寫出今天與這 7 天的時間，不必另外列數字。
    fn titled_chart(&self, height: f32, wide: bool) -> UiNode {
        let total = minutes_text(self.week_minutes());
        let today = minutes_text(self.today.minutes);
        let note = if wide {
            format!("近 7 天 {total}，連續 {} 天", self.streak)
        } else {
            format!("{} 顆", self.today.count)
        };
        self.chart(height, &format!("今天 {today}"), Some(note))
    }

    fn facts(&self, gap: f32) -> UiNode {
        facts(
            gap,
            vec![
                ("今天", minutes_text(self.today.minutes)),
                ("完成", format!("{} 顆", self.today.count)),
                ("連續", format!("{} 天", self.streak)),
                ("近 7 天", minutes_text(self.week_minutes())),
            ],
        )
    }

    /// 一列統計。
    fn strip(&self) -> UiNode {
        row(
            8.0,
            vec![
                stat(self.today.minutes.to_string(), "今天分鐘"),
                stat(self.today.count.to_string(), "今天完成"),
                stat(self.streak.to_string(), "連續天數"),
                stat((self.week_minutes() / 7).to_string(), "每天平均"),
            ],
        )
    }
}

impl PomodoroMode {
    /// 高四格的版面；其他尺寸回傳 `None`。
    pub(super) fn render_tall(&self, size: WidgetSize, todo: &TodoMode) -> Option<UiNode> {
        let node = match (size, self.style) {
            (WidgetSize::Tall2x4, PomodoroStyle::BarMinimal) => self.column_number(),
            (WidgetSize::Tall2x4, _) => self.column_ring(),
            (WidgetSize::Large4x4, PomodoroStyle::RingFocus) => self.large_ring(todo),
            (WidgetSize::Large4x4, PomodoroStyle::BarMinimal) => self.large_number(todo),
            (WidgetSize::Large4x4, PomodoroStyle::Dashboard) => self.large_console(todo),
            (WidgetSize::XLarge6x4, PomodoroStyle::RingFocus) => self.wide_ring(todo),
            (WidgetSize::XLarge6x4, PomodoroStyle::BarMinimal) => self.wide_number(todo),
            (WidgetSize::XLarge6x4, PomodoroStyle::Dashboard) => self.wide_console(todo),
            _ => return None,
        };
        Some(node)
    }

    /// 最近 7 天有完成的番茄時的紀錄。
    fn record(&self) -> Option<Record> {
        let today = self.clock.today()?;
        let week = self.log.week(today);
        week.iter().any(|d| d.count > 0).then(|| Record {
            week,
            today: self.log.on(today),
            streak: self.log.streak(today),
        })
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

    /// 某一步的名稱與分鐘數。
    fn step_info(&self, step: usize) -> (String, u32) {
        let phase = if step == SET_STEPS - 1 {
            PomodoroPhase::LongBreak
        } else if step % 2 == 1 {
            PomodoroPhase::ShortBreak
        } else {
            return (format!("第 {} 輪專注", step / 2 + 1), self.work_minutes);
        };
        let name = if phase == PomodoroPhase::LongBreak {
            "長休息"
        } else {
            "短休息"
        };
        (name.to_string(), phase.duration_secs() / 60)
    }

    /// 這一組從現在到長休息結束還要多久（分鐘，無條件進位）。
    fn set_minutes_left(&self) -> u32 {
        let later: u32 = (self.step() + 1..SET_STEPS)
            .map(|step| self.step_info(step).1)
            .sum();
        self.remaining_secs.div_ceil(60) + later
    }

    /// 接下來的步驟，由目前這一步到這一組結束為止（已經走過的不列）；`total` 時小標題寫這一組還要多久（沒有時間軸的版面）。
    fn next_steps(&self, count: usize, gap: f32, total: bool) -> UiNode {
        let first = self.step();
        let last = (first + count).min(SET_STEPS);
        let mut rows = vec![if total {
            heading("這組還要", Some(minutes_text(self.set_minutes_left())))
        } else {
            heading("接下來", None)
        }];
        rows.extend((first..last).map(|step| self.plan_step(step)));
        column(gap, rows)
    }

    /// 這一組的時間軸：四段專注，走過的填滿，正在進行的依進度填。
    fn timeline(&self) -> UiNode {
        let (done, _) = self.session_dot_states();
        let current = self.step();
        #[allow(clippy::cast_precision_loss)]
        let left = self.remaining_secs as f32 / self.current_phase_duration_secs().max(1) as f32;
        let segments = done.iter().enumerate().map(|(round, done)| {
            let ratio = if *done {
                1.0
            } else if current == round * 2 {
                (1.0 - left).clamp(0.0, 1.0)
            } else {
                0.0
            };
            UiNode::ProgressBar {
                label: String::new(),
                ratio,
                value_text: String::new(),
                color: SemanticColor::Accent,
            }
            .with_flex_share(1.0)
        });
        column(0.0, vec![self.plan_heading(), row(4.0, segments.collect())])
    }

    /// 待辦；沒有待辦時為接下來的幾步。
    fn tasks_or_plan(&self, todo: &TodoMode, count: usize) -> UiNode {
        // 大數字版沒有時間軸
        let total = self.style == PomodoroStyle::BarMinimal;
        Self::task(todo, count).unwrap_or_else(|| self.next_steps(PLAN_STEPS, 4.0, total))
    }

    fn plan_heading(&self) -> UiNode {
        heading(
            format!("第 {}/{ROUNDS_PER_SET} 輪", self.current_round()),
            Some(format!(
                "這組還要 {}",
                minutes_text(self.set_minutes_left())
            )),
        )
    }

    /// 這一組的一步：狀態圖示、名稱與時間。
    fn plan_step(&self, step: usize) -> UiNode {
        let current = self.step();
        let started = self.running || self.remaining_secs < self.current_phase_duration_secs();
        let (dots, _) = self.session_dot_states();
        {
            let (name, minutes) = self.step_info(step);
            // 專注以實際完成的輪數打勾；手動略過的步驟不打勾
            let done = step % 2 == 0 && step < current && dots.get(step / 2) == Some(&true);
            let (icon, icon_color) = if step == current {
                ("[play]", self.phase.color())
            } else if done {
                ("[checkmark]", SemanticColor::Success)
            } else if step % 2 == 1 {
                ("[coffee]", SemanticColor::Tertiary)
            } else {
                ("[stopwatch]", SemanticColor::Tertiary)
            };
            let (color, weight) = if step == current {
                (SemanticColor::Primary, 600)
            } else {
                (SemanticColor::Secondary, 500)
            };
            let time = if step == current && started {
                self.format_mm_ss()
            } else {
                format!("{minutes} 分")
            };
            row(
                6.0,
                vec![
                    value(icon, FONT_SECONDARY_MIN_DIP, 500, icon_color).with_width(14.0),
                    label(name, FONT_BODY_MIN_DIP, weight, color).with_flex_share(1.0),
                    value(time, FONT_SECONDARY_MIN_DIP, weight, color),
                ],
            )
        }
    }

    /// 結束的當地時刻；沒有在計時或不知道時區時為 `None`。
    pub(super) fn ends_at(&self) -> Option<String> {
        let at = self.end_ms.filter(|_| self.running)?;
        Some(format!("{} 結束", self.clock.time_text(at)?))
    }

    /// 目前階段之後的步驟（例如「接下來短休息 5 分鐘」）。
    fn next_text(&self) -> String {
        if self.finished.is_some() {
            return self.next_phase_text();
        }
        let next = (self.step() + 1) % SET_STEPS;
        let (name, minutes) = self.step_info(next);
        let name = if next % 2 == 0 {
            "專注"
        } else {
            name.as_str()
        };
        format!("接下來{name} {minutes} 分鐘")
    }

    fn note(text: impl Into<String>) -> UiNode {
        label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)
    }

    /// 狀態與結束時刻：計時中有時刻可寫時不必再寫總長度。
    fn state_text(&self) -> String {
        self.ends_at().unwrap_or_else(|| self.status_text())
    }

    /// 正在做的一件事：待辦的第一個未完成項目，做完可以直接勾掉。
    fn task(todo: &TodoMode, count: usize) -> Option<UiNode> {
        let mut rows = todo.open_rows(count);
        if rows.is_empty() {
            return None;
        }
        let more = todo.open_count() - rows.len();
        let note = (more > 0).then(|| format!("還有 {more} 項"));
        rows.insert(0, heading(format!("待辦 {}", todo.open_count()), note));
        Some(column(1.0, rows))
    }

    /// 2×4 圓環版：計時在上，下半部為最近 7 天或接下來的步驟。
    fn column_ring(&self) -> UiNode {
        let details = self.record().map_or_else(
            || self.next_steps(PLAN_STEPS, 4.0, true),
            |record| record.titled_chart(44.0, false),
        );
        padded(column(
            0.0,
            vec![
                self.header(false),
                inset_space(),
                column(0.0, vec![self.ring(26.0, 8.0)]).with_flex_share(1.0),
                inset_space(),
                self.column_status(),
                inset_space(),
                self.controls(30.0, 4.0, None),
                inset_space(),
                UiNode::divider(),
                inset_space(),
                details,
            ],
        ))
    }

    /// 2×4 大數字版：一行時間與進度條，下半部為最近 7 天或接下來的步驟。
    fn column_number(&self) -> UiNode {
        let details = self.record().map_or_else(
            || self.next_steps(PLAN_STEPS, 5.0, true),
            |record| record.titled_chart(72.0, false),
        );
        padded(column(
            0.0,
            vec![
                self.header(false),
                UiNode::Spacer,
                self.time_node(44.0),
                self.progress_bar(),
                Self::note(self.state_text()),
                UiNode::Spacer,
                self.controls(30.0, 4.0, None),
                UiNode::Spacer,
                UiNode::divider(),
                UiNode::Spacer,
                details,
            ],
        ))
    }

    /// 圓環在左，狀態、下一步與操作鍵在右（4×4 的計時區）。
    fn timer_row(&self) -> UiNode {
        row(
            16.0,
            vec![
                column(0.0, vec![self.ring(26.0, 8.0)]).with_width(RING_4X4_DIP),
                column(
                    2.0,
                    vec![
                        self.phase_heading(15.0),
                        Self::note(self.status_text()),
                        Self::note(self.ends_at().unwrap_or_else(|| {
                            if self.finished.is_some() {
                                self.completed_text()
                            } else {
                                self.next_text()
                            }
                        })),
                        UiNode::Spacer,
                        self.controls(30.0, 6.0, None),
                    ],
                )
                .with_flex_share(1.0),
            ],
        )
    }

    /// 4×4 圓環版：計時、這一組的時間軸，其下為最近 7 天與待辦。
    fn large_ring(&self, todo: &TodoMode) -> UiNode {
        let mut blocks = vec![self.timer_row(), self.timeline()];
        let tasks = todo.open_count() > 0;
        match self.record() {
            Some(record) => {
                blocks.push(record.titled_chart(if tasks { 36.0 } else { 88.0 }, true));
                blocks.extend(Self::task(todo, 1));
            }
            None => blocks.push(self.tasks_or_plan(todo, 5)),
        }
        self.sections(blocks)
    }

    /// 由上往下的區塊：有紀錄時平均分布填滿卡片，否則靠上排列。
    fn sections(&self, blocks: Vec<UiNode>) -> UiNode {
        let body = if self.record().is_some() {
            divided(blocks)
        } else {
            stack(blocks)
        };
        padded(column(0.0, vec![body]))
    }

    /// 時間在左、操作鍵在右，其下為進度條與兩端的說明（大數字版的計時區）。
    fn number_band(&self, time_size: f32) -> UiNode {
        // 剛結束時狀態就是下一步，右側已經寫了，左側改寫累計的番茄數
        let state = if self.finished.is_some() {
            self.completed_text()
        } else {
            self.state_text()
        };
        column(
            2.0,
            vec![
                row(
                    8.0,
                    vec![
                        self.time_node(time_size),
                        UiNode::Spacer,
                        self.controls(32.0, 6.0, Some(72.0)),
                    ],
                ),
                self.progress_bar(),
                row(
                    8.0,
                    vec![
                        Self::note(state),
                        UiNode::Spacer,
                        Self::note(self.next_text()),
                    ],
                ),
            ],
        )
    }

    /// 4×4 大數字版：時間與進度條，其下為最近 7 天與待辦。
    fn large_number(&self, todo: &TodoMode) -> UiNode {
        let mut blocks = vec![column(4.0, vec![self.header(true), self.number_band(44.0)])];
        let tasks = todo.open_count() > 0;
        match self.record() {
            Some(record) => {
                blocks.push(record.titled_chart(if tasks { 48.0 } else { 118.0 }, true));
                blocks.extend(Self::task(todo, 2));
            }
            None => blocks.push(self.tasks_or_plan(todo, 6)),
        }
        self.sections(blocks)
    }

    /// 4×4 控制台：計時在上，中間左為數字、右為待辦，下為最近 7 天。
    fn large_console(&self, todo: &TodoMode) -> UiNode {
        let mut blocks = vec![self.timer_row()];
        if let Some(record) = self.record() {
            blocks.push(two_columns(record.facts(3.0), self.tasks_or_plan(todo, 3)));
            blocks.push(record.chart(34.0, "最近 7 天的專注分鐘", None));
        } else {
            blocks.push(self.timeline());
            blocks.push(self.tasks_or_plan(todo, 5));
        }
        self.sections(blocks)
    }

    /// 6×4 的左欄：階段、圓環、狀態與操作鍵。
    fn side_timer(&self) -> UiNode {
        column(
            0.0,
            vec![
                card_title(self.title_text()),
                inset_space(),
                column(0.0, vec![self.ring(32.0, 10.0)]).with_flex_share(1.0),
                inset_space(),
                Self::note(format!("[center]{}", self.status_line())),
                Self::note(format!("[center]{}", self.second_line())),
                inset_space(),
                self.controls(32.0, 6.0, None),
            ],
        )
        .with_width(SIDE_WIDTH)
    }

    fn status_line(&self) -> String {
        if self.finished.is_some() {
            self.completed_text()
        } else {
            self.status_text()
        }
    }

    fn second_line(&self) -> String {
        self.ends_at().unwrap_or_else(|| self.next_text())
    }

    /// 6×4 圓環版：左為計時，右為這一組的時間軸、最近 7 天與待辦。
    fn wide_ring(&self, todo: &TodoMode) -> UiNode {
        let mut blocks = vec![self.timeline()];
        let main = if let Some(record) = self.record() {
            blocks.push(record.strip());
            let tasks = Self::task(todo, 2);
            let height = if tasks.is_some() { 56.0 } else { 130.0 };
            let total = minutes_text(record.week_minutes());
            blocks.push(record.chart(height, "最近 7 天", Some(total)));
            blocks.extend(tasks);
            divided(blocks)
        } else {
            blocks.push(self.tasks_or_plan(todo, 8));
            stack(blocks)
        };
        Self::beside(self.side_timer(), main)
    }

    /// 左欄、直線與右側內容。
    fn beside(side: UiNode, main: UiNode) -> UiNode {
        padded(row(
            16.0,
            vec![
                side,
                UiNode::v_divider(),
                column(0.0, vec![main.with_flex_share(1.0)]).with_width(MAIN_WIDTH),
            ],
        ))
    }

    /// 6×4 大數字版：計時橫跨整張卡片，其下左為最近 7 天，右為待辦。
    fn wide_number(&self, todo: &TodoMode) -> UiNode {
        let band = column(4.0, vec![self.header(true), self.number_band(48.0)]);
        let lower = self.tasks_or_plan(todo, 5);
        let lower = match self.record() {
            Some(record) => two_columns(record.titled_chart(104.0, false), lower),
            None => lower,
        };
        self.sections(vec![band, lower])
    }

    /// 6×4 控制台：左為計時，右由上到下為時間軸、數字與待辦、最近 7 天。
    fn wide_console(&self, todo: &TodoMode) -> UiNode {
        let mut blocks = vec![self.timeline()];
        let main = if let Some(record) = self.record() {
            blocks.push(two_columns(record.facts(6.0), self.tasks_or_plan(todo, 4)));
            blocks.push(record.chart(76.0, "最近 7 天的專注分鐘", None));
            divided(blocks)
        } else {
            blocks.push(self.tasks_or_plan(todo, 8));
            stack(blocks)
        };
        Self::beside(self.side_timer(), main)
    }
}

/// 等寬兩欄，中間以細線區隔。
fn two_columns(left: UiNode, right: UiNode) -> UiNode {
    row(
        12.0,
        vec![
            left.with_flex_share(1.0),
            UiNode::v_divider(),
            right.with_flex_share(1.0),
        ],
    )
}

/// 固定的小間距 (8 DIP)。
fn inset_space() -> UiNode {
    space(8.0)
}
