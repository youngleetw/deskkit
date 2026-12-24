//! Darmoshark M3 系列與 WAIZOWL OGM。
//!
//! 1915 由許多廠牌共用，每個列出的產品只送對應的那一個固定請求。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::shared_mice::ff0a;
use super::{Model, Style as Odm, Talk, aurora, level, models, seen};
use crate::engine::Access;
use crate::interface::Bus;
use crate::link::{Link, LinkResult, body, drain, sum};
use crate::reading::State;
use crate::registry::{Entry, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Nordic 接收器，64 位元組訊框
    Nordic(Kind),
    /// Telink 接收器，feature 報告 51；回覆必須來自這個滑鼠產品 ID
    Telink { mouse: u16 },
}

/// 使用 Nordic 訊框的產品。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Usual,
    /// M3 PRO：充電欄位有意義
    M3Pro,
    M3ProWired,
    /// M3S Pro 與 M3 Pro Max 共用，由回覆分辨
    Shared,
    /// 其他品牌：回覆有兩種排列，沒有充電資訊
    NoPower,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Nordic(_) => Access::Converse,
            Self::Telink { .. } => Access::ReadAndFeature,
        }
    }
}

const fn frame(target: u8, check: u8) -> [u8; 65] {
    let mut request = [0; 65];
    (request[1], request[3], request[4]) = (target, 0x81, 0x01);
    request[64] = check;
    request
}

pub const RADIO: [u8; 65] = frame(0x41, 0xDE);
pub const WIRED: [u8; 65] = frame(0x01, 0x1E);

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    match style {
        Style::Nordic(kind) => {
            let request = if kind == Kind::M3ProWired {
                &WIRED
            } else {
                &RADIO
            };
            let once = Talk {
                tries: 1,
                gap: 0,
                window: 600,
            };
            let state = once.ask(link, request, |r| nordic(body(r), kind))?;
            Ok(state.unwrap_or(State::Silent))
        }
        Style::Telink { mouse } => telink(link, mouse),
    }
}

fn nordic(p: &[u8], kind: Kind) -> Option<State> {
    if kind == Kind::NoPower {
        return ff0a(p);
    }
    let wired = kind == Kind::M3ProWired;
    let [
        target,
        _,
        form @ (0x8C | 0x8E),
        0x01,
        _,
        charging,
        percent @ 0..=100,
        ..,
    ] = *p
    else {
        return None;
    };
    // 有線的回覆沒有確認過另一種形式與檢查碼
    let expected = if wired {
        target == 0x01 && form == 0x8C
    } else {
        target == 0x41 && p.len() == 64 && sum(p) == 0xA1
    };
    if !expected {
        return None;
    }
    let known = matches!(kind, Kind::M3Pro | Kind::M3ProWired);
    let mut state = level(percent, known.then_some(charging != 0));
    if let (Kind::Shared, State::Level(reading)) = (kind, &mut state) {
        let name = if form == 0x8E {
            "Darmoshark M3 Pro Max"
        } else {
            "Darmoshark M3S Pro"
        };
        reading.name = Some(name.to_string());
    }
    Some(state)
}

/// 緩衝區在新回覆到達前仍是舊內容，因此以輸入報告 54 確認。
fn telink(link: &mut dyn Link, mouse: u16) -> LinkResult<State> {
    const WINDOW_MS: u64 = 500;
    drain(link)?;
    let end = link.now_ms().saturating_add(WINDOW_MS);
    link.set_feature(&[0x51, 0x06])?;
    let (mut queued, mut ready, mut last) = (false, false, None);
    while link.now_ms() < end {
        let wait = 20.min(end.saturating_sub(link.now_ms()));
        if let Some(r) = link.receive(wait)? {
            match r[..] {
                [0x54, 0xE4, 0x02, ..] => return Ok(State::Away),
                [0x54, 0xE4, 0x01, ..] => ready = true,
                [0x54, 0xE4, 0x00 | 0x04, ..] => {
                    queued = true;
                    continue;
                }
                _ => {}
            }
        }
        if let Some(state) = telink_level(&link.get_feature(0x51)?, mouse) {
            if ready {
                return Ok(state);
            }
            last = Some(state);
        }
    }
    // 只知道已經排入：可能是上一輪的電量，仍然可用；完全沒有確認時不採用
    Ok(last.filter(|_| queued).unwrap_or(State::Silent))
}

fn telink_level(r: &[u8], mouse: u16) -> Option<State> {
    let [low, high] = mouse.to_le_bytes();
    let [
        0x51,
        0x06,
        0x01,
        _,
        0x8A,
        0x24,
        a,
        b,
        _,
        _,
        connection,
        percent,
        ..,
    ] = *r
    else {
        return None;
    };
    if [a, b] != [low, high] {
        return None;
    }
    Some(if connection & 0x0F == 3 {
        State::Away
    } else {
        level(percent, None)
    })
}

pub fn entries() -> Vec<Entry> {
    const USUAL: &[Model] = &[
        ("WAIZOWL", "OGM 8K", &[0x1915_0728], &[]),
        ("Darmoshark", "M3 PRO MAX", &[0x1915_073A], &[]),
        ("Darmoshark", "M3 Micro Pro", &[0x1915_073E], &[]),
        ("WAIZOWL", "OGM V2", &[0x1915_07A0], &[]),
        ("WAIZOWL", "OGM Cloud XS", &[0x1915_07A3], &[]),
        ("Darmoshark", "無線滑鼠", &[0x1915_0801], &[]),
        ("Darmoshark", "M3 ULTRA", &[0x1915_0805], &[]),
        ("Darmoshark", "M3 Micro V2", &[0x1915_0809], &[]),
    ];
    let set = Spot::exact(0xFF0A, 0x0001)
        .both(0x00, exactly(65))
        .over(Bus::Usb);
    let nordic = |kind, spot| seen(Mouse, Odm::Darmoshark(Style::Nordic(kind)), spot);
    let telink = |mouse| {
        let spot = Spot::exact(0x008C, 0x0001)
            .mi(1)
            .in_len(33)
            .out_len(33)
            .feat(0x51, exactly(1_001))
            .over(Bus::Usb);
        seen(Mouse, Odm::Darmoshark(Style::Telink { mouse }), spot)
    };
    let dock = Spot::exact(0xFFFF, 0x0000)
        .feat(0x00, exactly(65))
        .in_len(0)
        .out_len(0)
        .over(Bus::Usb);
    [
        models(nordic(Kind::Usual, set), USUAL),
        models(
            nordic(Kind::Usual, set.mi(3)),
            &[("WAIZOWL", "OGM Wireless", &[0x1915_0727], &[])],
        ),
        models(
            nordic(Kind::Shared, set.mi(3)),
            &[("Darmoshark", "無線滑鼠", &[0x1915_0723], &[])],
        ),
        models(
            nordic(Kind::M3Pro, set),
            &[("Darmoshark", "M3 PRO", &[0x1915_0725, 0x1915_0734], &[])],
        ),
        models(
            nordic(Kind::M3ProWired, set).untested(),
            &[("Darmoshark", "M3 PRO", &[], &[0x1915_072D])],
        ),
        models(telink(0xFF12), &[("Darmoshark", "M3", &[0x248A_FF30], &[])]),
        models(
            telink(0xFF18),
            &[("Darmoshark", "M3S", &[0x248A_FF31], &[])],
        ),
        models(
            seen(Mouse, Odm::Aurora(aurora::Style::Usual), dock),
            &[("Darmoshark", "4K 充電座接收器", &[0x2023_F006], &[])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, entry, interface, only, padded, read_as, state};

    fn reply(head: &[u8], check: u8) -> Vec<u8> {
        let mut r = padded(head, 65);
        r[64] = check;
        r
    }

    /// 規格範例：67%、8E 型 28%、M3 PRO 72% 充電。
    #[test]
    fn nordic_frames() {
        let cases = [
            (
                0x0728,
                reply(&[0, 0x41, 0, 0x8C, 1, 0, 0, 0x43], 0x90),
                67,
                None,
            ),
            (
                0x0727,
                reply(&[0, 0x41, 0, 0x8E, 1, 0, 0, 0x1C], 0xB5),
                28,
                None,
            ),
            (
                0x0725,
                reply(&[0, 0x41, 0, 0x8C, 1, 0, 1, 0x48], 0x8A),
                72,
                Some(true),
            ),
        ];
        let ask = RADIO;
        assert_eq!((ask[1], ask[3], ask[4], ask[64]), (0x41, 0x81, 1, 0xDE));
        assert_eq!((sum(&RADIO), sum(&WIRED)), (0xA1, 0xA1));
        for (product, answer, percent, charging) in cases {
            let mut link = Script::new().expect(&ask, &[&reply(&[0, 0x41], 0), &answer]);
            let reading = only(read_as(0x1915, product, &mut link));
            assert_eq!(
                (reading.percent, reading.charging),
                (Some(percent), charging)
            );
        }
        // 充電欄位在其他型號沒有確認過；檢查碼錯誤或目標不同都不採用
        let charging = reply(&[0, 0x41, 0, 0x8C, 1, 0, 1, 0x48], 0x8A);
        let State::Level(usual) = nordic(&charging[1..], Kind::Usual).expect("回覆") else {
            unreachable!()
        };
        assert_eq!(usual.charging, None);
        let mut broken = charging.clone();
        broken[64] = 0;
        assert_eq!(nordic(&broken[1..], Kind::Usual), None);
        assert_eq!(nordic(&charging[1..], Kind::M3ProWired), None);

        let wired = reply(&[0, 1, 0, 0x8C, 1, 0, 1, 50], 0);
        let mut link = Script::new().expect(&WIRED, &[&wired]);
        assert_eq!(only(read_as(0x1915, 0x072D, &mut link)).percent, Some(50));
    }

    #[test]
    fn the_shared_receiver_is_named_by_its_answer() {
        for (form, check, name) in [
            (0x8C, 0x90, "Darmoshark M3S Pro"),
            (0x8E, 0x8E, "Darmoshark M3 Pro Max"),
        ] {
            let answer = reply(&[0, 0x41, 0, form, 1, 0, 0, 0x43], check);
            let mut link = Script::new().expect(&RADIO, &[&answer]);
            let reading = only(read_as(0x1915, 0x0723, &mut link));
            assert_eq!(reading.name.as_deref(), Some(name));
        }
    }

    fn m3(percent: u8) -> Vec<u8> {
        padded(
            &[0x51, 6, 1, 0, 0x8A, 0x24, 0x12, 0xFF, 0, 0, 0, percent],
            1_001,
        )
    }

    /// 規格範例：M3 74%、M3S 19%。
    #[test]
    fn telink_waits_for_the_confirmation() {
        let ask: &[u8] = &[0x51, 6];
        let mut link = Script::new()
            .queued(&[0x54, 0xE4, 1])
            .expect_feature(ask)
            .arriving(&[0x54, 0xE4, 0])
            .arriving(&[0x54, 0xE4, 1])
            .fetch(0x51, &m3(0x4A));
        let reading = only(read_as(0x248A, 0xFF30, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(74), None));

        let m3s = padded(
            &[0x51, 6, 1, 0, 0x8A, 0x24, 0x18, 0xFF, 0, 0, 0, 0x13],
            1_001,
        );
        assert_eq!(telink_level(&m3s, 0xFF18), Some(level(19, None)));
        assert_eq!(telink_level(&m3s, 0xFF12), None, "另一款滑鼠");

        let mut asleep = Script::new().expect_feature(ask).arriving(&[0x54, 0xE4, 2]);
        assert_eq!(state(read_as(0x248A, 0xFF30, &mut asleep)), State::Away);

        // 只有「已排入」：採用最後一次讀到的值；完全沒有確認：不採用
        for (queued, expected) in [(true, level(74, None)), (false, State::Silent)] {
            let mut link = Script::new().expect_feature(ask);
            if queued {
                link = link.arriving(&[0x54, 0xE4, 0]);
            }
            for _ in 0..40 {
                link = link.fetch(0x51, &m3(0x4A));
            }
            assert_eq!(state(read_as(0x248A, 0xFF30, &mut link)), expected);
            assert_eq!(link.sent(), [ask.to_vec()]);
        }
    }

    /// 規格範例：4K 充電座 52%、90% 充電。
    #[test]
    fn dock_receiver() {
        for (charging, percent) in [(0, 52), (1, 90)] {
            let answer = padded(&[0, 0xA1, 0, 2, 2, 0, 0x83, charging, percent], 65);
            let mut link = Script::new()
                .expect_feature(&[0, 0, 0, 2, 2, 0, 0x83])
                .fetch(0, &answer);
            let reading = only(read_as(0x2023, 0xF006, &mut link));
            assert_eq!(reading.percent, Some(percent));
            assert_eq!(reading.charging, Some(charging == 1));
        }
    }

    #[test]
    fn feature_length_and_interface_are_checked() {
        let mut hid = crate::HidInterface {
            number: Some(1),
            input_len: 33,
            output_len: 33,
            feature_ids: vec![0x51],
            feature_len: 1_001,
            ..interface(0x248A, 0xFF30, 0x008C, 1)
        };
        let entry = entry(0x248A, 0xFF30, 0);
        assert_eq!(entry.locate(&[(0, &hid)]), Some(vec![0]));
        hid.feature_len = 21;
        assert_eq!(entry.locate(&[(0, &hid)]), None);
        assert!(entry.needs_opt_in());
    }
}
