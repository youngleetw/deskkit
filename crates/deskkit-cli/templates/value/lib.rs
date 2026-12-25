//! 數值型小工具：一個會變動的數字，加上圓環或走勢圖。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::time::config_pairs;
use deskkit_sdk::{
    CARD_GAP_DIP, FrameContext, MaskedTelemetryBatch, NO_SAMPLE, RingBuffer, SemanticColor, UiNode,
    Widget, WidgetSize,
};

/// 卡片標題。
const TITLE: &str = "處理器";
/// 走勢圖的點數（每秒一點）。
const HISTORY: usize = 60;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Style {
    #[default]
    Ring,
    Trend,
}

#[derive(Debug)]
pub struct ValueWidget {
    style: Style,
    warn_at: u32,
    /// 畫面上的數值（整數百分比）；還沒收到資料時為 `None`
    shown: Option<u32>,
    history: RingBuffer<f32, HISTORY>,
}

impl Default for ValueWidget {
    fn default() -> Self {
        Self {
            style: Style::default(),
            warn_at: 80,
            shown: None,
            history: RingBuffer::new(),
        }
    }
}

impl ValueWidget {
    fn apply_config(&mut self, config: &str) {
        for (key, value) in config_pairs(config) {
            match key {
                "display_style" => {
                    self.style = if value == "trend" {
                        Style::Trend
                    } else {
                        Style::Ring
                    };
                }
                "warn_at" => self.warn_at = value.parse().unwrap_or(80),
                // 不認得的鍵一律忽略：宿主可能附加自己的鍵
                _ => {}
            }
        }
    }

    fn ratio(&self) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        let value = self.shown.unwrap_or(0) as f32;
        value / 100.0
    }

    fn value_text(&self) -> String {
        self.shown
            .map_or_else(|| "—".to_string(), |v| format!("{v}%"))
    }

    fn color(&self) -> SemanticColor {
        match self.shown {
            Some(value) if value >= self.warn_at => SemanticColor::Warning,
            _ => SemanticColor::Accent,
        }
    }

    fn ring(&self) -> UiNode {
        UiNode::RingGauge {
            label: TITLE.to_string(),
            ratio: self.ratio(),
            value_text: self.value_text(),
            color: self.color(),
        }
    }

    fn chart(&self) -> UiNode {
        // 還沒有資料的部分補上「沒有取樣」，走勢圖的寬度才不會隨點數改變
        let mut points = vec![NO_SAMPLE; HISTORY];
        let known = self.history.to_ordered_vec();
        let start = HISTORY - known.len().min(HISTORY);
        for (slot, value) in points[start..].iter_mut().zip(known) {
            *slot = value;
        }
        UiNode::Sparkline {
            points,
            secondary: None,
            auto_scale: false,
            color: self.color(),
        }
    }
}

fn title(text: &str) -> UiNode {
    UiNode::Text {
        content: text.to_string(),
        size: 13.0,
        weight: 600,
        color: SemanticColor::Secondary,
        tabular_nums: false,
        ellipsis: true,
    }
}

impl Widget for ValueWidget {
    fn id(&self) -> &'static str {
        "{{ID}}"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let Some(cpu) = &batch.cpu else {
            return false;
        };
        let pct = cpu.total_utility_pct.clamp(0.0, 100.0);
        self.history.push(pct / 100.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let shown = Some(pct.round() as u32);
        let changed = shown != self.shown;
        self.shown = shown;
        // 圓環只在數字改變時重畫；走勢圖每一筆都會往前走
        changed || self.style == Style::Trend
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let padding = ctx.size.card_padding();
        let column = |children| UiNode::VStack {
            gap: CARD_GAP_DIP,
            padding,
            children,
        };
        match (self.style, ctx.size) {
            (Style::Ring, WidgetSize::Medium4x2) => UiNode::HStack {
                gap: 16.0,
                padding,
                children: vec![
                    self.ring().with_width(120.0),
                    UiNode::VStack {
                        gap: CARD_GAP_DIP,
                        padding: 0.0,
                        children: vec![title("最近一分鐘"), self.chart()],
                    }
                    .with_flex_share(1.0),
                ],
            },
            (Style::Ring, WidgetSize::Large4x4) => {
                column(vec![title(TITLE), self.ring(), self.chart()])
            }
            (Style::Ring, _) => column(vec![self.ring()]),
            (Style::Trend, _) => column(vec![
                title(TITLE),
                UiNode::text(self.value_text(), 40.0, true),
                self.chart(),
            ]),
        }
    }
}

deskkit_sdk::export_widget!(ValueWidget);

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_sdk::{CpuSnapshot, ThemeMode, WidgetManifest};

    fn batch(pct: f32) -> MaskedTelemetryBatch {
        MaskedTelemetryBatch {
            cpu: Some(CpuSnapshot {
                total_utility_pct: pct,
                ..CpuSnapshot::default()
            }),
            ..MaskedTelemetryBatch::default()
        }
    }

    fn texts(widget: &ValueWidget, size: WidgetSize) -> String {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        format!("{:?}", widget.on_render(&ctx))
    }

    #[test]
    fn the_manifest_is_valid_and_has_the_same_id() {
        let manifest =
            WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("manifest");
        assert_eq!(manifest.widget.id, ValueWidget::default().id());
    }

    #[test]
    fn redraws_only_when_the_shown_number_changes() {
        let mut widget = ValueWidget::default();
        assert!(widget.on_telemetry(&batch(41.6)));
        assert!(!widget.on_telemetry(&batch(42.4)));
        assert!(widget.on_telemetry(&batch(43.0)));
        // 沒有宣告的資料是 `None`
        assert!(!widget.on_telemetry(&MaskedTelemetryBatch::default()));
    }

    #[test]
    fn every_size_and_style_shows_the_value() {
        for style in ["ring", "trend"] {
            let mut widget = ValueWidget::default();
            widget
                .on_init(&format!("display_style = {style}"))
                .expect("init");
            for size in [
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
                WidgetSize::Large4x4,
            ] {
                assert!(
                    texts(&widget, size).contains('—'),
                    "空白狀態 {style} {size:?}"
                );
            }
            widget.on_telemetry(&batch(42.0));
            for size in [
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
                WidgetSize::Large4x4,
            ] {
                assert!(texts(&widget, size).contains("42%"), "{style} {size:?}");
            }
        }
    }

    #[test]
    fn the_warning_colour_starts_at_the_setting() {
        let mut widget = ValueWidget::default();
        widget.on_config_changed("warn_at = 50").expect("config");
        widget.on_telemetry(&batch(49.0));
        assert_eq!(widget.color(), SemanticColor::Accent);
        widget.on_telemetry(&batch(50.0));
        assert_eq!(widget.color(), SemanticColor::Warning);
    }
}
