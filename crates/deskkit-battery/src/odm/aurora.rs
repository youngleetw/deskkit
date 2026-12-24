//! 65 位元組 feature 協定（LAMZU、WLmouse、LunaFury、Oyrein、ThundeRobot 等）。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Style as Odm, is_cable, level, models, public, seen};
use crate::link::{Link, LinkResult, body, byte};
use crate::reading::State;
use crate::registry::{Entry, Scene, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Usual,
    /// Oyrein、`LunaFury`：有線與無線的目標不同，睡眠另有代碼；`first` 為第一次讀取前的等待
    Targeted {
        first: u64,
    },
    /// 睡眠時立刻回覆 A0，成功有兩種代碼
    Akitsu,
    /// 可能回覆較短的格式
    Short,
}

/// 尚未就緒的回覆持續這麼久代表滑鼠睡著了。
const NOT_READY_MS: u64 = 500;

enum Reply {
    Done(State),
    /// 還沒有答案
    Pending,
    /// 上一個指令留下的回覆
    Stale,
}

fn parse(r: &[u8], style: Style, target: u8) -> Option<Reply> {
    if style == Style::Short {
        if let [0x03, 0x00, percent, charging, ..] = *body(r) {
            return Some(Reply::Done(level(percent, Some(charging != 0))));
        }
    }
    let targeted = matches!(style, Style::Targeted { .. });
    let (charging, percent) = (byte(r, 7)?, byte(r, 8)?);
    let echoed = r.get(4..7)? == [0x02, 0x00, 0x83] && (!targeted || byte(r, 3)? == target);
    Some(match byte(r, 1)? {
        0xA0 if style == Style::Akitsu => Reply::Done(State::Away),
        0xA4 if targeted && charging == 0 && percent == 0 => Reply::Done(State::Away),
        0xA0 => Reply::Pending,
        0xA1 if !echoed => Reply::Stale,
        0xA2 if !echoed && style == Style::Akitsu => Reply::Stale,
        0xA1 if targeted && target != 0 && percent == 0 => Reply::Done(State::Away),
        // 充電中回報 100 不代表充飽
        0xA1 if targeted && charging == 1 => Reply::Done(level(percent.min(99), Some(true))),
        0xA1 => Reply::Done(level(percent, Some(charging == 1))),
        0xA2 if style == Style::Akitsu => Reply::Done(level(percent, Some(charging == 1))),
        _ => Reply::Done(State::Unfit),
    })
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let targeted = matches!(style, Style::Targeted { .. });
    let target = if targeted && is_cable(scene) { 0 } else { 2 };
    let first = match style {
        Style::Targeted { first } => first,
        _ => 100,
    };
    let mut state = State::Silent;
    'send: for _ in 0..2 {
        link.set_feature(&[0, 0, 0, target, 0x02, 0x00, 0x83])?;
        link.pause(first)?;
        let start = link.now_ms();
        let mut leftovers = 0;
        while link.now_ms().saturating_sub(start) < NOT_READY_MS {
            match parse(&link.get_feature(0)?, style, target) {
                Some(Reply::Done(done)) => return Ok(done),
                Some(Reply::Pending) => state = State::Away,
                Some(Reply::Stale) | None => {
                    leftovers += 1;
                    if leftovers > 1 {
                        continue 'send;
                    }
                }
            }
            link.pause(50)?;
        }
        // 尚未就緒時重送只會吵醒滑鼠
        break;
    }
    Ok(state)
}

pub fn entries() -> Vec<Entry> {
    const PUBLIC: &[Model] = &[
        ("Attack Shark", "R5 Ultra", &[0x373E_0047], &[]),
        ("LAMZU", "Maya X 8K", &[0x373E_001E], &[0x373E_001C]),
    ];
    const LAMZU: &[Model] = &[
        ("LAMZU", "INCA 8K", &[0x37B0_0010], &[0x37B0_0009]),
        ("LAMZU", "Maya Champion", &[0x37B0_0015], &[0x37B0_0011]),
        (
            "LAMZU",
            "Paro",
            &[0x37B0_000D, 0x37B0_0001, 0x37B0_0007, 0x37B0_000E],
            &[],
        ),
    ];
    const AKITSU: &[Model] = &[
        ("Arbiter Studio", "Akitsu", &[0x373E_000A], &[0x373E_0009]),
        (
            "Arbiter Studio",
            "Akitsu 3950",
            &[0x373E_0039],
            &[0x373E_0038],
        ),
        (
            "Arbiter Studio",
            "Akitsu Medium",
            &[0x373E_0067],
            &[0x373E_0066],
        ),
    ];
    const LUNA: &[Model] = &[
        ("LunaFury", "LUNA33", &[0x373E_0033], &[0x373E_0032]),
        ("LunaFury", "LUNA33 EVO", &[0x373E_0084], &[0x373E_0054]),
    ];
    const OYREIN: &[Model] = &[("Oyrein", "PONG ZERO", &[0x373E_0086], &[0x373E_0085])];
    const X7S: &[Model] = &[
        ("ThundeRobot", "X7s Pro", &[0x3973_0210, 0x3973_0211], &[]),
        ("ThundeRobot", "X7s Ultra", &[0x3973_0214, 0x3973_0215], &[]),
    ];
    const WLMOUSE: &[Model] = &[("WLmouse", "Beast X 8K", &[0x36A7_A883], &[0x36A7_A884])];
    const GLORIOUS: &[Model] = &[("Glorious", "Model O Wireless", &[0x258A_2022], &[])];

    let feature = |spot: Spot| spot.feat(0, exactly(65));
    let settings = feature(Spot::exact(0xFFFF, 0x0000));
    let bare = settings.in_len(0).out_len(0);
    let make = |style, spot| seen(Mouse, Odm::Aurora(style), spot);
    let known = |spot| public(Mouse, Odm::Aurora(Style::Usual), spot);
    let targeted = |first| make(Style::Targeted { first }, bare.mi(2));
    let x7s = feature(Spot::exact(0xFFA0, 0x0002));
    let glorious = make(Style::Short, feature(Spot::page(0xFFA0))).held();
    [
        models(known(bare), PUBLIC),
        models(known(settings), LAMZU),
        models(make(Style::Usual, settings), WLMOUSE),
        models(make(Style::Akitsu, bare), AKITSU),
        models(targeted(200), LUNA),
        models(targeted(100), OYREIN),
        models(make(Style::Short, x7s), X7S),
        models(glorious, GLORIOUS),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    const ASK: &[u8] = &[0, 0, 0, 2, 2, 0, 0x83];

    fn reply(status: u8, charging: u8, percent: u8) -> Vec<u8> {
        padded(&[0, status, 0, 2, 2, 0, 0x83, charging, percent], 65)
    }

    /// 規格範例：66% 充電。
    #[test]
    fn waits_for_the_answer_and_skips_the_previous_command() {
        let stale = padded(&[0, 0xA1, 0, 2, 2, 0, 0x81, 0, 9], 65);
        let mut link = Script::new()
            .expect_feature(ASK)
            .fetch(0, &reply(0xA0, 0, 0))
            .fetch(0, &stale)
            .fetch(0, &reply(0xA1, 1, 0x42));
        let reading = only(read_as(0x373E, 0x001E, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(66), Some(true)));
        link.finished();
    }

    #[test]
    fn a_sleeping_mouse_never_gets_ready() {
        let mut link = Script::new().expect_feature(ASK);
        for _ in 0..10 {
            link = link.fetch(0, &reply(0xA0, 0, 0));
        }
        assert_eq!(state(read_as(0x373E, 0x001E, &mut link)), State::Away);
        assert_eq!(link.sent().len(), 1, "不重送");
        let mut akitsu = Script::new()
            .expect_feature(ASK)
            .fetch(0, &reply(0xA0, 0, 0));
        assert_eq!(state(read_as(0x373E, 0x000A, &mut akitsu)), State::Away);
    }

    #[test]
    fn targets_and_variants() {
        // 規格範例：Oyrein 有線的目標是 00
        let mut answer = reply(0xA1, 1, 100);
        answer[3] = 0;
        let mut link = Script::new()
            .expect_feature(&[0, 0, 0, 0, 2, 0, 0x83])
            .fetch(0, &answer);
        assert_eq!(only(read_as(0x373E, 0x0085, &mut link)).percent, Some(99));
        for asleep in [reply(0xA4, 0, 0), reply(0xA1, 0, 0)] {
            let mut link = Script::new().expect_feature(ASK).fetch(0, &asleep);
            assert_eq!(state(read_as(0x373E, 0x0086, &mut link)), State::Away);
        }
        let short = padded(&[0, 3, 0, 55, 1], 65);
        let mut link = Script::new().expect_feature(ASK).fetch(0, &short);
        assert_eq!(only(read_as(0x3973, 0x0210, &mut link)).percent, Some(55));
    }

    #[test]
    fn errors_and_impossible_levels() {
        for (status, percent) in [(0xA3, 50), (0xA1, 101)] {
            let mut link = Script::new()
                .expect_feature(ASK)
                .fetch(0, &reply(status, 0, percent));
            assert_eq!(state(read_as(0x373E, 0x001E, &mut link)), State::Unfit);
        }
        assert!(parse(&[0, 0xA1, 0], Style::Usual, 2).is_none());
    }
}
