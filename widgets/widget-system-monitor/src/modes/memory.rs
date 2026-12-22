//! 記憶體：使用率、可用量、已配置量與系統快取。
//!
//! 焦點永遠是使用率；走勢每 30 秒一點，累積足夠的點之前以其他數據填滿版面。

use deskkit_sdk::{
    MaskedTelemetryBatch, MemoryDetailSnapshot, MemorySnapshot, PerformanceBatch, SemanticColor,
    UiNode, WidgetSize,
};

use crate::shared::{
    History, LABEL_SIZE, Levels, WAITING, bar, card, chart, empty_card, fixed_column, flex_column,
    format_bytes, format_pair, header, hero, meter, note, number, percent, ratio_of,
    read_threshold, ring, row, split_card, spread, stack, stat_row, text, title, trend_block,
};

const HEADING: &str = "記憶體";
/// 走勢取樣間隔：記憶體變化緩慢，60 點涵蓋 30 分鐘才看得出起伏。
const TREND_STEP_MS: u64 = 30_000;
/// 少於此點數不畫圖：一兩個點只會是一條水平線，看起來像壞掉的圖表。
const TREND_MIN_POINTS: usize = 8;
/// 系統已承諾給應用程式的記憶體量（實體記憶體加分頁檔）。
const COMMIT_LABEL: &str = "已配置";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Ring,
    Bar,
    Trend,
}

/// 記憶體模式的狀態。
#[derive(Debug)]
pub struct Memory {
    style: Style,
    high_threshold: f32,
    latest: Option<MemorySnapshot>,
    detail: Option<MemoryDetailSnapshot>,
    history: History,
    last_trend_ms: u64,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            style: Style::Ring,
            high_threshold: 85.0,
            latest: None,
            detail: None,
            history: History::new(),
            last_trend_ms: 0,
        }
    }
}

impl Memory {
    /// 套用一筆設定。
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "memory_display_style" => {
                self.style = match value {
                    "bar" => Style::Bar,
                    "trend" => Style::Trend,
                    _ => Style::Ring,
                };
            }
            "high_threshold" => read_threshold(value, &mut self.high_threshold),
            _ => {}
        }
    }

    /// 收下一筆遙測。
    pub fn telemetry(&mut self, batch: &MaskedTelemetryBatch) {
        let Some(memory) = &batch.memory else {
            return;
        };
        // 以批次時間戳計算，不依賴宿主的取樣頻率；時鐘往回調時立即重新起算
        let due = self.latest.is_none()
            || batch.timestamp_ms < self.last_trend_ms
            || batch.timestamp_ms - self.last_trend_ms >= TREND_STEP_MS;
        if due {
            self.history.push((memory.used_pct / 100.0).clamp(0.0, 1.0));
            self.last_trend_ms = batch.timestamp_ms;
        }
        self.latest = Some(memory.clone());
    }

    /// 收下一筆進階效能資料。
    pub fn performance(&mut self, batch: &PerformanceBatch) {
        if let Some(detail) = &batch.memory_detail {
            self.detail = Some(detail.clone());
        }
    }

    fn levels(&self) -> Levels {
        Levels {
            danger: self.high_threshold,
            warning: self.high_threshold - 10.0,
        }
    }

    /// 走勢點：歷史加上目前讀數作為最右端；點數不足時為 `None`。
    fn trend_points(&self, m: &MemorySnapshot) -> Option<Vec<f32>> {
        let mut points = self.history.to_ordered_vec();
        points.push(whole(m.used_pct));
        (points.len() >= TREND_MIN_POINTS).then_some(points)
    }

    fn trend(&self, m: &MemorySnapshot, grid_lines: u8) -> Option<UiNode> {
        let points = self.trend_points(m)?;
        #[allow(clippy::cast_possible_truncation)]
        let minutes = self.history.len() as u64 * TREND_STEP_MS / 60_000;
        Some(trend_block(
            format!("過去 {minutes} 分鐘"),
            &points,
            self.levels().color(m.used_pct),
            grid_lines,
        ))
    }

    fn focus(&self, m: &MemorySnapshot, size: f32) -> UiNode {
        hero(
            percent(m.used_pct),
            size,
            self.levels().text_color(m.used_pct),
        )
    }

    fn ring(&self, m: &MemorySnapshot, labelled: bool) -> UiNode {
        let value = percent(m.used_pct);
        ring(
            "",
            m.used_pct,
            if labelled {
                format!("{value} 已使用")
            } else {
                value
            },
            self.levels().color(m.used_pct),
        )
    }

    fn usage_bar(&self, m: &MemorySnapshot) -> UiNode {
        bar(m.used_pct / 100.0, self.levels().color(m.used_pct))
    }

    fn pair(m: &MemorySnapshot) -> String {
        format_pair(m.used_bytes, m.total_bytes)
    }

    /// 可用、已配置與快取（沒有資料的項目不出現）。
    fn stats(&self, m: &MemorySnapshot, size: f32) -> Vec<UiNode> {
        let mut rows = vec![stat_row("可用", format_bytes(m.available_bytes), size)];
        if let Some(d) = &self.detail {
            rows.push(stat_row(
                COMMIT_LABEL,
                format_pair(d.committed_bytes, d.commit_limit_bytes),
                size,
            ));
            rows.push(stat_row("快取", format_bytes(d.cached_bytes), size));
        }
        rows
    }

    /// 大尺寸的明細：已配置附橫條，其餘為數據列。
    fn detailed_stats(&self, m: &MemorySnapshot, size: f32) -> Vec<UiNode> {
        let mut rows = Vec::with_capacity(3);
        if let Some(d) = &self.detail {
            let ratio = ratio_of(d.committed_bytes, d.commit_limit_bytes);
            rows.push(meter(
                COMMIT_LABEL,
                format_pair(d.committed_bytes, d.commit_limit_bytes),
                ratio,
                if ratio >= 0.9 {
                    SemanticColor::Danger
                } else {
                    SemanticColor::Accent
                },
                size,
            ));
        }
        rows.push(stat_row("可用", format_bytes(m.available_bytes), size));
        if let Some(d) = &self.detail {
            rows.push(stat_row("快取", format_bytes(d.cached_bytes), size));
        }
        rows
    }

    /// 產生版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize) -> UiNode {
        let Some(m) = &self.latest else {
            return empty_card(HEADING, WAITING);
        };
        match size {
            WidgetSize::Small2x2 => self.render_small(m),
            WidgetSize::Medium4x2 => self.render_medium(m),
            WidgetSize::Large4x4 => self.render_large(m),
            WidgetSize::XLarge6x4 => self.render_wide(m),
        }
    }

    fn render_small(&self, m: &MemorySnapshot) -> UiNode {
        if self.style == Style::Ring {
            return card(
                4.0,
                vec![
                    title(HEADING),
                    self.ring(m, false),
                    text(
                        format!("[center]{}", Self::pair(m)),
                        LABEL_SIZE,
                        400,
                        SemanticColor::Secondary,
                    ),
                ],
            );
        }
        let points = self.trend_points(m).filter(|_| self.style == Style::Trend);
        if let Some(points) = points {
            return card(
                3.0,
                vec![
                    title(HEADING),
                    self.focus(m, 34.0),
                    note(Self::pair(m)),
                    chart(&points, self.levels().color(m.used_pct), 2),
                ],
            );
        }
        card(
            3.0,
            vec![
                title(HEADING),
                self.focus(m, 40.0),
                UiNode::Spacer,
                self.usage_bar(m),
                note(Self::pair(m)),
            ],
        )
    }

    fn render_medium(&self, m: &MemorySnapshot) -> UiNode {
        match self.style {
            Style::Ring => {
                let mut right = vec![
                    title(HEADING),
                    UiNode::Spacer,
                    stat_row("用量", Self::pair(m), LABEL_SIZE),
                ];
                right.extend(self.stats(m, LABEL_SIZE));
                right.push(UiNode::Spacer);
                split_card(
                    20.0,
                    vec![
                        fixed_column(120.0, 0.0, vec![self.ring(m, false)]),
                        flex_column(6.0, right),
                    ],
                )
            }
            Style::Bar => card(
                3.0,
                vec![
                    header(HEADING, Some(Self::pair(m))),
                    self.focus(m, 30.0),
                    self.usage_bar(m),
                    UiNode::Spacer,
                    self.tiles(m),
                ],
            ),
            Style::Trend => {
                let left = vec![
                    title(HEADING),
                    self.focus(m, 40.0),
                    UiNode::Spacer,
                    note(Self::pair(m)),
                ];
                let right = self.trend(m, 3).map_or_else(
                    || {
                        let mut rows = vec![UiNode::Spacer];
                        rows.extend(self.stats(m, LABEL_SIZE));
                        rows.push(UiNode::Spacer);
                        rows
                    },
                    |trend| vec![trend],
                );
                split_card(
                    18.0,
                    vec![fixed_column(100.0, 2.0, left), flex_column(10.0, right)],
                )
            }
        }
    }

    /// 4×2 橫條風格底部的三格明細：標籤在上、數值在下。
    fn tiles(&self, m: &MemorySnapshot) -> UiNode {
        let mut items = vec![("可用", format_bytes(m.available_bytes))];
        if let Some(d) = &self.detail {
            items.push((COMMIT_LABEL, format_bytes(d.committed_bytes)));
            items.push(("快取", format_bytes(d.cached_bytes)));
        }
        row(
            12.0,
            items
                .into_iter()
                .map(|(label, value)| {
                    flex_column(
                        0.0,
                        vec![
                            text(label, 11.5, 400, SemanticColor::Secondary),
                            number(value, 13.0, 600, SemanticColor::Primary),
                        ],
                    )
                })
                .collect(),
        )
    }

    fn render_large(&self, m: &MemorySnapshot) -> UiNode {
        let mut children = vec![header(HEADING, Some(Self::pair(m)))];
        match self.style {
            Style::Ring => children.push(self.ring(m, true).with_value_font_size(36.0)),
            Style::Bar | Style::Trend => {
                children.push(self.focus(m, 46.0));
                let trend = self.trend(m, 3);
                if self.style == Style::Bar || trend.is_none() {
                    children.push(self.usage_bar(m));
                }
                let Some(trend) = trend else {
                    // 走勢還不夠長：明細放大並均分剩餘高度，不留一塊空白
                    children.push(UiNode::divider());
                    children.push(stack(4.0, spread(self.detailed_stats(m, 15.0))));
                    return card(12.0, children);
                };
                children.push(trend);
            }
        }
        children.push(UiNode::divider());
        children.push(stack(9.0, self.detailed_stats(m, 13.0)));
        card(10.0, children)
    }

    fn render_wide(&self, m: &MemorySnapshot) -> UiNode {
        let trend = self.trend(m, 3);
        let mut left = vec![title(HEADING)];
        if self.style == Style::Ring {
            left.push(self.ring(m, true).with_value_font_size(38.0));
            left.push(text(
                format!("[center]{}", Self::pair(m)),
                13.0,
                500,
                SemanticColor::Secondary,
            ));
        } else {
            // 右欄沒有走勢圖撐高時，焦點與右欄明細一樣垂直置中
            if trend.is_none() {
                left.push(UiNode::Spacer);
            }
            left.push(self.focus(m, 54.0));
            if self.style == Style::Bar || trend.is_none() {
                left.push(self.usage_bar(m));
            }
            left.push(note(Self::pair(m)));
            left.push(UiNode::Spacer);
        }
        let right = match trend {
            Some(trend) => vec![
                trend,
                UiNode::divider(),
                stack(9.0, self.detailed_stats(m, 13.0)),
            ],
            // 走勢還不夠長：明細置中並放寬列距，不留半欄空白
            None => vec![
                UiNode::Spacer,
                stack(24.0, self.detailed_stats(m, 14.0)),
                UiNode::Spacer,
            ],
        };
        split_card(
            18.0,
            vec![
                fixed_column(190.0, 6.0, left),
                UiNode::v_divider(),
                flex_column(12.0, right),
            ],
        )
    }
}

/// 目前讀數以整數百分比畫進走勢，看不見的小數變動不會觸發重繪。
fn whole(pct: f32) -> f32 {
    (pct.clamp(0.0, 100.0)).round() / 100.0
}
