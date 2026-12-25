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
use deskkit_common::{DEFAULT_GLASS_PCT, FROSTED_GLASS_PCT};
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
const CARDS: [Placed; 26] = [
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
];

/// 一張要畫的卡片：套件、設定、尺寸與位置。
struct Card {
    id: String,
    config: Vec<(String, String)>,
    size: WidgetSize,
    at: (f32, f32),
}

/// 輸出資料夾裡的 `cards.txt` 指定只畫哪些卡片：每行 `套件 | 鍵=值; 鍵=值 | 尺寸`，一律放在左上角。
fn listed_cards(dir: &Path) -> Option<Vec<Card>> {
    let text = fs::read_to_string(dir.join("cards.txt")).ok()?;
    let cards = text.lines().filter_map(|line| {
        let mut parts = line.splitn(3, '|').map(str::trim);
        let (id, config, size) = (parts.next()?, parts.next()?, parts.next()?);
        let config = config
            .split(';')
            .filter_map(|pair| pair.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
        let size = WidgetSize::ALL
            .into_iter()
            .find(|s| format!("{s:?}") == size)?;
        Some(Card {
            id: id.to_string(),
            config,
            size,
            at: (40.0, 40.0),
        })
    });
    Some(cards.collect())
}

fn standard_cards() -> Vec<Card> {
    CARDS
        .iter()
        .map(|(id, config, size, at)| Card {
            id: (*id).to_string(),
            config: config
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            size: *size,
            at: *at,
        })
        .collect()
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
    let listed = listed_cards(dir);
    let glasses: &[u8] = if listed.is_some() {
        &[0, FROSTED_GLASS_PCT, DEFAULT_GLASS_PCT]
    } else {
        &[0, 7, 13, 20, 40, 60, 70, 80, 100]
    };
    for (n, card) in listed.unwrap_or_else(standard_cards).iter().enumerate() {
        let Card {
            id,
            config,
            size,
            at: (x, y),
        } = card;
        let Some(pkg) = registry.get(id) else {
            println!("[GLASS] 沒有 {id}，略過");
            continue;
        };
        let (mut sandbox, mut values): (_, BTreeMap<String, String>) =
            crate::load_preview_sandbox(&host, pkg, &defaults)?;
        values.extend(config.iter().cloned());
        sandbox.on_config_changed(&crate::serialize_config_kv(&values))?;
        // 鬧鐘用稽核的狀態，預設是「七個鬧鐘」：有開有關，重複的日子各不相同
        let wanted = values.remove("sample").unwrap_or_else(|| "seven".into());
        let alarms = crate::audit_samples::samples_for(id)
            .into_iter()
            .find(|sample| sample.name == wanted);
        let now_ms = alarms.as_ref().map_or(DEMO_NOW_MS, |sample| sample.now_ms);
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
        let (width_dip, height_dip) = size.dip_dimensions();
        for theme in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Tinted] {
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
            for &glass_pct in glasses {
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
                    tile_images: None,
                    photos: None,
                    cover: crate::media_host::sample_cover(&nodes),
                    card_hover: 0.0,
                };
                let name = format!("{n}_{}_{glass_pct}", crate::preview_theme_tag(theme));
                let full = offscreen.render_to_frame(&gpu, &packet, Some(&blur))?;
                let bare = offscreen.render_without_content(&gpu, &packet, Some(&blur))?;
                fs::write(dir.join(format!("{name}.full")), &full.bgra_pixels)?;
                fs::write(dir.join(format!("{name}.bare")), &bare.bgra_pixels)?;
                let _ = writeln!(
                    index,
                    "C|{name}|{}|{}|{}|{}|{}",
                    full.width_px,
                    full.height_px,
                    at(*x) - at(CARD_SHADOW_OUTSET_DIP),
                    at(*y) - at(CARD_SHADOW_OUTSET_DIP),
                    id
                );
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
