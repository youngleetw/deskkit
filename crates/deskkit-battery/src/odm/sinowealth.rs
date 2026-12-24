//! `WLMouse`（36A7）與 Glorious（258A）：65 位元組 feature 協定的兩種變化，
//! 以及 Glorious 第二代無線（093A），後者只能收聽。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Style as Odm, level, models, public};
use crate::engine::Access;
use crate::interface::Bus;
use crate::link::{Link, LinkResult, latest};
use crate::reading::{Reading, State};
use crate::registry::{Entry, Place, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    WlMouse,
    Glorious,
    /// 接收器自行推送；任何讀取要求都會卡到逾時
    GloriousPush,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::GloriousPush => Access::Standby,
            _ => Access::FeatureOnly,
        }
    }
}

/// 讀取電量。第 7 個位元組的最高位元為 0 就會變成寫入，因此寫成常數。
const ASK: [u8; 65] = {
    let mut request = [0; 65];
    (request[3], request[4], request[6]) = (0x02, 0x02, 0x83);
    request
};

enum Reply {
    Done(State),
    /// 正在喚醒滑鼠
    Waking,
    /// 這個請求還沒有結果
    Pending,
    /// 上一個指令留下的回覆
    Stale,
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    match style {
        Style::WlMouse => wlmouse(link),
        Style::Glorious => glorious(link),
        Style::GloriousPush => Ok(latest(link, pushed)?.unwrap_or(State::Silent)),
    }
}

/// 請求的回聲相符時，充電欄位與百分比。
fn answer(r: &[u8]) -> Option<(bool, u8)> {
    match *r {
        [_, _, _, _, 0x02, 0x00, 0x83, charging, percent, ..] => Some((charging == 1, percent)),
        _ => None,
    }
}

fn wlmouse(link: &mut dyn Link) -> LinkResult<State> {
    for _ in 0..2 {
        link.set_feature(&ASK)?;
        let mut foreign = false;
        for _ in 0..6 {
            link.pause(60)?;
            match wl_reply(&link.get_feature(0)?) {
                Reply::Done(state) => return Ok(state),
                Reply::Stale => foreign = true,
                Reply::Waking | Reply::Pending => foreign = false,
            }
        }
        // 只有一直讀到別人的回覆時才重送；沒有回應代表滑鼠睡著或關機
        if !foreign {
            break;
        }
    }
    Ok(State::Silent)
}

fn wl_reply(r: &[u8]) -> Reply {
    match (r.get(1), answer(r)) {
        (Some(0xA0), _) => Reply::Done(State::Away),
        (Some(0xA1 | 0xA2), None) => Reply::Stale,
        (Some(0xA1 | 0xA2), Some((charging, percent))) => {
            Reply::Done(level(percent, Some(charging)))
        }
        _ => Reply::Pending,
    }
}

fn glorious(link: &mut dyn Link) -> LinkResult<State> {
    link.set_feature(&ASK)?;
    link.pause(50)?;
    let mut reply = glorious_reply(&link.get_feature(0)?);
    match reply {
        Reply::Waking => {
            link.pause(400)?;
            link.set_feature(&ASK)?;
            link.pause(50)?;
            reply = glorious_reply(&link.get_feature(0)?);
        }
        Reply::Stale => {
            link.pause(50)?;
            reply = glorious_reply(&link.get_feature(0)?);
        }
        _ => {}
    }
    Ok(match reply {
        Reply::Done(state) => state,
        Reply::Waking => State::Away,
        Reply::Pending | Reply::Stale => State::Silent,
    })
}

fn glorious_reply(r: &[u8]) -> Reply {
    match (r.get(1), answer(r)) {
        (Some(0xA0), _) => Reply::Waking,
        (Some(0xA1), None) => Reply::Stale,
        (Some(0xA1), Some((charging, percent))) => Reply::Done(level(percent, Some(charging))),
        (Some(0xA4), _) => Reply::Done(State::Away),
        _ => Reply::Pending,
    }
}

/// 主動送出的報告：`FB` 為電量，第四個位元組只是交替，不是充電。
fn pushed(r: &[u8]) -> Option<State> {
    match *r {
        [0x06, 0xFB, percent @ 1..=100, ..] => Some(State::Level(Reading::percent(percent))),
        _ => None,
    }
}

pub fn entries() -> Vec<Entry> {
    const WLMOUSE: &[Model] = &[
        ("WLMouse", "Beast G", &[0x36A7_A860], &[0x36A7_A861]),
        ("WLMouse", "Beast MAX", &[0x36A7_A880], &[0x36A7_A881]),
        ("WLMouse", "Beast MIAO", &[0x36A7_A866], &[0x36A7_A867]),
        ("WLMouse", "Beast X 8K", &[0x36A7_A883], &[0x36A7_A884]),
        ("WLMouse", "Beast X Mini", &[0x36A7_A885], &[0x36A7_A886]),
        (
            "WLMouse",
            "Beast X Mini Pro",
            &[0x36A7_A868],
            &[0x36A7_A869],
        ),
        ("WLMouse", "Beast X Pro", &[0x36A7_A870], &[0x36A7_A871]),
        ("WLMouse", "Beast X V2", &[0x36A7_A856], &[0x36A7_A857]),
        ("WLMouse", "HUAN", &[], &[0x36A7_A864]),
        ("WLMouse", "HUAN M", &[], &[0x36A7_A859]),
        ("WLMouse", "STRIDER", &[0x36A7_A872], &[0x36A7_A873]),
        ("WLMouse", "Sword X 8K", &[0x36A7_A878], &[0x36A7_A879]),
        ("WLMouse", "YING", &[0x36A7_A874], &[0x36A7_A875]),
        // 多款共用的接收器，讀取時分不出型號
        ("WLMouse", "無線滑鼠", &[0x36A7_A863, 0x36A7_A882], &[]),
    ];
    const GLORIOUS: &[Model] = &[
        (
            "Glorious",
            "Model D- Wireless",
            &[0x258A_2025],
            &[0x258A_2014],
        ),
        (
            "Glorious",
            "Model D 2 PRO",
            &[0x258A_2034, 0x258A_2036],
            &[0x258A_201A],
        ),
        (
            "Glorious",
            "Model D Wireless",
            &[0x258A_2023],
            &[0x258A_2012],
        ),
        (
            "Glorious",
            "Model O- Wireless",
            &[0x258A_2024],
            &[0x258A_2013],
        ),
        ("Glorious", "Model O 2 Wireless", &[0x258A_2033], &[]),
        (
            "Glorious",
            "Model O Wireless",
            &[0x258A_2022],
            &[0x258A_2011],
        ),
    ];
    const PUSH: &[Model] = &[
        ("Glorious", "Model D 2 Wireless", &[0x093A_824D], &[]),
        ("Glorious", "Model O 2 Mini Wireless", &[0x093A_826D], &[]),
        (
            "Glorious",
            "Model O 2 Wireless",
            &[0x093A_822A, 0x093A_822D],
            &[],
        ),
    ];
    let make = |style, spot| public(Mouse, Odm::Sinowealth(style), spot);
    let feature = |spot: Spot| spot.feat(0x00, exactly(65)).over(Bus::Usb);
    let wlmouse = feature(Spot::exact(0xFFFF, 0x0000));
    // usage 沒有公開紀錄：兩種 usage page 合計只能有一個集合
    let page = |page| feature(Spot::page(page).mi(2));
    let glorious = Entry {
        place: Place::Either(page(0xFFA0), page(0xFFFF)),
        ..make(Style::Glorious, page(0xFFA0)).untested()
    };
    let push = make(
        Style::GloriousPush,
        Spot::exact(0xFF00, 0xFF00)
            .mi(1)
            .answer(0x06, exactly(8))
            .over(Bus::Usb),
    );
    [
        models(make(Style::WlMouse, wlmouse).untested(), WLMOUSE),
        models(glorious, GLORIOUS),
        models(push.observed(), PUSH),
        models(
            push.plug(0x821A),
            &[("Glorious", "Model I 2 Wireless", &[0x093A_821D], &[])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, entry, interface, only, padded, read_as, state};

    fn reply(status: u8, charging: u8, percent: u8) -> Vec<u8> {
        padded(&[0, status, 0, 2, 2, 0, 0x83, charging, percent], 65)
    }

    /// 規格範例：34% 放電（A2）、71% 充電（A1）。
    #[test]
    fn wlmouse_answers() {
        assert_eq!(ASK[..7], [0, 0, 0, 2, 2, 0, 0x83]);
        let stale = padded(&[0, 0xA1, 0, 2, 2, 0, 0x81, 0, 9], 65);
        for (answer, percent, charging) in [
            (reply(0xA2, 0, 0x22), 34, false),
            (reply(0xA1, 1, 0x47), 71, true),
        ] {
            let mut link = Script::new()
                .expect_feature(&ASK)
                .fetch(0, &reply(0x00, 0, 0))
                .fetch(0, &stale)
                .fetch(0, &answer);
            let reading = only(read_as(0x36A7, 0xA880, &mut link));
            assert_eq!(reading.percent, Some(percent));
            assert_eq!(reading.charging, Some(charging));
            link.finished();
        }
        let mut asleep = Script::new()
            .expect_feature(&ASK)
            .fetch(0, &reply(0xA0, 0, 0));
        assert_eq!(state(read_as(0x36A7, 0xA880, &mut asleep)), State::Away);
    }

    #[test]
    fn wlmouse_is_asked_twice_at_most() {
        let stale = padded(&[0, 0xA1, 0, 2, 2, 0, 0x81, 0, 9], 65);
        let mut link = Script::new();
        for _ in 0..2 {
            link = link.expect_feature(&ASK);
            for _ in 0..6 {
                link = link.fetch(0, &stale);
            }
        }
        assert_eq!(state(read_as(0x36A7, 0xA882, &mut link)), State::Silent);
        assert_eq!(link.sent().len(), 2);
        let mut quiet = Script::new().expect_feature(&ASK);
        for _ in 0..6 {
            quiet = quiet.fetch(0, &[0; 65]);
        }
        assert_eq!(state(read_as(0x36A7, 0xA882, &mut quiet)), State::Silent);
        assert_eq!(quiet.sent().len(), 1);
    }

    /// 規格範例：48% 放電；睡眠；喚醒一次後仍是 A0。
    #[test]
    fn glorious_answers() {
        let mut link = Script::new()
            .expect_feature(&ASK)
            .fetch(0, &reply(0xA0, 0, 0))
            .expect_feature(&ASK)
            .fetch(0, &reply(0xA1, 0, 0x30));
        let reading = only(read_as(0x258A, 0x2022, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(48), Some(false)));
        let waking = reply(0xA0, 0, 0);
        let mut link = Script::new()
            .expect_feature(&ASK)
            .fetch(0, &waking)
            .expect_feature(&ASK)
            .fetch(0, &waking);
        assert_eq!(state(read_as(0x258A, 0x2022, &mut link)), State::Away);
        assert_eq!(link.sent().len(), 2);
        for (answer, expected) in [
            (reply(0xA4, 0, 0), State::Away),
            (reply(0xA1, 0, 0), State::Silent),
            (reply(0xA3, 0, 50), State::Silent),
        ] {
            let mut link = Script::new().expect_feature(&ASK).fetch(0, &answer);
            assert_eq!(state(read_as(0x258A, 0x2022, &mut link)), expected);
        }
    }

    /// 共用的 VID：介面、長度與唯一性缺一不可。
    #[test]
    fn glorious_needs_a_single_collection_over_both_pages() {
        let set = |page, usage, mi, len| crate::HidInterface {
            number: Some(mi),
            feature_ids: vec![0],
            feature_len: len,
            ..interface(0x258A, 0x2022, page, usage)
        };
        let find = |hids: &[crate::HidInterface]| {
            entry(0x258A, 0x2022, 0).locate(&hids.iter().enumerate().collect::<Vec<_>>())
        };
        let good = set(0xFFA0, 1, 2, 65);
        assert_eq!(find(std::slice::from_ref(&good)), Some(vec![0]));
        assert_eq!(find(&[set(0xFFFF, 0, 2, 65)]), Some(vec![0]));
        assert_eq!(find(&[good, set(0xFFFF, 0, 2, 65)]), None);
        for bad in [
            set(0xFFA0, 1, 1, 65),
            set(0xFFA0, 1, 2, 64),
            set(0xFFA1, 1, 2, 65),
        ] {
            assert_eq!(find(&[bad]), None);
        }
    }

    /// 規格範例：57%、8%；其他事件與全 0 的報告不是電量。
    #[test]
    fn glorious_push_is_only_heard() {
        let mut link = Script::new()
            .queued(&[6, 0xFB, 0x39, 1, 0, 0, 0, 0])
            .queued(&[6, 0, 0, 0, 0, 0, 0, 0])
            .queued(&[6, 0xF6, 0x10, 0, 0, 0, 0, 0]);
        let reading = only(read_as(0x093A, 0x821D, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(57), None));
        assert_eq!(link.sent().len(), 0);
        assert_eq!(
            pushed(&[6, 0xFB, 8, 0, 0, 0, 0, 0]),
            Some(State::Level(Reading::percent(8)))
        );
        for product in [0x821D, 0x822A, 0x822D, 0x824D, 0x826D] {
            let entry = entry(0x093A, product, 0);
            assert!(entry.is_passive() && !entry.needs_opt_in());
            assert_eq!(entry.plug.is_some(), product == 0x821D);
            assert!(crate::registry::must_not_be_asked(0x093A, product));
        }
    }
}
