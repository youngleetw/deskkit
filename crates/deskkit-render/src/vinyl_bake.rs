//! 黑膠唱片的點陣圖：細溝紋、兩道相對的反光與微微隆起的邊緣。
//!
//! 每個大小只算一次；轉動的只有中央的標籤，反光留在原處，和真的唱片在固定光線下一樣。

#![forbid(unsafe_code)]

/// 標籤直徑佔唱片的比例。
pub const LABEL_SHARE: f32 = 0.45;
/// 光來的方向（左上），已是單位向量。
const LIGHT: (f32, f32) = (-0.5, -0.866);
/// 曲目之間的空隙，半徑佔唱片半徑的比例。
const GAPS: [f32; 2] = [0.62, 0.79];

fn ramp(value: f32, from: f32, span: f32) -> f32 {
    ((value - from) / span).clamp(0.0, 1.0)
}

/// 距離圓心 `d` 像素、方向 `(ux, uy)` 的明度（`0..=255`）；`half` 為半徑。
fn shade(d: f32, half: f32, (ux, uy): (f32, f32)) -> f32 {
    let r = d / half;
    let px = 1.0 / half;
    let facing = ux.mul_add(LIGHT.0, uy * LIGHT.1);
    // 兩側對稱的反光：寬而淡的一層加上窄而亮的一層
    let along = facing.abs();
    let sheen = 0.34_f32.mul_add(along.powi(5), 0.66 * along.powi(26));

    let rim = (px * 2.0).max(0.03);
    let edge = (r - (1.0 - rim)) / rim;
    if edge > 0.0 {
        return 30.0_f32.mul_add(facing, 20.0_f32.mul_add(along.powi(4), 52.0));
    }
    if edge > -0.6 {
        return 11.0;
    }
    if r < LABEL_SHARE + 0.04 {
        return 14.0_f32.mul_add(sheen, 20.0);
    }
    // 溝紋至少 2.8 像素一圈，再細就會出現摩爾紋
    let pitch = (half * 0.017).max(2.8);
    let fine = (d / pitch * std::f32::consts::TAU).sin();
    let slow = 0.5_f32.mul_add(
        (r * 37.0).sin(),
        0.3_f32.mul_add((r * 83.0 + 1.3).sin(), 0.2 * (r * 19.0 + 0.6).sin()),
    );
    let base = if GAPS
        .iter()
        .any(|gap| (r - gap).abs() < (px * 0.6).max(0.008))
    {
        14.0
    } else {
        fine.mul_add(1.6_f32.mul_add(slow, 3.2), 3.5_f32.mul_add(slow, 22.0))
    };
    let fade = ramp(r, 0.46, 0.12) * ramp(-r, -0.965, 0.06).max(0.35);
    let glow = fine.mul_add(13.0, slow.mul_add(10.0, 74.0));
    (sheen * fade).mul_add(glow, base)
}

/// `side` 見方的唱片：BGRA、預乘透明度，圓以外全透明。
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn bake(side: u32) -> Vec<u8> {
    let half = side as f32 * 0.5;
    let mut out = Vec::with_capacity(side as usize * side as usize * 4);
    for y in 0..side {
        for x in 0..side {
            let (dx, dy) = (x as f32 + 0.5 - half, y as f32 + 0.5 - half);
            let d = dx.hypot(dy).max(0.001);
            let cover = (half - d).clamp(0.0, 1.0);
            let light = shade(d, half, (dx / d, dy / d)).clamp(0.0, 250.0);
            let of = |v: f32| (v * cover).round() as u8;
            // 帶一點點冷色，和純黑的陰影分得開
            out.extend([of(light.mul_add(1.04, 1.0)), of(light), of(light)]);
            out.push((cover * 255.0).round() as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(disc: &[u8], side: usize, x: usize, y: usize) -> [u8; 4] {
        let at = (y * side + x) * 4;
        [disc[at], disc[at + 1], disc[at + 2], disc[at + 3]]
    }

    #[test]
    fn only_the_disc_is_painted_and_it_is_dark() {
        for side in [78_u32, 192, 352] {
            let disc = bake(side);
            let n = side as usize;
            assert_eq!(disc.len(), n * n * 4);
            for (x, y) in [(0, 0), (n - 1, 0), (0, n - 1), (n - 1, n - 1)] {
                assert_eq!(pixel(&disc, n, x, y), [0; 4]);
            }
            let solid: Vec<u32> = disc
                .chunks_exact(4)
                .filter(|p| p[3] == 255)
                .map(|p| u32::from(p[1]))
                .collect();
            let mean = solid.iter().sum::<u32>() / u32::try_from(solid.len()).unwrap_or(1);
            assert!((14..60).contains(&mean), "{side}: {mean}");
            // 預乘透明度：顏色不會大於透明度
            assert!(
                disc.chunks_exact(4)
                    .all(|p| p[0].max(p[1]).max(p[2]) <= p[3])
            );
        }
    }

    /// 反光在左上與右下兩側，另外兩側沒有。
    #[test]
    fn the_sheen_is_two_opposite_wedges() {
        let light = |ux: f32, uy: f32| {
            (60_u8..90)
                .map(|d| shade(f32::from(d), 100.0, (ux, uy)))
                .sum::<f32>()
                / 30.0
        };
        let (one, other) = (light(LIGHT.0, LIGHT.1), light(-LIGHT.0, -LIGHT.1));
        assert!((one - other).abs() < 0.01);
        assert!(one > light(-LIGHT.1, LIGHT.0) + 35.0);
    }
}
