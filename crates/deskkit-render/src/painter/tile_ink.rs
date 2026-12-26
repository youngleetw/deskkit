//! 透明卡片上只有淡色底與細線的磚（快速控制關著的磚、家庭的裝置磚、收納格）：
//! 圖示、名稱與狀態讀起來是一塊，用同一種字色。
//!
//! 字色看整塊磚最難讀的地方。沒有一種字色在整塊磚上都清楚時，不混用兩種字色，
//! 而是把這塊磚的底加濃到剛好夠：深墨字墊白色，白字墊桌布的深色。只加在磚裡，不影響卡片。

#![forbid(unsafe_code)]

use deskkit_common::ColorRgba;

use crate::glass::{self, Under};
use crate::ink_rows::Box4;
use crate::layout::{DrawPrimitive, PrimitiveKind};
use crate::panel::{PanelAsset, PanelTone};

/// 比這個面積（DIP²）大的底是一整區（展開的資料夾），裡面各行照舊各自選色。
const LARGEST: f32 = 30_000.0;
/// 每一項的對比最多要求維持到這裡；更高的對比看不出差別。圖示比字容易辨認，要求較低。
const KEEP: (f32, f32) = (4.5, 3.0);
/// 換字色時另外要求看起來的清楚程度（見 [`glass::looks`]）：對比公式低估彩色底上的白字，
/// 只看公式會把紅底的白字換成更難讀的深墨字。
const KEEP_LOOKS: f32 = 6.0;
/// 對比差這麼多看不出來。
const SAME: f32 = 0.1;

/// 一塊磚：底的原語編號與範圍。
pub(super) struct Tile {
    pub at: usize,
    area: Box4,
}

/// 一塊磚的字色（`true` 為深墨字）與底加濃的階數（`0` 為不加）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TileInk {
    pub dark: bool,
    pub step: u8,
}

/// 磚裡的一項。
pub(super) struct Part<'a> {
    pub under: &'a Under,
    /// 只看自己後方時選的字色
    pub alone: bool,
    /// 有文字；圖示與圖形為 `false`
    pub text: bool,
}

fn is_tile(p: &DrawPrimitive) -> bool {
    let quiet = match &p.kind {
        PrimitiveKind::Image { asset_id, .. } => PanelAsset::parse(asset_id)
            .is_some_and(|a| !a.solid && matches!(a.tone, PanelTone::Key | PanelTone::Tray)),
        PrimitiveKind::Button { icon, .. } => {
            crate::icons::panel(icon.as_deref()).is_some_and(|panel| panel.lit.is_none())
        }
        _ => false,
    };
    quiet && p.width * p.height <= LARGEST
}

pub(super) fn tiles(primitives: &[DrawPrimitive]) -> Vec<Tile> {
    let all = primitives.iter().enumerate();
    all.filter(|(_, p)| is_tile(p))
        .map(|(at, p)| Tile {
            at,
            area: [p.x, p.y, p.x + p.width, p.y + p.height],
        })
        .collect()
}

/// 這個範圍的中心在哪一塊磚裡；磚裡還有磚時算最裡面的。
pub(super) fn holder(tiles: &[Tile], item: Box4) -> Option<usize> {
    let across = f32::midpoint(item[0], item[2]);
    let down = f32::midpoint(item[1], item[3]);
    tiles.iter().rposition(|tile| {
        let [l, t, r, b] = tile.area;
        (l..=r).contains(&across) && (t..=b).contains(&down)
    })
}

/// 替一塊磚選字色；後方沒有桌布可看時為 `None`。`held` 為上一次的結果，差不多時維持不變。
pub(super) fn choose(
    parts: &[Part<'_>],
    held: Option<TileInk>,
    card: bool,
    average: Option<ColorRgba>,
) -> Option<TileInk> {
    let parts: Vec<(&Part<'_>, [f32; 2])> = parts
        .iter()
        .filter_map(|part| Some((part, part.under.reads(part.alone)?)))
        .collect();
    if parts.is_empty() {
        return None;
    }
    // 這種字色與底還差多少：每一項都不能比原本難讀，文字最難讀的一小塊也要看得清楚
    let lacks = |ink: TileInk| {
        let fill = glass::tile_fill(ink.dark, ink.step, average);
        parts
            .iter()
            .map(|(part, before)| {
                let now = match fill {
                    Some(fill) => part.under.filled(fill).reads(ink.dark),
                    None => part.under.reads(ink.dark),
                };
                let now = now.unwrap_or(*before);
                let keep = if part.text { KEEP.0 } else { KEEP.1 };
                let worse = before
                    .iter()
                    .zip(now)
                    .map(|(before, now)| before.min(keep) - now)
                    .fold(0.0, f32::max);
                let looked = before[0] * glass::looks(part.alone);
                let looks = now[0] * glass::looks(ink.dark);
                let worse = worse.max(looked.min(KEEP_LOOKS) - looks);
                if part.text {
                    worse.max(glass::least_readable(ink.dark) - now[1])
                } else {
                    worse
                }
            })
            .fold(0.0, f32::max)
    };
    // 兩種都可以時：上一次的、多數內容原本用的、卡片的
    let dark_parts = parts.iter().filter(|(part, _)| part.alone).count();
    let usual = match (dark_parts * 2).cmp(&parts.len()) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => card,
    };
    let first = held.map_or(usual, |ink| ink.dark);
    let mut best: Option<(TileInk, f32)> = None;
    for step in 0..=glass::TILE_STEPS {
        for dark in [first, !first] {
            let ink = TileInk { dark, step };
            let lack = lacks(ink);
            if lack <= SAME {
                return Some(ink);
            }
            if best.is_none_or(|(_, least)| lack < least - 0.01) {
                best = Some((ink, lack));
            }
        }
    }
    best.map(|(ink, _)| ink)
}
