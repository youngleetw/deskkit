//! 社群小工具預覽圖的 PNG 解碼。
//!
//! 圖片來自網路，所以不交給系統的圖片解碼器：這裡只認得倉庫的產生器輸出的那一種 PNG（8 位元、RGB 或
//! RGBA、不交錯），而且呼叫端要先說出可以接受的大小。其他任何格式一律拒絕，不嘗試修補。

#![forbid(unsafe_code)]

use thiserror::Error;

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// 預覽圖不能使用的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PreviewError {
    /// 不是 PNG、已損毀，或內容比檔頭宣告的多或少
    #[error("the preview is not a valid PNG")]
    Damaged,
    /// 產生器不會輸出的 PNG 種類
    #[error("the preview uses an unsupported PNG format")]
    Unsupported,
    /// 大小不在允許的清單內
    #[error("the preview is {0}x{1} pixels, which is not an accepted size")]
    Size(u32, u32),
}

/// 解碼後的圖片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewImage {
    /// 寬（像素）
    pub width: u32,
    /// 高（像素）
    pub height: u32,
    /// 緊密排列的預乘 BGRA
    pub bgra: Vec<u8>,
}

/// 檔頭：寬、高與每個像素的位元組數。
struct Header {
    width: u32,
    height: u32,
    channels: usize,
}

/// 依序讀出一個區塊 `(種類, 內容)`，並核對 CRC。
fn next_chunk<'a>(rest: &mut &'a [u8]) -> Result<([u8; 4], &'a [u8]), PreviewError> {
    let word = |bytes: &[u8]| -> Result<u32, PreviewError> {
        bytes
            .try_into()
            .map(u32::from_be_bytes)
            .map_err(|_| PreviewError::Damaged)
    };
    let (head, tail) = rest.split_at_checked(8).ok_or(PreviewError::Damaged)?;
    let len = usize::try_from(word(&head[..4])?).map_err(|_| PreviewError::Damaged)?;
    let (data, tail) = tail.split_at_checked(len).ok_or(PreviewError::Damaged)?;
    let (crc, tail) = tail.split_at_checked(4).ok_or(PreviewError::Damaged)?;
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&head[4..]);
    hasher.update(data);
    if hasher.finalize() != word(crc)? {
        return Err(PreviewError::Damaged);
    }
    *rest = tail;
    let kind = head[4..].try_into().map_err(|_| PreviewError::Damaged)?;
    Ok((kind, data))
}

fn read_header(data: &[u8], accepted: &[(u32, u32)]) -> Result<Header, PreviewError> {
    let data: &[u8; 13] = data.try_into().map_err(|_| PreviewError::Damaged)?;
    let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    if !accepted.contains(&(width, height)) {
        return Err(PreviewError::Size(width, height));
    }
    let channels = match data[8..] {
        [8, 2, 0, 0, 0] => 3,
        [8, 6, 0, 0, 0] => 4,
        _ => return Err(PreviewError::Unsupported),
    };
    Ok(Header {
        width,
        height,
        channels,
    })
}

/// 解碼；寬高必須是 `accepted` 其中之一（在解壓縮任何像素之前檢查）。
///
/// # Errors
/// 不是 PNG、格式不收、大小不對或內容損毀時回傳 [`PreviewError`]。
pub fn decode(bytes: &[u8], accepted: &[(u32, u32)]) -> Result<PreviewImage, PreviewError> {
    let mut rest = bytes
        .strip_prefix(&SIGNATURE)
        .ok_or(PreviewError::Damaged)?;
    let (kind, data) = next_chunk(&mut rest)?;
    if &kind != b"IHDR" {
        return Err(PreviewError::Damaged);
    }
    let header = read_header(data, accepted)?;
    let mut packed = Vec::new();
    loop {
        let (kind, data) = next_chunk(&mut rest)?;
        match &kind {
            b"IDAT" => packed.extend_from_slice(data),
            b"IEND" => break,
            // 大寫開頭代表「看不懂就不能正確顯示」
            [first, ..] if first.is_ascii_uppercase() => return Err(PreviewError::Unsupported),
            _ => {}
        }
    }
    let (width, height) = (header.width as usize, header.height as usize);
    let stride = width * header.channels;
    let expected = (stride + 1) * height;
    let mut raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&packed, expected)
        .map_err(|_| PreviewError::Damaged)?;
    if raw.len() != expected {
        return Err(PreviewError::Damaged);
    }
    unfilter(&mut raw, stride, header.channels)?;
    let mut bgra = Vec::with_capacity(width * height * 4);
    for row in raw.chunks_exact(stride + 1) {
        for pixel in row[1..].chunks_exact(header.channels) {
            let alpha = pixel.get(3).copied().unwrap_or(255);
            bgra.extend([
                premultiply(pixel[2], alpha),
                premultiply(pixel[1], alpha),
                premultiply(pixel[0], alpha),
                alpha,
            ]);
        }
    }
    Ok(PreviewImage {
        width: header.width,
        height: header.height,
        bgra,
    })
}

fn premultiply(value: u8, alpha: u8) -> u8 {
    let product = u16::from(value) * u16::from(alpha);
    u8::try_from((product + 127) / 255).unwrap_or(u8::MAX)
}

/// 還原每一列的濾波（PNG 規格 9.2）；每列第一個位元組是濾波種類。
fn unfilter(raw: &mut [u8], stride: usize, channels: usize) -> Result<(), PreviewError> {
    let mut above = vec![0_u8; stride];
    for row in raw.chunks_exact_mut(stride + 1) {
        let (kind, line) = row.split_at_mut(1);
        for i in 0..stride {
            let left = if i >= channels { line[i - channels] } else { 0 };
            let corner = if i >= channels {
                above[i - channels]
            } else {
                0
            };
            let up = above[i];
            let guess = match kind[0] {
                0 => 0,
                1 => left,
                2 => up,
                3 => left.midpoint(up),
                4 => paeth(left, up, corner),
                _ => return Err(PreviewError::Damaged),
            };
            line[i] = line[i].wrapping_add(guess);
        }
        above.copy_from_slice(line);
    }
    Ok(())
}

fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let (a, b, c) = (i16::from(left), i16::from(up), i16::from(corner));
    let estimate = a + b - c;
    let (da, db, dc) = (
        (estimate - a).abs(),
        (estimate - b).abs(),
        (estimate - c).abs(),
    );
    if da <= db && da <= dc {
        left
    } else if db <= dc {
        up
    } else {
        corner
    }
}

/// 只供測試：以指定的濾波種類寫出 PNG。
#[cfg(test)]
pub(crate) mod testing {
    use super::{SIGNATURE, paeth};

    fn chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
        out.extend(u32::try_from(data.len()).unwrap().to_be_bytes());
        out.extend(kind);
        out.extend(data);
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&kind);
        hasher.update(data);
        out.extend(hasher.finalize().to_be_bytes());
    }

    /// `rgba` 為緊密排列的直接（未預乘）RGBA。
    pub fn encode(width: u32, height: u32, rgba: &[u8], filter: u8) -> Vec<u8> {
        let stride = width as usize * 4;
        let mut raw = Vec::new();
        for (y, line) in rgba.chunks_exact(stride).enumerate() {
            raw.push(filter);
            for i in 0..stride {
                let left = if i >= 4 { line[i - 4] } else { 0 };
                let up = if y > 0 { rgba[(y - 1) * stride + i] } else { 0 };
                let corner = if y > 0 && i >= 4 {
                    rgba[(y - 1) * stride + i - 4]
                } else {
                    0
                };
                let guess = match filter {
                    1 => left,
                    2 => up,
                    3 => left.midpoint(up),
                    4 => paeth(left, up, corner),
                    _ => 0,
                };
                raw.push(line[i].wrapping_sub(guess));
            }
        }
        let mut header = Vec::new();
        header.extend(width.to_be_bytes());
        header.extend(height.to_be_bytes());
        header.extend([8, 6, 0, 0, 0]);
        let mut out = SIGNATURE.to_vec();
        chunk(&mut out, *b"IHDR", &header);
        chunk(&mut out, *b"gAMA", &45_455_u32.to_be_bytes());
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
        let (first, second) = packed.split_at(packed.len() / 2);
        chunk(&mut out, *b"IDAT", first);
        chunk(&mut out, *b"IDAT", second);
        chunk(&mut out, *b"IEND", &[]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testing::encode;
    use super::*;

    fn picture(width: u32, height: u32) -> Vec<u8> {
        (0..width * height)
            .flat_map(|i| {
                [
                    (i * 7).to_le_bytes()[0],
                    (i * 31).to_le_bytes()[0],
                    (i * 3).to_le_bytes()[0],
                    if i % 5 == 0 { 0 } else { 255 },
                ]
            })
            .collect()
    }

    #[test]
    fn every_filter_decodes_to_the_same_premultiplied_pixels() {
        let rgba = picture(13, 9);
        let expected: Vec<u8> = rgba
            .chunks_exact(4)
            .flat_map(|p| {
                if p[3] == 0 {
                    [0; 4]
                } else {
                    [p[2], p[1], p[0], 255]
                }
            })
            .collect();
        for filter in 0..=4 {
            let image = decode(&encode(13, 9, &rgba, filter), &[(13, 9)]).unwrap();
            assert_eq!((image.width, image.height), (13, 9));
            assert_eq!(image.bgra, expected, "filter {filter}");
        }
        assert_eq!(premultiply(200, 128), 100);
    }

    #[test]
    fn the_size_is_checked_before_any_pixel_is_unpacked() {
        let png = encode(13, 9, &picture(13, 9), 0);
        assert_eq!(
            decode(&png, &[(12, 9), (13, 10)]),
            Err(PreviewError::Size(13, 9))
        );
    }

    #[test]
    fn damaged_truncated_and_foreign_images_are_refused() {
        let png = encode(13, 9, &picture(13, 9), 4);
        for cut in [0, 7, 20, png.len() / 2, png.len() - 1] {
            assert!(decode(&png[..cut], &[(13, 9)]).is_err(), "cut at {cut}");
        }
        for at in [0, 17, 30, 60, png.len() - 6] {
            let mut changed = png.clone();
            changed[at] ^= 0x11;
            assert!(decode(&changed, &[(13, 9)]).is_err(), "byte {at}");
        }
        assert!(decode(b"GIF89a", &[(13, 9)]).is_err());
        // 檔頭說 13×9，內容卻是比較大的圖：不得多解出任何東西
        let big = encode(13, 90, &picture(13, 90), 0);
        let mut lying = png[..33].to_vec();
        lying.extend(&big[33..]);
        assert_eq!(decode(&lying, &[(13, 9)]), Err(PreviewError::Damaged));
    }
}
