//! 滑鼠與鍵盤：多個品牌共用幾家晶片商的韌體，因此依通訊格式而不是依品牌分檔。
//!
//! 有公開資料佐證格式的查詢預設送出；只從單一專案得知的查詢，要使用者開啟
//! 「嘗試讀取未實測的裝置」才送出；只聽不問的裝置一律可用（規格要求預設關閉者除外）。

mod atk;
mod atk_headset;
mod atk_keyboard;
mod aurora;
mod b5;
mod beken;
mod bytech;
mod cherry;
mod compx;
mod dareu;
mod darmoshark;
mod evision;
mod extreme;
mod frame55;
mod keyboards_more;
mod keychron;
mod keychron_mice;
mod mchose;
mod nearlink;
mod nordic;
mod pixart;
mod pulsar;
pub(crate) mod qmk;
mod rapoo;
mod rongyuan;
mod scyrox;
mod semico;
mod shared_mice;
mod single;
mod single_more;
mod sinowealth;
mod sonix;
mod telink;
mod zowie;

pub use atk_headset::{FIRST as SERIAL_FIRST, PACKET as SERIAL_PACKET};

use deskkit_common::WirelessDeviceKind;

use crate::engine::Access;
use crate::link::{Link, LinkResult, ask, latest, wait_for};
use crate::reading::{Reading, SlotState, State};
use crate::registry::{By, Entry, Place, Protocol, Scene, Spot};

/// 通訊格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Atk(atk::Style),
    AtkHeadset(atk_headset::Style),
    AtkKeyboard(atk_keyboard::Style),
    Aurora(aurora::Style),
    B5(b5::Style),
    Beken(beken::Style),
    Bytech(bytech::Style),
    Cherry(cherry::Style),
    Compx(compx::Style),
    Dareu(dareu::Style),
    Darmoshark(darmoshark::Style),
    Evision(evision::Style),
    Extreme(extreme::Style),
    Frame55(frame55::Style),
    KeyboardMore(keyboards_more::Style),
    Keychron(keychron::Style),
    KeychronMouse(keychron_mice::Style),
    McHose(mchose::Style),
    NearLink(nearlink::Style),
    Nordic(nordic::Style),
    PixArt(pixart::Style),
    Pulsar(pulsar::Style),
    Qmk(qmk::Style),
    Rapoo(rapoo::Style),
    RongYuan(rongyuan::Style),
    Scyrox,
    Semico(semico::Style),
    SharedMouse(shared_mice::Style),
    Single(single::Style),
    SingleMore(single_more::Style),
    Sinowealth(sinowealth::Style),
    Sonix(sonix::Style),
    Telink(telink::Style),
    Zowie(zowie::Style),
}

impl Style {
    /// 開啟方式；只收發 feature 報告的裝置不要求讀寫權限。
    pub const fn access(self) -> Access {
        match self {
            Self::Atk(_)
            | Self::AtkHeadset(_)
            | Self::AtkKeyboard(_)
            | Self::B5(_)
            | Self::Cherry(_)
            | Self::Evision(_)
            | Self::Extreme(_)
            | Self::KeyboardMore(_)
            | Self::McHose(_)
            | Self::NearLink(_)
            | Self::Qmk(_)
            | Self::Scyrox
            | Self::Sonix(_)
            | Self::Zowie(_) => Access::Converse,
            Self::Aurora(_) | Self::RongYuan(_) => Access::FeatureOnly,
            Self::Beken(_) => Access::Standby,
            Self::Bytech(style) => style.access(),
            Self::Compx(style) => style.access(),
            Self::Dareu(style) => style.access(),
            Self::Darmoshark(style) => style.access(),
            Self::Frame55(style) => style.access(),
            Self::Keychron(style) => style.access(),
            Self::KeychronMouse(style) => style.access(),
            Self::Nordic(style) => style.access(),
            Self::PixArt(style) => style.access(),
            Self::Pulsar(style) => style.access(),
            Self::Rapoo(style) => style.access(),
            Self::Semico(style) => style.access(),
            Self::SharedMouse(style) => style.access(),
            Self::Single(style) => style.access(),
            Self::SingleMore(style) => style.access(),
            Self::Sinowealth(style) => style.access(),
            Self::Telink(style) => style.access(),
        }
    }

    /// 規格禁止固定請求（或收聽）之外的任何動作，連系統的標準電量欄位也不讀取。
    pub const fn allows_nothing_else(self) -> bool {
        matches!(
            self,
            Self::Zowie(_)
                | Self::Pulsar(pulsar::Style::Sonix | pulsar::Style::SonixEvents)
                | Self::Sinowealth(sinowealth::Style::GloriousPush)
                | Self::Single(single::Style::Bloody)
        )
    }

    /// 經由 USB 虛擬序列埠而不是 HID 收發。
    pub const fn uses_serial_port(self) -> bool {
        matches!(self, Self::AtkHeadset(_))
    }

    /// 查詢會重設鍵盤的睡眠計時：問過一次之後只聽事件。
    pub const fn waits_for_events(self) -> bool {
        matches!(self, Self::Bytech(_))
    }

    /// 只在電量改變或使用時才送出報告。
    pub const fn reports_changes_only(self) -> bool {
        matches!(
            self,
            Self::Single(single::Style::Bloody | single::Style::MsiGm41)
                | Self::Keychron(keychron::Style::Beacon)
        )
    }
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<Vec<SlotState>> {
    let state = match style {
        Style::RongYuan(style) => return rongyuan::read(style, link),
        Style::Dareu(style) => return dareu::read(style, link, scene),
        Style::Atk(style) => atk::read(style, link, scene),
        Style::AtkHeadset(style) => atk_headset::read(style, link),
        Style::AtkKeyboard(style) => atk_keyboard::read(style, link, scene),
        Style::Aurora(style) => aurora::read(style, link, scene),
        Style::B5(style) => b5::read(style, link),
        Style::Beken(style) => beken::read(style, link, scene),
        Style::Bytech(style) => bytech::read(style, link, scene),
        Style::Cherry(style) => cherry::read(style, link),
        Style::Compx(style) => compx::read(style, link, scene),
        Style::Darmoshark(style) => darmoshark::read(style, link),
        Style::Evision(style) => evision::read(style, link),
        Style::Extreme(style) => extreme::read(style, link),
        Style::Frame55(style) => frame55::read(style, link, scene),
        Style::KeyboardMore(style) => keyboards_more::read(style, link),
        Style::Keychron(style) => keychron::read(style, link, scene),
        Style::KeychronMouse(style) => keychron_mice::read(style, link, scene),
        Style::McHose(style) => mchose::read(style, link),
        Style::NearLink(style) => nearlink::read(style, link, scene),
        Style::Nordic(style) => nordic::read(style, link, scene),
        Style::PixArt(style) => pixart::read(style, link, scene),
        Style::Pulsar(style) => pulsar::read(style, link, scene),
        Style::Qmk(style) => qmk::read(style, link, scene.full),
        Style::Rapoo(style) => rapoo::read(style, link, scene),
        Style::Scyrox => scyrox::read(link, scene),
        Style::Semico(style) => semico::read(style, link, scene),
        Style::SharedMouse(style) => shared_mice::read(style, link),
        Style::Single(style) => single::read(style, link, scene),
        Style::SingleMore(style) => single_more::read(style, link, scene),
        Style::Sinowealth(style) => sinowealth::read(style, link),
        Style::Sonix(style) => sonix::read(style, link),
        Style::Telink(style) => telink::read(style, link, scene),
        Style::Zowie(style) => zowie::read(style, link),
    };
    state.map(State::alone)
}

pub fn entries() -> Vec<Entry> {
    [
        rapoo::entries(),
        beken::entries(),
        compx::entries(),
        aurora::entries(),
        atk::entries(),
        mchose::entries(),
        scyrox::entries(),
        single::entries(),
        telink::entries(),
        frame55::entries(),
        pixart::entries(),
        evision::entries(),
        rongyuan::entries(),
        bytech::entries(),
        keychron::entries(),
        extreme::entries(),
        nordic::entries(),
        b5::entries(),
        qmk::entries(),
        semico::entries(),
        sonix::entries(),
        zowie::entries(),
        sinowealth::entries(),
        pulsar::entries(),
        dareu::entries(),
        cherry::entries(),
        darmoshark::entries(),
        shared_mice::entries(),
        single_more::entries(),
        keyboards_more::entries(),
        keychron_mice::entries(),
        nearlink::entries(),
        atk_keyboard::entries(),
        atk_headset::entries(),
    ]
    .concat()
}

/// 同一個產品：品牌、名稱、無線與有線的 `VID_PID`。
type Model = (&'static str, &'static str, &'static [u32], &'static [u32]);

/// 格式有獨立公開資料的裝置。
fn public(kind: WirelessDeviceKind, style: Style, spot: Spot) -> Entry {
    Entry::new(
        (0, 0),
        ("", ""),
        kind,
        Protocol::Odm(style),
        Place::One(spot),
    )
}

/// 格式只從單一專案得知的裝置。
fn seen(kind: WirelessDeviceKind, style: Style, spot: Spot) -> Entry {
    public(kind, style, spot).observed()
}

/// 以同一個範本展開多個產品。
#[allow(
    clippy::large_types_passed_by_value,
    reason = "只在第一次建立對照表時執行"
)]
fn models(template: Entry, list: &[Model]) -> Vec<Entry> {
    let mut all = Vec::new();
    for (brand, name, radio, cable) in list {
        let one = |ids: &u32, by: By| Entry {
            vendor: u16::try_from(ids >> 16).unwrap_or_default(),
            product: u16::try_from(ids & 0xFFFF).unwrap_or_default(),
            brand,
            name,
            by,
            ..template
        };
        all.extend(radio.iter().map(|ids| one(ids, By::Radio)));
        all.extend(cable.iter().map(|ids| one(ids, By::Cable)));
    }
    all
}

/// 電量讀數。0% 多半是「還沒有資料」，只保留充電狀態；超過 100 不是這種回覆。
fn level(percent: u8, charging: Option<bool>) -> State {
    match percent {
        0 => State::of(Reading::unknown_level(charging.filter(|c| *c))),
        1..=100 => State::Level(Reading::percent(percent).charging(charging)),
        _ => State::Unfit,
    }
}

/// 位元 0–6 為百分比，位元 7 為充電中。
fn flagged(value: u8) -> State {
    level(value & 0x7F, Some(value & 0x80 != 0))
}

/// `1` 充電、`2` 已滿（以 100 計）、`0` 放電；其他值不是這種回覆。
fn staged(percent: u8, stage: u8) -> Option<State> {
    match stage {
        0 | 1 => Some(level(percent, Some(stage == 1))),
        2 => Some(level(100, Some(true))),
        _ => None,
    }
}

/// 固定重試次數的問答。
struct Talk {
    /// 最多送出幾次
    tries: u32,
    /// 兩次之間的間隔
    gap: u64,
    /// 每次最多等多久
    window: u64,
}

impl Talk {
    fn ask<T>(
        &self,
        link: &mut dyn Link,
        request: &[u8],
        mut accept: impl FnMut(&[u8]) -> Option<T>,
    ) -> LinkResult<Option<T>> {
        for attempt in 0..self.tries {
            if attempt > 0 {
                link.pause(self.gap)?;
            }
            if let Some(answer) = ask(link, request, self.window, &mut accept)? {
                return Ok(Some(answer));
            }
        }
        Ok(None)
    }
}

/// 寫入 feature 報告後，從同一個報告讀回結果。
struct Poll {
    /// 第一次讀取前等多久
    first: u64,
    /// 之後每次讀取的間隔
    gap: u64,
    /// 最多讀幾次
    reads: u32,
}

impl Poll {
    fn ask<T>(
        &self,
        link: &mut dyn Link,
        request: &[u8],
        mut accept: impl FnMut(&[u8]) -> Option<T>,
    ) -> LinkResult<Option<T>> {
        link.set_feature(request)?;
        link.pause(self.first)?;
        for attempt in 0..self.reads {
            if attempt > 0 {
                link.pause(self.gap)?;
            }
            let reply = link.get_feature(request.first().copied().unwrap_or_default())?;
            if let Some(answer) = accept(&reply) {
                return Ok(Some(answer));
            }
        }
        Ok(None)
    }
}

/// 裝置主動送出的最新一份讀數；通道剛開啟時最多等 `window`，
/// 一直開著的通道佇列裡沒有東西就是沒有送出。
fn listen(
    link: &mut dyn Link,
    scene: &Scene,
    window: u64,
    mut accept: impl FnMut(&[u8]) -> Option<State>,
) -> LinkResult<State> {
    let mut state = latest(link, &mut accept)?;
    if state.is_none() && scene.fresh {
        state = wait_for(link, window, accept)?;
    }
    Ok(state.unwrap_or(State::Silent))
}

/// 充電線連接時永遠有外部電源。
fn is_cable(scene: &Scene) -> bool {
    scene.entry.by == By::Cable
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry;

    #[test]
    fn zero_is_no_data_and_impossible_levels_are_not_our_device() {
        assert_eq!(level(0, Some(false)), State::Silent);
        assert_eq!(level(101, None), State::Unfit);
        let State::Level(plugged) = level(0, Some(true)) else {
            unreachable!()
        };
        assert_eq!((plugged.percent, plugged.charging), (None, Some(true)));
        assert_eq!(staged(50, 3), None);
    }

    /// 規格第五節：全部留在開關後面；第一到第四節：完全不列入。
    #[test]
    fn held_and_excluded_products() {
        let held: [u32; 22] = [
            0x3151_5026,
            0x36B0_3025,
            0x342D_E411,
            0x248A_FA02,
            0x258A_2022,
            0xA8A4_2355,
            0x04F3_026D,
            0x04F3_026E,
            0x04F3_026F,
            0x260D_1074,
            0x260D_1084,
            0x260D_1097,
            0x3434_D028,
            0x3434_D031,
            0x3434_D048,
            0x372E_10AC,
            0x372E_10AD,
            0x320F_7062,
            0x320F_706F,
            0x248A_5B50,
            0x0C45_1007,
            0x24AE_418A,
        ];
        let find = |ids: u32| {
            registry::entries()
                .iter()
                .filter(move |e| (u32::from(e.vendor) << 16 | u32::from(e.product)) == ids)
        };
        for ids in held {
            assert!(find(ids).count() > 0, "{ids:08X} 應該列入");
            // 04F3 另有只聽不問的集合
            let listens = Protocol::Odm(Style::SingleMore(single_more::Style::Push04));
            let mut asked = find(ids).filter(|e| e.protocol != listens);
            assert!(asked.all(Entry::needs_opt_in), "{ids:08X}");
        }
        let excluded: [u32; 39] = [
            0x3654_6901,
            0x3151_5007,
            0x38A6_2915,
            0x3837_6008,
            0x3837_1012,
            0x373E_B01C,
            0x373E_B01E,
            0x391D_10BB,
            0x372E_10BB,
            0x24AE_1472,
            0x24AE_1A00,
            0x24AE_1A11,
            0x24AE_4814,
            0x1915_2328,
            0x1915_232A,
            0x1915_2335,
            0x1915_2346,
            0x1915_2352,
            0x258A_010C,
            0x258A_0199,
            0x258A_01CE,
            0x258A_01A2,
            0x258A_01B9,
            0x258A_024E,
            0x258A_027E,
            0x258A_026A,
            0x3837_201A,
            0x258A_00FD,
            0x258A_013D,
            0x258A_018F,
            0x258A_01A1,
            0x258A_0070,
            0x258A_00B3,
            0x258A_00C1,
            0x258A_00D8,
            0x258A_015D,
            0x258A_0167,
            0x258A_01C8,
            0x36A7_A887,
        ];
        for ids in excluded {
            assert_eq!(find(ids).count(), 0, "{ids:08X} 不得列入");
        }
        // 高風險的共用接收器只能被動
        assert!(find(0x3554_FA09).all(Entry::is_passive));
    }
}
