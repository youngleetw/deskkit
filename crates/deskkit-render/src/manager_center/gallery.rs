//! 展示架（小工具庫）與側邊欄的純邏輯（不呼叫任何 Win32 API）：搜尋、側邊欄列、展示架狀態、
//! 版面計算，以及縮圖快取的鍵與失效規則。
//!
//! - **內容**：展示架的單位是「內容」——套件的一個模式，或沒有模式的整個套件。每種內容一張等大的
//!   卡片，使用者不需要知道它屬於哪個套件。
//! - **搜尋**：比對內容的名稱與別名、套件名稱、類別與說明，不分大小寫；查詢以空白分成多個詞，
//!   每個詞都要比對得到，只列出符合的內容。
//! - **側邊欄**：雙視圖——「桌面中」列已啟用的實例（依家族順序 → 款式順序 → 顯示名排序），
//!   「小工具庫」列類別（見 [`super::ia`]）；排序規則由呼叫端傳入（見 `collate`）。
//! - **展示架版面**：整頁共用一個尺寸，卡片等寬等高、間距相同，剛好填滿一列；打開一種內容後，
//!   改成它的每種尺寸並排，比例接近桌面上的實際大小。
//! - **縮圖快取**：鍵包含套件 ID、尺寸、外觀（主題與高對比系統色）、設定內容、套件內容標記與縮放比；
//!   任一項改變就是新鍵。同一個小工具同一尺寸只保留最新的一張，新縮圖完成前先顯示舊的（不閃爍佔位框）。

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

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
/// 卡片之間與卡片列之間的距離。
pub const TILE_GAP: f32 = 16.0;
/// 卡片的內距。
pub const TILE_PAD: f32 = 12.0;
/// 卡片畫面與下方名稱列的距離。
const CAPTION_GAP: f32 = 10.0;
/// 名稱列（圖示與名稱）高度。
const TITLE_H: f32 = 20.0;
/// 「加入」列高度。
const ACTION_H: f32 = 24.0;
/// 名稱列與「加入」上下排列時的距離。
const STACK_GAP: f32 = 6.0;
/// 名稱與「加入」同一列時，留給「加入」與「桌面 N 個」的寬度。
const ACTION_W: f32 = 142.0;
/// 卡片內寬的下限：「+ 加入」與「桌面 10 個」並排放得下。
const ACTION_MIN_W: f32 = 130.0;
/// 卡片內寬達到這個值時，名稱與「加入」排成同一列。
const ONE_ROW_MIN_W: f32 = 240.0;
/// 類別標題的高度。
pub const HEADING_H: f32 = 18.0;
/// 類別標題與下方卡片的距離。
const HEADING_GAP: f32 = 8.0;
/// 上一類的卡片與下一個類別標題的距離。
const GROUP_GAP: f32 = 20.0;
/// 載入失敗的套件：整列卡片（名稱、原因與按鈕）的高度。
pub const NOTICE_H: f32 = 108.0;
/// 打開一種內容時，尺寸卡片合計的最大寬度：再寬只會在卡片兩側留白。
const SIZES_MAX_W: f32 = 1000.0;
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
/// 不分大小寫，每個詞都要比對得到；沒有搜尋詞時全部列出。先找名稱或別名符合的內容；都沒有時，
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
        for variant in modes_of_package(package.id) {
            names.extend(mode_fields(package.id, variant.id, variant.name));
        }
    }
    let hits: Vec<Option<String>> = package
        .modes
        .iter()
        .filter(|(value, label)| {
            let fields = mode_fields(package.id, value, label);
            terms.iter().any(|t| any(&fields, t))
                && terms.iter().all(|t| any(&fields, t) || any(&names, t))
        })
        .map(|(value, _)| Some(value.clone()))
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
    /// - [`SidebarView::OnDesktop`]：只列已啟用的實例，依 `categories` 的順序排列（不在其中的排最後），
    ///   每一列等距、沒有標題。同一類別依「家族順序 → 小工具名稱 → 模式 → 第幾個」排序，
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
                for i in order {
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
// 展示架：狀態與內容
// ---------------------------------------------------------------------------------------------

/// 展示架上的一張卡片：加入桌面時就是這個模式與尺寸。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfCard {
    /// 模式（沒有模式的套件為 `None`）
    pub mode: Option<String>,
    /// 尺寸
    pub size: WidgetSize,
}

/// 尺寸選擇由左到右的順序。
pub const SHELF_SIZES: [WidgetSize; 7] = WidgetSize::ALL;

/// 支援的尺寸中形狀最接近 `wanted` 的一個（見 [`WidgetSize::nearest_in`]）。
#[must_use]
pub fn nearest_size(sizes: &[WidgetSize], wanted: WidgetSize) -> Option<WidgetSize> {
    wanted.nearest_in(sizes)
}

/// 打開中的內容：看它的每種尺寸。
#[derive(Debug, Clone, PartialEq)]
pub struct OpenedContent {
    /// 套件 ID
    pub package: String,
    /// 模式（沒有模式的套件為 `None`）
    pub mode: Option<String>,
    /// 打開前清單捲動的距離：返回時回到原處
    pub scroll: f32,
}

/// 展示架的狀態：選中的類別、整頁共用的尺寸與打開中的內容（重新整理後保留）。
#[derive(Debug, Clone, PartialEq)]
pub struct ShelfState {
    /// 選中的類別（[`super::ia::SHELF_CATEGORY_ALL`] 為全部）
    pub category: String,
    /// 整頁共用的尺寸；不支援的內容用最接近的（[`nearest_size`]）
    pub size: WidgetSize,
    /// 打開中的內容
    pub opened: Option<OpenedContent>,
}

impl Default for ShelfState {
    /// 預設中型 4×2：看得出每種內容的樣子與圖表，一般視窗寬度仍能並排兩張以上。
    fn default() -> Self {
        Self {
            category: super::ia::SHELF_CATEGORY_ALL.to_string(),
            size: WidgetSize::Medium4x2,
            opened: None,
        }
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

/// 「桌面 N 個」：目前真的顯示在桌面上（已啟用、沒有被安全模式暫停）的同一種內容，每一個的尺寸。
/// `instances` 為每個實例的 `(套件 ID, 是否顯示在桌面, 模式, 尺寸)`。
#[must_use]
pub fn desktop_sizes<'a>(
    instances: impl IntoIterator<Item = (&'a str, bool, Option<String>, WidgetSize)>,
    package: &str,
    mode: Option<&str>,
) -> Vec<WidgetSize> {
    instances
        .into_iter()
        .filter(|(id, shown, m, _)| *shown && *id == package && m.as_deref() == mode)
        .map(|(.., size)| size)
        .collect()
}

// ---------------------------------------------------------------------------------------------
// 展示架版面
// ---------------------------------------------------------------------------------------------

/// 展示架上的一張卡片（座標相對於清單左上角）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShelfTile {
    /// 整張卡片
    pub frame: FocusRect,
    /// 小工具的畫面（不含陰影）
    pub picture: FocusRect,
    /// 畫面相對於桌面實際大小的比例
    pub scale: f32,
    /// 圖示與名稱
    pub title: FocusRect,
    /// 「加入」與「桌面 N 個」；與名稱同一列時靠右
    pub action: FocusRect,
}

/// 清單中的一格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfSlot {
    /// 一種內容，以這個尺寸顯示
    Card(WidgetSize),
    /// 載入失敗的套件：佔整列，說明原因
    Notice,
}

/// 展示架清單的版面。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShelfLayout {
    /// 每一類標題的上緣（只有一類時沒有標題）
    pub headings: Vec<f32>,
    /// 依類別與顯示順序的卡片
    pub groups: Vec<Vec<ShelfTile>>,
    /// 清單總高度
    pub height: f32,
}

/// 由小到大的尺寸順序（與選單、尺寸選擇相同）。
#[must_use]
pub fn by_area(sizes: &[WidgetSize]) -> Vec<WidgetSize> {
    WidgetSize::ALL
        .into_iter()
        .filter(|size| sizes.contains(size))
        .collect()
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

/// 一張卡片：`slot` 為畫面區的大小，`size` 的畫面在其中置中（放不下時等比縮小）。
fn place_tile(
    (left, top): (f32, f32),
    width: f32,
    slot: (f32, f32),
    size: WidgetSize,
    scale: f32,
) -> ShelfTile {
    let inner = width - 2.0 * TILE_PAD;
    let (w, h) = size.dip_dimensions();
    let scale = scale.min(slot.0 / w).min(slot.1 / h);
    let (w, h) = (w * scale, h * scale);
    let x = left + (width - w) * 0.5;
    let y = top + TILE_PAD + (slot.1 - h) * 0.5;
    let caption = top + TILE_PAD + slot.1 + CAPTION_GAP;
    let (x0, x1) = (left + TILE_PAD, left + width - TILE_PAD);
    let (title, action) = if inner >= ONE_ROW_MIN_W {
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
    ShelfTile {
        frame: FocusRect::new(left, top, left + width, action.bottom + TILE_PAD),
        picture: FocusRect::new(x, y, x + w, y + h),
        scale,
        title,
        action,
    }
}

/// 展示架清單的版面：整頁共用 `size`，每張卡片等寬等高，一列剛好填滿 `width`。
#[must_use]
pub fn layout_shelf(groups: &[Vec<ShelfSlot>], size: WidgetSize, width: f32) -> ShelfLayout {
    let (mut full_w, mut full_h) = size.dip_dimensions();
    // 直條、橫條比其他尺寸小很多：有內容改用別的尺寸時，畫面區照最大的一張留，才不會縮到看不清楚
    if size.is_slim() {
        for card in groups.iter().flatten() {
            if let ShelfSlot::Card(card) = card {
                let (w, h) = card.dip_dimensions();
                (full_w, full_h) = (full_w.max(w), full_h.max(h));
            }
        }
    }
    let min_w = (full_w * min_scale(size)).max(ACTION_MIN_W) + 2.0 * TILE_PAD;
    let columns = ((width + TILE_GAP) / (min_w + TILE_GAP)).floor().max(1.0);
    let tile_w = (width + TILE_GAP) / columns - TILE_GAP;
    let scale = ((tile_w - 2.0 * TILE_PAD) / full_w).min(DETAIL_PREVIEW_SCALE);
    let slot = (full_w * scale, full_h * scale);
    let mut layout = ShelfLayout::default();
    let mut y = 0.0_f32;
    for (g, slots) in groups.iter().enumerate() {
        if g > 0 {
            y += GROUP_GAP;
        }
        if groups.len() > 1 {
            layout.headings.push(y);
            y += HEADING_H + HEADING_GAP;
        }
        let mut tiles: Vec<ShelfTile> = Vec::with_capacity(slots.len());
        let (mut x, mut bottom) = (0.0_f32, y);
        for card in slots {
            let full_row = *card == ShelfSlot::Notice;
            if x > 0.0 && (full_row || x + tile_w > width + 0.5) {
                (x, y) = (0.0, bottom + TILE_GAP);
            }
            let tile = match card {
                ShelfSlot::Card(card) => place_tile((x, y), tile_w, slot, *card, scale),
                ShelfSlot::Notice => {
                    let frame = FocusRect::new(0.0, y, width, y + NOTICE_H);
                    ShelfTile {
                        frame,
                        picture: frame,
                        scale,
                        title: frame,
                        action: frame,
                    }
                }
            };
            bottom = tile.frame.bottom;
            // 整列的說明後面一定換行
            x = if full_row { width } else { x + tile_w } + TILE_GAP;
            tiles.push(tile);
        }
        y = bottom;
        layout.groups.push(tiles);
    }
    layout.height = y;
    layout
}

/// 換尺寸後的捲動位置：`old` 捲到 `top`（清單座標）時最上面完整的那張卡片，在 `new` 中仍在同樣的地方。
#[must_use]
pub fn keep_in_view(old: &ShelfLayout, new: &ShelfLayout, top: f32) -> f32 {
    old.groups
        .iter()
        .flatten()
        .zip(new.groups.iter().flatten())
        .find(|(tile, _)| tile.frame.top >= top - 0.5)
        .map_or(new.height, |(from, to)| {
            to.frame.top - (from.frame.top - top).min(HEADING_H + HEADING_GAP)
        })
}

/// 打開一種內容：`sizes`（由小到大）並排，比例相同，大小的差別一眼看得出來。
///
/// 只有 2×2、4×2、4×4、6×4 時，寬度夠就排成兩欄（小型與大型、中型與寬型上下對齊）；不夠時同高的
/// 並排，其餘各佔一列。有直條、橫條或高型時矮的一組、高的一組，各自由小到大排滿一列再換列。
#[must_use]
pub fn layout_sizes(sizes: &[WidgetSize], width: f32) -> (Vec<ShelfTile>, f32) {
    let width = width.min(SIZES_MAX_W);
    if sizes
        .iter()
        .any(|size| size.is_slim() || *size == WidgetSize::Tall2x4)
    {
        return flow_sizes(sizes, width);
    }
    let full = |size: &WidgetSize| size.dip_dimensions();
    let pads = |count: usize| {
        #[allow(clippy::cast_precision_loss)]
        let count = count as f32;
        count * 2.0 * TILE_PAD + (count - 1.0) * TILE_GAP
    };
    // 兩欄：每欄以最寬的尺寸為準
    let columns = [0, 1].map(|c| {
        sizes
            .iter()
            .skip(c)
            .step_by(2)
            .map(|s| full(s).0)
            .fold(0.0_f32, f32::max)
    });
    let grid_scale = (width - pads(2)) / (columns[0] + columns[1]).max(1.0);
    let grid = sizes.len() > 1 && grid_scale >= min_scale(WidgetSize::XLarge6x4);
    // 同高、而且並排後仍看得清楚
    let beside = |a: WidgetSize, b: WidgetSize| {
        let ((aw, ah), (bw, bh)) = (full(&a), full(&b));
        (ah - bh).abs() < 0.01 && (width - pads(2)) / (aw + bw) >= min_scale(a)
    };
    let mut rows: Vec<Vec<WidgetSize>> = Vec::new();
    if grid {
        rows.extend(sizes.chunks(2).map(<[WidgetSize]>::to_vec));
    } else {
        for size in sizes {
            match rows.last_mut() {
                Some(row) if row.len() < 2 && beside(row[0], *size) => row.push(*size),
                _ => rows.push(vec![*size]),
            }
        }
    }
    let scale = if grid {
        grid_scale
    } else {
        rows.iter()
            .map(|row| (width - pads(row.len())) / row.iter().map(|s| full(s).0).sum::<f32>())
            .fold(DETAIL_PREVIEW_SCALE, f32::min)
    }
    .min(DETAIL_PREVIEW_SCALE);
    let mut tiles = Vec::with_capacity(sizes.len());
    let mut y = 0.0_f32;
    for row in &rows {
        let slots: Vec<f32> = if grid {
            columns.to_vec()
        } else {
            row.iter().map(|s| full(s).0).collect()
        };
        #[allow(clippy::cast_precision_loss)]
        let extra = if sizes.len() == 1 {
            0.0
        } else {
            (width - pads(slots.len()) - slots.iter().sum::<f32>() * scale) / slots.len() as f32
        };
        let height = row.iter().map(|s| full(s).1).fold(0.0_f32, f32::max) * scale;
        let (mut x, mut bottom) = (0.0_f32, y);
        for (size, slot_w) in row.iter().zip(&slots) {
            let inner = slot_w * scale + extra;
            let tile_w = inner + 2.0 * TILE_PAD;
            let tile = place_tile((x, y), tile_w, (inner, height), *size, scale);
            bottom = bottom.max(tile.frame.bottom);
            x += tile_w + TILE_GAP;
            tiles.push(tile);
        }
        // 說明排成一列或兩列都對齊到同一條下緣
        let first = tiles.len() - row.len();
        for tile in &mut tiles[first..] {
            tile.frame.bottom = bottom;
        }
        y = bottom + TILE_GAP;
    }
    (tiles, (y - TILE_GAP).max(0.0))
}

/// [`layout_sizes`] 的換列排法：同一個比例，一列放得下就並排，剩下的寬度平均分給同列的卡片。
fn flow_sizes(sizes: &[WidgetSize], width: f32) -> (Vec<ShelfTile>, f32) {
    let widest = sizes
        .iter()
        .map(|s| s.dip_dimensions().0)
        .fold(1.0_f32, f32::max);
    let scale = ((width - 2.0 * TILE_PAD) / widest).min(DETAIL_PREVIEW_SCALE);
    let tile_w =
        |size: WidgetSize| (size.dip_dimensions().0 * scale).max(ACTION_MIN_W) + 2.0 * TILE_PAD;
    let tall = |size: WidgetSize| size.grid_span().1 > 2;
    let mut rows: Vec<(Vec<WidgetSize>, f32)> = Vec::new();
    for &size in sizes {
        let w = tile_w(size);
        match rows.last_mut() {
            Some((row, used))
                if tall(row[0]) == tall(size) && *used + TILE_GAP + w <= width + 0.5 =>
            {
                row.push(size);
                *used += TILE_GAP + w;
            }
            _ => rows.push((vec![size], w)),
        }
    }
    let mut tiles = Vec::with_capacity(sizes.len());
    let mut y = 0.0_f32;
    for (row, used) in &rows {
        #[allow(clippy::cast_precision_loss)]
        let extra = (width - used).max(0.0) / row.len() as f32;
        let height = row
            .iter()
            .map(|s| s.dip_dimensions().1 * scale)
            .fold(0.0_f32, f32::max);
        let first = tiles.len();
        let (mut x, mut bottom) = (0.0_f32, y);
        for &size in row {
            let w = tile_w(size) + extra;
            let tile = place_tile((x, y), w, (w - 2.0 * TILE_PAD, height), size, scale);
            bottom = bottom.max(tile.frame.bottom);
            x += w + TILE_GAP;
            tiles.push(tile);
        }
        for tile in &mut tiles[first..] {
            tile.frame.bottom = bottom;
        }
        y = bottom + TILE_GAP;
    }
    (tiles, (y - TILE_GAP).max(0.0))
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
                let id = m.widget.id.trim_start_matches("com.deskkit.").to_string();
                matching_contents(
                    &query_terms(query),
                    &ShelfPackage {
                        id: &m.widget.id,
                        name: &m.widget.name,
                        description: &m.widget.description,
                        category: "",
                        modes: &modes,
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
            ("便條紙", vec![("sticky", None)]),
            ("控制中心", vec![("controls", None)]),
            ("記憶體", vec![("system-monitor", Some("memory"))]),
            ("處理器", vec![("system-monitor", Some("cpu"))]),
            ("GPU", vec![("system-monitor", Some("gpu"))]),
            ("農曆", vec![("time", Some("clock"))]),
            ("行事曆", vec![("time", Some("calendar"))]),
            // 改名前的名稱也找得到
            ("處理序排行", vec![("system-monitor", Some("processes"))]),
            ("顯示卡監測", vec![("system-monitor", Some("gpu"))]),
            ("單一裝置電量", vec![("power", Some("single-device"))]),
            ("天氣", vec![("weather", None)]),
            ("快速啟動器", vec![("launcher", None)]),
            // 套件名稱加內容名稱
            ("系統監測 記憶體", vec![("system-monitor", Some("memory"))]),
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
    fn desktop_sizes_list_the_shown_instances_of_one_content() {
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
        let sizes = |mode: &str| desktop_sizes(instances(), id, Some(mode));
        assert_eq!(sizes("memory"), [small, small, medium]);
        assert_eq!(sizes("overview"), [small]);
        assert_eq!(sizes("cpu"), Vec::new());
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

    /// 支援的視窗寬度（740、820、1000、1120、1200、1280、1600）對應的清單寬度。
    const LIST_WIDTHS: [f32; 7] = [468.0, 548.0, 728.0, 848.0, 928.0, 1008.0, 1328.0];

    /// 十個官方套件各一類（以 `size` 或最接近的尺寸），再加內容很多的第三方套件與載入失敗的套件。
    fn shelf_slots(size: WidgetSize) -> Vec<Vec<ShelfSlot>> {
        let mut groups: Vec<Vec<ShelfSlot>> = officials()
            .iter()
            .map(|manifest| {
                let nearest = nearest_size(&manifest.widget.sizes, size).expect("size");
                vec![ShelfSlot::Card(nearest); shelf_modes(manifest).len().max(1)]
            })
            .collect();
        let mut others = vec![ShelfSlot::Card(size); 14];
        others.insert(3, ShelfSlot::Notice);
        others.push(ShelfSlot::Notice);
        others.push(ShelfSlot::Card(WidgetSize::XLarge6x4));
        groups.push(others);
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
        // 圖示與五個字的名稱、「+ 加入」與「桌面 N 個」放得下
        assert!(tile.title.width() >= 90.0, "{at}：{:?}", tile.title);
        assert!(
            tile.action.width() >= ACTION_MIN_W - 0.01,
            "{at}：{:?}",
            tile.action
        );
    }

    fn check_apart(frames: &[FocusRect], width: f32, at: &str) {
        for (i, a) in frames.iter().enumerate() {
            assert!(a.left >= -0.01 && a.right <= width + 0.01, "{at}：{a:?}");
            for b in frames.iter().skip(i + 1) {
                let gap = TILE_GAP - 0.01;
                assert!(
                    b.left >= a.right + gap
                        || a.left >= b.right + gap
                        || b.top >= a.bottom + gap
                        || a.top >= b.bottom + gap,
                    "{at}：{a:?} 與 {b:?} 太近"
                );
            }
        }
    }

    #[test]
    fn shelf_cards_are_equal_and_never_overlap_at_every_window_size() {
        for size in SHELF_SIZES {
            let groups = shelf_slots(size);
            for width in LIST_WIDTHS {
                let at = format!("{size:?} 寬 {width}");
                let layout = layout_shelf(&groups, size, width);
                assert_eq!(layout.headings.len(), groups.len(), "{at}");
                let first = layout.groups[0][0].frame;
                let mut end = 0.0_f32;
                for ((slots, tiles), heading) in
                    groups.iter().zip(&layout.groups).zip(&layout.headings)
                {
                    assert!(*heading >= end, "{at}：標題與上一類重疊");
                    assert_eq!(slots.len(), tiles.len());
                    let frames: Vec<FocusRect> = tiles.iter().map(|t| t.frame).collect();
                    check_apart(&frames, width, &at);
                    assert!((frames[0].top - heading - HEADING_H - HEADING_GAP).abs() < 0.01);
                    let mut right = 0.0_f32;
                    for (slot, tile) in slots.iter().zip(tiles) {
                        end = end.max(tile.frame.bottom);
                        right = right.max(tile.frame.right);
                        let ShelfSlot::Card(card) = slot else {
                            assert!((tile.frame.width() - width).abs() < 0.01, "{at}");
                            continue;
                        };
                        check_tile(tile, *card, &at);
                        assert!((tile.frame.width() - first.width()).abs() < 0.01, "{at}");
                        assert!((tile.frame.height() - first.height()).abs() < 0.01, "{at}");
                    }
                    assert!(slots.len() < 6 || (right - width).abs() < 0.01, "{at}");
                }
                assert!((layout.height - end).abs() < 0.01, "{at}");
                // 只有一類時不需要標題
                let single = layout_shelf(&groups[..1], size, width);
                assert_eq!(single.headings.len(), 0);
                assert!(single.groups[0][0].frame.top.abs() < 0.01);
            }
        }
    }

    #[test]
    fn a_row_holds_two_cards_from_the_default_window_up() {
        let columns = |window: f32, size: WidgetSize| {
            let layout = layout_shelf(&[vec![ShelfSlot::Card(size); 12]], size, window - 272.0);
            let tiles = &layout.groups[0];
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
        assert_eq!(columns(740.0, WidgetSize::Small2x2), 2);
        assert_eq!(columns(1000.0, WidgetSize::XLarge6x4), 2);
    }

    #[test]
    fn changing_the_size_keeps_the_same_cards_in_view() {
        let groups = shelf_slots(WidgetSize::Medium4x2);
        let layouts = SHELF_SIZES.map(|size| layout_shelf(&groups, size, 928.0));
        for old in &layouts {
            for new in &layouts {
                for (g, i) in [(0, 3), (3, 0), (13, 5)] {
                    let top = old.groups[g][i].frame.top;
                    let next = keep_in_view(old, new, top);
                    // 同一列的第一張
                    let first = old
                        .groups
                        .iter()
                        .flatten()
                        .position(|t| t.frame.top >= top - 0.5)
                        .expect("tile");
                    let tile = new.groups.iter().flatten().nth(first).expect("tile");
                    assert!((tile.frame.top - next).abs() < 0.01);
                }
                assert!(keep_in_view(old, new, old.height + 1.0) >= new.height - 0.01);
            }
        }
    }

    #[test]
    fn opened_sizes_share_one_scale_and_never_overlap() {
        use WidgetSize::{Large4x4, Medium4x2, Small2x2, XLarge6x4};
        let sets: [&[WidgetSize]; 6] = [
            &SHELF_SIZES,
            &[Small2x2, Medium4x2, Large4x4],
            &[Small2x2, Large4x4],
            &[Medium4x2, XLarge6x4],
            &[Small2x2],
            &[XLarge6x4],
        ];
        for sizes in sets {
            for width in LIST_WIDTHS {
                let at = format!("{sizes:?} 寬 {width}");
                let (tiles, height) = layout_sizes(sizes, width);
                assert_eq!(tiles.len(), sizes.len());
                let frames: Vec<FocusRect> = tiles.iter().map(|t| t.frame).collect();
                check_apart(&frames, width, &at);
                for (tile, size) in tiles.iter().zip(sizes) {
                    check_tile(tile, *size, &at);
                    assert!((tile.scale - tiles[0].scale).abs() < 0.001, "{at}");
                }
                assert!(tiles[0].scale > 0.63, "{at}：{}", tiles[0].scale);
                let end = frames.iter().map(|f| f.bottom).fold(0.0_f32, f32::max);
                assert!((height - end).abs() < 0.01, "{at}");
            }
        }
        // 矮的與高的不排在同一列，同一列等高
        let (tiles, _) = layout_sizes(&SHELF_SIZES, 928.0);
        let row_of = |i: usize| tiles[i].frame.top;
        assert!((row_of(0) - row_of(2)).abs() < 0.01 && row_of(4) > row_of(3));
        assert!((row_of(4) - row_of(5)).abs() < 0.01);
        assert!((tiles[4].frame.bottom - tiles[5].frame.bottom).abs() < 0.01);
        // 原本的四種尺寸排成兩欄，左右對齊
        let (tiles, _) = layout_sizes(&[Small2x2, Medium4x2, Large4x4, XLarge6x4], 928.0);
        assert!((tiles[0].frame.left - tiles[2].frame.left).abs() < 0.01);
        assert!((tiles[1].frame.right - tiles[3].frame.right).abs() < 0.01);
        assert_eq!(layout_sizes(&[], 928.0).0.len(), 0);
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
