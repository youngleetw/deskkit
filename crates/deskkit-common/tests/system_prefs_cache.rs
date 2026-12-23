//! `FP-23`：系統偏好快取（全域狀態）的變更偵測、動畫旗標與強調色選擇。
//!
//! 會改寫全程式共用的快取，因此放在獨立的整合測試行程，不與單元測試共用全域狀態。

use deskkit_common::ColorRgba;
use deskkit_common::system_prefs::{
    self, DESKKIT_BLUE_DARK, DESKKIT_BLUE_LIGHT, SystemPrefs, TEXT_SCALE_MAX,
};

#[test]
fn cache_reports_changes_and_feeds_reduce_motion_and_accent() {
    let orange = ColorRgba::new(1.0, 140.0 / 255.0, 0.0, 1.0);
    let orange_light = ColorRgba::new(1.0, 0.7, 0.3, 1.0);
    let before = system_prefs::generation();
    let prefs = SystemPrefs {
        reduce_motion: true,
        system_accent: Some(orange),
        system_accent_light: Some(orange_light),
        text_scale: 7.0,
        transparency: true,
    };
    assert!(system_prefs::store(prefs));
    assert!(system_prefs::reduce_motion());
    assert!((system_prefs::current().text_scale - TEXT_SCALE_MAX).abs() < f32::EPSILON);
    assert!(!system_prefs::store(prefs), "same values are not a change");
    assert!(system_prefs::generation() > before);

    assert!(system_prefs::set_accent_follows_system(false));
    assert_eq!(system_prefs::system_accent_for(false), None);
    assert_eq!(system_prefs::effective_accent(false), DESKKIT_BLUE_LIGHT);
    assert_eq!(system_prefs::effective_accent(true), DESKKIT_BLUE_DARK);
    assert!(system_prefs::set_accent_follows_system(true));
    assert_eq!(system_prefs::effective_accent(false), orange);
    assert_eq!(system_prefs::effective_accent(true), orange_light);

    assert!(system_prefs::store(SystemPrefs::DEFAULT));
    assert!(!system_prefs::reduce_motion());
    assert_eq!(system_prefs::system_accent_for(false), None);
}
