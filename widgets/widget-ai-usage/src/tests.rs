use std::fmt::Write as _;

use deskkit_sdk::{FONT_CAPTION_MIN_DIP, SemanticColor, ThemeMode};

use super::*;
use crate::data::{LiveStatus, Window};

/// 2025-12-29 17:20（UTC+8）的固定時間，測試用。
const NOW_S: u64 = 1_767_000_000;
const NOW_MS: u64 = NOW_S * 1_000;
const HOUR: u64 = 3_600;
const DAY: u64 = 86_400;

/// 有名稱列與更新按鈕、版面相近的四種尺寸；1×2、2×1 與 2×4 另有各自的測試。
const CARDS: [WidgetSize; 4] = [
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];

fn widget(config: &str) -> AiUsageWidget {
    let mut w = AiUsageWidget::default();
    assert!(w.on_init(config).is_ok());
    w
}

fn configure(w: &mut AiUsageWidget, config: &str) {
    assert!(w.on_config_changed(config).is_ok());
}

fn usage<'a>(w: &'a AiUsageWidget, key: &str) -> &'a data::ProviderUsage {
    &w.usage.providers[data::ai_provider_index(key).unwrap_or(0)]
}

fn shown<'a>(w: &'a AiUsageWidget, key: &str) -> Shown<'a> {
    w.usage.shown(data::ai_provider_index(key).unwrap_or(0))
}

fn flat_for(w: &AiUsageWidget, size: WidgetSize) -> Vec<FlatUiNode> {
    let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
    ctx.timestamp_ms = NOW_MS;
    w.on_render_flat(&ctx)
}

/// 所有文字（窄空白換成一般空白，方便比對）；「剩」與後面的百分比是同一個數值的兩個節點，合成一句。
fn texts(flat: &[FlatUiNode]) -> Vec<String> {
    let mut joined: Vec<String> = Vec::new();
    for content in contents(flat) {
        match joined.last_mut() {
            Some(word) if content.ends_with('%') && matches!(word.as_str(), "剩" | "已用") => {
                *word = format!("{word} {content}");
            }
            _ => joined.push(content),
        }
    }
    joined
}

fn contents(flat: &[FlatUiNode]) -> Vec<String> {
    flat.iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::Text { content, .. } => {
                let content = content.trim_start_matches("[center]");
                Some(content.replace('\u{200a}', " "))
            }
            _ => None,
        })
        .collect()
}

fn count(flat: &[FlatUiNode], wanted: &str) -> usize {
    texts(flat).iter().filter(|t| *t == wanted).count()
}

fn has_text(flat: &[FlatUiNode], wanted: &str) -> bool {
    count(flat, wanted) > 0
}

fn buttons(flat: &[FlatUiNode]) -> Vec<(String, String)> {
    flat.iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::Button {
                action_id, label, ..
            } => Some((action_id.clone(), label.clone())),
            _ => None,
        })
        .collect()
}

fn bars(flat: &[FlatUiNode]) -> Vec<(f32, SemanticColor)> {
    flat.iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::RangeBar {
                start,
                end,
                start_color,
                end_color,
                ..
            } => {
                // 宿主靠「起訖同色、終點為 0」辨識單色比例條
                assert!(start_color == end_color && end.abs() < f32::EPSILON);
                Some((*start, *start_color))
            }
            _ => None,
        })
        .collect()
}

/// 與使用者提供的設計圖相同的資料（圖中的 Google Gemini 沒有資料來源）。
fn reference() -> String {
    format!(
        "host_tz_offset_min=480\nai_live_state = v2|ok|{NOW_S}\
         |codex;ok;ChatGPT Free;,2592000,0,{}\
         |claude;ok;;,18000,3,{};,604800,82,{}\
         |gemini;ok;Google AI Pro;Gemini,604800,0,{};Gemini,18000,0,{};Claude/GPT,604800,0,;Claude/GPT,18000,0,",
        NOW_S + 29 * DAY + 23 * HOUR,
        NOW_S + 4 * HOUR + 54 * 60,
        NOW_S + DAY + 17 * HOUR,
        NOW_S + 6 * DAY + 23 * HOUR,
        NOW_S + 4 * HOUR + 59 * 60,
    )
}

/// Codex 已登入、Claude 未登入，宿主沒有提到其餘服務。
fn codex_only() -> String {
    format!(
        "ai_live_state = v2|ok|{NOW_S}|codex;ok;;,18000,42,{};,604800,29,{}|claude;signed_out;",
        NOW_S + 2 * HOUR + 6 * 60,
        NOW_S + 3 * DAY + 11 * HOUR
    )
}

fn all_with_status(host: &str, status: &str) -> String {
    let entries: Vec<String> = PROVIDERS
        .iter()
        .filter(|p| p.offered)
        .map(|p| format!("{};{status};", p.id))
        .collect();
    format!("ai_live_state = v2|{host}|{NOW_S}|{}", entries.join("|"))
}

/// 四個服務都有資料，每項額度都有重置時間；方案名稱到長度上限。
fn crowded() -> String {
    let at = NOW_S + DAY;
    let mut many = String::new();
    for i in 0..8 {
        let window = if i % 2 == 0 { 18_000 } else { 604_800 };
        let _ = write!(many, ";Group {i},{window},{},{at}", i * 9);
    }
    let plan = "Google AI Ultra for Business EDU";
    format!(
        "host_tz_offset_min=480\nai_live_state = v2|ok|{NOW_S}|gemini;ok;{plan}{many}\
         |claude;ok;{plan};,18000,100,{at};,604800,100,{at}\
         |codex;ok;{plan};,18000,100,{at};,604800,100,{at}|openrouter;ok;{plan};,credits,26,"
    )
}

// ---- 資料 ----

#[test]
fn reads_v2_quotas_plans_and_windows() {
    let w = widget(&reference());
    let antigravity = usage(&w, "gemini");
    assert_eq!(antigravity.status, LiveStatus::Ok);
    assert_eq!(antigravity.plan, "Google AI Pro");
    let rows: Vec<(&str, Window)> = antigravity
        .quotas
        .iter()
        .map(|q| (q.group.as_str(), q.window))
        .collect();
    assert_eq!(
        rows,
        [
            ("Gemini", Window::Seconds(604_800)),
            ("Gemini", Window::Seconds(18_000)),
            ("Claude/GPT", Window::Seconds(604_800)),
            ("Claude/GPT", Window::Seconds(18_000)),
        ]
    );
    assert_eq!(antigravity.quotas[3].reset_s, None);
    assert_eq!(usage(&w, "claude").plan, "");
    assert_eq!(usage(&w, "codex").quotas[0].window.label(), "每月");
}

/// 舊版宿主的 v1 格式仍可讀；`OpenRouter` 只有點數。
#[test]
fn still_reads_v1() {
    let w = widget(
        "ai_live_state = v1|ok|5|codex,ok,17,,9,|claude,ok,250,7,,|gemini,signed_out,3,4,,|openrouter,ok,26,,,",
    );
    let codex = &usage(&w, "codex").quotas;
    assert_eq!(codex.len(), 1);
    assert_eq!((codex[0].used_pct, codex[0].reset_s), (17, Some(9)));
    // 超出 0–100 的數值視為缺失
    let claude = &usage(&w, "claude").quotas;
    assert_eq!(claude.len(), 1);
    assert_eq!(claude[0].window.label(), "每週");
    assert_eq!(shown(&w, "gemini"), Shown::SignedOut);
    assert_eq!(usage(&w, "gemini").quotas, []);
    assert_eq!(usage(&w, "openrouter").quotas[0].window.label(), "點數");
    // 不認得的版本一律忽略
    let mut w = w;
    configure(&mut w, "ai_live_state = v9|ok|5|codex;ok;;,18000,99,");
    assert_eq!(usage(&w, "codex").quotas[0].used_pct, 17);
}

#[test]
fn windows_are_named_by_length() {
    for (secs, wanted) in [
        (18_000, "5 小時"),
        (86_400, "每日"),
        (604_800, "每週"),
        (604_200, "每週"),
        (28 * DAY, "每月"),
        (31 * DAY, "每月"),
        (365 * DAY, "每年"),
        (3 * DAY, "3 天"),
        (12 * HOUR, "12 小時"),
        (900, "15 分鐘"),
        (1, "1 分鐘"),
    ] {
        assert_eq!(Window::Seconds(secs).label(), wanted, "{secs}");
    }
}

/// 壞掉或惡意的內容不會讓卡面出現標記、過長名稱、不明服務或超量的列。
#[test]
fn hostile_wire_is_contained() {
    let long = "長".repeat(500);
    let many = ";G,18000,1,".repeat(500);
    let w = widget(&format!(
        "ai_live_state = v2|ok|x|evil;ok;P;,1,1,1|gemini;ok;[today]{long};[bar]\u{7},18000,5,;,,300,;;x,y;,18000,-1,\
         |claude;ok;{many}|codex;???;"
    ));
    let antigravity = usage(&w, "gemini");
    assert_eq!(antigravity.plan.chars().count(), 32);
    assert_eq!(antigravity.quotas.len(), 1);
    assert_eq!(antigravity.quotas[0].group, "bar");
    assert_eq!(usage(&w, "claude").quotas.len(), 8);
    assert_eq!(shown(&w, "codex"), Shown::NoData);
    assert_eq!(w.usage.updated_s, None);
    for size in WidgetSize::ALL {
        let flat = flat_for(&w, size);
        assert!(texts(&flat).iter().all(|t| !t.contains('[')), "{size:?}");
    }
}

#[test]
fn failed_update_keeps_last_official_values_and_says_so() {
    let mut w = widget(&codex_only());
    let before = usage(&w, "codex").quotas.clone();
    configure(
        &mut w,
        "ai_live_state = v2|failed||codex;error;|claude;unknown;",
    );
    assert_eq!(usage(&w, "codex").quotas, before);
    assert!(matches!(
        shown(&w, "codex"),
        Shown::Data { stale: true, .. }
    ));
    // 未登入的服務之後狀態不明：不會變成有資料
    assert_eq!(shown(&w, "claude"), Shown::Failed);
    for size in CARDS {
        let flat = flat_for(&w, size);
        assert!(has_text(&flat, "剩 58%"), "{size:?}");
        assert!(has_text(&flat, "上次結果"), "{size:?}: {:?}", texts(&flat));
    }
    // 宿主快取帶著上次數值的失敗狀態（重新啟動後）
    let restarted = widget("ai_live_state = v2|failed|5|codex;error;;,18000,42,");
    assert!(matches!(
        shown(&restarted, "codex"),
        Shown::Data { stale: true, .. }
    ));
    // 登出後不保留任何數值
    configure(&mut w, "ai_live_state = v2|ok|6|codex;signed_out;");
    assert_eq!(shown(&w, "codex"), Shown::SignedOut);
    assert_eq!(usage(&w, "codex").quotas, []);
}

#[test]
fn low_quota_turns_orange_below_twenty_and_red_below_ten() {
    use SemanticColor::{Coral, Danger, Warning};
    for (used, color) in [(80, Coral), (81, Warning), (90, Warning), (91, Danger)] {
        assert_eq!(
            MetricMode::Remaining.metric(used, Coral),
            (100 - used, color)
        );
        assert_eq!(MetricMode::Used.metric(used, Coral), (used, color));
    }
}

#[test]
fn reset_countdowns() {
    let phrase = |left: u64| view::reset_phrase(Some(NOW_S + left), NOW_MS).unwrap_or_default();
    assert_eq!(phrase(29 * DAY + 23 * HOUR), "29 天 23 小時後重置");
    assert_eq!(phrase(2 * HOUR + 6 * 60), "2 小時 06 分後重置");
    assert_eq!(phrase(125), "2 分鐘後重置");
    assert_eq!(phrase(0), "即將重置");
    assert_eq!(
        view::reset_phrase(Some(NOW_S - 5), NOW_MS).as_deref(),
        Some("即將重置")
    );
    assert_eq!(view::reset_phrase(None, NOW_MS), None);
}

// ---- 卡面 ----

/// 4×4 與設計圖相同的資料：區塊順序、名稱、方案、額度名稱、百分比、重置倒數與頁尾。
#[test]
fn large_card_matches_the_reference_content() {
    use SemanticColor::{Accent, Coral, Teal, Warning};
    let mut w = widget(&reference());
    configure(&mut w, "show_openrouter = false");
    let flat = flat_for(&w, WidgetSize::Large4x4);
    let expected = [
        "Google Antigravity",
        "Google AI Pro",
        "Gemini · 每週",
        "剩 100%",
        "6 天 23 小時後重置",
        "Gemini · 5 小時",
        "剩 100%",
        "4 小時 59 分後重置",
        "Claude/GPT · 每週",
        "剩 100%",
        "Claude/GPT · 5 小時",
        "剩 100%",
        "Claude 訂閱（Pro/Max）",
        "5 小時",
        "剩 97%",
        "4 小時 54 分後重置",
        "每週",
        "剩 18%",
        "1 天 17 小時後重置",
        "ChatGPT / Codex 訂閱",
        "ChatGPT Free",
        "每月",
        "剩 100%",
        "29 天 23 小時後重置",
        "更新於 17:20",
    ];
    assert_eq!(texts(&flat), expected);
    let colors: Vec<SemanticColor> = bars(&flat).iter().map(|(_, c)| *c).collect();
    assert_eq!(
        colors,
        [Accent, Accent, Accent, Accent, Coral, Warning, Teal]
    );
    assert_eq!(buttons(&flat), [("fetch_now".to_string(), String::new())]);
    let dividers = flat
        .iter()
        .filter(|n| matches!(n.kind, FlatNodeKind::Divider { .. }))
        .count();
    assert_eq!(dividers, 2);
}

/// 服務拒絕連線：保留上一次的數值並寫明原因；恢復後標示消失。
#[test]
fn refused_connection_is_named_on_the_card() {
    let mut w = widget(&codex_only());
    let before = usage(&w, "codex").quotas.clone();
    configure(&mut w, "ai_live_state = v2|ok|5|codex;refused;");
    assert_eq!(usage(&w, "codex").quotas, before);
    let marked = |w: &AiUsageWidget, size, mark: &str| {
        texts(&flat_for(w, size)).iter().any(|t| t.contains(mark))
    };
    for size in CARDS {
        assert!(has_text(&flat_for(&w, size), "剩 58%"), "{size:?}");
        assert!(marked(&w, size, "服務拒絕連線"), "{size:?}");
    }
    configure(&mut w, &codex_only());
    for size in CARDS {
        assert!(!marked(&w, size, "服務拒絕連線"), "{size:?}");
        assert!(!marked(&w, size, "上次結果"), "{size:?}");
    }
}

/// 沒有資料的五種狀態在每種尺寸都有完整的說明與動作，而且沒有任何數字、方案或倒數。
#[test]
fn states_without_data_are_finished_at_every_size() {
    for (host, status, headline, action) in [
        ("ok", "signed_out", "請登入帳號", Some("open_accounts")),
        ("failed", "signed_out", "請登入帳號", Some("open_accounts")),
        ("syncing", "unknown", "更新中…", None),
        ("ok", "unknown", "還沒有用量", Some("fetch_now")),
        ("ok", "ok", "還沒有用量", Some("fetch_now")),
        ("failed", "error", "無法取得用量", Some("fetch_now")),
        ("ok", "refused", "服務拒絕連線", Some("fetch_now")),
    ] {
        let w = widget(&all_with_status(host, status));
        for size in CARDS {
            let flat = flat_for(&w, size);
            assert_eq!(count(&flat, headline), 1, "{size:?} {status}");
            assert!(
                texts(&flat)
                    .iter()
                    .all(|t| !t.contains('%') && !t.contains("後重置"))
            );
            // 沒有值時不畫空的進度條
            assert_eq!(bars(&flat), []);
            let found = buttons(&flat);
            match action {
                Some(id) => assert!(found.iter().any(|(a, _)| a == id), "{size:?} {found:?}"),
                None => assert!(
                    found
                        .iter()
                        .all(|(a, _)| matches!(a.as_str(), "next_provider" | "fetch_now"))
                ),
            }
            if status == "signed_out" {
                // 不逐一列出服務，只有一個「新增帳號」鈕
                assert_eq!(
                    found,
                    [("open_accounts".to_string(), "新增帳號".to_string())]
                );
                assert_eq!(services(&flat), Vec::<&str>::new());
            }
        }
    }
    // 還沒有收到宿主的任何狀態：不假裝正在更新
    assert!(has_text(
        &flat_for(&AiUsageWidget::default(), WidgetSize::Large4x4),
        "還沒有用量"
    ));
}

/// 有服務已登入時不列出未登入的服務；2×2 也不會停在未登入的服務上。
#[test]
fn signed_out_services_leave_the_card() {
    let mut w = widget(&format!(
        "ai_live_state = v2|ok|{NOW_S}|codex;signed_out;|claude;ok;;,18000,42,|gemini;signed_out;|openrouter;signed_out;"
    ));
    for size in CARDS {
        let flat = flat_for(&w, size);
        assert!(has_text(&flat, "剩 58%"), "{size:?}");
        assert!(
            !texts(&flat)
                .iter()
                .any(|t| t.contains("ChatGPT") || t.contains("登入"))
        );
        let found = buttons(&flat);
        assert!(found.iter().all(|(a, _)| a == "fetch_now"), "{found:?}");
    }
    assert!(!w.on_action("next_provider"));
}

/// 已登入但沒有結果的服務合併為一列；同步中不顯示重新整理鈕。
#[test]
fn services_without_a_result_share_one_quiet_row() {
    let wire = |host: &str, claude: &str, openrouter: &str| {
        format!(
            "ai_live_state = v2|{host}|{NOW_S}|codex;ok;;,18000,42,|claude;{claude};|gemini;signed_out;|openrouter;{openrouter};"
        )
    };
    for (host, claude, openrouter, name, state) in [
        ("failed", "error", "signed_out", "Claude", "無法取得用量"),
        (
            "failed",
            "error",
            "error",
            "Claude 訂閱,OpenRouter",
            "無法取得用量",
        ),
        (
            "syncing",
            "unknown",
            "unknown",
            "Claude 訂閱,OpenRouter",
            "更新中…",
        ),
        ("ok", "refused", "signed_out", "Claude", "服務拒絕連線"),
        (
            "ok",
            "refused",
            "error",
            "Claude 訂閱,OpenRouter",
            "無法取得用量",
        ),
        ("ok", "unknown", "signed_out", "Claude", "還沒有用量"),
        (
            "ok",
            "error",
            "unknown",
            "Claude 訂閱,OpenRouter",
            "還沒有用量",
        ),
    ] {
        let w = widget(&wire(host, claude, openrouter));
        for size in &CARDS[1..] {
            let flat = flat_for(&w, *size);
            // 只有一個服務時寫出名稱；多個時只有圖示，名稱留給朗讀
            let spoken: Vec<&str> = flat
                .iter()
                .filter_map(|n| n.accessible_label.as_deref())
                .collect();
            assert!(name.split(',').all(|n| spoken.contains(&n)), "{spoken:?}");
            assert_eq!(count(&flat, state), 1, "{size:?}");
        }
    }
}

/// 四個服務都有資料時任何尺寸都不會漏掉服務；收起的額度一定寫明數量。
#[test]
fn nothing_is_dropped_without_saying_so() {
    let w = widget(&crowded());
    for (size, names) in [
        (
            WidgetSize::Medium4x2,
            ["Antigravity", "Claude", "ChatGPT", "OpenRouter"],
        ),
        (
            WidgetSize::Large4x4,
            [
                "Google Antigravity",
                "Claude 訂閱（Pro/Max）",
                "ChatGPT / Codex 訂閱",
                "OpenRouter",
            ],
        ),
        (
            WidgetSize::XLarge6x4,
            [
                "Google Antigravity",
                "Claude 訂閱（Pro/Max）",
                "ChatGPT / Codex 訂閱",
                "OpenRouter",
            ],
        ),
    ] {
        let flat = flat_for(&w, size);
        for name in names {
            assert!(has_text(&flat, name), "{size:?} {name}");
        }
        let hidden: usize = texts(&flat)
            .iter()
            .filter_map(|t| {
                t.strip_prefix("另有 ")?
                    .trim_end_matches("額度")
                    .strip_suffix(" 項")?
                    .parse::<usize>()
                    .ok()
            })
            .sum();
        // 6×4 右欄另外標出剩餘最少的一項
        let extra = usize::from(size == WidgetSize::XLarge6x4);
        assert_eq!(bars(&flat).len() - extra + hidden, 13, "{size:?}");
        // 收起的是剩餘最多的：最緊的一項（已用 63%）一定看得到
        assert!(has_text(&flat, "剩 37%"), "{size:?}");
    }
    // 2×2：選定服務最緊的兩個群組
    let mut w = w;
    configure(&mut w, "active_provider = gemini");
    let flat = flat_for(&w, WidgetSize::Small2x2);
    assert!(has_text(&flat, "剩 37%") && has_text(&flat, "剩 46%"));
    assert!(has_text(&flat, "另有 6 項"));
}

/// 版面規劃以任意數量的區塊計算：五個服務也不會超出預算。
#[test]
fn five_services_fit_by_compacting() {
    view::assert_five_sections_fit();
}

/// 2×2 的 Antigravity 每個群組取最緊的一項，並寫明是哪個時段。
#[test]
fn small_card_picks_the_tightest_window_of_each_group() {
    let w = widget(&format!(
        "active_provider = gemini\nai_live_state = v2|ok|1|gemini;ok;Pro;Gemini,604800,10,;Gemini,18000,30,{};Claude/GPT,604800,95,;Claude/GPT,18000,0,",
        NOW_S + 2 * HOUR
    ));
    let flat = flat_for(&w, WidgetSize::Small2x2);
    assert_eq!(
        texts(&flat),
        [
            "Antigravity",
            "Gemini",
            "剩 70%",
            "5 小時 · 2 小時後重置",
            "Claude/GPT",
            "剩 5%",
            "每週",
            "另有 2 項",
        ]
    );
    assert_eq!(bars(&flat)[1].1, SemanticColor::Danger);
}

/// 「已用量」閱讀模式套用到整張卡。
#[test]
fn metric_mode_used_applies_everywhere() {
    let mut w = widget(&reference());
    configure(&mut w, "metric_mode = used");
    for size in CARDS {
        let flat = flat_for(&w, size);
        assert!(texts(&flat).iter().all(|t| !t.contains('剩')), "{size:?}");
        assert!(texts(&flat).iter().any(|t| t.starts_with("已用 ")));
    }
    assert!(has_text(&flat_for(&w, WidgetSize::Large4x4), "已用 82%"));
}

#[test]
fn footer_shows_the_local_time_of_the_last_success() {
    let mut w = widget(&reference());
    let footer = |w: &AiUsageWidget| {
        texts(&flat_for(w, WidgetSize::Large4x4))
            .into_iter()
            .find(|t| t.starts_with("更新於"))
    };
    assert_eq!(footer(&w).as_deref(), Some("更新於 17:20"));
    // 不是今天：加上日期
    let yesterday = format!("ai_live_state = v2|ok|{}|codex;ok;;,18000,1,", NOW_S - DAY);
    configure(&mut w, &yesterday);
    assert_eq!(footer(&w).as_deref(), Some("更新於 12/28 17:20"));
    // 宿主沒有提供時區：不顯示可能錯誤的時間
    assert_eq!(footer(&widget(&codex_only())), None);
}

/// 任何狀態與尺寸的文字都不低於下限，也沒有自行截斷的省略號。
#[test]
fn text_is_never_smaller_than_the_minimum() {
    for config in [
        String::new(),
        codex_only(),
        reference(),
        crowded(),
        all_with_status("ok", "signed_out"),
    ] {
        let w = widget(&config);
        for card in WidgetSize::ALL {
            for node in flat_for(&w, card) {
                if let FlatNodeKind::Text { content, size, .. } = &node.kind {
                    assert!(*size >= FONT_CAPTION_MIN_DIP, "{card:?} {content}: {size}");
                }
            }
        }
    }
}

/// 朗讀文字：每項額度是一整句，圖示與組成它的文字不重複唸，純圖示按鈕有名稱。
#[test]
fn every_quota_is_read_as_one_sentence() {
    let w = widget(&reference());
    let flat = flat_for(&w, WidgetSize::Large4x4);
    let spoken: Vec<&str> = flat
        .iter()
        .filter_map(|n| n.accessible_label.as_deref())
        .collect();
    assert!(
        spoken.contains(&"Claude 訂閱 每週 剩 18% 1 天 17 小時後重置"),
        "{spoken:?}"
    );
    assert!(
        spoken
            .iter()
            .all(|s| !s.contains("icon:") && *s != "剩 100%")
    );
    let small = flat_for(&w, WidgetSize::Small2x2);
    assert!(
        small
            .iter()
            .any(|n| n.accessible_label.as_deref() == Some("切換服務"))
    );
}

/// 2×2 固定寫出其他服務的數量；其他服務快用完時是警示色，目前這一個快用完不算。
#[test]
fn small_card_warns_about_the_other_services() {
    let more = |picked: &str, claude: u8| {
        let flat = flat_for(
            &widget(&format!(
                "active_provider = {picked}\nai_live_state = v2|ok|{NOW_S}|codex;ok;;,18000,42,|claude;ok;;,18000,1,;,604800,{claude},|openrouter;ok;;,credits,10,"
            )),
            WidgetSize::Small2x2,
        );
        flat.into_iter().find_map(|n| match n.kind {
            FlatNodeKind::Text { content, color, .. } if content == "+2" => Some(color),
            _ => None,
        })
    };
    for picked in ["codex", "openrouter"] {
        assert_eq!(more(picked, 80), Some(SemanticColor::Secondary));
        assert_eq!(more(picked, 81), Some(SemanticColor::Warning));
        assert_eq!(more(picked, 95), Some(SemanticColor::Danger));
    }
    assert_eq!(more("claude", 95), Some(SemanticColor::Secondary));
}

/// 沒有任何數值時，每個尺寸的標題都是整張卡的名稱。
#[test]
fn cards_without_data_share_one_title() {
    for wire in [
        all_with_status("failed", "error"),
        format!("ai_live_state = v2|failed|{NOW_S}|codex;error;|claude;signed_out;"),
    ] {
        for size in CARDS {
            let flat = flat_for(&widget(&wire), size);
            assert!(has_text(&flat, "AI 使用量"), "{size:?}");
            assert_eq!(services(&flat), Vec::<&str>::new(), "{size:?}");
        }
    }
}

/// 已登入的服務都設為不顯示時，不會說「請登入帳號」。
#[test]
fn hidden_linked_services_are_not_called_signed_out() {
    let wire = format!(
        "show_codex = false\nai_live_state = v2|ok|{NOW_S}|gemini;signed_out;|claude;signed_out;\
         |codex;ok;;,18000,42,|openrouter;signed_out;"
    );
    for size in CARDS {
        let flat = flat_for(&widget(&wire), size);
        assert!(!has_text(&flat, "請登入帳號"), "{size:?}");
        assert!(has_text(&flat, "未選擇任何服務"), "{size:?}");
    }
}

// ---- 許多服務 ----

/// 前 `n` 個服務都有 5 小時與每週兩項額度。
fn many(n: usize) -> String {
    let mut out = format!("host_tz_offset_min=480\nai_live_state = v2|ok|{NOW_S}");
    for (i, provider) in PROVIDERS.iter().take(n).enumerate() {
        let _ = write!(
            out,
            "|{};ok;Pro;,18000,{i},{at};,604800,{},{at}",
            provider.id,
            i + 20,
            at = NOW_S + DAY
        );
    }
    out
}

/// 一頁裡看得到的服務（依圖示）。
fn services(flat: &[FlatUiNode]) -> Vec<&'static str> {
    let mut found: Vec<&'static str> = flat
        .iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::Image { asset_id, .. } => {
                let icon = asset_id.strip_prefix("icon:")?.split(':').next()?;
                PROVIDERS.iter().find(|p| p.icon == icon).map(|p| p.id)
            }
            _ => None,
        })
        .collect();
    // 摘要與重置時間表也有圖示：依固定順序，每個服務只算一次
    found.sort_by_key(|id| data::ai_provider_index(id));
    found.dedup();
    found
}

/// 每個尺寸在 1、2、3、4、6、10 個服務時一頁顯示幾個；翻頁後每個服務都看得到，順序不變。
#[test]
fn every_size_pages_through_all_linked_services() {
    for (size, expected) in [
        (WidgetSize::Medium4x2, [1, 2, 3, 4, 3, 3]),
        (WidgetSize::Large4x4, [1, 2, 3, 4, 6, 8]),
        (WidgetSize::XLarge6x4, [1, 2, 3, 4, 6, 10]),
    ] {
        for (n, per_page) in [1, 2, 3, 4, 6, 10].into_iter().zip(expected) {
            let mut w = widget(&many(n));
            let mut seen = Vec::new();
            for _ in 0..n.div_ceil(per_page) {
                let flat = flat_for(&w, size);
                let page = services(&flat);
                assert!(page.len() <= per_page, "{size:?} {n}: {page:?}");
                let others = n - page.len();
                assert_eq!(
                    has_text(&flat, &format!("另有 {others} 個服務")),
                    others > 0,
                    "{size:?} {n}: {:?}",
                    texts(&flat)
                );
                let pager = buttons(&flat).iter().any(|(a, _)| a == "next_page");
                assert_eq!(pager, others > 0);
                seen.extend(page);
                assert!(w.on_action("next_page"));
            }
            let order: Vec<&str> = PROVIDERS.iter().take(n).map(|p| p.id).collect();
            assert_eq!(seen, order, "{size:?} {n}");
            // 最後一頁之後回到第一頁
            assert_eq!(services(&flat_for(&w, size)).first(), order.first());
        }
    }
}

/// 2×2 一次一個服務，切換鈕依固定順序走過全部服務。
#[test]
fn small_card_steps_through_every_linked_service() {
    let mut w = widget(&format!("active_provider = gemini\n{}", many(6)));
    let mut seen = Vec::new();
    for _ in 0..6 {
        let flat = flat_for(&w, WidgetSize::Small2x2);
        assert!(buttons(&flat).iter().any(|(a, _)| a == "next_provider"));
        seen.extend(services(&flat));
        assert!(w.on_action("next_provider"));
    }
    let order: Vec<&str> = PROVIDERS.iter().take(6).map(|p| p.id).collect();
    assert_eq!(seen, order);
}

/// 線路順序與用量高低都不影響排列；沒有提到、未登入與不認得的服務不出現，也不影響其他服務。
#[test]
fn order_is_stable_and_unknown_services_are_skipped() {
    let w = widget(
        "ai_live_state = v2|ok|5|poe;ok;;,balance,,,1250,points|future-ai;ok;X;,18000,1,|kimi;signed_out;\
         |copilot;ok;;,2592000,10,|codex;ok;;,18000,1,|;;;|grok",
    );
    for size in &CARDS[1..] {
        let flat = flat_for(&w, *size);
        // Grok 有提到但沒有狀態：是沒有資料的一列
        assert_eq!(services(&flat), ["codex", "copilot", "grok", "poe"]);
    }
}

/// 後來加入的服務會與前面的同色：同一張卡片上改用沒有人用的顏色，最早的服務不變。
#[test]
fn services_on_one_card_have_their_own_colors() {
    let ids: Vec<&str> = PROVIDERS.iter().skip(13).map(|p| p.id).take(6).collect();
    let mut wire = String::from("ai_live_state = v2|ok|5|codex;ok;;,18000,1,|claude;ok;;,18000,1,");
    for id in &ids {
        wire += &["|", id, ";ok;;,18000,1,"].concat();
    }
    let w = widget(&wire);
    let mut seen = Vec::new();
    for id in ["codex", "claude"].iter().chain(&ids) {
        let idx = data::ai_provider_index(id).expect("known");
        let color = w.usage.provider(idx).color;
        assert!(!seen.contains(&color), "{id}");
        seen.push(color);
    }
    let codex = data::ai_provider_index("codex").expect("known");
    assert_eq!(seen[0], PROVIDERS[codex].color);
}

/// 4×2 只有一筆餘額：寫出服務回報的組成與更新時間；沒有回報就只有金額，不補內容。
#[test]
fn a_single_balance_fills_the_wide_card_with_reported_facts() {
    let parts =
        "deepseek;ok;;,balance,,,1234.56,cny;儲值,part,,,1134.56,cny;贈送,part,,,100.00,cny";
    let full = widget(&format!("ai_live_state = v2|ok|5|{parts}"));
    let flat = flat_for(&full, WidgetSize::Medium4x2);
    for wanted in ["餘額", "¥1,234.56", "儲值", "¥1,134.56", "贈送", "¥100.00"] {
        assert!(has_text(&flat, wanted), "{wanted}: {:?}", texts(&flat));
    }
    for size in [
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        assert!(has_text(&flat_for(&full, size), "¥1,134.56"), "{size:?}");
    }
    let plain = widget("ai_live_state = v2|ok|5|deepseek;ok;;,balance,,,1234.56,cny");
    let flat = flat_for(&plain, WidgetSize::Medium4x2);
    assert!(has_text(&flat, "¥1,234.56") && !has_text(&flat, "儲值"));
    // 不是餘額的組成不會單獨變成內容
    let alone = widget("ai_live_state = v2|ok|5|deepseek;ok;;儲值,part,,,1.00,cny");
    assert_eq!(shown(&alone, "deepseek"), Shown::NoData);
}

/// 兩種幣別都有餘額：放得下時各寫一項，放不下時寫明還有一項；每種尺寸都不會只看到一種。
#[test]
fn a_second_currency_is_shown_or_counted() {
    const TWO: &str = "deepseek;ok;;,balance,,,1234.56,cny;美元餘額,part,,,5.00,usd";
    let alone = widget(&format!("ai_live_state = v2|ok|5|{TWO}"));
    let several = widget(&format!(
        "active_provider = deepseek\nai_live_state = v2|ok|5|{TWO}|poe;ok;;,balance,,,1250,points|kilo;ok;;,balance,,,3,usd"
    ));
    for size in CARDS {
        for w in [&alone, &several] {
            let flat = flat_for(w, size);
            let told = texts(&flat)
                .iter()
                .any(|t| t.contains("$5.00") || t.contains("另有 1 項") || t.contains("餘額 +1"));
            assert!(told, "{size:?}: {:?}", texts(&flat));
        }
    }
    assert!(has_text(&flat_for(&alone, WidgetSize::Medium4x2), "$5.00"));
    let flat = flat_for(&alone, WidgetSize::Small2x2);
    let spoken = |n: &FlatUiNode| {
        n.accessible_label.as_deref() == Some("DeepSeek 餘額 ¥1,234.56，另有 1 項")
    };
    assert!(flat.iter().any(spoken));
}

/// 沒有上限的餘額只寫數量：沒有進度條與百分比；與其他額度並存時也看得到或計入收起的項數。
#[test]
fn balances_have_no_bar_and_no_percentage() {
    let w = widget("ai_live_state = v2|ok|5|poe;ok;;,balance,,,1250,points");
    for size in CARDS {
        let flat = flat_for(&w, size);
        assert!(
            has_text(&flat, "餘額") && has_text(&flat, "1,250 點"),
            "{size:?}"
        );
        assert_eq!(bars(&flat), []);
        assert!(texts(&flat).iter().all(|t| !t.contains('%')));
        let spoken = |n: &FlatUiNode| n.accessible_label.as_deref() == Some("Poe 餘額 1,250 點");
        assert!(flat.iter().any(spoken), "{size:?}");
    }
    let both = widget(
        "active_provider = kimi\nai_live_state = v2|ok|5|kimi;ok;Plus;,18000,40,;,rolling,20,;,balance,,,8.5,usd",
    );
    for size in [WidgetSize::Small2x2, WidgetSize::Large4x4] {
        assert!(has_text(&flat_for(&both, size), "餘額 $8.50"), "{size:?}");
    }
    assert!(has_text(&flat_for(&both, WidgetSize::Large4x4), "滾動時段"));
    let amount = |text: &str| {
        let w = widget(&format!(
            "ai_live_state = v2|ok|5|kilo;ok;;,balance,,,{text}"
        ));
        usage(&w, "kilo").balance.map(data::Balance::text)
    };
    for (wire, wanted) in [
        ("0,points", Some("0 點")),
        ("999999999,points", Some("999,999,999 點")),
        ("1000.25,points", Some("1,000.25 點")),
        ("12.5,usd", Some("$12.50")),
        ("8.8,cny", Some("¥8.80")),
        ("-1,points", None),
        ("1e9,points", None),
        ("12.345,usd", None),
        ("9999999999,points", None),
        ("5,eur", None),
        (",points", None),
    ] {
        assert_eq!(amount(wire).as_deref(), wanted, "{wire}");
    }
    // 沒有可信的數量：當作沒有資料
    let bad = widget("ai_live_state = v2|ok|5|kilo;ok;;,balance,,,abc,points");
    assert_eq!(shown(&bad, "kilo"), Shown::NoData);
}

/// 沒有開放的服務不能從卡片登入；「新增帳號」不直接登入。
#[test]
fn only_offered_services_have_a_login_action() {
    let manifest = include_str!("../manifest.toml");
    for provider in &PROVIDERS {
        // Hugging Face 與 Poe 要看編譯時有沒有用戶端識別碼；欄位固定宣告，開放與否由宿主決定
        let declared = provider.offered || matches!(provider.id, "huggingface" | "poe");
        // 用金鑰、官方程式或較晚加入的服務只在設定頁加入，沒有卡片上的登入動作
        let first = data::ai_provider_index(provider.id).is_some_and(|at| at < 13);
        let action = format!("id = \"login_{}\"", provider.id);
        let login = declared && first;
        assert_eq!(manifest.contains(&action), login, "{}", provider.id);
        let key = format!("key = \"show_{}\"", provider.id);
        assert_eq!(manifest.contains(&key), declared, "{}", provider.id);
    }
    for action in ["next_page", "open_accounts"] {
        assert!(manifest.contains(&format!("id = \"{action}\"")));
    }
}

// ---- 動作與同步 ----

#[test]
fn sync_result_with_unchanged_settings_keeps_the_provider_picked_on_the_card() {
    let active = |w: &AiUsageWidget| PROVIDERS[w.active_idx].id;
    let saved = "active_provider = codex\nshow_codex = true\nshow_claude = true";
    let mut w = widget(saved);
    assert_eq!(active(&w), "codex");
    configure(&mut w, &crowded());
    assert!(w.on_action("next_provider"));
    assert_eq!(active(&w), "openrouter");
    // 背景同步結果寫回 ai_live_state：宿主推送完整設定，active_provider 仍是舊值
    configure(&mut w, &format!("{saved}\n{}", codex_only()));
    assert_eq!(active(&w), "openrouter");
    assert_eq!(usage(&w, "codex").quotas[0].used_pct, 42);
    // 使用者在管理中心真的改了服務：套用
    configure(&mut w, "active_provider = claude");
    assert_eq!(active(&w), "claude");
    // 沒有設定過時預設是 Codex
    assert_eq!(active(&widget("")), "codex");
}

#[test]
fn switch_button_only_sits_on_the_small_card() {
    let mut w = widget(&codex_only());
    for size in CARDS {
        let found = buttons(&flat_for(&w, size));
        assert!(
            found.iter().all(|(a, _)| a != "next_provider"),
            "只連結一個服務時不需要切換：{size:?}"
        );
    }
    let two = widget(&reference());
    for size in CARDS {
        assert_eq!(
            buttons(&flat_for(&two, size))
                .iter()
                .any(|(a, _)| a == "next_provider"),
            size == WidgetSize::Small2x2,
            "{size:?}"
        );
    }
    let others: Vec<String> = PROVIDERS
        .iter()
        .filter(|p| p.id != "codex")
        .map(|p| format!("show_{} = false", p.id))
        .collect();
    configure(&mut w, &others.join("\n"));
    let only_refresh = [("fetch_now".to_string(), String::new())];
    assert_eq!(buttons(&flat_for(&w, WidgetSize::Small2x2)), only_refresh);
    assert!(!w.on_action("next_provider"));
    configure(&mut w, "show_codex = false");
    assert!(has_text(
        &flat_for(&w, WidgetSize::Small2x2),
        "未選擇任何服務"
    ));
    w.last_fetch_request_ms = 0;
    let _ = w.on_wakeup(NOW_MS);
    assert_eq!(w.last_fetch_request_ms, 0);
}

#[test]
fn fetch_requests_are_rate_limited_by_the_widget() {
    let mut w = widget("sync_interval_min = 1");
    // 間隔下限 10 分鐘
    assert_eq!(w.sync_interval_min, 10);
    for (minute, expected) in [(0, 0), (9, 0), (10, 10)] {
        let _ = w.on_wakeup(NOW_MS + minute * 60_000);
        assert_eq!(w.last_fetch_request_ms, NOW_MS + expected * 60_000);
    }
}

/// 每分鐘醒來一次，同步與每分鐘的重繪和每秒喚醒時相同。
#[test]
fn asks_only_for_the_wakeups_it_needs() {
    let start = NOW_MS / 60_000 * 60_000 + 20_250;
    let run = |every_second: bool| {
        let mut w = widget(&codex_only());
        let (mut now, mut wakes, mut seen) = (start, 0_u32, Vec::new());
        while now < start + 3_600_000 {
            let requested = w.last_fetch_request_ms;
            let dirty = w.on_wakeup(now);
            wakes += 1;
            if dirty || w.last_fetch_request_ms != requested {
                seen.push((now / 1_000, dirty, w.last_fetch_request_ms));
            }
            assert!(w.next_wakeup(now) > now);
            now = if every_second {
                (now / 1_000 + 1) * 1_000
            } else {
                w.next_wakeup(now).min(now + 60_000)
            };
        }
        (wakes, seen)
    };
    let ((often, expected), (few, seen)) = (run(true), run(false));
    assert_eq!(seen, expected);
    assert!(often >= 3_600);
    assert!((60..=70).contains(&few), "{few}");
}

/// 只有卡面上有倒數時才每分鐘重繪。
#[test]
fn minute_redraws_need_a_countdown() {
    let mut w = widget(&codex_only());
    assert!(w.on_wakeup(NOW_MS));
    assert!(!w.on_wakeup(NOW_MS + 1_000));
    let mut idle = widget("ai_live_state = v2|ok|1|openrouter;ok;;,credits,26,");
    assert!(!idle.on_wakeup(NOW_MS));
}

/// 宿主不再提供示意資料：不認得的宿主狀態（包括舊版的 `preview`）視為更新失敗，不會顯示任何數值。
#[test]
fn sample_data_is_never_shown() {
    let failed = widget("ai_live_state = v2|failed||").usage;
    assert_ne!(failed, LiveUsage::default());
    for wire in [
        "v2|preview|1|codex;ok;Plus;,18000,42,",
        "v1|preview|1|codex,ok,42,29,,",
        "v2|helper_missing|",
    ] {
        assert_eq!(widget(&format!("ai_live_state = {wire}")).usage, failed);
    }
}

/// 既有使用者的設定鍵、選項值與預設值不變；更新間隔改為下拉選單後，
/// 舊的數值欄位存得出來的每個值（10–120、每 5 分鐘）仍是合法選項。
#[test]
fn manifest_keeps_every_saved_key_and_value() {
    /// 最早的服務，順序不變。
    const FIRST: [&str; 11] = [
        "codex",
        "claude",
        "gemini",
        "openrouter",
        "kimi",
        "opencode",
        "mistral",
        "minimax",
        "huggingface",
        "kilo",
        "poe",
    ];
    // 之後加入的服務依對照表的順序
    let later: Vec<&str> = PROVIDERS.iter().skip(13).map(|p| p.id).collect();
    let manifest = include_str!("../manifest.toml").replace("\r\n", "\n");
    let blocks: Vec<&str> = manifest
        .split("[[actions]]")
        .next()
        .unwrap_or("")
        .split("[[config]]\n")
        .skip(1)
        .collect();
    let owned =
        |values: &[&str]| -> Vec<String> { values.iter().map(ToString::to_string).collect() };
    let intervals: Vec<String> = (10..=120).step_by(5).map(|n: u16| n.to_string()).collect();
    let expected = [
        (
            "metric_mode",
            "choice",
            "remaining",
            owned(&["remaining", "used"]),
        ),
        (
            "active_provider",
            "choice",
            "codex",
            owned(&[&FIRST[..], &later[..]].concat()),
        ),
        ("show_codex", "bool", "true", Vec::new()),
        ("show_claude", "bool", "true", Vec::new()),
        ("show_gemini", "bool", "true", Vec::new()),
        ("show_openrouter", "bool", "true", Vec::new()),
        ("show_kimi", "bool", "true", Vec::new()),
        ("show_opencode", "bool", "true", Vec::new()),
        ("show_mistral", "bool", "true", Vec::new()),
        ("show_minimax", "bool", "true", Vec::new()),
        ("show_huggingface", "bool", "true", Vec::new()),
        ("show_kilo", "bool", "true", Vec::new()),
        ("show_poe", "bool", "true", Vec::new()),
        ("sync_interval_min", "choice", "15", intervals.clone()),
    ];
    let shown: Vec<String> = later.iter().map(|id| format!("show_{id}")).collect();
    let mut expected = expected.to_vec();
    expected.extend(
        shown
            .iter()
            .map(|key| (key.as_str(), "bool", "true", Vec::new())),
    );
    assert_eq!(blocks.len(), expected.len());
    for (key, kind, default, options) in expected {
        let block = blocks
            .iter()
            .find(|b| b.contains(&format!("key = \"{key}\"\n")))
            .copied()
            .unwrap_or("");
        assert!(block.contains(&format!("type = \"{kind}\"\n")), "{key}");
        assert!(
            block.contains(&format!("default = \"{default}\"\n")),
            "{key}"
        );
        assert_eq!(
            block.contains("presentation = \"account_source\"\n"),
            key.starts_with("show_"),
            "{key}"
        );
        let values: Vec<&str> = block
            .lines()
            .filter_map(|l| l.strip_prefix("value = \"")?.strip_suffix('"'))
            .collect();
        assert_eq!(values, options, "{key}");
    }
    for minutes in intervals {
        let mut w = AiUsageWidget::default();
        assert!(w.on_init(&format!("sync_interval_min = {minutes}")).is_ok());
        assert_eq!(w.sync_interval_min.to_string(), minutes);
    }
}

// ---- 1×2、2×1、2×4 ----

/// 1×2 與 2×1 顯示所有服務中剩餘最少的一項，不論 2×2 選的是哪個服務。
#[test]
fn slim_cards_show_the_tightest_quota_of_all_services() {
    let w = widget(&reference());
    let narrow = flat_for(&w, WidgetSize::Narrow1x2);
    assert_eq!(services(&narrow), ["claude"]);
    assert_eq!(texts(&narrow), ["每週", "18%", "剩餘"]);
    let short = flat_for(&w, WidgetSize::Short2x1);
    assert_eq!(services(&short), ["claude"]);
    assert_eq!(texts(&short), ["Claude", "剩 18%", "每週 · 1 天後重置"]);
    for flat in [&narrow, &short] {
        assert_eq!(bars(flat), [(0.18, SemanticColor::Warning)]);
        assert_eq!(buttons(flat), []);
        let spoken = |n: &FlatUiNode| {
            let label = n.accessible_label.as_deref().unwrap_or_default();
            label.starts_with("Claude 訂閱 ") && label.contains("18%") && label.contains("每週")
        };
        assert!(flat.iter().any(spoken));
    }
    // 有群組的服務：2×1 寫群組，圖示就是服務
    let w = widget("ai_live_state = v2|ok|1|gemini;ok;Pro;Gemini,18000,3,;Claude/GPT,604800,95,");
    let short = flat_for(&w, WidgetSize::Short2x1);
    assert_eq!(texts(&short), ["Claude/GPT", "剩 5%", "每週"]);
}

/// 細長尺寸沒有標題與按鈕，每種狀態都有完整的說法；上次結果與更新中也看得到。
#[test]
fn slim_cards_name_every_state() {
    for (host, status, narrow, short) in [
        ("ok", "signed_out", "請登入帳號", "請登入帳號"),
        ("syncing", "unknown", "更新中…", "更新中…"),
        ("ok", "unknown", "還沒有用量", "還沒有用量"),
        ("failed", "error", "無法取得用量", "無法取得用量"),
        ("ok", "refused", "服務拒絕連線", "服務拒絕連線"),
    ] {
        let w = widget(&all_with_status(host, status));
        let flat = flat_for(&w, WidgetSize::Narrow1x2);
        assert_eq!(texts(&flat).concat(), narrow);
        assert_eq!(buttons(&flat), []);
        let flat = flat_for(&w, WidgetSize::Short2x1);
        assert!(has_text(&flat, short), "{status}");
        assert_eq!(buttons(&flat), []);
    }
    let mut w = widget(&codex_only());
    configure(&mut w, "ai_live_state = v2|failed||codex;error;");
    for size in [WidgetSize::Narrow1x2, WidgetSize::Short2x1] {
        assert!(has_text(&flat_for(&w, size), "上次結果"), "{size:?}");
    }
    assert!(w.on_action("fetch_now"));
    for size in [WidgetSize::Narrow1x2, WidgetSize::Short2x1] {
        assert!(has_text(&flat_for(&w, size), "更新中…"), "{size:?}");
    }
    let none: Vec<String> = PROVIDERS
        .iter()
        .map(|p| format!("show_{} = false", p.id))
        .collect();
    let flat = flat_for(&widget(&none.join("\n")), WidgetSize::Narrow1x2);
    assert_eq!(texts(&flat).concat(), "未選擇服務");
}

/// 只有餘額的服務在 1×2 用短寫，無條件捨去；2×1 寫完整數量。
#[test]
fn slim_cards_shorten_large_balances() {
    for (wire, wanted) in [
        ("1250,points", "1,250"),
        ("34900,points", "3.4 萬"),
        ("999999999,points", "9.9 億"),
        ("12.5,usd", "$12.50"),
        ("1234.99,usd", "$1,234"),
        ("0,points", "0"),
    ] {
        let w = widget(&format!(
            "ai_live_state = v2|ok|5|kilo;ok;;,balance,,,{wire}"
        ));
        let flat = flat_for(&w, WidgetSize::Narrow1x2);
        assert!(has_text(&flat, wanted), "{wire}: {:?}", texts(&flat));
        assert_eq!(bars(&flat), []);
    }
    let w = widget("ai_live_state = v2|ok|5|kilo;ok;;,balance,,,34900,points");
    assert!(has_text(&flat_for(&w, WidgetSize::Short2x1), "34,900 點"));
}

/// 2×4 一頁最多六個服務，翻頁後每個服務都看得到；四個以內每項額度都看得到。
#[test]
fn tall_card_lists_every_service() {
    for (n, pages) in [(1, 1), (2, 1), (3, 1), (4, 1), (6, 1), (10, 2)] {
        let mut w = widget(&many(n));
        let mut seen = Vec::new();
        for _ in 0..pages {
            let flat = flat_for(&w, WidgetSize::Tall2x4);
            let page = services(&flat);
            let others = n - page.len();
            assert_eq!(has_text(&flat, &format!("+{others}")), others > 0);
            let quotas = if page.len() <= 4 { 2 } else { 1 };
            assert_eq!(bars(&flat).len(), page.len() * quotas, "{n}");
            assert_eq!(has_text(&flat, "接下來重置"), n == 3);
            seen.extend(page);
            assert!(w.on_action("next_page"));
        }
        let order: Vec<&str> = PROVIDERS.iter().take(n).map(|p| p.id).collect();
        assert_eq!(seen, order);
    }
}

/// 2×4 兩個群組的額度各在群組名稱下方，朗讀時每一項都說出群組。
#[test]
fn tall_card_keeps_groups_apart() {
    let flat = flat_for(&widget(&reference()), WidgetSize::Tall2x4);
    let spoken: Vec<&str> = flat
        .iter()
        .filter_map(|n| n.accessible_label.as_deref())
        .collect();
    for start in [
        "Google Antigravity Gemini 每週 剩 100%",
        "Google Antigravity Claude/GPT 5 小時 剩 100%",
    ] {
        assert!(spoken.iter().any(|s| s.starts_with(start)), "{spoken:?}");
    }
}

/// 2×4 每項額度的時段在百分比與進度條上方，和其他尺寸相同。
#[test]
fn tall_card_names_each_quota_above_its_bar() {
    // 兩個服務時剩下的高度仍列出接下來的重置時間
    let two = widget(&format!(
        "ai_live_state = v2|ok|1|gemini;ok;Pro;Gemini,604800,93,{0};Gemini,18000,0,{0};Claude/GPT,604800,85,{0};Claude/GPT,18000,0,{0}|codex;ok;Plus;,18000,42,{0};,604800,29,{0}",
        NOW_S + 2 * HOUR
    ));
    let flat = flat_for(&two, WidgetSize::Tall2x4);
    assert_eq!(bars(&flat).len(), 6);
    assert!(has_text(&flat, "接下來重置"), "{:?}", texts(&flat));
    for config in [reference(), many(4), codex_only()] {
        let flat = flat_for(&widget(&config), WidgetSize::Tall2x4);
        let labels = |t: &str| {
            ["5 小時", "每週", "每月", "點數"]
                .iter()
                .any(|l| t.contains(l))
        };
        let mut waiting = false;
        let mut seen = 0;
        for node in &flat {
            match &node.kind {
                FlatNodeKind::Text { content, .. } if content == "接下來重置" => break,
                FlatNodeKind::Text { content, .. } if labels(content) => waiting = true,
                FlatNodeKind::RangeBar { .. } => {
                    assert!(waiting, "{:?}", texts(&flat));
                    waiting = false;
                    seen += 1;
                }
                _ => {}
            }
        }
        assert!(seen >= 2);
    }
}

/// 2×4 只有一部分服務是上次結果時標出是哪幾個；放不下全部額度時寫明收起幾項。
#[test]
fn tall_card_marks_old_results_and_hidden_quotas() {
    let mut w = widget(&many(3));
    configure(&mut w, "ai_live_state = v2|ok|5|claude;error;");
    let flat = flat_for(&w, WidgetSize::Tall2x4);
    assert_eq!(count(&flat, "上次"), 1);
    assert!(has_text(&flat, "部分為上次結果"));
    configure(&mut w, "ai_live_state = v2|ok|5|claude;refused;");
    assert!(has_text(&flat_for(&w, WidgetSize::Tall2x4), "服務拒絕連線"));
    let flat = flat_for(&widget(&crowded()), WidgetSize::Tall2x4);
    assert!(has_text(&flat, "+7 項"), "{:?}", texts(&flat));
    assert!(has_text(&flat, "剩 37%"));
}

// ---- 立即更新 ----

/// 2×2 以上剛好一個更新按鈕：共用的箭頭，或沒有資料時的「重試」；還沒登入與細長尺寸沒有。
#[test]
fn every_card_has_exactly_one_way_to_refresh() {
    let count = |w: &AiUsageWidget, size| {
        let found = buttons(&flat_for(w, size));
        found.iter().filter(|(a, _)| a == "fetch_now").count()
    };
    for config in [
        codex_only(),
        reference(),
        crowded(),
        many(6),
        many(12),
        all_with_status("ok", "unknown"),
        all_with_status("failed", "error"),
        all_with_status("syncing", "unknown"),
        String::new(),
    ] {
        let w = widget(&config);
        for size in WidgetSize::ALL {
            assert_eq!(
                count(&w, size),
                usize::from(!size.is_slim()),
                "{size:?} {config}"
            );
        }
    }
    let w = widget(&all_with_status("ok", "signed_out"));
    assert!(WidgetSize::ALL.iter().all(|size| count(&w, *size) == 0));
}

/// 按下後轉動並寫「更新中…」，宿主回報後結束；一分鐘內再按只說剛更新過，不再送出要求。
#[test]
fn refresh_follows_the_host_result() {
    use deskkit_sdk::refresh::{Outcome, RESULT_KEY};
    let icon = |w: &AiUsageWidget, size| {
        flat_for(w, size).into_iter().find_map(|n| match n.kind {
            FlatNodeKind::Button {
                action_id, icon, ..
            } if action_id == "fetch_now" => icon,
            _ => None,
        })
    };
    let sizes = WidgetSize::ALL.into_iter().filter(|s| !s.is_slim());
    for config in [codex_only(), many(6), all_with_status("failed", "error")] {
        let mut w = widget(&config);
        assert!(w.on_action("fetch_now"));
        for size in sizes.clone() {
            assert_eq!(icon(&w, size).as_deref(), Some("refresh:busy"), "{size:?}");
            assert!(has_text(&flat_for(&w, size), "更新中…"), "{size:?}");
        }
        configure(
            &mut w,
            &format!("{RESULT_KEY} = {}", Outcome::Done.to_wire(1)),
        );
        assert_eq!(
            icon(&w, WidgetSize::Large4x4).as_deref(),
            Some("refresh:done")
        );
        w.last_fetch_request_ms = 7;
        assert!(w.on_action("fetch_now"));
        assert_eq!(w.last_fetch_request_ms, 7);
        if config == codex_only() {
            for size in sizes.clone() {
                assert!(has_text(&flat_for(&w, size), "剛更新過"), "{size:?}");
            }
        }
    }
    let manifest =
        deskkit_sdk::WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("toml");
    assert_eq!(
        manifest.refresh_action(&std::collections::BTreeMap::new()),
        Some("fetch_now")
    );
    assert_eq!(manifest.widget.sizes, WidgetSize::ALL);
}

// ---- 4×4 與 6×4 的資訊 ----

/// 重置前還有多久、週期過了多少、用量快慢與每天可用都由官方數值算出；缺資料時不顯示。
#[test]
fn derived_facts_are_plain_arithmetic() {
    use crate::view::facts::{Pace, allowance, average, clock, elapsed_pct, pace};
    let quota = |window, used_pct, left: Option<u64>| data::Quota {
        group: String::new(),
        window,
        used_pct,
        reset_s: left.map(|left| NOW_S + left),
    };
    let week = Window::Seconds(7 * DAY);
    let half = |used| quota(week, used, Some(7 * DAY / 2));
    assert_eq!(elapsed_pct(&half(0), NOW_MS), Some(50));
    for (used, wanted) in [
        (39, Pace::Slow),
        (40, Pace::Even),
        (60, Pace::Even),
        (61, Pace::Fast),
        (100, Pace::Spent),
    ] {
        assert_eq!(pace(&half(used), NOW_MS), Some(wanted), "{used}");
    }
    let share = |q: &crate::data::Quota| {
        allowance(q, NOW_MS).map(|(name, share)| format!("{name} {share}"))
    };
    assert_eq!(share(&half(30)).as_deref(), Some("每天可用 20%"));
    assert_eq!(share(&half(99)).as_deref(), Some("每天可用 不到 1%"));
    // 接近重置：剩下的額度要撐得過剩下的時間
    for (used, elapsed, wanted) in [
        (93, 83, Pace::Fast),
        (85, 83, Pace::Even),
        (50, 50, Pace::Even),
        (95, 96, Pace::Even),
        (30, 4, Pace::New),
        (100, 99, Pace::Spent),
    ] {
        let left = 7 * DAY * (100 - elapsed) / 100;
        let quota = quota(week, used, Some(left));
        assert_eq!(elapsed_pct(&quota, NOW_MS).map(u64::from), Some(elapsed));
        assert_eq!(pace(&quota, NOW_MS), Some(wanted), "{used}/{elapsed}");
    }
    let hours = quota(Window::Seconds(5 * HOUR), 50, Some(2 * HOUR));
    assert_eq!(share(&hours).as_deref(), Some("每小時可用 25%"));
    // 到目前為止的平均與「可用」同單位；時段過了不到一個單位時不寫
    let used =
        |q: &crate::data::Quota| average(q, NOW_MS).map(|(name, share)| format!("{name} {share}"));
    assert_eq!(used(&half(30)).as_deref(), Some("平均每天用 8%"));
    assert_eq!(used(&hours).as_deref(), Some("平均每小時用 16%"));
    assert_eq!(used(&quota(week, 5, Some(7 * DAY - HOUR))), None);
    for unknown in [
        quota(week, 5, None),
        quota(Window::Rolling, 5, Some(DAY)),
        quota(week, 5, Some(0)),
        // 重置時間比時段還長：資料對不起來
        quota(Window::Seconds(5 * HOUR), 5, Some(DAY)),
    ] {
        assert_eq!(elapsed_pct(&unknown, NOW_MS), None);
        assert_eq!(pace(&unknown, NOW_MS), None);
        assert_eq!(average(&unknown, NOW_MS), None);
    }
    let at = |left| clock(NOW_S + left, NOW_MS, Some(480)).unwrap_or_default();
    assert_eq!(at(HOUR), "今天 18:20");
    assert_eq!(at(DAY), "明天 17:20");
    assert_eq!(at(3 * DAY), "1/1 17:20");
    assert_eq!(clock(NOW_S, NOW_MS, None), None);
}

/// 只有一個服務時每項額度寫出全部細節，而不是放大數字。
#[test]
fn one_service_shows_every_detail_on_large_cards() {
    let w = widget(&format!("host_tz_offset_min=480\n{}", codex_only()));
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        let flat = flat_for(&w, size);
        for name in ["週期已過", "步調", "開始", "重置"] {
            assert_eq!(count(&flat, name), 2, "{size:?} {name}");
        }
        // 已用只是剩餘的另一種說法，不重複寫
        assert_eq!(count(&flat, "已用"), 0);
        let all = texts(&flat);
        for pair in [["每小時可用", "27%"], ["每天可用", "20%"]] {
            assert!(all.windows(2).any(|w| w == pair), "{size:?}: {all:?}");
        }
        for value in ["今天 19:26", "1/2 04:20"] {
            assert!(
                has_text(&flat, value),
                "{size:?} {value}: {:?}",
                texts(&flat)
            );
        }
        for node in &flat {
            if let FlatNodeKind::Text { content, size, .. } = &node.kind {
                assert!(*size <= 26.0, "{content}: {size}");
            }
        }
    }
}

/// 一個服務有四項額度的 4×4：對照表下方補上平均還能用多少；剛開始的時段不列。
#[test]
fn a_service_with_four_quotas_also_shows_what_is_left_per_day() {
    let week = NOW_S + 27 * HOUR;
    let hours = NOW_S + 5 * HOUR - 60;
    let w = widget(&format!(
        "host_tz_offset_min=480\nai_live_state = v2|ok|{NOW_S}|gemini;ok;Google AI Pro;\
         Gemini,604800,93,{week};Gemini,18000,0,{hours};\
         Claude/GPT,604800,85,{week};Claude/GPT,18000,0,{hours}"
    ));
    let flat = flat_for(&w, WidgetSize::Large4x4);
    let all = texts(&flat);
    let shares: Vec<&String> = all.iter().filter(|t| t.contains("可用")).collect();
    assert_eq!(shares.len(), 2, "{all:?}");
    assert!(shares.iter().all(|t| t.ends_with("每天可用")), "{shares:?}");
}

/// 6×4：最多四個服務時右欄是剩餘最少的一項與由近到遠的重置時間；五個以上時橫排在下方。
#[test]
fn wide_card_adds_the_tightest_quota_and_the_next_resets() {
    let flat = flat_for(&widget(&reference()), WidgetSize::XLarge6x4);
    assert_eq!(count(&flat, "剩餘最少"), 1);
    let all = texts(&flat);
    let list = all.iter().skip_while(|t| *t != "接下來重置");
    let clocks: Vec<&str> = list
        .map(String::as_str)
        .filter(|t| t.contains(':'))
        .collect();
    assert_eq!(
        clocks[..5],
        [
            "今天 22:14",
            "今天 22:19",
            "12/31 10:20",
            "1/5 16:20",
            "1/28 16:20"
        ]
    );
    let flat = flat_for(&widget(&many(6)), WidgetSize::XLarge6x4);
    assert_eq!(bars(&flat).len(), 12);
    assert!(has_text(&flat, "剩餘用量") && has_text(&flat, "接下來重置"));
    // 十個服務：兩項額度都在，名稱與方案也在
    let flat = flat_for(&widget(&many(10)), WidgetSize::XLarge6x4);
    assert_eq!(bars(&flat).len(), 20);
    assert_eq!(count(&flat, "Pro"), 10);
}

// ---- 用量紀錄與走勢圖 ----

const HOUR_MS: u64 = 3_600_000;

/// 每小時成功更新一次、共 `hours` 小時的小工具；最後一次在 [`NOW_MS`]。
fn recorded(hours: u64, entries: &str) -> AiUsageWidget {
    let mut w = AiUsageWidget::default();
    w.on_init("host_tz_offset_min=480").unwrap();
    for back in (0..hours).rev() {
        let at_ms = NOW_MS - back * HOUR_MS;
        w.last_timestamp_ms = at_ms;
        w.on_config_changed(&format!(
            "ai_live_state = v2|ok|{}|{entries}",
            at_ms / 1_000
        ))
        .unwrap();
    }
    w
}

fn two_windows(status: &str, session: u8, weekly: u8) -> String {
    format!(
        "codex;{status};Plus;,18000,{session},{};,604800,{weekly},{}",
        NOW_S + 2 * HOUR,
        NOW_S + 3 * DAY
    )
}

fn charts(flat: &[FlatUiNode]) -> Vec<&Vec<f32>> {
    let chart = |n: &'_ FlatUiNode| matches!(n.kind, FlatNodeKind::Sparkline { .. });
    flat.iter()
        .filter(|n| chart(n))
        .filter_map(|n| match &n.kind {
            FlatNodeKind::Sparkline { primary, .. } => Some(primary),
            _ => None,
        })
        .collect()
}

/// 真實紀錄還不夠時不畫圖，位置由其他資訊使用；夠了才出現，而且只寫實際涵蓋的時間。
#[test]
fn charts_appear_only_after_enough_real_samples() {
    for (hours, wanted) in [(1, 0), (6, 0), (7, 1), (24, 1), (25, 2), (400, 2)] {
        let w = recorded(hours, &two_windows("ok", 40, 60));
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert_eq!(
                charts(&flat_for(&w, size)).len(),
                wanted,
                "{hours} {size:?}"
            );
        }
    }
    let flat = flat_for(
        &recorded(7, &two_windows("ok", 40, 60)),
        WidgetSize::XLarge6x4,
    );
    assert!(has_text(&flat, "近 6 小時"));
    let flat = flat_for(
        &recorded(400, &two_windows("ok", 40, 60)),
        WidgetSize::XLarge6x4,
    );
    assert!(has_text(&flat, "近 24 小時") && has_text(&flat, "近 7 天"));
    // 剩餘量模式畫剩餘量
    assert!(charts(&flat)[0].iter().all(|v| (v - 0.6).abs() < 0.001));
}

/// 紀錄有上限、可以原樣讀回，不含方案名稱；失敗、重複與登出都不留下多餘的內容。
#[test]
fn history_is_bounded_and_private() {
    use crate::history::History;
    let w = recorded(400, &two_windows("ok", 40, 60));
    let saved = w.history.to_text();
    assert_eq!(History::parse(&saved), w.history);
    assert!(!saved.contains("Plus") && saved.len() < 2 * (2 * 168 + 60));

    // 全部服務、每個八項額度：仍遠低於 64 KB 的保存上限
    let many: Vec<String> = PROVIDERS
        .iter()
        .map(|p| {
            let quotas: Vec<String> = (0..8).map(|n| format!("群組{n},604800,100,")).collect();
            format!("{};ok;;{}", p.id, quotas.join(";"))
        })
        .collect();
    let text = recorded(200, &many.join("|")).history.to_text();
    assert!(text.len() < 24 * 1_024, "{}", text.len());

    let mut w = recorded(30, &two_windows("ok", 40, 60));
    let before = w.history.clone();
    let send = |w: &mut AiUsageWidget, at_s: u64, entries: &str| {
        w.on_config_changed(&format!("ai_live_state = v2|ok|{at_s}|{entries}"))
            .unwrap();
    };
    // 更新失敗時帶著的舊數值不算新的紀錄；較舊的結果不會改寫後來的紀錄
    send(&mut w, NOW_S + HOUR, &two_windows("error", 99, 99));
    send(&mut w, NOW_S - 5 * HOUR, &two_windows("ok", 99, 99));
    assert_eq!(w.history, before);
    send(&mut w, NOW_S + HOUR, "codex;signed_out;");
    assert_eq!(w.history, History::default());

    for broken in [
        "",
        "2\ncodex;,每週;1;0a",
        "1\nnobody;,每週;1;0a",
        "1\ncodex;x;y;z\ncodex",
    ] {
        assert_eq!(History::parse(broken), History::default(), "{broken}");
    }
}

/// 沒有開機的時間以直線連接；太久沒有更新時不畫圖。
#[test]
fn gaps_are_joined_and_old_records_are_not_drawn() {
    let mut w = AiUsageWidget::default();
    let mut at = |back: u64, used: u8| {
        w.on_config_changed(&format!(
            "ai_live_state = v2|ok|{}|{}",
            NOW_S - back * HOUR,
            two_windows("ok", used, 0)
        ))
        .unwrap();
    };
    for (back, used) in [(12, 0), (11, 0), (10, 10), (4, 40), (1, 40), (0, 50)] {
        at(back, used);
    }
    let codex = &w.usage.providers[data::ai_provider_index("codex").unwrap()];
    let trend = w.history.trend("codex", &codex.quotas[0], NOW_MS).unwrap();
    assert_eq!(trend.hours, 12);
    assert_eq!(
        trend.used,
        [0, 0, 10, 15, 20, 25, 30, 35, 40, 40, 40, 40, 50]
    );
    let later = NOW_MS + 5 * HOUR_MS;
    assert_eq!(w.history.trend("codex", &codex.quotas[0], later), None);
}

/// 沒有開機的期間額度重置過：不畫成慢慢下降，維持前一筆，到下一筆才落下。
#[test]
fn a_reset_during_a_gap_is_not_drawn_as_a_slope() {
    let mut w = AiUsageWidget::default();
    for (back, used) in [(9, 60), (8, 70), (7, 80), (3, 5), (1, 15), (0, 20)] {
        w.on_config_changed(&format!(
            "ai_live_state = v2|ok|{}|{}",
            NOW_S - back * HOUR,
            two_windows("ok", used, 0)
        ))
        .unwrap();
    }
    let codex = &w.usage.providers[data::ai_provider_index("codex").unwrap()];
    let trend = w.history.trend("codex", &codex.quotas[0], NOW_MS).unwrap();
    assert_eq!(trend.used, [60, 70, 80, 80, 80, 80, 5, 10, 15, 20]);
}

/// 三、四個服務：每項倒數都在進度條下方各佔一行，4×4 沒有「剩餘最少」；
/// 每項額度都有重置時間（最高的情況）時也一樣。
#[test]
fn four_services_keep_every_countdown_under_its_bar() {
    let at = |left: u64| NOW_S + left;
    let (h5, week) = (at(2 * HOUR), at(3 * DAY));
    let two = format!(";,18000,40,{h5};,604800,60,{week}");
    let all = format!(
        "ai_live_state = v2|ok|{NOW_S}|codex;ok;Plus{two}|claude;ok;Pro{two}|openrouter;ok;;,credits,10,|gemini;ok;Google AI Pro;Gemini,604800,20,{week};Gemini,18000,10,{h5};Claude/GPT,604800,30,{week};Claude/GPT,18000,0,{h5}"
    );
    let without = |id: &str| {
        let kept: Vec<&str> = all.split('|').filter(|e| !e.starts_with(id)).collect();
        kept.join("|")
    };
    for (wire, countdowns) in [
        (all.clone(), 8),
        (without("openrouter"), 8),
        (without("claude"), 6),
    ] {
        for (size, extra) in [(WidgetSize::Large4x4, 0), (WidgetSize::XLarge6x4, 1)] {
            let flat = flat_for(&widget(&format!("host_tz_offset_min=480\n{wire}")), size);
            let below = texts(&flat)
                .iter()
                .filter(|t| t.ends_with("後重置"))
                .count();
            assert_eq!(below, countdowns + extra, "{size:?} {:?}", texts(&flat));
            assert_eq!(count(&flat, "剩餘最少"), extra, "{size:?}");
        }
    }
}

/// 一個服務一列的大卡片只寫數字：標題說明是剩餘還是已用；快用完的那一項數字與進度條同色。
#[test]
fn lists_of_plain_numbers_say_what_they_count() {
    let quota = |used| format!(",604800,{used},{}", NOW_S + 3 * DAY);
    let services = ["codex", "claude", "copilot", "grok", "kimi", "mistral"];
    let entries: Vec<String> = services
        .iter()
        .enumerate()
        .map(|(at, id)| format!("{id};ok;Pro;{}", quota(if at == 1 { 100 } else { 40 })))
        .collect();
    let mut w = widget(&format!(
        "ai_live_state = v2|ok|{NOW_S}|{}",
        entries.join("|")
    ));
    for (mode, title) in [("remaining", "剩餘用量"), ("used", "已用量")] {
        w.on_config_changed(&format!("metric_mode = {mode}"))
            .unwrap();
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let flat = flat_for(&w, size);
            assert_eq!(count(&flat, title), 1, "{size:?} {mode}");
            let red = |n: &&FlatUiNode| {
                matches!(
                    &n.kind,
                    FlatNodeKind::Text { content, color: SemanticColor::Danger, .. }
                        if content.ends_with('%')
                )
            };
            // 標題列與那個服務自己的一列
            assert_eq!(flat.iter().filter(red).count(), 2, "{size:?} {mode}");
        }
    }
}
