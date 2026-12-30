//! 量測用：與桌面卡片（[`super::WidgetSurface`]）相同的繪製流程，畫到離屏位圖，不需要視窗。

#![allow(unsafe_code)]

use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows_numerics::Matrix3x2;

use super::repaint::{CardFrames, Drawn};
use super::{OffscreenFrame, PaintResourceCache, motion, read_back};
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::wallpaper::WallpaperBlurCache;
use crate::{RenderError, RenderPacket};

/// 一張沒有視窗的桌面卡片。
#[derive(Default)]
pub struct BenchSurface {
    target: Option<(ID2D1DeviceContext, ID2D1Bitmap1)>,
    frames: CardFrames,
    /// 更新之前先把那個範圍塗成雜色，漏畫的像素才看得出來（真正的表面不保證留著舊內容）
    scribble: bool,
    /// 內容從位圖的這裡開始畫（像素）
    shift: (u32, u32),
    /// 上一次畫出的圖元（診斷用重播比較走勢圖）
    pub prims: Vec<crate::layout::DrawPrimitive>,
}

impl BenchSurface {
    /// 每次更新之前先把要畫的範圍塗成雜色，核對有沒有漏畫。
    #[must_use]
    pub fn scribbling() -> Self {
        Self {
            scribble: true,
            ..Self::default()
        }
    }

    /// 畫一格；`moving` 與 [`super::WidgetSurface::draw_frame`] 相同。
    ///
    /// # Errors
    /// 排版或繪製失敗時回傳 [`RenderError`]。
    pub fn draw_frame(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &mut PaintResourceCache,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
        moving: &[usize],
    ) -> Result<Drawn, RenderError> {
        if self.target.is_none() {
            let bitmap = motion::target_with(gpu, packet, self.shift)?;
            // SAFETY: 目標位圖與裝置內容屬於同一個裝置。
            let ctx = unsafe {
                let ctx = gpu
                    .d2d_device
                    .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                    .map_err(|e| classify_dx_error("CreateDeviceContext(bench card)", &e))?;
                ctx.SetTarget(&bitmap);
                ctx
            };
            self.target = Some((ctx, bitmap));
        }
        let shift = self.shift;
        let Some((ctx, bitmap)) = &self.target else {
            return Ok(Drawn::Nothing);
        };
        // SAFETY: `bitmap` 有效。
        let size = unsafe { bitmap.GetPixelSize() };
        let scale = packet.dpi_scale.max(0.5);
        let scribble = self.scribble;
        self.prims = self.frames.draw(
            gpu,
            resources,
            packet,
            wallpaper,
            moving,
            (size.width - shift.0, size.height - shift.1),
            &mut |rect, paint| {
                #[allow(clippy::cast_precision_loss)]
                let area = rect.map(|r| {
                    let dip = |px: i32| px as f32 / scale;
                    D2D_RECT_F {
                        left: dip(r.left),
                        top: dip(r.top),
                        right: dip(r.right),
                        bottom: dip(r.bottom),
                    }
                });
                // SAFETY: `BeginDraw`/`EndDraw` 與裁切成對。
                unsafe {
                    ctx.SetDpi(scale * 96.0, scale * 96.0);
                    ctx.BeginDraw();
                    #[allow(clippy::cast_precision_loss)]
                    let place = |px: u32| px as f32 / scale;
                    ctx.SetTransform(&Matrix3x2::translation(place(shift.0), place(shift.1)));
                    if let Some(area) = &area {
                        ctx.PushAxisAlignedClip(area, D2D1_ANTIALIAS_MODE_ALIASED);
                    }
                    if scribble {
                        ctx.Clear(Some(&D2D1_COLOR_F {
                            r: 1.0,
                            g: 0.0,
                            b: 1.0,
                            a: 1.0,
                        }));
                    }
                    let painted = paint(ctx);
                    if area.is_some() {
                        ctx.PopAxisAlignedClip();
                    }
                    let ended = ctx
                        .EndDraw(None, None)
                        .map_err(|e| classify_dx_error("EndDraw(bench card)", &e));
                    painted?;
                    ended
                }
            },
        )?;
        Ok(self.frames.last())
    }

    /// 與 [`super::WidgetSurface::set_roaming`] 相同。
    pub const fn set_roaming(&mut self, roaming: bool) {
        self.frames.roam(roaming);
    }

    /// 與 [`super::WidgetSurface::set_content_fade`] 相同。
    pub const fn set_content_fade(&mut self, left: f32) {
        self.frames.fade_from(left);
    }

    #[cfg(test)]
    pub(super) const fn keeps_old_look(&self) -> bool {
        self.frames.keeps_old_look()
    }

    /// 下一格整張重畫；字色的記憶保留，用來得到對照的畫面。
    pub fn forget(&mut self) {
        self.frames.forget();
    }

    /// 目前的畫面；同時等繪製全部完成。
    ///
    /// # Errors
    /// 還沒畫過，或讀回失敗時回傳 [`RenderError`]。
    pub fn pixels(&self) -> Result<OffscreenFrame, RenderError> {
        let Some((ctx, bitmap)) = &self.target else {
            return Err(RenderError::DeviceInit("bench card has no frame".into()));
        };
        // SAFETY: `draw_frame` 之外沒有進行中的繪製；兩者屬於同一個裝置。
        unsafe {
            let (mut dpi, mut dpi_y) = (96.0_f32, 96.0_f32);
            ctx.GetDpi(&raw mut dpi, &raw mut dpi_y);
            let mut shown = read_back(ctx, bitmap, dpi)?;
            let (left, top) = self.shift;
            if (left, top) != (0, 0) {
                let row = shown.width_px as usize * 4;
                let rows = shown.bgra_pixels.chunks_exact(row).skip(top as usize);
                shown.bgra_pixels = rows
                    .flat_map(|r| &r[left as usize * 4..])
                    .copied()
                    .collect();
                shown.width_px -= left;
                shown.height_px -= top;
            }
            Ok(shown)
        }
    }
}

#[cfg(test)]
mod tests {
    use deskkit_common::{SemanticColor, ThemeMode, UiNode};

    use super::*;

    const SCALES: [f32; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];
    const PLACES: [(u32, u32); 5] = [(37, 53), (1, 1), (2, 3), (513, 1027), (64, 3001)];

    /// 圖形的邊緣剛好壓在反鋸齒的取樣點上時，會因浮點誤差多算或少算一個取樣；
    /// 差別不到 1/9 的明暗，而且只有零星幾個像素。文字跳一個像素時差 90 以上、好幾百個像素。
    const ONE_SAMPLE: u8 = 28;
    const FEW: usize = 64;

    /// 文字緊貼在走勢圖上下：更新文字時，走勢線會穿過更新範圍的邊緣。
    fn tree(size: f32, value: u32, last: f32) -> UiNode {
        UiNode::VStack {
            gap: 3.0,
            padding: 11.0,
            children: vec![
                UiNode::text("處理器 12", size, false),
                UiNode::text(format!("{value}%"), size * 2.0, true),
                UiNode::Sparkline {
                    points: vec![0.1, 0.9, 0.3, 1.0, last],
                    secondary: None,
                    auto_scale: false,
                    color: SemanticColor::Accent,
                },
                UiNode::text(format!("共 {value} GB"), 11.0, false),
            ],
        }
    }

    fn packet(scale: f32, glass_pct: u8, tree: &UiNode) -> RenderPacket<'static> {
        let mut packet =
            RenderPacket::from_tree(340.0, 180.0, scale, ThemeMode::Dark, (0, 0), tree);
        packet.outset_dip = 24.0;
        packet.tone.glass_pct = glass_pct;
        packet
    }

    /// 相差超過兩階的像素有幾個。
    fn spots(a: &OffscreenFrame, b: &OffscreenFrame) -> usize {
        let pairs = a.bgra_pixels.chunks(4).zip(b.bgra_pixels.chunks(4));
        pairs
            .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 2))
            .count()
    }

    fn differs(a: &OffscreenFrame, b: &OffscreenFrame) -> u8 {
        let pairs = a.bgra_pixels.iter().zip(&b.bgra_pixels);
        pairs.map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0)
    }

    /// 同一張卡片畫在表面的不同位置都相同（容許的差別見 [`ONE_SAMPLE`]）。
    #[test]
    fn a_card_looks_the_same_wherever_the_surface_is_placed() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut failures = Vec::new();
        for scale in SCALES {
            for glass_pct in [80, 0] {
                for size in [11.0, 12.5, 14.0] {
                    let mut resources = PaintResourceCache::new(&gpu);
                    let packet = packet(scale, glass_pct, &tree(size, 88, 0.4));
                    let mut draw = |shift| {
                        let mut card = BenchSurface {
                            shift,
                            ..BenchSurface::default()
                        };
                        card.draw_frame(&gpu, &mut resources, &packet, None, &[])
                            .expect("draw");
                        card.pixels().expect("pixels")
                    };
                    let still = draw((0, 0));
                    for shift in PLACES {
                        let moved = draw(shift);
                        let (worst, spots) = (differs(&still, &moved), spots(&still, &moved));
                        if worst > ONE_SAMPLE || spots > FEW {
                            failures.push(format!(
                                "縮放 {scale} 玻璃 {glass_pct} 字級 {size} 位移 {shift:?}：差 {worst}（{spots} 個）"
                            ));
                        }
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    /// 數字動畫（不動的內容先畫在自己的底圖上）、只更新一部分，以及走勢線穿過更新範圍的邊緣：
    /// 不論表面在哪裡，每一格都與畫在同一處的整張重畫相同。
    #[test]
    fn partial_updates_and_animations_do_not_depend_on_the_place() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut failures = Vec::new();
        for scale in SCALES {
            for (glass_pct, passing) in [(80, 1), (0, 12)] {
                for shift in [PLACES[0], PLACES[4]] {
                    let mut resources = PaintResourceCache::new(&gpu);
                    let mut card = BenchSurface {
                        shift,
                        ..BenchSurface::scribbling()
                    };
                    let mut whole = BenchSurface {
                        shift,
                        ..BenchSurface::default()
                    };
                    // (數值, 走勢圖最後一點, 會動的節點, 動畫中)
                    let steps: [(u32, f32, &[usize], bool); 9] = [
                        (8, 0.4, &[], false),
                        (9, 0.4, &[2, 4], true),
                        (17, 0.4, &[2, 4], true),
                        (64, 0.4, &[2, 4], true),
                        (100, 0.4, &[], false),
                        (7, 0.4, &[], false),
                        (7, 0.8, &[3], true),
                        (7, 0.9, &[], false),
                        (88, 0.2, &[], false),
                    ];
                    for (at, (value, last, moving, live)) in steps.into_iter().enumerate() {
                        let packet = packet(scale, glass_pct, &tree(12.5, value, last));
                        card.draw_frame(&gpu, &mut resources, &packet, None, moving)
                            .expect("draw");
                        whole.forget();
                        whole
                            .draw_frame(&gpu, &mut resources, &packet, None, &[])
                            .expect("whole");
                        let (a, b) = (card.pixels().expect("card"), whole.pixels().expect("whole"));
                        let (worst, spots) = (differs(&a, &b), spots(&a, &b));
                        // 底圖一律畫在自己的原點：表面在很遠的地方時，圖形邊緣同樣可能差一個取樣
                        let edge = worst <= ONE_SAMPLE && spots <= FEW;
                        if worst > if live { passing } else { 1 } && !edge {
                            failures.push(format!(
                                "縮放 {scale} 玻璃 {glass_pct} 位移 {shift:?} 第 {at} 格：差 {worst}"
                            ));
                        }
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }
}
