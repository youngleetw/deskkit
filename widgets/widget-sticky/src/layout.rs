//! 七種尺寸的版面：整張卡片一種淡色，字靠左靠上，按鈕固定在底列。

use deskkit_sdk::time::LocalDateTime;
use deskkit_sdk::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, FlatNodeKind, FlatUiNode, SemanticColor, UiNode,
    WidgetSize,
};

use crate::notes::{Board, Note, Tint};
use crate::wrap;

/// 按鈕的邊長 (DIP)。
const KEY_DIP: f32 = 30.0;
/// 卡片的圓角 (DIP)，與宿主畫的相同。
const CARD_RADIUS_DIP: f32 = 24.0;
/// 內文的字級 (DIP)，由大到小：字少時放大，字多時縮到最小的那一級，再放不下才截短。
const SIZES_BIG: &[f32] = &[32.0, 28.0, 24.0, 20.0, 17.0, 15.0];
const SIZES: &[f32] = &[20.0, 17.0, 15.0];
const SIZES_SMALL: &[f32] = &[15.0, 13.0];
const LINE_GAP: f32 = 1.0;
/// 一行文字的高度是字級的幾倍。
const LINE_HEIGHT: f32 = 1.32;
/// 沒有內容時的提示。
const HINT: &str = "按鉛筆寫點什麼";
const HINT_SHORT: &str = "寫點什麼";
/// 還沒有其他便條紙時的說明。
const NO_OTHERS: &str = "按＋再寫一則";

/// 整張卡片。
pub fn card(size: WidgetSize, board: &Board, offset_min: i32) -> UiNode {
    let slim = matches!(size, WidgetSize::Narrow1x2 | WidgetSize::Short2x1);
    let padding = if slim {
        CARD_PADDING_SLIM_DIP
    } else {
        CARD_PADDING_DIP
    };
    let content = match size {
        WidgetSize::Narrow1x2 => vec![
            body(board, SIZES_SMALL, 52.0, 98.0),
            UiNode::Spacer,
            row(0.0, vec![key("ask_edit", "pencil").with_width(52.0)]),
        ],
        WidgetSize::Short2x1 => vec![
            UiNode::Spacer,
            row(
                8.0,
                vec![
                    body(board, SIZES_SMALL, 100.0, 46.0).with_width(102.0),
                    key("ask_edit", "pencil"),
                ],
            ),
            UiNode::Spacer,
        ],
        WidgetSize::Small2x2 => vec![
            body(board, SIZES, 128.0, 90.0),
            UiNode::Spacer,
            foot(board, offset_min, false, vec![tint_key(board.tint())]),
        ],
        WidgetSize::Medium4x2 => vec![
            body(board, SIZES, 304.0, 90.0),
            UiNode::Spacer,
            foot(board, offset_min, false, vec![tint_key(board.tint())]),
        ],
        WidgetSize::Tall2x4 => vec![
            body(board, SIZES, 128.0, 264.0),
            UiNode::Spacer,
            foot(board, offset_min, false, vec![tint_key(board.tint())]),
        ],
        WidgetSize::Large4x4 => large(board, offset_min),
        WidgetSize::XLarge6x4 => vec![UiNode::HStack {
            gap: 12.0,
            padding: 0.0,
            children: vec![
                column(0.0, big_note(board, offset_min, 264.0, vec![])).with_width(304.0),
                UiNode::Divider { vertical: true },
                list(board).with_flex_share(1.0),
            ],
        }],
    };
    let mut children = vec![panel(board.tint(), false, CARD_RADIUS_DIP)];
    children.extend(content);
    UiNode::VStack {
        gap: 0.0,
        padding,
        children,
    }
}

/// 4×4：目前這一則，下面兩欄並排最多四則其他的。
fn large(board: &Board, offset_min: i32) -> Vec<UiNode> {
    let next: Vec<UiNode> = board
        .others()
        .take(4)
        .map(|(at, note)| slip(at, note, 144.0, 2).with_width(144.0))
        .collect();
    let add = vec![add_key(board)];
    let rows = u8::try_from(next.len().div_ceil(2)).unwrap_or(0);
    // 其他的每一列高 32，上面空 14、列與列之間空 12
    let others = if rows == 0 {
        0.0
    } else {
        f32::from(rows) * 44.0 + 14.0
    };
    let mut out = big_note(board, offset_min, 262.0 - others, add);
    let foot = out.pop();
    let mut cells = next.into_iter();
    while let Some(left) = cells.next() {
        let mut pair = vec![left];
        pair.extend(cells.next());
        out.push(row(16.0, pair));
        out.push(space(12.0));
    }
    out.extend(foot);
    out
}

/// 大張的一則：標題、內文與底列。`height` 是文字可以用的高度；`keys` 放在色點左邊。
fn big_note(board: &Board, offset_min: i32, height: f32, mut keys: Vec<UiNode>) -> Vec<UiNode> {
    let mut out = Vec::new();
    match board.shown().and_then(|note| split_title(&note.text)) {
        Some((title, rest)) => {
            let (size, lines) = fit(rest, SIZES_BIG, 304.0, height - 50.0);
            // 標題比內文大一級，字重也較重
            out.push(text(title, size + 2.0, 600, SemanticColor::Primary, true));
            out.push(space(6.0));
            out.push(paragraph(&lines, size));
        }
        None => out.push(body(board, SIZES_BIG, 304.0, height)),
    }
    out.push(UiNode::Spacer);
    keys.push(tint_key(board.tint()));
    out.push(foot(board, offset_min, true, keys));
    out
}

/// 標題與其餘內文：第一行夠短，或開頭很快就有句號或冒號時才分開。
fn split_title(note: &str) -> Option<(&str, &str)> {
    const MAX_TITLE: usize = 14;
    let (at, c) = note
        .char_indices()
        .take(MAX_TITLE + 1)
        .find(|(_, c)| matches!(c, '\n' | '：' | '。' | '！' | '？'))?;
    let end = if matches!(c, '！' | '？') {
        at + c.len_utf8()
    } else {
        at
    };
    let rest = note[at + c.len_utf8()..].trim();
    (at > 0 && !rest.is_empty()).then(|| (&note[..end], rest))
}

/// 6×4 右欄：其他便條紙加上新增。則數少時每一則多放幾行，欄位不留一大塊空白。
fn list(board: &Board) -> UiNode {
    let count = board.others().count();
    let (most, lines) = match count {
        0..=2 => (2, 5),
        3 => (3, 4),
        4 => (4, 3),
        _ => (5, 2),
    };
    let mut out = vec![
        text("其他便條紙", 13.0, 600, SemanticColor::Secondary, true),
        space(12.0),
    ];
    for (n, (at, note)) in board.others().take(most).enumerate() {
        if n > 0 {
            out.push(space(12.0));
        }
        out.push(slip(at, note, 152.0, lines));
    }
    if count == 0 {
        out.push(text(NO_OTHERS, 12.0, 400, SemanticColor::Tertiary, true));
    }
    out.push(UiNode::Spacer);
    let left = count.saturating_sub(most);
    let more = if left > 0 {
        format!("還有 {left} 則")
    } else {
        String::new()
    };
    out.push(row(
        6.0,
        vec![
            text(&more, 11.5, 400, SemanticColor::Tertiary, true),
            UiNode::Spacer,
            add_key(board),
        ],
    ));
    column(0.0, out)
}

/// 其他便條紙的一則摘要：左側色條，右側幾行字，整塊可以點。
fn slip(at: usize, note: &Note, width: f32, rows: u8) -> UiNode {
    let mut lines = wrap::lines(&note.text, 12.0, width - 14.0, usize::from(rows));
    // 字少的也佔同樣的高度，每一則整齊
    lines.resize(usize::from(rows), " ".to_string());
    let strip = UiNode::VStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![panel(note.tint, true, 2.0), space(16.0 * f32::from(rows))],
    }
    .with_width(4.0);
    row(
        8.0,
        vec![
            strip,
            column(
                0.0,
                lines
                    .iter()
                    .map(|line| text(line, 12.0, 400, SemanticColor::Primary, true))
                    .collect(),
            )
            .with_flex_share(1.0),
            UiNode::Button {
                action_id: format!("show:{at}"),
                label: String::new(),
                icon: Some("pencil:cover".to_string()),
            },
        ],
    )
}

/// 底列：日期（大張加上字數）在左，按鈕在右。
fn foot(board: &Board, offset_min: i32, count: bool, keys: Vec<UiNode>) -> UiNode {
    let label = board.shown().map_or_else(String::new, |note| {
        let day = LocalDateTime::from_unix_ms(note.edited_ms, offset_min);
        let date = format!("{}/{}", day.month, day.day);
        if count {
            format!("{date} · {} 字", note.text.chars().count())
        } else {
            date
        }
    });
    let mut children = vec![
        text(&label, 11.5, 400, SemanticColor::Tertiary, true),
        UiNode::Spacer,
    ];
    children.extend(keys);
    children.push(key("ask_edit", "pencil"));
    row(8.0, children)
}

/// 內文，字級依字數決定；沒有內容時是靠左靠上的提示。
fn body(board: &Board, sizes: &[f32], width: f32, height: f32) -> UiNode {
    if let Some(note) = board.shown() {
        let (size, lines) = fit(&note.text, sizes, width, height);
        return paragraph(&lines, size);
    }
    let hint = if width < 60.0 { HINT_SHORT } else { HINT };
    let size = sizes.last().copied().unwrap_or(15.0);
    column(
        LINE_GAP,
        wrap::lines(hint, size, width, 2)
            .iter()
            .map(|line| text(line, size, 400, SemanticColor::Tertiary, false))
            .collect(),
    )
}

/// 整段放得下的最大字級；都放不下時用最小的一級並截短。
fn fit(content: &str, sizes: &[f32], width: f32, height: f32) -> (f32, Vec<String>) {
    let mut last = (15.0, Vec::new());
    for size in sizes.iter().copied() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = ((height + LINE_GAP) / (size * LINE_HEIGHT + LINE_GAP)).max(1.0) as usize;
        let lines = wrap::lines(content, size, width, rows);
        let whole = !lines.last().is_some_and(|line| line.ends_with('…'));
        last = (size, lines);
        if whole {
            break;
        }
    }
    last
}

fn paragraph(lines: &[String], size: f32) -> UiNode {
    column(
        LINE_GAP,
        lines
            .iter()
            .map(|line| text(line, size, 500, SemanticColor::Primary, true))
            .collect(),
    )
}

/// 換顏色的鍵：與其他鍵一樣大的圓鈕，中間是現在的顏色；點一下換成下一種。
fn tint_key(tint: Tint) -> UiNode {
    let fill = |tone: &str, corner_radius: f32| UiNode::Image {
        asset_id: format!("panel:{tone}"),
        corner_radius,
    };
    let dot = UiNode::VStack {
        gap: 0.0,
        padding: 7.0,
        children: vec![panel(tint, true, 7.0)],
    }
    .with_width(14.0);
    UiNode::VStack {
        gap: 0.0,
        padding: 8.0,
        children: vec![
            fill("key", KEY_DIP * 0.5),
            dot,
            UiNode::Button {
                action_id: "color".to_string(),
                label: String::new(),
                icon: Some("appearance:cover".to_string()),
            },
        ],
    }
    .with_width(KEY_DIP)
}

fn add_key(board: &Board) -> UiNode {
    let icon = if board.is_full() {
        "plus:disabled"
    } else {
        "plus"
    };
    key("ask_add", icon)
}

fn key(action_id: &str, icon: &str) -> UiNode {
    UiNode::Button {
        action_id: action_id.to_string(),
        label: String::new(),
        icon: Some(icon.to_string()),
    }
    .with_size_hint(KEY_DIP)
    .with_width(KEY_DIP)
}

/// 鋪滿所在容器的顏色。
fn panel(tint: Tint, solid: bool, corner_radius: f32) -> UiNode {
    let solid = if solid { ":solid" } else { "" };
    UiNode::Image {
        asset_id: format!("panel:{}{solid}", tint.id()),
        corner_radius,
    }
}

const fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

const fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 直欄中固定高度的空白。
const fn space(dip: f32) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: dip * 0.5,
        children: Vec::new(),
    }
}

fn text(content: &str, size: f32, weight: u16, color: SemanticColor, ellipsis: bool) -> UiNode {
    UiNode::Text {
        content: content.to_string(),
        size,
        weight,
        color,
        tabular_nums: false,
        ellipsis,
    }
}

/// 扁平化之後的調整：每一列維持自己的高度，剩下的空間只給 `Spacer`；
/// 只有圖示的按鈕加上螢幕閱讀器的名稱，色底不念。
pub fn finish(size: WidgetSize, nodes: &mut [FlatUiNode]) {
    let root = nodes.first().map(|node| node.id);
    for node in nodes {
        match &node.kind {
            // 左右兩欄佔滿卡片的高度
            FlatNodeKind::HStack if size == WidgetSize::XLarge6x4 && node.parent == root => {
                node.style.flex_grow = 1.0;
            }
            FlatNodeKind::HStack | FlatNodeKind::VStack if !node.style.flex_basis_zero => {
                node.style.flex_grow = 0.0;
            }
            FlatNodeKind::Image { .. } => node.accessible_label = None,
            FlatNodeKind::Button { action_id, .. } => {
                let name = match action_id.as_str() {
                    "ask_edit" => "編輯",
                    "ask_add" => "新增便條紙",
                    "color" => "換顏色",
                    _ => "換到這一則",
                };
                node.accessible_label = Some(name.to_string());
            }
            _ => {}
        }
    }
}
