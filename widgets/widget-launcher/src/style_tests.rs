//! 資料夾與海報風格的測試。

use deskkit_sdk::ThemeMode;
use deskkit_sdk::notify_stub::take_open_uri_calls;
use std::fmt::Write as _;

use deskkit_sdk::poster_tile::PosterTile;

use super::*;

fn widget(style: &str, count: usize) -> LauncherWidget {
    let mut config = format!("display_style={style}");
    for i in 1..=count {
        let _ = write!(config, "\nitem_{i}=App {i} | C:\\Apps\\app{i}.exe");
    }
    let mut widget = LauncherWidget::default();
    widget.on_init(&config).expect("init");
    let _ = take_open_uri_calls();
    widget
}

/// 每顆按鈕的動作與圖示。
fn buttons(w: &LauncherWidget, size: WidgetSize) -> Vec<(String, String)> {
    w.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
        .to_flat_nodes()
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Button {
                action_id, icon, ..
            } => Some((action_id, icon.unwrap_or_default())),
            _ => None,
        })
        .collect()
}

fn opens(w: &LauncherWidget, size: WidgetSize) -> usize {
    let slots: std::collections::BTreeSet<_> = buttons(w, size)
        .iter()
        .filter_map(|(id, _)| launcher::slot_of_open_tile(id))
        .collect();
    slots.len()
}

fn has(w: &LauncherWidget, size: WidgetSize, action: &str) -> bool {
    buttons(w, size).iter().any(|(id, _)| id == action)
}

#[test]
fn a_folder_opens_shows_every_item_and_closes_again() {
    for size in WidgetSize::ALL {
        let mut w = widget("folder", 14);
        let open = if matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) {
            "folder_group:0"
        } else {
            folder::TOGGLE_ACTION_ID
        };
        assert!(has(&w, size, open), "{size:?}");
        assert!(w.on_action(open));
        // 翻完每一頁，全部的項目都看得到
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..14 {
            for (id, _) in buttons(&w, size) {
                seen.extend(launcher::slot_of_open_tile(&id));
            }
            w.on_action(folder::NEXT_ACTION_ID);
        }
        assert_eq!(seen.len(), 14, "{size:?}");
        assert!(w.on_action(folder::TOGGLE_ACTION_ID));
        assert!(!w.folder_open);
    }
}

#[test]
fn large_cards_show_one_folder_per_kind() {
    let mut w = LauncherWidget::default();
    w.on_init(
        "display_style=folder\nitem_1=A | C:\\Apps\\a.exe\nitem_2=B | https://example.com\n\
         item_3=C | C:\\Work\\\nitem_4=D | C:\\Work\\d.pdf",
    )
    .expect("init");
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        for at in 0..4 {
            assert!(has(&w, size, &format!("folder_group:{at}")), "{size:?}");
        }
    }
    let titles: Vec<&str> = w.folder_groups().iter().map(|g| g.title).collect();
    assert_eq!(titles, ["App 與捷徑", "網站", "資料夾", "文件"]);
    assert!(w.on_action("folder_group:1"));
    let shown: Vec<_> = buttons(&w, WidgetSize::Large4x4)
        .iter()
        .filter_map(|(id, _)| launcher::slot_of_open_tile(id))
        .collect();
    assert_eq!(shown, [2]);
    assert!(take_open_uri_calls().is_empty(), "打開資料夾不會開啟項目");
}

/// 6×4 沒有開啟紀錄時不留一欄空白。
#[test]
fn the_recent_column_only_appears_with_a_record() {
    let shown = |w: &LauncherWidget| {
        w.on_render(&FrameContext::for_size(
            WidgetSize::XLarge6x4,
            ThemeMode::Dark,
            1.0,
        ))
        .to_flat_nodes()
        .iter()
        .any(|n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "最近開過"))
    };
    let mut w = widget("folder", 6);
    assert!(!shown(&w));
    w.on_action("open:4");
    assert!(shown(&w));
}

#[test]
fn opening_from_a_folder_or_poster_asks_for_that_item_only() {
    for style in ["folder", "posters"] {
        let mut w = widget(style, 6);
        w.folder_open = true;
        w.on_action("open:3");
        assert_eq!(
            take_open_uri_calls(),
            ["deskkit-action://launcher/open?slot=3"]
        );
        assert_eq!(w.recents(4).len(), 1, "{style}");
    }
    // 原本的兩種顯示方式不記錄開啟時間
    for style in ["icons", "list"] {
        let mut w = widget(style, 6);
        w.on_action("open:3");
        assert!(w.recents(4).is_empty(), "{style}");
    }
}

#[test]
fn posters_are_portrait_and_every_item_can_be_reached() {
    for size in WidgetSize::ALL {
        let mut w = widget("posters", 11);
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..11 {
            for (id, icon) in buttons(&w, size) {
                let Some(slot) = launcher::slot_of_open_tile(&id) else {
                    continue;
                };
                seen.insert(slot);
                if let Some(poster) = PosterTile::parse(&icon) {
                    let square = size == WidgetSize::Short2x1;
                    assert!(square || poster.height > poster.width, "{size:?} {icon}");
                }
            }
            w.on_action(folder::NEXT_ACTION_ID);
        }
        // 最小的兩種只放最前面幾項
        if !size.is_slim() {
            assert_eq!(seen.len(), 11, "{size:?}");
        }
        assert!(opens(&w, size) > 0);
    }
}

#[test]
fn changing_a_poster_never_opens_the_item() {
    for size in WidgetSize::ALL {
        let mut w = widget("posters", 5);
        assert!(w.on_action(posters::EDIT_ACTION_ID));
        assert!(has(&w, size, posters::EDIT_ACTION_ID), "{size:?}：可以取消");
        assert!(w.on_action("open:2"));
        assert_eq!(
            take_open_uri_calls(),
            ["deskkit-action://launcher/poster?slot=2"]
        );
        assert!(!w.poster_editing);
        assert_eq!(w.recents(4).len(), 0);
    }
}

#[test]
fn the_recent_row_only_appears_with_a_real_record() {
    let shown = |w: &LauncherWidget| {
        w.on_render(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.0,
        ))
        .to_flat_nodes()
        .iter()
        .any(|n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "最近玩過"))
    };
    let mut w = widget("posters", 6);
    assert!(!shown(&w));
    w.on_action("open:4");
    assert!(shown(&w));
}

#[test]
fn settings_never_open_anything() {
    let _ = take_open_uri_calls();
    let mut w = widget("posters", 3);
    w.on_config_changed(
        "display_style=posters\nitem_1=C:\\Apps\\a.exe\nopen:1=true\nposter_reload=true\nposters=1*C:\\x.png",
    )
    .expect("config");
    let _ = buttons(&w, WidgetSize::Large4x4);
    assert_eq!(take_open_uri_calls(), [""; 0]);
}

/// 一頁放得下的項目不會被分頁；項目越多圖示不會變大。
#[test]
fn an_open_folder_fits_its_items_and_shrinks_icons_as_they_grow() {
    for (wide, most) in [(false, 16), (true, 24)] {
        let mut before = u8::MAX;
        for items in 0..=most {
            let (columns, rows, side, _) = folder::open_grid(items, wide);
            assert!(usize::from(columns) * usize::from(rows) >= items, "{items}");
            assert!(side <= before, "{items}");
            before = side;
        }
    }
}
