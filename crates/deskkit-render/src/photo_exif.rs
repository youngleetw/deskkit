//! 只讀檔頭的 JPEG EXIF：拍攝日期與方向。
//!
//! 依日期排序時要看幾千個檔案，只需要前面幾十 KB；格式不對就當作沒有資料，不會讀出界。

#![forbid(unsafe_code)]

/// 讀檔頭時最多需要的長度（位元組）。
pub const EXIF_HEAD_BYTES: usize = 64 * 1024;

/// 年、月、日。
pub type PhotoDate = (u16, u8, u8);

/// 檔頭內的拍攝資料。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExifInfo {
    /// EXIF 方向（1–8）
    pub orientation: Option<u8>,
    /// 拍攝日期
    pub date: Option<PhotoDate>,
    /// 拍攝時刻（當天的秒數），排序用
    pub seconds: u32,
}

/// 解析 JPEG 檔頭；不是 JPEG 或沒有 EXIF 時欄位都是空的。
#[must_use]
pub fn read_exif(head: &[u8]) -> ExifInfo {
    exif_segment(head).map_or_else(ExifInfo::default, |tiff| {
        Tiff::read(tiff).unwrap_or_default()
    })
}

/// APP1 EXIF 段的 TIFF 內容。
fn exif_segment(head: &[u8]) -> Option<&[u8]> {
    if head.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut at = 2;
    loop {
        let marker = *head.get(at + 1)?;
        if *head.get(at)? != 0xFF {
            return None;
        }
        if marker == 0xFF {
            // 填充位元組
            at += 1;
            continue;
        }
        // 影像資料開始：之後不會再有檔頭段落
        if matches!(marker, 0xDA | 0xD9) {
            return None;
        }
        let len = usize::from(u16::from_be_bytes([*head.get(at + 2)?, *head.get(at + 3)?]));
        let start = at + 4;
        let end = at + 2 + len.max(2);
        if marker == 0xE1 {
            // 段落可能比讀進來的檔頭長：能看多少算多少
            let body = head.get(start..end.min(head.len()))?;
            if let Some(tiff) = body.strip_prefix(b"Exif\0\0") {
                return Some(tiff);
            }
        }
        at = end;
    }
}

struct Tiff<'a> {
    data: &'a [u8],
    big: bool,
}

impl Tiff<'_> {
    fn read(data: &[u8]) -> Option<ExifInfo> {
        let big = match data.get(..4)? {
            [b'I', b'I', 42, 0] => false,
            [b'M', b'M', 0, 42] => true,
            _ => return None,
        };
        let tiff = Tiff { data, big };
        let first = tiff.u32(4)?;
        let mut info = ExifInfo::default();
        if let Some(at) = tiff.entry(first, 0x0112) {
            info.orientation = tiff
                .u16(at + 8)
                .and_then(|v| u8::try_from(v).ok())
                .filter(|v| (1..=8).contains(v));
        }
        let sub = tiff.entry(first, 0x8769).and_then(|at| tiff.u32(at + 8));
        // 拍攝時間、數位化時間，再不行用檔案記錄的時間
        let taken = [(sub, 0x9003), (sub, 0x9004), (Some(first), 0x0132)]
            .into_iter()
            .find_map(|(dir, tag)| tiff.date(tiff.entry(dir?, tag)?));
        if let Some((date, seconds)) = taken {
            info.date = Some(date);
            info.seconds = seconds;
        }
        Some(info)
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let bytes = [*self.data.get(at)?, *self.data.get(at + 1)?];
        Some(if self.big {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        })
    }

    fn u32(&self, at: usize) -> Option<usize> {
        let bytes: [u8; 4] = self.data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        let value = if self.big {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        };
        usize::try_from(value).ok()
    }

    /// 目錄 `dir` 內標籤 `tag` 的項目位置。
    fn entry(&self, dir: usize, tag: u16) -> Option<usize> {
        let count = usize::from(self.u16(dir)?).min(512);
        (0..count)
            .filter_map(|i| dir.checked_add(2 + i * 12))
            .find(|at| self.u16(*at) == Some(tag))
    }

    /// `YYYY:MM:DD HH:MM:SS`。
    fn date(&self, entry: usize) -> Option<(PhotoDate, u32)> {
        let at = self.u32(entry + 8)?;
        let text = std::str::from_utf8(self.data.get(at..at.checked_add(19)?)?).ok()?;
        let part = |from: usize, to: usize| text.get(from..to)?.parse::<u16>().ok();
        let date = valid_date(part(0, 4)?, part(5, 7)?, part(8, 10)?)?;
        let clock = |from: usize| u32::from(part(from, from + 2).unwrap_or(0));
        Some((date, clock(11) * 3_600 + clock(14) * 60 + clock(17)))
    }
}

fn valid_date(year: u16, month: u16, day: u16) -> Option<PhotoDate> {
    // 沒設定時間的相機寫 0000:00:00
    ((1800..=9999).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day))
        .then_some(())?;
    Some((year, u8::try_from(month).ok()?, u8::try_from(day).ok()?))
}

/// 測試用：在 JPEG 開頭插入 EXIF 段。
#[cfg(test)]
pub(crate) fn with_exif(jpeg: &[u8], orientation: u16, date: &str, big: bool) -> Vec<u8> {
    let u16b = |v: u16| {
        if big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let u32b = |v: u32| {
        if big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let mut tiff = Vec::new();
    tiff.extend_from_slice(if big { b"MM" } else { b"II" });
    tiff.extend_from_slice(&u16b(42));
    tiff.extend_from_slice(&u32b(8));
    let entry = |tag: u16, kind: u16, count: u32, value: [u8; 4]| {
        let mut e = Vec::new();
        e.extend_from_slice(&u16b(tag));
        e.extend_from_slice(&u16b(kind));
        e.extend_from_slice(&u32b(count));
        e.extend_from_slice(&value);
        e
    };
    let [a, b] = u16b(orientation);
    // 第一個目錄：8 + 2 + 24 + 4 = 38，拍攝目錄接在後面，日期在 38 + 18 = 56
    tiff.extend_from_slice(&u16b(2));
    tiff.extend(entry(0x0112, 3, 1, [a, b, 0, 0]));
    tiff.extend(entry(0x8769, 4, 1, u32b(38)));
    tiff.extend_from_slice(&u32b(0));
    tiff.extend_from_slice(&u16b(1));
    tiff.extend(entry(0x9003, 2, 20, u32b(56)));
    tiff.extend_from_slice(&u32b(0));
    tiff.extend_from_slice(date.as_bytes());
    tiff.push(0);
    let len = u16::try_from(tiff.len() + 8).unwrap_or(u16::MAX);
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend(tiff);
    out.extend_from_slice(&jpeg[2..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BARE: [u8; 4] = [0xFF, 0xD8, 0xFF, 0xD9];

    #[test]
    fn date_and_orientation_in_both_byte_orders() {
        for big in [false, true] {
            let info = read_exif(&with_exif(&BARE, 6, "2024:05:03 01:02:03", big));
            assert_eq!(info.orientation, Some(6));
            assert_eq!(info.date, Some((2024, 5, 3)));
            assert_eq!(info.seconds, 3_723);
        }
        let blank = read_exif(&with_exif(&BARE, 9, "0000:00:00 00:00:00", false));
        assert_eq!(blank, ExifInfo::default());
    }

    #[test]
    fn damaged_headers_never_read_out_of_bounds() {
        let good = with_exif(&BARE, 3, "2024:05:03 01:02:03", false);
        for cut in 0..good.len() {
            let _ = read_exif(&good[..cut]);
        }
        for at in 0..good.len() {
            for value in [0, 0x7F, 0xFF] {
                let mut bad = good.clone();
                bad[at] = value;
                let _ = read_exif(&bad);
            }
        }
        assert_eq!(read_exif(b"\x89PNG"), ExifInfo::default());
    }
}
