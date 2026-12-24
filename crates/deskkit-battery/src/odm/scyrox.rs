//! Scyrox 新版 64 位元組協定（395A）。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Style, Talk, is_cable, level, models, seen};
use crate::link::{Link, LinkResult, sum, word_le};
use crate::reading::State;
use crate::registry::{Entry, Scene, Spot, exactly};

fn request() -> [u8; 64] {
    let mut frame = [0; 64];
    frame[..2].copy_from_slice(&[0x08, 0x2E]);
    frame[63] = sum(&frame);
    frame
}

pub fn read(link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let wired = is_cable(scene);
    let product = scene.entry.product;
    // 接收器的產品 ID 減 1 是配對滑鼠的有線產品 ID；這三個接收器沒有回報
    let expected = match product {
        0x0004 | 0x000A | 0x000E => None,
        _ if wired => Some(product),
        _ => Some(product.wrapping_sub(1)),
    };
    let talk = Talk {
        tries: 1,
        gap: 0,
        window: 4 * 180,
    };
    let state = talk.ask(link, &request(), |r| parse(r, wired, expected))?;
    Ok(state.unwrap_or(State::Silent))
}

fn parse(r: &[u8], wired: bool, expected: Option<u16>) -> Option<State> {
    let [
        0x08,
        0x2E,
        _,
        _,
        percent,
        charging @ 0..=1,
        online @ 0..=1,
        ..,
    ] = *r
    else {
        return None;
    };
    if r.len() != 64 || sum(&r[..63]) != r[63] {
        return None;
    }
    let identity = (word_le(r, 12)?, word_le(r, 14)?);
    let asleep = !wired && online == 0;
    if asleep && identity == (0, 0) {
        return Some(State::Away);
    }
    // 別的滑鼠的回覆不採用
    if expected.is_some_and(|product| identity != (0x395A, product)) {
        return None;
    }
    Some(if asleep {
        State::Away
    } else {
        level(percent, Some(charging == 1))
    })
}

pub fn entries() -> Vec<Entry> {
    const LIST: &[Model] = &[
        ("Scyrox", "LX08", &[0x395A_0012], &[0x395A_0011]),
        ("Scyrox", "V10", &[0x395A_0010], &[0x395A_000F]),
        ("Scyrox", "V12L", &[0x395A_0004], &[0x395A_0003]),
        ("Scyrox", "V12L Ultra", &[0x395A_0008], &[0x395A_0007]),
        ("Scyrox", "V12M", &[0x395A_0006], &[0x395A_0005]),
        ("Scyrox", "V12M Ultra", &[0x395A_000A], &[0x395A_0009]),
        ("Scyrox", "V6S", &[0x395A_000C], &[0x395A_000B]),
        ("Scyrox", "V8s", &[0x395A_000E], &[0x395A_000D]),
    ];
    let spot = Spot::exact(0xFF00, 0x0002)
        .mi(2)
        .both(0x08, exactly(64))
        .feat_len(0);
    models(seen(Mouse, Style::Scyrox, spot), LIST)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    fn reply(head: &[u8]) -> Vec<u8> {
        let mut r = padded(head, 64);
        r[63] = sum(&r);
        r
    }

    /// 規格範例：72% 在線（檢查碼 17）與睡眠（檢查碼 CE）。
    #[test]
    fn checks_the_paired_mouse() {
        assert_eq!(request()[63], 0x36);
        let online = reply(&[8, 0x2E, 0, 0, 0x48, 0, 1, 0, 0, 0, 0, 0, 0x5A, 0x39, 5]);
        assert_eq!(online[63], 0x17);
        let mut link = Script::new().expect(&request(), &[&online]);
        let reading = only(read_as(0x395A, 0x0006, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(72), Some(false)));

        let asleep = reply(&[8, 0x2E, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x5A, 0x39, 5]);
        assert_eq!(asleep[63], 0xCE);
        for r in [asleep, reply(&[8, 0x2E])] {
            let mut link = Script::new().expect(&request(), &[&r]);
            assert_eq!(state(read_as(0x395A, 0x0006, &mut link)), State::Away);
        }
        // 配對的是別的滑鼠
        let mut link = Script::new().expect(&request(), &[&online]);
        assert_eq!(state(read_as(0x395A, 0x0008, &mut link)), State::Silent);
        // 接線時的產品 ID 就是自己
        assert!(parse(&online, true, Some(5)).is_some());
        for (at, value) in [(5, 2), (6, 2), (63, 0), (1, 0)] {
            let mut bad = online.clone();
            bad[at] = value;
            assert_eq!(parse(&bad, false, Some(5)), None);
        }
        assert_eq!(parse(&online[..40], false, Some(5)), None);
    }
}
