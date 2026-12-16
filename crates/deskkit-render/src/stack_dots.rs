//! Smart Stack 頁碼圓點的幾何（`FP-31`）：繪製與點擊共用同一份計算，確保「畫在哪就點得到哪」。
//!
//! 圓點畫在卡片**外側**右方（卡片間 16 DIP 間隙的正中，位於投影外擴邊內），底下襯一條半透明深色
//! 膠囊，與 iOS 的堆疊頁碼相同：不佔用內容空間、不會被誤認為內容的捲軸，任何桌布上都清楚。
//!
//! - 作用中的成員是膠囊（高 10 DIP），其餘是 4 DIP 圓點，相鄰一律隔 4 DIP（節奏均勻）；
//!   換頁時高度隨彈簧位置連續變化，膠囊平順地「流」到下一顆。
//! - 成員超過 [`VISIBLE_DOTS`] 個時，可見範圍是跟著作用中成員**連續**移動的視窗，
//!   兩端圓點縮小、淡出，表示「還有更多」。

#![forbid(unsafe_code)]

/// 最多同時顯示幾顆圓點。
pub const VISIBLE_DOTS: usize = 5;
/// 圓點直徑 (DIP)。
const DOT: f32 = 4.0;
/// 作用中膠囊高度 (DIP)。
const PILL: f32 = 10.0;
/// 相鄰圓點的間隔 (DIP)。
const GAP: f32 = 4.0;
/// 圓點中心距卡片右緣 (DIP)：襯底距自己的卡片 2 DIP、距隔壁卡片 6 DIP，一看就知道屬於哪一張。
pub const OUTSIDE_OFFSET: f32 = 6.0;
/// 襯底膠囊寬度 (DIP)：圓點四周各留 2 DIP。
pub const PLATTER_WIDTH: f32 = 8.0;
/// 襯底膠囊上下留白 (DIP)：與左右相同。
const PLATTER_PAD: f32 = 2.0;

/// 一顆圓點（卡片座標，DIP）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dot {
    /// 成員索引
    pub member: usize,
    /// 中心 y
    pub center_y: f32,
    /// 高度（圓點 = 直徑，作用中為膠囊高度）
    pub height: f32,
    /// 寬度縮放（兩端「還有更多」的圓點較小）
    pub scale: f32,
    /// 不透明度係數（視窗邊緣淡出）
    pub alpha: f32,
    /// 作用中程度（0 = 一般圓點、1 = 膠囊）
    pub emphasis: f32,
}

/// 頁碼整組的版面。
#[derive(Debug, Clone, PartialEq)]
pub struct DotLayout {
    /// 圓點中心 x
    pub center_x: f32,
    /// 襯底膠囊（左, 上, 右, 下）
    pub platter: (f32, f32, f32, f32),
    /// 各圓點
    pub dots: Vec<Dot>,
}

/// 成員 `m` 的高度：距作用中位置越近越接近膠囊。
fn member_height(m: usize, position: f32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let emphasis = (1.0 - (m as f32 - position).abs()).max(0.0);
    DOT + (PILL - DOT) * emphasis
}

/// 成員 `m` 的中心相對於成員 0 的中心的 y（依序累加高度與間隔）。
fn member_offset(m: usize, position: f32) -> f32 {
    let mut y = 0.0;
    for i in 0..m {
        y += member_height(i, position) * 0.5 + GAP + member_height(i + 1, position) * 0.5;
    }
    y
}

/// 小數索引處的高度（線性內插）。
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn height_at(index: f32, position: f32) -> f32 {
    let lo = index.floor().max(0.0) as usize;
    let t = index - lo as f32;
    let a = member_height(lo, position);
    let b = member_height(lo + 1, position);
    a + (b - a) * t
}

/// 小數索引處的 y（兩個整數成員之間線性內插，視窗連續滑動用）。
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn offset_at(index: f32, position: f32) -> f32 {
    let lo = index.floor().max(0.0) as usize;
    let t = index - lo as f32;
    let a = member_offset(lo, position);
    let b = member_offset(lo + 1, position);
    a + (b - a) * t
}

/// 計算頁碼版面。`position` 是作用中成員的（彈簧中）位置，`total` 是成員數。
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn layout(width_dip: f32, height_dip: f32, total: usize, position: f32) -> DotLayout {
    let total = total.max(1);
    let visible = total.min(VISIBLE_DOTS);
    let max_start = (total - visible) as f32;
    // 可見數為奇數：靜止時視窗一定從整數成員開始（作用中的在正中），只有換頁途中才連續滑動
    let start = (position - (visible as f32 - 1.0) * 0.5).clamp(0.0, max_start);
    let end = start + (visible as f32 - 1.0);
    // 以第一顆的上緣到最後一顆的下緣置中：襯底長度固定、上下留白對稱
    let first_edge = offset_at(start, position) - height_at(start, position) * 0.5;
    let last_edge = offset_at(end, position) + height_at(end, position) * 0.5;
    let top = (height_dip - (last_edge - first_edge)) * 0.5;
    let base = first_edge;
    let center_x = width_dip + OUTSIDE_OFFSET;
    let first = start.floor().max(0.0) as usize;
    let last = (end.ceil() as usize + 1).min(total - 1);
    let mut dots = Vec::with_capacity(last + 1 - first);
    for m in first..=last {
        let mf = m as f32;
        // 視窗外的部分淡出；視窗兩端（後面還有更多時）縮小
        let outside = (start - mf).max(mf - end).max(0.0);
        // 滑出視窗的圓點在半格內就淡出，而且位置夾在襯底內：換頁途中不會有白點跑到襯底外
        let alpha = (1.0 - 2.0 * outside).clamp(0.0, 1.0);
        if alpha <= 0.0 {
            continue;
        }
        // 「還有更多」：只在那一端外面真的還有成員時縮小端點
        let more_before = start > 0.0;
        let more_after = end < (total - 1) as f32;
        let near_start = more_before && mf - start < 1.0;
        let near_end = more_after && end - mf < 1.0;
        let edge_dist = if near_start || near_end {
            let d = if near_start { mf - start } else { end - mf };
            d.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let emphasis = (1.0 - (mf - position).abs()).max(0.0);
        dots.push(Dot {
            member: m,
            center_y: (top + member_offset(m, position) - base)
                .clamp(top + DOT * 0.5, top + (last_edge - first_edge) - DOT * 0.5),
            height: member_height(m, position),
            scale: 0.6 + 0.4 * edge_dist,
            alpha,
            emphasis,
        });
    }
    let platter = (
        center_x - PLATTER_WIDTH * 0.5,
        top - PLATTER_PAD,
        center_x + PLATTER_WIDTH * 0.5,
        top + (last_edge - first_edge) + PLATTER_PAD,
    );
    DotLayout {
        center_x,
        platter,
        dots,
    }
}

/// 只算襯底矩形（左, 上, 右, 下），不產生圓點清單（每幀更新點擊區用，不配置記憶體）。
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn platter(
    width_dip: f32,
    height_dip: f32,
    total: usize,
    position: f32,
) -> (f32, f32, f32, f32) {
    let total = total.max(1);
    let visible = total.min(VISIBLE_DOTS);
    let max_start = (total - visible) as f32;
    let start = (position - (visible as f32 - 1.0) * 0.5).clamp(0.0, max_start);
    let end = start + (visible as f32 - 1.0);
    let first_edge = offset_at(start, position) - height_at(start, position) * 0.5;
    let last_edge = offset_at(end, position) + height_at(end, position) * 0.5;
    let top = (height_dip - (last_edge - first_edge)) * 0.5;
    let center_x = width_dip + OUTSIDE_OFFSET;
    (
        center_x - PLATTER_WIDTH * 0.5,
        top - PLATTER_PAD,
        center_x + PLATTER_WIDTH * 0.5,
        top + (last_edge - first_edge) + PLATTER_PAD,
    )
}

/// 卡片座標 `(x, y)` 是否點在頁碼上；是的話回傳最接近的成員索引。
#[must_use]
pub fn member_at(
    width_dip: f32,
    height_dip: f32,
    total: usize,
    position: f32,
    x: f32,
    y: f32,
) -> Option<usize> {
    let l = layout(width_dip, height_dip, total, position);
    let (left, top, right, bottom) = l.platter;
    // 點擊範圍比襯底左右各寬 3 DIP，方便點中
    if x < left - 3.0 || x > right + 3.0 || y < top || y > bottom {
        return None;
    }
    l.dots
        .iter()
        .filter(|d| d.alpha >= 0.5)
        .min_by(|a, b| {
            (a.center_y - y)
                .abs()
                .partial_cmp(&(b.center_y - y).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|d| d.member)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_between_neighbours_are_even_at_rest() {
        let l = layout(160.0, 160.0, 3, 1.0);
        assert_eq!(l.dots.len(), 3);
        let edges: Vec<(f32, f32)> = l
            .dots
            .iter()
            .map(|d| (d.center_y - d.height * 0.5, d.center_y + d.height * 0.5))
            .collect();
        for pair in edges.windows(2) {
            assert!((pair[1].0 - pair[0].1 - GAP).abs() < 0.001);
        }
        assert!((l.dots[1].height - PILL).abs() < 0.001);
        // 整組垂直置中、在卡片外側
        let mid = f32::midpoint(edges[0].0, edges[2].1);
        assert!((mid - 80.0).abs() < 0.001);
        assert!((l.center_x - 166.0).abs() < 0.001);
    }

    #[test]
    fn the_platter_keeps_its_length_and_symmetric_padding() {
        let lengths: Vec<f32> = [0.0, 1.0, 2.0, 0.5]
            .iter()
            .map(|&p| {
                let l = layout(160.0, 160.0, 3, p);
                let first = &l.dots[0];
                let last = &l.dots[l.dots.len() - 1];
                let top_pad = first.center_y - first.height * 0.5 - l.platter.1;
                let bottom_pad = l.platter.3 - (last.center_y + last.height * 0.5);
                assert!((top_pad - bottom_pad).abs() < 0.01);
                l.platter.3 - l.platter.1
            })
            .collect();
        assert!(lengths.iter().all(|x| (x - lengths[0]).abs() < 0.01));
        // 只算襯底的版本與完整版面一致
        assert_eq!(
            platter(160.0, 160.0, 7, 3.4),
            layout(160.0, 160.0, 7, 3.4).platter
        );
    }

    #[test]
    fn the_window_slides_continuously_for_long_stacks() {
        let a = layout(160.0, 160.0, 10, 6.49);
        let b = layout(160.0, 160.0, 10, 6.51);
        let y = |l: &DotLayout, m: usize| {
            l.dots
                .iter()
                .find(|d| d.member == m)
                .map(|d| d.center_y)
                .unwrap_or_default()
        };
        // 跨過 .5 時沒有整組跳一格
        assert!((y(&a, 6) - y(&b, 6)).abs() < 0.5);
        // 靜止時畫剛好 5 顆、全部不透明；兩端外面還有成員時端點縮小
        let rest = layout(160.0, 160.0, 10, 5.0);
        assert_eq!(rest.dots.iter().filter(|d| d.alpha > 0.0).count(), 5);
        assert!(rest.dots.iter().all(|d| d.alpha >= 0.999));
        assert!(rest.dots.first().is_some_and(|d| d.scale < 0.99));
        assert!(rest.dots.last().is_some_and(|d| d.scale < 0.99));
        // 停在最後一個：最後一顆是真正的最後一個，不縮小
        let at_end = layout(160.0, 160.0, 10, 9.0);
        assert!(
            at_end
                .dots
                .last()
                .is_some_and(|d| d.member == 9 && d.scale > 0.99)
        );
        // 7 個停在第 4 個：兩端都還有，各縮一顆；5 個以內不縮
        let small = layout(160.0, 160.0, 5, 2.0);
        assert!(small.dots.iter().all(|d| d.scale > 0.99));
    }

    #[test]
    fn visible_dots_never_leave_the_platter() {
        for step in 0..=90 {
            #[allow(clippy::cast_precision_loss)]
            let position = step as f32 * 0.1;
            let l = layout(160.0, 160.0, 10, position);
            for d in l.dots.iter().filter(|d| d.alpha > 0.0) {
                let r = DOT * 0.5;
                assert!(d.center_y - r >= l.platter.1 - 0.01, "{position}");
                assert!(d.center_y + r <= l.platter.3 + 0.01, "{position}");
            }
        }
    }

    #[test]
    fn clicking_a_dot_selects_that_member() {
        let l = layout(160.0, 160.0, 3, 0.0);
        let last = l.dots[2].center_y;
        assert_eq!(member_at(160.0, 160.0, 3, 0.0, 168.0, last), Some(2));
        assert_eq!(member_at(160.0, 160.0, 3, 0.0, 150.0, last), None);
        assert_eq!(member_at(160.0, 160.0, 3, 0.0, 168.0, 5.0), None);
    }
}
