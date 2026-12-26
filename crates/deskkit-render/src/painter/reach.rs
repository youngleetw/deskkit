//! 一個原語真正畫到哪裡：圖形與文字分開算，文字以 DirectWrite 量到的筆畫為準，不用排版給的整個框。
//!
//! 透明卡片上只有文字帶陰影，要多重畫的那一圈因此只加在文字周圍；只有比例改變的長條與圓環沒有陰影要重畫。
//! 量不到或不確定時一律用整個框（[`repaint::extent`]）。

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::DirectWrite::{DWRITE_LINE_METRICS, IDWriteTextLayout};

use super::motion::{has_text, union};
use super::repaint::{self, extent};
use super::{
    BAR_TOP, GAUGE_LABEL_BAND, PaintResourceCache, TextJob, bar_height, card_heavier, filled_width,
    heavier_for, lay_text, quiet_type, text_job,
};
use crate::RenderPacket;
use crate::device::SharedGpuDevice;
use crate::glass::Heavier;
use crate::icons::split_inline_icon;
use crate::layout::{DrawPrimitive, PrimitiveKind};
use crate::theme::ThemePalette;

/// 最多記得幾段文字的筆畫範圍。
const MOST_INKS: usize = 512;
/// 標題列（標籤與數值）的高度（DIP）。
const BAR_LABEL_ROW: f32 = 16.0;
/// 進度條標題列的字級與每個字最寬幾個字級（粗估，寧可大）。
const BAR_FONT: f32 = 11.5;
const WIDEST_ASCII: f32 = 1.0;
const WIDEST_OTHER: f32 = 1.25;

/// 圖形與文字各自的範圍（DIP）；沒有的為 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Reach {
    pub art: Option<D2D_RECT_F>,
    /// 透明卡片上帶陰影
    pub text: Option<D2D_RECT_F>,
}

/// 決定一段文字筆畫的全部條件（位置除外）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct InkKey {
    content: String,
    family: String,
    /// 字級、框的寬與高
    size: [u32; 3],
    weight: u16,
    tabular_nums: bool,
    ellipsis: bool,
    align: u8,
    heavier: Heavier,
}

/// 量過的筆畫範圍，以及量測時順便排好、接著就要畫的文字。
#[derive(Default)]
pub(super) struct InkCache {
    /// 相對於文字框左上角
    inks: RefCell<HashMap<InkKey, D2D_RECT_F>>,
    ready: RefCell<Vec<(InkKey, IDWriteTextLayout, D2D_RECT_F)>>,
}

impl InkCache {
    /// 換了字型：全部重量。
    pub(super) fn clear(&self) {
        self.inks.borrow_mut().clear();
        self.ready.borrow_mut().clear();
    }

    /// 這一格畫完了：沒有用到的排版不留著。
    pub(super) fn end_frame(&self) {
        self.ready.borrow_mut().clear();
    }

    /// 取走量測時排好的同一段文字。
    pub(super) fn take(
        &self,
        resources: &PaintResourceCache,
        job: &TextJob<'_>,
    ) -> Option<(IDWriteTextLayout, D2D_RECT_F)> {
        let mut ready = self.ready.borrow_mut();
        if ready.is_empty() {
            return None;
        }
        let key = key(resources, job);
        let at = ready.iter().position(|(k, ..)| *k == key)?;
        let (_, layout, rect) = ready.swap_remove(at);
        // 縮小自訂字型時框會往下移；同一段文字、同樣的框移得一樣多
        let top = job.rect.top + rect.top;
        Some((layout, D2D_RECT_F { top, ..job.rect }))
    }
}

fn key(resources: &PaintResourceCache, job: &TextJob<'_>) -> InkKey {
    let r = &job.rect;
    InkKey {
        content: job.content.to_string(),
        family: resources.active_font_family.borrow().clone(),
        size: [job.size, r.right - r.left, r.bottom - r.top].map(f32::to_bits),
        weight: job.weight,
        tabular_nums: job.tabular_nums,
        ellipsis: job.ellipsis,
        align: job.align,
        heavier: resources.heavier.get(),
    }
}

/// 量一張卡片上的內容。
pub(super) struct Ruler<'a> {
    pub gpu: &'a SharedGpuDevice,
    pub resources: &'a PaintResourceCache,
    pub packet: &'a RenderPacket<'a>,
}

impl Ruler<'_> {
    /// 與繪製時相同的配色（`layered` 為透明卡片上的文字層）下，這個原語畫到的範圍。
    pub(super) fn reach(&self, p: &DrawPrimitive, palette: &ThemePalette, layered: bool) -> Reach {
        let whole = extent(p);
        match &p.kind {
            PrimitiveKind::Text { .. } => match self.ink(p, palette, layered) {
                Some(ink) => Reach {
                    art: None,
                    text: Some(ink),
                },
                None => Reach {
                    art: Some(whole),
                    text: Some(whole),
                },
            },
            PrimitiveKind::ProgressBar { .. } => {
                let labelled = has_text(p);
                Reach {
                    art: Some(if labelled {
                        D2D_RECT_F {
                            top: p.y + BAR_TOP,
                            ..whole
                        }
                    } else {
                        whole
                    }),
                    text: labelled.then_some(D2D_RECT_F {
                        bottom: p.y + BAR_LABEL_ROW,
                        ..whole
                    }),
                }
            }
            _ => Reach {
                art: Some(whole),
                text: has_text(p).then_some(whole),
            },
        }
    }

    /// 文字的筆畫（含行內圖示）；特殊的版面與被省略的文字量不準，為 `None`。
    fn ink(&self, p: &DrawPrimitive, palette: &ThemePalette, layered: bool) -> Option<D2D_RECT_F> {
        let PrimitiveKind::Text {
            content,
            size,
            weight,
            tabular_nums,
            ellipsis,
            ..
        } = &p.kind
        else {
            return None;
        };
        if ["[today]", "[dot]", "[bar]", "[col]"]
            .iter()
            .any(|own| content.starts_with(own))
        {
            return None;
        }
        let (weight, tabular_nums) = quiet_type(palette, content, *weight, *tabular_nums);
        let (icon, job) = text_job(p, content, *size, weight, tabular_nums, *ellipsis);
        {
            let mut active = self.resources.active_font_family.borrow_mut();
            active.clear();
            active.push_str(self.packet.font_family.as_deref().unwrap_or_default());
        }
        self.resources.heavier.set(if layered {
            heavier_for(palette, self.packet)
        } else {
            card_heavier(self.packet)
        });
        let ink = if job.content.is_empty() {
            Some(None)
        } else {
            self.measure(&job).map(Some)
        };
        self.resources.heavier.set(0);
        let icon = icon.map(|(_, rect)| rect);
        let nothing = D2D_RECT_F {
            left: p.x,
            top: p.y,
            right: p.x,
            bottom: p.y,
        };
        Some(
            icon.into_iter()
                .chain(ink?)
                .reduce(union)
                .unwrap_or(nothing),
        )
    }

    fn measure(&self, job: &TextJob<'_>) -> Option<D2D_RECT_F> {
        let cache = &self.resources.inks_seen;
        let key = key(self.resources, job);
        let (x, y) = (job.rect.left, job.rect.top);
        let found = cache.inks.borrow().get(&key).copied();
        let ink = if let Some(ink) = found {
            ink
        } else {
            let (layout, rect) = lay_text(self.gpu, self.resources, job).ok()?;
            let ink = strokes(&layout, rect, x, y)?;
            let mut inks = cache.inks.borrow_mut();
            if inks.len() >= MOST_INKS {
                inks.clear();
            }
            inks.insert(key.clone(), ink);
            let shifted = D2D_RECT_F {
                top: rect.top - y,
                ..rect
            };
            cache.ready.borrow_mut().push((key, layout, shifted));
            ink
        };
        Some(D2D_RECT_F {
            left: ink.left + x,
            top: ink.top + y,
            right: ink.right + x,
            bottom: ink.bottom + y,
        })
    }
}

/// 排好的文字筆畫的範圍，相對於 `(x, y)`；超出框的部分繪製時會裁掉。
fn strokes(layout: &IDWriteTextLayout, rect: D2D_RECT_F, x: f32, y: f32) -> Option<D2D_RECT_F> {
    let (mut lines, mut count) = ([DWRITE_LINE_METRICS::default(); 1], 0_u32);
    // SAFETY: `layout` 為有效的文字版面；輸出都是區域變數。
    let over = unsafe {
        // 換行（版面放不進一行時失敗）與省略過的文字用整個框
        layout
            .GetLineMetrics(Some(&mut lines), &raw mut count)
            .ok()?;
        layout.GetOverhangMetrics().ok()?
    };
    let whole = D2D_RECT_F {
        left: rect.left - x,
        top: rect.top - y,
        right: rect.right - x,
        bottom: rect.bottom - y,
    };
    if count != 1 || lines[0].isTrimmed.as_bool() {
        return Some(whole);
    }
    let ink = D2D_RECT_F {
        left: (whole.left - over.left).clamp(whole.left, whole.right),
        top: (whole.top - over.top).clamp(whole.top, whole.bottom),
        right: (whole.right + over.right).clamp(whole.left, whole.right),
        bottom: (whole.bottom + over.bottom).clamp(whole.top, whole.bottom),
    };
    let known = [ink.left, ink.top, ink.right, ink.bottom]
        .iter()
        .all(|v| v.is_finite());
    known.then(|| D2D_RECT_F {
        right: ink.right.max(ink.left),
        bottom: ink.bottom.max(ink.top),
        ..ink
    })
}

/// 同一個位置、同一種配色下，兩個原語之間可能不同的範圍；不能只看一部分時為 `None`。
pub(super) fn between(old: &DrawPrimitive, new: &DrawPrimitive) -> Option<Reach> {
    let place = |p: &DrawPrimitive| [p.x, p.y, p.width, p.height].map(f32::to_bits);
    if place(old) != place(new) {
        return None;
    }
    let whole = extent(new);
    match (&old.kind, &new.kind) {
        (
            PrimitiveKind::ProgressBar {
                label: label_a,
                ratio: from,
                value_text: value_a,
                color: color_a,
            },
            PrimitiveKind::ProgressBar {
                label: label_b,
                ratio: to,
                value_text: value_b,
                color: color_b,
            },
        ) if label_a == label_b
            && color_a == color_b
            && (value_a == value_b || !value_a.is_empty() && !value_b.is_empty()) =>
        {
            Some(Reach {
                art: (from.to_bits() != to.to_bits()).then(|| bar_slice(new, [*from, *to], whole)),
                text: (value_a != value_b).then(|| {
                    let right = new.x + new.width;
                    // 靠右的數值；標籤可能因此被省略時整列都算
                    let value = value_width(value_a).max(value_width(value_b));
                    let left = right - value;
                    let label = new.x + value_width(label_b);
                    D2D_RECT_F {
                        left: if label <= left { left } else { whole.left },
                        bottom: new.y + BAR_LABEL_ROW,
                        ..whole
                    }
                }),
            })
        }
        (
            PrimitiveKind::RingGauge { .. } | PrimitiveKind::ArcGauge { .. },
            PrimitiveKind::RingGauge { .. } | PrimitiveKind::ArcGauge { .. },
        ) => gauges(old, new, whole),
        (
            PrimitiveKind::AnalogClock {
                show_seconds: seconds_a,
                minimal_face: face_a,
                ..
            },
            PrimitiveKind::AnalogClock {
                show_seconds: seconds_b,
                minimal_face: face_b,
                ..
            },
        ) if seconds_a == seconds_b && face_a == face_b => Some(Reach {
            // 鐘面的數字不變，只有指針在動
            art: Some(whole),
            text: None,
        }),
        _ => None,
    }
}

/// 只有比例或中央數值不同的圓環。
fn gauges(old: &DrawPrimitive, new: &DrawPrimitive, whole: D2D_RECT_F) -> Option<Reach> {
    let mut same = old.kind.clone();
    let (ratio, value) = match (&mut same, &new.kind) {
        (
            PrimitiveKind::RingGauge {
                ratio: from,
                value_text: a,
                ..
            },
            PrimitiveKind::RingGauge {
                ratio: to,
                value_text: b,
                ..
            },
        )
        | (
            PrimitiveKind::ArcGauge {
                ratio: from,
                value_text: a,
                ..
            },
            PrimitiveKind::ArcGauge {
                ratio: to,
                value_text: b,
                ..
            },
        ) => {
            let changed = (from.to_bits() != to.to_bits(), a != b);
            *from = *to;
            a.clone_from(b);
            changed
        }
        _ => return None,
    };
    let (PrimitiveKind::RingGauge { label, .. } | PrimitiveKind::ArcGauge { label, .. }) =
        &new.kind
    else {
        return None;
    };
    if same != new.kind {
        return None;
    }
    let band = if label.is_empty() {
        0.0
    } else {
        GAUGE_LABEL_BAND
    };
    // 數值在圓環之內；標籤在下方，不會變
    let (cx, half) = (
        new.x + new.width * 0.5,
        new.width.min(new.height - band).max(28.0) * 0.5 + 2.0,
    );
    Some(Reach {
        art: ratio.then_some(whole),
        text: value.then_some(D2D_RECT_F {
            left: cx - half,
            right: cx + half,
            bottom: whole.bottom - if band > 0.0 { 20.0 } else { 0.0 },
            ..whole
        }),
    })
}

/// 長條末端移動經過的那一段。
fn bar_slice(p: &DrawPrimitive, ratios: [f32; 2], whole: D2D_RECT_F) -> D2D_RECT_F {
    let height = bar_height(!has_text(p));
    let [a, b] = ratios.map(|ratio| filled_width(ratio, p.width, height));
    D2D_RECT_F {
        left: (p.x + a.min(b) - height).max(whole.left),
        right: (p.x + a.max(b)).min(whole.right),
        top: if has_text(p) {
            p.y + BAR_TOP
        } else {
            whole.top
        },
        ..whole
    }
}

/// 進度條標題列上一段文字（含行內圖示）最多多寬。
fn value_width(text: &str) -> f32 {
    let (icon, text) = split_inline_icon(text);
    let em: f32 = text
        .chars()
        .map(|c| {
            if c.is_ascii() {
                WIDEST_ASCII
            } else {
                WIDEST_OTHER
            }
        })
        .sum();
    // 圖示、間隔與取整
    let icon = if icon.is_some() { 18.0 } else { 0.0 };
    em.mul_add(BAR_FONT, icon) + 10.0
}

/// 兩部分各自往外加，再合起來。
pub(super) fn grown(reach: Reach, art: f32, text: f32) -> Option<D2D_RECT_F> {
    let parts = [
        reach.art.map(|r| repaint::grow(r, art)),
        reach.text.map(|r| repaint::grow(r, text)),
    ];
    parts.into_iter().flatten().reduce(union)
}
