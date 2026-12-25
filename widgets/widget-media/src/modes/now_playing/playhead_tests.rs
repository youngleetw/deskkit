//! 播放位置：兩次遙測之間每秒前進、暫停時不動、看不到進度時不重繪。

use deskkit_sdk::media_timeline::{MediaTimeline, NORMAL_RATE, STATE_KEY};

use super::*;

const AT: u64 = 1_800_000_000_000;

fn line(position_ms: u64, at_ms: u64) -> MediaTimeline {
    MediaTimeline {
        position_ms,
        at_ms,
        rate_permille: NORMAL_RATE,
        length_ms: 243_000,
        can_seek: true,
    }
}

/// 宿主送來的時間軸與同一批遙測。
fn feed(w: &mut NowPlayingMode, title: &str, line: MediaTimeline, now_ms: u64) -> bool {
    let wire = format!("{STATE_KEY} = {}", line.to_wire());
    assert!(w.on_config_changed(&wire).is_ok());
    let mut batch = track(title, "M83", "Hurry Up");
    batch.timestamp_ms = now_ms;
    if let Some(media) = &mut batch.media {
        media.is_playing = line.rate_permille > 0;
        // 宿主算好的秒數停在採樣當時，卡片以時間軸為準
        media.position_secs = 1;
    }
    w.on_telemetry(&batch)
}

fn playing(size: WidgetSize) -> NowPlayingMode {
    let mut w = player(DEVICES);
    assert!(feed(&mut w, "Midnight City", line(98_400, AT), AT));
    let _ = flat(&w, size);
    w
}

#[test]
fn the_card_advances_one_second_every_second_between_samples() {
    let size = WidgetSize::Large4x4;
    let mut w = playing(size);
    let mut now = AT;
    for second in 1..=60 {
        let next = w.next_tick(now);
        assert!(next > now && next <= now + 1_000);
        assert!(!w.on_wakeup(next - 1), "還沒到下一秒就不重繪");
        assert!(w.on_wakeup(next));
        now = next;
        let elapsed = 98 + second;
        for wanted in [elapsed, 243 - elapsed, 243] {
            let wanted = NowPlayingMode::format_mm_ss(wanted);
            assert!(says(&w, size, &wanted), "{second} {wanted}");
        }
        #[allow(clippy::cast_precision_loss)]
        let ratio = elapsed as f32 / 243.0;
        assert!((w.progress_ratio() - ratio).abs() < 0.001);
        // 同一條時間軸的遙測不會把位置拉走，也不多重繪
        if second % 2 == 0 {
            assert!(!feed(&mut w, "Midnight City", line(98_400, AT), now));
        }
    }
}

#[test]
fn a_paused_card_does_not_move_or_wake() {
    let mut w = playing(WidgetSize::Medium4x2);
    let paused = MediaTimeline {
        rate_permille: 0,
        ..line(105_000, AT + 7_000)
    };
    assert!(feed(&mut w, "Midnight City", paused, AT + 7_000));
    assert!(has(&w, WidgetSize::Medium4x2, "01:45"));
    let now = AT + 30_000;
    assert_eq!(w.next_tick(now), now + IDLE_WAKE_MS);
    assert!(!w.on_wakeup(now));
    assert!(has(&w, WidgetSize::Medium4x2, "01:45"));

    // 剛按下暫停、播放器還沒回報：立刻停住
    let mut w = playing(WidgetSize::Medium4x2);
    assert!(w.on_wakeup(AT + 2_000));
    assert!(w.on_action("play_pause"));
    assert_eq!(w.next_tick(AT + 2_000), AT + 2_000 + IDLE_WAKE_MS);
    assert!(!w.on_wakeup(AT + 9_000));
    assert!(has(&w, WidgetSize::Medium4x2, "01:40"));
}

/// 看不到進度的尺寸與設定、打開裝置清單時：不每秒醒來，也不因為位置改變重繪。
#[test]
fn cards_without_a_timeline_stay_asleep() {
    let mut hidden = player(&format!("show_timeline = false\n{DEVICES}"));
    assert!(feed(&mut hidden, "Midnight City", line(98_400, AT), AT));
    let _ = flat(&hidden, WidgetSize::Large4x4);
    let mut open = playing(WidgetSize::Large4x4);
    assert!(open.on_action(outputs::OPEN));
    let _ = flat(&open, WidgetSize::Large4x4);
    let small = playing(WidgetSize::Small2x2);
    for mut w in [hidden, open, small] {
        assert_eq!(w.next_tick(AT), AT + IDLE_WAKE_MS);
        assert!(!w.on_wakeup(AT + 5_000));
        assert!(!feed(&mut w, "Midnight City", line(98_400, AT), AT + 6_000));
        // 換到看得到進度的尺寸時，已經是目前的位置
        assert!(w.media.as_ref().is_some_and(|m| m.position_secs == 104));
    }
}

#[test]
fn a_new_track_and_a_jump_are_shown_at_once() {
    let size = WidgetSize::Medium4x2;
    let mut w = playing(size);
    assert!(feed(
        &mut w,
        "Midnight City",
        line(200_000, AT + 1_000),
        AT + 1_000
    ));
    assert!(has(&w, size, "03:20"));
    assert!(feed(&mut w, "Wait", line(0, AT + 2_000), AT + 2_000));
    assert!(has(&w, size, "00:00") && says(&w, size, "Wait"));
    // 沒有時間軸（舊宿主或沒有總長）：用遙測裡的秒數
    assert!(w.on_config_changed(&format!("{STATE_KEY} = none")).is_ok());
    assert!(w.on_telemetry(&track("Midnight City", "M83", "")));
    assert!(has(&w, size, "01:38"));
    // 設定重送時的空值不會清掉時間軸
    let mut w = playing(size);
    assert!(w.on_config_changed(&format!("{STATE_KEY} = ")).is_ok());
    assert!(w.on_wakeup(AT + 2_000));
}
