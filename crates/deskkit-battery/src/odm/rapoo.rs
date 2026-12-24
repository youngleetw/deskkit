//! 雷柏：第二代滑鼠每 3 秒主動送出狀態，只聽不問；第一代滑鼠要查詢；鍵盤只聽不問。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::{Style as Odm, level, listen, public, seen};
use crate::engine::Access;
use crate::link::{Link, LinkError, LinkResult, byte, wait_for, word_le};
use crate::reading::State;
use crate::registry::{By, Entry, Place, Scene, Spot, exactly};

/// 第二代滑鼠依報告長度與檢查規則分成的組別。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// 甲：封包必須寫著這個型號的有線產品 ID
    Checked,
    /// 乙、丙：沒有額外檢查
    Plain,
    /// 丁、戊：可以先取裝置留著的最近一份
    Kept,
}

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Push {
        group: Group,
        wired: u16,
    },
    /// `target` 是查詢的對象：滑鼠本身或接收器後面的滑鼠
    Query {
        target: u8,
    },
    V700,
    A83,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Query { .. } => Access::Converse,
            _ => Access::Standby,
        }
    }
}

/// 心跳約 3 秒。
const HEARTBEAT_MS: u64 = 3_500;

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    match style {
        Style::Push { group, wired } => {
            let mut kept = None;
            if group == Group::Kept && scene.fresh {
                kept = match link.get_input(0x07) {
                    Ok(report) => push(&report, group, wired),
                    // 裝置不提供時只聽
                    Err(LinkError::Failed) => None,
                    Err(error) => return Err(error),
                };
            }
            let pushed = listen(link, scene, HEARTBEAT_MS, |r| push(r, group, wired))?;
            Ok(match (pushed, kept) {
                (State::Silent, Some(kept)) => kept,
                (pushed, _) => pushed,
            })
        }
        Style::Query { target } => query(link, target, scene.last),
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
    }
}

/// 第二代滑鼠的狀態報告；內容不合理時整份丟棄。
fn push(r: &[u8], group: Group, wired: u16) -> Option<State> {
    let shifted = byte(r, 1)? == 0xB0;
    if byte(r, 0)? != 0x07 || (group == Group::Checked && (shifted || word_le(r, 13)? != wired)) {
        return None;
    }
    let at = 7 + usize::from(shifted);
    let (stage, percent) = (byte(r, at)?, byte(r, at + 1)?);
    if !matches!(stage, 1..=3) || percent > 100 {
        return None;
    }
    // 狀態放電、0%、DPI 也全是 0：接收器還沒有資料
    Some(level(percent, Some(stage != 1)))
}

/// 第一代的查詢沒有指令回聲：首次讀數，或與上次相差太多時，要再問一次確認。
fn query(link: &mut dyn Link, target: u8, last: Option<u8>) -> LinkResult<State> {
    const TRUSTED_CHANGE: u8 = 10;
    let Some(first) = query_twice(link, target)? else {
        return Ok(State::Silent);
    };
    if last.is_some_and(|last| last.abs_diff(first.0) <= TRUSTED_CHANGE) {
        return Ok(level(first.0, Some(first.1)));
    }
    link.pause(200)?;
    Ok(match query_twice(link, target)? {
        Some(second) if second == first => level(first.0, Some(first.1)),
        Some(_) => State::Muddled,
        None => State::Silent,
    })
}

fn query_twice(link: &mut dyn Link, target: u8) -> LinkResult<Option<(u8, bool)>> {
    for _ in 0..2 {
        if let Some(answer) = query_once(link, target)? {
            return Ok(Some(answer));
        }
    }
    Ok(None)
}

/// 唯一會送出的請求。第三個位元組是真正的指令：AA 為讀取電量，其他值會寫入設定或讀取記憶體，
/// 因此寫死在這裡，不接受參數。
const fn request(target: u8) -> [u8; 3] {
    [0xBA, target, 0xAA]
}

fn query_once(link: &mut dyn Link, target: u8) -> LinkResult<Option<(u8, bool)>> {
    crate::link::drain(link)?;
    link.send(&request(target))?;
    for _ in 0..4 {
        link.pause(50)?;
        match link.get_input(0xBA) {
            Ok(report) => {
                if let Some(answer) = answer(&report) {
                    return Ok(Some(answer));
                }
            }
            Err(LinkError::Failed) => break,
            Err(error) => return Err(error),
        }
    }
    wait_for(link, 6 * 80, answer)
}

fn answer(r: &[u8]) -> Option<(u8, bool)> {
    let ([0xBA, 0x01, stage, percent, ..] | [0xBB, _, _, _, _, stage, percent, ..]) = *r else {
        return None;
    };
    let charging = match stage {
        1 => false,
        2 => true,
        _ => return None,
    };
    (charging || percent > 0).then_some((percent.min(100), charging))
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
    ];
    /// 只出現在公開型號清單，沒有集合與長度紀錄。
    const LISTED_ONLY: &[(&str, u16, u16)] = &[
        ("VT1", 0x1415, 0x4615),
        ("VT1 MAX", 0x1444, 0x4644),
        ("VT2", 0x1422, 0x4622),
        ("VT2 MAX", 0x1423, 0x4623),
        ("VT3S", 0x1411, 0x4611),
        ("VT3S MAX", 0x1421, 0x4621),
        ("VT3S Air MAX", 0x14A2, 0x46A2),
        ("VT6", 0x1451, 0x4651),
        ("VT7", 0x1413, 0x4613),
        ("VT9", 0x1414, 0x4614),
        ("VT1S V2", 0x146A, 0x466A),
        ("VT2 V2", 0x1468, 0x4668),
        ("VT2S V2", 0x145D, 0x465D),
        ("VT8 V2", 0x146C, 0x466C),
        ("VT9 V2", 0x1466, 0x4666),
        ("VT9S V2", 0x1453, 0x4653),
        ("VT3S Pro V2", 0x14A6, 0x46A6),
        ("VT9S Pro V2", 0x14AA, 0x46AA),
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
        let (group, place) = match shape {
            Jia => {
                let spot = usb.answer(0x07, exactly(19)).out_len(19).feat_len(0);
                (Group::Checked, Place::One(spot))
            }
            Yi => (Group::Plain, Place::One(usb.answer(0x07, exactly(19)))),
            Bing => (Group::Plain, Place::One(usb.answer(0x07, any))),
            Ding => (Group::Kept, short_or_long),
            Wu => (Group::Kept, Place::One(usb.answer(0x07, any))),
            WuLoose => {
                let other = Spot::page(0xFF00)
                    .over(crate::interface::Bus::Usb)
                    .not(FIRMWARE)
                    .answer(0x07, any);
                (Group::Kept, Place::Prefer(usb.answer(0x07, any), other))
            }
        };
        one(
            name,
            product,
            by,
            Mouse,
            Style::Push { group, wired },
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
            let mut entry = listening(*name, product, by, *cable, Ding).held();
            entry.protocol = crate::registry::Protocol::Odm(Odm::Rapoo(Style::Push {
                group: Group::Plain,
                wired: *cable,
            }));
            all.push(entry);
        }
    }
    let firmware_only = Spot::exact(0xFF00, 0x000E).answer(0x07, Some((9, 128)));
    let style = Style::Push {
        group: Group::Plain,
        wired: 0,
    };
    let place = Place::One(firmware_only);
    all.push(one("VT9 Pro V2", 0x14A9, By::Radio, Mouse, style, place).held());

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
    let asking = |name, product, by, target, len, spot: Spot| Entry {
        by,
        vendor: 0x24AE,
        product,
        brand: "雷柏",
        name,
        ..seen(
            Mouse,
            Odm::Rapoo(Style::Query { target }),
            spot.both(0xBA, exactly(len)),
        )
    };
    all.extend([
        asking("MT760", 0x1870, By::Radio, RADIO, 64, command),
        asking("MT760 NL", 0x186A, By::Radio, 0xF7, 64, command),
        asking("MT760 NL", 0x4510, By::Cable, CABLE, 64, command),
        asking("VT7 ULTRA NL", 0x186B, By::Radio, RADIO, 64, command),
        asking("VT9 Air", 0x1200, By::Radio, RADIO, 33, usb),
        asking("VT9 Air", 0x4400, By::Cable, CABLE, 33, command),
        // 使用者擁有這一款並會實測；我們自己沒有驗證過
        asking("VT9 Pro", 0x185A, By::Radio, RADIO, 33, command).on_trial(),
        asking("VT9 Pro 4K", 0x1601, By::Radio, RADIO, 33, command),
        // 沒有集合紀錄，只能靠宣告的報告辨認
        asking("VT3 PRO", 0x1231, By::Radio, RADIO, 33, Spot::vendor()).held(),
        asking("VT3 PRO", 0x4431, By::Cable, CABLE, 33, Spot::vendor()).held(),
    ]);
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, interface, only, padded, read_as, state};

    const EMPTY: [u8; 19] = [0x07; 19];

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
        let mut link = Script::new().fetch(0x07, &EMPTY).queued(&long);
        let reading = only(read_as(0x24AE, 0x1410, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(95), Some(true)));

        let shifted = padded(&[0x07, 0xB0, 0, 0, 0, 0, 0, 0, 0x01, 0x50], 64);
        let mut link = Script::new().fetch(0x07, &shifted);
        let reading = only(read_as(0x24AE, 0x1410, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(80), Some(false)));
    }

    #[test]
    fn a_pushed_value_wins_over_the_kept_one_and_no_data_is_not_zero() {
        let kept = padded(&[0x07, 0, 0, 0, 0, 0, 0, 1, 90], 64);
        let pushed = padded(&[0x07, 0, 0, 0, 0, 0, 0, 1, 40], 64);
        let mut link = Script::new().fetch(0x07, &kept).queued(&pushed);
        assert_eq!(only(read_as(0x24AE, 0x1B07, &mut link)).percent, Some(40));
        let nothing = padded(&[0x07, 0, 0, 0, 0, 0, 0, 1, 0], 19);
        let mut link = Script::new().queued(&nothing);
        assert_eq!(state(read_as(0x24AE, 0x1B0F, &mut link)), State::Silent);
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

    /// 規格範例：63% 放電、BB 形式 80% 充電。
    #[test]
    fn first_generation_needs_two_equal_answers() {
        let reply = padded(&[0xBA, 0x01, 0x01, 0x3F], 33);
        let busy = padded(&[0xBA, 0x02], 33);
        let ask: &[u8] = &[0xBA, 0xA5, 0xAA];
        let mut link = Script::new()
            .expect(ask, &[])
            .fetch(0xBA, &busy)
            .fetch(0xBA, &reply)
            .expect(ask, &[])
            .fetch(0xBA, &reply);
        let reading = only(read_as(0x24AE, 0x185A, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(63), Some(false)));
        link.finished();

        let other = padded(&[0xBA, 0x01, 0x01, 0x05], 33);
        let mut link = Script::new()
            .expect(ask, &[])
            .fetch(0xBA, &reply)
            .expect(ask, &[])
            .fetch(0xBA, &other);
        assert_eq!(state(read_as(0x24AE, 0x185A, &mut link)), State::Muddled);

        let pushed = padded(&[0xBB, 0, 0, 0, 0, 2, 0x50], 33);
        assert_eq!(answer(&pushed), Some((80, true)));
        // 別的指令留下的回覆、放電 0%、太短
        for bad in [&[0xBA, 1, 0, 63][..], &[0xBA, 1, 1, 0], &[0xBA, 1, 1], &[]] {
            assert_eq!(answer(bad), None);
        }
        assert_eq!(answer(&[0xBA, 1, 2, 130]), Some((100, true)));
    }

    /// 不管裝置回什麼、回幾次、有沒有回，都只會送出讀取電量的那一種請求。
    #[test]
    fn nothing_but_the_battery_request_is_ever_sent() {
        struct Hostile {
            clock: u64,
            byte: u8,
            reply: [u8; 33],
        }
        impl Link for Hostile {
            fn now_ms(&self) -> u64 {
                self.clock
            }
            fn renew(&mut self, _budget_ms: u64) {}
            fn pause(&mut self, ms: u64) -> LinkResult<()> {
                self.clock += ms;
                Ok(())
            }
            fn send(&mut self, report: &[u8]) -> LinkResult<()> {
                assert_eq!(report, [0xBA, 0xA5, 0xAA]);
                Ok(())
            }
            fn send_control(&mut self, _report: &[u8]) -> LinkResult<()> {
                unreachable!("只用中斷管線送出")
            }
            fn receive(&mut self, wait_ms: u64) -> LinkResult<Option<Vec<u8>>> {
                self.clock += wait_ms;
                Ok((wait_ms > 0).then(|| self.reply.to_vec()))
            }
            fn set_feature(&mut self, _report: &[u8]) -> LinkResult<()> {
                unreachable!("不寫 feature 報告")
            }
            fn get_feature(&mut self, _id: u8) -> LinkResult<Vec<u8>> {
                unreachable!("不讀 feature 報告")
            }
            fn get_input(&mut self, id: u8) -> LinkResult<Vec<u8>> {
                assert_eq!(id, 0xBA);
                // 每次的內容都不同，兩次讀數不會一致
                self.byte = self.byte.wrapping_add(37);
                let mut reply = self.reply;
                reply[3] = self.byte;
                Ok(reply.to_vec())
            }
        }
        for target in 0..=u8::MAX {
            assert_eq!(request(target), [0xBA, target, 0xAA]);
        }
        let entry = crate::testing::entry(0x24AE, 0x185A, 0);
        assert_eq!(style_of(entry), Odm::Rapoo(Style::Query { target: 0xA5 }));
        for first in [0xBA, 0xBB, 0x07, 0x00] {
            for status in 0..=u8::MAX {
                for stage in [0, 1, 2, 0xA4, 0xA5, 0xAA] {
                    let mut reply = [0xA5; 33];
                    reply[..3].copy_from_slice(&[first, status, stage]);
                    let mut link = Hostile {
                        clock: 0,
                        byte: status,
                        reply,
                    };
                    for last in [None, Some(50)] {
                        assert!(query(&mut link, 0xA5, last).is_ok());
                    }
                }
            }
        }
    }

    /// 第一代只有 VT9 Pro 的接收器預設詢問，而且仍標為沒有自己驗證過。
    #[test]
    fn only_the_vt9_pro_receiver_is_on_trial() {
        let trial: Vec<_> = crate::registry::entries()
            .iter()
            .filter(|entry| entry.on_trial)
            .collect();
        assert_eq!(trial.len(), 1);
        assert_eq!((trial[0].vendor, trial[0].product), (0x24AE, 0x185A));
        assert_eq!(trial[0].evidence, deskkit_common::BatteryEvidence::Observed);
        for entry in entries() {
            if matches!(style_of(&entry), Odm::Rapoo(Style::Query { .. })) {
                assert_eq!(entry.needs_opt_in(), entry.product != 0x185A);
            }
        }
        // 別的長度、別的 usage 都不開啟
        let hid = |usage, output_len| crate::HidInterface {
            input_ids: vec![0xBA],
            output_ids: vec![0xBA],
            input_len: 33,
            output_len,
            ..interface(0x24AE, 0x185A, 0xFF00, usage)
        };
        let fits = |hid: crate::HidInterface| trial[0].locate(&[(0, &hid)]).is_some();
        assert!(fits(hid(0x0E, 33)));
        assert!(!fits(hid(0x02, 33)) && !fits(hid(0x0E, 64)));
    }

    #[test]
    fn a_known_value_is_trusted_after_one_answer() {
        let reply = padded(&[0xBA, 0x01, 0x01, 60], 64);
        let mut link = Script::new()
            .expect(&[0xBA, 0xF7, 0xAA], &[])
            .fetch(0xBA, &reply);
        let got = query(&mut link, 0xF7, Some(63)).expect("讀取");
        assert_eq!(got, level(60, Some(false)));
        link.finished();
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
                (0x14A9, _) => 0,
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
