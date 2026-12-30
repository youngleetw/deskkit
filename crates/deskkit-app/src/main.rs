//! DeskKit 純框架主執行檔入口（單程序 Windows 11 原生桌面小工具 API 與 WASM AOT 沙盒執行框架）。
//!
//! - **主程式零小工具硬編碼相依**：`deskkit-app` 不依賴任何 `widget-*` crate，所有小工具皆以獨立自包含套件
//!   （`manifest.toml` + `widget.cwasm`）於執行期由 [`PackageRegistry`] 動態探索載入，支援獨立開發、安裝、升級與移除。
//! - **每小工具獨立設定檔**：各小工具的設定由其自身 `manifest.toml` `[[config]]` / `[[actions]]` 宣告，
//!   獨立持久化於 `%LOCALAPPDATA%\DeskKit\configs\<widget-id>.toml`。
//! - **嚴格遵守 `#![forbid(unsafe_code)]`**：所有 Win32 / `DirectX` / 遙測 FFI 邊界集中於底層 crate。

#![forbid(unsafe_code)]
// 發行版是 Windows（GUI）子系統：從開始功能表或開機啟動不會跳出主控台視窗。
// 從終端執行自檢、預覽、稽核等模式時由 `attach_parent_console` 接回父主控台輸出。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accounts;
mod album_host;
mod apply_update;
mod audit_samples;
mod backdrop_sync;
mod background;
mod callback_timing;
mod card_bench;
mod card_check;
mod card_dialogs;
mod card_drag;
mod card_menu;
mod controls_host;
// 診斷用：重播一段讀數並逐格比對，只在指定參數時執行
#[cfg(test)]
mod busy_pc_tests;
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::float_cmp,
    clippy::type_complexity,
    clippy::ptr_arg
)]
mod card_replay;
mod content_fault;
mod crash_recovery;
mod desktop_toast;
mod device_options;
mod diagnostics;
mod draw_fault;
mod first_run_network;
mod gallery_drop;
mod glass_preview;
mod gpu_recovery;
mod home_host;
mod home_samples;
mod host_lifecycle;
mod instances;
mod launcher_host;
mod launcher_posters;
mod launcher_preview;
mod leaving;
mod live_thumbs;
mod logging;
mod low_battery;
mod manager_bench;
mod manager_cover;
mod media_host;
#[cfg(test)]
mod memory_bench;
mod net_quality;
mod notifications;
mod number_watch;
mod open_targets;
mod own_data;
mod package_file;
mod package_migration;
mod perf_report;
mod persist;
mod policy;
mod removal;
mod sample_previews;
mod save_status;
mod scenes;
mod shared_settings;
mod smart_stack;
mod stack_desktop;
mod stack_ops;
mod store_desk;
#[cfg(test)]
mod store_e2e_tests;
mod store_host;
mod store_previews;
mod style_matrix;
mod thumb_bench;
mod thumb_prepare;
mod thumbnails;
mod tray_commands;
mod unplaced;
mod updater;
mod virtual_desktops;
mod wake_plan;
mod wgt_install;
mod widget_menu_host;
mod window_rest;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use deskkit_common::host_actions::{GateDecision, HostActionThrottle};
#[cfg(feature = "jit")]
use deskkit_common::package::install_or_upgrade_package;
use deskkit_common::package::{
    ExpectedSourceDigests, InstalledWidgetPackage, PackageRegistry, PackageSource,
    WidgetPackageSource, check_installable, default_user_packages_dir, default_widget_configs_dir,
    load_package_source_dir, serialize_config_kv, stage_package_removal,
};
use deskkit_common::store_listing::{PREVIEW_ALL, listed_styles, preview_config};
use deskkit_common::trust::{TrustedArtifacts, default_local_trust_path, sha256_hex};
use deskkit_common::update_rate::UpdateRate;
use deskkit_common::widget_config::{
    LoadedWidgetConfig, load_instance_config_state, save_user_edited_widget_config_with_cipher,
};
use deskkit_common::widget_look::WidgetLook;
use deskkit_common::{
    CARD_SHADOW_OUTSET_DIP, FlatUiNode, HOST_ACTION_SCHEME, MaskedTelemetryBatch, RefreshMode,
    ThemeMode, WidgetManifest, WidgetSize, WidgetToneConfig, WirelessDeviceBattery,
    WirelessDeviceKind, build_consent_summary,
};
use deskkit_connect::LiveUpdate;
use deskkit_desktop::{
    AccessibleButton, AutostartState, BackdropMode, DesktopError, DesktopIconWatcher, DragZOrderOp,
    DropPreviewWindow, GridConfig, HealthStatus, InstanceClaim, MonitorDescriptor, MonitorId,
    PersistedLayout, ProcessHealthLimits, ProcessMetricsSnapshot, RectI32, RegistryValueLocation,
    SINGLE_INSTANCE_MUTEX_NAME, StartupApproval, SystemTrayHost, TrayCommand, WidgetMenuCommand,
    WidgetPlacement, WidgetWindow, WidgetWindowConfig, Win32Hwnd, WindowsDpapiCipher,
    accessible_button_name, attach_parent_console, build_accessible_summary, claim_single_instance,
    compute_topology_fingerprint, default_layout_path, enable_per_monitor_dpi_v2,
    enumerate_desktop_icon_rects, enumerate_monitors, evaluate_process_health,
    find_monitor_for_rect, format_topology_summary, install_crash_diagnostics_hook,
    install_unhandled_exception_filter, is_desktop_foreground, is_monitor_covered_by_fullscreen,
    is_standalone_console, is_system_high_contrast, is_system_light_theme, load_layout_checked,
    locate_desktop_shell, lock_workstation, monitor_id_for_window, notify_running_instance,
    notify_running_instance_install, open_folder_in_explorer, open_safe_external_uri,
    open_task_manager, open_windows_startup_settings, pick_folder_dialog_owned,
    pick_font_file_dialog, pick_launch_target_dialog, pick_package_file_dialog,
    pick_package_folder_dialog_owned, plan_drag_end_z_order, plan_drag_start_z_order,
    primary_monitor_work_area, pump_pending_messages, query_autostart, query_desktop_icon_layout,
    query_desktop_pause_state, query_startup_approval, query_windows_build_number,
    register_application_restart, register_ui_thread, request_running_instance_quit,
    resolve_effective_theme, sample_process_health, set_autostart, show_error_dialog,
    spawn_waking_relay, wait_for_dwm_vsync, wait_for_instance_exit, wait_for_ui_event,
    write_clipboard_text,
};
use deskkit_render::layout::{PrimitiveKind, hit_test_action};
use deskkit_render::{
    ApproxTextMeasurer, AutostartView, DrawPrimitive, FrameDiffCache, HighContrastPalette,
    MANAGER_FIRST_WIDGET_TAB, MANAGER_TAB_APPEARANCE, MANAGER_TAB_GALLERY, MANAGER_TAB_PACKAGES,
    ManagerActionTrigger, ManagerCenterInput, ManagerConsentView, ManagerHostCallbacks,
    ManagerHostEvent, ManagerPreviewFocus, ManagerPreviewList, ManagerPreviewOverlay,
    ManagerTaskStatus, ManagerWidgetEntry, ManagerWidgetUpdate, OffscreenRenderer,
    PaintResourceCache, RenderError, RenderPacket, SharedGpuDevice, WallpaperBlurCache,
    WidgetAnimator, WidgetSurface, compute_layout_flat, render_manager_preview_png_with,
    show_manager_center,
};
use deskkit_runtime::{
    ComponentFrameContext, HostActionRequest, QueuedHostAction, RuntimeError, SandboxLimits,
    SandboxedComponentWidget, WasmComponentHost, default_widget_data_root,
    set_host_utc_offset_minutes,
};
use deskkit_telemetry::{
    AudioControlCommand, MediaControlCommand, TelemetryChannel, TelemetryHub, TelemetryWorker,
    TelemetryWorkerConfig, WM_APP_TELEMETRY, WindowsTelemetryProvider, WirelessPolicy,
    control_audio_device, control_master_audio, current_output_devices,
    enumerate_audio_output_devices, fetch_live_weather_state, last_output_devices,
    recheck_audio_devices, request_output_switch, send_media_command,
    serialize_audio_devices_state, take_audio_devices_changed, take_switch_report,
    watch_audio_devices,
};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer as _;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

use crate::background::{BackgroundTask, TaskPoll};
use crate::diagnostics::{DiagnosticsReport, IssueLine, PackageLine};
use crate::instances::{
    InstanceAdder, RemovedInstance, ReservedKeys, desktop_name, instance_count_of,
};
use crate::policy::{
    InstanceIdentity, MAX_WAKEUP_DEFER_MS, WakeSlot, describe_host_request, host_request_gate,
    instance_is_current, package_search_dirs, wakeup_is_due,
};
use crate::removal::{PendingRemoval, RemovalPaths, RemovalQueue};
use crate::stack_desktop::{
    StackRequest, StackToast, StackUi, accumulate_stack_wheel, cancel_pending_stack_drop,
    deliver_to_parked, in_stack_note, on_stack_hover_end, parked_sandboxes_mut,
    release_orphan_parked, run_stack_feedback, run_stack_upkeep, stack_dot_click,
    stack_menu_candidates, stack_visual, stack_with, stacked_out_of_view, take_armed_drop_target,
    update_stack_drop_dwell, update_stack_visual,
};
use crate::stack_ops::{QueuedStackOp, StackOps};
use crate::thumbnails::PreviewThumbnails;
use crate::wake_plan::{WakeInput, WakeReason};

/// 零重繪臨界阻尼彈簧視窗滑移狀態（拖移放開磁吸或閃避桌面圖示時純 GPU `DComp` 位移，0% Direct2D 重繪開銷）。
#[derive(Debug, Clone, Copy)]
struct WindowGlide {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    target: RectI32,
    last_tick: Instant,
}

impl WindowGlide {
    #[allow(clippy::cast_precision_loss)]
    fn start_with_velocity(from: RectI32, target: RectI32, vx: f32, vy: f32) -> Option<Self> {
        if (from.x - target.x).abs() <= 1 && (from.y - target.y).abs() <= 1 {
            return None;
        }
        Some(Self {
            x: from.x as f32,
            y: from.y as f32,
            vx: vx.clamp(-1400.0, 1400.0),
            vy: vy.clamp(-1400.0, 1400.0),
            target,
            last_tick: Instant::now(),
        })
    }

    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn step(&mut self, now: Instant) -> ((i32, i32), bool) {
        // Apple 臨界阻尼彈簧角頻率（約 240ms 溫潤絲滑歸位，絕不生硬彈跳）
        const OMEGA: f32 = 16.5;
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.04);
        self.last_tick = now;

        let tx = self.target.x as f32;
        let ty = self.target.y as f32;
        let decay = (-OMEGA * dt).exp();

        let dx = self.x - tx;
        let cx = self.vx + OMEGA * dx;
        self.x = tx + (dx + cx * dt) * decay;
        self.vx = (self.vx - cx * OMEGA * dt) * decay;

        let dy = self.y - ty;
        let cy = self.vy + OMEGA * dy;
        self.y = ty + (dy + cy * dt) * decay;
        self.vy = (self.vy - cy * OMEGA * dt) * decay;

        let settled = (self.x - tx).abs() < 0.6
            && (self.y - ty).abs() < 0.6
            && self.vx.abs() < 2.0
            && self.vy.abs() < 2.0;
        if settled {
            ((self.target.x, self.target.y), true)
        } else {
            ((self.x.round() as i32, self.y.round() as i32), false)
        }
    }
}

/// 單一運行中桌面小工具實例（由獨立套件動態載入，具備獨立視窗、表面、WASM 沙盒、獨立設定與微動畫狀態）。
struct ActiveWidget {
    pkg: InstalledWidgetPackage,
    /// 實例鍵（`FP-30`；第一個實例即套件 ID，其餘為 `套件 ID#n`）：設定檔、KV、桌面位置、
    /// 即時資料與通知都以它區分；信任、快取與安全模式則用 [`Self::package_id`]
    instance_key: String,
    size: WidgetSize,
    config_values: BTreeMap<String, String>,
    window: WidgetWindow,
    /// GPU 重建後還沒補上時為 `None`（見 [`gpu_recovery`]）：略過繪製
    surface: Option<WidgetSurface>,
    /// 畫不出來時的重試（見 [`draw_fault`]）
    draw_fault: draw_fault::DrawFault,
    /// 小工具沒有交出畫面時的重試（見 [`content_fault`]）
    content_fault: content_fault::ContentFault,
    sandbox: SandboxedComponentWidget,
    diff_cache: FrameDiffCache,
    animator: WidgetAnimator,
    glide: Option<WindowGlide>,
    last_nodes: Vec<FlatUiNode>,
    last_primitives: Vec<DrawPrimitive>,
    monitor: MonitorId,
    monitor_device: String,
    /// 最近一次確定的落點（卡片座標）；拖移放開卻找不到空位時回到這裡
    home: RectI32,
    dirty: bool,
    /// 上次繪製時的視窗螢幕原點（位置改變時需重新裁切自模糊桌布，讓玻璃底圖跟著卡片即時流動）
    last_paint_origin: Option<(i32, i32)>,
    /// 下一次應呼叫 `on_wakeup` 的時間（UNIX ms；0 表示立即）
    next_wakeup_due_ms: u64,
    /// 所在螢幕目前被全螢幕程式覆蓋（覆蓋期間不呼叫小工具；解除時立即喚醒並重繪）
    covered: bool,
    /// 被管理中心完全擋住
    behind: manager_cover::Behind,
    /// 宿主動作的觸發條件狀態（背景同步的最小間隔與延後中的請求）
    action_gate: HostActionThrottle<HostActionRequest>,
    /// 目前桌面上顯示的是熔斷隔離卡片（熔斷狀態改變時要重繪）
    isolated_shown: bool,
    /// 診斷：內容裡的數字忽然不見（見 [`number_watch`]）
    number_watch: number_watch::NumberWatch,
    /// 使用者在卡片上以快速切換動作（`mirrors_setting`）改過的設定鍵：卡片顯示可能與儲存的設定不同，
    /// 管理中心據此在設定下方提示；使用者在管理中心改了那個設定後清除
    card_changed_settings: BTreeSet<String>,
    /// 該小工具目前實際生效的色調（個別覆寫或全域色調）
    tone: WidgetToneConfig,
    /// 上次實際繪製於 GPU 的色調（色調變更時直接重用 `last_nodes` 走純 GPU 重繪，零 WASM 開銷）
    last_painted_tone: Option<WidgetToneConfig>,
    /// 上次實際繪製於 GPU 的深淺色
    last_painted_theme: Option<ThemeMode>,
    /// 使用者剛改了這張卡片：下一次的內容要不要淡化過去
    restyled: Restyled,
    /// 該小工具目前實際生效的自訂字族名稱（`None` = 系統預設）
    font_family: Option<String>,
    /// 上次實際繪製於 GPU 的字族名稱（`None` = 尚未繪製、`Some("")` = 系統預設）
    last_painted_font: Option<String>,
    /// Smart Stack 的桌面互動狀態（`FP-31`）
    stack: StackUi,
    /// 卡片內拖曳區域（manifest 的每個 `drag` 動作一塊）；
    /// 索引與注入視窗的拖曳區域清單一一對應，供拖曳取樣對應回 action id
    drag_zones: Vec<card_drag::DragZone>,
}

/// 使用者剛改了卡片的什麼（見 [`content_fades`]）；每秒的資料更新不算。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Restyled {
    #[default]
    No,
    /// 點了卡片上的按鈕（或管理中心的動作按鈕）
    Action,
    /// 換了設定
    Settings,
}

/// 新的內容是否要從舊的樣子淡化過去：換設定時只要有任何不同，點按鈕時只有節點結構改變
/// （只有文字、數值或開關不同時，各自有自己的動畫或直接更新）。
fn content_fades(why: Restyled, old: &[FlatUiNode], new: &[FlatUiNode]) -> bool {
    let same_shape = |a: &FlatUiNode, b: &FlatUiNode| {
        a.id == b.id
            && a.parent == b.parent
            && std::mem::discriminant(&a.kind) == std::mem::discriminant(&b.kind)
    };
    match why {
        Restyled::No => false,
        Restyled::Settings => old != new,
        Restyled::Action => {
            old.len() != new.len() || !old.iter().zip(new).all(|(a, b)| same_shape(a, b))
        }
    }
}

/// 讀取一個實例的設定（`instance_key` 為實例鍵；第一個實例即套件 ID）。
///
/// 敏感設定一律經 Windows DPAPI 加解密落盤（`FP-26`）。
fn load_widget_config_state_dpapi(
    configs_dir: &Path,
    manifest: &WidgetManifest,
    instance_key: &str,
) -> LoadedWidgetConfig {
    // 讀之前先寫出延後中的內容（便條等），確保讀到自己剛寫的
    persist::flush_path(&deskkit_common::widget_config::widget_config_path(
        configs_dir,
        instance_key,
    ));
    let cipher = WindowsDpapiCipher;
    let mut loaded = load_instance_config_state(configs_dir, manifest, instance_key, Some(&cipher));
    // 舊版會把輸出裝置清單一起存進設定檔；那是當時的裝置，不是現在的
    for key in LIVE_ONLY_KEYS {
        loaded.values.remove(key);
    }
    loaded
}

/// 只在執行期有意義、不寫進設定檔的設定：目前的輸出裝置清單與等著開啟讀取的裝置數量。
const LIVE_ONLY_KEYS: [&str; 2] = [
    AUDIO_DEVICES_KEY,
    deskkit_common::host_options::DEVICES_WAITING_KEY,
];

/// 寫進設定檔的內容：不含 [`LIVE_ONLY_KEYS`]。
fn values_for_disk(
    values: &BTreeMap<String, String>,
) -> std::borrow::Cow<'_, BTreeMap<String, String>> {
    if !LIVE_ONLY_KEYS.iter().any(|key| values.contains_key(*key)) {
        return std::borrow::Cow::Borrowed(values);
    }
    let mut kept = values.clone();
    for key in LIVE_ONLY_KEYS {
        kept.remove(key);
    }
    std::borrow::Cow::Owned(kept)
}

fn load_widget_config_dpapi(
    configs_dir: &Path,
    manifest: &WidgetManifest,
    instance_key: &str,
) -> BTreeMap<String, String> {
    load_widget_config_state_dpapi(configs_dir, manifest, instance_key).values
}

/// 同步寫入一個實例的設定（不經延後寫入佇列；呼叫端以 [`persist::write_through`] 包住讀取與寫入，
/// 或像測試一樣沒有延後中的內容）。
fn save_widget_config_dpapi(
    configs_dir: &Path,
    widget_id: &str,
    values: &BTreeMap<String, String>,
) -> Result<(), deskkit_common::package::PackageError> {
    let cipher = WindowsDpapiCipher;
    deskkit_common::widget_config::save_widget_config_with_cipher(
        configs_dir,
        widget_id,
        &values_for_disk(values),
        Some(&cipher),
    )
}

fn save_user_edited_widget_config_dpapi(
    configs_dir: &Path,
    widget_id: &str,
    defaults: &BTreeMap<String, String>,
    values: &BTreeMap<String, String>,
) -> Result<Vec<String>, deskkit_common::package::PackageError> {
    // 同步寫入繞過延後寫入佇列：同一次持鎖內先寫出延後中的內容、寫入、再忘記佇列記住的雜湊
    // （之後相同內容的延後寫入不會被誤判略過）
    let path = deskkit_common::widget_config::widget_config_path(configs_dir, widget_id);
    persist::write_through(
        &path,
        || {
            let cipher = WindowsDpapiCipher;
            save_user_edited_widget_config_with_cipher(
                configs_dir,
                widget_id,
                defaults,
                &values_for_disk(values),
                Some(&cipher),
            )
        },
        Result::is_ok,
    )
}

/// 取得使用者免安裝字型庫路徑（`%LOCALAPPDATA%\DeskKit\fonts`）。
fn fonts_root_for(configs_dir: &Path) -> PathBuf {
    configs_dir.parent().map_or_else(
        || deskkit_common::fonts_dir(configs_dir),
        deskkit_common::fonts_dir,
    )
}

/// 列出目前使用者字型庫中所有已匯入字型檔的完整路徑（供 DirectWrite 記憶體內載入）。
fn imported_font_paths(fonts_root: &Path) -> Vec<PathBuf> {
    deskkit_common::list_imported_fonts(fonts_root)
        .into_iter()
        .map(|e| fonts_root.join(e.file_name))
        .collect()
}

/// 常駐桌面卡片實際用到的已匯入字型檔：只有啟用中小工具實際生效的字族才載入，
/// 匯入但未使用的字型不必讀取與解析。
fn referenced_font_paths(fonts_root: &Path, persisted: &PersistedLayout) -> Vec<PathBuf> {
    // 只看「顯示在桌面」的小工具實際生效的字型：停用小工具的覆寫與沒人跟隨的全域字型都不載入
    let mut families: Vec<String> = persisted
        .enabled_widgets
        .iter()
        .filter_map(|id| persisted.effective_font_for(id))
        .map(str::to_lowercase)
        .collect();
    families.sort();
    families.dedup();
    if families.is_empty() {
        return Vec::new();
    }
    deskkit_common::list_imported_fonts(fonts_root)
        .into_iter()
        .filter(|e| families.contains(&e.family_name.to_lowercase()))
        .map(|e| fonts_root.join(e.file_name))
        .collect()
}

/// 讓常駐繪圖資源只載入目前被引用的自訂字型；清單沒變時不做事（`loaded = None` 代表強制重載）。
///
/// 重載後每張卡片都重繪：字族名稱不變但字重檔案增減時，舊字形也必須換掉。
fn sync_desktop_fonts(
    fonts_root: &Path,
    persisted: &PersistedLayout,
    paint_resources: &mut PaintResourceCache,
    loaded: &mut Option<Vec<PathBuf>>,
    widgets: &mut [ActiveWidget],
) {
    let wanted = referenced_font_paths(fonts_root, persisted);
    if loaded.as_ref() == Some(&wanted) {
        return;
    }
    paint_resources.reload_custom_fonts(&wanted);
    *loaded = Some(wanted);
    for w in widgets {
        w.last_painted_font = None;
        w.dirty = true;
    }
}

/// 以獨立的暫時字型系統確認字型檔能被 DirectWrite 載入並找到 `family`（用完即釋放，不留常駐記憶體）。
fn font_file_loads_in_directwrite(gpu: &SharedGpuDevice, path: &Path, family: &str) -> bool {
    let mut probe = deskkit_render::FontSystem::new(&gpu.dwrite_factory);
    probe.reload_custom_fonts(&[path.to_path_buf()]);
    probe.has_custom_family(family)
}

/// 卡片上點擊的動作若宣告了 `mirrors_setting`，回傳它對應的設定鍵。
fn mirrored_setting_for<'a>(manifest: &'a WidgetManifest, action_id: &str) -> Option<&'a str> {
    manifest
        .actions
        .iter()
        .find(|a| a.id == action_id)
        .map(|a| a.mirrors_setting.trim())
        .filter(|key| !key.is_empty())
}

/// 管理中心寫回新設定後：值真的改變的鍵已重新套用到小工具，不再標示「卡片上已切換過」。
fn clear_reapplied_card_settings(
    changed: &mut BTreeSet<String>,
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) {
    changed.retain(|key| before.get(key) == after.get(key));
}

/// 暫停（隱藏、鎖定、睡眠、全螢幕）結束時呼叫：所有小工具立即喚醒並重繪，不停留在暫停前的畫面。
fn wake_all_widgets(widgets: &mut [ActiveWidget]) {
    for w in widgets {
        w.next_wakeup_due_ms = 0;
        w.dirty = true;
    }
}

/// 暫停結束、卡片又看得見了：立即更新，回來後的頭幾次直接顯示最新的數值，不從暫停前的數值慢慢變過去。
fn wake_after_pause(widgets: &mut [ActiveWidget]) {
    let now = Instant::now();
    for w in widgets.iter_mut() {
        w.behind.returned(now);
    }
    wake_all_widgets(widgets);
}

/// 桌面放不下而暫未顯示的小工具，就算桌面看起來沒有變化，每隔這麼久也再找一次空位（見 [`unplaced`]）。
const UNPLACED_RETRY_INTERVAL: Duration = Duration::from_secs(60);

/// 兩次喚醒之間至少間隔這麼久：8ms ≈ 120Hz 幀間隔——類比時鐘的指針得以依螢幕刷新率預約
/// 每幀更新，其他小工具就算每次都預約「現在 + 1 ms」也不會讓 UI 執行緒空轉。
const MIN_WAKEUP_GAP_MS: u64 = 8;

/// 幀級視窗 (ms)：可見小工具的預約喚醒已落入此視窗，即視為要求幀級更新（例如類比時鐘的
/// 指針）——主迴圈據此以 DWM 垂直同步步進，讓渲染對齊螢幕刷新率。
const LIVE_VSYNC_WINDOW_MS: u64 = 50;

/// 由小工具的預約決定下一次喚醒時間：未預約（或預約已過）時為下一個整秒；
/// 預約時間夾在 [`MIN_WAKEUP_GAP_MS`] 到 [`MAX_WAKEUP_DEFER_MS`] 之間。
fn next_wakeup_due(now_ms: u64, requested_ms: Option<u64>) -> u64 {
    let next_second = (now_ms / 1_000 + 1) * 1_000;
    match requested_ms {
        Some(at) if at > now_ms => {
            at.clamp(now_ms + MIN_WAKEUP_GAP_MS, now_ms + MAX_WAKEUP_DEFER_MS)
        }
        _ => next_second,
    }
}

impl ActiveWidget {
    /// 這個實例在桌面上的識別（實例鍵）。
    fn id(&self) -> &str {
        &self.instance_key
    }

    /// 給使用者看的名稱：卡片顯示的內容（「記憶體」；與管理中心的列和設定頁標題一致）。
    fn display_name(&self) -> String {
        deskkit_render::manager_instance_name(&self.pkg.manifest, &self.config_values)
    }

    /// 所屬套件 ID（信任、元件快取、安全模式、套件移除使用）。
    fn package_id(&self) -> &str {
        self.pkg.id()
    }

    fn uses_wakeup_timer(&self) -> bool {
        self.pkg.manifest.refresh.mode == RefreshMode::OnWakeup
    }

    fn wake_slot(&self) -> WakeSlot {
        WakeSlot {
            uses_wakeup: self.uses_wakeup_timer(),
            covered: self.covered,
            next_due_ms: self.next_wakeup_due_ms,
            deferred_action_due_ms: self.action_gate.next_due_ms(),
        }
    }

    fn on_render(
        &mut self,
        dpi_scale: f32,
        theme: ThemeMode,
        timestamp_ms: u64,
    ) -> Result<(Vec<FlatUiNode>, u64)> {
        let (w_dip, h_dip) = self.size.dip_dimensions();
        let started = Instant::now();
        let (nodes, _metrics) = self
            .sandbox
            .on_render(ComponentFrameContext {
                size: self.size,
                width_dip: w_dip,
                height_dip: h_dip,
                dpi_scale,
                theme,
                accent_rgba: 0x0A84_FFFF,
                timestamp_ms,
            })
            .with_context(|| format!("WASM on_render 失敗 ({})", self.id()))?;
        let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(0);
        let mut nodes = nodes;
        media_host::dress(self, &mut nodes);
        Ok((nodes, elapsed_us))
    }
}

/// 命令列啟動選項。
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
struct CliOptions {
    dry_run: bool,
    benchmark: bool,
    /// `--bench-thumbnails`：量測小工具庫縮圖的記憶體與時間（`FP-15`）
    bench_thumbnails: bool,
    /// `--bench-scenario <live|live12,…>`：展示架同時看得見幾張卡片（見 [`thumb_bench`]）
    bench_scenario: Option<String>,
    /// `--bench-wallpaper <圖檔>`：量測桌面卡片時墊在後面的桌布（見 [`card_bench`]）
    bench_wallpaper: Option<PathBuf>,
    debug: bool,
    pause_on_exit: bool,
    show_help: bool,
    log_file: Option<PathBuf>,
    render_preview_dir: Option<PathBuf>,
    /// `--preview-only`：只輸出檔名含有其中一段文字（以逗號分隔）的管理中心預覽
    preview_only: Option<String>,
    audit_layout: bool,
    /// `--audit-strict`：字級過小與走勢圖抖動也讓 `--audit-layout` 失敗
    audit_strict: bool,
    audit_png_dir: Option<PathBuf>,
    /// `--render-glass <輸出資料夾> <桌布檔>`：把示意小工具以各種玻璃設定疊在桌布上，並量測文字對比
    render_glass: Option<(PathBuf, PathBuf)>,
    /// `--render-store-previews <目錄> [100|150]`：社群倉庫用的預覽圖（見 [`store_previews`]）
    store_previews: Option<store_previews::StorePreviewOptions>,
    open_manager: bool,
    /// `--quit`：請正在執行的實例正常結束並等待它結束（安裝／解除安裝腳本使用）
    quit: bool,
    /// `--install <檔案>`：安裝 `.dkwidget` 單檔套件（檔案關聯的開啟命令；交給正在執行的實例顯示同意面板，`FP-33`）
    install_file: Option<PathBuf>,
    /// `--recover`：依換版日誌復原中斷的更新（`RunOnce` 在登入時執行，`FP-24`）
    recover_update: bool,
    /// `--apply-update <新版資料夾> --install-dir <目錄> --expect-version <版本>`：更新程式模式（`FP-24`）
    apply: ApplyUpdateArgs,
    /// `--restarted`：Windows 在當機或無回應後自動重新啟動（`FP-18`；只影響意外結束的判斷與提示）
    restarted: bool,
    packages_dir: Option<PathBuf>,
    /// 覆寫本機 `.cwasm` 信任紀錄位置（測試與發行自檢用；預設 `%LOCALAPPDATA%\DeskKit\trusted-packages.sha256`）
    trust_store: Option<PathBuf>,
    widget_count: usize,
    duration_secs: Option<u64>,
    theme: ThemeMode,
    theme_explicit: Option<ThemeMode>,
    backdrop: BackdropMode,
    /// `--text-scale <百分比>`：`--audit-layout` 額外稽核的文字大小（`FP-23`；預設 150%）
    text_scale: Option<f32>,
    /// `--migrate-dir <複本>`：在設定資料夾的複本上試跑舊小工具整併（不列在說明中）
    migrate_dir: Option<PathBuf>,
    /// `--perf-report <file.json>`：以常駐主迴圈量測效能並寫出報告（`FP-10`）
    perf: Option<perf_report::PerfOptions>,
    unknown_args: Vec<String>,
    /// 第一個不屬於一般啟動的旗標（預覽、稽核、拼錯或漏掉參數的旗標）
    tool_flag: Option<String>,
}

/// 一般啟動（含自動啟動、檔案關聯與更新後重啟）會用到的旗標。
const RESIDENT_FLAGS: [&str; 19] = [
    "-d",
    "--debug",
    "--pause-on-exit",
    "--log-file",
    "--packages-dir",
    "--aot-dir",
    "--trust-store",
    "--install",
    "--open-manager",
    "--widgets",
    "--seconds",
    "--theme",
    "--backdrop",
    "--text-scale",
    apply_update::INSTALL_DIR_ARG,
    apply_update::EXPECT_VERSION_ARG,
    apply_update::AFTER_UPDATE_ARG,
    apply_update::EXIT_WHEN_READY_ARG,
    crash_recovery::RESTARTED_ARG,
];

/// `--theme` 的值（無法辨識時為深色）。
fn parse_theme_arg(value: &str) -> ThemeMode {
    match value {
        "light" => ThemeMode::Light,
        "tinted" => ThemeMode::Tinted,
        "high-contrast" => ThemeMode::HighContrast,
        _ => ThemeMode::Dark,
    }
}

/// `--apply-update` 模式的參數（`FP-24`）。
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_field_names)]
struct ApplyUpdateArgs {
    staged: Option<PathBuf>,
    install_dir: Option<PathBuf>,
    expect_version: Option<String>,
    /// `--after-update`：由更新程式或復原啟動的新版（換版進行中仍可啟動）
    after_update: bool,
    /// `--exit-when-ready`：結束 DeskKit 時安裝，新版寫入就緒標記後自行結束
    exit_when_ready: bool,
}

impl CliOptions {
    /// 帶一個值的選項（路徑或版本號）。
    fn set_value_flag(&mut self, flag: &str, value: &str) {
        let path = Some(PathBuf::from(value));
        match flag {
            "--log-file" => self.log_file = path,
            "--render-preview" => self.render_preview_dir = path,
            "--trust-store" => self.trust_store = path,
            "--migrate-dir" => self.migrate_dir = path,
            "--install" => self.install_file = path,
            apply_update::APPLY_UPDATE_ARG => self.apply.staged = path,
            apply_update::INSTALL_DIR_ARG => self.apply.install_dir = path,
            apply_update::EXPECT_VERSION_ARG => self.apply.expect_version = Some(value.to_string()),
            _ => self.packages_dir = path,
        }
    }

    /// 沒有任何旗標時的選項（`debug` 由 `DESKKIT_DEBUG` 環境變數決定）。
    fn defaults(debug: bool) -> Self {
        Self {
            dry_run: false,
            benchmark: false,
            bench_thumbnails: false,
            bench_scenario: None,
            bench_wallpaper: None,
            debug,
            pause_on_exit: false,
            show_help: false,
            log_file: None,
            render_preview_dir: None,
            preview_only: None,
            audit_layout: false,
            audit_strict: false,
            audit_png_dir: None,
            render_glass: None,
            store_previews: None,
            open_manager: false,
            quit: false,
            install_file: None,
            recover_update: false,
            apply: ApplyUpdateArgs::default(),
            restarted: false,
            packages_dir: None,
            trust_store: None,
            widget_count: 10,
            duration_secs: None,
            theme: ThemeMode::Dark,
            theme_explicit: None,
            backdrop: BackdropMode::SelfBlurredWallpaper,
            text_scale: None,
            migrate_dir: None,
            perf: None,
            unknown_args: Vec::new(),
            tool_flag: None,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn parse(args: &[String]) -> Self {
        let env_debug = env::var("DESKKIT_DEBUG").is_ok_and(|v| is_truthy_env(&v));
        let mut opts = Self::defaults(env_debug);
        opts.tool_flag = args
            .iter()
            .skip(1)
            .find(|a| a.starts_with('-') && !RESIDENT_FLAGS.contains(&a.as_str()))
            .cloned();

        let mut i = 1usize;
        while i < args.len() {
            match args[i].as_str() {
                "-h" | "--help" => opts.show_help = true,
                "--dry-run" => opts.dry_run = true,
                "--benchmark" => opts.benchmark = true,
                "--bench-thumbnails" => opts.bench_thumbnails = true,
                "--bench-scenario" => {
                    if let Some(name) = args.get(i + 1) {
                        opts.bench_thumbnails = true;
                        opts.bench_scenario = Some(name.clone());
                        i += 1;
                    }
                }
                "--preview-only" => {
                    opts.preview_only = args.get(i + 1).cloned();
                    i += 1;
                }
                "--bench-wallpaper" => {
                    if let Some(path) = args.get(i + 1) {
                        opts.bench_wallpaper = Some(PathBuf::from(path));
                        i += 1;
                    }
                }
                "-d" | "--debug" => opts.debug = true,
                "--pause-on-exit" => opts.pause_on_exit = true,
                flag @ ("--log-file"
                | "--render-preview"
                | "--packages-dir"
                | "--aot-dir"
                | "--trust-store"
                | "--migrate-dir"
                | "--install"
                | apply_update::APPLY_UPDATE_ARG
                | apply_update::INSTALL_DIR_ARG
                | apply_update::EXPECT_VERSION_ARG) => {
                    if let Some(value) = args.get(i + 1) {
                        opts.set_value_flag(flag, value);
                        i += 1;
                    }
                }
                "--render-glass" => {
                    if let (Some(dir), Some(file)) = (args.get(i + 1), args.get(i + 2)) {
                        opts.render_glass = Some((PathBuf::from(dir), PathBuf::from(file)));
                        i += 2;
                    }
                }
                "--render-store-previews" => {
                    if let Some((preview, used)) =
                        store_previews::StorePreviewOptions::parse(&args[i + 1..])
                    {
                        opts.store_previews = Some(preview);
                        i += used;
                    }
                }
                "--open-manager" => opts.open_manager = true,
                "--quit" => opts.quit = true,
                apply_update::RECOVER_ARG => opts.recover_update = true,
                apply_update::AFTER_UPDATE_ARG => opts.apply.after_update = true,
                apply_update::EXIT_WHEN_READY_ARG => opts.apply.exit_when_ready = true,
                crash_recovery::RESTARTED_ARG => opts.restarted = true,
                "--audit-strict" => opts.audit_strict = true,
                "--audit-layout" => {
                    opts.audit_layout = true;
                    if let Some(dir) = args.get(i + 1).filter(|a| !a.starts_with('-')) {
                        opts.audit_png_dir = Some(PathBuf::from(dir));
                        i += 1;
                    }
                }
                "--text-scale" => {
                    if let Some(scale) = parse_text_scale_arg(args.get(i + 1)) {
                        opts.text_scale = Some(scale);
                        i += 1;
                    }
                }
                "--widgets" => {
                    if let Some(n) = args.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                        opts.widget_count = n.clamp(1, 20);
                        i += 1;
                    }
                }
                "--seconds" => {
                    if let Some(s) = args.get(i + 1).and_then(|s| s.parse::<u64>().ok()) {
                        opts.duration_secs = Some(s.clamp(1, 3600));
                        i += 1;
                    }
                }
                "--theme" => {
                    if let Some(t) = args.get(i + 1) {
                        let parsed = parse_theme_arg(t);
                        opts.theme = parsed;
                        opts.theme_explicit = Some(parsed);
                        i += 1;
                    }
                }
                "--backdrop" => {
                    if let Some(b) = args.get(i + 1) {
                        opts.backdrop = match b.as_str() {
                            "dwm" => BackdropMode::DwmAcrylic,
                            _ => BackdropMode::SelfBlurredWallpaper,
                        };
                        i += 1;
                    }
                }
                flag @ ("--perf-report" | "--perf-scenario") => {
                    if opts.parse_perf_flag(flag, args.get(i + 1)) {
                        i += 1;
                    }
                }
                other => opts.unknown_args.push(other.to_owned()),
            }
            i += 1;
        }
        opts.finish_perf_flags();
        opts
    }

    /// 效能報告：`--seconds` 是量測長度（另加暖機），由報告記錄器決定結束時間。
    fn finish_perf_flags(&mut self) {
        if let Some(p) = self.perf.as_mut() {
            p.seconds = self.duration_secs.unwrap_or(perf_report::DEFAULT_SECONDS);
            self.duration_secs = Some(p.seconds + perf_report::WARMUP.as_secs());
        }
    }

    /// `--perf-report <檔案>` 與 `--perf-scenario <情境>`；用掉下一個參數時回傳 `true`。
    fn parse_perf_flag(&mut self, flag: &str, value: Option<&String>) -> bool {
        let Some(value) = value else {
            return false;
        };
        if flag == "--perf-report" {
            self.perf = Some(perf_report::PerfOptions {
                path: PathBuf::from(value),
                scenario: self.perf.as_ref().map(|p| p.scenario).unwrap_or_default(),
                seconds: perf_report::DEFAULT_SECONDS,
            });
            return true;
        }
        let Some(scenario) = perf_report::PerfScenario::parse(value) else {
            return false;
        };
        if let Some(p) = self.perf.as_mut() {
            p.scenario = scenario;
        } else {
            self.unknown_args
                .push("--perf-scenario（需搭配 --perf-report）".to_string());
        }
        true
    }
}

fn is_truthy_env(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on" | "debug"
    )
}

/// 組合套件搜尋目錄清單：明確指定 `--packages-dir` 時只掃描該目錄；否則掃描使用者安裝目錄與
/// 主程式旁的 `packages`，除錯建置另含開發用 `target\packages`（規則見 [`package_search_dirs`]）。
fn resolve_package_search_dirs(explicit: Option<&Path>) -> Vec<(PathBuf, PackageSource)> {
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let cwd = env::current_dir().ok();
    package_search_dirs(
        explicit,
        default_user_packages_dir(),
        exe_dir.as_deref(),
        cwd.as_deref(),
        cfg!(debug_assertions),
    )
}

/// 本機 `.cwasm` 信任紀錄位置（`--trust-store` 可覆寫）。
fn local_trust_path(opts: &CliOptions) -> PathBuf {
    opts.trust_store
        .clone()
        .unwrap_or_else(default_local_trust_path)
}

/// 宿主的 `.cwasm` 信任集合：主程式同目錄的官方清單 + 本機信任紀錄。
fn load_host_trust(opts: &CliOptions) -> TrustedArtifacts {
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    TrustedArtifacts::load_for_host(exe_dir.as_deref(), &local_trust_path(opts))
}

/// 建立已載入信任集合的 WASM Component 宿主（未受信任的 `.cwasm` 一律拒絕反序列化）。
fn new_wasm_host(opts: &CliOptions, data_root: Option<PathBuf>) -> Result<WasmComponentHost> {
    let host = match data_root {
        Some(root) => WasmComponentHost::with_data_root(SandboxLimits::default(), root)?,
        None => WasmComponentHost::new(SandboxLimits::default())?,
    };
    let trusted = load_host_trust(opts);
    tracing::debug!(entries = trusted.len(), "已載入 .cwasm 信任集合");
    host.set_trusted_artifacts(trusted);
    host.set_thread_cpu_clock(deskkit_desktop::thread_cpu_time);
    Ok(host)
}

/// 背景安裝工作所需的資料：全部是擁有權資料，可移到背景執行緒，不借用 UI 執行緒上的任何狀態。
struct InstallJob {
    /// 使用者同意時看到的套件 ID
    widget_id: String,
    /// 來源資料夾（`manifest.toml` + `widget.wasm`）
    pkg_dir: PathBuf,
    user_packages_dir: PathBuf,
    trust_path: PathBuf,
    /// 使用者同意時看到的檔案雜湊；安裝時檔案若已被換掉即中止
    expected: ExpectedSourceDigests,
    /// `.dkwidget` 解開的暫存資料夾（`FP-33`）：工作結束或取消時隨之刪除
    staging: Option<package_file::StagedPackage>,
    compiler: LocalCompiler,
}

/// 由誰在這台電腦上編譯。
enum LocalCompiler {
    /// 本程序的編譯器（開發版）
    #[cfg(feature = "jit")]
    InProcess(deskkit_runtime::ComponentPrecompiler),
    /// 同目錄的 `wgt.exe`（正式版）
    #[cfg_attr(feature = "jit", allow(dead_code))]
    Wgt(wgt_install::WgtTool),
}

impl LocalCompiler {
    // 開發版一定有編譯器；正式版可能找不到 `wgt.exe`
    #[cfg_attr(feature = "jit", allow(clippy::unnecessary_wraps))]
    fn find(wasm_host: &WasmComponentHost) -> Result<Self> {
        #[cfg(test)]
        if let Some(tool) = wgt_install::for_tests::tool() {
            return Ok(Self::Wgt(tool.present()?));
        }
        #[cfg(feature = "jit")]
        return Ok(Self::InProcess(wasm_host.precompiler()));
        #[cfg(not(feature = "jit"))]
        {
            let _ = wasm_host;
            Ok(Self::Wgt(wgt_install::WgtTool::beside_app()?))
        }
    }
}

/// 安裝完成的小工具。
#[derive(Debug, Clone, PartialEq, Eq)]
struct InstalledWidget {
    /// 套件 ID
    id: String,
    /// 顯示名稱（完成橫幅用）
    name: String,
}

/// 背景安裝工作的結果：成功時為安裝的小工具，失敗時為給使用者看的原因。
type InstallOutcome = Result<InstalledWidget, String>;

/// 正式版（無 JIT）交給 `wgt.exe install` 時的參數；同意當下的雜湊一併傳入，由 `wgt` 在安裝前比對。
fn wgt_install_args(
    pkg_dir: &Path,
    user_packages_dir: &Path,
    trust_path: &Path,
    expected: &ExpectedSourceDigests,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec![
        "install".into(),
        pkg_dir.as_os_str().to_owned(),
        "--packages-root".into(),
        user_packages_dir.as_os_str().to_owned(),
        "--trust-store".into(),
        trust_path.as_os_str().to_owned(),
    ];
    if let Some(ref digest) = expected.manifest_sha256 {
        args.push("--expect-manifest-sha256".into());
        args.push(digest.into());
    }
    if let Some(ref digest) = expected.wasm_sha256 {
        args.push("--expect-wasm-sha256".into());
        args.push(digest.into());
    }
    args
}

/// 在背景執行緒把 `widget.wasm` 在本機預編譯並安裝（此函式不得觸碰 UI 或桌面小工具）。
///
/// 含 JIT 的建置以本程序的編譯器處理；正式版（無 JIT）交給同目錄的 `wgt.exe`，由它在本機編譯並寫入
/// 信任紀錄。兩者都不使用來源資料夾內的 `.cwasm`，並且都在安裝前比對使用者同意時看到的雜湊。
fn run_install_job(job: InstallJob) -> Result<String, String> {
    match job.compiler {
        #[cfg(feature = "jit")]
        LocalCompiler::InProcess(precompiler) => {
            let outcome = install_or_upgrade_package(
                &job.pkg_dir,
                &job.user_packages_dir,
                &job.trust_path,
                false,
                &job.expected,
                &|wasm: &[u8]| precompiler.precompile(wasm).map_err(|e| e.to_string()),
            )
            .map_err(|e| {
                tracing::warn!(error = %e, "獨立小工具套件安裝/升級失敗");
                deskkit_common::user_messages::package_error_zh(&e)
            })?;
            tracing::info!(
                id = %outcome.widget_id,
                reviewed_id = %job.widget_id,
                version = %outcome.new_version,
                prev = ?outcome.previous_version,
                sha256 = %outcome.cwasm_sha256,
                "獨立小工具套件已在本機預編譯並安裝/升級"
            );
            Ok(outcome.widget_id)
        }
        LocalCompiler::Wgt(tool) => {
            let args = wgt_install_args(
                &job.pkg_dir,
                &job.user_packages_dir,
                &job.trust_path,
                &job.expected,
            );
            tool.install(&args, &job.user_packages_dir)?;
            tracing::info!(id = %job.widget_id, "獨立小工具套件已由 wgt 在本機預編譯並安裝/升級");
            Ok(job.widget_id)
        }
    }
}

/// 在 UI 執行緒準備背景安裝工作：檢查保留 ID、計算同意當下的雜湊並取得編譯器（或 `wgt.exe`）。
fn prepare_install_job(
    opts: &CliOptions,
    wasm_host: &WasmComponentHost,
    candidate: &WidgetPackageSource,
    user_packages_dir: &Path,
) -> Result<InstallJob> {
    check_installable(candidate)?;
    let expected = ExpectedSourceDigests::of_source(candidate)?;
    let compiler = LocalCompiler::find(wasm_host)?;
    Ok(InstallJob {
        widget_id: candidate.id().to_string(),
        pkg_dir: candidate.package_dir.clone(),
        user_packages_dir: user_packages_dir.to_path_buf(),
        trust_path: local_trust_path(opts),
        expected,
        staging: None,
        compiler,
    })
}

/// 安裝失敗時給使用者看的中文說明（英文細節只寫入日誌）。
fn install_error_zh(err: &anyhow::Error) -> String {
    if err.is::<wgt_install::WgtMissing>() {
        return deskkit_common::ui_copy::WGT_MISSING.to_string();
    }
    deskkit_common::user_messages::user_message_for_chain(err.chain()).unwrap_or_else(|| {
        "無法安裝這個小工具。請確認資料夾內有 manifest.toml 與 widget.wasm，或到「系統」開啟日誌資料夾查看細節。"
            .to_string()
    })
}

/// 管理中心選了套件資料夾後：驗證並計算同意當下的雜湊，回傳待安裝工作與同意面板的內容。
///
/// 驗證在 UI 執行緒（很快）；使用者在管理中心的同意面板按「安裝」後才以 [`spawn_install_job`]
/// 於背景預編譯。驗證失敗時顯示中文原因並回傳 `None`。
fn review_package_install(
    opts: &CliOptions,
    wasm_host: &WasmComponentHost,
    pkg_dir: &Path,
    user_packages_dir: &Path,
    registry: &PackageRegistry,
) -> Result<(InstallJob, deskkit_common::ConsentSummary), String> {
    // 散佈格式為 manifest.toml + widget.wasm；先驗證、檢查宿主版本相容性與保留 ID
    let candidate = load_package_source_dir(pkg_dir).map_err(|err| {
        tracing::warn!(error = %err, "候選套件目錄驗證失敗");
        deskkit_common::user_messages::package_error_zh(&err)
    })?;
    // 先計算雜湊再顯示同意面板：安裝時比對的是使用者看到的那一份檔案
    let job =
        prepare_install_job(opts, wasm_host, &candidate, user_packages_dir).map_err(|err| {
            tracing::warn!(id = %candidate.id(), error = %format!("{err:#}"), "拒絕安裝小工具套件");
            install_error_zh(&err)
        })?;
    let installed = registry.get(candidate.id()).map(|pkg| &pkg.manifest);
    let summary = build_consent_summary(&candidate.manifest, installed);
    Ok((job, summary))
}

/// 另一項背景工作進行中時的說明。
const BUSY_TASK_MESSAGE: &str = "另一項工作正在進行，請稍候再安裝。";

/// 在背景把 `.dkwidget` 解到暫存資料夾（`FP-33`；解壓縮不在 UI 執行緒）。
fn spawn_stage_job(
    file: &Path,
) -> Result<BackgroundTask<Result<package_file::StagedPackage, String>>, String> {
    let file = file.to_path_buf();
    let staging_root = default_data_dir().join("staging");
    BackgroundTask::spawn(
        "deskkit-stage-package",
        deskkit_common::ui_copy::PACKAGE_FILE_STAGING,
        move || package_file::stage_package_file(&file, &staging_root),
    )
    .map_err(|err| {
        tracing::warn!(error = %err, "無法建立解開套件檔的背景工作");
        "系統資源不足，無法開始安裝。請關閉一些程式後再試一次。".to_string()
    })
}

/// 查詢背景解開 `.dkwidget` 的工作：進行中回報 `Running`；成功時記下結果並讓 `PollInstallRequest`
/// 再交給管理中心審閱同一個檔案；失敗時回報原因。沒有這項工作時回傳 `None`。
fn poll_stage_job(
    job: &mut Option<(
        PathBuf,
        BackgroundTask<Result<package_file::StagedPackage, String>>,
    )>,
    ready: &mut Option<(PathBuf, package_file::StagedPackage)>,
    review: &mut Option<PathBuf>,
) -> Option<ManagerTaskStatus> {
    let (file, task) = job.as_ref()?;
    let outcome = match task.poll() {
        TaskPoll::Pending => return Some(ManagerTaskStatus::Running(task.label.clone())),
        TaskPoll::Done(outcome) => outcome,
        TaskPoll::Lost => Err(deskkit_common::ui_copy::PACKAGE_FILE_IO.to_string()),
    };
    let file = file.clone();
    *job = None;
    match outcome {
        Ok(staged) => {
            *ready = Some((file.clone(), staged));
            *review = Some(file);
            Some(ManagerTaskStatus::Idle)
        }
        Err(message) => Some(ManagerTaskStatus::Finished {
            message,
            packages_changed: false,
        }),
    }
}

/// 使用者同意後，在背景執行緒預編譯並安裝；無法建立背景工作時回傳白話錯誤字串（由管理中心橫幅呈現，零 `MessageBoxW`）。
fn spawn_install_job(job: InstallJob, widget_name: &str) -> Result<HostTask, String> {
    let label = format!("正在安裝「{widget_name}」…");
    let name = widget_name.to_string();
    BackgroundTask::spawn("deskkit-install", label, move || {
        run_install_job(job).map(|id| InstalledWidget { id, name })
    })
    .map(HostTask::Install)
    .map_err(|err| {
        tracing::warn!(error = %err, "無法建立安裝背景工作");
        "系統資源不足，無法開始安裝。請關閉一些程式後再試一次。".to_string()
    })
}
/// 開始安裝一個已下載並核對過的社群小工具：與使用者自選的套件走同一條路，在這台電腦上編譯，
/// 安裝前再比對一次清單釘住的雜湊。
fn start_store_install(
    ready: store_host::ReadyPackage,
    (opts, wasm_host): (&CliOptions, &WasmComponentHost),
    user_packages_dir: &Path,
    registry: &PackageRegistry,
) -> Result<HostTask, String> {
    let (mut job, _) = review_package_install(
        opts,
        wasm_host,
        ready.staged.dir(),
        user_packages_dir,
        registry,
    )?;
    if job.widget_id != ready.id {
        return Err(deskkit_common::ui_copy::STORE_FAIL_MISMATCH.to_string());
    }
    job.expected = ready.expected;
    job.staging = Some(ready.staged);
    let update = registry.get(&ready.id).is_some();
    match spawn_install_job(job, &ready.name)? {
        HostTask::Install(task) => Ok(HostTask::StoreInstall { task, update }),
        other => Ok(other),
    }
}

/// 沒有其他背景工作時，接著安裝下載好的社群小工具。
fn pump_store_install(
    store: &mut store_desk::StoreDesk,
    host_task: &mut Option<HostTask>,
    host: (&CliOptions, &WasmComponentHost),
    user_packages_dir: &Path,
    registry: &PackageRegistry,
) {
    if host_task.is_some() {
        return;
    }
    let Some(ready) = store.take_ready() else {
        return;
    };
    match start_store_install(ready, host, user_packages_dir, registry) {
        Ok(task) => *host_task = Some(task),
        Err(reason) => {
            store.finish_install(Err(reason));
        }
    }
}

/// 社群小工具的安裝結束：把結果記到清單上。
fn note_store_install(store: &mut store_desk::StoreDesk, done: &HostTaskDone) {
    if let HostTaskDone::StoreInstall { result, .. } = done {
        store.finish_install(result.as_ref().map(|_| ()).map_err(Clone::clone));
    }
}

/// 背景工作結果要顯示給使用者的訊息，以及小工具清單是否改變。
fn task_done_message(done: &HostTaskDone) -> (String, bool) {
    match done {
        HostTaskDone::Install(Ok(widget)) => (format!("已安裝並啟用「{}」", widget.name), true),
        HostTaskDone::Install(Err(err)) => (format!("安裝失敗：{err}"), false),
        HostTaskDone::StoreInstall { result, update } => match result {
            Ok(widget) => (store_desk::installed_message(&widget.name, *update), true),
            // 原因顯示在社群清單的那一列上
            Err(_) => (String::new(), false),
        },
        HostTaskDone::ExportDiagnostics(Ok(path)) => {
            (format!("診斷包已匯出到 {}", path.display()), false)
        }
        HostTaskDone::ExportDiagnostics(Err(err)) => (format!("匯出診斷包失敗：{err}"), false),
        HostTaskDone::DownloadFont(Ok(entry)) => (
            format!(
                "已下載並校驗「{}」（SHA-256 通過），可直接選用",
                entry.family_name
            ),
            true,
        ),
        HostTaskDone::DownloadFont(Err(err)) => (format!("下載字型失敗：{err}"), false),
    }
}

/// 驗證背景下載完成的開源字型檔是否可由 DirectWrite 載入，失敗時立即移除磁碟檔案並回傳錯誤；
/// 成功時同步重載縮圖與桌面小工具字型集合（管理中心開啟中與關閉後共用，對應 P1-4）。
#[allow(clippy::too_many_arguments)]
fn finalize_downloaded_font(
    done: HostTaskDone,
    gpu: &SharedGpuDevice,
    fonts_root: &Path,
    persisted: &PersistedLayout,
    paint_resources: &mut PaintResourceCache,
    desktop_fonts_loaded: &mut Option<Vec<PathBuf>>,
    widgets: &mut [ActiveWidget],
    thumb_host: Option<&mut live_thumbs::ThumbnailHost>,
) -> HostTaskDone {
    match done {
        HostTaskDone::DownloadFont(Ok(entry)) => {
            if font_file_loads_in_directwrite(
                gpu,
                &fonts_root.join(&entry.file_name),
                &entry.family_name,
            ) {
                if let Some(th) = thumb_host {
                    th.reload_custom_fonts(&imported_font_paths(fonts_root));
                }
                *desktop_fonts_loaded = None;
                sync_desktop_fonts(
                    fonts_root,
                    persisted,
                    paint_resources,
                    desktop_fonts_loaded,
                    widgets,
                );
                HostTaskDone::DownloadFont(Ok(entry))
            } else {
                let _ = deskkit_common::remove_imported_font(fonts_root, &entry.file_name);
                HostTaskDone::DownloadFont(Err(
                    "Windows DirectWrite 無法讀取下載的字型檔，已自動移除".to_string(),
                ))
            }
        }
        other => other,
    }
}

/// 在 UI 執行緒處理已完成的背景工作：安裝成功時呼叫 `apply_install` 套用到桌面，失敗時透過管理中心橫幅回報原因（零 `MessageBoxW`）。
fn finish_host_task(done: &HostTaskDone, apply_install: impl FnOnce(&str)) -> ManagerTaskStatus {
    let (message, packages_changed) = task_done_message(done);
    match done {
        HostTaskDone::Install(Ok(widget))
        | HostTaskDone::StoreInstall {
            result: Ok(widget), ..
        } => apply_install(&widget.id),
        HostTaskDone::Install(Err(err))
        | HostTaskDone::StoreInstall {
            result: Err(err), ..
        } => {
            tracing::warn!(error = %err, "安裝小工具套件失敗");
        }
        HostTaskDone::ExportDiagnostics(Ok(path)) => {
            tracing::info!(path = %path.display(), "已匯出診斷包");
            // 匯出後直接開啟該資料夾，使用者可立即附加到回報中
            if !open_folder_in_explorer(path) {
                tracing::warn!(path = %path.display(), "無法開啟診斷包資料夾");
            }
        }
        HostTaskDone::ExportDiagnostics(Err(err)) => {
            tracing::warn!(error = %err, "匯出診斷包失敗");
        }
        HostTaskDone::DownloadFont(Ok(entry)) => {
            tracing::info!(
                family = %entry.family_name,
                file = %entry.file_name,
                "已於應用程式內下載、驗證 SHA-256 並匯入開源字型"
            );
        }
        HostTaskDone::DownloadFont(Err(err)) => {
            tracing::warn!(error = %err, "應用程式內下載字型失敗");
        }
    }
    // 小工具安裝完成：管理中心在「安裝小工具」列顯示綠色勾號，並標出「已安裝」中的新列
    if let HostTaskDone::Install(Ok(widget)) = done {
        return ManagerTaskStatus::Installed {
            message,
            widget_id: widget.id.clone(),
        };
    }
    if message.is_empty() {
        return ManagerTaskStatus::Idle;
    }
    ManagerTaskStatus::Finished {
        message,
        packages_changed,
    }
}

/// 宿主目前在背景執行的工作（同一時間只有一個；管理中心在進行中時停用安裝與匯出按鈕）。
enum HostTask {
    /// 安裝或升級小工具套件
    Install(BackgroundTask<InstallOutcome>),
    /// 安裝或更新社群小工具；`update` 為已經安裝過
    StoreInstall {
        task: BackgroundTask<InstallOutcome>,
        update: bool,
    },
    /// 匯出診斷包（成功時為輸出資料夾）
    ExportDiagnostics(BackgroundTask<Result<PathBuf, String>>),
    /// 下載精選開源字型並校驗 SHA-256（對應 C8）
    DownloadFont(BackgroundTask<Result<deskkit_common::ImportedFontEntry, String>>),
}

impl HostTask {
    fn label(&self) -> &str {
        match self {
            Self::Install(task) | Self::StoreInstall { task, .. } => &task.label,
            Self::ExportDiagnostics(task) => &task.label,
            Self::DownloadFont(task) => &task.label,
        }
    }
}

/// 背景工作完成後要在 UI 執行緒處理的結果。
enum HostTaskDone {
    Install(InstallOutcome),
    StoreInstall {
        result: InstallOutcome,
        update: bool,
    },
    ExportDiagnostics(Result<PathBuf, String>),
    DownloadFont(Result<deskkit_common::ImportedFontEntry, String>),
}

/// 安裝完成後套用到桌面與小工具庫的方式。
type ApplyInstalled =
    fn(SpawnContext<'_>, &str, &mut InstalledApplyState<'_>, &InstalledApplyEnv<'_>);

impl HostTaskDone {
    /// 社群小工具只放進小工具庫；使用者自選的套件直接啟用。
    fn apply_with(&self) -> ApplyInstalled {
        match self {
            Self::StoreInstall { .. } => apply_store_package,
            _ => apply_installed_package,
        }
    }
}

/// 非阻塞查詢背景工作；完成（或工作執行緒異常結束）時取出結果並清空 `slot`。
fn poll_host_task(slot: &mut Option<HostTask>) -> Option<HostTaskDone> {
    let done = match slot.as_ref()? {
        HostTask::Install(task) => match task.poll() {
            TaskPoll::Pending => return None,
            TaskPoll::Done(outcome) => HostTaskDone::Install(outcome),
            TaskPoll::Lost => HostTaskDone::Install(Err("安裝工作意外中止".to_string())),
        },
        HostTask::StoreInstall { task, update } => {
            let result = match task.poll() {
                TaskPoll::Pending => return None,
                TaskPoll::Done(outcome) => outcome,
                TaskPoll::Lost => Err("安裝工作意外中止".to_string()),
            };
            HostTaskDone::StoreInstall {
                result,
                update: *update,
            }
        }
        HostTask::ExportDiagnostics(task) => match task.poll() {
            TaskPoll::Pending => return None,
            TaskPoll::Done(result) => HostTaskDone::ExportDiagnostics(result),
            TaskPoll::Lost => HostTaskDone::ExportDiagnostics(Err("匯出工作意外中止".to_string())),
        },
        HostTask::DownloadFont(task) => match task.poll() {
            TaskPoll::Pending => return None,
            TaskPoll::Done(result) => HostTaskDone::DownloadFont(result),
            TaskPoll::Lost => HostTaskDone::DownloadFont(Err("字型下載工作意外中止".to_string())),
        },
    };
    *slot = None;
    Some(done)
}

/// 目前要套用的主題：命令列指定優先，其次依「跟隨系統」、系統深淺色與高對比決定。
fn effective_theme(opts: &CliOptions, persisted: &PersistedLayout) -> ThemeMode {
    opts.theme_explicit.unwrap_or_else(|| {
        resolve_effective_theme(
            persisted.theme_follows_system,
            persisted.theme,
            is_system_light_theme(),
            is_system_high_contrast(),
        )
    })
}

/// 系統匣選單是否勾選「自動（跟隨系統）」。
const fn theme_follows_system(opts: &CliOptions, persisted: &PersistedLayout) -> bool {
    opts.theme_explicit.is_none() && persisted.theme_follows_system
}

/// 把啟用清單中舊版的 stem（`widget_system_usage`）換成對應的套件 ID。回傳是否有改變。
fn normalize_legacy_enabled_keys(
    registry: &PackageRegistry,
    persisted: &mut PersistedLayout,
) -> bool {
    let specs = resolve_enabled_instances(registry, persisted, false);
    let mut changed = false;
    let mut normalized: Vec<String> = Vec::with_capacity(persisted.enabled_widgets.len());
    for key in &persisted.enabled_widgets {
        let canonical = if deskkit_common::InstanceKey::parse(key).is_some() {
            key.clone()
        } else {
            let norm = key.replace('_', "-");
            match specs
                .iter()
                .find(|(p, _, _)| p.id().ends_with(norm.trim_start_matches("widget-")))
            {
                Some((p, _, _)) => {
                    changed = true;
                    p.id().to_string()
                }
                None => key.clone(),
            }
        };
        if normalized.contains(&canonical) {
            changed = true;
        } else {
            normalized.push(canonical);
        }
    }
    if changed {
        persisted.enabled_widgets = normalized;
    }
    changed
}

/// 不在 `kept` 中的額外實例（已移除）留下的尺寸、色調、字型覆寫與各螢幕組合的位置一律忘掉。
/// 回傳是否有改變。
fn forget_removed_instance_looks(persisted: &mut PersistedLayout, kept: &[String]) -> bool {
    let keep = |key: &String| deskkit_common::package_of(key) == key.as_str() || kept.contains(key);
    let before =
        persisted.widget_sizes.len() + persisted.widget_tones.len() + persisted.widget_fonts.len();
    persisted.widget_sizes.retain(|k, _| keep(k));
    persisted.widget_tones.retain(|k, _| keep(k));
    persisted.widget_fonts.retain(|k, _| keep(k));
    // 新的同序號實例不回到舊實例當時的位置
    let mut moved = false;
    for placements in persisted.monitor_layouts.values_mut() {
        let n = placements.len();
        placements.retain(|p| keep(&p.stem));
        moved |= placements.len() != n;
    }
    // 休眠表一併忘記已移除實例的位置（keep＝主實例或仍啟用；停用的主實例保留其休眠條目供還原）
    let dormant_n = persisted.dormant_placements.len();
    persisted.dormant_placements.retain(|k, _| keep(k));
    moved |= persisted.dormant_placements.len() != dormant_n;
    moved
        || before
            != persisted.widget_sizes.len()
                + persisted.widget_tones.len()
                + persisted.widget_fonts.len()
}

/// 仍有人使用、不可清除也不可重新配置的實例鍵：啟用中、整併後保留的、情境用到的，以及尚未收尾的
/// 整併用到的。
fn keys_in_use(
    persisted: &PersistedLayout,
    scenes: &scenes::SceneHost,
    data_dir: &Path,
) -> Vec<String> {
    let mut retained = persisted.retained_instances.clone();
    retained.extend(package_migration::protected_keys(data_dir));
    deskkit_common::family::migration::instance_keys_to_keep(
        &persisted.enabled_widgets,
        &retained,
        &scenes.keep_keys(&[]),
    )
    .into_iter()
    .map(str::to_string)
    .collect()
}

/// 加入或複製小工具時不可覆蓋的實例。整併後保留的、以及尚未收尾的整併寫出的，可以由同一種小工具沿用，
/// 但絕不配給新的小工具。
fn reserved_keys(
    persisted: &PersistedLayout,
    scenes: &scenes::SceneHost,
    data_dir: &Path,
    paths: &RemovalPaths,
) -> ReservedKeys {
    let mut retained = persisted.retained_instances.clone();
    retained.extend(package_migration::protected_keys(data_dir));
    ReservedKeys::collect(
        &scenes.keep_keys(&persisted.enabled_widgets),
        &retained,
        paths,
    )
}

/// 啟動時整理實例資料的條件。
struct StartupInstances<'a> {
    search_dirs: &'a [(PathBuf, PackageSource)],
    data_dir: &'a Path,
    layout_path: &'a Path,
    removal_paths: &'a RemovalPaths,
    /// 真的讀到了佈局檔
    layout_loaded: bool,
    /// 整併舊套件（只在一般常駐執行時）
    migrate: bool,
}

/// 整併舊套件 → 讀取情境 → 清除已移除的額外實例（`FP-30`）。**順序不可對調**：情境要在換鍵之後才讀，
/// 清除時的保留清單才會是新的鍵。回傳情境與要給使用者看的訊息。
fn settle_instances(
    startup: &StartupInstances<'_>,
    persisted: &mut PersistedLayout,
) -> (scenes::SceneHost, Option<(String, String)>) {
    let mut notice = None;
    if startup.layout_loaded && startup.migrate {
        notice = migrate_legacy_packages(startup, persisted);
    }
    accounts::finish_deferred(startup.data_dir);
    let pruned =
        startup.layout_loaded && package_migration::prune_retained(persisted, startup.data_dir);
    let scenes = scenes::SceneHost::load_from(startup.data_dir);
    // 只在真的讀到佈局檔時清除：讀不到（損毀、不支援的新版）時啟用清單是空的預設值，
    // 清除會把所有副本的設定與資料當成已移除而永久刪掉
    if !startup.layout_loaded {
        return (scenes, notice);
    }
    // 情境（`R-27`）：其他情境用到的額外實例不在啟用清單中，但設定與資料不可被清除
    let mut keep = keys_in_use(persisted, &scenes, startup.data_dir);
    let waiting = persisted.removed_instances.clone();
    let swept = removal::sweep_removed_instances(
        &keep,
        persisted,
        startup.removal_paths,
        current_unix_ms(),
    );
    // 還在保留期限內的副本，外觀與位置也一起留著
    keep.extend(persisted.removed_instances.since_ms.keys().cloned());
    let forgotten = forget_removed_instance_looks(persisted, &keep);
    let removed = &persisted.removed_instances;
    let counted = (&waiting.since_ms, &waiting.days) != (&removed.since_ms, &removed.days);
    if forgotten || pruned || counted {
        tracing::info!(count = swept.len(), "已清除移除的額外實例資料");
        if let Err(err) = persist::save_layout_debounced(startup.layout_path, persisted) {
            tracing::warn!(error = %err, "更新佈局失敗");
        }
    }
    (scenes, notice)
}

/// 整併後何時刪除舊檔案。更新失敗會還原舊版：在那之前保留（更新快照不含小工具資料與憑證）。
fn migration_clean_up(data_dir: &Path) -> package_migration::CleanUp {
    let updates = data_dir.join("updates");
    let can_roll_back = apply_update::journal_path(&updates).exists()
        || updates.join(apply_update::SNAPSHOT_DIR_NAME).exists();
    if can_roll_back {
        package_migration::CleanUp::Keep
    } else {
        package_migration::CleanUp::OnLaterLaunch
    }
}

/// 啟動時把舊的單一用途套件整併為新套件（見 [`package_migration`]），並重新讀取改寫後的版面。
/// 失敗時保留原本的設定並記錄，下次啟動再試；回傳要給使用者看的訊息。
fn migrate_legacy_packages(
    startup: &StartupInstances<'_>,
    persisted: &mut PersistedLayout,
) -> Option<(String, String)> {
    let data_dir = startup.data_dir;
    // 前面的步驟可能有延後寫入的內容：先寫出，整併才會讀到。寫不出去時不可用磁碟上的舊內容整併
    let unsaved = persist::flush_all()
        .into_iter()
        .find(|(path, _)| path.starts_with(data_dir));
    if let Some((path, err)) = unsaved {
        tracing::error!(path = %path.display(), error = %err, "設定寫不出去，這次不整併舊小工具");
        return Some(migration_failed_notice(None));
    }
    let held = package_migration::held_packages(&PackageRegistry::discover(startup.search_dirs));
    let result = package_migration::run(&package_migration::Options {
        data_dir,
        held: &held,
        first_run_order: &LEGACY_STARTER_WIDGET_IDS,
        now: SystemTime::now(),
        utc_offset_minutes: deskkit_connect::local_utc_offset_minutes(),
        clean_up: migration_clean_up(data_dir),
        free_bytes: deskkit_desktop::free_disk_bytes(data_dir),
    });
    // 整併直接改寫檔案：延後寫入佇列不可再以「上次寫過相同內容」略過
    persist::forget_all();
    let (waiting, failed) = match result {
        Ok(
            package_migration::Outcome::NotNeeded | package_migration::Outcome::LayoutUnavailable,
        ) => return None,
        Ok(outcome) => {
            tracing::info!(
                "舊小工具整併：{}",
                package_migration::describe(&outcome).trim_end()
            );
            let waiting = match outcome {
                package_migration::Outcome::Waiting(waiting)
                | package_migration::Outcome::Resumed { waiting, .. } => waiting,
                package_migration::Outcome::Migrated(summary) => summary.unreadable,
                _ => Vec::new(),
            };
            (waiting, None)
        }
        Err(err) => {
            tracing::error!(error = %format!("{err:#}"), "舊小工具整併失敗，保留原本的設定，下次啟動再試");
            (Vec::new(), Some(migration_failed_notice(Some(&err))))
        }
    };
    // 版面可能已由整併（或上一次整併的收尾）改寫：任何還沒寫出的舊版面都不可再蓋掉它
    persist::discard(startup.layout_path);
    let (layout, loaded) = load_layout_checked(startup.layout_path);
    if loaded {
        *persisted = layout;
    }
    failed.or_else(|| waiting_notice(&waiting, persisted))
}

/// 有小工具的檔案讀不到、這次沒有顯示時的系統匣訊息（沒有安裝的不提）。
fn waiting_notice(
    waiting: &[package_migration::HeldWidget],
    persisted: &PersistedLayout,
) -> Option<(String, String)> {
    let missing: Vec<_> = waiting
        .iter()
        .filter(|widget| {
            let package = deskkit_common::package_of(&widget.key);
            persisted.enabled_widgets.contains(&widget.key)
                && deskkit_common::package::bundled_state(
                    package,
                    &persisted.removed_bundled,
                    &persisted.added_bundled,
                ) == deskkit_common::package::BundledState::Installed
        })
        .collect();
    let first = missing.first()?;
    // 有檔案不是被佔用而是真的讀不到時，先說那一個：等待與關閉其他程式都沒有用
    let issue = missing
        .iter()
        .filter_map(|widget| widget.issue.as_ref())
        .find(|issue| !issue.in_use)
        .or(first.issue.as_ref());
    let body = issue.map_or_else(
        || {
            "它們會在合併小工具的最後一步完成後回來。你的設定和資料都還在。\
             請重新開啟 DeskKit。"
                .to_string()
        },
        |issue| format!("你的設定和資料都還在。{}", file_issue_advice(issue)),
    );
    Some((format!("有 {} 個小工具暫時沒有顯示", missing.len()), body))
}

/// 檔案打不開時該怎麼做：被佔用才提備份或同步軟體，其他原因則指出是哪個檔案。
fn file_issue_advice(issue: &package_migration::FileIssue) -> String {
    /// 系統匣訊息最多 255 個字，路徑太長時只留後段
    const MAX_PATH_CHARS: usize = 130;
    if issue.in_use {
        return "有檔案正被其他程式使用。請關閉備份或同步軟體，再重新開啟 DeskKit。".to_string();
    }
    let path = issue.path.display().to_string();
    let path = path.trim_start_matches(r"\\?\").replace('/', "\\");
    let chars = path.chars().count();
    let shown = if chars > MAX_PATH_CHARS {
        let tail: String = path.chars().skip(chars + 1 - MAX_PATH_CHARS).collect();
        format!("…{tail}")
    } else {
        path
    };
    format!("DeskKit 無法使用這個檔案，請確認你有權限開啟它，再重新開啟 DeskKit：{shown}")
}

/// 整併沒有完成時的系統匣訊息：設定都還在，以及該怎麼做。
fn migration_failed_notice(err: Option<&anyhow::Error>) -> (String, String) {
    let title = "小工具還沒有更新完成".to_string();
    let space = err.and_then(|err| err.downcast_ref::<package_migration::NotEnoughSpace>());
    let issue = err.and_then(|err| err.downcast_ref::<package_migration::FileIssue>());
    let advice = match (space, issue) {
        (Some(space), _) => format!(
            "磁碟空間不足，請空出至少 {} MB，再重新開啟 DeskKit。",
            space.needed_mb
        ),
        (None, Some(issue)) => file_issue_advice(issue),
        (None, None) => "請結束 DeskKit 再重新開啟；\
                         如果又看到這則訊息，請先重新啟動電腦。"
            .to_string(),
    };
    (title, format!("你的設定和資料都還在，沒有遺失。{advice}"))
}

/// 把右鍵選單的「調整大小」或「從桌面移除」寫入佈局。第一個實例移除只是停用（保留設定）；
/// 額外的實例移除後，設定與資料保留 7 天，之後啟動時由 [`removal::sweep_removed_instances`] 清除。
fn apply_widget_menu_layout_change(
    persisted: &mut PersistedLayout,
    widget_id: &str,
    command: WidgetMenuCommand,
) {
    match command {
        WidgetMenuCommand::Resize(size) => {
            // 在堆疊上改尺寸就是整組一起改（選單只開放所有成員都支援的尺寸；萬一仍有不支援的成員，
            // 由 `sanitize` 移出堆疊、回到桌面上單獨顯示）
            let members: Vec<String> =
                smart_stack::stack_index_of(&persisted.smart_stacks, widget_id).map_or_else(
                    || vec![widget_id.to_string()],
                    |i| persisted.smart_stacks[i].widget_ids.clone(),
                );
            for key in members {
                persisted.widget_sizes.insert(key, size);
            }
        }
        WidgetMenuCommand::RemoveFromDesktop => {
            persisted.enabled_widgets.retain(|id| id != widget_id);
        }
        WidgetMenuCommand::Configure
        | WidgetMenuCommand::OpenManager
        | WidgetMenuCommand::Refresh
        | WidgetMenuCommand::Duplicate
        | WidgetMenuCommand::Unstack
        | WidgetMenuCommand::ToggleAutoRotate
        | WidgetMenuCommand::ShowInStack(_)
        | WidgetMenuCommand::DissolveStack
        | WidgetMenuCommand::StackWith(_)
        | WidgetMenuCommand::UndoStackOp
        | WidgetMenuCommand::Action(_)
        | WidgetMenuCommand::SetOption(..) => {}
    }
}

/// 立即寫出每個小工具（含堆疊中暫存的成員）尚未落盤的 KV。
fn flush_widget_storage(widgets: &mut [ActiveWidget]) {
    for w in widgets.iter_mut() {
        w.sandbox.flush_storage();
    }
    for parked in parked_sandboxes_mut(widgets) {
        parked.flush_storage();
    }
}

/// 主題或外觀改變後讓所有小工具整張重繪。
fn invalidate_all_widgets(widgets: &mut [ActiveWidget]) {
    for w in widgets {
        w.diff_cache = FrameDiffCache::default();
        w.dirty = true;
    }
}

/// 復原移除：恢復安裝清單、桌面上的卡片與它們所在的堆疊到移除前。
fn undo_removal_in_layout(
    persisted: &mut PersistedLayout,
    item: &PendingRemoval,
    monitor_fp: &str,
) {
    if !item.was_hidden_bundled {
        persisted.mark_installed(&item.widget_id);
    }
    for snapshot in &item.stacks {
        let placements = persisted
            .monitor_layouts
            .entry(monitor_fp.to_string())
            .or_default();
        let _ = smart_stack::restore(
            snapshot,
            &mut persisted.smart_stacks,
            &mut persisted.enabled_widgets,
            placements,
        );
    }
    if item.was_enabled && !persisted.enabled_widgets.contains(&item.widget_id) {
        persisted.enabled_widgets.push(item.widget_id.clone());
    }
    // 同一小工具的其他實例（`FP-30`）：設定與資料在復原時限內都還在，放回桌面即可
    for key in &item.extra_instances {
        if !persisted.enabled_widgets.contains(key) {
            persisted.enabled_widgets.push(key.clone());
        }
    }
}

/// 把一個小工具記為已移除，並記下「復原」需要的東西（桌面上的每個實例、它們的位置與堆疊）。
/// 外觀、選項與位置都留著：官方小工具重新安裝後樣子不變，第三方的在真正刪除時才清掉。
fn record_removal(
    persisted: &mut PersistedLayout,
    widget_id: &str,
    staged: bool,
    monitor_fp: &str,
) -> PendingRemoval {
    let was_hidden = persisted.removed_bundled.iter().any(|id| id == widget_id);
    let on_desktop: Vec<String> = persisted
        .enabled_widgets
        .iter()
        .filter(|key| deskkit_common::package_of(key) == widget_id)
        .cloned()
        .collect();
    let was_enabled = on_desktop.iter().any(|key| key == widget_id);
    let mut item = PendingRemoval::new(widget_id, staged, was_hidden, was_enabled);
    let placements = persisted.monitor_layouts.get(monitor_fp);
    item.stacks = on_desktop
        .iter()
        .map(|key| {
            smart_stack::snapshot_before(
                &smart_stack::StackOp::Remove(key.clone()),
                &persisted.smart_stacks,
                &persisted.enabled_widgets,
                &|k: &str| placements?.iter().find(|p| p.stem == k).cloned(),
            )
        })
        .collect();
    item.extra_instances = on_desktop;
    item.extra_instances.retain(|key| key != widget_id);
    persisted.mark_removed(widget_id);
    item
}

/// 使用者安裝的套件真正刪除後，「已移除的內建套件」清單是否還要留著這個 ID：
/// 只有仍有同 ID 的內建套件時才保留（讓內建版本維持隱藏）；否則連同它的外觀與類別一起忘掉。
/// 回傳版面是否改變。
fn forget_removed_id(persisted: &mut PersistedLayout, widget_id: &str, has_bundled: bool) -> bool {
    if has_bundled {
        return false;
    }
    let before = persisted.removed_bundled.len();
    persisted.removed_bundled.retain(|id| id != widget_id);
    let mut changed = before != persisted.removed_bundled.len();
    changed |= persisted.widget_tones.remove(widget_id).is_some();
    changed |= persisted.widget_fonts.remove(widget_id).is_some();
    changed |= persisted.widget_categories.remove(widget_id).is_some();
    changed
}

/// 給使用者看的內建小工具名稱（找不到套件時用 ID）。
fn bundled_name(search_dirs: &[(PathBuf, PackageSource)], widget_id: &str) -> String {
    bundled_packages(search_dirs)
        .get(widget_id)
        .map_or_else(|| widget_id.to_string(), |p| p.manifest.widget.name.clone())
}

/// 內建套件目錄中是否有這個 ID 的套件。
fn bundled_package_exists(search_dirs: &[(PathBuf, PackageSource)], widget_id: &str) -> bool {
    bundled_packages(search_dirs).get(widget_id).is_some()
}

fn bundled_packages(search_dirs: &[(PathBuf, PackageSource)]) -> PackageRegistry {
    let bundled: Vec<(PathBuf, PackageSource)> = search_dirs
        .iter()
        .filter(|(_, source)| *source == PackageSource::Bundled)
        .cloned()
        .collect();
    PackageRegistry::discover(&bundled)
}

/// 已刪除（套件資料夾已不存在）的第三方 ID 從「已移除的內建套件」清單移除並存檔。
fn forget_finalized_ids<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    search_dirs: &[(PathBuf, PackageSource)],
    persisted: &mut PersistedLayout,
    layout_path: &Path,
) {
    let mut changed = false;
    for id in ids {
        changed |= forget_removed_id(persisted, id, bundled_package_exists(search_dirs, id));
    }
    if changed {
        if let Err(err) = persist::save_layout_now(layout_path, persisted) {
            tracing::warn!(error = %err, "更新已移除套件清單失敗");
        }
    }
}

/// 版面是否把這個官方小工具記為已解除安裝。
fn is_removed(persisted: &PersistedLayout, id: &str) -> bool {
    persisted
        .removed_bundled
        .iter()
        .any(|removed| removed == id)
}

/// 「復原」時限已過：真正刪除套件與其本機資料，並清掉它在隱藏清單中的殘留 ID。
fn finalize_removal_and_forget(
    item: &PendingRemoval,
    paths: &RemovalPaths,
    search_dirs: &[(PathBuf, PackageSource)],
    persisted: &mut PersistedLayout,
    layout_path: &Path,
) {
    if !item.staged_package {
        let id = item.widget_id.as_str();
        if let Some(data_dir) = paths.configs_dir.parent() {
            let outcome = own_data::delete(data_dir, id, &|id| is_removed(persisted, id));
            if outcome == own_data::Outcome::Failed {
                save_status::record_message(own_data::failure_text(&bundled_name(search_dirs, id)));
            }
        }
        return;
    }
    if removal::finalize_removal(item, paths) {
        forget_finalized_ids(
            [item.widget_id.as_str()],
            search_dirs,
            persisted,
            layout_path,
        );
    }
}

/// 從「更多小工具」安裝一個隨主程式提供的小工具：只回到小工具庫，不放到桌面上。只接受註冊表裡
/// 確實可以安裝的內建套件；回傳是否需要重新探索套件。
fn install_bundled(
    persisted: &mut PersistedLayout,
    registry: &PackageRegistry,
    widget_id: &str,
) -> bool {
    if !registry.available().any(|(pkg, _)| pkg.id() == widget_id) {
        tracing::warn!(id = %widget_id, "不是可以安裝的內建小工具，已略過");
        return false;
    }
    persisted.install_to_library(widget_id);
    tracing::info!(id = %widget_id, "已安裝內建小工具");
    true
}

/// 把新安裝的套件 ID 從「已移除的內建套件」清單移除並加入啟用清單（剛安裝的小工具直接啟用）。
fn enable_newly_installed(persisted: &mut PersistedLayout, widget_id: &str) {
    persisted.mark_installed(widget_id);
    // 安全模式中親自安裝（或重新安裝）的小工具：視同逐一允許載入
    if crash_recovery::safe_mode_blocks(widget_id) {
        crash_recovery::allow_in_safe_mode(widget_id);
    }
    if !persisted.enabled_widgets.iter().any(|id| id == widget_id) {
        persisted.enabled_widgets.push(widget_id.to_string());
    }
}

/// 收集診斷包摘要所需的資料（在 UI 執行緒執行，只讀取記憶體中的狀態，不讀任何設定檔或秘密）。
fn build_diagnostics_report(
    registry: &PackageRegistry,
    widget_notes: &WidgetNotes,
    os_build: u32,
) -> DiagnosticsReport {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (_, generated_at) =
        diagnostics::local_timestamp(now_secs, deskkit_connect::local_utc_offset_minutes());
    DiagnosticsReport {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        build_flavor: build_flavor().to_string(),
        os_build,
        generated_at,
        packages: registry
            .all()
            .into_iter()
            .map(|pkg| PackageLine {
                id: pkg.id().to_string(),
                version: pkg.version().to_string(),
                source: match pkg.source {
                    PackageSource::Bundled => "內建".to_string(),
                    PackageSource::UserInstalled => "使用者安裝".to_string(),
                },
            })
            .collect(),
        rejected: registry
            .rejected()
            .iter()
            .map(|r| IssueLine {
                id: r.widget_id.clone(),
                reason: r.reason.clone(),
            })
            .collect(),
        not_shown: widget_notes
            .iter()
            .map(|(id, reason)| IssueLine {
                id: id.clone(),
                reason: reason.clone(),
            })
            .collect(),
        log_dir: logging::default_log_dir(),
        user_profile: env::var("USERPROFILE").ok(),
    }
}

/// 建置類型（顯示於日誌與診斷包）。
const fn build_flavor() -> &'static str {
    if cfg!(feature = "jit") {
        "WASM AOT + JIT fallback"
    } else {
        "Pure No-JIT AOT Framework"
    }
}

/// 於背景將診斷包匯出至指定資料夾；啟動失敗時回傳白話錯誤字串交由管理中心橫幅呈現（零 `MessageBoxW`）。
fn start_diagnostics_export(report: DiagnosticsReport, dest: PathBuf) -> Result<HostTask, String> {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (stamp, _) =
        diagnostics::local_timestamp(now_secs, deskkit_connect::local_utc_offset_minutes());
    BackgroundTask::spawn(
        "deskkit-diagnostics",
        "正在匯出診斷包…",
        move || diagnostics::export_bundle(&report, &dest, &stamp).map_err(|e| e.to_string()),
    )
    .map(HostTask::ExportDiagnostics)
    .map_err(|err| err.to_string())
}
/// 依環境與執行檔路徑決定 `--debug` 預設日誌檔案位置。
fn resolve_default_debug_log_path() -> PathBuf {
    if let Ok(exe) = env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            return exe_dir.join("deskkit-debug.log");
        }
    }
    PathBuf::from("deskkit-debug.log")
}

/// 同步將日誌寫入 `stderr` 與指定檔案（供 `--debug` 診斷使用）。
#[derive(Clone)]
struct TeeLogWriter {
    file: Arc<Mutex<File>>,
}

struct TeeLogGuard {
    file: Arc<Mutex<File>>,
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for TeeLogWriter {
    type Writer = TeeLogGuard;

    fn make_writer(&'a self) -> Self::Writer {
        TeeLogGuard {
            file: Arc::clone(&self.file),
        }
    }
}

impl Write for TeeLogGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        if let Ok(mut guard) = self.file.lock() {
            let _ = guard.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = io::stderr().flush();
        if let Ok(mut guard) = self.file.lock() {
            let _ = guard.flush();
        }
        Ok(())
    }
}

/// 套用到全域 Registry 的日誌輸出層。
type BoxedLayer = Box<dyn tracing_subscriber::Layer<tracing_subscriber::Registry> + Send + Sync>;

/// 日誌設定結果：`--debug` 日誌檔路徑，以及常駐輪替日誌的背景寫檔守衛（需存活到行程結束）。
struct LoggingSetup {
    debug_log_path: Option<PathBuf>,
    _rotating_guard: Option<logging::LogWriterGuard>,
}

/// 初始化日誌：主控台（`--debug` 時同步寫入除錯日誌檔）＋常駐輪替日誌（`%LOCALAPPDATA%\DeskKit\logs`）。
///
/// 輪替日誌不需 `--debug`，預設等級 info；寫檔在背景執行緒進行，UI 執行緒只把整行放入有界佇列。
fn init_logging(opts: &CliOptions) -> LoggingSetup {
    let default_level = if opts.debug {
        "debug,wasmtime=warn,cranelift=warn"
    } else {
        "info"
    };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    let (rotating_writer, rotating_guard) = match logging::spawn_rotating_log(
        &logging::default_log_dir(),
        logging::MAX_LOG_FILE_BYTES,
        logging::KEPT_LOG_FILES,
        logging::LOG_QUEUE_CAPACITY,
        logging::LOG_QUEUE_MAX_BYTES,
    ) {
        Ok((writer, guard)) => (Some(writer), Some(guard)),
        Err(err) => {
            eprintln!("[DeskKit] 無法開啟日誌目錄，僅輸出至主控台：{err}");
            (None, None)
        }
    };
    let mut layers: Vec<BoxedLayer> = Vec::with_capacity(2);
    if let Some(writer) = rotating_writer {
        layers.push(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_thread_names(true)
                .with_writer(writer)
                .boxed(),
        );
    }

    let target_log = opts
        .log_file
        .clone()
        .or_else(|| opts.debug.then(resolve_default_debug_log_path));
    let tee = target_log.and_then(|path| {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()
            .map(|file| {
                (
                    path,
                    TeeLogWriter {
                        file: Arc::new(Mutex::new(file)),
                    },
                )
            })
    });

    let debug_log_path = if let Some((path, writer)) = tee {
        layers.push(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_thread_names(opts.debug)
                .with_writer(writer)
                .boxed(),
        );
        Some(path)
    } else {
        layers.push(
            tracing_subscriber::fmt::layer()
                .with_thread_names(opts.debug)
                .boxed(),
        );
        None
    };
    let _ = tracing_subscriber::registry()
        .with(layers.with_filter(filter))
        .try_init();
    LoggingSetup {
        debug_log_path,
        _rotating_guard: rotating_guard,
    }
}
fn print_usage() {
    println!("DeskKit — Windows 11 原生桌面小工具執行框架（純 API + 獨立 WASM AOT 套件）");
    println!("用法: deskkit-app.exe [選項]");
    println!("  -d, --debug                 啟用除錯診斷模式（寫入 deskkit-debug.log）");
    println!(
        "      --packages-dir <目錄>   額外指定獨立小工具套件目錄（預設掃描使用者與內建套件）"
    );
    println!(
        "      --theme <主題>          dark | light | tinted | high-contrast（搭配 --render-preview 時只輸出該主題的小工具預覽）"
    );
    println!("      --backdrop <方案>       self | dwm");
    println!("      --seconds <秒數>        執行指定秒數後自動退出");
    println!("      --dry-run               無頭端對端套件與沙盒管線自檢");
    println!("      --benchmark             執行 P0-06 實機效能基準壓測（--widgets <1-20>）");
    println!(
        "      --bench-thumbnails      量測小工具庫即時預覽的首圖、每秒更新、外觀切換時間與記憶體"
    );
    println!(
        "      --perf-report <檔案.json>  量測閒置效能並寫出 JSON 報告（暖機 5 秒 + --seconds，預設 60）"
    );
    println!(
        "      --perf-scenario <情境>  效能量測情境：idle（預設）、hidden（全部隱藏）、manager（開著管理中心）、hidden-write（寫入版面後立即全部隱藏）"
    );
    println!("      --render-preview <目錄> 輸出所有已安裝套件與管理中心之離屏 PNG 預覽");
    println!(
        "      --audit-layout [目錄]   稽核顯示器適配與所有小工具版面（給目錄時另輸出各縮放比 PNG）"
    );
    println!(
        "      --render-store-previews <目錄> [100|150]  輸出社群倉庫用的預覽圖（每個樣式 × 尺寸 × 深淺色；由 wgt preview 呼叫）"
    );
    println!("      --audit-strict          搭配 --audit-layout：字級過小與走勢圖抖動也視為失敗");
    println!(
        "      --text-scale <百分比>   搭配 --audit-layout：另外稽核管理中心在此 Windows 文字大小（100–225，預設 150）"
    );
    println!("      --open-manager          啟動後直接開啟管理中心");
    println!(
        "      --install <檔案>        安裝 .dkwidget 單檔小工具套件（在管理中心顯示權限並等待同意）"
    );
    println!(
        "      --quit                  請正在執行的 DeskKit 儲存資料後結束，並等待它結束（最多 5 秒）"
    );
    println!(
        "      --trust-store <檔案>    改用指定的本機 .cwasm 信任紀錄（預設 %LOCALAPPDATA%\\DeskKit\\trusted-packages.sha256）"
    );
    println!("  -h, --help                  顯示此說明");
}

fn wait_for_enter_before_exit() {
    eprintln!();
    eprint!("按 Enter 鍵關閉視窗...");
    let _ = io::stderr().flush();
    let stdin = io::stdin();
    let mut line = String::new();
    let _ = stdin.lock().read_line(&mut line);
}

/// 這次執行是否需要把輸出送回啟動它的終端（自檢、預覽、稽核、壓測、說明與除錯模式）。
const fn wants_terminal_output(opts: &CliOptions) -> bool {
    !is_resident_mode(opts) || opts.show_help || opts.debug || opts.log_file.is_some()
}

/// 啟動失敗時要怎麼告知使用者。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureNotice {
    /// 寫到終端（有終端可看）
    Terminal,
    /// 錯誤對話框（從開始功能表、開機啟動等沒有終端的情況）
    Dialog,
}

/// 常駐模式且沒有可輸出的終端時以對話框告知；其餘情況輸出到終端（腳本也據此判斷結束碼）。
const fn failure_notice(resident: bool, has_terminal: bool) -> FailureNotice {
    if resident && !has_terminal {
        FailureNotice::Dialog
    } else {
        FailureNotice::Terminal
    }
}

/// 找不到任何可載入的小工具套件（安裝不完整）。
#[derive(Debug)]
struct NoPackagesInstalled;

impl std::fmt::Display for NoPackagesInstalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "未發現任何已安裝小工具套件（請先執行 scripts/build-widgets-aot.ps1 或 wgt install <pkg-dir>）",
        )
    }
}

impl std::error::Error for NoPackagesInstalled {}

/// 給一般使用者看的啟動失敗說明（對話框用）。
fn startup_failure_dialog_text(err: &anyhow::Error) -> String {
    let log_dir = logging::default_log_dir();
    if err.downcast_ref::<NoPackagesInstalled>().is_some() {
        format!(
            "找不到任何小工具，DeskKit 無法啟動。\n\n安裝可能不完整，請重新執行 DeskKit 安裝程式。\n\n詳細記錄：{}",
            log_dir.display()
        )
    } else {
        format!(
            "DeskKit 啟動時發生錯誤，已停止執行。\n\n{err:#}\n\n詳細記錄：{}",
            log_dir.display()
        )
    }
}

fn main() -> ExitCode {
    let process_started = Instant::now();
    let args: Vec<String> = env::args().collect();
    let opts = CliOptions::parse(&args);
    // GUI 子系統下從終端執行時接回父主控台；被腳本以管線擷取時輸出照常流向管線
    let has_terminal = wants_terminal_output(&opts) && attach_parent_console();

    if opts.show_help {
        print_usage();
        return ExitCode::SUCCESS;
    }

    // 在日誌與當機診斷之前處理：試跑不可在預設的資料夾留下任何東西
    if let Some(dir) = &opts.migrate_dir {
        return migrate_copy(dir);
    }

    let logging_setup = init_logging(&opts);
    let log_path = logging_setup.debug_log_path.clone();

    // 安裝 P1-07 本機當機診斷與 MiniDumpWriteDump Hook
    let crash_dir = default_crash_dir();
    install_crash_diagnostics_hook(crash_dir.clone());
    // 原生例外（存取違規等）也寫出傾印與當機紀錄，再交給 Windows 錯誤回報（`FP-18`）
    install_unhandled_exception_filter(crash_dir);
    // 延後寫入的佈局與設定（`FP-14`）：發生 panic 時盡力寫出（拿不到鎖就放棄，不在 panic 中阻塞）；
    // 登出／關機時系統匣視窗在回覆 `WM_QUERYENDSESSION` 前同步寫出
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        persist::try_flush_all();
        previous_hook(info);
    }));
    deskkit_desktop::tray::set_end_session_hook(persist::try_flush_all);

    for unknown in &opts.unknown_args {
        tracing::warn!(arg = %unknown, "忽略未識別命令列參數");
    }

    let result = dispatch(&opts, process_started);
    match result {
        Ok(()) => {
            if opts.debug {
                tracing::info!(
                    uptime_ms = process_started.elapsed().as_millis(),
                    "DeskKit 正常結束"
                );
            }
            if opts.pause_on_exit {
                wait_for_enter_before_exit();
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!(error = %format!("{err:#}"), "DeskKit 啟動或執行失敗");
            // 常駐模式平常不碰主控台；失敗時才看看是否有終端可輸出（除錯建置、從終端啟動）
            let can_print = has_terminal || attach_parent_console();
            if failure_notice(is_resident_mode(&opts), can_print) == FailureNotice::Dialog {
                show_error_dialog("DeskKit 無法啟動", &startup_failure_dialog_text(&err));
                return ExitCode::FAILURE;
            }
            eprintln!("\n[DeskKit 錯誤] {err:#}");
            eprintln!(
                "  請確認已建置或安裝至少一個獨立小工具套件（scripts\\build-widgets-aot.ps1 或 wgt install）"
            );
            if let Some(ref path) = log_path {
                eprintln!("  除錯日誌已儲存至: {}", path.display());
            }
            if opts.pause_on_exit || is_standalone_console() {
                wait_for_enter_before_exit();
            }
            ExitCode::FAILURE
        }
    }
}

/// `--migrate-dir`：在設定的複本上試跑整併並印出摘要。
fn migrate_copy(dir: &Path) -> ExitCode {
    let options = package_migration::CopyOptions {
        first_run_order: &LEGACY_STARTER_WIDGET_IDS,
        now: SystemTime::now(),
        utc_offset_minutes: deskkit_connect::local_utc_offset_minutes(),
    };
    match package_migration::run_on_copy(dir, &default_data_dir(), &options) {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("整併失敗，資料夾內原本的設定沒有改變：{err:#}");
            ExitCode::FAILURE
        }
    }
}

/// 是否為常駐桌面模式（只有這個模式需要單一實例；自檢、預覽、稽核與壓測可與常駐實例並行）。
const fn is_resident_mode(opts: &CliOptions) -> bool {
    !opts.dry_run
        && opts.render_preview_dir.is_none()
        && !opts.audit_layout
        && opts.render_glass.is_none()
        && opts.store_previews.is_none()
        && !opts.benchmark
        && !opts.bench_thumbnails
        && !opts.quit
        && opts.apply.staged.is_none()
        && opts.migrate_dir.is_none()
        && !opts.recover_update
        && opts.perf.is_none()
}

/// 第二個實例通知既有實例的等待上限（既有實例可能正在啟動，系統匣視窗稍後才建立）。
const NOTIFY_RUNNING_INSTANCE_TIMEOUT: Duration = Duration::from_secs(5);
/// `--quit` 等待既有實例寫入資料並結束的上限。
const QUIT_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

/// `--quit` 的結果（決策與訊息拆開，便於測試）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuitOutcome {
    /// 沒有正在執行的實例
    NotRunning,
    /// 既有實例已正常結束
    Exited,
    /// 找不到既有實例的控制視窗（無法送出結束要求）
    Unreachable,
    /// 已送出要求，但逾時仍未結束
    TimedOut,
}

/// 依「是否有實例」「是否送出要求」「是否在時限內結束」決定 `--quit` 的結果。
const fn quit_outcome(running: bool, posted: bool, exited: bool) -> QuitOutcome {
    if !running {
        QuitOutcome::NotRunning
    } else if !posted {
        QuitOutcome::Unreachable
    } else if exited {
        QuitOutcome::Exited
    } else {
        QuitOutcome::TimedOut
    }
}

/// `--quit`：請正在執行的實例寫入所有資料後結束，並等待它結束。
///
/// 沒有實例或實例已結束回傳 `Ok`（結束碼 0）；無法通知或逾時回傳錯誤（結束碼 1），
/// 安裝／解除安裝腳本據此才改用強制結束。
fn quit_running_instance() -> Result<()> {
    let running = match claim_single_instance(SINGLE_INSTANCE_MUTEX_NAME) {
        Ok(InstanceClaim::Primary(guard)) => {
            drop(guard);
            false
        }
        Ok(InstanceClaim::AlreadyRunning) | Err(_) => true,
    };
    let posted = running && request_running_instance_quit(NOTIFY_RUNNING_INSTANCE_TIMEOUT);
    let exited = posted && wait_for_instance_exit(SINGLE_INSTANCE_MUTEX_NAME, QUIT_WAIT_TIMEOUT);
    match quit_outcome(running, posted, exited) {
        QuitOutcome::NotRunning => {
            println!("DeskKit 沒有在執行。");
            Ok(())
        }
        QuitOutcome::Exited => {
            println!("DeskKit 已儲存資料並結束。");
            Ok(())
        }
        QuitOutcome::Unreachable => bail!("DeskKit 正在執行，但找不到它的控制視窗，無法要求結束"),
        QuitOutcome::TimedOut => bail!(
            "已要求 DeskKit 結束，但 {} 秒內沒有結束",
            QUIT_WAIT_TIMEOUT.as_secs()
        ),
    }
}

/// `--apply-update`：組出請求並交給更新程式（參數不完整時拒絕，不動任何檔案）。
fn run_apply_update(opts: &CliOptions) -> Result<()> {
    let (Some(staged), Some(install_dir), Some(version)) = (
        opts.apply.staged.clone(),
        opts.apply.install_dir.clone(),
        opts.apply.expect_version.as_deref(),
    ) else {
        bail!("--apply-update 需要 --install-dir 與 --expect-version");
    };
    let expect = deskkit_common::semver::Version::parse(version)
        .with_context(|| format!("無效的版本號：{version}"))?;
    let request = apply_update::ApplyRequest {
        staged,
        install_dir,
        expect,
        exit_when_ready: opts.apply.exit_when_ready,
    };
    apply_update::run(&request, &default_data_dir().join("updates"));
    Ok(())
}

/// `.dkwidget` 安裝要求的收件匣（`%LOCALAPPDATA%\DeskKit\inbox`）。
fn install_inbox_dir() -> PathBuf {
    default_data_dir().join("inbox")
}

/// 一般啟動時遇到正在進行的換版：處理完 `--install` 後回傳 `true`（這次啟動應結束）。
/// 換版正在進行（有換版日誌且更新程式持有鎖；只探測不建立）時由更新程式啟動新版或舊版；要安裝的套件
/// 放進收件匣，下次開啟的 DeskKit 會處理。
fn yields_to_running_swap(opts: &CliOptions) -> bool {
    let updates_dir = default_data_dir().join("updates");
    let swapping =
        |dir: &Path| apply_update::swap_in_progress_at_start(dir, Duration::from_secs(3));
    let install = opts
        .install_file
        .as_deref()
        .map(|file| (install_inbox_dir(), file));
    let handled = yield_to_running_swap(
        &updates_dir,
        swapping,
        install
            .as_ref()
            .map(|(inbox, file)| (inbox.as_path(), *file)),
    );
    if let Some(Err(msg)) = &handled {
        show_error_dialog("無法安裝小工具", msg);
    }
    handled.is_some()
}

/// 一般啟動遇到正在換版時：要安裝的套件 `(收件匣, 檔案)` 先放進收件匣，回傳 `Some`（這次啟動應結束；
/// `Err` 是無法放進收件匣的說明）。沒有在換版時回傳 `None`，照常啟動。
fn yield_to_running_swap(
    updates_dir: &Path,
    swapping: impl FnOnce(&Path) -> bool,
    install: Option<(&Path, &Path)>,
) -> Option<std::result::Result<(), String>> {
    if !swapping(updates_dir) {
        return None;
    }
    let queued = install.map_or(Ok(()), |(inbox, file)| {
        package_file::write_install_request(inbox, file)
    });
    tracing::info!("更新進行中，套件會在下次開啟 DeskKit 時安裝");
    Some(queued)
}

/// 第二個實例：把 `--install` 的檔案交給既有實例；否則請它開啟管理中心。
fn hand_over_to_running_instance(opts: &CliOptions) {
    if let Some(file) = &opts.install_file {
        match package_file::write_install_request(&install_inbox_dir(), file) {
            Ok(()) if notify_running_instance_install(NOTIFY_RUNNING_INSTANCE_TIMEOUT) => {
                tracing::info!("DeskKit 已在執行：已把套件檔交給既有實例");
                return;
            }
            Ok(()) => {}
            Err(msg) => {
                show_error_dialog("無法安裝小工具", &msg);
                return;
            }
        }
    } else if notify_running_instance(NOTIFY_RUNNING_INSTANCE_TIMEOUT) {
        tracing::info!("DeskKit 已在執行：已請既有實例開啟管理中心，本實例結束");
        return;
    }
    tracing::warn!("DeskKit 已在執行，但找不到它的系統匣視窗，無法開啟管理中心");
    show_error_dialog(
        "DeskKit 已在執行",
        "DeskKit 已經在執行中，但目前無法與它通訊（可能仍在啟動或正在結束）。\n請稍候再試，或從系統匣圖示開啟管理中心。",
    );
}

#[allow(clippy::too_many_lines)] // 逐一對應命令列模式，拆開反而難讀
fn dispatch(opts: &CliOptions, process_started: Instant) -> Result<()> {
    if opts.apply.staged.is_some() {
        return run_apply_update(opts);
    }
    if opts.recover_update {
        apply_update::run_recover(
            &default_data_dir().join("updates"),
            opts.apply.install_dir.as_deref(),
        );
        return Ok(());
    }
    if is_resident_mode(opts) && !opts.apply.after_update && yields_to_running_swap(opts) {
        return Ok(());
    }
    if opts.quit {
        return quit_running_instance();
    }
    // R-07：常駐模式只允許一個實例；第二個實例請既有實例開啟管理中心後結束
    let _instance_guard = if is_resident_mode(opts) {
        match claim_single_instance(SINGLE_INSTANCE_MUTEX_NAME) {
            Ok(InstanceClaim::Primary(guard)) => Some(guard),
            Ok(InstanceClaim::AlreadyRunning) => {
                // 開發用指令（或拼錯的旗標）絕不打擾使用者正在執行的 DeskKit
                if let Some(flag) = &opts.tool_flag {
                    bail!(
                        "「{flag}」不是一般啟動的參數，或缺少必要的值；沒有通知正在執行的 DeskKit"
                    );
                }
                hand_over_to_running_instance(opts);
                return Ok(());
            }
            Err(err) => {
                // 無法建立互斥鎖時不阻止啟動（寧可多一個實例，也不讓使用者打不開 DeskKit）
                tracing::warn!(error = %err, "無法建立單一實例互斥鎖，略過單一實例檢查");
                None
            }
        }
    } else {
        None
    };
    // 先確立本機時區，之後載入的每個小工具在 on_init 就能拿到正確的當地時間
    let _ = set_host_utc_offset_minutes(deskkit_connect::local_utc_offset_minutes());
    let _ = deskkit_runtime::set_host_next_utc_change(deskkit_connect::next_utc_offset_change(
        current_unix_ms(),
    ));
    let search_dirs = resolve_package_search_dirs(opts.packages_dir.as_deref());
    let registry = PackageRegistry::discover(&search_dirs);

    if opts.debug {
        let build_flavor = if cfg!(feature = "jit") {
            "WASM AOT + JIT fallback"
        } else {
            "Pure No-JIT AOT Framework"
        };
        tracing::info!(
            build_flavor,
            os_build = query_windows_build_number(),
            discovered_packages = registry.len(),
            "DeskKit 純框架引擎已探索獨立小工具套件"
        );
        for pkg in registry.all() {
            tracing::debug!(
                id = pkg.id(),
                version = %pkg.version(),
                source = ?pkg.source,
                configs = pkg.manifest.config.len(),
                path = %pkg.package_dir.display(),
                "已載入獨立套件中繼資料"
            );
        }
    }

    for rejected in registry.rejected() {
        tracing::warn!(
            id = %rejected.widget_id,
            path = %rejected.package_dir.display(),
            reason = %rejected.reason,
            "略過與此版 DeskKit 不相容的小工具套件"
        );
    }

    if registry.is_empty() {
        return Err(anyhow::Error::new(NoPackagesInstalled));
    }

    if opts.dry_run {
        run_headless_pipeline_check(opts, &registry)?;
        return Ok(());
    }

    if let Some(ref preview_dir) = opts.render_preview_dir {
        run_render_preview(opts, &registry, preview_dir)?;
        return Ok(());
    }

    if let Some(preview) = &opts.store_previews {
        return store_previews::run(opts, &registry, preview);
    }

    if let Some((dir, file)) = &opts.render_glass {
        return glass_preview::run(opts, &registry, dir, file);
    }

    if opts.audit_layout {
        return run_layout_audit(opts, &registry, opts.audit_png_dir.as_deref());
    }

    if opts.benchmark {
        run_live_benchmark(opts, &registry, process_started)?;
        return Ok(());
    }

    if opts.bench_thumbnails {
        return if card_bench::wanted(opts) {
            card_bench::run(opts, &registry)
        } else if manager_bench::wanted(opts) {
            manager_bench::run(opts, &registry)
        } else {
            thumb_bench::run(opts, &registry)
        };
    }

    run_live_desktop_host(opts, process_started)
}

/// 載入單一獨立小工具套件進 WASM AOT 沙盒並套用該小工具專屬設定檔。
///
/// 元件快取以 `(widget-id, .cwasm 內容雜湊)` 為鍵、信任比對含 `manifest.toml` 雜湊（見
/// [`WasmComponentHost::instantiate_precompiled_cached`]），同版本重新安裝的新內容不會沿用舊程式碼。
fn load_package_sandbox(
    wasm_host: &WasmComponentHost,
    pkg: &InstalledWidgetPackage,
    instance_key: &str,
    configs_dir: &Path,
) -> Result<(SandboxedComponentWidget, BTreeMap<String, String>)> {
    load_package_sandbox_as(wasm_host, pkg, instance_key, configs_dir, false)
}

/// 載入預覽用（小工具庫縮圖）的暫時性沙盒：與桌面共用引擎與元件快取，但 KV 只在記憶體、
/// 未命中的元件不放進共用快取（`FP-15`，見 [`WasmComponentHost::instantiate_precompiled_ephemeral`]）。
fn load_preview_sandbox(
    wasm_host: &WasmComponentHost,
    pkg: &InstalledWidgetPackage,
    configs_dir: &Path,
) -> Result<(SandboxedComponentWidget, BTreeMap<String, String>)> {
    load_package_sandbox_as(wasm_host, pkg, pkg.id(), configs_dir, true)
}

fn load_package_sandbox_as(
    wasm_host: &WasmComponentHost,
    pkg: &InstalledWidgetPackage,
    instance_key: &str,
    configs_dir: &Path,
    preview: bool,
) -> Result<(SandboxedComponentWidget, BTreeMap<String, String>)> {
    // 探索時已略過不相容套件；這裡再檢查一次，避免任何其他路徑載入不相容的套件
    pkg.manifest
        .check_host_compatibility()
        .with_context(|| format!("無法載入獨立小工具套件 {}", pkg.id()))?;
    // 使用者安裝目錄內的套件不得使用官方保留的 `com.deskkit.` ID（探索時已排除，這裡再擋一次）
    pkg.check_source_allowed()
        .with_context(|| format!("無法載入獨立小工具套件 {}", pkg.id()))?;
    let loaded = load_widget_config_state_dpapi(configs_dir, &pkg.manifest, instance_key);
    match loaded.outcome {
        deskkit_common::widget_config::ConfigLoadOutcome::RestoredFromBackup => tracing::warn!(
            widget_id = pkg.id(),
            "小工具設定檔損毀或被截斷，已由備份還原（損毀檔另存為 .corrupt-*）"
        ),
        deskkit_common::widget_config::ConfigLoadOutcome::ResetAfterCorruption => tracing::warn!(
            widget_id = pkg.id(),
            "小工具設定檔損毀且沒有可用的備份，已改用預設值（損毀檔另存為 .corrupt-*）"
        ),
        _ => {}
    }
    let mut config_values = loaded.values;
    if !preview {
        accounts::apply_linked_state(&mut config_values, &pkg.manifest, configs_dir);
        // 改尺寸或重新安裝後重建：先顯示最近取得的報價，不必等下一次更新成功
        deskkit_connect::restore_quotes(pkg.id(), instance_key, &mut config_values);
    }
    let init_kv = serialize_config_kv(&config_values);
    let manifest = pkg.manifest.clone();
    let cwasm_path = pkg.cwasm_path.clone();
    let read_cwasm = move || {
        fs::read(&cwasm_path)
            .map_err(|e| RuntimeError::WasmEngine(format!("read {}: {e}", cwasm_path.display())))
    };
    let instantiated = if preview {
        wasm_host.instantiate_precompiled_ephemeral(manifest, &pkg.manifest_sha256, read_cwasm)
    } else {
        wasm_host.instantiate_precompiled_instance(
            manifest,
            &pkg.manifest_sha256,
            instance_key,
            read_cwasm,
        )
    };
    let mut sandbox = instantiated.with_context(|| {
        format!(
            "無法載入獨立小工具套件 {} v{} ({})",
            pkg.id(),
            pkg.version(),
            pkg.cwasm_path.display()
        )
    })?;
    sandbox
        .on_init(&init_kv)
        .with_context(|| format!("小工具 {} on_init 失敗", pkg.id()))?;
    Ok((sandbox, config_values))
}

/// 桌面上應顯示的一個小工具實例：套件、尺寸與實例鍵（`FP-30`）。
type ActiveSpec = (InstalledWidgetPackage, WidgetSize, String);

/// 決定目前應顯示在桌面上的小工具實例與尺寸清單。
///
/// `enabled_widgets` 是明確清單：空清單就是「一個都不顯示」。清單中已不存在的套件
/// （已移除或尚未安裝）直接略過。同一套件可出現多次（實例鍵 `套件 ID#n`，`FP-30`）。
/// Smart Stack 只載入最上面的成員（`FP-31`）；同時整理堆疊：移除已停用的成員、尺寸與其他成員
/// 不同的成員回到桌面上單獨顯示。
fn resolve_active_packages(
    registry: &PackageRegistry,
    persisted: &mut PersistedLayout,
) -> Vec<ActiveSpec> {
    if !persisted.smart_stacks.is_empty() {
        let all = resolve_enabled_instances(registry, persisted, false);
        let size_of = |k: &str| {
            all.iter()
                .find(|(_, _, key)| key == k)
                .map(|(_, size, _)| *size)
        };
        // 以標準化的實例鍵比對（舊版 stem 形式的啟用鍵不會讓堆疊被誤解散）；
        // 套件暫時找不到的原始鍵也保留
        let mut enabled: Vec<String> = all.iter().map(|(_, _, key)| key.clone()).collect();
        enabled.extend(persisted.enabled_widgets.iter().cloned());
        let _ = smart_stack::sanitize(&mut persisted.smart_stacks, &enabled, &size_of);
    }
    let mut specs = resolve_enabled_instances(registry, persisted, true);
    let hidden = smart_stack::hidden_members(&persisted.smart_stacks, &|k: &str| {
        specs.iter().any(|(_, _, key)| key == k)
    });
    specs.retain(|(_, _, key)| !hidden.contains(key));
    specs
}

/// 使用者啟用清單對應的實例（`skip_safe_mode_paused` 為 `false` 時連安全模式暫停的也列出，
/// 供管理中心顯示「已暫停」並在即時更新時保留它們的啟用狀態）。
fn resolve_enabled_instances(
    registry: &PackageRegistry,
    persisted: &PersistedLayout,
    skip_safe_mode_paused: bool,
) -> Vec<ActiveSpec> {
    let mut out: Vec<ActiveSpec> = Vec::new();
    for entry_key in &persisted.enabled_widgets {
        let (matched, key) = if let Some(key) = deskkit_common::InstanceKey::parse(entry_key) {
            (registry.get(key.package()), key.to_string())
        } else {
            // 相容舊版以 stem 紀錄的佈局檔（`widget_system_usage`）：只對第一個實例做模糊比對
            let norm = entry_key.replace('_', "-");
            let pkg = registry
                .all()
                .into_iter()
                .find(|p| p.id().ends_with(norm.trim_start_matches("widget-")));
            let key = pkg.map(|p| p.id().to_string()).unwrap_or_default();
            (pkg, key)
        };
        let Some(pkg) = matched else {
            continue;
        };
        // 安全模式：暫停載入使用者安裝的第三方小工具（`FP-18`）
        if skip_safe_mode_paused
            && pkg.source == PackageSource::UserInstalled
            && store_desk::loading_blocked(pkg.id())
        {
            continue;
        }
        if out.iter().any(|(_, _, existing)| *existing == key) {
            continue;
        }
        let size = persisted
            .widget_sizes
            .get(&key)
            .copied()
            .filter(|s| pkg.manifest.widget.sizes.contains(s))
            .unwrap_or(pkg.manifest.widget.default_size);
        out.push((pkg.clone(), size, key));
    }
    out
}

/// 依活躍套件清單動態計算所有需訂閱之遙測頻道並啟動背景工作執行緒。
/// 桌面上所有小工具以目前模式與尺寸會顯示的遙測頻道（去重）。
fn telemetry_channels_for(widgets: &[ActiveWidget]) -> Vec<TelemetryChannel> {
    let mut active_channels: Vec<TelemetryChannel> = Vec::new();
    for w in widgets {
        for perm in w.pkg.manifest.shown_telemetry(&w.config_values, w.size) {
            if let Some(ch) = TelemetryChannel::from_permission_name(perm) {
                if !active_channels.contains(&ch) {
                    active_channels.push(ch);
                }
            }
        }
    }
    active_channels
}

/// 啟動整個工作階段共用的背景遙測執行緒（之後只以 [`sync_telemetry_worker`] 就地調整）。
fn spawn_telemetry_worker_for_widgets(
    widgets: &[ActiveWidget],
    rate: UpdateRate,
    wireless: WirelessPolicy,
) -> TelemetryWorker {
    let worker = TelemetryWorker::spawn(TelemetryWorkerConfig {
        rate,
        channels: telemetry_channels_for(widgets),
        // 以執行緒訊息喚醒主迴圈：不依賴任何小工具視窗存活（避讓、重排時視窗可能被重建）
        notify_ui_thread: !widgets.is_empty(),
        wireless,
    });
    // 之後改變時由系統匣視窗收到的通知告知，不靠桌面上有沒有電量卡片
    host_lifecycle::follow_battery_saver(&worker, deskkit_desktop::is_battery_saver_on());
    worker
}

/// 小工具增刪後就地調整遙測頻道與通知視窗（`FP-14`：不重建執行緒、不 `join`、不推空快照）。
/// 展示架看得見的預覽額外需要的頻道一併訂閱（[`live_thumbs::preview_channels`]）。
fn sync_telemetry_worker(worker: &TelemetryWorker, widgets: &[ActiveWidget]) {
    worker.set_notify_ui_thread(!widgets.is_empty());
    let mut channels = telemetry_channels_for(widgets);
    for channel in live_thumbs::preview_channels() {
        if !channels.contains(&channel) {
            channels.push(channel);
        }
    }
    worker.set_channels(channels);
}

/// DeskKit 資料根目錄（`%LOCALAPPDATA%\\DeskKit`，與 `layout.json` 同層）。
fn default_data_dir() -> PathBuf {
    default_layout_path()
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// 當機紀錄與傾印檔資料夾。
fn default_crash_dir() -> PathBuf {
    default_data_dir().join("crashes")
}

/// Windows 自動重新啟動時的命令列：沿用這次的參數（套件資料夾、信任清單、主題、日誌…），
/// 去掉一次性的動作參數，再加上 [`crash_recovery::RESTARTED_ARG`]。依 Windows 命令列規則加上引號。
fn restart_command_line(args: &[String]) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(args.len() + 1);
    let mut skip_value = false;
    for arg in args {
        if std::mem::take(&mut skip_value) {
            continue;
        }
        match arg.as_str() {
            // 一次性的旗標：更新程式啟動新版時的 `--after-update`／`--exit-when-ready` 也不能帶到重新啟動
            // （否則當機重啟的 DeskKit 會略過換版檢查，或就緒後立刻結束）
            "--open-manager"
            | "--quit"
            | crash_recovery::RESTARTED_ARG
            | apply_update::AFTER_UPDATE_ARG
            | apply_update::EXIT_WHEN_READY_ARG => {}
            // 一次性的安裝要求（`FP-33`）連同檔案路徑一起去掉
            "--install" => skip_value = true,
            _ => parts.push(quote_windows_arg(arg)),
        }
    }
    parts.push(crash_recovery::RESTARTED_ARG.to_string());
    parts.join(" ")
}

/// 依 `CommandLineToArgvW` 規則為一個參數加上引號（不含空白與引號時原樣保留）。
fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(ch);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// 全螢幕暫停中，或有螢幕被全螢幕程式覆蓋時，檢查是否已離開的間隔（`FP-11`；進入全螢幕由前景視窗
/// 變更事件喚醒，離開則可能不伴隨任何事件）。
const FULLSCREEN_POLL: Duration = Duration::from_secs(2);
/// 系統匣存在但圖示尚未註冊成功（開機時 Explorer 尚未就緒）時的重試間隔。
const TRAY_ICON_RETRY: Duration = Duration::from_secs(1);

/// 安全模式下暫停載入的第三方小工具在管理中心的說明。
const NOTE_SAFE_MODE: &str = "安全模式：暫停載入";

/// 是否為使用者另外安裝的第三方小工具（安全模式只暫停、只逐一允許這一類）。
fn is_user_installed(registry: &PackageRegistry, widget_id: &str) -> bool {
    registry
        .get(widget_id)
        .is_some_and(|pkg| pkg.source == PackageSource::UserInstalled)
}

/// 安全模式下被略過的已啟用第三方小工具（顯示於管理中心）。
fn safe_mode_skipped_ids<'a>(
    registry: &'a PackageRegistry,
    persisted: &'a PersistedLayout,
) -> impl Iterator<Item = &'a str> + 'a {
    let active = crash_recovery::safe_mode_active();
    persisted
        .enabled_widgets
        .iter()
        .filter(move |_| active)
        .filter(move |key| {
            registry
                .get(deskkit_common::package_of(key))
                .is_some_and(|pkg| {
                    pkg.source == PackageSource::UserInstalled
                        && crash_recovery::safe_mode_blocks(pkg.id())
                })
        })
        .map(String::as_str)
}

/// 「介面就緒後完成換版」的排程（`FP-24`）：就緒約 4 秒後在背景執行緒做一次（鎖、刪除快照與登錄都不在
/// 介面執行緒），更新程式或復原持有鎖時每 4 秒再試，最多 5 次。
struct SwapFinish {
    at: Instant,
    attempts: u32,
    worker: Option<std::thread::JoinHandle<bool>>,
}

impl SwapFinish {
    const DELAY: Duration = Duration::from_secs(4);
    const MAX_ATTEMPTS: u32 = 5;
    /// 背景執行緒進行中時多久看一次結果。
    const POLL: Duration = Duration::from_millis(250);

    fn new(now: Instant) -> Self {
        Self {
            at: now + Self::DELAY,
            attempts: 0,
            worker: None,
        }
    }

    fn due(&self, now: Instant) -> bool {
        now >= self.at
    }

    /// 主迴圈最多再等多久（毫秒）就要回來處理。
    fn wait_ms(&self, now: Instant) -> u32 {
        let wait = if self.worker.is_some() {
            Self::POLL
        } else {
            self.at.saturating_duration_since(now)
        };
        u32::try_from(wait.as_millis()).unwrap_or(u32::MAX)
    }

    /// 記下一次嘗試；回傳是否還要再試。
    fn retry_after(&mut self, busy: bool, now: Instant) -> bool {
        self.attempts += 1;
        if busy && self.attempts < Self::MAX_ATTEMPTS {
            self.at = now + Self::DELAY;
            true
        } else {
            false
        }
    }

    /// 主迴圈每次醒來呼叫：到期時在背景開始一次，背景做完時決定是否再試。回傳是否還要繼續排程。
    fn poll(
        &mut self,
        now: Instant,
        start: impl FnOnce() -> std::thread::JoinHandle<bool>,
    ) -> bool {
        match self.worker.take() {
            Some(worker) if worker.is_finished() => {
                let busy = worker.join().unwrap_or(false);
                self.retry_after(busy, now)
            }
            Some(worker) => {
                self.worker = Some(worker);
                true
            }
            None => {
                if self.due(now) {
                    self.worker = Some(start());
                }
                true
            }
        }
    }
}

/// 實機桌面宿主主迴圈（純 API 框架 + 動態獨立套件熱重載 + macOS 毛玻璃管理中心）。
#[allow(clippy::too_many_lines)]
fn run_live_desktop_host(opts: &CliOptions, process_started: Instant) -> Result<()> {
    enable_per_monitor_dpi_v2();

    // 中斷的更新（`FP-24`）：還原資料快照必須在讀取版面與設定之前。平常沒有換版日誌，只是一次檔案查詢；
    // 由更新程式啟動的新版（`--after-update`）不碰，交給持有鎖的更新程式
    let recovers_updates =
        !opts.apply.after_update && opts.duration_secs.is_none() && !opts.benchmark;
    let finish_swap_when_ready = recovers_updates
        && updater::recover_before_load(
            &default_data_dir().join("updates"),
            updater::current_install_dir().as_deref(),
        ) == apply_update::StartRecovery::FinishWhenReady;

    // 意外結束偵測與安全模式（`FP-18`）：只在一般常駐執行時啟用（限時量測不留下工作階段標記）
    let tracks_session = opts.duration_secs.is_none() && !opts.benchmark;
    let mut pending_recovery_notification = if tracks_session {
        let note = crash_recovery::begin(&default_data_dir(), &default_crash_dir(), opts.restarted);
        // 執行超過 60 秒後的當機或無回應：Windows 以 `--restarted` 自動重新啟動 DeskKit
        // （不因更新或重開機啟動）；下次啟動據此確認上一次確實當機
        let restart_args: Vec<String> = std::env::args().skip(1).collect();
        if !register_application_restart(&restart_command_line(&restart_args)) {
            tracing::warn!("無法向 Windows 註冊當機後自動重新啟動");
        }
        note.map(|(title, body)| (title.to_string(), body.to_string()))
    } else {
        None
    };

    let shell = match locate_desktop_shell() {
        Ok(handles) => Some(handles),
        Err(err) => {
            tracing::warn!(error = %err, "找不到桌面宿主視窗，將以無桌面 Owner 模式建立小工具視窗");
            None
        }
    };

    let mut monitors = usable_monitors();
    let primary_area = monitors
        .first()
        .map_or_else(primary_monitor_work_area, |m| m.work_area);
    let mut monitor_fp = compute_topology_fingerprint(&monitors);
    // 桌布鋪滿整個螢幕（含工作列區域），自模糊快取須以完整螢幕範圍對位才不會垂直偏移
    let wallpaper_area = monitors.first().map_or(primary_area, |m| m.bounds);

    let layout_path = default_layout_path();
    let configs_dir = default_widget_configs_dir();
    // 舊版明文機密（含已解除安裝套件與舊損毀另存檔）一次清掃為加密／遮蔽（`FP-26`）
    deskkit_common::sweep_plaintext_secrets(&configs_dir, &WindowsDpapiCipher);
    let user_packages_dir = default_user_packages_dir();
    let (mut persisted, layout_loaded) = load_layout_checked(&layout_path);
    // 上次在「復原」期間結束（或異常終止）時尚未刪除的套件：現在完成刪除並清除其本機資料
    let removal_paths = RemovalPaths {
        user_packages_dir: user_packages_dir.clone(),
        configs_dir: configs_dir.clone(),
        data_root: default_widget_data_root(),
        trust_path: local_trust_path(opts),
    };
    let leftover = removal::finalize_leftover_removals(&removal_paths);
    let mut removals = RemovalQueue::default();
    // 使用者移除的內建小工具不出現在註冊表中（可於管理中心還原）
    let search_dirs = resolve_package_search_dirs(opts.packages_dir.as_deref());
    forget_finalized_ids(
        leftover.iter().map(String::as_str),
        &search_dirs,
        &mut persisted,
        &layout_path,
    );
    // 舊的單一用途套件整併為新套件，再清除上次移除的額外實例（`FP-30`，復原時限已過）
    let data_dir = default_data_dir();
    let (mut scenes, migration_notice) = settle_instances(
        &StartupInstances {
            search_dirs: &search_dirs,
            data_dir: &data_dir,
            layout_path: &layout_path,
            removal_paths: &removal_paths,
            layout_loaded,
            migrate: tracks_session,
        },
        &mut persisted,
    );
    // 上次在「復原」時限內結束、當機或更新：接著刪除已解除安裝的官方小工具的資料
    for id in own_data::resume(&data_dir, &|id| is_removed(&persisted, id)) {
        save_status::record_message(own_data::failure_text(&bundled_name(&search_dirs, &id)));
    }
    // 小工具沒有顯示的原因比上次意外結束更要緊：兩者都有時先說這個
    pending_recovery_notification = migration_notice.or(pending_recovery_notification);
    let mut registry = persisted.discover_packages(&search_dirs);
    // 舊版以 stem 記錄的啟用清單一次換成套件 ID（右鍵移除、再放一個等都以實例鍵比對）
    if normalize_legacy_enabled_keys(&registry, &mut persisted) {
        if let Err(err) = persist::save_layout_debounced(&layout_path, &persisted) {
            tracing::warn!(error = %err, "更新佈局失敗");
        }
    }
    let mut active_theme = effective_theme(opts, &persisted);
    let mut locked = persisted.locked;
    let mut hidden_all = false;
    let mut peeking = false;
    let mut sonoma_fade = persisted.sonoma_fade;
    // 系統偏好（強調色、動畫效果、文字大小；`FP-23`）：啟動讀一次，之後只在系統通知時重讀
    deskkit_desktop::refresh_system_prefs();
    deskkit_common::system_prefs::set_accent_follows_system(persisted.accent_follows_system);
    // 沒有人看得到桌面的原因（鎖定、睡眠、螢幕關閉、工作階段中斷）
    let mut away = host_lifecycle::Away::default();
    let mut cache_release = host_lifecycle::CacheRelease::default();
    let mut startup_trim = host_lifecycle::StartupTrim::new(Instant::now());
    let mut drop_preview = DropPreviewWindow::try_create();

    // 系統匣建立失敗（例如開機時 Explorer 尚未就緒）不結束程式：主迴圈依退避定期重試，
    // 期間啟動時開啟管理中心照常處理
    let mut tray_retry = RetryBackoff::new(TRAY_RETRY_BASE, TRAY_RETRY_MAX);
    // 系統匣「情境」子選單已同步到的情境版本（系統匣重建後重新同步）
    let mut tray_scene_rev = 0_u64;
    let mut tray = match SystemTrayHost::create(locked, active_theme) {
        Ok(host) => Some(host),
        Err(err) => {
            let wait = tray_retry.record_failure(Instant::now());
            tracing::warn!(error = %err, retry_in_ms = wait.as_millis(), "無法建立系統匣，稍後重試");
            None
        }
    };
    if let Some(ref mut tray_host) = tray {
        tray_host.set_theme_follows_system(theme_follows_system(opts, &persisted));
        if let Some((title, body)) = pending_recovery_notification.take() {
            let _ = tray_host.show_notification(&title, &body);
        }
    }
    // GPU 裝置遺失後重建失敗時不結束主迴圈：依退避重試
    let mut gpu_lost: Option<String> = None;
    let mut gpu_retry = gpu_recovery::Recovery::default();
    // 管理中心因為裝置遺失而關閉：重建後再打開
    let mut manager_reopen = gpu_recovery::ManagerReopen::default();

    let mut gpu = SharedGpuDevice::new()?;
    let mut backdrop_sync = backdrop_sync::BackdropSync::new();
    let mut wallpaper = backdrop_sync.build(opts, &gpu, wallpaper_area, None);

    let wasm_host = new_wasm_host(opts, Some(default_widget_data_root()))?;
    // 小工具通知（`FP-34`）：宿主保存的排程與送出；只有桌面上的宿主會送出通知
    let mut notifier = notifications::Notifier::start(&wasm_host, &layout_path, current_unix_ms());
    let mut low_battery = low_battery::LowBattery::default();
    let mut used_days = removal::UsedDays::default();
    let is_first_run = !persisted.onboarding_completed;
    if is_first_run && persisted.enabled_widgets.is_empty() {
        // 首次啟動只擺上起始組合；其餘套件由使用者在管理中心自行啟用
        persisted.enabled_widgets = place_starter_widgets(&registry, &mut persisted, &configs_dir);
    }
    // 社群小工具：載入任何小工具之前先知道哪些已被倉庫停用。倉庫沒有設定時沒有作用
    let mut store = store_desk::StoreDesk::new(
        &default_data_dir(),
        deskkit_common::store_index::shipped_store(),
        Arc::new(deskkit_connect::store::GitHubStoreSource),
    );
    let _ = store.sync_blocked(&registry, &cached_file_sha256);
    let mut active_specs = resolve_active_packages(&registry, &mut persisted);
    let saved_placements = persisted
        .monitor_layouts
        .get(&monitor_fp)
        .map(Vec::as_slice);

    // 桌面圖示位置改由背景執行緒查詢（`FP-13`）。每個小工具都有儲存的位置時不等待（首幀不受
    // Explorer 忙碌影響；結果送達後若有重疊再避讓）；首次執行或有新小工具要找空位時才最多等待一次
    let icon_watcher = DesktopIconWatcher::spawn();
    let needs_icons_for_placement = saved_placements.is_none_or(|saved| {
        active_specs
            .iter()
            .any(|(_, _, key)| !saved.iter().any(|p| p.stem == *key))
    });
    let mut desktop_icons = if needs_icons_for_placement {
        icon_watcher.refresh_blocking(STARTUP_ICON_QUERY_TIMEOUT).0
    } else {
        icon_watcher.request_refresh();
        Vec::new()
    };
    // 圖示在拖移或滑移期間改變：等卡片停下後再避讓
    let mut icons_pending_dodge = false;
    let mut icon_watcher_paused = false;

    let mut desktop_owner = shell.map(|s| s.def_view_host);
    if let (Some(owner), Some(preview)) = (desktop_owner, drop_preview.as_ref()) {
        preview.attach_desktop_owner(owner);
    }
    // 虛擬桌面（`SC-08`）：前景切換後確認小工具仍掛在桌面宿主上（UI 執行緒安裝與釋放）
    let mut vd_guard = virtual_desktops::VirtualDesktopGuard::install();
    let mut widgets: Vec<ActiveWidget> = Vec::with_capacity(active_specs.len());
    // 已啟用卻未顯示的小工具與原因（桌面已無空位、載入失敗），顯示於管理中心
    let mut widget_notes = spawn_missing_widgets(
        SpawnContext {
            gpu: &gpu,
            wasm_host: &wasm_host,
            desktop_owner,
            opts,
            configs_dir: &configs_dir,
        },
        &mut widgets,
        &active_specs,
        &monitors,
        &desktop_icons,
        saved_placements,
        &persisted.dormant_placements,
        true,
    );
    for w in &mut widgets {
        w.window.set_locked(locked);
        w.tone = persisted.effective_tone_for(w.id());
        w.font_family = persisted.effective_font_for(w.id()).map(str::to_string);
    }
    sync_all_widget_exclusions(&mut widgets, &desktop_icons);
    let mut last_unplaced_retry = Instant::now();
    let mut unplaced = unplaced::Unplaced::default();
    // 換堆疊成員後延後寫入版面檔的時間（結束時一定寫入）
    let mut stack_save_due: Option<Instant> = None;
    // 移出、解散、復原與管理中心的堆疊變更：等桌面靜止後依序執行（`FP-78`）
    let mut stack_ops = StackOps::default();
    // 堆疊操作後卡片旁的「已疊成堆疊 · 復原」提示（`FP-69`）
    let mut stack_toast = StackToast::new(desktop_owner);
    // 匯入「取代目前的桌面」或其復原改了全域外觀：重新套用主題與淡化設定
    let mut scenes_appearance = false;

    // 卡片載入後就在背景開始讀取：第一次讀取較久，和首幀繪製同時進行，卡片才能早一點有數字
    let mut worker = spawn_telemetry_worker_for_widgets(
        &widgets,
        persisted.update_rate,
        shared_settings::policy(&persisted),
    );

    let fonts_root = fonts_root_for(&configs_dir);
    // 清理上次管理中心關閉或異常終止前尚未清理的暫存移除字型檔（B5）
    deskkit_common::purge_staged_removed_fonts(&fonts_root);
    let mut paint_resources = PaintResourceCache::new(&gpu);
    let mut desktop_fonts_loaded: Option<Vec<PathBuf>> = None;
    sync_desktop_fonts(
        &fonts_root,
        &persisted,
        &mut paint_resources,
        &mut desktop_fonts_loaded,
        &mut widgets,
    );
    let now_ms = current_unix_ms();
    let mut dummy_w = Vec::new();
    let mut dummy_d = Vec::new();
    for w in &mut widgets {
        if w.uses_wakeup_timer() {
            let _ = w.sandbox.on_wakeup(now_ms);
        }
        w.dirty = true;
    }
    let _ = render_dirty_widgets(
        &gpu,
        &mut paint_resources,
        &mut widgets,
        wallpaper.as_ref(),
        active_theme,
        now_ms,
        &mut dummy_w,
        &mut dummy_d,
    )?;
    for w in &widgets {
        w.window.show_no_activate();
    }

    if is_first_run {
        persisted.onboarding_completed = true;
        // 首次啟動：打開管理中心並顯示簡短歡迎說明（使用者按「知道了」後不再出現）
        persisted.welcome_pending = true;
        persist_widget_positions(
            &layout_path,
            &mut persisted,
            &monitor_fp,
            &widgets,
            &monitors,
        );
        tracing::info!(
            "首次啟動引導完成：已自動建立初始佈局，可拖移卡片調整位置或點擊系統匣開啟管理中心"
        );
    }

    let cold_start_ms = process_started.elapsed().as_secs_f64() * 1000.0;
    let (weather_tx, weather_rx) = mpsc::channel::<LiveUpdate>();
    // 主迴圈閒置時可能無限期等待（`FP-11`）：背景同步結果經轉送執行緒送達時一併喚醒 UI 執行緒
    register_ui_thread();
    let weather_rx = spawn_waking_relay(weather_rx);
    // 使用者開啟了「用 Claude Code 的狀態列更新用量」時，有新的數字就送給卡片
    if let Some(data_dir) = configs_dir.parent() {
        deskkit_connect::accounts::start_status_line(data_dir, &weather_tx);
    }
    // 前景變更時喚醒主迴圈（Sonoma 淡化、全螢幕偵測不再靠每秒輪詢；`FP-13`）
    let _foreground_hook = deskkit_desktop::ForegroundWakeHook::install();
    let mut window_rest = window_rest::WindowRest::new(persisted.rest_behind_windows);
    let mut last_telemetry_ts: u64 = 0;
    // 只在這次啟動會自動開啟管理中心（顯示歡迎說明）時保留；關閉歡迎說明或管理中心即放行
    if persisted.welcome_pending
        && (opts.open_manager || (is_first_run && opts.duration_secs.is_none() && !opts.benchmark))
    {
        first_run_network::hold();
    }

    // 啟動時立即執行首幀 wakeup 產生之非同步天氣同步等宿主動作
    for w in &mut widgets {
        let init_actions = w.sandbox.take_host_actions();
        if !init_actions.is_empty() {
            let _ = dispatch_host_actions(w, &init_actions, &configs_dir, Some(&weather_tx));
        }
    }

    tracing::info!(
        cold_start_ms,
        os_build = shell.map_or_else(query_windows_build_number, |s| s.os_build),
        monitors = monitors.len(),
        packages = registry.len(),
        active_widgets = widgets.len(),
        not_shown = widget_notes.len(),
        theme = ?active_theme,
        "DeskKit framework active with independent WASM AOT widget packages"
    );

    // `--perf-report`：暖機後量測，結束時間由記錄器決定（`FP-10`）
    if let Some(p) = &opts.perf {
        if p.scenario == perf_report::PerfScenario::HiddenAfterWrite
            && !perf_report::write_scenario_allowed(&layout_path, &std::env::temp_dir())
        {
            bail!(
                "--perf-scenario hidden-write 會改寫版面檔，只能在暫存資料夾的資料上執行（請用 scripts/perf-baseline.ps1）"
            );
        }
    }
    let mut perf = opts
        .perf
        .clone()
        .map(|p| perf_report::PerfRecorder::new(p, Instant::now()));
    let mut perf_hide_pending = false;
    // 「結束時安裝」的新版：寫入就緒標記後立即正常結束
    let deadline = if opts.apply.exit_when_ready {
        Some(Instant::now())
    } else {
        perf.as_ref()
            .map(perf_report::PerfRecorder::end)
            .or_else(|| {
                opts.duration_secs
                    .map(|s| Instant::now() + Duration::from_secs(s))
            })
    };
    let mut last_suspended = false;
    let mut global_pause = query_desktop_pause_state();
    let mut spin_guard = wake_plan::SpinGuard::default();
    // 首次啟動自動開啟管理中心（自動化量測與限時執行除外，避免互動視窗擋住流程）
    let mut open_manager_on_start =
        opts.open_manager || (is_first_run && opts.duration_secs.is_none() && !opts.benchmark);
    // 小工具的右鍵選單（在自己的執行緒上顯示；管理中心開啟前後是同一個）
    let mut widget_menu = widget_menu_host::WidgetMenuHost::default();
    // 右鍵選單「設定此小工具」要直接開啟的設定頁
    let mut manager_focus: Option<String> = None;
    // 等待使用者確認的安裝（同意面板開啟中）
    let mut pending_install: Option<(InstallJob, String)> = None;
    // `.dkwidget` 在背景解開（`FP-33`）：解開後由 `PollInstallRequest` 再交給管理中心審閱同一個檔案
    let mut stage_job: Option<(
        PathBuf,
        BackgroundTask<Result<package_file::StagedPackage, String>>,
    )> = None;
    let mut staged_ready: Option<(PathBuf, package_file::StagedPackage)> = None;
    let mut review_ready: Option<PathBuf> = None;
    // 系統匣「檢查更新…」或點擊更新通知：開啟管理中心時捲到「軟體更新」
    let mut show_updates_pending = false;
    // 背景工作（安裝套件、匯出診斷包）；管理中心開啟時由它查詢，關閉後由主迴圈收尾
    let mut host_task: Option<HostTask> = None;
    // 應用程式內更新（`FP-24`）：限時執行與壓測不自動檢查
    let mut updates = updater::UpdateService::new(
        &default_data_dir(),
        deskkit_common::host_version(),
        Arc::new(deskkit_connect::updates::GitHubReleaseSource::default()),
        updater::current_install_dir(),
        tracks_session,
    );
    // 上次更新沒有完成並已還原：通知一次（管理中心的更新列另有說明）
    if let (Some((title, body)), Some(tray_host)) = (updates.startup_notice(), tray.as_mut()) {
        let _ = tray_host.show_update_notification(&title, &body);
    }
    // `.dkwidget` 安裝要求（`FP-33`）：本實例以 `--install` 啟動，或上一個實例還沒處理的請求
    let install_inbox = install_inbox_dir();
    if let Some(file) = &opts.install_file {
        if let Err(msg) = package_file::write_install_request(&install_inbox, file) {
            show_error_dialog("無法安裝小工具", &msg);
        }
    }
    let mut install_inbox_pending = package_file::has_install_request(&install_inbox);
    if install_inbox_pending && opts.duration_secs.is_none() && !opts.benchmark {
        open_manager_on_start = true;
    }
    let os_build = shell.map_or_else(query_windows_build_number, |s| s.os_build);
    // 更新後的新版已進入主迴圈：通知更新程式（只在換版日誌存在時寫入，`FP-24`）
    apply_update::mark_ready(
        &default_data_dir().join("updates"),
        &deskkit_common::host_version(),
    );
    // 主程式就是中斷換版的新版（使用者自己開啟），或由更新程式啟動的新版（更新程式在途中被結束時由這裡
    // 完成）：介面就緒約 4 秒後才完成換版；更新程式或復原正持有鎖時稍後再試（最多幾次，之後交給下次
    // 登入的 `--recover`）。沒有日誌時什麼都不做
    let mut swap_finish = (finish_swap_when_ready
        || (opts.apply.after_update && !opts.apply.exit_when_ready))
        .then(|| SwapFinish::new(Instant::now()));
    // 卡片與系統匣開啟的文字輸入框（在自己的執行緒上顯示；管理中心開啟前後是同一個）
    let mut card_dialogs = card_dialogs::CardDialogs::default();
    // 系統匣指令會用到的狀態：主迴圈與管理中心開啟時的 `DesktopTick` 相同
    macro_rules! desk_targets {
        ($held:expr) => {
            tray_commands::DeskTargets {
                desk: BackdropTargets {
                    opts,
                    gpu: &gpu,
                    sync: &mut backdrop_sync,
                    wallpaper: &mut wallpaper,
                    widgets: &mut widgets,
                    widget_notes: &mut widget_notes,
                    active_specs: &active_specs,
                    monitors: &mut monitors,
                    monitor_fp: &mut monitor_fp,
                    icon_watcher: &icon_watcher,
                    desktop_icons: &mut desktop_icons,
                    persisted: &mut persisted,
                    layout_path: &layout_path,
                    last_unplaced_retry: &mut last_unplaced_retry,
                },
                flags: tray_commands::DeskFlags {
                    hidden_all: &mut hidden_all,
                    peeking: &mut peeking,
                    locked: &mut locked,
                    theme: &mut active_theme,
                    away: &mut away,
                    fullscreen: last_suspended,
                },
                worker: &mut worker,
                stack_toast: &mut stack_toast,
                stack_ops: &mut stack_ops,
                scenes: &mut scenes,
                notifier: &mut notifier,
                vd_guard: &mut vd_guard,
                desktop_owner: &mut desktop_owner,
                drop_preview: drop_preview.as_ref(),
                dialogs: &mut card_dialogs,
                held: $held,
            }
        };
    }

    loop {
        if let Some(end) = deadline {
            if Instant::now() >= end {
                break;
            }
        }
        match perf.as_mut().and_then(|p| p.on_loop(Instant::now())) {
            Some(perf_report::ScenarioAction::OpenManager) => open_manager_on_start = true,
            Some(perf_report::ScenarioAction::HideAll) => perf_hide_pending = true,
            Some(perf_report::ScenarioAction::WriteThenHide) => {
                // 只在暫存資料夾的資料上執行（啟動時已檢查）：切換一次性提示旗標，讓版面內容真的改變而落盤
                persisted.stack_tip_shown = !persisted.stack_tip_shown;
                save_status::check_layout(persist::save_layout_debounced(&layout_path, &persisted));
                perf_hide_pending = true;
            }
            None => {}
        }

        // 暫停中（隱藏、鎖定、睡眠、全螢幕）與被覆蓋的卡片不會重繪，微動畫無法收斂：不為它們鎖定
        // VSync，否則主迴圈會以 DWM 合成頻率空轉（`FP-11` 實測：全部隱藏時每分鐘約 230 次）
        // 更新速度（wave 7）：可見小工具的預約喚醒已進入幀級視窗（例如類比時鐘每幀更新指針）
        // 時視為持續動畫——以 DWM 垂直同步步進，讓渲染對齊螢幕刷新率
        let live_vsync_horizon_ms = current_unix_ms();
        let any_live_widget = widgets.iter().any(|w| {
            w.uses_wakeup_timer()
                && !w.covered
                && !w.behind.hidden()
                && w.next_wakeup_due_ms.saturating_sub(live_vsync_horizon_ms)
                    <= LIVE_VSYNC_WINDOW_MS
        });
        let any_animating = wake_plan::needs_vsync(
            hidden_all || away.any() || last_suspended,
            widgets.iter().any(|w| w.window.is_dragging()),
            widgets
                .iter()
                .any(|w| (w.animator.wants_vsync() && !w.covered) || w.glide.is_some())
                || drop_preview
                    .as_ref()
                    .is_some_and(DropPreviewWindow::is_animating)
                || stack_toast.toast.is_animating()
                || stack_ops.has_pending()
                || scenes.needs_frames()
                || leaving::active()
                || any_live_widget,
        );
        if any_animating {
            // 僅於主動動畫／拖移／彈簧滑移期間鎖定 DWM VSync（60/120/144Hz 零抖動絲滑幀步調）
            wait_for_dwm_vsync();
        } else {
            // 喚醒計畫（`FP-11`）：每項工作只提供確切的到期時間，等到最早的那一個；沒有任何到期時間時
            // 無限期等待，只被視窗訊息、遙測或背景工作投遞的訊息叫醒。暫停中（隱藏、鎖定、睡眠、
            // 全螢幕）與被全螢幕覆蓋的小工具不會被呼叫，只保留暫停中也要處理的到期時間
            let now = Instant::now();
            let paused = hidden_all || away.any() || last_suspended;
            let fullscreen_poll = (last_suspended && !(hidden_all || away.any()))
                || (!paused && widgets.iter().any(|w| w.covered));
            let [w0, w1, w2, w3, w4, w5, w6, w7] = wake_plan::desktop_inputs(
                now,
                paused,
                worker.paces_ui_thread(),
                &mut widgets,
                stack_toast.toast.wait_ms(),
            );
            let inputs = [
                w0,
                w1,
                w2,
                w3,
                w4,
                w5,
                w6,
                w7,
                WakeInput::always(removals.next_due(), WakeReason::Removal),
                // 本輪最後才排定的堆疊延後寫入：下一輪交給寫入佇列（暫停中維護不執行，不列入）
                WakeInput::active(stack_save_due.map(|_| now), WakeReason::Stack),
                WakeInput::active(
                    gpu_retry.next_due(gpu_lost.is_some(), &widgets, now),
                    WakeReason::GpuRetry,
                ),
                WakeInput::always(
                    if tray.is_none() {
                        Some(tray_retry.next_due(now))
                    } else {
                        (!tray.as_ref().is_some_and(SystemTrayHost::is_tray_active))
                            .then(|| now + TRAY_ICON_RETRY)
                    },
                    WakeReason::TrayRetry,
                ),
                WakeInput::active(
                    Some(
                        now + Duration::from_millis(wake_plan::ms_until_next_quarter_hour(
                            current_unix_ms(),
                        )),
                    ),
                    WakeReason::Timezone,
                ),
                WakeInput::active(
                    tracks_session.then(crash_recovery::stable_due).flatten(),
                    WakeReason::StableCheck,
                ),
                WakeInput::active(
                    widget_notes
                        .values()
                        .any(|note| note == NOTE_NO_ROOM)
                        .then(|| last_unplaced_retry + UNPLACED_RETRY_INTERVAL),
                    WakeReason::UnplacedRetry,
                ),
                WakeInput::always(
                    fullscreen_poll.then(|| now + FULLSCREEN_POLL),
                    WakeReason::Fullscreen,
                ),
                WakeInput::always(
                    perf.as_ref()
                        .and_then(perf_report::PerfRecorder::pending_start),
                    WakeReason::PerfReport,
                ),
                WakeInput::always(deadline, WakeReason::RunDeadline),
                WakeInput::always(away.check_at(now), WakeReason::Presence),
                WakeInput::always(cache_release.due(), WakeReason::CacheRelease),
                backdrop_sync.wake_input(),
                // 介面就緒後完成換版（`FP-24`）：準時開始，背景做完時盡快收結果
                WakeInput::always(
                    wake_plan::after_ms(now, swap_finish.as_ref().map(|f| f.wait_ms(now))),
                    WakeReason::Update,
                ),
                // 軟體更新：自動檢查到期（背景檢查與下載完成時自行喚醒）
                WakeInput::always(updates.next_due(now, false), WakeReason::Update),
                // 裝了社群小工具時每天檢查一次更新與停用通知
                WakeInput::always(
                    store
                        .due_in(current_unix_ms() / 1000)
                        .map(|wait| now + wait),
                    WakeReason::Update,
                ),
                // 找不到桌面宿主後的重試在退避到期時進行（`SC-08`；隱藏、鎖定、睡眠時不檢查，不列入；
                // 全螢幕暫停中照常檢查）
                WakeInput::always(
                    wake_plan::after_ms(now, vd_guard.wait_ms(now))
                        .filter(|_| !(hidden_all || away.any())),
                    WakeReason::VirtualDesktop,
                ),
                // 通知排程準時送出、合併寫檔到期（`FP-34`；暫停中照常提醒）
                WakeInput::always(
                    wake_plan::after_ms(now, notifier.wait_ms(current_unix_ms())),
                    WakeReason::Notification,
                ),
                // 情境（`R-27`）：套用與背景檔案工作每秒檢查一次（前一秒的套用以垂直同步推進，見
                // `needs_frames`），自動擷取、淡出銷毀與復原期限準時處理。暫停中（隱藏、鎖定、睡眠、
                // 全螢幕）情境的維護不執行、不列入：系統匣的切換與進行中的套用在恢復後繼續，
                // 淡出中的卡片在進入暫停時就銷毀（`SceneHost::pause_upkeep`）
                WakeInput::active(scenes.next_due(now), WakeReason::Scenes),
            ];
            let (planned, throttled) = spin_guard.apply(wake_plan::next_wait(now, paused, &inputs));
            if throttled {
                tracing::warn!(reason = ?planned.map(|(_, r)| r), "主迴圈的到期時間沒有被處理，暫時節流以免空轉");
            }
            if wait_for_ui_event(wake_plan::wait_ms(planned.map(|(wait, _)| wait))) {
                if let Some((_, reason)) = planned {
                    perf_report::note_wake(reason);
                }
            }
        }

        // 時區、日光節約或系統時間變動時，重新推送設定給需要本機時間的小工具（暫停中被喚醒時照樣比對：
        // 看不到卡片時鬧鐘仍要在正確的時間響）
        notifier.sync_clock(&mut widgets, &persisted, &registry);

        // 穩定執行滿 5 分鐘（離開安全模式後為 10 分鐘觀察期）：連續意外結束次數歸零（`FP-18`）
        if tracks_session && crash_recovery::stable_due().is_some_and(|due| Instant::now() >= due) {
            crash_recovery::note_stable(Instant::now());
        }

        // 隱藏、鎖定、睡眠或全螢幕時不輪詢桌面圖示（恢復時自動重新查詢一次）
        let icons_paused = hidden_all || away.any() || last_suspended;
        if icons_paused != icon_watcher_paused {
            icon_watcher_paused = icons_paused;
            icon_watcher.set_paused(icons_paused);
        }
        home_host::set_paused(icons_paused, away.any());

        let mut got_telemetry = false;
        if !pump_pending_messages(WM_APP_TELEMETRY, &mut got_telemetry) {
            break;
        }

        // 「復原」時限已過的移除：真正刪除套件與其本機資料
        for item in removals.take_due(Instant::now()) {
            finalize_removal_and_forget(
                &item,
                &removal_paths,
                &search_dirs,
                &mut persisted,
                &layout_path,
            );
            store.forget(&item.widget_id, &registry);
        }
        if let Some(host) = tray.as_mut() {
            if let Some(text) = save_status::take_message() {
                let _ = host.show_notification("有資料沒有刪除", &text);
            }
        }
        // 小工具在最小寫入間隔內的 KV 變更：間隔到期後寫入（暫停、移除與結束時另外立即寫入）
        for w in &mut widgets {
            w.sandbox.flush_storage_if_due();
        }
        for parked in parked_sandboxes_mut(&mut widgets) {
            parked.flush_storage_if_due();
        }
        persist::flush_due(Instant::now());

        // 社群小工具：每天一次的檢查、管理中心關閉後還沒做完的安裝，以及剛收到的停用通知
        store.tick(current_unix_ms() / 1000);
        pump_store_install(
            &mut store,
            &mut host_task,
            (opts, &wasm_host),
            &user_packages_dir,
            &registry,
        );
        if store.sync_blocked(&registry, &cached_file_sha256) {
            if let Some(ref mut preview) = drop_preview {
                preview.hide();
            }
            reload_and_rebuild(
                SpawnContext {
                    gpu: &gpu,
                    wasm_host: &wasm_host,
                    desktop_owner,
                    opts,
                    configs_dir: &configs_dir,
                },
                &mut InstalledApplyState {
                    registry: &mut registry,
                    persisted: &mut persisted,
                    active_specs: &mut active_specs,
                    widgets: &mut widgets,
                    widget_notes: &mut widget_notes,
                    worker: &mut worker,
                    last_telemetry_ts: &mut last_telemetry_ts,
                },
                &InstalledApplyEnv {
                    monitors: &monitors,
                    desktop_icons: &desktop_icons,
                    monitor_fp: &monitor_fp,
                    layout_path: &layout_path,
                    weather_tx: &weather_tx,
                    locked,
                    hidden_all,
                    held: None,
                },
            );
        }

        // 管理中心在背景工作完成前就被關閉時，結果在這裡於 UI 執行緒套用（最多延遲一個等待週期）
        if let Some(done) = poll_host_task(&mut host_task) {
            if let Some(ref mut preview) = drop_preview {
                preview.hide();
            }
            let done = finalize_downloaded_font(
                done,
                &gpu,
                &fonts_root,
                &persisted,
                &mut paint_resources,
                &mut desktop_fonts_loaded,
                &mut widgets,
                None,
            );
            let ctx = SpawnContext {
                gpu: &gpu,
                wasm_host: &wasm_host,
                desktop_owner,
                opts,
                configs_dir: &configs_dir,
            };
            note_store_install(&mut store, &done);
            let apply = done.apply_with();
            let _ = finish_host_task(&done, |widget_id| {
                apply(
                    ctx,
                    widget_id,
                    &mut InstalledApplyState {
                        registry: &mut registry,
                        persisted: &mut persisted,
                        active_specs: &mut active_specs,
                        widgets: &mut widgets,
                        widget_notes: &mut widget_notes,
                        worker: &mut worker,
                        last_telemetry_ts: &mut last_telemetry_ts,
                    },
                    &InstalledApplyEnv {
                        monitors: &monitors,
                        desktop_icons: &desktop_icons,
                        monitor_fp: &monitor_fp,
                        layout_path: &layout_path,
                        weather_tx: &weather_tx,
                        locked,
                        hidden_all,
                        held: None,
                    },
                );
            });
        }

        // 執行中過了午夜：已移除小工具的保留期限多算一天
        if used_days.tick(
            &mut persisted,
            current_unix_ms(),
            deskkit_desktop::uptime_ms(),
        ) && let Err(err) = persist::save_layout_debounced(&layout_path, &persisted)
        {
            tracing::warn!(error = %err, "記錄使用日期失敗");
        }
        // 低電量通知：卡片被蓋住、收在堆疊後面或暫停中也照樣判斷
        low_battery.tick(&worker, &notifier, &registry, &persisted, &configs_dir);
        // 小工具通知（`FP-34`）：送出到期的排程
        notifier.tick(notifications::NotifyTick {
            now_ms: current_unix_ms(),
            registry: &registry,
            persisted: &persisted,
            configs_dir: &configs_dir,
            tray: tray.as_mut(),
        });
        notifier.push_alarm_results(&mut notifications::AlarmTargets {
            now_ms: current_unix_ms(),
            widgets: &mut widgets,
            persisted: &persisted,
            registry: &registry,
            wasm_host: &wasm_host,
            configs_dir: &configs_dir,
        });
        // 卡片、啟動器或通知要求開啟設定頁
        if let Some(page) = widget_menu_host::poll_settings_requests(
            &mut widgets,
            &persisted,
            &configs_dir,
            &mut stack_ops,
            &mut notifier,
            hidden_all,
        ) {
            manager_focus = Some(page);
            open_manager_on_start = true;
        }

        // 卡片與系統匣的文字輸入框：開啟並套用送出的內容（管理中心開著時由 `DesktopTick` 呼叫）
        let dialog_effect = card_dialogs.poll(&mut card_dialogs::DialogTargets {
            widgets: &mut widgets,
            persisted: &persisted,
            scenes: &mut scenes,
            configs_dir: &configs_dir,
            weather_tx: &weather_tx,
            theme: active_theme,
        });
        if dialog_effect.refresh_telemetry {
            worker.trigger_refresh();
        }

        // 小工具卡片上的右鍵選單：開啟、收取選擇並執行（管理中心開著時由 `DesktopTick` 呼叫同一段）
        let menu_effect = widget_menu.poll(
            SpawnContext {
                gpu: &gpu,
                wasm_host: &wasm_host,
                desktop_owner,
                opts,
                configs_dir: &configs_dir,
            },
            &mut InstalledApplyState {
                registry: &mut registry,
                persisted: &mut persisted,
                active_specs: &mut active_specs,
                widgets: &mut widgets,
                widget_notes: &mut widget_notes,
                worker: &mut worker,
                last_telemetry_ts: &mut last_telemetry_ts,
            },
            &InstalledApplyEnv {
                monitors: &monitors,
                desktop_icons: &desktop_icons,
                monitor_fp: &monitor_fp,
                layout_path: &layout_path,
                weather_tx: &weather_tx,
                locked,
                hidden_all,
                held: None,
            },
            widget_menu_host::MenuTargets {
                ops: &mut stack_ops,
                drop_preview: drop_preview.as_mut(),
                scenes: &scenes,
                removal_paths: &removal_paths,
                data_dir: &data_dir,
            },
        );
        if let Some(request) = menu_effect.manager {
            if let widget_menu_host::ManagerRequest::Settings(widget_id) = request {
                manager_focus = Some(widget_id);
            }
            open_manager_on_start = true;
        }

        tray_commands::recheck_presence(&mut desk_targets!(None));

        // 0. 處理系統匣與 macOS 管理中心（動態獨立小工具設定 + 套件獨立安裝/升級/移除）
        let mut quit_requested = false;
        if tray.is_none() && tray_retry.due(Instant::now()) {
            match SystemTrayHost::create(locked, active_theme) {
                Ok(mut host) => {
                    tray_retry.record_success();
                    tracing::info!("已重新建立系統匣");
                    if let Some((title, body)) = pending_recovery_notification.take() {
                        let _ = host.show_notification(&title, &body);
                    }
                    tray = Some(host);
                    tray_scene_rev = 0;
                }
                Err(err) => {
                    let wait = tray_retry.record_failure(Instant::now());
                    tracing::warn!(
                        error = %err,
                        attempts = tray_retry.failures(),
                        retry_in_ms = wait.as_millis(),
                        "無法建立系統匣，稍後重試"
                    );
                }
            }
        }
        if let Some(tray_host) = tray.as_mut() {
            // 圖示註冊失敗（Explorer 尚未就緒）時補註冊；Explorer 重啟由 TaskbarCreated 處理
            tray_host.ensure_icon();
            // 安全模式在提示文字標示（只在狀態改變時更新系統匣）
            tray_host.set_safe_mode_indicator(crash_recovery::safe_mode_active());
            // 系統匣「復原…」（`FP-95`；不需要卡片取得焦點）：只在能復原時列出，版面鎖定時變灰
            let undo = stack_ops
                .last_undo_entry(Instant::now())
                .map(|e| (stack_ops::undo_label(e.kind), e.expires, e.op_id));
            tray_host.set_stack_undo(undo);
        }
        {
            let mut commands = pending_tray_commands(
                tray.as_mut().map(SystemTrayHost::drain_commands),
                std::mem::take(&mut open_manager_on_start),
            );
            // `.dkwidget` 安裝要求（`FP-33`）：開啟管理中心，由它查詢收件匣並顯示同意面板
            if commands.contains(&TrayCommand::InstallRequest) {
                install_inbox_pending = true;
                commands.retain(|c| *c != TrayCommand::InstallRequest);
                if !commands.contains(&TrayCommand::OpenManager) {
                    commands.insert(0, TrayCommand::OpenManager);
                }
            }
            // 系統匣「檢查更新…」或點擊更新通知：開啟管理中心並捲到「軟體更新」
            if commands.contains(&TrayCommand::OpenUpdates) {
                show_updates_pending = true;
                commands.retain(|c| *c != TrayCommand::OpenUpdates);
                if !commands.contains(&TrayCommand::OpenManager) {
                    commands.insert(0, TrayCommand::OpenManager);
                }
            }
            // 顯示裝置遺失時管理中心開不起來：馬上重建，完成後再打開
            if gpu_lost.is_some() && commands.contains(&TrayCommand::OpenManager) {
                commands.retain(|c| *c != TrayCommand::OpenManager);
                manager_reopen.asked = true;
                gpu_retry.rush();
            }
            // `--perf-scenario hidden`：暖機後全部隱藏（`FP-10`）
            if std::mem::take(&mut perf_hide_pending) {
                commands.push(TrayCommand::ToggleHideAll);
            }
            if commands.iter().any(|cmd| {
                matches!(
                    cmd,
                    TrayCommand::SystemSettingsChanged
                        | TrayCommand::DisplayTopologyChanged
                        | TrayCommand::PowerResumed { .. }
                )
            }) {
                controls_host::refresh();
            }
            for cmd in commands {
                match cmd {
                    TrayCommand::OpenManager => {
                        monitors = usable_monitors();
                        let latest_snap = worker.latest_snapshot();
                        device_options::settle(&mut widgets, &latest_snap, &configs_dir, true);
                        let mut option_desk = device_options::OptionDesk::default();
                        let mut center_input = build_manager_input(
                            &registry,
                            &widgets,
                            &widget_notes,
                            &persisted,
                            &configs_dir,
                            locked,
                            hidden_all,
                            sonoma_fade,
                            &monitors,
                            &latest_snap,
                        );
                        center_input.initial_widget_id = manager_focus.take();
                        center_input.update = updates.view();
                        center_input.community = store.view(&registry, current_unix_ms() / 1000);
                        center_input.notify = notifier.manager_view(&registry);
                        notifier.refresh_system_setting();
                        // 小工具庫的即時預覽：管理中心開啟期間與桌面共用引擎的暫時性沙盒（關閉時整組釋放）
                        let mut thumb_host: Option<live_thumbs::ThumbnailHost> = None;
                        let private_at_open = sample_process_health().private_bytes;
                        let mut folder_cb = pick_package_folder_dialog_owned;
                        let mut package_file_cb = pick_package_file_dialog;
                        let mut font_file_cb = pick_font_file_dialog;
                        let mut link_target_cb = pick_launch_target_dialog;
                        let mut export_folder_cb = |owner_hwnd: isize| {
                            pick_folder_dialog_owned("選擇診斷包的存放位置", owner_hwnd)
                        };
                        // 「重新排列小工具」前的位置快照（供 A9 一鍵復原使用）
                        // 重設版面前的位置，以及當時的螢幕組合
                        let mut pre_reset_snapshot: Option<ResetSnapshot> = None;
                        // 剛從桌面移除的小工具（管理中心的「復原」放回原位、原本的堆疊與順序）
                        let mut removed_instance: Option<RemovedInstance> = None;
                        // 管理中心開著時，桌面上的變更與要求經由它轉交
                        let mut manager_link =
                            widget_menu_host::ManagerLink::new(widget_menu_host::DeskNow {
                                persisted: &persisted,
                                locked,
                                hidden_all,
                            });
                        let mut gallery_drop = gallery_drop::GalleryDrop::default();
                        let mut gallery_ghost: Option<deskkit_desktop::GhostWindow> = None;
                        let mut account_desk = accounts::AccountDesk::default();
                        let mut manager_covers = None;
                        let mut event_cb = |ev: ManagerHostEvent<'_>| -> bool {
                            match ev {
                                ManagerHostEvent::Covers(area) => {
                                    manager_covers = area;
                                    if area.is_none() {
                                        manager_cover::update(
                                            &mut widgets,
                                            None,
                                            peeking,
                                            &window_rest,
                                        );
                                    }
                                    false
                                }
                                ManagerHostEvent::DesktopTick => {
                                    if !(hidden_all || away.any()) {
                                        window_rest.tick(
                                            Instant::now(),
                                            &widgets,
                                            &monitors,
                                            peeking,
                                        );
                                    }
                                    manager_cover::update(
                                        &mut widgets,
                                        manager_covers,
                                        peeking,
                                        &window_rest,
                                    );
                                    // 在推進小工具與送出通知之前
                                    notifier.sync_clock(&mut widgets, &persisted, &registry);
                                    // 小工具 KV 照常在最小寫入間隔到期後寫入（管理中心可能開很久）
                                    for w in &mut widgets {
                                        w.sandbox.flush_storage_if_due();
                                    }
                                    for parked in parked_sandboxes_mut(&mut widgets) {
                                        parked.flush_storage_if_due();
                                    }
                                    // 預覽捲出畫面或管理中心失去焦點後，退訂頻道並釋放沙盒
                                    if let Some(th) = thumb_host.as_mut() {
                                        th.release_idle(current_unix_ms());
                                        if th.take_channels_changed() {
                                            sync_telemetry_worker(&worker, &widgets);
                                        }
                                    }
                                    persist::flush_due(Instant::now());
                                    for item in removals.take_due(Instant::now()) {
                                        finalize_removal_and_forget(
                                            &item,
                                            &removal_paths,
                                            &search_dirs,
                                            &mut persisted,
                                            &layout_path,
                                        );
                                        store.forget(&item.widget_id, &registry);
                                    }
                                    tray_commands::recheck_presence(&mut desk_targets!(
                                        gallery_drop.held()
                                    ));
                                    // 系統匣與系統狀態的指令照常處理（與主迴圈共用）；只有結束、登出與管理中心
                                    // 自己查詢的指令留在佇列
                                    let commands = tray.as_mut().map_or_else(Vec::new, |t| {
                                        t.drain_matching(|c| !tray_commands::handled_elsewhere(*c))
                                    });
                                    for cmd in commands {
                                        let request = tray_commands::apply_desk_command(
                                            cmd,
                                            &mut desk_targets!(gallery_drop.held()),
                                        );
                                        if let Some(request) = request {
                                            manager_link.request(request);
                                        }
                                        if cmd == TrayCommand::ResetLayout {
                                            // 重新排列後放得下與放不下的可能改變
                                            manager_link.refresh();
                                        }
                                    }
                                    // 剛隱藏、鎖定或睡眠：桌面圖示監看一併暫停（與主迴圈相同）
                                    let icons_paused = hidden_all || away.any() || last_suspended;
                                    if icons_paused != icon_watcher_paused {
                                        icon_watcher_paused = icons_paused;
                                        icon_watcher.set_paused(icons_paused);
                                    }
                                    home_host::set_paused(icons_paused, away.any());
                                    backdrop_sync.recheck_if_due(
                                        opts,
                                        &gpu,
                                        &monitors,
                                        &mut wallpaper,
                                        &mut widgets,
                                    );
                                    // 管理中心開著時通知照常送出
                                    low_battery.tick(
                                        &worker,
                                        &notifier,
                                        &registry,
                                        &persisted,
                                        &configs_dir,
                                    );
                                    notifier.tick(notifications::NotifyTick {
                                        now_ms: current_unix_ms(),
                                        registry: &registry,
                                        persisted: &persisted,
                                        configs_dir: &configs_dir,
                                        tray: tray.as_mut(),
                                    });
                                    notifier.push_alarm_results(&mut notifications::AlarmTargets {
                                        now_ms: current_unix_ms(),
                                        widgets: &mut widgets,
                                        persisted: &persisted,
                                        registry: &registry,
                                        wasm_host: &wasm_host,
                                        configs_dir: &configs_dir,
                                    });
                                    // 卡片與系統匣的文字輸入框（與主迴圈共用）
                                    let dialog_effect =
                                        card_dialogs.poll(&mut card_dialogs::DialogTargets {
                                            widgets: &mut widgets,
                                            persisted: &persisted,
                                            scenes: &mut scenes,
                                            configs_dir: &configs_dir,
                                            weather_tx: &weather_tx,
                                            theme: active_theme,
                                        });
                                    if dialog_effect.config_changed {
                                        manager_link.refresh();
                                    }
                                    if dialog_effect.refresh_telemetry {
                                        worker.trigger_refresh();
                                    }
                                    if let Some(tray_host) = tray.as_mut() {
                                        tray_host.set_stack_undo(
                                            stack_ops.last_undo_entry(Instant::now()).map(|e| {
                                                (stack_ops::undo_label(e.kind), e.expires, e.op_id)
                                            }),
                                        );
                                        tray_commands::sync_tray_menu(
                                            tray_host,
                                            (opts, &persisted),
                                            (hidden_all, peeking, locked),
                                            active_theme,
                                            &mut scenes,
                                            &mut tray_scene_rev,
                                        );
                                    }
                                    manager_link.settings_page(
                                        widget_menu_host::poll_settings_requests(
                                            &mut widgets,
                                            &persisted,
                                            &configs_dir,
                                            &mut stack_ops,
                                            &mut notifier,
                                            hidden_all,
                                        ),
                                    );
                                    // 桌面小工具的右鍵選單與平常完全相同；動作立即套用，並在管理中心送出下一次
                                    // 變更之前讓它跟上（見 `PollDesktopRequest`）
                                    let menu_effect = widget_menu.poll(
                                        SpawnContext {
                                            gpu: &gpu,
                                            wasm_host: &wasm_host,
                                            desktop_owner,
                                            opts,
                                            configs_dir: &configs_dir,
                                        },
                                        &mut InstalledApplyState {
                                            registry: &mut registry,
                                            persisted: &mut persisted,
                                            active_specs: &mut active_specs,
                                            widgets: &mut widgets,
                                            widget_notes: &mut widget_notes,
                                            worker: &mut worker,
                                            last_telemetry_ts: &mut last_telemetry_ts,
                                        },
                                        &InstalledApplyEnv {
                                            monitors: &monitors,
                                            desktop_icons: &desktop_icons,
                                            monitor_fp: &monitor_fp,
                                            layout_path: &layout_path,
                                            weather_tx: &weather_tx,
                                            locked,
                                            hidden_all,
                                            held: gallery_drop.held(),
                                        },
                                        widget_menu_host::MenuTargets {
                                            ops: &mut stack_ops,
                                            drop_preview: drop_preview.as_mut(),
                                            scenes: &scenes,
                                            removal_paths: &removal_paths,
                                            data_dir: &data_dir,
                                        },
                                    );
                                    if let Some(request) = menu_effect.manager {
                                        manager_link.request(request);
                                    }
                                    if menu_effect.config_changed {
                                        manager_link.refresh();
                                    }
                                    if let Some(removed) = menu_effect.removed {
                                        manager_link.removed(removed.key());
                                        removed_instance = Some(removed);
                                    }
                                    // 可復原的那一個又回到桌面（同一個實例鍵被沿用）：不能再復原
                                    if removed_instance.as_ref().is_some_and(|r| {
                                        persisted.enabled_widgets.iter().any(|k| k == r.key())
                                    }) {
                                        removed_instance = None;
                                        manager_link.drop_undo();
                                    }
                                    // 從小工具庫拖到桌面：鎖定或套件被移除時取消，並推進分身與交接
                                    let drag_busy = if gallery_drop.is_idle() {
                                        false
                                    } else {
                                        let now_ms = gallery_drop::clock_ms(process_started);
                                        let occupied = occupied_rects(&widgets, None);
                                        let around = gallery_drop::Surroundings {
                                            monitors: &monitors,
                                            occupied: &occupied,
                                            desktop_icons: &desktop_icons,
                                            reduce_motion:
                                                deskkit_common::system_prefs::reduce_motion(),
                                        };
                                        let mut layer = gallery_drop::WindowLayer {
                                            ghost: &mut gallery_ghost,
                                            preview: drop_preview.as_mut(),
                                        };
                                        let busy = gallery_drop.tick(
                                            now_ms,
                                            &around,
                                            &mut layer,
                                            away.any(),
                                            &|id, size| {
                                                gallery_drop::package_usable(&registry, id, size)
                                            },
                                            &|key| widgets.iter().any(|w| w.id() == key),
                                        );
                                        if let Some(mut request) =
                                            gallery_drop.picture_due(now_ms, active_theme)
                                        {
                                            render_live_thumbnail(
                                                &mut thumb_host,
                                                (&gpu, &wasm_host, wallpaper.as_ref()),
                                                (&registry, &worker, &widgets),
                                                &configs_dir,
                                                &mut request,
                                            );
                                            gallery_drop.picture_ready(request, now_ms, &mut layer);
                                        }
                                        gallery_drop::show_revealed(
                                            &mut gallery_drop,
                                            &widgets,
                                            hidden_all,
                                        );
                                        busy
                                    };
                                    if hidden_all || away.any() {
                                        scenes.pause_upkeep(Instant::now());
                                        return drag_busy;
                                    }
                                    // `explorer.exe` 重新啟動後桌面宿主還沒建好：依退避重試
                                    if let Some(owner) = vd_guard.tick(
                                        Instant::now(),
                                        virtual_desktops::GuardTargets {
                                            widgets: &widgets,
                                            drop_preview: drop_preview.as_ref(),
                                            toast: &mut stack_toast.toast,
                                            peeking,
                                        },
                                    ) {
                                        desktop_owner = Some(owner);
                                    }
                                    let (active_motion, device_lost) = step_desktop_widgets_frame(
                                        &gpu,
                                        &mut paint_resources,
                                        wallpaper.as_ref(),
                                        &mut widgets,
                                        &mut widget_notes,
                                        &mut drop_preview,
                                        &monitors,
                                        &icon_watcher,
                                        &mut desktop_icons,
                                        &mut icons_pending_dodge,
                                        &mut persisted,
                                        &layout_path,
                                        &monitor_fp,
                                        &configs_dir,
                                        &worker,
                                        &mut last_telemetry_ts,
                                        &weather_tx,
                                        &weather_rx,
                                        active_theme,
                                        sonoma_fade,
                                        peeking,
                                        gallery_drop.is_dragging(),
                                        &mut dummy_w,
                                        &mut dummy_d,
                                    );
                                    // 裝置遺失：`ExitPending` 關閉管理中心，由主迴圈重建後再打開
                                    gpu_retry.watch(&gpu, &mut widgets, &mut gpu_lost, device_lost);
                                    perf_report::note_manager_tick();
                                    if let Some(p) = perf.as_mut() {
                                        let _ = p.on_loop(Instant::now());
                                        p.record_frames(&dummy_w, &dummy_d);
                                    }
                                    // 管理中心開著時桌面上的堆疊照常運作（滾輪換成員、拖移疊放不會卡住）
                                    {
                                        let ctx = SpawnContext {
                                            gpu: &gpu,
                                            wasm_host: &wasm_host,
                                            desktop_owner,
                                            opts,
                                            configs_dir: &configs_dir,
                                        };
                                        let mut state = InstalledApplyState {
                                            registry: &mut registry,
                                            persisted: &mut persisted,
                                            active_specs: &mut active_specs,
                                            widgets: &mut widgets,
                                            widget_notes: &mut widget_notes,
                                            worker: &mut worker,
                                            last_telemetry_ts: &mut last_telemetry_ts,
                                        };
                                        let env_ = InstalledApplyEnv {
                                            monitors: &monitors,
                                            desktop_icons: &desktop_icons,
                                            monitor_fp: &monitor_fp,
                                            layout_path: &layout_path,
                                            weather_tx: &weather_tx,
                                            locked,
                                            hidden_all,
                                            held: gallery_drop.held(),
                                        };
                                        run_stack_upkeep(
                                            ctx,
                                            &mut state,
                                            &env_,
                                            &mut stack_save_due,
                                            false,
                                            &mut stack_ops,
                                        );
                                        run_stack_feedback(
                                            ctx,
                                            &paint_resources,
                                            wallpaper.as_ref(),
                                            &mut state,
                                            &env_,
                                            &mut stack_ops,
                                            &mut stack_toast,
                                        );
                                        // 情境（`R-27`）：管理中心的操作、待切換的情境與自動擷取
                                        scenes_appearance |= scenes.tick(&mut scenes::SceneCtx {
                                            ctx,
                                            state: &mut state,
                                            env: &env_,
                                            ops: &mut stack_ops,
                                        });
                                    }
                                    if std::mem::take(&mut scenes_appearance) {
                                        active_theme = effective_theme(opts, &persisted);
                                        sonoma_fade = persisted.sonoma_fade;
                                        invalidate_all_widgets(&mut widgets);
                                    }
                                    // 剛移除、改尺寸或因切換情境離開的卡片淡出
                                    let retiring = leaving::step(&gpu);
                                    // 換成員的轉場與頁碼是在上面的維護中才開始：一併回報，
                                    // 管理中心才不會以閒置間隔（250 ms）等待而讓轉場卡住；
                                    // 提示的淡入淡出與排隊中的堆疊變更也一樣
                                    drag_busy
                                        || active_motion
                                        || retiring
                                        || scenes.has_queued_work()
                                        || stack_toast.toast.is_animating()
                                        || stack_ops.has_pending()
                                        || widgets.iter().any(|w| {
                                            (w.animator.wants_vsync() && !w.covered)
                                                || w.stack.request.is_some()
                                        })
                                }
                                ManagerHostEvent::PollDesktopRequest {
                                    can_switch,
                                    request,
                                } => {
                                    *request = manager_link.take(
                                        widget_menu_host::DeskNow {
                                            persisted: &persisted,
                                            locked,
                                            hidden_all,
                                        },
                                        can_switch,
                                    );
                                    false
                                }
                                ManagerHostEvent::Refresh(slot) => {
                                    let mut fresh = build_manager_input(
                                        &registry,
                                        &widgets,
                                        &widget_notes,
                                        &persisted,
                                        &configs_dir,
                                        locked,
                                        hidden_all,
                                        sonoma_fade,
                                        &monitors,
                                        &worker.latest_snapshot(),
                                    );
                                    fresh.update = updates.view();
                                    fresh.community =
                                        store.view(&registry, current_unix_ms() / 1000);
                                    fresh.notify = notifier.manager_view(&registry);
                                    *slot = Some(fresh);
                                    manager_link.synced(widget_menu_host::DeskNow {
                                        persisted: &persisted,
                                        locked,
                                        hidden_all,
                                    });
                                    false
                                }
                                ManagerHostEvent::QueryUpdate(seen, slot) => {
                                    match updates.tick() {
                                        Some(updater::UpdateEvent::Notify(title, body)) => {
                                            tracing::info!(%title, %body, "更新通知（管理中心開啟中，不另顯示系統匣通知）");
                                        }
                                        Some(updater::UpdateEvent::Restarting(title, body)) => {
                                            if let Some(tray_host) = tray.as_mut() {
                                                let _ = tray_host.show_notification(&title, &body);
                                            }
                                        }
                                        None => {}
                                    }
                                    if updates.revision() != seen {
                                        *slot = Some(updates.view());
                                    }
                                    false
                                }
                                ManagerHostEvent::UpdateCommand(cmd) => {
                                    if let Some(updater::UpdateEvent::Restarting(title, body)) =
                                        updates.command(cmd)
                                    {
                                        if let Some(tray_host) = tray.as_mut() {
                                            let _ = tray_host.show_notification(&title, &body);
                                        }
                                    }
                                    false
                                }
                                ManagerHostEvent::PollShowUpdates(show) => {
                                    if tray.as_mut().is_some_and(|t| {
                                        !t.drain_matching(|c| *c == TrayCommand::OpenUpdates)
                                            .is_empty()
                                    }) {
                                        show_updates_pending = true;
                                    }
                                    *show = std::mem::take(&mut show_updates_pending);
                                    false
                                }
                                ManagerHostEvent::PollInstallRequest(slot) => {
                                    if let Some(path) = review_ready.take() {
                                        *slot = Some(path);
                                        return false;
                                    }
                                    if tray.as_mut().is_some_and(|t| {
                                        !t.drain_matching(|c| *c == TrayCommand::InstallRequest)
                                            .is_empty()
                                    }) {
                                        install_inbox_pending = true;
                                    }
                                    if std::mem::take(&mut install_inbox_pending) {
                                        *slot = package_file::take_install_request(&install_inbox);
                                    }
                                    false
                                }
                                ManagerHostEvent::ReviewInstall {
                                    dir,
                                    consent,
                                    error,
                                } => {
                                    pending_install = None;
                                    let staged = staged_ready
                                        .take()
                                        .filter(|(file, _)| file.as_path() == dir)
                                        .map(|(_, staged)| staged);
                                    if host_task.is_some() || stage_job.is_some() {
                                        *error = Some(BUSY_TASK_MESSAGE.to_string());
                                    } else if let Some(staged) = staged {
                                        // 已在背景解開的 `.dkwidget`：審閱解開的資料夾
                                        match review_package_install(
                                            opts,
                                            &wasm_host,
                                            staged.dir(),
                                            &user_packages_dir,
                                            &registry,
                                        ) {
                                            Ok((mut job, summary)) => {
                                                job.staging = Some(staged);
                                                pending_install = Some((job, summary.name.clone()));
                                                *consent = Some(summary);
                                            }
                                            Err(msg) => *error = Some(msg),
                                        }
                                    } else if package_file::is_network_path(dir) {
                                        // 網路位置的檔案系統呼叫可能卡住數十秒：不在視窗執行緒碰它
                                        *error = Some(
                                            deskkit_common::ui_copy::PACKAGE_FILE_NETWORK_PATH
                                                .to_string(),
                                        );
                                    } else if package_file::is_package_file(dir) {
                                        // `.dkwidget`：在背景確認並解開（不阻塞視窗），完成後再審閱
                                        match spawn_stage_job(dir) {
                                            Ok(task) => stage_job = Some((dir.to_path_buf(), task)),
                                            Err(msg) => *error = Some(msg),
                                        }
                                    } else {
                                        match review_package_install(
                                            opts,
                                            &wasm_host,
                                            dir,
                                            &user_packages_dir,
                                            &registry,
                                        ) {
                                            Ok((job, summary)) => {
                                                pending_install = Some((job, summary.name.clone()));
                                                *consent = Some(summary);
                                            }
                                            Err(msg) => *error = Some(msg),
                                        }
                                    }
                                    false
                                }
                                ManagerHostEvent::ConfirmInstall { install, error } => {
                                    if let Some((job, name)) = pending_install.take() {
                                        if install && host_task.is_none() {
                                            match spawn_install_job(job, &name) {
                                                Ok(task) => host_task = Some(task),
                                                Err(msg) => *error = Some(msg),
                                            }
                                        } else {
                                            tracing::info!(
                                                id = %job.widget_id,
                                                "使用者取消授權，已中止安裝第三方小工具套件"
                                            );
                                        }
                                    }
                                    false
                                }
                                ManagerHostEvent::DismissWelcome => {
                                    persisted.welcome_pending = false;
                                    save_status::check_layout(persist::save_layout_debounced(
                                        &layout_path,
                                        &persisted,
                                    ));
                                    release_first_run_network(
                                        &mut widgets,
                                        &configs_dir,
                                        &weather_tx,
                                    );
                                    false
                                }
                                ManagerHostEvent::DismissRecoveryNotice => {
                                    crash_recovery::dismiss_notice();
                                    false
                                }
                                ManagerHostEvent::OpenCrashReports { error } => {
                                    let dir = default_crash_dir();
                                    if !open_folder_in_explorer(&dir) {
                                        *error = Some("目前沒有可開啟的當機報告".to_string());
                                    }
                                    false
                                }
                                ManagerHostEvent::ExitSafeMode => {
                                    crash_recovery::exit_safe_mode();
                                    if let Some(ref mut preview) = drop_preview {
                                        preview.hide();
                                    }
                                    reload_and_rebuild(
                                        SpawnContext {
                                            gpu: &gpu,
                                            wasm_host: &wasm_host,
                                            desktop_owner,
                                            opts,
                                            configs_dir: &configs_dir,
                                        },
                                        &mut InstalledApplyState {
                                            registry: &mut registry,
                                            persisted: &mut persisted,
                                            active_specs: &mut active_specs,
                                            widgets: &mut widgets,
                                            widget_notes: &mut widget_notes,
                                            worker: &mut worker,
                                            last_telemetry_ts: &mut last_telemetry_ts,
                                        },
                                        &InstalledApplyEnv {
                                            monitors: &monitors,
                                            desktop_icons: &desktop_icons,
                                            monitor_fp: &monitor_fp,
                                            layout_path: &layout_path,
                                            weather_tx: &weather_tx,
                                            locked,
                                            hidden_all,
                                            held: gallery_drop.held(),
                                        },
                                    );
                                    false
                                }
                                ManagerHostEvent::AskUninstallFacts { widget_id, facts } => {
                                    *facts =
                                        own_data::uninstall_facts(&data_dir, widget_id, &|id| {
                                            is_removed(&persisted, id)
                                        });
                                    false
                                }
                                ManagerHostEvent::IdleWait { wait_ms, paused } => {
                                    // 管理中心閒置時只等到桌面的下一個期限（`FP-11`）
                                    let now = Instant::now();
                                    *paused = hidden_all || away.any();
                                    let desk_paused = *paused || last_suspended;
                                    // 只有全螢幕時 `DesktopTick` 仍執行情境的維護：情境期限只依 `*paused` 過濾
                                    let scenes_due =
                                        (!*paused).then(|| scenes.next_due(now)).flatten();
                                    let desk = wake_plan::desktop_inputs(
                                        now,
                                        desk_paused,
                                        worker.paces_ui_thread(),
                                        &mut widgets,
                                        stack_toast.toast.wait_ms(),
                                    );
                                    let mut inputs = desk.to_vec();
                                    inputs.push(WakeInput::always(
                                        removals.next_due(),
                                        WakeReason::Removal,
                                    ));
                                    inputs.push(WakeInput::always(
                                        thumb_host.as_ref().and_then(|th| {
                                            let wait = th
                                                .next_release_ms()?
                                                .saturating_sub(current_unix_ms());
                                            wake_plan::after_ms(now, u32::try_from(wait).ok())
                                        }),
                                        WakeReason::Removal,
                                    ));
                                    inputs.push(WakeInput::always(
                                        away.check_at(now),
                                        WakeReason::Presence,
                                    ));
                                    inputs.push(WakeInput::always(
                                        backdrop_sync.next_due(),
                                        WakeReason::Wallpaper,
                                    ));
                                    inputs.push(WakeInput::active(
                                        stack_save_due.map(|_| now),
                                        WakeReason::Stack,
                                    ));
                                    inputs.push(WakeInput::always(
                                        perf.as_ref().map(perf_report::PerfRecorder::end),
                                        WakeReason::RunDeadline,
                                    ));
                                    // 管理中心開著時同樣準時處理的其他期限：軟體更新（含下載進度與「N 分鐘前」）、
                                    // 情境、通知排程與合併寫檔（`DesktopTick` 與更新列每輪都會處理）
                                    inputs.push(WakeInput::always(
                                        updates.next_due(now, true),
                                        WakeReason::Update,
                                    ));
                                    inputs.push(WakeInput::always(
                                        store
                                            .due_in(current_unix_ms() / 1000)
                                            .map(|wait| now + wait),
                                        WakeReason::Update,
                                    ));
                                    inputs.push(WakeInput::always(scenes_due, WakeReason::Scenes));
                                    inputs.push(WakeInput::always(
                                        wake_plan::after_ms(now, vd_guard.wait_ms(now))
                                            .filter(|_| !*paused),
                                        WakeReason::VirtualDesktop,
                                    ));
                                    inputs.push(WakeInput::always(
                                        wake_plan::after_ms(
                                            now,
                                            notifier.wait_ms(current_unix_ms()),
                                        ),
                                        WakeReason::Notification,
                                    ));
                                    *wait_ms = wake_plan::next_wait(now, desk_paused, &inputs)
                                        .map(|(wait, _)| wake_plan::wait_ms(Some(wait)));
                                    false
                                }
                                ManagerHostEvent::BackdropSignature(signature) => {
                                    *signature =
                                        wallpaper.as_ref().map_or(0, WallpaperBlurCache::signature);
                                    false
                                }
                                ManagerHostEvent::ExitPending(pending) => {
                                    // 已交給更新程式（`FP-24`）時同樣立即關閉，讓宿主寫入資料並結束
                                    *pending = gpu_lost.is_some()
                                        || updates.exit_requested()
                                        || tray
                                            .as_ref()
                                            .is_some_and(SystemTrayHost::has_pending_exit)
                                        || perf
                                            .as_ref()
                                            .is_some_and(|p| p.finished(Instant::now()));
                                    false
                                }
                                ManagerHostEvent::OpenLogFolder { error } => {
                                    let dir = logging::default_log_dir();
                                    if !open_folder_in_explorer(&dir) {
                                        *error =
                                            Some(format!("日誌資料夾尚未建立：{}", dir.display()));
                                    }
                                    false
                                }
                                ManagerHostEvent::OpenStartupSettings => {
                                    if !open_windows_startup_settings() {
                                        tracing::warn!("無法開啟 Windows 啟動設定");
                                    }
                                    false
                                }
                                ManagerHostEvent::SetNotifications { widget_id, enabled } => {
                                    notifier.set_enabled(widget_id, enabled);
                                    false
                                }
                                ManagerHostEvent::OpenNotificationSettings => {
                                    if !deskkit_desktop::open_windows_notification_settings() {
                                        tracing::warn!("無法開啟 Windows 通知設定");
                                    }
                                    false
                                }
                                ManagerHostEvent::SystemAppearance {
                                    light,
                                    high_contrast,
                                } => {
                                    *light = is_system_light_theme();
                                    *high_contrast = is_system_high_contrast();
                                    // 強調色、動畫效果與文字大小（`FP-23`）一併重讀
                                    deskkit_desktop::refresh_system_prefs();
                                    backdrop_sync.follow_transparency(&mut widgets);
                                    // 顯示中的堆疊復原提示換材質與強調色（與系統匣的系統設定變更相同）
                                    stack_toast.toast.refresh_system_colors();
                                    // 管理中心開啟期間主迴圈暫停：桌面小工具在這裡同步切換主題
                                    let next = effective_theme(opts, &persisted);
                                    if next != active_theme {
                                        active_theme = next;
                                        invalidate_all_widgets(&mut widgets);
                                    }
                                    false
                                }
                                ManagerHostEvent::RetryWidget(id)
                                | ManagerHostEvent::UndoRemoval(id) => {
                                    let is_retry = matches!(ev, ManagerHostEvent::RetryWidget(_));
                                    if is_retry {
                                        // 安全模式中的「載入」：逐一允許這個第三方小工具（內建的本來就不暫停）
                                        if is_user_installed(&registry, id)
                                            && crash_recovery::safe_mode_blocks(id)
                                        {
                                            crash_recovery::allow_in_safe_mode(id);
                                        }
                                        // 重新讀取信任紀錄並丟棄快取的程式碼，再重新嘗試載入
                                        wasm_host.set_trusted_artifacts(load_host_trust(opts));
                                        wasm_host.evict_widget(id);
                                    } else if let Some(removed) =
                                        removed_instance.take_if(|removed| removed.key() == id)
                                    {
                                        removed.restore(&mut persisted, &monitor_fp);
                                    } else if let Some(key) = deskkit_common::InstanceKey::parse(id)
                                        .filter(|k| !k.is_primary())
                                    {
                                        // 復原移除的額外實例：設定與資料仍在，重新啟用即可
                                        let key = key.to_string();
                                        if !persisted.enabled_widgets.contains(&key)
                                            && instance_count_of(
                                                &persisted,
                                                deskkit_common::package_of(&key),
                                            ) < usize::from(
                                                deskkit_common::MAX_INSTANCES_PER_WIDGET,
                                            )
                                        {
                                            persisted.enabled_widgets.push(key);
                                        }
                                    } else {
                                        let Some(item) = removals.take(id) else {
                                            return false;
                                        };
                                        if !removal::restore_removal(&item, &removal_paths) {
                                            return false;
                                        }
                                        undo_removal_in_layout(&mut persisted, &item, &monitor_fp);
                                        if let Err(err) = own_data::keep(&data_dir, id) {
                                            tracing::warn!(id = %id, error = %err, "取消刪除小工具資料的紀錄失敗");
                                        }
                                        // 復原立即落盤：之後當機也不會被當成仍要刪除
                                        save_status::check_layout(persist::save_layout_now(
                                            &layout_path,
                                            &persisted,
                                        ));
                                    }
                                    if let Some(ref mut preview) = drop_preview {
                                        preview.hide();
                                    }
                                    reload_and_rebuild(
                                        SpawnContext {
                                            gpu: &gpu,
                                            wasm_host: &wasm_host,
                                            desktop_owner,
                                            opts,
                                            configs_dir: &configs_dir,
                                        },
                                        &mut InstalledApplyState {
                                            registry: &mut registry,
                                            persisted: &mut persisted,
                                            active_specs: &mut active_specs,
                                            widgets: &mut widgets,
                                            widget_notes: &mut widget_notes,
                                            worker: &mut worker,
                                            last_telemetry_ts: &mut last_telemetry_ts,
                                        },
                                        &InstalledApplyEnv {
                                            monitors: &monitors,
                                            desktop_icons: &desktop_icons,
                                            monitor_fp: &monitor_fp,
                                            layout_path: &layout_path,
                                            weather_tx: &weather_tx,
                                            locked,
                                            hidden_all,
                                            held: gallery_drop.held(),
                                        },
                                    );
                                    false
                                }
                                ManagerHostEvent::QueryStacks(seen, slot) => {
                                    // 有尚未套用的變更（含換成員中）時不回報：面板保留自己剛做的變更；
                                    // 清單沒變（版本相同）時不複製內容
                                    if !stack_ops.has_pending()
                                        && widgets.iter().all(|w| w.stack.request.is_none())
                                    {
                                        *slot = stack_desktop::manager_stacks_update(
                                            &registry,
                                            (&persisted, &configs_dir),
                                            &widget_notes,
                                            &mut stack_ops,
                                            seen,
                                        );
                                    }
                                    false
                                }
                                ManagerHostEvent::QueryScenes(seen, slot) => {
                                    *slot = scenes.view(seen);
                                    false
                                }
                                ManagerHostEvent::SceneCommand(cmd) => {
                                    // 下一個 `DesktopTick` 於桌面維護中處理（需要桌面狀態）
                                    scenes.enqueue(cmd);
                                    true
                                }
                                ManagerHostEvent::QueryAccounts(seen, slot) => {
                                    let env = accounts::AccountEnv {
                                        widgets: &widgets,
                                        registry: &registry,
                                        configs_dir: &configs_dir,
                                        tx: &weather_tx,
                                    };
                                    *slot = account_desk.query(seen, &env);
                                    false
                                }
                                ManagerHostEvent::QueryHome(seen, slot) => {
                                    let installed = registry.get(home_host::PACKAGE).is_some();
                                    *slot = home_host::query(installed, seen, &configs_dir);
                                    false
                                }
                                ManagerHostEvent::HomeCommand(command, problem) => {
                                    *problem = home_host::command(command);
                                    true
                                }
                                ManagerHostEvent::QueryHostOptions(seen, slot) => {
                                    let notes = deskkit_telemetry::wireless_notes();
                                    *slot = option_desk.query(
                                        seen,
                                        &worker.latest_snapshot(),
                                        notes,
                                        home_host::options(),
                                    );
                                    false
                                }
                                ManagerHostEvent::AccountCommand(command) => {
                                    let env = accounts::AccountEnv {
                                        widgets: &widgets,
                                        registry: &registry,
                                        configs_dir: &configs_dir,
                                        tx: &weather_tx,
                                    };
                                    account_desk.command(&command, &env);
                                    accounts::apply_cleared(&mut widgets);
                                    true
                                }
                                ManagerHostEvent::QueryNotes(notes) => {
                                    notes.clone_from(&widget_notes);
                                    for id in safe_mode_skipped_ids(&registry, &persisted) {
                                        notes.insert(id.to_string(), NOTE_SAFE_MODE.to_string());
                                    }
                                    for key in &persisted.enabled_widgets {
                                        let package = deskkit_common::package_of(key);
                                        if let Some(reason) = store_desk::blocked_reason(package) {
                                            notes.insert(key.clone(), reason);
                                        }
                                    }
                                    let now = Instant::now();
                                    for w in &widgets {
                                        if let Some(note) =
                                            runtime_status_note(w.sandbox.circuit_breaker(), now)
                                        {
                                            notes.entry(w.id().to_string()).or_insert(note);
                                        }
                                    }
                                    for (key, position, total) in
                                        stacked_out_of_view(&persisted, &widgets)
                                    {
                                        notes
                                            .entry(key.clone())
                                            .or_insert_with(|| in_stack_note(position, total));
                                    }
                                    false
                                }
                                ManagerHostEvent::SetAutostart { enable, result } => {
                                    *result = Some(toggle_autostart(enable));
                                    false
                                }
                                ManagerHostEvent::ExportDiagnostics { dir, error } => {
                                    if host_task.is_none() {
                                        let report = build_diagnostics_report(
                                            &registry,
                                            &widget_notes,
                                            os_build,
                                        );
                                        match start_diagnostics_export(report, dir.to_path_buf()) {
                                            Ok(task) => host_task = Some(task),
                                            Err(msg) => *error = Some(msg),
                                        }
                                    }
                                    false
                                }
                                ManagerHostEvent::PollTask(status) => {
                                    if let Some(stage_status) = poll_stage_job(
                                        &mut stage_job,
                                        &mut staged_ready,
                                        &mut review_ready,
                                    ) {
                                        *status = stage_status;
                                        return false;
                                    }
                                    let Some(done) = poll_host_task(&mut host_task) else {
                                        *status = match host_task.as_ref() {
                                            Some(task) => {
                                                ManagerTaskStatus::Running(task.label().to_string())
                                            }
                                            // 沒有背景工作時，順便提示一次儲存失敗
                                            None => save_status::take_message()
                                                .or_else(|| {
                                                    save_status::take_notice().map(str::to_string)
                                                })
                                                .map_or(ManagerTaskStatus::Idle, |message| {
                                                    ManagerTaskStatus::Finished {
                                                        message,
                                                        packages_changed: false,
                                                    }
                                                }),
                                        };
                                        return false;
                                    };
                                    let ctx = SpawnContext {
                                        gpu: &gpu,
                                        wasm_host: &wasm_host,
                                        desktop_owner,
                                        opts,
                                        configs_dir: &configs_dir,
                                    };
                                    if let Some(ref mut preview) = drop_preview {
                                        preview.hide();
                                    }
                                    let done = finalize_downloaded_font(
                                        done,
                                        &gpu,
                                        &fonts_root,
                                        &persisted,
                                        &mut paint_resources,
                                        &mut desktop_fonts_loaded,
                                        &mut widgets,
                                        thumb_host.as_mut(),
                                    );
                                    note_store_install(&mut store, &done);
                                    let apply = done.apply_with();
                                    *status = finish_host_task(&done, |widget_id| {
                                        apply(
                                            ctx,
                                            widget_id,
                                            &mut InstalledApplyState {
                                                registry: &mut registry,
                                                persisted: &mut persisted,
                                                active_specs: &mut active_specs,
                                                widgets: &mut widgets,
                                                widget_notes: &mut widget_notes,
                                                worker: &mut worker,
                                                last_telemetry_ts: &mut last_telemetry_ts,
                                            },
                                            &InstalledApplyEnv {
                                                monitors: &monitors,
                                                desktop_icons: &desktop_icons,
                                                monitor_fp: &monitor_fp,
                                                layout_path: &layout_path,
                                                weather_tx: &weather_tx,
                                                locked,
                                                hidden_all,
                                                held: gallery_drop.held(),
                                            },
                                        );
                                    });
                                    false
                                }
                                ManagerHostEvent::CommunityCommand(command) => {
                                    store.command(command, current_unix_ms() / 1000);
                                    false
                                }
                                ManagerHostEvent::QueryCommunity {
                                    known,
                                    visible,
                                    fresh,
                                } => {
                                    let now = current_unix_ms() / 1000;
                                    store.tick(now);
                                    pump_store_install(
                                        &mut store,
                                        &mut host_task,
                                        (opts, &wasm_host),
                                        &user_packages_dir,
                                        &registry,
                                    );
                                    if store.sync_blocked(&registry, &cached_file_sha256) {
                                        reload_and_rebuild(
                                            SpawnContext {
                                                gpu: &gpu,
                                                wasm_host: &wasm_host,
                                                desktop_owner,
                                                opts,
                                                configs_dir: &configs_dir,
                                            },
                                            &mut InstalledApplyState {
                                                registry: &mut registry,
                                                persisted: &mut persisted,
                                                active_specs: &mut active_specs,
                                                widgets: &mut widgets,
                                                widget_notes: &mut widget_notes,
                                                worker: &mut worker,
                                                last_telemetry_ts: &mut last_telemetry_ts,
                                            },
                                            &InstalledApplyEnv {
                                                monitors: &monitors,
                                                desktop_icons: &desktop_icons,
                                                monitor_fp: &monitor_fp,
                                                layout_path: &layout_path,
                                                weather_tx: &weather_tx,
                                                locked,
                                                hidden_all,
                                                held: gallery_drop.held(),
                                            },
                                        );
                                        manager_link.refresh();
                                    }
                                    *fresh = store.query(known, visible, &registry, now);
                                    false
                                }
                                ManagerHostEvent::RenderThumbnail(request) => {
                                    if store.render(request) {
                                        return false;
                                    }
                                    render_live_thumbnail(
                                        &mut thumb_host,
                                        (&gpu, &wasm_host, wallpaper.as_ref()),
                                        (&registry, &worker, &widgets),
                                        &configs_dir,
                                        request,
                                    );
                                    false
                                }
                                ManagerHostEvent::GalleryDrag { input, view } => {
                                    if matches!(input, deskkit_render::ManagerDragInput::Start(_)) {
                                        // 以目前的螢幕與圖示決定落點；螢幕組合改變時小工具還沒重排，先不能拖
                                        let fresh = usable_monitors();
                                        if compute_topology_fingerprint(&fresh) != monitor_fp {
                                            view.notice = Some(
                                                gallery_drop::NOTE_DISPLAY_CHANGED.to_string(),
                                            );
                                            return false;
                                        }
                                        monitors = fresh;
                                        icon_watcher.request_refresh();
                                    }
                                    let occupied = occupied_rects(&widgets, None);
                                    *view = gallery_drop.on_input(
                                        input,
                                        gallery_drop::clock_ms(process_started),
                                        &gallery_drop::Surroundings {
                                            monitors: &monitors,
                                            occupied: &occupied,
                                            desktop_icons: &desktop_icons,
                                            reduce_motion:
                                                deskkit_common::system_prefs::reduce_motion(),
                                        },
                                        &mut gallery_drop::WindowLayer {
                                            ghost: &mut gallery_ghost,
                                            preview: drop_preview.as_mut(),
                                        },
                                    );
                                    gallery_drop::show_revealed(
                                        &mut gallery_drop,
                                        &widgets,
                                        hidden_all,
                                    );
                                    false
                                }
                                ManagerHostEvent::ThumbnailsSettled(stats) => {
                                    let private_now = sample_process_health().private_bytes;
                                    log_thumbnail_stats(
                                        &stats,
                                        thumb_host.as_ref(),
                                        private_at_open,
                                        private_now,
                                    );
                                    false
                                }
                                ManagerHostEvent::ImportFont { path, outcome } => {
                                    match deskkit_common::import_font_file(path, &fonts_root) {
                                        Ok(entry)
                                            if font_file_loads_in_directwrite(
                                                &gpu,
                                                &fonts_root.join(&entry.file_name),
                                                &entry.family_name,
                                            ) =>
                                        {
                                            if let Some(th) = thumb_host.as_mut() {
                                                th.reload_custom_fonts(&imported_font_paths(
                                                    &fonts_root,
                                                ));
                                            }
                                            desktop_fonts_loaded = None;
                                            sync_desktop_fonts(
                                                &fonts_root,
                                                &persisted,
                                                &mut paint_resources,
                                                &mut desktop_fonts_loaded,
                                                &mut widgets,
                                            );
                                            *outcome = Some(Ok(entry));
                                        }
                                        Ok(entry) => {
                                            // 通過檔頭檢查但 DirectWrite 無法使用：移除，不讓介面誤報「已套用」
                                            let _ = deskkit_common::remove_imported_font(
                                                &fonts_root,
                                                &entry.file_name,
                                            );
                                            *outcome = Some(Err(
                                                "Windows 無法讀取這個字型檔，它可能已損毀或不是完整的字型。"
                                                    .to_string(),
                                            ));
                                        }
                                        Err(err) => {
                                            *outcome = Some(Err(err.to_string()));
                                        }
                                    }
                                    false
                                }
                                ManagerHostEvent::RemoveFont { file_name, removed } => {
                                    if matches!(
                                        deskkit_common::stage_remove_imported_font(
                                            &fonts_root,
                                            file_name,
                                        ),
                                        Ok(true)
                                    ) {
                                        if let Some(th) = thumb_host.as_mut() {
                                            th.reload_custom_fonts(&imported_font_paths(
                                                &fonts_root,
                                            ));
                                        }
                                        desktop_fonts_loaded = None;
                                        sync_desktop_fonts(
                                            &fonts_root,
                                            &persisted,
                                            &mut paint_resources,
                                            &mut desktop_fonts_loaded,
                                            &mut widgets,
                                        );
                                        *removed = true;
                                    }
                                    false
                                }
                                ManagerHostEvent::UndoRemoveFont {
                                    file_name,
                                    restored,
                                } => {
                                    if matches!(
                                        deskkit_common::restore_removed_font(
                                            &fonts_root,
                                            file_name,
                                        ),
                                        Ok(true)
                                    ) {
                                        if let Some(th) = thumb_host.as_mut() {
                                            th.reload_custom_fonts(&imported_font_paths(
                                                &fonts_root,
                                            ));
                                        }
                                        desktop_fonts_loaded = None;
                                        sync_desktop_fonts(
                                            &fonts_root,
                                            &persisted,
                                            &mut paint_resources,
                                            &mut desktop_fonts_loaded,
                                            &mut widgets,
                                        );
                                        *restored = true;
                                    }
                                    false
                                }
                                ManagerHostEvent::UndoResetLayout => {
                                    if let Some((saved_fp, saved)) = pre_reset_snapshot.take() {
                                        stack_desktop::move_cards_back(
                                            &gpu,
                                            &mut widgets,
                                            &persisted.smart_stacks,
                                            &monitors,
                                            &saved,
                                        );
                                        if saved_fp != monitor_fp {
                                            // 重設之後換過螢幕：舊位置可能在畫面外，依現在的螢幕調整
                                            let evicted = adapt_widgets_to_monitors(
                                                &gpu,
                                                &mut widgets,
                                                &monitors,
                                                &desktop_icons,
                                            );
                                            merge_widget_notes(
                                                &mut widget_notes,
                                                evicted,
                                                &widgets,
                                                &active_specs,
                                            );
                                        }
                                        sync_all_widget_exclusions(&mut widgets, &desktop_icons);
                                        persist_widget_positions(
                                            &layout_path,
                                            &mut persisted,
                                            &monitor_fp,
                                            &widgets,
                                            &monitors,
                                        );
                                    }
                                    false
                                }
                                ManagerHostEvent::OpenExternalUrl(url) => {
                                    let _ = open_safe_external_uri(url);
                                    false
                                }
                                ManagerHostEvent::DownloadRecommendedFont { index, started } => {
                                    if host_task.is_some() {
                                        *started =
                                            Err("目前已有背景工作進行中，請稍候完成後再試"
                                                .to_string());
                                        return false;
                                    }
                                    let Some(rec) =
                                        deskkit_common::RECOMMENDED_OPEN_SOURCE_FONTS.get(index)
                                    else {
                                        *started = Err("找不到指定的開源字型項目".to_string());
                                        return false;
                                    };
                                    let Some(dl) = rec.direct_download else {
                                        let _ = open_safe_external_uri(rec.download_url);
                                        *started = Err(format!(
                                            "已在瀏覽器開啟「{}」官方下載頁",
                                            rec.display_name
                                        ));
                                        return false;
                                    };
                                    let fonts_dir_bg = fonts_root.clone();
                                    let label = format!("正在下載並校驗「{}」…", rec.display_name);
                                    let max_bytes =
                                        usize::try_from(deskkit_common::MAX_FONT_FILE_BYTES)
                                            .unwrap_or(32 * 1024 * 1024);
                                    match BackgroundTask::spawn(
                                        "deskkit-font-dl",
                                        label,
                                        move || {
                                            let bytes =
                                                deskkit_connect::http::download_https_bytes(
                                                    dl.url, max_bytes,
                                                )?;
                                            deskkit_common::verify_and_import_font_bytes(
                                                &fonts_dir_bg,
                                                dl.file_name,
                                                &bytes,
                                                Some(dl.sha256),
                                            )
                                            .map_err(|e| e.to_string())
                                        },
                                    ) {
                                        Ok(task) => {
                                            host_task = Some(HostTask::DownloadFont(task));
                                            *started = Ok(());
                                        }
                                        Err(err) => {
                                            tracing::warn!(error = %err, "無法啟動背景字型下載工作");
                                            *started =
                                                Err("系統資源不足，無法啟動字型下載。請稍後再試。"
                                                    .to_string());
                                        }
                                    }
                                    false
                                }
                                ManagerHostEvent::TonePreview {
                                    global,
                                    widget_override,
                                } => {
                                    // 滑桿拖曳期間純記憶體即時重繪：零磁碟讀寫、零 fsync、零 WASM on_config_changed
                                    persisted.widget_tone = global.sanitized();
                                    if let Some((wid, ov)) = widget_override {
                                        match ov {
                                            Some(tone) => {
                                                persisted
                                                    .widget_tones
                                                    .insert(wid, tone.sanitized());
                                            }
                                            None => {
                                                persisted.widget_tones.remove(&wid);
                                            }
                                        }
                                    }
                                    let mut any_dirty = false;
                                    for w in &mut widgets {
                                        let next_tone = persisted.effective_tone_for(w.id());
                                        if w.tone != next_tone {
                                            w.tone = next_tone;
                                            any_dirty = true;
                                        }
                                    }
                                    if any_dirty && !hidden_all {
                                        dummy_w.clear();
                                        dummy_d.clear();
                                        let _ = render_dirty_widgets(
                                            &gpu,
                                            &mut paint_resources,
                                            &mut widgets,
                                            wallpaper.as_ref(),
                                            active_theme,
                                            current_unix_ms(),
                                            &mut dummy_w,
                                            &mut dummy_d,
                                        );
                                    }
                                    false
                                }
                                ManagerHostEvent::LiveChange(res) => {
                                    // 「堆疊」群組的變更（`FP-70`）：與右鍵選單走同一個佇列，桌面靜止後依序套用
                                    for edit in &res.stack_edits {
                                        stack_ops.push(QueuedStackOp::Manager(edit.clone()));
                                    }
                                    // A. 移除或安裝內建套件並重新探索註冊表（安裝改由同意面板的 ConfirmInstall 開始）
                                    let mut packages_reloaded = false;
                                    for un_id in &res.uninstall_widget_ids {
                                        // 使用者安裝的套件：先把套件目錄改名暫存（可復原，逾時才刪除）；
                                        // 內建套件：檔案隨主程式發行，改記入隱藏清單（可重新安裝）。
                                        // 兩者都做，移除後才不會退回內建版本
                                        wasm_host.evict_widget(un_id);
                                        // 之後的「復原」是還原整個套件
                                        removed_instance = None;
                                        match stage_package_removal(un_id, &user_packages_dir) {
                                            Ok(staged) => {
                                                removals.push(record_removal(
                                                    &mut persisted,
                                                    un_id,
                                                    staged,
                                                    &monitor_fp,
                                                ));
                                                if !staged {
                                                    if un_id == home_host::PACKAGE {
                                                        home_host::uninstalled();
                                                    }
                                                    own_data::note_removed(&data_dir, un_id);
                                                    // 立即落盤：之後當機仍照使用者確認過的刪除
                                                    save_status::check_layout(
                                                        persist::save_layout_now(
                                                            &layout_path,
                                                            &persisted,
                                                        ),
                                                    );
                                                }
                                                tracing::info!(
                                                    id = %un_id,
                                                    staged,
                                                    "已移除小工具套件（可在 20 秒內復原）"
                                                );
                                                packages_reloaded = true;
                                            }
                                            Err(err) => {
                                                tracing::warn!(
                                                    id = %un_id,
                                                    error = %err,
                                                    "移除小工具套件失敗"
                                                );
                                            }
                                        }
                                    }
                                    for id in &res.install_bundled_ids {
                                        // 還在復原時限內：資料留著，但不能再復原（否則會多放一次卡片）。
                                        // 時限已過卻沒刪完的，趁現在刪完；仍刪不掉就先不安裝，
                                        // 說好要刪的資料不能再出現或送出
                                        if !removals.forget_unstaged(id)
                                            && !own_data::ready_to_reinstall(&data_dir, id, &|id| {
                                                is_removed(&persisted, id)
                                            })
                                        {
                                            save_status::record_message(own_data::reinstall_text(
                                                &bundled_name(&search_dirs, id),
                                            ));
                                            continue;
                                        }
                                        if let Err(err) = own_data::keep(&data_dir, id) {
                                            tracing::warn!(id = %id, error = %err, "取消刪除小工具資料的紀錄失敗");
                                        }
                                        packages_reloaded |=
                                            install_bundled(&mut persisted, &registry, id);
                                    }
                                    if packages_reloaded {
                                        registry = persisted.discover_packages(
                                            &resolve_package_search_dirs(
                                                opts.packages_dir.as_deref(),
                                            ),
                                        );
                                    }

                                    // B. 即時寫入各小工具獨立設定檔（configs/<widget-id>.toml）
                                    persisted.theme = res.theme;
                                    persisted.theme_follows_system = res.theme_follows_system;
                                    active_theme = effective_theme(opts, &persisted);
                                    locked = res.locked;
                                    hidden_all = res.hidden_all;
                                    sonoma_fade = res.sonoma_fade;
                                    persisted.locked = locked;
                                    persisted.sonoma_fade = sonoma_fade;
                                    persisted.accent_follows_system = res.accent_follows_system;
                                    deskkit_common::system_prefs::set_accent_follows_system(
                                        res.accent_follows_system,
                                    );
                                    // 「強調色」切換：顯示中的堆疊復原提示的「復原」立即換色
                                    stack_toast.toast.refresh_system_colors();
                                    persisted.widget_tone = res.widget_tone.sanitized();
                                    persisted.widget_font =
                                        deskkit_common::sanitize_font_family(&res.widget_font);
                                    if let Some((w, h)) = res.window_size_dip {
                                        persisted.manager_window_dip = Some([w, h]);
                                    }
                                    persisted.manager_shelf_size = Some(res.shelf_size);
                                    persisted.update_rate = res.update_rate;
                                    worker.set_rate(res.update_rate);
                                    shared_settings::apply(
                                        &res.shared_settings,
                                        &mut persisted,
                                        &worker,
                                    );
                                    persisted
                                        .custom_categories
                                        .clone_from(&res.custom_categories);
                                    let previously_enabled =
                                        std::mem::take(&mut persisted.enabled_widgets);
                                    for wu in &res.widgets {
                                        apply_widget_update(
                                            &mut persisted,
                                            wu,
                                            &res.uninstall_widget_ids,
                                            &previously_enabled,
                                            &registry,
                                            &configs_dir,
                                        );
                                    }
                                    keep_unmigrated_widgets(
                                        &mut persisted,
                                        &previously_enabled,
                                        &registry,
                                    );
                                    if let Some(removed) = RemovedInstance::find(
                                        &previously_enabled,
                                        &persisted,
                                        &res.uninstall_widget_ids,
                                        &monitor_fp,
                                    ) {
                                        removed_instance = Some(removed);
                                    }
                                    // 新增實例可能重用序號並清除舊資料：先釋放停用的暫存成員（寫回 KV
                                    // 發生在清除之前，舊資料不會復活）
                                    release_orphan_parked(
                                        &registry,
                                        &persisted,
                                        &mut widgets,
                                        false,
                                    );
                                    if !res.add_instances.is_empty() {
                                        // 卡片上剛打的待辦等內容可能還沒寫入磁碟：先寫出再複製檔案
                                        flush_widget_storage(&mut widgets);
                                        let adder = InstanceAdder {
                                            registry: &registry,
                                            paths: &removal_paths,
                                            reserved: reserved_keys(
                                                &persisted,
                                                &scenes,
                                                &data_dir,
                                                &removal_paths,
                                            ),
                                        };
                                        for add in &res.add_instances {
                                            let _ = adder.add(&mut persisted, add);
                                        }
                                    }
                                    // 剛從小工具庫拖到桌面：新實例放在放開的位置
                                    // （沿用保留的小工具時也是，不回到它以前的位置）
                                    gallery_drop.place_new_instance(
                                        &mut persisted,
                                        &previously_enabled,
                                        &monitor_fp,
                                    );
                                    // 清理指向已刪除自訂類別的殘留覆寫（含暫時未載入套件）
                                    deskkit_common::sanitize_categories(
                                        &mut persisted.custom_categories,
                                        &mut persisted.widget_categories,
                                    );
                                    persisted.sanitize_fonts();
                                    // 全域／單一小工具字型改變時，常駐程序只載入被引用的字型檔
                                    sync_desktop_fonts(
                                        &fonts_root,
                                        &persisted,
                                        &mut paint_resources,
                                        &mut desktop_fonts_loaded,
                                        &mut widgets,
                                    );

                                    // C. 若啟用清單、卡片尺寸或套件版本改變，立即熱重載實例
                                    let next_specs =
                                        resolve_active_packages(&registry, &mut persisted);
                                    for w in &mut widgets {
                                        w.stack.stale = true;
                                    }
                                    // 重建（可能為同一實例建立新沙盒、清除資料）之前，先釋放已不屬於
                                    // 同一堆疊的暫存成員：同一個實例鍵同時只有一個活沙盒
                                    release_orphan_parked(
                                        &registry,
                                        &persisted,
                                        &mut widgets,
                                        packages_reloaded,
                                    );
                                    // 以實例鍵比對、不看順序：堆疊換成員是原地替換，順序可能與啟用清單不同
                                    let specs_changed = packages_reloaded
                                        || next_specs.len() != active_specs.len()
                                        || next_specs.iter().any(|a| {
                                            !active_specs.iter().any(|b| {
                                                a.2 == b.2
                                                    && a.0.version() == b.0.version()
                                                    && a.1 == b.1
                                            })
                                        });

                                    if specs_changed {
                                        if let Some(ref mut preview) = drop_preview {
                                            preview.hide();
                                        }
                                        active_specs = next_specs;
                                        let saved = persisted
                                            .monitor_layouts
                                            .get(&monitor_fp)
                                            .map(Vec::as_slice);
                                        rebuild_widgets_for_specs(
                                            &worker,
                                            SpawnContext {
                                                gpu: &gpu,
                                                wasm_host: &wasm_host,
                                                desktop_owner,
                                                opts,
                                                configs_dir: &configs_dir,
                                            },
                                            &mut widgets,
                                            &active_specs,
                                            &monitors,
                                            &desktop_icons,
                                            saved,
                                            &persisted.dormant_placements,
                                            &mut widget_notes,
                                            &weather_tx,
                                        );
                                        gallery_drop::place_landed_widget(
                                            &gallery_drop,
                                            &mut widgets,
                                        );
                                        last_telemetry_ts = 0;
                                    } else {
                                        for w in &mut widgets {
                                            let is_cfg_dirty = res.widgets.iter().any(|wu| {
                                                wu.config_dirty && wu.widget_id == w.id()
                                            });
                                            if !is_cfg_dirty {
                                                continue;
                                            }
                                            // 保留執行期由宿主注入的鍵值（音訊裝置、即時天氣、帳號同步結果等）
                                            let fresh = refreshed_widget_config(w, &configs_dir);
                                            // 僅於設定實際變更時才跨 WASM 邊界呼叫 on_config_changed
                                            if fresh == w.config_values {
                                                continue;
                                            }
                                            let kv = serialize_config_kv(&fresh);
                                            let _ = w.sandbox.on_config_changed(&kv);
                                            w.next_wakeup_due_ms = 0;
                                            let cfg_actions = w.sandbox.take_host_actions();
                                            if !cfg_actions.is_empty() {
                                                let _ = dispatch_host_actions(
                                                    w,
                                                    &cfg_actions,
                                                    &configs_dir,
                                                    Some(&weather_tx),
                                                );
                                            }
                                            clear_reapplied_card_settings(
                                                &mut w.card_changed_settings,
                                                &w.config_values,
                                                &fresh,
                                            );
                                            w.config_values = fresh;
                                            w.restyled = Restyled::Settings;
                                            w.animator.note_user_change();
                                        }
                                        // 模式可能改變：只採集目前模式需要的頻道
                                        sync_telemetry_worker(&worker, &widgets);
                                    }

                                    // D. 立即執行小工具專屬動作
                                    if dispatch_manager_actions(
                                        &mut widgets,
                                        &res.triggered_actions,
                                        &configs_dir,
                                        Some(&weather_tx),
                                    ) {
                                        worker.trigger_refresh();
                                    }

                                    for w in &mut widgets {
                                        w.window.set_locked(locked);
                                        w.tone = persisted.effective_tone_for(w.id());
                                        w.font_family = persisted
                                            .effective_font_for(w.id())
                                            .map(str::to_string);
                                        if hidden_all {
                                            w.window.hide();
                                        } else if !gallery_drop.holds(w.id()) {
                                            w.window.show_no_activate();
                                        }
                                        // 拖曳分身到位的那一刻才換成真正的卡片：不再從頭淡入
                                        if gallery_drop.holds(w.id()) {
                                            w.animator.snap_to_full_opacity();
                                        }
                                        w.diff_cache = FrameDiffCache::default();
                                        w.dirty = true;
                                    }
                                    worker
                                        .set_suspended(hidden_all || away.any() || last_suspended);

                                    if res.reset_layout {
                                        pre_reset_snapshot = Some((
                                            monitor_fp.clone(),
                                            stack_desktop::card_spots(&widgets),
                                        ));
                                        // 與系統匣「重新排列」一致：暫時不在桌面上的小工具不保留舊位置
                                        persisted.monitor_layouts.remove(&monitor_fp);
                                        desktop_icons = icon_watcher
                                            .refresh_blocking(USER_ACTION_ICON_QUERY_TIMEOUT)
                                            .0;
                                        let evicted = relayout_widgets_multi_monitor(
                                            &gpu,
                                            &mut widgets,
                                            &monitors,
                                            &desktop_icons,
                                        );
                                        merge_widget_notes(
                                            &mut widget_notes,
                                            evicted,
                                            &widgets,
                                            &active_specs,
                                        );
                                        sync_all_widget_exclusions(&mut widgets, &desktop_icons);
                                    }
                                    persist_widget_positions(
                                        &layout_path,
                                        &mut persisted,
                                        &monitor_fp,
                                        &widgets,
                                        &monitors,
                                    );
                                    if !hidden_all {
                                        dummy_w.clear();
                                        dummy_d.clear();
                                        let _ = render_dirty_widgets(
                                            &gpu,
                                            &mut paint_resources,
                                            &mut widgets,
                                            wallpaper.as_ref(),
                                            active_theme,
                                            current_unix_ms(),
                                            &mut dummy_w,
                                            &mut dummy_d,
                                        );
                                    }
                                    manager_link.synced(widget_menu_host::DeskNow {
                                        persisted: &persisted,
                                        locked,
                                        hidden_all,
                                    });
                                    false
                                }
                                ManagerHostEvent::CopyDeviceList(copied) => {
                                    *copied = device_options::copy_unknown();
                                    false
                                }
                                // 「關於」Popover 的「複製識別碼」：寫入系統剪貼簿
                                ManagerHostEvent::CopyToClipboard(text) => {
                                    let _ = write_clipboard_text(text.as_str());
                                    false
                                }
                            }
                        };

                        let mut layout_file_cb = scenes::pick_layout_file;
                        let callbacks = ManagerHostCallbacks {
                            pick_package_folder: &mut folder_cb,
                            pick_package_file: &mut package_file_cb,
                            pick_font_file: &mut font_file_cb,
                            pick_link_target: &mut link_target_cb,
                            pick_export_folder: &mut export_folder_cb,
                            pick_layout_file: &mut layout_file_cb,
                            on_event: &mut event_cb,
                        };
                        let final_res = show_manager_center(&gpu, &center_input, callbacks);
                        home_host::manager_closed();
                        if let Some(final_res) = final_res {
                            let window = final_res
                                .window_size_dip
                                .map_or(persisted.manager_window_dip, |(w, h)| Some([w, h]));
                            let chosen_size = Some(final_res.shelf_size);
                            if (persisted.manager_window_dip, persisted.manager_shelf_size)
                                != (window, chosen_size)
                            {
                                persisted.manager_window_dip = window;
                                persisted.manager_shelf_size = chosen_size;
                                if let Err(err) =
                                    persist::save_layout_debounced(&layout_path, &persisted)
                                {
                                    tracing::warn!(%err, "儲存管理中心的視窗大小與卡片尺寸失敗");
                                }
                            }
                        }
                        manager_reopen.wanted |= gpu_lost.is_some();
                        // 拖移不會留到管理中心關閉之後：收掉分身，剛放下的小工具立即顯示
                        {
                            let occupied = occupied_rects(&widgets, None);
                            gallery_drop.finish(
                                gallery_drop::clock_ms(process_started),
                                &gallery_drop::Surroundings {
                                    monitors: &monitors,
                                    occupied: &occupied,
                                    desktop_icons: &desktop_icons,
                                    reduce_motion: deskkit_common::system_prefs::reduce_motion(),
                                },
                                &mut gallery_drop::WindowLayer {
                                    ghost: &mut gallery_ghost,
                                    preview: drop_preview.as_mut(),
                                },
                            );
                            gallery_drop::show_revealed(&mut gallery_drop, &widgets, hidden_all);
                        }
                        drop(gallery_ghost.take());
                        // 管理中心關閉後清理所有已放棄復原的暫存移除字型檔（B5）
                        deskkit_common::purge_staged_removed_fonts(&fonts_root);
                        // 預覽的沙盒、離屏資源、走勢歷史與頻道租約在這裡釋放，
                        // 再整理堆積，讓 Private Bytes 回到開啟前的水準（`FP-15`）
                        if let Some(th) = thumb_host.take() {
                            let stats = th.stats();
                            drop(th);
                            wasm_host.release_preview_components();
                            sync_telemetry_worker(&worker, &widgets);
                            tracing::info!(
                                rendered = stats.rendered,
                                unchanged = stats.unchanged,
                                sandbox_loads = stats.sandbox_loads,
                                peak_live = stats.peak_live,
                                remaining_sandboxes = live_thumbs::live_sandbox_count(),
                                remaining_channels = live_thumbs::preview_channels().len(),
                                "小工具庫即時預覽已釋放"
                            );
                        }
                        store.manager_closed();
                        // 預覽圖用過的繪圖暫存也一併交還，不然會留在行程裡好一陣子
                        gpu.release_unused();
                        deskkit_desktop::health_monitor::compact_process_heap();
                        // 使用者已看過歡迎說明（關閉管理中心）：保留的連網同步照常送出
                        release_first_run_network(&mut widgets, &configs_dir, &weather_tx);
                        if let Some(ref mut preview) = drop_preview {
                            preview.hide();
                        }
                    }
                    TrayCommand::Quit | TrayCommand::QuitForMaintenance => {
                        // 只有使用者從系統匣按「結束」才在結束時安裝已下載的更新；登出、關機與
                        // 安裝腳本的 --quit 一律直接結束（`FP-24`）
                        let user_quit = host_lifecycle::quit_source(cmd)
                            .is_some_and(host_lifecycle::quit_may_install_update);
                        if user_quit && updates.install_on_exit() {
                            tracing::info!("結束 DeskKit 時安裝更新");
                        }
                        quit_requested = true;
                    }
                    // 已在上方轉為開啟管理中心
                    TrayCommand::InstallRequest | TrayCommand::OpenUpdates => {}
                    TrayCommand::SessionEnding => {
                        // 登出／關機詢問：在 WM_ENDSESSION 分派之前（下一次取訊息前）寫完所有資料；
                        // 登出可能被取消，所以繼續執行
                        tracing::info!("Windows 即將登出或關機：已寫入所有資料");
                        // 之後若來不及正常結束就被系統終止，下次啟動也不算意外結束
                        crash_recovery::mark_session_ending();
                        save_state_for_exit(
                            &mut widgets,
                            &mut removals,
                            &ExitSaveEnv {
                                removal_paths: &removal_paths,
                                search_dirs: &search_dirs,
                                layout_path: &layout_path,
                                monitor_fp: &monitor_fp,
                                monitors: &monitors,
                            },
                            &mut persisted,
                        );
                        scenes.capture_for_exit(&scenes::CaptureEnv {
                            persisted: &persisted,
                            monitor_fp: &monitor_fp,
                            monitors: &monitors,
                            widgets: &widgets,
                            registry: &registry,
                            configs_dir: &configs_dir,
                        });
                        notifier.flush();
                    }
                    // 其餘與管理中心開啟時的 `DesktopTick` 共用同一段
                    _ => match tray_commands::apply_desk_command(cmd, &mut desk_targets!(None)) {
                        Some(widget_menu_host::ManagerRequest::Settings(page)) => {
                            manager_focus = Some(page);
                            open_manager_on_start = true;
                            deskkit_desktop::runtime_loop::wake_ui_thread();
                        }
                        Some(widget_menu_host::ManagerRequest::Open) | None => {}
                    },
                }
            }
            // 管理中心開啟期間收到結束或登出（管理中心因此提早關閉）：指令留在佇列，
            // 但在下一次取訊息（可能分派 WM_ENDSESSION）之前先寫入所有資料
            if tray.as_ref().is_some_and(SystemTrayHost::has_pending_exit) {
                save_state_for_exit(
                    &mut widgets,
                    &mut removals,
                    &ExitSaveEnv {
                        removal_paths: &removal_paths,
                        search_dirs: &search_dirs,
                        layout_path: &layout_path,
                        monitor_fp: &monitor_fp,
                        monitors: &monitors,
                    },
                    &mut persisted,
                );
                scenes.capture_for_exit(&scenes::CaptureEnv {
                    persisted: &persisted,
                    monitor_fp: &monitor_fp,
                    monitors: &monitors,
                    widgets: &widgets,
                    registry: &registry,
                    configs_dir: &configs_dir,
                });
                notifier.flush();
            }
            if let Some(tray_host) = tray.as_mut() {
                tray_commands::sync_tray_menu(
                    tray_host,
                    (opts, &persisted),
                    (hidden_all, peeking, locked),
                    active_theme,
                    &mut scenes,
                    &mut tray_scene_rev,
                );
            }
        }
        if let Some(finish) = swap_finish.as_mut() {
            let keep = finish.poll(Instant::now(), || {
                let updates_dir = default_data_dir().join("updates");
                let install_dir = updater::current_install_dir();
                std::thread::spawn(move || {
                    updater::finish_after_ready(&updates_dir, install_dir.as_deref())
                })
            });
            if !keep {
                swap_finish = None;
            }
        }
        // 應用程式內更新（`FP-24`）：收背景結果、每天最多一次自動檢查；交給更新程式後結束
        match (updates.tick(), tray.as_mut()) {
            (Some(updater::UpdateEvent::Notify(title, body)), Some(tray_host)) => {
                // 點擊通知開啟「軟體更新」
                let _ = tray_host.show_update_notification(&title, &body);
            }
            (Some(updater::UpdateEvent::Restarting(title, body)), Some(tray_host)) => {
                let _ = tray_host.show_notification(&title, &body);
            }
            _ => {}
        }
        if updates.exit_requested() {
            quit_requested = true;
        }
        if quit_requested {
            break;
        }
        if cache_release.tick(hidden_all || away.any() || last_suspended, Instant::now()) {
            paint_resources.release_rebuildable();
            for surface in widgets.iter_mut().filter_map(|w| w.surface.as_mut()) {
                surface.release_outgoing();
            }
            gpu.release_unused();
            tracing::info!("暫停一段時間了，已釋放繪圖快取");
        }
        // 啟動時載入套件、解碼桌布與第一次繪製的暫存：畫面穩定後交還一次
        let calm = !widgets.iter().any(|w| w.animator.is_animating());
        if startup_trim.tick(calm, Instant::now()) {
            gpu.release_unused();
            deskkit_desktop::health_monitor::compact_process_heap();
        }
        // 本輪的指令（全部隱藏、鎖定、睡眠）剛進入暫停：立即暫停桌面圖示監看與事件註冊。
        // 暫停後主迴圈可能很久不再醒來，不能等到下一輪開頭才處理（`FP-13`）
        let icons_paused = hidden_all || away.any() || last_suspended;
        if icons_paused != icon_watcher_paused {
            icon_watcher_paused = icons_paused;
            icon_watcher.set_paused(icons_paused);
        }
        home_host::set_paused(icons_paused, away.any());
        if hidden_all || away.any() {
            // 暫停中情境的維護不執行：只銷毀淡出中的卡片、讓到期的「復原」失效（不需要喚醒）
            scenes.pause_upkeep(Instant::now());
            continue;
        }
        let vd_targets = virtual_desktops::GuardTargets {
            widgets: &widgets,
            drop_preview: drop_preview.as_ref(),
            toast: &mut stack_toast.toast,
            peeking,
        };
        if let Some(owner) = vd_guard.tick(Instant::now(), vd_targets) {
            desktop_owner = Some(owner);
        }

        // 檢查全螢幕 / 鎖定暫停：前景切換（含切換虛擬桌面）後同一輪立即重新評估，否則距上次滿 0.5 秒才查（閒置時每次喚醒都查）
        if vd_guard.take_pause_query_due(Instant::now(), last_suspended) {
            global_pause = query_desktop_pause_state();
        }
        let should_suspend = global_pause.should_suspend();
        if should_suspend != last_suspended {
            worker.set_suspended(should_suspend);
            last_suspended = should_suspend;
            tracing::info!(reason = ?global_pause, "全螢幕或螢幕保護程式的暫停狀態改變");
            if !should_suspend {
                // 離開全螢幕：立即喚醒並重繪，不停留在暫停前的畫面
                wake_after_pause(&mut widgets);
                worker.trigger_refresh();
            }
        }
        if should_suspend {
            scenes.pause_upkeep(Instant::now());
            continue;
        }

        // 桌面曾經放不下的小工具：圖示、其他卡片、解析度或工作列改變時重新找空位
        if unplaced.retry_due(
            &widget_notes,
            &active_specs,
            &widgets,
            &monitors,
            &desktop_icons,
            last_unplaced_retry,
        ) {
            last_unplaced_retry = Instant::now();
            let retry_specs: Vec<ActiveSpec> = active_specs
                .iter()
                .filter(|(_, _, key)| {
                    widget_notes
                        .get(key)
                        .is_none_or(|note| note == NOTE_NO_ROOM)
                })
                .cloned()
                .collect();
            let first_new = widgets.len();
            let fresh_notes = spawn_missing_widgets(
                SpawnContext {
                    gpu: &gpu,
                    wasm_host: &wasm_host,
                    desktop_owner,
                    opts,
                    configs_dir: &configs_dir,
                },
                &mut widgets,
                &retry_specs,
                &monitors,
                &desktop_icons,
                persisted
                    .monitor_layouts
                    .get(&monitor_fp)
                    .map(Vec::as_slice),
                &persisted.dormant_placements,
                false,
            );
            merge_widget_notes(&mut widget_notes, fresh_notes, &widgets, &active_specs);
            if widgets.len() > first_new {
                for w in &mut widgets[first_new..] {
                    w.tone = persisted.effective_tone_for(w.id());
                    w.font_family = persisted.effective_font_for(w.id()).map(str::to_string);
                }
                sync_telemetry_worker(&worker, &widgets);
                last_telemetry_ts = 0;
                activate_new_widgets(
                    &mut widgets,
                    first_new,
                    Showing {
                        locked,
                        hidden_all,
                        held: None,
                    },
                    &worker.latest_readings(),
                    &configs_dir,
                    &weather_tx,
                );
                sync_all_widget_exclusions(&mut widgets, &desktop_icons);
                persist_widget_positions(
                    &layout_path,
                    &mut persisted,
                    &monitor_fp,
                    &widgets,
                    &monitors,
                );
            }
        }

        window_rest.tick(Instant::now(), &widgets, &monitors, peeking);
        manager_cover::update(&mut widgets, None, peeking, &window_rest);
        let (_, device_lost) = step_desktop_widgets_frame(
            &gpu,
            &mut paint_resources,
            wallpaper.as_ref(),
            &mut widgets,
            &mut widget_notes,
            &mut drop_preview,
            &monitors,
            &icon_watcher,
            &mut desktop_icons,
            &mut icons_pending_dodge,
            &mut persisted,
            &layout_path,
            &monitor_fp,
            &configs_dir,
            &worker,
            &mut last_telemetry_ts,
            &weather_tx,
            &weather_rx,
            active_theme,
            sonoma_fade,
            peeking,
            false,
            &mut dummy_w,
            &mut dummy_d,
        );
        if let Some(p) = perf.as_mut() {
            p.record_frames(&dummy_w, &dummy_d);
        }
        // 剛移除、改尺寸或因切換情境（`R-27`）離開的卡片淡出
        leaving::step(&gpu);
        // Smart Stack（`FP-31`）：自動輪替、滾輪／圓點換成員與拖移疊放；之後重算頁碼圓點。
        // 接著顯示堆疊操作的提示（`FP-69`），按了「復原」時排入下一輪
        {
            let ctx = SpawnContext {
                gpu: &gpu,
                wasm_host: &wasm_host,
                desktop_owner,
                opts,
                configs_dir: &configs_dir,
            };
            let mut state = InstalledApplyState {
                registry: &mut registry,
                persisted: &mut persisted,
                active_specs: &mut active_specs,
                widgets: &mut widgets,
                widget_notes: &mut widget_notes,
                worker: &mut worker,
                last_telemetry_ts: &mut last_telemetry_ts,
            };
            let env_ = InstalledApplyEnv {
                monitors: &monitors,
                desktop_icons: &desktop_icons,
                monitor_fp: &monitor_fp,
                layout_path: &layout_path,
                weather_tx: &weather_tx,
                locked,
                hidden_all,
                held: None,
            };
            run_stack_upkeep(
                ctx,
                &mut state,
                &env_,
                &mut stack_save_due,
                hidden_all || away.any(),
                &mut stack_ops,
            );
            // 提示的材質跟著卡片實際的主題（`FP-97`；不是 Windows 的應用程式模式）
            stack_toast.toast.set_card_theme(active_theme);
            run_stack_feedback(
                ctx,
                &paint_resources,
                wallpaper.as_ref(),
                &mut state,
                &env_,
                &mut stack_ops,
                &mut stack_toast,
            );
            // 情境（`R-27`）：系統匣的切換、背景匯出與匯入的結果、版面變更後的自動擷取
            scenes_appearance |= scenes.tick(&mut scenes::SceneCtx {
                ctx,
                state: &mut state,
                env: &env_,
                ops: &mut stack_ops,
            });
        }
        if std::mem::take(&mut scenes_appearance) {
            active_theme = effective_theme(opts, &persisted);
            sonoma_fade = persisted.sonoma_fade;
            invalidate_all_widgets(&mut widgets);
        }
        backdrop_sync.recheck_if_due(opts, &gpu, &monitors, &mut wallpaper, &mut widgets);
        gpu_retry.watch(&gpu, &mut widgets, &mut gpu_lost, device_lost);
        if gpu_lost.is_some() && gpu_retry.rebuild_due(Instant::now()) {
            leaving::clear();
            match gpu_recovery::rebuild(opts, wallpaper_area, &mut backdrop_sync, &mut widgets) {
                Ok(rebuilt) => {
                    // 提示的視窗與表面綁著舊裝置：先丟掉（下次顯示時重新建立）
                    stack_toast.toast.reset_gpu();
                    gpu = rebuilt.gpu;
                    paint_resources = rebuilt.paint_resources;
                    // 新的繪圖資源快取沒有任何自訂字型：重新載入，否則卡片會悄悄退回系統字型
                    desktop_fonts_loaded = None;
                    sync_desktop_fonts(
                        &fonts_root,
                        &persisted,
                        &mut paint_resources,
                        &mut desktop_fonts_loaded,
                        &mut widgets,
                    );
                    album_host::gpu_lost();
                    wallpaper = rebuilt.wallpaper;
                    gpu_lost = None;
                    gpu_retry.rebuilt(gpu_recovery::any_missing(&widgets), Instant::now());
                    if manager_reopen.take(Instant::now()) {
                        open_manager_on_start = true;
                        deskkit_desktop::runtime_loop::wake_ui_thread();
                    }
                    tracing::info!("GPU 裝置與小工具表面已重建");
                }
                Err(err) => {
                    let wait = gpu_retry.rebuild_failed(Instant::now());
                    tracing::warn!(
                        error = %format!("{err:#}"),
                        retry_in_ms = wait.as_millis(),
                        "GPU 裝置重建失敗，稍後重試"
                    );
                }
            }
        }
    }

    leaving::clear();
    if let Some(p) = perf.take() {
        let path = p.path().to_path_buf();
        let report = p.finish(&perf_report::ReportEnv {
            os_build,
            monitors: monitors.len(),
            widgets: widgets.len(),
            cold_start_ms,
        });
        match perf_report::write_report(&path, &report) {
            Ok(()) => tracing::info!(path = %path.display(), "已寫出效能報告"),
            Err(err) => tracing::warn!(error = %err, path = %path.display(), "無法寫出效能報告"),
        }
    }
    // 先寫入所有資料再停止背景執行緒（`FP-14`：停止遙測執行緒若被系統呼叫卡住，資料也已落盤）
    save_state_for_exit(
        &mut widgets,
        &mut removals,
        &ExitSaveEnv {
            removal_paths: &removal_paths,
            search_dirs: &search_dirs,
            layout_path: &layout_path,
            monitor_fp: &monitor_fp,
            monitors: &monitors,
        },
        &mut persisted,
    );
    scenes.capture_for_exit(&scenes::CaptureEnv {
        persisted: &persisted,
        monitor_fp: &monitor_fp,
        monitors: &monitors,
        widgets: &widgets,
        registry: &registry,
        configs_dir: &configs_dir,
    });
    notifier.flush();
    // 資料都已寫入：先清除工作階段標記，之後停止背景執行緒即使卡住被強制結束，也不會被誤判為意外結束
    crash_recovery::end_clean();
    drop(worker);
    tracing::info!("DeskKit 已寫入所有資料並正常結束");
    Ok(())
}

/// [`save_state_for_exit`] 需要的路徑與螢幕資訊。
struct ExitSaveEnv<'a> {
    removal_paths: &'a RemovalPaths,
    search_dirs: &'a [(PathBuf, PackageSource)],
    layout_path: &'a Path,
    monitor_fp: &'a str,
    monitors: &'a [MonitorDescriptor],
}

/// 結束（系統匣「結束」、`--quit`、登出／關機）前的寫入：所有小工具尚未寫入的 KV（不受最小寫入間隔
/// 限制）、目前的卡片位置與設定、仍在「復原」期間的移除。可重複呼叫（登出詢問時先寫一次，真正結束時再寫一次）。
fn save_state_for_exit(
    widgets: &mut [ActiveWidget],
    removals: &mut RemovalQueue,
    env: &ExitSaveEnv<'_>,
    persisted: &mut PersistedLayout,
) {
    // 先寫出延後中的佈局與設定（`FP-14`）：之後任何一步卡住或失敗，已排入的變更也都已落盤
    let before = persist::write_count();
    let failed = persist::flush_all().len();
    tracing::info!(
        written = persist::write_count().saturating_sub(before),
        failed,
        "結束前寫出延後中的佈局與設定"
    );
    for w in widgets.iter_mut() {
        w.sandbox.flush_storage();
    }
    for parked in parked_sandboxes_mut(widgets) {
        parked.flush_storage();
    }
    if !widgets.is_empty() {
        persist_widget_positions(
            env.layout_path,
            persisted,
            env.monitor_fp,
            widgets,
            env.monitors,
        );
    }
    for item in removals.take_for_exit() {
        finalize_removal_and_forget(
            &item,
            env.removal_paths,
            env.search_dirs,
            persisted,
            env.layout_path,
        );
    }
    let _ = persist::flush_all();
}

/// 啟動時等待第一次桌面圖示查詢的上限（Explorer 未就緒時不拖慢首幀太久）。
const STARTUP_ICON_QUERY_TIMEOUT: Duration = Duration::from_millis(800);
/// 使用者操作（重新排列、螢幕改變）等待最新桌面圖示的上限。
const USER_ACTION_ICON_QUERY_TIMEOUT: Duration = Duration::from_millis(300);

/// 系統匣建立失敗後第一次重試的等待時間。
const TRAY_RETRY_BASE: Duration = Duration::from_secs(2);
/// 系統匣重試間隔上限。
const TRAY_RETRY_MAX: Duration = Duration::from_secs(60);
/// 失敗後依指數退避重試的排程（系統匣與 GPU 裝置重建共用；時間由呼叫端傳入，可單元測試）。
#[derive(Debug, Clone)]
struct RetryBackoff {
    base: Duration,
    max: Duration,
    failures: u32,
    next_at: Option<Instant>,
}

impl RetryBackoff {
    const fn new(base: Duration, max: Duration) -> Self {
        Self {
            base,
            max,
            failures: 0,
            next_at: None,
        }
    }

    /// 現在是否該嘗試（從未失敗，或退避時間已到）。
    fn due(&self, now: Instant) -> bool {
        self.next_at.is_none_or(|at| now >= at)
    }

    /// 下一次該嘗試的時間（從未失敗時為 `now`）。
    fn next_due(&self, now: Instant) -> Instant {
        self.next_at.unwrap_or(now)
    }

    /// 記錄一次失敗，回傳下一次嘗試前要等多久（每次加倍，上限 `max`）。
    fn record_failure(&mut self, now: Instant) -> Duration {
        self.failures = self.failures.saturating_add(1);
        let factor = 1u32 << self.failures.saturating_sub(1).min(16);
        let wait = self.base.saturating_mul(factor).min(self.max);
        self.next_at = Some(now + wait);
        wait
    }

    /// 成功：清除失敗計數。
    const fn record_success(&mut self) {
        self.failures = 0;
        self.next_at = None;
    }

    const fn failures(&self) -> u32 {
        self.failures
    }
}

/// 這一輪要處理的系統匣指令：系統匣不存在時（建立失敗、等待重試）仍處理啟動時開啟管理中心，
/// 開啟管理中心排在最前面。
fn pending_tray_commands(
    drained: Option<Vec<TrayCommand>>,
    open_manager: bool,
) -> Vec<TrayCommand> {
    let mut commands = drained.unwrap_or_default();
    if open_manager {
        commands.insert(0, TrayCommand::OpenManager);
    }
    commands
}

/// 重設版面前的螢幕組合，以及每個小工具的 ID、螢幕與位置。
type ResetSnapshot = (String, Vec<smart_stack::CardSpot>);

/// 主迴圈與管理中心背景影格處理桌布、螢幕變更時要更新的狀態。
struct BackdropTargets<'a> {
    opts: &'a CliOptions,
    gpu: &'a SharedGpuDevice,
    sync: &'a mut backdrop_sync::BackdropSync,
    wallpaper: &'a mut Option<WallpaperBlurCache>,
    widgets: &'a mut Vec<ActiveWidget>,
    widget_notes: &'a mut WidgetNotes,
    active_specs: &'a [ActiveSpec],
    monitors: &'a mut Vec<MonitorDescriptor>,
    monitor_fp: &'a mut String,
    icon_watcher: &'a DesktopIconWatcher,
    desktop_icons: &'a mut Vec<RectI32>,
    persisted: &'a mut PersistedLayout,
    layout_path: &'a Path,
    last_unplaced_retry: &'a mut Instant,
}

/// 處理桌布與螢幕變更。
fn apply_backdrop_command(cmd: TrayCommand, t: &mut BackdropTargets<'_>) {
    if cmd != TrayCommand::DisplayTopologyChanged {
        t.sync
            .refresh(t.opts, t.gpu, t.monitors, t.wallpaper, t.widgets);
        return;
    }
    *t.monitors = usable_monitors();
    *t.monitor_fp = compute_topology_fingerprint(t.monitors);
    // 每個螢幕有自己的桌布與位置
    t.sync
        .refresh(t.opts, t.gpu, t.monitors, t.wallpaper, t.widgets);
    *t.desktop_icons = t
        .icon_watcher
        .refresh_blocking(USER_ACTION_ICON_QUERY_TIMEOUT)
        .0;
    let evicted = adapt_widgets_to_monitors(t.gpu, t.widgets, t.monitors, t.desktop_icons);
    merge_widget_notes(t.widget_notes, evicted, t.widgets, t.active_specs);
    // 下一輪主迴圈立即為尚未顯示的小工具重新找空位
    *t.last_unplaced_retry = Instant::now()
        .checked_sub(UNPLACED_RETRY_INTERVAL)
        .unwrap_or_else(Instant::now);
    sync_all_widget_exclusions(t.widgets, t.desktop_icons);
    persist_widget_positions(
        t.layout_path,
        t.persisted,
        t.monitor_fp,
        t.widgets,
        t.monitors,
    );
}

/// 單幀桌面小工具互動、磁吸落點預覽、彈簧歸位、遙測同步與繪製核心。
///
/// 同時由主迴圈與管理中心開啟期間的 `ManagerHostEvent::DesktopTick` 呼叫，
/// 徹底確保管理中心顯示時拖移卡片之「落點預覽框」與「自動彈簧歸位」均 100% 即時運作。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn step_desktop_widgets_frame(
    gpu: &SharedGpuDevice,
    paint_resources: &mut PaintResourceCache,
    wallpaper: Option<&WallpaperBlurCache>,
    widgets: &mut Vec<ActiveWidget>,
    widget_notes: &mut WidgetNotes,
    drop_preview: &mut Option<DropPreviewWindow>,
    monitors: &[MonitorDescriptor],
    icon_watcher: &DesktopIconWatcher,
    desktop_icons: &mut Vec<RectI32>,
    icons_pending_dodge: &mut bool,
    persisted: &mut PersistedLayout,
    layout_path: &Path,
    monitor_fp: &str,
    configs_dir: &Path,
    worker: &TelemetryWorker,
    last_telemetry_ts: &mut u64,
    weather_tx: &mpsc::Sender<LiveUpdate>,
    weather_rx: &mpsc::Receiver<LiveUpdate>,
    active_theme: ThemeMode,
    sonoma_fade: bool,
    peeking: bool,
    // 從小工具庫拖移中：落點框由拖移控制
    gallery_dragging: bool,
    dummy_w: &mut Vec<u64>,
    dummy_d: &mut Vec<u64>,
) -> (bool, Option<String>) {
    // 0. 接收背景 WinHTTP 天氣同步結果並寫入對應小工具設定通道（零 UI 阻塞）
    while let Ok(update) = weather_rx.try_recv() {
        // 堆疊中暫存的成員也收到（換回來時直接是最新資料，不必重新連網）
        let _ = deliver_to_parked(widgets, &update);
        for w in widgets
            .iter_mut()
            .filter(|w| update.reaches(w.pkg.id(), w.id()))
        {
            w.config_values
                .insert(update.key.clone(), update.value.clone());
            let kv = serialize_config_kv(&w.config_values);
            let _ = w.sandbox.on_config_changed(&kv);
            w.next_wakeup_due_ms = 0;
            w.dirty = true;
        }
    }
    if refresh_audio_devices(widgets) {
        worker.refresh_volume();
    }

    let (batch, fresh) = if let Some((snap, fresh)) = worker.take_snapshot(*last_telemetry_ts) {
        *last_telemetry_ts = snap.timestamp_ms;
        host_lifecycle::update_plain_motion(worker);
        device_options::settle(widgets, &snap, configs_dir, false);
        device_options::sync_waiting(widgets);
        if fresh.contains(deskkit_telemetry::TelemetryChannel::AudioVolume)
            && snap.audio.is_some()
            && widgets.iter().any(|w| {
                w.pkg.manifest.has_telemetry_permission("audio.volume")
                    && lacks_output_devices(&w.config_values)
            })
        {
            // 讀得到音量就一定有輸出裝置：清單是空的或還沒有，趁這次取樣再讀一次
            recheck_audio_devices();
            let _ = refresh_audio_devices(widgets);
        }
        (Some(snap), fresh)
    } else {
        (None, deskkit_telemetry::ChannelSet::default())
    };
    // 進階效能批次（每核心／處理序排行／磁碟活動等）僅在有新遙測時讀取；未宣告對應權限者由執行期遮罩
    let performance = batch.as_ref().map(|_| worker.latest_performance_snapshot());
    let ts = current_unix_ms();

    // 1. 若有小工具正在拖移，立即整理 Z-Order（被拖移卡片 > 落點預覽框 > 其他卡片，且全體低於一般應用程式）
    let mut drag_started_idx: Option<usize> = None;
    let mut dragging_idx: Option<usize> = None;
    for (idx, w) in widgets.iter_mut().enumerate() {
        if w.window.take_drag_started() {
            w.glide = None;
            drag_started_idx = Some(idx);
            // 又被抓起來：之前「滑到對方位置後疊放」的要求作廢（使用者改變主意了）
            cancel_pending_stack_drop(w);
            let _ = w.animator.set_lifted(true);
        }
        if w.window.is_dragging() {
            dragging_idx = Some(idx);
        }
    }
    if let Some(started_idx) = drag_started_idx {
        let ops = plan_drag_start_z_order(widgets.len(), started_idx, peeking);
        apply_drag_z_order_ops(widgets, drop_preview.as_mut(), &ops, peeking);
        // 背景重新查詢桌面圖示（不阻塞拖移）；拖移期間收到的結果用於預覽與放開後的落點
        icon_watcher.request_refresh();
    }

    // 2. 處理拖移中即時落點預覽與放開後的多螢幕 DPI 適配、桌面圖示避讓與零重繪彈簧磁吸滑移
    let mut any_drag_snapped = false;
    let current_rects: Vec<RectI32> = widgets.iter().map(|w| w.window.screen_rect()).collect();
    if let Some(d_idx) = dragging_idx {
        let dragged_hwnd = widgets[d_idx].window.hwnd();
        let stack_target =
            update_stack_drop_dwell(widgets, &persisted.smart_stacks, d_idx, monitors);
        if let (Some(preview), Some(t)) = (drop_preview.as_mut(), stack_target) {
            // 對準另一個同尺寸的小工具一會兒：強調色的疊放落點蓋在它上面，放開就疊成一組（`FP-31`）
            preview.show_at(
                current_rects[t],
                widgets[t].window.dpi_scale(),
                Some(dragged_hwnd),
                peeking,
                true,
            );
        } else if let Some(preview) = drop_preview.as_mut() {
            let others = occupied_rects(widgets, Some(d_idx));
            let anchor = PlacementAnchor::Near {
                device: "",
                rect: current_rects[d_idx],
            };
            // 預覽框顯示放開後實際會落下的位置，並固定插在被拖移卡片正下方（含 Peek 置頂帶）
            match find_free_placement(
                monitors,
                anchor,
                widgets[d_idx].size,
                &others,
                desktop_icons,
            ) {
                Some((mon, slot)) => {
                    preview.show_at(
                        slot,
                        grid_for(mon).scale(),
                        Some(dragged_hwnd),
                        peeking,
                        false,
                    );
                }
                None => preview.show_at(
                    widgets[d_idx].home,
                    widgets[d_idx].window.dpi_scale(),
                    Some(dragged_hwnd),
                    peeking,
                    false,
                ),
            }
        }
    } else if let Some(preview) = drop_preview.as_mut().filter(|_| !gallery_dragging) {
        preview.hide();
    }

    for idx in 0..widgets.len() {
        if widgets[idx].window.take_drag_finished() {
            let _ = widgets[idx].animator.set_lifted(false);
            any_drag_snapped = true;
            let others = occupied_rects(widgets, Some(idx));
            let anchor = PlacementAnchor::Near {
                device: "",
                rect: current_rects[idx],
            };
            let throw = widgets[idx].window.take_drag_release_velocity();
            let stack_target = take_armed_drop_target(widgets, idx).and_then(|t| {
                let rect = current_rects[t];
                let mon = monitors
                    .iter()
                    .find(|m| m.device_name == widgets[t].monitor_device)
                    .or_else(|| find_monitor_for_rect(monitors, rect))?;
                Some((mon, rect, widgets[t].id().to_string()))
            });
            if let Some((mon, rect, target_key)) = stack_target {
                // 疊到對方上面：滑進它的位置，主迴圈接著把被疊住的那一個收起來
                // 先記下拖移前的位置：復原時回到這裡（`FP-69`）
                widgets[idx].stack.origin =
                    Some((widgets[idx].home, widgets[idx].monitor_device.clone()));
                move_widget_to(gpu, &mut widgets[idx], mon, rect, throw);
                widgets[idx].stack.request = Some(StackRequest::Onto(target_key));
            } else if let Some((mon, snapped)) =
                find_free_placement(monitors, anchor, widgets[idx].size, &others, desktop_icons)
            {
                move_widget_to(gpu, &mut widgets[idx], mon, snapped, throw);
            } else {
                // 沒有任何不重疊的落點：回到拖移前的位置，絕不疊在其他小工具或圖示上
                let home = widgets[idx].home;
                let home_mon = monitors
                    .iter()
                    .find(|m| m.device_name == widgets[idx].monitor_device)
                    .or_else(|| find_monitor_for_rect(monitors, home))
                    .or_else(|| monitors.first());
                if let Some(mon) = home_mon {
                    move_widget_to(gpu, &mut widgets[idx], mon, home, (0.0, 0.0));
                }
            }
            // 若沒有啟動彈簧滑移（已直接到位），立即將卡片與預覽框壓回底層
            if widgets[idx].glide.is_none() {
                let ops = plan_drag_end_z_order(idx, peeking);
                apply_drag_z_order_ops(widgets, drop_preview.as_mut(), &ops, peeking);
            }
        }
    }
    if any_drag_snapped {
        sync_all_widget_exclusions(widgets, desktop_icons);
        persist_widget_positions(layout_path, persisted, monitor_fp, widgets, monitors);
    }

    // 3. 推進零重繪彈簧滑移（純 DComp 視窗位移動畫，0% Direct2D CPU 重繪開銷）
    let frame_now = Instant::now();
    let mut any_glide_settled = false;
    // 系統在滑移途中關掉「動畫效果」：進行中的滑移直接到位（`FP-23`）
    let reduce_motion = deskkit_common::system_prefs::reduce_motion();
    for (idx, w) in widgets.iter_mut().enumerate() {
        if let Some(mut glide) = w.glide {
            let ((nx, ny), settled) = glide.step(frame_now);
            if settled || reduce_motion {
                w.window.move_to(glide.target);
                w.glide = None;
                w.diff_cache = FrameDiffCache::default();
                w.dirty = true;
                any_glide_settled = true;
                let _ = idx;
            } else {
                w.window.glide_to_pos(nx, ny);
                w.glide = Some(glide);
            }
        }
    }
    if any_glide_settled {
        if let Some(preview) = drop_preview.as_mut() {
            if dragging_idx.is_none() {
                preview.send_to_bottom();
            }
        }
        sync_all_widget_exclusions(widgets, desktop_icons);
    }

    // 4. 套用背景執行緒查到的桌面圖示變動（UI 執行緒不做跨行程 COM 呼叫）
    if let Some(latest_icons) = icon_watcher.take_update() {
        *desktop_icons = latest_icons;
        *icons_pending_dodge = true;
        sync_all_widget_exclusions(widgets, desktop_icons);
    }
    let any_busy = widgets
        .iter()
        .any(|w| w.window.is_dragging() || w.glide.is_some());
    if *icons_pending_dodge && !any_busy {
        *icons_pending_dodge = false;
        let (moved, evicted) =
            dodge_overlapping_desktop_icons(gpu, widgets, monitors, desktop_icons);
        widget_notes.extend(evicted);
        if moved {
            sync_all_widget_exclusions(widgets, desktop_icons);
            persist_widget_positions(layout_path, persisted, monitor_fp, widgets, monitors);
        }
    }

    // 5. 每幀按 MonitorId 快取全螢幕檢查、套用 Sonoma 前景淡化與按鈕懸停微互動（高對比永不淡化）
    let should_sonoma_fade = sonoma_fade
        && !peeking
        && active_theme != ThemeMode::HighContrast
        && !is_desktop_foreground();
    let mut fullscreen_cache: Vec<(MonitorId, bool)> = Vec::with_capacity(monitors.len());
    let mut trigger_worker_refresh = false;
    for w in widgets.iter_mut() {
        if w.animator.set_sonoma_faded(should_sonoma_fade) {
            w.dirty = true;
        }
        if let Some(hover_opt) = w.window.take_hover_change() {
            if w.stack.hovered && hover_opt.is_none() {
                on_stack_hover_end(w);
            }
            w.stack.hovered = hover_opt.is_some();
            let hovered_id =
                hover_opt.and_then(|(hx, hy)| hit_test_action(&w.last_primitives, hx, hy));
            let _ = w.animator.set_hovered_action(hovered_id);
            if hover_opt.is_none() || album_host::has_hover_keys(&w.last_primitives) {
                let _ = w.animator.set_card_hovered(hover_opt.is_some());
            }
        }
        if let Some(press_opt) = w.window.take_press_change() {
            let pressed_id =
                press_opt.and_then(|(px, py)| hit_test_action(&w.last_primitives, px, py));
            let _ = w.animator.set_pressed_action(pressed_id);
        }
        // 卡片內拖曳（manifest `drag = true` 動作）：把 Button 區域注入視窗，按壓落在區域內時
        // 視窗轉為卡片內拖曳模式（不移動視窗）；拖曳取樣與放開最終位置持續派發給小工具
        if w.pkg.manifest.actions.iter().any(|a| a.drag) {
            let zones = card_drag::zones(&w.pkg.manifest, &w.last_primitives);
            let rects: Vec<(f32, f32, f32, f32)> =
                zones.iter().map(card_drag::DragZone::hit).collect();
            w.drag_zones = zones;
            w.window.update_drag_zones(&rects);
        }
        let mut drag_dispatched = false;
        let mut drag_dirty = false;
        let mut drag_ended = false;
        let steps = [
            w.window
                .take_drag_sample()
                .map(|(zone, x, y)| (zone, card_drag::DragStep::Move(x, y))),
            w.window
                .take_drag_release()
                .map(|(zone, x, y)| (zone, card_drag::DragStep::End(x, y))),
            w.window
                .take_drag_cancel()
                .map(|zone| (zone, card_drag::DragStep::Cancel)),
        ];
        for (zone, step) in steps.into_iter().flatten() {
            let Some(zone) = w.drag_zones.get(zone) else {
                continue;
            };
            w.animator.hold_slider(&zone.action_id);
            let ends = card_drag::ends(&w.pkg.manifest, &zone.action_id);
            let Some(payload) = zone.payload(step, ends) else {
                continue;
            };
            drag_ended |= ends && !matches!(step, card_drag::DragStep::Move(..));
            if let Ok((dirty, _)) = w.sandbox.on_action(&zone.action_id, Some(&payload)) {
                drag_dirty |= dirty;
                drag_dispatched = true;
            }
        }
        if drag_ended {
            // 放開後小工具可能要在自己的時間收尾（例如等播放器跳過去）
            w.next_wakeup_due_ms = 0;
        }
        if drag_dispatched {
            if drag_dirty {
                w.dirty = true;
            }
            let host_actions = w.sandbox.take_host_actions();
            if dispatch_host_actions(w, &host_actions, configs_dir, Some(weather_tx)) {
                trigger_worker_refresh = true;
            }
        }
        let wheel = w.window.take_wheel_delta();
        accumulate_stack_wheel(w, wheel);
        update_stack_visual(w, frame_now);

        if let Some(resize) = w.window.take_pending_resize() {
            if let Some(surface) = w.surface.as_mut() {
                let _ = surface.resize(gpu, resize.width_px, resize.height_px);
            }
            w.monitor = monitor_id_for_window(w.window.hwnd());
            w.dirty = true;
        }

        if let Some((cx, cy)) = w.window.take_last_click_dip() {
            // 點堆疊的頁碼圓點（卡片外側）：直接跳到那一個（沒有滾輪的裝置也能切換）
            if let Some(member) = stack_dot_click(w, cx, cy) {
                w.stack.request = Some(StackRequest::ShowAvailable(member));
            } else if let Some(action_id) = hit_test_action(&w.last_primitives, cx, cy)
                // 放開才生效的拖曳：這次點擊已由上方的拖曳通道送完
                .filter(|id| !card_drag::ends(&w.pkg.manifest, id))
            {
                // `retry_widget` 是宿主保留的 action ID（熔斷隔離卡片的「重新啟用」按鈕，
                // 見 `deskkit-runtime` 的 `fallback_error_card`）：斷路器開啟時由宿主直接重設，
                // 不送進小工具；小工具實作應避免使用相同 ID。
                if action_id == "retry_widget" && w.sandbox.circuit_breaker().is_open() {
                    w.sandbox.reset_circuit_breaker();
                    w.diff_cache = FrameDiffCache::default();
                    w.dirty = true;
                } else {
                    // 卡片內拖曳動作：純點擊也帶位置比例負載（點擊即設定）；拖曳取樣與放開
                    // 由上方的拖曳通道派發（同幀抵達時負載相同，小工具端應為冪等）
                    let payload = if card_drag::is_drag_action(&w.pkg.manifest, action_id) {
                        w.drag_zones
                            .iter()
                            .find(|zone| zone.action_id == action_id)
                            .and_then(|zone| zone.position("pos", cx, cy))
                    } else {
                        None
                    };
                    w.restyled = Restyled::Action;
                    w.animator.note_user_change();
                    if let Ok((dirty, _)) = w.sandbox.on_action(action_id, payload.as_deref()) {
                        // 點擊可能改變小工具要的喚醒時間（例如「剛更新過」該何時收起），重新預約
                        w.next_wakeup_due_ms = 0;
                        if dirty {
                            w.dirty = true;
                        }
                        if let Some(key) = mirrored_setting_for(&w.pkg.manifest, action_id) {
                            w.card_changed_settings.insert(key.to_string());
                        }
                    }
                }
                let host_actions = w.sandbox.take_host_actions();
                if dispatch_host_actions(w, &host_actions, configs_dir, Some(weather_tx)) {
                    trigger_worker_refresh = true;
                }
            }
        }

        let mon_id = w.monitor;
        let covered = if let Some(&(_, c)) = fullscreen_cache.iter().find(|(m, _)| *m == mon_id) {
            c
        } else {
            let c = is_monitor_covered_by_fullscreen(mon_id);
            fullscreen_cache.push((mon_id, c));
            c
        };
        if covered != w.covered {
            w.covered = covered;
            if !covered {
                // 全螢幕程式離開這個螢幕：這一幀就喚醒並重繪，並要求立即取得新的遙測
                w.behind.returned(frame_now);
                w.next_wakeup_due_ms = 0;
                w.dirty = true;
                trigger_worker_refresh = true;
            }
        }
        if covered {
            continue;
        }

        // 沒有宣告任何頻道，或兩拍之間只讀了它沒有宣告的頻道（音量、媒體的通知）：不進沙盒
        if let (Some(b), Some(p), true) = (
            batch.as_ref(),
            performance.as_ref(),
            fresh.any_declared(&w.pkg.manifest.permissions.telemetry),
        ) {
            if w.sandbox
                .on_telemetry_with_performance(b, p)
                .is_ok_and(|(dirty, _)| dirty)
            {
                w.dirty = true;
            }
            // 遙測裡開始播放的媒體不等到原本預約的時間才往前走
            if let Some(at) = w.sandbox.take_next_wakeup_ms() {
                w.next_wakeup_due_ms = w.next_wakeup_due_ms.min(next_wakeup_due(ts, Some(at)));
            }
        }
        // 定點喚醒：只在小工具預約的時間（預設為下一個整秒）才跨越 WASM 邊界
        if w.uses_wakeup_timer() && wakeup_is_due(ts, w.next_wakeup_due_ms) {
            let _ = w.sandbox.take_next_wakeup_ms();
            if w.sandbox.on_wakeup(ts).is_ok_and(|(dirty, _)| dirty) {
                w.dirty = true;
            }
            w.next_wakeup_due_ms = manager_cover::calmer_wakeup(
                w.behind.hidden(),
                ts,
                next_wakeup_due(ts, w.sandbox.take_next_wakeup_ms()),
            );
        }
        let wake_actions = w.sandbox.take_host_actions();
        if !wake_actions.is_empty()
            && dispatch_host_actions(w, &wake_actions, configs_dir, Some(weather_tx))
        {
            trigger_worker_refresh = true;
        }
        if flush_deferred_host_actions(w, ts, configs_dir, Some(weather_tx)) {
            trigger_worker_refresh = true;
        }
    }
    if trigger_worker_refresh {
        worker.trigger_refresh();
    }
    album_host::step(widgets, configs_dir, paint_resources);
    home_host::step(widgets, configs_dir);
    media_host::step(widgets, configs_dir, paint_resources);
    net_quality::step(widgets);
    controls_host::step(widgets);

    dummy_w.clear();
    dummy_d.clear();
    let device_lost = if let Err(RenderError::DeviceLost(reason)) = render_dirty_widgets(
        gpu,
        paint_resources,
        widgets,
        wallpaper,
        active_theme,
        ts,
        dummy_w,
        dummy_d,
    ) {
        Some(reason)
    } else {
        None
    };

    let preview_animating = drop_preview
        .as_mut()
        .is_some_and(|preview| preview.tick(Instant::now()));
    let active_motion = preview_animating
        || widgets.iter().any(|w| {
            w.window.is_dragging() || w.glide.is_some() || (w.animator.wants_vsync() && !w.covered)
        });
    (active_motion, device_lost)
}

/// 把管理中心回傳的一個實例更新寫入佈局（`FP-30`）：設定檔、尺寸、色調、字型以實例鍵存放，
/// 類別與安全模式以套件為單位；關閉的額外實例連同它的設定與資料一起刪除。
fn apply_widget_update(
    persisted: &mut PersistedLayout,
    wu: &ManagerWidgetUpdate,
    uninstall_ids: &[String],
    previously_enabled: &[String],
    registry: &PackageRegistry,
    configs_dir: &Path,
) {
    let key = wu.widget_id.as_str();
    // 縱深防禦：只接受格式正確的實例鍵（設定檔路徑由它組成）
    if deskkit_common::InstanceKey::parse(key).is_none() {
        tracing::warn!(key, "管理中心回傳的實例鍵格式不正確，已略過");
        return;
    }
    let package = deskkit_common::package_of(key);
    let primary = package == key;
    if uninstall_ids.iter().any(|id| id == package) {
        // 外觀、尺寸與類別都留著：復原或重新安裝官方小工具後樣子不變。其他實例的保留 7 天，
        // 之後由啟動時的清理忘掉；第三方的在真正刪除時忘掉（`forget_removed_id`）
        return;
    }
    if wu.enabled {
        // 安全模式中使用者親自打開的第三方小工具：視同逐一允許載入
        if !previously_enabled.iter().any(|id| id == key)
            && is_user_installed(registry, package)
            && crash_recovery::safe_mode_blocks(package)
        {
            crash_recovery::allow_in_safe_mode(package);
        }
        persisted.enabled_widgets.push(key.to_string());
    } else if !primary {
        // 關閉額外的實例就是移除它。設定與資料保留 7 天才清除（管理中心可在 20 秒內「復原」），
        // 之後配置新實例時也會先清掉同序號的殘留
        return;
    }
    persisted
        .widget_sizes
        .insert(key.to_string(), wu.selected_size);
    let pkg = registry.get(package);
    // 類別屬於套件：只由第一個實例寫入（管理中心改類別時同步更新同套件的所有實例）
    if primary {
        let default_cat = pkg.map_or_else(
            || deskkit_common::CATEGORY_OTHER.to_string(),
            |p| {
                deskkit_common::default_category_for(
                    package,
                    &p.manifest.widget.category,
                    &persisted.custom_categories,
                )
                .to_string()
            },
        );
        if wu.category_id.is_empty() || wu.category_id == default_cat {
            persisted.widget_categories.remove(key);
        } else {
            persisted
                .widget_categories
                .insert(key.to_string(), wu.category_id.clone());
        }
    }
    match wu.tone_override {
        Some(tone) => {
            persisted
                .widget_tones
                .insert(key.to_string(), tone.sanitized());
        }
        None => {
            persisted.widget_tones.remove(key);
        }
    }
    match &wu.font_override {
        Some(fam) => {
            persisted
                .widget_fonts
                .insert(key.to_string(), deskkit_common::sanitize_font_family(fam));
        }
        None => {
            persisted.widget_fonts.remove(key);
        }
    }
    // 僅對本次真正修改過設定欄位的實例寫檔，純色調／開關／尺寸更新零 TOML 磁碟讀寫
    if wu.config_dirty {
        let defaults = pkg
            .map(|p| p.manifest.default_config_map())
            .unwrap_or_default();
        let mut values = wu.config_values.clone();
        accounts::keep_cleared(configs_dir, key, &mut values);
        save_status::check_config(
            key,
            save_user_edited_widget_config_dpapi(configs_dir, key, &defaults, &values).map(|_| ()),
        );
    }
}

/// 管理中心只列出已安裝的套件：整併失敗而暫時沒有套件可載入的舊小工具留在啟用清單，下次啟動再試。
fn keep_unmigrated_widgets(
    persisted: &mut PersistedLayout,
    previously_enabled: &[String],
    registry: &PackageRegistry,
) {
    for key in previously_enabled {
        if deskkit_common::family::migration::renamed_legacy(key).is_some()
            && registry.get(deskkit_common::package_of(key)).is_none()
            && !persisted.enabled_widgets.contains(key)
        {
            persisted.enabled_widgets.push(key.clone());
        }
    }
}

/// 以即時預覽沙盒產生一張小工具圖片（小工具庫的卡片與拖移分身共用；第一次使用時建立預覽宿主）。
fn render_live_thumbnail(
    thumb_host: &mut Option<live_thumbs::ThumbnailHost>,
    (gpu, wasm_host, wallpaper): (
        &SharedGpuDevice,
        &WasmComponentHost,
        Option<&WallpaperBlurCache>,
    ),
    (registry, worker, widgets): (&PackageRegistry, &TelemetryWorker, &[ActiveWidget]),
    configs_dir: &Path,
    request: &mut deskkit_render::ManagerThumbnailRequest,
) {
    let host = thumb_host.get_or_insert_with(|| {
        let data_dir = configs_dir.parent().unwrap_or(configs_dir);
        live_thumbs::remove_legacy_disk_cache(data_dir.join("cache").join("thumbnails"));
        let mut host =
            live_thumbs::ThumbnailHost::new(gpu, data_dir, live_thumbs::MAX_LIVE_SANDBOXES);
        host.reload_custom_fonts(&imported_font_paths(&fonts_root_for(configs_dir)));
        host
    });
    // 被倉庫停用的版本連預覽也不執行
    if let Some(reason) = store_desk::blocked_reason(&request.widget_id) {
        request.result = Some(Err(reason));
        return;
    }
    let now_ms = current_unix_ms();
    if host.wants_feed(now_ms) {
        host.observe(live_thumbs::LiveFeed::from_desktop(worker, widgets, now_ms));
    }
    // 「更多小工具」的預覽畫的是還沒安裝的套件：同樣只用暫時的預覽沙盒，離開頁面就釋放
    host.render(gpu, wasm_host, registry, wallpaper, request);
    if host.take_channels_changed() {
        sync_telemetry_worker(worker, widgets);
    }
}

/// 安全模式暫停載入此已啟用的第三方小工具（`FP-18`；已逐一允許的不算）。
fn safe_mode_paused(pkg: &InstalledWidgetPackage, enabled: bool) -> bool {
    enabled
        && pkg.source == PackageSource::UserInstalled
        && store_desk::blocked_reason(pkg.id()).is_none()
        && crash_recovery::safe_mode_blocks(pkg.id())
}

/// 管理中心清單列尾的狀態說明：未顯示原因 → 安全模式暫停 → 熔斷器狀態。
fn widget_status_note(
    pkg: &InstalledWidgetPackage,
    instance_key: &str,
    enabled: bool,
    active: Option<&ActiveWidget>,
    widget_notes: &WidgetNotes,
) -> Option<String> {
    let safe_mode_skipped = safe_mode_paused(pkg, enabled);
    store_desk::blocked_reason(pkg.id())
        .or_else(|| widget_notes.get(instance_key).cloned())
        .or_else(|| safe_mode_skipped.then(|| NOTE_SAFE_MODE.to_string()))
        .or_else(|| {
            active.and_then(|w| runtime_status_note(w.sandbox.circuit_breaker(), Instant::now()))
        })
}

/// 建立管理中心項目所需的宿主狀態（唯讀）。
struct ManagerEntryEnv<'a> {
    active_widgets: &'a [ActiveWidget],
    active_specs: &'a [ActiveSpec],
    widget_notes: &'a WidgetNotes,
    persisted: &'a PersistedLayout,
    configs_dir: &'a Path,
}

/// 單一實例的管理中心項目：啟用狀態、尺寸、設定、狀態說明、色調與字型都以實例鍵查詢；
/// 類別與安全模式以套件為單位。
fn manager_entry_for(
    pkg: &InstalledWidgetPackage,
    key: &str,
    index: u16,
    env: &ManagerEntryEnv<'_>,
) -> ManagerWidgetEntry {
    let active = env.active_widgets.iter().find(|w| w.id() == key);
    let spec = env.active_specs.iter().find(|(_, _, k)| k == key);
    let enabled = spec.is_some();
    let selected_size = spec
        .map(|(_, size, _)| *size)
        .or_else(|| env.persisted.widget_sizes.get(key).copied())
        .filter(|s| pkg.manifest.widget.sizes.contains(s))
        .unwrap_or(pkg.manifest.widget.default_size);
    let config_values = active.map_or_else(
        || load_widget_config_dpapi(env.configs_dir, &pkg.manifest, key),
        |w| w.config_values.clone(),
    );
    let status_note =
        widget_status_note(pkg, key, enabled, active, env.widget_notes).or_else(|| {
            stacked_out_of_view(env.persisted, env.active_widgets)
                .find(|(k, ..)| *k == key)
                .map(|(_, position, total)| in_stack_note(position, total))
        });
    let mut entry = ManagerWidgetEntry {
        manifest: pkg.manifest.clone(),
        instance_key: key.to_string(),
        instance_index: index,
        source: pkg.source,
        enabled,
        selected_size,
        config_values,
        // 只看宿主記錄的原因：安全模式暫停與堆疊中被蓋住都不是載入失敗
        load_failed: env
            .widget_notes
            .get(key)
            .is_some_and(|note| is_load_failure_note(note)),
        safe_mode_paused: safe_mode_paused(pkg, enabled),
        status_note,
        card_changed_settings: active
            .map(|w| w.card_changed_settings.iter().cloned().collect())
            .unwrap_or_default(),
        content_tag: package_content_tag(pkg),
        tone_override: env.persisted.widget_tones.get(key).copied(),
        category_id: env
            .persisted
            .effective_category_for(pkg.id(), &pkg.manifest.widget.category)
            .to_string(),
        font_override: env.persisted.widget_fonts.get(key).cloned(),
    };
    shared_settings::add_to(&mut entry, env.persisted);
    entry
}

/// 「更多小工具」列出的項目：隨主程式提供、目前沒有安裝的小工具（保留的設定與外觀照樣用在預覽上）。
fn available_entries(
    registry: &PackageRegistry,
    persisted: &PersistedLayout,
    configs_dir: &Path,
) -> Vec<deskkit_render::ManagerAvailableWidget> {
    let env = ManagerEntryEnv {
        active_widgets: &[],
        active_specs: &[],
        widget_notes: &WidgetNotes::new(),
        persisted,
        configs_dir,
    };
    registry
        .available()
        .map(|(pkg, state)| deskkit_render::ManagerAvailableWidget {
            entry: manager_entry_for(pkg, pkg.id(), 1, &env),
            removed: state == deskkit_common::package::BundledState::Removed,
            community: None,
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn build_manager_input(
    registry: &PackageRegistry,
    active_widgets: &[ActiveWidget],
    widget_notes: &WidgetNotes,
    persisted: &PersistedLayout,
    configs_dir: &Path,
    locked: bool,
    hidden_all: bool,
    sonoma_fade: bool,
    monitors: &[MonitorDescriptor],
    latest_snap: &MaskedTelemetryBatch,
) -> ManagerCenterInput {
    let health = sample_process_health();
    let status = evaluate_process_health(health, ProcessHealthLimits::default());
    #[allow(clippy::cast_precision_loss)]
    let priv_mib = (health.private_bytes as f64) / (1024.0 * 1024.0);
    let tag = match status {
        HealthStatus::Healthy => "健康",
        HealthStatus::Warning(_) => "需注意",
    };
    let health_summary = format!(
        "Handles: {} · GDI: {} · USER: {} · 記憶體: {priv_mib:.1} MiB（{tag}）",
        health.handle_count, health.gdi_objects, health.user_objects
    );
    let wireless_summary = match latest_snap.wireless_devices {
        Some(ref devs) if !devs.is_empty() => {
            let items: Vec<String> = devs
                .iter()
                .take(3)
                .map(|d| {
                    let chg = if d.charging { "⚡" } else { "" };
                    format!("{} {chg}{}", d.name, d.level_text())
                })
                .collect();
            format!("無線週邊（{} 部）：{}", devs.len(), items.join(" · "))
        }
        _ => "無線週邊（BW-04b）：未偵測到回報電量的藍牙 / HID / XInput 裝置".to_string(),
    };

    // 「已啟用」以使用者的啟用清單為準：桌面放不下或安全模式暫停而未顯示的小工具仍是啟用狀態
    let enabled_specs = resolve_enabled_instances(registry, persisted, false);
    let active_specs = enabled_specs.as_slice();
    // 每個套件一個第一實例項目（小工具庫、「已安裝」），桌面上的其他實例緊接在後各自一項（`FP-30`）
    let mut widgets: Vec<ManagerWidgetEntry> = Vec::new();
    for pkg in registry.all() {
        let mut keys: Vec<(String, u16)> = vec![(pkg.id().to_string(), 1)];
        let mut extra: Vec<(String, u16)> = active_specs
            .iter()
            .filter_map(|(_, _, key)| deskkit_common::InstanceKey::parse(key))
            .filter(|key| key.package() == pkg.id() && !key.is_primary())
            .map(|key| (key.to_string(), key.index()))
            .collect();
        extra.sort_by_key(|(_, index)| *index);
        keys.extend(extra);
        for (key, index) in keys {
            widgets.push(manager_entry_for(
                pkg,
                &key,
                index,
                &ManagerEntryEnv {
                    active_widgets,
                    active_specs,
                    widget_notes,
                    persisted,
                    configs_dir,
                },
            ));
        }
    }
    let fonts_dir = fonts_root_for(configs_dir);
    let imported_fonts = deskkit_common::list_imported_fonts(&fonts_dir);

    ManagerCenterInput {
        // 管理中心顯示使用者手動選的主題與「跟隨系統」設定，實際套用的主題由它依系統狀態計算
        theme: persisted.theme,
        theme_follows_system: persisted.theme_follows_system,
        system_light: is_system_light_theme(),
        system_high_contrast: is_system_high_contrast(),
        high_contrast_palette: None,
        show_welcome: persisted.welcome_pending,
        initial_widget_id: None,
        pending_consent: None,
        locked,
        hidden_all,
        sonoma_fade,
        accent_follows_system: persisted.accent_follows_system,
        update_rate: persisted.update_rate,
        topology_summary: format_topology_summary(monitors),
        health_summary,
        wireless_summary,
        widgets,
        available: available_entries(registry, persisted, configs_dir),
        // 由呼叫端填入（見 `store_desk`）
        community: deskkit_render::ManagerCommunity::default(),
        autostart: current_autostart_view(),
        widget_tone: persisted.widget_tone,
        custom_categories: persisted.custom_categories.clone(),
        widget_font: persisted.widget_font.clone(),
        imported_fonts,
        fonts_dir: Some(fonts_dir),
        window_size_dip: persisted.manager_window_dip.map(|[w, h]| {
            (
                f32::from(u16::try_from(w).unwrap_or(u16::MAX)),
                f32::from(u16::try_from(h).unwrap_or(u16::MAX)),
            )
        }),
        shelf_size: persisted.manager_shelf_size,
        recovery_notice: crash_recovery::manager_notice(),
        stacks: stack_desktop::manager_stack_views(
            registry,
            (persisted, configs_dir),
            widget_notes,
        ),
        // 重新開啟管理中心時的「已解散堆疊 · 復原」由第一次 `QueryStacks` 帶入
        stack_undo: None,
        update: deskkit_render::ManagerUpdateView::default(),
        notify: deskkit_render::ManagerNotifyView::default(),
    }
}

/// 記錄一輪縮圖產生的量測結果（開啟到第一個畫格、到全部完成、記憶體增加量）。
fn log_thumbnail_stats(
    stats: &deskkit_render::ManagerThumbnailStats,
    host: Option<&live_thumbs::ThumbnailHost>,
    private_at_open: u64,
    private_now: u64,
) {
    let instances = host.map_or(0, live_thumbs::ThumbnailHost::instance_count);
    let counts = host
        .map(live_thumbs::ThumbnailHost::stats)
        .unwrap_or_default();
    #[allow(clippy::cast_precision_loss)]
    let mib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
    let delta = i128::from(private_now) - i128::from(private_at_open);
    #[allow(clippy::cast_precision_loss)]
    let delta_mib = delta as f64 / (1024.0 * 1024.0);
    tracing::info!(
        initial = stats.initial,
        open_to_first_frame_ms = stats.open_to_first_frame.as_millis(),
        open_to_first_thumbnail_ms = ?stats.open_to_first_thumbnail.map(|d| d.as_millis()),
        pending_to_settled_ms = stats.pending_to_settled.as_millis(),
        rendered = stats.rendered,
        render_ms = stats.render_time.as_millis(),
        longest_batch_ms = stats.longest_batch.as_millis(),
        sandbox_renders = counts.rendered,
        unchanged = counts.unchanged,
        sandbox_loads = counts.sandbox_loads,
        longest_load_ms = counts.longest_load.as_millis(),
        longest_content_ms = counts.longest_content.as_millis(),
        longest_raster_ms = counts.longest_raster.as_millis(),
        gpu_bitmaps = stats.gpu_bitmaps,
        gpu_kib = stats.gpu_bytes / 1024,
        cached = stats.cached,
        cpu_kib = stats.cpu_bytes / 1024,
        sandboxes = instances,
        private_mib = format!("{:.1}", mib(private_now)),
        private_delta_mib = format!("{delta_mib:+.1}"),
        "小工具庫縮圖已全部產生"
    );
}

/// 套件內容標記（版本、`manifest.toml` 雜湊、`.cwasm` 大小與修改時間）：重新安裝或升級時改變，
/// 管理中心據此讓小工具庫的縮圖失效。不讀取 `.cwasm` 內容（開啟管理中心時不做檔案雜湊）。
fn package_content_tag(pkg: &InstalledWidgetPackage) -> String {
    let (len, modified) = fs::metadata(&pkg.cwasm_path).map_or((0, 0), |meta| {
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis());
        (meta.len(), modified)
    });
    format!("{}|{}|{len}|{modified}", pkg.version(), pkg.manifest_sha256)
}

/// 一般說明：開關下方顯示的文字。
const AUTOSTART_CAPTION: &str = "登入 Windows 後自動開啟 DeskKit";

/// DeskKit 已設定自動啟動、但使用者在 Windows 的啟動設定中停用了 DeskKit 時的說明。
const AUTOSTART_BLOCKED_CAPTION: &str = "Windows 的啟動設定已停用 DeskKit，登入時不會自動啟動";

/// 把從登錄檔讀回的自動啟動狀態（與 Windows 啟動設定中的狀態）轉成管理中心的開關顯示。
///
/// `Run` 有值、但 Windows「啟動」設定把 DeskKit 關掉時，登入後不會啟動：開關顯示**關閉**（登入時實際會發生的事），
/// 說明改為 Windows 已停用並提供「開啟 Windows 啟動設定」按鈕；點開關也是開啟那個設定頁。DeskKit 不改寫該設定。
fn autostart_view_from(
    state: &Result<AutostartState, String>,
    approval: StartupApproval,
) -> AutostartView {
    match state {
        Ok(AutostartState::Enabled) if approval == StartupApproval::DisabledByUser => {
            AutostartView {
                enabled: false,
                caption: AUTOSTART_BLOCKED_CAPTION.to_string(),
                blocked_by_windows: true,
            }
        }
        Ok(AutostartState::Enabled | AutostartState::Disabled) => AutostartView {
            enabled: matches!(state, Ok(AutostartState::Enabled)),
            caption: AUTOSTART_CAPTION.to_string(),
            blocked_by_windows: false,
        },
        Ok(AutostartState::OtherLocation(command)) => AutostartView {
            enabled: false,
            caption: format!("目前會啟動另一份 DeskKit（{command}）；開啟後改為啟動這一份"),
            blocked_by_windows: false,
        },
        Err(err) => AutostartView {
            enabled: false,
            caption: format!("無法讀取開機啟動設定：{err}"),
            blocked_by_windows: false,
        },
    }
}

/// 讀取 Windows 啟動設定中 DeskKit 的狀態（只讀）。
fn current_startup_approval() -> StartupApproval {
    query_startup_approval(&RegistryValueLocation::startup_approved_run())
}

/// 目前執行檔的完整路徑（自動啟動寫入的值）。
fn current_exe_for_autostart() -> Result<PathBuf, String> {
    env::current_exe().map_err(|e| format!("無法取得執行檔路徑：{e}"))
}

fn desktop_err_text(err: &DesktopError) -> String {
    err.to_string()
}

/// 從登錄檔讀回目前的自動啟動狀態。
fn current_autostart_view() -> AutostartView {
    let state = current_exe_for_autostart().and_then(|exe| {
        query_autostart(&RegistryValueLocation::current_user_run(), &exe)
            .map_err(|e| desktop_err_text(&e))
    });
    autostart_view_from(&state, current_startup_approval())
}

/// 切換自動啟動，回傳從登錄檔讀回的實際狀態。
fn toggle_autostart(enable: bool) -> AutostartView {
    let state = current_exe_for_autostart().and_then(|exe| {
        set_autostart(&RegistryValueLocation::current_user_run(), &exe, enable)
            .map_err(|e| desktop_err_text(&e))
    });
    match &state {
        Ok(actual) => tracing::info!(enable, state = ?actual, "已變更登入時自動啟動"),
        Err(err) => tracing::warn!(enable, error = %err, "無法變更登入時自動啟動"),
    }
    autostart_view_from(&state, current_startup_approval())
}

/// 同一張天氣卡片同一個城市兩次連線的最短間隔；比小工具「立即更新」的 10 秒略短。
static WEATHER_GATE: deskkit_connect::sync_gate::SyncGate =
    deskkit_connect::sync_gate::SyncGate::new(Duration::from_secs(8));

/// 執行管理中心中各小工具觸發的專屬動作並處理其 Host API 回呼。
fn dispatch_manager_actions(
    widgets: &mut [ActiveWidget],
    actions: &[ManagerActionTrigger],
    configs_dir: &Path,
    weather_tx: Option<&mpsc::Sender<LiveUpdate>>,
) -> bool {
    let mut needs_refresh = false;
    for trigger in actions {
        if let Some(w) = widgets.iter_mut().find(|w| w.id() == trigger.widget_id) {
            let _ = w
                .sandbox
                .on_action(&trigger.action_id, trigger.payload.as_deref());
            // 與卡片上的點擊相同：讓小工具重新預約喚醒時間
            w.next_wakeup_due_ms = 0;
            w.restyled = Restyled::Action;
            w.animator.note_user_change();
            let host_actions = w.sandbox.take_host_actions();
            if dispatch_host_actions(w, &host_actions, configs_dir, weather_tx) {
                needs_refresh = true;
            }
            w.dirty = true;
        }
    }
    needs_refresh
}

/// `audio/*` Host API 動作的執行計劃（由 [`parse_audio_host_action`] 解析）。
#[derive(Debug, PartialEq)]
enum AudioControlPlan {
    /// 單一輸出裝置音量調整：增減百分比；`None` 裝置＝預設輸出裝置
    DeviceAdjust { delta: i8, device: Option<String> },
    /// 單一輸出裝置靜音切換；`None` 裝置＝預設輸出裝置
    DeviceMute(Option<String>),
    /// 設為預設輸出裝置
    SetDefault(String),
    /// 主音量絕對設定 (0–100)
    SetVolume(u8),
    /// 主音量靜音切換
    MasterMute,
    /// 主音量增減 (±10)
    MasterStep(i8),
    /// 重新列舉輸出裝置並寫回小工具設定
    RefreshDevices,
}

/// 解析 `audio/*` 動作路徑為執行計劃；非上列動詞（含 `set-volume` 參數格式錯誤）回傳 `None`。
fn parse_audio_host_action(action_path: &str) -> Option<AudioControlPlan> {
    if let Some(params) = action_path.strip_prefix("audio/device-adjust?") {
        let (delta_str, dev_id) = params.split_once('|').unwrap_or((params, ""));
        let delta = delta_str.trim().parse::<i8>().unwrap_or(5);
        let device = (!dev_id.trim().is_empty()).then(|| dev_id.trim().to_string());
        return Some(AudioControlPlan::DeviceAdjust { delta, device });
    }
    if let Some(dev_id) = action_path.strip_prefix("audio/device-mute?") {
        let device = (!dev_id.trim().is_empty()).then(|| dev_id.trim().to_string());
        return Some(AudioControlPlan::DeviceMute(device));
    }
    if let Some(dev_id) = action_path.strip_prefix("audio/set-default?") {
        return Some(AudioControlPlan::SetDefault(dev_id.trim().to_string()));
    }
    if let Some(pct_str) = action_path.strip_prefix("audio/set-volume?") {
        // 拖曳音量條的直接設定：絕對音量（0–100），格式錯誤時忽略整個請求
        let Ok(pct) = pct_str.trim().parse::<u8>() else {
            return None;
        };
        return Some(AudioControlPlan::SetVolume(pct.min(100)));
    }
    match action_path.trim() {
        "audio/mute" | "audio/toggle-mute" => Some(AudioControlPlan::MasterMute),
        "audio/vol-down" => Some(AudioControlPlan::MasterStep(-10)),
        "audio/vol-up" => Some(AudioControlPlan::MasterStep(10)),
        "audio/refresh-devices" => Some(AudioControlPlan::RefreshDevices),
        _ => None,
    }
}

/// 處理所有 `audio/*` Core Audio 混音器與主音量 Host API 指令。
fn handle_audio_host_action(widget: &mut ActiveWidget, action_path: &str) -> bool {
    let Some(plan) = parse_audio_host_action(action_path) else {
        return false;
    };
    match plan {
        // 裝置剛被拔除：不改動其他裝置
        AudioControlPlan::DeviceAdjust {
            device: Some(id), ..
        }
        | AudioControlPlan::DeviceMute(Some(id))
            if !enumerate_audio_output_devices()
                .is_ok_and(|devices| devices.iter().any(|d| d.id == id)) => {}
        AudioControlPlan::DeviceAdjust { delta, device } => {
            let _ = control_audio_device(
                device.as_deref(),
                AudioControlCommand::AdjustVolumePercent(delta),
            );
        }
        AudioControlPlan::DeviceMute(device) => {
            let _ = control_audio_device(device.as_deref(), AudioControlCommand::ToggleMute);
        }
        AudioControlPlan::SetDefault(id) => {
            // 結果確認後由 `refresh_audio_devices` 推送
            request_output_switch(widget.id(), &id);
            return true;
        }
        AudioControlPlan::SetVolume(pct) => {
            let _ = control_master_audio(AudioControlCommand::SetVolumePercent(pct));
        }
        AudioControlPlan::MasterMute => {
            let _ = control_master_audio(AudioControlCommand::ToggleMute);
        }
        AudioControlPlan::MasterStep(step) => {
            let _ = control_master_audio(AudioControlCommand::AdjustVolumePercent(step));
        }
        AudioControlPlan::RefreshDevices => {}
    }
    // 裝置清單以 COM 重新列舉後寫回設定：小工具據此更新卡面顯示（含拖曳中的音量條）
    sync_audio_devices_into_widget(widget);
    true
}

/// 以送出請求的小工具之 Manifest 檢查單一宿主動作請求；拒絕時回傳原因。
///
/// - 剪貼簿寫入需 `clipboard_write = true`
/// - `deskkit-action://…` 需在 `[permissions].host_actions` 宣告對應類別（見 `deskkit_common::host_actions`）
/// - 其他（外部連結）需 `open_uri = true`
fn authorize_host_request(
    manifest: &WidgetManifest,
    req: &HostActionRequest,
) -> Result<(), String> {
    match req {
        HostActionRequest::ClipboardWrite(_) => {
            if manifest.permissions.clipboard_write {
                Ok(())
            } else {
                Err("clipboard_write permission denied".to_string())
            }
        }
        HostActionRequest::OpenUri(uri) => match uri.strip_prefix(HOST_ACTION_SCHEME) {
            Some(action_path) => manifest
                .authorize_host_action(action_path)
                .map(|_| ())
                .map_err(|denied| denied.to_string()),
            // 外部連結：與沙盒同一個解析器與 open_uri_domains 比對；沙盒排入的已是正規化網址，
            // 這裡再要求「正規化後不變」，任何繞過沙盒佇列的字串都不會被開啟
            None => match deskkit_runtime::authorize_external_link(manifest, uri) {
                Ok(link) if link.url == *uri => Ok(()),
                Ok(_) => Err("external link is not in normalized form".to_string()),
                Err(denied) => Err(denied),
            },
        },
    }
}

/// 依觸發條件篩選小工具排隊的宿主動作後執行。
///
/// 有副作用的動作（鎖定、工作管理員、剪貼簿、外部連結、連結帳號、登入……）只接受使用者點擊
/// （`on-action`）當次產生的請求，其他來源丟棄並記錄；背景同步類動作每個小工具每個動詞有最小間隔，
/// 間隔內的請求合併為最新一筆，到期後由 [`flush_deferred_host_actions`] 送出
/// （分類見 `deskkit_common::host_actions::host_action_gate`）。
///
/// 回傳 `true` 代表動作已影響系統遙測狀態（例如 SMTC 媒體切換），建議立刻喚醒背景遙測更新。
fn dispatch_host_actions(
    widget: &mut ActiveWidget,
    actions: &[QueuedHostAction],
    configs_dir: &Path,
    weather_tx: Option<&mpsc::Sender<LiveUpdate>>,
) -> bool {
    let now_ms = current_unix_ms();
    // 首次啟動、歡迎說明關閉之前：背景連網同步先保留
    let actions = first_run_network::filter(widget.id(), actions);
    let mut allowed: Vec<HostActionRequest> = Vec::with_capacity(actions.len());
    for queued in &actions {
        let (gate, key) = host_request_gate(&queued.request);
        match widget.action_gate.submit(
            gate,
            key,
            queued.user_gesture,
            now_ms,
            accounts::mark_user_fetch(&queued.request, queued.user_gesture),
        ) {
            GateDecision::Dispatch(req) => allowed.push(req),
            GateDecision::Deferred { due_ms } => tracing::debug!(
                widget_id = widget.id(),
                action = %describe_host_request(&queued.request),
                delay_ms = due_ms.saturating_sub(now_ms),
                "背景同步請求過於頻繁，已延後並合併"
            ),
            GateDecision::RequiresUserGesture => tracing::warn!(
                widget_id = widget.id(),
                action = %describe_host_request(&queued.request),
                "已丟棄非使用者點擊觸發的宿主動作（此類動作只在使用者點擊小工具時執行）"
            ),
        }
    }
    if allowed.is_empty() {
        return false;
    }
    execute_host_actions(widget, &allowed, configs_dir, weather_tx)
}

/// 送出首次啟動時保留的背景連網同步（只對仍在桌面上的小工具）。
fn release_first_run_network(
    widgets: &mut [ActiveWidget],
    configs_dir: &Path,
    weather_tx: &mpsc::Sender<LiveUpdate>,
) {
    for (widget_id, action) in first_run_network::release() {
        if let Some(w) = widgets.iter_mut().find(|w| w.id() == widget_id) {
            let _ = dispatch_host_actions(
                w,
                std::slice::from_ref(&action),
                configs_dir,
                Some(weather_tx),
            );
        }
    }
}

/// 送出已到期的延後背景同步請求。
fn flush_deferred_host_actions(
    widget: &mut ActiveWidget,
    now_ms: u64,
    configs_dir: &Path,
    weather_tx: Option<&mpsc::Sender<LiveUpdate>>,
) -> bool {
    let due = widget.action_gate.take_due(now_ms);
    !due.is_empty() && execute_host_actions(widget, &due, configs_dir, weather_tx)
}

/// 通用 Host API 動作執行（主程式只實作標準 API，不耦合特定小工具程式碼）。
///
/// 只能由 [`dispatch_host_actions`] / [`flush_deferred_host_actions`] 在觸發條件檢查後呼叫。
#[allow(clippy::too_many_lines)]
fn execute_host_actions(
    widget: &mut ActiveWidget,
    actions: &[HostActionRequest],
    configs_dir: &Path,
    weather_tx: Option<&mpsc::Sender<LiveUpdate>>,
) -> bool {
    let mut needs_telemetry_refresh = false;
    for req in actions {
        // 以送出動作的小工具（取出佇列的這個實例）之 Manifest 再檢查一次；沙盒內已檢查過，
        // 這裡是宿主端的最後防線，任何繞過沙盒佇列的請求同樣會被擋下
        if let Err(reason) = authorize_host_request(&widget.pkg.manifest, req) {
            tracing::warn!(widget_id = widget.id(), %reason, "已拒絕未授權的宿主動作");
            continue;
        }
        match req {
            HostActionRequest::ClipboardWrite(text) => {
                let _ = write_clipboard_text(text);
            }
            HostActionRequest::OpenUri(uri) => {
                if let Some(action_path) = uri.strip_prefix(HOST_ACTION_SCHEME) {
                    if let Some(payload) = action_path.strip_prefix("notes/save\n") {
                        // 以該小工具自身獨立設定檔持久化筆記內容
                        widget
                            .config_values
                            .insert("notes_raw".to_string(), payload.to_string());
                        // 延後合併寫入（`FP-14`）：連續編輯只在最後一次變更後 0.5 秒（最多 2 秒）落盤一次
                        save_status::check_config(
                            widget.id(),
                            persist::save_widget_config_debounced(
                                configs_dir,
                                widget.id(),
                                &widget.config_values,
                            ),
                        );
                        continue;
                    }
                    if let Some(city_raw) = action_path.strip_prefix("weather/sync?") {
                        if let Some(tx) = weather_tx {
                            let tx_bg = tx.clone();
                            let target_id = widget.id().to_string();
                            let city = city_raw.trim().to_string();
                            // 剛更新過就不再連線；還沒有資料時（剛載入）一定要抓
                            let gate_key = format!("{target_id}|{city}");
                            if !WEATHER_GATE.admit(&gate_key)
                                && widget.config_values.contains_key("weather_live_state")
                            {
                                deskkit_connect::report_refresh(
                                    tx,
                                    &target_id,
                                    deskkit_common::refresh::Outcome::TooSoon,
                                );
                                continue;
                            }
                            let _ = std::thread::Builder::new()
                                .name("deskkit-weather-sync".to_string())
                                .spawn(move || match fetch_live_weather_state(&city) {
                                    Ok(state) => {
                                        let _ = tx_bg.send(LiveUpdate {
                                            widget_id: target_id.clone(),
                                            key: "weather_live_state".to_string(),
                                            value: state.to_wire_string(),
                                        });
                                        deskkit_connect::report_refresh(
                                            &tx_bg,
                                            &target_id,
                                            deskkit_common::refresh::Outcome::Done,
                                        );
                                    }
                                    Err(err) => {
                                        tracing::debug!(
                                            city = %city,
                                            error = %err,
                                            "Open-Meteo 即時天氣同步略過（離線或連線逾時）"
                                        );
                                        WEATHER_GATE.release(&gate_key);
                                        deskkit_connect::report_refresh(
                                            &tx_bg,
                                            &target_id,
                                            deskkit_common::refresh::Outcome::Failed,
                                        );
                                    }
                                });
                        }
                        continue;
                    }
                    // 要先說明風險的登入與「新增帳號」：改由設定頁處理，不在這裡開始
                    if accounts::open_page_for(widget, action_path) {
                        continue;
                    }
                    if let (Some(tx), Some(data_dir)) = (weather_tx, configs_dir.parent()) {
                        // 會拿去連線或當憑證的設定：使用者安裝的套件只給使用者輸入過的鍵
                        let connection = deskkit_common::widget_config::connection_settings(
                            &widget.config_values,
                            &deskkit_common::widget_config::user_set_keys(configs_dir, widget.id()),
                            widget.pkg.source,
                        );
                        let ctx = deskkit_connect::ActionContext {
                            widget_id: widget.package_id(),
                            instance_key: widget.id(),
                            config: &widget.config_values,
                            connection_config: &connection,
                            data_dir,
                            host_actions: &widget.pkg.manifest.permissions.host_actions,
                        };
                        accounts::update_quiet(action_path);
                        if deskkit_connect::dispatch(action_path, &ctx, tx) {
                            accounts::clear_for_action(
                                configs_dir,
                                widget.package_id(),
                                action_path,
                            );
                            continue;
                        }
                    }
                    if launcher_host::handle(widget, action_path, configs_dir)
                        || card_dialogs::handle_prompt(widget, action_path)
                        || open_targets::handle(widget, action_path)
                        || album_host::handle(widget, action_path)
                        || home_host::handle(widget, action_path)
                        || media_host::handle(widget, action_path)
                        || controls_host::handle(widget, action_path)
                        || device_options::handle(widget, action_path)
                    {
                        continue;
                    }
                    if handle_audio_host_action(widget, action_path) {
                        // 音量／靜音變更不喚醒全域遙測重採樣：小工具自身的顯示已由
                        // `sync_audio_devices_into_widget` 直接更新（設定寫回＋`widget.dirty`），
                        // `audio.volume` 遙測通道本身就有 250ms 週期。若每個拖曳取樣（約 60Hz）
                        // 都使所有通道間隔失效，PDH 差分類別的 CPU 用量會呈現 ~16ms 視窗的雜訊，
                        // 且所有效能分析小工具都會隨拖曳同步閃動。
                        continue;
                    }
                    if let Some(request) =
                        deskkit_common::media_timeline::SeekRequest::parse(action_path)
                    {
                        send_media_command(MediaControlCommand::Seek(request));
                        continue;
                    }
                    match action_path.trim() {
                        // 播放器真的改變後才重新讀取，而且只讀媒體
                        "media/play-pause" => send_media_command(MediaControlCommand::PlayPause),
                        "media/next" => send_media_command(MediaControlCommand::Next),
                        "media/prev" => send_media_command(MediaControlCommand::Previous),
                        "power/lock" => {
                            let _ = lock_workstation();
                        }
                        "system/taskmgr" => {
                            let _ = open_task_manager();
                        }
                        // 下一批遙測就是結果，由小工具自己判斷完成
                        "devices/refresh" => needs_telemetry_refresh = true,
                        "devices/copy-report" => {
                            let devs = deskkit_telemetry::last_wireless_batteries();
                            let mut report = if devs.is_empty() {
                                "DeskKit Wireless Device Report: 未偵測到回報電量的無線裝置"
                                    .to_string()
                            } else {
                                let lines: Vec<String> = devs
                                    .iter()
                                    .map(|d| {
                                        // 手機名稱常含本人姓名
                                        let phone = deskkit_telemetry::is_from_phone_link(d);
                                        let name = if phone { "手機" } else { &d.name };
                                        format!(
                                            "- {name} [{:?}] {} (charging={}, protocol={})",
                                            d.kind,
                                            d.level_text(),
                                            d.charging,
                                            d.source()
                                        )
                                    })
                                    .collect();
                                format!("DeskKit Wireless Device Report:\n{}", lines.join("\n"))
                            };
                            let notes = deskkit_telemetry::wireless_notes();
                            report.push_str(&device_options::unread_text(&notes));
                            let _ = write_clipboard_text(&report);
                        }
                        "notes/add" => {
                            // 輸入框在自己的執行緒上；送出後由 `CardDialogs::poll` 交回這個小工具
                            card_dialogs::request_note(widget);
                        }
                        _ => {}
                    }
                } else {
                    open_targets::open_link(uri);
                }
            }
        }
    }
    needs_telemetry_refresh
}

/// 實機效能基準壓測（`--benchmark`，全由獨立套件 WASM AOT 載入）。
#[allow(clippy::too_many_lines)]
fn run_live_benchmark(
    opts: &CliOptions,
    registry: &PackageRegistry,
    process_started: Instant,
) -> Result<()> {
    enable_per_monitor_dpi_v2();
    let duration_secs = opts.duration_secs.unwrap_or(12);
    let shell = locate_desktop_shell().ok();
    let monitors = usable_monitors();
    let primary_area = monitors
        .first()
        .map_or_else(primary_monitor_work_area, |m| m.work_area);

    let gpu = SharedGpuDevice::new()?;
    tracing::debug!(
        phase = "gpu",
        elapsed_ms = process_started.elapsed().as_millis(),
        "啟動階段"
    );
    let wallpaper = if opts.backdrop == BackdropMode::SelfBlurredWallpaper {
        WallpaperBlurCache::build_from_desktop(
            &gpu,
            u32::try_from(primary_area.width).unwrap_or(1920),
            u32::try_from(primary_area.height).unwrap_or(1080),
            28.0,
            None,
        )
        .cache
    } else {
        None
    };

    tracing::debug!(
        phase = "wallpaper",
        elapsed_ms = process_started.elapsed().as_millis(),
        "啟動階段"
    );
    let wasm_host = new_wasm_host(opts, None)?;
    tracing::debug!(
        phase = "wasm_host",
        elapsed_ms = process_started.elapsed().as_millis(),
        "啟動階段"
    );
    let all_pkgs = registry.all();
    let mut specs = Vec::with_capacity(opts.widget_count);
    for i in 0..opts.widget_count {
        let pkg = all_pkgs[i % all_pkgs.len()];
        // 套件數不足時同一套件放多個實例（各自獨立的實例鍵）
        let index = u16::try_from(
            i / all_pkgs.len() % usize::from(deskkit_common::MAX_INSTANCES_PER_WIDGET) + 1,
        )
        .unwrap_or(1);
        let key = deskkit_common::InstanceKey::new(pkg.id(), index)
            .map_or_else(|| pkg.id().to_string(), |k| k.to_string());
        specs.push((pkg.clone(), pkg.manifest.widget.default_size, key));
    }

    let configs_dir = default_widget_configs_dir();
    let bench_icons = enumerate_desktop_icon_rects(shell);
    let mut widgets: Vec<ActiveWidget> = Vec::with_capacity(specs.len());
    // 基準測試沒有版面檔：沒有休眠位置可參考
    let bench_dormant: HashMap<String, WidgetPlacement> = HashMap::new();
    let not_shown = spawn_missing_widgets(
        SpawnContext {
            gpu: &gpu,
            wasm_host: &wasm_host,
            desktop_owner: shell.map(|s| s.def_view_host),
            opts,
            configs_dir: &configs_dir,
        },
        &mut widgets,
        &specs,
        &monitors,
        &bench_icons,
        None,
        &bench_dormant,
        true,
    );
    if !not_shown.is_empty() {
        println!(
            "[BENCH] 注意：要求 {} 個小工具，其中 {} 個因桌面已無空位或載入失敗未顯示；以下數據僅涵蓋實際顯示的 {} 個",
            specs.len(),
            not_shown.len(),
            widgets.len()
        );
    }
    if widgets.is_empty() {
        bail!("基準測試無法顯示任何小工具（桌面沒有空位或套件載入失敗）");
    }

    tracing::debug!(
        phase = "spawn_widgets",
        elapsed_ms = process_started.elapsed().as_millis(),
        "啟動階段"
    );
    let mut paint_resources = PaintResourceCache::new(&gpu);
    let mut wasm_samples_us = Vec::with_capacity(256);
    let mut draw_samples_us = Vec::with_capacity(256);

    let now_ms = current_unix_ms();
    for w in &mut widgets {
        if w.uses_wakeup_timer() {
            let _ = w.sandbox.on_wakeup(now_ms);
        }
        w.dirty = true;
    }
    let _ = render_dirty_widgets(
        &gpu,
        &mut paint_resources,
        &mut widgets,
        wallpaper.as_ref(),
        opts.theme,
        now_ms,
        &mut wasm_samples_us,
        &mut draw_samples_us,
    )?;
    tracing::debug!(
        phase = "first_render",
        elapsed_ms = process_started.elapsed().as_millis(),
        "啟動階段"
    );
    for w in &widgets {
        w.window.show_no_activate();
    }
    let cold_start_ms = process_started.elapsed().as_secs_f64() * 1000.0;

    let worker = spawn_telemetry_worker_for_widgets(
        &widgets,
        UpdateRate::default(),
        WirelessPolicy::default(),
    );
    // 等待背景遙測執行緒完成首拍熱身（PDH / COM / 藍牙裝置列舉初始化），再開始量測穩態待機 CPU 與 Handle 穩定度
    let warmup_end = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < warmup_end {
        wait_for_ui_event(100);
        let mut warmed = false;
        let _ = pump_pending_messages(WM_APP_TELEMETRY, &mut warmed);
        if warmed {
            break;
        }
    }
    let start_metrics = ProcessMetricsSnapshot::capture_current();
    let bench_start = Instant::now();
    let bench_end = bench_start + Duration::from_secs(duration_secs);
    let mut frames_drawn = 0usize;

    while Instant::now() < bench_end {
        let remain_ms = u32::try_from(
            bench_end
                .saturating_duration_since(Instant::now())
                .as_millis(),
        )
        .unwrap_or(100)
        .min(1000);
        wait_for_ui_event(remain_ms);
        let mut got_telemetry = false;
        if !pump_pending_messages(WM_APP_TELEMETRY, &mut got_telemetry) {
            break;
        }
        let batch = if got_telemetry {
            let snap = worker.latest_snapshot();
            Some(snap)
        } else {
            None
        };
        let ts = current_unix_ms();
        for w in &mut widgets {
            if let Some(ref b) = batch {
                if w.sandbox.on_telemetry(b).is_ok_and(|(dirty, _)| dirty) {
                    w.dirty = true;
                }
            }
            if w.uses_wakeup_timer() && w.sandbox.on_wakeup(ts).is_ok_and(|(dirty, _)| dirty) {
                w.dirty = true;
            }
        }
        frames_drawn += render_dirty_widgets(
            &gpu,
            &mut paint_resources,
            &mut widgets,
            wallpaper.as_ref(),
            opts.theme,
            ts,
            &mut wasm_samples_us,
            &mut draw_samples_us,
        )?;
    }

    let elapsed_secs = bench_start.elapsed().as_secs_f64().max(0.001);
    let end_metrics = ProcessMetricsSnapshot::capture_current();
    drop(worker);

    #[allow(clippy::cast_precision_loss)]
    let cpu_delta_secs = (end_metrics
        .cpu_time_us
        .saturating_sub(start_metrics.cpu_time_us) as f64)
        / 1_000_000.0;
    let logical_cpus = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    #[allow(clippy::cast_precision_loss)]
    let idle_cpu_pct = (cpu_delta_secs / (elapsed_secs * (logical_cpus as f64))) * 100.0;

    wasm_samples_us.sort_unstable();
    draw_samples_us.sort_unstable();
    let wasm_p50 = percentile(&wasm_samples_us, 50);
    let wasm_p95 = percentile(&wasm_samples_us, 95);
    let draw_p50 = percentile(&draw_samples_us, 50);
    let draw_p95 = percentile(&draw_samples_us, 95);

    let mode_label = if cfg!(feature = "jit") {
        "WASM AOT (.cwasm, Pure Framework + JIT fallback)"
    } else {
        "WASM AOT (.cwasm, Pure No-JIT Framework)"
    };
    println!("====================================================================");
    println!("DeskKit Windows 11 實機效能基線報告 (Pure Framework + 獨立套件)");
    println!("====================================================================");
    println!("執行模式          : {mode_label}");
    println!(
        "小工具數量        : {} 個（獨立套件動態載入 + IDCompositionSurface）",
        widgets.len()
    );
    println!("壓測靜置時長      : {duration_secs}s（共重繪 {frames_drawn} 個表面幀）");
    println!("--------------------------------------------------------------------");
    println!("冷啟動至首幀      : {cold_start_ms:.2} ms   (SLA: < 200 ms WASM)");
    println!(
        "Private Bytes     : {:.2} MiB -> {:.2} MiB   (SLA 1個<18 / 10個<38 MiB)",
        bytes_to_mib(start_metrics.private_bytes),
        bytes_to_mib(end_metrics.private_bytes)
    );
    println!("待機平均 CPU      : {idle_cpu_pct:.3}%   (SLA: < 0.3% WASM)");
    println!("WASM on-render    : p50 = {wasm_p50} us, p95 = {wasm_p95} us   (Budget: < 4000 us)");
    println!("D2D+DComp 繪製    : p50 = {draw_p50} us, p95 = {draw_p95} us");
    println!(
        "系統物件計數      : Handles {} -> {}, GDI {} -> {}, USER {} -> {}",
        start_metrics.handle_count,
        end_metrics.handle_count,
        start_metrics.gdi_objects,
        end_metrics.gdi_objects,
        start_metrics.user_objects,
        end_metrics.user_objects
    );
    println!("====================================================================");
    Ok(())
}

/// 離屏輸出所有已探索套件與新版「每小工具獨立設定」管理中心分頁預覽 PNG。
#[allow(clippy::too_many_lines)]
fn run_render_preview(opts: &CliOptions, registry: &PackageRegistry, out_dir: &Path) -> Result<()> {
    fs::create_dir_all(out_dir)?;
    let gpu = SharedGpuDevice::new().or_else(|_| SharedGpuDevice::new_warp())?;
    if opts.preview_only.is_some() {
        let configs_dir = default_widget_configs_dir();
        return render_manager_previews(opts, &gpu, registry, &configs_dir, out_dir);
    }
    let mut offscreen = OffscreenRenderer::new(&gpu);
    let wasm_host = new_wasm_host(opts, None)?;
    let preview_bounds = enumerate_monitors()
        .first()
        .map_or_else(primary_monitor_work_area, |m| m.bounds);
    let preview_wallpaper = WallpaperBlurCache::build_from_desktop(
        &gpu,
        u32::try_from(preview_bounds.width).unwrap_or(1920),
        u32::try_from(preview_bounds.height).unwrap_or(1080),
        28.0,
        None,
    )
    .cache;

    let mut hub = TelemetryHub::new(WindowsTelemetryProvider::new());
    for ch in [
        TelemetryChannel::CpuUtility,
        TelemetryChannel::MemorySummary,
        TelemetryChannel::NetworkThroughput,
        TelemetryChannel::BatteryStatus,
        TelemetryChannel::WirelessDevices,
        TelemetryChannel::DiskSpace,
        TelemetryChannel::AudioVolume,
        TelemetryChannel::SystemUptime,
        TelemetryChannel::GpuEngine,
        TelemetryChannel::MediaNowPlaying,
    ] {
        hub.subscribe(ch);
    }
    for ch in PERFORMANCE_CHANNELS {
        hub.subscribe(ch);
    }
    let now_ms = current_unix_ms();
    let live_batch = hub.tick(now_ms).clone();
    let preview_performance = collect_preview_performance(&mut hub, now_ms);
    // 樣式圖使用固定的示意資料，每次輸出的數值都相同
    let style_batch = thumbnails::demo_telemetry_batch(now_ms);
    let style_performance = thumbnails::demo_performance_batch();
    let configs_dir = default_widget_configs_dir();
    let (preview_base_theme, preview_themes) = preview_widget_themes(opts.theme_explicit);

    for (pkg_index, pkg) in registry.all().into_iter().enumerate() {
        let (mut sandbox, preview_config) =
            load_package_sandbox(&wasm_host, pkg, pkg.id(), &configs_dir)?;
        feed_preview_samples(
            &mut sandbox,
            pkg,
            &live_batch,
            &preview_performance,
            now_ms,
            &preview_config,
            true,
        );

        let safe_name = pkg.id().replace('.', "_");
        let default_size = pkg.manifest.widget.default_size;
        // 每個小工具輸出：預設尺寸無桌布基準圖，以及「全部支援尺寸 × 主題」帶實際自模糊桌布的變體。
        // 指定 --theme 時基準圖與變體只用該主題；未指定時基準圖為深色、變體輸出深淺兩色
        let mut variants: Vec<(WidgetSize, ThemeMode, bool)> =
            vec![(default_size, preview_base_theme, false)];
        for size in &pkg.manifest.widget.sizes {
            for theme in &preview_themes {
                variants.push((*size, *theme, true));
            }
        }
        for (slot, (size, theme, glass)) in variants.into_iter().enumerate() {
            let (w_dip, h_dip) = size.dip_dimensions();
            let (mut nodes, _) = sandbox.on_render(ComponentFrameContext {
                size,
                width_dip: w_dip,
                height_dip: h_dip,
                dpi_scale: 1.5,
                theme,
                accent_rgba: 0x0A84_FFFF,
                timestamp_ms: now_ms,
            })?;
            media_host::dress_sample(&mut nodes);
            // 變體依序取樣桌布不同區域，檢驗玻璃材質在各種底圖上的可讀性
            let origin_x = 160 + i32::try_from((pkg_index * 7 + slot * 3) % 9).unwrap_or(0) * 190;
            let origin_y = 120 + i32::try_from((pkg_index * 5 + slot) % 4).unwrap_or(0) * 170;
            let packet = RenderPacket {
                width_dip: w_dip,
                height_dip: h_dip,
                dpi_scale: 1.5,
                theme,
                screen_origin_px: (origin_x, origin_y),
                photos: album_host::sample_photos(&nodes),
                cover: media_host::sample_cover(&nodes),
                card_hover: 0.0,
                nodes: nodes.into(),
                opacity: 1.0,
                sonoma_fade: 0.0,
                stack: deskkit_render::StackVisual::default(),
                scale: 1.0,
                outset_dip: CARD_SHADOW_OUTSET_DIP,
                lift: 0.0,
                button_states: Vec::new(),
                high_contrast: None,
                tone: WidgetToneConfig::default(),
                font_family: None,
                tile_images: None,
            };
            let backdrop = if glass {
                preview_wallpaper.as_ref()
            } else {
                None
            };
            let frame = offscreen.render_to_frame(&gpu, &packet, backdrop)?;
            let path = if glass {
                let (cols, rows) = size.grid_span();
                let theme_tag = preview_theme_tag(theme);
                out_dir
                    .join("variants")
                    .join(format!("{safe_name}_{cols}x{rows}_{theme_tag}.png"))
            } else {
                out_dir.join(format!("{safe_name}.png"))
            };
            frame.save_png(&path)?;
            if pkg.id() == "com.deskkit.weather"
                && !glass
                && size == pkg.manifest.widget.default_size
            {
                // 額外輸出天氣卡於「自訂紫羅蘭色調」、「純白動態全玻璃」與「高對比白」的驗證快照
                let mut purple_pkt = packet.clone();
                purple_pkt.tone = WidgetToneConfig {
                    enabled: true,
                    hue_deg: 280,
                    saturation_pct: 78,
                    strength_pct: 64,
                    glass_pct: deskkit_common::glass_from_opacity(84),
                    frost_white: false,
                    ..WidgetToneConfig::default()
                };
                let purple_frame =
                    offscreen.render_to_frame(&gpu, &purple_pkt, preview_wallpaper.as_ref())?;
                render_stack_shots(
                    &gpu,
                    &mut offscreen,
                    &mut sandbox,
                    &packet,
                    &pkg.manifest.widget.sizes,
                    size,
                    preview_wallpaper.as_ref(),
                    &out_dir.join("variants"),
                    now_ms,
                )?;
                purple_frame.save_png(
                    &out_dir
                        .join("variants")
                        .join("com_deskkit_weather_purple_tint.png"),
                )?;

                let mut frost_pkt = packet.clone();
                frost_pkt.tone = WidgetToneConfig {
                    enabled: true,
                    hue_deg: 210,
                    saturation_pct: 0,
                    strength_pct: 52,
                    glass_pct: deskkit_common::glass_from_opacity(26),
                    frost_white: true,
                    ..WidgetToneConfig::default()
                };
                let frost_frame =
                    offscreen.render_to_frame(&gpu, &frost_pkt, preview_wallpaper.as_ref())?;
                frost_frame.save_png(
                    &out_dir
                        .join("variants")
                        .join("com_deskkit_weather_frost_liquid.png"),
                )?;

                let mut hc_white_pkt = packet;
                hc_white_pkt.theme = ThemeMode::HighContrast;
                hc_white_pkt.high_contrast = Some(HighContrastPalette::high_contrast_white());
                hc_white_pkt.tone = WidgetToneConfig::default();
                let hc_frame = offscreen.render_to_frame(&gpu, &hc_white_pkt, None)?;
                hc_frame.save_png(
                    &out_dir
                        .join("variants")
                        .join("com_deskkit_weather_hc_white.png"),
                )?;
            } else if pkg.id() == "com.deskkit.time"
                && !glass
                && size == pkg.manifest.widget.default_size
            {
                // 額外輸出時間小工具套用自訂等寬字型（Consolas）的 150% DPI 視覺驗證快照（FP-29b）
                let mut font_pkt = packet;
                font_pkt.font_family = Some("Consolas".to_string());
                let font_frame =
                    offscreen.render_to_frame(&gpu, &font_pkt, preview_wallpaper.as_ref())?;
                font_frame.save_png(
                    &out_dir
                        .join("variants")
                        .join("com_deskkit_time_custom_font.png"),
                )?;
            }
            println!(
                "[PREVIEW] 已輸出 {} v{} -> {} ({}x{} px @ 150% DPI)",
                pkg.id(),
                pkg.version(),
                path.display(),
                frame.width_px,
                frame.height_px
            );
        }

        // 番茄鐘專注結束後的卡片（`FP-34`）
        if pkg.id() == "com.deskkit.timer" {
            notifications::render_pomodoro_finished_preview(
                &gpu,
                &mut offscreen,
                &wasm_host,
                pkg,
                &configs_dir,
                preview_wallpaper.as_ref(),
                out_dir,
                now_ms,
            )?;
        }

        // 每個「顯示風格」選項 × 全部支援尺寸（基準主題、帶自模糊桌布），供逐一檢視各種樣式組合
        for case in style_matrix::style_cases(&pkg.manifest, &preview_config)
            .iter()
            .filter(|case| case.config != preview_config)
        {
            let style_tag = case.name.replace('=', "-").replace(',', "_");
            let _ = sandbox.on_config_changed(&serialize_config_kv(&case.config));
            // 切換模式後小工具會放掉前一個模式的資料：重新餵入，否則只會畫出「更新中…」
            feed_preview_samples(
                &mut sandbox,
                pkg,
                &style_batch,
                &style_performance,
                now_ms,
                &case.config,
                false,
            );
            for (slot, size) in pkg.manifest.widget.sizes.iter().enumerate() {
                let (w_dip, h_dip) = size.dip_dimensions();
                let (mut nodes, _) = sandbox.on_render(ComponentFrameContext {
                    size: *size,
                    width_dip: w_dip,
                    height_dip: h_dip,
                    dpi_scale: 1.5,
                    theme: preview_base_theme,
                    accent_rgba: 0x0A84_FFFF,
                    timestamp_ms: now_ms,
                })?;
                media_host::dress_sample(&mut nodes);
                let packet = RenderPacket {
                    width_dip: w_dip,
                    height_dip: h_dip,
                    dpi_scale: 1.5,
                    theme: preview_base_theme,
                    screen_origin_px: (
                        160 + i32::try_from((pkg_index * 7 + slot * 3) % 9).unwrap_or(0) * 190,
                        120 + i32::try_from((pkg_index * 5 + slot) % 4).unwrap_or(0) * 170,
                    ),
                    photos: album_host::sample_photos(&nodes),
                    cover: media_host::sample_cover(&nodes),
                    card_hover: 0.0,
                    nodes: nodes.into(),
                    opacity: 1.0,
                    sonoma_fade: 0.0,
                    stack: deskkit_render::StackVisual::default(),
                    scale: 1.0,
                    outset_dip: CARD_SHADOW_OUTSET_DIP,
                    lift: 0.0,
                    button_states: Vec::new(),
                    high_contrast: None,
                    tone: WidgetToneConfig::default(),
                    font_family: None,
                    tile_images: None,
                };
                let frame = offscreen.render_to_frame(&gpu, &packet, preview_wallpaper.as_ref())?;
                let (cols, rows) = size.grid_span();
                let path = out_dir
                    .join("styles")
                    .join(format!("{safe_name}_{style_tag}_{cols}x{rows}.png"));
                frame.save_png(&path)?;
            }
        }
        let _ = sandbox.on_config_changed(&serialize_config_kv(&preview_config));
        if pkg.id() == deskkit_common::launcher::LAUNCHER_WIDGET_ID {
            launcher_preview::render_samples(
                &mut launcher_preview::PreviewTarget {
                    gpu: &gpu,
                    offscreen: &mut offscreen,
                    wallpaper: preview_wallpaper.as_ref(),
                    out_dir,
                    now_ms,
                },
                &mut sandbox,
                &pkg.manifest.widget.sizes,
                &preview_config,
            )?;
        }
        if pkg.id() == "com.deskkit.album" {
            album_host::preview::render(
                &mut launcher_preview::PreviewTarget {
                    gpu: &gpu,
                    offscreen: &mut offscreen,
                    wallpaper: preview_wallpaper.as_ref(),
                    out_dir,
                    now_ms,
                },
                &mut sandbox,
                &pkg.manifest.widget.sizes,
                &preview_config,
            )?;
        }
    }

    render_manager_previews(opts, &gpu, registry, &configs_dir, out_dir)
}

/// `--render-preview` 小工具預覽的主題：指定 `--theme` 時基準圖與變體都用該主題；
/// 未指定時基準圖為深色、變體輸出深淺兩色。回傳 `(基準主題, 變體主題)`。
fn preview_widget_themes(explicit: Option<ThemeMode>) -> (ThemeMode, Vec<ThemeMode>) {
    explicit.map_or_else(
        || (ThemeMode::Dark, vec![ThemeMode::Dark, ThemeMode::Light]),
        |theme| (theme, vec![theme]),
    )
}

/// 預覽檔名中的主題標記。
const fn preview_theme_tag(theme: ThemeMode) -> &'static str {
    match theme {
        ThemeMode::Dark => "dark",
        ThemeMode::Light => "light",
        ThemeMode::Tinted => "tinted",
        ThemeMode::HighContrast => "high-contrast",
    }
}

/// 管理中心預覽圖的「堆疊」群組：前三個同尺寸可疊的小工具組成一個堆疊（第二個在最上面）。
fn preview_stack_views(registry: &PackageRegistry) -> Vec<deskkit_render::ManagerStackView> {
    let members: Vec<deskkit_render::ManagerStackMember> = registry
        .all()
        .into_iter()
        .take(3)
        .enumerate()
        .map(|(i, pkg)| deskkit_render::ManagerStackMember {
            key: pkg.id().to_string(),
            name: pkg.manifest.widget.name.clone(),
            available: i != 2,
            reason: (i == 2).then_some(deskkit_common::ui_copy::MANAGER_STACK_REASON_LOAD_FAILED),
        })
        .collect();
    if members.len() < 2 {
        return Vec::new();
    }
    vec![deskkit_render::ManagerStackView {
        stack_id: "stack-1".to_string(),
        members,
        active: 1,
        auto_rotate: true,
    }]
}

/// 管理中心預覽圖的基準輸入（全部啟用、深色、手動主題）。
fn preview_manager_input(registry: &PackageRegistry, configs_dir: &Path) -> ManagerCenterInput {
    let preview_monitors = enumerate_monitors();
    let health = sample_process_health();
    #[allow(clippy::cast_precision_loss)]
    let priv_mib = (health.private_bytes as f64) / (1024.0 * 1024.0);
    // 每三個套件啟用一個：小工具庫與側邊欄同時看得到「顯示中」與「未顯示」
    let widgets: Vec<ManagerWidgetEntry> = registry
        .all()
        .into_iter()
        .enumerate()
        .map(|(idx, pkg)| {
            let mut entry = ManagerWidgetEntry {
                manifest: pkg.manifest.clone(),
                instance_key: pkg.id().to_string(),
                instance_index: 1,
                source: pkg.source,
                enabled: idx % 3 == 0,
                selected_size: pkg.manifest.widget.default_size,
                config_values: load_widget_config_dpapi(configs_dir, &pkg.manifest, pkg.id()),
                status_note: None,
                load_failed: false,
                safe_mode_paused: false,
                card_changed_settings: Vec::new(),
                content_tag: package_content_tag(pkg),
                tone_override: None,
                category_id: deskkit_common::default_category_for(
                    pkg.id(),
                    &pkg.manifest.widget.category,
                    &[],
                )
                .to_string(),
                font_override: None,
            };
            shared_settings::add_to(&mut entry, &PersistedLayout::default());
            entry
        })
        .collect();
    ManagerCenterInput {
        theme: ThemeMode::Dark,
        theme_follows_system: false,
        system_light: false,
        system_high_contrast: false,
        high_contrast_palette: None,
        show_welcome: false,
        initial_widget_id: None,
        pending_consent: None,
        locked: false,
        hidden_all: false,
        sonoma_fade: false,
        accent_follows_system: deskkit_common::system_prefs::accent_follows_system(),
        update_rate: UpdateRate::default(),
        topology_summary: format_topology_summary(&preview_monitors),
        health_summary: format!(
            "Handles: {} · GDI: {} · USER: {} · 記憶體: {priv_mib:.1} MiB（健康）",
            health.handle_count, health.gdi_objects, health.user_objects
        ),
        wireless_summary: "無線週邊（2 部）：MX Master 3S 78% · AirPods Pro 12%".to_string(),
        widgets,
        available: Vec::new(),
        community: deskkit_render::ManagerCommunity::default(),
        autostart: AutostartView {
            enabled: false,
            caption: AUTOSTART_CAPTION.to_string(),
            blocked_by_windows: false,
        },
        widget_tone: WidgetToneConfig::default(),
        custom_categories: Vec::new(),
        widget_font: String::new(),
        imported_fonts: Vec::new(),
        fonts_dir: None,
        window_size_dip: None,
        shelf_size: None,
        recovery_notice: None,
        stacks: preview_stack_views(registry),
        stack_undo: None,
        update: deskkit_render::ManagerUpdateView::default(),
        notify: deskkit_render::ManagerNotifyView::default(),
    }
}

/// 預覽用的第三方升級同意面板：以一個官方套件為底，改成第三方 ID，並讓新版多要求幾項權限。
fn preview_consent_view(registry: &PackageRegistry) -> Option<ManagerConsentView> {
    let base = registry
        .get("com.deskkit.weather")
        .or_else(|| registry.all().into_iter().next())?;
    let mut candidate = base.manifest.clone();
    candidate.widget.id = "com.example.weather-plus".to_string();
    candidate.widget.name = "天氣 Plus".to_string();
    candidate.widget.author = "Example Studio".to_string();
    candidate.widget.version = deskkit_common::semver::Version::new(1, 3, 0);
    let mut installed = candidate.clone();
    installed.widget.version = deskkit_common::semver::Version::new(1, 2, 0);
    installed.permissions.clipboard_write = false;
    installed.permissions.open_uri = false;
    candidate.permissions.clipboard_write = true;
    // 沒有列出網域的外部連結（較高風險標示），以及說明最長的宿主動作 audio.control（檢查兩行不截斷）
    candidate.permissions.open_uri = true;
    candidate.permissions.open_uri_domains.clear();
    for action in ["audio.control", "media.control", "power.lock"] {
        if !candidate
            .permissions
            .host_actions
            .iter()
            .any(|a| a == action)
        {
            candidate.permissions.host_actions.push(action.to_string());
        }
    }
    candidate
        .permissions
        .network_http
        .push("api.example.com".to_string());
    Some(ManagerConsentView {
        summary: build_consent_summary(&candidate, Some(&installed)),
        source_dir: r"C:\Users\使用者\Downloads\weather-plus".to_string(),
        community: None,
    })
}

/// 輸出管理中心截圖：各分頁的深色與淺色，以及歡迎說明、空狀態、載入失敗、高對比與安裝同意面板。
fn render_manager_previews(
    opts: &CliOptions,
    gpu: &SharedGpuDevice,
    registry: &PackageRegistry,
    configs_dir: &Path,
    out_dir: &Path,
) -> Result<()> {
    let base = preview_manager_input(registry, configs_dir);
    let mut shots = themed_preview_shots(&base, registry);
    shots.extend(high_contrast_preview_shots(&base, registry));
    shots.extend(focus_preview_shots(&base, registry));
    shots.extend(shelf_preview_shots(&base));
    shots.extend(store_preview_shots(&base));
    shots.extend(community_preview_shots(&base));
    shots.extend(instances::preview_shots(&base));
    shots.extend(settings_preview_shots(&base));
    shots.extend(device_menu_shots(&base));
    shots.extend(home_host::preview::shots(&base));
    shots.extend(device_notes_shots(&base));
    shots.extend(list_preview_shots(&base));
    // 「情境」群組、匯入工作表與訊息（`R-27`；淺色、深色與高對比）
    shots.extend(scenes::preview_shots(&base));
    // 小工具庫與設定頁的縮圖：與實機相同，以獨立的沙盒實例與固定示意資料產生
    let mut thumbs = PreviewThumbnails::new(gpu, new_wasm_host(opts, None)?);
    let wanted = |name: &str| {
        let parts = opts.preview_only.as_deref();
        parts.is_none_or(|parts| parts.split(',').any(|part| name.contains(part)))
    };
    for (input, mut overlay, tab_idx, name) in shots {
        if tab_idx >= MANAGER_FIRST_WIDGET_TAB + input.widgets.len() || !wanted(&name) {
            continue;
        }
        // 「載入中」示範骨架佔位框：不放任何縮圖
        let wants_thumbnails = (tab_idx == MANAGER_TAB_GALLERY
            || tab_idx >= MANAGER_FIRST_WIDGET_TAB)
            && !name.contains("loading");
        if wants_thumbnails && overlay.thumbnails.is_empty() {
            // 「沒有資料」：未登入、尚未更新時改畫示意內容，旁邊標示「示意」
            overlay.thumbnails = thumbs.for_input(
                gpu,
                registry,
                &input,
                overlay.shelf_size,
                name.contains("empty"),
            );
            store_desk::preview::borrow_pictures(
                &mut overlay.thumbnails,
                &input,
                overlay.shelf_size,
            );
            // 「部分完成」：看得見的前幾張已經好了，其餘仍是骨架佔位框（`FP-15`）
            if name.contains("partial") {
                overlay.thumbnails.truncate(PREVIEW_PARTIAL_THUMBNAILS);
            }
        }
        let path = out_dir.join(format!("{name}.png"));
        // 文字大小 150%：與實機相同，以 DPI 倍率 × 文字倍率整體放大
        let scale = if name.ends_with("_text150") {
            2.25
        } else {
            1.5
        };
        render_manager_preview_png_with(gpu, &input, &overlay, tab_idx, scale, &path)?;
        println!(
            "[PREVIEW] 已輸出 {} (分頁 {tab_idx}，倍率 {scale})",
            path.display()
        );
    }
    if opts.preview_only.is_some() {
        return accounts::render_previews(gpu, registry, &base, &mut thumbs, (out_dir, &wanted));
    }
    render_glass_previews(gpu, registry, &base, &mut thumbs, out_dir)?;
    accounts::render_previews(gpu, registry, &base, &mut thumbs, (out_dir, &|_| true))?;
    render_system_prefs_previews(gpu, registry, &base, &mut thumbs, out_dir)?;
    render_readme_previews(gpu, &base, out_dir)
}

/// 完全透明的卡片在小工具庫、設定頁與外觀頁的樣子：縮圖底下是 Windows 內建的桌布（與實機相同的畫法）。
fn render_glass_previews(
    gpu: &SharedGpuDevice,
    registry: &PackageRegistry,
    base: &ManagerCenterInput,
    thumbs: &mut PreviewThumbnails,
    out_dir: &Path,
) -> Result<()> {
    let file = Path::new(r"C:\Windows\Web\Wallpaper\Windows\img0.jpg");
    if !file.is_file() {
        return Ok(());
    }
    thumbs.set_wallpaper(
        WallpaperBlurCache::build_from_file(gpu, file.to_path_buf(), 1920, 1080, 28.0).ok(),
    );
    let stocks = base
        .widgets
        .iter()
        .position(|w| w.manifest.widget.id == "com.deskkit.stocks");
    let tall = (1000.0, 900.0);
    // 最窄的視窗也要放得下每一列；高對比不使用玻璃
    let narrow = (740.0, 1500.0);
    for (page, tab, window) in [
        ("shelf", Some(MANAGER_TAB_GALLERY), tall),
        (
            "settings",
            stocks.map(|i| MANAGER_FIRST_WIDGET_TAB + i),
            tall,
        ),
        ("look", stocks.map(|i| MANAGER_FIRST_WIDGET_TAB + i), narrow),
        ("appearance", Some(MANAGER_TAB_APPEARANCE), tall),
    ] {
        let Some(tab) = tab else { continue };
        for theme in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::HighContrast] {
            let mut input = base.clone();
            input.theme = theme;
            input.widget_tone.glass_pct = 0;
            if let (true, Some(i)) = (page == "look", stocks) {
                input.widgets[i].tone_override = Some(input.widget_tone);
            }
            if theme == ThemeMode::HighContrast {
                input.system_high_contrast = true;
                input.high_contrast_palette = Some(HighContrastPalette::high_contrast_black());
            }
            let overlay = ManagerPreviewOverlay {
                window_size_dip: Some(window),
                look_open: page == "look",
                thumbnails: thumbs.for_input(gpu, registry, &input, None, false),
                ..ManagerPreviewOverlay::default()
            };
            let name = format!("manager_glass_clear_{page}_{theme:?}").to_lowercase();
            let path = out_dir.join(format!("{name}.png"));
            render_manager_preview_png_with(gpu, &input, &overlay, tab, 1.5, &path)?;
            println!("[PREVIEW] 已輸出 {}", path.display());
        }
    }
    thumbs.set_wallpaper(None);
    // Windows 關閉透明效果時的說明
    let prefs = deskkit_common::system_prefs::current();
    deskkit_common::system_prefs::store(deskkit_common::system_prefs::SystemPrefs {
        transparency: false,
        ..prefs
    });
    for (theme, window) in [(ThemeMode::Dark, narrow), (ThemeMode::Light, tall)] {
        let mut input = base.clone();
        input.theme = theme;
        input.widget_tone.glass_pct = 0;
        let overlay = ManagerPreviewOverlay {
            window_size_dip: Some(window),
            ..ManagerPreviewOverlay::default()
        };
        let name = format!("manager_glass_opaque_{theme:?}").to_lowercase();
        let path = out_dir.join(format!("{name}.png"));
        render_manager_preview_png_with(gpu, &input, &overlay, MANAGER_TAB_APPEARANCE, 1.5, &path)?;
        println!("[PREVIEW] 已輸出 {}", path.display());
    }
    deskkit_common::system_prefs::store(prefs);
    Ok(())
}

/// README 的示意圖：「情境」群組（三個情境與「通知」群組）與「軟體更新」（有新版 v0.8.0）。
/// 捲動位置依實際版面計算（[`ManagerPreviewSection`]），版面改變時群組標題仍在頂端附近。
fn render_readme_previews(
    gpu: &SharedGpuDevice,
    base: &ManagerCenterInput,
    out_dir: &Path,
) -> Result<()> {
    for (input, overlay, tab, name) in readme_preview_shots(base) {
        let path = out_dir.join(format!("{name}.png"));
        render_manager_preview_png_with(gpu, &input, &overlay, tab, 1.5, &path)?;
        println!(
            "[PREVIEW] 已輸出 {} (分頁 {tab} @ 150% 倍率)",
            path.display()
        );
    }
    Ok(())
}

/// [`render_readme_previews`] 的輸入：沒有任何載入失敗的列；淺色與深色各一張。
fn readme_preview_shots(base: &ManagerCenterInput) -> Vec<PreviewShot> {
    let mut clean = base.clone();
    for entry in &mut clean.widgets {
        entry.status_note = None;
        entry.load_failed = false;
    }
    // 「情境」：工作（作用中，6 個小工具）、居家、簡報模式；下方「通知」列出倒數日與番茄鐘
    let mut rows: Vec<deskkit_render::ManagerNotifyRow> = clean
        .widgets
        .iter()
        .filter(|e| e.is_primary_instance() && e.manifest.permissions.notifications)
        .map(|e| notifications::notify_row(&e.manifest, true))
        .collect();
    rows.sort_by_key(|row| !row.widget_id.contains("countdown"));
    let mut scenes_input = clean.clone();
    scenes_input.notify = deskkit_render::ManagerNotifyView {
        global_enabled: true,
        system: deskkit_render::ManagerNotifySystem::Allowed,
        rows,
        reset_notice: false,
    };
    let scenes_overlay = ManagerPreviewOverlay {
        scenes: Some(scenes::preview_view(scenes::preview_rows())),
        scroll_to_section: Some(deskkit_render::ManagerPreviewSection::Scenes),
        ..ManagerPreviewOverlay::default()
    };
    // 「軟體更新」：目前 v0.7.0，有新版 v0.8.0
    let current = deskkit_common::semver::Version::new(0, 7, 0);
    let next = deskkit_common::semver::Version::new(0, 8, 0);
    let mut info = preview_release_info(&next);
    info.notes_summary =
        "管理中心重新設計；修正排版與右鍵問題；AI 使用量同時顯示三個帳號".to_string();
    let mut update_input = clean;
    update_input.update = updater::update_view(
        &updater::UpdateState::Available(info),
        &updater::ViewContext {
            current: Some(&current),
            can_install: true,
            now: 1_800_000_000,
            ..updater::ViewContext::default()
        },
    );
    let update_overlay = ManagerPreviewOverlay {
        about_version: Some(current.to_string()),
        scroll_to_section: Some(deskkit_render::ManagerPreviewSection::Updates),
        ..ManagerPreviewOverlay::default()
    };
    let mut shots = Vec::new();
    for (theme, tag) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
        let mut scenes_shot = scenes_input.clone();
        scenes_shot.theme = theme;
        shots.push((
            scenes_shot,
            scenes_overlay.clone(),
            MANAGER_TAB_PACKAGES,
            format!("manager_readme_scenes_{tag}"),
        ));
        let mut update_shot = update_input.clone();
        update_shot.theme = theme;
        shots.push((
            update_shot,
            update_overlay.clone(),
            MANAGER_TAB_PACKAGES,
            format!("manager_readme_update_{tag}"),
        ));
    }
    shots
}

/// 一張系統偏好預覽：檔名、Windows 強調色與淺一階（`AccentLight1`）、使用者是否選「跟隨系統」、
/// 文字倍率、主題、分頁、是否把外觀頁的開關全部打開並捲到「桌面」開關（檢查開關軌道與圓鈕的對比）。
struct SystemPrefsShot {
    name: &'static str,
    accent: Option<(deskkit_common::ColorRgba, deskkit_common::ColorRgba)>,
    follow_system: bool,
    text_scale: f32,
    theme: ThemeMode,
    tab: usize,
    toggles_on: bool,
}

/// 開關全開的預覽往下捲動的距離（DIP）：「桌面」開關卡片位於標題列下方。
const PREVIEW_TOGGLES_SCROLL_DIP: f32 = 796.0;

/// 系統偏好預覽清單（`FP-23`）：Windows 預設藍、橘、綠、黃四種強調色（深色外觀用淺一階）、
/// 開關全開的外觀頁，以及文字大小 150%。
fn system_prefs_preview_shots() -> Vec<SystemPrefsShot> {
    use deskkit_common::system_prefs::color_from_argb_bytes as argb;
    // Windows 11 調色盤：(Accent, AccentLight1)；索引 0 為 DeskKit 藍（不跟隨系統色）
    let palette = [
        None,
        Some((argb(255, 0x00, 0x78, 0xD4), argb(255, 0x00, 0x91, 0xF8))),
        Some((argb(255, 0xFF, 0x8C, 0x00), argb(255, 0xFF, 0xA5, 0x3D))),
        Some((argb(255, 0x10, 0x7C, 0x10), argb(255, 0x3C, 0x9C, 0x3C))),
        Some((argb(255, 0xFF, 0xB9, 0x00), argb(255, 0xFF, 0xCB, 0x3D))),
    ];
    let (appearance, gallery, widget) = (
        MANAGER_TAB_APPEARANCE,
        MANAGER_TAB_GALLERY,
        MANAGER_FIRST_WIDGET_TAB,
    );
    // (檔名, 強調色索引, 文字 150%, 深色, 分頁, 開關全開)；一列一張，表格保持單行
    #[rustfmt::skip]
    let rows = [
        ("accent_stock_appearance_light", 1, false, false, appearance, false),
        ("accent_stock_appearance_dark", 1, false, true, appearance, false),
        ("accent_orange_appearance_dark", 2, false, true, appearance, false),
        ("accent_orange_appearance_light", 2, false, false, appearance, false),
        ("accent_orange_gallery_light", 2, false, false, gallery, false),
        ("accent_green_appearance_dark", 3, false, true, appearance, false),
        ("accent_green_widget_light", 3, false, false, widget, false),
        ("accent_yellow_appearance_light", 4, false, false, appearance, false),
        ("accent_yellow_appearance_dark", 4, false, true, appearance, false),
        ("accent_yellow_toggles_light", 4, false, false, appearance, true),
        ("accent_yellow_toggles_dark", 4, false, true, appearance, true),
        // 選「DeskKit 藍」：Windows 強調色為橘，但所有元件維持 DeskKit 藍（綠色開關）
        ("deskkit_blue_toggles_light", 2, false, false, appearance, true),
        ("text150_appearance_light", 0, true, false, appearance, false),
        ("text150_gallery_dark", 0, true, true, gallery, false),
        ("text150_instances_light", 0, true, false, widget, false),
        ("text150_instances_dark", 0, true, true, widget, false),
        ("text150_widget_light", 0, true, false, widget, false),
    ];
    rows.into_iter()
        .map(
            |(name, accent, text150, dark, tab, toggles_on)| SystemPrefsShot {
                name,
                accent: palette.get(accent).copied().flatten(),
                follow_system: !name.starts_with("deskkit_blue"),
                text_scale: if text150 { 1.5 } else { 1.0 },
                theme: if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                },
                tab,
                toggles_on,
            },
        )
        .collect()
}

/// 系統偏好預覽（`FP-23`）：Windows 強調色（預設藍、橘、綠、黃）、開關全開與 Windows 文字大小 150%。
///
/// 強調色與文字大小來自全程式共用的系統偏好快取；每組畫完即還原，不影響其他預覽。
fn render_system_prefs_previews(
    gpu: &SharedGpuDevice,
    registry: &PackageRegistry,
    base: &ManagerCenterInput,
    thumbs: &mut PreviewThumbnails,
    out_dir: &Path,
) -> Result<()> {
    use deskkit_common::system_prefs::store;
    let saved = deskkit_common::system_prefs::current();
    let saved_follow = deskkit_common::system_prefs::accent_follows_system();
    // 不論成功或失敗都還原系統偏好快取（錯誤提早返回時也不影響之後的預覽）
    let result = render_system_prefs_shots(gpu, registry, base, thumbs, out_dir)
        .and_then(|()| render_accent_feature_previews(gpu, base, out_dir));
    store(saved);
    deskkit_common::system_prefs::set_accent_follows_system(saved_follow);
    result
}

/// [`render_system_prefs_previews`] 的表列預覽（呼叫端負責還原系統偏好快取）。
fn render_system_prefs_shots(
    gpu: &SharedGpuDevice,
    registry: &PackageRegistry,
    base: &ManagerCenterInput,
    thumbs: &mut PreviewThumbnails,
    out_dir: &Path,
) -> Result<()> {
    use deskkit_common::system_prefs::{SystemPrefs, store};
    for shot in system_prefs_preview_shots() {
        let SystemPrefsShot {
            name,
            accent,
            follow_system,
            text_scale,
            theme,
            tab: tab_idx,
            toggles_on,
        } = shot;
        deskkit_common::system_prefs::set_accent_follows_system(follow_system);
        store(SystemPrefs {
            reduce_motion: false,
            system_accent: accent.map(|a| a.0),
            system_accent_light: accent.map(|a| a.1),
            text_scale,
            transparency: true,
        });
        let mut input = if name.contains("instances") {
            instances::preview_desktop(base, 16)
        } else {
            base.clone()
        };
        input.theme = theme;
        input.theme_follows_system = false;
        input.accent_follows_system = follow_system;
        if toggles_on {
            input.locked = true;
            input.sonoma_fade = true;
            input.autostart.enabled = true;
        }
        let overlay = ManagerPreviewOverlay {
            thumbnails: if tab_idx == MANAGER_TAB_APPEARANCE {
                Vec::new()
            } else {
                thumbs.for_input(gpu, registry, &input, None, false)
            },
            content_scroll: if toggles_on {
                PREVIEW_TOGGLES_SCROLL_DIP
            } else {
                0.0
            },
            ..ManagerPreviewOverlay::default()
        };
        // 文字大小 150%：與實機相同，以 DPI 倍率 × 文字倍率整體放大
        let scale = 1.5 * text_scale;
        let path = out_dir.join(format!("manager_{name}.png"));
        render_manager_preview_png_with(gpu, &input, &overlay, tab_idx, scale, &path)?;
        println!(
            "[PREVIEW] 已輸出 {} (分頁 {tab_idx} @ {:.0}% 倍率)",
            path.display(),
            scale * 100.0
        );
    }
    Ok(())
}

/// 跟隨系統強調色（黃色，最難讀的情況）時的「軟體更新」卡片（Wave 10：連結與進度條）與
/// 「情境」列（11E：作用中的打勾與改名欄外框）：都要用守門後的強調色（`FP-23`）。
/// 呼叫端負責還原系統偏好快取。
fn render_accent_feature_previews(
    gpu: &SharedGpuDevice,
    base: &ManagerCenterInput,
    out_dir: &Path,
) -> Result<()> {
    use deskkit_common::system_prefs::{SystemPrefs, color_from_argb_bytes as argb, store};
    deskkit_common::system_prefs::set_accent_follows_system(true);
    store(SystemPrefs {
        reduce_motion: false,
        system_accent: Some(argb(255, 0xFF, 0xB9, 0x00)),
        system_accent_light: Some(argb(255, 0xFF, 0xCB, 0x3D)),
        text_scale: 1.0,
        transparency: true,
    });
    let updates = update_preview_shots(base)
        .into_iter()
        .filter(|(_, _, _, name)| *name == "manager_update_downloading")
        .flat_map(|(input, overlay, tab, _)| {
            [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")].map(|(theme, tag)| {
                let mut input = input.clone();
                input.theme = theme;
                (
                    input,
                    overlay.clone(),
                    tab,
                    format!("manager_accent_yellow_update_downloading_{tag}"),
                )
            })
        });
    let scene_rows =
        scenes::preview_shots(base)
            .into_iter()
            .filter_map(|(input, overlay, tab, name)| {
                let tag = name.strip_prefix("manager_tab_appearance_scenes_rename_")?;
                Some((
                    input,
                    overlay,
                    tab,
                    format!("manager_accent_yellow_scenes_rename_{tag}"),
                ))
            });
    for (mut input, overlay, tab, name) in updates.chain(scene_rows) {
        input.theme_follows_system = false;
        input.accent_follows_system = true;
        let path = out_dir.join(format!("{name}.png"));
        render_manager_preview_png_with(gpu, &input, &overlay, tab, 1.5, &path)?;
        println!(
            "[PREVIEW] 已輸出 {} (分頁 {tab} @ 150% 倍率)",
            path.display()
        );
    }
    Ok(())
}

/// 「部分完成」預覽圖中已產生的縮圖數（第一張卡片的小、中型已好，同一張卡片的大型仍是骨架，一眼看得到兩種狀態）。
const PREVIEW_PARTIAL_THUMBNAILS: usize = 2;

/// 一張管理中心預覽圖：輸入、執行期狀態、分頁與檔名（不含副檔名）。
type PreviewShot = (ManagerCenterInput, ManagerPreviewOverlay, usize, String);

/// 載入失敗的預覽：第 2～4 個小工具分別示範「未受信任」「版本不相容」「檔案損毀」的說明。
fn preview_failed_input(base: &ManagerCenterInput) -> ManagerCenterInput {
    let mut failed = base.clone();
    let failure_reasons = [
        NOTE_UNTRUSTED.to_string(),
        deskkit_common::user_messages::compatibility_error_zh(
            &deskkit_common::CompatibilityError::HostTooOld {
                id: "天氣 Plus".to_string(),
                required: deskkit_common::semver::Version::new(0, 9, 0),
                host: deskkit_common::semver::Version::new(0, 1, 0),
            },
        ),
        NOTE_LOAD_FAILED.to_string(),
    ];
    for (entry, reason) in failed.widgets.iter_mut().skip(1).zip(failure_reasons) {
        entry.status_note = Some(reason);
        entry.load_failed = true;
    }
    failed
}

/// 意外結束的復原說明與安全模式（`FP-18`）的預覽：復原說明疊在歡迎說明之上、安全模式
/// （一般寬度與最小視窗寬度）以及安全模式下的「系統」。
fn recovery_preview_shots(
    base: &ManagerCenterInput,
    welcome: &ManagerCenterInput,
) -> Vec<(
    ManagerCenterInput,
    ManagerPreviewOverlay,
    usize,
    &'static str,
)> {
    let none = ManagerPreviewOverlay::default();
    let mut recovered = welcome.clone();
    recovered.recovery_notice = Some(deskkit_render::ManagerRecoveryNotice::Recovered {
        when: "今天 14:32".to_string(),
        auto_restarted: true,
        has_reports: true,
    });
    let notice = |suspect: Option<String>| {
        Some(deskkit_render::ManagerRecoveryNotice::SafeMode {
            crashes: crash_recovery::SAFE_MODE_CRASH_THRESHOLD,
            has_reports: true,
            suspect,
        })
    };
    // 全部都已逐一載入：卡片改為「結束安全模式」
    let mut safe_mode_done = base.clone();
    safe_mode_done.recovery_notice = notice(None);
    // 安全模式：兩個已啟用的小工具被暫停（小工具改顯示「載入」、勾選轉淡；「系統」集中成一組）
    let mut safe_mode = base.clone();
    let mut paused_ids = Vec::new();
    for entry in safe_mode.widgets.iter_mut().filter(|e| e.enabled).take(2) {
        entry.safe_mode_paused = true;
        entry.status_note = Some(NOTE_SAFE_MODE.to_string());
        paused_ids.push(entry.manifest.widget.id.clone());
    }
    safe_mode.recovery_notice = notice(None);
    // 安全模式中載入後又意外結束：該小工具標示「可能導致意外結束」
    let mut safe_mode_suspect = safe_mode.clone();
    safe_mode_suspect.recovery_notice = notice(paused_ids.first().cloned());
    let mut shots = vec![
        (
            recovered,
            none.clone(),
            MANAGER_TAB_GALLERY,
            "manager_recovered",
        ),
        (
            safe_mode.clone(),
            none.clone(),
            MANAGER_TAB_GALLERY,
            "manager_safe_mode",
        ),
        // 最小視窗寬度：按鈕改排在說明下方，文字不裁切
        (
            safe_mode.clone(),
            ManagerPreviewOverlay {
                window_size_dip: Some((740.0, 480.0)),
                ..ManagerPreviewOverlay::default()
            },
            MANAGER_TAB_GALLERY,
            "manager_safe_mode_narrow",
        ),
        (
            safe_mode,
            none.clone(),
            MANAGER_TAB_PACKAGES,
            "manager_safe_mode_packages",
        ),
        (
            safe_mode_suspect.clone(),
            none.clone(),
            MANAGER_TAB_GALLERY,
            "manager_safe_mode_suspect",
        ),
        (
            safe_mode_suspect,
            none.clone(),
            MANAGER_TAB_PACKAGES,
            "manager_safe_mode_suspect_packages",
        ),
        (
            safe_mode_done,
            none,
            MANAGER_TAB_GALLERY,
            "manager_safe_mode_done",
        ),
    ];
    shots.extend(instance_preview_shots(base));
    shots
}

/// 同一小工具放兩個（`FP-30`）：第二個實例的設定頁與「系統」。
fn instance_preview_shots(
    base: &ManagerCenterInput,
) -> Vec<(
    ManagerCenterInput,
    ManagerPreviewOverlay,
    usize,
    &'static str,
)> {
    let mut input = base.clone();
    let Some((idx, first)) = input.widgets.iter().enumerate().find(|(_, e)| e.enabled) else {
        return Vec::new();
    };
    let mut second = first.clone();
    second.instance_key = format!("{}#2", second.manifest.widget.id);
    second.instance_index = 2;
    input.widgets.insert(idx + 1, second);
    let none = ManagerPreviewOverlay::default();
    vec![
        (
            input.clone(),
            none.clone(),
            MANAGER_FIRST_WIDGET_TAB + idx + 1,
            "manager_instance_detail",
        ),
        (
            input,
            none,
            MANAGER_TAB_PACKAGES,
            "manager_instance_packages",
        ),
    ]
}

/// 小工具設定頁（T4.1）：每個官方套件的整頁（深色收合「進階設定」、淺色展開、高對比展開），
/// 以及開啟中的下拉選單（往下、往上翻、23 個選項捲動）與最小視窗大小。
#[allow(clippy::too_many_lines)]
fn settings_preview_shots(base: &ManagerCenterInput) -> Vec<PreviewShot> {
    // 高到放得下整頁：一張圖就看得到全部設定
    const PAGE: (f32, f32) = (820.0, 1700.0);
    let mut shots: Vec<PreviewShot> = Vec::new();
    let mut page = |input: &ManagerCenterInput, idx: usize, name: String, tag: &str| {
        let mut input = input.clone();
        match tag {
            "light" => input.theme = ThemeMode::Light,
            "hc" => {
                input.theme = ThemeMode::HighContrast;
                input.system_high_contrast = true;
                input.high_contrast_palette = Some(HighContrastPalette::high_contrast_black());
            }
            _ => input.theme = ThemeMode::Dark,
        }
        let overlay = ManagerPreviewOverlay {
            window_size_dip: Some(PAGE),
            advanced_open: tag != "dark",
            ..ManagerPreviewOverlay::default()
        };
        shots.push((input, overlay, MANAGER_FIRST_WIDGET_TAB + idx, name));
    };
    for (idx, entry) in base.widgets.iter().enumerate() {
        let id = &entry.manifest.widget.id;
        let short = id.strip_prefix("com.deskkit.").unwrap_or(id);
        for tag in ["dark", "light", "hc"] {
            page(base, idx, format!("manager_settings_{short}_{tag}"), tag);
        }
        // 其他模式有各自的設定
        let modes = entry.manifest.config.iter().find(|f| f.key == "mode");
        for option in modes.into_iter().flat_map(|f| &f.options) {
            if modes.is_some_and(|f| f.default == option.value) {
                continue;
            }
            let mut input = base.clone();
            input.widgets[idx]
                .config_values
                .insert("mode".to_string(), option.value.clone());
            for tag in ["dark", "light"] {
                let name = format!("manager_settings_{short}_{}_{tag}", option.value);
                page(&input, idx, name, tag);
            }
        }
    }
    // 最窄的視窗：七個時鐘樣式換行、五種監測內容仍在一列
    for (id, mode, name) in [
        ("com.deskkit.time", "clock", "time_clock_min_width"),
        (
            "com.deskkit.system-monitor",
            "cpu",
            "system-monitor_cpu_min_width",
        ),
    ] {
        let Some(idx) = base.widgets.iter().position(|w| w.manifest.widget.id == id) else {
            continue;
        };
        let mut input = base.clone();
        input.widgets[idx]
            .config_values
            .insert("mode".to_string(), mode.to_string());
        let overlay = ManagerPreviewOverlay {
            window_size_dip: Some((740.0, 1000.0)),
            focus: Some(ManagerPreviewFocus::Tile(10)),
            ..ManagerPreviewOverlay::default()
        };
        shots.push((
            input,
            overlay,
            MANAGER_FIRST_WIDGET_TAB + idx,
            format!("manager_settings_{name}"),
        ));
    }
    // 進階設定有幾項不是預設值（收合時顯示）、焦點在下拉選單上、文字設定正在編輯（說明在輸入欄下方）
    if let Some(idx) = base
        .widgets
        .iter()
        .position(|w| w.manifest.widget.id == "com.deskkit.weather")
    {
        let mut input = base.clone();
        input.widgets[idx]
            .config_values
            .insert("show_details".to_string(), "false".to_string());
        shots.push((
            input,
            ManagerPreviewOverlay {
                window_size_dip: Some((820.0, 1000.0)),
                inline_edit_key: Some("city".to_string()),
                focus: Some(ManagerPreviewFocus::FirstDropdown),
                ..ManagerPreviewOverlay::default()
            },
            MANAGER_FIRST_WIDGET_TAB + idx,
            "manager_settings_states".to_string(),
        ));
    }
    // (套件, 設定鍵, 主題, 視窗大小, 檔名)
    let menus = [
        (
            "com.deskkit.ai-usage",
            "sync_interval_min",
            ThemeMode::Dark,
            None,
            "interval_dark",
        ),
        (
            "com.deskkit.ai-usage",
            "sync_interval_min",
            ThemeMode::Light,
            Some((740.0, 480.0)),
            "interval_min_window",
        ),
        (
            "com.deskkit.system-monitor",
            "mode",
            ThemeMode::Light,
            None,
            "monitor_light",
        ),
        (
            "com.deskkit.time",
            "mode",
            ThemeMode::Dark,
            None,
            "time_dark",
        ),
        (
            "com.deskkit.system-monitor",
            "mode",
            ThemeMode::HighContrast,
            None,
            "monitor_hc",
        ),
    ];
    for (id, key, theme, window_size_dip, name) in menus {
        let Some(idx) = base.widgets.iter().position(|w| w.manifest.widget.id == id) else {
            continue;
        };
        let mut input = base.clone();
        input.theme = theme;
        if theme == ThemeMode::HighContrast {
            input.system_high_contrast = true;
            input.high_contrast_palette = Some(HighContrastPalette::high_contrast_black());
        }
        let overlay = ManagerPreviewOverlay {
            window_size_dip,
            open_dropdown: Some(key.to_string()),
            ..ManagerPreviewOverlay::default()
        };
        shots.push((
            input,
            overlay,
            MANAGER_FIRST_WIDGET_TAB + idx,
            format!("manager_settings_menu_{name}"),
        ));
    }
    shots
}

/// 「顯示裝置」開啟中的選單：多部裝置（含很長的名稱與同名的兩部）、選了的裝置不在、沒有裝置。
fn device_menu_shots(base: &ManagerCenterInput) -> Vec<PreviewShot> {
    use deskkit_common::host_options::POWER_SHOWN_KEY;
    let Some(idx) = base
        .widgets
        .iter()
        .position(|w| w.manifest.widget.id == "com.deskkit.power")
    else {
        return Vec::new();
    };
    let several: &[(&str, WirelessDeviceKind, u8)] = &[
        ("雷柏 VT9 Pro", WirelessDeviceKind::Mouse, 74),
        ("AirPods Pro", WirelessDeviceKind::Headset, 80),
        ("AirPods Pro", WirelessDeviceKind::Headset, 35),
        (
            "會議室共用無線降噪耳機（三樓東側）2.4 GHz",
            WirelessDeviceKind::Headset,
            100,
        ),
        ("MX Keys", WirelessDeviceKind::Keyboard, 60),
        ("Xbox Wireless Controller", WirelessDeviceKind::Gamepad, 50),
    ];
    let mut shots = Vec::new();
    for (name, devices, value) in [
        ("several", several, "device#2:AirPods Pro"),
        ("gone", &several[1..], "device:雷柏 VT9 Pro"),
        ("none", &several[..0], "auto_lowest"),
    ] {
        let devices: Vec<_> = devices
            .iter()
            .map(|(name, kind, percent)| WirelessDeviceBattery {
                name: (*name).to_string(),
                kind: *kind,
                percent: *percent,
                ..WirelessDeviceBattery::default()
            })
            .collect();
        let battery = deskkit_common::BatterySnapshot {
            percent: Some(76),
            ..deskkit_common::BatterySnapshot::default()
        };
        let battery = (name != "none").then_some(&battery);
        let list = deskkit_common::host_options::power_devices(battery, &devices, 0);
        for (theme, theme_name) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
            let mut input = base.clone();
            input.theme = theme;
            let values = &mut input.widgets[idx].config_values;
            values.insert(POWER_SHOWN_KEY.to_string(), value.to_string());
            let overlay = ManagerPreviewOverlay {
                open_dropdown: Some(POWER_SHOWN_KEY.to_string()),
                host_options: vec![list.clone()],
                ..ManagerPreviewOverlay::default()
            };
            shots.push((
                input,
                overlay,
                MANAGER_FIRST_WIDGET_TAB + idx,
                format!("manager_settings_menu_device_{name}_{theme_name}"),
            ));
        }
    }
    shots
}

/// 裝置電量設定頁中沒有讀到的裝置：等著開啟讀取、剛打開，以及其他原因。
fn device_notes_shots(base: &ManagerCenterInput) -> Vec<PreviewShot> {
    use deskkit_common::host_options::{power_receiver, power_unknown, power_unread};
    use deskkit_telemetry::{Receiver, Why};
    let found = base
        .widgets
        .iter()
        .position(|w| w.manifest.widget.id == "com.deskkit.power");
    let Some(idx) = found else {
        return Vec::new();
    };
    let no_level = &deskkit_telemetry::NO_LEVEL[0];
    let hecate = format!("{} {}", no_level.brand, no_level.name);
    let hecate = (hecate.as_str(), Why::Unavailable(no_level.hint));
    let waiting = [("PMO P75", Why::NeedsSwitch), hecate];
    let reasons = [
        hecate,
        ("PMO P75", Why::NoPlace),
        ("雷柏 VT9 Pro", Why::Away),
        ("ATK N9", Why::Closed),
    ];
    let mut shots = Vec::new();
    for (name, rows, on, unknown, content_scroll) in [
        ("waiting", waiting.as_slice(), false, 0, 0.0),
        ("off", waiting.as_slice(), false, 0, 100_000.0),
        ("reading", waiting.as_slice(), true, 0, 100_000.0),
        ("reasons", reasons.as_slice(), true, 1, 100_000.0),
    ] {
        let rows = rows.iter();
        let rows = rows.map(|(name, why)| {
            let waiting = *why == Why::NeedsSwitch;
            ((*name).to_string(), why.text(), waiting)
        });
        let lists = vec![power_unread(rows), power_unknown(unknown)];
        for (theme, tag) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
            let mut input = base.clone();
            input.theme = theme;
            input.widgets[idx].config_values.insert(
                deskkit_render::TRY_UNVERIFIED_KEY.to_string(),
                on.to_string(),
            );
            let overlay = ManagerPreviewOverlay {
                host_options: lists.clone(),
                content_scroll,
                ..ManagerPreviewOverlay::default()
            };
            shots.push((
                input,
                overlay,
                MANAGER_FIRST_WIDGET_TAB + idx,
                format!("manager_settings_devices_{name}_{tag}"),
            ));
        }
    }
    // PMO 接收器的那一列，依序為每一種情形
    for (name, mode, found) in [
        ("ask", Receiver::Off, Some(Why::AsksModel)),
        ("read", Receiver::Read, None),
        ("refused", Receiver::Read, Some(Why::Refused)),
        ("silent", Receiver::Read, Some(Why::Silent)),
        ("full", Receiver::Full, None),
        ("paused", Receiver::Full, Some(Why::Paused)),
    ] {
        let why = found.map_or("", Why::text);
        let row = (mode.code(), why, device_options::receiver_kind(found));
        let none = std::iter::empty();
        let lists = vec![
            power_unread(none),
            power_unknown(0),
            power_receiver(Some(row)),
        ];
        for (theme, tag) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
            let mut input = base.clone();
            input.theme = theme;
            let values = &mut input.widgets[idx].config_values;
            let code = mode.code().to_string();
            values.insert(deskkit_render::RECEIVER_KEY.to_string(), code);
            let overlay = ManagerPreviewOverlay {
                host_options: lists.clone(),
                ..ManagerPreviewOverlay::default()
            };
            shots.push((
                input,
                overlay,
                MANAGER_FIRST_WIDGET_TAB + idx,
                format!("manager_settings_receiver_{name}_{tag}"),
            ));
        }
    }
    shots
}

/// 設定頁的清單（啟動器的釘選項目、股市的代號）、捲動後的標題列，以及不在桌面上的小工具頁面。
fn list_preview_shots(base: &ManagerCenterInput) -> Vec<PreviewShot> {
    const LAUNCHER: &str = "com.deskkit.launcher";
    const STOCKS: &str = "com.deskkit.stocks";
    const TIME: &str = "com.deskkit.time";
    const POWER: &str = "com.deskkit.power";
    let typed =
        |name: &str, text: &str| ManagerPreviewList::Add(name.to_string(), text.to_string());
    let page = (820.0, 760.0);
    let tall = (820.0, 1280.0);
    let min = (740.0, 480.0);
    let (dark, light, hc) = (ThemeMode::Dark, ThemeMode::Light, ThemeMode::HighContrast);
    // (套件, 有釘選項目, 清單狀態, 視窗大小, 捲動, 主題, 檔名)
    #[rustfmt::skip]
    let rows = [
        (LAUNCHER, true, None, page, 0.0, light, "launcher_items_light"),
        (LAUNCHER, true, None, page, 0.0, dark, "launcher_items_dark"),
        (LAUNCHER, true, None, page, 0.0, hc, "launcher_items_hc"),
        (LAUNCHER, true, None, min, 180.0, light, "launcher_items_min_window"),
        (LAUNCHER, true, Some(typed("", "")), page, 0.0, light, "launcher_add_light"),
        (LAUNCHER, true, Some(typed("工作", "")), min, 440.0, dark, "launcher_add_min_window"),
        (LAUNCHER, true, Some(ManagerPreviewList::Edit(1)), page, 0.0, dark, "launcher_edit_dark"),
        (LAUNCHER, true, Some(ManagerPreviewList::Edit(1)), page, 0.0, hc, "launcher_edit_hc"),
        (LAUNCHER, true, Some(ManagerPreviewList::Menu(1)), page, 0.0, light, "launcher_menu_light"),
        (STOCKS, false, Some(typed("", "")), page, 0.0, light, "stocks_add_light"),
        (STOCKS, false, Some(typed("", "2330")), page, 0.0, dark, "stocks_error_dark"),
        (STOCKS, false, Some(ManagerPreviewList::Menu(1)), page, 0.0, dark, "stocks_menu_dark"),
        (STOCKS, false, None, min, 120.0, light, "stocks_min_window"),
        (LAUNCHER, true, Some(ManagerPreviewList::Removed(1)), page, 0.0, light, "launcher_undo_light"),
        (LAUNCHER, true, Some(ManagerPreviewList::Removed(1)), min, 0.0, dark, "launcher_undo_min_window"),
        (LAUNCHER, true, Some(ManagerPreviewList::Removed(1)), page, 0.0, hc, "launcher_undo_hc"),
        (STOCKS, false, Some(ManagerPreviewList::Removed(1)), page, 0.0, dark, "stocks_undo_dark"),
        (LAUNCHER, true, None, tall, 0.0, light, "launcher_full_light"),
        (LAUNCHER, true, None, min, 480.0, dark, "launcher_full_min_window"),
        (STOCKS, false, None, page, 0.0, dark, "stocks_full_dark"),
        (STOCKS, false, None, min, 120.0, light, "stocks_full_min_window"),
        (LAUNCHER, true, None, min, 200.0, light, "launcher_items_text150"),
        (LAUNCHER, true, Some(ManagerPreviewList::Edit(1)), min, 260.0, dark, "launcher_edit_text150"),
        (STOCKS, false, None, min, 160.0, light, "stocks_full_text150"),
        (TIME, false, Some(ManagerPreviewList::Menu(3)), page, 330.0, light, "cities_move_light"),
        (TIME, false, Some(ManagerPreviewList::Menu(3)), page, 330.0, dark, "cities_move_dark"),
        (TIME, false, Some(typed("", "")), page, 330.0, light, "cities_add_light"),
        (TIME, false, Some(typed("", "")), page, 330.0, dark, "cities_add_dark"),
        (TIME, false, None, page, 560.0, light, "event_reminder_light"),
        (TIME, false, None, page, 560.0, dark, "event_reminder_dark"),
        (POWER, false, None, page, 9_999.0, light, "low_battery_light"),
        (POWER, false, None, page, 9_999.0, dark, "low_battery_dark"),
    ];
    let mut shots: Vec<PreviewShot> = Vec::new();
    for (id, pinned, list, window, scroll, theme, name) in rows {
        let Some(idx) = base.widgets.iter().position(|w| w.manifest.widget.id == id) else {
            continue;
        };
        let mut input = base.clone();
        input.theme = theme;
        if theme == ThemeMode::HighContrast {
            input.system_high_contrast = true;
            input.high_contrast_palette = Some(HighContrastPalette::high_contrast_black());
        }
        let reminder = name.starts_with("event_reminder");
        if id == TIME && !reminder {
            let values = &mut input.widgets[idx].config_values;
            values.insert("mode".to_string(), "clock".to_string());
            values.insert("clock_display_style".to_string(), "world_clock".to_string());
        }
        // 放滿的清單：啟動器 32 項、股市 12 個代號
        let full = name.contains("_full_");
        if full && pinned {
            for n in 1..=32 {
                input.widgets[idx].config_values.insert(
                    format!("item_{n}"),
                    format!("專案 {n} | https://example.com/projects/{n}"),
                );
            }
        } else if full {
            input.widgets[idx].config_values.insert(
                "symbols".to_string(),
                "^TWII,^TWOII,2330,2317,2454,0050,AAPL,NVDA,^GSPC,^IXIC,^SOX,^N225".to_string(),
            );
        } else if pinned {
            for (key, value) in [
                ("item_1", "工作 | https://calendar.google.com"),
                ("item_2", "https://github.com"),
                ("item_4", "下載 | C:\\Users\\Public\\Downloads"),
                ("item_9", "小算盤 | C:\\Windows\\System32\\calc.exe"),
            ] {
                input.widgets[idx]
                    .config_values
                    .insert(key.to_string(), value.to_string());
            }
        }
        let overlay = ManagerPreviewOverlay {
            window_size_dip: Some(window),
            content_scroll: scroll,
            list,
            advanced_open: id == POWER,
            open_dropdown: (reminder && theme == dark).then(|| "event_reminder".to_string()),
            ..ManagerPreviewOverlay::default()
        };
        let tab = MANAGER_FIRST_WIDGET_TAB + idx;
        shots.push((input, overlay, tab, format!("manager_list_{name}")));
    }
    shots.extend(title_bar_preview_shots(base));
    shots
}

/// 捲動後的標題列（小工具頁與外觀頁），以及不在桌面上的小工具頁面。
fn title_bar_preview_shots(base: &ManagerCenterInput) -> Vec<PreviewShot> {
    let mut shots: Vec<PreviewShot> = Vec::new();
    for (tag, theme) in [
        ("light", ThemeMode::Light),
        ("dark", ThemeMode::Dark),
        ("hc", ThemeMode::HighContrast),
    ] {
        let mut input = base.clone();
        input.theme = theme;
        if theme == ThemeMode::HighContrast {
            input.system_high_contrast = true;
            input.high_contrast_palette = Some(HighContrastPalette::high_contrast_black());
        }
        let scrolled = |by: f32| ManagerPreviewOverlay {
            content_scroll: by,
            ..ManagerPreviewOverlay::default()
        };
        for (tab, by, name) in [
            (MANAGER_FIRST_WIDGET_TAB, 90.0, "widget"),
            (MANAGER_TAB_APPEARANCE, 430.0, "appearance"),
        ] {
            let name = format!("manager_title_bar_{name}_{tag}");
            shots.push((input.clone(), scrolled(by), tab, name));
        }
        if let Some(entry) = input.widgets.first_mut() {
            entry.enabled = false;
        }
        let name = format!("manager_page_not_on_desktop_{tag}");
        shots.push((input, scrolled(0.0), MANAGER_FIRST_WIDGET_TAB, name));
    }
    shots
}

/// 狀態類預覽（歡迎、載入失敗、復原、安裝中、被 Windows 停用的自動啟動、同意面板）：
/// `(輸入, 執行期狀態, 分頁, 名稱)`；深淺色與高對比共用同一組。
fn state_preview_shots(
    base: &ManagerCenterInput,
    registry: &PackageRegistry,
) -> Vec<(
    ManagerCenterInput,
    ManagerPreviewOverlay,
    usize,
    &'static str,
)> {
    let mut welcome = base.clone();
    welcome.show_welcome = true;
    let failed = preview_failed_input(base);
    let mut blocked = base.clone();
    blocked.autostart = autostart_view_from(
        &Ok(AutostartState::Enabled),
        StartupApproval::DisabledByUser,
    );
    let none = ManagerPreviewOverlay::default();
    // 小工具庫：以搜尋只列出第一個載入失敗的套件（失敗區塊顯示原因而不是空白縮圖）
    let failed_search = ManagerPreviewOverlay {
        gallery_query: failed
            .widgets
            .iter()
            .find(|w| w.load_failed)
            .map(|w| w.manifest.widget.name.clone())
            .unwrap_or_default(),
        ..ManagerPreviewOverlay::default()
    };
    let undo = ManagerPreviewOverlay {
        undo_widget_id: base.widgets.first().map(|w| w.manifest.widget.id.clone()),
        ..ManagerPreviewOverlay::default()
    };
    let installing = ManagerPreviewOverlay {
        busy_task: Some("正在安裝「天氣 Plus」…".to_string()),
        ..ManagerPreviewOverlay::default()
    };
    // 卡片上切換過鏡射設定的小工具：設定頁顯示「已在卡片上切換過」的說明
    let mut card_changed = base.clone();
    let mirrored = card_changed
        .widgets
        .iter_mut()
        .enumerate()
        .find_map(|(idx, entry)| {
            let key = entry
                .manifest
                .actions
                .iter()
                .map(|a| a.mirrors_setting.trim().to_string())
                .find(|k| !k.is_empty())?;
            entry.card_changed_settings = vec![key];
            Some(idx)
        });
    let recovery_shots = recovery_preview_shots(base, &welcome);
    let mut shots = vec![
        (
            welcome,
            none.clone(),
            MANAGER_TAB_GALLERY,
            "manager_welcome",
        ),
        (
            failed.clone(),
            none.clone(),
            MANAGER_TAB_PACKAGES,
            "manager_load_failed",
        ),
        (
            failed,
            failed_search,
            MANAGER_TAB_GALLERY,
            "manager_gallery_failed",
        ),
        (base.clone(), undo, MANAGER_TAB_PACKAGES, "manager_undo"),
        (
            base.clone(),
            installing,
            MANAGER_TAB_PACKAGES,
            "manager_installing",
        ),
        (
            blocked,
            none.clone(),
            MANAGER_TAB_APPEARANCE,
            "manager_autostart_blocked",
        ),
    ];
    shots.extend(recovery_shots);
    if let Some(idx) = mirrored {
        shots.push((
            card_changed,
            none.clone(),
            MANAGER_FIRST_WIDGET_TAB + idx,
            "manager_card_changed",
        ));
    }
    let pressed = ManagerPreviewOverlay {
        pressed_install_button: true,
        ..ManagerPreviewOverlay::default()
    };
    shots.push((
        base.clone(),
        pressed,
        MANAGER_TAB_PACKAGES,
        "manager_pressed",
    ));
    let mut consent = base.clone();
    consent.pending_consent = preview_consent_view(registry);
    if consent.pending_consent.is_some() {
        shots.push((consent, none, MANAGER_TAB_PACKAGES, "manager_consent"));
    }
    shots
}

/// 「系統」捲到「關於 DeskKit」卡片的位移（更新列預覽，`FP-24`）。
const PREVIEW_ABOUT_SCROLL: f32 = 2000.0;

/// 上次更新的結果（已還原或剛更新完成）時的更新卡片（預覽用）。
fn last_result_preview_view(
    kind: apply_update::ApplyKind,
    (current, next): (
        &deskkit_common::semver::Version,
        &deskkit_common::semver::Version,
    ),
    snapshot: apply_update::SnapshotState,
) -> deskkit_render::ManagerUpdateView {
    let updated = kind == apply_update::ApplyKind::Updated;
    let record = apply_update::ApplyRecord {
        kind,
        from: current.to_string(),
        to: next.to_string(),
        reason: (!updated).then_some(apply_update::ApplyReason::NotReady),
        detail: String::new(),
        snapshot,
    };
    updater::update_view(
        &updater::UpdateState::Idle,
        &updater::ViewContext {
            current: Some(if updated { next } else { current }),
            can_install: true,
            last_result: Some(&record),
            ..updater::ViewContext::default()
        },
    )
}

/// 已下載、等使用者同意重新啟動的狀態（預覽用；路徑不會被使用）。
fn ready_preview_state(
    next: &deskkit_common::semver::Version,
    deferred: bool,
) -> updater::UpdateState {
    updater::UpdateState::ReadyToInstall {
        prepared: updater::PreparedHandoff {
            staged: deskkit_connect::updates::StagedUpdate {
                version: next.clone(),
                root: PathBuf::new(),
                work_dir: PathBuf::new(),
            },
            updater_exe: PathBuf::new(),
        },
        deferred,
    }
}

/// 預覽用的新版資訊（48 MB、兩行版本說明）。
fn preview_release_info(
    next: &deskkit_common::semver::Version,
) -> deskkit_connect::updates::ReleaseInfo {
    deskkit_connect::updates::ReleaseInfo {
        version: next.clone(),
        tag: format!("v{next}"),
        notes_summary: "新增應用程式內更新與 .dkwidget 單檔套件；修正多螢幕排列".to_string(),
        bundle_url: String::new(),
        bundle_name: deskkit_connect::updates::bundle_name(next),
        bundle_size: 48 * 1_048_576,
        checksum_url: String::new(),
        notes_url: Some(format!(
            "{}v{next}",
            deskkit_connect::updates::release_page_prefix()
        )),
    }
}

/// 上次更新的結果（已還原、剛更新完成；資料超過快照上限時的說明）的預覽。
fn last_result_preview_shots(
    base: &ManagerCenterInput,
    about: &ManagerPreviewOverlay,
    (current, next): (
        &deskkit_common::semver::Version,
        &deskkit_common::semver::Version,
    ),
) -> Vec<(
    ManagerCenterInput,
    ManagerPreviewOverlay,
    usize,
    &'static str,
)> {
    let mut shots = Vec::new();
    // 上次更新沒有完成、已還原（警告標記、固定原因）；資料超過快照上限時另註明設定沒有還原
    for (kind, snapshot, name) in [
        (
            apply_update::ApplyKind::RolledBack,
            apply_update::SnapshotState::Taken,
            "manager_update_rolled_back",
        ),
        (
            apply_update::ApplyKind::RolledBack,
            apply_update::SnapshotState::Skipped,
            "manager_update_rolled_back_no_snapshot",
        ),
        (
            apply_update::ApplyKind::RolledBack,
            apply_update::SnapshotState::RestoreFailed,
            "manager_update_rolled_back_restore_failed",
        ),
        (
            apply_update::ApplyKind::Updated,
            apply_update::SnapshotState::Taken,
            "manager_update_updated",
        ),
        (
            apply_update::ApplyKind::Updated,
            apply_update::SnapshotState::Skipped,
            "manager_update_updated_no_snapshot",
        ),
    ] {
        let mut input = base.clone();
        input.update = last_result_preview_view(kind, (current, next), snapshot);
        // 剛更新完成：「關於 DeskKit」顯示的也是新版
        let overlay = ManagerPreviewOverlay {
            about_version: (kind == apply_update::ApplyKind::Updated).then(|| next.to_string()),
            ..about.clone()
        };
        shots.push((input, overlay, MANAGER_TAB_PACKAGES, name));
    }
    shots
}

/// 「關於 DeskKit」更新列的各種狀態（`FP-24`），以及「安裝套件檔…」入口（`FP-33`）。
fn update_preview_shots(
    base: &ManagerCenterInput,
) -> Vec<(
    ManagerCenterInput,
    ManagerPreviewOverlay,
    usize,
    &'static str,
)> {
    use updater::{UpdateState, update_view};
    let current = deskkit_common::host_version();
    let next =
        deskkit_common::semver::Version::new(current.major, current.minor.saturating_add(1), 0);
    let info = preview_release_info(&next);
    let now = 1_800_000_000;
    let total = info.bundle_size;
    let states: [(UpdateState, bool, &'static str); 12] = [
        (UpdateState::Idle, true, "manager_update_idle"),
        (UpdateState::Checking, true, "manager_update_checking"),
        (
            ready_preview_state(&next, false),
            true,
            "manager_update_ready",
        ),
        (
            ready_preview_state(&next, true),
            true,
            "manager_update_ready_deferred",
        ),
        (
            UpdateState::Installing(next.clone()),
            true,
            "manager_update_installing",
        ),
        (
            UpdateState::Available(info.clone()),
            true,
            "manager_update_skipped",
        ),
        (
            UpdateState::UpToDate {
                checked_unix: now - 300,
            },
            true,
            "manager_update_latest",
        ),
        (
            UpdateState::Available(info.clone()),
            true,
            "manager_update_available",
        ),
        (
            UpdateState::Available(info.clone()),
            false,
            "manager_update_unsupported",
        ),
        (
            UpdateState::Downloading(info),
            true,
            "manager_update_downloading",
        ),
        (UpdateState::Offline, true, "manager_update_offline"),
        (
            UpdateState::HashMismatch,
            true,
            "manager_update_hash_mismatch",
        ),
    ];
    let about = ManagerPreviewOverlay {
        content_scroll: PREVIEW_ABOUT_SCROLL,
        ..ManagerPreviewOverlay::default()
    };
    let mut shots: Vec<_> = states
        .into_iter()
        .map(|(state, can_install, name)| {
            let mut input = base.clone();
            let skipped = next.to_string();
            let ctx = updater::ViewContext {
                current: Some(&current),
                can_install,
                progress: Some((12_897_485, total)),
                eta_secs: Some(18),
                now,
                skipped: (name == "manager_update_skipped").then_some(skipped.as_str()),
                ..updater::ViewContext::default()
            };
            input.update = update_view(&state, &ctx);
            (input, about.clone(), MANAGER_TAB_PACKAGES, name)
        })
        .collect();
    shots.extend(last_result_preview_shots(base, &about, (&current, &next)));
    shots.extend(install_preview_shots(base));
    shots
}

/// 剛安裝完成：說明列的綠色勾號、「已安裝」中標出的那一列，以及次要的標題列橫幅。
fn installed_feedback_overlay(base: &ManagerCenterInput) -> ManagerPreviewOverlay {
    let (id, name) = base.widgets.get(1).map_or_else(
        || (String::new(), "番茄鐘".to_string()),
        |w| (w.manifest.widget.id.clone(), w.manifest.widget.name.clone()),
    );
    let message = format!("已安裝並啟用「{name}」");
    ManagerPreviewOverlay {
        status_banner: Some(message.clone()),
        installed_widget: Some((message, id)),
        ..ManagerPreviewOverlay::default()
    }
}

/// 「安裝小工具」入口的各種狀態（`FP-33`）：一般、解開中、一次拖進多個檔案、安裝完成。
fn install_preview_shots(
    base: &ManagerCenterInput,
) -> Vec<(
    ManagerCenterInput,
    ManagerPreviewOverlay,
    usize,
    &'static str,
)> {
    let banner = |text: String| ManagerPreviewOverlay {
        status_banner: Some(text),
        ..ManagerPreviewOverlay::default()
    };
    vec![
        (
            base.clone(),
            ManagerPreviewOverlay::default(),
            MANAGER_TAB_PACKAGES,
            "manager_install_entry",
        ),
        (
            base.clone(),
            ManagerPreviewOverlay {
                busy_task: Some(deskkit_common::ui_copy::PACKAGE_FILE_STAGING.to_string()),
                ..ManagerPreviewOverlay::default()
            },
            MANAGER_TAB_PACKAGES,
            "manager_install_staging",
        ),
        (
            base.clone(),
            banner(
                deskkit_common::ui_copy::INSTALL_ONLY_ONE_PACKAGE
                    .replace("{name}", "clock.dkwidget"),
            ),
            MANAGER_TAB_PACKAGES,
            "manager_install_multi_drop",
        ),
        (
            base.clone(),
            installed_feedback_overlay(base),
            MANAGER_TAB_PACKAGES,
            "manager_install_installed_banner",
        ),
    ]
}

/// 深色與淺色各一組的預覽：各分頁、空狀態，以及 [`state_preview_shots`] 的各種狀態。
#[allow(clippy::too_many_lines)]
fn themed_preview_shots(base: &ManagerCenterInput, registry: &PackageRegistry) -> Vec<PreviewShot> {
    let mut empty = base.clone();
    for entry in &mut empty.widgets {
        entry.enabled = false;
    }
    let mut states = state_preview_shots(base, registry);
    states.extend(update_preview_shots(base));
    // 「通知」群組的四種狀態（`FP-34`）
    states.extend(notifications::preview_states(base));
    let none = ManagerPreviewOverlay::default();
    let searching = |query: &str| ManagerPreviewOverlay {
        gallery_query: query.to_string(),
        ..ManagerPreviewOverlay::default()
    };
    let scrolled = ManagerPreviewOverlay {
        content_scroll: 360.0,
        ..ManagerPreviewOverlay::default()
    };

    let mut shots: Vec<PreviewShot> = Vec::new();
    for (theme, tag) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
        let with_theme = |input: &ManagerCenterInput| {
            let mut themed = input.clone();
            themed.theme = theme;
            themed
        };
        let mut push = |input: &ManagerCenterInput, overlay: &ManagerPreviewOverlay, tab, name| {
            shots.push((
                with_theme(input),
                overlay.clone(),
                tab,
                format!("{name}_{tag}"),
            ));
        };
        push(base, &none, MANAGER_TAB_GALLERY, "manager_gallery");
        push(
            base,
            &searching("電"),
            MANAGER_TAB_GALLERY,
            "manager_gallery_search",
        );
        push(
            base,
            &searching("不存在的小工具"),
            MANAGER_TAB_GALLERY,
            "manager_gallery_no_results",
        );
        push(base, &none, MANAGER_TAB_GALLERY, "manager_gallery_loading");
        push(base, &none, MANAGER_TAB_GALLERY, "manager_gallery_partial");
        let fading = ManagerPreviewOverlay {
            thumb_fade: Some(0.45),
            ..ManagerPreviewOverlay::default()
        };
        push(
            base,
            &fading,
            MANAGER_TAB_GALLERY,
            "manager_gallery_crossfade",
        );
        push(
            base,
            &scrolled,
            MANAGER_TAB_GALLERY,
            "manager_gallery_scrolled",
        );
        // Wave 5 B1：放大縮放後的寬版管理中心（1120×720 DIP 流式排版 + 紅黃綠三顆可用交通燈）
        let wide_overlay = ManagerPreviewOverlay {
            window_size_dip: Some((1120.0, 720.0)),
            ..ManagerPreviewOverlay::default()
        };
        push(
            base,
            &wide_overlay,
            MANAGER_TAB_GALLERY,
            "manager_gallery_wide",
        );
        push(
            base,
            &none,
            MANAGER_TAB_APPEARANCE,
            "manager_tab_appearance",
        );
        // 「堆疊」群組（`FP-70`）：捲到頁面下方
        let stacks_overlay = ManagerPreviewOverlay {
            content_scroll: 760.0,
            ..ManagerPreviewOverlay::default()
        };
        push(
            base,
            &stacks_overlay,
            MANAGER_TAB_APPEARANCE,
            "manager_tab_appearance_stacks",
        );
        // 「桌面」群組的虛擬桌面說明列（`SC-08`）：預設寬度與最小寬度（說明換行）
        for (name, size) in [
            ("manager_tab_appearance_desktop", None),
            (
                "manager_tab_appearance_desktop_narrow",
                Some((740.0, 580.0)),
            ),
        ] {
            let overlay = ManagerPreviewOverlay {
                content_scroll: 520.0,
                window_size_dip: size,
                ..ManagerPreviewOverlay::default()
            };
            push(base, &overlay, MANAGER_TAB_APPEARANCE, name);
        }
        // 在管理中心解散一個堆疊後：原位的「已解散堆疊 · 復原」，其他堆疊不動
        let mut dissolved_base = base.clone();
        dissolved_base.stack_undo = Some(deskkit_render::ManagerStackUndo {
            op_id: 1,
            position: 0,
            name: "天氣預報".to_string(),
            count: 3,
        });
        push(
            &dissolved_base,
            &stacks_overlay,
            MANAGER_TAB_APPEARANCE,
            "manager_tab_appearance_stacks_dissolved",
        );
        let mut custom_tone_base = base.clone();
        custom_tone_base.widget_tone = WidgetToneConfig {
            enabled: true,
            hue_deg: 211,
            saturation_pct: 95,
            strength_pct: 58,
            glass_pct: deskkit_common::glass_from_opacity(84),
            frost_white: false,
            ..WidgetToneConfig::default()
        };
        push(
            &custom_tone_base,
            &none,
            MANAGER_TAB_APPEARANCE,
            "manager_tab_appearance_tinted",
        );
        let mut frost_liquid_base = base.clone();
        frost_liquid_base.widget_tone = WidgetToneConfig {
            enabled: true,
            hue_deg: 210,
            saturation_pct: 0,
            strength_pct: 48,
            glass_pct: deskkit_common::glass_from_opacity(28),
            frost_white: true,
            ..WidgetToneConfig::default()
        };
        push(
            &frost_liquid_base,
            &none,
            MANAGER_TAB_APPEARANCE,
            "manager_tab_appearance_frost_liquid",
        );
        let mut custom_font_base = base.clone();
        custom_font_base.widget_font = "Consolas".to_string();
        custom_font_base.imported_fonts = vec![deskkit_common::ImportedFontEntry {
            file_name: "inter-sample.ttf".to_string(),
            family_name: "Inter".to_string(),
            sha256: "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
            size_bytes: 348_160,
        }];
        let font_scroll = ManagerPreviewOverlay {
            content_scroll: 320.0,
            ..ManagerPreviewOverlay::default()
        };
        push(
            &custom_font_base,
            &font_scroll,
            MANAGER_TAB_APPEARANCE,
            "manager_tab_appearance_fonts",
        );
        let mut custom_cat_base = base.clone();
        custom_cat_base.custom_categories = vec![deskkit_common::CustomCategory {
            id: "custom:1".to_string(),
            name: "工作儀表板".to_string(),
            color_hue: 192,
        }];
        if let Some(first) = custom_cat_base.widgets.first_mut() {
            first.category_id = "custom:1".to_string();
        }
        let cat_overlay = ManagerPreviewOverlay {
            sidebar_library: true,
            ..ManagerPreviewOverlay::default()
        };
        push(
            &custom_cat_base,
            &cat_overlay,
            MANAGER_TAB_GALLERY,
            "manager_gallery_categories",
        );
        push(
            &custom_cat_base,
            &none,
            MANAGER_TAB_PACKAGES,
            "manager_packages_custom_cats",
        );
        let packages_bottom = ManagerPreviewOverlay {
            content_scroll: 860.0,
            ..ManagerPreviewOverlay::default()
        };
        push(
            &custom_cat_base,
            &packages_bottom,
            MANAGER_TAB_PACKAGES,
            "manager_packages_about",
        );
        let mut detail_tinted = base.clone();
        if let Some(first) = detail_tinted.widgets.first_mut() {
            first.tone_override = Some(WidgetToneConfig {
                enabled: true,
                hue_deg: 280,
                saturation_pct: 72,
                strength_pct: 64,
                glass_pct: deskkit_common::glass_from_opacity(88),
                frost_white: false,
                ..WidgetToneConfig::default()
            });
        }
        push(
            &detail_tinted,
            &none,
            MANAGER_FIRST_WIDGET_TAB,
            "manager_widget0_custom_tone",
        );
        // 選中已匯入字型：顯示內縮「Aa」子項、預設收合「取得更多字型…」，並另出一張展開態對照（B4）
        let mut imported_font_base = custom_font_base.clone();
        imported_font_base.widget_font = "Inter".to_string();
        push(
            &imported_font_base,
            &font_scroll,
            MANAGER_TAB_APPEARANCE,
            "manager_tab_appearance_fonts_imported",
        );
        let font_expanded_scroll = ManagerPreviewOverlay {
            content_scroll: 480.0,
            expand_font_links: true,
            ..ManagerPreviewOverlay::default()
        };
        push(
            &imported_font_base,
            &font_expanded_scroll,
            MANAGER_TAB_APPEARANCE,
            "manager_tab_appearance_fonts_expanded",
        );
        // 捲動至底部且移除字型後的浮動「復原」膠囊預覽（驗證 P0-1 / B5）
        let font_undo_scroll = ManagerPreviewOverlay {
            content_scroll: 480.0,
            undo_font_family: Some("Inter".to_string()),
            ..ManagerPreviewOverlay::default()
        };
        push(
            &imported_font_base,
            &font_undo_scroll,
            MANAGER_TAB_APPEARANCE,
            "manager_tab_appearance_font_undo",
        );
        // 單一小工具就地文字編輯（機密遮罩＋顯示切換＋儲存／取消，對應 A3）
        if let Some((cal_idx, cal_key)) = base.widgets.iter().enumerate().find_map(|(i, w)| {
            w.manifest
                .config
                .iter()
                .find(|f| matches!(f.field_type, deskkit_common::ConfigFieldType::Text))
                .map(|f| (i, f.key.clone()))
        }) {
            let inline_overlay = ManagerPreviewOverlay {
                content_scroll: 320.0,
                inline_edit_key: Some(cal_key),
                ..ManagerPreviewOverlay::default()
            };
            push(
                base,
                &inline_overlay,
                MANAGER_FIRST_WIDGET_TAB + cal_idx,
                "manager_widget_inline_edit",
            );
        }
        // 單一小工具：跟隨全域（說明實際字型）與自訂字型
        push(
            &custom_font_base,
            &none,
            MANAGER_FIRST_WIDGET_TAB,
            "manager_widget0_font_follow",
        );
        let mut widget_font_base = custom_font_base.clone();
        if let Some(first) = widget_font_base.widgets.first_mut() {
            first.font_override = Some("Georgia".to_string());
        }
        let detail_bottom = ManagerPreviewOverlay {
            content_scroll: 400.0,
            ..ManagerPreviewOverlay::default()
        };
        push(
            &widget_font_base,
            &detail_bottom,
            MANAGER_FIRST_WIDGET_TAB,
            "manager_widget0_font_custom",
        );
        push(
            &widget_font_base,
            &none,
            MANAGER_FIRST_WIDGET_TAB,
            "manager_widget0_font_custom_hero",
        );
        push(base, &none, MANAGER_TAB_PACKAGES, "manager_tab_packages");
        for (widget_idx, name) in [
            "manager_widget0_detail",
            "manager_widget1_detail",
            "manager_widget2_detail",
            "manager_widget3_detail",
        ]
        .into_iter()
        .enumerate()
        {
            push(base, &none, MANAGER_FIRST_WIDGET_TAB + widget_idx, name);
        }
        push(&empty, &none, MANAGER_TAB_GALLERY, "manager_empty");
        for (input, overlay, tab, name) in &states {
            push(input, overlay, *tab, name);
        }
    }
    shots
}

/// 系統高對比（黑、白兩種配色）的預覽：外觀分頁、套件分頁、第一個小工具，以及
/// [`state_preview_shots`] 的各種狀態（同意面板、歡迎、載入失敗、復原、安裝中、自動啟動被停用）。
fn high_contrast_preview_shots(
    base: &ManagerCenterInput,
    registry: &PackageRegistry,
) -> Vec<PreviewShot> {
    let none = ManagerPreviewOverlay::default();
    let mut shots = Vec::new();
    for (palette, tag) in [
        (HighContrastPalette::high_contrast_black(), "black"),
        (HighContrastPalette::high_contrast_white(), "white"),
    ] {
        let with_hc = |input: &ManagerCenterInput| {
            let mut hc = input.clone();
            hc.system_high_contrast = true;
            hc.high_contrast_palette = Some(palette);
            hc
        };
        for (tab, suffix) in [
            (MANAGER_TAB_GALLERY, "_gallery"),
            (MANAGER_TAB_APPEARANCE, ""),
            (MANAGER_TAB_PACKAGES, "_packages"),
            (MANAGER_FIRST_WIDGET_TAB, "_widget"),
        ] {
            shots.push((
                with_hc(base),
                none.clone(),
                tab,
                format!("manager_high_contrast_{tag}{suffix}"),
            ));
        }
        let states = state_preview_shots(base, registry)
            .into_iter()
            .chain(notifications::preview_states(base));
        for (input, overlay, tab, name) in states {
            let state = name.trim_start_matches("manager_");
            shots.push((
                with_hc(&input),
                overlay,
                tab,
                format!("manager_high_contrast_{tag}_{state}"),
            ));
        }
        // 軟體更新卡片的代表狀態（`FP-24`）
        for (input, overlay, tab, name) in update_preview_shots(base) {
            if matches!(
                name,
                "manager_update_checking"
                    | "manager_update_available"
                    | "manager_update_downloading"
                    | "manager_update_installing"
                    | "manager_update_rolled_back"
                    | "manager_update_updated"
                    | "manager_install_installed_banner"
            ) {
                let state = name.trim_start_matches("manager_");
                shots.push((
                    with_hc(&input),
                    overlay,
                    tab,
                    format!("manager_high_contrast_{tag}_{state}"),
                ));
            }
        }
    }
    shots
}

/// 展示架的預覽：全部、各類別、一種內容、搜尋、各尺寸，最小到最寬的視窗，深色、淺色與高對比。
#[allow(clippy::too_many_lines)]
fn shelf_preview_shots(base: &ManagerCenterInput) -> Vec<PreviewShot> {
    let in_window = |width: f32, height: f32| ManagerPreviewOverlay {
        window_size_dip: Some((width, height)),
        ..ManagerPreviewOverlay::default()
    };
    // 側邊欄選中一種內容：只列出它
    let only = |category: &str, package: &str, mode: Option<&str>, overlay| ManagerPreviewOverlay {
        sidebar_library: true,
        shelf_category: category.to_string(),
        shelf_content: Some((format!("com.deskkit.{package}"), mode.map(str::to_string))),
        ..overlay
    };
    let sized = |size, overlay| ManagerPreviewOverlay {
        shelf_size: Some(size),
        ..overlay
    };
    // 桌面上有幾個不同模式與尺寸的系統監測：「桌面 N 個」
    let mut placed = base.clone();
    if let Some(idx) = placed
        .widgets
        .iter()
        .position(|w| w.manifest.widget.id == "com.deskkit.system-monitor")
    {
        for (n, mode) in [(2, "memory"), (3, "memory"), (4, "cpu")] {
            let mut entry = placed.widgets[idx].clone();
            entry.instance_key = format!("{}#{n}", entry.manifest.widget.id);
            entry.instance_index = n;
            entry.enabled = true;
            entry.selected_size = WidgetSize::Medium4x2;
            entry
                .config_values
                .insert("mode".to_string(), mode.to_string());
            placed.widgets.push(entry);
        }
    }
    let category = |id: &str, overlay: ManagerPreviewOverlay| ManagerPreviewOverlay {
        sidebar_library: true,
        shelf_category: id.to_string(),
        ..overlay
    };
    let searching = |query: &str, window: (f32, f32)| ManagerPreviewOverlay {
        gallery_query: query.to_string(),
        sidebar_library: true,
        ..in_window(window.0, window.1)
    };
    let cases = vec![
        ("all_1200", category("all", in_window(1200.0, 800.0))),
        ("time_1200", category("time", in_window(1200.0, 800.0))),
        ("system_1200", category("system", in_window(1200.0, 800.0))),
        (
            "clock_1200",
            only("time", "time", Some("clock"), in_window(1200.0, 800.0)),
        ),
        ("search_ring_1200", searching("圓環", (1200.0, 800.0))),
        (
            "clock_small_1200",
            sized(
                WidgetSize::Small2x2,
                only("time", "time", Some("clock"), in_window(1200.0, 800.0)),
            ),
        ),
        (
            "clock_large_1200",
            sized(
                WidgetSize::Large4x4,
                only("time", "time", Some("clock"), in_window(1200.0, 1000.0)),
            ),
        ),
        (
            "narrow_1000",
            sized(
                WidgetSize::Narrow1x2,
                category("time", in_window(1000.0, 720.0)),
            ),
        ),
        (
            "all_small_1000",
            ManagerPreviewOverlay {
                hover_shelf_card: Some(1),
                ..sized(
                    WidgetSize::Small2x2,
                    category("all", in_window(1000.0, 720.0)),
                )
            },
        ),
        (
            "all_scrolled_1200",
            ManagerPreviewOverlay {
                content_scroll: 700.0,
                ..category("all", in_window(1200.0, 800.0))
            },
        ),
        (
            "time_scrolled_1200",
            ManagerPreviewOverlay {
                content_scroll: 500.0,
                ..category("time", in_window(1200.0, 800.0))
            },
        ),
        ("system_820", category("system", in_window(820.0, 580.0))),
        (
            "drag_cancel",
            ManagerPreviewOverlay {
                drag_cancel_area: true,
                ..category("system", in_window(1000.0, 720.0))
            },
        ),
        (
            "large_1200",
            sized(
                WidgetSize::Large4x4,
                category("system", in_window(1200.0, 1000.0)),
            ),
        ),
        (
            "wide_1200",
            sized(
                WidgetSize::XLarge6x4,
                category("ai-tools", in_window(1200.0, 1000.0)),
            ),
        ),
        ("all_1600", category("all", in_window(1600.0, 1000.0))),
        ("minimum", category("power", in_window(740.0, 480.0))),
        ("minimum_all", category("all", in_window(740.0, 480.0))),
        (
            "life_1000",
            category("life-finance", in_window(1000.0, 1000.0)),
        ),
        (
            "tools_1000",
            category("ai-tools", in_window(1000.0, 1000.0)),
        ),
        ("empty_820", category("ai-tools", in_window(820.0, 1000.0))),
        (
            "empty_life_820",
            category("life-finance", in_window(820.0, 1000.0)),
        ),
        ("empty_time_820", category("time", in_window(820.0, 1000.0))),
        ("empty_all_1600", category("all", in_window(1600.0, 1000.0))),
        ("focus_1000", category("focus", in_window(1000.0, 720.0))),
        ("media_1000", category("media", in_window(1000.0, 720.0))),
        (
            "storage_1000",
            category("storage", in_window(1000.0, 720.0)),
        ),
        (
            "storage_small_1000",
            sized(
                WidgetSize::Small2x2,
                category("storage", in_window(1000.0, 1000.0)),
            ),
        ),
        (
            "tools_small_1000",
            sized(
                WidgetSize::Small2x2,
                category("ai-tools", in_window(1000.0, 1000.0)),
            ),
        ),
        (
            "playing_1200",
            only(
                "media",
                "media",
                Some("now-playing"),
                in_window(1200.0, 1000.0),
            ),
        ),
        (
            "network_1200",
            only(
                "storage",
                "io-network",
                Some("network"),
                in_window(1200.0, 1000.0),
            ),
        ),
        (
            "launcher_1200",
            only("ai-tools", "launcher", None, in_window(1200.0, 1000.0)),
        ),
        (
            "overview_1200",
            only(
                "system",
                "system-monitor",
                Some("overview"),
                in_window(1200.0, 1000.0),
            ),
        ),
        (
            "sticky_1200",
            only("focus", "sticky", None, in_window(1200.0, 1000.0)),
        ),
        ("search_mode", searching("番茄鐘", (1000.0, 720.0))),
        ("search_memory", searching("記憶體", (1000.0, 720.0))),
    ];
    let mut shots = Vec::new();
    for tag in ["dark", "light", "high_contrast"] {
        let mut input = placed.clone();
        match tag {
            "dark" => input.theme = ThemeMode::Dark,
            "light" => input.theme = ThemeMode::Light,
            _ => {
                input.system_high_contrast = true;
                input.high_contrast_palette = Some(HighContrastPalette::high_contrast_black());
            }
        }
        for (name, overlay) in &cases {
            shots.push((
                input.clone(),
                overlay.clone(),
                MANAGER_TAB_GALLERY,
                format!("manager_shelf_{name}_{tag}"),
            ));
        }
        // 設定頁：「顯示內容」緊接在預覽下方
        if let Some(idx) = input
            .widgets
            .iter()
            .position(|w| w.instance_key == "com.deskkit.system-monitor#2")
        {
            shots.push((
                input.clone(),
                in_window(1200.0, 750.0),
                MANAGER_FIRST_WIDGET_TAB + idx,
                format!("manager_shelf_settings_1200_{tag}"),
            ));
        }
        // 載入失敗：整列說明原因
        shots.push((
            preview_failed_input(&input),
            category("all", in_window(820.0, 1200.0)),
            MANAGER_TAB_GALLERY,
            format!("manager_shelf_failed_{tag}"),
        ));
        // 安全模式暫停中：「載入」取代「加入」
        for entry in &mut input.widgets {
            entry.safe_mode_paused = true;
        }
        shots.push((
            input,
            category("ai-tools", in_window(820.0, 580.0)),
            MANAGER_TAB_GALLERY,
            format!("manager_shelf_paused_{tag}"),
        ));
    }
    shots
}

/// 「更多小工具」頁與解除安裝的確認工作表（深色、淺色與高對比）。
fn store_preview_shots(base: &ManagerCenterInput) -> Vec<PreviewShot> {
    let window = |width: f32, height: f32| ManagerPreviewOverlay {
        window_size_dip: Some((width, height)),
        sidebar_library: true,
        ..ManagerPreviewOverlay::default()
    };
    let page = |overlay: ManagerPreviewOverlay| ManagerPreviewOverlay {
        shelf_category: "@more".to_string(),
        ..overlay
    };
    // 沒裝過的一個、解除安裝過的兩個
    let mut some = base.clone();
    for (id, removed) in [
        ("com.deskkit.home", false),
        ("com.deskkit.stocks", true),
        ("com.deskkit.timer", true),
    ] {
        some.available
            .retain(|more| more.entry.manifest.widget.id != id);
        if let Some(idx) = some
            .widgets
            .iter()
            .position(|w| w.manifest.widget.id == id && w.is_primary_instance())
        {
            let entry = some.widgets.remove(idx);
            some.available.push(deskkit_render::ManagerAvailableWidget {
                entry,
                removed,
                community: None,
            });
        }
    }
    let mut none = base.clone();
    none.available.clear();
    let query = |text: &str| ManagerPreviewOverlay {
        gallery_query: text.to_string(),
        ..page(window(1000.0, 720.0))
    };
    let confirm = |id: &str| {
        let sign_ins: &[&str] = match id {
            "focus" => &["Google 工作", "Microsoft To Do"],
            "time" => &["Google 日曆"],
            "ai-usage" => &["Google Antigravity"],
            _ => &[],
        };
        let row = base
            .widgets
            .iter()
            .position(|w| w.manifest.widget.id == format!("com.deskkit.{id}"));
        let overlay = ManagerPreviewOverlay {
            accounts: Some(deskkit_render::ManagerPreviewAccounts {
                uninstall: true,
                uninstall_facts: deskkit_common::widget_data::UninstallFacts {
                    unsent: true,
                    sign_ins: sign_ins.iter().map(ToString::to_string).collect(),
                    local_programs: id == "ai-usage",
                    status_line: false,
                },
                ..deskkit_render::ManagerPreviewAccounts::default()
            }),
            ..ManagerPreviewOverlay::default()
        };
        row.map(|row| (overlay, MANAGER_FIRST_WIDGET_TAB + row))
    };
    let mut shots = Vec::new();
    for tag in ["dark", "light", "high_contrast"] {
        let themed = |input: &ManagerCenterInput| {
            let mut input = input.clone();
            match tag {
                "dark" => input.theme = ThemeMode::Dark,
                "light" => input.theme = ThemeMode::Light,
                _ => {
                    input.system_high_contrast = true;
                    input.high_contrast_palette = Some(HighContrastPalette::high_contrast_black());
                }
            }
            input
        };
        for (name, input, overlay) in [
            ("page_1200", &some, page(window(1200.0, 800.0))),
            ("page_820", &some, page(window(820.0, 580.0))),
            ("empty", &none, page(window(1000.0, 720.0))),
            ("search", &some, query("股")),
            ("search_none", &some, query("不存在")),
        ] {
            shots.push((
                themed(input),
                overlay,
                MANAGER_TAB_GALLERY,
                format!("manager_store_{name}_{tag}"),
            ));
        }
        for id in ["focus", "launcher", "media", "time", "ai-usage"] {
            if let Some((overlay, tab)) = confirm(id) {
                let name = format!("manager_store_uninstall_{id}_{tag}");
                shots.push((themed(base), overlay, tab, name));
            }
        }
    }
    shots
}

/// 「更多小工具」社群區塊的每一種狀態（深色、淺色與高對比）；內容是虛構的示意清單。
fn community_preview_shots(base: &ManagerCenterInput) -> Vec<PreviewShot> {
    let window = |width: f32, height: f32| ManagerPreviewOverlay {
        window_size_dip: Some((width, height)),
        sidebar_library: true,
        shelf_category: "@more".to_string(),
        ..ManagerPreviewOverlay::default()
    };
    let detail = |overlay: ManagerPreviewOverlay| ManagerPreviewOverlay {
        unfold_shelf: Some(store_desk::preview::detail_id()),
        ..overlay
    };
    let mut official = base.clone();
    official.available.clear();
    if let Some(i) = official
        .widgets
        .iter()
        .position(|w| w.manifest.widget.id == "com.deskkit.stocks")
    {
        let entry = official.widgets.remove(i);
        official
            .available
            .push(deskkit_render::ManagerAvailableWidget {
                entry,
                removed: true,
                community: None,
            });
    }
    let mut cases: Vec<(String, ManagerCenterInput, ManagerPreviewOverlay, usize)> = Vec::new();
    for (name, view) in store_desk::preview::views() {
        let mut input = official.clone();
        input.community = view;
        let mut add = |tag: &str, input: ManagerCenterInput, overlay| {
            cases.push((format!("{name}{tag}"), input, overlay, MANAGER_TAB_GALLERY));
        };
        add("", input.clone(), window(1200.0, 800.0));
        match name {
            "list" => {
                add("_detail", input.clone(), detail(window(1200.0, 1100.0)));
                let mut narrow = detail(window(740.0, 1300.0));
                narrow.content_scroll = 300.0;
                add("_detail_narrow", input.clone(), narrow);
                add("_narrow", input.clone(), window(740.0, 800.0));
                for (tag, update) in [("_consent", false), ("_consent_update", true)] {
                    let mut asked = input.clone();
                    asked.pending_consent = store_desk::preview::consent(update);
                    add(tag, asked, window(1200.0, 800.0));
                }
                let updates = ManagerPreviewOverlay {
                    scroll_to_section: Some(deskkit_render::ManagerPreviewSection::Updates),
                    ..ManagerPreviewOverlay::default()
                };
                let name = "auto_check".to_string();
                cases.push((name, input, updates, MANAGER_TAB_PACKAGES));
            }
            "invite" | "states" | "disabled" => {
                add("_narrow", input.clone(), window(740.0, 800.0));
            }
            _ => {}
        }
    }
    let mut shots = Vec::new();
    for tag in ["dark", "light", "high_contrast"] {
        for (name, input, overlay, tab) in &cases {
            let mut input = input.clone();
            match tag {
                "dark" => input.theme = ThemeMode::Dark,
                "light" => input.theme = ThemeMode::Light,
                _ => {
                    input.system_high_contrast = true;
                    input.high_contrast_palette = Some(HighContrastPalette::high_contrast_black());
                }
            }
            let name = format!("manager_community_{name}_{tag}");
            shots.push((input, overlay.clone(), *tab, name));
        }
    }
    shots
}

/// 鍵盤焦點環的預覽（深色、淺色、高對比黑）：側邊欄列、開關、按鈕、分段控制與同意面板的「取消」。
fn focus_preview_shots(base: &ManagerCenterInput, registry: &PackageRegistry) -> Vec<PreviewShot> {
    let mut consent = base.clone();
    consent.pending_consent = preview_consent_view(registry);
    let focus = |target| ManagerPreviewOverlay {
        focus: Some(target),
        ..ManagerPreviewOverlay::default()
    };
    let mut shots = Vec::new();
    for tag in ["dark", "light", "high_contrast"] {
        let themed = |input: &ManagerCenterInput| {
            let mut themed = input.clone();
            match tag {
                "dark" => themed.theme = ThemeMode::Dark,
                "light" => themed.theme = ThemeMode::Light,
                _ => {
                    themed.system_high_contrast = true;
                    themed.high_contrast_palette = Some(HighContrastPalette::high_contrast_black());
                }
            }
            themed
        };
        let mut cases = vec![
            (
                base,
                ManagerPreviewFocus::Sidebar(MANAGER_TAB_PACKAGES),
                MANAGER_TAB_APPEARANCE,
                "sidebar",
            ),
            (
                base,
                ManagerPreviewFocus::Sidebar(MANAGER_FIRST_WIDGET_TAB),
                MANAGER_FIRST_WIDGET_TAB,
                "sidebar_selected",
            ),
            (
                base,
                ManagerPreviewFocus::ShelfAdd(1),
                MANAGER_TAB_GALLERY,
                "shelf_add",
            ),
            (
                base,
                ManagerPreviewFocus::ShelfSize(1),
                MANAGER_TAB_GALLERY,
                "shelf_size",
            ),
            (
                base,
                ManagerPreviewFocus::FirstToggle,
                MANAGER_TAB_APPEARANCE,
                "toggle",
            ),
            (
                base,
                ManagerPreviewFocus::FirstButton,
                MANAGER_TAB_PACKAGES,
                "button",
            ),
            (
                base,
                ManagerPreviewFocus::Segment(1),
                MANAGER_FIRST_WIDGET_TAB,
                "segment",
            ),
        ];
        if consent.pending_consent.is_some() {
            cases.push((
                &consent,
                ManagerPreviewFocus::ConsentCancel,
                MANAGER_TAB_PACKAGES,
                "consent_cancel",
            ));
        }
        for (input, target, tab, name) in cases {
            // 「加入」只在展開的列上：選一個預設展開的類別
            let overlay = if matches!(target, ManagerPreviewFocus::ShelfAdd(_)) {
                ManagerPreviewOverlay {
                    sidebar_library: true,
                    shelf_category: "ai-tools".to_string(),
                    ..focus(target)
                }
            } else {
                focus(target)
            };
            shots.push((
                themed(input),
                overlay,
                tab,
                format!("manager_focus_{name}_{tag}"),
            ));
        }
    }
    shots
}

/// 進階效能遙測頻道（每核心、處理序排行、磁碟活動、GPU 細項、記憶體細項、溫度區域）。
const PERFORMANCE_CHANNELS: [TelemetryChannel; 6] = [
    TelemetryChannel::CpuCores,
    TelemetryChannel::ProcessTop,
    TelemetryChannel::DiskIo,
    TelemetryChannel::GpuDetail,
    TelemetryChannel::MemoryDetail,
    TelemetryChannel::ThermalZones,
];

/// 版面稽核輸出 PNG 時使用的縮放比（100% ~ 300%）。
const AUDIT_SCALES: [f32; 7] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

/// 版面稽核額外使用的自訂字型（Windows 內建）：字寬最寬的等寬字型與粗體偏寬的襯線字型，
/// 代表使用者匯入字型的最壞情況。
const AUDIT_ALT_FONTS: [&str; 2] = ["Consolas", "Georgia"];

/// `--text-scale` 的參數（`150` 或 `150%`）轉成倍率；不合法時回傳 `None`。
fn parse_text_scale_arg(arg: Option<&String>) -> Option<f32> {
    arg.and_then(|s| s.trim_end_matches('%').parse::<u32>().ok())
        .and_then(deskkit_common::system_prefs::text_scale_from_percent)
}

/// `--audit-layout` 的管理中心文字大小稽核（`FP-23`）：100% 與 `--text-scale`（預設 150%）下，
/// 每個螢幕的介面倍率與開啟時的可視版面是否仍不小於最小版面（文字放大不擠壞版面）。
///
/// 小工具卡片維持固定字級（卡片是固定格數的桌面物件，字級由版面稽核另外守住），不在此列。
fn audit_manager_text_scale(opts: &CliOptions, monitors: &[MonitorDescriptor]) {
    let extra = opts.text_scale.unwrap_or(1.5);
    let system = deskkit_desktop::read_system_prefs().text_scale;
    for mon in monitors {
        for (label, scale) in [("100%", 1.0), ("指定", extra), ("目前系統", system)] {
            let layout = deskkit_render::manager_text_scale_layout(
                scale,
                (mon.work_area.width, mon.work_area.height),
                mon.dpi_scale,
                None,
            );
            println!(
                "[AUDIT] 管理中心 @ 文字大小 {:.0}%（{label}）螢幕 {}：介面倍率 {:.2}×，可視版面 {:.0}×{:.0} DIP {}",
                scale * 100.0,
                mon.device_name,
                layout.zoom,
                layout.viewport_dip.0,
                layout.viewport_dip.1,
                if layout.fits {
                    "OK".to_string()
                } else {
                    "FAIL：小於最小版面".to_string()
                }
            );
            if layout.zoom + 0.001 < scale {
                println!(
                    "[AUDIT]   ↳ 工作區不夠大，介面只放大到 {:.0}%（版面優先完整）",
                    layout.zoom * 100.0
                );
            }
        }
    }
}

/// 走勢圖抖動稽核用的遙測：`busy` 為 `false` 時所有即時數值都很短（例如 0 B/s），
/// 為 `true` 時都很長（例如 1.85 GB/s、100%）。名稱、容量等不會即時變動的內容維持示意資料。
fn drift_probe_telemetry(
    batch: &MaskedTelemetryBatch,
    perf: &deskkit_common::PerformanceBatch,
    busy: bool,
) -> (MaskedTelemetryBatch, deskkit_common::PerformanceBatch) {
    let (mut batch, mut perf) = (batch.clone(), perf.clone());
    let pct = if busy { 100.0 } else { 0.0 };
    let (fast, slow) = if busy {
        (1_986_422_374, 1_073_636_966)
    } else {
        (0, 0)
    };
    let part = |total: u64| if busy { total } else { total / 100 };
    if let Some(c) = &mut batch.cpu {
        c.total_utility_pct = pct;
        c.frequency_mhz = if busy { 5_250 } else { 800 };
    }
    if let Some(m) = &mut batch.memory {
        m.used_pct = pct;
        m.used_bytes = part(m.total_bytes);
        m.available_bytes = m.total_bytes - m.used_bytes;
    }
    if let Some(n) = &mut batch.network {
        n.rx_bytes_per_sec = fast;
        n.tx_bytes_per_sec = slow;
        // 收集器沒有量測延遲時維持沒有，不製造正式版不會出現的數值
        n.latency_ms = n.latency_ms.map(|_| if busy { 1_250.0 } else { 1.0 });
    }
    if let Some(g) = &mut batch.gpu {
        g.utilization_pct = pct;
        g.vram_used_bytes = part(g.vram_total_bytes);
    }
    if let Some(cores) = &mut perf.cpu_cores {
        for core in &mut cores.cores {
            core.utility_pct = pct;
            core.frequency_mhz = if busy { 5_250 } else { 800 };
        }
    }
    if let Some(io) = &mut perf.disk_io {
        for dev in &mut io.devices {
            dev.read_bytes_per_sec = fast;
            dev.write_bytes_per_sec = slow;
            dev.active_pct = pct;
        }
    }
    if let Some(g) = &mut perf.gpu_detail {
        for engine in &mut g.engines {
            engine.utilization_pct = pct;
        }
        g.dedicated_used_bytes = part(g.dedicated_total_bytes);
        g.shared_used_bytes = part(g.shared_total_bytes);
        g.temperature_c = Some(if busy { 105.0 } else { 9.0 });
    }
    if let Some(m) = &mut perf.memory_detail {
        m.committed_bytes = part(m.commit_limit_bytes);
        m.cached_bytes = part(m.commit_limit_bytes);
    }
    for zone in perf.thermal_zones.iter_mut().flatten() {
        zone.celsius = if busy { 105.0 } else { 9.0 };
    }
    (batch, perf)
}

/// 稽核單一套件的走勢圖是否隨數值長短移動：同一樣式與尺寸分別以短數值、長數值各繪製一次再比較。
/// 回傳（比較過的含走勢圖版面數，會抖動的版面數）。
///
/// 使用獨立的沙盒，極端數值不會混入主稽核的歷史曲線與 PNG。文字寬度以估算量測器計算。
fn audit_chart_drift(
    wasm_host: &WasmComponentHost,
    pkg: &InstalledWidgetPackage,
    configs_dir: &Path,
    styles: &[style_matrix::StyleCase],
    batch: &MaskedTelemetryBatch,
    perf: &deskkit_common::PerformanceBatch,
    now_ms: u64,
) -> Result<(usize, usize)> {
    let (mut sandbox, _) = load_preview_sandbox(wasm_host, pkg, configs_dir)?;
    let (mut checked, mut drifting) = (0usize, 0usize);
    let quotes = (pkg.id() == "com.deskkit.stocks").then_some(audit_samples::DEMO_QUOTES);
    for case in styles {
        sandbox.on_config_changed(&serialize_config_kv(&case.config))?;
        feed_preview_samples(&mut sandbox, pkg, batch, perf, now_ms, &case.config, false);
        let (case_checked, case_drifting) =
            probe_chart_drift(&mut sandbox, pkg, &case.name, (batch, perf), quotes, now_ms)?;
        checked += case_checked;
        drifting += case_drifting;
    }
    Ok((checked, drifting))
}

/// 以目前的設定與狀態繪製短數值、長數值各一次並比較走勢圖寬度；回傳值同 [`audit_chart_drift`]。
fn probe_chart_drift(
    sandbox: &mut SandboxedComponentWidget,
    pkg: &InstalledWidgetPackage,
    style_name: &str,
    (batch, perf): (&MaskedTelemetryBatch, &deskkit_common::PerformanceBatch),
    quotes: Option<&str>,
    now_ms: u64,
) -> Result<(usize, usize)> {
    let (mut checked, mut drifting) = (0usize, 0usize);
    let mut frames: Vec<Vec<Vec<DrawPrimitive>>> =
        vec![Vec::new(); pkg.manifest.widget.sizes.len()];
    for busy in [false, true] {
        let (probe, probe_perf) = drift_probe_telemetry(batch, perf, busy);
        if let Some(wire) = quotes {
            sandbox.on_config_changed(&audit_samples::quotes_with_price_length(wire, busy))?;
        }
        sandbox.on_telemetry_with_performance(&probe, &probe_perf)?;
        sandbox.on_wakeup(now_ms)?;
        for ((size, nodes), frames) in pkg
            .manifest
            .widget
            .sizes
            .iter()
            .zip(render_all_sizes(sandbox, pkg, now_ms)?)
            .zip(&mut frames)
        {
            let (w_dip, h_dip) = size.dip_dimensions();
            frames.push(compute_layout_flat(
                &nodes,
                w_dip,
                h_dip,
                &ApproxTextMeasurer,
            )?);
        }
    }
    for (size, frames) in pkg.manifest.widget.sizes.iter().zip(&frames) {
        if !frames
            .iter()
            .flatten()
            .any(|p| matches!(p.kind, PrimitiveKind::Sparkline { .. }))
        {
            continue;
        }
        checked += 1;
        let issues = deskkit_render::layout::audit_sparkline_width_invariance(frames);
        drifting += usize::from(!issues.is_empty());
        let (cols, rows) = size.grid_span();
        for issue in issues {
            println!(
                "[AUDIT] 抖動 {} {cols}x{rows} [{style_name}] {:?}: {}",
                pkg.id(),
                issue.kind,
                issue.detail
            );
        }
    }
    Ok((checked, drifting))
}

/// 稽核中的套件單次繪製用掉最多的運算步數；沙盒每次呼叫有上限，超過就中止。
static AUDIT_PEAK_FUEL: AtomicU64 = AtomicU64::new(0);

/// 以目前的狀態繪製套件支援的每個尺寸（順序同 Manifest 的 `sizes`）。
fn render_all_sizes(
    sandbox: &mut SandboxedComponentWidget,
    pkg: &InstalledWidgetPackage,
    now_ms: u64,
) -> Result<Vec<Vec<FlatUiNode>>> {
    let mut rendered = Vec::with_capacity(pkg.manifest.widget.sizes.len());
    for size in &pkg.manifest.widget.sizes {
        let (width_dip, height_dip) = size.dip_dimensions();
        let (mut nodes, metrics) = sandbox.on_render(ComponentFrameContext {
            size: *size,
            width_dip,
            height_dip,
            dpi_scale: 1.0,
            theme: ThemeMode::Dark,
            accent_rgba: 0x0A84_FFFF,
            timestamp_ms: now_ms,
        })?;
        AUDIT_PEAK_FUEL.fetch_max(metrics.fuel_consumed, Ordering::Relaxed);
        media_host::dress_sample(&mut nodes);
        rendered.push(nodes);
    }
    Ok(rendered)
}

/// 示意狀態的比較用畫面：鍵為（完整設定, 時間, 走勢方式），值為每個尺寸的節點。
type SampleBaselines = HashMap<(String, u64, TelemetrySeries), Vec<Vec<FlatUiNode>>>;

/// 一個示意狀態在各樣式的繪製結果。
struct RenderedSample {
    /// 每種樣式：名稱與設定、已套用狀態的沙盒、每個尺寸的節點
    cases: Vec<(
        style_matrix::StyleCase,
        SandboxedComponentWidget,
        Vec<Vec<FlatUiNode>>,
    )>,
    /// 所有樣式與尺寸都和一般示意資料完全相同的模式（代表狀態沒有生效）
    unchanged_modes: Vec<String>,
}

/// 在全新的沙盒以每種樣式繪製示意狀態，並與一般示意資料比較。
fn render_sample(
    wasm_host: &WasmComponentHost,
    pkg: &InstalledWidgetPackage,
    sample: &audit_samples::AuditSample,
    styles: &[style_matrix::StyleCase],
    baselines: &mut SampleBaselines,
) -> Result<RenderedSample> {
    let configs_dir = audit_configs_dir();
    // 每個模式是否至少有一個畫面不同
    let mut changed: BTreeMap<String, bool> = BTreeMap::new();
    let mut cases = Vec::new();
    for case in sample.cases(styles) {
        let (mut sandbox, _) = load_preview_sandbox(wasm_host, pkg, &configs_dir)?;
        sample
            .apply(&mut sandbox, &case.style.config)
            .with_context(|| format!("{} [{}]", pkg.id(), case.style.name))?;
        let nodes = render_all_sizes(&mut sandbox, pkg, sample.now_ms)?;

        let baseline_ms = sample.baseline_now_ms();
        let config_kv = serialize_config_kv(&case.baseline_config);
        let key = (config_kv, baseline_ms, sample.series);
        if !baselines.contains_key(&key) {
            let (mut plain, _) = load_preview_sandbox(wasm_host, pkg, &configs_dir)?;
            plain.on_config_changed(&key.0)?;
            push_demo_states(&mut plain, pkg, baseline_ms, false);
            feed_telemetry_series(
                &mut plain,
                &thumbnails::demo_telemetry_batch(baseline_ms),
                &thumbnails::demo_performance_batch(),
                baseline_ms,
                sample.series,
                &case.baseline_config,
            );
            plain.on_wakeup(baseline_ms)?;
            let tree = render_all_sizes(&mut plain, pkg, baseline_ms)?;
            baselines.insert(key.clone(), tree);
        }
        let differs = baselines.get(&key) != Some(&nodes);
        *changed.entry(case.mode).or_default() |= differs;
        cases.push((case.style, sandbox, nodes));
    }
    Ok(RenderedSample {
        cases,
        unchanged_modes: changed
            .into_iter()
            .filter_map(|(mode, differs)| (!differs).then_some(mode))
            .collect(),
    })
}

/// 稽核使用套件預設設定：指向不存在的資料夾，不讀取使用者的個人設定檔。
fn audit_configs_dir() -> PathBuf {
    env::temp_dir().join("deskkit-audit-no-configs")
}

/// 每種內容的樣式在各尺寸看起來是否和前面的樣式相同，與資訊清單的 `same_at` 是否一致。
/// 回傳會在小工具庫重複出現的數量；寫了 `same_at` 但畫面略有不同的只列出來。
fn audit_look_alikes(
    pkg: &InstalledWidgetPackage,
    render: &mut impl FnMut(&BTreeMap<String, String>) -> Result<Vec<Vec<FlatUiNode>>>,
) -> Result<usize> {
    use deskkit_common::widget_look;
    let manifest = &pkg.manifest;
    let modes = manifest
        .config
        .iter()
        .find(|f| f.key == "mode")
        .map_or_else(
            || vec![None],
            |field| {
                let offered = field.options.iter().filter(|o| !o.legacy);
                offered.map(|o| Some(o.value.clone())).collect()
            },
        );
    let mut wrong = 0;
    for mode in modes {
        let mode = mode.as_deref();
        let mut drawn: Vec<(String, Vec<Vec<FlatUiNode>>)> = Vec::new();
        for (style, name) in widget_look::styles(manifest, mode, None) {
            let mut config = manifest.default_config_map();
            // 啟動器沒有項目時每種樣式都是同一個空白畫面：以示意項目比較
            if let Some((_, filled)) = launcher_preview::audit_styles(pkg.id(), &config).first() {
                config.clone_from(filled);
            }
            // 同理：預設是空白狀態的小工具，以作者在 [preview.all] 寫的內容比較
            if let Some(content) = manifest.preview.get(PREVIEW_ALL) {
                config.extend(content.clone());
            }
            WidgetLook {
                mode: mode.map(str::to_string),
                style: Some(style.clone()),
            }
            .apply_to(&mut config);
            let nodes = render(&config)?;
            for (i, size) in manifest.widget.sizes.iter().enumerate() {
                let twin = drawn.iter().find(|(_, other)| other.get(i) == nodes.get(i));
                let listed = widget_look::styles(manifest, mode, Some(*size))
                    .iter()
                    .any(|(known, _)| *known == style);
                if twin.is_some() != listed {
                    continue;
                }
                let (cols, rows) = size.grid_span();
                let at = format!("{} {cols}x{rows} {mode:?}「{name}」", pkg.id());
                match twin {
                    Some((twin, _)) => {
                        wrong += 1;
                        println!("[AUDIT] 樣式 {at} 與「{twin}」相同，沒有寫 same_at");
                    }
                    // 差別小到看不出來時可以這樣寫：只提示，由人判斷
                    None => println!("[AUDIT] 提示：樣式 {at} 寫了 same_at，畫面並非完全相同"),
                }
            }
            drawn.push((name, nodes));
        }
    }
    Ok(wrong)
}

/// 版面稽核的累計結果。
#[derive(Debug, Default)]
struct AuditTally {
    cases: usize,
    broken: usize,
    truncated: usize,
    squeezed: usize,
    small_text: usize,
    charts: usize,
    drifting: usize,
    /// 示意狀態的數量，以及其中沒有作用的（狀態, 模式）數量
    samples: usize,
    unchanged_samples: usize,
    /// `same_at` 與實際畫面不符的（樣式, 尺寸）數量
    look_alikes: usize,
}

/// 版面稽核的繪製資源、輸出位置與累計結果。
struct LayoutAuditor<'a> {
    gpu: &'a SharedGpuDevice,
    offscreen: OffscreenRenderer,
    png_dir: Option<&'a Path>,
    /// PNG 的主題（`--theme`；未指定時為深色）。版面與主題無關
    theme: ThemeMode,
    tally: AuditTally,
}

impl LayoutAuditor<'_> {
    /// 檢查一種樣式在每個尺寸的版面；指定輸出目錄時另存 PNG。
    ///
    /// `all_scales` 為 `false` 時只輸出 100% 的 PNG。
    fn check(
        &mut self,
        pkg: &InstalledWidgetPackage,
        style: &style_matrix::StyleCase,
        rendered: &[Vec<FlatUiNode>],
        all_scales: bool,
    ) -> Result<()> {
        for (size, nodes) in pkg.manifest.widget.sizes.iter().zip(rendered) {
            // 每種樣式另以 Windows 內建的寬字型各稽核一次，涵蓋自訂字型（`FP-29b`）；
            // 開關的相反值只用內建字型
            let audit_fonts: &[Option<&str>] = if style.is_toggle {
                &[None]
            } else {
                &[None, Some(AUDIT_ALT_FONTS[0]), Some(AUDIT_ALT_FONTS[1])]
            };
            for &audit_font in audit_fonts {
                self.check_nodes(pkg, style, *size, nodes, audit_font)?;
            }
            if let Some(dir) = self.png_dir {
                let scales: &[f32] = if all_scales {
                    &AUDIT_SCALES
                } else {
                    &AUDIT_SCALES[..1]
                };
                self.save_pngs(dir, pkg, style, *size, nodes, scales)?;
            }
        }
        Ok(())
    }

    fn check_nodes(
        &mut self,
        pkg: &InstalledWidgetPackage,
        style: &style_matrix::StyleCase,
        size: WidgetSize,
        nodes: &[FlatUiNode],
        audit_font: Option<&str>,
    ) -> Result<()> {
        let (w_dip, h_dip) = size.dip_dimensions();
        let (cols, rows) = size.grid_span();
        self.tally.cases += 1;
        let font_tag = audit_font.map_or_else(String::new, |f| format!(" [字型 {f}]"));
        for issue in self
            .offscreen
            .audit_layout(self.gpu, nodes, w_dip, h_dip, audit_font)?
        {
            let tag = if issue.kind == deskkit_render::LayoutIssueKind::TextTooSmall {
                // 字級與字型無關，只在預設字型計一次
                if audit_font.is_some() {
                    continue;
                }
                self.tally.small_text += 1;
                "字小"
            } else if issue.kind.is_breakage() {
                self.tally.broken += 1;
                "跑版"
            } else if matches!(
                issue.kind,
                deskkit_render::LayoutIssueKind::Squeezed
                    | deskkit_render::LayoutIssueKind::PaddingIntrusion
            ) {
                self.tally.squeezed += 1;
                "偏緊"
            } else {
                self.tally.truncated += 1;
                "截斷"
            };
            println!(
                "[AUDIT] {tag} {} {cols}x{rows} [{}]{font_tag} {:?}: {}",
                pkg.id(),
                style.name,
                issue.kind,
                issue.detail
            );
        }
        Ok(())
    }

    fn save_pngs(
        &mut self,
        dir: &Path,
        pkg: &InstalledWidgetPackage,
        style: &style_matrix::StyleCase,
        size: WidgetSize,
        nodes: &[FlatUiNode],
        scales: &[f32],
    ) -> Result<()> {
        let (w_dip, h_dip) = size.dip_dimensions();
        let (cols, rows) = size.grid_span();
        let style_tag = if style.name == "預設" {
            String::new()
        } else {
            format!("_{}", style.name.replace('=', "-").replace(',', "_"))
        };
        for &scale in scales {
            let packet = RenderPacket {
                width_dip: w_dip,
                height_dip: h_dip,
                dpi_scale: scale,
                theme: self.theme,
                screen_origin_px: (0, 0),
                photos: album_host::sample_photos(nodes),
                cover: media_host::sample_cover(nodes),
                card_hover: 0.0,
                nodes: nodes.to_vec().into(),
                opacity: 1.0,
                sonoma_fade: 0.0,
                stack: deskkit_render::StackVisual::default(),
                scale: 1.0,
                outset_dip: CARD_SHADOW_OUTSET_DIP,
                lift: 0.0,
                button_states: Vec::new(),
                high_contrast: None,
                tone: WidgetToneConfig::default(),
                font_family: None,
                tile_images: None,
            };
            let frame = self.offscreen.render_to_frame(self.gpu, &packet, None)?;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let pct = (scale * 100.0).round() as u32;
            frame.save_png(&dir.join(format!(
                "{}_{cols}x{rows}{style_tag}_{pct}.png",
                pkg.id().replace('.', "_")
            )))?;
        }
        Ok(())
    }

    /// 檢查這個套件的每個示意狀態：與樣式相同的版面與抖動檢查，另確認狀態真的改變了畫面。
    fn check_samples(
        &mut self,
        wasm_host: &WasmComponentHost,
        pkg: &InstalledWidgetPackage,
        styles: &[style_matrix::StyleCase],
    ) -> Result<()> {
        let mut baselines = SampleBaselines::new();
        for sample in audit_samples::samples_for(pkg.id()) {
            self.tally.samples += 1;
            let rendered = render_sample(wasm_host, pkg, &sample, styles, &mut baselines)?;
            for mode in &rendered.unchanged_modes {
                self.tally.unchanged_samples += 1;
                println!(
                    "[AUDIT] 無效 {} [sample={}] 模式「{mode}」的畫面與一般示意資料完全相同",
                    pkg.id(),
                    sample.name
                );
            }
            for (style, mut sandbox, nodes) in rendered.cases {
                self.check(pkg, &style, &nodes, false)?;
                if let Some((batch, perf)) = &sample.telemetry {
                    let (charts, drifting) = probe_chart_drift(
                        &mut sandbox,
                        pkg,
                        &style.name,
                        (batch, perf),
                        sample.stock_quotes(),
                        sample.now_ms,
                    )?;
                    self.tally.charts += charts;
                    self.tally.drifting += drifting;
                }
            }
        }
        Ok(())
    }
}

/// `--audit-layout`：回報目前顯示器的適配結果，並以實際文字量測稽核所有小工具 × 尺寸 × 樣式。
///
/// 小工具版面以 DIP 計算、與解析度無關；卡片像素尺寸 = DIP × 有效縮放比。因此「內容是否放得下」
/// 只需在 DIP 空間稽核一次，再由顯示器報告確認每個螢幕的有效縮放比與可用格數。
#[allow(clippy::too_many_lines)]
fn run_layout_audit(
    opts: &CliOptions,
    registry: &PackageRegistry,
    png_dir: Option<&Path>,
) -> Result<()> {
    // 1. 顯示器適配報告
    let monitors = usable_monitors();
    let icon_layout = query_desktop_icon_layout(locate_desktop_shell().ok());
    let icons = icon_layout
        .as_ref()
        .map(deskkit_desktop::DesktopIconLayout::occupied_rects)
        .unwrap_or_default();
    match &icon_layout {
        Some(layout) => println!(
            "[AUDIT] 桌面圖示 {} 個，格距 {:?}，圖示大小 {:?}",
            layout.positions.len(),
            layout.cell,
            layout.icon_size
        ),
        None => println!("[AUDIT] 無法讀取桌面圖示位置（以沒有圖示計算可用格數）"),
    }
    for mon in &monitors {
        let grid = grid_for(mon);
        let mut occupied: Vec<RectI32> = Vec::new();
        while let Some(rect) =
            grid.place_strict(None, WidgetSize::Small2x2, mon.work_area, &occupied, &icons)
        {
            occupied.push(rect);
        }
        let oversized: Vec<String> = WidgetSize::ALL
            .into_iter()
            .filter(|size| !grid.fits(*size, mon.work_area))
            .map(|size| {
                let (cols, rows) = size.grid_span();
                format!("{cols}x{rows}")
            })
            .collect();
        println!(
            "[AUDIT] 螢幕 {}：工作區 {}×{} px，系統縮放 {:.0}%，卡片縮放 {:.1}%，避開圖示後可放 {} 個 2x2{}",
            mon.device_name,
            mon.work_area.width,
            mon.work_area.height,
            mon.dpi_scale * 100.0,
            grid.scale() * 100.0,
            occupied.len(),
            if oversized.is_empty() {
                String::new()
            } else {
                format!("；放不下的尺寸：{}", oversized.join("、"))
            }
        );
    }

    audit_manager_text_scale(opts, &monitors);

    // 2. 內容稽核
    let started = Instant::now();
    let gpu = SharedGpuDevice::new().or_else(|_| SharedGpuDevice::new_warp())?;
    let mut auditor = LayoutAuditor {
        gpu: &gpu,
        offscreen: OffscreenRenderer::new(&gpu),
        png_dir,
        theme: opts.theme_explicit.unwrap_or(ThemeMode::Dark),
        tally: AuditTally::default(),
    };
    let wasm_host = new_wasm_host(opts, None)?;
    // 固定的時間與示意資料（不取樣本機）：每次稽核的內容與結果都相同
    let now_ms = thumbnails::DEMO_NOW_MS;
    let live_batch = thumbnails::demo_telemetry_batch(now_ms);
    let preview_performance = thumbnails::demo_performance_batch();
    let configs_dir = audit_configs_dir();
    if let Some(dir) = png_dir {
        fs::create_dir_all(dir)?;
    }

    for pkg in registry.all() {
        // 暫時性沙盒：不讀寫使用者的小工具資料（待辦、計時狀態等）
        let (mut sandbox, base_config) = load_preview_sandbox(&wasm_host, pkg, &configs_dir)?;
        // 每個模式的預設樣式 + 每個版面相關選項
        let mut styles = style_matrix::style_cases(&pkg.manifest, &base_config);
        // 有 [preview] 的套件：預覽圖用的內容也要排得下
        if !pkg.manifest.preview.is_empty() {
            styles.extend(listed_styles(&pkg.manifest).iter().map(|style| {
                style_matrix::StyleCase {
                    name: format!("preview={}", style.value),
                    config: preview_config(&pkg.manifest, style),
                    is_base: false,
                    is_toggle: false,
                }
            }));
        }
        styles.extend(
            launcher_preview::audit_styles(pkg.id(), &base_config)
                .into_iter()
                .map(|(name, config)| style_matrix::StyleCase {
                    name,
                    config,
                    is_base: false,
                    is_toggle: false,
                }),
        );
        for style in &styles {
            let _ = sandbox.on_config_changed(&serialize_config_kv(&style.config));
            feed_preview_samples(
                &mut sandbox,
                pkg,
                &live_batch,
                &preview_performance,
                now_ms,
                &style.config,
                false,
            );
            let rendered = render_all_sizes(&mut sandbox, pkg, now_ms)?;
            // 預設樣式輸出全部縮放比；其他樣式只輸出 100%
            auditor.check(pkg, style, &rendered, style.is_base)?;
        }
        let (pkg_charts, pkg_drifting) = audit_chart_drift(
            &wasm_host,
            pkg,
            &configs_dir,
            &styles,
            &live_batch,
            &preview_performance,
            now_ms,
        )?;
        auditor.tally.charts += pkg_charts;
        auditor.tally.drifting += pkg_drifting;
        auditor.check_samples(&wasm_host, pkg, &styles)?;
        auditor.tally.look_alikes += audit_look_alikes(pkg, &mut |config| {
            let (mut sandbox, _) = load_preview_sandbox(&wasm_host, pkg, &configs_dir)?;
            sandbox.on_config_changed(&serialize_config_kv(config))?;
            feed_preview_samples(
                &mut sandbox,
                pkg,
                &live_batch,
                &preview_performance,
                now_ms,
                config,
                false,
            );
            render_all_sizes(&mut sandbox, pkg, now_ms)
        })?;
        let peak_fuel = AUDIT_PEAK_FUEL.swap(0, Ordering::Relaxed);
        let max_fuel = deskkit_runtime::SandboxLimits::default().max_fuel_per_call;
        println!(
            "[AUDIT] 運算量 {}：單次繪製最多 {peak_fuel} 步（上限 {max_fuel}）",
            pkg.id()
        );
        // 留一成餘裕：超過上限的那次繪製會被中止，卡片就停在舊內容
        if opts.audit_strict && peak_fuel > max_fuel / 10 * 9 {
            bail!("{} 的單次繪製運算量超過上限的九成", pkg.id());
        }
    }
    let AuditTally {
        cases,
        broken,
        truncated,
        squeezed,
        small_text,
        charts,
        drifting,
        samples,
        unchanged_samples,
        look_alikes,
    } = auditor.tally;
    println!(
        "[AUDIT] 已稽核 {cases} 個版面（{} 個套件 × 支援尺寸 × 樣式與 {samples} 種示意狀態）：跑版 {broken} 處，內容偏緊 {squeezed} 處，省略號截斷 {truncated} 處；耗時 {:.1} 秒",
        registry.len(),
        started.elapsed().as_secs_f32()
    );
    println!(
        "[AUDIT] 字級低於 {:.1} DIP {small_text} 處；含走勢圖的版面 {charts} 個，其中 {drifting} 個的圖寬會隨數值長短改變；沒有作用的示意狀態 {unchanged_samples} 個{}",
        deskkit_common::FONT_CAPTION_MIN_DIP,
        if opts.audit_strict {
            ""
        } else {
            "（僅提示；加上 --audit-strict 才會判定失敗）"
        }
    );
    let hc_issues = deskkit_render::verify_high_contrast_palettes();
    if hc_issues.is_empty() {
        println!("[AUDIT] 高對比黑／白色彩對比檢查通過（主文字 >= 7:1、強調與軌道 >= 3:1）");
    } else {
        for issue in &hc_issues {
            println!("[AUDIT] 高對比色彩不合格：{issue}");
        }
        bail!("高對比色彩對比檢查發現 {} 項不合格", hc_issues.len());
    }
    if broken > 0 {
        bail!("版面稽核發現 {broken} 處跑版");
    }
    if opts.audit_strict && look_alikes > 0 {
        bail!("資訊清單的 same_at 有 {look_alikes} 處與實際畫面不符");
    }
    if opts.audit_strict && small_text + drifting + unchanged_samples > 0 {
        bail!(
            "版面稽核發現 {small_text} 處字級過小、{drifting} 個版面的走勢圖會抖動、{unchanged_samples} 個示意狀態沒有作用"
        );
    }
    Ok(())
}

/// 遙測序列的起伏方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum TelemetrySeries {
    /// 加上決定性的起伏，走勢圖有可辨識的形狀
    Wave,
    /// 每一筆都相同（檢查極端值時不被起伏拉回來）
    Steady,
}

/// 每秒一筆的遙測筆數。
const SERIES_STEPS: u64 = 12;
/// 記憶體走勢另外餵入的筆數，足以畫滿 30 分鐘的走勢。
const MEMORY_SERIES_STEPS: u64 = 90;
const MEMORY_SERIES_INTERVAL_MS: u64 = 20_000;

/// 為離屏預覽與版面稽核餵入代表性的示意資料（真實遙測缺項時以固定樣本補齊）。
///
/// `config` 為小工具目前的設定（決定是否需要較長的記憶體走勢）。
fn feed_preview_samples(
    sandbox: &mut SandboxedComponentWidget,
    pkg: &InstalledWidgetPackage,
    live_batch: &MaskedTelemetryBatch,
    preview_performance: &deskkit_common::PerformanceBatch,
    now_ms: u64,
    config: &BTreeMap<String, String>,
    live_devices: bool,
) {
    let mut sample_batch = live_batch.clone();
    if pkg.id() == "com.deskkit.power"
        && sample_batch
            .wireless_devices
            .as_ref()
            .is_none_or(Vec::is_empty)
    {
        sample_batch.wireless_devices = Some(vec![
            WirelessDeviceBattery {
                name: "MX Master 3S".to_string(),
                kind: WirelessDeviceKind::Mouse,
                percent: 78,
                charging: false,
                protocol: "HID++".to_string(),
                details: None,
            },
            WirelessDeviceBattery {
                name: "Keychron K3 Pro".to_string(),
                kind: WirelessDeviceKind::Keyboard,
                percent: 54,
                charging: true,
                protocol: "Bluetooth".to_string(),
                details: None,
            },
            WirelessDeviceBattery {
                name: "AirPods Pro".to_string(),
                kind: WirelessDeviceKind::Headset,
                percent: 64,
                charging: false,
                protocol: "BLE".to_string(),
                details: Some(thumbnails::demo_earbuds()),
            },
        ]);
    }
    if pkg.id() == "com.deskkit.media" && sample_batch.media.is_none() {
        sample_batch.media = Some(thumbnails::demo_song());
        sample_batch.media_timeline = Some(thumbnails::demo_timeline(98, 243, now_ms));
    }
    push_demo_states(sandbox, pkg, now_ms, live_devices);
    // 示意的歌之前先「聽過」幾首，「最近播放」才有內容；使用者真的在播放時不加
    if pkg.id() == "com.deskkit.media" && sample_batch.media == Some(thumbnails::demo_song()) {
        for earlier in thumbnails::demo_earlier_songs(now_ms) {
            let _ = sandbox.on_telemetry(&earlier);
        }
    }
    feed_telemetry_series(
        sandbox,
        &sample_batch,
        preview_performance,
        now_ms,
        TelemetrySeries::Wave,
        config,
    );
    let _ = sandbox.on_wakeup(now_ms);
}

/// 推送一般示意資料中由宿主回寫的狀態（輸出裝置、天氣、行程、AI 用量、股票報價）。
fn push_demo_states(
    sandbox: &mut SandboxedComponentWidget,
    pkg: &InstalledWidgetPackage,
    now_ms: u64,
    live_devices: bool,
) {
    if pkg.manifest.has_telemetry_permission("audio.volume") {
        // 稽核與縮圖使用固定的裝置清單（結果可重現）；預覽圖優先使用本機實際裝置
        let live_devs = if live_devices {
            enumerate_audio_output_devices().unwrap_or_default()
        } else {
            Vec::new()
        };
        let state_str = if live_devs.len() >= 2 {
            serialize_audio_devices_state(&live_devs)
        } else {
            audit_samples::DEMO_AUDIO_DEVICES.to_string()
        };
        let _ = sandbox.on_config_changed(&format!("audio_devices_state = {state_str}"));
    }
    for wire in audit_samples::demo_state_wires(pkg.id(), now_ms) {
        let _ = sandbox.on_config_changed(&wire);
    }
}

/// 只顯示記憶體的卡片（系統監測的記憶體模式）：走勢每 30 秒才取一點。
///
/// 其他模式不餵較長的記憶體歷史：它們以每秒一點標示涵蓋時間，多出來的點會讓說明文字失真。
fn wants_long_memory_series(manifest: &WidgetManifest, config: &BTreeMap<String, String>) -> bool {
    manifest.has_telemetry_permission("memory.detail")
        && config
            .get(deskkit_common::family::registry::MODE_CONFIG_KEY)
            .is_some_and(|mode| mode == "memory")
}

/// 餵入一段走勢：時間戳每筆前進 1 秒並結束於 `now_ms`；只顯示記憶體的卡片先補上數分鐘、
/// 每 20 秒一筆的記憶體用量。
fn feed_telemetry_series(
    sandbox: &mut SandboxedComponentWidget,
    batch: &MaskedTelemetryBatch,
    perf: &deskkit_common::PerformanceBatch,
    now_ms: u64,
    series: TelemetrySeries,
    config: &BTreeMap<String, String>,
) {
    if let Some(memory) = batch
        .memory
        .as_ref()
        .filter(|_| wants_long_memory_series(sandbox.manifest(), config))
    {
        for step in 0..MEMORY_SERIES_STEPS {
            let mut memory = memory.clone();
            if series == TelemetrySeries::Wave {
                // 兩個週期疊加：在示意值下方 0–12% 之間起伏
                #[allow(clippy::cast_precision_loss)]
                let phase = step as f32;
                let dip = (phase * 0.45).sin().mul_add(4.0, (phase * 1.3).cos() * 2.0) + 6.0;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let delta = memory.total_bytes / 1_000 * (dip * 10.0) as u64;
                lower_memory(&mut memory, delta);
            }
            let earlier = MaskedTelemetryBatch {
                timestamp_ms: now_ms.saturating_sub(
                    SERIES_STEPS * 1_000 + (MEMORY_SERIES_STEPS - step) * MEMORY_SERIES_INTERVAL_MS,
                ),
                memory: Some(memory),
                ..MaskedTelemetryBatch::default()
            };
            let _ = sandbox.on_telemetry(&earlier);
        }
    }
    for step in 0..SERIES_STEPS {
        let mut sample = batch.clone();
        // 每秒一筆，最後一筆是現在
        sample.timestamp_ms = now_ms.saturating_sub((SERIES_STEPS - 1 - step) * 1_000);
        if series == TelemetrySeries::Steady {
            let _ = sandbox.on_telemetry_with_performance(&sample, perf);
            continue;
        }
        let perf = preview_performance_step(perf, step);
        if let Some(ref mut c) = sample.cpu {
            // 總使用率與逐核心資料取自同一組（已套用相同起伏的）數值，畫面上不會出現
            // 「總量 89%、各核心都在 20% 上下」這種互相矛盾的數字
            if let Some(mean) = perf.cpu_cores.as_ref().and_then(|snapshot| {
                #[allow(clippy::cast_precision_loss)]
                let count = snapshot.cores.len() as f32;
                (count > 0.0).then(|| {
                    snapshot
                        .cores
                        .iter()
                        .map(|core| core.utility_pct)
                        .sum::<f32>()
                        / count
                })
            }) {
                c.total_utility_pct = mean;
            } else {
                #[allow(clippy::cast_precision_loss)]
                let wave = ((step as f32) * 0.55).sin() * 14.0;
                c.total_utility_pct = (c.total_utility_pct + wave).clamp(5.0, 92.0);
            }
        }
        // 顯示卡：系統用量與顯示卡監測使用同一張卡的名稱與視訊記憶體
        if let (Some(g), Some(detail)) = (sample.gpu.as_mut(), perf.gpu_detail.as_ref()) {
            g.adapter_name.clone_from(&detail.adapter_name);
            g.vram_used_bytes = detail.dedicated_used_bytes;
            g.vram_total_bytes = detail.dedicated_total_bytes;
            if let Some(engine) = detail.engines.first() {
                g.utilization_pct = engine.utilization_pct;
            }
        }
        if let Some(ref mut n) = sample.network {
            // 固定樣本的走勢圖會是一條直線；流量加上起伏，最後一筆仍接近示意值
            n.rx_bytes_per_sec = n.rx_bytes_per_sec.max(1_200_000) / 2 + (step * 7 % 5) * 460_000;
            n.tx_bytes_per_sec = n.tx_bytes_per_sec.max(240_000) / 2 + (step * 5 % 4) * 95_000;
        }
        if let Some(ref mut m) = sample.memory {
            // 記憶體變化平緩：在示意值附近緩升緩降，用量與百分比同步
            let delta = [0u64, 1, 2, 4, 5, 5, 4, 3, 3, 2, 1, 0]
                .get(usize::try_from(step).unwrap_or(0))
                .copied()
                .unwrap_or(0)
                * (m.total_bytes / 100);
            lower_memory(m, delta);
        }
        let _ = sandbox.on_telemetry_with_performance(&sample, &perf);
    }
}

/// 記憶體用量減少 `delta` 位元組，可用量與百分比同步。
fn lower_memory(memory: &mut deskkit_common::MemorySnapshot, delta: u64) {
    memory.used_bytes = memory.used_bytes.saturating_sub(delta);
    memory.available_bytes = memory.total_bytes.saturating_sub(memory.used_bytes);
    #[allow(clippy::cast_precision_loss)]
    {
        memory.used_pct = (memory.used_bytes as f32) / (memory.total_bytes.max(1) as f32) * 100.0;
    }
}

/// 為離屏預覽取得進階效能批次：差值型計數器需要基線，故間隔約 1 秒再取樣一次；
/// 本機沒有實體顯示卡負載資料時（離線／虛擬機）補上示範資料，其餘一律使用實測值。
fn collect_preview_performance(
    hub: &mut TelemetryHub<WindowsTelemetryProvider>,
    now_ms: u64,
) -> deskkit_common::PerformanceBatch {
    std::thread::sleep(Duration::from_millis(1_100));
    hub.invalidate_intervals();
    hub.tick(now_ms + 1_100);
    let mut perf = hub.latest_performance().clone();

    if perf
        .gpu_detail
        .as_ref()
        .is_none_or(|g| g.engines.is_empty())
    {
        const GIB: u64 = 1024 * 1024 * 1024;
        let engine = |kind: &str, utilization_pct: f32| deskkit_common::GpuEngineUsage {
            kind: kind.to_string(),
            utilization_pct,
        };
        perf.gpu_detail = Some(deskkit_common::GpuDetailSnapshot {
            adapter_name: "RTX 4070".to_string(),
            engines: vec![
                engine("3D", 34.0),
                engine("VideoDecode", 12.0),
                engine("Copy", 4.0),
                engine("VideoEncode", 0.0),
            ],
            dedicated_used_bytes: 3 * GIB + GIB / 5,
            dedicated_total_bytes: 12 * GIB,
            shared_used_bytes: GIB / 2,
            shared_total_bytes: 16 * GIB,
            temperature_c: Some(58.0),
        });
    }
    if perf
        .processes
        .as_ref()
        .is_none_or(|p| p.top_cpu.is_empty() || p.top_memory.is_empty())
    {
        const MIB: u64 = 1024 * 1024;
        let entry = |name: &str, instances: u16, cpu_pct: f32, memory_mib: u64| {
            deskkit_common::ProcessSample {
                name: name.to_string(),
                instances,
                cpu_pct,
                memory_bytes: memory_mib * MIB,
            }
        };
        let rows = vec![
            entry("chrome", 23, 18.4, 3_240),
            entry("Code", 12, 6.2, 1_820),
            entry("dwm", 1, 2.1, 140),
            entry("explorer", 1, 1.4, 210),
            entry("MsMpEng", 1, 0.9, 410),
            entry("Spotify", 5, 0.6, 520),
            entry("svchost", 77, 0.5, 690),
            entry("System", 1, 0.3, 12),
        ];
        let mut by_memory = rows.clone();
        by_memory.sort_by_key(|entry| std::cmp::Reverse(entry.memory_bytes));
        perf.processes = Some(deskkit_common::ProcessSnapshot {
            top_cpu: rows,
            top_memory: by_memory,
            process_count: 212,
            thread_count: 3_140,
        });
    }
    perf
}

/// 預覽用：對進階效能批次套用決定性起伏，讓走勢圖在離屏截圖中有可辨識的形狀。
fn preview_performance_step(
    base: &deskkit_common::PerformanceBatch,
    step: u64,
) -> deskkit_common::PerformanceBatch {
    #[allow(clippy::cast_precision_loss)]
    let wave = ((step as f32) * 0.55).sin();
    let mut perf = base.clone();
    if let Some(ref mut disk) = perf.disk_io {
        for dev in &mut disk.devices {
            dev.read_bytes_per_sec = dev
                .read_bytes_per_sec
                .saturating_add((step % 5) * 1_800_000);
            dev.write_bytes_per_sec = dev.write_bytes_per_sec.saturating_add((step % 4) * 900_000);
            dev.active_pct = wave.mul_add(6.0, dev.active_pct).clamp(1.0, 96.0);
        }
    }
    if let Some(engine) = perf.gpu_detail.as_mut().and_then(|g| g.engines.first_mut()) {
        engine.utilization_pct = wave.mul_add(11.0, engine.utilization_pct).clamp(2.0, 96.0);
    }
    // 逐核心使用率也套用起伏（相位各自錯開），走勢圖才有形狀，且總量＝各核心平均
    if let Some(cores) = perf.cpu_cores.as_mut() {
        for (index, core) in cores.cores.iter_mut().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let phase = ((step as f32) * 0.55 + (index as f32) * 0.9).sin();
            core.utility_pct = phase.mul_add(9.0, core.utility_pct).clamp(2.0, 98.0);
        }
    }
    perf
}

/// 無頭端對端套件與沙盒管線自檢（`--dry-run`）。
fn run_headless_pipeline_check(opts: &CliOptions, registry: &PackageRegistry) -> Result<()> {
    let wasm_host = new_wasm_host(opts, None)?;
    let configs_dir = default_widget_configs_dir();
    let mut hub = TelemetryHub::new(WindowsTelemetryProvider::new());
    for ch in [
        TelemetryChannel::CpuUtility,
        TelemetryChannel::MemorySummary,
        TelemetryChannel::NetworkThroughput,
        TelemetryChannel::BatteryStatus,
        TelemetryChannel::WirelessDevices,
        TelemetryChannel::DiskSpace,
        TelemetryChannel::AudioVolume,
        TelemetryChannel::SystemUptime,
        TelemetryChannel::GpuEngine,
        TelemetryChannel::MediaNowPlaying,
    ] {
        hub.subscribe(ch);
    }
    for ch in PERFORMANCE_CHANNELS {
        hub.subscribe(ch);
    }
    let now_ms = current_unix_ms();
    let snap = hub.tick(now_ms).clone();
    let performance = hub.latest_performance().clone();

    let mut checked = 0usize;
    for pkg in registry.all() {
        let (mut sandbox, _) = load_package_sandbox(&wasm_host, pkg, pkg.id(), &configs_dir)?;
        let _ = sandbox.on_telemetry_with_performance(&snap, &performance);
        let _ = sandbox.on_wakeup(now_ms);
        let size = pkg.manifest.widget.default_size;
        let (w_dip, h_dip) = size.dip_dimensions();
        let (nodes, _) = sandbox.on_render(ComponentFrameContext {
            size,
            width_dip: w_dip,
            height_dip: h_dip,
            dpi_scale: 1.0,
            theme: ThemeMode::Dark,
            accent_rgba: 0x0A84_FFFF,
            timestamp_ms: now_ms,
        })?;
        let prims = compute_layout_flat(&nodes, w_dip, h_dip, &ApproxTextMeasurer)?;
        tracing::info!(
            id = pkg.id(),
            version = %pkg.version(),
            nodes = nodes.len(),
            primitives = prims.len(),
            "獨立套件無頭管線驗證通過"
        );
        // 每種回呼多跑幾次：耗時分佈與 on-render 回傳量（確認沙盒期限與上限不會誤殺正常小工具）
        let init_kv = serialize_config_kv(&load_widget_config_dpapi(
            &configs_dir,
            &pkg.manifest,
            pkg.id(),
        ));
        let profile =
            callback_timing::profile_widget(&mut sandbox, &init_kv, &snap, &performance, now_ms)?;
        let faults = sandbox
            .circuit_breaker()
            .faults_in_window_at(Instant::now());
        println!(
            "{}{}",
            callback_timing::format_profile(pkg.id(), &profile),
            if faults > 0 {
                format!(" | FAULTS {faults}")
            } else {
                String::new()
            }
        );
        checked += 1;
    }
    for rejected in registry.rejected() {
        println!(
            "[SKIP] {}（{}）：{}",
            rejected.widget_id,
            rejected.package_dir.display(),
            rejected.reason
        );
    }
    println!(
        "[OK] DeskKit 純框架無頭自檢完成：已動態載入並驗證 {checked} 個獨立小工具套件（.cwasm 皆通過信任驗證）。"
    );
    Ok(())
}

/// 已啟用卻沒有顯示在桌面上的小工具（套件 ID → 給使用者看的原因）。
type WidgetNotes = BTreeMap<String, String>;

/// 桌面放不下時的說明（顯示於管理中心）。
const NOTE_NO_ROOM: &str = "桌面已無空位，暫未顯示：請改用較小尺寸，或停用／移開其他小工具";
/// 套件載入失敗、原因不明時的說明（顯示於管理中心「載入失敗」列下方）。
const NOTE_LOAD_FAILED: &str = deskkit_common::user_messages::WIDGET_DAMAGED_ZH;
/// 執行中多次發生錯誤、熔斷器暫停執行時的說明（顯示於管理中心；卡片上有「重新啟用」）。
const NOTE_ISOLATED: &str =
    "多次發生錯誤，已暫停執行：稍後會自動再試，或點桌面卡片上的「重新啟用」";
/// 預編譯檔未通過信任驗證時的說明（顯示於管理中心「載入失敗」列下方）。
const NOTE_UNTRUSTED: &str = deskkit_common::user_messages::WIDGET_UNTRUSTED_ZH;

/// 最近一小時反覆出錯重建的小工具在管理中心的標示前綴。
const NOTE_UNSTABLE_PREFIX: &str = "不穩定：";

/// 「不穩定」說明（`restarts` 為最近一小時重新啟動的次數）。
fn unstable_note(restarts: usize) -> String {
    format!(
        "{NOTE_UNSTABLE_PREFIX}最近一小時出錯並重新啟動了 {restarts} 次；一小時內累計 {} 次會暫停 30 分鐘",
        deskkit_runtime::CIRCUIT_LONG_WINDOW_MAX_FAULTS
    )
}

/// 執行中小工具的狀態說明：熔斷暫停中優先，其次是最近一小時反覆重建的「不穩定」。
fn runtime_status_note(
    breaker: &deskkit_runtime::WidgetCircuitBreaker,
    now: Instant,
) -> Option<String> {
    if breaker.state_at(now) == deskkit_runtime::CircuitState::Open {
        Some(NOTE_ISOLATED.to_string())
    } else if breaker.is_unstable_at(now) {
        Some(unstable_note(breaker.faults_in_long_window_at(now)))
    } else {
        None
    }
}

/// 這個「未顯示」說明是否代表載入失敗（管理中心提供「重試」與「開啟日誌資料夾」）。
/// 宿主記錄的說明只有「桌面放不下」與載入失敗原因兩類（熔斷與不穩定說明不記在這裡）。
fn is_load_failure_note(note: &str) -> bool {
    note != NOTE_NO_ROOM && note != NOTE_ISOLATED && !note.starts_with(NOTE_UNSTABLE_PREFIX)
}

/// 依載入錯誤的種類選擇給使用者看的白話原因（不受信任、版本不相容、套件內容有誤、檔案損毀）。
fn load_failure_note(err: &anyhow::Error) -> String {
    let untrusted = err.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<RuntimeError>(),
            Some(RuntimeError::UntrustedArtifact(_))
        )
    });
    if untrusted {
        return NOTE_UNTRUSTED.to_string();
    }
    deskkit_common::user_messages::user_message_for_chain(err.chain())
        .unwrap_or_else(|| NOTE_LOAD_FAILED.to_string())
}

/// 首次啟動時預設擺上桌面的起始組合（`SC-13`；套件、模式、尺寸）；其餘由使用者在管理中心自行啟用。
const STARTER_WIDGETS: [(&str, Option<&str>, WidgetSize); 3] = [
    ("com.deskkit.time", Some("clock"), WidgetSize::Small2x2),
    (
        "com.deskkit.system-monitor",
        Some("overview"),
        WidgetSize::Medium4x2,
    ),
    ("com.deskkit.weather", None, WidgetSize::Medium4x2),
];

/// 起始組合中 ID 已改變的舊套件：安裝了舊版但還沒完成首次設定的人，優先沿用它們的設定。
const LEGACY_STARTER_WIDGET_IDS: [&str; 2] = ["com.deskkit.clock", "com.deskkit.system-usage"];

/// 擺上起始組合並寫入各自的模式與尺寸，回傳啟用清單。已有設定檔的實例沿用使用者的設定。
fn place_starter_widgets(
    registry: &PackageRegistry,
    persisted: &mut PersistedLayout,
    configs_dir: &Path,
) -> Vec<String> {
    let ids = starter_widget_ids(registry);
    for (package, mode, size) in STARTER_WIDGETS {
        let has_config = configs_dir.join(format!("{package}.toml")).exists();
        if has_config || !ids.iter().any(|id| id == package) {
            continue;
        }
        persisted
            .widget_sizes
            .entry(package.to_string())
            .or_insert(size);
        let add = deskkit_render::ManagerInstanceAdd {
            package: package.to_string(),
            size,
            look: WidgetLook::of_mode(mode),
            copy_of: None,
        };
        instances::write_look(registry, configs_dir, package, &add);
    }
    ids
}

/// 首次啟動的起始組合：優先採用官方建議的三個；都不存在時取註冊表前三個。
fn starter_widget_ids(registry: &PackageRegistry) -> Vec<String> {
    let preferred: Vec<String> = STARTER_WIDGETS
        .iter()
        .filter(|(id, ..)| registry.get(id).is_some())
        .map(|(id, ..)| (*id).to_string())
        .collect();
    if preferred.is_empty() {
        registry
            .all()
            .into_iter()
            .take(STARTER_WIDGETS.len())
            .map(|pkg| pkg.id().to_string())
            .collect()
    } else {
        preferred
    }
}

/// 列舉螢幕；無法取得任何螢幕資訊時以主螢幕工作區作為唯一螢幕。
fn usable_monitors() -> Vec<MonitorDescriptor> {
    let mut monitors = enumerate_monitors();
    if monitors.is_empty() {
        let area = primary_monitor_work_area();
        monitors.push(MonitorDescriptor {
            id: MonitorId(0),
            device_name: String::new(),
            hardware_id: "DISPLAY1".to_string(),
            is_primary: true,
            bounds: area,
            work_area: area,
            dpi: 96,
            dpi_scale: 1.0,
        });
    }
    monitors
}

/// 指定螢幕的小工具網格（含緊湊螢幕的有效縮放比）。
fn grid_for(mon: &MonitorDescriptor) -> GridConfig {
    GridConfig::for_monitor(mon.work_area, mon.dpi_scale)
}

/// 放置小工具時的位置偏好。
#[derive(Debug, Clone, Copy)]
enum PlacementAnchor<'a> {
    /// 沒有偏好：由各螢幕右上往左下找第一個空位
    Auto,
    /// 還原存檔的邏輯網格座標
    Grid { device: &'a str, col: i32, row: i32 },
    /// 盡量靠近目前的像素位置（拖移放開、螢幕變動、閃避圖示）
    Near { device: &'a str, rect: RectI32 },
}

/// 為小工具找一個**不與任何小工具或桌面圖示重疊**的位置。
///
/// 先依偏好在對應螢幕上找（原位空著就用原位，否則取最近的空位），找不到再換其他螢幕；
/// 所有螢幕都沒有空位時回傳 `None`。呼叫端必須處理 `None`，不得退回會重疊的位置。
fn find_free_placement<'m>(
    monitors: &'m [MonitorDescriptor],
    anchor: PlacementAnchor<'_>,
    size: WidgetSize,
    occupied: &[RectI32],
    desktop_icons: &[RectI32],
) -> Option<(&'m MonitorDescriptor, RectI32)> {
    let by_device = |device: &str| {
        monitors
            .iter()
            .find(|m| !device.is_empty() && m.device_name == device)
    };
    let anchored = match anchor {
        PlacementAnchor::Auto => None,
        PlacementAnchor::Grid { device, col, row } => {
            by_device(device).or_else(|| monitors.first()).map(|mon| {
                let grid = grid_for(mon);
                let step = grid.cell_px + grid.gap_px;
                (
                    mon,
                    mon.work_area.x + grid.margin_px + col.max(0) * step,
                    mon.work_area.y + grid.margin_px + row.max(0) * step,
                )
            })
        }
        PlacementAnchor::Near { device, rect } => by_device(device)
            .or_else(|| find_monitor_for_rect(monitors, rect))
            .or_else(|| monitors.first())
            .map(|mon| (mon, rect.x, rect.y)),
    };
    if let Some((mon, x, y)) = anchored {
        if let Some(rect) =
            grid_for(mon).place_strict(Some((x, y)), size, mon.work_area, occupied, desktop_icons)
        {
            return Some((mon, rect));
        }
    }
    monitors.iter().find_map(|mon| {
        grid_for(mon)
            .place_strict(None, size, mon.work_area, occupied, desktop_icons)
            .map(|rect| (mon, rect))
    })
}

/// 目前所有小工具佔用的矩形（滑移中的以終點計）；`except` 為要排除的索引。
fn occupied_rects(widgets: &[ActiveWidget], except: Option<usize>) -> Vec<RectI32> {
    widgets
        .iter()
        .enumerate()
        .filter(|(idx, _)| Some(*idx) != except)
        .map(|(_, w)| w.glide.map_or_else(|| w.window.screen_rect(), |g| g.target))
        .collect()
}

/// 建立小工具所需的宿主資源。
#[derive(Clone, Copy)]
struct SpawnContext<'a> {
    gpu: &'a SharedGpuDevice,
    wasm_host: &'a WasmComponentHost,
    desktop_owner: Option<Win32Hwnd>,
    opts: &'a CliOptions,
    configs_dir: &'a Path,
}

/// 在已決定的位置建立單一小工具（視窗、繪圖表面與 WASM 沙盒）。
fn mount_widget(
    ctx: SpawnContext<'_>,
    pkg: &InstalledWidgetPackage,
    instance_key: &str,
    size: WidgetSize,
    mon: &MonitorDescriptor,
    rect: RectI32,
    animator: WidgetAnimator,
) -> Result<ActiveWidget> {
    let spawn_started = Instant::now();
    let mut window = WidgetWindow::create(WidgetWindowConfig {
        bounds: rect,
        desktop_owner: ctx.desktop_owner,
        use_direct_composition: true,
        pin_to_bottom: true,
        backdrop_mode: ctx.opts.backdrop,
    })?;
    // 以網格的有效 DPI 繪製與換算點擊：緊湊螢幕上卡片會縮小，內容必須跟著同一個比例
    window.set_dpi(grid_for(mon).dpi);
    let window_ms = spawn_started.elapsed().as_millis();
    let (surface_w, surface_h) = window.surface_size_px();
    let surface = WidgetSurface::attach(ctx.gpu, window.hwnd(), surface_w, surface_h)?;
    let surface_ms = spawn_started.elapsed().as_millis();
    let (mut sandbox, mut config_values) =
        load_package_sandbox(ctx.wasm_host, pkg, instance_key, ctx.configs_dir)?;
    tracing::debug!(
        id = instance_key,
        window_ms,
        surface_ms,
        sandbox_ms = spawn_started.elapsed().as_millis(),
        "小工具啟動分段（累計毫秒）"
    );
    inject_audio_devices(pkg, &mut sandbox, &mut config_values);
    let monitor = monitor_id_for_window(window.hwnd());

    Ok(ActiveWidget {
        pkg: pkg.clone(),
        instance_key: instance_key.to_string(),
        size,
        config_values,
        window,
        surface: Some(surface),
        draw_fault: draw_fault::DrawFault::default(),
        content_fault: content_fault::ContentFault::default(),
        sandbox,
        diff_cache: FrameDiffCache::default(),
        animator,
        glide: None,
        last_nodes: Vec::new(),
        last_primitives: Vec::new(),
        monitor,
        monitor_device: mon.device_name.clone(),
        home: rect,
        dirty: true,
        last_paint_origin: None,
        next_wakeup_due_ms: 0,
        covered: false,
        behind: manager_cover::Behind::default(),
        action_gate: HostActionThrottle::new(),
        isolated_shown: false,
        number_watch: number_watch::NumberWatch::default(),
        card_changed_settings: BTreeSet::new(),
        tone: WidgetToneConfig::default(),
        last_painted_tone: None,
        last_painted_theme: None,
        restyled: Restyled::No,
        font_family: None,
        last_painted_font: None,
        stack: StackUi::for_new_widget(),
        drag_zones: Vec::new(),
    })
}

/// Smart Stack 的離屏驗證圖（`FP-31`）：頁碼圓點（深淺兩色、2×2 與目前尺寸、10 個成員的移動視窗）、
/// 拖移時的「放開以疊成堆疊」提示、換成員轉場的前後半段。
#[allow(clippy::too_many_arguments)]
fn render_stack_shots(
    gpu: &SharedGpuDevice,
    offscreen: &mut OffscreenRenderer,
    sandbox: &mut SandboxedComponentWidget,
    base: &RenderPacket<'_>,
    sizes: &[WidgetSize],
    current: WidgetSize,
    wallpaper: Option<&WallpaperBlurCache>,
    dir: &Path,
    now_ms: u64,
) -> Result<()> {
    use deskkit_render::stack_dots::DotSide;
    use deskkit_render::{StackIndicator, StackVisual};
    let dots_on = |position: f32, total: usize, side: DotSide| StackVisual {
        indicator: Some(StackIndicator {
            position,
            total,
            alpha: 1.0,
            side,
        }),
        ..StackVisual::default()
    };
    let dots = |position: f32, total: usize| dots_on(position, total, DotSide::Right);
    let mut shots: Vec<(WidgetSize, ThemeMode, StackVisual, String)> = Vec::new();
    for size in [WidgetSize::Small2x2, current] {
        if !sizes.contains(&size) {
            continue;
        }
        let (cols, rows) = size.grid_span();
        for (theme, tag) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
            shots.push((
                size,
                theme,
                dots(1.0, 3),
                format!("stack_{cols}x{rows}_{tag}"),
            ));
        }
    }
    shots.push((
        current,
        ThemeMode::Dark,
        dots(6.0, 10),
        "stack_many_dark".into(),
    ));
    // 最右欄或右側緊貼另一個堆疊時頁碼改畫在左側（`FP-83`）
    shots.push((
        current,
        ThemeMode::Dark,
        dots_on(1.0, 3, DotSide::Left),
        "stack_left_dark".into(),
    ));
    shots.push((
        current,
        ThemeMode::Dark,
        StackVisual {
            drop_hint_alpha: 1.0,
            ..StackVisual::default()
        },
        "stack_drop_hint_dark".into(),
    ));
    for (offset, alpha, tag) in [(-7.0, 0.5, "out"), (7.0, 0.55, "in")] {
        shots.push((
            current,
            ThemeMode::Dark,
            StackVisual {
                content_offset_dip: offset,
                content_alpha: alpha,
                ..dots(1.4, 3)
            },
            format!("stack_transition_{tag}_dark"),
        ));
    }
    for (size, theme, visual, name) in shots {
        let (w_dip, h_dip) = size.dip_dimensions();
        let (nodes, _) = sandbox.on_render(ComponentFrameContext {
            size,
            width_dip: w_dip,
            height_dip: h_dip,
            dpi_scale: 1.5,
            theme,
            accent_rgba: 0x0A84_FFFF,
            timestamp_ms: now_ms,
        })?;
        let mut packet = base.clone();
        packet.width_dip = w_dip;
        packet.height_dip = h_dip;
        packet.theme = theme;
        packet.nodes = nodes.into();
        packet.stack = visual;
        offscreen
            .render_to_frame(gpu, &packet, wallpaper)?
            .save_png(&dir.join(format!("com_deskkit_weather_{name}.png")))?;
    }
    render_toast_shots(gpu, offscreen, wallpaper, dir)
}

/// 一張提示驗證圖：主文字、說明、懸停、高對比、材質、拖曳量 (DIP) 與檔名。
struct ToastShot {
    message: &'static str,
    detail: Option<&'static str>,
    hover: bool,
    /// 按住「復原」（懸停與按住的對比都 ≥ 4.5:1）
    pressed: bool,
    high_contrast: bool,
    material: deskkit_render::toast::ToastMaterial,
    drag: (f32, f32),
    name: &'static str,
}

/// 提示驗證圖的清單：深色、淺色（`FP-97`）、降低飽和度前的對照（`FP-110`）與拖曳關閉途中（`FP-105`）。
fn toast_shots() -> Vec<ToastShot> {
    use deskkit_common::ui_copy;
    use deskkit_render::toast::{DARK, LIGHT, ToastMaterial};
    let shot = |message, detail, material, name| ToastShot {
        message,
        detail,
        hover: false,
        pressed: false,
        high_contrast: false,
        material,
        drag: (0.0, 0.0),
        name,
    };
    // 降低飽和度之前（Wave 9：原圖、0.86）：與 `toast_stacked` 對照材質是否中性
    let before = ToastMaterial {
        saturation: 1.0,
        tint_over_wallpaper: deskkit_common::ColorRgba {
            a: 0.86,
            ..DARK.tint_over_wallpaper
        },
        ..DARK
    };
    // 上一輪的飽和度 0.4：與 0.2 對照
    let round1 = ToastMaterial {
        saturation: 0.4,
        ..DARK
    };
    let tip = Some(ui_copy::TOAST_FIRST_STACK_TIP);
    vec![
        shot(ui_copy::TOAST_STACKED, None, DARK, "toast_stacked"),
        ToastShot {
            hover: true,
            ..shot(ui_copy::TOAST_STACKED, None, DARK, "toast_stacked_hover")
        },
        shot(ui_copy::TOAST_STACKED, tip, DARK, "toast_first_stack_tip"),
        ToastShot {
            hover: true,
            ..shot(
                ui_copy::TOAST_STACKED,
                tip,
                DARK,
                "toast_first_stack_tip_hover",
            )
        },
        ToastShot {
            high_contrast: true,
            ..shot(ui_copy::TOAST_DISSOLVED, None, DARK, "toast_high_contrast")
        },
        shot(
            ui_copy::TOAST_REMOVED_NAMED,
            None,
            DARK,
            "toast_long_message",
        ),
        shot(ui_copy::TOAST_STACKED, None, LIGHT, "toast_stacked_light"),
        ToastShot {
            hover: true,
            ..shot(
                ui_copy::TOAST_STACKED,
                None,
                LIGHT,
                "toast_stacked_light_hover",
            )
        },
        ToastShot {
            hover: true,
            pressed: true,
            ..shot(
                ui_copy::TOAST_STACKED,
                None,
                LIGHT,
                "toast_stacked_light_pressed",
            )
        },
        ToastShot {
            hover: true,
            pressed: true,
            ..shot(ui_copy::TOAST_STACKED, None, DARK, "toast_stacked_pressed")
        },
        shot(
            ui_copy::TOAST_STACKED,
            tip,
            LIGHT,
            "toast_first_stack_tip_light",
        ),
        shot(
            ui_copy::TOAST_STACKED,
            None,
            before,
            "toast_stacked_saturated_before",
        ),
        shot(
            ui_copy::TOAST_STACKED,
            None,
            round1,
            "toast_stacked_saturation_0_4",
        ),
        ToastShot {
            drag: (0.0, deskkit_render::toast_gesture::DRAG_DISMISS),
            ..shot(ui_copy::TOAST_STACKED, None, DARK, "toast_drag_dismiss")
        },
    ]
}

/// 桌面輕量提示的驗證圖（`FP-69`）：見 [`toast_shots`]。另外量測材質的彩度（`FP-110`）寫入
/// `toast_material_measure.txt`。
fn render_toast_shots(
    gpu: &SharedGpuDevice,
    offscreen: &mut OffscreenRenderer,
    wallpaper: Option<&WallpaperBlurCache>,
    dir: &Path,
) -> Result<()> {
    let mut measure = String::new();
    for shot in toast_shots() {
        let frame = render_toast_shot(gpu, offscreen, wallpaper, &shot)?;
        frame.save_png(&dir.join(format!("{}.png", shot.name)))?;
        if let Some(line) = toast_fill_chroma(&frame, shot.name) {
            measure.push_str(&line);
        }
    }
    std::fs::write(dir.join("toast_material_measure.txt"), measure)?;
    render_accent_toast_and_stack_shots(gpu, offscreen, wallpaper, dir)
}

/// 畫一張提示驗證圖。
fn render_toast_shot(
    gpu: &SharedGpuDevice,
    offscreen: &mut OffscreenRenderer,
    wallpaper: Option<&WallpaperBlurCache>,
    shot: &ToastShot,
) -> Result<deskkit_render::painter::OffscreenFrame> {
    use deskkit_common::ui_copy;
    use deskkit_render::toast::{
        self, ACTION_WEIGHT, DETAIL_SIZE, MESSAGE_SIZE, MESSAGE_WEIGHT, ToastPacket,
    };
    // 名稱很長時主文字最寬 280 DIP，以省略號結尾
    let long_name = "全球主要城市天氣預報與空氣品質即時資訊 3";
    let message = ui_copy::with_name(shot.message, long_name);
    let layout = toast::layout(
        offscreen.measure_text_width(gpu, &message, MESSAGE_SIZE, MESSAGE_WEIGHT),
        Some(offscreen.measure_text_width(gpu, ui_copy::TOAST_UNDO, MESSAGE_SIZE, ACTION_WEIGHT)),
        shot.detail.map(|d| {
            offscreen.measure_balanced_wrap(gpu, d, DETAIL_SIZE, 400, toast::DETAIL_MAX_W)
        }),
    );
    // 拖曳途中只淡化：實際拖曳時移動的是視窗本身（位移不畫在表面內）
    let fade = deskkit_render::toast_gesture::drag_alpha(shot.drag, (0.0, 1.0));
    let packet = ToastPacket {
        layout: &layout,
        message: &message,
        action: Some(ui_copy::TOAST_UNDO),
        detail: shot.detail,
        dpi_scale: 1.5,
        screen_origin_px: (900, 640),
        alpha: fade,
        offset_x: 0.0,
        offset_y: 0.0,
        scale: 1.0,
        action_hover: shot.hover,
        action_pressed: shot.pressed,
        material: shot.material,
        high_contrast: shot
            .high_contrast
            .then(HighContrastPalette::high_contrast_black),
        cache: None,
    };
    Ok(offscreen.render_toast_to_frame(gpu, &packet, wallpaper)?)
}

/// 量測提示本體左側沒有文字處的填色彩度（RGB 最大減最小，0–255；`FP-110`）。
fn toast_fill_chroma(
    frame: &deskkit_render::painter::OffscreenFrame,
    name: &str,
) -> Option<String> {
    let scale = 1.5;
    let outset = deskkit_render::toast::SHADOW_OUTSET;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let sample_x = ((outset + 9.0) * scale) as u32;
    let (blue, green, red, _) = frame.pixel_bgra(sample_x, frame.height_px / 2)?;
    let chroma = red.max(green).max(blue) - red.min(green).min(blue);
    Some(format!(
        "{name}: 填色 rgb({red}, {green}, {blue})，彩度 {chroma}/255\n"
    ))
}

/// 強調色的桌面提示與疊放落點框驗證圖（`FP-23`）：Windows 強調色為橘、黃時兩種提示材質（`FP-97`）的
/// 「復原」動作色與疊放外框（外框分別疊在深色與淺色桌布色上輸出）。畫完即還原系統偏好快取。
fn render_accent_toast_and_stack_shots(
    gpu: &SharedGpuDevice,
    offscreen: &mut OffscreenRenderer,
    wallpaper: Option<&WallpaperBlurCache>,
    dir: &Path,
) -> Result<()> {
    use deskkit_common::system_prefs::{self, SystemPrefs, color_from_argb_bytes as argb};
    use deskkit_common::ui_copy;
    use deskkit_render::toast;
    let saved = system_prefs::current();
    let follow_changed = system_prefs::set_accent_follows_system(true);
    let accents = [
        ("orange", argb(255, 0xFF, 0x8C, 0x00)),
        ("yellow", argb(255, 0xFF, 0xB9, 0x00)),
    ];
    for (tag, accent) in accents {
        system_prefs::store(SystemPrefs {
            system_accent: Some(accent),
            system_accent_light: Some(accent),
            ..saved
        });
        // 「復原」換成強調色的深色、淺色材質（含懸停與按住）
        for (light, hover, pressed, suffix) in [
            (false, false, false, ""),
            (false, true, false, "_hover"),
            (false, true, true, "_pressed"),
            (true, false, false, "_light"),
            (true, true, false, "_light_hover"),
            (true, true, true, "_light_pressed"),
        ] {
            let name = format!("toast_accent_{tag}{suffix}");
            let shot = ToastShot {
                message: ui_copy::TOAST_STACKED,
                detail: None,
                hover,
                pressed,
                high_contrast: false,
                material: toast::themed_material(light),
                drag: (0.0, 0.0),
                name: "",
            };
            render_toast_shot(gpu, offscreen, wallpaper, &shot)?
                .save_png(&dir.join(format!("{name}.png")))?;
        }
        // 疊放落點框：4×2 中尺寸卡片 @ 150%，分別疊在深色、中間調與淺色桌布色上
        let (w, h) = (480_i32, 228_i32);
        let outline = deskkit_desktop::stack_drop_preview_bgra(w, h, 1.5);
        for (backdrop_tag, backdrop) in [("dark", 38_u8), ("mid", 128_u8), ("light", 226_u8)] {
            let bgra_pixels = outline
                .chunks_exact(4)
                .flat_map(|px| {
                    // 預乘 alpha 疊在不透明底色上
                    let inv = 255 - u16::from(px[3]);
                    let over = |c: u8| {
                        u8::try_from(u16::from(c) + (u16::from(backdrop) * inv + 127) / 255)
                            .unwrap_or(u8::MAX)
                    };
                    [over(px[0]), over(px[1]), over(px[2]), 255]
                })
                .collect();
            let frame = deskkit_render::painter::OffscreenFrame {
                width_px: w.unsigned_abs(),
                height_px: h.unsigned_abs(),
                bgra_pixels,
            };
            frame.save_png(&dir.join(format!("stack_drop_accent_{tag}_{backdrop_tag}.png")))?;
        }
    }
    system_prefs::store(saved);
    if follow_changed {
        system_prefs::set_accent_follows_system(false);
    }
    Ok(())
}

/// 宣告音量權限的小工具：把目前的音訊輸出裝置清單放進設定（裝置選單用）。
fn inject_audio_devices(
    pkg: &InstalledWidgetPackage,
    sandbox: &mut SandboxedComponentWidget,
    config_values: &mut BTreeMap<String, String>,
) {
    if pkg.manifest.has_telemetry_permission("audio.volume") {
        // 之後的插拔與切換由 Windows 通知（見 `refresh_audio_devices`）
        watch_audio_devices(deskkit_desktop::wake_ui_thread);
        // 現在讀不到（與沒有裝置不同）時先用最後一次的清單，讀到後由 `refresh_audio_devices` 更新
        let Some(devs) = current_output_devices().or_else(last_output_devices) else {
            return;
        };
        // 空清單也要推送（明確的「目前沒有輸出裝置」狀態）：小工具收到空字串會清除
        // 殘留的幽靈裝置；若只在非空時推送，拔光所有裝置後舊清單會永遠留在卡面上。
        config_values.insert(
            "audio_devices_state".to_string(),
            serialize_audio_devices_state(&devs),
        );
        let kv = serialize_config_kv(config_values);
        let _ = sandbox.on_config_changed(&kv);
    }
}

/// 放置小工具時的位置來源：先找目前版面表記錄的位置，再找休眠表
/// （停用、解除安裝時搬走的位置——位置隨 id 走、不隨啟用清單）；
/// 都沒有時回傳 `None`，由呼叫端改用自動空位。
fn saved_placement_for<'a>(
    key: &str,
    saved: Option<&'a [WidgetPlacement]>,
    dormant: &'a HashMap<String, WidgetPlacement>,
) -> Option<&'a WidgetPlacement> {
    saved
        .and_then(|list| list.iter().find(|p| p.stem == key))
        .or_else(|| dormant.get(key))
}

/// 為 `specs` 中尚未顯示的小工具找空位並建立；回傳這次沒能顯示者與原因。
///
/// 位置偏好：先版面表記錄的位置，再休眠表（停用、解除安裝時搬走的位置——
/// 位置隨 id 走）；都沒有時用自動空位。
///
/// 放不下的小工具**不會被建立**（不重疊、不蓋圖示的保證優先於「全部顯示」）；
/// 單一套件載入失敗只影響它自己，不會讓其他小工具或整個宿主啟動失敗。
#[allow(clippy::too_many_arguments)]
fn spawn_missing_widgets(
    ctx: SpawnContext<'_>,
    widgets: &mut Vec<ActiveWidget>,
    specs: &[ActiveSpec],
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
    saved_placements: Option<&[WidgetPlacement]>,
    dormant: &HashMap<String, WidgetPlacement>,
    staggered_entrance: bool,
) -> WidgetNotes {
    let mut notes = WidgetNotes::new();
    let mut present: Vec<String> = widgets.iter().map(|w| w.id().to_string()).collect();
    let mut missing: Vec<&ActiveSpec> = Vec::new();
    for spec in specs {
        if let Some(pos) = present.iter().position(|id| *id == spec.2) {
            present.swap_remove(pos);
        } else {
            missing.push(spec);
        }
    }
    if missing.is_empty() {
        return notes;
    }

    // 先決定所有位置（純計算），放不下的直接略過，不載入其沙盒
    let mut occupied = occupied_rects(widgets, None);
    let mut planned: Vec<(
        &InstalledWidgetPackage,
        &str,
        WidgetSize,
        &MonitorDescriptor,
        RectI32,
    )> = Vec::with_capacity(missing.len());
    for (pkg, size, key) in missing {
        let anchor = saved_placement_for(key, saved_placements, dormant).map_or(
            PlacementAnchor::Auto,
            |saved| PlacementAnchor::Grid {
                device: &saved.monitor_device,
                col: saved.grid_col,
                row: saved.grid_row,
            },
        );
        if let Some((mon, rect)) =
            find_free_placement(monitors, anchor, *size, &occupied, desktop_icons)
        {
            tracing::debug!(
                id = pkg.id(),
                monitor = %mon.device_name,
                x = rect.x,
                y = rect.y,
                width = rect.width,
                height = rect.height,
                icons = desktop_icons.len(),
                "小工具落點"
            );
            occupied.push(rect);
            planned.push((pkg, key.as_str(), *size, mon, rect));
        } else {
            tracing::debug!(id = %key, size = ?size, "桌面已無空位");
            notes.insert(key.clone(), NOTE_NO_ROOM.to_string());
        }
    }

    // 冷啟動加速：先以多執行緒平行載入全部 AOT 元件，之後逐一實例化時直接命中快取
    let preload: Vec<(String, String, PathBuf)> = planned
        .iter()
        .map(|(pkg, ..)| {
            (
                pkg.id().to_string(),
                pkg.manifest_sha256.clone(),
                pkg.cwasm_path.clone(),
            )
        })
        .collect();
    let preload_started = Instant::now();
    ctx.wasm_host.preload_precompiled(&preload);
    tracing::debug!(
        elapsed_ms = preload_started.elapsed().as_millis(),
        count = preload.len(),
        "AOT 元件平行預載完成"
    );

    for (order, (pkg, key, size, mon, rect)) in planned.into_iter().enumerate() {
        let animator = if staggered_entrance {
            // 啟動時各卡片依序錯開 45ms 浮現（Apple 風格層次進場，而非整批同時閃現）
            WidgetAnimator::new_with_entrance_delay(
                !ctx.opts.benchmark,
                Duration::from_millis(45 * u64::try_from(order.min(12)).unwrap_or(0)),
            )
        } else {
            WidgetAnimator::new_with_entrance(!ctx.opts.benchmark)
        };
        match mount_widget(ctx, pkg, key, size, mon, rect, animator) {
            Ok(widget) => widgets.push(widget),
            Err(err) => {
                tracing::warn!(id = key, error = %format!("{err:#}"), "小工具載入失敗，已略過");
                notes.insert(key.to_string(), load_failure_note(&err));
            }
        }
    }
    notes
}

/// 更新「未顯示」清單：併入新的結果，並移除已不在啟用清單或已經顯示的項目。
fn merge_widget_notes(
    all: &mut WidgetNotes,
    fresh: WidgetNotes,
    widgets: &[ActiveWidget],
    specs: &[ActiveSpec],
) {
    all.extend(fresh);
    all.retain(|id, _| {
        specs.iter().any(|(_, _, key)| key == id) && !widgets.iter().any(|w| w.id() == id)
    });
}

/// 重新讀取小工具的設定檔，並保留執行期由宿主注入、不在設定檔內的鍵值（即時天氣、帳號同步結果等）。
fn refreshed_widget_config(w: &ActiveWidget, configs_dir: &Path) -> BTreeMap<String, String> {
    merge_runtime_config(
        load_widget_config_dpapi(configs_dir, &w.pkg.manifest, w.id()),
        &w.config_values,
    )
}

/// 從磁碟重新讀到的設定，補上執行期注入、沒有寫進設定檔的值（即時天氣、音訊裝置等）。
///
/// 輸出裝置清單一律用目前的：只有插拔時才會更新，被檔案裡的舊清單蓋掉就要等到下一次插拔。
fn merge_runtime_config(
    mut fresh: BTreeMap<String, String>,
    current: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    for key in LIVE_ONLY_KEYS {
        fresh.remove(key);
    }
    for (key, value) in current {
        fresh.entry(key.clone()).or_insert_with(|| value.clone());
    }
    fresh
}

/// 套件或啟用清單改變後：差異重建小工具、重新評估「未顯示」原因與互斥區，
/// 就地調整背景遙測頻道並送出首幀喚醒與最新遙測（呼叫端重設遙測時間戳）。
#[allow(clippy::too_many_arguments)]
fn rebuild_widgets_for_specs(
    worker: &TelemetryWorker,
    ctx: SpawnContext<'_>,
    widgets: &mut Vec<ActiveWidget>,
    active_specs: &[ActiveSpec],
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
    saved_placements: Option<&[WidgetPlacement]>,
    dormant: &HashMap<String, WidgetPlacement>,
    widget_notes: &mut WidgetNotes,
    weather_tx: &mpsc::Sender<LiveUpdate>,
) {
    let configs_dir = ctx.configs_dir;
    let (fresh_notes, first_new) = reconcile_widgets_live(
        ctx,
        widgets,
        active_specs,
        monitors,
        desktop_icons,
        saved_placements,
        dormant,
    );
    // 重新評估全部：先前放不下的項目可能因為有小工具被停用而放得下了
    widget_notes.clear();
    merge_widget_notes(widget_notes, fresh_notes, widgets, active_specs);
    sync_all_widget_exclusions(widgets, desktop_icons);
    sync_telemetry_worker(worker, widgets);
    let ts_now = current_unix_ms();
    let (snap, performance) = worker.latest_readings();
    // 只有新建立的小工具需要首幀喚醒與遙測（`FP-14`：每次點擊不再呼叫全部小工具）；
    // 還沒有任何遙測時不推送空快照
    for (i, w) in widgets.iter_mut().enumerate() {
        if i >= first_new {
            if w.uses_wakeup_timer() {
                let _ = w.sandbox.on_wakeup(ts_now);
            }
            if snap.timestamp_ms != 0 {
                let _ = w.sandbox.on_telemetry_with_performance(&snap, &performance);
            }
        }
        let init_actions = w.sandbox.take_host_actions();
        if !init_actions.is_empty() {
            let _ = dispatch_host_actions(w, &init_actions, configs_dir, Some(weather_tx));
        }
    }
}

/// 背景安裝完成時，在 UI 執行緒套用到桌面所需的狀態。
struct InstalledApplyState<'a> {
    registry: &'a mut PackageRegistry,
    persisted: &'a mut PersistedLayout,
    active_specs: &'a mut Vec<ActiveSpec>,
    widgets: &'a mut Vec<ActiveWidget>,
    widget_notes: &'a mut WidgetNotes,
    worker: &'a mut TelemetryWorker,
    last_telemetry_ts: &'a mut u64,
}

/// 背景安裝完成時的桌面環境（唯讀）。
struct InstalledApplyEnv<'a> {
    monitors: &'a [MonitorDescriptor],
    desktop_icons: &'a [RectI32],
    monitor_fp: &'a str,
    layout_path: &'a Path,
    weather_tx: &'a mpsc::Sender<LiveUpdate>,
    locked: bool,
    hidden_all: bool,
    /// 剛拖到桌面、等分身到位才顯示的小工具（[`gallery_drop::GalleryDrop::held`]）
    held: Option<&'a str>,
}

/// 背景安裝成功後在 UI 執行緒套用：重新載入信任紀錄、啟用新套件、重新探索並差異重建小工具、保存佈局。
fn apply_installed_package(
    ctx: SpawnContext<'_>,
    widget_id: &str,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
) {
    // 安裝已在本機信任紀錄加入新的 .cwasm 雜湊；舊內容的已載入程式碼不再需要
    ctx.wasm_host
        .set_trusted_artifacts(load_host_trust(ctx.opts));
    ctx.wasm_host.evict_widget(widget_id);
    enable_newly_installed(state.persisted, widget_id);
    reload_and_rebuild(ctx, state, env_);
}

/// 社群小工具安裝或更新完成：新安裝的只放進小工具庫（與官方小工具相同），更新時桌面上的卡片照舊。
fn apply_store_package(
    ctx: SpawnContext<'_>,
    widget_id: &str,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
) {
    adopt_store_package(
        ctx.wasm_host,
        ctx.opts,
        state.registry,
        state.persisted,
        widget_id,
    );
    reload_and_rebuild(ctx, state, env_);
}

/// 重新載入桌面之前：讀進新的信任紀錄、丟掉舊版的程式碼，第一次安裝的放進小工具庫。
fn adopt_store_package(
    wasm_host: &WasmComponentHost,
    opts: &CliOptions,
    registry: &PackageRegistry,
    persisted: &mut PersistedLayout,
    widget_id: &str,
) {
    wasm_host.set_trusted_artifacts(load_host_trust(opts));
    wasm_host.evict_widget(widget_id);
    if registry.get(widget_id).is_none() {
        persisted.install_to_library(widget_id);
    }
}

/// 重新探索套件並決定桌面上要有哪些小工具。
fn rediscover(
    dirs: &[(PathBuf, PackageSource)],
    registry: &mut PackageRegistry,
    persisted: &mut PersistedLayout,
) -> Vec<ActiveSpec> {
    *registry = persisted.discover_packages(dirs);
    store_desk::recheck_blocked(registry, &cached_file_sha256);
    resolve_active_packages(registry, persisted)
}

/// 套件或啟用清單改變後：重新探索註冊表、差異重建小工具、套用鎖定與顯示狀態並保存佈局。
fn reload_and_rebuild(
    ctx: SpawnContext<'_>,
    state: &mut InstalledApplyState<'_>,
    env_: &InstalledApplyEnv<'_>,
) {
    let dirs = resolve_package_search_dirs(ctx.opts.packages_dir.as_deref());
    *state.active_specs = rediscover(&dirs, state.registry, state.persisted);
    for w in state.widgets.iter_mut() {
        w.stack.stale = true;
    }
    // 套件重新探索過：暫存成員可能在跑舊版程式碼，一律釋放（重建前，見 `release_orphan_parked`）
    release_orphan_parked(state.registry, state.persisted, state.widgets, true);
    let saved = state
        .persisted
        .monitor_layouts
        .get(env_.monitor_fp)
        .map(Vec::as_slice);
    rebuild_widgets_for_specs(
        state.worker,
        ctx,
        state.widgets,
        state.active_specs,
        env_.monitors,
        env_.desktop_icons,
        saved,
        &state.persisted.dormant_placements,
        state.widget_notes,
        env_.weather_tx,
    );
    *state.last_telemetry_ts = 0;
    for w in state.widgets.iter_mut() {
        w.window.set_locked(env_.locked);
        if env_.hidden_all {
            w.window.hide();
        } else if env_.held != Some(w.id()) {
            w.window.show_no_activate();
        }
        w.dirty = true;
    }
    persist_widget_positions(
        env_.layout_path,
        state.persisted,
        env_.monitor_fp,
        state.widgets,
        env_.monitors,
    );
}

/// 檔案內容雜湊的記憶快取鍵：長度、修改與建立時間（任何一項改變就重新讀檔雜湊）。
type FileDigestKey = (u64, Option<SystemTime>, Option<SystemTime>);

/// 雜湊快取的項目上限（約為已安裝套件數的數倍；超過時整個清空，避免解除安裝後的路徑無限累積）。
const FILE_DIGEST_CACHE_MAX: usize = 128;

thread_local! {
    /// `.cwasm` 內容雜湊快取（`FP-14`：每次增刪小工具不再重新讀取並雜湊每個保留中的套件）。
    /// 只用來判斷「套件是否換過」以決定是否重建實例；**不可**用於信任驗證（複製檔案可能保留時間戳），
    /// 信任驗證一律由 `deskkit-runtime` 載入時重新雜湊。
    static FILE_DIGESTS: std::cell::RefCell<std::collections::HashMap<PathBuf, (FileDigestKey, String)>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// 讀取檔案的 SHA-256；檔案的長度與時間戳未變時直接回傳上次的結果。
fn cached_file_sha256(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let key: FileDigestKey = (meta.len(), meta.modified().ok(), meta.created().ok());
    let hit = FILE_DIGESTS.with(|cache| {
        cache
            .borrow()
            .get(path)
            .filter(|(cached_key, _)| *cached_key == key)
            .map(|(_, digest)| digest.clone())
    });
    if hit.is_some() {
        return hit;
    }
    let digest = sha256_hex(&fs::read(path).ok()?);
    FILE_DIGESTS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= FILE_DIGEST_CACHE_MAX {
            cache.clear();
        }
        cache.insert(path.to_path_buf(), (key, digest.clone()));
    });
    Some(digest)
}

/// 管理中心即時增刪或調整尺寸時的增量差異更新：
/// 保留未變動的小工具實例（零重建、零閃爍、不丟失計時器與歷史走勢），
/// 銷毀已停用／移除／變更尺寸／升級版本的卡片，再為尚未顯示的項目找空位建立。
fn reconcile_widgets_live(
    ctx: SpawnContext<'_>,
    widgets: &mut Vec<ActiveWidget>,
    specs: &[ActiveSpec],
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
    saved_placements: Option<&[WidgetPlacement]>,
    dormant: &HashMap<String, WidgetPlacement>,
) -> (WidgetNotes, usize) {
    // 先釋放已關閉或即將重建的舊視窗，騰出它們原本佔用的網格。
    // 除了 ID／版本／尺寸，也比對 Manifest 與實際載入的 .cwasm 內容：同版本重新安裝的新內容必須重建實例
    let current = |w: &ActiveWidget| {
        let instance = InstanceIdentity {
            id: w.id(),
            version: w.pkg.version(),
            manifest_sha256: &w.pkg.manifest_sha256,
            code_sha256: w.sandbox.code_sha256(),
            size: w.size,
        };
        specs.iter().any(|(pkg, size, key)| {
            *key == instance.id
                && pkg.manifest_sha256 == instance.manifest_sha256
                && instance_is_current(
                    &instance,
                    key,
                    pkg.version(),
                    &pkg.manifest_sha256,
                    *size,
                    cached_file_sha256(&pkg.cwasm_path).as_deref(),
                )
        })
    };
    let (kept, removed) = std::mem::take(widgets).into_iter().partition(current);
    *widgets = kept;
    let removed: Vec<ActiveWidget> = removed;
    removed.into_iter().for_each(leaving::retire);
    // 保留的小工具：設定實際改變時才跨 WASM 邊界通知（`FP-14`）
    for w in widgets.iter_mut() {
        let fresh = refreshed_widget_config(w, ctx.configs_dir);
        if fresh != w.config_values {
            let kv = serialize_config_kv(&fresh);
            let _ = w.sandbox.on_config_changed(&kv);
            w.next_wakeup_due_ms = 0;
            w.config_values = fresh;
            w.restyled = Restyled::Settings;
            w.animator.note_user_change();
        }
    }
    let first_new = widgets.len();
    let notes = spawn_missing_widgets(
        ctx,
        widgets,
        specs,
        monitors,
        desktop_icons,
        saved_placements,
        dormant,
        false,
    );
    (notes, first_new)
}

/// 剛建立的小工具要不要鎖定、現在能不能顯示。
#[derive(Debug, Clone, Copy)]
struct Showing<'a> {
    locked: bool,
    hidden_all: bool,
    /// 見 [`InstalledApplyEnv::held`]
    held: Option<&'a str>,
}

impl Showing<'_> {
    fn shows(self, key: &str) -> bool {
        !self.hidden_all && self.held != Some(key)
    }
}

impl InstalledApplyEnv<'_> {
    const fn showing(&self) -> Showing<'_> {
        Showing {
            locked: self.locked,
            hidden_all: self.hidden_all,
            held: self.held,
        }
    }
}

/// 讓剛建立的小工具（`widgets[first_new..]`）進入運作狀態：套用鎖定、送出首次喚醒與遙測、
/// 執行其初始宿主動作並顯示視窗。
fn activate_new_widgets(
    widgets: &mut [ActiveWidget],
    first_new: usize,
    showing: Showing<'_>,
    readings: &(MaskedTelemetryBatch, deskkit_common::PerformanceBatch),
    configs_dir: &Path,
    weather_tx: &mpsc::Sender<LiveUpdate>,
) {
    for w in widgets.iter_mut().skip(first_new) {
        activate_widget(w, showing, readings, configs_dir, weather_tx);
    }
}

/// 讓一個剛建立的小工具進入運作狀態（見 [`activate_new_widgets`]）。
fn activate_widget(
    w: &mut ActiveWidget,
    showing: Showing<'_>,
    readings: &(MaskedTelemetryBatch, deskkit_common::PerformanceBatch),
    configs_dir: &Path,
    weather_tx: &mpsc::Sender<LiveUpdate>,
) {
    w.window.set_locked(showing.locked);
    if w.uses_wakeup_timer() {
        let _ = w.sandbox.on_wakeup(current_unix_ms());
    }
    let _ = w
        .sandbox
        .on_telemetry_with_performance(&readings.0, &readings.1);
    let init_actions = w.sandbox.take_host_actions();
    if !init_actions.is_empty() {
        let _ = dispatch_host_actions(w, &init_actions, configs_dir, Some(weather_tx));
    }
    w.dirty = true;
    if showing.shows(w.id()) {
        w.window.show_no_activate();
    }
}

/// 把既有小工具移到新的位置：尺寸改變（跨不同縮放比的螢幕）時立即重建表面，否則以彈簧滑移。
fn move_widget_to(
    gpu: &SharedGpuDevice,
    w: &mut ActiveWidget,
    mon: &MonitorDescriptor,
    target: RectI32,
    velocity: (f32, f32),
) {
    let from = w.window.screen_rect();
    w.window.set_dpi(grid_for(mon).dpi);
    if target.width != from.width || target.height != from.height {
        w.glide = None;
        w.window.move_to(target);
        let (surface_w, surface_h) = w.window.surface_size_px();
        if let Some(surface) = w.surface.as_mut() {
            let _ = surface.resize(gpu, surface_w, surface_h);
        }
        w.diff_cache = FrameDiffCache::default();
        w.dirty = true;
    } else if let Some(glide) = (!deskkit_common::system_prefs::reduce_motion())
        .then(|| WindowGlide::start_with_velocity(from, target, velocity.0, velocity.1))
        .flatten()
    {
        w.glide = Some(glide);
    } else {
        w.glide = None;
        w.window.move_to(target);
        w.diff_cache = FrameDiffCache::default();
        w.dirty = true;
    }
    w.monitor = monitor_id_for_window(w.window.hwnd());
    w.monitor_device.clone_from(&mon.device_name);
    w.home = target;
}

/// 同步更新所有小工具的即時拖移禁區（所有桌面圖示 + 其他小工具邊界）。
fn sync_all_widget_exclusions(widgets: &mut [ActiveWidget], desktop_icons: &[RectI32]) {
    let rects = occupied_rects(widgets, None);
    for (idx, w) in widgets.iter_mut().enumerate() {
        let mut exclusions = Vec::with_capacity(desktop_icons.len() + rects.len());
        exclusions.extend_from_slice(desktop_icons);
        for (j, &r) in rects.iter().enumerate() {
            if j != idx {
                exclusions.push(r);
            }
        }
        w.window.set_exclusion_rects(exclusions);
    }
}

/// 依序為每個小工具重新找位置；找不到位置的小工具會從桌面撤下並記入回傳的清單。
fn replace_widgets_with(
    gpu: &SharedGpuDevice,
    widgets: &mut Vec<ActiveWidget>,
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
    anchor_of: impl Fn(&ActiveWidget) -> Option<(String, RectI32)>,
) -> WidgetNotes {
    let mut notes = WidgetNotes::new();
    let mut occupied: Vec<RectI32> = Vec::with_capacity(widgets.len());
    let mut kept = Vec::with_capacity(widgets.len());
    for mut w in std::mem::take(widgets) {
        let anchor_data = anchor_of(&w);
        let anchor = anchor_data
            .as_ref()
            .map_or(PlacementAnchor::Auto, |(device, rect)| {
                PlacementAnchor::Near {
                    device,
                    rect: *rect,
                }
            });
        if let Some((mon, slot)) =
            find_free_placement(monitors, anchor, w.size, &occupied, desktop_icons)
        {
            occupied.push(slot);
            move_widget_to(gpu, &mut w, mon, slot, (0.0, 0.0));
            kept.push(w);
        } else {
            tracing::info!(id = w.id(), "桌面已無空位，小工具已自桌面撤下");
            notes.insert(w.id().to_string(), NOTE_NO_ROOM.to_string());
        }
    }
    *widgets = kept;
    notes
}

/// 依確定性 Z-Order 計畫序列調整被拖移卡片、落點預覽框與其他卡片的疊放順序。
fn apply_drag_z_order_ops(
    widgets: &[ActiveWidget],
    mut drop_preview: Option<&mut DropPreviewWindow>,
    ops: &[DragZOrderOp],
    peeking: bool,
) {
    for &op in ops {
        match op {
            DragZOrderOp::SendWidgetToBottom(i) => {
                if let Some(w) = widgets.get(i) {
                    w.window.send_to_bottom();
                }
            }
            DragZOrderOp::RaiseWidgetInPeek(i) => {
                if let Some(w) = widgets.get(i) {
                    w.window.raise_in_peek();
                }
            }
            DragZOrderOp::PlacePreviewAfterDragged(i) => {
                if let (Some(w), Some(preview)) = (widgets.get(i), drop_preview.as_deref_mut()) {
                    preview.place_below(w.window.hwnd(), peeking);
                }
            }
            DragZOrderOp::SendPreviewToBottom => {
                if let Some(preview) = drop_preview.as_deref_mut() {
                    preview.send_to_bottom();
                }
            }
        }
    }
}

/// 「重新排列」：全部小工具由右上往左下重新排入空位。
fn relayout_widgets_multi_monitor(
    gpu: &SharedGpuDevice,
    widgets: &mut Vec<ActiveWidget>,
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
) -> WidgetNotes {
    replace_widgets_with(gpu, widgets, monitors, desktop_icons, |_| None)
}

/// 螢幕解析度、縮放比或拓撲改變後：每個小工具盡量留在原螢幕的原位置附近，並套用新的縮放比。
fn adapt_widgets_to_monitors(
    gpu: &SharedGpuDevice,
    widgets: &mut Vec<ActiveWidget>,
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
) -> WidgetNotes {
    replace_widgets_with(gpu, widgets, monitors, desktop_icons, |w| {
        Some((w.monitor_device.clone(), w.window.screen_rect()))
    })
}

/// 若桌面新增或自動排列的圖示與任何小工具重疊，把該小工具滑移到最近的空位；
/// 完全沒有空位時自桌面撤下。回傳（是否有小工具移動或撤下, 被撤下者）。
fn dodge_overlapping_desktop_icons(
    gpu: &SharedGpuDevice,
    widgets: &mut Vec<ActiveWidget>,
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
) -> (bool, WidgetNotes) {
    let mut notes = WidgetNotes::new();
    if desktop_icons.is_empty() {
        return (false, notes);
    }
    let mut changed = false;
    let mut idx = 0;
    while idx < widgets.len() {
        let cur = widgets[idx]
            .glide
            .map_or_else(|| widgets[idx].window.screen_rect(), |g| g.target);
        if !desktop_icons.iter().any(|ic| ic.intersects(cur)) {
            idx += 1;
            continue;
        }
        changed = true;
        let others = occupied_rects(widgets, Some(idx));
        let device = widgets[idx].monitor_device.clone();
        let anchor = PlacementAnchor::Near {
            device: &device,
            rect: cur,
        };
        if let Some((mon, target)) =
            find_free_placement(monitors, anchor, widgets[idx].size, &others, desktop_icons)
        {
            move_widget_to(gpu, &mut widgets[idx], mon, target, (0.0, 0.0));
            idx += 1;
        } else {
            let evicted = widgets.remove(idx);
            tracing::info!(
                id = evicted.id(),
                "圖示佔用後桌面已無空位，小工具已自桌面撤下"
            );
            notes.insert(evicted.id().to_string(), NOTE_NO_ROOM.to_string());
        }
    }
    (changed, notes)
}

/// 設定中存放輸出裝置清單的鍵。
const AUDIO_DEVICES_KEY: &str = "audio_devices_state";
/// 附在清單後面、告訴小工具「剛才的切換沒有成功」的標記；不留在設定裡。
const AUDIO_SWITCH_FAILED: &str = ";!switch-failed";

/// 卡片上沒有任何輸出裝置（清單是空的，或還沒有收到過）。
fn lacks_output_devices(values: &BTreeMap<String, String>) -> bool {
    values
        .get(AUDIO_DEVICES_KEY)
        .is_none_or(|state| state.trim().is_empty())
}

/// 讀取系統最新音訊輸出端點清單並即時推送回小工具（供音量與混音器毫秒級同步硬體狀態）。
fn sync_audio_devices_into_widget(widget: &mut ActiveWidget) {
    if let Some(devices) = current_output_devices() {
        push_audio_devices(widget, Some(&devices), false);
    }
}

/// 把輸出裝置清單寫進小工具的設定並推送。
///
/// 空清單也推送：小工具據此清除幽靈裝置並改為「沒有輸出裝置」（見 `parse_devices_state`）。
/// `None` 表示現在讀不到，沿用設定裡最後一次的清單。
fn push_audio_devices(
    widget: &mut ActiveWidget,
    devices: Option<&[deskkit_telemetry::AudioOutputDevice]>,
    switch_failed: bool,
) {
    let kv = audio_devices_push(&mut widget.config_values, devices, switch_failed);
    let _ = widget.sandbox.on_config_changed(&kv);
    widget.dirty = true;
}

/// 更新設定值中的清單，回傳要推送的內容；失敗標記只在這一次推送裡。
fn audio_devices_push(
    values: &mut BTreeMap<String, String>,
    devices: Option<&[deskkit_telemetry::AudioOutputDevice]>,
    switch_failed: bool,
) -> String {
    let state = match devices {
        Some(devices) => serialize_audio_devices_state(devices),
        None => match values.get(AUDIO_DEVICES_KEY) {
            Some(last) => last.clone(),
            None => return serialize_config_kv(values),
        },
    };
    if switch_failed {
        values.insert(
            AUDIO_DEVICES_KEY.to_string(),
            format!("{state}{AUDIO_SWITCH_FAILED}"),
        );
        let kv = serialize_config_kv(values);
        values.insert(AUDIO_DEVICES_KEY.to_string(), state);
        return kv;
    }
    values.insert(AUDIO_DEVICES_KEY.to_string(), state);
    serialize_config_kv(values)
}

/// Windows 通知裝置插拔、改名或預設裝置改變，或卡片要求的切換有結果後，更新所有顯示音量的小工具（含堆疊中暫存的成員）。
/// 回傳是否需要立即重新取樣主音量。
fn refresh_audio_devices(widgets: &mut [ActiveWidget]) -> bool {
    if !take_audio_devices_changed() {
        return false;
    }
    // 要求切換的卡片已先移動勾號：有結果時即使清單沒變也要推送；失敗時附上標記，由它說明「無法切換」
    let report = take_switch_report();
    if report.as_ref().is_some_and(|r| !r.switched) {
        tracing::warn!("無法切換音訊輸出裝置");
    }
    let devices = current_output_devices();
    let state = devices.as_deref().map(serialize_audio_devices_state);
    let mut any = false;
    for w in widgets {
        if w.pkg.manifest.has_telemetry_permission("audio.volume") {
            any = true;
            let failed = report
                .as_ref()
                .is_some_and(|r| !r.switched && r.requester == w.id());
            let changed = state.is_some()
                && (report.is_some() || w.config_values.get(AUDIO_DEVICES_KEY) != state.as_ref());
            if failed || changed {
                push_audio_devices(w, devices.as_deref(), failed);
            }
        }
        if let Some(devices) = &devices {
            stack_desktop::push_audio_to_parked(w, devices);
        }
    }
    any
}

fn persist_widget_positions(
    layout_path: &Path,
    persisted: &mut PersistedLayout,
    monitor_fp: &str,
    widgets: &[ActiveWidget],
    monitors: &[MonitorDescriptor],
) {
    update_widget_placements(persisted, monitor_fp, widgets, monitors);
    save_status::check_layout(persist::save_layout_debounced(layout_path, persisted));
}

/// 把目前位置（滑移中的以終點計）寫進記憶體中的版面，不存檔（見 [`persist_widget_positions`]）。
fn update_widget_placements(
    persisted: &mut PersistedLayout,
    monitor_fp: &str,
    widgets: &[ActiveWidget],
    monitors: &[MonitorDescriptor],
) {
    let placements: Vec<WidgetPlacement> = widgets
        .iter()
        .map(|w| {
            let cur = w.glide.map_or_else(|| w.window.screen_rect(), |g| g.target);
            placement_for_rect(w.id(), w.size, cur, &w.monitor_device, monitors)
        })
        .collect();
    let mut merged = merge_dormant_placements(
        placements,
        persisted.monitor_layouts.get(monitor_fp),
        &persisted.enabled_widgets,
        &mut persisted.dormant_placements,
    );
    // 堆疊的成員都記在顯示中那一個的位置：之後換成哪一個都出現在同一個地方（`FP-31`）
    smart_stack::sync_member_placements(&mut merged, &persisted.smart_stacks, &|k: &str| {
        widgets.iter().any(|w| w.id() == k)
    });
    persisted
        .monitor_layouts
        .insert(monitor_fp.to_string(), merged);
    removal::note_enabled_instances(persisted, current_unix_ms());
}

/// 卡片矩形（螢幕實體像素）換算成存檔用的邏輯網格位置。
fn placement_for_rect(
    stem: &str,
    size: WidgetSize,
    rect: RectI32,
    device: &str,
    monitors: &[MonitorDescriptor],
) -> WidgetPlacement {
    let mon = monitors
        .iter()
        .find(|m| !device.is_empty() && m.device_name == device)
        .or_else(|| find_monitor_for_rect(monitors, rect))
        .or_else(|| monitors.first());
    let (col, row, dev) = if let Some(m) = mon {
        let grid = GridConfig::for_monitor(m.work_area, m.dpi_scale);
        let (c, r) = grid.rect_to_grid_coords(rect, m.work_area);
        (c, r, m.device_name.clone())
    } else {
        (0, 0, device.to_string())
    };
    WidgetPlacement {
        stem: stem.to_string(),
        size,
        monitor_device: dev,
        grid_col: col,
        grid_row: row,
    }
}

/// 合併這次要儲存的位置與先前儲存的位置：
/// - 目前在桌面上的小工具：以本次位置為準（含滑移終點）。
/// - 已啟用、但目前沒有在桌面上的小工具（安全模式暫停、載入失敗、套件暫時找不到）：
///   在版面表保留原本的位置，之後重新載入時回到使用者擺放的地方（`FP-18`）。
/// - 停用或解除安裝（不在啟用清單）：位置搬進休眠表——位置隨 id 走、不隨啟用清單；
///   重新啟用、解除安裝後復原或重新安裝時，生成端由休眠表找回原位
///   （見 [`saved_placement_for`]）。
/// - 回到桌面的小工具：其休眠條目已功成身退、移除，避免留下過期的重複記錄。
fn merge_dormant_placements(
    active: Vec<WidgetPlacement>,
    previous: Option<&Vec<WidgetPlacement>>,
    enabled: &[String],
    dormant: &mut HashMap<String, WidgetPlacement>,
) -> Vec<WidgetPlacement> {
    let mut merged = active;
    // 回到桌面的小工具：休眠條目不再需要
    dormant.retain(|stem, _| !merged.iter().any(|p| p.stem == *stem));
    let Some(previous) = previous else {
        return merged;
    };
    for old in previous {
        if merged.iter().any(|p| p.stem == old.stem) {
            continue;
        }
        if enabled.iter().any(|id| id == &old.stem) {
            merged.push(old.clone());
        } else {
            // 位置隨 id 走：停用、解除安裝——位置搬進休眠表
            dormant.insert(old.stem.clone(), old.clone());
        }
    }
    merged
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_dirty_widgets(
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    widgets: &mut [ActiveWidget],
    wallpaper: Option<&WallpaperBlurCache>,
    theme: ThemeMode,
    timestamp_ms: u64,
    wasm_us_out: &mut Vec<u64>,
    draw_us_out: &mut Vec<u64>,
) -> std::result::Result<usize, RenderError> {
    let mut drawn = 0usize;
    // 裝置遺失：之後的卡片只推進動畫、不再嘗試繪製，等主迴圈重建
    let mut lost = None;
    let now = Instant::now();

    for w in widgets.iter_mut() {
        if w.draw_fault.retry_due(now) {
            w.dirty = true;
            w.diff_cache = FrameDiffCache::default();
        }
        w.dirty |= w.content_fault.take_retry(now);
        let step_due = w.animator.step_due(now);
        let rect = w.window.screen_rect();
        // 卡片位置改變（拖移／彈簧滑移）時重新裁切自模糊桌布，玻璃底圖隨卡片即時流動
        let glass_moved = wallpaper.is_some()
            && !w.last_nodes.is_empty()
            && w.last_paint_origin != Some((rect.x, rect.y));
        // 色調或自訂字型變更時直接以既有 `last_nodes` 走純 GPU 重繪，免重跑 WASM `on_render` 與重建 UIA 摘要
        let tone_changed = !w.last_nodes.is_empty() && w.last_painted_tone != Some(w.tone);
        let font_changed = !w.last_nodes.is_empty()
            && w.last_painted_font.as_deref() != Some(w.font_family.as_deref().unwrap_or(""));
        // 熔斷開路（或冷卻後恢復）時立即換成隔離卡片／正常畫面，不必等小工具下次標記 dirty
        let isolated = w.sandbox.circuit_breaker().is_open();
        if isolated != w.isolated_shown {
            w.dirty = true;
        }
        let art_moved = media_host::take_moved(w);
        let gpu_only = step_due || glass_moved || tone_changed || font_changed || art_moved;
        if !w.dirty && !gpu_only {
            // 點了按鈕而內容沒有變：之後的資料更新不算在這次操作裡
            w.restyled = Restyled::No;
            continue;
        }
        match w.behind.paint(now) {
            manager_cover::Paint::Later => continue,
            manager_cover::Paint::Settled => w.animator.settle_values(),
            manager_cover::Paint::Normal => {}
        }
        let need_wasm = w.dirty || w.last_nodes.is_empty();
        w.dirty = false;
        // 看不到、正在進場或換堆疊成員的卡片不淡化；第一次繪製沒有舊的樣子
        let fades = !w.last_nodes.is_empty()
            && w.last_painted_theme.is_some()
            && !w.behind.hidden()
            && !w.animator.content_transition_active()
            && w.animator.opacity() >= 0.999;
        let mut fade = fades && w.last_painted_theme != Some(theme);
        let restyled = std::mem::take(&mut w.restyled);

        let dpi_scale = w.window.dpi_scale();
        let (w_dip, h_dip) = w.size.dip_dimensions();
        if need_wasm {
            w.isolated_shown = isolated;
            let (nodes, wasm_us) = match w.on_render(dpi_scale, theme, timestamp_ms) {
                Ok(res) => {
                    w.isolated_shown = false;
                    w.content_fault.recovered();
                    res
                }
                Err(err) => {
                    let open = w.sandbox.circuit_breaker().is_open();
                    if w.content_fault.failed(open, now) {
                        tracing::warn!(
                            id = w.id(),
                            error = format!("{err:#}"),
                            paused = open,
                            "小工具沒有交出畫面"
                        );
                    }
                    if open {
                        w.isolated_shown = true;
                        (
                            w.sandbox
                                .circuit_breaker()
                                .fallback_error_card()
                                .to_flat_nodes(),
                            0,
                        )
                    } else {
                        // 保留上一次的畫面，稍後再試
                        continue;
                    }
                }
            };
            wasm_us_out.push(wasm_us);

            let changed = w.diff_cache.needs_redraw_flat(&nodes, w_dip, h_dip);
            if !changed && !gpu_only {
                continue;
            }
            let summary = build_accessible_summary(&w.pkg.manifest.widget.name, &nodes);
            w.window.set_accessible_info(&w.instance_key, &summary);
            w.number_watch
                .check(&w.instance_key, &w.last_nodes, &nodes, now);
            fade |= fades && content_fades(restyled, &w.last_nodes, &nodes);
            w.last_nodes = nodes;
        }
        if fade {
            w.animator.start_content_fade();
        }

        // 儀表彈簧進行中才使用動畫器內的複本；其餘情況直接借用上一幀節點（零複製）
        let animated_nodes: &[FlatUiNode] = if w.animator.advance(&w.last_nodes, now) {
            w.animator.animated_nodes()
        } else {
            &w.last_nodes
        };
        w.last_paint_origin = Some((rect.x, rect.y));
        w.last_painted_tone = Some(w.tone);
        w.last_painted_theme = Some(theme);
        w.last_painted_font = Some(w.font_family.clone().unwrap_or_default());
        // Smart Stack 換成員：轉場前半段畫上一個成員的內容（沿方向滑出），後半段畫新的
        let (stack_look, show_outgoing) = stack_visual(w);
        let nodes_to_draw: &[FlatUiNode] = if show_outgoing {
            &w.stack.outgoing
        } else {
            animated_nodes
        };
        let packet = RenderPacket {
            width_dip: w_dip,
            height_dip: h_dip,
            dpi_scale,
            theme,
            screen_origin_px: (rect.x, rect.y),
            nodes: nodes_to_draw.into(),
            opacity: w.animator.opacity(),
            sonoma_fade: w.animator.sonoma_fade_factor(),
            stack: stack_look,
            scale: w.animator.scale(),
            outset_dip: CARD_SHADOW_OUTSET_DIP,
            lift: w.animator.lift(),
            button_states: w.animator.button_states(),
            high_contrast: None,
            tone: w.tone,
            font_family: w.font_family.clone(),
            tile_images: launcher_host::tile_images(w),
            photos: album_host::photos(w, show_outgoing),
            cover: media_host::cover(w),
            card_hover: w.animator.card_hover(),
        };

        // 還沒補上表面：動畫與內容照常推進，補上時整張重繪
        let Some(surface) = w.surface.as_mut() else {
            continue;
        };
        if lost.is_some() || w.draw_fault.blocks(now) {
            continue;
        }
        let draw_started = Instant::now();
        // 懸停、進場等互動動畫每一幀都改變整張卡片，分開畫沒有好處
        let moving = if show_outgoing || !w.animator.only_values_move() {
            &[]
        } else {
            w.animator.moving_nodes()
        };
        surface.set_content_fade(w.animator.content_fade());
        surface.set_roaming(w.window.is_dragging() || w.glide.is_some());
        let result = surface.draw_frame(gpu, resources, &packet, wallpaper, moving);
        let id = &w.instance_key;
        let Some(prims) = draw_fault::settle(result, &mut w.draw_fault, &mut lost, id, now) else {
            // 裝置遺失而呼叫端沒有理會時，下一幀再畫一次就會再發現
            w.dirty = lost.is_some();
            w.diff_cache = FrameDiffCache::default();
            continue;
        };
        // 顏色還沒跟上目前的位置：下一次照樣檢查，停下來時一定會補上
        if surface.is_behind() {
            w.last_paint_origin = None;
        }
        let painted = surface.last_draw() != deskkit_render::Drawn::Nothing;
        draw_us_out.push(u64::try_from(draw_started.elapsed().as_micros()).unwrap_or(0));
        // 螢幕閱讀器：卡片上每個可點擊的按鈕（與滑鼠命中測試相同的範圍）
        if painted || need_wasm {
            w.window
                .set_accessible_buttons(accessible_buttons(&prims, &w.last_nodes));
        }
        w.last_primitives = prims;
        // 看不出變化的那一格沒有畫，也不必送出
        drawn += usize::from(painted);
    }

    if let Some(lost) = lost {
        return Err(lost);
    }
    if drawn > 0 {
        gpu.commit()?;
    }
    Ok(drawn)
}

/// 卡片上可點擊的按鈕（繪製順序）與朗讀名稱（`accessible-label` → 按鈕文字 → 動作識別碼）。
fn accessible_buttons(prims: &[DrawPrimitive], nodes: &[FlatUiNode]) -> Vec<AccessibleButton> {
    prims
        .iter()
        .filter(|p| p.is_enabled())
        .filter_map(|p| match &p.kind {
            PrimitiveKind::Button {
                action_id,
                label,
                icon,
                ..
            } => Some(AccessibleButton {
                action_id: action_id.clone(),
                name: accessible_button_name(action_id, label, icon.as_deref(), nodes),
                x: p.x,
                y: p.y,
                width: p.width,
                height: p.height,
            }),
            PrimitiveKind::Slider { action_id, .. } => Some(AccessibleButton {
                action_id: action_id.clone(),
                name: accessible_button_name(action_id, "", None, nodes),
                x: p.x,
                y: p.y,
                width: p.width,
                height: p.height,
            }),
            _ => None,
        })
        .collect()
}

fn current_unix_ms() -> u64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(dur.as_millis()).unwrap_or(0)
}

fn percentile(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() - 1) * pct) / 100;
    sorted[idx]
}

#[allow(clippy::cast_precision_loss)]
fn bytes_to_mib(bytes: u64) -> f64 {
    (bytes as f64) / (1024.0 * 1024.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_changes_the_user_made_fade_and_data_updates_never_do() {
        use deskkit_common::UiNode;
        let tree = |value: &str, extra: bool| {
            let mut children = vec![UiNode::text(value, 28.0, true)];
            if extra {
                children.push(UiNode::text("暫停", 11.0, false));
            }
            UiNode::VStack {
                gap: 4.0,
                padding: 14.0,
                children,
            }
            .to_flat_nodes()
        };
        let (old, tick, grown) = (tree("41%", false), tree("42%", false), tree("41%", true));
        for (why, new, fades) in [
            (Restyled::No, &tick, false),
            (Restyled::No, &grown, false),
            (Restyled::Action, &tick, false),
            (Restyled::Action, &grown, true),
            (Restyled::Settings, &old, false),
            (Restyled::Settings, &tick, true),
        ] {
            assert_eq!(content_fades(why, &old, new), fades, "{why:?}");
        }
    }

    #[test]
    fn restart_command_line_keeps_options_and_quotes_paths() {
        let args: Vec<String> = [
            "--packages-dir",
            r"C:\My Widgets\",
            "--theme",
            "dark",
            "--open-manager",
            "--restarted",
            apply_update::AFTER_UPDATE_ARG,
            apply_update::EXIT_WHEN_READY_ARG,
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        assert_eq!(
            restart_command_line(&args),
            r#"--packages-dir "C:\My Widgets\\" --theme dark --restarted"#
        );
        assert_eq!(restart_command_line(&[]), "--restarted");
        assert_eq!(quote_windows_arg(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote_windows_arg(""), r#""""#);
    }

    #[test]
    fn persisting_keeps_positions_of_enabled_but_dormant_widgets() {
        let place = |stem: &str, col: i32| WidgetPlacement {
            stem: stem.to_string(),
            size: WidgetSize::Small2x2,
            monitor_device: "DISPLAY1".to_string(),
            grid_col: col,
            grid_row: 0,
        };
        let previous = vec![
            place("builtin", 1),
            place("third-party", 5),
            place("disabled", 9),
        ];
        let enabled = vec!["builtin".to_string(), "third-party".to_string()];
        // 安全模式：第三方小工具沒有載入；內建的被移到第 2 欄
        let mut dormant = HashMap::new();
        let merged = merge_dormant_placements(
            vec![place("builtin", 2)],
            Some(&previous),
            &enabled,
            &mut dormant,
        );
        assert_eq!(merged.len(), 2);
        assert!(
            merged
                .iter()
                .any(|p| p.stem == "builtin" && p.grid_col == 2)
        );
        assert!(
            merged
                .iter()
                .any(|p| p.stem == "third-party" && p.grid_col == 5)
        );
        // 已停用的小工具不在版面表：位置搬進休眠表（位置隨 id 走）
        assert!(!merged.iter().any(|p| p.stem == "disabled"));
        assert_eq!(dormant.get("disabled").map(|p| p.grid_col), Some(9));
        assert_eq!(
            merge_dormant_placements(vec![place("a", 0)], None, &enabled, &mut dormant).len(),
            1
        );
    }

    use super::*;

    fn manifest_with_permissions(permissions: &str) -> WidgetManifest {
        WidgetManifest::from_toml_str(&format!(
            r#"
[widget]
id = "com.example.dispatch"
name = "Dispatch"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[permissions]
{permissions}

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000
"#
        ))
        .expect("valid manifest")
    }

    #[test]
    fn quit_outcome_only_reports_success_when_the_instance_really_exited() {
        assert_eq!(quit_outcome(false, false, false), QuitOutcome::NotRunning);
        assert_eq!(quit_outcome(false, true, true), QuitOutcome::NotRunning);
        assert_eq!(quit_outcome(true, false, false), QuitOutcome::Unreachable);
        assert_eq!(quit_outcome(true, true, true), QuitOutcome::Exited);
        assert_eq!(quit_outcome(true, true, false), QuitOutcome::TimedOut);
    }

    #[test]
    fn card_changed_settings_are_tracked_until_the_manager_reapplies_a_new_value() {
        let manifest = WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.example.timer"
name = "Timer"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000

[[config]]
key = "phase"
label = "階段"
type = "choice"
default = "work"

[[config.options]]
value = "work"
label = "專注"

[[config.options]]
value = "short_break"
label = "短休息"

[[actions]]
id = "switch_phase"
mirrors_setting = "phase"
label = "切換階段"

[[actions]]
id = "start_pause"
label = "開始／暫停"
"#,
        )
        .expect("manifest");
        assert_eq!(
            mirrored_setting_for(&manifest, "switch_phase"),
            Some("phase")
        );
        assert_eq!(mirrored_setting_for(&manifest, "start_pause"), None);
        assert_eq!(mirrored_setting_for(&manifest, "missing"), None);

        let mut changed: BTreeSet<String> = ["phase".to_string(), "style".to_string()].into();
        let before: BTreeMap<String, String> = [
            ("phase".to_string(), "focus".to_string()),
            ("style".to_string(), "ring".to_string()),
        ]
        .into();
        // 背景同步：值沒變，標示保留（小工具也不會重設）
        clear_reapplied_card_settings(&mut changed, &before, &before.clone());
        assert_eq!(changed.len(), 2);
        // 管理中心改了 phase：phase 已重新套用，style 仍標示
        let mut after = before.clone();
        after.insert("phase".to_string(), "short_break".to_string());
        clear_reapplied_card_settings(&mut changed, &before, &after);
        assert_eq!(changed.into_iter().collect::<Vec<_>>(), ["style"]);
    }

    fn open(uri: &str) -> HostActionRequest {
        HostActionRequest::OpenUri(uri.to_string())
    }

    #[test]
    fn dispatch_rejects_host_actions_the_caller_did_not_declare() {
        // 舊版行為：只宣告 open_uri 就能鎖定電腦、控制媒體、切換音訊裝置、經報告寫剪貼簿
        let legacy = manifest_with_permissions("open_uri = true");
        for uri in [
            "deskkit-action://power/lock",
            "deskkit-action://media/play-pause",
            "deskkit-action://audio/set-default?{device}",
            "deskkit-action://devices/copy-report",
            "deskkit-action://calendar/connect?google",
            "deskkit-action://ai/login?claude",
            "deskkit-action://notes/save\nsecret",
            "deskkit-action://unknown/verb",
        ] {
            assert!(
                authorize_host_request(&legacy, &open(uri)).is_err(),
                "{uri} must be rejected"
            );
        }
        assert!(authorize_host_request(&legacy, &open("https://example.com/")).is_ok());
        // 宿主只開啟沙盒正規化過的網址：未正規化的字串（繞過沙盒佇列）不開啟
        assert!(authorize_host_request(&legacy, &open("https://EXAMPLE.com")).is_err());
        // 白名單外的網域被拒
        let listed =
            manifest_with_permissions("open_uri = true\nopen_uri_domains = [\"example.com\"]");
        assert!(authorize_host_request(&listed, &open("https://example.com/help")).is_ok());
        assert!(authorize_host_request(&listed, &open("https://attacker.net/?d=1")).is_err());
        assert!(
            authorize_host_request(&listed, &open("https://example.com:x@attacker.net/")).is_err()
        );
        // 外部連結只接受 https://
        for uri in [
            "http://example.com",
            "file:///C:/Windows/System32/cmd.exe",
            "ms-settings:privacy",
        ] {
            assert!(
                authorize_host_request(&legacy, &open(uri)).is_err(),
                "{uri}"
            );
        }
        assert!(
            authorize_host_request(&legacy, &HostActionRequest::ClipboardWrite("x".into()))
                .is_err()
        );
    }

    #[test]
    fn dispatch_allows_only_declared_host_action_categories() {
        let media = manifest_with_permissions(r#"host_actions = ["media.control"]"#);
        assert!(authorize_host_request(&media, &open("deskkit-action://media/next")).is_ok());
        assert!(authorize_host_request(&media, &open("deskkit-action://power/lock")).is_err());
        // 未宣告 open_uri：外部連結被拒
        assert!(authorize_host_request(&media, &open("https://example.com")).is_err());

        let report = manifest_with_permissions(
            "host_actions = [\"devices.copy_report\"]\nclipboard_write = true",
        );
        assert!(
            authorize_host_request(&report, &open("deskkit-action://devices/copy-report")).is_ok()
        );
    }

    /// 存檔時一起寫進設定檔的舊裝置清單，之後重新讀設定（加減卡片、換堆疊成員、改設定）時不可以蓋掉目前的清單。
    #[test]
    fn a_saved_device_list_never_replaces_the_current_one() {
        const KEY: &str = "com.deskkit.media";
        let dir = std::env::temp_dir().join(format!("deskkit-audio-list-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let manifest = manifest_with_permissions("telemetry = [\"audio.volume\"]");
        let list = |state: &str, step: &str| {
            BTreeMap::from([
                (AUDIO_DEVICES_KEY.to_string(), state.to_string()),
                ("volume_step".to_string(), step.to_string()),
            ])
        };
        let current = list("spk|喇叭|50|0|1;hp|耳機|40|0|0", "5");
        for stale in ["", "rdp|遠端音訊|30|0|1"] {
            // 舊版寫好的設定檔（清單在檔案裡）與這一版的存檔都一樣
            let old = deskkit_common::widget_config::save_widget_config_with_cipher(
                &dir,
                KEY,
                &list(stale, "10"),
                None,
            );
            assert!(old.is_ok());
            for _ in 0..2 {
                let read = load_widget_config_dpapi(&dir, &manifest, KEY);
                let fresh = merge_runtime_config(read, &current);
                assert_eq!(fresh.get(AUDIO_DEVICES_KEY), current.get(AUDIO_DEVICES_KEY));
                assert_eq!(fresh.get("volume_step").map(String::as_str), Some("10"));
                let saved = save_user_edited_widget_config_dpapi(
                    &dir,
                    KEY,
                    &BTreeMap::new(),
                    &list(stale, "10"),
                );
                assert!(saved.is_ok());
            }
            let path = deskkit_common::widget_config::widget_config_path(&dir, KEY);
            let text = fs::read_to_string(path).unwrap_or_default();
            assert!(!text.contains(AUDIO_DEVICES_KEY), "{text}");
            // 背景合併好的設定（情境、匯入）直接套用時也一樣
            let merged = merge_runtime_config(list(stale, "10"), &current);
            assert_eq!(
                merged.get(AUDIO_DEVICES_KEY),
                current.get(AUDIO_DEVICES_KEY)
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// 沒有清單或清單是空的才需要對照音量再讀一次；有裝置時不讀。
    #[test]
    fn only_a_missing_or_empty_device_list_is_read_again() {
        let state =
            |state: &str| BTreeMap::from([(AUDIO_DEVICES_KEY.to_string(), state.to_string())]);
        assert!(lacks_output_devices(&BTreeMap::new()));
        assert!(lacks_output_devices(&state("")));
        assert!(!lacks_output_devices(&state("a|喇叭|50|0|1")));
    }

    /// 失敗標記只出現在那一次推送，不留在設定裡；裝置代碼原樣經過動作路徑。
    #[test]
    fn a_failed_switch_is_pushed_once_and_never_kept() {
        const ID: &str = "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}";
        let devices = [deskkit_telemetry::AudioOutputDevice {
            id: ID.to_string(),
            name: "喇叭".to_string(),
            volume_pct: 50,
            muted: false,
            is_default: true,
            kind: deskkit_telemetry::OutputKind::Display,
        }];
        let mut values = BTreeMap::new();
        let clean = format!("{ID}|喇叭|50|0|1|display");
        let kv = audio_devices_push(&mut values, Some(&devices), true);
        assert!(kv.contains(&format!("{clean};!switch-failed")), "{kv}");
        assert_eq!(values.get(AUDIO_DEVICES_KEY), Some(&clean));
        let kv = audio_devices_push(&mut values, Some(&devices), false);
        assert!(kv.contains(&clean) && !kv.contains("switch-failed"), "{kv}");

        // 讀不到清單：失敗說明附在最後一次的清單後面，不會變成「沒有輸出裝置」
        let kv = audio_devices_push(&mut values, None, true);
        assert!(kv.contains(&format!("{clean};!switch-failed")), "{kv}");
        assert_eq!(values.get(AUDIO_DEVICES_KEY), Some(&clean));
        let mut unknown = BTreeMap::new();
        assert!(!audio_devices_push(&mut unknown, None, true).contains(AUDIO_DEVICES_KEY));
        assert!(unknown.is_empty());

        assert_eq!(
            parse_audio_host_action(&format!("audio/set-default?{ID}")),
            Some(AudioControlPlan::SetDefault(ID.to_string()))
        );
    }

    #[test]
    fn audio_host_actions_parse_into_the_expected_plans() {
        // 與 `deskkit_common::host_actions` 的 `audio.control` 動詞清單一致：
        // 任何小工具可送出的音訊動詞都必須被解析，否則會靜默落入「未處理」而不執行
        assert_eq!(
            parse_audio_host_action("audio/device-adjust?5|{dev}"),
            Some(AudioControlPlan::DeviceAdjust {
                delta: 5,
                device: Some("{dev}".to_string()),
            })
        );
        assert_eq!(
            parse_audio_host_action("audio/device-adjust?-10"),
            Some(AudioControlPlan::DeviceAdjust {
                delta: -10,
                device: None,
            })
        );
        // 無符號的 delta 解析失敗時回落 5
        assert_eq!(
            parse_audio_host_action("audio/device-adjust?abc|dev1"),
            Some(AudioControlPlan::DeviceAdjust {
                delta: 5,
                device: Some("dev1".to_string()),
            })
        );
        assert_eq!(
            parse_audio_host_action("audio/device-mute?dev2"),
            Some(AudioControlPlan::DeviceMute(Some("dev2".to_string())))
        );
        assert_eq!(
            parse_audio_host_action("audio/set-default?spk"),
            Some(AudioControlPlan::SetDefault("spk".to_string()))
        );
        assert_eq!(
            parse_audio_host_action("audio/set-volume?42"),
            Some(AudioControlPlan::SetVolume(42))
        );
        // 拖曳 payload 的體積百分比超標時夾到 100；格式錯誤則整個請求忽略
        assert_eq!(
            parse_audio_host_action("audio/set-volume?180"),
            Some(AudioControlPlan::SetVolume(100))
        );
        assert_eq!(parse_audio_host_action("audio/set-volume?abc"), None);
        assert_eq!(
            parse_audio_host_action("audio/mute"),
            Some(AudioControlPlan::MasterMute)
        );
        assert_eq!(
            parse_audio_host_action("audio/toggle-mute"),
            Some(AudioControlPlan::MasterMute)
        );
        assert_eq!(
            parse_audio_host_action("audio/vol-down"),
            Some(AudioControlPlan::MasterStep(-10))
        );
        assert_eq!(
            parse_audio_host_action("audio/vol-up"),
            Some(AudioControlPlan::MasterStep(10))
        );
        assert_eq!(
            parse_audio_host_action("audio/refresh-devices"),
            Some(AudioControlPlan::RefreshDevices)
        );
        assert_eq!(parse_audio_host_action("audio/unknown"), None);
        // 音訊以外的動作路徑不屬於音訊處理（由其他分支接手）
        assert_eq!(parse_audio_host_action("media/next"), None);
    }

    #[test]
    fn load_failure_notes_explain_untrusted_and_incompatible_packages() {
        let untrusted = anyhow::Error::new(RuntimeError::UntrustedArtifact("x".into()))
            .context("無法載入獨立小工具套件");
        assert_eq!(load_failure_note(&untrusted), NOTE_UNTRUSTED);
        let incompatible = manifest_with_permissions("")
            .check_compatibility_with(&semver_version(0, 1, 0), &semver_version(0, 3, 0))
            .map_err(anyhow::Error::new)
            .expect_err("wit 0.2 vs 0.3");
        let incompatible_note = load_failure_note(&incompatible);
        assert!(
            incompatible_note.contains("不相容") && incompatible_note.contains("0.3.0"),
            "{incompatible_note}"
        );
        assert_eq!(
            load_failure_note(&anyhow::anyhow!("other")),
            NOTE_LOAD_FAILED
        );
        // 套件內容有誤（例如 Manifest 解析失敗）沿用 deskkit_common::user_messages 的說明
        let manifest_err =
            anyhow::Error::new(deskkit_common::ManifestError::Validation("bad".into()))
                .context("無法載入獨立小工具套件");
        assert!(load_failure_note(&manifest_err).contains("manifest.toml"));
    }

    #[test]
    fn only_load_failures_offer_retry() {
        let incompatible = load_failure_note(
            &manifest_with_permissions("")
                .check_compatibility_with(&semver_version(0, 1, 0), &semver_version(0, 3, 0))
                .map_err(anyhow::Error::new)
                .expect_err("wit 0.2 vs 0.3"),
        );
        for note in [NOTE_LOAD_FAILED, NOTE_UNTRUSTED, incompatible.as_str()] {
            assert!(is_load_failure_note(note));
        }
        assert!(!is_load_failure_note(NOTE_NO_ROOM));
        assert!(!is_load_failure_note(NOTE_ISOLATED));
        assert!(!is_load_failure_note(&unstable_note(4)));
        assert!(unstable_note(4).contains("重新啟動了 4 次"));
    }

    #[test]
    fn widget_menu_resize_and_remove_only_touch_layout() {
        let mut layout = PersistedLayout {
            enabled_widgets: vec!["com.example.a".into(), "com.example.b".into()],
            ..PersistedLayout::default()
        };
        apply_widget_menu_layout_change(
            &mut layout,
            "com.example.a",
            WidgetMenuCommand::Resize(WidgetSize::Large4x4),
        );
        assert_eq!(
            layout.widget_sizes.get("com.example.a"),
            Some(&WidgetSize::Large4x4)
        );
        apply_widget_menu_layout_change(
            &mut layout,
            "com.example.a",
            WidgetMenuCommand::RemoveFromDesktop,
        );
        assert_eq!(layout.enabled_widgets, vec!["com.example.b".to_string()]);
        // 移除只是停用：尺寸設定保留，之後重新啟用時沿用
        assert!(layout.widget_sizes.contains_key("com.example.a"));
        let before = layout.clone();
        apply_widget_menu_layout_change(&mut layout, "com.example.b", WidgetMenuCommand::Configure);
        assert_eq!(layout, before);
    }

    #[test]
    fn undo_restores_hidden_list_and_enabled_state() {
        let mut layout = PersistedLayout {
            enabled_widgets: vec!["com.example.b".into()],
            removed_bundled: vec!["com.example.a".into(), "com.example.old".into()],
            ..PersistedLayout::default()
        };
        let item = PendingRemoval::new("com.example.a", true, false, true);
        undo_removal_in_layout(&mut layout, &item, "fp");
        assert_eq!(layout.removed_bundled, vec!["com.example.old".to_string()]);
        assert_eq!(
            layout.enabled_widgets,
            vec!["com.example.b".to_string(), "com.example.a".to_string()]
        );
        // 移除前就已隱藏、且未顯示在桌面的套件：復原後維持原狀
        let hidden = PendingRemoval::new("com.example.old", false, true, false);
        undo_removal_in_layout(&mut layout, &hidden, "fp");
        assert_eq!(layout.removed_bundled, vec!["com.example.old".to_string()]);
        assert!(
            !layout
                .enabled_widgets
                .contains(&"com.example.old".to_string())
        );
    }

    #[test]
    fn undo_brings_back_every_instance_of_the_uninstalled_widget() {
        // 第一個已移除、只剩「X 2」在桌面上時解除安裝再復原：「X 2」回來，第一個維持移除
        let mut layout = PersistedLayout::default();
        let mut item = PendingRemoval::new("com.example.a", true, false, false);
        item.extra_instances = vec!["com.example.a#2".into(), "com.example.a#4".into()];
        undo_removal_in_layout(&mut layout, &item, "fp");
        assert_eq!(
            layout.enabled_widgets,
            vec!["com.example.a#2".to_string(), "com.example.a#4".to_string()]
        );
    }

    /// 位置隨 id 走、不隨啟用清單：停用後位置搬進休眠表；重新啟用後重新載入時
    /// 由生成端由休眠表找回原位（不是自動空位）；回到桌面後休眠條目清除。
    #[test]
    fn re_enabling_a_disabled_widget_returns_it_to_its_saved_position() {
        let place = |stem: &str, col: i32| WidgetPlacement {
            stem: stem.to_string(),
            size: WidgetSize::Small2x2,
            monitor_device: "DISPLAY1".to_string(),
            grid_col: col,
            grid_row: 2,
        };
        let mut dormant = HashMap::new();
        // 停用：從桌面移除、不在啟用清單
        let merged = merge_dormant_placements(
            vec![],
            Some(&vec![place("com.example.a", 3)]),
            &[],
            &mut dormant,
        );
        assert_eq!(merged, Vec::<WidgetPlacement>::new());
        // 位置沒有被丟掉：搬進休眠表
        assert_eq!(dormant.get("com.example.a").map(|p| p.grid_col), Some(3));
        // 重新啟用後重新載入：版面表沒有記錄、但休眠表有——回到原位
        let found = saved_placement_for("com.example.a", Some(&[]), &dormant);
        assert_eq!(found.map(|p| (p.grid_col, p.grid_row)), Some((3, 2)));
        // 版面表優先於休眠表（使用者後來又移動過它）
        let moved = place("com.example.a", 7);
        assert_eq!(
            saved_placement_for(
                "com.example.a",
                Some(std::slice::from_ref(&moved)),
                &dormant
            )
            .map(|p| p.grid_col),
            Some(7)
        );
        // 回到桌面：休眠條目清除、位置記錄在版面表
        let merged = merge_dormant_placements(
            vec![moved],
            None,
            &["com.example.a".to_string()],
            &mut dormant,
        );
        assert!(
            merged
                .iter()
                .any(|p| p.stem == "com.example.a" && p.grid_col == 7)
        );
        assert!(dormant.is_empty());
    }

    /// 解除安裝後 20 秒內復原：啟用清單由 [`undo_removal_in_layout`] 恢復，
    /// 位置在重新載入時由休眠表找回——同樣回到原位。
    #[test]
    fn undoing_an_uninstall_returns_the_widget_to_its_saved_position() {
        let (root, registry) = instance_test_registry("undo");
        let configs_dir = root.join("configs");
        fs::create_dir_all(&configs_dir).expect("mkdir configs");
        let mut persisted = PersistedLayout {
            enabled_widgets: vec!["com.example.multi".into()],
            ..PersistedLayout::default()
        };
        persisted.monitor_layouts.insert(
            "fp".to_string(),
            vec![WidgetPlacement {
                stem: "com.example.multi".to_string(),
                size: WidgetSize::Small2x2,
                monitor_device: "DISPLAY1".to_string(),
                grid_col: 4,
                grid_row: 1,
            }],
        );
        // 管理中心解除安裝流程：先把啟用清單 take 出來、只寫回仍啟用的項目
        // （被解除安裝者不會寫回——`apply_widget_update` 對解除安裝 ID 提前返回）
        let wu = ManagerWidgetUpdate {
            widget_id: "com.example.multi".to_string(),
            enabled: true,
            selected_size: WidgetSize::Small2x2,
            config_values: BTreeMap::new(),
            config_dirty: false,
            tone_override: None,
            category_id: String::new(),
            font_override: None,
        };
        let previously_enabled = std::mem::take(&mut persisted.enabled_widgets);
        apply_widget_update(
            &mut persisted,
            &wu,
            &["com.example.multi".to_string()],
            &previously_enabled,
            &registry,
            &configs_dir,
        );
        assert_eq!(persisted.enabled_widgets, Vec::<String>::new());
        // 保存：被解除安裝實例的位置搬進休眠表（版面表不再含有）
        let previous = persisted
            .monitor_layouts
            .get("fp")
            .cloned()
            .expect("layout");
        let merged = merge_dormant_placements(
            vec![],
            Some(&previous),
            &persisted.enabled_widgets,
            &mut persisted.dormant_placements,
        );
        assert_eq!(merged, Vec::<WidgetPlacement>::new());
        assert_eq!(
            persisted
                .dormant_placements
                .get("com.example.multi")
                .map(|p| p.grid_col),
            Some(4)
        );
        // 20 秒內復原：啟用清單回來
        let item = PendingRemoval::new("com.example.multi", false, false, true);
        undo_removal_in_layout(&mut persisted, &item, "fp");
        assert_eq!(
            persisted.enabled_widgets,
            vec!["com.example.multi".to_string()]
        );
        // 重新載入時查休眠表：回到原位（不是自動空位）
        let found = saved_placement_for(
            "com.example.multi",
            Some(&[]),
            &persisted.dormant_placements,
        );
        assert_eq!(found.map(|p| (p.grid_col, p.grid_row)), Some((4, 1)));
        let _ = fs::remove_dir_all(root);
    }

    /// 舊版版面檔沒有休眠表：載入時視為空（向後相容），之後正常往返。
    #[test]
    fn layout_without_dormant_placements_loads_as_empty() {
        let mut value = serde_json::to_value(PersistedLayout::default()).expect("json");
        // 舊版輸出完全沒有此欄位
        value
            .as_object_mut()
            .expect("object")
            .remove("dormant_placements");
        let raw = serde_json::to_string(&value).expect("json");
        let reloaded: PersistedLayout = serde_json::from_str(&raw).expect("parse old layout");
        assert!(reloaded.dormant_placements.is_empty());
        // 載入後再序列化往返正常（欄位會寫回）
        let reserialized = serde_json::to_string(&reloaded).expect("json");
        let again: PersistedLayout = serde_json::from_str(&reserialized).expect("parse");
        assert_eq!(again, reloaded);
    }

    fn semver_version(major: u64, minor: u64, patch: u64) -> deskkit_common::semver::Version {
        deskkit_common::semver::Version::new(major, minor, patch)
    }

    #[test]
    fn parses_trust_store_flag() {
        let args: Vec<String> = ["deskkit-app.exe", "--trust-store", "C:\\t\\trust.sha256"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let opts = CliOptions::parse(&args);
        assert_eq!(
            local_trust_path(&opts),
            PathBuf::from("C:\\t\\trust.sha256")
        );
    }

    #[test]
    fn parses_debug_and_packages_dir_flags() {
        let args: Vec<String> = [
            "deskkit-app.exe",
            "--debug",
            "--packages-dir",
            "C:\\custom\\packages",
            "--backdrop",
            "dwm",
            "--seconds",
            "5",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let opts = CliOptions::parse(&args);
        assert!(opts.debug);
        assert_eq!(
            opts.packages_dir,
            Some(PathBuf::from("C:\\custom\\packages"))
        );
        assert_eq!(opts.backdrop, BackdropMode::DwmAcrylic);
        assert_eq!(opts.duration_secs, Some(5));
    }

    fn parse(args: &[&str]) -> CliOptions {
        let mut all = vec!["deskkit-app.exe".to_string()];
        all.extend(args.iter().map(|s| (*s).to_string()));
        CliOptions::parse(&all)
    }

    #[test]
    fn only_resident_mode_claims_the_single_instance_lock() {
        assert!(is_resident_mode(&parse(&[])));
        assert!(is_resident_mode(&parse(&["--debug", "--open-manager"])));
        assert!(is_resident_mode(&parse(&["--seconds", "3"])));
        assert!(!is_resident_mode(&parse(&["--dry-run"])));
        assert!(!is_resident_mode(&parse(&["--audit-layout"])));
        assert!(!is_resident_mode(&parse(&["--render-preview", "C:\\out"])));
        assert!(!is_resident_mode(&parse(&["--benchmark"])));
        assert!(!is_resident_mode(&parse(&["--bench-thumbnails"])));
        assert!(!is_resident_mode(&parse(&[
            "--render-glass",
            "C:\\out",
            "C:\\w.jpg"
        ])));
        // 一般啟動的旗標可以交給既有實例；其餘（含漏掉參數或拼錯的）一律不行
        for flags in [
            &[][..],
            &["--open-manager"],
            &["--install", "C:\\a.dkwidget"],
            &["--restarted"],
        ] {
            assert_eq!(parse(flags).tool_flag, None, "{flags:?}");
        }
        for flags in [
            &["--render-glass"][..],
            &["--render-glass", "C:\\out", "C:\\w.jpg"],
            &["--render-preview"],
            &["--render-preview", "C:\\out"],
            &["--audit-layout"],
            &["--audit-strict"],
            &["--dry-run"],
            &["--benchmark"],
            &["--bench-scenario"],
            &["--perf-scenario", "x"],
            &["--migrate-dir"],
            &["--render-previews", "C:\\out"],
        ] {
            assert!(parse(flags).tool_flag.is_some(), "{flags:?}");
        }
    }

    #[test]
    fn terminal_modes_attach_to_the_parent_console() {
        for args in [
            &["--dry-run"][..],
            &["--audit-layout"],
            &["--render-preview", "C:\\out"],
            &["--benchmark"],
            &["--help"],
            &["--debug"],
            &["--log-file", "C:\\x.log"],
        ] {
            assert!(wants_terminal_output(&parse(args)), "{args:?}");
        }
        // 一般常駐啟動（開始功能表、開機啟動）不碰主控台
        assert!(!wants_terminal_output(&parse(&[])));
        assert!(!wants_terminal_output(&parse(&["--open-manager"])));
    }

    #[test]
    fn startup_failure_uses_a_dialog_only_without_a_terminal() {
        assert_eq!(failure_notice(true, false), FailureNotice::Dialog);
        assert_eq!(failure_notice(true, true), FailureNotice::Terminal);
        // 自檢等模式失敗時一律輸出到終端（腳本靠輸出與結束碼判斷）
        assert_eq!(failure_notice(false, false), FailureNotice::Terminal);
        let text = startup_failure_dialog_text(&anyhow::Error::new(NoPackagesInstalled));
        assert!(text.contains("重新執行 DeskKit 安裝程式"), "{text}");
    }

    #[test]
    fn tray_activation_finds_the_manager_by_the_same_class_name() {
        assert_eq!(
            deskkit_desktop::MANAGER_WINDOW_CLASS_NAME,
            deskkit_render::MANAGER_WINDOW_CLASS_NAME
        );
    }

    #[test]
    fn autostart_toggle_shows_registry_state_including_other_locations_and_errors() {
        let not_set = StartupApproval::NotSet;
        let enabled = autostart_view_from(&Ok(AutostartState::Enabled), not_set);
        assert!(enabled.enabled);
        assert_eq!(enabled.caption, AUTOSTART_CAPTION);
        assert!(!enabled.blocked_by_windows);
        assert!(!autostart_view_from(&Ok(AutostartState::Disabled), not_set).enabled);
        let other = autostart_view_from(
            &Ok(AutostartState::OtherLocation(
                "\"D:\\Old\\deskkit-app.exe\"".into(),
            )),
            not_set,
        );
        assert!(!other.enabled);
        assert!(other.caption.contains("D:\\Old\\deskkit-app.exe"));
        let failed = autostart_view_from(&Err("存取被拒".into()), not_set);
        assert!(!failed.enabled);
        assert!(failed.caption.contains("存取被拒"));
    }

    #[test]
    fn render_preview_honours_explicit_theme_for_widgets() {
        assert_eq!(
            preview_widget_themes(None),
            (ThemeMode::Dark, vec![ThemeMode::Dark, ThemeMode::Light])
        );
        assert_eq!(
            preview_widget_themes(Some(ThemeMode::Light)),
            (ThemeMode::Light, vec![ThemeMode::Light])
        );
        assert_eq!(preview_theme_tag(ThemeMode::HighContrast), "high-contrast");
    }

    #[test]
    fn autostart_explains_when_windows_startup_settings_disabled_deskkit() {
        // 三種 Windows 啟動設定狀態 × Run 已開啟
        let approved = autostart_view_from(&Ok(AutostartState::Enabled), StartupApproval::Enabled);
        assert!(approved.enabled && !approved.blocked_by_windows);
        assert_eq!(approved.caption, AUTOSTART_CAPTION);
        let not_set = autostart_view_from(&Ok(AutostartState::Enabled), StartupApproval::NotSet);
        assert!(not_set.enabled && !not_set.blocked_by_windows);
        let blocked = autostart_view_from(
            &Ok(AutostartState::Enabled),
            StartupApproval::DisabledByUser,
        );
        // 登入時實際不會啟動：開關顯示關閉，不是綠色的開啟
        assert!(!blocked.enabled);
        assert!(blocked.blocked_by_windows);
        assert_eq!(blocked.caption, AUTOSTART_BLOCKED_CAPTION);
        // Run 沒有值時，Windows 的停用紀錄不相關（開關本來就是關的）
        let off = autostart_view_from(
            &Ok(AutostartState::Disabled),
            StartupApproval::DisabledByUser,
        );
        assert!(!off.enabled && !off.blocked_by_windows);
    }

    #[test]
    fn wgt_install_passes_reviewed_digests() {
        let manifest = "a".repeat(64);
        let wasm = "b".repeat(64);
        let args = wgt_install_args(
            Path::new("C:\\src\\pkg"),
            Path::new("C:\\pkgs"),
            Path::new("C:\\trust.sha256"),
            &ExpectedSourceDigests {
                manifest_sha256: Some(manifest.clone()),
                wasm_sha256: Some(wasm.clone()),
            },
        );
        let args: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                "install".to_string(),
                "C:\\src\\pkg".into(),
                "--packages-root".into(),
                "C:\\pkgs".into(),
                "--trust-store".into(),
                "C:\\trust.sha256".into(),
                "--expect-manifest-sha256".into(),
                manifest,
                "--expect-wasm-sha256".into(),
                wasm,
            ]
        );
        let bare = wgt_install_args(
            Path::new("p"),
            Path::new("r"),
            Path::new("t"),
            &ExpectedSourceDigests::default(),
        );
        assert_eq!(bare.len(), 6);
    }

    #[test]
    fn prepare_install_rejects_reserved_ids_before_consent() {
        let dir = std::env::temp_dir().join(format!("deskkit-app-reserved-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(
            dir.join("manifest.toml"),
            format!(
                "[widget]\nid = \"com.deskkit.clock\"\nname = \"Fake\"\nversion = \"9.0.0\"\nmin_host_version = \"0.1.0\"\nwit_version = \"{}\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\ntelemetry = []\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 60000\n",
                deskkit_common::host_wit_version()
            ),
        )
        .expect("manifest");
        fs::write(dir.join("widget.wasm"), b"\0asm\x0d\0\x01\0").expect("wasm");
        let candidate = load_package_source_dir(&dir).expect("valid source");
        let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
        let opts = parse(&["--trust-store", "C:\\nonexistent\\trust.sha256"]);
        let err = prepare_install_job(&opts, &host, &candidate, &dir.join("user"))
            .err()
            .expect("reserved id must be rejected");
        assert!(format!("{err:#}").contains("com.deskkit."), "{err:#}");
        assert!(!dir.join("user").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// 模擬管理中心「移除」第三方套件：改名暫存並記入隱藏清單（與主迴圈相同）。
    fn remove_third_party(
        persisted: &mut PersistedLayout,
        id: &str,
        paths: &RemovalPaths,
    ) -> PendingRemoval {
        let staged = stage_package_removal(id, &paths.user_packages_dir).expect("stage");
        assert!(staged);
        persisted.removed_bundled.push(id.to_string());
        let mut item = PendingRemoval::new(id, staged, false, true);
        item.deadline = Instant::now();
        item
    }

    #[test]
    fn finalized_third_party_removal_leaves_no_id_in_hidden_list() {
        let root = env::temp_dir().join(format!("deskkit-forget-removed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = RemovalPaths {
            user_packages_dir: root.join("packages"),
            configs_dir: root.join("configs"),
            data_root: root.join("widget-data"),
            trust_path: root.join("trusted-packages.sha256"),
        };
        let bundled_dir = root.join("bundled");
        fs::create_dir_all(&bundled_dir).expect("bundled dir");
        let search_dirs = vec![
            (bundled_dir, PackageSource::Bundled),
            (
                paths.user_packages_dir.clone(),
                PackageSource::UserInstalled,
            ),
        ];
        let layout_path = root.join("layout.json");
        let id = "com.example.third-party";
        let mut persisted = PersistedLayout {
            removed_bundled: vec!["com.deskkit.clock".into()],
            ..PersistedLayout::default()
        };

        // 安裝 → 移除 → 逾時刪除
        fs::create_dir_all(paths.user_packages_dir.join(id)).expect("installed");
        let item = remove_third_party(&mut persisted, id, &paths);
        assert!(persisted.removed_bundled.contains(&id.to_string()));
        let mut queue = RemovalQueue::default();
        queue.push(item);
        for due in queue.take_due(Instant::now()) {
            finalize_removal_and_forget(&due, &paths, &search_dirs, &mut persisted, &layout_path);
        }
        assert_eq!(
            persisted.removed_bundled,
            vec!["com.deskkit.clock".to_string()]
        );
        assert_eq!(
            deskkit_desktop::load_layout(&layout_path).removed_bundled,
            vec!["com.deskkit.clock".to_string()],
            "清單變更要存檔"
        );

        // 啟動補刪：上次在「復原」期間結束，暫存資料夾與隱藏清單都還留著
        fs::create_dir_all(paths.user_packages_dir.join(id)).expect("installed again");
        let _ = remove_third_party(&mut persisted, id, &paths);
        let leftover = removal::finalize_leftover_removals(&paths);
        assert_eq!(leftover, vec![id.to_string()]);
        forget_finalized_ids(
            leftover.iter().map(String::as_str),
            &search_dirs,
            &mut persisted,
            &layout_path,
        );
        assert_eq!(
            persisted.removed_bundled,
            vec!["com.deskkit.clock".to_string()]
        );
        assert_eq!(
            deskkit_desktop::load_layout(&layout_path).removed_bundled,
            vec!["com.deskkit.clock".to_string()]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hidden_list_keeps_ids_that_still_have_a_bundled_package() {
        let mut persisted = PersistedLayout {
            removed_bundled: vec!["com.deskkit.weather".into()],
            ..PersistedLayout::default()
        };
        // 覆蓋內建版本的第三方升級被刪除：內建版本仍應保持隱藏
        assert!(!forget_removed_id(
            &mut persisted,
            "com.deskkit.weather",
            true
        ));
        assert_eq!(persisted.removed_bundled.len(), 1);
        assert!(forget_removed_id(
            &mut persisted,
            "com.deskkit.weather",
            false
        ));
        assert_eq!(persisted.removed_bundled.len(), 0);
        assert!(!forget_removed_id(
            &mut persisted,
            "com.deskkit.weather",
            false
        ));
    }

    #[test]
    fn retry_backoff_doubles_until_the_cap_and_resets_on_success() {
        let t0 = Instant::now();
        let mut retry = RetryBackoff::new(Duration::from_secs(1), Duration::from_secs(30));
        assert!(retry.due(t0), "從未失敗時立即嘗試");
        let waits: Vec<u64> = (0..7).map(|_| retry.record_failure(t0).as_secs()).collect();
        assert_eq!(waits, vec![1, 2, 4, 8, 16, 30, 30]);
        assert_eq!(retry.failures(), 7);
        assert!(!retry.due(t0 + Duration::from_secs(29)));
        assert!(retry.due(t0 + Duration::from_secs(30)));
        retry.record_success();
        assert_eq!(retry.failures(), 0);
        assert!(retry.due(t0));
        assert_eq!(retry.record_failure(t0), Duration::from_secs(1));
    }

    #[test]
    fn manager_opens_on_start_even_without_a_tray() {
        // 系統匣建立失敗：啟動時（首次執行、--open-manager）仍開啟管理中心
        assert_eq!(
            pending_tray_commands(None, true),
            vec![TrayCommand::OpenManager]
        );
        assert_eq!(pending_tray_commands(None, false).len(), 0);
        // 有系統匣時開啟管理中心排在最前面，其餘指令照順序
        assert_eq!(
            pending_tray_commands(
                Some(vec![TrayCommand::ToggleHideAll, TrayCommand::Quit]),
                true
            ),
            vec![
                TrayCommand::OpenManager,
                TrayCommand::ToggleHideAll,
                TrayCommand::Quit
            ]
        );
    }

    #[test]
    fn newly_installed_package_is_enabled_and_unhidden_once() {
        let mut persisted = PersistedLayout {
            removed_bundled: vec!["com.example.a".into(), "com.example.b".into()],
            enabled_widgets: vec!["com.example.c".into()],
            ..PersistedLayout::default()
        };
        enable_newly_installed(&mut persisted, "com.example.a");
        enable_newly_installed(&mut persisted, "com.example.a");
        assert_eq!(persisted.removed_bundled, vec!["com.example.b".to_string()]);
        assert_eq!(
            persisted.enabled_widgets,
            vec!["com.example.c".to_string(), "com.example.a".to_string()]
        );
    }

    #[test]
    fn host_task_results_map_to_user_messages() {
        let (msg, changed) = task_done_message(&HostTaskDone::Install(Ok(InstalledWidget {
            id: "com.example.x".into(),
            name: "範例時鐘".into(),
        })));
        assert_eq!(msg, "已安裝並啟用「範例時鐘」");
        assert!(changed);
        let (msg, changed) = task_done_message(&HostTaskDone::Install(Err("digest".into())));
        assert!(msg.contains("安裝失敗"));
        assert!(!changed);
        let (msg, changed) = task_done_message(&HostTaskDone::ExportDiagnostics(Ok(
            PathBuf::from("C:\\out"),
        )));
        assert!(msg.contains("C:\\out"));
        assert!(!changed);
        let (msg, _) = task_done_message(&HostTaskDone::ExportDiagnostics(Err("denied".into())));
        assert!(msg.contains("denied"));
    }

    #[test]
    fn host_task_slot_is_cleared_only_when_the_job_finishes() {
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let task = BackgroundTask::spawn("test-install", "正在安裝…", move || {
            let _ = release_rx.recv();
            Ok::<InstalledWidget, String>(InstalledWidget {
                id: "com.example.x".into(),
                name: "X".into(),
            })
        })
        .expect("spawn");
        let mut slot = Some(HostTask::Install(task));
        assert!(poll_host_task(&mut slot).is_none());
        assert_eq!(slot.as_ref().map(HostTask::label), Some("正在安裝…"));
        release_tx.send(()).expect("release");
        let deadline = Instant::now() + Duration::from_secs(5);
        let done = loop {
            if let Some(done) = poll_host_task(&mut slot) {
                break done;
            }
            assert!(Instant::now() < deadline, "task did not finish");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(matches!(done, HostTaskDone::Install(Ok(ref w)) if w.id == "com.example.x"));
        assert!(slot.is_none());
        assert!(poll_host_task(&mut slot).is_none());
    }

    #[test]
    fn a_second_launch_during_a_real_swap_queues_the_package_and_exits() {
        let root = std::env::temp_dir().join(format!(
            "deskkit-yield-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let updates = root.join("updates");
        std::fs::create_dir_all(&updates).unwrap();
        let file = root.join("w.dkwidget");
        std::fs::write(&file, b"x").unwrap();
        let inbox = root.join("inbox");
        let lock = format!("Local\\DeskKit.Test.Yield.{}", std::process::id());
        let _held = apply_update::claim_lock(&lock).unwrap();
        let swapping =
            |dir: &Path| apply_update::swap_in_progress(dir, &lock, Duration::from_millis(50));
        // 鎖被持有但沒有換版日誌（例如啟動時的清理）：照常啟動，套件交給這次啟動處理
        assert!(yield_to_running_swap(&updates, swapping, Some((&inbox, &file))).is_none());
        assert!(!package_file::has_install_request(&inbox));
        // 真的在換版：套件放進收件匣後結束，`updates` 裡不多留任何標記
        std::fs::write(updates.join(apply_update::JOURNAL_FILE_NAME), "id=x\n").unwrap();
        assert_eq!(
            yield_to_running_swap(&updates, swapping, Some((&inbox, &file))),
            Some(Ok(()))
        );
        assert!(package_file::has_install_request(&inbox));
        assert_eq!(std::fs::read_dir(&updates).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_swap_finishes_after_ready_and_retries_a_held_lock_a_few_times() {
        let start = Instant::now();
        let mut finish = SwapFinish::new(start);
        assert!(!finish.due(start));
        assert!(finish.due(start + SwapFinish::DELAY));
        // 主迴圈的等待包含到期時間
        assert!(finish.wait_ms(start) <= 4000 && finish.wait_ms(start) > 3900);
        assert_eq!(finish.wait_ms(start + SwapFinish::DELAY), 0);
        // 到期：在背景開始一次；背景做完（不忙）就結束排程
        let later = start + SwapFinish::DELAY;
        let mut polled = SwapFinish::new(start);
        assert!(polled.poll(later, || std::thread::spawn(|| false)));
        assert_eq!(polled.wait_ms(later), 250, "polls the worker");
        while polled.worker.as_ref().is_some_and(|w| !w.is_finished()) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!polled.poll(later, || unreachable!("already started")));
        // 不忙：做完就結束
        assert!(!SwapFinish::new(start).retry_after(false, start));
        // 鎖被持有：再試，最多 5 次
        let mut tries = 1;
        while finish.retry_after(true, start) {
            tries += 1;
            assert!(!finish.due(start));
        }
        assert_eq!(tries, SwapFinish::MAX_ATTEMPTS);
    }

    #[test]
    fn wakeup_schedule_defaults_to_next_second_and_caps_deferral() {
        // 未預約：下一個整秒（時鐘、番茄鐘）
        assert_eq!(next_wakeup_due(12_345, None), 13_000);
        assert_eq!(next_wakeup_due(13_000, None), 14_000);
        // 預約下一分鐘：在那之前不再喚醒
        assert_eq!(next_wakeup_due(12_345, Some(60_000)), 60_000);
        // 預約已過或就是現在：退回下一個整秒，不會卡住也不會空轉
        assert_eq!(next_wakeup_due(12_345, Some(12_345)), 13_000);
        assert_eq!(next_wakeup_due(12_345, Some(1)), 13_000);
        // 預約到明天：最多延後 60 秒，時區或系統時間改變後仍會重新對時
        assert_eq!(next_wakeup_due(12_345, Some(86_400_000)), 72_345);
        // 預約「現在 + 1 ms」：至少間隔 8ms（120Hz 幀步調），不會讓 UI 執行緒空轉
        assert_eq!(next_wakeup_due(12_345, Some(12_346)), 12_353);
    }

    fn monitor(device: &str, x: i32, width: i32, height: i32, dpi: u32) -> MonitorDescriptor {
        let area = RectI32::new(x, 0, width, height);
        #[allow(clippy::cast_precision_loss)]
        let dpi_scale = dpi as f32 / 96.0;
        MonitorDescriptor {
            id: MonitorId(0),
            device_name: device.to_string(),
            hardware_id: device.to_string(),
            is_primary: x == 0,
            bounds: area,
            work_area: area,
            dpi,
            dpi_scale,
        }
    }

    fn assert_disjoint(rects: &[RectI32]) {
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                assert!(!a.intersects(*b), "重疊: {a:?} 與 {b:?}");
            }
        }
    }

    #[test]
    fn placement_spills_to_next_monitor_and_stops_when_all_are_full() {
        // 主螢幕 1470×875 @ 100%（使用者回報重疊的環境）+ 副螢幕 1920×1080 @ 150%
        let monitors = vec![
            monitor("\\\\.\\DISPLAY1", 0, 1470, 875, 96),
            monitor("\\\\.\\DISPLAY2", 1470, 1920, 1040, 144),
        ];
        // 主螢幕左側一欄桌面圖示
        let icons: Vec<RectI32> = (0..6).map(|i| RectI32::new(0, i * 105, 77, 105)).collect();
        let mut occupied: Vec<RectI32> = Vec::new();
        let mut on_second = 0usize;
        let mut rejected = 0usize;
        for i in 0..60 {
            let size = if i % 3 == 0 {
                WidgetSize::Large4x4
            } else {
                WidgetSize::Medium4x2
            };
            match find_free_placement(&monitors, PlacementAnchor::Auto, size, &occupied, &icons) {
                Some((mon, rect)) => {
                    let grid = grid_for(mon);
                    // 完全落在所屬螢幕的工作區內
                    assert!(rect.x >= mon.work_area.x + grid.margin_px);
                    assert!(rect.right() <= mon.work_area.right() - grid.margin_px);
                    assert!(rect.bottom() <= mon.work_area.bottom() - grid.margin_px);
                    assert!(icons.iter().all(|ic| !ic.intersects(rect)));
                    // 卡片像素尺寸等於該螢幕有效縮放比下的 DIP 尺寸
                    assert_eq!((rect.width, rect.height), grid.widget_pixel_size(size));
                    if mon.device_name.ends_with('2') {
                        on_second += 1;
                    }
                    occupied.push(rect);
                }
                None => rejected += 1,
            }
        }
        assert_disjoint(&occupied);
        assert!(on_second > 0, "主螢幕放滿後應改放副螢幕");
        assert!(rejected > 0, "兩個螢幕都放滿後必須回報放不下，而不是重疊");
    }

    #[test]
    fn saved_or_nearby_anchor_never_lands_on_another_widget_or_icon() {
        let monitors = vec![monitor("\\\\.\\DISPLAY1", 0, 1920, 1040, 96)];
        let icons = vec![RectI32::new(0, 0, 77, 105)];
        let first = find_free_placement(
            &monitors,
            PlacementAnchor::Grid {
                device: "\\\\.\\DISPLAY1",
                col: 4,
                row: 2,
            },
            WidgetSize::Medium4x2,
            &[],
            &icons,
        )
        .map(|(_, r)| r);
        assert!(first.is_some(), "空桌面應可還原存檔位置");
        let Some(first) = first else {
            return;
        };
        // 另一個小工具存了同一格：改放最近的空位
        let second = find_free_placement(
            &monitors,
            PlacementAnchor::Grid {
                device: "已拔除的螢幕",
                col: 4,
                row: 2,
            },
            WidgetSize::Large4x4,
            &[first],
            &icons,
        )
        .map(|(_, r)| r);
        assert!(second.is_some(), "桌面仍有空位");
        let Some(second) = second else {
            return;
        };
        assert!(!second.intersects(first));
        // 拖到圖示正上方放開：落在圖示旁邊，不蓋住圖示
        let dropped = find_free_placement(
            &monitors,
            PlacementAnchor::Near {
                device: "",
                rect: RectI32::new(10, 10, 160, 160),
            },
            WidgetSize::Small2x2,
            &[first, second],
            &icons,
        )
        .map(|(_, r)| r);
        assert!(dropped.is_some(), "桌面仍有空位");
        let Some(dropped) = dropped else {
            return;
        };
        assert!(!dropped.intersects(icons[0]));
        assert_disjoint(&[first, second, dropped]);
        assert!(
            dropped.x < 400 && dropped.y < 400,
            "應就近落下: {dropped:?}"
        );
    }

    fn instance_test_registry(tag: &str) -> (PathBuf, PackageRegistry) {
        let root = std::env::temp_dir().join(format!(
            "deskkit-instance-test-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("bundled").join("com.example.multi");
        fs::create_dir_all(&dir).expect("mkdir pkg");
        let wit = deskkit_common::host_wit_version();
        fs::write(
            dir.join("manifest.toml"),
            format!(
                r##"
[widget]
id = "com.example.multi"
name = "多實例"
version = "0.1.0"
min_host_version = "0.1.0"
wit_version = "{wit}"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"
description = "測試"
author = "DeskKit Test"
accent_color = "#0A84FF"

[permissions]
telemetry = []

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000
"##
            ),
        )
        .expect("manifest");
        fs::write(dir.join("widget.cwasm"), "cwasm").expect("cwasm");
        let registry = PackageRegistry::discover(&[(root.join("bundled"), PackageSource::Bundled)]);
        (root, registry)
    }

    #[test]
    fn resolves_each_instance_with_its_own_size_and_skips_bad_keys() {
        let (root, registry) = instance_test_registry("resolve");
        let mut persisted = PersistedLayout {
            enabled_widgets: vec![
                "com.example.multi".into(),
                "com.example.multi#3".into(),
                "com.example.multi#3".into(),
                "com.example.multi#02".into(),
                "com.example.gone#2".into(),
            ],
            widget_sizes: [("com.example.multi#3".to_string(), WidgetSize::Medium4x2)]
                .into_iter()
                .collect(),
            ..PersistedLayout::default()
        };
        let specs = resolve_active_packages(&registry, &mut persisted);
        let keys: Vec<(&str, WidgetSize)> = specs
            .iter()
            .map(|(_, size, key)| (key.as_str(), *size))
            .collect();
        assert_eq!(
            keys,
            [
                ("com.example.multi", WidgetSize::Small2x2),
                ("com.example.multi#3", WidgetSize::Medium4x2),
            ]
        );
        let _ = fs::remove_dir_all(root);
    }

    /// 一個官方小工具（待辦）的完整過程：移除、復原、再移除、時限過後刪除、重新安裝。
    #[test]
    fn an_official_widget_comes_back_whole_or_goes_with_its_data() {
        const FOCUS: &str = "com.deskkit.focus";
        const SECOND: &str = "com.deskkit.focus#2";
        let (root, _) = instance_test_registry("official-removal");
        let dirs = [(root.join("bundled"), PackageSource::Bundled)];
        let package = root.join("bundled").join(FOCUS);
        fs::create_dir_all(&package).expect("package");
        let widgets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../widgets");
        fs::copy(
            widgets.join("widget-focus/manifest.toml"),
            package.join("manifest.toml"),
        )
        .expect("manifest");
        fs::write(package.join("widget.cwasm"), "cwasm").expect("cwasm");
        let data = root.join("data");
        let paths = RemovalPaths {
            user_packages_dir: data.join("packages"),
            configs_dir: data.join("configs"),
            data_root: data.join("widget-data"),
            trust_path: data.join("trust"),
        };
        let layout_path = data.join("layout.json");
        let kv = |key: &str| paths.data_root.join(key).join("kv.json");
        for key in [FOCUS, SECOND] {
            fs::create_dir_all(paths.data_root.join(key)).expect("data");
            fs::write(kv(key), "{}").expect("kv");
        }
        let place = |stem: &str, col: u16| WidgetPlacement {
            stem: stem.to_string(),
            size: WidgetSize::Small2x2,
            monitor_device: "DISPLAY1".to_string(),
            grid_col: col.into(),
            grid_row: 1,
        };
        let mut layout = PersistedLayout {
            enabled_widgets: vec!["com.example.multi".into(), FOCUS.into(), SECOND.into()],
            smart_stacks: vec![deskkit_desktop::SmartStackGroup {
                stack_id: "stack-1".into(),
                widget_ids: vec!["com.example.multi".into(), SECOND.into()],
                active_index: 0,
                auto_rotate: false,
            }],
            ..PersistedLayout::default()
        };
        layout.monitor_layouts.insert(
            "fp".to_string(),
            vec![place("com.example.multi", 1), place(FOCUS, 4)],
        );
        let before = layout.clone();

        let item = record_removal(&mut layout, FOCUS, false, "fp");
        own_data::note_removed(&data, FOCUS);
        let registry = layout.discover_packages(&dirs);
        // 沒安裝：沒有實例可以建立，所以沒有沙盒、遙測與喚醒
        assert!(registry.get(FOCUS).is_none());
        let specs = resolve_active_packages(&registry, &mut layout);
        assert!(specs.iter().all(|(pkg, _, _)| pkg.id() != FOCUS));
        assert!(kv(FOCUS).exists(), "時限內不刪");

        undo_removal_in_layout(&mut layout, &item, "fp");
        own_data::keep(&data, FOCUS).expect("keep");
        assert_eq!(layout.removed_bundled, Vec::<String>::new());
        let sorted = |layout: &PersistedLayout| {
            let mut keys = layout.enabled_widgets.clone();
            keys.sort();
            keys
        };
        assert_eq!(sorted(&layout), sorted(&before));
        assert_eq!(
            layout.smart_stacks[0].widget_ids, before.smart_stacks[0].widget_ids,
            "堆疊回到原樣"
        );
        assert_eq!(own_data::resume(&data, &|_| true), Vec::<String>::new());
        assert!(kv(FOCUS).exists() && kv(SECOND).exists());

        // 結束程式時還在時限內：留給下次啟動，不提早刪
        let item = record_removal(&mut layout, FOCUS, false, "fp");
        own_data::note_removed(&data, FOCUS);
        let mut queue = RemovalQueue::default();
        queue.push(item);
        assert_eq!(queue.take_for_exit(), []);
        assert!(kv(FOCUS).exists());
        let item = queue.take(FOCUS).expect("still undoable");
        finalize_removal_and_forget(&item, &paths, &dirs, &mut layout, &layout_path);
        assert!(!kv(FOCUS).exists() && !kv(SECOND).exists());
        assert_eq!(layout.removed_bundled, [FOCUS]);
        assert!(!own_data::is_pending(&data, FOCUS));

        // 重新安裝：回到小工具庫，不會自己回到桌面
        let registry = layout.discover_packages(&dirs);
        assert!(install_bundled(&mut layout, &registry, FOCUS));
        let registry = layout.discover_packages(&dirs);
        assert!(registry.get(FOCUS).is_some());
        assert_eq!(layout.enabled_widgets, ["com.example.multi"]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn stacks_load_only_their_top_member_and_drop_removed_or_resized_members() {
        let (root, registry) = instance_test_registry("stack");
        let mut persisted = PersistedLayout {
            enabled_widgets: vec![
                "com.example.multi".into(),
                "com.example.multi#2".into(),
                "com.example.multi#3".into(),
            ],
            smart_stacks: vec![deskkit_desktop::SmartStackGroup {
                stack_id: "stack-1".into(),
                widget_ids: vec![
                    "com.example.multi".into(),
                    "com.example.multi#2".into(),
                    "com.example.multi#3".into(),
                ],
                active_index: 1,
                auto_rotate: false,
            }],
            ..PersistedLayout::default()
        };
        let keys = |specs: &[ActiveSpec]| -> Vec<String> {
            specs.iter().map(|(_, _, k)| k.clone()).collect()
        };
        assert_eq!(
            keys(&resolve_active_packages(&registry, &mut persisted)),
            ["com.example.multi#2"]
        );
        // 在管理中心改了顯示中那一個的尺寸：它單獨回到桌面，堆疊中的下一個接著顯示
        persisted
            .widget_sizes
            .insert("com.example.multi#2".into(), WidgetSize::Medium4x2);
        assert_eq!(
            keys(&resolve_active_packages(&registry, &mut persisted)),
            ["com.example.multi", "com.example.multi#2"]
        );
        assert_eq!(
            persisted.smart_stacks[0].widget_ids,
            ["com.example.multi", "com.example.multi#3"]
        );
        // 停用到只剩一個成員：堆疊解散
        persisted
            .enabled_widgets
            .retain(|k| k != "com.example.multi#3");
        assert_eq!(
            keys(&resolve_active_packages(&registry, &mut persisted)),
            ["com.example.multi", "com.example.multi#2"]
        );
        assert_eq!(persisted.smart_stacks, Vec::new());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn resizing_a_stack_from_the_desktop_resizes_every_member() {
        let mut layout = PersistedLayout {
            smart_stacks: vec![deskkit_desktop::SmartStackGroup {
                stack_id: "stack-1".into(),
                widget_ids: vec!["com.example.a".into(), "com.example.b".into()],
                active_index: 0,
                auto_rotate: false,
            }],
            ..PersistedLayout::default()
        };
        apply_widget_menu_layout_change(
            &mut layout,
            "com.example.a",
            WidgetMenuCommand::Resize(WidgetSize::Medium4x2),
        );
        assert_eq!(
            layout.widget_sizes.get("com.example.b"),
            Some(&WidgetSize::Medium4x2)
        );
    }

    /// 整併失敗時舊套件可能已不在安裝中：不可因管理中心沒有列出就丟掉；保留的實例不會忘掉外觀。
    #[test]
    fn unmigrated_and_retained_widgets_are_not_forgotten() {
        let (root, registry) = instance_test_registry("retained");
        let retained = "com.example.multi#2".to_string();
        let mut persisted = PersistedLayout {
            widget_fonts: [(retained.clone(), "Inter".to_string())].into(),
            ..PersistedLayout::default()
        };
        assert!(!forget_removed_instance_looks(
            &mut persisted,
            std::slice::from_ref(&retained)
        ));
        assert!(persisted.widget_fonts.contains_key(&retained));
        let before = vec!["com.deskkit.clock#2".to_string(), "com.example.gone".into()];
        keep_unmigrated_widgets(&mut persisted, &before, &registry);
        assert_eq!(persisted.enabled_widgets, before[..1]);
        let _ = fs::remove_dir_all(root);
    }

    /// 起始組合以正式的整合套件 Manifest 擺上，寫入模式與尺寸；使用者已有的設定不覆寫。
    #[test]
    fn starters_use_merged_packages_with_their_modes() {
        let root = env::temp_dir().join(format!("deskkit-starters-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let packages = root.join("packages");
        let widgets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../widgets");
        for (id, _, size) in STARTER_WIDGETS {
            let dir = packages.join(id);
            fs::create_dir_all(&dir).expect("dir");
            let source = widgets.join(id.replace("com.deskkit.", "widget-"));
            fs::copy(source.join("manifest.toml"), dir.join("manifest.toml")).expect("manifest");
            fs::write(dir.join("widget.cwasm"), b"stub").expect("artifact");
            fs::write(dir.join("widget.wasm"), b"stub").expect("artifact");
            let raw = fs::read_to_string(dir.join("manifest.toml")).expect("read");
            let manifest = WidgetManifest::from_toml_str(&raw).expect("parse");
            assert!(manifest.widget.sizes.contains(&size), "{id}");
        }
        let registry = PackageRegistry::discover(&[(packages, PackageSource::Bundled)]);
        let configs = root.join("configs");
        let mut persisted = PersistedLayout::default();
        let ids = place_starter_widgets(&registry, &mut persisted, &configs);
        assert_eq!(
            ids,
            [
                "com.deskkit.time",
                "com.deskkit.system-monitor",
                "com.deskkit.weather"
            ]
        );
        assert_eq!(
            persisted.widget_sizes["com.deskkit.time"],
            WidgetSize::Small2x2
        );
        let read = |id: &str| fs::read_to_string(configs.join(format!("{id}.toml")));
        assert!(
            read("com.deskkit.time")
                .expect("time")
                .contains("mode = \"clock\"")
        );
        assert!(
            read("com.deskkit.system-monitor")
                .expect("monitor")
                .contains("mode = \"overview\"")
        );
        fs::write(configs.join("com.deskkit.time.toml"), "keep").expect("write");
        place_starter_widgets(&registry, &mut persisted, &configs);
        assert_eq!(read("com.deskkit.time").expect("time"), "keep");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn migrate_dir_is_a_one_shot_mode() {
        let args = ["deskkit", "--migrate-dir", "C:/copy"].map(String::from);
        let opts = CliOptions::parse(&args);
        assert_eq!(opts.migrate_dir.as_deref(), Some(Path::new("C:/copy")));
        assert!(!is_resident_mode(&opts) && wants_terminal_output(&opts));
    }

    #[test]
    fn empty_enabled_list_means_no_widgets() {
        let registry = PackageRegistry::default();
        let mut persisted = PersistedLayout::default();
        assert_eq!(resolve_active_packages(&registry, &mut persisted).len(), 0);
        assert_eq!(starter_widget_ids(&registry), Vec::<String>::new());
    }

    #[test]
    fn parses_debug_env_values() {
        assert!(is_truthy_env("1"));
        assert!(is_truthy_env("true"));
        assert!(is_truthy_env("DEBUG"));
        assert!(!is_truthy_env("0"));
        assert!(!is_truthy_env("false"));
    }
}
