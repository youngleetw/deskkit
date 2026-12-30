//! 管理中心的資訊架構：三個主要頁面、開啟時的初始頁面，以及可收合群組的狀態。
//!
//! 三個主要頁面對應側邊欄的三個固定列（[`SYS_NAV_LABELS`]）：
//! - 小工具：展示架（小工具庫，依類別篩選）＋每個小工具的獨立設定頁；
//! - 外觀：主題、強調色、色調、字型、桌面與自動啟動；
//! - 系統：軟體更新、通知、情境、堆疊、套件、診斷與關於。
//!
//! 次要內容收進可收合群組（漸進式揭露，`DESIGN_SYSTEM` §15）：預設收合，點擊群組標題展開；
//! 收合時群組內容不繪製，但浮動復原提示與復原時限不受影響。

#![forbid(unsafe_code)]

use deskkit_common::{CATEGORY_OTHER, CustomCategory};

use super::ManagerCenterInput;

/// 分頁：小工具（側邊欄第一列，開啟管理中心時的預設頁）。
pub const MANAGER_TAB_GALLERY: usize = 0;
/// 分頁：外觀。
pub const MANAGER_TAB_APPEARANCE: usize = 1;
/// 分頁：系統。
pub const MANAGER_TAB_PACKAGES: usize = 2;
/// 第一個小工具設定頁；第 `i` 個小工具（`ManagerCenterInput::widgets[i]`）的設定頁為此值 + `i`。
pub const MANAGER_FIRST_WIDGET_TAB: usize = 3;

/// `ManagerCenterInput::initial_widget_id` 的特殊值：開啟時直接切到「外觀」頁。
pub const MANAGER_FOCUS_APPEARANCE: &str = "@appearance";

/// `ManagerCenterInput::initial_widget_id` 的特殊值：切到「系統」頁，展開「情境」群組並捲到那裡。
pub const MANAGER_FOCUS_SCENES: &str = "@scenes";

/// 特殊值對應的主要頁面；不是特殊值（小工具的實例鍵）時為 `None`。
pub(super) fn focus_page(focus: &str) -> Option<usize> {
    match focus {
        MANAGER_FOCUS_APPEARANCE => Some(MANAGER_TAB_APPEARANCE),
        MANAGER_FOCUS_SCENES => Some(MANAGER_TAB_PACKAGES),
        _ => None,
    }
}

/// 側邊欄三個主要頁面（也是頁面標題），索引即分頁編號。
pub const SYS_NAV_LABELS: [&str; MANAGER_FIRST_WIDGET_TAB] = ["小工具", "外觀", "系統"];

/// 開啟時的分頁：指定了小工具且存在時切到它的設定頁，否則為小工具庫（歡迎說明也在那裡）。
pub(super) fn initial_tab_for(input: &ManagerCenterInput) -> usize {
    if let Some(tab) = input.initial_widget_id.as_deref().and_then(focus_page) {
        return tab;
    }
    input
        .initial_widget_id
        .as_deref()
        .and_then(|id| input.widgets.iter().position(|w| w.instance_key == id))
        .map_or(MANAGER_TAB_GALLERY, |i| i + MANAGER_FIRST_WIDGET_TAB)
}

/// 管理中心內的可收合群組（漸進式揭露）：次要內容預設收合，點擊群組標題展開。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollapsibleGroup {
    /// 系統頁的「情境」群組
    Scenes,
    /// 系統頁的「堆疊」群組
    Stacks,
    /// 系統頁的「通知」群組
    Notify,
    /// 系統頁的「已安裝」群組
    Installed,
    /// 系統頁的「自訂類別」群組
    Categories,
}

/// 所有可收合群組的收合狀態（跨重新整理保留）。
// 五個獨立的布林旗標各自對應一個群組，語意清晰，不併成位元組。
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollapsedGroups {
    pub scenes: bool,
    pub stacks: bool,
    pub notify: bool,
    pub installed: bool,
    pub categories: bool,
}

impl CollapsedGroups {
    /// 預設：情境／堆疊／通知收合；已安裝與自訂類別展開。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            scenes: true,
            stacks: true,
            notify: true,
            installed: false,
            categories: false,
        }
    }

    /// 切換指定群組的收合狀態。
    pub fn toggle(&mut self, group: CollapsibleGroup) {
        let slot = match group {
            CollapsibleGroup::Scenes => &mut self.scenes,
            CollapsibleGroup::Stacks => &mut self.stacks,
            CollapsibleGroup::Notify => &mut self.notify,
            CollapsibleGroup::Installed => &mut self.installed,
            CollapsibleGroup::Categories => &mut self.categories,
        };
        *slot = !*slot;
    }

    /// 指定群組是否收合。
    #[must_use]
    pub const fn collapsed(self, group: CollapsibleGroup) -> bool {
        match group {
            CollapsibleGroup::Scenes => self.scenes,
            CollapsibleGroup::Stacks => self.stacks,
            CollapsibleGroup::Notify => self.notify,
            CollapsibleGroup::Installed => self.installed,
            CollapsibleGroup::Categories => self.categories,
        }
    }
}

impl Default for CollapsedGroups {
    fn default() -> Self {
        Self::new()
    }
}

/// 展示架類別「全部」的識別鍵。
pub const SHELF_CATEGORY_ALL: &str = "all";

/// 側邊欄類別下方的「更多小工具」：列出還沒安裝的小工具，不是已安裝小工具的類別。
pub const SHELF_MORE: &str = "@more";
/// 它在側邊欄與標題上的名稱。
pub const SHELF_MORE_NAME: &str = "更多小工具";

/// 展示架的固定類別 `(識別鍵, 顯示名稱, 圓點色相, 包含的內建類別)`，依側邊欄順序。
///
/// 依「拿來做什麼」分：看電腦狀態的都在「系統監測」，按了會有動作的在「控制與捷徑」；用途不同的
/// （天氣、股市、AI）各自一類，不湊在一起。
const SHELF_CATEGORIES: [(&str, &str, u16, &[&str]); 8] = [
    ("system", "系統監測", 211, &["system", "storage", "power"]),
    ("tools", "控制與捷徑", 50, &["tools"]),
    ("time", "時間與計時", 28, &["time"]),
    ("focus", "待辦與便條", 4, &["focus"]),
    ("media", "影音與相片", 330, &["media"]),
    ("life", "天氣與生活", 192, &["life"]),
    ("finance", "股市與財經", 145, &["finance"]),
    ("ai", "AI 使用量", 280, &["ai"]),
];

/// 側邊欄「小工具庫」的一個類別。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfCategoryRow {
    /// 識別鍵（自訂類別為它的 ID）
    pub id: String,
    /// 顯示名稱
    pub name: String,
    /// 圓點色相（`None` 為中性色：全部、未分類）
    pub hue: Option<u16>,
}

/// 側邊欄列出的類別：全部、固定類別、使用者自訂類別，以及有未分類的小工具時的「未分類」。
#[must_use]
pub fn shelf_categories(custom: &[CustomCategory], has_other: bool) -> Vec<ShelfCategoryRow> {
    let row = |id: &str, name: &str, hue: Option<u16>| ShelfCategoryRow {
        id: id.to_string(),
        name: name.to_string(),
        hue,
    };
    let mut rows = vec![row(SHELF_CATEGORY_ALL, "全部", None)];
    rows.extend(
        SHELF_CATEGORIES
            .iter()
            .map(|(id, name, hue, _)| row(id, name, Some(*hue))),
    );
    rows.extend(
        custom
            .iter()
            .map(|c| row(&c.id, &c.name, Some(c.color_hue % 360))),
    );
    if has_other {
        rows.push(row(CATEGORY_OTHER, "未分類", None));
    }
    rows
}

/// 小工具的類別（`ManagerWidgetEntry::category_id`）在展示架上屬於哪一個類別；自訂類別已刪除時為未分類。
#[must_use]
pub fn shelf_category_of(category_id: &str, custom: &[CustomCategory]) -> String {
    if let Some((id, ..)) = SHELF_CATEGORIES
        .iter()
        .find(|(_, _, _, members)| members.contains(&category_id))
    {
        return (*id).to_string();
    }
    if custom.iter().any(|c| c.id == category_id) {
        return category_id.to_string();
    }
    CATEGORY_OTHER.to_string()
}

#[cfg(test)]
mod tests {
    use deskkit_common::{all_category_descriptors, family::registry::FAMILIES};

    use super::*;

    fn custom() -> CustomCategory {
        CustomCategory {
            id: "custom:1".to_string(),
            name: "工作".to_string(),
            color_hue: 400,
        }
    }

    #[test]
    fn every_builtin_and_family_category_has_a_place_on_the_shelf() {
        let rows = shelf_categories(&[], true);
        let listed = |id: &str| rows.iter().any(|row| row.id == id);
        for category in all_category_descriptors(&[]) {
            let shelf = shelf_category_of(&category.id, &[]);
            assert!(listed(&shelf), "{} → {shelf}", category.id);
            assert_eq!(shelf == CATEGORY_OTHER, category.id == CATEGORY_OTHER);
        }
        // 官方家族都有自己的類別，不會落到未分類
        for family in FAMILIES {
            let shelf = shelf_category_of(family.category_id, &[]);
            assert_ne!(shelf, CATEGORY_OTHER, "{}", family.id);
        }
        // 磁碟、網路與電量都是「看電腦狀態」
        for category in ["system", "storage", "power"] {
            assert_eq!(shelf_category_of(category, &[]), "system");
        }
        // 用途不同的不湊在一起
        let apart = ["life", "finance", "ai", "tools"].map(|c| shelf_category_of(c, &[]));
        let mut distinct = apart.to_vec();
        distinct.dedup();
        assert_eq!(distinct.len(), apart.len());
    }

    #[test]
    fn categories_list_all_first_then_custom_and_uncategorised_when_needed() {
        let names = |rows: &[ShelfCategoryRow]| -> Vec<String> {
            rows.iter().map(|r| r.name.clone()).collect()
        };
        assert_eq!(
            names(&shelf_categories(&[], false)),
            [
                "全部",
                "系統監測",
                "控制與捷徑",
                "時間與計時",
                "待辦與便條",
                "影音與相片",
                "天氣與生活",
                "股市與財經",
                "AI 使用量"
            ]
        );
        let rows = shelf_categories(&[custom()], true);
        assert_eq!(names(&rows)[9..], ["工作", "未分類"]);
        assert_eq!(rows[9].hue, Some(40));
        assert_eq!(shelf_category_of("custom:1", &[custom()]), "custom:1");
        // 自訂類別刪除後，原本的小工具回到未分類
        assert_eq!(shelf_category_of("custom:1", &[]), CATEGORY_OTHER);
    }
}
