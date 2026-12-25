//! 裝置總覽：一格一台裝置，點一下切換。

use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::model::Device;
use crate::view::{
    GAP, View, blank, caption, card, centered, column, device_line, device_strip, device_tile,
    header, icon, label, pager, power_switch, refresh_button, row, scene_pill, status, tone, value,
};

/// 裝置磚與房間小標的高度，用來決定一頁放得下幾排。
const TILE: f32 = 50.0;
const LABEL: f32 = 21.0;
const ROOM_GAP: f32 = 8.0;

/// 依尺寸排版。
pub fn build(view: &View) -> UiNode {
    match view.size {
        WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => single(view, view.home.devices.first()),
        WidgetSize::Small2x2 => tiles(view, 2),
        WidgetSize::Medium4x2 => tiles(view, 4),
        WidgetSize::Tall2x4 => strips(view),
        WidgetSize::Large4x4 => large(view),
        WidgetSize::XLarge6x4 => wide(view),
    }
}

/// 只有一台裝置的小卡片。
pub fn single(view: &View, device: Option<&Device>) -> UiNode {
    let Some(device) = device else {
        return card(view.size, 0.0, Vec::new());
    };
    if view.size == WidgetSize::Short2x1 {
        let (text, color) = status(view, device, 80.0);
        return card(
            view.size,
            0.0,
            vec![
                UiNode::Spacer,
                row(
                    6.0,
                    vec![
                        column(
                            2.0,
                            vec![
                                label(&device.name, 13.0, 500, SemanticColor::Primary),
                                value(text, 12.0, 500, color),
                            ],
                        )
                        .with_flex_share(1.0),
                        if device.on.is_some() {
                            power_switch(view, device)
                        } else {
                            icon(device.icon, 22, tone(view, device))
                        },
                    ],
                ),
                UiNode::Spacer,
            ],
        );
    }
    let (text, color) = status(view, device, 52.0);
    let mut children = vec![
        blank(4.0),
        centered(icon(device.icon, 24, tone(view, device))),
        blank(4.0),
        label(
            format!("[center]{}", device.name),
            12.0,
            500,
            SemanticColor::Primary,
        ),
        value(format!("[center]{text}"), 11.5, 500, color),
        UiNode::Spacer,
    ];
    if device.on.is_some() {
        children.push(centered(power_switch(view, device)));
    }
    card(view.size, 2.0, children)
}

/// 這一頁的範圍與總頁數。
fn paged(count: usize, room: usize, page: usize) -> (std::ops::Range<usize>, usize, usize) {
    let pages = count.div_ceil(room.max(1)).max(1);
    let page = page % pages;
    let from = page * room;
    (from..count.min(from + room), page, pages)
}

/// 一排磚；不足的格子留白，磚的寬度不變。
fn tile_row(view: &View, devices: &[&Device], width: f32) -> UiNode {
    row(
        GAP,
        devices
            .iter()
            .map(|d| device_tile(view, d, width))
            .collect(),
    )
}

/// 2×2 與 4×2：標題與兩排磚。放不下時最後一格換成翻頁鍵。
fn tiles(view: &View, columns: usize) -> UiNode {
    #[allow(clippy::cast_precision_loss)] // 欄數只有 2 或 4
    let count = columns as f32;
    let width = ((view.width() - GAP * (count - 1.0)) / count).floor();
    let devices: Vec<&Device> = view.home.devices.iter().collect();
    let room = if devices.len() > columns * 2 {
        columns * 2 - 1
    } else {
        columns * 2
    };
    let (range, page, pages) = paged(devices.len(), room, view.page);
    let mut cells: Vec<UiNode> = devices[range]
        .iter()
        .map(|d| device_tile(view, d, width))
        .collect();
    if pages > 1 {
        cells.resize_with(room, || blank(TILE - 2.0).with_width(width));
        let more = format!("+{}", devices.len() - room);
        cells.push(
            UiNode::VStack {
                gap: 1.0,
                padding: 7.0,
                children: vec![
                    crate::view::panel(Some(format!("page:{}", (page + 1) % pages))),
                    row(
                        0.0,
                        vec![
                            icon("chevron_right", 17, "secondary"),
                            UiNode::Spacer,
                            value(more, 12.0, 500, SemanticColor::Secondary),
                        ],
                    ),
                    label("其他", 12.5, 500, SemanticColor::Primary),
                ],
            }
            .with_width(width),
        );
    }
    let mut children = vec![header(view, view.width()), UiNode::Spacer];
    let mut cells = cells.into_iter();
    for at in 0..2 {
        let line: Vec<UiNode> = cells.by_ref().take(columns).collect();
        if line.is_empty() {
            break;
        }
        if at > 0 {
            children.push(blank(GAP));
        }
        children.push(row(GAP, line));
    }
    if view.home.devices.len() <= columns {
        children.push(UiNode::Spacer);
    }
    card(view.size, 0.0, children)
}

/// 2×4：單欄清單，最下面是場景或翻頁。
fn strips(view: &View) -> UiNode {
    const ROOM: usize = 5;
    let devices = &view.home.devices;
    let (range, page, pages) = paged(devices.len(), ROOM, view.page);
    let list = devices[range]
        .iter()
        .map(|d| device_strip(view, d, view.width()))
        .collect();
    let mut children = vec![
        header(view, view.width()),
        blank(6.0),
        column(GAP, list),
        UiNode::Spacer,
    ];
    if pages > 1 {
        children.push(centered(pager(page, pages)));
    } else if !view.home.scenes.is_empty() {
        let scenes = view.home.scenes.iter().take(1);
        children.extend(scenes.map(|s| scene_pill(view, s, view.width(), 28.0)));
    }
    card(view.size, 0.0, children)
}

/// 一頁裡的一段：房間、右邊的讀數與這一段的裝置。
struct Section<'a> {
    room: &'a str,
    readings: String,
    devices: Vec<&'a Device>,
}

/// 依房間分段並分頁：一間放不下時接到下一頁，同一間的小標會再寫一次。
fn sections<'a>(view: &View<'a>, columns: usize, height: f32) -> Vec<Vec<Section<'a>>> {
    let mut pages: Vec<Vec<Section<'a>>> = vec![Vec::new()];
    let mut left = height;
    for (room, members) in view.home.rooms() {
        // 讀數寫在小標右邊，感測器就不用再占一格；整間只有感測器時仍排成磚
        let (sensors, mut devices): (Vec<&Device>, Vec<&Device>) =
            members.iter().partition(|d| d.is_sensor());
        let readings = if devices.is_empty() {
            devices = sensors;
            String::new()
        } else {
            let online = |d: &&&Device| d.link == crate::model::Link::Online;
            let texts = sensors.iter().filter(online).flat_map(|d| d.readings());
            texts
                .map(|(_, t)| t)
                .take(3)
                .collect::<Vec<_>>()
                .join(" · ")
        };
        let mut rows = devices.chunks(columns).peekable();
        while rows.peek().is_some() {
            let empty = pages.last().is_none_or(Vec::is_empty);
            let head = LABEL + if empty { 0.0 } else { ROOM_GAP };
            if left < head + TILE && !empty {
                pages.push(Vec::new());
                left = height;
                continue;
            }
            left -= head;
            let mut taken = Vec::new();
            while left >= TILE || taken.is_empty() {
                let Some(line) = rows.next() else { break };
                taken.extend_from_slice(line);
                left -= TILE + GAP;
            }
            left += GAP;
            if let Some(page) = pages.last_mut() {
                page.push(Section {
                    room,
                    readings: readings.clone(),
                    devices: taken,
                });
            }
        }
    }
    pages
}

/// 分組的磚格。
fn groups(view: &View, page: &[Section], columns: usize, width: f32) -> UiNode {
    let list = page
        .iter()
        .map(|section| {
            let name = if section.room.is_empty() {
                "其他"
            } else {
                section.room
            };
            let mut lines = vec![row(
                8.0,
                vec![
                    caption(name),
                    UiNode::Spacer,
                    value(&section.readings, 12.0, 500, SemanticColor::Secondary),
                ],
            )];
            lines.extend(
                section
                    .devices
                    .chunks(columns)
                    .map(|line| tile_row(view, line, width)),
            );
            column(GAP, lines)
        })
        .collect();
    column(ROOM_GAP, list)
}

/// 4×4：依房間分組的三欄磚格，底列是場景與重新整理。
fn large(view: &View) -> UiNode {
    let pages = sections(view, 3, 246.0);
    let page = view.page % pages.len().max(1);
    let shown = pages.get(page).map_or(&[][..], Vec::as_slice);
    let room = if pages.len() > 1 { 2 } else { 3 };
    let mut footer: Vec<UiNode> = view
        .home
        .scenes
        .iter()
        .take(room)
        .map(|s| scene_pill(view, s, 84.0, 28.0))
        .collect();
    footer.push(UiNode::Spacer);
    if pages.len() > 1 {
        footer.push(pager(page, pages.len()));
    }
    footer.push(refresh_button(view));
    card(
        view.size,
        0.0,
        vec![
            header(view, view.width()),
            blank(6.0),
            groups(view, shown, 3, 98.0),
            UiNode::Spacer,
            row(6.0, footer),
        ],
    )
}

/// 6×4：左邊依房間分組的磚格，右邊場景與正在使用的裝置。
fn wide(view: &View) -> UiNode {
    const LEFT: f32 = 304.0;
    const RIGHT: f32 = 151.0;
    let pages = sections(view, 3, 281.0);
    let page = view.page % pages.len().max(1);
    let shown = pages.get(page).map_or(&[][..], Vec::as_slice);
    let left = column(6.0, vec![header(view, LEFT), groups(view, shown, 3, 98.0)]).with_width(LEFT);

    let mut right = Vec::new();
    let scenes = &view.home.scenes;
    if !scenes.is_empty() {
        right.push(caption("場景"));
        for pair in scenes.iter().take(6).collect::<Vec<_>>().chunks(2) {
            let pair = pair.iter().map(|s| scene_pill(view, s, 73.0, 30.0));
            right.push(row(GAP, pair.collect()));
        }
        right.push(blank(4.0));
    }
    // 場景用掉幾列，剩下的高度就少放幾台
    let room = 5 - scenes.len().min(6).div_ceil(2);
    let open: Vec<&Device> = running(view).take(room + 1).collect();
    right.push(caption("現在開著"));
    if open.is_empty() {
        right.push(label("沒有裝置開著", 12.0, 500, SemanticColor::Tertiary));
    }
    right.extend(open.iter().take(room).map(|d| device_line(view, d, RIGHT)));
    right.push(UiNode::Spacer);
    let mut footer = Vec::new();
    if pages.len() > 1 {
        footer.push(pager(page, pages.len()));
    }
    footer.push(UiNode::Spacer);
    footer.push(refresh_button(view));
    right.push(row(0.0, footer));
    card(
        view.size,
        0.0,
        vec![row(
            12.0,
            vec![
                left,
                UiNode::Divider { vertical: true },
                column(6.0, right).with_width(RIGHT),
            ],
        )],
    )
}

/// 開著的裝置。
pub fn running<'a>(view: &View<'a>) -> impl Iterator<Item = &'a Device> {
    let online = |d: &&Device| d.on == Some(true) && d.link == crate::model::Link::Online;
    view.home.devices.iter().filter(online)
}
