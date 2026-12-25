//! 集中式參考計數（Reference-Counted）遙測訂閱匯流排（支援頻道獨立最小間隔與分段權限遮罩）。
//!
//! 確保「無人訂閱 = 0% 輪詢；多人訂閱 = 僅採集一次；休眠中 = 全面暫停；未授權頻道 = 強制遮罩為 `None`」。

#![forbid(unsafe_code)]

use std::collections::HashMap;

use deskkit_common::{MaskedTelemetryBatch, PerformanceBatch, WidgetManifest};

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
    /// 本機固定磁碟機空間使用率（30 秒低頻採集）
    DiskSpace,
    /// 系統主輸出音量與靜音狀態（Core Audio）
    AudioVolume,
    /// 系統開機累計運行時間（30 秒低頻採集）
    SystemUptime,
    /// 無線週邊裝置電量（60 秒低頻採集）
    WirelessDevices,
    /// GPU 引擎使用率與 VRAM 摘要（PDH GPU Engine + DXGI）
    GpuEngine,
    /// Windows SMTC 正在播放媒體會話狀態
    MediaNowPlaying,
    /// 每邏輯處理器使用率與頻率（PDH `Processor Information(*)`）
    CpuCores,
    /// 處理序排行（`NtQuerySystemInformation`，2 秒採集）
    ProcessTop,
    /// 實體磁碟讀寫速率與活動時間（PDH `PhysicalDisk(*)`）
    DiskIo,
    /// GPU 各引擎使用率、專用與共用視訊記憶體、可得時的溫度（2 秒採集）
    GpuDetail,
    /// 記憶體細項：已認可、快取與核心集區（`GetPerformanceInfo`，2 秒採集）
    MemoryDetail,
    /// ACPI 溫度區域（PDH `Thermal Zone Information(*)`，5 秒低頻採集）
    ThermalZones,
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
            Self::DiskSpace => "disk.space",
            Self::AudioVolume => "audio.volume",
            Self::SystemUptime => "system.uptime",
            Self::WirelessDevices => "power.wireless_devices",
            Self::GpuEngine => "gpu.engine",
            Self::MediaNowPlaying => "media.now_playing",
            Self::CpuCores => "cpu.cores",
            Self::ProcessTop => "process.top",
            Self::DiskIo => "disk.io",
            Self::GpuDetail => "gpu.detail",
            Self::MemoryDetail => "memory.detail",
            Self::ThermalZones => "sensors.thermal",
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
            "disk.space" => Some(Self::DiskSpace),
            "audio.volume" => Some(Self::AudioVolume),
            "system.uptime" => Some(Self::SystemUptime),
            "power.wireless_devices" => Some(Self::WirelessDevices),
            "gpu.engine" => Some(Self::GpuEngine),
            "media.now_playing" => Some(Self::MediaNowPlaying),
            "cpu.cores" => Some(Self::CpuCores),
            "process.top" => Some(Self::ProcessTop),
            "disk.io" => Some(Self::DiskIo),
            "gpu.detail" => Some(Self::GpuDetail),
            "memory.detail" => Some(Self::MemoryDetail),
            "sensors.thermal" => Some(Self::ThermalZones),
            _ => None,
        }
    }

    /// 各頻道預設最小採集間隔 (ms)，避免低頻變動指標（如電池、磁碟空間、運行時間、無線週邊）無謂輪詢。
    ///
    /// 500 ms 以下的頻道跟著使用者選的更新速度（[`crate::pace`]）；GPU 與記憶體細項最快每秒一次。
    /// 處理序排行每 2 秒（列舉最貴）；播放中的媒體改變時 Windows 會通知並立即讀取，每 2 秒一次只用來
    /// 補上沒有通知的播放器（兩次之間的播放位置由時間軸推算）。節拍都落在整秒或半秒，2 秒在每一種更新速度都剛好對齊。
    #[must_use]
    pub const fn default_min_interval_ms(self) -> u64 {
        match self {
            Self::CpuUtility | Self::NetworkThroughput | Self::AudioVolume => 250,
            Self::CpuCores | Self::DiskIo | Self::MemorySummary | Self::GpuEngine => 500,
            Self::GpuDetail | Self::MemoryDetail => 1_000,
            Self::ProcessTop | Self::MediaNowPlaying => 2_000,
            Self::ThermalZones => 4_900,
            Self::BatteryStatus => 10_000,
            Self::DiskSpace | Self::SystemUptime => 30_000,
            Self::WirelessDevices => 60_000,
        }
    }
}

/// 一組頻道。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChannelSet(u32);

impl ChannelSet {
    /// 所有頻道
    pub const ALL: Self = Self(u32::MAX);

    /// 加入一個頻道。
    pub const fn insert(&mut self, channel: TelemetryChannel) {
        self.0 |= 1 << channel as u32;
    }

    /// 是否包含這個頻道。
    #[must_use]
    pub const fn contains(self, channel: TelemetryChannel) -> bool {
        self.0 & (1 << channel as u32) != 0
    }

    /// 兩組合併。
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// 清掉這一組以外的頻道的數值。
    pub(crate) fn clear_others(
        self,
        batch: &mut MaskedTelemetryBatch,
        performance: &mut PerformanceBatch,
    ) {
        fn keep<T>(value: &mut Option<T>, wanted: bool) {
            if !wanted {
                *value = None;
            }
        }
        let has = |channel| self.contains(channel);
        keep(&mut batch.cpu, has(TelemetryChannel::CpuUtility));
        keep(&mut batch.memory, has(TelemetryChannel::MemorySummary));
        keep(&mut batch.network, has(TelemetryChannel::NetworkThroughput));
        keep(&mut batch.battery, has(TelemetryChannel::BatteryStatus));
        keep(&mut batch.disk, has(TelemetryChannel::DiskSpace));
        keep(&mut batch.audio, has(TelemetryChannel::AudioVolume));
        keep(&mut batch.system, has(TelemetryChannel::SystemUptime));
        keep(
            &mut batch.wireless_devices,
            has(TelemetryChannel::WirelessDevices),
        );
        keep(&mut batch.gpu, has(TelemetryChannel::GpuEngine));
        keep(&mut batch.media, has(TelemetryChannel::MediaNowPlaying));
        keep(
            &mut batch.media_timeline,
            has(TelemetryChannel::MediaNowPlaying),
        );
        let perf = performance;
        keep(&mut perf.cpu_cores, has(TelemetryChannel::CpuCores));
        keep(&mut perf.processes, has(TelemetryChannel::ProcessTop));
        keep(&mut perf.disk_io, has(TelemetryChannel::DiskIo));
        keep(&mut perf.gpu_detail, has(TelemetryChannel::GpuDetail));
        keep(&mut perf.memory_detail, has(TelemetryChannel::MemoryDetail));
        keep(&mut perf.thermal_zones, has(TelemetryChannel::ThermalZones));
    }

    /// 是否有小工具宣告的權限（`permissions.telemetry`）能讀到的頻道。
    #[must_use]
    pub fn any_declared(self, permissions: &[String]) -> bool {
        permissions
            .iter()
            .filter_map(|name| TelemetryChannel::from_permission_name(name))
            .any(|channel| self.contains(channel))
    }
}

/// 行程排行的第二次取樣離第一次多久，以整拍計；第一次不在整拍上時，實際可能短到約 0.3 秒，
/// 使用率以實際經過的時間計算。
pub const SECOND_SAMPLE_MS: u64 = 500;
/// 只為了背景工作（低電量通知）需要的頻道多久讀一次。
pub const BACKGROUND_INTERVAL_MS: u64 = 5 * 60 * 1_000;
/// 背景讀取無線電量之後多久取回結果：詢問裝置與收聽廣播需要幾秒。
const BACKGROUND_PICKUP_MS: u64 = 15_000;

/// 可抽換之底層感測器採集提供者（方便實機 Windows 採集與單元測試 Mock 切換）。
pub trait TelemetryProvider {
    /// 即將讀取 `due`。以兩次讀數相減的來源在這裡確認基線是最近的：頻道停了一陣子再訂閱、暫停後恢復時，
    /// 不可以把中間整段時間的平均當成現在的速率。
    fn prepare(&mut self, _due: ChannelSet) {}
    /// 採集 CPU 使用率與頻率資訊，寫入分段 `batch.cpu`。
    fn sample_cpu(&mut self, batch: &mut MaskedTelemetryBatch);
    /// 採集記憶體資訊，寫入分段 `batch.memory`。
    fn sample_memory(&mut self, batch: &mut MaskedTelemetryBatch);
    /// 採集網路上下傳與預設路由主網卡資訊，寫入分段 `batch.network`。
    fn sample_network(&mut self, batch: &mut MaskedTelemetryBatch);
    /// 採集電池與電源狀態，寫入分段 `batch.battery`。
    fn sample_battery(&mut self, batch: &mut MaskedTelemetryBatch);
    /// 採集本機固定磁碟機空間使用摘要，寫入分段 `batch.disk`。
    fn sample_disk(&mut self, batch: &mut MaskedTelemetryBatch);
    /// 採集系統主輸出音量與靜音狀態，寫入分段 `batch.audio`。
    fn sample_audio(&mut self, batch: &mut MaskedTelemetryBatch);
    /// 音量改變時會主動通知的來源不必每一拍輪詢：回傳現在適合的採集間隔 (ms)，`None` 為預設值。
    fn audio_interval_ms(&self) -> Option<u64> {
        None
    }
    /// 沒有卡片要音量了：放掉裝置與通知登記。
    fn release_audio(&mut self) {}
    /// 沒有卡片要媒體了：解除通知。
    fn release_media(&mut self) {}
    /// 採集系統開機運行秒數，寫入分段 `batch.system`。
    fn sample_system(&mut self, batch: &mut MaskedTelemetryBatch);
    /// 採集無線週邊裝置電量，寫入分段 `batch.wireless_devices`（預設誠實回傳空清單）。
    ///
    /// 可以只啟動背景採集，結果之後由 [`Self::poll_wireless_devices`] 取回。
    fn sample_wireless_devices(&mut self, batch: &mut MaskedTelemetryBatch) {
        batch.wireless_devices = Some(Vec::new());
    }
    /// 取回背景中完成的無線電量；有新結果並寫入 `batch.wireless_devices` 時回傳 `true`。
    ///
    /// 每一拍都會呼叫，實作不得詢問裝置或等待。
    fn poll_wireless_devices(&mut self, _batch: &mut MaskedTelemetryBatch) -> bool {
        false
    }
    /// 採集 GPU 引擎使用率與 VRAM 摘要，寫入分段 `batch.gpu`（不支援時回傳 `None`）。
    fn sample_gpu(&mut self, _batch: &mut MaskedTelemetryBatch) {}
    /// 採集 Windows SMTC 正在播放媒體快照，寫入分段 `batch.media`（無播放時回傳 `None`）。
    fn sample_media(&mut self, _batch: &mut MaskedTelemetryBatch) {}
    /// 剛完成的 [`Self::sample_cpu_cores`] 同一次查詢也有全部處理器的合計時，寫入 `batch.cpu` 並回傳
    /// `true`；`false` 時改呼叫 [`Self::sample_cpu`]。
    fn cpu_from_cores(&mut self, _batch: &mut MaskedTelemetryBatch) -> bool {
        false
    }
    /// 採集每邏輯處理器使用率與頻率，寫入 `perf.cpu_cores`（不支援時維持 `None`）。
    fn sample_cpu_cores(&mut self, _perf: &mut PerformanceBatch) {}
    /// 採集處理序排行，寫入 `perf.processes`（不支援時維持 `None`）。
    fn sample_processes(&mut self, _perf: &mut PerformanceBatch) {}
    /// 採集實體磁碟讀寫活動，寫入 `perf.disk_io`（不支援時維持 `None`）。
    fn sample_disk_io(&mut self, _perf: &mut PerformanceBatch) {}
    /// 採集 GPU 各引擎與視訊記憶體細項，寫入 `perf.gpu_detail`（不支援時維持 `None`）。
    fn sample_gpu_detail(&mut self, _perf: &mut PerformanceBatch) {}
    /// 採集記憶體細項，寫入 `perf.memory_detail`（不支援時維持 `None`）。
    fn sample_memory_detail(&mut self, _perf: &mut PerformanceBatch) {}
    /// 採集 ACPI 溫度區域，寫入 `perf.thermal_zones`（硬體未提供時為空清單，絕不造假）。
    fn sample_thermal_zones(&mut self, _perf: &mut PerformanceBatch) {}
}

/// 集中式遙測匯流排（含頻道獨立最小採集間隔與 Manifest 權限遮罩輸出）。
pub struct TelemetryHub<P: TelemetryProvider> {
    provider: P,
    ref_counts: HashMap<TelemetryChannel, usize>,
    /// 沒有卡片顯示也要偶爾讀一次的頻道；暫停中照樣讀取
    background: Vec<TelemetryChannel>,
    /// 最近一次 `tick()` 讀取的頻道
    sampled: ChannelSet,
    /// 要求了新的無線電量、還沒取回結果：最晚什麼時候去取
    pickup_at: Option<u64>,
    /// 最近一次 `tick()` 取回了新的無線電量（不是只有要求）
    wireless_arrived: bool,
    min_intervals_ms: HashMap<TelemetryChannel, u64>,
    last_sampled_ms: HashMap<TelemetryChannel, u64>,
    suspended: bool,
    /// 最近一次 `tick()` 是否實際採集到任何頻道；工作執行緒據此決定是否通知 UI 執行緒。
    /// 正在兩拍之間補採集（見 [`Self::tick_between`]）
    between_ticks: bool,
    latest: MaskedTelemetryBatch,
    latest_performance: PerformanceBatch,
}

impl<P: TelemetryProvider> TelemetryHub<P> {
    /// 建立新的遙測匯流排。
    #[must_use]
    pub fn new(provider: P) -> Self {
        Self {
            provider,
            ref_counts: HashMap::new(),
            background: Vec::new(),
            sampled: ChannelSet::default(),
            pickup_at: None,
            wireless_arrived: false,
            min_intervals_ms: HashMap::new(),
            last_sampled_ms: HashMap::new(),
            suspended: false,
            between_ticks: false,
            latest: MaskedTelemetryBatch::default(),
            latest_performance: PerformanceBatch::default(),
        }
    }

    /// 自訂特定頻道的最小採集間隔 (ms)。
    pub fn set_channel_min_interval_ms(&mut self, channel: TelemetryChannel, interval_ms: u64) {
        self.min_intervals_ms.insert(channel, interval_ms);
    }

    /// 增加指定頻道的訂閱計數。
    pub fn subscribe(&mut self, channel: TelemetryChannel) {
        *self.ref_counts.entry(channel).or_insert(0) += 1;
    }

    /// 依小工具 Manifest 批次訂閱所有已宣告的遙測頻道。
    pub fn subscribe_manifest(&mut self, manifest: &WidgetManifest) {
        for perm in &manifest.permissions.telemetry {
            if let Some(channel) = TelemetryChannel::from_permission_name(perm) {
                self.subscribe(channel);
            }
        }
    }

    /// 減少指定頻道的訂閱計數（歸零後即停止該頻道採集）。
    pub fn unsubscribe(&mut self, channel: TelemetryChannel) {
        if let Some(count) = self.ref_counts.get_mut(&channel) {
            if *count <= 1 {
                self.ref_counts.remove(&channel);
                self.last_sampled_ms.remove(&channel);
                self.clear_unused();
            } else {
                *count -= 1;
            }
        }
    }

    /// 以一份完整清單取代目前的訂閱（`FP-14`：常駐單一遙測執行緒，增刪小工具時就地調整頻道）。
    ///
    /// 清單外的頻道停止採集並清除其採集時間戳；清單內原本就在採集的頻道保留時間戳，
    /// 不會因為其他小工具的增刪而被迫重新取樣。
    pub fn set_channels(&mut self, channels: &[TelemetryChannel]) {
        self.ref_counts.retain(|ch, _| channels.contains(ch));
        let background = &self.background;
        self.last_sampled_ms
            .retain(|ch, _| channels.contains(ch) || background.contains(ch));
        for &ch in channels {
            self.ref_counts.entry(ch).or_insert(1);
        }
        if !channels.contains(&TelemetryChannel::AudioVolume) {
            self.provider.release_audio();
        }
        if !channels.contains(&TelemetryChannel::MediaNowPlaying) {
            self.provider.release_media();
        }
        self.clear_unused();
    }

    /// 清掉沒有人要的頻道留下的數值：之後再加回來的卡片不會先看到很久以前的速率或曲目。
    fn clear_unused(&mut self) {
        let wanted = self.wanted();
        wanted.clear_others(&mut self.latest, &mut self.latest_performance);
    }

    /// 卡片或背景工作要的頻道。
    #[must_use]
    pub fn wanted(&self) -> ChannelSet {
        let mut wanted = ChannelSet::default();
        for &channel in self.ref_counts.keys().chain(&self.background) {
            wanted.insert(channel);
        }
        wanted
    }

    /// 設定沒有卡片顯示也要每 [`BACKGROUND_INTERVAL_MS`] 讀一次的頻道。
    pub fn set_background(&mut self, channels: &[TelemetryChannel]) {
        if self.background == channels {
            return;
        }
        self.background = channels.to_vec();
        let shown = &self.ref_counts;
        self.last_sampled_ms
            .retain(|ch, _| shown.contains_key(ch) || channels.contains(ch));
        self.clear_unused();
    }

    /// 是否有背景工作需要的頻道。
    #[must_use]
    pub fn has_background(&self) -> bool {
        !self.background.is_empty()
    }

    /// 只剩背景工作時，距離下一次該醒來的毫秒數；沒有背景頻道時為 `None`。
    #[must_use]
    pub fn background_wait_ms(&self, now_ms: u64) -> Option<u64> {
        let due = |channel: &TelemetryChannel| {
            let Some(&last) = self.last_sampled_ms.get(channel) else {
                return 0;
            };
            // 時鐘往回調：不等到那個時間
            let next = last.min(now_ms) + BACKGROUND_INTERVAL_MS;
            next.saturating_sub(now_ms)
        };
        let next = self.background.iter().map(due).min()?;
        Some(match self.pickup_at.filter(|&at| at > now_ms) {
            Some(at) => next.min(BACKGROUND_PICKUP_MS).min(at - now_ms),
            None => next,
        })
    }

    /// 最近一次 `tick()` 是否取回了新的無線電量。
    #[must_use]
    pub const fn wireless_arrived(&self) -> bool {
        self.wireless_arrived
    }

    /// 最近一次 `tick()` 讀取的頻道。
    #[must_use]
    pub const fn sampled(&self) -> ChannelSet {
        self.sampled
    }

    fn mark(&mut self, channel: TelemetryChannel, timestamp_ms: u64) {
        self.last_sampled_ms.insert(channel, timestamp_ms);
        self.sampled.insert(channel);
    }

    /// 是否至少訂閱了一個頻道（工作執行緒據此在沒有頻道時停止計時器）。
    #[must_use]
    pub fn has_channels(&self) -> bool {
        !self.ref_counts.is_empty()
    }

    /// 目前至少有一個訂閱者的頻道（順序不固定）。
    #[must_use]
    pub fn active_channels(&self) -> Vec<TelemetryChannel> {
        self.ref_counts.keys().copied().collect()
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

    /// 清除所有頻道的最近採集時間戳，強制下一次 `tick()` 立即重新採集全部已訂閱頻道
    /// （供系統睡眠喚醒 `WM_POWERBROADCAST` 或裝置熱插拔時即時刷新使用）。
    pub fn invalidate_intervals(&mut self) {
        self.last_sampled_ms.clear();
    }

    /// 清除一個頻道的最近採集時間戳：下一次採集時一定讀取它。
    pub fn invalidate(&mut self, channel: TelemetryChannel) {
        self.last_sampled_ms.remove(&channel);
    }

    /// 兩拍之間的採集（音量通知、新增卡片、強制刷新）：只讀還沒有時間戳的頻道，其餘維持原本的節拍，
    /// 數字才會等間隔更新。
    pub fn tick_between(&mut self, timestamp_ms: u64) -> &MaskedTelemetryBatch {
        self.between_ticks = true;
        self.tick(timestamp_ms);
        self.between_ticks = false;
        &self.latest
    }

    fn channel_due(&self, channel: TelemetryChannel, now_ms: u64) -> bool {
        let shown = !self.suspended && self.is_active(channel);
        if !shown && !self.background.contains(&channel) {
            return false;
        }
        if self.between_ticks {
            return !self.last_sampled_ms.contains_key(&channel);
        }
        let min_interval = if shown {
            self.min_intervals_ms
                .get(&channel)
                .copied()
                .unwrap_or_else(|| channel.default_min_interval_ms())
        } else {
            BACKGROUND_INTERVAL_MS
        };
        match self.last_sampled_ms.get(&channel) {
            None => true,
            // 系統時間被往回調：上次的時間戳在未來，不等到那個時間才繼續
            Some(&prev) => now_ms < prev || now_ms - prev >= min_interval,
        }
    }

    /// 執行單次按需採集（遵守各頻道獨立最小採集間隔），並回傳最新共享分段批次。
    pub fn tick(&mut self, timestamp_ms: u64) -> &MaskedTelemetryBatch {
        self.sampled = ChannelSet::default();
        self.wireless_arrived = false;
        if self.background.is_empty() && (self.suspended || self.ref_counts.is_empty()) {
            return &self.latest;
        }

        // 更新速度（wave 7）：僅在本拍實際採集到任何頻道時才前進快照時間戳——空拍（所有頻道
        // 都未到期）不再觸發小工具的一輪完整 `on_telemetry`，時間戳去重維持正確

        // 同一份資料只查詢一次：每核心的查詢已含合計，GPU 細項已含摘要，都在採集它們之後整理
        let cpu_with_cores = self.channel_due(TelemetryChannel::CpuUtility, timestamp_ms)
            && self.channel_due(TelemetryChannel::CpuCores, timestamp_ms);
        let gpu_with_detail = !self.suspended
            && self.is_active(TelemetryChannel::GpuEngine)
            && self.is_active(TelemetryChannel::GpuDetail)
            && (self.channel_due(TelemetryChannel::GpuDetail, timestamp_ms)
                || !self
                    .last_sampled_ms
                    .contains_key(&TelemetryChannel::GpuEngine));
        let mut due = ChannelSet::default();
        for &channel in self.ref_counts.keys() {
            if self.channel_due(channel, timestamp_ms) {
                due.insert(channel);
            }
        }
        self.provider.prepare(due);

        if !cpu_with_cores && self.channel_due(TelemetryChannel::CpuUtility, timestamp_ms) {
            self.provider.sample_cpu(&mut self.latest);
            self.mark(TelemetryChannel::CpuUtility, timestamp_ms);
        }
        if self.channel_due(TelemetryChannel::MemorySummary, timestamp_ms) {
            self.provider.sample_memory(&mut self.latest);
            self.mark(TelemetryChannel::MemorySummary, timestamp_ms);
        }
        if self.channel_due(TelemetryChannel::NetworkThroughput, timestamp_ms) {
            self.provider.sample_network(&mut self.latest);
            self.mark(TelemetryChannel::NetworkThroughput, timestamp_ms);
        }
        if self.channel_due(TelemetryChannel::BatteryStatus, timestamp_ms) {
            self.provider.sample_battery(&mut self.latest);
            self.mark(TelemetryChannel::BatteryStatus, timestamp_ms);
        }
        if self.channel_due(TelemetryChannel::DiskSpace, timestamp_ms) {
            self.provider.sample_disk(&mut self.latest);
            self.mark(TelemetryChannel::DiskSpace, timestamp_ms);
        }
        if self.channel_due(TelemetryChannel::AudioVolume, timestamp_ms) {
            self.provider.sample_audio(&mut self.latest);
            self.mark(TelemetryChannel::AudioVolume, timestamp_ms);
            if let Some(interval) = self.provider.audio_interval_ms() {
                self.min_intervals_ms
                    .insert(TelemetryChannel::AudioVolume, interval);
            }
        }
        if self.channel_due(TelemetryChannel::SystemUptime, timestamp_ms) {
            self.provider.sample_system(&mut self.latest);
            self.mark(TelemetryChannel::SystemUptime, timestamp_ms);
        }
        if self.channel_due(TelemetryChannel::WirelessDevices, timestamp_ms) {
            // 先取回上一輪的結果，再要求新的一輪
            self.wireless_arrived = self.provider.poll_wireless_devices(&mut self.latest);
            self.provider.sample_wireless_devices(&mut self.latest);
            self.mark(TelemetryChannel::WirelessDevices, timestamp_ms);
            self.pickup_at = Some(timestamp_ms + BACKGROUND_PICKUP_MS);
        } else if (self.is_active(TelemetryChannel::WirelessDevices)
            || self.background.contains(&TelemetryChannel::WirelessDevices))
            && self.provider.poll_wireless_devices(&mut self.latest)
        {
            self.wireless_arrived = true;
            self.pickup_at = None;
            self.sampled.insert(TelemetryChannel::WirelessDevices);
        }
        if !self.is_active(TelemetryChannel::GpuDetail)
            && self.channel_due(TelemetryChannel::GpuEngine, timestamp_ms)
        {
            self.provider.sample_gpu(&mut self.latest);
            self.mark(TelemetryChannel::GpuEngine, timestamp_ms);
        }
        if self.channel_due(TelemetryChannel::MediaNowPlaying, timestamp_ms) {
            self.provider.sample_media(&mut self.latest);
            self.mark(TelemetryChannel::MediaNowPlaying, timestamp_ms);
        }
        self.tick_performance(timestamp_ms);
        self.fill_from_shared_queries(cpu_with_cores, gpu_with_detail, timestamp_ms);
        if self.last_tick_sampled() {
            self.latest.timestamp_ms = timestamp_ms;
        }

        &self.latest
    }

    /// 這一拍的每核心與 GPU 細項已經查詢過：由同一次讀數整理出合計與摘要。
    fn fill_from_shared_queries(&mut self, cpu: bool, gpu: bool, timestamp_ms: u64) {
        if cpu {
            if !self.provider.cpu_from_cores(&mut self.latest) {
                self.provider.sample_cpu(&mut self.latest);
            }
            self.mark(TelemetryChannel::CpuUtility, timestamp_ms);
        }
        if gpu {
            // 摘要與細項同一次讀數：兩張卡片不會顯示不同的 GPU 數字
            self.latest.gpu = self
                .latest_performance
                .gpu_detail
                .as_ref()
                .and_then(crate::perf_collectors::gpu_summary);
            self.mark(TelemetryChannel::GpuEngine, timestamp_ms);
        }
    }

    /// 採集已訂閱且到期之進階效能頻道（無人訂閱的頻道完全不輪詢）。
    fn tick_performance(&mut self, timestamp_ms: u64) {
        type Sampler<P> = fn(&mut P, &mut PerformanceBatch);
        let samplers: [(TelemetryChannel, Sampler<P>); 6] = [
            (TelemetryChannel::CpuCores, P::sample_cpu_cores),
            (TelemetryChannel::ProcessTop, P::sample_processes),
            (TelemetryChannel::DiskIo, P::sample_disk_io),
            (TelemetryChannel::GpuDetail, P::sample_gpu_detail),
            (TelemetryChannel::MemoryDetail, P::sample_memory_detail),
            (TelemetryChannel::ThermalZones, P::sample_thermal_zones),
        ];
        for (channel, sampler) in samplers {
            if self.channel_due(channel, timestamp_ms) {
                sampler(&mut self.provider, &mut self.latest_performance);
                // 行程的處理器排行要兩次取樣才算得出來：第一次之後不等完整的間隔，下一拍就再讀
                let early = channel == TelemetryChannel::ProcessTop && self.awaits_cpu_ranking();
                let lead = if early {
                    channel
                        .default_min_interval_ms()
                        .saturating_sub(SECOND_SAMPLE_MS)
                } else {
                    0
                };
                self.mark(channel, timestamp_ms.saturating_sub(lead));
            }
        }
    }

    /// 已經有行程清單，但還沒有處理器排行。
    fn awaits_cpu_ranking(&self) -> bool {
        self.latest_performance
            .processes
            .as_ref()
            .is_some_and(|p| p.top_cpu.is_empty() && !p.top_memory.is_empty())
    }

    /// 取得最近一次採集之進階效能批次（未遮罩；跨沙盒邊界前由執行期依 Manifest 遮罩）。
    #[must_use]
    pub const fn latest_performance(&self) -> &PerformanceBatch {
        &self.latest_performance
    }

    /// 最近一次 `tick()` 是否實際採集到任何頻道；工作執行緒僅在此為 true 時通知 UI 執行緒
    /// （空拍不佔用喚醒預算，主迴圈也已依快照時間戳去重）。
    #[must_use]
    pub const fn last_tick_sampled(&self) -> bool {
        self.sampled.0 != 0
    }

    /// 取得最近一次採集之原始完整快照。
    #[must_use]
    pub const fn latest(&self) -> &MaskedTelemetryBatch {
        &self.latest
    }

    /// 取得依指定小工具 `manifest.toml` 權限遮罩後的專屬安全快照。
    #[must_use]
    pub fn latest_masked_for(&self, manifest: &WidgetManifest) -> MaskedTelemetryBatch {
        self.latest.mask_for_manifest(manifest)
    }
}

#[cfg(test)]
mod tests {
    use deskkit_common::{
        AudioSnapshot, BatterySnapshot, CpuSnapshot, DiskSnapshot, DiskVolumeSnapshot,
        MemorySnapshot, NetworkSnapshot, SystemSnapshot, WirelessDeviceBattery, WirelessDeviceKind,
    };

    use super::*;

    #[derive(Default)]
    struct CountingMockProvider {
        cpu: usize,
        mem: usize,
        net: usize,
        bat: usize,
        disk: usize,
        audio: usize,
        system: usize,
        wireless: usize,
        cores: usize,
        processes: usize,
    }

    impl TelemetryProvider for CountingMockProvider {
        fn sample_cpu(&mut self, batch: &mut MaskedTelemetryBatch) {
            self.cpu += 1;
            batch.cpu = Some(CpuSnapshot {
                total_utility_pct: 23.5,
                frequency_mhz: 3600,
                logical_cores: 16,
            });
        }

        fn sample_memory(&mut self, batch: &mut MaskedTelemetryBatch) {
            self.mem += 1;
            batch.memory = Some(MemorySnapshot {
                used_bytes: 8_000,
                total_bytes: 16_000,
                available_bytes: 8_000,
                used_pct: 50.0,
            });
        }

        fn sample_network(&mut self, batch: &mut MaskedTelemetryBatch) {
            self.net += 1;
            batch.network = Some(NetworkSnapshot {
                interface_name: "Ethernet".to_string(),
                is_connected: true,
                rx_bytes_per_sec: 1_048_576,
                tx_bytes_per_sec: 65_536,
                ..NetworkSnapshot::default()
            });
        }

        fn sample_battery(&mut self, batch: &mut MaskedTelemetryBatch) {
            self.bat += 1;
            batch.battery = Some(BatterySnapshot {
                percent: Some(88),
                ac_powered: true,
                battery_saver: false,
                remaining_secs: None,
                ..BatterySnapshot::default()
            });
        }

        fn sample_disk(&mut self, batch: &mut MaskedTelemetryBatch) {
            self.disk += 1;
            batch.disk = Some(DiskSnapshot {
                volumes: vec![DiskVolumeSnapshot {
                    mount: "C:\\".to_string(),
                    used_bytes: 256_000_000_000,
                    total_bytes: 512_000_000_000,
                    free_bytes: 256_000_000_000,
                    used_pct: 50.0,
                }],
            });
        }

        fn sample_audio(&mut self, batch: &mut MaskedTelemetryBatch) {
            self.audio += 1;
            batch.audio = Some(AudioSnapshot {
                volume_pct: 60,
                muted: false,
            });
        }

        fn sample_system(&mut self, batch: &mut MaskedTelemetryBatch) {
            self.system += 1;
            batch.system = Some(SystemSnapshot { uptime_secs: 7200 });
        }

        fn sample_wireless_devices(&mut self, batch: &mut MaskedTelemetryBatch) {
            self.wireless += 1;
            batch.wireless_devices = Some(vec![WirelessDeviceBattery {
                name: "MX Master 3S".to_string(),
                kind: WirelessDeviceKind::Mouse,
                percent: 76,
                charging: false,
                protocol: "Bluetooth".to_string(),
                details: None,
            }]);
        }

        fn sample_cpu_cores(&mut self, perf: &mut PerformanceBatch) {
            self.cores += 1;
            perf.cpu_cores = Some(deskkit_common::CpuCoresSnapshot::default());
        }

        fn sample_processes(&mut self, perf: &mut PerformanceBatch) {
            self.processes += 1;
            perf.processes = Some(deskkit_common::ProcessSnapshot::default());
        }
    }

    /// 第一次讀取只有記憶體排行：下一拍就讀第二次，之後回到原本的間隔。
    #[test]
    fn the_first_cpu_ranking_does_not_wait_for_a_full_interval() {
        #[derive(Default)]
        struct Processes(Vec<u64>, u64);
        impl TelemetryProvider for Processes {
            fn sample_cpu(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_memory(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_network(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_battery(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_disk(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_audio(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_system(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_processes(&mut self, perf: &mut PerformanceBatch) {
                self.0.push(self.1);
                let list = vec![deskkit_common::ProcessSample {
                    name: "app".to_string(),
                    instances: 1,
                    cpu_pct: 1.0,
                    memory_bytes: 1,
                }];
                perf.processes = Some(deskkit_common::ProcessSnapshot {
                    top_cpu: if self.0.len() > 1 {
                        list.clone()
                    } else {
                        Vec::new()
                    },
                    top_memory: list,
                    ..deskkit_common::ProcessSnapshot::default()
                });
            }
        }
        let mut hub = TelemetryHub::new(Processes::default());
        hub.subscribe(TelemetryChannel::ProcessTop);
        hub.provider.1 = 10_300;
        hub.tick_between(10_300);
        for now in (10_500..=16_000).step_by(500) {
            hub.provider.1 = now;
            hub.tick(now);
        }
        assert_eq!(hub.provider.0, [10_300, 11_000, 13_000, 15_000]);
    }

    #[test]
    fn performance_channels_poll_only_when_subscribed_and_respect_intervals() {
        let mut hub = TelemetryHub::new(CountingMockProvider::default());

        // 只訂閱基礎 CPU：進階效能頻道完全不得輪詢
        hub.subscribe(TelemetryChannel::CpuUtility);
        hub.tick(1_000);
        assert_eq!(hub.provider.cores, 0);
        assert_eq!(hub.provider.processes, 0);
        assert!(hub.latest_performance().is_empty());

        hub.subscribe(TelemetryChannel::CpuCores);
        hub.subscribe(TelemetryChannel::ProcessTop);
        hub.tick(2_000);
        assert_eq!(hub.provider.cores, 1);
        assert_eq!(hub.provider.processes, 1);

        // 1 秒後：每核心 (500ms) 再採一次，處理序排行 (2 秒) 尚未到期
        hub.tick(3_000);
        assert_eq!(hub.provider.cores, 2);
        assert_eq!(hub.provider.processes, 1);
        hub.tick(4_000);
        assert_eq!(hub.provider.processes, 2);

        // 退訂後停止採集
        hub.unsubscribe(TelemetryChannel::CpuCores);
        hub.tick(5_000);
        assert_eq!(hub.provider.cores, 3);

        assert_eq!(
            TelemetryChannel::from_permission_name("disk.io"),
            Some(TelemetryChannel::DiskIo)
        );
        for ch in [
            TelemetryChannel::CpuCores,
            TelemetryChannel::ProcessTop,
            TelemetryChannel::DiskIo,
            TelemetryChannel::GpuDetail,
            TelemetryChannel::MemoryDetail,
            TelemetryChannel::ThermalZones,
        ] {
            assert_eq!(
                TelemetryChannel::from_permission_name(ch.as_permission_name()),
                Some(ch)
            );
            assert!(deskkit_common::is_known_telemetry_channel(
                ch.as_permission_name()
            ));
            assert!(ch.default_min_interval_ms() >= 500);
        }
    }

    #[test]
    fn only_polls_subscribed_channels_once_respects_intervals_and_masks() {
        let mut hub = TelemetryHub::new(CountingMockProvider::default());

        // 無訂閱時應為 0 次採集
        hub.tick(1_000);
        assert_eq!(hub.provider.cpu, 0);
        assert_eq!(hub.provider.net, 0);

        // 兩個小工具同時訂閱 CPU + 一個訂閱電池
        hub.subscribe(TelemetryChannel::CpuUtility);
        hub.subscribe(TelemetryChannel::CpuUtility);
        hub.subscribe(TelemetryChannel::BatteryStatus);

        let snap = hub.tick(2_000);
        assert!((snap.cpu.as_ref().expect("cpu").total_utility_pct - 23.5).abs() < f32::EPSILON);
        assert_eq!(hub.provider.cpu, 1);
        assert_eq!(hub.provider.bat, 1);
        assert_eq!(hub.provider.mem, 0);

        // 1 秒後再次 tick：CPU (250ms) 應該採集，但電池 (10000ms) 不應重複採集
        hub.tick(3_000);
        assert_eq!(hub.provider.cpu, 2);
        assert_eq!(hub.provider.bat, 1);

        // 驗證權限遮罩：僅授權 cpu.utility 的小工具看不到電池快照
        let cpu_only = WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.deskkit.cpu-only"
name = "CPU"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"
[permissions]
telemetry = ["cpu.utility"]
[refresh]
mode = "telemetry_push"
preferred_interval_ms = 1000
"#,
        )
        .expect("manifest");
        let masked = hub.latest_masked_for(&cpu_only);
        assert!(masked.cpu.is_some());
        assert!(masked.battery.is_none());

        // 進入全螢幕遊戲休眠：停止採集
        hub.set_suspended(true);
        hub.tick(20_000);
        assert_eq!(hub.provider.cpu, 2);
        assert_eq!(hub.provider.bat, 1);

        // 退訂歸零後停止採集
        hub.set_suspended(false);
        hub.unsubscribe(TelemetryChannel::CpuUtility);
        assert!(hub.is_active(TelemetryChannel::CpuUtility));
        hub.unsubscribe(TelemetryChannel::CpuUtility);
        assert!(!hub.is_active(TelemetryChannel::CpuUtility));
        hub.tick(30_000);
        assert_eq!(hub.provider.cpu, 2);
    }

    /// 退訂的頻道不留下舊的數值；低電量通知還要的電量照常保留。
    #[test]
    fn values_of_dropped_channels_are_cleared_unless_the_background_needs_them() {
        let mut hub = TelemetryHub::new(CountingMockProvider::default());
        hub.set_background(&[TelemetryChannel::BatteryStatus]);
        hub.set_channels(&[
            TelemetryChannel::NetworkThroughput,
            TelemetryChannel::BatteryStatus,
            TelemetryChannel::MemorySummary,
        ]);
        hub.tick(1_000);
        hub.latest.media = Some(deskkit_common::MediaSnapshot::default());
        hub.latest.media_timeline = Some(deskkit_common::media_timeline::MediaTimeline::default());
        hub.latest_performance.disk_io = Some(deskkit_common::DiskIoSnapshot::default());
        assert!(hub.latest().network.is_some() && hub.latest().battery.is_some());

        hub.set_channels(&[TelemetryChannel::MemorySummary]);
        assert!(hub.latest().memory.is_some());
        assert_eq!(hub.latest().network, None);
        assert_eq!(hub.latest().media, None);
        assert_eq!(hub.latest().media_timeline, None);
        assert!(hub.latest_performance().is_empty());
        assert!(hub.latest().battery.is_some(), "背景仍要的電量");
        // 所有卡片都關掉這個設定
        hub.set_background(&[]);
        assert_eq!(hub.latest().battery, None);
        hub.unsubscribe(TelemetryChannel::MemorySummary);
        assert_eq!(hub.latest().memory, None);
    }

    /// 宣稱的間隔就是實際的間隔：每一種更新速度下，媒體與處理序排行都是每 2 秒一次。
    #[test]
    fn media_and_processes_are_read_every_two_seconds_at_every_rate() {
        #[derive(Default)]
        struct Counting(Vec<u64>, u64);
        impl TelemetryProvider for Counting {
            fn sample_cpu(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_memory(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_network(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_battery(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_disk(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_audio(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_system(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_media(&mut self, _: &mut MaskedTelemetryBatch) {
                self.0.push(self.1);
            }
            fn sample_processes(&mut self, _: &mut PerformanceBatch) {
                self.0.push(self.1);
            }
        }
        for beat in [500, 1_000, 2_000] {
            for channel in [
                TelemetryChannel::MediaNowPlaying,
                TelemetryChannel::ProcessTop,
            ] {
                let mut hub = TelemetryHub::new(Counting::default());
                hub.subscribe(channel);
                for now in (10_000..=16_000).step_by(beat) {
                    hub.provider.1 = now;
                    hub.tick(now);
                }
                assert_eq!(
                    hub.provider.0,
                    [10_000, 12_000, 14_000, 16_000],
                    "{channel:?} {beat}"
                );
            }
        }
    }

    /// 看不到卡片時，只有背景要的頻道每 5 分鐘讀一次；暫停中也一樣，其他頻道完全不讀。
    #[test]
    fn background_channels_keep_a_slow_rate_when_nothing_is_shown() {
        let mut hub = TelemetryHub::new(CountingMockProvider::default());
        hub.subscribe(TelemetryChannel::CpuUtility);
        hub.set_background(&[
            TelemetryChannel::BatteryStatus,
            TelemetryChannel::WirelessDevices,
        ]);
        hub.set_suspended(true);
        let t0 = 1_000_000;
        hub.tick(t0);
        let reads = |hub: &TelemetryHub<CountingMockProvider>| {
            (hub.provider.cpu, hub.provider.bat, hub.provider.wireless)
        };
        assert_eq!(reads(&hub), (0, 1, 1));
        // 要求之後 15 秒來取結果；中間被叫醒也不會忘記
        assert_eq!(hub.background_wait_ms(t0), Some(BACKGROUND_PICKUP_MS));
        hub.tick(t0 + 5_000);
        assert_eq!(hub.background_wait_ms(t0 + 5_000), Some(10_000));
        hub.tick(t0 + 15_000);
        assert_eq!(hub.background_wait_ms(t0 + 15_000), Some(285_000));
        assert_eq!(reads(&hub), (0, 1, 1));
        hub.tick(t0 + BACKGROUND_INTERVAL_MS);
        assert_eq!(reads(&hub), (0, 2, 2));
        // 其他卡片在顯示：不增加讀取次數
        hub.set_suspended(false);
        for second in 1..=60 {
            hub.tick(t0 + BACKGROUND_INTERVAL_MS + second * 1_000);
        }
        assert_eq!((hub.provider.bat, hub.provider.wireless), (2, 2));
        assert!(hub.provider.cpu > 10);
        // 沒有人要了
        hub.set_background(&[]);
        assert_eq!(hub.background_wait_ms(t0), None);
        hub.set_suspended(true);
        hub.tick(t0 + 10 * BACKGROUND_INTERVAL_MS);
        assert_eq!((hub.provider.bat, hub.provider.wireless), (2, 2));
    }

    /// 取樣前一定先讓來源確認基線，而且只列出這次要讀的頻道。
    #[test]
    fn sources_check_their_baselines_before_the_channels_that_are_due() {
        #[derive(Default)]
        struct Prepared(Vec<ChannelSet>);
        impl TelemetryProvider for Prepared {
            fn prepare(&mut self, due: ChannelSet) {
                self.0.push(due);
            }
            fn sample_cpu(&mut self, _: &mut MaskedTelemetryBatch) {
                assert!(
                    self.0
                        .last()
                        .is_some_and(|due| due.contains(TelemetryChannel::CpuUtility))
                );
            }
            fn sample_memory(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_network(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_battery(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_disk(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_audio(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_system(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_wireless_devices(&mut self, _: &mut MaskedTelemetryBatch) {}
        }
        let mut hub = TelemetryHub::new(Prepared::default());
        hub.set_channels(&[TelemetryChannel::CpuUtility, TelemetryChannel::DiskSpace]);
        hub.tick(10_000);
        hub.tick(20_000);
        assert_eq!(hub.provider.0.len(), 2, "每次取樣一次");
        let (first, second) = (hub.provider.0[0], hub.provider.0[1]);
        assert!(first.contains(TelemetryChannel::DiskSpace));
        assert!(second.contains(TelemetryChannel::CpuUtility));
        assert!(!second.contains(TelemetryChannel::DiskSpace));
        assert!(!second.contains(TelemetryChannel::DiskIo));
    }

    /// 無線電量在背景完成：到達的那一拍就交給小工具，不等下一個 60 秒。
    #[test]
    fn background_wireless_results_arrive_between_samples() {
        #[derive(Default)]
        struct Background {
            requests: usize,
            ready: bool,
        }
        impl TelemetryProvider for Background {
            fn sample_cpu(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_memory(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_network(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_battery(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_disk(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_audio(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_system(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_wireless_devices(&mut self, _: &mut MaskedTelemetryBatch) {
                self.requests += 1;
            }
            fn poll_wireless_devices(&mut self, batch: &mut MaskedTelemetryBatch) -> bool {
                let ready = std::mem::take(&mut self.ready);
                if ready {
                    batch.wireless_devices = Some(Vec::new());
                }
                ready
            }
        }
        let mut hub = TelemetryHub::new(Background::default());
        hub.subscribe(TelemetryChannel::WirelessDevices);
        assert!(hub.tick(1_000).wireless_devices.is_none());
        hub.tick(1_250);
        assert!(!hub.last_tick_sampled(), "還沒有結果時不通知");
        hub.provider.ready = true;
        assert!(hub.tick(1_500).wireless_devices.is_some());
        assert!(hub.last_tick_sampled());
        assert_eq!(hub.latest().timestamp_ms, 1_500);
        assert_eq!(hub.provider.requests, 1);
    }

    #[test]
    fn wireless_devices_channel_respects_60s_interval_and_masking() {
        let mut hub = TelemetryHub::new(CountingMockProvider::default());
        hub.subscribe(TelemetryChannel::WirelessDevices);

        hub.tick(1_000);
        assert_eq!(hub.provider.wireless, 1);

        // 30 秒後尚未達 60s 最小間隔，不應重複採集
        hub.tick(31_000);
        assert_eq!(hub.provider.wireless, 1);

        // 滿 60 秒後再次採集
        hub.tick(61_000);
        assert_eq!(hub.provider.wireless, 2);

        let permitted = WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.deskkit.battery"
name = "電池"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"
[permissions]
telemetry = ["power.wireless_devices"]
[refresh]
mode = "telemetry_push"
preferred_interval_ms = 10000
"#,
        )
        .expect("manifest");
        let masked = hub.latest_masked_for(&permitted);
        assert_eq!(masked.wireless_devices.as_ref().map(Vec::len), Some(1));
    }

    #[test]
    fn a_clock_set_back_does_not_stop_sampling() {
        let mut hub = TelemetryHub::new(CountingMockProvider::default());
        hub.subscribe(TelemetryChannel::CpuUtility);
        hub.subscribe(TelemetryChannel::WirelessDevices);
        hub.tick(7_200_000);
        assert_eq!((hub.provider.cpu, hub.provider.wireless), (1, 1));

        // 往回調一小時：下一拍就採集，快照帶著新的時間
        let back = 3_600_000;
        assert_eq!(hub.tick(back).timestamp_ms, back);
        assert!(hub.last_tick_sampled());
        assert_eq!((hub.provider.cpu, hub.provider.wireless), (2, 2));
        // 之後照原本的間隔，不會每一拍都重新採集
        hub.tick(back + 1_000);
        assert_eq!((hub.provider.cpu, hub.provider.wireless), (3, 2));
    }

    #[test]
    fn set_channels_replaces_subscriptions_and_keeps_surviving_timestamps() {
        let mut hub = TelemetryHub::new(CountingMockProvider::default());
        hub.subscribe(TelemetryChannel::CpuUtility);
        hub.subscribe(TelemetryChannel::CpuUtility);
        hub.subscribe(TelemetryChannel::MemorySummary);
        let _ = hub.tick(1_000);
        assert_eq!(hub.provider.cpu, 1);

        hub.set_channels(&[TelemetryChannel::CpuUtility, TelemetryChannel::DiskSpace]);
        assert!(hub.is_active(TelemetryChannel::CpuUtility));
        assert!(hub.is_active(TelemetryChannel::DiskSpace));
        assert!(!hub.is_active(TelemetryChannel::MemorySummary));
        assert_eq!(hub.active_channels().len(), 2);

        // CPU 在 1 秒間隔內不重新取樣（保留原時間戳），新加入的磁碟立即取樣
        let _ = hub.tick(1_200);
        assert_eq!(hub.provider.cpu, 1);
        assert_eq!(hub.provider.disk, 1);
        assert_eq!(hub.provider.mem, 1);

        hub.set_channels(&[]);
        assert_eq!(hub.active_channels().len(), 0);
    }

    /// 每一份資料一拍只查詢一次：合計取自每核心的查詢，GPU 摘要取自細項。
    #[test]
    fn shared_queries_run_once_and_fill_both_channels() {
        use deskkit_common::{GpuDetailSnapshot, GpuEngineUsage};

        #[derive(Default)]
        struct Shared {
            cpu: usize,
            cores: usize,
            gpu: usize,
            detail: usize,
            /// 每核心的查詢有沒有合計列
            has_total: bool,
        }
        impl TelemetryProvider for Shared {
            fn sample_cpu(&mut self, _: &mut MaskedTelemetryBatch) {
                self.cpu += 1;
            }
            fn sample_memory(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_network(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_battery(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_disk(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_audio(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_system(&mut self, _: &mut MaskedTelemetryBatch) {}
            fn sample_gpu(&mut self, _: &mut MaskedTelemetryBatch) {
                self.gpu += 1;
            }
            fn sample_cpu_cores(&mut self, _: &mut PerformanceBatch) {
                self.cores += 1;
            }
            fn cpu_from_cores(&mut self, batch: &mut MaskedTelemetryBatch) -> bool {
                if self.has_total {
                    batch.cpu = Some(CpuSnapshot::default());
                }
                self.has_total
            }
            fn sample_gpu_detail(&mut self, perf: &mut PerformanceBatch) {
                self.detail += 1;
                perf.gpu_detail = Some(GpuDetailSnapshot {
                    adapter_name: "RTX".to_string(),
                    engines: [("Copy", 4.0), ("3D", 31.0)]
                        .map(|(kind, utilization_pct)| GpuEngineUsage {
                            kind: kind.to_string(),
                            utilization_pct,
                        })
                        .to_vec(),
                    dedicated_used_bytes: 3_000,
                    dedicated_total_bytes: 8_000,
                    ..GpuDetailSnapshot::default()
                });
            }
        }

        let mut hub = TelemetryHub::new(Shared {
            has_total: true,
            ..Shared::default()
        });
        hub.set_channels(&[TelemetryChannel::CpuUtility, TelemetryChannel::GpuEngine]);
        hub.tick(1_000);
        assert_eq!((hub.provider.cpu, hub.provider.gpu), (1, 1));

        hub.set_channels(&[
            TelemetryChannel::CpuUtility,
            TelemetryChannel::CpuCores,
            TelemetryChannel::GpuEngine,
            TelemetryChannel::GpuDetail,
        ]);
        for second in 2..=5 {
            hub.tick(second * 1_000);
        }
        assert_eq!((hub.provider.cpu, hub.provider.cores), (1, 4));
        assert_eq!((hub.provider.gpu, hub.provider.detail), (1, 4));
        assert!(hub.latest().cpu.is_some());
        // 摘要與細項是同一次讀數
        let gpu = hub.latest().gpu.clone().expect("gpu");
        assert!((gpu.utilization_pct - 31.0).abs() < 0.01);
        assert_eq!((gpu.vram_used_bytes, gpu.vram_total_bytes), (3_000, 8_000));
        assert_eq!(gpu.adapter_name, "RTX");
        // 每半秒的節拍：細項維持每秒一次，摘要跟著它，不另外查詢
        hub.tick(5_500);
        assert_eq!((hub.provider.gpu, hub.provider.detail), (1, 4));

        // 查詢沒有合計列時改用原本的查詢
        hub.provider.has_total = false;
        hub.tick(6_000);
        assert_eq!((hub.provider.cpu, hub.provider.cores), (2, 6));

        // 細項早已採集，之後才加入摘要的卡片：不必等下一次細項
        hub.set_channels(&[TelemetryChannel::GpuDetail]);
        assert_eq!(hub.latest().gpu, None);
        assert!(hub.latest_performance().gpu_detail.is_some());
        hub.set_channels(&[TelemetryChannel::GpuDetail, TelemetryChannel::GpuEngine]);
        hub.tick_between(6_000);
        assert!(hub.last_tick_sampled() && hub.latest().gpu.is_some());
        assert_eq!((hub.provider.gpu, hub.provider.detail), (1, 5));
    }
}
