//! 鍵盤焦點環（macOS 樣式：強調色外框、圓角跟隨控制項）。
//!
//! 只在鍵盤操作後顯示（滑鼠點擊後隱藏），視窗不在前景時也不顯示。高對比時使用系統的醒目提示色
//! （`COLOR_HIGHLIGHT`，在已選取的強調色底上改用 `COLOR_HIGHLIGHTTEXT`），線寬 ≥ 2 DIP。

#![allow(unsafe_code)]

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ROUNDED_RECT, ID2D1DeviceContext,
};

use super::a11y::{A11yItem, Region, RingShape, Role, region_viewport};
use super::{ManagerColors, ManagerUiState, scale_alpha, solid};
use crate::RenderError;
use crate::focus::FocusRect;
use deskkit_common::ColorRgba;

/// 控制項外圍焦點環的線寬（DIP）。
pub const OUTSET_RING_WIDTH: f32 = 3.0;
/// 畫在控制項內側的焦點環線寬（DIP；側邊欄列、分段選項等相鄰項目緊貼的控制項）。
pub const INSET_RING_WIDTH: f32 = 2.0;
/// 外圍焦點環與控制項之間的間隙（DIP）。
pub const RING_GAP: f32 = 1.0;
/// 焦點環（與搜尋欄的聚焦外框）的不透明度；`accent_ui` 以這個不透明度疊在卡片上的實際顏色
/// 守門至少 3:1（`FP-23`）。
pub const RING_ALPHA: f32 = 0.9;

const fn d2d(r: FocusRect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// 焦點環顏色：一般為強調色；畫在已選取（強調色底）的項目內側時改用選取文字色，才看得出來。
fn ring_color(colors: &ManagerColors, item: &A11yItem) -> ColorRgba {
    let on_accent_fill = item.selected == Some(true)
        && matches!(item.ring, RingShape::Inset { .. })
        && (item.role == Role::TabItem || colors.high_contrast);
    if on_accent_fill {
        colors.selected_text
    } else if colors.high_contrast {
        colors.accent
    } else {
        scale_alpha(colors.accent_ui, RING_ALPHA)
    }
}

/// 焦點環的外框（中心線）矩形、圓角與線寬。
fn ring_geometry(item: &A11yItem, high_contrast: bool) -> (FocusRect, f32, f32) {
    match item.ring {
        RingShape::Outset { radius } => {
            let d = RING_GAP + OUTSET_RING_WIDTH * 0.5;
            (item.rect.inflate(d), radius + d, OUTSET_RING_WIDTH)
        }
        RingShape::CompactOutset { radius } => {
            let w = 2.0;
            let d = RING_GAP + w * 0.5;
            (item.rect.inflate(d), radius + d, w)
        }
        RingShape::Inset { radius } if high_contrast && item.role == Role::Radio => {
            // 高對比分段控制：焦點環外擴於選取框之外，避免與選取色塊重疊
            let d = 2.0 + OUTSET_RING_WIDTH * 0.5;
            (item.rect.inflate(d), radius + d, OUTSET_RING_WIDTH)
        }
        RingShape::Inset { radius } => {
            let d = 0.5 + INSET_RING_WIDTH * 0.5;
            (
                item.rect.inflate(-d),
                (radius - d).max(1.0),
                INSET_RING_WIDTH,
            )
        }
        RingShape::StepperHalf { stepper } => {
            let d = RING_GAP + OUTSET_RING_WIDTH * 0.5;
            (stepper.inflate(d), 5.0 + d, OUTSET_RING_WIDTH)
        }
    }
}

/// 在目前聚焦的控制項上畫焦點環（沒有焦點、未顯示或焦點項目已捲出可視範圍時不畫）。
///
/// # Safety
/// 呼叫端必須位於 `ctx` 有效的 `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn paint_focus_ring(
    ctx: &ID2D1DeviceContext,
    colors: &ManagerColors,
    ui: &ManagerUiState,
) -> Result<(), RenderError> {
    if !ui.focus.visible || !ui.window_active {
        return Ok(());
    }
    let Some(key) = ui.focus.current.as_deref() else {
        return Ok(());
    };
    let Some(item) = ui.a11y_items.iter().find(|i| i.key == key) else {
        return Ok(());
    };
    if item.region == Region::Menu {
        // 選單的焦點以反白表示
        return Ok(());
    }
    let gallery_top = ui.list_clip_top.max(super::gallery_paint::GALLERY_LIST_TOP);
    let mut viewport = region_viewport(
        item.region,
        gallery_top,
        ui.window_width_dip,
        ui.window_height_dip,
    );
    if let Some(bar) = ui.title_bar_rect.filter(|_| item.region == Region::Content) {
        // 捲到標題列底下的部分不畫
        viewport.top = bar.bottom;
    }
    if item.rect.intersect(&viewport).is_none() {
        return Ok(());
    }
    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 區間；裁切成對推入與彈出。
    unsafe {
        ctx.PushAxisAlignedClip(&d2d(viewport), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let result = draw_ring(ctx, colors, item);
        ctx.PopAxisAlignedClip();
        result
    }
}

/// 畫出焦點環（裁切由呼叫端設定）。
unsafe fn draw_ring(
    ctx: &ID2D1DeviceContext,
    colors: &ManagerColors,
    item: &A11yItem,
) -> Result<(), RenderError> {
    let (rect, radius, width) = ring_geometry(item, colors.high_contrast);
    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        if let RingShape::StepperHalf { .. } = item.ring {
            // 標示聚焦的一半（增加或減少）
            let tint = solid(
                ctx,
                scale_alpha(
                    colors.accent,
                    if colors.high_contrast { 0.55 } else { 0.35 },
                ),
            )?;
            ctx.FillRectangle(&d2d(item.rect), &tint);
        }
        let rr = D2D1_ROUNDED_RECT {
            rect: d2d(rect),
            radiusX: radius,
            radiusY: radius,
        };
        if colors.high_contrast && item.role == Role::Radio {
            // 內外雙圈高對比：先以視窗底色畫加寬隔離框，再以 Highlight/文字色畫內圈，與選取塊零混淆
            let halo = solid(ctx, colors.window_bg)?;
            ctx.DrawRoundedRectangle(&raw const rr, &halo, width + 2.0, None);
            let outer = solid(ctx, colors.text_primary)?;
            ctx.DrawRoundedRectangle(&raw const rr, &outer, width, None);
        } else {
            let brush = solid(ctx, ring_color(colors, item))?;
            ctx.DrawRoundedRectangle(&raw const rr, &brush, width, None);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(ring: RingShape, rect: FocusRect) -> A11yItem {
        A11yItem {
            key: "k".to_string(),
            hit: None,
            role: Role::Button,
            name: "n".to_string(),
            help: String::new(),
            rect,
            bounds: rect,
            enabled: true,
            focusable: true,
            toggled: None,
            selected: None,
            expanded: None,
            value: None,
            range: None,
            container: None,
            focus_group: None,
            region: Region::Content,
            ring,
            live: false,
        }
    }

    #[test]
    fn outset_ring_leaves_a_gap_and_stays_within_four_dip() {
        let r = FocusRect::new(100.0, 100.0, 180.0, 124.0);
        let (ring, radius, width) =
            ring_geometry(&item(RingShape::Outset { radius: 6.0 }, r), false);
        // 外緣 = 控制項 + 間隙 + 線寬；按鈕之間至少相隔 8 DIP，兩個焦點環不會相碰
        let outer = ring.inflate(width * 0.5);
        assert!((r.left - outer.left - (RING_GAP + OUTSET_RING_WIDTH)).abs() < 0.01);
        assert!(r.left - outer.left <= 4.0);
        let inner = ring.inflate(-width * 0.5);
        assert!((r.left - inner.left - RING_GAP).abs() < 0.01);
        assert!(radius > 6.0);
        assert!(width >= 2.0);
    }

    #[test]
    fn inset_ring_stays_inside_the_row() {
        let r = FocusRect::new(10.0, 44.0, 214.0, 70.0);
        let (ring, radius, width) =
            ring_geometry(&item(RingShape::Inset { radius: 6.0 }, r), false);
        let outer = ring.inflate(width * 0.5);
        assert!(outer.left >= r.left && outer.top >= r.top);
        assert!(outer.right <= r.right && outer.bottom <= r.bottom);
        assert!(radius >= 1.0);
        assert!(width >= 2.0);
    }

    #[test]
    fn compact_outset_ring_for_adjacent_swatches_never_overlaps() {
        use crate::manager_center::tone_model::{SWATCH_DIAMETER, SWATCH_PITCH};
        let r = SWATCH_DIAMETER * 0.5;
        let left_swatch = FocusRect::new(100.0 - r, 50.0 - r, 100.0 + r, 50.0 + r);
        let right_swatch = FocusRect::new(
            100.0 + SWATCH_PITCH - r,
            50.0 - r,
            100.0 + SWATCH_PITCH + r,
            50.0 + r,
        );
        let (ring_l, _, w_l) = ring_geometry(
            &item(RingShape::CompactOutset { radius: r }, left_swatch),
            false,
        );
        let (ring_r, _, w_r) = ring_geometry(
            &item(RingShape::CompactOutset { radius: r }, right_swatch),
            false,
        );
        let outer_l = ring_l.inflate(w_l * 0.5);
        let outer_r = ring_r.inflate(w_r * 0.5);
        assert!(outer_l.right < outer_r.left);
    }
}
