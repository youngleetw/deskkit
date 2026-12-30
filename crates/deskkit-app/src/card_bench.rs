//! `--bench-thumbnails --bench-scenario card-cost`：量測桌面卡片每次重畫的成本，無視窗、可重複。
//!
//! 節點來自真實的套件，經過真正的動畫控制器與繪製流程（[`BenchSurface`]），時間以虛擬時鐘推進。
//! `card-photo` 只量相簿換片，`card-pose` 只量整張卡片的動畫（進場、淡化、懸停，每秒 144 格）。
//!
//! 數字為整個行程的 CPU 時間：沒有顯示卡的電腦上也包含軟體繪圖。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use deskkit_common::package::{PackageRegistry, serialize_config_kv};
use deskkit_common::{
    FlatNodeKind, FlatUiNode, SemanticColor, ThemeMode, UiNode, WidgetSize, WidgetToneConfig,
};
use deskkit_desktop::PerfProcessSample;
use deskkit_render::photo::{PhotoCell, PhotoMotion, PhotoSet, PhotoTransition, sample_photos};
use deskkit_render::{
    BenchSurface, Drawn, GAUGE_STEP, PaintResourceCache, RenderPacket, SharedGpuDevice,
    WallpaperBlurCache, WidgetAnimator,
};
use deskkit_runtime::{ComponentFrameContext, SandboxedComponentWidget};

use crate::thumbnails::{DEMO_NOW_MS, demo_performance_batch, demo_telemetry_batch};
use crate::{CliOptions, feed_preview_samples, load_preview_sandbox, new_wasm_host};

const SIZES: [WidgetSize; 4] = [
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];
/// 毛玻璃與完全透明。
const GLASS: [(&str, u8); 2] = [("毛玻璃", 80), ("透明", 0)];

/// 指定的情境是否由這裡執行。
pub fn wanted(opts: &CliOptions) -> bool {
    opts.bench_scenario
        .as_deref()
        .is_some_and(|names| names.starts_with("card-"))
}

/// 一張卡片的封包；桌面上的卡片都有外擴邊。
fn packet(
    nodes: &[FlatUiNode],
    size: WidgetSize,
    glass_pct: u8,
    origin_px: (i32, i32),
) -> RenderPacket<'_> {
    let (width_dip, height_dip) = size.dip_dimensions();
    RenderPacket {
        width_dip,
        height_dip,
        dpi_scale: 1.0,
        theme: ThemeMode::Dark,
        screen_origin_px: origin_px,
        nodes: nodes.into(),
        opacity: 1.0,
        sonoma_fade: 0.0,
        stack: deskkit_render::StackVisual::default(),
        scale: 1.0,
        outset_dip: deskkit_common::CARD_SHADOW_OUTSET_DIP,
        lift: 0.0,
        button_states: Vec::new(),
        high_contrast: None,
        tone: WidgetToneConfig {
            glass_pct,
            ..WidgetToneConfig::default()
        },
        font_family: None,
        tile_images: None,
        photos: None,
        cover: crate::media_host::sample_cover(nodes),
        card_hover: 0.0,
    }
}

struct Bench<'a> {
    gpu: &'a SharedGpuDevice,
    wallpaper: Option<&'a WallpaperBlurCache>,
    rounds: usize,
}

struct Card {
    size: WidgetSize,
    glass_pct: u8,
    surface: BenchSurface,
    resources: PaintResourceCache,
    animator: WidgetAnimator,
    now: Instant,
}

impl Bench<'_> {
    fn card(&self, size: WidgetSize, glass_pct: u8) -> Card {
        Card {
            size,
            glass_pct,
            surface: BenchSurface::default(),
            resources: PaintResourceCache::new(self.gpu),
            animator: WidgetAnimator::new_with_entrance(false),
            now: Instant::now() + Duration::from_secs(1),
        }
    }

    /// 換上新的節點並播完動畫；回傳畫了幾格。
    fn play(&self, card: &mut Card, nodes: &[FlatUiNode], origin_px: (i32, i32)) -> Result<usize> {
        let mut drawn = 0;
        loop {
            card.now += GAUGE_STEP;
            let moved = card.animator.advance(nodes, card.now);
            let shown = if moved {
                card.animator.animated_nodes()
            } else {
                nodes
            };
            let mut packet = packet(shown, card.size, card.glass_pct, origin_px);
            packet.button_states = card.animator.button_states();
            let moving = if card.animator.wants_vsync() {
                &[]
            } else {
                card.animator.moving_nodes()
            };
            let shown = card.surface.draw_frame(
                self.gpu,
                &mut card.resources,
                &packet,
                self.wallpaper,
                moving,
            )?;
            drawn += usize::from(shown != Drawn::Nothing);
            if !card.animator.is_animating() {
                return Ok(drawn);
            }
        }
    }

    /// 輪流換上 `trees`，印出每次更新的 CPU 時間與格數。
    fn measure(&self, label: &str, size: WidgetSize, trees: &[Vec<FlatUiNode>]) -> Result<()> {
        for (glass, glass_pct) in GLASS {
            let mut card = self.card(size, glass_pct);
            let origin = (240, 160);
            for tree in trees {
                self.play(&mut card, tree, origin)?;
            }
            let _ = card.surface.pixels()?;
            let before = PerfProcessSample::capture();
            let mut drawn = 0;
            for round in 0..self.rounds {
                drawn += self.play(&mut card, &trees[round % trees.len()], origin)?;
            }
            let _ = card.surface.pixels()?;
            report(label, glass, size, &before, self.rounds, drawn);
        }
        Ok(())
    }

    /// 在桌布上來回拖移，每秒 60 格。
    fn drag(&self, size: WidgetSize, tree: &[FlatUiNode], held: bool) -> Result<()> {
        for (glass, glass_pct) in GLASS {
            let mut card = self.card(size, glass_pct);
            self.play(&mut card, tree, (100, 100))?;
            let _ = card.surface.pixels()?;
            card.surface.set_roaming(true);
            let before = PerfProcessSample::capture();
            let (frames, mut drawn) = (120, 0);
            for at in 0..frames {
                std::thread::sleep(Duration::from_millis(16));
                let x = 100 + at * 9;
                let mut packet = packet(tree, size, glass_pct, (x, 100 + at * 3));
                if held {
                    (packet.lift, packet.scale) = (1.0, 1.04);
                }
                let shown = card.surface.draw_frame(
                    self.gpu,
                    &mut card.resources,
                    &packet,
                    self.wallpaper,
                    &[],
                )?;
                drawn += usize::from(shown != Drawn::Nothing);
            }
            let _ = card.surface.pixels()?;
            report(
                if held { "拿起拖移" } else { "拖移" },
                glass,
                size,
                &before,
                usize::try_from(frames)?,
                drawn,
            );
        }
        Ok(())
    }

    /// 相簿換片：拼貼只換第一格，單張換整張。
    #[allow(clippy::cast_precision_loss)]
    fn photos(&self, dpi_scale: f32) -> Result<()> {
        const STEPS: usize = 36;
        let size = WidgetSize::XLarge6x4;
        let samples = sample_photos();
        let photo = |at: usize| samples.get(at % samples.len().max(1)).cloned();
        let image = |asset_id: &str| UiNode::Image {
            asset_id: asset_id.to_string(),
            corner_radius: 0.0,
        };
        let collage = [
            "photo:0:0,0,336,344",
            "photo:1:338,0,174,171",
            "photo:2:338,173,174,171",
        ];
        for (name, cells) in [("拼貼", &collage[..]), ("單張", &["photo:0:fill"][..])] {
            let nodes = UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: cells.iter().map(|id| image(id)).collect(),
            }
            .to_flat_nodes();
            for (kind, label) in [
                (PhotoTransition::Fade, "淡入淡出"),
                (PhotoTransition::Slide, "滑動"),
                (PhotoTransition::Zoom, "推近"),
            ] {
                for (glass, glass_pct) in GLASS {
                    let mut card = self.card(size, glass_pct);
                    let (mut before, mut drawn) = (PerfProcessSample::capture(), 0);
                    let rounds = self.rounds.div_ceil(12);
                    // 第一輪建立快取，不算
                    for frame in 0..(rounds + 1) * STEPS {
                        if frame == STEPS {
                            let _ = card.surface.pixels()?;
                            (before, drawn) = (PerfProcessSample::capture(), 0);
                        }
                        let (round, step) = (frame / STEPS, frame % STEPS);
                        let time = step as f32 / (STEPS - 1) as f32;
                        let cells = (0..cells.len()).map(|at| {
                            let shown = if at == 0 { round } else { at };
                            let previous = photo(shown).filter(|_| at == 0 && time < 1.0);
                            PhotoCell {
                                current: photo(shown + usize::from(at == 0)),
                                motion: previous.map(|previous| PhotoMotion {
                                    previous,
                                    kind,
                                    time,
                                    forward: true,
                                }),
                            }
                        });
                        let mut packet = packet(&nodes, size, glass_pct, (240, 160));
                        packet.dpi_scale = dpi_scale;
                        packet.photos = Some(std::sync::Arc::new(PhotoSet {
                            cells: cells.collect(),
                        }));
                        let shown = card.surface.draw_frame(
                            self.gpu,
                            &mut card.resources,
                            &packet,
                            self.wallpaper,
                            &[],
                        )?;
                        drawn += usize::from(shown != Drawn::Nothing);
                    }
                    let _ = card.surface.pixels()?;
                    let label = format!("換片每格 {name} {label} {:.0}%", dpi_scale * 100.0);
                    report(&label, glass, size, &before, rounds * STEPS, drawn);
                }
            }
        }
        Ok(())
    }

    /// 整張卡片的動畫，每秒 144 格：進場、桌面淡化、內容淡化、按鈕懸停與按下、開關。
    fn poses(&self, size: WidgetSize) -> Result<()> {
        type Start = fn(&mut WidgetAnimator, usize);
        let starts: [(&str, bool, Start); 6] = [
            ("進場", true, |_, _| {}),
            ("桌面淡化", false, |a, round| {
                a.set_sonoma_faded(round % 2 == 0);
            }),
            ("懸停", false, |a, round| {
                a.set_hovered_action((round % 2 == 0).then_some("go"));
            }),
            ("按下", false, |a, round| {
                a.set_pressed_action((round % 2 == 0).then_some("go"));
            }),
            ("內容淡化", false, |a, _| a.start_content_fade()),
            ("開關", false, |_, _| {}),
        ];
        let tree = |on: bool| {
            UiNode::VStack {
                gap: 6.0,
                padding: 14.0,
                children: vec![
                    UiNode::Button {
                        action_id: "wifi".to_string(),
                        label: String::new(),
                        icon: Some(if on { "switch_on" } else { "switch_off" }.to_string()),
                    },
                    UiNode::text("31%", 30.0, true),
                    UiNode::text("共 32 GB", 11.0, false),
                    UiNode::Button {
                        action_id: "go".to_string(),
                        label: "開始".to_string(),
                        icon: Some("play".to_string()),
                    },
                ],
            }
            .to_flat_nodes()
        };
        for (label, entrance, start) in starts {
            for (glass, glass_pct) in GLASS {
                let mut card = self.card(size, glass_pct);
                let rounds = self.rounds.div_ceil(12).max(2);
                let mut before = PerfProcessSample::capture();
                let (mut drawn, mut ticks) = (0, 0);
                for round in 0..=rounds {
                    if round == 1 {
                        let _ = card.surface.pixels()?;
                        (before, drawn, ticks) = (PerfProcessSample::capture(), 0, 0);
                    }
                    if entrance {
                        card.animator = WidgetAnimator::new_with_entrance(true);
                        card.now = Instant::now() + Duration::from_secs(1);
                    }
                    let tree = tree(label == "開關" && round % 2 == 0);
                    let _ = card.animator.advance(&tree, card.now);
                    start(&mut card.animator, round);
                    loop {
                        card.now += Duration::from_micros(6_944);
                        let _ = card.animator.advance(&tree, card.now);
                        let mut packet = packet(&tree, size, glass_pct, (240, 160));
                        packet.button_states = card.animator.button_states();
                        packet.opacity = card.animator.opacity();
                        packet.scale = card.animator.scale();
                        packet.sonoma_fade = card.animator.sonoma_fade_factor();
                        card.surface.set_content_fade(card.animator.content_fade());
                        let shown = card.surface.draw_frame(
                            self.gpu,
                            &mut card.resources,
                            &packet,
                            self.wallpaper,
                            &[],
                        )?;
                        drawn += usize::from(shown != Drawn::Nothing);
                        ticks += 1;
                        if !card.animator.is_animating() {
                            break;
                        }
                    }
                }
                let _ = card.surface.pixels()?;
                let label = format!("{label}（動畫器 {} 格）", ticks / rounds);
                report(&label, glass, size, &before, rounds, drawn);
            }
        }
        Ok(())
    }
}

#[allow(clippy::cast_precision_loss)]
fn report(
    label: &str,
    glass: &str,
    size: WidgetSize,
    before: &PerfProcessSample,
    updates: usize,
    drawn: usize,
) {
    let after = PerfProcessSample::capture();
    let cycles = after.cycles.saturating_sub(before.cycles) as f64;
    let us = (after.kernel_us + after.user_us).saturating_sub(before.kernel_us + before.user_us);
    let (cols, rows) = size.grid_span();
    println!(
        "[CARD] {label} {glass} {cols}x{rows}：每次更新 {:.3} ms（{:.2} 百萬週期），{:.1} 格",
        us as f64 / 1e3 / updates as f64,
        cycles / 1e6 / updates as f64,
        drawn as f64 / updates as f64
    );
}

/// 標題、一個大數字與一條進度條。
fn number(value: u32) -> Vec<FlatUiNode> {
    #[allow(clippy::cast_precision_loss)]
    let ratio = value as f32 / 100.0;
    UiNode::VStack {
        gap: 6.0,
        padding: 14.0,
        children: vec![
            UiNode::text("記憶體", 12.0, false),
            UiNode::text(format!("{value}%"), 30.0, true),
            UiNode::ProgressBar {
                label: "已使用".to_string(),
                ratio,
                value_text: "12.4 GB".to_string(),
                color: SemanticColor::Accent,
            },
            UiNode::text("共 32 GB", 11.0, false),
        ],
    }
    .to_flat_nodes()
}

fn render(
    sandbox: &mut SandboxedComponentWidget,
    size: WidgetSize,
    now_ms: u64,
) -> Result<Vec<FlatUiNode>> {
    let (width_dip, height_dip) = size.dip_dimensions();
    let (nodes, _) = sandbox.on_render(ComponentFrameContext {
        size,
        width_dip,
        height_dip,
        dpi_scale: 1.0,
        theme: ThemeMode::Dark,
        accent_rgba: 0x0A84_FFFF,
        timestamp_ms: now_ms,
    })?;
    Ok(nodes)
}

/// 執行 `--bench-scenario card-…`。
///
/// # Errors
/// GPU、WASM 宿主或套件無法使用時回傳錯誤。
pub fn run(opts: &CliOptions, registry: &PackageRegistry) -> Result<()> {
    // 示意封面沒有人留著就會重畫；桌面上的封面一直在記憶體裡，不能算進每一格的成本
    let _covers = deskkit_render::photo::sample_photos();
    let gpu = SharedGpuDevice::new().or_else(|_| SharedGpuDevice::new_warp())?;
    let wallpaper = opts
        .bench_wallpaper
        .as_deref()
        .map(|path| build_wallpaper(&gpu, path))
        .transpose()?;
    if opts.bench_scenario.as_deref() == Some("card-faces") {
        return faces(opts, registry, &gpu, wallpaper.as_ref());
    }
    if opts.bench_scenario.as_deref() == Some("card-live") {
        return live(opts, registry, &gpu, wallpaper.as_ref());
    }
    if opts.bench_scenario.as_deref() == Some("card-replay") {
        return crate::card_replay::run(opts, registry, &gpu, wallpaper.as_ref());
    }
    if opts.bench_scenario.as_deref() == Some("card-check") {
        return crate::card_check::run(opts, registry, &gpu, wallpaper.as_ref());
    }
    cost(opts, registry, &gpu, wallpaper.as_ref())
}

fn build_wallpaper(gpu: &SharedGpuDevice, path: &Path) -> Result<WallpaperBlurCache> {
    Ok(WallpaperBlurCache::build_from_file(
        gpu,
        path.to_path_buf(),
        1920,
        1080,
        28.0,
    )?)
}

/// 載入一個套件並套用設定，餵入示意資料。
fn load(
    host: &deskkit_runtime::WasmComponentHost,
    registry: &PackageRegistry,
    id: &str,
    extra: &[(&str, &str)],
) -> Result<SandboxedComponentWidget> {
    let pkg = registry.get(id).with_context(|| format!("沒有 {id}"))?;
    let defaults = std::env::temp_dir().join("deskkit-thumbnail-defaults");
    let (mut sandbox, mut config): (_, BTreeMap<String, String>) =
        load_preview_sandbox(host, pkg, &defaults)?;
    for (key, value) in extra {
        config.insert((*key).to_string(), (*value).to_string());
    }
    sandbox.on_config_changed(&serialize_config_kv(&config))?;
    feed_preview_samples(
        &mut sandbox,
        pkg,
        &demo_telemetry_batch(DEMO_NOW_MS),
        &demo_performance_batch(),
        DEMO_NOW_MS,
        &config,
        false,
    );
    Ok(sandbox)
}

/// `card-faces`：各種時間與天空風格每次更新的成本；乘上每分鐘更新幾次就是每分鐘的成本。
fn faces(
    opts: &CliOptions,
    registry: &PackageRegistry,
    gpu: &SharedGpuDevice,
    wallpaper: Option<&WallpaperBlurCache>,
) -> Result<()> {
    /// `(設定鍵, 風格, 模式, 顯示秒數)`。
    const FACES: [(&str, &str, &str, &str); 15] = [
        ("clock_display_style", "classic", "clock", "false"),
        ("clock_display_style", "classic", "clock", "true"),
        ("clock_display_style", "analog_full", "clock", "false"),
        ("clock_display_style", "dial_digits", "clock", "false"),
        ("clock_display_style", "dial_digits", "clock", "true"),
        ("clock_display_style", "dial_square", "clock", "false"),
        ("clock_display_style", "dial_square", "clock", "true"),
        ("clock_display_style", "dial_simple", "clock", "false"),
        ("clock_display_style", "dial_simple", "clock", "true"),
        ("clock_display_style", "big_digits", "clock", "false"),
        ("clock_display_style", "big_digits", "clock", "true"),
        ("clock_display_style", "world_dials", "clock", "false"),
        ("clock_display_style", "world_dials", "clock", "true"),
        ("display_style", "sun_arc", "", "false"),
        ("display_style", "moon_real", "", "false"),
    ];
    let bench = Bench {
        gpu,
        wallpaper,
        rounds: usize::try_from(opts.duration_secs.unwrap_or(120))?,
    };
    let host = new_wasm_host(opts, None)?;
    for (key, style, mode, seconds) in FACES {
        let id = if mode.is_empty() {
            "com.deskkit.weather"
        } else {
            "com.deskkit.time"
        };
        let config = [
            (key, style),
            ("mode", mode),
            ("show_seconds", seconds),
            ("show_second_hand", seconds),
        ];
        let mut widget = load(&host, registry, id, &config)?;
        // 每秒更新的風格一次一秒；其餘每次跳到畫面會變的下一刻
        let per_second = seconds == "true" || style == "analog_full";
        let step = match style {
            _ if per_second => 1_000,
            "sun_arc" => 5 * 60_000,
            "moon_real" => 60 * 60_000,
            _ => 60_000,
        };
        for size in SIZES {
            let mut trees = Vec::with_capacity(8);
            for at in 0..8 {
                let now = DEMO_NOW_MS + at * step;
                widget.on_wakeup(now)?;
                trees.push(render(&mut widget, size, now)?);
            }
            let label = format!("{style}（每 {} 秒）", step / 1_000);
            bench.measure(&label, size, &trees)?;
        }
    }
    Ok(())
}

/// `card-live`：會動的風格每一格的成本；乘上每秒幾格就是播放時的成本。停下來時一格都不畫。
fn live(
    opts: &CliOptions,
    registry: &PackageRegistry,
    gpu: &SharedGpuDevice,
    wallpaper: Option<&WallpaperBlurCache>,
) -> Result<()> {
    const MEDIA: &str = "com.deskkit.media";
    let bench = Bench {
        gpu,
        wallpaper,
        rounds: usize::try_from(opts.duration_secs.unwrap_or(120))?,
    };
    let host = new_wasm_host(opts, None)?;
    for (style, label) in [
        ("vinyl", "唱片（每秒 4 格）"),
        ("spectrum", "頻譜（每秒約 12 格）"),
        ("lyrics", "歌詞（每行一次）"),
    ] {
        for size in SIZES {
            let mut trees = Vec::with_capacity(8);
            for step in 0..8_u8 {
                let words = format!(
                    "ok;{step};一\u{1f}二\u{1f}三\u{1f}四\u{1f}五\u{1f}六\u{1f}七\u{1f}八\u{1f}九"
                );
                let config = [
                    ("mode", "now-playing"),
                    ("display_style", style),
                    ("lyrics_state", words.as_str()),
                ];
                let mut widget = load(&host, registry, MEDIA, &config)?;
                let mut nodes = render(&mut widget, size, DEMO_NOW_MS)?;
                crate::media_host::dress_frame(
                    &mut nodes,
                    if style == "lyrics" { 0 } else { step },
                );
                trees.push(nodes);
            }
            bench.measure(label, size, &trees)?;
        }
    }
    let config = [("mode", "overview"), ("chart_style", "rings4")];
    let mut widget = load(&host, registry, "com.deskkit.system-monitor", &config)?;
    for size in SIZES {
        let nodes = render(&mut widget, size, DEMO_NOW_MS)?;
        let trees: Vec<Vec<FlatUiNode>> = (0..8_u8)
            .map(|step| {
                let mut nodes = nodes.clone();
                for node in &mut nodes {
                    if let FlatNodeKind::RingGauge { ratio, .. } = &mut node.kind {
                        *ratio = (*ratio + f32::from(step % 4) * 0.03).min(1.0);
                    }
                }
                nodes
            })
            .collect();
        bench.measure("四環（每次讀數）", size, &trees)?;
    }
    Ok(())
}

fn cost(
    opts: &CliOptions,
    registry: &PackageRegistry,
    gpu: &SharedGpuDevice,
    wallpaper: Option<&WallpaperBlurCache>,
) -> Result<()> {
    let bench = Bench {
        gpu,
        wallpaper,
        rounds: usize::try_from(opts.duration_secs.unwrap_or(120))?,
    };
    println!(
        "[CARD] 軟體繪圖 {}、桌布 {}、每項 {} 次",
        gpu.is_warp,
        wallpaper.is_some(),
        bench.rounds
    );
    match opts.bench_scenario.as_deref() {
        Some("card-photo") => {
            for scale in [1.0, 2.0] {
                bench.photos(scale)?;
            }
            return Ok(());
        }
        Some("card-pose") => {
            for size in [WidgetSize::Medium4x2, WidgetSize::XLarge6x4] {
                bench.poses(size)?;
            }
            return Ok(());
        }
        _ => {}
    }
    let host = new_wasm_host(opts, None)?;
    let mut clock = load(
        &host,
        registry,
        "com.deskkit.time",
        &[("mode", "clock"), ("show_seconds", "true")],
    )?;
    let mut monitor = load(
        &host,
        registry,
        "com.deskkit.system-monitor",
        &[("mode", "overview")],
    )?;
    for size in SIZES {
        let mut seconds = Vec::new();
        for second in 0..8 {
            let now = DEMO_NOW_MS + second * 1000;
            clock.on_wakeup(now)?;
            seconds.push(render(&mut clock, size, now)?);
        }
        bench.measure("時鐘每秒", size, &seconds)?;

        let mut ticks = Vec::new();
        for step in 0..6_u8 {
            let mut batch = demo_telemetry_batch(DEMO_NOW_MS + u64::from(step) * 1000);
            if let Some(cpu) = &mut batch.cpu {
                cpu.total_utility_pct = 31.0 + f32::from(step % 3);
            }
            monitor.on_telemetry_with_performance(&batch, &demo_performance_batch())?;
            ticks.push(render(
                &mut monitor,
                size,
                DEMO_NOW_MS + u64::from(step) * 1000,
            )?);
        }
        bench.measure("系統總覽", size, &ticks)?;
        for held in [false, true] {
            bench.drag(size, &ticks[0], held)?;
        }
        for (label, by) in [("數字 +1", 1), ("數字 +2", 2), ("數字 +10", 10)] {
            bench.measure(label, size, &[number(31), number(31 + by)])?;
        }
    }
    Ok(())
}
