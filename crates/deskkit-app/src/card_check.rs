//! `--bench-thumbnails --bench-scenario card-check`：逐像素核對桌面卡片的局部重畫。
//!
//! 每個套件的每種樣式與尺寸都走過同一串變化（數值變長再變短、文字消失再出現、換圖示、懸停、按下、頁碼、
//! 換堆疊成員、換深淺色、換強調色、移動、換掉繪圖裝置、數字動畫、轉動的唱片與頻譜、換封面）。同一串內容畫在兩張沒有視窗的卡片上：
//! 一張照桌面的方式只畫需要的部分（更新的範圍先塗滿雜色，漏畫就看得出來），另一張每次都整張重畫；
//! 兩張必須逐像素相同，只容許 8 位元進位的一階之差。動畫與拖移途中的每一格另外列出最大的差別，
//! 停下來的那一格與其他步驟同樣嚴格。

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use deskkit_common::package::{InstalledWidgetPackage, PackageRegistry, serialize_config_kv};
use deskkit_common::{
    CARD_SHADOW_OUTSET_DIP, FlatNodeKind, FlatUiNode, ThemeMode, WidgetSize, WidgetToneConfig,
};
use deskkit_render::photo::{PhotoCell, PhotoImage, PhotoMotion, PhotoSet, PhotoTransition};
use deskkit_render::stack_dots::DotSide;
use deskkit_render::{
    BenchSurface, ButtonVisualState, Drawn, GAUGE_STEP, PaintResourceCache, RenderPacket,
    SharedGpuDevice, StackIndicator, StackVisual, WallpaperBlurCache, WidgetAnimator,
};

use crate::style_matrix::{StyleCase, style_cases};
use crate::thumbnails::{DEMO_NOW_MS, demo_performance_batch, demo_telemetry_batch};
use crate::{
    CliOptions, album_host, audit_configs_dir, audit_samples, drift_probe_telemetry,
    feed_preview_samples, load_preview_sandbox, media_host, new_wasm_host, render_all_sizes,
};

/// 名稱、深淺色、玻璃刻度。
const LOOKS: [(&str, ThemeMode, u8); 6] = [
    ("深色毛玻璃", ThemeMode::Dark, 80),
    ("淺色毛玻璃", ThemeMode::Light, 80),
    ("深色透明", ThemeMode::Dark, 0),
    ("淺色透明", ThemeMode::Light, 0),
    ("深色不透明", ThemeMode::Dark, 100),
    ("淺色不透明", ThemeMode::Light, 100),
];
const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];
/// 換掉繪圖裝置之後畫的那一步。
const NEW_DEVICE: &str = "換掉繪圖裝置";

/// 一步之後卡片該有的樣子。
#[derive(Clone)]
struct Look<'a> {
    nodes: &'a [FlatUiNode],
    buttons: Vec<ButtonVisualState>,
    stack: StackVisual,
    theme: ThemeMode,
    glass_pct: u8,
    origin: (i32, i32),
    /// 拿在手上（放大並加深投影）
    held: bool,
    /// 自訂的強調色（色相）
    accent: Option<u16>,
}

#[derive(Default)]
struct Tally {
    cards: usize,
    nothing: usize,
    part: usize,
    whole: usize,
    failures: usize,
    /// 差一階（8 位元進位）的步數
    rounded: usize,
    /// 其中一步最多幾個像素
    pixels: usize,
    worst: u8,
    /// 動畫與拖移途中最大的差別：毛玻璃與不透明、透明
    passing: [u8; 2],
}

impl Tally {
    fn pass(&mut self, glass_pct: u8, diff: u8) {
        let slot = &mut self.passing[usize::from(glass_pct == 0)];
        *slot = (*slot).max(diff);
    }
}

/// 同一張卡片的兩種畫法。
struct Pair<'a> {
    gpu: &'a SharedGpuDevice,
    wallpaper: Option<&'a WallpaperBlurCache>,
    size: WidgetSize,
    dpi_scale: f32,
    photos: Option<Arc<PhotoSet>>,
    cover: Option<Arc<PhotoImage>>,
    /// 上一次比較時不同的像素數
    differing: usize,
    partial: BenchSurface,
    whole: BenchSurface,
}

impl<'a> Pair<'a> {
    fn new(
        gpu: &'a SharedGpuDevice,
        wallpaper: Option<&'a WallpaperBlurCache>,
        size: WidgetSize,
        dpi_scale: f32,
    ) -> Self {
        Self {
            gpu,
            wallpaper,
            size,
            dpi_scale,
            photos: None,
            cover: None,
            differing: 0,
            partial: BenchSurface::scribbling(),
            whole: BenchSurface::default(),
        }
    }

    fn packet<'n>(&self, look: &Look<'n>) -> RenderPacket<'n> {
        let (width_dip, height_dip) = self.size.dip_dimensions();
        RenderPacket {
            width_dip,
            height_dip,
            dpi_scale: self.dpi_scale,
            theme: look.theme,
            screen_origin_px: look.origin,
            nodes: look.nodes.into(),
            opacity: 1.0,
            sonoma_fade: 0.0,
            stack: look.stack,
            scale: if look.held { 1.04 } else { 1.0 },
            outset_dip: CARD_SHADOW_OUTSET_DIP,
            lift: f32::from(u8::from(look.held)),
            button_states: look.buttons.clone(),
            high_contrast: None,
            tone: WidgetToneConfig {
                glass_pct: look.glass_pct,
                accent_hue_deg: look.accent,
                ..WidgetToneConfig::default()
            },
            font_family: None,
            tile_images: None,
            photos: self.photos.clone(),
            cover: self.cover.clone(),
            card_hover: 0.0,
        }
    }

    /// 兩張各畫一格；回傳最大的像素差。
    fn step(
        &mut self,
        resources: &mut PaintResourceCache,
        look: &Look<'_>,
        tally: &mut Tally,
    ) -> Result<u8> {
        let packet = self.packet(look);
        let drawn = self
            .partial
            .draw_frame(self.gpu, resources, &packet, self.wallpaper, &[])?;
        match drawn {
            Drawn::Nothing => tally.nothing += 1,
            Drawn::Part(_) => tally.part += 1,
            Drawn::Whole => tally.whole += 1,
        }
        self.compare(resources, &packet)
    }

    fn compare(&mut self, resources: &mut PaintResourceCache, packet: &RenderPacket) -> Result<u8> {
        self.whole.forget();
        self.whole
            .draw_frame(self.gpu, resources, packet, self.wallpaper, &[])?;
        let (a, b) = (self.partial.pixels()?, self.whole.pixels()?);
        if a.bgra_pixels.len() != b.bgra_pixels.len() {
            bail!("兩張卡片的尺寸不同");
        }
        self.differing = 0;
        if a.bgra_pixels == b.bgra_pixels {
            return Ok(0);
        }
        let mut worst = 0;
        for (a, b) in a
            .bgra_pixels
            .chunks_exact(4)
            .zip(b.bgra_pixels.chunks_exact(4))
        {
            let diff = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max();
            self.differing += usize::from(a != b);
            worst = worst.max(diff.unwrap_or(0));
        }
        Ok(worst)
    }

    /// 數值由 `from` 播到 `to`，停下來之後比較。
    fn play(
        &mut self,
        resources: &mut PaintResourceCache,
        from: &Look<'_>,
        to: &Look<'_>,
        tally: &mut Tally,
    ) -> Result<u8> {
        let mut animator = WidgetAnimator::new_with_entrance(false);
        let mut now = Instant::now() + Duration::from_secs(1);
        let _ = animator.advance(from.nodes, now);
        for _ in 0..200 {
            now += GAUGE_STEP;
            let moved = animator.advance(to.nodes, now);
            let nodes = if moved {
                animator.animated_nodes()
            } else {
                to.nodes
            };
            let packet = self.packet(&Look {
                nodes,
                ..to.clone()
            });
            let moving = animator.moving_nodes();
            let drawn =
                self.partial
                    .draw_frame(self.gpu, resources, &packet, self.wallpaper, moving)?;
            tally.nothing += usize::from(drawn == Drawn::Nothing);
            let diff = self.compare(resources, &packet)?;
            tally.pass(to.glass_pct, diff);
            if !animator.is_animating() {
                break;
            }
        }
        self.compare(resources, &self.packet(to))
    }

    /// 連續許多拍的監測資料：下一拍常在數字還沒停下來時就到，偶爾滑過按鈕或減少動態效果。
    /// 每一格都比較；回傳停下來的那幾格最大的差別。
    fn beats(
        &mut self,
        resources: &mut PaintResourceCache,
        from: &Look<'_>,
        tally: &mut Tally,
    ) -> Result<u8> {
        let mut dice = Dice(0x9E37_79B9);
        let mut nodes = from.nodes.to_vec();
        let mut animator = WidgetAnimator::new_with_entrance(false);
        let mut now = Instant::now() + Duration::from_secs(1);
        let _ = animator.advance(&nodes, now);
        let ids = actions(from.nodes);
        let mut worst = 0;
        for turn in 0..30 {
            beat(&mut nodes, from.nodes, &mut dice);
            if turn % 9 == 4 {
                animator.set_hovered_action(ids.first().map(String::as_str));
            } else if turn % 9 == 6 {
                animator.set_hovered_action(None);
            }
            if turn % 11 == 7 {
                // 與減少動態效果相同：直接落在新的數值
                animator.settle_values();
            }
            // 一兩格之後就有下一拍，或播到停
            let frames = [1, 2, 4, 9, 60][dice.roll(5) as usize];
            for _ in 0..frames {
                now += GAUGE_STEP;
                let shown = if animator.advance(&nodes, now) {
                    animator.animated_nodes()
                } else {
                    &nodes
                };
                let packet = self.packet(&Look {
                    nodes: shown,
                    buttons: animator.button_states(),
                    ..from.clone()
                });
                let moving: &[usize] = if animator.wants_vsync() {
                    &[]
                } else {
                    animator.moving_nodes()
                };
                self.partial
                    .draw_frame(self.gpu, resources, &packet, self.wallpaper, moving)?;
                let diff = self.compare(resources, &packet)?;
                tally.pass(from.glass_pct, diff);
                if !animator.is_animating() {
                    worst = worst.max(diff);
                    break;
                }
            }
        }
        Ok(worst)
    }

    /// 照片由目前的換到下一張：每一種效果的頭、中、尾，最後停在新的照片。回傳最大的像素差。
    fn change_photos(
        &mut self,
        resources: &mut PaintResourceCache,
        look: &Look<'_>,
        tally: &mut Tally,
    ) -> Result<u8> {
        let Some(before) = self.photos.clone() else {
            return Ok(0);
        };
        let mut worst = 0;
        let shown = |at: usize| before.cells.get(at).and_then(|c| c.current.clone());
        for (kind, forward) in [
            (PhotoTransition::Fade, true),
            (PhotoTransition::Slide, true),
            (PhotoTransition::Slide, false),
            (PhotoTransition::Zoom, true),
        ] {
            for changing in [1, before.cells.len()] {
                for time in [Some(0.0), Some(0.08), Some(0.5), Some(0.93), None] {
                    let next = |at: usize| shown((at + 1) % before.cells.len().max(1));
                    let cell = |at: usize| {
                        let previous: Option<Arc<PhotoImage>> = shown(at);
                        if at >= changing {
                            return PhotoCell {
                                current: previous,
                                motion: None,
                            };
                        }
                        PhotoCell {
                            current: next(at),
                            motion: time.zip(previous).map(|(time, previous)| PhotoMotion {
                                previous,
                                kind,
                                time,
                                forward,
                            }),
                        }
                    };
                    self.photos = Some(Arc::new(PhotoSet {
                        cells: (0..before.cells.len()).map(cell).collect(),
                    }));
                    worst = worst.max(self.step(resources, look, tally)?);
                }
            }
        }
        self.photos = Some(before);
        Ok(worst.max(self.step(resources, look, tally)?))
    }

    /// 唱片轉動、頻譜跳動，其間文字也跟著換；然後換封面、沒有封面、封面回來。回傳最大的像素差。
    fn live_art(
        &mut self,
        resources: &mut PaintResourceCache,
        (short, long): (&Look<'_>, &Look<'_>),
        tally: &mut Tally,
    ) -> Result<u8> {
        let moves = |node: &FlatUiNode| matches!(&node.kind, FlatNodeKind::Image { asset_id, .. } if deskkit_render::live_art::box_of(asset_id).is_some());
        if !short.nodes.iter().any(moves) {
            return Ok(0);
        }
        let mut worst = 0;
        let frame = |look: &Look<'_>, turn: u8| {
            let mut nodes = look.nodes.to_vec();
            media_host::dress_frame(&mut nodes, turn);
            nodes
        };
        for turn in 0..12 {
            let look = if turn % 5 == 3 { long } else { short };
            let nodes = frame(look, turn);
            let look = Look {
                nodes: &nodes,
                ..look.clone()
            };
            worst = worst.max(self.step(resources, &look, tally)?);
        }
        let nodes = frame(short, 12);
        let look = Look {
            nodes: &nodes,
            ..short.clone()
        };
        let before = self.cover.clone();
        let samples = deskkit_render::photo::sample_photos();
        for cover in [samples.first().cloned(), None, before] {
            self.cover = cover;
            worst = worst.max(self.step(resources, &look, tally)?);
        }
        Ok(worst.max(self.step(resources, short, tally)?))
    }
}

/// 可重現的亂數。
struct Dice(u32);

impl Dice {
    fn roll(&mut self, sides: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 % sides.max(1)
    }

    fn unit(&mut self) -> f32 {
        f32::from(u16::try_from(self.roll(1001)).unwrap_or(0)) / 1000.0
    }

    /// 數字換成另一個，位數可能不同；偶爾缺一拍或整段空白。
    fn number(&mut self, text: &mut String) {
        let digits = |c: char| c.is_ascii_digit();
        let Some(from) = text.find(digits) else {
            // 缺了一拍的數值回來
            if text == "--" {
                *text = format!("{}%", self.roll(100));
            }
            return;
        };
        if text.starts_with('[') || self.roll(2) == 0 {
            return;
        }
        match self.roll(14) {
            0 => *text = "--".to_string(),
            1 => text.clear(),
            _ => {
                let to = text[from..]
                    .find(|c| !digits(c))
                    .map_or(text.len(), |n| from + n);
                let most = [10, 100, 1000][self.roll(3) as usize];
                let next = self.roll(most).to_string();
                text.replace_range(from..to, &next);
            }
        }
    }
}

/// 監測資料的下一拍：同一拍裡許多數字、長條與走勢圖一起改變。
fn beat(nodes: &mut [FlatUiNode], original: &[FlatUiNode], dice: &mut Dice) {
    for (node, first) in nodes.iter_mut().zip(original) {
        match (&mut node.kind, &first.kind) {
            (FlatNodeKind::Text { content, .. }, FlatNodeKind::Text { content: first, .. }) => {
                if content.is_empty() {
                    content.clone_from(first);
                }
                dice.number(content);
            }
            (
                FlatNodeKind::RingGauge {
                    ratio, value_text, ..
                }
                | FlatNodeKind::ArcGauge {
                    ratio, value_text, ..
                }
                | FlatNodeKind::ProgressBar {
                    ratio, value_text, ..
                },
                _,
            ) => {
                if dice.roll(3) > 0 {
                    *ratio = dice.unit();
                }
                dice.number(value_text);
            }
            (
                FlatNodeKind::Sparkline {
                    primary, secondary, ..
                },
                _,
            ) => {
                for line in std::iter::once(primary).chain(secondary.as_mut()) {
                    if !line.is_empty() {
                        line.rotate_left(1);
                        if let Some(last) = line.last_mut() {
                            *last = dice.unit();
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// 同一種排版下，一處文字變短、清空或換掉圖示。
fn edited(nodes: &[FlatUiNode], edit: fn(&mut FlatNodeKind) -> bool) -> Vec<FlatUiNode> {
    let mut nodes = nodes.to_vec();
    let wanted: Vec<usize> = (0..nodes.len())
        .filter(|at| edit(&mut nodes[*at].kind.clone()))
        .collect();
    if let Some(at) = wanted.get(wanted.len() / 2) {
        edit(&mut nodes[*at].kind);
    }
    nodes
}

fn set_text(kind: &mut FlatNodeKind, text: &str) -> bool {
    match kind {
        FlatNodeKind::Text { content, .. } if !content.is_empty() => {
            *content = text.to_string();
            true
        }
        _ => false,
    }
}

fn new_icon(kind: &mut FlatNodeKind) -> bool {
    match kind {
        FlatNodeKind::Image { asset_id, .. } if asset_id.starts_with("icon:") => {
            *asset_id = "icon:bell:warning".to_string();
            true
        }
        FlatNodeKind::Button {
            icon: Some(icon), ..
        } if !icon.starts_with(deskkit_common::tile_icon::TILE_ICON_PREFIX) => {
            *icon = "bell".to_string();
            true
        }
        _ => false,
    }
}

fn actions(nodes: &[FlatUiNode]) -> Vec<String> {
    nodes
        .iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::Button { action_id, .. } | FlatNodeKind::Slider { action_id, .. } => {
                Some(action_id.clone())
            }
            _ => None,
        })
        .collect()
}

/// 執行 `--bench-scenario card-check`。
///
/// # Errors
/// 套件無法載入、繪製失敗，或任何一步的像素不同時回傳錯誤。
pub fn run(
    opts: &CliOptions,
    registry: &PackageRegistry,
    gpu: &SharedGpuDevice,
    wallpaper: Option<&WallpaperBlurCache>,
) -> Result<()> {
    let host = new_wasm_host(opts, None)?;
    let configs = audit_configs_dir();
    let mut total = Tally::default();
    for pkg in registry.all() {
        let mut tally = Tally::default();
        let (_, defaults) = load_preview_sandbox(&host, pkg, &configs)?;
        let cases = style_cases(&pkg.manifest, &defaults);
        for (nth, case) in cases.iter().filter(|c| !c.is_toggle).enumerate() {
            // 每一種狀態用新的沙盒：上一組內容不影響下一組
            let trees = |stage: Stage| -> Result<Vec<Vec<FlatUiNode>>> {
                let (mut sandbox, _) = load_preview_sandbox(&host, pkg, &configs)?;
                contents(&mut sandbox, pkg, case, stage)
            };
            let (idle, busy) = (trees(Stage::Short)?, trees(Stage::Long)?);
            let sizes = pkg.manifest.widget.sizes.iter().zip(&idle).zip(&busy);
            for (at, ((size, short), long)) in sizes.enumerate() {
                for (place, look) in LOOKS.into_iter().enumerate() {
                    for (step, scale) in SCALES.into_iter().enumerate() {
                        // 第一種樣式走過全部外觀與縮放比，其他樣式的每個尺寸輪流看其中一種
                        let turn = place * SCALES.len() + step;
                        if nth > 0 && (nth + at) % (LOOKS.len() * SCALES.len()) != turn {
                            continue;
                        }
                        let name = format!(
                            "{} [{}] {size:?} {} {:.0}%",
                            pkg.id(),
                            case.name,
                            look.0,
                            scale * 100.0
                        );
                        let pair = Pair::new(gpu, wallpaper, *size, scale);
                        check(pair, (look.1, look.2), short, long, &name, &mut tally)?;
                    }
                }
            }
        }
        println!(
            "[CHECK] {} {}：{} 張卡片；不必畫 {}、只畫一部分 {}、整張 {}；差一階 {} 步（最多 {} 個像素）；途中最大差 {}、透明 {}；不同 {}（最大差 {}）",
            pkg.id(),
            pkg.manifest.widget.name,
            tally.cards,
            tally.nothing,
            tally.part,
            tally.whole,
            tally.rounded,
            tally.pixels,
            tally.passing[0],
            tally.passing[1],
            tally.failures,
            tally.worst
        );
        total.cards += tally.cards;
        total.failures += tally.failures;
        total.worst = total.worst.max(tally.worst);
        for (sum, one) in total.passing.iter_mut().zip(tally.passing) {
            *sum = (*sum).max(one);
        }
    }
    println!(
        "[CHECK] 合計 {} 張卡片，不同 {}，最大差 {}；途中最大差 {}、透明 {}",
        total.cards, total.failures, total.worst, total.passing[0], total.passing[1]
    );
    if total.failures > 0 || total.cards == 0 {
        bail!("局部重畫與整張重畫不同：{} 處", total.failures);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Short,
    Long,
}

fn contents(
    sandbox: &mut deskkit_runtime::SandboxedComponentWidget,
    pkg: &InstalledWidgetPackage,
    case: &StyleCase,
    stage: Stage,
) -> Result<Vec<Vec<FlatUiNode>>> {
    let (batch, perf) = (demo_telemetry_batch(DEMO_NOW_MS), demo_performance_batch());
    sandbox.on_config_changed(&serialize_config_kv(&case.config))?;
    feed_preview_samples(
        sandbox,
        pkg,
        &batch,
        &perf,
        DEMO_NOW_MS,
        &case.config,
        false,
    );
    let long = stage == Stage::Long;
    if pkg.id() == "com.deskkit.stocks" {
        let wire = audit_samples::quotes_with_price_length(audit_samples::DEMO_QUOTES, long);
        sandbox.on_config_changed(&wire)?;
    }
    let (batch, perf) = drift_probe_telemetry(&batch, &perf, long);
    sandbox.on_telemetry_with_performance(&batch, &perf)?;
    // 長的一組晚 77 秒：時鐘、倒數與走勢都往前走
    let now = DEMO_NOW_MS + if long { 77_000 } else { 0 };
    sandbox.on_wakeup(now)?;
    render_all_sizes(sandbox, pkg, now)
}

/// 一張卡片走過全部變化。
#[allow(clippy::too_many_lines)]
fn check(
    mut pair: Pair<'_>,
    (theme, glass_pct): (ThemeMode, u8),
    short: &[FlatUiNode],
    long: &[FlatUiNode],
    name: &str,
    tally: &mut Tally,
) -> Result<()> {
    let calm = StackVisual::default();
    let base = Look {
        nodes: short,
        buttons: Vec::new(),
        stack: calm,
        theme,
        glass_pct,
        origin: (240, 160),
        held: false,
        accent: None,
    };
    let grown = Look {
        nodes: long,
        ..base.clone()
    };
    let gone = edited(short, |k| set_text(k, ""));
    let brief = edited(short, |k| set_text(k, "7"));
    let wide = edited(short, |k| set_text(k, "888,888.88 gjpqy"));
    let icon = edited(short, new_icon);
    let content = |nodes| Look {
        nodes,
        ..base.clone()
    };
    let ids = actions(short);
    let touched = |hover: f32, press: f32| Look {
        buttons: ids
            .get(ids.len() / 2)
            .map(|id| ButtonVisualState {
                action_id: id.clone(),
                hover,
                press,
                spin: None,
                check: 0.0,
                toggle: None,
            })
            .into_iter()
            .collect(),
        ..base.clone()
    };
    let dots = |position: f32, alpha: f32| Look {
        stack: StackVisual {
            indicator: Some(StackIndicator {
                position,
                total: 3,
                alpha,
                side: DotSide::Right,
            }),
            ..calm
        },
        ..base.clone()
    };
    let sliding = Look {
        stack: StackVisual {
            content_offset_dip: 9.0,
            content_alpha: 0.4,
            ..calm
        },
        ..base.clone()
    };
    let flipped = Look {
        theme: match theme {
            ThemeMode::Dark => ThemeMode::Light,
            _ => ThemeMode::Dark,
        },
        nodes: long,
        ..base.clone()
    };
    let moved = Look {
        origin: (903, 611),
        ..base.clone()
    };
    let tinted = Look {
        accent: Some(135),
        ..base.clone()
    };
    let steps: Vec<(&str, Look<'_>)> = vec![
        ("第一次畫", base.clone()),
        ("內容不變", base.clone()),
        ("數值變長", grown.clone()),
        ("數值變短", base.clone()),
        ("文字變短", content(&brief)),
        ("文字變長", content(&wide)),
        ("文字消失", content(&gone)),
        ("文字出現", base.clone()),
        ("換圖示", content(&icon)),
        ("換回圖示", base.clone()),
        ("懸停", touched(0.5, 0.0)),
        ("完全懸停", touched(1.0, 0.0)),
        ("按下", touched(1.0, 1.0)),
        ("離開", base.clone()),
        ("頁碼淡入", dots(0.0, 0.5)),
        ("換頁", dots(1.4, 1.0)),
        ("換成員", sliding),
        ("頁碼消失", base.clone()),
        ("換深淺色", flipped),
        ("換回深淺色", base.clone()),
        ("換強調色", tinted),
        ("換回強調色", base.clone()),
        ("移動", moved),
        ("移回", base.clone()),
        (NEW_DEVICE, base.clone()),
        ("換裝置後數值變長", grown.clone()),
    ];
    tally.cards += 1;
    let photos = album_host::sample_photos(short);
    let cover = media_host::sample_cover(short);
    pair.photos.clone_from(&photos);
    pair.cover.clone_from(&cover);
    let mut resources = PaintResourceCache::new(pair.gpu);
    let verdict = |step: &str, (diff, pixels): (u8, usize), tally: &mut Tally| {
        tally.worst = tally.worst.max(diff);
        // 縮放的桌布與模糊的陰影只算一部分時，少數像素的 8 位元進位會差一階
        if diff == 1 {
            tally.rounded += 1;
            tally.pixels = tally.pixels.max(pixels);
        }
        if diff > 1 {
            tally.failures += 1;
            println!("[CHECK] 不同 {name}：{step}，最大差 {diff}（{pixels} 個像素）");
        }
    };
    for (step, look) in &steps {
        if *step == NEW_DEVICE {
            resources = PaintResourceCache::new(pair.gpu);
            pair = Pair::new(pair.gpu, pair.wallpaper, pair.size, pair.dpi_scale);
            pair.photos.clone_from(&photos);
            pair.cover.clone_from(&cover);
        }
        let diff = pair.step(&mut resources, look, tally)?;
        verdict(step, (diff, pair.differing), tally);
    }
    // 數字動畫停下來之後，以及動畫後立刻換內容
    let diff = pair.play(&mut resources, &grown, &base, tally)?;
    verdict("數字動畫", (diff, pair.differing), tally);
    let diff = pair.step(&mut resources, &content(&wide), tally)?;
    verdict("動畫後換文字", (diff, pair.differing), tally);
    let diff = pair.step(&mut resources, &base, tally)?;
    verdict("換回文字", (diff, pair.differing), tally);
    let diff = pair.beats(&mut resources, &base, tally)?;
    verdict("連續的監測資料", (diff, pair.differing), tally);
    let diff = pair.step(&mut resources, &base, tally)?;
    verdict("監測資料之後", (diff, pair.differing), tally);
    let diff = pair.change_photos(&mut resources, &base, tally)?;
    verdict("換照片", (diff, pair.differing), tally);
    let diff = pair.live_art(&mut resources, (&base, &grown), tally)?;
    verdict("唱片與頻譜", (diff, pair.differing), tally);
    // 拖移中顏色可以晚一點跟上，停下來一定要準確
    pair.partial.set_roaming(true);
    for step in 0..8 {
        let look = Look {
            origin: (240 + step * 97, 160 + step * 61),
            // 拿起、換內容、放下
            held: (2..7).contains(&step),
            nodes: if step == 5 { long } else { short },
            ..base.clone()
        };
        let packet = pair.packet(&look);
        pair.partial
            .draw_frame(pair.gpu, &mut resources, &packet, pair.wallpaper, &[])?;
        // 對照的那一張走同一條路，字色的記憶才相同；透明的卡片顏色晚一點跟上，途中不比較
        let diff = pair.compare(&mut resources, &packet)?;
        if glass_pct > 0 {
            tally.pass(glass_pct, diff);
        }
    }
    pair.partial.set_roaming(false);
    let parked = Look {
        origin: (725, 465),
        ..base
    };
    let packet = pair.packet(&parked);
    pair.partial
        .draw_frame(pair.gpu, &mut resources, &packet, pair.wallpaper, &[])?;
    let diff = pair.step(&mut resources, &parked, tally)?;
    verdict("拖移停下", (diff, pair.differing), tally);
    Ok(())
}
