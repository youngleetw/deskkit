//! 設定選項的示意圖（`[[config.options]] picture`）：用幾個色塊、圓環與折線畫出「選了會變成什麼樣子」。
//!
//! 每張圖都是一份純資料（[`Shape`] 清單，畫布 [`ART_W`]×[`ART_H`]），依主題色繪製；
//! 構圖對照官方小工具 4×2 卡片的實際版面，只留下看得出差別的部分。

#![allow(unsafe_code)]

use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN,
    D2D1_PATH_SEGMENT_FORCE_ROUND_LINE_JOIN,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ELLIPSE, D2D1_ROUNDED_RECT, ID2D1DeviceContext, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows_numerics::Vector2;

use crate::RenderError;
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::icons::{IconSurface, draw_vector_icon_on};
use crate::panel::PanelTone;
use deskkit_common::ColorRgba;

/// 示意圖畫布寬度（DIP）。
pub(crate) const ART_W: f32 = 96.0;
/// 示意圖畫布高度（DIP）。
pub(crate) const ART_H: f32 = 64.0;
/// 圖示型圖片（內容種類）的名稱前綴，例如 `icon:calendar`。
const ICON_PREFIX: &str = "icon:";
/// 較矮的圖（圖示、卡片尺寸）的畫布寬度（DIP）。
pub(crate) const COMPACT_W: f32 = 64.0;
/// 較矮的圖的畫布高度（DIP）。
pub(crate) const COMPACT_H: f32 = 40.0;
/// 圖示的邊長（DIP）。
const ICON_SIDE: f32 = 22.0;
/// 一張照片：底色、太陽與山。
#[allow(clippy::many_single_char_names)]
fn photo_frame(s: &mut Vec<Shape>, x: f32, y: f32, w: f32, h: f32) {
    s.push(Shape::Block(x, y, w, h, Ink::Track));
    let sun = (h * 0.11).max(2.5);
    s.push(Shape::Dot(x + w * 0.74, y + h * 0.28, sun, Ink::Accent));
    let ridge = [
        (0.10, 0.82),
        (0.36, 0.42),
        (0.55, 0.68),
        (0.68, 0.54),
        (0.90, 0.82),
    ];
    let points = ridge.map(|(u, v)| (x + w * u, y + h * v)).to_vec();
    s.push(Shape::Line(points, 2.4, Ink::Strong));
}

/// 一張便條紙：淡色底加幾行字。
fn sticky_note(s: &mut Vec<Shape>, paper: Ink) {
    s.push(Shape::Block(22.0, 6.0, 52.0, 52.0, paper));
    for (y, w) in [(16.0, 34.0), (24.0, 28.0), (32.0, 32.0)] {
        s.push(Shape::Block(31.0, y, w, 3.0, Ink::Strong));
    }
}

/// `icon:` 可用的圖示。
const ICONS: &[&str] = &[
    "activity",
    "battery",
    "bell",
    "calendar",
    "checklist",
    "clock",
    "cloud_sun",
    "cpu",
    "devices",
    "disk_io",
    "drive",
    "gpu",
    "hourglass",
    "music",
    "photo",
    "processes",
    "progress",
    "ram",
    "speaker",
    "stocks",
    "stopwatch",
    "timer",
    "tomato",
    "wifi",
];

/// 示意圖的顏色角色；實際顏色由 [`ArtColors`] 決定，深淺色與高對比共用同一份構圖。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ink {
    /// 主要內容（數字、標題）
    Strong,
    /// 次要內容（說明、日期）
    Soft,
    /// 進度的底軌與圓環底
    Track,
    /// 強調色（進度、走勢）
    Accent,
    /// 綠色（第二條走勢、電量、漲跌）
    Green,
    /// 紅色（今天、漲跌、低電量）
    Red,
    /// 便條紙的底色
    Paper(PanelTone),
    /// 唱片的黑，深淺主題都一樣
    Vinyl,
    /// 唱片上的反光
    VinylSheen,
}

/// 示意圖使用的顏色。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ArtColors {
    pub strong: ColorRgba,
    pub soft: ColorRgba,
    pub track: ColorRgba,
    pub accent: ColorRgba,
    pub green: ColorRgba,
    pub red: ColorRgba,
    pub surface: IconSurface,
}

impl ArtColors {
    fn ink(&self, ink: Ink) -> ColorRgba {
        match ink {
            Ink::Strong => self.strong,
            Ink::Soft => self.soft,
            Ink::Track => self.track,
            Ink::Accent => self.accent,
            Ink::Green => self.green,
            Ink::Red => self.red,
            Ink::Paper(tone) => ColorRgba {
                a: 0.5,
                ..tone.hue(self.track)
            },
            Ink::Vinyl => ColorRgba::new(0.09, 0.09, 0.10, 1.0),
            Ink::VinylSheen => ColorRgba::new(1.0, 1.0, 1.0, 0.16),
        }
    }
}

/// 一個圖形；座標為畫布上的 DIP。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Shape {
    /// 圓角色塊 `(左, 上, 寬, 高)`：代表一段文字、進度或按鈕
    Block(f32, f32, f32, f32, Ink),
    /// 實心圓 `(圓心 x, 圓心 y, 半徑)`
    Dot(f32, f32, f32, Ink),
    /// 圓環 `(圓心 x, 圓心 y, 半徑, 線寬, 比例)`：底軌加上從 12 點鐘開始的進度
    Ring(f32, f32, f32, f32, f32, Ink),
    /// 折線
    Line(Vec<(f32, f32)>, f32, Ink),
    /// 真正的數字 `(左, 上, 寬, 高, 字級, 字重)`，靠左或置中
    Text {
        rect: (f32, f32, f32, f32),
        text: &'static str,
        size: f32,
        weight: u16,
        center: bool,
        ink: Ink,
    },
    /// 向量圖示 `(名稱, 左, 上, 邊長)`
    Icon(&'static str, f32, f32, f32, Ink),
}

impl Shape {
    /// 圖形的外框 `(左, 上, 右, 下)`。
    #[cfg(test)]
    fn bounds(&self) -> (f32, f32, f32, f32) {
        match self {
            Self::Block(x, y, w, h, _) => (*x, *y, x + w, y + h),
            Self::Dot(x, y, r, _) => (x - r, y - r, x + r, y + r),
            Self::Ring(x, y, r, w, _, _) => {
                let r = r + w * 0.5;
                (x - r, y - r, x + r, y + r)
            }
            Self::Line(points, w, _) => points.iter().fold(
                (f32::MAX, f32::MAX, f32::MIN, f32::MIN),
                |(l, t, r, b), &(x, y)| {
                    let h = w * 0.5;
                    (l.min(x - h), t.min(y - h), r.max(x + h), b.max(y + h))
                },
            ),
            Self::Text { rect, .. } => (rect.0, rect.1, rect.0 + rect.2, rect.1 + rect.3),
            Self::Icon(_, x, y, s, _) => (*x, *y, x + s, y + s),
        }
    }
}

/// 選項圖片：沒有對應的圖時由呼叫端改用文字。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Picture {
    pub shapes: Vec<Shape>,
    /// 較矮的圖（內容種類、尺寸），畫布為 [`COMPACT_W`]×[`COMPACT_H`]；否則為 [`ART_W`]×[`ART_H`]
    pub compact: bool,
}

/// 依名稱取得圖片；不認得的名稱為 `None`。
pub(crate) fn picture(name: &str) -> Option<Picture> {
    if let Some(icon) = name.strip_prefix(ICON_PREFIX) {
        let (cx, cy) = (COMPACT_W * 0.5, COMPACT_H * 0.5);
        let half = ICON_SIDE * 0.5;
        let known = ICONS.iter().find(|known| **known == icon)?;
        let shape = Shape::Icon(known, cx - half, cy - half, ICON_SIDE, Ink::Accent);
        return Some(Picture {
            shapes: vec![shape],
            compact: true,
        });
    }
    art(name).map(|shapes| Picture {
        shapes,
        compact: false,
    })
}

const fn block(x: f32, y: f32, w: f32, h: f32, ink: Ink) -> Shape {
    Shape::Block(x, y, w, h, ink)
}

/// 待辦的一列：圓圈（`cx` 為圓心）與文字；完成的為實心圓與淡色文字。
fn todo_row(s: &mut Vec<Shape>, cx: f32, y: f32, w: f32, done: bool) {
    if done {
        s.push(Shape::Dot(cx, y, 4.8, Ink::Accent));
    } else {
        s.push(Shape::Ring(cx, y, 4.0, 1.6, 1.0, Ink::Soft));
    }
    let ink = if done { Ink::Soft } else { Ink::Strong };
    s.push(block(cx + 10.0, y - 2.0, w, 4.0, ink));
}

/// 靠左的數字，`top` 為文字框上緣。
const fn digits(x: f32, top: f32, text: &'static str, size: f32, weight: u16) -> Shape {
    Shape::Text {
        rect: (x, top, ART_W - x, size * 1.3),
        text,
        size,
        weight,
        center: false,
        ink: Ink::Strong,
    }
}

/// 以 `(cx, cy)` 為中心的數字。
fn centered(cx: f32, cy: f32, text: &'static str, size: f32, weight: u16) -> Shape {
    let half = cx.min(ART_W - cx);
    Shape::Text {
        rect: (cx - half, cy - size * 0.65, half * 2.0, size * 1.3),
        text,
        size,
        weight,
        center: true,
        ink: Ink::Strong,
    }
}

/// 進度條：底軌加上 `frac` 比例的填色。
fn meter(out: &mut Vec<Shape>, x: f32, y: f32, w: f32, h: f32, frac: f32, ink: Ink) {
    out.push(block(x, y, w, h, Ink::Track));
    out.push(block(x, y, (w * frac).max(h), h, ink));
}

/// 由 12 點鐘方向順時針 `turn` 圈、距圓心 `reach` 的點。
fn around((cx, cy): (f32, f32), turn: f32, reach: f32) -> (f32, f32) {
    let (sin, cos) = (turn * std::f32::consts::TAU).sin_cos();
    (cx + sin * reach, cy - cos * reach)
}

/// 由內往外的一條刻度。
fn radial(center: (f32, f32), turn: f32, (from, to): (f32, f32), width: f32, ink: Ink) -> Shape {
    let ends = vec![around(center, turn, from), around(center, turn, to)];
    Shape::Line(ends, width, ink)
}

/// 指向 10:09 的時針與分針。
fn hands(out: &mut Vec<Shape>, center: (f32, f32), reach: f32) {
    for (turn, length, width) in [(10.15 / 12.0, 0.62, 3.0), (0.15, 0.95, 2.0)] {
        let ends = vec![center, around(center, turn, reach * length)];
        out.push(Shape::Line(ends, width, Ink::Strong));
    }
}

/// 折線走勢與末端的圓點。
fn trend(out: &mut Vec<Shape>, x: f32, y: f32, w: f32, h: f32, ink: Ink) {
    // 高度比例（0 = 頂端）：起伏明顯，縮小後仍看得出是走勢
    const WAVE: [f32; 8] = [0.85, 0.55, 0.7, 0.2, 0.45, 0.1, 0.5, 0.25];
    #[allow(clippy::cast_precision_loss)]
    let points: Vec<(f32, f32)> = WAVE
        .iter()
        .enumerate()
        .map(|(i, v)| (x + w * i as f32 / (WAVE.len() - 1) as f32, y + h * v))
        .collect();
    let last = points[WAVE.len() - 1];
    out.push(Shape::Line(points, 1.6, ink));
    out.push(Shape::Dot(last.0, last.1, 2.0, ink));
}

/// 一列「名稱……數值」。
fn pair_row(out: &mut Vec<Shape>, x: f32, y: f32, name_w: f32, right: f32, value_w: f32) {
    out.push(block(x, y, name_w, 3.0, Ink::Soft));
    out.push(block(right - value_w, y, value_w, 3.0, Ink::Strong));
}

/// 版面示意圖的構圖；名稱與用途列於 `docs/SDK_GUIDE.md`。
#[allow(clippy::too_many_lines)]
fn art(name: &str) -> Option<Vec<Shape>> {
    use Ink::{Accent, Green, Red, Soft, Strong, Track};
    let mut s: Vec<Shape> = Vec::new();
    match name {
        // ---- 日期與時鐘 ----
        "date_agenda" => {
            s.push(block(10.0, 11.0, 13.0, 3.0, Red));
            s.push(digits(9.0, 17.0, "22", 20.0, 500));
            s.push(block(10.0, 50.0, 18.0, 3.0, Soft));
            for (y, ink) in [(11.0, Accent), (27.0, Red), (43.0, Green)] {
                s.push(block(44.0, y, 2.0, 10.0, ink));
                s.push(block(50.0, y + 0.5, 34.0, 3.0, Strong));
                s.push(block(50.0, y + 6.5, 22.0, 3.0, Soft));
            }
        }
        "month_grid" => {
            s.push(block(11.0, 9.0, 20.0, 3.0, Strong));
            for row in 0..5_u8 {
                for col in 0..7_u8 {
                    if (row == 0 && col < 2) || (row == 4 && col > 4) {
                        continue;
                    }
                    let (x, y) = (13.5 + f32::from(col) * 11.5, 19.0 + f32::from(row) * 9.0);
                    if row == 2 && col == 3 {
                        s.push(Shape::Dot(x, y, 4.2, Red));
                    } else {
                        s.push(Shape::Dot(x, y, 1.7, Soft));
                    }
                }
            }
        }
        "date_lunar" => {
            s.push(block(10.0, 11.0, 13.0, 3.0, Red));
            s.push(digits(9.0, 15.0, "22", 28.0, 500));
            s.push(block(10.0, 52.0, 30.0, 3.0, Soft));
            s.push(Shape::Icon("moon", 50.0, 25.0, 12.0, Strong));
            s.push(block(65.0, 29.0, 21.0, 4.0, Strong));
        }
        "clock_split" => {
            s.push(block(10.0, 11.0, 14.0, 3.0, Soft));
            s.push(digits(9.0, 19.0, "10:09", 17.0, 400));
            s.push(block(10.0, 50.0, 20.0, 3.0, Soft));
            for y in [14.0, 30.5, 47.0] {
                pair_row(&mut s, 60.0, y, 9.0, 87.0, 13.0);
            }
        }
        "clock_world" => {
            for (cx, text) in [(18.0, "10:09"), (48.0, "11:09"), (78.0, "03:09")] {
                s.push(block(cx - 6.0, 15.0, 12.0, 3.0, Soft));
                s.push(centered(cx, 29.0, text, 10.0, 600));
            }
            s.push(block(10.0, 49.0, 46.0, 3.0, Soft));
        }
        "clock_large" => {
            s.push(block(10.0, 10.0, 14.0, 3.0, Soft));
            s.push(digits(8.0, 14.0, "10:09", 29.0, 250));
            s.push(block(10.0, 52.0, 48.0, 3.0, Soft));
        }
        "clock_lunar" => {
            s.push(Shape::Icon("moon", 9.0, 7.0, 10.0, Strong));
            s.push(block(22.0, 10.5, 40.0, 4.0, Strong));
            s.push(digits(9.0, 18.0, "10:09", 24.0, 500));
            s.push(block(10.0, 52.0, 30.0, 3.0, Soft));
        }
        "dial_details" => {
            dial(&mut s, 31.0, 32.0, 21.0, true);
            s.push(block(62.0, 13.0, 24.0, 3.0, Strong));
            s.push(block(62.0, 20.0, 16.0, 3.0, Soft));
            pair_row(&mut s, 62.0, 36.0, 8.0, 86.0, 11.0);
            pair_row(&mut s, 62.0, 48.0, 8.0, 86.0, 11.0);
        }
        "dial" => dial(&mut s, 48.0, 32.0, 23.0, false),
        "digits" => s.push(centered(48.0, 32.0, "10:09", 29.0, 250)),
        "dial_ticks" => {
            for tick in 0..36_u8 {
                let ink = match tick {
                    0..=5 => Strong,
                    6 => Accent,
                    _ => Soft,
                };
                s.push(radial(
                    (48.0, 32.0),
                    f32::from(tick) / 36.0,
                    (21.5, 25.0),
                    1.2,
                    ink,
                ));
            }
            s.push(centered(48.0, 32.0, "10:09", 14.0, 600));
        }
        "dial_square" => {
            for (turn, reach) in [
                (1.0, 25.5),
                (2.0, 25.5),
                (4.0, 25.5),
                (5.0, 25.5),
                (7.0, 25.5),
                (8.0, 25.5),
                (10.0, 25.5),
                (11.0, 25.5),
            ] {
                s.push(radial(
                    (48.0, 32.0),
                    turn / 12.0,
                    (reach - 4.0, reach),
                    1.6,
                    Soft,
                ));
            }
            for (x, y, text) in [
                (48.0, 13.0, "12"),
                (68.5, 32.0, "3"),
                (48.0, 51.0, "6"),
                (27.5, 32.0, "9"),
            ] {
                s.push(centered(x, y, text, 9.0, 600));
            }
            hands(&mut s, (48.0, 32.0), 17.0);
        }
        "dial_simple" => {
            for hour in 0..12_u8 {
                let ink = if hour % 3 == 0 { Strong } else { Soft };
                let (x, y) = around((48.0, 32.0), f32::from(hour) / 12.0, 24.0);
                s.push(Shape::Dot(x, y, 1.3, ink));
            }
            hands(&mut s, (48.0, 32.0), 23.0);
        }
        "clock_big" => s.push(centered(48.0, 32.0, "10:09", 32.0, 700)),
        "dials_world" => {
            for (cx, cy, hour) in [
                (22.0, 17.0, 10.0_f32),
                (48.0, 17.0, 11.0),
                (74.0, 17.0, 3.0),
                (22.0, 45.0, 2.0),
                (48.0, 45.0, 5.0),
                (74.0, 45.0, 8.0),
            ] {
                s.push(Shape::Ring(cx, cy, 10.0, 1.2, 1.0, Soft));
                let tip = around((cx, cy), hour / 12.0, 5.0);
                s.push(Shape::Line(vec![(cx, cy), tip], 1.8, Strong));
                let tip = around((cx, cy), 0.15, 7.5);
                s.push(Shape::Line(vec![(cx, cy), tip], 1.3, Strong));
            }
        }
        "date_vertical" => {
            s.push(block(20.0, 12.0, 13.0, 3.0, Red));
            s.push(digits(19.0, 16.0, "22", 30.0, 600));
            for (x, count, ink) in [(64.0, 4_u8, Strong), (74.0, 3, Soft)] {
                for i in 0..count {
                    s.push(block(x, 12.0 + f32::from(i) * 10.5, 6.5, 7.5, ink));
                }
            }
        }
        "dots_year" => {
            for at in 0..84_u8 {
                let (column, row) = (at % 12, at / 12);
                let ink = match at {
                    0..=51 => Strong,
                    52 => Accent,
                    _ => Track,
                };
                let (x, y) = (12.0 + f32::from(column) * 6.55, 12.0 + f32::from(row) * 6.7);
                s.push(Shape::Dot(x, y, 2.1, ink));
            }
        }
        // ---- 倒數與進度 ----
        "countdown_bar" => {
            s.push(block(10.0, 11.0, 18.0, 3.0, Soft));
            s.push(digits(9.0, 15.0, "10", 25.0, 500));
            s.push(block(42.0, 35.0, 12.0, 3.0, Soft));
            meter(&mut s, 10.0, 51.0, 76.0, 4.0, 0.7, Accent);
        }
        "countdown_ring" => {
            s.push(Shape::Ring(31.0, 32.0, 19.0, 5.0, 0.3, Accent));
            s.push(centered(31.0, 32.0, "10", 14.0, 500));
            s.push(block(62.0, 24.0, 24.0, 4.0, Strong));
            s.push(block(62.0, 34.0, 18.0, 3.0, Soft));
        }
        "countdown_precise" => {
            s.push(block(10.0, 11.0, 18.0, 3.0, Soft));
            s.push(digits(9.0, 15.0, "9", 25.0, 500));
            s.push(digits(52.0, 21.0, "04:19", 13.0, 400));
            meter(&mut s, 10.0, 51.0, 76.0, 4.0, 0.7, Accent);
        }
        "progress_bars" => {
            s.push(digits(9.0, 12.0, "97%", 15.0, 500));
            meter(&mut s, 10.0, 50.0, 30.0, 4.0, 0.9, Accent);
            for (y, frac) in [(10.0, 0.8), (27.0, 0.4), (44.0, 0.7)] {
                s.push(block(50.0, y, 12.0, 3.0, Soft));
                meter(&mut s, 50.0, y + 6.0, 36.0, 4.0, frac, Accent);
            }
        }
        "rings_four" => {
            for (x, frac) in [(15.0, 0.8), (37.0, 0.4), (59.0, 0.7), (81.0, 0.95)] {
                s.push(Shape::Ring(x, 28.0, 8.0, 3.0, frac, Accent));
                s.push(block(x - 5.0, 46.0, 10.0, 3.0, Soft));
            }
        }
        // ---- 圓環、橫條、走勢 ----
        "rings_three" => {
            for (x, frac) in [(19.0, 0.4), (48.0, 0.3), (77.0, 0.6)] {
                s.push(Shape::Ring(x, 27.0, 11.0, 3.5, frac, Accent));
                s.push(block(x - 6.0, 47.0, 12.0, 3.0, Soft));
            }
        }
        "bars_three" => {
            for (y, frac) in [(10.0, 0.4), (26.0, 0.3), (42.0, 0.6)] {
                pair_row(&mut s, 10.0, y, 14.0, 86.0, 10.0);
                meter(&mut s, 10.0, y + 6.5, 76.0, 4.0, frac, Accent);
            }
        }
        "values_trend" => {
            for y in [13.0, 30.5, 48.0] {
                pair_row(&mut s, 10.0, y, 9.0, 34.0, 10.0);
            }
            trend(&mut s, 44.0, 14.0, 41.0, 38.0, Accent);
        }
        "value_trend" => {
            s.push(block(10.0, 11.0, 16.0, 3.0, Soft));
            s.push(digits(9.0, 18.0, "40%", 16.0, 500));
            s.push(block(10.0, 50.0, 18.0, 3.0, Soft));
            trend(&mut s, 48.0, 14.0, 37.0, 38.0, Accent);
        }
        "ring_details" => {
            s.push(Shape::Ring(29.0, 32.0, 18.0, 5.0, 0.6, Accent));
            s.push(centered(29.0, 32.0, "60", 13.0, 500));
            for y in [15.0, 25.5, 36.0, 46.5] {
                pair_row(&mut s, 57.0, y, 10.0, 86.0, 12.0);
            }
        }
        "bar_grid" => {
            s.push(block(10.0, 9.0, 18.0, 3.0, Strong));
            s.push(block(74.0, 9.0, 12.0, 3.0, Strong));
            let loads = [
                0.2, 0.6, 0.15, 0.5, 0.8, 0.3, 0.65, 0.25, 0.7, 0.3, 0.6, 0.2,
            ];
            for (i, frac) in (0_u8..).zip(loads) {
                let x = 10.0 + f32::from(i % 3) * 26.5;
                let y = 21.0 + f32::from(i / 3) * 9.5;
                meter(&mut s, x, y, 23.0, 4.0, frac, Accent);
            }
        }
        "value_bar" => {
            s.push(digits(9.0, 6.0, "60%", 18.0, 500));
            meter(&mut s, 10.0, 34.0, 76.0, 5.0, 0.6, Accent);
            for x in [10.0, 37.0, 64.0] {
                s.push(block(x, 46.0, 10.0, 3.0, Soft));
                s.push(block(x, 52.0, 16.0, 3.0, Strong));
            }
        }
        "top_list" => {
            s.push(block(10.0, 26.0, 22.0, 4.0, Strong));
            s.push(digits(9.0, 33.0, "18%", 16.0, 500));
            for y in [11.0, 20.5, 30.0, 39.5, 49.0] {
                pair_row(&mut s, 52.0, y, 16.0, 86.0, 8.0);
            }
        }
        "list_bars" => {
            for x in [10.0, 52.0] {
                for (y, frac) in [(12.0, 0.7), (28.0, 0.4), (44.0, 0.2)] {
                    let frac = if x > 20.0 { frac * 0.5 } else { frac };
                    pair_row(&mut s, x, y, 14.0, x + 34.0, 7.0);
                    meter(&mut s, x, y + 6.0, 34.0, 4.0, frac, Accent);
                }
            }
        }
        // ---- 磁碟與網路 ----
        "lines_two" => {
            s.push(digits(9.0, 14.0, "2.0", 17.0, 500));
            s.push(block(10.0, 40.0, 22.0, 3.0, Soft));
            s.push(block(10.0, 50.0, 16.0, 3.0, Soft));
            trend(&mut s, 44.0, 10.0, 41.0, 28.0, Accent);
            trend(&mut s, 44.0, 45.0, 41.0, 8.0, Green);
        }
        "ring_lines" => {
            s.push(Shape::Ring(25.0, 29.0, 14.0, 4.5, 0.25, Accent));
            s.push(block(17.0, 51.0, 16.0, 3.0, Soft));
            s.push(block(52.0, 11.0, 24.0, 3.0, Soft));
            trend(&mut s, 52.0, 20.0, 33.0, 17.0, Accent);
            trend(&mut s, 52.0, 45.0, 33.0, 8.0, Green);
        }
        "ring_bars" => {
            s.push(Shape::Ring(27.0, 32.0, 16.0, 5.0, 0.65, Accent));
            for (y, frac) in [(19.0, 0.6), (37.0, 0.7)] {
                pair_row(&mut s, 54.0, y, 10.0, 86.0, 10.0);
                meter(&mut s, 54.0, y + 6.5, 32.0, 4.0, frac, Accent);
            }
        }
        "value_bars" => {
            s.push(digits(9.0, 18.0, "1.8", 18.0, 500));
            s.push(block(10.0, 44.0, 24.0, 3.0, Soft));
            for (y, frac) in [(19.0, 0.6), (37.0, 0.7)] {
                pair_row(&mut s, 48.0, y, 10.0, 86.0, 10.0);
                meter(&mut s, 48.0, y + 6.5, 38.0, 4.0, frac, Accent);
            }
        }
        "rings_two" => {
            for (x, frac) in [(27.0, 0.6), (69.0, 0.7)] {
                s.push(Shape::Ring(x, 28.0, 14.0, 4.5, frac, Accent));
                s.push(block(x - 6.0, 51.0, 12.0, 3.0, Soft));
            }
        }
        "lines_split" => {
            for (x, text, ink) in [(10.0, "2.0", Accent), (53.0, "0.4", Green)] {
                s.push(block(x, 10.0, 12.0, 3.0, Soft));
                s.push(digits(x - 1.0, 14.0, text, 14.0, 500));
                trend(&mut s, x, 37.0, 31.0, 16.0, ink);
            }
        }
        "values_two" => {
            for (x, text) in [(10.0, "2.0"), (53.0, "0.4")] {
                s.push(block(x, 12.0, 12.0, 3.0, Soft));
                s.push(digits(x - 1.0, 18.0, text, 21.0, 500));
                s.push(block(x, 49.0, 20.0, 3.0, Soft));
            }
        }
        // ---- 電池 ----
        "battery_bars" => {
            for (y, frac, ink) in [(14.0, 0.2, Red), (30.0, 0.55, Green), (46.0, 0.8, Green)] {
                s.push(Shape::Dot(14.0, y + 2.0, 3.0, Soft));
                s.push(block(21.0, y + 0.5, 26.0, 3.0, Strong));
                meter(&mut s, 56.0, y, 30.0, 4.0, frac, ink);
            }
        }
        "battery_rings" => {
            for (x, frac, ink) in [(20.0, 0.2, Red), (48.0, 0.55, Green), (76.0, 0.8, Green)] {
                s.push(Shape::Ring(x, 27.0, 10.5, 3.5, frac, ink));
                s.push(block(x - 6.0, 46.0, 12.0, 3.0, Strong));
            }
        }
        "battery_nested" => {
            for (index, (radius, frac, ink)) in
                [(21.5, 0.8, Green), (15.5, 0.55, Accent), (9.5, 0.2, Red)]
                    .into_iter()
                    .enumerate()
            {
                #[allow(clippy::cast_precision_loss)]
                let y = 20.0 + index as f32 * 12.0;
                s.push(Shape::Ring(32.0, 32.0, radius, 4.5, frac, ink));
                s.push(Shape::Dot(66.0, y, 2.5, ink));
                s.push(block(72.0, y - 1.5, 14.0, 3.0, Strong));
            }
        }
        "battery_columns" => {
            for (x, frac, ink) in [
                (11.0, 0.2, Red),
                (32.0, 0.55, Green),
                (53.0, 0.75, Green),
                (74.0, 1.0, Green),
            ] {
                let fill = 38.0 * frac;
                s.push(block(x + 3.0, 7.0, 5.0, 2.0, Track));
                s.push(block(x, 10.0, 11.0, 38.0, Track));
                s.push(block(x, 48.0 - fill, 11.0, fill, ink));
                s.push(block(x + 1.0, 53.0, 9.0, 3.0, Soft));
            }
        }
        "battery_value" => {
            s.push(digits(8.0, 8.0, "76%", 30.0, 600));
            for x in [10.0, 40.0] {
                s.push(Shape::Dot(x + 2.5, 52.5, 2.5, Soft));
                s.push(block(x + 8.0, 51.0, 14.0, 3.0, Soft));
            }
        }
        // ---- 媒體 ----
        "player" | "player_volume" => {
            s.push(block(10.0, 9.0, 17.0, 17.0, Track));
            s.push(Shape::Icon("music", 13.5, 12.5, 10.0, Accent));
            s.push(block(33.0, 11.0, 32.0, 4.0, Strong));
            s.push(block(33.0, 19.0, 22.0, 3.0, Soft));
            if name == "player" {
                meter(&mut s, 10.0, 34.0, 76.0, 3.0, 0.4, Accent);
            } else {
                s.push(Shape::Icon("speaker", 9.0, 30.0, 11.0, Soft));
                meter(&mut s, 24.0, 34.0, 62.0, 3.0, 0.6, Accent);
                s.push(Shape::Dot(61.0, 35.5, 4.0, Strong));
            }
            transport(&mut s, 48.0, 49.5);
        }
        "vinyl" => {
            s.push(Shape::Dot(34.0, 28.0, 22.0, Ink::Vinyl));
            for radius in [20.5, 16.5, 13.0] {
                s.push(Shape::Ring(34.0, 28.0, radius, 0.8, 1.0, Ink::VinylSheen));
            }
            s.push(Shape::Dot(34.0, 28.0, 10.0, Accent));
            s.push(Shape::Dot(34.0, 28.0, 1.5, Ink::Vinyl));
            s.push(block(64.0, 18.0, 22.0, 4.0, Strong));
            s.push(block(64.0, 27.0, 15.0, 3.0, Soft));
            meter(&mut s, 64.0, 37.0, 22.0, 3.0, 0.4, Accent);
        }
        "lyrics" => {
            s.push(block(14.0, 8.0, 40.0, 3.0, Track));
            s.push(block(14.0, 17.0, 50.0, 3.0, Soft));
            s.push(block(14.0, 26.0, 66.0, 5.0, Accent));
            s.push(block(14.0, 37.0, 46.0, 3.0, Soft));
            s.push(block(14.0, 46.0, 56.0, 3.0, Track));
        }
        "spectrum" => {
            for (x, h) in [
                (13.0, 16.0),
                (21.0, 30.0),
                (29.0, 38.0),
                (37.0, 24.0),
                (45.0, 34.0),
                (53.0, 18.0),
                (61.0, 26.0),
                (69.0, 12.0),
                (77.0, 17.0),
            ] {
                s.push(block(x, 47.0 - h, 5.0, h, Accent));
            }
        }
        "link_quality" => {
            s.push(block(12.0, 10.0, 20.0, 9.0, Strong));
            s.push(block(35.0, 15.0, 9.0, 4.0, Soft));
            s.push(block(66.0, 12.0, 18.0, 5.0, Accent));
            trend(&mut s, 12.0, 27.0, 70.0, 18.0, Soft);
        }
        "player_cover" => {
            s.push(block(8.0, 9.0, 38.0, 46.0, Track));
            s.push(Shape::Icon("music", 17.0, 22.0, 20.0, Accent));
            s.push(block(53.0, 14.0, 32.0, 4.0, Strong));
            s.push(block(53.0, 23.0, 22.0, 3.0, Soft));
            transport(&mut s, 69.0, 46.0);
        }
        // ---- 天氣 ----
        "weather_forecast" => {
            s.push(digits(9.0, 9.0, "26°", 20.0, 400));
            s.push(Shape::Icon("cloud_sun", 9.0, 40.0, 14.0, Strong));
            for (y, icon) in [(7.0, "sun"), (20.5, "rain"), (34.0, "cloud"), (47.5, "sun")] {
                s.push(Shape::Icon(icon, 50.0, y, 10.0, Strong));
                s.push(block(66.0, y + 3.5, 8.0, 3.0, Soft));
                s.push(block(78.0, y + 3.5, 8.0, 3.0, Strong));
            }
        }
        "weather_now" => {
            s.push(digits(9.0, 11.0, "26°", 28.0, 400));
            s.push(Shape::Icon("cloud_sun", 58.0, 17.0, 27.0, Strong));
            s.push(block(10.0, 52.0, 20.0, 3.0, Soft));
        }
        "weather_details" => {
            s.push(digits(9.0, 9.0, "26°", 20.0, 400));
            s.push(Shape::Icon("cloud_sun", 9.0, 40.0, 14.0, Strong));
            for y in [13.0, 30.5, 48.0] {
                pair_row(&mut s, 50.0, y, 14.0, 86.0, 11.0);
            }
            for y in [23.0, 40.5] {
                s.push(block(50.0, y, 36.0, 0.8, Track));
            }
        }
        "moon_disc" => {
            s.push(Shape::Dot(48.0, 32.0, 22.0, Track));
            let edge = |i: u8, wide: f32| {
                let angle = (f32::from(i) / 24.0 - 0.5) * std::f32::consts::PI;
                (48.0 + 22.0 * wide * angle.cos(), 32.0 + 22.0 * angle.sin())
            };
            // 亮面由直線填滿：盈凸月
            for i in 1..24 {
                s.push(Shape::Line(
                    vec![edge(i, -0.35), edge(i, 0.94)],
                    3.0,
                    Strong,
                ));
            }
        }
        "sun_curve" => {
            let curve = |i: u8| {
                let at = f32::from(i) / 32.0;
                let height = -(at * std::f32::consts::TAU).cos();
                (10.0 + 76.0 * at, 37.0 - 18.0 * height)
            };
            s.push(block(8.0, 40.0, 80.0, 1.0, Soft));
            s.push(Shape::Line((0..=32).map(curve).collect(), 1.8, Soft));
            let sun = curve(19);
            s.push(Shape::Dot(sun.0, sun.1, 5.0, Accent));
        }
        // ---- 股市 ----
        "quotes_list" => {
            s.push(block(10.0, 10.0, 16.0, 3.0, Strong));
            s.push(digits(9.0, 14.0, "2110", 13.0, 500));
            trend(&mut s, 10.0, 37.0, 28.0, 15.0, Green);
            for (y, ink) in [(12.0, Red), (29.0, Green), (46.0, Red)] {
                pair_row(&mut s, 52.0, y, 14.0, 86.0, 12.0);
                s.push(block(76.0, y + 6.0, 10.0, 3.0, ink));
            }
        }
        "quote_chart" => {
            s.push(block(10.0, 10.0, 16.0, 3.0, Strong));
            s.push(digits(9.0, 15.0, "2110", 14.0, 500));
            s.push(block(10.0, 36.0, 18.0, 3.0, Green));
            s.push(block(10.0, 51.0, 24.0, 3.0, Soft));
            trend(&mut s, 50.0, 12.0, 35.0, 40.0, Green);
        }
        "up_red" | "up_green" => {
            let (up, down) = if name == "up_red" {
                (Red, Green)
            } else {
                (Green, Red)
            };
            // 紅綠之外還有箭頭方向：看不出顏色也能分辨哪個是漲
            for (x, text, ink) in [(8.0, "▲", up), (50.0, "▼", down)] {
                s.push(Shape::Text {
                    rect: (x, 14.0, 38.0, 24.0),
                    text,
                    size: 19.0,
                    weight: 400,
                    center: true,
                    ink,
                });
                s.push(block(x + 9.0, 44.0, 20.0, 4.0, ink));
            }
        }
        // ---- 待辦 ----
        // 空心圓為未完成，實心圓為已完成；「焦點」只列未完成的
        "todo_list" => {
            for (y, w, done) in [(14.0, 52.0, false), (32.0, 40.0, false), (50.0, 46.0, true)] {
                todo_row(&mut s, 17.0, y, w, done);
            }
        }
        "todo_grid" => {
            for (x, y, w, done) in [
                (14.0, 14.0, 20.0, false),
                (14.0, 32.0, 16.0, false),
                (14.0, 50.0, 20.0, false),
                (56.0, 14.0, 16.0, false),
                (56.0, 32.0, 20.0, true),
                (56.0, 50.0, 14.0, true),
            ] {
                todo_row(&mut s, x, y, w, done);
            }
        }
        "todo_focus" => {
            // 左側是待完成的數量，右側是較大的未完成項目
            s.push(Shape::Text {
                rect: (12.0, 14.0, 20.0, 30.0),
                text: "2",
                size: 23.0,
                weight: 500,
                center: false,
                ink: Accent,
            });
            s.push(block(12.0, 45.0, 14.0, 3.0, Soft));
            for (y, w) in [(21.0, 32.0), (43.0, 24.0)] {
                s.push(Shape::Ring(41.0, y, 5.0, 1.8, 1.0, Soft));
                s.push(block(52.0, y - 2.5, w, 5.0, Strong));
            }
        }
        // ---- 資料夾 ----
        "launcher_folder" => {
            s.push(block(16.0, 6.0, 26.0, 4.0, Strong));
            s.push(block(14.0, 14.0, 68.0, 44.0, Track));
            for (x, ink) in [(21.0, Accent), (40.0, Green), (59.0, Soft)] {
                s.push(block(x, 20.0, 14.0, 12.0, ink));
                s.push(block(x, 36.0, 14.0, 12.0, Soft));
            }
            s.push(block(40.0, 52.0, 16.0, 2.5, Strong));
        }
        "launcher_posters" => {
            for (x, ink) in [(10.0, Accent), (37.0, Track), (64.0, Green)] {
                s.push(block(x, 14.0, 22.0, 33.0, ink));
                s.push(block(x + 3.0, 52.0, 16.0, 3.0, Soft));
            }
        }
        // ---- 便條紙 ----
        "sticky_yellow" => sticky_note(&mut s, Ink::Paper(PanelTone::Yellow)),
        "sticky_pink" => sticky_note(&mut s, Ink::Paper(PanelTone::Pink)),
        "sticky_green" => sticky_note(&mut s, Ink::Paper(PanelTone::Green)),
        "sticky_blue" => sticky_note(&mut s, Ink::Paper(PanelTone::Blue)),
        // ---- 相簿 ----
        "album_collage" => {
            photo_frame(&mut s, 8.0, 8.0, 48.0, 48.0);
            s.push(block(58.0, 8.0, 30.0, 23.0, Accent));
            s.push(block(58.0, 33.0, 30.0, 23.0, Green));
        }
        "album_single" => photo_frame(&mut s, 8.0, 8.0, 80.0, 48.0),
        "album_fade" => {
            // 兩張疊在一起，前面那張半透明
            s.push(block(10.0, 10.0, 48.0, 36.0, Track));
            s.push(block(24.0, 14.0, 48.0, 36.0, Track));
            photo_frame(&mut s, 38.0, 18.0, 48.0, 36.0);
        }
        "album_slide" => {
            s.push(block(6.0, 14.0, 22.0, 36.0, Track));
            photo_frame(&mut s, 32.0, 14.0, 48.0, 36.0);
            s.push(Shape::Line(
                vec![(84.0, 26.0), (89.0, 32.0), (84.0, 38.0)],
                2.0,
                Strong,
            ));
        }
        "album_zoom" => {
            // 四個角往內收的括號：從略大縮回原尺寸
            photo_frame(&mut s, 24.0, 16.0, 48.0, 32.0);
            for (x, y, dx, dy) in [
                (10.0, 6.0, 1.0, 1.0),
                (86.0, 6.0, -1.0, 1.0),
                (10.0, 58.0, 1.0, -1.0),
                (86.0, 58.0, -1.0, -1.0),
            ] {
                s.push(Shape::Line(
                    vec![(x + 9.0 * dx, y), (x, y), (x, y + 9.0 * dy)],
                    2.0,
                    Strong,
                ));
            }
        }
        "album_none" => {
            photo_frame(&mut s, 8.0, 14.0, 36.0, 36.0);
            s.push(block(52.0, 14.0, 36.0, 36.0, Track));
        }
        // ---- 家庭 ----
        "home_overview" => {
            // 四格裝置，兩格開著
            for (x, y, icon, on) in [
                (10.0, 8.0, "light", true),
                (50.0, 8.0, "fan", false),
                (10.0, 34.0, "plug", false),
                (50.0, 34.0, "purifier", true),
            ] {
                s.push(block(x, y, 36.0, 22.0, Track));
                let ink = if on { Accent } else { Soft };
                s.push(Shape::Icon(icon, x + 4.0, y + 5.0, 12.0, ink));
                s.push(block(
                    x + 20.0,
                    y + 9.0,
                    12.0,
                    4.0,
                    if on { Strong } else { Soft },
                ));
            }
        }
        "home_device" => {
            // 一盞燈與它的滑桿
            s.push(Shape::Icon("light", 10.0, 8.0, 18.0, Accent));
            s.push(block(34.0, 11.0, 26.0, 4.0, Strong));
            s.push(block(34.0, 20.0, 18.0, 3.0, Soft));
            for (y, w) in [(37.0, 48.0), (51.0, 30.0)] {
                s.push(block(10.0, y, 76.0, 6.0, Track));
                s.push(block(10.0, y, w, 6.0, Accent));
            }
        }
        "home_scenes" => {
            for (x, icon) in [(9.0, "night"), (36.0, "day"), (63.0, "film")] {
                s.push(block(x, 14.0, 24.0, 36.0, Track));
                s.push(Shape::Icon(icon, x + 5.0, 19.0, 14.0, Accent));
                s.push(block(x + 5.0, 40.0, 14.0, 4.0, Strong));
            }
        }
        // ---- 番茄鐘 ----
        "timer_ring" => {
            s.push(Shape::Ring(31.0, 32.0, 19.0, 5.0, 0.7, Accent));
            s.push(centered(31.0, 32.0, "25", 14.0, 500));
            s.push(block(60.0, 18.0, 16.0, 4.0, Strong));
            s.push(block(60.0, 39.0, 26.0, 9.0, Accent));
        }
        "timer_value" => {
            s.push(block(10.0, 10.0, 14.0, 3.0, Soft));
            s.push(digits(9.0, 18.0, "25:00", 18.0, 500));
            s.push(block(65.0, 25.0, 21.0, 9.0, Accent));
            meter(&mut s, 10.0, 51.0, 76.0, 4.0, 0.7, Accent);
        }
        _ => return None,
    }
    Some(s)
}

/// 指針時鐘；`ticks` 時加上刻度。
fn dial(s: &mut Vec<Shape>, cx: f32, cy: f32, r: f32, ticks: bool) {
    s.push(Shape::Ring(cx, cy, r, 1.2, 0.0, Ink::Track));
    if ticks {
        for i in 0..12_u8 {
            let (sin, cos) = (f32::from(i) * std::f32::consts::TAU / 12.0).sin_cos();
            let (outer, inner) = (r - 2.0, r - 5.0);
            s.push(Shape::Line(
                vec![
                    (cx + sin * outer, cy - cos * outer),
                    (cx + sin * inner, cy - cos * inner),
                ],
                1.0,
                Ink::Soft,
            ));
        }
    }
    // 10:09：左右對稱，縮小後最容易認出是時鐘
    s.push(Shape::Line(
        vec![(cx, cy), (cx - r * 0.45, cy - r * 0.27)],
        2.4,
        Ink::Strong,
    ));
    s.push(Shape::Line(
        vec![(cx, cy), (cx + r * 0.6, cy - r * 0.42)],
        2.0,
        Ink::Strong,
    ));
    s.push(Shape::Line(
        vec![(cx, cy), (cx + r * 0.2, cy + r * 0.7)],
        1.0,
        Ink::Red,
    ));
}

/// 播放控制：上一首、播放鍵、下一首。
fn transport(s: &mut Vec<Shape>, cx: f32, cy: f32) {
    s.push(Shape::Icon("prev", cx - 19.0, cy - 4.0, 8.0, Ink::Strong));
    s.push(block(cx - 8.0, cy - 4.5, 16.0, 9.0, Ink::Accent));
    s.push(Shape::Icon("next", cx + 11.0, cy - 4.0, 8.0, Ink::Strong));
}

/// 繪製示意圖所需的裝置資源。
pub(crate) struct ArtPen<'a> {
    pub ctx: &'a ID2D1DeviceContext,
    pub gpu: &'a SharedGpuDevice,
    /// 圓端點筆畫樣式
    pub stroke: Option<&'a ID2D1StrokeStyle>,
}

/// 示意圖中的一段文字（由呼叫端以介面字型繪製）。
pub(crate) struct ArtText {
    pub rect: D2D_RECT_F,
    pub text: &'static str,
    pub size: f32,
    pub weight: u16,
    pub center: bool,
    pub color: ColorRgba,
}

impl ArtPen<'_> {
    fn brush(&self, color: ColorRgba) -> Result<ID2D1SolidColorBrush, RenderError> {
        // SAFETY: `ctx` 為有效的 Direct2D 裝置內容。
        unsafe {
            self.ctx
                .CreateSolidColorBrush(&to_d2d(color), None)
                .map_err(|e| classify_dx_error("CreateSolidColorBrush(option_art)", &e))
        }
    }

    /// 以 `origin` 為左上角畫出整張圖；文字交給 `draw_text`。
    ///
    /// # Errors
    /// 建立 Direct2D 資源失敗時回傳 [`RenderError`]。
    ///
    /// # Safety
    /// 呼叫端須確保 `ctx` 處於有效的 `BeginDraw`/`EndDraw` 期間。
    pub(crate) unsafe fn paint(
        &self,
        shapes: &[Shape],
        origin: (f32, f32),
        colors: &ArtColors,
        mut draw_text: impl FnMut(&ArtText) -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        let (ox, oy) = origin;
        for shape in shapes {
            // SAFETY: 呼叫端確保位於有效繪製階段；所有資源屬於同一裝置。
            unsafe {
                match shape {
                    Shape::Block(x, y, w, h, ink) => {
                        let radius = (h * 0.5).min(4.0);
                        let rr = D2D1_ROUNDED_RECT {
                            rect: rect_at(ox + x, oy + y, *w, *h),
                            radiusX: radius,
                            radiusY: radius,
                        };
                        let brush = self.brush(colors.ink(*ink))?;
                        self.ctx.FillRoundedRectangle(&raw const rr, &brush);
                    }
                    Shape::Dot(x, y, r, ink) => {
                        let ellipse = circle(ox + x, oy + y, *r);
                        let brush = self.brush(colors.ink(*ink))?;
                        self.ctx.FillEllipse(&raw const ellipse, &brush);
                    }
                    Shape::Ring(x, y, r, w, frac, ink) => {
                        let ellipse = circle(ox + x, oy + y, *r);
                        let track = self.brush(colors.track)?;
                        self.ctx.DrawEllipse(&raw const ellipse, &track, *w, None);
                        if *frac > 0.0 {
                            let points = arc_points(ox + x, oy + y, *r, *frac);
                            self.polyline(&points, *w, colors.ink(*ink))?;
                        }
                    }
                    Shape::Line(points, w, ink) => {
                        let points: Vec<(f32, f32)> =
                            points.iter().map(|(x, y)| (ox + x, oy + y)).collect();
                        self.polyline(&points, *w, colors.ink(*ink))?;
                    }
                    Shape::Text {
                        rect,
                        text,
                        size,
                        weight,
                        center,
                        ink,
                    } => draw_text(&ArtText {
                        rect: rect_at(ox + rect.0, oy + rect.1, rect.2, rect.3),
                        text,
                        size: *size,
                        weight: *weight,
                        center: *center,
                        color: colors.ink(*ink),
                    })?,
                    Shape::Icon(name, x, y, side, ink) => draw_vector_icon_on(
                        self.ctx,
                        self.gpu,
                        self.stroke,
                        name,
                        rect_at(ox + x, oy + y, *side, *side),
                        colors.ink(*ink),
                        colors.surface,
                    )?,
                }
            }
        }
        Ok(())
    }

    /// 以同一條路徑畫折線：半透明的顏色在接點也不會變深。
    unsafe fn polyline(
        &self,
        points: &[(f32, f32)],
        width: f32,
        color: ColorRgba,
    ) -> Result<(), RenderError> {
        let Some((first, rest)) = points.split_first() else {
            return Ok(());
        };
        let brush = self.brush(color)?;
        // SAFETY: 呼叫端確保位於有效繪製階段；路徑在關閉後才繪製。
        unsafe {
            let path = self
                .gpu
                .d2d_factory
                .CreatePathGeometry()
                .map_err(|e| classify_dx_error("option art path", &e))?;
            let sink = path
                .Open()
                .map_err(|e| classify_dx_error("option art open", &e))?;
            sink.SetSegmentFlags(D2D1_PATH_SEGMENT_FORCE_ROUND_LINE_JOIN);
            sink.BeginFigure(Vector2::new(first.0, first.1), D2D1_FIGURE_BEGIN_HOLLOW);
            for point in rest {
                sink.AddLine(Vector2::new(point.0, point.1));
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()
                .map_err(|e| classify_dx_error("option art close", &e))?;
            self.ctx.DrawGeometry(&path, &brush, width, self.stroke);
        }
        Ok(())
    }
}

const fn to_d2d(c: ColorRgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

const fn rect_at(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

const fn circle(x: f32, y: f32, r: f32) -> D2D1_ELLIPSE {
    D2D1_ELLIPSE {
        point: Vector2 { X: x, Y: y },
        radiusX: r,
        radiusY: r,
    }
}

/// 從 12 點鐘方向順時針 `frac` 圈的弧上各點。
fn arc_points(cx: f32, cy: f32, r: f32, frac: f32) -> Vec<(f32, f32)> {
    const STEPS: u8 = 40;
    (0..=STEPS)
        .map(|i| {
            let angle =
                std::f32::consts::TAU * frac.clamp(0.0, 1.0) * f32::from(i) / f32::from(STEPS);
            (cx + angle.sin() * r, cy - angle.cos() * r)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::is_supported_icon;

    /// 本模組提供的全部示意圖（與 `docs/SDK_GUIDE.md` 的清單相同）。
    const NAMES: &[&str] = &[
        "date_agenda",
        "month_grid",
        "date_lunar",
        "clock_split",
        "clock_world",
        "clock_large",
        "clock_lunar",
        "dial_details",
        "dial",
        "digits",
        "dial_ticks",
        "dial_square",
        "dial_simple",
        "clock_big",
        "dials_world",
        "date_vertical",
        "dots_year",
        "countdown_bar",
        "countdown_ring",
        "countdown_precise",
        "progress_bars",
        "rings_four",
        "rings_three",
        "bars_three",
        "values_trend",
        "value_trend",
        "ring_details",
        "bar_grid",
        "value_bar",
        "top_list",
        "list_bars",
        "lines_two",
        "ring_lines",
        "ring_bars",
        "value_bars",
        "rings_two",
        "lines_split",
        "values_two",
        "battery_bars",
        "battery_rings",
        "battery_nested",
        "battery_columns",
        "battery_value",
        "player",
        "player_volume",
        "player_cover",
        "vinyl",
        "lyrics",
        "spectrum",
        "link_quality",
        "weather_forecast",
        "weather_now",
        "weather_details",
        "moon_disc",
        "sun_curve",
        "quotes_list",
        "quote_chart",
        "up_red",
        "up_green",
        "album_collage",
        "album_single",
        "album_fade",
        "album_slide",
        "album_zoom",
        "album_none",
        "home_overview",
        "home_device",
        "home_scenes",
        "todo_list",
        "todo_grid",
        "todo_focus",
        "launcher_folder",
        "launcher_posters",
        "sticky_yellow",
        "sticky_pink",
        "sticky_green",
        "sticky_blue",
        "timer_ring",
        "timer_value",
    ];

    #[test]
    fn every_picture_stays_inside_the_canvas_and_uses_known_icons() {
        for name in NAMES {
            let shapes = art(name).expect(name);
            assert!(!shapes.is_empty(), "{name}");
            for shape in &shapes {
                let (l, t, r, b) = shape.bounds();
                assert!(
                    l >= 0.0 && t >= 0.0 && r <= ART_W + 0.01 && b <= ART_H + 0.01,
                    "{name}: {shape:?} leaves the canvas ({l}, {t}, {r}, {b})"
                );
                if let Shape::Icon(icon, ..) = shape {
                    assert!(is_supported_icon(icon), "{name}: unknown icon {icon}");
                }
            }
        }
    }

    #[test]
    fn pictures_are_all_different() {
        for (i, a) in NAMES.iter().enumerate() {
            for b in &NAMES[i + 1..] {
                assert_ne!(art(a), art(b), "{a} and {b} look the same");
            }
        }
    }

    #[test]
    fn unknown_names_fall_back_to_text() {
        assert_eq!(picture("no_such_picture"), None);
        assert_eq!(picture(""), None);
        assert_eq!(picture("icon:no_such_icon"), None);
        assert!(ICONS.iter().all(|icon| is_supported_icon(icon)));
        assert!(picture("icon:progress").is_some_and(|p| p.compact));
        assert!(picture("month_grid").is_some_and(|p| !p.compact));
    }

    #[test]
    fn sdk_guide_lists_every_picture() {
        let guide = include_str!("../../../docs/SDK_GUIDE.md");
        let icons = ICONS.iter().map(|icon| format!("icon:{icon}"));
        for name in NAMES.iter().map(ToString::to_string).chain(icons) {
            assert!(
                guide.contains(&format!("`{name}`")),
                "SDK_GUIDE.md does not list {name}"
            );
        }
    }
}
