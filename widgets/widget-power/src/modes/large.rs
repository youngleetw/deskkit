//! 2×4、4×4 與 6×4 的卡面：主要電量之外，另有走勢、細節與其他裝置各自成區。
//!
//! 多出來的面積用來放更多資訊；沒有資料的區塊整區不畫，由其他區塊使用空間。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_GAP_TIGHT_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
};

use super::Style;
use super::columns::column_trends;
use super::graphs::{HEALTH_TINT, beside, cell, nested_one};
use super::multi_device::{
    centered_percent, compact_block, device_name, level_width, medium_row, percent_column,
    roomy_rows, short_lines, title, trailing,
};
use super::single_device::{big_ring, fit_size, hero_number, wrapped_title};
use crate::history::{LastCharge, Trend};
use crate::shared::{
    Card, Device, Part, PowerData, bolt, center, column, duration_text, icon, label,
    refresh_header, row, text_width, wrap_name_anywhere,
};

/// 分隔線上下的固定留白 (DIP)。
const RULE_GAP_DIP: f32 = 7.0;
/// 一列細節或裝置的高度 (DIP)。
pub(super) const LINE_DIP: f32 = 21.0;
/// 一格「名稱在上、內容在下」的高度 (DIP)。
const CELL_DIP: f32 = 40.0;
/// 兩行的裝置列 (DIP)。
const ROOMY_DIP: f32 = 41.0;
/// 區塊標題的高度 (DIP)。
pub(super) const HEADING_DIP: f32 = 19.0;
/// 右欄其他裝置之間的留白 (DIP)：完整的區塊與兩行的裝置列。
const BLOCK_GAP_DIP: f32 = 4.0;
const ROW_GAP_DIP: f32 = 1.5;
/// 分隔線連同上下留白的高度 (DIP)。
pub(super) const RULE_DIP: f32 = 2.0 * RULE_GAP_DIP + 1.0;
/// 走勢圖連同標題的高度 (DIP)。
pub(super) const CHART_DIP: f32 = HEADING_DIP + 44.0;
/// 標題列連同下方留白之後剩下的高度 (DIP)。
pub(super) const BODY_DIP: f32 = 304.0 - 18.0 - CARD_GAP_TIGHT_DIP;
/// 單一裝置主要電量區的高度 (DIP)：約為卡片的四分之一。
const HERO_DIP: f32 = 80.0;
/// 4×4 還沒有走勢時，圓環最大可以用到的高度 (DIP)。
const HERO_MAX_DIP: f32 = 124.0;
/// 單一裝置的直條最高多少 (DIP)：再高的話，電量低時像一塊沒載入的灰底。
const CELL_MAX_DIP: f32 = 96.0;
/// 6×4 單一裝置左欄的圓環 (DIP)；有沒有走勢都一樣大。
const COLUMN_RING_DIP: f32 = 150.0;
/// 同上，百分比寫在圖形下方時。
const COLUMN_GRAPH_DIP: f32 = 140.0;
/// 條列區塊的高度 (DIP)：名稱、電量條與狀態。
const BLOCK_DIP: f32 = 62.0;
/// 左、右、盒三欄電量條的高度 (DIP)。
const PARTS_DIP: f32 = 28.0;
/// 6×4 左欄清單的寬度 (DIP)。
const LIST_DIP: f32 = 272.0;
/// 6×4 分欄的左右間距 (DIP)。
const COLUMN_GAP_DIP: f32 = 16.0;

/// 「類型」與「電池健康度」的名稱。
const KIND: &str = "類型";
const HEALTH: &str = "電池健康度";

/// 一項資訊。
pub(super) struct Fact {
    name: &'static str,
    value: String,
    color: SemanticColor,
    /// 名稱的顏色；耳機各部位與同心圓的圈同色
    tint: SemanticColor,
    /// 內容旁邊的充電圖示
    charging: bool,
}

impl Fact {
    fn new(name: &'static str, value: impl Into<String>) -> Self {
        Self {
            name,
            value: value.into(),
            color: SemanticColor::Primary,
            tint: SemanticColor::Secondary,
            charging: false,
        }
    }

    /// 名稱與內容上下排列時，都放得進 `width_dip`。
    fn fits(&self, width_dip: f32) -> bool {
        text_width(self.name, FONT_SECONDARY_MIN_DIP) <= width_dip
            && text_width(&self.value, FONT_BODY_MIN_DIP) + 2.0 <= width_dip
    }

    /// 內容文字。
    fn value(&self, weight: u16) -> UiNode {
        label(self.value.clone(), FONT_BODY_MIN_DIP, weight, self.color)
    }

    /// 一行：左為名稱、右為內容。
    fn line(self) -> UiNode {
        let mut children = vec![
            label(self.name, FONT_BODY_MIN_DIP, 400, self.tint),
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
                label(self.name, FONT_SECONDARY_MIN_DIP, 400, self.tint),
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
pub(super) fn charged_ago(data: &PowerData, dev: &Device) -> Option<String> {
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
            .map(|pct| Fact::new(HEALTH, format!("{pct}%"))),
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

/// 4×2 電量條下方的三格細節。
pub(super) fn medium_facts(data: &PowerData, dev: &Device) -> UiNode {
    cells(facts(data, dev), 3, 1)
}

/// 4×2 右側至多 `rows` 行細節；分開回報的耳機已經寫出各部位，為 `None`。別處沒有寫類型時 `kind` 為真。
pub(super) fn side_facts(
    data: &PowerData,
    dev: &Device,
    width_dip: f32,
    rows: usize,
    kind: bool,
) -> Option<UiNode> {
    let mut own = facts(data, dev);
    own.retain(|fact| kind || fact.name != KIND);
    own.retain(|fact| {
        let name = text_width(fact.name, FONT_BODY_MIN_DIP);
        name + text_width(&fact.value, FONT_BODY_MIN_DIP) + 12.0 <= width_dip
    });
    (dev.parts.is_none() && !own.is_empty()).then(|| lines(own, 1, rows))
}

/// 主要電量區以外的細節：類型已經寫在狀態下方，這裡不重複。
fn hero_facts(data: &PowerData, dev: &Device) -> Vec<Fact> {
    facts(data, dev)
        .into_iter()
        .filter(|fact| fact.name != KIND)
        .collect()
}

/// 各種狀態的台數；沒有的狀態不列。
pub(super) fn counts(data: &PowerData, devices: &[Device]) -> Vec<Fact> {
    let low = devices.iter().filter(|dev| data.is_low(dev)).count();
    let charging = devices.iter().filter(|dev| dev.charging).count();
    let rest = devices.len() - low - charging;
    if rest == devices.len()
        && let Some(first) = devices.first().filter(|dev| dev.age_mins.is_some())
        && !first.protocol.is_empty()
        && devices.iter().all(|dev| dev.protocol == first.protocol)
    {
        // 全部是舊讀數：不知道現在的狀態，改寫怎麼連線
        return vec![Fact::new("連線方式", first.protocol.clone())];
    }
    // 有舊讀數或來源沒說是否在充電時，不能說其餘的都在使用電池
    let certain = devices.iter().all(|dev| dev.charging || dev.on_battery());
    let mut low = Fact::new("電量偏低", format!("{low} 台"));
    if devices.iter().any(|dev| data.is_low(dev)) {
        low.color = SemanticColor::Danger;
    }
    let charging = Fact::new("充電中", format!("{charging} 台"));
    let rest = Fact::new(
        if certain { "使用電池" } else { "其他" },
        format!("{rest} 台"),
    );
    [low, charging, rest]
        .into_iter()
        .filter(|fact| fact.value != "0 台")
        .collect()
}

/// 區塊標題，右側選配補充。
pub(super) fn heading(text: impl Into<String>, note: Option<String>) -> UiNode {
    let mut children = vec![
        label(text, FONT_SECONDARY_MIN_DIP, 600, SemanticColor::Secondary).with_flex_share(1.0),
    ];
    children.extend(
        note.map(|text| label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
    );
    row(6.0, children)
}

/// 這段時間用掉的電量；沒有用掉時為 `None`。
pub(super) fn used_text(trend: &Trend) -> Option<String> {
    (trend.used_pct > 0).then(|| format!("用掉 {}%", trend.used_pct))
}

/// 走勢的折線；縱軸固定為 0–100%。
pub(super) fn trend_line(trend: Trend, color: SemanticColor) -> UiNode {
    let line = UiNode::Sparkline {
        points: trend.points,
        secondary: None,
        auto_scale: false,
        color,
    };
    column(0.0, vec![line.with_grid_lines(3)])
}

/// 走勢圖的標題與折線。
fn chart(card: Card, trend: Trend, of: &str, color: SemanticColor) -> Card {
    let title = format!("{of}近 {} 小時", trend.hours);
    card.fixed(heading(title, used_text(&trend)))
        .pad(3.0)
        .grow(trend_line(trend, color), 6.0)
}

/// 走勢圖的顏色：圖與目前的電量同色。
pub(super) fn chart_for(card: Card, data: &PowerData, dev: &Device, of: &str) -> Card {
    match data.trend(dev) {
        Some(trend) => chart(card, trend, of, data.level_color(dev)),
        None => card,
    }
}

/// 髮絲分隔線，上下留白相等；多出來的高度平均分給各分隔線。
pub(super) fn rule(card: Card) -> Card {
    card.space(1.0)
        .pad(RULE_GAP_DIP)
        .fixed(UiNode::divider())
        .pad(RULE_GAP_DIP)
        .space(1.0)
}

/// 有標題的區塊。
pub(super) fn section(card: Card, name: &'static str, body: UiNode) -> Card {
    card.fixed(heading(name, None)).pad(3.0).fixed(body)
}

/// 每列 `columns` 個節點，各欄等寬；末列不足時補空欄。
pub(super) fn grid_rows(
    nodes: Vec<UiNode>,
    columns: usize,
    column_gap: f32,
    row_gap: f32,
) -> UiNode {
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
pub(super) fn cells(facts: Vec<Fact>, columns: usize, rows: usize) -> UiNode {
    let nodes = facts.into_iter().take(columns * rows).map(Fact::cell);
    grid_rows(nodes.collect(), columns, 12.0, 5.0)
}

/// 名稱在左、內容在右的列，可分成多欄。
pub(super) fn lines(facts: Vec<Fact>, columns: usize, rows: usize) -> UiNode {
    let nodes = facts.into_iter().take(columns * rows).map(Fact::line);
    grid_rows(nodes.collect(), columns, 20.0, 3.0)
}

/// 一行一項的細節，把 `height_dip` 用到正常的行距為止。
fn airy_lines(facts: Vec<Fact>, height_dip: f32) -> UiNode {
    let nodes: Vec<UiNode> = facts.into_iter().map(Fact::line).collect();
    let count = row_count(nodes.len()).max(1.0);
    let extra = (height_dip / count - LINE_DIP).clamp(0.0, 7.0);
    column(3.0 + extra, nodes)
}

/// 還放得下幾列；至少 0、至多 `count`。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(super) fn rows_in(height_dip: f32, row_dip: f32, count: usize) -> usize {
    ((height_dip / row_dip).max(0.0) as usize).min(count)
}

/// 主要狀態的顏色。
fn state_color(data: &PowerData, dev: &Device) -> SemanticColor {
    if data.is_low(dev) {
        SemanticColor::Danger
    } else {
        SemanticColor::Primary
    }
}

/// 狀態下方的一行：本機的剩餘時間，其他裝置為類型（下方的細節已經有類型時 `kind` 為假）。
fn state_note(dev: &Device, kind: bool) -> Option<String> {
    match dev.host {
        Some(host) => host
            .remaining_mins
            .filter(|_| !dev.charging)
            .map(|mins| format!("剩餘 {}", duration_text(mins))),
        None => kind.then(|| dev.kind.to_string()),
    }
}

/// 主要狀態與一行補充。
fn summary(data: &PowerData, dev: &Device, align_right: bool, kind: bool) -> UiNode {
    let mut texts = vec![label(data.state(dev), 17.0, 600, state_color(data, dev))];
    texts.extend(
        state_note(dev, kind)
            .map(|text| label(text, FONT_BODY_MIN_DIP, 500, SemanticColor::Secondary)),
    );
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

/// 圖形與狀態並排；分開回報的耳機在狀態下方列出各部位。`kind` 見 [`state_note`]。
fn graph_summary(data: &PowerData, dev: &Device, style: Style, dip: f32, kind: bool) -> UiNode {
    let graph = match style {
        Style::Concentric => nested_one(data, dev, dip, true),
        Style::Columns => cell(data, dev, (dip * 0.46).round(), dip),
        _ => return ring_summary(data, dev, dip, kind),
    };
    let tinted = style == Style::Concentric;
    let mut info = beside(data, dev, 24.0, tinted);
    if !kind && dev.host.is_none() {
        // 電量與狀態之後是類型
        info.truncate(2);
    }
    let info = column(1.0, info);
    row(18.0, vec![graph, info.with_flex_share(1.0)])
}

/// [`graph_summary`] 的圓環：百分比寫在圓環中央。
fn ring_summary(data: &PowerData, dev: &Device, ring_dip: f32, kind: bool) -> UiNode {
    let info = if dev.parts.is_none() {
        summary(data, dev, false, kind)
    } else if ring_dip > HERO_DIP + 10.0 {
        let mut info = vec![state_line(data, dev, false)];
        info.extend(data.part_lines(dev));
        column(3.0, info)
    } else {
        let mut info = vec![state_line(data, dev, false)];
        info.extend(data.parts_row(dev, false));
        column(2.0, info)
    };
    let value_size = if ring_dip > HERO_DIP + 10.0 {
        26.0
    } else {
        20.0
    };
    row(
        16.0,
        vec![
            big_ring(data, dev, value_size).with_width(ring_dip),
            info.with_flex_share(1.0),
        ],
    )
}

/// 一行狀態，充電中帶閃電圖示。
fn state_line(data: &PowerData, dev: &Device, centered: bool) -> UiNode {
    let mut children = vec![label(data.state(dev), 17.0, 600, state_color(data, dev))];
    if dev.charging {
        children.push(bolt(15.0));
    }
    children.push(UiNode::Spacer);
    if centered {
        children.insert(0, UiNode::Spacer);
    }
    row(4.0, children)
}

/// 整欄寬的圖形，狀態在下方置中。
fn column_hero(card: Card, data: &PowerData, dev: &Device, style: Style) -> Card {
    let card = match style {
        Style::Concentric => card.fixed(center(nested_one(data, dev, COLUMN_GRAPH_DIP, true))),
        Style::Columns => card.fixed(center(cell(data, dev, 44.0, CELL_MAX_DIP))),
        _ => card.rings(row(0.0, vec![big_ring(data, dev, 34.0)]), COLUMN_RING_DIP),
    };
    // 圓環的中央已經有百分比；其他圖形寫在下方
    let card = if style == Style::Rings {
        card.pad(6.0).fixed(state_line(data, dev, true))
    } else {
        let mut level = vec![UiNode::Spacer, data.percent_node(dev, 26.0)];
        if dev.charging {
            level.push(bolt(17.0));
        }
        let color = state_color(data, dev);
        level.push(label(data.state(dev), FONT_BODY_MIN_DIP, 600, color));
        level.push(UiNode::Spacer);
        card.pad(4.0).fixed(row(6.0, level))
    };
    match state_note(dev, true) {
        Some(text) => card.fixed(label(
            format!("[center]{text}"),
            FONT_BODY_MIN_DIP,
            500,
            SemanticColor::Secondary,
        )),
        None => card,
    }
}

/// 清單與大數字的主要電量：大數字在左、狀態在右；清單的數字較小，下方另有整張寬的電量條。
fn text_summary(card: Card, data: &PowerData, dev: &Device, style: Style, kind: bool) -> Card {
    let number = style == Style::Number;
    let width = if dev.charging { 150.0 } else { 172.0 };
    let size = fit_size(dev, if number { 62.0 } else { 34.0 }, width);
    let mut children = vec![data.percent_node(dev, size)];
    if !number {
        children.insert(0, icon(dev.icon, 36));
    }
    if dev.charging {
        children.push(bolt((size * 0.45).round()));
    }
    children.push(summary(data, dev, true, kind).with_flex_share(1.0));
    let line = row(if number { 6.0 } else { 10.0 }, children);
    if number {
        return card.fixed(line);
    }
    card.pad(4.0)
        .fixed(line)
        .pad(6.0)
        .fixed(data.bar(dev))
        .pad(6.0)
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

/// 沒有走勢圖時的一行說明：電量沒有變化時寫維持在多少，還沒有足夠的讀數時說明之後會有。
pub(super) fn trend_hint(data: &PowerData, devices: &[Device]) -> UiNode {
    let host_first = devices
        .iter()
        .filter(|dev| dev.host.is_some())
        .chain(devices.iter().filter(|dev| dev.host.is_none()));
    let steady = host_first
        .filter_map(|dev| Some((dev, data.steady_text(dev)?)))
        .map(|(dev, text)| match devices {
            [_] => text,
            _ => format!("{} · {text}", dev.name),
        })
        .next();
    label(
        steady.unwrap_or_else(|| "累積一段時間的電量後會畫出走勢".to_string()),
        FONT_SECONDARY_MIN_DIP,
        400,
        SemanticColor::Tertiary,
    )
}

/// 2×4 的主要圖形或數字，高 `dip`。
fn tall_hero(data: &PowerData, dev: &Device, style: Style, card: Card, dip: f32) -> Card {
    match style {
        Style::Rings => card.rings(row(0.0, vec![big_ring(data, dev, 24.0)]), dip),
        Style::Concentric => {
            let percent = data.percent_node(dev, 17.0);
            let health = dev.parts.is_none();
            card.fixed(center(nested_one(data, dev, dip - 24.0, health)))
                .fixed(center(percent))
        }
        Style::Columns => {
            let mut level = vec![data.percent_node(dev, fit_size(dev, 26.0, 74.0))];
            level.push(label(
                dev.kind,
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Secondary,
            ));
            card.fixed(row(
                12.0,
                vec![
                    cell(data, dev, 42.0, dip),
                    column(0.0, level).with_flex_share(1.0),
                ],
            ))
        }
        Style::Bars | Style::Number => {
            let number = style == Style::Number;
            let width = if dev.charging { 100.0 } else { 126.0 };
            let size = fit_size(dev, if number { 50.0 } else { 34.0 }, width);
            let mut level = vec![data.percent_node(dev, size)];
            if dev.charging {
                level.push(bolt(18.0));
            }
            level.push(UiNode::Spacer);
            let card = card
                .fixed(row(0.0, vec![icon(dev.icon, 32), UiNode::Spacer]))
                .fixed(row(4.0, level));
            if number {
                card
            } else {
                card.fixed(data.bar(dev))
            }
        }
    }
}

/// 單一裝置 2×4：電量、細節與其他裝置由上往下；沒有其他裝置時由走勢或更多細節使用空間。
pub fn single_tall(data: &PowerData, dev: &Device, others: &[Device], style: Style) -> Card {
    const HERO_DIP: f32 = 100.0;
    let title = wrapped_title(data, dev, 128.0);
    let mut left = 304.0 - row_count(title.len()) * 18.0 - CARD_GAP_TIGHT_DIP - HERO_DIP;
    let card = Card::new(0.0)
        .fixed(column(0.0, title))
        .pad(CARD_GAP_TIGHT_DIP);
    let mut card = tall_hero(data, dev, style, card, HERO_DIP);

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
    let trend = others.is_empty() && data.trend(dev).is_some();
    let chart_dip = if trend { RULE_DIP + CHART_DIP } else { 0.0 };
    let space = left - list_dip - chart_dip - RULE_DIP;
    // 同心圓與大數字的細節排成兩欄方格，與清單、圓環的條列分得開
    if gridded(style) && others.is_empty() && dev.parts.is_none() {
        own.retain(|fact| fact.fits(HALF_DIP));
        if style == Style::Concentric {
            tint_facts(data, dev, &mut own);
        }
        let rows = rows_in(space, CELL_DIP, own.len().div_ceil(2)).max(1);
        card = cell_rows(rule(card), own, 2, rows);
        return if trend {
            chart_for(rule(card), data, dev, "")
        } else {
            card
        };
    }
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

/// 2×4 兩欄方格的一欄 (DIP)。
const HALF_DIP: f32 = 58.0;

/// 細節排成方格的風格；其他風格為一行一項。
fn gridded(style: Style) -> bool {
    matches!(style, Style::Concentric | Style::Number)
}

/// 方格的各列，多出來的高度平均分在列與列之間。
fn cell_rows(card: Card, facts: Vec<Fact>, columns: usize, rows: usize) -> Card {
    let mut facts = facts.into_iter();
    (0..rows).fold(card, |card, at| {
        let card = if at > 0 {
            card.pad(5.0).space(1.0)
        } else {
            card
        };
        card.fixed(cells(facts.by_ref().take(columns).collect(), columns, 1))
    })
}

/// 單一裝置 4×4：狀態、走勢、這部裝置的細節與其他裝置，各成一區。
pub fn single_large(data: &PowerData, dev: &Device, others: &[Device], style: Style) -> Card {
    // 清單與大數字的主要電量是文字，細節排成方格；其他風格的圖形旁邊已經有文字
    let texts = matches!(style, Style::Bars | Style::Number);
    let has_trend = data.trend(dev).is_some();
    if !has_trend
        && others.is_empty()
        && let Some(card) = sparse_large(data, dev, style)
    {
        return card;
    }
    let mut own = hero_facts(data, dev);
    if !texts && dev.parts.is_some() {
        // 三個部位已經寫在圓環旁邊
        own.drain(..3);
    } else if style == Style::Concentric {
        tint_facts(data, dev, &mut own);
    }
    let mut left = BODY_DIP - HERO_DIP;
    if has_trend {
        left -= RULE_DIP + CHART_DIP;
    }
    let alone = others.is_empty();
    let (columns, row_dip) = if alone && !gridded(style) {
        (1, LINE_DIP)
    } else if alone || texts {
        (3, CELL_DIP)
    } else {
        (2, LINE_DIP)
    };
    // 其他裝置至少留兩列
    let reserved = if others.is_empty() {
        0.0
    } else {
        RULE_DIP + HEADING_DIP + lines_dip(others.len().min(2))
    };
    let count = own.len().div_ceil(columns);
    let rows = rows_in(left - RULE_DIP - reserved, row_dip, count).max(1);
    let own_dip = RULE_DIP + row_count(rows) * row_dip;
    // 一般無線裝置的細節只有連線方式與提醒：放不下全部的其他裝置時，讓給它們的電量
    let full_list = RULE_DIP + HEADING_DIP + lines_dip(others.len());
    let skip_own = texts
        && !others.is_empty()
        && dev.host.is_none()
        && dev.parts.is_none()
        && left - own_dip < full_list;
    if !skip_own {
        left -= own_dip;
    }

    // 還沒有走勢時，剩下的高度由圓環使用
    let list_dip = if others.is_empty() {
        RULE_DIP + LINE_DIP
    } else {
        RULE_DIP + HEADING_DIP + row_count(others.len()) * ROOMY_DIP
    };
    let ring_dip = if has_trend {
        HERO_DIP
    } else {
        let max = if style == Style::Columns {
            CELL_MAX_DIP
        } else {
            HERO_MAX_DIP
        };
        (HERO_DIP + left - list_dip - 8.0).clamp(HERO_DIP, max)
    };
    let card = Card::new(0.0)
        .fixed(refresh_header(data, dev.name.clone(), 304.0))
        .pad(CARD_GAP_TIGHT_DIP);
    let mut card = if texts {
        text_summary(card, data, dev, style, true)
    } else {
        left -= ring_dip - HERO_DIP;
        let hero = graph_summary(data, dev, style, ring_dip.round(), true);
        if style == Style::Rings {
            card.rings(hero, ring_dip)
        } else {
            card.fixed(hero)
        }
    };
    if has_trend {
        card = chart_for(rule(card), data, dev, "");
    }
    if !skip_own {
        card = if row_dip > LINE_DIP {
            cell_rows(rule(card), own, columns, rows)
        } else {
            rule(card).fixed(lines(own, columns, rows))
        };
    }
    if others.is_empty() {
        if !has_trend {
            card = rule(card).fixed(trend_hint(data, std::slice::from_ref(dev)));
        }
        return card.space(CARD_GAP_TIGHT_DIP);
    }
    left -= RULE_DIP + HEADING_DIP;
    let (shown, list) = other_rows(data, others, left, texts);
    rule(card)
        .fixed(others_heading(others.len(), shown))
        .pad(3.0)
        .fixed(list)
}

/// 單一裝置 4×4 只有少數幾項細節、也還沒有走勢時：一項一列，以髮絲線隔開並平均用完下方的高度。
/// 細節較多時為 `None`。
fn sparse_large(data: &PowerData, dev: &Device, style: Style) -> Option<Card> {
    let texts = matches!(style, Style::Bars | Style::Number);
    let hero_dip = match style {
        Style::Bars | Style::Number => HERO_DIP,
        Style::Columns => CELL_MAX_DIP,
        Style::Rings | Style::Concentric => HERO_MAX_DIP,
    };
    let mut own = facts(data, dev);
    if !texts && dev.parts.is_some() {
        // 三個部位已經寫在圖形旁邊
        own.drain(..3);
    } else if style == Style::Concentric {
        tint_facts(data, dev, &mut own);
    }
    // 最後一列是走勢的說明
    let rows = row_count(own.len() + 1);
    let left = BODY_DIP - hero_dip - rows * LINE_DIP;
    if left < rows * 6.0 {
        return None;
    }
    // 類型移到下方的細節
    let kind = dev.parts.is_some();
    let card = Card::new(0.0)
        .fixed(refresh_header(data, dev.name.clone(), 304.0))
        .pad(CARD_GAP_TIGHT_DIP);
    let card = if texts {
        text_summary(card, data, dev, style, kind)
    } else {
        let hero = graph_summary(data, dev, style, hero_dip, kind);
        if style == Style::Rings {
            card.rings(hero, hero_dip)
        } else {
            card.fixed(hero)
        }
    };
    let gap = left / rows / 2.0;
    let hint = trend_hint(data, std::slice::from_ref(dev));
    let lines = own.into_iter().map(Fact::line).chain([hint]);
    let card = lines.fold(card, |card, line| {
        card.space(gap)
            .fixed(UiNode::divider())
            .space(gap)
            .fixed(line)
    });
    Some(card.space(gap * 0.5))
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
pub(super) const fn row_count(rows: usize) -> f32 {
    rows as f32
}

/// `rows` 列裝置或細節的高度。
fn lines_dip(rows: usize) -> f32 {
    row_count(rows) * LINE_DIP
}

/// 單一裝置 6×4：圖形為左右兩欄，清單為上下三帶，大數字有其他裝置時分成兩欄。
pub fn single_xlarge(data: &PowerData, dev: &Device, others: &[Device], style: Style) -> Card {
    let card = Card::new(0.0)
        .fixed(refresh_header(data, dev.name.clone(), 480.0))
        .pad(CARD_GAP_TIGHT_DIP);
    match style {
        Style::Number if !others.is_empty() => number_columns(card, data, dev, others),
        Style::Bars | Style::Number => single_bands(card, data, dev, others, style),
        _ => single_columns(card, data, dev, others, style),
    }
}

/// 兩欄並以髮絲線分隔；`left_dip` 為左欄寬度。
pub(super) fn split(card: Card, left: Card, right: Card, left_dip: f32) -> Card {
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

/// 大數字：左欄為主要裝置的電量、走勢與細節，右欄為其他裝置的完整清單。
fn number_columns(card: Card, data: &PowerData, dev: &Device, others: &[Device]) -> Card {
    const LEFT_DIP: f32 = 212.0;
    /// 大數字、狀態與一行補充的高度
    const NUMBER_DIP: f32 = 112.0;
    // 充電中的閃電寫在下一行的狀態旁邊
    let number = data.percent_node(dev, fit_size(dev, 62.0, LEFT_DIP));
    let mut left = Card::new(0.0)
        .fixed(row(0.0, vec![number, UiNode::Spacer]))
        .fixed(summary(data, dev, false, true));
    let mut space = BODY_DIP - NUMBER_DIP - RULE_DIP;
    let has_trend = data.trend(dev).is_some();
    if has_trend {
        left = chart_for(rule(left), data, dev, "");
        space -= CHART_DIP + RULE_DIP;
    } else {
        space -= RULE_DIP + LINE_DIP;
    }
    let own = hero_facts(data, dev);
    let rows = rows_in(space, LINE_DIP + 3.0, own.len());
    if rows > 0 {
        left = rule(left).fixed(lines(own, 1, rows));
    }
    if !has_trend {
        left = rule(left).fixed(trend_hint(data, std::slice::from_ref(dev)));
    }

    let mut space = BODY_DIP - HEADING_DIP - 4.0;
    let roomy = row_count(others.len()) * (ROOMY_DIP + ROW_GAP_DIP) <= space;
    // 兩行放不下全部時改為一台一行，盡量列出每一台
    let (shown, dip, nodes) = if roomy {
        other_blocks(data, others, space)
    } else {
        let shown = rows_in(space, LINE_DIP + 2.0, others.len());
        let nodes = device_lines(data, &others[..shown], false);
        (shown, space, nodes)
    };
    space -= dip;
    let mut right = Card::new(0.0)
        .fixed(others_heading(others.len(), shown))
        .pad(4.0);
    for (i, node) in nodes.into_iter().enumerate() {
        if i > 0 {
            right = right.pad(ROW_GAP_DIP).space(1.0);
        }
        right = right.fixed(node);
    }
    if space >= RULE_DIP + HEADING_DIP + 3.0 + 3.0 * (LINE_DIP + 3.0) {
        let all: Vec<Device> = std::iter::once(dev).chain(others).cloned().collect();
        right = section(rule(right), "摘要", lines(counts(data, &all), 1, 3));
    }
    split(card, left, right, LEFT_DIP)
}

/// 同心圓：與某一圈對應的細節，名稱與那一圈同色。
fn tint_facts(data: &PowerData, dev: &Device, facts: &mut [Fact]) {
    let Some(parts) = &dev.parts else {
        let health = facts.iter_mut().find(|fact| fact.name == HEALTH);
        if let Some(fact) = health {
            fact.tint = HEALTH_TINT;
        }
        return;
    };
    for (fact, tint) in facts.iter_mut().zip(data.part_tints(dev, parts)) {
        fact.tint = tint;
    }
}

/// 左欄為大圓環、狀態與最重要的細節，右欄為走勢、其餘細節與其他裝置。
fn single_columns(
    card: Card,
    data: &PowerData,
    dev: &Device,
    others: &[Device],
    style: Style,
) -> Card {
    const LEFT_DIP: f32 = 200.0;
    let has_trend = data.trend(dev).is_some();
    let mut own = hero_facts(data, dev);
    if style == Style::Concentric {
        tint_facts(data, dev, &mut own);
    }
    let alone = others.is_empty();
    let left = if alone || others.len() < 2 && own.len() < 6 {
        // 內容不足以讓兩欄都有細節：全部放在右欄，左欄的圖形置中（與有沒有走勢無關，之後才不會移動）
        column_hero(Card::new(0.0).space(26.0), data, dev, style).space(26.0)
    } else {
        let rows = if style == Style::Columns { 4 } else { 3 };
        let more = own.split_off(own.len().min(rows));
        let left = rule(column_hero(Card::new(0.0), data, dev, style)).fixed(lines(own, 1, rows));
        own = more;
        left
    };
    if style == Style::Concentric && alone && dev.parts.is_none() {
        let right = if has_trend {
            rule(chart_for(Card::new(0.0), data, dev, ""))
        } else {
            Card::new(0.0)
        };
        let rows = own.len().div_ceil(2);
        let right = cell_rows(right, own, 2, rows);
        let right = if has_trend {
            right
        } else {
            rule(right).fixed(trend_hint(data, std::slice::from_ref(dev)))
        };
        return split(card, left, right, LEFT_DIP);
    }
    if !has_trend && alone {
        return split(card, left, sparse_facts(data, dev, own), LEFT_DIP);
    }

    let mut right = Card::new(0.0);
    let mut space = BODY_DIP;
    if has_trend {
        right = chart_for(right, data, dev, "");
        space -= CHART_DIP;
    } else {
        space -= RULE_DIP + LINE_DIP;
    }
    let others_dip = match others.len() {
        0 => 0.0,
        1 => RULE_DIP + HEADING_DIP + BLOCK_DIP,
        // 至少列出三台；細節比裝置先省略
        n => RULE_DIP + HEADING_DIP + 4.0 + row_count(n.min(3)) * (ROOMY_DIP + ROW_GAP_DIP),
    };
    let rows = rows_in(space - others_dip - RULE_DIP, LINE_DIP, own.len());
    if rows > 0 {
        own.truncate(rows);
        if has_trend {
            right = rule(right);
            space -= RULE_DIP;
        }
    }
    space -= lines_dip(rows);
    let blocks = (!others.is_empty()).then(|| {
        if has_trend || rows > 0 {
            space -= RULE_DIP;
        }
        space -= HEADING_DIP + 4.0;
        let (shown, dip, nodes) = other_blocks(data, others, space);
        space -= dip;
        (shown, nodes)
    });
    if rows > 0 {
        // 其他裝置排完之後剩下的高度才用來加大行距
        right = right.fixed(airy_lines(own, lines_dip(rows) + space.max(0.0)));
    }
    if let Some((shown, nodes)) = blocks {
        if has_trend || rows > 0 {
            right = rule(right);
        }
        right = right.fixed(others_heading(others.len(), shown)).pad(4.0);
        for (i, node) in nodes.into_iter().enumerate() {
            if i > 0 {
                right = right.pad(ROW_GAP_DIP).space(1.0);
            }
            right = right.fixed(node);
        }
    }
    if !has_trend {
        right = rule(right).fixed(trend_hint(data, std::slice::from_ref(dev)));
    }
    split(card, left, right, LEFT_DIP)
}

/// 右欄只有這一部的細節時：從上緣開始，各列以髮絲線隔開並平均分配高度。
fn sparse_facts(data: &PowerData, dev: &Device, mut own: Vec<Fact>) -> Card {
    if own.len() < 4 {
        let mut state = Fact::new("狀態", data.state(dev));
        state.color = state_color(data, dev);
        own.insert(0, state);
        if dev.host.is_none() {
            own.insert(1, Fact::new(KIND, dev.kind));
        }
    }
    let card = own.into_iter().fold(Card::new(0.0), |card, fact| {
        card.fixed(fact.line())
            .space(1.0)
            .fixed(UiNode::divider())
            .space(1.0)
    });
    card.fixed(trend_hint(data, std::slice::from_ref(dev)))
}

/// 右欄的其他裝置：列出的台數、用掉的高度與內容。高度越多，每一台寫得越完整。
fn other_blocks(data: &PowerData, others: &[Device], space: f32) -> (usize, f32, Vec<UiNode>) {
    let blocks = row_count(others.len()) * (BLOCK_DIP + BLOCK_GAP_DIP);
    if blocks > space {
        let row_dip = ROOMY_DIP + ROW_GAP_DIP;
        let shown = rows_in(space + ROW_GAP_DIP, row_dip, others.len()).max(1);
        let rows = roomy_rows(data, &others[..shown]);
        return (shown, row_count(shown) * row_dip, rows);
    }
    let with_parts = others.iter().filter(|dev| dev.parts.is_some()).count();
    let parts = row_count(with_parts) * PARTS_DIP;
    let split_parts = blocks + parts <= space;
    let block = |dev| detail_block(data, dev, split_parts, true);
    let used = if split_parts { blocks + parts } else { blocks };
    (others.len(), used, others.iter().map(block).collect())
}

/// 上帶為大數字，中帶為整張寬的走勢與細節，下帶為其他裝置。
fn single_bands(
    card: Card,
    data: &PowerData,
    dev: &Device,
    others: &[Device],
    style: Style,
) -> Card {
    let has_trend = data.trend(dev).is_some();
    let mut card = text_summary(card, data, dev, style, true);
    let own = hero_facts(data, dev);
    let mut space = BODY_DIP - HERO_DIP;
    if has_trend {
        card = chart_for(rule(card), data, dev, "");
        space -= RULE_DIP + CHART_DIP;
    }
    if others.is_empty() {
        return lone_bands(rule(card), data, dev, own, style, space - RULE_DIP);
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
    space -= RULE_DIP + HEADING_DIP;
    if let ([only], true) = (others, space >= BLOCK_DIP) {
        let split_parts = space >= BLOCK_DIP + PARTS_DIP;
        return rule(card)
            .fixed(others_heading(1, 1))
            .pad(4.0)
            .fixed(detail_block(data, only, split_parts, true));
    }
    if !has_trend && row_count(others.len().div_ceil(2)) * ROOMY_DIP <= space {
        return rule(card)
            .fixed(others_heading(others.len(), others.len()))
            .pad(4.0)
            .fixed(grid_rows(roomy_rows(data, others), 2, 24.0, 6.0));
    }
    let shown = (rows_in(space, LINE_DIP + 2.0, 4).max(1) * 2).min(others.len());
    rule(card)
        .fixed(others_heading(others.len(), shown))
        .pad(3.0)
        .fixed(grid_rows(
            device_lines(data, &others[..shown], false),
            others.len().min(2),
            16.0,
            4.0,
        ))
}

/// [`single_bands`] 只有這一部時：細節用完下方的高度，清單為兩欄條列，大數字為四欄方格。
fn lone_bands(
    card: Card,
    data: &PowerData,
    dev: &Device,
    own: Vec<Fact>,
    style: Style,
    mut space: f32,
) -> Card {
    let has_trend = data.trend(dev).is_some();
    if !has_trend {
        space -= RULE_DIP + LINE_DIP;
    }
    let card = if style == Style::Number {
        let columns = own.len().clamp(3, 4);
        let rows = rows_in(space, CELL_DIP, own.len().div_ceil(columns)).max(1);
        cell_rows(card, own, columns, rows)
    } else {
        let rows = rows_in(space, LINE_DIP, own.len().div_ceil(2)).max(1);
        let gap = (space / row_count(rows) - LINE_DIP).clamp(3.0, 14.0);
        let nodes = own.into_iter().take(rows * 2).map(Fact::line);
        card.fixed(grid_rows(nodes.collect(), 2, 32.0, gap))
    };
    if has_trend {
        return card;
    }
    rule(card).fixed(trend_hint(data, std::slice::from_ref(dev)))
}

/// 總覽最下方的區塊：有本機電池時為它的細節，否則為各狀態的台數。
pub(super) fn overview_facts(
    data: &PowerData,
    devices: &[Device],
) -> (Option<&'static str>, Vec<Fact>) {
    devices
        .iter()
        .find(|dev| dev.host.is_some())
        .map(|host| (Some("本機電池"), host_facts(data, host)))
        .filter(|(_, facts)| facts.len() > 1)
        .unwrap_or_else(|| (None, counts(data, devices)))
}

/// 總覽的走勢圖畫哪一部：本機優先，其次為電量最低而且有紀錄的。
pub(super) fn charted<'a>(data: &PowerData, devices: &'a [Device]) -> Option<&'a Device> {
    let has_trend = |dev: &&Device| data.trend(dev).is_some();
    devices
        .iter()
        .filter(|dev| dev.host.is_some())
        .chain(devices.iter())
        .find(has_trend)
}

pub(super) fn overview_chart(card: Card, data: &PowerData, devices: &[Device]) -> Card {
    match charted(data, devices) {
        Some(dev) => chart_for(card, data, dev, &format!("{} · ", dev.name)),
        None => card,
    }
}

/// 裝置的類型；`connection` 時接著寫連線方式。
fn kind_text(dev: &Device, connection: bool) -> String {
    match dev.kind {
        _ if dev.host.is_some() => "筆電".to_string(),
        kind if connection && !dev.protocol.is_empty() => format!("{kind} · {}", dev.protocol),
        kind => kind.to_string(),
    }
}

/// 台數少時的條列區塊：名稱與電量、電量條、類型與狀態。
///
/// `split_parts` 時耳機另有左、右、盒三條電量條，否則寫成一行取代類型。
fn detail_block(data: &PowerData, dev: &Device, split_parts: bool, connection: bool) -> UiNode {
    let parts = data.part_columns(dev).filter(|_| split_parts);
    let note = dev
        .parts_line(180.0)
        .filter(|_| parts.is_none())
        .unwrap_or_else(|| kind_text(dev, connection));
    // 時間寫在標題時狀態就是類型：同一個詞不寫兩次
    let repeated = data.status(dev) == note;
    let mut below = vec![
        label(note, FONT_SECONDARY_MIN_DIP, 400, SemanticColor::Secondary).with_flex_share(1.0),
    ];
    if !repeated {
        below.push(data.status_node(dev, FONT_SECONDARY_MIN_DIP));
    }
    let mut block = vec![
        row(
            8.0,
            vec![
                icon(dev.icon, 20),
                device_name(dev).with_flex_share(1.0),
                percent_column(data, dev, 17.0, 76.0),
            ],
        ),
        data.bar(dev),
        row(8.0, below),
    ];
    if let Some(parts) = parts {
        block.push(column(0.0, Vec::new()));
        block.push(parts);
    }
    column(0.0, block)
}

/// 清單 4×4：裝置清單、走勢（台數少時）與本機電池三區。
pub fn multi_large_bars(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(6)];
    let few = shown.len() <= 3;
    let card = Card::new(0.0)
        .fixed(title(data, devices, shown.len()))
        .pad(4.0);
    let mut card = if few {
        shown.iter().fold(card, |card, dev| {
            card.space(1.0)
                .pad(3.0)
                .fixed(detail_block(data, dev, false, false))
        })
    } else {
        roomy_rows(data, shown)
            .into_iter()
            .fold(card, |card, node| card.space(1.0).fixed(node))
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
        2..=4 if !has_trend => 2,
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

/// 圓環 4×4：四台以內排成一列，五六台兩列；圖示在環內，電量、名稱與狀態在下方。
pub fn multi_large_rings(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(6)];
    let card = Card::new(0.0)
        .fixed(title(data, devices, shown.len()))
        .pad(4.0);
    let (name, facts) = overview_facts(data, devices);
    if shown.len() > 4 {
        let card = ring_rows(card, data, shown, (3, 304.0), RING_PAIR_DIP);
        return rule(card).fixed(cells(facts, 3, 1));
    }
    let ring_dip = if shown.len() > 3 { 64.0 } else { RING_ROW_DIP };
    let card = ring_rows(card, data, shown, (shown.len(), 304.0), ring_dip);
    // 走勢留給沒有本機電池的時候：有的話下方完整列出它的細節
    match name {
        Some(name) => section(rule(card), name, cells(facts, 3, 2)),
        None if charted(data, shown).is_some() => {
            rule(overview_chart(rule(card), data, shown)).fixed(cells(facts, 3, 1))
        }
        None => rule(rule(card).fixed(cells(facts, 3, 1))).fixed(trend_hint(data, shown)),
    }
}

/// 大尺寸的圓環直徑 (DIP)：排成一列與兩列時；不隨卡片放大。
const RING_ROW_DIP: f32 = 72.0;
const RING_PAIR_DIP: f32 = 44.0;

/// 與小尺寸相同的圓環：圖示在環內，電量、名稱與一行狀態在下方；`columns` 為欄數與整列的寬度。
///
/// 圓環的大小由所在列分到的高度決定，所以圓環自成一列；下方各列與它同樣的欄寬。
fn ring_rows(
    card: Card,
    data: &PowerData,
    devices: &[Device],
    (columns, width_dip): (usize, f32),
    ring_dip: f32,
) -> Card {
    const GAP_DIP: f32 = 12.0;
    let own = (width_dip + GAP_DIP) / row_count(columns) - GAP_DIP;
    let single = devices.len() <= columns;
    let percent_size = if single { 17.0 } else { 15.0 };
    let line = |mut nodes: Vec<UiNode>| {
        nodes.resize_with(columns, || column(0.0, Vec::new()));
        let nodes = nodes.into_iter().map(|node| node.with_flex_share(1.0));
        row(GAP_DIP, nodes.collect())
    };
    let caption = |text: &str, weight, color| {
        let text = format!("[center]{text}");
        label(text, FONT_SECONDARY_MIN_DIP, weight, color)
    };
    let names = |dev: &Device| {
        if single {
            wrap_name_anywhere(&dev.name, FONT_SECONDARY_MIN_DIP, own)
        } else {
            vec![dev.name.clone()]
        }
    };
    devices.chunks(columns).fold(card, |card, chunk| {
        let rings = chunk.iter().map(|dev| {
            let ring = data.ring(dev, &format!("[{}]", dev.icon));
            if single {
                ring
            } else {
                center(ring.with_width(ring_dip))
            }
        });
        let percents = chunk
            .iter()
            .map(|dev| centered_percent(data, dev, percent_size, own));
        let captions = chunk.iter().map(|dev| {
            let mut lines: Vec<UiNode> = names(dev)
                .iter()
                .map(|name| caption(name, 600, SemanticColor::Primary))
                .collect();
            let status = cell_status(data, dev, own);
            lines.push(caption(&status, 400, data.status_color(dev)));
            column(0.0, lines)
        });
        let rings = line(rings.collect());
        // 圓環佔一整列時的最小高度比兩列時的直徑大，所以兩列時指定寬度
        let card = if single {
            card.space(12.0).rings(rings, ring_dip)
        } else {
            card.space(12.0).fixed(rings)
        };
        card.pad(3.0)
            .fixed(line(percents.collect()))
            .fixed(line(captions.collect()))
            .space(12.0)
    })
}

/// 裝置電量 6×4 條列：左欄為裝置清單，右欄為本機電池與走勢；沒有本機電池時裝置分欄排列。
pub fn multi_xlarge_bars(data: &PowerData, devices: &[Device]) -> Card {
    let (name, facts) = overview_facts(data, devices);
    if devices.len() == 2 {
        return pair(data, devices);
    }
    if name.is_none() {
        return wireless_only(data, devices);
    }
    if devices.len() <= 4 {
        return list_and_facts(data, devices);
    }
    let shown = &devices[..devices.len().min(7)];
    let card = Card::new(0.0)
        .fixed(title(data, devices, shown.len()))
        .pad(CARD_GAP_TIGHT_DIP);
    let mut left = Card::new(0.0);
    for node in roomy_rows(data, shown) {
        left = left.fixed(node).space(1.0);
    }
    let right = host_column(data, shown, name, facts);
    split(card, left, right, LIST_DIP)
}

/// 右欄：本機電池的細節（沒有本機電池時為各狀態的台數與連線方式），下方為走勢。
fn host_column(
    data: &PowerData,
    shown: &[Device],
    name: Option<&'static str>,
    mut facts: Vec<Fact>,
) -> Card {
    let has_trend = charted(data, shown).is_some();
    if name.is_none() {
        // 下方已經逐台列出連線方式
        facts.retain(|fact| fact.name != "連線方式");
        facts.push(Fact::new(
            "低電量提醒",
            format!("{}%", data.low_battery_warn),
        ));
    }
    facts.truncate(if has_trend { 6 } else { 8 });
    let count = facts.len();
    let title = name.unwrap_or("摘要");
    if has_trend {
        let right = section(Card::new(0.0), title, lines(facts, 1, count));
        return overview_chart(rule(right), data, shown);
    }
    let mut space = BODY_DIP - 2.0 * HEADING_DIP - lines_dip(count) - 2.0 * RULE_DIP;
    // 沒有走勢時剩下的高度：有本機電池時補上各狀態的台數，否則補上各裝置的連線方式
    let (extra, extra_dip) = if name.is_some() {
        (Some(cells(counts(data, shown), 3, 1)), CELL_DIP)
    } else {
        let connected: Vec<&Device> = shown.iter().filter(|d| !d.protocol.is_empty()).collect();
        let body = (!connected.is_empty()).then(|| {
            let body = connected.iter().map(|dev| connection_line(dev)).collect();
            let heading = heading("連線方式", None);
            column(3.0, vec![heading, column(3.0 + 4.0, body)])
        });
        (body, HEADING_DIP + row_count(connected.len()) * 28.0)
    };
    space -= extra_dip;
    let right = section(
        Card::new(0.0),
        title,
        airy_lines(facts, lines_dip(count) + space.max(0.0)),
    );
    let right = match extra {
        Some(extra) => rule(right).fixed(extra),
        None => right,
    };
    if space < 0.0 {
        return right;
    }
    rule(right).fixed(trend_hint(data, shown))
}

/// 一行：裝置名稱與連線方式。
fn connection_line(dev: &Device) -> UiNode {
    let name = label(
        dev.name.clone(),
        FONT_BODY_MIN_DIP,
        400,
        SemanticColor::Secondary,
    );
    let value = Fact::new("", dev.protocol.clone()).value(500);
    row(8.0, vec![name.with_flex_share(1.0), value])
}

/// 三四台的 6×4：左欄每台寫出類型與狀態，右欄為本機電池或摘要。
fn list_and_facts(data: &PowerData, devices: &[Device]) -> Card {
    let (name, facts) = overview_facts(data, devices);
    let card = Card::new(0.0)
        .fixed(title(data, devices, devices.len()))
        .pad(CARD_GAP_TIGHT_DIP);
    let mut left = Card::new(0.0);
    for (i, dev) in devices.iter().enumerate() {
        if i > 0 {
            left = left.pad(4.0).space(1.0);
        }
        // 連線方式已經寫在右欄時不重複
        left = left.fixed(detail_block(data, dev, devices.len() < 4, name.is_some()));
    }
    let right = host_column(data, devices, name, facts);
    split(card, left, right, LIST_DIP)
}

/// 兩台的 6×4：左右各一台，電量、走勢與細節各自列完整。
fn pair(data: &PowerData, devices: &[Device]) -> Card {
    let card = Card::new(0.0)
        .fixed(title(data, devices, devices.len()))
        .pad(CARD_GAP_TIGHT_DIP);
    let has_trend = |dev: &Device| data.trend(dev).is_some();
    // 兩台都還沒有走勢時，最下方留一行說明
    let hint_dip = if devices.iter().any(has_trend) {
        0.0
    } else {
        LINE_DIP + 12.0
    };
    let mut columns = Vec::new();
    for dev in devices {
        if !columns.is_empty() {
            columns.push(UiNode::v_divider());
        }
        let column = pair_column(data, dev, BODY_DIP - hint_dip);
        columns.push(column.into_column().with_flex_share(1.0));
    }
    let card = card.grow(row(COLUMN_GAP_DIP, columns), 1_000.0);
    if hint_dip > 0.0 {
        card.pad(4.0).fixed(trend_hint(data, devices))
    } else {
        card
    }
}

/// [`pair`] 的一欄：名稱、電量與狀態、走勢，下方為放得下的細節。
fn pair_column(data: &PowerData, dev: &Device, height_dip: f32) -> Card {
    let name = vec![icon(dev.icon, 18), device_name(dev).with_flex_share(1.0)];
    let card = Card::new(0.0).fixed(row(6.0, name)).pad(4.0);
    let mut space = height_dip - 24.0 - RULE_DIP;
    space -= 58.0;
    let mut number = vec![data.percent_node(dev, dev.percent_size(34.0, 100.0))];
    if dev.charging {
        number.push(bolt(18.0));
    }
    let mut states = data.status_lines(dev);
    if states.len() < 2 {
        states.push(kind_text(dev, false));
        states.dedup();
    }
    let states = states.into_iter().enumerate().map(|(i, text)| {
        let color = match i {
            0 => state_color(data, dev),
            _ => data.status_color(dev),
        };
        let text = label(text, FONT_BODY_MIN_DIP, 500, color);
        row(0.0, vec![UiNode::Spacer, text])
    });
    number.push(column(0.0, states.collect()).with_flex_share(1.0));
    let mut card = card.fixed(row(4.0, number)).pad(2.0).fixed(data.bar(dev));
    if data.trend(dev).is_some() {
        card = chart_for(card.pad(8.0), data, dev, "");
        space -= 8.0 + CHART_DIP;
    }
    let mut own = hero_facts(data, dev);
    let mut nodes = data.part_lines(dev);
    own.drain(..nodes.len());
    nodes.extend(own.into_iter().map(Fact::line));
    nodes.truncate(rows_in(space, LINE_DIP, nodes.len()));
    // 用到正常的行距為止，兩欄的第一行仍然對齊
    let gap = (space / row_count(nodes.len()).max(1.0) - LINE_DIP).clamp(0.0, 7.0);
    card.pad(RULE_GAP_DIP)
        .fixed(UiNode::divider())
        .pad(RULE_GAP_DIP)
        .fixed(column(3.0 + gap, nodes))
        .space(1.0)
}

/// 圓環 6×4：上帶為圓環，下帶為本機電池與走勢（沒有本機電池時為各台的走勢）；五台以上改為兩列圓環。
pub fn multi_xlarge_rings(data: &PowerData, devices: &[Device]) -> Card {
    let (name, facts) = overview_facts(data, devices);
    let shown = &devices[..devices.len().min(8)];
    let card = Card::new(0.0)
        .fixed(title(data, devices, shown.len()))
        .pad(CARD_GAP_TIGHT_DIP);
    if shown.len() > 4 {
        let card = ring_rows(card, data, shown, (4, 480.0), RING_PAIR_DIP);
        return rule(card).fixed(cells(facts, 5, 1));
    }
    let card = rule(ring_rows(
        card,
        data,
        shown,
        (shown.len(), 480.0),
        RING_ROW_DIP,
    ));
    match (name, charted(data, shown).is_some()) {
        (Some(name), true) => {
            let left = section(Card::new(0.0), name, cells(facts, 3, 2)).space(1.0);
            let right = overview_chart(Card::new(0.0), data, shown);
            split(card, left, right, LIST_DIP)
        }
        (Some(name), false) => section(card, name, cells(facts, 4, 2)),
        (None, true) => column_trends(card, data, shown, false),
        (None, false) => {
            rule(section(card, "摘要", cells(facts, 5, 1))).fixed(trend_hint(data, shown))
        }
    }
}

/// 名稱下方只有一行時寫什麼：本機的剩餘時間、耳機各部位的電量（`width_dip` 放得下時），否則為狀態。
pub(super) fn cell_status(data: &PowerData, dev: &Device, width_dip: f32) -> String {
    let fits = |line: &String| text_width(line, FONT_SECONDARY_MIN_DIP) <= width_dip;
    let parts = dev.parts_line(width_dip).filter(fits);
    data.low_remaining(dev)
        .or_else(|| parts.filter(|_| dev.age_mins.is_none()))
        .unwrap_or_else(|| data.state(dev))
}

/// 沒有本機電池的 6×4 清單：三台各佔一欄並列出細節，四台以上為兩欄；最下方為各狀態的台數。
fn wireless_only(data: &PowerData, devices: &[Device]) -> Card {
    if devices.len() == 4 || devices.len() == 3 && charted(data, devices).is_none() {
        // 三台還沒有走勢時，分欄會留下一大塊空白，改為清單與摘要
        return list_and_facts(data, devices);
    }
    let shown = &devices[..devices.len().min(8)];
    let card = Card::new(0.0)
        .fixed(title(data, devices, shown.len()))
        .pad(CARD_GAP_TIGHT_DIP);
    let card = if shown.len() <= 3 {
        let mut columns = Vec::new();
        for dev in shown {
            if !columns.is_empty() {
                columns.push(UiNode::v_divider());
            }
            columns.push(device_column(data, dev).into_column().with_flex_share(1.0));
        }
        card.grow(row(COLUMN_GAP_DIP, columns), 1_000.0)
    } else {
        shown.chunks(2).fold(card, |card, pair| {
            let nodes = pair.iter().map(|dev| compact_block(data, dev)).collect();
            let line = grid_rows(nodes, 2, 24.0, 0.0);
            card.space(2.0).fixed(line).space(2.0)
        })
    };
    rule(card).fixed(cells(counts(data, devices), 3, 1))
}

/// 三台並排時的一欄：電量、走勢與細節；只在有走勢時使用。
fn device_column(data: &PowerData, dev: &Device) -> Card {
    let name = label(
        dev.name.clone(),
        FONT_BODY_MIN_DIP,
        600,
        SemanticColor::Primary,
    );
    let card = Card::new(0.0)
        .fixed(name)
        .fixed(data.status_node(dev, FONT_SECONDARY_MIN_DIP));
    let card = card
        .pad(4.0)
        .fixed(hero_number(data, dev, dev.percent_size(28.0, 138.0)))
        .fixed(data.bar(dev));
    let facts = wireless_facts(data, dev);
    let rows = facts.len().min(3);
    let card = chart_for(card.pad(5.0), data, dev, "")
        .pad(5.0)
        .fixed(lines(facts, 1, rows));
    // 各欄列數不同時補滿，走勢圖才會一樣高
    #[allow(clippy::cast_precision_loss)]
    card.pad((3 - rows) as f32 * LINE_DIP)
}
