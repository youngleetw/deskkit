//! 尺寸選擇：先選「小、中、大」，同一級有不同形狀時再選形狀（小工具庫的頁首與小工具設定頁共用）。
//!
//! 七種尺寸不並排成七個相近的小圖：多數人只需要按一下「小／中／大」，直條、橫條與寬型收在同一級的
//! 形狀裡。版面是純計算（[`Layout`]），繪製與命中區共用同一份結果。

#![allow(unsafe_code)]

use deskkit_common::WidgetSize;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;

use super::{HitId, HitZone, ManagerUiState, PageCtx, draw_ui_text, solid, stroke_inset_rounded};
use crate::RenderError;
use crate::focus::FocusRect;

/// 「小／中／大」一段的寬度。
const LEVEL_W: f32 = 40.0;
/// 形狀區的寬度：兩種或三種形狀平分，換級時整個選擇不會忽寬忽窄。
const SHAPES_W: f32 = 108.0;
/// 級別與形狀之間的距離。
const GAP: f32 = 8.0;
/// 外形中一格的邊長。
const CELL: f32 = 4.2;
/// 外框圓角。
const RADIUS: f32 = 6.0;

/// 卡片大小的級別。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SizeLevel {
    Small,
    Medium,
    Large,
}

impl SizeLevel {
    /// 由小到大。
    pub const ALL: [Self; 3] = [Self::Small, Self::Medium, Self::Large];

    /// 尺寸屬於哪一級。
    #[must_use]
    pub const fn of(size: WidgetSize) -> Self {
        match size {
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 | WidgetSize::Small2x2 => Self::Small,
            WidgetSize::Medium4x2 | WidgetSize::Tall2x4 => Self::Medium,
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => Self::Large,
        }
    }

    /// 這一級的尺寸；第一個是按下級別時選的。
    #[must_use]
    pub const fn sizes(self) -> &'static [WidgetSize] {
        match self {
            Self::Small => &[
                WidgetSize::Small2x2,
                WidgetSize::Short2x1,
                WidgetSize::Narrow1x2,
            ],
            Self::Medium => &[WidgetSize::Medium4x2, WidgetSize::Tall2x4],
            Self::Large => &[WidgetSize::Large4x4, WidgetSize::XLarge6x4],
        }
    }

    /// 顯示的文字。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Small => "小",
            Self::Medium => "中",
            Self::Large => "大",
        }
    }

    /// 識別鍵。
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }

    /// 按下這一級時改用的尺寸：已經在這一級時不變，否則是這一級支援的第一個。
    #[must_use]
    pub fn pick(self, current: WidgetSize, supported: &[WidgetSize]) -> Option<WidgetSize> {
        if Self::of(current) == self && supported.contains(&current) {
            return Some(current);
        }
        self.shapes(supported).next()
    }

    fn shapes(self, supported: &[WidgetSize]) -> impl Iterator<Item = WidgetSize> {
        self.sizes()
            .iter()
            .copied()
            .filter(|size| supported.contains(size))
    }
}

/// 尺寸選擇的版面。
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// 「小／中／大」；整個套件都不支援的級別不列
    pub levels: Vec<(SizeLevel, FocusRect)>,
    /// 目前這一級的形狀；只有一種時不必選
    pub shapes: Vec<(WidgetSize, FocusRect)>,
}

/// 整個選擇的寬度；換級時不變。
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn width(supported: &[WidgetSize]) -> f32 {
    let levels = SizeLevel::ALL
        .into_iter()
        .filter(|level| level.shapes(supported).next().is_some())
        .count();
    let choice = SizeLevel::ALL
        .into_iter()
        .any(|level| level.shapes(supported).nth(1).is_some());
    LEVEL_W * levels as f32 + if choice { GAP + SHAPES_W } else { 0.0 }
}

/// 在 `area`（左緣與高度）內排列；`selected` 為目前的尺寸。
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn layout(area: FocusRect, supported: &[WidgetSize], selected: WidgetSize) -> Layout {
    let mut left = area.left;
    let mut levels = Vec::new();
    for level in SizeLevel::ALL {
        if level.shapes(supported).next().is_some() {
            levels.push((
                level,
                FocusRect::new(left, area.top, left + LEVEL_W, area.bottom),
            ));
            left += LEVEL_W;
        }
    }
    left += GAP;
    let shapes: Vec<WidgetSize> = SizeLevel::of(selected).shapes(supported).collect();
    let each = SHAPES_W / shapes.len().max(1) as f32;
    let shapes = if shapes.len() < 2 {
        Vec::new()
    } else {
        shapes
            .into_iter()
            .enumerate()
            .map(|(i, size)| {
                let left = left + each * i as f32;
                (
                    size,
                    FocusRect::new(left, area.top, left + each, area.bottom),
                )
            })
            .collect()
    };
    Layout { levels, shapes }
}

/// 畫出尺寸選擇並登記命中區。`level_hit`、`shape_hit` 為按下時的識別。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn paint(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    layout: &Layout,
    selected: WidgetSize,
    level_hit: impl Fn(SizeLevel) -> HitId,
    shape_hit: impl Fn(WidgetSize) -> HitId,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        paint_track(page, layout.levels.iter().map(|(_, r)| *r))?;
        for (level, seg) in &layout.levels {
            let hit = level_hit(*level);
            let on = *level == SizeLevel::of(selected);
            let color = paint_segment(page, *seg, on, ui.hovered.as_ref() == Some(&hit))?;
            let weight = if on { 600 } else { 400 };
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                level.label(),
                12.5,
                weight,
                d2d(*seg),
                color,
                1,
            )?;
            ui.hits.push(HitZone {
                id: hit,
                rect: d2d(*seg),
            });
        }
        paint_track(page, layout.shapes.iter().map(|(_, r)| *r))?;
        for (size, seg) in &layout.shapes {
            let hit = shape_hit(*size);
            let on = *size == selected;
            let color = paint_segment(page, *seg, on, ui.hovered.as_ref() == Some(&hit))?;
            let (cols, rows) = size.grid_span();
            #[allow(clippy::cast_precision_loss)]
            let (w, h) = (cols as f32 * CELL, rows as f32 * CELL);
            let (cx, cy) = (
                f32::midpoint(seg.left, seg.right),
                f32::midpoint(seg.top, seg.bottom),
            );
            let shape = D2D1_ROUNDED_RECT {
                rect: d2d(FocusRect::new(
                    cx - w * 0.5,
                    cy - h * 0.5,
                    cx + w * 0.5,
                    cy + h * 0.5,
                )),
                radiusX: 1.8,
                radiusY: 1.8,
            };
            page.ctx
                .FillRoundedRectangle(&raw const shape, &solid(page.ctx, color)?);
            ui.hits.push(HitZone {
                id: hit,
                rect: d2d(*seg),
            });
        }
    }
    Ok(())
}

/// 一組分段的底。
unsafe fn paint_track(
    page: &PageCtx<'_>,
    segments: impl Iterator<Item = FocusRect>,
) -> Result<(), RenderError> {
    let Some(track) =
        segments.reduce(|a, b| FocusRect::new(a.left, a.top, b.right, b.bottom.max(a.bottom)))
    else {
        return Ok(());
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if page.colors.high_contrast {
            return stroke_inset_rounded(
                page.ctx,
                d2d(track),
                RADIUS,
                page.colors.text_primary,
                1.0,
            );
        }
        let rr = rounded(track, RADIUS);
        page.ctx
            .FillRoundedRectangle(&raw const rr, &solid(page.ctx, page.colors.seg_track)?);
    }
    Ok(())
}

/// 選中時浮起的底塊，高對比時為實心強調色。回傳內容的顏色。
unsafe fn paint_segment(
    page: &PageCtx<'_>,
    seg: FocusRect,
    selected: bool,
    hovered: bool,
) -> Result<deskkit_common::ColorRgba, RenderError> {
    let colors = page.colors;
    if selected {
        let fill = if colors.high_contrast {
            colors.accent
        } else {
            colors.seg_thumb
        };
        let rr = rounded(seg.inflate(-2.0), RADIUS - 1.5);
        // SAFETY: 呼叫端確保位於有效繪製階段。
        unsafe {
            page.ctx
                .FillRoundedRectangle(&raw const rr, &solid(page.ctx, fill)?);
        }
    }
    Ok(match (selected, colors.high_contrast) {
        (true, true) => colors.selected_text,
        (false, false) if !hovered => colors.text_secondary,
        _ => colors.text_primary,
    })
}

const fn d2d(r: FocusRect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

const fn rounded(r: FocusRect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: d2d(r),
        radiusX: radius,
        radiusY: radius,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_size_belongs_to_exactly_one_level() {
        for size in WidgetSize::ALL {
            let holders = SizeLevel::ALL
                .into_iter()
                .filter(|level| level.sizes().contains(&size));
            assert_eq!(holders.collect::<Vec<_>>(), [SizeLevel::of(size)]);
        }
    }

    #[test]
    fn a_level_picks_its_usual_shape_and_keeps_the_one_already_chosen() {
        let all = WidgetSize::ALL;
        let pick = |level: SizeLevel, now| level.pick(now, &all);
        assert_eq!(
            pick(SizeLevel::Small, WidgetSize::Large4x4),
            Some(WidgetSize::Small2x2)
        );
        assert_eq!(
            pick(SizeLevel::Medium, WidgetSize::Tall2x4),
            Some(WidgetSize::Tall2x4)
        );
        // 只支援部分尺寸的小工具：選這一級裡有的
        let some = [WidgetSize::Narrow1x2, WidgetSize::Medium4x2];
        assert_eq!(
            SizeLevel::Small.pick(WidgetSize::Medium4x2, &some),
            Some(WidgetSize::Narrow1x2)
        );
        assert_eq!(SizeLevel::Large.pick(WidgetSize::Medium4x2, &some), None);
    }

    #[test]
    fn the_picker_keeps_its_width_and_offers_only_supported_sizes() {
        let all = WidgetSize::ALL;
        let area = FocusRect::new(10.0, 0.0, 400.0, 28.0);
        for size in all {
            let place = layout(area, &all, size);
            assert_eq!(place.levels.len(), 3);
            assert!(place.shapes.iter().any(|(s, _)| *s == size));
            let right = place.shapes.last().map(|(_, r)| r.right);
            assert!((right.unwrap_or(0.0) - area.left - width(&all)).abs() < 0.01);
        }
        // 每一級只有一種：不必選形狀，也不留空位
        let few = [WidgetSize::Small2x2, WidgetSize::Medium4x2];
        let place = layout(area, &few, WidgetSize::Small2x2);
        assert_eq!((place.levels.len(), place.shapes.len()), (2, 0));
        assert!((width(&few) - 80.0).abs() < 0.01);
    }
}
