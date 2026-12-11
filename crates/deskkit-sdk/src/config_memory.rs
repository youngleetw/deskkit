//! 「只套用真正變更過的設定」輔助工具。
//!
//! 宿主每次呼叫 `on-config-changed` 都會傳入**完整**的設定字串（例如背景同步寫回一個鍵、
//! 或使用者在管理中心改了另一個設定）。如果某個設定鍵同時也能被卡片上的動作改變
//! （例如「切換顯示風格」、番茄鐘的「略過到下一階段」），小工具若每次都照單全收，
//! 就會把使用者剛在卡片上切換的狀態改回舊的設定值。
//!
//! [`ConfigMemory`] 記住每個「受追蹤鍵」**上一次收到的設定值**（而不是與目前執行期狀態比較）：
//! 只有當設定值與上次收到的不同時，才把那一行交給小工具套用。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

/// 記住受追蹤設定鍵上一次收到的值，濾掉內容沒有變更的行。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ConfigMemory {
    last: BTreeMap<String, String>,
}

impl ConfigMemory {
    /// 回傳應套用的設定字串：
    ///
    /// - 不在 `tracked` 內的行原樣保留（宿主提供的狀態、同步結果等照常套用）；
    /// - `tracked` 內的鍵第一次出現，或值與上一次收到的不同時保留並記住新值；
    /// - `tracked` 內的鍵值與上一次收到的相同時捨棄（不覆蓋卡片動作造成的執行期狀態）。
    #[must_use]
    pub fn changed_only(&mut self, config: &str, tracked: &[&str]) -> String {
        let mut out = String::with_capacity(config.len());
        for line in config.lines() {
            if let Some((raw_key, raw_value)) = line.split_once('=') {
                let key = raw_key.trim();
                if tracked.contains(&key) {
                    let value = raw_value.trim();
                    if self.last.get(key).is_some_and(|prev| prev == value) {
                        continue;
                    }
                    self.last.insert(key.to_string(), value.to_string());
                }
            }
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    /// 上一次收到的設定值（測試與診斷用）。
    #[must_use]
    pub fn last_value(&self, key: &str) -> Option<&str> {
        self.last.get(key).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changed_tracked_keys_pass_through() {
        let mut memory = ConfigMemory::default();
        let tracked = ["display_style", "unit"];
        // 第一次：全部保留
        let first = memory.changed_only("display_style = a\nunit = c\ncity = x", &tracked);
        assert_eq!(first, "display_style = a\nunit = c\ncity = x\n");
        // 內容不變：受追蹤鍵被濾掉，其他鍵照常保留
        let same = memory.changed_only("display_style = a\nunit = c\ncity = y", &tracked);
        assert_eq!(same, "city = y\n");
        // 只有變更的受追蹤鍵保留
        let changed = memory.changed_only("display_style=b\nunit = c", &tracked);
        assert_eq!(changed, "display_style=b\n");
        assert_eq!(memory.last_value("display_style"), Some("b"));
        // 改回原值也算變更（與上次收到的值比較，不是與初始值比較）
        let back = memory.changed_only("display_style = a", &tracked);
        assert_eq!(back, "display_style = a\n");
    }
}
