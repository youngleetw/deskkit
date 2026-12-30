//! 展示架（小工具庫分頁）與設定頁預覽的 Direct2D 繪製（版面計算在 [`super::gallery`]）。
//!
//! - 頁首（標題、狀態訊息與搜尋欄）固定不捲動，下方的清單捲動並裁在搜尋欄下緣。
//! - 每種內容一列：圖示、名稱、一句說明、樣式數與幾張小預覽。按下整列展開，往下並排它的每種樣式：
//!   實際的縮圖（宿主以獨立沙盒實例離屏渲染）、樣式名稱、「+ 加入」與「桌面 N 個」。縮圖完成前畫骨架
//!   佔位框。整頁共用搜尋欄右側選的尺寸。
//! - 只有「+ 加入」與拖到桌面會改變桌面。小預覽是靜態的，不隨資料更新。

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::time::Instant;

use deskkit_common::widget_look::WidgetLook;
use deskkit_common::{
    CARD_CORNER_RADIUS_DIP, ColorRgba, ThemeMode, WidgetSize, resolve_category_descriptor,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
    D2D1_ELLIPSE, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, D2D1_ROUNDED_RECT,
    ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::{Matrix3x2, Vector2};

use super::a11y::InfoZone;
use super::card_tilt::{CardPlace, CardPose, ShelfCardId, draw_static_emphasis};
use super::community::{self, RowButton};
use super::gallery::{
    self, BlockLayout, ContentId, ShelfBlock, ShelfLayout, ShelfPackage, ShelfTile, SidebarRow,
    THUMB_LABEL_GAP, THUMB_LABEL_H, THUMB_SCALE, ThumbKey, ThumbLookup, ThumbState,
};
use super::ia;
use super::retained::{CardFrame, RowFrame, culled};
use super::size_picker;
use super::{
    ButtonKind, CARD_PAD, GROUP_GAP, HitId, HitZone, MANAGER_TAB_GALLERY, ManagerColors,
    ManagerUiState, PageCtx, SYS_NAV_LABELS, SpringVal, compute_max_content_scroll,
    draw_group_card, draw_icon_badge, draw_ui_paragraph, draw_ui_text, instances, measure_ui_text,
    no_widget_enabled, paint_empty_state_card, paint_recovery_card, paint_welcome_card, solid,
    stroke_inset_rounded,
};
use crate::RenderError;
use crate::focus::FocusRect;

/// 頁首：搜尋欄相對於頁面頂端的位置與高度。
pub const SEARCH_OFFSET: f32 = 34.0;
/// 搜尋欄高度。
pub const SEARCH_H: f32 = 28.0;
/// 搜尋欄圓角。
pub const SEARCH_RADIUS: f32 = 7.0;
/// 搜尋欄聚焦外框的線寬（DIP；`FP-23`，原本 3 DIP 比 macOS 重）。
pub const SEARCH_RING_WIDTH: f32 = 2.0;
/// 搜尋欄左側放大鏡圖示佔用的寬度（原生 `EDIT` 從這裡開始）。
pub const SEARCH_TEXT_INSET_LEFT: f32 = 28.0;
/// 搜尋欄右側留白。
pub const SEARCH_TEXT_INSET_RIGHT: f32 = 10.0;
/// 類別膠囊高度（DIP）。
pub const CAT_PILL_H: f32 = 24.0;
/// 膠囊圓角半徑語彙（DIP）：對齊 Quiet Glass 膠囊語彙（M02④ 移交，12→14）——字型膠囊為
/// 28 DIP 全圓端（半徑＝高度/2＝14）。類別膠囊（24 DIP）繪製時以
/// `min(CAT_PILL_RADIUS, 高度/2)` 鉗制為全圓端膠囊；共用此常數的按下疊層
/// （`press_overlay_radius`）同樣以高度/2 鉗制，避免半徑超過高度一半。
pub const CAT_PILL_RADIUS: f32 = 14.0;
/// 類別膠囊水平／垂直間距（DIP；確保 `CompactOutset` 焦點環與高對比雙環絕不重疊）。
pub const CAT_PILL_GAP_X: f32 = 8.0;
/// 類別膠囊換列垂直間距（DIP）。
pub const CAT_PILL_GAP_Y: f32 = 8.0;
/// 搜尋欄下方的預設清單上緣偏移（搜尋欄底端＋間距）。
const LIST_OFFSET: f32 = SEARCH_OFFSET + SEARCH_H + 10.0;
/// 小工具庫清單在視窗中的預設上緣（未含進場位移）：清單內的項目在此之上被頁首遮住。
pub const GALLERY_LIST_TOP: f32 = 8.0 + LIST_OFFSET;
/// 清單頂端與第一個項目之間的距離。
const LIST_LEAD: f32 = 4.0;
/// 搜尋欄的無障礙識別碼（焦點模型與原生欄位同步用）。
pub const SEARCH_KEY: &str = "gallery:search";

/// 這一幀需要的縮圖（繪製時記錄，排程器據此產生）。
#[derive(Debug, Clone, PartialEq)]
pub struct ThumbWant {
    /// 快取鍵
    pub key: ThumbKey,
    /// `ui.widgets` 的索引
    pub widget: usize,
    /// 尺寸
    pub size: WidgetSize,
    /// 展示架上的樣子（預設值為小工具目前的設定）
    pub shown: WidgetLook,
    /// 相對於捲動視窗的位置（看得見的先做、較遠的不做）
    pub priority: gallery::ThumbPriority,
    /// 卡片中央在視窗中的高度（DIP；由近到遠備好較遠的卡片）
    pub center: f32,
    /// 看得見時跟著資料更新；收合列上的小預覽不更新
    pub live: bool,
}

/// 高對比系統色攤平成數列（外觀摘要用）。
fn palette_floats(p: &super::HighContrastPalette) -> Vec<f32> {
    [
        p.window,
        p.window_text,
        p.highlight,
        p.highlight_text,
        p.gray_text,
        p.button_text,
        p.hot_light,
    ]
    .iter()
    .flat_map(|c| [c.r, c.g, c.b, c.a])
    .collect()
}

/// 縮圖產生時使用的高對比系統色（非高對比主題為 `None`）。
pub fn thumb_palette(ui: &ManagerUiState) -> Option<super::HighContrastPalette> {
    (ui.theme == ThemeMode::HighContrast).then(|| {
        ui.hc_palette
            .unwrap_or_else(super::HighContrastPalette::from_system)
    })
}

/// 某小工具某尺寸目前外觀的快取鍵（主題、色調、高對比系統色、設定、套件內容與像素密度）。
///
/// `shown` 指定模式或樣式時取代目前的設定。
pub fn thumb_key(
    ui: &ManagerUiState,
    widget: usize,
    size: WidgetSize,
    shown: &WidgetLook,
) -> Option<ThumbKey> {
    let entry = ui.entry(widget)?;
    let palette = thumb_palette(ui).map(|p| palette_floats(&p));
    let tone = entry.tone_override.unwrap_or(ui.widget_tone);
    let eff_font = entry
        .font_override
        .as_deref()
        .unwrap_or(ui.widget_font.as_str());
    let fonts_sig = super::font_ui::imported_fonts_signature(&ui.imported_fonts);
    Some(ThumbKey {
        widget_id: entry.manifest.widget.id.clone(),
        instance: entry.instance_key.clone(),
        size,
        shown: shown.clone(),
        look: gallery::look_signature_with_font(
            ui.theme,
            tone,
            palette.as_deref(),
            eff_font,
            &fonts_sig,
            ui.thumb_backdrop.count(),
        ),
        config: gallery::config_signature(&gallery::config_for_look(&entry.config_values, shown)),
        content: entry.content_tag.clone(),
        density_milli: gallery::density_milli(ui.dpi_scale),
    })
}

/// 這張預覽目前畫的是不是示意內容（沒有真實資料）。
pub fn shows_sample(ui: &ManagerUiState, w: usize, size: WidgetSize, shown: &WidgetLook) -> bool {
    thumb_key(ui, w, size, shown).is_some_and(|key| key_is_sample(ui, &key))
}

fn key_is_sample(ui: &ManagerUiState, key: &ThumbKey) -> bool {
    matches!(
        ui.thumbs.lookup(key),
        ThumbLookup::Exact(ThumbState::Ready(img)) | ThumbLookup::Stale(_, ThumbState::Ready(img))
            if img.sample
    )
}

/// 示意內容旁的標記文字。
const SAMPLE_LABEL: &str = "示意";
/// 標記的文字大小與高度，以及與前面文字的距離。
const SAMPLE_TAG: (f32, f32, f32) = (10.5, 16.0, 6.0);

/// 標記的寬度（不含與前面文字的距離）。
fn sample_tag_width(page: &PageCtx<'_>) -> f32 {
    measure_ui_text(page.dwrite(), SAMPLE_LABEL, SAMPLE_TAG.0, 500).ceil() + 12.0
}

/// 「示意」：畫在圖片外、名稱或尺寸後面的淡底小標記，左緣在 `left`，在 `row` 中垂直置中。
unsafe fn draw_sample_tag(
    page: &PageCtx<'_>,
    left: f32,
    row: D2D_RECT_F,
) -> Result<(), RenderError> {
    let (text, height, _) = SAMPLE_TAG;
    let top = f32::midpoint(row.top, row.bottom) - height * 0.5;
    let bounds = FocusRect::new(left, top, left + sample_tag_width(page), top + height);
    let radius = height * 0.5;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if page.colors.high_contrast {
            let border = page.colors.text_primary;
            stroke_inset_rounded(page.ctx, rect(bounds), radius, border, 1.0)?;
        } else {
            let rr = D2D1_ROUNDED_RECT {
                rect: rect(bounds),
                radiusX: radius,
                radiusY: radius,
            };
            let fill = solid(page.ctx, neutral_fill(page.colors, 0.07))?;
            page.ctx.FillRoundedRectangle(&raw const rr, &fill);
        }
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            SAMPLE_LABEL,
            text,
            500,
            rect(bounds),
            page.colors.text_secondary,
            1,
        )
    }
}

/// 把半透明色 `over` 不透明合成到 `base` 上（維持 alpha=1.0：原生 `EDIT` 的底色契約）。
fn opaque_composite(base: ColorRgba, over: ColorRgba) -> ColorRgba {
    let a = over.a.clamp(0.0, 1.0);
    ColorRgba::new(
        base.r * (1.0 - a) + over.r * a,
        base.g * (1.0 - a) + over.g * a,
        base.b * (1.0 - a) + over.b * a,
        1.0,
    )
}

/// 搜尋欄的底色（不透明：原生 `EDIT` 的底色與它相同，兩者才看不出接縫）。
/// Elevated 玻璃語彙靜止態：`control_bg`（Dark 0.08／Light 0.12）合成於視窗底色。
pub fn search_fill(colors: &ManagerColors) -> ColorRgba {
    let base = colors.window_bg;
    if colors.high_contrast {
        return ColorRgba::new(base.r, base.g, base.b, 1.0);
    }
    opaque_composite(base, colors.control_bg)
}

/// 搜尋欄的懸停底色：同 [`search_fill`] 的不透明合成契約，改用 `control_hover`
/// （Dark 0.14／Light 0.22）——Elevated 三態（靜止 0.08／懸停 0.14／按下由全域
/// `paint_pressed_overlay` 疊加）的懸停態。高對比與 [`search_fill`] 相同（系統色）。
pub fn search_fill_hovered(colors: &ManagerColors) -> ColorRgba {
    let base = colors.window_bg;
    if colors.high_contrast {
        return ColorRgba::new(base.r, base.g, base.b, 1.0);
    }
    opaque_composite(base, colors.control_hover)
}

/// 搜尋欄內原生 `EDIT` 的範圍（DIP）：放大鏡右側到右緣留白，垂直置中、高度 `text_h`。
pub fn search_text_rect(field: FocusRect, text_h: f32) -> FocusRect {
    let top = field.top + ((field.height() - text_h) * 0.5).max(0.0);
    FocusRect::new(
        field.left + SEARCH_TEXT_INSET_LEFT,
        top,
        field.right - SEARCH_TEXT_INSET_RIGHT,
        top + text_h.min(field.height()),
    )
}

/// 以 `center` 為圓心、半徑 `r` 的圓。
const fn circle(center: Vector2, r: f32) -> D2D1_ELLIPSE {
    D2D1_ELLIPSE {
        point: center,
        radiusX: r,
        radiusY: r,
    }
}

fn rect(r: FocusRect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// 確保縮圖已上傳成 GPU 位圖（上傳後即釋放 CPU 端像素）；沒有可用的影像時回傳 `None`。
fn bitmap_for(
    ctx: &ID2D1DeviceContext,
    ui: &mut ManagerUiState,
    key: &ThumbKey,
) -> Option<ID2D1Bitmap1> {
    if let Some(bmp) = ui.thumb_bitmaps.get(key) {
        return Some(bmp.clone());
    }
    let (width, height) = match ui.thumbs.lookup(key) {
        ThumbLookup::Exact(ThumbState::Ready(img)) => (img.width_px, img.height_px),
        _ => return None,
    };
    let pixels = ui.thumbs.pixels(key)?;
    let expected = usize::try_from(u64::from(width) * u64::from(height) * 4).ok()?;
    if width == 0 || height == 0 || pixels.len() < expected {
        return None;
    }
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        ..Default::default()
    };
    // SAFETY: `pixels` 長度至少為 寬 × 高 × 4（上面已檢查），在呼叫期間有效；Direct2D 會複製像素。
    let bmp = unsafe {
        ctx.CreateBitmap(
            D2D_SIZE_U { width, height },
            Some(pixels.as_ptr().cast()),
            width * 4,
            &raw const props,
        )
    }
    .ok()?;
    // 上傳成功才釋放 CPU 端像素（失敗時留著，下一個畫格再試）
    let _ = ui.thumbs.take_pixels(key);
    ui.thumb_bitmaps.insert(key.clone(), bmp.clone());
    Some(bmp)
}

/// 畫一張卡片的縮圖（含佔位、失敗與舊縮圖暫代）；`card` 為縮圖卡片（不含陰影），`display_scale` 為它
/// 相對於桌面實際大小的比例。展示架與設定頁預覽的卡片都只由這裡繪製。
///
/// 剛產生的縮圖在骨架佔位框上以約 150 ms 淡入（`FP-15`）；骨架的示意條同時以 `1 - 不透明度` 淡出，
/// 不會從半透明的縮圖底下透出來。舊縮圖暫代時直接換上，不閃爍。`tilt` 為展示架的卡片身分，滑過時依它
/// 傾斜或加上靜態外框（`T2.3`）；設定頁預覽沒有。
unsafe fn draw_thumbnail(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    key: &ThumbKey,
    card: FocusRect,
    display_scale: f32,
    tilt: Option<&ShelfCardId>,
) -> Result<(), RenderError> {
    let (image_key, outset, failed) = match ui.thumbs.lookup(key) {
        ThumbLookup::Exact(ThumbState::Ready(img)) => (Some(key.clone()), img.outset_dip, None),
        ThumbLookup::Stale(old, ThumbState::Ready(img)) => {
            (Some(old.clone()), img.outset_dip, None)
        }
        ThumbLookup::Exact(ThumbState::Failed(reason)) => (None, 0.0, Some(reason.clone())),
        _ => (None, 0.0, None),
    };
    let bitmap = image_key.and_then(|k| bitmap_for(page.ctx, ui, &k));
    let opacity = if bitmap.is_some() {
        ui.thumb_progress.fade_alpha(key, Instant::now())
    } else {
        0.0
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if opacity < 1.0 {
            // 骨架與桌面卡片同形：圓角依顯示比例縮小
            let radius = CARD_CORNER_RADIUS_DIP * display_scale;
            draw_thumb_skeleton(page, card, radius, failed.is_some(), 1.0 - opacity)?;
        }
        if let Some(bmp) = bitmap {
            // 快取的陰影外擴以縮圖比例記錄；以其他比例顯示（設定頁預覽）時等比換算
            let place = CardPlace {
                card: rect(card),
                outset: outset * display_scale / THUMB_SCALE,
                radius: CARD_CORNER_RADIUS_DIP * display_scale,
            };
            let pose = tilt.map_or(CardPose::FLAT, |id| ui.shelf_tilt.deck.pose(id));
            let renderer = &mut ui.shelf_tilt.renderer;
            renderer.draw(page.ctx, &bmp, &place, pose, opacity)?;
        } else if failed.is_some() {
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                "無法預覽",
                11.5,
                400,
                rect(card.inflate(-6.0)),
                page.colors.text_secondary,
                1,
            )?;
        }
        if tilt.is_some_and(|id| ui.shelf_tilt.deck.emphasized(id)) {
            let place = CardPlace {
                card: rect(card),
                outset: 0.0,
                radius: CARD_CORNER_RADIUS_DIP * display_scale,
            };
            let color = if page.colors.high_contrast {
                page.colors.accent
            } else {
                page.colors.accent_ui
            };
            draw_static_emphasis(page.ctx, &place, color)?;
        }
    }
    Ok(())
}

/// 骨架佔位框：與卡片同形、以小工具卡片表面色填滿的圓角底，加兩條低對比的「標題」與「數值」示意條
/// （高對比與失敗時只畫外框）。`bars_alpha` 為示意條的不透明度倍率（縮圖淡入時跟著淡出）。
unsafe fn draw_thumb_skeleton(
    page: &PageCtx<'_>,
    card: FocusRect,
    radius: f32,
    failed: bool,
    bars_alpha: f32,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    let rr = D2D1_ROUNDED_RECT {
        rect: rect(card),
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let fill = solid(ctx, colors.thumb_surface)?;
        ctx.FillRoundedRectangle(&raw const rr, &fill);
        let border = if colors.high_contrast {
            colors.text_muted
        } else {
            colors.hairline
        };
        stroke_inset_rounded(ctx, rect(card), radius, border, 1.0)?;
        if failed || colors.high_contrast || bars_alpha <= 0.0 {
            return Ok(());
        }
        let mut bar_color = colors.hairline;
        bar_color.a *= bars_alpha.clamp(0.0, 1.0);
        let bar = solid(ctx, bar_color)?;
        for (left, top, width, height) in skeleton_bars(card) {
            let r = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left,
                    top,
                    right: left + width,
                    bottom: top + height,
                },
                radiusX: height * 0.5,
                radiusY: height * 0.5,
            };
            ctx.FillRoundedRectangle(&raw const r, &bar);
        }
    }
    Ok(())
}

/// 骨架上的示意條（左上的標題列與其下較粗的數值列），位置隨卡片大小等比縮放。
fn skeleton_bars(card: FocusRect) -> [(f32, f32, f32, f32); 2] {
    let w = card.right - card.left;
    let h = card.bottom - card.top;
    let inset = (w.min(h) * 0.13).clamp(8.0, 18.0);
    let line = (h * 0.065).clamp(5.0, 8.0);
    let left = card.left + inset;
    let top = card.top + inset;
    [
        (left, top, (w * 0.42).min(96.0), line),
        (left, top + line * 2.2, (w * 0.28).min(72.0), line * 1.6),
    ]
}

/// 展示架上的一種內容：套件的一個模式，或沒有模式的整個套件。
#[derive(Debug, Clone, PartialEq)]
pub struct ShelfContent {
    /// `ui.widgets` 的索引（套件的第一個實例）
    pub widget: usize,
    /// 套件與模式
    pub id: ContentId,
    /// 名稱（與側邊欄、設定頁相同）
    pub name: String,
    /// 一句話說明它顯示什麼
    pub caption: String,
    /// 整頁共用的尺寸，不支援時為最接近的一個；載入失敗的套件為 `None`（整個套件一列，說明原因）
    pub size: Option<WidgetSize>,
    /// 要列出的每種樣子與名稱：這個尺寸看得出不同的，搜尋樣式名稱時只有符合的
    /// （沒有樣式可選時只有一個，名稱是空的）
    pub looks: Vec<(WidgetLook, String)>,
    /// 還有幾種樣式不符合搜尋
    pub others: usize,
}

impl ShelfContent {
    /// 只有一種樣子：沒有可以展開的，直接在列上加入。
    fn single(&self) -> bool {
        self.looks.len() + self.others == 1
    }
}

/// 展示架的一類內容。
#[derive(Debug, Clone, PartialEq)]
pub struct ShelfGroup {
    /// 類別名稱
    pub name: String,
    /// 類別的識別色（標題前的圓點）；沒有自己顏色的為 `None`
    pub hue: Option<u16>,
    /// 官方依家族順序，其餘依套件名稱；同一套件依模式順序
    pub contents: Vec<ShelfContent>,
}

/// [`ManagerUiState::entry`] 的索引從這裡開始是「更多小工具」的項目。
pub const MORE_BASE: usize = usize::MAX / 2;
/// 從這裡開始是「更多小工具」裡社群的項目（[`super::ManagerCommunity::widgets`] 的索引）。
pub const COMMUNITY_BASE: usize = MORE_BASE + MORE_BASE / 2;

impl ManagerUiState {
    /// 展示架上第 `w` 項的套件：已安裝的（`widgets` 的索引），或「更多小工具」的
    /// （[`MORE_BASE`] 起）。只有預覽、名稱與說明可以用它；桌面上的動作一律只看 `widgets`。
    pub(super) fn entry(&self, w: usize) -> Option<&super::ManagerWidgetEntry> {
        self.widgets
            .get(w)
            .or_else(|| self.more(w).map(|more| &more.entry))
    }

    /// 「更多小工具」的第 `w` 項；已安裝的為 `None`。
    pub(super) fn more(&self, w: usize) -> Option<&super::ManagerAvailableWidget> {
        match w.checked_sub(COMMUNITY_BASE) {
            Some(i) => self.community.widgets.get(i),
            None => self.available.get(w.checked_sub(MORE_BASE)?),
        }
    }
}

/// 目前列出的是「更多小工具」嗎（在這一頁搜尋也只找這一頁）？
pub fn on_more(ui: &ManagerUiState) -> bool {
    ui.shelf.category == ia::SHELF_MORE
}

fn more_row() -> ia::ShelfCategoryRow {
    ia::ShelfCategoryRow {
        id: ia::SHELF_MORE.to_string(),
        name: ia::SHELF_MORE_NAME.to_string(),
        hue: None,
    }
}

/// 是否正在搜尋。
fn searching(ui: &ManagerUiState) -> bool {
    !ui.gallery_query.trim().is_empty()
}

/// 目前生效的類別：搜尋時找全部；選中的自訂類別已刪除時回到全部。
pub fn active_shelf_category(ui: &ManagerUiState) -> ia::ShelfCategoryRow {
    if on_more(ui) {
        return more_row();
    }
    let rows = shelf_category_rows(ui);
    let searching = searching(ui);
    rows.iter()
        .find(|row| !searching && row.id == ui.shelf.category)
        .or_else(|| rows.first())
        .cloned()
        .unwrap_or(ia::ShelfCategoryRow {
            id: ia::SHELF_CATEGORY_ALL.to_string(),
            name: String::new(),
            hue: None,
        })
}

/// 選中的一種內容；正在搜尋，或套件已移除、沒有這個模式時為 `None`（列出整個類別）。
pub fn chosen_content(ui: &ManagerUiState) -> Option<&ContentId> {
    let chosen = ui.shelf.content.as_ref().filter(|_| !searching(ui))?;
    let entry = ui
        .gallery_order
        .iter()
        .filter_map(|&w| ui.widgets.get(w))
        .find(|e| e.manifest.widget.id == chosen.package)?;
    let modes = gallery::shelf_modes(&entry.manifest);
    let known = match &chosen.mode {
        Some(mode) => modes.iter().any(|(value, _)| value == mode),
        None => modes.is_empty(),
    };
    known.then_some(chosen)
}

/// 側邊欄要標出的列：小工具庫目前的類別或內容，或開啟中頁面的小工具所屬的類別（清單上沒有它自己的列時）。
pub fn highlighted_row(ui: &ManagerUiState) -> Option<SidebarRow> {
    if ui.active_tab == MANAGER_TAB_GALLERY {
        let category = active_shelf_category(ui).id;
        return Some(match chosen_content(ui) {
            Some(content) if ui.shelf.tree_open.contains(&category) => {
                SidebarRow::Content(content.clone())
            }
            _ => SidebarRow::Category(category),
        });
    }
    let w = ui
        .active_tab
        .checked_sub(super::MANAGER_FIRST_WIDGET_TAB)
        .filter(|w| ui.sidebar.widget_y(*w).is_none())?;
    let entry = ui.widgets.get(w)?;
    Some(SidebarRow::Category(ia::shelf_category_of(
        &entry.category_id,
        &ui.custom_categories,
    )))
}

/// 側邊欄列出的類別（有未分類的套件時才有「未分類」）。
pub fn shelf_category_rows(ui: &ManagerUiState) -> Vec<ia::ShelfCategoryRow> {
    let has_other = ui.gallery_order.iter().any(|&w| {
        ui.widgets.get(w).is_some_and(|e| {
            ia::shelf_category_of(&e.category_id, &ui.custom_categories)
                == deskkit_common::CATEGORY_OTHER
        })
    });
    ia::shelf_categories(&ui.custom_categories, has_other)
}

/// 側邊欄「小工具庫」的類別列，最後是「更多小工具」。
pub fn sidebar_category_rows(ui: &ManagerUiState) -> Vec<ia::ShelfCategoryRow> {
    let mut rows = shelf_category_rows(ui);
    rows.push(more_row());
    rows
}

/// 類別 `id` 的套件，依名稱。
fn category_packages<'a>(ui: &'a ManagerUiState, id: &'a str) -> impl Iterator<Item = usize> + 'a {
    ui.gallery_order.iter().copied().filter(move |&w| {
        ui.widgets.get(w).is_some_and(|entry| {
            ia::shelf_category_of(&entry.category_id, &ui.custom_categories) == id
        })
    })
}

/// 類別裡有沒有內容（決定側邊欄的類別能不能展開）。
pub fn category_has_contents(ui: &ManagerUiState, id: &str) -> bool {
    category_packages(ui, id).next().is_some()
}

/// 側邊欄「小工具庫」的列：每個類別，以及展開中的類別底下的內容。
pub fn tree_rows(ui: &ManagerUiState) -> Vec<SidebarRow> {
    let mut rows = Vec::new();
    for category in shelf_category_rows(ui) {
        let open = ui.shelf.tree_open.contains(&category.id);
        rows.push(SidebarRow::Category(category.id.clone()));
        if !open {
            continue;
        }
        for w in category_packages(ui, &category.id) {
            let Some(entry) = ui.widgets.get(w) else {
                continue;
            };
            let package = &entry.manifest.widget.id;
            let content = |mode: Option<String>| {
                SidebarRow::Content(ContentId {
                    package: package.clone(),
                    mode,
                })
            };
            let modes = gallery::shelf_modes(&entry.manifest);
            if modes.is_empty() || entry.load_failed {
                rows.push(content(None));
            } else {
                rows.extend(modes.into_iter().map(|(mode, _)| content(Some(mode))));
            }
        }
    }
    rows.push(SidebarRow::Category(ia::SHELF_MORE.to_string()));
    rows
}

/// 側邊欄一種內容的名稱與目前尺寸的樣式數；已移除時為 `None`。
pub fn tree_content(ui: &ManagerUiState, id: &ContentId) -> Option<(String, usize)> {
    let known = with_cache(ui, |cache| cache.tree.get(id).cloned());
    if known.is_some() {
        return known;
    }
    let found = find_tree_content(ui, id)?;
    with_cache(ui, |cache| cache.tree.insert(id.clone(), found.clone()));
    Some(found)
}

fn find_tree_content(ui: &ManagerUiState, id: &ContentId) -> Option<(String, usize)> {
    let official = more_contents(ui, MORE_BASE, &ui.available);
    let community = more_contents(ui, COMMUNITY_BASE, &ui.community.widgets);
    if let Some(found) = official.into_iter().chain(community).find(|c| c.id == *id) {
        return Some((found.name, found.looks.len()));
    }
    let entry = ui
        .gallery_order
        .iter()
        .filter_map(|&w| ui.widgets.get(w))
        .find(|e| e.manifest.widget.id == id.package)?;
    let mode = id.mode.as_deref();
    let size = gallery::nearest_size(&entry.manifest.widget.sizes, ui.shelf.size);
    Some((
        instances::content_name(&entry.manifest, mode),
        gallery::shelf_looks(&entry.manifest, mode, size).len(),
    ))
}

/// 「更多小工具」的內容：一個小工具一列（安裝的是整個小工具），展開後是它每種內容的每種樣式，
/// 每種內容的第一種樣式排在最前面。`base` 為 `items` 第一項的索引。
fn more_contents(
    ui: &ManagerUiState,
    base: usize,
    items: &[super::ManagerAvailableWidget],
) -> Vec<ShelfContent> {
    let terms = gallery::query_terms(&ui.gallery_query);
    items
        .iter()
        .enumerate()
        .filter_map(|(i, more)| {
            let entry = &more.entry;
            let widget = &entry.manifest.widget;
            let size = gallery::nearest_size(&widget.sizes, ui.shelf.size)?;
            let category = category_name(ui, entry);
            if matching_modes(entry, Some(size), &category, &terms).is_empty() {
                return None;
            }
            Some(ShelfContent {
                widget: base + i,
                id: ContentId {
                    package: widget.id.clone(),
                    mode: None,
                },
                name: widget.name.clone(),
                caption: match &more.community {
                    Some(community) => {
                        format!("{} · 由 {} 製作", widget.description, community.author)
                    }
                    None => widget.description.clone(),
                },
                size: Some(size),
                looks: package_looks(&entry.manifest, size),
                others: 0,
            })
        })
        .collect()
}

/// 整個套件在 `size` 的每種樣子與名稱：每種內容的第一種樣式在前（小預覽才看得出有哪些內容）。
fn package_looks(
    manifest: &deskkit_common::WidgetManifest,
    size: WidgetSize,
) -> Vec<(WidgetLook, String)> {
    let modes = gallery::shelf_modes(manifest);
    if modes.is_empty() {
        return gallery::shelf_looks(manifest, None, Some(size));
    }
    let (mut first, mut rest) = (Vec::new(), Vec::new());
    for (mode, _) in &modes {
        let content = instances::content_name(manifest, Some(mode));
        let mut looks = gallery::shelf_looks(manifest, Some(mode), Some(size))
            .into_iter()
            .map(|(look, style)| {
                let name = if style.is_empty() {
                    content.clone()
                } else {
                    format!("{content} · {style}")
                };
                (look, name)
            });
        first.extend(looks.next());
        rest.extend(looks);
    }
    first.extend(rest);
    first
}

fn category_name(ui: &ManagerUiState, entry: &super::ManagerWidgetEntry) -> String {
    // 搜尋用：自己的類別與展示架上的類別都找得到
    let own = resolve_category_descriptor(&entry.category_id, &ui.custom_categories).name;
    let shelf = ia::shelf_category_of(&entry.category_id, &ui.custom_categories);
    ia::shelf_categories(&ui.custom_categories, false)
        .into_iter()
        .find(|row| row.id == shelf && row.name != own)
        .map_or_else(|| own.clone(), |row| format!("{own} {}", row.name))
}

/// 套件裡符合搜尋字詞的內容（沒有字詞時是全部）。
fn matching_modes(
    entry: &super::ManagerWidgetEntry,
    size: Option<WidgetSize>,
    category: &str,
    terms: &[String],
) -> Vec<Option<String>> {
    let widget = &entry.manifest.widget;
    let modes = gallery::shelf_modes(&entry.manifest);
    let styles: Vec<Vec<String>> = if terms.is_empty() {
        Vec::new()
    } else {
        let names = |mode: Option<&str>| {
            let looks = gallery::shelf_looks(&entry.manifest, mode, size);
            looks.into_iter().map(|(_, name)| name).collect()
        };
        if modes.is_empty() {
            vec![names(None)]
        } else {
            modes.iter().map(|(mode, _)| names(Some(mode))).collect()
        }
    };
    gallery::matching_contents(
        terms,
        &ShelfPackage {
            id: &widget.id,
            name: &widget.name,
            description: &widget.description,
            category,
            modes: &modes,
            styles: &styles,
        },
    )
}

/// 第 `w` 個小工具在展示架上的內容；只列出符合目前搜尋的，符合的樣式排在前面。
fn package_contents(ui: &ManagerUiState, w: usize) -> Vec<ShelfContent> {
    let Some(entry) = ui.widgets.get(w) else {
        return Vec::new();
    };
    let widget = &entry.manifest.widget;
    let category = category_name(ui, entry);
    let size = gallery::nearest_size(&widget.sizes, ui.shelf.size).filter(|_| !entry.load_failed);
    let terms = gallery::query_terms(&ui.gallery_query);
    let mut found = matching_modes(entry, size, &category, &terms);
    if size.is_none() && !found.is_empty() {
        // 整個套件都無法載入：只說明一次
        found = vec![None];
    }
    found
        .into_iter()
        .map(|mode| {
            let name = instances::content_name(&entry.manifest, mode.as_deref());
            let looks = gallery::shelf_looks(&entry.manifest, mode.as_deref(), size);
            let own = [name.as_str(), widget.name.as_str(), category.as_str()];
            let (mut looks, rest) =
                gallery::split_hits(&terms, &own, looks, |(_, name)| name.as_str());
            let caption = gallery::content_caption(&entry.manifest, mode.as_deref());
            let id = ContentId {
                package: widget.id.clone(),
                mode,
            };
            let others = rest.len();
            if ui.shelf.every_look.contains(&id) {
                // 接在符合的後面，已經列出的不移動
                looks.extend(rest);
            }
            ShelfContent {
                widget: w,
                name,
                caption,
                id,
                size,
                looks,
                others,
            }
        })
        .collect()
}

/// 展示架要列出的內容：符合選中的類別或內容（搜尋時為全部），依類別分組，同一類依套件名稱與模式順序。
///
/// 每一格與每一列的朗讀都會用到：條件沒有改變時沿用同一份（見 [`ShelfCache`]）。
pub fn shelf_groups(ui: &ManagerUiState) -> Rc<Vec<ShelfGroup>> {
    if let Some(groups) = with_cache(ui, |cache| cache.groups.clone()) {
        return groups;
    }
    let groups = Rc::new(find_shelf_groups(ui));
    with_cache(ui, |cache| cache.groups = Some(Rc::clone(&groups)));
    groups
}

/// 算好的清單：搜尋、類別、內容、尺寸或套件改變時才重算；捲動與展開都沿用。
#[derive(Debug, Default)]
pub struct ShelfCache {
    /// 算這一份時的條件（見 [`shelf_signature`]）
    key: u64,
    groups: Option<Rc<Vec<ShelfGroup>>>,
    /// 側邊欄每種內容的名稱與樣式數
    tree: HashMap<ContentId, (String, usize)>,
}

/// 會改變清單的每一項條件。
fn shelf_signature(ui: &ManagerUiState) -> u64 {
    let mut hasher = DefaultHasher::new();
    (
        &ui.gallery_query,
        &ui.shelf.category,
        &ui.shelf.content,
        ui.shelf.size,
        &ui.shelf.every_look,
    )
        .hash(&mut hasher);
    for category in &ui.custom_categories {
        (&category.id, &category.name).hash(&mut hasher);
    }
    for &w in &ui.gallery_order {
        if let Some(entry) = ui.widgets.get(w) {
            let widget = &entry.manifest.widget;
            (
                (w, &widget.id, &widget.name, &widget.version),
                (&entry.content_tag, &entry.category_id, entry.load_failed),
            )
                .hash(&mut hasher);
        }
    }
    for more in ui.available.iter().chain(&ui.community.widgets) {
        let widget = &more.entry.manifest.widget;
        (&widget.id, &widget.version, &more.entry.content_tag).hash(&mut hasher);
        (&widget.name, &more.entry.category_id).hash(&mut hasher);
    }
    hasher.finish()
}

fn with_cache<T>(ui: &ManagerUiState, body: impl FnOnce(&mut ShelfCache) -> T) -> T {
    let key = shelf_signature(ui);
    let mut cache = ui.shelf_cache.borrow_mut();
    if cache.key != key {
        *cache = ShelfCache {
            key,
            ..ShelfCache::default()
        };
    }
    body(&mut cache)
}

fn find_shelf_groups(ui: &ManagerUiState) -> Vec<ShelfGroup> {
    if on_more(ui) {
        // 官方在前，社群依類別接在後面（標題的說明見 `more_note`）
        let official = ShelfGroup {
            name: MORE_OFFICIAL.to_string(),
            hue: None,
            contents: more_contents(ui, MORE_BASE, &ui.available),
        };
        return std::iter::once(official)
            .chain(community_groups(ui))
            .filter(|group| !group.contents.is_empty())
            .collect();
    }
    let active = active_shelf_category(ui).id;
    let chosen = chosen_content(ui);
    shelf_category_rows(ui)
        .into_iter()
        .filter(|row| active == ia::SHELF_CATEGORY_ALL || active == row.id)
        .map(|row| ShelfGroup {
            contents: category_packages(ui, &row.id)
                .flat_map(|w| package_contents(ui, w))
                .filter(|content| chosen.is_none_or(|id| *id == content.id))
                .collect(),
            name: row.name,
            hue: row.hue,
        })
        .filter(|group| !group.contents.is_empty())
        .collect()
}

/// 社群小工具依展示架的類別分段，順序與側邊欄相同。
fn community_groups(ui: &ManagerUiState) -> Vec<ShelfGroup> {
    let mut contents = more_contents(ui, COMMUNITY_BASE, &ui.community.widgets);
    // 使用者自訂的類別不會出現在倉庫的清單上
    ia::shelf_categories(&[], true)
        .into_iter()
        .map(|row| {
            let (here, rest) = std::mem::take(&mut contents).into_iter().partition(|c| {
                ui.entry(c.widget)
                    .is_some_and(|entry| ia::shelf_category_of(&entry.category_id, &[]) == row.id)
            });
            contents = rest;
            ShelfGroup {
                name: format!("{MORE_COMMUNITY} · {}", row.name),
                hue: row.hue,
                contents: here,
            }
        })
        .collect()
}

/// 目前這份清單的識別：每份清單各自記得哪些列展開。
fn fold_scope(ui: &ManagerUiState) -> String {
    if searching(ui) {
        // 兩邊的搜尋結果各自記得展開了哪些
        let more = on_more(ui).then_some("@search-more");
        more.unwrap_or(SEARCH_SCOPE).to_string()
    } else {
        active_shelf_category(ui).id
    }
}

/// 搜尋結果的收合狀態；換了搜尋字詞就重新開始。
pub const SEARCH_SCOPE: &str = "@search";

/// 展示架目前的收合狀態。
#[derive(Debug, Clone, PartialEq)]
pub struct ShelfFolds {
    scope: String,
    /// 使用者沒有動過的列預設展開
    open_by_default: bool,
    /// 只列出一種內容：一律展開，不能收合
    fixed: bool,
}

impl ShelfFolds {
    pub fn of(ui: &ManagerUiState, groups: &[ShelfGroup]) -> Self {
        let scope = fold_scope(ui);
        let count: usize = groups.iter().map(|g| g.contents.len()).sum();
        Self {
            open_by_default: scope == SEARCH_SCOPE
                || (scope != ia::SHELF_CATEGORY_ALL
                    && !on_more(ui)
                    && count <= gallery::AUTO_OPEN_MAX),
            fixed: chosen_content(ui).is_some(),
            scope,
        }
    }

    /// 這一列展開中嗎？
    pub fn is_open(&self, ui: &ManagerUiState, id: &ContentId) -> bool {
        self.fixed
            || ui
                .shelf
                .folds
                .get(&(self.scope.clone(), id.clone()))
                .copied()
                .unwrap_or(self.open_by_default)
    }

    fn spring_key(&self, id: &ContentId) -> String {
        let mode = id.mode.as_deref().unwrap_or("-");
        format!("shelf:fold:{}:{}:{mode}", self.scope, id.package)
    }

    /// 展開的程度（動畫途中在 0 與 1 之間）。
    fn progress(&self, ui: &ManagerUiState, id: &ContentId) -> f32 {
        let target = f32::from(u8::from(self.is_open(ui, id)));
        ui.spring_value(&self.spring_key(id), target)
            .clamp(0.0, 1.0)
    }
}

/// 一種內容在目前清單上列出的樣式數；不在清單上時為 `None`。
pub fn listed_looks(ui: &ManagerUiState, id: &ContentId) -> Option<usize> {
    let groups = shelf_groups(ui);
    let content = groups
        .iter()
        .flat_map(|g| &g.contents)
        .find(|c| c.id == *id)?;
    Some(content.looks.len())
}

/// 搜尋時「另外 N 種」的按鈕文字；沒有藏起來的樣式時為 `None`。
pub fn others_label(ui: &ManagerUiState, id: &ContentId) -> Option<String> {
    let groups = shelf_groups(ui);
    let content = groups
        .iter()
        .flat_map(|g| &g.contents)
        .find(|c| c.id == *id)?;
    match content.others {
        0 => None,
        _ if ui.shelf.every_look.contains(id) => Some("只看符合的".to_string()),
        n => Some(format!("另外 {n} 種")),
    }
}

/// 列出或收起不符合搜尋的樣式。
pub fn toggle_others(ui: &mut ManagerUiState, id: &ContentId) {
    let list = &mut ui.shelf.every_look;
    if let Some(at) = list.iter().position(|known| known == id) {
        list.remove(at);
    } else {
        list.push(id.clone());
    }
    ui.animating = true;
}

/// 這種內容在目前的清單上展開中嗎？
pub fn is_unfolded(ui: &ManagerUiState, id: &ContentId) -> bool {
    ShelfFolds::of(ui, &shelf_groups(ui)).is_open(ui, id)
}

/// 展開或收合一列：上面的列都不動。只列出一種內容時沒有作用。
pub fn toggle_fold(ui: &mut ManagerUiState, id: &ContentId) {
    let groups = shelf_groups(ui);
    let folds = ShelfFolds::of(ui, &groups);
    if folds.fixed {
        return;
    }
    let was = folds.progress(ui, id);
    let open = !folds.is_open(ui, id);
    ui.shelf
        .folds
        .insert((folds.scope.clone(), id.clone()), open);
    let mut spring = SpringVal::new(was);
    spring.set(f32::from(u8::from(open)));
    ui.springs.insert(folds.spring_key(id), spring);
    ui.animating = true;
}

/// 「全部展開／全部收合」要做的事：還有收合的就展開；沒有可以收合的列時為 `None`。
pub fn fold_all_opens(ui: &ManagerUiState, groups: &[ShelfGroup]) -> Option<bool> {
    let folds = ShelfFolds::of(ui, groups);
    let mut contents = groups
        .iter()
        .flat_map(|g| &g.contents)
        .filter(|c| c.size.is_some())
        .peekable();
    if folds.fixed || contents.peek().is_none() {
        return None;
    }
    Some(contents.any(|c| !folds.is_open(ui, &c.id)))
}

/// 全部展開或全部收合：一次到位，原本看著的那一列留在原處。
pub fn fold_all(ui: &mut ManagerUiState) {
    let groups = shelf_groups(ui);
    let Some(open) = fold_all_opens(ui, &groups) else {
        return;
    };
    let folds = ShelfFolds::of(ui, &groups);
    keep_place(ui, |ui| {
        for content in groups.iter().flat_map(|g| &g.contents) {
            ui.springs.remove(&folds.spring_key(&content.id));
            let key = (folds.scope.clone(), content.id.clone());
            ui.shelf.folds.insert(key, open);
        }
    });
}

/// 清單的版面。
fn shelf_layout(ui: &ManagerUiState, groups: &[ShelfGroup], width: f32) -> ShelfLayout {
    let folds = ShelfFolds::of(ui, groups);
    let blocks: Vec<Vec<ShelfBlock>> = groups
        .iter()
        .map(|group| {
            let block = |c: &ShelfContent| ShelfBlock {
                size: c.size,
                looks: c.looks.len(),
                open: folds.progress(ui, &c.id),
                detail: c
                    .widget
                    .checked_sub(COMMUNITY_BASE)
                    .and_then(|i| ui.community_heights.1.get(i).copied())
                    .unwrap_or(0.0),
            };
            group.contents.iter().map(block).collect()
        })
        .collect();
    gallery::layout_shelf(&blocks, width, on_more(ui))
}

/// 版面上每一列與每張卡片的 `(識別, 上緣)`，由上到下。
fn anchors(
    groups: &[ShelfGroup],
    layout: &ShelfLayout,
) -> Vec<((ContentId, Option<WidgetLook>), f32)> {
    let mut out = Vec::new();
    for (content, block) in contents_with_layout(groups, layout) {
        out.push(((content.id.clone(), None), block.row.top));
        for ((look, _), tile) in content.looks.iter().zip(&block.tiles) {
            out.push(((content.id.clone(), Some(look.clone())), tile.frame.top));
        }
    }
    out
}

/// 每種內容與它的版面，由上到下。
fn contents_with_layout<'a>(
    groups: &'a [ShelfGroup],
    layout: &'a ShelfLayout,
) -> impl Iterator<Item = (&'a ShelfContent, &'a BlockLayout)> {
    groups
        .iter()
        .flat_map(|g| &g.contents)
        .zip(layout.groups.iter().flat_map(|g| &g.blocks))
}

/// 執行 `change`（換尺寸、全部展開或收合），捲動位置移到原本看著的那一列或那張卡片。
fn keep_place(ui: &mut ManagerUiState, change: impl FnOnce(&mut ManagerUiState)) {
    let view = ui
        .shelf_view
        .filter(|(lead, _)| ui.content_scroll.target > *lead);
    let Some((lead, width)) = view else {
        change(ui);
        return;
    };
    let top = ui.content_scroll.target - lead;
    let measure = |ui: &ManagerUiState| {
        let groups = shelf_groups(ui);
        let layout = shelf_layout(ui, &groups, width);
        (anchors(&groups, &layout), layout.height)
    };
    let (old, old_height) = measure(ui);
    change(ui);
    let (new, height) = measure(ui);
    let max = (compute_max_content_scroll(ui) + height - old_height).max(0.0);
    let next = gallery::keep_in_view(&old, &new, top).unwrap_or(height) + lead;
    ui.content_scroll = SpringVal::new(next.clamp(0.0, max));
}

/// 換整頁共用的尺寸：高度與樣式數跟著變，捲動位置移到原本看著的那一張。
pub fn choose_size(ui: &mut ManagerUiState, size: WidgetSize) {
    keep_place(ui, |ui| ui.shelf.size = size);
}

/// 桌面上每一個相同樣子的尺寸（已啟用、沒有被安全模式暫停）。在 `size` 與別種樣式相同而沒有列出的樣式，
/// 算在排在它前面的那一種。
pub fn placed_sizes(
    ui: &ManagerUiState,
    w: usize,
    size: WidgetSize,
    shown: &WidgetLook,
) -> Vec<WidgetSize> {
    let Some(entry) = ui.widgets.get(w) else {
        return Vec::new();
    };
    let package = &entry.manifest.widget.id;
    let listed_as = |values: &std::collections::BTreeMap<String, String>| {
        let mode = gallery::instance_mode(&entry.manifest, values);
        let style = gallery::instance_style(&entry.manifest, values);
        let mode = mode.as_deref();
        let listed = deskkit_common::widget_look::styles(&entry.manifest, mode, Some(size));
        let mut found = None;
        for (pick, _) in deskkit_common::widget_look::styles(&entry.manifest, mode, None) {
            if listed.iter().any(|(l, _)| *l == pick) {
                found = Some(pick.clone());
            }
            if Some(&pick) == style.as_ref() {
                break;
            }
        }
        WidgetLook {
            mode: mode.map(str::to_string),
            style: found,
        }
    };
    ui.widgets
        .iter()
        .filter(|e| e.enabled && !e.safe_mode_paused && e.manifest.widget.id == *package)
        .filter(|e| listed_as(&e.config_values) == *shown)
        .map(|e| e.selected_size)
        .collect()
}

/// 桌面上的都是同一種尺寸、但不是卡片上的 `shown` 時，回傳那個尺寸：「桌面 N 個」後面要寫出來，
/// 才不會以為放的是眼前這一種。
fn placed_in_other_size(placed: &[WidgetSize], shown: WidgetSize) -> Option<WidgetSize> {
    let first = *placed.first()?;
    (first != shown && placed.iter().all(|size| *size == first)).then_some(first)
}

/// 搜尋欄與尺寸選擇的距離。
const HEADER_CONTROL_GAP: f32 = 12.0;

/// 單一膠囊項目（字型選擇列共用的換列排版）。
pub struct CategoryPillSpec {
    /// 顯示文字
    pub label: String,
    /// 可選 6 DIP 彩色標籤圓點色相角（`None` 不畫或中性）
    pub dot_hue: Option<u16>,
    /// 是否為目前選中狀態
    pub selected: bool,
    /// 命中區識別碼
    pub hit: HitId,
}

/// 計算一組類別膠囊在給定寬度 `max_w` 內的自動換列排版，回傳 `(各膠囊矩形, 總高度)`。
pub fn layout_category_pills(
    dwrite: &windows::Win32::Graphics::DirectWrite::IDWriteFactory,
    pills: &[CategoryPillSpec],
    left: f32,
    top: f32,
    max_w: f32,
) -> (Vec<FocusRect>, f32) {
    let mut rects = Vec::with_capacity(pills.len());
    let mut x = left;
    let mut y = top;
    let right_limit = left + max_w.max(60.0);
    for pill in pills {
        let dot_w = if pill.dot_hue.is_some() { 11.0 } else { 0.0 };
        let weight = if pill.selected { 600 } else { 400 };
        let text_w = measure_ui_text(dwrite, &pill.label, 11.5, weight);
        let w = (text_w + dot_w + 18.0).clamp(44.0, max_w.max(44.0));
        if x > left && x + w > right_limit + 0.5 {
            x = left;
            y += CAT_PILL_H + CAT_PILL_GAP_Y;
        }
        rects.push(FocusRect::new(x, y, x + w, y + CAT_PILL_H));
        x += w + CAT_PILL_GAP_X;
    }
    let total_h = if rects.is_empty() {
        0.0
    } else {
        (y + CAT_PILL_H) - top
    };
    (rects, total_h)
}

/// 「全部展開／全部收合」的文字。
pub const fn fold_all_label(open: bool) -> &'static str {
    if open { "全部展開" } else { "全部收合" }
}

/// 「小工具庫」分頁。回傳內容底端的 Y 座標。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn paint_tab_gallery(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    slide_y: f32,
) -> Result<f32, RenderError> {
    let _ = slide_y;
    let ctx = page.ctx;
    let colors = page.colors;
    let fixed_top = page.top + ui.content_scroll.current;
    let list_clip = fixed_top + SEARCH_OFFSET + SEARCH_H + 10.0;
    ui.list_clip_top = list_clip;
    let list_page = PageCtx {
        ctx: page.ctx,
        gpu: page.gpu,
        stroke: page.stroke,
        colors: page.colors,
        x0: page.x0,
        x1: page.x1,
        top: list_clip + LIST_LEAD - ui.content_scroll.current,
        hovered_row: super::hovered_toggle_rect(ui),
    };
    // SAFETY: 呼叫端確保位於有效繪製階段；裁切區間成對推入與彈出。
    unsafe {
        // 1. 可捲動的清單（裁在搜尋欄下緣）
        ctx.PushAxisAlignedClip(
            &D2D_RECT_F {
                left: page.x0 - 8.0,
                top: list_clip,
                right: page.x1 + 8.0,
                bottom: ui.window_height_dip,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
        let list_res = paint_gallery_list(&list_page, ui, list_clip);
        ui.frame.list = Some(D2D_RECT_F {
            left: page.x0 - 8.0,
            top: list_clip,
            right: page.x1 + 8.0,
            bottom: ui.window_height_dip,
        });
        ctx.PopAxisAlignedClip();
        let list_end = list_res?;

        // 2. 固定的頁首：標題與狀態訊息
        let header_page = PageCtx {
            top: fixed_top,
            ..list_page
        };
        // 選了類別或內容時標題是類別名稱
        let category = active_shelf_category(ui);
        let title = if category.id == ia::SHELF_CATEGORY_ALL {
            SYS_NAV_LABELS[MANAGER_TAB_GALLERY]
        } else {
            category.name.as_str()
        };
        let row = FocusRect::new(
            page.x0,
            fixed_top + SEARCH_OFFSET,
            page.x1,
            fixed_top + SEARCH_OFFSET + SEARCH_H,
        );
        header_page.header(title, 0.0, ui)?;
        // 3. 搜尋欄、全部展開與整頁共用的尺寸
        let sizes_w = size_picker::width(&gallery::SHELF_SIZES);
        let track = FocusRect::new(row.right - sizes_w, row.top, row.right, row.bottom);
        let mut right = track.left - HEADER_CONTROL_GAP;
        if let Some(open) = fold_all_opens(ui, &shelf_groups(ui)) {
            let hit = HitId::ShelfFoldAll;
            let button = page.button_right(
                right,
                row.top,
                row.height(),
                fold_all_label(open),
                ButtonKind::Normal,
                ui.hovered.as_ref() == Some(&hit),
            )?;
            ui.hits.push(HitZone {
                id: hit,
                rect: button,
            });
            right = button.left - HEADER_CONTROL_GAP;
        }
        let field = FocusRect::new(row.left, row.top, right, row.bottom);
        paint_search_field(page, ui, field)?;
        ui.search_rect = Some(field);
        ui.hits.push(HitZone {
            id: HitId::GallerySearch,
            rect: rect(field),
        });
        paint_sizes(page, ui, track)?;

        // 清單捲動後，頁首下緣出現一條分隔線（與 macOS 工具列相同）
        if ui.content_scroll.current > 0.5 {
            let line = solid(ctx, colors.hairline)?;
            ctx.DrawLine(
                Vector2 {
                    X: super::SIDEBAR_WIDTH_DIP + 1.0,
                    Y: list_clip - 0.5,
                },
                Vector2 {
                    X: ui.window_width_dip,
                    Y: list_clip - 0.5,
                },
                &line,
                1.0,
                None,
            );
        }
        Ok(list_end)
    }
}

/// 搜尋欄：圓角底、放大鏡、（離屏預覽時）文字或提示，以及擁有焦點時的強調色外框。
unsafe fn paint_search_field(
    page: &PageCtx<'_>,
    ui: &ManagerUiState,
    field: FocusRect,
) -> Result<(), RenderError> {
    let ctx = page.ctx;
    let colors = page.colors;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect: rect(field),
            radiusX: SEARCH_RADIUS,
            radiusY: SEARCH_RADIUS,
        };
        let hovered = ui.hovered.as_ref() == Some(&HitId::GallerySearch);
        let fill_col = if hovered {
            search_fill_hovered(colors)
        } else {
            search_fill(colors)
        };
        let fill = solid(ctx, fill_col)?;
        ctx.FillRoundedRectangle(&raw const rr, &fill);
        let border = if colors.high_contrast {
            colors.text_primary
        } else {
            colors.hairline
        };
        stroke_inset_rounded(ctx, rect(field), SEARCH_RADIUS, border, 1.0)?;
        if ui.search_focused {
            // 文字欄位擁有焦點時一律顯示外框（macOS 慣例，滑鼠點進去也一樣）；與焦點環同色同不透明度，
            // 對卡片至少 3:1（原本 55% 的柔和外框只有約 2:1）。2 DIP 緊貼欄位外緣，比 3 DIP 輕，
            // 對比度只取決於顏色與不透明度，不受線寬影響
            let ring = field.inflate(SEARCH_RING_WIDTH);
            let ring_color = if colors.high_contrast {
                colors.accent
            } else {
                ColorRgba::new(
                    colors.accent_ui.r,
                    colors.accent_ui.g,
                    colors.accent_ui.b,
                    super::focus_ring::RING_ALPHA,
                )
            };
            stroke_inset_rounded(
                ctx,
                rect(ring),
                SEARCH_RADIUS + SEARCH_RING_WIDTH,
                ring_color,
                SEARCH_RING_WIDTH,
            )?;
        }
        // 放大鏡
        let glyph = solid(ctx, colors.text_secondary)?;
        let cx = field.left + 14.0;
        let cy = f32::midpoint(field.top, field.bottom) - 1.0;
        let lens = circle(Vector2 { X: cx, Y: cy }, 4.6);
        ctx.DrawEllipse(&raw const lens, &glyph, 1.5, None);
        ctx.DrawLine(
            Vector2 {
                X: cx + 3.4,
                Y: cy + 3.4,
            },
            Vector2 {
                X: cx + 6.6,
                Y: cy + 6.6,
            },
            &glyph,
            1.6,
            page.stroke,
        );
        if ui.search_hwnd == 0 {
            // 離屏預覽：沒有原生欄位，自行畫出內容（與原生欄位的字型與位置一致）
            let text_rect = search_text_rect(field, field.height());
            let (text, color) = if ui.gallery_query.is_empty() {
                ("搜尋", colors.text_muted)
            } else {
                (ui.gallery_query.as_str(), colors.text_primary)
            };
            draw_ui_text(
                ctx,
                page.dwrite(),
                text,
                13.0,
                400,
                rect(text_rect),
                color,
                0,
            )?;
        }
    }
    Ok(())
}

/// 清單內容：歡迎說明、空狀態、找不到結果的說明與每種內容。回傳內容底端的 Y 座標。
unsafe fn paint_gallery_list(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    list_clip: f32,
) -> Result<f32, RenderError> {
    let mut y = page.top;
    let searching = searching(ui);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if !searching && !on_more(ui) && chosen_content(ui).is_none() {
            // 暫時取出提示（不複製字串）：收合動畫結束時不放回
            if let Some(notice) = ui.recovery_notice.take() {
                let painted = paint_recovery_card(page, ui, &notice, y);
                if !matches!(painted, Ok((_, false))) {
                    ui.recovery_notice = Some(notice);
                }
                y = painted?.0;
            }
            // 已經在復原說明：不再疊一張歡迎說明（兩張資訊卡片會把內容推得太遠）
            let recovered = matches!(
                ui.recovery_notice,
                Some(super::ManagerRecoveryNotice::Recovered { .. })
            );
            if ui.show_welcome && !recovered {
                y = paint_welcome_card(page, ui, y)? + GROUP_GAP;
            }
            if no_widget_enabled(&ui.widgets) {
                y = paint_empty_state_card(page, y)? + GROUP_GAP;
            }
        }
        let groups = shelf_groups(ui);
        // 社群還沒有清單可列時的說明；搜尋結果裡不出現
        let invite = on_more(ui) && !searching && ui.community.card.is_some();
        if on_more(ui) && ui.community.notice.is_some() {
            y = community::paint_notice_bar(page, ui, y)? + 16.0;
        }
        if groups.is_empty() && !invite {
            return paint_no_results(page, ui, y, searching);
        }
        if on_more(ui) {
            community::measure_details(page, ui);
        }
        let width = page.x1 - page.x0;
        ui.shelf_view = Some((y + ui.content_scroll.current - list_clip, width));
        let layout = shelf_layout(ui, &groups, width);
        let folds = ShelfFolds::of(ui, &groups);
        let mut community_noted = false;
        for (n, (group, place)) in groups.iter().zip(&layout.groups).enumerate() {
            if let Some(top) = place.heading {
                let at = (y + top, list_clip);
                paint_group_heading(page, ui, group, at, &mut community_noted)?;
                if n == 0 && !on_more(ui) {
                    paint_size_name(page, ui, y + top)?;
                }
            }
            let card = offset(place.card, page.x0, y);
            if in_view(ui, card, list_clip) && !culled(&rect(card)) {
                draw_group_card(page.ctx, rect(card), page.colors)?;
            }
        }
        let mut cells = Vec::new();
        for (content, block) in contents_with_layout(&groups, &layout) {
            let row = ShelfRow {
                content,
                frame: offset(block.frame, page.x0, y),
                row: offset(block.row, page.x0, y),
                open: folds.progress(ui, &content.id),
                fixed: folds.fixed,
            };
            let Some(size) = content.size else {
                paint_notice(page, ui, content.widget, row.row, list_clip)?;
                continue;
            };
            paint_row(page, ui, &row, block, size, y, list_clip)?;
            if let Some(area) = block.detail {
                let area = offset(area, page.x0, y);
                paint_community_detail(page, ui, &row, area, list_clip)?;
            }
            for ((look, name), tile) in content.looks.iter().zip(&block.tiles) {
                cells.push(ShelfCell {
                    content,
                    look,
                    name,
                    size,
                    tile: offset_tile(tile, page.x0, y),
                    limit: row.frame.bottom,
                    open: row.open,
                });
            }
        }
        let separators = layout.groups.iter().flat_map(|group| {
            let rows = group.blocks.iter().skip(1);
            rows.map(|block| block.row.top)
        });
        for top in separators {
            paint_separator(page, y + top)?;
        }
        paint_cells(page, ui, &cells, list_clip)?;
        y += layout.height;
        if invite {
            let top = if groups.is_empty() { y } else { y + GROUP_GAP };
            y = paint_invite(page, ui, top, list_clip)?;
        } else if on_more(ui) && !ui.community.widgets.is_empty() {
            y = community::paint_footer(page, ui, y + 16.0)?;
        }
        Ok(y)
    }
}

/// 社群還沒有清單可列時的那一段：標題與說明卡片。回傳底端的 Y 座標。
unsafe fn paint_invite(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
    list_clip: f32,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        paint_heading(page, ui, (MORE_COMMUNITY, None), y, list_clip)?;
        let note = ui.community.note.clone();
        paint_more_note(page, ui, (MORE_COMMUNITY, None, &note), y, list_clip)?;
        community::paint_card(page, ui, y + gallery::HEADING_H + 8.0)
    }
}

/// 「更多小工具」裡隨 DeskKit 提供的那一段。
const MORE_OFFICIAL: &str = "DeskKit 官方";

/// 其他使用者做的小工具；後面接類別名稱。
const MORE_COMMUNITY: &str = "社群";

/// 「更多小工具」各段標題後面的一句說明；社群的只寫一次（`noted`）。
fn more_note(ui: &ManagerUiState, heading: &str, noted: &mut bool) -> String {
    if heading == MORE_OFFICIAL {
        "隨 DeskKit 提供，不用下載".to_string()
    } else if std::mem::replace(noted, true) {
        String::new()
    } else {
        ui.community.note.clone()
    }
}

/// 展開的社群小工具：樣式下面的權限與資訊。
unsafe fn paint_community_detail(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    row: &ShelfRow<'_>,
    area: FocusRect,
    list_clip: f32,
) -> Result<(), RenderError> {
    let w = row.content.widget;
    let Some(widget) = ui.community_widget(w) else {
        return Ok(());
    };
    if in_view(ui, area, list_clip) && !culled(&rect(area)) && area.top < row.frame.bottom {
        // SAFETY: 呼叫端確保位於有效繪製階段；裁切區間成對推入與彈出。
        unsafe {
            if row.open >= 0.999 {
                community::paint_detail(page, ui, w, &widget, area)?;
            } else {
                let clip = FocusRect::new(page.x0, area.top, page.x1, row.frame.bottom);
                page.ctx
                    .PushAxisAlignedClip(&rect(clip), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                let drawn = with_opacity(page, clip, row.open, || {
                    community::paint_detail(page, ui, w, &widget, area)
                });
                page.ctx.PopAxisAlignedClip();
                drawn?;
            }
        }
    }
    // 收合途中的不接受點擊
    if row.open > 0.5 {
        community::detail_zones(page, ui, w, &widget, area);
    }
    Ok(())
}

/// 「更多小工具」的段落標題後面接一句灰色的說明（標題已由 [`paint_heading`] 畫好）。
unsafe fn paint_more_note(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    (heading, hue, text): (&str, Option<u16>, &str),
    top: f32,
    list_clip: f32,
) -> Result<(), RenderError> {
    if let Some(zone) = ui.info_zones.last_mut() {
        zone.help = text.to_string();
    }
    let left = heading_right(page, heading, hue) + 8.0;
    let note = FocusRect::new(left, top, page.x1, top + gallery::HEADING_H);
    if text.is_empty() || !in_view(ui, note, list_clip) {
        return Ok(());
    }
    let color = page.colors.text_muted;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            text,
            12.0,
            400,
            rect(note),
            color,
            0,
        )
    }
}

/// 名稱後面小標記的顏色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagTone {
    /// 灰色
    Quiet,
    /// 「新」：強調色
    Fresh,
    /// 「已停用」：橘色
    Caution,
}

/// 名稱後面的小標記。回傳它的右緣。
unsafe fn draw_state_tag(
    page: &PageCtx<'_>,
    label: &str,
    tone: TagTone,
    left: f32,
    row: D2D_RECT_F,
) -> Result<f32, RenderError> {
    let (text, height, _) = SAMPLE_TAG;
    let width = measure_ui_text(page.dwrite(), label, text, 500).ceil() + 14.0;
    let top = f32::midpoint(row.top, row.bottom) - height * 0.5;
    let bounds = FocusRect::new(left, top, left + width, top + height);
    let radius = height * 0.5;
    let colors = page.colors;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if colors.high_contrast {
            stroke_inset_rounded(page.ctx, rect(bounds), radius, colors.text_primary, 1.0)?;
        } else {
            let tinted = |c: ColorRgba| ColorRgba::new(c.r, c.g, c.b, 0.16);
            let fill = match tone {
                TagTone::Fresh => tinted(colors.accent_ui),
                TagTone::Caution => tinted(community::caution_color(colors)),
                TagTone::Quiet => neutral_fill(colors, 0.07),
            };
            let shape = D2D1_ROUNDED_RECT {
                rect: rect(bounds),
                radiusX: radius,
                radiusY: radius,
            };
            page.ctx
                .FillRoundedRectangle(&raw const shape, &solid(page.ctx, fill)?);
        }
        let color = match tone {
            TagTone::Fresh if !colors.high_contrast => colors.link_text,
            TagTone::Caution => community::caution_color(colors),
            _ => colors.text_secondary,
        };
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            label,
            text,
            500,
            rect(bounds),
            color,
            1,
        )?;
    }
    Ok(bounds.right)
}

/// 兩列之間的細線，從文字左緣開始。
unsafe fn paint_separator(page: &PageCtx<'_>, y: f32) -> Result<(), RenderError> {
    let left = page.x0 + gallery::ROW_PAD + ROW_ICON + ROW_ICON_GAP;
    let line = D2D_RECT_F {
        left,
        top: y - 0.5,
        right: page.x1,
        bottom: y + 0.5,
    };
    if culled(&line) {
        return Ok(());
    }
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let brush = solid(page.ctx, page.colors.hairline)?;
        page.ctx.FillRectangle(&raw const line, &brush);
    }
    Ok(())
}

/// 看得見嗎（清單可視範圍，不含局部重畫的裁切）？
fn in_view(ui: &ManagerUiState, r: FocusRect, list_clip: f32) -> bool {
    r.bottom >= list_clip && r.top <= ui.window_height_dip
}

/// 沒有任何區塊：搜尋沒有結果、類別裡沒有小工具，或根本沒有安裝任何小工具。
unsafe fn paint_no_results(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
    searching: bool,
) -> Result<f32, RenderError> {
    let category = active_shelf_category(ui);
    let (title, caption) = if searching {
        (
            format!("找不到符合「{}」的小工具", ui.gallery_query.trim()),
            "請試試其他名稱；按 Esc 清除搜尋。",
        )
    } else if category.id == ia::SHELF_MORE {
        (
            "官方小工具都已經安裝".to_string(),
            "解除安裝過的小工具會出現在這裡，可以隨時裝回來。",
        )
    } else if category.id != ia::SHELF_CATEGORY_ALL {
        (
            format!("「{}」裡還沒有小工具", category.name),
            "安裝屬於這個類別的小工具後，會出現在這裡。",
        )
    } else {
        (
            "尚未安裝任何小工具".to_string(),
            "從側邊欄的「更多小工具」安裝官方小工具，或到「系統」安裝小工具套件。",
        )
    };
    let top = y + 40.0;
    let title_rect = FocusRect::new(page.x0, top, page.x1, top + 22.0);
    let caption_rect = FocusRect::new(page.x0, top + 24.0, page.x1, top + 42.0);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &title,
            15.0,
            600,
            rect(title_rect),
            page.colors.text_secondary,
            1,
        )?;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            caption,
            12.0,
            400,
            rect(caption_rect),
            page.colors.text_muted,
            1,
        )?;
    }
    // 搜尋結果改變時螢幕閱讀器主動朗讀
    ui.info_zones.push(InfoZone {
        key: "gallery:empty".to_string(),
        name: title,
        help: caption.to_string(),
        rect: title_rect,
        live: true,
    });
    Ok(top + 60.0)
}

/// 展示架上一種內容的一列（座標為視窗座標）。
struct ShelfRow<'a> {
    content: &'a ShelfContent,
    /// 列與目前露出的樣式
    frame: FocusRect,
    row: FocusRect,
    /// 展開的程度
    open: f32,
    /// 只列出這一種內容：不能收合
    fixed: bool,
}

/// 展開後的一張卡片這一幀要畫的內容（座標為視窗座標）。
struct ShelfCell<'a> {
    content: &'a ShelfContent,
    look: &'a WidgetLook,
    /// 樣式名稱（沒有樣式可選時是空的）
    name: &'a str,
    size: WidgetSize,
    tile: ShelfTile,
    /// 動畫途中只露出到這裡
    limit: f32,
    /// 所在的列展開的程度
    open: f32,
}

/// 清單座標換算成視窗座標。
fn offset(r: FocusRect, dx: f32, dy: f32) -> FocusRect {
    FocusRect::new(r.left + dx, r.top + dy, r.right + dx, r.bottom + dy)
}

fn offset_tile(tile: &ShelfTile, dx: f32, dy: f32) -> ShelfTile {
    ShelfTile {
        frame: offset(tile.frame, dx, dy),
        picture: offset(tile.picture, dx, dy),
        scale: tile.scale,
        title: offset(tile.title, dx, dy),
        action: offset(tile.action, dx, dy),
    }
}

/// 列上圖示的大小與它到文字的距離。
const ROW_ICON: f32 = 28.0;
const ROW_ICON_GAP: f32 = 11.0;

/// 登記一張看得到或快要看到的縮圖；再遠的不要（不佔記憶體，也不跑沙盒）。
fn want_thumbnail(
    ui: &mut ManagerUiState,
    (widget, size, shown): (usize, WidgetSize, &WidgetLook),
    picture: FocusRect,
    live: bool,
    list_clip: f32,
) {
    let view = ui.window_height_dip - list_clip;
    let far = view * WANT_VIEWPORTS;
    if picture.bottom < list_clip - far || picture.top > ui.window_height_dip + far {
        return;
    }
    let Some(key) = thumb_key(ui, widget, size, shown) else {
        return;
    };
    let bottom = ui.window_height_dip;
    ui.thumb_wants.push(ThumbWant {
        key,
        widget,
        size,
        shown: shown.clone(),
        priority: gallery::thumb_priority(picture.top, picture.bottom, list_clip, bottom),
        center: f32::midpoint(picture.top, picture.bottom),
        live,
    });
}

/// 縮圖最遠備到離可視範圍幾個視窗高。
const WANT_VIEWPORTS: f32 = 1.5;

/// 以不透明度 `alpha` 畫 `body`；`clip` 是它的範圍。
unsafe fn with_opacity(
    page: &PageCtx<'_>,
    clip: FocusRect,
    alpha: f32,
    body: impl FnOnce() -> Result<(), RenderError>,
) -> Result<(), RenderError> {
    if alpha >= 0.999 {
        return body();
    }
    if alpha <= 0.001 {
        return Ok(());
    }
    let layer = D2D1_LAYER_PARAMETERS1 {
        contentBounds: rect(clip),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity: alpha,
        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
        ..Default::default()
    };
    // SAFETY: 呼叫端確保位於有效繪製階段；圖層成對推入與彈出，參數在呼叫期間有效。
    unsafe {
        page.ctx.PushLayer(&raw const layer, None);
        let drawn = body();
        page.ctx.PopLayer();
        drawn
    }
}

/// 一種內容的一列：圖示、名稱、一句說明，右邊是小預覽與「N 種 ›」。只有一種樣子的內容沒有箭頭，
/// 直接放「+ 加入」。
#[allow(clippy::too_many_lines)]
unsafe fn paint_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    row: &ShelfRow<'_>,
    block: &BlockLayout,
    size: WidgetSize,
    list_top: f32,
    list_clip: f32,
) -> Result<(), RenderError> {
    let (w, content) = (row.content.widget, row.content);
    let bounds = row.row;
    let colors = page.colors;
    let hit = HitId::ShelfFold(w, content.id.mode.clone());
    let single = content.single();
    let closed = 1.0 - row.open;
    // 「更多小工具」：「安裝」固定在預覽與「N 種」之間，預覽往左讓出它的位置，放不下的不畫
    let removed = ui.more(w).map(|more| more.removed);
    let community = ui.community_widget(w);
    let shift = match (&community, removed) {
        (Some(_), _) => community::ROW_SLOT,
        (None, Some(_)) => INSTALL_SLOT,
        (None, None) => 0.0,
    };
    let text_min = bounds.left + gallery::ROW_PAD + gallery::ROW_TEXT_MIN_W;
    let previews: Vec<FocusRect> = block
        .previews
        .iter()
        .map(|r| offset(*r, page.x0 - shift, list_top))
        .filter(|r| removed.is_none() || r.left >= text_min)
        .collect();
    if closed > 0.0 {
        for ((look, _), place) in content.looks.iter().zip(&previews) {
            want_thumbnail(ui, (w, size, look), *place, false, list_clip);
        }
    }
    let tail = FocusRect::new(
        bounds.right - gallery::ROW_PAD - gallery::ROW_TAIL_W,
        bounds.top,
        bounds.right - gallery::ROW_PAD,
        bounds.bottom,
    );
    // 只有一種樣子：收合時就能加入
    let paused = ui
        .widgets
        .get(w)
        .is_some_and(|e| e.enabled && e.safe_mode_paused);
    let add = content
        .looks
        .first()
        .filter(|_| single && removed.is_none() && row.open < 0.5);
    // 社群的按鈕依狀態換文字，位置不變；旁邊的文字往左接
    let install_button = match &community {
        Some(widget) => widget.state.button(),
        None => removed.map(|_| RowButton::Label(INSTALL_LABEL)),
    };
    let install = install_button.map(|button| {
        let top = f32::midpoint(bounds.top, bounds.bottom) - 12.0;
        let right = tail.left + 4.0;
        let width = match button {
            RowButton::Label(label) | RowButton::Busy(label) => add_button_width(page, label),
            RowButton::Ring(_) => 24.0,
        };
        (
            button,
            FocusRect::new(right - width, top, right, top + 24.0),
        )
    });
    let beside = community
        .as_ref()
        .and_then(|widget| widget.state.beside())
        .map(|text| {
            let right = install.map_or(tail.left + 4.0, |(_, place)| place.left - 8.0);
            let width = measure_ui_text(page.dwrite(), &text, 12.0, 400).ceil() + 2.0;
            let place = FocusRect::new(right - width, bounds.top, right, bounds.bottom);
            (text, place)
        });
    // 右邊這一組最左邊的位置：展開後說明文字可以用到這裡
    let tail_group = beside
        .as_ref()
        .map(|(_, place)| *place)
        .or(install.map(|(_, place)| place));
    let button = add.map(|(look, _)| {
        let (label, hit) = add_button(w, look, size, paused);
        let width = add_button_width(page, label);
        let top = f32::midpoint(bounds.top, bounds.bottom) - 12.0;
        let place = FocusRect::new(tail.right - width, top, tail.right, top + 24.0);
        (label, hit, place)
    });
    // 搜尋樣式名稱時：展開後可以把其他樣式也列出來
    let others = others_label(ui, &content.id)
        .filter(|_| row.open > 0.5)
        .map(|label| {
            let width = add_button_width(page, &label);
            let top = f32::midpoint(bounds.top, bounds.bottom) - 12.0;
            let place = FocusRect::new(tail.left - width, top, tail.left, top + 24.0);
            (label, HitId::ShelfOthers(w, content.id.mode.clone()), place)
        });
    let visible = in_view(ui, bounds, list_clip);
    if visible && closed > 0.001 {
        // 每次都登記，不論這次重畫有沒有碰到這一列：縮圖晚點才到時要知道重畫哪裡。
        // 範圍是整列，名稱旁的「示意」也會跟著更新
        for ((look, _), place) in content.looks.iter().zip(&previews) {
            if let Some(key) = thumb_key(ui, w, size, look) {
                let card = CardFrame::new(key, None, w, rect(bounds), rect(*place));
                ui.frame.cards.push(card);
            }
        }
    }
    if visible && !culled(&rect(bounds)) {
        let hovered = !row.fixed && ui.hovered.as_ref() == Some(&hit);
        // SAFETY: 呼叫端確保位於有效繪製階段。
        unsafe {
            if hovered {
                let r = D2D1_ROUNDED_RECT {
                    rect: rect(bounds.inflate(-4.0)),
                    radiusX: ROW_HOVER_RADIUS,
                    radiusY: ROW_HOVER_RADIUS,
                };
                let fill = solid(page.ctx, neutral_fill(colors, 0.05))?;
                page.ctx.FillRoundedRectangle(&raw const r, &fill);
            }
            let middle = f32::midpoint(bounds.top, bounds.bottom);
            let icon = FocusRect::new(
                bounds.left + gallery::ROW_PAD,
                middle - ROW_ICON * 0.5,
                bounds.left + gallery::ROW_PAD + ROW_ICON,
                middle + ROW_ICON * 0.5,
            );
            let glyph = instances::content_icon(&content.id.package, content.id.mode.as_deref());
            draw_icon_badge(
                page.ctx,
                page.gpu,
                page.stroke,
                glyph,
                rect(icon),
                colors,
                false,
            )?;
            // 展開後小預覽淡出，說明可以用到整列的寬度
            let text_right = if let Some((_, _, place)) = &others {
                place.left
            } else if let Some(place) = tail_group.filter(|_| row.open > 0.5 || previews.is_empty())
            {
                place.left
            } else if row.open > 0.5 {
                tail.left
            } else {
                previews.first().map_or(tail.left, |r| r.left)
            } - 12.0;
            let text = D2D_RECT_F {
                left: icon.right + ROW_ICON_GAP,
                top: middle - 18.0,
                right: text_right,
                bottom: middle,
            };
            let dwrite = page.dwrite();
            draw_ui_text(
                page.ctx,
                dwrite,
                &content.name,
                13.0,
                600,
                text,
                colors.text_primary,
                0,
            )?;
            // 名稱右邊依序是標記、實際的尺寸與「示意」
            let mut after = text.left + measure_ui_text(dwrite, &content.name, 13.0, 600);
            if let Some(widget) = &community {
                if let Some(label) = widget.state.tag() {
                    let tone = match widget.state {
                        super::CommunityState::Disabled { .. } => TagTone::Caution,
                        _ => TagTone::Quiet,
                    };
                    after = draw_state_tag(page, label, tone, after + 8.0, text)?;
                }
            } else if ui.community.installed.contains(&content.id.package) {
                let label = community::LIBRARY_TAG;
                after = draw_state_tag(page, label, TagTone::Quiet, after + 8.0, text)?;
            } else if let Some(removed) = removed {
                let (label, tone) = if removed {
                    ("解除安裝過", TagTone::Quiet)
                } else {
                    ("新", TagTone::Fresh)
                };
                after = draw_state_tag(page, label, tone, after + 8.0, text)?;
            }
            if let Some(entry) = ui.entry(w)
                && gallery::nearest_size(&entry.manifest.widget.sizes, ui.shelf.size)
                    != Some(ui.shelf.size)
            {
                // 不支援整頁共用的尺寸：寫出實際的尺寸
                let left = after + 8.0;
                let label = instances::size_short(size);
                after = left + measure_ui_text(dwrite, label, 12.0, 400);
                let place = D2D_RECT_F { left, ..text };
                draw_ui_text(
                    page.ctx,
                    dwrite,
                    label,
                    12.0,
                    400,
                    place,
                    colors.text_secondary,
                    0,
                )?;
            }
            let caption = D2D_RECT_F {
                top: middle + 0.5,
                bottom: middle + 17.0,
                ..text
            };
            // 沒有安裝成功或被停用時，原因取代說明
            let trouble = community.as_ref().and_then(|w| w.state.trouble());
            let (line, color) = match trouble {
                Some((reason, true)) => (reason, colors.danger_text),
                Some((reason, false)) => (reason, colors.text_secondary),
                None => (content.caption.as_str(), colors.text_secondary),
            };
            draw_ui_text(page.ctx, dwrite, line, 11.5, 400, caption, color, 0)?;
            if let Some((label, hit, place)) = &others {
                let lit = ui.hovered.as_ref() == Some(hit);
                draw_add_button(page, label, *place, lit)?;
            }
            if let Some((button, place)) = install {
                let lit = ui.hovered.as_ref() == Some(&HitId::ShelfInstall(w));
                match button {
                    RowButton::Label(label) => draw_add_button(page, label, place, lit)?,
                    RowButton::Busy(label) => {
                        let color = colors.text_secondary;
                        draw_ui_text(page.ctx, dwrite, label, 12.0, 500, rect(place), color, 1)?;
                    }
                    RowButton::Ring(percent) => {
                        community::paint_ring(page, place, percent, lit)?;
                    }
                }
            }
            if let Some((label, place)) = &beside {
                let asks = community.as_ref().is_some_and(|widget| {
                    matches!(widget.state, super::CommunityState::UpdateAsks { .. })
                });
                let color = if asks {
                    community::caution_color(colors)
                } else {
                    colors.text_secondary
                };
                draw_ui_text(page.ctx, dwrite, label, 12.0, 400, rect(*place), color, 2)?;
            }
            if let Some((label, hit, place)) = &button {
                let lit = ui.hovered.as_ref() == Some(hit);
                draw_add_button(page, label, *place, lit)?;
            } else if !single {
                let shift = if row.fixed { 0.0 } else { 18.0 };
                let count = D2D_RECT_F {
                    right: tail.right - shift,
                    ..rect(tail)
                };
                let text = format!("{} 種", content.looks.len());
                draw_ui_text(
                    page.ctx,
                    dwrite,
                    &text,
                    12.0,
                    400,
                    count,
                    colors.text_secondary,
                    2,
                )?;
                if !row.fixed {
                    draw_chevron(page, (tail.right - 4.0, middle), row.open)?;
                }
            }
            let mut sample = false;
            let theme = ui.theme;
            for ((look, _), place) in content.looks.iter().zip(&previews) {
                let Some(key) = thumb_key(ui, w, size, look).filter(|_| closed > 0.001) else {
                    continue;
                };
                sample |= key_is_sample(ui, &key);
                with_opacity(page, place.inflate(6.0), closed, || {
                    draw_thumbnail(page, ui, &key, *place, block.preview_scale, None)?;
                    lift_preview(page, theme, *place, block.preview_scale)
                })?;
            }
            if sample && row.open < 0.5 {
                // 小預覽是示意內容：標在名稱旁
                draw_sample_tag(page, after + SAMPLE_TAG.2, text)?;
            }
        }
    }
    if visible {
        ui.frame.rows.push(RowFrame {
            widget: w,
            mode: content.id.mode.clone(),
            reach: rect(bounds),
        });
    }
    if !row.fixed {
        ui.hits.push(HitZone {
            id: hit,
            rect: rect(bounds),
        });
    }
    if let Some((_, id, place)) = button {
        ui.hits.push(HitZone {
            id,
            rect: rect(place),
        });
    }
    if let Some((_, place)) = install {
        ui.hits.push(HitZone {
            id: HitId::ShelfInstall(w),
            rect: rect(place),
        });
    }
    if let Some((_, id, place)) = others {
        ui.hits.push(HitZone {
            id,
            rect: rect(place),
        });
    }
    Ok(())
}

/// 「更多小工具」的「安裝」，以及預覽要讓給它的寬度。
const INSTALL_LABEL: &str = "安裝";
const INSTALL_SLOT: f32 = 58.0;

/// 滑過一列時底色的圓角。
const ROW_HOVER_RADIUS: f32 = 8.0;

/// 小預覽浮起的底色與邊線（文字色的不透明度）：深色的卡片底與清單底幾乎同色，縮小後也看不見原本的
/// 邊線；淺色的卡片本來就分得出來，只補邊線。
const fn preview_lift(theme: ThemeMode) -> (f32, f32) {
    match theme {
        ThemeMode::HighContrast => (0.0, 0.0),
        ThemeMode::Light => (0.0, 0.10),
        _ => (0.055, 0.14),
    }
}

/// 讓列上的小預覽一眼就看得出是一張張的卡片。
unsafe fn lift_preview(
    page: &PageCtx<'_>,
    theme: ThemeMode,
    place: FocusRect,
    scale: f32,
) -> Result<(), RenderError> {
    let (surface, edge) = preview_lift(theme);
    if edge <= 0.0 {
        return Ok(());
    }
    let radius = CARD_CORNER_RADIUS_DIP * scale;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if surface > 0.0 {
            let shape = D2D1_ROUNDED_RECT {
                rect: rect(place),
                radiusX: radius,
                radiusY: radius,
            };
            let fill = solid(page.ctx, neutral_fill(page.colors, surface))?;
            page.ctx.FillRoundedRectangle(&raw const shape, &fill);
        }
        let line = neutral_fill(page.colors, edge);
        stroke_inset_rounded(page.ctx, rect(place), radius, line, 1.0)
    }
}

/// 收合箭頭：收合時朝右，展開時轉成朝下。
unsafe fn draw_chevron(
    page: &PageCtx<'_>,
    (cx, cy): (f32, f32),
    open: f32,
) -> Result<(), RenderError> {
    let (sin, cos) = (open * std::f32::consts::FRAC_PI_2).sin_cos();
    let at = |x: f32, y: f32| Vector2 {
        X: cx + x * cos - y * sin,
        Y: cy + x * sin + y * cos,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let brush = solid(page.ctx, page.colors.text_secondary)?;
        for end in [-4.0, 4.0] {
            page.ctx
                .DrawLine(at(-2.0, end), at(2.0, 0.0), &brush, 1.5, page.stroke);
        }
    }
    Ok(())
}

/// 頁首的尺寸選擇與滑過形狀時的名稱。
unsafe fn paint_sizes(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    track: FocusRect,
) -> Result<(), RenderError> {
    let size = ui.shelf.size;
    let sizes = size_picker::layout(track, &gallery::SHELF_SIZES, size);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        size_picker::paint(
            page,
            ui,
            &sizes,
            size,
            HitId::ShelfSizeLevel,
            HitId::ShelfSize,
        )?;
        paint_size_tip(page, ui, &sizes)
    }
}

/// 一類的標題，後面寫有幾項；「更多小工具」改寫來源的說明，社群的只寫在第一段。
unsafe fn paint_group_heading(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    group: &ShelfGroup,
    (top, list_clip): (f32, f32),
    community_noted: &mut bool,
) -> Result<(), RenderError> {
    let label = (group.name.as_str(), group.hue);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        paint_heading(page, ui, label, top, list_clip)?;
        if on_more(ui) {
            let note = more_note(ui, &group.name, community_noted);
            let label = (label.0, label.1, note.as_str());
            paint_more_note(page, ui, label, top, list_clip)
        } else {
            paint_heading_count(page, ui, label, group.contents.len(), top)
        }
    }
}

/// 類別標題的字級。
const HEADING_SIZE: f32 = 15.0;
/// 標題前圓點的直徑與後面的距離。
const HEADING_DOT: (f32, f32) = (9.0, 8.0);

/// 標題文字的左緣：有識別色時讓出圓點的位置。
fn heading_left(page: &PageCtx<'_>, hue: Option<u16>) -> f32 {
    page.x0 + 2.0 + hue.map_or(0.0, |_| HEADING_DOT.0 + HEADING_DOT.1)
}

fn heading_right(page: &PageCtx<'_>, name: &str, hue: Option<u16>) -> f32 {
    heading_left(page, hue) + measure_ui_text(page.dwrite(), name, HEADING_SIZE, 600)
}

/// 標題後面的「N 種」。
unsafe fn paint_heading_count(
    page: &PageCtx<'_>,
    ui: &ManagerUiState,
    (name, hue): (&str, Option<u16>),
    count: usize,
    top: f32,
) -> Result<(), RenderError> {
    let left = heading_right(page, name, hue) + 8.0;
    let area = FocusRect::new(left, top, page.x1, top + gallery::HEADING_H);
    if !in_view(ui, area, ui.list_clip_top) || count < 2 {
        return Ok(());
    }
    let color = page.colors.text_muted;
    let text = format!("{count} 項");
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &text,
            12.0,
            400,
            rect(area),
            color,
            0,
        )
    }
}

/// 第一個類別標題的右端、尺寸選擇的正下方：寫出選了哪一種尺寸，看得出上面的選擇是在選什麼。
unsafe fn paint_size_name(
    page: &PageCtx<'_>,
    ui: &ManagerUiState,
    top: f32,
) -> Result<(), RenderError> {
    let area = FocusRect::new(page.x1 - 200.0, top, page.x1, top + gallery::HEADING_H);
    if !in_view(ui, area, ui.list_clip_top) {
        return Ok(());
    }
    let text = format!("卡片尺寸：{}", gallery::size_name(ui.shelf.size));
    let color = page.colors.text_muted;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &text,
            12.0,
            400,
            rect(area),
            color,
            2,
        )
    }
}

/// 類別標題：識別色圓點與名稱，與卡片左緣對齊。
unsafe fn paint_heading(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    (name, hue): (&str, Option<u16>),
    top: f32,
    list_clip: f32,
) -> Result<(), RenderError> {
    let bounds = FocusRect::new(page.x0 + 2.0, top, page.x1, top + gallery::HEADING_H);
    ui.info_zones.push(InfoZone {
        key: format!("shelf:heading:{name}"),
        name: name.to_string(),
        help: String::new(),
        rect: bounds,
        live: false,
    });
    if bounds.bottom < list_clip || bounds.top > ui.window_height_dip {
        return Ok(());
    }
    let left = heading_left(page, hue);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if let Some(hue) = hue {
            let color = if page.colors.high_contrast {
                page.colors.accent
            } else {
                super::hsl_to_rgba(f32::from(hue), 0.78, 0.56, 1.0)
            };
            let r = HEADING_DOT.0 * 0.5;
            let center = Vector2 {
                X: bounds.left + r,
                Y: f32::midpoint(bounds.top, bounds.bottom),
            };
            let dot = circle(center, r);
            page.ctx
                .FillEllipse(&raw const dot, &solid(page.ctx, color)?);
        }
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            name,
            HEADING_SIZE,
            600,
            rect(FocusRect { left, ..bounds }),
            page.colors.text_primary,
            0,
        )
    }
}

/// 尺寸圖示沒有文字：指著（或鍵盤焦點在）哪一個，就在下面寫出它的名稱。
pub fn size_tip(ui: &ManagerUiState) -> Option<WidgetSize> {
    if ui.active_tab != MANAGER_TAB_GALLERY {
        return None;
    }
    gallery::SHELF_SIZES.into_iter().find(|size| {
        let hit = HitId::ShelfSize(*size);
        ui.hovered.as_ref() == Some(&hit)
            || (ui.focus.visible
                && ui.focus.current.as_deref() == Some(super::a11y::hit_key(&hit).as_str()))
    })
}

unsafe fn paint_size_tip(
    page: &PageCtx<'_>,
    ui: &ManagerUiState,
    sizes: &size_picker::Layout,
) -> Result<(), RenderError> {
    let Some((size, seg)) =
        size_tip(ui).and_then(|size| sizes.shapes.iter().find(|(shape, _)| *shape == size))
    else {
        return Ok(());
    };
    let center = f32::midpoint(seg.left, seg.right);
    let text = gallery::size_name(*size);
    let width = measure_ui_text(page.dwrite(), text, 12.0, 400).ceil() + 22.0;
    // 靠右的尺寸：說明不超出頁面
    let left = (center - width * 0.5).min(page.x1 - width);
    let top = seg.bottom + 6.0;
    let bounds = FocusRect::new(left, top, left + width, top + 26.0);
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe { instances::paint_tip_bubble(page.ctx, page.gpu, page.colors, text, rect(bounds)) }
}

/// 展開的樣式：先畫小工具的畫面（傾斜中的最後畫），名稱與「加入」疊在最上面，永遠平放且不被投影蓋住。
unsafe fn paint_cells(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    cells: &[ShelfCell<'_>],
    list_clip: f32,
) -> Result<(), RenderError> {
    let shown = |ui: &ManagerUiState, cell: &ShelfCell<'_>| {
        cell.open > 0.001
            && in_view(ui, cell.tile.frame, list_clip)
            && cell.tile.frame.top < cell.limit
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let mut pictures = Vec::new();
        for cell in cells {
            want_thumbnail(
                ui,
                (cell.content.widget, cell.size, cell.look),
                cell.tile.picture,
                true,
                list_clip,
            );
            if !shown(ui, cell) {
                continue;
            }
            let id = ui.shelf_card_id(cell.content.widget, cell.look, cell.size);
            let layer = id
                .as_ref()
                .map_or(0, |id| ui.shelf_tilt.deck.paint_layer(id));
            pictures.push((layer, id, cell));
        }
        pictures.sort_by_key(|(layer, ..)| *layer);
        for (_, id, cell) in pictures {
            let widget = cell.content.widget;
            let Some(key) = thumb_key(ui, widget, cell.size, cell.look) else {
                continue;
            };
            let tile = &cell.tile;
            let (frame, picture) = (rect(tile.frame), rect(tile.picture));
            let card = CardFrame::new(key.clone(), id.clone(), widget, frame, picture);
            let skip = culled(&card.reach);
            ui.frame.cards.push(card);
            if skip {
                continue;
            }
            clip_unfolding(page, cell, || {
                draw_thumbnail(page, ui, &key, tile.picture, tile.scale, id.as_ref())
            })?;
        }
        for cell in cells {
            let visible = shown(ui, cell);
            paint_cell_labels(page, ui, cell, visible)?;
        }
    }
    Ok(())
}

/// 展開或收合途中：樣式淡入淡出，而且只露出到列的下緣。停著時直接畫。
unsafe fn clip_unfolding(
    page: &PageCtx<'_>,
    cell: &ShelfCell<'_>,
    body: impl FnOnce() -> Result<(), RenderError>,
) -> Result<(), RenderError> {
    if cell.open >= 0.999 {
        return body();
    }
    let clip = FocusRect::new(page.x0, cell.tile.frame.top - 20.0, page.x1, cell.limit);
    // SAFETY: 呼叫端確保位於有效繪製階段；裁切區間成對推入與彈出。
    unsafe {
        page.ctx
            .PushAxisAlignedClip(&rect(clip), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let drawn = with_opacity(page, clip, cell.open, body);
        page.ctx.PopAxisAlignedClip();
        drawn
    }
}

/// 以主文字色的低透明度當按鈕底色：深色與淺色的卡片底上都看得出來（淺色的控制項底色與卡片同為白色）。
fn neutral_fill(colors: &ManagerColors, alpha: f32) -> ColorRgba {
    let c = colors.text_primary;
    ColorRgba::new(c.r, c.g, c.b, alpha)
}

/// 「加入」的文字與動作。安全模式暫停中的小工具還不在桌面上：以「載入」取代。
fn add_button(
    w: usize,
    look: &WidgetLook,
    size: WidgetSize,
    paused: bool,
) -> (&'static str, HitId) {
    if paused {
        (LOAD_LABEL, HitId::RetryWidget(w))
    } else {
        (ADD_LABEL, HitId::ShelfAdd(w, look.clone(), size))
    }
}

fn add_button_width(page: &PageCtx<'_>, label: &str) -> f32 {
    measure_ui_text(page.dwrite(), label, 12.0, 500).ceil() + 22.0
}

/// 一張卡片的名稱列與「加入」列。命中區全部登記，只畫看得見的。
unsafe fn paint_cell_labels(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    cell: &ShelfCell<'_>,
    visible: bool,
) -> Result<(), RenderError> {
    let (w, size, tile) = (cell.content.widget, cell.size, &cell.tile);
    if ui.more(w).is_some() {
        // 還沒安裝：只看得到樣子，不能加入也不能拖
        if visible && !culled(&rect(tile.frame)) {
            let sample = shows_sample(ui, w, size, cell.look);
            // SAFETY: 呼叫端確保位於有效繪製階段。
            unsafe {
                clip_unfolding(page, cell, || {
                    draw_cell_title(page, cell, sample).map(|_| ())
                })?;
            }
        }
        return Ok(());
    }
    let Some(entry) = ui.widgets.get(w) else {
        return Ok(());
    };
    let paused = entry.enabled && entry.safe_mode_paused;
    let picture = HitId::ShelfCard(w, cell.look.clone(), size);
    let (label, button) = add_button(w, cell.look, size, paused);
    let button_w = add_button_width(page, label);
    let action = tile.action;
    // 與名稱同一列時按鈕靠右、數量在它左邊；否則按鈕靠左、數量在右邊
    let one_row = tile.title.right <= action.left;
    let left = if one_row {
        action.right - button_w
    } else {
        action.left
    };
    let bounds = FocusRect::new(left, action.top, left + button_w, action.bottom);
    if visible && !culled(&rect(tile.frame)) {
        let placed = placed_sizes(ui, w, size, cell.look);
        let lit = [&picture, &button]
            .into_iter()
            .any(|hit| ui.hovered.as_ref() == Some(hit));
        let sample = shows_sample(ui, w, size, cell.look);
        // SAFETY: 呼叫端確保位於有效繪製階段。
        unsafe {
            clip_unfolding(page, cell, || {
                let title_right = draw_cell_title(page, cell, sample)?;
                // 滑到卡片上時按鈕也亮起：提示要按的是這裡
                draw_add_button(page, label, bounds, lit)?;
                if placed.is_empty() {
                    return Ok(());
                }
                let width =
                    |text: &str| measure_ui_text(page.dwrite(), text, COUNT_TEXT, 400).ceil() + 1.0;
                let room = if one_row {
                    bounds.left - title_right - 8.0
                } else {
                    action.right - bounds.right
                } - 10.0
                    - COUNT_DOT_W;
                let mut text = format!("桌面 {} 個", placed.len());
                if let Some(other) = placed_in_other_size(&placed, size) {
                    let full = format!("{text} · {}", instances::size_short(other));
                    if width(&full) <= room {
                        text = full;
                    }
                }
                // 名稱後面有「示意」而放不下時只留數量（綠點與朗讀內容不變）
                if width(&text) > room + 3.0 {
                    text = format!("{} 個", placed.len());
                }
                let left = if one_row {
                    bounds.left - 10.0 - COUNT_DOT_W - width(&text)
                } else {
                    bounds.right + 10.0
                };
                draw_count_badge(page, &text, left, action)
            })?;
        }
    }
    // 收合途中的卡片不接受點擊
    if cell.open > 0.5 {
        ui.hits.push(HitZone {
            id: picture,
            rect: rect(tile.picture),
        });
        ui.hits.push(HitZone {
            id: button,
            rect: rect(bounds),
        });
    }
    Ok(())
}

/// 卡片下方按鈕的文字。
const ADD_LABEL: &str = "+ 加入";
/// 安全模式暫停中，取代「加入」的按鈕文字。
const LOAD_LABEL: &str = "載入";
/// 「桌面 N 個」的文字大小。
const COUNT_TEXT: f32 = 11.5;
/// 「桌面 N 個」前面的綠點與間距。
const COUNT_DOT_W: f32 = 10.0;

/// 樣式名稱；畫面是示意內容時最後加上「示意」。回傳文字與標記的右緣。
unsafe fn draw_cell_title(
    page: &PageCtx<'_>,
    cell: &ShelfCell<'_>,
    sample: bool,
) -> Result<f32, RenderError> {
    let row = rect(cell.tile.title);
    let dwrite = page.dwrite();
    // 這個尺寸只有一種樣子：寫內容的名稱
    let name = if cell.name.is_empty() {
        &cell.content.name
    } else {
        cell.name
    };
    let color = page.colors.text_primary;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(page.ctx, dwrite, name, 12.5, 600, row, color, 0)?;
        let mut right = row.left + measure_ui_text(dwrite, name, 12.5, 600).ceil();
        if sample {
            draw_sample_tag(page, right + SAMPLE_TAG.2, row)?;
            right += SAMPLE_TAG.2 + sample_tag_width(page);
        }
        Ok(right)
    }
}

/// 「+ 加入」：平時是安靜的淡底膠囊，滑鼠移到卡片或按鈕上時變成強調色。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
pub(super) unsafe fn draw_add_button(
    page: &PageCtx<'_>,
    label: &str,
    bounds: FocusRect,
    lit: bool,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let radius = bounds.height() * 0.5;
    let rr = D2D1_ROUNDED_RECT {
        rect: rect(bounds),
        radiusX: radius,
        radiusY: radius,
    };
    let (fill, text) = if lit {
        (Some(colors.accent), colors.accent_text)
    } else if colors.high_contrast {
        (None, colors.text_primary)
    } else {
        (Some(neutral_fill(colors, 0.07)), colors.link_text)
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if let Some(fill) = fill {
            page.ctx
                .FillRoundedRectangle(&raw const rr, &solid(page.ctx, fill)?);
        }
        if colors.high_contrast {
            stroke_inset_rounded(page.ctx, rect(bounds), radius, colors.text_primary, 1.0)?;
        }
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            label,
            12.0,
            500,
            rect(bounds),
            text,
            1,
        )
    }
}

/// 「桌面 N 個」：綠點與側邊欄「顯示在桌面」的標記相同。
unsafe fn draw_count_badge(
    page: &PageCtx<'_>,
    text: &str,
    left: f32,
    row: FocusRect,
) -> Result<(), RenderError> {
    let dot = circle(
        Vector2 {
            X: left + 3.0,
            Y: f32::midpoint(row.top, row.bottom),
        },
        3.0,
    );
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.ctx
            .FillEllipse(&raw const dot, &solid(page.ctx, page.colors.status_on)?);
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            text,
            COUNT_TEXT,
            400,
            D2D_RECT_F {
                left: left + COUNT_DOT_W,
                ..rect(row)
            },
            page.colors.text_secondary,
            0,
        )
    }
}

/// 載入失敗或不相容的套件：整列說明原因，並直接附上「重新安裝…」與「解除安裝」（不畫空白縮圖）。
unsafe fn paint_notice(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w: usize,
    frame: FocusRect,
    list_clip: f32,
) -> Result<(), RenderError> {
    use deskkit_common::ui_copy::{LABEL_REINSTALL, LABEL_UNINSTALL};
    let Some(entry) = ui.widgets.get(w).cloned() else {
        return Ok(());
    };
    let reason = entry
        .status_note
        .clone()
        .unwrap_or_else(|| "這個小工具無法載入，暫時無法預覽或加入桌面。".to_string());
    let icon = FocusRect::new(
        page.x0 + CARD_PAD,
        frame.top + 12.0,
        page.x0 + CARD_PAD + 28.0,
        frame.top + 40.0,
    );
    let text_left = icon.right + 12.0;
    let reason_rect = FocusRect::new(
        text_left,
        frame.top + 32.0,
        page.x1 - CARD_PAD,
        frame.top + 68.0,
    );
    let btn_y = frame.bottom - 12.0 - 24.0;
    let busy = ui.busy_task.is_some();
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if frame.bottom >= list_clip && frame.top <= ui.window_height_dip {
            draw_icon_badge(
                page.ctx,
                page.gpu,
                page.stroke,
                instances::package_icon(&entry.manifest.widget.id),
                rect(icon),
                page.colors,
                false,
            )?;
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                &entry.manifest.widget.name,
                13.0,
                600,
                D2D_RECT_F {
                    left: text_left,
                    top: frame.top + 11.0,
                    right: page.x1 - CARD_PAD,
                    bottom: frame.top + 31.0,
                },
                page.colors.text_primary,
                0,
            )?;
            draw_ui_paragraph(
                page.ctx,
                page.dwrite(),
                &reason,
                12.0,
                rect(reason_rect),
                page.colors.danger_text,
            )?;
        }
        // 由右往左
        let mut right = page.x1 - CARD_PAD;
        for (id, label) in [
            (HitId::WidgetUninstall(w), LABEL_UNINSTALL),
            (HitId::ReinstallWidget(w), LABEL_REINSTALL),
        ] {
            let kind = if busy {
                ButtonKind::Disabled
            } else {
                ButtonKind::Normal
            };
            let hovered = !busy && ui.hovered.as_ref() == Some(&id);
            let bounds = page.button_right(right, btn_y, 24.0, label, kind, hovered)?;
            right = bounds.left - 8.0;
            let zones = if busy {
                &mut ui.inert_hits
            } else {
                &mut ui.hits
            };
            zones.push(HitZone { id, rect: bounds });
        }
    }
    ui.info_zones.push(InfoZone {
        key: format!("g{w}:reason"),
        name: format!("「{}」無法載入", entry.manifest.widget.name),
        help: reason,
        rect: reason_rect,
        live: false,
    });
    Ok(())
}

/// 設定頁預覽的漸層舞台距卡片邊緣 (DIP)。
const DETAIL_STAGE_INSET: f32 = 6.0;
/// 設定頁預覽卡上下距漸層舞台邊緣 (DIP)：卡片投影完整落在舞台內。
const DETAIL_STAGE_PAD: f32 = 16.0;

/// 設定頁預覽下方的說明；`sample` 時後面接「示意」，兩者一起置中。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
unsafe fn draw_detail_caption(
    page: &PageCtx<'_>,
    caption: &str,
    sample: bool,
    label: FocusRect,
) -> Result<(), RenderError> {
    let caption_w = measure_ui_text(page.dwrite(), caption, 11.5, 400).ceil() + 1.0;
    let tag_w = if sample {
        SAMPLE_TAG.2 + sample_tag_width(page)
    } else {
        0.0
    };
    let left = f32::midpoint(label.left, label.right) - f32::midpoint(caption_w, tag_w);
    let row = D2D_RECT_F {
        left,
        ..rect(label)
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            caption,
            11.5,
            400,
            row,
            page.colors.text_secondary,
            0,
        )?;
        if sample {
            draw_sample_tag(page, left + caption_w + SAMPLE_TAG.2, row)?;
        }
    }
    Ok(())
}

/// 設定頁頂端的預覽：目前尺寸與設定的實際外觀（與小工具庫共用縮圖與快取）。回傳卡片底端的 Y 座標。
///
/// # Safety
/// 呼叫端必須確保 `page.ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
pub unsafe fn paint_detail_preview(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    y: f32,
) -> Result<f32, RenderError> {
    let Some(entry) = ui.widgets.get(w_idx).cloned() else {
        return Ok(y);
    };
    if entry.load_failed {
        return Ok(y - GROUP_GAP);
    }
    // 預覽接近實際尺寸（上限 [`gallery::DETAIL_PREVIEW_SCALE`]），寬型卡在窄視窗時等比縮到放得下；
    // 卡片高度依目前選取尺寸緊密調整，避免小尺寸出現過多上下空白（B8）
    let (full_w, full_h) = entry.selected_size.dip_dimensions();
    let stage_w = (page.x1 - page.x0 - 2.0 * (DETAIL_STAGE_INSET + DETAIL_STAGE_PAD)).max(1.0);
    let scale = (stage_w / full_w.max(1.0)).clamp(THUMB_SCALE, gallery::DETAIL_PREVIEW_SCALE);
    let (tw, th) = (full_w * scale, full_h * scale);
    // 預覽卡在漸層舞台內上下各留 16 DIP：卡片投影完整落在舞台內，不會貼邊被切掉
    let pad = 10.0;
    let card_h = DETAIL_STAGE_INSET
        + DETAIL_STAGE_PAD
        + th
        + DETAIL_STAGE_PAD
        + THUMB_LABEL_GAP
        + THUMB_LABEL_H
        + pad;
    let center_x = f32::midpoint(page.x0, page.x1);
    let thumb_bottom = y + DETAIL_STAGE_INSET + DETAIL_STAGE_PAD + th;
    let stage_bottom = thumb_bottom + DETAIL_STAGE_PAD;
    let card = FocusRect::new(
        center_x - tw * 0.5,
        thumb_bottom - th,
        center_x + tw * 0.5,
        thumb_bottom,
    );
    let label = FocusRect::new(
        page.x0,
        stage_bottom + THUMB_LABEL_GAP,
        page.x1,
        stage_bottom + THUMB_LABEL_GAP + THUMB_LABEL_H,
    );
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.card(y, card_h)?;
        // 柔和桌布漸層舞台（高對比不畫）：讓使用者拉動「玻璃不透明度」滑桿時一眼看見透出質感
        if !page.colors.high_contrast {
            let stage_rect = D2D_RECT_F {
                left: page.x0 + DETAIL_STAGE_INSET,
                top: y + DETAIL_STAGE_INSET,
                right: page.x1 - DETAIL_STAGE_INSET,
                bottom: stage_bottom,
            };
            super::tone_ui::draw_preview_wallpaper_stage(page.ctx, ui.theme, stage_rect, 8.0);
        }
        if let Some(key) = thumb_key(ui, w_idx, entry.selected_size, &WidgetLook::default()) {
            ui.thumb_wants.push(ThumbWant {
                key: key.clone(),
                widget: w_idx,
                size: entry.selected_size,
                shown: WidgetLook::default(),
                live: true,
                priority: gallery::ThumbPriority::Visible,
                center: f32::midpoint(card.top, card.bottom),
            });
            // 整張卡片：縮圖換成即時內容時，底下的「示意」標籤也一起重畫
            let reach = D2D_RECT_F {
                left: page.x0 - 1.0,
                top: y - 1.0,
                right: page.x1 + 1.0,
                bottom: y + card_h + 1.0,
            };
            let skip = culled(&reach);
            ui.frame.cards.push(CardFrame {
                key: key.clone(),
                id: None,
                reach,
                widget: w_idx,
            });
            if !skip {
                draw_thumbnail(page, ui, &key, card, scale, None)?;
            }
        }
        let caption = format!(
            "{}{}",
            gallery::size_name(entry.selected_size),
            if entry.enabled {
                "（已在桌面）"
            } else {
                ""
            }
        );
        let sample = shows_sample(ui, w_idx, entry.selected_size, &WidgetLook::default());
        draw_detail_caption(page, &caption, sample, label)?;
        ui.info_zones.push(InfoZone {
            key: format!("w{w_idx}:preview"),
            name: if sample {
                format!("預覽（示意）：{}", entry.manifest.widget.name)
            } else {
                format!("預覽：{}", entry.manifest.widget.name)
            },
            help: caption,
            rect: card,
            live: false,
        });
    }
    Ok(y + card_h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_text_is_vertically_centred_inside_the_field_after_the_icon() {
        let field = FocusRect::new(100.0, 40.0, 500.0, 68.0);
        let text = search_text_rect(field, 18.0);
        assert!((text.left - (100.0 + SEARCH_TEXT_INSET_LEFT)).abs() < 0.01);
        assert!((text.right - (500.0 - SEARCH_TEXT_INSET_RIGHT)).abs() < 0.01);
        assert!(((text.top - field.top) - (field.bottom - text.bottom)).abs() < 0.01);
        // 字比欄位高時不超出欄位
        let tall = search_text_rect(field, 40.0);
        assert!(tall.top >= field.top && tall.bottom <= field.bottom);
    }

    #[test]
    fn small_previews_stand_out_from_the_row_except_in_high_contrast() {
        let (surface, edge) = preview_lift(ThemeMode::Dark);
        assert!(surface > 0.0 && surface < edge);
        assert!(preview_lift(ThemeMode::Light).1 > 0.0);
        // 高對比的卡片自己有實線邊框
        assert_eq!(preview_lift(ThemeMode::HighContrast), (0.0, 0.0));
    }

    #[test]
    fn search_fill_is_opaque_so_the_native_edit_blends_in() {
        let colors = ManagerColors::for_theme(ThemeMode::Dark, true);
        assert!((search_fill(&colors).a - 1.0).abs() < f32::EPSILON);
        let colors = ManagerColors::for_theme(ThemeMode::Light, false);
        assert!((search_fill(&colors).a - 1.0).abs() < f32::EPSILON);
    }
}
