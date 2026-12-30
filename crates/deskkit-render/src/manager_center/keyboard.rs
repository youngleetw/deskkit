//! 管理中心的鍵盤操作：Tab／Shift+Tab、方向鍵、Space／Enter、Esc、Home／End、PageUp／PageDown。
//!
//! 焦點的計算全部交給純邏輯的 [`crate::focus`]；這裡只把按鍵對應到動作、啟動控制項並把焦點捲入可視範圍。
//! 同一套動作也供 UI Automation 的要求（Invoke／Toggle／Select／SetFocus／Scroll）使用。

#![forbid(unsafe_code)]

use std::time::Instant;

use windows::Win32::Foundation::HWND;

use super::a11y::{
    A11yItem, Region, Role, SCROLL_MARGIN_DIP, focus_items, region_viewport,
    scroll_delta_into_view, tile_in_adjacent_row,
};
use super::{HitId, WindowRuntime, compute_max_content_scroll, compute_max_sidebar_scroll};
use crate::focus::{TabDirection, group_edge, next_tab_stop, step_in_group};

/// 與鍵盤操作有關的按鍵（由視窗程序把虛擬鍵碼轉換而來）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKey {
    /// Tab（`shift` = Shift+Tab）
    Tab {
        /// 是否按住 Shift
        shift: bool,
    },
    /// ←／↑
    Previous,
    /// →／↓
    Next,
    /// ↑（同意面板內捲動權限清單用）
    Up,
    /// ↓
    Down,
    /// Home
    Home,
    /// End
    End,
    /// `PageUp`
    PageUp,
    /// `PageDown`
    PageDown,
    /// Space（按住不放的自動重複不再觸發）
    Space,
    /// Enter
    Enter,
    /// Esc
    Escape,
}

/// 捲動要求。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScrollRequest {
    /// 相對捲動（DIP，正值往下）
    By(f32),
    /// 捲到指定百分比（0～100）
    ToPercent(f32),
}

/// 可捲動的區域。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollTarget {
    /// 右側內容
    Content,
    /// 側邊欄小工具清單
    Sidebar,
    /// 同意面板的權限清單
    Consent,
}

impl WindowRuntime<'_, '_> {
    /// 焦點位於色調滑桿時，以方向鍵／Home／End／`PageUp`／`PageDown` 微調數值。
    ///
    /// 方向鍵與翻頁鍵走純記憶體 `TonePreview`（30 Hz 長按零磁碟 I/O），放開按鍵（`WM_KEYUP`）或焦點移開時統一落盤一次。
    fn try_slider_nav_key(&mut self, hwnd: HWND, key: NavKey) -> bool {
        let Some(HitId::ToneSlider(target, kind)) = self.focused_item().and_then(|i| i.hit.clone())
        else {
            return false;
        };
        match key {
            NavKey::Previous | NavKey::Down => {
                self.step_tone_slider_preview(hwnd, target, kind, -5);
            }
            NavKey::Next | NavKey::Up => self.step_tone_slider_preview(hwnd, target, kind, 5),
            NavKey::PageUp => self.step_tone_slider_preview(hwnd, target, kind, 15),
            NavKey::PageDown => self.step_tone_slider_preview(hwnd, target, kind, -15),
            NavKey::Home => self.set_tone_slider_ratio(hwnd, target, kind, 0.0),
            NavKey::End => self.set_tone_slider_ratio(hwnd, target, kind, 1.0),
            _ => return false,
        }
        true
    }

    /// 下拉選單的按鍵：開啟中時全部由選單處理；未開啟時，焦點在下拉按鈕上按 ↑／↓ 會開啟選單。
    fn handle_menu_key(&mut self, hwnd: HWND, key: NavKey, repeat: bool) -> bool {
        let Some(menu) = self.ui.menu.as_mut() else {
            let combo = self
                .focused_item()
                .filter(|i| i.role == Role::ComboBox && i.enabled)
                .map(|i| i.key.clone());
            return match combo {
                Some(combo) if matches!(key, NavKey::Up | NavKey::Down) => {
                    self.ui.focus.visible = true;
                    self.activate(hwnd, &combo);
                    true
                }
                _ => false,
            };
        };
        match key {
            NavKey::Up => menu.step(-1),
            NavKey::Down => menu.step(1),
            NavKey::Home => menu.edge(false),
            NavKey::End => menu.edge(true),
            NavKey::PageUp => menu.page(false),
            NavKey::PageDown => menu.page(true),
            // 直向清單沒有左右
            NavKey::Previous | NavKey::Next => {}
            NavKey::Escape | NavKey::Tab { .. } => {
                self.ui.close_menu();
                self.ui.focus.visible = true;
            }
            NavKey::Space | NavKey::Enter => {
                // 按住不放：開啟選單的那次按鍵不會接著選定項目
                if !repeat {
                    let highlighted = menu.highlighted;
                    self.ui.focus.visible = true;
                    if let Some(index) = highlighted {
                        self.pick_menu_item(hwnd, index);
                    }
                }
                return true;
            }
        }
        self.ui.sync_menu_focus();
        self.after_input(hwnd);
        true
    }

    /// 選單開啟中輸入文字：移到開頭符合的項目。
    pub(super) fn menu_type_ahead(&mut self, hwnd: HWND, ch: char) {
        let found = self
            .ui
            .menu
            .as_mut()
            .is_some_and(|m| m.type_ahead(ch, Instant::now()));
        if found {
            self.ui.sync_menu_focus();
            self.after_input(hwnd);
        }
    }

    /// 游標移到選單的另一個項目：反白跟著移動（與鍵盤共用同一個反白）。
    pub(super) fn hover_menu_item(&mut self, hovered: Option<&HitId>) {
        if hovered == self.ui.hovered.as_ref() {
            return;
        }
        if let (Some(HitId::MenuItem(index)), Some(menu)) = (hovered, self.ui.menu.as_mut()) {
            if menu.highlight(*index, false) {
                self.ui.sync_menu_focus();
            }
        }
    }

    /// 選單開啟中的滾輪：在選單內捲動選單；在選單外則關閉選單，並由呼叫端照常捲動頁面（回傳 `false`）。
    pub(super) fn wheel_over_menu(&mut self, x: f32, y: f32, delta: f32) -> bool {
        let Some(menu) = self.ui.menu.as_mut() else {
            return false;
        };
        if menu.bounds().is_some_and(|b| b.contains(x, y)) {
            menu.scroll_by(delta);
            return true;
        }
        self.ui.close_menu();
        false
    }

    /// 處理一個按鍵；有處理時回傳 `true`。
    #[allow(clippy::too_many_lines)]
    pub(super) fn handle_nav_key(&mut self, hwnd: HWND, key: NavKey, repeat: bool) -> bool {
        if self.handle_menu_key(hwnd, key, repeat) {
            return true;
        }
        if self.try_slider_nav_key(hwnd, key) {
            return true;
        }
        if self.try_fold_key(hwnd, key) {
            return true;
        }
        let consent_open = self.ui.consent.is_some();
        match key {
            NavKey::Escape => {
                if self.ui.inline_edit.is_some() {
                    // 列內編輯進行中按 Esc 優先取消編輯，不關閉整個管理中心（P1-2）
                    self.cancel_inline_edit(hwnd);
                    self.after_input(hwnd);
                } else if consent_open {
                    self.close_consent(false);
                    self.after_input(hwnd);
                } else if self.ui.scenes.sheet.is_some() {
                    // 匯入工作表：Esc = 取消
                    self.close_import_sheet(super::ManagerImportChoice::Cancel);
                    self.after_input(hwnd);
                } else if self.ui.info_popover.take().is_some() {
                    // 「關於」面板：Esc 只關閉面板
                    self.after_input(hwnd);
                } else if self.escape_accounts(hwnd)
                    || self.escape_home(hwnd)
                    || self.escape_list(hwnd)
                {
                    self.after_input(hwnd);
                } else {
                    self.request_close(hwnd, true);
                }
                true
            }
            NavKey::Tab { shift } => {
                let direction = if shift {
                    TabDirection::Backward
                } else {
                    TabDirection::Forward
                };
                let items = focus_items(&self.ui.a11y_items);
                let next = next_tab_stop(&items, self.ui.focus.current.as_ref(), direction);
                self.move_focus(hwnd, next);
                true
            }
            NavKey::Previous | NavKey::Next | NavKey::Up | NavKey::Down => {
                let (delta, step_dip) = if matches!(key, NavKey::Previous | NavKey::Up) {
                    (-1, -40.0)
                } else {
                    (1, 40.0)
                };
                let items = focus_items(&self.ui.a11y_items);
                let stepped = self.ui.focus.current.as_ref().and_then(|k| {
                    // 排成好幾列的圖磚：上下鍵移到上一列或下一列
                    let across = matches!(key, NavKey::Up | NavKey::Down)
                        .then(|| tile_in_adjacent_row(&self.ui.a11y_items, k, delta > 0))
                        .flatten();
                    across.or_else(|| step_in_group(&items, k, delta))
                });
                if let Some(next) = stepped {
                    self.move_focus(hwnd, Some(next));
                } else if consent_open && matches!(key, NavKey::Up | NavKey::Down) {
                    self.scroll(hwnd, ScrollTarget::Consent, ScrollRequest::By(step_dip));
                }
                true
            }
            NavKey::Home | NavKey::End => {
                let last = key == NavKey::End;
                let items = focus_items(&self.ui.a11y_items);
                let edge = self
                    .ui
                    .focus
                    .current
                    .as_ref()
                    .and_then(|k| group_edge(&items, k, last));
                if let Some(edge) = edge {
                    self.move_focus(hwnd, Some(edge));
                } else {
                    let target = self.page_scroll_target();
                    let percent = if last { 100.0 } else { 0.0 };
                    self.scroll(hwnd, target, ScrollRequest::ToPercent(percent));
                }
                true
            }
            NavKey::PageUp | NavKey::PageDown => {
                let sign = if key == NavKey::PageUp { -1.0 } else { 1.0 };
                let target = self.page_scroll_target();
                let page = match target {
                    ScrollTarget::Consent => self.ui.consent_list_view.max(40.0) - 20.0,
                    ScrollTarget::Sidebar => (self.ui.sidebar_list_view_h() - 40.0).max(40.0),
                    ScrollTarget::Content => (self.ui.window_height_dip - 80.0).max(80.0),
                };
                self.scroll(hwnd, target, ScrollRequest::By(sign * page));
                true
            }
            NavKey::Space | NavKey::Enter => {
                if repeat && key == NavKey::Space {
                    return true;
                }
                let Some(current) = self.ui.focus.current.clone() else {
                    return false;
                };
                self.ui.focus.visible = true;
                self.activate(hwnd, &current);
                true
            }
        }
    }

    /// 焦點在小工具庫的列或側邊欄的類別上：→ 展開、← 收合（與檔案總管的樹相同）。
    fn try_fold_key(&mut self, hwnd: HWND, key: NavKey) -> bool {
        let open = match key {
            NavKey::Next => true,
            NavKey::Previous => false,
            _ => return false,
        };
        let Some(item) = self.focused_item().filter(|i| i.expanded == Some(!open)) else {
            return false;
        };
        let hit = match &item.hit {
            Some(HitId::ShelfCategory(id)) => HitId::ShelfTree(id.clone()),
            Some(hit @ HitId::ShelfFold(..)) => hit.clone(),
            _ => return false,
        };
        self.ui.focus.visible = true;
        self.handle_click(hwnd, hit);
        self.after_input(hwnd);
        true
    }

    /// PageUp／PageDown 與 Home／End 捲動的區域：同意面板開啟時是權限清單；焦點在側邊欄清單時是側邊欄；否則是內容。
    fn page_scroll_target(&self) -> ScrollTarget {
        if self.ui.consent.is_some() {
            return ScrollTarget::Consent;
        }
        let in_sidebar = self
            .focused_item()
            .is_some_and(|i| matches!(i.region, Region::SidebarList | Region::Sidebar));
        if in_sidebar {
            ScrollTarget::Sidebar
        } else {
            ScrollTarget::Content
        }
    }

    fn focused_item(&self) -> Option<&A11yItem> {
        let key = self.ui.focus.current.as_deref()?;
        self.ui.a11y_items.iter().find(|i| i.key == key)
    }

    /// 以鍵盤（或輔助技術）把焦點移到 `key`：顯示焦點環、捲入可視範圍並重繪。
    pub(super) fn move_focus(&mut self, hwnd: HWND, key: Option<String>) {
        if key.is_none() {
            return;
        }
        self.flush_slider_dirty();
        if let Some(menu) = self.ui.menu.as_mut() {
            // 輔助技術把焦點移到選單項目：反白它；移到其他控制項：關閉選單
            if key.as_deref().is_some_and(|k| menu.highlight_key(k)) {
                self.ui.sync_menu_focus();
                self.after_input(hwnd);
                return;
            }
            self.ui.close_menu();
        }
        self.ui.focus.set(key);
        self.ui.focus.visible = true;
        self.scroll_focus_into_view();
        self.after_input(hwnd);
    }

    /// 把目前焦點項目捲入可視範圍（上下各留一點距離）。
    pub(super) fn scroll_focus_into_view(&mut self) {
        let Some(item) = self.focused_item() else {
            return;
        };
        let (rect, region) = (item.rect, item.region);
        let gallery_top = self
            .ui
            .list_clip_top
            .max(super::gallery_paint::GALLERY_LIST_TOP);
        let mut viewport = region_viewport(
            region,
            gallery_top,
            self.ui.window_width_dip,
            self.ui.window_height_dip,
        );
        if region == Region::Content && self.ui.active_tab != super::MANAGER_TAB_GALLERY {
            // 捲動後上緣是標題列
            viewport.top = super::TITLE_BAR_H;
        }
        let delta = scroll_delta_into_view(rect, viewport, SCROLL_MARGIN_DIP);
        if delta.abs() < 0.5 {
            return;
        }
        match region {
            Region::Content | Region::GalleryList => {
                let max = compute_max_content_scroll(&self.ui);
                let next = (self.ui.content_scroll.current + delta).clamp(0.0, max);
                self.ui.content_scroll.set(next);
            }
            Region::SidebarList => {
                let max = compute_max_sidebar_scroll(&self.ui);
                let next = (self.ui.sidebar_scroll.current + delta).clamp(0.0, max);
                self.ui.sidebar_scroll.set(next);
            }
            Region::Chrome | Region::Sidebar | Region::Dialog | Region::Menu => return,
        }
        // 減少動態：鍵盤移動焦點時直接捲到位（途中才關掉動畫時由 `step_animations` 收尾）
        self.ui.keyboard_scrolling = true;
        if deskkit_common::system_prefs::reduce_motion() {
            self.ui.content_scroll.snap();
            self.ui.sidebar_scroll.snap();
        }
        self.ui.animating = true;
    }

    /// 捲動指定區域。
    pub(super) fn scroll(&mut self, hwnd: HWND, target: ScrollTarget, request: ScrollRequest) {
        match target {
            ScrollTarget::Consent => {
                let max = self.ui.consent_scroll_max;
                let next = match request {
                    ScrollRequest::By(d) => self.ui.consent_scroll + d,
                    ScrollRequest::ToPercent(p) => max * p / 100.0,
                };
                self.ui.consent_scroll = next.clamp(0.0, max);
            }
            ScrollTarget::Content | ScrollTarget::Sidebar => {
                self.ui.close_menu();
                let (spring, max) = if target == ScrollTarget::Content {
                    let max = compute_max_content_scroll(&self.ui);
                    (&mut self.ui.content_scroll, max)
                } else {
                    let max = compute_max_sidebar_scroll(&self.ui);
                    (&mut self.ui.sidebar_scroll, max)
                };
                let next = match request {
                    ScrollRequest::By(d) => spring.target + d,
                    ScrollRequest::ToPercent(p) => max * p / 100.0,
                };
                spring.set(next.clamp(0.0, max));
                self.ui.animating = true;
            }
        }
        self.after_input(hwnd);
    }

    /// 啟動 `key` 對應的控制項（與滑鼠點擊同一條路徑）：開關切換、按鈕觸發、分段選取、側邊欄切頁。
    /// 停用或已不存在的項目不做任何事。
    pub(super) fn activate(&mut self, hwnd: HWND, key: &str) {
        let Some(item) = self.ui.a11y_items.iter().find(|i| i.key == key) else {
            return;
        };
        if !item.enabled {
            return;
        }
        let Some(hit) = item.hit.clone() else {
            return;
        };
        let role = item.role;
        let in_menu = matches!(hit, HitId::MenuItem(_));
        if !in_menu && self.ui.menu.as_ref().is_some_and(|m| m.anchor != hit) {
            // 輔助技術啟動選單以外的控制項：先關閉選單（啟動錨點本身則由它自己關閉）
            self.ui.close_menu();
        }
        if let (Role::ListItem, HitId::NavTab(tab)) = (role, &hit) {
            // 「已安裝」清單的列：進入該小工具的設定頁後，焦點移到側邊欄對應的分頁（內容已換頁）
            let tab = *tab;
            self.handle_click(hwnd, hit);
            self.ui.focus.set(Some(format!("nav:{tab}")));
            self.scroll_focus_into_view();
            self.after_input(hwnd);
            return;
        }
        self.handle_click(hwnd, hit);
    }

    /// 輸入處理後重新同步焦點清單並重繪。
    pub(super) fn after_input(&mut self, hwnd: HWND) {
        self.ui.last_frame = Instant::now();
        self.redraw(hwnd);
    }

    /// 滑鼠按下：隱藏焦點環，焦點移到按下的控制項（之後按 Tab 從這裡繼續）。
    pub(super) fn focus_from_pointer(&mut self, x: f32, y: f32) {
        self.ui.focus.visible = false;
        let hit = self
            .ui
            .a11y_items
            .iter()
            .rev()
            .find(|i| i.focusable && i.enabled && i.bounds.contains(x, y))
            .map(|i| i.key.clone());
        if hit.is_some() {
            self.ui.focus.set(hit);
        }
    }
}
