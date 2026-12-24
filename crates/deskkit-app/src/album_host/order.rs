//! 播放順序：位置是一個可正可負、一直往前加的整數，換算成第幾張照片。
//!
//! 隨機順序每一輪重洗一次，由種子與輪數決定：回上一張、重新啟動之後都是同一串。

#![forbid(unsafe_code)]

use std::cmp::Ordering;

/// 順序設定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    #[default]
    Random,
    Name,
    Date,
}

impl Order {
    pub fn from_config(value: Option<&String>) -> Self {
        match value.map(|v| v.trim()) {
            Some("name") => Self::Name,
            Some("date") => Self::Date,
            _ => Self::Random,
        }
    }
}

/// 由位置換成照片索引；記住目前這一輪洗好的順序。
#[derive(Debug, Clone, Default)]
pub struct Sequence {
    random: bool,
    seed: u64,
    count: usize,
    /// (輪數, 順序)
    round: Option<(i64, Vec<u32>)>,
}

impl Sequence {
    pub fn new(order: Order, seed: u64, count: usize) -> Self {
        Self {
            random: order == Order::Random,
            seed,
            count,
            round: None,
        }
    }

    /// 第 `pos` 個位置是第幾張照片；沒有照片時為 `None`。
    pub fn at(&mut self, pos: i64) -> Option<usize> {
        let count = i64::try_from(self.count).ok().filter(|n| *n > 0)?;
        let slot = usize::try_from(pos.rem_euclid(count)).ok()?;
        if !self.random {
            return Some(slot);
        }
        let round = pos.div_euclid(count);
        if self.round.as_ref().is_none_or(|(r, _)| *r != round) {
            let mut order = shuffled(self.seed, round, self.count);
            // 上一輪的最後一張不要緊接著又出現
            if order.len() > 2 {
                let before = shuffled(self.seed, round - 1, self.count).last().copied();
                if order.first().copied() == before {
                    order.swap(0, 1);
                }
            }
            self.round = Some((round, order));
        }
        let (_, order) = self.round.as_ref()?;
        usize::try_from(*order.get(slot)?).ok()
    }
}

/// SplitMix64：只用來洗牌，不需要密碼學強度。
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn shuffled(seed: u64, round: i64, count: usize) -> Vec<u32> {
    let mut state =
        seed ^ u64::from_ne_bytes(round.to_ne_bytes()).wrapping_mul(0xD6E8_FEB8_6659_FD93);
    let mut order: Vec<u32> = (0..u32::try_from(count).unwrap_or(0)).collect();
    for i in (1..order.len()).rev() {
        #[allow(clippy::cast_possible_truncation)]
        let j = (next(&mut state) % (i as u64 + 1)) as usize;
        order.swap(i, j);
    }
    order
}

/// 檔名比較：不分大小寫，連續數字依數值（`IMG_9` 在 `IMG_10` 之前）。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                    let mut digits = String::new();
                    while let Some(d) = it.next_if(char::is_ascii_digit) {
                        if !(digits.is_empty() && d == '0') {
                            digits.push(d);
                        }
                    }
                    digits
                };
                let (x, y) = (number(&mut a), number(&mut b));
                let order = x.len().cmp(&y.len()).then_with(|| x.cmp(&y));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_round_shows_each_photo_once() {
        let mut seq = Sequence::new(Order::Random, 42, 7);
        let mut last = None;
        for round in -3..5_i64 {
            let shown: Vec<usize> = (0..7).filter_map(|i| seq.at(round * 7 + i)).collect();
            assert_eq!(shown.iter().collect::<BTreeSet<_>>().len(), 7);
            assert_ne!(shown.first().copied(), last, "不連續出現同一張");
            last = shown.last().copied();
        }
        // 重新啟動後從同一個位置繼續
        let mut again = Sequence::new(Order::Random, 42, 7);
        assert_eq!(again.at(19), seq.at(19));
        assert_ne!(
            (0..7).map(|i| seq.at(i)).collect::<Vec<_>>(),
            (0..7).map(|i| seq.at(i + 7)).collect::<Vec<_>>(),
            "每輪重洗"
        );
    }

    #[test]
    fn listed_order_wraps_both_ways() {
        let mut seq = Sequence::new(Order::Name, 1, 3);
        let shown: Vec<_> = (-2..5).filter_map(|i| seq.at(i)).collect();
        assert_eq!(shown, [1, 2, 0, 1, 2, 0, 1]);
        assert_eq!(Sequence::new(Order::Random, 1, 0).at(5), None);
        assert_eq!(Sequence::new(Order::Random, 1, 1).at(5), Some(0));
    }

    #[test]
    fn names_sort_like_people_expect() {
        let mut names = [
            "IMG_10.jpg",
            "img_9.jpg",
            "IMG_009a.jpg",
            "a.png",
            "照片2",
            "照片12",
        ];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            [
                "a.png",
                "img_9.jpg",
                "IMG_009a.jpg",
                "IMG_10.jpg",
                "照片2",
                "照片12"
            ]
        );
    }
}
