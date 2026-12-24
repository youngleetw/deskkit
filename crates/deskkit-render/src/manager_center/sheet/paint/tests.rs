//! 離屏畫出每一種對話框與狀態。平常只確認畫得出來；設定 `DESKKIT_SHEET_OUT` 時存成 PNG 供比對。

use std::sync::Arc;
use std::time::{Duration, Instant};

use deskkit_common::PromptKind;

use super::super::{LauncherSheet, SheetCheck, SheetRequest};
use super::*;
use crate::painter::capture_offscreen;

fn request(title: &str, placeholder: &str, confirm: &str) -> SheetRequest {
    SheetRequest {
        title: title.to_string(),
        placeholder: placeholder.to_string(),
        initial: String::new(),
        confirm: confirm.to_string(),
        max_chars: 200,
        check: None,
        launcher: None,
        theme: ThemeMode::Dark,
    }
}

fn launcher(full: bool) -> Model {
    Model::new(SheetRequest {
        launcher: Some(LauncherSheet {
            full,
            inspect: Arc::new(|_| Ok(None)),
            pick: Arc::new(|_, _| None),
        }),
        ..request(
            ui_copy::LAUNCHER_ADD_TITLE,
            ui_copy::LAUNCHER_ADD_PLACEHOLDER,
            ui_copy::LAUNCHER_ADD_CONFIRM,
        )
    })
}

/// 打字後停下來等檢查完。
fn typed(mut model: Model, text: &str, result: Option<Result<(), &str>>) -> Model {
    let start = Instant::now();
    let later = start + Duration::from_secs(2);
    model.field_changed(text.to_string(), start);
    let effects = model.tick(later);
    if let (Some(super::super::model::Effect::Inspect(generation, _)), Some(result)) =
        (effects.first(), result)
    {
        let result = result.map(|()| None).map_err(str::to_string);
        model.inspected(*generation, result, later);
    }
    model
}

fn prompt(title: &str, placeholder: &str, confirm: &str, kind: PromptKind) -> Model {
    let check: SheetCheck = Arc::new(move |t| kind.problem(t).map(str::to_string));
    Model::new(SheetRequest {
        check: Some(check),
        ..request(title, placeholder, confirm)
    })
}

/// 每一種對話框與狀態。
fn scenes() -> Vec<(&'static str, Model)> {
    let todo = || {
        Model::new(request(
            ui_copy::NOTE_ADD_TITLE,
            ui_copy::NOTE_ADD_PLACEHOLDER,
            ui_copy::NOTE_ADD_CONFIRM,
        ))
    };
    let scene = || {
        Model::new(SheetRequest {
            check: Some(Arc::new(|t| {
                (t == "工作").then(|| ui_copy::SCENE_NAME_TAKEN.to_string())
            })),
            ..request(
                ui_copy::SCENE_NAME_PROMPT_TITLE,
                ui_copy::SCENE_NAME_PLACEHOLDER,
                ui_copy::SCENE_NAME_CONFIRM,
            )
        })
    };
    let time = || {
        prompt(
            "設定時間",
            "例如 25、1:30 或 90 秒",
            "設定",
            PromptKind::Duration,
        )
    };
    let alarm = |title, confirm| prompt(title, "例如 7:30 起床", confirm, PromptKind::Clock);
    let ok = Some(Ok(()));
    let web = "https://calendar.google.com/";
    let mut named = typed(launcher(false), web, ok);
    named.name_changed("Google 日曆".to_string());
    named.focus = Control::Name;
    let mut checking = typed(launcher(false), web, None);
    checking.confirm();
    let mut ring = typed(launcher(false), web, ok);
    ring.focus = Control::Confirm;
    ring.ring = true;
    let mut ring_cancel = typed(todo(), "寄出報價單", None);
    ring_cancel.focus = Control::Cancel;
    ring_cancel.ring = true;
    let mut hover = typed(launcher(false), web, ok);
    hover.hover = Some(Control::Browse);
    vec![
        ("launcher_empty", launcher(false)),
        ("launcher_url", typed(launcher(false), web, ok)),
        ("launcher_url_named", named),
        (
            "launcher_file",
            typed(launcher(false), r"D:\文件\報告\年度計畫.xlsx", ok),
        ),
        (
            "launcher_folder",
            typed(launcher(false), r"D:\文件\報告\", ok),
        ),
        (
            "launcher_app",
            typed(launcher(false), r"C:\Windows\notepad.exe", ok),
        ),
        (
            "launcher_error",
            typed(
                launcher(false),
                r"D:\舊資料\清單.txt",
                Some(Err(ui_copy::LAUNCHER_ERR_NOT_FOUND)),
            ),
        ),
        ("launcher_checking", checking),
        ("launcher_full", launcher(true)),
        ("launcher_focus_ring", ring),
        ("launcher_hover", hover),
        ("todo_empty", todo()),
        ("todo_typed", typed(todo(), "寄出報價單", None)),
        ("todo_focus_ring", ring_cancel),
        ("scene_empty", scene()),
        ("scene_typed", typed(scene(), "下班後", None)),
        ("scene_duplicate", typed(scene(), "工作", None)),
        ("time_empty", time()),
        ("time_typed", typed(time(), "25", None)),
        ("time_error", typed(time(), "abc", None)),
        (
            "alarm_new",
            typed(alarm("新增鬧鐘", "新增"), "7:30 起床", None),
        ),
        (
            "alarm_edit",
            typed(alarm("編輯鬧鐘", "儲存"), "22:15 吃藥", None),
        ),
        (
            "alarm_error",
            typed(alarm("編輯鬧鐘", "儲存"), "27:80", None),
        ),
    ]
}

#[test]
fn every_dialog_and_state_can_be_painted() {
    let gpu = SharedGpuDevice::new_warp().expect("warp");
    let out = std::env::var_os("DESKKIT_SHEET_OUT").map(std::path::PathBuf::from);
    let palettes = [
        (
            "dark",
            ThemeMode::Dark,
            HighContrastPalette::high_contrast_black(),
        ),
        (
            "light",
            ThemeMode::Light,
            HighContrastPalette::high_contrast_black(),
        ),
        (
            "hc",
            ThemeMode::HighContrast,
            HighContrastPalette::high_contrast_black(),
        ),
        (
            "hc_white",
            ThemeMode::HighContrast,
            HighContrastPalette::high_contrast_white(),
        ),
    ];
    let scales: &[f32] = if out.is_some() {
        &[1.0, 1.5, 2.0]
    } else {
        &[1.0]
    };
    for (name, model) in scenes() {
        let layout = layout_for(&gpu.dwrite_factory, &model);
        // 按鈕互不相疊、不超出內距，訊息放得下
        for pair in layout.buttons.windows(2) {
            assert!(pair[1].1.left >= pair[0].1.right + 8.0, "{name}: {pair:?}");
        }
        let width = measure_ui_text(&gpu.dwrite_factory, model.message.text(), 12.0, 400);
        assert!(width <= layout.message.width(), "{name}: {width}");
        for (theme_name, theme, palette) in &palettes {
            let colors = colors_for(*theme, palette);
            for scale in scales {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let px = |dip: f32| ((dip + MARGIN * 2.0) * scale).round() as u32;
                // SAFETY: `capture_offscreen` 於有效的繪製區間內呼叫 `paint`。
                let frame = unsafe {
                    capture_offscreen(
                        &gpu,
                        px(layout.width),
                        px(layout.height),
                        scale * 96.0,
                        &mut |ctx| paint(ctx, &gpu, &model, &layout, &colors),
                    )
                }
                .expect(name);
                // 面板不透明、四周透明
                let centre = frame.pixel_bgra(frame.width_px / 2, px(4.0) - px(0.0) / 2);
                assert_eq!(centre.map(|p| p.3), Some(255), "{name}/{theme_name}");
                assert_eq!(frame.pixel_bgra(0, 0).map(|p| p.3), Some(0), "{name}");
                if let Some(dir) = &out {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let percent = (scale * 100.0) as u32;
                    let file = format!("{name}_{theme_name}_{percent}.png");
                    frame.save_png(&dir.join(file)).expect("png");
                }
            }
        }
    }
}
