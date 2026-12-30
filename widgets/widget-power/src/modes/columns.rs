//! 直條風格的全部裝置：由下往上填滿的電池並排，高低一眼看得出來。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_GAP_TIGHT_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
    WidgetSize,
};

use super::graphs::{cell, cell_column};
use super::large::{
    BODY_DIP, HEADING_DIP, RULE_DIP, cell_status, cells, charged_ago, heading, overview_facts,
    row_count, rule, section, trend_line, used_text,
};
use super::multi_device::{brief, brief_in, name_entry, title};
use super::single_device::fit_size;
use crate::history::Trend;
use crate::shared::{
    Card, Device, PowerData, SLIM_RING_DIP, bolt, center, column, icon, label, row, text_width,
    wrap_name_anywhere,
};

/// 至少兩台的卡面；`devices` 電量低者在前。
pub fn card(data: &PowerData, devices: &[Device], size: WidgetSize) -> Card {
    // 「約 N%」比百分比寬，欄數較少才放得下
    let step = usize::from(devices.iter().any(Device::is_step));
    let limit = match size {
        // 2×1 放三台時電池只剩一條細線
        WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => 2,
        WidgetSize::Small2x2 => 4 - 2 * step,
        WidgetSize::Tall2x4 => 4 - step,
        // 四欄以內，直條下方才寫得下名稱
        WidgetSize::Medium4x2 => 4,
        WidgetSize::Large4x4 => 6,
        WidgetSize::XLarge6x4 => 8,
    };
    let shown = &devices[..devices.len().min(limit)];
    let heading = || title(data, devices, shown.len());
    match size {
        WidgetSize::Narrow1x2 => narrow(data, shown),
        WidgetSize::Short2x1 => short(data, shown),
        WidgetSize::Small2x2 => small(data, shown, heading()),
        WidgetSize::Medium4x2 => medium(data, shown, heading()),
        WidgetSize::Tall2x4 => tall(data, shown, heading()),
        WidgetSize::Large4x4 => large(data, devices, shown, heading()),
        WidgetSize::XLarge6x4 => xlarge(data, devices, shown, heading()),
    }
}

/// `count` 欄平分 `width_dip` 時一欄的寬度。
fn cell_dip(width_dip: f32, count: usize, gap: f32) -> f32 {
    (width_dip + gap) / row_count(count) - gap
}

fn small_icon(dev: &Device) -> UiNode {
    center(icon(dev.icon, 16))
}

/// 各欄為電量、直條與圖示。
fn icon_columns(data: &PowerData, devices: &[Device], width_dip: f32, height_dip: f32) -> UiNode {
    let gap = if width_dip < 200.0 { 0.0 } else { 8.0 };
    let own = cell_dip(width_dip, devices.len(), gap);
    let size = if own > 44.0 {
        15.0
    } else {
        FONT_SECONDARY_MIN_DIP
    };
    let columns = devices.iter().map(|dev| {
        let below = vec![small_icon(dev)];
        cell_column(data, dev, (own, height_dip), size, false, below)
    });
    row(gap, columns.collect())
}

fn narrow(data: &PowerData, devices: &[Device]) -> Card {
    // 兩欄各 25 DIP，「100%」放不下：直條並排，電量改寫在下方，與直條同一個順序
    let cells = devices.iter().map(|dev| {
        column(
            3.0,
            vec![center(cell(data, dev, 20.0, 66.0)), small_icon(dev)],
        )
        .with_flex_share(1.0)
    });
    let percents = devices.iter().map(|dev| {
        row(
            0.0,
            vec![
                icon(dev.icon, 16),
                UiNode::Spacer,
                data.percent_node(dev, fit_size(dev, FONT_SECONDARY_MIN_DIP, 34.0)),
            ],
        )
    });
    Card::slim(0.0)
        .space(1.0)
        .fixed(row(2.0, cells.collect()))
        .space(1.0)
        .fixed(column(2.0, percents.collect()))
        .space(1.0)
}

fn short(data: &PowerData, devices: &[Device]) -> Card {
    // 左右多留 3 DIP：直條的直角離圓角太近時像是要碰到卡片邊緣
    const INSET_DIP: f32 = 3.0;
    const GAP_DIP: f32 = 10.0;
    let own = cell_dip(140.0 - 2.0 * INSET_DIP, devices.len(), GAP_DIP);
    // 「約 N%」較寬：直條讓出一點寬度
    let (width, gap) = if devices.iter().any(Device::is_step) {
        (20.0, 5.0)
    } else {
        (24.0, 6.0)
    };
    let cells = devices.iter().map(|dev| {
        let info = column(
            2.0,
            vec![
                row(0.0, vec![icon(dev.icon, 18), UiNode::Spacer]),
                data.percent_node(dev, FONT_SECONDARY_MIN_DIP),
            ],
        );
        row(
            gap,
            vec![
                cell(data, dev, width, SLIM_RING_DIP),
                info.with_flex_share(1.0),
            ],
        )
        .with_width(own.floor())
    });
    let pair = row(GAP_DIP, cells.collect());
    Card::slim(0.0).space(1.0).fixed(center(pair)).space(1.0)
}

fn small(data: &PowerData, devices: &[Device], heading: UiNode) -> Card {
    Card::new(0.0)
        .fixed(heading)
        .space(1.0)
        .fixed(icon_columns(data, devices, 128.0, 64.0))
}

fn medium(data: &PowerData, devices: &[Device], heading: UiNode) -> Card {
    let card = Card::new(0.0).fixed(heading).space(1.0);
    if devices.len() > 2 {
        let area = (304.0, 128.0 - 24.0);
        return card.fixed(named_columns(data, devices, area, 15.0, Caption::Name));
    }
    // 兩台：直條旁邊寫得下名稱與狀態
    let gap = 12.0;
    let own = cell_dip(304.0, devices.len(), gap);
    let info_dip = own - 36.0 - 8.0;
    let cells = devices.iter().map(|dev| {
        let caption = |text: String, color| label(text, FONT_SECONDARY_MIN_DIP, 500, color);
        let mut info = vec![
            row(0.0, vec![icon(dev.icon, 18), UiNode::Spacer]),
            data.percent_node(dev, fit_size(dev, 20.0, info_dip)),
        ];
        info.extend(
            wrap_name_anywhere(&dev.name, FONT_SECONDARY_MIN_DIP, info_dip)
                .into_iter()
                .map(|line| caption(line, SemanticColor::Primary)),
        );
        let status = cell_status(data, dev, info_dip);
        info.push(caption(status, data.status_color(dev)));
        let info = column(0.0, info);
        row(
            8.0,
            vec![cell(data, dev, 36.0, 98.0), info.with_flex_share(1.0)],
        )
        .with_flex_share(1.0)
    });
    card.fixed(row(gap, cells.collect()))
}

/// 直條下方寫什麼。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Caption {
    /// 一行名稱（或剩餘時間、讀取時間），圖示在電量旁邊
    Name,
    /// 圖示與名稱
    Icon,
    /// 名稱與一行狀態
    Status,
}

/// 等寬的直條，名稱寫在下方；4×4 以上放不下時排成兩行，直條讓出高度。`height_dip` 為整塊的高度。
fn named_columns(
    data: &PowerData,
    devices: &[Device],
    (width_dip, height_dip): (f32, f32),
    percent_size: f32,
    caption: Caption,
) -> UiNode {
    let gap = column_gap(devices.len());
    let own = cell_dip(width_dip, devices.len(), gap);
    let text = |dev: &Device| match caption {
        Caption::Status => (dev.name.clone(), SemanticColor::Primary),
        _ => brief(data, dev),
    };
    let names: Vec<_> = devices
        .iter()
        .map(|dev| {
            if caption == Caption::Name {
                // 4×2 的高度留給直條，高低才看得出來；名稱較長時由圖示分辨
                let (text, color) = brief_in(data, dev, own);
                return (vec![text], color);
            }
            let (text, color) = text(dev);
            (
                wrap_name_anywhere(&text, FONT_SECONDARY_MIN_DIP, own),
                color,
            )
        })
        .collect();
    let rows = names
        .iter()
        .map(|(lines, _)| lines.len())
        .max()
        .unwrap_or(1);
    let extra = match caption {
        Caption::Name => 0.0,
        Caption::Icon => 19.0,
        Caption::Status => CAPTION_DIP,
    };
    let below_dip = row_count(rows) * CAPTION_DIP + extra + 6.0;
    let cell_height = (height_dip - percent_size * 1.4 - below_dip).floor();
    let line = |text: &str, color| {
        label(
            format!("[center]{text}"),
            FONT_SECONDARY_MIN_DIP,
            500,
            color,
        )
    };
    let columns = devices.iter().zip(names).map(|(dev, (name, color))| {
        let blank = rows - name.len();
        let mut lines: Vec<UiNode> = name.iter().map(|text| line(text, color)).collect();
        if caption == Caption::Status {
            let status = cell_status(data, dev, own);
            lines.push(line(&status, data.status_color(dev)));
        }
        // 行數相同，各欄的直條才會對齊
        lines.extend((0..blank).map(|_| line(" ", color)));
        let mut below = vec![column(0.0, lines)];
        if caption == Caption::Icon {
            below.insert(0, small_icon(dev));
        }
        cell_column(
            data,
            dev,
            (own, cell_height),
            percent_size,
            caption == Caption::Name,
            below,
        )
    });
    row(gap, columns.collect())
}

/// 直條下方一行文字的高度 (DIP)。
const CAPTION_DIP: f32 = 16.0;

/// 並排的欄與欄之間 (DIP)：台數多時留給名稱。
fn column_gap(count: usize) -> f32 {
    if count > 4 { 8.0 } else { 12.0 }
}

/// 走勢圖最窄的寬度 (DIP)，由版面引擎規定。
const TREND_MIN_DIP: f32 = 64.0;

/// 有走勢可以畫，而且每一欄都放得下。
fn has_trends(data: &PowerData, devices: &[Device], width_dip: f32) -> bool {
    let count = devices.len();
    cell_dip(width_dip, count, column_gap(count)) >= TREND_MIN_DIP
        && devices.iter().any(|dev| data.trend(dev).is_some())
}

/// 每一根直條自己的走勢，與上方的直條對齊。
/// `charged` 時另有一行上次充電的時間。
pub(super) fn column_trends(
    card: Card,
    data: &PowerData,
    devices: &[Device],
    charged: bool,
) -> Card {
    let trends: Vec<Option<Trend>> = devices.iter().map(|dev| data.trend(dev)).collect();
    let mut hours = trends.iter().flatten().map(|trend| trend.hours);
    let first = hours.next();
    let title = match first {
        Some(first) if hours.all(|other| other == first) => format!("近 {first} 小時"),
        _ => "電量走勢".to_string(),
    };
    let note = |text: String, color| {
        label(
            format!("[center]{text}"),
            FONT_SECONDARY_MIN_DIP,
            500,
            color,
        )
    };
    let columns = devices.iter().zip(trends).map(|(dev, trend)| {
        let mut stack = if let Some(trend) = trend {
            let used = used_text(&trend).unwrap_or_else(|| "沒有用掉".to_string());
            Card::new(3.0)
                .grow(trend_line(trend, data.level_color(dev)), 1.0)
                .fixed(note(used, SemanticColor::Secondary))
        } else {
            let text = if data.steady_text(dev).is_some() {
                "沒有變化"
            } else {
                "記錄中"
            };
            Card::new(3.0)
                .space(1.0)
                .fixed(note(text.to_string(), SemanticColor::Tertiary))
        };
        if charged {
            let text =
                charged_ago(data, dev).map_or_else(|| " ".to_string(), |ago| format!("{ago}充電"));
            stack = stack.fixed(note(text, SemanticColor::Tertiary));
        }
        stack.into_column().with_flex_share(1.0)
    });
    let charts = row(column_gap(devices.len()), columns.collect());
    card.fixed(heading(title, None)).pad(3.0).grow(charts, 6.0)
}

fn tall(data: &PowerData, devices: &[Device], heading: UiNode) -> Card {
    let height = match devices.len() {
        2 => 150.0,
        3 => 116.0,
        _ => 82.0,
    };
    let card = Card::new(0.0)
        .fixed(heading)
        .space(1.0)
        .fixed(icon_columns(data, devices, 128.0, height));
    let names = devices
        .iter()
        .map(|dev| name_entry(data, dev, FONT_BODY_MIN_DIP));
    rule(card).fixed(column(2.0, names.collect()))
}

/// 圖示與名稱（或剩餘時間）的兩欄對照，寫在只有圖示的直條下方。
fn names(data: &PowerData, devices: &[Device]) -> UiNode {
    let name = |dev: &Device| {
        let (text, color) = brief(data, dev);
        let name_dip = text_width(&text, FONT_SECONDARY_MIN_DIP).min(100.0);
        let name = label(text, FONT_SECONDARY_MIN_DIP, 500, color);
        let mut children = vec![icon(dev.icon, 18)];
        if dev.charging {
            // 閃電緊跟著名稱：靠右時像是隔壁那一台的
            let name = name.with_width(name_dip.ceil());
            let charging = vec![name, bolt(FONT_SECONDARY_MIN_DIP), UiNode::Spacer];
            children.push(row(1.0, charging).with_flex_share(1.0));
        } else {
            children.push(name.with_flex_share(1.0));
        }
        row(6.0, children)
    };
    super::large::grid_rows(devices.iter().map(name).collect(), 2, 16.0, 3.0)
}

fn large(data: &PowerData, devices: &[Device], shown: &[Device], heading: UiNode) -> Card {
    /// 走勢連同標題與「用掉」的高度
    const TRENDS_DIP: f32 = HEADING_DIP + 66.0;
    let card = Card::new(0.0)
        .fixed(heading)
        .pad(CARD_GAP_TIGHT_DIP)
        .space(1.0);
    let few = shown.len() <= 4;
    let (name, facts) = overview_facts(data, devices);
    if !few {
        let columns = icon_columns(data, shown, 304.0, 112.0);
        let card = rule(card.fixed(columns)).fixed(names(data, shown));
        return rule(card).fixed(cells(facts, 3, 1));
    }
    let columns = |below_dip: f32| {
        let area = (304.0, BODY_DIP - RULE_DIP - below_dip);
        named_columns(data, shown, area, 17.0, Caption::Status)
    };
    if has_trends(data, shown, 304.0) {
        let card = card.fixed(columns(TRENDS_DIP));
        return column_trends(rule(card), data, shown, false);
    }
    let rows = facts.len().div_ceil(3).min(2);
    let facts_dip = row_count(rows) * 40.0;
    match name {
        Some(name) => {
            let card = card.fixed(columns(HEADING_DIP + 8.0 + facts_dip));
            section(rule(card), name, cells(facts, 3, rows))
        }
        None => rule(card.fixed(columns(facts_dip))).fixed(cells(facts, 3, rows)),
    }
}

/// 上帶為直條，下帶為各自的走勢；都還沒有走勢時為本機電池或摘要。
fn xlarge(data: &PowerData, devices: &[Device], shown: &[Device], heading: UiNode) -> Card {
    let few = shown.len() <= 4;
    let trend = has_trends(data, shown, 480.0);
    let charged = few && shown.iter().any(|dev| charged_ago(data, dev).is_some());
    let below_dip = match (trend, charged) {
        (true, true) => HEADING_DIP + 86.0,
        (true, false) => HEADING_DIP + 70.0,
        _ => HEADING_DIP + 46.0,
    };
    let caption = if few { Caption::Status } else { Caption::Icon };
    let area = (480.0, BODY_DIP - RULE_DIP - below_dip);
    let card = Card::new(0.0)
        .fixed(heading)
        .pad(CARD_GAP_TIGHT_DIP)
        .fixed(named_columns(data, shown, area, 20.0, caption));
    if trend {
        return column_trends(rule(card), data, shown, charged);
    }
    let (name, facts) = overview_facts(data, devices);
    section(rule(card), name.unwrap_or("摘要"), cells(facts, 5, 1))
}
