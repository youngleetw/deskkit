//! 顯示卡細項短暫缺漏時沿用上一個讀數。
//!
//! Windows 偶爾有一拍讀不到某個引擎或記憶體用量。直接照著空掉，數字會消失一下，少掉的那幾行還會讓走勢圖
//! 忽高忽低；超過 [`MAX_GAP_MS`] 才是真的沒有。

use deskkit_sdk::{GpuDetailSnapshot, GpuEngineUsage};

use crate::history::MAX_GAP_MS;

/// 一項讀數最近一次的值與時間。
#[derive(Debug)]
struct Held<T>(Option<(u64, T)>);

impl<T> Default for Held<T> {
    fn default() -> Self {
        Self(None)
    }
}

/// `at` 的讀數在 `now_ms` 是否還能沿用；系統時間往回調時不沿用。
fn recent(at: u64, now_ms: u64) -> bool {
    now_ms.checked_sub(at).is_some_and(|age| age < MAX_GAP_MS)
}

impl<T: Copy> Held<T> {
    fn bridge(&mut self, now_ms: u64, value: Option<T>) -> Option<T> {
        if let Some(value) = value {
            self.0 = Some((now_ms, value));
        }
        self.0
            .filter(|(at, _)| recent(*at, now_ms))
            .map(|(_, value)| value)
    }
}

/// 顯示卡細項裡每一項最近的讀數。
#[derive(Debug, Default)]
pub struct GpuGap {
    adapter: String,
    engines: Vec<(u64, GpuEngineUsage)>,
    /// 這張顯示卡最多列過幾行
    rows: usize,
    dedicated: Held<(u64, u64)>,
    shared: Held<(u64, u64)>,
    temperature: Held<f32>,
}

impl GpuGap {
    /// 補上 `detail` 裡短暫缺漏的項目；整份都沒有時傳入預設值。
    pub fn bridge(&mut self, now_ms: u64, detail: &mut GpuDetailSnapshot) {
        if !detail.adapter_name.is_empty() && detail.adapter_name != self.adapter {
            // 換了一張顯示卡：先前的讀數不是它的
            *self = Self {
                adapter: detail.adapter_name.clone(),
                ..Self::default()
            };
        }
        self.engines.retain(|(at, _)| recent(*at, now_ms));
        for engine in &detail.engines {
            match self.engines.iter_mut().find(|(_, e)| e.kind == engine.kind) {
                Some(held) => *held = (now_ms, engine.clone()),
                None => self.engines.push((now_ms, engine.clone())),
            }
        }
        // 只補回少掉的行數：清單滿了時換一項進來、另一項出去，不是漏讀
        self.rows = self.rows.max(detail.engines.len());
        if self.engines.len() > detail.engines.len() && detail.engines.len() < self.rows {
            for (_, held) in &self.engines {
                if detail.engines.len() < self.rows
                    && !detail.engines.iter().any(|e| e.kind == held.kind)
                {
                    detail.engines.push(held.clone());
                }
            }
            detail
                .engines
                .sort_by(|a, b| b.utilization_pct.total_cmp(&a.utilization_pct));
        }
        let known = |used, total| (total > 0).then_some((used, total));
        let dedicated = known(detail.dedicated_used_bytes, detail.dedicated_total_bytes);
        (detail.dedicated_used_bytes, detail.dedicated_total_bytes) =
            self.dedicated.bridge(now_ms, dedicated).unwrap_or_default();
        let shared = known(detail.shared_used_bytes, detail.shared_total_bytes);
        (detail.shared_used_bytes, detail.shared_total_bytes) =
            self.shared.bridge(now_ms, shared).unwrap_or_default();
        let celsius = detail.temperature_c.filter(|c| c.is_finite());
        detail.temperature_c = self.temperature.bridge(now_ms, celsius);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 滿的清單裡換了一種引擎：行數不變；真的少一行才補回。
    #[test]
    fn a_full_list_that_changes_members_keeps_its_length() {
        let detail = |kinds: &[&str]| GpuDetailSnapshot {
            adapter_name: "GPU".to_string(),
            engines: kinds
                .iter()
                .map(|kind| GpuEngineUsage {
                    kind: (*kind).to_string(),
                    utilization_pct: 1.0,
                })
                .collect(),
            ..GpuDetailSnapshot::default()
        };
        let mut gap = GpuGap::default();
        for (beat, kinds) in [["a", "b"], ["a", "c"], ["b", "a"]].iter().enumerate() {
            let mut now = detail(kinds);
            gap.bridge(10_000 + beat as u64 * 1_000, &mut now);
            assert_eq!(now.engines, detail(kinds).engines, "第 {beat} 拍");
        }
        let mut short = detail(&["a"]);
        gap.bridge(13_000, &mut short);
        assert_eq!(short.engines.len(), 2);
    }
}
