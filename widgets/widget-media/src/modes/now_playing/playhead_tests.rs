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
        track: 7,
        jumps: 0,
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

/// 音量混音器的卡片在播放音樂時也不每秒醒來；切回正在播放就恢復。
#[test]
fn a_mixer_card_is_not_woken_while_music_plays() {
    let mut w = crate::MediaWidget::default();
    assert!(
        w.on_init(&format!("mode = volume-mixer\n{DEVICES}"))
            .is_ok()
    );
    let wire = format!("{STATE_KEY} = {}", line(98_400, AT).to_wire());
    assert!(w.on_config_changed(&wire).is_ok());
    let mut batch = track("Midnight City", "M83", "Hurry Up");
    batch.timestamp_ms = AT;
    let _ = w.on_telemetry(&batch);
    assert!(w.now_playing.is_playing());
    assert_eq!(w.now_playing.next_tick(AT), AT + IDLE_WAKE_MS);

    assert!(w.on_config_changed("mode = now-playing").is_ok());
    assert_eq!(w.now_playing.next_tick(AT), AT + 600);
    assert!(w.on_wakeup(AT + 600));
    assert!(w.on_config_changed("mode = volume-mixer").is_ok());
    assert_eq!(w.now_playing.next_tick(AT + 600), AT + 600 + IDLE_WAKE_MS);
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

/// 同一段內容的小差距停著等，播放器真的往回跳才往回走。
#[test]
fn the_shown_second_never_steps_back_a_little() {
    let size = WidgetSize::Medium4x2;
    // 卡片剛跨到下一秒，接著收到時間早一點的遙測
    let mut w = playing(size);
    assert!(w.on_wakeup(AT + 600));
    assert!(!feed(&mut w, "Midnight City", line(98_400, AT), AT + 590));
    assert!(has(&w, size, "01:39"));

    let at_105 = || {
        let mut w = playing(size);
        assert!(w.on_wakeup(AT + 6_600));
        assert!(has(&w, size, "01:45"));
        w
    };
    // 暫停與繼續時回報的位置慢了一秒多
    let mut w = at_105();
    let paused = MediaTimeline {
        rate_permille: 0,
        ..line(103_900, AT + 7_000)
    };
    let _ = feed(&mut w, "Midnight City", paused, AT + 7_000);
    assert!(has(&w, size, "01:45"));
    let _ = feed(
        &mut w,
        "Midnight City",
        line(103_900, AT + 10_000),
        AT + 10_000,
    );
    assert!(!w.on_wakeup(AT + 12_000));
    assert!(has(&w, size, "01:45"));
    assert!(w.on_wakeup(AT + 12_100));
    assert!(has(&w, size, "01:46"));

    // 播放器回報往回跳一秒，或差了兩秒以上：照實顯示
    let jumped = MediaTimeline {
        jumps: 1,
        ..line(104_000, AT + 7_000)
    };
    for (next, wanted) in [(jumped, "01:44"), (line(102_000, AT + 7_000), "01:42")] {
        let mut w = at_105();
        assert!(feed(&mut w, "Midnight City", next, AT + 7_000));
        assert!(has(&w, size, wanted), "{wanted}");
    }

    // 放開後播放器落在選的位置前面一點
    let mut w = playing(size);
    assert!(drag(&mut w, "pos:0.5000:0.5000"));
    let _ = drag(&mut w, "end:0.5000:0.5000");
    let landed = MediaTimeline {
        jumps: 1,
        ..line(121_200, AT + 500)
    };
    assert!(!feed(&mut w, "Midnight City", landed, AT + 500));
    assert!(!w.on_wakeup(AT + 1_300));
    assert!(has(&w, size, "02:02"));
    assert!(w.on_wakeup(AT + 2_300));
    assert!(has(&w, size, "02:03"));
}

fn seeks() -> Vec<String> {
    deskkit_sdk::notify_stub::take_open_uri_calls()
        .into_iter()
        .filter(|uri| uri.contains("media/seek"))
        .collect()
}

fn drag(w: &mut NowPlayingMode, payload: &str) -> bool {
    w.on_action_with_payload("media_seek", Some(payload))
}

fn seek_bars(w: &NowPlayingMode, size: WidgetSize) -> usize {
    sliders(w, size)
        .iter()
        .filter(|(id, ..)| id == "media_seek")
        .count()
}

/// 按住時顯示手指下的位置，播放器的回報與時間都拉不走它；放開才送出一次。
#[test]
fn dragging_follows_the_pointer_and_seeks_once_on_release() {
    let size = WidgetSize::Large4x4;
    let mut w = playing(size);
    let _ = seeks();
    assert!(drag(&mut w, "pos:0.5000:0.5000"));
    assert!(has(&w, size, "02:02"));
    // 同一條、換過的時間軸與計時都不影響
    assert!(!feed(&mut w, "Midnight City", line(98_400, AT), AT + 2_000));
    assert!(!feed(
        &mut w,
        "Midnight City",
        line(101_000, AT + 3_000),
        AT + 3_000
    ));
    assert!(!w.on_wakeup(AT + 4_000));
    assert!(has(&w, size, "02:02") && says(&w, size, "剩餘 02:01"));
    assert_eq!(w.next_tick(AT + 4_000), AT + 4_000 + IDLE_WAKE_MS);
    assert!(drag(&mut w, "pos:0.7500:0.5000"));
    assert!(!drag(&mut w, "pos:0.7500:0.6000"), "同一秒不重繪");
    assert!(seeks().is_empty(), "按住時不送");
    assert!(!drag(&mut w, "end:0.7500:0.5000"));
    assert_eq!(seeks(), ["deskkit-action://media/seek?182000&7&243000"]);
    assert!(has(&w, size, "03:02"));
    // 沒有按住就放開：不送
    assert!(!drag(&mut w, "end:0.1000:0.5000"));
    assert_eq!(seeks(), Vec::<String>::new());
}

#[test]
fn the_chosen_position_holds_until_the_player_confirms() {
    let size = WidgetSize::Medium4x2;
    let released = || {
        let mut w = playing(size);
        assert!(drag(&mut w, "pos:0.7500:0.5000"));
        let _ = drag(&mut w, "end:0.7500:0.5000");
        // 宿主在放開後立刻喚醒
        assert!(!w.on_wakeup(AT + 1_000));
        assert_eq!(w.next_tick(AT + 1_000), AT + 3_000);
        w
    };
    // 播放器還沒跟上：舊位置的回報不會把它拉回去
    let mut w = released();
    assert!(!feed(
        &mut w,
        "Midnight City",
        line(100_000, AT + 1_500),
        AT + 1_500
    ));
    assert!(has(&w, size, "03:02"));
    // 確認後從新的位置接著走
    assert!(!feed(
        &mut w,
        "Midnight City",
        line(182_300, AT + 1_800),
        AT + 1_800
    ));
    assert_eq!(w.next_tick(AT + 1_800), AT + 2_500);
    assert!(w.on_wakeup(AT + 2_500));
    assert!(has(&w, size, "03:03"));
    // 播放器一直沒有跳：約兩秒後顯示實際的位置
    let mut w = released();
    assert!(!w.on_wakeup(AT + 2_900));
    assert!(w.on_wakeup(AT + 3_000));
    assert!(has(&w, size, "01:41"));
    // 系統時間往回調也不會一直停著
    let mut w = released();
    assert!(w.on_wakeup(AT - 3_600_000));
}

/// 播放器拒絕、不允許或不知道總長：只有一般的進度條，拖曳不起作用。
#[test]
fn players_that_cannot_seek_show_the_plain_bar() {
    let mut w = playing(WidgetSize::Medium4x2);
    let _ = seeks();
    for size in SIZES {
        // 進度條與滑桿一樣高，換來換去不移動其他內容
        let slim = flat(&w, size).iter().all(|n| {
            !matches!(&n.kind, FlatNodeKind::Slider { action_id, .. } if action_id == "media_seek")
                || (n.style.padding - 6.0).abs() < f32::EPSILON
        });
        assert!(slim, "{size:?}");
    }
    assert!(drag(&mut w, "pos:0.7500:0.5000"));
    let _ = drag(&mut w, "end:0.7500:0.5000");
    let refused = MediaTimeline {
        can_seek: false,
        ..line(98_400, AT)
    };
    assert!(
        feed(&mut w, "Midnight City", refused, AT + 1_000),
        "立刻回到實際的位置"
    );
    assert!(has(&w, WidgetSize::Medium4x2, "01:39"));
    let _ = seeks();
    for size in SIZES {
        assert_eq!(seek_bars(&w, size), 0, "{size:?}");
    }
    assert!(!drag(&mut w, "pos:0.2000:0.5000") && !drag(&mut w, "end:0.2000:0.5000"));
    assert_eq!(seeks(), Vec::<String>::new());
}

#[test]
fn every_visible_bar_can_be_dragged() {
    use WidgetSize::{Large4x4, Medium4x2, Short2x1, Tall2x4, XLarge6x4};
    for (style, sizes) in [
        (
            "classic",
            &[Short2x1, Medium4x2, Tall2x4, Large4x4, XLarge6x4][..],
        ),
        ("minimal", &[Large4x4, XLarge6x4]),
        // 4×2「含音量」把進度條的位置給了音量，只寫時間
        ("studio", &[Tall2x4, Large4x4, XLarge6x4]),
    ] {
        let mut w = player(&format!("display_style = {style}\n{DEVICES}"));
        assert!(feed(&mut w, "Midnight City", line(98_400, AT), AT));
        let mut plain = player(&format!("display_style = {style}\n{DEVICES}"));
        let no_seek = MediaTimeline {
            can_seek: false,
            ..line(98_400, AT)
        };
        assert!(feed(&mut plain, "Midnight City", no_seek, AT));
        // 音量也用進度條：不能拖曳時多出來的那幾條才是播放進度
        let bars = |w: &NowPlayingMode, size| {
            flat(w, size)
                .iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }))
                .count()
        };
        for size in SIZES {
            assert_eq!(
                bars(&plain, size),
                bars(&w, size) + seek_bars(&w, size),
                "{style} {size:?}"
            );
            assert_eq!(
                seek_bars(&w, size),
                usize::from(sizes.contains(&size)),
                "{style} {size:?}"
            );
        }
    }
}

/// 拖到一半換歌或中斷：放開時不會把新的一首跳走。
#[test]
fn a_track_change_or_an_interruption_drops_the_drag() {
    let size = WidgetSize::Medium4x2;
    let mut w = playing(size);
    let _ = seeks();
    assert!(drag(&mut w, "pos:0.7500:0.5000"));
    assert!(feed(&mut w, "Wait", line(0, AT + 1_000), AT + 1_000));
    assert!(has(&w, size, "00:00"));
    assert!(!drag(&mut w, "pos:0.8000:0.5000") && !drag(&mut w, "end:0.8000:0.5000"));
    assert_eq!(seeks(), Vec::<String>::new());
    // 下一次拖曳照常
    assert!(drag(&mut w, "pos:0.5000:0.5000"));
    assert!(!drag(&mut w, "cancel"));
    assert!(w.on_wakeup(AT + 3_000));
    assert!(has(&w, size, "00:02"));
    assert!(!drag(&mut w, "end:0.5000:0.5000") && seeks().is_empty());
}

/// 曲名看起來一樣，其實是另一個播放器或另一段內容：拖曳同樣作廢。
#[test]
fn the_same_title_from_another_player_drops_the_drag() {
    let other_player = MediaTimeline {
        track: 8,
        ..line(5_000, AT + 1_000)
    };
    let other_length = MediaTimeline {
        length_ms: 200_000,
        ..line(5_000, AT + 1_000)
    };
    for next in [other_player, other_length] {
        let mut w = playing(WidgetSize::Medium4x2);
        let _ = seeks();
        assert!(drag(&mut w, "pos:0.7500:0.5000"));
        assert!(feed(&mut w, "Midnight City", next, AT + 1_000));
        assert!(!drag(&mut w, "end:0.7500:0.5000"));
        assert!(seeks().is_empty(), "{next:?}");
        assert!(has(&w, WidgetSize::Medium4x2, "00:05"));
    }
    // 直播回放的總長慢慢變長：還是同一段
    let mut w = playing(WidgetSize::Medium4x2);
    assert!(drag(&mut w, "pos:0.5000:0.5000"));
    let longer = MediaTimeline {
        length_ms: 244_000,
        ..line(98_400, AT)
    };
    let _ = feed(&mut w, "Midnight City", longer, AT + 1_000);
    let _ = drag(&mut w, "end:0.5000:0.5000");
    assert_eq!(seeks(), ["deskkit-action://media/seek?122000&7&244000"]);
}

#[test]
fn seek_payloads_are_strict_and_bounded() {
    let mut w = playing(WidgetSize::Medium4x2);
    let _ = seeks();
    for bad in [
        "",
        "pos",
        "pos:",
        "pos:0.5",
        "pos:x:0.5",
        "pos:0.5:x",
        "pos:NaN:0.5",
        "pos:inf:0.5",
        "pos:-0.1:0.5",
        "pos:1.1:0.5",
        "pos:0.5:0.5:0.5",
        "end:0.5:0.5",
        "seek:0.5:0.5",
        "cancelled",
    ] {
        assert!(!drag(&mut w, bad), "{bad}");
    }
    assert!(!w.on_action("media_seek"));
    assert_eq!(seeks(), Vec::<String>::new());
    // 拖到底停在最後一秒，不會直接跳到下一首
    for (rx, wanted) in [("1.0000", 242_000), ("0.0000", 0)] {
        assert!(drag(&mut w, &format!("pos:{rx}:0.5000")));
        let _ = drag(&mut w, &format!("end:{rx}:0.5000"));
        assert_eq!(
            seeks(),
            [format!("deskkit-action://media/seek?{wanted}&7&243000")]
        );
    }
}

/// 唱片、歌詞與頻譜的進度條同樣可以拖曳，秒數也同樣往前走。
#[test]
fn the_live_styles_can_change_the_position() {
    use WidgetSize::{Large4x4, Medium4x2, Tall2x4, XLarge6x4};
    let sizes: [(&str, &[WidgetSize]); 3] = [
        ("vinyl", &[Medium4x2, Tall2x4, Large4x4, XLarge6x4]),
        ("lyrics", &[Large4x4, XLarge6x4]),
        ("spectrum", &[Large4x4, XLarge6x4]),
    ];
    for (style, sizes) in sizes {
        for size in sizes {
            let mut w = NowPlayingMode::default();
            assert!(w.on_init(&format!("display_style = {style}")).is_ok());
            assert!(feed(&mut w, "Midnight City", line(98_400, AT), AT));
            let seek = flat(&w, *size).iter().any(|node| {
                matches!(&node.kind, FlatNodeKind::Slider { action_id, .. } if action_id == super::playhead::SEEK)
            });
            assert!(seek, "{style} {size:?}");
            let next = w.next_tick(AT);
            assert!(next > AT && w.on_wakeup(next), "{style} {size:?}");
        }
    }
}
