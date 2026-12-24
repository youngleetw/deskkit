//! 本機保存的用量紀錄：每次成功更新時記下各項額度的百分比，供「近 24 小時／近 7 天」走勢圖使用。
//!
//! - 只記官方回報的百分比與時間（整點為單位，同一小時留最後一筆），不含帳號、方案或任何識別資料。
//! - 最多保留 7 天、[`MAX_SERIES`] 項；登出的服務立即清除。
//! - 存在這個小工具自己的保存空間。管理中心的預覽使用不落地的空間，示意內容不會進來。

use crate::data::{LiveStatus, LiveUsage, PROVIDERS, Quota, Window};

pub const KV_KEY: &str = "usage_history";
const VERSION: &str = "1";
const HOUR_S: u64 = 3_600;
/// 保留幾小時。
const KEEP_HOURS: u64 = 7 * 24;
/// 最多幾項額度：全部寫滿約 12 KB（保存上限 64 KB），一次讀寫也在沙盒的運算量上限內。
const MAX_SERIES: usize = 32;
/// 最近一筆超過這麼久就不畫圖（小時）。
const FRESH_HOURS: u64 = 3;

/// 一項額度的紀錄。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Series {
    provider: String,
    /// 群組與時段名稱
    quota: String,
    /// 第一格是哪個整點
    first: u64,
    /// 每小時兩個字元：十六進位的已用百分比，沒有紀錄是 `--`。直接保留保存的寫法，
    /// 讀寫時整段搬移，不必逐點換算（沙盒每次呼叫的運算量有上限）
    slots: String,
}

/// 可以畫成圖的一段紀錄。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trend {
    /// 實際涵蓋幾小時
    pub hours: u64,
    /// 每小時一點的已用百分比
    pub used: Vec<u8>,
}

impl Trend {
    /// `近 24 小時`、`近 7 天`；紀錄還不滿時照實寫。
    pub fn span(&self) -> String {
        if self.hours >= 48 {
            format!("近 {} 天", (self.hours + 12) / 24)
        } else {
            format!("近 {} 小時", self.hours)
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    series: Vec<Series>,
}

const EMPTY: &str = "--";

/// 小時數換算成 `slots` 的字元數。
fn width(hours: u64) -> usize {
    usize::try_from(hours).map_or(usize::MAX, |n| n.saturating_mul(2))
}

impl Series {
    /// 最後一格之後的整點。
    fn end(&self) -> u64 {
        self.first + u64::try_from(self.slots.len() / 2).unwrap_or(0)
    }

    /// （整點，已用百分比），由舊到新；看不懂的內容略過。
    fn points(&self) -> impl Iterator<Item = (u64, u8)> + '_ {
        let digit = |b: u8| {
            char::from(b)
                .to_digit(16)
                .and_then(|d| u8::try_from(d).ok())
        };
        (self.first..)
            .zip(self.slots.as_bytes().chunks_exact(2))
            .filter_map(move |(hour, pair)| {
                let used = digit(pair[0])? * 16 + digit(pair[1])?;
                (used <= 100).then_some((hour, used))
            })
    }

    /// 清掉 `from` 以前的紀錄。
    fn forget_before(&mut self, from: u64) {
        let old = width(from.saturating_sub(self.first)).min(self.slots.len());
        self.slots.drain(..old);
        self.first = self.first.max(from);
    }

    /// 記下一筆；回傳內容是否改變。
    fn put(&mut self, hour: u64, used: u8, now_hour: u64) -> bool {
        // 系統時間往回調過：清掉還沒到的紀錄，否則之後都記不進來
        if now_hour > 0 && self.end() > now_hour + 1 {
            self.slots
                .truncate(width((now_hour + 1).saturating_sub(self.first)));
        }
        if self.slots.is_empty() || hour >= self.end() + KEEP_HOURS {
            self.slots.clear();
            self.first = hour;
        }
        let end = self.end();
        let value = format!("{:02x}", used.min(100));
        if hour + 1 == end {
            if self.slots.ends_with(&value) {
                return false;
            }
            self.slots.truncate(self.slots.len() - 2);
        } else if hour < end {
            return false;
        } else {
            for _ in end..hour {
                self.slots.push_str(EMPTY);
            }
        }
        self.slots.push_str(&value);
        true
    }
}

fn quota_key(quota: &Quota) -> String {
    format!("{},{}", quota.group, quota.window.label())
}

impl History {
    /// 讀回保存的內容；看不懂的行略過。
    pub fn parse(text: &str) -> Self {
        let mut lines = text.lines();
        if lines.next() != Some(VERSION) {
            return Self::default();
        }
        let series = lines.filter_map(parse_series).take(MAX_SERIES).collect();
        Self { series }
    }

    /// 一項一行：`服務;群組,時段;第一個整點;每小時兩個十六進位字元（沒有紀錄是 --）`。
    pub fn to_text(&self) -> String {
        let mut out = VERSION.to_string();
        for series in &self.series {
            let Series {
                provider,
                quota,
                first,
                slots,
            } = series;
            for part in [
                "\n",
                provider,
                ";",
                quota,
                ";",
                &first.to_string(),
                ";",
                slots,
            ] {
                out.push_str(part);
            }
        }
        out
    }

    /// 記下這次成功更新的數值；回傳內容是否改變。`now_ms` 為 0 表示還不知道現在時間。
    pub fn record(&mut self, usage: &LiveUsage, now_ms: u64) -> bool {
        let mut changed = false;
        for (provider, live) in PROVIDERS.iter().zip(&usage.providers) {
            if live.status == LiveStatus::SignedOut {
                let before = self.series.len();
                self.series.retain(|s| s.provider != provider.id);
                changed |= self.series.len() != before;
            }
        }
        let Some(hour) = usage.updated_s.map(|at| at / HOUR_S) else {
            return changed;
        };
        let now_hour = now_ms / (1_000 * HOUR_S);
        for (provider, live) in PROVIDERS.iter().zip(&usage.providers) {
            if live.status == LiveStatus::Ok {
                for quota in &live.quotas {
                    changed |= self.add(provider.id, quota, hour, now_hour);
                }
            }
        }
        if changed {
            for series in &mut self.series {
                series.forget_before((hour + 1).saturating_sub(KEEP_HOURS));
            }
            self.series.retain(|s| !s.slots.is_empty());
        }
        changed
    }

    /// 回傳內容是否改變。
    fn add(&mut self, provider: &str, quota: &Quota, hour: u64, now_hour: u64) -> bool {
        let key = quota_key(quota);
        let known = |s: &Series| s.provider == provider && s.quota == key;
        let at = match self.series.iter().position(known) {
            Some(at) => at,
            None if self.series.len() < MAX_SERIES => {
                self.series.push(Series {
                    provider: provider.to_string(),
                    quota: key,
                    first: hour,
                    slots: String::new(),
                });
                self.series.len() - 1
            }
            None => return false,
        };
        self.series[at].put(hour, quota.used_pct, now_hour)
    }

    /// 一項額度的走勢：時段在一天以內的看 24 小時，其餘看 7 天。真實紀錄還不夠時為 `None`。
    /// 沒有開機的時間以前後兩筆之間的直線連接；用量變少表示期間重置過，維持前一筆到下一筆為止，
    /// 不畫成慢慢下降。
    pub fn trend(&self, provider: &str, quota: &Quota, now_ms: u64) -> Option<Trend> {
        let (range, enough, wide) = match quota.window {
            Window::Seconds(length) if length <= 24 * HOUR_S => (24, 6, 6),
            _ => (KEEP_HOURS, 12, 24),
        };
        let key = quota_key(quota);
        let series = self
            .series
            .iter()
            .find(|s| s.provider == provider && s.quota == key)?;
        let now = now_ms / (1_000 * HOUR_S);
        let points: Vec<(u64, u8)> = series
            .points()
            .filter(|(h, _)| h + range >= now && *h <= now)
            .collect();
        let (first, last) = (points.first()?.0, points.last()?.0);
        if points.len() < enough || last - first < wide || last + FRESH_HOURS < now {
            return None;
        }
        let mut used = vec![points[0].1];
        for pair in points.windows(2) {
            let ((from, a), (to, b)) = (pair[0], pair[1]);
            let steps = to - from;
            used.extend((1..=steps).map(|n| {
                if b < a {
                    return if n == steps { b } else { a };
                }
                let mixed = (u64::from(a) * (steps - n) + u64::from(b) * n) / steps;
                u8::try_from(mixed).unwrap_or(b)
            }));
        }
        Some(Trend {
            hours: last - first,
            used,
        })
    }
}

fn parse_series(line: &str) -> Option<Series> {
    let mut fields = line.splitn(4, ';');
    let provider = fields.next()?;
    PROVIDERS.iter().find(|p| p.id == provider)?;
    let quota = fields.next()?;
    let first = fields.next()?.parse::<u64>().ok();
    let first = first.filter(|hour| *hour < 1 << 40)?;
    let slots = fields.next()?;
    let sound = slots.is_ascii() && slots.len() % 2 == 0 && slots.len() <= width(KEEP_HOURS);
    (sound && !slots.is_empty()).then(|| Series {
        provider: provider.to_string(),
        quota: quota.to_string(),
        first,
        slots: slots.to_string(),
    })
}
