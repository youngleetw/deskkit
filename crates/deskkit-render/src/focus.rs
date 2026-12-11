//! 鍵盤焦點模型（純邏輯，不依賴 Win32）：由「可聚焦項目清單」計算 Tab／Shift+Tab、方向鍵與清單變動後的下一個焦點。
//!
//! - **Tab 順序**：呼叫端依視覺順序提供項目（可用 [`sort_reading_order`] 由上到下、由左到右排序）。
//!   同一分組（例如側邊欄、分段控制）只算一個 Tab 停駐點：焦點已在組內時停在目前項目，否則停在已選取的項目，
//!   都沒有時停在第一個可用項目（與 Windows 選項按鈕群組、macOS 鍵盤導覽相同）。
//! - **方向鍵**：只在焦點所屬分組內移動，不換組、不循環。
//! - **停用項目**一律跳過。
//! - **面板陷阱**：[`FocusState::sync`] 在對話面板開啟時記住原本的焦點並移到預設項目；面板關閉後還原。
//!   呼叫端在面板開啟期間只提供面板內的項目，Tab 因此只在面板內循環。
//! - **清單變動**：焦點項目消失時改到原位置附近的可用項目（[`reconcile`]）。

#![forbid(unsafe_code)]

/// 項目在視窗中的範圍（DIP，視窗用戶區座標）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FocusRect {
    /// 左緣
    pub left: f32,
    /// 上緣
    pub top: f32,
    /// 右緣
    pub right: f32,
    /// 下緣
    pub bottom: f32,
}

impl FocusRect {
    /// 由四邊建立。
    #[must_use]
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// 寬度（不為負）。
    #[must_use]
    pub fn width(&self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    /// 高度（不為負）。
    #[must_use]
    pub fn height(&self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    /// 點 `(x, y)` 是否在範圍內（含邊界）。
    #[must_use]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }

    /// 與另一個範圍的交集；沒有交集時回傳 `None`。
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let r = Self::new(
            self.left.max(other.left),
            self.top.max(other.top),
            self.right.min(other.right),
            self.bottom.min(other.bottom),
        );
        (r.right > r.left && r.bottom > r.top).then_some(r)
    }

    /// 四邊各向外擴張 `d`（負值為內縮）。
    #[must_use]
    pub fn inflate(&self, d: f32) -> Self {
        Self::new(self.left - d, self.top - d, self.right + d, self.bottom + d)
    }
}

/// 一個可聚焦的項目。
#[derive(Debug, Clone, PartialEq)]
pub struct FocusItem<K> {
    /// 穩定識別碼（跨重繪不變）
    pub key: K,
    /// 分組（方向鍵在組內移動；整組只算一個 Tab 停駐點）；`None` 表示獨立項目
    pub group: Option<u32>,
    /// 視覺範圍
    pub rect: FocusRect,
    /// 是否可用（停用的項目一律跳過）
    pub enabled: bool,
    /// 是否為組內目前選取的項目（Tab 進入分組時停在這裡）
    pub selected: bool,
}

/// 同一列的容許高低差（DIP）：上緣相差不超過此值的項目視為同一列，依左緣排序。
pub const ROW_TOLERANCE_DIP: f32 = 10.0;

/// 依閱讀順序（由上到下、同一列由左到右）就地排序；排序是穩定的。
pub fn sort_reading_order<K>(items: &mut Vec<FocusItem<K>>) {
    items.sort_by(|a, b| {
        a.rect
            .top
            .total_cmp(&b.rect.top)
            .then(a.rect.left.total_cmp(&b.rect.left))
    });
    // 以列的第一個項目為基準分列：上緣在基準 + 容許值內者同列
    let mut bands: Vec<usize> = Vec::with_capacity(items.len());
    let mut band = 0usize;
    let mut band_top = f32::NEG_INFINITY;
    for item in items.iter() {
        if item.rect.top - band_top > ROW_TOLERANCE_DIP {
            if band_top.is_finite() {
                band += 1;
            }
            band_top = item.rect.top;
        }
        bands.push(band);
    }
    let mut keyed: Vec<(usize, FocusItem<K>)> = bands.into_iter().zip(items.drain(..)).collect();
    keyed.sort_by(|(ba, a), (bb, b)| ba.cmp(bb).then(a.rect.left.total_cmp(&b.rect.left)));
    items.extend(keyed.into_iter().map(|(_, item)| item));
}

/// Tab 方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabDirection {
    /// Tab
    Forward,
    /// Shift+Tab
    Backward,
}

fn position<K: PartialEq>(items: &[FocusItem<K>], key: &K) -> Option<usize> {
    items.iter().position(|i| &i.key == key)
}

/// 目前的 Tab 停駐點（項目索引，依清單順序）。
fn tab_stops<K: PartialEq>(items: &[FocusItem<K>], current: Option<&K>) -> Vec<usize> {
    let current_idx = current.and_then(|k| position(items, k));
    let mut stops = Vec::with_capacity(items.len());
    let mut seen_groups: Vec<u32> = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        if !item.enabled {
            continue;
        }
        let Some(group) = item.group else {
            stops.push(idx);
            continue;
        };
        if seen_groups.contains(&group) {
            continue;
        }
        seen_groups.push(group);
        let members = || {
            items
                .iter()
                .enumerate()
                .filter(move |(_, m)| m.enabled && m.group == Some(group))
        };
        let rep = current_idx
            .filter(|&c| items[c].enabled && items[c].group == Some(group))
            .or_else(|| members().find(|(_, m)| m.selected).map(|(i, _)| i))
            .or_else(|| members().next().map(|(i, _)| i));
        if let Some(rep) = rep {
            stops.push(rep);
        }
    }
    stops
}

/// Tab／Shift+Tab 之後的焦點；最後一個停駐點之後回到第一個（循環）。沒有任何可用項目時回傳 `None`。
#[must_use]
pub fn next_tab_stop<K: Clone + PartialEq>(
    items: &[FocusItem<K>],
    current: Option<&K>,
    direction: TabDirection,
) -> Option<K> {
    let stops = tab_stops(items, current);
    if stops.is_empty() {
        return None;
    }
    let current_idx = current.and_then(|k| position(items, k));
    // 焦點在分組內時，以該組的停駐點為目前位置
    let at = current_idx.and_then(|c| {
        stops
            .iter()
            .position(|&s| s == c || (items[c].group.is_some() && items[s].group == items[c].group))
    });
    let len = stops.len();
    let next = match (at, direction) {
        (None, TabDirection::Forward) => 0,
        (None, TabDirection::Backward) => len - 1,
        (Some(p), TabDirection::Forward) => (p + 1) % len,
        (Some(p), TabDirection::Backward) => (p + len - 1) % len,
    };
    stops.get(next).map(|&i| items[i].key.clone())
}

/// 在焦點所屬分組內移動 `delta` 個可用項目（方向鍵）；到頭時停住、不循環。
/// 焦點不在任何分組內時回傳 `None`（呼叫端可改做捲動等其他動作）。
#[must_use]
pub fn step_in_group<K: Clone + PartialEq>(
    items: &[FocusItem<K>],
    current: &K,
    delta: isize,
) -> Option<K> {
    let idx = position(items, current)?;
    let group = items[idx].group?;
    let members: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(i, m)| m.group == Some(group) && (m.enabled || *i == idx))
        .map(|(i, _)| i)
        .collect();
    let pos = members.iter().position(|&m| m == idx)?;
    let target = pos
        .saturating_add_signed(delta)
        .min(members.len().saturating_sub(1));
    let target_idx = members.get(target).copied()?;
    if items[target_idx].enabled {
        Some(items[target_idx].key.clone())
    } else {
        Some(current.clone())
    }
}

/// 分組內的第一個（`last = false`）或最後一個（`last = true`）可用項目（Home／End）。
#[must_use]
pub fn group_edge<K: Clone + PartialEq>(
    items: &[FocusItem<K>],
    current: &K,
    last: bool,
) -> Option<K> {
    let idx = position(items, current)?;
    let group = items[idx].group?;
    let mut members = items.iter().filter(|m| m.enabled && m.group == Some(group));
    let found = if last {
        members.next_back()
    } else {
        members.next()
    };
    found.map(|m| m.key.clone())
}

/// 項目清單改變後的焦點：原焦點仍在且可用時保留；已停用時改到它之後（再來是之前）最近的可用項目；
/// 已消失時以它原本的索引 `last_index` 為起點找最近的可用項目。清單沒有可用項目時回傳 `None`。
#[must_use]
pub fn reconcile<K: Clone + PartialEq>(
    items: &[FocusItem<K>],
    current: Option<&K>,
    last_index: Option<usize>,
) -> Option<K> {
    let current = current?;
    let start = match position(items, current) {
        Some(i) if items[i].enabled => return Some(current.clone()),
        Some(i) => i,
        None => last_index.unwrap_or(0).min(items.len().checked_sub(1)?),
    };
    items[start..]
        .iter()
        .chain(items[..start].iter().rev())
        .find(|i| i.enabled)
        .map(|i| i.key.clone())
}

/// 視窗的鍵盤焦點狀態。
#[derive(Debug, Clone, PartialEq)]
pub struct FocusState<K> {
    /// 目前焦點
    pub current: Option<K>,
    /// 是否顯示焦點環（只在鍵盤操作後顯示；滑鼠點擊後隱藏）
    pub visible: bool,
    /// 焦點在上一份清單中的索引（項目消失時據此找鄰近項目）
    last_index: Option<usize>,
    /// 對話面板開啟前的焦點（面板關閉後還原）
    saved: Option<K>,
    /// 對話面板是否開啟中
    trapped: bool,
}

impl<K> Default for FocusState<K> {
    fn default() -> Self {
        Self {
            current: None,
            visible: false,
            last_index: None,
            saved: None,
            trapped: false,
        }
    }
}

impl<K: Clone + PartialEq> FocusState<K> {
    /// 對話面板是否開啟中（最近一次 [`Self::sync`] 的狀態）。
    #[must_use]
    #[cfg(test)]
    pub const fn trapped(&self) -> bool {
        self.trapped
    }

    /// 設定焦點（鍵盤或滑鼠選定某個項目）。
    pub fn set(&mut self, key: Option<K>) {
        self.current = key;
    }

    /// 每次重繪後以最新的項目清單同步焦點；焦點改變時回傳 `true`。
    ///
    /// `dialog_default` 為 `Some` 表示對話面板開啟中（`items` 應只含面板內的項目）：剛開啟時記住原本的焦點並移到
    /// 預設項目；關閉（`None`）時還原開啟前的焦點。
    pub fn sync(&mut self, items: &[FocusItem<K>], dialog_default: Option<&K>) -> bool {
        let before = self.current.clone();
        match (dialog_default, self.trapped) {
            (Some(default), false) => {
                self.saved = self.current.take();
                self.current = Some(default.clone());
                self.last_index = None;
                self.trapped = true;
            }
            (None, true) => {
                self.current = self.saved.take();
                self.last_index = None;
                self.trapped = false;
            }
            _ => {}
        }
        self.current = reconcile(items, self.current.as_ref(), self.last_index);
        self.last_index = self
            .current
            .as_ref()
            .and_then(|k| position(items, k))
            .or(self.last_index);
        before != self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &'static str, group: Option<u32>, top: f32, left: f32) -> FocusItem<&'static str> {
        FocusItem {
            key,
            group,
            rect: FocusRect::new(left, top, left + 40.0, top + 20.0),
            enabled: true,
            selected: false,
        }
    }

    fn sidebar_and_content() -> Vec<FocusItem<&'static str>> {
        let mut items = vec![
            item("nav0", Some(1), 44.0, 10.0),
            item("nav1", Some(1), 72.0, 10.0),
            item("nav2", Some(1), 130.0, 10.0),
            item("toggle", None, 100.0, 300.0),
            item("seg0", Some(2), 160.0, 400.0),
            item("seg1", Some(2), 160.0, 440.0),
            item("seg2", Some(2), 160.0, 480.0),
            item("button", None, 220.0, 500.0),
        ];
        items[1].selected = true;
        items[5].selected = true;
        items
    }

    #[test]
    fn tab_visits_each_group_once_in_order_and_wraps() {
        let items = sidebar_and_content();
        let mut focus: Option<&str> = None;
        let mut visited = Vec::new();
        for _ in 0..5 {
            focus = next_tab_stop(&items, focus.as_ref(), TabDirection::Forward);
            visited.push(focus.unwrap_or("none"));
        }
        // 側邊欄與分段控制都停在已選取的項目；最後一個之後回到第一個
        assert_eq!(visited, ["nav1", "toggle", "seg1", "button", "nav1"]);
    }

    #[test]
    fn shift_tab_goes_backwards_and_starts_from_the_end() {
        let items = sidebar_and_content();
        let first = next_tab_stop(&items, None, TabDirection::Backward);
        assert_eq!(first, Some("button"));
        let prev = next_tab_stop(&items, first.as_ref(), TabDirection::Backward);
        assert_eq!(prev, Some("seg1"));
        let wrap = next_tab_stop(&items, Some(&"nav1"), TabDirection::Backward);
        assert_eq!(wrap, Some("button"));
    }

    #[test]
    fn tab_from_a_non_selected_group_member_leaves_the_group() {
        let items = sidebar_and_content();
        // 方向鍵把焦點移到未選取的 nav2 後按 Tab：離開側邊欄
        assert_eq!(
            next_tab_stop(&items, Some(&"nav2"), TabDirection::Forward),
            Some("toggle")
        );
        // 從後面 Shift+Tab 回到側邊欄時停在已選取的 nav1
        assert_eq!(
            next_tab_stop(&items, Some(&"toggle"), TabDirection::Backward),
            Some("nav1")
        );
    }

    #[test]
    fn arrows_move_within_the_group_only_without_wrapping() {
        let items = sidebar_and_content();
        assert_eq!(step_in_group(&items, &"seg1", 1), Some("seg2"));
        assert_eq!(step_in_group(&items, &"seg2", 1), Some("seg2"));
        assert_eq!(step_in_group(&items, &"seg0", -1), Some("seg0"));
        assert_eq!(step_in_group(&items, &"nav0", 2), Some("nav2"));
        // 不在分組內：交給呼叫端
        assert_eq!(step_in_group(&items, &"toggle", 1), None);
        assert_eq!(group_edge(&items, &"seg1", true), Some("seg2"));
        assert_eq!(group_edge(&items, &"nav2", false), Some("nav0"));
    }

    #[test]
    fn disabled_items_are_skipped_by_tab_and_arrows() {
        let mut items = sidebar_and_content();
        items[3].enabled = false; // toggle
        items[5].enabled = false; // seg1（已選取但停用）
        assert_eq!(
            next_tab_stop(&items, Some(&"nav1"), TabDirection::Forward),
            Some("seg0")
        );
        assert_eq!(step_in_group(&items, &"seg0", 1), Some("seg2"));
        // 整組停用：整組跳過
        for i in &mut items[4..7] {
            i.enabled = false;
        }
        assert_eq!(
            next_tab_stop(&items, Some(&"nav1"), TabDirection::Forward),
            Some("button")
        );
        // 全部停用：沒有焦點
        for i in &mut items {
            i.enabled = false;
        }
        assert_eq!(next_tab_stop(&items, None, TabDirection::Forward), None);
    }

    #[test]
    fn reading_order_sorts_rows_top_to_bottom_and_left_to_right() {
        // 同一列（上緣相差 8 DIP）的按鈕原本由右到左加入；列表列（較高）在左
        let mut items = vec![
            item("remove", None, 108.0, 600.0),
            item("retry", None, 108.0, 520.0),
            item("row", None, 100.0, 248.0),
            item("header", None, 8.0, 700.0),
            item("below", None, 160.0, 248.0),
        ];
        sort_reading_order(&mut items);
        let keys: Vec<&str> = items.iter().map(|i| i.key).collect();
        assert_eq!(keys, ["header", "row", "retry", "remove", "below"]);
    }

    #[test]
    fn reconcile_keeps_present_focus_and_falls_back_to_the_neighbour() {
        let items = sidebar_and_content();
        assert_eq!(reconcile(&items, Some(&"seg2"), Some(6)), Some("seg2"));
        // 原焦點消失：以原索引附近的可用項目代替
        assert_eq!(reconcile(&items, Some(&"gone"), Some(3)), Some("toggle"));
        // 原索引超出新清單：取最後一個
        assert_eq!(reconcile(&items, Some(&"gone"), Some(99)), Some("button"));
        // 原焦點變成停用：往後找，沒有就往前
        let mut disabled = items.clone();
        disabled[7].enabled = false;
        assert_eq!(reconcile(&disabled, Some(&"button"), Some(7)), Some("seg2"));
        // 沒有焦點：維持沒有焦點
        assert_eq!(reconcile(&items, None, Some(2)), None);
        assert_eq!(reconcile::<&str>(&[], Some(&"x"), Some(0)), None);
    }

    #[test]
    fn dialog_traps_focus_on_its_default_and_restores_on_close() {
        let page = sidebar_and_content();
        let mut state = FocusState::default();
        state.set(Some("button"));
        assert!(!state.sync(&page, None));
        // 面板開啟：只提供面板內的項目，焦點移到預設的「取消」
        let dialog = vec![
            item("cancel", None, 500.0, 300.0),
            item("install", None, 500.0, 400.0),
        ];
        assert!(state.sync(&dialog, Some(&"cancel")));
        assert_eq!(state.current, Some("cancel"));
        assert!(state.trapped());
        // Tab 只在面板內循環
        let next = next_tab_stop(&dialog, state.current.as_ref(), TabDirection::Forward);
        assert_eq!(next, Some("install"));
        assert_eq!(
            next_tab_stop(&dialog, next.as_ref(), TabDirection::Forward),
            Some("cancel")
        );
        state.set(next);
        // 面板仍開啟時的重繪不會把焦點拉回預設項目
        assert!(!state.sync(&dialog, Some(&"cancel")));
        assert_eq!(state.current, Some("install"));
        // 面板關閉：回到開啟它的控制項
        assert!(state.sync(&page, None));
        assert_eq!(state.current, Some("button"));
        assert!(!state.trapped());
    }

    #[test]
    fn focus_survives_list_changes_by_index() {
        let page = sidebar_and_content();
        let mut state = FocusState::default();
        state.set(Some("seg2"));
        let _ = state.sync(&page, None);
        // 換頁後 seg2 不見了：改到同位置附近的項目
        let shorter: Vec<_> = page.iter().take(5).cloned().collect();
        assert!(state.sync(&shorter, None));
        assert_eq!(state.current, Some("seg0"));
    }

    #[test]
    fn rect_helpers_behave() {
        let r = FocusRect::new(0.0, 0.0, 10.0, 10.0);
        assert!(r.contains(10.0, 0.0));
        assert!(!r.contains(10.5, 0.0));
        assert_eq!(
            r.intersect(&FocusRect::new(5.0, 5.0, 20.0, 20.0)),
            Some(FocusRect::new(5.0, 5.0, 10.0, 10.0))
        );
        assert_eq!(r.intersect(&FocusRect::new(11.0, 0.0, 20.0, 5.0)), None);
        assert!((r.inflate(2.0).width() - 14.0).abs() < f32::EPSILON);
    }
}
