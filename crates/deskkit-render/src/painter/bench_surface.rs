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
            let bitmap = motion::target(gpu, packet)?;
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
            (size.width, size.height),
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
                    ctx.SetTransform(&Matrix3x2::identity());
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
            read_back(ctx, bitmap, dpi)
        }
    }
}
