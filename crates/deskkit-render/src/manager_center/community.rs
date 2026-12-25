//! 「更多小工具」的社群區塊：宿主給的清單、每一列的狀態與展開後的說明。
//!
//! 排在官方那一段之後，用同一種列、預覽與「安裝」位置（見 [`super::gallery_paint`]）；這裡只有
//! 社群才有的部分：還沒有清單時的說明卡片、離線提示、按鈕依狀態的文字、展開後的權限與資訊。
//! 文字與狀態全由宿主決定，這裡不認識網路、簽章或檔案。

#![allow(unsafe_code)] // Direct2D 繪圖邊界

use std::collections::BTreeSet;
use std::sync::Arc;

use deskkit_common::{ColorRgba, ConsentSummary, PermissionItem, ui_copy};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE;
use windows_numerics::Vector2;

use super::a11y::InfoZone;
use super::gallery_paint::{COMMUNITY_BASE, draw_add_button, on_more};
use super::{
    ButtonKind, CONTROL_H, HitId, HitZone, MANAGER_TAB_GALLERY, ManagerAvailableWidget,
    ManagerColors, ManagerConsentView, ManagerHostEvent, ManagerUiState, PageCtx, SpringVal,
    WindowRuntime, draw_group_card, draw_mac_button, draw_ui_paragraph_top, draw_ui_text,
    measure_ui_text, measure_wrapped_lines, more_order, permission_dot_color, solid, update_ui,
};
use crate::RenderError;
use crate::focus::FocusRect;

/// 社群小工具在清單上的 ID 前綴：與已安裝的同一個小工具分開，縮圖與展開狀態各自保留。
pub const COMMUNITY_ID_PREFIX: &str = "store:";

/// 社群區塊的內容（宿主提供；預設值為不顯示）。
#[derive(Debug, Clone, Default)]
pub struct ManagerCommunity {
    /// 內容的版本；宿主據此略過沒有改變的查詢
    pub revision: u64,
    /// 倉庫已設定：顯示社群區塊與它的設定
    pub enabled: bool,
    /// 沒有清單可列時的說明卡片（還沒同意連線、讀取中、無法使用）
    pub card: Option<CommunityCard>,
    /// 清單上方的提示（離線、清單太舊），旁邊有「重試」
    pub notice: Option<String>,
    /// 第一段標題後面的說明（「由其他使用者製作 · 清單更新於…」）
    pub note: String,
    /// 清單最下面的說明
    pub footer: String,
    /// 清單上的小工具（每一項的 `community` 都有內容）
    pub widgets: Vec<ManagerAvailableWidget>,
    /// 已安裝的小工具中從社群安裝的（ID）：小工具庫裡在名稱後面標示
    pub installed: BTreeSet<String>,
    /// 「自動檢查社群小工具」開啟中
    pub auto_check: bool,
}

/// 沒有清單時的說明卡片；按鈕永遠在同一個位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommunityCard {
    /// 標題
    pub title: String,
    /// 說明，一項一段
    pub paragraphs: Vec<String>,
    /// 按鈕文字
    pub button: String,
    /// 正在連線：按鈕停用
    pub busy: bool,
}

/// 一個社群小工具在清單上的狀態與說明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommunityWidget {
    /// 小工具 ID（沒有 [`COMMUNITY_ID_PREFIX`]）
    pub id: String,
    /// 作者的 GitHub 帳號
    pub author: String,
    /// 目前的狀態
    pub state: CommunityState,
    /// 按下安裝或更新之前要顯示的同意面板；`None` 表示不必再問（更新沒有新增權限）
    pub consent: Option<ConsentSummary>,
    /// 這個小工具可以做的事
    pub permissions: Vec<PermissionItem>,
    /// 接在權限後面的一句：它不能做的事
    pub limits: String,
    /// 作者、版本等資訊
    pub facts: Vec<CommunityFact>,
}

/// 一列資訊；有 `url` 時是連結。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommunityFact {
    /// 名稱
    pub label: String,
    /// 內容
    pub value: String,
    /// 點選後以瀏覽器開啟的網址
    pub url: Option<String>,
}

/// 一列的狀態：決定按鈕、按鈕左邊的文字與名稱後面的標記。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommunityState {
    /// 可以安裝
    Install,
    /// 下載中（0–100）；按下即停止
    Downloading(u8),
    /// 已下載，正在這台電腦上編譯與安裝
    Processing,
    /// 已安裝，而且是最新的
    Installed,
    /// 有新版本，不需要更多權限
    Update {
        /// 目前的版本
        from: String,
        /// 新的版本
        to: String,
    },
    /// 有新版本，但多要了幾項權限
    UpdateAsks {
        /// 新增的權限數
        added: usize,
    },
    /// 沒有安裝成功的原因
    Failed {
        /// 給使用者看的原因
        reason: String,
        /// 舊的版本還在
        installed: bool,
    },
    /// 倉庫停用了已安裝的這個版本
    Disabled {
        /// 給使用者看的原因
        reason: String,
    },
    /// 這個版本要更新的 `DeskKit` 才能執行
    NeedsNewerApp {
        /// 舊的版本還在
        installed: bool,
    },
}

/// 使用者在社群區塊做的事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommunityCommand {
    /// 「連線並瀏覽」或「重試」
    Connect,
    /// 安裝或更新（需要同意時，使用者已在同意面板按下「安裝」）
    Install(String),
    /// 停止下載
    Cancel(String),
    /// 切換「自動檢查社群小工具」
    SetAutoCheck(bool),
}

/// 一列右邊固定位置的按鈕。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowButton {
    /// 文字按鈕
    Label(&'static str),
    /// 停用的文字按鈕
    Busy(&'static str),
    /// 進度環，按下即停止
    Ring(u8),
}

impl ManagerCommunity {
    /// 小工具依名稱排列（與官方那一段相同的規則）。
    pub(super) fn ordered(mut self) -> Self {
        if !self.enabled {
            // 倉庫沒有設定：不論宿主給了什麼都不顯示
            return Self::default();
        }
        self.widgets = more_order(&self.widgets);
        self
    }
}

/// 需要留意的文字與標記：橘色；淺色主題用較深的橘色才看得清楚。
pub(super) fn caution_color(colors: &ManagerColors) -> ColorRgba {
    let dark_window = colors.window_bg.r + colors.window_bg.g + colors.window_bg.b < 1.5;
    if colors.high_contrast {
        colors.text_primary
    } else if dark_window {
        ColorRgba::new(1.0, 0.624, 0.039, 1.0)
    } else {
        ColorRgba::new(0.66, 0.33, 0.0, 1.0)
    }
}

/// 小工具庫裡，從社群安裝的小工具名稱後面的標記。
pub const LIBRARY_TAG: &str = "社群";

impl CommunityState {
    /// 固定位置上的按鈕；沒有可以做的事時為 `None`。
    #[must_use]
    pub const fn button(&self) -> Option<RowButton> {
        Some(match self {
            Self::Install => RowButton::Label("安裝"),
            Self::Downloading(percent) => RowButton::Ring(*percent),
            Self::Processing => RowButton::Busy("處理中…"),
            Self::Update { .. } => RowButton::Label("更新"),
            Self::UpdateAsks { .. } => RowButton::Label("檢視更新…"),
            Self::Failed { .. } => RowButton::Label("重試"),
            Self::Disabled { .. } => RowButton::Label(ui_copy::LABEL_UNINSTALL),
            Self::Installed | Self::NeedsNewerApp { .. } => return None,
        })
    }

    /// 按鈕左邊的文字。
    #[must_use]
    pub fn beside(&self) -> Option<String> {
        match self {
            Self::Downloading(percent) => Some(format!("下載中 {percent}%")),
            Self::Update { from, to } => Some(format!("{from} → {to}")),
            Self::UpdateAsks { added } => Some(format!("多要 {added} 項權限")),
            Self::NeedsNewerApp { .. } => Some("需要較新的 DeskKit".to_string()),
            _ => None,
        }
    }

    /// 名稱後面的標記。
    #[must_use]
    pub const fn tag(&self) -> Option<&'static str> {
        match self {
            Self::Disabled { .. } => Some("已停用"),
            Self::Installed
            | Self::Update { .. }
            | Self::UpdateAsks { .. }
            | Self::Failed {
                installed: true, ..
            }
            | Self::NeedsNewerApp { installed: true } => Some("已安裝"),
            _ => None,
        }
    }

    /// 取代說明的一句話：`(文字, 是不是失敗)`。
    #[must_use]
    pub fn trouble(&self) -> Option<(&str, bool)> {
        match self {
            Self::Failed { reason, .. } => Some((reason, true)),
            Self::Disabled { reason } => Some((reason, false)),
            _ => None,
        }
    }

    /// 有更新等著使用者處理（計入側邊欄的數字）。
    #[must_use]
    pub const fn has_update(&self) -> bool {
        matches!(self, Self::Update { .. } | Self::UpdateAsks { .. })
    }
}

impl ManagerUiState {
    /// 第 `w` 項的社群資料；官方與已安裝的小工具為 `None`。
    pub(super) fn community_widget(&self, w: usize) -> Option<Arc<CommunityWidget>> {
        self.more(w)?.community.clone()
    }

    /// 「更多小工具」旁邊的數字：可以安裝的官方小工具，加上有更新的社群小工具。
    pub(super) fn more_count(&self) -> usize {
        let updates = self.community.widgets.iter().filter(|more| {
            let widget = more.community.as_ref();
            widget.is_some_and(|widget| widget.state.has_update())
        });
        self.available.len() + updates.count()
    }
}

/// 「自動檢查社群小工具」開關的動畫。
pub const CHECK_SPRING: &str = "community:check";

/// 清單換了以後，鍵盤焦點（`g<列>:…`）跟著同一個小工具；它不在了就沒有焦點。
fn follow_focus(
    key: &str,
    old: &[ManagerAvailableWidget],
    new: &[ManagerAvailableWidget],
) -> Option<String> {
    let id = |more: &ManagerAvailableWidget| more.entry.manifest.widget.id.clone();
    let row = key
        .strip_prefix('g')
        .and_then(|rest| rest.split_once(':'))
        .and_then(|(n, rest)| Some((n.parse::<usize>().ok()?.checked_sub(COMMUNITY_BASE)?, rest)));
    let Some((i, rest)) = row else {
        return Some(key.to_string());
    };
    let wanted = id(old.get(i)?);
    let row = new.iter().position(|more| id(more) == wanted)?;
    Some(format!("g{}:{rest}", COMMUNITY_BASE + row))
}

impl WindowRuntime<'_, '_> {
    /// 向宿主查詢社群區塊；有變化時回傳 `true`（需要重繪）。
    pub(super) fn poll_community(&mut self) -> bool {
        let ui = &self.ui;
        let visible = ui.community.enabled && ui.active_tab == MANAGER_TAB_GALLERY && on_more(ui);
        let mut fresh: Option<ManagerCommunity> = None;
        let _ = (self.on_event)(ManagerHostEvent::QueryCommunity {
            known: self.ui.community.revision,
            visible,
            fresh: &mut fresh,
        });
        let Some(view) = fresh else {
            return false;
        };
        let view = view.ordered();
        let old = std::mem::replace(&mut self.ui.community, view);
        let focus = &mut self.ui.focus.current;
        *focus = focus
            .take()
            .and_then(|key| follow_focus(&key, &old.widgets, &self.ui.community.widgets));
        self.ui.animating = true;
        true
    }

    /// 把使用者的操作交給宿主，並立刻顯示結果。
    pub(super) fn community_command(&mut self, command: CommunityCommand) {
        let _ = (self.on_event)(ManagerHostEvent::CommunityCommand(command));
        let _ = self.poll_community();
    }

    /// 切換「自動檢查社群小工具」。
    pub(super) fn toggle_community_check(&mut self) {
        let was = f32::from(u8::from(self.ui.community.auto_check));
        let mut spring = SpringVal::new(was);
        spring.set(1.0 - was);
        self.ui.springs.insert(CHECK_SPRING.to_string(), spring);
        let enable = !self.ui.community.auto_check;
        self.community_command(CommunityCommand::SetAutoCheck(enable));
        self.ui.animating = true;
    }

    /// 一列右邊的按鈕：依狀態安裝、更新、停止或解除安裝。連按兩下只算一次（第二下會落在換上來的
    /// 「停止」上）。
    pub(super) fn press_community_button(&mut self, w: usize, widget: &Arc<CommunityWidget>) {
        if self.repeated_press(&HitId::ShelfInstall(w)) {
            return;
        }
        match &widget.state {
            CommunityState::Downloading(_) => {
                self.community_command(CommunityCommand::Cancel(widget.id.clone()));
            }
            CommunityState::Disabled { .. } => {
                let installed = self.ui.widgets.iter();
                let row = { installed }.position(|e| e.manifest.widget.id == widget.id);
                if let Some(row) = row {
                    self.ask_uninstall(row);
                }
            }
            CommunityState::Install
            | CommunityState::Update { .. }
            | CommunityState::UpdateAsks { .. }
            | CommunityState::Failed { .. } => match &widget.consent {
                Some(summary) => {
                    self.ui.status_banner = None;
                    self.ui.consent_scroll = 0.0;
                    self.ui.consent = Some(ManagerConsentView {
                        summary: summary.clone(),
                        source_dir: String::new(),
                        community: Some(Arc::clone(widget)),
                    });
                }
                None => self.community_command(CommunityCommand::Install(widget.id.clone())),
            },
            CommunityState::Processing
            | CommunityState::Installed
            | CommunityState::NeedsNewerApp { .. } => {}
        }
        self.ui.animating = true;
    }

    /// 以瀏覽器開啟原始碼或審查紀錄。
    pub(super) fn open_community_link(&mut self, w: usize, fact: usize) {
        let url = self
            .ui
            .community_widget(w)
            .and_then(|widget| widget.facts.get(fact)?.url.clone());
        if let Some(url) = url {
            let _ = (self.on_event)(ManagerHostEvent::OpenExternalUrl(&url));
        }
    }
}

/// 同意面板標題下面的三行。
pub fn consent_lines(summary: &ConsentSummary, widget: &CommunityWidget) -> [String; 3] {
    [
        summary
            .replace_line()
            .unwrap_or_else(|| format!("版本 v{}（全新安裝）", summary.version)),
        format!("社群小工具 · 由 GitHub 帳號 {} 製作", widget.author),
        "內容與審查通過的版本相同才會安裝，並在這台電腦上編譯".to_string(),
    ]
}

/// 社群的每一列都在預覽與按鈕之間留這麼寬：狀態文字出現時預覽不會移動。
pub const ROW_SLOT: f32 = 176.0;

/// 按鈕朗讀的名稱與說明。
pub fn describe_button(name: &str, state: &CommunityState) -> (String, String) {
    let label = match state {
        CommunityState::Install => format!("安裝 {name}"),
        CommunityState::Downloading(percent) => format!("停止下載 {name}，已下載 {percent}%"),
        CommunityState::Processing => format!("{name}，處理中"),
        CommunityState::Update { .. } => format!("更新 {name}"),
        CommunityState::UpdateAsks { .. } => format!("檢視 {name} 的更新"),
        CommunityState::Failed { .. } => format!("重試安裝 {name}"),
        CommunityState::Disabled { .. } => format!("{} {name}", ui_copy::LABEL_UNINSTALL),
        CommunityState::Installed | CommunityState::NeedsNewerApp { .. } => name.to_string(),
    };
    let help = match state {
        CommunityState::Install => "先列出它需要的權限，同意後才會下載".to_string(),
        CommunityState::Processing => "正在這台電腦上編譯".to_string(),
        CommunityState::Failed { reason, .. } | CommunityState::Disabled { reason } => {
            reason.clone()
        }
        other => other.beside().unwrap_or_default(),
    };
    (label, help)
}

/// 列的朗讀名稱：名稱、來源與狀態。
pub fn describe_row(name: &str, widget: &CommunityWidget, looks: usize) -> String {
    let mut parts = vec![
        name.to_string(),
        format!("社群小工具，由 {} 製作", widget.author),
    ];
    parts.extend(widget.state.tag().map(str::to_string));
    parts.extend(widget.state.beside());
    parts.push(format!("{looks} 種樣式"));
    parts.join("，")
}

// ── 說明卡片與離線提示 ───────────────────────────────────────────────────────

const CARD_INSET: f32 = 20.0;
const PARAGRAPH_LINE: f32 = 19.0;
const PARAGRAPH_GAP: f32 = 7.0;
/// 段落與按鈕之間的距離。
const CARD_GAP: f32 = 40.0;
const NOTICE_BAR_H: f32 = 36.0;

/// 估得比實際排版窄一點，行數寧可多算。
fn lines(page: &PageCtx<'_>, text: &str, size: f32, width: f32) -> f32 {
    let lines = measure_wrapped_lines(page.dwrite(), text, size, 400, width);
    f32::from(u16::try_from(lines.max(1)).unwrap_or(u16::MAX))
}

const fn d2d(r: FocusRect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// 還沒有清單時的說明卡片。回傳底端。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
pub(super) unsafe fn paint_card(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    let Some(card) = ui.community.card.clone() else {
        return Ok(y);
    };
    let left = page.x0 + CARD_INSET;
    let button_w = super::button_width(page.dwrite(), &card.button).max(96.0);
    let button = D2D_RECT_F {
        left: page.x1 - CARD_INSET - button_w,
        top: y + CARD_INSET - 1.0,
        right: page.x1 - CARD_INSET,
        bottom: y + CARD_INSET - 1.0 + CONTROL_H,
    };
    let width = (button.left - CARD_GAP - left).clamp(120.0, 540.0);
    let heights: Vec<f32> = card
        .paragraphs
        .iter()
        .map(|text| lines(page, text, 12.5, width) * PARAGRAPH_LINE)
        .collect();
    let mut bottom = y + CARD_INSET + 22.0;
    for height in &heights {
        bottom += PARAGRAPH_GAP + height;
    }
    let bottom = bottom + CARD_INSET - 2.0;
    let bounds = FocusRect::new(page.x0, y, page.x1, bottom);
    let hit = HitId::CommunityConnect;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_group_card(page.ctx, d2d(bounds), page.colors)?;
        let title = D2D_RECT_F {
            left,
            top: y + CARD_INSET - 1.0,
            right: button.left - 12.0,
            bottom: y + CARD_INSET + 21.0,
        };
        let color = page.colors.text_primary;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &card.title,
            14.0,
            600,
            title,
            color,
            0,
        )?;
        let mut top = title.bottom;
        for (text, height) in card.paragraphs.iter().zip(&heights) {
            top += PARAGRAPH_GAP;
            let place = D2D_RECT_F {
                left,
                top,
                right: left + width + 2.0,
                bottom: top + height + 4.0,
            };
            let color = page.colors.text_secondary;
            draw_ui_paragraph_top(page.ctx, page.dwrite(), text, 12.5, place, color)?;
            top += height;
        }
        if card.busy {
            draw_mac_button(
                page.ctx,
                page.dwrite(),
                button,
                &card.button,
                ButtonKind::Disabled,
                false,
                page.colors,
            )?;
        } else {
            // 與「安裝」同一種樣子
            let place = FocusRect::new(button.left, button.top, button.right, button.bottom);
            let lit = ui.hovered.as_ref() == Some(&hit);
            draw_add_button(page, &card.button, place, lit)?;
        }
    }
    ui.info_zones.push(InfoZone {
        key: "community:card".to_string(),
        name: card.title,
        help: card.paragraphs.join(""),
        rect: FocusRect::new(bounds.left, bounds.top, button.left - 8.0, bounds.bottom),
        live: true,
    });
    ui.hits.push(HitZone {
        id: hit,
        rect: button,
    });
    Ok(bottom)
}

/// 清單最上面的離線提示與「重試」。回傳底端。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
pub(super) unsafe fn paint_notice_bar(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    let Some(text) = ui.community.notice.clone() else {
        return Ok(y);
    };
    let bounds = FocusRect::new(page.x0, y, page.x1, y + NOTICE_BAR_H);
    let hit = HitId::CommunityRetry;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    let retry = unsafe {
        draw_group_card(page.ctx, d2d(bounds), page.colors)?;
        let hovered = ui.hovered.as_ref() == Some(&hit);
        let retry = page.text_button_right(
            page.x1 - super::CARD_PAD,
            (y, NOTICE_BAR_H),
            "重試",
            (hovered, 8.0),
        )?;
        let place = D2D_RECT_F {
            left: page.x0 + super::CARD_PAD,
            right: retry.left - 8.0,
            ..d2d(bounds)
        };
        let color = page.colors.text_secondary;
        draw_ui_text(page.ctx, page.dwrite(), &text, 12.5, 400, place, color, 0)?;
        retry
    };
    ui.info_zones.push(InfoZone {
        key: "community:notice".to_string(),
        name: text,
        help: String::new(),
        rect: FocusRect::new(bounds.left, bounds.top, retry.left - 4.0, bounds.bottom),
        live: true,
    });
    ui.hits.push(HitZone {
        id: hit,
        rect: retry,
    });
    Ok(bounds.bottom)
}

/// 清單最下面的一句說明。回傳底端。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
pub(super) unsafe fn paint_footer(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    let text = ui.community.footer.clone();
    if text.is_empty() {
        return Ok(y);
    }
    let width = page.x1 - page.x0 - 4.0;
    let height = lines(page, &text, 12.0, width) * 18.0;
    let bounds = FocusRect::new(page.x0 + 2.0, y, page.x1, y + height);
    let color = page.colors.text_muted;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_paragraph_top(page.ctx, page.dwrite(), &text, 12.0, d2d(bounds), color)?;
    }
    ui.info_zones.push(InfoZone {
        key: "community:footer".to_string(),
        name: text,
        help: String::new(),
        rect: bounds,
        live: false,
    });
    Ok(bounds.bottom)
}

// ── 進度環 ───────────────────────────────────────────────────────────────────

/// 下載進度環，中間的方塊表示按下即停止。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
pub(super) unsafe fn paint_ring(
    page: &PageCtx<'_>,
    bounds: FocusRect,
    percent: u8,
    lit: bool,
) -> Result<(), RenderError> {
    let (cx, cy) = (
        f32::midpoint(bounds.left, bounds.right),
        f32::midpoint(bounds.top, bounds.bottom),
    );
    let radius = 8.5_f32;
    let colors = page.colors;
    let accent = if colors.high_contrast {
        colors.accent
    } else {
        colors.accent_ui
    };
    let track = D2D1_ELLIPSE {
        point: Vector2 { X: cx, Y: cy },
        radiusX: radius,
        radiusY: radius,
    };
    let share = f32::from(percent.min(100)) / 100.0;
    let steps = 48_u16;
    let points: Vec<Vector2> = (0..=steps)
        .map(|i| {
            let turn = share * f32::from(i) / f32::from(steps);
            let angle = std::f32::consts::TAU * turn - std::f32::consts::FRAC_PI_2;
            Vector2 {
                X: cx + radius * angle.cos(),
                Y: cy + radius * angle.sin(),
            }
        })
        .collect();
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let faint = ColorRgba {
            a: if colors.high_contrast { 1.0 } else { 0.18 },
            ..colors.text_primary
        };
        let width = if colors.high_contrast { 1.0 } else { 2.5 };
        let brush = solid(page.ctx, faint)?;
        page.ctx
            .DrawEllipse(&raw const track, &brush, width, page.stroke);
        if percent > 0 {
            update_ui::polyline(page, &points, accent, (2.5, false))?;
        }
        let half = if lit { 3.0 } else { 2.5 };
        let stop = D2D_RECT_F {
            left: cx - half,
            top: cy - half,
            right: cx + half,
            bottom: cy + half,
        };
        page.ctx
            .FillRectangle(&raw const stop, &solid(page.ctx, accent)?);
    }
    Ok(())
}

// ── 展開後的權限與資訊 ───────────────────────────────────────────────────────

const DETAIL_TOP: f32 = 10.0;
const DETAIL_BOTTOM: f32 = 18.0;
const DETAIL_HEADING_H: f32 = 26.0;
const DETAIL_TITLE_LINE: f32 = 18.0;
const DETAIL_TEXT_LINE: f32 = 16.0;
const DETAIL_ITEM_GAP: f32 = 12.0;
const DETAIL_COLUMN_GAP: f32 = 36.0;
const DETAIL_DOT_W: f32 = 14.0;
const FACT_H: f32 = 28.0;
/// 資訊欄的寬度；放不下兩欄時資訊接在權限下面。
const FACTS_W: f32 = 264.0;
const TWO_COLUMNS_MIN: f32 = 560.0;

/// 一段文字的位置（相對於說明區塊的頂端）與行數高度。
struct DetailItem {
    top: f32,
    title_h: f32,
    detail_h: f32,
}

/// 展開後說明區塊的版面。
struct DetailLayout {
    items: Vec<DetailItem>,
    limits_top: f32,
    limits_h: f32,
    /// 權限欄的寬度
    left_w: f32,
    /// 資訊欄的左緣與上緣
    facts: (f32, f32),
    height: f32,
}

fn layout_detail(page: &PageCtx<'_>, widget: &CommunityWidget, width: f32) -> DetailLayout {
    let two = width >= TWO_COLUMNS_MIN;
    let left_w = if two {
        width - FACTS_W - DETAIL_COLUMN_GAP
    } else {
        width
    };
    let text_w = left_w - DETAIL_DOT_W;
    let mut y = DETAIL_TOP + DETAIL_HEADING_H;
    let mut items = Vec::with_capacity(widget.permissions.len());
    for item in &widget.permissions {
        let title_lines = measure_wrapped_lines(page.dwrite(), &item.title, 13.0, 500, text_w);
        let title_h = f32::from(super::clamp_lines(title_lines, 2)) * DETAIL_TITLE_LINE;
        let detail_h = if item.detail.is_empty() {
            0.0
        } else {
            lines(page, &item.detail, 12.0, text_w) * DETAIL_TEXT_LINE
        };
        items.push(DetailItem {
            top: y,
            title_h,
            detail_h,
        });
        y += title_h + detail_h + DETAIL_ITEM_GAP;
    }
    let limits_h = if widget.limits.is_empty() {
        0.0
    } else {
        lines(page, &widget.limits, 12.0, text_w) * DETAIL_TEXT_LINE
    };
    let limits_top = y;
    let left_bottom = y + limits_h;
    let facts_top = if two {
        DETAIL_TOP
    } else {
        left_bottom + DETAIL_ITEM_GAP * 2.0
    };
    let rows = f32::from(u16::try_from(widget.facts.len()).unwrap_or(u16::MAX));
    let facts_bottom = facts_top + DETAIL_HEADING_H + rows * FACT_H;
    DetailLayout {
        items,
        limits_top,
        limits_h,
        left_w,
        facts: (if two { width - FACTS_W } else { 0.0 }, facts_top),
        height: left_bottom.max(facts_bottom) + DETAIL_BOTTOM,
    }
}

/// 說明區塊左右的留白，與展開的樣式對齊。
const DETAIL_INSET: f32 = super::gallery::ROW_PAD;

/// 清單寬度改變或換了內容時，重新量每個小工具展開後的說明高度（清單版面要用）。
pub(super) fn measure_details(page: &PageCtx<'_>, ui: &mut ManagerUiState) {
    let width = page.x1 - page.x0 - 2.0 * DETAIL_INSET;
    let key = (ui.community.revision, width.to_bits());
    if ui.community_heights.0 == key {
        return;
    }
    let heights = ui
        .community
        .widgets
        .iter()
        .map(|more| {
            let widget = more.community.as_ref();
            widget.map_or(0.0, |widget| layout_detail(page, widget, width).height)
        })
        .collect();
    ui.community_heights = (key, heights);
}

/// 展開後的權限與資訊，畫在 `area`（清單上這一列樣式下面的空間）。
///
/// # Safety
/// 必須在 `page.ctx` 的 `BeginDraw`／`EndDraw` 之間呼叫。
pub(super) unsafe fn paint_detail(
    page: &PageCtx<'_>,
    ui: &ManagerUiState,
    w: usize,
    widget: &CommunityWidget,
    area: FocusRect,
) -> Result<(), RenderError> {
    let left = area.left + DETAIL_INSET;
    let width = area.width() - 2.0 * DETAIL_INSET;
    let layout = layout_detail(page, widget, width);
    let colors = page.colors;
    let dwrite = page.dwrite();
    let at = |x: f32, y: f32, w: f32, h: f32| D2D_RECT_F {
        left: left + x,
        top: area.top + y,
        right: left + x + w,
        bottom: area.top + y + h,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let line = at(0.0, 0.0, width, 1.0);
        page.ctx
            .FillRectangle(&raw const line, &solid(page.ctx, colors.hairline)?);
        let heading = |text: &str, place: D2D_RECT_F| {
            let color = colors.text_secondary;
            draw_ui_text(page.ctx, dwrite, text, 12.0, 600, place, color, 0)
        };
        heading("這個小工具可以", at(0.0, DETAIL_TOP, layout.left_w, 18.0))?;
        for (item, place) in widget.permissions.iter().zip(&layout.items) {
            let dot = D2D1_ELLIPSE {
                point: Vector2 {
                    X: left + 4.0,
                    Y: area.top + place.top + DETAIL_TITLE_LINE * 0.5,
                },
                radiusX: 3.5,
                radiusY: 3.5,
            };
            let color = if colors.high_contrast {
                colors.text_primary
            } else {
                permission_dot_color(item.category)
            };
            page.ctx
                .FillEllipse(&raw const dot, &solid(page.ctx, color)?);
            let text_w = layout.left_w - DETAIL_DOT_W;
            let title = at(DETAIL_DOT_W, place.top, text_w, place.title_h);
            let color = if item.high_risk {
                colors.danger_text
            } else {
                colors.text_primary
            };
            super::draw_ui_text_in(
                page.ctx,
                dwrite,
                &item.title,
                super::TextStyle {
                    size: 13.0,
                    weight: 500,
                    align: 0,
                    wrap: true,
                    top: true,
                },
                title,
                color,
            )?;
            let detail = at(
                DETAIL_DOT_W,
                place.top + place.title_h,
                text_w,
                place.detail_h + 4.0,
            );
            let color = colors.text_secondary;
            draw_ui_paragraph_top(page.ctx, dwrite, &item.detail, 12.0, detail, color)?;
        }
        let indent = if widget.permissions.is_empty() {
            0.0
        } else {
            DETAIL_DOT_W
        };
        let limits = at(
            indent,
            layout.limits_top,
            layout.left_w - indent,
            layout.limits_h + 4.0,
        );
        let color = colors.text_secondary;
        draw_ui_paragraph_top(page.ctx, dwrite, &widget.limits, 12.0, limits, color)?;

        paint_facts(page, ui, (w, widget), (left, area.top, width), &layout)?;
    }
    Ok(())
}

/// 「資訊」欄：作者、原始碼、版本等，一項一列；`(left, area_top, width)` 為說明區塊的位置。
unsafe fn paint_facts(
    page: &PageCtx<'_>,
    ui: &ManagerUiState,
    (w, widget): (usize, &CommunityWidget),
    (left, area_top, width): (f32, f32, f32),
    layout: &DetailLayout,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let dwrite = page.dwrite();
    let at = |x: f32, y: f32, w: f32, h: f32| D2D_RECT_F {
        left: left + x,
        top: area_top + y,
        right: left + x + w,
        bottom: area_top + y + h,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let (x, top) = layout.facts;
        let facts_w = width - x;
        let place = at(x, top, facts_w, 18.0);
        let color = colors.text_secondary;
        draw_ui_text(page.ctx, dwrite, "資訊", 12.0, 600, place, color, 0)?;
        for (i, fact) in widget.facts.iter().enumerate() {
            let y = top + DETAIL_HEADING_H + f32::from(u16::try_from(i).unwrap_or(0)) * FACT_H;
            let row = at(x, y, facts_w, FACT_H);
            if i > 0 {
                let line = at(x, y, facts_w, 1.0);
                page.ctx
                    .FillRectangle(&raw const line, &solid(page.ctx, colors.hairline)?);
            }
            let color = colors.text_secondary;
            draw_ui_text(page.ctx, dwrite, &fact.label, 12.0, 400, row, color, 0)?;
            let label_w = measure_ui_text(dwrite, &fact.label, 12.0, 400);
            let value = D2D_RECT_F {
                left: row.left + label_w + 16.0,
                ..row
            };
            let linked = fact.url.is_some();
            let hovered = ui.hovered.as_ref() == Some(&HitId::CommunityLink(w, i));
            let color = if linked {
                if hovered {
                    super::link_hover_color(colors.link_text, colors.window_bg.r < 0.5)
                } else {
                    colors.link_text
                }
            } else {
                colors.text_primary
            };
            draw_ui_text(page.ctx, dwrite, &fact.value, 12.0, 500, value, color, 2)?;
        }
    }
    Ok(())
}

/// 展開後可以按的連結與朗讀內容（完全展開時才有）。
pub(super) fn detail_zones(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w: usize,
    widget: &CommunityWidget,
    area: FocusRect,
) {
    let left = area.left + DETAIL_INSET;
    let width = area.width() - 2.0 * DETAIL_INSET;
    let layout = layout_detail(page, widget, width);
    for (i, (item, place)) in widget.permissions.iter().zip(&layout.items).enumerate() {
        let top = area.top + place.top;
        let help = if item.high_risk {
            let mark = deskkit_common::consent::HIGH_RISK_MARK;
            format!("{mark}；{}", item.detail)
        } else {
            item.detail.clone()
        };
        ui.info_zones.push(InfoZone {
            key: format!("community:{}:permission:{i}", widget.id),
            name: format!("這個小工具可以：{}", item.title),
            help,
            rect: FocusRect::new(
                left,
                top,
                left + layout.left_w,
                top + place.title_h + place.detail_h,
            ),
            live: false,
        });
    }
    if !widget.limits.is_empty() {
        let top = area.top + layout.limits_top;
        ui.info_zones.push(InfoZone {
            key: format!("community:{}:limits", widget.id),
            name: widget.limits.clone(),
            help: String::new(),
            rect: FocusRect::new(left, top, left + layout.left_w, top + layout.limits_h),
            live: false,
        });
    }
    let (x, top) = layout.facts;
    for (i, fact) in widget.facts.iter().enumerate() {
        let y =
            area.top + top + DETAIL_HEADING_H + f32::from(u16::try_from(i).unwrap_or(0)) * FACT_H;
        let row = FocusRect::new(left + x, y, left + width, y + FACT_H);
        if fact.url.is_some() {
            let value_w = measure_ui_text(page.dwrite(), &fact.value, 12.0, 500).ceil();
            let link = FocusRect::new(
                (row.right - value_w - 6.0).max(row.left),
                row.top + 3.0,
                row.right + 6.0,
                row.bottom - 3.0,
            );
            ui.hits.push(HitZone {
                id: HitId::CommunityLink(w, i),
                rect: d2d(link),
            });
        } else {
            ui.info_zones.push(InfoZone {
                key: format!("community:{}:fact:{i}", widget.id),
                name: format!("{}：{}", fact.label, fact.value),
                help: String::new(),
                rect: row,
                live: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_state() -> Vec<CommunityState> {
        vec![
            CommunityState::Install,
            CommunityState::Downloading(42),
            CommunityState::Processing,
            CommunityState::Installed,
            CommunityState::Update {
                from: "1.0.2".to_string(),
                to: "1.1.0".to_string(),
            },
            CommunityState::UpdateAsks { added: 1 },
            CommunityState::Failed {
                reason: "沒有網路".to_string(),
                installed: false,
            },
            CommunityState::Disabled {
                reason: "連結有問題".to_string(),
            },
            CommunityState::NeedsNewerApp { installed: false },
        ]
    }

    #[test]
    fn every_button_has_a_spoken_name_with_the_widget() {
        for state in every_state() {
            let (name, _) = describe_button("喝水紀錄", &state);
            assert!(name.contains("喝水紀錄"), "{state:?}: {name}");
        }
        let (name, help) = describe_button("喝水紀錄", &CommunityState::UpdateAsks { added: 2 });
        assert_eq!(name, "檢視 喝水紀錄 的更新");
        assert_eq!(help, "多要 2 項權限");
    }

    #[test]
    fn only_states_with_something_to_do_have_a_button() {
        let none: Vec<_> = every_state()
            .into_iter()
            .filter(|s| s.button().is_none())
            .collect();
        assert_eq!(
            none,
            [
                CommunityState::Installed,
                CommunityState::NeedsNewerApp { installed: false }
            ]
        );
        assert_eq!(
            every_state().iter().filter(|s| s.has_update()).count(),
            2,
            "只有兩種更新會計入側邊欄"
        );
    }

    #[test]
    fn an_installed_version_keeps_its_tag_when_the_update_fails() {
        let failed = |installed| CommunityState::Failed {
            reason: String::new(),
            installed,
        };
        assert_eq!(failed(true).tag(), Some("已安裝"));
        assert_eq!(failed(false).tag(), None);
    }

    // ── 操作 ──

    use crate::manager_center::gallery_runtime::tests::shelf_input;
    use crate::manager_center::tests::{paint_offscreen, with_runtime};

    fn listed(id: &str, state: CommunityState, asks: bool) -> ManagerAvailableWidget {
        let mut entry = shelf_input().widgets[0].clone();
        entry.manifest.config.clear();
        entry.manifest.widget.id = format!("{COMMUNITY_ID_PREFIX}{id}");
        entry.manifest.widget.name = "喝水紀錄".to_string();
        entry.instance_key.clone_from(&entry.manifest.widget.id);
        let consent = ConsentSummary {
            widget_id: id.to_string(),
            name: "喝水紀錄".to_string(),
            version: deskkit_common::semver::Version::new(1, 2, 0),
            author: None,
            replaces_version: None,
            claims_official_id: false,
            items: Vec::new(),
            removed_titles: Vec::new(),
        };
        ManagerAvailableWidget {
            entry,
            removed: false,
            community: Some(Arc::new(CommunityWidget {
                id: id.to_string(),
                author: "example-mochi".to_string(),
                state,
                consent: asks.then_some(consent),
                permissions: Vec::new(),
                limits: "不能連網。".to_string(),
                facts: vec![
                    CommunityFact {
                        label: "作者".to_string(),
                        value: "example-mochi".to_string(),
                        url: None,
                    },
                    CommunityFact {
                        label: "原始碼".to_string(),
                        value: "在 GitHub 上檢視".to_string(),
                        url: Some("https://github.com/example-org/x".to_string()),
                    },
                ],
            })),
        }
    }

    fn more_page(community: ManagerCommunity) -> ManagerUiState {
        let mut input = shelf_input();
        input.community = community;
        let mut ui = ManagerUiState::from_input(&input, false, MANAGER_TAB_GALLERY);
        ui.entrance = SpringVal::new(1.0);
        ui.shelf.category = crate::manager_center::ia::SHELF_MORE.to_string();
        paint(&mut ui);
        ui
    }

    fn paint(ui: &mut ManagerUiState) {
        let gpu = crate::SharedGpuDevice::new_warp().expect("WARP device");
        paint_offscreen(&gpu, ui);
    }

    fn with(widgets: Vec<ManagerAvailableWidget>) -> ManagerCommunity {
        ManagerCommunity {
            enabled: true,
            widgets,
            ..ManagerCommunity::default()
        }
    }

    fn row_button(ui: &ManagerUiState) -> Option<(HitId, D2D_RECT_F)> {
        let zone = ui
            .hits
            .iter()
            .find(|zone| matches!(zone.id, HitId::ShelfInstall(_)))?;
        Some((zone.id.clone(), zone.rect))
    }

    /// 依序按下這些控制項，回傳宿主收到的社群操作；`known` 之後的查詢都沒有新內容。
    fn press(ui: ManagerUiState, hits: &[HitId]) -> Vec<CommunityCommand> {
        let sent = std::cell::RefCell::new(Vec::new());
        with_runtime(
            ui,
            &mut |event| {
                if let ManagerHostEvent::CommunityCommand(command) = event {
                    sent.borrow_mut().push(command);
                }
                false
            },
            |rt| {
                for hit in hits {
                    rt.handle_click(windows::Win32::Foundation::HWND::default(), hit.clone());
                }
            },
        );
        sent.into_inner()
    }

    #[test]
    fn nothing_is_shown_when_no_store_is_configured() {
        let hidden = ManagerCommunity {
            enabled: false,
            widgets: vec![listed("a.b.c", CommunityState::Install, true)],
            ..ManagerCommunity::default()
        };
        let ui = more_page(hidden);
        assert!(row_button(&ui).is_none());
        assert!(!ui.hits.iter().any(|z| z.id == HitId::CommunityConnect));
    }

    #[test]
    fn the_invite_connects_only_when_pressed_and_not_while_busy() {
        let card = |busy| ManagerCommunity {
            enabled: true,
            card: Some(CommunityCard {
                title: "瀏覽社群小工具".to_string(),
                paragraphs: vec!["說明".to_string()],
                button: "連線並瀏覽".to_string(),
                busy,
            }),
            ..ManagerCommunity::default()
        };
        assert_eq!(press(more_page(card(false)), &[]), []);
        let sent = press(more_page(card(false)), &[HitId::CommunityConnect]);
        assert_eq!(sent, [CommunityCommand::Connect]);
        let sent = press(more_page(card(true)), &[HitId::CommunityConnect]);
        assert_eq!(sent, []);
    }

    #[test]
    fn installing_asks_first_and_is_sent_once() {
        let ui = more_page(with(vec![listed("a.b.c", CommunityState::Install, true)]));
        let (install, _) = row_button(&ui).expect("install");
        assert!(
            press(ui, std::slice::from_ref(&install)).is_empty(),
            "先顯示同意面板"
        );
        let ui = more_page(with(vec![listed("a.b.c", CommunityState::Install, true)]));
        let sent = press(ui, &[install.clone(), HitId::ConsentInstall]);
        assert_eq!(sent, [CommunityCommand::Install("a.b.c".to_string())]);
        let ui = more_page(with(vec![listed("a.b.c", CommunityState::Install, true)]));
        assert_eq!(press(ui, &[install, HitId::ConsentCancel]), []);
    }

    #[test]
    fn an_update_without_new_permissions_starts_at_once_and_a_ring_stops_it() {
        let update = CommunityState::Update {
            from: "1.0.0".to_string(),
            to: "1.1.0".to_string(),
        };
        let ui = more_page(with(vec![listed("a.b.c", update, false)]));
        let (button, _) = row_button(&ui).expect("update");
        let sent = press(ui, &[button.clone(), button.clone()]);
        assert_eq!(
            sent,
            [CommunityCommand::Install("a.b.c".to_string())],
            "連按兩下只算一次"
        );
        let ui = more_page(with(vec![listed(
            "a.b.c",
            CommunityState::Downloading(5),
            false,
        )]));
        let sent = press(ui, &[button]);
        assert_eq!(sent, [CommunityCommand::Cancel("a.b.c".to_string())]);
    }

    #[test]
    fn the_button_keeps_its_right_edge_in_every_state() {
        let mut edges = Vec::new();
        for state in every_state() {
            let ui = more_page(with(vec![listed("a.b.c", state, false)]));
            edges.extend(row_button(&ui).map(|(_, rect)| rect.right));
        }
        assert!(edges.len() >= 6);
        assert!(
            edges.iter().all(|edge| (edge - edges[0]).abs() < 0.5),
            "{edges:?}"
        );
    }

    #[test]
    fn the_details_unfold_in_place_with_a_link_to_the_source() {
        let mut ui = more_page(with(vec![listed("a.b.c", CommunityState::Install, true)]));
        let link = |ui: &ManagerUiState| {
            let zone = ui
                .hits
                .iter()
                .find(|z| matches!(z.id, HitId::CommunityLink(_, 1)));
            zone.map(|zone| zone.id.clone())
        };
        assert!(link(&ui).is_none());
        let fold = ui
            .hits
            .iter()
            .find_map(|z| match &z.id {
                HitId::ShelfFold(w, mode) if *w >= COMMUNITY_BASE => Some((*w, mode.clone())),
                _ => None,
            })
            .expect("a row that unfolds");
        let id = super::super::gallery::ContentId {
            package: format!("{COMMUNITY_ID_PREFIX}a.b.c"),
            mode: fold.1,
        };
        super::super::gallery_paint::toggle_fold(&mut ui, &id);
        ui.springs.clear();
        paint(&mut ui);
        let hit = link(&ui).expect("a link");
        let opened = std::cell::RefCell::new(Vec::new());
        with_runtime(
            ui,
            &mut |event| {
                if let ManagerHostEvent::OpenExternalUrl(url) = event {
                    opened.borrow_mut().push(url.to_string());
                }
                false
            },
            |rt| rt.handle_click(windows::Win32::Foundation::HWND::default(), hit),
        );
        assert_eq!(*opened.borrow(), ["https://github.com/example-org/x"]);
    }

    #[test]
    fn keyboard_focus_follows_the_same_widget_when_the_list_changes() {
        let row = |id: &str| listed(id, CommunityState::Install, true);
        let old = [row("a.a.a"), row("b.b.b")];
        let new = [row("0.0.0"), row("a.a.a"), row("b.b.b")];
        let key = |n: usize| format!("g{}:install", COMMUNITY_BASE + n);
        assert_eq!(follow_focus(&key(1), &old, &new), Some(key(2)));
        assert_eq!(follow_focus(&key(0), &old, &new[2..]), None);
        assert_eq!(follow_focus("nav:1", &old, &new), Some("nav:1".to_string()));
    }
}
