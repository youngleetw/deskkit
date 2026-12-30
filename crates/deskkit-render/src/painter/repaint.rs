//! 桌面卡片的每一格要畫多少：什麼都不畫、只畫改變的範圍，或整張重畫。
//!
//! 每張卡片記得上一次真正畫出來的內容（[`Painted`]，只有排版結果與配色，沒有位圖）。新的一格與它逐項比較：
//! 改變的原語、按鈕與頁碼各自換算成最多會畫到的範圍（[`extent`]，含透明卡片上文字陰影散開的距離），
//! 在合起來的範圍內把整張卡片照常重畫，結果與整張重畫相同。只要有一項無法確定，就整張重畫。

#![allow(unsafe_code)]

use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, D2D1_PRIMITIVE_BLEND_ADD,
    D2D1_PRIMITIVE_BLEND_SOURCE_OVER, ID2D1Bitmap1, ID2D1DeviceContext,
};
use windows_numerics::Matrix3x2;

use super::album;
use super::motion::{self, Still};
use super::reach::{self, Reach, Ruler};
use super::{
    BlockLooks, DirectWriteMeasurer, FrameLook, GAUGE_LABEL_BAND, InkMemory, PaintResourceCache,
    Part, card_heavier, card_tone, draw_part, frame_look,
};
use crate::device::SharedGpuDevice;
use crate::glass::TextShadow;
use crate::layout::{DrawPrimitive, PrimitiveKind};
use crate::photo::PhotoImage;
use crate::wallpaper::WallpaperBlurCache;
use crate::{ButtonVisualState, RenderError, RenderPacket, StackIndicator, TileImages};

/// 改變的範圍超過卡片的這個比例時整張重畫：省下的不多，少一條路徑。
const MOST_OF_CARD: f32 = 0.8;
/// 反鋸齒與線寬最多超出計算範圍多少（DIP）。
pub(super) const PAD: f32 = 3.0;
/// 模糊的陰影最遠到標準差的幾倍。
const BLUR_REACH: f32 = 3.0;
/// 多分一塊的固定成本相當於這麼大的面積（DIP²）：合起來多畫的不到這麼多就合併。
const SPLIT_COST: f32 = 9000.0;
/// 一次最多分幾塊。
const MAX_REGIONS: usize = 4;
/// 動畫中圓環與長條的末端移動不到這麼多像素時，看不出差別。
const VISIBLE_STEP_PX: f32 = 0.5;
/// 拖移中的透明卡片只有顏色隨桌布微調時，最多隔這麼久重畫一次；換字色一律立刻重畫。
const TINT_HOLD: Duration = Duration::from_millis(120);

/// 這一格畫了什麼。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Drawn {
    /// 與畫面上相同，沒有畫也不必送出
    #[default]
    Nothing,
    /// 只有這個範圍（像素，由表面左上角算起）
    Part(RECT),
    /// 整張表面
    Whole,
}

/// 除了內容、按鈕、頁碼與桌布之外，決定卡片長相的全部條件。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Scene {
    size: [u32; 4],
    /// 不透明度、縮放、拿起的程度
    pose: [f32; 3],
    theme: deskkit_common::ThemeMode,
    tone: deskkit_common::WidgetToneConfig,
    fade: u32,
    /// 只在滑鼠移入時出現的按鈕
    card_hover: u32,
    /// 頁碼另外比較，這裡一律是 `None`
    stack: crate::StackVisual,
    font: Option<String>,
    high_contrast: Option<crate::HighContrastPalette>,
    /// 字型重新載入後不同
    fonts: u64,
}

impl Scene {
    fn new(packet: &RenderPacket, fonts: u64) -> Self {
        // 逐欄列出：封包多了新的欄位時，這裡編譯不過，不會漏了比較
        let RenderPacket {
            width_dip,
            height_dip,
            dpi_scale,
            theme,
            screen_origin_px: _,
            nodes: _,
            opacity,
            sonoma_fade,
            stack,
            scale,
            outset_dip,
            lift,
            button_states: _,
            high_contrast,
            tone: _,
            font_family,
            tile_images: _,
            photos: _,
            cover: _,
            card_hover,
        } = packet;
        Self {
            size: [*width_dip, *height_dip, *dpi_scale, *outset_dip].map(f32::to_bits),
            pose: [*opacity, *scale, *lift],
            theme: *theme,
            tone: card_tone(packet),
            fade: sonoma_fade.to_bits(),
            card_hover: card_hover.to_bits(),
            stack: crate::StackVisual {
                indicator: None,
                ..*stack
            },
            font: font_family.clone(),
            high_contrast: *high_contrast,
            fonts,
        }
    }

    /// 從 `before` 到這裡，不透明度、縮放、淡化與按鈕的變化小到螢幕顯示不出來。
    ///
    /// 有任何一項剛到終點（0 或 1）時一定不算：停下來的那一格要畫到準確的位置。
    fn hardly_moved(&self, before: &Self) -> bool {
        let [opacity, scale, lift] = self.pose;
        let [was_opacity, was_scale, was_lift] = before.pose;
        let bits = f32::from_bits;
        let edge = bits(self.size[0]).max(bits(self.size[1])) * 0.5 * bits(self.size[2]);
        let others = Self {
            pose: before.pose,
            fade: before.fade,
            card_hover: before.card_hover,
            ..self.clone()
        };
        others == *before
            && creeps(was_opacity, opacity, 1.0)
            && creeps(was_scale, scale, edge)
            && creeps(was_lift, lift, 1.0)
            && creeps(bits(before.fade), bits(self.fade), 1.0)
            && creeps(bits(before.card_hover), bits(self.card_hover), 1.0)
    }

    /// 卡片本身沒有在動（進場、拿起、換堆疊成員）：位置能直接換算，不必整張重畫。
    fn calm(&self) -> bool {
        let [opacity, scale, lift] = self.pose;
        opacity >= 0.999
            && (scale - 1.0).abs() <= 0.0005
            && lift <= 0.0
            && self.stack.content_alpha >= 0.999
            && self.stack.content_offset_dip.abs() <= 0.01
            && self.stack.drop_hint_alpha <= 0.004
    }
}

/// 畫一格需要比較的全部內容。
#[derive(Clone, PartialEq)]
pub(super) struct Frame {
    scene: Scene,
    origin: (i32, i32),
    wallpaper: Option<ID2D1Bitmap1>,
    indicator: Option<StackIndicator>,
    buttons: Vec<ButtonVisualState>,
    tiles: Shared<TileImages>,
    has_photos: bool,
    /// 每一格照片的樣子；宿主換了一份內容相同的清單不算改變
    pub(super) cells: album::Cells,
    cover: Shared<PhotoImage>,
}

/// 宿主提供的一份圖片；同一份才算相同。只記得是哪一份，不讓換掉的圖片留在記憶體裡。
struct Shared<T>(Option<Weak<T>>);

impl<T> Shared<T> {
    fn new(images: Option<&Arc<T>>) -> Self {
        Self(images.map(Arc::downgrade))
    }
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            // 還有人記得時位址不會被重複使用
            (Some(a), Some(b)) => Weak::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Frame {
    pub(super) fn new(
        resources: &PaintResourceCache,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
    ) -> Self {
        let (x, y) = packet.screen_origin_px;
        let mut buttons = packet.button_states.clone();
        buttons.sort_by(|a, b| a.action_id.cmp(&b.action_id));
        Self {
            scene: Scene::new(packet, resources.fonts_epoch),
            origin: packet.screen_origin_px,
            wallpaper: wallpaper.map(|w| w.at(x, y).bitmap().clone()),
            indicator: packet.stack.indicator,
            buttons,
            tiles: Shared::new(packet.tile_images.as_ref()),
            has_photos: packet.photos.is_some(),
            cells: album::Cells::new(packet.photos.as_ref()),
            cover: Shared::new(packet.cover.as_ref()),
        }
    }

    /// 可以把會動的內容分開畫。
    pub(super) fn splits(&self) -> bool {
        self.scene.calm()
            && self.tiles.0.is_none()
            && !self.has_photos
            && f32::from_bits(self.scene.card_hover) <= 0.0
    }

    /// 滑鼠移入時才出現的按鈕目前的不透明度。
    pub(super) const fn card_hover(&self) -> u32 {
        self.scene.card_hover
    }

    /// 卡片靜止在原處，除了照片、按鈕與滑鼠停留之外都相同。
    pub(super) fn only_photos_differ(&self, before: &Self) -> bool {
        let scene = Scene {
            card_hover: self.scene.card_hover,
            ..before.scene.clone()
        };
        self.scene.calm()
            && self.scene == scene
            && self.origin == before.origin
            && self.wallpaper == before.wallpaper
            && self.indicator == before.indicator
            && self.tiles == before.tiles
            && self.cover == before.cover
    }

    /// 除了桌布上的位置之外都相同，而且內容完整顯示（沒有在淡入或換堆疊成員）。
    fn only_moved(&self, before: &Self) -> bool {
        let still_there = Self {
            origin: before.origin,
            wallpaper: before.wallpaper.clone(),
            ..self.clone()
        };
        let stack = &self.scene.stack;
        still_there == *before
            && self.scene.pose[0] >= 0.999
            && stack.content_alpha >= 0.999
            && stack.content_offset_dip.abs() <= 0.01
    }

    /// 卡片本體連同拿起的放大（DIP）：移動時只有這裡的桌布不同，外面的投影不變。
    fn card_area(&self) -> D2D_RECT_F {
        let [width, height, ..] = self.scene.size.map(f32::from_bits);
        let more = (self.scene.pose[1] - 1.0).max(0.0) * 0.5;
        D2D_RECT_F {
            left: -width * more - PAD,
            top: -height * more - PAD,
            right: width * (1.0 + more) + PAD,
            bottom: height * (1.0 + more) + PAD,
        }
    }

    fn button(&self, action_id: &str) -> Option<&ButtonVisualState> {
        self.buttons.iter().find(|b| b.action_id == action_id)
    }

    /// 這個原語以外的條件（按鈕狀態、圖示）與另一格相同。
    pub(super) fn same_extras(&self, other: &Self, p: &DrawPrimitive) -> bool {
        let (PrimitiveKind::Button { action_id, .. } | PrimitiveKind::Slider { action_id, .. }) =
            &p.kind
        else {
            return true;
        };
        // 舊的那一份已經釋放時無從比較，當作不同
        let image = |frame: &Self| match &frame.tiles.0 {
            None => Some(None),
            Some(tiles) => {
                let tiles = tiles.upgrade()?;
                Some(
                    tiles
                        .get(action_id)
                        .map(|t| Arc::as_ptr(&t.bgra).cast::<u8>()),
                )
            }
        };
        let same_image =
            self.tiles == other.tiles || image(self).is_some_and(|a| image(other) == Some(a));
        same_image && self.button(action_id) == other.button(action_id)
    }
}

/// 上一次畫出來的內容。
pub(super) struct Painted {
    pub(super) frame: Frame,
    pub(super) primitives: Vec<DrawPrimitive>,
    pub(super) look: Rc<FrameLook>,
    /// 這個範圍（DIP）是動畫中分開畫的，陰影還不精確：下一次一定要重畫
    rough: Option<D2D_RECT_F>,
    /// 拖移中由 [`CardFrames::carried`] 貼上內容：可能差一階，停下來要準確重畫
    pasted: bool,
    at: Instant,
}

/// 與上一次相比要畫多少。
enum Change {
    Nothing,
    /// 各個不同的範圍，卡片座標（DIP）；至少一個
    Areas(Vec<D2D_RECT_F>),
    Whole,
}

/// 顏色差不到半階（8 位元），或邊緣移動造成的差別不到半階。
const UNSEEN: f32 = 0.5 / 255.0;
/// 開關的圓鈕走完全程的像素數（以最高的顯示比例估計）。
const SWITCH_TRAVEL: f32 = 48.0;

/// 還在往終點走，而且這一步乘上 `weight` 之後看不出來。
#[allow(clippy::float_cmp)]
fn creeps(from: f32, to: f32, weight: f32) -> bool {
    from == to || (to != 0.0 && to != 1.0 && (from - to).abs() * weight < UNSEEN)
}

impl Painted {
    /// 整張卡片的動畫接近終點時，每一格的變化小到顯示不出來：累積到看得出來或停下來才畫。
    fn hardly_moved(&self, frame: &Frame, primitives: &[DrawPrimitive]) -> bool {
        let buttons = |a: &ButtonVisualState, b: &ButtonVisualState| {
            let same = ButtonVisualState {
                hover: a.hover,
                press: a.press,
                toggle: a.toggle,
                ..b.clone()
            };
            let slides = match (a.toggle, b.toggle) {
                (Some(from), Some(to)) => creeps(from, to, SWITCH_TRAVEL),
                (from, to) => from == to,
            };
            *a == same && slides && creeps(a.hover, b.hover, 1.0) && creeps(a.press, b.press, 1.0)
        };
        let still_there = Frame {
            scene: self.frame.scene.clone(),
            buttons: self.frame.buttons.clone(),
            ..frame.clone()
        };
        self.frame == still_there
            && frame.scene.hardly_moved(&self.frame.scene)
            && self.frame.buttons.len() == frame.buttons.len()
            && self
                .frame
                .buttons
                .iter()
                .zip(&frame.buttons)
                .all(|(a, b)| buttons(a, b))
            && self.primitives.len() == primitives.len()
            && self
                .primitives
                .iter()
                .zip(primitives)
                .all(|(a, b)| identical(a, b))
    }

    /// 動畫的這一格看不出與畫面上不同：文字相同，長條與圓環末端的移動不到半個像素。
    fn looks_the_same(&self, frame: &Frame, primitives: &[DrawPrimitive]) -> bool {
        self.frame == *frame
            && self.primitives.len() == primitives.len()
            && self
                .primitives
                .iter()
                .zip(primitives)
                .all(|(a, b)| identical(a, b) || nearly(a, b, frame.scale()))
    }

    /// 畫面上只有這個範圍（卡片座標，DIP）與這一格不同；要整張重畫時為 `None`。
    pub(super) fn area(
        &self,
        frame: &Frame,
        primitives: &[DrawPrimitive],
        look: &FrameLook,
        ruler: &Ruler<'_>,
    ) -> Option<D2D_RECT_F> {
        match self.change(frame, primitives, look, ruler) {
            Change::Areas(areas) => areas.into_iter().reduce(motion::union),
            _ => None,
        }
    }

    fn change(
        &self,
        frame: &Frame,
        primitives: &[DrawPrimitive],
        look: &FrameLook,
        ruler: &Ruler<'_>,
    ) -> Change {
        // 照片畫在內容底下，日期的字色也看照片：有任何不同就整張重畫
        if self.frame.has_photos != frame.has_photos
            || self.frame.cells != frame.cells
            // 換了封面也很少發生，一併處理
            || self.frame.cover != frame.cover
            || self.frame.scene != frame.scene
            || !self.look.same_surface(look, &self.frame, frame)
        {
            return Change::Whole;
        }
        let same = |i: usize, j: usize| {
            let (a, b) = (&self.primitives[i], &primitives[j]);
            identical(a, b)
                && self.look.of(i) == look.of(j)
                && self.look.caption(i) == look.caption(j)
                && self.frame.same_extras(frame, b)
        };
        let (before, after) = (self.primitives.len(), primitives.len());
        let mut areas: Vec<D2D_RECT_F> = self.rough.into_iter().collect();
        // 內容與文字陰影都裁在卡片裡，外面的不必重畫也不算面積
        let card = frame.card_area();
        let mut add = |rect: D2D_RECT_F| areas.extend(overlap(&rect, &card));
        if before == after {
            let pairs = self.primitives.iter().zip(primitives).enumerate();
            for (at, (old, new)) in pairs.filter(|(at, _)| !same(*at, *at)) {
                let still = self.look.of(at) == look.of(at)
                    && self.look.caption(at) == look.caption(at)
                    && self.frame.same_extras(frame, new);
                // 位置與配色不變：只看真正不同的部分
                if let Some(part) = reach::between(old, new).filter(|_| still) {
                    if let Some(rect) = look.cast(part, new, at, Cast::Whole) {
                        add(rect);
                    }
                } else if let Some(hand) = second_hand(old, new).filter(|_| still) {
                    // 透明卡片上與整面錶一樣留出陰影散開的距離
                    let reach = (new.x - look.extent(ruler, new, at).left).max(PAD);
                    add(grow(hand, reach));
                } else {
                    add(self.look.extent(ruler, old, at));
                    add(look.extent(ruler, new, at));
                }
            }
        } else {
            // 多了或少了幾項：前後相同的不動，中間的都算改變
            let shorter = before.min(after);
            let head = (0..shorter).take_while(|at| same(*at, *at)).count();
            let tail = (0..shorter - head)
                .take_while(|at| same(before - 1 - at, after - 1 - at))
                .count();
            let gone = self.primitives.iter().enumerate();
            for (at, p) in gone.take(before - tail).skip(head) {
                add(self.look.extent(ruler, p, at));
            }
            let new = primitives.iter().enumerate();
            for (at, p) in new.take(after - tail).skip(head) {
                add(look.extent(ruler, p, at));
            }
        }
        if self.frame.indicator != frame.indicator {
            // 頁碼在卡片外側
            let pages = [&self.frame, frame].map(Frame::indicator_extent);
            areas.extend(pages.into_iter().flatten());
        }
        if areas.is_empty() {
            Change::Nothing
        } else if !frame.scene.calm() || frame.has_photos {
            Change::Whole
        } else {
            Change::Areas(areas)
        }
    }

    /// 毛玻璃卡片只是移到桌布的另一處：內容畫出來完全相同。
    fn carries(&self, frame: &Frame, primitives: &[DrawPrimitive], look: &FrameLook) -> bool {
        frame.wallpaper.is_some()
            && !look.follows_nothing()
            && frame.only_moved(&self.frame)
            && self.look.blocks.is_none()
            && look.blocks.is_none()
            && self.look.card.palette == look.card.palette
            && self.primitives.len() == primitives.len()
            && self
                .primitives
                .iter()
                .zip(primitives)
                .all(|(a, b)| identical(a, b))
    }

    /// 卡片只是移到桌布的另一處，字色都沒有換。
    fn only_tint(&self, frame: &Frame, primitives: &[DrawPrimitive], look: &FrameLook) -> bool {
        let still_there = Frame {
            origin: self.frame.origin,
            wallpaper: self.frame.wallpaper.clone(),
            ..frame.clone()
        };
        self.rough.is_none()
            && self.frame == still_there
            && self.look.follows_nothing()
            && look.follows_nothing()
            && self.look.card.ink == look.card.ink
            && self.primitives.len() == primitives.len()
            && (0..primitives.len()).all(|at| {
                // 字色、次要文字為了看得清楚換了幾層濃度，以及漲跌記號與數字用哪一版顏色
                let ink = |(palette, dark): &(crate::theme::ThemePalette, bool)| {
                    let marks = palette.status;
                    let marks = marks.map(|all| all.map(|s| (s.glyph, s.figure == s.glyph)));
                    (*dark, palette.place.map(|place| place.raised), marks)
                };
                let inks = |look: &FrameLook| (look.of(at).map(ink), look.caption(at).map(ink));
                identical(&self.primitives[at], &primitives[at]) && inks(&self.look) == inks(look)
            })
    }
}

impl Frame {
    fn scale(&self) -> f32 {
        f32::from_bits(self.scene.size[2]).max(0.5)
    }

    fn indicator_extent(&self) -> Option<D2D_RECT_F> {
        let indicator = self.indicator?;
        let [width, height, ..] = self.scene.size.map(f32::from_bits);
        let layout = crate::stack_dots::layout_on(
            width,
            height,
            indicator.total,
            indicator.position,
            indicator.side,
        );
        let (_, top, _, bottom) = layout.platter;
        let half = crate::stack_dots::PLATTER_WIDTH * 0.5;
        Some(grow(
            D2D_RECT_F {
                left: layout.center_x - half,
                top,
                right: layout.center_x + half,
                bottom,
            },
            PAD,
        ))
    }
}

impl FrameLook {
    pub(super) fn of(&self, at: usize) -> Option<&(crate::theme::ThemePalette, bool)> {
        self.blocks.as_ref()?.palette(at)
    }

    fn caption(&self, at: usize) -> Option<&(crate::theme::ThemePalette, bool)> {
        let captions = &self.blocks.as_ref()?.captions;
        captions.iter().find(|(of, _)| *of == at).map(|(_, l)| l)
    }

    /// 卡片底下沒有畫桌布（完全透明）：移動時不必跟著重畫。
    fn follows_nothing(&self) -> bool {
        self.card.blur <= 0.001
    }

    /// 內容以外的部分（底色、桌布、投影、邊框）畫出來相同。
    pub(super) fn same_backdrop(&self, other: &Self, frame: &Frame, next: &Frame) -> bool {
        let backdrop = |look: &Self, frame: &Frame| {
            let place = |r: D2D_RECT_F| [r.left, r.top, r.right, r.bottom].map(f32::to_bits);
            (!look.follows_nothing())
                .then(|| (frame.wallpaper.clone(), look.card.src_rect.map(place)))
        };
        self.card.palette == other.card.palette
            && self.card.blur.to_bits() == other.card.blur.to_bits()
            && backdrop(self, frame) == backdrop(other, next)
    }

    /// 內容以外的部分畫出來相同，文字陰影也相同。
    fn same_surface(&self, other: &Self, frame: &Frame, next: &Frame) -> bool {
        let shadows = |look: &Self| look.blocks.as_ref().map(|b| b.shadows);
        let layered =
            |s: &Option<[Option<TextShadow>; 2]>| s.map(|s| s.iter().any(Option::is_some));
        let (a, b) = (shadows(self), shadows(other));
        self.same_backdrop(other, frame, next)
            && layered(&a) == layered(&b)
            // 某一種字剛出現或全部不見時，用到它的原語都算改變；兩邊都有就要相同
            && a.iter().flatten().zip(b.iter().flatten()).all(|(a, b)| a == b || a.is_none() || b.is_none())
    }

    /// 一個原語畫到哪裡；透明卡片上連同它的文字陰影。
    pub(super) fn extent(&self, ruler: &Ruler<'_>, p: &DrawPrimitive, at: usize) -> D2D_RECT_F {
        let palette = self.of(at).map_or(&self.card.palette, |(own, _)| own);
        let reach = ruler.reach(p, palette, self.blocks.is_some());
        self.cast(reach, p, at, Cast::Whole)
            .unwrap_or_else(|| self.most(p, at))
    }

    /// 不量文字、以排版的整個框計算；一定不小於 [`Self::extent`]。
    fn most(&self, p: &DrawPrimitive, at: usize) -> D2D_RECT_F {
        let own = grow(extent(p), PAD);
        let Some(blocks) = self.blocks.as_deref().filter(|_| motion::has_text(p)) else {
            return own;
        };
        grow(own, blocks.shadow_reach(p, at, Cast::Whole))
    }

    /// 圖形與文字的範圍加上反鋸齒，透明卡片上文字再加陰影。
    pub(super) fn cast(
        &self,
        part: Reach,
        p: &DrawPrimitive,
        at: usize,
        cast: Cast,
    ) -> Option<D2D_RECT_F> {
        let shadow = self.blocks.as_deref();
        let shadow = shadow.map_or(0.0, |blocks| blocks.shadow_reach(p, at, cast));
        reach::grown(part, PAD, PAD + shadow)
    }
}

/// 要算哪些文字陰影。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cast {
    /// 貼近字緣與散開的兩層
    Whole,
    /// 只有貼近字緣的一層
    Contact,
}

impl BlockLooks {
    fn shadow_reach(&self, p: &DrawPrimitive, at: usize, cast: Cast) -> f32 {
        let used = motion::inks_used(std::slice::from_ref(p), &[true], |_| {
            self.palette(at).map(|(_, dark)| *dark)
        });
        let layers = self.shadows.iter().zip(used).filter(|(_, used)| *used);
        layers
            .filter_map(|(shadow, _)| shadow.as_ref())
            .flat_map(|s| std::iter::once(s.contact).chain(s.air.filter(|_| cast == Cast::Whole)))
            .map(|layer| BLUR_REACH * layer.sigma + layer.dy.abs() + 1.0)
            .fold(0.0, f32::max)
    }
}

pub(super) fn grow(r: D2D_RECT_F, by: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left - by,
        top: r.top - by,
        right: r.right + by,
        bottom: r.bottom + by,
    }
}

/// 共同的部分；沒有交集時為 `None`。
fn overlap(a: &D2D_RECT_F, b: &D2D_RECT_F) -> Option<D2D_RECT_F> {
    meets(a, b).then(|| D2D_RECT_F {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    })
}

pub(super) fn meets(a: &D2D_RECT_F, b: &D2D_RECT_F) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// 畫出來一定相同。走勢圖以負號表示還沒有資料的部分，`-0.0` 與 `0.0` 因此不同。
pub(super) fn identical(a: &DrawPrimitive, b: &DrawPrimitive) -> bool {
    let signs = |p: &DrawPrimitive| match &p.kind {
        PrimitiveKind::Sparkline {
            primary, secondary, ..
        } => primary
            .iter()
            .chain(secondary.iter().flatten())
            .map(|v| v.is_sign_negative())
            .collect(),
        _ => Vec::new(),
    };
    a == b && signs(a) == signs(b)
}

/// 只有長條或圓環的比例不同，而且末端移動不到 [`VISIBLE_STEP_PX`]。
fn nearly(a: &DrawPrimitive, b: &DrawPrimitive, scale: f32) -> bool {
    let mut moved = b.clone();
    if let (
        PrimitiveKind::RangeBar {
            start: s0,
            end: e0,
            marker: m0,
            ..
        },
        PrimitiveKind::RangeBar {
            start, end, marker, ..
        },
    ) = (&a.kind, &mut moved.kind)
    {
        let steps = [
            (*s0, *start),
            (*e0, *end),
            (m0.unwrap_or(0.0), marker.unwrap_or(0.0)),
        ];
        (*start, *end, *marker) = (*s0, *e0, *m0);
        let unseen = |(from, to): (f32, f32)| {
            from.to_bits() == to.to_bits()
                || (0.01..0.99).contains(&from)
                    && (0.01..0.99).contains(&to)
                    && (from - to).abs() * a.width * scale < VISIBLE_STEP_PX
        };
        return steps.into_iter().all(unseen) && *a == moved;
    }
    let (from, to, length) = match (&a.kind, &mut moved.kind) {
        (
            PrimitiveKind::RingGauge { ratio: from, .. },
            PrimitiveKind::RingGauge { ratio: to, .. },
        )
        | (
            PrimitiveKind::ArcGauge { ratio: from, .. },
            PrimitiveKind::ArcGauge { ratio: to, .. },
        ) => {
            let across = a.width.min(a.height);
            (*from, to, across * std::f32::consts::PI)
        }
        (
            PrimitiveKind::ProgressBar { ratio: from, .. },
            PrimitiveKind::ProgressBar { ratio: to, .. },
        )
        | (PrimitiveKind::Slider { ratio: from, .. }, PrimitiveKind::Slider { ratio: to, .. }) => {
            (*from, to, a.width)
        }
        _ => return false,
    };
    // 接近空或滿時畫法不同，照實畫
    let middle = |v: f32| (0.01..0.99).contains(&v);
    if !middle(from) || !middle(*to) || (from - *to).abs() * length * scale >= VISIBLE_STEP_PX {
        return false;
    }
    *to = from;
    *a == moved
}

/// 錶面只有秒針走了：前後兩支秒針合起來的範圍；其餘情形為 `None`。
fn second_hand(old: &DrawPrimitive, new: &DrawPrimitive) -> Option<D2D_RECT_F> {
    let (PrimitiveKind::Image { asset_id: from, .. }, PrimitiveKind::Image { asset_id: to, .. }) =
        (&old.kind, &new.kind)
    else {
        return None;
    };
    let place = |p: &DrawPrimitive| [p.x, p.y, p.width, p.height].map(f32::to_bits);
    if place(old) != place(new) {
        return None;
    }
    let (left, top, right, bottom) = crate::scene_art::second_hand_area(from, to)?;
    let radius = new.width.min(new.height) * 0.5;
    let (x, y) = (new.x + new.width * 0.5, new.y + new.height * 0.5);
    Some(D2D_RECT_F {
        left: radius.mul_add(left, x),
        top: radius.mul_add(top, y),
        right: radius.mul_add(right, x),
        bottom: radius.mul_add(bottom, y),
    })
}

/// 一個原語最多畫到的範圍（DIP，不含反鋸齒）。寧可大一點；各種原語的實際筆畫由測試逐一核對。
pub(super) fn extent(p: &DrawPrimitive) -> D2D_RECT_F {
    let own = D2D_RECT_F {
        left: p.x,
        top: p.y,
        right: p.x + p.width.max(1.0),
        bottom: p.y + p.height.max(1.0),
    };
    let (cx, cy) = (p.x + p.width * 0.5, p.y + p.height * 0.5);
    let around = |x: f32, y: f32| D2D_RECT_F {
        left: cx - x,
        top: cy - y,
        right: cx + x,
        bottom: cy + y,
    };
    let from_corner = |w: f32, h: f32| D2D_RECT_F {
        left: p.x,
        top: p.y,
        right: p.x + w,
        bottom: p.y + h,
    };
    let more = match &p.kind {
        PrimitiveKind::Text { content, size, .. } if content.starts_with('[') => {
            // 今天的圓底、日期下方的小圓點與行內圖示都可能超出文字框
            let dot = around(3.0, size * 0.72 + 5.0);
            motion::union(
                motion::union(around(17.5, 17.5), dot),
                from_corner(22.0, 22.0),
            )
        }
        PrimitiveKind::RingGauge {
            label,
            value_font_size,
            stroke_width,
            ..
        }
        | PrimitiveKind::ArcGauge {
            label,
            value_font_size,
            stroke_width,
            ..
        } => gauge_extent(p, label, *value_font_size, *stroke_width),
        PrimitiveKind::ProgressBar { .. } => from_corner(34.0, 28.0),
        PrimitiveKind::RangeBar { .. } => around(p.width * 0.5 + 2.0, 4.0),
        PrimitiveKind::Button { icon, .. } => {
            let tile = icon
                .as_deref()
                .and_then(deskkit_common::tile_icon::TileIcon::parse);
            tile.map_or_else(
                || motion::union(around(15.0, 14.0), from_corner(36.0, 1.0)),
                |tile| {
                    let side = f32::from(tile.side_dip);
                    let bottom = deskkit_common::tile_icon::TILE_TOP_INSET_DIP
                        + side
                        + deskkit_common::tile_icon::TILE_LABEL_GAP_DIP
                        + deskkit_common::tile_icon::TILE_LABEL_LINE_DIP;
                    motion::union(around(side * 0.5, 1.0), from_corner(4.0, bottom))
                },
            )
        }
        PrimitiveKind::Slider { .. } => around((p.width * 0.5).max(13.0), 15.0),
        PrimitiveKind::Text { .. }
        | PrimitiveKind::AnalogClock { .. }
        | PrimitiveKind::Divider { .. }
        | PrimitiveKind::Sparkline { .. }
        | PrimitiveKind::Image { .. } => own,
    };
    motion::union(own, more)
}

/// 圓環、中央數值與下方標籤；算法與 `draw_radial_gauge` 相同。
fn gauge_extent(
    p: &DrawPrimitive,
    label: &str,
    value_font: Option<f32>,
    stroke: Option<f32>,
) -> D2D_RECT_F {
    let band = if label.is_empty() {
        0.0
    } else {
        GAUGE_LABEL_BAND
    };
    let avail = p.width.min(p.height - band);
    let stroke = stroke.map_or(12.0, |w| w.clamp(3.0, 18.0));
    let ring = (avail * 0.5).max(14.0) + stroke * 0.5 + 1.0;
    // 「數值 單位」分兩行時最高
    let font = value_font.map_or(42.0, |s| s.clamp(8.0, 56.0));
    let half = ring.max(font * 0.72 + 9.0);
    let (cx, cy) = (p.x + p.width * 0.5, p.y + (p.height - band) * 0.5);
    D2D_RECT_F {
        left: cx - half,
        top: cy - half,
        right: cx + half,
        bottom: cy + half + if label.is_empty() { 0.0 } else { 20.0 },
    }
}

/// 卡片座標的範圍換算成表面上的像素（往外取整）與對應的 DIP；不在表面上時為 `None`。
pub(super) fn to_pixels(
    area: D2D_RECT_F,
    packet: &RenderPacket,
    surface: (u32, u32),
) -> Option<(RECT, D2D_RECT_F)> {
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

/// 在表面上開始繪製這個範圍（`None` 為整張）、呼叫傳入的函式、再結束繪製。
/// 傳入的裝置內容的變換把表面左上角對到整數像素。
pub(super) type Present<'a> = dyn FnMut(
        Option<RECT>,
        &mut dyn FnMut(&ID2D1DeviceContext) -> Result<(), RenderError>,
    ) -> Result<(), RenderError>
    + 'a;

/// 一張卡片跨越每一格的狀態；換了表面就要整個丟掉。
#[derive(Default)]
pub(super) struct CardFrames {
    /// 這張卡片上一次選的字色，避免拖移時在門檻附近來回切換
    inks: InkMemory,
    /// 數值或走勢圖動畫中才有：卡片不動的部分
    still: Option<Box<Still>>,
    /// 相簿換片中才有：毛玻璃與沒有在換的格子
    under: Option<album::Under>,
    /// 拖移毛玻璃卡片時才有：畫在透明底上的內容，每一格貼到新的桌布上
    carried: Option<ID2D1Bitmap1>,
    painted: Option<Painted>,
    /// 交叉淡化中舊畫面還剩多少，與那張舊畫面
    fade: f32,
    old: Option<ID2D1Bitmap1>,
    /// 拖移或滑移中
    roaming: bool,
    /// 顏色還沒跟上目前的位置
    behind: bool,
    last: Drawn,
}

impl CardFrames {
    /// 不沿用畫面上的內容：下一格整張重畫。字色的記憶保留。
    pub(super) fn forget(&mut self) {
        self.behind = false;
        self.still = None;
        self.under = None;
        self.carried = None;
        self.painted = None;
        self.old = None;
    }

    pub(super) fn drop_old(&mut self) {
        self.old = None;
    }

    pub(super) const fn fade_from(&mut self, left: f32) {
        self.fade = left;
    }

    /// 交叉淡化的一格：每個像素都是新舊兩張依比例相加，沒有改變的部分因此維持原樣。
    /// 沒有舊的畫面可用時為 `None`（照平常的方式畫）。
    #[allow(clippy::too_many_arguments)]
    fn dissolve(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &mut PaintResourceCache,
        packet: &RenderPacket,
        primitives: &[DrawPrimitive],
        wallpaper: Option<&WallpaperBlurCache>,
        surface: (u32, u32),
        present: &mut Present<'_>,
    ) -> Result<Option<Drawn>, RenderError> {
        if self.old.is_none() {
            let Some(shown) = self.painted.take() else {
                return Ok(None);
            };
            let bitmap = motion::target(gpu, packet)?;
            motion::draw_on(gpu, packet, &bitmap, &mut |ctx| {
                // SAFETY: `draw_on` 在有效的繪製區間內呼叫，裝置相同。
                unsafe {
                    draw_part(
                        ctx,
                        gpu,
                        resources,
                        packet,
                        &shown.primitives,
                        wallpaper,
                        &shown.look,
                        Part::All,
                    )
                }
            })?;
            self.forget();
            self.old = Some(bitmap);
        }
        let Some(old) = &self.old else {
            return Ok(None);
        };
        let left = self.fade.clamp(0.0, 1.0);
        let scale = packet.dpi_scale.max(0.5);
        #[allow(clippy::cast_precision_loss)]
        let all = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: surface.0 as f32 / scale,
            bottom: surface.1 as f32 / scale,
        };
        let look = frame_look(resources, packet, primitives, wallpaper);
        present(None, &mut |ctx| {
            let mut layer = D2D1_LAYER_PARAMETERS1 {
                contentBounds: all,
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_ALIASED,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0 - left,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            // SAFETY: `present` 在有效的繪製區間內呼叫，裝置相同；裁切、圖層與混合模式成對還原，
            // `draw_part` 會還原變換。
            unsafe {
                ctx.PushAxisAlignedClip(&raw const all, D2D1_ANTIALIAS_MODE_ALIASED);
                ctx.Clear(Some(&D2D1_COLOR_F::default()));
                ctx.PushLayer(&raw const layer, None);
                std::mem::ManuallyDrop::drop(&mut layer.geometricMask);
                std::mem::ManuallyDrop::drop(&mut layer.opacityBrush);
                let drawn = draw_part(
                    ctx,
                    gpu,
                    resources,
                    packet,
                    primitives,
                    wallpaper,
                    &look,
                    Part::All,
                );
                ctx.PopLayer();
                ctx.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_ADD);
                ctx.DrawBitmap(
                    old,
                    None,
                    left,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    None,
                    None,
                );
                ctx.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
                ctx.PopAxisAlignedClip();
                drawn
            }
        })?;
        Ok(Some(Drawn::Whole))
    }

    #[cfg(test)]
    pub(super) const fn keeps_old_look(&self) -> bool {
        self.old.is_some()
    }

    pub(super) const fn roam(&mut self, roaming: bool) {
        self.roaming = roaming;
    }

    pub(super) const fn last(&self) -> Drawn {
        self.last
    }

    pub(super) const fn is_behind(&self) -> bool {
        self.behind
    }

    /// 排版並畫出這一格需要的部分；參數與 [`super::WidgetSurface::draw_frame`] 相同。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &mut PaintResourceCache,
        packet: &RenderPacket,
        wallpaper: Option<&WallpaperBlurCache>,
        moving: &[usize],
        surface: (u32, u32),
        present: &mut Present<'_>,
    ) -> Result<Vec<DrawPrimitive>, RenderError> {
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
        // 字色的記憶屬於這張卡片：換入、畫完換回
        std::mem::swap(&mut resources.held, &mut self.inks);
        let mut drawn = self.step(
            gpu,
            resources,
            packet,
            &primitives,
            wallpaper,
            moving,
            surface,
            present,
        );
        if matches!(&drawn, Err(err) if !matches!(err, RenderError::DeviceLost(_))) {
            // 可能只畫了一半：送出之前立即整張重畫一次，不讓半張的內容出現
            self.forget();
            drawn = self.step(
                gpu,
                resources,
                packet,
                &primitives,
                wallpaper,
                &[],
                surface,
                present,
            );
        }
        std::mem::swap(&mut resources.held, &mut self.inks);
        resources.inks_seen.end_frame();
        match drawn {
            Ok(drawn) => self.last = drawn,
            Err(err) => {
                // 不知道畫到哪裡
                self.forget();
                return Err(err);
            }
        }
        Ok(primitives)
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn step(
        &mut self,
        gpu: &SharedGpuDevice,
        resources: &mut PaintResourceCache,
        packet: &RenderPacket,
        primitives: &[DrawPrimitive],
        wallpaper: Option<&WallpaperBlurCache>,
        moving: &[usize],
        surface: (u32, u32),
        present: &mut Present<'_>,
    ) -> Result<Drawn, RenderError> {
        if self.fade > 0.0 {
            let shown = self.dissolve(
                gpu, resources, packet, primitives, wallpaper, surface, present,
            )?;
            if let Some(drawn) = shown {
                return Ok(drawn);
            }
        } else if self.old.is_some() {
            // 淡化結束：放掉舊的畫面，整張準確地畫一次
            self.forget();
        }
        let frame = Frame::new(resources, packet, wallpaper);
        let creeping = |p: &Painted| p.frame != frame && p.hardly_moved(&frame, primitives);
        if self.painted.as_ref().is_some_and(creeping) {
            return Ok(Drawn::Nothing);
        }
        // 動畫的最後一格（`moving` 為空）一定畫到準確的位置
        if !moving.is_empty() {
            if let Some(painted) = &self.painted {
                if painted.looks_the_same(&frame, primitives) {
                    return Ok(Drawn::Nothing);
                }
            }
        }

        // 從這裡起畫面會改變；中途失敗時不留下不正確的記錄
        let before = self.painted.take();
        let (still, region) = motion::plan(
            self.still.take(),
            gpu,
            resources,
            packet,
            primitives,
            wallpaper,
            &frame,
            moving,
            before.as_ref(),
            surface,
        )?;
        if let Some(mut still) = still {
            let rect = region.map(|(rect, _)| rect);
            let area = region.map(|(_, area)| area);
            present(rect, &mut |ctx| {
                // SAFETY: `present` 在有效的繪製區間內呼叫，裝置內容與 `gpu` 屬於同一個裝置。
                unsafe { still.paint(ctx, gpu, resources, packet, primitives, wallpaper, area) }
            })?;
            let ruler = Ruler {
                gpu,
                resources: &*resources,
                packet,
            };
            let mut rough = still.rough(&ruler, primitives);
            if let (Some(before), true) = (before.and_then(|b| b.rough), region.is_some()) {
                rough = Some(rough.map_or(before, |now| motion::union(now, before)));
            }
            self.painted = Some(Painted {
                frame,
                primitives: primitives.to_vec(),
                look: still.look(),
                rough,
                pasted: false,
                at: Instant::now(),
            });
            self.behind = false;
            // 動畫結束：不保留位圖
            self.still = (!moving.is_empty()).then_some(still);
            return Ok(region.map_or(Drawn::Whole, |(rect, _)| Drawn::Part(rect)));
        }

        let look = Rc::new(frame_look(resources, packet, primitives, wallpaper));
        let sharp = shows_picture(resources, packet, wallpaper);
        let kept = self.under.take();
        if let Some(before) = before.as_ref().filter(|b| !sharp && b.rough.is_none()) {
            let to = (gpu, &mut *resources, packet);
            let plan = album::plan(
                kept, before, to, &frame, primitives, wallpaper, &look, surface,
            )?;
            if let Some((under, region)) = plan {
                present(Some(region.rect), &mut |ctx| {
                    // SAFETY: `present` 在有效的繪製區間內呼叫，裝置內容與 `gpu` 屬於同一個裝置。
                    unsafe {
                        under.paint(
                            ctx, gpu, resources, packet, primitives, wallpaper, &look, &region,
                        )
                    }
                })?;
                let changing = packet
                    .photos
                    .as_ref()
                    .is_some_and(|set| set.cells.iter().any(|cell| cell.motion.is_some()));
                // 換完了：不保留位圖
                self.under = changing.then_some(under);
                self.painted = Some(Painted {
                    frame,
                    primitives: primitives.to_vec(),
                    look,
                    rough: None,
                    pasted: false,
                    at: Instant::now(),
                });
                self.behind = false;
                return Ok(Drawn::Part(region.rect));
            }
        }
        let carried = self.carried.take();
        if let Some(before) = before
            .as_ref()
            .filter(|b| self.roaming && !sharp && b.carries(&frame, primitives, &look))
        {
            let here =
                frame.origin == before.frame.origin && frame.wallpaper == before.frame.wallpaper;
            // 拿著不動一下子就換成準確的畫面
            if here && before.pasted && before.at.elapsed() < TINT_HOLD {
                self.carried = carried;
                self.painted = Some(Painted {
                    frame: before.frame.clone(),
                    primitives: before.primitives.clone(),
                    look: Rc::clone(&before.look),
                    ..*before
                });
                self.behind = true;
                return Ok(Drawn::Nothing);
            }
            let area = frame.card_area();
            let region = to_pixels(area, packet, surface).filter(|_| !here);
            if let Some((rect, within)) = region {
                let content = match carried {
                    Some(ready) => ready,
                    None => content_of(gpu, resources, packet, primitives, wallpaper, &look)?,
                };
                present(Some(rect), &mut |ctx| {
                    // SAFETY: `present` 在有效的繪製區間內呼叫；裁切成對，`draw_part` 會還原變換。
                    unsafe {
                        ctx.PushAxisAlignedClip(&raw const within, D2D1_ANTIALIAS_MODE_ALIASED);
                        let glass = draw_part(
                            ctx,
                            gpu,
                            resources,
                            packet,
                            primitives,
                            wallpaper,
                            &look,
                            Part::Glass,
                        );
                        let part = std::ptr::from_ref(&within);
                        ctx.DrawBitmap(
                            &content,
                            Some(part),
                            1.0,
                            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                            Some(part),
                            None,
                        );
                        ctx.PopAxisAlignedClip();
                        glass
                    }
                })?;
                self.carried = Some(content);
                self.painted = Some(Painted {
                    frame,
                    primitives: primitives.to_vec(),
                    look,
                    rough: Some(area),
                    pasted: true,
                    at: Instant::now(),
                });
                self.behind = true;
                return Ok(Drawn::Part(rect));
            }
        }
        let change = before
            .as_ref()
            .filter(|_| !sharp)
            .map_or(Change::Whole, |b| {
                let ruler = Ruler {
                    gpu,
                    resources: &*resources,
                    packet,
                };
                b.change(&frame, primitives, &look, &ruler)
            });
        let mut parts = Vec::new();
        match change {
            Change::Nothing => {
                // 完全透明的卡片移動後長得一樣：只更新位置
                self.painted = before.map(|b| Painted { frame, look, ..b });
                self.behind = false;
                return Ok(Drawn::Nothing);
            }
            Change::Areas(areas) => parts = regions(&areas, packet, surface),
            Change::Whole => {
                if let Some(before) = before.filter(|b| {
                    self.roaming
                        && !sharp
                        && b.at.elapsed() < TINT_HOLD
                        && b.only_tint(&frame, primitives, &look)
                }) {
                    self.painted = Some(before);
                    self.behind = true;
                    return Ok(Drawn::Nothing);
                }
            }
        }

        let whole = [None];
        let split: Vec<_> = parts.iter().copied().map(Some).collect();
        for region in if split.is_empty() { &whole[..] } else { &split } {
            paint_region(
                gpu, resources, packet, primitives, wallpaper, &look, *region, present,
            )?;
        }
        self.painted = Some(Painted {
            frame,
            primitives: primitives.to_vec(),
            look,
            rough: None,
            pasted: false,
            at: Instant::now(),
        });
        self.behind = false;
        let all = parts.iter().map(|(rect, _)| *rect).reduce(around);
        Ok(all.map_or(Drawn::Whole, Drawn::Part))
    }
}

/// 兩塊像素合起來的範圍。
fn around(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

/// 把改變的範圍整理成分開重畫的幾塊；整張重畫比較省時為空的。
fn regions(
    areas: &[D2D_RECT_F],
    packet: &RenderPacket,
    surface: (u32, u32),
) -> Vec<(RECT, D2D_RECT_F)> {
    let size = |r: &D2D_RECT_F| (r.right - r.left) * (r.bottom - r.top);
    // 合併後多畫的面積；重疊的部分本來要畫兩次
    let extra = |a: &D2D_RECT_F, b: &D2D_RECT_F| size(&motion::union(*a, *b)) - size(a) - size(b);
    let mut kept: Vec<D2D_RECT_F> = Vec::new();
    for area in areas {
        let mut area = *area;
        while let Some(at) = kept.iter().position(|k| extra(k, &area) <= SPLIT_COST) {
            area = motion::union(kept.swap_remove(at), area);
        }
        kept.push(area);
    }
    while kept.len() > MAX_REGIONS {
        let pairs = (0..kept.len()).flat_map(|b| (0..b).map(move |a| (a, b)));
        let near = pairs.min_by(|&(a, b), &(c, d)| {
            extra(&kept[a], &kept[b]).total_cmp(&extra(&kept[c], &kept[d]))
        });
        let Some((a, b)) = near else { break };
        let last = kept.swap_remove(b);
        kept[a] = motion::union(kept[a], last);
    }
    let parts: Vec<_> = kept
        .into_iter()
        .filter_map(|area| to_pixels(area, packet, surface))
        .collect();
    if parts
        .iter()
        .map(|(rect, _)| share(rect, packet))
        .sum::<f32>()
        > MOST_OF_CARD
    {
        return Vec::new();
    }
    parts
}

/// 重畫一塊（`None` 為整張）；其他參數與 [`CardFrames::draw`] 相同。
#[allow(clippy::too_many_arguments)]
fn paint_region(
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    packet: &RenderPacket,
    primitives: &[DrawPrimitive],
    wallpaper: Option<&WallpaperBlurCache>,
    look: &FrameLook,
    region: Option<(RECT, D2D_RECT_F)>,
    present: &mut Present<'_>,
) -> Result<(), RenderError> {
    // 陰影會散開：附近的文字也要在場，範圍內的像素才與整張重畫相同
    let outset = packet.outset_dip.max(0.0);
    let inside = region.map(|(_, area)| D2D_RECT_F {
        left: area.left - outset,
        top: area.top - outset,
        right: area.right - outset,
        bottom: area.bottom - outset,
    });
    let flags: Option<Vec<bool>> = inside.map(|area| {
        let ruler = Ruler {
            gpu,
            resources: &*resources,
            packet,
        };
        let touches =
            |(at, p)| meets(&look.most(p, at), &area) && meets(&look.extent(&ruler, p, at), &area);
        primitives.iter().enumerate().map(touches).collect()
    });
    present(region.map(|(rect, _)| rect), &mut |ctx| {
        let part = match (flags.as_deref(), inside) {
            (Some(flags), Some(area)) => Part::Only(flags, area),
            _ => Part::All,
        };
        // SAFETY: `present` 在有效的繪製區間內呼叫；裁切成對還原，`draw_part` 會還原變換。
        unsafe {
            if let Some((_, area)) = &region {
                ctx.PushAxisAlignedClip(area, D2D1_ANTIALIAS_MODE_ALIASED);
            }
            let drawn = draw_part(
                ctx, gpu, resources, packet, primitives, wallpaper, look, part,
            );
            if region.is_some() {
                ctx.PopAxisAlignedClip();
            }
            drawn
        }
    })
}

/// 卡片底下要畫沒有模糊的桌布。
pub(super) fn shows_picture(
    resources: &PaintResourceCache,
    packet: &RenderPacket,
    wallpaper: Option<&WallpaperBlurCache>,
) -> bool {
    wallpaper.is_some_and(|w| {
        let (x, y) = packet.screen_origin_px;
        resources.under_glass.get(w.at(x, y)).is_some()
    })
}

/// 卡片的內容，畫在透明的位圖上。
fn content_of(
    gpu: &SharedGpuDevice,
    resources: &mut PaintResourceCache,
    packet: &RenderPacket,
    primitives: &[DrawPrimitive],
    wallpaper: Option<&WallpaperBlurCache>,
    look: &FrameLook,
) -> Result<ID2D1Bitmap1, RenderError> {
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
                Part::Content,
            )
        }
    })?;
    Ok(bitmap)
}

pub(super) fn most_of_card(rect: &RECT, packet: &RenderPacket) -> bool {
    share(rect, packet) > MOST_OF_CARD
}

/// 這塊像素佔卡片面積的比例。
#[allow(clippy::cast_precision_loss)]
fn share(rect: &RECT, packet: &RenderPacket) -> f32 {
    let scale = packet.dpi_scale.max(0.5);
    let card = packet.width_dip * packet.height_dip * scale * scale;
    let area = (rect.right - rect.left) as f32 * (rect.bottom - rect.top) as f32;
    area / card.max(1.0)
}

#[cfg(test)]
mod tests {
    use deskkit_common::{SemanticColor, ThemeMode, UiNode, WidgetToneConfig};

    use super::super::{BenchSurface, OffscreenFrame};
    use super::*;

    const SIZE: (f32, f32) = (340.0, 160.0);

    fn packet(scale: f32, glass_pct: u8, tree: &UiNode) -> RenderPacket<'static> {
        let mut packet =
            RenderPacket::from_tree(SIZE.0, SIZE.1, scale, ThemeMode::Dark, (0, 0), tree);
        packet.outset_dip = 24.0;
        packet.tone = WidgetToneConfig {
            glass_pct,
            ..WidgetToneConfig::default()
        };
        packet
    }

    /// 畫到一半失敗：同一幀就整張重畫一次；兩次都失敗才交給宿主，而且下一次仍是整張。
    #[test]
    fn a_frame_that_fails_midway_is_redrawn_whole_before_it_is_shown() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let mut resources = PaintResourceCache::new(&gpu);
        let mut frames = CardFrames::default();
        let mut draw = |value: &str, failures: usize, lost: bool| {
            let tree = card(value, "可用 4 GB", 0.5);
            let mut rects = Vec::new();
            let result = frames.draw(
                &gpu,
                &mut resources,
                &packet(1.0, 100, &tree),
                None,
                &[],
                (388, 208),
                &mut |rect, _| {
                    rects.push(rect);
                    if rects.len() > failures {
                        return Ok(());
                    }
                    Err(if lost {
                        RenderError::DeviceLost("removed".into())
                    } else {
                        RenderError::DeviceInit("brush".into())
                    })
                },
            );
            let whole: Vec<bool> = rects.iter().map(Option::is_none).collect();
            (result.is_ok(), whole)
        };
        assert_eq!(draw("8 GB", 0, false), (true, vec![true]));
        assert_eq!(
            draw("9 GB", 0, false),
            (true, vec![false]),
            "只畫改變的部分"
        );
        assert_eq!(draw("7 GB", 1, false), (true, vec![false, true]));
        assert_eq!(draw("6 GB", 9, false), (false, vec![false, true]));
        assert_eq!(draw("6 GB", 0, false), (true, vec![true]));
        // 裝置遺失：再畫也沒有用
        assert_eq!(draw("5 GB", 9, true), (false, vec![false]));
    }

    fn differs(a: &OffscreenFrame, b: &OffscreenFrame) -> u8 {
        let pairs = a.bgra_pixels.iter().zip(&b.bgra_pixels);
        pairs.map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0)
    }

    fn card(value: &str, note: &str, ratio: f32) -> UiNode {
        UiNode::VStack {
            gap: 4.0,
            padding: 14.0,
            children: vec![
                UiNode::text("記憶體", 12.0, false),
                UiNode::text(value, 28.0, true),
                UiNode::ProgressBar {
                    label: "已使用".to_string(),
                    ratio,
                    value_text: "12 GB".to_string(),
                    color: SemanticColor::Accent,
                },
                UiNode::text(note, 11.0, false),
            ],
        }
    }

    #[test]
    fn a_changed_value_repaints_only_its_area_and_matches_a_whole_repaint() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        for (scale, glass) in [(1.0, 80), (1.25, 0), (1.5, 80), (1.5, 0)] {
            let mut resources = PaintResourceCache::new(&gpu);
            let (mut partial, mut whole) = (BenchSurface::scribbling(), BenchSurface::default());
            let mut parts = 0;
            for (value, note, ratio) in [
                ("7%", "共 32 GB", 0.2),
                ("100 %", "共 32 GB", 0.2),
                ("7%", "共 32 GB", 0.2),
                ("7%", "", 0.2),
                ("7%", "共 32 GB", 0.9),
                ("7%", "共 32 GB", 0.9),
            ] {
                let packet = packet(scale, glass, &card(value, note, ratio));
                let drawn = partial
                    .draw_frame(&gpu, &mut resources, &packet, None, &[])
                    .expect("partial");
                parts += usize::from(matches!(drawn, Drawn::Part(_)));
                whole.forget();
                whole
                    .draw_frame(&gpu, &mut resources, &packet, None, &[])
                    .expect("whole");
                let (a, b) = (partial.pixels().expect("a"), whole.pixels().expect("b"));
                // 透明的卡片上模糊的陰影只算一部分時，8 位元進位最多差一階
                let worst = differs(&a, &b);
                assert!(
                    worst <= u8::from(glass == 0),
                    "縮放 {scale} 玻璃 {glass}：{value} {note} 差 {worst}"
                );
            }
            assert!(
                parts >= 3 || glass == 0,
                "縮放 {scale} 玻璃 {glass}：只有 {parts} 次局部重畫"
            );
            // 最後一次內容完全相同：不必畫
            let same = packet(scale, glass, &card("7%", "共 32 GB", 0.9));
            let drawn = partial.draw_frame(&gpu, &mut resources, &same, None, &[]);
            assert_eq!(drawn.expect("same"), Drawn::Nothing);
        }
    }

    /// 框很寬的短字、以及只有比例改變的長條：只重畫筆畫與長條末端附近。
    #[test]
    fn a_short_text_and_a_bar_repaint_only_what_changed() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        for glass in [80, 0] {
            let mut resources = PaintResourceCache::new(&gpu);
            let mut card_surface = BenchSurface::scribbling();
            let mut draw = |value: &str, ratio| {
                let packet = packet(1.0, glass, &card(value, "", ratio));
                let drawn = card_surface.draw_frame(&gpu, &mut resources, &packet, None, &[]);
                match drawn.expect("draw") {
                    Drawn::Part(rect) => Some((rect.right - rect.left, rect.bottom - rect.top)),
                    _ => None,
                }
            };
            let _ = draw("7%", 0.50);
            let (width, height) = draw("7%", 0.55).expect("bar");
            // 長條沒有文字陰影
            assert!(width < 60 && height < 24, "玻璃 {glass}：{width}x{height}");
            let (width, _) = draw("8%", 0.55).expect("text");
            // 透明的卡片上散開的陰影每邊約 45 DIP
            assert!(
                width < if glass == 0 { 190 } else { 90 },
                "玻璃 {glass}：{width}"
            );
        }
    }

    /// 拖移毛玻璃卡片：內容貼到新的桌布上，途中最多差兩階；停下來與整張重畫完全相同。
    #[test]
    fn a_dragged_card_reuses_its_content_and_settles_exactly() {
        let file = std::path::Path::new(r"C:\Windows\Web\Wallpaper\Windows\img0.jpg");
        if !file.is_file() {
            return;
        }
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let wallpaper =
            WallpaperBlurCache::build_from_file(&gpu, file.to_path_buf(), 1920, 1080, 28.0)
                .expect("wallpaper");
        let wallpaper = Some(&wallpaper);
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let mut resources = PaintResourceCache::new(&gpu);
            let (mut moved, mut whole) = (BenchSurface::scribbling(), BenchSurface::default());
            let tree = card("7%", "共 32 GB", 0.4);
            for held in [false, true] {
                let mut drawn = Vec::new();
                for step in 0..5_i32 {
                    let mut packet = packet(scale, 80, &tree);
                    let still = if step == 4 { 3 } else { step };
                    packet.screen_origin_px = (200 + still * 7, 100 + still * 5);
                    if held {
                        (packet.scale, packet.lift) = (1.04, 1.0);
                    }
                    moved.set_roaming(step < 4);
                    let shown = moved
                        .draw_frame(&gpu, &mut resources, &packet, wallpaper, &[])
                        .expect("moved");
                    drawn.push(shown);
                    whole.forget();
                    whole
                        .draw_frame(&gpu, &mut resources, &packet, wallpaper, &[])
                        .expect("whole");
                    let (a, b) = (moved.pixels().expect("a"), whole.pixels().expect("b"));
                    let near = if step < 4 { 2 } else { 0 };
                    let worst = differs(&a, &b);
                    assert!(worst <= near, "縮放 {scale} 第 {step} 格差 {worst}");
                }
                assert!(
                    drawn[1..4].iter().all(|d| matches!(d, Drawn::Part(_))),
                    "縮放 {scale}：{drawn:?}"
                );
                assert_ne!(drawn[4], Drawn::Nothing, "停下來要準確重畫");
            }
        }
    }

    /// 淡化、懸停接近終點時略過的那些格，與畫面上的差別不超過一階；停下來一定準確。
    #[test]
    fn frames_that_no_display_can_tell_apart_are_not_painted() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        for hover in [false, true] {
            let mut resources = PaintResourceCache::new(&gpu);
            let (mut shown, mut whole) = (BenchSurface::scribbling(), BenchSurface::default());
            let tree = UiNode::Button {
                action_id: "go".to_string(),
                label: "開始".to_string(),
                icon: None,
            };
            let (mut skipped, mut left) = (0, 1.0_f32);
            for step in 0..90 {
                left *= 0.9;
                let at = if left < 0.0012 { 1.0 } else { 1.0 - left };
                let mut packet = packet(1.5, 80, &tree);
                if hover {
                    packet.button_states.push(ButtonVisualState {
                        action_id: "go".to_string(),
                        hover: at,
                        press: 0.0,
                        spin: None,
                        check: 0.0,
                        toggle: None,
                    });
                } else {
                    packet.opacity = at;
                }
                let drawn = shown
                    .draw_frame(&gpu, &mut resources, &packet, None, &[])
                    .expect("draw");
                skipped += usize::from(drawn == Drawn::Nothing && at < 1.0);
                whole.forget();
                whole
                    .draw_frame(&gpu, &mut resources, &packet, None, &[])
                    .expect("whole");
                let (a, b) = (shown.pixels().expect("a"), whole.pixels().expect("b"));
                let near = u8::from(at < 1.0);
                let worst = differs(&a, &b);
                assert!(worst <= near, "懸停 {hover} 第 {step} 格差 {worst}");
            }
            assert!(skipped >= 5, "懸停 {hover}：只略過 {skipped} 格");
        }
    }

    #[test]
    fn a_bar_that_moves_less_than_half_a_pixel_is_not_painted_until_it_settles() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut resources = PaintResourceCache::new(&gpu);
        let mut card_surface = BenchSurface::scribbling();
        let mut draw = |ratio, moving: &[usize]| {
            let packet = packet(1.0, 80, &card("7%", "共 32 GB", ratio));
            card_surface
                .draw_frame(&gpu, &mut resources, &packet, None, moving)
                .expect("draw")
        };
        assert_eq!(draw(0.5, &[]), Drawn::Whole);
        assert_eq!(draw(0.5005, &[3]), Drawn::Nothing);
        // 累積的移動照樣算：與畫面上的比較，不是與上一格比較
        assert_ne!(draw(0.505, &[3]), Drawn::Nothing);
        assert_ne!(draw(0.5055, &[]), Drawn::Nothing, "停下來一定準確");
    }

    /// 交叉淡化：沒有改變的地方始終不變，改變的地方介於兩者之間；結束後與整張重畫相同，位圖也放掉。
    #[test]
    fn a_dissolve_only_changes_what_differs_and_leaves_nothing_behind() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        for (scale, glass) in [(1.0, 80), (1.5, 0)] {
            let mut resources = PaintResourceCache::new(&gpu);
            let (mut shown, mut whole) = (BenchSurface::scribbling(), BenchSurface::default());
            let packets = [("7%", 0.2), ("62%", 0.8)]
                .map(|(value, ratio)| packet(scale, glass, &card(value, "共 32 GB", ratio)));
            let mut still = |at: usize| {
                whole.forget();
                whole
                    .draw_frame(&gpu, &mut resources, &packets[at], None, &[])
                    .expect("whole");
                whole.pixels().expect("pixels")
            };
            let [old, new] = [still(0), still(1)];
            assert!(differs(&old, &new) > 60);

            shown
                .draw_frame(&gpu, &mut resources, &packets[0], None, &[])
                .expect("old");
            for left in [0.8, 0.5, 0.1] {
                shown.set_content_fade(left);
                let drawn = shown
                    .draw_frame(&gpu, &mut resources, &packets[1], None, &[])
                    .expect("fade");
                assert_eq!(drawn, Drawn::Whole);
                assert!(shown.keeps_old_look());
                let mixed = shown.pixels().expect("pixels").bgra_pixels;
                let pairs = old.bgra_pixels.iter().zip(&new.bgra_pixels);
                for ((a, b), got) in pairs.zip(&mixed) {
                    let want = f32::from(*a) * left + f32::from(*b) * (1.0 - left);
                    assert!(
                        (want - f32::from(*got)).abs() <= 3.0,
                        "{a} {b} {left} {got}"
                    );
                }
            }
            shown.set_content_fade(0.0);
            shown
                .draw_frame(&gpu, &mut resources, &packets[1], None, &[])
                .expect("end");
            assert!(!shown.keeps_old_look());
            assert_eq!(differs(&shown.pixels().expect("pixels"), &new), 0);
            let again = shown
                .draw_frame(&gpu, &mut resources, &packets[1], None, &[])
                .expect("rest");
            assert_eq!(again, Drawn::Nothing, "結束後不再重畫");
        }
    }

    /// 區間條移動中只重畫自己的範圍，與整張重畫相同；看不出移動的那一格不畫。
    #[test]
    fn a_moving_range_bar_repaints_only_itself() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        for glass in [80, 0] {
            let mut resources = PaintResourceCache::new(&gpu);
            let (mut shown, mut whole) = (BenchSurface::scribbling(), BenchSurface::default());
            let mut last = Drawn::Nothing;
            for (start, end, marker, moving) in [
                (0.2, 0.5, 0.3, &[][..]),
                (0.25, 0.6, 0.4, &[2]),
                (0.2501, 0.6001, 0.4, &[2]),
                (0.4, 0.9, 0.8, &[]),
            ] {
                let tree = UiNode::VStack {
                    gap: 6.0,
                    padding: 14.0,
                    children: vec![
                        UiNode::text("週一", 13.0, false),
                        UiNode::RangeBar {
                            start,
                            end,
                            marker: Some(marker),
                            start_color: SemanticColor::Accent,
                            end_color: SemanticColor::Warning,
                        },
                        UiNode::text("晴時多雲", 13.0, false),
                    ],
                };
                let packet = packet(1.0, glass, &tree);
                last = shown
                    .draw_frame(&gpu, &mut resources, &packet, None, moving)
                    .expect("draw");
                if last == Drawn::Nothing {
                    assert!((start - 0.2501).abs() < 0.0001);
                    continue;
                }
                assert!(matches!(last, Drawn::Part(_)) || (start - 0.2).abs() < 0.0001);
                whole.forget();
                whole
                    .draw_frame(&gpu, &mut resources, &packet, None, &[])
                    .expect("whole");
                let (a, b) = (shown.pixels().expect("a"), whole.pixels().expect("b"));
                assert!(differs(&a, &b) <= 1, "{glass} {start}");
            }
            assert!(matches!(last, Drawn::Part(_)));
        }
    }

    /// 滑動中的開關只重畫自己的範圍，每一格與整張重畫相同；起訖兩格就是關與開。
    #[test]
    fn a_sliding_switch_repaints_only_itself() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut resources = PaintResourceCache::new(&gpu);
        let (mut shown, mut whole) = (BenchSurface::scribbling(), BenchSurface::default());
        let tree = |on: bool| UiNode::HStack {
            gap: 8.0,
            padding: 14.0,
            children: vec![
                UiNode::text("無線網路", 13.0, false),
                UiNode::Button {
                    action_id: "wifi".to_string(),
                    label: String::new(),
                    icon: Some(if on { "switch_on" } else { "switch_off" }.to_string()),
                },
            ],
        };
        let mut frames = Vec::new();
        for (on, toggle, press) in [
            (false, None, 0.0),
            (true, Some(0.1), 1.0),
            (true, Some(0.6), 0.4),
            (true, None, 0.0),
        ] {
            let mut packet = packet(1.5, 80, &tree(on));
            packet.button_states.push(ButtonVisualState {
                action_id: "wifi".to_string(),
                hover: 0.0,
                press,
                spin: None,
                check: 0.0,
                toggle,
            });
            let drawn = shown
                .draw_frame(&gpu, &mut resources, &packet, None, &[])
                .expect("draw");
            whole.forget();
            whole
                .draw_frame(&gpu, &mut resources, &packet, None, &[])
                .expect("whole");
            let pixels = shown.pixels().expect("a");
            assert!(differs(&pixels, &whole.pixels().expect("b")) <= 1);
            assert!(
                frames.is_empty() || matches!(drawn, Drawn::Part(_)),
                "{drawn:?}"
            );
            frames.push(pixels);
        }
        for pair in frames.windows(2) {
            assert!(differs(&pair[0], &pair[1]) > 10, "每一格都不同");
        }
    }

    /// 每一種原語（含最小與較大的範圍）實際畫到的像素都在量到的範圍之內，量到的範圍也不超出 [`extent`]。
    #[test]
    fn every_primitive_paints_inside_its_extent() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let mut resources = PaintResourceCache::new(&gpu);
        for kind in kinds() {
            for (width, height) in [(6.0, 6.0), (24.0, 12.0), (60.0, 60.0), (120.0, 40.0)] {
                for busy in [false, true] {
                    let p = DrawPrimitive {
                        x: 100.0,
                        y: 60.0,
                        width,
                        height,
                        kind: kind.clone(),
                    };
                    let mut packet = packet(1.0, 80, &UiNode::text("", 12.0, false));
                    if busy {
                        packet.button_states.push(ButtonVisualState {
                            action_id: "a".to_string(),
                            hover: 1.0,
                            press: 1.0,
                            spin: Some(0.1),
                            check: 1.0,
                            toggle: None,
                        });
                    }
                    let mut paint = |primitives: &[DrawPrimitive]| {
                        let look = frame_look(&mut resources, &packet, primitives, None);
                        // SAFETY: `capture_offscreen` 在有效的繪製區間內呼叫，裝置相同。
                        unsafe {
                            super::super::capture_offscreen(&gpu, 388, 208, 96.0, &mut |ctx| {
                                draw_part(
                                    ctx,
                                    &gpu,
                                    &mut resources,
                                    &packet,
                                    primitives,
                                    None,
                                    &look,
                                    Part::All,
                                )
                            })
                        }
                        .expect("frame")
                    };
                    let (empty, full) = (paint(&[]), paint(std::slice::from_ref(&p)));
                    let all = grow(extent(&p), PAD);
                    let look = frame_look(&mut resources, &packet, std::slice::from_ref(&p), None);
                    let ruler = Ruler {
                        gpu: &gpu,
                        resources: &resources,
                        packet: &packet,
                    };
                    let area = look.extent(&ruler, &p, 0);
                    assert!(
                        area.left >= all.left
                            && area.top >= all.top
                            && area.right <= all.right
                            && area.bottom <= all.bottom,
                        "{p:?} 量到的 {area:?} 超出 {all:?}"
                    );
                    let pixels = empty.bgra_pixels.chunks_exact(4);
                    for (at, (a, b)) in pixels.zip(full.bgra_pixels.chunks_exact(4)).enumerate() {
                        #[allow(clippy::cast_precision_loss)]
                        let (x, y) = ((at % 388) as f32 - 24.0, (at / 388) as f32 - 24.0);
                        assert!(
                            a == b
                                || (x >= area.left - 1.0
                                    && x <= area.right
                                    && y >= area.top - 1.0
                                    && y <= area.bottom),
                            "{p:?} 畫到 ({x}, {y})，範圍 {area:?}"
                        );
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_lines)] // 每種原語一筆
    fn kinds() -> Vec<PrimitiveKind> {
        let text = |content: &str, size| PrimitiveKind::Text {
            content: content.to_string(),
            size,
            weight: 700,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: true,
        };
        let ring = |label: &str, value: &str, font, stroke| PrimitiveKind::RingGauge {
            label: label.to_string(),
            ratio: 0.8,
            value_text: value.to_string(),
            color: SemanticColor::Accent,
            value_font_size: font,
            stroke_width: stroke,
        };
        let button = |label: &str, icon: Option<&str>| PrimitiveKind::Button {
            action_id: "a".to_string(),
            label: label.to_string(),
            icon: icon.map(str::to_string),
            size_hint: None,
        };
        let scene = |id: &str| PrimitiveKind::Image {
            asset_id: format!("icon:{id}"),
            corner_radius: 0.0,
        };
        let chart = |secondary, auto_scale| PrimitiveKind::Sparkline {
            primary: vec![0.0, 1.0, 0.2, 0.9, 1.0],
            secondary,
            auto_scale,
            color: SemanticColor::Accent,
            grid_lines: 3,
        };
        vec![
            text("88%", 12.0),
            text("Ágjy 記憶體", 28.0),
            text("[icon:bell] 三則通知", 12.0),
            text("[today]25", 12.0),
            text("[dot]25", 16.0),
            text("[bar]", 12.0),
            text("[col]", 12.0),
            text("[center]88", 12.0),
            ring("", "88%", None, None),
            ring("處理器", "88 GB", Some(20.0), Some(6.0)),
            PrimitiveKind::ArcGauge {
                label: "溫度".to_string(),
                ratio: 0.8,
                value_text: "88 °C".to_string(),
                color: SemanticColor::Danger,
                value_font_size: None,
                stroke_width: Some(18.0),
            },
            PrimitiveKind::AnalogClock {
                hour: 10,
                minute: 9,
                second: 37,
                show_seconds: true,
                minimal_face: false,
            },
            PrimitiveKind::ProgressBar {
                label: "已使用".to_string(),
                ratio: 0.7,
                value_text: "12 GB".to_string(),
                color: SemanticColor::Accent,
            },
            PrimitiveKind::ProgressBar {
                label: String::new(),
                ratio: 1.0,
                value_text: String::new(),
                color: SemanticColor::Accent,
            },
            PrimitiveKind::RangeBar {
                start: 0.0,
                end: 1.0,
                marker: Some(1.0),
                start_color: SemanticColor::Accent,
                end_color: SemanticColor::Danger,
            },
            PrimitiveKind::Divider { vertical: false },
            PrimitiveKind::Divider { vertical: true },
            chart(None, false),
            chart(Some(vec![1.0, 0.0, 1.0, 0.3, 0.0]), true),
            button("開始", None),
            button("開始", Some("play")),
            button("", Some("play")),
            button("", Some("sync:busy")),
            button("瀏覽器", Some("tile:32:0A84FF:sym:globe")),
            PrimitiveKind::Image {
                asset_id: "icon:bell:warning".to_string(),
                corner_radius: 8.0,
            },
            scene("dial_digits:19.56:pm@96"),
            scene("dial_square:10.09.37@96"),
            scene("dial_simple:10.09:night@96"),
            scene("moon:0.62@96"),
            scene("sun_arc:0.27,0.71,0.9@120x60"),
            scene("year_dots:31.12.358.365:months:labels@200x100"),
            scene("day_bar:0.5,0-0.2,0.8-1@120x14"),
            PrimitiveKind::Slider {
                action_id: "a".to_string(),
                ratio: 1.0,
                color: SemanticColor::Accent,
            },
        ]
    }
}
