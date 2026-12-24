//! ATK、VGN 與 VXE 鍵盤（320F、373B）：`EVision` 報告 04 的電源資訊 `1A`。
//!
//! 產品 ID 由多款鍵盤共用，產品字串不在表內就不送。同一個通道的其他指令會中斷輸入、
//! 寫入設定或重設裝置。

use deskkit_common::WirelessDeviceKind::Keyboard;

use super::{Style as Odm, Talk, is_cable, level, seen, staged};
use crate::interface::Bus;
use crate::link::{Link, LinkResult};
use crate::reading::State;
use crate::registry::{By, Entry, Place, Scene, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    /// 請求的第五個位元組
    read: u8,
    /// 最多等多久
    window: u64,
    /// 狀態欄的意義是否已知
    knows_charging: bool,
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    // 回覆會原樣帶回序號，藉此分辨是不是自己問的
    let [low, high, ..] = (link.now_ms() | 1).to_le_bytes();
    let request = [0x04, low, high, 0x1A, style.read];
    let once = Talk {
        tries: 1,
        gap: 0,
        window: style.window,
    };
    let state = once.ask(link, &request, |r| {
        if r.get(1..3)? != [low, high] {
            return None;
        }
        parse(r, style.knows_charging || !is_cable(scene))
    })?;
    Ok(state.unwrap_or(State::Silent))
}

fn parse(r: &[u8], knows_charging: bool) -> Option<State> {
    let [0x04, _, _, kind, _, a, b, busy, percent, stage, ..] = *r else {
        return None;
    };
    match kind {
        // 鍵盤睡著了
        0xFF => Some(State::Away),
        0x1A if busy >= 0xFE => Some(State::Away),
        0x1A if (a, b) != (0, 0) => None,
        0x1A if !knows_charging => Some(level(percent, None)),
        0x1A => match stage {
            0 => staged(percent, 0),
            1 | 2 => staged(percent, 1),
            3 => staged(percent, 2),
            _ => None,
        },
        _ => None,
    }
}

/// 品牌、名稱、請求的第五個位元組、接收器的產品字串、接線的產品字串。
type Row = (
    &'static str,
    &'static str,
    u8,
    &'static [&'static str],
    &'static [&'static str],
);

pub fn entries() -> Vec<Entry> {
    const SHARED: &[Row] = &[
        (
            "ATK",
            "V75X",
            0x00,
            &["ATK V75X 2.4G Dongle"],
            &["ATK V75X"],
        ),
        (
            "VGN",
            "N75 PRO",
            0x06,
            &["VGN N75 PRO 2.4G Dongle"],
            &["VGN N75 PRO"],
        ),
        ("VGN", "S99", 0x06, &["VGN S99 2.4G Dongle"], &["VGN S99"]),
        (
            "VGN",
            "V98 PRO",
            0x06,
            &["VGN V98 PRO 2.4G Dongle"],
            &["VGN V98pro"],
        ),
        (
            "VGN",
            "V98 PRO V2",
            0x06,
            &["VGN V98pro V2 2.4G Dongle"],
            &["VGN V98pro V2"],
        ),
        (
            "VGN",
            "VXE75",
            0x06,
            &["VGN VXE75 2.4G Dongle"],
            &["VGN VXE75"],
        ),
        (
            "VGN",
            "VXE75 V2",
            0x06,
            &["VGN VXE75 V2 2.4G Dongle"],
            &["VGN VXE75 V2"],
        ),
        (
            "VXE",
            "V87",
            0x06,
            &["VXE V87 2.4G Dongle"],
            &["VXE V87", "VXE V87 RGB"],
        ),
    ];
    let set = |len| {
        Spot::exact(0xFF1C, 0x0092)
            .out(0x04, exactly(len))
            .answer(0x04, Some((32, 64)))
            .over(Bus::Usb)
    };
    let make = |ids: (u16, u16), brand, name, style, text| Entry {
        vendor: ids.0,
        product: ids.1,
        brand,
        name,
        place: Place::Either(set(32), set(64)),
        // 查詢會重設接收器後方鍵盤的睡眠計時
        rest_mins: 10,
        ..seen(Keyboard, Odm::AtkKeyboard(style), set(64)).text(text)
    };
    let slow = |read| Style {
        read,
        // 約 1 秒後才回答
        window: 2_500,
        knows_charging: true,
    };
    let cable = |entry: Entry| Entry {
        by: By::Cable,
        rest_mins: 0,
        ..entry
    };
    let mut all = Vec::new();
    for (brand, name, byte, radio, wired) in SHARED {
        let one = |product, text| make((0x320F, product), brand, name, slow(*byte), text);
        all.push(one(0x5088, Text::OneOf(radio)));
        all.push(cable(one(0x5055, Text::OneOf(wired))));
    }
    // 接線時狀態欄的意義不明，只以連接方式判斷
    let rainy = Style {
        knows_charging: false,
        ..slow(0x00)
    };
    all.push(cable(make(
        (0x320F, 0x5055),
        "",
        "Rainy75",
        rainy,
        Text::OneOf(&["Rainy 75"]),
    )));
    // 沒有自己名稱的接收器：在介面 1 的才使用這一種狀態值，其餘見 `evision`
    let unnamed = set(64).mi(1);
    all.push(Entry {
        place: Place::Either(set(32).mi(1), unnamed),
        ..make(
            (0x320F, 0x5088),
            "ATK / VGN",
            "無線鍵盤",
            slow(0x06),
            Text::OneOf(&["Wireless Gaming Keyboard"]),
        )
    });
    let own = Style {
        window: 1_000,
        ..slow(0x00)
    };
    let long = Spot::exact(0xFF1C, 0x0092)
        .both(0x04, exactly(64))
        .over(Bus::Usb);
    for (product, name, text) in [
        (0x1012, "Z87", Text::OneOf(&["ATK Z87 Dongle"])),
        (0x305F, "V100", Text::OneOf(&["ATK V100 2.4G Dongle"])),
    ] {
        all.push(Entry {
            place: Place::One(long),
            ..make((0x373B, product), "ATK", name, own, text)
        });
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::entries as registry;
    use crate::testing::{Script, interface, only, padded, read_entry, state};

    fn find(product: u16, text: &str) -> Option<&'static Entry> {
        let hid = crate::HidInterface {
            number: Some(1),
            input_ids: vec![4],
            output_ids: vec![4],
            input_len: 64,
            output_len: 64,
            product_text: Some(text.to_string()),
            ..interface(
                if product >= 0x5000 { 0x320F } else { 0x373B },
                product,
                0xFF1C,
                0x92,
            )
        };
        let mut hits = registry()
            .iter()
            .filter(|e| e.locate(&[(0, &hid)]).is_some());
        let first = hits.next();
        assert!(hits.next().is_none(), "{text} 對上兩種");
        first
    }

    /// 測試腳本的時鐘從 0 起，序號固定為 1。
    fn ask(read: u8) -> Vec<u8> {
        vec![4, 1, 0, 0x1A, read]
    }

    fn reply(kind: u8, percent: u8, stage: u8) -> Vec<u8> {
        padded(&[4, 1, 0, kind, 6, 0, 0, 0, percent, stage], 64)
    }

    /// 規格範例：53% 充電、68% 放電、睡眠。
    #[test]
    fn answers_carry_our_own_number() {
        let vgn = find(0x5088, "VGN N75 PRO 2.4G Dongle").expect("VGN");
        let mut other = reply(0x1A, 99, 0);
        other[1] = 7;
        let mut link = Script::new().expect(&ask(6), &[&other, &reply(0x1A, 0x35, 1)]);
        let reading = only(read_entry(vgn, Bus::Usb, &[], &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(53), Some(true)));

        let z87 = find(0x1012, "ATK Z87 Dongle").expect("Z87");
        for (answer, expected) in [
            (reply(0x1A, 0x44, 0), level(68, Some(false))),
            (reply(0xFF, 0, 0), State::Away),
            (reply(0x1A, 0, 0), State::Silent),
            (reply(0x1A, 50, 4), State::Silent),
        ] {
            let mut link = Script::new().expect(&ask(0), &[&answer]);
            assert_eq!(state(read_entry(z87, Bus::Usb, &[], &mut link)), expected);
            assert_eq!(link.sent().len(), 1);
        }
        assert_eq!(
            parse(&reply(0x1A, 50, 3), true),
            Some(level(100, Some(true)))
        );
        assert_eq!(parse(&reply(0x1A, 50, 9), false), Some(level(50, None)));
        assert_eq!(parse(&reply(0x1A, 50, 0)[..9], true), None);
    }

    #[test]
    fn only_listed_product_strings_are_asked() {
        for (product, text, name) in [
            (0x5088, "ATK V75X 2.4G Dongle", "V75X"),
            (0x5055, "ATK V75X", "V75X"),
            (0x5055, "VGN V98pro", "V98 PRO"),
            (0x5055, "VGN V98pro V2", "V98 PRO V2"),
            (0x5055, "VXE V87 RGB", "V87"),
            (0x5055, "Rainy 75", "Rainy75"),
            (0x5088, "Wireless Gaming Keyboard", "無線鍵盤"),
            (0x305F, "ATK V100 2.4G Dongle", "V100"),
        ] {
            let entry = find(product, text).unwrap_or_else(|| unreachable!("{text}"));
            assert_eq!(entry.name, name);
            assert!(entry.needs_opt_in());
            assert_eq!(entry.rest_mins, if entry.by == By::Radio { 10 } else { 0 });
        }
        for (product, text) in [
            (0x5088, "ATK V75X"),
            (0x5055, "Wireless Gaming Keyboard"),
            (0x5088, ""),
            (0x1012, "ATK V100 2.4G Dongle"),
        ] {
            assert!(find(product, text).is_none(), "{text}");
        }
    }
}
