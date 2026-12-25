//! 以打包好的系統監測套件重現「電腦忙碌時數字不見」（預設略過）。套件資料夾由環境變數
//! `DESKKIT_TEST_PACKAGE` 指定，內含 `manifest.toml` 與 `widget.cwasm`。
#![forbid(unsafe_code)]

use std::time::Duration;

use deskkit_common::trust::sha256_hex;
use deskkit_common::{
    CpuSnapshot, FlatNodeKind, FlatUiNode, MaskedTelemetryBatch, MemorySnapshot, PerformanceBatch,
    ThemeMode, WidgetManifest, WidgetSize,
};

use crate::{
    ComponentFrameContext, SandboxLimits, SandboxedComponentWidget, ThreadCpuClock,
    WasmComponentHost,
};

const USER_CARDS: [(&str, WidgetSize); 4] = [
    (
        "mode = \"overview\"\nchart_style = \"rings\"\n",
        WidgetSize::Large4x4,
    ),
    (
        "mode = \"overview\"\nchart_style = \"rings\"\n",
        WidgetSize::Medium4x2,
    ),
    (
        "mode = \"overview\"\nchart_style = \"rings\"\n",
        WidgetSize::Small2x2,
    ),
    ("mode = \"processes\"\n", WidgetSize::Medium4x2),
];

fn load(
    config: &str,
    clock: Option<ThreadCpuClock>,
) -> (WasmComponentHost, SandboxedComponentWidget) {
    let dir = std::path::PathBuf::from(
        std::env::var("DESKKIT_TEST_PACKAGE").expect("DESKKIT_TEST_PACKAGE"),
    );
    let text = std::fs::read_to_string(dir.join("manifest.toml")).expect("manifest");
    let manifest = WidgetManifest::from_toml_str(&text).expect("manifest");
    let cwasm = std::fs::read(dir.join("widget.cwasm")).expect("cwasm");
    let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
    if let Some(clock) = clock {
        host.set_thread_cpu_clock(clock);
    }
    let msha = sha256_hex(text.as_bytes());
    host.trust_artifact(&manifest.widget.id, &sha256_hex(&cwasm), &msha);
    let mut widget = host
        .instantiate_precompiled(manifest, &msha, &cwasm)
        .expect("load");
    widget.on_init(config).expect("init");
    (host, widget)
}

fn feed(widget: &mut SandboxedComponentWidget, beat: u64) -> Result<bool, crate::RuntimeError> {
    let batch = MaskedTelemetryBatch {
        timestamp_ms: 1_700_000_000_000 + beat * 1000,
        cpu: Some(CpuSnapshot {
            total_utility_pct: 40.0 + f32::from(u8::try_from(beat % 50).unwrap_or(0)),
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
    widget
        .on_telemetry_with_performance(&batch, &PerformanceBatch::default())
        .map(|(dirty, _)| dirty)
}

fn draw(
    widget: &mut SandboxedComponentWidget,
    size: WidgetSize,
    beat: u64,
) -> Result<Vec<FlatUiNode>, crate::RuntimeError> {
    let (width_dip, height_dip) = size.dip_dimensions();
    widget
        .on_render(ComponentFrameContext {
            size,
            width_dip,
            height_dip,
            dpi_scale: 1.0,
            theme: ThemeMode::Dark,
            accent_rgba: 0x0A84_FFFF,
            timestamp_ms: 1_700_000_000_000 + beat * 1000,
        })
        .map(|(nodes, _)| nodes)
}

/// 畫面上的文字（圓環的數值也算）。
fn texts(nodes: &[FlatUiNode]) -> Vec<String> {
    nodes
        .iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::Text { content, .. } => Some(content.clone()),
            FlatNodeKind::RingGauge { value_text, .. } => Some(value_text.clone()),
            _ => None,
        })
        .collect()
}

/// 一直在等處理器。
#[allow(clippy::unnecessary_wraps)] // 型別須與 `ThreadCpuClock` 相同
fn waiting() -> Option<Duration> {
    Some(Duration::ZERO)
}

/// 一秒一拍重播桌面的規則：失敗時保留上一次的畫面，暫停時換成隔離卡片。`held` 是遙測或繪製等不到
/// 處理器的拍。回傳每一拍使用者看到的字與重建次數。
fn play(
    config: &str,
    size: WidgetSize,
    clock: Option<ThreadCpuClock>,
    held: &[(u64, bool, bool)],
) -> (Vec<Vec<String>>, u32) {
    let (_host, mut w) = load(config, clock);
    let (mut frames, mut shown) = (Vec::new(), Vec::new());
    for beat in 0..12_u64 {
        let hit = held.iter().find(|p| p.0 == beat);
        w.hold_next_call(hit.is_some_and(|p| p.1));
        let _ = feed(&mut w, beat);
        w.hold_next_call(hit.is_some_and(|p| p.2));
        match draw(&mut w, size, beat) {
            Ok(nodes) => shown = texts(&nodes),
            Err(_) if w.circuit_breaker().is_open() => shown = vec![PAUSED.into()],
            Err(_) => {}
        }
        w.hold_next_call(false);
        frames.push(shown.clone());
        w.advance_clock(Duration::from_secs(1));
    }
    (frames, w.rebuild_count())
}

const PAUSED: &str = "（已暫停執行）";
/// 繪製一次、遙測一次、兩秒內數次、隔幾秒一次共三次。
const HELD: [&[(u64, bool, bool)]; 4] = [
    &[(3, false, true)],
    &[(3, true, false)],
    &[(3, false, true), (4, true, true), (5, true, true)],
    &[(2, false, true), (4, false, true), (8, false, true)],
];

/// 使用者的卡片：呼叫被電腦拖住時，每一拍都和沒有被拖住時一模一樣。
#[test]
#[ignore = "需要 DESKKIT_TEST_PACKAGE"]
fn held_up_calls_do_not_change_what_the_user_sees() {
    for (config, size) in USER_CARDS {
        let (undisturbed, _) = play(config, size, Some(waiting), &[]);
        assert!(
            undisturbed[0]
                .iter()
                .any(|t| t.bytes().any(|b| b.is_ascii_digit()))
                || config.contains("processes")
        );
        for held in HELD {
            let (frames, rebuilds) = play(config, size, Some(waiting), held);
            assert_eq!(frames, undisturbed, "{size:?} {config} {held:?}");
            assert_eq!(rebuilds, 0);
            // 對照：只看牆鐘時，同樣的延遲會重建沙盒
            assert!(play(config, size, None, held).1 > 0);
        }
        // 對照：只看牆鐘時，一分鐘內三次就換成隔離卡片
        let (frames, _) = play(config, size, None, HELD[3]);
        assert_eq!(frames[11], [PAUSED], "{size:?} {config}");
    }
}
