//! 色底：`panel:<色調>[:solid]`，鋪滿所在的容器、不占版面空間，畫在同一個容器的其他內容後面。
//!
//! 用在便條紙的淡色底、資料夾的收納格與小色點。放在卡片最外層時就是整張卡片的底色；
//! 顏色的濃淡依主題與玻璃透明度決定，小工具只指定色調。

#![forbid(unsafe_code)]

use deskkit_common::{ColorRgba, FlatNodeKind, FlatUiNode};

use crate::glass::luma;
use crate::theme::ThemePalette;

/// 色底的色調。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelTone {
    /// 中性的收納格
    Tray,
    /// 小把手：中性、較濃
    Handle,
    /// 與按鈕相同的底色：裡面放色點的按鈕
    Key,
    /// 主題的強調色：只用在「開啟」的小圓點
    Accent,
    /// 黃
    Yellow,
    /// 粉
    Pink,
    /// 綠
    Green,
    /// 藍
    Blue,
}

impl PanelTone {
    /// 色調本身的顏色；中性的收納格用 `ink`。
    pub(crate) fn hue(self, ink: ColorRgba) -> ColorRgba {
        match self {
            Self::Tray | Self::Handle | Self::Key => ink,
            Self::Accent => rgb(0x0A, 0x84, 0xFF),
            Self::Yellow => rgb(0xFF, 0xD6, 0x0A),
            Self::Pink => rgb(0xFF, 0x64, 0x82),
            Self::Green => rgb(0x30, 0xD1, 0x58),
            Self::Blue => rgb(0x64, 0xD2, 0xFF),
        }
    }

    /// 便條紙的顏色；深色主題稍深。不是紙的色調為 `None`。
    pub(crate) fn paper(self, dark_theme: bool) -> Option<ColorRgba> {
        let (light, dark) = match self {
            Self::Yellow => (rgb(0xFF, 0xF3, 0xB8), rgb(0xF3, 0xE0, 0x93)),
            Self::Pink => (rgb(0xFF, 0xE1, 0xE6), rgb(0xF2, 0xC4, 0xCD)),
            Self::Green => (rgb(0xDB, 0xF4, 0xDF), rgb(0xB9, 0xE0, 0xC2)),
            Self::Blue => (rgb(0xDA, 0xEE, 0xFF), rgb(0xB5, 0xD6, 0xF0)),
            _ => return None,
        };
        Some(if dark_theme { dark } else { light })
    }

    /// 畫在淡色紙上的小點與色條：同色相、較深，才看得見。
    fn on_paper(self) -> Option<ColorRgba> {
        match self {
            Self::Yellow => Some(rgb(0xD9, 0xA4, 0x0A)),
            Self::Pink => Some(rgb(0xDE, 0x5C, 0x7A)),
            Self::Green => Some(rgb(0x35, 0xA3, 0x57)),
            Self::Blue => Some(rgb(0x2F, 0x86, 0xD1)),
            _ => None,
        }
    }
}

/// 強調色的底佔的範圍 (左, 上, 右, 下)：上面的文字與圖示換成白色。
pub(crate) fn accent_areas(primitives: &[crate::DrawPrimitive]) -> Vec<[f32; 4]> {
    primitives
        .iter()
        .filter(|p| {
            matches!(&p.kind, crate::PrimitiveKind::Image { asset_id, .. }
                if PanelAsset::parse(asset_id)
                    .is_some_and(|panel| panel.solid && panel.tone == PanelTone::Accent))
        })
        .map(|p| [p.x, p.y, p.x + p.width, p.y + p.height])
        .collect()
}

/// 原語的中心在其中一塊強調色的底上。
pub(crate) fn is_on(areas: &[[f32; 4]], p: &crate::DrawPrimitive) -> bool {
    let (x, y) = (p.x + p.width * 0.5, p.y + p.height * 0.5);
    areas
        .iter()
        .any(|[l, t, r, b]| (*l..=*r).contains(&x) && (*t..=*b).contains(&y))
}

/// 卡片最外層鋪著一張便條紙。
pub(crate) fn has_paper(nodes: &[FlatUiNode]) -> bool {
    let root = nodes.first().map(|node| node.id);
    nodes.iter().any(|node| {
        node.parent == root
            && matches!(&node.kind, FlatNodeKind::Image { asset_id, .. }
                if PanelAsset::parse(asset_id)
                    .is_some_and(|p| !p.solid && p.tone.paper(false).is_some()))
    })
}

/// 一塊色底。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelAsset {
    /// 色調
    pub tone: PanelTone,
    /// 實色（色點、色條），否則為淡色底
    pub solid: bool,
}

/// 色底要畫的顏色：填色與細邊 `(顏色, 粗細)`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PanelLook {
    pub fill: Option<ColorRgba>,
    pub line: Option<(ColorRgba, f32)>,
    /// 全透明玻璃上代替整張紙的小色條
    pub mark: Option<ColorRgba>,
}

/// 收納格的不透明度：深色主題、淺色主題、全透明玻璃。
const TRAY_ALPHA: (f32, f32, f32) = (0.07, 0.05, 0.08);
/// 小把手的不透明度。
const HANDLE_ALPHA: f32 = 0.45;
/// 紙的不透明度：幾乎蓋住底下的玻璃，只留一點桌布的明暗。
const PAPER_ALPHA: f32 = 0.96;
/// 收納格在全透明玻璃上細邊的不透明度與粗細 (DIP)。
const TRAY_LINE: (f32, f32) = (0.24, 1.0);

fn rgb(r: u8, g: u8, b: u8) -> ColorRgba {
    let part = |v: u8| f32::from(v) / 255.0;
    ColorRgba::new(part(r), part(g), part(b), 1.0)
}

impl PanelAsset {
    /// 解析圖片識別碼；不是色底或格式不對時回傳 `None`。
    #[must_use]
    pub fn parse(asset_id: &str) -> Option<Self> {
        let mut parts = asset_id.strip_prefix("panel:")?.split(':');
        let tone = match parts.next()? {
            "tray" => PanelTone::Tray,
            "handle" => PanelTone::Handle,
            "key" => PanelTone::Key,
            "accent" => PanelTone::Accent,
            "yellow" => PanelTone::Yellow,
            "pink" => PanelTone::Pink,
            "green" => PanelTone::Green,
            "blue" => PanelTone::Blue,
            _ => return None,
        };
        let solid = match parts.next() {
            None => false,
            Some("solid") => true,
            Some(_) => return None,
        };
        parts.next().is_none().then_some(Self { tone, solid })
    }

    /// 這個主題下的顏色。高對比只畫外框，實色則用文字色。
    pub(crate) fn look(self, palette: &ThemePalette) -> PanelLook {
        let ink = palette.text_primary;
        if palette.high_contrast {
            return PanelLook {
                fill: self.solid.then_some(ink),
                line: (!self.solid).then_some((ink, 1.0)),
                mark: None,
            };
        }
        let hue = if self.tone == PanelTone::Accent {
            palette.accent
        } else {
            self.tone.hue(ink)
        };
        let with = |a: f32| ColorRgba { a, ..hue };
        if self.tone == PanelTone::Handle {
            return PanelLook {
                fill: Some(with(HANDLE_ALPHA)),
                line: None,
                mark: None,
            };
        }
        let firm = palette.place.and_then(|place| place.fill);
        if self.tone == PanelTone::Key {
            let border = palette.button_border;
            return PanelLook {
                fill: Some(firm.unwrap_or(palette.button_bg)),
                line: (border.a > 0.001).then_some((border, 1.0)),
                mark: None,
            };
        }
        if self.solid {
            let deep = palette.paper.and_then(|_| self.tone.on_paper());
            return PanelLook {
                fill: Some(deep.unwrap_or_else(|| with(1.0))),
                line: None,
                mark: None,
            };
        }
        if self.tone.paper(false).is_some() {
            let sheet = palette.paper.and_then(|dark| self.tone.paper(dark));
            return PanelLook {
                fill: sheet.map(|c| ColorRgba {
                    a: PAPER_ALPHA,
                    ..c
                }),
                line: None,
                mark: sheet.is_none().then(|| with(1.0)),
            };
        }
        let (alpha, (line_alpha, thick)) = (TRAY_ALPHA, TRAY_LINE);
        let frosted = if luma(ink) > 0.5 { alpha.0 } else { alpha.1 };
        let clear = palette.clear.clamp(0.0, 1.0);
        PanelLook {
            fill: Some(firm.unwrap_or_else(|| with(frosted + (alpha.2 - frosted) * clear))),
            line: (clear > 0.001).then(|| (with(line_alpha * clear), thick)),
            mark: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 紙上的主要、次要與第三層文字都夠清楚（WCAG 4.5、4.5 與 3）。
    #[test]
    fn ink_reads_on_every_paper() {
        let linear = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let light =
            |c: ColorRgba| 0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b);
        for dark in [false, true] {
            let palette = ThemePalette::on_paper(dark);
            for tone in [
                PanelTone::Yellow,
                PanelTone::Pink,
                PanelTone::Green,
                PanelTone::Blue,
            ] {
                let paper = tone.paper(dark).expect("paper");
                for (ink, least) in [
                    (palette.text_primary, 7.0),
                    (palette.text_secondary, 4.5),
                    (palette.text_tertiary, 4.5),
                ] {
                    let mix = |a: f32, b: f32| b + (a - b) * ink.a;
                    let seen = ColorRgba::new(
                        mix(ink.r, paper.r),
                        mix(ink.g, paper.g),
                        mix(ink.b, paper.b),
                        1.0,
                    );
                    let ratio = (light(paper) + 0.05) / (light(seen) + 0.05);
                    assert!(ratio >= least, "{tone:?} dark={dark} {ratio}");
                }
            }
        }
    }

    #[test]
    fn only_known_panels_are_accepted() {
        assert_eq!(
            PanelAsset::parse("panel:pink:solid"),
            Some(PanelAsset {
                tone: PanelTone::Pink,
                solid: true
            })
        );
        assert!(PanelAsset::parse("panel:tray").is_some_and(|p| !p.solid));
        for bad in [
            "panel:",
            "panel:red",
            "panel:tray:",
            "panel:tray:solid:x",
            "photo:0:fill",
        ] {
            assert_eq!(PanelAsset::parse(bad), None, "{bad}");
        }
    }
}
