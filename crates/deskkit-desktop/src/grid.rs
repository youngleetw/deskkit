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

/// 桌面網格實體像素排版參數（由 `deskkit_common` DIP 常數乘以螢幕 DPI 換算而來）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridConfig {
    /// 單一基礎網格單元大小 (px)
    pub cell_px: i32,
    /// 相鄰小工具間距 (px)
    pub gap_px: i32,
    /// 螢幕工作區安全內邊距 (px)
    pub margin_px: i32,
}

impl Default for GridConfig {
    fn default() -> Self {
        Self::for_dpi_scale(1.0)
    }
}

impl GridConfig {
    /// 依螢幕解析度與 DPI 縮放比自適應計算網格參數：
    /// - 一般解析度（邏輯高度 `>= 720 DIP`）嚴格維持 1:1 macOS 網格物理比例；
    /// - 緊湊低解析度或超高縮放比螢幕（如 1366×768 @ 125%）自動按比例微縮（下限 `0.80`），避免卡片超出可視範圍。
    #[must_use]
    pub fn for_monitor(work_area: RectI32, dpi_scale: f32) -> Self {
        let base_scale = dpi_scale.max(0.5);
        #[allow(clippy::cast_precision_loss)]
        let logical_h = (work_area.height as f32) / base_scale;
        #[allow(clippy::cast_precision_loss)]
        let logical_w = (work_area.width as f32) / base_scale;

        let compact_factor = if logical_h < 720.0 || logical_w < 1024.0 {
            (logical_h / 720.0).min(logical_w / 1024.0).clamp(0.80, 1.0)
        } else {
            1.0
        };
        Self::for_dpi_scale(base_scale * compact_factor)
    }

    /// 依螢幕 DPI 縮放比（例如 `1.0` = 96 DPI、`1.5` = 144 DPI）由 `deskkit_common` 唯一 DIP 常數換算實體像素網格。
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn for_dpi_scale(dpi_scale: f32) -> Self {
        let scale = dpi_scale.max(0.5);
        Self {
            cell_px: (GRID_CELL_DIP * scale).round() as i32,
            gap_px: (GRID_GAP_DIP * scale).round() as i32,
            margin_px: (GRID_MARGIN_DIP * scale).round() as i32,
        }
    }

    /// 依 DPI 縮放比例縮放目前網格參數。
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    pub fn scaled(self, dpi_scale: f32) -> Self {
        let scale = dpi_scale.max(0.5);
        Self {
            cell_px: ((self.cell_px as f32) * scale).round() as i32,
            gap_px: ((self.gap_px as f32) * scale).round() as i32,
            margin_px: ((self.margin_px as f32) * scale).round() as i32,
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

/// 即時拖移防碰撞解算：阻止小工具覆蓋桌面圖示或其他小工具，並沿無阻礙軸順滑側移。
#[must_use]
pub fn resolve_drag_position(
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
