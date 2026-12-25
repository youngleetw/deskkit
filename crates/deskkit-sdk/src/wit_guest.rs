//! `wit/widget.wit` Guest 端自動綁定與型別轉換橋接層（僅於 `wasm-component` feature 啟用）。
//!
//! 本模組集中封裝 `wit_bindgen::generate!` 產生的 WASM Component C-ABI 邊界，
//! 讓所有官方與第三方小工具 crate 無需手寫任何 FFI 或 `unsafe` 程式碼。

#![allow(unsafe_code)]
#![allow(missing_docs)]
#![allow(clippy::all, clippy::pedantic)]

use crate::{
    AlignMode, AudioSnapshot, BatterySnapshot, CpuSnapshot, DiskSnapshot, DiskVolumeSnapshot,
    FlatNodeKind, FlatUiNode, FrameContext as SdkFrameContext, GpuSnapshot, Hue, JustifyMode,
    MaskedTelemetryBatch as SdkMaskedTelemetryBatch, MediaSnapshot, MemorySnapshot,
    NetworkSnapshot, SemanticColor, StyleProps, SystemSnapshot, ThemeMode, WidgetSize,
    WirelessBatteryDetails, WirelessDeviceBattery, WirelessDeviceKind,
};
use crate::{BatteryPart, BatteryPartKind};
use crate::{
    CpuCoreSample, CpuCoresSnapshot, DiskIoDevice, DiskIoSnapshot, GpuDetailSnapshot,
    GpuEngineUsage, MemoryDetailSnapshot, PerformanceBatch, ProcessSample, ProcessSnapshot,
    ThermalZone,
};

wit_bindgen::generate!({
    path: "../../wit",
    world: "widget",
    pub_export_macro: true,
    export_macro_name: "__export_wit_widget",
});

pub use deskkit::widget::host_api;
pub use deskkit::widget::notifications;
pub use deskkit::widget::telemetry as wit_telemetry;
pub use deskkit::widget::types as wit_types;

/// 將 SDK 通知轉為 WIT `notifications.notification`。
#[must_use]
pub fn to_wit_notification(n: &crate::Notification) -> notifications::Notification {
    notifications::Notification {
        title: n.title.clone(),
        body: n.body.clone(),
        urgency: match n.urgency {
            crate::Urgency::Passive => notifications::Urgency::Passive,
            crate::Urgency::Normal => notifications::Urgency::Normal,
            crate::Urgency::TimeSensitive => notifications::Urgency::TimeSensitive,
        },
        on_click: match n.on_click {
            crate::ClickAction::None => notifications::ClickAction::None,
            crate::ClickAction::RevealWidget => notifications::ClickAction::RevealWidget,
            crate::ClickAction::OpenSettings => notifications::ClickAction::OpenSettings,
        },
        expires_after_secs: n.expires_after_secs,
    }
}

/// 將 WIT `notify-error` 轉為 SDK [`crate::NotifyError`]。
#[must_use]
pub fn from_wit_notify_error(e: notifications::NotifyError) -> crate::NotifyError {
    match e {
        notifications::NotifyError::PermissionDenied => crate::NotifyError::PermissionDenied,
        notifications::NotifyError::Invalid => crate::NotifyError::Invalid,
        notifications::NotifyError::RateLimited => crate::NotifyError::RateLimited,
        notifications::NotifyError::QuotaExceeded => crate::NotifyError::QuotaExceeded,
    }
}

/// 將 WIT `frame-context` 轉為 SDK [`SdkFrameContext`]。
#[must_use]
pub fn from_wit_ctx(c: wit_types::FrameContext) -> SdkFrameContext {
    let size = match c.size {
        wit_types::WidgetSize::Small2x2 => WidgetSize::Small2x2,
        wit_types::WidgetSize::Medium4x2 => WidgetSize::Medium4x2,
        wit_types::WidgetSize::Large4x4 => WidgetSize::Large4x4,
        wit_types::WidgetSize::Xlarge6x4 => WidgetSize::XLarge6x4,
        wit_types::WidgetSize::Narrow1x2 => WidgetSize::Narrow1x2,
        wit_types::WidgetSize::Short2x1 => WidgetSize::Short2x1,
        wit_types::WidgetSize::Tall2x4 => WidgetSize::Tall2x4,
    };
    let theme = match c.theme {
        wit_types::ThemeMode::Light => ThemeMode::Light,
        wit_types::ThemeMode::Dark => ThemeMode::Dark,
        wit_types::ThemeMode::Tinted => ThemeMode::Tinted,
        wit_types::ThemeMode::HighContrast => ThemeMode::HighContrast,
    };
    SdkFrameContext {
        size,
        width_dip: c.width_dip,
        height_dip: c.height_dip,
        dpi_scale: c.dpi_scale,
        theme,
        accent_rgba: c.accent_rgba,
        timestamp_ms: c.timestamp_ms,
    }
}

fn from_wit_process(p: wit_telemetry::ProcessSample) -> ProcessSample {
    ProcessSample {
        name: p.name,
        instances: p.instances,
        cpu_pct: p.cpu_pct,
        memory_bytes: p.memory_bytes,
    }
}

/// 將 WIT `masked-telemetry-batch` 拆為 SDK 基礎批次 [`SdkMaskedTelemetryBatch`] 與進階效能批次 [`PerformanceBatch`]。
#[must_use]
pub fn from_wit_batch(
    b: wit_telemetry::MaskedTelemetryBatch,
) -> (SdkMaskedTelemetryBatch, PerformanceBatch) {
    let performance = PerformanceBatch {
        cpu_cores: b.cpu_cores.map(|c| CpuCoresSnapshot {
            cores: c
                .cores
                .into_iter()
                .map(|core| CpuCoreSample {
                    utility_pct: core.utility_pct,
                    frequency_mhz: core.frequency_mhz,
                })
                .collect(),
        }),
        processes: b.processes.map(|p| ProcessSnapshot {
            top_cpu: p.top_cpu.into_iter().map(from_wit_process).collect(),
            top_memory: p.top_memory.into_iter().map(from_wit_process).collect(),
            process_count: p.process_count,
            thread_count: p.thread_count,
        }),
        disk_io: b.disk_io.map(|d| DiskIoSnapshot {
            devices: d
                .devices
                .into_iter()
                .map(|dev| DiskIoDevice {
                    name: dev.name,
                    read_bytes_per_sec: dev.read_bytes_per_sec,
                    write_bytes_per_sec: dev.write_bytes_per_sec,
                    active_pct: dev.active_pct,
                })
                .collect(),
        }),
        gpu_detail: b.gpu_detail.map(|g| GpuDetailSnapshot {
            adapter_name: g.adapter_name,
            engines: g
                .engines
                .into_iter()
                .map(|e| GpuEngineUsage {
                    kind: e.kind,
                    utilization_pct: e.utilization_pct,
                })
                .collect(),
            dedicated_used_bytes: g.dedicated_used_bytes,
            dedicated_total_bytes: g.dedicated_total_bytes,
            shared_used_bytes: g.shared_used_bytes,
            shared_total_bytes: g.shared_total_bytes,
            temperature_c: g.temperature_c,
        }),
        memory_detail: b.memory_detail.map(|m| MemoryDetailSnapshot {
            committed_bytes: m.committed_bytes,
            commit_limit_bytes: m.commit_limit_bytes,
            cached_bytes: m.cached_bytes,
            kernel_paged_bytes: m.kernel_paged_bytes,
            kernel_nonpaged_bytes: m.kernel_nonpaged_bytes,
        }),
        thermal_zones: b.thermal_zones.map(|zones| {
            zones
                .into_iter()
                .map(|z| ThermalZone {
                    name: z.name,
                    celsius: z.celsius,
                })
                .collect()
        }),
    };
    let base = SdkMaskedTelemetryBatch {
        timestamp_ms: b.timestamp_ms,
        cpu: b.cpu.map(|c| CpuSnapshot {
            total_utility_pct: c.total_utility_pct,
            frequency_mhz: c.frequency_mhz,
            logical_cores: c.logical_cores,
        }),
        memory: b.memory.map(|m| MemorySnapshot {
            used_bytes: m.used_bytes,
            total_bytes: m.total_bytes,
            available_bytes: m.available_bytes,
            used_pct: m.used_pct,
        }),
        network: b.network.map(|n| NetworkSnapshot {
            interface_name: n.interface_name,
            is_connected: n.is_connected,
            rx_bytes_per_sec: n.rx_bytes_per_sec,
            tx_bytes_per_sec: n.tx_bytes_per_sec,
            wifi_ssid: n.wifi_ssid,
            wifi_signal_pct: n.wifi_signal_pct,
            latency_ms: n.latency_ms,
            local_ipv4: n.local_ipv4,
        }),
        battery: b.battery.map(|bat| BatterySnapshot {
            percent: bat.percent,
            ac_powered: bat.ac_powered,
            battery_saver: bat.battery_saver,
            remaining_secs: bat.remaining_secs,
            designed_capacity_mwh: bat.designed_capacity_mwh,
            full_charged_capacity_mwh: bat.full_charged_capacity_mwh,
            health_pct: bat.health_pct,
            cycle_count: bat.cycle_count,
        }),
        disk: b.disk.map(|d| DiskSnapshot {
            volumes: d
                .volumes
                .into_iter()
                .map(|v| DiskVolumeSnapshot {
                    mount: v.mount,
                    used_bytes: v.used_bytes,
                    total_bytes: v.total_bytes,
                    free_bytes: v.free_bytes,
                    used_pct: v.used_pct,
                })
                .collect(),
        }),
        audio: b.audio.map(|a| AudioSnapshot {
            volume_pct: a.volume_pct,
            muted: a.muted,
        }),
        system: b.system.map(|s| SystemSnapshot {
            uptime_secs: s.uptime_secs,
        }),
        wireless_devices: b.wireless_devices.map(|devices| {
            devices
                .into_iter()
                .map(|d| from_wit_wireless(d, b.timestamp_ms))
                .collect()
        }),
        gpu: b.gpu.map(|g| GpuSnapshot {
            utilization_pct: g.utilization_pct,
            vram_used_bytes: g.vram_used_bytes,
            vram_total_bytes: g.vram_total_bytes,
            adapter_name: g.adapter_name,
        }),
        media: b.media.map(|m| MediaSnapshot {
            title: m.title,
            artist: m.artist,
            album: m.album,
            source_app: m.source_app,
            is_playing: m.is_playing,
            position_secs: m.position_secs,
            duration_secs: m.duration_secs,
        }),
        // 時間軸以設定鍵 `media_timeline_state` 送達
        media_timeline: None,
    };
    (base, performance)
}

fn from_wit_wireless(
    d: wit_telemetry::WirelessDeviceBattery,
    now_ms: u64,
) -> WirelessDeviceBattery {
    let parts: Vec<BatteryPart> = [
        (BatteryPartKind::Left, d.left),
        (BatteryPartKind::Right, d.right),
        (BatteryPartKind::Case, d.case),
    ]
    .into_iter()
    .filter_map(|(kind, part)| {
        part.map(|p| BatteryPart {
            kind,
            percent: p.percent,
            charging: p.charging,
        })
    })
    .collect();
    let old_since_ms = d
        .age_secs
        .map(|age| now_ms.saturating_sub(age.saturating_mul(1_000)));
    let has_details = !parts.is_empty() || old_since_ms.is_some() || d.charging_unknown;
    WirelessDeviceBattery {
        name: d.name,
        kind: from_wit_wireless_kind(d.kind),
        percent: d.percent,
        charging: d.charging,
        protocol: d.protocol,
        details: has_details.then(|| WirelessBatteryDetails {
            parts,
            old_since_ms,
            charging_unknown: d.charging_unknown,
            ..WirelessBatteryDetails::default()
        }),
    }
}

fn from_wit_wireless_kind(kind: wit_telemetry::WirelessDeviceKind) -> WirelessDeviceKind {
    match kind {
        wit_telemetry::WirelessDeviceKind::Mouse => WirelessDeviceKind::Mouse,
        wit_telemetry::WirelessDeviceKind::Keyboard => WirelessDeviceKind::Keyboard,
        wit_telemetry::WirelessDeviceKind::Headset => WirelessDeviceKind::Headset,
        wit_telemetry::WirelessDeviceKind::Gamepad => WirelessDeviceKind::Gamepad,
        wit_telemetry::WirelessDeviceKind::Other => WirelessDeviceKind::Other,
    }
}

/// 將 SDK 扁平化 [`FlatUiNode`] 陣列轉為 WIT v0.3.0 `list<ui-node>`（零 JSON 序列化）。
#[must_use]
pub fn to_wit_nodes(nodes: Vec<FlatUiNode>) -> Vec<wit_types::UiNode> {
    nodes
        .into_iter()
        .map(|n| wit_types::UiNode {
            id: n.id,
            parent: n.parent,
            kind: to_wit_kind(n.kind),
            style: to_wit_style(n.style),
            accessible_label: n.accessible_label,
        })
        .collect()
}

fn to_wit_color(c: SemanticColor) -> wit_types::SemanticColor {
    match c {
        SemanticColor::Primary => wit_types::SemanticColor::Primary,
        SemanticColor::Secondary => wit_types::SemanticColor::Secondary,
        SemanticColor::Accent => wit_types::SemanticColor::Accent,
        SemanticColor::Success => wit_types::SemanticColor::Success,
        SemanticColor::Warning => wit_types::SemanticColor::Warning,
        SemanticColor::Danger => wit_types::SemanticColor::Danger,
        SemanticColor::Tertiary => wit_types::SemanticColor::Tertiary,
        SemanticColor::Purple => wit_types::SemanticColor::Purple,
        SemanticColor::Coral => wit_types::SemanticColor::Coral,
        SemanticColor::Teal => wit_types::SemanticColor::Teal,
        SemanticColor::Hue(Hue::Sky) => wit_types::SemanticColor::HueSky,
        SemanticColor::Hue(Hue::Cyan) => wit_types::SemanticColor::HueCyan,
        SemanticColor::Hue(Hue::Indigo) => wit_types::SemanticColor::HueIndigo,
        SemanticColor::Hue(Hue::Violet) => wit_types::SemanticColor::HueViolet,
        SemanticColor::Hue(Hue::Pink) => wit_types::SemanticColor::HuePink,
        SemanticColor::Hue(Hue::Leaf) => wit_types::SemanticColor::HueLeaf,
        SemanticColor::Hue(Hue::Lime) => wit_types::SemanticColor::HueLime,
        SemanticColor::Hue(Hue::Bronze) => wit_types::SemanticColor::HueBronze,
        SemanticColor::Hue(Hue::Graphite) => wit_types::SemanticColor::HueGraphite,
        SemanticColor::Water => wit_types::SemanticColor::Water,
    }
}

fn to_wit_style(s: StyleProps) -> wit_types::StyleProps {
    wit_types::StyleProps {
        gap: s.gap,
        padding: s.padding,
        flex_grow: s.flex_grow,
        align: match s.align {
            AlignMode::Start => wit_types::AlignMode::Start,
            AlignMode::Center => wit_types::AlignMode::Center,
            AlignMode::End => wit_types::AlignMode::End,
            AlignMode::Stretch => wit_types::AlignMode::Stretch,
        },
        justify: match s.justify {
            JustifyMode::Start => wit_types::JustifyMode::Start,
            JustifyMode::Center => wit_types::JustifyMode::Center,
            JustifyMode::End => wit_types::JustifyMode::End,
            JustifyMode::SpaceBetween => wit_types::JustifyMode::SpaceBetween,
        },
        width_dip: s.width_dip,
        min_width_dip: s.min_width_dip,
        max_width_dip: s.max_width_dip,
        flex_basis_zero: s.flex_basis_zero,
    }
}

fn to_wit_kind(kind: FlatNodeKind) -> wit_types::NodeKind {
    match kind {
        FlatNodeKind::VStack => wit_types::NodeKind::Vstack,
        FlatNodeKind::HStack => wit_types::NodeKind::Hstack,
        FlatNodeKind::Grid { columns } => wit_types::NodeKind::Grid(columns),
        FlatNodeKind::Spacer => wit_types::NodeKind::Spacer,
        FlatNodeKind::Text {
            content,
            size,
            weight,
            color,
            tabular_nums,
            ellipsis,
        } => wit_types::NodeKind::Text(wit_types::TextProps {
            content,
            size,
            weight,
            color: to_wit_color(color),
            tabular_nums,
            ellipsis,
        }),
        FlatNodeKind::RingGauge {
            label,
            ratio,
            value_text,
            color,
            value_font_size,
            stroke_width,
        } => wit_types::NodeKind::RingGauge(wit_types::RingProps {
            label,
            ratio,
            value_text,
            color: to_wit_color(color),
            value_font_size,
            stroke_width,
        }),
        FlatNodeKind::ArcGauge {
            label,
            ratio,
            value_text,
            color,
            value_font_size,
            stroke_width,
        } => wit_types::NodeKind::ArcGauge(wit_types::RingProps {
            label,
            ratio,
            value_text,
            color: to_wit_color(color),
            value_font_size,
            stroke_width,
        }),
        FlatNodeKind::AnalogClock {
            hour,
            minute,
            second,
            show_seconds,
            minimal_face,
        } => wit_types::NodeKind::AnalogClock(wit_types::ClockProps {
            hour,
            minute,
            second,
            show_seconds,
            minimal_face,
        }),
        FlatNodeKind::ProgressBar {
            label,
            ratio,
            value_text,
            color,
        } => wit_types::NodeKind::ProgressBar(wit_types::ProgressProps {
            label,
            ratio,
            value_text,
            color: to_wit_color(color),
        }),
        FlatNodeKind::RangeBar {
            start,
            end,
            marker,
            start_color,
            end_color,
        } => wit_types::NodeKind::RangeBar(wit_types::RangeBarProps {
            start,
            end,
            marker,
            start_color: to_wit_color(start_color),
            end_color: to_wit_color(end_color),
        }),
        FlatNodeKind::Divider { vertical } => wit_types::NodeKind::Divider(vertical),
        FlatNodeKind::Sparkline {
            primary,
            secondary,
            auto_scale,
            color,
            grid_lines,
        } => wit_types::NodeKind::Sparkline(wit_types::SparklineProps {
            primary,
            secondary,
            auto_scale,
            color: to_wit_color(color),
            grid_lines,
        }),
        FlatNodeKind::Button {
            action_id,
            label,
            icon,
            size_hint,
        } => wit_types::NodeKind::Button(wit_types::ButtonProps {
            action_id,
            label,
            icon,
            size_hint,
        }),
        FlatNodeKind::Image {
            asset_id,
            corner_radius,
        } => wit_types::NodeKind::Image(wit_types::ImageProps {
            asset_id,
            corner_radius,
        }),
        FlatNodeKind::Slider {
            action_id,
            ratio,
            color,
        } => wit_types::NodeKind::Slider(wit_types::SliderProps {
            action_id,
            ratio,
            color: to_wit_color(color),
        }),
    }
}
