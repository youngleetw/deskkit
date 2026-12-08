//! 集中式參考計數（Reference-Counted）遙測訂閱匯流排。
//!
//! 確保「無人訂閱 = 0% 輪詢；多人訂閱 = 僅採集一次；休眠中 = 全面暫停」。

#![forbid(unsafe_code)]

use std::collections::HashMap;

use deskkit_common::TelemetrySnapshot;

/// 支援的系統遙測頻道。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TelemetryChannel {
    /// CPU 使用率與頻率（PDH `% Processor Utility`）
    CpuUtility,
    /// 記憶體使用摘要
    MemorySummary,
    /// 網路即時上下傳速率與活躍介面
    NetworkThroughput,
    /// 本機電池與外部電源狀態
    BatteryStatus,
}

impl TelemetryChannel {
    /// 對應 `manifest.toml` 的標準權限字串名稱。
    #[must_use]
    pub const fn as_permission_name(self) -> &'static str {
        match self {
            Self::CpuUtility => "cpu.utility",
            Self::MemorySummary => "memory.summary",
            Self::NetworkThroughput => "network.throughput",
            Self::BatteryStatus => "power.battery",
        }
    }

    /// 由權限字串反查頻道列舉。
    #[must_use]
    pub fn from_permission_name(name: &str) -> Option<Self> {
        match name {
            "cpu.utility" => Some(Self::CpuUtility),
            "memory.summary" => Some(Self::MemorySummary),
            "network.throughput" => Some(Self::NetworkThroughput),
            "power.battery" => Some(Self::BatteryStatus),
            _ => None,
        }
    }
}

/// 可抽換之底層感測器採集提供者（方便實機 Windows 採集與單元測試 Mock 切換）。
pub trait TelemetryProvider {
    /// 採集 CPU 使用率與核心資訊，寫入 `snapshot`。
    fn sample_cpu(&mut self, snapshot: &mut TelemetrySnapshot);
    /// 採集記憶體資訊，寫入 `snapshot`。
    fn sample_memory(&mut self, snapshot: &mut TelemetrySnapshot);
    /// 採集網路上下傳與連線狀態，寫入 `snapshot`。
    fn sample_network(&mut self, snapshot: &mut TelemetrySnapshot);
    /// 採集電池與電源狀態，寫入 `snapshot`。
    fn sample_battery(&mut self, snapshot: &mut TelemetrySnapshot);
}

/// 集中式遙測匯流排。
pub struct TelemetryHub<P: TelemetryProvider> {
    provider: P,
    ref_counts: HashMap<TelemetryChannel, usize>,
    suspended: bool,
    latest: TelemetrySnapshot,
}

impl<P: TelemetryProvider> TelemetryHub<P> {
    /// 建立新的遙測匯流排。
    #[must_use]
    pub fn new(provider: P) -> Self {
        Self {
            provider,
            ref_counts: HashMap::new(),
            suspended: false,
            latest: TelemetrySnapshot::default(),
        }
    }

    /// 增加指定頻道的訂閱計數。
    pub fn subscribe(&mut self, channel: TelemetryChannel) {
        *self.ref_counts.entry(channel).or_insert(0) += 1;
    }

    /// 減少指定頻道的訂閱計數（歸零後即停止該頻道採集）。
    pub fn unsubscribe(&mut self, channel: TelemetryChannel) {
        if let Some(count) = self.ref_counts.get_mut(&channel) {
            if *count <= 1 {
                self.ref_counts.remove(&channel);
            } else {
                *count -= 1;
            }
        }
    }

    /// 查詢指定頻道目前是否至少有一個訂閱者。
    #[must_use]
    pub fn is_active(&self, channel: TelemetryChannel) -> bool {
        self.ref_counts.get(&channel).copied().unwrap_or(0) > 0
    }

    /// 設定是否進入全螢幕遊戲 / 鎖屏休眠狀態。
    pub fn set_suspended(&mut self, suspended: bool) {
        self.suspended = suspended;
    }

    /// 執行單次按需採集，並回傳最新共享快照參考。
    pub fn tick(&mut self, timestamp_ms: u64) -> &TelemetrySnapshot {
        if self.suspended || self.ref_counts.is_empty() {
            return &self.latest;
        }

        self.latest.timestamp_ms = timestamp_ms;

        if self.is_active(TelemetryChannel::CpuUtility) {
            self.provider.sample_cpu(&mut self.latest);
        }
        if self.is_active(TelemetryChannel::MemorySummary) {
            self.provider.sample_memory(&mut self.latest);
        }
        if self.is_active(TelemetryChannel::NetworkThroughput) {
            self.provider.sample_network(&mut self.latest);
        }
        if self.is_active(TelemetryChannel::BatteryStatus) {
            self.provider.sample_battery(&mut self.latest);
        }

        &self.latest
    }

    /// 取得最近一次採集之快照。
    #[must_use]
    pub const fn latest(&self) -> &TelemetrySnapshot {
        &self.latest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct CountingMockProvider {
        cpu: usize,
        mem: usize,
        net: usize,
        bat: usize,
    }

    impl TelemetryProvider for CountingMockProvider {
        fn sample_cpu(&mut self, snapshot: &mut TelemetrySnapshot) {
            self.cpu += 1;
            snapshot.cpu_utility_pct = 23.5;
        }

        fn sample_memory(&mut self, snapshot: &mut TelemetrySnapshot) {
            self.mem += 1;
            snapshot.mem_used_pct = 51.0;
        }

        fn sample_network(&mut self, snapshot: &mut TelemetrySnapshot) {
            self.net += 1;
            snapshot.net_rx_bytes_per_sec = 1_048_576;
        }

        fn sample_battery(&mut self, snapshot: &mut TelemetrySnapshot) {
            self.bat += 1;
            snapshot.battery_pct = Some(88);
        }
    }

    #[test]
    fn only_polls_subscribed_channels_once_and_respects_suspend() {
        let mut hub = TelemetryHub::new(CountingMockProvider::default());

        // 無訂閱時應為 0 次採集
        hub.tick(1000);
        assert_eq!(hub.provider.cpu, 0);
        assert_eq!(hub.provider.net, 0);

        // 兩個小工具同時訂閱 CPU：tick 一次只採集一次
        hub.subscribe(TelemetryChannel::CpuUtility);
        hub.subscribe(TelemetryChannel::CpuUtility);
        let snap = hub.tick(2000);
        assert!((snap.cpu_utility_pct - 23.5).abs() < f32::EPSILON);
        assert_eq!(hub.provider.cpu, 1);
        assert_eq!(hub.provider.mem, 0);

        // 進入全螢幕遊戲休眠：停止採集
        hub.set_suspended(true);
        hub.tick(3000);
        assert_eq!(hub.provider.cpu, 1);

        // 退訂一次仍有一名訂閱者；退訂兩次歸零後停止採集
        hub.set_suspended(false);
        hub.unsubscribe(TelemetryChannel::CpuUtility);
        assert!(hub.is_active(TelemetryChannel::CpuUtility));
        hub.unsubscribe(TelemetryChannel::CpuUtility);
        assert!(!hub.is_active(TelemetryChannel::CpuUtility));
        hub.tick(4000);
        assert_eq!(hub.provider.cpu, 1);
    }
}
