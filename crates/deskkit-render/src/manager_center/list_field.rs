//! 清單設定（`presentation = "list"`）：只列出已有的項目，右上角一個「＋ 新增」。
//!
//! - 可開啟的項目（`link`）一項一列：圖示、名稱、灰色的目標，右側「⋯」可編輯、上移、下移、移除。
//! - 標籤與代號（`tag`、`symbol`）排成一排膠囊：「×」移除；點膠囊選中它，標題列「＋ 新增」
//!   左邊的「‹」「›」就能前後移動，連按時按鍵不會跑掉。
//! - 城市（`city`）同樣排成膠囊，但「＋ 新增」打開的是城市選單，不必打字。
//! - 新增與編輯都在清單裡就地輸入；規則與存檔格式見 [`deskkit_common::config_list`]。
//!
//! 只有一個原生輸入欄：在欄位之間移動時，前一欄的內容先收回 [`ListEdit`]。

#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use deskkit_common::cities;
use deskkit_common::config_list::{self, ConfigListSpec, ListItemKind};
use deskkit_common::launcher::{self, TargetKind};
use deskkit_common::{ConfigPresentation, ThemeMode, WidgetConfigField, ui_copy};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;

use super::dropdown::{self, MenuEntry, MenuItem, MenuKind, MenuOwner, MenuPopover};
use super::{
    ButtonKind, CAPTION_LINE_H, CARD_PAD, CONTROL_H, HitId, HitZone, InlineEditState,
    MANAGER_FIRST_WIDGET_TAB, ManagerUiState, ManagerWidgetEntry, PageCtx, PendingModal,
    UNDO_REMOVAL_WINDOW, WindowRuntime, a11y, button_width, clear_expired_undo_banner,
    draw_ui_paragraph_top, draw_ui_text, draw_vector_icon_on, field_visible_when, gallery_paint,
    inline_field, measure_paragraph_lines, measure_ui_text, search_field, solid,
    stroke_inset_rounded,
};
use crate::RenderError;
use crate::focus::FocusRect;
use crate::icons::IconSurface;

/// 一列項目的高度與左側圖示磚的邊長。
const ITEM_H: f32 = 44.0;
const TILE: f32 = 26.0;
/// 「⋯」按鈕的寬度。
const MORE_W: f32 = 30.0;
/// 膠囊的高度、間距、左側留白與「×」的寬度。
const CHIP_H: f32 = 28.0;
const CHIP_GAP: f32 = 8.0;
const CHIP_PAD: f32 = 11.0;
const CHIP_X_W: f32 = 26.0;
/// 輸入欄位一列的高度、輸入框高度與標題欄寬度。
const FIELD_H: f32 = 38.0;
const FIELD_BOX_H: f32 = 30.0;
const FIELD_LABEL_W: f32 = 48.0;
/// 「‹」「›」按鍵的寬度與間距。
const MOVE_W: f32 = 28.0;
const MOVE_GAP: f32 = 6.0;
/// 清單主體與卡片下緣的距離。
const BODY_PAD: f32 = 12.0;

/// 剛移除、可一鍵復原的一項；同一份清單再有變動就不再提供。
#[derive(Debug, Clone)]
pub(super) struct PendingListUndo {
    instance_key: String,
    field: String,
    index: usize,
    item: String,
    /// 顯示的名稱
    pub(super) name: String,
    pub(super) origin_tab: usize,
    pub(super) left_origin: bool,
    pub(super) until: Instant,
}

impl PendingListUndo {
    /// 重新整理後頁面可能換了位置：還留在原頁時跟著換。
    pub(super) const fn rebase(mut self, tab: usize) -> Self {
        if !self.left_origin {
            self.origin_tab = tab;
        }
        self
    }
}

/// 輸入中的欄位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListInput {
    /// 名稱（只有可開啟的項目有）
    Name,
    /// 目標、代號或文字
    Text,
}

impl ListInput {
    /// 列內編輯的鍵（冒號不會出現在小工具設定的鍵名）。
    const fn edit_key(self) -> &'static str {
        match self {
            Self::Name => "list:name",
            Self::Text => "list:text",
        }
    }
}

/// 清單設定的控制項。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ListHit {
    /// 「＋ 新增」
    Add,
    /// 第 n 項：列尾的「⋯」開啟選單，膠囊則是選中它
    More(usize),
    /// 把選中的膠囊往前（`false`）或往後（`true`）移一格
    Move(bool),
    /// 第 n 個膠囊的「×」
    Remove(usize),
    /// 輸入欄
    Input(ListInput),
    /// 「選擇檔案…」
    BrowseFile,
    /// 「選擇資料夾…」
    BrowseFolder,
    /// 「加入」或「儲存」
    Save,
    /// 「取消」
    Cancel,
}

/// 選中的膠囊。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ListPick {
    instance_key: String,
    field: String,
    index: usize,
}

/// 進行中的新增或編輯。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ListEdit {
    instance_key: String,
    /// 清單欄位的鍵
    field: String,
    /// 正在編輯第幾項；`None` 為新增
    index: Option<usize>,
    name: String,
    text: String,
    message: Option<&'static str>,
}

impl ListEdit {
    const fn draft(&self, input: ListInput) -> &String {
        match input {
            ListInput::Name => &self.name,
            ListInput::Text => &self.text,
        }
    }
}

/// 清單主體的一個部分；位置相對於主體左上角。
#[derive(Debug, Clone, PartialEq)]
enum Part {
    Item(usize, f32),
    /// `(第幾項, 左, 上, 寬)`
    Chip(usize, f32, f32, f32),
    Empty(f32),
    Form(f32),
}

/// 清單主體的版面：高度與繪製由同一份結果決定。
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ListLayout {
    parts: Vec<Part>,
    /// 標題列以下的高度
    pub height: f32,
    /// 標題列右側（「＋ 新增」或「已達上限」）的寬度
    pub action_w: f32,
}

/// 是清單設定時的細節；清單以外的欄位為 `None`。
pub(super) fn spec_of(field: &WidgetConfigField) -> Option<ConfigListSpec> {
    (field.presentation == Some(ConfigPresentation::List))
        .then(|| field.list.clone().unwrap_or_default())
}

/// 列內編輯是否屬於清單的輸入欄；是的話回傳哪一欄。
pub(super) fn edit_input(edit: &InlineEditState) -> Option<ListInput> {
    [ListInput::Name, ListInput::Text]
        .into_iter()
        .find(|input| input.edit_key() == edit.key)
}

/// 輸入欄下方還要看得到的高度（其餘欄位與按鈕），開始輸入時一併捲入畫面。
pub(super) fn room_below(edit: &InlineEditState) -> f32 {
    match edit_input(edit) {
        Some(ListInput::Text) => FIELD_H * 2.0 + 10.0,
        Some(ListInput::Name) => FIELD_H + 6.0,
        None => 0.0,
    }
}

/// 找到第 `w_idx` 個小工具的清單欄位。
fn list_field<'a>(
    entry: &'a ManagerWidgetEntry,
    key: &str,
) -> Option<(&'a WidgetConfigField, ConfigListSpec)> {
    let field = entry.manifest.config.iter().find(|f| f.key == key)?;
    Some((field, spec_of(field)?))
}

/// 第 `w_idx` 個小工具的清單項目。
fn items_of(ui: &ManagerUiState, w_idx: usize, key: &str) -> Option<(ListItemKind, Vec<String>)> {
    let entry = ui.widgets.get(w_idx)?;
    let (field, spec) = list_field(entry, key)?;
    let items = config_list::read_items(field, &spec, &entry.config_values);
    Some((spec.item, items))
}

fn is_city_list(ui: &ManagerUiState, w_idx: usize, key: &str) -> bool {
    items_of(ui, w_idx, key).is_some_and(|(kind, _)| kind == ListItemKind::City)
}

/// 這個欄位進行中的新增或編輯。
fn edit_of<'a>(ui: &'a ManagerUiState, w_idx: usize, key: &str) -> Option<&'a ListEdit> {
    let entry = ui.widgets.get(w_idx)?;
    ui.list_edit
        .as_ref()
        .filter(|e| e.instance_key == entry.instance_key && e.field == key)
}

/// 這個欄位選中了第幾個膠囊（共 `count` 個；只有一個時不能移動）。
fn picked(ui: &ManagerUiState, w_idx: usize, key: &str, count: usize) -> Option<usize> {
    let entry = ui.widgets.get(w_idx)?;
    let pick = ui.list_pick.as_ref()?;
    let here = pick.instance_key == entry.instance_key && pick.field == key;
    (here && count > 1 && pick.index < count).then_some(pick.index)
}

/// 進行中的輸入是否已不在頁面上（欄位的條件不再成立，或小工具不見了）。
pub(super) fn edit_hidden(ui: &ManagerUiState) -> bool {
    ui.list_edit.as_ref().is_none_or(|edit| {
        !ui.widgets
            .iter()
            .filter(|w| w.instance_key == edit.instance_key)
            .any(|w| {
                list_field(w, &edit.field)
                    .is_some_and(|(f, _)| field_visible_when(&w.manifest, &w.config_values, f))
            })
    })
}

/// 項目顯示的名稱與第二行；第二項為「第二行是錯誤說明」。
fn item_text(kind: ListItemKind, raw: &str) -> (String, String, bool) {
    let error = config_list::stored_item_error(kind, raw);
    if kind == ListItemKind::Symbol {
        if let Some(name) = config_list::index_name(raw) {
            return (name.to_string(), raw.to_string(), false);
        }
    }
    if let Some(city) = cities::find(raw).filter(|_| kind == ListItemKind::City) {
        return (city.label.to_string(), String::new(), false);
    }
    if kind != ListItemKind::Link {
        return (
            raw.to_string(),
            error.unwrap_or_default().to_string(),
            error.is_some(),
        );
    }
    if let Some(Ok(entry)) = launcher::parse_entry(raw) {
        return (entry.label, entry.target, false);
    }
    let (label, target) = launcher::split_entry(raw);
    (
        label.unwrap_or(target).to_string(),
        error.unwrap_or_default().to_string(),
        true,
    )
}

/// 「＋ 新增」的城市選單：依地區分組，已經在清單裡的不再列出。
fn build_city_menu(ui: &ManagerUiState, w_idx: usize, key: &str) -> Option<MenuPopover> {
    let (_, items) = items_of(ui, w_idx, key)?;
    let mut entries = Vec::new();
    for (region, all) in cities::REGIONS {
        let left: Vec<MenuEntry> = all
            .iter()
            .filter(|city| items.iter().all(|item| item != city.id))
            .map(|city| MenuEntry::Item(MenuItem::new(city.id, city.label)))
            .collect();
        if left.is_empty() {
            continue;
        }
        if !entries.is_empty() {
            entries.push(MenuEntry::Separator);
        }
        // 地區名稱：看得到但不能選
        entries.push(MenuEntry::Item(MenuItem {
            disabled: true,
            ..MenuItem::new(format!("region:{region}"), region)
        }));
        entries.extend(left);
    }
    Some(MenuPopover::new(
        MenuOwner::ListAdd(w_idx, key.to_string()),
        HitId::List(w_idx, key.to_string(), ListHit::Add),
        "新增城市",
        MenuKind::Commands,
        entries,
    ))
}

/// 一列（可開啟的項目）的選單。
fn build_menu(ui: &ManagerUiState, w_idx: usize, key: &str, index: usize) -> Option<MenuPopover> {
    let (kind, items) = items_of(ui, w_idx, key)?;
    let (name, _, _) = item_text(kind, items.get(index)?);
    let entries = vec![
        MenuEntry::Item(MenuItem::new("edit", "編輯…")),
        MenuEntry::Item(MenuItem {
            disabled: index == 0,
            ..MenuItem::new("up", "上移")
        }),
        MenuEntry::Item(MenuItem {
            disabled: index + 1 >= items.len(),
            ..MenuItem::new("down", "下移")
        }),
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem {
            destructive: true,
            ..MenuItem::new("remove", "移除")
        }),
    ];
    Some(MenuPopover::new(
        MenuOwner::ListItem(w_idx, key.to_string(), index),
        HitId::List(w_idx, key.to_string(), ListHit::More(index)),
        name,
        MenuKind::Commands,
        entries,
    ))
}

// ── 操作 ─────────────────────────────────────────────────────────────────────

impl WindowRuntime<'_, '_> {
    /// 清單設定的點擊；清單內容改變時回傳 `true`。
    pub(super) fn handle_list_click(
        &mut self,
        hwnd: HWND,
        w_idx: usize,
        key: &str,
        hit: &ListHit,
    ) -> bool {
        match hit {
            ListHit::Add if is_city_list(&self.ui, w_idx, key) => {
                if !self.ui.close_menu() {
                    if let Some(menu) = build_city_menu(&self.ui, w_idx, key) {
                        self.open_menu(hwnd, menu);
                    }
                }
            }
            ListHit::Add => self.open_list_form(hwnd, w_idx, key, None),
            ListHit::More(index) if !is_link_list(&self.ui, w_idx, key) => {
                self.ui.close_menu();
                toggle_pick(&mut self.ui, w_idx, key, *index);
            }
            ListHit::Move(forward) => {
                let count = items_of(&self.ui, w_idx, key).map_or(0, |(_, items)| items.len());
                let Some(index) = picked(&self.ui, w_idx, key, count) else {
                    return false;
                };
                let action = if *forward { "down" } else { "up" };
                if !self.edit_list(hwnd, (w_idx, key, index), action) {
                    return false;
                }
                let index = if *forward { index + 1 } else { index - 1 };
                if let Some(pick) = self.ui.list_pick.as_mut() {
                    pick.index = index;
                }
                // 焦點留在按下的那個鍵，可以連按
                self.focus_list(w_idx, key, hit.clone());
                return true;
            }
            ListHit::More(index) => {
                // 再按一次同一個控制項：關閉
                if !self.ui.close_menu() {
                    if let Some(menu) = build_menu(&self.ui, w_idx, key, *index) {
                        self.open_menu(hwnd, menu);
                    }
                }
            }
            ListHit::Remove(index) => {
                return self.edit_list(hwnd, (w_idx, key, *index), "remove");
            }
            ListHit::Input(input) => self.open_list_input(hwnd, *input),
            ListHit::BrowseFile | ListHit::BrowseFolder => {
                self.stash_list_draft();
                self.pending_modal = Some(PendingModal::PickListTarget {
                    folder: *hit == ListHit::BrowseFolder,
                });
            }
            ListHit::Save => return self.submit_list_item(hwnd),
            ListHit::Cancel => self.close_list_form(hwnd),
        }
        false
    }

    /// 「＋ 新增」的選單選定的項目：加到清單最後。
    pub(super) fn list_add_picked(&mut self, hwnd: HWND, w_idx: usize, key: &str, id: &str) {
        if self.add_picked(w_idx, key, id) {
            self.emit_live_change();
        }
        self.after_input(hwnd);
    }

    fn add_picked(&mut self, w_idx: usize, key: &str, id: &str) -> bool {
        let Some((kind, mut items)) = items_of(&self.ui, w_idx, key) else {
            return false;
        };
        let Ok(item) = config_list::check_item(kind, &items, "", id) else {
            return false;
        };
        items.push(item);
        self.store_list(w_idx, key, &items);
        let full = self
            .ui
            .widgets
            .get(w_idx)
            .and_then(|entry| list_field(entry, key))
            .is_some_and(|(_, spec)| items.len() >= spec.max_items);
        // 加滿後沒有「＋ 新增」：焦點放在剛加入的項目
        let focus = if full {
            ListHit::More(items.len() - 1)
        } else {
            ListHit::Add
        };
        self.focus_list(w_idx, key, focus);
        true
    }

    /// 選單選定的動作。
    pub(super) fn list_menu_picked(
        &mut self,
        hwnd: HWND,
        (w_idx, key, index): (usize, &str, usize),
        action: &str,
    ) {
        if action == "edit" {
            self.open_list_form(hwnd, w_idx, key, Some(index));
        } else if self.edit_list(hwnd, (w_idx, key, index), action) {
            self.emit_live_change();
        }
        self.after_input(hwnd);
    }

    /// 移動或移除一項並把焦點放到合適的地方；內容改變時回傳 `true`。
    fn edit_list(
        &mut self,
        hwnd: HWND,
        (w_idx, key, index): (usize, &str, usize),
        action: &str,
    ) -> bool {
        let Some((kind, mut items)) = items_of(&self.ui, w_idx, key) else {
            return false;
        };
        if index >= items.len() {
            return false;
        }
        let removed = (action == "remove").then(|| items[index].clone());
        let focus = match action {
            "up" if index > 0 => {
                items.swap(index, index - 1);
                ListHit::More(index - 1)
            }
            "down" if index + 1 < items.len() => {
                items.swap(index, index + 1);
                ListHit::More(index + 1)
            }
            "remove" => {
                self.ui.list_pick = None;
                items.remove(index);
                match items.len() {
                    0 => ListHit::Add,
                    left => ListHit::More(index.min(left - 1)),
                }
            }
            _ => return false,
        };
        // 編輯中的那一項可能換了位置：收起輸入欄，不會存到別的項目上
        self.close_list_form(hwnd);
        self.store_list(w_idx, key, &items);
        self.focus_list(w_idx, key, focus);
        if let Some(item) = removed {
            self.clear_all_undos();
            arm_undo(&mut self.ui, w_idx, key, index, kind, item);
        }
        true
    }

    /// 把剛移除的一項放回原來的位置；內容改變時回傳 `true`。
    pub(super) fn undo_list_item(&mut self, hwnd: HWND) -> bool {
        let Some(undo) = self.ui.undo_list.take() else {
            return false;
        };
        clear_expired_undo_banner(&mut self.ui);
        let found = self
            .ui
            .widgets
            .iter()
            .position(|w| w.instance_key == undo.instance_key);
        let Some(w_idx) = found else {
            return false;
        };
        let Some((_, mut items)) = items_of(&self.ui, w_idx, &undo.field) else {
            return false;
        };
        let index = undo.index.min(items.len());
        items.insert(index, undo.item);
        self.close_list_form(hwnd);
        self.store_list(w_idx, &undo.field, &items);
        self.focus_list(w_idx, &undo.field, ListHit::More(index));
        self.ui.status_banner = Some(format!("已復原「{}」", undo.name));
        true
    }

    fn store_list(&mut self, w_idx: usize, key: &str, items: &[String]) {
        let Some(entry) = self.ui.widgets.get_mut(w_idx) else {
            return;
        };
        let Some((field, spec)) = list_field(entry, key) else {
            return;
        };
        let written = config_list::write_items(field, &spec, items);
        entry.config_values.extend(written);
        if self.ui.undo_list.take().is_some() {
            clear_expired_undo_banner(&mut self.ui);
        }
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        self.ui
            .config_dirty_widgets
            .insert(entry.instance_key.clone());
        self.ui.animating = true;
    }

    fn focus_list(&mut self, w_idx: usize, key: &str, hit: ListHit) {
        let hit = HitId::List(w_idx, key.to_string(), hit);
        self.ui.focus.set(Some(a11y::hit_key(&hit)));
    }

    /// 在清單裡開啟輸入欄位：`index` 為要編輯的項目，`None` 為新增。
    fn open_list_form(&mut self, hwnd: HWND, w_idx: usize, key: &str, index: Option<usize>) {
        self.cancel_inline_edit(hwnd);
        let Some(edit) = new_edit(&self.ui, w_idx, key, index) else {
            return;
        };
        self.ui.list_edit = Some(edit);
        // 必填的目標在前，先輸入它
        self.open_list_input(hwnd, ListInput::Text);
    }

    /// 進行中的輸入屬於第幾個小工具、哪個欄位。
    fn list_target(&self) -> Option<(usize, String)> {
        let edit = self.ui.list_edit.as_ref()?;
        let w_idx = self
            .ui
            .widgets
            .iter()
            .position(|w| w.instance_key == edit.instance_key)?;
        Some((w_idx, edit.field.clone()))
    }

    /// 在指定的欄位顯示原生輸入欄。
    fn open_list_input(&mut self, hwnd: HWND, input: ListInput) {
        self.stash_list_draft();
        let Some((w_idx, key)) = self.list_target() else {
            return;
        };
        let Some(kind) = items_of(&self.ui, w_idx, &key).map(|(kind, _)| kind) else {
            return;
        };
        let Some(draft) = self.ui.list_edit.as_ref().map(|e| e.draft(input).clone()) else {
            return;
        };
        let edit = inline_edit(w_idx, input, draft);
        let hint = match (input, &self.ui.list_edit) {
            (ListInput::Name, Some(form)) => name_hint(form),
            _ => placeholder(kind, input).to_string(),
        };
        self.begin_inline_edit(hwnd, edit, input_label(kind, input), &hint);
    }

    /// 把輸入中的內容收回（換欄位、送出與失去輸入欄之前）。
    pub(super) fn stash_list_draft(&mut self) {
        let Some(edit) = self.ui.inline_edit.as_ref() else {
            return;
        };
        let Some(input) = edit_input(edit) else {
            return;
        };
        let text = self
            .inline_field
            .as_ref()
            .map_or_else(|| edit.draft.clone(), inline_field::InlineTextField::text);
        if let Some(form) = self.ui.list_edit.as_mut() {
            match input {
                ListInput::Name => form.name = text,
                ListInput::Text => form.text = text,
            }
        }
    }

    /// 在輸入欄按 Tab：先走完輸入欄，再到旁邊的按鈕。
    pub(super) fn tab_list_input(&mut self, hwnd: HWND, input: ListInput, backward: bool) {
        self.stash_list_draft();
        let Some((w_idx, key)) = self.list_target() else {
            return;
        };
        let two_inputs =
            items_of(&self.ui, w_idx, &key).is_some_and(|(kind, _)| kind == ListItemKind::Link);
        match (input, backward) {
            (ListInput::Text, false) if two_inputs => self.open_list_input(hwnd, ListInput::Name),
            (ListInput::Name, true) => self.open_list_input(hwnd, ListInput::Text),
            _ => {
                search_field::focus_window(hwnd);
                self.focus_list(w_idx, &key, ListHit::Input(input));
                self.handle_nav_key(hwnd, super::NavKey::Tab { shift: backward }, false);
            }
        }
    }

    /// 「加入」、「儲存」或在輸入欄按 Enter：檢查內容並寫入清單；成功時回傳 `true`。
    pub(super) fn submit_list_item(&mut self, hwnd: HWND) -> bool {
        self.stash_list_draft();
        let Some((w_idx, key)) = self.list_target() else {
            return false;
        };
        let Some((kind, mut items)) = items_of(&self.ui, w_idx, &key) else {
            return false;
        };
        let Some(edit) = self.ui.list_edit.as_mut() else {
            return false;
        };
        let index = edit.index.filter(|i| *i < items.len());
        let mut others = items.clone();
        if let Some(i) = index {
            others.remove(i);
        }
        match config_list::check_item(kind, &others, &edit.name, &edit.text) {
            Ok(item) => {
                if let Some(slot) = index.and_then(|i| items.get_mut(i)) {
                    *slot = item;
                } else {
                    items.push(item);
                }
                self.close_list_form(hwnd);
                self.store_list(w_idx, &key, &items);
                true
            }
            Err(message) => {
                edit.message = Some(message);
                self.open_list_input(hwnd, ListInput::Text);
                false
            }
        }
    }

    /// 收起輸入欄位（沒有送出的內容不保留），焦點回到開啟它的控制項。
    pub(super) fn close_list_form(&mut self, hwnd: HWND) {
        let target = self.list_target();
        let index = self.ui.list_edit.take().and_then(|e| e.index);
        if self.ui.inline_edit.as_ref().and_then(edit_input).is_some() {
            self.cancel_inline_edit(hwnd);
        }
        if let Some((w_idx, key)) = target {
            self.focus_list(w_idx, &key, index.map_or(ListHit::Add, ListHit::More));
        }
    }

    /// Esc：收起輸入欄位，或取消選中的膠囊；都沒有時回傳 `false`。
    pub(super) fn escape_list(&mut self, hwnd: HWND) -> bool {
        if self.ui.list_edit.is_some() {
            self.close_list_form(hwnd);
            return true;
        }
        self.ui.list_pick.take().is_some()
    }

    /// 檔案或資料夾選擇器關閉後：填入選到的路徑，回到目標欄。
    pub(super) fn list_target_picked(&mut self, hwnd: HWND, picked: Option<&Path>) {
        if let (Some(path), Some(edit)) = (picked, self.ui.list_edit.as_mut()) {
            edit.text = path.to_string_lossy().into_owned();
            edit.message = None;
            // 輸入欄裡還是舊內容：不要收回來蓋掉剛選的路徑
            self.ui.inline_edit = None;
        }
        self.open_list_input(hwnd, ListInput::Text);
    }
}

fn is_link_list(ui: &ManagerUiState, w_idx: usize, key: &str) -> bool {
    items_of(ui, w_idx, key).is_none_or(|(kind, _)| kind == ListItemKind::Link)
}

/// 選中第 `index` 個膠囊；已經選中時取消。
fn toggle_pick(ui: &mut ManagerUiState, w_idx: usize, key: &str, index: usize) {
    let Some(entry) = ui.widgets.get(w_idx) else {
        return;
    };
    let pick = ListPick {
        instance_key: entry.instance_key.clone(),
        field: key.to_string(),
        index,
    };
    ui.list_pick = if ui.list_pick.as_ref() == Some(&pick) {
        None
    } else {
        Some(pick)
    };
}

/// 移除之後提供與其他移除相同的浮動「復原」。
fn arm_undo(
    ui: &mut ManagerUiState,
    w_idx: usize,
    key: &str,
    index: usize,
    kind: ListItemKind,
    item: String,
) {
    let Some(entry) = ui.widgets.get(w_idx) else {
        return;
    };
    let instance_key = entry.instance_key.clone();
    let name = item_text(kind, &item).0;
    ui.status_banner = Some(format!("已移除「{name}」"));
    ui.undo_banner = ui.status_banner.clone();
    ui.undo_list = Some(PendingListUndo {
        instance_key,
        field: key.to_string(),
        index,
        item,
        name,
        origin_tab: ui.active_tab,
        left_origin: false,
        until: Instant::now() + UNDO_REMOVAL_WINDOW,
    });
}

/// 開啟表單時的內容：編輯時帶入現有的名稱與目標。
fn new_edit(
    ui: &ManagerUiState,
    w_idx: usize,
    key: &str,
    index: Option<usize>,
) -> Option<ListEdit> {
    let (kind, items) = items_of(ui, w_idx, key)?;
    let raw = index.and_then(|i| items.get(i)).map_or("", String::as_str);
    let (name, text) = if kind == ListItemKind::Link {
        launcher::split_entry(raw)
    } else {
        (None, raw)
    };
    Some(ListEdit {
        instance_key: ui.widgets.get(w_idx)?.instance_key.clone(),
        field: key.to_string(),
        index,
        name: name.unwrap_or_default().to_string(),
        text: text.to_string(),
        message: None,
    })
}

/// 名稱欄空著時的提示：目標已經填好就寫出會用的名稱，看得出只是提示、不是填好的內容。
fn name_hint(edit: &ListEdit) -> String {
    let target = edit.text.trim();
    launcher::parse_entry(target)
        .and_then(Result::ok)
        .filter(|_| !target.contains(launcher::LABEL_SEPARATOR))
        .map_or_else(
            || "可留空，會自動命名".to_string(),
            |entry| format!("自動：{}", entry.label),
        )
}

fn inline_edit(w_idx: usize, input: ListInput, draft: String) -> InlineEditState {
    InlineEditState {
        w_idx,
        key: input.edit_key().to_string(),
        sensitive: false,
        revealed: false,
        draft,
        field_rect: None,
        scene: None,
    }
}

const fn input_label(kind: ListItemKind, input: ListInput) -> &'static str {
    match (kind, input) {
        (_, ListInput::Name) => "名稱",
        (ListItemKind::Link, ListInput::Text) => "目標",
        (ListItemKind::Symbol, ListInput::Text) => "代號",
        (ListItemKind::Tag | ListItemKind::City, ListInput::Text) => "內容",
    }
}

const fn placeholder(kind: ListItemKind, input: ListInput) -> &'static str {
    match (kind, input) {
        // 由 `name_hint` 依目標決定
        (_, ListInput::Name) => "",
        (ListItemKind::Link, ListInput::Text) => "網址、App、資料夾或檔案",
        (ListItemKind::Symbol, ListInput::Text) => "輸入一個代號",
        (ListItemKind::Tag | ListItemKind::City, ListInput::Text) => "輸入一個項目",
    }
}

// ── 版面 ─────────────────────────────────────────────────────────────────────

/// 清單欄位的版面；不是清單欄位時為 `None`。
#[allow(clippy::cast_precision_loss)]
pub(super) fn layout(
    page: &PageCtx<'_>,
    ui: &ManagerUiState,
    w_idx: usize,
    values: &BTreeMap<String, String>,
    field: &WidgetConfigField,
) -> Option<ListLayout> {
    let spec = spec_of(field)?;
    let items = config_list::read_items(field, &spec, values);
    let edit = edit_of(ui, w_idx, &field.key);
    let inner = page.x1 - page.x0 - CARD_PAD * 2.0;
    let mut parts = Vec::new();
    let mut y = 0.0;
    let form_h = edit.map_or(0.0, |e| form_height(page, spec.item, e));
    if spec.item == ListItemKind::Link {
        for i in 0..items.len() {
            // 編輯中的那一列換成輸入欄位
            if edit.is_some_and(|e| e.index == Some(i)) {
                parts.push(Part::Form(y));
                y += form_h;
            } else {
                parts.push(Part::Item(i, y));
                y += ITEM_H;
            }
        }
    } else if !items.is_empty() {
        let mut x = 0.0;
        for (i, item) in items.iter().enumerate() {
            let name = item_text(spec.item, item).0;
            let text_w = measure_ui_text(page.dwrite(), &name, 13.0, 400).ceil() + 1.0;
            let w = (CHIP_PAD + text_w + CHIP_X_W).min(inner);
            if x > 0.0 && x + w > inner {
                x = 0.0;
                y += CHIP_H + CHIP_GAP;
            }
            parts.push(Part::Chip(i, x, y, w));
            x += w + CHIP_GAP;
        }
        y += CHIP_H;
        if edit.is_none() {
            y += BODY_PAD;
        }
    }
    let adding = edit.is_some_and(|e| e.index.is_none_or(|i| i >= items.len()));
    if adding {
        parts.push(Part::Form(y));
        y += form_h;
    } else if items.is_empty() {
        parts.push(Part::Empty(y));
        y += 24.0 + BODY_PAD;
    }
    // 膠囊可以移動時一律留出「‹」「›」的位置，選中時版面不變
    let moves = spec.item != ListItemKind::Link && items.len() > 1;
    let moves_w = if moves {
        MOVE_W * 2.0 + MOVE_GAP * 2.0
    } else {
        0.0
    };
    let action_w = if edit.is_some() {
        0.0
    } else if items.len() >= spec.max_items {
        measure_ui_text(page.dwrite(), ui_copy::LIST_FULL, 12.0, 400) + 2.0 + moves_w
    } else {
        button_width(page.dwrite(), ui_copy::LIST_ADD) + moves_w
    };
    Some(ListLayout {
        parts,
        height: y,
        action_w,
    })
}

fn message_height(page: &PageCtx<'_>, edit: &ListEdit) -> f32 {
    let width = page.x1 - page.x0 - CARD_PAD * 2.0;
    #[allow(clippy::cast_precision_loss)]
    edit.message.map_or(0.0, |text| {
        measure_paragraph_lines(page.dwrite(), text, 12.0, width) as f32 * CAPTION_LINE_H + 2.0
    })
}

fn form_height(page: &PageCtx<'_>, kind: ListItemKind, edit: &ListEdit) -> f32 {
    let rows = if kind == ListItemKind::Link { 3.0 } else { 1.0 };
    6.0 + FIELD_H * rows + message_height(page, edit) + 8.0
}

// ── 繪製 ─────────────────────────────────────────────────────────────────────

const fn to_focus(r: D2D_RECT_F) -> FocusRect {
    FocusRect::new(r.left, r.top, r.right, r.bottom)
}

/// 畫清單：標題列右側的「＋ 新增」與標題列下方的主體（標題由呼叫端繪製）。
///
/// `head` 為標題列的 `(上緣, 高度)`。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
pub(super) unsafe fn paint(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    field: &WidgetConfigField,
    layout: &ListLayout,
    head: (f32, f32),
) -> Result<(), RenderError> {
    let Some((kind, items)) = items_of(ui, w_idx, &field.key) else {
        return Ok(());
    };
    let Some(spec) = spec_of(field) else {
        return Ok(());
    };
    let colors = page.colors;
    let left = page.x0 + CARD_PAD;
    let right = page.x1 - CARD_PAD;
    let edit = edit_of(ui, w_idx, &field.key).cloned();
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if edit.is_none() && items.len() >= spec.max_items {
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                ui_copy::LIST_FULL,
                12.0,
                400,
                D2D_RECT_F {
                    left: right - layout.action_w,
                    top: head.0,
                    right,
                    bottom: head.0 + head.1,
                },
                colors.text_secondary,
                2,
            )?;
        } else if edit.is_none() {
            let id = HitId::List(w_idx, field.key.clone(), ListHit::Add);
            let hovered = ui.hovered.as_ref() == Some(&id);
            let rect = page.button_right(
                right,
                head.0,
                head.1,
                ui_copy::LIST_ADD,
                ButtonKind::Normal,
                hovered,
            )?;
            ui.hits.push(HitZone { id, rect });
        }
        if let Some(index) = picked(ui, w_idx, &field.key, items.len()).filter(|_| edit.is_none()) {
            let x = right - layout.action_w;
            let y = head.0 + (head.1 - CONTROL_H) * 0.5;
            paint_moves(page, ui, (w_idx, &field.key), (index, items.len()), (x, y))?;
        }
        let top = head.0 + head.1;
        for part in &layout.parts {
            match part {
                Part::Item(i, y) => {
                    page.divider(top + y)?;
                    paint_item(page, ui, (w_idx, &field.key), &items, *i, top + y)?;
                }
                Part::Chip(i, x, y, w) => {
                    let rect = D2D_RECT_F {
                        left: left + x,
                        top: top + y,
                        right: left + x + w,
                        bottom: top + y + CHIP_H,
                    };
                    if let Some(item) = items.get(*i) {
                        paint_chip(page, ui, (w_idx, &field.key), (kind, item), *i, rect)?;
                    }
                }
                Part::Empty(y) => {
                    let rect = D2D_RECT_F {
                        left,
                        top: top + y,
                        right,
                        bottom: top + y + 24.0,
                    };
                    draw_ui_text(
                        page.ctx,
                        page.dwrite(),
                        spec.empty_text(),
                        13.0,
                        400,
                        rect,
                        colors.text_secondary,
                        0,
                    )?;
                    ui.info_zones.push(a11y::InfoZone {
                        key: format!("w{w_idx}:list:{}:empty", field.key),
                        name: spec.empty_text().to_string(),
                        help: String::new(),
                        rect: to_focus(rect),
                        live: false,
                    });
                }
                Part::Form(y) => {
                    if let Some(edit) = &edit {
                        if kind == ListItemKind::Link {
                            page.divider(top + y)?;
                        }
                        paint_form(page, ui, (w_idx, &field.key), kind, edit, top + y)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// 「‹」「›」：把選中的膠囊往前、往後移一格；到底時變淡。
unsafe fn paint_moves(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    (w_idx, key): (usize, &str),
    (index, count): (usize, usize),
    (x, y): (f32, f32),
) -> Result<(), RenderError> {
    let colors = page.colors;
    for (forward, icon, works) in [
        (false, "chevron_left", index > 0),
        (true, "chevron_right", index + 1 < count),
    ] {
        let left = if forward { x + MOVE_W + MOVE_GAP } else { x };
        let rect = D2D_RECT_F {
            left,
            top: y,
            right: left + MOVE_W,
            bottom: y + CONTROL_H,
        };
        let id = HitId::List(w_idx, key.to_string(), ListHit::Move(forward));
        let hovered = works && ui.hovered.as_ref() == Some(&id);
        let (cx, cy) = (left + MOVE_W * 0.5, y + CONTROL_H * 0.5);
        let ink = if works {
            colors.text_primary
        } else {
            colors.disabled_text
        };
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            paint_plate(page, rect, dropdown::BUTTON_RADIUS, hovered)?;
            let _ = draw_vector_icon_on(
                page.ctx,
                page.gpu,
                page.stroke,
                icon,
                D2D_RECT_F {
                    left: cx - 6.0,
                    top: cy - 6.0,
                    right: cx + 6.0,
                    bottom: cy + 6.0,
                },
                ink,
                IconSurface {
                    high_contrast: colors.high_contrast,
                    light_surface: matches!(ui.theme, ThemeMode::Light),
                },
            );
        }
        ui.hits.push(HitZone { id, rect });
    }
    Ok(())
}

/// 圓角底色（懸停、選單開啟中）；高對比加上外框。
unsafe fn paint_plate(
    page: &PageCtx<'_>,
    rect: D2D_RECT_F,
    radius: f32,
    active: bool,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    };
    let fill = if active {
        colors.control_hover
    } else {
        colors.control_bg
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        page.ctx
            .FillRoundedRectangle(&raw const rr, &solid(page.ctx, fill)?);
        stroke_inset_rounded(page.ctx, rect, radius, colors.control_border, 1.0)
    }
}

/// 項目左側的圖示：與卡片上沒有真實圖示時相同（名稱的字母，或資料夾、信封）。
unsafe fn paint_item_tile(
    page: &PageCtx<'_>,
    theme: ThemeMode,
    items: &[String],
    index: usize,
    rect: D2D_RECT_F,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let labels: Vec<String> = items
        .iter()
        .map(|raw| item_text(ListItemKind::Link, raw).0)
        .collect();
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let entry = items.get(index).and_then(|raw| launcher::parse_entry(raw));
    let kind = entry.and_then(Result::ok).map(|e| e.kind);
    let icon = match kind {
        Some(TargetKind::Folder) => Some("folder"),
        Some(TargetKind::Mail) => Some("envelope"),
        _ => None,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        paint_plate(page, rect, 7.0, false)?;
        if let Some(icon) = icon {
            let glyph = D2D_RECT_F {
                left: rect.left + 5.0,
                top: rect.top + 5.0,
                right: rect.right - 5.0,
                bottom: rect.bottom - 5.0,
            };
            let _ = draw_vector_icon_on(
                page.ctx,
                page.gpu,
                page.stroke,
                icon,
                glyph,
                colors.text_primary,
                IconSurface {
                    high_contrast: colors.high_contrast,
                    light_surface: matches!(theme, ThemeMode::Light),
                },
            );
            return Ok(());
        }
        // 打不開的項目以驚嘆號表示，原因寫在名稱下方
        let text = if kind.is_none() {
            "!".to_string()
        } else {
            let letters = launcher::monograms(&refs);
            letters.get(index).cloned().unwrap_or_default()
        };
        let size = if text.chars().count() > 1 { 11.0 } else { 13.0 };
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &text,
            size,
            600,
            rect,
            colors.text_primary,
            1,
        )
    }
}

unsafe fn paint_item(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    (w_idx, key): (usize, &str),
    items: &[String],
    index: usize,
    y: f32,
) -> Result<(), RenderError> {
    let Some(raw) = items.get(index) else {
        return Ok(());
    };
    let colors = page.colors;
    let mid = y + ITEM_H * 0.5;
    let left = page.x0 + CARD_PAD;
    let (name, detail, failed) = item_text(ListItemKind::Link, raw);
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let tile = D2D_RECT_F {
            left,
            top: mid - TILE * 0.5,
            right: left + TILE,
            bottom: mid + TILE * 0.5,
        };
        paint_item_tile(page, ui.theme, items, index, tile)?;
        let right = page.x1 - CARD_PAD;
        let more = D2D_RECT_F {
            left: right - MORE_W + 6.0,
            top: mid - CONTROL_H * 0.5,
            right: right + 6.0,
            bottom: mid + CONTROL_H * 0.5,
        };
        let id = HitId::List(w_idx, key.to_string(), ListHit::More(index));
        let open = ui.menu.as_ref().is_some_and(|m| m.anchor == id);
        if open || ui.hovered.as_ref() == Some(&id) {
            paint_plate(page, more, dropdown::BUTTON_RADIUS, true)?;
        }
        let cx = f32::midpoint(more.left, more.right);
        let _ = draw_vector_icon_on(
            page.ctx,
            page.gpu,
            page.stroke,
            "more",
            D2D_RECT_F {
                left: cx - 8.0,
                top: mid - 8.0,
                right: cx + 8.0,
                bottom: mid + 8.0,
            },
            colors.text_primary,
            IconSurface {
                high_contrast: colors.high_contrast,
                light_surface: matches!(ui.theme, ThemeMode::Light),
            },
        );
        ui.hits.push(HitZone { id, rect: more });
        let text = D2D_RECT_F {
            left: tile.right + 10.0,
            top: mid - 18.0,
            right: more.left - 10.0,
            bottom: mid,
        };
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &name,
            13.0,
            500,
            text,
            colors.text_primary,
            0,
        )?;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &detail,
            11.0,
            400,
            D2D_RECT_F {
                top: mid + 1.0,
                bottom: mid + 17.0,
                ..text
            },
            if failed {
                colors.danger_text
            } else {
                colors.text_secondary
            },
            0,
        )?;
        ui.info_zones.push(a11y::InfoZone {
            key: format!("w{w_idx}:list:{key}:item{index}"),
            name,
            help: detail,
            rect: FocusRect::new(left, y + 4.0, text.right, y + ITEM_H - 4.0),
            live: false,
        });
    }
    Ok(())
}

unsafe fn paint_chip(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    (w_idx, key): (usize, &str),
    (kind, item): (ListItemKind, &str),
    index: usize,
    rect: D2D_RECT_F,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let radius = CHIP_H * 0.5;
    let body = HitId::List(w_idx, key.to_string(), ListHit::More(index));
    let remove = HitId::List(w_idx, key.to_string(), ListHit::Remove(index));
    let count = items_of(ui, w_idx, key).map_or(0, |(_, items)| items.len());
    let chosen = picked(ui, w_idx, key, count) == Some(index);
    let failed = config_list::stored_item_error(kind, item).is_some();
    let cross = D2D_RECT_F {
        left: rect.right - CHIP_X_W,
        ..rect
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        paint_plate(
            page,
            rect,
            radius,
            chosen || ui.hovered.as_ref() == Some(&body),
        )?;
        if chosen {
            stroke_inset_rounded(page.ctx, rect, radius, colors.accent_ui, 1.5)?;
        }
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &item_text(kind, item).0,
            13.0,
            400,
            D2D_RECT_F {
                left: rect.left + CHIP_PAD,
                right: cross.left + 1.0,
                ..rect
            },
            if failed {
                colors.danger_text
            } else {
                colors.text_primary
            },
            0,
        )?;
        let on = ui.hovered.as_ref() == Some(&remove);
        let ink = solid(
            page.ctx,
            if on {
                colors.text_primary
            } else {
                colors.text_secondary
            },
        )?;
        let (cx, cy) = (cross.left + 11.0, f32::midpoint(rect.top, rect.bottom));
        for dir in [-1.0, 1.0] {
            page.ctx.DrawLine(
                windows_numerics::Vector2 {
                    X: cx - 3.5,
                    Y: cy - 3.5 * dir,
                },
                windows_numerics::Vector2 {
                    X: cx + 3.5,
                    Y: cy + 3.5 * dir,
                },
                &ink,
                if on { 1.8 } else { 1.4 },
                page.stroke,
            );
        }
    }
    ui.hits.push(HitZone {
        id: body,
        rect: D2D_RECT_F {
            right: cross.left,
            ..rect
        },
    });
    ui.hits.push(HitZone {
        id: remove,
        rect: cross,
    });
    Ok(())
}

/// 輸入框：外框、內容，並登記命中區；原生輸入欄蓋在上面時不重複畫字。
unsafe fn paint_input(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    (w_idx, key): (usize, &str),
    (kind, input): (ListItemKind, ListInput),
    value: &str,
    rect: D2D_RECT_F,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: 7.0,
        radiusY: 7.0,
    };
    let active = ui
        .inline_edit
        .as_mut()
        .filter(|e| edit_input(e) == Some(input));
    let (stroke, width) = if active.is_some() {
        (colors.accent_ui, 1.5)
    } else {
        (colors.control_border, 1.0)
    };
    let editing = active.is_some();
    let value = match active {
        Some(edit) => {
            edit.field_rect = Some(to_focus(rect));
            edit.draft.clone()
        }
        None => value.to_string(),
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let fill = gallery_paint::search_fill(colors);
        page.ctx
            .FillRoundedRectangle(&raw const rr, &solid(page.ctx, fill)?);
        stroke_inset_rounded(page.ctx, rect, 7.0, stroke, width)?;
        if !(editing && ui.inline_visible && ui.inline_hwnd != 0) {
            let hint = match (input, edit_of(ui, w_idx, key)) {
                (ListInput::Name, Some(form)) => name_hint(form),
                _ => placeholder(kind, input).to_string(),
            };
            let (text, color) = if value.is_empty() {
                // 高對比的次要文字與內文同色：提示改用系統的灰色文字
                let hint_color = if colors.high_contrast {
                    colors.disabled_text
                } else {
                    colors.text_muted
                };
                (hint.as_str(), hint_color)
            } else {
                (value.as_str(), colors.text_primary)
            };
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                text,
                13.0,
                400,
                D2D_RECT_F {
                    left: rect.left + inline_field::INLINE_TEXT_INSET_X,
                    right: rect.right - inline_field::INLINE_TEXT_INSET_X,
                    ..rect
                },
                color,
                0,
            )?;
        }
    }
    ui.hits.push(HitZone {
        id: HitId::List(w_idx, key.to_string(), ListHit::Input(input)),
        rect,
    });
    Ok(())
}

#[allow(clippy::too_many_lines)]
unsafe fn paint_form(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    (w_idx, key): (usize, &str),
    kind: ListItemKind,
    edit: &ListEdit,
    y: f32,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let (left, right) = (page.x0 + CARD_PAD, page.x1 - CARD_PAD);
    let mut y = y + 6.0;
    let link = kind == ListItemKind::Link;
    let save = if edit.index.is_some() {
        "儲存"
    } else {
        "加入"
    };
    // 右側由右到左：主要按鈕在最外側
    let buttons = |ui: &mut ManagerUiState, y: f32| -> Result<f32, RenderError> {
        let mut edge = right;
        for (hit, label, style) in [
            (ListHit::Save, save, ButtonKind::Primary),
            (ListHit::Cancel, "取消", ButtonKind::Normal),
        ] {
            let id = HitId::List(w_idx, key.to_string(), hit);
            let hovered = ui.hovered.as_ref() == Some(&id);
            // SAFETY: 外層函式的呼叫端保證位於有效繪製階段。
            let rect = unsafe { page.button_right(edge, y, FIELD_H, label, style, hovered)? };
            ui.hits.push(HitZone { id, rect });
            edge = rect.left - 8.0;
        }
        Ok(edge)
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if link {
            for input in [ListInput::Text, ListInput::Name] {
                let rect = D2D_RECT_F {
                    left: left + FIELD_LABEL_W,
                    top: y + 4.0,
                    right,
                    bottom: y + 4.0 + FIELD_BOX_H,
                };
                draw_ui_text(
                    page.ctx,
                    page.dwrite(),
                    input_label(kind, input),
                    13.0,
                    400,
                    D2D_RECT_F {
                        left,
                        right: rect.left - 6.0,
                        ..rect
                    },
                    colors.text_primary,
                    0,
                )?;
                paint_input(
                    page,
                    ui,
                    (w_idx, key),
                    (kind, input),
                    edit.draft(input),
                    rect,
                )?;
                y += FIELD_H;
            }
        } else {
            let edge = buttons(ui, y)?;
            let rect = D2D_RECT_F {
                left,
                top: y + 4.0,
                right: edge.min(left + 280.0),
                bottom: y + 4.0 + FIELD_BOX_H,
            };
            let input = ListInput::Text;
            paint_input(
                page,
                ui,
                (w_idx, key),
                (kind, input),
                edit.draft(input),
                rect,
            )?;
            y += FIELD_H;
        }
        if let Some(message) = edit.message {
            let h = message_height(page, edit);
            let rect = D2D_RECT_F {
                left,
                top: y,
                right,
                bottom: y + h,
            };
            draw_ui_paragraph_top(
                page.ctx,
                page.dwrite(),
                message,
                12.0,
                rect,
                colors.danger_text,
            )?;
            ui.info_zones.push(a11y::InfoZone {
                key: format!("w{w_idx}:list:{key}:message"),
                name: message.to_string(),
                help: String::new(),
                rect: to_focus(rect),
                live: true,
            });
            y += h;
        }
        if link {
            let mut x = left;
            for (hit, label) in [
                (ListHit::BrowseFile, ui_copy::LAUNCHER_BROWSE_LABEL),
                (ListHit::BrowseFolder, ui_copy::LAUNCHER_FOLDER_LABEL),
            ] {
                let id = HitId::List(w_idx, key.to_string(), hit);
                let hovered = ui.hovered.as_ref() == Some(&id);
                let edge = x + button_width(page.dwrite(), label);
                let rect =
                    page.button_right(edge, y, FIELD_H, label, ButtonKind::Normal, hovered)?;
                ui.hits.push(HitZone { id, rect });
                x = rect.right + 8.0;
            }
            buttons(ui, y)?;
        }
    }
    Ok(())
}

// ── 無障礙 ───────────────────────────────────────────────────────────────────

/// 控制項識別碼。
pub(super) fn hit_key(w_idx: usize, key: &str, hit: &ListHit) -> String {
    let part = match hit {
        ListHit::Add => "add".to_string(),
        ListHit::More(i) => format!("more{i}"),
        ListHit::Move(forward) => if *forward { "next" } else { "prev" }.to_string(),
        ListHit::Remove(i) => format!("remove{i}"),
        ListHit::Input(ListInput::Name) => "name".to_string(),
        ListHit::Input(ListInput::Text) => "text".to_string(),
        ListHit::BrowseFile => "file".to_string(),
        ListHit::BrowseFolder => "folder".to_string(),
        ListHit::Save => "save".to_string(),
        ListHit::Cancel => "cancel".to_string(),
    };
    format!("w{w_idx}:list:{key}:{part}")
}

/// 朗讀用的 `(名稱, 說明, 是否為開啟選單的按鈕)`。
pub(super) fn describe(
    ui: &ManagerUiState,
    w_idx: usize,
    key: &str,
    hit: &ListHit,
) -> Option<(String, String, bool)> {
    let button = |name: String, help: &str| Some((name, help.to_string(), false));
    let (kind, items) = items_of(ui, w_idx, key)?;
    let item = |i: usize| items.get(i).map(|raw| item_text(kind, raw));
    match hit {
        ListHit::Add => {
            let (field, _) = list_field(ui.widgets.get(w_idx)?, key)?;
            Some((
                format!("新增{}", field.label),
                String::new(),
                // 城市從選單挑選
                kind == ListItemKind::City,
            ))
        }
        ListHit::More(i) => {
            let (name, detail, _) = item(*i)?;
            Some(if kind == ListItemKind::Link {
                (format!("{name}：更多動作"), detail, true)
            } else if picked(ui, w_idx, key, items.len()) == Some(*i) {
                (name, "已選中，可以前後移動".to_string(), false)
            } else {
                (name, detail, false)
            })
        }
        ListHit::Move(forward) => {
            let name = item(picked(ui, w_idx, key, items.len())?)?.0;
            let way = if *forward { "往後移" } else { "往前移" };
            button(format!("{way} {name}"), "")
        }
        ListHit::Remove(i) => button(format!("移除 {}", item(*i)?.0), ""),
        ListHit::Input(input) => {
            let form = edit_of(ui, w_idx, key)?;
            let (draft, auto_name) = (form.draft(*input), name_hint(form));
            let empty = draft.trim().is_empty();
            let label = input_label(kind, *input);
            button(
                format!("{label}：編輯"),
                match (empty, input) {
                    (false, _) => draft.trim(),
                    (true, ListInput::Name) => &auto_name,
                    (true, ListInput::Text) => "未填",
                },
            )
        }
        ListHit::BrowseFile => button(ui_copy::LAUNCHER_BROWSE_LABEL.to_string(), ""),
        ListHit::BrowseFolder => button(ui_copy::LAUNCHER_FOLDER_LABEL.to_string(), ""),
        ListHit::Save => {
            let adding = edit_of(ui, w_idx, key)?.index.is_none();
            button(if adding { "加入" } else { "儲存" }.to_string(), "")
        }
        ListHit::Cancel => button("取消".to_string(), "不儲存，回到清單"),
    }
}

// ── 預覽 ─────────────────────────────────────────────────────────────────────

/// 預覽圖要示範的清單狀態（目前頁面的第一個清單設定）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerPreviewList {
    /// 新增一項，欄位已填入 `(名稱, 目標)`；送出後仍有錯誤時顯示原因
    Add(String, String),
    /// 編輯第 n 項
    Edit(usize),
    /// 開啟第 n 項的選單；膠囊則是選中第 n 個
    Menu(usize),
    /// 剛移除第 n 項，畫面下方可以復原
    Removed(usize),
}

fn preview_list(ui: &ManagerUiState) -> Option<(usize, String)> {
    let w_idx = ui.active_tab.checked_sub(MANAGER_FIRST_WIDGET_TAB)?;
    let entry = ui.widgets.get(w_idx)?;
    let field = entry
        .manifest
        .config
        .iter()
        .find(|f| spec_of(f).is_some())?;
    Some((w_idx, field.key.clone()))
}

/// 預覽：移除第 n 項並顯示「復原」。
fn remove_for_preview(ui: &mut ManagerUiState, w_idx: usize, key: &str, index: usize) {
    let Some((kind, mut items)) = items_of(ui, w_idx, key) else {
        return;
    };
    if index >= items.len() {
        return;
    }
    let item = items.remove(index);
    if let Some(entry) = ui.widgets.get_mut(w_idx) {
        let Some((field, spec)) = list_field(entry, key) else {
            return;
        };
        let written = config_list::write_items(field, &spec, &items);
        entry.config_values.extend(written);
    }
    arm_undo(ui, w_idx, key, index, kind, item);
}

/// 套用預覽的輸入欄位。
pub(super) fn apply_preview(ui: &mut ManagerUiState, preview: &ManagerPreviewList) {
    let Some((w_idx, key)) = preview_list(ui) else {
        return;
    };
    let index = match preview {
        ManagerPreviewList::Add(..) if is_city_list(ui, w_idx, &key) => return,
        ManagerPreviewList::Add(..) => None,
        ManagerPreviewList::Edit(i) => Some(*i),
        ManagerPreviewList::Menu(i) => {
            if !is_link_list(ui, w_idx, &key) {
                toggle_pick(ui, w_idx, &key, *i);
            }
            return;
        }
        ManagerPreviewList::Removed(i) => {
            remove_for_preview(ui, w_idx, &key, *i);
            return;
        }
    };
    let Some(mut edit) = new_edit(ui, w_idx, &key, index) else {
        return;
    };
    if let ManagerPreviewList::Add(name, text) = preview {
        edit.name.clone_from(name);
        edit.text.clone_from(text);
        if let Some((kind, items)) = items_of(ui, w_idx, &key).filter(|_| !text.is_empty()) {
            edit.message = config_list::check_item(kind, &items, name, text).err();
        }
    }
    let input = ListInput::Text;
    ui.inline_edit = Some(inline_edit(w_idx, input, edit.draft(input).clone()));
    ui.list_edit = Some(edit);
}

/// 開啟預覽的選單（控制項位置在第一次繪製後才知道）。
pub(super) fn open_preview_menu(ui: &mut ManagerUiState, preview: &ManagerPreviewList) {
    let Some((w_idx, key)) = preview_list(ui) else {
        return;
    };
    let menu = match preview {
        ManagerPreviewList::Menu(index) if is_link_list(ui, w_idx, &key) => {
            build_menu(ui, w_idx, &key, *index)
        }
        ManagerPreviewList::Add(..) if is_city_list(ui, w_idx, &key) => {
            build_city_menu(ui, w_idx, &key)
        }
        _ => return,
    };
    if let Some(mut menu) = menu {
        menu.anim.snap();
        ui.menu = Some(menu);
        ui.sync_menu_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{paint_offscreen, with_runtime};
    use super::super::{ManagerHostEvent, tests::manager_input_stub};
    use super::*;
    use crate::device::SharedGpuDevice;

    /// 官方小工具的設定頁（第 0 個小工具）。
    fn page(dir: &str, values: &[(&str, &str)]) -> ManagerUiState {
        let path = format!(
            "{}/../../widgets/{dir}/manifest.toml",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(path).expect("manifest");
        let manifest = deskkit_common::WidgetManifest::from_toml_str(&text).expect("valid");
        let mut input = manager_input_stub();
        input.widgets = vec![super::super::ManagerWidgetEntry {
            instance_key: manifest.widget.id.clone(),
            instance_index: 1,
            source: deskkit_common::package::PackageSource::Bundled,
            enabled: true,
            selected_size: manifest.widget.default_size,
            config_values: values
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            status_note: None,
            load_failed: false,
            safe_mode_paused: false,
            card_changed_settings: Vec::new(),
            content_tag: String::new(),
            tone_override: None,
            category_id: "other".to_string(),
            font_override: None,
            manifest,
        }];
        let mut ui = ManagerUiState::from_input(&input, false, MANAGER_FIRST_WIDGET_TAB);
        // 清單在預覽下方：捲到看得見的位置
        ui.window_height_dip = 1400.0;
        ui
    }

    fn run(ui: ManagerUiState, test: impl FnOnce(&mut WindowRuntime<'_, '_>)) {
        with_runtime(ui, &mut |_: ManagerHostEvent<'_>| false, test);
    }

    fn value(rt: &WindowRuntime<'_, '_>, key: &str) -> String {
        let values = &rt.ui.widgets[0].config_values;
        values.get(key).cloned().unwrap_or_default()
    }

    /// 清單的控制項：(按鍵, 名稱)。
    fn controls(ui: &ManagerUiState) -> Vec<String> {
        ui.a11y_items
            .iter()
            .filter(|i| matches!(i.hit, Some(HitId::List(..))))
            .map(|i| i.name.clone())
            .collect()
    }

    fn fill(rt: &mut WindowRuntime<'_, '_>, index: Option<usize>, name: &str, text: &str) {
        let key = preview_list(&rt.ui).expect("list").1;
        let mut edit = new_edit(&rt.ui, 0, &key, index).expect("form");
        edit.name = name.to_string();
        edit.text = text.to_string();
        // 上一次沒有送出成功的輸入欄還留著舊內容
        rt.ui.inline_edit = None;
        rt.ui.list_edit = Some(edit);
    }

    const PINNED: [(&str, &str); 3] = [
        ("item_1", "工作 | https://example.com"),
        ("item_4", "C:\\Users"),
        ("item_9", "run.bat"),
    ];

    #[test]
    fn cities_are_picked_from_a_menu_and_stored_in_order() {
        let ui = page(
            "widget-time",
            &[("mode", "clock"), ("cities", "taipei,oslo")],
        );
        run(ui, |rt| {
            let menu = build_city_menu(&rt.ui, 0, "cities").expect("menu");
            assert!(
                menu.items()
                    .all(|(_, i)| i.id != "taipei" && i.id != "oslo")
            );
            assert!(
                menu.items()
                    .any(|(_, i)| i.id == "seoul" && i.label == "首爾")
            );
            let first = menu.highlighted.and_then(|i| menu.item(i)).expect("first");
            assert_eq!(first.id, "tokyo");
            assert!(rt.add_picked(0, "cities", "seoul"));
            assert!(!rt.add_picked(0, "cities", "oslo"), "已經有了");
            assert!(!rt.add_picked(0, "cities", "region:歐洲"));
            assert_eq!(value(rt, "cities"), "taipei,oslo,seoul");
            assert!(rt.edit_list(HWND::default(), (0, "cities", 2), "up"));
            assert_eq!(value(rt, "cities"), "taipei,seoul,oslo");
            assert!(rt.edit_list(HWND::default(), (0, "cities", 0), "remove"));
            assert_eq!(
                rt.ui.undo_list.as_ref().map(|u| u.name.as_str()),
                Some("台北")
            );
            assert!(rt.undo_list_item(HWND::default()));
            assert_eq!(value(rt, "cities"), "taipei,seoul,oslo");
        });
    }

    #[test]
    fn launcher_lists_only_pinned_items_and_edits_keep_the_stored_format() {
        let hwnd = HWND::default();
        run(page("widget-launcher", &PINNED), |rt| {
            let names = controls(&rt.ui);
            assert_eq!(names.len(), 4, "三項的選單與「新增」：{names:?}");
            // 移動：空位在寫回時收掉
            assert!(rt.edit_list(hwnd, (0, "item_1", 0), "down"));
            assert_eq!(value(rt, "item_1"), "C:\\Users");
            assert_eq!(value(rt, "item_2"), "工作 | https://example.com");
            assert_eq!(value(rt, "item_3"), "run.bat");
            assert_eq!(value(rt, "item_9"), "");
            assert!(!rt.edit_list(hwnd, (0, "item_1", 0), "up"));
            assert!(!rt.edit_list(hwnd, (0, "item_1", 2), "down"));
            // 新增：名稱與目標分開輸入，存成同一個格式
            fill(rt, None, "信箱", "mailto:a@example.com");
            assert!(rt.submit_list_item(hwnd));
            assert_eq!(value(rt, "item_4"), "信箱 | mailto:a@example.com");
            assert!(rt.ui.list_edit.is_none());
            // 編輯：只改那一項
            fill(rt, Some(1), "", "https://example.org");
            assert!(rt.submit_list_item(hwnd));
            assert_eq!(value(rt, "item_2"), "https://example.org");
            assert_eq!(value(rt, "item_3"), "run.bat");
            assert!(rt.handle_list_click(hwnd, 0, "item_1", &ListHit::Remove(0)));
            assert_eq!(value(rt, "item_1"), "https://example.org");
            assert_eq!(value(rt, "item_4"), "");
            // 復原：回到原來的位置，只能用一次
            assert_eq!(
                rt.ui.undo_list.as_ref().map(|u| u.name.as_str()),
                Some("Users")
            );
            assert!(rt.undo_list_item(hwnd));
            assert_eq!(value(rt, "item_1"), "C:\\Users");
            assert_eq!(value(rt, "item_2"), "https://example.org");
            assert_eq!(value(rt, "item_4"), "信箱 | mailto:a@example.com");
            assert!(!rt.undo_list_item(hwnd));
        });
    }

    #[test]
    fn empty_launcher_says_so_and_a_refused_target_stays_in_the_form() {
        let hwnd = HWND::default();
        run(page("widget-launcher", &[]), |rt| {
            assert!(rt.ui.a11y_items.iter().any(|i| i.name == "還沒有釘選項目"));
            assert_eq!(controls(&rt.ui).len(), 1);
            fill(rt, None, "壞的", "");
            assert!(!rt.submit_list_item(hwnd));
            let edit = rt.ui.list_edit.as_ref().expect("form stays open");
            assert!(edit.message.is_some());
            assert_eq!(edit.name, "壞的");
            assert_eq!(value(rt, "item_1"), "");
            // Esc 收起，焦點回到「新增」
            assert!(rt.escape_list(hwnd));
            assert!(!rt.escape_list(hwnd));
            let add = HitId::List(0, "item_1".to_string(), ListHit::Add);
            assert_eq!(rt.ui.focus.current, Some(a11y::hit_key(&add)));
        });
    }

    #[test]
    fn picked_file_fills_the_target_and_keeps_the_typed_name() {
        run(page("widget-launcher", &[]), |rt| {
            fill(rt, None, "小算盤", "");
            let path = Path::new("C:\\Windows\\System32\\calc.exe");
            rt.list_target_picked(HWND::default(), Some(path));
            let edit = rt.ui.list_edit.as_ref().expect("form");
            assert_eq!(edit.name, "小算盤");
            assert_eq!(edit.text, "C:\\Windows\\System32\\calc.exe");
        });
    }

    #[test]
    fn stock_tags_are_validated_unique_and_limited() {
        let hwnd = HWND::default();
        run(
            page("widget-stocks", &[("symbols", "2330,0050,AAPL")]),
            |rt| {
                // 每個標籤：選單與移除；另有「新增」
                assert_eq!(controls(&rt.ui).len(), 7);
                for bad in ["", "2330", "台積電", "A B"] {
                    fill(rt, None, "", bad);
                    assert!(!rt.submit_list_item(hwnd), "{bad}");
                }
                fill(rt, None, "", " msft ");
                assert!(rt.submit_list_item(hwnd));
                assert_eq!(value(rt, "symbols"), "2330,0050,AAPL,MSFT");
                assert!(rt.edit_list(hwnd, (0, "symbols", 3), "up"));
                assert!(rt.handle_list_click(hwnd, 0, "symbols", &ListHit::Remove(0)));
                assert_eq!(value(rt, "symbols"), "0050,MSFT,AAPL");
                assert_eq!(rt.ui.status_banner.as_deref(), Some("已移除「2330」"));
                assert!(rt.undo_list_item(hwnd));
                assert_eq!(value(rt, "symbols"), "2330,0050,MSFT,AAPL");
                // 移除之後清單又有變動：不再提供復原，訊息一起收起
                assert!(rt.handle_list_click(hwnd, 0, "symbols", &ListHit::Remove(1)));
                assert!(rt.edit_list(hwnd, (0, "symbols", 0), "down"));
                assert!(rt.ui.undo_list.is_none() && rt.ui.status_banner.is_none());
            },
        );
        let full = (1..=12).map(|n| format!("A{n}")).collect::<Vec<_>>();
        run(
            page("widget-stocks", &[("symbols", &full.join(","))]),
            |rt| {
                // 已達上限：沒有「新增」
                assert_eq!(controls(&rt.ui).len(), 24);
            },
        );
    }

    #[test]
    fn a_chosen_chip_moves_with_keys_that_stay_put() {
        let hwnd = HWND::default();
        let ui = page(
            "widget-time",
            &[("mode", "clock"), ("cities", "taipei,oslo,seoul")],
        );
        run(ui, |rt| {
            let gpu = SharedGpuDevice::new_warp().expect("WARP");
            let spot = |rt: &mut WindowRuntime<'_, '_>, forward: bool| {
                paint_offscreen(&gpu, &mut rt.ui);
                let id = HitId::List(0, "cities".to_string(), ListHit::Move(forward));
                rt.ui.hits.iter().find(|z| z.id == id).map(|z| z.rect)
            };
            assert!(spot(rt, true).is_none(), "沒有選中時不出現");
            rt.handle_list_click(hwnd, 0, "cities", &ListHit::More(0));
            let before = spot(rt, true).expect("next");
            for (list, moved) in [
                ("oslo,taipei,seoul", true),
                ("oslo,seoul,taipei", true),
                ("oslo,seoul,taipei", false),
            ] {
                assert_eq!(
                    rt.handle_list_click(hwnd, 0, "cities", &ListHit::Move(true)),
                    moved
                );
                assert_eq!(value(rt, "cities"), list);
                assert_eq!(spot(rt, true).map(|r| r.left), Some(before.left));
            }
            assert!(rt.handle_list_click(hwnd, 0, "cities", &ListHit::Move(false)));
            assert_eq!(value(rt, "cities"), "oslo,taipei,seoul");
            // 再點一次取消；Esc 也可以
            rt.handle_list_click(hwnd, 0, "cities", &ListHit::More(1));
            assert!(spot(rt, false).is_none());
            rt.handle_list_click(hwnd, 0, "cities", &ListHit::More(1));
            assert!(rt.escape_list(hwnd) && rt.ui.list_pick.is_none());
        });
    }

    #[test]
    fn chips_wrap_inside_the_smallest_window() {
        let full = (1..=12)
            .map(|n| format!("LONGSYMBOL{n}.TW"))
            .collect::<Vec<_>>();
        let mut ui = page("widget-stocks", &[("symbols", &full.join(","))]);
        ui.window_width_dip = 740.0;
        let gpu = SharedGpuDevice::new_warp().expect("WARP");
        paint_offscreen(&gpu, &mut ui);
        let zones: Vec<D2D_RECT_F> = ui
            .hits
            .iter()
            .filter(|z| matches!(z.id, HitId::List(..)))
            .map(|z| z.rect)
            .collect();
        assert_eq!(zones.len(), 24);
        assert!(
            zones
                .iter()
                .all(|r| r.right <= 740.0 - 24.0 && r.left > 0.0)
        );
        for (i, a) in zones.iter().enumerate() {
            for b in &zones[i + 1..] {
                let apart = a.right <= b.left + 0.01
                    || b.right <= a.left + 0.01
                    || a.bottom <= b.top
                    || b.bottom <= a.top;
                assert!(apart, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn the_required_target_comes_first_and_an_empty_name_shows_the_automatic_one() {
        let hwnd = HWND::default();
        run(page("widget-launcher", &[]), |rt| {
            rt.handle_list_click(hwnd, 0, "item_1", &ListHit::Add);
            let input =
                |rt: &WindowRuntime<'_, '_>| rt.ui.inline_edit.as_ref().and_then(edit_input);
            assert_eq!(input(rt), Some(ListInput::Text));
            let gpu = SharedGpuDevice::new_warp().expect("WARP");
            paint_offscreen(&gpu, &mut rt.ui);
            let rows: Vec<ListInput> = (rt.ui.hits.iter())
                .filter_map(|z| match &z.id {
                    HitId::List(_, _, ListHit::Input(input)) => Some(*input),
                    _ => None,
                })
                .collect();
            assert_eq!(rows, [ListInput::Text, ListInput::Name]);
            // Tab 由目標到名稱，Shift+Tab 回來
            rt.tab_list_input(hwnd, ListInput::Text, false);
            assert_eq!(input(rt), Some(ListInput::Name));
            rt.tab_list_input(hwnd, ListInput::Name, true);
            assert_eq!(input(rt), Some(ListInput::Text));
            fill(rt, None, "", "https://github.com");
            let form = rt.ui.list_edit.as_ref().expect("form");
            assert_eq!(name_hint(form), "自動：Github");
            fill(rt, None, "", "");
            let form = rt.ui.list_edit.as_ref().expect("form");
            assert_eq!(name_hint(form), "可留空，會自動命名");
        });
    }

    #[test]
    fn index_tags_show_their_name_and_keep_the_stored_symbol() {
        run(page("widget-stocks", &[("symbols", "2330,^TWII")]), |rt| {
            let names = controls(&rt.ui);
            assert!(names.iter().any(|n| n == "加權指數"), "{names:?}");
            assert!(rt.edit_list(HWND::default(), (0, "symbols", 1), "up"));
            assert_eq!(value(rt, "symbols"), "^TWII,2330");
        });
    }
}
