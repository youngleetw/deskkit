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
    // 清單的一列有圖示與整列兩顆鍵，開啟的是同一項
    let shown: std::collections::BTreeSet<_> = buttons(&w, WidgetSize::Large4x4)
        .iter()
        .filter_map(|(id, _)| launcher::slot_of_open_tile(id))
        .collect();
    assert_eq!(shown.into_iter().collect::<Vec<_>>(), [2]);
    assert!(take_open_uri_calls().is_empty(), "打開資料夾不會開啟項目");
}

/// 沒有開啟紀錄時不留空白的「最近開過」；圖示用到一半以上的列時也沒有位置。
#[test]
fn the_recent_section_only_appears_with_a_record() {
    let shown = |w: &LauncherWidget, size| {
        w.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .iter()
            .any(|n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "最近開過"))
    };
    for (style, size) in [
        ("folder", WidgetSize::XLarge6x4),
        ("icons", WidgetSize::Large4x4),
        ("icons", WidgetSize::XLarge6x4),
        ("list", WidgetSize::XLarge6x4),
        ("posters", WidgetSize::Large4x4),
    ] {
        let mut w = widget(style, 6);
        assert!(!shown(&w, size), "{style}");
        w.on_action("open:4");
        assert!(shown(&w, size), "{style}");
    }
    let mut full = widget("icons", 12);
    full.on_action("open:4");
    assert!(!shown(&full, WidgetSize::Large4x4));
}

/// 「新增」一律緊接在最後一項後面，剛好排滿整列時也不會孤立在角落。
#[test]
fn the_add_tile_always_follows_the_last_item() {
    for (size, count) in [
        (WidgetSize::Large4x4, 12),
        (WidgetSize::Large4x4, 11),
        (WidgetSize::XLarge6x4, 6),
        (WidgetSize::Tall2x4, 6),
    ] {
        let all = buttons(&widget("icons", count), size);
        let add = all.iter().position(|(id, _)| id == crate::ADD_ACTION_ID);
        assert_eq!(add, Some(count), "{size:?}");
        assert_ne!(all[count].1, "plus", "{size:?}");
    }
}

/// 6×4 清單一欄放得下就不分欄，放不下時先用兩欄。
#[test]
fn wide_lists_use_as_few_columns_as_possible() {
    for (count, dividers) in [(5, 0), (12, 1), (20, 2)] {
        let ctx = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let lines = widget("list", count)
            .on_render_flat(&ctx)
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::Divider { .. }))
            .count();
        assert_eq!(lines, dividers, "{count}");
    }
}

#[test]
fn opening_from_a_folder_or_poster_asks_for_that_item_only() {
    for style in ["icons", "list", "folder", "posters"] {
        let mut w = widget(style, 6);
        w.folder_open = true;
        w.on_action("open:3");
        assert_eq!(
            take_open_uri_calls(),
            ["deskkit-action://launcher/open?slot=3"]
        );
        assert_eq!(w.recents(4).len(), 1, "{style}");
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

/// 一頁放得下的項目不會被分頁：先是清單，再來是圖示格。
#[test]
fn an_open_folder_fits_its_items() {
    for (wide, listed, most) in [(false, 10, 16), (true, 15, 24)] {
        for items in 0..=most {
            let columns = folder::open_list(items, wide);
            assert_eq!(columns.is_some(), items <= listed, "{items}");
            let (columns, rows, ..) = folder::open_grid(items, wide);
            assert!(usize::from(columns) * usize::from(rows) >= items, "{items}");
        }
    }
}

/// 2×2 與 4×2 展開後每個圖示都有名稱，放不下的翻頁，不佔用項目的格子。
#[test]
fn an_open_folder_pages_from_the_title_row() {
    let mut w = widget("folder", 12);
    w.on_action(folder::TOGGLE_ACTION_ID);
    assert_eq!(opens(&w, WidgetSize::Medium4x2), 8);
    assert_eq!(opens(&w, WidgetSize::Small2x2), 4);
    assert!(has(&w, WidgetSize::Small2x2, folder::PREV_ACTION_ID));
    assert!(has(&w, WidgetSize::Medium4x2, folder::NEXT_ACTION_ID));
    w.on_action(folder::NEXT_ACTION_ID);
    assert_eq!(opens(&w, WidgetSize::Medium4x2), 4);
}
