//! 帳號服務的圖示：AI 服務（清單見 [`deskkit_common::ai_providers`]，另有 Gemini），以及行事曆與待辦的
//! Google、Microsoft 與 iCloud。
//!
//! 本檔是自行繪製的向量近似圖形；[`brands`] 由外部的向量圖轉成（來源見
//! `docs/THIRD_PARTY_ASSETS.md`）。14–20 DIP 時以輪廓與配色辨識。
//! 品牌本身是多色或有固定色的圖示使用自己的顏色；標誌是黑白的（`OpenAI`、Grok、GitHub Copilot、
//! Kilo Code）沿用呼叫端的文字色。不得改色的標誌見 [`fixed_shapes`]；要先取得同意才能使用的標誌不收錄，
//! 用字母標誌（[`letter_mark`]）。名稱加上 `-mono`（例：`claude-mono`）是沒有資料時的單色版；
//! 高對比模式一律以呼叫端的系統色單色繪製。

#![allow(unsafe_code)]

#[allow(clippy::approx_constant)] // 座標剛好接近常數
#[path = "icons_brands.rs"]
mod brands;

use deskkit_common::ColorRgba;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_QUADRATIC_BEZIER_SEGMENT, ID2D1Brush, ID2D1PathGeometry,
};
use windows::core::Interface;
use windows_numerics::Vector2;

use crate::RenderError;
use crate::device::classify_dx_error;
use crate::icons::IconSurface;
use crate::icons_actions::IconPen;
use crate::painter::linear_gradient_brush;

const RED: ColorRgba = ColorRgba::new(0.918, 0.263, 0.208, 1.0);
const YELLOW: ColorRgba = ColorRgba::new(0.984, 0.737, 0.020, 1.0);
const GREEN: ColorRgba = ColorRgba::new(0.204, 0.659, 0.325, 1.0);
const BLUE: ColorRgba = ColorRgba::new(0.259, 0.522, 0.957, 1.0);
/// Claude 的陶土色。
const CLAY: ColorRgba = ColorRgba::new(0.851, 0.467, 0.341, 1.0);

/// 本模組支援的服務圖示名稱。
#[must_use]
pub(crate) fn is_service_icon(name: &str) -> bool {
    matches!(
        name.strip_suffix("-mono").unwrap_or(name),
        "claude" | "openai" | "gemini" | "antigravity"
    ) || shapes_of(name.strip_suffix("-mono").unwrap_or(name), false).is_some()
        || letter_mark(name.strip_suffix("-mono").unwrap_or(name)).is_some()
}

/// 繪製服務圖示；名稱不屬於本模組時回傳 `false`。
pub(crate) unsafe fn draw_service_icon(
    pen: &IconPen<'_>,
    name: &str,
    color: ColorRgba,
    surface: IconSurface,
) -> Result<bool, RenderError> {
    let base = name.strip_suffix("-mono").unwrap_or(name);
    if !surface.high_contrast
        && let Some(shapes) = fixed_shapes(base, base != name)
    {
        // 不透明，而且不用呼叫端的顏色；字母標誌（不是標誌）仍跟著文字色
        let opaque = ColorRgba { a: 1.0, ..color };
        // SAFETY: 呼叫端位於有效 Direct2D 繪製階段。
        unsafe { draw_shapes(pen, &shapes, opaque, surface)? };
        return Ok(true);
    }
    let (name, surface) = match name.strip_suffix("-mono") {
        // 單色與高對比是同一種畫法
        Some(base) => (
            base,
            IconSurface {
                high_contrast: true,
                ..surface
            },
        ),
        None => (name, surface),
    };
    // SAFETY: 呼叫端位於有效 Direct2D 繪製階段。
    unsafe {
        match name {
            "claude" => draw_claude(pen, color, surface)?,
            "openai" => draw_openai(pen)?,
            "gemini" => draw_gemini(pen, color, surface)?,
            "antigravity" => draw_antigravity(pen, color, surface)?,
            _ => match shapes_of(name, surface.high_contrast) {
                Some(shapes) => draw_shapes(pen, shapes, color, surface)?,
                None => match letter_mark(name) {
                    Some((steps, tile)) => {
                        let shapes = letter_shapes(steps, tile, surface.high_contrast);
                        draw_shapes(pen, &shapes, color, surface)?;
                    }
                    None => return Ok(false),
                },
            },
        }
    }
    Ok(true)
}

/// 路徑的一步；座標以 24×24 的格子表示。
#[derive(Debug, Clone, Copy)]
enum Step {
    /// 開始一段新的輪廓
    M(f32, f32),
    L(f32, f32),
    /// 三次貝茲曲線：兩個控制點與終點
    C(f32, f32, f32, f32, f32, f32),
    /// 封閉輪廓
    Z,
}

/// 圖形的顏色。
#[derive(Debug, Clone, Copy)]
enum Tint {
    /// 呼叫端的文字色（黑白的標誌）
    Ink,
    /// 品牌固定色
    Solid(ColorRgba),
    /// 標誌分別提供深色與淺色背景的顏色
    Paired {
        on_dark: ColorRgba,
        on_light: ColorRgba,
    },
    /// 由左到右的雙色漸層
    Across(ColorRgba, ColorRgba),
}

/// 圖示的一個圖形。
#[derive(Debug, Clone, Copy)]
struct Shape {
    tint: Tint,
    /// 線寬（格）；0 為填滿（重疊的輪廓互相挖空）
    width: f32,
    steps: &'static [Step],
}

const fn rgb(r: u8, g: u8, b: u8) -> ColorRgba {
    ColorRgba::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)
}

const fn fill(tint: Tint, steps: &'static [Step]) -> Shape {
    Shape {
        tint,
        width: 0.0,
        steps,
    }
}

const fn stroke(tint: Tint, width: f32, steps: &'static [Step]) -> Shape {
    Shape { tint, width, steps }
}

/// 以圖形資料描述的圖示；`mono` 為單色版（色塊互相重疊的標誌另外畫線稿）。
fn shapes_of(name: &str, mono: bool) -> Option<&'static [Shape]> {
    Some(match name {
        "openrouter" => OPENROUTER,
        "grok" => GROK,
        "copilot" => COPILOT,
        "opencode" if mono => OPENCODE_MONO,
        "opencode" => OPENCODE,
        "mistral" => MISTRAL,
        "huggingface" if mono => HUGGINGFACE_MONO,
        "huggingface" => HUGGINGFACE,
        "kilo" => KILO,
        "poe" => POE,
        "google" => GOOGLE,
        "microsoft" => MICROSOFT,
        "icloud" => ICLOUD,
        "elevenlabs" => brands::ELEVENLABS,
        "venice" => brands::VENICE,
        "manus" => brands::MANUS,
        "factory" => brands::FACTORY,
        "tavily" => brands::TAVILY,
        "meshy" => brands::MESHY,
        "tripo" => brands::TRIPO,
        "parallel" => brands::PARALLEL,
        "soniox" => brands::SONIOX,
        "trustedrouter" => brands::TRUSTEDROUTER,
        _ => return None,
    })
}

use Step::{C, L, M, Z};

/// 不使用自己標誌的服務：圓角色塊加上名稱的第一個字母（自行繪製，不模仿任何商標）。
///
/// 標誌要先取得同意、品牌規範不允許，或找不到來源時都用它；底色是中性色，不是品牌色。
/// 同一個字母的服務底色不同。
fn letter_mark(name: &str) -> Option<(&'static [Step], ColorRgba)> {
    Some(match name {
        "muse" => (LETTER_M, rgb(0x0a, 0x66, 0xc2)),
        "moonshot" => (LETTER_M, rgb(0x5f, 0x6b, 0x7a)),
        "moonshotcn" => (LETTER_M, rgb(0x8a, 0x6f, 0x4e)),
        "mimo" => (LETTER_M, rgb(0x3f, 0x8a, 0x5f)),
        "mimosg" => (LETTER_M, rgb(0x2b, 0x8c, 0x99)),
        "minimax" => (LETTER_M, rgb(0x7a, 0x5b, 0xb0)),
        "morse" => (LETTER_M, rgb(0xad, 0x52, 0x74)),
        "synthetic" => (LETTER_S, rgb(0x5a, 0x6b, 0x2e)),
        "sofya" => (LETTER_S, rgb(0xa6, 0x5a, 0x9a)),
        "stepfun" => (LETTER_S, rgb(0x2f, 0x85, 0x83)),
        "siliconflow" => (LETTER_S, rgb(0xb0, 0x64, 0x3c)),
        "devpass" => (LETTER_D, rgb(0x2f, 0x8f, 0x5b)),
        "deepseek" => (LETTER_D, rgb(0x7a, 0x62, 0x99)),
        "doubao" => (LETTER_D, rgb(0xa8, 0x70, 0x3a)),
        "zai" => (LETTER_Z, rgb(0x4a, 0x7f, 0xa8)),
        "zhipu" => (LETTER_Z, rgb(0x8f, 0x6a, 0x3c)),
        "kimi" => (LETTER_K, rgb(0x54, 0x79, 0x8c)),
        "ollama" => (LETTER_O, rgb(0x76, 0x76, 0x7c)),
        "fal" => (LETTER_F, rgb(0x5b, 0x72, 0xa0)),
        "tavily" => (LETTER_T, rgb(0x6b, 0x7f, 0x52)),
        "vercel" => (LETTER_V, rgb(0x44, 0x44, 0x4a)),
        "linkup" => (LETTER_L, rgb(0x2c, 0x7b, 0xb8)),
        "neuralwatt" => (LETTER_N, rgb(0x5e, 0x9a, 0x2b)),
        "hyper" => (LETTER_H, rgb(0xb1, 0x4a, 0xa8)),
        "aiand" => (LETTER_A, rgb(0x3b, 0x73, 0xc8)),
        "xkiro" => (LETTER_X, rgb(0x6b, 0x57, 0xb8)),
        _ => return None,
    })
}

/// 可以使用但不能改色的標誌：不跟著文字色，也不變淡。單色版改用品牌自己的黑白版本，
/// 沒有的用字母標誌。Windows 高對比仍然一律使用系統色。
fn fixed_shapes(name: &str, mono: bool) -> Option<Vec<Shape>> {
    let recoloured = |shapes: &[Shape]| {
        let tint = BLACK_WHITE;
        shapes.iter().map(|s| Shape { tint, ..*s }).collect()
    };
    Some(match (name, mono) {
        ("mistral", true) => recoloured(MISTRAL),
        ("opencode", true) => OPENCODE_MONO.to_vec(),
        ("tavily", true) => {
            let (steps, tile) = letter_mark(name)?;
            letter_shapes(steps, tile, true).to_vec()
        }
        (
            "mistral" | "opencode" | "tavily" | "venice" | "manus" | "openrouter" | "elevenlabs"
            | "parallel",
            _,
        ) => shapes_of(name, false)?.to_vec(),
        _ => return None,
    })
}

/// 品牌提供的單色版本：深色底用白色，淺色底用黑色。
const BLACK_WHITE: Tint = Tint::Paired {
    on_dark: rgb(255, 255, 255),
    on_light: rgb(0, 0, 0),
};

/// 字母標誌的底：圓角方塊。
const TILE: &[Step] = &[
    M(6.4, 1.4),
    L(17.6, 1.4),
    C(20.8, 1.4, 22.6, 3.2, 22.6, 6.4),
    L(22.6, 17.6),
    C(22.6, 20.8, 20.8, 22.6, 17.6, 22.6),
    L(6.4, 22.6),
    C(3.2, 22.6, 1.4, 20.8, 1.4, 17.6),
    L(1.4, 6.4),
    C(1.4, 3.2, 3.2, 1.4, 6.4, 1.4),
    Z,
];

const LETTER_A: &[Step] = &[
    M(7.4, 17.0),
    L(12.0, 7.0),
    L(16.6, 17.0),
    M(9.2, 13.6),
    L(14.8, 13.6),
];
const LETTER_D: &[Step] = &[
    M(8.6, 7.0),
    L(8.6, 17.0),
    L(11.4, 17.0),
    C(15.0, 17.0, 16.6, 15.0, 16.6, 12.0),
    C(16.6, 9.0, 15.0, 7.0, 11.4, 7.0),
    Z,
];
const LETTER_H: &[Step] = &[
    M(8.2, 7.0),
    L(8.2, 17.0),
    M(15.8, 7.0),
    L(15.8, 17.0),
    M(8.2, 12.0),
    L(15.8, 12.0),
];
const LETTER_F: &[Step] = &[
    M(9.0, 17.0),
    L(9.0, 7.0),
    L(15.8, 7.0),
    M(9.0, 12.0),
    L(14.6, 12.0),
];
const LETTER_K: &[Step] = &[
    M(8.6, 7.0),
    L(8.6, 17.0),
    M(15.8, 7.0),
    L(8.6, 13.0),
    M(11.2, 10.8),
    L(16.2, 17.0),
];
const LETTER_O: &[Step] = &[
    M(12.0, 6.8),
    C(15.0, 6.8, 17.0, 9.0, 17.0, 12.0),
    C(17.0, 15.0, 15.0, 17.2, 12.0, 17.2),
    C(9.0, 17.2, 7.0, 15.0, 7.0, 12.0),
    C(7.0, 9.0, 9.0, 6.8, 12.0, 6.8),
    Z,
];
const LETTER_T: &[Step] = &[M(7.4, 7.0), L(16.6, 7.0), M(12.0, 7.0), L(12.0, 17.0)];
const LETTER_Z: &[Step] = &[M(8.0, 7.0), L(16.0, 7.0), L(8.0, 17.0), L(16.0, 17.0)];
const LETTER_L: &[Step] = &[M(9.4, 7.0), L(9.4, 17.0), L(15.6, 17.0)];
const LETTER_M: &[Step] = &[
    M(7.2, 17.0),
    L(7.2, 7.2),
    L(12.0, 13.6),
    L(16.8, 7.2),
    L(16.8, 17.0),
];
const LETTER_N: &[Step] = &[M(8.2, 17.0), L(8.2, 7.0), L(15.8, 17.0), L(15.8, 7.0)];
const LETTER_S: &[Step] = &[
    M(15.6, 8.6),
    C(14.8, 7.4, 13.6, 6.8, 12.0, 6.8),
    C(10.0, 6.8, 8.6, 7.8, 8.6, 9.4),
    C(8.6, 11.0, 9.8, 11.6, 12.0, 12.0),
    C(14.4, 12.4, 15.6, 13.2, 15.6, 14.7),
    C(15.6, 16.3, 14.0, 17.2, 12.0, 17.2),
    C(10.2, 17.2, 8.9, 16.6, 8.2, 15.3),
];
const LETTER_V: &[Step] = &[M(7.4, 7.0), L(12.0, 17.0), L(16.6, 7.0)];
const LETTER_X: &[Step] = &[M(8.0, 7.0), L(16.0, 17.0), M(16.0, 7.0), L(8.0, 17.0)];

/// 畫字母標誌；單色與高對比時改為線框。
fn letter_shapes(steps: &'static [Step], tile: ColorRgba, mono: bool) -> [Shape; 2] {
    if mono {
        [stroke(Tint::Ink, 1.7, TILE), stroke(Tint::Ink, 2.1, steps)]
    } else {
        let white = ColorRgba::new(1.0, 1.0, 1.0, 1.0);
        [
            fill(Tint::Solid(tile), TILE),
            stroke(Tint::Solid(white), 2.3, steps),
        ]
    }
}

/// 官方的 Glyph（Ink 與 Cloud 兩種顏色）。
const OPENROUTER: &[Shape] = &[fill(
    Tint::Paired {
        on_dark: rgb(0xfc, 0xfc, 0xfe),
        on_light: rgb(0x03, 0x08, 0x0a),
    },
    &[
        M(18.34, 4.00),
        C(20.97, 4.00, 23.10, 6.15, 23.10, 8.80),
        C(23.10, 11.45, 20.97, 13.60, 18.34, 13.60),
        L(23.06, 18.36),
        C(23.66, 18.96, 23.24, 20.00, 22.39, 20.00),
        L(8.83, 20.00),
        C(4.45, 20.00, 0.90, 16.42, 0.90, 12.00),
        C(0.90, 7.58, 4.45, 4.00, 8.83, 4.00),
        Z,
        M(8.83, 7.20),
        C(6.20, 7.20, 4.07, 9.35, 4.07, 12.00),
        C(4.07, 14.65, 6.20, 16.80, 8.83, 16.80),
        C(11.46, 16.80, 13.59, 14.65, 13.59, 12.00),
        C(13.59, 9.35, 11.46, 7.20, 8.83, 7.20),
        Z,
    ],
)];

/// 被斜線劃開的圓環：左上弧連到左下的尾巴，右下弧往右上收尖。
const GROK: &[Shape] = &[
    fill(
        Tint::Ink,
        &[
            M(17.6, 4.6),
            C(13.6, 1.9, 8.8, 2.6, 5.7, 5.9),
            C(3.1, 8.7, 2.6, 12.4, 3.9, 15.6),
            C(5.0, 18.4, 3.0, 20.6, 0.0, 23.8),
            L(7.9, 16.8),
            C(4.9, 13.8, 5.4, 9.8, 7.7, 7.4),
            C(9.6, 5.5, 12.4, 4.9, 14.9, 5.9),
            Z,
        ],
    ),
    fill(
        Tint::Ink,
        &[
            M(9.2, 15.4),
            L(24.0, 0.2),
            C(20.6, 4.8, 20.8, 7.4, 21.3, 10.4),
            C(22.0, 14.6, 20.6, 17.6, 18.6, 19.6),
            C(15.6, 22.5, 11.0, 23.1, 7.1, 20.5),
            L(9.9, 19.2),
            C(12.4, 20.1, 15.0, 19.7, 17.0, 17.7),
            C(18.9, 15.8, 19.4, 12.8, 18.4, 9.0),
            Z,
        ],
    ),
];

/// 戴護目鏡的頭盔：上方兩片鏡片，下方臉上兩道直眼。
const COPILOT: &[Shape] = &[
    stroke(
        Tint::Ink,
        2.2,
        &[
            M(11.2, 9.4),
            C(10.6, 11.0, 9.2, 11.6, 7.2, 11.6),
            C(5.0, 11.6, 4.2, 10.4, 4.2, 8.0),
            C(4.2, 5.2, 5.4, 4.0, 8.2, 4.0),
            C(10.8, 4.0, 11.6, 5.2, 11.4, 7.6),
            Z,
            M(12.8, 9.4),
            C(13.4, 11.0, 14.8, 11.6, 16.8, 11.6),
            C(19.0, 11.6, 19.8, 10.4, 19.8, 8.0),
            C(19.8, 5.2, 18.6, 4.0, 15.8, 4.0),
            C(13.2, 4.0, 12.4, 5.2, 12.6, 7.6),
            Z,
        ],
    ),
    stroke(
        Tint::Ink,
        2.2,
        &[
            M(4.0, 11.2),
            C(2.0, 12.0, 1.4, 13.0, 1.4, 14.4),
            C(1.4, 15.8, 1.6, 16.6, 2.6, 17.2),
            C(5.4, 19.2, 8.6, 20.4, 12.0, 20.4),
            C(15.4, 20.4, 18.6, 19.2, 21.4, 17.2),
            C(22.4, 16.6, 22.6, 15.8, 22.6, 14.4),
            C(22.6, 13.0, 22.0, 12.0, 20.0, 11.2),
        ],
    ),
    stroke(
        Tint::Ink,
        2.2,
        &[M(9.3, 14.6), L(9.3, 16.4), M(14.7, 14.6), L(14.7, 16.4)],
    ),
];

/// 直立的方框，內側下半是灰色方塊（官方標誌的兩種背景配色）。
const OPENCODE: &[Shape] = &[
    fill(
        Tint::Paired {
            on_dark: rgb(0x4b, 0x4b, 0x4b),
            on_light: rgb(0xd2, 0xd2, 0xd2),
        },
        &[M(7.9, 10.4), L(16.1, 10.4), L(16.1, 18.1), L(7.9, 18.1), Z],
    ),
    fill(
        Tint::Paired {
            on_dark: rgb(0xee, 0xee, 0xee),
            on_light: rgb(0x1f, 0x1f, 0x1f),
        },
        &[
            M(4.0, 2.0),
            L(20.0, 2.0),
            L(20.0, 22.0),
            L(4.0, 22.0),
            Z,
            M(8.0, 6.0),
            L(8.0, 18.0),
            L(16.0, 18.0),
            L(16.0, 6.0),
            Z,
        ],
    ),
];

/// `OpenCode` 單色版：只有方框（內側方塊同色時會填滿方框）。
const OPENCODE_MONO: &[Shape] = &[OPENCODE[1]];

const HUGGING_YELLOW: Tint = Tint::Solid(rgb(255, 210, 30));
const HUGGING_ORANGE: Tint = Tint::Solid(rgb(255, 157, 0));
const HUGGING_GRAY: Tint = Tint::Solid(rgb(58, 59, 69));

const HUGGING_EYES: &[Step] = &[
    M(8.6, 8.6),
    C(9.6, 8.6, 9.6, 11.0, 8.6, 11.0),
    C(7.6, 11.0, 7.6, 8.6, 8.6, 8.6),
    Z,
    M(15.4, 8.6),
    C(16.4, 8.6, 16.4, 11.0, 15.4, 11.0),
    C(14.4, 11.0, 14.4, 8.6, 15.4, 8.6),
    Z,
];

/// 笑開的嘴
const HUGGING_MOUTH: &[Step] = &[
    M(8.4, 12.6),
    C(10.6, 13.8, 13.4, 13.8, 15.6, 12.6),
    C(15.4, 17.0, 8.6, 17.0, 8.4, 12.6),
    Z,
];

/// 下方張開的兩隻手
const HUGGING_HANDS: &[Step] = &[
    M(1.2, 16.0),
    C(2.6, 14.0, 4.0, 15.0, 5.4, 16.8),
    C(5.4, 14.8, 7.4, 14.8, 7.8, 16.6),
    C(10.6, 19.2, 9.8, 22.6, 6.6, 22.6),
    C(3.6, 22.6, 0.0, 20.6, 1.2, 16.0),
    Z,
    M(22.8, 16.0),
    C(21.4, 14.0, 20.0, 15.0, 18.6, 16.8),
    C(18.6, 14.8, 16.6, 14.8, 16.2, 16.6),
    C(13.4, 19.2, 14.2, 22.6, 17.4, 22.6),
    C(20.4, 22.6, 24.0, 20.6, 22.8, 16.0),
    Z,
];

/// 圓臉的外框
const HUGGING_FACE: &[Step] = &[
    M(12.0, 2.2),
    C(17.2, 2.2, 21.2, 6.2, 21.2, 11.4),
    C(21.2, 16.6, 17.2, 20.6, 12.0, 20.6),
    C(6.8, 20.6, 2.8, 16.6, 2.8, 11.4),
    C(2.8, 6.2, 6.8, 2.2, 12.0, 2.2),
    Z,
];

/// 張開雙手的笑臉。
const HUGGINGFACE: &[Shape] = &[
    fill(HUGGING_YELLOW, HUGGING_FACE),
    stroke(HUGGING_ORANGE, 1.4, HUGGING_FACE),
    fill(HUGGING_GRAY, HUGGING_EYES),
    fill(HUGGING_GRAY, HUGGING_MOUTH),
    fill(HUGGING_YELLOW, HUGGING_HANDS),
    stroke(HUGGING_ORANGE, 1.4, HUGGING_HANDS),
];

/// 單色版：雙手上方的開口圓臉，五官為實心。
const HUGGINGFACE_MONO: &[Shape] = &[
    stroke(
        Tint::Ink,
        1.8,
        &[
            M(3.2, 12.6),
            C(2.4, 6.8, 6.6, 2.2, 12.0, 2.2),
            C(17.4, 2.2, 21.6, 6.8, 20.8, 12.6),
        ],
    ),
    fill(Tint::Ink, HUGGING_EYES),
    fill(Tint::Ink, HUGGING_MOUTH),
    fill(Tint::Ink, HUGGING_HANDS),
];

/// 方框裡由四個像素字組成的 KILO。
const KILO: &[Shape] = &[
    fill(
        Tint::Ink,
        &[
            M(0.6, 0.6),
            L(23.4, 0.6),
            L(23.4, 23.4),
            L(0.6, 23.4),
            Z,
            M(2.5, 2.5),
            L(2.5, 21.5),
            L(21.5, 21.5),
            L(21.5, 2.5),
            Z,
        ],
    ),
    stroke(
        Tint::Ink,
        1.7,
        &[
            // K
            M(6.2, 5.6),
            L(6.2, 10.6),
            M(10.4, 5.6),
            L(8.0, 8.0),
            L(10.4, 10.6),
            // I
            M(13.8, 6.1),
            L(15.9, 6.1),
            L(15.9, 10.4),
            M(13.6, 10.4),
            L(18.4, 10.4),
            // L
            M(6.2, 13.4),
            L(6.2, 18.0),
            L(10.6, 18.0),
            // O
            M(14.0, 13.8),
            L(17.8, 13.8),
            L(17.8, 18.0),
            L(14.0, 18.0),
            Z,
        ],
    ),
];

/// 圓角方塊挖出字母 P：一般的字母標記，不是 Poe 的標誌（其授權只限宣傳自己的機器人）。
const POE: &[Shape] = &[fill(
    Tint::Ink,
    &[
        M(6.4, 1.4),
        L(17.6, 1.4),
        C(20.8, 1.4, 22.6, 3.2, 22.6, 6.4),
        L(22.6, 17.6),
        C(22.6, 20.8, 20.8, 22.6, 17.6, 22.6),
        L(6.4, 22.6),
        C(3.2, 22.6, 1.4, 20.8, 1.4, 17.6),
        L(1.4, 6.4),
        C(1.4, 3.2, 3.2, 1.4, 6.4, 1.4),
        Z,
        // 字母外緣
        M(7.8, 5.8),
        L(12.8, 5.8),
        C(15.8, 5.8, 17.4, 7.4, 17.4, 9.9),
        C(17.4, 12.4, 15.8, 14.0, 12.8, 14.0),
        L(10.3, 14.0),
        L(10.3, 18.4),
        L(7.8, 18.4),
        Z,
        // 字母的字腔
        M(10.3, 8.0),
        L(12.6, 8.0),
        C(14.2, 8.0, 14.9, 8.7, 14.9, 9.9),
        C(14.9, 11.1, 14.2, 11.8, 12.6, 11.8),
        L(10.3, 11.8),
        Z,
    ],
)];

/// 四色的字母 G：右側是藍色的橫槓與弧線，往下接綠、黃、紅。
const GOOGLE: &[Shape] = &[
    fill(
        Tint::Solid(BLUE),
        &[
            M(12.0, 9.9),
            L(22.39, 9.9),
            C(23.13, 13.57, 21.88, 17.37, 19.09, 19.88),
            L(16.15, 16.61),
            C(16.91, 15.92, 17.49, 15.06, 17.83, 14.1),
            L(12.0, 14.1),
            Z,
        ],
    ),
    fill(
        Tint::Solid(GREEN),
        &[
            M(19.09, 19.88),
            C(16.72, 22.02, 13.5, 22.97, 10.34, 22.47),
            C(7.18, 21.97, 4.42, 20.07, 2.82, 17.3),
            L(6.63, 15.1),
            C(7.57, 16.72, 9.18, 17.83, 11.03, 18.12),
            C(12.88, 18.42, 14.76, 17.86, 16.15, 16.61),
            Z,
        ],
    ),
    fill(
        Tint::Solid(YELLOW),
        &[
            M(2.82, 17.3),
            C(0.93, 14.02, 0.93, 9.98, 2.82, 6.7),
            L(6.63, 8.9),
            C(5.52, 10.82, 5.52, 13.18, 6.63, 15.1),
            Z,
        ],
    ),
    fill(
        Tint::Solid(RED),
        &[
            M(2.82, 6.7),
            C(4.48, 3.82, 7.41, 1.88, 10.71, 1.48),
            C(14.01, 1.07, 17.31, 2.24, 19.63, 4.64),
            L(16.46, 7.69),
            C(15.11, 6.29, 13.18, 5.61, 11.24, 5.85),
            C(9.31, 6.08, 7.6, 7.21, 6.63, 8.9),
            Z,
        ],
    ),
];

/// 四色方塊。
const MICROSOFT: &[Shape] = &[
    fill(
        Tint::Solid(rgb(242, 80, 34)),
        &[M(2.0, 2.0), L(11.4, 2.0), L(11.4, 11.4), L(2.0, 11.4), Z],
    ),
    fill(
        Tint::Solid(rgb(127, 186, 0)),
        &[M(12.6, 2.0), L(22.0, 2.0), L(22.0, 11.4), L(12.6, 11.4), Z],
    ),
    fill(
        Tint::Solid(rgb(0, 164, 239)),
        &[M(2.0, 12.6), L(11.4, 12.6), L(11.4, 22.0), L(2.0, 22.0), Z],
    ),
    fill(
        Tint::Solid(rgb(255, 185, 0)),
        &[
            M(12.6, 12.6),
            L(22.0, 12.6),
            L(22.0, 22.0),
            L(12.6, 22.0),
            Z,
        ],
    ),
];

/// 由淺到深的藍色雲朵：一般的雲朵圖形，不是 Apple 的標誌。
const ICLOUD: &[Shape] = &[fill(
    Tint::Across(rgb(90, 200, 250), rgb(0, 122, 255)),
    &[
        M(6.4, 19.4),
        C(3.2, 19.4, 1.0, 17.2, 1.0, 14.4),
        C(1.0, 11.9, 2.7, 10.0, 5.0, 9.5),
        C(5.7, 6.5, 8.3, 4.6, 11.3, 4.6),
        C(14.6, 4.6, 17.2, 6.7, 18.0, 9.7),
        C(20.9, 9.9, 23.0, 12.0, 23.0, 14.6),
        C(23.0, 17.3, 20.8, 19.4, 18.0, 19.4),
        Z,
    ],
)];

/// 方塊拼成的 M：由上而下黃、橘、紅五列。
const MISTRAL: &[Shape] = &[
    fill(
        Tint::Solid(rgb(255, 215, 0)),
        &[
            M(3.4, 3.2),
            L(6.9, 3.2),
            L(6.9, 6.8),
            L(3.4, 6.8),
            Z,
            M(17.1, 3.2),
            L(20.6, 3.2),
            L(20.6, 6.8),
            L(17.1, 6.8),
            Z,
        ],
    ),
    fill(
        Tint::Solid(rgb(255, 175, 0)),
        &[
            M(3.4, 6.7),
            L(10.3, 6.7),
            L(10.3, 10.3),
            L(3.4, 10.3),
            Z,
            M(13.7, 6.7),
            L(20.6, 6.7),
            L(20.6, 10.3),
            L(13.7, 10.3),
            Z,
        ],
    ),
    fill(
        Tint::Solid(rgb(255, 130, 5)),
        &[M(3.4, 10.2), L(20.6, 10.2), L(20.6, 13.8), L(3.4, 13.8), Z],
    ),
    fill(
        Tint::Solid(rgb(250, 80, 15)),
        &[
            M(3.4, 13.7),
            L(6.9, 13.7),
            L(6.9, 17.3),
            L(3.4, 17.3),
            Z,
            M(10.3, 13.7),
            L(13.7, 13.7),
            L(13.7, 17.3),
            L(10.3, 17.3),
            Z,
            M(17.1, 13.7),
            L(20.6, 13.7),
            L(20.6, 17.3),
            L(17.1, 17.3),
            Z,
        ],
    ),
    fill(
        Tint::Solid(rgb(225, 5, 0)),
        &[
            M(0.0, 17.2),
            L(10.3, 17.2),
            L(10.3, 20.8),
            L(0.0, 20.8),
            Z,
            M(13.7, 17.2),
            L(24.0, 17.2),
            L(24.0, 20.8),
            L(13.7, 20.8),
            Z,
        ],
    ),
];

/// 依圖形資料繪製；高對比與單色版一律使用呼叫端的筆刷。
unsafe fn draw_shapes(
    pen: &IconPen<'_>,
    shapes: &[Shape],
    color: ColorRgba,
    surface: IconSurface,
) -> Result<(), RenderError> {
    let grid = |x: f32, y: f32| at(pen, ((x - 12.0) / 11.4, (y - 12.0) / 11.4));
    for shape in shapes {
        let filled = shape.width <= 0.0;
        // SAFETY: 路徑與筆刷於本區塊建立並立即使用。
        unsafe {
            let path = pen
                .gpu
                .d2d_factory
                .CreatePathGeometry()
                .map_err(|e| classify_dx_error("service icon", &e))?;
            let sink = path
                .Open()
                .map_err(|e| classify_dx_error("service icon open", &e))?;
            let mut open = false;
            for step in shape.steps {
                match *step {
                    M(x, y) => {
                        if open {
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        }
                        let begin = if filled {
                            D2D1_FIGURE_BEGIN_FILLED
                        } else {
                            D2D1_FIGURE_BEGIN_HOLLOW
                        };
                        sink.BeginFigure(grid(x, y), begin);
                        open = true;
                    }
                    L(x, y) => sink.AddLine(grid(x, y)),
                    C(x1, y1, x2, y2, x3, y3) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: grid(x1, y1),
                        point2: grid(x2, y2),
                        point3: grid(x3, y3),
                    }),
                    Z => {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        open = false;
                    }
                }
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()
                .map_err(|e| classify_dx_error("service icon close", &e))?;
            let brush: ID2D1Brush = match shape.tint {
                Tint::Ink => pen.brush.cast(),
                _ if surface.high_contrast => pen.brush.cast(),
                Tint::Solid(solid) | Tint::Paired { on_dark: solid, .. } => {
                    let solid = match shape.tint {
                        Tint::Paired { on_light, .. } if surface.light_surface => on_light,
                        _ => solid,
                    };
                    let solid = ColorRgba {
                        a: color.a,
                        ..solid
                    };
                    crate::icons::make_brush(pen.ctx, solid)?.cast()
                }
                Tint::Across(from, to) => {
                    let stops = [stop(0.0, from, color.a), stop(1.0, to, color.a)];
                    let (left, right) = (grid(0.0, 12.0), grid(24.0, 12.0));
                    let ends = ((left.X, left.Y), (right.X, right.Y));
                    match linear_gradient_brush(pen.ctx, &stops, ends.0, ends.1) {
                        Some(brush) => brush.cast(),
                        None => pen.brush.cast(),
                    }
                }
            }
            .map_err(|e| classify_dx_error("service icon brush", &e))?;
            if filled {
                pen.ctx.FillGeometry(&path, &brush, None);
            } else {
                let width = (pen.r * shape.width / 11.4).max(0.9);
                pen.ctx.DrawGeometry(&path, &brush, width, pen.stroke);
            }
        }
    }
    Ok(())
}

/// 半徑倍率座標換成裝置座標。
fn at(pen: &IconPen<'_>, (x, y): (f32, f32)) -> Vector2 {
    Vector2 {
        X: pen.cx + pen.r * x,
        Y: pen.cy + pen.r * y,
    }
}

fn stop(position: f32, color: ColorRgba, alpha: f32) -> D2D1_GRADIENT_STOP {
    D2D1_GRADIENT_STOP {
        position,
        color: D2D1_COLOR_F {
            r: color.r,
            g: color.g,
            b: color.b,
            a: color.a * alpha,
        },
    }
}

/// 以多色漸層填滿路徑；高對比時改用呼叫端的單色筆刷。
unsafe fn fill_gradient(
    pen: &IconPen<'_>,
    path: &ID2D1PathGeometry,
    stops: &[D2D1_GRADIENT_STOP],
    from: (f32, f32),
    to: (f32, f32),
) {
    let (from, to) = (at(pen, from), at(pen, to));
    // SAFETY: 筆刷與路徑屬於同一裝置，呼叫端位於有效繪製階段。
    unsafe {
        if let Some(brush) = linear_gradient_brush(pen.ctx, stops, (from.X, from.Y), (to.X, to.Y)) {
            pen.ctx.FillGeometry(path, &brush, None);
        } else {
            pen.ctx.FillGeometry(path, pen.brush, None);
        }
    }
}

/// 放射狀的手繪光芒：十一道長短不一的圓頭短線。
unsafe fn draw_claude(
    pen: &IconPen<'_>,
    color: ColorRgba,
    surface: IconSurface,
) -> Result<(), RenderError> {
    const RAYS: [(f32, f32); 11] = [
        (-92.0, 0.98),
        (-58.0, 0.92),
        (-27.0, 0.98),
        (4.0, 0.94),
        (36.0, 0.98),
        (66.0, 0.92),
        (97.0, 0.98),
        (130.0, 0.95),
        (161.0, 0.90),
        (194.0, 0.98),
        (228.0, 0.95),
    ];
    let color = if surface.high_contrast { color } else { CLAY };
    // SAFETY: 筆刷於本區塊建立並立即使用。
    unsafe {
        let brush = crate::icons::make_brush(pen.ctx, color)?;
        for (deg, length) in RAYS {
            let (sin, cos) = deg.to_radians().sin_cos();
            pen.ctx.DrawLine(
                at(pen, (cos * 0.10, sin * 0.10)),
                at(pen, (cos * length, sin * length)),
                &brush,
                (pen.r * 0.17).max(1.0),
                pen.stroke,
            );
        }
    }
    Ok(())
}

/// 六股互相扣住的圓角線條，中央留出六角形。
unsafe fn draw_openai(pen: &IconPen<'_>) -> Result<(), RenderError> {
    const STRAND: [(f32, f32); 5] = [
        (-0.36, 0.20),
        (-0.36, -0.56),
        (0.10, -0.96),
        (0.66, -0.64),
        (0.66, -0.26),
    ];
    /// 轉角圓弧的起訖點距離頂點的長度
    const CORNER: f32 = 0.30;
    let toward = |from: (f32, f32), to: (f32, f32)| {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let t = (CORNER / dx.hypot(dy).max(0.001)).min(0.5);
        (from.0 + dx * t, from.1 + dy * t)
    };
    // SAFETY: 路徑於本區塊建立、關閉並立即描線。
    unsafe {
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("openai icon", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("openai icon open", &e))?;
        for step in 0..6_u8 {
            let (sin, cos) = (f32::from(step) * std::f32::consts::FRAC_PI_3).sin_cos();
            let rotate = |(x, y): (f32, f32)| at(pen, (x * cos - y * sin, x * sin + y * cos));
            sink.BeginFigure(rotate(STRAND[0]), D2D1_FIGURE_BEGIN_HOLLOW);
            for corner in STRAND.windows(3) {
                sink.AddLine(rotate(toward(corner[1], corner[0])));
                sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                    point1: rotate(corner[1]),
                    point2: rotate(toward(corner[1], corner[2])),
                });
            }
            sink.AddLine(rotate(STRAND[4]));
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
        sink.Close()
            .map_err(|e| classify_dx_error("openai icon close", &e))?;
        pen.ctx
            .DrawGeometry(&path, pen.brush, (pen.r * 0.125).max(0.95), pen.stroke);
    }
    Ok(())
}

/// 四角星：上紅、右藍、下綠、左黃，往中央混合。
unsafe fn draw_gemini(
    pen: &IconPen<'_>,
    color: ColorRgba,
    surface: IconSurface,
) -> Result<(), RenderError> {
    const TIPS: [(f32, f32); 4] = [(0.0, -1.04), (1.04, 0.0), (0.0, 1.04), (-1.04, 0.0)];
    // SAFETY: 路徑於本區塊建立、關閉並立即填色。
    unsafe {
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("gemini icon", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("gemini icon open", &e))?;
        sink.BeginFigure(at(pen, TIPS[0]), D2D1_FIGURE_BEGIN_FILLED);
        for step in 0..4 {
            let (from, to) = (TIPS[step], TIPS[(step + 1) % 4]);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: at(
                    pen,
                    (from.0 * 0.42 + to.0 * 0.06, from.1 * 0.42 + to.1 * 0.06),
                ),
                point2: at(
                    pen,
                    (from.0 * 0.06 + to.0 * 0.42, from.1 * 0.06 + to.1 * 0.42),
                ),
                point3: at(pen, to),
            });
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("gemini icon close", &e))?;
        if surface.high_contrast {
            pen.ctx.FillGeometry(&path, pen.brush, None);
            return Ok(());
        }
        let alpha = color.a;
        let across = [stop(0.10, YELLOW, alpha), stop(0.48, BLUE, alpha)];
        fill_gradient(pen, &path, &across, (-1.0, 0.0), (1.0, 0.0));
        let down = [
            stop(0.12, RED, alpha),
            stop(0.46, RED, 0.0),
            stop(0.56, GREEN, 0.0),
            stop(0.88, GREEN, alpha),
        ];
        fill_gradient(pen, &path, &down, (0.0, -1.0), (0.0, 1.0));
    }
    Ok(())
}

/// 拱形：頂端暖色，往兩腳漸變為藍色。
unsafe fn draw_antigravity(
    pen: &IconPen<'_>,
    color: ColorRgba,
    surface: IconSurface,
) -> Result<(), RenderError> {
    // SAFETY: 路徑於本區塊建立、關閉並立即填色。
    unsafe {
        let path = pen
            .gpu
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| classify_dx_error("antigravity icon", &e))?;
        let sink = path
            .Open()
            .map_err(|e| classify_dx_error("antigravity icon open", &e))?;
        let curve = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: at(pen, a),
                point2: at(pen, b),
                point3: at(pen, c),
            });
        };
        // 外緣：左腳 → 拱頂 → 右腳
        sink.BeginFigure(at(pen, (-0.98, 0.84)), D2D1_FIGURE_BEGIN_FILLED);
        curve((-0.52, 0.52), (-0.52, -0.94), (0.0, -0.94));
        curve((0.52, -0.94), (0.52, 0.52), (0.98, 0.84));
        // 右腳圓角後沿內緣回到左腳
        curve((1.02, 0.98), (0.80, 0.98), (0.68, 0.86));
        curve((0.40, 0.56), (0.30, 0.18), (0.0, 0.18));
        curve((-0.30, 0.18), (-0.40, 0.56), (-0.68, 0.86));
        curve((-0.80, 0.98), (-1.02, 0.98), (-0.98, 0.84));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| classify_dx_error("antigravity icon close", &e))?;
        if surface.high_contrast {
            pen.ctx.FillGeometry(&path, pen.brush, None);
            return Ok(());
        }
        let alpha = color.a;
        let stops = [
            stop(0.0, RED, alpha),
            stop(0.20, YELLOW, alpha),
            stop(0.40, GREEN, alpha),
            stop(0.62, BLUE, alpha),
        ];
        fill_gradient(pen, &path, &stops, (0.18, -0.94), (-0.18, 0.96));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Tint, fixed_shapes, is_service_icon, letter_mark, shapes_of};
    use crate::theme::{contrast_of, relative_luminance};
    use deskkit_common::ColorRgba;

    #[test]
    fn service_icons_are_reachable_by_name() {
        let providers = deskkit_common::ai_providers::AI_PROVIDERS;
        for name in
            providers
                .iter()
                .map(|p| p.icon)
                .chain(["gemini", "google", "microsoft", "icloud"])
        {
            assert!(is_service_icon(name), "{name}");
            assert!(crate::icons::is_supported_icon(name));
            assert!(crate::icons::is_supported_icon(&format!("{name}-mono")));
        }
        for service in deskkit_common::account_services::groups()
            .iter()
            .flat_map(|g| g.services)
        {
            assert!(is_service_icon(service.icons[0]), "{}", service.id);
        }
        assert!(!is_service_icon("cpu"));
    }

    /// 帳號清單的彩色標誌在深色卡片上看得清楚（3:1）；疊在標誌裡面的細節不算。
    #[test]
    fn coloured_marks_stand_out_on_a_dark_card() {
        let card = relative_luminance(ColorRgba::new(0.11, 0.11, 0.13, 1.0));
        for service in deskkit_common::account_services::groups()
            .iter()
            .flat_map(|g| g.services)
        {
            let name = service.icons[0];
            if matches!(name, "huggingface" | "opencode") {
                continue;
            }
            for shape in shapes_of(name, false).unwrap_or_default() {
                let colors = match shape.tint {
                    Tint::Ink => continue,
                    Tint::Solid(c) | Tint::Paired { on_dark: c, .. } => [c, c],
                    Tint::Across(from, to) => [from, to],
                };
                for color in colors {
                    let ratio = contrast_of(relative_luminance(color), card);
                    assert!(ratio >= 3.0, "{name}: {ratio:.2}");
                }
            }
        }
    }

    /// 要先取得同意才能使用的標誌：只畫字母；同一個字母的底色分得出來。
    #[test]
    fn marks_that_need_permission_are_letters() {
        for name in [
            "deepseek",
            "moonshot",
            "moonshotcn",
            "kimi",
            "zai",
            "zhipu",
            "ollama",
            "doubao",
            "mimo",
            "mimosg",
            "stepfun",
            "siliconflow",
            "fal",
            "morse",
            "minimax",
            "vercel",
            "muse",
        ] {
            assert!(shapes_of(name, false).is_none(), "{name}");
            assert!(letter_mark(name).is_some(), "{name}");
        }
        let tiles: Vec<_> = deskkit_common::ai_providers::AI_PROVIDERS
            .iter()
            .filter_map(|p| Some((p.icon, letter_mark(p.icon)?)))
            .collect();
        for (at, (a, (letter, x))) in tiles.iter().enumerate() {
            for (b, (other, y)) in &tiles[at + 1..] {
                let apart = (x.r - y.r).abs() + (x.g - y.g).abs() + (x.b - y.b).abs();
                assert!(
                    !std::ptr::eq(*letter, *other) || apart > 0.15,
                    "{a} {b}: {apart:.2}"
                );
            }
        }
    }

    /// 不能改色的標誌：除了 Windows 高對比，任何狀態都不使用呼叫端的顏色。
    #[test]
    fn marks_that_must_not_be_recoloured_never_follow_the_text() {
        for name in ["mistral", "opencode", "venice", "manus", "openrouter"] {
            for mono in [false, true] {
                let shapes = fixed_shapes(name, mono).expect(name);
                assert!(!shapes.is_empty());
                assert!(
                    shapes.iter().all(|s| !matches!(s.tint, Tint::Ink)),
                    "{name}"
                );
            }
        }
        // 沒有確認過單色版本：改用字母
        assert_eq!(fixed_shapes("tavily", true).map(|s| s.len()), Some(2));
    }
}
