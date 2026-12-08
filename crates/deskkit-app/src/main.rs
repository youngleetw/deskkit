//! DeskKit 主執行檔入口（單程序桌面宿主核心）。

#![forbid(unsafe_code)]

use std::env;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use deskkit_common::{ThemeMode, WidgetSize};
use deskkit_desktop::{
    GridConfig, RectI32, detect_flavor_from_build, query_fullscreen_pause_state,
    query_windows_build_number,
};
use deskkit_render::{FrameDiffCache, compute_layout};
use deskkit_runtime::{SandboxLimits, WasmSandboxRuntime};
use deskkit_sdk::{FrameContext, Widget};
use deskkit_telemetry::{TelemetryChannel, TelemetryHub, WindowsTelemetryProvider};
use tracing_subscriber::EnvFilter;
use widget_network_status::NetworkStatusWidget;
use widget_system_usage::SystemUsageWidget;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--dry-run") {
        run_headless_pipeline_check()?;
        return Ok(());
    }

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        "DeskKit host ready. Pass `--dry-run` for headless pipeline verification."
    );
    Ok(())
}

/// 無視窗端對端管線自檢（不開啟任何桌面 GUI，用於純程式碼層驗證核心閉環）。
fn run_headless_pipeline_check() -> Result<()> {
    let build = query_windows_build_number();
    let flavor = detect_flavor_from_build(build);
    let pause = query_fullscreen_pause_state();

    // 1. 初始化 WASM 沙盒引擎
    let _wasm_runtime = WasmSandboxRuntime::new(SandboxLimits::default())?;

    // 2. 初始化按需遙測匯流排並採集一幀
    let mut hub = TelemetryHub::new(WindowsTelemetryProvider::new());
    hub.subscribe(TelemetryChannel::CpuUtility);
    hub.subscribe(TelemetryChannel::MemorySummary);
    hub.subscribe(TelemetryChannel::NetworkThroughput);
    hub.subscribe(TelemetryChannel::BatteryStatus);

    let now_ms = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(0);
    let snapshot = hub.tick(now_ms).clone();

    // 3. 驅動兩個官方基礎小工具產出宣告式 UI 樹並計算 Taffy 排版與網格避讓
    let mut usage_widget = SystemUsageWidget::default();
    let mut net_widget = NetworkStatusWidget::default();
    let _ = usage_widget.on_telemetry(&snapshot);
    let _ = net_widget.on_telemetry(&snapshot);

    let usage_ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
    let net_ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
    let usage_ui = usage_widget.on_render(&usage_ctx);
    let net_ui = net_widget.on_render(&net_ctx);

    let usage_primitives = compute_layout(&usage_ui, usage_ctx.width_dip, usage_ctx.height_dip)?;
    let net_primitives = compute_layout(&net_ui, net_ctx.width_dip, net_ctx.height_dip)?;

    let mut diff_cache = FrameDiffCache::default();
    let first_draw = diff_cache.needs_redraw(&usage_ui, usage_ctx.width_dip, usage_ctx.height_dip);
    let second_draw = diff_cache.needs_redraw(&usage_ui, usage_ctx.width_dip, usage_ctx.height_dip);

    let grid = GridConfig::default();
    let work_area = RectI32::new(0, 0, 1920, 1040);
    let slot_a = grid.find_non_overlapping_slot(WidgetSize::Medium4x2, work_area, &[], &[]);

    tracing::info!(
        os_build = build,
        ?flavor,
        ?pause,
        mem_used_pct = snapshot.mem_used_pct,
        usage_primitives = usage_primitives.len(),
        net_primitives = net_primitives.len(),
        first_draw,
        second_draw,
        ?slot_a,
        "DeskKit headless Phase 0 pipeline verification succeeded"
    );

    Ok(())
}
