//! 每顆磁碟每天的已使用容量：小工具自己從收到的讀數記下來，最多保留 30 天。
//!
//! 每天只記當天的第一筆；沒有開機或磁碟不在的日子沒有紀錄。剛加入桌面時沒有任何紀錄。

use std::collections::VecDeque;

use deskkit_sdk::DiskVolumeSnapshot;

/// 保存紀錄的鍵。
pub const KV_KEY: &str = "disk_usage_log";

/// 變化小到看不出來時的說法。
pub const NO_CHANGE: &str = "沒有變化";

const MIB: u64 = 1024 * 1024;
const MAX_DAYS: i64 = 30;
/// 一台電腦最多 26 個磁碟代號。
const MAX_TRACKS: usize = 26;
/// 跨越幾天才畫走勢。
pub const MIN_CHART_DAYS: i64 = 3;
const WEEK_DAYS: i64 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Track {
    mount: String,
    /// （當地日期的天數、當天第一筆已使用 MiB），由舊到新
    days: VecDeque<(i64, u64)>,
}

/// 走勢圖用的摘要。
#[derive(Debug, Clone, PartialEq)]
pub struct Trend {
    /// 每天一點，由舊到新，最後一點為現在；依期間內的高低縮放到 0–1
    pub points: Vec<f32>,
    /// 涵蓋幾天
    pub days: i64,
    /// 這段期間的變化（位元組）
    pub change: i64,
}

/// 所有磁碟的紀錄。
#[derive(Debug, Default)]
pub struct UsageLog {
    tracks: Vec<Track>,
    today: i64,
}

impl UsageLog {
    /// 讀回保存的內容；看不懂的部分略過。
    pub fn load(raw: &str) -> Self {
        let track = |line: &str| {
            let (mount, days) = line.split_once('\t')?;
            let mut last = i64::MIN;
            let days: VecDeque<(i64, u64)> = days
                .split(',')
                .filter_map(|entry| {
                    let (day, used) = entry.split_once('=')?;
                    Some((day.parse().ok()?, used.parse().ok()?))
                })
                .filter(|(day, _)| *day > std::mem::replace(&mut last, *day))
                .collect();
            (!mount.is_empty() && !days.is_empty()).then(|| Track {
                mount: mount.to_string(),
                days,
            })
        };
        Self {
            tracks: raw.lines().filter_map(track).take(MAX_TRACKS).collect(),
            today: 0,
        }
    }

    /// 保存用的文字：一行一顆磁碟，`掛載點⇥天數=MiB,…`。
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        for track in &self.tracks {
            out.push_str(&track.mount);
            out.push('\t');
            for (i, (day, used)) in track.days.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&day.to_string());
                out.push('=');
                out.push_str(&used.to_string());
            }
            out.push('\n');
        }
        out
    }

    /// 記下今天的第一筆；有新的一筆而需要保存時回傳 `true`。
    pub fn observe(&mut self, today: i64, volumes: &[DiskVolumeSnapshot]) -> bool {
        self.today = today;
        let mut changed = false;
        for vol in volumes.iter().take(MAX_TRACKS) {
            let used = vol.used_bytes / MIB;
            let index = self.tracks.iter().position(|t| t.mount == vol.mount);
            if let Some(track) = index.and_then(|i| self.tracks.get_mut(i)) {
                // 時鐘往回調時，未來的紀錄沒有意義
                while track.days.back().is_some_and(|(day, _)| *day > today) {
                    track.days.pop_back();
                }
                if track.days.back().is_none_or(|(day, _)| *day < today) {
                    track.days.push_back((today, used));
                    while track
                        .days
                        .front()
                        .is_some_and(|(day, _)| today - day >= MAX_DAYS)
                    {
                        track.days.pop_front();
                    }
                    changed = true;
                }
                continue;
            }
            if self.tracks.len() >= MAX_TRACKS {
                let oldest = (0..self.tracks.len())
                    .min_by_key(|&i| self.tracks[i].days.back().map(|(day, _)| *day));
                if let Some(oldest) = oldest {
                    self.tracks.remove(oldest);
                }
            }
            self.tracks.push(Track {
                mount: vol.mount.clone(),
                days: VecDeque::from([(today, used)]),
            });
            changed = true;
        }
        changed
    }

    fn track(&self, mount: &str) -> Option<&Track> {
        self.tracks.iter().find(|track| track.mount == mount)
    }

    /// 今天第一筆讀數以來的變化（位元組）；每顆都有今天的紀錄才算得出來。
    pub fn today_change(&self, volumes: &[DiskVolumeSnapshot]) -> Option<i64> {
        volumes
            .iter()
            .map(|vol| {
                // 第一天由裝上卡片時起算，不足以代表「今天」
                let days = &self.track(&vol.mount).filter(|t| t.days.len() > 1)?.days;
                let (day, used) = days.back()?;
                (*day == self.today).then(|| difference(vol.used_bytes / MIB, *used))
            })
            .sum()
    }

    /// 最近幾天（最多 7 天）的天數與變化；每顆都有兩天以上的紀錄才算得出來。
    pub fn week_change(&self, volumes: &[DiskVolumeSnapshot]) -> Option<(i64, i64)> {
        let tracks: Vec<&Track> = volumes
            .iter()
            .map(|vol| self.track(&vol.mount))
            .collect::<Option<_>>()?;
        let first = tracks
            .iter()
            .filter_map(|track| track.days.front().map(|(day, _)| *day))
            .max()?;
        let days = (self.today - first).min(WEEK_DAYS);
        if days < 2 {
            return None;
        }
        let start = self.today - days;
        let change = tracks
            .iter()
            .zip(volumes)
            .filter_map(|(track, vol)| {
                let (_, used) = track.days.iter().rev().find(|(day, _)| *day <= start)?;
                Some(difference(vol.used_bytes / MIB, *used))
            })
            .sum();
        Some((days, change))
    }

    /// 多天的走勢；從每顆磁碟都有紀錄的那天開始，沒有紀錄的日子沿用前一天。
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    pub fn trend(&self, volumes: &[DiskVolumeSnapshot]) -> Option<Trend> {
        let tracks: Vec<&Track> = volumes
            .iter()
            .map(|vol| self.track(&vol.mount))
            .collect::<Option<_>>()?;
        let first = tracks
            .iter()
            .filter_map(|track| track.days.front().map(|(day, _)| *day))
            .max()?;
        let days = self.today - first;
        if days < MIN_CHART_DAYS {
            return None;
        }
        let on = |day: i64| -> u64 {
            tracks
                .iter()
                .filter_map(|track| {
                    let known = track.days.iter().rev().find(|(d, _)| *d <= day);
                    known.map(|(_, used)| *used)
                })
                .sum()
        };
        let now: u64 = volumes.iter().map(|vol| vol.used_bytes / MIB).sum();
        let used: Vec<u64> = (first..self.today).map(on).chain([now]).collect();
        let (low, high) = used
            .iter()
            .fold((u64::MAX, 0), |(low, high), v| (low.min(*v), high.max(*v)));
        // 幾乎沒有變化時畫成中間的水平線，不把雜訊放大
        let span = (high - low).max(1024) as f64;
        let middle = f64::midpoint(low as f64, high as f64);
        let points = used
            .iter()
            .map(|v| ((*v as f64 - middle) / span * 0.8 + 0.5) as f32)
            .collect();
        Some(Trend {
            points,
            days,
            change: difference(now, used[0]),
        })
    }
}

/// 兩個 MiB 讀數的差（位元組）。
fn difference(now: u64, before: u64) -> i64 {
    let bytes = |mib: u64| i64::try_from(mib.saturating_mul(MIB)).unwrap_or(i64::MAX);
    bytes(now) - bytes(before)
}

/// 「+1.2 GB」；小於 0.1 GB 時為「沒有變化」。
#[allow(clippy::cast_precision_loss)]
pub fn change_text(bytes: i64) -> String {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let size = gib.abs();
    if size < 0.05 {
        return NO_CHANGE.to_string();
    }
    let sign = if bytes < 0 { '−' } else { '+' };
    if size >= 1024.0 {
        format!("{sign}{:.2} TB", size / 1024.0)
    } else if size >= 100.0 {
        format!("{sign}{size:.0} GB")
    } else {
        format!("{sign}{size:.1} GB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * MIB;

    fn vol(mount: &str, used: u64) -> DiskVolumeSnapshot {
        DiskVolumeSnapshot {
            mount: mount.to_string(),
            used_bytes: used * GIB,
            ..DiskVolumeSnapshot::default()
        }
    }

    #[test]
    fn one_entry_a_day_survives_saving() {
        let mut log = UsageLog::default();
        assert!(log.observe(100, &[vol("C:\\", 10), vol("D:\\", 5)]));
        assert!(!log.observe(100, &[vol("C:\\", 12), vol("D:\\", 5)]));
        // 第一天還沒有可比較的一整天
        assert_eq!(log.today_change(&[vol("C:\\", 12)]), None);
        assert!(log.trend(&[vol("C:\\", 12)]).is_none());

        let mut log = UsageLog::load(&log.serialize());
        // 重新啟動後、當天第一筆之前沒有今天的基準
        assert!(log.observe(104, &[vol("C:\\", 20), vol("D:\\", 5)]));
        assert_eq!(
            log.today_change(&[vol("C:\\", 22), vol("D:\\", 5)]),
            Some(2 << 30)
        );
        let trend = log.trend(&[vol("C:\\", 21)]).expect("trend");
        assert_eq!((trend.days, trend.change), (4, 11 << 30));
        assert_eq!(log.week_change(&[vol("C:\\", 21)]), Some((4, 11 << 30)));
        assert_eq!(trend.points.len(), 5);
        assert!((trend.points[0] - 0.1).abs() < 0.001);
        assert!((trend.points[4] - 0.9).abs() < 0.001);
        // 沒有紀錄的磁碟：不猜
        assert_eq!(log.today_change(&[vol("E:\\", 1)]), None);
        assert!(log.trend(&[vol("C:\\", 1), vol("E:\\", 1)]).is_none());
    }

    #[test]
    fn keeps_thirty_days_and_ignores_garbage() {
        let mut log = UsageLog::load("垃圾\nC:\\\t5=x,7=1,3=2\n\t1=1\n");
        assert_eq!(log.tracks.len(), 1);
        assert_eq!(log.tracks[0].days, [(7, 1)]);
        for day in 10..100 {
            log.observe(day, &[vol("C:\\", 10)]);
        }
        assert_eq!(log.tracks[0].days.len(), 30);
        // 時鐘回撥
        assert!(!log.observe(90, &[vol("C:\\", 10)]));
        assert_eq!(log.tracks[0].days.back().map(|d| d.0), Some(90));
        // 幾乎沒有變化時是中間的水平線
        let flat = log.trend(&[vol("C:\\", 10)]).expect("trend");
        assert!(flat.points.iter().all(|p| (p - 0.5).abs() < 0.001));
    }

    #[test]
    fn changes_are_signed_and_quiet_when_tiny() {
        assert_eq!(change_text(0), "沒有變化");
        assert_eq!(change_text(-(3 << 30)), "−3.0 GB");
        assert_eq!(change_text(1_288_490_189), "+1.2 GB");
        assert_eq!(change_text(250 << 30), "+250 GB");
        assert_eq!(change_text(2_048 << 30), "+2.00 TB");
    }
}
