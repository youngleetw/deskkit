//! 桌面上的每一個小工具（實例）：側邊欄「桌面中」的列、設定頁開頭的狀態與動作，以及複製、移除、加入。
//!
//! - 側邊欄的一列是圖示＋一個名稱（卡片顯示的內容：「記憶體」「行事曆」）。只有兩列看起來一樣時，
//!   右側才以灰字分辨：尺寸不同寫尺寸，尺寸也相同寫 1、2…。
//! - 滑鼠停在列上或鍵盤焦點在列上時，列尾換成「複製」與「移除」；停在按鈕或需要處理的列上時，
//!   列的右側浮出一句說明。
//! - 移除一律可在 20 秒內復原；第一個實例與其他實例相同。

#![allow(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use deskkit_common::widget_look::WidgetLook;
use deskkit_common::{WidgetManifest, WidgetSize};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ELLIPSE, D2D1_ROUNDED_RECT, ID2D1DeviceContext};
use windows_numerics::Vector2;

use super::gallery::{self, SidebarView};
use super::{
    ButtonKind, CARD_PAD, ColorRgba, HitId, HitZone, MANAGER_FIRST_WIDGET_TAB, ManagerColors,
    ManagerInstanceAdd, ManagerStackView, ManagerUiState, ManagerWidgetEntry, PageCtx, ROW_H,
    SIDEBAR_ROW_H, SIDEBAR_WIDTH_DIP, WindowRuntime, draw_icon_badge, draw_ui_paragraph_top,
    draw_ui_text, draw_vector_icon_on, measure_ui_text, paint_sidebar_row_hover, selected_row_fg,
    solid, stroke_inset_rounded,
};
use crate::RenderError;
use crate::device::SharedGpuDevice;
use crate::focus::FocusRect;
use crate::icons::IconSurface;

/// 複製這一個小工具（螢幕閱讀器朗讀的完整說法）。
pub const LABEL_DUPLICATE: &str = "複製此實例";
/// 移除這一個小工具（設定保留到不能復原為止；第一個實例的設定一直保留）。
pub const LABEL_REMOVE: &str = "從桌面移除";
/// 畫面上的「複製」。
const SHORT_DUPLICATE: &str = "複製";
/// 畫面上的「移除」。
const SHORT_REMOVE: &str = "移除";
/// 把保留著設定、目前不在桌面上的小工具放回桌面。
pub const LABEL_SHOW: &str = "加入桌面";

/// 側邊欄列尾的按鈕邊長。
const ROW_ACTION_SIZE: f32 = 20.0;
/// 側邊欄列文字的左緣。
const ROW_TEXT_LEFT: f32 = 46.0;
/// 連按兩下只算一次（Windows 預設雙擊間隔）。
const REPEAT_GUARD: Duration = Duration::from_millis(500);

/// 一個實例目前的狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceState {
    /// 不在桌面上，設定保留著
    Hidden,
    /// 安全模式暫停載入
    Paused,
    /// 載入失敗
    Failed,
    /// 在堆疊中，目前顯示的是同一疊的其他小工具
    Stacked,
    /// 有需要處理的說明（桌面放不下、反覆出錯）
    Attention,
    /// 正常顯示
    Shown,
}

impl InstanceState {
    /// 給使用者看的狀態。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hidden => "未在桌面上",
            Self::Paused => "已暫停",
            Self::Failed => "載入失敗",
            Self::Stacked => "在堆疊中",
            Self::Attention => "需要注意",
            Self::Shown => "在桌面上",
        }
    }

    /// 能不能複製：放不出來的小工具（暫停、載入失敗）複製後也不會出現。
    pub const fn can_duplicate(self) -> bool {
        matches!(self, Self::Shown | Self::Stacked | Self::Attention)
    }

    /// 側邊欄要不要加上提醒記號。
    const fn needs_mark(self) -> bool {
        matches!(self, Self::Paused | Self::Failed | Self::Attention)
    }
}

/// 實例目前的狀態。
pub fn instance_state(ui: &ManagerUiState, entry: &ManagerWidgetEntry) -> InstanceState {
    if !entry.enabled {
        InstanceState::Hidden
    } else if entry.safe_mode_paused {
        InstanceState::Paused
    } else if entry.load_failed {
        InstanceState::Failed
    } else if entry.status_note.is_none() {
        InstanceState::Shown
    } else if ui
        .stacks
        .iter()
        .flat_map(|s| &s.members)
        .any(|m| m.key == entry.instance_key && m.available)
    {
        InstanceState::Stacked
    } else {
        InstanceState::Attention
    }
}

/// 狀態的一句說明。
pub fn state_caption(state: InstanceState, entry: &ManagerWidgetEntry) -> String {
    let note = || entry.status_note.clone().unwrap_or_default();
    match state {
        InstanceState::Hidden => "設定都還在，加入後會照原本的樣子顯示".to_string(),
        InstanceState::Paused => "安全模式：已暫停載入".to_string(),
        InstanceState::Failed | InstanceState::Stacked | InstanceState::Attention => note(),
        // 上方的預覽已經說明它是什麼
        InstanceState::Shown => String::new(),
    }
}

/// 給使用者看的名稱：卡片上顯示的內容，也就是模式的名稱；只有一種模式的套件用套件名稱。
/// 側邊欄的列、設定頁標題與狀態訊息都用它。
pub fn row_name(entry: &ManagerWidgetEntry) -> String {
    instance_name(&entry.manifest, &entry.config_values)
}

/// 以 `values` 為設定的這種小工具給使用者看的名稱（見 [`row_name`]；宿主的選單與通知也用它）。
#[must_use]
pub fn instance_name(manifest: &WidgetManifest, values: &BTreeMap<String, String>) -> String {
    content_name(
        manifest,
        gallery::instance_mode(manifest, values).as_deref(),
    )
}

/// 一種內容的名稱：官方套件用目錄裡的名稱，其他套件用選項文字；沒有模式時是套件名稱。
/// 小工具庫、側邊欄、設定頁、選單與通知都用它。
pub(super) fn content_name(manifest: &WidgetManifest, mode: Option<&str>) -> String {
    let modes = gallery::shelf_modes(manifest);
    let Some((value, label)) = modes.iter().find(|(value, _)| Some(value.as_str()) == mode) else {
        return manifest.widget.name.clone();
    };
    deskkit_common::family::registry::resolve_variant(&manifest.widget.id, Some(value))
        .map_or(label.as_str(), |variant| variant.name)
        .to_string()
}

/// 一種內容的圖示（小工具庫的卡片）：與側邊欄、設定頁「顯示內容」的圖塊相同。
pub(super) fn content_icon(package: &str, mode: Option<&str>) -> &'static str {
    deskkit_common::family::registry::resolve_variant(package, mode)
        .map_or_else(|| super::third_party_icon(package), |variant| variant.icon)
}

/// 一份清單中每一個的名稱：同名的加上與側邊欄相同的分辨文字（「記憶體 2」「記憶體 4×2」）。
/// `rows` 為 `(名稱, 尺寸)`，同名的須依實例序號排列。
#[must_use]
pub fn instance_labels(rows: &[(String, WidgetSize)]) -> Vec<String> {
    rows.iter()
        .zip(row_tags(rows))
        .map(|((name, _), tag)| match tag {
            Some(tag) => format!("{name} {tag}"),
            None => name.clone(),
        })
        .collect()
}

/// 「堆疊」清單的成員改用與側邊欄相同的名稱（不在 `widgets` 中的成員維持宿主給的名稱）。
pub fn name_stack_members(widgets: &[ManagerWidgetEntry], stacks: &mut [ManagerStackView]) {
    if stacks.is_empty() {
        return;
    }
    let mut on_desktop: Vec<&ManagerWidgetEntry> = widgets.iter().filter(|e| e.enabled).collect();
    on_desktop.sort_by_key(|e| e.instance_index);
    let rows: Vec<(String, WidgetSize)> = on_desktop
        .iter()
        .map(|e| (row_name(e), e.selected_size))
        .collect();
    let labels = instance_labels(&rows);
    for member in stacks.iter_mut().flat_map(|s| &mut s.members) {
        if let Some(i) = on_desktop.iter().position(|e| e.instance_key == member.key) {
            member.name.clone_from(&labels[i]);
        }
    }
}

/// 一個小工具目前內容的圖示（側邊欄與堆疊）：內建模式用目錄裡的圖示，與設定頁「內容」的圖塊相同。
pub(super) fn entry_icon(entry: &ManagerWidgetEntry) -> &'static str {
    entry.variant().map_or_else(
        || super::third_party_icon(&entry.manifest.widget.id),
        |variant| variant.icon,
    )
}

/// 整個套件的圖示（小工具庫、已安裝與通知清單，一列代表所有內容）：預設內容的圖示。
pub(super) fn package_icon(package: &str) -> &'static str {
    deskkit_common::family::registry::variant_of_package(package)
        .map_or_else(|| super::third_party_icon(package), |variant| variant.icon)
}

/// 名稱相同的列之間的分辨文字；`rows` 為清單順序的 `(名稱, 尺寸)`。名稱只出現一次時不需要；
/// 尺寸在同名的列中只出現一次時用尺寸，否則用同名同尺寸中的第幾個。
fn row_tags(rows: &[(String, WidgetSize)]) -> Vec<Option<String>> {
    let count = |rows: &[(String, WidgetSize)], name: &str, size: Option<WidgetSize>| {
        rows.iter()
            .filter(|(n, s)| n == name && size.is_none_or(|size| size == *s))
            .count()
    };
    rows.iter()
        .enumerate()
        .map(|(i, (name, size))| {
            if count(rows, name, None) < 2 {
                None
            } else if count(rows, name, Some(*size)) < 2 {
                Some(size_short(*size).to_string())
            } else {
                Some((count(&rows[..i], name, Some(*size)) + 1).to_string())
            }
        })
        .collect()
}

/// 側邊欄「桌面中」一列的文字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowLabel {
    /// 名稱（[`row_name`]）
    pub name: String,
    /// 與其他列同名時的分辨文字
    pub tag: Option<String>,
}

/// 側邊欄每個小工具列的文字，以 `widgets` 的索引為鍵（側邊欄重新排列時一次算完全部的列）。
pub fn row_labels(
    widgets: &[ManagerWidgetEntry],
    sidebar: &gallery::SidebarLayout,
) -> HashMap<usize, RowLabel> {
    let (order, rows): (Vec<usize>, Vec<(String, WidgetSize)>) = sidebar
        .rows
        .iter()
        .filter_map(|(row, _)| match row {
            gallery::SidebarRow::Widget(w) => {
                let entry = widgets.get(*w)?;
                Some((*w, (row_name(entry), entry.selected_size)))
            }
            gallery::SidebarRow::Category(_) | gallery::SidebarRow::Content(_) => None,
        })
        .unzip();
    let tags = row_tags(&rows);
    order
        .into_iter()
        .zip(rows.into_iter().zip(tags))
        .map(|(w, ((name, _), tag))| (w, RowLabel { name, tag }))
        .collect()
}

/// 螢幕閱讀器朗讀的完整名稱（「記憶體 2，系統監測，中型 4×2」）；`tag` 為列上的分辨文字。
pub fn spoken_name(entry: &ManagerWidgetEntry, tag: Option<&str>) -> String {
    let name = row_name(entry);
    let size = gallery::size_name(entry.selected_size);
    let package = &entry.manifest.widget.name;
    // 分辨文字是尺寸時，後面本來就會念完整的尺寸
    let number = tag
        .filter(|t| *t != size_short(entry.selected_size))
        .map_or_else(String::new, |t| format!(" {t}"));
    if name == *package {
        format!("{name}{number}，{size}")
    } else {
        format!("{name}{number}，{package}，{size}")
    }
}

/// 尺寸的短寫（「4×2」）。
pub const fn size_short(size: WidgetSize) -> &'static str {
    size.short_label()
}

/// 側邊欄第 `w` 個小工具列尾的按鈕（列頂端為 `top`，由左到右）；繪製與螢幕閱讀器共用。
pub fn row_actions(w: usize, top: f32, can_duplicate: bool) -> Vec<(HitId, FocusRect)> {
    let y = top + (SIDEBAR_ROW_H - ROW_ACTION_SIZE) * 0.5;
    let right = SIDEBAR_WIDTH_DIP - 10.0 - 5.0;
    let slot = |n: f32| {
        let right = right - n * (ROW_ACTION_SIZE + 2.0);
        FocusRect::new(right - ROW_ACTION_SIZE, y, right, y + ROW_ACTION_SIZE)
    };
    let mut out = Vec::with_capacity(2);
    if can_duplicate {
        out.push((HitId::SidebarDuplicate(w), slot(1.0)));
    }
    out.push((HitId::SidebarRemove(w), slot(0.0)));
    out
}

/// 側邊欄列上的按鈕的焦點鍵。
pub fn row_action_key(hit: &HitId) -> Option<String> {
    match hit {
        HitId::SidebarDuplicate(w) => Some(format!("w{w}:row:duplicate")),
        HitId::SidebarRemove(w) => Some(format!("w{w}:row:remove")),
        _ => None,
    }
}

/// 鍵盤焦點在側邊欄第 `w` 個小工具的列或列上的按鈕。
pub fn row_has_focus(ui: &ManagerUiState, w: usize) -> bool {
    let Some(key) = ui.focus.current.as_deref() else {
        return false;
    };
    key == format!("nav:{}", MANAGER_FIRST_WIDGET_TAB + w)
        || [HitId::SidebarDuplicate(w), HitId::SidebarRemove(w)]
            .iter()
            .any(|hit| row_action_key(hit).as_deref() == Some(key))
}

/// 側邊欄第 `w` 個小工具的列目前要不要顯示按鈕（滑鼠停在列上，或看得見的鍵盤焦點在列上）。
fn row_actions_visible(ui: &ManagerUiState, w: usize) -> bool {
    let hovered = match ui.hovered {
        Some(HitId::NavTab(tab)) => tab == MANAGER_FIRST_WIDGET_TAB + w,
        Some(HitId::SidebarDuplicate(i) | HitId::SidebarRemove(i)) => i == w,
        _ => false,
    };
    hovered || (ui.focus.visible && row_has_focus(ui, w))
}

/// 列上的這個按鈕是否有看得見的鍵盤焦點。
fn action_focused(ui: &ManagerUiState, hit: &HitId) -> bool {
    ui.focus.visible && ui.focus.current.is_some() && ui.focus.current == row_action_key(hit)
}

/// 列的右側要浮出的說明 `(第幾個小工具, 文字)`：指著（或鍵盤焦點在）按鈕時是它的名稱，指著需要處理的
/// 列時是原因。
pub(super) fn row_tip(ui: &ManagerUiState) -> Option<(usize, String)> {
    let w = ui.sidebar.rows.iter().find_map(|(row, _)| match row {
        gallery::SidebarRow::Widget(w) if row_actions_visible(ui, *w) => Some(*w),
        _ => None,
    })?;
    let active = |hit: &HitId| ui.hovered.as_ref() == Some(hit) || action_focused(ui, hit);
    if active(&HitId::SidebarDuplicate(w)) {
        return Some((w, SHORT_DUPLICATE.to_string()));
    }
    if active(&HitId::SidebarRemove(w)) {
        return Some((w, SHORT_REMOVE.to_string()));
    }
    let entry = ui.widgets.get(w)?;
    let state = instance_state(ui, entry);
    state
        .needs_mark()
        .then(|| (w, state_caption(state, entry)))
        .filter(|(_, text)| !text.is_empty())
}

/// 浮在側邊欄列右側的說明（[`row_tip`]）；畫在內容區之上，不接受點擊。
pub unsafe fn paint_row_tip(
    page: &SidebarPaint<'_>,
    ui: &ManagerUiState,
) -> Result<(), RenderError> {
    const TIP_MAX_W: f32 = 260.0;
    let Some((w, text)) = row_tip(ui) else {
        return Ok(());
    };
    let Some(local_y) = ui.sidebar.widget_y(w) else {
        return Ok(());
    };
    let center = page.clip.0 + local_y - ui.sidebar_scroll.current + SIDEBAR_ROW_H * 0.5;
    if center < page.clip.0 || center > page.clip.1 {
        return Ok(());
    }
    let dwrite = &page.gpu.dwrite_factory;
    let text_w = measure_ui_text(dwrite, &text, 12.0, 400).ceil() + 2.0;
    let lines = (text_w / (TIP_MAX_W - 12.0)).ceil().max(1.0);
    let (width, height) = (text_w.min(TIP_MAX_W) + 20.0, lines * CAPTION_LINE_H + 10.0);
    let left = SIDEBAR_WIDTH_DIP + 4.0;
    // 靠近清單底部的列：說明往上移，不超出視窗
    let top = (center - height * 0.5).min(page.clip.1 - height).max(4.0);
    let bounds = D2D_RECT_F {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe { paint_tip_bubble(page.ctx, page.gpu, page.colors, &text, bounds) }
}

/// 浮出說明的外框與文字。
pub unsafe fn paint_tip_bubble(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    colors: &ManagerColors,
    text: &str,
    bounds: D2D_RECT_F,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let bubble = D2D1_ROUNDED_RECT {
            rect: bounds,
            radiusX: 7.0,
            radiusY: 7.0,
        };
        ctx.FillRoundedRectangle(&raw const bubble, &solid(ctx, colors.window_bg)?);
        let edge = if colors.high_contrast {
            colors.text_primary
        } else {
            colors.hairline
        };
        stroke_inset_rounded(ctx, bounds, 7.0, edge, 1.0)?;
        draw_ui_paragraph_top(
            ctx,
            &gpu.dwrite_factory,
            text,
            12.0,
            D2D_RECT_F {
                left: bounds.left + 10.0,
                top: bounds.top + 5.0,
                right: bounds.right - 8.0,
                bottom: bounds.bottom - 3.0,
            },
            colors.text_primary,
        )
    }
}

/// 側邊欄清單繪製時共用的環境。
pub struct SidebarPaint<'a> {
    pub ctx: &'a ID2D1DeviceContext,
    pub gpu: &'a SharedGpuDevice,
    pub stroke: Option<&'a windows::Win32::Graphics::Direct2D::ID2D1StrokeStyle>,
    pub colors: &'a ManagerColors,
    /// 清單可見範圍的上下緣（點擊範圍不超出）
    pub clip: (f32, f32),
}

/// 「桌面中」清單第 `w` 個小工具的一列；`top` 為列頂端。
///
/// # Safety
/// `page.ctx` 必須正在 `BeginDraw` 與 `EndDraw` 之間。
#[allow(clippy::too_many_lines)]
pub unsafe fn paint_sidebar_row(
    page: &SidebarPaint<'_>,
    ui: &mut ManagerUiState,
    w: usize,
    label: &RowLabel,
    top: f32,
) -> Result<(), RenderError> {
    let Some(entry) = ui.widgets.get(w) else {
        return Ok(());
    };
    let (ctx, colors) = (page.ctx, page.colors);
    let dwrite = &page.gpu.dwrite_factory;
    let tab = MANAGER_FIRST_WIDGET_TAB + w;
    let selected = ui.active_tab == tab;
    let state = instance_state(ui, entry);
    let actions = row_actions_visible(ui, w);
    let bottom = top + SIDEBAR_ROW_H;
    let row = D2D_RECT_F {
        left: 10.0,
        top,
        right: SIDEBAR_WIDTH_DIP - 10.0,
        bottom,
    };
    let fg = if selected {
        selected_row_fg(colors)
    } else {
        colors.text_primary
    };
    // 高對比的選中列是實色底：次要文字也要用選中列的文字色
    let quiet = if selected && colors.high_contrast {
        fg
    } else {
        colors.text_secondary
    };
    let mut hits = vec![HitZone {
        id: HitId::NavTab(tab),
        rect: row,
    }];
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if !selected && ui.hovered.as_ref() == Some(&HitId::NavTab(tab)) {
            paint_sidebar_row_hover(ctx, row, colors)?;
        }
        draw_icon_badge(
            ctx,
            page.gpu,
            page.stroke,
            entry_icon(entry),
            D2D_RECT_F {
                left: 18.0,
                top: top + 3.0,
                right: 38.0,
                bottom: top + 23.0,
            },
            colors,
            selected,
        )?;
        // 列尾：平常只有分辨同名列的灰字，滑過或有焦點時換成按鈕；需要處理的列前面一律有記號
        let mut right = row.right - 8.0;
        if actions {
            for (hit, rect) in row_actions(w, top, state.can_duplicate()) {
                right = right.min(rect.left - 4.0);
                // 高對比選中列的底色與焦點環同色：聚焦的按鈕改畫在視窗底色上，焦點環才看得見
                let fg = if colors.high_contrast && selected && action_focused(ui, &hit) {
                    let base = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: rect.left,
                            top: rect.top,
                            right: rect.right,
                            bottom: rect.bottom,
                        },
                        radiusX: 5.0,
                        radiusY: 5.0,
                    };
                    ctx.FillRoundedRectangle(&raw const base, &solid(ctx, colors.window_bg)?);
                    colors.text_primary
                } else {
                    fg
                };
                paint_row_action(page, &hit, rect, ui.hovered.as_ref() == Some(&hit), fg)?;
                hits.push(HitZone {
                    id: hit,
                    rect: D2D_RECT_F {
                        left: rect.left - 1.0,
                        top: rect.top,
                        right: rect.right + 1.0,
                        bottom: rect.bottom,
                    },
                });
            }
        } else if let Some(tag) = &label.tag {
            let tag_w = measure_ui_text(dwrite, tag, 11.0, 400).ceil() + 1.0;
            draw_ui_text(
                ctx,
                dwrite,
                tag,
                11.0,
                400,
                D2D_RECT_F {
                    left: right - tag_w,
                    top,
                    right,
                    bottom,
                },
                quiet,
                2,
            )?;
            right -= tag_w + 6.0;
        }
        if state.needs_mark() {
            let color = if selected && colors.high_contrast {
                fg
            } else {
                colors.danger_text
            };
            paint_attention_mark(page, right - 6.0, f32::midpoint(top, bottom), color)?;
            right -= 12.0 + 6.0;
        }
        draw_ui_text(
            ctx,
            dwrite,
            &label.name,
            13.0,
            if selected { 500 } else { 400 },
            D2D_RECT_F {
                left: ROW_TEXT_LEFT,
                top,
                right,
                bottom,
            },
            fg,
            0,
        )?;
    }
    // 只有一部分捲進清單的列：點擊範圍不蓋到清單外的控制項
    for mut hit in hits {
        hit.rect.top = hit.rect.top.max(page.clip.0);
        hit.rect.bottom = hit.rect.bottom.min(page.clip.1);
        if hit.rect.bottom > hit.rect.top {
            ui.hits.push(hit);
        }
    }
    Ok(())
}

/// 列上的圖示按鈕：複製為重疊的兩張、移除為圓圈減號。
unsafe fn paint_row_action(
    page: &SidebarPaint<'_>,
    hit: &HitId,
    rect: FocusRect,
    hovered: bool,
    fg: ColorRgba,
) -> Result<(), RenderError> {
    let (cx, cy) = (
        f32::midpoint(rect.left, rect.right),
        f32::midpoint(rect.top, rect.bottom),
    );
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if hovered {
            let bounds = D2D_RECT_F {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            };
            if page.colors.high_contrast {
                stroke_inset_rounded(page.ctx, bounds, 5.0, fg, 1.0)?;
            } else {
                let rr = D2D1_ROUNDED_RECT {
                    rect: bounds,
                    radiusX: 5.0,
                    radiusY: 5.0,
                };
                page.ctx
                    .FillRoundedRectangle(&raw const rr, &solid(page.ctx, page.colors.seg_track)?);
            }
        }
        if matches!(hit, HitId::SidebarDuplicate(_)) {
            return draw_vector_icon_on(
                page.ctx,
                page.gpu,
                page.stroke,
                "copy",
                D2D_RECT_F {
                    left: cx - 7.0,
                    top: cy - 7.0,
                    right: cx + 7.0,
                    bottom: cy + 7.0,
                },
                fg,
                IconSurface {
                    high_contrast: page.colors.high_contrast,
                    light_surface: false,
                },
            );
        }
        let brush = solid(page.ctx, fg)?;
        let circle = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: 6.0,
            radiusY: 6.0,
        };
        page.ctx
            .DrawEllipse(&raw const circle, &brush, 1.2, page.stroke);
        page.ctx.DrawLine(
            Vector2 { X: cx - 2.8, Y: cy },
            Vector2 { X: cx + 2.8, Y: cy },
            &brush,
            1.2,
            page.stroke,
        );
    }
    Ok(())
}

/// 提醒記號：圓圈驚嘆號（不只靠顏色；高對比也看得出來）。
unsafe fn paint_attention_mark(
    page: &SidebarPaint<'_>,
    cx: f32,
    cy: f32,
    color: ColorRgba,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let brush = solid(page.ctx, color)?;
        let circle = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy },
            radiusX: 5.5,
            radiusY: 5.5,
        };
        page.ctx
            .DrawEllipse(&raw const circle, &brush, 1.2, page.stroke);
        page.ctx.DrawLine(
            Vector2 { X: cx, Y: cy - 2.8 },
            Vector2 { X: cx, Y: cy + 0.6 },
            &brush,
            1.3,
            page.stroke,
        );
        let dot = D2D1_ELLIPSE {
            point: Vector2 { X: cx, Y: cy + 2.7 },
            radiusX: 0.8,
            radiusY: 0.8,
        };
        page.ctx.FillEllipse(&raw const dot, &brush);
    }
    Ok(())
}

/// 狀態說明的行高與最多行數。
const CAPTION_LINE_H: f32 = 17.0;
const CAPTION_LINES: f32 = 2.0;

/// 設定頁開頭狀態區的說明高度。
fn state_caption_height(page: &PageCtx<'_>, caption: &str) -> f32 {
    if caption.is_empty() {
        return 0.0;
    }
    let width = page.x1 - page.x0 - CARD_PAD * 2.0;
    let lines = (measure_ui_text(page.dwrite(), caption, 12.0, 400) / (width - 12.0))
        .ceil()
        .clamp(1.0, CAPTION_LINES);
    lines * CAPTION_LINE_H
}

/// 設定頁開頭狀態區的高度（與 [`paint_state_row`] 一致）。
pub fn state_row_height(page: &PageCtx<'_>, caption: &str) -> f32 {
    let caption_h = state_caption_height(page, caption);
    if caption_h > 0.0 {
        ROW_H + caption_h + 8.0
    } else {
        ROW_H
    }
}

/// 設定頁開頭：這一個小工具的狀態（左）與能做的事（右），說明在下一行。
///
/// # Safety
/// `page.ctx` 必須正在 `BeginDraw` 與 `EndDraw` 之間。
pub unsafe fn paint_state_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w: usize,
    y: f32,
    (state, caption): (InstanceState, &str),
) -> Result<(), RenderError> {
    // 由右到左
    let buttons: Vec<(HitId, &str, ButtonKind)> = match state {
        InstanceState::Hidden => vec![(HitId::WidgetShow(w), LABEL_SHOW, ButtonKind::Primary)],
        InstanceState::Paused => vec![
            (HitId::WidgetRemove(w), SHORT_REMOVE, ButtonKind::Normal),
            (HitId::RetryWidget(w), "載入", ButtonKind::Normal),
        ],
        // 說明文字會請使用者按「重新安裝…」：按鈕就在旁邊
        InstanceState::Failed => vec![
            (HitId::WidgetRemove(w), SHORT_REMOVE, ButtonKind::Normal),
            (
                HitId::ReinstallWidget(w),
                deskkit_common::ui_copy::LABEL_REINSTALL,
                if ui.busy_task.is_some() {
                    ButtonKind::Disabled
                } else {
                    ButtonKind::Normal
                },
            ),
            (HitId::RetryWidget(w), "重試", ButtonKind::Normal),
        ],
        InstanceState::Stacked | InstanceState::Attention | InstanceState::Shown => vec![
            (HitId::WidgetRemove(w), SHORT_REMOVE, ButtonKind::Normal),
            (
                HitId::WidgetDuplicate(w),
                SHORT_DUPLICATE,
                ButtonKind::Normal,
            ),
        ],
    };
    let mut right = page.x1 - CARD_PAD;
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        for (id, label, kind) in buttons {
            let disabled = matches!(kind, ButtonKind::Disabled);
            let hovered = !disabled && ui.hovered.as_ref() == Some(&id);
            let rect = page.button_right(right, y + 2.0, ROW_H, label, kind, hovered)?;
            right = rect.left - 8.0;
            if disabled {
                ui.inert_hits.push(HitZone { id, rect });
            } else {
                ui.hits.push(HitZone { id, rect });
            }
        }
        let colors = page.colors;
        page.row_label(
            y + 2.0,
            ROW_H,
            right - 4.0,
            state.label(),
            "",
            colors.text_secondary,
        )?;
        let caption_h = state_caption_height(page, caption);
        if caption_h > 0.0 {
            let color = match state {
                InstanceState::Failed | InstanceState::Attention => colors.danger_text,
                _ => colors.text_secondary,
            };
            draw_ui_paragraph_top(
                page.ctx,
                page.dwrite(),
                caption,
                12.0,
                D2D_RECT_F {
                    left: page.x0 + CARD_PAD,
                    top: y + ROW_H - 3.0,
                    right: page.x1 - CARD_PAD,
                    bottom: y + ROW_H - 3.0 + caption_h + 2.0,
                },
                color,
            )?;
        }
    }
    Ok(())
}

impl WindowRuntime<'_, '_> {
    /// 複製、移除與加入（側邊欄的列與設定頁開頭）；這些動作自行通知宿主並回報結果。
    pub(super) fn handle_instance_click(&mut self, _hwnd: HWND, hit: &HitId) {
        match *hit {
            HitId::SidebarDuplicate(w) | HitId::WidgetDuplicate(w) => {
                self.duplicate_instance(w, hit);
            }
            HitId::SidebarRemove(w) | HitId::WidgetRemove(w) => self.remove_instance(w, hit),
            HitId::WidgetShow(w) => self.show_instance(w),
            _ => {}
        }
    }

    /// 同一個按鈕連按兩下只算一次；要忽略這一下時回傳 `true`。
    pub(super) fn repeated_press(&mut self, hit: &HitId) -> bool {
        let now = Instant::now();
        let repeated = self
            .ui
            .last_instance_add
            .as_ref()
            .is_some_and(|(t, last)| last == hit && now.duration_since(*t) < REPEAT_GUARD);
        if !repeated {
            self.ui.last_instance_add = Some((now, hit.clone()));
        }
        repeated
    }

    /// 請宿主再放一個實例；回傳新實例的鍵。已達上限時說明並回傳 `None`（`status_banner` 已填）。
    pub(super) fn request_instance(
        &mut self,
        name: &str,
        add: ManagerInstanceAdd,
    ) -> Option<String> {
        let full = super::instance_count(&self.ui, &add.package)
            >= usize::from(deskkit_common::MAX_INSTANCES_PER_WIDGET);
        self.ui.status_banner = Some(if full {
            format!(
                "「{name}」已達上限（{} 個）",
                deskkit_common::MAX_INSTANCES_PER_WIDGET
            )
        } else {
            format!("無法加入「{name}」")
        });
        // 第一個實例停用時，它的位置算在上限內但仍空著：能不能沿用由宿主判斷
        let first_is_off = add.copy_of.is_none()
            && self.ui.widgets.iter().any(|e| {
                e.is_primary_instance() && !e.enabled && e.manifest.widget.id == add.package
            });
        if full && !first_is_off {
            return None;
        }
        let before: Vec<String> = self
            .ui
            .widgets
            .iter()
            .filter(|e| e.enabled)
            .map(|e| e.instance_key.clone())
            .collect();
        self.clear_all_undos();
        self.ui.add_instances.push(add);
        self.ui.animating = true;
        self.emit_live_change();
        // 清單重新整理後，桌面上多出來的那一個就是新實例
        self.ui
            .widgets
            .iter()
            .find(|e| e.enabled && !before.contains(&e.instance_key))
            .map(|e| e.instance_key.clone())
    }

    /// 回報放到桌面的結果：放得下時說 `done`，放不下時說原因；側邊欄捲到那一列。
    pub(super) fn report_placed(&mut self, key: &str, done: impl FnOnce(&str) -> String) {
        let Some(w) = self.ui.widgets.iter().position(|e| e.instance_key == key) else {
            return;
        };
        let entry = &self.ui.widgets[w];
        let name = row_name(entry);
        self.ui.status_banner = Some(match &entry.status_note {
            Some(note) => format!("「{name}」：{note}"),
            None => done(&name),
        });
        if self.ui.sidebar_view == SidebarView::OnDesktop {
            self.reveal_sidebar_row(w);
        }
    }

    fn duplicate_instance(&mut self, w: usize, hit: &HitId) {
        let Some(entry) = self.ui.widgets.get(w) else {
            return;
        };
        if !instance_state(&self.ui, entry).can_duplicate() || self.repeated_press(hit) {
            return;
        }
        let Some(entry) = self.ui.widgets.get(w) else {
            return;
        };
        let source = row_name(entry);
        let add = ManagerInstanceAdd {
            package: entry.manifest.widget.id.clone(),
            size: entry.selected_size,
            look: WidgetLook::default(),
            copy_of: Some(entry.instance_key.clone()),
        };
        if let Some(key) = self.request_instance(&source, add) {
            self.report_placed(&key, |name| format!("已複製「{name}」"));
        }
    }

    fn remove_instance(&mut self, w: usize, hit: &HitId) {
        let Some(entry) = self.ui.widgets.get_mut(w).filter(|e| e.enabled) else {
            return;
        };
        entry.enabled = false;
        if matches!(hit, HitId::SidebarRemove(_)) {
            // 在「桌面中」逐列移除：移到目前頁面的那一個時清單留在原處，不在游標底下換成類別
            let key = entry.instance_key.clone();
            if self.ui.sidebar_page.as_ref().is_some_and(|p| p.0 == key) {
                self.ui.sidebar_page = Some((key, false));
            }
        }
        // 鍵盤在列上的按鈕按下移除：那一列會消失，焦點移到接替它位置的列
        let next_row = matches!(hit, HitId::SidebarRemove(_))
            .then(|| self.neighbour_row(w))
            .flatten();
        let had_focus = row_has_focus(&self.ui, w);
        self.arm_instance_undo(w);
        self.ui.animating = true;
        self.emit_live_change();
        if had_focus {
            let tab = next_row
                .and_then(|key| self.ui.widgets.iter().position(|e| e.instance_key == key))
                .map_or(super::MANAGER_TAB_GALLERY, |i| MANAGER_FIRST_WIDGET_TAB + i);
            self.ui.focus.set(Some(format!("nav:{tab}")));
        }
    }

    /// 側邊欄中第 `w` 個小工具的下一列（最後一列時為上一列）的實例鍵。
    fn neighbour_row(&self, w: usize) -> Option<String> {
        let rows: Vec<usize> = self
            .ui
            .sidebar
            .rows
            .iter()
            .filter_map(|(row, _)| match row {
                gallery::SidebarRow::Widget(i) => Some(*i),
                gallery::SidebarRow::Category(_) | gallery::SidebarRow::Content(_) => None,
            })
            .collect();
        let at = rows.iter().position(|&i| i == w)?;
        let next = rows
            .get(at + 1)
            .or_else(|| at.checked_sub(1).and_then(|i| rows.get(i)))?;
        self.ui.widgets.get(*next).map(|e| e.instance_key.clone())
    }

    fn show_instance(&mut self, w: usize) {
        let Some(entry) = self.ui.widgets.get_mut(w).filter(|e| !e.enabled) else {
            return;
        };
        entry.enabled = true;
        let key = entry.instance_key.clone();
        self.clear_all_undos();
        self.ui.animating = true;
        self.emit_live_change();
        self.report_placed(&key, |name| format!("已加入「{name}」"));
    }
}

#[cfg(test)]
mod tests {
    use super::super::{HitId, ManagerUiState, a11y, tests::manager_input_stub};
    use super::*;
    use crate::focus::{TabDirection, next_tab_stop};

    /// 官方套件的每一種內容只有一個圖示：設定頁的圖塊、側邊欄與堆疊相同，套件清單用預設內容的圖示。
    #[test]
    fn every_content_has_one_name_and_icon_everywhere() {
        use deskkit_common::family::registry::{FAMILIES, modes_of_package};
        let mut seen = Vec::new();
        for family in FAMILIES {
            let dir = family.package_id.replace("com.deskkit.", "widget-");
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../widgets")
                .join(dir)
                .join("manifest.toml");
            let text = std::fs::read_to_string(path).expect("manifest");
            let mut entry = desktop_input().widgets.remove(0);
            entry.manifest = WidgetManifest::from_toml_str(&text).expect("valid manifest");
            entry.instance_key = format!("{}#2", family.package_id);
            let tiles = entry
                .manifest
                .config
                .iter()
                .find(|f| f.key == "mode")
                .map(|f| f.options.clone())
                .unwrap_or_default();
            let modes: Vec<_> = modes_of_package(family.package_id).collect();
            assert!(tiles.len() == modes.len() || (tiles.is_empty() && modes.len() == 1));
            for mode in &modes {
                entry
                    .config_values
                    .insert("mode".to_string(), mode.id.to_string());
                assert_eq!(entry_icon(&entry), mode.icon, "{}", mode.id);
                // 小工具庫、側邊欄與設定頁標題、設定頁的圖塊都是同一個名稱與圖示
                let value = (!tiles.is_empty()).then_some(mode.id);
                assert_eq!(content_icon(family.package_id, value), mode.icon);
                assert_eq!(content_name(&entry.manifest, value), mode.name);
                assert_eq!(row_name(&entry), mode.name);
                assert!(crate::icons::is_supported_icon(mode.icon), "{}", mode.icon);
                if let Some(tile) = tiles.iter().find(|o| o.value == mode.id) {
                    assert_eq!(tile.picture, format!("icon:{}", mode.icon), "{}", mode.id);
                    assert_eq!(tile.label, mode.name, "{}", mode.id);
                }
                seen.push(mode.icon);
            }
            assert!(tiles.iter().all(|o| modes.iter().any(|m| m.id == o.value)));
            assert_eq!(package_icon(family.package_id), modes[0].icon);
        }
        assert_eq!(seen.len(), 27);
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 27, "每種內容的圖示都不同");
    }

    /// 桌面上三個系統監測（第 1、2 個同模式同尺寸），另有一個不在桌面上的。
    fn desktop_input() -> super::super::ManagerCenterInput {
        let manifest = deskkit_common::WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.example.monitor"
name = "監測"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"
description = "電腦狀態"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000

[[config]]
key = "mode"
label = "顯示內容"
type = "choice"
default = "cpu"
options = [{ value = "cpu", label = "處理器" }, { value = "memory", label = "記憶體" }]
"#,
        )
        .expect("manifest");
        let entry = |index: u16, mode: &str, enabled: bool| ManagerWidgetEntry {
            instance_key: match index {
                1 => manifest.widget.id.clone(),
                n => format!("{}#{n}", manifest.widget.id),
            },
            instance_index: index,
            manifest: manifest.clone(),
            source: deskkit_common::package::PackageSource::Bundled,
            enabled,
            selected_size: WidgetSize::Medium4x2,
            config_values: [("mode".to_string(), mode.to_string())].into(),
            status_note: None,
            load_failed: false,
            safe_mode_paused: false,
            card_changed_settings: Vec::new(),
            content_tag: String::new(),
            tone_override: None,
            category_id: "system".to_string(),
            font_override: None,
        };
        let mut input = manager_input_stub();
        input.widgets = vec![
            entry(1, "cpu", true),
            entry(2, "cpu", true),
            entry(3, "memory", true),
            entry(4, "cpu", false),
        ];
        input
    }

    fn desktop() -> ManagerUiState {
        let input = desktop_input();
        let mut ui = ManagerUiState::from_input(&input, false, MANAGER_FIRST_WIDGET_TAB);
        ui.hits.push(HitZone {
            id: HitId::SidebarView(0),
            rect: D2D_RECT_F {
                left: 10.0,
                top: 136.0,
                right: 112.0,
                bottom: 158.0,
            },
        });
        a11y::refresh(&mut ui);
        ui
    }

    #[test]
    #[allow(clippy::panic)]
    fn page_of_a_widget_not_on_the_desktop_highlights_its_category() {
        use super::super::gallery::SidebarRow;
        use super::super::gallery_paint::highlighted_row;
        let input = desktop_input();
        // 第 4 個不在桌面上：側邊欄改列「小工具庫」並標出它的類別
        let mut ui = ManagerUiState::from_input(&input, false, MANAGER_FIRST_WIDGET_TAB + 3);
        a11y::refresh(&mut ui);
        assert_eq!(ui.sidebar_view, SidebarView::Library);
        let Some(SidebarRow::Category(category)) = highlighted_row(&ui) else {
            panic!("category");
        };
        assert_ne!(category, crate::manager_center::ia::SHELF_CATEGORY_ALL);
        let selected = |ui: &ManagerUiState| {
            ui.a11y_items
                .iter()
                .filter(|i| i.region == a11y::Region::SidebarList && i.selected == Some(true))
                .map(|i| i.hit.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(selected(&ui).len(), 1);
        // 使用者自己切回「桌面中」：不會又被切走
        ui.sidebar_view = SidebarView::OnDesktop;
        ui.rebuild_sidebar();
        assert_eq!(ui.sidebar_view, SidebarView::OnDesktop);
        ui.sidebar_view = SidebarView::Library;
        // 從頁面加入桌面：回到「桌面中」並選中它自己的列
        ui.widgets[3].enabled = true;
        ui.rebuild_sidebar();
        a11y::refresh(&mut ui);
        assert_eq!(ui.sidebar_view, SidebarView::OnDesktop);
        assert_eq!(
            selected(&ui),
            [Some(HitId::NavTab(MANAGER_FIRST_WIDGET_TAB + 3))]
        );
        assert_eq!(highlighted_row(&ui), None);
        // 一開始就在桌面上的：維持「桌面中」
        let ui = ManagerUiState::from_input(&input, false, MANAGER_FIRST_WIDGET_TAB);
        assert_eq!(ui.sidebar_view, SidebarView::OnDesktop);
    }

    /// 設定頁上方的大預覽用這一個實例自己的模式，不是同一小工具的另一個（或套件預設）。
    #[test]
    fn detail_preview_uses_the_mode_of_its_own_instance() {
        let input = desktop_input();
        let size = WidgetSize::Medium4x2;
        // 向宿主要求的「目前設定」縮圖：每個實例各一張，帶著自己的模式
        let requests = super::super::manager_thumbnail_requests(&input, 1.0);
        let asked: Vec<&str> = requests
            .iter()
            .filter(|r| r.shown == WidgetLook::default() && r.size == size)
            .map(|r| r.config_values["mode"].as_str())
            .collect();
        assert_eq!(asked, ["cpu", "cpu", "memory", "cpu"]);
        // 以模式名稱當成縮圖結果：每個設定頁查到的是自己的那一張
        let overlay = super::super::ManagerPreviewOverlay {
            thumbnails: requests
                .iter()
                .map(|r| super::super::ManagerPreviewThumbnail {
                    widget_id: r.widget_id.clone(),
                    size: r.size,
                    shown: r.shown.clone(),
                    result: Err(r.config_values["mode"].clone()),
                })
                .collect(),
            ..Default::default()
        };
        let mut ui = ManagerUiState::from_input(&input, false, MANAGER_FIRST_WIDGET_TAB);
        super::super::store_preview_thumbnails(&mut ui, &overlay);
        for (w, mode) in ["cpu", "cpu", "memory", "cpu"].into_iter().enumerate() {
            let key = super::super::gallery_paint::thumb_key(&ui, w, size, &WidgetLook::default())
                .expect("key");
            assert!(
                matches!(ui.thumbs.lookup(&key), gallery::ThumbLookup::Exact(gallery::ThumbState::Failed(m)) if m == mode),
                "{w}"
            );
        }
    }

    #[test]
    fn rows_are_told_apart_by_size_then_number_only_when_names_repeat() {
        let row = |name: &str, size| (name.to_string(), size);
        let tags = row_tags(&[
            row("記憶體", WidgetSize::Medium4x2),
            row("顯示卡", WidgetSize::Medium4x2),
            row("記憶體", WidgetSize::Small2x2),
            row("時鐘", WidgetSize::Small2x2),
            row("時鐘", WidgetSize::Small2x2),
            row("時鐘", WidgetSize::Large4x4),
        ]);
        let tags: Vec<Option<&str>> = tags.iter().map(Option::as_deref).collect();
        assert_eq!(
            tags,
            [
                Some("4×2"),
                None,
                Some("2×2"),
                Some("1"),
                Some("2"),
                Some("4×4")
            ]
        );
    }

    /// 內建模式的名稱在預設寬度下放得下：有記號與兩個按鈕（最擠）時也不截斷。
    #[test]
    fn official_names_fit_the_sidebar_beside_the_mark_and_buttons() {
        let buttons = row_actions(0, 0.0, true);
        let room = buttons[0].1.left - 4.0 - 18.0 - ROW_TEXT_LEFT;
        for variant in deskkit_common::family::registry::VARIANTS {
            let name = variant.name;
            // 13 DIP 的全形字寬 13；半形不會更寬
            let width: f32 = name.chars().map(|_| 13.0_f32).sum();
            assert!(width <= room, "{name}: {width} > {room}");
        }
    }

    #[test]
    fn tips_name_the_button_or_give_the_reason() {
        let mut ui = desktop();
        assert_eq!(row_tip(&ui), None);
        ui.hovered = Some(HitId::NavTab(MANAGER_FIRST_WIDGET_TAB + 1));
        assert_eq!(row_tip(&ui), None);
        ui.widgets[1].status_note = Some("桌面已無空位".to_string());
        assert_eq!(row_tip(&ui), Some((1, "桌面已無空位".to_string())));
        ui.hovered = Some(HitId::SidebarRemove(1));
        assert_eq!(row_tip(&ui), Some((1, "移除".to_string())));
    }

    #[test]
    fn row_buttons_stay_inside_the_row_and_do_not_overlap() {
        let both = row_actions(4, 200.0, true);
        assert_eq!(both[0].0, HitId::SidebarDuplicate(4));
        assert_eq!(both[1].0, HitId::SidebarRemove(4));
        assert!(both[0].1.right <= both[1].1.left);
        for (_, rect) in &both {
            assert!(rect.top >= 200.0 && rect.bottom <= 200.0 + SIDEBAR_ROW_H);
            assert!(rect.left > ROW_TEXT_LEFT && rect.right <= SIDEBAR_WIDTH_DIP - 10.0);
        }
        // 不能複製時「從桌面移除」留在同一個位置
        let remove_only = row_actions(4, 200.0, false);
        assert_eq!(remove_only, both[1..]);
    }

    #[test]
    fn stack_members_use_the_sidebar_names() {
        let mut input = desktop_input();
        let member = |key: &str| super::super::ManagerStackMember {
            key: key.to_string(),
            name: "宿主給的名稱".to_string(),
            available: true,
            reason: None,
        };
        input.stacks = vec![ManagerStackView {
            stack_id: "s".to_string(),
            members: [
                "com.example.monitor#3",
                "com.example.monitor#2",
                "com.example.gone",
            ]
            .map(member)
            .to_vec(),
            active: 0,
            auto_rotate: false,
        }];
        let names = |ui: &ManagerUiState| -> Vec<String> {
            ui.stacks[0]
                .members
                .iter()
                .map(|m| m.name.clone())
                .collect()
        };
        let mut ui = ManagerUiState::from_input(&input, false, MANAGER_FIRST_WIDGET_TAB);
        assert_eq!(names(&ui), ["記憶體", "處理器 2", "宿主給的名稱"]);
        // 換了模式：名稱跟著換
        ui.widgets[2]
            .config_values
            .insert("mode".to_string(), "cpu".to_string());
        ui.rebuild_sidebar();
        assert_eq!(names(&ui), ["處理器 3", "處理器 2", "宿主給的名稱"]);
    }

    #[test]
    fn identical_instances_are_told_apart_by_name() {
        let ui = desktop();
        let names: Vec<&str> = ui
            .a11y_items
            .iter()
            .filter(|i| matches!(i.hit, Some(HitId::NavTab(t)) if t >= MANAGER_FIRST_WIDGET_TAB))
            .map(|i| i.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "處理器 1，監測，中型 4×2",
                "處理器 2，監測，中型 4×2",
                "記憶體，監測，中型 4×2"
            ]
        );
        // 每一列都有兩個按鈕，名稱說明是哪一個
        let remove = ui
            .a11y_items
            .iter()
            .find(|i| i.hit == Some(HitId::SidebarRemove(1)))
            .expect("remove");
        assert_eq!(remove.name, "從桌面移除：處理器 2，監測，中型 4×2");
        assert_eq!(remove.help, "20 秒內可以復原");
    }

    #[test]
    fn tab_goes_from_the_row_to_its_buttons_only() {
        let mut ui = desktop();
        let row = format!("nav:{}", MANAGER_FIRST_WIDGET_TAB + 1);
        let mut order = Vec::new();
        ui.focus.set(Some(row.clone()));
        a11y::refresh(&mut ui);
        for _ in 0..4 {
            let items = a11y::focus_items(&ui.a11y_items);
            let next = next_tab_stop(&items, ui.focus.current.as_ref(), TabDirection::Forward);
            order.push(next.clone().unwrap_or_default());
            ui.focus.set(next);
            a11y::refresh(&mut ui);
        }
        // 離開那一列之後，整個清單又只有一個停駐點（目前頁面的列）
        assert_eq!(
            order,
            [
                "w1:row:duplicate",
                "w1:row:remove",
                "sidebar:view:0",
                "nav:3"
            ]
        );
        assert!(row_actions_visible(&ui, 1) == ui.focus.visible && !row_has_focus(&ui, 1));
    }

    #[test]
    fn buttons_show_on_hover_and_keyboard_focus() {
        let mut ui = desktop();
        assert!(!row_actions_visible(&ui, 0));
        // 滑鼠點過的列有焦點但沒有焦點環：不顯示
        ui.focus
            .set(Some(format!("nav:{MANAGER_FIRST_WIDGET_TAB}")));
        ui.focus.visible = false;
        assert!(!row_actions_visible(&ui, 0));
        ui.focus.visible = true;
        assert!(row_actions_visible(&ui, 0) && !row_actions_visible(&ui, 1));
        assert_eq!(row_tip(&ui), None);
        ui.focus.visible = false;
        ui.hovered = Some(HitId::SidebarDuplicate(1));
        assert!(row_actions_visible(&ui, 1));
        assert_eq!(row_tip(&ui), Some((1, "複製".to_string())));
    }

    #[test]
    fn states_follow_the_host_and_only_shown_ones_can_be_copied() {
        let mut ui = desktop();
        let state = |ui: &ManagerUiState, w: usize| instance_state(ui, &ui.widgets[w]);
        assert_eq!(state(&ui, 0), InstanceState::Shown);
        assert_eq!(state(&ui, 3), InstanceState::Hidden);
        ui.widgets[0].status_note = Some("桌面已無空位".to_string());
        assert_eq!(state(&ui, 0), InstanceState::Attention);
        ui.stacks = vec![super::super::ManagerStackView {
            stack_id: "s".to_string(),
            members: vec![super::super::ManagerStackMember {
                key: ui.widgets[0].instance_key.clone(),
                name: "監測".to_string(),
                available: true,
                reason: None,
            }],
            active: 0,
            auto_rotate: false,
        }];
        assert_eq!(state(&ui, 0), InstanceState::Stacked);
        ui.widgets[1].load_failed = true;
        ui.widgets[1].status_note = Some("檔案損毀".to_string());
        assert_eq!(state(&ui, 1), InstanceState::Failed);
        ui.widgets[2].safe_mode_paused = true;
        assert_eq!(state(&ui, 2), InstanceState::Paused);
        assert!(InstanceState::Stacked.can_duplicate());
        for s in [
            InstanceState::Hidden,
            InstanceState::Paused,
            InstanceState::Failed,
        ] {
            assert!(!s.can_duplicate());
        }
        // 暫停的列只有「從桌面移除」
        a11y::refresh(&mut ui);
        assert!(
            !ui.a11y_items
                .iter()
                .any(|i| i.hit == Some(HitId::SidebarDuplicate(2)))
        );
    }
}
