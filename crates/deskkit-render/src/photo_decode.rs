//! 以 WIC 解碼照片：直接縮到格子大小、只取要顯示的那一塊，並依 EXIF 方向轉正。
//!
//! 只在相簿的背景執行緒使用；檔案以唯讀開啟，錯誤訊息不含路徑。

#![allow(unsafe_code)]

use std::fs::{File, Metadata};
use std::marker::PhantomData;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use thiserror::Error;
use windows::Win32::Foundation::{FILETIME, GENERIC_READ};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapDecoder,
    IWICBitmapFrameDecode, IWICBitmapSourceTransform, IWICImagingFactory,
    IWICProgressiveLevelControl, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand, WICRect,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantToFileTime};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::PSTF_LOCAL;
use windows::core::{HSTRING, Interface, w};

use deskkit_common::photo_folder::needs_download;

use crate::photo::{MAX_PHOTO_SIDE, PhotoImage, cover};
use crate::photo_exif::{EXIF_HEAD_BYTES, ExifInfo, PhotoDate, read_exif};

/// 原圖邊長上限（像素）。
pub const MAX_SOURCE_SIDE: u32 = 16_384;
/// 原圖像素上限：放得下目前最大的手機照片（約 2 億像素）。
pub const MAX_SOURCE_PIXELS: u64 = 210_000_000;
/// 解碼器實際要展開的像素上限。JPEG 可以直接以 1/2、1/4、1/8 解碼，大照片展開後仍然很小；
/// 不能縮小解碼的格式（PNG、HEIF 等）與漸進式 JPEG 整張展開，超過就不顯示。
pub const MAX_DECODED_PIXELS: u64 = 64_000_000;

/// 無法顯示一張照片的原因（不含路徑）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PhotoError {
    /// 檔案打不開（被刪除、沒有權限、磁碟不在）
    #[error("photo file cannot be opened")]
    Open,
    /// 沒有對應的解碼器，或內容不是圖片
    #[error("photo format is not supported or damaged")]
    Format,
    /// 尺寸超過上限
    #[error("photo is too large")]
    TooLarge,
    /// 檔案被換成捷徑，可能指到網路上的電腦
    #[error("photo is a link")]
    Link,
    /// 內容只在雲端，讀取會觸發下載
    #[error("photo is not on this computer")]
    NotLocal,
}

/// 解碼後的照片與拍攝日期。
#[derive(Debug, Clone)]
pub struct DecodedPhoto {
    /// 像素
    pub image: PhotoImage,
    /// 拍攝日期；檔案沒有記錄時為 `None`
    pub date: Option<PhotoDate>,
}

/// 一個執行緒上的照片解碼器。
pub struct PhotoDecoder {
    // 欄位依宣告順序釋放：工廠先放掉，才結束這個執行緒的 COM
    wic: IWICImagingFactory,
    _com: ComThread,
}

/// 目前執行緒的 COM；不是 `Send`，因此一定在同一個執行緒結束。
struct ComThread(PhantomData<*const ()>);

impl Drop for ComThread {
    fn drop(&mut self) {
        // SAFETY: 只在 `CoInitializeEx` 成功後建立，且無法移到其他執行緒，與它成對。
        unsafe { CoUninitialize() };
    }
}

impl PhotoDecoder {
    /// 在目前的背景執行緒初始化 COM 與 WIC；失敗時回傳 `None`。
    #[must_use]
    pub fn new() -> Option<Self> {
        // SAFETY: 目前執行緒的 COM 初始化；成功後由 `ComThread` 成對結束。
        let com = unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
            ComThread(PhantomData)
        };
        // SAFETY: COM 已在這個執行緒初始化。
        let wic =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()? };
        Some(Self { wic, _com: com })
    }

    /// 解碼成剛好填滿 `target`（像素）的大小；比 `target` 小的照片不放大。
    ///
    /// # Errors
    /// 打不開、是捷徑、不在這台電腦上、格式不支援或尺寸過大時回傳 [`PhotoError`]。
    pub fn decode(&self, path: &Path, target: (u32, u32)) -> Result<DecodedPhoto, PhotoError> {
        // 清單可能是很久以前讀的：之後被 OneDrive 改成「僅限線上」的檔案也不打開
        // 解碼完才放開：確認過的檔案在這段時間不會被換掉
        let _guard = ensure_local(path)?;
        let head = read_head(path)?;
        let exif = read_exif(&head);
        let bad = |_| PhotoError::Format;
        // SAFETY: `self.wic` 在建立它的執行緒上使用；路徑字串存活至呼叫結束，緩衝區大小與
        // `stride`、裁切範圍相符，讀取後立即釋放所有 COM 物件。
        unsafe {
            let wide = HSTRING::from(path.as_os_str());
            let decoder = self
                .wic
                .CreateDecoderFromFilename(
                    &wide,
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )
                .map_err(bad)?;
            self.finish(&decoder, &head, &exif, target)
        }
    }

    /// 解碼已經在記憶體裡的圖片（例如播放器提供的封面）；上限與 [`Self::decode`] 相同。
    ///
    /// # Errors
    /// 格式不支援或尺寸過大時回傳 [`PhotoError`]。
    pub fn decode_bytes(
        &self,
        bytes: &[u8],
        target: (u32, u32),
    ) -> Result<DecodedPhoto, PhotoError> {
        let head = &bytes[..bytes.len().min(EXIF_HEAD_BYTES)];
        let exif = read_exif(head);
        let bad = |_| PhotoError::Format;
        // SAFETY: 串流只讀取 `bytes`，它活得比在這裡建立並釋放的所有 COM 物件久。
        unsafe {
            let stream = self.wic.CreateStream().map_err(bad)?;
            stream.InitializeFromMemory(bytes).map_err(bad)?;
            let decoder = self
                .wic
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .map_err(bad)?;
            self.finish(&decoder, head, &exif, target)
        }
    }

    /// 縮放、裁切並轉正第一個影格。
    ///
    /// # Safety
    /// `decoder` 必須是目前執行緒可用的解碼器，而且它的來源在呼叫期間有效。
    unsafe fn finish(
        &self,
        decoder: &IWICBitmapDecoder,
        head: &[u8],
        exif: &ExifInfo,
        target: (u32, u32),
    ) -> Result<DecodedPhoto, PhotoError> {
        let bad = |_| PhotoError::Format;
        // SAFETY: 由呼叫端保證；緩衝區大小與 `stride`、裁切範圍相符，讀取後立即釋放所有 COM 物件。
        unsafe {
            let frame = decoder.GetFrame(0).map_err(bad)?;
            let (mut sw, mut sh) = (0_u32, 0_u32);
            frame.GetSize(&raw mut sw, &raw mut sh).map_err(bad)?;
            if sw == 0 || sh == 0 {
                return Err(PhotoError::Format);
            }
            if sw.max(sh) > MAX_SOURCE_SIDE || area((sw, sh)) > MAX_SOURCE_PIXELS {
                return Err(PhotoError::TooLarge);
            }
            let (stored, stored_date) = if exif.orientation.is_some() || exif.date.is_some() {
                (None, None)
            } else {
                frame_metadata(&frame)
            };
            // HEIF／AVIF 解碼器已依檔案內的旋轉資訊轉正，再依 EXIF 轉一次會變成側著
            let upright = is_heif(head);
            let orientation = exif
                .orientation
                .or(stored)
                .filter(|_| !upright)
                .unwrap_or(1);
            let plan = Plan::new((sw, sh), orientation, target);
            if area(decoded_size(&frame, (sw, sh), plan.scaled)) > MAX_DECODED_PIXELS {
                return Err(PhotoError::TooLarge);
            }
            let scaler = self.wic.CreateBitmapScaler().map_err(bad)?;
            scaler
                .Initialize(
                    &frame,
                    plan.scaled.0,
                    plan.scaled.1,
                    WICBitmapInterpolationModeFant,
                )
                .map_err(bad)?;
            let converter = self.wic.CreateFormatConverter().map_err(bad)?;
            converter
                .Initialize(
                    &scaler,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(bad)?;
            let [x, y, w, h] = plan.crop;
            let int = |v: u32| i32::try_from(v).map_err(|_| PhotoError::TooLarge);
            let rect = WICRect {
                X: int(x)?,
                Y: int(y)?,
                Width: int(w)?,
                Height: int(h)?,
            };
            let mut pixels = vec![0_u8; w as usize * h as usize * 4];
            converter
                .CopyPixels(&raw const rect, w * 4, &mut pixels)
                .map_err(bad)?;
            flatten(&mut pixels);
            let ((w, h), pixels) = turn(&pixels, (w, h), orientation);
            let image = PhotoImage::new(w, h, pixels).ok_or(PhotoError::Format)?;
            Ok(DecodedPhoto {
                image,
                date: exif.date.or(stored_date),
            })
        }
    }
}

fn area((width, height): (u32, u32)) -> u64 {
    u64::from(width) * u64::from(height)
}

/// 解碼器為了縮到 `target` 實際要展開的大小（縮放器會自動使用同一個能力）。
///
/// # Safety
/// `frame` 必須是目前執行緒可用的影格。
unsafe fn decoded_size(
    frame: &IWICBitmapFrameDecode,
    source: (u32, u32),
    target: (u32, u32),
) -> (u32, u32) {
    // 漸進式 JPEG 要先把整張的係數放進記憶體（1.9 億像素約 550 MB），縮小解碼省不到
    if let Ok(levels) = frame.cast::<IWICProgressiveLevelControl>() {
        // SAFETY: 由呼叫端保證。
        if unsafe { levels.GetLevelCount() }.is_ok_and(|count| count > 1) {
            return source;
        }
    }
    let Ok(transform) = frame.cast::<IWICBitmapSourceTransform>() else {
        return source;
    };
    let (mut width, mut height) = target;
    // SAFETY: 由呼叫端保證；兩個指標都指向存活中的區域變數。
    match unsafe { transform.GetClosestSize(&raw mut width, &raw mut height) } {
        Ok(()) if width > 0 && height > 0 => (width, height),
        _ => source,
    }
}

/// 確認是這台電腦上的一般檔案。先只看屬性，再打開檔案本身（不跟著捷徑走、不下載）確認一次；
/// 回傳的檔案開著時，別的程式不能刪除、改名或換掉它。
fn ensure_local(path: &Path) -> Result<File, PhotoError> {
    let open = |_| PhotoError::Open;
    check_attributes(&std::fs::symlink_metadata(path).map_err(open)?)?;
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .map_err(open)?;
    check_attributes(&file.metadata().map_err(open)?)?;
    Ok(file)
}

fn check_attributes(meta: &Metadata) -> Result<(), PhotoError> {
    if meta.file_type().is_symlink() {
        return Err(PhotoError::Link);
    }
    if needs_download(meta.file_attributes()) {
        return Err(PhotoError::NotLocal);
    }
    Ok(())
}

/// 讀檔頭；順便確認檔案打得開。
fn read_head(path: &Path) -> Result<Vec<u8>, PhotoError> {
    use std::io::Read;
    let file = File::open(path).map_err(|_| PhotoError::Open)?;
    let mut head = Vec::with_capacity(EXIF_HEAD_BYTES);
    file.take(EXIF_HEAD_BYTES as u64)
        .read_to_end(&mut head)
        .map_err(|_| PhotoError::Open)?;
    Ok(head)
}

/// ISO 媒體容器（HEIF、AVIF）。
fn is_heif(head: &[u8]) -> bool {
    head.get(4..8) == Some(b"ftyp")
}

/// JPEG 以外格式的方向與拍攝日期。
///
/// # Safety
/// `frame` 必須是目前執行緒可用的影格。
unsafe fn frame_metadata(frame: &IWICBitmapFrameDecode) -> (Option<u8>, Option<PhotoDate>) {
    // SAFETY: 由呼叫端保證；查詢結果的 `PROPVARIANT` 在離開範圍時自動清除。
    unsafe {
        let Ok(reader) = frame.GetMetadataQueryReader() else {
            return (None, None);
        };
        let mut value = PROPVARIANT::default();
        let orientation = reader
            .GetMetadataByName(w!("System.Photo.Orientation"), &raw mut value)
            .ok()
            .and_then(|()| u16::try_from(&value).ok())
            .and_then(|v| u8::try_from(v).ok())
            .filter(|v| (1..=8).contains(v));
        let mut value = PROPVARIANT::default();
        let date = reader
            .GetMetadataByName(w!("System.Photo.DateTaken"), &raw mut value)
            .ok()
            .and_then(|()| PropVariantToFileTime(&raw const value, PSTF_LOCAL).ok())
            .and_then(filetime_date);
        (orientation, date)
    }
}

/// `FILETIME`（1601 年起的 100 ns）換成日期。
fn filetime_date(time: FILETIME) -> Option<PhotoDate> {
    let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    let days = i64::try_from(ticks / 864_000_000_000).ok()? - 134_774;
    civil_date(days)
}

/// 1970-01-01 起的天數換成年月日。
#[must_use]
pub fn civil_date(days: i64) -> Option<PhotoDate> {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    Some((
        u16::try_from(year).ok()?,
        u8::try_from(month).ok()?,
        u8::try_from(day).ok()?,
    ))
}

/// 透明的地方墊白，照片永遠不透出玻璃。
fn flatten(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        if let [b, g, r, a] = px {
            let add = 255 - *a;
            if add > 0 {
                for v in [b, g, r] {
                    *v = v.saturating_add(add);
                }
                *a = 255;
            }
        }
    }
}

/// 縮放與裁切的安排（都是轉正之前的座標）。
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    scaled: (u32, u32),
    /// `[左, 上, 寬, 高]`
    crop: [u32; 4],
}

impl Plan {
    #[allow(clippy::many_single_char_names)]
    fn new(source: (u32, u32), orientation: u8, target: (u32, u32)) -> Self {
        let swap = |(w, h): (u32, u32)| if orientation >= 5 { (h, w) } else { (w, h) };
        let (ow, oh) = swap(source);
        #[allow(clippy::cast_precision_loss)]
        let f = |v: u32| v as f32;
        let (tw, th) = (f(target.0.max(1)), f(target.1.max(1)));
        let limit = (f(MAX_PHOTO_SIDE) / tw.max(th)).min(1.0);
        let (tw, th) = (tw * limit, th * limit);
        let scale = (tw / f(ow)).max(th / f(oh)).min(1.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let round = |v: f32| (v.round() as u32).max(1);
        let scaled = (round(f(ow) * scale), round(f(oh) * scale));
        let (x, y, w, h) = cover(scaled.0, scaled.1, (tw, th));
        // 沒有縮小的照片仍可能很長：裁切後不超過長邊上限
        let (w, h) = (
            round(w).min(scaled.0).min(MAX_PHOTO_SIDE),
            round(h).min(scaled.1).min(MAX_PHOTO_SIDE),
        );
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (x, y) = (
            (x.round() as u32).min(scaled.0 - w),
            (y.round() as u32).min(scaled.1 - h),
        );
        // 轉正後的裁切範圍兩角，換回原圖座標
        let a = source_pixel((x, y), scaled, orientation);
        let b = source_pixel((x + w - 1, y + h - 1), scaled, orientation);
        Self {
            scaled: swap(scaled),
            crop: [
                a.0.min(b.0),
                a.1.min(b.1),
                a.0.abs_diff(b.0) + 1,
                a.1.abs_diff(b.1) + 1,
            ],
        }
    }
}

/// 轉正後 `(x, y)`（全圖大小 `(w, h)`）的像素在原圖的位置。
fn source_pixel((x, y): (u32, u32), (w, h): (u32, u32), orientation: u8) -> (u32, u32) {
    let (rx, ry) = (w - 1 - x, h - 1 - y);
    match orientation {
        2 => (rx, y),
        3 => (rx, ry),
        4 => (x, ry),
        5 => (y, x),
        6 => (y, rx),
        7 => (ry, rx),
        8 => (ry, x),
        _ => (x, y),
    }
}

/// 依 EXIF 方向轉正。
fn turn(pixels: &[u8], size: (u32, u32), orientation: u8) -> ((u32, u32), Vec<u8>) {
    if !(2..=8).contains(&orientation) {
        return (size, pixels.to_vec());
    }
    let out = if orientation >= 5 {
        (size.1, size.0)
    } else {
        size
    };
    let mut turned = Vec::with_capacity(pixels.len());
    for y in 0..out.1 {
        for x in 0..out.0 {
            let (sx, sy) = source_pixel((x, y), out, orientation);
            let at = (sy as usize * size.0 as usize + sx as usize) * 4;
            turned.extend_from_slice(pixels.get(at..at + 4).unwrap_or(&[0, 0, 0, 255]));
        }
    }
    (out, turned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo_exif::with_exif;

    /// 48×32：左上紅、右上綠、左下藍、右下白。
    const QUADRANTS: &[u8] = include_bytes!("../tests/fixtures/quadrants.jpg");

    const PROGRESSIVE: &[u8] = include_bytes!("../tests/fixtures/quadrants_progressive.jpg");

    /// 測試用的暫存檔，離開範圍時刪除。
    struct Temp(std::path::PathBuf);

    impl Temp {
        fn new(name: &str, bytes: &[u8]) -> Self {
            let path =
                std::env::temp_dir().join(format!("deskkit-photo-{}-{name}", std::process::id()));
            std::fs::write(&path, bytes).expect("temp");
            Self(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn corner(image: &PhotoImage, right: bool, bottom: bool) -> char {
        let (w, h) = image.size();
        let x = if right { w * 3 / 4 } else { w / 4 };
        let y = if bottom { h * 3 / 4 } else { h / 4 };
        let at = ((y * w + x) * 4) as usize;
        let bgra = image.upload(|px| Ok::<_, ()>(px.to_vec()));
        let bgra = bgra.expect("copy").expect("pixels");
        match bgra[at..at + 3]
            .iter()
            .map(|v| *v > 128)
            .collect::<Vec<_>>()[..]
        {
            [false, false, true] => 'R',
            [false, true, false] => 'G',
            [true, false, false] => 'B',
            [true, true, true] => 'W',
            _ => '?',
        }
    }

    /// 轉正後四個角的顏色：左上、右上、左下、右下。
    fn corners(image: &PhotoImage) -> String {
        [(false, false), (true, false), (false, true), (true, true)]
            .map(|(right, bottom)| corner(image, right, bottom))
            .iter()
            .collect()
    }

    #[test]
    fn all_eight_exif_orientations_come_out_upright() {
        let decoder = PhotoDecoder::new().expect("wic");
        for (orientation, expected) in [
            (1, "RGBW"),
            (2, "GRWB"),
            (3, "WBGR"),
            (4, "BWRG"),
            (5, "RBGW"),
            (6, "BRWG"),
            (7, "WGBR"),
            (8, "GWRB"),
        ] {
            let bytes = with_exif(QUADRANTS, orientation, "2024:05:03 10:20:30", false);
            let file = Temp::new(&format!("o{orientation}.jpg"), &bytes);
            let turned = orientation >= 5;
            let size = if turned { (32, 48) } else { (48, 32) };
            let photo = decoder.decode(&file.0, size).expect("decode");
            assert_eq!(photo.image.size(), size, "{orientation}");
            assert_eq!(corners(&photo.image), expected, "{orientation}");
            assert_eq!(photo.date, Some((2024, 5, 3)));
        }
    }

    #[test]
    fn photos_are_cropped_to_the_cell_and_never_enlarged() {
        let decoder = PhotoDecoder::new().expect("wic");
        let file = Temp::new("crop.jpg", QUADRANTS);
        let half = decoder.decode(&file.0, (16, 16)).expect("decode").image;
        assert_eq!(half.size(), (16, 16));
        let large = decoder
            .decode(&file.0, (4_000, 4_000))
            .expect("decode")
            .image;
        assert_eq!(large.size(), (32, 32));
        let opaque = large.upload(|px| Ok::<_, ()>(px.chunks_exact(4).all(|px| px[3] == 255)));
        assert_eq!(opaque, Ok(Some(true)));
        // 副檔名與內容不符時看內容
        let renamed = Temp::new("renamed.png", QUADRANTS);
        assert!(decoder.decode(&renamed.0, (16, 16)).is_ok());
        for (name, bytes) in [("zero.jpg", &[][..]), ("text.jpg", b"not a picture")] {
            let bad = Temp::new(name, bytes);
            assert_eq!(
                decoder.decode(&bad.0, (16, 16)).err(),
                Some(PhotoError::Format)
            );
        }
        let missing = std::path::Path::new("Z:/no/such/photo.jpg");
        assert_eq!(
            decoder.decode(missing, (16, 16)).err(),
            Some(PhotoError::Open)
        );
    }

    /// 全黑的 1 位元 BMP（不能縮小解碼的格式）。
    fn plain_bmp(side: u32) -> Vec<u8> {
        let length = side.div_ceil(32) * 4 * side;
        let mut bytes = b"BM".to_vec();
        for v in [
            62 + length,
            0,
            62,
            40,
            side,
            side,
            0x0001_0001,
            0,
            length,
            0,
            0,
            2,
            0,
        ] {
            bytes.extend(v.to_le_bytes());
        }
        bytes.extend([0, 0, 0, 0, 255, 255, 255, 0]);
        bytes.resize(62 + length as usize, 0);
        bytes
    }

    /// 改寫 JPEG 檔頭（SOF）宣告的尺寸。
    fn jpeg_claiming(jpeg: &[u8], width: u16, height: u16) -> Vec<u8> {
        let mut bytes = jpeg.to_vec();
        let sof = bytes
            .windows(2)
            .position(|w| w[0] == 0xFF && (0xC0..=0xC2).contains(&w[1]))
            .expect("sof");
        bytes[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
        bytes[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
        bytes
    }

    #[test]
    fn huge_pictures_are_refused_unless_the_codec_can_shrink_them() {
        let decoder = PhotoDecoder::new().expect("wic");
        let cell = (672, 672);
        // 1 億像素：BMP 只能整張展開；JPEG 直接以 1/8 解碼
        let bmp = Temp::new("huge.bmp", &plain_bmp(10_000));
        assert_eq!(
            decoder.decode(&bmp.0, cell).err(),
            Some(PhotoError::TooLarge)
        );
        let fine = Temp::new("fine.bmp", &plain_bmp(7_000));
        assert!(decoder.decode(&fine.0, cell).is_ok());
        let jpeg = Temp::new("huge.jpg", &jpeg_claiming(QUADRANTS, 10_000, 10_000));
        assert_ne!(
            decoder.decode(&jpeg.0, cell).err(),
            Some(PhotoError::TooLarge)
        );
        // 漸進式 JPEG 縮小解碼省不到記憶體
        let small = Temp::new("small.jpg", PROGRESSIVE);
        assert!(decoder.decode(&small.0, cell).is_ok());
        let claimed = jpeg_claiming(PROGRESSIVE, 10_000, 10_000);
        let progressive = Temp::new("progressive.jpg", &claimed);
        assert_eq!(
            decoder.decode(&progressive.0, cell).err(),
            Some(PhotoError::TooLarge)
        );
        // 2.6 億像素：任何格式都不讀
        let larger = Temp::new("larger.jpg", &jpeg_claiming(QUADRANTS, 16_000, 16_000));
        assert_eq!(
            decoder.decode(&larger.0, cell).err(),
            Some(PhotoError::TooLarge)
        );
    }

    #[test]
    fn a_photo_that_moved_to_the_cloud_is_not_opened() {
        let decoder = PhotoDecoder::new().expect("wic");
        let file = Temp::new("cloud.jpg", QUADRANTS);
        assert!(decoder.decode(&file.0, (16, 16)).is_ok());
        let done = std::process::Command::new("attrib")
            .arg("+O")
            .arg(&file.0)
            .status()
            .expect("attrib");
        assert!(done.success());
        assert_eq!(
            decoder.decode(&file.0, (16, 16)).err(),
            Some(PhotoError::NotLocal)
        );
    }

    #[test]
    fn a_photo_that_became_a_link_is_not_followed() {
        let decoder = PhotoDecoder::new().expect("wic");
        let target = std::env::temp_dir().join(format!("deskkit-link-{}", std::process::id()));
        std::fs::create_dir_all(&target).expect("folder");
        // 建立檔案捷徑需要系統管理員權限；資料夾捷徑不用，檢查的是同一個屬性
        let link = Temp(target.with_extension("jpg"));
        let _ = std::fs::remove_dir(&link.0);
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([&link.0, &target])
            .output()
            .expect("mklink");
        assert!(made.status.success());
        let result = decoder.decode(&link.0, (16, 16)).err();
        let _ = std::fs::remove_dir(&link.0);
        let _ = std::fs::remove_dir(&target);
        assert_eq!(result, Some(PhotoError::Link));
    }

    #[test]
    fn a_photo_cannot_be_swapped_while_it_is_read() {
        let file = Temp::new("held.jpg", QUADRANTS);
        let moved = file.0.with_extension("moved");
        let guard = ensure_local(&file.0).expect("local");
        assert!(std::fs::rename(&file.0, &moved).is_err());
        assert!(read_head(&file.0).is_ok());
        drop(guard);
        std::fs::rename(&file.0, &moved).expect("rename");
        std::fs::rename(&moved, &file.0).expect("rename");
    }

    #[test]
    fn plans_stay_inside_the_picture() {
        for source in [(1, 1), (3, 5_000), (16_384, 7), (4_000, 3_000), (641, 479)] {
            for target in [(1, 1), (72, 160), (1_536, 1_008), (9_000, 100)] {
                for orientation in 1..=8 {
                    let plan = Plan::new(source, orientation, target);
                    let [x, y, w, h] = plan.crop;
                    assert!(w >= 1 && h >= 1 && w.max(h) <= MAX_PHOTO_SIDE, "{plan:?}");
                    assert!(x + w <= plan.scaled.0 && y + h <= plan.scaled.1, "{plan:?}");
                }
            }
        }
    }

    #[test]
    fn days_become_calendar_dates() {
        assert_eq!(civil_date(0), Some((1970, 1, 1)));
        assert_eq!(civil_date(19_846), Some((2024, 5, 3)));
        assert_eq!(civil_date(11_016), Some((2000, 2, 29)));
    }
}
