//! 相簿換片中的卡片：毛玻璃、投影與沒有在換的格子只畫一次並留成位圖，之後每一格貼回那一塊，再畫正在換的照片。
//!
//! 貼回去的像素與重畫相同，照片圓角與邊緣的半透明像素因此也完全一樣。換完就丟掉位圖。

#![allow(unsafe_code)]

use std::sync::{Arc, Weak};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_ALIASED, ID2D1Bitmap1};

use super::photo_paint::PhotoScene;
use super::reach::Ruler;
use super::repaint::{self, Frame, PAD, Painted, grow, identical, meets, to_pixels};
use super::{FrameLook, PaintResourceCache, Part, draw_part, motion};
use crate::device::SharedGpuDevice;
use crate::layout::{DrawPrimitive, PrimitiveKind};
use crate::photo::{MAX_PHOTO_CELLS, PhotoCell, PhotoImage, PhotoSet, PhotoTransition};
use crate::wallpaper::WallpaperBlurCache;
use crate::{RenderError, RenderPacket};

/// 一格照片的樣子；只記得是哪一張，不讓換掉的照片留在記憶體裡。
#[derive(Clone)]
struct Seen {
    current: Option<Weak<PhotoImage>>,
    motion: Option<(Weak<PhotoImage>, PhotoTransition, u32, bool)>,
}

impl Seen {
    fn new(cell: &PhotoCell) -> Self {
        Self {
            current: cell.current.as_ref().map(Arc::downgrade),
            motion: cell.motion.as_ref().map(|m| {
                let previous = Arc::downgrade(&m.previous);
                (previous, m.kind, m.time.to_bits(), m.forward)
            }),
        }
    }
}

impl PartialEq for Seen {
    fn eq(&self, other: &Self) -> bool {
        let current = match (&self.current, &other.current) {
            (None, None) => true,
            (Some(a), Some(b)) => Weak::ptr_eq(a, b),
            _ => false,
        };
        current
            && match (&self.motion, &other.motion) {
                (None, None) => true,
                (Some((a, kind_a, time_a, way_a)), Some((b, kind_b, time_b, way_b))) => {
                    Weak::ptr_eq(a, b) && (kind_a, time_a, way_a) == (kind_b, time_b, way_b)
                }
                _ => false,
            }
    }
}

/// 一張卡片上每一格照片的樣子。
#[derive(Clone, Default, PartialEq)]
pub(super) struct Cells(Vec<Seen>);

impl Cells {
    pub(super) fn new(photos: Option<&Arc<PhotoSet>>) -> Self {
        Self(photos.map_or_else(Vec::new, |set| set.cells.iter().map(Seen::new).collect()))
    }

    /// 哪幾格與 `other` 不同。
    fn differ(&self, other: &Self) -> [bool; MAX_PHOTO_CELLS] {
        std::array::from_fn(|at| self.0.get(at) != other.0.get(at))
    }
}

/// 換片期間不變的部分。
pub(super) struct Under {
    bitmap: ID2D1Bitmap1,
    /// 正在換的格子：不在位圖上
    changing: [bool; MAX_PHOTO_CELLS],
}

/// 這一格要畫的範圍：像素、對應的 DIP，以及範圍內的原語。
pub(super) struct Region {
    pub rect: RECT,
    pub area: D2D_RECT_F,
    pub flags: Vec<bool>,
}

fn moving(packet: &RenderPacket) -> [bool; MAX_PHOTO_CELLS] {
    let cells = packet.photos.as_ref().map(|set| &set.cells);
    std::array::from_fn(|at| {
        cells
            .and_then(|cells| cells.get(at))
            .is_some_and(|cell| cell.motion.is_some())
    })
}

/// 換片中（或剛換完）的這一格：不變的部分與要畫的範圍；`None` 時照一般方式畫。
///
/// 第一次畫、卡片本身在動或正在移動時不分開畫：位圖每一格都要重做，反而更慢。
#[allow(clippy::too_many_arguments)]
pub(super) fn plan(
    kept: Option<Under>,
    before: &Painted,
    ruler: (&SharedGpuDevice, &mut PaintResourceCache, &RenderPacket),
    frame: &Frame,
    primitives: &[DrawPrimitive],
    wallpaper: Option<&WallpaperBlurCache>,
    look: &FrameLook,
    surface: (u32, u32),
) -> Result<Option<(Under, Region)>, RenderError> {
    let (gpu, resources, packet) = ruler;
    let now = moving(packet);
    if kept.is_none() && !now.contains(&true) || !frame.only_photos_differ(&before.frame) {
        return Ok(None);
    }
    let Some(scene) = PhotoScene::new(primitives) else {
        return Ok(None);
    };
    if look.blocks.is_some() || !look.same_backdrop(&before.look, frame, &before.frame) {
        return Ok(None);
    }
    let same_places = before.primitives.len() == primitives.len()
        && before.primitives.iter().zip(primitives).all(|(a, b)| {
            let photo = |p: &DrawPrimitive| {
                matches!(&p.kind, PrimitiveKind::Image { asset_id, .. } if asset_id.starts_with("photo:"))
            };
            photo(a) == photo(b) && (!photo(a) || identical(a, b))
        });
    if !same_places {
        return Ok(None);
    }
    let changed = frame.cells.differ(&before.frame.cells);
    // 還留著的位圖上沒有的格子之外都沒變才能沿用
    let kept = kept.filter(|kept| {
        (0..MAX_PHOTO_CELLS).all(|at| kept.changing[at] || !changed[at] && !now[at])
    });
    let ruler = Ruler {
        gpu,
        resources: &*resources,
        packet,
    };
    let Some(region) = region(
        &ruler, &scene, before, frame, primitives, look, changed, surface,
    ) else {
        return Ok(None);
    };
    if let Some(kept) = kept {
        return Ok(Some((kept, region)));
    }
    if !now.contains(&true) {
        return Ok(None);
    }
    let changing = std::array::from_fn(|at| changed[at] || now[at]);
    let bitmap = motion::target(gpu, packet)?;
    motion::draw_on(gpu, packet, &bitmap, &mut |ctx| {
        // SAFETY: `draw_on` 在有效的繪製區間內呼叫，裝置相同。
        unsafe {
            draw_part(
                ctx,
                gpu,
                resources,
                packet,
                primitives,
                wallpaper,
                look,
                Part::Under(&changing),
            )
        }
    })?;
    Ok(Some((Under { bitmap, changing }, region)))
}

/// 換掉的格子，加上按鈕、日期等同時改變的內容。
#[allow(clippy::too_many_arguments)]
fn region(
    ruler: &Ruler<'_>,
    scene: &PhotoScene,
    before: &Painted,
    frame: &Frame,
    primitives: &[DrawPrimitive],
    look: &FrameLook,
    changed: [bool; MAX_PHOTO_CELLS],
    surface: (u32, u32),
) -> Option<Region> {
    let packet = ruler.packet;
    let cells = scene.places(packet, changed);
    let hover = before.frame.card_hover() != frame.card_hover();
    let pairs = before.primitives.iter().zip(primitives).enumerate();
    let others = pairs.filter_map(|(at, (old, new))| {
        let same = identical(old, new)
            && before.frame.same_extras(frame, new)
            && !(hover && matches!(new.kind, PrimitiveKind::Button { .. }));
        // 壓在照片上的字隨照片換色
        let recolored = matches!(new.kind, PrimitiveKind::Text { .. })
            && cells.iter().any(|cell| {
                let frame = D2D_RECT_F {
                    left: new.x,
                    top: new.y,
                    right: new.x + new.width,
                    bottom: new.y + new.height,
                };
                meets(&frame, cell)
            });
        (!same || recolored).then(|| {
            motion::union(
                before.look.extent(ruler, old, at),
                look.extent(ruler, new, at),
            )
        })
    });
    let area = cells.iter().copied().chain(others).reduce(motion::union)?;
    let (rect, area) = to_pixels(area, packet, surface)?;
    let outset = packet.outset_dip.max(0.0);
    let inside = D2D_RECT_F {
        left: area.left - outset,
        top: area.top - outset,
        right: area.right - outset,
        bottom: area.bottom - outset,
    };
    let touches = |p| meets(&grow(repaint::extent(p), PAD), &inside);
    Some(Region {
        rect,
        area,
        flags: primitives.iter().map(touches).collect(),
    })
}

impl Under {
    /// 貼回不變的部分，再畫正在換的照片與上面的內容。
    ///
    /// # Safety
    /// 同 [`super::draw_part`]；`ctx` 的變換把表面左上角對到整數像素。
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn paint(
        &self,
        ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
        gpu: &SharedGpuDevice,
        resources: &mut PaintResourceCache,
        packet: &RenderPacket,
        primitives: &[DrawPrimitive],
        wallpaper: Option<&WallpaperBlurCache>,
        look: &FrameLook,
        region: &Region,
    ) -> Result<(), RenderError> {
        // SAFETY: 由呼叫端保證；裁切成對，`draw_part` 會還原變換。
        unsafe {
            ctx.PushAxisAlignedClip(&raw const region.area, D2D1_ANTIALIAS_MODE_ALIASED);
            motion::paste(ctx, &self.bitmap, Some(&region.area));
            let drawn = draw_part(
                ctx,
                gpu,
                resources,
                packet,
                primitives,
                wallpaper,
                look,
                Part::Over(&self.changing, &region.flags),
            );
            ctx.PopAxisAlignedClip();
            drawn
        }
    }
}

#[cfg(test)]
mod tests {
    use deskkit_common::{ThemeMode, UiNode, WidgetToneConfig};

    use super::super::{BenchSurface, Drawn};
    use super::*;
    use crate::photo::PhotoMotion;

    fn photo(shade: u8) -> Arc<PhotoImage> {
        let pixel = [shade, shade / 2, 255 - shade, 255];
        Arc::new(PhotoImage::new(60, 80, pixel.repeat(60 * 80)).expect("photo"))
    }

    /// 左邊一大格換片，右邊兩格不動；從頭到換完每一格都與整張重畫相同，只更新那一格的範圍。
    #[test]
    fn changing_one_photo_repaints_only_its_cell_and_matches_a_whole_repaint() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let image = |id: &str| UiNode::Image {
            asset_id: id.to_string(),
            corner_radius: 0.0,
        };
        let tree = UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![
                image("photo:0:0,0,220,160"),
                image("photo:1:222,0,118,79"),
                image("photo:2:222,81,118,79"),
            ],
        };
        let photos = [photo(40), photo(120), photo(220), photo(170)];
        for (scale, glass_pct) in [(1.0, 80), (1.5, 0), (1.25, 100), (2.0, 80)] {
            for kind in [
                PhotoTransition::Fade,
                PhotoTransition::Slide,
                PhotoTransition::Zoom,
            ] {
                let mut resources = PaintResourceCache::new(&gpu);
                let (mut partial, mut whole) =
                    (BenchSurface::scribbling(), BenchSurface::default());
                let steps = [
                    None,
                    Some(0.0),
                    Some(0.3),
                    Some(0.31),
                    Some(0.8),
                    None,
                    None,
                ];
                for (at, time) in steps.into_iter().enumerate() {
                    let cells = (0..3).map(|cell| PhotoCell {
                        current: Some(Arc::clone(
                            &photos[if cell == 0 && at > 0 { 3 } else { cell }],
                        )),
                        motion: time.filter(|_| cell == 0).map(|time| PhotoMotion {
                            previous: Arc::clone(&photos[0]),
                            kind,
                            time,
                            forward: true,
                        }),
                    });
                    let mut packet = RenderPacket::from_tree(
                        340.0,
                        160.0,
                        scale,
                        ThemeMode::Dark,
                        (0, 0),
                        &tree,
                    );
                    packet.outset_dip = 24.0;
                    packet.tone = WidgetToneConfig {
                        glass_pct,
                        ..WidgetToneConfig::default()
                    };
                    packet.photos = Some(Arc::new(PhotoSet {
                        cells: cells.collect(),
                    }));
                    let drawn = partial
                        .draw_frame(&gpu, &mut resources, &packet, None, &[])
                        .expect("partial");
                    whole.forget();
                    whole
                        .draw_frame(&gpu, &mut resources, &packet, None, &[])
                        .expect("whole");
                    let (a, b) = (partial.pixels().expect("a"), whole.pixels().expect("b"));
                    let name = format!("縮放 {scale} 玻璃 {glass_pct} {kind:?} 第 {at} 格");
                    assert!(a.bgra_pixels == b.bgra_pixels, "{name}：與整張重畫不同");
                    match drawn {
                        Drawn::Whole => assert_eq!(at, 0, "{name}"),
                        Drawn::Part(rect) => {
                            #[allow(clippy::cast_precision_loss)]
                            let width = (rect.right - rect.left) as f32 / scale;
                            assert!(width < 240.0, "{name}：{rect:?}");
                        }
                        Drawn::Nothing => assert_eq!(at, 6, "{name}"),
                    }
                }
            }
        }
    }
}
