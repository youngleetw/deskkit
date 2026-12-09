//! DeskKit 純框架主執行檔入口（單程序 Windows 11 原生桌面小工具 API 與 WASM AOT 沙盒執行框架）。
//!
//! - **主程式零小工具硬編碼相依**：`deskkit-app` 不依賴任何 `widget-*` crate，所有小工具皆以獨立自包含套件
//!   （`manifest.toml` + `widget.cwasm`）於執行期由 [`PackageRegistry`] 動態探索載入，支援獨立開發、安裝、升級與移除。
//! - **每小工具獨立設定檔**：各小工具的設定由其自身 `manifest.toml` `[[config]]` / `[[actions]]` 宣告，
//!   獨立持久化於 `%LOCALAPPDATA%\DeskKit\configs\<widget-id>.toml`。
//! - **嚴格遵守 `#![forbid(unsafe_code)]`**：所有 Win32 / `DirectX` / 遙測 FFI 邊界集中於底層 crate。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use deskkit_common::package::{
    InstalledWidgetPackage, PackageRegistry, PackageSource, default_user_packages_dir,
    default_widget_configs_dir, install_or_upgrade_package, load_widget_config, save_widget_config,
    serialize_config_kv, uninstall_package,
};
use deskkit_common::{
    FlatUiNode, MaskedTelemetryBatch, RefreshMode, ThemeMode, WidgetSize, WirelessDeviceBattery,
    WirelessDeviceKind,
};
use deskkit_desktop::{
    BackdropMode, GridConfig, HealthStatus, MonitorDescriptor, MonitorId, PersistedLayout,
    ProcessHealthLimits, ProcessMetricsSnapshot, RectI32, SystemTrayHost, TrayCommand,
    WidgetPlacement, WidgetWindow, WidgetWindowConfig, Win32Hwnd, compute_topology_fingerprint,
    default_layout_path, desktop_icon_fingerprint, enable_per_monitor_dpi_v2,
    enumerate_desktop_icon_rects, enumerate_monitors, evaluate_process_health,
    find_monitor_for_rect, format_topology_summary, install_crash_diagnostics_hook,
    is_monitor_covered_by_fullscreen, is_standalone_console, load_layout, locate_desktop_shell,
    lock_workstation, monitor_id_for_window, open_safe_external_uri, open_task_manager,
    pick_package_folder_dialog, primary_monitor_work_area, pump_pending_messages,
    query_fullscreen_pause_state, query_windows_build_number, sample_process_health,
    save_layout_atomic, show_note_input_dialog, wait_for_dwm_vsync, wait_for_ui_event,
    write_clipboard_text,
};
use deskkit_render::layout::hit_test_action;
use deskkit_render::{
    ApproxTextMeasurer, DrawPrimitive, FrameDiffCache, ManagerActionTrigger, ManagerCenterInput,
    ManagerCenterResult, ManagerHostCallbacks, ManagerWidgetEntry, OffscreenRenderer,
    PaintResourceCache, RenderError, RenderPacket, SharedGpuDevice, WallpaperBlurCache,
    WidgetAnimator, WidgetSurface, compute_layout_flat, render_manager_preview_png,
    show_manager_center,
};
use deskkit_runtime::{
    ComponentFrameContext, HostActionRequest, RuntimeError, SandboxLimits,
    SandboxedComponentWidget, WasmComponentHost,
};
use deskkit_telemetry::{
    AudioControlCommand, TelemetryChannel, TelemetryHub, TelemetryWorker, TelemetryWorkerConfig,
    WM_APP_TELEMETRY, WindowsTelemetryProvider, control_audio_device, control_master_audio,
    enumerate_audio_output_devices, serialize_audio_devices_state, try_set_default_audio_device,
};
use tracing_subscriber::EnvFilter;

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
    fn start(from: RectI32, target: RectI32) -> Option<Self> {
        Self::start_with_velocity(from, target, 0.0, 0.0)
    }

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
    size: WidgetSize,
    config_values: BTreeMap<String, String>,
    window: WidgetWindow,
    surface: WidgetSurface,
    sandbox: SandboxedComponentWidget,
    diff_cache: FrameDiffCache,
    animator: WidgetAnimator,
    glide: Option<WindowGlide>,
    last_nodes: Vec<FlatUiNode>,
    last_primitives: Vec<DrawPrimitive>,
    monitor: MonitorId,
    monitor_device: String,
    dirty: bool,
}

impl ActiveWidget {
    fn id(&self) -> &str {
        self.pkg.id()
    }

    fn uses_wakeup_timer(&self) -> bool {
        self.pkg.manifest.refresh.mode == RefreshMode::OnWakeup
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
        Ok((nodes, elapsed_us))
    }
}

/// 命令列啟動選項。
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
struct CliOptions {
    dry_run: bool,
    benchmark: bool,
    debug: bool,
    pause_on_exit: bool,
    show_help: bool,
    log_file: Option<PathBuf>,
    render_preview_dir: Option<PathBuf>,
    packages_dir: Option<PathBuf>,
    widget_count: usize,
    duration_secs: Option<u64>,
    theme: ThemeMode,
    theme_explicit: Option<ThemeMode>,
    backdrop: BackdropMode,
    unknown_args: Vec<String>,
}

impl CliOptions {
    fn parse(args: &[String]) -> Self {
        let env_debug = env::var("DESKKIT_DEBUG").is_ok_and(|v| is_truthy_env(&v));
        let mut opts = Self {
            dry_run: false,
            benchmark: false,
            debug: env_debug,
            pause_on_exit: false,
            show_help: false,
            log_file: None,
            render_preview_dir: None,
            packages_dir: None,
            widget_count: 10,
            duration_secs: None,
            theme: ThemeMode::Dark,
            theme_explicit: None,
            backdrop: BackdropMode::SelfBlurredWallpaper,
            unknown_args: Vec::new(),
        };

        let mut i = 1usize;
        while i < args.len() {
            match args[i].as_str() {
                "-h" | "--help" => opts.show_help = true,
                "--dry-run" => opts.dry_run = true,
                "--benchmark" => opts.benchmark = true,
                "-d" | "--debug" => opts.debug = true,
                "--pause-on-exit" => opts.pause_on_exit = true,
                "--log-file" => {
                    if let Some(path) = args.get(i + 1) {
                        opts.log_file = Some(PathBuf::from(path));
                        i += 1;
                    }
                }
                "--render-preview" => {
                    if let Some(dir) = args.get(i + 1) {
                        opts.render_preview_dir = Some(PathBuf::from(dir));
                        i += 1;
                    }
                }
                "--packages-dir" | "--aot-dir" => {
                    if let Some(dir) = args.get(i + 1) {
                        opts.packages_dir = Some(PathBuf::from(dir));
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
                        let parsed = match t.as_str() {
                            "light" => ThemeMode::Light,
                            "tinted" => ThemeMode::Tinted,
                            "high-contrast" => ThemeMode::HighContrast,
                            _ => ThemeMode::Dark,
                        };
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
                other => opts.unknown_args.push(other.to_owned()),
            }
            i += 1;
        }
        opts
    }
}

fn is_truthy_env(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on" | "debug"
    )
}

/// 組合套件搜尋目錄清單（使用者獨立安裝目錄 + 隨執行檔附帶目錄 + 開發 `target\packages`）。
fn resolve_package_search_dirs(explicit: Option<&Path>) -> Vec<(PathBuf, PackageSource)> {
    let mut dirs = Vec::new();
    if let Some(custom) = explicit {
        dirs.push((custom.to_path_buf(), PackageSource::UserInstalled));
    }
    dirs.push((default_user_packages_dir(), PackageSource::UserInstalled));

    if let Ok(exe) = env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            dirs.push((exe_dir.join("packages"), PackageSource::Bundled));
            if let Some(target_dir) = exe_dir.parent() {
                dirs.push((target_dir.join("packages"), PackageSource::Bundled));
            }
        }
    }
    if let Ok(cwd) = env::current_dir() {
        dirs.push((cwd.join("target").join("packages"), PackageSource::Bundled));
        dirs.push((cwd.join("packages"), PackageSource::Bundled));
    }
    dirs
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

fn init_logging(opts: &CliOptions) -> Option<PathBuf> {
    let default_level = if opts.debug { "debug" } else { "info" };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    let target_log = opts
        .log_file
        .clone()
        .or_else(|| opts.debug.then(resolve_default_debug_log_path));

    if let Some(path) = target_log {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
            let writer = TeeLogWriter {
                file: Arc::new(Mutex::new(file)),
            };
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_thread_names(opts.debug)
                .with_writer(writer)
                .init();
            return Some(path);
        }
    }

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_thread_names(opts.debug)
        .init();
    None
}

fn print_usage() {
    println!("DeskKit — Windows 11 原生桌面小工具執行框架（純 API + 獨立 WASM AOT 套件）");
    println!("用法: deskkit-app.exe [選項]");
    println!("  -d, --debug                 啟用除錯診斷模式（寫入 deskkit-debug.log）");
    println!(
        "      --packages-dir <目錄>   額外指定獨立小工具套件目錄（預設掃描使用者與內建套件）"
    );
    println!("      --theme <主題>          dark | light | tinted | high-contrast");
    println!("      --backdrop <方案>       self | dwm");
    println!("      --seconds <秒數>        執行指定秒數後自動退出");
    println!("      --dry-run               無頭端對端套件與沙盒管線自檢");
    println!("      --benchmark             執行 P0-06 實機效能基準壓測（--widgets <1-20>）");
    println!("      --render-preview <目錄> 輸出所有已安裝套件與管理中心之離屏 PNG 預覽");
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

fn main() -> ExitCode {
    let process_started = Instant::now();
    let args: Vec<String> = env::args().collect();
    let opts = CliOptions::parse(&args);

    if opts.show_help {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let log_path = init_logging(&opts);

    // 安裝 P1-07 本機當機診斷與 MiniDumpWriteDump Hook
    let crash_dir = default_layout_path()
        .parent()
        .map_or_else(|| PathBuf::from("crashes"), |p| p.join("crashes"));
    install_crash_diagnostics_hook(crash_dir);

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

fn dispatch(opts: &CliOptions, process_started: Instant) -> Result<()> {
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

    if registry.is_empty() {
        bail!(
            "未發現任何已安裝小工具套件（請先執行 scripts/build-widgets-aot.ps1 或 wgt install <pkg-dir>）"
        );
    }

    if opts.dry_run {
        run_headless_pipeline_check(&registry)?;
        return Ok(());
    }

    if let Some(ref preview_dir) = opts.render_preview_dir {
        run_render_preview(&registry, preview_dir)?;
        return Ok(());
    }

    if opts.benchmark {
        run_live_benchmark(opts, &registry, process_started)?;
        return Ok(());
    }

    run_live_desktop_host(opts, registry, process_started)
}

/// 載入單一獨立小工具套件進 WASM AOT 沙盒並套用該小工具專屬設定檔。
fn load_package_sandbox(
    wasm_host: &WasmComponentHost,
    pkg: &InstalledWidgetPackage,
    configs_dir: &Path,
) -> Result<(SandboxedComponentWidget, BTreeMap<String, String>)> {
    let config_values = load_widget_config(configs_dir, &pkg.manifest);
    let init_kv = serialize_config_kv(&config_values);
    let cache_key = format!(
        "{}@{}@{}",
        pkg.id(),
        pkg.version(),
        pkg.cwasm_path.display()
    );
    let cwasm_path = pkg.cwasm_path.clone();
    let mut sandbox = wasm_host
        .instantiate_precompiled_cached(&cache_key, pkg.manifest.clone(), move || {
            fs::read(&cwasm_path).map_err(|e| {
                RuntimeError::WasmEngine(format!("read {}: {e}", cwasm_path.display()))
            })
        })
        .with_context(|| {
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

/// 決定目前應啟用的套件與尺寸清單（若 `enabled_widgets` 為空則預設啟用全部已探索套件）。
fn resolve_active_packages(
    registry: &PackageRegistry,
    persisted: &PersistedLayout,
) -> Vec<(InstalledWidgetPackage, WidgetSize)> {
    let mut out = Vec::new();
    if persisted.enabled_widgets.is_empty() {
        for pkg in registry.all() {
            let size = persisted
                .widget_sizes
                .get(pkg.id())
                .copied()
                .filter(|s| pkg.manifest.widget.sizes.contains(s))
                .unwrap_or(pkg.manifest.widget.default_size);
            out.push((pkg.clone(), size));
        }
    } else {
        for entry_key in &persisted.enabled_widgets {
            // 相容舊版以 stem 紀錄的佈局檔，優先精準比對 widget.id
            let matched = registry.get(entry_key).or_else(|| {
                let norm = entry_key.replace('_', "-");
                registry
                    .all()
                    .into_iter()
                    .find(|p| p.id().ends_with(norm.trim_start_matches("widget-")))
            });
            if let Some(pkg) = matched {
                if !out
                    .iter()
                    .any(|(existing, _): &(InstalledWidgetPackage, WidgetSize)| {
                        existing.id() == pkg.id()
                    })
                {
                    let size = persisted
                        .widget_sizes
                        .get(pkg.id())
                        .copied()
                        .filter(|s| pkg.manifest.widget.sizes.contains(s))
                        .unwrap_or(pkg.manifest.widget.default_size);
                    out.push((pkg.clone(), size));
                }
            }
        }
    }
    if out.is_empty() {
        if let Some(first) = registry.all().first() {
            out.push(((*first).clone(), first.manifest.widget.default_size));
        }
    }
    out
}

/// 依活躍套件清單動態計算所有需訂閱之遙測頻道並啟動背景工作執行緒。
fn spawn_telemetry_worker_for_widgets(widgets: &[ActiveWidget]) -> TelemetryWorker {
    let mut active_channels: Vec<TelemetryChannel> = Vec::new();
    for w in widgets {
        for perm in &w.pkg.manifest.permissions.telemetry {
            if let Some(ch) = TelemetryChannel::from_permission_name(perm) {
                if !active_channels.contains(&ch) {
                    active_channels.push(ch);
                }
            }
        }
    }
    let notify_hwnd = widgets.first().map(|w| w.window.hwnd().0 as isize);
    TelemetryWorker::spawn(TelemetryWorkerConfig {
        period_ms: 1000,
        tolerable_delay_ms: 50,
        channels: active_channels,
        notify_hwnd,
    })
}

/// 實機桌面宿主主迴圈（純 API 框架 + 動態獨立套件熱重載 + macOS 毛玻璃管理中心）。
#[allow(clippy::too_many_lines)]
fn run_live_desktop_host(
    opts: &CliOptions,
    mut registry: PackageRegistry,
    process_started: Instant,
) -> Result<()> {
    enable_per_monitor_dpi_v2();

    let shell = match locate_desktop_shell() {
        Ok(handles) => Some(handles),
        Err(err) => {
            tracing::warn!(error = %err, "找不到桌面宿主視窗，將以無桌面 Owner 模式建立小工具視窗");
            None
        }
    };

    let mut monitors = enumerate_monitors();
    let primary_area = monitors
        .first()
        .map_or_else(primary_monitor_work_area, |m| m.work_area);
    let mut monitor_fp = compute_topology_fingerprint(&monitors);

    let layout_path = default_layout_path();
    let configs_dir = default_widget_configs_dir();
    let user_packages_dir = default_user_packages_dir();
    let mut persisted = load_layout(&layout_path);
    let mut active_theme = opts.theme_explicit.unwrap_or(persisted.theme);
    let mut locked = persisted.locked;
    let mut hidden_all = false;

    let mut tray = SystemTrayHost::create(locked, active_theme).ok();

    let mut gpu = SharedGpuDevice::new()?;
    let mut wallpaper = if opts.backdrop == BackdropMode::SelfBlurredWallpaper {
        WallpaperBlurCache::try_build_from_desktop(
            &gpu,
            u32::try_from(primary_area.width).unwrap_or(1920),
            u32::try_from(primary_area.height).unwrap_or(1080),
            28.0,
        )
        .ok()
        .flatten()
    } else {
        None
    };

    let wasm_host = WasmComponentHost::new(SandboxLimits::default())?;
    let mut active_specs = resolve_active_packages(&registry, &persisted);
    let saved_placements = persisted
        .monitor_layouts
        .get(&monitor_fp)
        .map(Vec::as_slice);

    let mut desktop_icons = enumerate_desktop_icon_rects(shell);
    let mut last_icon_fp = desktop_icon_fingerprint(&desktop_icons);
    let mut last_icon_poll = Instant::now();

    let mut widgets = spawn_widgets(
        &gpu,
        &wasm_host,
        &active_specs,
        shell.map(|s| s.def_view_host),
        &monitors,
        &desktop_icons,
        opts,
        saved_placements,
        &configs_dir,
    )?;
    for w in &mut widgets {
        w.window.set_locked(locked);
    }
    sync_all_widget_exclusions(&mut widgets, &desktop_icons);

    // 先完成首幀繪製與單次全域 Commit()，再啟動背景遙測執行緒
    let mut paint_resources = PaintResourceCache::new(&gpu);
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

    let cold_start_ms = process_started.elapsed().as_secs_f64() * 1000.0;
    let mut worker = spawn_telemetry_worker_for_widgets(&widgets);

    tracing::info!(
        cold_start_ms,
        os_build = shell.map_or(0, |s| s.os_build),
        monitors = monitors.len(),
        packages = registry.len(),
        active_widgets = widgets.len(),
        theme = ?active_theme,
        "DeskKit framework active with independent WASM AOT widget packages"
    );

    let deadline = opts
        .duration_secs
        .map(|s| Instant::now() + Duration::from_secs(s));
    let mut last_suspended = false;

    loop {
        if let Some(end) = deadline {
            if Instant::now() >= end {
                break;
            }
        }

        let any_animating = widgets
            .iter()
            .any(|w| w.animator.is_animating() || w.glide.is_some());
        if any_animating {
            // 僅於主動動畫／彈簧滑移期間鎖定 DWM VSync（60/120/144Hz 零抖動絲滑幀步調）
            wait_for_dwm_vsync();
        } else {
            let wait_ms = deadline.map_or(1000, |end| {
                u32::try_from(end.saturating_duration_since(Instant::now()).as_millis())
                    .unwrap_or(500)
                    .min(1000)
            });
            wait_for_ui_event(wait_ms);
        }

        let mut got_telemetry = false;
        if !pump_pending_messages(WM_APP_TELEMETRY, &mut got_telemetry) {
            break;
        }

        // 0. 處理系統匣與 macOS 管理中心（動態獨立小工具設定 + 套件獨立安裝/升級/移除）
        let mut quit_requested = false;
        if let Some(ref mut tray_host) = tray {
            for cmd in tray_host.drain_commands() {
                match cmd {
                    TrayCommand::OpenManager => {
                        monitors = enumerate_monitors();
                        let latest_snap = worker.latest_snapshot();
                        let center_input = build_manager_input(
                            &registry,
                            &widgets,
                            &persisted,
                            &configs_dir,
                            active_theme,
                            locked,
                            hidden_all,
                            &monitors,
                            &latest_snap,
                        );
                        let mut prompt_cb = |title: &str| show_note_input_dialog(title);
                        let mut folder_cb = pick_package_folder_dialog;
                        let mut live_cb = |res: &ManagerCenterResult| {
                            // A. 獨立安裝/升級或移除套件並重新探索註冊表
                            let mut packages_reloaded = false;
                            if let Some(ref pkg_dir) = res.install_package_dir {
                                match install_or_upgrade_package(pkg_dir, &user_packages_dir, false)
                                {
                                    Ok(out) => {
                                        tracing::info!(
                                            id = %out.widget_id,
                                            version = %out.new_version,
                                            prev = ?out.previous_version,
                                            "獨立小工具套件即時安裝/升級成功"
                                        );
                                        packages_reloaded = true;
                                    }
                                    Err(err) => {
                                        tracing::warn!(error = %err, "獨立小工具套件安裝/升級失敗");
                                    }
                                }
                            }
                            for un_id in &res.uninstall_widget_ids {
                                if uninstall_package(un_id, &user_packages_dir).unwrap_or(false) {
                                    tracing::info!(id = %un_id, "已即時移除使用者獨立套件");
                                    packages_reloaded = true;
                                }
                            }
                            if packages_reloaded {
                                let dirs =
                                    resolve_package_search_dirs(opts.packages_dir.as_deref());
                                registry = PackageRegistry::discover(&dirs);
                            }

                            // B. 即時寫入各小工具獨立設定檔（configs/<widget-id>.toml）
                            active_theme = res.theme;
                            locked = res.locked;
                            hidden_all = res.hidden_all;
                            persisted.theme = active_theme;
                            persisted.locked = locked;
                            persisted.enabled_widgets.clear();
                            for wu in &res.widgets {
                                if wu.enabled {
                                    persisted.enabled_widgets.push(wu.widget_id.clone());
                                }
                                persisted
                                    .widget_sizes
                                    .insert(wu.widget_id.clone(), wu.selected_size);
                                let _ = save_widget_config(
                                    &configs_dir,
                                    &wu.widget_id,
                                    &wu.config_values,
                                );
                            }

                            // C. 若啟用清單、卡片尺寸或套件版本改變，立即熱重載實例
                            let next_specs = resolve_active_packages(&registry, &persisted);
                            let specs_changed = packages_reloaded
                                || next_specs.len() != active_specs.len()
                                || next_specs.iter().zip(&active_specs).any(|(a, b)| {
                                    a.0.id() != b.0.id()
                                        || a.0.version() != b.0.version()
                                        || a.1 != b.1
                                });

                            if specs_changed {
                                active_specs = next_specs;
                                let saved = persisted
                                    .monitor_layouts
                                    .get(&monitor_fp)
                                    .map(Vec::as_slice);
                                let prev_widgets = std::mem::take(&mut widgets);
                                widgets = reconcile_widgets_live(
                                    prev_widgets,
                                    &gpu,
                                    &wasm_host,
                                    &active_specs,
                                    shell.map(|s| s.def_view_host),
                                    &monitors,
                                    &desktop_icons,
                                    opts,
                                    saved,
                                    &configs_dir,
                                );
                                sync_all_widget_exclusions(&mut widgets, &desktop_icons);
                                worker = spawn_telemetry_worker_for_widgets(&widgets);
                                let ts_now = current_unix_ms();
                                let snap = worker.latest_snapshot();
                                for w in &mut widgets {
                                    if w.uses_wakeup_timer() {
                                        let _ = w.sandbox.on_wakeup(ts_now);
                                    }
                                    let _ = w.sandbox.on_telemetry(&snap);
                                }
                            } else {
                                for w in &mut widgets {
                                    let mut fresh =
                                        load_widget_config(&configs_dir, &w.pkg.manifest);
                                    // 保留執行期動態注入之音訊輸出裝置狀態
                                    if let Some(prev_audio) =
                                        w.config_values.get("audio_devices_state")
                                    {
                                        fresh.insert(
                                            "audio_devices_state".to_string(),
                                            prev_audio.clone(),
                                        );
                                    }
                                    let kv = serialize_config_kv(&fresh);
                                    let _ = w.sandbox.on_config_changed(&kv);
                                    w.config_values = fresh;
                                }
                            }

                            // D. 立即執行小工具專屬動作
                            dispatch_manager_actions(
                                &mut widgets,
                                &res.triggered_actions,
                                &configs_dir,
                            );

                            for w in &mut widgets {
                                w.window.set_locked(locked);
                                if hidden_all {
                                    w.window.hide();
                                } else {
                                    w.window.show_no_activate();
                                }
                                // 模態管理視窗開啟期間不會執行主迴圈淡入補間，確保每張卡片皆以完全不透明 1.0 即刻繪製
                                w.animator.snap_to_full_opacity();
                                w.diff_cache = FrameDiffCache::default();
                                w.dirty = true;
                            }
                            worker.set_suspended(hidden_all);

                            if res.reset_layout {
                                desktop_icons = enumerate_desktop_icon_rects(shell);
                                last_icon_fp = desktop_icon_fingerprint(&desktop_icons);
                                relayout_widgets_multi_monitor(
                                    &gpu,
                                    &mut widgets,
                                    &monitors,
                                    &desktop_icons,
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
                            // 立即將變更繪製提交至桌面（管理中心無須關閉即刻所見即所得）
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
                        };

                        let callbacks = ManagerHostCallbacks {
                            prompt_text: &mut prompt_cb,
                            pick_package_folder: &mut folder_cb,
                            on_live_change: &mut live_cb,
                        };
                        let _ =
                            show_manager_center(&gpu, wallpaper.as_ref(), &center_input, callbacks);
                    }
                    TrayCommand::ToggleHideAll => {
                        hidden_all = !hidden_all;
                        for w in &widgets {
                            if hidden_all {
                                w.window.hide();
                            } else {
                                w.window.show_no_activate();
                            }
                        }
                        worker.set_suspended(hidden_all);
                    }
                    TrayCommand::ToggleLockLayout => {
                        locked = !locked;
                        for w in &mut widgets {
                            w.window.set_locked(locked);
                        }
                        persisted.locked = locked;
                        let _ = save_layout_atomic(&layout_path, &persisted);
                    }
                    TrayCommand::SetTheme(next_theme) => {
                        active_theme = next_theme;
                        persisted.theme = next_theme;
                        for w in &mut widgets {
                            w.diff_cache = FrameDiffCache::default();
                            w.dirty = true;
                        }
                        let _ = save_layout_atomic(&layout_path, &persisted);
                    }
                    TrayCommand::ResetLayout => {
                        monitors = enumerate_monitors();
                        monitor_fp = compute_topology_fingerprint(&monitors);
                        desktop_icons = enumerate_desktop_icon_rects(shell);
                        last_icon_fp = desktop_icon_fingerprint(&desktop_icons);
                        relayout_widgets_multi_monitor(
                            &gpu,
                            &mut widgets,
                            &monitors,
                            &desktop_icons,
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
                    TrayCommand::DisplayTopologyChanged => {
                        monitors = enumerate_monitors();
                        monitor_fp = compute_topology_fingerprint(&monitors);
                        desktop_icons = enumerate_desktop_icon_rects(shell);
                        last_icon_fp = desktop_icon_fingerprint(&desktop_icons);
                        adapt_widgets_to_monitors(&gpu, &mut widgets, &monitors, &desktop_icons);
                        sync_all_widget_exclusions(&mut widgets, &desktop_icons);
                        persist_widget_positions(
                            &layout_path,
                            &mut persisted,
                            &monitor_fp,
                            &widgets,
                            &monitors,
                        );
                    }
                    TrayCommand::ExplorerRestarted => {
                        if let Ok(re_shell) = locate_desktop_shell() {
                            for w in &widgets {
                                w.window.reattach_desktop_owner(re_shell.def_view_host);
                            }
                        }
                    }
                    TrayCommand::Quit => quit_requested = true,
                }
            }
            tray_host.sync_menu_state(hidden_all, locked, active_theme);
        }
        if quit_requested {
            break;
        }
        if hidden_all {
            continue;
        }

        // 檢查全螢幕 / 鎖定暫停
        let global_pause = query_fullscreen_pause_state();
        let should_suspend = global_pause.should_suspend();
        if should_suspend != last_suspended {
            worker.set_suspended(should_suspend);
            last_suspended = should_suspend;
        }
        if should_suspend {
            continue;
        }

        let batch = if got_telemetry {
            Some(worker.latest_snapshot())
        } else {
            None
        };
        let ts = current_unix_ms();

        // 1. 若有小工具剛開始拖移，立即刷新最新桌面圖示與其他小工具邊界作為即時防碰撞禁區
        let mut any_drag_started = false;
        for w in &mut widgets {
            if w.window.take_drag_started() {
                w.glide = None;
                any_drag_started = true;
            }
        }
        if any_drag_started {
            desktop_icons = enumerate_desktop_icon_rects(shell);
            last_icon_fp = desktop_icon_fingerprint(&desktop_icons);
            sync_all_widget_exclusions(&mut widgets, &desktop_icons);
        }

        // 2. 處理拖移放開後的多螢幕 DPI 適配、桌面圖示避讓與零重繪彈簧磁吸滑移
        let mut any_drag_snapped = false;
        let current_rects: Vec<RectI32> = widgets.iter().map(|w| w.window.screen_rect()).collect();
        for idx in 0..widgets.len() {
            if widgets[idx].window.take_drag_finished() {
                if !any_drag_snapped {
                    desktop_icons = enumerate_desktop_icon_rects(shell);
                    last_icon_fp = desktop_icon_fingerprint(&desktop_icons);
                }
                any_drag_snapped = true;
                let drag_end = current_rects[idx];
                let others: Vec<RectI32> = current_rects
                    .iter()
                    .enumerate()
                    .filter_map(|(j, &r)| (j != idx).then_some(r))
                    .collect();
                let target_mon = find_monitor_for_rect(&monitors, drag_end)
                    .or_else(|| monitors.first())
                    .cloned();
                if let Some(mon) = target_mon {
                    let mon_grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
                    let candidate = mon_grid.snap_to_work_area(
                        drag_end.x,
                        drag_end.y,
                        widgets[idx].size,
                        mon.work_area,
                    );
                    let blocked = others.iter().any(|r| r.intersects(candidate))
                        || desktop_icons.iter().any(|ic| ic.intersects(candidate));
                    let snapped = if blocked {
                        mon_grid
                            .find_nearest_non_overlapping_slot(
                                drag_end.x,
                                drag_end.y,
                                widgets[idx].size,
                                mon.work_area,
                                &others,
                                &desktop_icons,
                            )
                            .unwrap_or(candidate)
                    } else {
                        candidate
                    };
                    let size_changed =
                        snapped.width != drag_end.width || snapped.height != drag_end.height;
                    widgets[idx].window.set_dpi(mon.dpi);
                    let (throw_x, throw_y) = widgets[idx].window.take_drag_release_velocity();
                    if size_changed {
                        widgets[idx].glide = None;
                        widgets[idx].window.move_to(snapped);
                        let _ = widgets[idx].surface.resize(
                            &gpu,
                            u32::try_from(snapped.width).unwrap_or(1),
                            u32::try_from(snapped.height).unwrap_or(1),
                        );
                        widgets[idx].dirty = true;
                    } else if let Some(glide) =
                        WindowGlide::start_with_velocity(drag_end, snapped, throw_x, throw_y)
                    {
                        widgets[idx].glide = Some(glide);
                    } else {
                        widgets[idx].window.move_to(snapped);
                    }
                    widgets[idx].monitor = monitor_id_for_window(widgets[idx].window.hwnd());
                    widgets[idx].monitor_device = mon.device_name;
                }
            }
        }
        if any_drag_snapped {
            sync_all_widget_exclusions(&mut widgets, &desktop_icons);
            persist_widget_positions(
                &layout_path,
                &mut persisted,
                &monitor_fp,
                &widgets,
                &monitors,
            );
        }

        // 3. 推進零重繪彈簧滑移（純 DComp 視窗位移動畫，0% Direct2D CPU 重繪開銷）
        let frame_now = Instant::now();
        let mut any_glide_settled = false;
        for w in &mut widgets {
            if let Some(mut glide) = w.glide {
                let ((nx, ny), settled) = glide.step(frame_now);
                if settled {
                    w.window.move_to(glide.target);
                    w.glide = None;
                    any_glide_settled = true;
                } else {
                    w.window.glide_to_pos(nx, ny);
                    w.glide = Some(glide);
                }
            }
        }
        if any_glide_settled {
            sync_all_widget_exclusions(&mut widgets, &desktop_icons);
        }

        // 4. 低開銷背景桌面圖示變動守護（每 2.5 秒且完全靜止時檢查；若新增/排列圖示與小工具重疊則平滑閃避）
        let any_busy = widgets
            .iter()
            .any(|w| w.window.is_dragging() || w.glide.is_some());
        if !any_busy && last_icon_poll.elapsed() >= Duration::from_millis(2500) {
            last_icon_poll = Instant::now();
            let latest_icons = enumerate_desktop_icon_rects(shell);
            let fp = desktop_icon_fingerprint(&latest_icons);
            if fp != last_icon_fp {
                last_icon_fp = fp;
                desktop_icons = latest_icons;
                let moved =
                    dodge_overlapping_desktop_icons(&mut widgets, &monitors, &desktop_icons);
                sync_all_widget_exclusions(&mut widgets, &desktop_icons);
                if moved {
                    persist_widget_positions(
                        &layout_path,
                        &mut persisted,
                        &monitor_fp,
                        &widgets,
                        &monitors,
                    );
                }
            }
        }

        // 5. 每幀按 MonitorId 快取全螢幕檢查結果，避免多個小工具重複查詢 Win32 API
        let mut fullscreen_cache: Vec<(MonitorId, bool)> = Vec::with_capacity(monitors.len());
        for w in &mut widgets {
            if let Some(resize) = w.window.take_pending_resize() {
                let _ = w.surface.resize(&gpu, resize.width_px, resize.height_px);
                w.monitor = monitor_id_for_window(w.window.hwnd());
                w.dirty = true;
            }

            if let Some((cx, cy)) = w.window.take_last_click_dip() {
                if let Some(action_id) = hit_test_action(&w.last_primitives, cx, cy) {
                    if w.sandbox
                        .on_action(action_id, None)
                        .is_ok_and(|(dirty, _)| dirty)
                    {
                        w.dirty = true;
                    }
                    let host_actions = w.sandbox.take_host_actions();
                    dispatch_host_actions(w, &host_actions, &configs_dir);
                }
            }

            let mon_id = w.monitor;
            let covered = if let Some(&(_, c)) = fullscreen_cache.iter().find(|(m, _)| *m == mon_id)
            {
                c
            } else {
                let c = is_monitor_covered_by_fullscreen(mon_id);
                fullscreen_cache.push((mon_id, c));
                c
            };
            if covered {
                continue;
            }

            if let Some(ref b) = batch {
                if w.sandbox.on_telemetry(b).is_ok_and(|(dirty, _)| dirty) {
                    w.dirty = true;
                }
            }
            if w.uses_wakeup_timer() && w.sandbox.on_wakeup(ts).is_ok_and(|(dirty, _)| dirty) {
                w.dirty = true;
            }
        }

        dummy_w.clear();
        dummy_d.clear();
        if let Err(RenderError::DeviceLost(reason)) = render_dirty_widgets(
            &gpu,
            &mut paint_resources,
            &mut widgets,
            wallpaper.as_ref(),
            active_theme,
            ts,
            &mut dummy_w,
            &mut dummy_d,
        ) {
            tracing::warn!(reason = %reason, "偵測到 GPU 裝置遺失，開始重建所有表面");
            gpu = SharedGpuDevice::new()?;
            paint_resources = PaintResourceCache::new(&gpu);
            if opts.backdrop == BackdropMode::SelfBlurredWallpaper {
                wallpaper = WallpaperBlurCache::try_build_from_desktop(
                    &gpu,
                    u32::try_from(primary_area.width).unwrap_or(1920),
                    u32::try_from(primary_area.height).unwrap_or(1080),
                    28.0,
                )
                .ok()
                .flatten();
            }
            for w in &mut widgets {
                let r = w.window.screen_rect();
                w.surface = WidgetSurface::attach(
                    &gpu,
                    w.window.hwnd(),
                    u32::try_from(r.width).unwrap_or(1),
                    u32::try_from(r.height).unwrap_or(1),
                )?;
                w.diff_cache = FrameDiffCache::default();
                w.dirty = true;
            }
        }
    }

    drop(worker);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_manager_input(
    registry: &PackageRegistry,
    active_widgets: &[ActiveWidget],
    persisted: &PersistedLayout,
    configs_dir: &Path,
    theme: ThemeMode,
    locked: bool,
    hidden_all: bool,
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
                    format!("{} {chg}{}%", d.name, d.percent)
                })
                .collect();
            format!("無線週邊（{} 部）：{}", devs.len(), items.join(" · "))
        }
        _ => "無線週邊（BW-04b）：未偵測到回報電量的藍牙 / HID / XInput 裝置".to_string(),
    };

    let widgets: Vec<ManagerWidgetEntry> = registry
        .all()
        .into_iter()
        .map(|pkg| {
            let active = active_widgets.iter().find(|w| w.id() == pkg.id());
            let enabled = active.is_some();
            let selected_size = active
                .map(|w| w.size)
                .or_else(|| persisted.widget_sizes.get(pkg.id()).copied())
                .filter(|s| pkg.manifest.widget.sizes.contains(s))
                .unwrap_or(pkg.manifest.widget.default_size);
            let config_values = active.map_or_else(
                || load_widget_config(configs_dir, &pkg.manifest),
                |w| w.config_values.clone(),
            );
            ManagerWidgetEntry {
                manifest: pkg.manifest.clone(),
                source: pkg.source,
                enabled,
                selected_size,
                config_values,
            }
        })
        .collect();

    ManagerCenterInput {
        theme,
        locked,
        hidden_all,
        topology_summary: format_topology_summary(monitors),
        health_summary,
        wireless_summary,
        widgets,
    }
}

/// 執行管理中心中各小工具觸發的專屬動作並處理其 Host API 回呼。
fn dispatch_manager_actions(
    widgets: &mut [ActiveWidget],
    actions: &[ManagerActionTrigger],
    configs_dir: &Path,
) {
    for trigger in actions {
        if let Some(w) = widgets.iter_mut().find(|w| w.id() == trigger.widget_id) {
            let _ = w
                .sandbox
                .on_action(&trigger.action_id, trigger.payload.as_deref());
            let host_actions = w.sandbox.take_host_actions();
            dispatch_host_actions(w, &host_actions, configs_dir);
            w.dirty = true;
        }
    }
}

/// 處理所有 `audio/*` Core Audio 混音器與主音量 Host API 指令。
fn handle_audio_host_action(widget: &mut ActiveWidget, action_path: &str) -> bool {
    if let Some(params) = action_path.strip_prefix("audio/device-adjust?") {
        let (delta_str, dev_id) = params.split_once('|').unwrap_or((params, ""));
        let delta = delta_str.trim().parse::<i8>().unwrap_or(5);
        let id_opt = (!dev_id.trim().is_empty()).then_some(dev_id.trim());
        let _ = control_audio_device(id_opt, AudioControlCommand::AdjustVolumePercent(delta));
        sync_audio_devices_into_widget(widget);
        return true;
    }
    if let Some(dev_id) = action_path.strip_prefix("audio/device-mute?") {
        let id_opt = (!dev_id.trim().is_empty()).then_some(dev_id.trim());
        let _ = control_audio_device(id_opt, AudioControlCommand::ToggleMute);
        sync_audio_devices_into_widget(widget);
        return true;
    }
    if let Some(dev_id) = action_path.strip_prefix("audio/set-default?") {
        let _ = try_set_default_audio_device(dev_id.trim());
        sync_audio_devices_into_widget(widget);
        return true;
    }
    match action_path.trim() {
        "audio/mute" | "audio/toggle-mute" => {
            let _ = control_master_audio(AudioControlCommand::ToggleMute);
            sync_audio_devices_into_widget(widget);
            true
        }
        "audio/vol-down" => {
            let _ = control_master_audio(AudioControlCommand::AdjustVolumePercent(-10));
            sync_audio_devices_into_widget(widget);
            true
        }
        "audio/vol-up" => {
            let _ = control_master_audio(AudioControlCommand::AdjustVolumePercent(10));
            sync_audio_devices_into_widget(widget);
            true
        }
        "audio/refresh-devices" => {
            sync_audio_devices_into_widget(widget);
            true
        }
        _ => false,
    }
}

/// 通用 Host API 動作分派（主程式只實作標準 API，不耦合特定小工具程式碼）。
fn dispatch_host_actions(
    widget: &mut ActiveWidget,
    actions: &[HostActionRequest],
    configs_dir: &Path,
) {
    for req in actions {
        match req {
            HostActionRequest::ClipboardWrite(text) => {
                let _ = write_clipboard_text(text);
            }
            HostActionRequest::OpenUri(uri) => {
                if let Some(action_path) = uri.strip_prefix("deskkit-action://") {
                    if let Some(payload) = action_path.strip_prefix("notes/save\n") {
                        // 以該小工具自身獨立設定檔持久化筆記內容
                        widget
                            .config_values
                            .insert("notes_raw".to_string(), payload.to_string());
                        let _ = save_widget_config(configs_dir, widget.id(), &widget.config_values);
                        continue;
                    }
                    if handle_audio_host_action(widget, action_path) {
                        continue;
                    }
                    match action_path.trim() {
                        "power/lock" => {
                            let _ = lock_workstation();
                        }
                        "system/taskmgr" => {
                            let _ = open_task_manager();
                        }
                        "ai/sync" => {
                            if let Some(synced) = sync_local_ai_usage_json(configs_dir) {
                                for (k, v) in synced {
                                    widget.config_values.insert(k, v);
                                }
                                let _ = save_widget_config(
                                    configs_dir,
                                    widget.id(),
                                    &widget.config_values,
                                );
                                let kv = serialize_config_kv(&widget.config_values);
                                let _ = widget.sandbox.on_config_changed(&kv);
                                widget.dirty = true;
                            }
                        }
                        "devices/copy-report" => {
                            let devs = deskkit_telemetry::collect_wireless_batteries();
                            let report = if devs.is_empty() {
                                "DeskKit Wireless Device Report: 未偵測到回報電量的無線裝置"
                                    .to_string()
                            } else {
                                let lines: Vec<String> = devs
                                    .iter()
                                    .map(|d| {
                                        format!(
                                            "- {} [{:?}] {}% (charging={}, protocol={})",
                                            d.name, d.kind, d.percent, d.charging, d.protocol
                                        )
                                    })
                                    .collect();
                                format!("DeskKit Wireless Device Report:\n{}", lines.join("\n"))
                            };
                            let _ = write_clipboard_text(&report);
                        }
                        "notes/add" => {
                            if let Some(text) = show_note_input_dialog("新增待辦事項") {
                                if widget
                                    .sandbox
                                    .on_action("add_item", Some(&text))
                                    .is_ok_and(|(dirty, _)| dirty)
                                {
                                    widget.dirty = true;
                                }
                                let follow_up = widget.sandbox.take_host_actions();
                                dispatch_host_actions(widget, &follow_up, configs_dir);
                            }
                        }
                        _ => {}
                    }
                } else {
                    let _ = open_safe_external_uri(uri);
                }
            }
        }
    }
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
    let monitors = enumerate_monitors();
    let primary_area = monitors
        .first()
        .map_or_else(primary_monitor_work_area, |m| m.work_area);

    let gpu = SharedGpuDevice::new()?;
    let wallpaper = if opts.backdrop == BackdropMode::SelfBlurredWallpaper {
        WallpaperBlurCache::try_build_from_desktop(
            &gpu,
            u32::try_from(primary_area.width).unwrap_or(1920),
            u32::try_from(primary_area.height).unwrap_or(1080),
            28.0,
        )
        .ok()
        .flatten()
    } else {
        None
    };

    let wasm_host = WasmComponentHost::new(SandboxLimits::default())?;
    let all_pkgs = registry.all();
    let mut specs = Vec::with_capacity(opts.widget_count);
    for i in 0..opts.widget_count {
        let pkg = all_pkgs[i % all_pkgs.len()];
        specs.push((pkg.clone(), pkg.manifest.widget.default_size));
    }

    let configs_dir = default_widget_configs_dir();
    let bench_icons = enumerate_desktop_icon_rects(shell);
    let mut widgets = spawn_widgets(
        &gpu,
        &wasm_host,
        &specs,
        shell.map(|s| s.def_view_host),
        &monitors,
        &bench_icons,
        opts,
        None,
        &configs_dir,
    )?;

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
    for w in &widgets {
        w.window.show_no_activate();
    }
    let cold_start_ms = process_started.elapsed().as_secs_f64() * 1000.0;

    let worker = spawn_telemetry_worker_for_widgets(&widgets);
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
            Some(worker.latest_snapshot())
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
fn run_render_preview(registry: &PackageRegistry, out_dir: &Path) -> Result<()> {
    fs::create_dir_all(out_dir)?;
    let gpu = SharedGpuDevice::new().or_else(|_| SharedGpuDevice::new_warp())?;
    let mut offscreen = OffscreenRenderer::new(&gpu);
    let wasm_host = WasmComponentHost::new(SandboxLimits::default())?;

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
    ] {
        hub.subscribe(ch);
    }
    let now_ms = current_unix_ms();
    let live_batch = hub.tick(now_ms).clone();
    let configs_dir = default_widget_configs_dir();

    for pkg in registry.all() {
        let (mut sandbox, _) = load_package_sandbox(&wasm_host, pkg, &configs_dir)?;
        let mut sample_batch = live_batch.clone();
        if (pkg.id() == "com.deskkit.battery" || pkg.id() == "com.deskkit.device-battery")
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
                },
                WirelessDeviceBattery {
                    name: "Keychron K3 Pro".to_string(),
                    kind: WirelessDeviceKind::Keyboard,
                    percent: 54,
                    charging: true,
                    protocol: "Bluetooth".to_string(),
                },
                WirelessDeviceBattery {
                    name: "AirPods Pro".to_string(),
                    kind: WirelessDeviceKind::Headset,
                    percent: 12,
                    charging: false,
                    protocol: "BLE".to_string(),
                },
            ]);
        }
        if pkg.manifest.has_telemetry_permission("audio.volume") {
            let live_devs = enumerate_audio_output_devices();
            let state_str = if live_devs.len() >= 2 {
                serialize_audio_devices_state(&live_devs)
            } else {
                "d1|Realtek(R) Audio|82|0|1;d2|AirPods Pro|55|0|0;d3|DELL U2723QE|40|0|0"
                    .to_string()
            };
            let _ = sandbox.on_config_changed(&format!("audio_devices_state = {state_str}"));
        }
        for step in 0..12u64 {
            let mut sample = sample_batch.clone();
            if let Some(ref mut c) = sample.cpu {
                #[allow(clippy::cast_precision_loss)]
                let wave = ((step as f32) * 0.55).sin() * 14.0;
                c.total_utility_pct = (c.total_utility_pct + wave).clamp(5.0, 92.0);
            }
            if let Some(ref mut n) = sample.network {
                if n.rx_bytes_per_sec == 0 {
                    n.rx_bytes_per_sec = 1_200_000 + (step % 5) * 650_000;
                    n.tx_bytes_per_sec = 240_000 + (step % 4) * 140_000;
                }
            }
            let _ = sandbox.on_telemetry(&sample);
        }
        let _ = sandbox.on_wakeup(now_ms);

        let size = pkg.manifest.widget.default_size;
        let (w_dip, h_dip) = size.dip_dimensions();
        let (nodes, _) = sandbox.on_render(ComponentFrameContext {
            size,
            width_dip: w_dip,
            height_dip: h_dip,
            dpi_scale: 1.5,
            theme: ThemeMode::Dark,
            accent_rgba: 0x0A84_FFFF,
            timestamp_ms: now_ms,
        })?;
        let packet = RenderPacket {
            width_dip: w_dip,
            height_dip: h_dip,
            dpi_scale: 1.5,
            theme: ThemeMode::Dark,
            screen_origin_px: (1200, 120),
            nodes,
            opacity: 1.0,
            hovered_action: None,
        };
        let frame = offscreen.render_to_frame(&gpu, &packet, None)?;
        let safe_name = pkg.id().replace('.', "_");
        let path = out_dir.join(format!("{safe_name}.png"));
        frame.save_png(&path)?;
        println!(
            "[PREVIEW] 已輸出 {} v{} -> {} ({}x{} px @ 150% DPI)",
            pkg.id(),
            pkg.version(),
            path.display(),
            frame.width_px,
            frame.height_px
        );
    }

    // 輸出新版「每小工具獨立設定」macOS 管理中心截圖（外觀、套件管理 + 3 個代表性小工具獨立設定頁）
    let preview_monitors = enumerate_monitors();
    let health = sample_process_health();
    #[allow(clippy::cast_precision_loss)]
    let priv_mib = (health.private_bytes as f64) / (1024.0 * 1024.0);
    let mgr_widgets: Vec<ManagerWidgetEntry> = registry
        .all()
        .into_iter()
        .map(|pkg| ManagerWidgetEntry {
            manifest: pkg.manifest.clone(),
            source: pkg.source,
            enabled: true,
            selected_size: pkg.manifest.widget.default_size,
            config_values: load_widget_config(&configs_dir, &pkg.manifest),
        })
        .collect();
    let mgr_input = ManagerCenterInput {
        theme: ThemeMode::Dark,
        locked: false,
        hidden_all: false,
        topology_summary: format_topology_summary(&preview_monitors),
        health_summary: format!(
            "Handles: {} · GDI: {} · USER: {} · 記憶體: {priv_mib:.1} MiB（健康）",
            health.handle_count, health.gdi_objects, health.user_objects
        ),
        wireless_summary: "無線週邊（2 部）：MX Master 3S 78% · AirPods Pro 12%".to_string(),
        widgets: mgr_widgets,
    };

    let tabs_to_render: Vec<(usize, String)> = vec![
        (0, "manager_tab0_appearance".to_string()),
        (1, "manager_tab1_packages".to_string()),
        (2, "manager_widget0_detail".to_string()),
        (3, "manager_widget1_detail".to_string()),
        (4, "manager_widget2_detail".to_string()),
        (5, "manager_widget3_detail".to_string()),
    ];
    for (tab_idx, name) in tabs_to_render {
        if tab_idx >= 2 + mgr_input.widgets.len() {
            continue;
        }
        let path = out_dir.join(format!("{name}.png"));
        render_manager_preview_png(&gpu, &mgr_input, tab_idx, 1.5, &path)?;
        println!(
            "[PREVIEW] 已輸出 {} (分頁 {} @ 150% DPI)",
            path.display(),
            tab_idx
        );
    }

    Ok(())
}

/// 無頭端對端套件與沙盒管線自檢（`--dry-run`）。
fn run_headless_pipeline_check(registry: &PackageRegistry) -> Result<()> {
    let wasm_host = WasmComponentHost::new(SandboxLimits::default())?;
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
    ] {
        hub.subscribe(ch);
    }
    let now_ms = current_unix_ms();
    let snap = hub.tick(now_ms).clone();

    let mut checked = 0usize;
    for pkg in registry.all() {
        let (mut sandbox, _) = load_package_sandbox(&wasm_host, pkg, &configs_dir)?;
        let _ = sandbox.on_telemetry(&snap);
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
        checked += 1;
    }
    println!("[OK] DeskKit 純框架無頭自檢完成：已動態載入並驗證 {checked} 個獨立小工具套件。");
    Ok(())
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn spawn_widgets(
    gpu: &SharedGpuDevice,
    wasm_host: &WasmComponentHost,
    specs: &[(InstalledWidgetPackage, WidgetSize)],
    desktop_owner: Option<Win32Hwnd>,
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
    opts: &CliOptions,
    saved_placements: Option<&[WidgetPlacement]>,
    configs_dir: &Path,
) -> Result<Vec<ActiveWidget>> {
    let mut occupied: Vec<RectI32> = Vec::with_capacity(specs.len());
    let mut widgets = Vec::with_capacity(specs.len());

    let fallback_mon = MonitorDescriptor {
        id: MonitorId(0),
        device_name: String::new(),
        is_primary: true,
        bounds: primary_monitor_work_area(),
        work_area: primary_monitor_work_area(),
        dpi: 96,
        dpi_scale: 1.0,
    };

    for (pkg, size) in specs {
        let (chosen_mon, rect) = if let Some(saved) =
            saved_placements.and_then(|list| list.iter().find(|p| p.stem == pkg.id()))
        {
            let mon = monitors
                .iter()
                .find(|m| !saved.monitor_device.is_empty() && m.device_name == saved.monitor_device)
                .or_else(|| monitors.first())
                .unwrap_or(&fallback_mon);
            let grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
            let candidate =
                grid.grid_coords_to_rect(saved.grid_col, saved.grid_row, *size, mon.work_area);
            let blocked = occupied.iter().any(|o| o.intersects(candidate))
                || desktop_icons.iter().any(|ic| ic.intersects(candidate));
            let r = if blocked {
                grid.find_nearest_non_overlapping_slot(
                    candidate.x,
                    candidate.y,
                    *size,
                    mon.work_area,
                    &occupied,
                    desktop_icons,
                )
                .unwrap_or(candidate)
            } else {
                candidate
            };
            (mon, r)
        } else {
            let mut placed: Option<(&MonitorDescriptor, RectI32)> = None;
            for mon in monitors {
                let grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
                if let Some(r) =
                    grid.find_non_overlapping_slot(*size, mon.work_area, &occupied, desktop_icons)
                {
                    placed = Some((mon, r));
                    break;
                }
            }
            if let Some(p) = placed {
                p
            } else {
                let mon = monitors.first().unwrap_or(&fallback_mon);
                let grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
                let (w_px, h_px) = grid.widget_pixel_size(*size);
                let raw = RectI32::new(
                    mon.work_area.x + grid.margin_px,
                    mon.work_area.y + grid.margin_px,
                    w_px,
                    h_px,
                );
                (
                    mon,
                    grid.snap_to_work_area(raw.x, raw.y, *size, mon.work_area),
                )
            }
        };
        occupied.push(rect);

        let mut window = WidgetWindow::create(WidgetWindowConfig {
            bounds: rect,
            desktop_owner,
            use_direct_composition: true,
            pin_to_bottom: true,
            backdrop_mode: opts.backdrop,
        })?;
        window.set_dpi(chosen_mon.dpi);
        let surface = WidgetSurface::attach(
            gpu,
            window.hwnd(),
            u32::try_from(rect.width).unwrap_or(1),
            u32::try_from(rect.height).unwrap_or(1),
        )?;
        let (mut sandbox, mut config_values) = load_package_sandbox(wasm_host, pkg, configs_dir)?;
        if pkg.manifest.has_telemetry_permission("audio.volume") {
            let devs = enumerate_audio_output_devices();
            if !devs.is_empty() {
                config_values.insert(
                    "audio_devices_state".to_string(),
                    serialize_audio_devices_state(&devs),
                );
                let kv = serialize_config_kv(&config_values);
                let _ = sandbox.on_config_changed(&kv);
            }
        }
        let monitor = monitor_id_for_window(window.hwnd());

        widgets.push(ActiveWidget {
            pkg: pkg.clone(),
            size: *size,
            config_values,
            window,
            surface,
            sandbox,
            diff_cache: FrameDiffCache::default(),
            animator: WidgetAnimator::new_with_entrance(!opts.benchmark),
            glide: None,
            last_nodes: Vec::new(),
            last_primitives: Vec::new(),
            monitor,
            monitor_device: chosen_mon.device_name.clone(),
            dirty: true,
        });
    }
    Ok(widgets)
}

/// 管理中心即時增刪或調整尺寸時的增量差異更新：
/// 保留未變動的小工具實例（零重建、零閃爍、不丟失計時器與歷史走勢，且完全不透明），
/// 僅銷毀關閉的卡片並以 `fade_in = false` 建立新啟用／變更尺寸／升級版本的卡片。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn reconcile_widgets_live(
    existing: Vec<ActiveWidget>,
    gpu: &SharedGpuDevice,
    wasm_host: &WasmComponentHost,
    specs: &[(InstalledWidgetPackage, WidgetSize)],
    desktop_owner: Option<Win32Hwnd>,
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
    opts: &CliOptions,
    saved_placements: Option<&[WidgetPlacement]>,
    configs_dir: &Path,
) -> Vec<ActiveWidget> {
    let mut reusable: BTreeMap<String, ActiveWidget> = existing
        .into_iter()
        .map(|w| (w.pkg.id().to_string(), w))
        .collect();

    let mut occupied: Vec<RectI32> = Vec::with_capacity(specs.len());
    let mut kept_flags: Vec<Option<ActiveWidget>> = Vec::with_capacity(specs.len());

    for (pkg, size) in specs {
        let can_reuse = reusable
            .get(pkg.id())
            .is_some_and(|w| w.pkg.version() == pkg.version() && w.size == *size);
        if can_reuse {
            if let Some(mut w) = reusable.remove(pkg.id()) {
                let mut fresh = load_widget_config(configs_dir, &w.pkg.manifest);
                if let Some(prev_audio) = w.config_values.get("audio_devices_state") {
                    fresh.insert("audio_devices_state".to_string(), prev_audio.clone());
                }
                let kv = serialize_config_kv(&fresh);
                let _ = w.sandbox.on_config_changed(&kv);
                w.config_values = fresh;
                w.animator.snap_to_full_opacity();
                occupied.push(w.window.screen_rect());
                kept_flags.push(Some(w));
                continue;
            }
        }
        kept_flags.push(None);
    }

    // 明確提前釋放已關閉或即將重建的舊視窗，釋放其原本佔用之網格與 DComp 資源
    drop(reusable);

    let fallback_mon = MonitorDescriptor {
        id: MonitorId(0),
        device_name: String::new(),
        is_primary: true,
        bounds: primary_monitor_work_area(),
        work_area: primary_monitor_work_area(),
        dpi: 96,
        dpi_scale: 1.0,
    };

    let mut result = Vec::with_capacity(specs.len());
    for ((pkg, size), maybe_kept) in specs.iter().zip(kept_flags) {
        if let Some(w) = maybe_kept {
            result.push(w);
            continue;
        }
        let (chosen_mon, rect) = if let Some(saved) =
            saved_placements.and_then(|list| list.iter().find(|p| p.stem == pkg.id()))
        {
            let mon = monitors
                .iter()
                .find(|m| !saved.monitor_device.is_empty() && m.device_name == saved.monitor_device)
                .or_else(|| monitors.first())
                .unwrap_or(&fallback_mon);
            let grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
            let candidate =
                grid.grid_coords_to_rect(saved.grid_col, saved.grid_row, *size, mon.work_area);
            let blocked = occupied.iter().any(|o| o.intersects(candidate))
                || desktop_icons.iter().any(|ic| ic.intersects(candidate));
            let r = if blocked {
                grid.find_nearest_non_overlapping_slot(
                    candidate.x,
                    candidate.y,
                    *size,
                    mon.work_area,
                    &occupied,
                    desktop_icons,
                )
                .unwrap_or(candidate)
            } else {
                candidate
            };
            (mon, r)
        } else {
            let mut placed: Option<(&MonitorDescriptor, RectI32)> = None;
            for mon in monitors {
                let grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
                if let Some(r) =
                    grid.find_non_overlapping_slot(*size, mon.work_area, &occupied, desktop_icons)
                {
                    placed = Some((mon, r));
                    break;
                }
            }
            if let Some(p) = placed {
                p
            } else {
                let mon = monitors.first().unwrap_or(&fallback_mon);
                let grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
                let (w_px, h_px) = grid.widget_pixel_size(*size);
                let raw = RectI32::new(
                    mon.work_area.x + grid.margin_px,
                    mon.work_area.y + grid.margin_px,
                    w_px,
                    h_px,
                );
                (
                    mon,
                    grid.snap_to_work_area(raw.x, raw.y, *size, mon.work_area),
                )
            }
        };
        occupied.push(rect);

        let Ok(mut window) = WidgetWindow::create(WidgetWindowConfig {
            bounds: rect,
            desktop_owner,
            use_direct_composition: true,
            pin_to_bottom: true,
            backdrop_mode: opts.backdrop,
        }) else {
            continue;
        };
        window.set_dpi(chosen_mon.dpi);
        let Ok(surface) = WidgetSurface::attach(
            gpu,
            window.hwnd(),
            u32::try_from(rect.width).unwrap_or(1),
            u32::try_from(rect.height).unwrap_or(1),
        ) else {
            continue;
        };
        let Ok((mut sandbox, mut config_values)) =
            load_package_sandbox(wasm_host, pkg, configs_dir)
        else {
            continue;
        };
        if pkg.manifest.has_telemetry_permission("audio.volume") {
            let devs = enumerate_audio_output_devices();
            if !devs.is_empty() {
                config_values.insert(
                    "audio_devices_state".to_string(),
                    serialize_audio_devices_state(&devs),
                );
                let kv = serialize_config_kv(&config_values);
                let _ = sandbox.on_config_changed(&kv);
            }
        }
        let monitor = monitor_id_for_window(window.hwnd());
        result.push(ActiveWidget {
            pkg: pkg.clone(),
            size: *size,
            config_values,
            window,
            surface,
            sandbox,
            diff_cache: FrameDiffCache::default(),
            animator: WidgetAnimator::new_with_entrance(false),
            glide: None,
            last_nodes: Vec::new(),
            last_primitives: Vec::new(),
            monitor,
            monitor_device: chosen_mon.device_name.clone(),
            dirty: true,
        });
    }

    result
}

/// 同步更新所有小工具的即時拖移禁區（所有桌面圖示 + 其他小工具邊界），杜絕拖移時互相覆蓋。
fn sync_all_widget_exclusions(widgets: &mut [ActiveWidget], desktop_icons: &[RectI32]) {
    let rects: Vec<RectI32> = widgets
        .iter()
        .map(|w| w.glide.map_or_else(|| w.window.screen_rect(), |g| g.target))
        .collect();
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

/// 若桌面新增或自動排列圖示與任何小工具重疊，啟動零重繪彈簧滑移將該小工具平順移至最近無重疊網格。
fn dodge_overlapping_desktop_icons(
    widgets: &mut [ActiveWidget],
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
) -> bool {
    if desktop_icons.is_empty() {
        return false;
    }
    let mut moved = false;
    let mut rects: Vec<RectI32> = widgets.iter().map(|w| w.window.screen_rect()).collect();
    for idx in 0..widgets.len() {
        let cur = rects[idx];
        if !desktop_icons.iter().any(|ic| ic.intersects(cur)) {
            continue;
        }
        let others: Vec<RectI32> = rects
            .iter()
            .enumerate()
            .filter_map(|(j, &r)| (j != idx).then_some(r))
            .collect();
        let Some(mon) = find_monitor_for_rect(monitors, cur).or_else(|| monitors.first()) else {
            continue;
        };
        let grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
        if let Some(target) = grid.find_nearest_non_overlapping_slot(
            cur.x,
            cur.y,
            widgets[idx].size,
            mon.work_area,
            &others,
            desktop_icons,
        ) {
            rects[idx] = target;
            if let Some(glide) = WindowGlide::start(cur, target) {
                widgets[idx].glide = Some(glide);
            } else {
                widgets[idx].window.move_to(target);
            }
            moved = true;
        }
    }
    moved
}

/// 讀取系統最新音訊輸出端點清單並即時推送回小工具（供音量與混音器毫秒級同步硬體狀態）。
fn sync_audio_devices_into_widget(widget: &mut ActiveWidget) {
    let devs = enumerate_audio_output_devices();
    if !devs.is_empty() {
        widget.config_values.insert(
            "audio_devices_state".to_string(),
            serialize_audio_devices_state(&devs),
        );
        let kv = serialize_config_kv(&widget.config_values);
        let _ = widget.sandbox.on_config_changed(&kv);
        widget.dirty = true;
    }
}

/// 唯讀同步本機 AI 配額檔案（優先 `%LOCALAPPDATA%\DeskKit\ai-usage.json`，其次自動偵測 `.codexbar\usage.json`；
/// 零憑證存取、零外部網路呼叫、零額外相依）。
fn sync_local_ai_usage_json(configs_dir: &Path) -> Option<BTreeMap<String, String>> {
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(3);
    if let Some(base_dir) = configs_dir.parent() {
        candidates.push(base_dir.join("ai-usage.json"));
    }
    if let Ok(profile) = env::var("USERPROFILE") {
        candidates.push(PathBuf::from(profile).join(".codexbar").join("usage.json"));
    }
    if let Ok(local_app) = env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local_app).join("CodexBar").join("usage.json"));
    }
    let raw = candidates
        .into_iter()
        .find_map(|p| fs::read_to_string(p).ok())?;
    let mut out = BTreeMap::new();
    for key in [
        "codex_session",
        "codex_weekly",
        "claude_session",
        "claude_weekly",
        "cursor_session",
        "cursor_weekly",
        "copilot_session",
        "copilot_weekly",
        "gemini_session",
        "gemini_weekly",
        "claude_pct",
        "chatgpt_pct",
        "gemini_pct",
        "copilot_pct",
        "reset_hours",
    ] {
        let needle = format!("\"{key}\"");
        if let Some(pos) = raw.find(&needle) {
            let after_key = &raw[pos + needle.len()..];
            if let Some(colon) = after_key.find(':') {
                let digits: String = after_key[colon + 1..]
                    .trim_start()
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                if let Ok(num) = digits.parse::<u64>() {
                    out.insert(key.to_string(), num.min(100).to_string());
                }
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

fn relayout_widgets_multi_monitor(
    gpu: &SharedGpuDevice,
    widgets: &mut [ActiveWidget],
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
) {
    let mut occupied: Vec<RectI32> = Vec::with_capacity(widgets.len());
    for w in widgets.iter_mut() {
        let mut placed: Option<(&MonitorDescriptor, RectI32)> = None;
        for mon in monitors {
            let grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
            if let Some(slot) =
                grid.find_non_overlapping_slot(w.size, mon.work_area, &occupied, desktop_icons)
            {
                placed = Some((mon, slot));
                break;
            }
        }
        let Some((target_mon, slot)) = placed.or_else(|| {
            monitors.first().map(|mon| {
                let grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
                let raw = grid.snap_to_work_area(
                    mon.work_area.x + grid.margin_px,
                    mon.work_area.y + grid.margin_px,
                    w.size,
                    mon.work_area,
                );
                (mon, raw)
            })
        }) else {
            continue;
        };
        occupied.push(slot);
        let prev = w.window.screen_rect();
        w.window.set_dpi(target_mon.dpi);
        if slot.width != prev.width || slot.height != prev.height {
            w.glide = None;
            w.window.move_to(slot);
            let _ = w.surface.resize(
                gpu,
                u32::try_from(slot.width).unwrap_or(1),
                u32::try_from(slot.height).unwrap_or(1),
            );
            w.dirty = true;
        } else if let Some(glide) = WindowGlide::start(prev, slot) {
            w.glide = Some(glide);
        } else {
            w.window.move_to(slot);
        }
        w.monitor = monitor_id_for_window(w.window.hwnd());
        w.monitor_device.clone_from(&target_mon.device_name);
    }
}

fn adapt_widgets_to_monitors(
    gpu: &SharedGpuDevice,
    widgets: &mut [ActiveWidget],
    monitors: &[MonitorDescriptor],
    desktop_icons: &[RectI32],
) {
    let mut occupied: Vec<RectI32> = Vec::with_capacity(widgets.len());
    for w in widgets.iter_mut() {
        let cur = w.window.screen_rect();
        let target_mon = monitors
            .iter()
            .find(|m| !w.monitor_device.is_empty() && m.device_name == w.monitor_device)
            .or_else(|| find_monitor_for_rect(monitors, cur))
            .or_else(|| monitors.first());
        let Some(mon) = target_mon else {
            continue;
        };
        let grid = GridConfig::for_monitor(mon.work_area, mon.dpi_scale);
        let candidate = grid.snap_to_work_area(cur.x, cur.y, w.size, mon.work_area);
        let blocked = occupied.iter().any(|o| o.intersects(candidate))
            || desktop_icons.iter().any(|ic| ic.intersects(candidate));
        let snapped = if blocked {
            grid.find_nearest_non_overlapping_slot(
                cur.x,
                cur.y,
                w.size,
                mon.work_area,
                &occupied,
                desktop_icons,
            )
            .unwrap_or(candidate)
        } else {
            candidate
        };
        occupied.push(snapped);

        w.window.set_dpi(mon.dpi);
        if snapped.width != cur.width || snapped.height != cur.height {
            w.glide = None;
            w.window.move_to(snapped);
            let _ = w.surface.resize(
                gpu,
                u32::try_from(snapped.width).unwrap_or(1),
                u32::try_from(snapped.height).unwrap_or(1),
            );
            w.dirty = true;
        } else if let Some(glide) = WindowGlide::start(cur, snapped) {
            w.glide = Some(glide);
        } else {
            w.window.move_to(snapped);
        }
        w.monitor = monitor_id_for_window(w.window.hwnd());
        w.monitor_device.clone_from(&mon.device_name);
    }
}

fn persist_widget_positions(
    layout_path: &Path,
    persisted: &mut PersistedLayout,
    monitor_fp: &str,
    widgets: &[ActiveWidget],
    monitors: &[MonitorDescriptor],
) {
    let placements: Vec<WidgetPlacement> = widgets
        .iter()
        .map(|w| {
            let cur = w.glide.map_or_else(|| w.window.screen_rect(), |g| g.target);
            let mon = monitors
                .iter()
                .find(|m| !w.monitor_device.is_empty() && m.device_name == w.monitor_device)
                .or_else(|| find_monitor_for_rect(monitors, cur))
                .or_else(|| monitors.first());
            let (col, row, dev) = if let Some(m) = mon {
                let grid = GridConfig::for_monitor(m.work_area, m.dpi_scale);
                let (c, r) = grid.rect_to_grid_coords(cur, m.work_area);
                (c, r, m.device_name.clone())
            } else {
                (0, 0, w.monitor_device.clone())
            };
            WidgetPlacement {
                stem: w.id().to_string(),
                size: w.size,
                monitor_device: dev,
                grid_col: col,
                grid_row: row,
            }
        })
        .collect();
    persisted
        .monitor_layouts
        .insert(monitor_fp.to_string(), placements);
    let _ = save_layout_atomic(layout_path, persisted);
}

#[allow(clippy::too_many_arguments)]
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
    let now = Instant::now();

    for w in widgets.iter_mut() {
        let was_animating = w.animator.is_animating();
        if !w.dirty && !was_animating {
            continue;
        }
        let need_wasm = w.dirty || w.last_nodes.is_empty();
        w.dirty = false;

        let dpi_scale = w.window.dpi_scale();
        let (w_dip, h_dip) = w.size.dip_dimensions();
        if need_wasm {
            let (nodes, wasm_us) = match w.on_render(dpi_scale, theme, timestamp_ms) {
                Ok(res) => res,
                Err(err) => {
                    tracing::warn!(id = w.id(), error = %err, "小工具 on_render 失敗，略過本幀");
                    continue;
                }
            };
            wasm_us_out.push(wasm_us);

            let changed = w.diff_cache.needs_redraw_flat(&nodes, w_dip, h_dip);
            if !changed && !was_animating {
                continue;
            }
            w.last_nodes = nodes;
        }

        let animated_nodes = w.animator.apply_to_nodes(&w.last_nodes, now);
        let rect = w.window.screen_rect();
        let packet = RenderPacket {
            width_dip: w_dip,
            height_dip: h_dip,
            dpi_scale,
            theme,
            screen_origin_px: (rect.x, rect.y),
            nodes: animated_nodes,
            opacity: w.animator.opacity(),
            hovered_action: w.animator.hovered_action().map(ToOwned::to_owned),
        };

        let draw_started = Instant::now();
        let prims = w.surface.draw_frame(gpu, resources, &packet, wallpaper)?;
        let draw_us = u64::try_from(draw_started.elapsed().as_micros()).unwrap_or(0);
        draw_us_out.push(draw_us);
        w.last_primitives = prims;
        drawn += 1;
    }

    if drawn > 0 {
        gpu.commit()?;
    }
    Ok(drawn)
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
    use super::*;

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

    #[test]
    fn parses_debug_env_values() {
        assert!(is_truthy_env("1"));
        assert!(is_truthy_env("true"));
        assert!(is_truthy_env("DEBUG"));
        assert!(!is_truthy_env("0"));
        assert!(!is_truthy_env("false"));
    }
}
