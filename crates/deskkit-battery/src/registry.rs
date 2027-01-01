//! 支援的裝置對照表：每一項註明廠商、產品、該開啟的集合、協定與查證程度。
//!
//! 只有對照表內、集合也完全相符的裝置才會被詢問。

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use deskkit_common::{BatteryEvidence, WirelessDeviceKind};

use crate::engine::{Access, Policy, Receiver};
use crate::interface::{Bus, HidInterface, PlaceId};
use crate::link::{Link, LinkResult};
use crate::note::Refusal;
use crate::reading::SlotState;
use crate::{
    astro, asus, centurion, controllers, controllers_more, corsair, headsets, headsets_more, hidpp,
    hyperx, hyperx_more, odm, razer, razer_more, sony, steelseries,
};

/// 這個產品 ID 代表的連線方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// 無線接收器、藍牙，或有線無線共用同一個產品 ID
    Radio,
    /// 充電線：一律視為充電中
    Cable,
}

/// 產品 ID 由多種產品共用時，另外要相符的 USB 字串。除 [`Text::Product`] 與
/// [`Text::Maker`] 外不分大小寫；讀不到字串時一律不相符。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Text {
    /// 不需要
    Any,
    /// 產品字串必須相同
    Product(&'static str),
    /// 製造商字串必須相同
    Maker(&'static str),
    /// 產品字串必須是其中之一
    OneOf(&'static [&'static str]),
    /// 產品字串必須含有其中之一
    Has(&'static [&'static str]),
    /// 讀得到產品字串，而且不含這段文字
    Without(&'static str),
    /// 製造商與產品字串都必須相同
    Both(&'static str, &'static str),
    /// 產品字串相同，而且裝置沒有寫製造商
    NoMaker(&'static str),
}

impl Text {
    /// USB 字串是否相符。
    pub(crate) fn matches(self, hid: &HidInterface) -> bool {
        let product = hid.product_text.as_deref();
        let maker = hid.maker_text.as_deref();
        let same = |have: Option<&str>, want: &str| {
            have.is_some_and(|have| have.trim().eq_ignore_ascii_case(want))
        };
        let has = |want: &str| {
            product.is_some_and(|p| p.to_ascii_lowercase().contains(&want.to_ascii_lowercase()))
        };
        match self {
            Self::Any => true,
            Self::Product(want) => product == Some(want),
            Self::Maker(want) => maker == Some(want),
            Self::OneOf(list) => list.iter().any(|want| same(product, want)),
            Self::Has(list) => list.iter().any(|want| has(want)),
            Self::Without(text) => product.is_some() && !has(text),
            Self::Both(by, want) => same(maker, by) && same(product, want),
            Self::NoMaker(want) => {
                same(product, want) && maker.is_none_or(|maker| maker.trim().is_empty())
            }
        }
    }
}

/// 報告 ID 與規格列出的長度範圍（含報告 ID）；規格沒有列長度時為 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Declared {
    /// 報告 ID
    pub id: u8,
    /// 長度範圍
    pub len: Option<(u16, u16)>,
}

/// 剛好這個長度。
#[must_use]
pub const fn exactly(len: u16) -> Option<(u16, u16)> {
    Some((len, len))
}

/// 要開啟的集合。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    page: (u16, u16),
    usage: Option<u16>,
    number: Option<u8>,
    collection: Option<u8>,
    output: Option<Declared>,
    input: Option<Declared>,
    feature: Option<Declared>,
    /// 還必須宣告這個 feature 報告
    second_feature: Option<u8>,
    /// 不論報告 ID，輸入、輸出、feature 必須剛好是這些長度（`0` 為沒有這種報告）
    lens: [Option<u16>; 3],
    bus: Option<Bus>,
    /// 不得是這些 usage
    not_usages: &'static [u16],
}

impl Spot {
    /// usage page 與 usage 都有記錄。
    #[must_use]
    pub const fn exact(page: u16, usage: u16) -> Self {
        Self {
            page: (page, page),
            usage: Some(usage),
            number: None,
            collection: None,
            output: None,
            input: None,
            feature: None,
            second_feature: None,
            lens: [None; 3],
            bus: None,
            not_usages: &[],
        }
    }

    /// 只記錄了 usage page。
    #[must_use]
    pub const fn page(page: u16) -> Self {
        Self::pages(page, page)
    }

    /// 任何廠商頁（`FF00`–`FFFF`）。
    #[must_use]
    pub const fn vendor() -> Self {
        Self::pages(0xFF00, 0xFFFF)
    }

    /// usage page 範圍。
    #[must_use]
    pub const fn pages(from: u16, to: u16) -> Self {
        let mut spot = Self::exact(from, 0);
        spot.page = (from, to);
        spot.usage = None;
        spot
    }

    /// 限定 usage。
    #[must_use]
    pub const fn usage(mut self, usage: u16) -> Self {
        self.usage = Some(usage);
        self
    }

    /// USB 介面編號。
    #[must_use]
    pub const fn mi(mut self, number: u8) -> Self {
        self.number = Some(number);
        self
    }

    /// 集合編號。
    #[must_use]
    pub const fn col(mut self, collection: u8) -> Self {
        self.collection = Some(collection);
        self
    }

    /// 查詢的輸出報告。
    #[must_use]
    pub const fn out(mut self, id: u8, len: Option<(u16, u16)>) -> Self {
        self.output = Some(Declared { id, len });
        self
    }

    /// 回覆的輸入報告。
    #[must_use]
    pub const fn answer(mut self, id: u8, len: Option<(u16, u16)>) -> Self {
        self.input = Some(Declared { id, len });
        self
    }

    /// 查詢與回覆使用同一個報告 ID 與長度。
    #[must_use]
    pub const fn both(self, id: u8, len: Option<(u16, u16)>) -> Self {
        self.out(id, len).answer(id, len)
    }

    /// feature 報告。
    #[must_use]
    pub const fn feat(mut self, id: u8, len: Option<(u16, u16)>) -> Self {
        self.feature = Some(Declared { id, len });
        self
    }

    /// 同一個集合還必須宣告另一個 feature 報告。
    #[must_use]
    pub const fn feat_too(mut self, id: u8) -> Self {
        self.second_feature = Some(id);
        self
    }

    /// 輸入報告剛好這麼長；`0` 為不得有輸入報告。
    #[must_use]
    pub const fn in_len(mut self, len: u16) -> Self {
        self.lens[0] = Some(len);
        self
    }

    /// 輸出報告剛好這麼長；`0` 為不得有輸出報告。
    #[must_use]
    pub const fn out_len(mut self, len: u16) -> Self {
        self.lens[1] = Some(len);
        self
    }

    /// feature 報告剛好這麼長；`0` 為不得有 feature 報告。
    #[must_use]
    pub const fn feat_len(mut self, len: u16) -> Self {
        self.lens[2] = Some(len);
        self
    }

    /// 限定連線方式。
    #[must_use]
    pub const fn over(mut self, bus: Bus) -> Self {
        self.bus = Some(bus);
        self
    }

    /// 排除這些 usage。
    #[must_use]
    pub const fn not(mut self, usages: &'static [u16]) -> Self {
        self.not_usages = usages;
        self
    }

    /// 填出剛好符合這個條件的集合。
    #[cfg(test)]
    pub(crate) fn fill(&self, hid: &mut HidInterface) {
        hid.usage_page = self.page.0;
        let free = |usage: &u16| !self.not_usages.contains(usage);
        hid.usage = self.usage.or((1..9).find(free)).unwrap_or_default();
        (hid.number, hid.collection) = (self.number, self.collection);
        hid.bus = self.bus.unwrap_or(hid.bus);
        for (at, (want, ids, len)) in [
            (self.input, &mut hid.input_ids, &mut hid.input_len),
            (self.output, &mut hid.output_ids, &mut hid.output_len),
            (self.feature, &mut hid.feature_ids, &mut hid.feature_len),
        ]
        .into_iter()
        .enumerate()
        {
            ids.extend(want.map(|want| want.id));
            let declared = want.map(|want| want.len.map_or(64, |(_, max)| max));
            *len = self.lens[at].or(declared).unwrap_or(0);
        }
        hid.feature_ids.extend(self.second_feature);
    }

    /// 這個集合是否相符。
    #[must_use]
    pub fn matches(&self, hid: &HidInterface) -> bool {
        let same = |want: Option<u8>, have: Option<u8>| want.is_none() || want == have;
        // 系統鍵盤與滑鼠集合只有在對照表明確寫出時才會用到
        let system_ok =
            !hid.is_system_input() || (self.page.0 == 0x0001 && self.usage == Some(hid.usage));
        let have = [hid.input_len, hid.output_len, hid.feature_len];
        let lens_ok = self
            .lens
            .iter()
            .zip(have)
            .all(|(want, have)| want.is_none_or(|want| want == have));
        lens_ok
            && self.bus.is_none_or(|bus| bus == hid.bus)
            && !self.not_usages.contains(&hid.usage)
            && (self.page.0..=self.page.1).contains(&hid.usage_page)
            && self.usage.is_none_or(|usage| usage == hid.usage)
            && same(self.number, hid.number)
            && same(self.collection, hid.collection)
            && system_ok
            && declares(self.output, &hid.output_ids, hid.output_len)
            && declares(self.input, &hid.input_ids, hid.input_len)
            && declares(self.feature, &hid.feature_ids, hid.feature_len)
            && self
                .second_feature
                .is_none_or(|id| hid.feature_ids.contains(&id))
    }
}

fn declares(want: Option<Declared>, ids: &[u8], len: u16) -> bool {
    want.is_none_or(|want| {
        ids.contains(&want.id) && want.len.is_none_or(|(min, max)| (min..=max).contains(&len))
    })
}

/// 要開啟哪些集合。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// 恰好一個集合；有兩個以上相符時不詢問
    One(Spot),
    /// 先找第一種；完全沒有時才接受恰好一個第二種
    Prefer(Spot, Spot),
    /// 查詢與回覆分屬兩個集合（可以是同一個），各自必須恰好一個
    Pair(Spot, Spot),
    /// 同一部裝置還必須有其他幾個集合，才能確認是哪一種產品
    Among(Spot, &'static [Spot]),
    /// 兩種集合合計恰好一個
    Either(Spot, Spot),
    /// Logitech `HID++`：短訊息與長訊息分屬兩個集合
    Hidpp(hidpp::Pages),
}

/// 讀取電量的協定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// Logitech `HID++`
    Hidpp(hidpp::Role),
    /// Logitech Centurion
    Centurion(centurion::Style),
    /// Razer
    Razer(razer::Style),
    /// Razer 耳機第二輪
    RazerMore(razer_more::Style),
    /// Sony
    Sony(sony::Style),
    /// `SteelSeries`
    SteelSeries(steelseries::Style),
    /// Corsair
    Corsair(corsair::Style),
    /// ASUS
    Asus(asus::Style),
    /// `HyperX`
    HyperX(hyperx::Style),
    /// `HyperX` 第二輪
    HyperXMore(hyperx_more::Style),
    /// ASTRO
    Astro(astro::Style),
    /// 遊戲手把
    Pad(controllers::Style),
    /// 遊戲手把第二輪
    PadMore(controllers_more::Style),
    /// 其他耳機品牌
    Headset(headsets::Style),
    /// 其他耳機第二輪
    HeadsetMore(headsets_more::Style),
    /// 滑鼠與鍵盤
    Odm(odm::Style),
}

/// 對照表的一項。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "各自獨立的規格條件，逐項對照"
)]
pub struct Entry {
    /// 廠商 ID
    pub vendor: u16,
    /// 產品 ID
    pub product: u16,
    /// 品牌
    pub brand: &'static str,
    /// 產品名稱
    pub name: &'static str,
    /// 類型
    pub kind: WirelessDeviceKind,
    /// 連線方式
    pub by: By,
    /// 要開啟的集合
    pub place: Place,
    /// 同一部裝置有這種集合時是另一款產品，不詢問
    pub unless: Option<Spot>,
    /// 第二種「另一款產品」的集合
    pub nor: Option<Spot>,
    /// 共用產品 ID 的額外條件
    pub text: Text,
    /// 查詢方式的查證程度
    pub evidence: BatteryEvidence,
    /// 規格標明未測試、互相矛盾，或查詢與設定共用同一個指令
    pub untested: bool,
    /// 規格要求預設關閉，即使只是被動收資料
    pub held: bool,
    /// 以充電線連接，但充電狀態以裝置的回答為準；沒有回答就是未知
    pub asks_power: bool,
    /// 名稱與產品 ID 都分不出品牌：要使用者說明是哪一種裝置才詢問（[`crate::Policy::receiver`]），
    /// 「嘗試讀取未實測的裝置」不包含它
    pub asks_model: bool,
    /// 同一款產品接上充電線時另外出現的產品 ID；出現時接收器不再送出電量，
    /// 沿用最後的讀數並顯示充電中
    pub plug: Option<u16>,
    /// 兩次詢問至少相隔幾分鐘；0 為不另外限制
    pub rest_mins: u8,
    /// 協定
    pub protocol: Protocol,
}

impl Entry {
    /// 有獨立公開來源、經由無線連接的一項；其餘情況以下列方法改寫。
    #[must_use]
    pub const fn new(
        (vendor, product): (u16, u16),
        (brand, name): (&'static str, &'static str),
        kind: WirelessDeviceKind,
        protocol: Protocol,
        place: Place,
    ) -> Self {
        Self {
            vendor,
            product,
            brand,
            name,
            kind,
            by: By::Radio,
            place,
            unless: None,
            nor: None,
            text: Text::Any,
            evidence: BatteryEvidence::Independent,
            untested: false,
            held: false,
            asks_power: false,
            asks_model: false,
            plug: None,
            rest_mins: 0,
            protocol,
        }
    }

    /// 以充電線連接的形式。
    #[must_use]
    pub const fn cable(mut self) -> Self {
        self.by = By::Cable;
        self
    }

    /// 只在單一專案觀察到（查證程度 C）。
    #[must_use]
    pub const fn observed(mut self) -> Self {
        self.evidence = BatteryEvidence::Observed;
        self
    }

    /// 規格標為未測試。
    #[must_use]
    pub const fn untested(mut self) -> Self {
        self.untested = true;
        self
    }

    /// 規格要求預設關閉。
    #[must_use]
    pub const fn held(mut self) -> Self {
        self.held = true;
        self
    }

    /// 接上充電線時另外出現的產品 ID。
    #[must_use]
    pub const fn plug(mut self, product: u16) -> Self {
        self.plug = Some(product);
        self
    }

    /// 規格限制的最短詢問間隔。
    #[must_use]
    pub const fn rest(mut self, minutes: u8) -> Self {
        self.rest_mins = minutes;
        self
    }

    /// 有這種集合時就是另一款產品。
    #[must_use]
    pub const fn unless(mut self, spot: Spot) -> Self {
        self.unless = Some(spot);
        self
    }

    /// 有這種集合時也是另一款產品。
    #[must_use]
    pub const fn nor(mut self, spot: Spot) -> Self {
        self.nor = Some(spot);
        self
    }

    /// 必須相符的裝置字串。
    #[must_use]
    pub const fn text(mut self, text: Text) -> Self {
        self.text = text;
        self
    }

    /// 是否要使用者開啟「嘗試讀取未實測的裝置」才能詢問。
    /// 只被動收資料的裝置不送出任何東西，不受此限制；實機確認過的（[`VERIFIED`]）也不需要。
    #[must_use]
    pub fn needs_opt_in(&self) -> bool {
        self.needs_opt_in_unless(VERIFIED)
    }

    fn needs_opt_in_unless(&self, verified: &[Verified]) -> bool {
        let unproven = self.held
            || (!self.is_passive()
                && (self.untested || self.evidence == BatteryEvidence::Observed));
        unproven && !verified.iter().any(|seen| seen.is(self))
    }

    /// 使用者的選擇是否允許詢問這個產品。
    pub(crate) fn is_allowed(&self, policy: Policy) -> bool {
        if self.asks_model {
            policy.receiver != Receiver::Off
        } else {
            policy.try_unverified || !self.needs_opt_in()
        }
    }

    /// 是否為 PMO 鍵盤的接收器：同一把鍵盤由充電線讀取時不必再問。
    pub(crate) const fn is_pmo_receiver(&self) -> bool {
        use odm::qmk::Style::{Aurora80Receiver, PmoReceiver};
        matches!(
            self.protocol,
            Protocol::Odm(odm::Style::Qmk(PmoReceiver | Aurora80Receiver))
        )
    }

    /// 是否只聽不問。
    #[must_use]
    pub const fn is_passive(&self) -> bool {
        match self.protocol {
            Protocol::Razer(style) => style.is_passive(),
            Protocol::Sony(style) => style.is_passive(),
            Protocol::Pad(style) => style.is_passive(),
            Protocol::PadMore(style) => style.is_passive(),
            Protocol::Headset(style) => style.is_passive(),
            Protocol::Odm(style) => matches!(style.access(), Access::Listen | Access::Standby),
            _ => false,
        }
    }

    /// 是否經由 USB 虛擬序列埠收發。
    #[must_use]
    pub const fn uses_serial_port(&self) -> bool {
        matches!(self.protocol, Protocol::Odm(style) if style.uses_serial_port())
    }

    /// 開啟方式。
    pub(crate) const fn access(&self, try_unverified: bool) -> Access {
        match self.protocol {
            Protocol::Razer(razer::Style::Frame { .. } | razer::Style::BlackShark2020)
            | Protocol::Asus(asus::Style::StrixGo | asus::Style::TufH3)
            | Protocol::RazerMore(razer_more::Style::Feature07 | razer_more::Style::Nari)
            | Protocol::HyperXMore(hyperx_more::Style::StingerCore)
            | Protocol::Headset(headsets::Style::JblQuantum) => Access::FeatureOnly,
            Protocol::HeadsetMore(style) => style.access(),
            Protocol::Sony(style) => style.access(try_unverified),
            Protocol::Pad(controllers::Style::SteamReceiver)
            | Protocol::Razer(razer::Style::Notices) => Access::Standby,
            Protocol::Odm(style) => style.access(),
            _ if self.is_passive() => Access::Listen,
            _ => Access::Converse,
        }
    }

    /// 兩輪之間是否保持開啟，由系統佇列留住裝置主動送出的報告。
    pub(crate) const fn stays_open(&self, try_unverified: bool) -> bool {
        matches!(self.access(try_unverified), Access::Standby)
            || matches!(self.protocol, Protocol::Odm(style) if style.waits_for_events())
    }

    /// 沒有新報告是否代表電量沒有改變；定時送出的裝置安靜下來則是睡著了。
    pub(crate) const fn quiet_means_unchanged(&self) -> bool {
        match self.protocol {
            Protocol::Odm(style) => style.waits_for_events() || style.reports_changes_only(),
            _ => true,
        }
    }

    /// 裝置沒有回應時，舊讀數最多沿用多久（毫秒）。
    pub(crate) const fn keep_ms(&self) -> u64 {
        match self.protocol {
            // 規格：輸入仍持續到達時最多沿用 5 分鐘
            Protocol::Pad(controllers::Style::SteamReceiver) => 5 * 60_000,
            // 只在電量改變時送出，約每小時一次
            Protocol::Sony(sony::Style::Pulse3d) | Protocol::Razer(razer::Style::Notices) => {
                2 * 60 * 60_000
            }
            // 鍵盤查詢會重設睡眠計時，平時只聽事件
            // 完整方式最多每 30 分鐘讀一次：留到下下一次
            Protocol::Odm(odm::Style::Qmk(odm::qmk::Style::PmoReceiver)) => 95 * 60_000,
            Protocol::Odm(style) if style.waits_for_events() => 12 * 60 * 60_000,
            _ => 30 * 60_000,
        }
    }

    /// 一次問答的時間上限。
    pub(crate) const fn budget_ms(&self) -> u64 {
        match self.protocol {
            Protocol::Hidpp(hidpp::Role::Receiver { slots }) if slots > 2 => 12_000,
            _ => 6_000,
        }
    }

    /// 在同一部實體裝置的集合中找出要開啟的那些；找不到或有歧義時為 `None`。
    pub(crate) fn locate(&self, group: &[(usize, &HidInterface)]) -> Option<Vec<usize>> {
        let is_other = |spot: Spot| group.iter().any(|(_, hid)| spot.matches(hid));
        if self.unless.is_some_and(is_other) || self.nor.is_some_and(is_other) {
            return None;
        }
        let candidates = group.iter().filter(|(_, hid)| {
            hid.vendor == self.vendor && hid.product == self.product && self.text.matches(hid)
        });
        let hits = |spot: Spot| -> Vec<usize> {
            let matching = candidates.clone().filter(|(_, hid)| spot.matches(hid));
            matching.map(|(index, _)| *index).collect()
        };
        let only = |spot: Spot| match hits(spot)[..] {
            [index] => Some(index),
            _ => None,
        };
        match self.place {
            Place::One(spot) => only(spot).map(|index| vec![index]),
            Place::Prefer(first, second) => {
                let spot = if hits(first).is_empty() {
                    second
                } else {
                    first
                };
                only(spot).map(|index| vec![index])
            }
            Place::Either(first, second) => {
                let mut all = hits(first);
                all.extend(hits(second));
                all.sort_unstable();
                all.dedup();
                (all.len() == 1).then_some(all)
            }
            Place::Pair(ask, answer) => {
                let (ask, answer) = (only(ask)?, only(answer)?);
                Some(if ask == answer {
                    vec![ask]
                } else {
                    vec![ask, answer]
                })
            }
            Place::Among(spot, others) => {
                let complete = others.iter().all(|other| !hits(*other).is_empty());
                only(spot).filter(|_| complete).map(|index| vec![index])
            }
            Place::Hidpp(pages) => pages.locate(candidates.copied()),
        }
    }

    pub(crate) fn read(&self, link: &mut dyn Link, scene: &Scene) -> LinkResult<Vec<SlotState>> {
        let alone =
            |state: LinkResult<crate::reading::State>| state.map(super::reading::State::alone);
        match self.protocol {
            Protocol::Hidpp(role) => hidpp::read(role, link, scene),
            Protocol::Centurion(style) => alone(centurion::read(style, link)),
            Protocol::Razer(style) => alone(razer::read(style, link)),
            Protocol::RazerMore(style) => alone(razer_more::read(style, link)),
            Protocol::Sony(style) => alone(sony::read(style, link, scene)),
            Protocol::SteelSeries(style) => alone(steelseries::read(style, link)),
            Protocol::Corsair(style) => corsair::read(style, link, scene),
            Protocol::Asus(style) => alone(asus::read(style, link)),
            Protocol::HyperX(style) => alone(hyperx::read(style, link)),
            Protocol::HyperXMore(style) => alone(hyperx_more::read(style, link)),
            Protocol::Astro(style) => alone(astro::read(style, link)),
            Protocol::Pad(style) => alone(controllers::read(style, link)),
            Protocol::PadMore(style) => alone(controllers_more::read(style, link)),
            Protocol::Headset(style) => alone(headsets::read(style, link)),
            Protocol::HeadsetMore(style) => alone(headsets_more::read(style, link)),
            Protocol::Odm(style) => odm::read(style, link, scene),
        }
    }
}

/// 讀取時的現場資訊。
pub struct Scene<'a> {
    /// 對照表中的項目
    pub entry: &'static Entry,
    /// 連線方式
    pub bus: Bus,
    /// 裝置宣告的輸出報告 ID
    pub output_ids: &'a [u8],
    /// 裝置宣告的 feature 報告 ID
    pub feature_ids: &'a [u8],
    /// 這條通道剛開啟，佇列裡還沒有累積報告
    pub fresh: bool,
    /// 上一次讀到的電量
    pub last: Option<u8>,
    /// 使用者是否允許未實測的查詢
    pub try_unverified: bool,
    /// 使用者是否另外同意完整方式（見 [`crate::Receiver::Full`]）
    pub full: bool,
}

/// 在實機上確認過讀數的產品：預設就會讀取，不必開啟「嘗試讀取未實測的裝置」。
///
/// 只在真正的裝置上看過 DeskKit 顯示電量之後才加一行；`source` 寫明確認了什麼、還沒有確認什麼。
pub const VERIFIED: &[Verified] = &[
    Verified {
        id: (0x36B0, 0x3004),
        name: "Aurora80",
        date: "2026-12-26",
        source: "使用者自己的裝置，接線使用：有顯示電量；數值還沒有與鍵盤本身的指示比對",
    },
    Verified {
        id: (0x36B0, 0x3002),
        name: "Aurora80",
        date: "2027-01-01",
        source: "使用者自己的裝置，接收器韌體升級到 1.07 之後以 2.4G 使用：有顯示電量；\
                 數值還沒有與鍵盤本身的指示比對",
    },
];

/// 多個品牌共用的接收器：名稱不是列出的那幾款時，說明認得但還不能讀取。
const SHARED_RECEIVERS: &[(u16, u16)] = &[(0x36B0, 0x3002)];

/// 這個接收器是否由多個品牌共用。
pub(crate) fn is_shared_receiver(vendor: u16, product: u16) -> bool {
    SHARED_RECEIVERS.contains(&(vendor, product))
}

/// 一項實機確認的紀錄。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verified {
    /// 廠商 ID 與產品 ID
    pub id: (u16, u16),
    /// 對照表中的產品名稱；共用產品 ID 的其他產品不算確認過
    pub name: &'static str,
    /// 確認的日期（`YYYY-MM-DD`）
    pub date: &'static str,
    /// 誰以什麼方式確認；不寫姓名與序號
    pub source: &'static str,
}

impl Verified {
    fn is(&self, entry: &Entry) -> bool {
        (entry.vendor, entry.product) == self.id && entry.name == self.name
    }
}

/// 認得、但這種連線方式不提供電量的產品：永遠不開啟、不讀取，也不送出任何東西。
pub const NO_LEVEL: &[NoLevel] = &[NoLevel {
    // 集合 FF02:0002 只有報告 ID 02，同系列的接收器用它配對與重設：絕不寫入
    id: (0x35BB, 0xA008),
    brand: "HECATE",
    name: "G5 Wireless",
    hint: "2.4G 接收器不提供電量；改用藍牙連線就能顯示",
    bluetooth: &["HECATE", "G5"],
}];

/// [`NO_LEVEL`] 的一項。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoLevel {
    /// 廠商 ID 與產品 ID
    pub id: (u16, u16),
    /// 品牌
    pub brand: &'static str,
    /// 產品名稱
    pub name: &'static str,
    /// 告訴使用者的說明
    pub hint: &'static str,
    /// 藍牙名稱中一定有的字；Windows 已經提供這部裝置的電量時，說明不再出現
    pub bluetooth: &'static [&'static str],
}

impl NoLevel {
    /// 這個藍牙名稱是不是同一款產品。使用者改過名稱時認不出來，說明會留著。
    #[must_use]
    pub fn is_named(&self, bluetooth_name: &str) -> bool {
        let name = bluetooth_name.to_uppercase();
        self.bluetooth.iter().all(|word| name.contains(word))
    }
}

/// 這個產品是否不提供電量。
#[must_use]
pub fn no_level(vendor: u16, product: u16) -> Option<&'static NoLevel> {
    NO_LEVEL.iter().find(|item| item.id == (vendor, product))
}

static ENTRIES: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    [
        hidpp::entries(),
        centurion::entries(),
        razer::entries(),
        razer_more::entries(),
        sony::entries(),
        steelseries::entries(),
        corsair::entries(),
        asus::entries(),
        hyperx::entries(),
        hyperx_more::entries(),
        astro::entries(),
        controllers::entries(),
        controllers_more::entries(),
        headsets::entries(),
        headsets_more::entries(),
        odm::entries(),
    ]
    .concat()
});

/// 完整的對照表。
#[must_use]
pub fn entries() -> &'static [Entry] {
    &ENTRIES
}

/// 對照表中是否有這個廠商與產品。
#[must_use]
pub fn is_listed(vendor: u16, product: u16) -> bool {
    entries()
        .iter()
        .any(|e| e.vendor == vendor && e.product == product)
}

/// 對照表中是否有這個廠商。
#[must_use]
pub fn is_listed_vendor(vendor: u16) -> bool {
    entries().iter().any(|e| e.vendor == vendor)
}

/// 對照表中有這個廠商，但不認得產品、沒有可以使用的集合，或裝置拒絕提供電量。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unknown {
    /// 廠商 ID 與產品 ID
    pub id: (u16, u16),
    /// 裝置自己的產品名稱；藍牙裝置的名稱可能由使用者自訂，不列出
    pub product_text: Option<String>,
    /// 各集合的 usage、報告長度與報告 ID
    pub collections: Vec<String>,
    /// 拒絕提供電量時的回答
    pub reply: Option<[u8; 12]>,
}

impl fmt::Display for Unknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self.product_text.as_deref().unwrap_or("（沒有名稱）");
        write!(f, "{text} {:04X}:{:04X}", self.id.0, self.id.1)?;
        for collection in &self.collections {
            write!(f, "\n  {collection}")?;
        }
        if let Some(reply) = &self.reply {
            f.write_str("\n  回答")?;
            for byte in reply {
                write!(f, " {byte:02X}")?;
            }
        }
        Ok(())
    }
}

/// 同一部裝置的集合與它們在清單中的位置。
type Group<'a> = Vec<(usize, &'a HidInterface)>;

/// 找出 [`Unknown`] 裝置。只整理已經列舉到的內容，不詢問裝置；不含路徑、序號與位址。
#[must_use]
pub fn unknown_devices(interfaces: &[HidInterface], refusals: &[Refusal]) -> Vec<Unknown> {
    let mut devices: BTreeMap<(u16, u16, Option<PlaceId>), Group<'_>> = BTreeMap::new();
    for (index, hid) in interfaces.iter().enumerate() {
        if hid.bus != Bus::Serial {
            let key = (hid.vendor, hid.product, hid.place);
            devices.entry(key).or_default().push((index, hid));
        }
    }
    let mut list = Vec::new();
    for ((vendor, product, _), group) in devices {
        let usable = |e: &Entry| {
            (e.vendor, e.product) == (vendor, product)
                && (e.uses_serial_port() || e.locate(&group).is_some())
        };
        let known = no_level(vendor, product).is_some() || entries().iter().any(usable);
        let refusal = refusals.iter().find(|r| r.id == (vendor, product));
        if !is_listed_vendor(vendor) || (known && refusal.is_none()) {
            continue;
        }
        let mut collections: Vec<String> = group.iter().map(|(_, hid)| outline(hid)).collect();
        collections.sort();
        let device = Unknown {
            id: (vendor, product),
            product_text: own_text(&group),
            collections,
            reply: refusal.map(|r| r.reply),
        };
        if !list.contains(&device) {
            list.push(device);
        }
    }
    list
}

/// 裝置自己的產品名稱；藍牙裝置的名稱可能由使用者自訂，不採用。
pub(crate) fn own_text(group: &[(usize, &HidInterface)]) -> Option<String> {
    let text = group
        .iter()
        .filter(|(_, hid)| hid.bus == Bus::Usb)
        .find_map(|(_, hid)| hid.product_text.as_deref())?;
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    Some(clean.trim().to_string()).filter(|text| !text.is_empty())
}

/// 一個集合的位置、usage、報告長度與報告 ID。
fn outline(hid: &HidInterface) -> String {
    let part = |label: &str, number: Option<u8>| {
        number.map_or_else(String::new, |number| format!("{label}{number:02X} "))
    };
    let reports = |label: &str, len: u16, ids: &[u8]| {
        let ids: Vec<String> = ids.iter().map(|id| format!("{id:02X}")).collect();
        match (len, ids.is_empty()) {
            (0, _) => format!("{label} 無"),
            (_, true) => format!("{label} {len}"),
            (_, false) => format!("{label} {len}（ID {}）", ids.join(" ")),
        }
    };
    format!(
        "{}{}{:04X}:{:04X} {} {} {}",
        part("MI_", hid.number),
        part("COL", hid.collection),
        hid.usage_page,
        hid.usage,
        reports("輸入", hid.input_len, &hid.input_ids),
        reports("輸出", hid.output_len, &hid.output_ids),
        reports("feature", hid.feature_len, &hid.feature_ids),
    )
}

/// 判斷這個產品是否需要 USB 字串；不需要時不向裝置要字串。
#[must_use]
pub fn needs_text(vendor: u16, product: u16) -> bool {
    entries()
        .iter()
        .filter(|e| (e.vendor, e.product) == (vendor, product))
        .any(|e| e.text != Text::Any || e.name.is_empty())
}

/// 由序列埠的裝置路徑建立集合；不是列出的產品時為 `None`，這種埠不會被開啟。
#[must_use]
pub fn serial_port(path: &str) -> Option<HidInterface> {
    let port = HidInterface::serial_port(path, odm::SERIAL_PACKET, odm::SERIAL_FIRST)?;
    entries()
        .iter()
        .any(|e| e.uses_serial_port() && (e.vendor, e.product) == (port.vendor, port.product))
        .then_some(port)
}

/// 除了對照表列出的動作之外什麼都不能做的產品，也不讀取系統的標準電量欄位。
#[must_use]
pub fn must_not_be_asked(vendor: u16, product: u16) -> bool {
    if no_level(vendor, product).is_some() || is_shared_receiver(vendor, product) {
        return true;
    }
    let only_listed_actions =
        |e: &Entry| matches!(e.protocol, Protocol::Odm(style) if style.allows_nothing_else());
    if entries()
        .iter()
        .any(|e| (e.vendor, e.product) == (vendor, product) && only_listed_actions(e))
    {
        return true;
    }
    vendor == 0x24AE && is_listed(vendor, product) && {
        let own = |e: &&Entry| (e.vendor, e.product) == (vendor, product);
        entries().iter().filter(own).all(Entry::is_passive)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::interface;

    #[test]
    fn no_product_is_listed_twice_for_the_same_place() {
        let all = entries();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                let same = (a.vendor, a.product, a.place, a.text)
                    == (b.vendor, b.product, b.place, b.text);
                assert!(!same, "{:04X}:{:04X} {}", a.vendor, a.product, a.name);
            }
        }
    }

    #[test]
    fn excluded_products_are_not_listed() {
        // 需要切換模式、已知數值錯誤、或不是裝置本身的產品 ID
        let excluded = [
            (0x1532, 0x053C),
            (0x1532, 0x053A),
            (0x1532, 0x0552),
            (0x1532, 0x0583),
            (0x1532, 0x0555),
            (0x1532, 0x0556),
            (0x1532, 0x057A),
            (0x1532, 0x0095),
            (0x047F, 0x02EE),
            (0x047F, 0x02F7),
            (0x047F, 0x02E6),
            (0x10F5, 0x229B),
            (0x10F5, 0x229E),
            (0x10F5, 0x2250),
            (0x10F5, 0x2251),
            (0x10F5, 0x2253),
            (0x10F5, 0x225E),
            (0x372E, 0x10BB),
            (0x39A5, 0x3D22),
            (0x39A5, 0x3111),
            (0x39A5, 0x3FF1),
            (0x3206, 0x7015),
            (0x3A95, 0x3EE3),
            (0x36F9, 0xF002),
            (0x37D7, 0x6001),
            (0x37D7, 0x2503),
            (0x37D7, 0x2F05),
            (0x3837, 0x6008),
            (0x040B, 0xF779),
            (0x0D8C, 0x0334),
            (0x4C4A, 0x4255),
            (0x20F8, 0xA962),
            (0x046A, 0x01ED),
            (0x046D, 0xC513),
            (0x046D, 0xC517),
            (0x054C, 0x0E53),
        ];
        for (vendor, product) in excluded {
            assert!(!is_listed(vendor, product), "{vendor:04X}:{product:04X}");
        }
        // 查詢需要切換接收器模式，只能聽
        let mut sharks = entries()
            .iter()
            .filter(|e| (e.vendor, e.product) == (0x1532, 0x1014));
        assert!(sharks.all(Entry::is_passive));
        for product in [
            0xA008, 0xA100, 0xA215, 0xA21B, 0xA227, 0xA22E, 0xA231, 0xA236, 0xB001, 0xB0C9,
        ] {
            assert!(!is_listed(0x35BB, product), "35BB:{product:04X}");
        }
        // Xbox 手把由系統提供；微軟只列入一款滑鼠
        assert!(
            entries()
                .iter()
                .all(|e| e.vendor != 0x045E || e.product == 0x07B2)
        );
    }

    /// 確認過的產品預設就讀取；同一個產品 ID 的另一款不受影響。每一行都要對得上對照表。
    #[test]
    fn a_verified_product_no_longer_needs_the_switch() {
        let held = entries().iter().find(|e| e.held).expect("預設關閉的項目");
        let mark = Verified {
            id: (held.vendor, held.product),
            name: held.name,
            date: "2026-01-31",
            source: "測試",
        };
        assert!(held.needs_opt_in_unless(&[]));
        assert!(!held.needs_opt_in_unless(&[mark]));
        let other = Entry {
            name: "另一款",
            ..*held
        };
        assert!(other.needs_opt_in_unless(&[mark]));
        for seen in VERIFIED {
            assert!(entries().iter().any(|e| seen.is(e)), "{}", seen.name);
            assert_eq!(seen.date.len(), 10, "{}", seen.name);
            assert!(!seen.source.is_empty(), "{}", seen.name);
        }
    }

    /// 不提供電量的產品不能同時列為可以讀取。
    #[test]
    fn products_without_a_level_are_never_read() {
        for item in NO_LEVEL {
            let (vendor, product) = item.id;
            assert!(!is_listed(vendor, product), "{}", item.name);
            assert!(must_not_be_asked(vendor, product), "{}", item.name);
            assert!(!needs_text(vendor, product), "{}", item.name);
        }
        let headset = no_level(0x35BB, 0xA008).expect("HECATE G5 Wireless");
        assert!(headset.is_named("HECATE G5无线版"));
        assert!(headset.is_named("Hecate G5 BT"));
        assert!(!headset.is_named("HECATE AIR 3"));
        assert!(!headset.is_named("Pixel Buds"));
    }

    #[test]
    fn only_unlisted_products_of_listed_vendors_are_reported() {
        let make = |vendor, product, bus, text: &str| HidInterface {
            bus,
            product_text: Some(text.to_string()),
            ..interface(vendor, product, 0xFF60, 0x61)
        };
        let list = unknown_devices(
            &[
                make(0x36B0, 0x0001, Bus::Usb, "2.4G Receiver\r\n"),
                make(0x36B0, 0x0001, Bus::Usb, "2.4G Receiver"),
                // 藍牙名稱可能是本人取的
                make(0x36B0, 0x0002, Bus::Bluetooth, "someone's keyboard"),
                make(0xFFF1, 0x0001, Bus::Usb, "other vendor"),
            ],
            &[],
        );
        let text: Vec<String> = list.iter().map(ToString::to_string).collect();
        assert_eq!(text.len(), 2, "{text:?}");
        assert!(text[0].starts_with("2.4G Receiver 36B0:0001\n  FF60:0061 "));
        assert!(text[1].starts_with("（沒有名稱） 36B0:0002\n"));
    }

    #[test]
    fn vague_places_need_the_declared_report_and_a_single_match() {
        let spot = Spot::vendor().mi(3).both(0x55, Some((64, 64)));
        let mut hid = interface(1, 2, 0xFF13, 1);
        hid.number = Some(3);
        assert!(!spot.matches(&hid), "沒有宣告報告");
        hid.output_ids = vec![0x55];
        hid.input_ids = vec![0x55];
        hid.output_len = 64;
        hid.input_len = 32;
        assert!(!spot.matches(&hid), "長度不符");
        hid.input_len = 64;
        assert!(spot.matches(&hid));
        let entry = Entry {
            vendor: 1,
            product: 2,
            place: Place::One(spot),
            text: Text::Any,
            ..entries()[0]
        };
        assert_eq!(entry.locate(&[(4, &hid)]), Some(vec![4]));
        assert_eq!(entry.locate(&[(4, &hid), (5, &hid)]), None);
    }

    #[test]
    fn shared_product_ids_need_the_exact_text() {
        let entry = entries()
            .iter()
            .find(|e| matches!(e.text, Text::Product(_)) && e.needs_opt_in())
            .expect("有比對字串的項目");
        let Text::Product(want) = entry.text else {
            unreachable!()
        };
        let mut hid = interface(entry.vendor, entry.product, 0, 0);
        assert!(!entry.text.matches(&hid), "讀不到字串就不問");
        hid.product_text = Some(format!("{want}2"));
        assert!(!entry.text.matches(&hid));
        hid.product_text = Some(want.to_string());
        assert!(entry.text.matches(&hid));
    }

    #[test]
    fn other_text_conditions_never_match_an_unreadable_string() {
        let conditions = [
            Text::OneOf(&["ml7", "Pad"]),
            Text::Has(&["L7"]),
            Text::Without("SE"),
            Text::Both("maker", "ML7"),
            Text::NoMaker("ML7"),
        ];
        let mut hid = interface(1, 2, 0, 0);
        assert!(conditions.iter().all(|text| !text.matches(&hid)));
        hid.product_text = Some("ML7 ".to_string());
        let got = conditions.map(|text| text.matches(&hid));
        assert_eq!(got, [true, true, true, false, true]);
        hid.maker_text = Some("Maker".to_string());
        hid.product_text = Some("ML7 SE".to_string());
        let got = conditions.map(|text| text.matches(&hid));
        assert_eq!(got, [false, true, false, false, false]);
    }

    #[test]
    fn lengths_bus_and_collection_pairs() {
        let spot = Spot::exact(0xFF00, 2)
            .feat_len(0)
            .out_len(19)
            .over(Bus::Usb);
        let mut hid = interface(1, 2, 0xFF00, 2);
        hid.output_len = 19;
        assert!(spot.matches(&hid));
        hid.feature_len = 9;
        assert!(!spot.matches(&hid));
        hid.feature_len = 0;
        hid.bus = Bus::Bluetooth;
        assert!(!spot.matches(&hid));

        let mut entry = entries()[0];
        (entry.vendor, entry.product, entry.text) = (1, 2, Text::Any);
        let (ask, answer) = (interface(1, 2, 0xFF02, 2), interface(1, 2, 0xFF02, 3));
        entry.place = Place::Pair(Spot::exact(0xFF02, 2), Spot::exact(0xFF02, 3));
        assert_eq!(entry.locate(&[(5, &ask), (6, &answer)]), Some(vec![5, 6]));
        assert_eq!(entry.locate(&[(5, &ask)]), None);
        entry.place = Place::Prefer(Spot::exact(0xFF02, 3), Spot::exact(0xFF02, 2));
        assert_eq!(entry.locate(&[(5, &ask), (6, &answer)]), Some(vec![6]));
        assert_eq!(entry.locate(&[(5, &ask)]), Some(vec![5]));
        // 首選有兩個時不得改用次選
        let twins = [(5, &ask), (6, &answer), (7, &answer)];
        assert_eq!(entry.locate(&twins), None);
    }

    #[test]
    fn system_mouse_and_keyboard_are_never_picked_by_accident() {
        let mut hid = interface(1, 2, 0x0001, 0x02);
        hid.output_ids = vec![0];
        assert!(!Spot::pages(0x0001, 0x000C).matches(&hid));
        assert!(Spot::exact(0x0001, 0x02).matches(&hid));
    }

    /// 印出各品牌的項目數，供文件與回報使用（`cargo test -- --nocapture counts`）。
    #[test]
    fn counts_by_brand() {
        use std::collections::BTreeMap;
        let mut table: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
        for e in entries() {
            let row = table.entry(e.brand).or_default();
            if e.needs_opt_in() {
                row.2 += 1;
            } else if e.is_passive() {
                row.1 += 1;
            } else {
                row.0 += 1;
            }
        }
        for e in entries() {
            let mark = match (e.is_passive(), e.needs_opt_in()) {
                (_, true) => "開關",
                (true, _) => "被動",
                _ => "詢問",
            };
            println!(
                "ID {:04X}:{:04X} {mark} {} {}",
                e.vendor, e.product, e.brand, e.name
            );
        }
        for (brand, (on, passive, opt_in)) in &table {
            println!("{brand}: 預設詢問 {on}、被動 {passive}、需開啟 {opt_in}");
        }
        assert!(!table.is_empty());
    }
}
