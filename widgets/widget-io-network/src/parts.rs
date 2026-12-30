//! 新尺寸與大卡片共用的版面零件：分隔線、分欄、表格、統計列與窄卡片。
//!
//! 直欄中的列只取內容高度（見 `fit_rows_to_content`），剩餘高度由走勢圖與 `Spacer` 使用。

use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, DataWait, FONT_BODY_MIN_DIP,
    FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP, NO_DATA_TEXT, SemanticColor, UiNode, WidgetSize,
    empty_state,
};

use crate::shared::{
    Flow, FlowHistory, Rate, arrow, colored, column, detail_row, flow_hero, note, row, secondary,
    title,
};

/// 大卡片主要速率的字級 (DIP)：與 2×2 相同，不隨卡片放大。
pub const HERO_DIP: f32 = 28.0;
/// 1×2 與 2×1 的圓環直徑 (DIP)。
pub const SLIM_RING_DIP: f32 = 52.0;

/// 指定字重的單行文字；`ellipsis` 為 `false` 的數值不會被截斷。
pub fn text(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: false,
    }
}

/// 固定高度的留白。
pub const fn pad(dip: f32) -> UiNode {
    // 沒有內容的直欄，高度就是上下內距
    UiNode::VStack {
        gap: 0.0,
        padding: dip / 2.0,
        children: Vec::new(),
    }
}

/// 髮絲分隔線，上下留白相等。
pub fn rule() -> UiNode {
    column(0.0, vec![pad(3.0), UiNode::divider(), pad(3.0)])
}

/// 區塊標題，右側選配補充。
pub fn heading(title: impl Into<String>, trailing: Option<String>) -> UiNode {
    let mut children = vec![
        UiNode::Text {
            content: title.into(),
            size: FONT_SECONDARY_MIN_DIP,
            weight: 600,
            color: SemanticColor::Secondary,
            tabular_nums: true,
            ellipsis: true,
        },
        UiNode::Spacer,
    ];
    children.extend(
        trailing.map(|content| text(content, FONT_CAPTION_MIN_DIP, 500, SemanticColor::Tertiary)),
    );
    row(CARD_GAP_COMPACT_DIP, children)
}

/// 有說明列的走勢圖，佔用同一直欄剩下的高度；說明是最淡的一層，不與數字搶眼。
pub fn chart_block(title: impl Into<String>, trailing: Option<String>, chart: UiNode) -> UiNode {
    let caption = |content| text(content, FONT_CAPTION_MIN_DIP, 500, SemanticColor::Tertiary);
    let mut line = vec![caption(title.into()), UiNode::Spacer];
    line.extend(trailing.map(caption));
    column(3.0, vec![row(CARD_GAP_COMPACT_DIP, line), chart]).with_flex_share(1.0)
}

/// 固定直徑的圓環，水平置中。
pub fn lead(ring: UiNode, dip: f32) -> UiNode {
    // 圓環填滿所在的直欄：以左右的空欄定出高度
    row(
        0.0,
        vec![
            column(0.0, vec![pad(dip)]).with_flex_share(1.0),
            column(0.0, vec![ring]).with_width(dip),
            column(0.0, vec![pad(dip)]).with_flex_share(1.0),
        ],
    )
}

/// 最近幾十秒的雙線走勢與峰值。
pub fn live_chart(history: &FlowHistory, chart: UiNode, rate: impl Fn(u64) -> Rate) -> UiNode {
    chart_block(
        format!("過去 {} 秒", history.window_secs()),
        history
            .peak()
            .map(|peak| format!("峰值 {}", rate(peak).text())),
        chart,
    )
}

/// 過去 15 分鐘的走勢；累積不到 3 分鐘時沒有。
pub fn long_chart(history: &FlowHistory, rate: impl Fn(u64) -> Rate) -> Option<UiNode> {
    history.session.long_chart().map(|(chart, top)| {
        chart_block(
            "過去 15 分鐘",
            Some(format!("峰值 {}", rate(top).text())),
            chart,
        )
    })
}

/// 一個方向從開始顯示以來的平均、最高與累計。
pub fn session_rows(
    history: &FlowHistory,
    lane: usize,
    rate: impl Fn(u64) -> Rate,
) -> [(&'static str, String); 3] {
    let session = &history.session;
    [
        ("平均", rate(session.average(lane)).text()),
        ("最高", rate(session.peak(lane)).text()),
        ("累計", session.total_text(lane)),
    ]
}

/// 一個方向：目前速率在上，統計列在下。
pub fn flow_panel(
    flow: Flow,
    now: &Rate,
    size: f32,
    rows: impl IntoIterator<Item = (&'static str, String)>,
) -> UiNode {
    let mut children = flow_hero(flow, now, size);
    children.extend(
        rows.into_iter()
            .map(|(label, value)| detail_row(label, value)),
    );
    column(3.0, children)
}

/// 等寬並排的直欄。
pub fn halves(gap: f32, columns: impl IntoIterator<Item = UiNode>) -> UiNode {
    row(
        gap,
        columns
            .into_iter()
            .map(|node| node.with_flex_share(1.0))
            .collect(),
    )
}

/// 以垂直細線分開的直欄，佔用同一直欄剩下的高度；`width` 為 0 的欄平分其餘寬度。
pub fn panes(gap: f32, columns: Vec<(f32, Vec<UiNode>)>) -> UiNode {
    let mut children = Vec::with_capacity(columns.len() * 2);
    for (width, nodes) in columns {
        if !children.is_empty() {
            children.push(UiNode::Divider { vertical: true });
        }
        let node = column(CARD_GAP_COMPACT_DIP, nodes);
        children.push(if width > 0.0 {
            node.with_width(width)
        } else {
            node.with_flex_share(1.0)
        });
    }
    row(gap, children).with_flex_share(1.0)
}

/// 「名稱在上、內容在下」的格子，每列 `columns` 格；末列不足時補空欄，欄緣對齊。
pub fn cells(facts: &[(&str, String)], columns: usize) -> UiNode {
    let mut rows = Vec::new();
    for chunk in facts.chunks(columns.max(1)) {
        let mut line: Vec<UiNode> = chunk
            .iter()
            .map(|(label, value)| {
                column(
                    1.0,
                    vec![
                        secondary(*label),
                        UiNode::Text {
                            content: value.clone(),
                            size: FONT_BODY_MIN_DIP,
                            weight: 600,
                            color: SemanticColor::Primary,
                            tabular_nums: true,
                            ellipsis: true,
                        },
                    ],
                )
            })
            .collect();
        line.resize_with(columns, || column(0.0, Vec::new()));
        rows.push(halves(12.0, line));
    }
    column(CARD_GAP_COMPACT_DIP, rows)
}

/// 表格的一格。
pub enum Cell {
    /// 靠左的名稱
    Name(String),
    /// 靠右的數值
    Value(String, SemanticColor),
    /// 比例條
    Bar(f32, SemanticColor),
}

/// 欄寬：正數為比例，負數為固定寬度 (DIP)。
pub type Widths = &'static [f32];

fn table_row(widths: Widths, nodes: Vec<UiNode>) -> UiNode {
    row(
        8.0,
        nodes
            .into_iter()
            .zip(widths)
            .map(|(node, width)| {
                if *width < 0.0 {
                    node.with_width(-width)
                } else {
                    node.with_flex_share(*width)
                }
            })
            .collect(),
    )
}

fn right(node: UiNode) -> UiNode {
    row(0.0, vec![UiNode::Spacer, node])
}

/// 欄位標題與資料列；第一欄靠左，其餘靠右，比例條的欄位標題靠左。
pub fn table(widths: Widths, titles: &[&str], rows: Vec<Vec<Cell>>, gap: f32) -> UiNode {
    table_with_actions(widths, titles, rows, &[], gap)
}

/// 同 [`table`]，第 n 列可以點，送出 `actions[n]`。
pub fn table_with_actions(
    widths: Widths,
    titles: &[&str],
    rows: Vec<Vec<Cell>>,
    actions: &[String],
    gap: f32,
) -> UiNode {
    let bar_column = |i: usize| {
        rows.first()
            .and_then(|cells| cells.get(i))
            .is_some_and(|cell| matches!(cell, Cell::Bar(..)))
    };
    let head = titles
        .iter()
        .enumerate()
        .map(|(i, title)| {
            if i == 0 || bar_column(i) {
                note(*title)
            } else {
                right(note(*title))
            }
        })
        .collect();
    let mut children = vec![table_row(widths, head)];
    children.extend(rows.into_iter().enumerate().map(|(i, cells)| {
        let nodes = cells
            .into_iter()
            .map(|cell| match cell {
                Cell::Name(name) => UiNode::Text {
                    content: name,
                    size: FONT_SECONDARY_MIN_DIP,
                    weight: 600,
                    color: SemanticColor::Primary,
                    tabular_nums: false,
                    ellipsis: true,
                },
                Cell::Value(value, color) => right(text(value, FONT_SECONDARY_MIN_DIP, 500, color)),
                Cell::Bar(ratio, color) => UiNode::ProgressBar {
                    label: String::new(),
                    ratio,
                    value_text: String::new(),
                    color,
                },
            })
            .collect();
        let row = table_row(widths, nodes);
        match actions.get(i) {
            Some(action) => row.clickable(action),
            None => row,
        }
    }));
    column(gap, children)
}

/// 1×2 與 2×1 的卡面。
pub fn slim_card(children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding: CARD_PADDING_SLIM_DIP,
        children,
    }
}

/// 水平置中的節點。
pub fn centered(node: UiNode) -> UiNode {
    row(0.0, vec![UiNode::Spacer, node, UiNode::Spacer])
}

/// 水平置中的一組節點。
pub fn centered_row(mut nodes: Vec<UiNode>) -> UiNode {
    nodes.insert(0, UiNode::Spacer);
    nodes.push(UiNode::Spacer);
    row(2.0, nodes)
}

/// 「名稱 數值」並排成一行，各欄等寬。
pub fn inline_cells(facts: impl IntoIterator<Item = (&'static str, String)>) -> UiNode {
    halves(
        8.0,
        facts.into_iter().map(|(label, value)| {
            row(
                4.0,
                vec![
                    secondary(label),
                    text(value, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Primary),
                    UiNode::Spacer,
                ],
            )
        }),
    )
}

/// 整張卡片沒有資料可顯示的原因。
#[derive(Debug, Clone, Copy)]
pub struct Blank {
    /// 卡片標題；1×2 與 2×1 用 `short`
    pub heading: &'static str,
    pub short: &'static str,
    /// 主程式的圖示名稱
    pub symbol: &'static str,
}

impl Blank {
    /// 等待第一筆資料；等太久時改說拿不到。
    pub fn waiting(self, size: WidgetSize, wait: &DataWait) -> UiNode {
        if wait.label() != NO_DATA_TEXT {
            return self.card(size, wait.label(), None, SemanticColor::Tertiary);
        }
        if size.is_slim() {
            return self.card(size, "無法取得", None, SemanticColor::Tertiary);
        }
        let message = format!("無法取得{}", self.heading);
        let detail = Some("稍後會自動重試");
        self.card(size, &message, detail, SemanticColor::Tertiary)
    }

    /// 標題列以下置中說明原因；`color` 只用在 1×2 與 2×1。
    pub fn card(
        self,
        size: WidgetSize,
        message: &str,
        detail: Option<&str>,
        color: SemanticColor,
    ) -> UiNode {
        if size.is_slim() {
            return slim_notice(size, self.short, message, color);
        }
        UiNode::VStack {
            gap: 0.0,
            padding: CARD_PADDING_DIP,
            children: vec![
                title(self.heading),
                empty_state(size, self.symbol, message, detail, None),
            ],
        }
    }
}

/// 1×2 與 2×1 沒有資料時的說明：上為卡片名稱，下為狀態。1×2 一行放得下四個字。
pub fn slim_notice(size: WidgetSize, name: &str, message: &str, color: SemanticColor) -> UiNode {
    let mut children = vec![
        UiNode::Spacer,
        centered_text(name, SemanticColor::Secondary),
    ];
    if size == WidgetSize::Narrow1x2 {
        let chars: Vec<char> = message.chars().collect();
        children.extend(
            chars
                .chunks(4)
                .map(|line| centered_text(&line.iter().collect::<String>(), color)),
        );
    } else {
        children.push(centered_text(message, color));
    }
    children.push(UiNode::Spacer);
    UiNode::VStack {
        gap: 3.0,
        padding: CARD_PADDING_SLIM_DIP,
        children,
    }
}

fn centered_text(content: &str, color: SemanticColor) -> UiNode {
    colored(format!("[center]{content}"), FONT_SECONDARY_MIN_DIP, color)
}

/// 1×2 與 2×1 的兩個方向：數字為主，走勢圖選配。箭頭與走勢線同色。
pub fn slim_flows(size: WidgetSize, flows: &[(Flow, Rate); 2], chart: Option<UiNode>) -> UiNode {
    if size == WidgetSize::Narrow1x2 {
        let mut children = vec![UiNode::Spacer];
        for (i, (flow, rate)) in flows.iter().enumerate() {
            if i > 0 {
                children.push(if chart.is_some() {
                    pad(4.0)
                } else {
                    column(0.0, vec![pad(7.0), UiNode::divider(), pad(7.0)])
                });
            }
            // 有走勢圖時高度只夠兩行：單位跟在箭頭後面
            if chart.is_none() {
                children.push(centered_row(vec![
                    arrow(*flow, rate),
                    secondary(flow.label),
                ]));
            }
            children.push(centered(text(
                rate.number.clone(),
                20.0,
                600,
                SemanticColor::Primary,
            )));
            let unit = secondary(rate.unit);
            children.push(centered_row(if chart.is_some() {
                vec![arrow(*flow, rate), unit]
            } else {
                vec![unit]
            }));
        }
        if let Some(chart) = chart {
            // 走勢圖使用剩下的高度
            children.remove(0);
            children.push(pad(4.0));
            // 引擎的走勢圖至少 64 DIP 寬：指定寬度才不會超出
            children.push(chart.with_width(52.0));
        } else {
            children.push(UiNode::Spacer);
        }
        return slim_card(children);
    }
    let named = chart.is_none();
    // 數字與單位各有固定的欄寬：兩列的數字右緣、單位左緣都對齊
    let (size, number_width, unit_width) = if named {
        (18.0, 42.0, 34.0)
    } else {
        (15.0, 34.0, 32.0)
    };
    let line = |(flow, rate): &(Flow, Rate)| {
        let mut nodes = vec![arrow(*flow, rate)];
        if named {
            nodes.push(secondary(flow.label));
        }
        nodes.push(UiNode::Spacer);
        let number = text(rate.number.clone(), size, 600, SemanticColor::Primary);
        nodes.push(right(number).with_width(number_width));
        nodes.push(secondary(rate.unit).with_width(unit_width));
        row(if named { 4.0 } else { 2.0 }, nodes)
    };
    let mut lines = vec![UiNode::Spacer, line(&flows[0])];
    lines.push(pad(if named { 2.0 } else { 6.0 }));
    lines.push(line(&flows[1]));
    lines.push(UiNode::Spacer);
    match chart {
        None => slim_card(lines),
        Some(chart) => slim_card(vec![
            row(
                8.0,
                vec![
                    column(0.0, lines).with_width(88.0),
                    column(0.0, vec![chart.with_width(44.0)]).with_width(44.0),
                ],
            )
            .with_flex_share(1.0),
        ]),
    }
}
