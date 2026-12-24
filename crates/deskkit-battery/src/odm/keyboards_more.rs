//! 鍵盤（第二輪補充）。查詢會重設部分鍵盤的睡眠計時，因此間隔拉長；
//! 全部要使用者開啟「嘗試讀取未實測的裝置」才會詢問。

use deskkit_common::WirelessDeviceKind::Keyboard;

use super::shared_mice::power_1a;
use super::{
    Model, Style as Odm, Talk, flagged, level, mchose, models, public, qmk, seen, sonix, staged,
};
use crate::link::{Link, LinkResult, byte, word_le};
use crate::reading::State;
use crate::registry::{Entry, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// `EVision` 電源查詢 `1A 00`
    Power1A,
    /// IQUNIX：回覆不帶編號，也沒有充電資訊
    Iqunix,
    /// 固定讀取位移 0 的區塊
    GlwFirst,
    /// `NuPhy` WH80 的接收器
    Wh80,
    /// MCHOSE V3 鍵盤的接收器：回覆寫明是哪一款
    McHoseV3,
    IChip,
}

/// 接收器約 1 秒後才回答。
const EVISION_MS: u64 = 2_500;

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let once = |window| Talk {
        tries: 1,
        gap: 0,
        window,
    };
    let state = match style {
        Style::Power1A => power_1a(link, 0x00, EVISION_MS, |percent, state| {
            Some(level(percent, Some(state != 0)))
        })?,
        Style::Iqunix => once(EVISION_MS).ask(link, &[0x04, 0x00, 0x00, 0x1A], |r| {
            let fine = r.starts_with(&[0x04, 0x00, 0x00, 0x1A]) && byte(r, 7)? == 1;
            fine.then(|| byte(r, 8).map(|percent| level(percent, None)))?
        })?,
        Style::GlwFirst => once(800).ask(link, &mchose::glw_request(0x05, 0), |r| {
            byte(mchose::glw_data(r, 0x05, 0)?, 32).map(flagged)
        })?,
        Style::Wh80 => {
            let request = [0x00, 0x55, 0x05, 0x00, 0x76, 0x36, 0x40];
            once(800).ask(link, &request, |r| {
                let percent = byte(mchose::glw_data(r, 0x05, 0x40)?, 32)?;
                Some(level(percent, None))
            })?
        }
        Style::McHoseV3 => {
            let request = mchose::request_4d(0x01, mchose::DEVICE_INFO, 0);
            once(800).ask(link, &request, mchose_v3)?
        }
        Style::IChip => once(800).ask(link, &[0x0A, 0x05], |r| {
            r.starts_with(&[0x0A, 0x05])
                .then(|| byte(r, 14).map(|percent| level(percent, None)))?
        })?,
    };
    Ok(state.unwrap_or(State::Silent))
}

fn mchose_v3(r: &[u8]) -> Option<State> {
    let data = mchose::frame_4d(r, mchose::DEVICE_INFO)?;
    if data == [0xFF] {
        return Some(State::Away);
    }
    if data.len() < 14 || word_le(data, 0)? != 0x3837 {
        return None;
    }
    let name = match word_le(data, 2)? {
        0x2023 => "MCHOSE K87 V3",
        0x2025 => "MCHOSE G98 V3",
        _ => return None,
    };
    let (online, stage, percent) = (data[10], data[11], data[12]);
    if online == 0 {
        return Some(State::Away);
    }
    let mut result = staged(percent, stage)?;
    if let State::Level(reading) = &mut result {
        reading.name = Some(name.to_string());
    }
    Some(result)
}

pub fn entries() -> Vec<Entry> {
    const POWER: &[Model] = &[
        ("Akko", "無線鍵盤", &[0x320F_5152], &[]),
        ("Ducky", "One X", &[0x3233_0018, 0x3233_001A], &[]),
        ("Ducky", "One X Mini", &[0x3233_001C], &[]),
        ("ENDORFY", "Celeris 1800", &[0x3738_00BB, 0x3738_00BD], &[]),
        ("ENDORFY", "Thock V2", &[0x3738_00C7], &[]),
        ("ENDORFY", "Thock V2 75%", &[0x3738_00C5], &[]),
        ("ENDORFY", "Thock V2 Compact", &[0x3738_00C3], &[]),
        ("ENDORFY", "Thock V2 TKL", &[0x3738_00C1], &[]),
        ("FL ESPORTS", "CMK NX108", &[0x320F_50BD], &[]),
        ("HATOR", "Icefall Mecha TKL", &[0x379A_0903], &[]),
        ("Lenovo", "Legion K7", &[0x17EF_614B], &[]),
        ("Lenovo", "小新 K5 Pro", &[0x17EF_61A2], &[]),
        ("Redragon", "K552 Wireless", &[0x320F_22AA], &[]),
        ("Redragon", "K719 PRO", &[0x320F_511C], &[]),
        ("Varmilo", "無線鍵盤", &[0x3783_9001], &[]),
        ("VGN", "S87", &[0x373B_1029], &[0x373B_1028]),
        ("小米", "MK71 Pro", &[0x2717_50A9], &[]),
        (
            "",
            "",
            &[0x320F_50A0, 0x320F_50C1, 0x320F_50E5, 0x320F_5125],
            &[],
        ),
    ];
    const GLW: &[Model] = &[
        ("MCHOSE", "2.4G 無線鍵盤", &[0x3837_3033], &[]),
        ("MCHOSE", "G75 V2", &[], &[0x3837_2021]),
        ("MCHOSE", "G87 V2", &[], &[0x3837_2015]),
        ("MCHOSE", "K99 V3", &[], &[0x3837_2020]),
        ("MCHOSE", "Mix 87-III", &[0x3837_300D], &[]),
    ];
    const LIGHT87: &[Model] = &[("", "Yunzii B87 / MageGee Light87", &[0x056D_C077], &[])];
    let make = |style, spot| seen(Keyboard, Odm::KeyboardMore(style), spot).rest(10);
    let power = Spot::exact(0xFF1C, 0x0092).both(0x04, exactly(64));
    let desktop = Spot::exact(0x0001, 0x0000).both(0x00, exactly(65));
    let v3 = Spot::exact(0xFF80, 0x0001).both(0x4D, exactly(64));
    let ichip = Spot::exact(0xFF00, 0x0001)
        .mi(1)
        .both(0x0A, exactly(64))
        .feat_len(0);
    let sonix = |style| {
        let spot = Spot::exact(0xFF60, 0x0061).mi(3).both(0x00, exactly(33));
        seen(Keyboard, Odm::Sonix(style), spot).rest(10)
    };
    let value = seen(
        Keyboard,
        Odm::Qmk(qmk::Style::CustomValue),
        Spot::exact(0xFF60, 0x0061).both(0x00, exactly(33)),
    )
    .rest(10);
    [
        models(make(Style::Power1A, power), POWER),
        models(
            make(Style::Iqunix, power),
            &[("IQUNIX", "2.4G 無線鍵盤", &[0x320F_5048], &[])],
        ),
        models(make(Style::GlwFirst, desktop), GLW),
        // 接上充電線後接收器固定回報 100%
        models(
            make(Style::Wh80, desktop).plug(0xA011),
            &[("NuPhy", "WH80", &[0x19F5_8F01], &[])],
        ),
        models(
            seen(Keyboard, Odm::McHose(mchose::Style::NuPhy), desktop.mi(3)).rest(10),
            &[("NuPhy", "Kick75 IO", &[], &[0x19F5_2620])],
        ),
        models(
            make(Style::McHoseV3, v3).rest(3),
            &[("MCHOSE", "V3 無線鍵盤", &[0x3837_1015], &[])],
        ),
        models(
            public(Keyboard, Odm::KeyboardMore(Style::IChip), ichip)
                .untested()
                .rest(10),
            LIGHT87,
        ),
        models(
            sonix(sonix::Style::Command20).text(Text::Product("AJAZZ AK820 MAX 2.4G")),
            &[("AJAZZ", "AK820 MAX", &[0x05AC_024F], &[])],
        ),
        models(
            sonix(sonix::Style::Command20).text(Text::Has(&["X87"])),
            &[("EWEADN", "X87", &[0x0C45_FEFE], &[])],
        ),
        models(
            sonix(sonix::Style::F99Max).text(Text::Product("F99 MAX Dongle")),
            &[("AULA", "F99 MAX", &[0x05AC_024F], &[])],
        ),
        models(
            value.text(Text::Product("URX Core75 Wireless")),
            &[("URX", "Core75 Wireless", &[0x36B0_3002], &[])],
        ),
        models(
            value.text(Text::Product("EVO80 2.4G")),
            &[("", "EVO80", &[0x36B0_3002], &[])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Protocol, entries as all};
    use crate::testing::{Script, only, padded, read_as, read_entry, state};

    #[test]
    fn evision_examples() {
        for (value, stage, charging) in [(0x4D, 0, false), (0x21, 1, true)] {
            let reply = padded(&[4, 1, 0, 0x1A, 0, 0, 0, 0, value, stage], 64);
            let mut link = Script::new().expect(&[4, 1, 0, 0x1A, 0], &[&reply]);
            let got = only(read_as(0x3738, 0x00BB, &mut link));
            assert_eq!((got.percent, got.charging), (Some(value), Some(charging)));
        }
        let reply = padded(&[4, 0, 0, 0x1A, 0, 0, 0, 1, 0x56, 1], 64);
        let mut link = Script::new().expect(&[4, 0, 0, 0x1A], &[&reply]);
        let got = only(read_as(0x320F, 0x5048, &mut link));
        assert_eq!((got.percent, got.charging), (Some(86), None));
    }

    #[test]
    fn glw_and_wh80_examples() {
        let block = |offset: u8, value: u8| {
            let mut r = vec![0; 65];
            let length = if offset == 0 { 0x38 } else { 0x36 };
            r[..7].copy_from_slice(&[0, 0xAA, 5, 0, 0, length, offset]);
            r[41] = value;
            r[4] = crate::link::sum(&r[5..9 + usize::from(length)]);
            r
        };
        let ask: &[u8] = &[0, 0x55, 5, 0, 0x38, 0x38, 0, 0];
        for (value, percent, charging) in [(0xBC, 60, true), (0x1F, 31, false)] {
            let mut link = Script::new().expect(ask, &[&block(0, value)]);
            let got = only(read_as(0x3837, 0x3033, &mut link));
            assert_eq!((got.percent, got.charging), (Some(percent), Some(charging)));
        }
        let ask: &[u8] = &[0, 0x55, 5, 0, 0x76, 0x36, 0x40];
        let mut link = Script::new().expect(ask, &[&block(0x40, 0x43)]);
        let got = only(read_as(0x19F5, 0x8F01, &mut link));
        assert_eq!((got.percent, got.charging), (Some(67), None));
    }

    /// 規格範例：G98 V3，53% 充電。
    #[test]
    fn the_mchose_receiver_names_its_keyboard() {
        let ask: &[u8] = &[0x4D, 1, 1, 0, 0, 9, 0, 0, 8];
        let reply = padded(
            &[
                0x4D, 1, 1, 0x14, 0, 9, 0, 0, 0x37, 0x38, 0x25, 0x20, 3, 0, 0, 0, 0, 0, 2, 1, 0x35,
                0, 0, 0, 0, 0, 0, 0, 0x23,
            ],
            64,
        );
        let mut link = Script::new().expect(ask, &[&reply]);
        let got = only(read_as(0x3837, 0x1015, &mut link));
        assert_eq!((got.percent, got.charging), (Some(53), Some(true)));
        assert_eq!(got.name.as_deref(), Some("MCHOSE G98 V3"));
        let mut other = reply;
        other[10] = 0x26;
        other[28] ^= 0x25 ^ 0x26;
        let mut link = Script::new().expect(ask, &[&other]);
        assert_eq!(state(read_as(0x3837, 0x1015, &mut link)), State::Silent);
    }

    #[test]
    fn shared_ids_need_their_exact_name() {
        let named = |product: u16, protocol: Protocol, text: &str| {
            all()
                .iter()
                .find(|e| {
                    e.product == product
                        && e.protocol == protocol
                        && matches!(e.text, Text::Product(want) if want == text)
                })
                .expect("對照表")
        };
        let ask = [0, 0xAA, 0x10, 0x18, 0, 0, 0, 0];
        let last = [0, 0xAA, 0x10, 0x18, 0x18, 0, 0, 1];
        let f99 = named(
            0x024F,
            Protocol::Odm(Odm::Sonix(sonix::Style::F99Max)),
            "F99 MAX Dongle",
        );
        let mut reply = vec![0; 33];
        (reply[1], reply[2]) = (0x55, 0x10);
        reply[13..17].copy_from_slice(&[0x45, 0x0C, 0x0A, 0x80]);
        (reply[26], reply[27]) = (0x0F, 1);
        let mut link = Script::new()
            .expect(&ask, &[&reply])
            .expect(&last, &[&reply]);
        let got = only(read_entry(f99, crate::Bus::Usb, &[], &mut link));
        link.finished();
        assert_eq!((got.percent, got.charging), (Some(15), Some(true)));
        // 內容不認得也要送完第二包；沒有回答就不送
        reply[13] = 0;
        let mut link = Script::new().expect(&ask, &[&reply]).expect(&last, &[]);
        let got = state(read_entry(f99, crate::Bus::Usb, &[], &mut link));
        link.finished();
        assert_eq!(got, State::Unfit);
        let mut quiet = Script::new().expect(&ask, &[]);
        read_entry(f99, crate::Bus::Usb, &[], &mut quiet);
        assert_eq!(quiet.sent().len(), 1);

        let core = named(
            0x3002,
            Protocol::Odm(Odm::Qmk(qmk::Style::CustomValue)),
            "URX Core75 Wireless",
        );
        let mut link = Script::new().expect(&[0, 8, 0, 7], &[&padded(&[0, 8, 0, 7, 0x4A], 33)]);
        let got = only(read_entry(core, crate::Bus::Usb, &[], &mut link));
        assert_eq!(got.percent, Some(74));
    }

    /// 規格範例：71%、5%。
    #[test]
    fn i_chip() {
        for (value, percent) in [(0x47, 71), (5, 5)] {
            let mut reply = vec![0; 64];
            (reply[0], reply[1], reply[14], reply[15]) = (0x0A, 5, value, 0x22);
            let mut link = Script::new().expect(&[0x0A, 5], &[&reply]);
            let got = only(read_as(0x056D, 0xC077, &mut link));
            assert_eq!(got.percent, Some(percent));
        }
    }
}
