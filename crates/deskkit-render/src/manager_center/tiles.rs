//! 圖磚選項（`presentation = "tiles"` 與「尺寸」）：上方示意圖、下方短標籤，選中的有強調色外框與勾選標記。
//!
//! 版面是純計算（[`TileGrid`]），列高、繪製與命中區共用同一份結果。

#![allow(unsafe_code)]

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;

use super::{
    ManagerColors, PageCtx, TextStyle, draw_ui_text, draw_ui_text_in, scale_alpha, solid,
    stroke_inset_rounded,
};
use crate::RenderError;
use crate::icons::{IconSurface, draw_vector_icon_on};
use crate::option_art::{ART_H, ART_W, ArtColors, ArtPen, COMPACT_H, COMPACT_W, Picture};

/// 圖磚的水平間距（DIP）。
pub(super) const GAP_X: f32 = 10.0;
/// 換行時的垂直間距（DIP）。
const GAP_Y: f32 = 10.0;
/// 圖片下方的標籤高度（DIP）。
pub(super) const LABEL_H: f32 = 20.0;
/// 圖片外框的圓角（DIP）。
pub(super) const RADIUS: f32 = 9.0;
/// 圖磚列的上下內距（DIP）。
pub(super) const PAD_Y: f32 = 10.0;
/// 標題獨立一行時的高度（DIP）。
pub(super) const TITLE_H: f32 = 24.0;
/// 標題與圖磚同一列時的最小間距（DIP）。
const TITLE_GAP: f32 = 24.0;

/// 圖磚的排列：超過一列時每列數量盡量平均（7 個排成 4 + 3，不排成 5 + 2）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TileGrid {
    count: usize,
    cols: usize,
    tile_w: f32,
    pic_h: f32,
}

#[allow(clippy::cast_precision_loss)]
impl TileGrid {
    /// 在 `width` 內排列 `count` 個圖磚。
    fn fit(count: usize, compact: bool, width: f32) -> Self {
        let (tile_w, pic_h) = if compact {
            (COMPACT_W, COMPACT_H)
        } else {
            (ART_W, ART_H)
        };
        let count = count.max(1);
        let mut max_cols = 1;
        while max_cols < count && (max_cols + 1) as f32 * (tile_w + GAP_X) - GAP_X <= width {
            max_cols += 1;
        }
        let rows = count.div_ceil(max_cols);
        Self {
            count,
            cols: count.div_ceil(rows),
            tile_w,
            pic_h,
        }
    }

    /// 標題寬 `title_w`、內容寬 `inner` 時的排列；第二個值為標題是否獨立一行。
    /// 標題在左、圖磚在右；這樣會多換一行時才把標題移到上方。
    pub(super) fn place(count: usize, compact: bool, title_w: f32, inner: f32) -> (Self, bool) {
        let stacked = Self::fit(count, compact, inner);
        let room = inner - title_w - TITLE_GAP;
        let inline = Self::fit(count, compact, room);
        if inline.rows() <= stacked.rows() && inline.width() <= room {
            (inline, false)
        } else {
            (stacked, true)
        }
    }

    /// 「尺寸」的圖磚：標題固定在左側；放不下時先略微變窄，太窄才換成兩列。
    pub(super) fn sizes(count: usize, title_w: f32, inner: f32) -> Self {
        /// 最寬的 6×4 圖形兩側仍有留白。
        const MIN_W: f32 = 50.0;
        let room = inner - title_w - TITLE_GAP;
        let count = count.max(1);
        let each = ((room + GAP_X) / count as f32 - GAP_X).min(COMPACT_W);
        if each < MIN_W {
            return Self::fit(count, true, room);
        }
        Self {
            count,
            cols: count,
            tile_w: each,
            pic_h: COMPACT_H,
        }
    }

    const fn rows(&self) -> usize {
        self.count.div_ceil(self.cols)
    }

    pub(super) fn width(&self) -> f32 {
        self.cols as f32 * (self.tile_w + GAP_X) - GAP_X
    }

    pub(super) fn height(&self) -> f32 {
        self.rows() as f32 * (self.pic_h + LABEL_H + GAP_Y) - GAP_Y
    }

    /// 第 `i` 個圖磚（圖片加標籤）的範圍，左上角為 `origin`。
    pub(super) fn tile(&self, origin: (f32, f32), i: usize) -> D2D_RECT_F {
        let left = origin.0 + (i % self.cols) as f32 * (self.tile_w + GAP_X);
        let top = origin.1 + (i / self.cols) as f32 * (self.pic_h + LABEL_H + GAP_Y);
        D2D_RECT_F {
            left,
            top,
            right: left + self.tile_w,
            bottom: top + self.pic_h + LABEL_H,
        }
    }
}

/// 一個圖磚的內容與狀態。
pub(super) struct Tile<'a> {
    pub label: &'a str,
    /// 沒有圖片時在圖片的位置顯示標籤文字
    pub picture: Option<&'a Picture>,
    pub selected: bool,
    pub hovered: bool,
}

/// 示意圖的顏色；圖示與尺寸只在選中時用強調色。
fn art_colors(colors: &ManagerColors, compact: bool, selected: bool) -> ArtColors {
    let fg = colors.text_primary;
    let surface = IconSurface {
        high_contrast: colors.high_contrast,
        light_surface: fg.r + fg.g + fg.b < 1.5,
    };
    if colors.high_contrast {
        // 高對比只用系統色；紅與綠比照卡片改為連結色與強調色，漲跌配色的圖磚才分得出來
        let accent = if compact && !selected {
            fg
        } else {
            colors.accent
        };
        return ArtColors {
            strong: fg,
            soft: if compact { accent } else { fg },
            track: scale_alpha(fg, 0.3),
            accent,
            green: accent,
            red: colors.link_text,
            surface,
        };
    }
    let accent = if compact && !selected {
        scale_alpha(fg, 0.6)
    } else {
        colors.accent
    };
    ArtColors {
        strong: scale_alpha(fg, 0.9),
        soft: if compact {
            accent
        } else {
            scale_alpha(fg, 0.4)
        },
        track: scale_alpha(fg, 0.15),
        accent,
        green: colors.status_on,
        red: colors.danger_text,
        surface,
    }
}

/// 畫一個圖磚。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
pub(super) unsafe fn paint_tile(
    page: &PageCtx<'_>,
    rect: D2D_RECT_F,
    tile: &Tile<'_>,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let pic = D2D_RECT_F {
        bottom: rect.bottom - LABEL_H,
        ..rect
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect: pic,
            radiusX: RADIUS,
            radiusY: RADIUS,
        };
        if !colors.high_contrast {
            page.ctx
                .FillRoundedRectangle(&raw const rr, &solid(page.ctx, colors.seg_track)?);
            if tile.hovered && !tile.selected {
                page.ctx
                    .FillRoundedRectangle(&raw const rr, &solid(page.ctx, colors.control_hover)?);
            }
        }
        if let Some(picture) = tile.picture {
            paint_picture(page, pic, picture, tile.selected)?;
        } else {
            draw_ui_text_in(
                page.ctx,
                page.dwrite(),
                tile.label,
                TextStyle {
                    size: 12.0,
                    weight: 500,
                    align: 1,
                    wrap: true,
                    top: false,
                },
                D2D_RECT_F {
                    left: pic.left + 6.0,
                    right: pic.right - 6.0,
                    ..pic
                },
                colors.text_primary,
            )?;
        }
        let label = if tile.picture.is_some() {
            tile.label
        } else {
            ""
        };
        paint_frame(page, rect, label, tile.selected, tile.hovered)
    }
}

/// 圖磚的外框、勾選標記與下方標籤（圖片由呼叫端先畫好）。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
pub(super) unsafe fn paint_frame(
    page: &PageCtx<'_>,
    rect: D2D_RECT_F,
    label: &str,
    selected: bool,
    hovered: bool,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let pic = D2D_RECT_F {
        bottom: rect.bottom - LABEL_H,
        ..rect
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if selected {
            stroke_inset_rounded(page.ctx, pic, RADIUS, colors.accent_ui, 2.0)?;
            paint_check(page, pic)?;
        } else if colors.high_contrast || hovered {
            stroke_inset_rounded(page.ctx, pic, RADIUS, colors.control_border, 1.0)?;
        }
        if label.is_empty() {
            return Ok(());
        }
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            label,
            11.5,
            if selected { 600 } else { 400 },
            D2D_RECT_F {
                left: rect.left - GAP_X * 0.4,
                top: pic.bottom + 2.0,
                right: rect.right + GAP_X * 0.4,
                bottom: rect.bottom,
            },
            colors.text_primary,
            1,
        )
    }
}

/// 在 `pic` 範圍正中央畫示意圖（同一組混用兩種大小的圖時也置中）。
unsafe fn paint_picture(
    page: &PageCtx<'_>,
    pic: D2D_RECT_F,
    picture: &Picture,
    selected: bool,
) -> Result<(), RenderError> {
    let pen = ArtPen {
        ctx: page.ctx,
        gpu: page.gpu,
        stroke: page.stroke,
    };
    let art = art_colors(page.colors, picture.compact, selected);
    let (w, h) = if picture.compact {
        (COMPACT_W, COMPACT_H)
    } else {
        (ART_W, ART_H)
    };
    let origin = (
        f32::midpoint(pic.left, pic.right) - w * 0.5,
        f32::midpoint(pic.top, pic.bottom) - h * 0.5,
    );
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        pen.paint(&picture.shapes, origin, &art, |t| {
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                t.text,
                t.size,
                t.weight,
                t.rect,
                t.color,
                u8::from(t.center),
            )
        })
    }
}

/// 選中圖磚右下角的勾選標記（選取狀態不只靠外框顏色）。
unsafe fn paint_check(page: &PageCtx<'_>, pic: D2D_RECT_F) -> Result<(), RenderError> {
    const SIDE: f32 = 14.0;
    // 壓在外框的角落上，不蓋住圖片內容
    const OVERHANG: f32 = 4.0;
    let colors = page.colors;
    let badge = D2D_RECT_F {
        left: pic.right - SIDE + OVERHANG,
        top: pic.bottom - SIDE + OVERHANG,
        right: pic.right + OVERHANG,
        bottom: pic.bottom + OVERHANG,
    };
    let rr = D2D1_ROUNDED_RECT {
        rect: badge,
        radiusX: SIDE * 0.5,
        radiusY: SIDE * 0.5,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.ctx
            .FillRoundedRectangle(&raw const rr, &solid(page.ctx, colors.accent)?);
        draw_vector_icon_on(
            page.ctx,
            page.gpu,
            page.stroke,
            "checkmark",
            D2D_RECT_F {
                left: badge.left + 2.5,
                top: badge.top + 2.5,
                right: badge.right - 2.5,
                bottom: badge.bottom - 2.5,
            },
            colors.accent_text,
            IconSurface {
                high_contrast: colors.high_contrast,
                light_surface: false,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager_center::HighContrastPalette;

    #[test]
    fn rising_and_falling_prices_keep_different_colours_in_high_contrast() {
        for palette in [
            HighContrastPalette::high_contrast_black(),
            HighContrastPalette::high_contrast_white(),
        ] {
            let art = art_colors(&ManagerColors::high_contrast(&palette), false, false);
            assert_ne!(art.green, art.red);
            assert_ne!(art.track, art.accent);
        }
    }

    #[test]
    fn size_tiles_leave_room_for_the_title() {
        for (count, inner, cols) in [(4, 516.0, 4), (7, 516.0, 7), (7, 436.0, 4), (3, 436.0, 3)] {
            let grid = TileGrid::sizes(count, 26.0, inner);
            assert_eq!(grid.cols, cols, "{count} in {inner}");
            assert!(grid.width() <= inner - 26.0 - TITLE_GAP + 0.01);
        }
    }

    #[test]
    fn tiles_wrap_into_even_rows_and_never_leave_the_card() {
        for (count, compact, inner) in [
            (2, false, 436.0),
            (3, false, 436.0),
            (7, false, 436.0),
            (7, false, 516.0),
            (5, true, 436.0),
            (4, true, 200.0),
        ] {
            let (grid, stacked) = TileGrid::place(count, compact, 52.0, inner);
            for i in 0..count {
                let tile = grid.tile((0.0, 0.0), i);
                assert!(tile.right <= grid.width() + 0.01, "{count} tile {i}");
                assert!(tile.bottom <= grid.height() + 0.01, "{count} tile {i}");
                for j in 0..i {
                    let other = grid.tile((0.0, 0.0), j);
                    assert!(
                        tile.left >= other.right || tile.top >= other.bottom,
                        "{count}: {i} overlaps {j}"
                    );
                }
            }
            let room = if stacked {
                inner
            } else {
                inner - 52.0 - TITLE_GAP
            };
            assert!(grid.width() <= room, "{count} in {inner}");
        }
        // 7 個時鐘樣式：4 + 3
        assert_eq!(TileGrid::fit(7, false, 516.0).cols, 4);
        assert_eq!(TileGrid::fit(7, false, 516.0).rows(), 2);
        // 兩三個圖磚放在標題右側，不另佔一行
        assert!(!TileGrid::place(3, false, 52.0, 436.0).1);
    }
}
