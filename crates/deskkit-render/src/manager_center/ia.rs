//! 管理中心的資訊架構：三個主要頁面、開啟時的初始頁面，以及可收合群組的狀態。
//!
//! 三個主要頁面對應側邊欄的三個固定列（[`SYS_NAV_LABELS`]）：
//! - 小工具：小工具庫＋每個小工具的獨立設定頁；
//! - 外觀：主題、強調色、色調、字型、桌面與自動啟動；
//! - 系統：軟體更新、通知、情境、堆疊、套件、診斷與關於。
//!
//! 次要內容收進可收合群組（漸進式揭露，`DESIGN_SYSTEM` §15）：預設收合，點擊群組標題展開；
//! 收合時群組內容不繪製，但浮動復原提示與復原時限不受影響。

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

/// 側邊欄三個主要頁面（也是頁面標題），索引即分頁編號。
pub const SYS_NAV_LABELS: [&str; MANAGER_FIRST_WIDGET_TAB] = ["小工具", "外觀", "系統"];

/// 開啟時的分頁：指定了小工具且存在時切到它的設定頁，否則為小工具庫（歡迎說明也在那裡）。
pub(super) fn initial_tab_for(input: &ManagerCenterInput) -> usize {
    if input.initial_widget_id.as_deref() == Some(MANAGER_FOCUS_APPEARANCE) {
        return MANAGER_TAB_APPEARANCE;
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
