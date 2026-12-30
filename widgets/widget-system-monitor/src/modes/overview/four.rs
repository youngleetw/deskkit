//! 四環：處理器、記憶體、顯示卡與磁碟同樣大小、同一個顏色，負載偏高的那一環才變色（門檻與其他風格相同）。
//!
//! 沒有顯示卡或讀不到磁碟時少一環，不補空的圓環。

use deskkit_sdk::{FONT_CAPTION_MIN_DIP, SemanticColor, UiNode, WidgetSize};

use super::{ChartStyle, Metric, Overview, Reading};
use crate::history::visible_slots;
use crate::ranking::{Shape, SortBy};
use crate::shared::{
    LABEL_SIZE, card, centered, fixed_column, flex_column, format_bytes, format_pair, note,
    percent, plain_trend, ring, row, section_card, slim_card, spread, stack, title,
};

/// 磁碟這一項的名稱。
pub(super) const DISK: &str = "磁碟";

/// 固定高度的一行：中文比英文高一點，不固定時「磁碟」那一環會比其他環高。
fn even_line(size: f32, line: UiNode) -> UiNode {
    let rod = fixed_column(
        0.0,
        (size * 1.4).ceil(),
        vec![UiNode::Spacer, UiNode::Spacer],
    );
    row(0.0, vec![rod, flex_column(0.0, vec![line])])
}

impl Overview {
    /// 是否為四環風格（只有它需要磁碟的資料）。
    pub(super) fn is_four(&self) -> bool {
        self.style == ChartStyle::Four
    }

    /// 系統磁碟的用量；第一個磁碟就是系統磁碟，不把幾個磁碟加在一起。
    pub(super) fn disk_metric(&self) -> Option<Metric<'_>> {
        let disk: &Reading = self.disk.as_ref()?;
        let free = format!("剩 {}", format_bytes(disk.total.saturating_sub(disk.used)));
        Some(Metric {
            name: DISK,
            detail: format_pair(disk.used, disk.total),
            long_detail: String::new(),
            short: vec![free.clone()],
            facts: vec![("用量", format_pair(disk.used, disk.total)), ("可用", free)],
            pct: disk.pct,
            history: &self.disk_history,
        })
    }

    fn four_ring(&self, m: &Metric, value: String, diameter: f32, font: f32, line: f32) -> UiNode {
        ring("", m.pct, value, self.levels().color(m.pct))
            .with_value_font_size(font)
            .with_stroke_width(line)
            .with_width(diameter)
    }

    /// 圓環置中，名稱在下面；`words` 為名稱底下的一行補充。
    fn four_cell(
        &self,
        m: &Metric,
        (diameter, font, line): (f32, f32, f32),
        words: Option<&str>,
    ) -> UiNode {
        let ring = self.four_ring(m, percent(m.pct), diameter, font, line);
        let mut lines = vec![
            row(0.0, vec![UiNode::Spacer, ring, UiNode::Spacer]),
            even_line(
                LABEL_SIZE,
                centered(m.name, LABEL_SIZE, 600, SemanticColor::Secondary),
            ),
        ];
        if let Some(words) = words {
            // 讀不到明細時保留那一行：各環的大小與基線才一致
            let words = if words.is_empty() { " " } else { words };
            lines.push(even_line(
                FONT_CAPTION_MIN_DIP,
                centered(words, FONT_CAPTION_MIN_DIP, 400, SemanticColor::Secondary),
            ));
        }
        flex_column(1.0, lines)
    }

    /// 兩欄兩列的圓環。
    fn four_grid(&self, metrics: &[Metric], cell: (f32, f32, f32), detail: bool) -> Vec<UiNode> {
        metrics
            .chunks(2)
            .map(|pair| {
                let cells = pair
                    .iter()
                    .map(|m| self.four_cell(m, cell, detail.then(|| m.brief())))
                    .collect();
                row(8.0, cells)
            })
            .collect()
    }

    /// 4×2：圓環並排，名稱與一行明細在下面。
    pub(super) fn medium_rings(&self, metrics: &[Metric], diameter: f32) -> UiNode {
        let cells = metrics
            .iter()
            .map(|m| self.four_cell(m, (diameter, 17.0, 6.0), Some(m.brief())))
            .collect();
        card(0.0, vec![UiNode::Spacer, row(8.0, cells), UiNode::Spacer])
    }

    pub(super) fn render_four(&self, size: WidgetSize, metrics: &[Metric]) -> UiNode {
        match size {
            // 直條放不下四個讀得清楚的圓環：處理器與記憶體
            WidgetSize::Narrow1x2 => {
                let cells = metrics
                    .iter()
                    .take(2)
                    .map(|m| self.four_cell(m, (46.0, LABEL_SIZE, 4.0), None))
                    .collect();
                slim_card(0.0, spread(cells))
            }
            WidgetSize::Short2x1 => {
                let cells = metrics
                    .iter()
                    .map(|m| {
                        // 內徑只放得下數字，單位省略
                        let value = format!("{:.0}", m.pct);
                        let ring = self.four_ring(m, value, 32.0, FONT_CAPTION_MIN_DIP, 3.0);
                        let name =
                            centered(m.name, FONT_CAPTION_MIN_DIP, 600, SemanticColor::Secondary);
                        fixed_column(32.0, 1.0, vec![ring, even_line(FONT_CAPTION_MIN_DIP, name)])
                    })
                    .collect();
                slim_card(0.0, vec![row(0.0, spread(cells))])
            }
            WidgetSize::Small2x2 => card(
                0.0,
                spread(self.four_grid(metrics, (46.0, LABEL_SIZE, 4.0), false)),
            ),
            WidgetSize::Medium4x2 => self.medium_rings(metrics, 70.0),
            WidgetSize::Tall2x4 => {
                let rows = metrics
                    .iter()
                    .map(|m| {
                        let ring = self.four_ring(m, percent(m.pct), 44.0, LABEL_SIZE, 4.0);
                        let mut words = vec![title(m.name)];
                        words.extend(m.short.first().map(note));
                        row(10.0, vec![ring, flex_column(0.0, words)])
                    })
                    .collect();
                match self.top(SortBy::Cpu, 4, Shape::Names) {
                    Some(top) => section_card(vec![stack(4.0, rows), top]),
                    None => card(0.0, spread(rows)),
                }
            }
            WidgetSize::Large4x4 => {
                let mut blocks = vec![stack(
                    10.0,
                    self.four_grid(metrics, (82.0, 20.0, 7.0), true),
                )];
                blocks.push(row(12.0, self.four_trends(metrics)));
                section_card(blocks)
            }
            WidgetSize::XLarge6x4 => self.four_wide(metrics),
        }
    }

    /// 會變動的幾項各一張小走勢圖，等寬；磁碟用量幾乎不動，不畫走勢。
    fn four_trends(&self, metrics: &[Metric]) -> Vec<UiNode> {
        metrics
            .iter()
            .filter(|m| m.name != DISK)
            .map(|m| {
                m.history.show_last(visible_slots(WidgetSize::Small2x2));
                flex_column(
                    0.0,
                    vec![plain_trend(
                        &format!("{} · ", m.name),
                        m.history,
                        self.levels().color(m.pct),
                    )],
                )
            })
            .collect()
    }

    /// 6×4：四環一列附完整明細，中間為走勢，下方為兩份排行。
    fn four_wide(&self, metrics: &[Metric]) -> UiNode {
        let cells = metrics
            .iter()
            .map(|m| self.four_cell(m, (64.0, 16.0, 5.5), Some(&m.detail)))
            .collect();
        let mut blocks = vec![row(8.0, cells), row(16.0, self.four_trends(metrics))];
        blocks.extend(self.both_tops(5, Shape::Counted, 24.0));
        section_card(blocks)
    }
}
