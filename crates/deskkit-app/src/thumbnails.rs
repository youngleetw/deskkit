//! 小工具庫與設定頁預覽的縮圖產生（宿主端），以及縮圖與版面稽核共用的固定示意資料。
//!
//! - **共用引擎、暫時性沙盒**（`FP-15`）：縮圖實例與桌面共用同一個 [`WasmComponentHost`]（引擎、Linker、
//!   元件快取；桌面上已有的小工具不再反序列化），但以 [`WasmComponentHost::instantiate_precompiled_ephemeral`]
//!   載入：KV 只在記憶體、不讀寫小工具的資料檔，未命中的元件也不放進共用快取。同時最多保留
//!   [`MAX_LIVE_SANDBOXES`] 個實例（最近用過的留下），管理中心關閉時整組釋放。
//! - **磁碟快取**：縮圖像素存在 `%LOCALAPPDATA%\DeskKit\cache\thumbnails`（[`crate::thumb_disk_cache`]），
//!   第二次開啟起直接讀回，不跑沙盒；讀檔與寫檔都在背景執行緒，讀取中回覆「處理中」。
//! - **固定示意資料**：遙測、效能與裝置清單一律使用 [`demo_telemetry_batch`] / [`demo_performance_batch`]，
//!   時間固定在當地今天 10:09:30（[`preview_clock_ms`]），結果可重現，可以放心快取。
//! - **GPU 裝置遺失**：離屏繪製回報裝置遺失時不快取失敗，回覆「處理中」，稍後以新的離屏資源重試。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use deskkit_common::package::{InstalledWidgetPackage, PackageRegistry, serialize_config_kv};
use deskkit_common::ui_copy;
use deskkit_common::{
    AudioSnapshot, BatterySnapshot, CpuCoreSample, CpuCoresSnapshot, CpuSnapshot, DiskIoDevice,
    DiskIoSnapshot, DiskSnapshot, DiskVolumeSnapshot, FlatUiNode, GpuDetailSnapshot,
    GpuEngineUsage, GpuSnapshot, MaskedTelemetryBatch, MediaSnapshot, MemoryDetailSnapshot,
    MemorySnapshot, NetworkSnapshot, PerformanceBatch, ProcessSample, ProcessSnapshot,
    SystemSnapshot, ThemeMode, ThermalZone, WidgetSize, WirelessDeviceBattery, WirelessDeviceKind,
};
use deskkit_render::{
    ManagerCenterInput, ManagerPreviewThumbnail, ManagerThumbnail, ManagerThumbnailRequest,
    OffscreenRenderer, RenderError, RenderPacket, SharedGpuDevice, manager_thumbnail_requests,
};
use deskkit_runtime::{ComponentFrameContext, SandboxedComponentWidget, WasmComponentHost};

use crate::thumb_disk_cache::{self, CachedThumb, DiskKey, ThumbDiskCache};

/// 版面稽核使用的固定時間：2026-12-10 10:30（UTC+8），讓每次稽核的時鐘、日曆與倒數內容相同。
pub const DEMO_NOW_MS: u64 = 1_796_869_800_000;

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

/// 固定的示意遙測（非本機實測值）：每個欄位都有代表性的數值，卡面各區塊都看得到內容。
#[must_use]
pub fn demo_telemetry_batch(now_ms: u64) -> MaskedTelemetryBatch {
    let device = |name: &str, kind, percent, charging, protocol: &str| WirelessDeviceBattery {
        name: name.to_string(),
        kind,
        percent,
        charging,
        protocol: protocol.to_string(),
    };
    MaskedTelemetryBatch {
        timestamp_ms: now_ms,
        cpu: Some(CpuSnapshot {
            total_utility_pct: 27.0,
            frequency_mhz: 3_800,
            logical_cores: 12,
        }),
        memory: Some(MemorySnapshot {
            used_bytes: 19 * GIB + GIB / 4,
            total_bytes: 32 * GIB,
            available_bytes: 12 * GIB + 3 * GIB / 4,
            used_pct: 60.2,
        }),
        network: Some(NetworkSnapshot {
            interface_name: "Wi-Fi".to_string(),
            is_connected: true,
            rx_bytes_per_sec: 2_400_000,
            tx_bytes_per_sec: 380_000,
            wifi_ssid: Some("DeskKit-5G".to_string()),
            wifi_signal_pct: Some(82),
            // 正式版的收集器目前不量測延遲，一律回報 `None`
            latency_ms: None,
            local_ipv4: Some("192.168.1.24".to_string()),
        }),
        battery: Some(BatterySnapshot {
            percent: Some(76),
            ac_powered: false,
            battery_saver: false,
            remaining_secs: Some(4 * 3_600 + 12 * 60),
            designed_capacity_mwh: Some(70_000),
            full_charged_capacity_mwh: Some(63_000),
            health_pct: Some(90),
            cycle_count: Some(212),
        }),
        disk: Some(DiskSnapshot {
            volumes: vec![
                DiskVolumeSnapshot {
                    mount: "C:\\".to_string(),
                    used_bytes: 612 * GIB,
                    total_bytes: 952 * GIB,
                    free_bytes: 340 * GIB,
                    used_pct: 64.3,
                },
                DiskVolumeSnapshot {
                    mount: "D:\\".to_string(),
                    used_bytes: 1_210 * GIB,
                    total_bytes: 1_863 * GIB,
                    free_bytes: 653 * GIB,
                    used_pct: 64.9,
                },
            ],
        }),
        audio: Some(AudioSnapshot {
            volume_pct: 62,
            muted: false,
        }),
        system: Some(SystemSnapshot {
            uptime_secs: 3 * 86_400 + 5 * 3_600 + 42 * 60,
        }),
        wireless_devices: Some(vec![
            device(
                "MX Master 3S",
                WirelessDeviceKind::Mouse,
                78,
                false,
                "HID++",
            ),
            device(
                "Keychron K3 Pro",
                WirelessDeviceKind::Keyboard,
                54,
                true,
                "Bluetooth",
            ),
            device("AirPods Pro", WirelessDeviceKind::Headset, 12, false, "BLE"),
        ]),
        gpu: Some(GpuSnapshot {
            utilization_pct: 34.0,
            vram_used_bytes: 3 * GIB + GIB / 5,
            vram_total_bytes: 12 * GIB,
            adapter_name: "RTX 4070".to_string(),
        }),
        media: Some(MediaSnapshot {
            title: "Midnight City".to_string(),
            artist: "M83".to_string(),
            album: "Hurry Up, We're Dreaming".to_string(),
            source_app: "Spotify".to_string(),
            is_playing: true,
            position_secs: 98,
            duration_secs: 243,
        }),
    }
}

/// 固定的示意進階效能資料（非本機實測值）。
#[must_use]
pub fn demo_performance_batch() -> PerformanceBatch {
    let process = |name: &str, instances, cpu_pct, memory_mib: u64| ProcessSample {
        name: name.to_string(),
        instances,
        cpu_pct,
        memory_bytes: memory_mib * MIB,
    };
    let top_cpu = vec![
        process("chrome", 23, 18.4, 3_240),
        process("Code", 12, 6.2, 1_820),
        process("dwm", 1, 2.1, 140),
        process("explorer", 1, 1.4, 210),
        process("MsMpEng", 1, 0.9, 410),
        process("Spotify", 5, 0.6, 520),
        process("svchost", 77, 0.5, 690),
        process("System", 1, 0.3, 12),
    ];
    let mut top_memory = top_cpu.clone();
    top_memory.sort_by_key(|p| std::cmp::Reverse(p.memory_bytes));
    // 12 個邏輯處理器（6 核 12 緒）。16 核心以上的版面由 widget-cpu-cores 的單元測試涵蓋
    let cores = (0..12u16)
        .map(|i| CpuCoreSample {
            utility_pct: f32::from((i * 37 + 11) % 83) + 4.0,
            frequency_mhz: 3_400 + u32::from(i % 4) * 150,
        })
        .collect();
    let engine = |kind: &str, utilization_pct| GpuEngineUsage {
        kind: kind.to_string(),
        utilization_pct,
    };
    PerformanceBatch {
        cpu_cores: Some(CpuCoresSnapshot { cores }),
        processes: Some(ProcessSnapshot {
            top_cpu,
            top_memory,
            process_count: 212,
            thread_count: 3_140,
        }),
        disk_io: Some(DiskIoSnapshot {
            devices: vec![
                DiskIoDevice {
                    name: "0 C:".to_string(),
                    read_bytes_per_sec: 12_400_000,
                    write_bytes_per_sec: 3_100_000,
                    active_pct: 18.0,
                },
                DiskIoDevice {
                    name: "1 D:".to_string(),
                    read_bytes_per_sec: 1_800_000,
                    write_bytes_per_sec: 600_000,
                    active_pct: 4.0,
                },
            ],
        }),
        gpu_detail: Some(GpuDetailSnapshot {
            adapter_name: "RTX 4070".to_string(),
            engines: vec![
                engine("3D", 34.0),
                engine("VideoDecode", 12.0),
                engine("Copy", 4.0),
                engine("VideoEncode", 0.0),
            ],
            dedicated_used_bytes: 3 * GIB + GIB / 5,
            dedicated_total_bytes: 12 * GIB,
            shared_used_bytes: GIB / 2,
            shared_total_bytes: 16 * GIB,
            temperature_c: Some(58.0),
        }),
        memory_detail: Some(MemoryDetailSnapshot {
            committed_bytes: 24 * GIB,
            commit_limit_bytes: 40 * GIB,
            cached_bytes: 8 * GIB,
            kernel_paged_bytes: 700 * MIB,
            kernel_nonpaged_bytes: 420 * MIB,
        }),
        thermal_zones: Some(vec![ThermalZone {
            name: "CPU".to_string(),
            celsius: 52.0,
        }]),
    }
}

/// 同時保留的縮圖沙盒上限：排程依清單順序產生（同一小工具的各尺寸相鄰），三個就足夠命中。
pub const MAX_LIVE_SANDBOXES: usize = 3;
/// 離屏繪製回報 GPU 裝置遺失後，多久再試一次。
const DEVICE_RETRY_DELAY: Duration = Duration::from_secs(2);
/// 裝置遺失後最多重建離屏資源幾次；仍然遺失時這張縮圖回報失敗（不寫入磁碟快取，下次開啟再試）。
const MAX_DEVICE_REBUILDS: u32 = 3;
/// 縮圖示意時間：當地 10:09:30（指針錶的經典展示時間，數字時鐘也好讀）。
const PREVIEW_CLOCK_LOCAL_MS: i64 = (10 * 3_600 + 9 * 60 + 30) * 1_000;
const DAY_MS: i64 = 86_400_000;

/// 縮圖內容**不**隨日期改變的官方套件：以 `deskkit-app --bench-scenario days` 實測，示意時間往後移
/// +1、+3、+40、+200 天時每一張縮圖的像素都與今天完全相同（日曆、時鐘、倒數日與時間進度會變，不在這裡）。這些套件的快取鍵不含日序，過了午夜照樣命中；
/// 其餘套件（日期相關的官方套件與所有第三方套件）的快取鍵含當地日序，每天第一次開啟重畫一次。
const DAY_INDEPENDENT_PACKAGES: &[&str] = &[
    "com.deskkit.ai-usage",
    "com.deskkit.battery",
    "com.deskkit.cpu-cores",
    "com.deskkit.device-battery",
    "com.deskkit.disk-activity",
    "com.deskkit.focus",
    "com.deskkit.gpu-monitor",
    "com.deskkit.io-network",
    "com.deskkit.launcher",
    "com.deskkit.media",
    "com.deskkit.media-player",
    "com.deskkit.memory",
    "com.deskkit.network-status",
    "com.deskkit.notes-todo",
    "com.deskkit.pomodoro",
    "com.deskkit.power",
    "com.deskkit.quick-actions",
    "com.deskkit.stocks",
    "com.deskkit.storage",
    "com.deskkit.system-monitor",
    "com.deskkit.system-usage",
    "com.deskkit.top-processes",
    "com.deskkit.weather",
];

/// 這個套件的縮圖會不會隨日期改變（不認得的套件一律當作會，寧可重畫也不顯示昨天的日期）。
#[must_use]
pub fn thumbnail_depends_on_day(package_id: &str) -> bool {
    !DAY_INDEPENDENT_PACKAGES.contains(&package_id)
}

/// 磁碟快取用的內容標記：套件內容標記，日期相關的套件再加上當地日序。
///
/// 日序放在內容標記（而不是外觀變體）裡，換日後 [`thumb_disk_cache::plan_sweep`] 會把前一天的檔當成
/// 「內容已改變」刪掉，不必等容量上限。
#[must_use]
pub fn dated_content_tag(base_tag: &str, package_id: &str, day: i64) -> String {
    if thumbnail_depends_on_day(package_id) {
        format!("{base_tag}|day={day}")
    } else {
        base_tag.to_string()
    }
}

/// 縮圖用的示意時間：`now_ms` 當地日期的 10:09:30（UTC 毫秒），以及當地日序（日期相關的套件放進快取鍵，過了午夜就重畫）。
#[must_use]
pub fn preview_clock_ms(now_ms: u64, utc_offset_minutes: i32) -> (u64, i64) {
    let offset_ms = i64::from(utc_offset_minutes) * 60_000;
    let local = i64::try_from(now_ms).unwrap_or(i64::MAX - DAY_MS) + offset_ms;
    let day = local.div_euclid(DAY_MS);
    let at = day * DAY_MS + PREVIEW_CLOCK_LOCAL_MS - offset_ms;
    (u64::try_from(at).unwrap_or(0), day)
}

/// 一個縮圖用的沙盒實例、它目前套用的設定，以及依 `(尺寸, 主題)` 快取的 UI 節點（僅色調改變時免重跑 WASM）。
struct ThumbInstance {
    sandbox: SandboxedComponentWidget,
    config: BTreeMap<String, String>,
    cached_nodes: HashMap<(WidgetSize, ThemeMode), Vec<FlatUiNode>>,
}

/// 一張縮圖在磁碟快取中的狀態（這次開啟期間）。
enum DiskState {
    /// 背景執行緒讀取中
    Loading,
    /// 讀好了，等管理中心來拿
    Ready(CachedThumb),
    /// 快取裡沒有：要跑沙盒
    Miss,
}

/// 查磁碟快取的結果。
enum DiskLookup {
    /// 命中
    Hit(CachedThumb),
    /// 背景讀取中（稍後再問）
    Loading,
    /// 沒有快取（或不使用磁碟快取）：要跑沙盒
    Miss,
}

/// 縮圖產生的計數（記錄在日誌與 `--bench-thumbnails`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThumbHostStats {
    /// 從磁碟快取讀回的縮圖數
    pub disk_hits: usize,
    /// 跑沙盒產生的縮圖數
    pub sandbox_renders: usize,
    /// 載入過的沙盒實例數
    pub sandbox_loads: usize,
    /// 同時存在的沙盒實例最多幾個
    pub peak_live: usize,
}

/// 縮圖產生器的設定。
#[derive(Debug, Clone)]
pub struct ThumbnailHostOptions {
    /// 磁碟快取資料夾（`None`：不使用磁碟快取，例如 `--render-preview`）
    pub disk_dir: Option<PathBuf>,
    /// 磁碟快取容量上限
    pub disk_cap_bytes: u64,
    /// 同時保留的沙盒實例上限
    pub max_live: usize,
    /// 示意資料的時間（UTC 毫秒）與放進快取鍵的日序
    pub clock: (u64, i64),
}

impl ThumbnailHostOptions {
    /// 實機：磁碟快取在 `disk_dir`，示意時間為今天 10:09:30。
    #[must_use]
    pub fn live(disk_dir: Option<PathBuf>) -> Self {
        Self {
            disk_dir,
            disk_cap_bytes: thumb_disk_cache::DEFAULT_CAP_BYTES,
            max_live: MAX_LIVE_SANDBOXES,
            clock: preview_clock_ms(
                crate::current_unix_ms(),
                deskkit_connect::local_utc_offset_minutes(),
            ),
        }
    }
}

/// 管理中心一次開啟期間的縮圖產生器（開啟時建立、關閉時整組釋放）。
pub struct ThumbnailHost {
    offscreen: OffscreenRenderer,
    font_files: Vec<PathBuf>,
    fonts_sig: String,
    /// 已載入的實例（最近用過的在前，最多 `max_live` 個）
    live: Vec<(String, ThumbInstance)>,
    max_live: usize,
    /// 載入失敗的套件與原因（不重試；重新開啟管理中心時才再試）
    failed: HashMap<String, String>,
    telemetry: MaskedTelemetryBatch,
    performance: PerformanceBatch,
    clock: (u64, i64),
    /// 只用來讀取各套件的預設設定（不存在的資料夾：一律使用預設值）
    defaults_dir: PathBuf,
    disk: Option<ThumbDiskCache>,
    disk_states: HashMap<String, DiskState>,
    /// 離屏繪製回報裝置遺失：在這個時間之後重建離屏資源再試
    device_retry_at: Option<Instant>,
    /// 連續重建離屏資源後仍遺失裝置的次數（成功繪製一張後歸零）
    device_rebuilds: u32,
    /// 重建 [`MAX_DEVICE_REBUILDS`] 次仍遺失裝置：這次開啟其餘未命中快取的縮圖直接回報失敗，不再載入沙盒
    device_gave_up: bool,
    /// 各套件的內容標記（`manifest.toml` 雜湊相同時沿用；避免每次查詢都在 UI 執行緒讀檔案資訊）
    content_tags: HashMap<String, (String, String)>,
    stats: ThumbHostStats,
}

impl ThumbnailHost {
    /// 建立縮圖產生器（沙盒實例用呼叫端傳入的共用 WASM 宿主建立）。
    pub fn new(gpu: &SharedGpuDevice, options: ThumbnailHostOptions) -> Self {
        let disk = options
            .disk_dir
            .and_then(|dir| ThumbDiskCache::start(dir, options.disk_cap_bytes));
        Self {
            offscreen: OffscreenRenderer::new(gpu),
            font_files: Vec::new(),
            fonts_sig: String::new(),
            live: Vec::new(),
            max_live: options.max_live.max(1),
            failed: HashMap::new(),
            telemetry: demo_telemetry_batch(options.clock.0),
            performance: demo_performance_batch(),
            clock: options.clock,
            defaults_dir: std::env::temp_dir().join("deskkit-thumbnail-defaults"),
            disk,
            disk_states: HashMap::new(),
            device_retry_at: None,
            device_rebuilds: 0,
            device_gave_up: false,
            content_tags: HashMap::new(),
            stats: ThumbHostStats::default(),
        }
    }

    /// 重新載入使用者免安裝字型檔，使縮圖離屏渲染立即同步自訂字型（字型檔改變時快取鍵跟著改變）。
    pub fn reload_custom_fonts(&mut self, font_files: &[PathBuf]) {
        self.offscreen.reload_custom_fonts(font_files);
        self.font_files = font_files.to_vec();
        self.fonts_sig = font_files
            .iter()
            .map(|path| {
                let len = std::fs::metadata(path).map_or(0, |m| m.len());
                format!(
                    "{}:{len}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                )
            })
            .collect::<Vec<_>>()
            .join(",");
    }

    /// 清理磁碟快取：已解除安裝與內容已改變（升級、重新安裝）的套件的縮圖，以及超過容量上限的部分。
    pub fn sweep_disk_cache(&mut self, registry: &PackageRegistry) {
        if self.disk.is_none() {
            return;
        }
        let installed: Vec<(String, String)> = registry
            .all()
            .into_iter()
            .map(|pkg| (pkg.id().to_string(), self.content_tag(pkg)))
            .collect();
        if let Some(disk) = &self.disk {
            disk.sweep(installed);
        }
    }

    /// 這個套件目前的快取內容標記（見 [`dated_content_tag`]）；檔案資訊每次開啟每個套件只讀一次。
    fn content_tag(&mut self, pkg: &InstalledWidgetPackage) -> String {
        let base = match self.content_tags.get(pkg.id()) {
            Some((manifest_sha, tag)) if *manifest_sha == pkg.manifest_sha256 => tag.clone(),
            _ => {
                let tag = crate::package_content_tag(pkg);
                self.content_tags.insert(
                    pkg.id().to_string(),
                    (pkg.manifest_sha256.clone(), tag.clone()),
                );
                tag
            }
        };
        dated_content_tag(&base, pkg.id(), self.clock.1)
    }

    /// 目前保留的沙盒實例數。
    pub fn instance_count(&self) -> usize {
        self.live.len()
    }

    /// 這次開啟以來的計數。
    pub const fn stats(&self) -> ThumbHostStats {
        self.stats
    }

    /// 產生 `req` 要求的縮圖並填入 `req.result`；磁碟快取讀取中時改設 `req.pending`。
    pub fn render(
        &mut self,
        gpu: &SharedGpuDevice,
        wasm_host: &WasmComponentHost,
        registry: &PackageRegistry,
        req: &mut ManagerThumbnailRequest,
    ) {
        let Some(pkg) = registry.get(&req.widget_id) else {
            req.result = Some(Err(ui_copy::THUMB_PACKAGE_MISSING.to_string()));
            return;
        };
        if !pkg.manifest.widget.sizes.contains(&req.size) {
            req.result = Some(Err(ui_copy::THUMB_SIZE_UNSUPPORTED.to_string()));
            return;
        }
        let key = self.disk_key(pkg, req);
        match self.take_from_disk(&key) {
            DiskLookup::Hit(thumb) => {
                self.stats.disk_hits += 1;
                req.result = Some(Ok(ManagerThumbnail {
                    width_px: thumb.width_px,
                    height_px: thumb.height_px,
                    bgra_pixels: thumb.bgra_pixels,
                    outset_dip: thumb.outset_dip,
                    revision: 0,
                    sample: false,
                }));
                return;
            }
            DiskLookup::Loading => {
                req.pending = true;
                return;
            }
            DiskLookup::Miss => {}
        }
        if self.device_gave_up {
            // 不再載入沙盒、跑 on_render：繪製結果一定送不到裝置上
            req.result = Some(Err(ui_copy::THUMB_RENDER_FAILED.to_string()));
            return;
        }
        if let Some(at) = self.device_retry_at {
            if Instant::now() < at {
                req.pending = true;
                return;
            }
            // 裝置遺失後重建離屏資源（含自訂字型）再試
            self.offscreen = OffscreenRenderer::new(gpu);
            self.offscreen.reload_custom_fonts(&self.font_files);
            self.device_retry_at = None;
            self.device_rebuilds += 1;
        }
        match self.render_package(gpu, wasm_host, pkg, req) {
            Ok(thumb) => {
                self.device_rebuilds = 0;
                self.stats.sandbox_renders += 1;
                if let Some(disk) = &self.disk {
                    disk.store(
                        &key,
                        CachedThumb {
                            width_px: thumb.width_px,
                            height_px: thumb.height_px,
                            bgra_pixels: thumb.bgra_pixels.clone(),
                            outset_dip: thumb.outset_dip,
                        },
                    );
                }
                req.result = Some(Ok(thumb));
            }
            Err(RenderFailure::DeviceLost) if self.device_rebuilds >= MAX_DEVICE_REBUILDS => {
                // 重建幾次都不行：這次開啟先回報失敗（不寫入磁碟快取），不再每 2 秒重試
                tracing::warn!(
                    widget = %req.widget_id,
                    rebuilds = self.device_rebuilds,
                    "縮圖離屏繪製重建後仍遺失 GPU 裝置"
                );
                self.device_gave_up = true;
                req.result = Some(Err(ui_copy::THUMB_RENDER_FAILED.to_string()));
            }
            Err(RenderFailure::DeviceLost) => {
                self.device_retry_at = Some(Instant::now() + DEVICE_RETRY_DELAY);
                req.pending = true;
            }
            Err(RenderFailure::Message(reason)) => req.result = Some(Err(reason)),
        }
    }

    /// 查磁碟快取（命中時取走像素）。背景工作者不在了（送不出工作或結果通道已關）時，
    /// 讀取中的一律當作沒有快取，改跑沙盒，不會永遠停在「處理中」。
    ///
    /// 磁碟快取停用後，先前已讀好（`Ready`）的縮圖仍從 `disk_states` 取用，不會重跑沙盒。
    fn take_from_disk(&mut self, key: &DiskKey) -> DiskLookup {
        if let Some(disk) = self.disk.as_ref() {
            let (results, worker_alive) = disk.poll();
            for (name, loaded) in results {
                let state = loaded.map_or(DiskState::Miss, DiskState::Ready);
                self.disk_states.insert(name, state);
            }
            if !worker_alive {
                self.abandon_disk_cache();
            }
        }
        let name = key.file_name();
        match self.disk_states.remove(&name) {
            None if self.disk.is_none() => DiskLookup::Miss,
            None => {
                if self.disk.as_ref().is_some_and(|d| d.request_load(key)) {
                    self.disk_states.insert(name, DiskState::Loading);
                    DiskLookup::Loading
                } else {
                    self.abandon_disk_cache();
                    DiskLookup::Miss
                }
            }
            Some(DiskState::Loading) => {
                self.disk_states.insert(name, DiskState::Loading);
                DiskLookup::Loading
            }
            // 拿走後不留在這裡：像素只存在管理中心那一份（上傳 GPU 後即釋放）
            Some(DiskState::Ready(thumb)) => DiskLookup::Hit(thumb),
            Some(DiskState::Miss) => DiskLookup::Miss,
        }
    }

    /// 磁碟快取的背景工作者已經不在：停用磁碟快取，讀取中的改跑沙盒。
    fn abandon_disk_cache(&mut self) {
        if self.disk.take().is_some() {
            tracing::warn!("縮圖磁碟快取的背景工作者已結束，本次改為直接產生縮圖");
        }
        for state in self.disk_states.values_mut() {
            if matches!(state, DiskState::Loading) {
                *state = DiskState::Miss;
            }
        }
    }

    /// 這張縮圖的磁碟快取鍵：任何會改變像素的輸入都在裡面（日期相關的套件連當地日序也在內容標記裡）。
    fn disk_key(&mut self, pkg: &InstalledWidgetPackage, req: &ManagerThumbnailRequest) -> DiskKey {
        DiskKey {
            package_id: pkg.id().to_string(),
            content_tag: self.content_tag(pkg),
            variant: format!(
                "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:.4}|{:.3}|{}",
                req.size,
                req.theme,
                req.high_contrast,
                req.tone,
                req.font_family,
                req.config_values,
                req.pixels_per_dip,
                req.outset_dip,
                self.fonts_sig,
            ),
        }
    }

    /// 取得（必要時載入）`pkg` 的沙盒實例並移到最前面；超過上限時釋放最久沒用的。
    fn instance_for(
        &mut self,
        wasm_host: &WasmComponentHost,
        pkg: &InstalledWidgetPackage,
    ) -> Result<&mut ThumbInstance, String> {
        if let Some(reason) = self.failed.get(pkg.id()) {
            return Err(reason.clone());
        }
        if let Some(pos) = self.live.iter().position(|(id, _)| id == pkg.id()) {
            let entry = self.live.remove(pos);
            self.live.insert(0, entry);
        } else {
            let instance = load_instance(
                wasm_host,
                pkg,
                &self.defaults_dir,
                &self.telemetry,
                &self.performance,
                self.clock.0,
            )
            .inspect_err(|reason| {
                self.failed.insert(pkg.id().to_string(), reason.clone());
            })?;
            self.stats.sandbox_loads += 1;
            self.live.insert(0, (pkg.id().to_string(), instance));
            self.live.truncate(self.max_live);
            self.stats.peak_live = self.stats.peak_live.max(self.live.len());
        }
        self.live
            .first_mut()
            .map(|(_, instance)| instance)
            .ok_or_else(|| ui_copy::THUMB_RENDER_FAILED.to_string())
    }

    fn render_package(
        &mut self,
        gpu: &SharedGpuDevice,
        wasm_host: &WasmComponentHost,
        pkg: &InstalledWidgetPackage,
        req: &ManagerThumbnailRequest,
    ) -> Result<ManagerThumbnail, RenderFailure> {
        let now_ms = self.clock.0;
        let (telemetry, performance) = (self.telemetry.clone(), self.performance.clone());
        let instance = self
            .instance_for(wasm_host, pkg)
            .map_err(RenderFailure::Message)?;
        let nodes = instance_nodes(instance, pkg, req, &telemetry, &performance, now_ms)?;
        let (width_dip, height_dip) = req.size.dip_dimensions();
        let packet = RenderPacket {
            width_dip,
            height_dip,
            dpi_scale: req.pixels_per_dip,
            theme: req.theme,
            screen_origin_px: (0, 0),
            nodes: nodes.into(),
            opacity: 1.0,
            sonoma_fade: 0.0,
            stack: deskkit_render::StackVisual::default(),
            scale: 1.0,
            outset_dip: req.outset_dip,
            lift: 0.0,
            button_states: Vec::new(),
            high_contrast: req.high_contrast,
            tone: req.tone,
            font_family: req.font_family.clone(),
            tile_images: None,
        };
        let frame = self
            .offscreen
            .render_to_frame(gpu, &packet, None)
            .map_err(|err| {
                tracing::warn!(id = %pkg.id(), error = %err, "繪製小工具預覽失敗");
                if matches!(err, RenderError::DeviceLost(_)) {
                    RenderFailure::DeviceLost
                } else {
                    RenderFailure::Message(ui_copy::THUMB_RENDER_FAILED.to_string())
                }
            })?;
        Ok(ManagerThumbnail {
            width_px: frame.width_px,
            height_px: frame.height_px,
            bgra_pixels: frame.bgra_pixels,
            outset_dip: req.outset_dip,
            revision: 0,
            sample: false,
        })
    }
}

/// 縮圖產生失敗的原因。
enum RenderFailure {
    /// GPU 裝置遺失：不快取，稍後重試
    DeviceLost,
    /// 給使用者看的原因
    Message(String),
}

/// 以 `req` 的設定取得實例的 UI 節點（設定改變時重新餵示意資料；同尺寸同主題免重跑 WASM）。
fn instance_nodes(
    instance: &mut ThumbInstance,
    pkg: &InstalledWidgetPackage,
    req: &ManagerThumbnailRequest,
    telemetry: &MaskedTelemetryBatch,
    performance: &PerformanceBatch,
    now_ms: u64,
) -> Result<Vec<FlatUiNode>, RenderFailure> {
    if instance.config != req.config_values {
        let _ = instance
            .sandbox
            .on_config_changed(&serialize_config_kv(&req.config_values));
        instance.config.clone_from(&req.config_values);
        instance.cached_nodes.clear();
        // 設定改變後重新餵示意資料（部分小工具在設定改變時清掉即時狀態）
        crate::feed_preview_samples(
            &mut instance.sandbox,
            pkg,
            telemetry,
            performance,
            now_ms,
            &req.config_values,
            false,
        );
    }
    let cache_key = (req.size, req.theme);
    if let Some(cached) = instance.cached_nodes.get(&cache_key) {
        return Ok(cached.clone());
    }
    let (width_dip, height_dip) = req.size.dip_dimensions();
    let (fresh, _) = instance
        .sandbox
        .on_render(ComponentFrameContext {
            size: req.size,
            width_dip,
            height_dip,
            dpi_scale: req.pixels_per_dip,
            theme: req.theme,
            accent_rgba: 0x0A84_FFFF,
            timestamp_ms: now_ms,
        })
        .map_err(|err| {
            tracing::warn!(id = %pkg.id(), error = %err, "產生小工具預覽失敗");
            RenderFailure::Message(ui_copy::THUMB_RENDER_FAILED.to_string())
        })?;
    instance.cached_nodes.insert(cache_key, fresh.clone());
    Ok(fresh)
}

/// `--render-preview` 的縮圖：與實機相同的參數與產生方式（不使用磁碟快取），同一組參數只產生一次。
pub struct PreviewThumbnails {
    wasm_host: WasmComponentHost,
    host: ThumbnailHost,
    cache: HashMap<String, Result<ManagerThumbnail, String>>,
}

/// 預覽圖的縮放比（與 `render_manager_preview_png_with` 的 150% 相同）。
const PREVIEW_DPI_SCALE: f32 = 1.5;

impl PreviewThumbnails {
    /// 以獨立的 WASM 宿主建立（預覽程序沒有桌面實例可共用）。
    pub fn new(gpu: &SharedGpuDevice, wasm_host: WasmComponentHost) -> Self {
        Self {
            wasm_host,
            host: ThumbnailHost::new(
                gpu,
                ThumbnailHostOptions {
                    disk_dir: None,
                    disk_cap_bytes: 0,
                    max_live: MAX_LIVE_SANDBOXES,
                    clock: (DEMO_NOW_MS, 0),
                },
            ),
            cache: HashMap::new(),
        }
    }

    /// `input` 在小工具庫與設定頁會用到的全部縮圖。載入失敗的套件（`load_failed`）以其說明作為失敗原因，
    /// 與實機上無法載入的套件相同。
    pub fn for_input(
        &mut self,
        gpu: &SharedGpuDevice,
        registry: &PackageRegistry,
        input: &ManagerCenterInput,
    ) -> Vec<ManagerPreviewThumbnail> {
        manager_thumbnail_requests(input, PREVIEW_DPI_SCALE)
            .into_iter()
            .map(|mut req| {
                let failed = input
                    .widgets
                    .iter()
                    .find(|w| w.manifest.widget.id == req.widget_id && w.load_failed)
                    .map(|w| w.status_note.clone().unwrap_or_default());
                let result = if let Some(reason) = failed {
                    Err(reason)
                } else {
                    let key = format!(
                        "{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{}",
                        req.widget_id,
                        req.size,
                        req.theme,
                        req.high_contrast,
                        req.tone,
                        req.font_family,
                        req.config_values,
                        req.pixels_per_dip
                    );
                    self.cache
                        .entry(key)
                        .or_insert_with(|| {
                            self.host.render(gpu, &self.wasm_host, registry, &mut req);
                            req.result
                                .take()
                                .unwrap_or_else(|| Err(ui_copy::THUMB_RENDER_FAILED.to_string()))
                        })
                        .clone()
                };
                ManagerPreviewThumbnail {
                    widget_id: req.widget_id,
                    size: req.size,
                    mode: req.mode,
                    result,
                }
            })
            .collect()
    }
}

/// 載入一個縮圖用實例並餵入示意資料；失敗時回傳給使用者看的原因。
fn load_instance(
    wasm_host: &WasmComponentHost,
    pkg: &InstalledWidgetPackage,
    defaults_dir: &Path,
    telemetry: &MaskedTelemetryBatch,
    performance: &PerformanceBatch,
    now_ms: u64,
) -> Result<ThumbInstance, String> {
    let (mut sandbox, config) =
        crate::load_preview_sandbox(wasm_host, pkg, defaults_dir).map_err(|err| {
            tracing::info!(id = %pkg.id(), error = %err, "小工具庫無法載入套件預覽");
            crate::load_failure_note(&err)
        })?;
    crate::feed_preview_samples(
        &mut sandbox,
        pkg,
        telemetry,
        performance,
        now_ms,
        &config,
        false,
    );
    Ok(ThumbInstance {
        sandbox,
        config,
        cached_nodes: HashMap::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_date_dependent_packages_go_cold_at_midnight_and_yesterday_is_swept() {
        use crate::thumb_disk_cache::{CacheFile, plan_sweep};
        // 實測與日期無關的套件：換日後內容標記不變，快取照樣命中
        assert!(!thumbnail_depends_on_day("com.deskkit.cpu-cores"));
        assert_eq!(
            dated_content_tag("1|m|9|7", "com.deskkit.cpu-cores", 100),
            dated_content_tag("1|m|9|7", "com.deskkit.cpu-cores", 101)
        );
        // 日曆、時鐘與不認得的第三方套件：換日後內容標記改變
        for id in [
            "com.deskkit.calendar",
            "com.deskkit.clock",
            "com.example.custom",
        ] {
            assert!(thumbnail_depends_on_day(id));
            assert_ne!(
                dated_content_tag("1|m|9|7", id, 100),
                dated_content_tag("1|m|9|7", id, 101)
            );
        }
        // 換日後的清理：日曆昨天的檔被當成內容已改變而刪除，CPU 的檔留下
        let file = |id: &str, day: i64| CacheFile {
            name: DiskKey {
                package_id: id.to_string(),
                content_tag: dated_content_tag("1|m|9|7", id, day),
                variant: "Small2x2|Dark".to_string(),
            }
            .file_name(),
            bytes: 10,
            used: std::time::SystemTime::UNIX_EPOCH,
        };
        let calendar_yesterday = file("com.deskkit.calendar", 100);
        let cpu_yesterday = file("com.deskkit.cpu-cores", 100);
        let installed: Vec<(String, String)> = ["com.deskkit.calendar", "com.deskkit.cpu-cores"]
            .iter()
            .map(|id| (id.to_string(), dated_content_tag("1|m|9|7", id, 101)))
            .collect();
        let doomed = plan_sweep(
            &[calendar_yesterday.clone(), cpu_yesterday.clone()],
            &installed,
            u64::MAX,
        );
        assert_eq!(doomed, vec![calendar_yesterday.name]);
    }

    #[test]
    fn preview_clock_is_ten_past_ten_local_and_changes_day_at_local_midnight() {
        // 2026-12-10 10:30 UTC+8（= 02:30 UTC）→ 當地 10:09:30 = 02:09:30 UTC
        let (at, day) = preview_clock_ms(DEMO_NOW_MS, 480);
        assert_eq!(at, DEMO_NOW_MS - 20 * 60_000 - 30_000);
        // 同一個當地日期的任何時間都得到同一個示意時間與日序
        assert_eq!(preview_clock_ms(DEMO_NOW_MS + 3_600_000, 480), (at, day));
        // 當地午夜後換日（UTC+8 的午夜 = 16:00 UTC）
        let next_midnight = u64::try_from((day + 1) * DAY_MS - 480 * 60_000).unwrap_or(0);
        assert_eq!(preview_clock_ms(next_midnight, 480).1, day + 1);
        assert_eq!(preview_clock_ms(next_midnight - 1, 480).1, day);
        // 西半球（UTC-5）
        let (_, west) = preview_clock_ms(DEMO_NOW_MS, -300);
        assert_eq!(west, day - 1);
    }

    #[test]
    fn demo_data_is_fixed_and_complete() {
        let a = demo_telemetry_batch(DEMO_NOW_MS);
        assert_eq!(a, demo_telemetry_batch(DEMO_NOW_MS));
        assert!(a.cpu.is_some() && a.memory.is_some() && a.network.is_some());
        assert!(a.battery.is_some() && a.disk.is_some() && a.audio.is_some());
        assert!(a.system.is_some() && a.gpu.is_some() && a.media.is_some());
        assert_eq!(a.wireless_devices.as_ref().map(Vec::len), Some(3));
        let p = demo_performance_batch();
        assert_eq!(p, demo_performance_batch());
        assert!(!p.is_empty());
        assert_eq!(p.cpu_cores.as_ref().map(|c| c.cores.len()), Some(12));
        let procs = p.processes.expect("processes");
        assert!(
            procs
                .top_memory
                .windows(2)
                .all(|w| w[0].memory_bytes >= w[1].memory_bytes)
        );
    }
}
