//! 用量紀錄：兩個額度的已用百分比、重置時間、取得的時間，以及最近一次有沒有收到額度。沒有別的內容。
//!
//! 同時開著好幾個 Claude Code 時，閒置的那幾個也會重新執行狀態列，送來的是它們自己上一次收到的舊數字。
//! 所以只有「確實比較新」的數字才會取代紀錄（見 [`Usage::newer_than`]），取得的時間也只在這時前進。

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 紀錄的檔名。
const FILE: &str = "usage.json";
/// 紀錄檔的大小上限。
const MAX_FILE: u64 = 4 * 1024;
/// 解析的輸入上限；官方的內容約數 KB。
pub const MAX_INPUT: usize = 256 * 1024;
/// 五小時額度的長度（秒）。
const FIVE_HOURS: u64 = 5 * 60 * 60;
/// 重置時間相差在這之內視為同一個時段。
const SAME_WINDOW: u64 = 60;

/// 一個額度。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    /// 已用百分比（0–100，可能有小數）
    pub used: f64,
    /// 重置時間（Unix 秒）
    pub resets_at: u64,
}

/// 同一次收到的額度。
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Usage {
    /// 五小時
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<Limit>,
    /// 每週
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<Limit>,
}

/// 保存的紀錄。
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Record {
    /// 額度
    #[serde(flatten)]
    pub usage: Usage,
    /// 取得的時間（Unix 秒）；還沒有取得過時為 0
    pub captured_at: u64,
    /// 最近一次執行有沒有收到額度
    pub limits_present: bool,
}

enum Order {
    Older,
    Same,
    Newer,
}

fn order(new: Option<Limit>, old: Option<Limit>) -> Order {
    match (new, old) {
        (None, None) => Order::Same,
        (Some(_), None) => Order::Newer,
        (None, Some(_)) => Order::Older,
        (Some(new), Some(old)) if new.resets_at.abs_diff(old.resets_at) > SAME_WINDOW => {
            if new.resets_at > old.resets_at {
                Order::Newer
            } else {
                Order::Older
            }
        }
        (Some(new), Some(old)) => match new.used.total_cmp(&old.used) {
            std::cmp::Ordering::Less => Order::Older,
            std::cmp::Ordering::Equal => Order::Same,
            std::cmp::Ordering::Greater => Order::Newer,
        },
    }
}

impl Usage {
    /// 從狀態列的 JSON 取出額度；沒有額度（例如用 API 計費，或還沒有收到第一次回應）時為空的。
    #[must_use]
    pub fn from_input(input: &[u8]) -> Self {
        let Ok(value) = serde_json::from_slice::<Value>(input) else {
            return Self::default();
        };
        let limit = |name: &str| {
            let window = value.get("rate_limits")?.get(name)?;
            let used = window.get("used_percentage")?.as_f64()?;
            let resets_at = window.get("resets_at")?.as_u64()?;
            (used.is_finite() && used >= 0.0).then_some(Limit {
                used: used.min(100.0),
                resets_at,
            })
        };
        Self {
            five_hour: limit("five_hour"),
            seven_day: limit("seven_day"),
        }
    }

    const fn is_empty(&self) -> bool {
        self.five_hour.is_none() && self.seven_day.is_none()
    }

    /// 去掉已經重置的時段。
    #[must_use]
    pub fn current(self, now: u64) -> Self {
        let keep = |limit: Option<Limit>| limit.filter(|l| l.resets_at > now);
        Self {
            five_hour: keep(self.five_hour),
            seven_day: keep(self.seven_day),
        }
    }

    /// 是否確實比 `old`（在 `captured_at` 取得）新：五小時的時段在那之後才開始，或沒有任何一項變舊、
    /// 而且至少一項前進。
    fn newer_than(&self, old: &Self, captured_at: u64) -> bool {
        if self
            .five_hour
            .is_some_and(|l| l.resets_at.saturating_sub(FIVE_HOURS) > captured_at)
        {
            return true;
        }
        let orders = [
            order(self.five_hour, old.five_hour),
            order(self.seven_day, old.seven_day),
        ];
        !orders.iter().any(|o| matches!(o, Order::Older))
            && orders.iter().any(|o| matches!(o, Order::Newer))
    }
}

impl Record {
    /// 收到新的輸入之後的紀錄。
    #[must_use]
    pub fn after(self, seen: Usage, now: u64) -> Self {
        // 時鐘往回調過：舊的時間不能用來比較
        let old = if self.captured_at > now.saturating_add(SAME_WINDOW) {
            Self::default()
        } else {
            self
        };
        let fresh = seen.current(now);
        let limits_present = !seen.is_empty();
        if !fresh.is_empty() && fresh.newer_than(&old.usage.current(now), old.captured_at) {
            Self {
                usage: fresh,
                captured_at: now,
                limits_present,
            }
        } else {
            Self {
                limits_present,
                ..old
            }
        }
    }
}

/// 紀錄檔的位置。
#[must_use]
pub fn path(folder: &Path) -> PathBuf {
    folder.join(FILE)
}

/// 讀取紀錄；沒有、太大或看不懂時為 `None`。
#[must_use]
pub fn read(folder: &Path) -> Option<Record> {
    let path = path(folder);
    if fs::metadata(&path).ok()?.len() > MAX_FILE {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// 收到狀態列的輸入：需要時更新紀錄。
///
/// 只有開啟這個功能（有 [`crate::link`] 的狀態檔）時才寫。同時執行的另一個正在寫時略過這一次。
pub fn update(folder: &Path, input: &[u8], now: u64) {
    if !crate::link::state_path(folder).is_file() {
        return;
    }
    let tmp = folder.join("usage.json.tmp");
    // 不分享寫入：同一時間只有一個能讀舊的、寫新的
    let Ok(mut file) = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(&tmp)
    else {
        return;
    };
    let old = read(folder);
    let new = old.unwrap_or_default().after(Usage::from_input(input), now);
    let written = old != Some(new)
        && serde_json::to_vec(&new).is_ok_and(|bytes| file.write_all(&bytes).is_ok())
        // 還握著檔案時改名：完成之前沒有別的程式能動它
        && fs::rename(&tmp, path(folder)).is_ok();
    if !written {
        let _ = fs::remove_file(&tmp);
    }
}

/// 改名之後、關閉之前，讀取的人已經看得到這個檔案。
const FILE_SHARE_READ: u32 = 1;
/// 允許自己在關閉之前改名。
const FILE_SHARE_DELETE: u32 = 4;

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn usage(five: f64, five_reset: u64, week: f64) -> Usage {
        Usage {
            five_hour: Some(Limit {
                used: five,
                resets_at: five_reset,
            }),
            seven_day: Some(Limit {
                used: week,
                resets_at: NOW + 300_000,
            }),
        }
    }

    #[test]
    fn only_the_two_limits_are_taken_from_the_input() {
        let input = br#"{"session_id":"secret","cwd":"C:\\x","rate_limits":{
            "five_hour":{"used_percentage":23.5,"resets_at":1800003600},
            "seven_day":{"used_percentage":120,"resets_at":1800300000},
            "spend_limit":{"used_percentage":1}}}"#;
        let seen = Usage::from_input(input);
        assert_eq!(seen, usage(23.5, NOW + 3600, 100.0));
        let text = serde_json::to_string(&Record::default().after(seen, NOW)).unwrap_or_default();
        assert_eq!(
            text,
            r#"{"five_hour":{"used":23.5,"resets_at":1800003600},"seven_day":{"used":100.0,"resets_at":1800300000},"captured_at":1800000000,"limits_present":true}"#
        );
        for bad in [
            &b""[..],
            b"{",
            b"[]",
            br#"{"rate_limits":null}"#,
            br#"{"rate_limits":{"five_hour":{"used_percentage":"9","resets_at":1}}}"#,
            br#"{"rate_limits":{"five_hour":{"used_percentage":-1,"resets_at":1}}}"#,
            br#"{"rate_limits":{"five_hour":{"used_percentage":5}}}"#,
        ] {
            assert_eq!(Usage::from_input(bad), Usage::default());
        }
    }

    #[test]
    fn stale_numbers_from_another_window_never_replace_newer_ones() {
        let reset = NOW + 3600;
        let first = Record::default().after(usage(30.0, reset, 40.0), NOW);
        assert_eq!(first.captured_at, NOW);
        // 閒置視窗送來較小的數字，或一樣的數字：取得時間不前進
        for old in [
            usage(20.0, reset, 40.0),
            usage(30.0, reset, 39.0),
            usage(30.0, reset + 5, 40.0),
            Usage {
                seven_day: None,
                ..usage(35.0, reset, 0.0)
            },
        ] {
            assert_eq!(first.after(old, NOW + 60), first, "{old:?}");
        }
        let next = first.after(usage(31.0, reset, 40.0), NOW + 60);
        assert_eq!(next.captured_at, NOW + 60);
        // 沒有額度的一次只改旗標
        let absent = next.after(Usage::default(), NOW + 70);
        assert!(!absent.limits_present);
        assert_eq!((absent.usage, absent.captured_at), (next.usage, NOW + 60));
    }

    #[test]
    fn a_new_window_replaces_the_old_one_even_when_the_number_drops() {
        let first = Record::default().after(usage(90.0, NOW + 100, 40.0), NOW);
        let later = NOW + 200;
        // 舊視窗重送已經過期的時段
        assert_eq!(first.after(usage(95.0, NOW + 100, 40.0), later), first);
        let next = first.after(usage(1.0, later + FIVE_HOURS, 41.0), later);
        assert_eq!(next.usage.five_hour.map(|l| l.used), Some(1.0));
        assert_eq!(next.captured_at, later);
    }

    #[test]
    fn a_clock_that_was_turned_back_does_not_block_updates() {
        let ahead = Record {
            captured_at: NOW + 9000,
            usage: usage(50.0, NOW + 3600, 50.0),
            limits_present: true,
        };
        assert_eq!(
            ahead.after(usage(20.0, NOW + 3600, 50.0), NOW).captured_at,
            NOW
        );
    }
}
