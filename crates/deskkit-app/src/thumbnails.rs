//! 小工具庫與設定頁預覽的縮圖產生（宿主端），以及縮圖與版面稽核共用的固定示意資料。
//!
//! - **獨立的沙盒實例**：縮圖用自己的 [`WasmComponentHost`]（不設資料根目錄，KV 只在記憶體），
//!   與桌面上的實例互不相干：不共用狀態、不寫入小工具的 KV 檔、桌面實例的設定與畫面不受影響。
//!   實例在管理中心開啟期間保留重用，關閉時整組釋放。
//! - **固定示意資料**：遙測、效能與裝置清單一律使用 [`demo_telemetry_batch`] / [`demo_performance_batch`]，
//!   不取樣本機（不等待差值型計數器的 1 秒基線），結果可重現。
//! - 只在 UI 執行緒使用（WASM 實例不跨執行緒）；由管理中心的縮圖排程分批呼叫。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use deskkit_common::package::{InstalledWidgetPackage, PackageRegistry, serialize_config_kv};
use deskkit_common::{
    AudioSnapshot, BatterySnapshot, CpuCoreSample, CpuCoresSnapshot, CpuSnapshot, DiskIoDevice,
    DiskIoSnapshot, DiskSnapshot, DiskVolumeSnapshot, FlatUiNode, GpuDetailSnapshot,
    GpuEngineUsage, GpuSnapshot, MaskedTelemetryBatch, MediaSnapshot, MemoryDetailSnapshot,
    MemorySnapshot, NetworkSnapshot, PerformanceBatch, ProcessSample, ProcessSnapshot,
    SystemSnapshot, ThemeMode, ThermalZone, WidgetSize, WirelessDeviceBattery, WirelessDeviceKind,
};
use deskkit_render::{
    ManagerCenterInput, ManagerThumbnail, ManagerThumbnailRequest, OffscreenRenderer, RenderPacket,
    SharedGpuDevice, manager_thumbnail_requests,
};
use deskkit_runtime::{ComponentFrameContext, SandboxedComponentWidget, WasmComponentHost};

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
            latency_ms: Some(12.0),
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

/// 一個縮圖用的沙盒實例、它目前套用的設定，以及依 `(尺寸, 主題)` 快取的 UI 節點（僅色調改變時免重跑 WASM）。
struct ThumbInstance {
    sandbox: SandboxedComponentWidget,
    config: BTreeMap<String, String>,
    cached_nodes: HashMap<(WidgetSize, ThemeMode), Vec<FlatUiNode>>,
}

/// 管理中心一次開啟期間的縮圖產生器（開啟時建立、關閉時整組釋放）。
pub struct ThumbnailHost {
    wasm_host: WasmComponentHost,
    offscreen: OffscreenRenderer,
    /// 已載入的實例；載入失敗的套件記下原因，不重試（重新開啟管理中心時才再試）
    instances: HashMap<String, Result<ThumbInstance, String>>,
    telemetry: MaskedTelemetryBatch,
    performance: PerformanceBatch,
    /// 只用來讀取各套件的預設設定（不存在的資料夾：一律使用預設值）
    defaults_dir: PathBuf,
}

impl ThumbnailHost {
    /// 以獨立的 WASM 宿主（不設資料根目錄）建立縮圖產生器。
    pub fn new(gpu: &SharedGpuDevice, wasm_host: WasmComponentHost) -> Self {
        Self {
            wasm_host,
            offscreen: OffscreenRenderer::new(gpu),
            instances: HashMap::new(),
            telemetry: demo_telemetry_batch(crate::current_unix_ms()),
            performance: demo_performance_batch(),
            defaults_dir: std::env::temp_dir().join("deskkit-thumbnail-defaults"),
        }
    }

    /// 重新載入使用者免安裝字型檔，使縮圖離屏渲染立即同步自訂字型。
    pub fn reload_custom_fonts(&mut self, font_files: &[std::path::PathBuf]) {
        self.offscreen.reload_custom_fonts(font_files);
    }

    /// 已載入的沙盒實例數。
    pub fn instance_count(&self) -> usize {
        self.instances.values().filter(|i| i.is_ok()).count()
    }

    /// 產生 `req` 要求的縮圖並填入 `req.result`。
    pub fn render(
        &mut self,
        gpu: &SharedGpuDevice,
        registry: &PackageRegistry,
        req: &mut ManagerThumbnailRequest,
    ) {
        let result = registry
            .get(&req.widget_id)
            .ok_or_else(|| "找不到這個小工具套件".to_string())
            .and_then(|pkg| self.render_package(gpu, pkg, req));
        req.result = Some(result);
    }

    fn render_package(
        &mut self,
        gpu: &SharedGpuDevice,
        pkg: &InstalledWidgetPackage,
        req: &ManagerThumbnailRequest,
    ) -> Result<ManagerThumbnail, String> {
        if !pkg.manifest.widget.sizes.contains(&req.size) {
            return Err("這個小工具不支援此尺寸".to_string());
        }
        let now_ms = crate::current_unix_ms();
        let instance = match self.instances.entry(pkg.id().to_string()) {
            std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
            std::collections::hash_map::Entry::Vacant(slot) => slot.insert(load_instance(
                &self.wasm_host,
                pkg,
                &self.defaults_dir,
                &self.telemetry,
                &self.performance,
                now_ms,
            )),
        };
        let instance = instance.as_mut().map_err(|reason| reason.clone())?;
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
                &self.telemetry,
                &self.performance,
                now_ms,
                false,
            );
        }
        let (width_dip, height_dip) = req.size.dip_dimensions();
        // 若僅色調或高對比配色改變（尺寸、主題與設定皆同），直接重用快取 UI 節點，跳過 WASM on_render
        let cache_key = (req.size, req.theme);
        let nodes = if let Some(cached) = instance.cached_nodes.get(&cache_key) {
            cached.clone()
        } else {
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
                    "這個小工具目前無法產生預覽".to_string()
                })?;
            instance.cached_nodes.insert(cache_key, fresh.clone());
            fresh
        };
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
        };
        let frame = self
            .offscreen
            .render_to_frame(gpu, &packet, None)
            .map_err(|err| {
                tracing::warn!(id = %pkg.id(), error = %err, "繪製小工具預覽失敗");
                "這個小工具目前無法產生預覽".to_string()
            })?;
        Ok(ManagerThumbnail {
            width_px: frame.width_px,
            height_px: frame.height_px,
            bgra_pixels: frame.bgra_pixels,
            outset_dip: req.outset_dip,
        })
    }
}

/// 一張預覽圖要放進 [`deskkit_render::ManagerPreviewOverlay::thumbnails`] 的縮圖。
pub type PreviewThumbnail = (String, WidgetSize, Result<ManagerThumbnail, String>);

/// `--render-preview` 的縮圖：與實機相同的參數與產生方式，同一組參數只產生一次。
pub struct PreviewThumbnails {
    host: ThumbnailHost,
    cache: HashMap<String, Result<ManagerThumbnail, String>>,
}

/// 預覽圖的縮放比（與 `render_manager_preview_png_with` 的 150% 相同）。
const PREVIEW_DPI_SCALE: f32 = 1.5;

impl PreviewThumbnails {
    /// 以獨立的 WASM 宿主建立。
    pub fn new(gpu: &SharedGpuDevice, wasm_host: WasmComponentHost) -> Self {
        Self {
            host: ThumbnailHost::new(gpu, wasm_host),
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
    ) -> Vec<PreviewThumbnail> {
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
                            self.host.render(gpu, registry, &mut req);
                            req.result
                                .take()
                                .unwrap_or_else(|| Err("沒有產生預覽".to_string()))
                        })
                        .clone()
                };
                (req.widget_id, req.size, result)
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
    let (mut sandbox, config) = crate::load_package_sandbox(wasm_host, pkg, pkg.id(), defaults_dir)
        .map_err(|err| {
            tracing::info!(id = %pkg.id(), error = %err, "小工具庫無法載入套件預覽");
            crate::load_failure_note(&err)
        })?;
    crate::feed_preview_samples(&mut sandbox, pkg, telemetry, performance, now_ms, false);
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
