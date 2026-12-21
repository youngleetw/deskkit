//! 管理中心「外觀與螢幕」的「通知」群組（`FP-34`）：允許小工具傳送通知的全域開關，
//! 以及每個宣告通知權限的小工具各自的開關。切換立即經 [`super::ManagerHostEvent::SetNotifications`]
//! 交給宿主套用並寫入 `notifications.json`。
//!
//! 群組頂端依 Windows 的狀態顯示提示（徽章＋標題＋說明，與復原提示同一套樣式）：
//! - Windows 關閉了 DeskKit 的通知：附「開啟 Windows 通知設定」按鈕。DeskKit 不（也不能）改寫那個設定，
//!   只帶使用者過去；這時各小工具的開關淡化且不可操作（反正不會送出）。
//! - Windows 通知無法使用、改用系統匣通知：只說明，不必處理。
//! - `notifications.json` 讀不懂、全域開關因此先關閉：說明一次（使用者切換全域開關後消失），
//!   不讓通知「無聲無息」地停掉。
//!
//! 全域開關關閉時，各小工具的開關同樣淡化且不可操作。每個小工具列的說明取自清單的
//! `[permissions] notifications_usage`（沒有填時用通用說明）。

#![allow(unsafe_code)] // Direct2D 繪圖邊界

use deskkit_common::ui_copy;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ELLIPSE, D2D1_LAYER_OPTIONS1_NONE,
    D2D1_LAYER_PARAMETERS1,
};
use windows_numerics::{Matrix3x2, Vector2};

use super::{
    ButtonKind, CARD_PAD, CONTROL_H, CollapsibleGroup, ColorRgba, GROUP_GAP, HitId, HitZone,
    ManagerColors, ManagerUiState, PageCtx, ROW_H, ROW_H_CAPTION, SpringVal, TOGGLE_H, TOGGLE_W,
    draw_mac_toggle, draw_squircle_badge, draw_ui_text, draw_widget_badge, recovery_badge_color,
    solid,
};
use crate::RenderError;

/// 小工具圖示 (DIP)。
const ICON: f32 = 24.0;
/// 全域開關關閉時各小工具列的不透明度。
const DIMMED_OPACITY: f32 = 0.4;
/// 提示徽章 (DIP)。
const BADGE: f32 = 28.0;

/// Windows 對 DeskKit 通知的狀態（決定群組頂端的提示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ManagerNotifySystem {
    /// 可以送出（或尚未得知）：不顯示提示
    #[default]
    Allowed,
    /// Windows 關閉了 DeskKit 的通知：小工具的提醒都不會出現
    Blocked,
    /// Windows 通知無法使用，改用系統匣通知：提醒照常出現
    TrayFallback,
}

/// 「通知」群組中的一個小工具（宣告了通知權限的套件；同一小工具的多個實例共用一個開關）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerNotifyRow {
    /// 小工具（套件）ID
    pub widget_id: String,
    /// 小工具名稱
    pub name: String,
    /// 這個小工具什麼時候會提醒（清單的 `notifications_usage`；空字串時用通用說明）
    pub caption: String,
    /// 是否允許這個小工具傳送通知
    pub enabled: bool,
}

impl ManagerNotifyRow {
    /// 列上顯示的說明。
    #[must_use]
    pub fn caption_text(&self) -> &str {
        if self.caption.is_empty() {
            ui_copy::MANAGER_NOTIFY_WIDGET_CAPTION
        } else {
            &self.caption
        }
    }
}

/// 「通知」群組的內容（由宿主提供）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerNotifyView {
    /// 「允許小工具傳送通知」
    pub global_enabled: bool,
    /// Windows 對 DeskKit 通知的狀態
    pub system: ManagerNotifySystem,
    /// 宣告通知權限的小工具（依名稱排序）
    pub rows: Vec<ManagerNotifyRow>,
    /// 設定檔讀不懂、全域開關被保守地關閉（使用者切換全域開關前顯示提示）
    pub reset_notice: bool,
}

/// 群組頂端的一則提示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Banner {
    /// Windows 關閉了通知（附按鈕）
    Blocked,
    /// 改用系統匣通知
    Fallback,
    /// 設定檔讀不懂，通知已先關閉
    Reset,
}

impl Default for ManagerNotifyView {
    fn default() -> Self {
        Self {
            global_enabled: true,
            system: ManagerNotifySystem::Allowed,
            rows: Vec::new(),
            reset_notice: false,
        }
    }
}

impl ManagerNotifyView {
    /// 各小工具的開關是否淡化且不可操作（全域關閉，或 Windows 關閉了通知）。
    #[must_use]
    pub fn rows_dimmed(&self) -> bool {
        !self.global_enabled || self.system == ManagerNotifySystem::Blocked
    }

    /// 群組頂端要顯示的提示（依序）。
    fn banners(&self) -> Vec<Banner> {
        let system = match self.system {
            ManagerNotifySystem::Allowed => None,
            ManagerNotifySystem::Blocked => Some(Banner::Blocked),
            ManagerNotifySystem::TrayFallback => Some(Banner::Fallback),
        };
        let reset = (self.reset_notice && !self.global_enabled).then_some(Banner::Reset);
        system.into_iter().chain(reset).collect()
    }
}

/// 開關彈簧的鍵。
fn spring_key(row: Option<usize>) -> String {
    row.map_or_else(|| "notify:global".to_string(), |i| format!("notify:{i}"))
}

/// 開關目前的彈簧位置（尚未建立時直接回傳目標值）。
fn toggle_anim(ui: &ManagerUiState, row: Option<usize>, on: bool) -> f32 {
    ui.springs
        .get(&spring_key(row))
        .map_or(if on { 1.0 } else { 0.0 }, |s| s.current)
}

/// 讓開關彈簧對準目前的狀態（每次狀態改變後呼叫）。
pub(super) fn sync_springs(ui: &mut ManagerUiState) {
    let mut targets = vec![(spring_key(None), ui.notify.global_enabled)];
    targets.extend(
        ui.notify
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| (spring_key(Some(i)), r.enabled)),
    );
    for (key, on) in targets {
        let target = if on { 1.0 } else { 0.0 };
        ui.springs
            .entry(key)
            .or_insert_with(|| SpringVal::new(target))
            .set(target);
    }
}

/// 點擊開關：先在面板上切換，回傳要交給宿主的 `(小工具 ID；None = 全域, 新狀態)`。
pub(super) fn apply_local(ui: &mut ManagerUiState, hit: &HitId) -> Option<(Option<String>, bool)> {
    let change = match hit {
        HitId::NotifyGlobal => {
            ui.notify.global_enabled = !ui.notify.global_enabled;
            ui.notify.reset_notice = false;
            (None, ui.notify.global_enabled)
        }
        HitId::NotifyWidget(i) => {
            let row = ui.notify.rows.get_mut(*i)?;
            row.enabled = !row.enabled;
            (Some(row.widget_id.clone()), row.enabled)
        }
        _ => return None,
    };
    sync_springs(ui);
    Some(change)
}

/// 「通知」群組；回傳群組底端（含間距）的 Y 座標。
pub(super) unsafe fn paint_notify_group(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let mut y = page.collapsible_header(
            ui_copy::MANAGER_NOTIFY_TITLE,
            CollapsibleGroup::Notify,
            y,
            ui,
        )?;
        if ui.collapsed.collapsed(CollapsibleGroup::Notify) {
            return Ok(y + GROUP_GAP);
        }
        for banner in ui.notify.banners() {
            y = paint_banner(page, ui, banner, y)? + 12.0;
        }
        let rows_h = if ui.notify.rows.is_empty() {
            ROW_H
        } else {
            ROW_H_CAPTION * f32_from(ui.notify.rows.len())
        };
        page.card(y, ROW_H_CAPTION + rows_h)?;
        let h = page.toggle_row(
            y,
            ui_copy::MANAGER_NOTIFY_GLOBAL,
            ui_copy::MANAGER_NOTIFY_GLOBAL_CAPTION,
            page.colors.text_secondary,
            toggle_anim(ui, None, ui.notify.global_enabled),
        )?;
        ui.hits.push(HitZone {
            id: HitId::NotifyGlobal,
            rect: D2D_RECT_F {
                left: page.x0,
                top: y,
                right: page.x1,
                bottom: y + h,
            },
        });
        y += h;
        page.divider(y)?;
        if ui.notify.rows.is_empty() {
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                ui_copy::MANAGER_NOTIFY_EMPTY,
                13.0,
                400,
                D2D_RECT_F {
                    left: page.x0 + CARD_PAD,
                    top: y,
                    right: page.x1 - CARD_PAD,
                    bottom: y + ROW_H,
                },
                page.colors.text_secondary,
                0,
            )?;
            return Ok(y + ROW_H + GROUP_GAP);
        }
        y = paint_widget_rows(page, ui, y)?;
        Ok(y + GROUP_GAP)
    }
}

#[allow(clippy::cast_precision_loss)]
const fn f32_from(n: usize) -> f32 {
    n as f32
}

/// 提示徽章的底色：需要注意的（關閉）用系統橘（與復原提示相同），改用系統匣用中性灰。
fn banner_badge_color(colors: &ManagerColors, blocked: bool) -> ColorRgba {
    if blocked || colors.high_contrast {
        recovery_badge_color(colors)
    } else {
        ColorRgba::new(0.557, 0.557, 0.576, 1.0)
    }
}

/// 提示：徽章（`!` 或 `i`）、標題與說明；Windows 關閉通知時右側附「開啟 Windows 通知設定」。
unsafe fn paint_banner(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    banner: Banner,
    y: f32,
) -> Result<f32, RenderError> {
    let blocked = banner == Banner::Blocked;
    // M06②：橫幅圖示改向量繪製（`paint_banner_glyph`），不再以文字 "!" / "i" 充當圖示。
    let (info, title, caption) = match banner {
        Banner::Blocked => (
            false,
            ui_copy::MANAGER_NOTIFY_BLOCKED,
            ui_copy::MANAGER_NOTIFY_BLOCKED_CAPTION,
        ),
        Banner::Fallback => (
            true,
            ui_copy::MANAGER_NOTIFY_FALLBACK,
            ui_copy::MANAGER_NOTIFY_FALLBACK_CAPTION,
        ),
        Banner::Reset => (
            false,
            ui_copy::MANAGER_NOTIFY_RESET,
            ui_copy::MANAGER_NOTIFY_RESET_CAPTION,
        ),
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.card(y, ROW_H_CAPTION)?;
        let badge_top = y + (ROW_H_CAPTION - BADGE) * 0.5;
        let badge = D2D_RECT_F {
            left: page.x0 + CARD_PAD,
            top: badge_top,
            right: page.x0 + CARD_PAD + BADGE,
            bottom: badge_top + BADGE,
        };
        draw_squircle_badge(
            page.ctx,
            badge,
            7.0,
            banner_badge_color(page.colors, banner != Banner::Fallback),
            page.colors,
        )?;
        // M06②：徽章內縮 6/5 DIP 的向量圖示範圍（線寬語彙見 `paint_banner_glyph`）。
        let icon_rect = D2D_RECT_F {
            left: badge.left + 6.0,
            top: badge.top + 5.0,
            right: badge.right - 6.0,
            bottom: badge.bottom - 5.0,
        };
        paint_banner_glyph(page, icon_rect, info)?;
        let mut text_right = page.x1 - CARD_PAD;
        if blocked {
            let btn = page.button_right(
                page.x1 - CARD_PAD,
                y + (ROW_H_CAPTION - CONTROL_H) * 0.5,
                CONTROL_H,
                ui_copy::MANAGER_NOTIFY_OPEN_SETTINGS,
                ButtonKind::Normal,
                ui.hovered == Some(HitId::OpenNotifySettings),
            )?;
            ui.hits.push(HitZone {
                id: HitId::OpenNotifySettings,
                rect: btn,
            });
            text_right = btn.left - 12.0;
        }
        page.row_label_from(
            badge.right + 12.0,
            (y, ROW_H_CAPTION, text_right),
            title,
            caption,
            page.colors.text_secondary,
        )?;
        Ok(y + ROW_H_CAPTION)
    }
}

/// 提示橫幅的向量圖示（M06②，Quiet Glass §11.1-4 線性圖示語彙）：
/// - `info = true`：`i`（上方圓點＋下方豎線）；
/// - `info = false`：`!`（上方豎線＋下方圓點）。
///
/// 以 D2D 幾何（`FillEllipse`＋`DrawLine`）繪製，線寬與筆觸沿用 [`crate::icons`]
/// 的統一語彙（`icon_stroke_width`、圓角筆觸），取代舊的文字 glyph。
///
/// # Errors
/// 建立筆刷失敗時回傳 [`RenderError`]。
///
/// # Safety
/// 呼叫端必須位於有效的 Direct2D `BeginDraw` / `EndDraw` 區間內。
unsafe fn paint_banner_glyph(
    page: &PageCtx<'_>,
    rect: D2D_RECT_F,
    info: bool,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let cx = f32::midpoint(rect.left, rect.right);
        let glyph_h = rect.bottom - rect.top;
        let sw = crate::icons::icon_stroke_width(glyph_h);
        let brush = solid(page.ctx, page.colors.badge_glyph())?;
        // 實心圓點半徑＝筆畫寬度的 0.75 倍（SF Symbols 語彙：點徑略大於線寬）
        let dot_r = sw * 0.75;
        if info {
            let dot_cy = rect.top + dot_r + sw * 0.5;
            let dot = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: dot_cy },
                radiusX: dot_r,
                radiusY: dot_r,
            };
            page.ctx.FillEllipse(&raw const dot, &brush);
            page.ctx.DrawLine(
                Vector2 {
                    X: cx,
                    Y: dot_cy + dot_r + sw * 0.75,
                },
                Vector2 {
                    X: cx,
                    Y: rect.bottom - sw * 0.5,
                },
                &brush,
                sw,
                page.stroke,
            );
        } else {
            page.ctx.DrawLine(
                Vector2 {
                    X: cx,
                    Y: rect.top + sw * 0.5,
                },
                Vector2 {
                    X: cx,
                    Y: rect.bottom - dot_r * 2.0 - sw * 0.75,
                },
                &brush,
                sw,
                page.stroke,
            );
            let dot_cy = rect.bottom - dot_r - sw * 0.5;
            let dot = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: dot_cy },
                radiusX: dot_r,
                radiusY: dot_r,
            };
            page.ctx.FillEllipse(&raw const dot, &brush);
        }
        Ok(())
    }
}

/// 各小工具的開關列（全域關閉或 Windows 關閉通知時淡化且不加入點擊範圍）；回傳最後一列底端的 Y 座標。
unsafe fn paint_widget_rows(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    top: f32,
) -> Result<f32, RenderError> {
    let dimmed = ui.notify.rows_dimmed();
    let bottom = top + ROW_H_CAPTION * f32_from(ui.notify.rows.len());
    // 高對比不用半透明：改以系統的停用色繪製
    let disabled = page.colors.disabled_controls();
    let hc_dimmed = dimmed && page.colors.high_contrast;
    let rows_page = PageCtx {
        colors: if hc_dimmed { &disabled } else { page.colors },
        ..*page
    };
    let layered = dimmed && !page.colors.high_contrast;
    // SAFETY: 呼叫端確保位於有效繪製階段；`PushLayer` 與下方的 `PopLayer` 成對。
    unsafe {
        if layered {
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F {
                    left: page.x0,
                    top,
                    right: page.x1,
                    bottom,
                },
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: DIMMED_OPACITY,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            page.ctx.PushLayer(&raw const params, None);
            let mut owned = params;
            std::mem::ManuallyDrop::drop(&mut owned.geometricMask);
            std::mem::ManuallyDrop::drop(&mut owned.opacityBrush);
        }
        let result = paint_rows_inner(&rows_page, ui, top, dimmed);
        if layered {
            page.ctx.PopLayer();
        }
        result?;
    }
    Ok(bottom)
}

unsafe fn paint_rows_inner(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    mut y: f32,
    dimmed: bool,
) -> Result<(), RenderError> {
    let rows = ui.notify.rows.clone();
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            // SAFETY: 呼叫端確保位於有效繪製階段。
            unsafe { page.divider(y)? };
        }
        let icon_left = page.x0 + CARD_PAD;
        let icon_top = y + (ROW_H_CAPTION - ICON) * 0.5;
        let manifest = ui
            .widgets
            .iter()
            .find(|e| e.manifest.widget.id == row.widget_id)
            .map(|e| e.manifest.clone());
        let toggle_x = page.x1 - CARD_PAD - TOGGLE_W;
        // SAFETY: 呼叫端確保位於有效繪製階段。
        unsafe {
            if let Some(m) = manifest.as_ref() {
                draw_widget_badge(
                    page.ctx,
                    page.gpu,
                    page.stroke,
                    m,
                    D2D_RECT_F {
                        left: icon_left,
                        top: icon_top,
                        right: icon_left + ICON,
                        bottom: icon_top + ICON,
                    },
                    page.colors,
                    false,
                )?;
            }
            page.row_label_from(
                icon_left + ICON + 10.0,
                (y, ROW_H_CAPTION, toggle_x - 12.0),
                &row.name,
                row.caption_text(),
                page.colors.text_secondary,
            )?;
            draw_mac_toggle(
                page.ctx,
                toggle_x,
                y + (ROW_H_CAPTION - TOGGLE_H) * 0.5,
                toggle_anim(ui, Some(i), row.enabled),
                page.colors,
            )?;
        }
        if !dimmed {
            ui.hits.push(HitZone {
                id: HitId::NotifyWidget(i),
                rect: D2D_RECT_F {
                    left: page.x0,
                    top: y,
                    right: page.x1,
                    bottom: y + ROW_H_CAPTION,
                },
            });
        }
        y += ROW_H_CAPTION;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> ManagerNotifyView {
        ManagerNotifyView {
            global_enabled: true,
            system: ManagerNotifySystem::Allowed,
            rows: vec![
                ManagerNotifyRow {
                    widget_id: "com.deskkit.countdown".into(),
                    name: "倒數日".into(),
                    caption: "目標日當天早上 9 點提醒你".into(),
                    enabled: true,
                },
                ManagerNotifyRow {
                    widget_id: "com.deskkit.pomodoro".into(),
                    name: "專注番茄鐘".into(),
                    caption: String::new(),
                    enabled: true,
                },
            ],
            reset_notice: false,
        }
    }

    #[test]
    fn defaults_allow_everything() {
        let v = ManagerNotifyView::default();
        assert!(v.global_enabled && v.system == ManagerNotifySystem::Allowed && v.rows.is_empty());
        assert!(!v.rows_dimmed());
    }

    #[test]
    fn rows_dim_when_off_or_blocked_but_not_on_tray_fallback() {
        let mut v = view();
        v.system = ManagerNotifySystem::TrayFallback;
        assert!(!v.rows_dimmed());
        v.system = ManagerNotifySystem::Blocked;
        assert!(v.rows_dimmed());
        v.system = ManagerNotifySystem::Allowed;
        v.global_enabled = false;
        assert!(v.rows_dimmed());
    }

    #[test]
    fn reset_notice_shows_while_the_global_switch_stays_off() {
        let mut v = view();
        assert_eq!(v.banners(), Vec::new());
        v.reset_notice = true;
        v.global_enabled = false;
        v.system = ManagerNotifySystem::Blocked;
        assert_eq!(v.banners(), vec![Banner::Blocked, Banner::Reset]);
        // 全域開關已經打開（例如由其他途徑）時不再提示
        v.global_enabled = true;
        assert_eq!(v.banners(), vec![Banner::Blocked]);
    }

    #[test]
    fn each_row_has_its_own_caption_with_a_generic_fallback() {
        let v = view();
        assert_eq!(v.rows[0].caption_text(), "目標日當天早上 9 點提醒你");
        assert_eq!(
            v.rows[1].caption_text(),
            ui_copy::MANAGER_NOTIFY_WIDGET_CAPTION
        );
    }

    #[test]
    fn spring_keys_are_distinct_per_row() {
        assert_ne!(spring_key(None), spring_key(Some(0)));
        assert_ne!(spring_key(Some(0)), spring_key(Some(1)));
        assert_eq!(view().rows.len(), 2);
    }
}
