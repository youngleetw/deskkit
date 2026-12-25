//! 小工具預覽的共用繪製，以及預覽圖與版面稽核共用的固定示意資料。
//!
//! 管理中心開著時的預覽用真實資料（[`crate::live_thumbs`]），沒有資料時才用這裡的固定數值組成示意內容
//! （[`crate::sample_previews`]）。`--render-preview` 與 `--audit-layout`：遙測與裝置清單一律使用 [`demo_telemetry_batch`] / [`demo_performance_batch`]，
//! 時間固定在 [`DEMO_NOW_MS`]，每次輸出相同。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use deskkit_common::WidgetSize;
use deskkit_common::family::registry::MODE_CONFIG_KEY;
use deskkit_common::media_timeline::{MediaTimeline, NORMAL_RATE, track_token};
use deskkit_common::package::{InstalledWidgetPackage, PackageRegistry, serialize_config_kv};
use deskkit_common::ui_copy;
use deskkit_common::widget_look::WidgetLook;
use deskkit_common::{
    AudioSnapshot, BatteryPart, BatteryPartKind, BatterySnapshot, CpuCoreSample, CpuCoresSnapshot,
    CpuSnapshot, DiskIoDevice, DiskIoSnapshot, DiskSnapshot, DiskVolumeSnapshot, FlatUiNode,
    GpuDetailSnapshot, GpuEngineUsage, GpuSnapshot, MaskedTelemetryBatch, MediaSnapshot,
    MemoryDetailSnapshot, MemorySnapshot, NetworkSnapshot, PerformanceBatch, ProcessSample,
    ProcessSnapshot, SystemSnapshot, ThermalZone, WirelessBatteryDetails, WirelessDeviceBattery,
    WirelessDeviceKind,
};
use deskkit_render::{
    ManagerCenterInput, ManagerPreviewThumbnail, ManagerThumbnail, ManagerThumbnailRequest,
    OffscreenRenderer, RenderError, RenderPacket, SharedGpuDevice, TileImages, WallpaperBlurCache,
    manager_thumbnail_requests,
};
use deskkit_runtime::{ComponentFrameContext, SandboxedComponentWidget, WasmComponentHost};

/// 版面稽核使用的固定時間：2026-12-10 10:30（UTC+8），讓每次稽核的時鐘、日曆與倒數內容相同。
pub const DEMO_NOW_MS: u64 = 1_796_869_800_000;

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

/// 示意耳機的左右耳與充電盒。
#[must_use]
pub fn demo_earbuds() -> WirelessBatteryDetails {
    let part = |kind, percent| BatteryPart {
        kind,
        percent: Some(percent),
        charging: Some(false),
    };
    WirelessBatteryDetails {
        parts: vec![
            part(BatteryPartKind::Left, 64),
            part(BatteryPartKind::Right, 71),
            part(BatteryPartKind::Case, 45),
        ],
        ..WirelessBatteryDetails::default()
    }
}

/// 固定的示意遙測（非本機實測值）：每個欄位都有代表性的數值，卡面各區塊都看得到內容。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn demo_telemetry_batch(now_ms: u64) -> MaskedTelemetryBatch {
    let device = |name: &str, kind, percent, charging, protocol: &str| WirelessDeviceBattery {
        name: name.to_string(),
        kind,
        percent,
        charging,
        protocol: protocol.to_string(),
        details: None,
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
            WirelessDeviceBattery {
                details: Some(demo_earbuds()),
                ..device("AirPods Pro", WirelessDeviceKind::Headset, 64, false, "BLE")
            },
        ]),
        gpu: Some(GpuSnapshot {
            utilization_pct: 34.0,
            vram_used_bytes: 3 * GIB + GIB / 5,
            vram_total_bytes: 12 * GIB,
            adapter_name: "RTX 4070".to_string(),
        }),
        media: Some(demo_song()),
        media_timeline: Some(demo_timeline(98, 243, now_ms)),
    }
}

/// 示意的播放位置：`now_ms` 當時在第 `position_secs` 秒，正在播放而且可以改變位置。
#[must_use]
pub fn demo_timeline(position_secs: u32, length_secs: u32, now_ms: u64) -> MediaTimeline {
    MediaTimeline {
        position_ms: u64::from(position_secs) * 1_000,
        at_ms: now_ms,
        rate_permille: NORMAL_RATE,
        length_ms: u64::from(length_secs) * 1_000,
        can_seek: true,
        track: track_token("demo", "demo"),
        jumps: 0,
    }
}

/// 示意的歌：歌名、演出者與專輯都是虛構的。
#[must_use]
pub fn demo_song() -> MediaSnapshot {
    MediaSnapshot {
        title: "第七盞路燈".to_string(),
        artist: "紙船與貓".to_string(),
        album: "慢慢走回家".to_string(),
        source_app: "Spotify".to_string(),
        is_playing: true,
        position_secs: 98,
        duration_secs: 243,
    }
}

/// 示意的歌之前聽過的幾首（同樣是虛構的），舊的在前。
#[must_use]
pub fn demo_earlier_songs(now_ms: u64) -> Vec<MaskedTelemetryBatch> {
    [("留一盞燈", "山腳下的人"), ("巷口的風", "北窗")]
        .into_iter()
        .map(|(title, artist)| MaskedTelemetryBatch {
            timestamp_ms: now_ms.saturating_sub(600_000),
            media: Some(MediaSnapshot {
                title: title.to_string(),
                artist: artist.to_string(),
                ..demo_song()
            }),
            ..MaskedTelemetryBatch::default()
        })
        .collect()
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
    // 12 個邏輯處理器（6 核 12 緒）。16 核心以上的版面由 widget-system-monitor 的單元測試涵蓋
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

/// 示意沙盒的保留上限（`--render-preview` 依套件逐一產生，少量即可）。
const MAX_DEMO_SANDBOXES: usize = 3;

/// 產生預覽失敗的原因。
pub enum RenderFailure {
    /// GPU 裝置遺失：稍後重試
    DeviceLost,
    /// 給使用者看的原因
    Message(String),
}

/// 卡片節點以外、會影響畫面的背景。
#[derive(Default)]
pub struct Backdrop<'a> {
    /// 桌面使用的自模糊桌布（沒有時畫成半透明純色，與桌面相同）
    pub wallpaper: Option<&'a WallpaperBlurCache>,
    /// 取用桌布的位置（螢幕實體像素）
    pub origin_px: (i32, i32),
    /// 啟動器的系統圖示
    pub tiles: Option<Arc<TileImages>>,
}

/// 以與桌面相同的主題、字型與版面引擎，把節點畫成一張預覽。
pub fn rasterize(
    offscreen: &mut OffscreenRenderer,
    gpu: &SharedGpuDevice,
    req: &ManagerThumbnailRequest,
    nodes: &[FlatUiNode],
    backdrop: &Backdrop<'_>,
) -> Result<ManagerThumbnail, RenderFailure> {
    let packet = packet_of(req, nodes, backdrop);
    let failure = |err: RenderError| {
        tracing::warn!(id = %req.widget_id, error = %err, "繪製小工具預覽失敗");
        if matches!(err, RenderError::DeviceLost(_)) {
            RenderFailure::DeviceLost
        } else {
            RenderFailure::Message(ui_copy::THUMB_RENDER_FAILED.to_string())
        }
    };
    let (width_px, height_px, bgra_pixels, image) = if req.on_gpu {
        let image = offscreen
            .render_over_wallpaper_on_gpu(gpu, &packet, backdrop.wallpaper)
            .map_err(failure)?;
        (image.width_px, image.height_px, Vec::new(), Some(image))
    } else {
        let frame = offscreen
            .render_over_wallpaper(gpu, &packet, backdrop.wallpaper)
            .map_err(failure)?;
        (frame.width_px, frame.height_px, frame.bgra_pixels, None)
    };
    Ok(ManagerThumbnail {
        width_px,
        height_px,
        bgra_pixels,
        image,
        outset_dip: req.outset_dip,
        revision: 0,
        sample: false,
    })
}

/// 一張預覽的繪製參數。
pub fn packet_of<'a>(
    req: &ManagerThumbnailRequest,
    nodes: &'a [FlatUiNode],
    backdrop: &Backdrop<'_>,
) -> RenderPacket<'a> {
    let (width_dip, height_dip) = req.size.dip_dimensions();
    RenderPacket {
        width_dip,
        height_dip,
        dpi_scale: req.pixels_per_dip,
        theme: req.theme,
        screen_origin_px: backdrop.origin_px,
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
        tile_images: backdrop.tiles.clone(),
        photos: crate::album_host::sample_photos(nodes),
        cover: crate::media_host::sample_cover(nodes),
        card_hover: 0.0,
    }
}

/// 餵入示意資料的沙盒與它目前的設定。
struct DemoInstance {
    package: String,
    /// 沒有任何真實資料時的樣子：與實機相同，需要資料的內容改用 [`crate::sample_previews`]
    empty: bool,
    sandbox: SandboxedComponentWidget,
    config: BTreeMap<String, String>,
}

/// `--render-preview` 的縮圖：與實機相同的參數與繪製方式、固定的示意資料，同一組參數只產生一次。
pub struct PreviewThumbnails {
    wasm_host: WasmComponentHost,
    offscreen: OffscreenRenderer,
    /// 最近用過的在前
    live: Vec<DemoInstance>,
    /// 只用來讀取各套件的預設設定（不存在的資料夾：一律使用預設值）
    defaults_dir: PathBuf,
    telemetry: MaskedTelemetryBatch,
    performance: PerformanceBatch,
    cache: HashMap<String, Result<ManagerThumbnail, String>>,
    wallpaper: Option<WallpaperBlurCache>,
}

/// 預覽圖的縮放比（與 `render_manager_preview_png_with` 的 150% 相同）。
const PREVIEW_DPI_SCALE: f32 = 1.5;

impl PreviewThumbnails {
    /// 以獨立的 WASM 宿主建立（預覽程序沒有桌面實例可共用）。
    pub fn new(gpu: &SharedGpuDevice, wasm_host: WasmComponentHost) -> Self {
        Self {
            wasm_host,
            offscreen: OffscreenRenderer::new(gpu),
            live: Vec::new(),
            defaults_dir: std::env::temp_dir().join("deskkit-thumbnail-defaults"),
            telemetry: demo_telemetry_batch(DEMO_NOW_MS),
            performance: demo_performance_batch(),
            cache: HashMap::new(),
            wallpaper: None,
        }
    }

    /// 之後的縮圖以這張桌布為底（與實機相同；預設沒有桌布）。
    pub fn set_wallpaper(&mut self, wallpaper: Option<WallpaperBlurCache>) {
        self.wallpaper = wallpaper;
        self.cache.clear();
    }

    /// `input` 在小工具庫（共用尺寸為 `shelf_size`）與設定頁會用到的全部縮圖。載入失敗的套件（`load_failed`）以其說明作為失敗原因，
    /// 與實機上無法載入的套件相同。`empty` 為真時畫沒有任何真實資料時的樣子（示意內容）。
    pub fn for_input(
        &mut self,
        gpu: &SharedGpuDevice,
        registry: &PackageRegistry,
        input: &ManagerCenterInput,
        shelf_size: Option<WidgetSize>,
        empty: bool,
    ) -> Vec<ManagerPreviewThumbnail> {
        let shelf_size = shelf_size.unwrap_or(WidgetSize::Medium4x2);
        let sizes = |id: &str| -> (Vec<WidgetSize>, Option<WidgetSize>) {
            // 「更多小工具」的縮圖與已安裝的相同畫法
            let more = input.available.iter().map(|more| &more.entry);
            let of_package = input
                .widgets
                .iter()
                .chain(more)
                .filter(|w| w.manifest.widget.id == id);
            let nearest = of_package
                .clone()
                .next()
                .and_then(|w| shelf_size.nearest_in(&w.manifest.widget.sizes));
            (of_package.map(|w| w.selected_size).collect(), nearest)
        };
        manager_thumbnail_requests(input, PREVIEW_DPI_SCALE)
            .into_iter()
            .filter(|req| {
                // 目前設定的樣子只出現在設定頁；其他樣子只出現在小工具庫
                let (selected, on_shelf) = sizes(&req.widget_id);
                if req.shown == WidgetLook::default() {
                    selected.contains(&req.size) || Some(req.size) == on_shelf
                } else {
                    Some(req.size) == on_shelf
                }
            })
            .map(|req| {
                let failed = input
                    .widgets
                    .iter()
                    .find(|w| w.manifest.widget.id == req.widget_id && w.load_failed)
                    .map(|w| w.status_note.clone().unwrap_or_default());
                let result = if let Some(reason) = failed {
                    Err(reason)
                } else {
                    let key = format!(
                        "{empty}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{}",
                        req.widget_id,
                        req.size,
                        req.theme,
                        req.high_contrast,
                        req.tone,
                        req.font_family,
                        req.config_values,
                        req.pixels_per_dip
                    );
                    if let Some(cached) = self.cache.get(&key) {
                        cached.clone()
                    } else {
                        let result = self.render(gpu, registry, &req, empty);
                        self.cache.insert(key, result.clone());
                        result
                    }
                };
                ManagerPreviewThumbnail {
                    widget_id: req.widget_id,
                    size: req.size,
                    shown: req.shown,
                    result,
                }
            })
            .collect()
    }

    fn render(
        &mut self,
        gpu: &SharedGpuDevice,
        registry: &PackageRegistry,
        req: &ManagerThumbnailRequest,
        empty: bool,
    ) -> Result<ManagerThumbnail, String> {
        let pkg = registry
            .get(&req.widget_id)
            .ok_or_else(|| ui_copy::THUMB_PACKAGE_MISSING.to_string())?;
        if !pkg.manifest.widget.sizes.contains(&req.size) {
            return Err(ui_copy::THUMB_SIZE_UNSUPPORTED.to_string());
        }
        let nodes = self.nodes(pkg, req, empty)?;
        let backdrop = Backdrop {
            wallpaper: self.wallpaper.as_ref(),
            origin_px: (300, 200),
            ..Backdrop::default()
        };
        let mut thumb =
            rasterize(&mut self.offscreen, gpu, req, &nodes, &backdrop).map_err(|failure| {
                match failure {
                    RenderFailure::DeviceLost => ui_copy::THUMB_RENDER_FAILED.to_string(),
                    RenderFailure::Message(reason) => reason,
                }
            })?;
        thumb.sample = lacks_data(pkg.id(), &req.config_values, empty);
        Ok(thumb)
    }

    /// 以 `req` 的設定取得 UI 節點（設定改變時重新餵示意資料：部分小工具此時會清掉即時狀態）。
    fn nodes(
        &mut self,
        pkg: &InstalledWidgetPackage,
        req: &ManagerThumbnailRequest,
        empty: bool,
    ) -> Result<Vec<FlatUiNode>, String> {
        if let Some(pos) = self
            .live
            .iter()
            .position(|i| i.package == pkg.id() && i.empty == empty)
        {
            let instance = self.live.remove(pos);
            self.live.insert(0, instance);
        } else {
            let (sandbox, config) =
                crate::load_preview_sandbox(&self.wasm_host, pkg, &self.defaults_dir).map_err(
                    |err| {
                        tracing::info!(id = %pkg.id(), error = %err, "小工具庫無法載入套件預覽");
                        crate::load_failure_note(&err)
                    },
                )?;
            let mut instance = DemoInstance {
                package: pkg.id().to_string(),
                empty,
                sandbox,
                config,
            };
            feed_demo(&mut instance, pkg, &self.telemetry, &self.performance);
            self.live.insert(0, instance);
            self.live.truncate(MAX_DEMO_SANDBOXES);
        }
        let failed = || ui_copy::THUMB_RENDER_FAILED.to_string();
        let instance = self.live.first_mut().ok_or_else(failed)?;
        if instance.config != req.config_values {
            let _ = instance
                .sandbox
                .on_config_changed(&serialize_config_kv(&req.config_values));
            instance.config.clone_from(&req.config_values);
            feed_demo(instance, pkg, &self.telemetry, &self.performance);
        }
        let (width_dip, height_dip) = req.size.dip_dimensions();
        instance
            .sandbox
            .on_render(ComponentFrameContext {
                size: req.size,
                width_dip,
                height_dip,
                dpi_scale: req.pixels_per_dip,
                theme: req.theme,
                accent_rgba: 0x0A84_FFFF,
                timestamp_ms: DEMO_NOW_MS,
            })
            .map(|(mut nodes, _)| {
                crate::media_host::dress_sample(&mut nodes);
                nodes
            })
            .map_err(|err| {
                tracing::warn!(id = %pkg.id(), error = %err, "產生小工具預覽失敗");
                failed()
            })
    }
}

/// 這種內容是否沒有真實資料，管理中心要在預覽旁標示「示意」；規則與實機相同。
///
/// 讀數視為這台電腦真的有的；待辦、鬧鐘、天氣、股市等內容是示範的。`empty` 為剛安裝、什麼都還沒連結的桌機
/// （沒有電池與無線裝置，也沒有在播放）。
fn lacks_data(id: &str, config: &BTreeMap<String, String>, empty: bool) -> bool {
    let mut telemetry = demo_telemetry_batch(DEMO_NOW_MS);
    if empty {
        telemetry.battery = None;
        telemetry.wireless_devices = None;
        telemetry.media = None;
        telemetry.media_timeline = None;
    }
    let mode = config.get(MODE_CONFIG_KEY).map_or("", String::as_str);
    let readings = crate::sample_previews::Readings {
        telemetry: &telemetry,
        performance: &demo_performance_batch(),
    };
    crate::sample_previews::needs_sample(id, mode, config, readings)
}

fn feed_demo(
    instance: &mut DemoInstance,
    pkg: &InstalledWidgetPackage,
    telemetry: &MaskedTelemetryBatch,
    performance: &PerformanceBatch,
) {
    // 一般示意資料沒有啟動器的項目：與實機的小工具庫一樣改用示意項目，才看得出圖示與清單的差別
    let bare_launcher = pkg.id() == deskkit_common::launcher::LAUNCHER_WIDGET_ID;
    if (instance.empty || bare_launcher) && lacks_data(pkg.id(), &instance.config, instance.empty) {
        let mode = instance
            .config
            .get(MODE_CONFIG_KEY)
            .map_or("", String::as_str);
        crate::sample_previews::Sample::new(&pkg.manifest, &instance.config, DEMO_NOW_MS)
            .feed(&mut instance.sandbox, mode);
        return;
    }
    if instance.empty && instance.config.keys().any(|key| key.ends_with("_state")) {
        // 這張預覽指定了宿主的狀態（例如示範的帳號已經登入）：以它為準
        let _ = instance.sandbox.on_wakeup(DEMO_NOW_MS);
        let _ = instance
            .sandbox
            .on_config_changed(&serialize_config_kv(&instance.config));
        return;
    }
    crate::feed_preview_samples(
        &mut instance.sandbox,
        pkg,
        telemetry,
        performance,
        DEMO_NOW_MS,
        &instance.config,
        false,
    );
    // 一般示意資料（與版面稽核共用）刻意混入尚未登入的服務；展示架上要是全部登入後的完整樣子
    if pkg.id() == crate::live_thumbs::AI_USAGE_ID {
        let _ = instance
            .sandbox
            .on_config_changed(&crate::audit_samples::ai_all_signed_in(DEMO_NOW_MS));
        let _ = instance.sandbox.on_wakeup(DEMO_NOW_MS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 使用者的規則：管理中心的示意內容一定要標「示意」，預覽圖也一樣。
    #[test]
    fn previews_with_made_up_content_are_marked() {
        let none = BTreeMap::new();
        for empty in [false, true] {
            for id in [
                "focus", "timer", "alarm", "album", "sticky", "weather", "stocks", "ai-usage",
                "launcher", "home",
            ] {
                let id = format!("com.deskkit.{id}");
                assert!(lacks_data(&id, &none, empty), "{id} {empty}");
            }
            let clock = BTreeMap::from([("mode".to_string(), "clock".to_string())]);
            assert!(!lacks_data("com.deskkit.time", &clock, empty));
        }
        let playing = BTreeMap::from([("mode".to_string(), "now-playing".to_string())]);
        assert!(!lacks_data("com.deskkit.media", &playing, false));
        assert!(lacks_data("com.deskkit.media", &playing, true));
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
