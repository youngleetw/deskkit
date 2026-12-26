//! `--render-glass <資料夾> <桌布檔>`：把示意小工具以各種玻璃透明度疊在銳利的桌布上，並量測文字對比。
//!
//! 桌面上透明玻璃的背景由 DWM 合成，離屏繪製看不到；這裡自行把卡片疊回原始桌布，
//! 對比也以疊好的像素計算，不使用模糊後的平均色。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::Result;
use deskkit_common::{ThemeMode, WidgetSize, WidgetToneConfig};
use deskkit_render::{OffscreenRenderer, RenderPacket, SharedGpuDevice, WallpaperBlurCache};
use deskkit_runtime::ComponentFrameContext;

use crate::thumbnails::DEMO_NOW_MS;
use crate::{CARD_SHADOW_OUTSET_DIP, CliOptions, feed_preview_samples, thumbnails};
use deskkit_common::package::PackageRegistry;

/// 示意螢幕（DIP）與倍率。
const SCREEN: (u32, u32) = (1280, 800);
const SCALE: f32 = 1.5;

/// 套件、設定、尺寸與在螢幕上的位置（DIP）。
type Placed = (
    &'static str,
    &'static [(&'static str, &'static str)],
    WidgetSize,
    (f32, f32),
);

/// 前六張排成一個畫面，其餘排成其他幾個畫面（位置互相重疊，各自疊圖）。
const CARDS: [Placed; 29] = [
    (
        "com.deskkit.weather",
        &[],
        WidgetSize::Medium4x2,
        (40.0, 40.0),
    ),
    (
        "com.deskkit.time",
        &[("mode", "clock")],
        WidgetSize::Small2x2,
        (400.0, 40.0),
    ),
    (
        "com.deskkit.system-monitor",
        &[("mode", "overview")],
        WidgetSize::Medium4x2,
        (40.0, 224.0),
    ),
    (
        "com.deskkit.focus",
        &[("mode", "todo")],
        WidgetSize::Medium4x2,
        (584.0, 40.0),
    ),
    (
        "com.deskkit.ai-usage",
        &[],
        WidgetSize::Large4x4,
        (400.0, 224.0),
    ),
    (
        "com.deskkit.stocks",
        &[],
        WidgetSize::Medium4x2,
        (40.0, 408.0),
    ),
    (
        "com.deskkit.alarm",
        &[],
        WidgetSize::XLarge6x4,
        (40.0, 40.0),
    ),
    (
        "com.deskkit.alarm",
        &[],
        WidgetSize::Large4x4,
        (576.0, 40.0),
    ),
    (
        "com.deskkit.alarm",
        &[],
        WidgetSize::Medium4x2,
        (928.0, 40.0),
    ),
    (
        "com.deskkit.alarm",
        &[],
        WidgetSize::Tall2x4,
        (928.0, 216.0),
    ),
    (
        "com.deskkit.io-network",
        &[],
        WidgetSize::Large4x4,
        (40.0, 400.0),
    ),
    (
        "com.deskkit.power",
        &[],
        WidgetSize::Medium4x2,
        (400.0, 400.0),
    ),
    (
        "com.deskkit.media",
        &[],
        WidgetSize::Medium4x2,
        (400.0, 576.0),
    ),
    (
        "com.deskkit.alarm",
        &[],
        WidgetSize::XLarge6x4,
        (720.0, 440.0),
    ),
    (
        "com.deskkit.system-monitor",
        &[("mode", "overview")],
        WidgetSize::Large4x4,
        (40.0, 440.0),
    ),
    (
        "com.deskkit.stocks",
        &[],
        WidgetSize::Large4x4,
        (380.0, 440.0),
    ),
    (
        "com.deskkit.timer",
        &[("mode", "timer")],
        WidgetSize::Medium4x2,
        (40.0, 592.0),
    ),
    (
        "com.deskkit.timer",
        &[("mode", "pomodoro")],
        WidgetSize::Large4x4,
        (752.0, 224.0),
    ),
    (
        "com.deskkit.timer",
        &[("mode", "pomodoro")],
        WidgetSize::Tall2x4,
        (1104.0, 224.0),
    ),
    (
        "com.deskkit.timer",
        &[("mode", "stopwatch")],
        WidgetSize::Large4x4,
        (400.0, 224.0),
    ),
    (
        "com.deskkit.timer",
        &[("mode", "timer")],
        WidgetSize::XLarge6x4,
        (400.0, 440.0),
    ),
    (
        "com.deskkit.alarm",
        &[("sample", "empty")],
        WidgetSize::Large4x4,
        (40.0, 40.0),
    ),
    (
        "com.deskkit.alarm",
        &[("sample", "empty")],
        WidgetSize::Large4x4,
        (400.0, 300.0),
    ),
    (
        "com.deskkit.timer",
        &[],
        WidgetSize::Large4x4,
        (760.0, 40.0),
    ),
    (
        "com.deskkit.power",
        &[],
        WidgetSize::Large4x4,
        (760.0, 420.0),
    ),
    (
        "com.deskkit.alarm",
        &[("sample", "empty")],
        WidgetSize::Medium4x2,
        (400.0, 40.0),
    ),
    (
        "com.deskkit.focus",
        &[("mode", "todo"), ("sample", "cloud-failed")],
        WidgetSize::Medium4x2,
        (40.0, 40.0),
    ),
    (
        "com.deskkit.focus",
        &[("mode", "todo"), ("sample", "cloud-conflict")],
        WidgetSize::Large4x4,
        (40.0, 232.0),
    ),
    (
        "com.deskkit.focus",
        &[("mode", "todo"), ("sample", "cloud-conflict")],
        WidgetSize::Small2x2,
        (400.0, 40.0),
    ),
];

/// `--bench-scenario faces`：時間與天空的風格，每種風格的七種尺寸排成一個畫面。
const FACES: [(&str, &[(&str, &str)]); 9] = [
    (
        "com.deskkit.time",
        &[("mode", "clock"), ("clock_display_style", "dial_digits")],
    ),
    (
        "com.deskkit.time",
        &[("mode", "clock"), ("clock_display_style", "dial_square")],
    ),
    (
        "com.deskkit.time",
        &[("mode", "clock"), ("clock_display_style", "dial_simple")],
    ),
    (
        "com.deskkit.time",
        &[("mode", "clock"), ("clock_display_style", "big_digits")],
    ),
    (
        "com.deskkit.time",
        &[("mode", "clock"), ("clock_display_style", "world_dials")],
    ),
    (
        "com.deskkit.time",
        &[
            ("mode", "calendar"),
            ("calendar_display_style", "lunar_vertical"),
        ],
    ),
    (
        "com.deskkit.time",
        &[
            ("mode", "progress"),
            ("progress_display_style", "year_dots"),
        ],
    ),
    ("com.deskkit.weather", &[("display_style", "moon_real")]),
    ("com.deskkit.weather", &[("display_style", "sun_arc")]),
];

/// 一種風格的七種尺寸在畫面上的位置。
const FACE_PLACES: [(WidgetSize, (f32, f32)); 7] = [
    (WidgetSize::XLarge6x4, (40.0, 40.0)),
    (WidgetSize::Large4x4, (564.0, 40.0)),
    (WidgetSize::Tall2x4, (912.0, 40.0)),
    (WidgetSize::Narrow1x2, (1084.0, 40.0)),
    (WidgetSize::Short2x1, (1084.0, 216.0)),
    (WidgetSize::Medium4x2, (40.0, 392.0)),
    (WidgetSize::Small2x2, (564.0, 392.0)),
];

/// 各種月相的 4×4 卡片（接在 [`FACES`] 之後）：`(幾天後, 位置)`，依序是細月牙、上弦、凸月、望與朔。
const MOONS: [(u64, (f32, f32)); 5] = [
    (2, (40.0, 40.0)),
    (6, (388.0, 40.0)),
    (9, (736.0, 40.0)),
    (14, (40.0, 392.0)),
    (28, (388.0, 392.0)),
];

fn face_cards() -> Vec<Placed> {
    let moon = FACES[7];
    FACES
        .iter()
        .flat_map(|(id, config)| FACE_PLACES.map(|(size, at)| (*id, *config, size, at)))
        .chain(MOONS.map(|(_, at)| (moon.0, moon.1, WidgetSize::Large4x4, at)))
        .collect()
}

/// 第 `n` 張卡片的時刻：錶面是 10:09:36，指針不遮住 12 與 6；月亮是照亮約四分之三的那一天。
fn face_time(n: usize) -> u64 {
    const DAY_MS: u64 = 86_400_000;
    let style = n / FACE_PLACES.len();
    match n.checked_sub(FACES.len() * FACE_PLACES.len()) {
        Some(moon) => DEMO_NOW_MS + MOONS.get(moon).map_or(0, |(days, _)| days * DAY_MS),
        None if style == 7 => DEMO_NOW_MS + 9 * DAY_MS,
        None => DEMO_NOW_MS - (20 * 60 + 24) * 1_000,
    }
}

/// 要輸出的一張卡片。
struct Shot {
    id: String,
    config: Vec<(String, String)>,
    size: WidgetSize,
    at: (f32, f32),
}

/// 輸出資料夾裡的 `cards.txt`：改為只畫這些卡片，每行 `套件|欄x列|x|y|鍵=值,鍵=值`（值裡的 `|` 與 `,` 寫成 `¦` 與 `；`）；第一行可以是
/// `glass|透明度,透明度`，有一行 `measure` 時也輸出量對比用的資料。沒有這個檔案時畫 [`CARDS`] 的全部透明度。
fn listed(dir: &Path) -> Option<(Vec<Shot>, Vec<u8>, bool)> {
    let text = fs::read_to_string(dir.join("cards.txt")).ok()?;
    let mut levels = vec![0, 100];
    let mut shots = Vec::new();
    let mut measure = false;
    for line in text.lines() {
        let fields: Vec<&str> = line.trim().split('|').collect();
        match fields[..] {
            ["measure"] => measure = true,
            ["glass", list] => {
                levels = list.split(',').filter_map(|v| v.parse().ok()).collect();
            }
            [id, size, x, y, config] => {
                let size = WidgetSize::ALL.into_iter().find(|s| {
                    let (cols, rows) = s.grid_span();
                    size == format!("{cols}x{rows}")
                })?;
                shots.push(Shot {
                    id: id.to_string(),
                    config: config
                        .split(',')
                        .filter_map(|pair| pair.split_once('='))
                        .map(|(k, v)| (k.to_string(), v.replace('¦', "|").replace('；', ",")))
                        .collect(),
                    size,
                    at: (x.parse().ok()?, y.parse().ok()?),
                });
            }
            _ => {}
        }
    }
    Some((shots, levels, measure))
}

fn shot((id, config, size, at): &Placed) -> Shot {
    Shot {
        id: (*id).to_string(),
        config: config
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
        size: *size,
        at: *at,
    }
}

#[allow(clippy::too_many_lines)]
pub fn run(
    opts: &CliOptions,
    registry: &PackageRegistry,
    dir: &Path,
    wallpaper: &Path,
) -> Result<()> {
    fs::create_dir_all(dir)?;
    let gpu = SharedGpuDevice::new().or_else(|_| SharedGpuDevice::new_warp())?;
    let mut offscreen = OffscreenRenderer::new(&gpu);
    let host = crate::new_wasm_host(opts, None)?;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let px = |dip: u32| (dip as f32 * SCALE) as u32;
    let blur = WallpaperBlurCache::build_from_file(
        &gpu,
        wallpaper.to_path_buf(),
        px(SCREEN.0),
        px(SCREEN.1),
        28.0,
    )?;
    let defaults = std::env::temp_dir().join("deskkit-thumbnail-defaults");
    let mut index = String::new();
    let faces = opts.bench_scenario.as_deref() == Some("faces");
    let listed = listed(dir);
    // 自訂清單只要畫面：不量對比（除非有寫 `measure`），也不畫染色主題
    let custom = listed.is_some();
    let only_pictures = listed.as_ref().is_some_and(|(_, _, measure)| !measure);
    let (shots, levels) = listed.map_or_else(
        || {
            if faces {
                (face_cards().iter().map(shot).collect(), vec![0, 80])
            } else {
                let levels = vec![0, 7, 13, 20, 40, 60, 70, 80, 100];
                (CARDS.iter().map(shot).collect(), levels)
            }
        },
        |(shots, levels, _)| (shots, levels),
    );
    let faces = faces && !custom;
    for (n, shot) in shots.iter().enumerate() {
        let Shot {
            id,
            config,
            size,
            at: (x, y),
        } = shot;
        let Some(pkg) = registry.get(id) else {
            println!("[GLASS] 沒有 {id}，略過");
            continue;
        };
        let (mut sandbox, mut values): (_, BTreeMap<String, String>) =
            crate::load_preview_sandbox(&host, pkg, &defaults)?;
        for (key, value) in config {
            values.insert(key.clone(), value.clone());
        }
        sandbox.on_config_changed(&crate::serialize_config_kv(&values))?;
        // 用稽核的狀態；鬧鐘預設是「七個鬧鐘」：有開有關，重複的日子各不相同
        let wanted = values.remove("sample").unwrap_or_else(|| "seven".into());
        let alarms = crate::audit_samples::samples_for(id)
            .into_iter()
            .find(|sample| sample.name == wanted);
        let now_ms = if faces {
            face_time(n)
        } else {
            alarms.as_ref().map_or(DEMO_NOW_MS, |sample| sample.now_ms)
        };
        if let Some(sample) = alarms {
            sample.apply(&mut sandbox, &values)?;
        } else {
            feed_preview_samples(
                &mut sandbox,
                pkg,
                &thumbnails::demo_telemetry_batch(DEMO_NOW_MS),
                &thumbnails::demo_performance_batch(),
                DEMO_NOW_MS,
                &values,
                false,
            );
        }
        if faces {
            sandbox.on_wakeup(now_ms)?;
        }
        // 啟動器的真實圖示由宿主畫，與桌面上相同
        let tile_images = (id == deskkit_common::launcher::LAUNCHER_WIDGET_ID).then(|| {
            std::sync::Arc::new(crate::launcher_host::load_images(
                &crate::launcher_host::configured_items(&values),
                crate::launcher_posters::PosterSource::of(&values).as_ref(),
                &deskkit_desktop::LaunchPolicy::default(),
            ))
        });
        let (width_dip, height_dip) = size.dip_dimensions();
        for theme in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted] {
            if custom && theme == ThemeMode::Tinted {
                continue;
            }
            let (mut nodes, _) = sandbox.on_render(ComponentFrameContext {
                size: *size,
                width_dip,
                height_dip,
                dpi_scale: SCALE,
                theme,
                accent_rgba: 0x0A84_FFFF,
                timestamp_ms: now_ms,
            })?;
            crate::media_host::dress_sample(&mut nodes);
            for &glass_pct in &levels {
                #[allow(clippy::cast_possible_truncation)]
                let at = |v: f32| (v * SCALE).round() as i32;
                let packet = RenderPacket {
                    width_dip,
                    height_dip,
                    dpi_scale: SCALE,
                    theme,
                    screen_origin_px: (at(*x), at(*y)),
                    nodes: nodes.clone().into(),
                    opacity: 1.0,
                    sonoma_fade: 0.0,
                    stack: deskkit_render::StackVisual::default(),
                    scale: 1.0,
                    outset_dip: CARD_SHADOW_OUTSET_DIP,
                    lift: 0.0,
                    button_states: Vec::new(),
                    high_contrast: None,
                    tone: WidgetToneConfig {
                        glass_pct,
                        ..WidgetToneConfig::default()
                    },
                    font_family: None,
                    tile_images: tile_images.clone(),
                    photos: None,
                    cover: crate::media_host::sample_cover(&nodes),
                    card_hover: 0.0,
                };
                let name = format!("{n}_{}_{glass_pct}", crate::preview_theme_tag(theme));
                let full = offscreen.render_to_frame(&gpu, &packet, Some(&blur))?;
                fs::write(dir.join(format!("{name}.full")), &full.bgra_pixels)?;
                let _ = writeln!(
                    index,
                    "C|{name}|{}|{}|{}|{}|{}",
                    full.width_px,
                    full.height_px,
                    at(*x) - at(CARD_SHADOW_OUTSET_DIP),
                    at(*y) - at(CARD_SHADOW_OUTSET_DIP),
                    id
                );
                if only_pictures {
                    continue;
                }
                let bare = offscreen.render_without_content(&gpu, &packet, Some(&blur))?;
                fs::write(dir.join(format!("{name}.bare")), &bare.bgra_pixels)?;
                for (text, rect, ink) in offscreen.text_inks(&gpu, &packet, Some(&blur))? {
                    let _ = writeln!(
                        index,
                        "T|{name}|{}|{}|{}|{}|{:.4}|{:.4}|{:.4}|{:.4}|{}",
                        at(rect[0] + CARD_SHADOW_OUTSET_DIP),
                        at(rect[1] + CARD_SHADOW_OUTSET_DIP),
                        at(rect[2] + CARD_SHADOW_OUTSET_DIP),
                        at(rect[3] + CARD_SHADOW_OUTSET_DIP),
                        ink.r,
                        ink.g,
                        ink.b,
                        ink.a,
                        text.replace(['|', '\n'], " ")
                    );
                }
            }
        }
    }
    fs::write(dir.join("index.txt"), index)?;
    println!("[GLASS] 已輸出 {}", dir.display());
    Ok(())
}
