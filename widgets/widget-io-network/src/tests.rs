use deskkit_sdk::{
    DiskIoDevice, DiskIoSnapshot, DiskSnapshot, DiskVolumeSnapshot, NetworkSnapshot, ThemeMode,
    WidgetSize,
};

use super::*;
use crate::shared::Rate;
use crate::test_support::{SIZES, chart_widths, texts};

fn render(widget: &IoNetworkWidget, size: WidgetSize) -> UiNode {
    widget.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
}

fn telemetry(rx: u64, tx: u64) -> MaskedTelemetryBatch {
    MaskedTelemetryBatch {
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
const CHART_CONFIGS: [&str; 5] = [
    "mode = disk-io\ndisk_io_display_style = trend",
    "mode = disk-io\ndisk_io_display_style = ring",
    "mode = network\nnetwork_display_style = sparkline",
    "mode = network\nnetwork_display_style = speed_gauges",
    "mode = network\nnetwork_display_style = compact_cards",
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
    assert_eq!(Rate::waiting().text(), "--");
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
                widget.on_telemetry(&telemetry(rate, rate / 7));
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
                    assert!(widths.iter().flatten().all(|w| *w > 60.0), "{config}");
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
fn only_the_visible_mode_requests_redraws_or_reacts_to_actions() {
    let mut widget = IoNetworkWidget::default();
    assert!(!widget.on_telemetry(&telemetry(5_000_000, 0)));
    assert!(widget.on_performance(&performance(1, 1, 1.0)));
    for action in ["toggle_metric", "toggle_unit", "next_drive", "copy_ip"] {
        assert!(!widget.on_action(action), "{action}");
    }
    widget.on_config_changed("mode = network").expect("config");
    assert!(widget.on_telemetry(&telemetry(6_000_000, 0)));
    assert!(!widget.on_performance(&performance(2, 2, 2.0)));
    assert!(!widget.on_action("toggle_metric"));
    assert!(widget.on_action("toggle_unit"));
    // 切到儲存空間：沒有殘留網路的內容，且隱藏期間的動作沒有改到它
    widget
        .on_config_changed("mode = disk-space")
        .expect("config");
    let texts = texts(&render(&widget, WidgetSize::Medium4x2));
    assert!(texts.contains(&"612".to_string()), "{texts:?}");
    assert!(texts.iter().all(|t| !t.contains("bps")), "{texts:?}");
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
        for size in SIZES {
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
