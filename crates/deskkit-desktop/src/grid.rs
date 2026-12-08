//! 桌面網格磁吸、工作區邊界裁切、防重疊與桌面圖標避讓計算（純邏輯，零 Win32 副作用）。

#![forbid(unsafe_code)]

use deskkit_common::WidgetSize;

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

/// 桌面網格排版參數。
#[derive(Debug, Clone, Copy)]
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
        Self {
            cell_px: 80,
            gap_px: 16,
            margin_px: 20,
        }
    }
}

impl GridConfig {
    /// 依 DPI 縮放比例（例如 `1.5` = 150%）等比縮放網格參數。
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

    /// 在工作區內尋找第一個**不與現有小工具與桌面圖標重疊**的合法落點（優先由右上往左下，仿 macOS 避讓左側常見圖標區）。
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

        // 優先從右側往左側掃描，天然避開 Windows 左側常見桌面圖標列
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
}

#[cfg(test)]
mod tests {
    use super::*;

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

        // 假設左上角已有桌面圖標，右上角已放置一個小工具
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
}
