//! 顯示卡：整體負載、各類引擎與專用／共用記憶體。
//!
//! 驅動沒有回報溫度、引擎或記憶體總量時，對應的項目不出現；
//! 完全讀不到顯示卡時顯示一行說明，而不是一張全是 0 的卡片。

use deskkit_sdk::{
    GpuDetailSnapshot, GpuEngineUsage, MaskedTelemetryBatch, PerformanceBatch, SemanticColor,
    UiNode, WidgetSize, known_pct,
};

use crate::history::{History, Presence};
use crate::shared::{
    Blank, LABEL_SIZE, Levels, card, celsius, chart, display_bytes, empty_card, fixed_column,
    flex_column, format_bytes, format_pair, header, hero, meter, note, percent, ratio_of,
    read_bool, read_threshold, ring, short_adapter_name, split_card, stack, stat_row, text, title,
    trend_block, whole_pct,
};

const HEADING: &str = "顯示卡";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Trend,
    Ring,
}

/// 顯示卡模式的狀態。
#[derive(Debug)]
pub struct Gpu {
    style: Style,
    high_load_threshold: f32,
    show_temperature: bool,
    detail: Option<GpuDetailSnapshot>,
    history: History,
    presence: Presence,
    /// 這一批資料是否附有顯示卡細項
    arrived: bool,
    missing: bool,
    now_ms: u64,
}

impl Default for Gpu {
    fn default() -> Self {
        Self {
            style: Style::Trend,
            high_load_threshold: 85.0,
            show_temperature: true,
            detail: None,
            history: History::seconds(),
            presence: Presence::default(),
            arrived: false,
            missing: false,
            now_ms: 0,
        }
    }
}

/// 將 Windows GPU 引擎類型轉為顯示名稱（未知類型保留原名）。
fn engine_name(kind: &str) -> String {
    let lower = kind.to_ascii_lowercase();
    let known = match lower.as_str() {
        "3d" => "3D",
        "copy" => "複製",
        "videodecode" => "視訊解碼",
        "videoencode" => "視訊編碼",
        "videoprocessing" => "視訊處理",
        "cuda" => "CUDA",
        "overlay" | "legacy overlay" => "覆疊",
        "security" => "安全性",
        "vr" => "虛擬實境",
        _ if lower.starts_with("compute") => "運算",
        _ if lower.starts_with("high priority 3d") => "高優先 3D",
        _ if lower.starts_with("high priority compute") => "高優先運算",
        _ => kind,
    };
    known.to_string()
}

/// 整體負載：最忙碌引擎的使用率（與工作管理員總覽一致）；讀不到任何引擎時為 `None`。
fn overall_pct(d: &GpuDetailSnapshot) -> Option<f32> {
    d.engines.first().and_then(|e| known_pct(e.utilization_pct))
}

/// 焦點數字以外值得列出的引擎（至多兩類）：依序為 3D、視訊解碼，再依使用率補足。
fn other_engines(d: &GpuDetailSnapshot) -> Vec<&GpuEngineUsage> {
    let rest = d.engines.get(1..).unwrap_or_default();
    let preferred = ["3d", "videodecode"]
        .into_iter()
        .filter_map(|kind| rest.iter().find(|e| e.kind.eq_ignore_ascii_case(kind)));
    let mut picked: Vec<&GpuEngineUsage> = Vec::with_capacity(2);
    for engine in preferred.chain(rest.iter()) {
        if picked.len() < 2 && !picked.iter().any(|p| p.kind == engine.kind) {
            picked.push(engine);
        }
    }
    picked
}

impl Gpu {
    /// 套用一筆設定。
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "gpu_display_style" => {
                self.style = if value == "ring" {
                    Style::Ring
                } else {
                    Style::Trend
                };
            }
            "gpu_high_load_threshold" => read_threshold(value, &mut self.high_load_threshold),
            "gpu_show_temperature" => self.show_temperature = read_bool(value),
            _ => {}
        }
    }

    /// 模式切換後捨棄舊讀數；走勢依時間戳判斷是否還接得上。
    pub fn suspend(&mut self) {
        self.detail = None;
        self.presence = Presence::default();
        self.arrived = false;
        self.missing = false;
    }

    /// 是否已有可顯示的讀數。
    #[must_use]
    pub const fn has_data(&self) -> bool {
        self.detail.is_some()
    }

    /// 每批資料先到這裡：顯示卡消失時宿主可能完全不送進階資料，只能由時間判斷。
    /// 回傳看得見的內容是否改變。
    pub fn telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        self.now_ms = batch.timestamp_ms;
        let arrived = std::mem::take(&mut self.arrived);
        let missing = self.presence.missing(self.now_ms, arrived);
        let changed = missing != self.missing;
        self.missing = missing;
        if missing && self.detail.take().is_some() {
            self.history.clear();
        }
        changed
    }

    /// 收下同一批的進階效能資料；回傳看得見的內容是否改變。
    pub fn performance(&mut self, batch: &PerformanceBatch) -> bool {
        let Some(detail) = &batch.gpu_detail else {
            return false;
        };
        self.arrived = true;
        self.missing = false;
        let mut next = detail.clone();
        for engine in &mut next.engines {
            engine.utilization_pct = whole_pct(engine.utilization_pct);
        }
        next.dedicated_used_bytes = display_bytes(next.dedicated_used_bytes);
        next.shared_used_bytes = display_bytes(next.shared_used_bytes);
        next.temperature_c = next
            .temperature_c
            .filter(|c| self.show_temperature && c.is_finite())
            .map(f32::round);
        let scrolled = overall_pct(&next).is_some_and(|pct| self.history.record(self.now_ms, pct));
        let changed = self.detail.as_ref() != Some(&next);
        self.detail = Some(next);
        changed || scrolled
    }

    fn levels(&self) -> Levels {
        Levels {
            danger: self.high_load_threshold,
            warning: (self.high_load_threshold - 15.0).max(40.0),
        }
    }

    fn temperature(&self, d: &GpuDetailSnapshot) -> Option<String> {
        d.temperature_c
            .filter(|_| self.show_temperature)
            .map(celsius)
    }

    /// 最忙碌的引擎與溫度（`3D · 58°C`）。
    fn status(&self, d: &GpuDetailSnapshot) -> Option<String> {
        let parts: Vec<String> = d
            .engines
            .first()
            .map(|e| engine_name(&e.kind))
            .into_iter()
            .chain(self.temperature(d))
            .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// 專用與共用記憶體（總量未知的項目不列出）。
    fn memory_pools(d: &GpuDetailSnapshot) -> Vec<(&'static str, u64, u64)> {
        [
            (
                "專用記憶體",
                d.dedicated_used_bytes,
                d.dedicated_total_bytes,
            ),
            ("共用記憶體", d.shared_used_bytes, d.shared_total_bytes),
        ]
        .into_iter()
        .filter(|(_, _, total)| *total > 0)
        .collect()
    }

    fn meters(&self, d: &GpuDetailSnapshot, limit: usize) -> Vec<UiNode> {
        Self::memory_pools(d)
            .into_iter()
            .take(limit)
            .map(|(label, used, total)| {
                let ratio = ratio_of(used, total);
                meter(
                    label,
                    format_pair(used, total),
                    ratio,
                    self.levels().color(ratio * 100.0),
                    LABEL_SIZE,
                )
            })
            .collect()
    }

    /// 窄版面的記憶體說明（`記憶體 3.2 / 12.0 GB`）；內建顯示卡改列共用記憶體。
    fn memory_note(d: &GpuDetailSnapshot) -> Option<String> {
        Self::memory_pools(d)
            .first()
            .map(|(_, used, total)| format!("記憶體 {}", format_pair(*used, *total)))
    }

    fn engine_rows(d: &GpuDetailSnapshot, size: f32) -> Vec<UiNode> {
        other_engines(d)
            .into_iter()
            .map(|e| stat_row(&engine_name(&e.kind), percent(e.utilization_pct), size))
            .collect()
    }

    fn trend(&self, color: SemanticColor) -> UiNode {
        trend_block("", &self.history, color, 3)
    }

    /// 產生版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize, waiting: &str) -> UiNode {
        self.history.begin_frame(size);
        let Some(d) = &self.detail else {
            let message = if self.missing {
                "未偵測到顯示卡"
            } else {
                waiting
            };
            let names = &["專用記憶體", "共用記憶體"];
            let blank = match self.style {
                Style::Trend => Blank::Chart(names),
                Style::Ring => Blank::Ring(names),
            };
            return empty_card(size, HEADING, message, blank);
        };
        let load = overall_pct(d);
        let pct = load.unwrap_or(0.0);
        let load_text = load.map_or_else(|| "--".to_string(), percent);
        let color = self.levels().color(pct);
        let name = short_adapter_name(&d.adapter_name);
        let focus = |number_size: f32, ring_size: Option<f32>| match self.style {
            Style::Trend => hero(
                load_text.clone(),
                number_size,
                self.levels().text_color(pct),
            ),
            Style::Ring => {
                let ring = ring("", pct, load_text.clone(), color);
                match ring_size {
                    Some(size) => ring.with_value_font_size(size),
                    None => ring,
                }
            }
        };
        match size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => {
                let mut children = vec![title(name), focus(34.0, None)];
                let memory = Self::memory_note(d).or_else(|| self.status(d));
                if self.style == Style::Ring {
                    children.extend(memory.map(|t| {
                        text(format!("[center]{t}"), 11.5, 400, SemanticColor::Secondary)
                    }));
                } else {
                    children.extend(memory.map(|t| text(t, 11.5, 400, SemanticColor::Secondary)));
                    children.push(chart(&self.history, color, 2));
                }
                card(3.0, children)
            }
            WidgetSize::Medium4x2 => self.render_medium(d, name, color, focus(40.0, None)),
            WidgetSize::Large4x4 => {
                let mut children = vec![header(name, self.status(d)), focus(46.0, Some(34.0))];
                if self.style == Style::Trend {
                    children.push(self.trend(color));
                }
                let mut details = Self::engine_rows(d, LABEL_SIZE);
                details.extend(self.meters(d, 2));
                if !details.is_empty() {
                    children.push(UiNode::divider());
                    children.push(stack(7.0, details));
                }
                card(8.0, children)
            }
            WidgetSize::XLarge6x4 => {
                let mut left = vec![title(name), focus(54.0, Some(36.0))];
                left.extend(self.status(d).map(|t| {
                    text(
                        if self.style == Style::Ring {
                            format!("[center]{t}")
                        } else {
                            t
                        },
                        13.0,
                        400,
                        SemanticColor::Secondary,
                    )
                }));
                if self.style == Style::Trend {
                    left.push(UiNode::Spacer);
                }
                left.extend(self.meters(d, 2));
                let mut right = vec![self.trend(color)];
                let engines = Self::engine_rows(d, 13.0);
                if !engines.is_empty() {
                    right.push(UiNode::divider());
                    right.push(stack(9.0, engines));
                }
                split_card(
                    18.0,
                    vec![
                        fixed_column(186.0, 8.0, left),
                        UiNode::v_divider(),
                        flex_column(12.0, right),
                    ],
                )
            }
        }
    }

    fn render_medium(
        &self,
        d: &GpuDetailSnapshot,
        name: String,
        color: SemanticColor,
        focus: UiNode,
    ) -> UiNode {
        if self.style == Style::Trend {
            let mut left = vec![title(name), focus, UiNode::Spacer];
            left.extend(self.status(d).map(note));
            let mut right = vec![self.trend(color)];
            right.extend(self.meters(d, 1));
            return split_card(
                18.0,
                vec![fixed_column(112.0, 2.0, left), flex_column(6.0, right)],
            );
        }
        let mut right = vec![title(name), UiNode::Spacer];
        if let Some(engine) = d.engines.first() {
            right.push(stat_row("最忙引擎", engine_name(&engine.kind), LABEL_SIZE));
        }
        right.extend(self.temperature(d).map(|t| stat_row("溫度", t, LABEL_SIZE)));
        right.extend(
            Self::memory_pools(d)
                .into_iter()
                .map(|(label, used, total)| {
                    // 專用記憶體看佔比，共用記憶體只看用量
                    let value = if label.starts_with("專用") {
                        format_pair(used, total)
                    } else {
                        format_bytes(used)
                    };
                    stat_row(label, value, LABEL_SIZE)
                }),
        );
        right.push(UiNode::Spacer);
        split_card(
            20.0,
            vec![
                fixed_column(120.0, 0.0, vec![focus]),
                flex_column(6.0, right),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(kind: &str, pct: f32) -> GpuEngineUsage {
        GpuEngineUsage {
            kind: kind.to_string(),
            utilization_pct: pct,
        }
    }

    /// 驅動沒有回報任何引擎：負載是「--」，走勢也不記成 0。
    #[test]
    fn unknown_load_is_a_dash_and_leaves_the_trend_empty() {
        assert_eq!(overall_pct(&GpuDetailSnapshot::default()), None);
        let mut gpu = Gpu::default();
        gpu.performance(&PerformanceBatch {
            gpu_detail: Some(GpuDetailSnapshot {
                adapter_name: "RTX 4070".to_string(),
                ..GpuDetailSnapshot::default()
            }),
            ..PerformanceBatch::default()
        });
        assert_eq!(gpu.history.points().len(), 0);
        // 圓環的數值不是文字節點，直接看整個版面的內容
        let shown = format!(
            "{:?}",
            gpu.render(WidgetSize::Medium4x2, "").to_flat_nodes()
        );
        assert!(shown.contains("--") && !shown.contains("\"0%"), "{shown}");
        let large = format!("{:?}", gpu.render(WidgetSize::Large4x4, "").to_flat_nodes());
        assert!(!large.contains("峰值"), "{large}");
    }

    #[test]
    fn engine_names_are_translated_and_unknown_ones_kept() {
        assert_eq!(engine_name("VideoDecode"), "視訊解碼");
        assert_eq!(engine_name("Compute_1"), "運算");
        assert_eq!(engine_name("Mystery"), "Mystery");
    }

    #[test]
    fn other_engines_prefer_familiar_kinds_and_skip_the_busiest() {
        let detail = GpuDetailSnapshot {
            engines: vec![
                engine("Compute_0", 90.0),
                engine("Copy", 30.0),
                engine("3D", 5.0),
                engine("VideoDecode", 1.0),
            ],
            ..GpuDetailSnapshot::default()
        };
        let kinds: Vec<&str> = other_engines(&detail)
            .iter()
            .map(|e| e.kind.as_str())
            .collect();
        assert_eq!(kinds, ["3D", "VideoDecode"]);
    }
}
