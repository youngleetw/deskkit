//! `wit/widget.wit` v0.2 Guest 端自動綁定與型別轉換橋接層（僅於 `wasm-component` feature 啟用）。
//!
//! 本模組集中封裝 `wit_bindgen::generate!` 產生的 WASM Component C-ABI 邊界，
//! 讓所有官方與第三方小工具 crate 無需手寫任何 FFI 或 `unsafe` 程式碼。

#![allow(unsafe_code)]
#![allow(missing_docs)]
#![allow(clippy::all, clippy::pedantic)]

use crate::{
    AlignMode, AudioSnapshot, BatterySnapshot, CpuSnapshot, DiskSnapshot, DiskVolumeSnapshot,
    FlatNodeKind, FlatUiNode, FrameContext as SdkFrameContext, GpuSnapshot, JustifyMode,
    MaskedTelemetryBatch as SdkMaskedTelemetryBatch, MemorySnapshot, NetworkSnapshot,
    SemanticColor, StyleProps, SystemSnapshot, ThemeMode, WidgetSize, WirelessDeviceBattery,
    WirelessDeviceKind,
};

wit_bindgen::generate!({
    path: "../../wit",
    world: "widget",
    pub_export_macro: true,
    export_macro_name: "__export_wit_widget",
});

pub use deskkit::widget::host_api;
pub use deskkit::widget::telemetry as wit_telemetry;
pub use deskkit::widget::types as wit_types;

/// 將 WIT `frame-context` 轉為 SDK [`SdkFrameContext`]。
#[must_use]
pub fn from_wit_ctx(c: wit_types::FrameContext) -> SdkFrameContext {
    let size = match c.size {
        wit_types::WidgetSize::Small2x2 => WidgetSize::Small2x2,
        wit_types::WidgetSize::Medium4x2 => WidgetSize::Medium4x2,
        wit_types::WidgetSize::Large4x4 => WidgetSize::Large4x4,
        wit_types::WidgetSize::Xlarge6x4 => WidgetSize::XLarge6x4,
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

/// 將 WIT `masked-telemetry-batch` 轉為 SDK [`SdkMaskedTelemetryBatch`]。
#[must_use]
pub fn from_wit_batch(b: wit_telemetry::MaskedTelemetryBatch) -> SdkMaskedTelemetryBatch {
    SdkMaskedTelemetryBatch {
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
                .map(|d| WirelessDeviceBattery {
                    name: d.name,
                    kind: from_wit_wireless_kind(d.kind),
                    percent: d.percent,
                    charging: d.charging,
                    protocol: d.protocol,
                })
                .collect()
        }),
        gpu: b.gpu.map(|g| GpuSnapshot {
            utilization_pct: g.utilization_pct,
            vram_used_bytes: g.vram_used_bytes,
            vram_total_bytes: g.vram_total_bytes,
            adapter_name: g.adapter_name,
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

/// 將 SDK 扁平化 [`FlatUiNode`] 陣列轉為 WIT v0.2 `list<ui-node>`（零 JSON 序列化）。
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
        } => wit_types::NodeKind::RingGauge(wit_types::RingProps {
            label,
            ratio,
            value_text,
            color: to_wit_color(color),
        }),
        FlatNodeKind::ArcGauge {
            label,
            ratio,
            value_text,
            color,
        } => wit_types::NodeKind::ArcGauge(wit_types::RingProps {
            label,
            ratio,
            value_text,
            color: to_wit_color(color),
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
        FlatNodeKind::Sparkline {
            primary,
            secondary,
            auto_scale,
            color,
        } => wit_types::NodeKind::Sparkline(wit_types::SparklineProps {
            primary,
            secondary,
            auto_scale,
            color: to_wit_color(color),
        }),
        FlatNodeKind::Button {
            action_id,
            label,
            icon,
        } => wit_types::NodeKind::Button(wit_types::ButtonProps {
            action_id,
            label,
            icon,
        }),
        FlatNodeKind::Image {
            asset_id,
            corner_radius,
        } => wit_types::NodeKind::Image(wit_types::ImageProps {
            asset_id,
            corner_radius,
        }),
    }
}
