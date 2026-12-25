//! 宿主附加在設定字串末尾的狀態：`v1;狀態;第幾張;總數;暫停;日期;略過數`。

/// 狀態的設定鍵。
pub const STATE_KEY: &str = "album_state";

/// 相簿目前的情況。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// 還沒選資料夾
    None,
    /// 讀取中
    Scanning,
    /// 讀取超過 10 秒
    ScanningLong,
    /// 有照片
    Ok,
    /// 資料夾裡沒有照片
    Empty,
    /// 找不到資料夾
    Missing,
    /// 沒有讀取權限
    Denied,
    /// 照片都無法解碼
    Unreadable,
    /// 照片都只在雲端，不在這台電腦上
    Cloud,
}

/// 宿主送來的狀態。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumState {
    pub phase: Phase,
    /// 可播放的照片數
    pub total: usize,
    pub paused: bool,
    /// 第一格照片的日期（已排好給人看的字）
    pub date: Option<String>,
}

impl AlbumState {
    /// 解析；版本或格式不認得時回傳 `None`。
    pub fn parse(value: &str) -> Option<Self> {
        let mut parts = value.split(';').map(str::trim);
        if parts.next() != Some("v1") {
            return None;
        }
        let phase = match parts.next()? {
            "none" => Phase::None,
            "scanning" => Phase::Scanning,
            "scanning_long" => Phase::ScanningLong,
            "ok" => Phase::Ok,
            "empty" => Phase::Empty,
            "missing" => Phase::Missing,
            "denied" => Phase::Denied,
            "unreadable" => Phase::Unreadable,
            "cloud" => Phase::Cloud,
            _ => return None,
        };
        let _index = parts.next()?;
        Some(Self {
            phase,
            total: parts.next()?.parse().ok()?,
            paused: parts.next()? == "1",
            date: parts.next().and_then(date_text),
        })
    }

    /// 有照片可以畫：正常播放，或資料夾不見了但記憶體裡還有照片。
    pub fn shows_photos(&self) -> bool {
        self.phase == Phase::Ok || (self.phase == Phase::Missing && self.total > 0)
    }
}

/// `2024-05-03` 寫成「2024 年 5 月 3 日」。
fn date_text(value: &str) -> Option<String> {
    let mut parts = value.split('-').map(str::parse::<u16>);
    let mut next = || parts.next()?.ok();
    let (year, month, day) = (next()?, next()?, next()?);
    Some(format!("{year} 年 {month} 月 {day} 日"))
}
