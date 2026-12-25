//! 數值與走勢圖動畫中的卡片：不動的內容只畫一次並留成位圖，之後每一格只重畫會動的那一塊。
//!
//! 毛玻璃、桌布取樣、選字色與陰影都不必逐格重算。動畫停止時丟掉位圖，靜止的卡片不占記憶體。

#![allow(unsafe_code)]

use std::rc::Rc;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    D2D1_PRIMITIVE_BLEND_COPY, D2D1_PRIMITIVE_BLEND_SOURCE_OVER, ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_numerics::Matrix3x2;

use super::reach::{self, Ruler};
use super::repaint::{self, Cast, Frame, Painted};
use super::{FrameLook, PaintResourceCache, Part, draw_part, frame_look};
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::layout::{DrawPrimitive, PrimitiveKind};
use crate::wallpaper::WallpaperBlurCache;
use crate::{RenderError, RenderPacket};

/// 行高比字本身高：文字與走勢圖上下重疊在這個比例以內時，筆畫其實沒有碰到。
const LINE_PADDING: f32 = 0.2;

/// 底圖比第一格要更新的範圍多畫這一圈（DIP）：數字變寬時不必重做。
const GROWTH: f32 = 16.0;

/// 一段動畫期間不變的卡片。
pub(super) struct Still {
    /// 卡片，沒有會動的內容
    bitmap: ID2D1Bitmap1,
    /// 只畫了這一塊（表面座標，DIP）；`None` 為整張
    within: Option<D2D_RECT_F>,
    look: Rc<FrameLook>,
    primitives: Vec<DrawPrimitive>,
    /// 會動的原語
    moving: Vec<bool>,
    /// 上一格的內容；還沒畫過時是空的
    last: Vec<DrawPrimitive>,
    frame: Frame,
}

/// 只有圖形、沒有文字。
pub(super) fn is_art(p: &DrawPrimitive) -> bool {
    matches!(
        p.kind,
        PrimitiveKind::Sparkline { .. }
            | PrimitiveKind::ProgressBar { .. }
            | PrimitiveKind::Divider { .. }
    )
}

/// 有文字或圖示：透明卡片上畫在文字層，帶有陰影。
pub(super) fn has_text(p: &DrawPrimitive) -> bool {
    match &p.kind {
        PrimitiveKind::Sparkline { .. }
        | PrimitiveKind::Divider { .. }
        | PrimitiveKind::RangeBar { .. }
        | PrimitiveKind::Slider { .. } => false,
        PrimitiveKind::ProgressBar {
            label, value_text, ..
        } => !label.is_empty() || !value_text.is_empty(),
        _ => true,
    }
}

fn bounds(p: &DrawPrimitive) -> D2D_RECT_F {
    repaint::grow(repaint::extent(p), repaint::PAD)
}

/// 會動的文字的範圍；只有圖形在動時為 `None`。
pub(super) fn text_extent(primitives: &[DrawPrimitive], moving: &[bool]) -> Option<D2D_RECT_F> {
    primitives
        .iter()
        .zip(moving)
        .filter(|(p, moves)| **moves && has_text(p))
        .map(|(p, _)| bounds(p))
        .reduce(union)
}

pub(super) fn union(a: D2D_RECT_F, b: D2D_RECT_F) -> D2D_RECT_F {
    D2D_RECT_F {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// `inner` 整個在 `outer` 裡。
fn encloses(outer: &D2D_RECT_F, inner: &D2D_RECT_F) -> bool {
    outer.left <= inner.left
        && outer.top <= inner.top
        && outer.right >= inner.right
        && outer.bottom >= inner.bottom
}

/// 兩個原語畫出來的東西會碰到。
fn meets(a: &DrawPrimitive, b: &DrawPrimitive) -> bool {
    let side = |p: &DrawPrimitive| {
        let pad = if is_art(p) {
            0.0
        } else {
            p.height * LINE_PADDING
        };
        (p.y + pad, p.y + p.height - pad)
    };
    let ((a0, a1), (b0, b1)) = (side(a), side(b));
    a.x < b.x + b.width && b.x < a.x + a.width && a0 < b1 && b0 < a1
}

/// 會動的內容畫在最上層也不會蓋到別的內容。
fn on_top(primitives: &[DrawPrimitive], moving: &[bool]) -> bool {
    let mut pairs = primitives.iter().zip(moving);
    pairs.all(|(m, moves)| {
        !*moves
            || primitives
                .iter()
                .zip(moving)
                .all(|(p, moves)| *moves || !meets(m, p))
    })
}

impl Still {
    /// 畫出不動的部分；這張卡片不適合分開畫時為 `None`。
    ///
    /// `nodes` 為會動的節點索引，`before` 為上一張（字色與位圖沿用它的）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        gpu: &SharedGpuDevice,
        resources: &mut PaintResourceCache,
        packet: &RenderPacket,
        primitives: &[DrawPrimitive],
        wallpaper: Option<&WallpaperBlurCache>,
        frame: &Frame,
        nodes: &[usize],
        before: Option<Self>,
        (painted, surface): (Option<&Painted>, (u32, u32)),
    ) -> Result<Option<(Self, Region)>, RenderError> {
        if !frame.splits() {
            return Ok(None);
        }
        let order = crate::layout::leaf_node_order(&packet.nodes);
        if order.len() != primitives.len() {
            return Ok(None);
        }
        let mut moving: Vec<bool> = order.iter().map(|node| nodes.contains(node)).collect();
        let mut spare = None;
        if let Some(before) = before.filter(|b| b.frame == *frame) {
            // 數字變寬時旁邊的單位也跟著移動：一起當作會動的
            if before.primitives.len() == primitives.len() && before.agrees(&moving) {
                for ((moves, a), b) in moving.iter_mut().zip(primitives).zip(&before.primitives) {
                    *moves |= a != b;
                }
            }
            spare = Some(before.bitmap);
        }
        if !moving.contains(&true) || !on_top(primitives, &moving) {
            return Ok(None);
        }
        let look = Rc::new(frame_look(resources, packet, primitives, wallpaper));
        let bitmap = match spare {
            Some(bitmap) => bitmap,
            None => target(gpu, packet)?,
        };
        // 畫面上已經是同一張卡片：只有會動的內容附近要換，底圖也只需要那一塊
        let ruler = Ruler {
            gpu,
            resources: &*resources,
            packet,
        };
        let sharp = repaint::shows_picture(resources, packet, wallpaper);
        let region = painted
            .filter(|_| !sharp)
            .and_then(|painted| painted.area(frame, primitives, &look, &ruler))
            .and_then(|area| repaint::to_pixels(area, packet, surface))
            .filter(|(rect, _)| !repaint::most_of_card(rect, packet));
        let within = region.map(|(_, area)| {
            let outset = packet.outset_dip.max(0.0);
            let all = primitives.iter().zip(&moving).enumerate();
            let around = all.filter(|(_, (_, moves))| **moves).map(|(at, (p, _))| {
                let r = look.extent(&ruler, p, at);
                D2D_RECT_F {
                    left: r.left + outset,
                    top: r.top + outset,
                    right: r.right + outset,
                    bottom: r.bottom + outset,
                }
            });
            // 數字變寬時還在這一塊裡
            repaint::grow(around.fold(area, union), GROWTH)
        });
        draw_on(gpu, packet, &bitmap, &mut |ctx| {
            // SAFETY: `draw_on` 在有效的繪製區間內呼叫，裝置相同。
            unsafe {
                if let Some(area) = &within {
                    ctx.PushAxisAlignedClip(area, D2D1_ANTIALIAS_MODE_ALIASED);
                }
                let drawn = draw_part(
                    ctx,
                    gpu,
                    resources,
                    packet,
                    primitives,
                    wallpaper,
                    &look,
                    Part::Still(&moving),
                );
                if within.is_some() {
                    ctx.PopAxisAlignedClip();
                }
                drawn
            }
        })?;
        let still = Self {
            bitmap,
            within,
            look,
            primitives: primitives.to_vec(),
            moving,
            last: Vec::new(),
            frame: frame.clone(),
        };
        Ok(Some((still, region)))
    }

    /// 這次要動的都已經算在會動的裡面。
    fn agrees(&self, moving: &[bool]) -> bool {
        moving
            .iter()
            .zip(&self.moving)
            .all(|(now, was)| !*now || *was)
    }

    /// 這一格除了會動的內容之外都沒變。`nodes` 是空的表示動畫剛結束：
    /// 只補最後一格；透明的卡片上文字動過時要依最後的內容重新決定字色與陰影，不在這裡畫。
    pub(super) fn covers(
        &self,
        packet: &RenderPacket,
        primitives: &[DrawPrimitive],
        frame: &Frame,
        nodes: &[usize],
    ) -> bool {
        let same = primitives.len() == self.primitives.len()
            && primitives
                .iter()
                .zip(&self.primitives)
                .zip(&self.moving)
                .all(|((a, b), moves)| {
                    *moves && std::mem::discriminant(&a.kind) == std::mem::discriminant(&b.kind)
                        || a == b
                });
        same && self.frame == *frame
            && if nodes.is_empty() {
                self.look.blocks.is_none() || text_extent(primitives, &self.moving).is_none()
            } else {
                let order = crate::layout::leaf_node_order(&packet.nodes);
                let moving: Vec<bool> = order.iter().map(|node| nodes.contains(node)).collect();
                self.agrees(&moving) && on_top(primitives, &self.moving)
            }
    }

    pub(super) fn look(&self) -> Rc<FrameLook> {
        Rc::clone(&self.look)
    }

    /// 透明卡片上，會動的文字的陰影留在底圖上、與旁邊的文字分兩次疊：這個範圍（卡片座標，DIP）只是近似。
    pub(super) fn rough(
        &self,
        ruler: &Ruler<'_>,
        primitives: &[DrawPrimitive],
    ) -> Option<D2D_RECT_F> {
        self.look.blocks.as_ref()?;
        let pairs = primitives.iter().zip(&self.moving).enumerate();
        pairs
            .filter(|(_, (p, moves))| **moves && has_text(p))
            .flat_map(|(at, (p, _))| {
                [p, &self.primitives[at]].map(|p| self.look.extent(ruler, p, at))
            })
            .reduce(union)
    }

    /// 這一格要重畫的範圍：`(像素, DIP)`，由表面的左上角算起。
    pub(super) fn region(
        &self,
        ruler: &Ruler<'_>,
        primitives: &[DrawPrimitive],
        surface: (u32, u32),
    ) -> Option<(RECT, D2D_RECT_F)> {
        // 散開的陰影在底圖上：只看會動的內容與它貼近字緣的陰影
        let look = &self.look;
        let own = |p: &DrawPrimitive, at: usize| {
            let palette = look.of(at).map_or(&look.card.palette, |(own, _)| own);
            let reach = ruler.reach(p, palette, look.blocks.is_some());
            look.cast(reach, p, at, Cast::Contact)
        };
        let pairs = self.last.iter().zip(primitives).enumerate();
        let area = pairs
            .filter(|(at, (old, new))| self.moving[*at] && !repaint::identical(old, new))
            .filter_map(|(at, (old, new))| match reach::between(old, new) {
                Some(part) => look.cast(part, new, at, Cast::Contact),
                None => [own(old, at), own(new, at)]
                    .into_iter()
                    .flatten()
                    .reduce(union),
            })
            .reduce(union)?;
        // 超出底圖畫過的那一塊時要重做底圖
        repaint::to_pixels(area, ruler.packet, surface)
            .filter(|(_, area)| self.within.is_none_or(|b| encloses(&b, area)))
    }

    /// 貼上不動的部分，再畫會動的內容。`area` 為要重畫的範圍（DIP，由表面左上角算起），
    /// `None` 為整張。
    ///
    /// # Safety
    /// `ctx` 必須位於有效的 `BeginDraw`/`EndDraw` 區間，與 `gpu` 屬於同一個裝置，
    /// 目前的變換把表面左上角對到整數像素。
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn paint(
        &mut self,
        ctx: &ID2D1DeviceContext,
        gpu: &SharedGpuDevice,
        resources: &mut PaintResourceCache,
        packet: &RenderPacket,
        primitives: &[DrawPrimitive],
        wallpaper: Option<&WallpaperBlurCache>,
        area: Option<D2D_RECT_F>,
    ) -> Result<(), RenderError> {
        primitives.clone_into(&mut self.last);
        // SAFETY: 由呼叫端確保 `ctx` 有效；裁切、混合方式與變換都成對還原。
        unsafe {
            let mut transform = Matrix3x2::identity();
            ctx.GetTransform(&raw mut transform);
            if let Some(area) = &area {
                ctx.PushAxisAlignedClip(area, D2D1_ANTIALIAS_MODE_ALIASED);
            }
            paste(ctx, &self.bitmap, area.as_ref());
            let drawn = draw_part(
                ctx,
                gpu,
                resources,
                packet,
                primitives,
                wallpaper,
                &self.look,
                Part::Moving(&self.moving),
            );
            ctx.SetTransform(&raw const transform);
            if area.is_some() {
                ctx.PopAxisAlignedClip();
            }
            drawn
        }
    }
}

/// 底圖，以及要更新的範圍。
type Plan = (Option<Box<Still>>, Region);
/// 要更新的範圍：`(像素, DIP)`；`None` 為整張表面。
type Region = Option<(RECT, D2D_RECT_F)>;

/// 決定這一格怎麼畫：沿用或重畫不動的部分，以及要更新的範圍（`None` 為整張表面）。
///
/// 傳回的 [`Still`] 是 `None` 時照一般方式整張畫。
#[allow(clippy::too_many_arguments)]
pub(super) fn plan(
    before: Option<Box<Still>>,
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    packet: &RenderPacket,
    primitives: &[DrawPrimitive],
    wallpaper: Option<&WallpaperBlurCache>,
    frame: &Frame,
    moving: &[usize],
    painted: Option<&Painted>,
    surface: (u32, u32),
) -> Result<Plan, RenderError> {
    if let Some(ready) = &before {
        if ready.covers(packet, primitives, frame, moving) {
            let ruler = Ruler {
                gpu,
                resources: &*resources,
                packet,
            };
            let region = ready.region(&ruler, primitives, surface);
            if region.is_some() {
                return Ok((before, region));
            }
        }
    }
    if moving.is_empty() {
        return Ok((None, None));
    }
    let still = Still::new(
        gpu,
        resources,
        packet,
        primitives,
        wallpaper,
        frame,
        moving,
        before.map(|b| *b),
        (painted, surface),
    )?;
    Ok(still.map_or((None, None), |(still, region)| {
        (Some(Box::new(still)), region)
    }))
}

/// 每個會動的原語用到哪一種字：白字、深墨字。
pub(super) fn inks_used(
    primitives: &[DrawPrimitive],
    moving: &[bool],
    dark: impl Fn(usize) -> Option<bool>,
) -> [bool; 2] {
    let mut used = [false; 2];
    for (at, (p, moves)) in primitives.iter().zip(moving).enumerate() {
        if *moves && has_text(p) {
            match (dark(at), &p.kind) {
                // 圓環下方的標籤可能與圓環不同色
                (_, PrimitiveKind::RingGauge { .. } | PrimitiveKind::ArcGauge { .. }) => {
                    used = [true; 2];
                }
                (Some(dark), _) => used[usize::from(dark)] = true,
                (None, _) => {}
            }
        }
    }
    used
}

/// 把底圖的這一塊（`None` 為整張）原樣蓋上去，一個像素對一個像素。
///
/// # Safety
/// `ctx` 必須位於有效的繪製區間，與 `bitmap` 屬於同一個裝置，變換把表面左上角對到整數像素。
pub(super) unsafe fn paste(
    ctx: &ID2D1DeviceContext,
    bitmap: &ID2D1Bitmap1,
    area: Option<&D2D_RECT_F>,
) {
    let area = area.map(std::ptr::from_ref);
    // SAFETY: 由呼叫端保證；混合方式畫完即還原。
    unsafe {
        ctx.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
        ctx.DrawBitmap(
            bitmap,
            area,
            1.0,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            area,
            None,
        );
        ctx.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
    }
}

/// 在底圖上畫一次。
pub(super) fn draw_on(
    gpu: &SharedGpuDevice,
    packet: &RenderPacket,
    bitmap: &ID2D1Bitmap1,
    draw: &mut dyn FnMut(&ID2D1DeviceContext) -> Result<(), RenderError>,
) -> Result<(), RenderError> {
    // SAFETY: `BeginDraw`/`EndDraw` 成對；目標位圖與裝置內容屬於同一個裝置，畫完即解除。
    unsafe {
        let ctx = gpu
            .d2d_device
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
            .map_err(|e| classify_dx_error("CreateDeviceContext(still)", &e))?;
        let dpi = packet.dpi_scale.max(0.5) * 96.0;
        ctx.SetDpi(dpi, dpi);
        ctx.SetTarget(bitmap);
        ctx.BeginDraw();
        let drawn = draw(&ctx);
        let ended = ctx
            .EndDraw(None, None)
            .map_err(|e| classify_dx_error("EndDraw(still)", &e));
        ctx.SetTarget(None);
        drawn?;
        ended
    }
}

pub(super) fn target(
    gpu: &SharedGpuDevice,
    packet: &RenderPacket,
) -> Result<ID2D1Bitmap1, RenderError> {
    target_with(gpu, packet, (0, 0))
}

/// 與 [`target`] 相同，右邊與下方另外多出 `more` 像素。
pub(super) fn target_with(
    gpu: &SharedGpuDevice,
    packet: &RenderPacket,
    more: (u32, u32),
) -> Result<ID2D1Bitmap1, RenderError> {
    let scale = packet.dpi_scale.max(0.5);
    let outset = packet.outset_dip.max(0.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let px = |dip: f32| (((dip + 2.0 * outset) * scale).ceil() + 1.0).clamp(1.0, 8192.0) as u32;
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: scale * 96.0,
        dpiY: scale * 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        ..Default::default()
    };
    // SAFETY: 沒有初始像素；`props` 在呼叫期間存活，位圖屬於 `gpu` 的裝置。
    unsafe {
        gpu.d2d_device
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
            .and_then(|ctx| {
                ctx.CreateBitmap(
                    D2D_SIZE_U {
                        width: px(packet.width_dip) + more.0,
                        height: px(packet.height_dip) + more.1,
                    },
                    None,
                    0,
                    &raw const props,
                )
            })
            .map_err(|e| classify_dx_error("CreateBitmap(still)", &e))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use deskkit_common::{SemanticColor, ThemeMode, UiNode, WidgetToneConfig};

    use super::super::{BenchSurface, Drawn, OffscreenFrame};
    use super::*;
    use crate::animator::WidgetAnimator;

    /// 左上是標題與大數字、下方是走勢圖，左邊緊貼一行說明。
    fn card(second: usize, value: u32) -> UiNode {
        #[allow(clippy::cast_precision_loss)]
        let points = (second..second + 60)
            .map(|i| ((i * 37) % 53) as f32 / 60.0)
            .collect();
        UiNode::VStack {
            gap: 4.0,
            padding: 14.0,
            children: vec![
                UiNode::text("處理器", 12.0, false),
                UiNode::text(format!("{value}%"), 28.0, true),
                UiNode::Sparkline {
                    points,
                    secondary: None,
                    auto_scale: false,
                    color: SemanticColor::Accent,
                },
                UiNode::text("最近 60 秒", 11.0, false),
            ],
        }
    }

    /// 同一段動畫分開畫（模擬桌面視窗的表面）與整張重畫，每一格的 `(分開畫, 整張, 更新範圍)`。
    fn play(
        scale: f32,
        glass_pct: u8,
        values: [u32; 2],
        picture: Option<&std::path::Path>,
    ) -> Vec<(OffscreenFrame, OffscreenFrame, Drawn)> {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let wallpaper = picture.map(|file| {
            WallpaperBlurCache::build_from_file(&gpu, file.to_path_buf(), 1920, 1080, 28.0)
                .expect("wallpaper")
        });
        let mut resources = PaintResourceCache::new(&gpu);
        let mut animator = WidgetAnimator::new_with_entrance(false);
        let start = Instant::now();
        let packet = |second, value| {
            let mut packet = RenderPacket::from_tree(
                340.0,
                160.0,
                scale,
                ThemeMode::Dark,
                (0, 0),
                &card(second, value),
            );
            packet.outset_dip = 12.0;
            packet.tone = WidgetToneConfig {
                glass_pct,
                ..WidgetToneConfig::default()
            };
            packet
        };
        let before = packet(0, values[0]);
        let _ = animator.apply_to_nodes(&before.nodes, start);
        let after = packet(1, values[1]);
        let mut frames = Vec::new();
        for step in 0..40 {
            let now = start + Duration::from_secs(1) + Duration::from_millis(33 * step);
            let nodes = animator.apply_to_nodes(&after.nodes, now);
            let mut shown = packet(1, values[1]);
            shown.nodes = nodes.into();
            frames.push((shown, animator.moving_nodes().to_vec()));
            if !animator.is_animating() {
                break;
            }
        }
        assert!(frames.len() > 8 && !animator.is_animating());
        let (mut surface, mut whole) = (BenchSurface::scribbling(), BenchSurface::default());
        let draw = |(packet, moving): &(RenderPacket<'_>, Vec<usize>)| {
            let drawn = surface
                .draw_frame(&gpu, &mut resources, packet, wallpaper.as_ref(), moving)
                .expect("split");
            whole.forget();
            whole
                .draw_frame(&gpu, &mut resources, packet, wallpaper.as_ref(), &[])
                .expect("full");
            let pixels = |s: &BenchSurface| s.pixels().expect("pixels");
            (pixels(&surface), pixels(&whole), drawn)
        };
        frames.iter().map(draw).collect()
    }

    fn differs(a: &OffscreenFrame, b: &OffscreenFrame) -> u8 {
        let pairs = a.bgra_pixels.iter().zip(&b.bgra_pixels);
        pairs.map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0)
    }

    #[test]
    fn a_sliding_chart_redraws_only_itself_and_matches_a_full_redraw() {
        for (scale, glass) in [(1.0, 80), (1.25, 0), (1.5, 80), (1.5, 0), (1.75, 40)] {
            let frames = play(scale, glass, [45, 45], None);
            for (at, (split, full, drawn)) in frames.iter().enumerate() {
                assert_eq!(
                    differs(split, full),
                    0,
                    "縮放 {scale} 玻璃 {glass} 第 {at} 格"
                );
                // 第一格整張，之後（含最後補上的一格）都只有走勢圖
                assert_eq!(
                    *drawn == Drawn::Whole,
                    at == 0,
                    "縮放 {scale} 玻璃 {glass} 第 {at} 格"
                );
                if let Drawn::Part(rect) = drawn {
                    #[allow(clippy::cast_possible_wrap)]
                    let height = full.height_px as i32;
                    assert!(rect.bottom - rect.top < height * 2 / 3, "{rect:?}");
                }
            }
        }
    }

    /// 圓環、大數字、一般文字與走勢圖，同一拍一起改變。
    fn monitor(second: usize, cpu: u32, memory: u32) -> UiNode {
        #[allow(clippy::cast_precision_loss)]
        let ring = |label: &str, value: u32| UiNode::RingGauge {
            label: label.to_string(),
            ratio: value as f32 / 100.0,
            value_text: format!("{value}%"),
            color: SemanticColor::Accent,
        };
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                ring("處理器", cpu),
                ring("記憶體", memory),
                card(second, memory),
            ],
        }
    }

    /// 動畫在任何一格中斷，最後幾格沒有畫（電腦太忙、卡片被擋住、改為減少動態效果），
    /// 畫面上的數字都在，與整張重畫相同；之後不論怎麼接續也一樣。
    #[test]
    fn an_animation_cut_at_any_frame_never_leaves_a_number_out() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        // 最後一項：每隔幾格停一次
        for (scale, glass_pct, near, every) in [
            (1.0, 80, 1, 5),
            (1.25, 80, 1, 1),
            (1.5, 100, 1, 5),
            (1.25, 0, 14, 2),
        ] {
            let packet = |nodes: &[deskkit_common::FlatUiNode]| {
                let mut packet = RenderPacket::from_tree(
                    540.0,
                    170.0,
                    scale,
                    ThemeMode::Dark,
                    (0, 0),
                    &UiNode::text("", 11.0, false),
                );
                packet.nodes = nodes.to_vec().into();
                packet.outset_dip = 12.0;
                packet.tone.glass_pct = glass_pct;
                packet
            };
            let beats = [
                monitor(0, 8, 41).to_flat_nodes(),
                monitor(1, 100, 57).to_flat_nodes(),
                monitor(2, 9, 58).to_flat_nodes(),
            ];
            let mut length = 40;
            // 停在第 `cut` 格，再以四種方式接續
            for cut in (1..40).step_by(every) {
                if cut > length {
                    break;
                }
                for after in 0..4 {
                    let mut resources = PaintResourceCache::new(&gpu);
                    let (mut card, mut whole) =
                        (BenchSurface::scribbling(), BenchSurface::default());
                    let mut check = |nodes: &[deskkit_common::FlatUiNode],
                                     moving: &[usize],
                                     step| {
                        let packet = packet(nodes);
                        card.draw_frame(&gpu, &mut resources, &packet, None, moving)
                            .expect("card");
                        whole.forget();
                        whole
                            .draw_frame(&gpu, &mut resources, &packet, None, &[])
                            .expect("whole");
                        let pixels = |s: &BenchSurface| s.pixels().expect("pixels");
                        let worst = differs(&pixels(&card), &pixels(&whole));
                        assert!(
                            worst <= near,
                            "縮放 {scale} 玻璃 {glass_pct}：停在第 {cut} 格、接續 {after}、{step}，差 {worst}"
                        );
                    };
                    let mut animator = WidgetAnimator::new_with_entrance(false);
                    let mut now = Instant::now();
                    let _ = animator.apply_to_nodes(&beats[0], now);
                    check(&beats[0], &[], "開始");
                    for _ in 0..cut {
                        now += Duration::from_millis(33);
                        let nodes = animator.apply_to_nodes(&beats[1], now);
                        check(&nodes, animator.moving_nodes(), "動畫中");
                        if !animator.is_animating() {
                            break;
                        }
                    }
                    if !animator.is_animating() {
                        length = length.min(cut);
                    }
                    match after {
                        // 直接跳到最後的數值
                        0 => check(&beats[1], &[], "直接停下"),
                        // 下一拍在動畫中到，中間沒有停下來的那一格
                        1 => {
                            for _ in 0..3 {
                                now += Duration::from_millis(33);
                                let nodes = animator.apply_to_nodes(&beats[2], now);
                                check(&nodes, animator.moving_nodes(), "下一拍");
                            }
                        }
                        // 動畫被收掉，過一會兒才畫下一拍
                        2 => {
                            animator.settle_values();
                            now += Duration::from_secs(5);
                            let nodes = animator.apply_to_nodes(&beats[2], now);
                            check(&nodes, animator.moving_nodes(), "收掉動畫");
                        }
                        // 最後的數值還標成會動，之後才停下
                        _ => {
                            let order: Vec<usize> = animator.moving_nodes().to_vec();
                            check(&beats[1], &order, "最後一格仍標成會動");
                            check(&beats[1], &[], "停下");
                        }
                    }
                }
            }
        }
    }

    /// 卡片已經在畫面上時，動畫的第一格也只更新數字附近，而且與整張重畫相同。
    #[test]
    fn the_first_frame_of_an_animation_updates_only_what_moves() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        for (scale, glass_pct) in [(1.0, 80), (1.5, 80), (1.5, 100), (1.5, 0)] {
            let mut resources = PaintResourceCache::new(&gpu);
            let (mut surface, mut whole) = (BenchSurface::scribbling(), BenchSurface::default());
            let mut draw = |value, moving: &[usize]| {
                let mut packet = RenderPacket::from_tree(
                    340.0,
                    320.0,
                    scale,
                    ThemeMode::Dark,
                    (0, 0),
                    &card(0, value),
                );
                packet.outset_dip = 12.0;
                packet.tone.glass_pct = glass_pct;
                let drawn = surface
                    .draw_frame(&gpu, &mut resources, &packet, None, moving)
                    .expect("split");
                whole.forget();
                whole
                    .draw_frame(&gpu, &mut resources, &packet, None, &[])
                    .expect("full");
                let pixels = |s: &BenchSurface| s.pixels().expect("pixels");
                (drawn, differs(&pixels(&surface), &pixels(&whole)))
            };
            let near = if glass_pct == 0 { 12 } else { 0 };
            assert_eq!(draw(8, &[]).0, Drawn::Whole);
            for value in [9, 10, 11, 100] {
                let (drawn, worst) = draw(value, &[2]);
                assert!(
                    matches!(drawn, Drawn::Part(_)),
                    "玻璃 {glass_pct}：{drawn:?}"
                );
                assert!(worst <= near, "玻璃 {glass_pct}：{value} 差 {worst}");
            }
            let (_, worst) = draw(100, &[]);
            assert!(
                worst <= u8::from(glass_pct == 0),
                "玻璃 {glass_pct}：{worst}"
            );
        }
    }

    /// 毛玻璃沒有文字陰影，但有桌布時仍會挑字色：跳動中的數字每一格都要看得到。
    #[test]
    fn a_counting_number_stays_visible_on_frosted_glass() {
        let picture = std::path::Path::new(r"C:\Windows\Web\Wallpaper\Windows\img0.jpg");
        if !picture.is_file() {
            return;
        }
        for glass in [9, 20, 40, 79] {
            let frames = play(1.5, glass, [31, 78], Some(picture));
            let worst = frames.iter().map(|(a, b, _)| differs(a, b)).max();
            assert!(worst <= Some(12), "玻璃 {glass}：動畫中最多差 {worst:?}");
        }
    }

    /// 純色與左右各半的桌布。
    fn wallpapers(gpu: &SharedGpuDevice) -> Vec<(&'static str, WallpaperBlurCache)> {
        let (width, height) = (320_u32, 180_u32);
        let mut made = Vec::new();
        for (name, left, right) in [
            ("淺色", 236_u8, 236_u8),
            ("深色", 18, 18),
            ("深淺各半", 14, 242),
        ] {
            let mut frame = OffscreenFrame {
                width_px: width,
                height_px: height,
                bgra_pixels: Vec::new(),
            };
            for _ in 0..height {
                for x in 0..width {
                    let shade = if x < width / 2 { left } else { right };
                    frame.bgra_pixels.extend([shade, shade, shade, 255]);
                }
            }
            let file = std::env::temp_dir().join(format!(
                "deskkit-ink-{}-{left}-{right}.png",
                std::process::id()
            ));
            frame.save_png(&file).expect("png");
            let built = WallpaperBlurCache::build_from_file(gpu, file.clone(), 1280, 720, 28.0);
            let _ = std::fs::remove_file(&file);
            made.push((name, built.expect("wallpaper")));
        }
        made
    }

    /// 每一種玻璃刻度、桌布與內容，不論整張、分開或局部畫，任何一格的文字都與整張重畫相同。
    #[test]
    #[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
    fn no_text_goes_missing_at_any_glass_strength() {
        type Scene = fn(u32) -> UiNode;
        fn ring(label: &str, value: u32) -> UiNode {
            UiNode::RingGauge {
                label: label.to_string(),
                ratio: value as f32 / 100.0,
                value_text: format!("{value}%"),
                color: SemanticColor::Accent,
            }
        }
        let scenes: [(&str, Scene); 4] = [
            ("圓環", |v| ring("", v)),
            ("大數字", |v| UiNode::VStack {
                gap: 4.0,
                padding: 14.0,
                children: vec![
                    UiNode::text("處理器", 12.0, false),
                    UiNode::text(format!("{v}%"), 30.0, true),
                ],
            }),
            ("數值列", |v| UiNode::VStack {
                gap: 6.0,
                padding: 14.0,
                children: vec![
                    UiNode::HStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: vec![
                            UiNode::text("使用中", 13.0, false),
                            UiNode::text(format!("{v}.4 GB"), 18.0, true),
                        ],
                    },
                    UiNode::ProgressBar {
                        label: "記憶體".to_string(),
                        ratio: v as f32 / 100.0,
                        value_text: format!("{v}%"),
                        color: SemanticColor::Accent,
                    },
                ],
            }),
            ("圓環與標籤", |v| UiNode::HStack {
                gap: 8.0,
                padding: 10.0,
                children: vec![ring("處理器", v), ring("記憶體", 100 - v)],
            }),
        ];
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let wallpapers = wallpapers(&gpu);
        let mut failures = Vec::new();
        for glass_pct in [0, 9, 13, 19, 20, 47, 79, 80] {
            // 透明卡片動畫中，旁邊文字的陰影留在底圖上，途中只是近似
            let near = |how: &str| {
                if glass_pct < 20 && how.starts_with("動畫") {
                    14
                } else {
                    2
                }
            };
            for (behind, wallpaper) in &wallpapers {
                for theme in [ThemeMode::Dark, ThemeMode::Light] {
                    // 純色桌布只看對比最低的那一種
                    if (*behind, theme) == ("淺色", ThemeMode::Dark)
                        || (*behind, theme) == ("深色", ThemeMode::Light)
                    {
                        continue;
                    }
                    for (name, scene) in scenes {
                        let mut resources = PaintResourceCache::new(&gpu);
                        let (mut card, mut whole) =
                            (BenchSurface::scribbling(), BenchSurface::default());
                        let mut last: Vec<deskkit_common::FlatUiNode> = Vec::new();
                        // (數值, 怎麼畫)：減少動態效果時每次都直接落在新值，與「局部」相同
                        for (at, (value, how)) in [
                            (41, "整張"),
                            (47, "動畫第一格"),
                            (58, "動畫中"),
                            (58, "停下"),
                            (9, "局部（減少動態效果）"),
                            (77, "動畫第一格"),
                            (12, "動畫中斷後局部"),
                            (12, "整張"),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            let nodes = scene(value).to_flat_nodes();
                            let pairs = nodes.iter().zip(&last).enumerate();
                            let changed: Vec<usize> = pairs
                                .filter(|(_, (a, b))| a.kind != b.kind)
                                .map(|(at, _)| at)
                                .collect();
                            let moving: &[usize] =
                                if how.starts_with("動畫") && !how.ends_with("局部") {
                                    &changed
                                } else {
                                    &[]
                                };
                            let mut packet = RenderPacket::from_tree(
                                300.0,
                                150.0,
                                1.25,
                                theme,
                                (490, 200),
                                &UiNode::text("", 11.0, false),
                            );
                            packet.nodes = nodes.clone().into();
                            packet.outset_dip = 12.0;
                            packet.tone.glass_pct = glass_pct;
                            if at == 7 {
                                card.forget();
                            }
                            card.draw_frame(&gpu, &mut resources, &packet, Some(wallpaper), moving)
                                .expect("card");
                            whole.forget();
                            whole
                                .draw_frame(&gpu, &mut resources, &packet, Some(wallpaper), &[])
                                .expect("whole");
                            let pixels = |s: &BenchSurface| s.pixels().expect("pixels");
                            let worst = differs(&pixels(&card), &pixels(&whole));
                            if worst > near(how) {
                                failures.push(format!(
                                    "玻璃 {glass_pct} {behind} {theme:?} {name} {how}：差 {worst}"
                                ));
                            }
                            last = nodes;
                        }
                    }
                }
            }
        }
        assert!(
            failures.is_empty(),
            "{} 格不同：\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn a_counting_number_moves_with_the_chart_and_settles_exactly() {
        for (glass, near) in [(80, 0), (0, 12)] {
            let frames = play(1.5, glass, [31, 78], None);
            let redrawn = frames
                .iter()
                .filter(|(.., drawn)| *drawn == Drawn::Whole)
                .count();
            // 只有第一格，以及數字旁邊的內容第一次移動時
            assert!(redrawn <= 2, "整張重畫 {redrawn} 次");
            let worst = frames.iter().map(|(a, b, _)| differs(a, b)).max();
            assert!(worst <= Some(near), "玻璃 {glass}：動畫中最多差 {worst:?}");
            let (split, full, _) = frames.last().expect("frames");
            // 透明的卡片上模糊的陰影只算一部分時，8 位元進位最多差一階
            let rounding = u8::from(glass == 0);
            assert!(
                differs(split, full) <= rounding,
                "玻璃 {glass}：停下來後相同"
            );
        }
    }
}
