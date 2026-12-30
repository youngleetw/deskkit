//! 碼錶：執行中每秒更新，停下來與記下的時間寫到十分之一秒。
//!
//! 按鍵本身不帶時間：動作先記著，宿主在每次點擊後立刻喚醒小工具，由那一次的時間定出開始、
//! 停止與記下的時刻。

#![forbid(unsafe_code)]

use std::fmt::Write as _;

use deskkit_sdk::{
    FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize, host_kv_get, host_kv_set,
};

use crate::canvas::{Canvas, Rect};
use crate::frame::{Face, Key, centered, hint, note};
use crate::sections::{heading, rule};
use crate::shared::{Style, clock_text, label, ratio, row, value};

/// 狀態在隔離 KV 中的鍵名。
pub const STATE_KV_KEY: &str = "timer_stopwatch";
/// 最多記幾段。
const MAX_LAPS: usize = 99;
/// 碼錶最長走到 99:59:59，之後停住。
const MAX_MS: u64 = 360_000_000 - 1;

/// 6×4 至多幾段時，統計放在右欄下方。
const FEW_LAPS: usize = 5;
/// 這時分段列共用的高度，以及一列最高多少 (DIP)。
const LAP_SPACE: f32 = 165.0;
const LAP_PITCH_MAX: f32 = 48.0;

/// 還沒有分段時的說明。
const LAP_HINT: &str = "按旗子記下時間";

/// 已經按下、等著下一次喚醒定時間的動作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Toggle,
    Lap,
}

/// 碼錶。
#[derive(Debug, Default)]
pub struct Stopwatch {
    running: bool,
    /// 停下來以前累計的時間
    banked_ms: u64,
    /// 目前這次開始的時間點
    started_ms: u64,
    /// 每次記下時的累計時間，由舊到新
    laps: Vec<u64>,
    /// 最近一次喚醒的時間點
    now_ms: u64,
    pending: Vec<Pending>,
}

impl Stopwatch {
    /// 從 KV 還原。
    pub fn init(&mut self) {
        if let Some(raw) = host_kv_get(STATE_KV_KEY) {
            let _ = self.restore(&raw);
        }
    }

    /// 是否正在走。
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.running
    }

    /// 累計時間（毫秒）。
    #[must_use]
    pub fn elapsed_ms(&self) -> u64 {
        let live = if self.running {
            self.now_ms.saturating_sub(self.started_ms)
        } else {
            0
        };
        (self.banked_ms + live).min(MAX_MS)
    }

    /// `v1;是否執行;累計 ms;開始時間點 ms;每段的累計 ms(逗號分隔)`。
    #[must_use]
    pub fn wire(&self) -> String {
        let mut laps = String::new();
        for (index, lap) in self.laps.iter().enumerate() {
            let comma = if index > 0 { "," } else { "" };
            let _ = write!(laps, "{comma}{lap}");
        }
        format!(
            "v1;{};{};{};{laps}",
            u8::from(self.running),
            self.banked_ms,
            self.started_ms
        )
    }

    /// 從 KV 還原；看不懂時回傳 `false` 並維持原狀。
    pub fn restore(&mut self, raw: &str) -> bool {
        let parts: Vec<&str> = raw.trim().split(';').collect();
        let number = |index: usize| parts.get(index).and_then(|p| p.trim().parse::<u64>().ok());
        let (Some(&"v1"), Some(running), Some(banked), Some(started)) =
            (parts.first(), number(1), number(2), number(3))
        else {
            return false;
        };
        self.running = running == 1;
        self.banked_ms = banked.min(MAX_MS);
        self.started_ms = started;
        self.now_ms = started;
        self.laps.clear();
        for lap in parts.get(4).into_iter().flat_map(|list| list.split(',')) {
            let previous = self.laps.last().copied().unwrap_or(0);
            if let Some(lap) = lap.trim().parse().ok().filter(|l| *l >= previous) {
                self.laps.push(lap);
            }
        }
        self.laps.truncate(MAX_LAPS);
        true
    }

    fn persist(&self) {
        let _ = host_kv_set(STATE_KV_KEY, &self.wire());
    }

    fn can_reset(&self) -> bool {
        !self.running && (self.banked_ms > 0 || !self.laps.is_empty())
    }

    fn can_lap(&self) -> bool {
        self.running && self.laps.len() < MAX_LAPS
    }

    /// 處理卡片上的動作；不是這個模式的動作回傳 `false`。
    pub fn on_action(&mut self, action: &str) -> bool {
        match action {
            "start_pause" => self.pending.push(Pending::Toggle),
            "lap" if self.can_lap() => self.pending.push(Pending::Lap),
            "reset" if self.can_reset() => {
                self.banked_ms = 0;
                self.laps.clear();
                self.persist();
                return true;
            }
            _ => return false,
        }
        // 時間由緊接著的喚醒定出，那時才重畫
        false
    }

    /// 系統時間被調整了 `step_ms`：開始的時間點跟著移動，已經走過的時間不變。
    pub fn shift_clock(&mut self, step_ms: i64) {
        if self.running {
            self.started_ms = self.started_ms.saturating_add_signed(step_ms);
            self.now_ms = self.now_ms.saturating_add_signed(step_ms);
            self.persist();
        }
    }

    /// 套用等著的動作並推進時間；畫面需要改變時回傳 `true`。
    pub fn on_wakeup(&mut self, now_ms: u64) -> bool {
        let before = self.elapsed_ms();
        if self.running && now_ms < self.now_ms {
            // 系統時間往回調：從目前的時間接著走
            self.banked_ms = before;
            self.started_ms = now_ms;
            self.persist();
        }
        self.now_ms = now_ms;
        let changed = !self.pending.is_empty();
        for action in std::mem::take(&mut self.pending) {
            match action {
                Pending::Toggle if self.running => {
                    self.banked_ms = self.elapsed_ms();
                    self.running = false;
                }
                Pending::Toggle => {
                    self.running = true;
                    self.started_ms = now_ms;
                }
                Pending::Lap if self.can_lap() => self.laps.push(self.elapsed_ms()),
                Pending::Lap => {}
            }
        }
        if changed {
            self.persist();
        }
        changed || before / 1_000 != self.elapsed_ms() / 1_000
    }

    /// 最近一次喚醒後，畫面上的分鐘數下一次改變的時間點；超過一小時且不顯示秒數的尺寸用。
    #[must_use]
    pub fn next_minute_ms(&self) -> u64 {
        self.now_ms + 60_000 - self.elapsed_ms() % 60_000
    }

    /// 目前這一段已經走了多久。
    fn current_ms(&self) -> u64 {
        self.elapsed_ms()
            - self
                .laps
                .last()
                .copied()
                .unwrap_or(0)
                .min(self.elapsed_ms())
    }

    /// 第 `index` 段的長度。
    fn split_ms(&self, index: usize) -> u64 {
        let end = self.laps.get(index).copied().unwrap_or(0);
        let start = index.checked_sub(1).and_then(|i| self.laps.get(i));
        end - start.copied().unwrap_or(0).min(end)
    }

    fn face(&self, size: WidgetSize) -> Face {
        let elapsed = self.elapsed_ms();
        let idle = !self.running && !self.can_reset();
        let status = if idle {
            "按 ▶ 開始".to_string()
        } else {
            self.status(size)
        };
        Face {
            style: Style::Number,
            title: if idle || self.running {
                "碼錶"
            } else {
                "已暫停"
            },
            title_color: SemanticColor::Secondary,
            // 還沒有分段時「這一段」就是全部的時間，不再寫一次
            tag: if self.laps.is_empty() {
                String::new()
            } else {
                status.clone()
            },
            secs: secs(elapsed),
            tenth: (!self.running && !idle).then(|| u8::try_from(elapsed / 100 % 10).unwrap_or(0)),
            ratio: None,
            color: SemanticColor::Accent,
            icon: "[stopwatch]",
            caption: if idle || self.running {
                "碼錶"
            } else {
                "已暫停"
            },
            status,
            second: String::new(),
            length: String::new(),
            running: self.running,
            can_reset: self.can_reset(),
            steppers: None,
            right: Some(Key {
                action: "lap",
                icon: "flag",
                enabled: self.can_lap(),
            }),
        }
    }

    /// 目前這一段的長度；停下來時寫到十分之一秒。
    fn current_text(&self) -> String {
        let current = self.current_ms();
        if self.running {
            clock_text(secs(current))
        } else {
            tenth_text(current)
        }
    }

    /// 狀態行：只寫卡片上別處看不到的事。
    fn status(&self, size: WidgetSize) -> String {
        let count = self.laps.len();
        let slim_hour = size.is_slim() && self.elapsed_ms() >= 3_600_000;
        if count == 0 {
            return match size {
                WidgetSize::Medium4x2 if self.running => LAP_HINT,
                _ if self.running => "計時中",
                _ => "還沒有分段",
            }
            .to_string();
        }
        match size {
            // 旁邊兩列就是這一段與上一段
            WidgetSize::Medium4x2 => format!("共 {count} 段"),
            // 明細區已經有段數與每一段的長度
            WidgetSize::Tall2x4 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                format!("這一段 {}", self.current_text())
            }
            _ if !self.running => format!("共 {count} 段"),
            // 超過一小時的窄卡片每分鐘才更新一次，不寫會變舊的秒數；這一段超過一小時時標題旁也寫不下
            _ if slim_hour || self.current_ms() >= 3_600_000 => format!("第 {} 段", count + 1),
            _ => format!("第 {} 段 {}", count + 1, self.current_text()),
        }
    }

    /// 依尺寸排版；碼錶沒有總長，兩種風格都是大數字。
    #[must_use]
    pub fn render(&self, size: WidgetSize) -> UiNode {
        self.face(size).render(size, |c| match size {
            WidgetSize::Medium4x2 => {
                let Some(last) = self.laps.len().checked_sub(1) else {
                    return;
                };
                let last = tenth_text(self.split_ms(last));
                for (y, name, text, color) in [
                    (46.0, "這一段", self.current_text(), SemanticColor::Primary),
                    (68.0, "上一段", last, SemanticColor::Secondary),
                ] {
                    let cells = vec![note(name), UiNode::Spacer, value(text, 13.0, 500, color)];
                    c.put(Rect::new(148.0, y, 156.0, 20.0), row(6.0, cells));
                }
            }
            WidgetSize::Tall2x4 => self.lap_rows(c, (0.0, 172.0, 128.0), 3, 22.0, false),
            WidgetSize::Large4x4 => {
                self.lap_rows(c, (0.0, 119.0, 304.0), 4, 23.0, true);
                self.summary_line(c, (0.0, 241.0, 304.0));
            }
            // 段數少時統計放在右欄下方，不留三分之二的空白；分段列平分其餘的高度
            WidgetSize::XLarge6x4 => {
                let laps = self.laps.len();
                if (1..=FEW_LAPS).contains(&laps) {
                    #[allow(clippy::cast_precision_loss)] // 最多 5 段
                    let pitch = (LAP_SPACE / laps as f32).floor().min(LAP_PITCH_MAX);
                    self.lap_rows(c, (172.0, 0.0, 308.0), FEW_LAPS, pitch, true);
                    self.summary_grid(c, (172.0, 193.0, 308.0));
                } else {
                    self.lap_rows(c, (172.0, 0.0, 308.0), 10, 28.0, true);
                    self.summary_rows(c, (0.0, 138.0, 140.0));
                }
            }
            _ => {}
        })
    }

    /// 段數、平均與最快；有分段時才用。
    fn summary(&self) -> [(String, &'static str); 3] {
        let count = u64::try_from(self.laps.len()).unwrap_or(0);
        let total = self.laps.last().copied().unwrap_or(0);
        let fastest = (0..self.laps.len()).map(|i| self.split_ms(i)).min();
        [
            (count.to_string(), "段數"),
            (tenth_text(total / count.max(1)), "平均"),
            (tenth_text(fastest.unwrap_or(0)), "最快"),
        ]
    }

    /// 4×4 分段下面的一行統計；高 18。
    fn summary_line(&self, c: &mut Canvas, (x, y, width): (f32, f32, f32)) {
        if self.laps.is_empty() {
            return;
        }
        rule(c, x, y - 6.0, width);
        let cell = width / 3.0;
        let mut left = x;
        for (text, name) in self.summary() {
            let cells = vec![
                note(name),
                value(text, 13.0, 500, SemanticColor::Primary),
                UiNode::Spacer,
            ];
            c.put(Rect::new(left, y, cell, 18.0), row(6.0, cells));
            left += cell;
        }
    }

    /// 6×4 右欄下方的四格統計，兩列兩欄：數值在上、名稱在下；高 108。
    fn summary_grid(&self, c: &mut Canvas, (x, y, width): (f32, f32, f32)) {
        rule(c, x, y, width);
        let slowest = (0..self.laps.len()).map(|i| self.split_ms(i)).max();
        let slowest = (tenth_text(slowest.unwrap_or(0)), "最慢");
        let cell = width / 2.0;
        let cells = self.summary().into_iter().chain([slowest]).enumerate();
        for (index, (text, name)) in cells {
            let left = if index % 2 == 0 { x } else { x + cell };
            let top = y + if index < 2 { 10.0 } else { 62.0 };
            c.put(
                Rect::new(left, top, cell, 29.0),
                value(text, 22.0, 500, SemanticColor::Primary),
            );
            c.put(Rect::new(left, top + 29.0, cell, 17.0), note(name));
        }
    }

    /// 6×4 左欄時間下面的統計，一列一項；每列高 24。
    fn summary_rows(&self, c: &mut Canvas, (x, y, width): (f32, f32, f32)) {
        if self.laps.is_empty() {
            return;
        }
        rule(c, x, y, width);
        let mut top = y + 10.0;
        for (text, name) in self.summary() {
            let cells = vec![
                note(name),
                UiNode::Spacer,
                value(text, 13.0, 500, SemanticColor::Primary),
            ];
            c.put(Rect::new(x, top, width, 24.0), row(6.0, cells));
            top += 24.0;
        }
    }

    /// 最近的 `count` 段，新的在上；只寫編號，最快與最慢用文字標出。
    fn lap_rows(
        &self,
        c: &mut Canvas,
        (x, y, width): (f32, f32, f32),
        count: usize,
        pitch: f32,
        totals: bool,
    ) {
        let laps = self.laps.len();
        if totals {
            // 段數寫在統計列，這裡是兩欄數字的名稱
            heading(c, (x, y, width - 176.0), "分段", None);
            if laps > 0 {
                let right = x + width;
                c.put_right(Rect::new(right - 156.0, y, 64.0, 17.0), hint("累計"));
                c.put_right(Rect::new(right - 72.0, y, 72.0, 17.0), hint("單段"));
            }
        } else {
            let more = (laps > count).then(|| format!("共 {laps} 段"));
            heading(c, (x, y, width), "分段", more);
        }
        let mut top = y + 21.0;
        if laps == 0 && totals {
            // 大卡片還沒有分段：提示放在空白的中央（4×4 到按鍵上緣，6×4 到底）
            let bottom = if y > 0.0 { 262.0 } else { 304.0 };
            let middle = f32::midpoint(top, bottom);
            let icon = value("[flag]", 24.0, 500, SemanticColor::Tertiary);
            let icon = row(0.0, vec![UiNode::Spacer, icon, UiNode::Spacer]);
            c.put(Rect::new(x, middle - 28.0, width, 32.0), icon);
            let text = centered(
                LAP_HINT,
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Secondary,
            );
            c.put(Rect::new(x, middle + 10.0, width, 17.0), text);
            return;
        }
        if laps == 0 {
            let text = label(
                LAP_HINT,
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Tertiary,
            );
            c.put(Rect::new(x, top + 3.0, width, 17.0), text);
            return;
        }
        let order = |index: &usize| self.split_ms(*index);
        let fastest = (0..laps).min_by_key(order);
        let slowest = (0..laps).rev().max_by_key(order);
        for index in (0..laps).rev().take(count) {
            let tag = match (fastest, slowest) {
                _ if laps < 2 => "",
                (Some(i), _) if i == index => "最快",
                (_, Some(i)) if i == index => "最慢",
                _ => "",
            };
            c.put(
                Rect::new(x, top, 24.0, pitch),
                value(
                    (index + 1).to_string(),
                    FONT_SECONDARY_MIN_DIP,
                    500,
                    SemanticColor::Secondary,
                ),
            );
            if !tag.is_empty() {
                c.put(Rect::new(x + 24.0, top, 30.0, pitch), hint(tag));
            }
            let right = x + width;
            if totals {
                // 與最慢的一段相比的長短
                let longest = slowest.map_or(0, |i| self.split_ms(i));
                let color = if tag == "最快" {
                    SemanticColor::Accent
                } else {
                    SemanticColor::Tertiary
                };
                let bar = UiNode::RangeBar {
                    start: ratio(tenths(self.split_ms(index)), tenths(longest)),
                    end: 0.0,
                    marker: None,
                    start_color: color,
                    end_color: color,
                };
                c.put(Rect::new(x + 58.0, top, width - 222.0, pitch), bar);
                c.put_right(
                    Rect::new(right - 156.0, top, 64.0, pitch),
                    value(
                        tenth_text(self.laps[index]),
                        FONT_SECONDARY_MIN_DIP,
                        500,
                        SemanticColor::Tertiary,
                    ),
                );
            }
            c.put_right(
                Rect::new(right - 72.0, top, 72.0, pitch),
                value(
                    tenth_text(self.split_ms(index)),
                    13.0,
                    500,
                    SemanticColor::Primary,
                ),
            );
            top += pitch;
        }
    }
}

fn tenths(ms: u64) -> u32 {
    u32::try_from(ms / 100).unwrap_or(u32::MAX)
}

fn secs(ms: u64) -> u32 {
    u32::try_from(ms / 1_000).unwrap_or(u32::MAX)
}

/// 寫到十分之一秒：`02:10.5`。
fn tenth_text(ms: u64) -> String {
    format!("{}.{}", clock_text(secs(ms)), ms / 100 % 10)
}

#[cfg(test)]
mod tests;
