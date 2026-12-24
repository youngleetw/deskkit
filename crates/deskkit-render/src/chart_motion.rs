//! 即時走勢圖的平移動畫：新的一格資料從右邊滑進來，整條線往左移一格，刻度也一起漸變。
//!
//! 小工具每次只給「目前的」固定點數；這裡比對前後兩份資料，認出「往左移了幾格」，
//! 再用短暫的緩出動畫補上中間的位置。動畫只有約 0.36 秒，結束後不再重畫；
//! 認不出來（換了指標、停了很久）就直接顯示新的曲線。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_common::NO_SAMPLE;

/// 滑入一格的時間。
const SLIDE: Duration = Duration::from_millis(360);
/// 一次最多滑幾格；更多代表中間停了很久，直接跳到新的位置。
const MAX_SHIFT: usize = 4;
/// 每兩個資料點之間取樣幾段：平移中的曲線要維持原本的形狀。
const SAMPLES: usize = 4;
/// 少於這個點數不是即時走勢（例如只有幾天的股價）。
const MIN_POINTS: usize = 16;
/// 變化小於圖高的這個比例時看不出來，直接更新（閒置時整條線幾乎是平的，不必為它重畫）。
const VISIBLE: f32 = 0.02;
/// 自動刻度頂端的留白，與繪圖端一致。
const HEADROOM: f32 = 1.15;

/// 從 0 爬升到第一筆讀數分成幾格。
const RAMP: usize = 4;

/// 爬升的寬度（格）。
#[allow(clippy::cast_precision_loss)]
pub(crate) const fn ramp_width() -> f32 {
    RAMP as f32
}

/// 「還沒有資料」的點：帶負號，絕對值是要畫的高度（見 [`NO_SAMPLE`]）。
pub(crate) fn is_blank(v: f32) -> bool {
    v.is_sign_negative()
}

/// 補上由 0 平順爬升到第一筆讀數的幾個點，不出現垂直的一段。
///
/// 只是畫法：這些點仍帶負號，不是讀數。已經處理過的資料原樣傳回。
pub(crate) fn with_ramp(points: &[f32]) -> Vec<f32> {
    let mut out = points.to_vec();
    let Some(first) = points.iter().position(|v| !is_blank(*v)) else {
        return out;
    };
    if points[..first].iter().any(|v| *v != 0.0) {
        return out;
    }
    let height = points[first];
    for i in 1..=RAMP.min(first) {
        #[allow(clippy::cast_precision_loss)]
        let t = 1.0 - i as f32 / (RAMP + 1) as f32;
        out[first - i] = -(height * t * t);
    }
    out
}

/// 加上「還沒有資料」的記號。
fn marked(height: f32, blank: bool) -> f32 {
    if blank { -height.abs() } else { height.abs() }
}

/// 一條走勢線。
#[derive(Debug, Clone, Default)]
struct Line {
    /// 小工具給的資料
    raw: Vec<f32>,
    /// 要畫的曲線：前面補上爬升
    target: Vec<f32>,
    /// 動畫開始時畫面上的值，前面多出 `lead` 個已經要離開的點
    from: Vec<f32>,
}

/// 一張走勢圖的動畫狀態。
#[derive(Debug, Clone, Default)]
pub(crate) struct ChartMotion {
    lines: [Line; 2],
    /// `from` 比 `target` 多出的舊點數
    lead: usize,
    /// 動畫開始時還差幾格
    shift: f32,
    /// 頂端代表的值：動畫開始時與目標
    scale: (f32, f32),
    start: Option<Instant>,
}

/// 目前資料的刻度：自動縮放時為最大值加上留白，否則為 1。
fn scale_of(auto_scale: bool, primary: &[f32], secondary: &[f32]) -> f32 {
    if auto_scale {
        primary
            .iter()
            .chain(secondary)
            .copied()
            .filter(|v| v.is_finite())
            .fold(0.001, f32::max)
            * HEADROOM
    } else {
        1.0
    }
}

fn finite(points: &[f32]) -> Vec<f32> {
    points
        .iter()
        .map(|v| if v.is_finite() { *v } else { 0.0 })
        .collect()
}

/// 新資料相對於舊資料往左移了幾格，以及兩份資料的刻度比例。
fn shifted(old: [&[f32]; 2], new: [&[f32]; 2], fixed_scale: bool) -> Option<(usize, f32)> {
    let len = old[0].len();
    if len != new[0].len() || old[1].len() != new[1].len() {
        return None;
    }
    // 容許最新兩點不同：最後一格在滿一秒之前還會更新
    let misses = |shift: usize, ratio: f32| {
        let one = |old: &[f32], new: &[f32]| {
            old.iter()
                .skip(shift)
                .zip(new)
                .filter(|(a, b)| {
                    let a = **a * ratio;
                    (a - **b).abs() > 1e-4 * a.abs().max(b.abs()).max(1e-3) * 10.0
                })
                .count()
        };
        one(old[0], new[0]).max(one(old[1], new[1]))
    };
    let best = |ratio: &dyn Fn(usize) -> Option<f32>| {
        (0..=MAX_SHIFT)
            .filter_map(|shift| ratio(shift).map(|r| (misses(shift, r), shift, r)))
            .min_by_key(|(misses, shift, _)| (*misses, *shift))
            .filter(|(misses, ..)| *misses <= 2)
            .map(|(_, shift, r)| (shift, r))
    };
    if let Some(found) = best(&|_| Some(1.0)) {
        return Some(found);
    }
    // 小工具自己先除以刻度的走勢（兩張圖共用刻度）：峰值改變時整條線等比縮放
    fixed_scale
        .then(|| {
            best(&|shift| {
                let kept = old[0].get(shift..len.saturating_sub(2))?;
                let (at, top) = kept
                    .iter()
                    .copied()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(&b.1))?;
                (top > 0.01)
                    .then(|| new[0].get(at).map(|v| v / top))
                    .flatten()
                    .filter(|r| *r > 0.01 && *r < 100.0)
            })
        })
        .flatten()
}

/// 相鄰兩點最大的落差。
fn roughness(points: &[f32]) -> f32 {
    points
        .windows(2)
        .map(|w| (w[1].abs() - w[0].abs()).abs())
        .fold(0.0, f32::max)
}

/// 單調三次插值的切線（間距為 1）；與繪圖端 `monotone_tangents` 同一種曲線，動畫結束時形狀才不會跳一下。
fn tangents(points: &[f32]) -> Vec<f32> {
    let slopes: Vec<f32> = points.windows(2).map(|w| w[1] - w[0]).collect();
    (0..points.len())
        .map(|i| {
            let before = i.checked_sub(1).and_then(|j| slopes.get(j)).copied();
            match (before, slopes.get(i).copied()) {
                (Some(a), Some(b)) if a * b <= 0.0 => 0.0,
                (Some(a), Some(b)) => 2.0 * a * b / (a + b),
                (Some(a), None) | (None, Some(a)) => a,
                (None, None) => 0.0,
            }
        })
        .collect()
}

impl ChartMotion {
    /// 已經到位的曲線。[`Self::default`] 是還沒有資料的圖：前半段都是 0 的即時走勢會從全 0 開始滑進來，
    /// 其他的（股價、已經有很多資料的走勢）直接顯示。
    fn new(auto_scale: bool, primary: &[f32], secondary: &[f32]) -> Self {
        let (primary, secondary) = (finite(primary), finite(secondary));
        let scale = scale_of(auto_scale, &primary, &secondary);
        let line = |raw: Vec<f32>| {
            let target = with_ramp(&raw);
            Line {
                raw,
                from: target.clone(),
                target,
            }
        };
        Self {
            lines: [line(primary), line(secondary)],
            lead: 0,
            shift: 0.0,
            scale: (scale, scale),
            start: None,
        }
    }

    /// 動畫進度（緩出）。
    fn eased(&self, now: Instant) -> f32 {
        self.start.map_or(1.0, |start| {
            let t = now.saturating_duration_since(start).as_secs_f32() / SLIDE.as_secs_f32();
            1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
        })
    }

    /// 這一刻某條線的值（含前面的舊點）。
    fn shown(&self, line: &Line, e: f32) -> Vec<f32> {
        line.from
            .iter()
            .enumerate()
            .map(|(i, from)| {
                let to = i
                    .checked_sub(self.lead)
                    .and_then(|i| line.target.get(i))
                    .copied()
                    .unwrap_or(*from);
                marked(from.abs() + (to.abs() - from.abs()) * e, is_blank(to))
            })
            .collect()
    }

    /// 換上新的資料；`animate` 為 `false` 時（減少動態、卡片還沒浮現）直接到位。
    pub(crate) fn update(
        &mut self,
        auto_scale: bool,
        primary: &[f32],
        secondary: &[f32],
        now: Instant,
        animate: bool,
    ) {
        let same = |line: &Line, points: &[f32]| {
            line.raw.len() == points.len()
                && line
                    .raw
                    .iter()
                    .zip(points)
                    .all(|(a, b)| a.to_bits() == b.to_bits() || (!b.is_finite() && *a == 0.0))
        };
        if same(&self.lines[0], primary) && same(&self.lines[1], secondary) {
            if !animate {
                self.start = None;
            }
            return;
        }
        let mut next = Self::new(auto_scale, primary, secondary);
        if !animate || primary.len() < MIN_POINTS {
            *self = next;
            return;
        }
        // 從沒有資料到第一筆讀數：由全是 0 的線開始
        if self.lines[0].raw.is_empty() {
            let half = primary.len() / 2;
            let rolling = |points: &[f32]| points.iter().take(half).all(|v| *v == 0.0);
            if !(rolling(primary) && rolling(secondary)) {
                *self = next;
                return;
            }
            *self = Self::new(
                auto_scale,
                &vec![NO_SAMPLE; primary.len()],
                &vec![NO_SAMPLE; secondary.len()],
            );
            self.scale = next.scale;
        }
        let e = self.eased(now);
        let left = if e < 1.0 { self.shift * (1.0 - e) } else { 0.0 };
        let scale = self.scale.0 + (self.scale.1 - self.scale.0) * e;
        let Some((shift, ratio)) = shifted(
            [&self.lines[0].raw, &self.lines[1].raw],
            [&next.lines[0].raw, &next.lines[1].raw],
            !auto_scale,
        ) else {
            *self = next;
            return;
        };
        #[allow(clippy::cast_precision_loss)]
        let distance = (left + shift as f32).min(2.0 * MAX_SHIFT as f32);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let lead = distance.ceil() as usize;
        for (line, old) in next.lines.iter_mut().zip(&self.lines) {
            let before = self.shown(old, e);
            // 新的第 i 點（可為負）對應到畫面上原本的哪一點
            line.from = (0..lead + line.target.len())
                .map(|i| {
                    let at = i + shift + self.lead;
                    at.checked_sub(lead)
                        .map_or_else(|| before.first(), |at| before.get(at))
                        .map(|v| v * ratio)
                        .or_else(|| {
                            i.checked_sub(lead)
                                .and_then(|i| line.target.get(i))
                                .copied()
                        })
                        .unwrap_or(0.0)
                })
                .collect();
        }
        next.lead = lead;
        next.shift = distance;
        next.scale.0 = scale * ratio;
        // 看不出差別的變化不播放
        let top = next.scale.1.max(1e-6);
        let moves = next.lines.iter().any(|line| {
            roughness(&line.from) / top >= VISIBLE
                || line.from[lead.min(line.from.len())..]
                    .iter()
                    .zip(&line.target)
                    .any(|(a, b)| (a.abs() - b.abs()).abs() / top >= VISIBLE)
        }) || (next.scale.0 / top - 1.0).abs() >= VISIBLE;
        next.start = moves.then_some(now);
        *self = next;
    }

    /// 動畫中的曲線（已除以刻度，`0.0..=1.0`，等距；還沒有資料的部分帶負號）；靜止時為 `None`，直接畫原本的資料。
    pub(crate) fn frame(&mut self, now: Instant) -> Option<[Vec<f32>; 2]> {
        let e = self.eased(now);
        if e >= 1.0 {
            self.start = None;
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let offset = self.lead as f32 - self.shift * (1.0 - e);
        let scale = self.scale.0 + (self.scale.1 - self.scale.0) * e;
        Some([0, 1].map(|i| {
            let line = &self.lines[i];
            if line.target.len() < 2 {
                return Vec::new();
            }
            let shown = self.shown(line, e);
            let points: Vec<f32> = shown.iter().map(|v| v.abs()).collect();
            let slopes = tangents(&points);
            (0..=(line.target.len() - 1) * SAMPLES)
                .map(|n| {
                    #[allow(clippy::cast_precision_loss)]
                    let x = (offset + n as f32 / SAMPLES as f32).max(0.0);
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let at = (x as usize).min(points.len() - 2);
                    #[allow(clippy::cast_precision_loss)]
                    let t = (x - at as f32).clamp(0.0, 1.0);
                    let (t2, t3) = (t * t, t * t * t);
                    let value = points[at] * (2.0 * t3 - 3.0 * t2 + 1.0)
                        + slopes[at] * (t3 - 2.0 * t2 + t)
                        + points[at + 1] * (3.0 * t2 - 2.0 * t3)
                        + slopes[at + 1] * (t3 - t2);
                    // 第一筆讀數之前都還沒有資料
                    let blank = is_blank(shown[at]) && (t < 0.999 || is_blank(shown[at + 1]));
                    marked((value / scale.max(1e-6)).clamp(0.0, 1.0), blank)
                })
                .collect()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: usize = 60;

    fn padded(tail: &[f32]) -> Vec<f32> {
        let mut out = vec![NO_SAMPLE; N - tail.len()];
        out.extend_from_slice(tail);
        out
    }

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn a_new_sample_slides_in_without_any_jump() {
        let t0 = Instant::now();
        let mut chart = ChartMotion::default();
        chart.update(false, &padded(&[0.5]), &[], t0, true);
        // 第一幀仍然整條是 0，之後從右緣慢慢升起
        let first = chart.frame(t0).expect("moving")[0].clone();
        assert!(first.iter().all(|v| v.abs() < 0.001 && is_blank(*v)));
        let mut last = first;
        for ms in (33..360).step_by(33) {
            let now = chart.frame(at(t0, ms)).expect("moving")[0].clone();
            assert_eq!(now.len(), last.len(), "點數固定");
            for (a, b) in last.iter().zip(&now) {
                assert!((a.abs() - b.abs()).abs() < 0.2, "{ms} {a} {b}");
            }
            last = now;
        }
        assert!((last.last().copied().unwrap_or(0.0) - 0.5).abs() < 0.02);
        assert!(chart.frame(at(t0, 400)).is_none(), "結束後不再重畫");
        // 下一格：線往左移一格
        chart.update(false, &padded(&[0.5, 0.2]), &[], at(t0, 1000), true);
        let begin = chart.frame(at(t0, 1000)).expect("moving")[0].clone();
        assert!((begin.last().copied().unwrap_or(0.0) - 0.5).abs() < 0.001);
        let end = chart.frame(at(t0, 1355)).expect("moving")[0].clone();
        assert!((end.last().copied().unwrap_or(0.0) - 0.2).abs() < 0.01);
        assert!((end[end.len() - 1 - SAMPLES] - 0.5).abs() < 0.01);
    }

    #[test]
    fn the_rise_to_the_first_reading_is_a_quiet_ramp() {
        let line = with_ramp(&padded(&[0.8, 0.3]));
        assert_eq!(line.len(), N);
        assert_eq!(line[N - 2..], [0.8, 0.3]);
        let ramp = &line[N - 2 - RAMP..N - 2];
        assert!(ramp.iter().all(|v| is_blank(*v)), "不是讀數：{ramp:?}");
        assert!(ramp.windows(2).all(|w| w[1].abs() > w[0].abs()));
        assert!(ramp[RAMP - 1].abs() < 0.6 && ramp[0].abs() < 0.05);
        assert!(line[..N - 2 - RAMP].iter().all(|v| *v == 0.0));
        assert_eq!(with_ramp(&line), line, "不會重複套用");
        assert_eq!(with_ramp(&[0.2, 0.4]), [0.2, 0.4]);
    }

    #[test]
    fn data_arriving_during_a_slide_continues_from_what_is_on_screen() {
        let t0 = Instant::now();
        let mut chart = ChartMotion::new(false, &padded(&[0.8, 0.1, 0.6]), &[]);
        chart.update(false, &padded(&[0.8, 0.1, 0.6, 0.3]), &[], t0, true);
        let before = chart.frame(at(t0, 120)).expect("moving")[0].clone();
        chart.update(
            false,
            &padded(&[0.8, 0.1, 0.6, 0.3, 0.9]),
            &[],
            at(t0, 120),
            true,
        );
        let after = chart.frame(at(t0, 120)).expect("moving")[0].clone();
        // 多了下一點後，最後一段的斜率會變：差距最多幾個百分點
        for (i, (a, b)) in before.iter().zip(&after).enumerate() {
            assert!((a.abs() - b.abs()).abs() < 0.05, "{i} {a} {b}");
        }
    }

    #[test]
    fn a_new_peak_eases_the_automatic_scale() {
        let t0 = Instant::now();
        let mut chart = ChartMotion::new(true, &padded(&[10.0, 10.0]), &padded(&[2.0, 2.0]));
        chart.update(
            true,
            &padded(&[10.0, 10.0, 100.0]),
            &padded(&[2.0, 2.0, 2.0]),
            t0,
            true,
        );
        let line = |c: &mut ChartMotion, ms| {
            c.frame(at(t0, ms))
                .map(|[a, _]| a.iter().copied().fold(0.0, f32::max))
        };
        let start = line(&mut chart, 0).expect("moving");
        assert!((start - 1.0 / HEADROOM).abs() < 0.01, "{start}");
        let [primary, secondary] = chart.frame(at(t0, 350)).expect("moving");
        assert!((primary.last().copied().unwrap_or(0.0) - 1.0 / HEADROOM).abs() < 0.02);
        assert!(secondary.last().copied().unwrap_or(1.0) < 0.03);
        // 小工具自己除過刻度的走勢：整條線等比變小也認得出來
        let mut second = ChartMotion::new(false, &padded(&[0.8, 0.4, 0.8]), &[]);
        second.update(false, &padded(&[0.4, 0.2, 0.4, 0.87]), &[], t0, true);
        let begin = second.frame(t0).expect("moving")[0].clone();
        assert!((begin.last().copied().unwrap_or(0.0) - 0.8).abs() < 0.01);
    }

    #[test]
    fn flat_unrelated_or_reduced_motion_updates_are_immediate() {
        let t0 = Instant::now();
        let flat = |v: f32| vec![v; N];
        let mut chart = ChartMotion::new(false, &flat(0.30), &[]);
        chart.update(false, &flat(0.30), &[], t0, true);
        assert!(chart.frame(t0).is_none(), "平的線往左移看不出來");
        let mut small = flat(0.30);
        small[N - 1] = 0.31;
        chart.update(false, &small, &[], t0, true);
        assert!(chart.frame(t0).is_none(), "閒置時的小抖動不播放");
        // 完全不同的資料（換了指標）
        #[allow(clippy::cast_precision_loss)]
        let other: Vec<f32> = (0..N).map(|i| (i % 7) as f32 / 7.0).collect();
        chart.update(false, &other, &[], t0, true);
        assert!(chart.frame(t0).is_none());
        let mut moved = other[1..].to_vec();
        moved.push(0.9);
        chart.update(false, &moved, &[], t0, false);
        assert!(chart.frame(t0).is_none(), "減少動態時直接到位");
        // 股價不是即時走勢：第一次出現直接畫
        let mut stock = ChartMotion::default();
        stock.update(false, &other, &[], t0, true);
        assert!(stock.frame(t0).is_none());
    }
}
