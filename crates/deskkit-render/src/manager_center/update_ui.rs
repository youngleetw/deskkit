//! 「系統」→「軟體更新」卡片（`FP-24`）。
//!
//! 管理中心只負責呈現：標題、說明、按鈕、進度與文案全由宿主依更新狀態產生（[`ManagerUpdateView`]，
//! 文案來自 `deskkit_common::ui_copy`），管理中心每輪以版本號向宿主查詢（沒變時宿主不複製內容）。
//! 按鈕與「自動檢查更新」開關經 [`super::ManagerHostEvent::UpdateCommand`] 交給宿主；檢查與下載都在
//! 宿主的背景執行緒進行，不阻塞這個視窗。

#![allow(unsafe_code)] // Direct2D 繪圖邊界

use std::ops::Range;

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED,
    D2D1_FIGURE_END_OPEN,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ELLIPSE, D2D1_LAYER_OPTIONS1_NONE,
    D2D1_LAYER_PARAMETERS1, D2D1_ROUNDED_RECT,
};
use windows_numerics::{Matrix3x2, Vector2};

use super::{
    ButtonKind, CARD_PAD, HitId, HitZone, ManagerUiState, PageCtx, ROW_H_CAPTION, SpringVal,
    draw_ui_text, solid,
};
use crate::RenderError;

/// 更新列按鈕要做的事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerUpdateAction {
    /// 檢查更新（含「再試一次」）
    Check,
    /// 下載並安裝已找到的新版本
    Install,
    /// 取消下載
    Cancel,
    /// 以預設瀏覽器開啟發行頁的版本說明
    OpenNotes,
    /// 略過這個版本（不再自動通知）
    SkipVersion,
    /// 重新啟動 DeskKit 以完成已下載的更新
    RestartToUpdate,
    /// 稍後（結束 DeskKit 時再安裝）
    Later,
    /// 開啟日誌資料夾（更新沒有完成時）
    OpenLogs,
    /// 回報問題（開啟 DeskKit 儲存庫的新問題頁）
    ReportIssue,
}

/// 進行中的指示（取代停用的按鈕）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ManagerUpdateActivity {
    /// 沒有
    #[default]
    None,
    /// 右側的 16 DIP 轉圈（檢查中、驗證中）
    Spinner,
    /// 說明下方的不定進度條（安裝中）
    Indeterminate,
}

/// 管理中心送給宿主的更新指令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerUpdateCommand {
    /// 按下更新列的按鈕或文字按鈕
    Run(ManagerUpdateAction),
    /// 切換「自動檢查更新」
    SetAutoCheck(bool),
}

/// 更新列的視覺語氣。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ManagerUpdateTone {
    /// 一般
    #[default]
    Normal,
    /// 有新版本（按鈕為主要動作）
    Highlight,
    /// 離線、雜湊不符、失敗、更新沒有完成（標題改用警示色）
    Warning,
    /// 剛更新完成（標題前加強調色勾號；`toggle_on` 即強調色本身）
    Success,
}

/// 下載進度。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerUpdateProgress {
    /// 已完成的千分比（0..=1000）
    pub permille: u16,
    /// 「12.3 / 48.0 MB」
    pub label: String,
}

/// 宿主產生的更新列內容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerUpdateView {
    /// 列標題（例如「軟體更新」「有新版本 v0.6.0」）
    pub title: String,
    /// 說明（狀態或版本說明摘要）
    pub caption: String,
    /// 說明最多幾行（1 或 2；版本說明摘要用 2 行）
    pub caption_lines: u8,
    /// 按鈕文字（空字串不顯示按鈕）
    pub button_label: String,
    /// 按鈕動作；`None` 時按鈕顯示為停用（檢查中）
    pub action: Option<ManagerUpdateAction>,
    /// 說明下方、靠左的文字按鈕（「版本說明」「略過此版本」「稍後」）
    pub links: Vec<(String, ManagerUpdateAction)>,
    /// 下載進度（下載中才有）
    pub progress: Option<ManagerUpdateProgress>,
    /// 進行中的指示
    pub activity: ManagerUpdateActivity,
    /// 視覺語氣
    pub tone: ManagerUpdateTone,
    /// 側邊欄「系統」顯示藍點（有新版本）
    pub badge: bool,
    /// 「自動檢查更新」是否開啟
    pub auto_check: bool,
    /// 宿主的狀態版本號（管理中心以它判斷要不要更新畫面）
    pub revision: u64,
}

impl Default for ManagerUpdateView {
    fn default() -> Self {
        Self {
            title: "DeskKit".to_string(),
            caption: String::new(),
            caption_lines: 1,
            button_label: deskkit_common::ui_copy::UPDATE_BUTTON_CHECK.to_string(),
            action: Some(ManagerUpdateAction::Check),
            links: Vec::new(),
            progress: None,
            activity: ManagerUpdateActivity::None,
            tone: ManagerUpdateTone::Normal,
            badge: false,
            auto_check: true,
            revision: 0,
        }
    }
}

/// 說明一行的高度（與文字按鈕列同一個 17 DIP 網格）。
const CAPTION_LINE_H: f32 = 17.0;
/// 標題列的高度。
const TITLE_H: f32 = 19.0;
/// 標題與說明之間的距離。
const TITLE_GAP: f32 = 2.0;
/// 進度條（上方間距 6、條高 4、下方間距 4）。
const PROGRESS_BAR_H: f32 = 14.0;
/// 文字按鈕列（上方間距 4 + 一行 17 + 下方 1）。
const LINKS_H: f32 = 22.0;
/// 文字按鈕之間的距離。
const LINK_GAP: f32 = 18.0;
/// 自訂排版時列的上內距（字型上方本身有留白，比下內距少 2 DIP 才看起來平衡）。
const ROW_PAD_TOP: f32 = 8.0;
/// 自訂排版時列的下內距。
const ROW_PAD_BOTTOM: f32 = 10.0;
/// 轉圈的大小。
pub(super) const SPINNER_SIZE: f32 = 16.0;

/// 狀態列的版面（純計算；說明的行數由呼叫端以 `DirectWrite` 量測）。
#[derive(Debug, Clone, Copy, PartialEq)]
struct StatusLayout {
    /// 標題＋一行說明、垂直置中（與一般設定列相同）
    simple: bool,
    /// 說明的行數
    caption_lines: u32,
    /// 列高
    height: f32,
}

/// 說明下方是否有進度條（下載進度或安裝中的不定進度條），以及它下面有沒有文字。
fn bar_block_height(view: &ManagerUpdateView) -> f32 {
    if view.progress.is_some() {
        PROGRESS_BAR_H + CAPTION_LINE_H
    } else if view.activity == ManagerUpdateActivity::Indeterminate {
        PROGRESS_BAR_H
    } else {
        0.0
    }
}

fn status_layout(view: &ManagerUpdateView, measured_lines: u32) -> StatusLayout {
    let max_lines = u32::from(view.caption_lines.max(1));
    let caption_lines = if view.caption.is_empty() {
        0
    } else {
        measured_lines.clamp(1, max_lines)
    };
    let bar_h = bar_block_height(view);
    let simple = caption_lines <= 1 && bar_h <= 0.0 && view.links.is_empty();
    if simple {
        return StatusLayout {
            simple,
            caption_lines,
            height: ROW_H_CAPTION,
        };
    }
    #[allow(clippy::cast_precision_loss)]
    let caption_h = caption_lines as f32 * CAPTION_LINE_H;
    let caption_block = if caption_lines == 0 {
        0.0
    } else {
        TITLE_GAP + caption_h
    };
    let links_h = if view.links.is_empty() { 0.0 } else { LINKS_H };
    let height = ROW_PAD_TOP + TITLE_H + caption_block + bar_h + links_h + ROW_PAD_BOTTOM;
    StatusLayout {
        simple,
        caption_lines,
        height: height.max(ROW_H_CAPTION),
    }
}

/// 兩個畫面是不是不同的狀態（同一狀態內只是文字或進度變了時不做交叉淡入淡出）。
pub(super) fn state_changed(old: &ManagerUpdateView, new: &ManagerUpdateView) -> bool {
    old.title != new.title
        || old.button_label != new.button_label
        || old.tone != new.tone
        || old.activity != new.activity
        || old.progress.is_some() != new.progress.is_some()
        || old.links.len() != new.links.len()
}

/// 右上角的寬度（主要按鈕或轉圈）。
fn trailing_width(page: &PageCtx<'_>, view: &ManagerUpdateView) -> f32 {
    if !view.button_label.is_empty() {
        super::button_width(page.dwrite(), &view.button_label) + 12.0
    } else if view.activity == ManagerUpdateActivity::Spinner {
        SPINNER_SIZE + 12.0
    } else {
        0.0
    }
}

/// 說明可用的寬度（主要按鈕在右上，說明不與它重疊）。
fn caption_width(page: &PageCtx<'_>, view: &ManagerUpdateView) -> f32 {
    let right = page.x1 - CARD_PAD - trailing_width(page, view);
    (right - (page.x0 + CARD_PAD)).max(40.0)
}

fn measure_status(page: &PageCtx<'_>, view: &ManagerUpdateView) -> StatusLayout {
    let lines = if view.caption.is_empty() {
        0
    } else {
        super::measure_paragraph_lines(
            page.dwrite(),
            &view.caption,
            12.0,
            caption_width(page, view),
        )
    };
    status_layout(view, lines)
}

/// 「軟體更新」卡片（狀態列＋「自動檢查更新」）目前的總高度：狀態列高度約 200 ms 緩動到新的值
/// （減少動態效果時直接跳到新高度）。
pub(super) fn update_card_height(page: &PageCtx<'_>, ui: &mut ManagerUiState) -> f32 {
    let target = measure_status(page, &ui.update).height;
    if !ui.update_height_ready || crate::animator::reduce_motion() {
        ui.update_height = SpringVal::new(target);
        ui.update_height_ready = true;
    } else if (ui.update_height.target - target).abs() > 0.01 {
        ui.update_height.set(target);
        ui.animating = true;
    }
    let toggles = if ui.community.enabled { 2.0 } else { 1.0 };
    ui.update_height.current.max(ROW_H_CAPTION) + toggles * ROW_H_CAPTION
}

/// 以不透明度圖層包住一段繪製（交叉淡入淡出）。`opacity` 接近 1 時不建立圖層。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
unsafe fn with_opacity(
    page: &PageCtx<'_>,
    bounds: D2D_RECT_F,
    opacity: f32,
    paint: impl FnOnce() -> Result<(), RenderError>,
) -> Result<(), RenderError> {
    if opacity >= 0.999 {
        return paint();
    }
    if opacity <= 0.001 {
        return Ok(());
    }
    let params = D2D1_LAYER_PARAMETERS1 {
        contentBounds: bounds,
        geometricMask: std::mem::ManuallyDrop::new(None),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity,
        opacityBrush: std::mem::ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段；`PushLayer` 與下方的 `PopLayer` 成對。
    unsafe {
        page.ctx.PushLayer(&raw const params, None);
    }
    let mut owned = params;
    // SAFETY: 兩個欄位都是 `None`，各只釋放一次，之後不再使用 `owned`。
    unsafe {
        std::mem::ManuallyDrop::drop(&mut owned.geometricMask);
        std::mem::ManuallyDrop::drop(&mut owned.opacityBrush);
    }
    let painted = paint();
    // SAFETY: 與上方的 `PushLayer` 成對。
    unsafe {
        page.ctx.PopLayer();
    }
    painted
}

/// 繪製「軟體更新」卡片內容（卡片底由呼叫端以 [`update_card_height`] 畫）。回傳底端的 Y 座標。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
pub(super) unsafe fn paint_update_rows(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    let view = ui.update.clone();
    let h = ui.update_height.current.max(ROW_H_CAPTION);
    let fade = ui.update_fade.current.clamp(0.0, 1.0);
    let band = D2D_RECT_F {
        left: page.x0,
        top: y,
        right: page.x1,
        bottom: y + h,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段；裁切與圖層都成對。
    unsafe {
        page.ctx
            .PushAxisAlignedClip(&raw const band, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        // 舊內容淡出（不接受點擊），新內容淡入
        let painted = (|| {
            if let Some(prev) = ui.update_prev.clone() {
                let hits = ui.hits.len();
                let inert = ui.inert_hits.len();
                with_opacity(page, band, 1.0 - fade, || {
                    paint_status(page, ui, &prev, y, false)
                })?;
                ui.hits.truncate(hits);
                ui.inert_hits.truncate(inert);
            }
            // 新內容在前半段就到不透明，避免兩層各半透明時整體變淡
            let incoming = if ui.update_prev.is_some() {
                (fade * 2.0).min(1.0)
            } else {
                1.0
            };
            with_opacity(page, band, incoming, || {
                paint_status(page, ui, &view, y, true)
            })
        })();
        page.ctx.PopAxisAlignedClip();
        painted?;
        let y = y + h;
        page.divider(y)?;
        let toggle_h = page.toggle_row(
            y,
            deskkit_common::ui_copy::UPDATE_AUTO_CHECK_LABEL,
            deskkit_common::ui_copy::UPDATE_AUTO_CHECK_CAPTION,
            page.colors.text_secondary,
            ui.toggle_auto_update_anim.current,
        )?;
        ui.hits.push(HitZone {
            id: HitId::ToggleAutoUpdate,
            rect: D2D_RECT_F {
                left: page.x0,
                top: y,
                right: page.x1,
                bottom: y + toggle_h,
            },
        });
        let y = y + toggle_h;
        if !ui.community.enabled {
            return Ok(y);
        }
        page.divider(y)?;
        let on = f32::from(u8::from(ui.community.auto_check));
        let toggle_h = page.toggle_row(
            y,
            deskkit_common::ui_copy::STORE_AUTO_CHECK_LABEL,
            deskkit_common::ui_copy::STORE_AUTO_CHECK_CAPTION,
            page.colors.text_secondary,
            ui.spring_value(super::community::CHECK_SPRING, on),
        )?;
        ui.hits.push(HitZone {
            id: HitId::ToggleCommunityCheck,
            rect: D2D_RECT_F {
                left: page.x0,
                top: y,
                right: page.x1,
                bottom: y + toggle_h,
            },
        });
        Ok(y + toggle_h)
    }
}

/// 一個狀態的內容（標題、說明、進度、文字按鈕與右上的按鈕或轉圈），排版依自己的目標高度。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
unsafe fn paint_status(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    view: &ManagerUpdateView,
    y: f32,
    current: bool,
) -> Result<(), RenderError> {
    let layout = measure_status(page, view);
    let h = layout.height;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let label_right = paint_trailing(page, ui, view, y, layout.simple.then_some(h))?;
        let title_color = if view.tone == ManagerUpdateTone::Warning {
            page.colors.danger_text
        } else {
            page.colors.text_primary
        };
        if layout.simple {
            paint_simple_label(
                page,
                view,
                (y, h, label_right),
                (title_color, ui.system_high_contrast),
            )
        } else {
            let bottom =
                paint_detailed_label(page, ui, view, layout, (y, label_right), title_color)?;
            paint_links(page, ui, view, bottom, current)
        }
    }
}

/// 右上：主要按鈕（一般排版時垂直置中，其他排版時與標題列對齊）或轉圈。回傳文字可用的右界。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
unsafe fn paint_trailing(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    view: &ManagerUpdateView,
    y: f32,
    centered_in: Option<f32>,
) -> Result<f32, RenderError> {
    let right = page.x1 - CARD_PAD;
    let title_mid = y + ROW_PAD_TOP + TITLE_H * 0.5;
    let (band_top, band_h) = centered_in.map_or(
        (title_mid - super::CONTROL_H * 0.5, super::CONTROL_H),
        |h| (y, h),
    );
    if view.button_label.is_empty() {
        if view.activity != ManagerUpdateActivity::Spinner {
            return Ok(right);
        }
        let mid = band_top + band_h * 0.5;
        let rect = D2D_RECT_F {
            left: right - SPINNER_SIZE,
            top: mid - SPINNER_SIZE * 0.5,
            right,
            bottom: mid + SPINNER_SIZE * 0.5,
        };
        // SAFETY: 呼叫端確保位於有效繪製階段。
        unsafe {
            paint_spinner(page, ui, rect, y..y + band_h.max(ROW_H_CAPTION))?;
        }
        return Ok(rect.left - 12.0);
    }
    let kind = match (view.action, view.tone) {
        (None, _) => ButtonKind::Disabled,
        (Some(_), ManagerUpdateTone::Highlight) => ButtonKind::Primary,
        (Some(_), _) => ButtonKind::Normal,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    let rect = unsafe {
        page.button_right(
            right,
            band_top,
            band_h,
            &view.button_label,
            kind,
            view.action.is_some() && ui.hovered == Some(HitId::UpdateAction),
        )?
    };
    let zone = HitZone {
        id: HitId::UpdateAction,
        rect,
    };
    if view.action.is_some() {
        ui.hits.push(zone);
    } else {
        ui.inert_hits.push(zone);
    }
    Ok(rect.left - 12.0)
}

/// 「已看得到」的範圍：轉圈或不定進度條在視窗內時才持續重畫（捲出畫面後停止喚醒）。
fn mark_activity_visible(ui: &mut ManagerUiState, band: &Range<f32>) {
    if band.end > 0.0 && band.start < ui.window_height_dip {
        ui.activity_visible = true;
        ui.animating = true;
    }
}

/// 動畫的時間（秒）；減少動態效果時固定為 0（靜態圖示）。
fn activity_clock(ui: &ManagerUiState) -> f32 {
    if crate::animator::reduce_motion() {
        0.0
    } else {
        ui.activity_epoch.elapsed().as_secs_f32()
    }
}

/// 16 DIP 的轉圈（8 個點依序變淡，每秒約一圈；減少動態效果時為靜態圖示）。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
pub(super) unsafe fn paint_spinner(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    rect: D2D_RECT_F,
    visible_band: Range<f32>,
) -> Result<(), RenderError> {
    mark_activity_visible(ui, &visible_band);
    let cx = f32::midpoint(rect.left, rect.right);
    let cy = f32::midpoint(rect.top, rect.bottom);
    let radius = (rect.right - rect.left) * 0.5 - 2.0;
    // 連續的相位：每個點的透明度隨時間平順變化（不是一格一格跳）
    let phase = activity_clock(ui) * 8.0;
    for i in 0..8u32 {
        #[allow(clippy::cast_precision_loss)]
        let slot = i as f32;
        let angle = std::f32::consts::TAU * slot / 8.0 - std::f32::consts::FRAC_PI_2;
        let age = (phase - slot).rem_euclid(8.0);
        let alpha = 1.0 - age * 0.11;
        let mut color = page.colors.text_secondary;
        color.a *= alpha;
        let dot = D2D1_ELLIPSE {
            point: Vector2 {
                X: cx + radius * angle.cos(),
                Y: cy + radius * angle.sin(),
            },
            radiusX: 1.6,
            radiusY: 1.6,
        };
        // SAFETY: 呼叫端確保位於有效繪製階段。
        unsafe {
            page.ctx
                .FillEllipse(&raw const dot, &solid(page.ctx, color)?);
        }
    }
    Ok(())
}

/// 說明下方、靠左的文字按鈕（字重 400；「略過此版本」用次要文字色，其餘用強調色）。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
unsafe fn paint_links(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    view: &ManagerUpdateView,
    top: f32,
    interactive: bool,
) -> Result<(), RenderError> {
    let band_top = top + LINKS_H - CAPTION_LINE_H - 1.0;
    let mut x = page.x0 + CARD_PAD;
    for (idx, (label, action)) in view.links.iter().enumerate() {
        let width = super::measure_ui_text(page.dwrite(), label, 13.0, 400).ceil();
        let hovered = interactive && ui.hovered == Some(HitId::UpdateLink(idx));
        let secondary = *action == ManagerUpdateAction::SkipVersion;
        let color = match (secondary, hovered) {
            (true, false) => page.colors.text_secondary,
            (true, true) => page.colors.text_primary,
            // 系統強調色（例如黃）直接當文字色可能太淺：與其他連結相同改用通過 4.5:1 的連結色（`FP-23`）
            (false, false) if page.colors.system_accent => page.colors.link_text,
            (false, true) if page.colors.system_accent => {
                super::link_hover_color(page.colors.link_text, page.colors.window_bg.r < 0.5)
            }
            (false, false) => page.colors.accent,
            (false, true) => page.colors.accent_hover,
        };
        let glyphs = D2D_RECT_F {
            left: x,
            top: band_top,
            right: x + width + 2.0,
            bottom: band_top + CAPTION_LINE_H,
        };
        // SAFETY: 呼叫端確保位於有效繪製階段。
        unsafe {
            draw_ui_text(page.ctx, page.dwrite(), label, 13.0, 400, glyphs, color, 0)?;
        }
        if interactive {
            ui.hits.push(HitZone {
                id: HitId::UpdateLink(idx),
                rect: D2D_RECT_F {
                    left: x - 4.0,
                    top: band_top - 4.0,
                    right: x + width + 4.0,
                    bottom: band_top + CAPTION_LINE_H + 4.0,
                },
            });
        }
        x += width + LINK_GAP;
    }
    Ok(())
}

/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
unsafe fn paint_simple_label(
    page: &PageCtx<'_>,
    view: &ManagerUpdateView,
    (y, h, right): (f32, f32, f32),
    (title_color, high_contrast): (deskkit_common::ColorRgba, bool),
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if matches!(
            view.tone,
            ManagerUpdateTone::Normal | ManagerUpdateTone::Highlight
        ) {
            return page.row_label(
                y,
                h,
                right,
                &view.title,
                &view.caption,
                page.colors.text_secondary,
            );
        }
        // 警示與更新完成：標題與說明一起右移，左側是警示三角形或強調色勾號（不只靠顏色）；
        // 警示的標題另用警示色，說明維持次要文字色
        let mid = y + h * 0.5;
        let left = page.x0 + CARD_PAD + badge_indent(view);
        let (title_top, title_bottom) = if view.caption.is_empty() {
            (y, y + h)
        } else {
            (mid - 19.0, mid)
        };
        paint_status_badge(
            page,
            view.tone,
            (
                page.x0 + CARD_PAD + 6.0,
                f32::midpoint(title_top, title_bottom),
            ),
            high_contrast,
        )?;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &view.title,
            13.0,
            400,
            D2D_RECT_F {
                left,
                top: title_top,
                right,
                bottom: title_bottom,
            },
            title_color,
            0,
        )?;
        if view.caption.is_empty() {
            return Ok(());
        }
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &view.caption,
            12.0,
            400,
            D2D_RECT_F {
                left,
                top: mid + 1.0,
                right,
                bottom: mid + 18.0,
            },
            page.colors.text_secondary,
            0,
        )
    }
}

/// 標題在上、說明（依量測的行數、靠上）、下載中多一條進度條與下方的進度文字、安裝中多一條不定進度條。
/// 回傳下一段的頂端。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
unsafe fn paint_detailed_label(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    view: &ManagerUpdateView,
    layout: StatusLayout,
    (y, right): (f32, f32),
    title_color: deskkit_common::ColorRgba,
) -> Result<f32, RenderError> {
    let bar_left = page.x0 + CARD_PAD;
    let left = bar_left + badge_indent(view);
    let mut top = y + ROW_PAD_TOP;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        paint_status_badge(
            page,
            view.tone,
            (bar_left + 6.0, top + TITLE_H * 0.5),
            ui.system_high_contrast,
        )?;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &view.title,
            13.0,
            400,
            D2D_RECT_F {
                left,
                top,
                right,
                bottom: top + TITLE_H,
            },
            title_color,
            0,
        )?;
        top += TITLE_H;
        if layout.caption_lines > 0 {
            top += TITLE_GAP;
            #[allow(clippy::cast_precision_loss)]
            let caption_h = layout.caption_lines as f32 * CAPTION_LINE_H;
            super::draw_ui_paragraph_top(
                page.ctx,
                page.dwrite(),
                &view.caption,
                12.0,
                D2D_RECT_F {
                    left,
                    top,
                    right,
                    bottom: top + caption_h,
                },
                page.colors.text_secondary,
            )?;
            top += caption_h;
        }
        // 進度條與說明同一個左緣，延伸到卡片內距（不因右上的按鈕縮短）
        let bar_right = page.x1 - CARD_PAD;
        if let Some(progress) = &view.progress {
            let fraction = ui.update_progress.current.clamp(0.0, 1.0);
            let hc = ui.system_high_contrast;
            paint_progress(page, progress, (fraction, hc), (bar_left, top, bar_right))?;
            top += PROGRESS_BAR_H + CAPTION_LINE_H;
        } else if view.activity == ManagerUpdateActivity::Indeterminate {
            paint_indeterminate(page, ui, (bar_left, top, bar_right))?;
            top += PROGRESS_BAR_H;
        }
    }
    Ok(top)
}

/// 警示與更新完成時標題與說明右移的距離（左側放 12 DIP 的狀態標記）。
fn badge_indent(view: &ManagerUpdateView) -> f32 {
    if matches!(
        view.tone,
        ManagerUpdateTone::Success | ManagerUpdateTone::Warning
    ) {
        18.0
    } else {
        0.0
    }
}

/// 標題左側的狀態標記：更新完成為強調色勾號（`toggle_on`＝強調色），警示為三角形驚嘆號，其他不畫。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
unsafe fn paint_status_badge(
    page: &PageCtx<'_>,
    tone: ManagerUpdateTone,
    (cx, cy): (f32, f32),
    high_contrast: bool,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        match tone {
            ManagerUpdateTone::Success => paint_check_badge(page, cx, cy, high_contrast),
            ManagerUpdateTone::Warning => paint_warning_badge(page, cx, cy, high_contrast),
            ManagerUpdateTone::Normal | ManagerUpdateTone::Highlight => Ok(()),
        }
    }
}

/// 標記上的記號顏色：一般為白色；高對比時改用視窗底色（系統的強調色上白色可能看不見）。
fn badge_mark_color(page: &PageCtx<'_>, high_contrast: bool) -> deskkit_common::ColorRgba {
    if high_contrast {
        page.colors.window_bg
    } else {
        deskkit_common::ColorRgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        }
    }
}

/// 以一條路徑畫折線（圓角接點；`filled` 時封閉並填滿）。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
pub(super) unsafe fn polyline(
    page: &PageCtx<'_>,
    points: &[Vector2],
    color: deskkit_common::ColorRgba,
    (width, filled): (f32, bool),
) -> Result<(), RenderError> {
    let Some((first, rest)) = points.split_first() else {
        return Ok(());
    };
    // SAFETY: 呼叫端確保位於有效繪製階段；路徑在這裡建立、關閉後才使用。
    unsafe {
        let Ok(path) = page.gpu.d2d_factory.CreatePathGeometry() else {
            return Ok(());
        };
        let Ok(sink) = path.Open() else {
            return Ok(());
        };
        sink.BeginFigure(
            *first,
            if filled {
                D2D1_FIGURE_BEGIN_FILLED
            } else {
                D2D1_FIGURE_BEGIN_HOLLOW
            },
        );
        sink.AddLines(rest);
        sink.EndFigure(if filled {
            D2D1_FIGURE_END_CLOSED
        } else {
            D2D1_FIGURE_END_OPEN
        });
        if sink.Close().is_err() {
            return Ok(());
        }
        let brush = solid(page.ctx, color)?;
        if filled {
            page.ctx.FillGeometry(&path, &brush, None);
        }
        page.ctx.DrawGeometry(&path, &brush, width, page.stroke);
    }
    Ok(())
}

/// 12 DIP 的強調色實心圓與勾（`toggle_on`＝強調色，非固定綠色；安裝完成、更新完成共用；勾是一條三點的路徑、圓角接點）。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
pub(super) unsafe fn paint_check_badge(
    page: &PageCtx<'_>,
    cx: f32,
    cy: f32,
    high_contrast: bool,
) -> Result<(), RenderError> {
    let circle = D2D1_ELLIPSE {
        point: Vector2 { X: cx, Y: cy },
        radiusX: 6.0,
        radiusY: 6.0,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.ctx
            .FillEllipse(&raw const circle, &solid(page.ctx, page.colors.toggle_on)?);
        let check = [
            Vector2 {
                X: cx - 2.7,
                Y: cy + 0.1,
            },
            Vector2 {
                X: cx - 0.8,
                Y: cy + 2.0,
            },
            Vector2 {
                X: cx + 2.8,
                Y: cy - 2.1,
            },
        ];
        polyline(
            page,
            &check,
            badge_mark_color(page, high_contrast),
            (1.5, false),
        )
    }
}

/// 12 DIP 的警示三角形（警示色、圓角）與驚嘆號。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
unsafe fn paint_warning_badge(
    page: &PageCtx<'_>,
    cx: f32,
    cy: f32,
    high_contrast: bool,
) -> Result<(), RenderError> {
    let triangle = [
        Vector2 { X: cx, Y: cy - 5.2 },
        Vector2 {
            X: cx + 5.6,
            Y: cy + 4.6,
        },
        Vector2 {
            X: cx - 5.6,
            Y: cy + 4.6,
        },
    ];
    let mark = badge_mark_color(page, high_contrast);
    let dot = D2D1_ELLIPSE {
        point: Vector2 { X: cx, Y: cy + 2.6 },
        radiusX: 0.85,
        radiusY: 0.85,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        polyline(page, &triangle, page.colors.danger_text, (1.5, true))?;
        polyline(
            page,
            &[
                Vector2 { X: cx, Y: cy - 1.8 },
                Vector2 { X: cx, Y: cy + 0.8 },
            ],
            mark,
            (1.4, false),
        )?;
        page.ctx
            .FillEllipse(&raw const dot, &solid(page.ctx, mark)?);
    }
    Ok(())
}

/// 高對比：軌道加一條實體像素寬的主文字色外框（內縮 0.5 DIP、對齊實體像素），看得出整條的長度。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
unsafe fn stroke_track_for_high_contrast(
    page: &PageCtx<'_>,
    track: &D2D1_ROUNDED_RECT,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段；取得目前的轉換與 DPI 只讀取狀態。
    unsafe {
        let mut transform = Matrix3x2::identity();
        page.ctx.GetTransform(&raw mut transform);
        let (mut dpi_x, mut dpi_y) = (96.0f32, 96.0f32);
        page.ctx.GetDpi(&raw mut dpi_x, &raw mut dpi_y);
        let sx = transform.M11 * dpi_x / 96.0;
        let sy = transform.M22 * dpi_y / 96.0;
        let ox = transform.M31 * dpi_x / 96.0;
        let oy = transform.M32 * dpi_y / 96.0;
        let snap = |v: f32, scale: f32, offset: f32| {
            if scale <= 0.0 {
                v
            } else {
                ((v * scale + offset).floor() + 0.5 - offset) / scale
            }
        };
        let r = track.rect;
        let outline = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: snap(r.left + 0.5, sx, ox),
                top: snap(r.top + 0.5, sy, oy),
                right: snap(r.right - 0.5, sx, ox),
                bottom: snap(r.bottom - 0.5, sy, oy),
            },
            ..*track
        };
        let width = if sx > 0.0 { 1.0 / sx } else { 1.0 };
        page.ctx.DrawRoundedRectangle(
            &raw const outline,
            &solid(page.ctx, page.colors.text_primary)?,
            width,
            None,
        );
    }
    Ok(())
}

fn bar_track(left: f32, top: f32, right: f32) -> D2D1_ROUNDED_RECT {
    let bar_top = top + 6.0;
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left,
            top: bar_top,
            right,
            bottom: bar_top + 4.0,
        },
        radiusX: 2.0,
        radiusY: 2.0,
    }
}

/// 細進度條（4 DIP）與下方靠左的進度文字（「12.3 / 48 MB · 約剩 20 秒」或「正在驗證…」）。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
unsafe fn paint_progress(
    page: &PageCtx<'_>,
    progress: &ManagerUpdateProgress,
    (fraction, high_contrast): (f32, bool),
    (left, top, right): (f32, f32, f32),
) -> Result<(), RenderError> {
    let track = bar_track(left, top, right);
    let fill = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            right: left + (right - left) * fraction,
            ..track.rect
        },
        ..track
    };
    let label_top = top + PROGRESS_BAR_H;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.ctx
            .FillRoundedRectangle(&raw const track, &solid(page.ctx, page.colors.seg_track)?);
        if fraction > 0.0 {
            page.ctx
                .FillRoundedRectangle(&raw const fill, &solid(page.ctx, progress_fill(page))?);
        }
        if high_contrast {
            stroke_track_for_high_contrast(page, &track)?;
        }
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &progress.label,
            11.0,
            400,
            D2D_RECT_F {
                left,
                top: label_top,
                right,
                bottom: label_top + CAPTION_LINE_H,
            },
            page.colors.text_secondary,
            0,
        )
    }
}

/// 進度條的填色：系統強調色時用對卡片至少 3:1 的元件色（與滑桿填色相同，`FP-23`），否則為強調色。
fn progress_fill(page: &PageCtx<'_>) -> deskkit_common::ColorRgba {
    if page.colors.system_accent {
        page.colors.accent_ui
    } else {
        page.colors.accent
    }
}

/// 不定進度條：一段強調色在軌道上來回（減少動態效果時為靜止的整條淡色）。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
unsafe fn paint_indeterminate(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    (left, top, right): (f32, f32, f32),
) -> Result<(), RenderError> {
    mark_activity_visible(ui, &(top..top + PROGRESS_BAR_H));
    let track = bar_track(left, top, right);
    let width = right - left;
    let segment = (width * 0.28).max(24.0);
    let reduce = crate::animator::reduce_motion();
    // 1.4 秒一趟，兩端緩入緩出
    let t = (activity_clock(ui) / 1.4).fract();
    let eased = 0.5 - 0.5 * (std::f32::consts::TAU * t).cos();
    let seg_left = left + (width - segment) * eased;
    let fill = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: seg_left,
            right: seg_left + segment,
            ..track.rect
        },
        ..track
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.ctx
            .FillRoundedRectangle(&raw const track, &solid(page.ctx, page.colors.seg_track)?);
        if reduce {
            let mut tint = progress_fill(page);
            tint.a *= 0.45;
            page.ctx
                .FillRoundedRectangle(&raw const track, &solid(page.ctx, tint)?);
        } else {
            page.ctx
                .FillRoundedRectangle(&raw const fill, &solid(page.ctx, progress_fill(page))?);
        }
        if ui.system_high_contrast {
            stroke_track_for_high_contrast(page, &track)?;
        }
    }
    Ok(())
}

/// 螢幕閱讀器描述：更新按鈕的名稱與說明。
pub(super) fn describe_update_button(view: &ManagerUpdateView) -> (String, String) {
    let name = if view.button_label.is_empty() {
        view.title.clone()
    } else {
        format!("{}：{}", view.title, view.button_label)
    };
    let mut caption = view.caption.clone();
    if let Some(progress) = &view.progress {
        caption = format!("{caption}（{}）", progress.label);
    }
    (name, caption)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_view_offers_a_manual_check() {
        let view = ManagerUpdateView::default();
        assert_eq!(view.action, Some(ManagerUpdateAction::Check));
        assert!(view.auto_check);
        let (name, _) = describe_update_button(&view);
        assert!(name.contains("檢查更新"));
        let layout = status_layout(&view, 0);
        assert!(layout.simple);
        assert!((layout.height - ROW_H_CAPTION).abs() < f32::EPSILON);
    }

    #[test]
    fn rows_are_sized_from_the_measured_line_count() {
        let notes = ManagerUpdateView {
            caption: "第一行；第二行".to_string(),
            caption_lines: 2,
            links: vec![("版本說明".to_string(), ManagerUpdateAction::OpenNotes)],
            ..ManagerUpdateView::default()
        };
        // 量到一行就不留第二行的空位；最多兩行
        let one = status_layout(&notes, 1);
        let two = status_layout(&notes, 2);
        let five = status_layout(&notes, 5);
        assert_eq!(one.caption_lines, 1);
        assert!((two.height - one.height - CAPTION_LINE_H).abs() < 0.01);
        assert_eq!(five, two);
        // 一行說明、沒有文字按鈕與進度：一般設定列的置中排版
        let plain = ManagerUpdateView {
            caption: "已更新到 v0.6.0".to_string(),
            caption_lines: 2,
            ..ManagerUpdateView::default()
        };
        assert!(status_layout(&plain, 1).simple);
        assert!(!status_layout(&plain, 2).simple);
        let downloading = ManagerUpdateView {
            caption: "下載中".to_string(),
            progress: Some(ManagerUpdateProgress {
                permille: 250,
                label: "已下載 12.3 MB，共 48 MB".to_string(),
            }),
            ..ManagerUpdateView::default()
        };
        assert!(status_layout(&downloading, 1).height > status_layout(&plain, 1).height);
        let (_, caption) = describe_update_button(&downloading);
        assert!(caption.contains("12.3 MB"));
    }

    #[test]
    fn installing_reserves_a_bar_and_state_changes_are_detected() {
        let installing = ManagerUpdateView {
            title: "正在安裝 v0.6.0".to_string(),
            caption: "DeskKit 會自動重新開啟".to_string(),
            button_label: String::new(),
            action: None,
            activity: ManagerUpdateActivity::Indeterminate,
            ..ManagerUpdateView::default()
        };
        let layout = status_layout(&installing, 1);
        assert!(!layout.simple, "the indeterminate bar needs its own line");
        let checking = ManagerUpdateView {
            button_label: String::new(),
            action: None,
            activity: ManagerUpdateActivity::Spinner,
            ..ManagerUpdateView::default()
        };
        assert!(state_changed(&ManagerUpdateView::default(), &checking));
        assert!(state_changed(&checking, &installing));
        // 同一狀態內只改說明（例如「5 分鐘前檢查」）不做交叉淡入淡出
        let later = ManagerUpdateView {
            caption: "v0.5.0 · 6 分鐘前檢查".to_string(),
            ..ManagerUpdateView::default()
        };
        assert!(!state_changed(&ManagerUpdateView::default(), &later));
    }
}
