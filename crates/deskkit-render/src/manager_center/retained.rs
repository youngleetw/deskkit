//! 保留上一格的畫面，只重畫改變的部分。
//!
//! 整個視窗重畫一次約 15 ms（軟體繪圖），捲動小工具庫或滑過卡片時每格都做，會把處理器佔滿。這裡把畫面
//! 留在一張離屏位圖上：
//! - 捲動：清單整片平移，只補畫新露出來的一條、捲軸，以及正在淡入或傾斜的卡片；
//! - 滑過、每秒更新：只重畫那幾張卡片。
//!
//! 局部重畫以裁切執行同一個 [`paint_manager_window`]，看得到的像素與整個重畫相同。捲動途中位置對齊到整數
//! 像素（平移才不必重新取樣）；停下來時一律整個重畫，靜止畫面不受影響。

#![allow(unsafe_code)]

use std::cell::Cell;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_POINT_2U, D2D_RECT_F, D2D_RECT_U, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_OPTIONS, D2D1_BITMAP_OPTIONS_NONE,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use super::card_tilt::{ShelfCardId, shelf_card_place};
use super::{
    HitId, MANAGER_TAB_GALLERY, ManagerUiState, SIDEBAR_WIDTH_DIP, ThumbKey, active_undo_hit,
    paint_manager_window, pressed_overlay_rect,
};
use crate::RenderError;
use crate::device::{SharedGpuDevice, classify_dx_error};

/// 視窗底緣的內側細線（含反鋸齒）佔用的高度（DIP）：不隨清單平移。
const EDGE_DIP: f32 = 2.0;

/// 這一次要重畫哪裡。
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Damage {
    /// 整個視窗
    All,
    /// 只有這些範圍（DIP，以上一格的位置表示）；捲動位置改變時另外平移清單
    Areas(Vec<D2D_RECT_F>),
}

impl Damage {
    /// `wanted` 時加上 `other`。
    pub(super) fn and(self, other: Self, wanted: bool) -> Self {
        match (self, other) {
            (this, _) if !wanted => this,
            (Self::Areas(mut a), Self::Areas(b)) => {
                a.extend(b);
                Self::Areas(a)
            }
            _ => Self::All,
        }
    }
}

thread_local! {
    /// 局部重畫的範圍；`None` 表示整個視窗都要畫
    static AREA: Cell<Option<D2D_RECT_F>> = const { Cell::new(None) };
}

/// `rect` 完全在這次重畫的範圍之外：可以不畫。
pub(super) fn culled(rect: &D2D_RECT_F) -> bool {
    AREA.get().is_some_and(|area| {
        rect.right + 1.0 < area.left
            || rect.left - 1.0 > area.right
            || rect.bottom + 1.0 < area.top
            || rect.top - 1.0 > area.bottom
    })
}

/// 展示架上看得見的一張卡片（最近一次繪製）。
#[derive(Debug, Clone)]
pub(super) struct CardFrame {
    pub key: ThumbKey,
    pub id: Option<ShelfCardId>,
    /// 名稱、按鈕與縮圖（含傾斜時會超出去的部分）都在裡面
    pub reach: D2D_RECT_F,
    /// 卡片的 `ui.widgets` 索引
    pub widget: usize,
}

impl CardFrame {
    pub(super) fn new(
        key: ThumbKey,
        id: Option<ShelfCardId>,
        widget: usize,
        frame: D2D_RECT_F,
        picture: D2D_RECT_F,
    ) -> Self {
        let tilt = shelf_card_place(picture, key.size).reach();
        Self {
            id,
            widget,
            reach: D2D_RECT_F {
                left: frame.left.min(tilt.left) - 1.0,
                top: frame.top.min(tilt.top) - 1.0,
                right: frame.right.max(tilt.right) + 1.0,
                bottom: frame.bottom.max(tilt.bottom) + 1.0,
            },
            key,
        }
    }
}

/// 展示架上看得見的一列（最近一次繪製）。
#[derive(Debug, Clone)]
pub(super) struct RowFrame {
    /// 套件的 `ui.widgets` 索引
    pub widget: usize,
    pub mode: Option<String>,
    pub reach: D2D_RECT_F,
}

/// 局部重畫需要知道的、最近一次繪製的內容。
#[derive(Debug, Default)]
pub(super) struct FrameNotes {
    /// 展示架上看得見的卡片
    pub cards: Vec<CardFrame>,
    /// 展示架上看得見的列
    pub rows: Vec<RowFrame>,
    /// 可以捲動的內容範圍（DIP）：小工具庫頁首以下的清單，或其他頁面固定標題列以下的部分
    pub list: Option<D2D_RECT_F>,
    /// 內容從固定標題列底下捲過：標題列在離開頂端時才出現，停在頂端附近時整段重畫
    pub title_bar: bool,
    /// 這一格與上一格都只有清單捲動、縮圖淡入與卡片傾斜在動
    pub list_only: bool,
    /// 上一次推進動畫時沒有其他東西在動
    pub calm: bool,
}

impl ManagerUiState {
    /// 內容可以整片平移：沒有任何東西疊在它上面，也沒有進出場動畫。
    fn list_scrolls_alone(&self) -> bool {
        // 其他頁面的頁首有操作訊息（捲動後改成浮動膠囊），輸入框是另外的子視窗
        (self.active_tab == MANAGER_TAB_GALLERY
            || (self.status_banner.is_none() && self.inline_edit.is_none()))
            && self.entrance.current >= 1.0
            && self.content_alpha.current >= 0.999
            && self.content_slide_y.current == 0.0
            && self.menu.is_none()
            && self.info_popover.is_none()
            && self.consent.is_none()
            && self.scenes.sheet.is_none()
            && !self.accounts.sheet_open()
            && active_undo_hit(self).is_none()
            && pressed_overlay_rect(self).is_none()
            && !(self.focus.visible && self.window_active)
            && super::instances::row_tip(self).is_none()
            && super::gallery_paint::size_tip(self).is_none()
    }

    /// 正在淡入或傾斜的卡片。
    fn moving_cards(&self) -> Vec<ThumbKey> {
        self.frame
            .cards
            .iter()
            .filter(|card| {
                self.thumb_progress.is_fading(&card.key)
                    || card
                        .id
                        .as_ref()
                        .is_some_and(|id| self.shelf_tilt.deck.paint_layer(id) > 0)
            })
            .map(|card| card.key.clone())
            .collect()
    }

    /// 這些縮圖換了內容要重畫的範圍。
    pub(super) fn thumb_damage<'k>(&self, keys: impl Iterator<Item = &'k ThumbKey>) -> Damage {
        let keys: Vec<&ThumbKey> = keys.collect();
        let changed = self.frame.cards.iter().filter(|c| keys.contains(&&c.key));
        Damage::Areas(changed.map(|c| c.reach).collect())
    }

    /// 滑鼠從 `old` 移到目前的項目要重畫的範圍：兩者都是展示架的卡片（或空白處）時只有那兩張。
    pub(super) fn hover_damage(&self, old: Option<&HitId>) -> Damage {
        let mut areas = Vec::new();
        for hit in [old, self.hovered.as_ref()].into_iter().flatten() {
            match hit {
                HitId::ShelfFold(w, mode) => {
                    let rows = self.frame.rows.iter();
                    areas.extend(
                        rows.filter(|r| r.widget == *w && r.mode == *mode)
                            .map(|r| r.reach),
                    );
                }
                HitId::ShelfInstall(w) => {
                    let rows = self.frame.rows.iter();
                    areas.extend(rows.filter(|r| r.widget == *w).map(|r| r.reach));
                }
                HitId::ShelfCard(w, look, _) | HitId::ShelfAdd(w, look, _) => {
                    let cards = self.frame.cards.iter();
                    areas.extend(
                        cards
                            .filter(|c| c.widget == *w && c.key.shown == *look)
                            .map(|c| c.reach),
                    );
                    // 只有一種樣子的列：「加入」就在列上
                    let rows = self.frame.rows.iter();
                    areas.extend(
                        rows.filter(|r| r.widget == *w && r.mode == look.mode)
                            .map(|r| r.reach),
                    );
                }
                _ => return Damage::All,
            }
        }
        Damage::Areas(areas)
    }
}

/// 保留的畫面。
#[derive(Default)]
pub(super) struct RetainedFrame {
    canvas: Option<Canvas>,
}

struct Canvas {
    ctx: ID2D1DeviceContext,
    bitmap: ID2D1Bitmap1,
    /// 平移時的暫存（同一張位圖不能重疊複製到自己）
    scratch: Option<ID2D1Bitmap1>,
    size: (u32, u32),
    scale: f32,
    /// 畫面完整可用（上一次繪製成功）
    whole: bool,
    /// 畫面上的捲動位置（DIP）
    scroll: f32,
    /// 上次整個重畫之後平移過
    shifted: bool,
    /// 畫這一格時清單可以平移
    alone: bool,
    /// 這一格有哪些卡片在動：停下來的那一格也要重畫
    moving: Vec<ThumbKey>,
}

fn create_bitmap(
    ctx: &ID2D1DeviceContext,
    (width, height): (u32, u32),
    options: D2D1_BITMAP_OPTIONS,
) -> Result<ID2D1Bitmap1, RenderError> {
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        ..Default::default()
    };
    // SAFETY: `ctx` 有效；屬性結構在呼叫期間有效，未提供初始像素。
    unsafe { ctx.CreateBitmap(D2D_SIZE_U { width, height }, None, 0, &raw const props) }
        .map_err(|e| classify_dx_error("CreateBitmap(manager canvas)", &e))
}

/// 往外對齊到像素、夾在視窗之內；沒有面積時為 `None`。
#[allow(clippy::cast_possible_truncation)]
fn to_px(rect: &D2D_RECT_F, scale: f32, size: (u32, u32)) -> Option<RECT> {
    let (w, h) = (i32::try_from(size.0).ok()?, i32::try_from(size.1).ok()?);
    let out = RECT {
        left: ((rect.left * scale).floor() as i32).clamp(0, w),
        top: ((rect.top * scale).floor() as i32).clamp(0, h),
        right: ((rect.right * scale).ceil() as i32).clamp(0, w),
        bottom: ((rect.bottom * scale).ceil() as i32).clamp(0, h),
    };
    (out.right > out.left && out.bottom > out.top).then_some(out)
}

fn join(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// 加入一塊範圍；與既有的重疊時合併（同一處不畫兩次）。
fn add_area(areas: &mut Vec<RECT>, mut area: RECT) {
    while let Some(i) = areas.iter().position(|a| {
        a.left < area.right && area.left < a.right && a.top < area.bottom && area.top < a.bottom
    }) {
        area = join(area, areas.swap_remove(i));
    }
    areas.push(area);
}

/// 清單平移的計畫（像素）。
#[derive(Debug, Clone, PartialEq)]
struct Shift {
    from: RECT,
    to: (i32, i32),
    /// 平移後要補畫的範圍
    exposed: Vec<RECT>,
}

/// 清單由 `old` 捲到 `new`（DIP）：`None` 表示不能平移（不是整數像素、一次捲過整頁）。
#[allow(clippy::cast_possible_truncation)]
fn plan_shift(
    list: &D2D_RECT_F,
    (old, new): (f32, f32),
    scale: f32,
    size: (u32, u32),
    title_bar: bool,
) -> Option<Shift> {
    let (w, h) = (i32::try_from(size.0).ok()?, i32::try_from(size.1).ok()?);
    let moved = (new - old) * scale;
    let dy = moved.round();
    if (moved - dy).abs() > 0.01 {
        return None;
    }
    let dy = dy as i32;
    let left = (list.left * scale).ceil() as i32;
    let right = (list.right * scale).floor() as i32;
    let top = (list.top * scale).ceil() as i32;
    let bottom = ((list.bottom - EDGE_DIP) * scale).floor() as i32;
    if right <= left || dy.abs() >= bottom - top {
        return None;
    }
    let full = |top: i32, bottom: i32| RECT {
        left,
        top,
        right,
        bottom,
    };
    let mut exposed = vec![RECT {
        // 捲軸與右緣細線
        left: right,
        top: (top - 1).max(0),
        right: w,
        bottom: h,
    }];
    let (from, to) = if dy >= 0 {
        exposed.push(full(bottom - dy, h));
        (full(top + dy, bottom), (left, top))
    } else {
        exposed.push(full(top, top - dy));
        exposed.push(full(bottom, h));
        (full(top, bottom + dy), (left, top - dy))
    };
    // 清單上緣不在像素邊界上：那一列混合了頁首與清單
    #[allow(clippy::cast_precision_loss)]
    let ragged = (list.top * scale - top as f32).abs() > 0.001;
    // 頁首下緣的分隔線在離開頂端時才出現
    let under_bar = title_bar && (old <= 0.5 || new <= 0.5);
    if ragged || under_bar || (old > 0.5) != (new > 0.5) {
        exposed.push(RECT {
            left: (SIDEBAR_WIDTH_DIP * scale).floor() as i32,
            top: if under_bar {
                0
            } else {
                (((list.top - 1.0) * scale).floor() as i32 - 1).max(0)
            },
            right: w,
            bottom: top,
        });
    }
    Some(Shift { from, to, exposed })
}

/// 捲動途中畫在整數像素上；停下來時維持原本的位置。
fn shown_scroll(current: f32, target: f32, scale: f32) -> f32 {
    if (current - target).abs() < f32::EPSILON {
        current
    } else {
        (current * scale).round() / scale
    }
}

impl RetainedFrame {
    /// 保留的畫面（像素與視窗一對一）。
    pub(super) fn bitmap(&self) -> Option<&ID2D1Bitmap1> {
        self.canvas.as_ref().map(|c| &c.bitmap)
    }

    /// 畫面是平移出來的：停下來時要整個重畫一次。
    pub(super) fn is_shifted(&self) -> bool {
        self.canvas.as_ref().is_none_or(|c| c.shifted)
    }

    /// 送到視窗失敗：下一次整個重畫。
    pub(super) fn forget(&mut self) {
        self.canvas = None;
    }

    /// 重畫 `damage`，回傳畫面改變的範圍（像素）；沒有改變時為 `None`。
    ///
    /// # Errors
    /// 位圖無法建立、繪製失敗或遺失裝置時回傳 [`RenderError`]，下一次整個重畫。
    pub(super) fn paint(
        &mut self,
        gpu: &SharedGpuDevice,
        ui: &mut ManagerUiState,
        damage: &Damage,
        size: (u32, u32),
        scale: f32,
        material: bool,
    ) -> Result<Option<RECT>, RenderError> {
        let reusable = self
            .canvas
            .take()
            .filter(|c| c.size == size && (c.scale - scale).abs() < f32::EPSILON);
        let mut canvas = match reusable {
            Some(canvas) => canvas,
            None => Canvas::new(gpu, size, scale)?,
        };
        let exact = ui.content_scroll.current;
        ui.content_scroll.current = shown_scroll(exact, ui.content_scroll.target, scale);
        let painted = canvas.repaint(gpu, ui, damage, material);
        ui.content_scroll.current = exact;
        let changed = painted?;
        self.canvas = Some(canvas);
        Ok(changed)
    }
}

impl Canvas {
    fn new(gpu: &SharedGpuDevice, size: (u32, u32), scale: f32) -> Result<Self, RenderError> {
        // SAFETY: 於共用裝置建立裝置內容，目標位圖屬於同一個裝置。
        unsafe {
            let ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| classify_dx_error("CreateDeviceContext(manager canvas)", &e))?;
            let bitmap = create_bitmap(&ctx, size, D2D1_BITMAP_OPTIONS_TARGET)?;
            ctx.SetTarget(&bitmap);
            ctx.SetDpi(scale * 96.0, scale * 96.0);
            Ok(Self {
                ctx,
                bitmap,
                scratch: None,
                size,
                scale,
                whole: false,
                scroll: 0.0,
                shifted: false,
                alone: false,
                moving: Vec::new(),
            })
        }
    }

    fn repaint(
        &mut self,
        gpu: &SharedGpuDevice,
        ui: &mut ManagerUiState,
        damage: &Damage,
        material: bool,
    ) -> Result<Option<RECT>, RenderError> {
        let scroll = ui.content_scroll.current;
        let alone = ui.list_scrolls_alone();
        let areas = match damage {
            Damage::Areas(areas) if self.whole => self.plan(ui, areas, scroll, alone)?,
            _ => None,
        };
        let window = RECT {
            left: 0,
            top: 0,
            right: i32::try_from(self.size.0).unwrap_or(i32::MAX),
            bottom: i32::try_from(self.size.1).unwrap_or(i32::MAX),
        };
        let changed = if let Some((areas, shifted)) = areas {
            for area in &areas {
                self.paint_area(gpu, ui, material, Some(area))?;
            }
            areas.into_iter().chain(shifted).reduce(join)
        } else {
            self.paint_area(gpu, ui, material, None)?;
            self.shifted = false;
            Some(window)
        };
        self.whole = true;
        self.scroll = scroll;
        self.alone = alone;
        self.moving = ui.moving_cards();
        Ok(changed)
    }

    /// 局部重畫的範圍與平移過的範圍（像素）；`None` 表示要整個重畫。清單在這裡就先平移。
    #[allow(clippy::type_complexity)]
    fn plan(
        &mut self,
        ui: &ManagerUiState,
        damage: &[D2D_RECT_F],
        scroll: f32,
        alone: bool,
    ) -> Result<Option<(Vec<RECT>, Option<RECT>)>, RenderError> {
        let mut areas = Vec::new();
        let mut shifted = None;
        let moved = scroll - self.scroll;
        if moved != 0.0 {
            let shift = ui
                .frame
                .list
                .filter(|_| alone && self.alone)
                .and_then(|list| {
                    let bar = ui.frame.title_bar;
                    plan_shift(&list, (self.scroll, scroll), self.scale, self.size, bar)
                });
            let Some(shift) = shift else {
                return Ok(None);
            };
            self.shift(&shift)?;
            self.shifted = true;
            shifted = Some(RECT {
                left: shift.to.0,
                top: shift.to.1,
                right: shift.to.0 + shift.from.right - shift.from.left,
                bottom: shift.to.1 + shift.from.bottom - shift.from.top,
            });
            for area in shift.exposed {
                add_area(&mut areas, area);
            }
        }
        let moving = ui.moving_cards();
        let cards = ui
            .frame
            .cards
            .iter()
            .filter(|c| moving.contains(&c.key) || self.moving.contains(&c.key))
            .map(|c| &c.reach);
        for rect in damage.iter().chain(cards) {
            let now = D2D_RECT_F {
                top: rect.top - moved,
                bottom: rect.bottom - moved,
                ..*rect
            };
            if let Some(area) = to_px(&now, self.scale, self.size) {
                add_area(&mut areas, area);
            }
        }
        Ok(Some((areas, shifted)))
    }

    fn shift(&mut self, shift: &Shift) -> Result<(), RenderError> {
        let edge = |v: i32| u32::try_from(v).unwrap_or(0);
        let from = D2D_RECT_U {
            left: edge(shift.from.left),
            top: edge(shift.from.top),
            right: edge(shift.from.right),
            bottom: edge(shift.from.bottom),
        };
        let kept = D2D_RECT_U {
            left: 0,
            top: 0,
            right: from.right - from.left,
            bottom: from.bottom - from.top,
        };
        let scratch = match self.scratch.take() {
            Some(scratch) => scratch,
            None => create_bitmap(&self.ctx, self.size, D2D1_BITMAP_OPTIONS_NONE)?,
        };
        let to = D2D_POINT_2U {
            x: edge(shift.to.0),
            y: edge(shift.to.1),
        };
        // SAFETY: 兩張位圖同大、屬於同一個裝置，範圍都在位圖之內；此時不在 `BeginDraw` 區間。
        unsafe {
            scratch
                .CopyFromBitmap(None, &self.bitmap, Some(&raw const from))
                .and_then(|()| {
                    self.bitmap
                        .CopyFromBitmap(Some(&raw const to), &scratch, Some(&raw const kept))
                })
                .map_err(|e| classify_dx_error("CopyFromBitmap(manager scroll)", &e))?;
        }
        self.scratch = Some(scratch);
        Ok(())
    }

    /// 畫 `area`（像素；`None` 為整個視窗）。
    fn paint_area(
        &self,
        gpu: &SharedGpuDevice,
        ui: &mut ManagerUiState,
        material: bool,
        area: Option<&RECT>,
    ) -> Result<(), RenderError> {
        #[allow(clippy::cast_precision_loss)]
        let clip = area.map(|a| D2D_RECT_F {
            left: a.left as f32 / self.scale,
            top: a.top as f32 / self.scale,
            right: a.right as f32 / self.scale,
            bottom: a.bottom as f32 / self.scale,
        });
        // SAFETY: `BeginDraw`/`EndDraw` 與裁切成對；`clip` 在呼叫期間有效。
        unsafe {
            self.ctx.BeginDraw();
            if let Some(clip) = &clip {
                self.ctx
                    .PushAxisAlignedClip(clip, D2D1_ANTIALIAS_MODE_ALIASED);
            }
            AREA.set(clip);
            let painted = paint_manager_window(&self.ctx, gpu, ui, material);
            AREA.set(None);
            if clip.is_some() {
                self.ctx.PopAxisAlignedClip();
            }
            let ended = self.ctx.EndDraw(None, None);
            painted?;
            ended.map_err(|e| classify_dx_error("EndDraw(manager canvas)", &e))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::bench::{ManagerBench, ManagerBenchAct};
    use super::super::gallery_runtime::tests::shelf_input;
    use super::super::{ManagerHostEvent, ManagerThumbnail};
    use super::*;

    const LIST: D2D_RECT_F = D2D_RECT_F {
        left: 240.0,
        top: 80.0,
        right: 800.0,
        bottom: 600.0,
    };
    const SIZE: (u32, u32) = (820, 600);

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn scrolling_down_moves_the_list_up_and_exposes_the_bottom() {
        let shift = plan_shift(&LIST, (32.0, 42.0), 1.0, SIZE, false).expect("shift");
        assert_eq!(shift.from, rect(240, 90, 800, 598));
        assert_eq!(shift.to, (240, 80));
        assert!(
            shift.exposed.contains(&rect(240, 588, 800, 600)),
            "露出的一條與底緣細線"
        );
        assert!(shift.exposed.contains(&rect(800, 79, 820, 600)), "捲軸");
        assert_eq!(shift.exposed.len(), 2);
    }

    #[test]
    fn scrolling_up_exposes_the_top_and_restores_the_bottom_edge() {
        let shift = plan_shift(&LIST, (42.0, 32.0), 1.0, SIZE, false).expect("shift");
        assert_eq!(shift.from, rect(240, 80, 800, 588));
        assert_eq!(shift.to, (240, 90));
        assert!(shift.exposed.contains(&rect(240, 80, 800, 90)));
        assert!(shift.exposed.contains(&rect(240, 598, 800, 600)));
    }

    #[test]
    fn leaving_the_top_redraws_the_header_line() {
        let shift = plan_shift(&LIST, (0.0, 4.0), 1.0, SIZE, false).expect("shift");
        assert!(shift.exposed.iter().any(|r| r.top < 79 && r.bottom == 80));
    }

    #[test]
    fn a_shift_needs_whole_pixels_and_an_overlap() {
        assert_eq!(plan_shift(&LIST, (0.0, 4.4), 1.0, SIZE, false), None);
        assert_eq!(plan_shift(&LIST, (0.0, 600.0), 1.0, SIZE, false), None);
        assert!(plan_shift(&LIST, (0.0, 4.8), 1.25, (1025, 750), false).is_some());
    }

    #[test]
    fn the_list_moves_by_whole_pixels_and_rests_where_it_should() {
        assert!((shown_scroll(10.3, 32.0, 1.0) - 10.0).abs() < f32::EPSILON);
        assert!((shown_scroll(10.3, 32.0, 1.25) - 10.4).abs() < 0.000_1);
        assert!((shown_scroll(10.3, 10.3, 1.0) - 10.3).abs() < f32::EPSILON);
    }

    #[test]
    fn overlapping_areas_are_painted_once() {
        let mut areas = Vec::new();
        for area in [
            rect(0, 0, 10, 10),
            rect(20, 0, 30, 10),
            rect(5, 5, 25, 8),
            rect(40, 0, 50, 10),
        ] {
            add_area(&mut areas, area);
        }
        assert_eq!(areas, [rect(0, 0, 30, 10), rect(40, 0, 50, 10)]);
    }

    #[test]
    fn a_full_repaint_absorbs_everything_else() {
        let part = || Damage::Areas(vec![LIST]);
        assert_eq!(part().and(Damage::All, true), Damage::All);
        assert_eq!(part().and(Damage::All, false), part());
        assert_eq!(part().and(part(), true), Damage::Areas(vec![LIST, LIST]));
    }

    /// 有 16 種內容、全部展開的小工具庫；縮圖是固定的漸層。
    fn with_shelf(test: impl FnOnce(&mut ManagerBench<'_, '_>)) {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let mut input = shelf_input();
        let first = input.widgets.first().cloned().expect("widget");
        input.widgets = (0..8)
            .map(|i| {
                let mut entry = first.clone();
                entry.manifest.widget.id = format!("com.example.monitor{i}");
                entry.instance_key.clone_from(&entry.manifest.widget.id);
                entry
            })
            .collect();
        let mut on_event = |event: ManagerHostEvent<'_>| {
            if let ManagerHostEvent::RenderThumbnail(request) = event {
                let (w, h) = (380_u32, 220_u32);
                let shade = |x: u32, y: u32| u8::try_from((x * 7 + y * 3) % 256).unwrap_or(0);
                request.result = Some(Ok(ManagerThumbnail {
                    image: None,
                    width_px: w,
                    height_px: h,
                    bgra_pixels: (0..h)
                        .flat_map(|y| (0..w).flat_map(move |x| [shade(x, y), 90, 40, 255]))
                        .collect(),
                    outset_dip: request.outset_dip,
                    revision: 0,
                    sample: false,
                }));
            }
            false
        };
        let mut bench = ManagerBench::open(&gpu, &input, MANAGER_TAB_GALLERY, 1.0, &mut on_event)
            .expect("bench");
        bench.toggle_all();
        test(&mut bench);
    }

    #[test]
    fn the_title_bar_is_repainted_only_near_the_top() {
        let bar_part = |from, to| {
            let shift = plan_shift(&LIST, (from, to), 1.0, SIZE, true).expect("shift");
            shift.exposed.iter().any(|r| r.top == 0 && r.left < 300)
        };
        assert!(bar_part(0.0, 8.0) && bar_part(8.0, 0.0));
        assert!(!bar_part(8.0, 16.0));
    }

    /// 不操作，直到附近的都備好。
    fn prepare_all(bench: &mut ManagerBench<'_, '_>) -> bool {
        (0..60).any(|_| {
            let _ = bench.run(ManagerBenchAct::Idle, Duration::from_millis(100));
            bench.settled()
        })
    }

    #[test]
    fn partial_repaints_show_what_a_full_repaint_would() {
        with_shelf(|bench| {
            // 淡入的不透明度依時間改變，兩次繪製本來就不同：等全部備好、淡入結束再比
            assert!(prepare_all(bench));
            let _ = bench.run(ManagerBenchAct::Idle, Duration::from_millis(400));
            // 停著時剛收到捲動、還沒輪到下一格：電腦忙碌時會停在這裡
            bench.input(ManagerBenchAct::Scroll);
            let drift = bench.drift().expect("pixels");
            assert!(drift.worst <= 4, "剛收到捲動：{drift:?}");
            for act in [
                ManagerBenchAct::Scroll,
                ManagerBenchAct::Hover,
                ManagerBenchAct::Idle,
            ] {
                for _ in 0..8 {
                    let _ = bench.run(act, Duration::from_millis(60));
                    let drift = bench.drift().expect("pixels");
                    // 縮圖的縮小濾鏡在不同裁切下可能有個位數的捨入差
                    assert!(drift.worst <= 4, "{act:?}：{drift:?}");
                }
            }
        });
    }

    #[test]
    fn a_quiet_library_prepares_what_is_near_and_leaves_the_rest() {
        with_shelf(|bench| {
            assert!(prepare_all(bench), "只備好 {} 張", bench.thumbnails());
            // 看得見與下方半個視窗高：展開的一列約 250 DIP，只有幾張
            let near = bench.thumbnails();
            assert!((1..16).contains(&near), "{near}");
            // 沒有動作一陣子後，自己備好再遠一點的
            let more = (0..60).any(|_| {
                let _ = bench.run(ManagerBenchAct::Idle, Duration::from_millis(100));
                bench.thumbnails() > near
            });
            assert!(more, "較遠的沒有備好：{near}");
            // 更遠的不做，捲到那裡時才做
            let _ = bench.run(ManagerBenchAct::Idle, Duration::from_millis(1500));
            let quiet = bench.thumbnails();
            assert!(quiet < 16, "{quiet}");
            for _ in 0..20 {
                let _ = bench.run(ManagerBenchAct::Scroll, Duration::from_millis(100));
            }
            assert!(bench.thumbnails() > quiet);
        });
    }
}
