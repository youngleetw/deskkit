//! 啟動器小工具的示意項目（`--render-preview` 與 `--audit-layout` 共用）。
//!
//! 使用者的設定檔通常沒有任何項目，預覽只會看到空白狀態；這裡提供一組固定的示意項目，
//! 涵蓋網站、郵件、資料夾、App、超長名稱與一個無效項目，並輸出按壓與懸停狀態的截圖。
//! 本機上確實存在的示意項目（`下載`、`小算盤` 等）以宿主同一份流程取得真實系統圖示。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use deskkit_common::launcher::{LAUNCHER_WIDGET_ID, item_key};
use deskkit_common::package::serialize_config_kv;
use deskkit_common::{CARD_SHADOW_OUTSET_DIP, ThemeMode, WidgetSize, WidgetToneConfig};
use deskkit_desktop::LaunchPolicy;
use deskkit_render::{
    ButtonVisualState, OffscreenRenderer, RenderPacket, SharedGpuDevice, TileImages,
    WallpaperBlurCache,
};
use deskkit_runtime::{ComponentFrameContext, SandboxedComponentWidget};

use crate::thumbnails::DEMO_NOW_MS;

/// 示意項目（依序填入 `item_1` …）。
const DEMO_ITEMS: [&str; 12] = [
    "GitHub | https://github.com",
    "下載 | %USERPROFILE%\\Downloads",
    "VS Code | C:\\Program Files\\Microsoft VS Code\\Code.exe",
    "Notion | https://www.notion.so",
    "寄信給團隊 | mailto:team@example.com",
    "專案 | D:\\Projects\\",
    "YouTube | https://www.youtube.com",
    "小算盤 | C:\\Windows\\System32\\calc.exe",
    "首頁設計稿最終版 | D:\\Design\\home.fig",
    "壞掉的項目 | notepad.exe",
    "https://news.ycombinator.com",
    "Spotify | %APPDATA%\\Spotify\\Spotify.exe",
];

/// 示意設定：前 `count` 個示意項目。
#[must_use]
pub fn demo_config(base: &BTreeMap<String, String>, count: usize) -> BTreeMap<String, String> {
    let mut config = base.clone();
    // 超過示意項目的數量時重複使用
    for (index, item) in DEMO_ITEMS.iter().cycle().take(count).enumerate() {
        config.insert(item_key(index + 1), (*item).to_string());
    }
    config
}

/// `--audit-layout` 為啟動器額外稽核的樣式：示意項目填滿與部分填入。
#[must_use]
pub fn audit_styles(
    widget_id: &str,
    base: &BTreeMap<String, String>,
) -> Vec<(String, BTreeMap<String, String>)> {
    if widget_id != LAUNCHER_WIDGET_ID {
        return Vec::new();
    }
    // 項目少時，大尺寸另外列出最近開啟的項目
    let mut recent = demo_config(base, 5);
    recent.insert(
        "recent_preview_state".to_string(),
        format!("2@{DEMO_NOW_MS},1@{DEMO_NOW_MS},5@{DEMO_NOW_MS}"),
    );
    let mut styles = vec![
        ("示意項目 12 個".to_string(), demo_config(base, 12)),
        ("示意項目 5 個".to_string(), recent.clone()),
    ];
    for (count, name) in [(1, "1 個"), (5, "5 個"), (12, "12 個"), (32, "32 個")] {
        let mut config = demo_config(base, count);
        config.insert("display_style".to_string(), "list".to_string());
        styles.push((format!("清單 {name}"), config));
    }
    let mut listed = recent;
    listed.insert("display_style".to_string(), "list".to_string());
    styles.push(("清單 5 個 有開啟紀錄".to_string(), listed));
    // 資料夾：收合與展開，項目很少與放滿
    for (count, name) in [(1, "1 個"), (5, "5 個"), (12, "12 個"), (32, "32 個")] {
        for open in [false, true] {
            let mut config = demo_config(base, count);
            config.insert("display_style".to_string(), "folder".to_string());
            config.insert("folder_preview_open".to_string(), open.to_string());
            config.insert(
                "recent_preview_state".to_string(),
                format!("2@{DEMO_NOW_MS},1@{DEMO_NOW_MS},5@{DEMO_NOW_MS}"),
            );
            let state = if open { "展開" } else { "收合" };
            styles.push((format!("資料夾 {name} {state}"), config));
        }
    }
    // 海報：有沒有開啟紀錄、放滿，以及選圖片的畫面
    for (count, recent, edit) in [
        (1, false, false),
        (2, true, false),
        (3, true, false),
        (12, false, false),
        (12, true, false),
        (32, true, false),
        (12, false, true),
    ] {
        let mut config = demo_config(base, count);
        config.insert("display_style".to_string(), "posters".to_string());
        config.insert("poster_preview_edit".to_string(), edit.to_string());
        if recent {
            config.insert(
                "recent_preview_state".to_string(),
                format!("2@{DEMO_NOW_MS},1@{DEMO_NOW_MS}"),
            );
        }
        let state = match (edit, recent) {
            (true, _) => "選圖片",
            (_, true) => "有開啟紀錄",
            _ => "沒有開啟紀錄",
        };
        styles.push((format!("海報 {count} 個 {state}"), config));
    }
    styles
}

/// 預覽輸出所需的繪製資源。
pub struct PreviewTarget<'a> {
    /// GPU 裝置
    pub gpu: &'a SharedGpuDevice,
    /// 離屏繪製器
    pub offscreen: &'a mut OffscreenRenderer,
    /// 自模糊桌布（沒有時畫在純色背景）
    pub wallpaper: Option<&'a WallpaperBlurCache>,
    /// 輸出根目錄（截圖寫入其下的 `launcher/`）
    pub out_dir: &'a Path,
    /// 繪製用時間戳
    pub now_ms: u64,
}

/// 單張預覽的輸入。
struct Shot {
    size: WidgetSize,
    theme: ThemeMode,
    button_states: Vec<ButtonVisualState>,
    tile_images: Option<Arc<TileImages>>,
    file: String,
}

/// 輸出啟動器示意項目在每個尺寸 × 深淺主題的截圖，以及按壓、懸停狀態（`<out_dir>/launcher/`），
/// 結束後把小工具還原為 `base` 設定。
///
/// # Errors
/// 小工具繪製或寫入 PNG 失敗時回傳錯誤。
pub fn render_samples(
    target: &mut PreviewTarget<'_>,
    sandbox: &mut SandboxedComponentWidget,
    sizes: &[WidgetSize],
    base: &BTreeMap<String, String>,
) -> Result<()> {
    std::fs::create_dir_all(target.out_dir.join("launcher"))?;
    let mut icons = None;
    for (count, tag) in [(12_usize, "full"), (5, "partial")] {
        let config = demo_config(base, count);
        icons = Some(Arc::new(crate::launcher_host::load_icons(
            &crate::launcher_host::configured_items(&config),
            &LaunchPolicy::default(),
        )));
        let _ = sandbox.on_config_changed(&serialize_config_kv(&config));
        for &size in sizes {
            for theme in [ThemeMode::Dark, ThemeMode::Light] {
                let (cols, rows) = size.grid_span();
                let theme_tag = if theme == ThemeMode::Dark {
                    "dark"
                } else {
                    "light"
                };
                let shot = Shot {
                    size,
                    theme,
                    button_states: Vec::new(),
                    tile_images: icons.clone(),
                    file: format!("launcher_{tag}_{cols}x{rows}_{theme_tag}.png"),
                };
                render_shot(target, sandbox, &shot)?;
            }
        }
    }
    // 互動狀態（部分填入）：按住第 2 個、懸停第 3 個與「新增」
    let interactive = Shot {
        size: WidgetSize::Medium4x2,
        theme: ThemeMode::Dark,
        button_states: vec![
            state("open:2", 0.0, 1.0),
            state("open:3", 1.0, 0.0),
            state("add", 1.0, 0.0),
        ],
        tile_images: icons,
        file: "launcher_partial_4x2_dark_pressed_hover.png".to_string(),
    };
    render_shot(target, sandbox, &interactive)?;
    let _ = sandbox.on_config_changed(&serialize_config_kv(base));
    Ok(())
}

fn state(action_id: &str, hover: f32, press: f32) -> ButtonVisualState {
    ButtonVisualState {
        action_id: action_id.to_string(),
        hover,
        press,
        spin: None,
        check: 0.0,
        toggle: None,
    }
}

fn render_shot(
    target: &mut PreviewTarget<'_>,
    sandbox: &mut SandboxedComponentWidget,
    shot: &Shot,
) -> Result<()> {
    let (w_dip, h_dip) = shot.size.dip_dimensions();
    let (nodes, _) = sandbox.on_render(ComponentFrameContext {
        size: shot.size,
        width_dip: w_dip,
        height_dip: h_dip,
        dpi_scale: 1.5,
        theme: shot.theme,
        accent_rgba: 0x0A84_FFFF,
        timestamp_ms: target.now_ms,
    })?;
    let packet = RenderPacket {
        width_dip: w_dip,
        height_dip: h_dip,
        dpi_scale: 1.5,
        theme: shot.theme,
        screen_origin_px: (540, 300),
        nodes: nodes.into(),
        opacity: 1.0,
        sonoma_fade: 0.0,
        stack: deskkit_render::StackVisual::default(),
        scale: 1.0,
        outset_dip: CARD_SHADOW_OUTSET_DIP,
        lift: 0.0,
        button_states: shot.button_states.clone(),
        high_contrast: None,
        tone: WidgetToneConfig::default(),
        font_family: None,
        tile_images: shot.tile_images.clone(),
        photos: None,
        cover: None,
        card_hover: 0.0,
    };
    let frame = target
        .offscreen
        .render_to_frame(target.gpu, &packet, target.wallpaper)?;
    let path = target.out_dir.join("launcher").join(&shot.file);
    frame.save_png(&path)?;
    println!(
        "[PREVIEW] 已輸出 {LAUNCHER_WIDGET_ID} 示意 -> {}",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use deskkit_common::launcher::{TargetError, parse_entry};

    use super::*;

    #[test]
    fn demo_items_cover_every_kind_and_one_invalid_entry() {
        let invalid: Vec<&str> = DEMO_ITEMS
            .iter()
            .copied()
            .filter(|item| matches!(parse_entry(item), Some(Err(_))))
            .collect();
        assert_eq!(invalid, vec!["壞掉的項目 | notepad.exe"]);
        assert_eq!(
            parse_entry(DEMO_ITEMS[9]),
            Some(Err(TargetError::RelativePath))
        );
        let config = demo_config(&BTreeMap::new(), 5);
        assert_eq!(config.len(), 5);
        assert_eq!(audit_styles("com.deskkit.clock", &config).len(), 0);
        assert_eq!(audit_styles(LAUNCHER_WIDGET_ID, &config).len(), 22);
    }
}
