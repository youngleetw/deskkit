//! 各小工具測試共用：由實際畫面判斷每個模式、每種尺寸看得到哪些遙測頻道，
//! 與 `manifest.toml` 的 `telemetry_hidden_at` 對照。

use std::collections::BTreeMap;

use deskkit_sdk::{
    FlatUiNode, FrameContext, MaskedTelemetryBatch, PerformanceBatch, ThemeMode, Widget,
    WidgetManifest, WidgetSize,
};

/// 模式 → 頻道 → 看不到它的尺寸。
type Hidden = BTreeMap<String, BTreeMap<String, Vec<WidgetSize>>>;

/// 主機隨 `network.throughput` 一起採集、不是獨立頻道的權限。
const NOT_CHANNELS: [&str; 3] = ["network.interfaces", "network.wifi", "network.latency"];

/// 收過 `batches`（依 `manifest` 的權限遮罩，與宿主相同）之後，各尺寸的畫面。
fn cards<W: Widget + Default>(
    manifest: &WidgetManifest,
    config: &str,
    batches: &[(MaskedTelemetryBatch, PerformanceBatch)],
) -> Vec<Vec<FlatUiNode>> {
    let mut widget = W::default();
    assert!(widget.on_init(config).is_ok());
    for (batch, performance) in batches {
        widget.on_telemetry(&batch.mask_for_manifest(manifest));
        widget.on_performance(&performance.mask_for_manifest(manifest));
    }
    let now_ms = batches.last().map_or(0, |(batch, _)| batch.timestamp_ms);
    WidgetSize::ALL
        .into_iter()
        .map(|size| {
            let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            ctx.timestamp_ms = now_ms;
            widget.on_render_flat(&ctx)
        })
        .collect()
}

/// 有沒有這個頻道的資料畫面都一樣，才算看不到：`looks` 是每個模式的每一種外觀（第一行為 `mode = …`），
/// `loads` 是幾組不同的讀數。Manifest 必須列出這些組合，不多也不少。
pub fn assert_manifest_matches_the_cards<W: Widget + Default>(
    manifest: &str,
    looks: &[String],
    loads: &[Vec<(MaskedTelemetryBatch, PerformanceBatch)>],
) {
    let manifest = WidgetManifest::from_toml_str(manifest).expect("manifest");
    let mut found = Hidden::new();
    let modes = &manifest
        .config
        .iter()
        .find(|field| field.key == "mode")
        .expect("mode")
        .options;
    for mode in modes {
        let values = BTreeMap::from([("mode".to_string(), mode.value.clone())]);
        let looks: Vec<&String> = looks
            .iter()
            .filter(|look| look.lines().next() == Some(&format!("mode = {}", mode.value)))
            .collect();
        assert!(!looks.is_empty(), "沒有外觀：{}", mode.value);
        for channel in manifest.active_telemetry(&values) {
            if NOT_CHANNELS.contains(&channel.as_str()) {
                continue;
            }
            let mut without = manifest.clone();
            without.permissions.telemetry.retain(|c| c != channel);
            let mut hidden = WidgetSize::ALL.to_vec();
            for look in &looks {
                for batches in loads {
                    let full = cards::<W>(&manifest, look, batches);
                    let part = cards::<W>(&without, look, batches);
                    let same: Vec<WidgetSize> = WidgetSize::ALL
                        .into_iter()
                        .zip(full.iter().zip(&part))
                        .filter(|(_, (a, b))| a == b)
                        .map(|(size, _)| size)
                        .collect();
                    hidden.retain(|size| same.contains(size));
                }
            }
            if !hidden.is_empty() {
                found
                    .entry(mode.value.clone())
                    .or_default()
                    .insert(channel.clone(), hidden);
            }
        }
    }
    let mut listed = manifest.permissions.telemetry_hidden_at;
    for channels in listed.values_mut().chain(found.values_mut()) {
        for sizes in channels.values_mut() {
            sizes.sort_by_key(|size| WidgetSize::ALL.iter().position(|s| s == size));
        }
    }
    assert_eq!(listed, found, "左：Manifest，右：實際畫面");
}
