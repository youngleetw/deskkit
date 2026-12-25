use deskkit_sdk::{
    DiskIoDevice, DiskIoSnapshot, DiskSnapshot, DiskVolumeSnapshot, NetworkSnapshot, ThemeMode,
    WidgetSize,
};

use super::*;
use crate::shared::{FlowHistory, Rate};
use crate::test_support::{SIZES, chart_widths, charts, texts, titled_sizes};

fn render(widget: &IoNetworkWidget, size: WidgetSize) -> UiNode {
    widget.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
}

fn telemetry(rx: u64, tx: u64) -> MaskedTelemetryBatch {
    telemetry_at(1_000, rx, tx)
}

fn telemetry_at(timestamp_ms: u64, rx: u64, tx: u64) -> MaskedTelemetryBatch {
    MaskedTelemetryBatch {
        timestamp_ms,
        network: Some(NetworkSnapshot {
            interface_name: "Ethernet".to_string(),
            is_connected: true,
            rx_bytes_per_sec: rx,
            tx_bytes_per_sec: tx,
            latency_ms: Some(9.0),
            local_ipv4: Some("192.168.1.50".to_string()),
            ..NetworkSnapshot::default()
        }),
        disk: Some(DiskSnapshot {
            volumes: vec![DiskVolumeSnapshot {
                mount: "C:\\".to_string(),
                used_bytes: 612 << 30,
                total_bytes: 952 << 30,
                free_bytes: 340 << 30,
                used_pct: 64.3,
            }],
        }),
        ..MaskedTelemetryBatch::default()
    }
}

fn performance(read: u64, write: u64, active_pct: f32) -> PerformanceBatch {
    PerformanceBatch {
        disk_io: Some(DiskIoSnapshot {
            devices: vec![DiskIoDevice {
                name: "0 C:".to_string(),
                read_bytes_per_sec: read,
                write_bytes_per_sec: write,
                active_pct,
            }],
        }),
        ..PerformanceBatch::default()
    }
}

/// 所有含走勢圖的模式與風格。
const CHART_CONFIGS: [&str; 4] = [
    "mode = disk-io\ndisk_io_display_style = trend",
    "mode = disk-io\ndisk_io_display_style = ring",
    "mode = network\nnetwork_display_style = sparkline",
    "mode = network\nnetwork_display_style = speed_gauges",
];

#[test]
fn rates_use_three_significant_digits() {
    let text = |bytes| Rate::bytes(bytes).text();
    assert_eq!(text(0), "0 KB/s");
    assert_eq!(text(7_066), "6.90 KB/s");
    assert_eq!(text(645 * 1024), "645 KB/s");
    // 9.996 不寫成四位數的「10.00」；1022 KB/s 改以 MB/s 表示
    assert_eq!(text(10_236), "10.0 KB/s");
    assert_eq!(text(1_047_000), "1.00 MB/s");
    assert_eq!(text(3_584 << 20), "3.50 GB/s");
    assert_eq!(Rate::bits(1_250_000).text(), "10.0 Mbps");
    assert!(Rate::none().is_none() && Rate::none().text().is_empty());
}

/// 60 幀由 0 B/s 升到 1.85 GB/s：每張走勢圖的寬度完全不變。
#[test]
fn chart_width_never_moves_while_rates_climb() {
    const TOP: f64 = 1.85 * 1024.0 * 1024.0 * 1024.0;
    let mut seen_units = std::collections::BTreeSet::new();
    for config in CHART_CONFIGS {
        for bits in ["false", "true"] {
            let mut widget = IoNetworkWidget::default();
            widget
                .on_init(&format!("{config}\ndecimal_bits = {bits}"))
                .expect("init");
            let mut first: Vec<Vec<f32>> = Vec::new();
            for frame in 0..60_u32 {
                // 以指數上升，經過每一級單位與每一種位數
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let rate = if frame == 0 {
                    0
                } else {
                    TOP.powf(f64::from(frame) / 59.0).round() as u64
                };
                seen_units.insert(Rate::bytes(rate).unit);
                #[allow(clippy::cast_possible_truncation)]
                let active = (f64::from(frame) / 59.0 * 100.0) as f32;
                widget.on_telemetry(&telemetry_at(u64::from(frame) * 1_000, rate, rate / 7));
                widget.on_performance(&performance(rate, rate / 7, active));
                let widths: Vec<Vec<f32>> = SIZES
                    .iter()
                    .map(|size| {
                        let ctx = FrameContext::for_size(*size, ThemeMode::Dark, 1.0);
                        chart_widths(&widget.on_render_flat(&ctx), ctx.width_dip)
                            .expect("every column beside a chart has a fixed width or ratio")
                    })
                    .collect();
                if frame == 0 {
                    assert!(widths.iter().any(|w| !w.is_empty()), "{config}");
                    assert!(widths.iter().flatten().all(|w| *w > 36.0), "{config}");
                    first = widths;
                } else {
                    assert_eq!(widths, first, "{config} frame {frame}");
                }
            }
        }
    }
    assert_eq!(seen_units.len(), 3, "{seen_units:?}");
}

#[test]
fn unknown_or_missing_mode_falls_back_to_disk_activity() {
    let mut widget = IoNetworkWidget::default();
    let heading = |w: &IoNetworkWidget| texts(&render(w, WidgetSize::Small2x2))[0].clone();
    assert_eq!(heading(&widget), "磁碟活動");
    widget.on_init("mode = network").expect("init");
    assert_eq!(heading(&widget), "網路狀態");
    widget
        .on_config_changed("mode = something-else")
        .expect("config");
    assert_eq!(heading(&widget), "磁碟活動");
}

#[test]
fn only_the_active_mode_ingests_data_and_reacts_to_actions() {
    let mut widget = IoNetworkWidget::default();
    assert!(!widget.on_telemetry(&telemetry(5_000_000, 0)));
    assert!(widget.on_performance(&performance(1 << 20, 0, 1.0)));
    for action in ["toggle_metric", "toggle_unit", "next_drive", "copy_ip"] {
        assert!(!widget.on_action(action), "{action}");
    }
    // 切換後先等待新資料，不顯示隱藏期間收到的內容
    widget.on_config_changed("mode = network").expect("config");
    assert!(texts(&render(&widget, WidgetSize::Medium4x2)).contains(&"更新中…".to_string()));
    assert!(widget.on_telemetry(&telemetry(6_000_000, 0)));
    assert!(!widget.on_performance(&performance(9 << 20, 0, 9.0)));
    assert!(!widget.on_action("toggle_metric"));
    assert!(widget.on_action("toggle_unit"));
    widget
        .on_config_changed("mode = disk-space")
        .expect("config");
    assert!(widget.on_telemetry(&telemetry(0, 0)));
    let texts = texts(&render(&widget, WidgetSize::Medium4x2));
    assert!(texts.contains(&"612".to_string()), "{texts:?}");
    assert!(texts.iter().all(|t| !t.contains("bps")), "{texts:?}");
}

/// 切回某個模式：第一筆新資料就恢復，歷史與數值都不沿用離開前的內容。
#[test]
fn returning_to_a_mode_recovers_on_the_first_fresh_sample() {
    let headline = |w: &IoNetworkWidget| texts(&render(w, WidgetSize::Medium4x2));
    let has = |w: &IoNetworkWidget, text: &str| headline(w).iter().any(|t| t == text);

    let mut widget = IoNetworkWidget::default();
    widget.on_init("mode = network").expect("init");
    widget.on_telemetry(&telemetry_at(1_000, 9 << 20, 0));
    widget.on_config_changed("mode = disk-io").expect("config");
    widget.on_telemetry(&telemetry_at(5_000, 9 << 20, 0));
    widget.on_performance(&performance(7 << 20, 0, 5.0));
    assert!(has(&widget, "7.00"));

    widget.on_config_changed("mode = network").expect("config");
    // 宿主重新採集前重送的舊快照不算數
    assert!(!widget.on_telemetry(&telemetry_at(5_100, 9 << 20, 0)));
    assert!(has(&widget, "更新中…"));
    assert!(widget.on_telemetry(&telemetry_at(5_250, 2 << 20, 0)));
    assert!(has(&widget, "2.00") && has(&widget, "30 秒峰值 2.00 MB/s"));

    widget.on_config_changed("mode = disk-io").expect("config");
    widget.on_telemetry(&telemetry_at(9_000, 0, 0));
    assert!(!widget.on_performance(&performance(7 << 20, 0, 5.0)));
    assert!(has(&widget, "更新中…"));
    widget.on_telemetry(&telemetry_at(9_250, 0, 0));
    assert!(widget.on_performance(&performance(3 << 20, 0, 5.0)));
    assert!(has(&widget, "3.00") && has(&widget, "30 秒峰值 3.00 MB/s"));

    // 閒置（速率為 0）的相同快照仍立即採用，不會一直等待
    widget.on_telemetry(&telemetry_at(9_500, 0, 0));
    widget.on_performance(&performance(0, 0, 0.0));
    widget
        .on_config_changed("mode = disk-space")
        .expect("config");
    widget.on_config_changed("mode = disk-io").expect("config");
    widget.on_telemetry(&telemetry_at(9_750, 0, 0));
    assert!(widget.on_performance(&performance(0, 0, 0.0)));
    assert!(has(&widget, "0"));
}

/// 「N 秒峰值」以時間計算：與批次頻率無關，也不受漏拍影響。
#[test]
fn history_covers_the_same_seconds_whatever_the_batch_rate() {
    // 4 Hz：每秒仍只有一格，取該秒最高值；45 秒後峰值才離開視窗
    let mut history = FlowHistory::default();
    history.record(250, 900, 0, None);
    for ms in (500..45_000).step_by(250) {
        history.record(ms, 10, 5, None);
    }
    assert_eq!((history.len(), history.peak()), (45, Some(900)));
    // 窄的圖只畫最近 20 秒，峰值也只計這 20 秒
    history.begin_frame(WidgetSize::Small2x2);
    assert_eq!((history.window_secs(), history.peak()), (20, Some(10)));
    history.begin_frame(WidgetSize::Large4x4);
    history.record(45_250, 10, 5, None);
    assert_eq!((history.len(), history.peak()), (45, Some(10)));

    // 不規則到達：格數等於經過的秒數，缺漏的秒數以下一筆平均值補上
    let mut history = FlowHistory::default();
    for (ms, rate) in [(1_900, 800), (2_050, 20), (2_990, 40), (7_400, 30)] {
        history.record(ms, rate, 0, None);
    }
    assert_eq!(history.len(), 6);
    // 點數固定：前面還沒發生的時間補上「沒有資料」的點，不列入峰值
    let chart = &charts(&history.chart())[0];
    assert_eq!(chart.len(), 45);
    assert!(chart[..39].iter().all(|v| v.is_sign_negative()));
    assert_eq!(chart[39..], [800.0, 40.0, 30.0, 30.0, 30.0, 30.0]);
    // 格子從第一筆（1.9 秒）起算：第 46 秒仍在視窗內，第 47 秒離開
    history.record(46_000, 30, 0, None);
    assert_eq!(history.peak(), Some(800));
    history.record(47_000, 30, 0, None);
    assert_eq!(history.peak(), Some(40));

    // 中斷超過整個視窗（睡眠、全螢幕暫停）或時鐘大幅回撥：重新開始
    history.record(200_000, 7, 0, None);
    assert_eq!((history.len(), history.peak()), (1, Some(7)));
    history.record(100_000, 6, 0, None);
    assert_eq!((history.len(), history.peak()), (1, Some(6)));
    // 校時回撥一兩秒：併入目前這一格
    history.record(98_500, 9, 0, None);
    assert_eq!((history.len(), history.peak()), (1, Some(9)));
}

/// 每拍落在整秒附近、早晚幾十毫秒：每拍剛好一格，不會一次兩格、下一次不動。
#[test]
fn beats_near_a_whole_second_move_the_chart_one_step() {
    let mut history = FlowHistory::default();
    history.record(999_980, 1, 0, None);
    let mut last = charts(&history.chart())[0].clone();
    for beat in 1..200_u64 {
        let late = [0, 40, 0, 15][usize::try_from(beat % 4).unwrap_or(0)];
        history.record(999_980 + beat * 1_000 + late, beat % 97, 0, None);
        let now = charts(&history.chart())[0].clone();
        assert_eq!(now[..44], last[1..], "第 {beat} 拍");
        last = now;
    }
}

#[test]
fn unchanged_config_push_keeps_what_the_user_toggled_on_the_card() {
    let config = "mode = network\nnetwork_display_style = sparkline\ndecimal_bits = false";
    let mut widget = IoNetworkWidget::default();
    widget.on_init(config).expect("init");
    widget.on_telemetry(&telemetry(5_000_000, 0));
    assert!(widget.on_action("toggle_unit"));
    widget.on_config_changed(config).expect("config");
    let texts = texts(&render(&widget, WidgetSize::Small2x2));
    assert!(texts.contains(&"Mbps".to_string()), "{texts:?}");
}

/// 標題列不參與高度分配，否則標題會隨內容多寡上下漂移。
#[test]
fn heading_row_keeps_its_height_in_every_layout() {
    for mode in ["disk-io", "disk-space", "network"] {
        let mut widget = IoNetworkWidget::default();
        widget.on_init(&format!("mode = {mode}")).expect("init");
        widget.on_telemetry(&telemetry(1, 1));
        widget.on_performance(&performance(1, 1, 1.0));
        for size in titled_sizes() {
            let flat = widget.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0));
            if matches!(flat[1].kind, FlatNodeKind::HStack) {
                assert!(
                    flat[1].style.flex_grow.abs() < f32::EPSILON,
                    "{mode} {size:?}"
                );
            }
        }
    }
}

#[path = "../../shown_telemetry.rs"]
mod shown_telemetry;

/// 看不到的頻道不該採集：Manifest 列出的尺寸與每一種外觀實際畫出來的一致。
#[test]
fn the_manifest_knows_which_sizes_show_each_channel() {
    use deskkit_sdk::{
        DiskIoDevice, DiskIoSnapshot, DiskSnapshot, DiskVolumeSnapshot, MaskedTelemetryBatch,
        NetworkSnapshot, PerformanceBatch,
    };
    const GB: u64 = 1 << 30;

    let mut looks = Vec::new();
    for (mode, key, styles) in [
        ("disk-io", "disk_io_display_style", &["trend", "ring"][..]),
        (
            "disk-space",
            "disk_space_display_style",
            &["ring_hero", "bars_list", "minimal_cards"][..],
        ),
        (
            "network",
            "network_display_style",
            &["sparkline", "speed_gauges", "compact_cards"][..],
        ),
    ] {
        for style in styles {
            looks.push(format!("mode = {mode}\n{key} = {style}"));
        }
    }
    let loads = [1_u8, 9].map(|load| {
        (1..6_u64)
            .map(|second| {
                let part = u64::from(load);
                let batch = MaskedTelemetryBatch {
                    timestamp_ms: 1_796_901_472_000 + second * 1_000,
                    network: Some(NetworkSnapshot {
                        interface_name: "乙太網路".to_string(),
                        is_connected: true,
                        rx_bytes_per_sec: part * 1_000_000,
                        tx_bytes_per_sec: part * 50_000,
                        ..NetworkSnapshot::default()
                    }),
                    disk: Some(DiskSnapshot {
                        volumes: vec![DiskVolumeSnapshot {
                            mount: "C:\\".to_string(),
                            used_bytes: part * 100 * GB,
                            total_bytes: 1_000 * GB,
                            free_bytes: (10 - part) * 100 * GB,
                            used_pct: f32::from(load) * 10.0,
                        }],
                    }),
                    ..MaskedTelemetryBatch::default()
                };
                let performance = PerformanceBatch {
                    disk_io: Some(DiskIoSnapshot {
                        devices: vec![DiskIoDevice {
                            name: "0 C:".to_string(),
                            read_bytes_per_sec: part * 2_000_000,
                            write_bytes_per_sec: part * 1_000_000,
                            active_pct: f32::from(load) * 10.0,
                        }],
                    }),
                    ..PerformanceBatch::default()
                };
                (batch, performance)
            })
            .collect::<Vec<_>>()
    });
    shown_telemetry::assert_manifest_matches_the_cards::<IoNetworkWidget>(
        include_str!("../manifest.toml"),
        &looks,
        &loads,
    );
}
