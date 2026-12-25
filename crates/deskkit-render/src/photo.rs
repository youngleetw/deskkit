//! 相片卡片（相簿）的資料：解碼後的照片、每一格的換片進度，以及示意用的圖片。
//!
//! 小工具只用 `photo:` 開頭的圖片識別碼標出照片的位置（見 [`PhotoAsset`]），像素由宿主放進
//! [`crate::RenderPacket::photos`]；沙盒看不到像素，也看不到檔名與路徑。

#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

/// 照片裁切時的垂直中心（由上往下的比例）：人臉多半在中間偏上。
const FOCUS_Y: f32 = 0.45;
/// 亮度格的邊數。
const LUMA_GRID: usize = 24;
/// 解碼後照片長邊的上限（像素）。
pub const MAX_PHOTO_SIDE: u32 = 1_536;
/// 一張卡片最多幾格照片。
pub const MAX_PHOTO_CELLS: usize = 3;

/// `photo:` 圖片識別碼指定的位置。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PhotoArea {
    /// 填滿整張卡片
    Fill,
    /// 卡片座標的 `(左, 上, 寬, 高)`（DIP）
    Rect(f32, f32, f32, f32),
}

/// 照片的圖片識別碼：`photo:<格>:fill` 或 `photo:<格>:<左>,<上>,<寬>,<高>`，後面可加
/// `:shade`（日期後方依亮度壓暗）與 `:probe`（只告訴宿主格子大小，不畫任何東西）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhotoAsset {
    /// 第幾格（由 0 起算）
    pub slot: usize,
    /// 位置
    pub area: PhotoArea,
    /// 上緣是否依亮度壓暗
    pub shade: bool,
    /// 只占位置、不繪製
    pub probe: bool,
}

impl PhotoAsset {
    /// 解析圖片識別碼；不是照片或格式不對時回傳 `None`。
    #[must_use]
    pub fn parse(asset_id: &str) -> Option<Self> {
        let mut parts = asset_id.strip_prefix("photo:")?.split(':');
        let slot = parts
            .next()?
            .parse()
            .ok()
            .filter(|s| *s < MAX_PHOTO_CELLS)?;
        let area = match parts.next()? {
            "fill" => PhotoArea::Fill,
            rect => {
                let mut values = rect.split(',').map(|v| {
                    v.parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite() && (0.0..=4096.0).contains(v))
                });
                let mut next = || values.next().flatten();
                let rect = PhotoArea::Rect(next()?, next()?, next()?, next()?);
                if values.next().is_some() {
                    return None;
                }
                rect
            }
        };
        let mut asset = Self {
            slot,
            area,
            shade: false,
            probe: false,
        };
        for flag in parts {
            match flag {
                "shade" => asset.shade = true,
                "probe" => asset.probe = true,
                _ => return None,
            }
        }
        Some(asset)
    }
}

/// 照片的像素；複製的 [`PhotoImage`] 共用同一份。
#[derive(Debug)]
pub(crate) struct PhotoPixels {
    bgra: Mutex<Vec<u8>>,
    /// 放上 GPU 之後就不再需要
    once: bool,
}

impl PhotoPixels {
    /// 像素已經放上 GPU 並從記憶體放掉。
    pub(crate) fn only_on_gpu(&self) -> bool {
        self.bgra
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }
}

/// 解碼後的一張照片：BGRA、不透明、由上而下，每列 `width × 4` 位元組。
#[derive(Debug, Clone)]
pub struct PhotoImage {
    width: u32,
    height: u32,
    pub(crate) pixels: Arc<PhotoPixels>,
    /// 各區塊的相對亮度（`0..=1`，已轉成線性光再取平均後換回感知亮度）
    luma: [[f32; LUMA_GRID]; LUMA_GRID],
    average: [f32; 3],
}

impl PhotoImage {
    /// 換成按鈕上的圖片（海報），像素另存一份。超過 512×512 或像素已經放掉時為 `None`。
    #[must_use]
    pub fn to_tile_image(&self) -> Option<crate::TileImage> {
        let bgra = self.lock();
        (self.width <= 512 && self.height <= 512 && !bgra.is_empty()).then(|| crate::TileImage {
            width: self.width,
            height: self.height,
            bgra: Arc::from(bgra.as_slice()),
        })
    }
}

impl PartialEq for PhotoImage {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.pixels, &other.pixels)
    }
}

impl PhotoImage {
    /// 尺寸與像素長度一致、長邊不超過 [`MAX_PHOTO_SIDE`] 時回傳 `Some`。
    #[must_use]
    pub fn new(width: u32, height: u32, bgra: Vec<u8>) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if width == 0 || height == 0 || width.max(height) > MAX_PHOTO_SIDE || bgra.len() != expected
        {
            return None;
        }
        let (luma, average) = measure(width as usize, height as usize, &bgra);
        Some(Self {
            width,
            height,
            pixels: Arc::new(PhotoPixels {
                bgra: Mutex::new(bgra),
                once: false,
            }),
            luma,
            average,
        })
    }

    /// 只給一個繪圖資源快取使用的照片：放上 GPU 之後放掉記憶體裡的像素。
    ///
    /// GPU 裝置遺失後要重新解碼。
    #[must_use]
    pub fn release_after_upload(self) -> Self {
        let bgra = std::mem::take(&mut *self.lock());
        Self {
            pixels: Arc::new(PhotoPixels {
                bgra: Mutex::new(bgra),
                once: true,
            }),
            ..self
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<u8>> {
        self.pixels
            .bgra
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// 以像素建立 GPU 上的複本；像素已經放掉時為 `None`。
    pub(crate) fn upload<T, E>(
        &self,
        create: impl FnOnce(&[u8]) -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        let mut bgra = self.lock();
        if bgra.is_empty() {
            return Ok(None);
        }
        let created = create(&bgra)?;
        if self.pixels.once {
            *bgra = Vec::new();
        }
        Ok(Some(created))
    }

    /// `(寬, 高)`（像素）。
    #[must_use]
    pub const fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 還留在記憶體裡的像素（位元組，不含 GPU）。
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.lock().len()
    }

    /// 平均顏色 `(紅, 綠, 藍)`，`0..=1`。
    #[must_use]
    pub const fn average(&self) -> [f32; 3] {
        self.average
    }

    /// 填滿 `(寬, 高)` 的格子時，`(x0, y0)`–`(x1, y1)`（格子的比例座標）後方的平均亮度。
    pub(crate) fn luma_under(&self, cell: (f32, f32), area: [f32; 4]) -> f32 {
        let src = cover(self.width, self.height, cell);
        let (w, h) = (self.width.max(1), self.height.max(1));
        #[allow(clippy::cast_precision_loss)]
        let to_grid = |v: f32, from: f32, span: f32, full: u32| {
            (from + v.clamp(0.0, 1.0) * span) / full as f32 * LUMA_GRID as f32
        };
        let [x0, y0, x1, y1] = [
            to_grid(area[0], src.0, src.2, w),
            to_grid(area[1], src.1, src.3, h),
            to_grid(area[2], src.0, src.2, w),
            to_grid(area[3], src.1, src.3, h),
        ];
        let (mut sum, mut weight) = (0.0_f32, 0.0_f32);
        for (y, row) in self.luma.iter().enumerate() {
            for (x, value) in row.iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let (left, top) = (x as f32, y as f32);
                let overlap = |a0: f32, a1: f32, at: f32| (a1.min(at + 1.0) - a0.max(at)).max(0.0);
                let part = overlap(x0, x1, left) * overlap(y0, y1, top);
                sum += value * part;
                weight += part;
            }
        }
        if weight > 0.0 { sum / weight } else { 0.5 }
    }
}

/// 亮度格與平均顏色。
#[allow(clippy::many_single_char_names)]
fn measure(w: usize, h: usize, bgra: &[u8]) -> ([[f32; LUMA_GRID]; LUMA_GRID], [f32; 3]) {
    let mut sums = [[(0.0_f32, 0.0_f32); LUMA_GRID]; LUMA_GRID];
    let mut total = [0.0_f32; 3];
    let mut count = 0.0_f32;
    // 每格抽樣 6×6 左右就夠決定字色
    let (step_x, step_y) = ((w / (LUMA_GRID * 6)).max(1), (h / (LUMA_GRID * 6)).max(1));
    for y in (0..h).step_by(step_y) {
        for x in (0..w).step_by(step_x) {
            let Some([b, g, r, _]) = bgra.get((y * w + x) * 4..(y * w + x) * 4 + 4) else {
                continue;
            };
            let [r, g, b] = [r, g, b].map(|v| f32::from(*v) / 255.0);
            for (sum, v) in total.iter_mut().zip([r, g, b]) {
                *sum += v;
            }
            count += 1.0;
            let cell = &mut sums[(y * LUMA_GRID / h).min(LUMA_GRID - 1)]
                [(x * LUMA_GRID / w).min(LUMA_GRID - 1)];
            cell.0 += luma([r, g, b]);
            cell.1 += 1.0;
        }
    }
    let average = total.map(|v| v / count.max(1.0));
    // 比亮度格還小的圖有空格：以平均亮度補上
    let fallback = luma(average);
    let grid = sums.map(|row| row.map(|(sum, n)| if n > 0.0 { sum / n } else { fallback }));
    (grid, average)
}

/// 感知亮度（Rec. 709 係數，直接用 sRGB 值）。
pub(crate) fn luma([r, g, b]: [f32; 3]) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// 把 `width × height` 的照片填滿格子時，要取照片的哪一塊 `(左, 上, 寬, 高)`：水平置中，垂直以
/// [`FOCUS_Y`] 為中心。
#[must_use]
pub fn cover(width: u32, height: u32, cell: (f32, f32)) -> (f32, f32, f32, f32) {
    #[allow(clippy::cast_precision_loss)]
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    let scale = (cell.0.max(1.0) / w).max(cell.1.max(1.0) / h);
    let (vw, vh) = (
        (cell.0.max(1.0) / scale).min(w),
        (cell.1.max(1.0) / scale).min(h),
    );
    let top = h.mul_add(FOCUS_Y, -(vh * 0.5)).clamp(0.0, h - vh);
    ((w - vw) * 0.5, top, vw, vh)
}

/// 換片效果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PhotoTransition {
    /// 淡入淡出
    #[default]
    Fade,
    /// 由側邊滑入
    Slide,
    /// 淡入並從略大縮回原尺寸
    Zoom,
    /// 直接換
    None,
}

impl PhotoTransition {
    /// 由設定值取得；不認得的值採預設。
    #[must_use]
    pub fn from_config(value: &str) -> Self {
        match value.trim() {
            "slide" => Self::Slide,
            "zoom" => Self::Zoom,
            "none" => Self::None,
            _ => Self::Fade,
        }
    }

    /// 自動換片的長度。
    #[must_use]
    pub const fn duration(self) -> Duration {
        Duration::from_millis(match self {
            Self::Fade => 600,
            Self::Slide => 450,
            Self::Zoom => 900,
            Self::None => 0,
        })
    }

    /// 時間比例換成動畫進度。
    fn ease(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Fade => t * t * 2.0_f32.mul_add(-t, 3.0),
            Self::Slide | Self::Zoom => 1.0 - (1.0 - t).powi(3),
            Self::None => 1.0,
        }
    }
}

/// 進行中的換片。
#[derive(Debug, Clone)]
pub struct PhotoMotion {
    /// 換掉的照片
    pub previous: Arc<PhotoImage>,
    /// 效果
    pub kind: PhotoTransition,
    /// 時間比例（`0..=1`）
    pub time: f32,
    /// 往下一張（`false` 為回上一張，滑動方向相反）
    pub forward: bool,
}

/// 一格照片。
#[derive(Debug, Clone, Default)]
pub struct PhotoCell {
    /// 目前（換片時為換入）的照片
    pub current: Option<Arc<PhotoImage>>,
    /// 進行中的換片
    pub motion: Option<PhotoMotion>,
}

/// 換片中一張照片要怎麼畫。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PhotoPose {
    /// 不透明度
    pub opacity: f32,
    /// 水平位移（格寬的比例）
    pub shift: f32,
    /// 放大倍率（以格子中心）
    pub scale: f32,
}

impl PhotoPose {
    const REST: Self = Self {
        opacity: 1.0,
        shift: 0.0,
        scale: 1.0,
    };
}

impl PhotoCell {
    /// 依序要畫的照片與姿態（先畫的在下面）。
    pub(crate) fn layers(&self) -> Vec<(&Arc<PhotoImage>, PhotoPose)> {
        let Some(current) = &self.current else {
            return Vec::new();
        };
        let Some(motion) = &self.motion else {
            return vec![(current, PhotoPose::REST)];
        };
        let e = motion.kind.ease(motion.time);
        let side = if motion.forward { 1.0 } else { -1.0 };
        let rest = PhotoPose::REST;
        let (below, above) = match motion.kind {
            PhotoTransition::None => return vec![(current, rest)],
            PhotoTransition::Fade => (rest, PhotoPose { opacity: e, ..rest }),
            PhotoTransition::Slide => (
                PhotoPose {
                    shift: -e * side,
                    ..rest
                },
                PhotoPose {
                    shift: (1.0 - e) * side,
                    ..rest
                },
            ),
            PhotoTransition::Zoom => (
                rest,
                PhotoPose {
                    opacity: e,
                    scale: 0.06_f32.mul_add(1.0 - e, 1.0),
                    ..rest
                },
            ),
        };
        let mut out = Vec::with_capacity(2);
        // 完全被蓋住的那張不畫
        if above.opacity < 0.999 || above.shift.abs() > 0.0005 {
            out.push((&motion.previous, below));
        }
        if above.opacity > 0.001 {
            out.push((current, above));
        }
        out
    }

    /// 決定字色的那張照片：換片到一半時換成新的。
    pub(crate) fn ink_source(&self) -> Option<&Arc<PhotoImage>> {
        match &self.motion {
            Some(m) if m.kind.ease(m.time) < 0.5 => Some(&m.previous),
            _ => self.current.as_ref(),
        }
    }
}

/// 一張卡片目前的照片，依格子順序。
#[derive(Debug, Clone, Default)]
pub struct PhotoSet {
    /// 每一格
    pub cells: Vec<PhotoCell>,
}

impl PhotoSet {
    /// 沒有動畫的一組照片。
    #[must_use]
    pub fn still(photos: impl IntoIterator<Item = Arc<PhotoImage>>) -> Self {
        Self {
            cells: photos
                .into_iter()
                .map(|photo| PhotoCell {
                    current: Some(photo),
                    motion: None,
                })
                .collect(),
        }
    }
}

/// 示意圖片的邊長（像素）。
const SAMPLE_SIDE: u32 = 512;

/// 示意用的圖片：山與太陽、海平面、夜晚的城市。全部用程式畫出來，沒有人在用時就釋放。
///
/// 小工具庫、設定頁預覽與縮圖用它們代替使用者的照片；桌面上的卡片不使用。
#[must_use]
pub fn sample_photos() -> Arc<Vec<Arc<PhotoImage>>> {
    static CACHE: Mutex<Weak<Vec<Arc<PhotoImage>>>> = Mutex::new(Weak::new());
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(photos) = cache.upgrade() {
        return photos;
    }
    let painters: [fn(f32, f32) -> [f32; 3]; 3] = [mountains, sea, city];
    let photos = Arc::new(
        painters
            .iter()
            .filter_map(|paint| draw_sample(*paint))
            .map(Arc::new)
            .collect(),
    );
    *cache = Arc::downgrade(&photos);
    photos
}

/// 供桌面卡片的預覽用：依序填滿 [`MAX_PHOTO_CELLS`] 格的示意圖片。
#[must_use]
pub fn sample_set(first: usize) -> Arc<PhotoSet> {
    let photos = sample_photos();
    let count = photos.len().max(1);
    Arc::new(PhotoSet::still(
        (0..MAX_PHOTO_CELLS).filter_map(|i| photos.get((first + i) % count).cloned()),
    ))
}

/// 2×2 超取樣畫出一張圖；`paint` 的座標為 `0..=1`。
fn draw_sample(paint: fn(f32, f32) -> [f32; 3]) -> Option<PhotoImage> {
    let mut out = Vec::with_capacity((SAMPLE_SIDE * SAMPLE_SIDE * 4) as usize);
    for y in 0..SAMPLE_SIDE {
        for x in 0..SAMPLE_SIDE {
            let mut sum = [0.0_f32; 3];
            for (dx, dy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                #[allow(clippy::cast_precision_loss)]
                let at = |v: u32, d: f32| (v as f32 + d) / SAMPLE_SIDE as f32;
                for (total, v) in sum.iter_mut().zip(paint(at(x, dx), at(y, dy))) {
                    *total += v;
                }
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let [r, g, b] = sum.map(|v| (v * 0.25 * 255.0).round().clamp(0.0, 255.0) as u8);
            out.extend_from_slice(&[b, g, r, 255]);
        }
    }
    PhotoImage::new(SAMPLE_SIDE, SAMPLE_SIDE, out)
}

fn rgb(hex: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| {
        #[allow(clippy::cast_precision_loss)]
        let v = ((hex >> shift) & 0xFF) as f32;
        v / 255.0
    })
}

fn blend(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    std::array::from_fn(|i| (b[i] - a[i]).mul_add(t, a[i]))
}

/// 折線在 `x` 的高度。
fn ridge(points: &[(f32, f32)], x: f32) -> f32 {
    points
        .windows(2)
        .find_map(|pair| match pair {
            [(x0, y0), (x1, y1)] if x >= *x0 && x <= *x1 => {
                Some((y1 - y0).mul_add((x - x0) / (x1 - x0).max(0.001), *y0))
            }
            _ => None,
        })
        .unwrap_or(1.0)
}

fn mountains(x: f32, y: f32) -> [f32; 3] {
    if y > ridge(
        &[
            (0.0, 0.80),
            (0.3, 0.62),
            (0.5, 0.72),
            (0.68, 0.60),
            (1.0, 0.86),
        ],
        x,
    ) {
        return rgb(0x0040_3A50);
    }
    if y > ridge(
        &[
            (0.0, 0.66),
            (0.22, 0.42),
            (0.40, 0.60),
            (0.60, 0.46),
            (1.0, 0.76),
        ],
        x,
    ) {
        return rgb(0x007E_5E70);
    }
    if (x - 0.72).hypot(y - 0.27) < 0.09 {
        return rgb(0x00FF_F0BE);
    }
    blend(rgb(0x00F6_B26E), rgb(0x00F3_DCB4), y / 0.7)
}

fn sea(x: f32, y: f32) -> [f32; 3] {
    if y > 0.56 {
        return blend(rgb(0x002B_7DB8), rgb(0x0017_4B78), (y - 0.56) / 0.44);
    }
    // 帆與船身
    if (0.36..0.53).contains(&y) && x < 0.655 && x > 0.655 - (y - 0.36) * 0.62 {
        return [1.0; 3];
    }
    if (0.545..0.56).contains(&y) && (0.55..0.70).contains(&x) {
        return rgb(0x00F4_F1EA);
    }
    if ((x - 0.26) / 0.13).hypot((y - 0.21) / 0.035) < 1.0 {
        return [1.0; 3];
    }
    blend(rgb(0x008F_C7F2), rgb(0x00E6_F3FB), y / 0.56)
}

fn city(x: f32, y: f32) -> [f32; 3] {
    const TOWERS: [(f32, f32, f32); 7] = [
        (0.0, 0.11, 0.66),
        (0.14, 0.26, 0.48),
        (0.29, 0.42, 0.70),
        (0.45, 0.55, 0.36),
        (0.58, 0.70, 0.62),
        (0.73, 0.84, 0.52),
        (0.87, 1.01, 0.68),
    ];
    for (left, right, top) in TOWERS {
        if x >= left && x < right && y > top {
            let (u, v) = ((x - left) * 28.0, (y - top) * 24.0);
            let lit = |v: f32| v.fract() > 0.35 && v.fract() < 0.75;
            #[allow(clippy::cast_possible_truncation)]
            let pick = (u.floor() as i32 * 7 + v.floor() as i32 * 5 + (left * 31.0) as i32) % 6;
            if v > 1.0 && y < 0.94 && lit(u) && lit(v) && pick == 0 {
                return rgb(0x00FF_C978);
            }
            return rgb(0x0017_142C);
        }
    }
    if y < 0.55 {
        blend(rgb(0x002E_2450), rgb(0x008A_3F74), y / 0.55)
    } else {
        blend(rgb(0x008A_3F74), rgb(0x00F0_8C62), (y - 0.55) / 0.45)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(level: u8) -> Arc<PhotoImage> {
        Arc::new(PhotoImage::new(8, 8, vec![level; 256]).expect("photo"))
    }

    #[test]
    fn asset_ids_are_parsed_strictly() {
        let fill = PhotoAsset::parse("photo:0:fill:shade").expect("fill");
        assert!(fill.area == PhotoArea::Fill && fill.shade && !fill.probe);
        let rect = PhotoAsset::parse("photo:2:169,0,167,160:probe").expect("rect");
        assert_eq!(rect.area, PhotoArea::Rect(169.0, 0.0, 167.0, 160.0));
        assert!(rect.probe && rect.slot == 2);
        for bad in [
            "icon:photo",
            "photo:3:fill",
            "photo:0",
            "photo:0:1,2,3",
            "photo:0:1,2,3,4,5",
            "photo:0:-1,2,3,4",
            "photo:0:NaN,2,3,4",
            "photo:0:fill:blur",
        ] {
            assert_eq!(PhotoAsset::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn cover_centres_and_favours_the_upper_half() {
        // 橫圖放進方格：左右等量裁切
        assert_eq!(cover(200, 100, (50.0, 50.0)), (50.0, 0.0, 100.0, 100.0));
        // 直圖放進方格：中心在 45%
        let (left, top, w, h) = cover(100, 200, (50.0, 50.0));
        assert!((top - 40.0).abs() < 0.01 && left.abs() < 0.01 && w.min(h) > 99.99);
        // 只差一點時不超出照片
        let (_, top, _, h) = cover(100, 104, (50.0, 50.0));
        assert!(top >= 0.0 && top + h <= 104.0);
    }

    #[test]
    fn transitions_follow_their_curves() {
        assert_eq!(
            PhotoTransition::from_config("fade").duration().as_millis(),
            600
        );
        assert_eq!(
            PhotoTransition::from_config("slide").duration().as_millis(),
            450
        );
        assert_eq!(
            PhotoTransition::from_config("zoom").duration().as_millis(),
            900
        );
        assert_eq!(
            PhotoTransition::from_config("none").duration().as_millis(),
            0
        );
        assert_eq!(PhotoTransition::from_config("?"), PhotoTransition::Fade);
        let cell = |kind, time, forward| PhotoCell {
            current: Some(flat(255)),
            motion: Some(PhotoMotion {
                previous: flat(0),
                kind,
                time,
                forward,
            }),
        };
        let near = |a: f32, b: f32| (a - b).abs() < 0.001;
        let fade = cell(PhotoTransition::Fade, 0.25, true);
        assert!(near(fade.layers()[1].1.opacity, 0.156_25));
        let slide = cell(PhotoTransition::Slide, 0.5, true);
        let poses: Vec<f32> = slide.layers().iter().map(|l| l.1.shift).collect();
        assert!(near(poses[0], -0.875) && near(poses[1], 0.125));
        let back = cell(PhotoTransition::Slide, 0.5, false);
        assert!(near(back.layers()[1].1.shift, -0.125));
        let zoom = cell(PhotoTransition::Zoom, 0.0, true);
        assert_eq!(zoom.layers().len(), 1, "全透明的不畫");
        assert!(near(
            cell(PhotoTransition::Zoom, 0.5, true).layers()[1].1.scale,
            1.0075
        ));
        for kind in [
            PhotoTransition::Fade,
            PhotoTransition::Slide,
            PhotoTransition::Zoom,
        ] {
            let done = cell(kind, 1.0, true);
            assert_eq!(done.layers().len(), 1);
            assert_eq!(done.layers()[0].1, PhotoPose::REST);
        }
        // 字色在換到一半時換
        let first = |c: &PhotoCell| c.ink_source().map(|p| p.average()[0] > 0.5);
        assert_eq!(first(&cell(PhotoTransition::Fade, 0.4, true)), Some(false));
        assert_eq!(first(&cell(PhotoTransition::Fade, 0.6, true)), Some(true));
    }

    #[test]
    fn luma_is_measured_where_the_text_sits() {
        // 上半白、下半黑
        let mut bgra = vec![255_u8; 48 * 48 * 4];
        bgra[48 * 24 * 4..].fill(0);
        let photo = PhotoImage::new(48, 48, bgra).expect("photo");
        assert!(photo.luma_under((100.0, 100.0), [0.0, 0.0, 1.0, 0.2]) > 0.95);
        assert!(photo.luma_under((100.0, 100.0), [0.0, 0.8, 1.0, 1.0]) < 0.05);
        assert!(PhotoImage::new(2, 2, vec![0; 15]).is_none());
        assert!(PhotoImage::new(0, 2, Vec::new()).is_none());
    }

    #[test]
    fn samples_are_shared_and_released() {
        let first = sample_photos();
        assert_eq!(first.len(), 3);
        assert!(Arc::ptr_eq(&first, &sample_photos()));
        assert_eq!(sample_set(1).cells.len(), MAX_PHOTO_CELLS);
    }
}
