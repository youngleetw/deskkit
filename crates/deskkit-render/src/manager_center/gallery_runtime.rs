//! 小工具庫的互動與縮圖排程（實機視窗）。
//!
//! ## 縮圖的執行緒模型
//! 小工具是 WASM 元件，宿主的 `WasmComponentHost` 與沙盒實例都只在 UI 執行緒使用（不跨執行緒）。因此縮圖在
//! **UI 執行緒分批**產生：管理中心的訊息迴圈每輪處理完所有訊息後呼叫 [`WindowRuntime::pump_thumbnails`]，
//! 每批最多約 [`THUMB_BATCH_BUDGET`]，佇列中一有輸入就提早讓出；還有縮圖要做時迴圈不等待（0 ms），
//! 否則照常等待訊息。開啟時第一個畫格只畫骨架佔位框，不等任何縮圖。
//! 可見的縮圖先做，其餘依清單順序在背景補齊。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_RETURN, VK_TAB};
use windows::Win32::UI::WindowsAndMessaging::WM_COMMAND;

use super::a11y::Region;
use super::gallery::{self, THUMB_OUTSET_DIP, THUMB_SCALE, ThumbImage, ThumbLookup, ThumbState};
use super::gallery_paint::{self, SEARCH_KEY, ThumbWant};
use super::keyboard::NavKey;
use super::search_field::{
    self, EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS, SearchField, SearchStyle, WM_APP_SEARCH_KEY,
    WM_CTLCOLOREDIT,
};
use super::{
    HitId, MANAGER_FIRST_WIDGET_TAB, MANAGER_TAB_GALLERY, ManagerColors, ManagerHostEvent,
    ManagerThumbnail, ManagerThumbnailRequest, ManagerThumbnailStats, SpringVal, WindowRuntime,
    compute_max_sidebar_scroll,
};

/// 每批產生縮圖的時間上限（約一個畫格）：超過就先讓訊息迴圈處理輸入與重繪。
pub const THUMB_BATCH_BUDGET: Duration = Duration::from_millis(24);

/// 縮圖渲染像素密度：`2×2` 小卡（160×160 DIP）採 `0.90x` 密度，讓小工具庫與 Quick Look 放大預覽皆銳利清晰（對應 P2-2）。
#[must_use]
fn thumb_pixels_per_dip(size: deskkit_common::WidgetSize, dpi_scale: f32) -> f32 {
    let base = if size == deskkit_common::WidgetSize::Small2x2 {
        0.90
    } else {
        THUMB_SCALE
    };
    base * dpi_scale.max(0.5)
}

/// 宿主回傳的結果 → 快取狀態（像素留在 CPU 端，第一次繪製時上傳 GPU 後釋放）。
pub fn thumb_state_from(result: Result<ManagerThumbnail, String>) -> ThumbState {
    match result {
        Ok(t) => ThumbState::Ready(ThumbImage {
            width_px: t.width_px,
            height_px: t.height_px,
            pixels: Some(t.bgra_pixels),
            outset_dip: t.outset_dip * THUMB_SCALE,
        }),
        Err(reason) => ThumbState::Failed(reason),
    }
}

/// 管理中心在 `dpi_scale` 下開啟 `input` 時會向宿主要求的全部縮圖（每個小工具 × 支援尺寸，依清單順序）。
///
/// 供預覽圖（`--render-preview`）先由宿主產生縮圖、再放進 [`super::ManagerPreviewOverlay::thumbnails`]，
/// 與實機使用同一組參數（主題、高對比配色、像素密度、設定值）。
#[must_use]
pub fn manager_thumbnail_requests(
    input: &super::ManagerCenterInput,
    dpi_scale: f32,
) -> Vec<ManagerThumbnailRequest> {
    let mut ui = super::ManagerUiState::from_input(input, false, MANAGER_TAB_GALLERY);
    ui.dpi_scale = dpi_scale.max(0.5);
    let palette = gallery_paint::thumb_palette(&ui);
    let global_font = (!ui.widget_font.is_empty()).then(|| ui.widget_font.clone());
    ui.widgets
        .iter()
        .flat_map(|entry| {
            let eff_font = entry.font_override.clone().or_else(|| global_font.clone());
            entry
                .manifest
                .widget
                .sizes
                .iter()
                .map(move |&size| ManagerThumbnailRequest {
                    widget_id: entry.manifest.widget.id.clone(),
                    size,
                    theme: ui.theme,
                    high_contrast: palette,
                    tone: entry.tone_override.unwrap_or(ui.widget_tone),
                    font_family: eff_font.clone(),
                    pixels_per_dip: thumb_pixels_per_dip(size, ui.dpi_scale),
                    outset_dip: THUMB_OUTSET_DIP,
                    config_values: entry.config_values.clone(),
                    result: None,
                })
        })
        .collect()
}

/// 縮圖產生的計時：開啟到第一個畫格、每一輪從開始等待到全部完成。
#[derive(Debug, Clone)]
pub struct ThumbClock {
    opened: Instant,
    first_frame: Option<Duration>,
    round_start: Option<Instant>,
    rendered: usize,
    render_time: Duration,
    initial_done: bool,
}

impl ThumbClock {
    /// 管理中心開啟的時間點。
    #[must_use]
    pub const fn new(opened: Instant) -> Self {
        Self {
            opened,
            first_frame: None,
            round_start: None,
            rendered: 0,
            render_time: Duration::ZERO,
            initial_done: false,
        }
    }

    /// 一個畫格畫完（只記錄第一個）。
    pub fn frame_drawn_at(&mut self, now: Instant) {
        if self.first_frame.is_none() {
            self.first_frame = Some(now.saturating_duration_since(self.opened));
        }
    }

    /// 一個畫格畫完（現在）。
    pub fn frame_drawn(&mut self) {
        self.frame_drawn_at(Instant::now());
    }

    /// 開始等待縮圖（第一輪從開啟時算起）。
    pub fn round_started(&mut self, now: Instant) {
        if self.round_start.is_none() {
            self.round_start = Some(if self.initial_done { now } else { self.opened });
        }
    }

    /// 記錄一張縮圖的產生時間。
    pub fn add_render(&mut self, took: Duration) {
        self.rendered += 1;
        self.render_time += took;
    }

    /// 這一輪全部完成：回傳量測結果並重設（沒有進行中的一輪時回傳 `None`）。
    pub fn settle(
        &mut self,
        now: Instant,
        gpu_bitmaps: usize,
        gpu_bytes: usize,
    ) -> Option<ManagerThumbnailStats> {
        let start = self.round_start.take()?;
        let stats = ManagerThumbnailStats {
            open_to_first_frame: self.first_frame.unwrap_or_default(),
            pending_to_settled: now.saturating_duration_since(start),
            rendered: self.rendered,
            render_time: self.render_time,
            gpu_bitmaps,
            gpu_bytes,
            cached: 0,
            cpu_bytes: 0,
            initial: !self.initial_done,
        };
        self.initial_done = true;
        self.rendered = 0;
        self.render_time = Duration::ZERO;
        Some(stats)
    }
}

/// `WM_CHAR` 是否為應該開始搜尋的可見字元（空白、Enter、控制字元除外）。
fn starts_search(ch: usize) -> bool {
    let Ok(code) = u32::try_from(ch) else {
        return false;
    };
    code > 0x20 && code != 0x7F && char::from_u32(code).is_some_and(|c| !c.is_control())
}

/// 「+」連按的忽略間隔（Windows 預設雙擊間隔 500 ms）：連按兩下不會一次放兩個。
const INSTANCE_ADD_DEBOUNCE: Duration = Duration::from_millis(500);

impl WindowRuntime<'_, '_> {
    /// 小工具庫的按鈕：以某尺寸加入（或切換尺寸）、設定、從桌面移除、搜尋欄。回傳是否需要通知宿主（即時生效）。
    pub(super) fn handle_gallery_click(&mut self, hwnd: HWND, hit: &HitId) -> bool {
        match *hit {
            HitId::GalleryAdd(w, s) => {
                let Some(entry) = self.ui.widgets.get_mut(w) else {
                    return false;
                };
                let Some(&size) = entry.manifest.widget.sizes.get(s) else {
                    return false;
                };
                let name = entry.manifest.widget.name.clone();
                let size_name = gallery::size_name(size);
                if entry.enabled && entry.selected_size == size {
                    // 已在桌面的尺寸：按縮圖本身不做事（連按兩下也不會多放一個），再放一個要按左上角的「+」
                    let paused = entry.safe_mode_paused;
                    let package = entry.manifest.widget.id.clone();
                    let full = super::instance_count(&self.ui, &package)
                        >= usize::from(deskkit_common::MAX_INSTANCES_PER_WIDGET);
                    self.ui.status_banner = Some(if full || paused {
                        format!("「{name}」已在桌面（{size_name}）")
                    } else {
                        format!("「{name}」已在桌面（{size_name}）· 按左上角的 + 可再放一個")
                    });
                    return false;
                }
                let was_enabled = entry.enabled;
                entry.enabled = true;
                entry.selected_size = size;
                self.ui.animating = true;
                // 先套用，才知道桌面上放不放得下（宿主回報的說明會出現在狀態列）
                self.emit_live_change();
                let note = self.ui.widgets.get(w).and_then(|e| e.status_note.clone());
                self.ui.status_banner = Some(match (note, was_enabled) {
                    (Some(note), _) => format!("「{name}」：{note}"),
                    (None, true) => format!("已將「{name}」改為{size_name}"),
                    (None, false) => format!("已加入「{name}」（{size_name}）"),
                });
                false
            }
            HitId::GalleryAddAnother(w, s) => {
                self.add_another_instance(w, s);
                false
            }
            HitId::GalleryRemove(w) => {
                let Some(entry) = self.ui.widgets.get_mut(w) else {
                    return false;
                };
                entry.enabled = false;
                let name = entry.display_name();
                let copy = !entry.is_primary_instance();
                self.ui.status_banner = Some(format!("已從桌面移除「{name}」"));
                if copy {
                    self.arm_instance_undo(w);
                }
                self.ui.animating = true;
                true
            }
            HitId::GallerySettings(w) => {
                self.switch_tab(MANAGER_FIRST_WIDGET_TAB + w);
                self.reveal_sidebar_row(w);
                false
            }
            HitId::GallerySearch => {
                self.focus_search(hwnd);
                false
            }
            _ => false,
        }
    }

    /// 側邊欄清單捲到看得見第 `w` 個小工具的列。
    fn reveal_sidebar_row(&mut self, w: usize) {
        let Some(top) = self.ui.sidebar.widget_y(w) else {
            return;
        };
        let bottom = top + super::SIDEBAR_ROW_H;
        let scroll = self.ui.sidebar_scroll.target;
        let view_h = self.ui.sidebar_list_view_h();
        let next = if top < scroll {
            top
        } else if bottom > scroll + view_h {
            bottom - view_h
        } else {
            return;
        };
        let max = compute_max_sidebar_scroll(&self.ui);
        self.ui.sidebar_scroll.set(next.clamp(0.0, max));
        self.ui.animating = true;
    }

    /// 把焦點移到搜尋欄（Ctrl+F、點搜尋欄）：必要時先切到小工具庫。
    pub(super) fn focus_search(&mut self, hwnd: HWND) {
        if self.ui.consent.is_some() {
            return;
        }
        if self.ui.active_tab != MANAGER_TAB_GALLERY {
            self.switch_tab(MANAGER_TAB_GALLERY);
        }
        self.ui.focus.set(Some(SEARCH_KEY.to_string()));
        self.ui.focus.visible = true;
        self.ui.last_frame = Instant::now();
        self.redraw(hwnd);
    }

    /// 焦點移到第一個搜尋結果（搜尋欄按 Esc、Enter 或 ↓）。
    fn focus_first_result(&mut self, hwnd: HWND) {
        let first = self
            .ui
            .a11y_items
            .iter()
            .filter(|i| i.region == Region::GalleryList && i.focusable && i.enabled)
            .find(|i| matches!(i.hit, Some(HitId::GalleryAdd(..))))
            .or_else(|| {
                self.ui
                    .a11y_items
                    .iter()
                    .find(|i| i.region == Region::GalleryList && i.focusable && i.enabled)
            })
            .map(|i| i.key.clone());
        match first {
            Some(key) => self.move_focus(hwnd, Some(key)),
            None => self.after_input(hwnd),
        }
    }

    /// 管理中心訊息中與搜尋欄有關者（`WM_COMMAND`、`WM_CTLCOLOREDIT`、搜尋欄轉來的按鍵、直接打字）。
    pub(super) fn handle_search_message(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        match msg {
            WM_COMMAND => {
                let field = self.search.as_ref()?;
                if !field.is(lparam.0) {
                    return None;
                }
                let code = u32::try_from((wparam.0 >> 16) & 0xFFFF).unwrap_or(0);
                match code {
                    EN_CHANGE => {
                        let text = field.text();
                        if text != self.ui.gallery_query {
                            self.ui.gallery_query = text;
                            // 搜尋結果改變：回到清單頂端
                            self.ui.content_scroll = SpringVal::new(0.0);
                            self.after_input(hwnd);
                        }
                    }
                    EN_SETFOCUS => {
                        self.ui.search_focused = true;
                        if self.ui.focus.current.as_deref() != Some(SEARCH_KEY) {
                            self.ui.focus.set(Some(SEARCH_KEY.to_string()));
                        }
                        self.redraw(hwnd);
                    }
                    EN_KILLFOCUS => {
                        self.ui.search_focused = false;
                        self.redraw(hwnd);
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_CTLCOLOREDIT => self.search.as_ref()?.ctl_color(wparam, lparam),
            WM_APP_SEARCH_KEY => {
                let vk = u16::try_from(wparam.0).unwrap_or(0);
                let shift = lparam.0 != 0;
                if vk == VK_TAB.0 {
                    self.handle_nav_key(hwnd, NavKey::Tab { shift }, false);
                } else if vk == VK_ESCAPE.0 {
                    // Esc：清除搜尋並回到清單（搜尋欄已空白時只回到清單）
                    if let Some(field) = self.search.as_ref() {
                        if !field.text().is_empty() {
                            field.clear();
                        }
                    }
                    self.ui.gallery_query.clear();
                    self.redraw(hwnd);
                    self.focus_first_result(hwnd);
                } else if vk == VK_RETURN.0 || vk == VK_DOWN.0 {
                    self.focus_first_result(hwnd);
                }
                Some(LRESULT(0))
            }
            windows::Win32::UI::WindowsAndMessaging::WM_CHAR => {
                // 在小工具庫直接打字：交給搜尋欄並開始搜尋
                if self.ui.active_tab != MANAGER_TAB_GALLERY
                    || self.ui.consent.is_some()
                    || !starts_search(wparam.0)
                {
                    return None;
                }
                let field = self.search.as_ref().filter(|f| f.visible())?;
                self.ui.focus.set(Some(SEARCH_KEY.to_string()));
                field.focus();
                field.forward_char(wparam, lparam);
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    /// 重繪後同步原生搜尋欄：只在小工具庫（且沒有同意面板）時顯示，位置、字級與配色跟著版面；
    /// 鍵盤焦點與焦點模型一致（焦點模型指向搜尋欄時系統焦點在欄位內，反之亦然）。
    pub(super) fn sync_search_field(&mut self, hwnd: HWND) {
        let field_rect = self
            .ui
            .search_rect
            .filter(|_| self.ui.active_tab == MANAGER_TAB_GALLERY && self.ui.consent.is_none());
        let Some(field_rect) = field_rect else {
            if let Some(field) = self.search.as_mut() {
                if field.has_focus() {
                    search_field::focus_window(hwnd);
                }
                field.hide();
            }
            self.ui.search_focused = false;
            return;
        };
        if self.search.is_none() {
            self.search = SearchField::create(hwnd, "搜尋小工具");
        }
        let Some(field) = self.search.as_mut() else {
            self.ui.search_hwnd = 0;
            return;
        };
        self.ui.search_hwnd = field.hwnd_value();
        let palette = self
            .ui
            .hc_palette
            .unwrap_or_else(super::HighContrastPalette::from_system);
        let colors = ManagerColors::resolve(self.ui.theme, self.ui.material, &palette);
        let scale = self.dpi_scale.max(0.5);
        // 13 DIP 與自繪文字同字級
        #[allow(clippy::cast_possible_truncation)]
        let font_px = (13.0 * scale).round() as i32;
        field.apply_style(SearchStyle {
            font_px,
            background: gallery_paint::search_fill(&colors),
            text: colors.text_primary,
        });
        // 在 `place()` / `focus()` 觸發同步 `WM_CTLCOLOREDIT` 前先同步無鎖色彩表（對應 P0-2）
        self.edit_colors.set_search(field.color_snapshot());
        #[allow(clippy::cast_precision_loss)]
        let line_dip = (field.line_px() as f32) / scale;
        let text = gallery_paint::search_text_rect(field_rect, line_dip + 2.0 / scale);
        #[allow(clippy::cast_possible_truncation)]
        let px = |v: f32| (v * scale).round() as i32;
        field.place(RECT {
            left: px(text.left),
            top: px(text.top),
            right: px(text.right),
            bottom: px(text.bottom),
        });
        if !self.ui.window_active {
            return;
        }
        let wants_focus = self.ui.focus.current.as_deref() == Some(SEARCH_KEY);
        if wants_focus && !field.has_focus() {
            // 同步更新 `search_focused`：避免 `SetFocus` 觸發重入 `EN_SETFOCUS` 被 `try_borrow_mut` 略過（對應 P0-2）
            self.ui.search_focused = true;
            field.focus();
            field.select_all();
        } else if !wants_focus && field.has_focus() {
            self.ui.search_focused = false;
            search_field::focus_window(hwnd);
        }
    }

    /// 產生一批縮圖（UI 執行緒；每批最多約一個畫格，有輸入就讓出；滑桿拖曳期間暫緩，放開即刷新）。
    pub(super) fn pump_thumbnails(&mut self, hwnd: HWND) {
        if self.ui.dragging_slider.is_some() || !self.ui.thumbnails_outstanding() {
            return;
        }
        let start = Instant::now();
        self.thumb_clock.round_started(start);
        let mut rendered = 0usize;
        loop {
            let flags: Vec<(bool, bool)> = self
                .ui
                .thumb_wants
                .iter()
                .map(|w| (w.visible, self.ui.thumbs.contains(&w.key)))
                .collect();
            let Some(want) = gallery::next_thumb_to_render(&flags)
                .and_then(|i| self.ui.thumb_wants.get(i).cloned())
            else {
                break;
            };
            let began = Instant::now();
            let state = self.render_thumbnail(&want);
            self.thumb_clock.add_render(began.elapsed());
            self.ui.store_thumbnail(want.key, state);
            rendered += 1;
            if start.elapsed() >= THUMB_BATCH_BUDGET || search_field::input_pending() {
                break;
            }
        }
        if rendered == 0 {
            return;
        }
        self.ui.last_frame = Instant::now();
        self.redraw(hwnd);
        if !self.ui.thumbnails_outstanding() {
            let (count, bytes) = self.gpu_thumbnail_usage();
            if let Some(mut stats) = self.thumb_clock.settle(Instant::now(), count, bytes) {
                stats.cached = self.ui.thumbs.len();
                stats.cpu_bytes = self.ui.thumbs.cpu_bytes();
                let _ = (self.on_event)(ManagerHostEvent::ThumbnailsSettled(stats));
            }
        }
    }

    /// 「+」：在桌面上再放一個同樣的小工具（`FP-30`）。連按兩下（系統雙擊間隔內）只算一次。
    fn add_another_instance(&mut self, w: usize, s: usize) {
        let now = Instant::now();
        if self
            .ui
            .last_instance_add
            .is_some_and(|t| now.duration_since(t) < INSTANCE_ADD_DEBOUNCE)
        {
            return;
        }
        let Some(entry) = self.ui.widgets.get(w) else {
            return;
        };
        let Some(&size) = entry.manifest.widget.sizes.get(s) else {
            return;
        };
        let name = entry.manifest.widget.name.clone();
        let package = entry.manifest.widget.id.clone();
        if super::instance_count(&self.ui, &package)
            >= usize::from(deskkit_common::MAX_INSTANCES_PER_WIDGET)
        {
            self.ui.status_banner = Some(format!(
                "「{name}」已達上限（{} 個）",
                deskkit_common::MAX_INSTANCES_PER_WIDGET
            ));
            return;
        }
        self.ui.last_instance_add = Some(now);
        let before: Vec<String> = self
            .ui
            .widgets
            .iter()
            .map(|e| e.instance_key.clone())
            .collect();
        self.clear_all_undos();
        self.ui.add_instances.push((package, size));
        self.ui.animating = true;
        self.emit_live_change();
        // 清單重新整理後多出來的那一個就是新實例：回報放置結果
        let size_name = gallery::size_name(size);
        let added = self
            .ui
            .widgets
            .iter()
            .find(|e| !before.contains(&e.instance_key));
        self.ui.status_banner = Some(match added {
            Some(e) => match &e.status_note {
                Some(note) => format!("「{}」：{note}", e.display_name()),
                None => format!("已加入「{}」（{size_name}）", e.display_name()),
            },
            None => format!("無法再放一個「{name}」"),
        });
    }

    /// 請宿主產生一張縮圖。
    fn render_thumbnail(&mut self, want: &ThumbWant) -> ThumbState {
        let Some(entry) = self.ui.widgets.get(want.widget) else {
            return ThumbState::Failed("小工具已不存在".to_string());
        };
        let mut request = ManagerThumbnailRequest {
            widget_id: entry.manifest.widget.id.clone(),
            size: want.size,
            theme: self.ui.theme,
            high_contrast: gallery_paint::thumb_palette(&self.ui),
            tone: entry.tone_override.unwrap_or(self.ui.widget_tone),
            font_family: entry
                .font_override
                .clone()
                .or_else(|| (!self.ui.widget_font.is_empty()).then(|| self.ui.widget_font.clone())),
            pixels_per_dip: thumb_pixels_per_dip(want.size, self.ui.dpi_scale),
            outset_dip: THUMB_OUTSET_DIP,
            config_values: entry.config_values.clone(),
            result: None,
        };
        let _ = (self.on_event)(ManagerHostEvent::RenderThumbnail(&mut request));
        thumb_state_from(
            request
                .result
                .unwrap_or_else(|| Err("這個版本的 DeskKit 無法產生預覽".to_string())),
        )
    }

    /// GPU 上的縮圖位圖數與位元組數。
    fn gpu_thumbnail_usage(&self) -> (usize, usize) {
        let bytes = self
            .ui
            .thumb_bitmaps
            .keys()
            .filter_map(|k| match self.ui.thumbs.lookup(k) {
                ThumbLookup::Exact(ThumbState::Ready(img)) => {
                    usize::try_from(u64::from(img.width_px) * u64::from(img.height_px) * 4).ok()
                }
                _ => None,
            })
            .sum();
        (self.ui.thumb_bitmaps.len(), bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_measures_first_frame_and_rounds() {
        let opened = Instant::now();
        let mut clock = ThumbClock::new(opened);
        clock.frame_drawn_at(opened + Duration::from_millis(40));
        clock.frame_drawn_at(opened + Duration::from_millis(90));
        clock.round_started(opened + Duration::from_millis(45));
        clock.add_render(Duration::from_millis(10));
        clock.add_render(Duration::from_millis(12));
        let first = clock
            .settle(opened + Duration::from_millis(500), 2, 800)
            .unwrap_or_default();
        assert_eq!(first.open_to_first_frame, Duration::from_millis(40));
        // 第一輪從開啟時算起
        assert_eq!(first.pending_to_settled, Duration::from_millis(500));
        assert_eq!(first.rendered, 2);
        assert_eq!(first.render_time, Duration::from_millis(22));
        assert!(first.initial);
        assert_eq!((first.gpu_bitmaps, first.gpu_bytes), (2, 800));
        // 之後的每一輪從開始等待時算起
        assert!(clock.settle(opened, 0, 0).is_none());
        let t = opened + Duration::from_secs(2);
        clock.round_started(t);
        clock.add_render(Duration::from_millis(5));
        let next = clock
            .settle(t + Duration::from_millis(30), 2, 800)
            .unwrap_or_default();
        assert!(!next.initial);
        assert_eq!(next.pending_to_settled, Duration::from_millis(30));
        assert_eq!(next.rendered, 1);
    }

    #[test]
    fn only_visible_characters_start_a_search() {
        assert!(starts_search(usize::from(b'a')));
        assert!(starts_search('天' as usize));
        assert!(!starts_search(0x20));
        assert!(!starts_search(0x0D));
        assert!(!starts_search(0x1B));
        assert!(!starts_search(0x7F));
    }

    #[test]
    fn host_results_become_cache_states() {
        let ok = thumb_state_from(Ok(ManagerThumbnail {
            width_px: 2,
            height_px: 1,
            bgra_pixels: vec![0; 8],
            outset_dip: 16.0,
        }));
        assert!(matches!(&ok, ThumbState::Ready(img)
            if img.pixels.as_ref().map(Vec::len) == Some(8)
                && (img.outset_dip - 16.0 * THUMB_SCALE).abs() < 1e-4));
        assert_eq!(
            thumb_state_from(Err("x".into())),
            ThumbState::Failed("x".into())
        );
    }
}
