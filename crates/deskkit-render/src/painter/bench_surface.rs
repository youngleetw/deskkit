//! 量測用：與桌面卡片（[`super::WidgetSurface`]）相同的繪製流程，畫到離屏位圖，不需要視窗。

#![allow(unsafe_code)]

use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows_numerics::Matrix3x2;

use super::{
    DirectWriteMeasurer, InkMemory, OffscreenFrame, PaintResourceCache, card_heavier,
    draw_packet_into_context, motion, read_back,
};
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::wallpaper::WallpaperBlurCache;
use crate::{RenderError, RenderPacket};

/// 一張沒有視窗的桌面卡片。
#[derive(Default)]
pub struct BenchSurface {
    target: Option<(ID2D1DeviceContext, ID2D1Bitmap1)>,
    inks: InkMemory,
    still: Option<Box<motion::Still>>,
}

impl BenchSurface {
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
    ) -> Result<(), RenderError> {
        let measurer = DirectWriteMeasurer {
            dwrite: &gpu.dwrite_factory,
            formats: &resources.formats,
            fonts: &resources.fonts,
            audit_family: None,
            heavier: card_heavier(packet),
        };
        let primitives = resources.layout_engine.compute_flat(
            &packet.nodes,
            packet.width_dip,
            packet.height_dip,
            &measurer,
        )?;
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
            return Ok(());
        };
        // SAFETY: `bitmap` 有效。
        let size = unsafe { bitmap.GetPixelSize() };
        std::mem::swap(&mut resources.held, &mut self.inks);
        let planned = motion::plan(
            self.still.take(),
            gpu,
            resources,
            packet,
            &primitives,
            wallpaper,
            moving,
            (size.width, size.height),
        );
        let drawn = planned.and_then(|(mut still, region)| {
            let area = region.map(|(_, area)| area);
            let dpi = packet.dpi_scale.max(0.5) * 96.0;
            // SAFETY: `BeginDraw`/`EndDraw` 與裁切成對。
            unsafe {
                ctx.SetDpi(dpi, dpi);
                ctx.BeginDraw();
                ctx.SetTransform(&Matrix3x2::identity());
                if let Some(area) = &area {
                    ctx.PushAxisAlignedClip(area, D2D1_ANTIALIAS_MODE_ALIASED);
                }
                let painted = match &mut still {
                    Some(still) => {
                        still.paint(ctx, gpu, resources, packet, &primitives, wallpaper, area)
                    }
                    None => draw_packet_into_context(
                        ctx,
                        gpu,
                        resources,
                        packet,
                        &primitives,
                        wallpaper,
                    ),
                };
                if area.is_some() {
                    ctx.PopAxisAlignedClip();
                }
                let ended = ctx
                    .EndDraw(None, None)
                    .map_err(|e| classify_dx_error("EndDraw(bench card)", &e));
                painted?;
                ended?;
            }
            Ok(still)
        });
        std::mem::swap(&mut resources.held, &mut self.inks);
        self.still = drawn?.filter(|_| !moving.is_empty());
        Ok(())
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
