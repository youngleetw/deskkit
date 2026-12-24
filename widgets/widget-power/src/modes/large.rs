//! 2×4、4×4 與 6×4 的卡面：主要電量之外，另有走勢、細節與其他裝置各自成區。
//!
//! 圓環與大數字不隨卡片放大，多出來的面積用來放更多資訊；沒有資料的區塊整區不畫，由其他區塊使用空間。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_GAP_TIGHT_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
};

use super::multi_device::{
    compact_block, device_name, icon_rings, level_width, medium_row, percent_column, percent_grid,
    roomy_rows, short_lines, tile, title, trailing,
};
use super::single_device::{Style, big_ring, hero_number, wrapped_title};
use crate::history::{LastCharge, Trend};
use crate::shared::{
    Card, Device, Part, PowerData, bolt, column, duration_text, icon, label, refresh_header, row,
};

/// 分隔線上下的固定留白 (DIP)。
const RULE_GAP_DIP: f32 = 7.0;
/// 一列細節或裝置的高度 (DIP)。
const LINE_DIP: f32 = 21.0;
/// 一格「名稱在上、內容在下」的高度 (DIP)。
const CELL_DIP: f32 = 40.0;
/// 兩行的裝置列 (DIP)。
const ROOMY_DIP: f32 = 41.0;
/// 區塊標題的高度 (DIP)。
const HEADING_DIP: f32 = 19.0;
/// 分隔線連同上下留白的高度 (DIP)。
const RULE_DIP: f32 = 2.0 * RULE_GAP_DIP + 1.0;
/// 走勢圖連同標題的高度 (DIP)。
const CHART_DIP: f32 = HEADING_DIP + 44.0;
/// 標題列連同下方留白之後剩下的高度 (DIP)。
const BODY_DIP: f32 = 304.0 - 18.0 - CARD_GAP_TIGHT_DIP;
/// 單一裝置主要電量區的高度 (DIP)：約為卡片的四分之一，不隨卡片放大。
const HERO_DIP: f32 = 80.0;
/// 6×4 分欄的左右間距 (DIP)。
const COLUMN_GAP_DIP: f32 = 16.0;

/// 「類型」的名稱。
const KIND: &str = "類型";

/// 一項資訊。
struct Fact {
    name: &'static str,
    value: String,
    color: SemanticColor,
    /// 內容旁邊的充電圖示
    charging: bool,
}

impl Fact {
    fn new(name: &'static str, value: impl Into<String>) -> Self {
        Self {
            name,
            value: value.into(),
            color: SemanticColor::Primary,
            charging: false,
        }
    }

    /// 內容文字。
    fn value(&self, weight: u16) -> UiNode {
        label(self.value.clone(), FONT_BODY_MIN_DIP, weight, self.color)
    }

    /// 一行：左為名稱、右為內容。
    fn line(self) -> UiNode {
        let mut children = vec![
            label(self.name, FONT_BODY_MIN_DIP, 400, SemanticColor::Secondary),
            UiNode::Spacer,
        ];
        if self.charging {
            children.push(bolt(FONT_SECONDARY_MIN_DIP));
        }
        children.push(self.value(500));
        row(if self.charging { 4.0 } else { 8.0 }, children)
    }

    /// 一格：上為名稱、下為內容。
    fn cell(self) -> UiNode {
        column(
            0.0,
            vec![
                label(
                    self.name,
                    FONT_SECONDARY_MIN_DIP,
                    400,
                    SemanticColor::Secondary,
                ),
                if self.charging {
                    let icon = bolt(FONT_SECONDARY_MIN_DIP);
                    row(2.0, vec![self.value(600), icon, UiNode::Spacer])
                } else {
                    self.value(600)
                },
            ],
        )
    }
}

/// 毫瓦時寫成瓦時。
fn watt_hours(mwh: f64) -> String {
    format!("{:.1} Wh", mwh / 1_000.0)
}

/// 上次充電的時間；正在充電（狀態已經寫明）或紀錄中沒有充電過時為 `None`。
fn charged_ago(data: &PowerData, dev: &Device) -> Option<String> {
    let charge = data
        .history
        .last_charge(&dev.name, dev.clear_rise())
        .filter(|_| !dev.charging)?;
    Some(match charge {
        LastCharge::HoursAgo(0) => "不到 1 小時前".to_string(),
        LastCharge::HoursAgo(hours) => format!("{hours} 小時前"),
        LastCharge::WithinHours(hours) => format!("{hours} 小時內"),
    })
}

fn last_charge(data: &PowerData, dev: &Device) -> Option<Fact> {
    charged_ago(data, dev).map(|text| Fact::new("上次充電", text))
}

/// 本機電池的細節，重要的在前；剩餘時間寫在狀態裡，這裡不重複。系統沒有提供的項目不列出。
fn host_facts(data: &PowerData, dev: &Device) -> Vec<Fact> {
    let Some(host) = dev.host else {
        return Vec::new();
    };
    let energy = host
        .full_mwh
        .map(|full| f64::from(full) * f64::from(dev.percent) / 100.0);
    let mut facts = Vec::with_capacity(8);
    facts.extend(
        host.health_pct
            .map(|pct| Fact::new("電池健康度", format!("{pct}%"))),
    );
    facts.extend(
        host.cycle_count
            .map(|count| Fact::new("充電循環", format!("{count} 次"))),
    );
    facts.extend(energy.map(|mwh| Fact::new("目前電量", watt_hours(mwh))));
    // 由系統估計的剩餘時間換算，所以寫「約」
    let draw = energy
        .zip(host.remaining_mins.filter(|_| !dev.charging))
        .map(|(mwh, mins)| mwh / 1_000.0 / (f64::from(mins) / 60.0));
    facts.extend(
        draw.filter(|watts| *watts >= 0.5)
            .map(|watts| Fact::new("平均耗電", format!("約 {watts:.0} W"))),
    );
    facts.extend(last_charge(data, dev));
    facts.push(Fact::new(
        "省電模式",
        if host.saver { "已開啟" } else { "未開啟" },
    ));
    facts.extend(
        host.full_mwh
            .map(|mwh| Fact::new("滿電容量", watt_hours(f64::from(mwh)))),
    );
    facts.extend(
        host.designed_mwh
            .map(|mwh| Fact::new("設計容量", watt_hours(f64::from(mwh)))),
    );
    facts
}

/// 耳機的左耳、右耳與充電盒；沒有回報的寫「--」，位置不變。
fn part_facts(data: &PowerData, dev: &Device) -> Vec<Fact> {
    let fact = |part: &Part| {
        let mut fact = Fact::new(part.name, part.text());
        fact.charging = part.charging;
        fact.color = data.part_color(dev, part);
        fact
    };
    dev.parts.iter().flatten().map(fact).collect()
}

/// 無線裝置的細節；分開回報的耳機先列各部位，不必再寫類型。
fn wireless_facts(data: &PowerData, dev: &Device) -> Vec<Fact> {
    let mut facts = part_facts(data, dev);
    if facts.is_empty() {
        facts.push(Fact::new(KIND, dev.kind));
    }
    if !dev.protocol.is_empty() {
        facts.push(Fact::new("連線方式", dev.protocol.clone()));
    }
    facts.extend(last_charge(data, dev));
    facts.push(Fact::new(
        "低電量提醒",
        format!("{}%", data.low_battery_warn),
    ));
    // 不是實測百分比時說明清楚
    facts.extend(dev.precision_note().map(|text| Fact::new("電量讀數", text)));
    facts
}

fn facts(data: &PowerData, dev: &Device) -> Vec<Fact> {
    if dev.host.is_some() {
        host_facts(data, dev)
    } else {
        wireless_facts(data, dev)
    }
}

/// 主要電量區以外的細節：類型已經寫在狀態下方，這裡不重複。
fn hero_facts(data: &PowerData, dev: &Device) -> Vec<Fact> {
    facts(data, dev)
        .into_iter()
        .filter(|fact| fact.name != KIND)
        .collect()
}

/// 各種狀態的台數。
fn counts(data: &PowerData, devices: &[Device]) -> Vec<Fact> {
    let low = devices.iter().filter(|dev| data.is_low(dev)).count();
    let charging = devices.iter().filter(|dev| dev.charging).count();
    let rest = devices.len() - low - charging;
    // 有舊讀數或來源沒說是否在充電時，不能說其餘的都在使用電池
    let certain = devices.iter().all(|dev| dev.charging || dev.on_battery());
    let mut low = Fact::new("電量偏低", format!("{low} 台"));
    if devices.iter().any(|dev| data.is_low(dev)) {
        low.color = SemanticColor::Danger;
    }
    vec![
        low,
        Fact::new("充電中", format!("{charging} 台")),
        Fact::new(
            if certain { "使用電池" } else { "其他" },
            format!("{rest} 台"),
        ),
    ]
}

/// 區塊標題，右側選配補充。
fn heading(text: impl Into<String>, note: Option<String>) -> UiNode {
    let mut children = vec![
        label(text, FONT_SECONDARY_MIN_DIP, 600, SemanticColor::Secondary).with_flex_share(1.0),
    ];
    children
        .extend(note.map(|text| label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Tertiary)));
    row(6.0, children)
}

/// 走勢圖的標題與折線；縱軸固定為 0–100%。
fn chart(card: Card, trend: Trend, of: &str, color: SemanticColor) -> Card {
    let used = (trend.used_pct > 0).then(|| format!("用掉 {}%", trend.used_pct));
    let title = format!("{of}近 {} 小時", trend.hours);
    let line = UiNode::Sparkline {
        points: trend.points,
        secondary: None,
        auto_scale: false,
        color,
    }
    .with_grid_lines(3);
    card.fixed(heading(title, used))
        .pad(3.0)
        .grow(column(0.0, vec![line]), 6.0)
}

/// 走勢圖的顏色：圖與目前的電量同色。
fn chart_for(card: Card, data: &PowerData, dev: &Device, of: &str) -> Card {
    match data.history.trend(&dev.name) {
        Some(trend) => chart(card, trend, of, data.level_color(dev)),
        None => card,
    }
}

/// 髮絲分隔線，上下留白相等；多出來的高度平均分給各分隔線。
fn rule(card: Card) -> Card {
    card.space(1.0)
        .pad(RULE_GAP_DIP)
        .fixed(UiNode::divider())
        .pad(RULE_GAP_DIP)
        .space(1.0)
}

/// 有標題的區塊。
fn section(card: Card, name: &'static str, body: UiNode) -> Card {
    card.fixed(heading(name, None)).pad(3.0).fixed(body)
}

/// 每列 `columns` 個節點，各欄等寬；末列不足時補空欄。
fn grid_rows(nodes: Vec<UiNode>, columns: usize, column_gap: f32, row_gap: f32) -> UiNode {
    let mut rows = Vec::new();
    let mut nodes = nodes.into_iter().peekable();
    while nodes.peek().is_some() {
        let mut cells: Vec<UiNode> = nodes.by_ref().take(columns).collect();
        cells.resize_with(columns, || column(0.0, Vec::new()));
        rows.push(row(
            column_gap,
            cells
                .into_iter()
                .map(|cell| cell.with_flex_share(1.0))
                .collect(),
        ));
    }
    column(row_gap, rows)
}

/// 名稱在上、內容在下的方格。
fn cells(facts: Vec<Fact>, columns: usize, rows: usize) -> UiNode {
    let nodes = facts.into_iter().take(columns * rows).map(Fact::cell);
    grid_rows(nodes.collect(), columns, 12.0, 5.0)
}

/// 名稱在左、內容在右的列，可分成多欄。
fn lines(facts: Vec<Fact>, columns: usize, rows: usize) -> UiNode {
    let nodes = facts.into_iter().take(columns * rows).map(Fact::line);
    grid_rows(nodes.collect(), columns, 20.0, 3.0)
}

/// 還放得下幾列；至少 0、至多 `count`。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn rows_in(height_dip: f32, row_dip: f32, count: usize) -> usize {
    ((height_dip / row_dip).max(0.0) as usize).min(count)
}

/// 主要狀態與一兩行補充；`with_parts` 時耳機各部位的電量也放在這裡。
fn summary(data: &PowerData, dev: &Device, align_right: bool, with_parts: bool) -> UiNode {
    let color = if data.is_low(dev) {
        SemanticColor::Danger
    } else {
        SemanticColor::Primary
    };
    let mut texts = vec![label(data.state(dev), 17.0, 600, color)];
    if let Some(host) = dev.host {
        texts.extend(
            host.remaining_mins
                .filter(|_| !dev.charging)
                .map(|mins| format!("剩餘 {}", duration_text(mins)))
                .map(|text| label(text, FONT_BODY_MIN_DIP, 500, SemanticColor::Secondary)),
        );
    } else if let Some(parts) = data.parts_row(dev).filter(|_| with_parts) {
        texts.push(parts);
    } else {
        texts.push(label(
            dev.kind,
            FONT_BODY_MIN_DIP,
            500,
            SemanticColor::Secondary,
        ));
    }
    if align_right {
        texts = texts
            .into_iter()
            .map(|text| row(0.0, vec![UiNode::Spacer, text]))
            .collect();
    } else if dev.charging {
        let state = texts.remove(0);
        texts.insert(0, row(4.0, vec![state, bolt(15.0), UiNode::Spacer]));
    }
    column(2.0, texts)
}

/// 圓環與狀態並排。
fn ring_summary(data: &PowerData, dev: &Device, ring_dip: f32, with_parts: bool) -> UiNode {
    row(
        16.0,
        vec![
            big_ring(data, dev, 20.0).with_width(ring_dip),
            summary(data, dev, false, with_parts).with_flex_share(1.0),
        ],
    )
}

/// 大數字在左、狀態在右，下方為電量條。
fn number_summary(card: Card, data: &PowerData, dev: &Device) -> Card {
    let mut children = vec![data.percent_node(dev, dev.percent_size(44.0, 170.0))];
    if dev.charging {
        children.push(bolt(20.0));
    }
    children.push(summary(data, dev, true, false).with_flex_share(1.0));
    card.fixed(row(6.0, children)).pad(2.0).fixed(data.bar(dev))
}

/// 一行一部的裝置清單：`status` 時寫狀態，否則畫電量條。
fn device_lines(data: &PowerData, devices: &[Device], status: bool) -> Vec<UiNode> {
    let level_dip = level_width(devices, 52.0);
    devices
        .iter()
        .map(|dev| {
            if !status {
                return medium_row(data, dev, level_dip);
            }
            row(
                6.0,
                vec![
                    icon(dev.icon, 18),
                    device_name(dev).with_flex_share(1.0),
                    data.detail_node(dev, 120.0),
                    trailing(
                        data.percent_node(dev, FONT_BODY_MIN_DIP),
                        level_width(devices, 36.0),
                    ),
                ],
            )
        })
        .collect()
}

/// 「其他裝置」的標題；放不下的台數寫在右側。
fn others_heading(total: usize, shown: usize) -> UiNode {
    let hidden = total - shown;
    heading(
        "其他裝置",
        (hidden > 0).then(|| format!("另有 {hidden} 台")),
    )
}

/// 沒有走勢也沒有其他裝置時的一行說明。
fn trend_hint() -> UiNode {
    label(
        "累積一段時間的電量後會畫出走勢",
        FONT_SECONDARY_MIN_DIP,
        400,
        SemanticColor::Tertiary,
    )
}

/// 單一裝置 2×4：電量、細節與其他裝置由上往下；沒有其他裝置時由走勢或更多細節使用空間。
pub fn single_tall(data: &PowerData, dev: &Device, style: Style) -> Card {
    const HERO_DIP: f32 = 100.0;
    let others = data.others(dev);
    let title = wrapped_title(data, dev, 128.0);
    let mut left = 304.0 - row_count(title.len()) * 18.0 - CARD_GAP_TIGHT_DIP - HERO_DIP;
    let card = Card::new(0.0)
        .fixed(column(0.0, title))
        .pad(CARD_GAP_TIGHT_DIP);
    let mut card = match style {
        Style::Ring => card.rings(row(0.0, vec![big_ring(data, dev, 24.0)]), HERO_DIP),
        Style::Bar => {
            // 與 1×2 相同，圖示與數字置中
            let mut number = vec![
                UiNode::Spacer,
                data.percent_node(
                    dev,
                    dev.percent_size(if dev.charging { 38.0 } else { 40.0 }, 124.0),
                ),
            ];
            if dev.charging {
                number.push(bolt(18.0));
            }
            number.push(UiNode::Spacer);
            let icon = icon(dev.icon, 32);
            card.fixed(row(0.0, vec![UiNode::Spacer, icon, UiNode::Spacer]))
                .fixed(row(4.0, number))
                .fixed(data.bar(dev))
        }
    };

    // 一列只有 128 DIP：名稱縮短，內容才完整
    let mut own = vec![Fact::new("狀態", data.state(dev))];
    if data.is_low(dev) {
        own[0].color = SemanticColor::Danger;
    }
    match dev.host {
        Some(host) => own.extend(
            host.remaining_mins
                .filter(|_| !dev.charging)
                .map(|mins| Fact::new("剩餘", duration_text(mins))),
        ),
        None if dev.parts.is_none() => own.push(Fact::new(KIND, dev.kind)),
        None => {}
    }
    // 「類型」已經在上面
    own.extend(
        facts(data, dev)
            .into_iter()
            .filter(|fact| fact.name != KIND),
    );
    // 分開回報的耳機先留位置給左耳、右耳與充電盒，其他裝置放得下幾台就幾台
    let reserved = if dev.parts.is_some() { 1 } else { 3 };
    let list_dip = if others.is_empty() {
        0.0
    } else {
        RULE_DIP + HEADING_DIP + lines_dip(others.len().min(reserved))
    };
    let trend = others.is_empty() && data.history.trend(&dev.name).is_some();
    let chart_dip = if trend { RULE_DIP + CHART_DIP } else { 0.0 };
    let space = left - list_dip - chart_dip - RULE_DIP;
    let count = rows_in(space, LINE_DIP, own.len()).max(1);
    card = rule(card).fixed(lines(own, 1, count));
    left -= RULE_DIP + lines_dip(count);
    if trend {
        return chart_for(rule(card), data, dev, "");
    }
    if others.is_empty() {
        return card.space(CARD_GAP_TIGHT_DIP);
    }
    let shown = rows_in(left - RULE_DIP - HEADING_DIP, LINE_DIP, others.len()).max(1);
    let list = short_lines(data, &others[..shown]);
    rule(card)
        .fixed(others_heading(others.len(), shown))
        .pad(3.0)
        .fixed(column(2.0, list))
}

/// 單一裝置 4×4：狀態、走勢、這部裝置的細節與其他裝置，各成一區。
pub fn single_large(data: &PowerData, dev: &Device, style: Style) -> Card {
    let others = data.others(dev);
    let has_trend = data.history.trend(&dev.name).is_some();
    let mut own = hero_facts(data, dev);
    if style == Style::Ring && dev.parts.is_some() {
        // 三個部位已經寫在圓環旁邊
        own.drain(..3);
    }
    let card = Card::new(0.0)
        .fixed(refresh_header(data, dev.name.clone(), 304.0))
        .pad(CARD_GAP_TIGHT_DIP);
    let mut card = match style {
        Style::Ring => card.rings(ring_summary(data, dev, HERO_DIP, true), HERO_DIP),
        Style::Bar => number_summary(card, data, dev),
    };
    let mut left = BODY_DIP - HERO_DIP;
    if has_trend {
        card = chart_for(rule(card), data, dev, "");
        left -= RULE_DIP + CHART_DIP;
    }
    if others.is_empty() {
        // 只有這一部：細節一行一項，完整列出
        let count = rows_in(left - RULE_DIP, LINE_DIP, own.len());
        card = rule(card).fixed(lines(own, 1, count));
        if !has_trend {
            card = rule(card).fixed(trend_hint());
        }
        return card.space(CARD_GAP_TIGHT_DIP);
    }
    let (columns, row_dip) = match style {
        Style::Ring => (2, LINE_DIP),
        Style::Bar => (3, CELL_DIP),
    };
    // 其他裝置至少留兩列
    let reserved = RULE_DIP + HEADING_DIP + lines_dip(others.len().min(2));
    let rows = rows_in(
        left - RULE_DIP - reserved,
        row_dip,
        own.len().div_ceil(columns),
    )
    .max(1);
    card = rule(card).fixed(match style {
        Style::Ring => lines(own, columns, rows),
        Style::Bar => cells(own, columns, rows),
    });
    left -= 2.0 * RULE_DIP + row_count(rows) * row_dip + HEADING_DIP;
    let (shown, list) = other_rows(data, &others, left, style == Style::Bar);
    rule(card)
        .fixed(others_heading(others.len(), shown))
        .pad(3.0)
        .fixed(list)
}

/// 其他裝置的清單與列出的台數：全部放得下兩行時寫出狀態，否則一台一行。
fn other_rows(
    data: &PowerData,
    others: &[Device],
    height_dip: f32,
    status: bool,
) -> (usize, UiNode) {
    if row_count(others.len()) * ROOMY_DIP <= height_dip {
        return (others.len(), column(4.0, roomy_rows(data, others)));
    }
    let shown = rows_in(height_dip, LINE_DIP, others.len()).max(1);
    (
        shown,
        column(2.0, device_lines(data, &others[..shown], status)),
    )
}

#[allow(clippy::cast_precision_loss)]
const fn row_count(rows: usize) -> f32 {
    rows as f32
}

/// `rows` 列裝置或細節的高度。
fn lines_dip(rows: usize) -> f32 {
    row_count(rows) * LINE_DIP
}

/// 單一裝置 6×4：圓環為左右兩欄，大數字為上下三帶。
pub fn single_xlarge(data: &PowerData, dev: &Device, style: Style) -> Card {
    let card = Card::new(0.0)
        .fixed(refresh_header(data, dev.name.clone(), 480.0))
        .pad(CARD_GAP_TIGHT_DIP);
    match style {
        Style::Ring => single_columns(card, data, dev),
        Style::Bar => single_bands(card, data, dev),
    }
}

/// 兩欄並以髮絲線分隔；`left_dip` 為左欄寬度。
fn split(card: Card, left: Card, right: Card, left_dip: f32) -> Card {
    card.grow(
        row(
            COLUMN_GAP_DIP,
            vec![
                left.into_column().with_width(left_dip),
                UiNode::v_divider(),
                right.into_column().with_flex_share(1.0),
            ],
        ),
        1_000.0,
    )
}

/// 左欄為這部裝置的狀態與細節，右欄為走勢與其他裝置。
fn single_columns(card: Card, data: &PowerData, dev: &Device) -> Card {
    let others = data.others(dev);
    let has_trend = data.history.trend(&dev.name).is_some();
    let own = hero_facts(data, dev);
    let hero = Card::new(0.0).rings(ring_summary(data, dev, HERO_DIP, false), HERO_DIP);
    if others.len() < 2 && !has_trend {
        // 內容不足以填滿兩欄：左欄只放電量，細節移到右欄並上下置中
        let count = own.len();
        let mut right = Card::new(0.0).space(1.0).fixed(lines(own, 1, count));
        if !others.is_empty() {
            right = rule(right).fixed(others_heading(1, 1)).pad(4.0);
            for other in &others {
                right = right.fixed(detail_block(data, other));
            }
        }
        let right = rule(right).fixed(trend_hint()).space(1.0);
        return split(card, hero.space(1.0), right, 216.0);
    }
    let rows = rows_in(BODY_DIP - HERO_DIP - RULE_DIP, LINE_DIP, own.len());
    let mut left = rule(hero).fixed(lines(own, 1, rows)).space(20.0);
    if !has_trend && rows < 7 {
        left = left.fixed(trend_hint());
    }

    let mut right = Card::new(0.0);
    let mut space = BODY_DIP;
    if has_trend {
        right = chart_for(right, data, dev, "");
        space -= CHART_DIP;
    }
    if !others.is_empty() {
        if has_trend {
            right = rule(right);
            space -= RULE_DIP;
        }
        space -= HEADING_DIP;
        let detailed = row_count(others.len()) * 66.0 <= space;
        let shown = if detailed {
            others.len()
        } else {
            rows_in(space, ROOMY_DIP, others.len()).max(1)
        };
        right = right.fixed(others_heading(others.len(), shown)).pad(4.0);
        let nodes = if detailed {
            others
                .iter()
                .map(|other| detail_block(data, other))
                .collect()
        } else {
            roomy_rows(data, &others[..shown])
        };
        for (i, node) in nodes.into_iter().enumerate() {
            if i > 0 {
                right = right.pad(4.0).space(1.0);
            }
            right = right.fixed(node);
        }
        right = right.space(1.0);
    }
    split(card, left, right, 200.0)
}

/// 上帶為大數字，中帶為整張寬的走勢與細節，下帶為其他裝置。
fn single_bands(card: Card, data: &PowerData, dev: &Device) -> Card {
    let others = data.others(dev);
    let has_trend = data.history.trend(&dev.name).is_some();
    let mut card = number_summary(card, data, dev);
    let own = hero_facts(data, dev);
    let mut space = BODY_DIP - HERO_DIP;
    if has_trend {
        card = chart_for(rule(card), data, dev, "");
        space -= RULE_DIP + CHART_DIP;
    }
    // 沒有走勢時本機的細節可以排兩列
    let columns = own.len().clamp(3, 5);
    let rows = if has_trend {
        1
    } else {
        own.len().div_ceil(columns)
    };
    card = rule(card).fixed(cells(own, columns, rows));
    space -= RULE_DIP + row_count(rows) * CELL_DIP;
    if others.is_empty() {
        return if has_trend {
            card
        } else {
            card.space(24.0).fixed(trend_hint())
        };
    }
    space -= RULE_DIP + HEADING_DIP;
    if !has_trend && row_count(others.len().div_ceil(2)) * ROOMY_DIP <= space {
        return rule(card)
            .fixed(others_heading(others.len(), others.len()))
            .pad(4.0)
            .fixed(grid_rows(roomy_rows(data, &others), 2, 24.0, 6.0));
    }
    let shown = (rows_in(space, LINE_DIP + 2.0, 4).max(1) * 2).min(others.len());
    rule(card)
        .fixed(others_heading(others.len(), shown))
        .pad(3.0)
        .fixed(grid_rows(
            device_lines(data, &others[..shown], false),
            2,
            16.0,
            4.0,
        ))
}

/// 總覽最下方的區塊：有本機電池時為它的細節，否則為各狀態的台數。
fn overview_facts(data: &PowerData, devices: &[Device]) -> (Option<&'static str>, Vec<Fact>) {
    devices
        .iter()
        .find(|dev| dev.host.is_some())
        .map(|host| (Some("本機電池"), host_facts(data, host)))
        .filter(|(_, facts)| facts.len() > 1)
        .unwrap_or_else(|| (None, counts(data, devices)))
}

/// 總覽的走勢圖畫哪一部：本機優先，其次為電量最低而且有紀錄的。
fn charted<'a>(data: &PowerData, devices: &'a [Device]) -> Option<&'a Device> {
    let has_trend = |dev: &&Device| data.history.trend(&dev.name).is_some();
    devices
        .iter()
        .filter(|dev| dev.host.is_some())
        .chain(devices.iter())
        .find(has_trend)
}

fn overview_chart(card: Card, data: &PowerData, devices: &[Device]) -> Card {
    match charted(data, devices) {
        Some(dev) => chart_for(card, data, dev, &format!("{} · ", dev.name)),
        None => card,
    }
}

/// 台數少時的條列區塊：名稱與電量、電量條、類型與狀態。
fn detail_block(data: &PowerData, dev: &Device) -> UiNode {
    let kind = if dev.host.is_some() {
        "筆電"
    } else {
        dev.kind
    };
    column(
        0.0,
        vec![
            row(
                8.0,
                vec![
                    icon(dev.icon, 20),
                    device_name(dev).with_flex_share(1.0),
                    percent_column(data, dev, 17.0, 76.0),
                ],
            ),
            data.bar(dev),
            row(
                8.0,
                vec![
                    label(
                        dev.parts_line(180.0).unwrap_or_else(|| kind.to_string()),
                        FONT_SECONDARY_MIN_DIP,
                        400,
                        SemanticColor::Secondary,
                    )
                    .with_flex_share(1.0),
                    data.status_node(dev, FONT_SECONDARY_MIN_DIP),
                ],
            ),
        ],
    )
}

/// 台數少時的圓環區塊：圓環、名稱與狀態、電量。
fn ring_block(data: &PowerData, dev: &Device) -> UiNode {
    let info = vec![device_name(dev), data.detail_node(dev, 112.0)];
    row(
        12.0,
        vec![
            data.ring(dev, &format!("[{}]", dev.icon)).with_width(52.0),
            column(1.0, info).with_flex_share(1.0),
            percent_column(data, dev, 20.0, 84.0),
        ],
    )
}

/// 裝置電量 4×4：裝置清單、走勢（台數少時）與本機電池三區。
pub fn multi_large(data: &PowerData, devices: &[Device], rings: bool) -> Card {
    let limit = if rings { 5 } else { 6 };
    let shown = &devices[..devices.len().min(limit)];
    let few = shown.len() <= 3;
    let mut card = Card::new(0.0)
        .fixed(title(data, devices.len(), shown.len()))
        .pad(4.0);
    card = match (rings, few) {
        (_, true) => shown.iter().fold(card, |card, dev| {
            let block = if rings {
                ring_block(data, dev)
            } else {
                detail_block(data, dev)
            };
            card.space(1.0).pad(3.0).fixed(block)
        }),
        (false, false) => roomy_rows(data, shown)
            .into_iter()
            .fold(card, |card, node| card.space(1.0).fixed(node)),
        (true, false) => {
            let ringed = &shown[..shown.len().min(4)];
            // 圓環列放不下全部裝置時，清單補上百分比，每一台的電量才都看得到
            let with_percent = devices.len() > ringed.len();
            rule(
                card.space(1.0)
                    .rings(icon_rings(data, ringed, 12.0), 64.0)
                    .fixed(percent_grid(data, ringed, 12.0, 15.0, 304.0)),
            )
            .fixed(column(
                if shown.len() > 4 { 2.0 } else { 5.0 },
                ring_list(data, shown, with_percent),
            ))
        }
    };
    let (name, facts) = overview_facts(data, devices);
    let has_trend = few && charted(data, shown).is_some();
    if has_trend {
        card = overview_chart(rule(card), data, shown);
        if name.is_none() {
            // 狀態已寫在每一台旁邊，台數讓位給走勢
            return card;
        }
    }
    let rows = match shown.len() {
        3 if has_trend => 1,
        2 | 3 => 2,
        4 if !rings => 2,
        _ => 1,
    };
    // 六台時高度只剩一行：改為名稱與內容同一行，只留最重要的兩項
    let facts = if shown.len() > 5 {
        lines(facts, 2, 1)
    } else {
        cells(facts, 3, rows)
    };
    match name {
        Some(name) => section(rule(card), name, facts),
        None => rule(card).fixed(facts),
    }
}

/// 圓環下方同順序的名稱與狀態。
fn ring_list(data: &PowerData, devices: &[Device], with_percent: bool) -> Vec<UiNode> {
    if with_percent {
        return device_lines(data, devices, true);
    }
    devices
        .iter()
        .map(|dev| {
            row(
                8.0,
                vec![
                    icon(dev.icon, 18),
                    device_name(dev).with_flex_share(1.0),
                    data.detail_node(dev, 140.0),
                ],
            )
        })
        .collect()
}

/// 裝置電量 6×4 條列：左欄為裝置清單，右欄為本機電池與走勢；沒有本機電池時裝置分欄排列。
pub fn multi_xlarge_bars(data: &PowerData, devices: &[Device]) -> Card {
    let (name, facts) = overview_facts(data, devices);
    if name.is_none() {
        return wireless_only(data, devices, false);
    }
    if devices.len() <= 4 {
        return list_and_facts(data, devices, false);
    }
    let shown = &devices[..devices.len().min(7)];
    let card = Card::new(0.0)
        .fixed(title(data, devices.len(), shown.len()))
        .pad(CARD_GAP_TIGHT_DIP);
    let mut left = Card::new(0.0);
    for node in roomy_rows(data, shown) {
        left = left.fixed(node).space(1.0);
    }
    let right = host_column(data, shown, name, facts);
    split(card, left, right, 272.0)
}

/// 右欄：本機電池的細節（沒有本機電池時為各狀態的台數），下方為走勢。
fn host_column(
    data: &PowerData,
    shown: &[Device],
    name: Option<&'static str>,
    mut facts: Vec<Fact>,
) -> Card {
    let has_trend = charted(data, shown).is_some();
    if name.is_none() {
        facts.push(Fact::new(
            "低電量提醒",
            format!("{}%", data.low_battery_warn),
        ));
    }
    facts.truncate(if has_trend { 6 } else { 8 });
    let count = facts.len();
    let right = section(
        Card::new(0.0),
        name.unwrap_or("摘要"),
        lines(facts, 1, count),
    );
    if has_trend {
        overview_chart(rule(right), data, shown)
    } else {
        right.space(1.0).fixed(trend_hint())
    }
}

/// 至多四台的 6×4：左欄每台寫出類型與狀態，右欄為本機電池或摘要。
fn list_and_facts(data: &PowerData, devices: &[Device], rings: bool) -> Card {
    let (name, facts) = overview_facts(data, devices);
    let card = Card::new(0.0)
        .fixed(title(data, devices.len(), devices.len()))
        .pad(CARD_GAP_TIGHT_DIP);
    let left = devices.iter().fold(Card::new(0.0), |left, dev| {
        let block = if rings {
            ring_block(data, dev)
        } else {
            detail_block(data, dev)
        };
        left.fixed(block).pad(4.0).space(1.0)
    });
    split(card, left, host_column(data, devices, name, facts), 272.0)
}

/// 裝置電量 6×4 圓環：上帶為圓環與狀態，中帶為走勢，下帶為本機電池；五台以上改為兩列圓環。
pub fn multi_xlarge_rings(data: &PowerData, devices: &[Device]) -> Card {
    let (name, facts) = overview_facts(data, devices);
    if name.is_none() && devices.len() <= 4 {
        return wireless_only(data, devices, true);
    }
    let shown = &devices[..devices.len().min(8)];
    let card = Card::new(0.0)
        .fixed(title(data, devices.len(), shown.len()))
        .pad(CARD_GAP_TIGHT_DIP);
    if shown.len() > 4 {
        let card = shown.chunks(4).fold(card, |card, line| {
            let mut cells: Vec<UiNode> = line.iter().map(|dev| ring_cell(data, dev)).collect();
            cells.resize_with(4, || column(0.0, Vec::new()));
            // 每欄的圓環一樣高，名稱與狀態自然對齊
            card.fixed(row(
                12.0,
                cells
                    .into_iter()
                    .map(|cell| cell.with_flex_share(1.0))
                    .collect(),
            ))
            .space(1.0)
        });
        return rule(card).fixed(cells(facts, 5, 1));
    }
    let caption = |text: String, size, color| label(format!("[center]{text}"), size, 500, color);
    let names = shown
        .iter()
        .map(|dev| caption(dev.name.clone(), FONT_BODY_MIN_DIP, SemanticColor::Primary));
    let states = shown.iter().map(|dev| {
        let text = data
            .low_remaining(dev)
            .map_or_else(|| data.status(dev), |text| format!("電量偏低 · {text}"));
        caption(text, FONT_SECONDARY_MIN_DIP, data.status_color(dev))
    });
    let rings = shown
        .iter()
        .map(|dev| data.ring(dev, &dev.percent_text()).with_flex_share(1.0))
        .collect();
    let has_trend = charted(data, shown).is_some();
    // 沒有走勢時多出來的高度留在圓環上下，圓環不跟著放大
    let (ring_dip, around) = if has_trend { (72.0, 0.0) } else { (84.0, 14.0) };
    let card = card
        .space(around)
        .rings(row(12.0, rings), ring_dip)
        .pad(4.0)
        .fixed(grid_rows(
            names.chain(states).collect(),
            shown.len(),
            12.0,
            1.0,
        ));
    let card = if has_trend {
        overview_chart(rule(card), data, shown)
    } else {
        card.space(around)
    };
    let (columns, rows) = if has_trend { (5, 1) } else { (4, 2) };
    section(rule(card), "本機電池", cells(facts, columns, rows))
}

/// 6×4 五台以上時的一格：小圓環、名稱與一行狀態。
fn ring_cell(data: &PowerData, dev: &Device) -> UiNode {
    let status = data
        .low_remaining(dev)
        .or_else(|| dev.parts_line(111.0).filter(|_| dev.age_mins.is_none()))
        .unwrap_or_else(|| data.state(dev));
    column(
        0.0,
        vec![
            row(
                0.0,
                vec![
                    UiNode::Spacer,
                    data.ring(dev, &dev.percent_text()).with_width(64.0),
                    UiNode::Spacer,
                ],
            ),
            label(
                format!("[center]{}", dev.name),
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Primary,
            ),
            label(
                format!("[center]{status}"),
                FONT_SECONDARY_MIN_DIP,
                400,
                data.status_color(dev),
            ),
        ],
    )
}

/// 沒有本機電池的 6×4：兩三台各佔一欄並列出細節，四台以上為兩欄；最下方為各狀態的台數。
fn wireless_only(data: &PowerData, devices: &[Device], rings: bool) -> Card {
    let shown = &devices[..devices.len().min(8)];
    let card = Card::new(0.0)
        .fixed(title(data, devices.len(), shown.len()))
        .pad(CARD_GAP_TIGHT_DIP);
    let card = if shown.len() <= 3 {
        if charted(data, shown).is_none() {
            // 還沒有走勢：分欄會留下一大塊空白，改為清單與摘要
            return list_and_facts(data, devices, rings);
        }
        let mut columns = Vec::new();
        for dev in shown {
            if !columns.is_empty() {
                columns.push(UiNode::v_divider());
            }
            columns.push(
                device_column(data, dev, rings, shown.len())
                    .into_column()
                    .with_flex_share(1.0),
            );
        }
        let card = card.grow(row(COLUMN_GAP_DIP, columns), 1_000.0);
        if rings {
            // 圓環比大數字高，高度讓給走勢與細節；台數從各欄的狀態就看得出來
            return card;
        }
        card
    } else {
        shown.chunks(2).fold(card, |card, pair| {
            let nodes = pair
                .iter()
                .map(|dev| {
                    if rings {
                        tile(data, dev)
                    } else {
                        compact_block(data, dev)
                    }
                })
                .collect();
            let line = grid_rows(nodes, 2, 24.0, 0.0);
            card.space(2.0).fixed(line).space(2.0)
        })
    };
    rule(card).fixed(cells(counts(data, devices), 3, 1))
}

/// 一部裝置的整欄：電量、走勢與細節；只在有走勢時使用。
fn device_column(data: &PowerData, dev: &Device, rings: bool, count: usize) -> Card {
    let width = if count == 2 { 223.0 } else { 138.0 };
    let name = label(
        dev.name.clone(),
        FONT_BODY_MIN_DIP,
        600,
        SemanticColor::Primary,
    );
    let card = Card::new(0.0)
        .fixed(name)
        .fixed(data.status_node(dev, FONT_SECONDARY_MIN_DIP));
    let card = if rings {
        // 圓環不伸縮，各欄才會排在同一條線上
        let ring = big_ring(data, dev, 15.0).with_width(64.0);
        card.pad(8.0).fixed(row(0.0, vec![ring, UiNode::Spacer]))
    } else {
        card.pad(4.0)
            .fixed(hero_number(data, dev, dev.percent_size(34.0, width)))
            .fixed(data.bar(dev))
    };
    let facts = wireless_facts(data, dev);
    let rows = facts.len().min(3);
    let card = chart_for(card.pad(8.0), data, dev, "")
        .pad(8.0)
        .fixed(lines(facts, 1, rows));
    // 各欄列數不同時補滿，走勢圖才會一樣高
    #[allow(clippy::cast_precision_loss)]
    card.pad((3 - rows) as f32 * LINE_DIP)
}
