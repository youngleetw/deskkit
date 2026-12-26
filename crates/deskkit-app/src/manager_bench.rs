//! `--bench-thumbnails --bench-scenario manager-scroll,…`：量測管理中心開著時的成本，無視窗、可重複。
//!
//! 真正的影格迴圈、縮圖排程與繪製（[`ManagerBench`]）、真實的遙測與沙盒，加上 [`DESK`] 張桌面卡片
//! （含走勢圖動畫），只是都畫到離屏位圖。情境：
//! - `manager-scroll`：一開啟就捲動（縮圖都還沒做），接著在做好之後再捲一次；
//! - `manager-soon`：開啟後停 4 秒才捲動；
//! - `manager-pixels`、`manager-pagepixels`：比較局部重畫與整個重畫的像素（小工具庫、設定頁）；
//! - `manager-idle`：小工具庫，不操作；`manager-page`：一個小工具的設定頁，不操作；
//! - `manager-still`：「外觀」頁（沒有即時預覽），不操作；`manager-away`：視窗不在前景；
//! - `manager-pagescroll`：捲動設定頁；`manager-hover`：滑鼠在卡片上移動，接著停住。
//!
//! 名稱後面接數字為桌面與預覽的玻璃濃度（例如 `manager-scroll80`；預設 0），
//! 再加 `-alone` 表示桌面上沒有卡片，只量管理中心自己（例如 `manager-idle-alone`），
//! 加 `-behind` 表示卡片全部被管理中心擋住，
//! `-covered` 表示全部被其他程式的視窗擋住。`--seconds` 為每一段的長度。

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::Result;
use deskkit_common::package::{PackageRegistry, serialize_config_kv};
use deskkit_common::{FlatUiNode, RefreshMode, ThemeMode, WidgetSize, WidgetToneConfig};
use deskkit_desktop::PerfProcessSample;
use deskkit_render::{
    BenchSurface, FrameDiffCache, MANAGER_FIRST_WIDGET_TAB, MANAGER_TAB_APPEARANCE,
    MANAGER_TAB_GALLERY, ManagerBench, ManagerBenchAct, ManagerBenchReport, ManagerHostEvent,
    PaintResourceCache, RenderPacket, SharedGpuDevice, WallpaperBlurCache, WidgetAnimator,
};
use deskkit_runtime::{ComponentFrameContext, SandboxedComponentWidget, WasmComponentHost};
use deskkit_telemetry::{TelemetryChannel, TelemetryWorker, TelemetryWorkerConfig};

use crate::live_thumbs::{
    DesktopState, LiveFeed, MAX_LIVE_SANDBOXES, ThumbnailHost, preview_channels,
};
use crate::manager_cover::{Behind, Cover, Paint};
use crate::{CliOptions, current_unix_ms, load_package_sandbox, new_wasm_host, next_wakeup_due};

/// 桌面上的卡片：套件、模式、尺寸。
const DESK: [(&str, &str, WidgetSize); 6] = [
    ("com.deskkit.system-monitor", "cpu", WidgetSize::Large4x4),
    (
        "com.deskkit.system-monitor",
        "memory",
        WidgetSize::Medium4x2,
    ),
    ("com.deskkit.io-network", "network", WidgetSize::Medium4x2),
    ("com.deskkit.time", "", WidgetSize::Small2x2),
    ("com.deskkit.power", "", WidgetSize::Small2x2),
    ("com.deskkit.weather", "", WidgetSize::Medium4x2),
];
/// 等縮圖都做好的上限。
const SETTLE: Duration = Duration::from_secs(30);

/// 指定的情境是否由這裡執行。
pub fn wanted(opts: &CliOptions) -> bool {
    opts.bench_scenario
        .as_deref()
        .is_some_and(|names| names.starts_with("manager-"))
}

/// 一張桌面卡片，更新與繪製的條件與 `render_dirty_widgets` 相同。
struct DeskCard {
    package: String,
    config: BTreeMap<String, String>,
    size: WidgetSize,
    origin_px: (i32, i32),
    channels: Vec<TelemetryChannel>,
    on_wakeup: bool,
    sandbox: SandboxedComponentWidget,
    animator: WidgetAnimator,
    diff: FrameDiffCache,
    nodes: Vec<FlatUiNode>,
    surface: BenchSurface,
    wake_ms: u64,
    dirty: bool,
    behind: Behind,
}

struct Desk {
    cards: Vec<DeskCard>,
    resources: PaintResourceCache,
    tone: WidgetToneConfig,
    last_ts: u64,
    draws: usize,
    draw_time: Duration,
    /// 全部被管理中心擋住
    cover: Option<Cover>,
}

impl Desk {
    fn step(
        &mut self,
        gpu: &SharedGpuDevice,
        worker: &TelemetryWorker,
        wallpaper: Option<&WallpaperBlurCache>,
    ) {
        let began = Instant::now();
        let snap = worker.latest_snapshot();
        let fresh = (snap.timestamp_ms != 0 && snap.timestamp_ms != self.last_ts).then(|| {
            self.last_ts = snap.timestamp_ms;
            (snap, worker.latest_performance_snapshot())
        });
        let now_ms = current_unix_ms();
        for card in &mut self.cards {
            if let Some((batch, performance)) = &fresh {
                card.dirty |= card
                    .sandbox
                    .on_telemetry_with_performance(batch, performance)
                    .is_ok_and(|(dirty, _)| dirty);
            }
            if card.on_wakeup && now_ms >= card.wake_ms {
                let _ = card.sandbox.take_next_wakeup_ms();
                card.dirty |= card.sandbox.on_wakeup(now_ms).is_ok_and(|(dirty, _)| dirty);
                card.wake_ms = next_wakeup_due(now_ms, card.sandbox.take_next_wakeup_ms());
            }
            let _ = card.sandbox.take_host_actions();
            let now = Instant::now();
            card.behind
                .set(self.cover.filter(|_| !card.animator.wants_vsync()), now);
            let step = card.animator.step_due(now);
            if !card.dirty && !step {
                continue;
            }
            match card.behind.paint(now) {
                Paint::Later => continue,
                Paint::Settled => card.animator.settle_values(),
                Paint::Normal => {}
            }
            let (width_dip, height_dip) = card.size.dip_dimensions();
            if std::mem::take(&mut card.dirty) {
                let Ok((nodes, _)) = card.sandbox.on_render(ComponentFrameContext {
                    size: card.size,
                    width_dip,
                    height_dip,
                    dpi_scale: 1.0,
                    theme: ThemeMode::Dark,
                    accent_rgba: 0x0A84_FFFF,
                    timestamp_ms: now_ms,
                }) else {
                    continue;
                };
                if !card.diff.needs_redraw_flat(&nodes, width_dip, height_dip) && !step {
                    continue;
                }
                card.nodes = nodes;
            }
            let nodes: &[FlatUiNode] = if card.animator.advance(&card.nodes, now) {
                card.animator.animated_nodes()
            } else {
                &card.nodes
            };
            let packet = RenderPacket {
                width_dip,
                height_dip,
                dpi_scale: 1.0,
                theme: ThemeMode::Dark,
                screen_origin_px: card.origin_px,
                nodes: nodes.into(),
                opacity: 1.0,
                sonoma_fade: 0.0,
                stack: deskkit_render::StackVisual::default(),
                scale: 1.0,
                outset_dip: deskkit_common::CARD_SHADOW_OUTSET_DIP,
                lift: 0.0,
                button_states: Vec::new(),
                high_contrast: None,
                tone: self.tone,
                font_family: None,
                tile_images: None,
                photos: None,
                cover: None,
                card_hover: 0.0,
            };
            let moving = if card.animator.wants_vsync() {
                &[]
            } else {
                card.animator.moving_nodes()
            };
            let _ = card
                .surface
                .draw_frame(gpu, &mut self.resources, &packet, wallpaper, moving);
            self.draws += 1;
        }
        self.draw_time += began.elapsed();
    }

    /// 桌面的下一個期限（毫秒）；遙測以執行緒訊息喚醒。
    fn wait_ms(&self) -> Option<u32> {
        let now = Instant::now();
        let now_ms = current_unix_ms();
        let animation = self
            .cards
            .iter()
            .filter(|c| !c.behind.hidden())
            .filter_map(|c| c.animator.next_step())
            .map(|at| at.saturating_duration_since(now).as_millis())
            .min();
        let wakeup = self
            .cards
            .iter()
            .filter(|c| c.on_wakeup)
            .map(|c| u128::from(c.wake_ms.saturating_sub(now_ms)) + 75)
            .min();
        animation
            .into_iter()
            .chain(wakeup)
            .min()
            .and_then(|ms| u32::try_from(ms).ok())
    }

    fn channels(&self) -> Vec<TelemetryChannel> {
        let mut out: Vec<TelemetryChannel> = Vec::new();
        for channel in self.cards.iter().flat_map(|c| &c.channels) {
            if !out.contains(channel) {
                out.push(*channel);
            }
        }
        out
    }

    fn states(&self) -> Vec<DesktopState> {
        self.cards
            .iter()
            .map(|c| DesktopState {
                package: c.package.clone(),
                config: c.config.clone(),
                origin_px: c.origin_px,
                tiles: None,
            })
            .collect()
    }
}

fn sync_channels(worker: &TelemetryWorker, desk: &Desk) {
    let mut channels = desk.channels();
    for channel in preview_channels() {
        if !channels.contains(&channel) {
            channels.push(channel);
        }
    }
    worker.set_channels(channels);
}

/// 執行 `--bench-scenario manager-…`。
///
/// # Errors
/// GPU、WASM 宿主或離屏視窗無法建立、情境名稱不正確時回傳錯誤。
pub fn run(opts: &CliOptions, registry: &PackageRegistry) -> Result<()> {
    let gpu = SharedGpuDevice::new().or_else(|_| SharedGpuDevice::new_warp())?;
    let scratch = std::env::temp_dir().join("deskkit-manager-bench");
    let wasm_host = new_wasm_host(opts, Some(scratch.join("data")))?;
    let wallpaper = WallpaperBlurCache::build_from_desktop(&gpu, 1920, 1080, 28.0, None).cache;
    let length = Duration::from_secs(opts.duration_secs.unwrap_or(10));
    println!(
        "[BENCH-MANAGER] 軟體繪圖 {}、桌布 {}、每段 {} 秒",
        gpu.is_warp,
        wallpaper.is_some(),
        length.as_secs()
    );
    for name in opts
        .bench_scenario
        .as_deref()
        .unwrap_or_default()
        .split(',')
    {
        let name = name.trim();
        let alone = name.ends_with("-alone");
        let cover = if name.ends_with("-behind") {
            Some(Cover::Manager)
        } else if name.ends_with("-covered") {
            Some(Cover::Windows)
        } else {
            None
        };
        let spec = name
            .trim_end_matches("-alone")
            .trim_end_matches("-behind")
            .trim_end_matches("-covered");
        let (spec, unfolded) = spec
            .strip_suffix("-open")
            .map_or((spec, false), |spec| (spec, true));
        let kind = spec.trim_end_matches(|c: char| c.is_ascii_digit());
        let glass: u8 = spec[kind.len()..].parse().unwrap_or(0);
        let bench = Bench {
            gpu: &gpu,
            wasm_host: &wasm_host,
            registry,
            wallpaper: wallpaper.as_ref(),
            scratch: &scratch,
            tone: WidgetToneConfig {
                glass_pct: glass,
                ..WidgetToneConfig::default()
            },
            length,
            alone,
            cover,
            unfolded,
        };
        bench.scenario(name, kind)?;
    }
    Ok(())
}

struct Bench<'a> {
    gpu: &'a SharedGpuDevice,
    wasm_host: &'a WasmComponentHost,
    registry: &'a PackageRegistry,
    wallpaper: Option<&'a WallpaperBlurCache>,
    scratch: &'a std::path::Path,
    tone: WidgetToneConfig,
    length: Duration,
    /// 桌面上沒有卡片：只量管理中心自己
    alone: bool,
    /// 卡片全部被管理中心擋住
    cover: Option<Cover>,
    /// 小工具庫的內容全部展開
    unfolded: bool,
}

/// 縮圖宿主這一段花的時間。
#[derive(Debug, Clone, Copy, Default)]
struct ThumbTime {
    calls: usize,
    drawn: usize,
    total: Duration,
    longest: Duration,
}

impl Bench<'_> {
    fn desk(&self) -> Desk {
        let configs = self.scratch.join("configs");
        let mut x = 40;
        let cards = DESK
            .iter()
            .filter(|_| !self.alone)
            .filter_map(|(package, mode, size)| {
                let pkg = self.registry.get(package)?;
                let (mut sandbox, mut config) =
                    load_package_sandbox(self.wasm_host, pkg, pkg.id(), &configs).ok()?;
                if !mode.is_empty() {
                    config.insert("mode".to_string(), (*mode).to_string());
                    let _ = sandbox.on_config_changed(&serialize_config_kv(&config));
                }
                let channels = pkg
                    .manifest
                    .shown_telemetry(&config, *size)
                    .filter_map(|name| TelemetryChannel::from_permission_name(name))
                    .collect();
                x += 220;
                Some(DeskCard {
                    package: pkg.id().to_string(),
                    config,
                    size: *size,
                    origin_px: (x, 80),
                    channels,
                    on_wakeup: pkg.manifest.refresh.mode == RefreshMode::OnWakeup,
                    sandbox,
                    animator: WidgetAnimator::new_with_entrance(false),
                    diff: FrameDiffCache::default(),
                    nodes: Vec::new(),
                    surface: BenchSurface::default(),
                    wake_ms: 0,
                    dirty: true,
                    behind: Behind::default(),
                })
            })
            .collect();
        Desk {
            cards,
            resources: PaintResourceCache::new(self.gpu),
            tone: self.tone,
            last_ts: 0,
            draws: 0,
            draw_time: Duration::ZERO,
            cover: self.cover,
        }
    }

    /// 操作途中不時停下來，比較局部重畫的畫面與整個重畫。
    fn compare_pixels(manager: &mut ManagerBench<'_, '_>) -> Result<()> {
        for (act, label) in [
            (ManagerBenchAct::Scroll, "捲動"),
            (ManagerBenchAct::Idle, "停下"),
            (ManagerBenchAct::Hover, "滑過"),
            (ManagerBenchAct::Idle, "停下"),
        ] {
            let mut found = Vec::new();
            for _ in 0..60 {
                let _ = manager.run(act, Duration::from_millis(97));
                found.push(manager.drift()?);
            }
            found.retain(|d| d.pixels > 0);
            println!(
                "[BENCH-MANAGER] {label}：60 次比較中 {} 次不同",
                found.len()
            );
            for drift in found.iter().take(12) {
                println!("[BENCH-MANAGER]   {drift:?}");
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)] // 一段情境的宿主回呼與量測
    fn scenario(&self, name: &str, kind: &str) -> Result<()> {
        let desk = RefCell::new(self.desk());
        let worker = TelemetryWorker::spawn(TelemetryWorkerConfig {
            rate: deskkit_common::update_rate::UpdateRate::default(),
            channels: desk.borrow().channels(),
            notify_ui_thread: true,
            wireless: deskkit_telemetry::WirelessPolicy::default(),
        });
        let thumbs = RefCell::new(ThumbnailHost::new(
            self.gpu,
            self.scratch,
            MAX_LIVE_SANDBOXES,
        ));
        let spent = RefCell::new(ThumbTime::default());
        let mut on_event = |event: ManagerHostEvent<'_>| -> bool {
            match event {
                ManagerHostEvent::DesktopTick => {
                    let mut thumbs = thumbs.borrow_mut();
                    thumbs.release_idle(current_unix_ms());
                    if thumbs.take_channels_changed() {
                        sync_channels(&worker, &desk.borrow());
                    }
                    desk.borrow_mut().step(self.gpu, &worker, self.wallpaper);
                }
                ManagerHostEvent::IdleWait { wait_ms, .. } => *wait_ms = desk.borrow().wait_ms(),
                ManagerHostEvent::RenderThumbnail(request) => {
                    let began = Instant::now();
                    let mut thumbs = thumbs.borrow_mut();
                    let now_ms = current_unix_ms();
                    if thumbs.wants_feed(now_ms) {
                        let desk = desk.borrow();
                        thumbs.observe(LiveFeed {
                            now_ms,
                            telemetry: worker.latest_snapshot(),
                            performance: worker.latest_performance_snapshot(),
                            desktop_channels: desk.channels(),
                            desktop: desk.states(),
                        });
                    }
                    thumbs.render(
                        self.gpu,
                        self.wasm_host,
                        self.registry,
                        self.wallpaper,
                        request,
                    );
                    if thumbs.take_channels_changed() {
                        sync_channels(&worker, &desk.borrow());
                    }
                    let took = began.elapsed();
                    if took > Duration::from_millis(25) {
                        println!(
                            "[BENCH-MANAGER]     {} ms：{} {} {:?}",
                            took.as_millis(),
                            request.widget_id,
                            request.shown.key(),
                            request.size
                        );
                    }
                    let mut spent = spent.borrow_mut();
                    spent.calls += 1;
                    spent.drawn += usize::from(matches!(request.result, Some(Ok(_))));
                    spent.total += took;
                    spent.longest = spent.longest.max(took);
                }
                _ => {}
            }
            false
        };
        let mut input = crate::preview_manager_input(self.registry, &self.scratch.join("configs"));
        input.widget_tone = self.tone;
        let tab = if kind == "manager-still" {
            MANAGER_TAB_APPEARANCE
        } else if kind.starts_with("manager-page") {
            let index = input
                .widgets
                .iter()
                .position(|w| w.manifest.widget.id == DESK[0].0)
                .unwrap_or(0);
            MANAGER_FIRST_WIDGET_TAB + index
        } else {
            MANAGER_TAB_GALLERY
        };
        let mut manager = ManagerBench::open(self.gpu, &input, tab, 1.0, &mut on_event)?;
        if self.unfolded {
            manager.toggle_all();
        }
        let measure = |label: &str, manager: &mut ManagerBench<'_, '_>, act| {
            *spent.borrow_mut() = ThumbTime::default();
            let draws = {
                let desk = desk.borrow();
                (desk.draws, desk.draw_time)
            };
            let before = PerfProcessSample::capture();
            let began = Instant::now();
            let report = manager.run(act, self.length);
            let wall = began.elapsed();
            let after = PerfProcessSample::capture();
            let cpu_us = (after.kernel_us + after.user_us) - (before.kernel_us + before.user_us);
            println!(
                "[BENCH-MANAGER] {name}・{label}：私有記憶體 {} MB、峰值 {} MB",
                after.private_bytes >> 20,
                after.peak_private_bytes >> 20
            );
            let desk = desk.borrow();
            print_report(
                &format!("{name}・{label}"),
                &report,
                wall,
                Duration::from_micros(cpu_us),
                after.cycles.saturating_sub(before.cycles),
                *spent.borrow(),
                (desk.draws - draws.0, desk.draw_time.saturating_sub(draws.1)),
            );
        };
        if kind == "manager-scroll" {
            measure("冷", &mut manager, ManagerBenchAct::Scroll);
        }
        if kind == "manager-soon" {
            let _ = manager.run(ManagerBenchAct::Idle, Duration::from_secs(4));
            measure("開啟 4 秒後", &mut manager, ManagerBenchAct::Scroll);
            return Ok(());
        }
        let start = Instant::now();
        while !manager.settled() && start.elapsed() < SETTLE {
            let _ = manager.run(ManagerBenchAct::Idle, Duration::from_millis(50));
        }
        println!(
            "[BENCH-MANAGER] {name}：開啟後 {} ms 備好 {} 張",
            start.elapsed().as_millis(),
            manager.thumbnails()
        );
        if kind == "manager-scroll" {
            // 走完整個清單：每一張都做好
            for _ in 0..3 {
                let _ = manager.run(ManagerBenchAct::Scroll, Duration::from_secs(8));
            }
        }
        if kind.ends_with("pixels") {
            return Self::compare_pixels(&mut manager);
        }
        let act = match kind {
            "manager-scroll" | "manager-pagescroll" => ManagerBenchAct::Scroll,
            "manager-hover" => ManagerBenchAct::Hover,
            "manager-idle" | "manager-page" | "manager-still" | "manager-away" => {
                ManagerBenchAct::Idle
            }
            _ => anyhow::bail!("不認得的量測情境「{name}」"),
        };
        if act == ManagerBenchAct::Idle {
            // 較遠的卡片在靜止後才備好：等它做完，量的才是穩定後的用量
            let _ = manager.run(act, Duration::from_secs(8));
        }
        if kind == "manager-away" {
            manager.set_active(false);
        }
        measure("暖", &mut manager, act);
        if kind == "manager-hover" {
            let _ = manager.run(ManagerBenchAct::Idle, Duration::from_secs(1));
            measure("停在卡片上", &mut manager, ManagerBenchAct::Idle);
        }
        let stats = thumbs.borrow().stats();
        println!(
            "[BENCH-MANAGER]   縮圖 {} 張、沙盒載入 {} 次；最久：載入 {} ms、內容 {} ms、繪製 {} ms",
            manager.thumbnails(),
            stats.sandbox_loads,
            stats.longest_load.as_millis(),
            stats.longest_content.as_millis(),
            stats.longest_raster.as_millis(),
        );
        Ok(())
    }
}

/// 中位數、95 百分位與最大值。
fn spread(values: &[f64]) -> String {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let at = |pct: usize| {
        sorted
            .get((sorted.len().saturating_sub(1)) * pct / 100)
            .copied()
            .unwrap_or_default()
    };
    format!("{:.1}／{:.1}／{:.1}", at(50), at(95), at(100))
}

#[allow(clippy::cast_precision_loss)]
fn print_report(
    label: &str,
    report: &ManagerBenchReport,
    wall: Duration,
    cpu: Duration,
    cycles: u64,
    thumbs: ThumbTime,
    desk: (usize, Duration),
) {
    let secs = wall.as_secs_f64().max(0.001);
    let ms = |d: Duration| d.as_secs_f64() * 1_000.0;
    println!(
        "[BENCH-MANAGER] {label}：每秒 {:.1} 格、每格 {} ms、間隔 {} ms、CPU {:.1} %、{:.0} 百萬週期/s",
        report.cost_ms.len() as f64 / secs,
        spread(&report.cost_ms),
        spread(&report.interval_ms),
        cpu.as_secs_f64() / secs * 100.0,
        cycles as f64 / 1e6 / secs,
    );
    println!(
        "[BENCH-MANAGER]   視窗 {:.0} ms/s；縮圖 {} 次（畫 {}）{:.0} ms/s、最長 {:.0} ms；桌面 {} 格 {:.0} ms/s；影格 {:.0} 次/s、一輪最長 {:.0} ms",
        report.cost_ms.iter().sum::<f64>() / secs,
        thumbs.calls,
        thumbs.drawn,
        ms(thumbs.total) / secs,
        ms(thumbs.longest),
        desk.0,
        ms(desk.1) / secs,
        report.ticks as f64 / secs,
        report.longest_turn_ms,
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn spread_reports_median_p95_and_max() {
        let values: Vec<f64> = (1..=100).rev().map(f64::from).collect();
        assert_eq!(super::spread(&values), "50.0／95.0／100.0");
        assert_eq!(super::spread(&[]), "0.0／0.0／0.0");
    }
}
