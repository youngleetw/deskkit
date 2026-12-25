//! 跨模式的行為測試：模式切換、缺少感測器、重繪條件與走勢圖欄寬。

use deskkit_sdk::{
    CpuCoreSample, CpuCoresSnapshot, CpuSnapshot, DiskSnapshot, DiskVolumeSnapshot, FlatNodeKind,
    FlatUiNode, FrameContext, GpuDetailSnapshot, GpuEngineUsage, GpuSnapshot, MaskedTelemetryBatch,
    MemoryDetailSnapshot, MemorySnapshot, PerformanceBatch, ProcessSample, ProcessSnapshot,
    ThemeMode, ThermalZone, Widget, WidgetSize,
};

use super::SystemMonitorWidget;

const GB: u64 = 1024 * 1024 * 1024;
const SIZES: [WidgetSize; 7] = WidgetSize::ALL;
/// 沙盒一次最多接受的節點數。
const NODE_LIMIT: usize = 512;

/// 每個模式的每一種外觀設定。
fn looks() -> Vec<String> {
    let mut out = Vec::new();
    for shown in ["all", "cpu", "gpu", "ram"] {
        for style in ["rings", "bars", "sparkline_combo", "rings4"] {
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
        timestamp_ms: 1_000_000 + seq * 1_000,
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
        disk: Some(DiskSnapshot {
            volumes: vec![DiskVolumeSnapshot {
                mount: "C:\\".to_string(),
                used_bytes: used,
                total_bytes: total,
                free_bytes: total - used,
                used_pct: pct,
            }],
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

/// 收過 10 秒資料的小工具。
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

/// 走勢只有一筆讀數，其餘都是「還沒有資料」。
fn only_reading(points: &[f32], value: f32) -> bool {
    let real: Vec<f32> = points
        .iter()
        .copied()
        .filter(|v| !v.is_sign_negative())
        .collect();
    real == [value] && points.last() == Some(&value)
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

/// 切到其他模式再切回來，收到下一批資料後的畫面必須與從未切換過完全相同。
#[test]
fn switching_modes_does_not_leak_state() {
    for look in looks() {
        let mut steady = fed(&look, 40.0);
        let mut switched = fed(&look, 40.0);
        for other in ["cpu", "processes", "memory", "gpu", "overview"] {
            assert!(
                switched
                    .on_config_changed(&format!("mode = {other}"))
                    .is_ok()
            );
        }
        assert!(switched.on_config_changed(&look).is_ok());
        for widget in [&mut steady, &mut switched] {
            widget.on_telemetry(&telemetry(40.0, 10));
            widget.on_performance(&performance(40.0));
        }
        for size in SIZES {
            assert_eq!(
                flat(&switched, size),
                flat(&steady, size),
                "{look} {size:?}"
            );
        }
    }
}

/// 離開一陣子再切回來：先顯示等待而不是舊數字，第一批資料到了就立即恢復，
/// 走勢重新起算，不把離開期間畫成一條線。
#[test]
fn returning_to_a_mode_never_shows_old_values() {
    for look in looks() {
        let mut widget = fed(&look, 90.0);
        for other in ["cpu", "gpu", "memory"] {
            assert!(widget.on_config_changed(&format!("mode = {other}")).is_ok());
        }
        assert!(widget.on_config_changed(&look).is_ok());
        for size in SIZES {
            let shown = texts(&flat(&widget, size));
            assert!(!shown.iter().any(|t| t.contains('%')), "{look}: {shown:?}");
        }
        widget.on_telemetry(&telemetry(20.0, 300));
        widget.on_performance(&performance(20.0));
        for size in SIZES {
            let nodes = flat(&widget, size);
            let shown = texts(&nodes);
            assert!(
                !shown.iter().any(|t| t.contains("90%")),
                "{look}: {shown:?}"
            );
            assert!(
                !shown.iter().any(|t| t.contains("等待")),
                "{look}: {shown:?}"
            );
            for node in &nodes {
                if let FlatNodeKind::Sparkline { primary, .. } = &node.kind {
                    // 顯示記憶體的走勢另有自己的讀數：3 / 12 GB 與 1 / 8 GB
                    let expected = [0.2, 0.25, 0.13].iter().any(|v| only_reading(primary, *v));
                    assert!(expected, "{look} {size:?} {primary:?}");
                }
            }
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
            assert!(shown.iter().any(|t| t.contains("更新中…")), "{look}");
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
        // 顯示卡原本存在、之後消失：幾秒後改排兩項，不停留在最後一次的讀數
        widget.on_telemetry(&telemetry(40.0, 0));
        for seq in 1..=7 {
            let mut batch = telemetry(40.0, seq);
            batch.gpu = None;
            widget.on_telemetry(&batch);
        }
        for size in SIZES {
            let nodes = flat(&widget, size);
            let shown = texts(&nodes);
            assert!(
                !shown.iter().any(|t| t.contains("GPU") || t.contains("--")),
                "{style} {size:?}: {shown:?}"
            );
            if style == "rings" {
                assert_eq!(count(&nodes, is_ring), 2);
            }
        }
    }
    let mut only_gpu = SystemMonitorWidget::default();
    assert!(only_gpu.on_init("display_mode = gpu").is_ok());
    for seq in 0..=6 {
        let mut batch = telemetry(40.0, seq);
        batch.gpu = None;
        only_gpu.on_telemetry(&batch);
    }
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
        for seq in 0..8 {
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

/// 顯示卡消失（或從來沒有）：不論宿主是送來沒有顯示卡的批次，還是完全不送進階資料。
#[test]
fn a_missing_gpu_gets_an_explanation_instead_of_old_values() {
    for (had_gpu, sends_batches) in [(false, true), (false, false), (true, true), (true, false)] {
        let mut widget = if had_gpu {
            fed("mode = gpu", 40.0)
        } else {
            let mut widget = SystemMonitorWidget::default();
            assert!(widget.on_init("mode = gpu").is_ok());
            widget
        };
        let mut perf = performance(40.0);
        perf.gpu_detail = None;
        let mut redrawn = false;
        for seq in 10..=17 {
            redrawn |= widget.on_telemetry(&telemetry(40.0, seq));
            if sends_batches {
                widget.on_performance(&perf);
            }
        }
        assert!(redrawn);
        let shown = texts(&flat(&widget, WidgetSize::Medium4x2));
        assert!(
            shown.iter().any(|t| t.contains("未偵測到顯示卡")),
            "{shown:?}"
        );
        assert!(widget.on_performance(&performance(40.0)), "重新出現");
        let shown = texts(&flat(&widget, WidgetSize::Medium4x2));
        assert!(shown.contains(&"40%".to_string()));
    }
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
    assert!(points.is_some_and(|p| only_reading(&p, 0.2)));
}

fn with_cores(style: &str, cores: usize) -> SystemMonitorWidget {
    let mut widget = SystemMonitorWidget::default();
    assert!(
        widget
            .on_init(&format!("mode = cpu\ncpu_display_style = {style}"))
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
    if let Some(processes) = &mut perf.processes {
        let many = vec![process("a-rather-long-process-name.exe", 40.0, 127 * GB); 20];
        processes.top_cpu.clone_from(&many);
        processes.top_memory = many;
    }
    widget.on_telemetry(&telemetry(40.0, 0));
    widget.on_performance(&perf);
    widget
}

/// 核心數由 1 到 128：每一種樣式與尺寸都在沙盒的節點上限內，逐核心樣式的橫條數不失控。
#[test]
fn any_core_count_fits_the_card() {
    for cores in [1_usize, 4, 8, 12, 16, 20, 32, 64, 128] {
        for style in ["trend", "ring", "cores"] {
            let widget = with_cores(style, cores);
            for size in SIZES {
                let nodes = flat(&widget, size).len();
                assert!(nodes < NODE_LIMIT, "{style} {cores} {size:?}: {nodes}");
            }
        }
        let widget = with_cores("cores", cores);
        for (size, limit) in [(WidgetSize::Large4x4, 16), (WidgetSize::XLarge6x4, 24)] {
            let nodes = flat(&widget, size);
            let bars = count(&nodes, |k| matches!(k, FlatNodeKind::ProgressBar { .. }));
            if cores <= limit {
                assert_eq!(bars, cores, "{size:?}");
            } else {
                assert!((16..=80).contains(&bars), "{cores} 核心 {size:?}: {bars}");
            }
        }
    }
}

/// 任何外觀都沒有重新整理按鈕，節點數也遠低於沙盒上限。
#[test]
fn cards_have_no_buttons_and_stay_small() {
    for look in looks() {
        let widget = fed(&look, 100.0);
        for size in SIZES {
            let nodes = flat(&widget, size);
            assert_eq!(
                count(&nodes, |k| matches!(k, FlatNodeKind::Button { .. })),
                0
            );
            assert!(nodes.len() < NODE_LIMIT / 2, "{look} {size:?}");
        }
    }
}

/// 畫面沒有變化就不要求重繪；看得見的數字一變就重繪。
#[test]
fn redraws_only_when_the_picture_changes() {
    let mut widget = fed("mode = memory\nmemory_display_style = ring", 40.0);
    let _ = flat(&widget, WidgetSize::Small2x2);
    assert!(!widget.on_telemetry(&telemetry(40.0, 10)));
    assert!(!widget.on_performance(&performance(90.0)), "其他模式的資料");
    let mut invisible = telemetry(40.0, 11);
    if let Some(memory) = &mut invisible.memory {
        memory.used_pct += 0.2;
        memory.used_bytes += 1_000_000;
    }
    assert!(!widget.on_telemetry(&invisible), "看不見的差異");
    assert!(widget.on_telemetry(&telemetry(41.0, 12)));
}

/// 每一種外觀與尺寸：畫面真的變了就一定要求重繪；資料完全相同時一定不要求。
#[test]
fn no_visible_change_is_ever_missed() {
    for look in looks() {
        for size in SIZES {
            let mut widget = fed(&look, 40.0);
            for (seq, pct) in [(10, 40.0), (10, 41.0), (11, 41.0), (12, 96.0), (12, 96.0)] {
                let before = flat(&widget, size);
                let mut dirty = widget.on_telemetry(&telemetry(pct, seq));
                dirty |= widget.on_performance(&performance(pct));
                let changed = flat(&widget, size) != before;
                assert!(dirty || !changed, "{look} {size:?} 第 {seq} 秒漏了重繪");
            }
            let _ = flat(&widget, size);
            let mut dirty = widget.on_telemetry(&telemetry(96.0, 12));
            dirty |= widget.on_performance(&performance(96.0));
            assert!(!dirty, "{look} {size:?} 沒有變化卻要求重繪");
        }
    }
}

/// 走勢從第一筆資料就畫出來，標示的時間等於真正經過的時間（每秒 4 批）。
#[test]
fn trends_are_drawn_from_the_first_batch_with_true_spans() {
    for look in [
        "mode = overview\nchart_style = sparkline_combo",
        "mode = cpu",
        "mode = memory\nmemory_display_style = trend",
        "mode = gpu",
    ] {
        let mut widget = SystemMonitorWidget::default();
        assert!(widget.on_init(look).is_ok());
        for quarter in 0..80_u64 {
            let mut batch = telemetry(40.0, 0);
            batch.timestamp_ms += quarter * 250;
            widget.on_telemetry(&batch);
            widget.on_performance(&performance(40.0));
            if quarter == 0 {
                for size in SIZES {
                    assert!(count(&flat(&widget, size), is_chart) > 0, "{look} {size:?}");
                }
            }
        }
        let shown = texts(&flat(&widget, WidgetSize::Medium4x2));
        let seconds: Vec<u64> = shown
            .iter()
            .filter_map(|t| t.split_once("過去 ")?.1.strip_suffix(" 秒")?.parse().ok())
            .collect();
        assert_eq!(seconds.len(), 1, "{look}: {shown:?}");
        assert!(seconds[0].abs_diff(20) <= 2, "{look}: {seconds:?}");
    }
}

/// 總覽只用一種名稱：CPU／GPU／RAM，不與中文名稱混用。
#[test]
fn overview_uses_one_naming_style() {
    for look in looks().iter().filter(|l| l.contains("overview")) {
        let mut widget = fed(look, 40.0);
        // 測試用的程式名稱本身含有「記憶體」：換成不影響判斷的名稱
        let mut perf = performance(40.0);
        if let Some(processes) = &mut perf.processes {
            processes.top_cpu.truncate(1);
            processes.top_memory.truncate(1);
        }
        widget.on_performance(&perf);
        for size in SIZES {
            let shown = texts(&flat(&widget, size));
            assert!(
                !shown
                    .iter()
                    .any(|t| ["處理器", "顯示卡", "記憶體"].iter().any(|n| t.contains(n))),
                "{look} {size:?}: {shown:?}"
            );
        }
    }
}

/// 直條與橫條的小圓環都寫百分號；橫條滿的時候放不下，只有這時省略。
#[test]
fn small_rings_all_carry_the_percent_sign() {
    for size in [WidgetSize::Narrow1x2, WidgetSize::Short2x1] {
        let values = |pct: f32| -> Vec<String> {
            let nodes = flat(&fed("mode=overview\nchart_style=rings", pct), size);
            nodes
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::RingGauge { value_text, .. } => Some(value_text.clone()),
                    _ => None,
                })
                .collect()
        };
        let shown = values(40.0);
        assert!(
            shown.len() >= 2 && shown.iter().all(|v| v.ends_with('%')),
            "{shown:?}"
        );
        let full = values(100.0);
        assert_eq!(full[0] == "100", size == WidgetSize::Short2x1, "{full:?}");
    }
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

/// 還不知道各程式的處理器用量時，處理器與總覽的卡片不列出一整欄「--」；知道之後會重繪並出現。
#[test]
fn unknown_process_loads_are_left_out_until_known() {
    for look in ["mode = cpu", "mode = overview", "mode = memory"] {
        let mut widget = SystemMonitorWidget::default();
        assert!(widget.on_init(look).is_ok());
        let mut unknown = performance(40.0);
        if let Some(processes) = &mut unknown.processes {
            for entry in processes
                .top_cpu
                .iter_mut()
                .chain(&mut processes.top_memory)
            {
                entry.cpu_pct = deskkit_sdk::UNKNOWN_PCT;
            }
        }
        widget.on_telemetry(&telemetry(40.0, 0));
        widget.on_performance(&unknown);
        for size in SIZES {
            let shown = texts(&flat(&widget, size));
            assert!(
                !shown.iter().any(|t| t.contains("--") || t == "最耗處理器"),
                "{look} {size:?}: {shown:?}"
            );
        }
        assert!(widget.on_performance(&performance(40.0)), "{look}");
    }
}

/// 同一張卡片的負載與視訊記憶體走勢涵蓋相同的時間，不受先前畫過的尺寸影響。
#[test]
fn paired_trends_cover_the_same_time() {
    for look in ["mode = overview\ndisplay_mode = gpu", "mode = gpu"] {
        let widget = fed(look, 40.0);
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let _ = flat(&widget, WidgetSize::Large4x4);
            let lengths: Vec<usize> = flat(&widget, size)
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::Sparkline { primary, .. } => Some(primary.len()),
                    _ => None,
                })
                .collect();
            assert!(
                lengths.windows(2).all(|w| w[0] == w[1]),
                "{look} {lengths:?}"
            );
        }
    }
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

/// 四環：四項同色，只有超過門檻的那一環變色；少一項就少一環。
#[test]
fn four_rings_share_one_colour_and_never_invent_a_ring() {
    use deskkit_sdk::SemanticColor;
    let config = "mode = overview\nchart_style = rings4";
    let mut widget = SystemMonitorWidget::default();
    assert!(widget.on_init(config).is_ok());
    let mut batch = telemetry(40.0, 0);
    if let Some(memory) = &mut batch.memory {
        memory.used_pct = 95.0;
    }
    widget.on_telemetry(&batch);
    for size in SIZES {
        let colors: Vec<SemanticColor> = flat(&widget, size)
            .iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::RingGauge { color, .. } => Some(color),
                _ => None,
            })
            .collect();
        let shown = if size == WidgetSize::Narrow1x2 { 2 } else { 4 };
        assert_eq!(colors.len(), shown, "{size:?}");
        assert_eq!(colors[1], SemanticColor::Warning);
        assert_eq!(
            colors
                .iter()
                .filter(|c| **c == SemanticColor::Accent)
                .count(),
            shown - 1
        );
    }
    let mut widget = SystemMonitorWidget::default();
    assert!(widget.on_init(config).is_ok());
    batch.disk = None;
    widget.on_telemetry(&batch);
    assert_eq!(count(&flat(&widget, WidgetSize::Medium4x2), is_ring), 3);
}

#[path = "../../shown_telemetry.rs"]
mod shown_telemetry;

/// 視訊記憶體是整台電腦的用量（細項）；只有摘要時是未知，不寫成摘要裡的數字。
#[test]
fn overview_vram_comes_from_the_gpu_detail_only() {
    let shows = |widget: &SystemMonitorWidget, size, text: &str| {
        widget
            .on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .iter()
            .any(
                |n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content.contains(text)),
            )
    };
    let config = "mode = overview\ndisplay_mode = gpu";
    let mut widget = SystemMonitorWidget::default();
    assert!(widget.on_init(config).is_ok());
    // 摘要寫 1 GB／8 GB，細項寫 3 GB／12 GB
    widget.on_telemetry(&telemetry(12.0, 0));
    widget.on_performance(&PerformanceBatch::default());
    for size in SIZES {
        assert!(!shows(&widget, size, "GB"), "{size:?}");
    }
    assert!(widget.on_performance(&performance(12.0)));
    assert!(shows(&widget, WidgetSize::Large4x4, "3.0 / 12.0 GB"));
    assert!(!shows(&widget, WidgetSize::Large4x4, "8.0 GB"));
    // 細項不見了：短暫的缺漏沿用上一筆，持續沒有才回到未知，不留下舊的用量
    let mut redrawn = false;
    for seq in 1..=5 {
        assert!(shows(&widget, WidgetSize::Large4x4, "3.0 / 12.0 GB"));
        widget.on_telemetry(&telemetry(12.0, seq));
        redrawn |= widget.on_performance(&PerformanceBatch::default());
    }
    assert!(redrawn);
    assert!(!shows(&widget, WidgetSize::Large4x4, "GB"));
}

/// 看不到的頻道不該採集：Manifest 列出的尺寸與每一種外觀實際畫出來的一致。
#[test]
fn the_manifest_knows_which_sizes_show_each_channel() {
    let mut looks = looks();
    for style in ["list", "bars"] {
        looks.push(format!(
            "mode = processes\nsort_by = memory\nprocesses_display_style = {style}"
        ));
    }
    let loads = [12.0, 95.0].map(|pct| {
        (0..10)
            .map(|seq| (telemetry(pct, seq), performance(pct)))
            .collect::<Vec<_>>()
    });
    shown_telemetry::assert_manifest_matches_the_cards::<SystemMonitorWidget>(
        include_str!("../manifest.toml"),
        &looks,
        &loads,
    );
}

/// 每張走勢圖的點。
fn chart_points(nodes: &[FlatUiNode]) -> Vec<Vec<f32>> {
    nodes
        .iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::Sparkline { primary, .. } => Some(primary.clone()),
            _ => None,
        })
        .collect()
}

/// 依序少掉顯示卡細項的某一部分。
fn gpu_gaps() -> Vec<(&'static str, Option<GpuDetailSnapshot>)> {
    let full = || performance(40.0).gpu_detail.unwrap_or_default();
    vec![
        ("整份", None),
        (
            "引擎",
            Some(GpuDetailSnapshot {
                engines: Vec::new(),
                ..full()
            }),
        ),
        (
            "一個引擎",
            Some(GpuDetailSnapshot {
                engines: full().engines.into_iter().take(1).collect(),
                ..full()
            }),
        ),
        (
            "記憶體用量",
            Some(GpuDetailSnapshot {
                dedicated_used_bytes: 0,
                dedicated_total_bytes: 0,
                shared_used_bytes: 0,
                shared_total_bytes: 0,
                ..full()
            }),
        ),
        (
            "溫度",
            Some(GpuDetailSnapshot {
                temperature_c: None,
                ..full()
            }),
        ),
    ]
}

/// 讀數中斷一兩拍：每一格的文字與版面都和上一格相同，走勢仍然每拍移一格。
#[test]
fn a_short_gap_keeps_every_gpu_number_and_the_layout() {
    for look in looks()
        .into_iter()
        .filter(|l| l.contains("mode = gpu") || l.starts_with("mode = overview"))
    {
        for (what, detail) in gpu_gaps() {
            let mut widget = fed(&look, 40.0);
            for size in SIZES {
                let before = flat(&widget, size);
                for seq in [10, 11] {
                    let mut batch = telemetry(40.0, seq);
                    if detail.as_ref().is_none_or(|d| d.engines.is_empty()) {
                        batch.gpu = None;
                    }
                    widget.on_telemetry(&batch);
                    let mut perf = performance(40.0);
                    perf.gpu_detail.clone_from(&detail);
                    widget.on_performance(&perf);
                    let now = flat(&widget, size);
                    let steady = |nodes: &[FlatUiNode]| -> Vec<String> {
                        // 「過去 N 秒」照常增加
                        let all = texts(nodes);
                        all.into_iter().filter(|t| !t.contains("過去")).collect()
                    };
                    assert_eq!(steady(&now), steady(&before), "{look} {size:?} 少了{what}");
                    assert_eq!(now.len(), before.len(), "{look} {size:?} 少了{what}");
                }
                widget = fed(&look, 40.0);
            }
        }
    }
}

/// 缺漏一拍時走勢仍前進一格，下一筆到達時不會一次移兩格。
#[test]
fn trends_move_one_step_per_beat_through_a_gap() {
    for look in ["mode = gpu", "mode = overview\ndisplay_mode = gpu"] {
        let mut widget = SystemMonitorWidget::default();
        assert!(widget.on_init(look).is_ok());
        let mut last: Vec<Vec<f32>> = Vec::new();
        for seq in 0..60_u16 {
            let pct = f32::from(seq % 40) + 1.0;
            let (mut batch, mut perf) = (telemetry(pct, u64::from(seq)), performance(pct));
            if [50, 55, 56].contains(&seq) {
                (batch.gpu, perf.gpu_detail) = (None, None);
            }
            widget.on_telemetry(&batch);
            widget.on_performance(&perf);
            let points = chart_points(&flat(&widget, WidgetSize::XLarge6x4));
            if seq > 46 {
                for (new, old) in points.iter().zip(&last) {
                    assert_eq!(new[..new.len() - 1], old[1..], "{look} 第 {seq} 拍");
                }
            }
            last = points;
        }
    }
}

/// 長時間暫停之後的第一批沒有細項：暫停前的數字不當成現在的。
#[test]
fn values_from_before_a_long_pause_are_not_shown_as_current() {
    for look in ["mode = gpu", "mode = overview\ndisplay_mode = gpu"] {
        let mut widget = fed(look, 40.0);
        let mut batch = telemetry(12.0, 4_000);
        batch.gpu = None;
        widget.on_telemetry(&batch);
        widget.on_performance(&PerformanceBatch::default());
        for size in SIZES {
            let shown = texts(&flat(&widget, size));
            assert!(
                !shown.iter().any(|t| t.contains("40%") || t.contains("GB")),
                "{look} {size:?} {shown:?}"
            );
        }
    }
}
