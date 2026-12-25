//! 電腦真的忙碌時，只看經過時間與算處理器時間的差別（預設略過；約一分鐘，會把處理器吃滿）。
//! 套件資料夾由環境變數 `DESKKIT_TEST_PACKAGE` 指定，內含 `manifest.toml` 與 `widget.cwasm`。
#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use deskkit_common::trust::sha256_hex;
use deskkit_common::{
    CpuSnapshot, MaskedTelemetryBatch, MemorySnapshot, ThemeMode, WidgetManifest, WidgetSize,
};
use deskkit_runtime::{ComponentFrameContext, SandboxLimits, WasmComponentHost};

/// 搶處理器的執行緒數與每一種規則量多久。
const RIVALS: usize = 400;
const RUN: Duration = Duration::from_secs(25);

#[test]
#[ignore = "需要 DESKKIT_TEST_PACKAGE，而且會把處理器吃滿"]
fn a_starved_ui_thread_does_not_break_the_system_monitor() {
    let dir = std::path::PathBuf::from(
        std::env::var("DESKKIT_TEST_PACKAGE").expect("DESKKIT_TEST_PACKAGE"),
    );
    let text = std::fs::read_to_string(dir.join("manifest.toml")).expect("manifest");
    let cwasm = std::fs::read(dir.join("widget.cwasm")).expect("cwasm");
    let batch = MaskedTelemetryBatch {
        timestamp_ms: 1,
        cpu: Some(CpuSnapshot {
            total_utility_pct: 100.0,
            frequency_mhz: 3000,
            logical_cores: 4,
        }),
        memory: Some(MemorySnapshot {
            used_bytes: 8 << 30,
            total_bytes: 16 << 30,
            available_bytes: 8 << 30,
            used_pct: 50.0,
        }),
        ..MaskedTelemetryBatch::default()
    };
    let (width_dip, height_dip) = WidgetSize::Large4x4.dip_dimensions();
    let measure = |by_cpu_time: bool| {
        let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
        if by_cpu_time {
            host.set_thread_cpu_clock(deskkit_desktop::thread_cpu_time);
        }
        let manifest = WidgetManifest::from_toml_str(&text).expect("manifest");
        let msha = sha256_hex(text.as_bytes());
        host.trust_artifact(&manifest.widget.id, &sha256_hex(&cwasm), &msha);
        let mut widget = host
            .instantiate_precompiled(manifest, &msha, &cwasm)
            .expect("load");
        let config = "mode = \"overview\"\nchart_style = \"rings\"\n";
        widget.on_init(config).expect("init");
        let (mut calls, mut faults, mut errors, mut held, mut longest) = (0, 0, 0, 0, 0);
        let started = Instant::now();
        while started.elapsed() < RUN {
            let _ = widget.on_telemetry(&batch);
            let call = Instant::now();
            let drawn = widget.on_render(ComponentFrameContext {
                size: WidgetSize::Large4x4,
                width_dip,
                height_dip,
                dpi_scale: 1.0,
                theme: ThemeMode::Dark,
                accent_rgba: 0,
                timestamp_ms: 1,
            });
            let took = call.elapsed();
            calls += 1;
            errors += usize::from(drawn.is_err());
            held += usize::from(took > Duration::from_millis(50));
            longest = longest.max(took.as_millis());
            // 每次都從乾淨的熔斷器開始，才數得到所有故障
            faults += widget
                .circuit_breaker()
                .faults_in_long_window_at(Instant::now());
            widget.reset_circuit_breaker();
        }
        println!(
            "by_cpu_time={by_cpu_time} calls={calls} over_50ms={held} longest_ms={longest} render_errors={errors} faults={faults} rebuilds={}",
            widget.rebuild_count()
        );
        (errors, faults)
    };
    let stop = AtomicBool::new(false);
    let (by_wall, by_cpu) = std::thread::scope(|scope| {
        for _ in 0..RIVALS {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
        }
        let results = (measure(false), measure(true));
        stop.store(true, Ordering::Relaxed);
        results
    });
    assert!(by_wall.1 > 0, "這次沒有重現延遲：{by_wall:?}");
    assert_eq!(by_cpu, (0, 0));
}
