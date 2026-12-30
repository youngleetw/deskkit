//! 月亮的一張圖：把月球正面的照片當成球面，依月相打光，算成一張有透明度的點陣圖。
//!
//! 照片取自 NASA 科學視覺化工作室的 CGI Moon Kit（見 `docs/THIRD_PARTY_ASSETS.md`），已換成由地球看去的
//! 正射投影：上半是反照率、下半是高度，高度用來在明暗交界打出隕石坑的影子。
//! 只在大小、月相或深淺色改變時算一次，結果由呼叫端保存。

#![forbid(unsafe_code)]
// 沒有 FMA 指令的目標上 `mul_add` 是函式呼叫，逐像素計算會慢好幾倍
#![allow(clippy::suboptimal_flops)]

/// 照片的邊長（像素）；整張圖是 `TEXTURE_SIDE × 2·TEXTURE_SIDE`。
pub(crate) const TEXTURE_SIDE: usize = 512;
/// 小於這麼多像素時看不出隕石坑的影子，只留明暗。
const RELIEF_FROM_PX: usize = 90;

/// 月牙最少要有的寬度（像素），以及佔直徑的比例；取較大的一個。
/// 靠近明暗交界的一半偏暗，看起來亮的部分約只有這裡的一半。
const CRESCENT_PX: f32 = 4.0;
const CRESCENT_SHARE: f32 = 0.02;
/// 照亮不到這麼多時寫成 0%，照新月畫。
const NEW_MOON_LIT: f32 = 0.005;
/// 照亮超過這麼多的月牙一律照實畫。
const THIN_LIT: f32 = 0.03;

/// 一層照片：`(邊長, 反照率, 高度)`。
type Level = (usize, Vec<u8>, Vec<u8>);

/// 縮小一半、再一半……的照片：小月亮由大小相近的一層取樣，才不會變成雜點。
pub(crate) struct Surface {
    levels: Vec<Level>,
}

impl Surface {
    /// 由灰階照片建立；尺寸不對時為 `None`。
    pub(crate) fn new(gray: &[u8]) -> Option<Self> {
        let plane = TEXTURE_SIDE * TEXTURE_SIDE;
        if gray.len() != plane * 2 {
            return None;
        }
        // 月海更深、高地更亮；先算好，每次打光時不必再算
        let albedo = gray[..plane].iter().map(|v| contrast(*v)).collect();
        let mut levels: Vec<Level> = vec![(TEXTURE_SIDE, albedo, gray[plane..].to_vec())];
        while let Some((side, albedo, height)) = levels.last().filter(|(side, ..)| *side > 32) {
            let next = side / 2;
            let half = |from: &[u8]| -> Vec<u8> {
                (0..next * next)
                    .map(|at| {
                        let row = at / next * 2 * side + at % next * 2;
                        let four = [row, row + 1, row + side, row + side + 1];
                        let sum: u16 = four.iter().map(|at| u16::from(from[*at])).sum();
                        u8::try_from((sum + 2) / 4).unwrap_or(u8::MAX)
                    })
                    .collect()
            };
            let smaller = (next, half(albedo), half(height));
            levels.push(smaller);
        }
        Some(Self { levels })
    }

    fn level(&self, side_px: usize) -> &Level {
        self.levels
            .iter()
            .rev()
            .find(|(side, ..)| *side >= side_px)
            .unwrap_or(&self.levels[0])
    }
}

/// 反照率的上限；存成位元組時除以它。
const BRIGHTEST: f32 = 1.24;

fn contrast(albedo: u8) -> u8 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let tone = ((f32::from(albedo) / 255.0).powf(1.45) * 255.0 + 0.5) as u8;
    tone
}

/// `(x, y)`（`-1.0..=1.0`，北方為負）處的雙線性取樣，`0.0..=1.0`。
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn sample(plane: &[u8], side: usize, x: f32, y: f32) -> f32 {
    let last = side - 2;
    let spot = |v: f32| (f32::midpoint(v, 1.0) * side as f32 - 0.5).clamp(0.0, last as f32 + 0.999);
    let (x, y) = (spot(x), spot(y));
    let (left, top) = (x as usize, y as usize);
    let (fx, fy) = (x - left as f32, y - top as f32);
    let at = |i: usize| f32::from(plane[i]);
    let row = |i: usize| (at(i + 1) - at(i)) * fx + at(i);
    let (above, below) = (row(top * side + left), row((top + 1) * side + left));
    ((below - above) * fy + above) / 255.0
}

/// 卡片的深淺：決定夜側的樣子。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Ground {
    /// 深色卡片與深色桌布上的透明卡片
    Dark,
    /// 淺色卡片
    Light,
}

fn smooth(from: f32, to: f32, v: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 太陽的方向 `(x, z)`。眉月與殘月不到一像素寬時看不出亮邊，加寬到剛好看得見。
fn sun(phase: f32, diameter: f32) -> (f32, f32) {
    let (sin, cos) = (phase * std::f32::consts::TAU).sin_cos();
    // 月牙中央的寬度剛好是直徑乘上照亮的比例
    let lit = (1.0 - cos) * 0.5;
    let least = (CRESCENT_PX / diameter).clamp(CRESCENT_SHARE, THIN_LIT);
    if !(NEW_MOON_LIT..least).contains(&lit) {
        return (sin, -cos);
    }
    let cos = 1.0 - 2.0 * least;
    ((1.0 - cos * cos).sqrt().copysign(sin), -cos)
}

/// 算出 `side_px` 見方的月亮，預乘透明度的 BGRA。
///
/// `surface` 為 `None` 時是乾淨的月相（很小的月亮用）。`phase` 為 0 朔、0.5 望；`tilt_deg` 順時針轉動整個月面。
#[allow(clippy::cast_precision_loss)]
pub(crate) fn bake(
    surface: Option<&Surface>,
    side_px: usize,
    phase: f32,
    tilt_deg: f32,
    ground: Ground,
) -> Vec<u8> {
    let radius = side_px as f32 * 0.5;
    let (tilt_sin, tilt_cos) = tilt_deg.to_radians().sin_cos();
    let (sun_x, sun_z) = sun(phase, side_px as f32);
    // 細月牙的陽光都是斜射：曝光隨照亮的比例調整，才不會只剩一條灰線
    let softness = 0.04 + 0.12 * (1.0 + sun_z) * 0.5;
    let level = surface.map(|s| s.level(side_px));
    let relief = level.filter(|_| side_px >= RELIEF_FROM_PX);
    let night = Night::of(ground);
    let mut pixels = Vec::with_capacity(side_px * side_px * 4);
    for row in 0..side_px {
        for column in 0..side_px {
            let across = (column as f32 + 0.5 - radius) / radius;
            let down = (row as f32 + 0.5 - radius) / radius;
            let distance = (across * across + down * down).sqrt();
            let edge = ((1.0 - distance) * radius).clamp(0.0, 1.0);
            if edge <= 0.0 {
                pixels.extend([0; 4]);
                continue;
            }
            // 轉回月面自己的方向；邊緣的像素取剛好在球面上的點
            let pull = if distance > 0.995 {
                0.995 / distance
            } else {
                1.0
            };
            let x = (across * tilt_cos + down * tilt_sin) * pull;
            let y = (down * tilt_cos - across * tilt_sin) * pull;
            let z = (1.0 - x * x - y * y).max(0.0).sqrt();
            let albedo = level.map_or(0.92, |(side, albedo, _)| {
                BRIGHTEST * sample(albedo, *side, x, y)
            });
            let mut facing = x * sun_x + z * sun_z;
            if let Some((side, _, height)) = relief {
                // 坡面朝向太陽的一側較亮；離明暗交界越遠越不明顯
                let step = 2.0 / *side as f32;
                let slope = sample(height, *side, x + step, y) - sample(height, *side, x - step, y);
                let strength = 1.25 * smooth(0.10, 0.45, z) * (1.0 - facing.abs()).powi(2);
                facing -= slope * strength * sun_x;
            }
            // 夜側邊緣約一像素的亮線：新月前後仍看得出整個月面
            let rim = 1.0 - smooth(1.0, 2.4, (1.0 - distance) * radius);
            pixels.extend(shade(albedo, facing, softness, z, night, edge, rim));
        }
    }
    pixels
}

/// 夜側的樣子。
#[derive(Clone, Copy)]
struct Night {
    color: [f32; 3],
    /// 不透明度
    thin: f32,
    /// 邊緣亮線多加的不透明度
    rim: f32,
    /// 日側最暗的程度
    floor: f32,
    /// 日側的亮度倍率
    gain: f32,
    /// 日側邊緣壓暗的程度
    outline: f32,
}

impl Night {
    /// 深色卡片的夜側是淡淡的地球反照。淺色卡片上夜側是深石板色、日側接近白，
    /// 小月亮也一眼分得出盈虧；日側和卡片一樣亮，用淡淡的邊緣分開。
    const fn of(ground: Ground) -> Self {
        match ground {
            Ground::Dark => Self {
                color: [0.52, 0.57, 0.66],
                thin: 0.34,
                rim: 0.36,
                floor: 0.30,
                gain: 1.0,
                outline: 0.0,
            },
            Ground::Light => Self {
                color: [0.27, 0.295, 0.36],
                thin: 0.80,
                rim: 0.0,
                floor: 0.86,
                gain: 1.08,
                outline: 0.14,
            },
        }
    }
}

/// 一個像素：反照率、太陽的高度（正弦）、交界的柔和程度、球面朝向觀察者的程度與離邊緣多近。
fn shade(
    albedo: f32,
    facing: f32,
    softness: f32,
    z: f32,
    night: Night,
    edge: f32,
    rim: f32,
) -> [u8; 4] {
    // 月面反射的特性：離開交界不遠就很亮，望月幾乎一樣亮，只有邊緣稍暗
    let sunlit = (facing + 0.012).max(0.0);
    let light = (1.0 + softness) * sunlit / (sunlit + softness);
    let round = 0.74 + 0.26 * z.sqrt();
    let day = smooth(0.0, 0.62, light);
    // 夜側也看得出月海；交界處由夜側的顏色過渡，不留一圈黑邊
    let glow = 0.60 + 0.52 * albedo;
    let lit = (albedo * round * ((1.0 - night.floor) * light + night.floor)).clamp(0.0, 1.0);
    let lit = (lit * night.gain).min(1.0) * (1.0 - night.outline * rim);
    let color = mix(
        night.color.map(|c| c * glow),
        [1.0, 0.985, 0.955].map(|c| c * lit),
        day,
    );
    let thin = night.thin + night.rim * rim;
    let alpha = (1.0 - thin) * day + thin;
    let cover = alpha * edge;
    let byte = |v: f32| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let byte = ((v * cover).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        byte
    };
    [byte(color[2]), byte(color[1]), byte(color[0]), byte(1.0)]
}

fn mix(from: [f32; 3], to: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| (to[i] - from[i]) * t + from[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 亮的像素佔整個圓的比例。
    fn lit_share(phase: f32, right_half: bool) -> f32 {
        let side = 64;
        let pixels = bake(None, side, phase, 0.0, Ground::Dark);
        let (mut lit, mut all) = (0.0, 0.0);
        for (at, p) in pixels.chunks(4).enumerate() {
            if right_half == (at % side >= side / 2) && p[3] > 0 {
                all += 1.0;
                lit += f32::from(u8::from(p[3] > 200));
            }
        }
        lit / all
    }

    #[test]
    fn the_lit_side_follows_the_phase() {
        assert!(lit_share(0.0, true) < 0.01 && lit_share(0.0, false) < 0.01);
        assert!(lit_share(0.5, true) > 0.93 && lit_share(0.5, false) > 0.93);
        // 上弦亮右邊、下弦亮左邊
        assert!(lit_share(0.25, true) > 0.85 && lit_share(0.25, false) < 0.02);
        assert!(lit_share(0.75, false) > 0.85 && lit_share(0.75, true) < 0.02);
    }

    /// 淺色卡片上的細月牙：最亮的一圈明顯比夜側亮。
    #[test]
    fn a_thin_crescent_stands_out_on_a_light_card() {
        let side = 200;
        let pixels = bake(None, side, 0.09, 0.0, Ground::Light);
        let shown = |column: usize| {
            let p = &pixels[(side / 2 * side + column) * 4..][..4];
            f32::from(p[1]) + (255.0 - f32::from(p[3])) * 0.87
        };
        let lit = (side * 9 / 10..side).map(shown);
        // 圓外是卡片本身，只看圓內
        let lit = lit.take(side / 10 - 3).fold(0.0, f32::max);
        assert!(lit > shown(side / 2) * 1.35, "{lit} {}", shown(side / 2));
    }

    /// 淺色卡片上的弦月：不論大小，日側都比夜側亮一倍以上，邊緣也和卡片分得開。
    #[test]
    fn the_two_sides_are_far_apart_on_a_light_card() {
        for side in [24, 40, 200] {
            let pixels = bake(None, side, 0.25, 0.0, Ground::Light);
            let shown = |column: usize| {
                let p = &pixels[(side / 2 * side + column) * 4..][..4];
                f32::from(p[1]) + (255.0 - f32::from(p[3])) * 0.96
            };
            let (night, day) = (shown(side / 4), shown(side * 3 / 4));
            assert!(day > night * 2.0, "{side}: {day} {night}");
            assert!(shown(side - 2) < 225.0, "{side}: {}", shown(side - 2));
        }
    }

    /// 深色卡片上的新月：整個月面看得見，邊緣比中央亮，但不像被照亮。
    #[test]
    fn a_new_moon_is_still_a_disc_on_a_dark_card() {
        let side = 200;
        let pixels = bake(None, side, 0.0, 0.0, Ground::Dark);
        let alpha = |column: usize| pixels[(side / 2 * side + column) * 4 + 3];
        let (middle, rim) = (alpha(side / 2), alpha(1));
        assert!(
            middle > 80 && rim > middle + 30 && rim < 185,
            "{middle} {rim}"
        );
    }

    /// 照亮 1% 的眉月與殘月：亮的一側看得到一條亮邊，另一側沒有；朔則兩側都沒有。
    #[test]
    fn a_one_percent_crescent_has_a_visible_bright_edge() {
        for side in [120, 240, 400] {
            let bright = |phase: f32| {
                let pixels = bake(None, side, phase, 0.0, Ground::Dark);
                let row = &pixels[side / 2 * side * 4..][..side * 4];
                let count = |half: &[u8]| half.chunks(4).filter(|p| p[1] > 130).count();
                (count(&row[..side * 2]), count(&row[side * 2..]))
            };
            assert_eq!(bright(0.0), (0, 0), "{side}");
            let (young, old) = (bright(0.033), bright(0.967));
            assert!(young.0 == 0 && young.1 >= 2, "{side}: {young:?}");
            assert!(old.1 == 0 && old.0 >= 2, "{side}: {old:?}");
        }
    }

    #[test]
    fn turning_the_moon_over_swaps_the_sides() {
        let upright = bake(None, 40, 0.25, 0.0, Ground::Dark);
        let turned = bake(None, 40, 0.75, 180.0, Ground::Dark);
        let off = upright.iter().zip(&turned);
        assert!(off.clone().all(|(a, b)| a.abs_diff(*b) <= 2));
    }

    #[test]
    fn nothing_is_painted_outside_the_disc_and_alpha_stays_premultiplied() {
        for ground in [Ground::Dark, Ground::Light] {
            let pixels = bake(None, 50, 0.4, 0.0, ground);
            assert_eq!(pixels.len(), 50 * 50 * 4);
            assert_eq!(pixels[..4], [0; 4]);
            assert!(pixels.chunks(4).all(|p| p[..3].iter().all(|v| *v <= p[3])));
        }
        assert!(Surface::new(&[0; 10]).is_none());
    }
}
