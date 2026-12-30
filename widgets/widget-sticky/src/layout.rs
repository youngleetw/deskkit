//! 七種尺寸的版面：整張卡片一種淡色，字靠左靠上，按鈕固定在底列。

use deskkit_sdk::time::LocalDateTime;
use deskkit_sdk::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, FlatNodeKind, FlatUiNode, SemanticColor, UiNode,
    WidgetSize, empty_state,
};

use crate::notes::{Board, Note, Tint};
use crate::wrap;

/// 按鈕的邊長 (DIP)。
const KEY_DIP: f32 = 28.0;
/// 卡片的圓角 (DIP)，與宿主畫的相同。
const CARD_RADIUS_DIP: f32 = 24.0;
/// 內文的字級 (DIP)，由大到小：字少時放大，字多時縮到最小的那一級，再放不下才截短。
const SIZES_WIDE: &[f32] = &[22.0, 20.0, 17.0, 15.0];
const SIZES: &[f32] = &[20.0, 17.0, 15.0];
const SIZES_SMALL: &[f32] = &[15.0, 13.0];
/// 有標題時內文的字級。
const SIZES_TITLED: &[f32] = &[17.0, 15.0];
/// 大卡片上一行就寫得完、又沒有標題的短句。
const SIZE_SHORT_LINE: f32 = 28.0;
/// 幾行以上算是長文，改用一般字重。
const LONG_LINES: usize = 4;
const LINE_GAP: f32 = 1.0;
/// 一行文字的高度是字級的幾倍。
const LINE_HEIGHT: f32 = 1.47;
/// 沒有內容時的提示。
const HINT: &str = "按鉛筆寫點什麼";
const HINT_SHORT: &str = "寫點什麼";
/// 日期與其他次要說明的字級 (DIP)。
const NOTE_SIZE: f32 = 11.5;
/// 其他便條紙摘要每一行的高度與左右寬度的差 (DIP)。
const SLIP_LINE: f32 = 16.0;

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
            body(board, size, 52.0, 101.0),
            UiNode::Spacer,
            row(0.0, vec![key("ask_edit", "pencil").with_width(52.0)]),
        ],
        WidgetSize::Short2x1 => vec![
            UiNode::Spacer,
            row(
                8.0,
                vec![
                    body(board, size, 100.0, 46.0).with_width(102.0),
                    key("ask_edit", "pencil"),
                ],
            ),
            UiNode::Spacer,
        ],
        WidgetSize::Small2x2 => note_page(board, offset_min, size, 128.0, 92.0, vec![]),
        WidgetSize::Medium4x2 => {
            note_page(board, offset_min, size, 304.0, 92.0, vec![add_key(board)])
        }
        WidgetSize::Tall2x4 => note_page(board, offset_min, size, 128.0, 264.0, vec![]),
        WidgetSize::Large4x4 => large(board, offset_min),
        WidgetSize::XLarge6x4 => vec![UiNode::HStack {
            gap: 12.0,
            padding: 0.0,
            children: vec![
                column(
                    0.0,
                    note_page(board, offset_min, size, 304.0, 264.0, vec![add_key(board)]),
                )
                .with_width(304.0),
                UiNode::Divider { vertical: true },
                list(board, offset_min).with_flex_share(1.0),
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

/// 4×4：目前這一則，下面兩欄並排最多四則其他的；目前這一則寫滿時只留一列，內文多幾行。
fn large(board: &Board, offset_min: i32) -> Vec<UiNode> {
    const SIZE: WidgetSize = WidgetSize::Large4x4;
    const HEIGHT: f32 = 262.0;
    /// 分隔線、小標題與上下間距
    const HEAD: f32 = 45.0;
    /// 每一列兩行字與下方間距
    const ROW: f32 = 2.0 * SLIP_LINE + 12.0;
    let add = vec![add_key(board)];
    let count = board.others().count();
    if count == 0 {
        return note_page(board, offset_min, SIZE, 304.0, HEIGHT, add);
    }
    let roomy = HEIGHT - HEAD - 2.0 * ROW;
    let rows: u8 = if count > 2
        && board
            .shown()
            .is_none_or(|n| page(n, SIZE, 304.0, roomy).whole)
    {
        2
    } else {
        1
    };
    let height = HEIGHT - HEAD - f32::from(rows) * ROW;
    let mut out = note_page(board, offset_min, SIZE, 304.0, height, add);
    let foot = out.pop();
    out.extend([
        UiNode::Divider { vertical: false },
        space(10.0),
        row(
            0.0,
            vec![
                text("其他便條紙", 12.0, 600, SemanticColor::Secondary, true),
                UiNode::Spacer,
                text(
                    &format!("{count} 則"),
                    12.0,
                    500,
                    SemanticColor::Secondary,
                    false,
                ),
            ],
        ),
        space(8.0),
    ]);
    // 只有一則時用整張卡片的寬度
    let width = if count == 1 { 304.0 } else { 144.0 };
    let mut cells = board
        .others()
        .take(usize::from(rows) * 2)
        .map(|(at, note)| slip(at, note, width, 1, offset_min).with_width(width));
    while let Some(left) = cells.next() {
        let mut pair = vec![left];
        pair.extend(cells.next());
        out.push(row(16.0, pair));
        out.push(space(12.0));
    }
    out.extend(foot);
    out
}

/// 一則便條的內文與底列。`height` 是文字可以用的高度；`keys` 放在換顏色鍵的左邊。
fn note_page(
    board: &Board,
    offset_min: i32,
    size: WidgetSize,
    width: f32,
    height: f32,
    mut keys: Vec<UiNode>,
) -> Vec<UiNode> {
    let mut out = vec![body(board, size, width, height)];
    if board.shown().is_some() {
        out.push(UiNode::Spacer);
    }
    keys.push(tint_key());
    // 大卡片另外列出其他幾則，其他尺寸只有這裡看得出來還有幾則
    let place = match size {
        WidgetSize::Medium4x2 => Place::Words,
        WidgetSize::Small2x2 | WidgetSize::Tall2x4 => Place::Short,
        _ => Place::Hidden,
    };
    out.push(foot(board, offset_min, place, keys));
    out
}

/// 排好的一則：標題（沒有時為 `None`）與內文。
struct Page<'a> {
    title: Option<(&'a str, f32)>,
    size: f32,
    lines: Vec<String>,
    /// 全部放得下
    whole: bool,
}

/// 依卡片尺寸排一則便條。標題的字級固定，內文依字數選；大字只留給一行寫得完的短句。
fn page(note: &Note, size: WidgetSize, width: f32, height: f32) -> Page<'_> {
    const TITLE_GAP: f32 = 6.0;
    let (title_size, titled, plain): (f32, &[f32], &[f32]) = match size {
        WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => (0.0, &[], SIZES_SMALL),
        WidgetSize::Small2x2 => (0.0, &[], SIZES),
        WidgetSize::Medium4x2 => (17.0, SIZES_TITLED, SIZES),
        WidgetSize::Tall2x4 => (20.0, SIZES_TITLED, SIZES),
        WidgetSize::Large4x4 => (22.0, SIZES, SIZES_WIDE),
        WidgetSize::XLarge6x4 => (24.0, SIZES_WIDE, SIZES_WIDE),
    };
    if let Some((title, rest)) = split_title(&note.text).filter(|_| !titled.is_empty()) {
        // 標題一定只有一行，太長的不算標題
        if wrap::ink_ems(title) * title_size <= width {
            let left = height - title_size * LINE_HEIGHT - TITLE_GAP;
            let (size, lines, whole) = fit(rest, titled, width, left);
            return Page {
                title: Some((title, title_size)),
                size,
                lines,
                whole,
            };
        }
    }
    let large = matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4);
    if large && !note.text.contains('\n') && wrap::ink_ems(&note.text) * SIZE_SHORT_LINE <= width {
        let (lines, whole) = wrap::lines(&note.text, SIZE_SHORT_LINE, width, 1);
        if whole {
            return Page {
                title: None,
                size: SIZE_SHORT_LINE,
                lines,
                whole,
            };
        }
    }
    let (size, lines, whole) = fit(&note.text, plain, width, height);
    Page {
        title: None,
        size,
        lines,
        whole,
    }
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

/// 6×4 右欄：其他便條紙。則數少時每一則多放幾行。
fn list(board: &Board, offset_min: i32) -> UiNode {
    let count = board.others().count();
    // (每則幾行, 間距)：最多的七則也全部列得出來
    let (lines, gap) = match count {
        0..=2 => (4, 16.0),
        3 | 4 => (2, 14.0),
        5 => (1, 16.0),
        6 => (1, 12.0),
        _ => (1, 7.0),
    };
    let mut out = vec![
        text("其他便條紙", 13.0, 600, SemanticColor::Secondary, true),
        space(12.0),
    ];
    for (n, (at, note)) in board.others().enumerate() {
        if n > 0 {
            out.push(space(gap));
        }
        out.push(slip(at, note, 152.0, lines, offset_min));
    }
    if count == 0 {
        let hint = if board.shown().is_some() {
            "按＋再寫一則"
        } else {
            "寫好的會列在這裡"
        };
        out.push(text(hint, 12.0, 400, SemanticColor::Tertiary, true));
    }
    column(0.0, out)
}

/// 其他便條紙的一則摘要：左側色條，右側幾行字，整塊可以點。
///
/// 最後一行固定是日期，色條的高度就是文字的高度。
fn slip(at: usize, note: &Note, width: f32, rows: usize, offset_min: i32) -> UiNode {
    let (lines, _) = wrap::lines(&note.text, 12.0, width - 14.0, rows);
    let mut cells: Vec<UiNode> = lines
        .iter()
        .map(|line| text(line, 12.0, 400, SemanticColor::Primary, true))
        .collect();
    let date = date_text(note, offset_min);
    cells.push(text(&date, NOTE_SIZE, 400, SemanticColor::Tertiary, true));
    let height = f32::from(u8::try_from(cells.len()).unwrap_or(2)) * SLIP_LINE;
    let strip = UiNode::VStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![panel(note.tint, true, 2.0), space(height)],
    }
    .with_width(4.0);
    row(
        8.0,
        vec![
            strip,
            column(0.0, cells).with_flex_share(1.0),
            UiNode::Button {
                action_id: format!("show:{at}"),
                label: String::new(),
                icon: Some("pencil:cover".to_string()),
            },
        ],
    )
}

/// 最後編輯的日期。不寫「今天」：這張卡片不會自己醒來，過了午夜就不對了。
fn date_text(note: &Note, offset_min: i32) -> String {
    let day = LocalDateTime::from_unix_ms(note.edited_ms, offset_min);
    format!("{}/{}", day.month, day.day)
}

/// 底列要不要寫這是第幾則。
#[derive(Clone, Copy)]
enum Place {
    Hidden,
    /// 「1/5」
    Short,
    /// 「第 1 則，共 5 則」
    Words,
}

/// 底列：日期（有 `place` 時加上這是第幾則）在左，按鈕在右。
fn foot(board: &Board, offset_min: i32, place: Place, keys: Vec<UiNode>) -> UiNode {
    let label = board.shown().map_or_else(String::new, |note| {
        let date = date_text(note, offset_min);
        let (at, count) = board.place();
        match place {
            Place::Words if count > 1 => format!("{date} · 第 {at} 則，共 {count} 則"),
            Place::Short if count > 1 => format!("{date}\u{200a}·\u{200a}{at}/{count}"),
            _ => date,
        }
    });
    let mut children = vec![
        // 用完剩下的寬度：多一個彈性間隔就多一段間距，窄卡片寫不下第幾則
        text(&label, NOTE_SIZE, 400, SemanticColor::Tertiary, true).with_flex_share(1.0),
    ];
    children.extend(keys);
    children.push(key("ask_edit", "pencil"));
    row(8.0, children)
}

/// 標題與內文；沒有內容時是共用的空狀態，一格寬或一格高時是一行提示。
fn body(board: &Board, size: WidgetSize, width: f32, height: f32) -> UiNode {
    let Some(note) = board.shown() else {
        if !size.is_slim() {
            return empty_state(size, "pencil", "還沒有便條", Some(HINT), None);
        }
        let narrow = size == WidgetSize::Narrow1x2;
        let hint = if narrow { HINT_SHORT } else { HINT };
        return text(hint, 13.0, 400, SemanticColor::Tertiary, false);
    };
    let page = page(note, size, width, height);
    // 有標題的內文與長文用一般字重，整片才不會太重
    let weight = if page.title.is_some() || page.lines.len() >= LONG_LINES {
        400
    } else {
        500
    };
    let paragraph = column(
        LINE_GAP,
        page.lines
            .iter()
            .map(|line| text(line, page.size, weight, SemanticColor::Primary, true))
            .collect(),
    );
    match page.title {
        Some((title, size)) => column(
            6.0,
            vec![
                text(title, size, 600, SemanticColor::Primary, true),
                paragraph,
            ],
        ),
        None => paragraph,
    }
}

/// 整段放得下的最大字級；都放不下時用最小的一級並截短。
///
/// 輸入時每按一個鍵都會重排一次：先用總寬度略過不可能放得下的字級，長文只需要拆行一次。
fn fit(content: &str, sizes: &[f32], width: f32, height: f32) -> (f32, Vec<String>, bool) {
    let ems = wrap::ink_ems(content);
    let mut last = (15.0, Vec::new(), true);
    for (index, size) in sizes.iter().copied().enumerate() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rows = ((height + LINE_GAP) / (size * LINE_HEIGHT + LINE_GAP)).max(1.0) as u8;
        if index + 1 < sizes.len() && ems * size > width * f32::from(rows) {
            continue;
        }
        let (lines, whole) = wrap::lines(content, size, width, usize::from(rows));
        last = (size, lines, whole);
        if whole {
            break;
        }
    }
    last
}

/// 換顏色的鍵：與其他鍵一樣大的圓鈕，中間是四種顏色；點一下換成下一種。
fn tint_key() -> UiNode {
    const DOT: f32 = 6.0;
    const GAP: f32 = 3.0;
    let dot = |tint: Tint| {
        UiNode::VStack {
            gap: 0.0,
            padding: DOT * 0.5,
            children: vec![panel(tint, true, DOT * 0.5)],
        }
        .with_width(DOT)
    };
    let [first, second, third, fourth] = Tint::ALL;
    UiNode::VStack {
        gap: GAP,
        padding: (KEY_DIP - DOT * 2.0 - GAP) * 0.5,
        children: vec![
            UiNode::Image {
                asset_id: "panel:key".to_string(),
                corner_radius: KEY_DIP * 0.5,
            },
            row(GAP, vec![dot(first), dot(second)]),
            row(GAP, vec![dot(fourth), dot(third)]),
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
