//! 統一原生 GPU 渲染與排版管線（Taffy + DirectWrite 真實量測 + Direct2D + `IDCompositionDevice3`/`IDCompositionSurface` + 自模糊桌布快取 + WARP 離屏驗證）。
//!
//! 遵循「按需重繪（On-Demand Rendering）」、「單一共享 GPU 裝置」與「單次全域 `Commit()` 零 `VSync` 阻塞」原則。

pub mod animator;
mod backdrop;
mod chart_motion;
mod composition_host;
pub mod device;
/// 鍵盤焦點模型（純邏輯）。
pub(crate) mod focus;
mod font_bytes;
mod glass;
pub(crate) mod icons;
pub(crate) mod icons_actions;
pub(crate) mod icons_home;
pub(crate) mod icons_metrics;
pub(crate) mod icons_services;
pub(crate) mod icons_time;
pub(crate) mod icons_weather;
mod ink_rows;
pub mod layout;
pub mod live_art;
pub mod manager_center;
mod moon_bake;
mod option_art;
pub mod painter;
pub mod panel;
pub mod photo;
pub mod photo_decode;
pub mod photo_exif;
mod scene_art;
pub mod stack_dots;
pub mod theme;
pub mod toast;
mod toast_crop;
pub mod toast_gesture;
pub mod typography;
mod vinyl_bake;
pub mod wallpaper;

use std::borrow::Cow;

use deskkit_common::{FlatUiNode, ThemeMode, UiNode, WidgetToneConfig};
use thiserror::Error;

pub use animator::{GAUGE_STEP, WidgetAnimator};
pub use device::SharedGpuDevice;
pub use icons::is_hover_only;
pub use layout::{
    ApproxTextMeasurer, DrawPrimitive, FrameDiffCache, LayoutIssueKind, PrimitiveKind,
    TextMeasurer, compute_layout_flat,
};
pub use manager_center::bench::{
    ManagerBench, ManagerBenchAct, ManagerBenchDrift, ManagerBenchReport,
};
pub use manager_center::{
    AutostartView, COMMUNITY_ID_PREFIX, CommunityCard, CommunityCommand, CommunityFact,
    CommunityState, CommunityWidget, HighContrastPalette, HomeToken, LauncherSheet,
    MANAGER_FIRST_WIDGET_TAB, MANAGER_FOCUS_APPEARANCE, MANAGER_FOCUS_SCENES,
    MANAGER_TAB_APPEARANCE, MANAGER_TAB_GALLERY, MANAGER_TAB_PACKAGES, MANAGER_WINDOW_CLASS_NAME,
    ManagerAccountAction, ManagerAccountCommand, ManagerAccountNotice, ManagerAccountOffers,
    ManagerAccountPage, ManagerAccountState, ManagerAccountStatus, ManagerAccountsView,
    ManagerActionTrigger, ManagerAvailableWidget, ManagerCenterInput, ManagerCenterResult,
    ManagerCommunity, ManagerConsentView, ManagerDesktopRequest, ManagerDragCancel,
    ManagerDragInput, ManagerDragStart, ManagerDragView, ManagerHomeCommand, ManagerHomeDevice,
    ManagerHomeFound, ManagerHomeScan, ManagerHomeScene, ManagerHomeState, ManagerHomeTask,
    ManagerHomeView, ManagerHostCallbacks, ManagerHostEvent, ManagerImportChoice,
    ManagerImportPrompt, ManagerInstanceAdd, ManagerKeyCheck, ManagerKeyState, ManagerLocalNeed,
    ManagerLocalSource, ManagerNotifyRow, ManagerNotifySystem, ManagerNotifyView,
    ManagerPreviewAccounts, ManagerPreviewFocus, ManagerPreviewHome, ManagerPreviewKey,
    ManagerPreviewList, ManagerPreviewOverlay, ManagerPreviewSection, ManagerPreviewThumbnail,
    ManagerRecoveryNotice, ManagerSceneCommand, ManagerSceneMessage, ManagerSceneRow,
    ManagerScenesView, ManagerSignInWait, ManagerStackEdit, ManagerStackMember, ManagerStackNotice,
    ManagerStackNoticeKind, ManagerStackUndo, ManagerStackView, ManagerStacksUpdate,
    ManagerStatusLine, ManagerStatusLinePreview, ManagerStatusLineState, ManagerTaskStatus,
    ManagerTextScaleLayout, ManagerThumbnail, ManagerThumbnailRequest, ManagerThumbnailStats,
    ManagerUpdateAction, ManagerUpdateActivity, ManagerUpdateCommand, ManagerUpdateProgress,
    ManagerUpdateTone, ManagerUpdateView, ManagerWidgetEntry, ManagerWidgetUpdate, OpenSheet,
    RECEIVER_KEY, SHARED_FIELD_PREFIX, SheetPoll, SheetRequest, TRY_UNVERIFIED_KEY,
    UNDO_REMOVAL_WINDOW, manager_instance_labels, manager_instance_mode, manager_instance_name,
    manager_text_scale_layout, manager_thumbnail_requests, open_sheet,
    render_manager_preview_png_with, show_manager_center,
};
pub use painter::{
    BenchSurface, Drawn, GpuImage, OffscreenRenderer, PaintResourceCache, ToastDrawCache,
    WidgetSurface,
};
pub use theme::verify_high_contrast_palettes;
pub use typography::FontSystem;
pub use wallpaper::{DesktopWallpaperBuild, WallpaperBlurCache};

/// 渲染引擎錯誤（明確區分 `DeviceLost` 以便觸發 GPU 重建自癒）。
#[derive(Debug, Error)]
pub enum RenderError {
    /// GPU 裝置遺失或驅動重設（`D2DERR_RECREATE_TARGET` / `DXGI_ERROR_DEVICE_REMOVED`），需重建 `SharedGpuDevice` 與 Surface
    #[error("GPU device lost or reset, recreation required: {0}")]
    DeviceLost(String),
    /// GPU 裝置初始化或繪製失敗
    #[error("GPU device operation failed: {0}")]
    DeviceInit(String),
    /// 排版計算失敗
    #[error("layout computation failed: {0}")]
    Layout(String),
}

/// 單幀渲染描述（供 Direct2D / `IDCompositionSurface` / WARP 離屏管線繪製）。
#[derive(Debug, Clone)]
pub struct RenderPacket<'a> {
    /// 目標寬度 (DIP)
    pub width_dip: f32,
    /// 目標高度 (DIP)
    pub height_dip: f32,
    /// 視窗 DPI 縮放比
    pub dpi_scale: f32,
    /// 目前主題
    pub theme: ThemeMode,
    /// 視窗於螢幕上的實體像素偏移 `(screen_x_px, screen_y_px)`（供自模糊桌布精準裁切背景）
    pub screen_origin_px: (i32, i32),
    /// 扁平化宣告式 UI 節點清單（WIT 0.2 格式）；逐幀繪製時借用既有節點，不需複製
    pub nodes: Cow<'a, [FlatUiNode]>,
    /// 卡片整體透明度（供進場淡入微動畫使用，預設 `1.0`）
    pub opacity: f32,
    /// macOS Sonoma 前景視窗開啟時的單色低干擾淡化係數（`0.0` 原色 → `1.0` 單色低干擾）
    pub sonoma_fade: f32,
    /// Smart Stack 的視覺狀態（頁碼圓點、換成員的內容轉場、疊放提示；`FP-31`）
    pub stack: StackVisual,
    /// 整卡縮放係數（進場浮現與拖移拿起的彈簧回饋，`1.0` 為原尺寸）
    pub scale: f32,
    /// 卡片四周透明外擴邊（DIP）；繪圖表面尺寸 = 卡片尺寸 + 2 × 外擴邊，`0.0` 表示不繪製投影
    pub outset_dip: f32,
    /// 拿起進度 (`0.0..=1.0`)：投影隨之加深、下移並擴散
    pub lift: f32,
    /// 各按鈕目前的懸停／按壓彈簧進度（未列出的按鈕視為靜止狀態）
    pub button_states: Vec<ButtonVisualState>,
    /// 高對比主題使用的系統色：`None` 表示繪製時讀取目前 Windows 的系統色（實機），
    /// 預覽與測試可注入固定配色（與管理中心的 `high_contrast_palette` 相同）
    pub high_contrast: Option<HighContrastPalette>,
    /// 使用者自訂之小工具卡片色調（色盤色相、著色強度、玻璃不透明度）
    pub tone: WidgetToneConfig,
    /// 使用者自訂之小工具字族名稱（`None` 或空字串代表使用系統預設 Apple 排印字體）
    pub font_family: Option<String>,
    /// 宿主提供的圖示磚點陣圖示（依按鈕 `action_id`；例如啟動器的 App 圖示），`None` 為沒有
    pub tile_images: Option<std::sync::Arc<TileImages>>,
    /// 宿主提供給 `photo:` 圖片的照片（相簿）；`None` 時照片的位置畫中性底色
    pub photos: Option<std::sync::Arc<photo::PhotoSet>>,
    /// 正在播放的專輯封面，給 `vinyl` 與 `cover` 圖形；`None` 時畫音符
    pub cover: Option<std::sync::Arc<photo::PhotoImage>>,
    /// 滑鼠停在這張卡片上的進度（`0.0..=1.0`）：`:hover` 按鈕的不透明度
    pub card_hover: f32,
}

/// 宿主提供給圖示磚的點陣圖示（BGRA、預乘 alpha、由上而下，每列 `width × 4` 位元組）。
///
/// 小工具（沙盒）看不到也指定不了這些像素：宿主依按鈕 `action_id` 對應，畫在圖示磚的位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileImage {
    /// 寬（像素）
    pub width: u32,
    /// 高（像素）
    pub height: u32,
    /// `width × height × 4` 位元組；以 `Arc` 共用，繪圖端以它的位址快取 GPU 點陣圖
    pub bgra: std::sync::Arc<[u8]>,
}

impl TileImage {
    /// 尺寸與像素長度一致、且不超過 512×512 時回傳 `Some`。
    #[must_use]
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Option<Self> {
        let expected = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?;
        (width > 0 && height > 0 && width <= 512 && height <= 512 && bgra.len() == expected).then(
            || Self {
                width,
                height,
                bgra: bgra.into(),
            },
        )
    }

    /// 四個角（各往內 1 像素）都幾乎不透明：滿版方形圖示（例如小算盤），繪製時要裁成圓角方形。
    #[must_use]
    pub fn has_opaque_corners(&self) -> bool {
        let (w, h) = (self.width as usize, self.height as usize);
        if w < 3 || h < 3 {
            return false;
        }
        [(1, 1), (w - 2, 1), (1, h - 2), (w - 2, h - 2)]
            .iter()
            .all(|&(x, y)| {
                self.bgra
                    .get((y * w + x) * 4 + 3)
                    .is_some_and(|a| *a >= 240)
            })
    }
}

/// 依按鈕 `action_id` 對應的圖示磚點陣圖示。
pub type TileImages = std::collections::HashMap<String, TileImage>;

/// Smart Stack 頁碼圓點（`FP-31`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StackIndicator {
    /// 作用中膠囊的位置（成員索引；換頁時以彈簧移動，可為小數）
    pub position: f32,
    /// 可用成員數
    pub total: usize,
    /// 整組不透明度（懸停或剛換頁時淡入）
    pub alpha: f32,
    /// 畫在卡片的哪一側（`FP-83`；繪製與點擊判定共用）
    pub side: stack_dots::DotSide,
}

/// Smart Stack 的卡片視覺狀態（`FP-31`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StackVisual {
    /// 頁碼圓點（不在堆疊中或完全隱形時為 `None`）
    pub indicator: Option<StackIndicator>,
    /// 換成員時內容的垂直位移 (DIP)；卡片外框與陰影不動
    pub content_offset_dip: f32,
    /// 換成員時內容的不透明度
    pub content_alpha: f32,
    /// 「放開以疊成堆疊」提示膠囊的不透明度（`0.0` 不繪製）
    pub drop_hint_alpha: f32,
    /// 疊放對象已在堆疊中（提示改為「放開以加入堆疊」）
    pub drop_hint_joins: bool,
    /// 提示畫在卡片上方（卡片在最下面一排、下方會被工作列擋住時）
    pub drop_hint_above: bool,
}

impl Default for StackVisual {
    fn default() -> Self {
        Self {
            indicator: None,
            content_offset_dip: 0.0,
            content_alpha: 1.0,
            drop_hint_alpha: 0.0,
            drop_hint_joins: false,
            drop_hint_above: false,
        }
    }
}

/// 單一按鈕的互動視覺狀態（由 [`WidgetAnimator`] 以彈簧平滑推進）。
#[derive(Debug, Clone, PartialEq)]
pub struct ButtonVisualState {
    /// 對應按鈕之 `action_id`
    pub action_id: String,
    /// 懸停進度 (`0.0..=1.0`)
    pub hover: f32,
    /// 按壓進度 (`0.0..=1.0`)
    pub press: f32,
    /// `:busy` 圖示的轉動圈數（`0.0..1.0`）；沒有在轉時為 `None`
    pub spin: Option<f32>,
    /// 剛完成的勾號不透明度（`0.0..=1.0`）
    pub check: f32,
    /// 開關圓鈕滑動中的位置（`0.0` 關、`1.0` 開）；停著時為 `None`，依圖示決定
    pub toggle: Option<f32>,
}

impl RenderPacket<'_> {
    /// 由樹狀 [`UiNode`] 建立標準渲染封包。
    #[must_use]
    pub fn from_tree(
        width_dip: f32,
        height_dip: f32,
        dpi_scale: f32,
        theme: ThemeMode,
        screen_origin_px: (i32, i32),
        root: &UiNode,
    ) -> Self {
        Self {
            width_dip,
            height_dip,
            dpi_scale,
            theme,
            screen_origin_px,
            nodes: Cow::Owned(root.to_flat_nodes()),
            opacity: 1.0,
            sonoma_fade: 0.0,
            stack: StackVisual::default(),
            scale: 1.0,
            outset_dip: 0.0,
            lift: 0.0,
            button_states: Vec::new(),
            high_contrast: None,
            tone: WidgetToneConfig::default(),
            font_family: None,
            tile_images: None,
            photos: None,
            cover: None,
            card_hover: 0.0,
        }
    }
}

#[cfg(test)]
mod tile_image_tests {
    use super::TileImage;

    #[test]
    fn tile_images_check_their_size() {
        assert!(TileImage::new(2, 2, vec![0; 16]).is_some());
        assert!(TileImage::new(2, 2, vec![0; 15]).is_none());
        assert!(TileImage::new(0, 0, Vec::new()).is_none());
        assert!(TileImage::new(513, 1, vec![0; 513 * 4]).is_none());
    }

    #[test]
    fn opaque_corners_are_detected() {
        let opaque = TileImage::new(6, 6, vec![255; 144]);
        assert!(opaque.is_some_and(|i| i.has_opaque_corners()));
        // 透明外形（只有中央不透明）
        let mut round = vec![0_u8; 144];
        for (x, y) in [(2, 2), (3, 2), (2, 3), (3, 3)] {
            round[(y * 6 + x) * 4 + 3] = 255;
        }
        assert!(TileImage::new(6, 6, round).is_some_and(|i| !i.has_opaque_corners()));
        // 只有一個角透明也不算
        let mut one = vec![255_u8; 144];
        one[(4 * 6 + 4) * 4 + 3] = 0;
        assert!(TileImage::new(6, 6, one).is_some_and(|i| !i.has_opaque_corners()));
        assert!(TileImage::new(2, 2, vec![255; 16]).is_some_and(|i| !i.has_opaque_corners()));
    }
}
