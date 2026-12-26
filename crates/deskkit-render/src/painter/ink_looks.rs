//! 透明卡片上每一段內容的配色：量後方的桌布、選字色（`ink_rows`）、再換成調色盤（`glass`）。
//!
//! 結果跟著桌布、位置、外觀與排版走；這些都沒變時直接沿用上一次的，不會每一格重算。

#![forbid(unsafe_code)]

use std::sync::Arc;

use deskkit_common::{ColorRgba, SemanticColor, ThemeMode, WidgetToneConfig};

use super::tile_ink::{self, TileInk};
use super::{CardLook, card_heavier, card_tone};
use crate::RenderPacket;
use crate::glass::{self, TextShadow};
use crate::icons::split_inline_icon;
use crate::ink_rows::{self, Box4, Segment};
use crate::layout::{DrawPrimitive, PrimitiveKind};
use crate::theme::ThemePalette;
use crate::wallpaper::WallpaperBlurCache;

/// 圓環下方保留給標籤的高度（DIP）。
pub(super) const GAUGE_LABEL_BAND: f32 = 18.0;
/// 同一欄的邊緣最多相差多少（DIP）。
const ALIGNED: f32 = 2.0;
/// 圖示不和文字一起換濃度：代替字級的編號。
const ICON_LEVEL: f32 = 0.5;
/// 清單上下兩項最多隔這麼遠（DIP）；同一欄、同字級、同一層的文字一起換濃度。
const LIST_GAP: f32 = 48.0;
/// 同一行裡隔這麼遠（DIP）以內的同一層文字也算同一組。
const ROW_GAP: f32 = 48.0;
/// 圖形比文字容易辨認，選字色時算得比較輕；主要按鈕與開關有自己的底色，跟著同一行就好。
const FIGURE_WEIGHT: f32 = 0.25;
const FILLED_WEIGHT: f32 = 0.2;
/// 一張卡片最多量這麼多倍的卡片面積（內容互相重疊時才會超過）；再多的不量，跟著相鄰的內容。
const MOST_SEEN: f32 = 2.0;

/// 上一次選的字色（`true` 為深墨字）與算好的配色。
#[derive(Clone, Default)]
pub(super) struct InkMemory {
    /// 整張卡片
    pub card: Option<bool>,
    /// 每一段內容
    inks: Vec<bool>,
    /// 每一塊磚
    tiles: Vec<Option<TileInk>>,
    ready: Option<(Key, Arc<BlockLooks>)>,
}

/// 決定配色的全部條件。
#[derive(Clone, PartialEq)]
struct Key {
    /// 桌布的小格平均色存放的位置與大小；換桌布時整個快取重建
    grid: Option<(windows::Win32::Graphics::Direct2D::ID2D1Bitmap1, [u32; 4])>,
    theme: ThemeMode,
    tone: WidgetToneConfig,
    size: [u32; 3],
    card: bool,
    /// 排版結果（位置、種類、字數與顏色）
    layout: u64,
}

/// 每一段內容的配色與字色。
#[derive(Clone)]
pub(super) struct BlockLooks {
    /// 每個原語屬於哪一段
    of: Vec<usize>,
    looks: Vec<(ThemePalette, bool)>,
    /// 圓環下方標籤的配色（原語索引）
    pub captions: Vec<(usize, (ThemePalette, bool))>,
    /// 白字與深墨字的陰影；沒有用到的為 `None`
    pub shadows: [Option<TextShadow>; 2],
}

impl BlockLooks {
    pub(super) fn palette(&self, primitive: usize) -> Option<&(ThemePalette, bool)> {
        self.looks.get(*self.of.get(primitive)?)
    }
}

fn edges(p: &DrawPrimitive) -> Box4 {
    [p.x, p.y, p.x + p.width, p.y + p.height]
}

/// 文字真正著墨的寬度（粗估）。
fn text_width(content: &str, size: f32) -> f32 {
    let em: f32 = content
        .chars()
        .map(|c| if c.is_ascii() { 0.6 } else { 1.05 })
        .sum();
    em * size
}

/// 看得見的範圍：排版給的寬度常常比字寬，靠左的字只看左邊那一段，置中的看中間。
fn inked(p: &DrawPrimitive) -> Box4 {
    let mut out = edges(p);
    match &p.kind {
        PrimitiveKind::Text { content, size, .. } => {
            let centered = content
                .strip_prefix("[center]")
                .or_else(|| content.strip_prefix("[today]"))
                .or_else(|| content.strip_prefix("[dot]"));
            let width = text_width(centered.unwrap_or(content).trim(), *size).min(p.width);
            if centered.is_some() {
                out[0] += (p.width - width) * 0.5;
            }
            out[2] = out[0] + width;
        }
        // 按鈕只看中間的文字或圖示，外圍是自己的底色
        PrimitiveKind::Button { label, icon, .. } => {
            let width = if label.is_empty() {
                16.0
            } else {
                let icon = if icon.is_some() { 20.0 } else { 0.0 };
                text_width(label, 12.0) + icon
            }
            .min(p.width);
            let height = 16.0_f32.min(p.height);
            let (x, y) = (p.x + p.width * 0.5, p.y + p.height * 0.5);
            out = [
                x - width * 0.5,
                y - height * 0.5,
                x + width * 0.5,
                y + height * 0.5,
            ];
        }
        // 圓環的文字只在正中央
        PrimitiveKind::RingGauge { value_text, .. }
        | PrimitiveKind::ArcGauge { value_text, .. }
            if !value_text.is_empty() =>
        {
            let middle = p.y + (p.height - GAUGE_LABEL_BAND) * 0.5;
            let half = p.width.min(p.height) * 0.24;
            let center = p.x + p.width * 0.5;
            out = [
                center - half,
                middle - half * 0.5,
                center + half,
                middle + half * 0.5,
            ];
        }
        _ => {}
    }
    out
}

/// 圓環下方標籤的範圍。
pub(super) fn caption_rect(p: &DrawPrimitive) -> Option<Box4> {
    let (PrimitiveKind::RingGauge { label, .. } | PrimitiveKind::ArcGauge { label, .. }) = &p.kind
    else {
        return None;
    };
    let width: f32 = label
        .chars()
        .map(|c| if c.is_ascii() { 7.0 } else { 11.5 })
        .sum();
    let width = width.min(p.width);
    // 與 `draw_radial_gauge` 相同的位置：緊貼圓環下緣
    let avail = p.width.min(p.height - GAUGE_LABEL_BAND);
    let left = p.x + (p.width - width) * 0.5;
    let top = p.y + f32::midpoint(p.height - GAUGE_LABEL_BAND, avail) + 4.0;
    (!label.is_empty()).then_some([left, top, left + width, top + 13.0])
}

/// 用到成功、警告、危險色的文字與圖形：[`glass::status_seen`] 的編號。
fn status_of(p: &DrawPrimitive) -> Option<usize> {
    let (PrimitiveKind::Text { color, .. }
    | PrimitiveKind::Sparkline { color, .. }
    | PrimitiveKind::RingGauge { color, .. }
    | PrimitiveKind::ArcGauge { color, .. }
    | PrimitiveKind::ProgressBar { color, .. }) = &p.kind
    else {
        return None;
    };
    match color {
        SemanticColor::Success => Some(0),
        SemanticColor::Warning => Some(1),
        SemanticColor::Danger => Some(2),
        _ => None,
    }
}

/// 文字開頭表示方向或狀態的記號（▲▼、`[up]` 這類圖示）：只有它一定保留顏色。
fn starts_with_mark(content: &str) -> bool {
    let shown = content.strip_prefix("[center]").unwrap_or(content);
    shown.trim_start().starts_with(['▲', '▼']) || split_inline_icon(content).0.is_some()
}

/// 開頭記號的範圍。
fn mark(p: &DrawPrimitive, [left, top, right, bottom]: Box4) -> Option<Box4> {
    match &p.kind {
        PrimitiveKind::Text { content, size, .. } if starts_with_mark(content) => {
            Some(glyphs([left, top, right.min(left + *size), bottom]))
        }
        _ => None,
    }
}

/// 整塊可以點的範圍（`:cover`）與鋪在內容後面的色底：不參與選字色。
fn is_cover(p: &DrawPrimitive) -> bool {
    matches!(&p.kind, PrimitiveKind::Image { asset_id, .. } if asset_id.starts_with("panel:"))
        || matches!(&p.kind, PrimitiveKind::Button { icon, .. }
        if crate::icons::button_style(icon.as_deref()).1 == crate::icons::ButtonStyle::Cover)
}

/// 內容的底：色底（`panel:` 圖片）與底板。
pub(super) fn is_plate(p: &DrawPrimitive) -> bool {
    is_panel(p)
        || matches!(&p.kind, PrimitiveKind::Image { asset_id, .. } if asset_id.starts_with("panel:"))
}

/// 內容的底板（`panel:cover`）。
fn is_panel(p: &DrawPrimitive) -> bool {
    matches!(&p.kind, PrimitiveKind::Button { icon, .. }
        if crate::icons::panel(icon.as_deref()).is_some())
}

/// 錶面、月亮這類大圖形：跟圓環一樣各看各的，不跟著旁邊的文字選色。
fn is_scene(p: &DrawPrimitive) -> bool {
    matches!(&p.kind, PrimitiveKind::Image { asset_id, .. }
        if crate::scene_art::parse(asset_id).is_some())
}

/// 強調色的底，以及上面的文字與圖示：看那塊底，不看卡片後方的桌布。
fn on_fill(fills: &[Box4], p: &DrawPrimitive) -> bool {
    !fills.is_empty()
        && matches!(
            p.kind,
            PrimitiveKind::Text { .. } | PrimitiveKind::Image { .. }
        )
        && crate::panel::is_on(fills, p)
}

fn is_text(p: &DrawPrimitive) -> bool {
    matches!(&p.kind, PrimitiveKind::Text { content, .. } if !matches!(content.as_str(), "[bar]" | "[col]"))
}

/// 圓環本身的範圍（不含下方的標籤）。
fn ring_rect(p: &DrawPrimitive) -> Option<Box4> {
    matches!(
        p.kind,
        PrimitiveKind::RingGauge { .. } | PrimitiveKind::ArcGauge { .. }
    )
    .then(|| {
        let height = p.height - GAUGE_LABEL_BAND;
        let half = p.width.min(height) * 0.5;
        let (x, y) = (p.x + p.width * 0.5, p.y + height * 0.5);
        [x - half, y - half, x + half, y + half]
    })
}

/// 主要（`0`）、次要（`1`）與第三層（`2`）文字，以及字級。
fn quiet_text(p: &DrawPrimitive) -> Option<(u32, f32)> {
    match &p.kind {
        PrimitiveKind::Text { color, size, .. } if is_text(p) => match color {
            SemanticColor::Primary => Some((0, *size)),
            SemanticColor::Secondary => Some((1, *size)),
            SemanticColor::Tertiary => Some((2, *size)),
            _ => None,
        },
        // 沒有底色的圖示（重新整理、箭頭）用第三層的濃度，看不清楚時同樣加濃；停用的維持原樣
        PrimitiveKind::Button { label, icon, .. } if label.is_empty() && weight_of(p) >= 1.0 => {
            let off = icon.as_deref().is_some_and(|i| i.contains(":disabled"));
            (!off).then_some((2, ICON_LEVEL))
        }
        _ => None,
    }
}

/// 濃度已經換成上一層的文字用較細的字（不加重，最多 Regular）；數字仍等寬，與排版量到的一致。
pub(super) fn quiet_type(
    palette: &ThemePalette,
    content: &str,
    weight: u16,
    tabular_nums: bool,
) -> (u16, bool) {
    if palette.place.is_none_or(|place| !place.thin) {
        return (weight, tabular_nums);
    }
    let (_, figures) = glass::clear_type(glass::HEAVIER_FULL, content, weight, tabular_nums);
    (weight.min(400), figures)
}

/// 這一項的字重要加重多少，見 [`quiet_type`]。
pub(super) fn heavier_for(palette: &ThemePalette, packet: &RenderPacket) -> glass::Heavier {
    if palette.place.is_some_and(|place| place.thin) {
        0
    } else {
        card_heavier(packet)
    }
}

/// 選字色時這一項有多重要；有文字的為 `1.0`。
fn weight_of(p: &DrawPrimitive) -> f32 {
    match &p.kind {
        PrimitiveKind::Text { .. } if is_text(p) => 1.0,
        PrimitiveKind::RingGauge { .. } | PrimitiveKind::ArcGauge { .. } => 1.0,
        PrimitiveKind::Button { icon, .. } => match icon.as_deref() {
            Some(icon) if icon.contains(":primary") || icon.starts_with("switch_") => FILLED_WEIGHT,
            _ => 1.0,
        },
        _ => FIGURE_WEIGHT,
    }
}

/// 排版結果的指紋（FNV-1a）：內容只有寬度與顏色會影響選色。
fn fingerprint(primitives: &[DrawPrimitive]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut put = |v: u32| {
        hash = (hash ^ u64::from(v)).wrapping_mul(0x0100_0000_01b3);
    };
    let fills = crate::panel::accent_areas(primitives);
    for tile in tile_ink::tiles(primitives) {
        put(u32::try_from(tile.at).unwrap_or(u32::MAX));
    }
    for p in primitives {
        put(u32::from(on_fill(&fills, p)));
        for v in inked(p).into_iter().chain(edges(p)) {
            put(v.to_bits());
        }
        put(status_of(p).map_or(9, |s| u32::try_from(s).unwrap_or(9)));
        if let Some((level, size)) = quiet_text(p) {
            put(level + 32);
            put(size.to_bits());
        }
        put(match &p.kind {
            PrimitiveKind::Text { .. } => 1 + u32::from(is_text(p)),
            PrimitiveKind::Divider { vertical } => 3 + u32::from(*vertical),
            PrimitiveKind::RingGauge { label, .. } | PrimitiveKind::ArcGauge { label, .. } => {
                u32::try_from(label.len()).unwrap_or(0) + 16
            }
            _ => 5,
        });
    }
    hash
}

/// 透明卡片：每一段內容依後方的桌布選字色；其他卡片為 `None`。
pub(super) fn block_looks(
    packet: &RenderPacket,
    wallpaper: Option<&WallpaperBlurCache>,
    look: &CardLook,
    primitives: &[DrawPrimitive],
    held: &mut InkMemory,
) -> Option<Arc<BlockLooks>> {
    let Some(card) = look.ink else {
        *held = InkMemory::default();
        return None;
    };
    let key = Key {
        grid: wallpaper.zip(look.src_rect).map(|(w, r)| {
            let place = [r.left, r.top, r.right, r.bottom].map(f32::to_bits);
            (w.bitmap().clone(), place)
        }),
        theme: packet.theme,
        tone: card_tone(packet),
        size: [packet.width_dip, packet.height_dip, packet.sonoma_fade].map(f32::to_bits),
        card,
        layout: fingerprint(primitives),
    };
    if let Some((before, ready)) = &held.ready {
        if *before == key {
            return Some(Arc::clone(ready));
        }
    }
    let (looks, inks, tiles) = decide(packet, wallpaper, look, primitives, card, held);
    let looks = Arc::new(looks);
    *held = InkMemory {
        card: Some(card),
        inks,
        tiles,
        ready: Some((key, Arc::clone(&looks))),
    };
    Some(looks)
}

/// 一段內容後方的桌布。
struct Behind {
    seen: Option<glass::Seen>,
    /// 平均色
    local: Option<ColorRgba>,
    statuses: [Option<glass::StatusSeen>; 3],
}

#[allow(clippy::too_many_lines)]
fn decide(
    packet: &RenderPacket,
    wallpaper: Option<&WallpaperBlurCache>,
    look: &CardLook,
    primitives: &[DrawPrimitive],
    card: bool,
    held: &InkMemory,
) -> (BlockLooks, Vec<bool>, Vec<Option<TileInk>>) {
    let tone = card_tone(packet);
    // 卡片上的範圍（DIP）換算成桌布快取的範圍
    let place = |[left, top, right, bottom]: Box4| {
        look.src_rect.map(|src| {
            let x = (src.right - src.left) / packet.width_dip.max(1.0);
            let y = (src.bottom - src.top) / packet.height_dip.max(1.0);
            [
                src.left + left * x,
                src.top + top * y,
                src.left + right * x,
                src.top + bottom * y,
            ]
        })
    };
    let spent = std::cell::Cell::new(0.0_f32);
    let visit = |area: Box4, f: &mut dyn FnMut(ColorRgba, f32)| {
        let size = (area[2] - area[0]).max(0.0) * (area[3] - area[1]).max(0.0);
        spent.set(spent.get() + size / (packet.width_dip * packet.height_dip).max(1.0));
        if spent.get() > MOST_SEEN {
            return;
        }
        if let (Some(rect), Some(wallpaper)) = (place(area), wallpaper) {
            wallpaper.grid().each(rect, f);
        }
    };

    // 每個原語一項，圓環下方的標籤接在後面；點擊範圍平時不畫東西，不參與選色
    let fills = crate::panel::accent_areas(primitives);
    let drawn: Vec<usize> = (0..primitives.len())
        .filter(|&at| !is_cover(&primitives[at]) && !on_fill(&fills, &primitives[at]))
        .collect();
    let mut items: Vec<(Box4, bool)> = drawn
        .iter()
        .map(|&at| &primitives[at])
        .map(|p| {
            (
                inked(p),
                !is_text(p) && (!matches!(p.kind, PrimitiveKind::Image { .. }) || is_scene(p)),
            )
        })
        .collect();
    let mut captions = Vec::new();
    for &at in &drawn {
        if let Some(rect) = caption_rect(&primitives[at]) {
            captions.push((at, items.len()));
            items.push((rect, true));
        }
    }
    // 圓環與它的說明是同一塊
    let columns = ring_columns(primitives, &drawn, &items, &captions);
    let (of, count) = ink_rows::merge(&items);
    // 一塊磚裡的內容不和磚外的併成一段
    let tiles = tile_ink::tiles(primitives);
    let held_by: Vec<Option<usize>> = items
        .iter()
        .map(|(area, _)| tile_ink::holder(&tiles, *area))
        .collect();
    let (of, count) = apart_by_tile(of, count, &held_by);
    let columns: Vec<Vec<usize>> = columns
        .iter()
        .map(|column| column.iter().map(|item| of[*item]).collect())
        .collect();
    let mut behind: Vec<Behind> = (0..count)
        .map(|_| Behind {
            seen: None,
            local: None,
            statuses: [None; 3],
        })
        .collect();
    let mut segments = vec![
        Segment {
            bounds: [f32::MAX, f32::MAX, f32::MIN, f32::MIN],
            cost: [0.0; 2],
        };
        count
    ];
    let mut sums = vec![([0.0_f32; 3], 0.0_f32); count];
    let mut weights = vec![0.0_f32; count];
    let mut joins = vec![false; count];
    let mut unders = Vec::with_capacity(items.len());
    let mut marks = Vec::with_capacity(items.len());
    for (at, ((area, _), segment)) in items.iter().zip(&of).enumerate() {
        let (p, own) = (
            drawn.get(at).map(|&at| &primitives[at]),
            &mut behind[*segment],
        );
        // 沒有對應原語的是圓環標籤
        weights[*segment] = weights[*segment].max(p.map_or(1.0, weight_of));
        let sum = &mut sums[*segment];
        let under = glass::under(&look.toned, tone, |see| {
            visit(glyphs(*area), &mut |cell, size| {
                for (total, v) in sum.0.iter_mut().zip([cell.r, cell.g, cell.b]) {
                    *total += v * size;
                }
                sum.1 += size;
                see(cell, size);
            });
        });
        let seen = under.seen();
        // 圓環除了中間的數字，也要看環本身經過的地方
        let ring = p.and_then(ring_rect).and_then(|area| {
            glass::under(&look.toned, tone, |see| {
                visit(area, &mut |cell, size| see(cell, size));
            })
            .seen()
        });
        let seen = match (seen, ring) {
            (Some(a), Some(b)) => Some(a.worse(b.overall())),
            (a, _) => a,
        };
        // 一段裡以最難讀的一項為準
        own.seen = match (own.seen, seen) {
            (Some(a), Some(b)) => Some(a.worse(b)),
            (a, b) => a.or(b),
        };
        let status = p.and_then(|p| Some((p, status_of(p)?)));
        let mut found = None;
        if let Some((p, status)) = status {
            let mark = mark(p, *area).map(|area| {
                glass::under(&look.toned, tone, |see| {
                    visit(area, &mut |cell, size| see(cell, size));
                })
            });
            if let Some(seen) = under.status_seen(status, mark.as_ref().unwrap_or(&under)) {
                let slot = &mut own.statuses[status];
                *slot = Some(slot.map_or(seen, |s| s.worse(seen)));
            }
            found = Some((status, mark));
        }
        unders.push(under);
        marks.push(found);
        joins[*segment] |= p.is_some_and(reads_with_its_row);
        let bounds = &mut segments[*segment].bounds;
        *bounds = [
            bounds[0].min(area[0]),
            bounds[1].min(area[1]),
            bounds[2].max(area[2]),
            bounds[3].max(area[3]),
        ];
    }
    for (at, own) in behind.iter_mut().enumerate() {
        let (sum, weight) = sums[at];
        if weight > 0.0 {
            let [r, g, b] = sum.map(|total| total / weight);
            own.local = Some(ColorRgba::new(r, g, b, 1.0));
        }
        segments[at].cost = own
            .seen
            .map_or([0.0; 2], |s| s.cost().map(|cost| cost * weights[at]));
    }

    let walls: Vec<Box4> = primitives
        .iter()
        .filter(|p| matches!(p.kind, PrimitiveKind::Divider { vertical: true }))
        .map(edges)
        .collect();
    let (groups, rows) = as_rows(&segments, &behind, &walls, &joins);
    let before: Option<Vec<bool>> = (held.card == Some(card) && held.inks.len() == count)
        .then(|| groups.iter().map(|group| held.inks[group[0]]).collect());
    let mut chosen = ink_rows::choose(&rows, &walls, card, glass::settle(tone), before.as_deref());
    share_ink(&mut chosen, &groups, &rows, &behind, &joins, &columns, card);
    let mut inks = vec![card; count];
    for (group, ink) in groups.iter().zip(&chosen) {
        for at in group {
            inks[*at] = *ink;
        }
    }
    // 磚裡的內容改用同一種字色；下一次仍以各段自己的字色為準
    let alone = inks.clone();
    let lacks = |behind: &[Behind], inks: &[bool]| {
        let white = behind.iter().zip(&weights).zip(inks);
        white
            .filter(|((_, weight), dark)| **weight >= 1.0 && !**dark)
            .filter_map(|((own, _), _)| Some(own.seen?.lacks()))
            .fold(0.0, f32::max)
    };
    // 陰影是整張卡片共用的：磚加濃之後，磚外的字仍維持原本的陰影
    let lacks_alone = lacks(&behind, &alone);
    let mut tile_inks: Vec<Option<TileInk>> = Vec::with_capacity(tiles.len());
    let mut tile_fills: Vec<Option<ColorRgba>> = Vec::with_capacity(tiles.len());
    for tile in 0..tiles.len() {
        let inside: Vec<usize> = (0..items.len())
            .filter(|item| held_by[*item] == Some(tile))
            .collect();
        let parts: Vec<tile_ink::Part<'_>> = inside
            .iter()
            .map(|&item| tile_ink::Part {
                under: &unders[item],
                alone: alone[of[item]],
                text: drawn
                    .get(item)
                    .is_none_or(|at| weight_of(&primitives[*at]) >= 1.0),
            })
            .collect();
        let before = held.tiles.get(tile).copied().flatten();
        let before = before.filter(|_| held.card == Some(card) && held.tiles.len() == tiles.len());
        let ink = tile_ink::choose(&parts, before, card, look.average);
        let fill = ink.and_then(|ink| glass::tile_fill(ink.dark, ink.step, look.average));
        tile_inks.push(ink);
        tile_fills.push(fill);
        let Some(ink) = ink else { continue };
        for &item in &inside {
            inks[of[item]] = ink.dark;
            if let Some(fill) = fill {
                unders[item] = unders[item].filled(fill);
                behind[of[item]].seen = None;
                behind[of[item]].statuses = [None; 3];
            }
        }
        // 底加濃了：其餘的顏色與濃度依新的底決定
        let Some(fill) = fill else { continue };
        let mut lit = Vec::new();
        for &item in &inside {
            let own = &mut behind[of[item]];
            if !lit.contains(&of[item]) {
                lit.push(of[item]);
                own.local = own.local.map(|local| glass::over(local, fill));
            }
            own.seen = match (own.seen, unders[item].seen()) {
                (Some(a), Some(b)) => Some(a.worse(b)),
                (a, b) => a.or(b),
            };
            if let Some((status, mark)) = &marks[item] {
                let mark = mark.as_ref().map(|mark| mark.filled(fill));
                let mark = mark.as_ref().unwrap_or(&unders[item]);
                if let Some(seen) = unders[item].status_seen(*status, mark) {
                    let slot = &mut own.statuses[*status];
                    *slot = Some(slot.map_or(seen, |s| s.worse(seen)));
                }
            }
        }
    }
    // 同一片的字一樣濃
    let patches = ink_rows::patches(&segments, &walls, &inks);
    let mut firm = vec![0.0_f32; count];
    for (at, patch) in patches.iter().enumerate() {
        if let (Some(seen), true) = (behind[at].seen, weights[at] >= 1.0) {
            firm[*patch] = firm[*patch].max(seen.firm(inks[at]));
        }
    }
    let mut choices: Vec<glass::Choice> = (0..count)
        .map(|at| glass::Choice {
            dark: inks[at],
            firm: firm[patches[at]],
            ..glass::Choice::default()
        })
        .collect();
    for (at, status, pick) in pick_statuses(&segments, &behind, &inks) {
        choices[at].status[status] = Some(pick);
    }

    // 白字也有一小塊看不清楚：陰影貼近字緣的那一層加深一點。深墨字的托光不加強，白邊一濃就成了光暈
    let lacks = lacks_alone.max(lacks(&behind, &inks));
    let mut shadows = [None, None];
    let mut looks: Vec<(ThemePalette, bool)> = behind
        .iter()
        .zip(&choices)
        .map(|(own, choice)| {
            let (palette, shadow) = glass::apply_ink(
                &look.toned,
                packet.theme,
                tone,
                look.average,
                own.local.or(look.average),
                choice,
            );
            let firm = if choice.dark { 0.0 } else { lacks };
            shadows[usize::from(choice.dark)] = shadow.map(|shadow| shadow.firmer(firm));
            (palette.apply_sonoma_fade(packet.sonoma_fade), choice.dark)
        })
        .collect();
    // 還是看不清楚的文字換成上一層的濃度；每一層都不夠時用不透明的字色
    let mut quiet: Vec<Quiet> = drawn
        .iter()
        .enumerate()
        .filter_map(|(item, &at)| {
            quiet_text(&primitives[at]).map(|(level, size)| (item, level, size))
        })
        .chain(captions.iter().map(|(_, item)| (*item, 1, 0.0)))
        .map(|(item, level, size)| {
            let area = items[item].0;
            let palette = &looks[of[item]].0;
            let chain = [
                palette.text_tertiary,
                palette.text_secondary,
                palette.text_primary,
                full(palette),
            ];
            let tones = &chain[2 - level as usize..];
            Quiet {
                item,
                segment: of[item],
                area,
                level,
                size,
                steps: unders[item].steps_up(tones),
            }
        })
        .collect();
    step_together(&mut quiet);
    let mut of = of;
    for run in quiet.iter().filter(|run| run.steps > 0) {
        let (mut palette, dark) = looks[run.segment];
        let tone = match 2 - run.level as usize + run.steps {
            1 => palette.text_secondary,
            2 => palette.text_primary,
            _ => full(&palette),
        };
        match run.level {
            0 => palette.text_primary = tone,
            1 => palette.text_secondary = tone,
            _ => palette.text_tertiary = tone,
        }
        // 濃度用完了，改用較細的字分出主次
        if let Some(place) = &mut palette.place {
            place.raised = u8::try_from(run.steps).unwrap_or(u8::MAX);
            place.thin = run.level == 2 && run.steps <= 2;
        }
        of[run.item] = looks.len();
        looks.push((palette, dark));
    }
    let captions = captions
        .into_iter()
        .filter_map(|(at, item)| Some((at, *looks.get(*of.get(item)?)?)))
        .collect();
    // 點擊範圍跟著它蓋住的內容（排在它前面）
    let mut by_primitive = vec![0; primitives.len()];
    for (item, &at) in drawn.iter().enumerate() {
        let end = drawn.get(item + 1).copied().unwrap_or(primitives.len());
        by_primitive[at..end].fill(of[item]);
    }
    // 底板排在它的內容前面：跟著後面第一段內容
    for at in (0..primitives.len()).rev() {
        if is_panel(&primitives[at]) {
            if let Some(next) = by_primitive.get(at + 1).copied() {
                by_primitive[at] = next;
            }
        }
    }
    // 磚的底與上面的內容用同一套配色
    for (index, (tile, fill)) in tiles.iter().zip(&tile_fills).enumerate() {
        let first = held_by.iter().position(|by| *by == Some(index));
        if let Some(first) = first {
            by_primitive[tile.at] = of[first];
            if fill.is_some() {
                let (mut palette, dark) = looks[of[first]];
                if let Some(place) = &mut palette.place {
                    place.fill = *fill;
                }
                by_primitive[tile.at] = looks.len();
                looks.push((palette, dark));
            }
        }
    }
    if !fills.is_empty() {
        let fill = look.toned.accent_fill();
        for (slot, p) in by_primitive.iter_mut().zip(primitives) {
            if on_fill(&fills, p) {
                *slot = looks.len();
            }
        }
        looks.push((fill.apply_sonoma_fade(packet.sonoma_fade), false));
    }
    let looks = BlockLooks {
        of: by_primitive,
        looks,
        captions,
        shadows,
    };
    (looks, alone, tile_inks)
}

/// 把跨過磚邊的一段拆開；沒有磚時原樣傳回。
fn apart_by_tile(of: Vec<usize>, count: usize, held_by: &[Option<usize>]) -> (Vec<usize>, usize) {
    if held_by.iter().all(Option::is_none) {
        return (of, count);
    }
    let mut found: Vec<(usize, Option<usize>)> = Vec::with_capacity(count);
    let apart = of
        .iter()
        .zip(held_by)
        .map(|(segment, tile)| {
            let key = (*segment, *tile);
            found.iter().position(|k| *k == key).unwrap_or_else(|| {
                found.push(key);
                found.len() - 1
            })
        })
        .collect();
    (apart, found.len())
}

/// 主要文字的顏色，不透明；整張卡片淡化時仍照比例淡化。
fn full(palette: &ThemePalette) -> ColorRgba {
    let ink = palette.text_primary;
    ColorRgba::new(ink.r, ink.g, ink.b, (ink.a / glass::PRIMARY_LEAST).min(1.0))
}

/// 字真正經過的高度：上下的行距不算。
fn glyphs([left, top, right, bottom]: Box4) -> Box4 {
    let inset = (bottom - top) * 0.12;
    [left, top + inset, right, bottom - inset]
}

/// 文字、圖示與沒有底色的按鈕跟著同一行；圓環、走勢圖、主要按鈕與開關各看各的。
fn reads_with_its_row(p: &DrawPrimitive) -> bool {
    match &p.kind {
        PrimitiveKind::Text { .. } => is_text(p),
        PrimitiveKind::Image { .. } => !is_scene(p),
        PrimitiveKind::Button { .. } => weight_of(p) >= 1.0,
        _ => false,
    }
}

/// 每個圓環與它自己的說明（`items` 的編號，圓環在最前面）；沒有說明的不列。
fn ring_columns(
    primitives: &[DrawPrimitive],
    drawn: &[usize],
    items: &[(Box4, bool)],
    captions: &[(usize, usize)],
) -> Vec<Vec<usize>> {
    let mut texts: Vec<(usize, Box4)> = drawn
        .iter()
        .enumerate()
        .filter(|(_, at)| is_text(&primitives[**at]))
        .map(|(item, _)| (item, items[item].0))
        .collect();
    let mut out = Vec::new();
    for (item, &at) in drawn.iter().enumerate() {
        let p = &primitives[at];
        if ring_rect(p).is_none() {
            continue;
        }
        let mut column = vec![item];
        column.extend(captions.iter().filter(|(of, _)| *of == at).map(|(_, i)| *i));
        let own = ink_rows::captions_of(&edges(p), &texts);
        // 一段說明只屬於一個圓環
        texts.retain(|(text, _)| !own.contains(text));
        column.extend(own);
        if column.len() > 1 {
            out.push(column);
        }
    }
    out
}

/// 把讀起來一體的一行併成一段再選字色，以這一行最難讀的部分為準；傳回每一行與它包含的段落。
fn as_rows(
    segments: &[Segment],
    behind: &[Behind],
    walls: &[Box4],
    joins: &[bool],
) -> (Vec<Vec<usize>>, Vec<Segment>) {
    let bounds: Vec<Box4> = segments.iter().map(|s| s.bounds).collect();
    let seen = |group: &[usize]| {
        let each = group.iter().filter_map(|at| behind[*at].seen);
        each.reduce(glass::Seen::worse)
    };
    let mut groups = ink_rows::rows(&bounds, walls, joins, &|group| {
        seen(group).and_then(glass::Seen::only)
    });
    // 順序固定，上一次的結果才對得上
    for group in &mut groups {
        group.sort_unstable();
    }
    groups.sort_unstable();
    let rows = groups.iter().map(|group| {
        if let [only] = group[..] {
            return segments[only];
        }
        let whole = |a: Box4, b: Box4| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        };
        Segment {
            bounds: group
                .iter()
                .map(|at| bounds[*at])
                .reduce(whole)
                .unwrap_or_default(),
            cost: seen(group).map_or([0.0; 2], glass::Seen::cost),
        }
    });
    let rows = rows.collect();
    (groups, rows)
}

/// 讀起來是一塊的幾行（圓環與它的說明、上下對齊的幾行）盡量用同一種字色；
/// 每一段換色之後都不能比原本難讀，否則維持分開。
fn share_ink(
    chosen: &mut [bool],
    groups: &[Vec<usize>],
    rows: &[Segment],
    behind: &[Behind],
    joins: &[bool],
    columns: &[Vec<usize>],
    card: bool,
) {
    let no_worse = |row: usize, dark: bool| {
        groups[row]
            .iter()
            .filter_map(|at| behind[*at].seen)
            .all(|seen| seen.no_worse(dark))
    };
    let mut home = vec![0; behind.len()];
    for (row, group) in groups.iter().enumerate() {
        for at in group {
            home[*at] = row;
        }
    }
    for column in columns {
        let block: Vec<usize> = column.iter().map(|at| home[*at]).collect();
        ink_rows::agree(chosen, &block, card, &no_worse);
    }
    let lines: Vec<(usize, Box4)> = rows
        .iter()
        .enumerate()
        .filter(|(row, _)| groups[*row].iter().all(|at| joins[*at]))
        .map(|(row, segment)| (row, segment.bounds))
        .collect();
    for block in ink_rows::unite(rows.len(), &ink_rows::stacked(&lines)) {
        ink_rows::agree(chosen, &block, card, &no_worse);
    }
}

/// 一段次要或第三層文字，以及要往上換幾層濃度。
struct Quiet {
    item: usize,
    segment: usize,
    area: Box4,
    level: u32,
    size: f32,
    steps: usize,
}

/// 同一行、同一欄裡同一層的文字一起換：清單裡不會有的濃、有的淡，看起來像不同的狀態。
fn step_together(runs: &mut [Quiet]) {
    let kin = |a: &Quiet, b: &Quiet| {
        if a.level != b.level || (a.size - b.size).abs() > 0.5 {
            return false;
        }
        let ([l, t, r, b_], [l2, t2, r2, b2]) = (a.area, b.area);
        let across = l.max(l2) - r.min(r2);
        let down = t.max(t2) - b_.min(b2);
        let aligned = (l - l2).abs() <= ALIGNED
            || (r - r2).abs() <= ALIGNED
            || (l + r - l2 - r2).abs() <= ALIGNED * 2.0;
        a.segment == b.segment
            || (down < 0.0 && (across <= ROW_GAP || (a.size == 0.0 && b.size == 0.0)))
            || (aligned && down <= LIST_GAP)
    };
    let pairs = (0..runs.len()).flat_map(|a| (0..a).map(move |b| (a, b)));
    let of = ink_rows::joined(runs.len(), pairs.filter(|(a, b)| kin(&runs[*a], &runs[*b])));
    let mut most = vec![0; runs.len()];
    for (run, group) in runs.iter().zip(&of) {
        most[*group] = most[*group].max(run.steps);
    }
    for (run, group) in runs.iter_mut().zip(&of) {
        run.steps = most[*group];
    }
}

/// 漲跌、警告的畫法：左緣或右緣對齊的一欄一起決定。
fn pick_statuses(
    segments: &[Segment],
    behind: &[Behind],
    inks: &[bool],
) -> Vec<(usize, usize, glass::StatusPick)> {
    let all: Vec<(usize, usize, glass::StatusSeen)> = behind
        .iter()
        .enumerate()
        .flat_map(|(at, own)| {
            let of = own.statuses.iter().enumerate();
            of.filter_map(move |(status, seen)| Some((at, status, (*seen)?)))
        })
        .collect();
    let near = |a: usize, b: usize| {
        let (a, b) = (segments[a].bounds, segments[b].bounds);
        (a[0] - b[0]).abs() <= ALIGNED || (a[2] - b[2]).abs() <= ALIGNED
    };
    let mut columns: Vec<Vec<(usize, usize, glass::StatusSeen)>> = Vec::new();
    for entry in all {
        match columns.iter_mut().find(|c| near(c[0].0, entry.0)) {
            Some(column) => column.push(entry),
            None => columns.push(vec![entry]),
        }
    }
    columns
        .iter()
        .flat_map(|column| {
            let entries: Vec<_> = column.iter().map(|(at, _, s)| (inks[*at], *s)).collect();
            let picks = glass::status_picks(&entries);
            let of = column.iter().zip(picks);
            of.map(|((at, status, _), pick)| (*at, *status, pick))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{ApproxTextMeasurer, LayoutEngine};
    use crate::{SharedGpuDevice, UiNode};

    fn row(name: &str, value: &str) -> UiNode {
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::text(name, 13.0, false),
                UiNode::Spacer,
                UiNode::text(value, 13.0, false),
            ],
        }
    }

    #[test]
    fn a_list_steps_up_together_but_other_levels_stay() {
        let run = |item: usize, x: f32, y: f32, level: u32, steps: usize| Quiet {
            item,
            segment: item,
            area: [x, y, x + 40.0, y + 14.0],
            level,
            size: 12.0,
            steps,
        };
        let mut runs = vec![
            run(0, 10.0, 0.0, 1, 0),
            run(1, 10.0, 30.0, 1, 1),
            run(2, 10.0, 60.0, 1, 0),
            // 同一行右邊的一項
            run(3, 70.0, 60.0, 1, 0),
            // 第三層的文字、離得很遠的另一塊
            run(4, 10.0, 80.0, 2, 0),
            run(5, 10.0, 200.0, 1, 0),
        ];
        step_together(&mut runs);
        let steps: Vec<usize> = runs.iter().map(|r| r.steps).collect();
        assert_eq!(steps, [1, 1, 1, 1, 0, 0]);
    }

    /// 換到上一層濃度的第三層文字用較細的字，其他文字不變。
    #[test]
    fn a_raised_quiet_text_is_lighter_in_weight() {
        let mut palette = ThemePalette::for_mode(ThemeMode::Dark);
        assert_eq!(quiet_type(&palette, "六", 500, false), (500, false));
        palette.place = Some(crate::theme::AccentPlace {
            under: palette.accent,
            accent: palette.accent,
            raised: 2,
            thin: true,
            fill: None,
        });
        assert_eq!(quiet_type(&palette, "六", 500, false), (400, false));
        assert_eq!(quiet_type(&palette, "09:00", 500, false), (400, true));
    }

    /// 開啟的磚：底色整張卡片一樣，上面的圖示與文字也是同一種白，不管後方的桌布。
    #[test]
    fn everything_on_an_accent_tile_shares_one_ink() {
        let tile = |x: f32| {
            let image = |asset_id: &str, area: Box4| DrawPrimitive {
                x: area[0],
                y: area[1],
                width: area[2],
                height: area[3],
                kind: PrimitiveKind::Image {
                    asset_id: asset_id.to_owned(),
                    corner_radius: 8.0,
                },
            };
            let text = |y: f32, color: SemanticColor| DrawPrimitive {
                x: x + 8.0,
                y,
                width: 50.0,
                height: 16.0,
                kind: PrimitiveKind::Text {
                    content: "開啟".to_owned(),
                    size: 12.0,
                    weight: 500,
                    color,
                    tabular_nums: false,
                    ellipsis: false,
                },
            };
            [
                image("panel:accent:solid", [x, 10.0, 80.0, 70.0]),
                image("icon:wifi:primary:plain@18", [x + 8.0, 18.0, 18.0, 18.0]),
                text(42.0, SemanticColor::Primary),
                text(58.0, SemanticColor::Secondary),
            ]
        };
        let primitives: Vec<_> = tile(10.0).into_iter().chain(tile(100.0)).collect();
        let empty = UiNode::text("", 12.0, false);
        for theme in [ThemeMode::Dark, ThemeMode::Light] {
            let mut packet = RenderPacket::from_tree(200.0, 100.0, 1.0, theme, (0, 0), &empty);
            packet.tone.glass_pct = 0;
            let look = super::super::card_palette(&packet, None, None);
            let mut held = InkMemory::default();
            let looks = block_looks(&packet, None, &look, &primitives, &mut held).expect("clear");
            let first = looks.palette(0).expect("tile").0;
            assert!(first.text_primary.r > 0.99);
            for at in 0..primitives.len() {
                let (own, dark) = looks.palette(at).expect("palette");
                assert_eq!((own.accent, *dark), (first.accent, false));
            }
            let behind = crate::theme::relative_luminance(first.accent);
            assert!(crate::theme::contrast_of(1.0, behind) >= 4.5);
        }
    }

    /// 左半邊上深下淺（交界在 y = 52）、右半邊整片深色的桌布。
    fn split_wallpaper(gpu: &SharedGpuDevice) -> WallpaperBlurCache {
        let dir = std::env::temp_dir().join(format!("deskkit-tile-ink-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        // 24 位元 BMP：由下往上
        let (width, height) = (240_u32, 120_u32);
        let mut file = b"BM".to_vec();
        for v in [
            54 + width * 3 * height,
            0,
            54,
            40,
            width,
            height,
            0x18_0001,
            0,
        ] {
            file.extend(v.to_le_bytes());
        }
        file.extend([0_u8; 20]);
        for y in (0..height).rev() {
            for x in 0..width {
                let light = y >= 52 && x < 110;
                file.extend([if light { 235_u8 } else { 28 }; 3]);
            }
        }
        let path = dir.join("split.bmp");
        std::fs::write(&path, file).expect("picture");
        let wallpaper =
            WallpaperBlurCache::build_from_file(gpu, path, width, height, 1.0).expect("wallpaper");
        let _ = std::fs::remove_dir_all(dir);
        wallpaper
    }

    /// 關著的磚：底、圖示、名稱與狀態。
    fn outlined_tile(x: f32, base: PrimitiveKind) -> [DrawPrimitive; 4] {
        let at = |[left, top, width, height]: Box4, kind: PrimitiveKind| DrawPrimitive {
            x: x + left,
            y: top,
            width,
            height,
            kind,
        };
        let text = |color: SemanticColor| PrimitiveKind::Text {
            content: "關閉".to_owned(),
            size: 12.0,
            weight: 500,
            color,
            tabular_nums: false,
            ellipsis: false,
        };
        [
            at([0.0, 10.0, 80.0, 80.0], base),
            at(
                [8.0, 16.0, 18.0, 18.0],
                PrimitiveKind::Image {
                    asset_id: "icon:wifi:secondary:plain@18".to_owned(),
                    corner_radius: 0.0,
                },
            ),
            at([8.0, 38.0, 50.0, 12.0], text(SemanticColor::Primary)),
            at([8.0, 64.0, 50.0, 12.0], text(SemanticColor::Secondary)),
        ]
    }

    /// 關著的磚跨過桌布的明暗交界：圖示、名稱與狀態同一種字色，每一項都看得清楚，
    /// 看不清楚時只把那塊磚的底加濃；磚外的內容不受影響。
    #[test]
    fn everything_on_an_outlined_tile_shares_one_ink() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let wallpaper = split_wallpaper(&gpu);
        let key = || PrimitiveKind::Image {
            asset_id: "panel:key".to_owned(),
            corner_radius: 10.0,
        };
        let cover = |icon: &str| PrimitiveKind::Button {
            action_id: "a".to_owned(),
            label: String::new(),
            size_hint: None,
            icon: Some(icon.to_owned()),
        };
        let empty = UiNode::text("", 12.0, false);
        for theme in [ThemeMode::Dark, ThemeMode::Light] {
            for base in [key(), cover("panel:cover"), cover("panel_off:cover")] {
                let primitives: Vec<_> = outlined_tile(10.0, base.clone())
                    .into_iter()
                    .chain(outlined_tile(130.0, base))
                    .collect();
                let mut packet = RenderPacket::from_tree(240.0, 120.0, 1.0, theme, (0, 0), &empty);
                packet.tone.glass_pct = 0;
                let look = super::super::card_palette(&packet, Some(&wallpaper), None);
                let mut held = InkMemory::default();
                let looks = block_looks(&packet, Some(&wallpaper), &look, &primitives, &mut held)
                    .expect("clear");
                let (base, dark) = looks.palette(0).expect("tile");
                let stronger = base
                    .place
                    .and_then(|place| place.fill)
                    .expect("stronger fill");
                assert!(stronger.a < 0.5);
                for at in 1..4 {
                    let (own, ink) = looks.palette(at).expect("palette");
                    assert_eq!(ink, dark, "{theme:?} {at}");
                    let behind = if at == 3 { 235.0 } else { 28.0 } / 255.0;
                    let behind = glass::over(ColorRgba::new(behind, behind, behind, 1.0), stronger);
                    let ink = if at == 2 {
                        own.text_primary
                    } else {
                        own.text_secondary
                    };
                    let shown = crate::theme::mix_rgb(behind, ink, ink.a);
                    let contrast = crate::theme::wcag_contrast_ratio(shown, behind);
                    assert!(contrast >= 3.0, "{theme:?} {at} {contrast}");
                }
                // 後方整片同色的磚：白字，底維持平常的淡色
                for at in 4..8 {
                    let (own, dark) = looks.palette(at).expect("palette");
                    assert!(!dark && own.place.is_none_or(|place| place.fill.is_none()));
                }
                let again = block_looks(&packet, Some(&wallpaper), &look, &primitives, &mut held);
                assert!(Arc::ptr_eq(&looks, &again.expect("clear")));
            }
        }
    }

    /// 桌布、位置與排版都沒變時沿用同一份結果；任何一項改變才重算。
    #[test]
    fn looks_are_reused_until_something_changes() {
        let file = std::path::Path::new(r"C:\Windows\Web\Wallpaper\Windows\img0.jpg");
        if !file.is_file() {
            return;
        }
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let wallpaper =
            WallpaperBlurCache::build_from_file(&gpu, file.to_path_buf(), 1920, 1080, 28.0)
                .expect("wallpaper");
        let tree = |last: &str| UiNode::VStack {
            gap: 6.0,
            padding: 14.0,
            children: (0..12)
                .map(|i| row("名稱", if i == 11 { last } else { "12:30" }))
                .collect(),
        };
        let packet = |at: (i32, i32), last: &str| {
            let mut packet =
                RenderPacket::from_tree(336.0, 336.0, 1.0, ThemeMode::Dark, at, &tree(last));
            packet.tone.glass_pct = 0;
            packet
        };
        let mut held = InkMemory::default();
        let mut run = |packet: &RenderPacket| {
            let primitives = LayoutEngine::default()
                .compute_flat_uncached(&packet.nodes, 336.0, 336.0, &ApproxTextMeasurer)
                .expect("layout");
            let look = super::super::card_palette(packet, Some(&wallpaper), held.card);
            let start = std::time::Instant::now();
            let found = block_looks(packet, Some(&wallpaper), &look, &primitives, &mut held);
            (found.expect("clear card"), start.elapsed())
        };
        let (first, cold) = run(&packet((800, 400), "12:30"));
        let (again, warm) = run(&packet((800, 400), "12:30"));
        // 只換數字、寬度不變：沿用
        let (digits, _) = run(&packet((800, 400), "12:31"));
        let (moved, _) = run(&packet((820, 400), "12:30"));
        let (wider, _) = run(&packet((820, 400), "112:30"));
        println!(
            "選字色 {} 段：重算 {cold:?}，沿用 {warm:?}",
            first.looks.len()
        );
        assert!(Arc::ptr_eq(&first, &again) && Arc::ptr_eq(&first, &digits));
        assert!(!Arc::ptr_eq(&digits, &moved) && !Arc::ptr_eq(&moved, &wider));
    }

    /// 量測用：一張卡片塞滿 512 個節點（小工具的上限）時重新選字色要多久。
    #[test]
    #[ignore = "量測用：時間依機器而定，以 --release 執行"]
    fn crowded_card_cost() {
        let file = std::path::Path::new(r"C:\Windows\Web\Wallpaper\ThemeB\img27.jpg");
        if !file.is_file() {
            return;
        }
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let wallpaper =
            WallpaperBlurCache::build_from_file(&gpu, file.to_path_buf(), 1920, 1080, 28.0)
                .expect("wallpaper");
        let text = |i: u16, [x, y, width, height]: Box4, size: f32| {
            let colors = [
                SemanticColor::Primary,
                SemanticColor::Secondary,
                SemanticColor::Tertiary,
                SemanticColor::Success,
            ];
            DrawPrimitive {
                x,
                y,
                width,
                height,
                kind: PrimitiveKind::Text {
                    content: "▲ 1.25%".to_owned(),
                    size,
                    weight: 400,
                    color: colors[usize::from(i % 4)],
                    tabular_nums: true,
                    ellipsis: false,
                },
            }
        };
        let grid = |i: u16| {
            let (column, line) = (f32::from(i % 8), f32::from(i / 8));
            text(i, [10.0 + column * 84.0, 4.0 + line * 6.9, 60.0, 6.5], 6.0)
        };
        let spread = |i: u16| {
            let (column, line) = (f32::from(i % 8), f32::from(i / 8));
            text(i, [10.0 + column * 84.0, 4.0 + line * 6.9, 20.0, 6.5], 6.0)
        };
        let ladder = |i: u16| text(i, [10.0, f32::from(i) * 0.85, 60.0, 12.0], 11.0);
        let line = |i: u16| text(i, [f32::from(i) * 1.3, 200.0, 60.0, 14.0], 11.0);
        let pile = |i: u16| text(i, [4.0, 4.0, 676.0, 440.0], 300.0);
        let walls = |i: u16| {
            let mut p = grid(i);
            if i % 2 == 0 {
                p.kind = PrimitiveKind::Divider { vertical: true };
                p.width = 1.0;
            }
            p
        };
        let cases: [(&str, &dyn Fn(u16) -> DrawPrimitive); 6] = [
            ("八欄表格", &grid),
            ("八欄分開", &spread),
            ("一欄緊密", &ladder),
            ("全在一行", &line),
            ("全部重疊", &pile),
            ("一半是分隔線", &walls),
        ];
        for (name, make) in cases {
            for count in [64_u16, 512] {
                let primitives: Vec<_> = (0..count).map(make).collect();
                let mut times = Vec::new();
                let mut held = InkMemory::default();
                for step in 0..15 {
                    let mut packet = RenderPacket::from_tree(
                        684.0,
                        448.0,
                        1.0,
                        ThemeMode::Dark,
                        (300 + step * 7, 200 + step * 3),
                        &row("", ""),
                    );
                    packet.tone.glass_pct = 0;
                    let look = super::super::card_palette(&packet, Some(&wallpaper), held.card);
                    let start = std::time::Instant::now();
                    let found =
                        block_looks(&packet, Some(&wallpaper), &look, &primitives, &mut held);
                    times.push(start.elapsed());
                    assert!(found.is_some());
                }
                times.sort_unstable();
                println!(
                    "BENCH {name} {count}：中位 {:?}，最久 {:?}",
                    times[7], times[14]
                );
            }
        }
    }

    /// 可以點的一列平時看起來和不能點的一樣：分段與每一項的字色都相同。
    #[test]
    fn clickable_rows_do_not_change_the_colours() {
        let tree = |clickable: bool| UiNode::VStack {
            gap: 6.0,
            padding: 14.0,
            children: (0..4)
                .map(|_| {
                    let line = row("名稱", "12:30");
                    if clickable { line.clickable("a") } else { line }
                })
                // 次要文字排在點擊範圍後面：編號不能錯開
                .chain([UiNode::caption("還有 5 項", 12.0, false)])
                .collect(),
        };
        let run = |clickable: bool| {
            let mut packet = RenderPacket::from_tree(
                160.0,
                160.0,
                1.0,
                ThemeMode::Dark,
                (0, 0),
                &tree(clickable),
            );
            packet.tone.glass_pct = 0;
            let primitives = LayoutEngine::default()
                .compute_flat_uncached(&packet.nodes, 160.0, 160.0, &ApproxTextMeasurer)
                .expect("layout");
            let look = super::super::card_palette(&packet, None, None);
            let mut held = InkMemory::default();
            let looks = block_looks(&packet, None, &look, &primitives, &mut held);
            let looks = looks.expect("clear card");
            let of: Vec<usize> = primitives
                .iter()
                .enumerate()
                .filter(|(_, p)| !is_cover(p))
                .map(|(at, _)| looks.of[at])
                .collect();
            let inks: Vec<bool> = looks.looks.iter().map(|(_, dark)| *dark).collect();
            (of, inks)
        };
        assert_eq!(run(true), run(false));
    }
}
