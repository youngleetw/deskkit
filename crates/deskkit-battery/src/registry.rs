//! 支援的裝置對照表：每一項註明廠商、產品、該開啟的集合、協定與查證程度。
//!
//! 只有對照表內、集合也完全相符的裝置才會被詢問。

use std::sync::LazyLock;

use deskkit_common::{BatteryEvidence, WirelessDeviceKind};

use crate::engine::Access;
use crate::interface::{Bus, HidInterface};
use crate::link::{Link, LinkResult};
use crate::reading::SlotState;
use crate::{
    astro, asus, centurion, controllers, corsair, headsets, hidpp, hyperx, razer, sony, steelseries,
};

/// 這個產品 ID 代表的連線方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// 無線接收器、藍牙，或有線無線共用同一個產品 ID
    Radio,
    /// 充電線：一律視為充電中
    Cable,
}

/// 產品 ID 由多種產品共用時，另外要相符的 USB 字串。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Text {
    /// 不需要
    Any,
    /// 產品字串必須相同
    Product(&'static str),
    /// 製造商字串必須相同
    Maker(&'static str),
}

/// 報告 ID 與規格列出的長度範圍（含報告 ID）；規格沒有列長度時為 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Declared {
    /// 報告 ID
    pub id: u8,
    /// 長度範圍
    pub len: Option<(u16, u16)>,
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

    /// 這個集合是否相符。
    #[must_use]
    pub fn matches(&self, hid: &HidInterface) -> bool {
        let same = |want: Option<u8>, have: Option<u8>| want.is_none() || want == have;
        // 系統鍵盤與滑鼠集合只有在對照表明確寫出時才會用到
        let system_ok =
            !hid.is_system_input() || (self.page.0 == 0x0001 && self.usage == Some(hid.usage));
        (self.page.0..=self.page.1).contains(&hid.usage_page)
            && self.usage.is_none_or(|usage| usage == hid.usage)
            && same(self.number, hid.number)
            && same(self.collection, hid.collection)
            && system_ok
            && declares(self.output, &hid.output_ids, hid.output_len)
            && declares(self.input, &hid.input_ids, hid.input_len)
            && declares(self.feature, &hid.feature_ids, hid.feature_len)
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
    /// ASTRO
    Astro(astro::Style),
    /// 遊戲手把
    Pad(controllers::Style),
    /// 其他耳機品牌
    Headset(headsets::Style),
}

/// 對照表的一項。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    /// 共用產品 ID 的額外條件
    pub text: Text,
    /// 查詢方式的查證程度
    pub evidence: BatteryEvidence,
    /// 規格標明未測試、互相矛盾，或查詢與設定共用同一個指令
    pub untested: bool,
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
            text: Text::Any,
            evidence: BatteryEvidence::Independent,
            untested: false,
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

    /// 必須相符的裝置字串。
    #[must_use]
    pub const fn text(mut self, text: Text) -> Self {
        self.text = text;
        self
    }

    /// 是否要使用者開啟「嘗試讀取未實測的裝置」才能詢問。
    /// 只被動收資料的裝置不送出任何東西，不受此限制。
    #[must_use]
    pub fn needs_opt_in(&self) -> bool {
        !self.is_passive() && (self.untested || self.evidence == BatteryEvidence::Observed)
    }

    /// 是否只聽不問。
    #[must_use]
    pub const fn is_passive(&self) -> bool {
        match self.protocol {
            Protocol::Sony(style) => style.is_passive(),
            Protocol::Pad(style) => style.is_passive(),
            Protocol::Headset(style) => style.is_passive(),
            _ => false,
        }
    }

    /// 開啟方式。
    pub(crate) const fn access(&self, try_unverified: bool) -> Access {
        match self.protocol {
            Protocol::Razer(razer::Style::Frame { .. } | razer::Style::BlackShark2020)
            | Protocol::Asus(asus::Style::StrixGo | asus::Style::TufH3)
            | Protocol::Headset(headsets::Style::JblQuantum) => Access::FeatureOnly,
            Protocol::Sony(style) => style.access(try_unverified),
            Protocol::Pad(controllers::Style::SteamReceiver) => Access::Standby,
            _ if self.is_passive() => Access::Listen,
            _ => Access::Converse,
        }
    }

    /// 裝置沒有回應時，舊讀數最多沿用多久（毫秒）。
    pub(crate) const fn keep_ms(&self) -> u64 {
        match self.protocol {
            // 規格：輸入仍持續到達時最多沿用 5 分鐘
            Protocol::Pad(controllers::Style::SteamReceiver) => 5 * 60_000,
            // 只在電量改變時送出，約每小時一次
            Protocol::Sony(sony::Style::Pulse3d) => 2 * 60 * 60_000,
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

    /// USB 字串是否相符；需要比對而讀不到字串時不相符。
    fn text_matches(&self, hid: &HidInterface) -> bool {
        match self.text {
            Text::Any => true,
            Text::Product(want) => hid.product_text.as_deref() == Some(want),
            Text::Maker(want) => hid.maker_text.as_deref() == Some(want),
        }
    }

    /// 在同一部實體裝置的集合中找出要開啟的那些；找不到或有歧義時為 `None`。
    pub(crate) fn locate(&self, group: &[(usize, &HidInterface)]) -> Option<Vec<usize>> {
        let candidates = group.iter().filter(|(_, hid)| {
            hid.vendor == self.vendor && hid.product == self.product && self.text_matches(hid)
        });
        match self.place {
            Place::One(spot) => {
                let mut hits = candidates.filter(|(_, hid)| spot.matches(hid));
                let (index, _) = hits.next()?;
                hits.next().is_none().then(|| vec![*index])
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
            Protocol::Sony(style) => alone(sony::read(style, link, scene)),
            Protocol::SteelSeries(style) => alone(steelseries::read(style, link)),
            Protocol::Corsair(style) => corsair::read(style, link, scene),
            Protocol::Asus(style) => alone(asus::read(style, link)),
            Protocol::HyperX(style) => alone(hyperx::read(style, link)),
            Protocol::Astro(style) => alone(astro::read(style, link)),
            Protocol::Pad(style) => alone(controllers::read(style, link)),
            Protocol::Headset(style) => alone(headsets::read(style, link)),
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
    /// 使用者是否允許未實測的查詢
    pub try_unverified: bool,
}

static ENTRIES: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    [
        hidpp::entries(),
        centurion::entries(),
        razer::entries(),
        sony::entries(),
        steelseries::entries(),
        corsair::entries(),
        asus::entries(),
        hyperx::entries(),
        astro::entries(),
        controllers::entries(),
        headsets::entries(),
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

/// 判斷這個產品是否需要 USB 字串；不需要時不向裝置要字串。
#[must_use]
pub fn needs_text(vendor: u16, product: u16) -> bool {
    entries()
        .iter()
        .any(|e| e.vendor == vendor && e.product == product && e.text != Text::Any)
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
            (0x1532, 0x0536),
            (0x1532, 0x0583),
            (0x1532, 0x0555),
            (0x1532, 0x0556),
            (0x1532, 0x1014),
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
        for product in [
            0xA100, 0xA215, 0xA21B, 0xA227, 0xA22E, 0xA231, 0xA236, 0xB001, 0xB0C9,
        ] {
            assert!(!is_listed(0x35BB, product), "35BB:{product:04X}");
        }
        assert!(entries().iter().all(|e| e.vendor != 0x045E));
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
        assert!(!entry.text_matches(&hid), "讀不到字串就不問");
        hid.product_text = Some(format!("{want}2"));
        assert!(!entry.text_matches(&hid));
        hid.product_text = Some(want.to_string());
        assert!(entry.text_matches(&hid));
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
            if e.is_passive() {
                row.1 += 1;
            } else if e.needs_opt_in() {
                row.2 += 1;
            } else {
                row.0 += 1;
            }
        }
        for (brand, (on, passive, opt_in)) in &table {
            println!("{brand}: 預設詢問 {on}、被動 {passive}、需開啟 {opt_in}");
        }
        assert!(!table.is_empty());
    }
}
