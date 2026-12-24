//! 宿主端的保底節流：同一個對象在最短間隔內只連線一次。
//!
//! 小工具自己的「立即更新」已有最短間隔（SDK 的 `Refresh`），但重新載入後會忘記；這裡再擋一次。

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// 各對象最近一次開始連線的時間。
#[derive(Debug)]
pub struct SyncGate {
    gap: Duration,
    recent: Mutex<BTreeMap<String, Instant>>,
}

impl SyncGate {
    /// 兩次連線至少間隔 `gap`；要比小工具的最短間隔短，否則使用者等夠了仍會被擋。
    #[must_use]
    pub const fn new(gap: Duration) -> Self {
        Self {
            gap,
            recent: Mutex::new(BTreeMap::new()),
        }
    }

    /// 可以連線時記下時間並回傳 `true`。
    pub fn admit(&self, key: &str) -> bool {
        let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        recent.retain(|_, at| at.elapsed() < self.gap);
        if recent.contains_key(key) {
            return false;
        }
        recent.insert(key.to_string(), Instant::now());
        true
    }

    /// 這次沒有成功：使用者可以馬上再試。
    pub fn release(&self, key: &str) {
        let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        recent.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_sync_waits_unless_the_first_failed() {
        let gate = SyncGate::new(Duration::from_secs(60));
        assert!(gate.admit("a"));
        assert!(!gate.admit("a"));
        assert!(gate.admit("b"));
        gate.release("a");
        assert!(gate.admit("a"));
        let short = SyncGate::new(Duration::ZERO);
        assert!(short.admit("a") && short.admit("a"));
    }
}
