//! 小工具庫與側邊欄的純邏輯（不呼叫任何 Win32 API）：搜尋篩選、側邊欄視圖排序、
//! 小工具庫版面計算，以及縮圖快取的鍵與失效規則。
//!
//! - **搜尋**：比對名稱、說明與套件 ID，不分大小寫；查詢以空白分成多個詞，每個詞都要比對得到
//!   （全形、半形與繁體中文照字面比對）。
//! - **側邊欄**：雙視圖——「桌面中」列已啟用的實例（依家族順序 → 款式順序 → 顯示名排序），
//!   「小工具庫」列官方家族（有第三方實例時附加「未分類」）；排序規則由呼叫端傳入（見 `collate`）。
//! - **小工具庫版面**：每個套件一個區塊；區塊內依支援尺寸由小到大排列實際比例的縮圖，放不下時換行，
//!   同一列的縮圖底部對齊，尺寸名稱因此在同一條基線上。
//! - **縮圖快取**：鍵包含套件 ID、尺寸、外觀（主題與高對比系統色）、設定內容、套件內容標記與縮放比；
//!   任一項改變就是新鍵。同一個小工具同一尺寸只保留最新的一張，新縮圖完成前先顯示舊的（不閃爍佔位框）。

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use deskkit_common::{
    CARD_CORNER_RADIUS_DIP, ThemeMode, WidgetManifest, WidgetSize, WidgetToneConfig,
    family::registry::{
        FAMILIES, FAMILY_OTHER, MODE_CONFIG_KEY, VARIANTS, family_of_package,
        search as registry_search, variant_of_package,
    },
};

use crate::focus::FocusRect;

/// 縮圖相對於桌面實際大小的比例（所有尺寸共用，縮圖之間的大小關係與桌面上相同）。
/// 0.62 使 2×2 達 ~99 DIP（100% 縮放下文字清楚可讀），並讓同高的 2×2 與 4×2 恰好並列第一列、4×4 獨立換列左對齊。
pub const THUMB_SCALE: f32 = 0.62;
/// 設定頁頂端預覽的顯示比例上限：接近實際尺寸，小字讀得清楚（縮圖也以此密度產生，放大不糊）。
pub const DETAIL_PREVIEW_SCALE: f32 = 0.9;
/// 縮圖渲染時保留給陰影的外擴邊（卡片 DIP；縮小前）。
pub const THUMB_OUTSET_DIP: f32 = 16.0;
/// 區塊（卡片）的內距。
pub const BLOCK_PAD: f32 = 14.0;
/// 區塊標題列（圖示、名稱、一句說明與按鈕）的高度。
pub const BLOCK_HEADER_H: f32 = 54.0;
/// 縮圖之間的水平間距。
pub const THUMB_GAP_X: f32 = 18.0;
/// 縮圖列之間的垂直間距。
pub const THUMB_GAP_Y: f32 = 14.0;
/// 縮圖下方尺寸名稱的高度（縮圖與名稱間另留 [`THUMB_LABEL_GAP`]）。
pub const THUMB_LABEL_H: f32 = 18.0;
/// 縮圖與尺寸名稱之間的距離。
pub const THUMB_LABEL_GAP: f32 = 8.0;
/// 每個縮圖格的最小寬度（尺寸名稱「已在桌面」等文字放得下）。
pub const THUMB_CELL_MIN_W: f32 = 88.0;
/// 載入失敗或不相容的區塊：原因說明與按鈕列的高度（取代縮圖列）。
pub const FAILED_BODY_H: f32 = 76.0;
/// 區塊之間的距離。
pub const BLOCK_GAP: f32 = 12.0;

/// 尺寸的完整名稱（小工具庫縮圖、螢幕閱讀器朗讀）。
#[must_use]
pub const fn size_name(size: WidgetSize) -> &'static str {
    match size {
        WidgetSize::Small2x2 => "小型 2×2",
        WidgetSize::Medium4x2 => "中型 4×2",
        WidgetSize::Large4x4 => "大型 4×4",
        WidgetSize::XLarge6x4 => "寬型 6×4",
    }
}

/// 縮圖在小工具庫裡的顯示大小（DIP，不含陰影）。
#[must_use]
pub fn thumb_dims(size: WidgetSize) -> (f32, f32) {
    let (w, h) = size.dip_dimensions();
    (w * THUMB_SCALE, h * THUMB_SCALE)
}

/// 懸停／鍵盤聚焦放大預覽彈層的幾何配置（對應 B2）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoverPreviewLayout {
    /// 彈層外框（DIP，保證完全落在 `viewport` 內）
    pub popover: FocusRect,
    /// 內部放大卡片區域（DIP，不含陰影外擴）
    pub card: FocusRect,
    /// 下方標題與提示列區域（DIP）
    pub footer: FocusRect,
    /// 彈層外框圓角（DIP）：與內嵌卡片同心。HOST 以 `CARD_CORNER_RADIUS_DIP` 繪製實機卡片、
    /// 依顯示比例縮小後的可見內半徑為 `CARD_CORNER_RADIUS_DIP × scale`；外徑半徑必須大於它
    /// ＋內距（`concentric_radius` 語彙：`concentric_radius(外徑, PAD) = 內嵌半徑`），
    /// 否則出現圓角倒置（內嵌卡片比外框允許的更圓）。
    pub popover_radius: f32,
}

/// 計算小工具庫懸停／聚焦放大預覽彈層的位置與大小：
/// 目標以 `0.90x` 原始卡片比例顯示（約比 `0.62x` 縮圖放大 1.45 倍），優先放於縮圖右側，
/// 空間不足時依序翻轉至左側、上方、下方，並嚴格夾在 `viewport` 內不裁切、不遮擋目標縮圖。
#[must_use]
pub fn compute_hover_preview_layout(
    anchor: FocusRect,
    size: WidgetSize,
    viewport: FocusRect,
) -> HoverPreviewLayout {
    const PAD: f32 = 16.0;
    const FOOTER_H: f32 = 34.0;
    const FOOTER_GAP: f32 = 16.0;
    const GAP: f32 = 14.0;
    const MARGIN: f32 = 12.0;

    let (nat_w, nat_h) = size.dip_dimensions();
    let max_card_w = (viewport.width() - 2.0 * (MARGIN + PAD)).max(120.0);
    let max_card_h = (viewport.height() - 2.0 * (MARGIN + PAD) - FOOTER_GAP - FOOTER_H).max(100.0);
    let scale = 0.90_f32.min(max_card_w / nat_w).min(max_card_h / nat_h);
    let card_w = (nat_w * scale).max(100.0);
    let card_h = (nat_h * scale).max(100.0);
    let pop_w = (card_w + 2.0 * PAD).max(196.0);
    let pop_h = card_h + 2.0 * PAD + FOOTER_GAP + FOOTER_H;

    let min_x = viewport.left + MARGIN;
    let max_x = (viewport.right - MARGIN - pop_w).max(min_x);
    let min_y = viewport.top + MARGIN;
    let max_y = (viewport.bottom - MARGIN - pop_h).max(min_y);

    let center_y = (f32::midpoint(anchor.top, anchor.bottom) - pop_h * 0.5).clamp(min_y, max_y);
    let center_x = (f32::midpoint(anchor.left, anchor.right) - pop_w * 0.5).clamp(min_x, max_x);

    let (pop_x, pop_y) = if anchor.right + GAP + pop_w <= viewport.right - MARGIN {
        // 優先：縮圖右側
        (anchor.right + GAP, center_y)
    } else if anchor.left - GAP - pop_w >= viewport.left + MARGIN {
        // 次選：縮圖左側
        (anchor.left - GAP - pop_w, center_y)
    } else if anchor.top - GAP - pop_h >= viewport.top + MARGIN {
        // 三選：縮圖上方
        (center_x, anchor.top - GAP - pop_h)
    } else if anchor.bottom + GAP + pop_h <= viewport.bottom - MARGIN {
        // 四選：縮圖下方
        (center_x, anchor.bottom + GAP)
    } else {
        // 極窄視窗保底：貼近較寬一側並嚴格留在可視範圍內
        let right_space = viewport.right - anchor.right;
        let left_space = anchor.left - viewport.left;
        let x = if right_space >= left_space {
            max_x
        } else {
            min_x
        };
        (x, center_y)
    };

    let popover = FocusRect::new(pop_x, pop_y, pop_x + pop_w, pop_y + pop_h);
    let card_left = pop_x + (pop_w - card_w) * 0.5;
    let card_top = pop_y + PAD;
    let card = FocusRect::new(card_left, card_top, card_left + card_w, card_top + card_h);
    let footer_top = card.bottom + FOOTER_GAP;
    let footer = FocusRect::new(
        pop_x + PAD,
        footer_top,
        pop_x + pop_w - PAD,
        footer_top + FOOTER_H,
    );
    // 同心圓角：外徑半徑＝內嵌卡片可見半徑（實機 24 DIP 卡片依實際顯示比例縮小）＋內距，
    // 修復「內嵌卡片比外框更圓」的倒置（`concentric_radius(外徑, PAD) = 內嵌半徑`）
    let popover_radius = CARD_CORNER_RADIUS_DIP * (card_w / nat_w) + PAD;
    HoverPreviewLayout {
        popover,
        card,
        footer,
        popover_radius,
    }
}

// ---------------------------------------------------------------------------------------------
// 搜尋
// ---------------------------------------------------------------------------------------------

/// 一次搜尋命中：對應到的家族與（若可定位）款式，以及該款式第一個已安裝實例的索引。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GallerySearchHit {
    /// 家族 ID（無法對應官方家族者為 [`FAMILY_OTHER`] 的 `"other"`）
    pub family_id: String,
    /// 款式 ID（家族層級命中時為該家族的第一個款式）
    pub variant_id: Option<String>,
    /// 該款式第一個已安裝實例的 `ui.widgets` 索引（`None` = 未安裝）
    pub instance: Option<usize>,
}

/// 小工具庫搜尋（聯集）：舊有名稱／說明／套件 ID／類別名稱比對
/// ∪ 家族註冊表搜尋（家族與款式的 ID、名稱、別名，不分大小寫）。
///
/// - `order` 為顯示順序（`keys`／`fields` 的索引）；`fields(i)` 回傳
///   `(名稱, 說明, 套件 ID, 類別 ID, 類別名稱)`。
/// - 回傳 `(hits, shown)`：`hits` 供「一步定位」跳轉——註冊表命中在前（同一家族只出現一次），
///   僅舊有比對命中者在後，以 `(家族, 款式)` 去重；`shown` 為清單應顯示的索引（聯集，依 `order`）。
#[must_use]
pub fn search_gallery<'a>(
    query: &str,
    order: &[usize],
    keys: &[&'a str],
    fields: impl Fn(usize) -> Option<(&'a str, &'a str, &'a str, &'a str, &'a str)>,
) -> (Vec<GallerySearchHit>, Vec<usize>) {
    let terms = query_terms(query);
    // 1. 舊有比對（名稱／說明／套件 ID／類別名稱）
    let legacy: Vec<usize> = order
        .iter()
        .copied()
        .filter(|&i| {
            fields(i).is_some_and(|(n, d, id, _ci, cn)| {
                matches_query_with_category(&terms, n, d, id, cn)
            })
        })
        .collect();
    let mut shown: HashSet<usize> = legacy.iter().copied().collect();
    let mut hits: Vec<GallerySearchHit> = Vec::new();
    let mut seen: HashSet<(String, Option<String>)> = HashSet::new();
    // 2. 家族註冊表搜尋：命中家族（附其第一個款式）或款式；一步定位用
    for sh in registry_search(query) {
        let variant_id = sh.variant.map(|v| v.id.to_string());
        let instance = variant_id.as_deref().and_then(|vid| {
            keys.iter()
                .position(|k| variant_of_package(k).is_some_and(|v| v.id == vid))
        });
        // 清單另外顯示命中家族的已安裝實例（該款式）
        if let Some(vid) = &variant_id {
            for (i, key) in keys.iter().enumerate() {
                if let Some((family, variant)) = family_of_package(key) {
                    if family.id == sh.family.id && variant.id == *vid {
                        shown.insert(i);
                    }
                }
            }
        }
        if seen.insert((sh.family.id.to_string(), variant_id.clone())) {
            hits.push(GallerySearchHit {
                family_id: sh.family.id.to_string(),
                variant_id,
                instance,
            });
        }
    }
    // 3. 僅舊有比對命中、未被註冊表命中涵蓋者（例如第三方實例→「未分類」）附加在後
    for &i in &legacy {
        let Some(key) = keys.get(i).copied() else {
            continue;
        };
        let (family_id, variant_id) = match family_of_package(key) {
            Some((family, variant)) => (family.id.to_string(), Some(variant.id.to_string())),
            None => (FAMILY_OTHER.id.to_string(), None),
        };
        if seen.insert((family_id.clone(), variant_id.clone())) {
            hits.push(GallerySearchHit {
                family_id,
                variant_id,
                instance: Some(i),
            });
        }
    }
    // 4. 清單依顯示順序輸出
    let shown: Vec<usize> = order
        .iter()
        .copied()
        .filter(|i| shown.contains(i))
        .collect();
    (hits, shown)
}

/// 把使用者輸入整理成搜尋詞：去掉頭尾空白、轉小寫、以空白切開。
#[must_use]
pub fn query_terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect()
}

/// 一個小工具是否符合搜尋：每個詞都要出現在名稱、說明、ID 或類別名稱其中之一（不分大小寫）。沒有搜尋詞時全部符合。
#[cfg(test)]
#[must_use]
pub fn matches_query(terms: &[String], name: &str, description: &str, id: &str) -> bool {
    matches_query_with_category(terms, name, description, id, "")
}

/// 一個小工具是否符合搜尋（同時比對名稱、說明、套件 ID 與類別名稱）。
#[must_use]
pub fn matches_query_with_category(
    terms: &[String],
    name: &str,
    description: &str,
    id: &str,
    category_name: &str,
) -> bool {
    if terms.is_empty() {
        return true;
    }
    let fields = [
        name.to_lowercase(),
        description.to_lowercase(),
        id.to_lowercase(),
        category_name.to_lowercase(),
    ];
    terms
        .iter()
        .all(|term| fields.iter().any(|f| f.contains(term.as_str())))
}

/// 小工具庫要列出的套件（`order` 為顯示順序中的索引），依搜尋詞篩選後的結果。
#[cfg(test)]
#[must_use]
pub fn filter_gallery<'a>(
    order: &[usize],
    terms: &[String],
    fields: impl Fn(usize) -> Option<(&'a str, &'a str, &'a str)>,
) -> Vec<usize> {
    order
        .iter()
        .copied()
        .filter(|&i| {
            fields(i)
                .is_some_and(|(name, description, id)| matches_query(terms, name, description, id))
        })
        .collect()
}

/// 小工具庫要列出的套件，依「選中類別 + 搜尋詞」雙重篩選後的結果。
///
/// `fields` 回傳 `(名稱, 說明, ID, 目前類別 ID, 目前類別名稱)`。
#[cfg(test)]
#[must_use]
pub fn filter_gallery_with_category<'a>(
    order: &[usize],
    selected_category: Option<&str>,
    terms: &[String],
    fields: impl Fn(usize) -> Option<(&'a str, &'a str, &'a str, &'a str, &'a str)>,
) -> Vec<usize> {
    order
        .iter()
        .copied()
        .filter(|&i| {
            fields(i).is_some_and(|(name, description, id, cat_id, cat_name)| {
                let cat_ok = selected_category.is_none_or(|want| want == cat_id);
                cat_ok && matches_query_with_category(terms, name, description, id, cat_name)
            })
        })
        .collect()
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

/// 側邊欄小工具清單的視圖（Phase 2 資訊架構重構：家族 → 款式 → 實例）。
///
/// - [`SidebarView::OnDesktop`]（預設）：「桌面中」——已加入桌面的實例平鋪清單。
/// - [`SidebarView::Library`]：「小工具庫」——官方家族清單（點擊進入家族檢視）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SidebarView {
    /// 桌面中：已啟用實例的平鋪清單（依家族順序排列；點擊→實例檢視）
    #[default]
    OnDesktop,
    /// 小工具庫：官方家族清單（點擊→家族檢視，含款式選擇）
    Library,
}

/// 側邊欄小工具清單的一列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarRow {
    /// 小工具（`ui.widgets` 的索引）
    Widget(usize),
    /// 家族列（家族 ID；「小工具庫」視圖；點擊→家族檢視）
    Family(String),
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
    /// 依視圖建立側邊欄版面（比對規則由呼叫端注入，保持本模組零業務依賴）。
    ///
    /// `entries` 為每個小工具實例的 `(顯示名, 是否已加入桌面, 實例鍵)`：
    ///
    /// - [`SidebarView::OnDesktop`]：只列已啟用的實例，依「家族順序 → 款式順序 → 顯示名」排序
    ///   （[`FAMILIES`] 的順序即顯示順序；無法對應官方家族的實例排最後）。無群組小標題。
    /// - [`SidebarView::Library`]：每個官方家族一列（[`FAMILIES`] 順序，數量即
    ///   [`official_family_count`](deskkit_common::family::registry::official_family_count)）；
    ///   有無法對應官方家族的實例時，最後附加「未分類」列（[`FAMILY_OTHER`]）。
    #[must_use]
    pub fn build(
        entries: &[(&str, bool, &str)],
        view: SidebarView,
        cmp: &dyn Fn(&str, &str) -> Ordering,
    ) -> Self {
        let mut layout = Self::default();
        let mut y = 0.0_f32;
        match view {
            SidebarView::OnDesktop => {
                let mut order: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].1).collect();
                // 排序鍵：家族順序 → 款式順序 → 顯示名 → 原索引（無法對應家族者排最後）
                order.sort_by(|&a, &b| {
                    family_sort_key(entries[a].2)
                        .cmp(&family_sort_key(entries[b].2))
                        .then_with(|| cmp(entries[a].0, entries[b].0))
                        .then(a.cmp(&b))
                });
                for i in order {
                    layout.rows.push((SidebarRow::Widget(i), y));
                    y += super::SIDEBAR_ROW_PITCH;
                }
            }
            SidebarView::Library => {
                for family in FAMILIES {
                    layout
                        .rows
                        .push((SidebarRow::Family(family.id.to_string()), y));
                    y += super::SIDEBAR_ROW_PITCH;
                }
                // 「未分類」：有第三方（無法對應官方家族）的實例時才出現
                let has_other = entries
                    .iter()
                    .any(|(_, _, key)| family_of_package(key).is_none());
                if has_other {
                    layout
                        .rows
                        .push((SidebarRow::Family(FAMILY_OTHER.id.to_string()), y));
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

/// 家族檢視的單一款式列：款式識別與顯示名，以及該款式已安裝的實例。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FamilyVariantRow {
    /// 款式 ID（「未分類」列為空字串）
    pub variant_id: String,
    /// 款式顯示名（「未分類」列為「未分類個體」）
    pub variant_name: String,
    /// 已安裝實例的 `ui.widgets` 索引（依原順序）；未安裝款式為空
    pub instances: Vec<usize>,
}

/// 家族檢視版面：依家族 ID 列出其所有官方款式與各款式已安裝的實例索引。
///
/// `widget_keys` 為每個小工具實例的鍵（裸套件 ID 或 `#n`）。回傳的列依 [`VARIANTS`]
/// 註冊順序排列；`family_id` 為 [`FAMILY_OTHER`] 的 `"other"` 時改回傳所有無法對應
/// 官方家族的實例（單一列；無此類實例時為空）。
#[must_use]
pub fn family_variant_rows(widget_keys: &[&str], family_id: &str) -> Vec<FamilyVariantRow> {
    if family_id == FAMILY_OTHER.id {
        let instances: Vec<usize> = widget_keys
            .iter()
            .enumerate()
            .filter(|(_, key)| family_of_package(key).is_none())
            .map(|(i, _)| i)
            .collect();
        if instances.is_empty() {
            return Vec::new();
        }
        return vec![FamilyVariantRow {
            variant_id: String::new(),
            variant_name: "未分類個體".to_string(),
            instances,
        }];
    }
    VARIANTS
        .iter()
        .filter(|v| v.family_id == family_id)
        .map(|v| {
            let instances = widget_keys
                .iter()
                .enumerate()
                .filter(|(_, key)| variant_of_package(key).is_some_and(|vv| vv.id == v.id))
                .map(|(i, _)| i)
                .collect();
            FamilyVariantRow {
                variant_id: v.id.to_string(),
                variant_name: v.name.to_string(),
                instances,
            }
        })
        .collect()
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
// 小工具庫版面
// ---------------------------------------------------------------------------------------------

/// 區塊內的一個縮圖格（座標相對於區塊左上角）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThumbCell {
    /// 在 `sizes` 中的索引
    pub size_idx: usize,
    /// 尺寸
    pub size: WidgetSize,
    /// 縮圖卡片（不含陰影）
    pub card: FocusRect,
    /// 下方的尺寸名稱
    pub label: FocusRect,
}

/// 一個套件的區塊（`top` 相對於清單頂端）。
#[derive(Debug, Clone, PartialEq)]
pub struct GalleryBlock {
    /// `ui.widgets` 的索引
    pub widget: usize,
    /// 區塊頂端
    pub top: f32,
    /// 區塊高度
    pub height: f32,
    /// 縮圖格（載入失敗時為空）
    pub cells: Vec<ThumbCell>,
    /// 是否以原因說明取代縮圖（載入失敗、不相容）
    pub failed: bool,
}

/// 小工具庫清單的版面。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GalleryLayout {
    /// 依顯示順序的區塊
    pub blocks: Vec<GalleryBlock>,
    /// 清單總高度（最後一個區塊的底端）
    pub height: f32,
}

/// 版面計算的輸入：一個套件的索引、支援尺寸與是否顯示失敗原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GalleryItem {
    /// `ui.widgets` 的索引
    pub widget: usize,
    /// 支援的尺寸（依 manifest 順序）
    pub sizes: Vec<WidgetSize>,
    /// 是否以原因說明取代縮圖
    pub failed: bool,
}

/// 由小到大的尺寸順序（面積），同面積保留原順序。
fn by_area(sizes: &[WidgetSize]) -> Vec<(usize, WidgetSize)> {
    let mut v: Vec<(usize, WidgetSize)> = sizes.iter().copied().enumerate().collect();
    v.sort_by(|a, b| {
        let (aw, ah) = a.1.dip_dimensions();
        let (bw, bh) = b.1.dip_dimensions();
        (aw * ah).total_cmp(&(bw * bh)).then(a.0.cmp(&b.0))
    });
    v
}

/// 縮圖格：由左到右排列、放不下換行；同一列垂直置中且各列左緣對齊，尺寸名稱在同一條基線上。
fn layout_cells(sizes: &[WidgetSize], width: f32) -> (Vec<ThumbCell>, f32) {
    // 每格：(在 sizes 中的索引, 尺寸, 格左緣, 格寬, 縮圖高)
    type Pending = (usize, WidgetSize, f32, f32, f32);
    let left = BLOCK_PAD;
    let right = (width - BLOCK_PAD).max(left + 1.0);
    let mut rows: Vec<Vec<Pending>> = Vec::new();
    let mut x = left;
    for (idx, size) in by_area(sizes) {
        let (tw, th) = thumb_dims(size);
        let cell_w = tw.max(THUMB_CELL_MIN_W);
        let need_new_row = rows
            .last()
            .is_none_or(|r| !r.is_empty() && x + cell_w > right);
        if need_new_row {
            rows.push(Vec::new());
            x = left;
        }
        if let Some(row) = rows.last_mut() {
            row.push((idx, size, x, cell_w, th));
        }
        x += cell_w + THUMB_GAP_X;
    }
    let mut cells = Vec::with_capacity(sizes.len());
    let mut y = BLOCK_HEADER_H + 4.0;
    for (r, row) in rows.iter().enumerate() {
        let row_h = row.iter().map(|c| c.4).fold(0.0_f32, f32::max);
        for &(size_idx, size, cell_x, cell_w, th) in row {
            let (tw, _) = thumb_dims(size);
            // 各列左緣對齊：第一格靠左起算，同列若高度不同則垂直置中
            let card_left = cell_x + (cell_w - tw) * 0.5;
            let card_top = y + (row_h - th) * 0.5;
            let label_top = y + row_h + THUMB_LABEL_GAP;
            cells.push(ThumbCell {
                size_idx,
                size,
                card: FocusRect::new(card_left, card_top, card_left + tw, card_top + th),
                label: FocusRect::new(
                    cell_x,
                    label_top,
                    cell_x + cell_w,
                    label_top + THUMB_LABEL_H,
                ),
            });
        }
        y += row_h + THUMB_LABEL_GAP + THUMB_LABEL_H;
        if r + 1 < rows.len() {
            y += THUMB_GAP_Y;
        }
    }
    (cells, y + BLOCK_PAD)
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

/// 計算小工具庫清單的版面（`width` 為區塊寬度）。
#[must_use]
pub fn layout_gallery(items: &[GalleryItem], width: f32) -> GalleryLayout {
    let mut layout = GalleryLayout::default();
    let mut y = 0.0_f32;
    for (i, item) in items.iter().enumerate() {
        let (cells, height) = if item.failed || item.sizes.is_empty() {
            (Vec::new(), BLOCK_HEADER_H + FAILED_BODY_H + BLOCK_PAD)
        } else {
            layout_cells(&item.sizes, width)
        };
        layout.blocks.push(GalleryBlock {
            widget: item.widget,
            top: y,
            height,
            cells,
            failed: item.failed || item.sizes.is_empty(),
        });
        y += height;
        if i + 1 < items.len() {
            y += BLOCK_GAP;
        }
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
    /// 登入前的示意樣本：卡片外標示「登入後預覽」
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

    /// GPU 裝置遺失：已上傳（CPU 端像素已釋放）的縮圖無法再畫，全部移除，讓排程器重新向宿主要
    /// （宿主從磁碟快取讀回，不必重跑沙盒）。回傳被移除的鍵。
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

    #[test]
    fn search_matches_name_description_and_id_case_insensitively() {
        let terms = query_terms("  WEATHER ");
        assert_eq!(terms, ["weather"]);
        assert!(matches_query(
            &terms,
            "天氣",
            "目前天氣",
            "com.deskkit.weather"
        ));
        assert!(matches_query(&query_terms("天氣"), "天氣", "", "x"));
        assert!(matches_query(&query_terms("目前"), "天氣", "目前天氣", "x"));
        // 多個詞：每個詞都要比對得到
        assert!(matches_query(
            &query_terms("天氣 deskkit"),
            "天氣",
            "",
            "com.deskkit.weather"
        ));
        assert!(!matches_query(
            &query_terms("天氣 股票"),
            "天氣",
            "",
            "com.deskkit.weather"
        ));
        // 沒有搜尋詞：全部符合
        assert!(matches_query(&query_terms("   "), "A", "", "a"));
        // 全形與半形照字面比對（不互相轉換）
        assert!(!matches_query(
            &query_terms("ＣＰＵ"),
            "CPU 使用率",
            "",
            "cpu"
        ));
        assert!(matches_query(&query_terms("Cpu"), "CPU 使用率", "", "x"));
    }

    #[test]
    fn gallery_filter_keeps_display_order() {
        let data = [
            ("天氣", "目前天氣", "com.deskkit.weather"),
            ("時鐘", "數位時鐘", "com.deskkit.clock"),
            ("世界時鐘", "多時區", "com.deskkit.world-clock"),
        ];
        let fields = |i: usize| data.get(i).map(|(a, b, c)| (*a, *b, *c));
        let order = [2, 0, 1];
        assert_eq!(filter_gallery(&order, &query_terms("時鐘"), fields), [2, 1]);
        assert_eq!(filter_gallery(&order, &query_terms(""), fields), [2, 0, 1]);
        assert_eq!(
            filter_gallery(&order, &query_terms("不存在"), fields),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn sidebar_on_desktop_lists_enabled_instances_sorted_by_family() {
        let entries = [
            ("時鐘", false, "com.deskkit.clock"),
            ("天氣", true, "com.deskkit.weather"),
            ("天氣 2", true, "com.deskkit.weather#2"),
            ("處理器核心", true, "com.deskkit.cpu-cores"),
            ("第三方", true, "com.example.unknown"),
        ];
        let layout = SidebarLayout::build(&entries, SidebarView::OnDesktop, &code_point);
        let rows: Vec<SidebarRow> = layout.rows.iter().map(|(r, _)| r.clone()).collect();
        // 家族順序（硬體效能 → 日期與時間 → …）→ 顯示名；停用實例不列；無法對應家族者排最後
        assert_eq!(
            rows,
            [
                SidebarRow::Widget(3),
                SidebarRow::Widget(1),
                SidebarRow::Widget(2),
                SidebarRow::Widget(4),
            ]
        );
        assert!(!rows.contains(&SidebarRow::Widget(0)));
        assert!(layout.widget_y(3).is_some_and(|y| y.abs() < 0.01));
        assert!(
            layout
                .widget_y(1)
                .is_some_and(|y| (y - super::super::SIDEBAR_ROW_PITCH).abs() < 0.01)
        );
        assert!((layout.height - 4.0 * super::super::SIDEBAR_ROW_PITCH).abs() < 0.01);
        assert!(layout.widget_y(9).is_none());
        // 全部停用：清單為空（無任何列與小標）
        let all_hidden = SidebarLayout::build(
            &[("A", false, "com.deskkit.weather")],
            SidebarView::OnDesktop,
            &code_point,
        );
        assert_eq!(all_hidden.rows.len(), 0);
        assert!(all_hidden.height.abs() < 0.01);
        // 同名：顯示名相同時比對仍保留（此處以原索引定序）
        assert_eq!(sorted_by_name(&["X", "X"], &code_point), [0, 1]);
    }

    #[test]
    fn search_gallery_acceptance_anchors_locate_family_and_variant() {
        // 驗收錨點：搜尋 1 步命中「家族＋款式」；已安裝者附實例索引、未安裝者為 None
        let keys = [
            "com.deskkit.top-processes",
            "com.deskkit.device-battery",
            "com.deskkit.clock",
            "com.deskkit.gpu-monitor",
            "com.deskkit.pomodoro",
        ];
        let names = [
            "處理序排行",
            "單一裝置電量",
            "時鐘與農曆",
            "顯示卡監測",
            "專注番茄鐘",
        ];
        let order: Vec<usize> = (0..keys.len()).collect();
        let fields = |i: usize| Some((names[i], "", keys[i], "", ""));
        let cases = [
            ("處理序排行", "hardware-performance", "processes", Some(0)),
            ("單一裝置電量", "power-devices", "single-device", Some(1)),
            ("農曆", "date-time", "clock", Some(2)),
            ("GPU", "hardware-performance", "gpu", Some(3)),
            ("番茄鐘", "focus-tasks", "pomodoro", Some(4)),
        ];
        for (query, family_id, variant_id, instance) in cases {
            let (hits, shown) = search_gallery(query, &order, &keys, fields);
            let hit = hits.iter().find(|h| h.family_id == family_id);
            assert!(hit.is_some(), "{query} 無 {family_id} 命中：{hits:?}");
            let hit = hit.expect("上方斷言已確認命中");
            assert_eq!(hit.variant_id.as_deref(), Some(variant_id), "{query}");
            assert_eq!(hit.instance, instance, "{query}");
            // 清單顯示該實例
            assert!(shown.contains(&instance.unwrap()), "{query}");
        }
    }

    #[test]
    fn search_gallery_unions_legacy_matches_and_handles_not_installed_variants() {
        let keys = ["com.deskkit.weather", "com.example.custom"];
        let order: Vec<usize> = (0..keys.len()).collect();
        // weather 的名稱／說明／ID 都不含「行事曆」；calendar 未安裝
        let fields = |i: usize| match i {
            0 => Some(("天氣", "目前天氣與預報", "com.deskkit.weather", "", "")),
            1 => Some(("自訂工具", "第三方", "com.example.custom", "", "")),
            _ => None,
        };
        // 未安裝款式：家族＋款式命中、instance 為 None（跳家族檢視並預選）
        let (hits, shown) = search_gallery("行事曆", &order, &keys, fields);
        let hit = hits
            .iter()
            .find(|h| h.family_id == "date-time")
            .expect("行事曆 應命中 date-time");
        assert_eq!(hit.variant_id.as_deref(), Some("calendar"));
        assert_eq!(hit.instance, None);
        assert_eq!(shown.len(), 0);
        // 舊有比對（說明文字）仍命中：weather 說明含「預報」
        let (hits2, shown2) = search_gallery("預報", &order, &keys, fields);
        assert!(shown2.contains(&0));
        assert!(
            hits2
                .iter()
                .any(|h| h.family_id == "weather" && h.instance == Some(0))
        );
        // 第三方實例（無法對應官方家族）→「未分類」命中
        let (hits3, shown3) = search_gallery("自訂", &order, &keys, fields);
        assert!(shown3.contains(&1));
        assert!(
            hits3
                .iter()
                .any(|h| h.family_id == FAMILY_OTHER.id && h.instance == Some(1))
        );
        // 空查詢：全部顯示、10 個官方家族都命中（第三方實例另歸「未分類」）
        let (hits4, shown4) = search_gallery("  ", &order, &keys, fields);
        assert_eq!(shown4, order);
        for family in FAMILIES {
            assert!(
                hits4.iter().any(|h| h.family_id == family.id),
                "{} 未命中",
                family.id
            );
        }
        assert!(
            hits4
                .iter()
                .any(|h| h.family_id == FAMILY_OTHER.id && h.instance == Some(1))
        );
    }

    #[test]
    fn family_variant_rows_lists_registered_variants_with_installed_instances() {
        // 硬體效能家族：5 個款式依註冊順序；實例鍵（含 #n）正確歸屬
        let keys = [
            "com.deskkit.system-usage",
            "com.deskkit.cpu-cores#2",
            "com.deskkit.memory",
            "com.deskkit.gpu-monitor",
            "com.deskkit.top-processes",
        ];
        let rows = family_variant_rows(&keys, "hardware-performance");
        let ids: Vec<(&str, &str, Vec<usize>)> = rows
            .iter()
            .map(|r| {
                (
                    r.variant_id.as_str(),
                    r.variant_name.as_str(),
                    r.instances.clone(),
                )
            })
            .collect();
        assert_eq!(
            ids,
            [
                ("overview", "系統總覽", vec![0]),
                ("cpu", "處理器核心", vec![1]),
                ("memory", "記憶體", vec![2]),
                ("gpu", "顯示卡監測", vec![3]),
                ("processes", "處理序排行", vec![4]),
            ]
        );
        // 未安裝的款式：列仍存在、實例為空（繪製「尚未安裝」提示）
        let keys2 = ["com.deskkit.weather"];
        let rows2 = family_variant_rows(&keys2, "hardware-performance");
        assert_eq!(rows2.len(), 5);
        assert!(rows2.iter().all(|r| r.instances.is_empty()));
        // 未知家族：空
        assert_eq!(family_variant_rows(&keys, "no-such-family").len(), 0);
        // 「未分類」：只收無法對應官方家族的實例；全官方時為空
        let keys3 = [
            "com.deskkit.weather",
            "com.example.foo",
            "com.example.bar#2",
        ];
        let rows3 = family_variant_rows(&keys3, FAMILY_OTHER.id);
        assert_eq!(rows3.len(), 1);
        assert_eq!(rows3[0].variant_name, "未分類個體");
        assert_eq!(rows3[0].instances, [1, 2]);
        assert_eq!(family_variant_rows(&keys2, FAMILY_OTHER.id).len(), 0);
    }

    #[test]
    fn sidebar_library_view_lists_families_and_gallery_category_filter_works() {
        // 小工具庫視圖：無第三方實例時恰好 10 個家族列（官方家族的順序即顯示順序）
        let entries = [
            ("天氣", true, "com.deskkit.weather"),
            ("時鐘", false, "com.deskkit.clock"),
        ];
        let layout = SidebarLayout::build(&entries, SidebarView::Library, &code_point);
        let ids: Vec<&str> = layout
            .rows
            .iter()
            .map(|(row, _)| match row {
                SidebarRow::Family(id) => id.as_str(),
                SidebarRow::Widget(_) => "",
            })
            .collect();
        assert_eq!(
            ids.len(),
            deskkit_common::family::registry::official_family_count()
        );
        assert_eq!(ids.first().copied(), Some("hardware-performance"));
        assert!(!ids.contains(&"other"));
        for family in deskkit_common::family::registry::FAMILIES {
            assert!(ids.contains(&family.id), "{} 未出現", family.id);
        }
        // 有第三方（無法對應官方家族）的實例時，最後附加「未分類」列
        let entries2 = [("第三方", true, "com.example.unknown")];
        let layout2 = SidebarLayout::build(&entries2, SidebarView::Library, &code_point);
        let ids2: Vec<&str> = layout2
            .rows
            .iter()
            .map(|(row, _)| match row {
                SidebarRow::Family(id) => id.as_str(),
                SidebarRow::Widget(_) => "",
            })
            .collect();
        assert_eq!(ids2.len(), 11);
        assert_eq!(ids2[10], deskkit_common::family::registry::FAMILY_OTHER.id);

        // 類別篩選（小工具庫清單仍使用）
        let order = [0, 1, 2, 3];
        let meta = [
            (
                "天氣",
                "目前天氣",
                "com.deskkit.weather",
                "custom:1",
                "工作必看",
            ),
            (
                "系統使用量",
                "CPU",
                "com.deskkit.system-usage",
                "system",
                "系統監測",
            ),
            ("時鐘", "數位", "com.deskkit.clock", "time", "時間效率"),
            ("記憶體", "RAM", "com.deskkit.memory", "system", "系統監測"),
        ];
        let filtered =
            filter_gallery_with_category(&order, Some("system"), &[], |i| meta.get(i).copied());
        assert_eq!(filtered, [1, 3]);
        let by_cat_search =
            filter_gallery_with_category(&order, None, &query_terms("工作必看"), |i| {
                meta.get(i).copied()
            });
        assert_eq!(by_cat_search, [0]);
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

    #[test]
    fn gallery_layout_keeps_true_proportions_wraps_and_bottom_aligns() {
        let width = 548.0;
        let items = vec![
            GalleryItem {
                widget: 4,
                sizes: vec![
                    WidgetSize::Large4x4,
                    WidgetSize::Small2x2,
                    WidgetSize::Medium4x2,
                    WidgetSize::XLarge6x4,
                ],
                failed: false,
            },
            GalleryItem {
                widget: 1,
                sizes: vec![WidgetSize::Small2x2],
                failed: true,
            },
        ];
        let layout = layout_gallery(&items, width);
        assert_eq!(layout.blocks.len(), 2);
        let first = &layout.blocks[0];
        assert_eq!(first.widget, 4);
        // 由小到大排列（size_idx 指回 manifest 中的順序）
        let order: Vec<WidgetSize> = first.cells.iter().map(|c| c.size).collect();
        assert_eq!(
            order,
            [
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
                WidgetSize::Large4x4,
                WidgetSize::XLarge6x4
            ]
        );
        assert_eq!(first.cells[0].size_idx, 1);
        // 實際比例：中型的寬是小型的 2.1 倍，高度相同
        let small = first.cells[0].card;
        let medium = first.cells[1].card;
        assert!((medium.height() - small.height()).abs() < 0.01);
        assert!((medium.width() / small.width() - 336.0 / 160.0).abs() < 0.01);
        // 每個縮圖都在區塊內，且彼此不重疊
        for c in &first.cells {
            assert!(c.card.left >= BLOCK_PAD - 0.01 && c.card.right <= width - BLOCK_PAD + 0.01);
            assert!(c.label.top >= c.card.bottom);
            assert!(c.card.top >= BLOCK_HEADER_H - 0.01);
        }
        for (i, a) in first.cells.iter().enumerate() {
            for b in first.cells.iter().skip(i + 1) {
                assert!(a.card.intersect(&b.card).is_none());
                assert!(a.label.intersect(&b.label).is_none());
            }
        }
        // 放不下時換行：大型 4×4 與寬型 6×4 各自換列，各列左緣精確對齊
        assert!(first.cells[2].card.top > first.cells[0].label.bottom);
        assert!(first.cells[3].card.top > first.cells[2].label.bottom);
        assert!((first.cells[0].card.left - first.cells[2].card.left).abs() < 0.01);
        assert!((first.cells[0].card.left - first.cells[3].card.left).abs() < 0.01);
        // 同一列（2×2 與 4×2）垂直置中對齊且尺寸名稱在同一條基線上
        assert!((first.cells[0].card.bottom - first.cells[1].card.bottom).abs() < 0.01);
        assert!((first.cells[0].label.top - first.cells[1].label.top).abs() < 0.01);
        // 區塊高度涵蓋所有縮圖與名稱；失敗區塊以原因說明取代縮圖
        assert!(first.height >= first.cells[3].label.bottom + BLOCK_PAD - 0.01);
        let failed = &layout.blocks[1];
        assert!(failed.failed && failed.cells.is_empty());
        assert!((failed.top - (first.height + BLOCK_GAP)).abs() < 0.01);
        assert!((layout.height - (failed.top + failed.height)).abs() < 0.01);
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
        assert_eq!(density_milli(1.5), 930);
        assert_eq!(density_milli(1.0), 620);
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

    #[test]
    fn size_names_and_thumbnail_dimensions() {
        assert_eq!(size_name(WidgetSize::Medium4x2), "中型 4×2");
        let (w, h) = thumb_dims(WidgetSize::Small2x2);
        assert!((w - 160.0 * THUMB_SCALE).abs() < 0.01);
        assert!((h - w).abs() < 0.01);
    }

    #[test]
    fn hover_preview_places_beside_anchor_and_stays_inside_viewport() {
        let viewport = FocusRect::new(224.0, 0.0, 820.0, 580.0);
        // 1. 靠左的 2×2 縮圖：優先開在右側，不蓋住縮圖且卡片比縮圖明顯放大
        let left_anchor = FocusRect::new(260.0, 200.0, 359.0, 299.0);
        let right_pop = compute_hover_preview_layout(left_anchor, WidgetSize::Small2x2, viewport);
        assert!(right_pop.popover.left >= left_anchor.right);
        assert!(right_pop.popover.right <= viewport.right);
        assert!(right_pop.card.width() > left_anchor.width() * 1.3);

        // 2. 靠右的 2×2 縮圖：右側空間不足自動翻轉到左側
        let right_anchor = FocusRect::new(660.0, 200.0, 759.0, 299.0);
        let left_pop = compute_hover_preview_layout(right_anchor, WidgetSize::Small2x2, viewport);
        assert!(left_pop.popover.right <= right_anchor.left);
        assert!(left_pop.popover.left >= viewport.left);

        // 3. 大尺寸 6×4 在小視窗（740×480）下仍嚴格留在可視範圍內不溢位
        let tight_vp = FocusRect::new(224.0, 0.0, 740.0, 480.0);
        let xl_anchor = FocusRect::new(260.0, 220.0, 560.0, 420.0);
        let xl_pop = compute_hover_preview_layout(xl_anchor, WidgetSize::XLarge6x4, tight_vp);
        assert!(xl_pop.popover.left >= tight_vp.left);
        assert!(xl_pop.popover.right <= tight_vp.right + 0.5);
        assert!(xl_pop.popover.top >= tight_vp.top);
        assert!(xl_pop.popover.bottom <= tight_vp.bottom + 0.5);
    }
}
