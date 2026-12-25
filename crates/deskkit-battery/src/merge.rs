//! 把各來源看到的裝置整理成一份清單：同一部裝置只留一項，同型號的兩部裝置各留一項。

use std::cmp::Reverse;
use std::collections::HashMap;

use deskkit_common::{WirelessBatteryDetails, WirelessDeviceBattery, WirelessDeviceKind};

use crate::reading::{Sighting, Source};

/// 整理清單；`now_unix_ms` 用來換算舊讀數的時間。
#[must_use]
pub fn combine(sightings: Vec<Sighting>, now_unix_ms: u64) -> Vec<WirelessDeviceBattery> {
    let mut kept: Vec<Sighting> = sightings
        .into_iter()
        .map(|s| Sighting {
            name: short_name(&s.name),
            ..s
        })
        // 沒有名稱（或只有看不見的字元）的裝置不列出，不顯示空白的一列
        .filter(|s| s.reading.percent.is_some() && !s.name.is_empty())
        .collect();
    kept = one_source_per_place(kept);
    kept = one_link_per_unit(kept);
    drop_stale_twins(&mut kept);
    drop_duplicate_xinput(&mut kept);

    sort(&mut kept);
    kept.into_iter().map(|s| finish(s, now_unix_ms)).collect()
}

/// 電量低的在前。同名的裝置排在一起，以其中最低的電量決定位置；彼此的順序只看是哪一部
/// 裝置，電量互相超過時也不對調。小工具以「第幾部同名裝置」記住使用者的選擇，靠的就是這個順序。
/// 識別只在這裡比較，不會留在結果裡。
fn sort(all: &mut [Sighting]) {
    let name = |s: &Sighting| s.name.trim().to_lowercase();
    let level = |s: &Sighting| (s.reading.percent, s.reading.charging == Some(true));
    let mut lowest = HashMap::new();
    for s in all.iter() {
        let first = lowest.entry(name(s)).or_insert_with(|| level(s));
        *first = level(s).min(*first);
    }
    all.sort_by_cached_key(|s| {
        let name = name(s);
        let first = lowest.get(&name).copied();
        (first, name, s.place, s.slot, s.product, level(s))
    });
}

/// 較好的排在前面：目前的讀數、較可信的來源、有線、較低的電量。
fn preference(s: &Sighting) -> impl Ord + use<> {
    (
        s.age_ms.is_some(),
        Reverse(s.source),
        Reverse(s.wired),
        s.reading.percent,
    )
}

/// 同一部實體裝置只採用一個來源；接收器上的多部裝置都來自廠商協定，全部保留。
fn one_source_per_place(mut all: Vec<Sighting>) -> Vec<Sighting> {
    all.sort_by_cached_key(preference);
    let mut kept: Vec<Sighting> = Vec::with_capacity(all.len());
    for s in all {
        if s.source == Source::XInput {
            kept.push(s);
            continue;
        }
        let same = kept.iter_mut().find(|k| match (k.place, s.place) {
            (Some(a), Some(b)) => a == b,
            // 系統沒有提供識別時只能以名稱判斷
            (None, None) => {
                k.source != Source::XInput
                    && s.source != Source::Vendor
                    && k.name.eq_ignore_ascii_case(&s.name)
            }
            _ => false,
        });
        match same {
            None => kept.push(s),
            // 同一個產品有兩種讀法（主動送出與查詢）時仍是同一部；接收器上的裝置沒有產品識別
            Some(k)
                if k.source == Source::Vendor
                    && s.source == Source::Vendor
                    && (k.product.is_none() || k.product != s.product || k.slot != s.slot) =>
            {
                kept.push(s);
            }
            Some(k) => {
                if k.kind == WirelessDeviceKind::Other {
                    k.kind = s.kind;
                }
                if k.reading.charging.is_none() && s.age_ms.is_none() {
                    k.reading.charging = s.reading.charging;
                }
            }
        }
    }
    kept
}

/// 裝置自己回報的識別碼相同：同一部裝置同時經由充電線與接收器出現。
fn one_link_per_unit(all: Vec<Sighting>) -> Vec<Sighting> {
    let mut kept: Vec<Sighting> = Vec::with_capacity(all.len());
    for s in all {
        let duplicate = s
            .reading
            .unit
            .and_then(|unit| kept.iter_mut().find(|k| k.reading.unit == Some(unit)));
        match duplicate {
            None => kept.push(s),
            // 有線的讀數優先
            Some(k) => {
                let better = |s: &Sighting| (s.age_ms.is_some(), Reverse(s.wired));
                if better(&s) < better(k) {
                    *k = s;
                }
            }
        }
    }
    kept
}

/// 同一產品已經以充電線連接並讀到電量時，接收器留下的舊讀數不再顯示。
/// 兩邊都有目前的讀數時可能是兩部裝置，全部保留。
fn drop_stale_twins(all: &mut Vec<Sighting>) {
    let wired: Vec<_> = all
        .iter()
        .filter(|s| s.wired && s.age_ms.is_none())
        .filter_map(|s| s.product)
        .collect();
    all.retain(|s| {
        s.wired || s.age_ms.is_none() || s.product.is_none_or(|product| !wired.contains(&product))
    });
}

/// `XInput` 只有槽位、沒有裝置識別。其他來源的手把數量足以對應時，視為同一批手把。
fn drop_duplicate_xinput(all: &mut Vec<Sighting>) {
    let is_xinput = |s: &Sighting| s.source == Source::XInput;
    let slots = all.iter().filter(|s| is_xinput(s)).count();
    let others = all
        .iter()
        .filter(|s| !is_xinput(s) && s.kind == WirelessDeviceKind::Gamepad)
        // 這兩家的手把不會出現在 XInput
        .filter(|s| !matches!(s.product, Some(("Sony" | "Nintendo", _))))
        .count();
    if others >= slots {
        all.retain(|s| !is_xinput(s));
    }
}

/// 裝置名稱最多幾個字；名稱由裝置或手機決定，可以非常長。
pub const MAX_NAME_CHARS: usize = 64;

/// 整理成可以顯示與儲存的名稱：控制字元換成空白，太長時截斷並加上「…」。
/// 只有空白與控制字元時為空字串，由呼叫端決定要顯示什麼。
#[must_use]
pub fn short_name(raw: &str) -> String {
    let blank = |c: char| c.is_whitespace() || c.is_control();
    let mut chars = raw
        .trim_matches(blank)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c });
    let mut name: String = chars.by_ref().take(MAX_NAME_CHARS).collect();
    if chars.next().is_some() {
        name.pop();
        name.push('…');
    }
    name
}

fn finish(s: Sighting, now_unix_ms: u64) -> WirelessDeviceBattery {
    let reading = s.reading;
    let mut device = WirelessDeviceBattery {
        name: s.name,
        kind: s.kind,
        percent: reading.percent.unwrap_or(0),
        charging: reading.charging == Some(true),
        details: Some(WirelessBatteryDetails {
            parts: reading.parts,
            old_since_ms: s.age_ms.map(|age| now_unix_ms.saturating_sub(age)),
            charging_unknown: reading.charging.is_none(),
            evidence: s.evidence,
        }),
        ..WirelessDeviceBattery::default()
    };
    device.set_source(s.label, reading.precision);
    device
}

#[cfg(test)]
mod tests {
    use deskkit_common::{BatteryEvidence, BatteryPrecision};

    use super::*;
    use crate::reading::Reading;

    fn sighting(source: Source, place: u8, name: &str, percent: u8) -> Sighting {
        Sighting {
            source,
            label: "HID",
            place: (place != 0).then_some([place; 16]),
            slot: 0,
            name: name.to_string(),
            kind: WirelessDeviceKind::Other,
            reading: Reading::percent(percent),
            age_ms: None,
            wired: false,
            product: None,
            evidence: BatteryEvidence::Independent,
        }
    }

    fn list(sightings: Vec<Sighting>) -> Vec<(String, u8)> {
        combine(sightings, 1_000_000)
            .into_iter()
            .map(|d| (d.name, d.percent))
            .collect()
    }

    #[test]
    fn one_device_through_several_sources_is_listed_once() {
        let mut vendor = sighting(Source::Vendor, 1, "MX Master 3S", 72);
        vendor.reading.charging = Some(true);
        let system = sighting(Source::Bluetooth, 1, "MX Master 3S 藍牙", 70);
        let field = sighting(Source::StandardHid, 1, "Mouse", 71);
        assert_eq!(
            list(vec![field, system, vendor]),
            [("MX Master 3S".to_string(), 72)]
        );
    }

    #[test]
    fn very_long_names_are_cut() {
        let long = "耳".repeat(5_000);
        let found = list(vec![sighting(Source::Bluetooth, 1, &long, 50)]);
        assert_eq!(found[0].0.chars().count(), MAX_NAME_CHARS);
        assert!(found[0].0.ends_with('…'));
        let fits = "a".repeat(MAX_NAME_CHARS);
        assert_eq!(short_name(&fits), fits);
        assert_eq!(short_name(" A\nB "), "A B");
    }

    #[test]
    fn a_name_without_anything_visible_is_never_shown_as_a_blank() {
        for raw in ["", "  ", "\0\0\0", "\u{1}\n\u{7f}", " \t\0 "] {
            assert_eq!(short_name(raw), "", "{raw:?}");
            let found = list(vec![sighting(Source::Bluetooth, 1, raw, 50)]);
            assert_eq!(found, [], "{raw:?}");
        }
        assert_eq!(short_name("\0滑鼠\0"), "滑鼠");
    }

    #[test]
    fn two_devices_of_the_same_model_stay_separate() {
        let left = sighting(Source::Bluetooth, 1, "Xbox Controller", 40);
        let right = sighting(Source::Bluetooth, 2, "Xbox Controller", 90);
        assert_eq!(list(vec![left, right]).len(), 2);
        // 同一個接收器上的兩部裝置
        let mut a = sighting(Source::Vendor, 3, "Logitech", 40);
        let mut b = sighting(Source::Vendor, 3, "Logitech", 60);
        (a.slot, b.slot) = (1, 2);
        assert_eq!(list(vec![a, b]).len(), 2);
    }

    #[test]
    fn a_current_system_value_beats_an_old_vendor_value() {
        let mut vendor = sighting(Source::Vendor, 1, "Mouse", 90);
        vendor.age_ms = Some(600_000);
        let system = sighting(Source::Bluetooth, 1, "Mouse", 30);
        assert_eq!(list(vec![vendor, system]), [("Mouse".to_string(), 30)]);
    }

    #[test]
    fn the_cable_form_replaces_the_receiver_form() {
        // 以裝置識別碼對應
        let mut radio = sighting(Source::Vendor, 1, "PRO X", 50);
        let mut cable = sighting(Source::Vendor, 2, "PRO X", 51);
        radio.reading.unit = Some([1, 2, 3, 4]);
        cable.reading.unit = Some([1, 2, 3, 4]);
        cable.wired = true;
        assert_eq!(
            list(vec![radio.clone(), cable.clone()]),
            [("PRO X".to_string(), 51)]
        );
        // 沒有識別碼時，只有過時的無線讀數讓位
        (radio.reading.unit, cable.reading.unit) = (None, None);
        (radio.product, cable.product) = (Some(("R", "V3")), Some(("R", "V3")));
        assert_eq!(list(vec![radio.clone(), cable.clone()]).len(), 2);
        radio.age_ms = Some(60_000);
        assert_eq!(list(vec![radio, cable]), [("PRO X".to_string(), 51)]);
    }

    #[test]
    fn xinput_gives_way_only_when_every_slot_is_explained() {
        let slot = |name: &str| {
            let mut s = sighting(Source::XInput, 0, name, 70);
            s.kind = WirelessDeviceKind::Gamepad;
            s
        };
        let mut pad = sighting(Source::Bluetooth, 1, "Xbox Wireless Controller", 64);
        pad.kind = WirelessDeviceKind::Gamepad;
        let one = list(vec![slot("#1"), pad.clone()]);
        assert_eq!(one, [("Xbox Wireless Controller".to_string(), 64)]);
        assert_eq!(list(vec![slot("#1"), slot("#2"), pad.clone()]).len(), 3);
        pad.product = Some(("Sony", "DualSense"));
        assert_eq!(list(vec![slot("#1"), pad]).len(), 2);
    }

    #[test]
    fn old_and_unknown_values_are_marked() {
        let mut old = sighting(Source::Vendor, 1, "Mouse", 33);
        old.age_ms = Some(400_000);
        old.reading.precision = BatteryPrecision::Step;
        let device = combine(vec![old], 1_000_000).remove(0);
        let details = device.details.as_ref().expect("細項");
        assert_eq!(details.old_since_ms, Some(600_000));
        assert!(details.charging_unknown && !device.charging);
        assert_eq!(details.evidence, BatteryEvidence::Independent);
        assert_eq!(device.level_text(), "約 33%");

        let mut nothing = sighting(Source::Vendor, 1, "Mouse", 33);
        nothing.reading.percent = None;
        assert_eq!(list(vec![nothing]).len(), 0);
    }

    #[test]
    fn devices_with_the_same_name_keep_their_order_when_levels_cross() {
        // 以查證程度辨認是哪一部：它不影響順序
        let order = |a: u8, b: u8, swap: bool| -> Vec<BatteryEvidence> {
            let first = sighting(Source::Bluetooth, 1, "Pad", a);
            let mut second = sighting(Source::Bluetooth, 2, " pad", b);
            second.evidence = BatteryEvidence::Specified;
            let mut all = vec![first, sighting(Source::Bluetooth, 3, "Mouse", 45), second];
            if swap {
                all.reverse();
            }
            combine(all, 0)
                .into_iter()
                .filter(|d| d.name.eq_ignore_ascii_case("pad"))
                .filter_map(|d| d.details.map(|details| details.evidence))
                .collect()
        };
        let expected = [BatteryEvidence::Independent, BatteryEvidence::Specified];
        for (a, b) in [(40, 50), (50, 40), (50, 50), (90, 5)] {
            assert_eq!(order(a, b, false), expected, "{a} {b}");
            assert_eq!(order(a, b, true), expected, "{a} {b}");
        }

        // 同一個接收器上的兩部以位置排序；整組以最低的一部排在別的裝置前面
        let slot = |slot, percent| Sighting {
            slot,
            ..sighting(Source::Vendor, 4, "Logitech", percent)
        };
        let other = sighting(Source::Vendor, 5, "A", 45);
        let sorted = list(vec![other, slot(2, 40), slot(1, 60)]);
        let levels: Vec<_> = sorted.iter().map(|d| d.1).collect();
        assert_eq!(levels, [60, 40, 45]);
    }

    #[test]
    fn lowest_battery_comes_first() {
        let mut charging = sighting(Source::Vendor, 1, "A", 12);
        charging.reading.charging = Some(true);
        let sorted = list(vec![
            sighting(Source::Vendor, 2, "C", 80),
            charging,
            sighting(Source::Vendor, 3, "B", 12),
        ]);
        let names: Vec<_> = sorted.iter().map(|d| d.0.as_str()).collect();
        assert_eq!(names, ["B", "A", "C"]);
    }
}
