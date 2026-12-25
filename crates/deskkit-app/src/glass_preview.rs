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

/// 要輸出的一張卡片。
struct Shot {
    id: String,
    config: Vec<(String, String)>,
    size: WidgetSize,
    at: (f32, f32),
}

/// 輸出資料夾裡的 `cards.txt`：改為只畫這些卡片，每行 `套件|欄x列|x|y|鍵=值,鍵=值`（值裡的 `|` 與 `,` 寫成 `¦` 與 `；`）；第一行可以是
/// `glass|透明度,透明度`。沒有這個檔案時畫 [`CARDS`] 的全部透明度。
fn listed(dir: &Path) -> Option<(Vec<Shot>, Vec<u8>)> {
    let text = fs::read_to_string(dir.join("cards.txt")).ok()?;
    let mut levels = vec![0, 100];
    let mut shots = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.trim().split('|').collect();
        match fields[..] {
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
    Some((shots, levels))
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
    let listed = listed(dir);
    // 自訂清單只要畫面：不量對比，也不畫染色主題
    let only_pictures = listed.is_some();
    let (shots, levels) = listed.unwrap_or_else(|| {
        let owned = |(id, config, size, at): &Placed| Shot {
            id: (*id).to_string(),
            config: config
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            size: *size,
            at: *at,
        };
        (
            CARDS.iter().map(owned).collect(),
            vec![0, 7, 13, 20, 40, 60, 70, 80, 100],
        )
    });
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
            if only_pictures && theme == ThemeMode::Tinted {
                continue;
            }
            let (nodes, _) = sandbox.on_render(ComponentFrameContext {
                size: *size,
                width_dip,
                height_dip,
                dpi_scale: SCALE,
                theme,
                accent_rgba: 0x0A84_FFFF,
                timestamp_ms: now_ms,
            })?;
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
