//! 卡片後方桌布的明暗分布：透明玻璃直接透出銳利的桌布，文字顏色與可讀性保護要看「最不利的那一塊」，
//! 不能只看平均。
//!
//! 建立桌布快取時從縮小的原圖（未模糊）算一次小格統計，之後每張卡片只查表。

#![forbid(unsafe_code)]

/// 小格邊長（快取像素；快取為螢幕的 1/4，因此約為 32 個螢幕像素）。
const CELL_PX: u32 = 8;

/// 一塊桌布的亮度範圍（WCAG 相對亮度換回 sRGB 灰階，`0.0..=1.0`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BackdropRange {
    /// 最暗
    pub lo: f32,
    /// 平均
    pub mean: f32,
    /// 最亮
    pub hi: f32,
    /// 模糊之後的最暗與最亮（各小格平均值的範圍）
    pub soft: (f32, f32),
}

impl BackdropRange {
    /// 不知道後方是什麼（沒有桌布檔）：當成黑白都有。
    pub(crate) const UNKNOWN: Self = Self {
        lo: 0.0,
        mean: 0.5,
        hi: 1.0,
        soft: (0.0, 1.0),
    };

    /// 疊上 `amount` 的模糊桌布之後。模糊只抹平小格內的細節，整張卡片的明暗落差還在。
    pub(crate) fn softened(self, amount: f32) -> Self {
        let t = amount.clamp(0.0, 1.0);
        Self {
            lo: self.lo + (self.soft.0 - self.lo) * t,
            mean: self.mean,
            hi: self.hi + (self.soft.1 - self.hi) * t,
            soft: self.soft,
        }
    }
}

/// 整張桌布的小格統計。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BackdropGrid {
    cols: u32,
    rows: u32,
    /// 每格 `[最暗, 平均, 最亮]`
    cells: Vec<[u8; 3]>,
}

impl BackdropGrid {
    /// 由 BGRA 像素（`stride` 像素一列，從 `(left, top)` 起取 `width × height`）建立。
    pub(crate) fn from_bgra(
        pixels: &[u8],
        stride: u32,
        (left, top): (u32, u32),
        (width, height): (u32, u32),
    ) -> Self {
        let (cols, rows) = (width.div_ceil(CELL_PX), height.div_ceil(CELL_PX));
        let linear = linear_table();
        let mut cells = Vec::with_capacity((cols * rows) as usize);
        let mut luma: Vec<u8> = Vec::with_capacity((CELL_PX * CELL_PX) as usize);
        for row in 0..rows {
            for col in 0..cols {
                luma.clear();
                for y in (row * CELL_PX)..((row + 1) * CELL_PX).min(height) {
                    for x in (col * CELL_PX)..((col + 1) * CELL_PX).min(width) {
                        let at = ((top + y) as usize * stride as usize + (left + x) as usize) * 4;
                        if let Some(px) = pixels.get(at..at + 3) {
                            luma.push(gray_of(&linear, px[2], px[1], px[0]));
                        }
                    }
                }
                let sum: u32 = luma.iter().map(|v| u32::from(*v)).sum();
                let count = u32::try_from(luma.len()).unwrap_or(1).max(1);
                cells.push([
                    luma.iter().copied().min().unwrap_or(0),
                    u8::try_from(sum / count).unwrap_or(u8::MAX),
                    luma.iter().copied().max().unwrap_or(u8::MAX),
                ]);
            }
        }
        Self { cols, rows, cells }
    }

    /// 位置無法對應時（置中、並排）：每一格都當成整張桌布加上背景色的範圍。
    pub(crate) fn anywhere(mut self, [r, g, b]: [u8; 3]) -> Self {
        let edge = gray_of(&linear_table(), r, g, b);
        let whole = self.cells.iter().fold([edge; 3], |[lo, _, hi], [a, m, b]| {
            [lo.min(*a), *m, hi.max(*b)]
        });
        self.cells.fill(whole);
        self
    }

    /// 寫入磁碟快取時的長度。
    pub(crate) const fn byte_len(width: u32, height: u32) -> usize {
        (width.div_ceil(CELL_PX) * height.div_ceil(CELL_PX) * 3) as usize
    }

    pub(crate) fn bytes(&self) -> impl Iterator<Item = u8> + '_ {
        self.cells.iter().flatten().copied()
    }

    pub(crate) fn from_bytes(width: u32, height: u32, bytes: &[u8]) -> Self {
        Self {
            cols: width.div_ceil(CELL_PX),
            rows: height.div_ceil(CELL_PX),
            cells: bytes.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
        }
    }

    /// 矩形（快取像素：左、上、右、下）涵蓋的亮度範圍。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(crate) fn range(&self, left: f32, top: f32, right: f32, bottom: f32) -> BackdropRange {
        if self.cells.is_empty() {
            return BackdropRange::UNKNOWN;
        }
        let cell = |v: f32, count: u32| ((v.max(0.0) as u32) / CELL_PX).min(count - 1);
        let (c0, c1) = (cell(left, self.cols), cell(right - 0.01, self.cols));
        let (r0, r1) = (cell(top, self.rows), cell(bottom - 0.01, self.rows));
        let (mut lo, mut hi, mut sum, mut count) = (u8::MAX, 0_u8, 0_u32, 0_u32);
        let mut soft = (u8::MAX, 0_u8);
        for row in r0..=r1 {
            for col in c0..=c1 {
                let Some([a, m, b]) = self.cells.get((row * self.cols + col) as usize) else {
                    continue;
                };
                lo = lo.min(*a);
                hi = hi.max(*b);
                soft = (soft.0.min(*m), soft.1.max(*m));
                sum += u32::from(*m);
                count += 1;
            }
        }
        if count == 0 {
            return BackdropRange::UNKNOWN;
        }
        #[allow(clippy::cast_precision_loss)]
        let mean = sum as f32 / count as f32 / 255.0;
        BackdropRange {
            lo: f32::from(lo) / 255.0,
            mean,
            hi: f32::from(hi) / 255.0,
            soft: (f32::from(soft.0) / 255.0, f32::from(soft.1) / 255.0),
        }
    }
}

/// sRGB 位元組 → 線性亮度的查表。
fn linear_table() -> [f32; 256] {
    let mut table = [0.0; 256];
    for (v, slot) in (0_u8..=255).zip(table.iter_mut()) {
        let c = f32::from(v) / 255.0;
        *slot = if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
    }
    table
}

/// 與這個顏色相對亮度相同的灰階。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
#[allow(clippy::many_single_char_names)]
fn gray_of(linear: &[f32; 256], r: u8, g: u8, b: u8) -> u8 {
    let y = 0.2126 * linear[usize::from(r)]
        + 0.7152 * linear[usize::from(g)]
        + 0.0722 * linear[usize::from(b)];
    let v = if y <= 0.003_130_8 {
        y * 12.92
    } else {
        1.055 * y.powf(1.0 / 2.4) - 0.055
    };
    (v * 255.0).round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, at: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let [r, g, b] = at(x, y);
                out.extend_from_slice(&[b, g, r, 255]);
            }
        }
        out
    }

    #[test]
    fn a_bright_spot_counts_only_where_it_is() {
        // 左半全黑、右半有一塊白
        let px = image(64, 32, |x, y| {
            if (40..56).contains(&x) && (8..24).contains(&y) {
                [255; 3]
            } else {
                [0; 3]
            }
        });
        let grid = BackdropGrid::from_bgra(&px, 64, (0, 0), (64, 32));
        let dark = grid.range(0.0, 0.0, 32.0, 32.0);
        assert!(dark.hi < 0.01 && dark.mean < 0.01);
        let mixed = grid.range(32.0, 0.0, 64.0, 32.0);
        assert!(mixed.lo < 0.01 && mixed.hi > 0.99);
        assert!(mixed.mean > 0.2 && mixed.mean < 0.8);
        let soft = mixed.softened(1.0);
        assert!(soft.hi <= mixed.hi && soft.lo >= mixed.lo);
    }

    #[test]
    fn gray_matches_perceived_luminance() {
        let table = linear_table();
        assert_eq!(gray_of(&table, 128, 128, 128), 128);
        assert!(gray_of(&table, 0, 255, 0) > gray_of(&table, 255, 0, 0));
        assert!(gray_of(&table, 255, 0, 0) > gray_of(&table, 0, 0, 255));
    }

    #[test]
    fn positions_outside_the_wallpaper_use_the_nearest_edge() {
        let px = image(32, 32, |x, _| if x < 16 { [0; 3] } else { [255; 3] });
        let grid = BackdropGrid::from_bgra(&px, 32, (0, 0), (32, 32));
        assert!(grid.range(500.0, 0.0, 540.0, 20.0).lo > 0.99);
        assert_eq!(
            BackdropGrid::default().range(0.0, 0.0, 9.0, 9.0),
            BackdropRange::UNKNOWN
        );
    }
}
