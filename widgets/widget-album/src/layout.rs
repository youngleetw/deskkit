//! 七種尺寸的版面：照片格、日期、播放鍵，以及沒有照片時的說明。
//!
//! 播放鍵的位置只看尺寸與選的版面：暫停、日期或只有一張照片都不會讓它們移動。2×2 以上在第一張
//! 照片正中央，不壓在照片之間的細縫上，也不碰到左下角的日期。

use deskkit_sdk::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, FlatNodeKind, FlatUiNode, SemanticColor, UiNode,
    WidgetSize, empty_state,
};

use crate::Settings;
use crate::states::{AlbumState, Phase};

/// 播放鍵的邊長與間距 (DIP)。
const KEY_DIP: f32 = 32.0;
const KEY_GAP_DIP: f32 = 8.0;
/// 日期離照片左緣與下緣的距離 (DIP)。
const CAPTION_LEFT_DIP: f32 = 14.0;
const CAPTION_BOTTOM_DIP: f32 = 12.0;
/// 1×2 播放鍵離卡片下緣的距離 (DIP)。
const KEY_BOTTOM_DIP: f32 = 12.0;
/// 右上角繼續鍵的邊長與離上緣的距離 (DIP)。
const MARK_DIP: f32 = 28.0;
const MARK_TOP_DIP: f32 = 8.0;
/// 沒有照片時底部按鈕的高度 (DIP)；四格寬以上高一點。
const TEXT_KEY_DIP: f32 = 30.0;
const WIDE_KEY_DIP: f32 = 32.0;

/// 拼貼的格子 `(左, 上, 寬, 高)`，中間留 2 DIP 的細縫；小尺寸只有一格。
pub const fn collage(size: WidgetSize) -> &'static [(f32, f32, f32, f32)] {
    match size {
        WidgetSize::Medium4x2 => &[(0.0, 0.0, 167.0, 160.0), (169.0, 0.0, 167.0, 160.0)],
        WidgetSize::Tall2x4 => &[(0.0, 0.0, 160.0, 167.0), (0.0, 169.0, 160.0, 167.0)],
        WidgetSize::Large4x4 => &[
            (0.0, 0.0, 336.0, 222.0),
            (0.0, 224.0, 167.0, 112.0),
            (169.0, 224.0, 167.0, 112.0),
        ],
        WidgetSize::XLarge6x4 => &[
            (0.0, 0.0, 336.0, 336.0),
            (338.0, 0.0, 174.0, 167.0),
            (338.0, 169.0, 174.0, 167.0),
        ],
        _ => &[],
    }
}

/// 整張卡片。
pub fn card(size: WidgetSize, settings: Settings, state: Option<&AlbumState>) -> UiNode {
    match state {
        Some(state) if state.shows_photos() => photos(size, settings, state),
        _ => message(size, settings, state.map(|s| s.phase)),
    }
}

/// 照片的位置。`flag` 加在識別碼後面（`:shade`、`:probe`）。
fn cells(size: WidgetSize, settings: Settings, only_one: bool, flag: &str) -> Vec<UiNode> {
    let grid = if settings.collage && !only_one {
        collage(size)
    } else {
        &[]
    };
    let image = |asset_id: String| UiNode::Image {
        asset_id,
        corner_radius: 0.0,
    };
    if grid.is_empty() {
        return vec![image(format!("photo:0:fill{flag}"))];
    }
    grid.iter()
        .enumerate()
        .map(|(i, (x, y, w, h))| {
            // 日期只寫在第一格
            let flag = if i > 0 && flag == ":shade" { "" } else { flag };
            image(format!("photo:{i}:{x},{y},{w},{h}{flag}"))
        })
        .collect()
}

/// 照片卡片。
fn photos(size: WidgetSize, settings: Settings, state: &AlbumState) -> UiNode {
    let narrow = size == WidgetSize::Narrow1x2;
    let short = size == WidgetSize::Short2x1;
    let missing = state.phase == Phase::Missing;
    let caption = if narrow || short {
        None
    } else if missing {
        Some("找不到資料夾".to_string())
    } else if settings.show_date {
        state.date.clone()
    } else {
        None
    };
    let one = state.total <= 1;
    let flag = if caption.is_some() { ":shade" } else { "" };
    let mut children = cells(size, settings, one, flag);

    // 最小的兩種卡片右上角放不下另一顆繼續鍵：暫停時底下的那顆一直顯示
    let small = narrow || short;
    let mark = state.paused && !small;
    if !small {
        // 沒有繼續鍵時也佔同樣的高度，下面的播放鍵才不會移動
        let mut top = vec![space(MARK_DIP), UiNode::Spacer];
        if mark {
            top.push(icon_key("resume", "play", MARK_DIP));
        }
        top.push(margin(12.0));
        children.extend([space(MARK_TOP_DIP), row(0.0, top)]);
    }

    let hover = |id: &str, icon: &str, off: bool| {
        let off = if off { ":disabled" } else { "" };
        icon_key(id, &format!("{icon}:hover{off}"), KEY_DIP)
    };
    let icon = if state.paused { "play" } else { "pause" };
    let toggle = if small && state.paused {
        icon_key("toggle", icon, KEY_DIP)
    } else {
        hover("toggle", icon, one || settings.manual)
    };
    let next = hover("next", "next", one);
    if narrow {
        children.push(UiNode::Spacer);
        // 一格寬只放得下一個鍵：暫停在上、下一張在下
        for (key, below) in [(toggle, KEY_GAP_DIP), (next, KEY_BOTTOM_DIP)] {
            children.push(row(0.0, vec![UiNode::Spacer, key, UiNode::Spacer]));
            children.push(space(below));
        }
    } else {
        let (width, height) = size.dip_dimensions();
        let (w, h) = match collage(size).first() {
            Some((_, _, w, h)) if settings.collage => (*w, *h),
            _ => (width, height),
        };
        let keys_width = KEY_DIP * 3.0 + KEY_GAP_DIP * 2.0;
        // 取整數才不會讓圖示模糊
        let left = ((w - keys_width) * 0.5).round();
        let keys = row(
            KEY_GAP_DIP,
            vec![
                margin(left - KEY_GAP_DIP),
                hover("prev", "prev", one),
                toggle,
                next,
                UiNode::Spacer,
            ],
        );
        if short {
            children.extend([UiNode::Spacer, keys, UiNode::Spacer]);
        } else {
            let top = ((h - KEY_DIP) * 0.5).round();
            children.extend([space(top - MARK_TOP_DIP - MARK_DIP), keys, UiNode::Spacer]);
            if let Some(caption) = caption {
                // 只有一張照片時佔滿整張卡片，日期跟著到卡片下緣
                let below = if one { 0.0 } else { height - h };
                // 文字包一層直欄：直接放在橫列裡會多出間距
                let caption = stack(0.0, vec![text(caption, 13.0, 600)]);
                let line = vec![margin(CAPTION_LEFT_DIP), caption, UiNode::Spacer];
                children.extend([row(0.0, line), space(below + CAPTION_BOTTOM_DIP)]);
            }
        }
    }
    UiNode::VStack {
        gap: 0.0,
        padding: 0.0,
        children,
    }
}

/// 沒有照片時的文字：主要一行、補充一行。
fn words(phase: Phase, width: Width) -> (&'static str, Option<&'static str>) {
    match (phase, width) {
        (Phase::None, Width::Narrow) => ("選資料夾", None),
        (Phase::None, Width::Short) => ("選擇資料夾", None),
        (Phase::None, _) => ("還沒有照片", Some("選一個放照片的資料夾")),
        (Phase::ScanningLong, Width::Wide) => ("資料夾很大，還在讀取中…", None),
        (Phase::Scanning, _) | (Phase::ScanningLong, Width::Narrow) => ("讀取中…", None),
        (Phase::ScanningLong, Width::Short) => ("還在讀取中…", None),
        (Phase::ScanningLong, Width::Square) => ("資料夾很大", Some("還在讀取中…")),
        (Phase::Ok, _) => ("", None),
        (Phase::Empty, Width::Narrow | Width::Short) => ("沒有照片", None),
        (Phase::Empty, _) => ("這個資料夾沒有照片", None),
        (Phase::Missing, Width::Narrow) => ("找不到", None),
        (Phase::Missing, Width::Short) => ("找不到資料夾", None),
        (Phase::Missing, _) => ("找不到資料夾", Some("外接硬碟可能沒接上")),
        (Phase::Denied, Width::Narrow | Width::Short) => ("無法讀取", None),
        (Phase::Denied, _) => ("無法讀取這個資料夾", None),
        (Phase::Unreadable, Width::Narrow | Width::Short) => ("無法顯示", None),
        (Phase::Unreadable, Width::Square) => ("照片格式無法顯示", Some("需要 HEIF／AVIF 模組")),
        (Phase::Unreadable, Width::Wide) => (
            "這些照片的格式無法顯示",
            Some("可能需要安裝 HEIF 或 AVIF 影像延伸模組"),
        ),
        (Phase::Cloud, Width::Narrow) => ("在雲端", None),
        (Phase::Cloud, Width::Short) => ("照片在雲端", None),
        (Phase::Cloud, _) => ("照片只在雲端", Some("請先下載到這台電腦")),
    }
}

/// 文字能用的寬度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Width {
    /// 1×2
    Narrow,
    /// 2×1
    Short,
    /// 兩格寬
    Square,
    /// 四格寬以上
    Wide,
}

/// 還沒有照片可以顯示的卡片；`phase` 為 `None` 表示宿主還沒送來狀態。
fn message(size: WidgetSize, settings: Settings, phase: Option<Phase>) -> UiNode {
    let width = match size {
        WidgetSize::Narrow1x2 => Width::Narrow,
        WidgetSize::Short2x1 => Width::Short,
        WidgetSize::Small2x2 | WidgetSize::Tall2x4 => Width::Square,
        _ => Width::Wide,
    };
    // 先告訴宿主格子的大小，讀取完就能直接解碼成剛好的尺寸
    let mut children = cells(size, settings, false, ":probe");
    let icon = |side: f32| UiNode::Image {
        asset_id: format!("icon:photo:secondary:plain@{side}"),
        corner_radius: 0.0,
    };
    let Some(phase) = phase else {
        children.extend([
            UiNode::Spacer,
            row(0.0, vec![UiNode::Spacer, icon(28.0), UiNode::Spacer]),
            UiNode::Spacer,
        ]);
        return stack(CARD_PADDING_DIP, children);
    };
    let (main, more) = words(phase, width);
    let primary = phase == Phase::None;
    match width {
        Width::Short => {
            children.extend([
                UiNode::Spacer,
                row(
                    6.0,
                    vec![
                        icon(20.0),
                        text(main.to_string(), 12.0, 500),
                        UiNode::Spacer,
                        folder_key(primary, None),
                    ],
                ),
                UiNode::Spacer,
            ]);
            stack(CARD_PADDING_SLIM_DIP, children)
        }
        Width::Narrow => {
            children.extend([
                UiNode::Spacer,
                row(0.0, vec![UiNode::Spacer, icon(22.0), UiNode::Spacer]),
                space(8.0),
                centred(main, 12.0, 500, SemanticColor::Primary),
                UiNode::Spacer,
                row(0.0, vec![folder_key(primary, Some(52.0))]),
            ]);
            stack(CARD_PADDING_SLIM_DIP, children)
        }
        Width::Square | Width::Wide => {
            let keys = row(8.0, folder_keys(phase, width));
            children.push(empty_state(size, "photo", main, more, Some(keys)));
            stack(CARD_PADDING_DIP, children)
        }
    }
}

/// 兩格寬以上說明下方的按鈕。
fn folder_keys(phase: Phase, width: Width) -> Vec<UiNode> {
    let label = if phase == Phase::None {
        "選擇資料夾…"
    } else {
        "換資料夾…"
    };
    let height = if width == Width::Wide {
        WIDE_KEY_DIP
    } else {
        TEXT_KEY_DIP
    };
    let pick = |w: f32| {
        UiNode::Button {
            action_id: "pick".to_string(),
            label: label.to_string(),
            icon: (phase == Phase::None).then(|| ":primary".to_string()),
        }
        .with_size_hint(height)
        .with_width(w)
    };
    match (phase, width) {
        (Phase::Missing | Phase::Cloud, Width::Wide) => {
            let retry = UiNode::Button {
                action_id: "rescan".to_string(),
                label: "重試".to_string(),
                icon: None,
            }
            .with_size_hint(height)
            .with_width(120.0);
            vec![retry, pick(120.0)]
        }
        // 兩格寬放不下兩個有字的按鈕：重試只用圖示
        (Phase::Missing | Phase::Cloud, _) => {
            vec![icon_key("rescan", "refresh", TEXT_KEY_DIP), pick(90.0)]
        }
        (_, Width::Wide) => vec![pick(132.0)],
        // 按鈕剛好占滿內容寬度
        _ => vec![pick(128.0)],
    }
}

/// 只有圖示的資料夾按鈕（最窄的兩種卡片）。
fn folder_key(primary: bool, width: Option<f32>) -> UiNode {
    let icon = if primary { "folder:primary" } else { "folder" };
    icon_key("pick", icon, TEXT_KEY_DIP).with_width(width.unwrap_or(TEXT_KEY_DIP))
}

fn icon_key(action_id: &str, icon: &str, side: f32) -> UiNode {
    UiNode::Button {
        action_id: action_id.to_string(),
        label: String::new(),
        icon: Some(icon.to_string()),
    }
    .with_size_hint(side)
    .with_width(side)
}

const fn stack(padding: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding,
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

/// 橫列中固定寬度的空白。
fn margin(dip: f32) -> UiNode {
    // 沒有高度，才不會把整列撐高
    row(0.0, Vec::new()).with_width(dip)
}

fn text(content: String, size: f32, weight: u16) -> UiNode {
    UiNode::Text {
        content,
        size,
        weight,
        color: SemanticColor::Primary,
        tabular_nums: false,
        ellipsis: false,
    }
}

fn centred(content: &str, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: format!("[center]{content}"),
        size,
        weight,
        color,
        tabular_nums: false,
        ellipsis: false,
    }
}

/// 扁平化之後的調整：每一列維持自己的高度，剩下的空間只給 `Spacer`；
/// 只有圖示的按鈕加上螢幕閱讀器的名稱。
pub fn finish(nodes: &mut [FlatUiNode]) {
    for node in nodes {
        let stack = matches!(node.kind, FlatNodeKind::HStack | FlatNodeKind::VStack);
        // 明確指定份數的（置中的說明）照舊伸展
        if stack && !node.style.flex_basis_zero {
            node.style.flex_grow = 0.0;
        }
        let FlatNodeKind::Button {
            action_id, icon, ..
        } = &node.kind
        else {
            continue;
        };
        let name = match action_id.as_str() {
            "prev" => "上一張",
            "next" => "下一張",
            "resume" => "繼續播放",
            "toggle" if icon.as_deref().is_some_and(|i| i.starts_with("play")) => "繼續播放",
            "toggle" => "暫停",
            "pick" => "選擇照片資料夾",
            "rescan" => "重試",
            _ => continue,
        };
        node.accessible_label = Some(name.to_string());
    }
}
