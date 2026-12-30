//! Taffy Flexbox/Grid 排版計算（支援 DirectWrite 真實文字量測、`TaffyTree` 重用快取與 WIT 0.2 扁平節點 Diff）。

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;

use deskkit_common::poster_tile::PosterTile;
use deskkit_common::tile_icon::TileIcon;
use deskkit_common::{
    AlignMode, FONT_CAPTION_MIN_DIP, FlatNodeKind, FlatUiNode, JustifyMode, SemanticColor,
    StyleProps, UiNode,
};
use taffy::prelude::*;

use crate::RenderError;
use crate::icons::ButtonStyle;

/// 橫列中會加省略號的文字相對於其他文字的收縮權重（遠大於 1：缺少的寬度幾乎全由它吸收）。
const TEXT_ELLIPSIS_SHRINK: f32 = 1000.0;

/// 資料型主數字（百分比、速率、價格、天數）的字重：Apple 小工具的主數字是 Medium/Semibold，
/// Regular 在小卡上顯得單薄。
const HERO_DATA_WEIGHT: u16 = 540;

/// 主數字的字重：字級 24–64 DIP、以數字開頭的一般字重文字改為 [`HERO_DATA_WEIGHT`]。
/// 時間（含「:」）與溫度（含「°」）維持原字重——時鐘與氣溫巨字在 Apple 也是細字。
/// 在版面層決定，量測與繪製用同一個字重，不會因字形變寬而溢出。
fn hero_data_weight(content: &str, size: f32, weight: u16) -> u16 {
    let starts_numeric = content
        .trim_start_matches(['-', '+', '−', '$'])
        .starts_with(|c: char| c.is_ascii_digit());
    if (24.0..=64.0).contains(&size)
        && weight <= 450
        && starts_numeric
        && !content.contains([':', '°'])
    {
        HERO_DATA_WEIGHT
    } else {
        weight
    }
}

/// 文字寬高量測介面（實機與 WARP 使用 DirectWrite `IDWriteTextLayout::GetMetrics`；純單元測試可使用 [`ApproxTextMeasurer`]）。
pub trait TextMeasurer {
    /// 量測文字於給定字級、字重與選配最大寬度下的實際邏輯寬高 `(width_dip, height_dip)`。
    fn measure_text(
        &self,
        content: &str,
        size: f32,
        weight: u16,
        tabular_nums: bool,
        max_width: Option<f32>,
    ) -> (f32, f32);

    /// 會影響量測結果的設定；不同時不可共用排版快取。
    fn variant(&self) -> u8 {
        0
    }
}

/// 無 COM 依賴的估算文字量測器（用於純邏輯單元測試與無 GPU 環境）。
#[derive(Debug, Default, Clone, Copy)]
pub struct ApproxTextMeasurer;

impl TextMeasurer for ApproxTextMeasurer {
    fn measure_text(
        &self,
        content: &str,
        size: f32,
        _weight: u16,
        _tabular_nums: bool,
        max_width: Option<f32>,
    ) -> (f32, f32) {
        if content == "[col]" {
            return (3.0, size * 1.25);
        }
        let mut width = 0.0_f32;
        for ch in content.chars() {
            // CJK 全形字元約 1.0em，ASCII 約 0.58em
            width += if ch.is_ascii() {
                size * 0.58
            } else {
                size * 1.02
            };
        }
        let clamped_w = match max_width {
            Some(mw) if mw.is_finite() => width.min(mw),
            _ => width,
        };
        (clamped_w.max(1.0), (size * 1.35).max(15.0))
    }
}

/// 排版完成後的單一可繪製原語矩形（DIP 座標系）。
#[derive(Debug, Clone, PartialEq)]
pub struct DrawPrimitive {
    /// 左上角 X (DIP)
    pub x: f32,
    /// 左上角 Y (DIP)
    pub y: f32,
    /// 寬度 (DIP)
    pub width: f32,
    /// 高度 (DIP)
    pub height: f32,
    /// 對應原語內容
    pub kind: PrimitiveKind,
}

/// 扁平化後的繪圖原語類型（完整覆蓋 WIT 0.2 所有 UI 原語）。
#[derive(Debug, Clone, PartialEq)]
pub enum PrimitiveKind {
    /// DirectWrite 文字
    Text {
        /// 文字內容
        content: String,
        /// 字體大小 (DIP)
        size: f32,
        /// 字重 (400..=700)
        weight: u16,
        /// 語意色
        color: SemanticColor,
        /// 是否啟用等寬數字 (`tnum`)
        tabular_nums: bool,
        /// 超寬時省略號截斷
        ellipsis: bool,
    },
    /// 完整圓環進度表
    RingGauge {
        /// 標籤
        label: String,
        /// 比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央文字
        value_text: String,
        /// 語意色
        color: SemanticColor,
        /// 選配中央主數字字級 (DIP)
        value_font_size: Option<f32>,
        /// 選配圓環線寬 (DIP)
        stroke_width: Option<f32>,
    },
    /// 開口弧形儀表（270 度弧線）
    ArcGauge {
        /// 標籤
        label: String,
        /// 比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央文字
        value_text: String,
        /// 語意色
        color: SemanticColor,
        /// 選配中央主數字字級 (DIP)
        value_font_size: Option<f32>,
        /// 選配弧線寬度 (DIP)
        stroke_width: Option<f32>,
    },
    /// 類比時鐘表面（圓形表盤與時／分／秒指針）
    AnalogClock {
        /// 目前小時（0..=23，本地時區）
        hour: u8,
        /// 目前分鐘（0..=59，本地時區）
        minute: u8,
        /// 目前秒數（0..=59，本地時區）
        second: u8,
        /// 是否顯示秒針（false 時分針隨秒數平滑移動）
        show_seconds: bool,
        /// 極簡表面：省略刻度與數字，僅保留外環、指針與中心軸
        minimal_face: bool,
    },
    /// 橫條進度條
    ProgressBar {
        /// 標籤
        label: String,
        /// 比例 (`0.0..=1.0`)
        ratio: f32,
        /// 右側數值文字
        value_text: String,
        /// 語意色
        color: SemanticColor,
    },
    /// 區間條（Apple Weather 溫度條與通用範圍膠囊）
    RangeBar {
        /// 起點比例 (`0.0..=1.0`)
        start: f32,
        /// 終點比例 (`0.0..=1.0`)
        end: f32,
        /// 選配目前位置圓點 (`0.0..=1.0`)
        marker: Option<f32>,
        /// 起點語意色
        start_color: SemanticColor,
        /// 終點語意色
        end_color: SemanticColor,
    },
    /// 髮絲分隔線
    Divider {
        /// `false` = 水平，`true` = 垂直
        vertical: bool,
    },
    /// 即時折線走勢圖（支援雙線、參考格線與 Y 軸自動縮放）
    Sparkline {
        /// 主序列
        primary: Vec<f32>,
        /// 選配次序列
        secondary: Option<Vec<f32>>,
        /// 是否自動縮放 Y 軸
        auto_scale: bool,
        /// 語意色
        color: SemanticColor,
        /// 水平參考格線條數（0 = 無）
        grid_lines: u8,
    },
    /// 互動膠囊按鈕
    Button {
        /// 動作 ID
        action_id: String,
        /// 按鈕文字
        label: String,
        /// 選配圖示名稱
        icon: Option<String>,
        /// 選配按鈕高度提示 (DIP)
        size_hint: Option<f32>,
    },
    /// 圖片佔位 / 封面
    Image {
        /// 資源 ID
        asset_id: String,
        /// 圓角半徑 (DIP)
        corner_radius: f32,
    },
    /// 拖曳調整滑桿（Apple 風格軌道＋填充＋圓形旋鈕）
    Slider {
        /// 動作 ID
        action_id: String,
        /// 目前值比例 (`0.0..=1.0`)
        ratio: f32,
        /// 填充段語意色
        color: SemanticColor,
    },
}

/// 單一視窗的按需重繪快取（支援 WIT 0.2 扁平節點 Diff，確保靜止畫面 0 FPS）。
#[derive(Debug, Default)]
pub struct FrameDiffCache {
    last_nodes: Option<Vec<FlatUiNode>>,
    /// 上一幀尺寸 (DIP)；`dip_dimensions` 為確定性 const 計算，直接以 f32 精確比較，
    /// 避免小數縮放下 <0.5 DIP 的真實調整被整數捨入掩蓋。
    last_dims: (f32, f32),
}

impl FrameDiffCache {
    /// 判斷扁平化節點與尺寸是否與上一幀相同；相同則回傳 `false` 跳過重繪。
    #[must_use]
    pub fn needs_redraw_flat(
        &mut self,
        nodes: &[FlatUiNode],
        width_dip: f32,
        height_dip: f32,
    ) -> bool {
        let unchanged = self.last_dims == (width_dip, height_dip)
            && self.last_nodes.as_deref().is_some_and(|prev| prev == nodes);
        if unchanged {
            return false;
        }
        self.last_dims = (width_dip, height_dip);
        self.last_nodes = Some(nodes.to_vec());
        true
    }

    /// 判斷樹狀 [`UiNode`] 是否需要重繪。
    #[must_use]
    pub fn needs_redraw(&mut self, node: &UiNode, width_dip: f32, height_dip: f32) -> bool {
        let flat = node.to_flat_nodes();
        self.needs_redraw_flat(&flat, width_dip, height_dip)
    }
}

/// 可重用 `TaffyTree` 排版引擎（每幀呼叫 `clear()` 重用內部緩衝，零反覆配置）。
pub(crate) struct LayoutEngine {
    tree: TaffyTree<Option<PrimitiveKind>>,
    memo: Vec<LayoutMemoEntry>,
    memo_cursor: usize,
    /// 量過的文字（只供 [`Self::compute_flat`]，與 `memo` 相同的前提）
    measured: MeasureCache,
}

/// 排版結果快取容量（約為同時顯示的小工具數量上限；每筆僅保存一份節點與原語複本）。
const LAYOUT_MEMO_CAPACITY: usize = 24;

/// 單筆排版快取：輸入（尺寸與節點）與對應輸出。
struct LayoutMemoEntry {
    /// 量測方式（[`TextMeasurer::variant`]）
    variant: u8,
    width_dip: f32,
    height_dip: f32,
    nodes: Vec<FlatUiNode>,
    primitives: Vec<DrawPrimitive>,
    /// 各原語對應的節點索引（與 `primitives` 等長），供快取命中時回填儀表比例
    leaf_nodes: Vec<usize>,
}

/// 兩段文字只有數字不同，位數也相同：等寬數字的寬度一樣。
fn same_digits(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .all(|(a, b)| a == b || (a.is_ascii_digit() && b.is_ascii_digit()))
}

/// 區間條的位置；非有限值（第三方小工具除以零）視為 0，圓點則不畫。
fn range_position(start: f32, end: f32, marker: Option<f32>) -> (f32, f32, Option<f32>) {
    let share = |v: f32| {
        if v.is_finite() {
            v.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    (
        share(start),
        share(end),
        marker.filter(|m| m.is_finite()).map(share),
    )
}

/// 判斷兩個節點是否「排版等價」：只差在不影響任何節點位置與尺寸的內容。
///
/// 儀表的比例與中央數值、進度條的比例、時鐘的時間、走勢圖的資料，以及等寬數字之中的數字。
#[allow(clippy::too_many_lines)] // 每種節點一段
fn layout_equivalent(a: &FlatUiNode, b: &FlatUiNode) -> bool {
    if a.id != b.id || a.parent != b.parent || a.style != b.style {
        return false;
    }
    match (&a.kind, &b.kind) {
        (
            FlatNodeKind::RingGauge {
                label: la,
                color: ca,
                value_font_size: fa,
                stroke_width: sa,
                ..
            },
            FlatNodeKind::RingGauge {
                label: lb,
                color: cb,
                value_font_size: fb,
                stroke_width: sb,
                ..
            },
        )
        | (
            FlatNodeKind::ArcGauge {
                label: la,
                color: ca,
                value_font_size: fa,
                stroke_width: sa,
                ..
            },
            FlatNodeKind::ArcGauge {
                label: lb,
                color: cb,
                value_font_size: fb,
                stroke_width: sb,
                ..
            },
        ) => la == lb && ca == cb && fa == fb && sa == sb,
        (
            FlatNodeKind::Sparkline {
                color: ca,
                grid_lines: ga,
                ..
            },
            FlatNodeKind::Sparkline {
                color: cb,
                grid_lines: gb,
                ..
            },
        ) => ca == cb && ga == gb,
        (
            FlatNodeKind::Text {
                content: ta,
                size: sa,
                weight: wa,
                color: ca,
                tabular_nums: true,
                ellipsis: ea,
            },
            FlatNodeKind::Text {
                content: tb,
                size: sb,
                weight: wb,
                color: cb,
                tabular_nums: true,
                ellipsis: eb,
            },
        ) => {
            sa.to_bits() == sb.to_bits() && wa == wb && ca == cb && ea == eb && same_digits(ta, tb)
        }
        (
            FlatNodeKind::ProgressBar {
                label: la,
                value_text: va,
                color: ca,
                ..
            },
            FlatNodeKind::ProgressBar {
                label: lb,
                value_text: vb,
                color: cb,
                ..
            },
        ) => la == lb && va == vb && ca == cb,
        (FlatNodeKind::AnalogClock { .. }, FlatNodeKind::AnalogClock { .. }) => true,
        (
            FlatNodeKind::Image {
                asset_id: first,
                corner_radius: a,
            },
            FlatNodeKind::Image {
                asset_id: second,
                corner_radius: b,
            },
        ) => {
            a.to_bits() == b.to_bits()
                && (first == second || crate::scene_art::same_box(first, second))
        }
        (
            FlatNodeKind::Slider {
                action_id: aa,
                color: ca,
                ..
            },
            FlatNodeKind::Slider {
                action_id: ab,
                color: cb,
                ..
            },
        ) => aa == ab && ca == cb,
        (
            FlatNodeKind::RangeBar {
                start_color: sa,
                end_color: ea,
                ..
            },
            FlatNodeKind::RangeBar {
                start_color: sb,
                end_color: eb,
                ..
            },
        ) => sa == sb && ea == eb,
        (ka, kb) => ka == kb,
    }
}

/// 依排版走訪順序（深度優先、兄弟依陣列順序）列出會產生原語的節點索引。
pub(crate) fn leaf_node_order(nodes: &[FlatUiNode]) -> Vec<usize> {
    fn visit(nodes: &[FlatUiNode], idx: usize, out: &mut Vec<usize>) {
        let node = &nodes[idx];
        match node.kind {
            FlatNodeKind::VStack | FlatNodeKind::HStack | FlatNodeKind::Grid { .. } => {
                for (ci, child) in nodes.iter().enumerate() {
                    if child.parent == Some(node.id) && ci != idx {
                        visit(nodes, ci, out);
                    }
                }
            }
            FlatNodeKind::Spacer => {}
            _ => out.push(idx),
        }
    }
    let mut out = Vec::with_capacity(nodes.len());
    if let Some(root) = nodes.iter().position(|n| n.parent.is_none()) {
        visit(nodes, root, &mut out);
    }
    out
}

/// 把節點目前的內容（見 [`layout_equivalent`]）回填到快取的原語複本。
fn patch_live_content(
    primitives: &mut [DrawPrimitive],
    leaf_nodes: &[usize],
    nodes: &[FlatUiNode],
) {
    for (prim, &node_idx) in primitives.iter_mut().zip(leaf_nodes) {
        let Some(node) = nodes.get(node_idx) else {
            continue;
        };
        match (&mut prim.kind, &node.kind) {
            (
                PrimitiveKind::RingGauge {
                    ratio, value_text, ..
                },
                FlatNodeKind::RingGauge {
                    ratio: live,
                    value_text: text,
                    ..
                },
            )
            | (
                PrimitiveKind::ArcGauge {
                    ratio, value_text, ..
                },
                FlatNodeKind::ArcGauge {
                    ratio: live,
                    value_text: text,
                    ..
                },
            ) => {
                *ratio = live.clamp(0.0, 1.0);
                value_text.clone_from(text);
            }
            (PrimitiveKind::Text { content, .. }, FlatNodeKind::Text { content: live, .. }) => {
                content.clone_from(live);
            }
            (
                PrimitiveKind::Sparkline {
                    primary,
                    secondary,
                    auto_scale,
                    ..
                },
                FlatNodeKind::Sparkline {
                    primary: first,
                    secondary: second,
                    auto_scale: live,
                    ..
                },
            ) => {
                primary.clone_from(first);
                secondary.clone_from(second);
                *auto_scale = *live;
            }
            (PrimitiveKind::Image { asset_id, .. }, FlatNodeKind::Image { asset_id: live, .. }) => {
                asset_id.clone_from(live);
            }
            (
                PrimitiveKind::ProgressBar { ratio, .. },
                FlatNodeKind::ProgressBar { ratio: live, .. },
            )
            | (PrimitiveKind::Slider { ratio, .. }, FlatNodeKind::Slider { ratio: live, .. }) => {
                *ratio = live.clamp(0.0, 1.0);
            }
            (
                PrimitiveKind::RangeBar {
                    start, end, marker, ..
                },
                FlatNodeKind::RangeBar {
                    start: live_start,
                    end: live_end,
                    marker: live_marker,
                    ..
                },
            ) => (*start, *end, *marker) = range_position(*live_start, *live_end, *live_marker),
            (
                PrimitiveKind::AnalogClock {
                    hour,
                    minute,
                    second,
                    show_seconds,
                    minimal_face,
                },
                FlatNodeKind::AnalogClock {
                    hour: live_hour,
                    minute: live_minute,
                    second: live_second,
                    show_seconds: live_show,
                    minimal_face: live_minimal,
                },
            ) => {
                *hour = *live_hour;
                *minute = *live_minute;
                *second = *live_second;
                *show_seconds = *live_show;
                *minimal_face = *live_minimal;
            }
            _ => {}
        }
    }
}

/// 每一代最多記住幾次量測；滿了就只留下這一代與上一代。
const MEASURE_GENERATION: usize = 512;

/// 量過的文字：排版一張卡片時同一段文字會以不同的寬度量很多次，下一次更新時大多數文字也沒有變。
#[derive(Debug, Default)]
struct MeasureCache {
    recent: HashMap<MeasureKey, (f32, f32)>,
    older: HashMap<MeasureKey, (f32, f32)>,
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct MeasureKey {
    content: Box<str>,
    size: u32,
    weight: u16,
    tabular_nums: bool,
    max_width: Option<u32>,
    variant: u8,
}

impl MeasureCache {
    fn get_or(&mut self, key: MeasureKey, measure: impl FnOnce() -> (f32, f32)) -> (f32, f32) {
        if let Some(size) = self.recent.get(&key) {
            return *size;
        }
        let size = self.older.remove(&key).unwrap_or_else(measure);
        if self.recent.len() >= MEASURE_GENERATION {
            self.older = std::mem::take(&mut self.recent);
        }
        self.recent.insert(key, size);
        size
    }
}

/// 記得量過的結果的 [`TextMeasurer`]。
struct CachedMeasurer<'a> {
    inner: &'a dyn TextMeasurer,
    seen: RefCell<MeasureCache>,
}

impl TextMeasurer for CachedMeasurer<'_> {
    fn variant(&self) -> u8 {
        self.inner.variant()
    }

    fn measure_text(
        &self,
        content: &str,
        size: f32,
        weight: u16,
        tabular_nums: bool,
        max_width: Option<f32>,
    ) -> (f32, f32) {
        let key = MeasureKey {
            content: content.into(),
            size: size.to_bits(),
            weight,
            tabular_nums,
            max_width: max_width.map(f32::to_bits),
            variant: self.variant(),
        };
        self.seen.borrow_mut().get_or(key, || {
            self.inner
                .measure_text(content, size, weight, tabular_nums, max_width)
        })
    }
}

impl Default for LayoutEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutEngine {
    /// 建立可重用排版引擎。
    #[must_use]
    pub fn new() -> Self {
        Self {
            tree: TaffyTree::with_capacity(64),
            memo: Vec::with_capacity(LAYOUT_MEMO_CAPACITY),
            memo_cursor: 0,
            measured: MeasureCache::default(),
        }
    }

    /// 以指定 [`TextMeasurer`] 計算排版結果，並對「節點與尺寸完全相同」的重複請求回傳快取。
    ///
    /// 拖移、懸停、按壓、進場與拿起動畫期間節點內容不變（只有位置、縮放或按鈕狀態在變），
    /// 逐幀重繪時可完全略過 Taffy 排版與 `DirectWrite` 文字量測。
    ///
    /// 儀表與進度條的彈簧動畫每幀只改變 `ratio`；`ratio` 不影響排版，因此同樣命中快取，
    /// 只把目前比例回填到原語複本（不重新排版，也不讓逐幀的中間值沖掉其他小工具的快取）。
    ///
    /// # Errors
    /// 同 [`Self::compute_flat_uncached`]。
    pub fn compute_flat(
        &mut self,
        nodes: &[FlatUiNode],
        width_dip: f32,
        height_dip: f32,
        measurer: &dyn TextMeasurer,
    ) -> Result<Vec<DrawPrimitive>, RenderError> {
        if let Some(hit) = self.memo.iter().find(|entry| {
            entry.variant == measurer.variant()
                && entry.width_dip.to_bits() == width_dip.to_bits()
                && entry.height_dip.to_bits() == height_dip.to_bits()
                && entry.nodes.len() == nodes.len()
                && entry
                    .nodes
                    .iter()
                    .zip(nodes)
                    .all(|(cached, live)| layout_equivalent(cached, live))
        }) {
            let mut primitives = hit.primitives.clone();
            patch_live_content(&mut primitives, &hit.leaf_nodes, nodes);
            return Ok(primitives);
        }
        let cached = CachedMeasurer {
            inner: measurer,
            seen: RefCell::new(std::mem::take(&mut self.measured)),
        };
        let primitives = self.compute_flat_uncached(nodes, width_dip, height_dip, &cached);
        self.measured = cached.seen.into_inner();
        let primitives = primitives?;
        let leaf_nodes = leaf_node_order(nodes);
        if leaf_nodes.len() != primitives.len() {
            // 節點清單不成樹（例如重複的 id）時無法可靠對應，直接回傳不進快取
            return Ok(primitives);
        }
        let entry = LayoutMemoEntry {
            variant: measurer.variant(),
            width_dip,
            height_dip,
            nodes: nodes.to_vec(),
            primitives: primitives.clone(),
            leaf_nodes,
        };
        if self.memo.len() < LAYOUT_MEMO_CAPACITY {
            self.memo.push(entry);
        } else {
            // 固定容量環狀覆寫：記憶體用量有上限，零額外配置成長
            self.memo[self.memo_cursor] = entry;
            self.memo_cursor = (self.memo_cursor + 1) % LAYOUT_MEMO_CAPACITY;
        }
        Ok(primitives)
    }

    /// 以指定 [`TextMeasurer`] 計算 WIT 0.2 扁平節點陣列之精準排版結果。
    ///
    /// # Errors
    /// 若節點為空、缺少根節點或 Taffy 計算異常則回傳 [`RenderError::Layout`]。
    pub fn compute_flat_uncached(
        &mut self,
        nodes: &[FlatUiNode],
        width_dip: f32,
        height_dip: f32,
        measurer: &dyn TextMeasurer,
    ) -> Result<Vec<DrawPrimitive>, RenderError> {
        if nodes.is_empty() {
            return Ok(Vec::new());
        }

        self.tree.clear();

        // 建立父子索引映射
        let mut children_by_parent: HashMap<u32, Vec<usize>> = HashMap::new();
        let mut root_idx: Option<usize> = None;

        for (idx, node) in nodes.iter().enumerate() {
            if let Some(pid) = node.parent {
                children_by_parent.entry(pid).or_default().push(idx);
            } else if root_idx.is_none() {
                root_idx = Some(idx);
            }
        }

        let root_index = root_idx
            .ok_or_else(|| RenderError::Layout("flat UI node list has no root node".into()))?;

        let charts = chart_containers(nodes);
        let root_id = self.build_flat_subtree(
            nodes,
            &charts,
            root_index,
            &children_by_parent,
            true,
            ParentSlot::Column,
        )?;

        let available = Size {
            width: AvailableSpace::Definite(width_dip),
            height: AvailableSpace::Definite(height_dip),
        };

        self.tree
            .compute_layout_with_measure(
                root_id,
                available,
                |known_dimensions, available_space, _node_id, node_context, _style| {
                    let ctx_ref = node_context.and_then(|c| c.as_ref());
                    measure_leaf_context(known_dimensions, available_space, ctx_ref, measurer)
                },
            )
            .map_err(|e| RenderError::Layout(format!("{e:?}")))?;

        let mut primitives = Vec::with_capacity(nodes.len());
        collect_primitives(&self.tree, root_id, 0.0, 0.0, &mut primitives)?;
        // 蓋住整張卡片的點擊範圍（啟動器的資料夾）比內容多出的邊距不超出卡片
        for prim in primitives.iter_mut().filter(|p| {
            matches!(&p.kind, PrimitiveKind::Button { icon, .. }
                if crate::icons::button_style(icon.as_deref()).1 == ButtonStyle::Cover)
        }) {
            let right = (prim.x + prim.width).min(width_dip);
            let bottom = (prim.y + prim.height).min(height_dip);
            (prim.x, prim.y) = (prim.x.max(0.0), prim.y.max(0.0));
            prim.width = (right - prim.x).max(0.0);
            prim.height = (bottom - prim.y).max(0.0);
        }
        Ok(primitives)
    }

    #[allow(clippy::too_many_lines)]
    fn build_flat_subtree(
        &mut self,
        nodes: &[FlatUiNode],
        charts: &[bool],
        idx: usize,
        children_by_parent: &HashMap<u32, Vec<usize>>,
        is_root: bool,
        slot: ParentSlot,
    ) -> Result<NodeId, RenderError> {
        let in_row = slot != ParentSlot::Column;
        let node = &nodes[idx];
        let child_indices = children_by_parent
            .get(&node.id)
            .map_or(&[][..], Vec::as_slice);
        // 根節點固定填滿卡片，不套用寬度屬性
        let sized = |style: Style| {
            if is_root {
                style
            } else {
                apply_width_props(style, &node.style, slot)
            }
        };

        match &node.kind {
            FlatNodeKind::VStack => {
                let mut child_ids = Vec::with_capacity(child_indices.len());
                for &ci in child_indices {
                    child_ids.push(self.build_flat_subtree(
                        nodes,
                        charts,
                        ci,
                        children_by_parent,
                        false,
                        ParentSlot::Column,
                    )?);
                }
                let style = Style {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    align_items: Some(map_align(node.style.align)),
                    justify_content: Some(map_justify(node.style.justify)),
                    flex_grow: if is_root { 0.0 } else { node.style.flex_grow },
                    align_self: matches!(slot, ParentSlot::EqualColumn { .. })
                        .then_some(AlignSelf::Stretch),
                    // 橫列中的欄位允許收縮至零寬，內容過寬時由文字省略吸收而非溢出卡片
                    min_size: Size {
                        width: if in_row { length(0.0_f32) } else { auto() },
                        height: auto(),
                    },
                    size: if is_root {
                        Size {
                            width: percent(1.0_f32),
                            height: percent(1.0_f32),
                        }
                    } else {
                        Size::auto()
                    },
                    gap: Size {
                        width: length(node.style.gap),
                        height: length(node.style.gap),
                    },
                    padding: Rect::length(node.style.padding),
                    ..Style::DEFAULT
                };
                self.tree
                    .new_with_children(sized(style), &child_ids)
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::HStack => {
                // 子節點全為直欄（可夾帶垂直細分隔線）時視為「多欄版面」：各欄等高並頂端對齊，欄與欄的標題基線一致
                let vstack_cols = child_indices
                    .iter()
                    .filter(|&&ci| matches!(nodes[ci].kind, FlatNodeKind::VStack))
                    .count();
                let row_slot = if vstack_cols >= 2
                    && child_indices.iter().all(|&ci| {
                        matches!(
                            nodes[ci].kind,
                            FlatNodeKind::VStack | FlatNodeKind::Divider { vertical: true }
                        ) || is_cover(&nodes[ci].kind)
                    }) {
                    ParentSlot::EqualColumn {
                        has_chart: charts[idx],
                    }
                } else {
                    ParentSlot::Row
                };
                let mut child_ids = Vec::with_capacity(child_indices.len());
                for &ci in child_indices {
                    child_ids.push(self.build_flat_subtree(
                        nodes,
                        charts,
                        ci,
                        children_by_parent,
                        false,
                        row_slot,
                    )?);
                }
                // 判斷此 HStack 是否包含需垂直伸展的儀表元素
                let has_expanding_child = child_indices.iter().any(|&ci| {
                    matches!(
                        nodes[ci].kind,
                        FlatNodeKind::RingGauge { .. }
                            | FlatNodeKind::ArcGauge { .. }
                            | FlatNodeKind::Sparkline { .. }
                    )
                });
                let style = Style {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: Some(map_align(node.style.align)),
                    justify_content: Some(map_justify(node.style.justify)),
                    flex_grow: if is_root {
                        0.0
                    } else if has_expanding_child {
                        node.style.flex_grow.max(1.0)
                    } else {
                        node.style.flex_grow.max(0.0)
                    },
                    // 巢狀於橫列內的橫列不可強佔 100% 寬（否則必然把同列兄弟擠出卡片）
                    flex_shrink: if in_row { 1.0 } else { 0.0 },
                    min_size: Size {
                        width: if in_row { length(0.0_f32) } else { auto() },
                        height: auto(),
                    },
                    size: if is_root {
                        Size {
                            width: percent(1.0_f32),
                            height: percent(1.0_f32),
                        }
                    } else if in_row {
                        Size::auto()
                    } else {
                        Size {
                            width: percent(1.0_f32),
                            height: auto(),
                        }
                    },
                    gap: Size {
                        width: length(node.style.gap),
                        height: length(node.style.gap),
                    },
                    padding: Rect::length(node.style.padding),
                    ..Style::DEFAULT
                };
                self.tree
                    .new_with_children(sized(style), &child_ids)
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Grid { columns } => {
                let mut child_ids = Vec::with_capacity(child_indices.len());
                for &ci in child_indices {
                    child_ids.push(self.build_flat_subtree(
                        nodes,
                        charts,
                        ci,
                        children_by_parent,
                        false,
                        ParentSlot::Column,
                    )?);
                }
                let cols = usize::from((*columns).max(1));
                // 按鈕／清單型格線靠頂緊密排列；純資料格線（如月曆）仍均分高度
                let has_button = child_indices
                    .iter()
                    .any(|&ci| matches!(nodes[ci].kind, FlatNodeKind::Button { .. }));
                let style = Style {
                    display: Display::Grid,
                    grid_template_columns: vec![fr(1.0_f32); cols],
                    // 儲存格內垂直置中：按鈕維持標準高度，不被拉伸成巨型膠囊
                    align_items: Some(AlignItems::Center),
                    align_content: has_button.then_some(AlignContent::Start),
                    flex_grow: if is_root {
                        0.0
                    } else {
                        node.style.flex_grow.max(1.0)
                    },
                    // 橫列中的格線只取用兄弟節點剩餘的寬度，不可強佔整列而擠壓旁邊的欄位
                    flex_basis: if in_row { length(0.0_f32) } else { auto() },
                    min_size: Size {
                        width: if in_row { length(0.0_f32) } else { auto() },
                        height: auto(),
                    },
                    size: if is_root {
                        Size {
                            width: percent(1.0_f32),
                            height: percent(1.0_f32),
                        }
                    } else if in_row {
                        Size::auto()
                    } else {
                        Size {
                            width: percent(1.0_f32),
                            height: auto(),
                        }
                    },
                    gap: Size {
                        width: length(node.style.gap),
                        height: length(node.style.gap),
                    },
                    padding: Rect::length(node.style.padding),
                    ..Style::DEFAULT
                };
                self.tree
                    .new_with_children(sized(style), &child_ids)
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Spacer => {
                let style = Style {
                    flex_grow: node.style.flex_grow.max(1.0),
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(style, None)
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Text {
                content,
                size,
                weight,
                color,
                tabular_nums,
                ellipsis,
            } => {
                // `[bar]`（行程彩色細直條）為固定寬度裝飾，不可被同列文字擠壓成 0 寬
                // `[col]`（直條圖的一根）同樣固定，寬度取節點的 `width-dip`
                let is_bar = matches!(content.as_str(), "[bar]" | "[col]");
                let style = Style {
                    size: Size::auto(),
                    // 橫列中的文字可收縮寬度；直欄中的文字不可被壓縮行高，
                    // 空間不足時改由同欄的圓環、走勢圖等彈性元素讓出高度。
                    // 會加省略號的文字（名稱）優先讓出寬度，同列不加省略號的數值只有在名稱
                    // 已縮到底時才跟著收縮——否則「2.1%」這類數值會被硬生生切掉
                    flex_shrink: if is_bar || !in_row {
                        0.0
                    } else if *ellipsis {
                        TEXT_ELLIPSIS_SHRINK
                    } else {
                        1.0
                    },
                    min_size: Size {
                        width: length(if is_bar { 3.0_f32 } else { 0.0_f32 }),
                        // 直條的高度就是數值，矮的一天不能被撐到一行字高
                        height: length(if content == "[col]" {
                            *size * 1.25
                        } else {
                            (*size * 1.25).max(14.0)
                        }),
                    },
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(
                        sized(style),
                        Some(PrimitiveKind::Text {
                            content: content.clone(),
                            size: *size,
                            weight: hero_data_weight(content, *size, *weight),
                            color: *color,
                            tabular_nums: *tabular_nums,
                            ellipsis: *ellipsis,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::RingGauge {
                label,
                ratio,
                value_text,
                color,
                value_font_size,
                stroke_width,
            } => {
                let style = gauge_style(&node.style);
                self.tree
                    .new_leaf_with_context(
                        sized(style),
                        Some(PrimitiveKind::RingGauge {
                            label: label.clone(),
                            ratio: if ratio.is_finite() {
                                ratio.clamp(0.0, 1.0)
                            } else {
                                0.0
                            },
                            value_text: value_text.clone(),
                            color: *color,
                            value_font_size: value_font_size.filter(|v| v.is_finite()),
                            stroke_width: stroke_width.filter(|v| v.is_finite()),
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::ArcGauge {
                label,
                ratio,
                value_text,
                color,
                value_font_size,
                stroke_width,
            } => {
                let style = gauge_style(&node.style);
                self.tree
                    .new_leaf_with_context(
                        sized(style),
                        Some(PrimitiveKind::ArcGauge {
                            label: label.clone(),
                            ratio: if ratio.is_finite() {
                                ratio.clamp(0.0, 1.0)
                            } else {
                                0.0
                            },
                            value_text: value_text.clone(),
                            color: *color,
                            value_font_size: value_font_size.filter(|v| v.is_finite()),
                            stroke_width: stroke_width.filter(|v| v.is_finite()),
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::AnalogClock {
                hour,
                minute,
                second,
                show_seconds,
                minimal_face,
            } => self
                .tree
                .new_leaf_with_context(
                    sized(gauge_style(&node.style)),
                    Some(PrimitiveKind::AnalogClock {
                        hour: (*hour).min(23),
                        minute: (*minute).min(59),
                        second: (*second).min(59),
                        show_seconds: *show_seconds,
                        minimal_face: *minimal_face,
                    }),
                )
                .map_err(|e| RenderError::Layout(format!("{e:?}"))),
            FlatNodeKind::ProgressBar {
                label,
                ratio,
                value_text,
                color,
            } => {
                let bar_height = if label.is_empty() && value_text.is_empty() {
                    SLIM_SLIDER_DIP
                } else {
                    30.0_f32
                };
                let style = Style {
                    size: Size {
                        width: percent(1.0_f32),
                        height: length(bar_height),
                    },
                    flex_shrink: 0.0,
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(
                        sized(style),
                        Some(PrimitiveKind::ProgressBar {
                            label: label.clone(),
                            ratio: if ratio.is_finite() {
                                ratio.clamp(0.0, 1.0)
                            } else {
                                0.0
                            },
                            value_text: value_text.clone(),
                            color: *color,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::RangeBar {
                start,
                end,
                marker,
                start_color,
                end_color,
            } => {
                let style = Style {
                    flex_grow: if node.style.flex_grow > 0.0 {
                        node.style.flex_grow
                    } else {
                        1.0
                    },
                    flex_shrink: 1.0,
                    size: Size {
                        width: if in_row { auto() } else { percent(1.0_f32) },
                        height: length(10.0_f32),
                    },
                    min_size: Size {
                        width: length(40.0_f32),
                        height: length(10.0_f32),
                    },
                    max_size: Size {
                        width: auto(),
                        height: length(12.0_f32),
                    },
                    align_self: Some(AlignItems::Center),
                    ..Style::DEFAULT
                };
                let (start, end, marker) = range_position(*start, *end, *marker);
                self.tree
                    .new_leaf_with_context(
                        sized(style),
                        Some(PrimitiveKind::RangeBar {
                            start,
                            end,
                            marker,
                            start_color: *start_color,
                            end_color: *end_color,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Divider { vertical } => {
                let style = if *vertical {
                    Style {
                        size: Size {
                            width: length(1.0_f32),
                            height: percent(1.0_f32),
                        },
                        min_size: Size {
                            width: length(1.0_f32),
                            height: length(8.0_f32),
                        },
                        max_size: Size {
                            width: length(1.0_f32),
                            height: auto(),
                        },
                        align_self: Some(AlignItems::Stretch),
                        flex_shrink: 0.0,
                        ..Style::DEFAULT
                    }
                } else {
                    Style {
                        size: Size {
                            width: percent(1.0_f32),
                            height: length(1.0_f32),
                        },
                        min_size: Size {
                            width: length(1.0_f32),
                            height: length(1.0_f32),
                        },
                        max_size: Size {
                            width: auto(),
                            height: length(1.0_f32),
                        },
                        flex_shrink: 0.0,
                        ..Style::DEFAULT
                    }
                };
                self.tree
                    .new_leaf_with_context(
                        style,
                        Some(PrimitiveKind::Divider {
                            vertical: *vertical,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Sparkline {
                primary,
                secondary,
                auto_scale,
                color,
                grid_lines,
            } => {
                let style = Style {
                    flex_grow: 1.0,
                    size: Size {
                        width: percent(1.0_f32),
                        height: auto(),
                    },
                    min_size: Size {
                        width: length(64.0_f32),
                        height: length(36.0_f32),
                    },
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(
                        sized(style),
                        Some(PrimitiveKind::Sparkline {
                            primary: primary.clone(),
                            secondary: secondary.clone(),
                            auto_scale: *auto_scale,
                            color: *color,
                            grid_lines: *grid_lines,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Button {
                action_id,
                label,
                icon,
                size_hint,
            } => {
                let icon_only =
                    label.is_empty() && crate::icons::button_style(icon.as_deref()).0.is_some();
                // 勾選圈（待辦清單）：不畫膠囊，寬度僅容納 22 DIP 圓圈
                let checkbox = icon_only && matches!(icon.as_deref(), Some("check" | "circle"));
                let quiet = icon_only
                    && matches!(
                        crate::icons::button_style(icon.as_deref()).1,
                        ButtonStyle::Quiet | ButtonStyle::Busy | ButtonStyle::Done
                    );
                let tile = icon.as_deref().and_then(TileIcon::parse);
                let poster = icon.as_deref().and_then(PosterTile::parse);
                let hint_h = size_hint
                    .filter(|h| h.is_finite())
                    .map(|h| h.clamp(24.0, 52.0));
                let style = if is_cover(&node.kind) {
                    // 不占位置：蓋住所在的容器；底板剛好是容器的大小
                    let bleed = if crate::icons::panel(icon.as_deref()).is_some() {
                        (0.0, 0.0)
                    } else {
                        COVER_BLEED
                    };
                    Style {
                        position: Position::Absolute,
                        inset: Rect {
                            left: length(-bleed.0),
                            right: length(-bleed.0),
                            top: length(-bleed.1),
                            bottom: length(-bleed.1),
                        },
                        ..Style::DEFAULT
                    }
                } else if let Some(tile) = &tile {
                    tile_button_style(tile, label, in_row)
                } else if let Some(poster) = &poster {
                    let size = Size {
                        width: length(f32::from(poster.width)),
                        height: length(f32::from(poster.height)),
                    };
                    Style {
                        size,
                        min_size: size,
                        max_size: size,
                        flex_shrink: 0.0,
                        ..Style::DEFAULT
                    }
                } else {
                    let min_h = hint_h.unwrap_or(28.0_f32);
                    let max_h = hint_h.unwrap_or(if icon_only { 36.0_f32 } else { 32.0_f32 });
                    let min_w = if checkbox {
                        24.0_f32
                    } else if icon_only {
                        hint_h.unwrap_or(30.0_f32)
                    } else {
                        36.0_f32
                    };
                    Style {
                        margin: if quiet {
                            Rect {
                                left: length(0.0_f32),
                                right: length(-QUIET_BUTTON_BLEED.0),
                                top: length(-QUIET_BUTTON_BLEED.1),
                                bottom: length(-QUIET_BUTTON_BLEED.1),
                            }
                        } else {
                            Rect::zero()
                        },
                        size: if checkbox {
                            Size {
                                width: length(24.0_f32),
                                height: auto(),
                            }
                        } else if let Some(h) = hint_h {
                            Size {
                                width: if quiet { length(h) } else { auto() },
                                height: length(h),
                            }
                        } else {
                            Size::auto()
                        },
                        // 純圖示鈕於窄卡片可等比收窄（最小 30 DIP），文字鈕維持內容寬度
                        flex_shrink: if icon_only && in_row && !quiet {
                            1.0
                        } else {
                            0.0
                        },
                        min_size: Size {
                            width: length(min_w),
                            height: length(min_h),
                        },
                        // Apple 小工具控制項高度上限（預設 28–36pt，具 size_hint 時放寬至 52pt）
                        max_size: Size {
                            width: auto(),
                            height: length(max_h),
                        },
                        ..Style::DEFAULT
                    }
                };
                self.tree
                    .new_leaf_with_context(
                        sized(style),
                        Some(PrimitiveKind::Button {
                            action_id: action_id.clone(),
                            label: label.clone(),
                            icon: icon.clone(),
                            size_hint: hint_h,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Image {
                asset_id,
                corner_radius,
            } => {
                let behind = crate::photo::PhotoAsset::parse(asset_id)
                    .map(|photo| photo.area)
                    .or_else(|| {
                        crate::panel::PanelAsset::parse(asset_id)
                            .map(|_| crate::photo::PhotoArea::Fill)
                    });
                if let Some(area) = behind {
                    return self
                        .tree
                        .new_leaf_with_context(
                            photo_style(area),
                            Some(PrimitiveKind::Image {
                                asset_id: asset_id.clone(),
                                corner_radius: *corner_radius,
                            }),
                        )
                        .map_err(|e| RenderError::Layout(format!("{e:?}")));
                }
                // `asset_id` 可帶 `@<邊長>` 後綴指定顯示尺寸（例：`icon:music@96` 作為封面主視覺）；
                // 帶參數的圖形另可寫 `@<寬>x<高>`
                let scene = crate::scene_art::parse(asset_id).map(|(_, size)| size);
                let (base_id, explicit) = split_asset_size(asset_id);
                let dim = explicit.unwrap_or(if base_id.starts_with("icon:") {
                    28.0_f32
                } else {
                    48.0_f32
                });
                let (width, height) = scene
                    .or_else(|| crate::live_art::box_of(asset_id))
                    .unwrap_or((dim, dim));
                let style = Style {
                    size: Size {
                        width: length(width),
                        height: length(height),
                    },
                    flex_shrink: 0.0,
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(
                        sized(style),
                        Some(PrimitiveKind::Image {
                            asset_id: asset_id.clone(),
                            corner_radius: *corner_radius,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Slider {
                action_id,
                ratio,
                color,
            } => {
                // Apple 風格滑桿：固定高度葉節點（保留旋鈕的垂直活動空間），寬度填滿容器。
                // `padding` 是上下各讓出的高度：讓到 `SLIM_SLIDER_DIP` 時與純進度條同高，旋鈕也較小
                let height = 2.0_f32
                    .mul_add(-node.style.padding.max(0.0), SLIDER_DIP)
                    .clamp(SLIM_SLIDER_DIP, SLIDER_DIP);
                let style = Style {
                    size: Size {
                        width: if in_row { auto() } else { percent(1.0_f32) },
                        height: length(height),
                    },
                    min_size: Size {
                        width: length(48.0_f32),
                        height: length(height),
                    },
                    flex_shrink: 0.0,
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(
                        sized(style),
                        Some(PrimitiveKind::Slider {
                            action_id: action_id.clone(),
                            ratio: if ratio.is_finite() {
                                ratio.clamp(0.0, 1.0)
                            } else {
                                0.0
                            },
                            color: *color,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
        }
    }
}

/// 滑桿的高度 (DIP)。
const SLIDER_DIP: f32 = 28.0;
/// 純進度條與矮滑桿的高度 (DIP)：兩者可以互換而不移動其他內容。
pub(crate) const SLIM_SLIDER_DIP: f32 = 16.0;

/// 照片與色底不佔版面空間：以絕對位置鋪在其他內容後面。
fn photo_style(area: crate::photo::PhotoArea) -> Style {
    use crate::photo::PhotoArea;
    let (left, top, size) = match area {
        PhotoArea::Fill => (
            0.0,
            0.0,
            Size {
                width: percent(1.0_f32),
                height: percent(1.0_f32),
            },
        ),
        PhotoArea::Rect(x, y, w, h) => (
            x,
            y,
            Size {
                width: length(w),
                height: length(h),
            },
        ),
    };
    Style {
        position: taffy::Position::Absolute,
        inset: Rect {
            left: length(left),
            top: length(top),
            right: auto(),
            bottom: auto(),
        },
        size,
        flex_shrink: 0.0,
        ..Style::DEFAULT
    }
}

/// 拆出圖片資源識別碼的 `@<邊長>` 尺寸後綴（DIP，限制於 16–240）。
#[must_use]
pub fn split_asset_size(asset_id: &str) -> (&str, Option<f32>) {
    match asset_id.rsplit_once('@') {
        Some((base, size)) => match size.parse::<f32>() {
            Ok(value) if value.is_finite() => (base, Some(value.clamp(16.0, 240.0))),
            _ => (asset_id, None),
        },
        None => (asset_id, None),
    }
}

fn measure_leaf_context(
    known_dimensions: Size<Option<f32>>,
    available_space: Size<AvailableSpace>,
    node_context: Option<&PrimitiveKind>,
    measurer: &dyn TextMeasurer,
) -> Size<f32> {
    let max_width = match known_dimensions.width {
        Some(w) => Some(w),
        None => match available_space.width {
            AvailableSpace::Definite(w) => Some(w),
            AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
        },
    };

    if let Some(kind) = node_context {
        match kind {
            PrimitiveKind::Text {
                content,
                size,
                weight,
                tabular_nums,
                ..
            } => {
                let (w, h) =
                    measurer.measure_text(content, *size, *weight, *tabular_nums, max_width);
                return Size {
                    width: known_dimensions.width.unwrap_or(w),
                    height: known_dimensions.height.unwrap_or(h),
                };
            }
            PrimitiveKind::Button {
                label,
                icon,
                size_hint,
                ..
            } => {
                if let Some(tile) = icon.as_deref().and_then(TileIcon::parse) {
                    // 內容寬度只算圖示本身：格線欄位不會因文字空間被撐寬（橫列中另有固定寬度）
                    return Size {
                        width: known_dimensions.width.unwrap_or(f32::from(tile.side_dip)),
                        height: known_dimensions.height.unwrap_or(tile.height_with(label)),
                    };
                }
                if let Some(poster) = icon.as_deref().and_then(PosterTile::parse) {
                    return Size {
                        width: f32::from(poster.width),
                        height: f32::from(poster.height),
                    };
                }
                // 樣式後綴（`:primary`／`:plain`）不算圖示：純文字主要按鈕不預留圖示寬度
                let icon = crate::icons::button_style(icon.as_deref()).0;
                if label.is_empty() && icon.is_some() {
                    let h = size_hint.unwrap_or(30.0);
                    let w = size_hint.map_or(44.0, |s| s.max(44.0));
                    return Size {
                        width: known_dimensions.width.unwrap_or(w),
                        height: known_dimensions.height.unwrap_or(h),
                    };
                }
                let (tw, th) = measurer.measure_text(label, 12.0, 500, false, max_width);
                let icon_extra = if icon.is_some() { 28.0 } else { 0.0 };
                let default_h = size_hint.unwrap_or((th + 10.0).max(28.0));
                return Size {
                    width: known_dimensions
                        .width
                        .unwrap_or((tw + icon_extra + 24.0).max(44.0)),
                    height: known_dimensions.height.unwrap_or(default_h),
                };
            }
            _ => {}
        }
    }

    Size {
        width: known_dimensions.width.unwrap_or(0.0),
        height: known_dimensions.height.unwrap_or(0.0),
    }
}

/// 橫列中的圖示磚寬度：圖示邊長加上兩側各留給文字的空間 (DIP)。
const TILE_ROW_SIDE_ROOM_DIP: f32 = 24.0;

/// 圖示磚按鈕（`icon` 為 `tile:` 編碼）的版面：高度固定為圖示 + 一行文字；
/// 在格線或直欄中伸展填滿格子寬度（同一網格每格位置一致），在橫列中為圖示加兩側文字空間的固定寬度。
fn tile_button_style(tile: &TileIcon, label: &str, in_row: bool) -> Style {
    let height = length(tile.height_with(label));
    // 格線與直欄：寬度自動並伸展填滿所在的格子或欄（百分比會以整個容器計算，不能用）
    let width = if in_row {
        length(f32::from(tile.side_dip) + TILE_ROW_SIDE_ROOM_DIP)
    } else {
        auto()
    };
    Style {
        size: Size { width, height },
        justify_self: (!in_row).then_some(AlignItems::Stretch),
        align_self: (!in_row).then_some(AlignItems::Stretch),
        min_size: Size {
            width: length(f32::from(tile.side_dip)),
            height,
        },
        max_size: Size {
            width: auto(),
            height,
        },
        flex_shrink: 0.0,
        ..Style::DEFAULT
    }
}

/// 圓環與弧形儀表：填滿分到的高度，至少 64 DIP。指定的寬度小於 [`SMALL_GAUGE_DIP`] 時是固定大小的
/// 正方形，才放得進 `1x2`、`2x1` 與清單列。
fn gauge_style(props: &StyleProps) -> Style {
    let small = props
        .with_sanitized_widths()
        .width_dip
        .filter(|w| *w < SMALL_GAUGE_DIP);
    // 指定的寬度比一般下限小時以它為準：60 寬的圓環就是 60 高，不會撐出所在的列
    let min = small.unwrap_or_else(|| {
        let width = props.with_sanitized_widths().width_dip;
        width.map_or(64.0, |w| w.min(64.0))
    });
    Style {
        flex_grow: if small.is_some() { 0.0 } else { 1.0 },
        size: Size {
            width: auto(),
            height: small.map_or_else(|| percent(1.0_f32), length),
        },
        min_size: Size {
            width: length(min),
            height: length(min),
        },
        ..Style::DEFAULT
    }
}

/// 蓋住所在容器的點擊範圍：不佔位置，判斷版面形式時也不算一個子節點。
fn is_cover(kind: &FlatNodeKind) -> bool {
    matches!(kind, FlatNodeKind::Button { icon, .. }
        if crate::icons::button_style(icon.as_deref()).1 == ButtonStyle::Cover)
}

/// 蓋住一列的點擊範圍（`:cover`）比內容多出的 (左右, 上下) 邊距 (DIP)：滑過時底色不貼著文字。
pub(crate) const COVER_BLEED: (f32, f32) = (6.0, 3.0);

/// 小於這個寬度的儀表是固定大小的正方形（DIP）。
const SMALL_GAUGE_DIP: f32 = 56.0;
/// 更新按鈕的點擊範圍比圖形大一圈（DIP）：不佔版面，圖形右緣才會對齊內距、標題列也不會變高。
const QUIET_BUTTON_BLEED: (f32, f32) = (5.0, 4.0);

/// 套用節點的寬度屬性（`width_dip`／`min_width_dip`／`max_width_dip`／`flex_basis_zero`）。
///
/// 全部未指定時樣式不變，唯一例外是「含走勢圖的多欄橫列」中會伸展的欄：基準寬度固定為 0，
/// 欄寬只由 `flex_grow` 決定，數值從「0 KB/s」變成「1,024 MB/s」時走勢圖不會跟著變寬變窄。
/// 沒有走勢圖的多欄橫列維持依內容分配（一律歸零會讓文字較長的欄被截斷），需要時以
/// `flex_basis_zero` 指定。
fn apply_width_props(mut style: Style, props: &StyleProps, slot: ParentSlot) -> Style {
    // 原生直連的小工具不經過沙盒邊界的清理，這裡再清一次
    let props = props.with_sanitized_widths();
    let in_row = slot != ParentSlot::Column;
    if let Some(min) = props.min_width_dip {
        style.min_size.width = length(min);
    }
    if let Some(max) = props.max_width_dip {
        style.max_size.width = length(max);
    }
    if let Some(width) = props.width_dip {
        style.size.width = length(width);
        // 種類內建的下限（例如走勢圖 64 DIP）不可把指定的寬度撐大
        style.min_size.width = length(width);
        if in_row {
            style.flex_grow = 0.0;
            style.flex_shrink = 0.0;
            style.flex_basis = auto();
        }
        return style;
    }
    // 直欄的主軸是高度，基準歸零只對橫列有意義
    if in_row && (props.flex_basis_zero || slot == (ParentSlot::EqualColumn { has_chart: true })) {
        if props.flex_basis_zero && props.flex_grow.is_finite() && props.flex_grow > 0.0 {
            style.flex_grow = props.flex_grow;
        }
        if style.flex_grow > 0.0 {
            style.flex_basis = length(0.0_f32);
        }
    }
    style
}

/// 節點在父容器中的位置類型（決定收縮與等寬欄行為）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParentSlot {
    /// 位於直欄（或為根節點）
    Column,
    /// 位於一般橫列
    Row,
    /// 位於子節點全為直欄的多欄橫列；`has_chart` 表示這一列（含更深層）有走勢圖
    EqualColumn { has_chart: bool },
}

/// 標出自己或任一層子孫是走勢圖的節點。
fn chart_containers(nodes: &[FlatUiNode]) -> Vec<bool> {
    let mut marked = vec![false; nodes.len()];
    let is_chart = |n: &FlatUiNode| matches!(n.kind, FlatNodeKind::Sparkline { .. });
    if !nodes.iter().any(is_chart) {
        return marked;
    }
    let index: HashMap<u32, usize> = nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
    for start in (0..nodes.len()).filter(|&i| is_chart(&nodes[i])) {
        let mut next = Some(start);
        // 遇到已標記的節點就停：上層都標過了，節點清單不成樹時也不會無限迴圈
        while let Some(i) = next.filter(|&i| !marked[i]) {
            marked[i] = true;
            next = nodes[i].parent.and_then(|pid| index.get(&pid).copied());
        }
    }
    marked
}

const fn map_align(mode: AlignMode) -> AlignItems {
    match mode {
        AlignMode::Start => AlignItems::FlexStart,
        AlignMode::Center => AlignItems::Center,
        AlignMode::End => AlignItems::FlexEnd,
        AlignMode::Stretch => AlignItems::Stretch,
    }
}

const fn map_justify(mode: JustifyMode) -> JustifyContent {
    match mode {
        JustifyMode::Start => JustifyContent::FlexStart,
        JustifyMode::Center => JustifyContent::Center,
        JustifyMode::End => JustifyContent::FlexEnd,
        JustifyMode::SpaceBetween => JustifyContent::SpaceBetween,
    }
}

fn collect_primitives(
    tree: &TaffyTree<Option<PrimitiveKind>>,
    node_id: NodeId,
    offset_x: f32,
    offset_y: f32,
    out: &mut Vec<DrawPrimitive>,
) -> Result<(), RenderError> {
    let layout = tree
        .layout(node_id)
        .map_err(|e| RenderError::Layout(format!("{e:?}")))?;
    let abs_x = offset_x + layout.location.x;
    let abs_y = offset_y + layout.location.y;

    if let Some(Some(kind)) = tree.get_node_context(node_id) {
        out.push(DrawPrimitive {
            x: abs_x,
            y: abs_y,
            width: layout.size.width,
            height: layout.size.height,
            kind: kind.clone(),
        });
    }

    let children = tree
        .children(node_id)
        .map_err(|e| RenderError::Layout(format!("{e:?}")))?;
    for child in children {
        collect_primitives(tree, child, abs_x, abs_y, out)?;
    }
    Ok(())
}

impl DrawPrimitive {
    /// 互動元素是否可以使用；`:disabled` 的按鈕不回應點擊，也不列入鍵盤與螢幕閱讀器的可操作清單。
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        !matches!(
            &self.kind,
            PrimitiveKind::Button { icon, .. }
                if crate::icons::button_style(icon.as_deref()).1
                    == ButtonStyle::Disabled
                    || crate::icons::panel(icon.as_deref()).is_some_and(|p| !p.clickable)
        )
    }
}

/// 鋪在內容後面的照片與色底。
fn is_photo(prim: &DrawPrimitive) -> bool {
    matches!(&prim.kind, PrimitiveKind::Image { asset_id, .. }
        if crate::photo::PhotoAsset::parse(asset_id).is_some()
            || crate::panel::PanelAsset::parse(asset_id).is_some())
}

/// 依點擊座標 `(x_dip, y_dip)` 在排版原語中查找命中的互動按鈕 `action_id`。
#[must_use]
pub fn hit_test_action(primitives: &[DrawPrimitive], x_dip: f32, y_dip: f32) -> Option<&str> {
    for prim in primitives.iter().rev() {
        let (PrimitiveKind::Button { action_id, .. } | PrimitiveKind::Slider { action_id, .. }) =
            &prim.kind
        else {
            continue;
        };
        if prim.is_enabled()
            && x_dip >= prim.x
            && x_dip <= prim.x + prim.width
            && y_dip >= prim.y
            && y_dip <= prim.y + prim.height
        {
            return Some(action_id.as_str());
        }
    }
    None
}

/// 版面稽核發現的問題種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutIssueKind {
    /// 原語超出卡片邊界（會被卡片圓角裁切）
    OutOfBounds,
    /// 有內容的原語被壓縮到幾乎看不見，或高度不足以容納一行文字
    Collapsed,
    /// 不允許省略的文字比配置到的寬度還寬（會溢出或被裁切）
    TextOverflow,
    /// 兩段文字互相重疊
    TextOverlap,
    /// 文字因寬度不足以省略號截斷（設計上允許，但值得檢視）
    TextTruncated,
    /// 數字、時間或單位被省略號截斷：讀者看到的是錯的值，一律算跑版
    DataTruncated,
    /// 內容總高度略多於卡片，文字列被壓縮了一點行高（字仍完整，但列距比設計值緊）
    Squeezed,
    /// 內容比卡片的可用區域大，吃進了卡片內距（仍在卡片內，但貼近邊緣）
    PaddingIntrusion,
    /// 同一版面換了數值長度後，走勢圖的水平位置或寬度跟著改變（即時更新時會抖動）
    WidthDrift,
    /// 文字小於輔助標註的字級下限（[`FONT_CAPTION_MIN_DIP`]）
    TextTooSmall,
}

impl LayoutIssueKind {
    /// 是否屬於「跑版」：內容溢出、重疊、看不見或走勢圖抖動。省略號截斷與字級過小不算。
    #[must_use]
    pub const fn is_breakage(self) -> bool {
        !matches!(
            self,
            Self::TextTruncated | Self::Squeezed | Self::PaddingIntrusion | Self::TextTooSmall
        )
    }
}

/// 版面稽核發現的單一問題。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutIssue {
    /// 問題種類
    pub kind: LayoutIssueKind,
    /// 發生問題的內容與尺寸說明
    pub detail: String,
}

/// 圓環下方保留給標籤的高度（DIP）。
pub(crate) const GAUGE_LABEL_BAND: f32 = 18.0;

/// 圓環的線寬、半徑，以及環內放得下文字的寬度 (DIP)。
#[derive(Debug, Clone, Copy)]
pub(crate) struct GaugeRoom {
    pub stroke: f32,
    pub radius: f32,
    pub inner: f32,
}

/// 直徑 `avail` 的圓環；繪製與稽核共用。
pub(crate) fn gauge_room(avail: f32, stroke_width: Option<f32>) -> GaugeRoom {
    let stroke = stroke_width
        .filter(|w| w.is_finite())
        .map_or_else(|| (avail * 0.092).clamp(5.0, 12.0), |w| w.clamp(3.0, 18.0));
    let radius = ((avail - stroke) * 0.5 - 1.0).max(14.0);
    // 40 DIP 以下的小圓環留白少一些，才放得下「40%」
    let margin = if avail <= 40.0 { 6.0 } else { 10.0 };
    GaugeRoom {
        stroke,
        radius,
        inner: (2.0 * (radius - stroke * 0.5) - margin).max(16.0),
    }
}

/// 與數字一起出現的中文字詞；較長的排在前面。
const DATA_WORDS: [&str; 57] = [
    "更新於",
    "分鐘",
    "小時",
    "星期",
    "上午",
    "下午",
    "凌晨",
    "早上",
    "中午",
    "晚上",
    "今天",
    "明天",
    "昨天",
    "後天",
    "現在",
    "剩餘",
    "還剩",
    "還有",
    "已過",
    "已用",
    "可用",
    "公里",
    "年",
    "月",
    "日",
    "號",
    "週",
    "一",
    "二",
    "三",
    "四",
    "五",
    "六",
    "天",
    "時",
    "分",
    "秒",
    "前",
    "後",
    "剩",
    "約",
    "共",
    "個",
    "次",
    "筆",
    "項",
    "張",
    "首",
    "元",
    "點",
    "度",
    "級",
    "至",
    "到",
    "萬",
    "億",
    "兆",
];

/// 與數字一起出現的英文單位（小寫）。
const DATA_UNITS: [&str; 51] = [
    "am", "pm", "ms", "s", "m", "h", "d", "w", "b", "k", "g", "t", "kb", "mb", "gb", "tb", "kib",
    "mib", "gib", "tib", "bps", "kbps", "mbps", "gbps", "hz", "khz", "mhz", "ghz", "rpm", "kw",
    "v", "mv", "a", "ma", "wh", "mwh", "mah", "c", "f", "km", "kmh", "mph", "hpa", "fps", "db",
    "dbm", "x", "usd", "twd", "nt", "us",
];

/// 整段文字只由數字、時間、單位與標點組成（`12:30`、`天後`、`下午 11:58`、`1.2 GB/s`）。
///
/// 名稱裡有數字（`WH-1000XM5`、`3 月會議`）不算：名稱可以加省略號。
fn is_data_text(content: &str) -> bool {
    let text = ["[center]", "[today]", "[dot]"]
        .iter()
        .find_map(|mark| content.strip_prefix(mark))
        .unwrap_or_else(|| crate::icons::split_inline_icon(content).1);
    let mut rest = text;
    let mut meaning = false;
    while let Some(first) = rest.chars().next() {
        if first.is_ascii_alphabetic() {
            let end = rest
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(rest.len());
            let word = rest[..end].to_ascii_lowercase();
            if !DATA_UNITS.contains(&word.as_str()) {
                return false;
            }
            meaning = true;
            rest = &rest[end..];
        } else if first.is_alphabetic() {
            let Some(after) = DATA_WORDS.iter().find_map(|w| rest.strip_prefix(w)) else {
                return false;
            };
            meaning = true;
            rest = after;
        } else {
            meaning |= first.is_ascii_digit();
            rest = &rest[first.len_utf8()..];
        }
    }
    meaning
}

/// 文字比框寬時的問題種類；省略號可以截短名稱，不能截短數值。
fn cut_kind(content: &str, ellipsis: bool) -> LayoutIssueKind {
    if !ellipsis {
        LayoutIssueKind::TextOverflow
    } else if is_data_text(content) {
        LayoutIssueKind::DataTruncated
    } else {
        LayoutIssueKind::TextTruncated
    }
}

/// 畫在其他元件裡的一段文字：內容、自然寬度、可用寬度、放不下時是否加省略號。
type InnerText<'a> = (&'a str, f32, f32, bool);

/// 按鈕、進度條與圓環自己畫的文字；字級與留白和繪製時相同。
fn inner_texts<'a>(prim: &'a DrawPrimitive, measurer: &dyn TextMeasurer) -> Vec<InnerText<'a>> {
    let wide = |text: &str, size: f32, weight: u16, digits: bool| {
        measurer.measure_text(text, size, weight, digits, None).0
    };
    let (icon_of, mut texts) = (crate::icons::split_inline_icon, Vec::new());
    match &prim.kind {
        PrimitiveKind::Button { label, icon, .. } => {
            let raw = icon.as_deref();
            // 圖示磚與海報有自己的多行標題
            if label.is_empty()
                || raw
                    .is_some_and(|i| TileIcon::parse(i).is_some() || PosterTile::parse(i).is_some())
                || crate::icons::panel(raw).is_some()
            {
                return texts;
            }
            let (name, style) = crate::icons::button_style(raw);
            let (inline, text) = icon_of(label);
            if style == ButtonStyle::Cover || text.is_empty() {
                return texts;
            }
            let glyph = (prim.height * 0.48).clamp(11.0, 15.0);
            let (room, ellipsis) = if name.or(inline).is_some() {
                (prim.width - glyph - 29.0, true)
            } else {
                (prim.width, false)
            };
            texts.push((text, wide(text, 12.0, 500, false), room, ellipsis));
        }
        PrimitiveKind::ProgressBar {
            label, value_text, ..
        } => {
            let ((mark, name), (sign, value)) = (icon_of(label), icon_of(value_text));
            let start = if mark.is_some() { 18.0 } else { 0.0 };
            let value_w = if value.is_empty() {
                0.0
            } else {
                wide(value, 11.5, 600, true)
            };
            texts.push((value, value_w, prim.width - start + 1.0, false));
            if !name.is_empty() {
                let taken = if value_text.is_empty() {
                    0.0
                } else {
                    value_w + 9.0 + if sign.is_some() { 16.0 } else { 0.0 }
                };
                let room = prim.width - start - taken;
                texts.push((name, wide(name, 11.5, 500, false), room, true));
            }
        }
        PrimitiveKind::RingGauge {
            label,
            value_text,
            stroke_width,
            ..
        }
        | PrimitiveKind::ArcGauge {
            label,
            value_text,
            stroke_width,
            ..
        } => {
            let band = if label.is_empty() {
                0.0
            } else {
                GAUGE_LABEL_BAND
            };
            let side = prim.width.min(prim.height - band);
            // 數值會自動縮到輔助標註的下限；連下限都放不下才是問題。
            // 畫字的框比環內寬 4 DIP，字的左右各有約 1 DIP 的空白
            let room = gauge_room(side, *stroke_width).inner + 6.0;
            let value = icon_of(value_text).1;
            let (number, unit) = value
                .rsplit_once(' ')
                .filter(|(number, unit)| !number.contains(' ') && !unit.is_empty())
                .unwrap_or((value, ""));
            for (text, weight) in [(number, 540), (unit, 500)] {
                if !text.is_empty() {
                    let least = wide(text, FONT_CAPTION_MIN_DIP, weight, weight == 540);
                    texts.push((text, least, room, false));
                }
            }
            let (mark, name) = icon_of(label);
            if !name.is_empty() {
                let room = prim.width - if mark.is_some() { 16.5 } else { 0.0 };
                texts.push((name, wide(name, 11.0, 500, false), room, true));
            }
        }
        _ => {}
    }
    texts
}

/// 整張卡片都是同一個點擊範圍（收合的資料夾）：刻意鋪滿，不算吃進內距。
fn covers_card(prim: &DrawPrimitive, width: f32, height: f32) -> bool {
    let PrimitiveKind::Button { icon, .. } = &prim.kind else {
        return false;
    };
    crate::icons::button_style(icon.as_deref()).1 == ButtonStyle::Cover
        && prim.x <= 1.0
        && prim.y <= 1.0
        && prim.x + prim.width >= width - 1.0
        && prim.y + prim.height >= height - 1.0
}

/// 稽核排版結果：檢查每個原語是否完整落在卡片內、文字是否放得下且互不重疊。
///
/// `measurer` 必須與排版時使用的量測器相同，才能判斷文字的自然寬度是否超過配置寬度。
#[must_use]
#[cfg(test)]
pub(crate) fn audit_primitives(
    primitives: &[DrawPrimitive],
    width_dip: f32,
    height_dip: f32,
    measurer: &dyn TextMeasurer,
) -> Vec<LayoutIssue> {
    audit_primitives_with_padding(primitives, width_dip, height_dip, 0.0, measurer)
}

/// 同 [`audit_primitives`]，另外檢查內容是否吃進卡片根節點的內距 `padding_dip`。
#[must_use]
#[allow(clippy::too_many_lines)]
pub(crate) fn audit_primitives_with_padding(
    primitives: &[DrawPrimitive],
    width_dip: f32,
    height_dip: f32,
    padding_dip: f32,
    measurer: &dyn TextMeasurer,
) -> Vec<LayoutIssue> {
    // 次像素捨入容許值 (DIP)
    const EPS: f32 = 0.75;
    let mut issues = Vec::new();
    let mut text_rects: Vec<(&str, f32, f32, f32, f32)> = Vec::new();
    for prim in primitives {
        let what = match &prim.kind {
            PrimitiveKind::Text { content, .. } => format!("文字「{content}」"),
            PrimitiveKind::RingGauge { label, .. } => format!("圓環「{label}」"),
            PrimitiveKind::ArcGauge { label, .. } => format!("弧形儀表「{label}」"),
            PrimitiveKind::ProgressBar { label, .. } => format!("進度條「{label}」"),
            PrimitiveKind::RangeBar { .. } => "區間條".to_string(),
            PrimitiveKind::Divider { .. } => "分隔線".to_string(),
            PrimitiveKind::Sparkline { .. } => "走勢圖".to_string(),
            PrimitiveKind::Button { action_id, .. } => format!("按鈕 {action_id}"),
            PrimitiveKind::Slider { action_id, .. } => format!("滑桿 {action_id}"),
            PrimitiveKind::Image { asset_id, .. } => format!("圖片 {asset_id}"),
            PrimitiveKind::AnalogClock { .. } => "類比時鐘".to_string(),
        };
        if prim.x < -EPS
            || prim.y < -EPS
            || prim.x + prim.width > width_dip + EPS
            || prim.y + prim.height > height_dip + EPS
        {
            issues.push(LayoutIssue {
                kind: LayoutIssueKind::OutOfBounds,
                detail: format!(
                    "{what} 位於 ({:.1}, {:.1}) {:.1}×{:.1}，超出 {width_dip:.0}×{height_dip:.0} 卡片",
                    prim.x, prim.y, prim.width, prim.height
                ),
            });
        } else if padding_dip > 0.0 && !is_photo(prim) && !covers_card(prim, width_dip, height_dip)
        {
            // 更新按鈕的點擊範圍刻意超出內距，圖形本身仍對齊
            let (bleed_x, bleed_y) = match &prim.kind {
                PrimitiveKind::Button { icon, label, .. }
                    if label.is_empty()
                        && matches!(
                            crate::icons::button_style(icon.as_deref()).1,
                            ButtonStyle::Quiet | ButtonStyle::Busy | ButtonStyle::Done
                        ) =>
                {
                    QUIET_BUTTON_BLEED
                }
                PrimitiveKind::Button { icon, .. }
                    if crate::icons::button_style(icon.as_deref()).1 == ButtonStyle::Cover =>
                {
                    COVER_BLEED
                }
                _ => (0.0, 0.0),
            };
            let over_right = prim.x + prim.width - (width_dip - padding_dip) - bleed_x;
            let over_bottom = prim.y + prim.height - (height_dip - padding_dip) - bleed_y;
            // 1 DIP 以內視為捨入誤差
            if over_right > 1.0 || over_bottom > 1.0 {
                issues.push(LayoutIssue {
                    kind: LayoutIssueKind::PaddingIntrusion,
                    detail: format!(
                        "{what} 超出內容區 右 {:.1} / 下 {:.1} DIP（內距 {padding_dip:.0}）",
                        over_right.max(0.0),
                        over_bottom.max(0.0)
                    ),
                });
            }
        }
        let font_size = match &prim.kind {
            // `[bar]` 是行程的彩色直條、`[col]` 是直條圖的一根，圓點是圖形，都不是文字
            PrimitiveKind::Text { content, size, .. }
                if !content.trim().is_empty()
                    && !matches!(
                        content.trim_start_matches("[center]"),
                        "[bar]" | "[col]" | "●" | "○"
                    ) =>
            {
                Some(*size)
            }
            PrimitiveKind::RingGauge {
                value_text,
                value_font_size,
                ..
            }
            | PrimitiveKind::ArcGauge {
                value_text,
                value_font_size,
                ..
            } if !value_text.is_empty() => *value_font_size,
            _ => None,
        };
        if let Some(size) = font_size.filter(|s| *s < FONT_CAPTION_MIN_DIP) {
            issues.push(LayoutIssue {
                kind: LayoutIssueKind::TextTooSmall,
                detail: format!(
                    "{what} 字級 {size:.1} DIP，低於下限 {FONT_CAPTION_MIN_DIP:.1} DIP"
                ),
            });
        }
        // 檢查小工具是否在內容字串內自行塞入省略號截斷（對應 A6：應交由版面引擎依實際寬度省略）
        let label_text = match &prim.kind {
            PrimitiveKind::Text { content, .. } => Some(content.as_str()),
            PrimitiveKind::RingGauge { label, .. }
            | PrimitiveKind::ArcGauge { label, .. }
            | PrimitiveKind::ProgressBar { label, .. } => Some(label.as_str()),
            _ => None,
        };
        if let Some(raw) = label_text {
            if looks_like_widget_self_truncation(raw) {
                issues.push(LayoutIssue {
                    kind: LayoutIssueKind::TextTruncated,
                    detail: format!("{what} 疑似由小工具自行以省略號截斷，請改由版面引擎處理省略"),
                });
            }
        }
        for (text, natural, room, ellipsis) in inner_texts(prim, measurer) {
            if natural > room + EPS {
                issues.push(LayoutIssue {
                    kind: cut_kind(text, ellipsis),
                    detail: format!(
                        "{what} 裡的「{text}」 需要 {natural:.1} DIP，只有 {:.1} DIP",
                        room.max(0.0)
                    ),
                });
            }
        }
        if let PrimitiveKind::Text {
            content,
            size,
            weight,
            tabular_nums,
            ellipsis,
            ..
        } = &prim.kind
        {
            if content.trim().is_empty() {
                continue;
            }
            let (natural_w, natural_h) =
                measurer.measure_text(content, *size, *weight, *tabular_nums, None);
            // 行高內含上下留白：少於四分之一行高的壓縮不會切到字，僅列距變緊
            let deficit = natural_h - prim.height;
            if prim.width < 1.0 || deficit > natural_h * 0.25 {
                issues.push(LayoutIssue {
                    kind: LayoutIssueKind::Collapsed,
                    detail: format!(
                        "{what} 只分配到 {:.1}×{:.1}（需要 {natural_w:.1}×{natural_h:.1}）",
                        prim.width, prim.height
                    ),
                });
            } else if deficit > 1.0 {
                issues.push(LayoutIssue {
                    kind: LayoutIssueKind::Squeezed,
                    detail: format!(
                        "{what} 只分配到 {:.1}×{:.1}（需要 {natural_w:.1}×{natural_h:.1}）",
                        prim.width, prim.height
                    ),
                });
            } else if natural_w > prim.width + EPS {
                issues.push(LayoutIssue {
                    kind: cut_kind(content, *ellipsis),
                    detail: format!("{what} 需要 {natural_w:.1} DIP，只有 {:.1} DIP", prim.width),
                });
            }
            text_rects.push((content.as_str(), prim.x, prim.y, prim.width, prim.height));
        } else if matches!(prim.kind, PrimitiveKind::Divider { .. }) {
            // 髮絲分隔線寬或高為 1 DIP 屬預期設計，僅在完全為 0 時視為塌陷
            if prim.width < 0.5 || prim.height < 0.5 {
                issues.push(LayoutIssue {
                    kind: LayoutIssueKind::Collapsed,
                    detail: format!("{what} 只分配到 {:.1}×{:.1}", prim.width, prim.height),
                });
            }
        } else if prim.width < 1.0 || prim.height < 1.0 {
            issues.push(LayoutIssue {
                kind: LayoutIssueKind::Collapsed,
                detail: format!("{what} 只分配到 {:.1}×{:.1}", prim.width, prim.height),
            });
        }
    }
    for (i, a) in text_rects.iter().enumerate() {
        for b in &text_rects[i + 1..] {
            let overlap_w = (a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1);
            let overlap_h = (a.2 + a.4).min(b.2 + b.4) - a.2.max(b.2);
            // 行高內含上下留白，垂直方向需重疊超過 2 DIP 才算字疊在一起
            if overlap_w > 1.5 && overlap_h > 2.0 {
                issues.push(LayoutIssue {
                    kind: LayoutIssueKind::TextOverlap,
                    detail: format!(
                        "文字「{}」與「{}」重疊 {overlap_w:.1}×{overlap_h:.1} DIP",
                        a.0, b.0
                    ),
                });
            }
        }
    }
    issues
}

/// 稽核走勢圖寬度不變性：`frames` 是同一版面在不同數值長度下的排版結果，
/// 逐一與第一幀比較每張走勢圖的 `x` 與 `width`，差距達 0.01 DIP 即回報 [`LayoutIssueKind::WidthDrift`]。
///
/// 走勢圖數量不同也算問題（數值變長不該讓圖表出現或消失）。
#[must_use]
pub fn audit_sparkline_width_invariance(frames: &[Vec<DrawPrimitive>]) -> Vec<LayoutIssue> {
    const TOLERANCE_DIP: f32 = 0.01;
    let charts = |frame: &[DrawPrimitive]| -> Vec<(f32, f32)> {
        frame
            .iter()
            .filter(|p| matches!(p.kind, PrimitiveKind::Sparkline { .. }))
            .map(|p| (p.x, p.width))
            .collect()
    };
    let Some((first, rest)) = frames.split_first() else {
        return Vec::new();
    };
    let base = charts(first);
    let mut issues = Vec::new();
    for (i, frame) in rest.iter().enumerate() {
        let live = charts(frame);
        let frame_no = i + 2;
        if live.len() != base.len() {
            issues.push(LayoutIssue {
                kind: LayoutIssueKind::WidthDrift,
                detail: format!(
                    "第 {frame_no} 幀有 {} 張走勢圖，第 1 幀有 {} 張",
                    live.len(),
                    base.len()
                ),
            });
            continue;
        }
        for (n, (&(x0, w0), &(x, w))) in base.iter().zip(&live).enumerate() {
            if (x - x0).abs() >= TOLERANCE_DIP || (w - w0).abs() >= TOLERANCE_DIP {
                issues.push(LayoutIssue {
                    kind: LayoutIssueKind::WidthDrift,
                    detail: format!(
                        "第 {} 張走勢圖在第 {frame_no} 幀由 x {x0:.2} 寬 {w0:.2} 變成 x {x:.2} 寬 {w:.2}",
                        n + 1
                    ),
                });
            }
        }
    }
    issues
}

/// 判斷小工具送出的文字是否疑似「小工具自行以省略號截斷」（而非合理的進行中／按鈕提示詞）。
///
/// 例如 `"Keychron K3…"` 或 `"會議記錄 2026..."` 會回傳 `true`；
/// `"同步中…"`、`"載入中…"`、`"設定…"` 等狀態／動作後綴則回傳 `false`。
#[must_use]
pub fn looks_like_widget_self_truncation(text: &str) -> bool {
    let trimmed = text.trim_end();
    let stem = trimmed
        .strip_suffix('…')
        .or_else(|| trimmed.strip_suffix("..."));
    let Some(prefix) = stem else {
        return false;
    };
    let prefix = prefix.trim_end();
    if prefix.is_empty() {
        return false;
    }
    // 常見狀態進行中（「同步中…」「載入中…」「更新中…」）與動作提示（「設定…」「更多…」）屬刻意文案，不算截字
    if prefix.ends_with('中')
        || prefix.ends_with("設定")
        || prefix.ends_with("更多")
        || prefix.ends_with("載入")
        || prefix.ends_with("重新安裝")
    {
        return false;
    }
    true
}

/// 便捷函式：以估算量測器計算樹狀 [`UiNode`] 排版。
///
/// # Errors
/// 排版失敗時回傳 [`RenderError::Layout`]。
#[cfg(test)]
pub(crate) fn compute_layout(
    root: &UiNode,
    width_dip: f32,
    height_dip: f32,
) -> Result<Vec<DrawPrimitive>, RenderError> {
    let flat = root.to_flat_nodes();
    compute_layout_flat(&flat, width_dip, height_dip, &ApproxTextMeasurer)
}

/// 便捷函式：以指定 [`TextMeasurer`] 計算 WIT 0.2 扁平節點排版。
///
/// # Errors
/// 排版失敗時回傳 [`RenderError::Layout`]。
pub fn compute_layout_flat(
    nodes: &[FlatUiNode],
    width_dip: f32,
    height_dip: f32,
    measurer: &dyn TextMeasurer,
) -> Result<Vec<DrawPrimitive>, RenderError> {
    let mut engine = LayoutEngine::new();
    engine.compute_flat(nodes, width_dip, height_dip, measurer)
}

#[cfg(test)]
mod tests {
    #[test]
    fn hero_numbers_get_a_heavier_weight_but_clocks_and_temperatures_do_not() {
        use super::{HERO_DATA_WEIGHT, hero_data_weight};
        assert_eq!(hero_data_weight("58%", 48.0, 400), HERO_DATA_WEIGHT);
        assert_eq!(hero_data_weight("2,110.00", 28.0, 400), HERO_DATA_WEIGHT);
        assert_eq!(hero_data_weight("1.76", 40.0, 300), HERO_DATA_WEIGHT);
        assert_eq!(hero_data_weight("18:19", 48.0, 400), 400);
        assert_eq!(hero_data_weight("26°", 48.0, 300), 300);
        assert_eq!(hero_data_weight("台北", 30.0, 400), 400);
        assert_eq!(hero_data_weight("58%", 13.0, 400), 400);
        assert_eq!(hero_data_weight("58%", 48.0, 600), 600);
    }

    use super::*;

    fn text_prim(content: &str, x: f32, y: f32, width: f32, ellipsis: bool) -> DrawPrimitive {
        let (_, h) = ApproxTextMeasurer.measure_text(content, 12.0, 500, false, None);
        DrawPrimitive {
            x,
            y,
            width,
            height: h,
            kind: PrimitiveKind::Text {
                content: content.to_string(),
                size: 12.0,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis,
            },
        }
    }

    /// 並排的指標列（天氣 4×4、網路 6×4）以相同份數分欄：不論欄數與數值長短，各欄都等寬並填滿整列。
    #[test]
    fn equal_shares_give_equal_columns_for_any_text_length() {
        use deskkit_common::UiNode;
        let cell = |value: &str| {
            let text = UiNode::Text {
                content: value.to_string(),
                size: 13.0,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            };
            // 分隔線填滿整欄：量得到欄的左右緣
            UiNode::VStack {
                gap: 2.0,
                padding: 0.0,
                children: vec![UiNode::divider(), text],
            }
            .with_flex_share(1.0)
        };
        for values in [
            &["28°", "100%", "--", "128 km/h"][..],
            &["--", "--", "--", "--"],
            &["", "192.168.100.200", "1"],
            &["1", "最高下載 1,234 MB/s"],
        ] {
            let nodes = UiNode::HStack {
                gap: 8.0,
                padding: 16.0,
                children: values.iter().map(|v| cell(v)).collect(),
            }
            .to_flat_nodes();
            let columns: Vec<(f32, f32)> = LayoutEngine::new()
                .compute_flat(&nodes, 336.0, 100.0, &ApproxTextMeasurer)
                .expect("layout")
                .into_iter()
                .filter(|p| matches!(p.kind, PrimitiveKind::Divider { .. }))
                .map(|p| (p.x, p.width))
                .collect();
            assert_eq!(columns.len(), values.len());
            #[allow(clippy::cast_precision_loss)]
            let expected = (304.0 - 8.0 * (values.len() - 1) as f32) / values.len() as f32;
            for (i, (x, width)) in columns.iter().enumerate() {
                assert!((width - expected).abs() <= 1.0, "{values:?} {columns:?}");
                #[allow(clippy::cast_precision_loss)]
                let left = 16.0 + (expected + 8.0) * i as f32;
                assert!((x - left).abs() <= 1.0, "{values:?} {columns:?}");
            }
        }
    }

    #[test]
    fn audit_reports_overflow_truncation_overlap_and_out_of_bounds() {
        let (natural, _) = ApproxTextMeasurer.measure_text("CPU 使用率", 12.0, 500, false, None);
        // 放得下、完全在卡片內：沒有問題
        let ok = [text_prim("CPU 使用率", 16.0, 16.0, natural, false)];
        assert_eq!(
            audit_primitives(&ok, 160.0, 160.0, &ApproxTextMeasurer),
            Vec::new()
        );

        let kinds = |prims: &[DrawPrimitive]| -> Vec<LayoutIssueKind> {
            audit_primitives(prims, 160.0, 160.0, &ApproxTextMeasurer)
                .into_iter()
                .map(|i| i.kind)
                .collect()
        };
        // 寬度不足：允許省略的文字回報「截斷」，不允許的回報「溢出」
        assert_eq!(
            kinds(&[text_prim("CPU 使用率", 16.0, 16.0, natural - 10.0, true)]),
            vec![LayoutIssueKind::TextTruncated]
        );
        assert_eq!(
            kinds(&[text_prim("CPU 使用率", 16.0, 16.0, natural - 10.0, false)]),
            vec![LayoutIssueKind::TextOverflow]
        );
        // 超出卡片右緣
        assert_eq!(
            kinds(&[text_prim("CPU 使用率", 150.0, 16.0, natural, false)]),
            vec![LayoutIssueKind::OutOfBounds]
        );
        // 兩段文字疊在一起
        assert_eq!(
            kinds(&[
                text_prim("CPU 使用率", 16.0, 16.0, natural, false),
                text_prim("CPU 使用率", 20.0, 18.0, natural, false),
            ]),
            vec![LayoutIssueKind::TextOverlap]
        );
        // 被壓扁的進度條
        let squashed = DrawPrimitive {
            x: 16.0,
            y: 40.0,
            width: 100.0,
            height: 0.0,
            kind: PrimitiveKind::ProgressBar {
                label: "記憶體".to_string(),
                ratio: 0.5,
                value_text: "50%".to_string(),
                color: SemanticColor::Accent,
            },
        };
        assert_eq!(kinds(&[squashed]), vec![LayoutIssueKind::Collapsed]);
        // 行高被壓 2 DIP：列距變緊但字完整；壓掉一半以上才算看不見
        let mut tight = text_prim("CPU 使用率", 16.0, 16.0, natural, false);
        let full_h = tight.height;
        tight.height = full_h - 2.0;
        assert_eq!(kinds(&[tight.clone()]), vec![LayoutIssueKind::Squeezed]);
        tight.height = full_h * 0.4;
        assert_eq!(kinds(&[tight]), vec![LayoutIssueKind::Collapsed]);
        // 內容吃進卡片內距：仍在卡片內，但會貼近邊緣
        let low = text_prim("CPU 使用率", 16.0, 140.0, natural, false);
        let with_padding = |prims: &[DrawPrimitive]| -> Vec<LayoutIssueKind> {
            audit_primitives_with_padding(prims, 160.0, 160.0, 16.0, &ApproxTextMeasurer)
                .into_iter()
                .map(|i| i.kind)
                .collect()
        };
        assert_eq!(
            with_padding(std::slice::from_ref(&low)),
            vec![LayoutIssueKind::PaddingIntrusion]
        );
        assert_eq!(kinds(&[low]), Vec::new());
        assert!(!LayoutIssueKind::PaddingIntrusion.is_breakage());
        assert!(!LayoutIssueKind::Squeezed.is_breakage());
        assert!(LayoutIssueKind::Collapsed.is_breakage());
        assert!(!LayoutIssueKind::TextTruncated.is_breakage());
        // A6：小工具自行在文字結尾塞入「…」會被版面稽核抓出；「同步中…」這類進行中文案不會誤報
        assert!(looks_like_widget_self_truncation("Keychron K3…"));
        assert!(looks_like_widget_self_truncation("Long device name..."));
        assert!(!looks_like_widget_self_truncation("同步中…"));
        assert!(!looks_like_widget_self_truncation("載入中..."));
        assert!(!looks_like_widget_self_truncation("設定…"));
        let self_cut = text_prim("Keychron K3…", 16.0, 16.0, 120.0, true);
        assert_eq!(kinds(&[self_cut]), vec![LayoutIssueKind::TextTruncated]);
    }

    #[test]
    fn a_cut_number_time_or_unit_is_breakage_but_a_cut_name_is_not() {
        for data in [
            "12349",
            "天",
            "天後",
            "時",
            "[center]上午 11:30",
            "下午 11:58",
            "2060 年",
            "1.2 GB/s",
            "昨天 · −13 小時",
            "[clock] 14:32",
            "▲2.28%",
            "12/6 週三",
            "<1 ms",
            "NT$1,234",
            "−5°",
        ] {
            assert!(is_data_text(data), "{data}");
        }
        for name in [
            "[center]斯德哥爾摩",
            "WH-1000XM5",
            "DELL U2723QE",
            "3 月產品會議",
            "全家旅行",
            "",
            " · ",
            "—",
            "0050 元大台灣50",
            "Wi-Fi 7",
            "RTX 4090",
            "24 Hour Party",
            "三天三夜",
        ] {
            assert!(!is_data_text(name), "{name}");
        }
        let kind = |content: &str, ellipsis| {
            let prim = text_prim(content, 16.0, 16.0, 8.0, ellipsis);
            let issues = audit_primitives(&[prim], 160.0, 160.0, &ApproxTextMeasurer);
            assert_eq!(issues.len(), 1, "{content}");
            issues[0].kind
        };
        assert_eq!(kind("天後", true), LayoutIssueKind::DataTruncated);
        assert_eq!(kind("天後", false), LayoutIssueKind::TextOverflow);
        assert_eq!(kind("斯德哥爾摩", true), LayoutIssueKind::TextTruncated);
        assert!(LayoutIssueKind::DataTruncated.is_breakage());
    }

    #[test]
    fn text_painted_inside_other_controls_is_audited() {
        let kinds = |width: f32, height: f32, kind: PrimitiveKind| -> Vec<LayoutIssueKind> {
            let prim = DrawPrimitive {
                x: 16.0,
                y: 16.0,
                width,
                height,
                kind,
            };
            audit_primitives(&[prim], 336.0, 160.0, &ApproxTextMeasurer)
                .into_iter()
                .map(|i| i.kind)
                .collect()
        };
        let button = |icon: Option<&str>| PrimitiveKind::Button {
            action_id: "go".to_string(),
            label: "重新連線".to_string(),
            icon: icon.map(str::to_string),
            size_hint: None,
        };
        assert_eq!(kinds(80.0, 28.0, button(None)), Vec::new());
        assert_eq!(
            kinds(40.0, 28.0, button(None)),
            vec![LayoutIssueKind::TextOverflow]
        );
        assert_eq!(
            kinds(80.0, 28.0, button(Some("reset"))),
            vec![LayoutIssueKind::TextTruncated]
        );
        let bar = |value: &str| PrimitiveKind::ProgressBar {
            label: "記憶體".to_string(),
            ratio: 0.5,
            value_text: value.to_string(),
            color: SemanticColor::Accent,
        };
        assert_eq!(kinds(120.0, 30.0, bar("50%")), Vec::new());
        assert_eq!(
            kinds(70.0, 30.0, bar("120 / 256 GB")),
            vec![
                LayoutIssueKind::TextOverflow,
                LayoutIssueKind::TextTruncated
            ]
        );
        let ring = |value: &str| PrimitiveKind::RingGauge {
            label: String::new(),
            ratio: 0.5,
            value_text: value.to_string(),
            color: SemanticColor::Accent,
            value_font_size: None,
            stroke_width: None,
        };
        assert_eq!(kinds(80.0, 80.0, ring("12,349 天")), Vec::new());
        assert_eq!(
            kinds(40.0, 40.0, ring("12,349 天")),
            vec![LayoutIssueKind::TextOverflow]
        );
    }

    /// 計數每次實際文字量測，用來確認快取命中時完全沒有重新排版。
    struct CountingMeasurer(std::cell::Cell<usize>);

    impl TextMeasurer for CountingMeasurer {
        fn measure_text(
            &self,
            content: &str,
            size: f32,
            weight: u16,
            tabular_nums: bool,
            max_width: Option<f32>,
        ) -> (f32, f32) {
            self.0.set(self.0.get() + 1);
            ApproxTextMeasurer.measure_text(content, size, weight, tabular_nums, max_width)
        }
    }

    /// 只有一段文字改變時只量那一段，結果與全部重量相同；記住的數量有上限。
    #[test]
    fn unchanged_text_is_not_measured_again() {
        let list = |value: &str| {
            let row = |name: &str, value: &str| UiNode::HStack {
                gap: 6.0,
                padding: 0.0,
                children: vec![
                    UiNode::text(name, 12.0, false),
                    UiNode::text(value, 12.0, true),
                ],
            };
            UiNode::VStack {
                gap: 4.0,
                padding: 14.0,
                children: vec![
                    row("處理器", value),
                    row("記憶體", "31%"),
                    row("磁碟", "62%"),
                ],
            }
            .to_flat_nodes()
        };
        let measurer = CountingMeasurer(std::cell::Cell::new(0));
        let mut engine = LayoutEngine::new();
        let count = |engine: &mut LayoutEngine, value: &str| {
            let before = measurer.0.get();
            let got = engine
                .compute_flat(&list(value), 160.0, 160.0, &measurer)
                .expect("layout");
            let calls = measurer.0.get() - before;
            let fresh = LayoutEngine::new()
                .compute_flat_uncached(&list(value), 160.0, 160.0, &ApproxTextMeasurer)
                .expect("layout");
            assert_eq!(got, fresh);
            calls
        };
        let first = count(&mut engine, "7%");
        let next = count(&mut engine, "100%");
        assert!(next * 2 <= first, "{next} / {first}");
        for at in 0..2 * MEASURE_GENERATION {
            count(&mut engine, &format!("#{at}"));
        }
        let kept = engine.measured.recent.len() + engine.measured.older.len();
        assert!(kept <= 2 * MEASURE_GENERATION, "{kept}");
    }

    /// 玻璃濃度改變字重後，同樣的內容要重新排版，不可沿用舊的寬度。
    #[test]
    fn layouts_are_not_shared_between_text_weights() {
        struct Wide(u8);
        impl TextMeasurer for Wide {
            fn measure_text(&self, _: &str, _: f32, _: u16, _: bool, _: Option<f32>) -> (f32, f32) {
                (40.0 + f32::from(self.0), 16.0)
            }

            fn variant(&self) -> u8 {
                self.0
            }
        }
        let nodes = UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Text {
                content: "2,110".into(),
                size: 13.0,
                weight: 400,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: false,
            }],
        }
        .to_flat_nodes();
        let mut engine = LayoutEngine::default();
        let mut width = |variant| {
            engine
                .compute_flat(&nodes, 160.0, 160.0, &Wide(variant))
                .expect("layout")[0]
                .width
        };
        assert_eq!([width(0), width(4), width(0)], [40.0, 44.0, 40.0]);
    }

    #[test]
    fn range_bar_animation_reuses_cached_layout() {
        let bar = |start, end, marker| UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::text("週一", 13.0, false),
                UiNode::RangeBar {
                    start,
                    end,
                    marker,
                    start_color: SemanticColor::Accent,
                    end_color: SemanticColor::Warning,
                },
            ],
        };
        let measurer = CountingMeasurer(std::cell::Cell::new(0));
        let mut engine = LayoutEngine::new();
        engine
            .compute_flat(&bar(0.1, 0.4, None).to_flat_nodes(), 160.0, 40.0, &measurer)
            .expect("layout");
        let calls = measurer.0.get();
        for (start, end, marker) in [(0.2, 0.6, Some(0.3)), (f32::NAN, 2.0, Some(f32::NAN))] {
            let nodes = bar(start, end, marker).to_flat_nodes();
            let live = engine
                .compute_flat(&nodes, 160.0, 40.0, &measurer)
                .expect("layout");
            assert_eq!((measurer.0.get(), engine.memo.len()), (calls, 1));
            let fresh = LayoutEngine::new()
                .compute_flat(&nodes, 160.0, 40.0, &measurer)
                .expect("layout");
            assert_eq!(live, fresh);
            measurer.0.set(calls);
        }
    }

    #[test]
    fn gauge_ratio_animation_reuses_cached_layout_and_patches_ratios() {
        let tree = |cpu: f32, disk: f32| UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children: vec![
                UiNode::text("系統", 13.0, false),
                UiNode::HStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::RingGauge {
                            label: "CPU".to_string(),
                            ratio: cpu,
                            value_text: "42%".to_string(),
                            color: SemanticColor::Accent,
                        },
                        UiNode::Spacer,
                        UiNode::text("3.1 GHz", 11.0, true),
                    ],
                },
                UiNode::ProgressBar {
                    label: "C:".to_string(),
                    ratio: disk,
                    value_text: "61%".to_string(),
                    color: SemanticColor::Accent,
                },
            ],
        };
        let measurer = CountingMeasurer(std::cell::Cell::new(0));
        let mut engine = LayoutEngine::new();
        let first = engine
            .compute_flat(&tree(0.10, 0.20).to_flat_nodes(), 336.0, 336.0, &measurer)
            .expect("layout succeeds");
        let initial_calls = measurer.0.get();
        assert!(initial_calls > 0);

        // 彈簧動畫的中間幀：只有比例不同 → 不重新量測文字，位置不變，比例為最新值
        let mid = engine
            .compute_flat(&tree(0.37, 0.55).to_flat_nodes(), 336.0, 336.0, &measurer)
            .expect("layout succeeds");
        assert_eq!(measurer.0.get(), initial_calls);
        assert_eq!(engine.memo.len(), 1);
        assert_eq!(first.len(), mid.len());
        for (a, b) in first.iter().zip(&mid) {
            assert_eq!((a.x, a.y, a.width, a.height), (b.x, b.y, b.width, b.height));
        }
        let ratios: Vec<f32> = mid
            .iter()
            .filter_map(|p| match p.kind {
                PrimitiveKind::RingGauge { ratio, .. }
                | PrimitiveKind::ProgressBar { ratio, .. } => Some(ratio),
                _ => None,
            })
            .collect();
        assert_eq!(ratios, vec![0.37, 0.55]);
        assert_eq!(
            mid,
            engine
                .compute_flat_uncached(&tree(0.37, 0.55).to_flat_nodes(), 336.0, 336.0, &measurer)
                .expect("layout succeeds")
        );

        // 圓環中央的數值不影響版面；標籤改變才重新排版
        let before = measurer.0.get();
        let mut changed = tree(0.37, 0.55).to_flat_nodes();
        for node in &mut changed {
            if let FlatNodeKind::RingGauge { value_text, .. } = &mut node.kind {
                *value_text = "100%".to_string();
            }
        }
        let live = engine
            .compute_flat(&changed, 336.0, 336.0, &measurer)
            .expect("layout succeeds");
        assert_eq!(measurer.0.get(), before);
        assert_eq!(
            live,
            engine
                .compute_flat_uncached(&changed, 336.0, 336.0, &measurer)
                .expect("layout succeeds")
        );
        for node in &mut changed {
            if let FlatNodeKind::ProgressBar { label, .. } = &mut node.kind {
                *label = "資料磁碟".to_string();
            }
        }
        let live = engine
            .compute_flat(&changed, 336.0, 336.0, &measurer)
            .expect("layout succeeds");
        assert_eq!(engine.memo.len(), 2, "重新排版");
        assert_eq!(
            live,
            engine
                .compute_flat_uncached(&changed, 336.0, 336.0, &measurer)
                .expect("layout succeeds")
        );
    }

    #[test]
    fn counting_numbers_and_sliding_charts_reuse_the_layout() {
        let card = |value: &str, tabular: bool, points: &[f32]| {
            UiNode::VStack {
                gap: 6.0,
                padding: 12.0,
                children: vec![
                    UiNode::text(value, 24.0, tabular),
                    UiNode::Sparkline {
                        points: points.to_vec(),
                        secondary: None,
                        auto_scale: false,
                        color: SemanticColor::Accent,
                    },
                ],
            }
            .to_flat_nodes()
        };
        let measurer = CountingMeasurer(std::cell::Cell::new(0));
        let mut engine = LayoutEngine::new();
        let mut layout = |nodes: &[FlatUiNode]| {
            let before = measurer.0.get();
            let live = engine
                .compute_flat(nodes, 336.0, 160.0, &measurer)
                .expect("layout succeeds");
            let remeasured = measurer.0.get() > before;
            let fresh = LayoutEngine::new()
                .compute_flat_uncached(nodes, 336.0, 160.0, &measurer)
                .expect("layout succeeds");
            assert_eq!(live, fresh);
            remeasured
        };
        assert!(layout(&card("45%", true, &[0.1; 30])));
        assert!(!layout(&card("78%", true, &[0.2; 120])), "只換數字與資料");
        assert!(layout(&card("100%", true, &[0.2; 30])), "位數不同");
        assert!(layout(&card("45%", false, &[0.1; 30])));
        assert!(layout(&card("71%", false, &[0.1; 30])), "不等寬的數字");
    }

    #[test]
    fn computes_hstack_ring_gauges_without_overlap() {
        let ui = UiNode::HStack {
            gap: 12.0,
            padding: 16.0,
            children: vec![
                UiNode::RingGauge {
                    label: "CPU".to_string(),
                    ratio: 0.42,
                    value_text: "42%".to_string(),
                    color: SemanticColor::Accent,
                },
                UiNode::RingGauge {
                    label: "RAM".to_string(),
                    ratio: 0.65,
                    value_text: "65%".to_string(),
                    color: SemanticColor::Accent,
                },
            ],
        };
        let primitives = compute_layout(&ui, 336.0, 160.0).expect("layout succeeds");
        assert_eq!(primitives.len(), 2);
        assert!(primitives[0].x >= 16.0);
        assert!(primitives[0].x + primitives[0].width + 11.5 <= primitives[1].x);
        assert!(primitives[0].height > 100.0);
    }

    #[test]
    fn hstack_text_never_collapses_to_zero_width() {
        let ui = UiNode::HStack {
            gap: 8.0,
            padding: 14.0,
            children: vec![
                UiNode::text("Wi-Fi", 12.0, false),
                UiNode::Button {
                    action_id: "toggle_unit".to_string(),
                    label: "MiB/s".to_string(),
                    icon: None,
                },
            ],
        };
        let primitives = compute_layout(&ui, 336.0, 160.0).expect("layout succeeds");
        assert_eq!(primitives.len(), 2);
        assert!(
            primitives[0].width > 20.0,
            "text width collapsed: {}",
            primitives[0].width
        );
        assert!(
            primitives[1].width >= 40.0,
            "button width collapsed: {}",
            primitives[1].width
        );
        assert_eq!(
            hit_test_action(&primitives, primitives[1].x + 5.0, primitives[1].y + 5.0),
            Some("toggle_unit")
        );
    }

    #[test]
    fn diff_cache_skips_unchanged_frames() {
        let mut cache = FrameDiffCache::default();
        let frame_a = UiNode::text("12.5%", 16.0, true);
        let frame_b = UiNode::text("14.0%", 16.0, true);

        assert!(cache.needs_redraw(&frame_a, 160.0, 160.0));
        assert!(!cache.needs_redraw(&frame_a, 160.0, 160.0));
        assert!(cache.needs_redraw(&frame_b, 160.0, 160.0));
    }

    fn ring_fixture_text(content: &str, size: f32) -> UiNode {
        UiNode::Text {
            content: content.into(),
            size,
            weight: 500,
            color: deskkit_common::SemanticColor::Secondary,
            tabular_nums: true,
            ellipsis: true,
        }
    }

    fn ring_fixture_ring(stroke: f32, value_size: f32) -> UiNode {
        UiNode::RingGauge {
            label: String::new(),
            ratio: 0.5,
            value_text: "50%".into(),
            color: deskkit_common::SemanticColor::Success,
        }
        .with_stroke_width(stroke)
        .with_value_font_size(value_size)
    }

    /// gpu-monitor large：VStack{gap8,padding16}[標題列, ring]
    fn ring_fixture_gpu_large() -> UiNode {
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children: vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        ring_fixture_text("顯卡", 13.0),
                        UiNode::Spacer,
                        ring_fixture_text("62°C", 11.0),
                    ],
                },
                ring_fixture_ring(10.5, 32.0),
            ],
        }
    }

    /// gpu-monitor xlarge：HStack{gap16,padding16}[左欄, 分隔, 右欄]
    fn ring_fixture_gpu_xlarge() -> UiNode {
        UiNode::HStack {
            gap: 16.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: vec![
                                ring_fixture_text("顯卡", 13.0),
                                UiNode::Spacer,
                                ring_fixture_text("62°C", 11.0),
                            ],
                        },
                        ring_fixture_ring(11.0, 34.0),
                    ],
                },
                UiNode::v_divider(),
                UiNode::VStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        ring_fixture_text("60 秒走勢", 11.0),
                        ring_fixture_text("引擎負載", 12.0),
                    ],
                },
            ],
        }
    }

    /// pomodoro large：VStack{gap16,padding16}[標題列, VStack{padding6}[ring], 控制列]
    fn ring_fixture_pomo_large() -> UiNode {
        UiNode::VStack {
            gap: 16.0,
            padding: 16.0,
            children: vec![
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: vec![ring_fixture_text("番茄鐘", 13.0), UiNode::Spacer],
                },
                UiNode::VStack {
                    gap: 0.0,
                    padding: 6.0,
                    children: vec![ring_fixture_ring(11.0, 36.0)],
                },
                UiNode::HStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::Spacer,
                        ring_fixture_text("開始", 13.0),
                        UiNode::Spacer,
                    ],
                },
            ],
        }
    }

    /// pomodoro xlarge：HStack{gap20,padding16}[左欄 ring, 分隔, 右欄]
    fn ring_fixture_pomo_xlarge() -> UiNode {
        UiNode::HStack {
            gap: 20.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 4.0,
                    children: vec![ring_fixture_ring(12.0, 42.0)],
                },
                UiNode::v_divider(),
                UiNode::VStack {
                    gap: 10.0,
                    padding: 0.0,
                    children: vec![
                        ring_fixture_text("專注階段", 13.0),
                        ring_fixture_text("第 1 輪 / 共 4 輪", 12.0),
                        ring_fixture_text("今日完成 3 輪", 12.0),
                    ],
                },
            ],
        }
    }

    /// §6.1／§9.2 圓環線寬護欄：以gpu-monitor與番茄鐘的實際容器幾何為樣本，
    /// 斷言「線寬／環徑」落在輕量帶（3%–10%）。§6.1 建議 8%–10% 且目標是「避免笨重」，
    /// §9.2 以 GPU 小工具的輕量風格為磁碟／系統環的基準；任何版面改動讓環徑膨脹而線寬
    /// 未與時調整、或線寬被改厚超出帶寬，都會在此失敗。
    #[test]
    fn ring_gauge_strokes_stay_light() {
        let trees = [
            ring_fixture_gpu_large(),
            ring_fixture_gpu_xlarge(),
            ring_fixture_pomo_large(),
            ring_fixture_pomo_xlarge(),
        ];
        // (名称, 樹索引, 寬, 高, 線寬)：線寬與各小工具 `with_stroke_width` 的現行值一致。
        let cases: [(&str, usize, f32, f32, f32); 4] = [
            ("gpu_large", 0, 336.0, 336.0, 10.5),
            ("gpu_xlarge", 1, 512.0, 336.0, 11.0),
            ("pomo_large", 2, 336.0, 336.0, 11.0),
            ("pomo_xlarge", 3, 512.0, 336.0, 12.0),
        ];
        for (name, idx, w, h, stroke) in cases {
            let prims = compute_layout(&trees[idx], w, h).expect("layout");
            let ring_prim = prims
                .iter()
                .find(|p| matches!(p.kind, PrimitiveKind::RingGauge { .. }))
                .expect("ring primitive");
            // 環徑取 painter 的 avail 口徑：min(寬, 高 − 標籤帶)；此處 label 為空，帶寬為 0。
            let avail = ring_prim.width.min(ring_prim.height);
            let ratio = stroke / avail;
            assert!(
                (0.03..=0.10).contains(&ratio),
                "{name}: stroke {stroke} / avail {avail:.1} = {:.1}% 超出輕量帶 3%–10%",
                ratio * 100.0
            );
        }
    }

    // ---- 寬度鎖定契約 ----

    const SPEEDS: [&str; 6] = [
        "0 KB/s",
        "9 KB/s",
        "85.2 KB/s",
        "1,024 KB/s",
        "999.9 MB/s",
        "1.85 GB/s",
    ];

    fn flat(id: u32, parent: Option<u32>, kind: FlatNodeKind, style: StyleProps) -> FlatUiNode {
        FlatUiNode {
            id,
            parent,
            kind,
            style,
            accessible_label: None,
        }
    }

    fn speed_text(content: &str, size: f32) -> FlatNodeKind {
        FlatNodeKind::Text {
            content: content.into(),
            size,
            weight: 500,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    fn chart(samples: usize, peak: f32) -> FlatNodeKind {
        FlatNodeKind::Sparkline {
            primary: vec![peak; samples],
            secondary: None,
            auto_scale: true,
            color: SemanticColor::Accent,
            grid_lines: 2,
        }
    }

    fn grow(flex_grow: f32) -> StyleProps {
        StyleProps {
            flex_grow,
            ..StyleProps::default()
        }
    }

    /// 雙欄卡片：左欄速率文字、右欄標籤與走勢圖。
    fn speed_card(speed: &str, left: StyleProps, right: StyleProps) -> Vec<FlatUiNode> {
        let root = StyleProps {
            gap: 12.0,
            padding: 16.0,
            ..StyleProps::default()
        };
        vec![
            flat(0, None, FlatNodeKind::HStack, root),
            flat(1, Some(0), FlatNodeKind::VStack, left),
            flat(2, Some(1), speed_text(speed, 28.0), StyleProps::default()),
            flat(3, Some(0), FlatNodeKind::VStack, right),
            flat(4, Some(3), speed_text(speed, 12.0), StyleProps::default()),
            flat(
                5,
                Some(3),
                chart(speed.len() * 7, 1.0),
                StyleProps::default(),
            ),
        ]
    }

    /// 以同一個引擎連續排版各種速率（含快取路徑）。
    fn speed_frames(build: impl Fn(&str) -> Vec<FlatUiNode>) -> Vec<Vec<DrawPrimitive>> {
        let mut engine = LayoutEngine::new();
        SPEEDS
            .iter()
            .map(|s| {
                engine
                    .compute_flat(&build(s), 336.0, 160.0, &ApproxTextMeasurer)
                    .expect("layout")
            })
            .collect()
    }

    fn chart_rect(frame: &[DrawPrimitive]) -> (f32, f32) {
        frame
            .iter()
            .find(|p| matches!(p.kind, PrimitiveKind::Sparkline { .. }))
            .map(|p| (p.x, p.width))
            .expect("sparkline")
    }

    #[test]
    fn equal_columns_split_by_grow_ratio_regardless_of_text_length() {
        for (l, r) in [(1.0, 1.0), (1.0, 1.25), (0.62, 1.0)] {
            let frames = speed_frames(|s| speed_card(s, grow(l), grow(r)));
            assert_eq!(audit_sparkline_width_invariance(&frames), Vec::new());
            let inner = 336.0 - 32.0 - 12.0;
            let (x, w) = chart_rect(&frames[0]);
            // Taffy 會把座標捨入到整數 DIP
            assert!((w - inner * r / (l + r)).abs() <= 0.5, "{l}:{r} w={w}");
            assert!((x + w - 320.0).abs() < 0.01, "{l}:{r} x={x} w={w}");
        }
    }

    #[test]
    fn columns_without_a_chart_still_follow_their_content() {
        let row = |marked: bool| {
            let style = StyleProps {
                flex_basis_zero: marked,
                ..grow(1.0)
            };
            let nodes = vec![
                flat(0, None, FlatNodeKind::HStack, StyleProps::default()),
                flat(1, Some(0), FlatNodeKind::VStack, style),
                flat(
                    2,
                    Some(1),
                    speed_text("3.80 GHz", 20.0),
                    StyleProps::default(),
                ),
                flat(3, Some(0), FlatNodeKind::VStack, style),
                flat(4, Some(3), speed_text("1", 20.0), StyleProps::default()),
            ];
            compute_layout_flat(&nodes, 336.0, 160.0, &ApproxTextMeasurer).expect("layout")
        };
        // 預設：文字較長的左欄拿到較寬的空間；明確指定後才平分
        assert!(row(false)[1].x > 180.0, "x={}", row(false)[1].x);
        assert!((row(true)[1].x - 168.0).abs() < 0.01);
    }

    #[test]
    fn audit_flags_text_below_the_caption_floor() {
        let kinds = |size: f32| {
            let mut prim = text_prim("說明", 16.0, 16.0, 60.0, false);
            if let PrimitiveKind::Text { size: s, .. } = &mut prim.kind {
                *s = size;
            }
            audit_primitives(&[prim], 160.0, 160.0, &ApproxTextMeasurer)
                .into_iter()
                .map(|i| i.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds(FONT_CAPTION_MIN_DIP), Vec::new());
        assert_eq!(kinds(11.0), vec![LayoutIssueKind::TextTooSmall]);
        assert!(!LayoutIssueKind::TextTooSmall.is_breakage());
    }

    #[test]
    fn fixed_width_column_locks_the_chart() {
        let locked = StyleProps {
            width_dip: Some(124.0),
            ..grow(1.0)
        };
        let frames = speed_frames(|s| speed_card(s, locked, grow(1.0)));
        assert_eq!(audit_sparkline_width_invariance(&frames), Vec::new());
        let (x, w) = chart_rect(&frames[0]);
        assert!((x - (16.0 + 124.0 + 12.0)).abs() < 0.01, "x={x}");
        assert!((w - 168.0).abs() < 0.01, "w={w}");
    }

    #[test]
    fn chart_directly_in_a_row_is_stable_next_to_locked_nodes() {
        // 走勢圖直接放在橫列（不是多欄版面），左側是固定寬文字，或雙方都只看比例
        let row = |s: &str, text: StyleProps, spark: StyleProps| {
            vec![
                flat(0, None, FlatNodeKind::HStack, grow(0.0)),
                flat(1, Some(0), speed_text(s, 20.0), text),
                flat(2, Some(0), chart(s.len(), 3.0), spark),
            ]
        };
        let fixed = StyleProps {
            width_dip: Some(96.0),
            ..StyleProps::default()
        };
        let frames = speed_frames(|s| row(s, fixed, StyleProps::default()));
        assert_eq!(audit_sparkline_width_invariance(&frames), Vec::new());
        assert!((chart_rect(&frames[0]).1 - 240.0).abs() < 0.01);

        let ratio = |g| StyleProps {
            flex_basis_zero: true,
            ..grow(g)
        };
        let frames = speed_frames(|s| row(s, ratio(1.0), ratio(2.0)));
        assert_eq!(audit_sparkline_width_invariance(&frames), Vec::new());
        assert!((chart_rect(&frames[0]).1 - 224.0).abs() < 0.01);
    }

    #[test]
    fn invariance_audit_reports_a_content_sized_column() {
        // 左欄不伸展也未鎖寬：寬度跟著文字走，稽核必須抓到
        let frames = speed_frames(|s| speed_card(s, grow(0.0), grow(1.0)));
        let issues = audit_sparkline_width_invariance(&frames);
        assert_ne!(issues, Vec::new());
        assert!(
            issues
                .iter()
                .all(|i| i.kind == LayoutIssueKind::WidthDrift && i.kind.is_breakage())
        );
        // 圖表消失同樣要回報
        let missing = [frames[0].clone(), Vec::new()];
        assert_eq!(audit_sparkline_width_invariance(&missing).len(), 1);
        assert_eq!(audit_sparkline_width_invariance(&[]), Vec::new());
    }

    #[test]
    fn samples_and_peaks_never_move_the_chart() {
        let mut engine = LayoutEngine::new();
        let frames: Vec<_> = [(0, 0.0), (1, 0.5), (60, 100.0), (600, 1.0e9)]
            .into_iter()
            .map(|(n, peak)| {
                let mut nodes = speed_card("1 KB/s", grow(0.0), grow(1.0));
                nodes[5].kind = chart(n, peak);
                engine
                    .compute_flat(&nodes, 336.0, 160.0, &ApproxTextMeasurer)
                    .expect("layout")
            })
            .collect();
        assert_eq!(audit_sparkline_width_invariance(&frames), Vec::new());
    }

    #[test]
    fn min_and_max_width_bound_a_flexible_column() {
        let bounded = |min, max| StyleProps {
            min_width_dip: min,
            max_width_dip: max,
            ..grow(1.0)
        };
        let width = |right| {
            let nodes = speed_card("1 KB/s", grow(1.0), right);
            let frame = compute_layout_flat(&nodes, 336.0, 160.0, &ApproxTextMeasurer);
            chart_rect(&frame.expect("layout")).1
        };
        assert!((width(bounded(None, Some(100.0))) - 100.0).abs() < 0.01);
        assert!((width(bounded(Some(200.0), None)) - 200.0).abs() < 0.01);
        // 上下限顛倒：以最小值為準
        assert!((width(bounded(Some(120.0), Some(80.0))) - 120.0).abs() < 0.01);
    }

    #[test]
    fn invalid_widths_lay_out_like_unset_ones() {
        let base = compute_layout_flat(
            &speed_card("1 KB/s", grow(1.0), grow(1.0)),
            336.0,
            160.0,
            &ApproxTextMeasurer,
        )
        .expect("layout");
        for bad in [f32::NAN, f32::INFINITY, -8.0] {
            let style = StyleProps {
                width_dip: Some(bad),
                min_width_dip: Some(bad),
                max_width_dip: Some(bad),
                ..grow(1.0)
            };
            let nodes = speed_card("1 KB/s", style, grow(1.0));
            let live = compute_layout_flat(&nodes, 336.0, 160.0, &ApproxTextMeasurer);
            assert_eq!(live.expect("layout"), base, "{bad}");
        }
    }

    #[test]
    fn width_props_leave_the_vertical_axis_alone() {
        // 直欄的主軸是高度：基準歸零與固定寬度都不可改變子節點的高度
        let card = |style: StyleProps| {
            let nodes = vec![
                flat(0, None, FlatNodeKind::VStack, StyleProps::default()),
                flat(
                    1,
                    Some(0),
                    speed_text("1 KB/s", 20.0),
                    StyleProps::default(),
                ),
                flat(2, Some(0), chart(8, 1.0), style),
            ];
            compute_layout_flat(&nodes, 160.0, 160.0, &ApproxTextMeasurer).expect("layout")
        };
        let base = card(grow(1.0));
        let zero = StyleProps {
            flex_basis_zero: true,
            ..grow(1.0)
        };
        assert_eq!(card(zero), base);
        let narrow = card(StyleProps {
            width_dip: Some(40.0),
            ..grow(1.0)
        });
        assert!((narrow[1].width - 40.0).abs() < 0.01);
        assert!((narrow[1].height - base[1].height).abs() < 0.01);
    }

    #[test]
    fn layout_memo_distinguishes_width_props() {
        let mut engine = LayoutEngine::new();
        let mut chart_x = |width_dip| {
            let left = StyleProps {
                width_dip,
                ..grow(1.0)
            };
            let nodes = speed_card("1 KB/s", left, grow(1.0));
            let frame = engine.compute_flat(&nodes, 336.0, 160.0, &ApproxTextMeasurer);
            chart_rect(&frame.expect("layout")).0
        };
        let (free, narrow, wide) = (chart_x(None), chart_x(Some(80.0)), chart_x(Some(140.0)));
        assert!((narrow - 108.0).abs() < 0.01 && (wide - 168.0).abs() < 0.01);
        assert!((free - 174.0).abs() < 0.01, "free={free}");
    }

    #[test]
    fn a_refresh_button_keeps_the_header_height_and_aligns_its_glyph() {
        let header = |button: bool| {
            let mut children = vec![
                UiNode::Text {
                    content: "電池".to_string(),
                    size: 13.0,
                    weight: 600,
                    color: SemanticColor::Secondary,
                    tabular_nums: false,
                    ellipsis: true,
                }
                .with_flex_share(1.0),
            ];
            if button {
                children.push(
                    UiNode::Button {
                        action_id: "refresh".to_string(),
                        label: String::new(),
                        icon: Some("refresh:quiet".to_string()),
                    }
                    .with_size_hint(24.0),
                );
            }
            let tree = UiNode::VStack {
                gap: 0.0,
                padding: 16.0,
                children: vec![
                    UiNode::HStack {
                        gap: 6.0,
                        padding: 0.0,
                        children,
                    },
                    UiNode::divider(),
                ],
            };
            compute_layout_flat(&tree.to_flat_nodes(), 160.0, 160.0, &ApproxTextMeasurer)
                .expect("layout")
        };
        let (plain, with) = (header(false), header(true));
        let below = |frame: &[DrawPrimitive]| frame.last().map(|p| p.y).unwrap_or_default();
        assert!((below(&plain) - below(&with)).abs() < 0.01);
        let button = &with[1];
        assert!((button.width - 24.0).abs() < 0.01 && (button.height - 24.0).abs() < 0.01);
        // 14 DIP 的圖形置中：右緣正好在內距上
        assert!((button.x + button.width - 5.0 - 144.0).abs() < 0.01);
    }

    /// 可以點的一列：點擊範圍蓋住整列、不影響排版，列裡的其他按鈕仍然點得到。
    #[test]
    fn a_clickable_row_covers_its_content_without_moving_it() {
        let line = |clickable: bool| {
            let line = UiNode::HStack {
                gap: 6.0,
                padding: 0.0,
                children: vec![
                    ring_fixture_text("C:", 13.0),
                    UiNode::Spacer,
                    ring_fixture_text("73%", 13.0),
                ],
            };
            let tree = UiNode::VStack {
                gap: 8.0,
                padding: 16.0,
                children: vec![
                    if clickable {
                        line.clickable("open_drive:C")
                    } else {
                        line
                    },
                    ring_fixture_text("below", 13.0),
                ],
            };
            compute_layout(&tree, 160.0, 160.0).expect("layout")
        };
        let (plain, covered) = (line(false), line(true));
        assert_eq!(covered.len(), plain.len() + 1);
        let at = |frame: &[DrawPrimitive]| -> Vec<(f32, f32)> {
            frame
                .iter()
                .filter(|p| matches!(p.kind, PrimitiveKind::Text { .. }))
                .map(|p| (p.x, p.y))
                .collect()
        };
        assert_eq!(at(&plain), at(&covered));
        // 兩段文字中間的空白也點得到，下一列點不到
        assert_eq!(hit_test_action(&covered, 80.0, 24.0), Some("open_drive:C"));
        let below = covered.last().map(|p| p.y).unwrap_or_default();
        assert_eq!(hit_test_action(&covered, 80.0, below + 4.0), None);
        assert_eq!(
            audit_primitives_with_padding(&covered, 160.0, 160.0, 16.0, &ApproxTextMeasurer),
            audit_primitives_with_padding(&plain, 160.0, 160.0, 16.0, &ApproxTextMeasurer)
        );
    }

    /// 圓環會隨空間放大：可以點之後仍是原來的大小，直接放在卡片裡或與文字並排都一樣。
    #[test]
    fn a_clickable_ring_keeps_its_size() {
        let column = |children: Vec<UiNode>| UiNode::VStack {
            gap: 4.0,
            padding: 0.0,
            children,
        };
        let ring_of = |body: UiNode| {
            let tree = UiNode::VStack {
                gap: 6.0,
                padding: 16.0,
                children: vec![ring_fixture_text("C:", 13.0), body],
            };
            let frame = compute_layout(&tree, 160.0, 160.0).expect("layout");
            let ring = frame
                .iter()
                .find(|p| matches!(p.kind, PrimitiveKind::RingGauge { .. }))
                .expect("ring");
            (ring.x, ring.y, ring.width, ring.height)
        };
        let beside = || UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                column(vec![ring_fixture_ring(8.0, 14.0)]).with_width(80.0),
                column(vec![ring_fixture_text("612 GB", 13.0)]).with_flex_share(1.0),
            ],
        };
        let plain = ring_of(ring_fixture_ring(8.0, 14.0));
        assert!(plain.3 > 64.0, "{plain:?}");
        assert_eq!(ring_of(ring_fixture_ring(8.0, 14.0).clickable("a")), plain);
        assert_eq!(ring_of(beside().clickable("a")), ring_of(beside()));
    }

    #[test]
    fn narrow_rings_are_fixed_squares() {
        let ring = |width: f32| {
            let tree = UiNode::VStack {
                gap: 0.0,
                padding: 10.0,
                children: vec![UiNode::HStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::RingGauge {
                            label: String::new(),
                            ratio: 0.5,
                            value_text: String::new(),
                            color: SemanticColor::Success,
                        }
                        .with_width(width),
                    ],
                }],
            };
            let frame =
                compute_layout_flat(&tree.to_flat_nodes(), 160.0, 72.0, &ApproxTextMeasurer)
                    .expect("layout");
            (frame[0].width, frame[0].height, frame[0].y)
        };
        assert_eq!(ring(52.0), (52.0, 52.0, 10.0));
        // 指定 60 寬就是 60 高，不會撐出所在的列；64 以上維持一般的最小高度
        assert!((ring(60.0).1 - 60.0).abs() < 0.01);
        assert!(ring(80.0).1 >= 63.9);
    }
    /// 指定寬度的小表盤與圓環一樣是正方形，不會高過 1×2、2×1 的內容區。
    #[test]
    fn a_narrow_clock_face_is_a_fixed_square() {
        let tree = UiNode::HStack {
            gap: 0.0,
            padding: 10.0,
            children: vec![
                UiNode::AnalogClock {
                    hour: 10,
                    minute: 9,
                    second: 0,
                    show_seconds: true,
                    minimal_face: true,
                }
                .with_width(52.0),
            ],
        };
        let frame = compute_layout_flat(&tree.to_flat_nodes(), 160.0, 72.0, &ApproxTextMeasurer)
            .expect("layout");
        let dial = &frame[0];
        assert_eq!((dial.width, dial.height, dial.y), (52.0, 52.0, 10.0));
    }
}
