//! 桌面網格磁吸、工作區邊界裁切、防重疊與桌面圖標避讓計算（純邏輯，零 Win32 副作用）。
//!
//! 嚴格遵守「單一網格 DIP 真相來源」原則：所有基準常數均直接引用 `deskkit_common`。

#![forbid(unsafe_code)]

use deskkit_common::{GRID_CELL_DIP, GRID_GAP_DIP, GRID_MARGIN_DIP, WidgetSize};

/// 螢幕像素或 DIP 矩形區域。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectI32 {
    /// 左上角 X
    pub x: i32,
    /// 左上角 Y
    pub y: i32,
    /// 寬度
    pub width: i32,
    /// 高度
    pub height: i32,
}

impl RectI32 {
    /// 建立矩形。
    #[must_use]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// 右邊界 X。
    #[must_use]
    pub const fn right(self) -> i32 {
        self.x + self.width
    }

    /// 下邊界 Y。
    #[must_use]
    pub const fn bottom(self) -> i32 {
        self.y + self.height
    }

    /// 檢查兩矩形是否重疊（含邊界內交集）。
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}

/// 有效縮放比的量化單位：`1/8`。
///
/// `72 DIP` 單元與 `16 DIP` 間距乘上 `1/8` 的整數倍必為整數像素，卡片像素尺寸因此恰好等於
/// 「DIP 尺寸 × 有效縮放比」，繪製內容與視窗邊界不會有捨入落差（不裁切、不留縫）。
const SCALE_QUANTUM: f32 = 8.0;

/// 把任意縮放比量化成最接近的 `1/8` 倍數（下限 `0.5`）。
#[must_use]
pub(crate) fn quantize_scale(scale: f32) -> f32 {
    let safe = if scale.is_finite() { scale } else { 1.0 };
    ((safe * SCALE_QUANTUM).round() / SCALE_QUANTUM).max(0.5)
}

/// 依螢幕工作區與系統 DPI 縮放比計算小工具的**有效縮放比**：
/// - 一般解析度（邏輯高度 `>= 720 DIP` 且寬度 `>= 1024 DIP`）等於系統縮放比；
/// - 緊湊螢幕（如 1366×768 @ 125%、1920×1080 @ 200%）按比例微縮（下限 `0.80`），避免卡片佔滿桌面。
///
/// 網格、視窗尺寸、繪製與點擊換算一律使用這個值，三者才會一致。
#[must_use]
pub(crate) fn effective_scale_for_monitor(work_area: RectI32, dpi_scale: f32) -> f32 {
    let base_scale = if dpi_scale.is_finite() {
        dpi_scale.max(0.5)
    } else {
        1.0
    };
    #[allow(clippy::cast_precision_loss)]
    let logical_h = (work_area.height as f32) / base_scale;
    #[allow(clippy::cast_precision_loss)]
    let logical_w = (work_area.width as f32) / base_scale;

    let compact_factor = if logical_h < 720.0 || logical_w < 1024.0 {
        (logical_h / 720.0).min(logical_w / 1024.0).clamp(0.80, 1.0)
    } else {
        1.0
    };
    quantize_scale(base_scale * compact_factor)
}

/// 桌面網格實體像素排版參數（由 `deskkit_common` DIP 常數乘以有效縮放比換算而來）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridConfig {
    /// 單一基礎網格單元大小 (px)
    pub cell_px: i32,
    /// 相鄰小工具間距 (px)
    pub gap_px: i32,
    /// 螢幕工作區安全內邊距 (px)
    pub margin_px: i32,
    /// 有效 DPI（`96 × 有效縮放比`）；小工具視窗必須以這個值繪製與換算點擊座標
    pub dpi: u32,
}

impl Default for GridConfig {
    fn default() -> Self {
        Self::for_dpi_scale(1.0)
    }
}

impl GridConfig {
    /// 依螢幕解析度與 DPI 縮放比自適應計算網格參數（見 [`effective_scale_for_monitor`]）。
    #[must_use]
    pub fn for_monitor(work_area: RectI32, dpi_scale: f32) -> Self {
        Self::for_dpi_scale(effective_scale_for_monitor(work_area, dpi_scale))
    }

    /// 依縮放比（例如 `1.0` = 96 DPI、`1.5` = 144 DPI）由 `deskkit_common` 唯一 DIP 常數換算實體像素網格。
    ///
    /// 縮放比會先量化為 `1/8` 的倍數（Windows 標準縮放 100%–500% 皆為 `1/4` 的倍數，不受影響）。
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub fn for_dpi_scale(dpi_scale: f32) -> Self {
        let scale = quantize_scale(dpi_scale);
        Self {
            cell_px: (GRID_CELL_DIP * scale).round() as i32,
            gap_px: (GRID_GAP_DIP * scale).round() as i32,
            margin_px: (GRID_MARGIN_DIP * scale).round() as i32,
            dpi: (96.0 * scale).round() as u32,
        }
    }

    /// 有效縮放比（`dpi / 96`）。
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn scale(self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// 依 DPI 縮放比例縮放目前網格參數。
    #[must_use]
    pub fn scaled(self, dpi_scale: f32) -> Self {
        Self::for_dpi_scale(self.scale() * dpi_scale.max(0.5))
    }

    /// 指定尺寸的小工具（含四周安全邊距）是否放得進這個工作區。
    #[must_use]
    pub const fn fits(self, size: WidgetSize, work_area: RectI32) -> bool {
        let (w, h) = self.widget_pixel_size(size);
        w + 2 * self.margin_px <= work_area.width && h + 2 * self.margin_px <= work_area.height
    }

    /// **嚴格放置**：回傳的矩形保證完全位於工作區內，且不與任何既有小工具或桌面圖示重疊；
    /// 找不到這樣的位置時回傳 `None`（呼叫端不得退回會重疊的位置）。
    ///
    /// - `desired` 為 `Some((x, y))`：先磁吸到最近網格點，空著就用，否則改用離它最近的空位；
    /// - `desired` 為 `None`：由右上往左下找第一個空位（避開左側常見的圖示區）。
    #[must_use]
    pub fn place_strict(
        self,
        desired: Option<(i32, i32)>,
        size: WidgetSize,
        work_area: RectI32,
        occupied_widgets: &[RectI32],
        desktop_icons: &[RectI32],
    ) -> Option<RectI32> {
        if !self.fits(size, work_area) {
            return None;
        }
        let Some((x, y)) = desired else {
            return self.find_non_overlapping_slot(
                size,
                work_area,
                occupied_widgets,
                desktop_icons,
            );
        };
        let candidate = self.snap_to_work_area(x, y, size, work_area);
        let blocked = occupied_widgets.iter().any(|r| r.intersects(candidate))
            || desktop_icons.iter().any(|r| r.intersects(candidate));
        if blocked {
            self.find_nearest_non_overlapping_slot(
                x,
                y,
                size,
                work_area,
                occupied_widgets,
                desktop_icons,
            )
        } else {
            Some(candidate)
        }
    }

    /// 計算指定 [`WidgetSize`] 在網格中的像素尺寸 `(width, height)`。
    #[must_use]
    #[allow(clippy::cast_possible_wrap)]
    pub const fn widget_pixel_size(self, size: WidgetSize) -> (i32, i32) {
        let (cols, rows) = size.grid_span();
        let cols_i = cols as i32;
        let rows_i = rows as i32;
        let w = cols_i * self.cell_px + (cols_i - 1) * self.gap_px;
        let h = rows_i * self.cell_px + (rows_i - 1) * self.gap_px;
        (w, h)
    }

    /// 將拖移座標磁吸對齊至最近的合法網格點，並確保完全落在螢幕工作區安全範圍內。
    #[must_use]
    pub fn snap_to_work_area(
        self,
        raw_x: i32,
        raw_y: i32,
        size: WidgetSize,
        work_area: RectI32,
    ) -> RectI32 {
        let (w, h) = self.widget_pixel_size(size);
        let step = (self.cell_px + self.gap_px).max(1);

        let origin_x = work_area.x + self.margin_px;
        let origin_y = work_area.y + self.margin_px;

        let col = ((raw_x - origin_x) + step / 2).div_euclid(step);
        let row = ((raw_y - origin_y) + step / 2).div_euclid(step);

        let max_x = (work_area.right() - self.margin_px - w).max(origin_x);
        let max_y = (work_area.bottom() - self.margin_px - h).max(origin_y);

        let snapped_x = (origin_x + col * step).clamp(origin_x, max_x);
        let snapped_y = (origin_y + row * step).clamp(origin_y, max_y);

        RectI32::new(snapped_x, snapped_y, w, h)
    }

    /// 將像素矩形轉為與 DPI 無關的邏輯網格座標 `(col, row)`（供原子化佈局持久化使用）。
    #[must_use]
    pub fn rect_to_grid_coords(self, rect: RectI32, work_area: RectI32) -> (i32, i32) {
        let step = (self.cell_px + self.gap_px).max(1);
        let origin_x = work_area.x + self.margin_px;
        let origin_y = work_area.y + self.margin_px;
        let col = ((rect.x - origin_x) + step / 2).div_euclid(step).max(0);
        let row = ((rect.y - origin_y) + step / 2).div_euclid(step).max(0);
        (col, row)
    }

    /// 由持久化邏輯網格座標 `(col, row)` 還原目前螢幕與 DPI 下的安全像素矩形。
    #[must_use]
    pub fn grid_coords_to_rect(
        self,
        col: i32,
        row: i32,
        size: WidgetSize,
        work_area: RectI32,
    ) -> RectI32 {
        let step = (self.cell_px + self.gap_px).max(1);
        let raw_x = work_area.x + self.margin_px + col.max(0) * step;
        let raw_y = work_area.y + self.margin_px + row.max(0) * step;
        self.snap_to_work_area(raw_x, raw_y, size, work_area)
    }

    /// 在工作區內尋找第一個**不與現有小工具與桌面圖標重疊**的合法落點（優先由右上往左下，避讓左側常見圖標區）。
    #[must_use]
    pub fn find_non_overlapping_slot(
        self,
        size: WidgetSize,
        work_area: RectI32,
        occupied_widgets: &[RectI32],
        desktop_icons: &[RectI32],
    ) -> Option<RectI32> {
        let (w, h) = self.widget_pixel_size(size);
        let step = (self.cell_px + self.gap_px).max(1);

        let min_x = work_area.x + self.margin_px;
        let min_y = work_area.y + self.margin_px;
        let max_x = work_area.right() - self.margin_px - w;
        let max_y = work_area.bottom() - self.margin_px - h;

        if max_x < min_x || max_y < min_y {
            return None;
        }

        let max_col = (max_x - min_x) / step;
        let max_row = (max_y - min_y) / step;

        for col in (0..=max_col).rev() {
            for row in 0..=max_row {
                let candidate = RectI32::new(min_x + col * step, min_y + row * step, w, h);
                let hits_widget = occupied_widgets.iter().any(|r| r.intersects(candidate));
                let hits_icon = desktop_icons.iter().any(|r| r.intersects(candidate));
                if !hits_widget && !hits_icon {
                    return Some(candidate);
                }
            }
        }
        None
    }

    /// 在工作區內尋找**距離 `(raw_x, raw_y)` 最近且不與任何其他小工具或桌面圖示重疊**的合法網格落點。
    ///
    /// 專供使用者拖移放開與桌面圖示閃避使用，確保小工具就近滑入最近空位而不突兀跳回角落。
    #[must_use]
    pub fn find_nearest_non_overlapping_slot(
        self,
        raw_x: i32,
        raw_y: i32,
        size: WidgetSize,
        work_area: RectI32,
        occupied_widgets: &[RectI32],
        desktop_icons: &[RectI32],
    ) -> Option<RectI32> {
        let (w, h) = self.widget_pixel_size(size);
        let step = (self.cell_px + self.gap_px).max(1);

        let min_x = work_area.x + self.margin_px;
        let min_y = work_area.y + self.margin_px;
        let max_x = work_area.right() - self.margin_px - w;
        let max_y = work_area.bottom() - self.margin_px - h;

        if max_x < min_x || max_y < min_y {
            return None;
        }

        let max_col = (max_x - min_x) / step;
        let max_row = (max_y - min_y) / step;

        let mut best: Option<(i64, RectI32)> = None;
        for col in 0..=max_col {
            for row in 0..=max_row {
                let cx = min_x + col * step;
                let cy = min_y + row * step;
                let candidate = RectI32::new(cx, cy, w, h);
                if occupied_widgets.iter().any(|r| r.intersects(candidate))
                    || desktop_icons.iter().any(|r| r.intersects(candidate))
                {
                    continue;
                }
                let dx = i64::from(cx - raw_x);
                let dy = i64::from(cy - raw_y);
                let dist_sq = dx * dx + dy * dy;
                if best.is_none_or(|(best_d, _)| dist_sq < best_d) {
                    best = Some((dist_sq, candidate));
                }
            }
        }
        best.map(|(_, r)| r)
    }
}

/// 工作區可容納的網格範圍 `(cols, rows)`：寬 `span` 格的小工具在欄 `col` 放得下，當且僅當
/// `col + span <= cols`（與 [`GridConfig::snap_to_work_area`] 的邊界一致）。版面匯出與螢幕對應
/// （`R-27`）以它描述每個螢幕的網格大小，不記錄解析度或裝置名稱。
#[must_use]
pub(crate) fn grid_extent(work_area: RectI32, cfg: GridConfig) -> (i32, i32) {
    let step = (cfg.cell_px + cfg.gap_px).max(1);
    let usable = |len: i32| ((len - 2 * cfg.margin_px + cfg.gap_px) / step).max(0);
    (usable(work_area.width), usable(work_area.height))
}

/// 即時拖移防碰撞解算：阻止小工具覆蓋桌面圖示或其他小工具，並沿無阻礙軸順滑側移。
#[must_use]
#[allow(dead_code)]
pub(crate) fn resolve_drag_position(
    proposed: RectI32,
    current: RectI32,
    obstacles: &[RectI32],
) -> RectI32 {
    let collides = |r: RectI32| obstacles.iter().any(|o| o.intersects(r));
    if !collides(proposed) {
        return proposed;
    }

    // 1. 優先嘗試單軸滑動（沿圖示或卡片外緣流暢貼邊滑行）
    let slide_x = RectI32::new(proposed.x, current.y, proposed.width, proposed.height);
    let slide_y = RectI32::new(current.x, proposed.y, proposed.width, proposed.height);
    let ok_x = !collides(slide_x);
    let ok_y = !collides(slide_y);
    match (ok_x, ok_y) {
        (true, true) => {
            let dx =
                i64::from(proposed.x - slide_x.x).pow(2) + i64::from(proposed.y - slide_x.y).pow(2);
            let dy =
                i64::from(proposed.x - slide_y.x).pow(2) + i64::from(proposed.y - slide_y.y).pow(2);
            return if dx <= dy { slide_x } else { slide_y };
        }
        (true, false) => return slide_x,
        (false, true) => return slide_y,
        (false, false) => {}
    }

    // 2. 若游標快速跨越阻擋物，尋找撞擊目標四邊外緣最近的無重疊貼邊位置
    if let Some(blocker) = obstacles.iter().find(|o| o.intersects(proposed)) {
        let tangents = [
            RectI32::new(
                blocker.x - proposed.width - 2,
                proposed.y,
                proposed.width,
                proposed.height,
            ),
            RectI32::new(
                blocker.right() + 2,
                proposed.y,
                proposed.width,
                proposed.height,
            ),
            RectI32::new(
                proposed.x,
                blocker.y - proposed.height - 2,
                proposed.width,
                proposed.height,
            ),
            RectI32::new(
                proposed.x,
                blocker.bottom() + 2,
                proposed.width,
                proposed.height,
            ),
        ];
        let mut best: Option<(i64, RectI32)> = None;
        for cand in tangents {
            if !collides(cand) {
                let d =
                    i64::from(cand.x - proposed.x).pow(2) + i64::from(cand.y - proposed.y).pow(2);
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, cand));
                }
            }
        }
        if let Some((_, rect)) = best {
            return rect;
        }
    }

    current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_extent_matches_the_last_slot_that_still_fits() {
        let grid = GridConfig::for_dpi_scale(1.0);
        let area = RectI32::new(0, 0, 1920, 1040);
        let (cols, rows) = grid_extent(area, grid);
        assert_eq!((cols, rows), (21, 11));
        // 2×2 放在最後一欄（cols - 2）剛好不被夾回；再往右一欄就會被夾回同一個位置
        let last = grid.grid_coords_to_rect(cols - 2, rows - 2, WidgetSize::Small2x2, area);
        assert_eq!(
            grid.rect_to_grid_coords(last, area),
            (cols - 2, rows - 2),
            "最後一格放得下"
        );
        assert!(last.right() <= area.right() - grid.margin_px);
        // 再往右下一格就超出安全邊距（只會被夾回工作區內，不在網格上）
        let step = grid.cell_px + grid.gap_px;
        assert!(last.right() + step > area.right() - grid.margin_px);
        assert!(last.bottom() + step > area.bottom() - grid.margin_px);
        assert_eq!(grid_extent(RectI32::new(0, 0, 10, 10), grid), (0, 0));
    }

    #[test]
    fn pixel_sizes_at_100pct_dpi_match_common_dip_truth() {
        let grid = GridConfig::for_dpi_scale(1.0);
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let (dip_w, dip_h) = size.dip_dimensions();
            let (px_w, px_h) = grid.widget_pixel_size(size);
            #[allow(clippy::cast_possible_truncation)]
            {
                assert_eq!(px_w, dip_w.round() as i32);
                assert_eq!(px_h, dip_h.round() as i32);
            }
        }
    }

    #[test]
    fn snaps_and_clamps_inside_work_area() {
        let grid = GridConfig::default();
        let work_area = RectI32::new(0, 0, 1920, 1040);

        let snapped = grid.snap_to_work_area(-50, 2000, WidgetSize::Small2x2, work_area);
        assert!(snapped.x >= work_area.x + grid.margin_px);
        assert!(snapped.bottom() <= work_area.bottom() - grid.margin_px);
    }

    #[test]
    fn avoids_desktop_icons_and_existing_widgets() {
        let grid = GridConfig::default();
        let work_area = RectI32::new(0, 0, 1920, 1040);

        let icons = vec![RectI32::new(20, 20, 80, 96)];
        let first = grid
            .find_non_overlapping_slot(WidgetSize::Medium4x2, work_area, &[], &icons)
            .expect("first slot");

        let second = grid
            .find_non_overlapping_slot(WidgetSize::Medium4x2, work_area, &[first], &icons)
            .expect("second slot");

        assert!(!first.intersects(second));
        assert!(!first.intersects(icons[0]));
        assert!(!second.intersects(icons[0]));
    }

    /// 常見桌面解析度（含超寬、4K 與直立螢幕）。
    const RESOLUTIONS: [(i32, i32); 15] = [
        (1280, 720),
        (1366, 768),
        (1440, 900),
        (1600, 900),
        (1920, 1080),
        (1920, 1200),
        (2560, 1080),
        (2560, 1440),
        (2880, 1800),
        (3440, 1440),
        (3840, 2160),
        (5120, 1440),
        (1080, 1920),
        (1440, 2560),
        (2160, 3840),
    ];
    /// Windows 顯示設定提供的縮放比，另加兩個自訂縮放值。
    const SCALES: [f32; 11] = [1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 3.0, 3.3, 3.5];
    const ALL_SIZES: [WidgetSize; 4] = [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ];

    /// 模擬工作區：螢幕扣掉底部 48 DIP 的工作列。
    #[allow(clippy::cast_possible_truncation)]
    fn work_area_of(res: (i32, i32), scale: f32) -> RectI32 {
        RectI32::new(0, 0, res.0, res.1 - (48.0 * scale).round() as i32)
    }

    /// 模擬桌面左側兩欄圖示（含安全邊距的佔位矩形）。
    #[allow(clippy::cast_possible_truncation)]
    fn icon_columns(work_area: RectI32, scale: f32) -> Vec<RectI32> {
        let cell_w = (76.0 * scale).round() as i32;
        let cell_h = (100.0 * scale).round() as i32;
        let mut icons = Vec::new();
        for col in 0..2 {
            let mut y = 0;
            while y + cell_h <= work_area.height {
                icons.push(RectI32::new(col * cell_w, y, cell_w, cell_h));
                y += cell_h;
            }
        }
        icons
    }

    fn inside_safe_area(grid: GridConfig, rect: RectI32, work_area: RectI32) -> bool {
        rect.x >= work_area.x + grid.margin_px
            && rect.y >= work_area.y + grid.margin_px
            && rect.right() <= work_area.right() - grid.margin_px
            && rect.bottom() <= work_area.bottom() - grid.margin_px
    }

    #[test]
    fn card_pixels_equal_dip_times_effective_scale_on_every_display() {
        for res in RESOLUTIONS {
            for scale in SCALES {
                let grid = GridConfig::for_monitor(work_area_of(res, scale), scale);
                let eff = grid.scale();
                // 有效縮放比是 1/8 的倍數，單元與間距換算後恰為整數像素
                assert!(
                    (eff * 8.0 - (eff * 8.0).round()).abs() < 1e-4,
                    "{res:?}@{scale}"
                );
                for size in ALL_SIZES {
                    let (dip_w, dip_h) = size.dip_dimensions();
                    let (px_w, px_h) = grid.widget_pixel_size(size);
                    #[allow(clippy::cast_precision_loss)]
                    {
                        assert!(
                            (px_w as f32 - dip_w * eff).abs() < 0.01
                                && (px_h as f32 - dip_h * eff).abs() < 0.01,
                            "{res:?}@{scale} {size:?}: {px_w}x{px_h} px vs {dip_w}x{dip_h} DIP × {eff}"
                        );
                    }
                }
                // 緊湊模式只會縮小、不會放大，且不低於系統縮放的 0.75 倍
                assert!(
                    eff <= quantize_scale(scale) + 1e-4,
                    "{res:?}@{scale} eff={eff}"
                );
                assert!(eff >= scale * 0.75, "{res:?}@{scale} eff={eff}");
            }
        }
    }

    #[test]
    fn strict_placement_never_overlaps_widgets_or_icons_on_any_display() {
        // 刻意要求遠超過桌面容量的數量：放不下時必須回傳 None，而不是疊在別人上面
        let request: Vec<WidgetSize> = (0..40).map(|i| ALL_SIZES[i % ALL_SIZES.len()]).collect();
        for res in RESOLUTIONS {
            for scale in SCALES {
                let work_area = work_area_of(res, scale);
                let grid = GridConfig::for_monitor(work_area, scale);
                let icons = icon_columns(work_area, scale);
                let mut placed: Vec<RectI32> = Vec::new();
                let mut rejected = 0usize;
                for (i, size) in request.iter().enumerate() {
                    // 一半用自動排列，一半模擬「還原到已被佔用的舊位置」
                    let desired = (i % 2 == 1).then(|| {
                        placed
                            .first()
                            .map_or((work_area.x, work_area.y), |r| (r.x, r.y))
                    });
                    match grid.place_strict(desired, *size, work_area, &placed, &icons) {
                        Some(rect) => {
                            assert!(
                                inside_safe_area(grid, rect, work_area),
                                "{res:?}@{scale} {size:?} 超出工作區: {rect:?}"
                            );
                            assert!(
                                placed.iter().all(|o| !o.intersects(rect)),
                                "{res:?}@{scale} {size:?} 與其他小工具重疊: {rect:?}"
                            );
                            assert!(
                                icons.iter().all(|ic| !ic.intersects(rect)),
                                "{res:?}@{scale} {size:?} 蓋住桌面圖示: {rect:?}"
                            );
                            placed.push(rect);
                        }
                        None => rejected += 1,
                    }
                }
                assert_eq!(placed.len() + rejected, request.len());
                // 只要 2×2 放得進工作區，就至少能放一個
                if grid.fits(WidgetSize::Small2x2, work_area)
                    && work_area.width > 4 * grid.widget_pixel_size(WidgetSize::Small2x2).0
                {
                    assert!(!placed.is_empty(), "{res:?}@{scale}");
                }
            }
        }
    }

    #[test]
    fn saved_grid_coordinates_round_trip_on_every_display() {
        for res in RESOLUTIONS {
            for scale in SCALES {
                let work_area = work_area_of(res, scale);
                let grid = GridConfig::for_monitor(work_area, scale);
                for size in ALL_SIZES {
                    if !grid.fits(size, work_area) {
                        continue;
                    }
                    let placed = grid.place_strict(None, size, work_area, &[], &[]);
                    assert!(placed.is_some(), "{res:?}@{scale} {size:?} 應可放置");
                    let Some(rect) = placed else {
                        continue;
                    };
                    let (col, row) = grid.rect_to_grid_coords(rect, work_area);
                    let restored = grid.grid_coords_to_rect(col, row, size, work_area);
                    assert_eq!(restored, rect, "{res:?}@{scale} {size:?}");
                }
            }
        }
    }

    #[test]
    fn oversized_widget_is_rejected_instead_of_spilling_out() {
        // 極小工作區：6×4 放不下時必須回傳 None
        let work_area = RectI32::new(0, 0, 500, 300);
        let grid = GridConfig::for_dpi_scale(1.0);
        assert!(!grid.fits(WidgetSize::XLarge6x4, work_area));
        assert_eq!(
            grid.place_strict(None, WidgetSize::XLarge6x4, work_area, &[], &[]),
            None
        );
        assert_eq!(
            grid.place_strict(Some((0, 0)), WidgetSize::XLarge6x4, work_area, &[], &[]),
            None
        );
        // 2×2 仍放得下
        assert!(
            grid.place_strict(None, WidgetSize::Small2x2, work_area, &[], &[])
                .is_some()
        );
    }

    #[test]
    fn full_desktop_rejects_further_widgets() {
        let work_area = RectI32::new(0, 0, 1280, 672);
        let grid = GridConfig::for_monitor(work_area, 1.0);
        let mut placed = Vec::new();
        while let Some(r) = grid.place_strict(None, WidgetSize::Medium4x2, work_area, &placed, &[])
        {
            placed.push(r);
            assert!(placed.len() < 200, "放置未收斂");
        }
        assert_ne!(placed, Vec::new());
        // 桌面已滿：即使指定落在既有卡片上，也不會回傳重疊位置
        let first = placed[0];
        assert_eq!(
            grid.place_strict(
                Some((first.x, first.y)),
                WidgetSize::Medium4x2,
                work_area,
                &placed,
                &[]
            ),
            None
        );
    }

    #[test]
    fn nearest_slot_and_live_drag_resolver_never_cover_desktop_icons() {
        let grid = GridConfig::default();
        let work_area = RectI32::new(0, 0, 1920, 1040);
        let icon = RectI32::new(20, 20, 96, 96);

        // 放開於圖示正上方時，應自動就近找尋最近且不重疊圖示的網格槽
        let nearest = grid
            .find_nearest_non_overlapping_slot(
                24,
                24,
                WidgetSize::Small2x2,
                work_area,
                &[],
                &[icon],
            )
            .expect("finds nearest free slot");
        assert!(!nearest.intersects(icon));
        assert!(nearest.x < 400 && nearest.y < 400);

        // 即時拖移撞向圖示時，沿外緣滑行且絕不覆蓋圖示
        let current = RectI32::new(140, 24, 160, 160);
        let proposed = RectI32::new(50, 24, 160, 160);
        let resolved = resolve_drag_position(proposed, current, &[icon]);
        assert!(!resolved.intersects(icon));
    }
}
