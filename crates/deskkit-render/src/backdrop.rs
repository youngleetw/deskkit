//! 卡片後方桌布的平均色：透明玻璃的字色（亮或暗）與文字陰影的顏色都由它決定。
//!
//! 建立桌布快取時從縮小的原圖（未模糊）在 CPU 上算一次小格平均，之後每張卡片只查表，
//! 繪製時不必從 GPU 讀回任何像素。

#![forbid(unsafe_code)]

use deskkit_common::ColorRgba;

/// 小格邊長（快取像素；快取為螢幕的 1/4，因此約為 16 個螢幕像素，和一行文字差不多高）。
const CELL_PX: u32 = 4;

/// 整張桌布的小格平均色。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BackdropGrid {
    cols: u32,
    rows: u32,
    /// 每格的平均 `[r, g, b]`（桌布檔裡的 sRGB 編碼值，不換算成線性光）
    cells: Vec<[u8; 3]>,
}

/// 四捨五入的平均。
fn mean(sum: u32, count: u32) -> u8 {
    u8::try_from((sum + count / 2) / count.max(1)).unwrap_or(u8::MAX)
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
        let mut cells = Vec::with_capacity((cols * rows) as usize);
        for row in 0..rows {
            for col in 0..cols {
                let (mut sum, mut count) = ([0_u32; 3], 0_u32);
                for y in (row * CELL_PX)..((row + 1) * CELL_PX).min(height) {
                    for x in (col * CELL_PX)..((col + 1) * CELL_PX).min(width) {
                        let at = ((top + y) as usize * stride as usize + (left + x) as usize) * 4;
                        if let Some([b, g, r]) = pixels.get(at..at + 3) {
                            for (total, v) in sum.iter_mut().zip([r, g, b]) {
                                *total += u32::from(*v);
                            }
                            count += 1;
                        }
                    }
                }
                cells.push(sum.map(|total| mean(total, count)));
            }
        }
        Self { cols, rows, cells }
    }

    /// 位置無法對應時（置中、並排）：每一格都當成整張桌布與背景色的平均。
    pub(crate) fn anywhere(mut self, background: [u8; 3]) -> Self {
        let count = u32::try_from(self.cells.len()).unwrap_or(1).max(1);
        let mut whole = [0_u32; 3];
        for cell in &self.cells {
            for (total, v) in whole.iter_mut().zip(cell) {
                *total += u32::from(*v);
            }
        }
        let mut both = [0_u8; 3];
        for ((slot, total), edge) in both.iter_mut().zip(whole).zip(background) {
            *slot = u8::midpoint(mean(total, count), edge);
        }
        self.cells.fill(both);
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

    /// 逐一走訪矩形（快取像素：左、上、右、下）後方的小格與重疊面積；面積隨位置連續變化。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn each(
        &self,
        [left, top, right, bottom]: [f32; 4],
        mut visit: impl FnMut(ColorRgba, f32),
    ) {
        if self.cells.is_empty() {
            return;
        }
        // 每一欄（列）與範圍重疊的長度；完全在桌布之外時取最近的一格
        let spans = |from: f32, to: f32, count: u32| {
            let size = CELL_PX as f32;
            let end = count as f32 * size;
            let from = from.clamp(0.0, end - 1.0);
            let to = to.clamp(from + 1.0, end);
            let first = (from / size) as u32;
            let last = ((to - 0.001) / size) as u32;
            (first..=last.min(count - 1)).map(move |i| {
                let start = i as f32 * size;
                (i, (to.min(start + size) - from.max(start)).max(0.0))
            })
        };
        for (row, tall) in spans(top, bottom, self.rows) {
            for (col, wide) in spans(left, right, self.cols) {
                if let Some(cell) = self.cells.get((row * self.cols + col) as usize) {
                    let [r, g, b] = cell.map(|v| f32::from(v) / 255.0);
                    visit(ColorRgba::new(r, g, b, 1.0), tall * wide);
                }
            }
        }
    }

    /// 矩形（快取像素：左、上、右、下）後方的平均色；依重疊面積加權，拖移時連續變化。
    pub(crate) fn average(&self, rect: [f32; 4]) -> Option<ColorRgba> {
        let (mut sum, mut weight) = ([0.0_f32; 3], 0.0_f32);
        self.each(rect, |c, area| {
            for (total, v) in sum.iter_mut().zip([c.r, c.g, c.b]) {
                *total += v * area;
            }
            weight += area;
        });
        (weight > 0.0).then(|| {
            let [r, g, b] = sum.map(|total| total / weight);
            ColorRgba::new(r, g, b, 1.0)
        })
    }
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
    fn the_average_covers_only_the_pixels_behind_the_card() {
        let px = image(64, 32, |x, _| if x < 32 { [0; 3] } else { [200, 100, 50] });
        let grid = BackdropGrid::from_bgra(&px, 64, (0, 0), (64, 32));
        let left = grid.average([0.0, 0.0, 32.0, 32.0]).expect("left");
        assert!(left.r + left.g + left.b < 0.001);
        let right = grid.average([32.0, 0.0, 64.0, 32.0]).expect("right");
        assert!((right.r - 200.0 / 255.0).abs() < 0.001);
        assert!((right.g - 100.0 / 255.0).abs() < 0.001);
        assert!((right.b - 50.0 / 255.0).abs() < 0.001);
    }

    #[test]
    fn moving_the_card_changes_the_average_smoothly() {
        let px = image(128, 32, |x, _| if x < 64 { [0; 3] } else { [255; 3] });
        let grid = BackdropGrid::from_bgra(&px, 128, (0, 0), (128, 32));
        let mut last = 0.0;
        for step in 0_u8..=64 {
            let x = f32::from(step);
            let now = grid.average([x, 0.0, x + 64.0, 32.0]).expect("range").g;
            assert!(now >= last && now - last < 0.02, "{step}: {last} -> {now}");
            last = now;
        }
        assert!(last > 0.99);
    }

    #[test]
    fn positions_outside_the_wallpaper_use_the_nearest_edge() {
        let px = image(32, 32, |x, _| if x < 16 { [0; 3] } else { [255; 3] });
        let grid = BackdropGrid::from_bgra(&px, 32, (0, 0), (32, 32));
        assert!(grid.average([500.0, 0.0, 540.0, 20.0]).expect("edge").r > 0.99);
        assert_eq!(BackdropGrid::default().average([0.0, 0.0, 9.0, 9.0]), None);
        let loose = grid.anywhere([255; 3]);
        let any = loose.average([0.0, 0.0, 8.0, 8.0]).expect("any");
        assert!((any.r - 0.75).abs() < 0.01);
    }
}
