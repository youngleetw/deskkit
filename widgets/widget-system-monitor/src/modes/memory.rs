//! 記憶體：使用率、可用量、已配置量與系統快取。
//!
//! 焦點永遠是使用率；走勢在 `4×2` 為 5 分鐘、大尺寸為 30 分鐘，從第一筆資料就開始畫，說明列寫明實際涵蓋的時間。

use deskkit_sdk::{
    MaskedTelemetryBatch, MemoryDetailSnapshot, MemorySnapshot, PerformanceBatch, SemanticColor,
    UiNode, WidgetSize,
};

use crate::history::History;
use crate::shared::{
    Blank, LABEL_SIZE, Levels, bar, card, chart, display_bytes, empty_card, fixed_column,
    flex_column, format_bytes, format_pair, header, hero, meter, note, number, percent, ratio_of,
    read_threshold, ring, row, split_card, stack, stat_row, text, title, trend_block, whole_pct,
};

const HEADING: &str = "記憶體";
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
    /// 小尺寸的走勢
    history: History,
    /// 大尺寸的走勢
    long_history: History,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            style: Style::Ring,
            high_threshold: 85.0,
            latest: None,
            detail: None,
            history: History::minutes(),
            long_history: History::half_hour(),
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

    /// 模式切換後捨棄舊讀數；走勢依時間戳判斷是否還接得上。
    pub fn suspend(&mut self) {
        self.latest = None;
        self.detail = None;
    }

    /// 是否已有可顯示的讀數。
    #[must_use]
    pub const fn has_data(&self) -> bool {
        self.latest.is_some()
    }

    /// 收下一筆遙測；回傳看得見的內容是否改變。
    pub fn telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let Some(memory) = &batch.memory else {
            return false;
        };
        let next = MemorySnapshot {
            used_pct: whole_pct(memory.used_pct),
            used_bytes: display_bytes(memory.used_bytes),
            available_bytes: display_bytes(memory.available_bytes),
            ..memory.clone()
        };
        let scrolled = self.history.record(batch.timestamp_ms, next.used_pct)
            | self.long_history.record(batch.timestamp_ms, next.used_pct);
        let changed = self.latest.as_ref() != Some(&next);
        self.latest = Some(next);
        changed || scrolled
    }

    /// 收下同一批的進階效能資料；回傳看得見的內容是否改變。
    pub fn performance(&mut self, batch: &PerformanceBatch) -> bool {
        let Some(detail) = &batch.memory_detail else {
            return false;
        };
        let next = MemoryDetailSnapshot {
            committed_bytes: display_bytes(detail.committed_bytes),
            commit_limit_bytes: display_bytes(detail.commit_limit_bytes),
            cached_bytes: display_bytes(detail.cached_bytes),
            ..MemoryDetailSnapshot::default()
        };
        let changed = self.detail.as_ref() != Some(&next);
        self.detail = Some(next);
        changed
    }

    fn levels(&self) -> Levels {
        Levels {
            danger: self.high_threshold,
            warning: self.high_threshold - 10.0,
        }
    }

    fn trend(&self, m: &MemorySnapshot, history: &History) -> UiNode {
        trend_block("", history, self.levels().color(m.used_pct), 3)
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
    pub fn render(&self, size: WidgetSize, waiting: &str) -> UiNode {
        self.history.begin_frame(size);
        self.long_history.begin_frame(size);
        let Some(m) = &self.latest else {
            let names = &["可用", COMMIT_LABEL, "快取"];
            let blank = match self.style {
                Style::Ring => Blank::Ring(names),
                Style::Trend => Blank::Chart(names),
                Style::Bar => Blank::Tracks(&[""]),
            };
            return empty_card(size, HEADING, waiting, blank);
        };
        match size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => self.render_small(m),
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
        if self.style == Style::Trend {
            return card(
                3.0,
                vec![
                    title(HEADING),
                    self.focus(m, 34.0),
                    note(Self::pair(m)),
                    chart(&self.history, self.levels().color(m.used_pct), 2),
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
                split_card(
                    18.0,
                    vec![
                        fixed_column(100.0, 2.0, left),
                        flex_column(0.0, vec![self.trend(m, &self.history)]),
                    ],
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
                if self.style == Style::Bar {
                    children.push(self.usage_bar(m));
                }
                children.push(self.trend(m, &self.long_history));
            }
        }
        children.push(UiNode::divider());
        children.push(stack(9.0, self.detailed_stats(m, 13.0)));
        card(10.0, children)
    }

    /// 6×4：左欄為使用率與明細，右欄整欄留給走勢；圓環較高，明細改排在走勢下方。
    fn render_wide(&self, m: &MemorySnapshot) -> UiNode {
        let mut left = vec![title(HEADING)];
        let mut right = vec![self.trend(m, &self.long_history)];
        let details = stack(11.0, self.detailed_stats(m, 13.0));
        if self.style == Style::Ring {
            left.push(self.ring(m, true).with_value_font_size(38.0));
            left.push(text(
                format!("[center]{}", Self::pair(m)),
                13.0,
                500,
                SemanticColor::Secondary,
            ));
            right.push(UiNode::divider());
            right.push(details);
        } else {
            left.push(self.focus(m, 54.0));
            if self.style == Style::Bar {
                left.push(self.usage_bar(m));
            }
            left.push(text(Self::pair(m), 13.0, 400, SemanticColor::Secondary));
            left.push(UiNode::Spacer);
            left.push(details);
        }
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
