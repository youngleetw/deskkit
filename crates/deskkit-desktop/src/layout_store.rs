//! 佈局與使用者狀態之原子化持久化（以「螢幕拓撲指紋 + DIP 網格座標」儲存，絕不儲存實體像素座標）。
//!
//! 嚴格遵守 `ENGINEERING_STANDARDS.md` 第 3.4 與 7.5 節：
//! - 先寫入 `.tmp` 並校驗 JSON 完整性
//! - 保留最多 3 份歷史備份（`.bak.1` ~ `.bak.3`）
//! - 再執行替換，避免斷電或當機導致佈局檔損毀

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use deskkit_common::{ThemeMode, WidgetSize};
use serde::{Deserialize, Serialize};

/// 持久化佈局格式版本號（供未來 Schema 遷移使用）。
pub const LAYOUT_SCHEMA_VERSION: u32 = 1;

/// 單一小工具之邏輯網格放置資訊（儲存所屬螢幕與邏輯網格 `(col, row)`，與 DPI 無關）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetPlacement {
    /// 小工具類型識別鍵（例如 `"widget_system_usage"`）
    pub stem: String,
    /// 小工具尺寸
    pub size: WidgetSize,
    /// 所屬顯示器裝置名稱（例如 `\\.\DISPLAY1`；空字串代表主螢幕）
    #[serde(default)]
    pub monitor_device: String,
    /// 邏輯網格欄索引（由所屬螢幕工作區左緣起算）
    pub grid_col: i32,
    /// 邏輯網格列索引（由所屬螢幕工作區上緣起算）
    pub grid_row: i32,
}

/// 各官方小工具之進階偏好設定（集中於 DeskKit 管理頁面控制，讓桌面卡片維持 macOS 極致簡約外觀）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct WidgetPreferences {
    /// 時鐘是否採 24 小時制（預設 `true`）
    #[serde(default = "default_true")]
    pub clock_use_24h: bool,
    /// 時鐘是否顯示秒數（預設 `false`，維持每分喚醒省電）
    #[serde(default)]
    pub clock_show_seconds: bool,
    /// 時鐘是否顯示農曆與干支紀年（預設 `true`）
    #[serde(default = "default_true")]
    pub clock_show_lunar: bool,
    /// 網路速率是否使用十進位 `Mbps`（`false` 為二進位 `MiB/s`）
    #[serde(default)]
    pub network_decimal_bits: bool,
    /// 網路狀態是否啟用隱私馬賽克（隱藏內網 IP）
    #[serde(default)]
    pub network_privacy_mask: bool,
    /// 磁碟空間是否優先顯示剩餘空間（`false` 顯示 `已用 / 總量`）
    #[serde(default)]
    pub storage_show_free: bool,
    /// 番茄鐘階段模式（`0` = 專注 25m、`1` = 短休 5m、`2` = 長休 15m）
    #[serde(default)]
    pub pomodoro_phase: u8,
}

const fn default_true() -> bool {
    true
}

impl Default for WidgetPreferences {
    fn default() -> Self {
        Self {
            clock_use_24h: true,
            clock_show_seconds: false,
            clock_show_lunar: true,
            network_decimal_bits: false,
            network_privacy_mask: false,
            storage_show_free: false,
            pomodoro_phase: 0,
        }
    }
}

/// 依螢幕拓撲指紋分類之完整桌面佈局配置檔。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedLayout {
    /// Schema 版本
    pub schema_version: u32,
    /// 是否鎖定佈局（鎖定時停用拖移，僅保留按鈕互動）
    pub locked: bool,
    /// 偏好主題模式
    pub theme: ThemeMode,
    /// 已啟用的小工具套件 ID 清單（空陣列表示啟用全部已安裝套件）
    #[serde(default)]
    pub enabled_widgets: Vec<String>,
    /// 各小工具獨立選用的卡片尺寸（依 `widget.id` 索引）
    #[serde(default)]
    pub widget_sizes: HashMap<String, WidgetSize>,
    /// 各小工具細項偏好（保留供舊版設定檔向後相容）
    #[serde(default)]
    pub widget_prefs: WidgetPreferences,
    /// 依多螢幕拓撲指紋儲存的小工具網格配置表
    #[serde(default)]
    pub monitor_layouts: HashMap<String, Vec<WidgetPlacement>>,
    /// 便條 / 待辦清單持久化項目（供 `widget-notes` 重啟後自動還原）
    #[serde(default)]
    pub notes: Vec<String>,
}

impl Default for PersistedLayout {
    fn default() -> Self {
        Self {
            schema_version: LAYOUT_SCHEMA_VERSION,
            locked: false,
            theme: ThemeMode::Dark,
            enabled_widgets: Vec::new(),
            widget_sizes: HashMap::new(),
            widget_prefs: WidgetPreferences::default(),
            monitor_layouts: HashMap::new(),
            notes: Vec::new(),
        }
    }
}

/// 產生穩定螢幕拓撲指紋（結合工作區邏輯解析度與螢幕識別字串）。
#[must_use]
pub fn build_monitor_fingerprint(width: i32, height: i32, dpi: u32) -> String {
    let scale_pct = (u64::from(dpi.max(48)) * 100) / 96;
    format!("primary-{width}x{height}-{scale_pct}pct")
}

/// 預設佈局檔路徑（`%LOCALAPPDATA%\DeskKit\layout.json`）。
#[must_use]
pub fn default_layout_path() -> PathBuf {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        if !local_app_data.trim().is_empty() {
            return PathBuf::from(local_app_data)
                .join("DeskKit")
                .join("layout.json");
        }
    }
    env::temp_dir().join("DeskKit").join("layout.json")
}

/// 載入持久化佈局檔；若主檔損毀則自動嘗試從 `.bak.1` ~ `.bak.3` 復原，否則回傳預設值。
#[must_use]
pub fn load_layout(path: &Path) -> PersistedLayout {
    let mut candidates = vec![path.to_path_buf()];
    for idx in 1..=3 {
        candidates.push(backup_path(path, idx));
    }

    for candidate in candidates {
        if let Ok(raw) = fs::read_to_string(&candidate) {
            if let Ok(parsed) = serde_json::from_str::<PersistedLayout>(&raw) {
                if parsed.schema_version == LAYOUT_SCHEMA_VERSION {
                    return parsed;
                }
            }
        }
    }

    PersistedLayout::default()
}

/// 原子化寫入佈局檔：先寫 `.tmp` 並重新反序列化校驗，輪替保留 3 份備份後替換正式檔。
///
/// # Errors
/// 磁碟目錄建立、寫入或檔案替換失敗時回傳 [`io::Error`]。
pub fn save_layout_atomic(path: &Path, layout: &PersistedLayout) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let serialized = serde_json::to_string_pretty(layout)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    // 寫入前先反序列化自檢確保 JSON 合法
    let _verified: PersistedLayout = serde_json::from_str(&serialized)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let tmp_path = temp_path(path);
    fs::write(&tmp_path, serialized.as_bytes())?;

    // 輪替保留最多 3 份備份（.bak.2 -> .bak.3, .bak.1 -> .bak.2, current -> .bak.1）
    let bak3 = backup_path(path, 3);
    let bak2 = backup_path(path, 2);
    let bak1 = backup_path(path, 1);

    if bak2.is_file() {
        let _ = fs::remove_file(&bak3);
        let _ = fs::rename(&bak2, &bak3);
    }
    if bak1.is_file() {
        let _ = fs::remove_file(&bak2);
        let _ = fs::rename(&bak1, &bak2);
    }
    if path.is_file() {
        let _ = fs::copy(path, &bak1);
        let _ = fs::remove_file(path);
    }

    fs::rename(&tmp_path, path)?;
    Ok(())
}

fn temp_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn backup_path(path: &Path, index: u8) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(format!(".bak.{index}"));
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn unique_test_file(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        env::temp_dir()
            .join(format!("deskkit_layout_test_{tag}_{nanos}"))
            .join("layout.json")
    }

    #[test]
    fn saves_atomically_rotates_three_backups_and_recovers_on_corruption() {
        let path = unique_test_file("rotate");
        let fp = build_monitor_fingerprint(1920, 1040, 96);

        let mut layout = PersistedLayout {
            locked: true,
            theme: ThemeMode::Light,
            notes: vec!["[ ] 測試項目".to_string()],
            ..PersistedLayout::default()
        };
        layout.monitor_layouts.insert(
            fp.clone(),
            vec![WidgetPlacement {
                stem: "widget_clock".to_string(),
                size: WidgetSize::Small2x2,
                monitor_device: "\\\\.\\DISPLAY1".to_string(),
                grid_col: 18,
                grid_row: 0,
            }],
        );

        // 連續寫入 4 次應產生 3 份備份檔
        for step in 0..4 {
            layout.locked = step % 2 == 0;
            save_layout_atomic(&path, &layout).expect("atomic save");
        }

        assert!(backup_path(&path, 1).is_file());
        assert!(backup_path(&path, 2).is_file());
        assert!(backup_path(&path, 3).is_file());

        let loaded = load_layout(&path);
        assert_eq!(loaded, layout);

        // 模擬主檔損毀：應自動從 .bak.1 復原有效資料
        fs::write(&path, "{broken json").expect("corrupt main");
        let recovered = load_layout(&path);
        assert_eq!(recovered.theme, ThemeMode::Light);
        assert!(recovered.monitor_layouts.contains_key(&fp));

        if let Some(dir) = path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}
