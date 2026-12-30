use deskkit_render::{
    ApproxTextMeasurer, DrawPrimitive, PrimitiveKind, compute_layout_flat, photo::PhotoAsset,
};
use deskkit_sdk::{FrameContext, ThemeMode, Widget, WidgetManifest, WidgetSize};

use super::*;
use crate::layout::collage;
use crate::states::{AlbumState, Phase};

const SIZES: [WidgetSize; 7] = [
    WidgetSize::Narrow1x2,
    WidgetSize::Short2x1,
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Tall2x4,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];

fn drawn(size: WidgetSize, config: &str) -> Vec<DrawPrimitive> {
    let mut widget = AlbumWidget::default();
    widget.on_init(config).expect("init");
    let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
    let nodes = widget.on_render_flat(&ctx);
    compute_layout_flat(&nodes, ctx.width_dip, ctx.height_dip, &ApproxTextMeasurer).expect("layout")
}

fn keys(prims: &[DrawPrimitive]) -> Vec<(String, [f32; 4])> {
    prims
        .iter()
        .filter_map(|p| match &p.kind {
            PrimitiveKind::Button { action_id, .. } => {
                Some((action_id.clone(), [p.x, p.y, p.width, p.height]))
            }
            _ => None,
        })
        .collect()
}

fn near(a: [f32; 4], b: [f32; 4], by: f32) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= by)
}

/// 播放鍵的設計位置：左上角的 x 與 y。
fn key_table(size: WidgetSize, layout: &str) -> Vec<(&'static str, [f32; 2])> {
    let (x, y) = match (size, layout) {
        (WidgetSize::Narrow1x2, _) => {
            return vec![("toggle", [20.0, 76.0]), ("next", [20.0, 116.0])];
        }
        (WidgetSize::Short2x1, _) => (24.0, 20.0),
        (WidgetSize::Small2x2, _) => (24.0, 64.0),
        (WidgetSize::Medium4x2, "collage") => (28.0, 64.0),
        (WidgetSize::Medium4x2, _) => (112.0, 64.0),
        (WidgetSize::Tall2x4, "collage") => (24.0, 68.0),
        (WidgetSize::Tall2x4, _) => (24.0, 152.0),
        (WidgetSize::Large4x4, "collage") => (112.0, 95.0),
        (WidgetSize::Large4x4, _) | (WidgetSize::XLarge6x4, "collage") => (112.0, 152.0),
        (WidgetSize::XLarge6x4, _) => (200.0, 152.0),
    };
    ["prev", "toggle", "next"]
        .into_iter()
        .zip([x, x + 40.0, x + 80.0])
        .map(|(id, x)| (id, [x, y]))
        .collect()
}

#[test]
fn keys_lie_inside_the_main_photo() {
    for size in SIZES {
        let Some((x, y, w, h)) = collage(size).first() else {
            continue;
        };
        for (id, [left, top]) in key_table(size, "collage") {
            assert!(
                left >= *x && left + 32.0 <= x + w && top >= *y && top + 32.0 <= y + h,
                "{size:?} {id}"
            );
        }
    }
}

#[test]
fn a_paused_card_always_shows_how_to_resume() {
    for size in SIZES {
        let nodes = drawn(size, "album_state=v1;ok;1;20;1;;0");
        let shown = nodes.iter().any(|p| match &p.kind {
            PrimitiveKind::Button {
                action_id, icon, ..
            } => {
                matches!(action_id.as_str(), "resume" | "toggle")
                    && !icon.as_deref().unwrap_or_default().contains(":hover")
            }
            _ => false,
        });
        assert!(shown, "{size:?}");
    }
}

#[test]
fn fixed_controls_do_not_move() {
    for size in SIZES {
        for layout in ["collage", "single"] {
            let table = key_table(size, layout);
            for state in [
                "ok;1;20;0;2024-05-03;0",
                "ok;1;20;1;2023-11-18;2",
                "ok;1;1;0;2024-05-03;0",
                "ok;1;2;1;;0",
                "missing;1;20;0;2024-05-03;0",
            ] {
                for show_date in ["true", "false"] {
                    for interval in ["5m", "manual"] {
                        let config = format!(
                            "layout={layout}\nshow_date={show_date}\ninterval={interval}\nalbum_state=v1;{state}"
                        );
                        let found = keys(&drawn(size, &config));
                        let fixed: Vec<_> = found.iter().filter(|(id, _)| id != "resume").collect();
                        assert_eq!(fixed.len(), table.len(), "{size:?} {config}");
                        for ((id, rect), (want, [x, y])) in fixed.into_iter().zip(&table) {
                            assert_eq!(id, want);
                            assert!(
                                near(*rect, [*x, *y, 32.0, 32.0], 0.5),
                                "{size:?} {id} {rect:?} {config}"
                            );
                        }
                        // 暫停記號固定在右上角
                        let (width, _) = size.dip_dimensions();
                        let mark = found.iter().find(|(id, _)| id == "resume");
                        let wants = state.contains(";1;2")
                            && state.split(';').nth(3) == Some("1")
                            && !matches!(size, WidgetSize::Short2x1 | WidgetSize::Narrow1x2);
                        assert_eq!(mark.is_some(), wants, "{size:?} {config}");
                        if let Some((_, rect)) = mark {
                            assert!(
                                near(*rect, [width - 40.0, 8.0, 28.0, 28.0], 0.5),
                                "{rect:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn cloud_only_photos_are_explained_with_a_retry_key() {
    for size in SIZES {
        let nodes = drawn(size, "album_state=v1;cloud;0;0;0;;0");
        assert!(format!("{nodes:?}").contains("雲端"), "{size:?}");
        let ids: Vec<String> = keys(&nodes).into_iter().map(|(id, _)| id).collect();
        let small = matches!(size, WidgetSize::Narrow1x2 | WidgetSize::Short2x1);
        let want: &[&str] = if small {
            &["pick"]
        } else {
            &["rescan", "pick"]
        };
        assert_eq!(ids, want, "{size:?}");
    }
}

/// 說明的行數相同時按鈕在同一個位置；多一行補充時整組一起移動，仍然置中。
#[test]
fn the_folder_button_stays_put_in_every_empty_state() {
    for size in SIZES {
        let mut first: [Option<[f32; 4]>; 3] = [None; 3];
        for state in [
            "none",
            "scanning",
            "scanning_long",
            "empty",
            "denied",
            "unreadable",
        ] {
            let config = format!("album_state=v1;{state};0;0;0;;0");
            let prims = drawn(size, &config);
            let found = keys(&prims);
            let lines = prims
                .iter()
                .filter(|p| matches!(p.kind, PrimitiveKind::Text { .. }))
                .count();
            assert_eq!(found.len(), 1, "{size:?} {state}: {found:?}");
            let (id, rect) = &found[0];
            assert_eq!(id, "pick");
            assert!(
                near(*rect, *first[lines].get_or_insert(*rect), 0.5),
                "{size:?} {state}"
            );
            let (width, height) = size.dip_dimensions();
            let pad = if matches!(size, WidgetSize::Narrow1x2 | WidgetSize::Short2x1) {
                10.0
            } else {
                16.0
            };
            let wide = if size.dip_dimensions().0 > 200.0 {
                32.0
            } else {
                30.0
            };
            let want = match size {
                WidgetSize::Short2x1 => [width - pad - 30.0, 21.0, 30.0, 30.0],
                WidgetSize::Narrow1x2 => [pad, height - pad - 30.0, width - pad * 2.0, 30.0],
                WidgetSize::Small2x2 | WidgetSize::Tall2x4 => {
                    [pad, rect[1], width - pad * 2.0, 30.0]
                }
                _ => [(width - 132.0) / 2.0, rect[1], 132.0, wide],
            };
            assert!(near(*rect, want, 1.0), "{size:?} {state} {rect:?} {want:?}");
            // 圖示上方與按鈕下方的留白相同
            if !size.is_slim() {
                let icon = prims.iter().find(|p| {
                    matches!(&p.kind, PrimitiveKind::Image { asset_id, .. }
                        if asset_id.starts_with("icon:"))
                });
                let above = icon.expect("icon").y;
                let below = height - rect[1] - rect[3];
                assert!(
                    (above - below).abs() < 1.0,
                    "{size:?} {state} {above} {below}"
                );
            }
        }
        let missing = keys(&drawn(size, "album_state=v1;missing;0;0;0;;0"));
        let retry = missing.iter().any(|(id, _)| id == "rescan");
        let small = matches!(size, WidgetSize::Narrow1x2 | WidgetSize::Short2x1);
        assert_eq!(retry, !small, "{size:?}");
    }
}

#[test]
fn tall_cards_keep_the_button_right_under_the_text() {
    for size in [
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        for state in ["none", "empty", "missing", "denied", "unreadable", "cloud"] {
            let prims = drawn(size, &format!("album_state=v1;{state};0;0;0;;0"));
            let text = prims.iter().filter_map(|p| match &p.kind {
                PrimitiveKind::Text { .. } => Some(p.y + p.height),
                _ => None,
            });
            let gap = keys(&prims)[0].1[1] - text.fold(0.0, f32::max);
            assert!((gap - 6.0).abs() < 1.0, "{size:?} {state}: {gap}");
        }
    }
}

#[test]
fn photo_cells_match_the_design() {
    let cells = |size: WidgetSize, config: &str| -> Vec<(usize, bool, bool, [f32; 4])> {
        drawn(size, config)
            .iter()
            .filter_map(|p| match &p.kind {
                PrimitiveKind::Image { asset_id, .. } => {
                    let asset = PhotoAsset::parse(asset_id)?;
                    let rect = [p.x, p.y, p.width, p.height];
                    Some((asset.slot, asset.shade, asset.probe, rect))
                }
                _ => None,
            })
            .collect()
    };
    for size in SIZES {
        let (w, h) = size.dip_dimensions();
        let ok = "album_state=v1;ok;1;9;0;2024-05-03;0";
        let single = cells(size, &format!("layout=single\n{ok}"));
        assert_eq!(single, [(0, false, false, [0.0, 0.0, w, h])], "{size:?}");
        // 只有一張照片時拼貼也只畫一張
        let one = cells(size, "album_state=v1;ok;1;1;0;2024-05-03;0");
        assert_eq!(one, single, "{size:?}");
        let grid = cells(size, &format!("show_date=true\n{ok}"));
        assert_eq!(grid.len(), collage(size).len().max(1), "{size:?}");
        for (i, (slot, shade, probe, rect)) in grid.iter().enumerate() {
            assert_eq!(*slot, i);
            let has_caption = !matches!(size, WidgetSize::Narrow1x2 | WidgetSize::Short2x1);
            assert_eq!((*shade, *probe), (i == 0 && has_caption, false));
            if let Some((x, y, cw, ch)) = collage(size).get(i) {
                assert_eq!(*rect, [*x, *y, *cw, *ch]);
            }
        }
        // 讀取中先回報同樣的格子，但不畫東西
        let probe = cells(size, "album_state=v1;scanning;0;0;0;;0");
        assert!(probe.iter().all(|c| c.2));
        let rects = |c: &[(usize, bool, bool, [f32; 4])]| c.iter().map(|c| c.3).collect::<Vec<_>>();
        assert_eq!(rects(&probe), rects(&grid), "{size:?}");
    }
}

#[test]
fn state_and_dates_are_read_strictly() {
    let state = AlbumState::parse("v1;ok;3;20;1;2024-05-03;2").expect("state");
    assert_eq!(state.phase, Phase::Ok);
    assert!(state.paused && state.shows_photos());
    assert_eq!(state.date.as_deref(), Some("2024 年 5 月 3 日"));
    assert_eq!(
        AlbumState::parse("v1;ok;3;20;1;;0").and_then(|s| s.date),
        None
    );
    for bad in ["", "v2;ok;1;1;0;;0", "v1;what;1;1;0;;0", "v1;ok"] {
        assert_eq!(AlbumState::parse(bad), None, "{bad}");
    }
    // 沒有狀態時只有圖示，沒有按鈕
    assert!(SIZES.iter().all(|size| keys(&drawn(*size, "")).is_empty()));
}

#[test]
fn the_caption_sits_at_the_bottom_left_and_clears_the_keys() {
    for size in SIZES.into_iter().filter(|size| !size.is_slim()) {
        for (layout, total) in [("collage", 9), ("collage", 1), ("single", 9)] {
            let prims = drawn(
                size,
                &format!(
                    "layout={layout}\nshow_date=true\nalbum_state=v1;ok;1;{total};1;2023-11-18;0"
                ),
            );
            let caption = prims
                .iter()
                .find(|p| matches!(&p.kind, PrimitiveKind::Text { .. }))
                .expect("caption");
            let first = collage(size).first();
            let bottom = match first {
                Some((_, y, _, h)) if layout == "collage" && total > 1 => y + h,
                _ => size.dip_dimensions().1,
            };
            assert!((caption.x - 14.0).abs() < 0.5, "{size:?} {caption:?}");
            assert!(
                (caption.y + caption.height - (bottom - 12.0)).abs() < 1.0,
                "{size:?} {layout} {total} {caption:?}"
            );
            for (id, [_, y, _, h]) in keys(&prims) {
                assert!(y + h + 8.0 <= caption.y, "{size:?} {id}");
            }
        }
    }
}

#[test]
fn manifest_keeps_the_folder_on_the_host() {
    let manifest = WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("valid");
    let private: Vec<&str> = manifest
        .config
        .iter()
        .filter(|f| f.host_only)
        .map(|f| f.key.as_str())
        .collect();
    assert_eq!(private, ["folder", "album_cursor", "album_scan"]);
    assert_eq!(manifest.permissions.network_http, [""; 0]);
    let values = manifest.default_config_map();
    assert_eq!(manifest.menu_actions(&values).len(), 5);
    let page = manifest.actions.iter().filter(|a| a.shown_in_manager());
    assert_eq!(page.map(|a| a.id.as_str()).collect::<Vec<_>>(), ["rescan"]);
    assert_eq!(manifest.menu_settings(&values).len(), 1);
}
