//! 通透卡片（透明玻璃與淡的毛玻璃）的渲染規範，集中在這裡；小工具不必也不能自己處理。
//!
//! 桌布直接透出來時沒有底色可用，卡片也不加底色或模糊，改由以下幾點維持可讀：
//!
//! - **極性**：卡片依後方桌布平均色的亮度 [`luma`] 與 [`FLIP_LUMA`] 選白字或深墨字（[`card_ink`]）；
//!   卡片裡的每一行內容（`ink_rows`）各看自己後方的桌布，同一行與相鄰的幾行彼此牽制；
//!   差別不大時維持同一種，真的看不清楚才換；
//! - **文字陰影**：白字與深墨字各合併成一層再投影（[`TextShadow`]，由 `painter::text_layer` 繪製），
//!   顏色取自桌布平均色並壓暗，不用純黑，也不逐字疊加；白字有一小塊看不清楚的卡片，貼近字緣的一層再深一點；
//! - **漲跌與狀態**：依文字後方的桌布選鮮明的亮色版或深色版，不往白色調淡；兩種都不清楚時數字改用一般字色，
//!   ▲▼ 一律留著顏色，看不清楚時換成同色相較深或較淡的一版（[`status_picks`]）；
//! - **圖形**：軌道、外框、格線、色塊都是半透明的單色（[`Tokens`]），沒有陰影與深色底。
//!
//! 玻璃濃度 0–20（透明到整片毛玻璃）之間，陰影、外框、控制項與字重依 `clear_factor` 連續變化；
//! 20–80 之間只有字色與軌道逐漸回到主題原本的樣子，80 以上完全不變。

#![forbid(unsafe_code)]

use deskkit_common::{ColorRgba, SemanticColor, ThemeMode, WidgetToneConfig};

use crate::theme::{
    AccentPlace, StatusInk, ThemePalette, contrast_of, mix_rgb, relative_luminance,
    wcag_contrast_ratio,
};

/// 平均亮度超過這個值就改用深墨字。
const FLIP_LUMA: f32 = 0.58;
/// 已經選了一種字色後，亮度要越過門檻這麼多才換：拖移與桌布投影片切換時不會來回閃。
const FLIP_HOLD: f32 = 0.025;
/// 對比到這個值就不算難讀；選字色時以此計算兩種字色各有多難讀。
const READABLE: f32 = 4.5;
/// 中等亮度的底上，對比公式低估白字、高估深字（門檻 [`FLIP_LUMA`] 處白字約 3:1、深墨字約 6:1，看起來卻差不多）；
/// 選字色時白字的對比乘上這個倍數。
const LIGHT_LOOKS: f32 = 1.45;
/// 最難讀的一小塊同樣低估白字，但只補這個倍數：雪地、沙灘上的白字真的會消失，不可放過。
const LIGHT_PART: f32 = 1.1;
/// 最難讀的一小塊低於這個值就很難讀，每差一倍另加這麼多（白字先乘 [`LIGHT_PART`]）。
const HARD_TO_READ: (f32, f32) = (3.2, 3.0);
/// 整段都看不清楚時另加這麼多，依看不清楚的面積比例計算：兩種字色都有一小塊看不清楚時，看得清楚的部分多的優先。
const LOST_PART: f32 = 5.0;
/// 一種字色高於第一個值、另一種低於第二個值：這一段只能用前者。
const ONLY: (f32, f32) = (2.8, 2.4);
/// 一段內容最難讀的一小塊：依對比排序後最低的這個比例。平均值夠好的一行仍可能有兩三個字消失。
const WORST_PART: f32 = 0.10;
/// 次要與第三層文字至少要有的對比；不到就換成上一層的濃度（[`Seen`] 的算法，偏重最差的部分）。
const LEAST_TEXT_CONTRAST: f32 = 3.1;
/// 狀態色在兩種版本都不夠清楚時，與字色同樣深淺的一版乘上這個倍數再比。
const OWN_LOOKS: f32 = 1.5;
/// 對比高於這個值就夠清楚了，再高也不多算。
const ENOUGH: f32 = 6.0;
/// 次要文字的對比（偏重最差的部分）低於第一個值時開始加濃，到第二個值與主要文字一樣濃。
const FIRM: (f32, f32) = (4.6, 3.2);
/// 白字下文字陰影的明度（HSL）：桌布平均色壓低到這裡。
const SHADOW_LIGHTNESS: f32 = 0.18;
/// 平均色本來就幾乎全黑時的明度下限（不使用純黑）。
const SHADOW_MIN_LIGHTNESS: f32 = 0.05;
/// 有意義的顏色為了看得清楚，最多往白字、深墨字靠這麼多。往白色靠很快就變成粉紅、薄荷綠，
/// 所以上限低得多；漲跌另有 ▲▼ 可以分辨。
const MAX_TOWARD_LIGHT: f32 = 0.42;
const MAX_TOWARD_DARK: f32 = 0.60;
/// 靠到上限後對比仍低於這個值就等於看不見：繼續往字色靠到剛好達到，最多到 [`MAX_TOWARD_DARK`]。
const LEAST_COLOUR_CONTRAST: f32 = 2.0;
/// 有意義的顏色對桌布平均色至少要有的對比；再高就得調得很淡，認不出原本的顏色。
const MIN_COLOUR_CONTRAST: f32 = 3.4;

/// 成功、警告、危險的亮色版（深底用）、深色版（淺底用）與更深的一版（中等亮度的底用）。
const STATUS: [[ColorRgba; 3]; 3] = [
    [
        rgb(0x30, 0xD1, 0x58),
        rgb(0x24, 0x8A, 0x3D),
        rgb(0x17, 0x5E, 0x2A),
    ],
    [
        rgb(0xFF, 0x9F, 0x0A),
        rgb(0x9E, 0x5A, 0x00),
        rgb(0x78, 0x43, 0x00),
    ],
    [
        rgb(0xFF, 0x45, 0x3A),
        rgb(0xD7, 0x00, 0x15),
        rgb(0xA5, 0x00, 0x12),
    ],
];
/// ▲▼ 專用的淡色版：前三個版本在這裡都看不清楚時才用，色相不變。
const PALE_STATUS: [ColorRgba; 3] = [
    rgb(0x8C, 0xF0, 0xA6),
    rgb(0xFF, 0xCF, 0x7A),
    rgb(0xFF, 0x8F, 0x86),
];
/// 狀態文字的對比低於這個值時數字改用一般字色。
const STATUS_ENOUGH: f32 = 2.9;
/// ▲▼ 後方的整體對比低於這個值時換成同色相裡最清楚的一版；它一定有顏色，不會變成白或黑。
const GLYPH_ENOUGH: f32 = 1.7;

#[allow(clippy::cast_lossless)]
const fn rgb(r: u8, g: u8, b: u8) -> ColorRgba {
    ColorRgba::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)
}

/// 深墨字的顏色 `rgb(12, 18, 32)`。
const DARK_INK: ColorRgba = ColorRgba::new(12.0 / 255.0, 18.0 / 255.0, 32.0 / 255.0, 1.0);
/// 不知道桌布是什麼顏色時的假設。
const UNKNOWN: ColorRgba = ColorRgba::new(0.5, 0.5, 0.5, 1.0);
const WHITE: ColorRgba = ColorRgba::new(1.0, 1.0, 1.0, 1.0);

/// 一種極性的全部參數；除了 `ink` 都是疊在 `ink` 顏色上的不透明度。
struct Tokens {
    ink: ColorRgba,
    /// 主要、次要、第三層文字：桌布單純時，以及桌布雜亂或中等亮度時（三層一起加濃，仍分得出主次）
    text_primary: (f32, f32),
    text_secondary: (f32, f32),
    text_tertiary: (f32, f32),
    /// 卡片外框（1 DIP，內縮 0.5 DIP）
    border: f32,
    /// 進度條與圓環的軌道
    track: f32,
    /// 分隔線
    separator: f32,
    /// 走勢圖的輔助線
    grid: f32,
    /// 按鈕底色：靜止、懸停、按下
    button: [f32; 3],
    /// 按鈕細邊
    button_border: f32,
}

/// 深色與中等桌布上的白字。
const ON_DARK: Tokens = Tokens {
    ink: WHITE,
    text_primary: (0.96, 1.0),
    text_secondary: (0.82, 0.88),
    text_tertiary: (0.62, 0.70),
    border: 0.22,
    track: 0.24,
    separator: 0.20,
    grid: 0.12,
    button: [0.10, 0.18, 0.26],
    button_border: 0.22,
};

/// 淺色桌布上的深墨字。
const ON_LIGHT: Tokens = Tokens {
    ink: DARK_INK,
    text_primary: (0.90, 0.98),
    text_secondary: (0.68, 0.80),
    text_tertiary: (0.52, 0.62),
    border: 0.14,
    track: 0.17,
    separator: 0.14,
    grid: 0.12,
    button: [0.08, 0.14, 0.22],
    button_border: 0.14,
};

/// 只有細線的磚把底加濃的幾階不透明度：深墨字墊的白色、白字墊的桌布深色。
const TILE_FILL: [[f32; 2]; 6] = [
    [0.14, 0.12],
    [0.20, 0.17],
    [0.26, 0.22],
    [0.32, 0.27],
    [0.38, 0.33],
    [0.45, 0.40],
];
/// [`tile_fill`] 最濃的一階。
#[allow(clippy::cast_possible_truncation)]
pub(crate) const TILE_STEPS: u8 = TILE_FILL.len() as u8;

/// 主要文字最淡時的不透明度。
pub(crate) const PRIMARY_LEAST: f32 = ON_LIGHT.text_primary.0;

/// 語意色塊的底色與細邊不透明度（全透明時）。
const PLATE: (f32, f32) = (0.10, 0.40);
/// 一般卡片上語意色塊的底色不透明度（沒有細邊）。
const FROSTED_PLATE: f32 = 0.16;
/// 全透明時軌道比填色細的比例。
const TRACK_SLIM: f32 = 0.20;

/// 看不清楚的卡片上，貼近字緣的陰影最多再濃這個比例。
const CONTACT_MORE: f32 = 1.0;

/// 文字陰影的一層。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ShadowLayer {
    /// 往下偏移（DIP）
    pub dy: f32,
    /// 模糊標準差（DIP）
    pub sigma: f32,
    pub color: ColorRgba,
}

/// 整張卡片的文字共用的陰影：白字為貼近字緣的接觸層與散開的空氣層，深墨字只有一層微弱的亮光。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TextShadow {
    pub contact: ShadowLayer,
    pub air: Option<ShadowLayer>,
}

impl TextShadow {
    /// 白字有一小塊看不清楚的卡片：貼近字緣的那一層加深（`by` 為 `0.0..=1.0`），位置與模糊不變，
    /// 不會變成光暈；分幾階變化，內容小幅變動時不必整張重畫。
    pub(crate) fn firmer(mut self, by: f32) -> Self {
        let by = (by * 4.0).ceil() / 4.0;
        self.contact.color.a *= 1.0 + by * CONTACT_MORE;
        self
    }
}

/// 亮度 `Y = 0.2126 R + 0.7152 G + 0.0722 B`，直接用 sRGB 編碼值計算（不換算成線性光）：
/// 中灰（128）約為 0.5，與眼睛看到的明暗相符，門檻也以此為準。
pub(crate) fn luma(c: ColorRgba) -> f32 {
    0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
}

fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

const fn with_alpha(c: ColorRgba, a: f32) -> ColorRgba {
    ColorRgba { a, ..c }
}

/// `slot` 往 `target` 靠 `t`，顏色與不透明度一起變。
fn toward(slot: ColorRgba, target: ColorRgba, t: f32) -> ColorRgba {
    // 原本完全透明的顏色沒有色相可言：直接換色，只淡入
    let rgb = if slot.a <= 0.001 {
        target
    } else {
        mix_rgb(slot, target, t)
    };
    with_alpha(rgb, lerp(slot.a, target.a, t))
}

/// 桌布平均色壓暗成陰影色；色相不變，也不會比桌布亮。
fn shade_of(average: ColorRgba) -> ColorRgba {
    let hi = average.r.max(average.g).max(average.b);
    let lo = average.r.min(average.g).min(average.b);
    let lightness = f32::midpoint(hi, lo);
    let scale = (SHADOW_LIGHTNESS / lightness.max(0.001)).min(1.0);
    let lift = (SHADOW_MIN_LIGHTNESS - lightness).max(0.0);
    ColorRgba::new(
        average.r * scale + lift,
        average.g * scale + lift,
        average.b * scale + lift,
        1.0,
    )
}

fn text_shadow(dark_ink: bool, shade: ColorRgba, clear: f32) -> Option<TextShadow> {
    if clear <= 0.001 {
        return None;
    }
    let layer = |dy: f32, sigma: f32, color: ColorRgba, alpha: f32| ShadowLayer {
        dy,
        sigma,
        color: with_alpha(color, alpha * clear),
    };
    Some(if dark_ink {
        TextShadow {
            contact: layer(1.0, 0.8, WHITE, 0.45),
            air: None,
        }
    } else {
        TextShadow {
            contact: layer(1.0, 0.8, shade, 0.34),
            air: Some(layer(2.0, 14.0, shade, 0.18)),
        }
    })
}

/// 有意義的顏色（漲跌、強調色）在 `under` 上看不清楚時往字色靠，色相保留。
///
fn legible(color: ColorRgba, ink: ColorRgba, under: ColorRgba) -> ColorRgba {
    let most = if luma(ink) > 0.5 {
        MAX_TOWARD_LIGHT
    } else {
        MAX_TOWARD_DARK
    };
    let at = |t: f32| mix_rgb(color, ink, t);
    let first = |from: f32, to: f32, enough: f32| {
        (0..=8_u8)
            .map(|step| at(lerp(from, to, f32::from(step) / 8.0)))
            .find(|c| wcag_contrast_ratio(*c, under) >= enough)
    };
    first(0.0, most, MIN_COLOUR_CONTRAST)
        .or_else(|| first(most, MAX_TOWARD_DARK, LEAST_COLOUR_CONTRAST))
        .unwrap_or_else(|| at(MAX_TOWARD_DARK))
}

/// 磚的底加濃到第 `step` 階的顏色；`0` 為不加濃。
pub(crate) fn tile_fill(dark_ink: bool, step: u8, average: Option<ColorRgba>) -> Option<ColorRgba> {
    let [light, shade] = *TILE_FILL.get(usize::from(step.checked_sub(1)?))?;
    Some(if dark_ink {
        with_alpha(WHITE, light)
    } else {
        with_alpha(shade_of(average.unwrap_or(UNKNOWN)), shade)
    })
}

/// 這種字色看起來比對比公式算的清楚多少倍（見 [`LIGHT_LOOKS`]）。
pub(crate) const fn looks(dark_ink: bool) -> f32 {
    if dark_ink { 1.0 } else { LIGHT_LOOKS }
}

/// 這種字色最難讀的一小塊至少要有的對比。
pub(crate) const fn least_readable(dark_ink: bool) -> f32 {
    if dark_ink {
        LEAST_TEXT_CONTRAST
    } else {
        LEAST_TEXT_CONTRAST / LIGHT_PART
    }
}

/// `under` 上面再疊一層 `fill`。
pub(crate) fn over(under: ColorRgba, fill: ColorRgba) -> ColorRgba {
    mix_rgb(under, fill, fill.a)
}

/// 卡片底色在這種濃度下的不透明度。
fn tint_alpha(toned: &ThemePalette, tone: WidgetToneConfig) -> f32 {
    toned.surface_bg.a * (1.0 - tone.clear_factor())
}

/// 卡片底色越濃，每一段內容越應該跟著整張卡片的字色（見 `ink_rows::choose`）。
pub(crate) fn settle(tone: WidgetToneConfig) -> f32 {
    2.9 * tone.frost_factor()
}

/// 整張卡片要不要用深墨字；`held` 為上一次的結果。不使用這裡的配色時為 `None`。
pub(crate) fn card_ink(
    toned: &ThemePalette,
    tone: WidgetToneConfig,
    average: Option<ColorRgba>,
    held: Option<bool>,
) -> Option<bool> {
    let clear = tone.clear_factor();
    let thin = 1.0 - tone.frost_factor();
    if toned.high_contrast || thin <= 0.001 || (average.is_none() && clear <= 0.001) {
        return None;
    }
    // 文字真正的底：桌布疊上卡片底色
    let under = mix_rgb(
        average.unwrap_or(UNKNOWN),
        toned.surface_bg,
        tint_alpha(toned, tone),
    );
    // 越接近主題預設越傾向維持主題原本的字色，全透明到毛玻璃之間則完全依亮度決定
    let lean = 0.3 * (1.0 - thin);
    let lean = if toned.has_dark_ink() { -lean } else { lean };
    let stay = match held {
        Some(true) => -FLIP_HOLD,
        Some(false) => FLIP_HOLD,
        None => 0.0,
    };
    Some(luma(under) > FLIP_LUMA + lean + stay)
}

/// 一組內容在白字、深墨字下的對比。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Seen {
    /// 次要文字的整體對比，偏重最差的部分
    light: f32,
    dark: f32,
    /// 加到最濃時的整體對比（白字、深墨字）；選字色看這個，因為不夠清楚的一定會加濃
    firmed: [f32; 2],
    /// 加到最濃時最難讀的那一小塊（[`WORST_PART`]）
    worst: [f32; 2],
    /// 低於 [`HARD_TO_READ`] 的面積，以及全部的面積
    lost: [f32; 2],
    area: f32,
}

impl Seen {
    /// 用白字、深墨字各有多難讀：`0.0` 為清楚；夠清楚之後再好的部分只算一點點。
    pub(crate) fn cost(self) -> [f32; 2] {
        let short = |of: f32, c: f32| (of / c).log2().max(0.0);
        [(0, LIGHT_LOOKS, LIGHT_PART), (1, 1.0, 1.0)].map(|(at, looks, part)| {
            let c = self.firmed[at] * looks;
            short(READABLE, c)
                + 0.1 * short(ENOUGH, c)
                + HARD_TO_READ.1 * short(HARD_TO_READ.0, self.worst[at] * part)
                + LOST_PART * self.lost[at] / self.area.max(0.001)
        })
    }

    /// 兩段內容合在一起：以較差的一段為準。
    pub(crate) fn worse(self, other: Self) -> Self {
        let least = |a: [f32; 2], b: [f32; 2]| std::array::from_fn(|at| a[at].min(b[at]));
        Self {
            light: self.light.min(other.light),
            dark: self.dark.min(other.dark),
            firmed: least(self.firmed, other.firmed),
            worst: least(self.worst, other.worst),
            lost: std::array::from_fn(|at| self.lost[at] + other.lost[at]),
            area: self.area + other.area,
        }
    }

    /// 只有一種字色（`true` 為深墨字）連最難讀的一小塊都清楚，另一種會有字消失；其他情形為 `None`。
    pub(crate) fn only(self) -> Option<bool> {
        let [light, dark] = self.worst;
        if light >= ONLY.0 && dark < ONLY.1 {
            Some(false)
        } else if dark >= ONLY.0 && light < ONLY.1 {
            Some(true)
        } else {
            None
        }
    }

    /// 換成這種字色（`true` 為深墨字）不會比另一種難讀：整體與最難讀的一小塊都是。
    pub(crate) fn no_worse(self, dark: bool) -> bool {
        /// 差這麼多看不出來
        const SAME: f32 = 0.1;
        let (to, from) = (usize::from(dark), usize::from(!dark));
        [self.firmed, self.worst]
            .iter()
            .all(|c| c[to] + SAME >= c[from])
    }

    /// 白字最難讀的一小塊還差多少（`0.0..=1.0`）。
    pub(crate) fn lacks(self) -> f32 {
        ((LEAST_TEXT_CONTRAST - self.worst[0]) / (LEAST_TEXT_CONTRAST - 1.6)).clamp(0.0, 1.0)
    }

    /// 圖形的一部分（圓環）：只看整體，細小的一段看不清楚不影響數字。
    pub(crate) fn overall(self) -> Self {
        Self {
            worst: [ENOUGH; 2],
            lost: [0.0; 2],
            area: 0.0,
            ..self
        }
    }

    /// 次要文字要加濃多少（`0.0..=1.0`）：桌布雜亂或中等亮度時，兩種字色都不夠清楚。
    pub(crate) fn firm(self, dark_ink: bool) -> f32 {
        let plain = if dark_ink { self.dark } else { self.light };
        ((FIRM.0 - plain) / (FIRM.0 - FIRM.1)).clamp(0.0, 1.0)
    }
}

/// sRGB 編碼值換算成線性光的對照表；一張卡片要比較上千次，不逐次計算次方。
static LINEAR: std::sync::LazyLock<[f32; 257]> = std::sync::LazyLock::new(|| {
    std::array::from_fn(|at| {
        let v = f32::from(u16::try_from(at).unwrap_or(u16::MAX)) / 256.0;
        relative_luminance(ColorRgba::new(v, v, v, 1.0))
    })
});

/// 同 [`relative_luminance`]，查表內插（誤差小於 0.0001）。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn light_of(table: &[f32; 257], c: ColorRgba) -> f32 {
    let linear = |v: f32| {
        let at = v.clamp(0.0, 1.0) * 256.0;
        let low = (at as usize).min(255);
        lerp(table[low], table[low + 1], at - f32::from(low as u16))
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

/// 一段內容後方由桌布與卡片底色疊成的顏色、相對亮度與面積。
pub(crate) struct Under {
    cells: Vec<(ColorRgba, f32, f32)>,
    area: f32,
}

/// 收集一段內容後方的底色，之後可以比較好幾種顏色。
pub(crate) fn under(
    toned: &ThemePalette,
    tone: WidgetToneConfig,
    behind: impl FnOnce(&mut dyn FnMut(ColorRgba, f32)),
) -> Under {
    let tint = tint_alpha(toned, tone);
    let table = &*LINEAR;
    let (mut cells, mut total) = (Vec::new(), 0.0);
    behind(&mut |cell, area| {
        let under = mix_rgb(cell, toned.surface_bg, tint);
        cells.push((under, light_of(table, under), area));
        total += area;
    });
    Under { cells, area: total }
}

/// 一種顏色在一段內容後方的對比。
struct Contrast {
    /// `mean(1 / 對比⁴)`：看不清楚的那一小段影響最大
    overall: f32,
    worst: f32,
    /// 低於 [`HARD_TO_READ`] 的面積
    lost: f32,
}

impl Under {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn contrast(&self, ink: ColorRgba, part: f32) -> Contrast {
        /// 對比 `1.0..=ENOUGH` 分成幾階；只要最低的一成，不必排序。
        const STEPS: u16 = 100;
        let table = &*LINEAR;
        // 幾乎不透明的字與底色無關，亮度只算一次
        let solid = (ink.a >= 0.97).then(|| light_of(table, ink));
        let (mut sum, mut lost) = (0.0_f32, 0.0_f32);
        let mut areas = [0.0_f32; STEPS as usize + 1];
        for (under, base, area) in &self.cells {
            let shown = solid.unwrap_or_else(|| light_of(table, mix_rgb(*under, ink, ink.a)));
            let c = contrast_of(shown, *base).clamp(1.0, ENOUGH);
            let square = c * c;
            sum += area / (square * square);
            if c * part < HARD_TO_READ.0 {
                lost += area;
            }
            let step = (c - 1.0) / (ENOUGH - 1.0) * f32::from(STEPS);
            areas[(step as usize).min(usize::from(STEPS))] += area;
        }
        let mut left = self.area * WORST_PART;
        let worst = (0..=STEPS).zip(areas).find(|(_, area)| {
            left -= area;
            *area > 0.0 && left <= 0.0
        });
        Contrast {
            overall: (self.area / sum).sqrt().sqrt(),
            worst: worst.map_or(ENOUGH, |(step, _)| {
                lerp(1.0, ENOUGH, f32::from(step) / f32::from(STEPS))
            }),
            lost,
        }
    }

    /// 量一組內容；後方沒有桌布時為 `None`。
    pub(crate) fn seen(&self) -> Option<Seen> {
        if self.area <= 0.0 {
            return None;
        }
        let inks = [(&ON_DARK, LIGHT_PART), (&ON_LIGHT, 1.0)];
        let of = |t: &Tokens, alpha: f32, part: f32| self.contrast(with_alpha(t.ink, alpha), part);
        let [light, dark] = inks.map(|(t, part)| of(t, t.text_secondary.0, part).overall);
        let firm = inks.map(|(t, part)| of(t, t.text_primary.1, part));
        Some(Seen {
            light,
            dark,
            firmed: [firm[0].overall, firm[1].overall],
            worst: [firm[0].worst, firm[1].worst],
            lost: [firm[0].lost, firm[1].lost],
            area: self.area,
        })
    }

    /// 上面再疊一層底色。
    pub(crate) fn filled(&self, fill: ColorRgba) -> Self {
        let table = &*LINEAR;
        let cells = self.cells.iter().map(|(under, _, area)| {
            let under = over(*under, fill);
            (under, light_of(table, under), *area)
        });
        Self {
            cells: cells.collect(),
            area: self.area,
        }
    }

    /// 一種字色加到最濃時的整體對比與最難讀的一小塊；後方沒有桌布時為 `None`。
    pub(crate) fn reads(&self, dark_ink: bool) -> Option<[f32; 2]> {
        let tokens = if dark_ink { &ON_LIGHT } else { &ON_DARK };
        (self.area > 0.0).then(|| {
            let found = self.contrast(with_alpha(tokens.ink, tokens.text_primary.1), 1.0);
            [found.overall, found.worst]
        })
    }

    /// 文字要在 `tones` 裡往上換幾層，最難讀的那一小塊才夠清楚：
    /// 由淡到濃逐一試，都不夠時用最濃的。
    pub(crate) fn steps_up(&self, tones: &[ColorRgba]) -> usize {
        tones
            .iter()
            .position(|ink| self.contrast(*ink, 1.0).worst >= LEAST_TEXT_CONTRAST)
            .unwrap_or(tones.len().saturating_sub(1))
    }

    /// 量一段狀態文字；`status` 為 0 成功、1 警告、2 危險，`glyph` 為開頭 ▲▼ 的後方。
    pub(crate) fn status_seen(&self, status: usize, glyph: &Self) -> Option<StatusSeen> {
        (self.area > 0.0 && glyph.area > 0.0).then(|| {
            let [a, b, c] = STATUS[status];
            StatusSeen {
                text: STATUS[status].map(|color| self.contrast(color, 1.0).worst),
                glyph: [a, b, c, PALE_STATUS[status]].map(|c| glyph.contrast(c, 1.0).overall),
            }
        })
    }
}

/// 一段狀態文字用各種版本時的對比。
#[derive(Debug, Clone, Copy)]
pub(crate) struct StatusSeen {
    /// [`STATUS`] 三個版本：最難讀的那一小塊
    text: [f32; 3],
    /// 同上再加 [`PALE_STATUS`]：開頭的 ▲▼
    glyph: [f32; 4],
}

impl StatusSeen {
    /// 兩段合在一起：以較差的為準。
    pub(crate) fn worse(self, other: Self) -> Self {
        Self {
            text: std::array::from_fn(|v| self.text[v].min(other.text[v])),
            glyph: std::array::from_fn(|v| self.glyph[v].min(other.glyph[v])),
        }
    }
}

/// 一組內容裡某種狀態色的畫法。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StatusPick {
    /// [`STATUS`] 的哪一版
    version: usize,
    /// 整段文字都有顏色
    figure: bool,
    /// ▲▼ 用哪一版（`3` 為 [`PALE_STATUS`]）
    glyph: usize,
}

/// 同一欄的狀態文字各用哪種顏色：與字色同樣深淺的優先，其次是另一種。
///
/// 一欄裡只要有一段看不清楚，整欄的數字都用一般字色，不會有的有顏色、有的沒有；▲▼ 一律有顏色，看不清楚時換成同色相裡最清楚的一版。
pub(crate) fn status_picks(column: &[(bool, StatusSeen)]) -> Vec<StatusPick> {
    let best = |(dark_ink, seen): &(bool, StatusSeen)| {
        let order: [usize; 3] = if *dark_ink { [1, 2, 0] } else { [0, 1, 2] };
        let enough = order.into_iter().find(|v| seen.text[*v] >= STATUS_ENOUGH);
        let looks = |v: usize| seen.text[v] * if v == order[0] { OWN_LOOKS } else { 1.0 };
        enough.unwrap_or_else(|| {
            order
                .into_iter()
                .reduce(|a, b| if looks(b) > looks(a) { b } else { a })
                .unwrap_or(0)
        })
    };
    let figure = column
        .iter()
        .all(|entry| entry.1.text[best(entry)] >= STATUS_ENOUGH);
    column
        .iter()
        .map(|entry| {
            let (at, glyph) = (best(entry), entry.1.glyph);
            let clearest = |a: usize, b: usize| if glyph[b] > glyph[a] { b } else { a };
            StatusPick {
                version: at,
                figure,
                glyph: if glyph[at] >= GLYPH_ENOUGH {
                    at
                } else {
                    [0, 1, 2, 3].into_iter().fold(at, clearest)
                },
            }
        })
        .collect()
}

/// 替通透的卡片換上這裡的配色，整張同一種字色。`average` 為卡片後方桌布的平均色（`None` 為沒有桌布圖片）。
///
/// 主題預設與更不透明的卡片原樣傳回；高對比也不使用玻璃。
pub(crate) fn apply(
    toned: &ThemePalette,
    mode: ThemeMode,
    tone: WidgetToneConfig,
    average: Option<ColorRgba>,
) -> (ThemePalette, Option<TextShadow>) {
    card_ink(toned, tone, average, None).map_or((*toned, None), |dark_ink| {
        let status = std::array::from_fn(|at| {
            let under = average.unwrap_or(UNKNOWN);
            let under = self::under(toned, tone, |visit| visit(under, 1.0));
            let seen = under.status_seen(at, &under)?;
            status_picks(&[(dark_ink, seen)]).first().copied()
        });
        let choice = Choice {
            dark: dark_ink,
            firm: 0.0,
            status,
        };
        apply_ink(toned, mode, tone, average, average, &choice)
    })
}

/// 一組內容已經決定的字色。
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Choice {
    /// 深墨字
    pub dark: bool,
    /// 次要文字加濃的程度
    pub firm: f32,
    /// 成功、警告、危險的畫法；沒有用到的為 `None`
    pub status: [Option<StatusPick>; 3],
}

/// 同 [`apply`]，字色與次要文字的加濃已經由 [`card_ink`] 或 `ink_rows` 決定；`local` 為這一組內容後方的平均色，
/// 有意義的顏色依它調整明暗，陰影則依整張卡片的 `average`。
pub(crate) fn apply_ink(
    toned: &ThemePalette,
    mode: ThemeMode,
    tone: WidgetToneConfig,
    average: Option<ColorRgba>,
    local: Option<ColorRgba>,
    choice: &Choice,
) -> (ThemePalette, Option<TextShadow>) {
    let (dark_ink, firm) = (choice.dark, choice.firm);
    let clear = tone.clear_factor();
    let thin = 1.0 - tone.frost_factor();
    let average = average.unwrap_or(UNKNOWN);
    let tint_alpha = tint_alpha(toned, tone);
    let under = mix_rgb(local.unwrap_or(average), toned.surface_bg, tint_alpha);
    let tokens = if dark_ink { &ON_LIGHT } else { &ON_DARK };

    let mut out = *toned;
    if dark_ink != toned.has_dark_ink() {
        out = ThemePalette {
            surface_bg: toned.surface_bg,
            surface_bg_fallback: toned.surface_bg_fallback,
            surface_border: toned.surface_border,
            surface_edge_shadow: toned.surface_edge_shadow,
            shadow_alpha: toned.shadow_alpha,
            ..ThemePalette::for_mode(if dark_ink {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            })
        };
        // 使用者選的顏色與桌布取色不跟著換
        if tone.effective_strength() > 0.001
            || tone.accent_hue_deg.is_some()
            || matches!(mode, ThemeMode::Tinted)
        {
            out.accent = toned.accent;
        }
    }
    out.surface_bg.a = tint_alpha;
    out.surface_bg_fallback.a *= 1.0 - clear;

    let ink = |alpha: f32| with_alpha(tokens.ink, alpha);
    // 離開主題預設後很快換成這裡的字色，中途不會突然變色
    let blend = (thin * 4.0).min(1.0);
    for (slot, (calm, busy)) in [
        (&mut out.text_primary, tokens.text_primary),
        (&mut out.text_secondary, tokens.text_secondary),
        (&mut out.text_tertiary, tokens.text_tertiary),
    ] {
        *slot = toward(*slot, ink(lerp(calm, busy, firm)), blend);
    }
    out.gauge_track = toward(out.gauge_track, ink(tokens.track), blend);

    // 只屬於透明玻璃的部分：隨著毛玻璃出現淡出
    out.clear = clear;
    out.separator = toward(out.separator, ink(tokens.separator), clear);
    let [rest, hover, pressed] = tokens.button;
    out.button_bg = toward(out.button_bg, ink(rest), clear);
    out.button_hover_bg = toward(out.button_hover_bg, ink(hover), clear);
    out.button_pressed_bg = toward(out.button_pressed_bg, ink(pressed), clear);
    out.button_border = toward(out.button_border, ink(tokens.button_border), clear);
    out.chart_grid = Some(ink(tokens.grid));
    let shade = shade_of(average);
    out.shade = toward(out.shade, shade, clear);
    // 外框只剩一條內縮 0.5 DIP 的細線，外圍沒有投影；依使用者選的邊框強度，「無」就不畫
    let rim = tone.border.alpha_factor();
    out.surface_edge_shadow = toward(
        out.surface_edge_shadow,
        ink((tokens.border * rim).min(1.0)),
        clear,
    );
    out.surface_border.a *= 1.0 - clear;
    out.shadow_alpha *= 1.0 - clear;

    // 狀態色調到看得清楚；品牌色（coral、teal、purple、hues）只依字色換成深淺版本，不調淡，才認得出是哪一家
    let vivid = |c: ColorRgba| mix_rgb(c, legible(c, tokens.ink, under), blend);
    out.place = Some(AccentPlace::new(under, out.accent));
    for slot in [&mut out.accent, &mut out.water] {
        *slot = vivid(*slot);
    }
    let semantics = [
        SemanticColor::Success,
        SemanticColor::Warning,
        SemanticColor::Danger,
    ];
    let before = semantics.map(|s| out.resolve_text_semantic(s));
    let inks: [(ColorRgba, StatusInk); 3] = std::array::from_fn(|at| {
        let pick = choice.status[at].unwrap_or(StatusPick {
            version: usize::from(dark_ink),
            figure: true,
            glyph: usize::from(dark_ink),
        });
        let color = STATUS[at][pick.version.min(2)];
        let shown = |color: ColorRgba| toward(before[at], color, blend);
        let ink = if pick.figure {
            StatusInk {
                figure: shown(color),
                glyph: shown(color),
            }
        } else {
            let glyph = STATUS[at].get(pick.glyph).copied();
            StatusInk {
                figure: shown(out.text_primary),
                glyph: shown(glyph.unwrap_or(PALE_STATUS[at])),
            }
        };
        (color, ink)
    });
    // 圖形（走勢線、圓環）沒有字可以代替，一律保留顏色
    for (slot, (color, _)) in [&mut out.success, &mut out.warning, &mut out.danger]
        .into_iter()
        .zip(&inks)
    {
        *slot = mix_rgb(*slot, *color, blend);
    }
    out.status = Some(inks.map(|(_, ink)| ink));
    (out, text_shadow(dark_ink, shade, clear))
}

/// 語意色塊（圖示底、狀態標籤）的底色與細邊；沒有細邊時為 `None`。
pub(crate) fn plate(palette: &ThemePalette, color: ColorRgba) -> (ColorRgba, Option<ColorRgba>) {
    let clear = palette.clear;
    (
        with_alpha(color, lerp(FROSTED_PLATE, PLATE.0, clear)),
        (clear > 0.001 && !palette.high_contrast).then(|| with_alpha(color, PLATE.1 * clear)),
    )
}

/// 軌道（進度條、圓環）的粗細：透明時比填色略細。
pub(crate) fn track_width(palette: &ThemePalette, width: f32) -> f32 {
    width * (1.0 - TRACK_SLIM * palette.clear)
}

/// 走勢圖主、次線的粗細（DIP）。
pub(crate) fn chart_stroke(palette: &ThemePalette, primary: bool) -> f32 {
    if primary {
        lerp(1.75, 2.0, palette.clear)
    } else {
        lerp(1.4, 1.8, palette.clear)
    }
}

/// 沒有卡片底色時加重字重的程度，`0`（不加）到 [`HEAVIER_FULL`]。
///
/// 量測與繪製必須用同一個值，否則文字會超出版面算好的寬度。
pub(crate) type Heavier = u8;
/// 完全透明時的程度。
pub(crate) const HEAVIER_FULL: Heavier = 4;

/// 這種玻璃濃度要加重多少；高對比與不透明時為 `0`。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn heavier(theme: ThemeMode, tone: WidgetToneConfig) -> Heavier {
    if matches!(theme, ThemeMode::HighContrast) {
        return 0;
    }
    (tone.clear_factor() * f32::from(HEAVIER_FULL)).round() as Heavier
}

/// 會變動的數值（`58%`、`1.76 GB/s`、`2,110.00`、`12:30`）：數字與符號佔多數，且沒有中文。
fn is_figure(content: &str) -> bool {
    let (mut figures, mut others) = (0_u32, 0_u32);
    for c in content.chars().filter(|c| !c.is_whitespace()) {
        if !c.is_ascii() && !matches!(c, '°' | '−' | '–' | '℃' | '▲' | '▼') {
            return false;
        }
        if c.is_ascii_alphabetic() {
            others += 1;
        } else {
            figures += 1;
        }
    }
    figures >= others && content.chars().any(|c| c.is_ascii_digit())
}

/// 透明卡片的字重與等寬數字：加重一級，標籤最多到 Medium（500）、數值最多到 Semibold（600），
/// 原本更重的不變；數值一律使用等寬數字。
pub(crate) fn clear_type(
    heavier: Heavier,
    content: &str,
    weight: u16,
    tabular_nums: bool,
) -> (u16, bool) {
    if heavier == 0 {
        return (weight, tabular_nums);
    }
    let figure = is_figure(content);
    let cap = if figure { 600 } else { 500 };
    let step = 100 * u16::from(heavier.min(HEAVIER_FULL)) / u16::from(HEAVIER_FULL);
    ((weight + step).min(cap).max(weight), tabular_nums || figure)
}

/// 傳給中文字重校正的字重：一般卡片會把中文再減半級，透明卡片上則維持真正的 Medium。
pub(crate) fn clear_cjk_weight(heavier: Heavier, weight: u16) -> u16 {
    if heavier >= HEAVIER_FULL / 2 && (480..600).contains(&weight) {
        600
    } else {
        weight
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray(v: f32) -> ColorRgba {
        ColorRgba::new(v, v, v, 1.0)
    }

    fn at(mode: ThemeMode, glass_pct: u8, behind: ColorRgba) -> (ThemePalette, Option<TextShadow>) {
        let tone = WidgetToneConfig {
            glass_pct,
            ..WidgetToneConfig::default()
        };
        let toned = ThemePalette::for_mode(mode).apply_widget_tone_with_backdrop(
            mode,
            tone,
            Some(luma(behind)),
        );
        apply(&toned, mode, tone, Some(behind))
    }

    /// 看得清楚的維持原本的濃度，不清楚的一次只往上一層；都不夠時用最濃的。
    #[test]
    fn quiet_text_steps_up_only_as_far_as_needed() {
        let toned = ThemePalette::for_mode(ThemeMode::Dark);
        let clear = WidgetToneConfig {
            glass_pct: 0,
            ..WidgetToneConfig::default()
        };
        let levels = [ON_DARK.text_tertiary.0, ON_DARK.text_secondary.0, 1.0]
            .map(|a| ColorRgba::new(1.0, 1.0, 1.0, a));
        let steps = |v: f32| {
            let under = under(&toned, clear, |see| see(gray(v), 1.0));
            under.steps_up(&levels)
        };
        assert_eq!(steps(0.1), 0);
        assert_eq!(steps(0.95), 2);
        let all: Vec<usize> = (0..20_u8).map(|i| steps(f32::from(i) * 0.05)).collect();
        assert!(all.is_sorted() && all.contains(&1), "{all:?}");
        assert_eq!(under(&toned, clear, |_| {}).steps_up(&levels), 0);
        // 大半看得清楚，但有一小塊看不清楚：照樣換
        let part = under(&toned, clear, |see| {
            see(gray(0.1), 80.0);
            see(gray(0.6), 20.0);
        });
        assert_ne!(part.steps_up(&levels), 0);
    }

    /// 平均夠清楚、但有一小塊消失的一行：以最難讀的那一小塊為準。
    #[test]
    fn a_line_is_judged_by_its_worst_part() {
        let toned = ThemePalette::for_mode(ThemeMode::Dark);
        let clear = WidgetToneConfig {
            glass_pct: 0,
            ..WidgetToneConfig::default()
        };
        let seen = |cells: &[(f32, f32)]| {
            let under = under(&toned, clear, |see| {
                for (v, area) in cells {
                    see(gray(*v), *area);
                }
            });
            under.seen().expect("cells")
        };
        let dark = seen(&[(0.1, 100.0)]);
        let light = seen(&[(0.9, 100.0)]);
        let mixed = seen(&[(0.1, 85.0), (0.9, 15.0)]);
        assert_eq!((dark.only(), light.only()), (Some(false), Some(true)));
        assert_eq!(mixed.only(), None);
        assert!(mixed.lacks() > 0.9 && dark.lacks() <= 0.0);
        // 兩種字色都有一塊看不清楚：看得清楚的部分多的優先
        let [white, ink] = mixed.cost();
        assert!(white < ink);
        assert!(dark.worse(light).only().is_none());
        assert!(under(&toned, clear, |_| {}).seen().is_none());
    }

    #[test]
    fn the_quick_luminance_matches_the_exact_one() {
        for i in 0..=100_u8 {
            let v = f32::from(i) / 100.0;
            let c = ColorRgba::new(v, 1.0 - v, v * 0.5, 1.0);
            assert!((light_of(&LINEAR, c) - relative_luminance(c)).abs() < 1e-4);
        }
    }

    /// 加深的只有貼近字緣的一層：位置、模糊與散開的一層都不變。
    #[test]
    fn a_firmer_shadow_stays_thin() {
        let shadow = text_shadow(false, gray(0.1), 1.0).expect("shadow");
        assert_eq!(shadow.firmer(0.0), shadow);
        let firm = shadow.firmer(1.0);
        assert_eq!(firm.air, shadow.air);
        assert_eq!(
            (firm.contact.dy.to_bits(), firm.contact.sigma.to_bits()),
            (shadow.contact.dy.to_bits(), shadow.contact.sigma.to_bits())
        );
        assert!(firm.contact.color.a > shadow.contact.color.a && firm.contact.color.a < 0.7);
    }

    const MODES: [ThemeMode; 3] = [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted];

    #[test]
    fn the_average_behind_the_card_picks_one_polarity() {
        for mode in MODES {
            for (v, dark) in [
                (0.0, false),
                (0.3, false),
                (0.57, false),
                (0.59, true),
                (1.0, true),
            ] {
                let (palette, _) = at(mode, 0, gray(v));
                assert_eq!(palette.has_dark_ink(), dark, "{mode:?} {v}");
            }
        }
        // 亮度依 0.2126／0.7152／0.0722 加權：純綠算亮、純藍算暗
        assert!(
            at(ThemeMode::Dark, 0, ColorRgba::new(0.0, 1.0, 0.0, 1.0))
                .0
                .has_dark_ink()
        );
        assert!(
            !at(ThemeMode::Light, 0, ColorRgba::new(0.0, 0.0, 1.0, 1.0))
                .0
                .has_dark_ink()
        );
    }

    #[test]
    fn clear_cards_use_exactly_the_specified_inks_and_lines() {
        let same = |c: ColorRgba, rgb: ColorRgba, a: f32| {
            (c.r - rgb.r).abs() < 0.002
                && (c.g - rgb.g).abs() < 0.002
                && (c.b - rgb.b).abs() < 0.002
                && (c.a - a).abs() < 0.002
        };
        for mode in MODES {
            let (p, _) = at(mode, 0, gray(0.2));
            assert!(
                same(p.text_secondary, WHITE, 0.82),
                "{:?}",
                p.text_secondary
            );
            assert!(same(p.surface_edge_shadow, WHITE, 0.22));
            assert!((0.20..=0.28).contains(&p.gauge_track.a));
            assert!((0.20..=0.28).contains(&p.separator.a));
            let (p, _) = at(mode, 0, gray(0.9));
            assert!(same(p.text_primary, DARK_INK, 0.90), "{:?}", p.text_primary);
            assert!(same(p.text_secondary, DARK_INK, 0.68));
            assert!(same(p.surface_edge_shadow, DARK_INK, 0.14));
            assert!((0.14..=0.20).contains(&p.gauge_track.a));
            // 沒有底色、沒有外圍投影，也沒有第二條邊線
            assert!(p.surface_bg.a + p.shadow_alpha + p.surface_border.a < 0.001);
        }
    }

    #[test]
    fn the_shadow_takes_the_hue_of_the_wallpaper_and_is_never_black_or_brighter() {
        let blue = ColorRgba::new(0.30, 0.45, 0.80, 1.0);
        let shadow = at(ThemeMode::Dark, 0, blue).1.expect("shadow");
        let c = shadow.contact.color;
        let lightness = f32::midpoint(c.r.max(c.b), c.r.min(c.b));
        assert!((0.15..=0.20).contains(&lightness), "{c:?}");
        assert!(c.b > c.g && c.g > c.r, "色相與桌布相同");
        assert!((c.a - 0.34).abs() < 0.001);
        let air = shadow.air.expect("air");
        assert!((0.16..=0.20).contains(&air.color.a) && (12.0..=16.0).contains(&air.sigma));
        for v in [0.0, 0.08] {
            let c = at(ThemeMode::Dark, 0, gray(v))
                .1
                .expect("shadow")
                .contact
                .color;
            assert!(c.r >= 0.049 && c.r <= v.max(0.051), "{v} {c:?}");
        }
        // 深墨字只有一層亮光
        let glow = at(ThemeMode::Dark, 0, gray(0.9)).1.expect("glow");
        assert!(glow.air.is_none() && glow.contact.color.r > 0.99);
        assert!((glow.contact.color.a - 0.45).abs() < 0.001);
    }

    #[test]
    fn meaningful_colours_keep_their_hue_or_leave_it_to_the_glyph() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for v in [0.0, 0.2, 0.4, 0.55, 0.62, 0.8, 1.0] {
                let (p, _) = at(mode, 0, gray(v));
                for (semantic, line) in [
                    (SemanticColor::Danger, p.danger),
                    (SemanticColor::Success, p.success),
                ] {
                    let ink = p.status_ink(semantic).expect("status ink");
                    let contrast =
                        |c: ColorRgba| wcag_contrast_ratio(mix_rgb(gray(v), c, c.a), gray(v));
                    assert!(contrast(ink.figure) >= 2.9, "{mode:?} {v} {ink:?}");
                    let near = |a: ColorRgba, b: ColorRgba| {
                        (a.r - b.r).abs() + (a.g - b.g).abs() + (a.b - b.b).abs() < 0.01
                    };
                    assert!(near(ink.figure, p.text_primary) || near(ink.figure, line));
                }
                let (red, green) = (p.danger, p.success);
                assert!(
                    red.r > red.g + 0.2 && red.r > red.b + 0.2,
                    "{mode:?} {v} {red:?}"
                );
                assert!(
                    green.g > green.r + 0.1 && green.g > green.b + 0.05,
                    "{mode:?} {v} {green:?}"
                );
            }
        }
    }

    /// 漲跌在一欄裡一致：看不清楚時數字一起改用一般字色，▲▼ 還看得出來的留著顏色。
    #[test]
    fn change_figures_never_wash_out() {
        let seen = |text: [f32; 3], pale: f32| StatusSeen {
            text,
            glyph: [text[0], text[1], text[2], pale],
        };
        let picks = status_picks(&[
            (false, seen([4.0, 2.0, 1.4], 6.0)),
            (false, seen([5.0, 1.4, 1.1], 6.0)),
        ]);
        assert!(picks.iter().all(|p| p.figure && p.version == 0));
        // 亮色版不清楚、深色版清楚：改用深色版
        let picks = status_picks(&[(true, seen([1.4, 2.2, 3.6], 1.1))]);
        assert!(picks[0].version == 2 && picks[0].figure);
        let picks = status_picks(&[
            (false, seen([4.0, 2.0, 1.4], 6.0)),
            (false, seen([1.5, 1.3, 1.2], 2.4)),
            (false, seen([1.2, 1.3, 1.6], 1.1)),
        ]);
        assert!(picks.iter().all(|p| !p.figure));
        // 清楚的不變，其他的換成同色相裡最清楚的一版
        assert_eq!([picks[0], picks[1], picks[2]].map(|p| p.glyph), [0, 3, 2]);
    }

    /// ▲▼ 在任何底色上都看得出是紅是綠：不會變成白、黑或灰。
    #[test]
    fn a_direction_mark_never_loses_its_hue() {
        let hue = |c: ColorRgba| {
            let (most, least) = (c.r.max(c.g).max(c.b), c.r.min(c.g).min(c.b));
            let span = most - least;
            assert!(span / most > 0.3, "{c:?}");
            let turn = if c.r >= most {
                (c.g - c.b) / span
            } else if c.g >= most {
                2.0 + (c.b - c.r) / span
            } else {
                4.0 + (c.r - c.g) / span
            };
            turn * 60.0
        };
        let toned = ThemePalette::for_mode(ThemeMode::Dark);
        let clear = WidgetToneConfig {
            glass_pct: 0,
            ..WidgetToneConfig::default()
        };
        let levels = [0.0, 0.25, 0.5, 0.75, 1.0];
        let colors: Vec<ColorRgba> = levels
            .iter()
            .flat_map(|r| levels.map(|g| levels.map(|b| ColorRgba::new(*r, g, b, 1.0))))
            .flatten()
            .collect();
        for (at, first) in colors.iter().enumerate() {
            // 單純的底，以及一半一半的兩種顏色
            for second in [*first, colors[(at * 7 + 31) % colors.len()]] {
                let under = under(&toned, clear, |see| {
                    see(*first, 1.0);
                    see(second, 1.0);
                });
                for dark in [false, true] {
                    let status = [0, 1, 2].map(|status| {
                        let seen = under.status_seen(status, &under)?;
                        status_picks(&[(dark, seen)]).first().copied()
                    });
                    let choice = Choice {
                        dark,
                        firm: 1.0,
                        status,
                    };
                    let mode = ThemeMode::Dark;
                    let average = Some(mix_rgb(*first, second, 0.5));
                    let (p, _) = apply_ink(&toned, mode, clear, average, average, &choice);
                    let marks = p.status.expect("status").map(|ink| hue(ink.glyph));
                    assert!((95.0..=150.0).contains(&marks[0]), "{marks:?}");
                    assert!((25.0..=45.0).contains(&marks[1]), "{marks:?}");
                    assert!((-15.0..=15.0).contains(&marks[2]), "{marks:?}");
                    // 單純的底上一定看得清楚
                    let glyph = p.status.expect("status").map(|ink| ink.glyph);
                    if second == *first {
                        for glyph in glyph {
                            assert!(wcag_contrast_ratio(glyph, *first) >= 1.7, "{first:?}");
                        }
                    }
                }
            }
        }
    }

    /// 三層文字在兩種墨色、任何底色上都分得出來：強的更強，弱的仍看得清楚。
    #[test]
    fn three_tones_stay_apart_in_both_inks() {
        for dark in [false, true] {
            for firm in [0.0, 0.5, 1.0] {
                for v in [0.0, 0.2, 0.35, 0.45, 0.6, 0.75, 1.0] {
                    let choice = Choice {
                        dark,
                        firm,
                        ..Choice::default()
                    };
                    let tone = WidgetToneConfig {
                        glass_pct: 0,
                        ..WidgetToneConfig::default()
                    };
                    let base = ThemePalette::for_mode(ThemeMode::Dark);
                    let under = Some(gray(v));
                    let (p, _) = apply_ink(&base, ThemeMode::Dark, tone, under, under, &choice);
                    let [a, b, c] =
                        [p.text_primary, p.text_secondary, p.text_tertiary].map(|c| c.a);
                    assert!(a - b >= 0.09 && b - c >= 0.15, "{dark} {firm} {a} {b} {c}");
                    let see = |c: ColorRgba| wcag_contrast_ratio(mix_rgb(gray(v), c, c.a), gray(v));
                    // 選得到這種字色的底上，最淡的一層仍有基本的對比
                    if see(p.text_primary) >= READABLE {
                        assert!(see(p.text_tertiary) >= 2.0, "{dark} {firm} {v}");
                        assert!(see(p.text_primary) >= see(p.text_tertiary) * 1.4);
                    }
                }
            }
        }
    }

    #[test]
    fn every_step_of_the_slider_is_a_small_change() {
        // 同一種極性內，相鄰刻度的顏色與陰影都只差一點
        for mode in MODES {
            for v in [0.1, 0.9] {
                let mut last: Option<(ThemePalette, f32)> = None;
                for glass_pct in 0..=80 {
                    let (p, shadow) = at(mode, glass_pct, gray(v));
                    let depth = shadow.map_or(0.0, |s| s.contact.color.a);
                    if let Some((before, before_depth)) = last {
                        if before.has_dark_ink() == p.has_dark_ink() {
                            for (a, b) in [
                                (before.text_primary, p.text_primary),
                                (before.text_secondary, p.text_secondary),
                                (before.gauge_track, p.gauge_track),
                                (before.button_bg, p.button_bg),
                                (before.surface_edge_shadow, p.surface_edge_shadow),
                            ] {
                                assert!((a.a - b.a).abs() < 0.05, "{mode:?} {v} {glass_pct}");
                            }
                            assert!((before.surface_bg.a - p.surface_bg.a).abs() < 0.05);
                        }
                        assert!((before_depth - depth).abs() < 0.05);
                    }
                    last = Some((p, depth));
                }
            }
        }
    }

    #[test]
    fn default_opaque_and_high_contrast_cards_are_left_alone() {
        let wall = Some(gray(0.9));
        for glass_pct in [80, 90, 100] {
            let tone = WidgetToneConfig {
                glass_pct,
                ..WidgetToneConfig::default()
            };
            let base = ThemePalette::for_mode(ThemeMode::Dark);
            let (p, shadow) = apply(&base, ThemeMode::Dark, tone, wall);
            assert!(shadow.is_none() && p.clear < 0.001);
            assert_eq!(p.text_primary, base.text_primary);
            assert_eq!(heavier(ThemeMode::Dark, tone), 0);
        }
        let hc = ThemePalette::for_mode(ThemeMode::HighContrast);
        let clear = WidgetToneConfig {
            glass_pct: 0,
            ..WidgetToneConfig::default()
        };
        assert!(apply(&hc, ThemeMode::HighContrast, clear, wall).1.is_none());
        assert_eq!(heavier(ThemeMode::HighContrast, clear), 0);
        assert_eq!(heavier(ThemeMode::Light, clear), HEAVIER_FULL);
    }

    #[test]
    fn labels_become_medium_and_figures_semibold() {
        let full = |text: &str, weight: u16| clear_type(HEAVIER_FULL, text, weight, false);
        assert_eq!(full("記憶體", 400), (500, false));
        assert_eq!(full("CPU 使用率", 500), (500, false));
        assert_eq!(full("系統監控", 600), (600, false));
        assert_eq!(full("1.76 GB/s", 500), (600, true));
        assert_eq!(full("58%", 540), (600, true));
        assert_eq!(full("26°", 300), (400, true));
        assert_eq!(full("Claude Opus 5", 400), (500, false));
        assert_eq!(full("12月24日", 400), (500, false));
        assert_eq!(clear_type(2, "標籤", 400, false).0, 450);
        assert_eq!(clear_type(0, "58%", 400, false), (400, false));
    }
}
