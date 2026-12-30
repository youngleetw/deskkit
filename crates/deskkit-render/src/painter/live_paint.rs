//! 畫出 [`crate::live_art`] 的圖形：唱片、封面、頻譜、連線紀錄、同心圓環與直條電池。

#![allow(unsafe_code)]

use std::f32::consts::{FRAC_PI_2, TAU};

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ELLIPSE, D2D1_ROUNDED_RECT, ID2D1DeviceContext};
use windows_numerics::{Matrix3x2, Vector2};

use super::{PaintResourceCache, draw_arc_path, draw_icon, make_brush};
use crate::RenderError;
use crate::device::SharedGpuDevice;
use crate::glass;
use crate::icons::IconSurface;
use crate::layout::DrawPrimitive;
use crate::live_art::{BAR_FULL, Level, LiveArt, Ping};
use crate::photo::{PhotoImage, cover};
use crate::theme::ThemePalette;
use crate::vinyl_bake::{LABEL_SHARE, bake};
use deskkit_common::ColorRgba;

/// 沒有封面時的標籤，以及上面的音符與記號。
const BLANK_LABEL: ColorRgba = ColorRgba::new(0.30, 0.30, 0.33, 1.0);
const ON_LABEL: ColorRgba = ColorRgba::new(1.0, 1.0, 1.0, 0.85);
/// 中心孔。
const HOLE: ColorRgba = ColorRgba::new(0.06, 0.06, 0.07, 1.0);
/// 同時留著幾種大小的唱片（換尺寸或換螢幕時新舊各一份）。
const MOST_DISCS: usize = 3;
/// 沒有聲音時每一條留下的高度 (DIP)。
const QUIET_BAR: f32 = 2.0;
/// 頻譜直條的不透明度。
const SPECTRUM_OPACITY: f32 = 0.72;
/// 條寬佔一格的比例（寬 4、間距 3）。
const BAR_SHARE: f32 = 4.0 / 7.0;
/// 縱軸至少涵蓋幾毫秒：很穩的連線畫成一排矮矮的直條。
const LEAST_PING_SPAN: f32 = 9.0;
/// 延遲再短也看得出和「沒有測」不同 (DIP)。
const LEAST_PING_BAR: f32 = 4.0;
/// 沒有回應的直條佔圖高的比例：不是延遲很長，因此不畫滿；連續好幾根也不會變成一大片色塊。
const LOST_SHARE: f32 = 0.35;
/// 同心圓環：線寬最多佔直徑的比例、兩圈之間的距離，以及中央至少留下的半徑比例。
const RING_SHARE: f32 = 0.10;
const RING_GAP: f32 = 0.018;
const RING_HOLE: f32 = 0.22;
/// 直條電池：正極的寬度比例、高度，以及外框與填色之間的距離 (DIP)。
const CELL_CAP: (f32, f32) = (0.36, 3.0);
const CELL_INSET: f32 = 2.5;

/// 算好的唱片與它的邊長（像素），最近用的在後。
#[derive(Default)]
pub(super) struct DiscCache {
    discs: Vec<(u32, PhotoImage)>,
}

impl DiscCache {
    fn get(&mut self, side: u32) -> Option<PhotoImage> {
        if let Some(at) = self.discs.iter().position(|(size, _)| *size == side) {
            let found = self.discs.remove(at);
            self.discs.push(found);
        } else {
            if self.discs.len() >= MOST_DISCS {
                self.discs.remove(0);
            }
            self.discs
                .push((side, PhotoImage::new(side, side, bake(side))?));
        }
        self.discs.last().map(|(_, disc)| disc.clone())
    }
}

fn faded(c: ColorRgba, by: f32) -> ColorRgba {
    ColorRgba { a: c.a * by, ..c }
}

/// 每張圖共用的繪圖環境。
pub(super) struct Stage<'a> {
    pub ctx: &'a ID2D1DeviceContext,
    pub gpu: &'a SharedGpuDevice,
    pub resources: &'a PaintResourceCache,
    pub palette: &'a ThemePalette,
    pub surface: IconSurface,
}

impl Stage<'_> {
    /// # Safety
    /// 呼叫端必須位於有效的 `BeginDraw` / `EndDraw` 區間內。
    pub(super) unsafe fn draw(
        &self,
        art: &LiveArt,
        photo: Option<&PhotoImage>,
        p: &DrawPrimitive,
        corner: f32,
    ) -> Result<(), RenderError> {
        // SAFETY: 由呼叫端保證。
        unsafe {
            match art {
                LiveArt::Vinyl(turn) => self.vinyl(*turn, photo, p),
                LiveArt::Cover => self.cover(photo, p, corner),
                LiveArt::Bars(levels) => self.bars(levels, p),
                LiveArt::Pings(pings) => self.pings(pings, p),
                LiveArt::Nested(rings, icon) => self.nested(rings, icon.as_deref(), p),
                LiveArt::Cell(level, icon) => self.cell(*level, icon.as_deref(), p),
            }
        }
    }

    /// 封面筆刷：填滿以 `(cx, cy)` 為中心、`side` 見方的格子，並繞中心轉 `turn` 圈；沒有像素可畫時為 `None`。
    ///
    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn cover_brush(
        &self,
        photo: &PhotoImage,
        (cx, cy): (f32, f32),
        side: f32,
        turn: f32,
    ) -> Result<Option<windows::Win32::Graphics::Direct2D::ID2D1BitmapBrush1>, RenderError> {
        let mut cache = self.resources.photo_bitmaps.borrow_mut();
        cache.evict_stale();
        // SAFETY: 由呼叫端保證。
        let Some(brush) = (unsafe { cache.brush(self.ctx, photo)? }) else {
            return Ok(None);
        };
        let (width, height) = photo.size();
        let (sx, sy, sw, sh) = cover(width, height, (side, side));
        let scale = side / sw.max(1.0);
        let (sin, cos) = (turn * TAU).sin_cos();
        let (mx, my) = (sx + sw * 0.5, sy + sh * 0.5);
        let transform = Matrix3x2 {
            M11: cos * scale,
            M12: sin * scale,
            M21: -sin * scale,
            M22: cos * scale,
            M31: cx - (mx * cos - my * sin) * scale,
            M32: cy - (mx * sin + my * cos) * scale,
        };
        // SAFETY: 由呼叫端保證；筆刷與轉換在呼叫期間有效。
        unsafe {
            brush.SetTransform(&raw const transform);
            brush.SetOpacity(1.0);
        }
        Ok(Some(brush))
    }

    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn icon(
        &self,
        name: &str,
        (cx, cy): (f32, f32),
        side: f32,
        color: ColorRgba,
    ) -> Result<(), RenderError> {
        let half = side * 0.5;
        // SAFETY: 由呼叫端保證。
        unsafe {
            draw_icon(
                self.ctx,
                self.gpu,
                self.resources,
                name,
                D2D_RECT_F {
                    left: cx - half,
                    top: cy - half,
                    right: cx + half,
                    bottom: cy + half,
                },
                color,
                self.surface,
            )
        }
    }

    /// 這個大小的唱片；第一次用到時才算，之後重畫只是貼圖。
    fn disc(&self, side: f32) -> Option<PhotoImage> {
        let (mut dpi_x, mut dpi_y) = (96.0_f32, 96.0_f32);
        let mut transform = Matrix3x2::identity();
        // SAFETY: `ctx` 有效；輸出指標皆為區域變數。
        unsafe {
            self.ctx.GetDpi(&raw mut dpi_x, &raw mut dpi_y);
            self.ctx.GetTransform(&raw mut transform);
        }
        let scale = (transform.M11.hypot(transform.M12) * dpi_x / 96.0).clamp(0.5, 8.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let pixels = (side * scale).round().clamp(16.0, 1_024.0) as u32;
        self.resources.discs.borrow_mut().get(pixels)
    }

    /// 唱片與反光不動，只有標籤跟著轉；每種主題都是同一張黑膠。
    ///
    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn vinyl(
        &self,
        turn: f32,
        photo: Option<&PhotoImage>,
        p: &DrawPrimitive,
    ) -> Result<(), RenderError> {
        let side = p.width.min(p.height);
        let center = (p.x + p.width * 0.5, p.y + p.height * 0.5);
        let circle = |radius: f32| D2D1_ELLIPSE {
            point: Vector2 {
                X: center.0,
                Y: center.1,
            },
            radiusX: radius,
            radiusY: radius,
        };
        let label = side * LABEL_SHARE * 0.5;
        // SAFETY: 由呼叫端保證；形狀都是區域變數。
        unsafe {
            let ctx = self.ctx;
            if let Some(disc) = self.disc(side) {
                // 圓的邊緣已經在點陣圖裡抗鋸齒，方形範圍的四角是透明的
                let brush = self.cover_brush(&disc, center, side, 0.0)?;
                let area = D2D_RECT_F {
                    left: center.0 - side * 0.5,
                    top: center.1 - side * 0.5,
                    right: center.0 + side * 0.5,
                    bottom: center.1 + side * 0.5,
                };
                if let Some(brush) = &brush {
                    ctx.FillRectangle(&raw const area, brush);
                }
            }
            let art = match photo {
                Some(photo) => self.cover_brush(photo, center, label * 2.0, turn)?,
                None => None,
            };
            if let Some(brush) = art {
                ctx.FillEllipse(&circle(label), &brush);
            } else {
                ctx.FillEllipse(&circle(label), &make_brush(ctx, BLANK_LABEL)?);
                self.icon("music", center, label, ON_LABEL)?;
                // 沒有封面看不出在轉：標籤邊緣留一個記號
                let (sin, cos) = (turn * TAU).sin_cos();
                let mark = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: sin.mul_add(label * 0.80, center.0),
                        Y: cos.mul_add(-label * 0.80, center.1),
                    },
                    radiusX: 1.5,
                    radiusY: 1.5,
                };
                ctx.FillEllipse(&raw const mark, &make_brush(ctx, ON_LABEL)?);
                return Ok(());
            }
            let hole = (side * 0.018).clamp(1.25, 3.0);
            ctx.FillEllipse(&circle(hole), &make_brush(ctx, HOLE)?);
        }
        Ok(())
    }

    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn cover(
        &self,
        photo: Option<&PhotoImage>,
        p: &DrawPrimitive,
        corner: f32,
    ) -> Result<(), RenderError> {
        let center = (p.x + p.width * 0.5, p.y + p.height * 0.5);
        let rect = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: p.x,
                top: p.y,
                right: p.x + p.width,
                bottom: p.y + p.height,
            },
            radiusX: corner,
            radiusY: corner,
        };
        // SAFETY: 由呼叫端保證。
        unsafe {
            let side = p.width.max(p.height);
            let art = match photo {
                Some(photo) => self.cover_brush(photo, center, side, 0.0)?,
                None => None,
            };
            if let Some(brush) = art {
                self.ctx.FillRoundedRectangle(&raw const rect, &brush);
                Ok(())
            } else {
                let face = make_brush(self.ctx, faded(self.palette.text_primary, 0.08))?;
                self.ctx.FillRoundedRectangle(&raw const rect, &face);
                self.icon(
                    "music",
                    center,
                    p.width.min(p.height) * 0.42,
                    self.palette.text_secondary,
                )
            }
        }
    }

    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn bars(&self, levels: &[u8], p: &DrawPrimitive) -> Result<(), RenderError> {
        #[allow(clippy::cast_precision_loss)]
        let step = p.width / (levels.len().max(1) as f32 - (1.0 - BAR_SHARE));
        let width = step * BAR_SHARE;
        // 通透的卡片上強調色不一定看得清楚：改用這裡文字的顏色
        let color = if self.palette.high_contrast {
            self.palette.accent
        } else if self.palette.place.is_some() {
            self.palette.text_primary
        } else {
            // 整片直條比曲名大得多：淡一些，才不會壓過文字
            faded(self.palette.accent, SPECTRUM_OPACITY)
        };
        // SAFETY: 由呼叫端保證。
        unsafe {
            let brush = make_brush(self.ctx, color)?;
            for (at, level) in levels.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let left = (at as f32).mul_add(step, p.x);
                let share = f32::from(*level) / f32::from(BAR_FULL);
                let height = (p.height - QUIET_BAR).mul_add(share, QUIET_BAR);
                let radius = (width * 0.5).min(height * 0.5);
                let bar = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left,
                        top: p.y + p.height - height,
                        right: left + width,
                        bottom: p.y + p.height,
                    },
                    radiusX: radius,
                    radiusY: radius,
                };
                self.ctx.FillRoundedRectangle(&raw const bar, &brush);
            }
        }
        Ok(())
    }

    /// 一次測試一根直條，高度是延遲；沒有回應的是固定高度的警示色，沒有測的只留底部的小點。
    ///
    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn pings(&self, pings: &[Ping], p: &DrawPrimitive) -> Result<(), RenderError> {
        let peak = pings
            .iter()
            .filter_map(|ping| match ping {
                Ping::Delay(ms) => Some(f32::from(*ms)),
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        let span = (peak * 1.1).max(LEAST_PING_SPAN);
        #[allow(clippy::cast_precision_loss)]
        let step = p.width / pings.len().max(1) as f32;
        let width = (step * 0.64).clamp(1.5, 6.0);
        // SAFETY: 由呼叫端保證。
        unsafe {
            let quiet = make_brush(self.ctx, self.palette.separator)?;
            let reply = make_brush(self.ctx, self.palette.text_secondary)?;
            let lost = make_brush(self.ctx, self.palette.warning)?;
            for (index, ping) in pings.iter().enumerate() {
                let (height, brush) = match ping {
                    Ping::Unknown => (QUIET_BAR, &quiet),
                    Ping::Lost => (p.height * LOST_SHARE, &lost),
                    Ping::Delay(ms) => {
                        let tall = p.height * f32::from(*ms) / span;
                        (tall.max(LEAST_PING_BAR), &reply)
                    }
                };
                #[allow(clippy::cast_precision_loss)]
                let left = (index as f32).mul_add(step, p.x) + (step - width) * 0.5;
                let radius = (width * 0.5).min(height * 0.5).min(2.0);
                let bar = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left,
                        top: p.y + p.height - height,
                        right: left + width,
                        bottom: p.y + p.height,
                    },
                    radiusX: radius,
                    radiusY: radius,
                };
                self.ctx.FillRoundedRectangle(&raw const bar, brush);
            }
        }
        Ok(())
    }

    /// 同心圓環：軌道中性，每一圈由十二點鐘方向順時針填滿。
    ///
    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn nested(
        &self,
        rings: &[Level],
        icon: Option<&str>,
        p: &DrawPrimitive,
    ) -> Result<(), RenderError> {
        let side = p.width.min(p.height);
        let center = (p.x + p.width * 0.5, p.y + p.height * 0.5);
        let gap = (side * RING_GAP).max(1.5);
        #[allow(clippy::cast_precision_loss)]
        let room = side * 0.5 * (1.0 - RING_HOLE) / rings.len().max(1) as f32 - gap;
        let stroke = room.min(side * RING_SHARE).max(3.0);
        // SAFETY: 由呼叫端保證；形狀都是區域變數。
        unsafe {
            // 高對比不用半透明的底：軌道改為細線
            let (track, track_w) = if self.palette.high_contrast {
                (make_brush(self.ctx, self.palette.text_primary)?, 1.0)
            } else {
                (
                    make_brush(self.ctx, self.palette.gauge_track)?,
                    glass::track_width(self.palette, stroke),
                )
            };
            for (index, ring) in rings.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let radius = (index as f32).mul_add(-(stroke + gap), (side - stroke) * 0.5 - 0.5);
                let circle = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: center.0,
                        Y: center.1,
                    },
                    radiusX: radius,
                    radiusY: radius,
                };
                self.ctx
                    .DrawEllipse(&raw const circle, &track, track_w, None);
                let fill = make_brush(self.ctx, self.palette.resolve_semantic(ring.color))?;
                match ring.percent {
                    0 => {}
                    100.. => self.ctx.DrawEllipse(&raw const circle, &fill, stroke, None),
                    percent => draw_arc_path(
                        self.ctx,
                        self.gpu,
                        self.resources,
                        center.0,
                        center.1,
                        radius,
                        -FRAC_PI_2,
                        TAU * f32::from(percent) / 100.0,
                        stroke,
                        &fill,
                    )?,
                }
            }
            if let Some(name) = icon {
                let glyph = (side * 0.30).clamp(16.0, 48.0);
                self.icon(name, center, glyph, self.palette.text_primary)?;
            }
        }
        Ok(())
    }

    /// 直立的電池：上方有正極，由下往上填滿。
    ///
    /// # Safety
    /// 同 [`Self::draw`]。
    unsafe fn cell(
        &self,
        level: Level,
        icon: Option<&str>,
        p: &DrawPrimitive,
    ) -> Result<(), RenderError> {
        let shape = |left: f32, top: f32, right: f32, bottom: f32, radius: f32| {
            let radius = radius.min((right - left) * 0.5).min((bottom - top) * 0.5);
            D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left,
                    top,
                    right,
                    bottom,
                },
                radiusX: radius,
                radiusY: radius,
            }
        };
        let (cap_share, cap_h) = CELL_CAP;
        let (right, bottom) = (p.x + p.width, p.y + p.height);
        let cap_w = p.width * cap_share;
        let cap_x = p.x + (p.width - cap_w) * 0.5;
        let top = p.y + cap_h + 1.0;
        let radius = (p.width * 0.28).min(12.0);
        // SAFETY: 由呼叫端保證；形狀都是區域變數。
        unsafe {
            let cap = shape(cap_x, p.y, cap_x + cap_w, p.y + cap_h, 1.5);
            if self.palette.high_contrast {
                let edge = make_brush(self.ctx, self.palette.text_primary)?;
                let body = shape(p.x + 0.5, top + 0.5, right - 0.5, bottom - 0.5, radius);
                self.ctx.FillRoundedRectangle(&raw const cap, &edge);
                self.ctx
                    .DrawRoundedRectangle(&raw const body, &edge, 1.0, None);
            } else {
                let track = make_brush(self.ctx, self.palette.gauge_track)?;
                let body = shape(p.x, top, right, bottom, radius);
                self.ctx.FillRoundedRectangle(&raw const cap, &track);
                self.ctx.FillRoundedRectangle(&raw const body, &track);
            }
            if level.percent > 0 {
                let (floor, ceiling) = (bottom - CELL_INSET, top + CELL_INSET);
                // 只剩一點點時仍看得出底部有顏色
                let height = ((floor - ceiling) * f32::from(level.percent) / 100.0).max(3.0);
                let fill = shape(
                    p.x + CELL_INSET,
                    floor - height,
                    right - CELL_INSET,
                    floor,
                    radius - CELL_INSET,
                );
                let color = make_brush(self.ctx, self.palette.resolve_semantic(level.color))?;
                self.ctx.FillRoundedRectangle(&raw const fill, &color);
            }
            if let Some(name) = icon {
                let size = (p.width * 0.62).clamp(10.0, 26.0);
                let center = (p.x + p.width * 0.5, f32::midpoint(top, bottom));
                self.icon(name, center, size, self.palette.text_primary)?;
            }
        }
        Ok(())
    }
}
