use deskkit_sdk::{FlatNodeKind, ThemeMode};

use super::*;

#[test]
fn adds_toggles_and_clears_notes_items() {
    let mut w = TodoMode::default();
    assert!(w.on_init("[ ] 買牛奶\n[x] 寄信").is_ok());
    assert_eq!(w.len(), 2);

    assert!(w.on_action_with_payload("add_item", Some("完成 DeskKit 壓測")));
    assert_eq!(w.len(), 3);

    assert!(w.on_action("toggle:0"));
    assert!(w.on_action("clear_done"));
    assert_eq!(w.len(), 1);
    assert!(w.serialize_items().contains("買牛奶"));

    let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
    assert!(matches!(w.on_render(&ctx), UiNode::VStack { .. }));
}

#[test]
fn cloud_items_merge_after_local_and_toggle_writes_back() {
    let mut w = TodoMode::default();
    let config = concat!(
        "[ ] 買牛奶\n",
        "todo_account_state=v1;g=connected;m=pending;a=none\n",
        "todo_state=v1;st=ok;at=1700000000;t=g~abc123~0~買蛋;t=m~xyz789~1~寄信",
    );
    assert!(w.on_init(config).is_ok());
    // 本機項目在前、雲端項目在後；雲端項目的完成狀態以線路為準
    assert_eq!(w.len(), 3);
    assert_eq!(w.items[0].text, "買牛奶");
    assert!(w.items[0].cloud.is_none());
    assert_eq!(w.items[1].text, "買蛋");
    assert_eq!(
        w.items[1].cloud,
        Some((TodoSource::Google, "abc123".to_string()))
    );
    assert!(!w.items[1].done);
    assert!(w.items[2].done);
    // 帳號連結狀態解析
    assert_eq!(w.accounts.google, AccountLink::Connected);
    assert_eq!(w.accounts.microsoft, AccountLink::Pending);
    assert_eq!(w.accounts.apple, AccountLink::None);
    // 雲端項目勾選：本地翻轉完成狀態（回寫由 host_open_uri 發出）
    assert!(w.on_action("toggle:1"));
    assert!(w.items[1].done);
    // 雲端項目不寫入筆記持久化內容
    assert!(w.serialize_items().contains("買牛奶"));
    assert!(!w.serialize_items().contains("買蛋"));
    // 其他 Manifest 設定行不影響清單內容
    let mut w2 = TodoMode::default();
    assert!(
        w2.on_init("[ ] 買牛奶\ngoogle_client_id=abc.apps.googleusercontent.com\napple_id=someone@icloud.com\n")
            .is_ok()
    );
    assert_eq!(w2.len(), 1);
    assert_eq!(w2.items[0].text, "買牛奶");
}

#[test]
fn cloud_caption_shows_message_or_connected_accounts() {
    let render_large = |w: &TodoMode| {
        w.on_render(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.0,
        ))
        .to_flat_nodes()
    };
    // 同步訊息優先顯示
    let mut w = TodoMode::default();
    assert!(
        w.on_init("[ ] 買牛奶\ntodo_state=v1;st=err;msg=同步失敗，請稍後再試\n")
            .is_ok()
    );
    assert!(
        texts(&render_large(&w))
            .iter()
            .any(|(t, _)| t == "同步失敗，請稍後再試")
    );
    // 無訊息但有已連結帳號：顯示來源清單
    let mut w2 = TodoMode::default();
    assert!(
        w2.on_init("[ ] 買牛奶\ntodo_account_state=v1;g=connected;m=none;a=connected\n")
            .is_ok()
    );
    assert!(
        texts(&render_large(&w2))
            .iter()
            .any(|(t, _)| t == "雲端同步：Google、iCloud")
    );
    // 無任何雲端狀態：不顯示狀態列
    let mut w3 = TodoMode::default();
    assert!(w3.on_init("[ ] 買牛奶").is_ok());
    assert!(
        !texts(&render_large(&w3))
            .iter()
            .any(|(t, _)| t.starts_with("雲端同步"))
    );
}

#[test]
fn account_message_rendered_until_ttl_expires() {
    let render = |w: &TodoMode| {
        w.on_render(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.0,
        ))
        .to_flat_nodes()
    };
    // 新的帳號訊息優先顯示（例如憑證保存失敗的原因）
    let mut w = TodoMode::default();
    assert!(w
        .on_init(
            "[ ] 買牛奶\ntodo_account_state=v1;g=connected;a=connected;at=1000;msg=iCloud 憑證保存失敗\n"
        )
        .is_ok());
    w.last_timestamp_ms = 1_010_000; // 訊息後 10 秒
    assert!(
        texts(&render(&w))
            .iter()
            .any(|(t, _)| t == "iCloud 憑證保存失敗")
    );
    // 超過 TTL（150 秒）後退回已連結帳號清單
    w.last_timestamp_ms = 1_200_000;
    let shown = texts(&render(&w));
    assert!(!shown.iter().any(|(t, _)| t == "iCloud 憑證保存失敗"));
    assert!(shown.iter().any(|(t, _)| t == "雲端同步：Google、iCloud"));
    // 下一次沒有附訊息的狀態推送：舊訊息失效
    let mut w2 = TodoMode::default();
    assert!(
        w2.on_init("[ ] 買牛奶\ntodo_account_state=v1;g=connected;at=1000;msg=需要重新連結\n")
            .is_ok()
    );
    w2.last_timestamp_ms = 1_000_000;
    assert!(texts(&render(&w2)).iter().any(|(t, _)| t == "需要重新連結"));
    assert!(
        w2.on_config_changed("todo_account_state=v1;g=connected\n")
            .is_ok()
    );
    assert!(!texts(&render(&w2)).iter().any(|(t, _)| t == "需要重新連結"));
}

#[test]
fn todo_host_actions_forward_to_host() {
    let mut w = TodoMode::default();
    assert!(w.on_action("sync_todo"));
    assert!(w.on_action("connect_google"));
    assert!(w.on_action("disconnect_google"));
    assert!(w.on_action("connect_microsoft"));
    assert!(w.on_action("disconnect_microsoft"));
    assert!(w.on_action("disconnect_apple"));
    assert!(!w.on_action("unknown_action"));
}

#[test]
fn empty_list_says_so_at_every_size() {
    // 從沒存過的新清單是空的：標題、「+」與一行「沒有待辦事項」
    let mut empty = TodoMode::default();
    assert!(empty.on_init("mode=todo").is_ok());
    assert!(empty.is_empty());
    for size in [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        let flat = empty.on_render(&ctx).to_flat_nodes();
        assert!(flat.iter().any(
            |n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == ADD_ACTION)
        ));
        assert!(
            !flat
                .iter()
                .any(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. })),
            "{size:?}"
        );
        let all = texts(&flat);
        assert_eq!(all[0].0, TITLE);
        let said = all.iter().filter(|(t, _)| t == "沒有待辦事項").count();
        assert_eq!(said, 1, "{size:?}");
        // 沒有項目就沒有數字，也不畫代表完成的綠色勾勾
        assert!(
            all.iter()
                .all(|(t, _)| !t.contains(|c: char| c.is_ascii_digit())),
            "{size:?} {all:?}"
        );
        assert!(all.iter().all(|(_, c)| *c != SemanticColor::Success));
    }
}

/// 清單有項目時（不論是否全部完成）各尺寸都照列，不以完成插圖取代清單。
#[test]
fn finished_items_stay_listed_and_can_be_unchecked() {
    let mut w = TodoMode::default();
    for (lines, count) in [
        ("[x] 寄信\n[x] 買牛奶", 2),
        ("[x] 一\n[x] 二\n[x] 三", 3),
        ("[x] 寄信\n[ ] 買牛奶", 2),
    ] {
        assert!(w.on_init(lines).is_ok());
        for size in SIZES {
            assert_eq!(toggles(&w, size), count, "{lines:?} {size:?}");
            let flat = w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0));
            assert!(
                !flat
                    .iter()
                    .any(|n| matches!(&n.kind, FlatNodeKind::Image { .. })),
                "{lines:?} {size:?}"
            );
        }
    }
}

#[test]
fn layout_follows_the_setting_and_the_card_switch_survives_other_changes() {
    let mut w = TodoMode::default();
    assert!(w.on_init("mode=todo\ntodo_layout=grid\n[ ] 買牛奶").is_ok());
    assert_eq!(w.style, NotesStyle::CompactGrid);
    assert_eq!(w.items.len(), 1, "設定行不是待辦內容");
    // 卡片上切換過的樣式：其他設定更新時保留
    assert!(w.on_action("cycle_style"));
    assert_eq!(w.style, NotesStyle::FocusTop);
    assert!(w.on_config_changed("mode=todo\ntodo_layout=grid").is_ok());
    assert_eq!(w.style, NotesStyle::FocusTop);
    // 在設定頁選了別的樣式：以設定為準
    for (value, style) in [
        ("checklist", NotesStyle::Checklist),
        ("focus", NotesStyle::FocusTop),
        ("unknown", NotesStyle::Checklist),
    ] {
        let config = format!("todo_layout={value}");
        assert!(w.on_config_changed(&config).is_ok());
        assert_eq!(w.style, style, "{value}");
    }
    // 舊設定沒有這個鍵：維持預設的清單
    let mut old = TodoMode::default();
    assert!(old.on_init("mode=todo").is_ok());
    assert_eq!(old.style, NotesStyle::Checklist);
}

#[test]
fn empty_state_illustration_only_when_nothing_is_listed() {
    let mut w = TodoMode::default();
    assert!(w.on_init("[x] 寄信\n[x] 買牛奶").is_ok());
    // 「只看未完成」樣式下全部完成：清單沒有可列出的項目，卡片中央顯示「全部完成」
    assert!(w.on_action("cycle_style"));
    assert!(w.on_action("cycle_style"));
    assert_eq!(w.style, NotesStyle::FocusTop);
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        let flat = w
            .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes();
        let all = texts(&flat);
        assert!(all.iter().any(|(t, _)| t == "全部完成"), "{size:?}");
        assert!(!all.iter().any(|(t, _)| t == "寄信"), "{size:?}");
    }
    // 清單為空：灰色圖示與「沒有待辦事項」，不是完成插圖
    let mut empty = TodoMode::default();
    assert!(empty.on_config_changed("").is_ok());
    let flat = empty
        .on_render(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.0,
        ))
        .to_flat_nodes();
    assert!(
        !flat
            .iter()
            .any(|n| matches!(&n.kind, FlatNodeKind::Image { asset_id, .. } if asset_id.starts_with("icon:check:")))
    );
    assert!(texts(&flat).iter().any(|(t, _)| t == "沒有待辦事項"));
}

fn texts(flat: &[FlatUiNode]) -> Vec<(String, SemanticColor)> {
    flat.iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::Text { content, color, .. } => Some((content.clone(), *color)),
            _ => None,
        })
        .collect()
}

fn actions(flat: &[FlatUiNode]) -> Vec<String> {
    flat.iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::Button { action_id, .. } => Some(action_id.clone()),
            _ => None,
        })
        .collect()
}

const SIZES: [WidgetSize; 4] = [
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];

fn with_items(count: usize) -> TodoMode {
    let mut w = TodoMode::default();
    let lines: Vec<String> = (1..=count).map(|i| format!("[ ] 項目 {i}")).collect();
    assert!(w.on_config_changed(&lines.join("\n")).is_ok());
    w
}

fn toggles(w: &TodoMode, size: WidgetSize) -> usize {
    let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
    actions(&w.on_render_flat(&ctx))
        .iter()
        .filter(|a| a.starts_with("toggle:"))
        .count()
}

/// 舊套件 KV `notes_v1` 的內容可讀，清空過的清單重新載入後仍是空的。
#[test]
fn legacy_kv_content_round_trips_and_an_emptied_list_stays_empty() {
    let mut w = TodoMode::default();
    w.restore_items("[ ] 買牛奶\n[x] 寄信\n[X] 繳電費");
    assert_eq!(w.len(), 3);
    assert_eq!(w.serialize_items(), "[ ] 買牛奶\n[x] 寄信\n[x] 繳電費");
    // 逐項刪到空、重新啟動：存下的是空字串，不是「沒有存過」
    w.items.clear();
    let saved = w.serialize_items();
    assert_eq!(saved, "");
    let mut w = TodoMode::default();
    w.restore_items(&saved);
    // 主程式存進設定檔的也是空的 notes_raw
    w.apply_config("mode=todo\nnotes_raw=");
    w.apply_config("mode=todo\ngoogle_client_id=\ndisplay_style=ring_focus");
    assert!(w.is_empty());
}

#[test]
fn every_item_is_listed_or_counted() {
    for (size, cap) in SIZES.into_iter().zip([3, 3, 7, 7]) {
        for count in 1..=12 {
            let w = with_items(count);
            let shown = toggles(&w, size);
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let hidden: usize = texts(&w.on_render_flat(&ctx))
                .iter()
                .find_map(|(t, _)| t.strip_prefix("還有 ")?.strip_suffix(" 項")?.parse().ok())
                .unwrap_or(0);
            assert_eq!(shown + hidden, count, "{size:?}");
            assert_eq!(hidden == 0, count <= cap, "{size:?} {count}");
        }
    }
}

fn styled(style: NotesStyle, pending: usize, done: usize) -> TodoMode {
    let mut w = with_items(pending + done);
    for item in w.items.iter_mut().skip(pending) {
        item.done = true;
    }
    w.style = style;
    w
}

/// 勾選鈕分成幾欄並排（同一列裡有幾個子節點各自含有勾選鈕）。
fn list_columns(node: &UiNode) -> usize {
    let children = match node {
        UiNode::VStack { children, .. }
        | UiNode::HStack { children, .. }
        | UiNode::Grid { children, .. } => children,
        UiNode::Button { action_id, .. } => {
            return usize::from(action_id.starts_with("toggle:"));
        }
        UiNode::Sized { node, .. } => return list_columns(node),
        _ => return 0,
    };
    let counts = children.iter().map(list_columns);
    if matches!(node, UiNode::HStack { .. }) {
        counts.sum()
    } else {
        counts.max().unwrap_or(0)
    }
}

/// 設定頁提供的三種樣式在每個尺寸都看得出差別，項目多寡都一樣。
#[test]
fn styles_differ_at_every_size_where_they_are_offered() {
    for size in SIZES {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        for (pending, done) in [(2, 0), (2, 1), (3, 0), (4, 2), (9, 3), (12, 0)] {
            let [list, grid, focus] = [
                NotesStyle::Checklist,
                NotesStyle::CompactGrid,
                NotesStyle::FocusTop,
            ]
            .map(|style| styled(style, pending, done).on_render(&ctx));
            let at = format!("{size:?} {pending}+{done}");
            assert_eq!(list_columns(&list), 1, "{at}");
            assert_eq!(list_columns(&focus), 1, "{at}");
            // 2×2 放不下兩欄：設定頁的說明寫明以一欄顯示
            let two = usize::from(size != WidgetSize::Small2x2) + 1;
            assert_eq!(list_columns(&grid), two, "{at}");
            // 只有「焦點」把待完成的數量放在卡面上，而且不列已完成的項目
            let has_count = |node: &UiNode| {
                (texts(&node.to_flat_nodes()).iter()).any(|(t, _)| *t == pending.to_string())
            };
            assert!(
                has_count(&focus) && !has_count(&list) && !has_count(&grid),
                "{at}"
            );
            let shown = texts(&focus.to_flat_nodes());
            let finished = |t: &str| (pending + 1..=12).any(|i| t == format!("項目 {i}"));
            assert!(!shown.iter().any(|(t, _)| finished(t)), "{at}");
        }
    }
}

/// 雙欄左右平均，放不下的項目仍計入「還有 N 項」。
#[test]
fn two_columns_are_balanced_and_count_the_rest() {
    let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
    for (count, shown, more) in [(3, 3, None), (6, 6, None), (9, 5, Some("還有 4 項"))] {
        let w = styled(NotesStyle::CompactGrid, count, 0);
        assert_eq!(toggles(&w, WidgetSize::Medium4x2), shown);
        let all = texts(&w.on_render_flat(&ctx));
        let rest = all.iter().find(|(t, _)| t.starts_with("還有"));
        assert_eq!(rest.map(|(t, _)| t.as_str()), more);
    }
}

/// 列距固定：項目少時不被拉散，項目多時整份清單仍放得進可用高度。
#[test]
fn row_spacing_is_capped_and_always_fits() {
    assert!((row_gap(3, TALL_LIST_HEIGHT) - MAX_ROW_GAP).abs() < f32::EPSILON);
    // 雲端狀態佔用高度時，清單同時少一列（見 `tall_rows`）
    for (rows, height) in [
        (5_u8, TALL_LIST_HEIGHT - PROGRESS_HEIGHT),
        (7, TALL_LIST_HEIGHT),
        (6, TALL_LIST_HEIGHT - CLOUD_HEIGHT),
        (4, TALL_LIST_HEIGHT - CLOUD_HEIGHT - PROGRESS_HEIGHT),
    ] {
        let breaks = f32::from(rows) - 1.0;
        let gap = row_gap(usize::from(rows), height);
        let used = f32::from(rows) * ROW_HEIGHT + breaks * (1.0 + 2.0 * gap);
        assert!(used <= height + 0.1, "{rows} {height} {used}");
    }
    assert!(row_gap(1, 100.0).abs() < f32::EPSILON);
}

#[test]
fn cloud_sync_is_requested_at_most_once_a_minute() {
    let mut w = TodoMode::default();
    assert!(!w.sync_due(0));
    assert!(w.on_init("todo_account_state=v1;g=connected").is_ok());
    assert!(w.sync_due(1_000));
    assert!(!w.sync_due(2_000));
    assert!(!w.sync_due(60_999));
    assert!(w.sync_due(61_000));
}

/// 長文字原樣交給排版引擎省略，且字級不低於正文下限。
#[test]
fn long_items_are_not_cut_by_the_widget() {
    let long = "整理季度資安稽核報告並寄給客戶窗口確認後續時程與出席名單";
    let mut w = TodoMode::default();
    assert!(w.on_config_changed(&format!("[ ] {long}")).is_ok());
    for size in SIZES {
        let flat = w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0));
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, size, ellipsis: true, .. }
                if content == long && *size >= 13.0
        )));
    }
}

/// 小尺寸只在有訊息時才讓出一行；一般的已連結狀態不佔空間。
#[test]
fn small_sizes_only_give_up_a_row_for_messages() {
    let mut w = with_items(3);
    assert!(
        w.on_config_changed("todo_account_state=v1;g=connected")
            .is_ok()
    );
    assert_eq!(toggles(&w, WidgetSize::Small2x2), 3);
    assert!(
        w.on_config_changed("todo_state=v1;st=err;msg=同步失敗")
            .is_ok()
    );
    assert_eq!(toggles(&w, WidgetSize::Small2x2), 1);
}

/// 本機待辦超過上限時不刪除任何一項：載入全部保留、存回同樣的內容，新增的則拒絕並說明。
#[test]
fn a_full_list_refuses_new_items_and_never_drops_old_ones() {
    let lines = |count: usize| -> String {
        (1..=count)
            .map(|i| format!("[ ] 項目 {i}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // 第 13 項與其後的項目照常加入（舊版會擠掉最後一項）
    let mut w = TodoMode::default();
    assert!(w.on_config_changed(&lines(12)).is_ok());
    assert!(w.on_action_with_payload("add_item", Some("第十三項")));
    assert_eq!(w.len(), 13);
    assert!(w.serialize_items().ends_with("[ ] 項目 12"));

    for count in [MAX_LOCAL_ITEMS, MAX_LOCAL_ITEMS + 50] {
        // 從設定與從 KV 載入都保留全部
        let mut w = TodoMode::default();
        w.restore_items(&lines(count));
        assert_eq!(w.serialize_items(), lines(count));
        let config = format!("{}\ntodo_state=v1;st=ok;t=g~abc~0~買蛋", lines(count));
        assert!(w.on_config_changed(&config).is_ok());
        assert_eq!(w.serialize_items(), lines(count));
        assert_eq!(w.len(), count + 1);
        // 新增的兩個入口都拒絕，畫面要重繪並說明；雲端項目也還在
        for action in ["add_item", "add_note"] {
            assert!(w.on_action_with_payload(action, Some("新的一項")));
            assert_eq!(w.serialize_items(), lines(count));
            assert_eq!(w.len(), count + 1);
        }
        for size in [WidgetSize::Small2x2, WidgetSize::Large4x4] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let all = texts(&w.on_render_flat(&ctx));
            assert!(all.iter().any(|(t, _)| t == FULL_NOTICE), "{size:?}");
        }
        // 勾選與存檔仍是完整的清單
        assert!(w.on_action("toggle:0"));
        assert_eq!(w.serialize_items().lines().count(), count);
    }
}

/// 雲端待辦不佔本機名額；清出空間後可以再新增，說明隨之消失。
#[test]
fn room_counts_local_items_only_and_returns_after_clearing() {
    let mut w = TodoMode::default();
    let cloud: Vec<String> = (0..60).map(|i| format!("t=g~h{i}~0~雲端 {i}")).collect();
    let local = vec!["[ ] 本機"; MAX_LOCAL_ITEMS - 1].join("\n");
    let config = format!("{local}\ntodo_state=v1;st=ok;{}", cloud.join(";"));
    assert!(w.on_config_changed(&config).is_ok());
    assert!(w.on_action_with_payload("add_item", Some("最後一項")));
    assert_eq!(w.cloud_message(), None);
    assert!(w.on_action_with_payload("add_item", Some("放不下")));
    assert_eq!(w.cloud_message(), Some(FULL_NOTICE));
    assert_eq!(w.len(), MAX_LOCAL_ITEMS + 60);
    assert!(w.on_action("toggle:0"));
    assert!(w.on_action("clear_done"));
    assert_eq!(w.cloud_message(), None);
    assert!(w.on_action_with_payload("add_item", Some("放得下")));
    assert_eq!(w.len(), MAX_LOCAL_ITEMS + 60);
    // 說明過一段時間自動消失並重繪一次
    assert!(w.on_action_with_payload("add_item", Some("放不下")));
    assert!(!w.on_wakeup(FULL_NOTICE_MS - 1));
    assert!(w.on_wakeup(FULL_NOTICE_MS));
    assert_eq!(w.cloud_message(), None);
}

/// 整份清單的長度不超過宿主接受的儲存動作（16 KiB）：沒存進設定的項目下次啟動會消失。
#[test]
fn long_items_are_refused_before_the_host_rejects_the_save() {
    let mut w = TodoMode::default();
    let long = "字".repeat(1_000);
    while w.on_action_with_payload("add_item", Some(&long)) && w.cloud_message().is_none() {}
    assert_eq!(w.cloud_message(), Some(FULL_NOTICE));
    let saved = w.serialize_items();
    assert_eq!(saved.lines().count(), 5);
    assert!("deskkit-action://notes/save\n".len() + saved.len() <= 16 * 1024);
}
