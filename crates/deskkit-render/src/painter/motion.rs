//! 數值與走勢圖動畫中的卡片：不動的內容只畫一次並留成位圖，之後每一格只重畫會動的那一塊。
//!
//! 毛玻璃、桌布取樣、選字色與陰影都不必逐格重算。動畫停止時丟掉位圖，靜止的卡片不占記憶體。

#![allow(unsafe_code)]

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

use super::{FrameLook, PaintResourceCache, Part, draw_part, frame_look};
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::layout::{DrawPrimitive, PrimitiveKind};
use crate::wallpaper::WallpaperBlurCache;
use crate::{RenderError, RenderPacket};

/// 走勢圖的筆畫、文字的邊緣最多超出原語範圍多少（DIP）。
const BLEED: f32 = 3.0;
/// 行高比字本身高：文字與走勢圖上下重疊在這個比例以內時，筆畫其實沒有碰到。
const LINE_PADDING: f32 = 0.2;

/// 一段動畫期間不變的卡片。
pub(super) struct Still {
    /// 整張卡片，沒有會動的內容
    bitmap: ID2D1Bitmap1,
    look: FrameLook,
    primitives: Vec<DrawPrimitive>,
    /// 會動的原語
    moving: Vec<bool>,
    /// 上一格會動的內容所在的範圍（DIP）
    last: Option<D2D_RECT_F>,
    key: Key,
}

/// 這些改變時整張重畫。
#[derive(PartialEq)]
struct Key {
    size: [u32; 4],
    origin: (i32, i32),
    theme: deskkit_common::ThemeMode,
    tone: deskkit_common::WidgetToneConfig,
    fade: u32,
    stack: crate::StackVisual,
    buttons: Vec<crate::ButtonVisualState>,
    font: Option<String>,
    high_contrast: Option<crate::HighContrastPalette>,
    wallpaper: Option<ID2D1Bitmap1>,
}

impl Key {
    /// 卡片本身在動（進場、拿起、換堆疊成員）或有圖示磚時為 `None`，照常整張重畫。
    fn new(packet: &RenderPacket, wallpaper: Option<&WallpaperBlurCache>) -> Option<Self> {
        let stack = packet.stack;
        let calm = packet.opacity >= 0.999
            && (packet.scale - 1.0).abs() <= 0.0005
            && packet.lift <= 0.0
            && stack.content_alpha >= 0.999
            && stack.content_offset_dip.abs() <= 0.01
            && stack.drop_hint_alpha <= 0.004
            && packet.tile_images.is_none()
            && packet.photos.is_none()
            && packet.card_hover <= 0.0;
        calm.then(|| Self {
            size: [
                packet.width_dip,
                packet.height_dip,
                packet.dpi_scale,
                packet.outset_dip,
            ]
            .map(f32::to_bits),
            origin: packet.screen_origin_px,
            theme: packet.theme,
            tone: super::card_tone(packet),
            fade: packet.sonoma_fade.to_bits(),
            stack,
            buttons: packet.button_states.clone(),
            font: packet.font_family.clone(),
            high_contrast: packet.high_contrast,
            wallpaper: wallpaper.map(|w| {
                let (x, y) = packet.screen_origin_px;
                w.at(x, y).bitmap().clone()
            }),
        })
    }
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

fn bounds(p: &DrawPrimitive) -> D2D_RECT_F {
    D2D_RECT_F {
        left: p.x - BLEED,
        top: p.y - BLEED,
        right: p.x + p.width + BLEED,
        bottom: p.y + p.height + BLEED,
    }
}

/// 會動的文字的範圍；只有圖形在動時為 `None`。
pub(super) fn text_extent(primitives: &[DrawPrimitive], moving: &[bool]) -> Option<D2D_RECT_F> {
    primitives
        .iter()
        .zip(moving)
        .filter(|(p, moves)| **moves && !is_art(p))
        .map(|(p, _)| bounds(p))
        .reduce(union)
}

fn union(a: D2D_RECT_F, b: D2D_RECT_F) -> D2D_RECT_F {
    D2D_RECT_F {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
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
    pub(super) fn new(
        gpu: &SharedGpuDevice,
        resources: &mut PaintResourceCache,
        packet: &RenderPacket,
        primitives: &[DrawPrimitive],
        wallpaper: Option<&WallpaperBlurCache>,
        nodes: &[usize],
        before: Option<Self>,
    ) -> Result<Option<Self>, RenderError> {
        let Some(key) = Key::new(packet, wallpaper) else {
            return Ok(None);
        };
        let order = crate::layout::leaf_node_order(&packet.nodes);
        if order.len() != primitives.len() {
            return Ok(None);
        }
        let mut moving: Vec<bool> = order.iter().map(|node| nodes.contains(node)).collect();
        let mut spare = None;
        if let Some(before) = before.filter(|b| b.key == key) {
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
        let look = frame_look(resources, packet, primitives, wallpaper);
        let bitmap = match spare {
            Some(bitmap) => bitmap,
            None => target(gpu, packet)?,
        };
        // SAFETY: `BeginDraw`/`EndDraw` 成對；目標位圖與裝置內容屬於同一個裝置，畫完即解除。
        unsafe {
            let ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| classify_dx_error("CreateDeviceContext(still)", &e))?;
            let dpi = packet.dpi_scale.max(0.5) * 96.0;
            ctx.SetDpi(dpi, dpi);
            ctx.SetTarget(&bitmap);
            ctx.BeginDraw();
            let drawn = draw_part(
                &ctx,
                gpu,
                resources,
                packet,
                primitives,
                wallpaper,
                &look,
                Part::Still(&moving),
            );
            let ended = ctx
                .EndDraw(None, None)
                .map_err(|e| classify_dx_error("EndDraw(still)", &e));
            ctx.SetTarget(None);
            drawn?;
            ended?;
        }
        Ok(Some(Self {
            bitmap,
            look,
            primitives: primitives.to_vec(),
            moving,
            last: None,
            key,
        }))
    }

    /// 這次要動的都已經算在會動的裡面。
    fn agrees(&self, moving: &[bool]) -> bool {
        moving
            .iter()
            .zip(&self.moving)
            .all(|(now, was)| !*now || *was)
    }

    /// 這一格除了會動的內容之外都沒變。`nodes` 是空的表示動畫剛結束：
    /// 結果與整張重畫相同時（見 [`Self::exact`]）只補最後一格。
    pub(super) fn covers(
        &self,
        packet: &RenderPacket,
        primitives: &[DrawPrimitive],
        wallpaper: Option<&WallpaperBlurCache>,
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
        same && Key::new(packet, wallpaper).is_some_and(|key| key == self.key)
            && if nodes.is_empty() {
                self.exact()
            } else {
                let order = crate::layout::leaf_node_order(&packet.nodes);
                let moving: Vec<bool> = order.iter().map(|node| nodes.contains(node)).collect();
                self.agrees(&moving) && on_top(primitives, &self.moving)
            }
    }

    /// 停下來時分開畫的結果與整張重畫相同（透明卡片的陰影最多差一階進位）：會動的文字附近沒有別的文字，貼近字緣的陰影不會重疊兩次。
    fn exact(&self) -> bool {
        if self.look.blocks.is_none() {
            return true;
        }
        let texts = |moves: bool| {
            let pairs = self.primitives.iter().zip(&self.moving);
            pairs
                .filter(move |(p, m)| **m == moves && !is_art(p))
                .map(|(p, _)| bounds(p))
        };
        let shares = |inks: [bool; 2]| inks == [true; 2];
        let all = vec![true; self.moving.len()];
        let blocks = self.look.blocks.as_ref();
        let used = inks_used(&self.primitives, &all, |at| {
            blocks.and_then(|b| b.palette(at)).map(|(_, dark)| *dark)
        });
        texts(true).next().is_none()
            || (!shares(used)
                && texts(true).all(|a| {
                    texts(false).all(|b| {
                        a.left >= b.right
                            || b.left >= a.right
                            || a.top + BLEED >= b.bottom
                            || b.top + BLEED >= a.bottom
                    })
                }))
    }

    /// 這一格要重畫的範圍：`(像素, DIP)`，由表面的左上角算起。
    pub(super) fn region(
        &self,
        packet: &RenderPacket,
        primitives: &[DrawPrimitive],
        surface: (u32, u32),
    ) -> Option<(RECT, D2D_RECT_F)> {
        let now = self.extent(primitives)?;
        let area = self.last.map_or(now, |last| union(last, now));
        let scale = packet.dpi_scale.max(0.5);
        let outset = packet.outset_dip.max(0.0);
        let px = |dip: f32| (dip + outset) * scale;
        let limit = |size: u32| i32::try_from(size).unwrap_or(i32::MAX);
        #[allow(clippy::cast_possible_truncation)]
        let rect = RECT {
            left: (px(area.left).floor() as i32).clamp(0, limit(surface.0)),
            top: (px(area.top).floor() as i32).clamp(0, limit(surface.1)),
            right: (px(area.right).ceil() as i32).clamp(0, limit(surface.0)),
            bottom: (px(area.bottom).ceil() as i32).clamp(0, limit(surface.1)),
        };
        #[allow(clippy::cast_precision_loss)]
        let dip = |px: i32| px as f32 / scale;
        (rect.right > rect.left && rect.bottom > rect.top).then(|| {
            let area = D2D_RECT_F {
                left: dip(rect.left),
                top: dip(rect.top),
                right: dip(rect.right),
                bottom: dip(rect.bottom),
            };
            (rect, area)
        })
    }

    fn extent(&self, primitives: &[DrawPrimitive]) -> Option<D2D_RECT_F> {
        primitives
            .iter()
            .zip(&self.moving)
            .filter(|(_, moves)| **moves)
            .map(|(p, _)| bounds(p))
            .reduce(union)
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
        self.last = self.extent(primitives);
        // SAFETY: 由呼叫端確保 `ctx` 有效；裁切、混合方式與變換都成對還原。
        unsafe {
            let mut transform = Matrix3x2::identity();
            ctx.GetTransform(&raw mut transform);
            if let Some(area) = &area {
                ctx.PushAxisAlignedClip(area, D2D1_ANTIALIAS_MODE_ALIASED);
            }
            let part = area.as_ref().map(std::ptr::from_ref);
            ctx.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
            ctx.DrawBitmap(
                &self.bitmap,
                part,
                1.0,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                part,
                None,
            );
            ctx.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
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
type Plan = (Option<Box<Still>>, Option<(RECT, D2D_RECT_F)>);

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
    moving: &[usize],
    surface: (u32, u32),
) -> Result<Plan, RenderError> {
    if let Some(ready) = &before {
        if ready.covers(packet, primitives, wallpaper, moving) {
            let region = ready.region(packet, primitives, surface);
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
        moving,
        before.map(|b| *b),
    )?;
    Ok((still.map(Box::new), None))
}

/// 每個會動的原語用到哪一種字：白字、深墨字。
pub(super) fn inks_used(
    primitives: &[DrawPrimitive],
    moving: &[bool],
    dark: impl Fn(usize) -> Option<bool>,
) -> [bool; 2] {
    let mut used = [false; 2];
    for (at, (p, moves)) in primitives.iter().zip(moving).enumerate() {
        if *moves && !is_art(p) {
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

pub(super) fn target(
    gpu: &SharedGpuDevice,
    packet: &RenderPacket,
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
                        width: px(packet.width_dip),
                        height: px(packet.height_dip),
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

    use super::super::{OffscreenFrame, OffscreenRenderer, capture_offscreen};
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
    #[allow(clippy::too_many_lines)]
    fn play(
        scale: f32,
        glass_pct: u8,
        values: [u32; 2],
    ) -> Vec<(OffscreenFrame, OffscreenFrame, Option<RECT>)> {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut renderer = OffscreenRenderer::new(&gpu);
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
        let full: Vec<_> = frames
            .iter()
            .map(|(packet, _)| renderer.render_to_frame(&gpu, packet, None).expect("full"))
            .collect();
        let size = (full[0].width_px, full[0].height_px);
        let mut out = Vec::new();
        for (upto, full) in full.into_iter().enumerate() {
            let resources = &mut renderer.resources;
            resources.held = super::super::InkMemory::default();
            let mut region = None;
            // SAFETY: `capture_offscreen` 在有效的 `BeginDraw`/`EndDraw` 區間內呼叫；同一張位圖由第一格依序畫到這一格。
            let split = unsafe {
                capture_offscreen(&gpu, size.0, size.1, scale * 96.0, &mut |ctx| {
                    let mut still = None;
                    for (packet, moving) in &frames[..=upto] {
                        let measurer = super::super::DirectWriteMeasurer {
                            dwrite: &gpu.dwrite_factory,
                            formats: &resources.formats,
                            fonts: &resources.fonts,
                            audit_family: None,
                            heavier: super::super::card_heavier(packet),
                        };
                        let primitives = resources.layout_engine.compute_flat(
                            &packet.nodes,
                            packet.width_dip,
                            packet.height_dip,
                            &measurer,
                        )?;
                        let (next, part) = plan(
                            still.take(),
                            &gpu,
                            resources,
                            packet,
                            &primitives,
                            None,
                            moving,
                            size,
                        )?;
                        region = part.map(|(rect, _)| rect);
                        still = next;
                        match &mut still {
                            Some(still) => still.paint(
                                ctx,
                                &gpu,
                                resources,
                                packet,
                                &primitives,
                                None,
                                part.map(|(_, area)| area),
                            )?,
                            None => super::super::draw_packet_into_context(
                                ctx,
                                &gpu,
                                resources,
                                packet,
                                &primitives,
                                None,
                            )?,
                        }
                    }
                    Ok(())
                })
            }
            .expect("split");
            out.push((split, full, region));
        }
        out
    }

    fn differs(a: &OffscreenFrame, b: &OffscreenFrame) -> u8 {
        let pairs = a.bgra_pixels.iter().zip(&b.bgra_pixels);
        pairs.map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0)
    }

    #[test]
    fn a_sliding_chart_redraws_only_itself_and_matches_a_full_redraw() {
        for (scale, glass) in [(1.0, 80), (1.25, 0), (1.5, 80), (1.5, 0), (1.75, 40)] {
            let frames = play(scale, glass, [45, 45]);
            for (at, (split, full, region)) in frames.iter().enumerate() {
                assert_eq!(
                    differs(split, full),
                    0,
                    "縮放 {scale} 玻璃 {glass} 第 {at} 格"
                );
                // 第一格整張，之後（含最後補上的一格）都只有走勢圖
                assert_eq!(
                    region.is_none(),
                    at == 0,
                    "縮放 {scale} 玻璃 {glass} 第 {at} 格"
                );
                if let Some(rect) = region {
                    #[allow(clippy::cast_possible_wrap)]
                    let height = full.height_px as i32;
                    assert!(rect.bottom - rect.top < height * 2 / 3, "{rect:?}");
                }
            }
        }
    }

    #[test]
    fn a_counting_number_moves_with_the_chart_and_settles_exactly() {
        for (glass, near) in [(80, 0), (0, 12)] {
            let frames = play(1.5, glass, [31, 78]);
            let redrawn = frames
                .iter()
                .filter(|(.., region)| region.is_none())
                .count();
            // 只有第一格，以及數字旁邊的內容第一次移動時
            assert!(redrawn <= 2, "整張重畫 {redrawn} 次");
            let worst = frames.iter().map(|(a, b, _)| differs(a, b)).max();
            assert!(worst <= Some(near), "玻璃 {glass}：動畫中最多差 {worst:?}");
            let (split, full, _) = frames.last().expect("frames");
            // 透明的卡片上陰影分兩次疊，8 位元進位最多差一階
            let rounding = u8::from(glass == 0);
            assert!(
                differs(split, full) <= rounding,
                "玻璃 {glass}：停下來後相同"
            );
        }
    }
}
