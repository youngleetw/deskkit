//! 下拉選單的彈出清單（macOS 彈出式選單的樣式）：選項、圖示、說明、打勾、分隔線、停用與破壞性項目。
//!
//! - **純模型**：[`MenuPopover`] 只管項目、目前反白的項目與捲動；[`place_menu`] 決定位置。
//!   都不呼叫 Win32，鍵盤、滑鼠與 UI Automation 共用同一套操作。
//! - **開啟方式**：呼叫端以 [`MenuPopover::new`] 建立選單後交給 `WindowRuntime::open_menu`；
//!   使用者選定後由 `WindowRuntime::menu_picked` 依 [`MenuOwner`] 處理項目的識別碼。
//! - **定位**：每一幀以錨點控制項目前的命中區定位，錨點不見了（欄位被隱藏、換頁）就關閉。
//!   預設在控制項下方；放不下時改到上方，兩邊都不夠時縮短並捲動。
//! - 開啟期間鍵盤焦點只在選單內；關閉後回到錨點控制項。

#![allow(unsafe_code)]

use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1,
    D2D1_ROUNDED_RECT, ID2D1DeviceContext, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows_numerics::{Matrix3x2, Vector2};

use super::{
    CONTROL_H, HitId, HitZone, ManagerColors, ManagerUiState, SpringVal, draw_control_shadow,
    draw_gaussian_shadow, draw_ui_text, measure_ui_text, scale_alpha, solid, stroke_inset_rounded,
};
use crate::RenderError;
use crate::device::SharedGpuDevice;
use crate::focus::FocusRect;
use crate::icons::{IconSurface, draw_vector_icon_on};

/// 一般項目的高度（DIP）。
pub const ITEM_H: f32 = 28.0;
/// 帶說明文字的項目高度（DIP）。
pub const ITEM_H_DESCRIBED: f32 = 44.0;
/// 分隔線佔用的高度（DIP）。
const SEPARATOR_H: f32 = 9.0;
/// 清單上下內距（DIP）。
const PAD_Y: f32 = 5.0;
/// 反白膠囊距選單左右邊緣（DIP）。
const PAD_X: f32 = 5.0;
/// 選單與控制項之間的間隙（DIP）。
const GAP: f32 = 4.0;
/// 選單與視窗邊緣至少保留的距離（DIP）。
const WINDOW_MARGIN: f32 = 8.0;
/// 選單圓角（DIP）。
const RADIUS: f32 = 10.0;
/// 打勾欄的寬度（DIP；文字從這裡開始）。
const CHECK_COL: f32 = 24.0;
/// 圖示欄的寬度（DIP；有任一項目帶圖示時才保留）。
const ICON_COL: f32 = 24.0;
/// 右側次要文字與標題的間距（DIP）。
const DETAIL_GAP: f32 = 18.0;
/// 選單寬度上下限（DIP）。
const MIN_W: f32 = 120.0;
const MAX_W: f32 = 340.0;
/// 選單最高的高度（DIP）：11 個半項目，露出的半個項目表示下面還有。
const MAX_H: f32 = PAD_Y * 2.0 + ITEM_H * 11.5;
/// 需要捲動的長選單：下方至少有這個高度就留在控制項下方。
const LONG_BELOW_H: f32 = PAD_Y * 2.0 + ITEM_H * 6.0;
/// 控制項上下都放不下時，選單至少保留的高度（DIP；寧可蓋住控制項也要看得到幾個項目）。
const MIN_VISIBLE_H: f32 = PAD_Y * 2.0 + ITEM_H * 3.0;
/// 輸入文字找項目時，超過這段時間沒有按鍵就重新開始。
const TYPE_AHEAD_RESET: Duration = Duration::from_millis(1000);
/// 選單投影的模糊與濃度（淺色、深色）。
const SHADOW_SIGMA: f32 = 9.0;
const SHADOW_ALPHA: (f32, f32) = (0.18, 0.45);
/// 開啟動畫的起始縮放比例與彈簧角頻率（約 120 ms 到位）。
const OPEN_SCALE: f32 = 0.96;
pub const OPEN_OMEGA: f32 = 38.0;

/// 關閉狀態的下拉按鈕：文字左右內距、箭頭區寬度。
const BUTTON_PAD_LEFT: f32 = 10.0;
const BUTTON_ARROW_W: f32 = 24.0;
/// 下拉按鈕圓角（DIP）。
pub const BUTTON_RADIUS: f32 = 6.0;

/// 選單的一個項目。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // 各自獨立的顯示旗標
pub struct MenuItem {
    /// 選定時交回給擁有者的識別碼（同一個選單內不可重複）
    pub id: String,
    /// 顯示文字
    pub label: String,
    /// 標題下方的說明（空字串 = 沒有）
    pub description: String,
    /// 同一行右側的次要文字（空字串 = 沒有）
    pub detail: String,
    /// 向量圖示名稱（見 `icons`）
    pub icon: Option<&'static str>,
    /// 是否為目前的值（左側打勾）
    pub checked: bool,
    /// 破壞性動作（紅色文字）
    pub destructive: bool,
    /// 停用：看得到但不能選
    pub disabled: bool,
    /// 動作選單中的開關項目（輔助技術讀出目前是開或關）
    pub toggle: bool,
}

impl MenuItem {
    /// 只有識別碼與文字的項目；其餘屬性以結構更新語法補上。
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            ..Self::default()
        }
    }
}

/// 選單的一列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    /// 可選的項目
    Item(MenuItem),
    /// 分隔線
    Separator,
}

impl MenuEntry {
    fn height(&self) -> f32 {
        match self {
            Self::Item(item) if !item.description.is_empty() => ITEM_H_DESCRIBED,
            Self::Item(_) => ITEM_H,
            Self::Separator => SEPARATOR_H,
        }
    }
}

/// 選單屬於哪個功能；使用者選定項目後由 `WindowRuntime::menu_picked` 依此處理。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuOwner {
    /// 小工具設定的選項 `(小工具索引, 設定鍵)`；項目識別碼為選項的值
    ConfigChoice(usize, String),
    /// 帳號清單 `(小工具索引, 選單)`；項目識別碼見 `accounts`
    Account(usize, super::accounts::AccountMenu),
    /// 家庭頁 `(小工具索引, 選單)`；項目識別碼見 `home_ui`
    Home(usize, super::home_ui::HomeMenu),
    /// 清單設定的一項 `(小工具索引, 設定鍵, 第幾項)`；項目識別碼見 `list_field`
    ListItem(usize, String, usize),
    /// 清單設定的「＋ 新增」 `(小工具索引, 設定鍵)`；項目識別碼為要加入的值
    ListAdd(usize, String),
}

/// 選單的種類（決定 UI Automation 的角色）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKind {
    /// 從清單中選一個值（`List` + `SelectionItem`）
    Choice,
    /// 一組動作（`Menu` + `Invoke`）
    Commands,
}

/// 開啟中的選單。
#[derive(Debug, Clone)]
pub struct MenuPopover {
    /// 選定後交給誰處理
    pub owner: MenuOwner,
    /// 開啟選單的控制項（定位用；關閉後焦點回到它）
    pub anchor: HitId,
    /// 名稱（螢幕閱讀器朗讀）
    pub name: String,
    /// 種類
    pub kind: MenuKind,
    /// 全部列
    pub entries: Vec<MenuEntry>,
    /// 目前反白的列
    pub highlighted: Option<usize>,
    /// 捲動位移（DIP）
    scroll: f32,
    /// 最近一次繪製的範圍（視窗座標）；尚未繪製時為 `None`
    rect: Option<FocusRect>,
    /// 內容需要的寬度（開啟後第一次繪製時量測）
    content_w: Option<f32>,
    /// 開啟期間換掉項目時不變窄
    min_w: f32,
    /// 下一次繪製時把反白項目捲到看得見（開啟時置中）
    reveal: Reveal,
    /// 輸入文字找項目：`(已輸入的文字, 最後一次按鍵)`
    typed: Option<(String, Instant)>,
    /// 開啟動畫 0 → 1
    pub anim: SpringVal,
}

/// 反白項目的捲動要求。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reveal {
    None,
    /// 只捲到剛好看得見
    Nearest,
    /// 置中（剛開啟）
    Center,
}

impl MenuPopover {
    /// 建立選單：反白目前打勾的項目，沒有時為第一個可選的項目。
    pub fn new(
        owner: MenuOwner,
        anchor: HitId,
        name: impl Into<String>,
        kind: MenuKind,
        entries: Vec<MenuEntry>,
    ) -> Self {
        let mut menu = Self {
            owner,
            anchor,
            name: name.into(),
            kind,
            entries,
            highlighted: None,
            scroll: 0.0,
            rect: None,
            content_w: None,
            min_w: 0.0,
            reveal: Reveal::Center,
            typed: None,
            anim: SpringVal::new(0.0),
        };
        menu.anim.set(1.0);
        let mut selectable = menu.items().filter(|(_, item)| !item.disabled);
        let first = selectable.next();
        let start = first
            .filter(|(_, item)| item.checked && !item.toggle)
            .or_else(|| selectable.find(|(_, item)| item.checked && !item.toggle))
            .or(first)
            .map(|(i, _)| i);
        drop(selectable);
        menu.highlighted = start;
        menu
    }

    /// 開啟中換掉項目（狀態改變）：反白留在同一個識別碼上，不見了就移到第一個可選的項目。
    pub fn replace_entries(&mut self, entries: Vec<MenuEntry>) {
        let kept = self
            .highlighted
            .and_then(|i| self.item(i))
            .map(|item| item.id.clone());
        self.entries = entries;
        self.min_w = self.content_w.take().unwrap_or(self.min_w);
        let next = self
            .items()
            .filter(|(_, item)| !item.disabled)
            .find(|(_, item)| Some(&item.id) == kept.as_ref())
            .or_else(|| self.items().find(|(_, item)| !item.disabled))
            .map(|(i, _)| i);
        self.highlighted = next;
    }

    /// 開啟中以目前的清單更新項目，指標下的列不移動：原有的項目留在原位（不在了的改為不能選），
    /// 新的項目接在最後。
    pub fn update_live(&mut self, mut fresh: Vec<MenuEntry>) {
        let mut entries = Vec::with_capacity(self.entries.len().max(fresh.len()));
        for entry in &self.entries {
            let MenuEntry::Item(old) = entry else {
                entries.push(entry.clone());
                continue;
            };
            let same = |e: &MenuEntry| matches!(e, MenuEntry::Item(item) if item.id == old.id);
            if let Some(at) = fresh.iter().position(same) {
                entries.push(fresh.remove(at));
            } else if !old.id.is_empty() {
                entries.push(MenuEntry::Item(MenuItem {
                    disabled: true,
                    detail: "沒有連線".to_string(),
                    ..old.clone()
                }));
            }
        }
        entries.append(&mut fresh);
        self.replace_entries(entries);
    }

    /// 全部項目（不含分隔線）與它們的列索引。
    pub fn items(&self) -> impl DoubleEndedIterator<Item = (usize, &MenuItem)> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match e {
                MenuEntry::Item(item) => Some((i, item)),
                MenuEntry::Separator => None,
            })
    }

    /// 第 `index` 列的項目（分隔線與超出範圍為 `None`）。
    pub fn item(&self, index: usize) -> Option<&MenuItem> {
        match self.entries.get(index)? {
            MenuEntry::Item(item) => Some(item),
            MenuEntry::Separator => None,
        }
    }

    fn selectable(&self, index: usize) -> bool {
        self.item(index).is_some_and(|item| !item.disabled)
    }

    /// 第 `index` 列的無障礙識別碼（同時是鍵盤焦點的鍵）。
    pub fn item_key(&self, index: usize) -> Option<String> {
        self.item(index).map(|item| format!("menu:{}", item.id))
    }

    /// 反白 `index`（停用的項目與分隔線不變）；`reveal` 時一併捲到看得見。
    pub fn highlight(&mut self, index: usize, reveal: bool) -> bool {
        if !self.selectable(index) || self.highlighted == Some(index) {
            return false;
        }
        self.highlighted = Some(index);
        if reveal {
            self.reveal = Reveal::Nearest;
        }
        true
    }

    /// 依無障礙識別碼反白。
    pub fn highlight_key(&mut self, key: &str) -> bool {
        let found = self
            .items()
            .map(|(i, _)| i)
            .find(|i| self.item_key(*i).as_deref() == Some(key));
        found.is_some_and(|i| self.highlight(i, true) || self.highlighted == Some(i))
    }

    /// 往下（正）或往上（負）移動 `delta` 個可選的項目；到頭時停住、不循環。
    pub fn step(&mut self, delta: isize) {
        let order: Vec<usize> = self
            .items()
            .filter(|(_, item)| !item.disabled)
            .map(|(i, _)| i)
            .collect();
        let at = self
            .highlighted
            .and_then(|h| order.iter().position(|&i| i == h));
        let next = match at {
            Some(at) => at
                .saturating_add_signed(delta)
                .min(order.len().saturating_sub(1)),
            None if delta < 0 => order.len().saturating_sub(1),
            None => 0,
        };
        if let Some(&index) = order.get(next) {
            self.highlight(index, true);
        }
    }

    /// 第一個（或最後一個）可選的項目。
    pub fn edge(&mut self, last: bool) {
        self.step(if last { isize::MAX } else { isize::MIN });
    }

    /// 往下或往上翻一頁。
    pub fn page(&mut self, down: bool) {
        #[allow(clippy::cast_possible_truncation)]
        let rows = ((self.view_height() / ITEM_H).floor() as isize - 1).max(1);
        self.step(if down { rows } else { -rows });
    }

    /// 輸入文字找項目：1 秒內連續輸入的字元合併比對開頭；同一個字元重複按則輪流選下一個。
    /// 文字都不符合時改比對識別碼（輸入「60」可找到「1 小時」）。
    pub fn type_ahead(&mut self, ch: char, now: Instant) -> bool {
        if ch.is_control() || (ch.is_whitespace() && self.typed.is_none()) {
            return false;
        }
        let mut text = match self.typed.take() {
            Some((text, at)) if now.saturating_duration_since(at) < TYPE_AHEAD_RESET => text,
            _ => String::new(),
        };
        text.extend(ch.to_lowercase());
        let first = text.chars().next();
        let repeated = text.chars().count() > 1 && text.chars().all(|c| Some(c) == first);
        let single: String = first.into_iter().collect();
        let after = self.highlighted.map_or(0, |h| h + 1);
        // 一個字元：從目前的下一個開始找，重複按就輪流選。多個字元：從頭找完整的開頭
        // （「10」是「10 分鐘」而不是「100 分鐘」），找不到才當成同一個字元重複按
        let found = if text == single {
            self.find_prefix(&text, after)
        } else {
            self.find_prefix(&text, 0)
                .or_else(|| repeated.then(|| self.find_prefix(&single, after)).flatten())
        };
        self.typed = Some((text, now));
        found.is_some_and(|i| self.highlight(i, true) || self.highlighted == Some(i))
    }

    /// 從第 `from` 列開始（循環）找開頭符合 `prefix` 的項目。
    fn find_prefix(&self, prefix: &str, from: usize) -> Option<usize> {
        let len = self.entries.len().max(1);
        let search = |by_id: bool| {
            (0..len).map(|n| (from + n) % len).find(|&i| {
                self.item(i).is_some_and(|item| {
                    let text = if by_id { &item.id } else { &item.label };
                    !item.disabled && text.trim_start().to_lowercase().starts_with(prefix)
                })
            })
        };
        search(false).or_else(|| search(true))
    }

    /// 把 `id` 標成目前的值（關閉前讓輔助技術讀到新的選取狀態）。
    pub fn check(&mut self, id: &str) {
        for entry in &mut self.entries {
            if let MenuEntry::Item(item) = entry {
                item.checked = item.id == id;
            }
        }
    }

    // ---- 版面 ----

    /// 全部列的高度（不含上下內距）。
    fn content_height(&self) -> f32 {
        self.entries.iter().map(MenuEntry::height).sum()
    }

    /// 第 `index` 列在內容中的 `(上緣, 高度)`。
    fn row_span(&self, index: usize) -> Option<(f32, f32)> {
        let h = self.entries.get(index)?.height();
        Some((self.entries[..index].iter().map(MenuEntry::height).sum(), h))
    }

    /// 清單可見高度。
    fn view_height(&self) -> f32 {
        self.rect
            .map_or(ITEM_H, |r| (r.height() - PAD_Y * 2.0).max(0.0))
    }

    /// 可捲動的最大值。
    pub fn max_scroll(&self) -> f32 {
        (self.content_height() - self.view_height()).max(0.0)
    }

    /// 捲動；位移改變時回傳 `true`。
    pub fn scroll_by(&mut self, delta: f32) -> bool {
        let before = self.scroll;
        self.scroll = (self.scroll + delta).clamp(0.0, self.max_scroll());
        (self.scroll - before).abs() > 0.01
    }

    /// 選單範圍（尚未繪製時為 `None`）。
    pub const fn bounds(&self) -> Option<FocusRect> {
        self.rect
    }

    /// 清單的可視範圍（捲出的列在這之外）。
    pub fn list_view(&self) -> FocusRect {
        self.rect.map_or_else(FocusRect::default, |r| {
            FocusRect::new(r.left, r.top + PAD_Y, r.right, r.bottom - PAD_Y)
        })
    }

    /// 第 `index` 列在視窗中的範圍（可能在可視範圍外）。
    pub fn row_rect(&self, index: usize) -> Option<FocusRect> {
        let view = self.list_view();
        let (top, h) = self.row_span(index)?;
        let top = view.top + top - self.scroll;
        Some(FocusRect::new(
            view.left + PAD_X,
            top,
            view.right - PAD_X,
            top + h,
        ))
    }

    /// 依錨點與視窗大小決定位置，並處理待捲動的反白項目。
    fn arrange(&mut self, anchor: FocusRect, content_w: f32, window: FocusRect) {
        let content_h = self.content_height() + PAD_Y * 2.0;
        let mut desired_h = content_h.min(MAX_H);
        // 本來就要捲動的長選單：下方還夠看幾項就留在控制項下方，不翻到上方
        let below = window.bottom - WINDOW_MARGIN - (anchor.bottom + GAP);
        if content_h > MAX_H && below >= LONG_BELOW_H {
            desired_h = desired_h.min(below);
        }
        self.rect = Some(place_menu(anchor, (content_w, desired_h), window));
        let view = self.view_height();
        if let Some((top, h)) = self.highlighted.and_then(|i| self.row_span(i)) {
            match self.reveal {
                Reveal::Center => self.scroll = top + h * 0.5 - view * 0.5,
                Reveal::Nearest if top < self.scroll => self.scroll = top,
                Reveal::Nearest if top + h > self.scroll + view => self.scroll = top + h - view,
                _ => {}
            }
        }
        self.reveal = Reveal::None;
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
    }

    fn has_icons(&self) -> bool {
        self.items().any(|(_, item)| item.icon.is_some())
    }

    /// 文字的左緣（相對反白膠囊左緣）：打勾欄只在有打勾的項目時保留。
    fn text_inset(&self) -> f32 {
        let check = if self.kind == MenuKind::Choice || self.items().any(|(_, i)| i.checked) {
            CHECK_COL
        } else {
            10.0
        };
        check + if self.has_icons() { ICON_COL } else { 0.0 }
    }

    /// 內容需要的寬度。
    fn measure_width(&self, dwrite: &IDWriteFactory) -> f32 {
        let widest = self
            .items()
            .map(|(_, item)| {
                let detail = if item.detail.is_empty() {
                    0.0
                } else {
                    measure_ui_text(dwrite, &item.detail, 12.0, 400) + DETAIL_GAP
                };
                (measure_ui_text(dwrite, &item.label, 13.0, 400) + detail).max(measure_ui_text(
                    dwrite,
                    &item.description,
                    11.0,
                    400,
                ))
            })
            .fold(0.0_f32, f32::max);
        (widest + self.text_inset() + 14.0 + PAD_X * 2.0)
            .ceil()
            .clamp(MIN_W.max(self.min_w), MAX_W)
    }
}

/// 選單的位置：右緣對齊錨點，優先放在下方；下方不夠時放上方；兩邊都不夠時選較大的一邊並縮短高度。
/// 結果一律留在 `window` 內（四周保留 [`WINDOW_MARGIN`]）。
#[must_use]
pub fn place_menu(anchor: FocusRect, (width, height): (f32, f32), window: FocusRect) -> FocusRect {
    let area = window.inflate(-WINDOW_MARGIN);
    let w = width.max(anchor.width()).min(area.width());
    let left = (anchor.right - w).clamp(area.left, (area.right - w).max(area.left));
    let below = area.bottom - (anchor.bottom + GAP);
    let above = (anchor.top - GAP) - area.top;
    let (top, h) = if height <= below {
        (anchor.bottom + GAP, height)
    } else if height <= above {
        (anchor.top - GAP - height, height)
    } else if below.max(above) < MIN_VISIBLE_H {
        // 控制項上下都沒有空間（視窗極矮）：蓋住控制項，至少看得到幾個項目
        let h = height.min(area.height());
        (anchor.top, h)
    } else if below >= above {
        (anchor.bottom + GAP, below)
    } else {
        (area.top, above)
    };
    let top = top.clamp(area.top, (area.bottom - h).max(area.top));
    FocusRect::new(left, top, left + w, top + h)
}

const fn d2d(r: FocusRect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

const fn rounded(rect: FocusRect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: d2d(rect),
        radiusX: radius,
        radiusY: radius,
    }
}

/// 下拉按鈕的寬度：目前的值加上箭頭，不超過 `max`。
pub fn dropdown_button_width(dwrite: &IDWriteFactory, label: &str, max: f32) -> f32 {
    (measure_ui_text(dwrite, label, 13.0, 400) + BUTTON_PAD_LEFT + BUTTON_ARROW_W + 2.0)
        .ceil()
        .clamp(64.0, max.max(64.0))
}

/// 畫關閉狀態的下拉按鈕（目前的值 + 上下箭頭），高度為 [`CONTROL_H`]。
///
/// # Safety
/// 呼叫端必須位於 `ctx` 有效的 `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn draw_dropdown_button(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    stroke: Option<&ID2D1StrokeStyle>,
    rect: FocusRect,
    label: &str,
    active: bool,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    debug_assert!((rect.height() - CONTROL_H).abs() < 0.5);
    let rr = rounded(rect, BUTTON_RADIUS);
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_control_shadow(ctx, d2d(rect), BUTTON_RADIUS, colors)?;
        let fill = if active {
            colors.control_hover
        } else {
            colors.control_bg
        };
        ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, fill)?);
        let (border, width) = if colors.high_contrast && active {
            (colors.link_text, 2.0)
        } else {
            (colors.control_border, 1.0)
        };
        stroke_inset_rounded(ctx, d2d(rect), BUTTON_RADIUS, border, width)?;
        draw_ui_text(
            ctx,
            dwrite,
            label,
            13.0,
            400,
            D2D_RECT_F {
                left: rect.left + BUTTON_PAD_LEFT,
                right: rect.right - BUTTON_ARROW_W + 4.0,
                ..d2d(rect)
            },
            colors.text_primary,
            0,
        )?;
        // 上下兩個小箭頭：與數字增減器相同的語彙，表示「從清單中選一個」
        let glyph = solid(ctx, colors.text_secondary)?;
        let cx = rect.right - 12.0;
        let cy = f32::midpoint(rect.top, rect.bottom);
        for dir in [-1.0_f32, 1.0] {
            for side in [-1.0_f32, 1.0] {
                ctx.DrawLine(
                    Vector2 {
                        X: cx + side * 3.0,
                        Y: cy + dir * 2.25,
                    },
                    Vector2 {
                        X: cx,
                        Y: cy + dir * 5.25,
                    },
                    &glyph,
                    1.5,
                    stroke,
                );
            }
        }
    }
    Ok(())
}

/// 畫開啟中的選單並登記命中區（最上層；由 `paint_manager_window` 在其他內容之後呼叫）。
/// 錨點控制項已不在畫面上時關閉選單。
///
/// # Safety
/// 呼叫端必須位於 `ctx` 有效的 `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn paint_menu(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    stroke: Option<&ID2D1StrokeStyle>,
    colors: &ManagerColors,
    ui: &mut ManagerUiState,
) -> Result<(), RenderError> {
    let Some(anchor_id) = ui.menu.as_ref().map(|m| m.anchor.clone()) else {
        return Ok(());
    };
    let anchor = ui
        .hits
        .iter()
        .rev()
        .find(|z| z.id == anchor_id)
        .map(|z| FocusRect::new(z.rect.left, z.rect.top, z.rect.right, z.rect.bottom));
    let Some(anchor) = anchor else {
        ui.close_menu();
        return Ok(());
    };
    let window = FocusRect::new(0.0, 0.0, ui.window_width_dip, ui.window_height_dip);
    let light = colors.window_bg.r > 0.5;
    let Some(menu) = ui.menu.as_mut() else {
        return Ok(());
    };
    let content_w = menu
        .content_w
        .unwrap_or_else(|| menu.measure_width(&gpu.dwrite_factory));
    menu.content_w = Some(content_w);
    menu.arrange(anchor, content_w, window);
    let Some(rect) = menu.rect else {
        return Ok(());
    };
    let t = menu.anim.current.clamp(0.0, 1.0);
    // SAFETY: 呼叫端保證位於有效繪製階段；圖層、裁切與座標轉換都成對還原。
    unsafe {
        if !colors.high_contrast {
            let alpha = if light {
                SHADOW_ALPHA.0
            } else {
                SHADOW_ALPHA.1
            };
            let rr = rounded(rect, RADIUS);
            let _ = draw_gaussian_shadow(ctx, &rr, SHADOW_SIGMA, alpha * t, 4.0);
        }
        let animated = t < 0.999;
        let mut previous = Matrix3x2::default();
        ctx.GetTransform(&raw mut previous);
        if animated {
            let scale = OPEN_SCALE + (1.0 - OPEN_SCALE) * t;
            // 從靠近控制項的那一角展開
            let origin = Vector2 {
                X: rect.right,
                Y: if rect.top >= anchor.bottom {
                    rect.top
                } else {
                    rect.bottom
                },
            };
            ctx.SetTransform(&(Matrix3x2::scale_around(scale, scale, origin) * previous));
            let layer = D2D1_LAYER_PARAMETERS1 {
                contentBounds: d2d(rect.inflate(2.0)),
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: t,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            ctx.PushLayer(&raw const layer, None);
        }
        let painted = paint_menu_body(ctx, gpu, stroke, colors, menu, rect, light);
        if animated {
            ctx.PopLayer();
            ctx.SetTransform(&raw const previous);
        }
        painted?;
    }
    // 命中區：先整個視窗（點外面 = 關閉），再是看得見的項目（後加入者優先）
    let view = menu.list_view();
    let mut zones = vec![HitZone {
        id: HitId::MenuBackdrop,
        rect: d2d(window),
    }];
    zones.push(HitZone {
        id: HitId::MenuPanel,
        rect: d2d(rect),
    });
    zones.extend(menu.items().filter_map(|(i, _)| {
        let visible = menu.row_rect(i)?.intersect(&view)?;
        Some(HitZone {
            id: HitId::MenuItem(i),
            rect: d2d(visible),
        })
    }));
    ui.hits.extend(zones);
    Ok(())
}

/// 浮在內容上面的不透明面板：底色與邊線，不含陰影。
unsafe fn paint_surface(
    ctx: &ID2D1DeviceContext,
    colors: &ManagerColors,
    rect: FocusRect,
    light: bool,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let rr = rounded(rect, RADIUS);
        ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, colors.sheet_bg)?);
        if colors.high_contrast {
            stroke_inset_rounded(ctx, d2d(rect), RADIUS, colors.card_border, 2.0)
        } else {
            let edge = if light {
                deskkit_common::ColorRgba::new(0.0, 0.0, 0.0, 0.10)
            } else {
                deskkit_common::ColorRgba::new(1.0, 1.0, 1.0, 0.14)
            };
            stroke_inset_rounded(ctx, d2d(rect), RADIUS, edge, 1.0)
        }
    }
}

/// 與選單相同的浮動面板（陰影、不透明的底與邊線），給不是選單的內容使用。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
pub unsafe fn paint_popover_surface(
    ctx: &ID2D1DeviceContext,
    colors: &ManagerColors,
    rect: FocusRect,
) -> Result<(), RenderError> {
    let light = colors.window_bg.r > 0.5;
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if !colors.high_contrast {
            let alpha = if light {
                SHADOW_ALPHA.0
            } else {
                SHADOW_ALPHA.1
            };
            let _ = draw_gaussian_shadow(ctx, &rounded(rect, RADIUS), SHADOW_SIGMA, alpha, 4.0);
        }
        paint_surface(ctx, colors, rect, light)
    }
}

/// 選單底板、項目與捲動提示。
unsafe fn paint_menu_body(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    stroke: Option<&ID2D1StrokeStyle>,
    colors: &ManagerColors,
    menu: &MenuPopover,
    rect: FocusRect,
    light: bool,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段；裁切成對推入與彈出。
    unsafe {
        paint_surface(ctx, colors, rect, light)?;
        let view = menu.list_view();
        ctx.PushAxisAlignedClip(&d2d(view), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let painted = paint_menu_rows(ctx, gpu, stroke, colors, menu, view);
        ctx.PopAxisAlignedClip();
        painted?;
        // 放不下全部項目時固定顯示捲軸：看得出下面還有
        let max = menu.max_scroll();
        if max > 1.0 {
            let total = view.height() + max;
            let thumb_h = (view.height() * view.height() / total).max(24.0);
            let top = view.top + (view.height() - thumb_h) * (menu.scroll / max);
            let thumb = rounded(
                FocusRect::new(rect.right - 4.5, top, rect.right - 1.5, top + thumb_h),
                1.5,
            );
            ctx.FillRoundedRectangle(&raw const thumb, &solid(ctx, colors.text_muted)?);
        }
    }
    Ok(())
}

/// 看得見的每一列。
#[allow(clippy::too_many_lines)]
unsafe fn paint_menu_rows(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    stroke: Option<&ID2D1StrokeStyle>,
    colors: &ManagerColors,
    menu: &MenuPopover,
    view: FocusRect,
) -> Result<(), RenderError> {
    let dwrite = &gpu.dwrite_factory;
    let inset = menu.text_inset();
    for (i, entry) in menu.entries.iter().enumerate() {
        let Some(row) = menu.row_rect(i).filter(|r| r.intersect(&view).is_some()) else {
            continue;
        };
        let MenuEntry::Item(item) = entry else {
            // SAFETY: 呼叫端保證位於有效繪製階段。
            unsafe {
                let y = f32::midpoint(row.top, row.bottom).round() + 0.5;
                ctx.DrawLine(
                    Vector2 {
                        X: row.left + 8.0,
                        Y: y,
                    },
                    Vector2 {
                        X: row.right - 8.0,
                        Y: y,
                    },
                    &solid(ctx, colors.hairline)?,
                    1.0,
                    None,
                );
            }
            continue;
        };
        let highlighted = menu.highlighted == Some(i) && !item.disabled;
        let (text, note) = if highlighted {
            (colors.accent_text, colors.accent_text)
        } else if item.disabled {
            (colors.disabled_text, colors.disabled_text)
        } else if item.destructive {
            (colors.danger_text, colors.text_secondary)
        } else {
            (colors.text_primary, colors.text_secondary)
        };
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            if highlighted {
                let rr = rounded(row, RADIUS - PAD_X);
                ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, colors.accent)?);
            }
            let surface = IconSurface {
                high_contrast: colors.high_contrast,
                // 淺色選單上要用標誌的深色配色；反白列是強調色底，用淺色配色
                light_surface: !highlighted && {
                    let ink = colors.text_primary;
                    ink.r + ink.g + ink.b < 1.5
                },
            };
            let mid = f32::midpoint(row.top, row.bottom);
            if item.checked {
                let _ = draw_vector_icon_on(
                    ctx,
                    gpu,
                    stroke,
                    "checkmark",
                    D2D_RECT_F {
                        left: row.left + 6.0,
                        top: mid - 6.0,
                        right: row.left + 18.0,
                        bottom: mid + 6.0,
                    },
                    text,
                    surface,
                );
            }
            if let Some(icon) = item.icon {
                let _ = draw_vector_icon_on(
                    ctx,
                    gpu,
                    stroke,
                    icon,
                    D2D_RECT_F {
                        left: row.left + inset - ICON_COL,
                        top: mid - 8.0,
                        right: row.left + inset - ICON_COL + 16.0,
                        bottom: mid + 8.0,
                    },
                    text,
                    surface,
                );
            }
            let mut label = D2D_RECT_F {
                left: row.left + inset,
                top: row.top,
                right: row.right - 10.0,
                bottom: row.bottom,
            };
            if !item.detail.is_empty() {
                // 名稱太長時省略名稱，次要文字一律完整
                let width = measure_ui_text(dwrite, &item.detail, 12.0, 400).ceil() + 1.0;
                let left = label.right - width;
                let rect = D2D_RECT_F { left, ..label };
                draw_ui_text(ctx, dwrite, &item.detail, 12.0, 400, rect, note, 0)?;
                label.right = left - DETAIL_GAP * 0.5;
            }
            if item.description.is_empty() {
                draw_ui_text(ctx, dwrite, &item.label, 13.0, 400, label, text, 0)?;
            } else {
                draw_ui_text(
                    ctx,
                    dwrite,
                    &item.label,
                    13.0,
                    400,
                    D2D_RECT_F {
                        top: row.top + 4.0,
                        bottom: row.top + 23.0,
                        ..label
                    },
                    text,
                    0,
                )?;
                let note = if highlighted {
                    scale_alpha(note, if colors.high_contrast { 1.0 } else { 0.9 })
                } else {
                    note
                };
                draw_ui_text(
                    ctx,
                    dwrite,
                    &item.description,
                    11.0,
                    400,
                    D2D_RECT_F {
                        top: row.top + 23.0,
                        bottom: row.bottom - 4.0,
                        ..label
                    },
                    note,
                    0,
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: FocusRect = FocusRect {
        left: 0.0,
        top: 0.0,
        right: 820.0,
        bottom: 580.0,
    };

    fn menu(entries: Vec<MenuEntry>) -> MenuPopover {
        MenuPopover::new(
            MenuOwner::ConfigChoice(0, "k".to_string()),
            HitId::ConfigDropdown(0, "k".to_string()),
            "測試",
            MenuKind::Choice,
            entries,
        )
    }

    fn item(id: &str, label: &str) -> MenuEntry {
        MenuEntry::Item(MenuItem::new(id, label))
    }

    fn checked(id: &str, label: &str) -> MenuEntry {
        MenuEntry::Item(MenuItem {
            checked: true,
            ..MenuItem::new(id, label)
        })
    }

    fn disabled(id: &str, label: &str) -> MenuEntry {
        MenuEntry::Item(MenuItem {
            disabled: true,
            ..MenuItem::new(id, label)
        })
    }

    /// 23 個分鐘數（與 AI 使用量的更新間隔相同），目前為第 `current` 個。
    fn intervals(current: usize) -> MenuPopover {
        menu(
            (1..=23)
                .map(|n| {
                    let minutes = (n * 5).to_string();
                    let label = format!("{minutes} 分鐘");
                    if n == current {
                        checked(&minutes, &label)
                    } else {
                        item(&minutes, &label)
                    }
                })
                .collect(),
        )
    }

    #[test]
    fn navigation_skips_separators_and_disabled_items_and_stops_at_the_ends() {
        let mut m = menu(vec![
            disabled("a", "停用"),
            item("b", "乙"),
            MenuEntry::Separator,
            disabled("c", "丙"),
            item("d", "丁"),
            item("e", "戊"),
        ]);
        // 沒有打勾的項目：從第一個可選的開始
        assert_eq!(m.highlighted, Some(1));
        m.step(1);
        assert_eq!(m.highlighted, Some(4));
        m.step(1);
        m.step(1);
        assert_eq!(m.highlighted, Some(5));
        m.edge(false);
        assert_eq!(m.highlighted, Some(1));
        m.step(-1);
        assert_eq!(m.highlighted, Some(1));
        m.edge(true);
        assert_eq!(m.highlighted, Some(5));
        // 停用的項目與分隔線不能反白
        assert!(!m.highlight(0, true));
        assert!(!m.highlight(2, true));
        assert!(!m.highlight(99, true));
        assert!(m.highlight_key("menu:d"));
        assert_eq!(m.highlighted, Some(4));
        assert!(!m.highlight_key("menu:c"));
        assert!(!m.highlight_key("nav:0"));
        // 全部停用：沒有反白，按鍵不會出錯
        let mut none = menu(vec![disabled("a", "停用")]);
        assert_eq!(none.highlighted, None);
        none.step(1);
        none.edge(true);
        assert_eq!(none.highlighted, None);
        let mut empty = menu(Vec::new());
        empty.step(-1);
        empty.page(true);
        assert!(!empty.type_ahead('a', Instant::now()));
        assert_eq!(empty.highlighted, None);
    }

    #[test]
    fn type_ahead_combines_quick_keys_cycles_on_repeats_and_falls_back_to_ids() {
        let now = Instant::now();
        let mut m = menu(vec![
            item("60", "一小時"),
            item("cpu", "CPU"),
            item("gpu", "GPU"),
            item("100", "Core 100"),
            item("10", "Core 10"),
            disabled("cd", "CD"),
        ]);
        // 不分大小寫；重複按同一個字元輪流選（停用的跳過）
        assert!(m.type_ahead('c', now));
        assert_eq!(m.highlighted, Some(1));
        assert!(m.type_ahead('c', now));
        assert_eq!(m.highlighted, Some(3));
        assert!(m.type_ahead('C', now));
        assert_eq!(m.highlighted, Some(4));
        // 1 秒後重新開始
        let later = now + Duration::from_secs(2);
        assert!(m.type_ahead('g', later));
        assert_eq!(m.highlighted, Some(2));
        // 連續輸入：比對整段開頭
        let later = later + Duration::from_secs(2);
        for ch in "core 10".chars() {
            m.type_ahead(ch, later);
        }
        assert_eq!(m.highlighted, Some(3));
        // 文字找不到時比對識別碼
        assert!(m.type_ahead('6', later + Duration::from_secs(2)));
        assert_eq!(m.highlighted, Some(0));
        // 控制字元與開頭的空白不算輸入；找不到時維持原位
        let t = later + Duration::from_secs(4);
        assert!(!m.type_ahead('\r', t));
        assert!(!m.type_ahead(' ', t));
        assert!(!m.type_ahead('z', t));
        assert_eq!(m.highlighted, Some(0));
    }

    #[test]
    fn typing_a_number_finds_the_exact_interval() {
        let now = Instant::now();
        let mut m = intervals(1);
        m.type_ahead('1', now);
        m.type_ahead('0', now);
        assert_eq!(m.item(1).map(|i| i.id.as_str()), Some("10"));
        assert_eq!(m.highlighted, Some(1));
        m.type_ahead('0', now);
        assert_eq!(
            m.highlighted.and_then(|i| m.item(i)).map(|i| i.id.as_str()),
            Some("100")
        );
    }

    #[test]
    fn menu_stays_inside_the_window_at_every_edge() {
        let area = WINDOW.inflate(-WINDOW_MARGIN + 0.01);
        for anchor in [
            FocusRect::new(600.0, 100.0, 700.0, 124.0),
            FocusRect::new(0.0, 0.0, 60.0, 24.0),
            FocusRect::new(760.0, 0.0, 820.0, 24.0),
            FocusRect::new(0.0, 556.0, 60.0, 580.0),
            FocusRect::new(760.0, 556.0, 820.0, 580.0),
            FocusRect::new(600.0, 280.0, 700.0, 304.0),
            // 控制項有一半在視窗外
            FocusRect::new(780.0, 570.0, 900.0, 594.0),
        ] {
            for size in [
                (120.0, 66.0),
                (340.0, 300.0),
                (200.0, 654.0),
                (900.0, 900.0),
            ] {
                let r = place_menu(anchor, size, WINDOW);
                assert!(
                    r.left >= area.left - 0.02
                        && r.top >= area.top - 0.02
                        && r.right <= area.right + 0.02
                        && r.bottom <= area.bottom + 0.02,
                    "{anchor:?} {size:?} -> {r:?}"
                );
                assert!(r.height() >= size.1.min(MIN_VISIBLE_H) - 0.01, "{r:?}");
            }
        }
    }

    #[test]
    fn a_long_menu_stays_under_its_button() {
        let ids: Vec<String> = (0..60).map(|i| i.to_string()).collect();
        let entries = ids.iter().map(|id| MenuEntry::Item(MenuItem::new(id, id)));
        let mut m = MenuPopover::new(
            MenuOwner::ListAdd(0, "cities".to_string()),
            HitId::CloseButton,
            "新增城市",
            MenuKind::Commands,
            entries.collect(),
        );
        m.arrange(FocusRect::new(600.0, 340.0, 700.0, 364.0), 160.0, WINDOW);
        let r = m.rect.expect("rect");
        assert_eq!(r.top, 368.0);
        assert!(
            r.bottom <= WINDOW.bottom && r.height() >= LONG_BELOW_H,
            "{r:?}"
        );
        // 下方連六項都放不下：翻到上方
        m.arrange(FocusRect::new(600.0, 500.0, 700.0, 524.0), 160.0, WINDOW);
        assert!(m.rect.is_some_and(|r| r.bottom <= 500.0));
    }

    #[test]
    fn menu_prefers_below_then_flips_up_then_shrinks() {
        let size = (160.0, 200.0);
        // 下方放得下：緊貼控制項下方，右緣對齊
        let r = place_menu(FocusRect::new(600.0, 100.0, 700.0, 124.0), size, WINDOW);
        assert_eq!(r, FocusRect::new(540.0, 128.0, 700.0, 328.0));
        // 靠近底部：翻到上方
        let r = place_menu(FocusRect::new(600.0, 500.0, 700.0, 524.0), size, WINDOW);
        assert_eq!(r, FocusRect::new(540.0, 296.0, 700.0, 496.0));
        // 兩邊都不夠：選較大的一邊並縮短，不蓋住控制項
        let tall = (160.0, 700.0);
        let r = place_menu(FocusRect::new(600.0, 200.0, 700.0, 224.0), tall, WINDOW);
        assert_eq!(r, FocusRect::new(540.0, 228.0, 700.0, 572.0));
        let r = place_menu(FocusRect::new(600.0, 400.0, 700.0, 424.0), tall, WINDOW);
        assert_eq!(r, FocusRect::new(540.0, 8.0, 700.0, 396.0));
        // 至少和控制項一樣寬
        let r = place_menu(FocusRect::new(400.0, 100.0, 700.0, 124.0), size, WINDOW);
        assert_eq!((r.left, r.right), (400.0, 700.0));
    }

    #[test]
    fn long_menu_opens_with_the_current_item_in_view_and_scrolls() {
        let anchor = FocusRect::new(600.0, 200.0, 700.0, 224.0);
        for current in [1, 12, 23] {
            let mut m = intervals(current);
            m.arrange(anchor, 160.0, WINDOW);
            assert!(m.max_scroll() > 0.0);
            let view = m.list_view();
            let row = m.row_rect(current - 1).expect("row");
            assert!(
                row.top >= view.top - 0.01 && row.bottom <= view.bottom + 0.01,
                "{current}: {row:?} {view:?}"
            );
        }
        let mut m = intervals(1);
        m.arrange(anchor, 160.0, WINDOW);
        // 方向鍵走出可視範圍時捲動剛好看得見
        m.edge(true);
        m.arrange(anchor, 160.0, WINDOW);
        assert!((m.scroll - m.max_scroll()).abs() < 0.01);
        assert_eq!(m.highlighted, Some(22));
        // 滾輪：夾在範圍內，反白不變；下一次繪製不會被拉回反白的位置
        assert!(m.scroll_by(-10_000.0));
        assert!(!m.scroll_by(-1.0));
        m.arrange(anchor, 160.0, WINDOW);
        assert!(m.scroll.abs() < 0.01);
        assert_eq!(m.highlighted, Some(22));
        // 翻頁一次移動不超過可見的列數
        m.edge(false);
        m.page(true);
        let moved = m.highlighted.expect("highlight");
        assert!(moved > 1 && moved < 13, "{moved}");
    }

    #[test]
    fn row_positions_follow_descriptions_and_separators() {
        let mut m = menu(vec![
            MenuEntry::Item(MenuItem {
                description: "上次同步 5 分鐘前".to_string(),
                ..MenuItem::new("a", "重新整理")
            }),
            MenuEntry::Separator,
            item("b", "中斷連線"),
        ]);
        m.arrange(FocusRect::new(600.0, 100.0, 700.0, 124.0), 160.0, WINDOW);
        let bounds = m.bounds().expect("bounds");
        assert!(
            (bounds.height() - (PAD_Y * 2.0 + ITEM_H_DESCRIBED + SEPARATOR_H + ITEM_H)).abs()
                < 0.01
        );
        assert!(m.max_scroll().abs() < 0.01);
        let last = m.row_rect(2).expect("row");
        assert!((bounds.bottom - PAD_Y - last.bottom).abs() < 0.01);
        assert_eq!(m.item_key(1), None);
    }
}
