//! 展示架（小工具庫）與側邊欄的純邏輯（不呼叫任何 Win32 API）：搜尋、側邊欄列、每個套件的顯示方式、
//! 版面計算，以及縮圖快取的鍵與失效規則。
//!
//! - **搜尋**：比對名稱、說明、套件 ID、類別與模式（含別名），不分大小寫；查詢以空白分成多個詞，
//!   每個詞都要比對得到。只命中一個模式時，展示架直接選到該模式。
//! - **側邊欄**：雙視圖——「桌面中」列已啟用的實例（依家族順序 → 款式順序 → 顯示名排序），
//!   「小工具庫」列類別（見 [`super::ia`]）；排序規則由呼叫端傳入（見 `collate`）。
//! - **展示架版面**：每個套件一個區塊，卡片維持實際比例；整個展示架共用一個比例（0.72–0.78，隨視窗
//!   寬度填滿一列）。同一列的卡片底部對齊，名稱與「加入」各在同一條線上。
//! - **縮圖快取**：鍵包含套件 ID、尺寸、外觀（主題與高對比系統色）、設定內容、套件內容標記與縮放比；
//!   任一項改變就是新鍵。同一個小工具同一尺寸只保留最新的一張，新縮圖完成前先顯示舊的（不閃爍佔位框）。

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use deskkit_common::{
    ThemeMode, WidgetManifest, WidgetSize, WidgetToneConfig,
    family::{
        migration::{LEGACY_MIGRATION_MAP, LegacyPackage, legacy_package},
        registry::{FAMILIES, MODE_CONFIG_KEY, VARIANTS, family_of_package, modes_of_package},
    },
};

use crate::focus::FocusRect;

/// 展示架卡片相對於桌面實際大小的比例範圍（視窗寬度決定，見 [`shelf_scale`]）。
pub const SHELF_SCALE_MIN: f32 = 0.72;
/// 展示架卡片比例的上限。
pub const SHELF_SCALE_MAX: f32 = 0.78;
/// 縮圖的基準比例（展示架比例的中間值）：縮圖快取記錄的陰影外擴與像素密度都以它為準，
/// 繪製時依實際顯示比例換算。
pub const THUMB_SCALE: f32 = 0.75;
/// 設定頁頂端預覽的顯示比例上限：接近實際尺寸，小字讀得清楚（縮圖也以此密度產生，放大不糊）。
pub const DETAIL_PREVIEW_SCALE: f32 = 0.9;
/// 縮圖渲染時保留給陰影的外擴邊（卡片 DIP；縮小前）。
pub const THUMB_OUTSET_DIP: f32 = 16.0;
/// 區塊的內距（與群組卡片相同）。
pub const BLOCK_PAD: f32 = 16.0;
/// 區塊標題列（圖示、名稱、一句說明與「設定…」）的高度。
pub const BLOCK_HEADER_H: f32 = 60.0;
/// 說明在標題列放不下一行時，多排一行增加的高度。
pub const BLOCK_DESC_LINE_H: f32 = 17.0;
/// 模式與尺寸膠囊、顯示方式切換鈕的高度。
pub const PILL_H: f32 = 24.0;
/// 膠囊之間的距離（水平與換行）。
pub const PILL_GAP: f32 = 6.0;
/// 膠囊與右側切換鈕的最小距離。
const PILL_TOGGLE_GAP: f32 = 16.0;
/// 膠囊列與卡片之間的距離。
const CONTROLS_GAP: f32 = 16.0;
/// 卡片之間的水平間距。
pub const CARD_GAP_X: f32 = 16.0;
/// 卡片列之間的垂直間距。
const CARD_GAP_Y: f32 = 20.0;
/// 每格的最小寬度：小型卡片下方的「加入」與「桌面 N 個」放得下。
const CELL_MIN_W: f32 = 124.0;
/// 卡片與名稱列的距離。
const TITLE_GAP: f32 = 8.0;
/// 名稱列高度。
const TITLE_H: f32 = 18.0;
/// 名稱列與「加入」的距離。
const ACTION_GAP: f32 = 4.0;
/// 「加入」列高度。
const ACTION_H: f32 = 24.0;
/// 設定頁預覽下方說明的高度（預覽與說明間另留 [`THUMB_LABEL_GAP`]）。
pub const THUMB_LABEL_H: f32 = 18.0;
/// 設定頁預覽與說明之間的距離。
pub const THUMB_LABEL_GAP: f32 = 8.0;
/// 載入失敗或不相容的區塊：原因說明與按鈕列的高度（取代卡片）。
pub const FAILED_BODY_H: f32 = 76.0;
/// 區塊之間的距離。
pub const BLOCK_GAP: f32 = 12.0;

/// 尺寸的完整名稱（展示架卡片、螢幕閱讀器朗讀）。
#[must_use]
pub const fn size_name(size: WidgetSize) -> &'static str {
    match size {
        WidgetSize::Small2x2 => "小型 2×2",
        WidgetSize::Medium4x2 => "中型 4×2",
        WidgetSize::Large4x4 => "大型 4×4",
        WidgetSize::XLarge6x4 => "寬型 6×4",
    }
}

// ---------------------------------------------------------------------------------------------
// 搜尋
// ---------------------------------------------------------------------------------------------

/// 把使用者輸入整理成搜尋詞：去掉頭尾空白、轉小寫、以空白切開。
#[must_use]
pub fn query_terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect()
}

/// 展示架搜尋比對的一個套件。
#[derive(Debug, Clone, Copy)]
pub struct ShelfPackage<'a> {
    /// 套件 ID
    pub id: &'a str,
    /// 名稱
    pub name: &'a str,
    /// 一句說明
    pub description: &'a str,
    /// 類別名稱
    pub category: &'a str,
    /// 可切換的模式（見 [`shelf_modes`]）
    pub modes: &'a [(String, String)],
}

/// 搜尋命中：整個套件，或只命中其中一個模式（展示架直接選到該模式）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShelfMatch {
    /// 命中套件（顯示方式不變）
    Package,
    /// 命中單一模式（`mode` 設定值）
    Mode(String),
}

/// 一個模式可搜尋的文字（小寫）：設定值、選項名稱，以及註冊表的款式名稱、別名與整併前套件 ID 的尾段。
fn mode_fields(package: &str, mode: &str, label: &str) -> Vec<String> {
    let mut fields = vec![mode.to_lowercase(), label.to_lowercase()];
    if let Some(variant) = modes_of_package(package).find(|v| v.id == mode) {
        fields.push(variant.name.to_lowercase());
        fields.extend(variant.aliases.iter().map(|a| a.to_lowercase()));
        fields.extend(
            LEGACY_MIGRATION_MAP
                .iter()
                .filter(|l| l.package_id == package && l.mode == mode)
                .filter_map(|l| l.legacy_id.rsplit('.').next())
                .map(str::to_lowercase),
        );
    }
    fields
}

/// 套件是否符合搜尋詞（不分大小寫，每個詞都要比對得到；沒有搜尋詞時全部符合）。
///
/// 依序判斷：名稱、類別與家族別名命中 → [`ShelfMatch::Package`]；只命中一個模式（或查詢與某個模式的
/// 名稱、別名完全相同）→ [`ShelfMatch::Mode`]；其餘在說明或套件 ID 命中 → [`ShelfMatch::Package`]。
#[must_use]
pub fn match_shelf_package(terms: &[String], package: &ShelfPackage<'_>) -> Option<ShelfMatch> {
    if terms.is_empty() {
        return Some(ShelfMatch::Package);
    }
    let any = |fields: &[String], term: &str| fields.iter().any(|f| f.contains(term));
    let mut names = vec![package.name.to_lowercase(), package.category.to_lowercase()];
    if let Some(family) = FAMILIES.iter().find(|f| f.package_id == package.id) {
        names.push(family.name.to_lowercase());
        names.extend(family.aliases.iter().map(|a| a.to_lowercase()));
    }
    let modes: Vec<(&str, Vec<String>)> = if package.modes.is_empty() {
        // 單一模式的套件：款式名稱與別名等同套件名稱
        for variant in modes_of_package(package.id) {
            names.extend(mode_fields(package.id, variant.id, variant.name));
        }
        Vec::new()
    } else {
        package
            .modes
            .iter()
            .map(|(value, label)| (value.as_str(), mode_fields(package.id, value, label)))
            .collect()
    };
    if terms.iter().all(|t| any(&names, t)) {
        return Some(ShelfMatch::Package);
    }
    let query = terms.join(" ");
    let hits: Vec<&(&str, Vec<String>)> = modes
        .iter()
        .filter(|(_, fields)| {
            terms.iter().any(|t| any(fields, t))
                && terms.iter().all(|t| any(fields, t) || any(&names, t))
        })
        .collect();
    let chosen = hits
        .iter()
        .find(|(_, fields)| fields.contains(&query))
        .or_else(|| hits.first().filter(|_| hits.len() == 1));
    if let Some((mode, _)) = chosen {
        return Some(ShelfMatch::Mode((*mode).to_string()));
    }
    names.push(package.description.to_lowercase());
    names.push(package.id.to_lowercase());
    names.extend(modes.into_iter().flat_map(|(_, fields)| fields));
    terms
        .iter()
        .all(|t| any(&names, t))
        .then_some(ShelfMatch::Package)
}

/// 套件是否列在展示架上：整併後改名的舊官方套件不列（桌面上的舊實例仍在「桌面中」）。
#[must_use]
pub fn listed_on_shelf(package_id: &str) -> bool {
    !legacy_package(package_id).is_some_and(LegacyPackage::is_renamed)
}

/// 依顯示名稱排序的索引（`cmp` 為名稱比較規則；名稱相同時依原始順序）。
#[must_use]
pub fn sorted_by_name(names: &[&str], cmp: &dyn Fn(&str, &str) -> Ordering) -> Vec<usize> {
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by(|&a, &b| {
        let (na, nb) = (names.get(a).copied(), names.get(b).copied());
        cmp(na.unwrap_or_default(), nb.unwrap_or_default()).then(a.cmp(&b))
    });
    order
}

// ---------------------------------------------------------------------------------------------
// 側邊欄
// ---------------------------------------------------------------------------------------------

/// 側邊欄小工具清單的視圖。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SidebarView {
    /// 桌面中：已啟用的實例，依類別分組（點擊→實例設定頁）
    #[default]
    OnDesktop,
    /// 小工具庫：類別清單（點擊→展示架只顯示該類別）
    Library,
}

/// 側邊欄小工具清單的一列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarRow {
    /// 小工具（`ui.widgets` 的索引）
    Widget(usize),
    /// 展示架類別（識別鍵；「小工具庫」視圖）
    Category(String),
}

/// 「桌面中」不同類別之間多留的間距（沒有類別標題，圖示已經說明種類）。
const SIDEBAR_GROUP_GAP: f32 = 8.0;

/// 側邊欄排版需要的實例資料。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarEntry<'a> {
    /// 小工具名稱（不含序號）
    pub name: &'a str,
    /// 第幾個實例
    pub index: u16,
    /// 是否已加入桌面
    pub enabled: bool,
    /// 實例鍵
    pub instance_key: &'a str,
    /// 展示架類別
    pub category: String,
    /// 模式在套件中的順序（沒有模式時為 0）
    pub mode: usize,
}

/// 側邊欄小工具清單的版面：每列與其相對於清單頂端的位置（未捲動）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SidebarLayout {
    /// 依顯示順序的列與其頂端
    pub rows: Vec<(SidebarRow, f32)>,
    /// 清單總高度
    pub height: f32,
}

impl SidebarLayout {
    /// 依視圖建立側邊欄版面（類別清單與比對規則由呼叫端傳入）。
    ///
    /// - [`SidebarView::OnDesktop`]：只列已啟用的實例，依 `categories` 的順序分組（不在其中的排最後），
    ///   組與組之間多留一點間距、沒有標題。組內依「家族順序 → 小工具名稱 → 模式 → 第幾個」排序，
    ///   同名的列排在一起。
    /// - [`SidebarView::Library`]：`categories` 的每個類別一列，依傳入的順序。
    #[must_use]
    pub fn build(
        entries: &[SidebarEntry<'_>],
        view: SidebarView,
        categories: &[String],
        cmp: &dyn Fn(&str, &str) -> Ordering,
    ) -> Self {
        let mut layout = Self::default();
        let mut y = 0.0_f32;
        match view {
            SidebarView::OnDesktop => {
                let rank = |i: usize| {
                    categories
                        .iter()
                        .position(|c| *c == entries[i].category)
                        .unwrap_or(usize::MAX)
                };
                let mut order: Vec<usize> =
                    (0..entries.len()).filter(|&i| entries[i].enabled).collect();
                order.sort_by(|&a, &b| {
                    let (ea, eb) = (&entries[a], &entries[b]);
                    rank(a)
                        .cmp(&rank(b))
                        .then_with(|| {
                            family_sort_key(ea.instance_key).cmp(&family_sort_key(eb.instance_key))
                        })
                        .then_with(|| cmp(ea.name, eb.name))
                        .then_with(|| {
                            deskkit_common::package_of(ea.instance_key)
                                .cmp(deskkit_common::package_of(eb.instance_key))
                        })
                        .then(ea.mode.cmp(&eb.mode))
                        .then(ea.index.cmp(&eb.index))
                });
                let mut group: Option<usize> = None;
                for i in order {
                    let r = rank(i);
                    if group != Some(r) {
                        if group.is_some() {
                            y += SIDEBAR_GROUP_GAP;
                        }
                        group = Some(r);
                    }
                    layout.rows.push((SidebarRow::Widget(i), y));
                    y += super::SIDEBAR_ROW_PITCH;
                }
            }
            SidebarView::Library => {
                for id in categories {
                    layout.rows.push((SidebarRow::Category(id.clone()), y));
                    y += super::SIDEBAR_ROW_PITCH;
                }
            }
        }
        layout.height = y;
        layout
    }

    /// 小工具列（`ui.widgets` 的索引）的頂端；不在清單中時為 `None`。
    #[must_use]
    pub fn widget_y(&self, widget: usize) -> Option<f32> {
        self.rows
            .iter()
            .find(|(row, _)| *row == SidebarRow::Widget(widget))
            .map(|(_, y)| *y)
    }
}

/// 實例鍵的排序鍵：`(家族順序, 款式順序)`；無法對應官方家族時兩者都是 `usize::MAX`（排最後）。
#[must_use]
fn family_sort_key(instance_key: &str) -> (usize, usize) {
    match family_of_package(instance_key) {
        Some((family, variant)) => (
            FAMILIES
                .iter()
                .position(|f| f.id == family.id)
                .unwrap_or(usize::MAX),
            VARIANTS
                .iter()
                .position(|v| v.id == variant.id)
                .unwrap_or(usize::MAX),
        ),
        None => (usize::MAX, usize::MAX),
    }
}

/// 側邊欄清單可捲動的最大距離（`view` 為清單可見高度）。
#[must_use]
pub fn max_sidebar_scroll(content_h: f32, view: f32) -> f32 {
    (content_h - view).max(0.0)
}

/// 側邊欄清單上下緣是否還有內容（決定是否畫「還有更多」的漸層提示）。回傳 `(上方還有, 下方還有)`。
#[must_use]
pub fn scroll_hints(scroll: f32, max_scroll: f32) -> (bool, bool) {
    (scroll > 0.5, max_scroll - scroll > 0.5)
}

// ---------------------------------------------------------------------------------------------
// 展示架：每個套件的顯示方式（只影響展示架，不改使用者的設定）
// ---------------------------------------------------------------------------------------------

/// 展示架上一個套件的顯示方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfView {
    /// 「並排比較」：同一尺寸的所有模式並排
    Compare,
    /// 「尺寸展開」：同一模式的所有尺寸
    Sizes,
}

impl ShelfView {
    /// 兩種顯示方式，依切換鈕由左到右。
    pub const ALL: [Self; 2] = [Self::Compare, Self::Sizes];

    /// 顯示名稱。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Compare => "並排比較",
            Self::Sizes => "尺寸展開",
        }
    }
}

/// 一個套件目前的顯示方式、模式與尺寸。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfChoice {
    /// 顯示方式（只有一個模式的套件一律為 [`ShelfView::Sizes`]）
    pub view: ShelfView,
    /// 「尺寸展開」顯示的模式（沒有模式的套件為 `None`）
    pub mode: Option<String>,
    /// 「並排比較」顯示的尺寸
    pub size: WidgetSize,
}

/// 展示架上的一張卡片：加入桌面時就是這個模式與尺寸。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfCard {
    /// 模式（沒有模式的套件為 `None`）
    pub mode: Option<String>,
    /// 尺寸
    pub size: WidgetSize,
}

impl ShelfChoice {
    /// 預設的顯示方式。
    ///
    /// 有多個模式時先並排比較：第一個要回答的是「要哪一種」，尺寸之後再挑。尺寸用中型 4×2：
    /// 看得出每個模式的內容與圖表，一般視窗寬度仍能並排兩張。只有一個模式時直接展開所有尺寸。
    #[must_use]
    pub fn initial(
        modes: &[(String, String)],
        sizes: &[WidgetSize],
        current_mode: Option<&str>,
    ) -> Self {
        let mode = modes
            .iter()
            .find(|(value, _)| Some(value.as_str()) == current_mode)
            .or_else(|| modes.first())
            .map(|(value, _)| value.clone());
        let size = if sizes.contains(&WidgetSize::Medium4x2) {
            WidgetSize::Medium4x2
        } else {
            by_area(sizes)
                .first()
                .copied()
                .unwrap_or(WidgetSize::Small2x2)
        };
        Self {
            view: if modes.len() > 1 {
                ShelfView::Compare
            } else {
                ShelfView::Sizes
            },
            mode,
            size,
        }
    }

    /// 目前要排出的卡片，依顯示順序。
    #[must_use]
    pub fn cards(&self, modes: &[(String, String)], sizes: &[WidgetSize]) -> Vec<ShelfCard> {
        match self.view {
            ShelfView::Compare => modes
                .iter()
                .map(|(value, _)| ShelfCard {
                    mode: Some(value.clone()),
                    size: self.size,
                })
                .collect(),
            ShelfView::Sizes => by_area(sizes)
                .into_iter()
                .map(|size| ShelfCard {
                    mode: self.mode.clone(),
                    size,
                })
                .collect(),
        }
    }
}

/// 展示架的工作階段狀態：選中的類別與每個套件的顯示方式（重新整理後保留，不寫入設定）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfState {
    /// 選中的類別（[`super::ia::SHELF_CATEGORY_ALL`] 為全部）
    pub category: String,
    /// 使用者改過的顯示方式（套件 ID → 顯示方式）
    choices: BTreeMap<String, ShelfChoice>,
    /// 這次搜尋期間使用者自己改過顯示方式的套件：不再套用搜尋選到的模式
    touched: HashSet<String>,
}

impl Default for ShelfState {
    fn default() -> Self {
        Self {
            category: super::ia::SHELF_CATEGORY_ALL.to_string(),
            choices: BTreeMap::new(),
            touched: HashSet::new(),
        }
    }
}

impl ShelfState {
    /// 套件目前的顯示方式：使用者選的（已不支援的模式或尺寸換回預設）→ 預設；搜尋選到的模式優先，
    /// 直到使用者自己改過。
    #[must_use]
    pub fn choice(
        &self,
        package: &str,
        modes: &[(String, String)],
        sizes: &[WidgetSize],
        current_mode: Option<&str>,
        searched: Option<&ShelfMatch>,
    ) -> ShelfChoice {
        let mut choice = ShelfChoice::initial(modes, sizes, current_mode);
        if let Some(saved) = self.choices.get(package) {
            if modes.len() > 1 {
                choice.view = saved.view;
            }
            if modes.iter().any(|(m, _)| Some(m) == saved.mode.as_ref()) {
                choice.mode.clone_from(&saved.mode);
            }
            if sizes.contains(&saved.size) {
                choice.size = saved.size;
            }
        }
        if let Some(ShelfMatch::Mode(mode)) = searched.filter(|_| !self.touched.contains(package)) {
            choice.view = ShelfView::Sizes;
            choice.mode = Some(mode.clone());
        }
        choice
    }

    /// 記住使用者選的顯示方式。
    pub fn set_choice(&mut self, package: &str, choice: ShelfChoice) {
        self.choices.insert(package.to_string(), choice);
        self.touched.insert(package.to_string());
    }

    /// 搜尋內容改變：重新套用搜尋選到的模式。
    pub fn search_changed(&mut self) {
        self.touched.clear();
    }
}

/// 展示架可切換的模式 `(mode 設定值, 顯示名稱)`，依 manifest 順序；只為舊設定保留的選項不列出。
/// 沒有 `mode` 設定的套件為空。
#[must_use]
pub fn shelf_modes(manifest: &WidgetManifest) -> Vec<(String, String)> {
    manifest
        .config
        .iter()
        .find(|field| field.key == MODE_CONFIG_KEY)
        .map(|field| {
            field
                .options
                .iter()
                .filter(|option| !option.legacy)
                .map(|option| (option.value.clone(), option.label.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// 以 `mode` 取代目前模式後的設定值（`None` 為原設定）：縮圖的鍵與宿主渲染都用這一份。
#[must_use]
pub fn config_for_mode(
    values: &BTreeMap<String, String>,
    mode: Option<&str>,
) -> BTreeMap<String, String> {
    let mut values = values.clone();
    if let Some(mode) = mode {
        values.insert(MODE_CONFIG_KEY.to_string(), mode.to_string());
    }
    values
}

/// 實例目前顯示的模式：設定值 → manifest 預設 → 第一個模式（不認得或舊設定保留的值往後退）。
/// 沒有模式的套件為 `None`。
#[must_use]
pub fn instance_mode(
    manifest: &WidgetManifest,
    values: &BTreeMap<String, String>,
) -> Option<String> {
    let modes = shelf_modes(manifest);
    let default = manifest
        .config
        .iter()
        .find(|field| field.key == MODE_CONFIG_KEY)
        .map(|field| field.default.as_str());
    [values.get(MODE_CONFIG_KEY).map(String::as_str), default]
        .into_iter()
        .flatten()
        .find(|value| modes.iter().any(|(m, _)| m == value))
        .or_else(|| modes.first().map(|(m, _)| m.as_str()))
        .map(str::to_string)
}

/// 「桌面 N 個」：目前真的顯示在桌面上（已啟用、沒有被安全模式暫停），且套件、模式與尺寸都和卡片
/// 相同的實例數。`instances` 為每個實例的 `(套件 ID, 是否顯示在桌面, 模式, 尺寸)`。
#[must_use]
pub fn desktop_count<'a>(
    instances: impl IntoIterator<Item = (&'a str, bool, Option<String>, WidgetSize)>,
    package: &str,
    card: &ShelfCard,
) -> usize {
    instances
        .into_iter()
        .filter(|(id, shown, mode, size)| {
            *shown && *id == package && *mode == card.mode && *size == card.size
        })
        .count()
}

// ---------------------------------------------------------------------------------------------
// 展示架版面
// ---------------------------------------------------------------------------------------------

/// 區塊內的一張卡片（座標相對於區塊左上角）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShelfCell {
    /// 縮圖卡片（不含陰影）
    pub card: FocusRect,
    /// 卡片下方的名稱列（尺寸或模式名稱、示意樣本的標示）
    pub title: FocusRect,
    /// 名稱下方的「加入」與「桌面 N 個」
    pub action: FocusRect,
}

/// 一個套件的區塊（`top` 相對於清單頂端）。
#[derive(Debug, Clone, PartialEq)]
pub struct ShelfBlock {
    /// 區塊頂端
    pub top: f32,
    /// 區塊高度
    pub height: f32,
    /// 模式或尺寸膠囊
    pub pills: Vec<FocusRect>,
    /// 顯示方式切換鈕（只有一個模式時沒有）
    pub toggle: Option<FocusRect>,
    /// 卡片（載入失敗時為空）
    pub cells: Vec<ShelfCell>,
}

/// 展示架清單的版面。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShelfLayout {
    /// 依顯示順序的區塊
    pub blocks: Vec<ShelfBlock>,
    /// 清單總高度（最後一個區塊的底端）
    pub height: f32,
    /// 卡片相對於桌面實際大小的比例（整個展示架共用）
    pub scale: f32,
}

/// 版面計算的輸入：一個套件要排的內容（文字寬度由繪製端量測）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShelfItem {
    /// 說明要排成兩行（窄視窗放不下一行）
    pub tall_header: bool,
    /// 每張卡片的尺寸，依顯示順序；空的表示以原因說明取代卡片（載入失敗、不相容）
    pub cards: Vec<WidgetSize>,
    /// 每個膠囊的寬度
    pub pills: Vec<f32>,
    /// 顯示方式切換鈕的寬度（`None` 為沒有）
    pub toggle: Option<f32>,
}

/// 由小到大的尺寸順序（面積），同面積保留原順序。
#[must_use]
pub fn by_area(sizes: &[WidgetSize]) -> Vec<WidgetSize> {
    let mut v = sizes.to_vec();
    v.sort_by(|a, b| {
        let area = |s: &WidgetSize| {
            let (w, h) = s.dip_dimensions();
            w * h
        };
        area(a).total_cmp(&area(b))
    });
    v
}

/// 區塊寬度 `width` 時卡片的顯示比例：在 [`SHELF_SCALE_MIN`]～[`SHELF_SCALE_MAX`] 之間，先讓一列
/// 放得下最多張中型 4×2，再放大到剛好填滿。
#[must_use]
pub fn shelf_scale(width: f32) -> f32 {
    let inner = width - 2.0 * BLOCK_PAD + CARD_GAP_X;
    let (medium, _) = WidgetSize::Medium4x2.dip_dimensions();
    let columns = (inner / (medium * SHELF_SCALE_MIN + CARD_GAP_X))
        .floor()
        .max(1.0);
    ((inner / columns - CARD_GAP_X) / medium).clamp(SHELF_SCALE_MIN, SHELF_SCALE_MAX)
}

/// 膠囊與切換鈕：膠囊由左到右、放不下換行，不進入右側切換鈕的範圍。回傳 `(膠囊, 切換鈕, 總高度)`。
fn layout_controls(item: &ShelfItem, width: f32) -> (Vec<FocusRect>, Option<FocusRect>, f32) {
    let right = width - BLOCK_PAD;
    let top = item.header_h();
    let toggle = item
        .toggle
        .map(|w| FocusRect::new(right - w, top, right, top + PILL_H));
    let limit = toggle.map_or(right, |t| t.left - PILL_TOGGLE_GAP);
    let (mut x, mut y) = (BLOCK_PAD, top);
    let mut pills = Vec::with_capacity(item.pills.len());
    for &w in &item.pills {
        let w = w.min(limit - BLOCK_PAD);
        if x > BLOCK_PAD && x + w > limit + 0.01 {
            x = BLOCK_PAD;
            y += PILL_H + PILL_GAP;
        }
        pills.push(FocusRect::new(x, y, x + w, y + PILL_H));
        x += w + PILL_GAP;
    }
    let height = if pills.is_empty() && toggle.is_none() {
        0.0
    } else {
        y + PILL_H - top + CONTROLS_GAP
    };
    (pills, toggle, height)
}

/// 卡片：由左到右，放不下或高度不同就換行：同一列的卡片等高，上下緣、名稱與「加入」各在同一條線上，
/// 小卡片上方也不會留白。回傳 `(卡片, 底端)`。
fn layout_cells(cards: &[WidgetSize], width: f32, top: f32, scale: f32) -> (Vec<ShelfCell>, f32) {
    let right = width - BLOCK_PAD;
    // 每格：(格左緣, 格寬, 卡片寬, 卡片高)
    let mut rows: Vec<Vec<(f32, f32, f32, f32)>> = Vec::new();
    let mut x = BLOCK_PAD;
    for size in cards {
        let (w, h) = size.dip_dimensions();
        let (card_w, card_h) = (w * scale, h * scale);
        let cell_w = card_w.max(CELL_MIN_W);
        let same_height = rows
            .last()
            .and_then(|row| row.first())
            .is_some_and(|first| (first.3 - card_h).abs() < 0.01);
        if !same_height || x + cell_w > right + 0.01 {
            rows.push(Vec::new());
            x = BLOCK_PAD;
        }
        if let Some(row) = rows.last_mut() {
            row.push((x, cell_w, card_w, card_h));
        }
        x += cell_w + CARD_GAP_X;
    }
    let mut cells = Vec::with_capacity(cards.len());
    let mut y = top;
    for (r, row) in rows.iter().enumerate() {
        if r > 0 {
            y += CARD_GAP_Y;
        }
        let bottom = y + row.iter().map(|c| c.3).fold(0.0_f32, f32::max);
        let title_top = bottom + TITLE_GAP;
        let action_top = title_top + TITLE_H + ACTION_GAP;
        for &(left, cell_w, card_w, card_h) in row {
            cells.push(ShelfCell {
                card: FocusRect::new(left, bottom - card_h, left + card_w, bottom),
                title: FocusRect::new(left, title_top, left + cell_w, title_top + TITLE_H),
                action: FocusRect::new(left, action_top, left + cell_w, action_top + ACTION_H),
            });
        }
        y = action_top + ACTION_H;
    }
    (cells, y)
}

impl ShelfItem {
    /// 標題列的高度。
    const fn header_h(&self) -> f32 {
        if self.tall_header {
            BLOCK_HEADER_H + BLOCK_DESC_LINE_H
        } else {
            BLOCK_HEADER_H
        }
    }
}

/// 計算展示架清單的版面（`width` 為區塊寬度）。
#[must_use]
pub fn layout_shelf(items: &[ShelfItem], width: f32) -> ShelfLayout {
    let scale = shelf_scale(width);
    let mut layout = ShelfLayout {
        scale,
        ..ShelfLayout::default()
    };
    let mut y = 0.0_f32;
    for item in items {
        if y > 0.0 {
            y += BLOCK_GAP;
        }
        let block = if item.cards.is_empty() {
            ShelfBlock {
                top: y,
                height: item.header_h() + FAILED_BODY_H + BLOCK_PAD,
                pills: Vec::new(),
                toggle: None,
                cells: Vec::new(),
            }
        } else {
            let (pills, toggle, controls_h) = layout_controls(item, width);
            let (cells, bottom) =
                layout_cells(&item.cards, width, item.header_h() + controls_h, scale);
            ShelfBlock {
                top: y,
                height: bottom + BLOCK_PAD,
                pills,
                toggle,
                cells,
            }
        };
        y += block.height;
        layout.blocks.push(block);
    }
    layout.height = y;
    layout
}

// ---------------------------------------------------------------------------------------------
// 縮圖快取
// ---------------------------------------------------------------------------------------------

/// 縮圖快取的鍵：任何會改變縮圖外觀的因素都在鍵裡。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThumbKey {
    /// 套件 ID
    pub widget_id: String,
    /// 實例鍵（`FP-30`）：同一小工具的不同實例各自保留縮圖，不互相取代或沿用對方的舊縮圖
    pub instance: String,
    /// 尺寸
    pub size: WidgetSize,
    /// 展示架選的模式（`None` 為小工具目前的設定）：同尺寸的不同模式各自保留縮圖
    pub mode: Option<String>,
    /// 外觀（主題、高對比系統色）的摘要
    pub look: u64,
    /// 設定內容的摘要
    pub config: u64,
    /// 套件內容標記（版本與檔案雜湊；重新安裝或升級後改變）
    pub content: String,
    /// 縮圖像素密度（DIP → 像素倍率 × 1000）
    pub density_milli: u32,
}

/// 一張已完成的縮圖。
#[derive(Debug, Clone, PartialEq)]
pub struct ThumbImage {
    /// 像素寬度
    pub width_px: u32,
    /// 像素高度
    pub height_px: u32,
    /// 預乘 BGRA 像素；上傳到 GPU 後清空（只保留 GPU 位圖）
    pub pixels: Option<Vec<u8>>,
    /// 影像四周陰影外擴邊（DIP，已乘上縮圖比例）
    pub outset_dip: f32,
    /// 宿主給的內容版次（見 [`super::ManagerThumbnail::revision`]）
    pub revision: u64,
}

/// 縮圖的狀態。
#[derive(Debug, Clone, PartialEq)]
pub enum ThumbState {
    /// 已完成
    Ready(ThumbImage),
    /// 無法產生（原因顯示在縮圖位置）
    Failed(String),
}

/// 查詢結果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ThumbLookup<'a> {
    /// 鍵完全符合
    Exact(&'a ThumbState),
    /// 同一個小工具、同一尺寸的舊縮圖（新縮圖產生前先顯示它）
    Stale(&'a ThumbKey, &'a ThumbState),
    /// 沒有任何可顯示的縮圖（顯示佔位框）
    Missing,
}

/// 縮圖快取（只存 CPU 端狀態；GPU 位圖由繪製端依鍵另外保存）。
#[derive(Debug, Clone, Default)]
pub struct ThumbCache {
    entries: HashMap<ThumbKey, ThumbState>,
}

impl ThumbCache {
    /// 依鍵查詢；沒有完全符合的鍵時退回同一小工具同一尺寸的舊縮圖。
    #[must_use]
    pub fn lookup(&self, key: &ThumbKey) -> ThumbLookup<'_> {
        if let Some(state) = self.entries.get(key) {
            return ThumbLookup::Exact(state);
        }
        self.entries
            .iter()
            .find(|(k, _)| k.instance == key.instance && k.size == key.size && k.mode == key.mode)
            .map_or(ThumbLookup::Missing, |(k, s)| ThumbLookup::Stale(k, s))
    }

    /// 是否已有完全符合的縮圖（含失敗結果，不重試）。
    #[must_use]
    pub fn contains(&self, key: &ThumbKey) -> bool {
        self.entries.contains_key(key)
    }

    /// 放入新結果；同一小工具同一尺寸的其他舊縮圖一併移除。回傳被移除的鍵（繪製端據此釋放 GPU 位圖）。
    pub fn insert(&mut self, key: ThumbKey, state: ThumbState) -> Vec<ThumbKey> {
        let replaced: Vec<ThumbKey> = self
            .entries
            .keys()
            .filter(|k| {
                k.instance == key.instance && k.size == key.size && k.mode == key.mode && **k != key
            })
            .cloned()
            .collect();
        for k in &replaced {
            self.entries.remove(k);
        }
        self.entries.insert(key, state);
        replaced
    }

    /// 尚未上傳到 GPU 的像素（上傳成功後才以 [`Self::take_pixels`] 取出；上傳失敗時留著下次再試）。
    #[must_use]
    pub fn pixels(&self, key: &ThumbKey) -> Option<&[u8]> {
        match self.entries.get(key) {
            Some(ThumbState::Ready(img)) => img.pixels.as_deref(),
            _ => None,
        }
    }

    /// GPU 裝置遺失：已上傳（CPU 端像素已釋放）的縮圖無法再畫，全部移除，讓排程器重新向宿主要。
    /// 回傳被移除的鍵。
    pub fn forget_uploaded(&mut self) -> Vec<ThumbKey> {
        let gone: Vec<ThumbKey> = self
            .entries
            .iter()
            .filter(|(_, s)| matches!(s, ThumbState::Ready(img) if img.pixels.is_none()))
            .map(|(k, _)| k.clone())
            .collect();
        for k in &gone {
            self.entries.remove(k);
        }
        gone
    }

    /// 取出待上傳到 GPU 的像素（之後只保留尺寸資訊）。
    pub fn take_pixels(&mut self, key: &ThumbKey) -> Option<Vec<u8>> {
        match self.entries.get_mut(key) {
            Some(ThumbState::Ready(img)) => img.pixels.take(),
            _ => None,
        }
    }

    /// 移除內容標記與 `content` 不同的某小工具縮圖（套件重新安裝或升級）；回傳被移除的鍵。
    pub fn invalidate_content(&mut self, widget_id: &str, content: &str) -> Vec<ThumbKey> {
        let gone: Vec<ThumbKey> = self
            .entries
            .keys()
            .filter(|k| k.widget_id == widget_id && k.content != content)
            .cloned()
            .collect();
        for k in &gone {
            self.entries.remove(k);
        }
        gone
    }

    /// 只保留 `keep` 回傳 `true` 的小工具的縮圖（套件移除後）；回傳被移除的鍵。
    pub fn retain_widgets(&mut self, keep: impl Fn(&str) -> bool) -> Vec<ThumbKey> {
        let gone: Vec<ThumbKey> = self
            .entries
            .keys()
            .filter(|k| !keep(&k.widget_id))
            .cloned()
            .collect();
        for k in &gone {
            self.entries.remove(k);
        }
        gone
    }

    /// 清空（管理中心關閉）。
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// 快取中的縮圖數量（含失敗）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 仍留在 CPU 端的像素位元組數。
    #[must_use]
    pub fn cpu_bytes(&self) -> usize {
        self.entries
            .values()
            .filter_map(|s| match s {
                ThumbState::Ready(img) => img.pixels.as_ref().map(Vec::len),
                ThumbState::Failed(_) => None,
            })
            .sum()
    }
}

/// FNV-1a 64 位元摘要（跨執行一致，不受 `HashMap` 隨機種子影響）。
fn fnv1a(bytes: impl IntoIterator<Item = u8>, seed: u64) -> u64 {
    bytes.into_iter().fold(seed, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// 設定內容的摘要（鍵值依鍵排序，任何一個值改變摘要就改變）。
#[must_use]
pub fn config_signature(values: &BTreeMap<String, String>) -> u64 {
    values.iter().fold(FNV_OFFSET, |h, (k, v)| {
        let h = fnv1a(k.bytes(), h);
        let h = fnv1a([0x1f], h);
        let h = fnv1a(v.bytes(), h);
        fnv1a([0x1e], h)
    })
}

/// 外觀的摘要：主題、色調自訂，以及高對比時的系統色（任一改變時縮圖要重畫）。
#[must_use]
pub fn look_signature(
    theme: ThemeMode,
    tone: WidgetToneConfig,
    high_contrast_colors: Option<&[f32]>,
) -> u64 {
    let tag: u8 = match theme {
        ThemeMode::Dark => 1,
        ThemeMode::Light => 2,
        ThemeMode::Tinted => 3,
        ThemeMode::HighContrast => 4,
    };
    let h = fnv1a([tag], FNV_OFFSET);
    let h = fnv1a(tone.cache_bits(), h);
    high_contrast_colors.map_or(h, |colors| {
        colors
            .iter()
            .fold(h, |acc, c| fnv1a(c.to_bits().to_le_bytes(), acc))
    })
}

/// 結合自訂字族與已匯入字型簽章的外觀雜湊（變更字型或重新匯入字型檔時自動失效受影響縮圖）。
#[must_use]
pub fn look_signature_with_font(
    theme: ThemeMode,
    tone: WidgetToneConfig,
    high_contrast_colors: Option<&[f32]>,
    font_family: &str,
    fonts_sig: &str,
) -> u64 {
    let base = look_signature(theme, tone, high_contrast_colors);
    let h = fnv1a(font_family.bytes(), base);
    fnv1a(fonts_sig.bytes(), h)
}

/// 縮圖像素密度（DIP → 像素倍率）× 1000，取整數作為鍵的一部分。
#[must_use]
pub fn density_milli(dpi_scale: f32) -> u32 {
    let milli = (THUMB_SCALE * dpi_scale * 1000.0)
        .round()
        .clamp(1.0, 100_000.0);
    // 已限制在 1..=100000 之間，轉型不會截斷或變號
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let value = milli as u32;
    value
}

/// 一張縮圖相對於捲動視窗的位置：決定要不要產生、先後順序（`FP-15`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ThumbPriority {
    /// 看得見：先做
    Visible,
    /// 在看得見的範圍上下各半個視窗高以內（捲過去前先備好）
    Prefetch,
    /// 更遠：捲到附近才做（不佔記憶體、不跑沙盒）
    Deferred,
}

/// 預先產生的範圍：看得見的範圍上下各延伸視窗高的這個比例。
pub const THUMB_PREFETCH_VIEWPORTS: f32 = 0.5;

/// 卡片 `[card_top, card_bottom]` 對於捲動視窗 `[view_top, view_bottom]`（同一座標系，DIP）的優先序。
#[must_use]
pub fn thumb_priority(
    card_top: f32,
    card_bottom: f32,
    view_top: f32,
    view_bottom: f32,
) -> ThumbPriority {
    if card_bottom >= view_top && card_top <= view_bottom {
        return ThumbPriority::Visible;
    }
    let margin = (view_bottom - view_top).max(0.0) * THUMB_PREFETCH_VIEWPORTS;
    if card_bottom >= view_top - margin && card_top <= view_bottom + margin {
        ThumbPriority::Prefetch
    } else {
        ThumbPriority::Deferred
    }
}

/// 這一輪要向宿主要的縮圖（`wants[i] = (優先序, 是否已有結果)`）：看得見的先、預先產生的其次，
/// 同一優先序依清單順序；已有結果與較遠的不列入。回傳索引。
#[must_use]
pub fn thumb_schedule(wants: &[(ThumbPriority, bool)]) -> Vec<usize> {
    let mut order: Vec<usize> = wants
        .iter()
        .enumerate()
        .filter(|(_, (priority, done))| !done && *priority != ThumbPriority::Deferred)
        .map(|(i, _)| i)
        .collect();
    // 穩定排序：同一優先序保持清單順序
    order.sort_by_key(|&i| wants.get(i).map(|w| w.0));
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_point(a: &str, b: &str) -> Ordering {
        a.cmp(b)
    }

    /// 官方小工具的 manifest（模式、名稱與說明以實際內容測試）。
    fn official(toml: &str) -> WidgetManifest {
        WidgetManifest::from_toml_str(toml).expect("manifest")
    }

    fn officials() -> Vec<WidgetManifest> {
        [
            include_str!("../../../../widgets/widget-system-monitor/manifest.toml"),
            include_str!("../../../../widgets/widget-io-network/manifest.toml"),
            include_str!("../../../../widgets/widget-power/manifest.toml"),
            include_str!("../../../../widgets/widget-time/manifest.toml"),
            include_str!("../../../../widgets/widget-focus/manifest.toml"),
            include_str!("../../../../widgets/widget-media/manifest.toml"),
            include_str!("../../../../widgets/widget-weather/manifest.toml"),
            include_str!("../../../../widgets/widget-stocks/manifest.toml"),
            include_str!("../../../../widgets/widget-ai-usage/manifest.toml"),
            include_str!("../../../../widgets/widget-launcher/manifest.toml"),
        ]
        .into_iter()
        .map(official)
        .collect()
    }

    fn search(query: &str, manifest: &WidgetManifest) -> Option<ShelfMatch> {
        let modes = shelf_modes(manifest);
        match_shelf_package(
            &query_terms(query),
            &ShelfPackage {
                id: &manifest.widget.id,
                name: &manifest.widget.name,
                description: &manifest.widget.description,
                category: "",
                modes: &modes,
            },
        )
    }

    /// 符合搜尋的官方套件 ID 與命中的模式。
    fn found(query: &str) -> Vec<(String, Option<String>)> {
        officials()
            .iter()
            .filter_map(|m| {
                let mode = match search(query, m)? {
                    ShelfMatch::Package => None,
                    ShelfMatch::Mode(mode) => Some(mode),
                };
                let id = m.widget.id.trim_start_matches("com.deskkit.");
                Some((id.to_string(), mode))
            })
            .collect()
    }

    #[test]
    fn search_matches_name_description_category_and_id() {
        let package = ShelfPackage {
            id: "com.example.rain",
            name: "天氣",
            description: "目前天氣",
            category: "工作必看",
            modes: &[],
        };
        let matches = |query: &str| {
            match_shelf_package(&query_terms(query), &package) == Some(ShelfMatch::Package)
        };
        for query in ["  RAIN ", "天氣", "目前", "必看", "天氣 example", "   "] {
            assert!(matches(query), "{query}");
        }
        // 每個詞都要比對得到；全形與半形不互相轉換
        for query in ["天氣 股票", "ＲＡＩＮ"] {
            assert!(!matches(query), "{query}");
        }
    }

    #[test]
    fn search_finds_modes_and_selects_them() {
        for (query, package, mode) in [
            ("番茄鐘", "focus", "pomodoro"),
            ("記憶體", "system-monitor", "memory"),
            ("GPU", "system-monitor", "gpu"),
            ("農曆", "time", "clock"),
            ("行事曆", "time", "calendar"),
            ("處理序排行", "system-monitor", "processes"),
            ("單一裝置電量", "power", "single-device"),
        ] {
            let hits = found(query);
            assert!(
                hits.contains(&(package.to_string(), Some(mode.to_string()))),
                "{query}：{hits:?}"
            );
        }
        // 套件名稱命中：不改變顯示方式
        assert!(found("系統監測").contains(&("system-monitor".to_string(), None)));
        assert_eq!(found("天氣"), [("weather".to_string(), None)]);
        assert_eq!(found("不存在的小工具"), Vec::new());
        assert_eq!(found("").len(), 10);
    }

    #[test]
    fn renamed_legacy_packages_are_not_on_the_shelf() {
        for legacy in ["com.deskkit.cpu-cores", "com.deskkit.pomodoro"] {
            assert!(!listed_on_shelf(legacy), "{legacy}");
        }
        for manifest in officials() {
            assert!(
                listed_on_shelf(&manifest.widget.id),
                "{}",
                manifest.widget.id
            );
        }
        assert!(listed_on_shelf("com.example.weather"));
    }

    #[test]
    fn shelf_starts_with_compare_for_modes_and_sizes_for_the_rest() {
        for manifest in officials() {
            let modes = shelf_modes(&manifest);
            let sizes = &manifest.widget.sizes;
            let choice = ShelfChoice::initial(&modes, sizes, None);
            let cards = choice.cards(&modes, sizes);
            if modes.len() > 1 {
                assert_eq!(choice.view, ShelfView::Compare);
                assert_eq!(cards.len(), modes.len());
                assert!(cards.iter().all(|c| c.size == WidgetSize::Medium4x2));
            } else {
                assert_eq!(choice.view, ShelfView::Sizes);
                let shown: Vec<WidgetSize> = cards.iter().map(|c| c.size).collect();
                assert_eq!(shown, by_area(sizes));
                assert!(cards.iter().all(|c| c.mode.is_none()));
            }
        }
        // 沒有中型的套件：用最小的尺寸
        let choice = ShelfChoice::initial(&[], &[WidgetSize::Large4x4, WidgetSize::Small2x2], None);
        assert_eq!(choice.size, WidgetSize::Small2x2);
    }

    #[test]
    fn shelf_state_keeps_choices_and_search_overlays_the_mode_until_touched() {
        let modes =
            [("a", "甲"), ("b", "乙"), ("c", "丙")].map(|(v, l)| (v.to_string(), l.to_string()));
        let sizes = [WidgetSize::Small2x2, WidgetSize::Medium4x2];
        let mut state = ShelfState::default();
        let choose = |state: &ShelfState, hit: Option<&ShelfMatch>| {
            state.choice("p", &modes, &sizes, Some("b"), hit)
        };
        // 展開尺寸時先看桌面上目前的模式
        assert_eq!(choose(&state, None).mode.as_deref(), Some("b"));
        let hit = ShelfMatch::Mode("c".to_string());
        let searched = choose(&state, Some(&hit));
        assert_eq!(
            (searched.view, searched.mode.as_deref()),
            (ShelfView::Sizes, Some("c"))
        );
        // 使用者自己切換後以他的選擇為準；搜尋內容改變才重新套用
        let mine = ShelfChoice {
            view: ShelfView::Compare,
            mode: Some("a".to_string()),
            size: WidgetSize::Small2x2,
        };
        state.set_choice("p", mine.clone());
        assert_eq!(choose(&state, Some(&hit)), mine);
        state.search_changed();
        assert_eq!(choose(&state, Some(&hit)).mode.as_deref(), Some("c"));
        assert_eq!(choose(&state, None), mine);
        // 套件更新後不再支援的模式與尺寸：換回預設
        let fallback = state.choice("p", &modes[1..], &[WidgetSize::Medium4x2], None, None);
        assert_eq!(fallback.mode.as_deref(), Some("b"));
        assert_eq!(fallback.size, WidgetSize::Medium4x2);
    }

    #[test]
    fn desktop_count_matches_package_mode_and_size_of_shown_instances() {
        let manifest = official(include_str!(
            "../../../../widgets/widget-system-monitor/manifest.toml"
        ));
        let id = manifest.widget.id.as_str();
        let mode = |value: Option<&str>| {
            let values = value
                .map(|v| (MODE_CONFIG_KEY.to_string(), v.to_string()))
                .into_iter()
                .collect();
            instance_mode(&manifest, &values)
        };
        // 沒有設定、或不認得的值：以預設模式計算
        assert_eq!(mode(None), mode(Some("overview")));
        assert_eq!(mode(Some("no-such-mode")), mode(Some("overview")));
        let (small, medium) = (WidgetSize::Small2x2, WidgetSize::Medium4x2);
        let instances = || {
            [
                (id, true, mode(Some("memory")), small),
                (id, true, mode(Some("memory")), small),
                (id, false, mode(Some("memory")), small),
                (id, true, mode(Some("memory")), medium),
                (id, true, mode(None), small),
                ("com.example.x", true, mode(Some("memory")), small),
            ]
        };
        let count = |mode: &str, size| {
            let card = ShelfCard {
                mode: Some(mode.to_string()),
                size,
            };
            desktop_count(instances(), id, &card)
        };
        assert_eq!(count("memory", small), 2);
        assert_eq!(count("memory", medium), 1);
        assert_eq!(count("overview", small), 1);
        assert_eq!(count("cpu", small), 0);
    }

    fn sidebar_entry<'a>(
        name: &'a str,
        index: u16,
        instance_key: &'a str,
        category: &str,
    ) -> SidebarEntry<'a> {
        SidebarEntry {
            name,
            index,
            enabled: true,
            instance_key,
            category: category.to_string(),
            mode: 0,
        }
    }

    #[test]
    fn sidebar_on_desktop_groups_enabled_instances_by_category() {
        let categories = ["all", "system", "time", "life"].map(str::to_string);
        let mut hidden = sidebar_entry("時鐘", 1, "com.deskkit.clock", "time");
        hidden.enabled = false;
        let entries = [
            hidden,
            SidebarEntry {
                mode: 1,
                ..sidebar_entry("天氣", 3, "com.deskkit.weather#3", "life")
            },
            sidebar_entry("天氣", 10, "com.deskkit.weather#10", "life"),
            sidebar_entry("天氣", 2, "com.deskkit.weather#2", "life"),
            sidebar_entry("處理器核心", 1, "com.deskkit.cpu-cores", "system"),
            sidebar_entry("第三方", 1, "com.example.unknown", "gone"),
            sidebar_entry("天氣", 1, "com.deskkit.weather", "life"),
        ];
        let layout =
            SidebarLayout::build(&entries, SidebarView::OnDesktop, &categories, &code_point);
        let rows: Vec<SidebarRow> = layout.rows.iter().map(|(r, _)| r.clone()).collect();
        // 類別順序同小工具庫；同一小工具先依模式、再依序號（2 在 10 之前）
        assert_eq!(
            rows,
            [
                SidebarRow::Widget(4),
                SidebarRow::Widget(6),
                SidebarRow::Widget(3),
                SidebarRow::Widget(2),
                SidebarRow::Widget(1),
                SidebarRow::Widget(5),
            ]
        );
        // 同一類別的列等距，換類別時多留一點間距；總高度剛好包住最後一列
        let pitch = super::super::SIDEBAR_ROW_PITCH;
        let steps: Vec<f32> = layout.rows.windows(2).map(|w| w[1].1 - w[0].1).collect();
        let wide = pitch + SIDEBAR_GROUP_GAP;
        for (step, want) in steps.iter().zip([wide, pitch, pitch, pitch, wide]) {
            assert!((step - want).abs() < 0.01, "{steps:?}");
        }
        assert!((layout.height - (6.0 * pitch + 2.0 * SIDEBAR_GROUP_GAP)).abs() < 0.01);
        assert!(layout.widget_y(4).is_some_and(|y| y.abs() < 0.01));
        assert!(layout.widget_y(0).is_none());
        // 全部停用：清單為空（無任何列與標題）
        let all_hidden = SidebarLayout::build(
            &entries[..1],
            SidebarView::OnDesktop,
            &categories,
            &code_point,
        );
        assert_eq!(all_hidden, SidebarLayout::default());
        // 同名：顯示名相同時比對仍保留（此處以原索引定序）
        assert_eq!(sorted_by_name(&["X", "X"], &code_point), [0, 1]);
    }

    #[test]
    fn sidebar_library_view_lists_the_given_categories() {
        let entries = [sidebar_entry("天氣", 1, "com.deskkit.weather", "life")];
        let categories = ["all".to_string(), "system".to_string()];
        let layout = SidebarLayout::build(&entries, SidebarView::Library, &categories, &code_point);
        let rows: Vec<SidebarRow> = layout.rows.iter().map(|(r, _)| r.clone()).collect();
        assert_eq!(rows, categories.map(SidebarRow::Category));
        assert!((layout.height - 2.0 * super::super::SIDEBAR_ROW_PITCH).abs() < 0.01);
    }

    #[test]
    fn scroll_hints_follow_the_scroll_position() {
        assert_eq!(scroll_hints(0.0, 100.0), (false, true));
        assert_eq!(scroll_hints(50.0, 100.0), (true, true));
        assert_eq!(scroll_hints(100.0, 100.0), (true, false));
        assert_eq!(scroll_hints(0.0, 0.0), (false, false));
        assert!((max_sidebar_scroll(700.0, 400.0) - 300.0).abs() < 0.01);
        assert!(max_sidebar_scroll(200.0, 400.0).abs() < 0.01);
    }

    /// 支援的視窗寬度（最小、預設、一般、寬、1600）對應的區塊寬度。
    const BLOCK_WIDTHS: [f32; 6] = [468.0, 548.0, 728.0, 848.0, 1008.0, 1328.0];

    /// 十個官方套件、第三方套件與載入失敗的區塊，以 `view` 顯示（膠囊寬度以文字長度估計）。
    fn shelf_items(view: ShelfView, size: WidgetSize) -> Vec<ShelfItem> {
        let mut items: Vec<ShelfItem> = officials()
            .iter()
            .map(|manifest| {
                let modes = shelf_modes(manifest);
                let sizes = &manifest.widget.sizes;
                let mut choice = ShelfChoice::initial(&modes, sizes, None);
                if modes.len() > 1 {
                    choice.view = view;
                    choice.size = size;
                }
                let labels: Vec<&str> = match (modes.len(), choice.view) {
                    (0 | 1, _) => Vec::new(),
                    (_, ShelfView::Compare) => sizes.iter().map(|s| size_name(*s)).collect(),
                    (_, ShelfView::Sizes) => modes.iter().map(|(_, l)| l.as_str()).collect(),
                };
                #[allow(clippy::cast_precision_loss)]
                let pills = labels
                    .iter()
                    .map(|l| l.chars().count() as f32 * 12.0 + 22.0)
                    .collect();
                ShelfItem {
                    cards: choice.cards(&modes, sizes).iter().map(|c| c.size).collect(),
                    pills,
                    toggle: (modes.len() > 1).then_some(140.0),
                    tall_header: false,
                }
            })
            .collect();
        // 名稱很長、模式很多的第三方套件，以及載入失敗的套件
        items.push(ShelfItem {
            cards: vec![size; 14],
            pills: vec![180.0; 14],
            toggle: Some(140.0),
            tall_header: true,
        });
        items.push(ShelfItem::default());
        items
    }

    #[test]
    fn shelf_layout_never_overlaps_and_rows_align_at_every_window_size() {
        let sizes = [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ];
        let views = sizes
            .map(|s| (ShelfView::Compare, s))
            .into_iter()
            .chain([(ShelfView::Sizes, WidgetSize::Medium4x2)]);
        for (view, size) in views {
            let items = shelf_items(view, size);
            for width in BLOCK_WIDTHS {
                let layout = layout_shelf(&items, width);
                let at = format!("{view:?} {size:?} 寬 {width}");
                assert!(
                    (SHELF_SCALE_MIN..=SHELF_SCALE_MAX).contains(&layout.scale),
                    "{at}"
                );
                let mut end = 0.0_f32;
                for (item, block) in items.iter().zip(&layout.blocks) {
                    assert!(block.top >= end - 0.01, "{at}：區塊重疊");
                    end = block.top + block.height;
                    assert_eq!(block.cells.len(), item.cards.len());
                    check_block(item, block, layout.scale, width, &at);
                }
                assert!((layout.height - end).abs() < 0.01);
            }
        }
    }

    /// 一個區塊：每一塊都在內距以內、互不重疊；卡片維持實際比例，同一列的底緣、名稱與「加入」對齊。
    fn check_block(item: &ShelfItem, block: &ShelfBlock, scale: f32, width: f32, at: &str) {
        let mut parts: Vec<FocusRect> = block.pills.clone();
        parts.extend(block.toggle);
        for (size, cell) in item.cards.iter().zip(&block.cells) {
            let (w, h) = size.dip_dimensions();
            assert!((cell.card.width() - w * scale).abs() < 0.01, "{at}");
            assert!((cell.card.height() - h * scale).abs() < 0.01, "{at}");
            assert!(cell.title.top > cell.card.bottom && cell.action.top > cell.title.bottom);
            assert!(cell.action.width() >= CELL_MIN_W - 0.01);
            parts.extend([cell.card, cell.title, cell.action]);
        }
        for (i, a) in parts.iter().enumerate() {
            assert!(
                a.left >= BLOCK_PAD - 0.01
                    && a.right <= width - BLOCK_PAD + 0.01
                    && a.top >= item.header_h() - 0.01
                    && a.bottom <= block.height - BLOCK_PAD + 0.01,
                "{at}：超出區塊 {a:?}"
            );
            for b in parts.iter().skip(i + 1) {
                assert!(a.intersect(b).is_none(), "{at}：{a:?} 與 {b:?} 重疊");
            }
        }
        for pair in block.cells.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if b.card.left > a.card.left {
                // 同一列
                assert!((a.card.top - b.card.top).abs() < 0.01, "{at}");
                assert!((a.card.bottom - b.card.bottom).abs() < 0.01, "{at}");
                assert!((a.title.top - b.title.top).abs() < 0.01, "{at}");
                assert!((a.action.top - b.action.top).abs() < 0.01, "{at}");
            } else {
                // 換行：回到同一條左緣
                assert!((b.card.left - BLOCK_PAD).abs() < 0.01, "{at}");
                assert!(b.card.top > a.action.bottom, "{at}");
            }
        }
    }

    #[test]
    fn shelf_scale_fits_two_medium_cards_from_the_default_window_up() {
        let columns = |window: f32| {
            let width = window - 272.0;
            let layout = layout_shelf(
                &[ShelfItem {
                    cards: vec![WidgetSize::Medium4x2; 8],
                    ..ShelfItem::default()
                }],
                width,
            );
            let top = layout.blocks[0].cells[0].card.top;
            layout.blocks[0]
                .cells
                .iter()
                .filter(|c| (c.card.top - top).abs() < 0.01)
                .count()
        };
        assert_eq!(columns(740.0), 1);
        assert_eq!(columns(820.0), 2);
        assert_eq!(columns(1000.0), 2);
        assert_eq!(columns(1120.0), 3);
        assert_eq!(columns(1600.0), 5);
    }

    fn key(id: &str, size: WidgetSize, config: u64) -> ThumbKey {
        ThumbKey {
            widget_id: id.to_string(),
            instance: id.to_string(),
            size,
            mode: None,
            look: 1,
            config,
            content: "v1".to_string(),
            density_milli: 675,
        }
    }

    fn ready() -> ThumbState {
        ThumbState::Ready(ThumbImage {
            width_px: 10,
            height_px: 10,
            pixels: Some(vec![0; 400]),
            outset_dip: 7.2,
            revision: 0,
        })
    }

    #[test]
    fn thumb_cache_shows_stale_until_replaced_and_invalidates_content() {
        let mut cache = ThumbCache::default();
        let old = key("a", WidgetSize::Small2x2, 1);
        assert_eq!(cache.lookup(&old), ThumbLookup::Missing);
        assert_eq!(cache.insert(old.clone(), ready()), Vec::<ThumbKey>::new());
        assert!(matches!(cache.lookup(&old), ThumbLookup::Exact(_)));
        assert_eq!(cache.cpu_bytes(), 400);
        // 設定改變：新鍵還沒產生前先顯示舊縮圖
        let new = key("a", WidgetSize::Small2x2, 2);
        assert!(matches!(cache.lookup(&new), ThumbLookup::Stale(k, _) if *k == old));
        assert!(!cache.contains(&new));
        // 新縮圖完成：舊的移除（回傳讓繪製端釋放 GPU 位圖）
        assert_eq!(cache.insert(new.clone(), ready()), vec![old.clone()]);
        assert_eq!(cache.len(), 1);
        // 其他尺寸互不影響
        let medium = key("a", WidgetSize::Medium4x2, 2);
        assert_eq!(
            cache.insert(medium.clone(), ready()),
            Vec::<ThumbKey>::new()
        );
        assert_eq!(
            cache.lookup(&key("b", WidgetSize::Small2x2, 2)),
            ThumbLookup::Missing
        );
        // 上傳 GPU 後不再保留像素
        assert_eq!(cache.take_pixels(&new).map(|p| p.len()), Some(400));
        assert!(cache.take_pixels(&new).is_none());
        assert_eq!(cache.cpu_bytes(), 400);
        // 失敗也算有結果（不重試），並顯示原因
        let failed = key("c", WidgetSize::Small2x2, 0);
        cache.insert(failed.clone(), ThumbState::Failed("無法載入".into()));
        assert!(cache.contains(&failed));
        // 套件內容改變（重新安裝）：該小工具全部失效
        let gone = cache.invalidate_content("a", "v2");
        assert_eq!(gone.len(), 2);
        assert!(!cache.contains(&new));
        // 套件移除
        assert_eq!(cache.retain_widgets(|id| id != "c"), vec![failed]);
        assert_eq!(cache.len(), 0);
        cache.insert(new, ready());
        cache.clear();
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn modes_of_the_same_size_keep_their_own_thumbnails() {
        let moded = |mode: &str, config| ThumbKey {
            mode: Some(mode.to_string()),
            ..key("a", WidgetSize::Small2x2, config)
        };
        let (cpu, memory) = (moded("cpu", 1), moded("memory", 2));
        let mut cache = ThumbCache::default();
        cache.insert(cpu.clone(), ready());
        // 另一個模式還沒有縮圖：顯示佔位框，不拿別的模式暫代
        assert_eq!(cache.lookup(&memory), ThumbLookup::Missing);
        assert_eq!(cache.insert(memory.clone(), ready()), Vec::new());
        assert!(cache.contains(&cpu) && cache.contains(&memory));
        // 設定改變：只用同一個模式的舊縮圖暫代，也只取代同一個模式
        let next = moded("memory", 3);
        assert!(matches!(cache.lookup(&next), ThumbLookup::Stale(k, _) if *k == memory));
        assert_eq!(cache.insert(next, ready()), vec![memory]);
        assert!(cache.contains(&cpu));
        // 目前設定（沒有指定模式）與各模式分開
        assert_eq!(
            cache.lookup(&key("a", WidgetSize::Small2x2, 1)),
            ThumbLookup::Missing
        );
    }

    #[test]
    fn device_loss_forgets_only_uploaded_thumbnails() {
        let mut cache = ThumbCache::default();
        let uploaded = key("a", WidgetSize::Small2x2, 1);
        let waiting = key("b", WidgetSize::Small2x2, 1);
        let failed = key("c", WidgetSize::Small2x2, 1);
        cache.insert(uploaded.clone(), ready());
        cache.insert(waiting.clone(), ready());
        cache.insert(failed.clone(), ThumbState::Failed("x".into()));
        assert_eq!(cache.pixels(&uploaded).map(<[u8]>::len), Some(400));
        assert!(cache.take_pixels(&uploaded).is_some());
        assert!(cache.pixels(&uploaded).is_none());
        assert_eq!(cache.forget_uploaded(), vec![uploaded.clone()]);
        assert!(!cache.contains(&uploaded));
        assert!(cache.contains(&waiting) && cache.contains(&failed));
    }

    #[test]
    fn signatures_change_with_any_input_and_are_stable() {
        let mut a = BTreeMap::new();
        a.insert("style".to_string(), "ring".to_string());
        let mut b = a.clone();
        assert_eq!(config_signature(&a), config_signature(&b));
        b.insert("style".to_string(), "bars".to_string());
        assert_ne!(config_signature(&a), config_signature(&b));
        // 鍵與值的邊界不會混淆
        let mut c = BTreeMap::new();
        c.insert("stylering".to_string(), String::new());
        assert_ne!(config_signature(&a), config_signature(&c));
        let neutral = WidgetToneConfig::default();
        let tinted = neutral.with_swatch(1);
        assert_ne!(
            look_signature(ThemeMode::Dark, neutral, None),
            look_signature(ThemeMode::Light, neutral, None)
        );
        assert_ne!(
            look_signature(ThemeMode::Dark, neutral, None),
            look_signature(ThemeMode::Dark, tinted, None)
        );
        let black = [0.0_f32, 1.0];
        let white = [1.0_f32, 0.0];
        assert_ne!(
            look_signature(ThemeMode::HighContrast, neutral, Some(&black)),
            look_signature(ThemeMode::HighContrast, neutral, Some(&white))
        );
        assert_eq!(density_milli(1.5), 1125);
        assert_eq!(density_milli(1.0), 750);
    }

    #[test]
    fn visible_range_and_prefetch_margin() {
        use ThumbPriority::{Deferred, Prefetch, Visible};
        // 視窗 100..500（高 400）：上下各 200 DIP 為預先產生範圍
        assert_eq!(thumb_priority(90.0, 120.0, 100.0, 500.0), Visible);
        assert_eq!(thumb_priority(480.0, 600.0, 100.0, 500.0), Visible);
        assert_eq!(thumb_priority(520.0, 600.0, 100.0, 500.0), Prefetch);
        assert_eq!(thumb_priority(690.0, 800.0, 100.0, 500.0), Prefetch);
        assert_eq!(thumb_priority(710.0, 800.0, 100.0, 500.0), Deferred);
        assert_eq!(thumb_priority(-60.0, -40.0, 100.0, 500.0), Prefetch);
        assert_eq!(thumb_priority(-200.0, -110.0, 100.0, 500.0), Deferred);
        // 邊界相接也算看得見
        assert_eq!(thumb_priority(500.0, 560.0, 100.0, 500.0), Visible);
    }

    #[test]
    fn schedule_puts_visible_first_then_prefetch_and_skips_done_and_far() {
        use ThumbPriority::{Deferred, Prefetch, Visible};
        let wants = [
            (Prefetch, false),
            (Visible, true),
            (Visible, false),
            (Deferred, false),
            (Prefetch, false),
            (Visible, false),
        ];
        assert_eq!(thumb_schedule(&wants), vec![2, 5, 0, 4]);
        assert_eq!(
            thumb_schedule(&[(Deferred, false), (Visible, true)]),
            Vec::<usize>::new()
        );
        assert_eq!(thumb_schedule(&[]), Vec::<usize>::new());
    }
}
