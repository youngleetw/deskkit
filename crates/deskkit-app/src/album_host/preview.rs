//! 相簿的示意畫面（`--render-preview` 的 `album/`）：每種狀態、滑鼠移入的按鈕與換片過程。
//! 照片都是程式畫的示意圖片，不讀取任何資料夾。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Result;
use deskkit_common::package::serialize_config_kv;
use deskkit_common::{CARD_SHADOW_OUTSET_DIP, ThemeMode, WidgetSize, WidgetToneConfig};
use deskkit_render::RenderPacket;
use deskkit_render::photo::{
    PhotoCell, PhotoMotion, PhotoSet, PhotoTransition, sample_photos, sample_set,
};
use deskkit_runtime::{ComponentFrameContext, SandboxedComponentWidget};

use crate::launcher_preview::PreviewTarget;

/// 換片過程的張數（每秒 30 張）。
const FRAMES_PER_SECOND: u16 = 30;

/// 名稱、狀態、額外設定、滑鼠是否移入、第一張示意圖片。
type Case = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
    bool,
    usize,
);

const CASES: [Case; 16] = [
    ("plain", "ok;1;24;0;2024-10-03;0", &[], false, 0),
    ("hover", "ok;1;24;0;2024-10-03;0", &[], true, 1),
    ("paused", "ok;1;24;1;2024-10-03;0", &[], true, 0),
    ("date-hills", "ok;1;24;0;2024-05-03;0", DATE, false, 0),
    ("date-sea", "ok;1;24;0;2024-08-09;0", DATE, true, 1),
    ("date-city", "ok;1;24;0;2023-11-18;0", DATE, false, 2),
    ("single", "ok;1;24;0;2024-08-09;0", SINGLE, true, 1),
    ("none", "none;0;0;0;;0", &[], false, 0),
    ("scanning", "scanning;0;0;0;;0", &[], false, 0),
    ("scanning-long", "scanning_long;0;0;0;;0", &[], false, 0),
    ("empty", "empty;0;0;0;;0", &[], false, 0),
    ("missing", "missing;0;0;0;;0", &[], false, 0),
    ("denied", "denied;0;0;0;;0", &[], false, 0),
    ("unreadable", "unreadable;0;0;0;;9", &[], false, 0),
    ("cloud", "cloud;0;0;0;;0", &[], false, 0),
    ("missing-kept", "missing;1;24;0;2024-10-03;0", &[], false, 1),
];
const DATE: &[(&str, &str)] = &[("show_date", "true")];
const SINGLE: &[(&str, &str)] = &[("layout", "single"), ("show_date", "true")];

/// 輸出全部示意畫面，結束後還原設定。
///
/// # Errors
/// 小工具繪製或寫入 PNG 失敗時回傳錯誤。
pub fn render(
    target: &mut PreviewTarget<'_>,
    sandbox: &mut SandboxedComponentWidget,
    sizes: &[WidgetSize],
    base: &BTreeMap<String, String>,
) -> Result<()> {
    std::fs::create_dir_all(target.out_dir.join("album"))?;
    for (name, state, extra, hover, first) in CASES {
        let mut config = base.clone();
        config.extend(
            extra
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string())),
        );
        let _ = sandbox.on_config_changed(&serialize_config_kv(&config));
        let _ = sandbox.on_config_changed(&format!("album_state = v1;{state}"));
        for &size in sizes {
            for (theme, tag) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
                let (cols, rows) = size.grid_span();
                let file = format!("{name}_{cols}x{rows}_{tag}.png");
                let photos = sample_set(first);
                draw(target, sandbox, size, theme, photos, hover, &file)?;
            }
        }
    }
    let _ = sandbox.on_config_changed(&serialize_config_kv(base));
    let _ = sandbox.on_config_changed("album_state = v1;ok;1;24;0;;0");
    let pictures = sample_photos();
    if let [first, second, ..] = pictures.as_slice() {
        for (kind, tag) in [
            (PhotoTransition::Fade, "fade"),
            (PhotoTransition::Slide, "slide"),
            (PhotoTransition::Zoom, "zoom"),
            (PhotoTransition::None, "none"),
        ] {
            let length = kind.duration().as_secs_f32();
            for step in 0..FRAMES_PER_SECOND {
                let past = f32::from(step) / f32::from(FRAMES_PER_SECOND);
                let moving = past < length;
                let photos = Arc::new(PhotoSet {
                    cells: vec![PhotoCell {
                        current: Some(Arc::clone(second)),
                        motion: moving.then(|| PhotoMotion {
                            previous: Arc::clone(first),
                            kind,
                            time: past / length,
                            forward: true,
                        }),
                    }],
                });
                let file = format!("motion_{tag}_{step:02}.png");
                let size = WidgetSize::Small2x2;
                draw(target, sandbox, size, ThemeMode::Dark, photos, false, &file)?;
            }
        }
    }
    let _ = sandbox.on_config_changed(&serialize_config_kv(base));
    println!("[PREVIEW] 已輸出相簿的示意畫面");
    Ok(())
}

fn draw(
    target: &mut PreviewTarget<'_>,
    sandbox: &mut SandboxedComponentWidget,
    size: WidgetSize,
    theme: ThemeMode,
    photos: Arc<PhotoSet>,
    hover: bool,
    file: &str,
) -> Result<()> {
    let (width_dip, height_dip) = size.dip_dimensions();
    let (nodes, _) = sandbox.on_render(ComponentFrameContext {
        size,
        width_dip,
        height_dip,
        dpi_scale: 1.5,
        theme,
        accent_rgba: 0x0A84_FFFF,
        timestamp_ms: target.now_ms,
    })?;
    let packet = RenderPacket {
        width_dip,
        height_dip,
        dpi_scale: 1.5,
        theme,
        screen_origin_px: (540, 300),
        nodes: nodes.into(),
        opacity: 1.0,
        sonoma_fade: 0.0,
        stack: deskkit_render::StackVisual::default(),
        scale: 1.0,
        outset_dip: CARD_SHADOW_OUTSET_DIP,
        lift: 0.0,
        button_states: Vec::new(),
        high_contrast: None,
        tone: WidgetToneConfig::default(),
        font_family: None,
        tile_images: None,
        photos: Some(photos),
        cover: None,
        card_hover: f32::from(u8::from(hover)),
    };
    let frame = target
        .offscreen
        .render_to_frame(target.gpu, &packet, target.wallpaper)?;
    frame.save_png(&target.out_dir.join("album").join(file))?;
    Ok(())
}
