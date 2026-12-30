//! 展示架（小工具庫）與側邊欄的純邏輯（不呼叫任何 Win32 API）：搜尋、側邊欄列、展示架狀態、
//! 版面計算，以及縮圖快取的鍵與失效規則。
//!
//! - **內容**：展示架的單位是「內容」——套件的一個模式，或沒有模式的整個套件；使用者不需要知道它屬於
//!   哪個套件。每種內容一列，展開後並排它的每種樣式（[`deskkit_common::widget_look`]）。
//! - **搜尋**：比對內容的名稱與別名、樣式名稱、套件名稱、類別與說明，不分大小寫；查詢以空白分成多個
//!   詞，每個詞都要比對得到，只列出符合的內容。
//! - **側邊欄**：雙視圖——「桌面中」列已啟用的實例（依家族順序 → 款式順序 → 顯示名排序），
//!   「小工具庫」是可收合的樹：類別（見 [`super::ia`]）與它底下的內容；排序規則由呼叫端傳入（見 `collate`）。
//! - **展示架版面**：整頁共用一個尺寸。同一類的列排在同一張卡片裡，展開的列往下長出它的樣式，
//!   上方的列都不動。
//! - **縮圖快取**：鍵包含套件 ID、尺寸、外觀（主題與高對比系統色）、設定內容、套件內容標記與縮放比；
//!   任一項改變就是新鍵。同一個小工具同一尺寸只保留最新的一張，新縮圖完成前先顯示舊的（不閃爍佔位框）。

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use deskkit_common::widget_look::{self, StylePick, WidgetLook};
use deskkit_common::{
    ThemeMode, WidgetManifest, WidgetSize, WidgetToneConfig,
    family::{
        migration::{LEGACY_MIGRATION_MAP, LegacyPackage, legacy_package},
        registry::{FAMILIES, MODE_CONFIG_KEY, VARIANTS, family_of_package, modes_of_package},
    },
};

use crate::focus::FocusRect;

/// 縮圖的基準比例：縮圖快取記錄的陰影外擴與像素密度都以它為準，繪製時依實際顯示比例換算。
pub const THUMB_SCALE: f32 = 0.75;
/// 展示架卡片與設定頁預覽的顯示比例上限：接近實際尺寸，小字讀得清楚（縮圖也以此密度產生，放大不糊）。
pub const DETAIL_PREVIEW_SCALE: f32 = 0.9;
/// 縮圖渲染時保留給陰影的外擴邊（卡片 DIP；縮小前）。
pub const THUMB_OUTSET_DIP: f32 = 16.0;
/// 一張卡片畫面四周的留白：左右、上下相鄰的兩張畫面相距兩倍。
pub const TILE_PAD: f32 = 12.0;
/// 卡片畫面與下方名稱列的距離。
const CAPTION_GAP: f32 = 8.0;
/// 樣式名稱的高度。
const TITLE_H: f32 = 20.0;
/// 「加入」列高度。
const ACTION_H: f32 = 24.0;
/// 名稱與「加入」上下排列時的距離。
const STACK_GAP: f32 = 4.0;
/// 名稱與「加入」同一列時，留給「加入」與「桌面 N 個」的寬度。
const ACTION_W: f32 = 142.0;
/// 說明列的最小寬度：「+ 加入」與「桌面 10 個」並排放得下。
const ACTION_MIN_W: f32 = 130.0;
/// 說明列達到這個寬度時，名稱與「加入」排成同一列。
const ONE_ROW_MIN_W: f32 = 240.0;
/// 類別標題的高度。
pub const HEADING_H: f32 = 22.0;
/// 類別標題與下方卡片的距離。
const HEADING_GAP: f32 = 8.0;
/// 上一類的卡片與下一個類別標題的距離。
const GROUP_GAP: f32 = 28.0;
/// 載入失敗的套件：整列（名稱、原因與按鈕）的高度。
pub const NOTICE_H: f32 = 108.0;
/// 一種內容的一列（收合時就只有這一列）。
pub const ROW_H: f32 = 72.0;
/// 列的左右內距。
pub const ROW_PAD: f32 = 14.0;
/// 列右端「N 種 ›」或「+ 加入」的寬度。
pub const ROW_TAIL_W: f32 = 72.0;
/// 收合時的小預覽：最多幾張、寬度的範圍（隨清單加寬）、高寬比與間距。
pub const ROW_PREVIEWS: usize = 3;
const PREVIEW_W: (f32, f32) = (96.0, 124.0);
const PREVIEW_ASPECT: f32 = 0.47;
const PREVIEW_GAP: f32 = 8.0;
/// 圖示、名稱與說明至少要有的寬度：小預覽放不下時減少張數。
pub const ROW_TEXT_MIN_W: f32 = 220.0;
/// 展開的內容下緣多留的空間。
const BODY_PAD: f32 = 4.0;
/// 選了類別時，內容在這個數量以內就直接展開。
pub const AUTO_OPEN_MAX: usize = 5;
/// 設定頁預覽下方說明的高度（預覽與說明間另留 [`THUMB_LABEL_GAP`]）。
pub const THUMB_LABEL_H: f32 = 18.0;
/// 設定頁預覽與說明之間的距離。
pub const THUMB_LABEL_GAP: f32 = 8.0;

/// 尺寸的完整名稱（展示架卡片、螢幕閱讀器朗讀）。
#[must_use]
pub const fn size_name(size: WidgetSize) -> &'static str {
    size.display_name()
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
    /// 與 `modes` 同序：每種內容的樣式名稱（沒有模式的套件只有一組）
    pub styles: &'a [Vec<String>],
}

/// 一種內容可搜尋的文字（小寫）：設定值、選項名稱，以及註冊表的款式名稱、別名與整併前套件 ID 的尾段。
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

/// 套件中符合搜尋詞的內容（模式；沒有模式的套件以 `None` 表示它自己），依模式順序。
///
/// 不分大小寫，每個詞都要比對得到；沒有搜尋詞時全部列出。先找名稱、別名或樣式名稱符合的內容；都沒有時，
/// 套件名稱、類別、說明或套件 ID 符合就列出它的全部內容。
#[must_use]
pub fn matching_contents(terms: &[String], package: &ShelfPackage<'_>) -> Vec<Option<String>> {
    let all = || -> Vec<Option<String>> {
        if package.modes.is_empty() {
            vec![None]
        } else {
            package
                .modes
                .iter()
                .map(|(value, _)| Some(value.clone()))
                .collect()
        }
    };
    if terms.is_empty() {
        return all();
    }
    let any = |fields: &[String], term: &str| fields.iter().any(|f| f.contains(term));
    let mut names = vec![package.name.to_lowercase(), package.category.to_lowercase()];
    if let Some(family) = FAMILIES.iter().find(|f| f.package_id == package.id) {
        names.push(family.name.to_lowercase());
        names.extend(family.aliases.iter().map(|a| a.to_lowercase()));
    }
    if package.modes.is_empty() {
        // 單一內容的套件：款式名稱與別名等同套件名稱
        names.extend(package.styles.iter().flatten().map(|s| s.to_lowercase()));
        for variant in modes_of_package(package.id) {
            names.extend(mode_fields(package.id, variant.id, variant.name));
        }
    }
    let hits: Vec<Option<String>> = package
        .modes
        .iter()
        .enumerate()
        .filter(|(i, (value, label))| {
            let mut fields = mode_fields(package.id, value, label);
            let styles = package.styles.get(*i).into_iter().flatten();
            fields.extend(styles.map(|s| s.to_lowercase()));
            terms.iter().any(|t| any(&fields, t))
                && terms.iter().all(|t| any(&fields, t) || any(&names, t))
        })
        .map(|(_, (value, _))| Some(value.clone()))
        .collect();
    if !hits.is_empty() {
        return hits;
    }
    names.push(package.description.to_lowercase());
    names.push(package.id.to_lowercase());
    if terms.iter().all(|t| any(&names, t)) {
        all()
    } else {
        Vec::new()
    }
}

/// 把一種內容的樣式分成符合搜尋的與其他的，各自維持原本的順序。
///
/// `own` 是內容、套件與類別的名稱：搜尋詞都在這些名稱裡時，要找的是內容本身，全部列出。
/// 其餘的詞要出現在樣式名稱裡；沒有任何樣式符合時（例如只有說明符合）也全部列出。
pub fn split_hits<T>(
    terms: &[String],
    own: &[&str],
    looks: Vec<T>,
    name: impl Fn(&T) -> &str,
) -> (Vec<T>, Vec<T>) {
    let own: Vec<String> = own.iter().map(|n| n.to_lowercase()).collect();
    let wanted: Vec<&String> = terms
        .iter()
        .filter(|t| !own.iter().any(|n| n.contains(*t)))
        .collect();
    let (hits, others): (Vec<T>, Vec<T>) = looks.into_iter().partition(|look| {
        let name = name(look).to_lowercase();
        wanted.iter().all(|t| name.contains(*t))
    });
    if hits.is_empty() {
        (others, hits)
    } else {
        (hits, others)
    }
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
    /// 小工具庫：類別與內容的樹（點擊→展示架只顯示那一類或那一種內容）
    Library,
}

/// 側邊欄小工具清單的一列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarRow {
    /// 小工具（`ui.widgets` 的索引）
    Widget(usize),
    /// 展示架類別（識別鍵；「小工具庫」視圖）
    Category(String),
    /// 展開的類別底下的一種內容（「小工具庫」視圖）
    Content(ContentId),
}

/// 一種內容的識別：套件與模式，與實例、清單索引無關。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ContentId {
    /// 套件 ID
    pub package: String,
    /// 模式（沒有模式的套件為 `None`）
    pub mode: Option<String>,
}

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

/// 「更多小工具」與上面的類別之間的距離（中間有一條分隔線）。
pub const MORE_ROW_GAP: f32 = 14.0;

impl SidebarLayout {
    /// 依視圖建立側邊欄版面（類別清單與比對規則由呼叫端傳入）。
    ///
    /// - [`SidebarView::OnDesktop`]：只列已啟用的實例，依 `categories` 的順序排列（不在其中的排最後），
    ///   每一列等距、沒有標題。同一類別依「家族順序 → 小工具名稱 → 模式 → 第幾個」排序，
    ///   同名的列排在一起。
    /// - [`SidebarView::Library`]：`tree` 的每一列，依傳入的順序。
    #[must_use]
    pub fn build(
        entries: &[SidebarEntry<'_>],
        view: SidebarView,
        categories: &[String],
        tree: &[SidebarRow],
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
                for i in order {
                    layout.rows.push((SidebarRow::Widget(i), y));
                    y += super::SIDEBAR_ROW_PITCH;
                }
            }
            SidebarView::Library => {
                for row in tree {
                    if matches!(row, SidebarRow::Category(id) if id == super::ia::SHELF_MORE) {
                        y += MORE_ROW_GAP;
                    }
                    layout.rows.push((row.clone(), y));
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

/// 小工具庫裡套件的順序：官方依家族順序（最常用、最總括的在前），其餘排在後面。
#[must_use]
pub fn shelf_rank(package_id: &str) -> usize {
    FAMILIES
        .iter()
        .position(|family| family.package_id == package_id)
        .unwrap_or(usize::MAX)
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
// 展示架：狀態與內容
// ---------------------------------------------------------------------------------------------

/// 尺寸選擇由左到右的順序。
pub const SHELF_SIZES: [WidgetSize; 7] = WidgetSize::ALL;

/// 支援的尺寸中形狀最接近 `wanted` 的一個（見 [`WidgetSize::nearest_in`]）。
#[must_use]
pub fn nearest_size(sizes: &[WidgetSize], wanted: WidgetSize) -> Option<WidgetSize> {
    wanted.nearest_in(sizes)
}

/// 展示架的狀態：選中的類別或內容、整頁共用的尺寸與收合狀態（重新整理後保留）。
#[derive(Debug, Clone, PartialEq)]
pub struct ShelfState {
    /// 選中的類別（[`super::ia::SHELF_CATEGORY_ALL`] 為全部）
    pub category: String,
    /// 側邊欄選中的一種內容：只列出它
    pub content: Option<ContentId>,
    /// 整頁共用的尺寸；不支援的內容用最接近的（[`nearest_size`]）
    pub size: WidgetSize,
    /// 使用者自己展開或收合過的列：`(清單, 內容)` → 是否展開。每份清單各自記得
    pub folds: HashMap<(String, ContentId), bool>,
    /// 側邊欄展開中的類別
    pub tree_open: HashSet<String>,
    /// 搜尋時不符合的樣式也要列出來的內容；換了搜尋字詞就重新開始
    pub every_look: Vec<ContentId>,
}

impl Default for ShelfState {
    /// 預設中型 4×2：看得出每種內容的樣子與圖表，一般視窗寬度仍能並排兩張以上。
    fn default() -> Self {
        Self {
            category: super::ia::SHELF_CATEGORY_ALL.to_string(),
            content: None,
            size: WidgetSize::Medium4x2,
            folds: HashMap::new(),
            tree_open: HashSet::new(),
            every_look: Vec::new(),
        }
    }
}

/// 一種內容在 `size` 看得出不同的每種樣子與名稱；只有一個時名稱是空的：沒有別的可以比較，
/// 樣式名稱說的特徵在這個尺寸也未必看得到，由呼叫端改用內容的名稱。
#[must_use]
pub fn shelf_looks(
    manifest: &WidgetManifest,
    mode: Option<&str>,
    size: Option<WidgetSize>,
) -> Vec<(WidgetLook, String)> {
    let styles = widget_look::styles(manifest, mode, size);
    if styles.is_empty() {
        return vec![(WidgetLook::of_mode(mode), String::new())];
    }
    let single = styles.len() == 1;
    styles
        .into_iter()
        .map(|(style, name)| {
            let name = if single { String::new() } else { name };
            let look = WidgetLook {
                mode: mode.map(str::to_string),
                style: Some(style),
            };
            (look, name)
        })
        .collect()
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

/// 一種內容的一句說明：模式選項自己的說明，沒有寫時用套件的說明。
#[must_use]
pub fn content_caption(manifest: &WidgetManifest, mode: Option<&str>) -> String {
    manifest
        .config
        .iter()
        .find(|field| field.key == MODE_CONFIG_KEY)
        .and_then(|field| {
            let option = |o: &&deskkit_common::ConfigChoiceOption| Some(o.value.as_str()) == mode;
            field.options.iter().find(option)
        })
        .map(|option| option.description.as_str())
        .filter(|text| !text.is_empty())
        .unwrap_or(&manifest.widget.description)
        .to_string()
}

/// 換成 `shown` 的樣子之後的設定值（預設的樣子為原設定）：縮圖的鍵與宿主渲染都用這一份。
#[must_use]
pub fn config_for_look(
    values: &BTreeMap<String, String>,
    shown: &WidgetLook,
) -> BTreeMap<String, String> {
    let mut values = values.clone();
    shown.apply_to(&mut values);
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

/// 實例目前顯示的樣式；沒有樣式可選時為 `None`。
#[must_use]
pub fn instance_style(
    manifest: &WidgetManifest,
    values: &BTreeMap<String, String>,
) -> Option<StylePick> {
    widget_look::current_style(manifest, instance_mode(manifest, values).as_deref(), values)
}

// ---------------------------------------------------------------------------------------------
// 展示架版面
// ---------------------------------------------------------------------------------------------

/// 展開後的一張卡片（座標相對於清單左上角）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShelfTile {
    /// 整張卡片，含四周的留白
    pub frame: FocusRect,
    /// 小工具的畫面（不含陰影）
    pub picture: FocusRect,
    /// 畫面相對於桌面實際大小的比例
    pub scale: f32,
    /// 樣式名稱
    pub title: FocusRect,
    /// 「加入」與「桌面 N 個」；與名稱同一列時靠右
    pub action: FocusRect,
}

/// 清單中一種內容的版面輸入。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShelfBlock {
    /// 顯示的尺寸；`None` 為載入失敗的套件，整列說明原因
    pub size: Option<WidgetSize>,
    /// 樣式數
    pub looks: usize,
    /// 展開的程度（0 收合、1 展開；動畫途中在兩者之間）
    pub open: f32,
    /// 完全展開時，樣式下面的說明區塊的高度（社群小工具；其他為 0）
    pub detail: f32,
}

/// 清單中一種內容的版面。
#[derive(Debug, Clone, PartialEq)]
pub struct BlockLayout {
    /// 這種內容佔的範圍：列與目前露出的樣式
    pub frame: FocusRect,
    /// 圖示、名稱與說明的那一列
    pub row: FocusRect,
    /// 收合時的小預覽，由左到右
    pub previews: Vec<FocusRect>,
    /// 小預覽相對於桌面實際大小的比例
    pub preview_scale: f32,
    /// 每種樣式完全展開時的位置；完全收合時是空的
    pub tiles: Vec<ShelfTile>,
    /// 樣式下面的說明區塊完全展開時的位置
    pub detail: Option<FocusRect>,
}

/// 一類內容：同一張卡片裡的幾列。
#[derive(Debug, Clone, PartialEq)]
pub struct GroupLayout {
    /// 類別標題的上緣（只有一類時沒有標題）
    pub heading: Option<f32>,
    /// 整張卡片
    pub card: FocusRect,
    /// 依顯示順序的內容
    pub blocks: Vec<BlockLayout>,
}

/// 展示架清單的版面。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShelfLayout {
    /// 依類別順序
    pub groups: Vec<GroupLayout>,
    /// 清單總高度
    pub height: f32,
}

/// 一列要放得下最多張時，卡片畫面可以縮到的比例：寬型 6×4 縮得多一些，一般視窗才能並排兩張。
const fn min_scale(size: WidgetSize) -> f32 {
    match size {
        WidgetSize::XLarge6x4 => 0.64,
        // 一格寬或一格高的卡片本來就很小：不再縮
        WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => DETAIL_PREVIEW_SCALE,
        _ => 0.72,
    }
}

/// `looks` 種樣式以 `size` 並排：一列剛好填滿 `width`，畫面與說明靠左對齊。回傳卡片與底端。
fn layout_tiles(
    size: WidgetSize,
    looks: usize,
    (left, top): (f32, f32),
    width: f32,
) -> (Vec<ShelfTile>, f32) {
    let (full_w, full_h) = size.dip_dimensions();
    let min_w = (full_w * min_scale(size)).max(ACTION_MIN_W) + 2.0 * TILE_PAD;
    let columns = (width / min_w).floor().max(1.0);
    let tile_w = width / columns;
    let scale = ((tile_w - 2.0 * TILE_PAD) / full_w).min(DETAIL_PREVIEW_SCALE);
    let (w, h) = (full_w * scale, full_h * scale);
    let caption_w = w.max(ACTION_MIN_W);
    let mut tiles: Vec<ShelfTile> = Vec::with_capacity(looks);
    let (mut x, mut y, mut bottom) = (left, top, top);
    for _ in 0..looks {
        if x > left && x + tile_w > left + width + 0.5 {
            (x, y) = (left, bottom);
        }
        let (x0, x1) = (x + TILE_PAD, x + TILE_PAD + caption_w);
        let picture = FocusRect::new(x0, y + TILE_PAD, x0 + w, y + TILE_PAD + h);
        let caption = picture.bottom + CAPTION_GAP;
        let (title, action) = if caption_w >= ONE_ROW_MIN_W {
            let title_top = caption + (ACTION_H - TITLE_H) * 0.5;
            (
                FocusRect::new(x0, title_top, x1 - ACTION_W, title_top + TITLE_H),
                FocusRect::new(x1 - ACTION_W, caption, x1, caption + ACTION_H),
            )
        } else {
            let action_top = caption + TITLE_H + STACK_GAP;
            (
                FocusRect::new(x0, caption, x1, caption + TITLE_H),
                FocusRect::new(x0, action_top, x1, action_top + ACTION_H),
            )
        };
        let frame = FocusRect::new(x, y, x + tile_w, action.bottom + TILE_PAD);
        bottom = frame.bottom;
        x += tile_w;
        tiles.push(ShelfTile {
            frame,
            picture,
            scale,
            title,
            action,
        });
    }
    (tiles, bottom)
}

/// 收合時的小預覽：靠右排在「N 種 ›」左邊，寬度不夠時減少張數。回傳位置與顯示比例。
fn layout_previews(size: WidgetSize, looks: usize, row: FocusRect) -> (Vec<FocusRect>, f32) {
    let (full_w, full_h) = size.dip_dimensions();
    let right = row.right - ROW_PAD - ROW_TAIL_W;
    let room = right - row.left - ROW_PAD - ROW_TEXT_MIN_W;
    // 每一種尺寸用同樣大小的範圍：以並排兩張橫條剛好放得下為準
    let slot = (room * 0.5 - PREVIEW_GAP).clamp(PREVIEW_W.0, PREVIEW_W.1);
    let scale = (slot / full_w).min(slot * PREVIEW_ASPECT / full_h);
    let (w, h) = (full_w * scale, full_h * scale);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let fits = (room / (w + PREVIEW_GAP)).floor().max(0.0) as usize;
    let count = looks.min(ROW_PREVIEWS).min(fits);
    let top = f32::midpoint(row.top, row.bottom) - h * 0.5;
    let rects = (0..count)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let x = right - (count - i) as f32 * (w + PREVIEW_GAP);
            FocusRect::new(x, top, x + w, top + h)
        })
        .collect();
    (rects, scale)
}

/// 展示架清單的版面：同一類的內容是同一張卡片裡的幾列，展開的列往下長出它的樣式。只有一類時沒有
/// 標題，除非 `always_heading`。
#[must_use]
pub fn layout_shelf(groups: &[Vec<ShelfBlock>], width: f32, always_heading: bool) -> ShelfLayout {
    let mut layout = ShelfLayout::default();
    let mut y = 0.0_f32;
    for (g, contents) in groups.iter().enumerate() {
        if g > 0 {
            y += GROUP_GAP;
        }
        let heading = (always_heading || groups.len() > 1).then_some(y);
        if heading.is_some() {
            y += HEADING_H + HEADING_GAP;
        }
        let top = y;
        let mut blocks = Vec::with_capacity(contents.len());
        for block in contents {
            let height = if block.size.is_some() {
                ROW_H
            } else {
                NOTICE_H
            };
            let row = FocusRect::new(0.0, y, width, y + height);
            let mut out = BlockLayout {
                frame: row,
                row,
                previews: Vec::new(),
                preview_scale: 1.0,
                tiles: Vec::new(),
                detail: None,
            };
            if let Some(size) = block.size {
                (out.previews, out.preview_scale) = layout_previews(size, block.looks, row);
                if block.open > 0.0 {
                    let inset = ROW_PAD - TILE_PAD;
                    let (tiles, bottom) =
                        layout_tiles(size, block.looks, (inset, row.bottom), width - 2.0 * inset);
                    out.tiles = tiles;
                    let mut bottom = bottom + BODY_PAD;
                    if block.detail > 0.0 {
                        let area = FocusRect::new(0.0, bottom, width, bottom + block.detail);
                        out.detail = Some(area);
                        bottom = area.bottom;
                    }
                    out.frame.bottom += (bottom - row.bottom) * block.open.min(1.0);
                }
            }
            y = out.frame.bottom;
            blocks.push(out);
        }
        layout.groups.push(GroupLayout {
            heading,
            card: FocusRect::new(0.0, top, width, y),
            blocks,
        });
    }
    layout.height = y;
    layout
}

/// 尺寸或收合狀態改變後的捲動位置：`old` 捲到 `top`（清單座標）時最上面的那一列或那張卡片，在 `new`
/// 中仍在同樣的地方。兩邊都是 `(識別, 上緣)`，由上到下；找不到同一個時往下找。
#[must_use]
pub fn keep_in_view<K: PartialEq>(old: &[(K, f32)], new: &[(K, f32)], top: f32) -> Option<f32> {
    old.iter()
        .filter(|(_, y)| *y >= top - 0.5)
        .find_map(|(key, from)| {
            let (_, to) = new.iter().find(|(k, _)| k == key)?;
            Some(to - (from - top).min(ROW_H))
        })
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
    /// 展示架上的樣子（預設值為小工具目前的設定）：同尺寸的不同模式與樣式各自保留縮圖
    pub shown: WidgetLook,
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
    /// 宿主直接給的 GPU 圖：放進快取時移到位圖表
    pub image: Option<crate::GpuImage>,
    /// 影像四周陰影外擴邊（DIP，已乘上縮圖比例）
    pub outset_dip: f32,
    /// 宿主給的內容版次（見 [`super::ManagerThumbnail::revision`]）
    pub revision: u64,
    /// 固定的示意內容（見 [`super::ManagerThumbnail::sample`]）
    pub sample: bool,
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
            .find(|(k, _)| k.instance == key.instance && k.size == key.size && k.shown == key.shown)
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
                k.instance == key.instance
                    && k.size == key.size
                    && k.shown == key.shown
                    && **k != key
            })
            .cloned()
            .collect();
        for k in &replaced {
            self.entries.remove(k);
        }
        self.entries.insert(key, state);
        replaced
    }

    /// 全部縮圖的像素佔用（GPU 位圖或還沒上傳的像素，位元組）。
    #[must_use]
    pub fn image_bytes(&self) -> usize {
        self.entries.values().map(image_bytes).sum()
    }

    /// 縮圖佔用超過 `limit` 時移除不在 `keep` 裡的，直到剩一半的額度（不必每張都整理一次）；
    /// 回傳被移除的鍵。捲回去時重新產生。
    pub fn trim(&mut self, limit: usize, keep: impl Fn(&ThumbKey) -> bool) -> Vec<ThumbKey> {
        let mut bytes = self.image_bytes();
        if bytes <= limit {
            return Vec::new();
        }
        let mut spare: Vec<(ThumbKey, usize)> = self
            .entries
            .iter()
            .filter(|(key, _)| !keep(key))
            .map(|(key, state)| (key.clone(), image_bytes(state)))
            .collect();
        spare.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
        let mut gone = Vec::new();
        for (key, size) in spare {
            if bytes <= limit / 2 {
                break;
            }
            bytes -= size;
            self.entries.remove(&key);
            gone.push(key);
        }
        gone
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

/// 一張縮圖的像素佔用。
fn image_bytes(state: &ThumbState) -> usize {
    match state {
        ThumbState::Ready(img) => img.width_px as usize * img.height_px as usize * 4,
        ThumbState::Failed(_) => 0,
    }
}

/// 管理中心全部縮圖的像素上限：超過時先丟掉離可視範圍遠的。
pub const THUMB_MEMORY_LIMIT: usize = 48 << 20;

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

/// 結合自訂字族、已匯入字型簽章與桌布變更次數的外觀雜湊（任一改變時受影響的縮圖自動失效）。
#[must_use]
pub fn look_signature_with_font(
    theme: ThemeMode,
    tone: WidgetToneConfig,
    high_contrast_colors: Option<&[f32]>,
    font_family: &str,
    fonts_sig: &str,
    backdrop_epoch: u32,
) -> u64 {
    let base = look_signature(theme, tone, high_contrast_colors);
    let h = fnv1a(font_family.bytes(), base);
    let h = fnv1a(fonts_sig.bytes(), h);
    fnv1a(backdrop_epoch.to_le_bytes(), h)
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
            include_str!("../../../../widgets/widget-alarm/manifest.toml"),
            include_str!("../../../../widgets/widget-focus/manifest.toml"),
            include_str!("../../../../widgets/widget-timer/manifest.toml"),
            include_str!("../../../../widgets/widget-sticky/manifest.toml"),
            include_str!("../../../../widgets/widget-controls/manifest.toml"),
            include_str!("../../../../widgets/widget-media/manifest.toml"),
            include_str!("../../../../widgets/widget-weather/manifest.toml"),
            include_str!("../../../../widgets/widget-album/manifest.toml"),
            include_str!("../../../../widgets/widget-home/manifest.toml"),
            include_str!("../../../../widgets/widget-stocks/manifest.toml"),
            include_str!("../../../../widgets/widget-ai-usage/manifest.toml"),
            include_str!("../../../../widgets/widget-launcher/manifest.toml"),
        ]
        .into_iter()
        .map(official)
        .collect()
    }

    /// 符合搜尋的官方內容 `(套件, 模式)`。
    fn found(query: &str) -> Vec<(String, Option<String>)> {
        officials()
            .iter()
            .flat_map(|m| {
                let modes = shelf_modes(m);
                let names = |mode: Option<&str>| {
                    let looks = shelf_looks(m, mode, None);
                    looks.into_iter().map(|(_, name)| name).collect::<Vec<_>>()
                };
                let styles: Vec<Vec<String>> = if modes.is_empty() {
                    vec![names(None)]
                } else {
                    modes.iter().map(|(mode, _)| names(Some(mode))).collect()
                };
                let id = m.widget.id.trim_start_matches("com.deskkit.").to_string();
                matching_contents(
                    &query_terms(query),
                    &ShelfPackage {
                        id: &m.widget.id,
                        name: &m.widget.name,
                        description: &m.widget.description,
                        category: "",
                        modes: &modes,
                        styles: &styles,
                    },
                )
                .into_iter()
                .map(move |mode| (id.clone(), mode))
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
            styles: &[],
        };
        let matches = |query: &str| matching_contents(&query_terms(query), &package) == [None];
        for query in ["  RAIN ", "天氣", "目前", "必看", "天氣 example", "   "] {
            assert!(matches(query), "{query}");
        }
        // 每個詞都要比對得到；全形與半形不互相轉換
        for query in ["天氣 股票", "ＲＡＩＮ"] {
            assert!(!matches(query), "{query}");
        }
    }

    #[test]
    fn search_lists_only_the_contents_that_match() {
        for (query, expected) in [
            ("番茄鐘", vec![("timer", Some("pomodoro"))]),
            ("碼錶", vec![("timer", Some("stopwatch"))]),
            ("鬧鐘", vec![("alarm", None)]),
            ("照片", vec![("album", None)]),
            ("智慧家庭", vec![("home", None)]),
            ("便條紙", vec![("sticky", None)]),
            ("控制中心", vec![("controls", None)]),
            ("記憶體", vec![("system-monitor", Some("memory"))]),
            ("處理器", vec![("system-monitor", Some("cpu"))]),
            ("GPU", vec![("system-monitor", Some("gpu"))]),
            // 行事曆與時鐘都有農曆的樣式
            (
                "農曆",
                vec![("time", Some("calendar")), ("time", Some("clock"))],
            ),
            ("行事曆", vec![("time", Some("calendar"))]),
            // 改名前的名稱也找得到
            ("處理序排行", vec![("system-monitor", Some("processes"))]),
            ("顯示卡監測", vec![("system-monitor", Some("gpu"))]),
            ("單一裝置電量", vec![("power", None)]),
            ("天氣", vec![("weather", None)]),
            ("快速啟動器", vec![("launcher", None)]),
            // 套件名稱加內容名稱
            ("系統監測 記憶體", vec![("system-monitor", Some("memory"))]),
            // 樣式名稱
            ("世界時鐘", vec![("time", Some("clock"))]),
            ("大封面", vec![("media", Some("now-playing"))]),
            ("不存在的小工具", Vec::new()),
        ] {
            let expected: Vec<(String, Option<String>)> = expected
                .into_iter()
                .map(|(id, mode)| (id.to_string(), mode.map(str::to_string)))
                .collect();
            assert_eq!(found(query), expected, "{query}");
        }
        // 套件名稱命中：列出它的全部內容
        assert_eq!(found("系統監測").len(), 5);
        assert_eq!(found("").len(), VARIANTS.len());
    }

    #[test]
    fn a_style_name_finds_every_content_that_offers_it() {
        let rings = found("圓環");
        assert!(rings.len() >= 6, "{rings:?}");
        for (id, mode) in [("time", Some("countdown")), ("power", None)] {
            assert!(rings.contains(&(id.to_string(), mode.map(str::to_string))));
        }
    }

    #[test]
    fn a_search_keeps_only_the_styles_it_names() {
        let split = |query: &str, looks: &[&'static str]| {
            let own = ["時鐘", "日期與時間"];
            split_hits(&query_terms(query), &own, looks.to_vec(), |n| n)
        };
        let clocks = ["經典", "世界時鐘", "圓形時鐘"];
        assert_eq!(
            split("圓形", &clocks),
            (vec!["圓形時鐘"], vec!["經典", "世界時鐘"])
        );
        // 內容自己的名稱、或沒有搜尋：全部列出，順序不變
        assert_eq!(split("時鐘", &clocks), (clocks.to_vec(), vec![]));
        assert_eq!(split("", &clocks), (clocks.to_vec(), vec![]));
        // 內容名稱加樣式名稱：只列那個樣式
        assert_eq!(split("時鐘 經典", &clocks).0, ["經典"]);
        // 只有說明符合：全部列出
        assert_eq!(split("現在", &clocks), (clocks.to_vec(), vec![]));
    }

    #[test]
    fn every_official_style_is_listed_at_some_size() {
        for manifest in officials() {
            let modes = shelf_modes(&manifest);
            let modes: Vec<Option<&str>> = if modes.is_empty() {
                vec![None]
            } else {
                modes.iter().map(|(mode, _)| Some(mode.as_str())).collect()
            };
            for mode in modes {
                for (look, name) in shelf_looks(&manifest, mode, None) {
                    let listed = manifest.widget.sizes.iter().any(|size| {
                        let looks = shelf_looks(&manifest, mode, Some(*size));
                        looks.iter().any(|(known, _)| *known == look)
                    });
                    assert!(listed, "{} {mode:?}「{name}」", manifest.widget.id);
                }
            }
        }
    }

    #[test]
    fn every_content_says_what_it_shows_and_names_its_styles() {
        for manifest in officials() {
            let modes = shelf_modes(&manifest);
            let modes: Vec<Option<&str>> = if modes.is_empty() {
                vec![None]
            } else {
                modes.iter().map(|(mode, _)| Some(mode.as_str())).collect()
            };
            for mode in modes {
                let at = format!("{} {mode:?}", manifest.widget.id);
                let caption = content_caption(&manifest, mode);
                assert!(!caption.is_empty(), "{at}");
                assert!(
                    mode.is_none() || caption != manifest.widget.description,
                    "{at}"
                );
                for size in SHELF_SIZES {
                    let looks = shelf_looks(&manifest, mode, Some(size));
                    let named = looks.iter().filter(|(_, name)| !name.is_empty()).count();
                    let expected = if looks.len() == 1 { 0 } else { looks.len() };
                    assert_eq!(named, expected, "{at} {size:?}");
                }
            }
        }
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
    fn a_missing_size_uses_the_nearest_one() {
        use WidgetSize::{Large4x4, Medium4x2, Small2x2, XLarge6x4};
        for size in SHELF_SIZES {
            assert_eq!(nearest_size(&SHELF_SIZES, size), Some(size));
        }
        assert_eq!(
            nearest_size(&[Large4x4, Small2x2, Medium4x2], XLarge6x4),
            Some(Large4x4)
        );
        assert_eq!(
            nearest_size(&[Large4x4, XLarge6x4], Small2x2),
            Some(Large4x4)
        );
        assert_eq!(nearest_size(&[], Medium4x2), None);
    }

    #[test]
    fn an_instance_without_a_known_mode_counts_as_the_default() {
        let manifest = official(include_str!(
            "../../../../widgets/widget-system-monitor/manifest.toml"
        ));
        let mode = |value: Option<&str>| {
            let values = value
                .map(|v| (MODE_CONFIG_KEY.to_string(), v.to_string()))
                .into_iter()
                .collect();
            instance_mode(&manifest, &values)
        };
        assert_eq!(mode(None), mode(Some("overview")));
        assert_eq!(mode(Some("no-such-mode")), mode(Some("overview")));
        assert_ne!(mode(Some("memory")), mode(None));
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
        let layout = SidebarLayout::build(
            &entries,
            SidebarView::OnDesktop,
            &categories,
            &[],
            &code_point,
        );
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
        // 每一列等距，換類別也一樣；總高度剛好包住最後一列
        let pitch = super::super::SIDEBAR_ROW_PITCH;
        let steps: Vec<f32> = layout.rows.windows(2).map(|w| w[1].1 - w[0].1).collect();
        for step in &steps {
            assert!((step - pitch).abs() < 0.01, "{steps:?}");
        }
        assert!((layout.height - 6.0 * pitch).abs() < 0.01);
        assert!(layout.widget_y(4).is_some_and(|y| y.abs() < 0.01));
        assert!(layout.widget_y(0).is_none());
        // 全部停用：清單為空（無任何列與標題）
        let all_hidden = SidebarLayout::build(
            &entries[..1],
            SidebarView::OnDesktop,
            &categories,
            &[],
            &code_point,
        );
        assert_eq!(all_hidden, SidebarLayout::default());
        // 同名：顯示名相同時比對仍保留（此處以原索引定序）
        assert_eq!(sorted_by_name(&["X", "X"], &code_point), [0, 1]);
    }

    #[test]
    fn sidebar_library_view_lists_the_tree_rows() {
        let entries = [sidebar_entry("天氣", 1, "com.deskkit.weather", "life")];
        let tree = [
            SidebarRow::Category("system".to_string()),
            SidebarRow::Content(ContentId {
                package: "com.deskkit.system-monitor".to_string(),
                mode: Some("cpu".to_string()),
            }),
            SidebarRow::Category("time".to_string()),
        ];
        let layout = SidebarLayout::build(&entries, SidebarView::Library, &[], &tree, &code_point);
        let rows: Vec<SidebarRow> = layout.rows.iter().map(|(r, _)| r.clone()).collect();
        assert_eq!(rows, tree);
        assert!((layout.height - 3.0 * super::super::SIDEBAR_ROW_PITCH).abs() < 0.01);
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

    /// 支援的視窗寬度（740、820、1000、1120、1200、1280、1600）對應的清單寬度。
    const LIST_WIDTHS: [f32; 7] = [468.0, 548.0, 728.0, 848.0, 928.0, 1008.0, 1328.0];

    /// 官方套件各一類（以 `size` 或最接近的尺寸），再加樣式很多的第三方內容與載入失敗的套件。
    fn shelf_blocks(size: WidgetSize, open: f32) -> Vec<Vec<ShelfBlock>> {
        let mut groups: Vec<Vec<ShelfBlock>> = officials()
            .iter()
            .map(|manifest| {
                let size = nearest_size(&manifest.widget.sizes, size);
                let modes = shelf_modes(manifest);
                let block = |mode: Option<&str>| ShelfBlock {
                    size,
                    looks: shelf_looks(manifest, mode, size).len(),
                    open,
                    detail: 0.0,
                };
                if modes.is_empty() {
                    vec![block(None)]
                } else {
                    modes.iter().map(|(mode, _)| block(Some(mode))).collect()
                }
            })
            .collect();
        let other = |size, looks| ShelfBlock {
            size,
            looks,
            open,
            detail: 0.0,
        };
        groups.push(vec![
            other(Some(size), 14),
            other(None, 1),
            other(Some(WidgetSize::XLarge6x4), 1),
        ]);
        groups
    }

    /// 一張卡片裡的每一塊都在內距以內、互不重疊，畫面維持實際比例。
    fn check_tile(tile: &ShelfTile, size: WidgetSize, at: &str) {
        let (w, h) = size.dip_dimensions();
        assert!((tile.picture.width() - w * tile.scale).abs() < 0.01, "{at}");
        assert!(
            (tile.picture.height() - h * tile.scale).abs() < 0.01,
            "{at}"
        );
        assert!(tile.scale <= DETAIL_PREVIEW_SCALE + 0.001, "{at}");
        let parts = [tile.picture, tile.title, tile.action];
        for (i, a) in parts.iter().enumerate() {
            assert!(
                a.left >= tile.frame.left + TILE_PAD - 0.01
                    && a.right <= tile.frame.right - TILE_PAD + 0.01
                    && a.top >= tile.frame.top + TILE_PAD - 0.01
                    && a.bottom <= tile.frame.bottom - TILE_PAD + 0.01,
                "{at}：超出卡片 {a:?} {:?}",
                tile.frame
            );
            for b in parts.iter().skip(i + 1) {
                assert!(a.intersect(b).is_none(), "{at}：{a:?} 與 {b:?} 重疊");
            }
        }
        // 五個字的名稱、「+ 加入」與「桌面 N 個」放得下
        assert!(tile.title.width() >= 90.0, "{at}：{:?}", tile.title);
        assert!(
            tile.action.width() >= ACTION_MIN_W - 0.01,
            "{at}：{:?}",
            tile.action
        );
    }

    #[test]
    fn open_styles_are_equal_and_never_overlap_at_every_window_size() {
        for size in SHELF_SIZES {
            let groups = shelf_blocks(size, 1.0);
            for width in LIST_WIDTHS {
                let at = format!("{size:?} 寬 {width}");
                let layout = layout_shelf(&groups, width, false);
                let mut end = 0.0_f32;
                for (contents, group) in groups.iter().zip(&layout.groups) {
                    let heading = group.heading.expect("heading");
                    assert!(heading >= end, "{at}：標題與上一類重疊");
                    end = group.card.top;
                    for (content, block) in contents.iter().zip(&group.blocks) {
                        assert!((block.frame.top - end).abs() < 0.01, "{at}：列與列相接");
                        end = block.frame.bottom;
                        let Some(shown) = content.size else {
                            assert!(block.tiles.is_empty(), "{at}");
                            continue;
                        };
                        assert_eq!(block.tiles.len(), content.looks, "{at}");
                        let first = block.tiles[0].frame;
                        for (i, tile) in block.tiles.iter().enumerate() {
                            check_tile(tile, shown, &at);
                            assert!((tile.frame.width() - first.width()).abs() < 0.01, "{at}");
                            assert!((tile.frame.height() - first.height()).abs() < 0.01, "{at}");
                            assert!(
                                tile.frame.top >= block.row.bottom - 0.01
                                    && tile.frame.bottom <= block.frame.bottom + 0.01
                                    && tile.frame.left >= 0.0
                                    && tile.frame.right <= width + 0.01,
                                "{at}"
                            );
                            for other in &block.tiles[i + 1..] {
                                assert!(
                                    tile.frame.right <= other.frame.left + 0.01
                                        || tile.frame.bottom <= other.frame.top + 0.01,
                                    "{at}"
                                );
                            }
                        }
                    }
                    assert!((group.card.bottom - end).abs() < 0.01, "{at}");
                }
                assert!((layout.height - end).abs() < 0.01, "{at}");
                // 只有一類時不需要標題
                let single = layout_shelf(&groups[..1], width, false);
                assert_eq!(single.groups[0].heading, None);
                assert!(single.groups[0].card.top.abs() < 0.01);
            }
        }
    }

    #[test]
    fn closed_rows_are_one_line_with_up_to_three_previews() {
        for size in SHELF_SIZES {
            for width in LIST_WIDTHS {
                let groups = shelf_blocks(size, 0.0);
                let layout = layout_shelf(&groups, width, false);
                for (content, block) in groups
                    .iter()
                    .flatten()
                    .zip(layout.groups.iter().flat_map(|g| &g.blocks))
                {
                    assert_eq!(block.tiles, []);
                    if content.size.is_none() {
                        continue;
                    }
                    assert!((block.frame.height() - ROW_H).abs() < 0.01);
                    let most = content.looks.min(ROW_PREVIEWS);
                    assert!(block.previews.len() <= most);
                    // 預設視窗至少兩張，加寬後三張都放得下
                    let least = match width {
                        w if w < 540.0 => 1,
                        w if w < 720.0 => 2,
                        _ => ROW_PREVIEWS,
                    };
                    assert!(block.previews.len() >= most.min(least), "{size:?} {width}");
                    let mut right = ROW_PAD + ROW_TEXT_MIN_W - 0.01;
                    for r in &block.previews {
                        assert!(r.left >= right && r.right <= width - ROW_PAD - ROW_TAIL_W);
                        assert!(r.top > block.row.top && r.bottom < block.row.bottom);
                        right = r.right;
                    }
                }
            }
        }
    }

    #[test]
    fn a_row_holds_several_styles_from_the_default_window_up() {
        let columns = |window: f32, size: WidgetSize| {
            let block = ShelfBlock {
                size: Some(size),
                looks: 12,
                open: 1.0,
                detail: 0.0,
            };
            let layout = layout_shelf(&[vec![block]], window - 272.0, false);
            let tiles = &layout.groups[0].blocks[0].tiles;
            tiles
                .iter()
                .filter(|t| (t.frame.top - tiles[0].frame.top).abs() < 0.01)
                .count()
        };
        let medium = [740.0, 820.0, 1000.0, 1200.0, 1600.0];
        assert_eq!(
            medium.map(|w| columns(w, WidgetSize::Medium4x2)),
            [1, 2, 2, 3, 4]
        );
        assert_eq!(columns(1000.0, WidgetSize::XLarge6x4), 2);
    }

    #[test]
    fn unfolding_a_row_never_moves_what_is_above_it() {
        let mut groups = shelf_blocks(WidgetSize::Medium4x2, 0.0);
        let before = layout_shelf(&groups, 928.0, false);
        for open in [0.2, 0.7, 1.0] {
            groups[3][1].open = open;
            let after = layout_shelf(&groups, 928.0, false);
            assert_eq!(before.groups[..3], after.groups[..3]);
            assert_eq!(before.groups[3].blocks[0], after.groups[3].blocks[0]);
            assert_eq!(
                before.groups[3].blocks[1].row,
                after.groups[3].blocks[1].row
            );
            assert!(after.groups[3].blocks[2].row.top > before.groups[3].blocks[2].row.top);
        }
    }

    #[test]
    fn a_new_size_keeps_the_same_item_in_view() {
        let old = [("a", 0.0), ("a1", ROW_H), ("a2", 252.0), ("b", 452.0)];
        let new = [("a", 0.0), ("a2", ROW_H), ("b", 400.0)];
        // 最上面的那一張在新的版面中仍在同一個位置
        assert_eq!(keep_in_view(&old, &new, 240.0), Some(ROW_H - 12.0));
        // 它在新的尺寸沒有列出：用下一個
        assert_eq!(keep_in_view(&old, &new, 40.0), Some(0.0));
        assert_eq!(keep_in_view(&old, &new, 900.0), None);
    }

    fn key(id: &str, size: WidgetSize, config: u64) -> ThumbKey {
        ThumbKey {
            widget_id: id.to_string(),
            instance: id.to_string(),
            size,
            shown: WidgetLook::default(),
            look: 1,
            config,
            content: "v1".to_string(),
            density_milli: 675,
        }
    }

    fn ready() -> ThumbState {
        ThumbState::Ready(ThumbImage {
            image: None,
            width_px: 10,
            height_px: 10,
            pixels: Some(vec![0; 400]),
            outset_dip: 7.2,
            revision: 0,
            sample: false,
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
            shown: WidgetLook::of_mode(Some(mode)),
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
    fn far_thumbnails_make_room_when_the_limit_is_reached() {
        let mut cache = ThumbCache::default();
        let keys: Vec<ThumbKey> = (0..10)
            .map(|i| key(&format!("w{i}"), WidgetSize::Small2x2, 1))
            .collect();
        for key in &keys {
            cache.insert(key.clone(), ready());
        }
        assert_eq!(cache.image_bytes(), 4000);
        assert!(cache.trim(4000, |_| false).is_empty(), "沒有超過");
        // 正在用的一張也不丟；其餘丟到剩一半的額度
        let gone = cache.trim(3000, |k| keys[..3].contains(k));
        assert_eq!((gone.len(), cache.image_bytes()), (7, 1200));
        assert!(keys[..3].iter().all(|k| cache.contains(k)));
        assert_eq!(cache.trim(100, |k| keys[..3].contains(k)), []);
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
