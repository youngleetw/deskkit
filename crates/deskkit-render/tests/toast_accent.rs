//! `FP-23`：桌面復原提示的「復原」動作色跟隨 Windows 強調色（深色材質用 `AccentLight1`、淺色材質用
//! 強調色本身），並依系統偏好版本號快取。
//!
//! 這個測試會改寫全程式共用的偏好快取，因此放在獨立的整合測試行程。

use deskkit_common::system_prefs::{self, SystemPrefs};

#[test]
fn toast_action_uses_the_system_accent_and_refreshes_with_the_prefs_generation() {
    // FP-23 / B7：深色材質用淺一階，淺色材質用強調色本身；換強調色後（版本號改變）快取立即更新
    use deskkit_common::ColorRgba;
    use deskkit_render::toast::{DARK, LIGHT, themed_material, with_system_accent};
    let accent = ColorRgba::new(0.0, 0.47, 0.83, 1.0);
    let light1 = ColorRgba::new(0.0, 0.57, 0.97, 1.0);
    let _ = system_prefs::set_accent_follows_system(true);
    system_prefs::store(SystemPrefs {
        system_accent: Some(accent),
        system_accent_light: Some(light1),
        ..SystemPrefs::DEFAULT
    });
    assert_eq!(
        themed_material(false),
        with_system_accent(DARK, false, Some(light1))
    );
    assert_eq!(
        themed_material(true),
        with_system_accent(LIGHT, true, Some(accent))
    );
    // 同一版本號：直接回傳快取
    assert_eq!(themed_material(false), themed_material(false));
    let orange = ColorRgba::new(1.0, 0.55, 0.0, 1.0);
    let orange_light1 = ColorRgba::new(1.0, 0.65, 0.24, 1.0);
    system_prefs::store(SystemPrefs {
        system_accent: Some(orange),
        system_accent_light: Some(orange_light1),
        ..SystemPrefs::DEFAULT
    });
    assert_eq!(
        themed_material(false),
        with_system_accent(DARK, false, Some(orange_light1))
    );
    // 「DeskKit 藍」：回到調校過的材質
    let _ = system_prefs::set_accent_follows_system(false);
    assert_eq!(themed_material(false), DARK);
    assert_eq!(themed_material(true), LIGHT);
    system_prefs::store(SystemPrefs::DEFAULT);
}
