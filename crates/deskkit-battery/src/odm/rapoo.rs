//! 雷柏：多數滑鼠每 3 秒主動送出狀態，鍵盤也是，全部只聽不問；少數舊型號要查詢。
//!
//! 公開專案記載反覆以控制管道讀取輸入報告會讓同系列滑鼠卡死，因此主動送出狀態的型號
//! 一律經由 [`ListenOnly`] 讀取：不寫輸出、不碰 feature、不用控制管道讀取，收不到也不改用查詢。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::{Style as Odm, level, listen, public, seen};
use crate::engine::Access;
use crate::link::{
    Link, LinkError, LinkResult, ListenOnly, byte, drain, latest, wait_for, word_le,
};
use crate::reading::{Reading, State};
use crate::registry::{By, Entry, Place, Scene, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 報告 BB，7 位元組
    Heartbeat,
    /// 報告 07；`checked` 時封包必須寫著這個型號的有線產品 ID
    Push {
        checked: bool,
        wired: u16,
    },
    /// `target` 是查詢的對象：滑鼠本身或接收器後面的滑鼠
    Query {
        target: u8,
    },
    /// 星閃接收器的 A0 查詢
    NearLink,
    /// VT3SE：以 feature 查詢，由另一個集合回覆
    Vt3Se,
    V700,
    A83,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Query { .. } | Self::NearLink => Access::Converse,
            Self::Vt3Se => Access::ReadAndFeature,
            _ => Access::Standby,
        }
    }
}

/// 第二代的心跳約 3 秒。
const HEARTBEAT_MS: u64 = 3_500;
/// 報告 BB 首次聆聽的時間；少於 4 秒會剛好漏掉。
const FIRST_LISTEN_MS: u64 = 5_000;

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    match style {
        Style::Query { target } => return query(link, target, scene.last),
        Style::NearLink => return near_link(link),
        Style::Vt3Se => return vt3_se(link),
        _ => {}
    }
    // 從這裡開始什麼都送不出去
    let link = &mut ListenOnly(link);
    match style {
        Style::Heartbeat => heartbeats(link, scene),
        Style::Push { checked, wired } => {
            let by_cable = scene.entry.by == By::Cable;
            listen(link, scene, HEARTBEAT_MS, |r| {
                let expected = checked.then_some(wired);
                push(r, scene.entry.product, expected)
                    // 滑鼠底部的開關關閉時，有線會回報充電中 1%，是假的
                    .filter(|(_, percent)| !by_cable || *percent != 1)
                    .map(|(stage, percent)| level(percent, Some(stage != 1)))
            })
        }
        Style::V700 => listen(link, scene, HEARTBEAT_MS, |r| {
            let [
                0xBD,
                0x01,
                _,
                _,
                _,
                _,
                _,
                stage @ (1 | 2),
                percent @ 0..=100,
                ..,
            ] = *r
            else {
                return None;
            };
            Some(level(percent, Some(stage == 2)))
        }),
        Style::A83 => listen(link, scene, HEARTBEAT_MS, |r| {
            let (stage, percent) = (byte(r, 11)? >> 6, byte(r, 9)?);
            (r.starts_with(&[0xBA, 0x01]) && stage != 0 && percent <= 100)
                .then(|| level(percent, Some(stage != 1)))
        }),
        Style::Query { .. } | Style::NearLink | Style::Vt3Se => Ok(State::Silent),
    }
}

/// 報告 BB：收到最新一份可用的為止。只收到不能採用的報告時照實說明，不當成沒有訊號。
fn heartbeats(link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let mut heard = false;
    let mut accept = |r: &[u8]| {
        heard = true;
        heartbeat(r)
    };
    let mut state = latest(link, &mut accept)?;
    if state.is_none() && scene.fresh {
        state = wait_for(link, FIRST_LISTEN_MS, &mut accept)?;
    }
    let nothing = if heard {
        State::Discarded
    } else {
        State::Silent
    };
    Ok(state.unwrap_or(nothing))
}

fn heartbeat(r: &[u8]) -> Option<State> {
    let [0xBB, 0xB0, _, dpi_low, dpi_high, stage, percent, ..] = *r else {
        return None;
    };
    let reading = match (stage, percent) {
        // DPI、狀態與電量全為 0：睡眠通知
        (0, 0) if (dpi_low, dpi_high) == (0, 0) => return Some(State::Away),
        (1 | 2, 0..=100) => Reading::percent(percent).charging(Some(stage == 2)),
        // 充電中，但還不知道電量
        (2, 0x7F) => Reading::unknown_level(Some(true)),
        _ => return None,
    };
    Some(State::Level(reading))
}

/// 第二代滑鼠的狀態（1 放電、2 充電、3 已滿）與百分比；內容不合理時整份丟棄。
fn push(r: &[u8], product: u16, wired: Option<u16>) -> Option<(u8, u8)> {
    // 較短的格式只有這些產品有
    let known_length = match r.len() {
        13 => matches!(product, 0x1214 | 0x1417 | 0x1423 | 0x4616),
        16 => product == 0x1414,
        _ => true,
    };
    let shifted = byte(r, 1)? == 0xB0;
    let other_mouse = wired.is_some_and(|wired| shifted || word_le(r, 13) != Some(wired));
    if byte(r, 0)? != 0x07 || !known_length || other_mouse {
        return None;
    }
    let at = 7 + usize::from(shifted);
    // 狀態 0 出現在剛喚醒時，電量不可信
    let (stage, percent) = (byte(r, at)?, byte(r, at + 1)?);
    (matches!(stage, 1..=3) && percent <= 100).then_some((stage, percent))
}

fn near_link(link: &mut dyn Link) -> LinkResult<State> {
    let answer = crate::link::ask(link, &[0xA0, 0x02], 1_000, |r| {
        let percent = byte(r, 22)?;
        let ours = r.starts_with(&[0xA1, 0x02]) && r.get(20..22)? == [0x02, 0x25];
        (ours && (1..=100).contains(&percent)).then(|| level(percent, None))
    })?;
    Ok(answer.unwrap_or(State::Silent))
}

/// 沒有已知的充電欄位；0% 視為未知。
fn vt3_se(link: &mut dyn Link) -> LinkResult<State> {
    const ASK: [u8; 9] = [0x00, 0x80, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7E];
    drain(link)?;
    link.set_feature(&ASK)?;
    let answer = wait_for(link, 2_000, |r| match *r {
        [0x06, 0x56, percent @ 1..=100, ..] => Some(level(percent, None)),
        _ => None,
    })?;
    Ok(answer.unwrap_or(State::Silent))
}

/// 一次查詢的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Level(u8, bool),
    /// 一直說還沒好：滑鼠睡著了
    Asleep,
}

/// 回覆沒有指令回聲：首次讀數，或與上次相差太多時，要再問一次確認。
fn query(link: &mut dyn Link, target: u8, last: Option<u8>) -> LinkResult<State> {
    const TRUSTED_CHANGE: u8 = 10;
    let first = match query_once(link, target)? {
        Some(Answer::Level(percent, charging)) => (percent, charging),
        Some(Answer::Asleep) => return Ok(State::Away),
        None => return Ok(State::Silent),
    };
    if last.is_none_or(|last| last.abs_diff(first.0) > TRUSTED_CHANGE) {
        link.pause(200)?;
        match query_once(link, target)? {
            Some(Answer::Level(percent, charging)) if (percent, charging) == first => {}
            Some(Answer::Level(..)) => return Ok(State::Muddled),
            _ => return Ok(State::Silent),
        }
    }
    Ok(level(first.0, Some(first.1)))
}

/// 唯一會送出的請求。第三個位元組是真正的指令：AA 為讀取電量，其他值會寫入設定或讀取記憶體，
/// 因此寫死在這裡，不接受參數。
const fn request(target: u8) -> [u8; 3] {
    [0xBA, target, 0xAA]
}

/// 控制管道的讀取次數壓到最低：還沒好時只再讀一次。
fn query_once(link: &mut dyn Link, target: u8) -> LinkResult<Option<Answer>> {
    drain(link)?;
    // 這一系列的命令集合會忽略以中斷管道送出的報告
    link.send_control(&request(target))?;
    link.pause(50)?;
    let mut waiting = false;
    for retry in [false, true] {
        if retry {
            link.pause(100)?;
        }
        match link.get_input(0xBA) {
            // Windows 取回的報告開頭可能沒有報告 ID
            Ok(report) => match *report.strip_prefix(&[0xBA]).unwrap_or(&report) {
                [1, stage @ (1 | 2), percent @ 1..=u8::MAX, ..] => {
                    return Ok(Some(Answer::Level(percent.min(100), stage == 2)));
                }
                [2, ..] => waiting = true,
                _ => return Ok(None),
            },
            Err(LinkError::Failed) => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    Ok(waiting.then_some(Answer::Asleep))
}

/// 韌體更新通道，不得開啟。
const FIRMWARE: &[u16] = &[0x000E, 0x0001];

/// 長度條件與組別。
#[derive(Clone, Copy)]
enum Shape {
    Jia,
    Yi,
    Bing,
    Ding,
    Wu,
    /// 戊組，但規格沒有限定 usage
    WuLoose,
}

pub fn entries() -> Vec<Entry> {
    use Shape::{Bing, Ding, Jia, Wu, WuLoose, Yi};
    /// 名稱、接收器與傳輸線的產品 ID、組別。
    type Pushing = (&'static str, u16, u16, Shape);
    const SECOND: &[Pushing] = &[
        ("VT0", 0x1410, 0x4610, Wu),
        ("VT0 Air MAX", 0x14A1, 0x46A1, Wu),
        ("VT0 MAX", 0x1420, 0x4620, Wu),
        ("VT0 MAX Master", 0x144A, 0x464A, Wu),
        ("VT2 Air MAX V2", 0x1B12, 0x4B12, Jia),
        ("VT2S Air MAX V2", 0x1B13, 0x4B13, Yi),
        ("VT3", 0x1412, 0x4612, Ding),
        ("VT3 Air MAX V2", 0x1B0C, 0x4B0C, Jia),
        ("VT3 MAX", 0x1417, 0x4617, Ding),
        ("VT3 MAX MASTER V2", 0x146D, 0x466D, Ding),
        ("VT3 MAX V2", 0x1B06, 0x4B06, Ding),
        ("VT3 Pro V2", 0x14A5, 0x46A5, Ding),
        ("VT3 V2", 0x1462, 0x4662, Ding),
        ("VT3S Air MAX V2", 0x1B0D, 0x4B0D, Jia),
        ("VT3S MAX V2", 0x1B07, 0x4B07, Wu),
        ("VT3S V2", 0x1464, 0x4664, Jia),
        ("VT4 Air MAX V2", 0x1B14, 0x4B14, Jia),
        ("VT4 V2", 0x145B, 0x465B, Bing),
        ("VT6 MAX", 0x1452, 0x4652, Jia),
        ("VT7 Air MAX V2", 0x1B0E, 0x4B0E, WuLoose),
        ("VT7 MAX", 0x1416, 0x4616, Wu),
        ("VT7 MAX Master V2", 0x1470, 0x4670, Wu),
        ("VT7 MAX V2", 0x1B05, 0x4B05, Wu),
        ("VT7 Pro V2", 0x14A7, 0x46A7, WuLoose),
        ("VT7 V2", 0x1460, 0x4660, Wu),
        ("VT7S Air MAX V2", 0x1B0F, 0x4B0F, Yi),
        ("VT7S MAX V2", 0x1B02, 0x4B02, WuLoose),
        ("VT7S Pro V2", 0x14A8, 0x46A8, WuLoose),
        ("VT7S V2", 0x1459, 0x4659, Jia),
        ("VT8 Air MAX V2", 0x1B15, 0x4B15, Jia),
        ("VT9 Air MAX V2", 0x1B10, 0x4B10, Jia),
        ("VT9 MAX", 0x1418, 0x4618, Wu),
        ("VT9 MAX Master V2", 0x1473, 0x4673, Wu),
        ("VT9 MAX V2", 0x1B08, 0x4B08, Wu),
        ("VT9 Pro V2", 0x14A9, 0x46A9, Wu),
        ("VT3S", 0x1411, 0x4611, Ding),
        ("VT9", 0x1414, 0x4614, Ding),
    ];
    /// 只出現在公開型號清單，沒有集合與長度紀錄。
    const LISTED_ONLY: &[(&str, u16, u16)] = &[
        ("VT1", 0x1415, 0x4615),
        ("VT1 MAX", 0x1444, 0x4644),
        ("VT2", 0x1422, 0x4622),
        ("VT2 MAX", 0x1423, 0x4623),
        ("VT3S MAX", 0x1421, 0x4621),
        ("VT3S Air MAX", 0x14A2, 0x46A2),
        ("VT6", 0x1451, 0x4651),
        ("VT7", 0x1413, 0x4613),
        ("VT1S V2", 0x146A, 0x466A),
        ("VT2 V2", 0x1468, 0x4668),
        ("VT2S V2", 0x145D, 0x465D),
        ("VT8 V2", 0x146C, 0x466C),
        ("VT9 V2", 0x1466, 0x4666),
        ("VT9S V2", 0x1453, 0x4653),
        ("VT3S Pro V2", 0x14A6, 0x46A6),
        ("VT9S Pro V2", 0x14AA, 0x46AA),
    ];
    /// 報告 07 較短的版本：名稱、產品 ID、有線產品 ID、長度。
    const SHORT: &[(&str, u16, u16, u16)] = &[
        ("VT1 Pro", 0x1214, 0x4414, 13),
        ("VT3 MAX", 0x1417, 0x4617, 13),
        ("VT2 MAX", 0x1423, 0x4623, 13),
        ("VT9", 0x1414, 0x4614, 16),
    ];
    /// 報告 BB：名稱、無線、有線（0 為沒有或不明）、格式是否有公開資料。沒有名稱的顯示產品字串。
    const BEATING: &[(&str, u16, u16, bool)] = &[
        ("VT9 Pro", 0x185A, 0, false),
        ("VT9 Air", 0x1200, 0x4400, true),
        ("VT9 Pro", 0x1205, 0x4405, false),
        ("VT9 Pro 4K", 0x1211, 0x4411, false),
        ("V30 Pro 4K", 0x1213, 0x4413, false),
        ("VT1 Pro", 0x1214, 0x4414, false),
        ("VT3 Pro", 0x1215, 0x4415, true),
        ("VT9 Pro 4K", 0x1227, 0x4427, false),
        ("VT1 Pro", 0x1230, 0x4430, false),
        ("VT3 Pro", 0x1231, 0x4431, false),
        ("VT1 Pro MAX", 0x1233, 0x4433, false),
        ("VT1 Pro MAX", 0x1235, 0x4435, false),
        ("VT3 Pro MAX", 0x1244, 0x4444, true),
        ("VT9 Pro 4K", 0x1601, 0, false),
        ("VT960 Pro", 0x1845, 0, false),
        ("VT9 Pro Mini", 0x1861, 0x4146, false),
        ("MT760", 0x1870, 0x4500, true),
        ("MT760 Mini", 0x1871, 0x4503, false),
        ("", 0x1844, 0, false),
        ("", 0x1846, 0, false),
        ("", 0x1847, 0, false),
        ("", 0x1849, 0, false),
        ("", 0x184B, 0, false),
        ("", 0x1851, 0, false),
    ];
    const RADIO: u8 = 0xA5;
    const CABLE: u8 = 0xFF;
    let usb = Spot::exact(0xFF00, 0x0002).over(crate::interface::Bus::Usb);
    let one = |name, product, by, kind, style, place| Entry {
        vendor: 0x24AE,
        product,
        brand: "雷柏",
        name,
        by,
        place,
        ..public(kind, Odm::Rapoo(style), usb)
    };
    let listening = |name, product, by, wired, shape| {
        let any = Some((9, 128));
        let short_or_long =
            Place::Prefer(usb.answer(0x07, exactly(19)), usb.answer(0x07, exactly(64)));
        let (checked, place) = match shape {
            Jia => {
                let spot = usb.answer(0x07, exactly(19)).out_len(19).feat_len(0);
                (true, Place::One(spot))
            }
            Yi => (false, Place::One(usb.answer(0x07, exactly(19)))),
            Bing | Wu => (false, Place::One(usb.answer(0x07, any))),
            Ding => (false, short_or_long),
            WuLoose => {
                let other = Spot::page(0xFF00)
                    .over(crate::interface::Bus::Usb)
                    .not(FIRMWARE)
                    .answer(0x07, any);
                (false, Place::Prefer(usb.answer(0x07, any), other))
            }
        };
        one(
            name,
            product,
            by,
            Mouse,
            Style::Push { checked, wired },
            place,
        )
    };
    let mut all = Vec::new();
    for (name, radio, cable, shape) in SECOND {
        all.push(listening(*name, *radio, By::Radio, *cable, *shape));
        all.push(listening(*name, *cable, By::Cable, *cable, *shape));
    }
    // 這一款的接收器與傳輸線屬於不同組
    all.push(listening(
        "VT9S Air MAX V2",
        0x1B11,
        By::Radio,
        0x4B11,
        Bing,
    ));
    all.push(listening("VT9S Air MAX V2", 0x4B11, By::Cable, 0x4B11, Jia));
    for (name, radio, cable) in LISTED_ONLY {
        for (product, by) in [(*radio, By::Radio), (*cable, By::Cable)] {
            all.push(listening(*name, product, by, *cable, Ding).held());
        }
    }
    for (name, product, wired, len) in SHORT {
        let style = Style::Push {
            checked: false,
            wired: *wired,
        };
        let place = Place::One(usb.answer(0x07, exactly(*len)));
        all.push(one(*name, *product, By::Radio, Mouse, style, place));
    }
    // 長度 10 的集合是另一種報告，沒有電量
    let seven = Place::One(usb.in_len(7));
    for (name, radio, cable, is_public) in BEATING {
        for (product, by) in [(*radio, By::Radio), (*cable, By::Cable)] {
            let entry = one(*name, product, by, Mouse, Style::Heartbeat, seven);
            if product != 0 {
                all.push(if *is_public { entry } else { entry.observed() });
            }
        }
    }
    all.push(
        one("VT9 Pro", 0x418A, By::Cable, Mouse, Style::Heartbeat, seven)
            .observed()
            .held(),
    );

    let v700 = Place::One(Spot::page(0xFF00).answer(0xBD, exactly(64)));
    all.push(one(
        "V700DIY",
        0x1924,
        By::Radio,
        Keyboard,
        Style::V700,
        v700,
    ));
    all.push(one(
        "V700DIY",
        0x4824,
        By::Cable,
        Keyboard,
        Style::V700,
        v700,
    ));
    let a83 = Spot::exact(0xFF00, 0x000E)
        .mi(2)
        .answer(0xBA, exactly(32))
        .out_len(32)
        .feat_len(0);
    let a83 = Place::One(a83);
    all.push(one(
        "aesco A83 Air",
        0x1914,
        By::Radio,
        Keyboard,
        Style::A83,
        a83,
    ));

    let command = Spot::exact(0xFF00, 0x000E).over(crate::interface::Bus::Usb);
    let page = |page, usage| Spot::exact(page, usage).over(crate::interface::Bus::Usb);
    let near_link = |len| {
        page(0xFFA0, 0x0002)
            .out(0xA0, exactly(len))
            .answer(0xA1, exactly(64))
    };
    let asking = |name, product, by, target, len| Entry {
        by,
        vendor: 0x24AE,
        product,
        brand: "雷柏",
        name,
        ..seen(
            Mouse,
            Odm::Rapoo(Style::Query { target }),
            command.both(0xBA, len),
        )
    };
    all.extend([
        asking("MT760", 0x1870, By::Radio, RADIO, Some((32, 65))).untested(),
        // 同一個產品有兩種韌體，由集合分辨，不得兩種都試
        asking("MT760 NL", 0x186A, By::Radio, 0xF7, exactly(64)).unless(page(0xFFA0, 0x0002)),
        asking("MT760 NL", 0x4510, By::Cable, CABLE, exactly(64)),
        asking("VT7 ULTRA NL", 0x186B, By::Radio, RADIO, exactly(64)),
    ]);
    let place = Place::Prefer(near_link(64), near_link(256));
    let style = Style::NearLink;
    all.push(one("MT760 NL", 0x186A, By::Radio, Mouse, style, place).observed());
    let place = Place::Pair(
        page(0xFF02, 0x0001).feat(0x00, exactly(9)),
        page(0xFF01, 0x0001).answer(0x06, Some((8, 64))),
    );
    for (name, product) in [
        ("", 0x1856),
        ("", 0x1869),
        ("VT9SE PLUS", 0x189E),
        ("VT3SE", 0x189F),
    ] {
        all.push(one(name, product, By::Radio, Mouse, Style::Vt3Se, place).observed());
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, interface, only, padded, read_as, read_entry, state};

    /// 規格範例：VT7S V2，74%，放電。
    #[test]
    fn second_generation_checks_the_paired_mouse() {
        let mut report = padded(&[0x07, 0, 0, 0, 0, 0, 0, 1, 0x4A], 19);
        report[13..15].copy_from_slice(&[0x59, 0x46]);
        let mut link = Script::new().queued(&report);
        let reading = only(read_as(0x24AE, 0x1459, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(74), Some(false)));
        // 別的滑鼠、別的報告、不合理的狀態與百分比都不採用
        for (at, value) in [(13, 0x60), (0, 0x08), (7, 0), (7, 4), (8, 101), (1, 0xB0)] {
            let mut bad = report.clone();
            bad[at] = value;
            let mut link = Script::new().queued(&bad);
            assert_eq!(state(read_as(0x24AE, 0x1459, &mut link)), State::Silent);
            assert_eq!(link.sent().len(), 0, "只聽不問");
        }
        let mut short = Script::new().queued(&report[..9]);
        assert_eq!(state(read_as(0x24AE, 0x1459, &mut short)), State::Silent);
    }

    /// 規格範例：64 位元組與 B0 排列。
    #[test]
    fn long_reports_and_the_shifted_layout() {
        let long = padded(&[0x07, 0x02, 0, 0, 0, 0, 0, 0x02, 0x5F], 64);
        let mut link = Script::new().queued(&long);
        let reading = only(read_as(0x24AE, 0x1410, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(95), Some(true)));

        let shifted = padded(&[0x07, 0xB0, 0, 0, 0, 0, 0, 0, 0x01, 0x50], 64);
        let mut link = Script::new().queued(&shifted);
        let reading = only(read_as(0x24AE, 0x1410, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(80), Some(false)));
    }

    #[test]
    fn no_data_is_not_zero_and_a_switched_off_mouse_is_not_one_percent() {
        let nothing = padded(&[0x07, 0, 0, 0, 0, 0, 0, 1, 0], 19);
        let mut link = Script::new().queued(&nothing);
        assert_eq!(state(read_as(0x24AE, 0x1B0F, &mut link)), State::Silent);
        let one = padded(&[0x07, 0, 0, 0, 0, 0, 0, 2, 1], 19);
        let mut cable = Script::new().queued(&one);
        assert_eq!(state(read_as(0x24AE, 0x4614, &mut cable)), State::Silent);
        let mut radio = Script::new().queued(&one);
        assert_eq!(only(read_as(0x24AE, 0x1414, &mut radio)).percent, Some(1));
    }

    /// 第二輪規格範例：16、13 與 19 位元組；較短的格式只有列出的產品有。
    #[test]
    fn short_reports_belong_to_a_few_products() {
        let vt9 = [
            7, 0x10, 2, 0x40, 6, 0x40, 6, 1, 0x3F, 0, 3, 1, 0, 0x14, 0x46, 1,
        ];
        let vt3_max = [7, 0x20, 1, 0x20, 3, 0x20, 3, 2, 0x29, 0, 4, 0x84, 0];
        let vt9_pro_v2 = [
            7, 0x40, 2, 0xE8, 3, 0xE8, 3, 1, 0x5A, 0, 3, 1, 0, 0xA9, 0x46, 0x10, 2, 2, 0xCC,
        ];
        assert_eq!(push(&vt9, 0x1414, None), Some((1, 63)));
        assert_eq!(push(&vt9, 0x1410, None), None);
        assert_eq!(push(&vt3_max, 0x1417, None), Some((2, 41)));
        assert_eq!(push(&vt3_max, 0x1414, None), None);
        assert_eq!(
            push(&vt3_max, 0x1417, Some(0x4617)),
            None,
            "沒有有線產品 ID"
        );
        let mut link = Script::new().queued(&vt9_pro_v2);
        assert_eq!(only(read_as(0x24AE, 0x14A9, &mut link)).percent, Some(90));
        assert!(!crate::testing::entry(0x24AE, 0x14A9, 0).needs_opt_in());
    }

    #[test]
    fn firmware_channels_are_never_opened() {
        let hid = |product, usage| crate::HidInterface {
            input_ids: vec![0x07],
            input_len: 64,
            ..interface(0x24AE, product, 0xFF00, usage)
        };
        let entry = crate::testing::entry(0x24AE, 0x14A8, 0);
        let find = |hids: &[crate::HidInterface]| {
            entry.locate(&hids.iter().enumerate().collect::<Vec<_>>())
        };
        let (firmware, update) = (hid(0x14A8, 0x0E), hid(0x14A8, 0x01));
        let (other, exact) = (hid(0x14A8, 0x05), hid(0x14A8, 0x02));
        assert_eq!(find(&[firmware.clone(), update.clone()]), None);
        assert_eq!(find(&[firmware.clone(), other.clone()]), Some(vec![1]));
        assert_eq!(find(&[other.clone(), other.clone()]), None);
        assert_eq!(find(&[firmware, update, other, exact]), Some(vec![3]));
    }

    /// 第二輪規格第一節的範例。
    #[test]
    fn vt9_pro_receiver_is_heard() {
        let hear = |r: &[u8]| {
            let mut link = Script::new().queued(r);
            let state = state(read_as(0x24AE, 0x185A, &mut link));
            assert_eq!(link.sent().len(), 0);
            state
        };
        let at =
            |percent, charging| State::Level(Reading::percent(percent).charging(Some(charging)));
        assert_eq!(hear(&[0xBB, 0xB0, 0x42, 0x20, 3, 1, 0x4A]), at(74, false));
        assert_eq!(hear(&[0xBB, 0xB0, 0x42, 0x40, 6, 2, 0x58]), at(88, true));
        assert_eq!(hear(&[0xBB, 0xB0, 0x42, 0x20, 3, 1, 0]), at(0, false));
        assert_eq!(
            hear(&[0xBB, 0xB0, 0x42, 0x20, 3, 2, 0x7F]),
            State::Level(Reading::unknown_level(Some(true)))
        );
        assert_eq!(hear(&[0xBB, 0xB0, 0x42, 0, 0, 0, 0]), State::Away);
        for bad in [
            &[0xBB, 0xB0, 0x42, 0x20, 3, 0, 0x4A][..],
            &[0xBB, 0xB0, 0x42, 0x20, 3, 1, 0x7F],
            &[0xBB, 0xB0, 0x42, 0x20, 3, 2, 101],
            &[0xBB, 0xB1, 0x42, 0x20, 3, 1, 0x4A],
            &[0xBB, 0xB0, 0x42, 0x20, 3, 1],
            &[0xBC, 0xB0, 0, 0, 0, 0, 0, 0, 0, 0],
        ] {
            assert_eq!(hear(bad), State::Discarded, "{bad:02X?}");
        }
        // 取最新一份可用的；完全沒有報告時最多聽 5 秒
        let mut link = Script::new()
            .queued(&[0xBB, 0xB0, 0x42, 0x20, 3, 1, 60])
            .queued(&[0xBB, 0xB0, 0x42, 0x20, 3, 1, 59])
            .queued(&[0xBB, 0xB0, 0x42, 0x20, 3, 0, 0x4A]);
        assert_eq!(only(read_as(0x24AE, 0x185A, &mut link)).percent, Some(59));
        let mut quiet = Script::new();
        assert_eq!(state(read_as(0x24AE, 0x185A, &mut quiet)), State::Silent);
        assert_eq!(quiet.now_ms(), FIRST_LISTEN_MS);
    }

    /// 送出任何東西都會讓測試失敗的通道。
    struct Sealed {
        clock: u64,
        reports: Vec<Vec<u8>>,
    }

    impl Link for Sealed {
        fn now_ms(&self) -> u64 {
            self.clock
        }
        fn renew(&mut self, _budget_ms: u64) {}
        fn pause(&mut self, ms: u64) -> LinkResult<()> {
            self.clock += ms;
            Ok(())
        }
        fn send(&mut self, report: &[u8]) -> LinkResult<()> {
            unreachable!("不得送出 {report:02X?}")
        }
        fn send_control(&mut self, report: &[u8]) -> LinkResult<()> {
            unreachable!("不得送出 {report:02X?}")
        }
        fn receive(&mut self, wait_ms: u64) -> LinkResult<Option<Vec<u8>>> {
            self.clock += wait_ms;
            Ok(self.reports.pop())
        }
        fn set_feature(&mut self, report: &[u8]) -> LinkResult<()> {
            unreachable!("不得寫入 {report:02X?}")
        }
        fn get_feature(&mut self, id: u8) -> LinkResult<Vec<u8>> {
            unreachable!("不得讀取 {id:02X}")
        }
        fn get_input(&mut self, id: u8) -> LinkResult<Vec<u8>> {
            unreachable!("不得以控制管道讀取 {id:02X}")
        }
    }

    /// 有卡死紀錄的系列：對照表裡的每一項、不論開關與收到什麼，都沒有任何東西送得出去。
    #[test]
    fn nothing_can_be_sent_to_the_listening_series() {
        const NEVER_ASKED: [u16; 8] = [
            0x185A, 0x418A, 0x1200, 0x4400, 0x1231, 0x4431, 0x1601, 0x1215,
        ];
        for product in NEVER_ASKED {
            let listed: Vec<_> = crate::registry::entries()
                .iter()
                .filter(|e| (e.vendor, e.product) == (0x24AE, product))
                .collect();
            assert!(!listed.is_empty() && crate::registry::must_not_be_asked(0x24AE, product));
            for entry in listed {
                assert!(entry.is_passive(), "{product:04X}");
                for (fresh, try_unverified) in [(true, true), (true, false), (false, true)] {
                    assert_eq!(entry.access(try_unverified), Access::Standby);
                    for first in 0..=u8::MAX {
                        let mut link = Sealed {
                            clock: 0,
                            reports: vec![vec![first; 7], vec![0xBB, 0xB0, first, 0, 0, first, 0]],
                        };
                        let scene = Scene {
                            entry,
                            bus: crate::Bus::Usb,
                            output_ids: &[0xBA],
                            feature_ids: &[0xBA],
                            fresh,
                            last: None,
                            try_unverified,
                            full: false,
                        };
                        assert!(entry.read(&mut link, &scene).is_ok());
                    }
                }
            }
        }
        // 就算有人寫錯，包裝過的通道也擋得下來
        let mut link = Sealed {
            clock: 0,
            reports: Vec::new(),
        };
        let mut link = ListenOnly(&mut link);
        assert!(link.send(&[0xBA, 0xA5, 0xAA]).is_err());
        assert!(link.send_control(&[0xBA]).is_err() && link.set_feature(&[0xBA]).is_err());
        assert!(link.get_input(0xBA).is_err() && link.get_feature(0xBA).is_err());
    }

    /// 只有長度剛好 7 的 `FF00:0002`；命令集合與長度 10 的集合都不開啟。
    #[test]
    fn only_the_seven_byte_collection_is_opened() {
        let hid = |usage, len| crate::HidInterface {
            input_ids: vec![0xBB],
            input_len: len,
            ..interface(0x24AE, 0x185A, 0xFF00, usage)
        };
        let (right, long) = (hid(2, 7), hid(2, 10));
        let (command, short) = (hid(0x0E, 7), hid(2, 6));
        let entry = crate::testing::entry(0x24AE, 0x185A, 0);
        assert!(!entry.needs_opt_in());
        assert_eq!(entry.evidence, deskkit_common::BatteryEvidence::Observed);
        assert!(crate::testing::entry(0x24AE, 0x418A, 0).needs_opt_in());
        let group = [(0, &command), (1, &long), (2, &right), (3, &short)];
        assert_eq!(entry.locate(&group), Some(vec![2]));
        assert_eq!(entry.locate(&group[..2]), None);
    }

    /// 第二輪規格第四節的兩種形式；要兩次一致，而且控制管道的讀取次數有限。
    #[test]
    fn mt760_needs_two_equal_answers() {
        let ask: &[u8] = &[0xBA, 0xA5, 0xAA];
        let entry = crate::registry::entries()
            .iter()
            .find(|e| e.product == 0x1870 && !e.is_passive())
            .expect("MT760");
        assert!(entry.needs_opt_in());
        let read = |link: &mut Script| state(read_entry(entry, crate::Bus::Usb, &[], link));
        let bare = padded(&[1, 1, 0x3A], 32);
        let labelled = padded(&[0xBA, 1, 1, 0x3A], 32);
        let busy = padded(&[2], 32);
        let mut link = Script::new()
            .expect(ask, &[])
            .fetch(0xBA, &busy)
            .fetch(0xBA, &bare)
            .expect(ask, &[])
            .fetch(0xBA, &labelled);
        assert_eq!(read(&mut link), level(58, Some(false)));
        link.finished();

        let charging = padded(&[0xBA, 1, 2, 0x3A], 32);
        let mut link = Script::new()
            .expect(ask, &[])
            .fetch(0xBA, &bare)
            .expect(ask, &[])
            .fetch(0xBA, &charging);
        assert_eq!(read(&mut link), State::Muddled);
        let mut asleep = Script::new()
            .expect(ask, &[])
            .fetch(0xBA, &busy)
            .fetch(0xBA, &busy);
        assert_eq!(read(&mut asleep), State::Away);
        for bad in [&[1, 1, 0][..], &[1, 3, 50], &[3, 1, 50], &[1, 1], &[]] {
            let mut link = Script::new().expect(ask, &[]).fetch(0xBA, bad);
            assert_eq!(read(&mut link), State::Silent, "{bad:02X?}");
        }
        // 已經有讀數時一次就夠
        let mut link = Script::new()
            .expect(&[0xBA, 0xF7, 0xAA], &[])
            .fetch(0xBA, &bare);
        let got = query(&mut link, 0xF7, Some(60)).expect("讀取");
        assert_eq!(got, level(58, Some(false)));
        link.finished();
        // 除了讀取電量，組不出別的請求
        assert!((0..=u8::MAX).all(|target| request(target) == [0xBA, target, 0xAA]));
    }

    /// 第二輪規格第五、六節的範例。
    #[test]
    fn vt3se_and_near_link() {
        let ask = [0, 0x80, 1, 0, 0, 0, 0, 0, 0x7E];
        let sum = ask[..8].iter().fold(0_u8, |sum, b| sum.wrapping_add(*b));
        assert_eq!(ask[8], 0xFF - sum);
        for (raw, percent) in [(0x4D, 77), (0x0C, 12)] {
            let mut link = Script::new()
                .queued(&[6, 0x56, 99, 0, 0, 0, 0, 0])
                .expect_feature(&ask)
                .arriving(&[6, 0x57, 50, 0, 0, 0, 0, 0])
                .arriving(&[6, 0x56, raw, 0, 0, 0, 0, 0]);
            let reading = only(read_as(0x24AE, 0x189F, &mut link));
            assert_eq!((reading.percent, reading.charging), (Some(percent), None));
        }
        let mut empty = Script::new()
            .expect_feature(&ask)
            .arriving(&[6, 0x56, 0, 0, 0, 0, 0, 0]);
        assert_eq!(state(read_as(0x24AE, 0x189F, &mut empty)), State::Silent);

        let near = crate::registry::entries()
            .iter()
            .find(|e| e.protocol == crate::registry::Protocol::Odm(Odm::Rapoo(Style::NearLink)))
            .expect("186A");
        let mut answer = padded(&[0xA1, 2], 64);
        answer[20..23].copy_from_slice(&[2, 0x25, 0x45]);
        let mut link = Script::new().expect(&[0xA0, 2], &[&answer[..22], &answer]);
        let reading = only(read_entry(near, crate::Bus::Usb, &[], &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(69), None));

        // 兩種韌體由集合分辨，只會選到一種
        let hid = |page, usage, out: u8, answer: u8| crate::HidInterface {
            input_ids: vec![answer],
            output_ids: vec![out],
            input_len: 64,
            output_len: 64,
            ..interface(0x24AE, 0x186A, page, usage)
        };
        let (old, new) = (hid(0xFF00, 0x0E, 0xBA, 0xBA), hid(0xFFA0, 2, 0xA0, 0xA1));
        let fits = |group: &[(usize, &crate::HidInterface)]| -> Vec<Odm> {
            let all = crate::registry::entries().iter();
            all.filter(|e| e.needs_opt_in() && e.locate(group).is_some())
                .map(style_of)
                .collect()
        };
        let query = Odm::Rapoo(Style::Query { target: 0xF7 });
        assert_eq!(fits(&[(0, &old)]), [query]);
        assert_eq!(fits(&[(0, &old), (1, &new)]), [Odm::Rapoo(Style::NearLink)]);
    }

    /// 規格範例：V700DIY 52%、A83 Air 77% 充電。
    #[test]
    fn keyboards_only_listen() {
        let v700 = padded(&[0xBD, 0x01, 0, 0, 0, 0, 0, 1, 0x34], 64);
        let mut link = Script::new().queued(&v700);
        assert_eq!(only(read_as(0x24AE, 0x1924, &mut link)).percent, Some(52));
        let mut full = v700;
        full[7] = 3;
        let mut link = Script::new().queued(&full);
        assert_eq!(state(read_as(0x24AE, 0x1924, &mut link)), State::Silent);

        let a83 = padded(&[0xBA, 1, 0, 0, 0, 0, 0, 0, 0, 0x4D, 0, 0x80], 32);
        let mut link = Script::new().queued(&a83);
        let reading = only(read_as(0x24AE, 0x1914, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(77), Some(true)));
    }

    #[test]
    fn receivers_and_cables_are_numbered_in_pairs() {
        for entry in entries() {
            let Odm::Rapoo(Style::Push { wired, .. }) = style_of(&entry) else {
                continue;
            };
            let expected = match (entry.product, entry.by) {
                (product, By::Cable) => product,
                (product, By::Radio) if product < 0x1500 => product + 0x3200,
                (product, By::Radio) => product + 0x3000,
            };
            assert_eq!(wired, expected, "{}", entry.name);
        }
    }

    fn style_of(entry: &Entry) -> Odm {
        match entry.protocol {
            crate::registry::Protocol::Odm(style) => style,
            other => unreachable!("{other:?}"),
        }
    }
}
