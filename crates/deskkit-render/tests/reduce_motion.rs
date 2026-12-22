//! `FP-23`：系統「動畫效果」關閉時，共用系統偏好快取的旗標確實送到小工具動畫器。
//!
//! 這個測試會改寫全程式共用的偏好快取，因此放在獨立的整合測試行程，
//! 不與 `deskkit-render` 其他單元測試（預期動畫開啟）共用同一個行程。

use std::time::{Duration, Instant};

use deskkit_common::system_prefs::{self, SystemPrefs};
use deskkit_render::animator::WidgetAnimator;
use deskkit_render::manager_center::card_tilt::{CardPlace, CardTiltDeck, TiltUpdate};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

fn run(anim: &mut WidgetAnimator, start: Instant, frames: u32) -> Instant {
    let mut t = start;
    for _ in 0..frames {
        t += Duration::from_millis(16);
        let _ = anim.apply_to_nodes(&[], t);
    }
    t
}

#[test]
fn reduced_motion_flag_reaches_widget_animators_and_updates_live() {
    // 動畫開啟：拿起時卡片放大、換成員時內容位移
    system_prefs::store(SystemPrefs::DEFAULT);
    let mut anim = WidgetAnimator::new_with_entrance(false);
    assert!(anim.set_lifted(true));
    let _ = run(&mut anim, Instant::now(), 20);
    assert!(anim.scale() > 1.01, "lift scales when motion is on");
    // 轉場以呼叫當下為起點：用緊接在後的時間推進
    let mut sliding = WidgetAnimator::new_with_entrance(false);
    sliding.start_content_transition(1);
    let _ = run(&mut sliding, Instant::now(), 3);
    assert!(
        sliding.content_transition().0.abs() > 0.01,
        "content slides"
    );

    // 系統關閉動畫效果（宿主在 WM_SETTINGCHANGE 時寫入快取）：同一個動畫器立即改為不縮放、不位移
    system_prefs::store(SystemPrefs {
        reduce_motion: true,
        ..SystemPrefs::DEFAULT
    });
    assert!(
        (anim.scale() - 1.0).abs() < f32::EPSILON,
        "no scale under reduce motion"
    );
    let mut fresh = WidgetAnimator::new_with_entrance(false);
    fresh.start_content_transition(-1);
    let mut t = Instant::now();
    for _ in 0..30 {
        t += Duration::from_millis(16);
        let _ = fresh.apply_to_nodes(&[], t);
        let (offset, alpha, _) = fresh.content_transition();
        assert!(offset.abs() < f32::EPSILON, "crossfade only, no slide");
        assert!((0.0..=1.0).contains(&alpha));
    }
    system_prefs::store(SystemPrefs::DEFAULT);

    // 偏好快取為整個行程共用，因此與上面同一個測試函式依序執行
    shelf_cards_swap_tilt_for_a_static_border();
}

/// `T2.3`：減少動態效果時，小工具庫的卡片不旋轉也不縮放，改為立即出現與消失的靜態外框。
fn shelf_cards_swap_tilt_for_a_static_border() {
    let place = CardPlace {
        card: D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: 200.0,
            bottom: 100.0,
        },
        outset: 10.0,
        radius: 13.6,
    };
    let start = Instant::now();
    let mut deck = CardTiltDeck::new();
    let moved = deck.pointer_moved(&1, place, (200.0, 0.0), false, start);
    assert!(moved.animating);
    deck.advance(start + Duration::from_millis(100));
    assert!(!deck.pose(&1).is_flat() && !deck.emphasized(&1));

    // 傾斜到一半時系統關閉動畫效果：下一格就平放並換成外框，不再要求推進
    system_prefs::store(SystemPrefs {
        reduce_motion: true,
        ..SystemPrefs::DEFAULT
    });
    assert!(deck.pose(&1).is_flat() && deck.emphasized(&1));
    let step = deck.advance(start + Duration::from_millis(116));
    assert!(!step.animating && step.dirty.is_some());

    // 換到另一張：外框立即移過去；離開：立即消失
    let moved = deck.pointer_moved(&2, place, (10.0, 10.0), false, start);
    assert!(!moved.animating && moved.dirty.is_some());
    assert!(deck.emphasized(&2) && !deck.emphasized(&1));
    assert!(deck.pose(&2).is_flat());
    let same = deck.pointer_moved(&2, place, (150.0, 90.0), false, start);
    assert_eq!(same, TiltUpdate::default(), "no repaint within one card");
    let left = deck.pointer_left(start);
    assert!(!left.animating && left.dirty.is_some());
    assert!(!deck.emphasized(&2));

    // 重新開啟動畫效果：恢復傾斜，外框不殘留
    system_prefs::store(SystemPrefs::DEFAULT);
    let moved = deck.pointer_moved(&2, place, (200.0, 50.0), false, start);
    assert!(moved.animating && !deck.emphasized(&2));
}
