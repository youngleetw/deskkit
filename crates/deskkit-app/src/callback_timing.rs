//! `--dry-run` 的回呼耗時與 `on-render` 回傳量統計：每個小工具的每種回呼各跑多次，
//! 報告最大與中位數耗時、最大節點數與文字量，用來確認沙盒的期限與上限不會誤殺正常小工具。

#![forbid(unsafe_code)]

use deskkit_common::{MaskedTelemetryBatch, PerformanceBatch, ThemeMode};
use deskkit_runtime::{
    ComponentFrameContext, RuntimeError, SandboxedComponentWidget, render_output_stats,
};

/// 每種回呼量測的次數（`on-render` 另乘上尺寸 × 主題）。
pub const ROUNDS: usize = 12;

/// 單一回呼的耗時樣本（微秒）。
#[derive(Debug, Clone, Default)]
pub struct Samples(Vec<u64>);

impl Samples {
    fn push(&mut self, us: u64) {
        self.0.push(us);
    }

    /// 最大值（沒有樣本時為 0）。
    #[must_use]
    pub fn max(&self) -> u64 {
        self.0.iter().copied().max().unwrap_or(0)
    }

    /// 中位數（沒有樣本時為 0）。
    #[must_use]
    pub fn median(&self) -> u64 {
        let mut sorted = self.0.clone();
        sorted.sort_unstable();
        sorted.get(sorted.len() / 2).copied().unwrap_or(0)
    }
}

/// 一個小工具的量測結果。
#[derive(Debug, Clone, Default)]
pub struct CallbackProfile {
    /// `on-init`
    pub init: Samples,
    /// `on-telemetry`（含進階效能批次）
    pub telemetry: Samples,
    /// `on-wakeup`
    pub wakeup: Samples,
    /// `on-render`（所有尺寸與主題）
    pub render: Samples,
    /// 單次 `on-render` 的最大節點數
    pub max_nodes: usize,
    /// 單次 `on-render` 的最大文字位元組
    pub max_text_bytes: usize,
    /// 單次 `on-render` 的最長字串位元組
    pub longest_string: usize,
}

/// 量測一個已載入（已 `on-init`）的小工具。`init_config` 是重新量測 `on-init` 用的設定字串。
///
/// # Errors
/// 任一回呼失敗（含超過期限、慢呼叫或回傳量上限）時回傳該錯誤。
pub fn profile_widget(
    sandbox: &mut SandboxedComponentWidget,
    init_config: &str,
    batch: &MaskedTelemetryBatch,
    performance: &PerformanceBatch,
    now_ms: u64,
) -> Result<CallbackProfile, RuntimeError> {
    let mut profile = CallbackProfile::default();
    let sizes = sandbox.manifest().widget.sizes.clone();
    for round in 0..ROUNDS {
        let ts = now_ms + u64::try_from(round).unwrap_or(0) * 1_000;
        let (_, m) = sandbox.on_telemetry_with_performance(batch, performance)?;
        profile.telemetry.push(m.elapsed_us);
        let (_, m) = sandbox.on_wakeup(ts)?;
        profile.wakeup.push(m.elapsed_us);
        for &size in &sizes {
            let (w, h) = size.dip_dimensions();
            for theme in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::HighContrast] {
                let (nodes, m) = sandbox.on_render(ComponentFrameContext {
                    size,
                    width_dip: w,
                    height_dip: h,
                    dpi_scale: 1.0,
                    theme,
                    accent_rgba: 0x0A84_FFFF,
                    timestamp_ms: ts,
                })?;
                profile.render.push(m.elapsed_us);
                let stats = render_output_stats(&nodes);
                profile.max_nodes = profile.max_nodes.max(stats.nodes);
                profile.max_text_bytes = profile.max_text_bytes.max(stats.text_bytes);
                profile.longest_string = profile.longest_string.max(stats.longest_string);
            }
        }
    }
    for _ in 0..3 {
        profile.init.push(sandbox.on_init(init_config)?.elapsed_us);
    }
    Ok(profile)
}

/// 一行報告（微秒換成毫秒，保留兩位小數）。
#[must_use]
pub fn format_profile(id: &str, p: &CallbackProfile) -> String {
    let ms = |us: u64| {
        format!(
            "{:.2}",
            f64::from(u32::try_from(us).unwrap_or(u32::MAX)) / 1000.0
        )
    };
    format!(
        "[TIMING] {id}: init max {} ms | telemetry p50 {} / max {} ms | wakeup p50 {} / max {} ms | render p50 {} / max {} ms | nodes ≤ {} | text ≤ {} B | longest string {} B",
        ms(p.init.max()),
        ms(p.telemetry.median()),
        ms(p.telemetry.max()),
        ms(p.wakeup.median()),
        ms(p.wakeup.max()),
        ms(p.render.median()),
        ms(p.render.max()),
        p.max_nodes,
        p.max_text_bytes,
        p.longest_string,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_report_max_and_median() {
        let mut s = Samples::default();
        assert_eq!((s.max(), s.median()), (0, 0));
        for v in [5, 1, 9, 3, 7] {
            s.push(v);
        }
        assert_eq!(s.max(), 9);
        assert_eq!(s.median(), 5);
        let p = CallbackProfile {
            render: s,
            max_nodes: 42,
            ..CallbackProfile::default()
        };
        let line = format_profile("com.example.x", &p);
        assert!(line.contains("render p50 0.01 / max 0.01 ms"), "{line}");
        assert!(line.contains("nodes ≤ 42"), "{line}");
    }
}
