use deskkit_sdk::notify_stub::take_open_uri_calls;
use deskkit_sdk::{FlatNodeKind, ThemeMode, WidgetManifest, card_prompt_uri};

use super::edit::due_label;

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
            .any(|(t, _)| t == "2 個帳號")
    );
    // 無任何雲端狀態：不顯示狀態列
    let mut w3 = TodoMode::default();
    assert!(w3.on_init("[ ] 買牛奶").is_ok());
    assert!(
        !texts(&render_large(&w3))
            .iter()
            .any(|(t, _)| t.contains("帳號") || t.contains("同步"))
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
    assert!(shown.iter().any(|(t, _)| t == "2 個帳號"));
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
    // 從沒存過的新清單是空的：標題、「+」與一行「還沒有待辦」（1×2 與 2×1 沒有標題，寫短句）
    let mut empty = TodoMode::default();
    assert!(empty.on_init("mode=todo").is_ok());
    assert!(empty.is_empty());
    for size in SIZES {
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
        let line = if size.is_slim() {
            "沒有待辦"
        } else {
            assert_eq!(all[0].0, TITLE);
            "還沒有待辦"
        };
        let said = all.iter().filter(|(t, _)| t == line).count();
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

/// 清單有項目時（不論是否全部完成）有標題列的尺寸都照列，不以完成插圖取代清單。
#[test]
fn finished_items_stay_listed_and_can_be_unchecked() {
    let mut w = TodoMode::default();
    for (lines, count) in [
        ("[x] 寄信\n[x] 買牛奶", 2),
        ("[x] 一\n[x] 二\n[x] 三", 3),
        ("[x] 寄信\n[ ] 買牛奶", 2),
    ] {
        assert!(w.on_init(lines).is_ok());
        for size in SIZES.into_iter().filter(|size| !size.is_slim()) {
            assert_eq!(toggles(&w, size), count, "{lines:?} {size:?}");
            // 6×4 的左欄專放未完成的項目：全部完成時寫「全部完成」，已完成的仍在右欄
            if size == WidgetSize::XLarge6x4 && w.open_count() == 0 {
                continue;
            }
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
    for size in SIZES {
        let flat = w
            .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes();
        let all = texts(&flat);
        assert!(all.iter().any(|(t, _)| t == "全部完成"), "{size:?}");
        assert!(!all.iter().any(|(t, _)| t == "寄信"), "{size:?}");
    }
    // 清單為空：灰色圖示與「還沒有待辦」，不是完成插圖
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
    assert!(texts(&flat).iter().any(|(t, _)| t == "還沒有待辦"));
}

fn texts(flat: &[FlatUiNode]) -> Vec<(String, SemanticColor)> {
    flat.iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::Text { content, color, .. } => {
                Some((content.replace("[center]", ""), *color))
            }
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

const SIZES: [WidgetSize; 7] = WidgetSize::ALL;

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

/// 小標題右側「還有 N 項」的總和（一張卡片可能有兩區）。
fn hidden_count(all: &[(String, SemanticColor)]) -> usize {
    all.iter()
        .filter_map(|(t, _)| {
            t.strip_prefix("還有 ")?
                .strip_suffix(" 項")?
                .parse::<usize>()
                .ok()
        })
        .sum()
}

const STYLES: [NotesStyle; 3] = [
    NotesStyle::Checklist,
    NotesStyle::CompactGrid,
    NotesStyle::FocusTop,
];

/// 沒列出來的項目一定計入「還有 N 項」（高兩格為標題的待完成數），不論有沒有紀錄、是哪種樣式。
#[test]
fn every_item_is_listed_or_counted() {
    for size in SIZES.into_iter().filter(|size| !size.is_slim()) {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        for style in STYLES {
            for history in [false, true] {
                for pending in 0..=26 {
                    for done in [0, 1, 4, 12] {
                        let mut w = styled(style, pending, done);
                        if history {
                            seed_week(&mut w);
                        }
                        let shown = toggles(&w, size);
                        let all = texts(&w.on_render_flat(&ctx));
                        let at = format!("{size:?} {style:?} {pending}+{done} {history}");
                        let short = matches!(size, WidgetSize::Small2x2 | WidgetSize::Medium4x2);
                        if style == NotesStyle::FocusTop {
                            // 「焦點」以待完成的數字代替說明，也不列已完成的項目
                            assert!(shown <= pending, "{at}");
                            if !short && pending > 0 {
                                assert_eq!(shown + hidden_count(&all), pending, "{at}");
                            }
                        } else if short {
                            let rows = if size == WidgetSize::Medium4x2
                                && style == NotesStyle::CompactGrid
                            {
                                6
                            } else {
                                3
                            };
                            assert_eq!(shown, (pending + done).min(rows), "{at}");
                            let title = match (pending, done) {
                                (0, 0) => TITLE.to_string(),
                                (0, _) => "全部完成".to_string(),
                                _ => format!("{pending} 項待辦"),
                            };
                            assert_eq!(all[0].0, title, "{at}");
                        } else {
                            assert_eq!(shown + hidden_count(&all), pending + done, "{at}");
                        }
                    }
                }
            }
        }
    }
}

/// 大尺寸列出的項目明顯多於高兩格的卡片。
#[test]
fn large_sizes_list_many_more_items() {
    for (style, large, xlarge) in [
        (NotesStyle::Checklist, 8, 12),
        (NotesStyle::CompactGrid, 14, 14),
    ] {
        let w = styled(style, 20, 6);
        assert!(toggles(&w, WidgetSize::Large4x4) >= large, "{style:?}");
        assert!(toggles(&w, WidgetSize::XLarge6x4) >= xlarge, "{style:?}");
    }
}

/// 2026-12-24 (四) 09:00 UTC。
const NOW_MS: u64 = 1_798_102_800_000;

fn seed_week(w: &mut TodoMode) {
    w.clock.tick(NOW_MS);
    if let Some(today) = w.clock.today() {
        for (ago, count) in [(0, 2), (1, 1), (3, 4)] {
            for _ in 0..count {
                w.log.add(today - ago, 0);
            }
        }
    }
}

/// 最近 7 天只在有紀錄時出現，數字來自實際的勾選。
#[test]
fn week_section_appears_only_with_real_records() {
    let has_week = |w: &TodoMode, size| {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        (texts(&w.on_render_flat(&ctx)).iter()).any(|(t, _)| t.contains("7 天"))
    };
    for style in STYLES {
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let mut w = styled(style, 2, 1);
            w.clock.tick(NOW_MS);
            assert!(!has_week(&w, size), "{size:?} {style:?}");
            assert!(w.on_action("toggle:0"));
            assert!(has_week(&w, size), "{size:?} {style:?}");
            // 取消勾選：紀錄一起收回
            assert!(w.on_action("toggle:0"));
            assert!(!has_week(&w, size), "{size:?} {style:?}");
        }
    }
    // 前幾天完成的項目改回未完成：不扣今天的數字
    let mut w = styled(NotesStyle::Checklist, 1, 1);
    w.clock.tick(NOW_MS);
    assert!(w.on_action("toggle:0"));
    assert!(w.on_action("toggle:1"));
    assert!(has_week(&w, WidgetSize::Large4x4));
    // 還不知道現在時間：不猜日期
    let mut w = with_items(1);
    assert!(w.on_action("toggle:0"));
    w.clock.tick(NOW_MS);
    assert!(!has_week(&w, WidgetSize::Large4x4));
}

/// 清單 6×4：待辦很少、已完成較多時兩欄各半，已完成的長標題一項一行。
#[test]
fn few_open_items_share_the_wide_card_with_finished_ones() {
    let widths = |pending, done| {
        let mut w = styled(NotesStyle::Checklist, pending, done);
        for item in &mut w.items {
            item.text = "整理下半年度跨部門合作專案的會議紀錄並寄給所有與會者確認".to_string();
        }
        let ctx = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let flat = w.on_render_flat(&ctx);
        let finished = texts(&flat)
            .into_iter()
            .filter(|(text, color)| *color == SemanticColor::Secondary && text.contains("年度"))
            .count();
        let half = flat
            .iter()
            .filter(|n| n.style.width_dip.is_some_and(|w| (w - 223.5).abs() < 0.1))
            .count();
        (half, finished)
    };
    assert_eq!(widths(1, 4), (2, 4));
    assert_eq!(widths(3, 3).0, 0);
    assert_eq!(widths(4, 9).0, 0);
}

/// 只連結一個帳號時標題列已寫出來源，每一列不再重複；來自不同帳號時才標。
#[test]
fn accounts_are_named_on_rows_only_when_they_differ() {
    let tags = |second: &str| {
        let mut w = TodoMode::default();
        let rows: Vec<String> = (0..20).map(|i| format!("[ ] 本機 {i}")).collect();
        assert!(w.on_init(&rows.join("\n")).is_ok());
        let state = format!(
            "todo_account_state=v1;g=connected;m=connected\ntodo_state=v1;st=ok;at=1;t=g~a~0~甲;t={second}~b~0~乙"
        );
        assert!(w.on_config_changed(&state).is_ok());
        // 雲端項目排在前面，一定看得到
        w.items.reverse();
        let ctx = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let all = texts(&w.on_render_flat(&ctx));
        // 右欄的「待辦來源」是次要色，每一列的標示是第三級
        let tag = |name: &str| (name.to_string(), SemanticColor::Tertiary);
        let count = |name: &str| all.iter().filter(|t| **t == tag(name)).count();
        (count("Google"), count("Microsoft"))
    };
    assert_eq!(tags("g"), (0, 0));
    assert_eq!(tags("m"), (1, 1));
}

/// 在手機上完成的雲端項目也算今天完成；第一次同步與卡片上已勾選的不重複計算。
#[test]
fn cloud_completions_are_counted_once() {
    let mut w = TodoMode::default();
    let state = |a: u8, b: u8| format!("todo_state=v1;st=ok;at=1;t=g~a~{a}~甲;t=g~b~{b}~乙");
    assert!(w.on_init("todo_account_state=v1;g=connected").is_ok());
    w.clock.tick(NOW_MS);
    let today = w.clock.today().unwrap_or_default();
    // 第一次看到就已完成：不知道是哪天完成的，不計
    assert!(w.on_config_changed(&state(1, 0)).is_ok());
    assert_eq!(w.log.on(today).count, 0);
    assert!(w.on_config_changed(&state(1, 1)).is_ok());
    assert_eq!(w.log.on(today).count, 1);
    assert!(w.on_config_changed(&state(1, 0)).is_ok());
    assert_eq!(w.log.on(today).count, 0);
    // 卡片上勾選，隨後同步回相同的結果
    let index = w.items.iter().position(|it| it.text == "乙");
    assert!(index.is_some_and(|i| w.on_action(&format!("toggle:{i}"))));
    assert_eq!(w.log.on(today).count, 1);
    assert!(w.on_config_changed(&state(1, 1)).is_ok());
    assert_eq!(w.log.on(today).count, 1);
}

fn styled(style: NotesStyle, pending: usize, done: usize) -> TodoMode {
    let mut w = with_items(pending + done);
    for item in w.items.iter_mut().skip(pending) {
        item.done = true;
    }
    w.style = style;
    w
}

/// 勾選鈕分成幾欄並排（同一列裡有幾個子節點各自含有勾選鈕）；只計索引小於 `limit` 的項目。
fn list_columns(node: &UiNode, limit: usize) -> usize {
    let children = match node {
        UiNode::VStack { children, .. }
        | UiNode::HStack { children, .. }
        | UiNode::Grid { children, .. } => children,
        UiNode::Button { action_id, .. } | UiNode::ButtonStyled { action_id, .. } => {
            let index = action_id.strip_prefix("toggle:");
            let index = index.and_then(|index| index.parse::<usize>().ok());
            return usize::from(index.is_some_and(|index| index < limit));
        }
        UiNode::Sized { node, .. } => return list_columns(node, limit),
        _ => return 0,
    };
    let counts = children.iter().map(|child| list_columns(child, limit));
    if matches!(node, UiNode::HStack { .. }) {
        counts.sum()
    } else {
        counts.max().unwrap_or(0)
    }
}

/// 設定頁提供的三種樣式在每個尺寸都看得出差別，項目多寡都一樣。
#[test]
fn styles_differ_at_every_size_where_they_are_offered() {
    for size in SIZES.into_iter().filter(|size| !size.is_slim()) {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        for (pending, done) in [(2, 0), (2, 1), (3, 0), (4, 2), (9, 3), (12, 0)] {
            let [list, grid, focus] = [
                NotesStyle::Checklist,
                NotesStyle::CompactGrid,
                NotesStyle::FocusTop,
            ]
            .map(|style| styled(style, pending, done).on_render(&ctx));
            let at = format!("{size:?} {pending}+{done}");
            // 清單的未完成項目永遠排成一欄（6×4 項目多時，已完成的另放在右側）
            assert_eq!(list_columns(&list, pending), 1, "{at}");
            assert_eq!(list_columns(&focus, usize::MAX), 1, "{at}");
            // 兩格寬放不下兩欄：設定頁的說明寫明以一欄顯示
            let narrow = matches!(size, WidgetSize::Small2x2 | WidgetSize::Tall2x4);
            let two = if narrow { 1 } else { 2 };
            assert_eq!(list_columns(&grid, usize::MAX), two, "{at}");
            if pending > 5 {
                assert_eq!(list_columns(&grid, pending), two, "{at}");
            }
            // 只有「焦點」有大數字（高兩格）或已完成的圓環，而且不列已完成的項目
            let has_count = |node: &UiNode| {
                let flat = node.to_flat_nodes();
                texts(&flat).iter().any(|(t, _)| *t == pending.to_string())
                    || flat
                        .iter()
                        .any(|n| matches!(&n.kind, FlatNodeKind::RingGauge { .. }))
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

/// 雙欄左右平均，放不下的項目仍計入標題的數量。
#[test]
fn two_columns_are_balanced_and_count_the_rest() {
    let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
    for (count, shown) in [(3, 3), (6, 6), (9, 6)] {
        let w = styled(NotesStyle::CompactGrid, count, 0);
        assert_eq!(toggles(&w, WidgetSize::Medium4x2), shown);
        let all = texts(&w.on_render_flat(&ctx));
        assert_eq!(all[0].0, format!("{count} 項待辦"));
    }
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
        let lines: Vec<String> = flat
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text {
                    content,
                    size,
                    ellipsis: true,
                    ..
                } if *size >= 13.0 => Some(content.replace("[center]", "")),
                _ => None,
            })
            .collect();
        // 窄卡片排成兩行，合起來仍是完整的文字
        assert!(
            lines.iter().any(|t| t == long) || lines.windows(2).any(|w| w.concat() == long),
            "{size:?} {lines:?}"
        );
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
    assert_eq!(toggles(&w, WidgetSize::Small2x2), 2);
}

/// 圓環的弧與中央的數字說同一件事（已完成），旁邊寫明「已完成」與還有幾項。
#[test]
fn the_ring_and_its_number_both_say_what_is_done() {
    for size in SIZES
        .into_iter()
        .filter(|size| !matches!(size, WidgetSize::Small2x2 | WidgetSize::Medium4x2))
    {
        for (pending, done, small, large) in [
            (2, 1, "1/3", "1/3"),
            (15, 5, "5/20", "5/20"),
            (90, 30, "25%", "30/120"),
        ] {
            let w = styled(NotesStyle::FocusTop, pending, done);
            let flat = w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0));
            let rings: Vec<_> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::RingGauge {
                        ratio, value_text, ..
                    } => Some((*ratio, value_text.as_str())),
                    _ => None,
                })
                .collect();
            assert_eq!(rings.len(), 1, "{size:?} {rings:?}");
            let (ratio, text) = rings[0];
            assert_eq!(text, if size.is_slim() { small } else { large }, "{size:?}");
            #[allow(clippy::cast_precision_loss)]
            let expected = done as f32 / (pending + done) as f32;
            assert!((ratio - expected).abs() < 1e-6, "{size:?}");
            let all = texts(&flat);
            assert!(all.iter().any(|(t, _)| t == "已完成"), "{size:?} {all:?}");
            // 小尺寸只放得下圓環與下一項
            let left = format!("{pending} 項待辦");
            assert_eq!(
                all.iter().any(|(t, _)| *t == left),
                !size.is_slim(),
                "{size:?}"
            );
        }
    }
}

/// 1×2 與 2×1：待完成的數量加上一個可勾選的下一項，勾掉後換下一個，全部完成時可以新增。
#[test]
fn slim_sizes_tick_the_next_item_until_everything_is_done() {
    let slim = SIZES.into_iter().filter(|size| size.is_slim());
    for size in slim {
        for style in [
            NotesStyle::Checklist,
            NotesStyle::CompactGrid,
            NotesStyle::FocusTop,
        ] {
            let mut w = styled(style, 2, 1);
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            for (next, left, ring) in [
                ("項目 1", ["2", "2 項待辦"], "1/3"),
                ("項目 2", ["1", "1 項待辦"], "2/3"),
            ] {
                let flat = w.on_render_flat(&ctx);
                let shown: Vec<String> = texts(&flat).into_iter().map(|(t, _)| t).collect();
                assert!(shown.iter().any(|t| t == next), "{size:?} {shown:?}");
                let counted = shown.iter().any(|t| left.contains(&t.as_str()));
                let ringed = flat.iter().any(|n| {
                    matches!(&n.kind, FlatNodeKind::RingGauge { value_text, .. } if value_text == ring)
                });
                let focus = style == NotesStyle::FocusTop;
                assert!(if focus { ringed } else { counted }, "{size:?} {shown:?}");
                let mut keys = actions(&flat);
                // 點文字是改內容，勾選圈才是完成
                keys.retain(|key| !key.starts_with("rename:"));
                assert_eq!(keys.len(), 1, "{size:?} {keys:?}");
                assert!(w.on_action(&keys[0]));
            }
            let flat = w.on_render_flat(&ctx);
            assert!(texts(&flat).iter().any(|(t, _)| t == "全部完成"));
            assert_eq!(actions(&flat), [ADD_ACTION]);
        }
    }
}

/// 雲端異常在 1×2 與 2×1 也看得到，不論清單有沒有項目。
#[test]
fn slim_sizes_show_cloud_trouble() {
    for size in SIZES.into_iter().filter(|size| size.is_slim()) {
        for style in [NotesStyle::Checklist, NotesStyle::FocusTop] {
            for (pending, done) in [(2, 0), (0, 2), (0, 0)] {
                for (wire, said) in [
                    ("todo_state=v1;st=err;msg=無法連線", "同步失敗"),
                    ("todo_account_state=v1;g=error", "連結失敗"),
                ] {
                    let mut w = styled(style, pending, done);
                    assert!(w.on_config_changed(wire).is_ok());
                    let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
                    let all = texts(&w.on_render_flat(&ctx));
                    assert!(
                        all.contains(&(said.to_string(), SemanticColor::Warning)),
                        "{size:?} {pending}+{done} {all:?}"
                    );
                }
            }
        }
    }
}

/// 高四格的卡片：完成進度（進度條或圓環）只畫一次，數字一定寫出來；2×4 的清單只有數字。
#[test]
fn progress_is_drawn_once() {
    for size in [
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        for style in STYLES {
            for (pending, done) in [(2, 1), (9, 3)] {
                let w = styled(style, pending, done);
                let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
                let nodes = w.on_render_flat(&ctx);
                let count = format!("{done}/{}", pending + done);
                let said = nodes.iter().any(|n| {
                    matches!(&n.kind, FlatNodeKind::Text { content, .. }
                        | FlatNodeKind::RingGauge { value_text: content, .. } if *content == count)
                });
                assert!(said, "{size:?} {style:?} {count}");
                let gauges = nodes
                    .iter()
                    .filter(|n| {
                        matches!(
                            n.kind,
                            FlatNodeKind::ProgressBar { .. } | FlatNodeKind::RingGauge { .. }
                        )
                    })
                    .count();
                let bare = size == WidgetSize::Tall2x4 && style != NotesStyle::FocusTop;
                assert_eq!(
                    gauges,
                    usize::from(!bare),
                    "{size:?} {style:?} {pending}+{done}"
                );
            }
        }
    }
}

/// 2×4 寫不下兩個以上的帳號名稱。
#[test]
fn narrow_column_counts_the_accounts() {
    let ctx = FrameContext::for_size(WidgetSize::Tall2x4, ThemeMode::Dark, 1.0);
    for (wire, said) in [
        ("g=connected", "Google"),
        ("g=connected;a=connected", "2 個帳號"),
    ] {
        let mut w = with_items(2);
        assert!(
            w.on_config_changed(&format!("todo_account_state=v1;{wire}"))
                .is_ok()
        );
        let all = texts(&w.on_render_flat(&ctx));
        assert!(all.iter().any(|(t, _)| t == said), "{all:?}");
    }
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
    let long = "字".repeat(MAX_ITEM_CHARS);
    while w.on_action_with_payload("add_item", Some(&long)) && w.cloud_message().is_none() {}
    assert_eq!(w.cloud_message(), Some(FULL_NOTICE));
    let saved = w.serialize_items();
    assert_eq!(saved.lines().count(), 10);
    assert!("deskkit-action://notes/save\n".len() + saved.len() <= 16 * 1024);
}

/// 新的一項超過 500 字時拒絕並說明，不截短；剛好 500 字可以加入。
#[test]
fn an_overlong_new_item_is_refused_with_its_own_note() {
    let mut w = with_items(2);
    let before = w.serialize_items();
    assert!(w.on_action_with_payload("add_note", Some(&"字".repeat(MAX_ITEM_CHARS + 1))));
    assert_eq!(w.serialize_items(), before);
    assert_eq!(w.cloud_message(), Some(LONG_NOTICE));
    assert_eq!(w.slim_alert(), Some("文字太長"));
    assert!(w.on_action_with_payload("add_note", Some(&"字".repeat(MAX_ITEM_CHARS))));
    assert_eq!(w.cloud_message(), None);
    assert_eq!(w.len(), 3);
}

/// 舊版存下的超長項目：每個尺寸都畫得出來（宿主單一字串上限 4 KiB），可以勾選、刪除，保存的內容不變。
#[test]
fn stored_overlong_items_still_work_and_are_never_shortened() {
    let huge = "a".repeat(16_000);
    let many = (0..100).map(|i| format!("[ ] {i:03}{}", "字".repeat(52)));
    let many = many.collect::<Vec<_>>().join("\n");
    for (stored, items) in [(format!("[ ] {huge}"), 1), (many, 100)] {
        for style in STYLES {
            let mut w = TodoMode::default();
            w.restore_items(&stored);
            w.style = style;
            assert_eq!(w.len(), items);
            for size in SIZES {
                let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
                let all = texts(&w.on_render_flat(&ctx));
                assert!(all.iter().all(|(t, _)| t.len() < 4 * 1024), "{size:?}");
                assert!(all.iter().map(|(t, _)| t.len()).sum::<usize>() < 64 * 1024);
            }
            assert_eq!(w.serialize_items(), stored);
            assert!(w.on_action("toggle:0"));
            assert_eq!(w.serialize_items(), stored.replacen("[ ]", "[x]", 1));
            assert!(w.on_action("clear_done"));
            assert_eq!(w.len(), items - 1);
        }
    }
}

/// 重新啟動後把今天勾掉的項目改回未完成再勾選：今天完成的數量不會增加。
#[test]
fn rechecking_after_a_restart_does_not_inflate_today() {
    let mut w = with_items(3);
    w.clock.tick(NOW_MS);
    assert!(w.on_action("toggle:0"));
    let today = w.clock.today().unwrap_or_default();
    let mut again = TodoMode::default();
    again.restore_items(&w.serialize_items());
    again.log = DayLog::from_wire(&w.log.to_wire());
    again.restore_counted(&w.counted_wire());
    again.clock.tick(NOW_MS + 60_000);
    for _ in 0..3 {
        assert!(again.on_action("toggle:0"));
        assert_eq!(again.log.on(today).count, 0);
        assert!(again.on_action("toggle:0"));
        assert_eq!(again.log.on(today).count, 1);
    }
    again.restore_counted("garbage");
    assert_eq!(again.counted, []);
}

// ---- 編輯、刪除與到期日 ----

/// 2026-12-09（週三）09:00 台北。
const NOW: u64 = 1_796_778_000_000;

fn on_day(notes: &str) -> TodoMode {
    let mut w = TodoMode::default();
    assert!(
        w.on_init(&format!("{notes}\nhost_tz_offset_min=480"))
            .is_ok()
    );
    let _ = w.on_wakeup(NOW);
    assert_eq!(w.clock.today(), Some(20_796), "測試的今天");
    w
}

fn actions_on(w: &TodoMode, size: WidgetSize) -> Vec<String> {
    w.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
        .to_flat_nodes()
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Button { action_id, .. } => Some(action_id),
            _ => None,
        })
        .collect()
}

fn lines(w: &TodoMode, size: WidgetSize) -> Vec<(String, SemanticColor)> {
    let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
    texts(&w.on_render(&ctx).to_flat_nodes())
}

#[test]
fn due_dates_are_kept_beside_the_text_and_old_lists_still_load() {
    let saved = "[ ] 繳電費 {due:2026-12-08}\n[x] 寄信\n[ ] 看 {due:明天}";
    let w = on_day(saved);
    assert_eq!(w.items[0].text, "繳電費");
    assert_eq!(w.items[0].due, Some(20_795));
    // 不是日期的大括號是使用者打的字
    assert_eq!(
        (w.items[2].text.as_str(), w.items[2].due),
        ("看 {due:明天}", None)
    );
    assert_eq!(w.serialize_items(), saved);
}

#[test]
fn overdue_items_come_first_and_are_marked() {
    let w = on_day(
        "[ ] 之後 {due:2026-12-11}\n[ ] 沒有日期\n[ ] 今天的 {due:2026-12-09}\n[ ] 晚了 {due:2026-12-06}\n[x] 做完 {due:2026-12-01}",
    );
    for size in [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        let shown = lines(&w, size);
        let late = shown.iter().position(|(t, _)| t == "晚了").expect("late");
        let today = shown
            .iter()
            .position(|(t, _)| t == "今天的")
            .expect("today");
        assert!(late < today, "{size:?}");
        let label = if size == WidgetSize::Small2x2 {
            "逾期"
        } else {
            "逾期 3 天"
        };
        assert!(
            shown.contains(&(label.to_string(), SemanticColor::Danger)),
            "{size:?} {shown:?}"
        );
        // 完成的項目不再標示逾期
        assert_eq!(shown.iter().filter(|(t, _)| *t == label).count(), 1);
    }
    for size in [WidgetSize::Narrow1x2, WidgetSize::Short2x1] {
        assert!(
            lines(&w, size)
                .iter()
                .any(|(t, _)| t == "逾期" || t == "逾 3 天"),
            "{size:?}"
        );
    }
    let labels = |due: &str| {
        let w = on_day(&format!("[ ] 甲 {{due:{due}}}"));
        due_label(&w.items[0], w.clock.today(), false).map(|(t, _)| t)
    };
    for (due, text) in [
        ("2026-12-10", "明天"),
        ("2026-12-11", "週五"),
        ("2026-12-15", "週二"),
        ("2026-12-16", "12/16"),
        ("2027-01-05", "2027/1/5"),
    ] {
        assert_eq!(labels(due).as_deref(), Some(text));
    }
}

#[test]
fn one_item_can_be_edited_dated_and_deleted_with_two_presses() {
    let mut w = on_day("[ ] 買牛奶\n[ ] 寄信");
    assert!(w.on_action("open:1"));
    for size in [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        let keys = actions_on(&w, size);
        for key in [
            "edit_done",
            "edit_text",
            "edit_delete",
            "due:inc",
            "due:dec",
            "due:none",
        ] {
            assert!(keys.iter().any(|k| k == key), "{size:?} {key}");
        }
    }
    let _ = take_open_uri_calls();
    let _ = w.on_action("edit_text");
    assert_eq!(
        take_open_uri_calls(),
        [card_prompt_uri("edit_item", "寄信")]
    );
    assert!(w.on_action_with_payload("edit_item", Some(" 寄信給\n房東 ")));
    assert_eq!(w.items[1].text, "寄信給 房東");
    assert!(
        lines(&w, WidgetSize::Large4x4)
            .iter()
            .any(|(t, _)| t == "編輯待辦")
    );
    // 視窗關了之後沒有對象：不影響任何項目
    assert!(!w.on_action_with_payload("edit_item", Some("別的")));

    assert!(!w.on_action("due:dec"));
    assert!(w.on_action("due:inc"));
    assert_eq!(w.items[1].due, Some(20_796));
    assert!(w.on_action("due:monday"));
    assert_eq!(
        w.serialize_items(),
        "[ ] 買牛奶\n[ ] 寄信給 房東 {due:2026-12-14}"
    );
    assert!(w.on_action("due:none"));
    assert_eq!(w.items[1].due, None);

    assert!(w.on_action("edit_delete"));
    assert_eq!(w.len(), 2);
    // 放著不管：恢復原狀，之後要重新按兩次
    assert!(!w.on_wakeup(NOW + 1_000));
    assert!(w.next_edit_change().is_some());
    assert!(w.on_wakeup(NOW + 10_000));
    assert_eq!(w.next_edit_change(), None);
    assert!(w.on_action("edit_delete"));
    // 按了別的按鍵也取消
    assert!(w.on_action("due:today"));
    assert!(w.on_action("edit_delete"));
    assert_eq!(w.len(), 2);
    assert!(w.on_action("edit_delete"));
    assert_eq!(w.serialize_items(), "[ ] 買牛奶");
    assert!(
        !actions_on(&w, WidgetSize::Large4x4)
            .iter()
            .any(|k| k == "edit_done")
    );
}

/// 刪除第 `idx` 項（按兩次）。
fn delete(w: &mut TodoMode, idx: usize) {
    assert!(w.on_action(&format!("open:{idx}")));
    assert!(w.on_action("edit_delete") && w.on_action("edit_delete"));
}

/// 重新啟動：項目、每日紀錄與「哪一天完成的」都從保存的內容讀回。
fn restarted(w: &TodoMode, now_ms: u64) -> TodoMode {
    let mut again = TodoMode::default();
    again.clock.offset_min = w.clock.offset_min;
    again.restore_items(&w.serialize_items());
    again.log = DayLog::from_wire(&w.log.to_wire());
    again.restore_counted(&w.counted_wire());
    again.clock.tick(now_ms);
    again
}

/// 刪除已完成的項目：從它完成的那一天扣掉，跨日與重新啟動之後也一樣，卡片上的數字跟著變。
#[test]
fn deleting_a_completed_item_takes_it_out_of_its_day() {
    const DAY: u64 = 86_400_000;
    let mut w = on_day("[ ] 甲\n[ ] 乙\n[ ] 丙\n[ ] 丁");
    assert!(w.on_action("toggle:0") && w.on_action("toggle:1"));
    let mut w = restarted(&w, NOW + DAY);
    assert!(w.on_action("toggle:2"));
    let counts = |w: &TodoMode| (w.log.on(20_796).count, w.log.on(20_797).count);
    assert_eq!(counts(&w), (2, 1));
    let shows = |w: &TodoMode, text: &str| {
        lines(w, WidgetSize::Large4x4)
            .iter()
            .any(|(t, _)| t.contains(text))
    };
    assert!(shows(&w, "今天完成 1 項") && shows(&w, "近 7 天 3 項，連續 2 天"));

    // 改過名字仍認得；昨天完成的從昨天扣
    let _ = w.on_action("rename:0");
    assert!(w.on_action_with_payload("edit_item", Some("甲二")));
    delete(&mut w, 0);
    assert_eq!(counts(&w), (1, 1));
    let mut w = restarted(&w, NOW + DAY);
    // 剩下乙（昨天）、丙（今天）、丁（未完成）
    delete(&mut w, 1);
    assert_eq!(counts(&w), (1, 0));
    assert!(shows(&w, "今天完成 0 項") && shows(&w, "近 7 天 1 項，連續 1 天"));
    // 刪除沒有完成的項目不影響紀錄
    delete(&mut w, 1);
    assert_eq!(counts(&w), (1, 0));
    delete(&mut w, 0);
    assert_eq!((counts(&w), w.log.streak(20_797)), ((0, 0), 0));
}

/// 不知道是哪一天完成的項目（舊版留下的、加入時就已完成的）：刪除時不猜，紀錄不變也不會變成負數。
#[test]
fn deleting_an_item_without_a_known_day_leaves_the_history() {
    let mut w = on_day("[x] 舊的\n[ ] 新的");
    w.log.add(20_795, 0);
    assert!(w.on_action("toggle:1"));
    delete(&mut w, 0);
    assert_eq!((w.log.on(20_795).count, w.log.on(20_796).count), (1, 1));
    delete(&mut w, 0);
    assert_eq!((w.log.on(20_795).count, w.log.on(20_796).count), (1, 0));
}

/// 「清除已完成項目」只是整理清單：做過的事仍留在紀錄裡，之後同名的項目各算各的。
#[test]
fn clearing_completed_items_keeps_the_history() {
    let mut w = on_day("[ ] 運動\n[ ] 看書");
    assert!(w.on_action("toggle:0") && w.on_action("clear_done"));
    assert_eq!((w.len(), w.log.on(20_796).count), (1, 1));
    assert_eq!(w.counted, []);
    assert!(w.on_action_with_payload("add_note", Some("運動")));
    assert!(w.on_action("toggle:0"));
    assert_eq!(w.log.on(20_796).count, 2);
    delete(&mut w, 0);
    assert_eq!(w.log.on(20_796).count, 1);
}

/// 前幾天完成的項目今天改回未完成：和以前一樣，當天的紀錄不變。
#[test]
fn unticking_an_older_item_keeps_its_day() {
    let mut w = on_day("[ ] 甲");
    assert!(w.on_action("toggle:0"));
    let mut w = restarted(&w, NOW + 86_400_000);
    assert!(w.on_action("toggle:0"));
    assert_eq!((w.log.on(20_796).count, w.log.on(20_797).count), (1, 0));
    delete(&mut w, 0);
    assert_eq!(w.log.on(20_796).count, 1);
}

/// iCloud 項目點開只能查看：說明清楚、按鍵都停用，也不會送出任何東西。
#[test]
fn icloud_items_open_but_cannot_be_changed() {
    let mut w = on_day(
        "todo_account_state=v1;g=none;m=none;a=connected\ntodo_state=v1;st=ok;at=1;t=a~l|x~0~買蛋~20261207",
    );
    assert_eq!(w.items[0].due, Some(20_794));
    for size in [WidgetSize::Narrow1x2, WidgetSize::Short2x1] {
        assert!(!actions_on(&w, size).iter().any(|k| k.starts_with("rename")));
    }
    assert!(w.on_action("open:0"));
    for size in EDIT_SIZES {
        let shown = lines(&w, size);
        assert!(
            shown.iter().any(|(t, _)| t.contains("只能查看")),
            "{size:?} {shown:?}"
        );
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        for node in w.on_render(&ctx).to_flat_nodes() {
            if let FlatNodeKind::Button {
                action_id, icon, ..
            } = node.kind
            {
                assert_ne!(action_id, "edit_delete", "{size:?}");
                if action_id == "edit_text" || action_id.starts_with("due:") {
                    let icon = icon.unwrap_or_default();
                    assert!(icon.ends_with(":disabled"), "{size:?} {action_id} {icon}");
                }
            }
        }
    }
    let _ = take_open_uri_calls();
    for action in [
        "rename:0",
        "edit_text",
        "edit_delete",
        "edit_delete",
        "due:none",
    ] {
        let _ = w.on_action(action);
    }
    assert_eq!((w.len(), w.items[0].due), (1, Some(20_794)));
    assert_eq!(take_open_uri_calls(), Vec::<String>::new());
}

const EDIT_SIZES: [WidgetSize; 5] = [
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Tall2x4,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];

const STATE: &str = "todo_account_state=v1;g=connected;m=connected;a=none\ntodo_state=v1;st=ok;at=1;t=g~l|a~0~買蛋~20261207;t=m~l|b~0~澆花~20261210;r=m~l|b";

fn with_edit(rest: &str) -> TodoMode {
    on_day(&format!("{STATE}\ntodo_edits_state=v1;e=g~l|a~{rest}"))
}

fn refresh_icon(w: &TodoMode, size: WidgetSize) -> Option<String> {
    let icons: Vec<String> = w
        .on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Button {
                action_id, icon, ..
            } if action_id == "sync_todo" => icon,
            _ => None,
        })
        .collect();
    assert!(icons.len() <= 1, "{size:?}");
    icons.into_iter().next()
}

/// 連結了帳號（上次失敗的也算）才有更新按鈕；1×2 與 2×1 只在右鍵選單，編輯時讓位。
#[test]
fn only_linked_cards_can_refresh() {
    let manifest = WidgetManifest::from_toml_str(include_str!("../../../manifest.toml")).unwrap();
    for (links, linked) in [
        ("g=connected;m=none;a=none", true),
        ("g=none;m=none;a=connected", true),
        ("g=error;m=none;a=none", true),
        ("g=none;m=pending;a=none", false),
        ("g=none;m=none;a=none", false),
    ] {
        let wire = format!("v1;{links}");
        let w = on_day(&format!("[ ] 買牛奶\ntodo_account_state={wire}"));
        for size in SIZES {
            let expected = (linked && !size.is_slim()).then(|| "refresh:quiet".to_string());
            assert_eq!(refresh_icon(&w, size), expected, "{links} {size:?}");
        }
        let values = [("todo_account_state".to_string(), wire)].into();
        let menu = manifest.refresh_action(&values);
        assert_eq!(menu, linked.then_some("sync_todo"), "{links}");
    }
    assert_eq!(
        manifest.refresh_action(&std::collections::BTreeMap::new()),
        None
    );
    let mut w = on_day(STATE);
    assert!(w.on_action("open:0"));
    assert_eq!(refresh_icon(&w, WidgetSize::Medium4x2), None);
}

#[test]
fn a_press_asks_once_and_shows_the_result() {
    use deskkit_sdk::refresh::{Outcome, RESULT_KEY};
    let note = |w: &TodoMode, size, text: &str| lines(w, size).iter().any(|(t, _)| t == text);
    let mut w = on_day(STATE);
    let _ = take_open_uri_calls();
    let keys = |w: &TodoMode, size| actions_on(w, size);
    let before = EDIT_SIZES.map(|size| keys(&w, size));
    assert!(w.on_action("sync_todo"));
    assert!(w.on_action("sync_todo"));
    assert_eq!(
        take_open_uri_calls(),
        ["deskkit-action://todo/sync?now"],
        "進行中不重複要求"
    );
    assert!(!w.sync_due(NOW + 30_000), "一次按下只有一輪");
    for (size, before) in EDIT_SIZES.into_iter().zip(before) {
        assert_eq!(refresh_icon(&w, size).as_deref(), Some("refresh:busy"));
        assert_eq!(keys(&w, size), before, "{size:?}");
        assert_eq!(note(&w, size, "更新中…"), size != WidgetSize::Small2x2);
    }
    let finish = |w: &mut TodoMode, outcome: Outcome| {
        w.on_config_changed(&format!("{RESULT_KEY}={}", outcome.to_wire(1)))
            .unwrap();
    };
    finish(&mut w, Outcome::Done);
    for size in EDIT_SIZES {
        assert_eq!(refresh_icon(&w, size).as_deref(), Some("refresh:done"));
        assert!(!note(&w, size, "更新中…"));
    }
    assert!(w.on_action("sync_todo"));
    assert_eq!(take_open_uri_calls(), Vec::<String>::new());
    for size in EDIT_SIZES {
        assert!(note(&w, size, "剛更新過"), "{size:?}");
    }
    assert!(w.next_change().is_some(), "說明到時要收起");

    let mut w = on_day(STATE);
    assert!(w.on_action("sync_todo"));
    finish(&mut w, Outcome::Failed);
    for size in EDIT_SIZES {
        assert!(note(&w, size, "更新失敗"), "{size:?}");
        assert_eq!(refresh_icon(&w, size).as_deref(), Some("refresh:quiet"));
    }
    let _ = take_open_uri_calls();
    assert!(w.on_action("sync_todo"));
    assert_eq!(take_open_uri_calls().len(), 1, "失敗後可以馬上再試");
}

/// 連線失敗之後仍會在既有的喚醒再試；以前會停到重新啟動。
#[test]
fn a_failed_account_is_synced_again() {
    let mut w = on_day("todo_account_state=v1;g=error;m=none;a=none");
    w.last_sync_ms = None;
    assert!(w.sync_due(NOW));
}

/// 更新取回新內容時，正在輸入的文字與還沒決定的衝突都留著。
#[test]
fn a_refresh_keeps_what_is_being_typed_and_open_conflicts() {
    let fresh = STATE.replace("買蛋", "買鴨蛋").replace("at=1", "at=2");
    let mut w = on_day(STATE);
    assert!(w.on_action("open:0"));
    let _ = w.on_action("edit_text");
    w.on_config_changed(&fresh).unwrap();
    let _ = take_open_uri_calls();
    assert!(w.on_action_with_payload("edit_item", Some("買蛋糕")));
    let sent = take_open_uri_calls();
    assert!(
        sent.len() == 1 && sent[0].contains("todo/edit?") && sent[0].contains("買蛋糕"),
        "{sent:?}"
    );
    assert_eq!(w.items[0].text, "買蛋糕");

    let conflict = "c~0~t~我的版本~20261207~帳號版本~20261207";
    let mut w = with_edit(conflict);
    assert!(w.on_action("open:0"));
    w.on_config_changed(&format!("{fresh}\ntodo_edits_state=v1;e=g~l|a~{conflict}"))
        .unwrap();
    for size in EDIT_SIZES {
        let shown = lines(&w, size);
        for text in ["我的版本", "帳號版本"] {
            assert!(shown.iter().any(|(t, _)| t == text), "{size:?} {text}");
        }
    }
}

/// Google 與 Microsoft 項目和本機項目用同樣的按鍵修改；只有刪除鍵不在。
#[test]
fn account_items_are_edited_with_the_same_controls() {
    let mut w = on_day(&format!("[ ] 買牛奶 {{due:2026-12-07}}\n{STATE}"));
    let keys = |w: &TodoMode, size| {
        let mut keys = actions_on(w, size);
        keys.retain(|k| k.starts_with("edit_") || k.starts_with("due:"));
        keys
    };
    for size in EDIT_SIZES {
        assert!(w.on_action("open:0"));
        let mut local = keys(&w, size);
        local.retain(|k| k != "edit_delete");
        assert!(w.on_action("open:1"));
        assert_eq!(keys(&w, size), local, "{size:?}");
    }
    let _ = take_open_uri_calls();
    assert!(w.on_action("due:inc"));
    assert_eq!(w.items[1].due, Some(20_795));
    let _ = w.on_action("edit_text");
    assert!(w.on_action_with_payload("edit_item", Some("買蛋；一盒~;%")));
    assert!(w.on_action("due:none"));
    assert_eq!(
        take_open_uri_calls(),
        [
            "deskkit-action://todo/edit?g~l|a~0~買蛋~20261207~買蛋~20261208".to_string(),
            card_prompt_uri("edit_item", "買蛋"),
            "deskkit-action://todo/edit?g~l|a~0~買蛋~20261207~買蛋；一盒%7E%3B%25~20261208"
                .to_string(),
            "deskkit-action://todo/edit?g~l|a~0~買蛋~20261207~買蛋；一盒%7E%3B%25~".to_string(),
        ]
    );
    // 帳號的內容不進入這台電腦的清單
    assert_eq!(w.serialize_items(), "[ ] 買牛奶 {due:2026-12-07}");
    // 重複的工作：日期不能改，文字可以
    assert!(w.on_action("open:2"));
    assert!(!w.on_action("due:inc"));
    assert!(w.items[2].text_editable());
}

/// 還沒存好的修改馬上顯示並標示；同步回來的舊內容不會蓋掉它。
#[test]
fn unsaved_edits_stay_on_top_of_refreshed_content() {
    let mut w = on_day(STATE);
    let _ = w.on_action("open:0");
    let _ = w.on_action("edit_text");
    assert!(w.on_action_with_payload("edit_item", Some("買豆腐")));
    for size in EDIT_SIZES {
        assert!(
            lines(&w, size)
                .iter()
                .any(|(t, _)| t.contains("儲存中") || t.contains("正在存到 Google")),
            "{size:?}"
        );
    }
    let refreshed = STATE
        .replace("at=1", "at=2")
        .replace("20261207", "20261209");
    let edits = |stage: &str| {
        format!("{refreshed}\ntodo_edits_state=v1;e=g~l|a~{stage}~0~t~買豆腐~20261207")
    };
    assert!(w.on_config_changed(&edits("f")).is_ok());
    // 使用者改的是文字：文字是他的，日期是帳號裡最新的
    assert_eq!(
        (w.items[0].text.as_str(), w.items[0].due),
        ("買豆腐", Some(20_796))
    );
    for size in EDIT_SIZES {
        assert!(
            lines(&w, size)
                .iter()
                .any(|(t, c)| t.starts_with("還沒存") && *c == SemanticColor::Warning),
            "{size:?}"
        );
        assert!(actions_on(&w, size).contains(&"cloud_retry:0".to_string()));
    }
    let _ = take_open_uri_calls();
    assert!(w.on_action("cloud_retry:0"));
    assert_eq!(
        take_open_uri_calls(),
        ["deskkit-action://todo/resolve?g~l|a~retry"]
    );
    let _ = w.on_action("edit_done");
    for size in SIZES {
        assert!(
            lines(&w, size).iter().any(|(t, _)| t.contains("儲存中")),
            "{size:?} {:?}",
            lines(&w, size)
        );
    }
    // 存好了：沒有標示
    assert!(w.on_config_changed(&edits("s")).is_ok());
    assert_eq!(w.items[0].tags(w.clock.today(), false).len(), 1);
    // 沒有這個帳號的項目資料時（例如重新啟動後）仍看得到
    let only = on_day("todo_edits_state=v1;e=g~l|z~f~0~t~買鹽~");
    assert_eq!(only.items[0].text, "買鹽");
}

/// 勾選後立刻來的修改狀態不會把勾選變回去。
#[test]
fn a_status_update_does_not_undo_a_fresh_tick() {
    let mut w = on_day(STATE);
    assert!(w.on_action("toggle:0"));
    let next = format!("{STATE}\ntodo_edits_state=v1;e=m~l|b~p~0~t~澆花草~20261210");
    assert!(w.on_config_changed(&next).is_ok());
    assert!(w.items[0].done && w.items[1].text == "澆花草");
}

/// 兩邊都改過、項目不見了、帳號不接受：說明原因並由使用者決定，每個尺寸都做得到。
#[test]
fn the_user_decides_when_an_edit_cannot_be_saved() {
    for (rest, why, left, right) in [
        (
            "c~0~t~買豆腐~20261207~買雞蛋~20261212",
            "改過",
            "cloud_mine:0",
            "cloud_drop:0",
        ),
        ("g~0~t~買豆腐~", "", "cloud_keep:0", "cloud_drop:0"),
        ("x~0~t~買豆腐~", "不接受", "cloud_retry:0", "cloud_drop:0"),
        ("r~0~d~買蛋~20261209", "", "cloud_retry:0", "cloud_drop:0"),
        ("h~0~t~買豆腐~", "", "cloud_retry:0", "cloud_drop:0"),
    ] {
        let mut w = with_edit(rest);
        for size in EDIT_SIZES {
            assert!(
                lines(&w, size).iter().any(|(t, _)| t.contains("待確認")),
                "{size:?} {rest}"
            );
        }
        let _ = w.on_action("open:0");
        for size in SIZES {
            let keys = actions_on(&w, size);
            for key in [left, right] {
                assert!(keys.contains(&key.to_string()), "{size:?} {key} {keys:?}");
            }
            let shown = lines(&w, size);
            // 窄的卡片把原因排成兩行
            let whole: String = shown.iter().map(|(t, _)| t.as_str()).collect();
            assert!(whole.contains(why), "{size:?} {whole}");
            // 兩份內容都看得到
            if why == "改過" && !size.is_slim() {
                for text in ["買豆腐", "買雞蛋", "2026/12/12"] {
                    assert!(
                        shown.iter().any(|(t, _)| t.contains(text)),
                        "{size:?} {text}"
                    );
                }
            }
        }
        // 決定之前不能再改
        assert!(!w.on_action("due:today"));
    }

    let mut w = with_edit("c~0~t~買豆腐~20261207~買雞蛋~20261212");
    let _ = take_open_uri_calls();
    assert!(w.on_action("cloud_drop:0"));
    assert_eq!(
        take_open_uri_calls(),
        ["deskkit-action://todo/resolve?g~l|a~drop"]
    );
    assert_eq!(
        (w.items[0].text.as_str(), w.items[0].due),
        ("買雞蛋", Some(20_799))
    );
    // 帳號裡沒有了：留在這台電腦
    let mut w = with_edit("g~0~t~買豆腐~20261207");
    assert!(w.on_action("cloud_keep:0"));
    assert_eq!(w.serialize_items(), "[ ] 買豆腐 {due:2026-12-07}");
    assert!(w.edits.is_empty() && w.len() == 2);
}

/// 清單上被截短的標題可以完整修改；太長的不能，免得確定時被截短。
#[test]
fn long_account_titles_are_complete_or_locked() {
    let long = "字".repeat(300);
    let state = |title: &str| {
        format!(
            "todo_state=v1;st=ok;at=1;t=g~l|a~0~{}…~;l=g~l|a~{title}",
            "字".repeat(79)
        )
    };
    let mut w = on_day(&state(&format!("{long}%3B")));
    assert_eq!(w.items[0].text, format!("{long};"));
    let _ = take_open_uri_calls();
    let _ = w.on_action("open:0");
    let _ = w.on_action("edit_text");
    assert_eq!(take_open_uri_calls().len(), 1);
    let mut w = on_day(&state(&"字".repeat(501)));
    let _ = w.on_action("open:0");
    let _ = w.on_action("edit_text");
    assert_eq!(take_open_uri_calls(), Vec::<String>::new());
    assert!(w.on_action("due:today"));
}

/// 1×2 與 2×1 沒有編輯畫面：點文字直接修改；清單在輸入期間改變時仍改到同一項。
#[test]
fn small_cards_rename_and_survive_list_changes() {
    let mut w = on_day("[ ] 買牛奶\n[ ] 寄信");
    for size in [WidgetSize::Narrow1x2, WidgetSize::Short2x1] {
        assert!(
            actions_on(&w, size).iter().any(|k| k == "rename:0"),
            "{size:?}"
        );
    }
    let _ = w.on_action("rename:0");
    assert!(w.on_action_with_payload("add_note", Some("插隊")));
    assert!(w.on_action_with_payload("edit_item", Some("買豆漿")));
    assert_eq!(w.serialize_items(), "[ ] 插隊\n[ ] 買豆漿\n[ ] 寄信");
    let _ = w.on_action("rename:1");
    let long = "字".repeat(MAX_ITEM_CHARS + 1);
    assert!(w.on_action_with_payload("edit_item", Some(&long)));
    assert_eq!(w.items[1].text, "買豆漿");
}

/// 儲存狀態出現或消失、標題變長時，其他列的位置不變；三個帳號時標題完整。
#[test]
fn saving_an_item_does_not_move_the_other_rows() {
    let tops = |w: &TodoMode, size| {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        let checks = w.on_render(&ctx).to_flat_nodes().into_iter();
        checks
            .filter_map(|n| match n.kind {
                FlatNodeKind::Button {
                    action_id,
                    size_hint,
                    ..
                } => action_id
                    .starts_with("toggle:")
                    .then(|| size_hint.map(f32::to_bits)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        let before = tops(&on_day(STATE), size);
        assert_eq!(before.len(), 2);
        let long = "回覆會議邀請並附上議程與上次的會議紀錄再寄給所有人";
        for text in ["買豆腐", long] {
            for stage in ["p", "f", "s"] {
                let after = tops(&with_edit(&format!("{stage}~0~t~{text}~20261207")), size);
                assert_eq!(after, before, "{size:?} {text} {stage}");
            }
        }
    }
    let w = on_day("[ ] 甲\ntodo_account_state=v1;g=connected;m=connected;a=connected");
    assert!(
        lines(&w, WidgetSize::Large4x4)
            .iter()
            .any(|(t, _)| t == "3 個帳號")
    );
}
