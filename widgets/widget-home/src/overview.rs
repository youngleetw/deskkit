//! 裝置總覽：一格一台裝置，點一下切換。

use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::model::{Device, Link};
use crate::view::{
    GAP, View, blank, button, caption, caption_with_refresh, card, cells, centered, column,
    device_line, device_name, device_strip, device_tile, halves, header, icon, label, pager,
    power_switch, refresh_button, row, scene_pill, status, tone, value,
};

/// 裝置磚與房間小標的高度，用來決定一頁放得下幾排。
const TILE: f32 = 50.0;
const LABEL: f32 = 21.0;
const ROOM_GAP: f32 = 8.0;

/// 依尺寸排版。
pub fn build(view: &View) -> UiNode {
    // 只有一台時整張卡片都給它
    if let [device] = view.home.devices.as_slice() {
        return crate::single::build(view, device);
    }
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
        let (text, color) = status(view, device, 70.0);
        let key = if device.link == Link::TokenInvalid {
            Some(rejoin(device))
        } else {
            device.on.map(|_| power_switch(view, device))
        };
        let keys = if key.is_some() { 41.0 } else { 0.0 };
        let name = device_name(view, device, view.width() - 27.0 - keys, 12.5, false);
        let words = vec![
            label(name, 12.5, 500, SemanticColor::Primary),
            value(text, 12.0, 500, color),
        ];
        let mut line = vec![
            icon(device.icon, 20, tone(view, device)),
            column(1.0, words).with_flex_share(1.0),
        ];
        line.extend(key);
        return card(
            view.size,
            0.0,
            vec![UiNode::Spacer, row(7.0, line), UiNode::Spacer],
        );
    }
    // 圖示、文字與開關上下平均分布
    let (text, color) = status(view, device, 52.0);
    let words = vec![
        label(
            format!("[center]{}", device_name(view, device, 52.0, 12.0, false)),
            12.0,
            500,
            SemanticColor::Primary,
        ),
        value(format!("[center]{text}"), 11.5, 500, color),
    ];
    let mut children = vec![
        UiNode::Spacer,
        centered(icon(device.icon, 30, tone(view, device))),
        UiNode::Spacer,
        column(1.0, words),
        UiNode::Spacer,
    ];
    if device.link == Link::TokenInvalid {
        children.push(rejoin(device));
    } else if device.on.is_some() {
        children.push(centered(power_switch(view, device)));
    }
    card(view.size, 0.0, children)
}

/// 小卡片上的「重新加入」：開啟管理中心的那台裝置。
fn rejoin(device: &Device) -> UiNode {
    button(
        format!("manage:{}", device.id),
        "加入",
        Some(":primary"),
        30.0,
    )
}

/// 這一頁的範圍與總頁數。
fn paged(count: usize, room: usize, page: usize) -> (std::ops::Range<usize>, usize, usize) {
    let pages = count.div_ceil(room.max(1)).max(1);
    let page = page % pages;
    let from = page * room;
    (from..count.min(from + room), page, pages)
}

/// 一排磚；不足的格子留白，磚的寬度不變。
fn tile_row(view: &View, devices: &[&Device], columns: usize, width: f32) -> UiNode {
    let tiles = devices.iter().map(|d| device_tile(view, d, width, true));
    cells(tiles.collect(), columns)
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
    let mut tiles: Vec<UiNode> = devices[range]
        .iter()
        .map(|d| device_tile(view, d, width, false))
        .collect();
    if pages > 1 {
        tiles.resize_with(room, || blank(TILE - 2.0).with_width(width));
        let more = format!("+{}", devices.len() - room);
        tiles.push(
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
    let mut children = vec![header(view, view.width(), false), UiNode::Spacer];
    let mut tiles = tiles.into_iter();
    for at in 0..2 {
        let line: Vec<UiNode> = tiles.by_ref().take(columns).collect();
        if line.is_empty() {
            break;
        }
        if at > 0 {
            children.push(blank(GAP));
        }
        children.push(cells(line, columns));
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
        header(view, view.width(), false),
        blank(4.0),
        column(4.0, list),
        UiNode::Spacer,
    ];
    if pages > 1 {
        children.push(centered(pager(page, pages)));
    } else if !view.home.scenes.is_empty() {
        let scenes = view.home.scenes.iter().take(1);
        children.extend(scenes.map(|s| scene_pill(view, s, view.width())));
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
            let online = |d: &&&Device| d.link == Link::Online;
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
fn groups(view: &View, page: &[Section], columns: usize, width: f32, height: f32) -> UiNode {
    // 用剩的高度平均放在房間之間，卡片下半部不會空一大塊
    let used: f32 = page
        .iter()
        .map(|s| {
            #[allow(clippy::cast_precision_loss)] // 一頁最多十幾排
            let rows = s.devices.len().div_ceil(columns) as f32;
            LABEL + rows * (TILE + GAP) - GAP
        })
        .sum();
    #[allow(clippy::cast_precision_loss)]
    let between = page.len().saturating_sub(1).max(1) as f32;
    let gap = ((height - used) / between).clamp(ROOM_GAP, 22.0);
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
                    .map(|line| tile_row(view, line, columns, width)),
            );
            column(GAP, lines)
        })
        .collect();
    column(gap, list)
}

/// 4×4：依房間分組的三欄磚格，底列是場景與翻頁。
fn large(view: &View) -> UiNode {
    let pages = sections(view, 3, 246.0);
    let page = view.page % pages.len().max(1);
    let shown = pages.get(page).map_or(&[][..], Vec::as_slice);
    // 底列排滿整個寬度；翻頁鍵寬 88
    let (room, pill) = if pages.len() > 1 {
        (2, 99.0)
    } else {
        (3, 97.0)
    };
    let mut footer: Vec<UiNode> = view
        .home
        .scenes
        .iter()
        .take(room)
        .map(|s| scene_pill(view, s, pill))
        .collect();
    footer.push(UiNode::Spacer);
    if pages.len() > 1 {
        footer.push(pager(page, pages.len()));
    }
    card(
        view.size,
        0.0,
        vec![
            header(view, view.width(), true),
            blank(6.0),
            groups(view, shown, 3, 98.0, 236.0),
            UiNode::Spacer,
            row(6.0, footer),
        ],
    )
}

/// 6×4：左邊依房間分組的磚格，右邊場景與正在使用的裝置。
fn wide(view: &View) -> UiNode {
    const LEFT: f32 = 289.0;
    const RIGHT: f32 = 166.0;
    let pages = sections(view, 3, 281.0);
    let page = view.page % pages.len().max(1);
    let shown = pages.get(page).map_or(&[][..], Vec::as_slice);
    let left = column(
        6.0,
        vec![
            header(view, LEFT, false),
            groups(view, shown, 3, 93.0, 281.0),
        ],
    )
    .with_width(LEFT);

    let mut right = Vec::new();
    let scenes = &view.home.scenes;
    if !scenes.is_empty() {
        right.push(caption_with_refresh(view, "場景"));
        for pair in scenes.iter().take(6).collect::<Vec<_>>().chunks(2) {
            let pair = pair.iter().map(|s| scene_pill(view, s, 80.0));
            right.push(cells(pair.collect(), 2));
        }
    }
    // 場景與翻頁鍵用掉幾列，剩下的高度就少放幾台
    let room = 7 - scenes.len().min(6).div_ceil(2) - usize::from(pages.len() > 1);
    right.push(column(2.0, open_now(view, room, RIGHT, scenes.is_empty())));
    right.push(UiNode::Spacer);
    if pages.len() > 1 {
        right.push(centered(pager(page, pages.len())));
    }
    halves(view.size, left, column(5.0, right).with_width(RIGHT))
}

/// 「現在開著」的小標與最多 `most` 台；放不下的台數寫在小標右邊，`refresh` 時最右邊是重新整理鍵。
pub fn open_now(view: &View, most: usize, width: f32, refresh: bool) -> Vec<UiNode> {
    let open: Vec<&Device> = running(view).collect();
    let mut title = vec![caption("現在開著"), UiNode::Spacer];
    if open.len() > most {
        let more = format!("+{}", open.len() - most);
        title.push(value(more, 12.0, 500, SemanticColor::Secondary));
    }
    if refresh {
        title.push(refresh_button(view));
    }
    let mut lines = vec![row(4.0, title)];
    lines.extend(open.iter().take(most).map(|d| device_line(view, d, width)));
    if open.is_empty() {
        lines.push(label("沒有裝置開著", 12.0, 500, SemanticColor::Tertiary));
    }
    lines
}

/// 開著的裝置。
fn running<'a>(view: &View<'a>) -> impl Iterator<Item = &'a Device> {
    let online = |d: &&Device| d.on == Some(true) && d.link == Link::Online;
    view.home.devices.iter().filter(online)
}
