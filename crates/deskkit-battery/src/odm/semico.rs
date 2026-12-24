//! Semico 1A2C（AJAZZ、LANGTU、ThundeRobot ML7）與 Dareu A98。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::{Style as Odm, Talk, level, models, seen};
use crate::engine::Access;
use crate::link::{Link, LinkResult, body, byte};
use crate::reading::{State, share};
use crate::registry::{Entry, Scene, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Usual,
    Ml7,
    A98,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::A98 => Access::FeatureOnly,
            _ => Access::Converse,
        }
    }
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let once = |window| Talk {
        tries: 1,
        gap: 0,
        window,
    };
    let state = match style {
        // 有線時約 3 秒才回應，重寫會讓計時重來
        Style::Usual => {
            let request = [0x00, 0xAA, 0x55, 0xCC, 0x33, 0x0E];
            once(6 * 600).ask(link, &request, |r| {
                let p = body(r).strip_prefix(&[0xAA, 0x55, 0xCC, 0x33, 0x0E])?;
                let (percent, mode, charging) = (byte(p, 0)?, byte(p, 1)?, byte(p, 2)?);
                Some(if mode == 0 {
                    State::Away
                } else {
                    level(percent, Some(charging != 0 || mode == 3))
                })
            })?
        }
        Style::Ml7 => {
            let mut state = None;
            for (last, window) in [(0xBC, 6 * 50), (0x04, 6 * 300)] {
                let request = [0x00, 0x2B, 0xAA, 0x55, 0xCC, 0x33, 0x03, last];
                state = once(window).ask(link, &request, |r| match *body(r) {
                    [0xAA, 0x55, 0xCC, 0x33, 0xFD, percent, 0x01, ..] => Some(level(percent, None)),
                    _ => None,
                })?;
                if state.is_some() {
                    break;
                }
            }
            state
        }
        Style::A98 => a98(link, scene)?,
    };
    Ok(state.unwrap_or(State::Silent))
}

fn a98(link: &mut dyn Link, scene: &Scene) -> LinkResult<Option<State>> {
    // 使用裝置宣告的報告 ID；宣告了好幾個就分不出來
    let id = match *scene.feature_ids {
        [] => 0,
        [id] => id,
        _ => return Ok(None),
    };
    let poll = super::Poll {
        first: 25,
        gap: 25,
        reads: 4,
    };
    poll.ask(link, &[id, 0x10, 0x04, 0x07, 0x80], |r| {
        let p = r.get(1..)?;
        let (stage, now, most) = (byte(p, 6)?, byte(p, 7)?, byte(p, 8)?);
        let percent = if matches!(most, 2..=99) {
            share(u32::from(now), u32::from(most))
        } else {
            now
        };
        (p[0] & 0x0F == 2).then(|| level(percent, Some(stage == 1 || stage == 2)))
    })
}

pub fn entries() -> Vec<Entry> {
    let framed = |page, usage| Spot::exact(page, usage).both(0x00, exactly(65)).feat_len(0);
    let ff02 = framed(0xFF02, 0x0002);
    let keyboard = |spot| seen(Keyboard, Odm::Semico(Style::Usual), spot);
    let ml7 = seen(Mouse, Odm::Semico(Style::Ml7), ff02.mi(0))
        .text(Text::OneOf(&["ML7", "ML7 Driver 2.4G"]))
        .held();
    let a98 = Spot::exact(0x000C, 0x0001).feat_len(65);
    [
        // 同一個產品 ID 也是 ML7 滑鼠的接收器：讀不到產品字串就不問
        models(
            keyboard(ff02).text(Text::Without("ML7")),
            &[("AJAZZ", "AK820 Max / Plus", &[0x1A2C_8FFF], &[])],
        ),
        models(
            keyboard(ff02),
            &[("LANGTU", "L99", &[], &[0x1A2C_B002, 0x1A2C_B807])],
        ),
        models(
            keyboard(framed(0xFF01, 0x0001)),
            &[("Semico", "2.4G 無線鍵盤", &[0x1A2C_7FFF], &[])],
        ),
        models(ml7, &[("ThundeRobot", "ML7", &[0x1A2C_8FFF], &[])]),
        models(
            seen(Keyboard, Odm::Semico(Style::A98), a98),
            &[("DAREU", "A98", &[0x260D_0037], &[])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, entry, only, padded, read_as, read_entry, state};

    /// 規格範例：87%，2.4G。
    /// 長度包含報告 ID：只支援 00 加 64 位元組。
    #[test]
    fn only_the_65_byte_form_is_opened() {
        for entry in entries() {
            if entry.name == "A98" {
                continue;
            }
            let (page, usage) = if entry.product == 0x7FFF {
                (0xFF01, 1)
            } else {
                (0xFF02, 2)
            };
            let fits = |len| {
                let text = if entry.name == "ML7" {
                    "ML7"
                } else {
                    "Keyboard"
                };
                let hid = crate::HidInterface {
                    number: Some(0),
                    input_ids: vec![0],
                    output_ids: vec![0],
                    input_len: len,
                    output_len: len,
                    product_text: Some(text.to_string()),
                    ..crate::testing::interface(entry.vendor, entry.product, page, usage)
                };
                entry.locate(&[(0, &hid)]).is_some()
            };
            assert!(fits(65) && !fits(64), "{}", entry.name);
        }
    }

    #[test]
    fn keyboards_are_asked_once() {
        let ask: &[u8] = &[0, 0xAA, 0x55, 0xCC, 0x33, 0x0E];
        let head = [
            0, 0xAA, 0x55, 0xCC, 0x33, 0x0E, 0x57, 1, 0, 0x1A, 0x2C, 0xB8, 7,
        ];
        let mut reply = padded(&head, 65);
        let mut link = Script::new().expect(ask, &[&reply]);
        let reading = only(read_as(0x1A2C, 0x7FFF, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(87), Some(false)));
        reply[7] = 0;
        let mut link = Script::new().expect(ask, &[&reply]);
        assert_eq!(state(read_as(0x1A2C, 0x7FFF, &mut link)), State::Away);
        let mut quiet = Script::new().expect(ask, &[]);
        assert_eq!(state(read_as(0x1A2C, 0x7FFF, &mut quiet)), State::Silent);
        assert_eq!(quiet.sent().len(), 1);
    }

    /// 規格範例：44%。
    #[test]
    fn ml7_shares_the_receiver_id() {
        let ml7 = entry(0x1A2C, 0x8FFF, 1);
        assert!(ml7.needs_opt_in() && ml7.text != Text::Any);
        let reply = padded(&[0, 0xAA, 0x55, 0xCC, 0x33, 0xFD, 0x2C, 1], 65);
        let mut link = Script::new()
            .expect(&[0, 0x2B, 0xAA, 0x55, 0xCC, 0x33, 3, 0xBC], &[])
            .expect(&[0, 0x2B, 0xAA, 0x55, 0xCC, 0x33, 3, 4], &[&reply]);
        let reading = only(read_entry(ml7, crate::Bus::Usb, &[], &mut link));
        assert_eq!(reading.percent, Some(44));
    }

    /// 規格範例：4 格中的 3 格 → 75%。
    #[test]
    fn a98_reports_steps() {
        let reply = padded(&[0, 0x12, 0, 0, 0, 0, 0, 0, 3, 4], 65);
        let mut link = Script::new()
            .expect_feature(&[0, 0x10, 4, 7, 0x80])
            .fetch(0, &reply);
        assert_eq!(only(read_as(0x260D, 0x0037, &mut link)).percent, Some(75));
    }
}
