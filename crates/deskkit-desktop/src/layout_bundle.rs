//! 版面匯出／匯入與螢幕對應（`R-27` / C6）：`.deskkitlayout` 檔案格式、不可信檔案的嚴格解析，
//! 以及把一組版面放到**不同螢幕組合**上的純計算。
//!
//! - 檔案是 UTF-8 JSON（[`LayoutBundle`]），只描述網格（每個螢幕幾欄幾列、小工具在第幾欄第幾列），
//!   **絕不**記錄螢幕裝置名稱、硬體 ID、絕對路徑或任何機密設定。
//! - 機密設定（[`is_exportable_config_entry`]）在匯出與匯入時各過濾一次；匯入時只**合併**非機密設定，
//!   目標電腦上原本的密碼與帳號連線保留不動。
//! - 匯入的檔案視為不可信：大小、數量、長度與座標都有上限（[`parse_bundle`]），任何格式錯誤都回傳
//!   [`BundleError`]，不會 panic。
//! - [`remap_content`]：主螢幕對主螢幕、其餘依相對主螢幕的方向與距離配對；每個小工具保持離它最近的
//!   那個邊的距離（靠右的仍靠右）；碰撞時就近找空位，再換其他螢幕，都放不下才列為「放不下」。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{self, Read};

use deskkit_common::widget_config::DPAPI_VALUE_PREFIX;
use deskkit_common::{
    CustomCategory, GRID_CELL_DIP, GRID_GAP_DIP, InstanceKey, ThemeMode, WidgetSize,
    WidgetToneConfig, find_builtin_category, is_sensitive_config_key, package_of,
    sanitize_categories, sanitize_font_family,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::grid::{GridConfig, RectI32, grid_extent};
use crate::layout_store::{PersistedLayout, SmartStackGroup, WidgetPlacement};
use crate::scene_store::{sanitize_label, sanitize_scene_name};

/// 檔案格式識別字串。
pub const BUNDLE_FORMAT: &str = "deskkit.layout";
/// 目前的格式版本；較新的版本拒絕匯入（[`BundleError::NewerVersion`]）。
pub const BUNDLE_VERSION: u32 = 1;
/// 副檔名（不含點）。
pub const BUNDLE_EXTENSION: &str = "deskkitlayout";
/// 匯入檔案的大小上限（1 MiB）。
pub const MAX_BUNDLE_BYTES: u64 = 1024 * 1024;
/// 最多幾個螢幕。
pub const MAX_BUNDLE_MONITORS: usize = 16;
/// 最多幾個小工具實例。
pub const MAX_BUNDLE_INSTANCES: usize = 64;
/// 最多幾個堆疊。
pub const MAX_BUNDLE_STACKS: usize = 32;
/// 每個實例最多幾個設定鍵。
pub const MAX_CONFIG_KEYS: usize = 64;
/// 設定鍵最長的位元組數。
pub const MAX_CONFIG_KEY_BYTES: usize = 64;
/// 設定值最長的位元組數。
pub const MAX_CONFIG_VALUE_BYTES: usize = 4096;
/// 網格座標（欄、列）與螢幕網格大小的上限。
pub const MAX_GRID_COORD: i32 = 512;
/// 版本字串最長的字元數。
const MAX_VERSION_CHARS: usize = 32;
/// 堆疊 ID 最長的位元組數。
const MAX_STACK_ID_BYTES: usize = 64;
/// 小工具顯示名稱最長的字元數。
const MAX_DISPLAY_NAME_CHARS: usize = 32;

/// 情境與版面檔中的一個螢幕：只有網格大小與相對位置，**不含**裝置名稱或硬體 ID。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleMonitor {
    /// 檔案內的參照編號（實例以 [`BundleInstance::monitor_ref`] 指向它）
    pub ref_id: u32,
    /// 是否為主螢幕
    #[serde(default)]
    pub primary: bool,
    /// 網格欄數
    pub cols: i32,
    /// 網格列數
    pub rows: i32,
    /// 工作區左上角相對虛擬桌面原點的 DIP 座標（只用來判斷螢幕在主螢幕的哪一側）
    #[serde(default)]
    pub origin_dip: [i32; 2],
}

/// 版面中的一個小工具實例。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleInstance {
    /// 實例鍵（`套件 ID` 或 `套件 ID#n`）
    pub key: String,
    /// 匯出時安裝的套件版本（僅供參考）
    #[serde(default)]
    pub package_version: String,
    /// 小工具的顯示名稱（套件尚未安裝時給使用者看；僅供顯示）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// 卡片尺寸
    #[serde(flatten, with = "deskkit_common::size_wire::one")]
    pub size: WidgetSize,
    /// 所在螢幕（[`BundleMonitor::ref_id`]）
    pub monitor_ref: u32,
    /// 網格欄
    pub col: i32,
    /// 網格列
    pub row: i32,
    /// 非機密設定（Manifest 宣告的鍵）
    #[serde(default)]
    pub config: BTreeMap<String, String>,
    /// `config` 中由**這台電腦**擷取、只屬於這台電腦的鍵（Manifest 的 `host_only`，例如照片資料夾）。
    /// 只留在情境裡：不寫進匯出檔，匯入檔裡寫的一律不算數。套用時沒有列在這裡的 `host_only` 值
    /// 來源不明（別人的版面檔，或舊版匯入的情境），不會使用，見 [`strip_foreign_local_config`]。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub local_keys: BTreeSet<String>,
    /// 單一小工具的色調覆寫（`None` = 跟隨全域）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<WidgetToneConfig>,
    /// 單一小工具的字族覆寫（`None` = 跟隨全域；`Some("")` = 強制系統預設）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// 小工具類別覆寫（內建鍵或 `custom:*`；以套件 ID 為鍵儲存）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

/// 一組完整的桌面內容（情境與版面檔共用）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneContent {
    /// 擷取時的螢幕組合
    #[serde(default)]
    pub monitors: Vec<BundleMonitor>,
    /// 小工具實例（含套件尚未安裝者）
    #[serde(default)]
    pub instances: Vec<BundleInstance>,
    /// 堆疊
    #[serde(default)]
    pub stacks: Vec<SmartStackGroup>,
}

impl SceneContent {
    /// 實例數。
    #[must_use]
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// 依實例鍵找實例。
    #[must_use]
    pub fn instance(&self, key: &str) -> Option<&BundleInstance> {
        self.instances.iter().find(|i| i.key == key)
    }
}

/// 全域外觀（匯出，但不屬於任何情境）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleAppearance {
    /// 偏好主題
    pub theme: ThemeMode,
    /// 外觀跟隨系統
    #[serde(default)]
    pub theme_follows_system: bool,
    /// 全域色調
    #[serde(default)]
    pub widget_tone: WidgetToneConfig,
    /// 全域字族（空字串 = 系統預設）
    #[serde(default)]
    pub widget_font: String,
    /// 前景視窗時柔和單色化
    #[serde(default)]
    pub sonoma_fade: bool,
    /// 自訂類別
    #[serde(default)]
    pub custom_categories: Vec<CustomCategory>,
}

impl BundleAppearance {
    /// 從目前的版面取出全域外觀。
    #[must_use]
    pub fn from_layout(persisted: &PersistedLayout) -> Self {
        Self {
            theme: persisted.theme,
            theme_follows_system: persisted.theme_follows_system,
            widget_tone: persisted.widget_tone.sanitized(),
            widget_font: persisted.widget_font.clone(),
            sonoma_fade: persisted.sonoma_fade,
            custom_categories: persisted.custom_categories.clone(),
        }
    }

    /// 套用到版面（只改全域外觀；自訂類別以 ID 合併，不刪除目標電腦上原有的類別）。
    pub fn apply_to(&self, persisted: &mut PersistedLayout) {
        persisted.theme = self.theme;
        persisted.theme_follows_system = self.theme_follows_system;
        persisted.widget_tone = self.widget_tone.sanitized();
        persisted.widget_font = sanitize_font_family(&self.widget_font);
        persisted.sonoma_fade = self.sonoma_fade;
        merge_custom_categories(persisted, &self.custom_categories);
    }
}

/// 把自訂類別以 ID 合併進版面（已有的不改；超過上限的由 [`sanitize_categories`] 捨棄）。
pub fn merge_custom_categories(persisted: &mut PersistedLayout, incoming: &[CustomCategory]) {
    for cat in incoming {
        if !persisted.custom_categories.iter().any(|c| c.id == cat.id) {
            persisted.custom_categories.push(cat.clone());
        }
    }
    sanitize_categories(
        &mut persisted.custom_categories,
        &mut persisted.widget_categories,
    );
}

/// `.deskkitlayout` 檔案內容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutBundle {
    /// 固定為 [`BUNDLE_FORMAT`]
    pub format: String,
    /// 格式版本
    pub bundle_version: u32,
    /// 匯出時的 DeskKit 版本（僅供參考）
    #[serde(default)]
    pub app_version: String,
    /// 版面名稱（匯入為情境時的預設名稱）
    #[serde(default)]
    pub name: String,
    /// 桌面內容
    pub content: SceneContent,
    /// 全域外觀
    pub appearance: BundleAppearance,
}

/// 讀取或解析版面檔失敗的原因。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BundleError {
    /// 檔案超過 [`MAX_BUNDLE_BYTES`]
    #[error("layout file is larger than {MAX_BUNDLE_BYTES} bytes")]
    TooLarge,
    /// 不是 DeskKit 的版面檔
    #[error("not a DeskKit layout file")]
    NotALayout,
    /// 較新版本的 DeskKit 建立的檔案
    #[error("layout file was created by a newer DeskKit")]
    NewerVersion,
    /// 檔案損毀或內容不合法
    #[error("layout file is damaged: {0}")]
    Corrupt(String),
    /// 讀寫檔案失敗
    #[error("layout file I/O failed: {0:?}")]
    Io(io::ErrorKind),
}

impl From<io::Error> for BundleError {
    fn from(err: io::Error) -> Self {
        Self::Io(err.kind())
    }
}

fn corrupt(what: impl Into<String>) -> BundleError {
    BundleError::Corrupt(what.into())
}

/// 這個設定能不能離開這台電腦：敏感鍵（密碼、權杖、私人網址…）與 DPAPI 密文一律不行。
#[must_use]
pub fn is_exportable_config_entry(key: &str, value: &str) -> bool {
    !is_sensitive_config_key(key)
        && !deskkit_common::widget_config::is_session_only_key(key)
        && !value.starts_with(DPAPI_VALUE_PREFIX)
}

/// 只屬於這台電腦、不能放進版面檔的設定：啟動器的項目（`item_N`，「名稱 | 目標」）。
///
/// 本機路徑換一台電腦就不存在；更重要的是別人分享的版面檔可能把釣魚網址藏在可信的名稱後面
/// （例如「銀行 | https://…」），「取代目前的桌面」後點一下就會開啟。匯出與匯入都一律去掉。
/// 情境只留在這台電腦，不經過這個過濾。
#[must_use]
pub fn is_machine_local_config_entry(package: &str, key: &str) -> bool {
    package == deskkit_common::launcher::LAUNCHER_WIDGET_ID && key.starts_with("item_")
}

/// 從版面內容去掉只屬於這台電腦的設定（見 [`is_machine_local_config_entry`] 與
/// [`BundleInstance::local_keys`]）；回傳去掉的啟動器項目數。
pub fn strip_machine_local_config(content: &mut SceneContent) -> usize {
    let mut removed = 0;
    for inst in &mut content.instances {
        let package = package_of(&inst.key).to_string();
        let local = std::mem::take(&mut inst.local_keys);
        inst.config.retain(|k, _| !local.contains(k));
        let before = inst.config.len();
        inst.config
            .retain(|k, _| !is_machine_local_config_entry(&package, k));
        removed += before - inst.config.len();
    }
    removed
}

/// 套用前去掉不是在這台電腦擷取的 `host_only` 值；`host_only` 回傳套件宣告的這類鍵。
///
/// 照片資料夾這種值若照單全收，別人分享的版面檔就能讓 DeskKit 去讀任意位置，連網路位置都行
/// （Windows 會自動向那台電腦登入）。匯入時套件可能還沒安裝、不知道哪些鍵是 `host_only`，
/// 所以在每次套用時才判斷；舊版匯入後留在情境檔裡的值也一樣去掉。目標電腦原本的值不變。
pub fn strip_foreign_local_config(
    content: &mut SceneContent,
    host_only: &dyn Fn(&str) -> BTreeSet<String>,
) {
    for inst in &mut content.instances {
        let declared = host_only(package_of(&inst.key));
        let local = &inst.local_keys;
        inst.config
            .retain(|k, _| !declared.contains(k) || local.contains(k));
    }
}

/// 匯入時去掉的設定數量。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StrippedSettings {
    /// 機密設定（密碼、權杖、DPAPI 密文…）
    pub secrets: usize,
    /// 啟動器的項目（見 [`is_machine_local_config_entry`]）
    pub launcher_items: usize,
}

/// 只保留可匯出的設定（`declared` 為 `Some` 時另外只保留 Manifest 宣告的鍵）；回傳結果與被去掉的機密數。
#[must_use]
pub fn exportable_config(
    config: &BTreeMap<String, String>,
    declared: Option<&BTreeSet<String>>,
) -> (BTreeMap<String, String>, usize) {
    let mut stripped = 0;
    let mut out = BTreeMap::new();
    for (key, value) in config {
        if declared.is_some_and(|d| !d.contains(key)) {
            continue;
        }
        if is_exportable_config_entry(key, value) {
            out.insert(key.clone(), value.clone());
        } else {
            stripped += 1;
        }
    }
    (out, stripped)
}

/// 目前電腦上的一個螢幕（主機端由 `MonitorDescriptor` 建立；這裡不含任何 Win32 型別）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetMonitor {
    /// 系統顯示裝置名稱（只留在本機的版面檔，不會寫進匯出檔）
    pub device: String,
    /// 是否為主螢幕
    pub primary: bool,
    /// 網格欄數
    pub cols: i32,
    /// 網格列數
    pub rows: i32,
    /// 工作區左上角的 DIP 座標
    pub origin_dip: [i32; 2],
    /// 工作區（實體像素）
    pub work_area: RectI32,
    /// 這個螢幕的網格
    pub grid: GridConfig,
}

impl TargetMonitor {
    /// 由工作區與網格建立（欄列數由 [`grid_extent`] 計算）。
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    pub fn new(
        device: impl Into<String>,
        primary: bool,
        work_area: RectI32,
        grid: GridConfig,
    ) -> Self {
        let (cols, rows) = grid_extent(work_area, grid);
        let scale = grid.scale().max(0.5);
        Self {
            device: device.into(),
            primary,
            cols,
            rows,
            origin_dip: [
                (work_area.x as f32 / scale).round() as i32,
                (work_area.y as f32 / scale).round() as i32,
            ],
            work_area,
            grid,
        }
    }
}

/// 擷取時每個實例需要的資料（主機端提供）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedInstance {
    /// 已安裝的套件版本
    pub package_version: String,
    /// 小工具的顯示名稱
    pub name: String,
    /// 套件的預設尺寸（版面沒有記錄尺寸時使用）
    pub default_size: WidgetSize,
    /// 目前的設定（已只保留 Manifest 宣告的鍵；機密會在擷取時再去掉）
    pub config: BTreeMap<String, String>,
    /// Manifest 宣告為 `host_only` 的鍵
    pub local_keys: BTreeSet<String>,
}

/// 擷取時就套用匯入的長度與數量上限：擷取出的內容一律能通過 [`validate_scene_content`]
/// （情境檔載入時會驗證，超出上限的設定寧可不帶走，也不能讓整個情境被丟掉）。
fn bounded_config(config: BTreeMap<String, String>) -> BTreeMap<String, String> {
    config
        .into_iter()
        .filter(|(k, v)| {
            !k.is_empty()
                && k.len() <= MAX_CONFIG_KEY_BYTES
                && !k.chars().any(char::is_control)
                && v.len() <= MAX_CONFIG_VALUE_BYTES
        })
        .take(MAX_CONFIG_KEYS)
        .collect()
}

/// 擷取堆疊（只保留已擷取的成員）。堆疊成員一律是同一個尺寸（顯示中那一個的尺寸）：版面記錄
/// 不一致時以它為準。
fn capture_stacks(
    persisted: &PersistedLayout,
    instances: &mut [BundleInstance],
) -> Vec<SmartStackGroup> {
    let stacks: Vec<SmartStackGroup> = persisted
        .smart_stacks
        .iter()
        .filter_map(|s| {
            let members: Vec<String> = s
                .widget_ids
                .iter()
                .filter(|k| instances.iter().any(|i| i.key == **k))
                .cloned()
                .collect();
            (!members.is_empty()).then(|| SmartStackGroup {
                stack_id: s.stack_id.clone(),
                active_index: s.active_index.min(members.len() - 1),
                widget_ids: members,
                auto_rotate: s.auto_rotate,
            })
        })
        .take(MAX_BUNDLE_STACKS)
        .collect();
    for stack in &stacks {
        let anchor_size = stack
            .widget_ids
            .get(stack.active_index)
            .and_then(|k| instances.iter().find(|i| i.key == *k))
            .map(|i| i.size);
        if let Some(size) = anchor_size {
            for inst in instances
                .iter_mut()
                .filter(|i| stack.widget_ids.contains(&i.key))
            {
                inst.size = size;
            }
        }
    }
    stacks
}

/// 一個實例擷取到的名稱與設定。
#[derive(Default)]
struct CapturedSettings {
    package_version: String,
    name: String,
    config: BTreeMap<String, String>,
    local_keys: BTreeSet<String>,
    /// 去掉的機密設定數
    stripped: usize,
}

/// 已安裝的套件用目前的設定；沒有安裝的沿用上一次擷取的內容。
fn captured_settings(
    info: Option<&CapturedInstance>,
    prev: Option<&BundleInstance>,
) -> CapturedSettings {
    let Some(info) = info else {
        return prev.map_or_else(CapturedSettings::default, |prev| CapturedSettings {
            package_version: prev.package_version.clone(),
            name: prev.name.clone(),
            config: prev.config.clone(),
            local_keys: prev.local_keys.clone(),
            stripped: 0,
        });
    };
    let (config, stripped) = exportable_config(&info.config, None);
    let config = bounded_config(config);
    let local = info.local_keys.iter().filter(|k| config.contains_key(*k));
    CapturedSettings {
        package_version: info.package_version.clone(),
        name: sanitize_label(&info.name, MAX_DISPLAY_NAME_CHARS),
        local_keys: local.cloned().collect(),
        config,
        stripped,
    }
}

/// 擷取目前的桌面為 [`SceneContent`]。
///
/// - 位置取自 `persisted.monitor_layouts[monitor_fp]`（主機須先寫入目前位置；滑移中的卡片以終點計）；
/// - `lookup` 回傳 `None` 的實例（套件未安裝）沿用 `previous` 中同一實例的版本與設定；
/// - 回傳內容與被去掉的機密設定數。
#[must_use]
pub fn capture_content(
    persisted: &PersistedLayout,
    monitor_fp: &str,
    monitors: &[TargetMonitor],
    lookup: &dyn Fn(&str) -> Option<CapturedInstance>,
    previous: Option<&SceneContent>,
) -> (SceneContent, usize) {
    let monitors = &monitors[..monitors.len().min(MAX_BUNDLE_MONITORS)];
    let bundle_monitors: Vec<BundleMonitor> = monitors
        .iter()
        .zip(0u32..)
        .map(|(m, ref_id)| BundleMonitor {
            ref_id,
            primary: m.primary,
            cols: m.cols.clamp(1, MAX_GRID_COORD),
            rows: m.rows.clamp(1, MAX_GRID_COORD),
            origin_dip: m.origin_dip.map(|v| v.clamp(-1_000_000, 1_000_000)),
        })
        .collect();
    let primary_ref = monitors
        .iter()
        .zip(0u32..)
        .find(|(m, _)| m.primary)
        .map_or(0, |(_, r)| r);
    let placements = persisted.monitor_layouts.get(monitor_fp);
    let mut stripped = 0;
    let mut instances: Vec<BundleInstance> = Vec::new();
    for key in &persisted.enabled_widgets {
        let canonical = InstanceKey::parse(key).is_some_and(|k| k.storage_name() == *key);
        if !canonical
            || instances.iter().any(|i| i.key == *key)
            || instances.len() >= MAX_BUNDLE_INSTANCES
        {
            continue;
        }
        let prev = previous.and_then(|p| p.instance(key));
        let placement = placements.and_then(|list| list.iter().find(|p| p.stem == *key));
        let info = lookup(key);
        let settings = captured_settings(info.as_ref(), prev);
        stripped += settings.stripped;
        let size = persisted
            .widget_sizes
            .get(key)
            .copied()
            .or_else(|| placement.map(|p| p.size))
            .or_else(|| info.as_ref().map(|i| i.default_size))
            .or_else(|| prev.map(|p| p.size))
            .unwrap_or(WidgetSize::Small2x2);
        let (monitor_ref, col, row) = match (placement, prev) {
            (Some(p), _) => (
                monitors
                    .iter()
                    .zip(0u32..)
                    .find(|(m, _)| !p.monitor_device.is_empty() && m.device == p.monitor_device)
                    .map_or(primary_ref, |(_, r)| r),
                p.grid_col.clamp(0, MAX_GRID_COORD),
                p.grid_row.clamp(0, MAX_GRID_COORD),
            ),
            // 桌面上沒有位置（放不下或套件尚未安裝）：沿用上一次擷取的錨點，不要退回左上角
            (None, Some(prev)) => (
                u32::try_from(bundle_monitors.len())
                    .ok()
                    .filter(|&n| prev.monitor_ref < n)
                    .map_or(primary_ref, |_| prev.monitor_ref),
                prev.col.clamp(0, MAX_GRID_COORD),
                prev.row.clamp(0, MAX_GRID_COORD),
            ),
            (None, None) => (primary_ref, 0, 0),
        };
        instances.push(BundleInstance {
            key: key.clone(),
            package_version: settings.package_version,
            name: settings.name,
            size,
            monitor_ref,
            col,
            row,
            config: settings.config,
            local_keys: settings.local_keys,
            tone: persisted.widget_tones.get(key).map(|t| t.sanitized()),
            font: persisted.widget_fonts.get(key).cloned(),
            category: persisted.widget_categories.get(package_of(key)).cloned(),
        });
    }
    let stacks = capture_stacks(persisted, &mut instances);
    (
        SceneContent {
            monitors: bundle_monitors,
            instances,
            stacks,
        },
        stripped,
    )
}

/// 建立版面檔內容（去掉只屬於這台電腦的設定，見 [`is_machine_local_config_entry`]）。
#[must_use]
pub fn build_bundle(
    name: &str,
    app_version: &str,
    mut content: SceneContent,
    appearance: BundleAppearance,
) -> LayoutBundle {
    // 啟動器的項目不離開這台電腦（見 `is_machine_local_config_entry`）
    strip_machine_local_config(&mut content);
    LayoutBundle {
        format: BUNDLE_FORMAT.to_string(),
        bundle_version: BUNDLE_VERSION,
        app_version: app_version.chars().take(MAX_VERSION_CHARS).collect(),
        name: sanitize_scene_name(name),
        content,
        appearance,
    }
}

/// 序列化版面檔（UTF-8 JSON）。寫出前以 [`parse_bundle`] 自檢，並確認輸出中沒有任何 DPAPI 密文
/// 或敏感設定鍵（防禦：呼叫端漏過濾時寧可匯出失敗，也不讓機密離開這台電腦）。
///
/// # Errors
/// 序列化失敗、內容超過上限或含機密時回傳 [`BundleError`]。
pub fn serialize_bundle(bundle: &LayoutBundle) -> Result<Vec<u8>, BundleError> {
    let has_secret = bundle.content.instances.iter().any(|i| {
        let package = package_of(&i.key);
        !i.local_keys.is_empty()
            || i.config.iter().any(|(k, v)| {
                !is_exportable_config_entry(k, v) || is_machine_local_config_entry(package, k)
            })
    });
    if has_secret {
        return Err(corrupt("refusing to export a sensitive setting"));
    }
    let bytes = serde_json::to_vec_pretty(bundle).map_err(|e| corrupt(e.to_string()))?;
    if bytes
        .windows(DPAPI_VALUE_PREFIX.len())
        .any(|w| w == DPAPI_VALUE_PREFIX.as_bytes())
    {
        return Err(corrupt("refusing to export protected data"));
    }
    parse_bundle(&bytes)?;
    Ok(bytes)
}

/// 從檔案或其他來源讀取並解析版面檔：最多讀 [`MAX_BUNDLE_BYTES`] + 1 個位元組（`Read::take`），
/// 超過就回傳 [`BundleError::TooLarge`]，不會把超大檔案整個讀進記憶體。
///
/// # Errors
/// 讀取失敗或內容不合法時回傳 [`BundleError`]。
pub fn read_bundle(reader: impl Read) -> Result<(LayoutBundle, StrippedSettings), BundleError> {
    let mut buf = Vec::new();
    reader.take(MAX_BUNDLE_BYTES + 1).read_to_end(&mut buf)?;
    parse_bundle(&buf)
}

#[derive(Deserialize)]
struct BundleHeader {
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    bundle_version: Option<u64>,
}

/// 解析並驗證不可信的版面檔。回傳清理後的內容與被去掉的設定數（機密與啟動器項目）。
///
/// 規則：檔案 ≤ 1 MiB；`format` 必須是 [`BUNDLE_FORMAT`]（否則 [`BundleError::NotALayout`]）；
/// `bundle_version` 大於 [`BUNDLE_VERSION`] 時為 [`BundleError::NewerVersion`]；未知欄位一律忽略；
/// 數量、長度與座標超過上限、實例鍵不合法、實例指向不存在的螢幕、堆疊成員不存在或尺寸不同時為
/// [`BundleError::Corrupt`]；重複的實例鍵只保留第一個。
///
/// # Errors
/// 見上。
pub fn parse_bundle(bytes: &[u8]) -> Result<(LayoutBundle, StrippedSettings), BundleError> {
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_BUNDLE_BYTES {
        return Err(BundleError::TooLarge);
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let header: BundleHeader =
        serde_json::from_slice(bytes).map_err(|e| corrupt(format!("json: {e}")))?;
    if header.format.as_deref() != Some(BUNDLE_FORMAT) {
        return Err(BundleError::NotALayout);
    }
    match header.bundle_version {
        Some(v) if v > u64::from(BUNDLE_VERSION) => return Err(BundleError::NewerVersion),
        Some(v) if v == u64::from(BUNDLE_VERSION) => {}
        _ => return Err(corrupt("missing or invalid bundle_version")),
    }
    let mut bundle: LayoutBundle =
        serde_json::from_slice(bytes).map_err(|e| corrupt(format!("json: {e}")))?;
    let stripped = validate_bundle(&mut bundle)?;
    Ok((bundle, stripped))
}

/// 驗證並清理已反序列化的版面檔；回傳被去掉的設定數。
fn validate_bundle(bundle: &mut LayoutBundle) -> Result<StrippedSettings, BundleError> {
    bundle.name = sanitize_scene_name(&bundle.name);
    bundle.app_version = bundle
        .app_version
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_VERSION_CHARS)
        .collect();
    validate_monitors(&mut bundle.content.monitors)?;
    let secrets = validate_instances(&mut bundle.content)?;
    let launcher_items = strip_machine_local_config(&mut bundle.content);
    validate_stacks(&mut bundle.content)?;
    validate_appearance(bundle);
    Ok(StrippedSettings {
        secrets,
        launcher_items,
    })
}

fn validate_monitors(monitors: &mut [BundleMonitor]) -> Result<(), BundleError> {
    if monitors.is_empty() || monitors.len() > MAX_BUNDLE_MONITORS {
        return Err(corrupt("monitor count out of range"));
    }
    let mut seen = BTreeSet::new();
    for m in monitors.iter() {
        if !seen.insert(m.ref_id) {
            return Err(corrupt("duplicate monitor ref_id"));
        }
        if !(1..=MAX_GRID_COORD).contains(&m.cols) || !(1..=MAX_GRID_COORD).contains(&m.rows) {
            return Err(corrupt("monitor grid out of range"));
        }
        if m.origin_dip.iter().any(|v| v.unsigned_abs() > 1_000_000) {
            return Err(corrupt("monitor origin out of range"));
        }
    }
    // 恰好一個主螢幕：沒有時以第一個為主，多個時只保留第一個
    let first_primary = monitors.iter().position(|m| m.primary).unwrap_or(0);
    for (i, m) in monitors.iter_mut().enumerate() {
        m.primary = i == first_primary;
    }
    Ok(())
}

fn validate_instances(content: &mut SceneContent) -> Result<usize, BundleError> {
    if content.instances.len() > MAX_BUNDLE_INSTANCES {
        return Err(corrupt("too many instances"));
    }
    let monitor_refs: BTreeSet<u32> = content.monitors.iter().map(|m| m.ref_id).collect();
    let mut stripped = 0;
    let mut kept: Vec<BundleInstance> = Vec::with_capacity(content.instances.len());
    for mut inst in std::mem::take(&mut content.instances) {
        let Some(key) = InstanceKey::parse(&inst.key) else {
            return Err(corrupt("invalid instance key"));
        };
        // 同一實例只有一種寫法（`InstanceKey` 的正規形式）
        if key.storage_name() != inst.key {
            return Err(corrupt("non-canonical instance key"));
        }
        if !monitor_refs.contains(&inst.monitor_ref) {
            return Err(corrupt("instance refers to a missing monitor"));
        }
        if !(0..=MAX_GRID_COORD).contains(&inst.col) || !(0..=MAX_GRID_COORD).contains(&inst.row) {
            return Err(corrupt("grid coordinate out of range"));
        }
        if inst.config.len() > MAX_CONFIG_KEYS {
            return Err(corrupt("too many config keys"));
        }
        for (k, v) in &inst.config {
            if k.is_empty() || k.len() > MAX_CONFIG_KEY_BYTES || k.chars().any(char::is_control) {
                return Err(corrupt("invalid config key"));
            }
            if v.len() > MAX_CONFIG_VALUE_BYTES {
                return Err(corrupt("config value too long"));
            }
        }
        if kept.iter().any(|k| k.key == inst.key) {
            continue;
        }
        let config = &inst.config;
        inst.local_keys.retain(|k| config.contains_key(k));
        let before = inst.config.len();
        inst.config.retain(|k, v| is_exportable_config_entry(k, v));
        stripped += before - inst.config.len();
        inst.package_version = inst
            .package_version
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_VERSION_CHARS)
            .collect();
        inst.name = sanitize_label(&inst.name, MAX_DISPLAY_NAME_CHARS);
        inst.tone = inst.tone.map(WidgetToneConfig::sanitized);
        inst.font = inst.font.as_deref().map(sanitize_font_family);
        kept.push(inst);
    }
    content.instances = kept;
    Ok(stripped)
}

fn validate_stacks(content: &mut SceneContent) -> Result<(), BundleError> {
    if content.stacks.len() > MAX_BUNDLE_STACKS {
        return Err(corrupt("too many stacks"));
    }
    let mut seen_members: BTreeSet<String> = BTreeSet::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    for (n, stack) in content.stacks.iter_mut().enumerate() {
        if stack.widget_ids.is_empty() || stack.widget_ids.len() > MAX_BUNDLE_INSTANCES {
            return Err(corrupt("stack member count out of range"));
        }
        let mut size: Option<WidgetSize> = None;
        for member in &stack.widget_ids {
            let Some(inst) = content.instances.iter().find(|i| i.key == *member) else {
                return Err(corrupt("stack member is not in the layout"));
            };
            if size.is_some_and(|s| s != inst.size) {
                return Err(corrupt("stack members have different sizes"));
            }
            size = Some(inst.size);
            if !seen_members.insert(member.clone()) {
                return Err(corrupt("widget is in more than one stack"));
            }
        }
        let id_ok = !stack.stack_id.is_empty()
            && stack.stack_id.len() <= MAX_STACK_ID_BYTES
            && stack
                .stack_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !id_ok || seen_ids.contains(&stack.stack_id) {
            stack.stack_id = format!("imported-stack-{n}");
        }
        seen_ids.insert(stack.stack_id.clone());
        if stack.active_index >= stack.widget_ids.len() {
            stack.active_index = 0;
        }
    }
    Ok(())
}

/// 驗證並清理情境檔中的一個情境（與匯入相同的規則；情境檔也可能被改壞或被竄改）。
/// 完全空白的情境（沒有螢幕也沒有小工具）視為合法。
///
/// # Errors
/// 不合法時回傳 [`BundleError::Corrupt`]（呼叫端丟掉這個情境）。
pub fn validate_scene_content(content: &mut SceneContent) -> Result<(), BundleError> {
    if content.monitors.is_empty() && content.instances.is_empty() && content.stacks.is_empty() {
        return Ok(());
    }
    validate_monitors(&mut content.monitors)?;
    validate_instances(content)?;
    validate_stacks(content)
}

fn validate_appearance(bundle: &mut LayoutBundle) {
    let appearance = &mut bundle.appearance;
    appearance.widget_tone = appearance.widget_tone.sanitized();
    appearance.widget_font = sanitize_font_family(&appearance.widget_font);
    // 類別覆寫以套件 ID 為鍵：一起清理，指向不存在類別的覆寫去掉
    let mut overrides: HashMap<String, String> = bundle
        .content
        .instances
        .iter()
        .filter_map(|i| Some((package_of(&i.key).to_string(), i.category.clone()?)))
        .collect();
    sanitize_categories(&mut appearance.custom_categories, &mut overrides);
    for inst in &mut bundle.content.instances {
        if inst.category.is_some() {
            inst.category = overrides.get(package_of(&inst.key)).cloned();
        }
    }
}

/// 類別是否存在（內建或 `custom`）；套用前用來過濾指向目標電腦上沒有的類別。
#[must_use]
pub fn category_exists(id: &str, custom: &[CustomCategory]) -> bool {
    find_builtin_category(id).is_some() || custom.iter().any(|c| c.id == id)
}

/// 把一組內容放到目前螢幕上的結果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemapPlan {
    /// 每個放得下的實例的位置（堆疊成員共用堆疊顯示中那一個的位置）
    pub placed: Vec<WidgetPlacement>,
    /// 放不下的實例鍵（保持啟用，桌面上暫不顯示）
    pub unplaced: Vec<String>,
}

/// 相對主螢幕的方向（排序用：左、右、上、下）。
fn side_rank(dx: i64, dy: i64) -> u8 {
    if dx.abs() >= dy.abs() {
        u8::from(dx >= 0)
    } else if dy < 0 {
        2
    } else {
        3
    }
}

/// 螢幕中心（DIP）。
#[allow(clippy::cast_possible_truncation)]
fn centre_dip(origin: [i32; 2], cols: i32, rows: i32) -> (i64, i64) {
    let step = (GRID_CELL_DIP + GRID_GAP_DIP) as i64;
    (
        i64::from(origin[0]) + i64::from(cols) * step / 2,
        i64::from(origin[1]) + i64::from(rows) * step / 2,
    )
}

/// 依「方向、距離」排序非主螢幕；回傳 `(索引, 方向)`。
fn ordered_secondaries(centres: &[(i64, i64)], primary: usize) -> Vec<(usize, u8)> {
    let (px, py) = centres.get(primary).copied().unwrap_or_default();
    let mut others: Vec<(usize, u8, i64)> = centres
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != primary)
        .map(|(i, (x, y))| {
            let (dx, dy) = (x - px, y - py);
            (i, side_rank(dx, dy), dx * dx + dy * dy)
        })
        .collect();
    others.sort_by_key(|&(i, side, dist)| (side, dist, i));
    others.into_iter().map(|(i, side, _)| (i, side)).collect()
}

/// 來源螢幕 → 目標螢幕的對應（索引對索引）。主螢幕對主螢幕；其餘先配同一側、再依序配剩下的；
/// 多出來的來源螢幕併入目標主螢幕。
#[must_use]
pub fn match_monitors(source: &[BundleMonitor], target: &[TargetMonitor]) -> Vec<usize> {
    let src_primary = source.iter().position(|m| m.primary).unwrap_or(0);
    let dst_primary = target.iter().position(|m| m.primary).unwrap_or(0);
    let src_centres: Vec<(i64, i64)> = source
        .iter()
        .map(|m| centre_dip(m.origin_dip, m.cols, m.rows))
        .collect();
    let dst_centres: Vec<(i64, i64)> = target
        .iter()
        .map(|m| centre_dip(m.origin_dip, m.cols, m.rows))
        .collect();
    let src_order = ordered_secondaries(&src_centres, src_primary);
    let mut dst_free = ordered_secondaries(&dst_centres, dst_primary);
    let mut mapping = vec![dst_primary; source.len()];
    let mut leftover: Vec<usize> = Vec::new();
    // 同一側依距離配對
    for &(src, side) in &src_order {
        if let Some(pos) = dst_free.iter().position(|&(_, s)| s == side) {
            mapping[src] = dst_free.remove(pos).0;
        } else {
            leftover.push(src);
        }
    }
    // 其餘依順序配對；目標螢幕用完時併入主螢幕
    for src in leftover {
        if dst_free.is_empty() {
            break;
        }
        mapping[src] = dst_free.remove(0).0;
    }
    mapping
}

/// 單一軸的錨點對應：中心在前半（左、上）時保持欄（列），否則保持與後緣（右、下）的距離；
/// 再夾到放得下的範圍。
#[must_use]
pub fn anchor_axis(pos: i32, span: i32, src_extent: i32, dst_extent: i32) -> i32 {
    // 上限內計算，任何輸入都不會溢位（驗證之外的第二道防線）
    let pos = pos.clamp(0, MAX_GRID_COORD);
    let span = span.clamp(0, MAX_GRID_COORD);
    let src_extent = src_extent.clamp(0, MAX_GRID_COORD);
    let dst_extent = dst_extent.clamp(0, MAX_GRID_COORD);
    let mapped = if 2 * pos + span <= src_extent {
        pos
    } else {
        dst_extent - (src_extent - pos)
    };
    mapped.clamp(0, (dst_extent - span).max(0))
}

/// 把內容放到目前的螢幕上（純計算；`occupied` 為桌面圖示等不可覆蓋的實體像素矩形）。
///
/// 所有實例都會佔位；請見 [`remap_content_with`] 讓套件尚未安裝的實例不佔位。
#[must_use]
pub fn remap_content(
    content: &SceneContent,
    target: &[TargetMonitor],
    occupied: &[RectI32],
) -> RemapPlan {
    remap_content_with(content, target, occupied, &|_| true)
}

/// 同 [`remap_content`]；`reserves_space(key)` 為 `false` 的實例（套件尚未安裝）只做錨點對應、
/// 不檢查碰撞也不佔位，之後安裝時再由主機就近找空位。
#[must_use]
pub fn remap_content_with(
    content: &SceneContent,
    target: &[TargetMonitor],
    occupied: &[RectI32],
    reserves_space: &dyn Fn(&str) -> bool,
) -> RemapPlan {
    let mut plan = RemapPlan::default();
    if target.is_empty() || content.monitors.is_empty() {
        plan.unplaced = content.instances.iter().map(|i| i.key.clone()).collect();
        return plan;
    }
    let mapping = match_monitors(&content.monitors, target);
    let src_index = |ref_id: u32| content.monitors.iter().position(|m| m.ref_id == ref_id);
    // 堆疊只放顯示中的那一個，其他成員共用它的位置
    let anchor_of = |key: &str| -> Option<&str> {
        content
            .stacks
            .iter()
            .find(|s| s.widget_ids.iter().any(|k| k == key))
            .and_then(|s| s.widget_ids.get(s.active_index).or(s.widget_ids.first()))
            .map(String::as_str)
    };
    let mut order: Vec<&BundleInstance> = content
        .instances
        .iter()
        .filter(|i| anchor_of(&i.key).is_none_or(|a| a == i.key))
        .collect();
    // 閱讀順序：來源螢幕、列、欄
    order.sort_by_key(|i| (src_index(i.monitor_ref).unwrap_or(usize::MAX), i.row, i.col));
    let mut taken: Vec<RectI32> = occupied.to_vec();
    for inst in order {
        let Some(src) = src_index(inst.monitor_ref) else {
            plan.unplaced.push(inst.key.clone());
            continue;
        };
        let reserve = reserves_space(&inst.key);
        let found = place_one(
            inst,
            &content.monitors[src],
            mapping[src],
            target,
            &taken,
            reserve,
        );
        if let Some((dst, rect)) = found {
            let mon = &target[dst];
            let (col, row) = mon.grid.rect_to_grid_coords(rect, mon.work_area);
            if reserve {
                taken.push(rect);
            }
            push_with_stack_members(&mut plan, content, inst, &mon.device, col, row);
        } else {
            plan.unplaced.push(inst.key.clone());
            if let Some(stack) = content
                .stacks
                .iter()
                .find(|s| s.widget_ids.contains(&inst.key))
            {
                plan.unplaced
                    .extend(stack.widget_ids.iter().filter(|k| **k != inst.key).cloned());
            }
        }
    }
    plan
}

fn push_with_stack_members(
    plan: &mut RemapPlan,
    content: &SceneContent,
    inst: &BundleInstance,
    device: &str,
    col: i32,
    row: i32,
) {
    let members: Vec<&str> = content
        .stacks
        .iter()
        .find(|s| s.widget_ids.contains(&inst.key))
        .map_or_else(
            || vec![inst.key.as_str()],
            |s| s.widget_ids.iter().map(String::as_str).collect(),
        );
    for key in members {
        let size = content.instance(key).map_or(inst.size, |i| i.size);
        plan.placed.push(WidgetPlacement {
            stem: key.to_string(),
            size,
            monitor_device: device.to_string(),
            grid_col: col,
            grid_row: row,
        });
    }
}

/// 為一個實例找位置：先在對應的螢幕上錨點位置（被佔用就找最近的空位），再依序試其他螢幕。
fn place_one(
    inst: &BundleInstance,
    src: &BundleMonitor,
    mapped: usize,
    target: &[TargetMonitor],
    taken: &[RectI32],
    reserve: bool,
) -> Option<(usize, RectI32)> {
    let (span_c, span_r) = inst.size.grid_span();
    let (span_c, span_r) = (
        i32::try_from(span_c).unwrap_or(2),
        i32::try_from(span_r).unwrap_or(2),
    );
    let mut candidates: Vec<usize> = vec![mapped];
    // 其他螢幕：主螢幕優先，其餘依原本順序
    let mut rest: Vec<usize> = (0..target.len()).filter(|&i| i != mapped).collect();
    rest.sort_by_key(|&i| (!target[i].primary, i));
    candidates.extend(rest);
    for dst in candidates {
        let mon = &target[dst];
        if !mon.grid.fits(inst.size, mon.work_area) {
            continue;
        }
        let col = anchor_axis(inst.col, span_c, src.cols, mon.cols);
        let row = anchor_axis(inst.row, span_r, src.rows, mon.rows);
        let desired = mon
            .grid
            .grid_coords_to_rect(col, row, inst.size, mon.work_area);
        if !reserve {
            return Some((dst, desired));
        }
        if let Some(rect) = mon.grid.place_strict(
            Some((desired.x, desired.y)),
            inst.size,
            mon.work_area,
            taken,
            &[],
        ) {
            return Some((dst, rect));
        }
    }
    None
}

#[cfg(test)]
#[path = "layout_bundle_tests.rs"]
mod tests;
