//! 跨模式的行為測試：模式切換、缺少感測器、重繪條件與走勢圖欄寬。

use deskkit_sdk::{
    CpuCoreSample, CpuCoresSnapshot, CpuSnapshot, FlatNodeKind, FlatUiNode, FrameContext,
    GpuDetailSnapshot, GpuEngineUsage, GpuSnapshot, MaskedTelemetryBatch, MemoryDetailSnapshot,
    MemorySnapshot, PerformanceBatch, ProcessSample, ProcessSnapshot, ThemeMode, ThermalZone,
    Widget, WidgetSize,
};

use super::SystemMonitorWidget;

const GB: u64 = 1024 * 1024 * 1024;
const SIZES: [WidgetSize; 4] = [
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];

/// 每個模式的每一種外觀設定。
fn looks() -> Vec<String> {
    let mut out = Vec::new();
    for shown in ["all", "cpu", "gpu", "ram"] {
        for style in ["rings", "bars", "sparkline_combo"] {
            out.push(format!(
                "mode = overview\ndisplay_mode = {shown}\nchart_style = {style}"
            ));
        }
    }
    for (mode, styles) in [
        ("cpu", &["trend", "ring", "cores"][..]),
        ("memory", &["ring", "bar", "trend"][..]),
        ("gpu", &["trend", "ring"][..]),
        ("processes", &["list", "bars"][..]),
    ] {
        for style in styles {
            out.push(format!("mode = {mode}\n{mode}_display_style = {style}"));
        }
    }
    out
}

/// 一批遙測：`pct` 決定負載，也讓所有文字變短或變長。
fn telemetry(pct: f32, seq: u64) -> MaskedTelemetryBatch {
    let busy = pct > 50.0;
    let total = if busy { 128 * GB } else { 8 * GB };
    let used = if busy { 127 * GB } else { GB };
    MaskedTelemetryBatch {
        timestamp_ms: 1_000_000 + seq * 30_000,
        cpu: Some(CpuSnapshot {
            total_utility_pct: pct,
            frequency_mhz: if busy { 5250 } else { 800 },
            logical_cores: if busy { 128 } else { 4 },
        }),
        memory: Some(MemorySnapshot {
            used_bytes: used,
            total_bytes: total,
            available_bytes: total - used,
            used_pct: pct,
        }),
        gpu: Some(GpuSnapshot {
            utilization_pct: pct,
            vram_used_bytes: used,
            vram_total_bytes: total,
            adapter_name: "NVIDIA GeForce RTX 4070 Laptop GPU".to_string(),
        }),
        ..MaskedTelemetryBatch::default()
    }
}

fn process(name: &str, pct: f32, memory_bytes: u64) -> ProcessSample {
    ProcessSample {
        name: name.to_string(),
        instances: 12,
        cpu_pct: pct,
        memory_bytes,
    }
}

fn performance(pct: f32) -> PerformanceBatch {
    let ranking = vec![
        process("chrome", pct, 3 * GB),
        process("記憶體壓縮服務", 0.0, 400 * 1024 * 1024),
    ];
    PerformanceBatch {
        cpu_cores: Some(CpuCoresSnapshot {
            cores: vec![
                CpuCoreSample {
                    utility_pct: pct,
                    frequency_mhz: 3800,
                };
                12
            ],
        }),
        processes: Some(ProcessSnapshot {
            top_cpu: ranking.clone(),
            top_memory: ranking,
            process_count: 212,
            thread_count: 3140,
        }),
        gpu_detail: Some(GpuDetailSnapshot {
            adapter_name: "NVIDIA GeForce RTX 4070 Laptop GPU".to_string(),
            engines: vec![
                GpuEngineUsage {
                    kind: "3D".to_string(),
                    utilization_pct: pct,
                },
                GpuEngineUsage {
                    kind: "VideoDecode".to_string(),
                    utilization_pct: pct / 2.0,
                },
            ],
            dedicated_used_bytes: 3 * GB,
            dedicated_total_bytes: 12 * GB,
            shared_used_bytes: GB / 2,
            shared_total_bytes: 16 * GB,
            temperature_c: Some(if pct > 50.0 { 105.0 } else { 9.0 }),
        }),
        memory_detail: Some(MemoryDetailSnapshot {
            committed_bytes: 24 * GB,
            commit_limit_bytes: 40 * GB,
            cached_bytes: 8 * GB,
            ..MemoryDetailSnapshot::default()
        }),
        thermal_zones: Some(vec![ThermalZone {
            name: "CPU".to_string(),
            celsius: if pct > 50.0 { 105.0 } else { 9.0 },
        }]),
        ..PerformanceBatch::default()
    }
}

/// 收過 10 批資料（足以畫出記憶體走勢）的小工具。
fn fed(config: &str, pct: f32) -> SystemMonitorWidget {
    let mut widget = SystemMonitorWidget::default();
    assert!(widget.on_init(config).is_ok());
    for seq in 0..10 {
        widget.on_telemetry(&telemetry(pct, seq));
        widget.on_performance(&performance(pct));
    }
    widget
}

fn flat(widget: &SystemMonitorWidget, size: WidgetSize) -> Vec<FlatUiNode> {
    widget.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
}

fn texts(nodes: &[FlatUiNode]) -> Vec<String> {
    nodes
        .iter()
        .flat_map(|n| match &n.kind {
            FlatNodeKind::Text { content, .. } => vec![content.clone()],
            FlatNodeKind::RingGauge {
                label, value_text, ..
            } => vec![label.clone(), value_text.clone()],
            _ => Vec::new(),
        })
        .filter(|t| !t.is_empty())
        .collect()
}

fn count(nodes: &[FlatUiNode], wanted: fn(&FlatNodeKind) -> bool) -> usize {
    nodes.iter().filter(|n| wanted(&n.kind)).count()
}

const fn is_chart(kind: &FlatNodeKind) -> bool {
    matches!(kind, FlatNodeKind::Sparkline { .. })
}

const fn is_ring(kind: &FlatNodeKind) -> bool {
    matches!(kind, FlatNodeKind::RingGauge { .. })
}

#[test]
fn unknown_mode_falls_back_to_the_first_registered_mode() {
    let reference = fed("mode = overview", 40.0);
    let unknown = fed("mode = no-such-mode", 40.0);
    let missing = fed("", 40.0);
    for size in SIZES {
        assert_eq!(flat(&unknown, size), flat(&reference, size));
        assert_eq!(flat(&missing, size), flat(&reference, size));
    }
}

/// 切到其他模式再切回來，畫面必須與從未切換過完全相同。
#[test]
fn switching_modes_does_not_leak_state() {
    for look in looks() {
        let steady = fed(&look, 40.0);
        let mut switched = fed(&look, 40.0);
        for other in ["cpu", "processes", "memory", "gpu", "overview"] {
            assert!(
                switched
                    .on_config_changed(&format!("mode = {other}"))
                    .is_ok()
            );
            for size in SIZES {
                let _ = flat(&switched, size);
            }
        }
        assert!(switched.on_config_changed(&look).is_ok());
        for size in SIZES {
            assert_eq!(
                flat(&switched, size),
                flat(&steady, size),
                "{look} {size:?}"
            );
        }
    }
}

/// 其他模式的卡片動作不可改動看不見的模式。
#[test]
fn actions_only_affect_the_visible_mode() {
    let mut widget = fed("mode = cpu", 40.0);
    for action in ["cycle_mode", "cycle_chart", "toggle_sort", "open_taskmgr"] {
        assert!(!widget.on_action(action), "{action}");
    }
    assert!(widget.on_config_changed("mode = processes").is_ok());
    assert!(!widget.on_action("cycle_mode"));
    assert!(widget.on_action("toggle_sort"));
    assert!(texts(&flat(&widget, WidgetSize::Small2x2)).contains(&"最耗記憶體".to_string()));
}

/// 宿主重送內容沒變的完整設定時，不可把卡片上切換過的狀態改回去。
#[test]
fn repeated_config_keeps_the_state_chosen_on_the_card() {
    let config = "mode = overview\ndisplay_mode = all\nchart_style = rings";
    let mut widget = fed(config, 40.0);
    assert!(widget.on_action("cycle_mode"));
    let chosen = flat(&widget, WidgetSize::Medium4x2);
    assert!(widget.on_config_changed(config).is_ok());
    assert_eq!(flat(&widget, WidgetSize::Medium4x2), chosen);
}

/// 收到第一筆資料前顯示等待說明，不以 0% 冒充閒置。
#[test]
fn nothing_is_shown_as_zero_before_data_arrives() {
    for look in looks() {
        let mut widget = SystemMonitorWidget::default();
        assert!(widget.on_init(&look).is_ok());
        for size in SIZES {
            let shown = texts(&flat(&widget, size));
            assert!(shown.iter().any(|t| t.contains("等待資料")), "{look}");
            assert!(!shown.iter().any(|t| t.contains('%')), "{look}: {shown:?}");
        }
    }
}

/// 沒有顯示卡：總覽只排兩項，不留下空的第三格。
#[test]
fn overview_without_a_gpu_shows_two_metrics_and_no_gap() {
    for style in ["rings", "bars", "sparkline_combo"] {
        let mut widget = SystemMonitorWidget::default();
        assert!(widget.on_init(&format!("chart_style = {style}")).is_ok());
        let mut batch = telemetry(40.0, 0);
        batch.gpu = None;
        widget.on_telemetry(&batch);
        for size in SIZES {
            let nodes = flat(&widget, size);
            let shown = texts(&nodes);
            assert!(
                !shown.iter().any(|t| t.contains("GPU") || t.contains("--")),
                "{style} {size:?}: {shown:?}"
            );
            if style == "rings" && size != WidgetSize::Small2x2 {
                assert_eq!(count(&nodes, is_ring), 2);
            }
        }
    }
    let mut only_gpu = SystemMonitorWidget::default();
    assert!(only_gpu.on_init("display_mode = gpu").is_ok());
    let mut batch = telemetry(40.0, 0);
    batch.gpu = None;
    only_gpu.on_telemetry(&batch);
    let shown = texts(&flat(&only_gpu, WidgetSize::Medium4x2));
    assert!(shown.iter().any(|t| t.contains("未偵測到顯示卡")));
}

/// 沒有溫度與逐核心資料：對應文字不出現，也不留下空的橫列或空字串。
#[test]
fn missing_sensors_leave_no_empty_rows() {
    for look in looks() {
        let mut widget = SystemMonitorWidget::default();
        assert!(widget.on_init(&look).is_ok());
        let mut perf = performance(40.0);
        perf.cpu_cores = None;
        perf.thermal_zones = None;
        perf.memory_detail = None;
        if let Some(gpu) = &mut perf.gpu_detail {
            gpu.temperature_c = None;
            gpu.engines.truncate(1);
            gpu.dedicated_total_bytes = 0;
            gpu.shared_total_bytes = 0;
        }
        for seq in 0..3 {
            widget.on_telemetry(&telemetry(40.0, seq));
            widget.on_performance(&perf);
        }
        for size in SIZES {
            let nodes = flat(&widget, size);
            assert!(!texts(&nodes).iter().any(|t| t.contains("°C")), "{look}");
            for node in &nodes {
                let has_children = nodes.iter().any(|n| n.parent == Some(node.id));
                let container = matches!(node.kind, FlatNodeKind::VStack | FlatNodeKind::HStack);
                assert!(!container || has_children, "{look} {size:?} 有空容器");
                let blank =
                    matches!(&node.kind, FlatNodeKind::Text { content, .. } if content.is_empty());
                // 記憶體排行的單位以空白文字對齊數字基線
                assert!(!blank || look.contains("processes"), "{look} {size:?}");
            }
        }
    }
}

#[test]
fn a_computer_without_a_gpu_gets_an_explanation() {
    let mut widget = SystemMonitorWidget::default();
    assert!(widget.on_init("mode = gpu").is_ok());
    let mut perf = performance(40.0);
    perf.gpu_detail = None;
    for _ in 0..5 {
        widget.on_performance(&perf);
    }
    let shown = texts(&flat(&widget, WidgetSize::Medium4x2));
    assert!(shown.iter().any(|t| t.contains("未偵測到顯示卡")));
}

/// 大數字與走勢取同一次取樣的核心平均，不與逐核心數值互相矛盾。
#[test]
fn cpu_total_is_the_average_of_the_listed_cores() {
    let mut widget = SystemMonitorWidget::default();
    assert!(widget.on_init("mode = cpu").is_ok());
    widget.on_telemetry(&telemetry(90.0, 0));
    widget.on_performance(&performance(20.0));
    let nodes = flat(&widget, WidgetSize::Medium4x2);
    assert!(texts(&nodes).contains(&"20%".to_string()));
    let points = nodes.iter().find_map(|n| match &n.kind {
        FlatNodeKind::Sparkline { primary, .. } => Some(primary.clone()),
        _ => None,
    });
    assert_eq!(points, Some(vec![0.2]));
}

/// 核心數由 1 到 128 都放得下：含編號的清單最多 6 列，超過就改為最多 10 列的橫條。
#[test]
fn any_core_count_fits_the_card() {
    for cores in [1_usize, 4, 8, 12, 16, 20, 32, 64, 128] {
        let mut widget = SystemMonitorWidget::default();
        assert!(
            widget
                .on_init("mode = cpu\ncpu_display_style = cores")
                .is_ok()
        );
        let mut perf = performance(40.0);
        if let Some(snapshot) = &mut perf.cpu_cores {
            snapshot.cores.resize(
                cores,
                CpuCoreSample {
                    utility_pct: 40.0,
                    frequency_mhz: 3800,
                },
            );
        }
        widget.on_telemetry(&telemetry(40.0, 0));
        widget.on_performance(&perf);
        for (size, limit) in [(WidgetSize::Large4x4, 18), (WidgetSize::XLarge6x4, 24)] {
            let nodes = flat(&widget, size);
            let bars = count(&nodes, |k| matches!(k, FlatNodeKind::ProgressBar { .. }));
            if cores <= limit {
                assert_eq!(bars, cores, "{size:?}");
            } else {
                assert!((20..=80).contains(&bars), "{cores} 核心 {size:?}: {bars}");
            }
        }
    }
}

/// 畫面沒有變化就不要求重繪；看得見的數字一變就重繪。
#[test]
fn redraws_only_when_the_picture_changes() {
    let mut widget = fed("mode = memory\nmemory_display_style = ring", 40.0);
    assert!(widget.on_telemetry(&telemetry(40.0, 9)), "還沒繪製過");
    let _ = flat(&widget, WidgetSize::Small2x2);
    assert!(!widget.on_telemetry(&telemetry(40.0, 9)));
    assert!(!widget.on_performance(&performance(90.0)), "其他模式的資料");
    assert!(widget.on_telemetry(&telemetry(41.0, 9)));
}

/// 剛啟動時處理器榜單為空：保留前一份，不閃成空白。
#[test]
fn an_empty_cpu_ranking_keeps_the_previous_one() {
    let mut widget = fed("mode = processes", 40.0);
    let before = flat(&widget, WidgetSize::Large4x4);
    let mut perf = performance(40.0);
    if let Some(processes) = &mut perf.processes {
        processes.top_cpu.clear();
    }
    widget.on_performance(&perf);
    assert_eq!(flat(&widget, WidgetSize::Large4x4), before);
}

/// 走勢圖寬度不變性：從走勢圖往上每一個橫列，同列的欄位都不得依內容決定寬度，
/// 而且數值由最短變成最長時，這些欄位的寬度屬性完全相同。
#[test]
fn every_chart_keeps_its_width_when_values_change() {
    let mut charts = 0;
    for look in looks() {
        let quiet = fed(&look, 1.0);
        let busy = fed(&look, 100.0);
        for size in SIZES {
            let frames = [&quiet, &busy].map(|w| {
                let nodes = flat(w, size);
                charts += count(&nodes, is_chart);
                chart_column_widths(&nodes, &format!("{look} {size:?}"))
            });
            assert_eq!(frames[0], frames[1], "{look} {size:?}");
        }
    }
    assert!(charts > 80, "只檢查到 {charts} 張走勢圖");
}

/// 走勢圖所在橫列各欄的 `(固定寬度, 伸展比例)`；發現依內容決定寬度的欄位即失敗。
fn chart_column_widths(nodes: &[FlatUiNode], what: &str) -> Vec<(Option<f32>, f32)> {
    let mut widths = Vec::new();
    for chart in nodes.iter().filter(|n| is_chart(&n.kind)) {
        let mut parent = chart.parent;
        while let Some(node) = parent.and_then(|id| nodes.iter().find(|n| n.id == id)) {
            if matches!(node.kind, FlatNodeKind::HStack) {
                for column in nodes.iter().filter(|n| n.parent == Some(node.id)) {
                    if matches!(column.kind, FlatNodeKind::Divider { .. }) {
                        continue;
                    }
                    let style = &column.style;
                    assert!(
                        style.width_dip.is_some()
                            || (style.flex_basis_zero && style.flex_grow > 0.0),
                        "{what}: 走勢圖旁的 {:?} 依內容決定寬度",
                        column.kind
                    );
                    widths.push((style.width_dip, style.flex_grow));
                }
            }
            parent = node.parent;
        }
    }
    widths
}

/// 所有文字不小於輔助標註的字級下限。
#[test]
fn no_text_is_smaller_than_the_caption_minimum() {
    for look in looks() {
        let widget = fed(&look, 100.0);
        for size in SIZES {
            for node in flat(&widget, size) {
                if let FlatNodeKind::Text { content, size, .. } = &node.kind {
                    assert!(
                        content.is_empty() || *size >= deskkit_sdk::FONT_CAPTION_MIN_DIP,
                        "{look}: {content} {size}"
                    );
                }
            }
        }
    }
}
