//! 判斷一部已連接的裝置該用哪一家的服務。只比對 Windows 記下的服務清單與名稱，不試探。

use super::sony::Shape;
use super::soundcore::Model;
use super::speaker::Speaker;
use super::{Headphones, fastpair, huawei, moto, nothing, samsung, sony, soundcore};

/// 通用的序列埠服務：很多廠商都用，只有名稱完全相符時才使用。
const SERIAL: u128 = 0x0000_1101_0000_1000_8000_0080_5F9B_34FB;
/// Sony 的公司編號（藍牙與 USB 相同）。
const SONY: u16 = 0x054C;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Vendor {
    Samsung(samsung::Group),
    Nothing,
    Sony(Shape),
    Soundcore(Model),
    Huawei { slow: bool },
    Moto,
    Speaker(Speaker),
}

impl Vendor {
    /// 寫進記錄的名稱；不含使用者自訂的裝置名稱。
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Samsung(_) => "Samsung Galaxy Buds",
            Self::Nothing => "Nothing／CMF",
            Self::Sony(_) => "Sony 耳機",
            Self::Soundcore(_) => "Soundcore",
            Self::Huawei { .. } => "華為／榮耀耳機",
            Self::Moto => "Moto Buds",
            Self::Speaker(Speaker::Emberton) => "Marshall EMBERTON II",
            Self::Speaker(_) => "JBL",
        }
    }
}

/// 要開啟的服務與問法；認不出或同時符合兩家時為 `None`。
pub(super) fn recognise(device: &Headphones) -> Option<(u128, Vendor)> {
    let has = |service: u128| device.services.contains(&service);
    if let Some(speaker) = Speaker::of(&device.name) {
        return has(fastpair::STREAM).then_some((fastpair::STREAM, Vendor::Speaker(speaker)));
    }
    let mut found = Vec::new();
    if has(samsung::NEW) {
        let charging_from = samsung::charging_from(&device.name);
        let group = samsung::Group::New { charging_from };
        found.push((samsung::NEW, Vendor::Samsung(group)));
    } else if has(samsung::FIRST) {
        found.push((samsung::FIRST, Vendor::Samsung(samsung::Group::First)));
    }
    if has(nothing::SERVICE) {
        found.push((nothing::SERVICE, Vendor::Nothing));
    }
    if let Some(service) = [sony::NEW, sony::OLD].into_iter().find(|s| has(*s)) {
        // 是 Sony 的服務，但產品不在表上時不詢問
        let shape = sony::product(&device.name).filter(|_| device.companies.contains(&SONY))?;
        found.push((service, Vendor::Sony(shape)));
    }
    let soundcore = device
        .services
        .iter()
        .find_map(|s| soundcore::model_of_service(*s).map(|model| (*s, model)));
    if let Some((service, model)) = soundcore {
        found.push((service, Vendor::Soundcore(model)));
    }
    if let Some(service) = moto::SERVICES.into_iter().find(|s| has(*s)) {
        if !device.name.to_ascii_lowercase().contains("bose") {
            found.push((service, Vendor::Moto));
        }
    }
    if found.is_empty() && has(SERIAL) {
        let vendor = if is_middle_samsung(&device.name) {
            Vendor::Samsung(samsung::Group::Middle)
        } else if soundcore::is_product_name(&device.name) {
            Vendor::Soundcore(Model::Ask)
        } else {
            let slow = huawei::product(&device.name)?;
            Vendor::Huawei { slow }
        };
        found.push((SERIAL, vendor));
    }
    match found[..] {
        [(_, Vendor::Soundcore(Model::Known(model)))] if !soundcore::is_listed(model) => None,
        [only] => Some(only),
        _ => None,
    }
}

/// 「Galaxy Buds+」等三款，後面可以有空格與括號中的四個字元。
fn is_middle_samsung(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let plain = match name.rsplit_once(" (") {
        Some((plain, tail)) if tail.chars().count() == 5 && tail.ends_with(')') => plain,
        _ => &name,
    };
    ["galaxy buds+", "galaxy buds live", "galaxy buds pro"].contains(&plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, services: &[u128]) -> Headphones {
        Headphones {
            name: name.to_string(),
            services: services.to_vec(),
            companies: vec![SONY],
            ..Headphones::default()
        }
    }

    fn found(name: &str, services: &[u128]) -> Option<Vendor> {
        recognise(&device(name, services)).map(|(_, vendor)| vendor)
    }

    #[test]
    fn the_general_service_needs_an_exact_name() {
        let middle = Some(Vendor::Samsung(samsung::Group::Middle));
        assert_eq!(found("Galaxy Buds+ (1A2B)", &[SERIAL]), middle);
        assert_eq!(found("Galaxy Buds Live", &[SERIAL]), middle);
        for name in ["Redmi Buds 5", "Galaxy Buds Pro 2", "CMF Buds", "耳機", ""] {
            assert_eq!(found(name, &[SERIAL]), None, "{name}");
        }
        assert_eq!(found("Galaxy Buds+", &[]), None, "清單上沒有服務");
        assert_eq!(
            found("soundcore Life Q30", &[SERIAL]),
            Some(Vendor::Soundcore(Model::Ask))
        );
        assert_eq!(
            found("HUAWEI FreeBuds 6", &[SERIAL]),
            Some(Vendor::Huawei { slow: false })
        );
    }

    #[test]
    fn vendor_services_are_enough_except_for_sony() {
        assert_eq!(
            found("我的耳機", &[nothing::SERVICE]),
            Some(Vendor::Nothing)
        );
        assert_eq!(
            found("moto buds+", &[moto::SERVICES[1]]),
            Some(Vendor::Moto)
        );
        assert_eq!(found("moto buds+ Bose", &[moto::SERVICES[0]]), None);
        let both = [sony::OLD, sony::NEW, SERIAL];
        assert_eq!(
            recognise(&device("WH-1000XM4", &both)),
            Some((sony::NEW, Vendor::Sony(Shape::One)))
        );
        assert_eq!(found("WH-1000XM6", &both), None);
        let mut other = device("WH-1000XM4", &both);
        other.companies.clear();
        assert_eq!(recognise(&other), None, "沒有 Sony 的公司編號");
        let q30 = 0x0CF1_2D31_FAC3_4553_BD80_D683_2E7B_3028;
        assert!(found("x", &[q30]).is_some());
        assert_eq!(found("x", &[q30 ^ 0x10]), None, "不在表上的型號");
        assert_eq!(found("x", &[q30, nothing::SERVICE]), None, "同時符合兩家");
    }

    #[test]
    fn speakers_need_the_fast_pair_stream() {
        assert_eq!(found("EMBERTON II", &[SERIAL]), None);
        let emberton = Some(Vendor::Speaker(Speaker::Emberton));
        assert_eq!(found("EMBERTON II", &[fastpair::STREAM]), emberton);
    }
}
