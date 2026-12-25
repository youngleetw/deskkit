//! 診斷用重播（`--bench-thumbnails --bench-scenario card-replay`）：把這台電腦的真實遙測餵給離屏的卡片，
//! 逐拍記錄文字消失、走勢圖位移，以及局部重繪與整張重繪的差異。不開啟視窗。
#![forbid(unsafe_code)]
use crate::{CliOptions, audit_configs_dir, load_preview_sandbox, new_wasm_host};
use anyhow::{Context, Result};
use deskkit_common::package::{PackageRegistry, serialize_config_kv};
use deskkit_common::{
    CARD_SHADOW_OUTSET_DIP, FlatNodeKind, FlatUiNode, ThemeMode, WidgetSize, WidgetToneConfig,
};
use deskkit_render::{
    BenchSurface, DrawPrimitive, PaintResourceCache, PrimitiveKind, RenderPacket, SharedGpuDevice,
    WallpaperBlurCache, WidgetAnimator,
};
use deskkit_runtime::{ComponentFrameContext, SandboxedComponentWidget};
use deskkit_telemetry::{TelemetryChannel, TelemetryWorker, TelemetryWorkerConfig};
use std::time::{Duration, Instant};

struct Card {
    name: &'static str,
    size: WidgetSize,
    sandbox: SandboxedComponentWidget,
    anim: WidgetAnimator,
    partial: BenchSurface,
    whole: BenchSurface,
    texts: Vec<String>,
    charts: Vec<([f32; 4], Vec<f32>)>,
    first: Option<u128>,
    fuel: [u64; 2],
    slow: [u64; 2],
    last_shape: String,
}

fn texts(nodes: &[FlatUiNode]) -> Vec<String> {
    nodes
        .iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::Text { content, .. } => Some(content.clone()),
            FlatNodeKind::RingGauge { value_text, .. } => Some(value_text.clone()),
            _ => None,
        })
        .collect()
}
fn charts(prims: &[DrawPrimitive]) -> Vec<([f32; 4], Vec<f32>)> {
    prims
        .iter()
        .filter_map(|p| match &p.kind {
            PrimitiveKind::Sparkline { primary, .. } => {
                Some(([p.x, p.y, p.width, p.height], primary.clone()))
            }
            _ => None,
        })
        .collect()
}
fn has_digit(s: &String) -> bool {
    s.bytes().any(|b| b.is_ascii_digit())
}

pub fn run(
    opts: &CliOptions,
    registry: &PackageRegistry,
    gpu: &SharedGpuDevice,
    wallpaper: Option<&WallpaperBlurCache>,
) -> Result<()> {
    let host = new_wasm_host(opts, None)?;
    let configs = audit_configs_dir();
    let mut resources = PaintResourceCache::new(gpu);
    let list: [(&'static str, &str, WidgetSize, &[(&str, &str)]); 9] = [
        (
            "gpu6x4",
            "com.deskkit.system-monitor",
            WidgetSize::XLarge6x4,
            &[("mode", "gpu"), ("gpu_display_style", "trend")],
        ),
        (
            "over4x4",
            "com.deskkit.system-monitor",
            WidgetSize::Large4x4,
            &[("mode", "overview"), ("chart_style", "rings")],
        ),
        (
            "over6x4",
            "com.deskkit.system-monitor",
            WidgetSize::XLarge6x4,
            &[("mode", "overview"), ("chart_style", "rings")],
        ),
        (
            "proc4x2",
            "com.deskkit.system-monitor",
            WidgetSize::Medium4x2,
            &[("mode", "processes")],
        ),
        (
            "proc4x4",
            "com.deskkit.system-monitor",
            WidgetSize::Large4x4,
            &[("mode", "processes")],
        ),
        (
            "cpu4x4",
            "com.deskkit.system-monitor",
            WidgetSize::Large4x4,
            &[("mode", "cpu")],
        ),
        (
            "mem4x4",
            "com.deskkit.system-monitor",
            WidgetSize::Large4x4,
            &[("mode", "memory")],
        ),
        (
            "net4x2",
            "com.deskkit.io-network",
            WidgetSize::Medium4x2,
            &[("mode", "network"), ("network_display_style", "sparkline")],
        ),
        (
            "disk4x2",
            "com.deskkit.io-network",
            WidgetSize::Medium4x2,
            &[("mode", "disk_io")],
        ),
    ];
    let mut cards = Vec::new();
    let mut channels: Vec<TelemetryChannel> = Vec::new();
    for (name, id, size, extra) in list {
        let pkg = registry.get(id).with_context(|| id.to_string())?;
        let (mut sandbox, mut config) = load_preview_sandbox(&host, pkg, &configs)?;
        for (k, v) in extra {
            config.insert((*k).to_string(), (*v).to_string());
        }
        sandbox.on_config_changed(&serialize_config_kv(&config))?;
        let values = config.clone().into_iter().collect();
        for perm in pkg.manifest.shown_telemetry(&values, size) {
            if let Some(c) = TelemetryChannel::from_permission_name(perm) {
                if !channels.contains(&c) {
                    channels.push(c);
                }
            }
        }
        cards.push(Card {
            name,
            size,
            sandbox,
            anim: WidgetAnimator::new_with_entrance(false),
            partial: BenchSurface::scribbling(),
            whole: BenchSurface::default(),
            texts: Vec::new(),
            charts: Vec::new(),
            first: None,
            fuel: [0; 2],
            slow: [0; 2],
            last_shape: String::new(),
        });
    }
    println!("channels {channels:?}");
    let t0 = Instant::now();
    let worker = TelemetryWorker::spawn(TelemetryWorkerConfig {
        channels,
        ..TelemetryWorkerConfig::default()
    });
    let secs = opts.duration_secs.unwrap_or(60);
    let (mut seen, mut prev_ts, mut pixel_bad) = (0, 0_u64, 0);
    while t0.elapsed() < Duration::from_secs(secs) {
        let Some((batch, _)) = worker.take_snapshot(seen) else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        seen = batch.timestamp_ms;
        let perf = worker.latest_performance_snapshot();
        let at = t0.elapsed().as_millis();
        let gap = seen.saturating_sub(prev_ts);
        prev_ts = seen;
        if !(900..1100).contains(&gap) {
            println!("{at:>7} beat gap {gap}");
        }
        for c in &mut cards {
            let fed = c.sandbox.on_telemetry_with_performance(&batch, &perf);
            let (dirty, m) = match fed {
                Ok(fed) => fed,
                Err(err) => {
                    println!("{at:>7} {} TELEMETRY FAILED {err}", c.name);
                    continue;
                }
            };
            c.fuel[0] = c.fuel[0].max(m.fuel_consumed);
            c.slow[0] = c.slow[0].max(m.elapsed_us);
            if !dirty && c.first.is_some() {
                continue;
            }
            let (w, h) = c.size.dip_dimensions();
            let (nodes, m) = c.sandbox.on_render(ComponentFrameContext {
                size: c.size,
                width_dip: w,
                height_dip: h,
                dpi_scale: 1.0,
                theme: ThemeMode::Dark,
                accent_rgba: 0x0A84_FFFF,
                timestamp_ms: seen,
            })?;
            c.fuel[1] = c.fuel[1].max(m.fuel_consumed);
            c.slow[1] = c.slow[1].max(m.elapsed_us);
            let now = texts(&nodes);
            let waiting = now
                .iter()
                .any(|t| t.contains("更新中") || t.contains("無資料"));
            if c.first.is_none() && !waiting && now.iter().any(has_digit) {
                c.first = Some(at);
                println!("{at:>7} {} FIRST VALUES", c.name);
            }
            let mut step = Instant::now();
            for frame in 0..60 {
                let moved = c.anim.advance(&nodes, step);
                let shown: &[FlatUiNode] = if moved {
                    c.anim.animated_nodes()
                } else {
                    &nodes
                };
                let moving: Vec<usize> = c.anim.moving_nodes().to_vec();
                let packet = RenderPacket {
                    width_dip: w,
                    height_dip: h,
                    dpi_scale: 1.0,
                    theme: ThemeMode::Dark,
                    screen_origin_px: (300, 200),
                    nodes: shown.into(),
                    opacity: 1.0,
                    sonoma_fade: 0.0,
                    stack: deskkit_render::StackVisual::default(),
                    scale: 1.0,
                    outset_dip: CARD_SHADOW_OUTSET_DIP,
                    lift: 0.0,
                    button_states: Vec::new(),
                    high_contrast: None,
                    tone: WidgetToneConfig {
                        glass_pct: 9,
                        strength_pct: 0,
                        shadow: false,
                        ..WidgetToneConfig::default()
                    },
                    font_family: Some("Inter".into()),
                    tile_images: None,
                    photos: None,
                    cover: None,
                    card_hover: 0.0,
                };
                c.partial
                    .draw_frame(gpu, &mut resources, &packet, wallpaper, &moving)?;
                c.whole.forget();
                c.whole
                    .draw_frame(gpu, &mut resources, &packet, wallpaper, &[])?;
                let (a, b) = (c.partial.pixels()?, c.whole.pixels()?);
                let bad = a
                    .bgra_pixels
                    .iter()
                    .zip(&b.bgra_pixels)
                    .filter(|(a, b)| a.abs_diff(**b) > 60)
                    .count();
                if bad > 40 {
                    pixel_bad += 1;
                    println!(
                        "{at:>7} {} PIXELS {bad} frame {frame} moving {moving:?} {:?}",
                        c.name,
                        texts(shown)
                    );
                }
                let blank = texts(shown)
                    .iter()
                    .zip(&now)
                    .filter(|(s, n)| has_digit(n) && !has_digit(s))
                    .count();
                if blank > 0 {
                    println!("{at:>7} {} BLANK {blank} frame {frame}", c.name);
                }
                if !c.anim.is_animating() {
                    break;
                }
                step += Duration::from_millis(33);
            }
            let count = |t: &[String]| t.iter().filter(|s| has_digit(s)).count();
            let shape = format!(
                "texts={} nums={} dash={}",
                now.len(),
                count(&now),
                now.iter().filter(|t| t.contains("--")).count()
            );
            if shape != c.last_shape {
                let gone: Vec<&String> = c.texts.iter().filter(|t| !now.contains(t)).collect();
                let new: Vec<&String> = now.iter().filter(|t| !c.texts.contains(t)).collect();
                println!(
                    "{at:>7} {} {} -> {shape}\n          gone {gone:?}\n          new {new:?}",
                    c.name, c.last_shape
                );
                c.last_shape = shape;
            }
            let lines = charts(&c.partial.prims);
            for (i, (new, old)) in lines.iter().zip(&c.charts).enumerate() {
                if new.0 != old.0 {
                    println!(
                        "{at:>7} {} CHART {i} moved {:?} -> {:?}",
                        c.name, old.0, new.0
                    );
                }
                let n = new.1.len();
                if n == old.1.len() && n > 4 {
                    let fit = (0..5).find(|s| {
                        old.1[*s..n - 1]
                            .iter()
                            .zip(&new.1)
                            .all(|(a, b)| a.to_bits() == b.to_bits())
                    });
                    if fit != Some(1) {
                        println!("{at:>7} {} CHART {i} shift {fit:?} gap {gap}", c.name);
                    }
                }
            }
            if lines.len() != c.charts.len() && !c.charts.is_empty() {
                println!(
                    "{at:>7} {} CHARTS {} -> {}",
                    c.name,
                    c.charts.len(),
                    lines.len()
                );
            }
            c.charts = lines;
            c.texts = now;
        }
    }
    println!("pixel_bad {pixel_bad}");
    for c in &cards {
        println!(
            "{} first {:?} fuel {:?} us {:?}",
            c.name, c.first, c.fuel, c.slow
        );
    }
    Ok(())
}
