//! `AirPods` 與 Beats 的藍牙廣播：只接收，不送出任何東西。
//!
//! 廣播沒有擁有者資訊，鄰座的耳機也收得到，因此 [`decide`] 只處理目前確實連接到這台電腦的
//! 型號，並在分不出是哪一副時什麼都不顯示。發送端位址只在一次判斷中用來區分來源，
//! 不寫入記錄也不保存。

use deskkit_common::BatteryPartKind::{Case, Left, Right};

use crate::reading::{Reading, part};

/// Apple 的廠商識別碼（藍牙）。
pub const APPLE: u16 = 0x004C;

/// 較弱的訊號不採用（dBm）。
const WEAKEST_DBM: i16 = -90;
/// 強度相差在這個範圍內的發送端可能是同一副，也可能是旁邊的另一副（dB）。
const SIMILAR_DB: i16 = 12;
const FRESH_MS: u64 = 10_000;
const EXPIRED_MS: u64 = 60_000;

/// 支援的型號：編號、名稱、是否分左右耳。
const MODELS: [(u16, &str, bool); 29] = [
    (0x2002, "AirPods", true),
    (0x200F, "AirPods 2", true),
    (0x2013, "AirPods 3", true),
    (0x2019, "AirPods 4", true),
    (0x201B, "AirPods 4 ANC", true),
    (0x200A, "AirPods Max", false),
    (0x201F, "AirPods Max", false),
    (0x202D, "AirPods Max 2", false),
    (0x200E, "AirPods Pro", true),
    (0x2014, "AirPods Pro 2", true),
    (0x2024, "AirPods Pro 2", true),
    (0x2027, "AirPods Pro 3", true),
    (0x2012, "Beats Fit Pro", true),
    (0x2010, "Beats Flex", false),
    (0x201A, "Beats Pill", false),
    (0x2600, "Beats Pill+", false),
    (0x2006, "Beats Solo 3", false),
    (0x2025, "Beats Solo 4", false),
    (0x2026, "Beats Solo Buds", true),
    (0x200C, "Beats Solo Pro", false),
    (0x2009, "Beats Studio 3", false),
    (0x2011, "Beats Studio Buds", true),
    (0x2016, "Beats Studio Buds+", true),
    (0x2017, "Beats Studio Pro", false),
    (0x2005, "BeatsX", false),
    (0x2003, "Powerbeats 3", false),
    (0x200D, "Powerbeats 4", false),
    (0x200B, "Powerbeats Pro", true),
    (0x201D, "Powerbeats Pro 2", true),
];

/// 型號名稱；不認識的編號為 `None`，不猜測。
#[must_use]
pub fn model_name(model: u16) -> Option<&'static str> {
    MODELS
        .iter()
        .find(|(id, _, _)| *id == model)
        .map(|(_, name, _)| *name)
}

/// 由藍牙裝置節點的識別字串取出 Apple 產品的型號與裝置位址；不是 Apple 產品時為 `None`。
///
/// 位址只用來在記憶體內對照系統的「目前連接」清單。
#[must_use]
pub fn paired_product(instance_id: &str) -> Option<(u16, u64)> {
    let id = instance_id.to_ascii_uppercase();
    let rest = id.strip_prefix("BTHENUM\\")?;
    let (vendor, rest) = rest.split_once("VID&")?.1.split_once("_PID&")?;
    if !vendor.ends_with("004C") {
        return None;
    }
    let model = u16::from_str_radix(rest.get(..4)?, 16).ok()?;
    let last = rest.rsplit('&').next()?;
    let address = u64::from_str_radix(last.split('_').next()?.get(..12)?, 16).ok()?;
    (address != 0).then_some((model, address))
}

/// 收到的一則廣播（已去掉廠商識別碼）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    /// 發送端，只用來區分來源
    pub sender: u64,
    /// 訊號強度（dBm）
    pub strength_dbm: i16,
    /// 收到的時間（單調毫秒）
    pub at_ms: u64,
    /// 廣播內容
    pub payload: Vec<u8>,
}

/// 一個電池的電量（0–10 格）與充電狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cell {
    tenths: u8,
    charging: bool,
}

/// 左耳（或單一電池）、右耳、充電盒。
type Cells = [Option<Cell>; 3];

/// 解讀一則廣播；不是配對訊息、型號不明或格式不符時為 `None`。
fn parse(payload: &[u8]) -> Option<(u16, Cells)> {
    let mut rest = payload;
    let record = loop {
        let [kind, length, tail @ ..] = rest else {
            return None;
        };
        let content = tail.get(..usize::from(*length))?;
        // 第一個位元組不是 01 的是「正在配對」形式，沒有電量
        if *kind == 0x07 && content.len() >= 25 && content[0] == 0x01 {
            break content;
        }
        rest = &tail[content.len()..];
    };
    let model = u16::from_le_bytes([record[1], record[2]]);
    let (_, _, split) = MODELS.iter().find(|(id, _, _)| *id == model)?;
    let (status, levels, extra) = (record[3], record[4], record[5]);
    let cell = |tenths: u8, bit: u8| {
        (tenths <= 10).then_some(Cell {
            tenths,
            charging: extra & bit != 0,
        })
    };
    let (primary, other) = (cell(levels & 0x0F, 0x10), cell(levels >> 4, 0x20));
    if !split {
        let single = match (primary, other) {
            (Some(Cell { tenths: 0, .. }), Some(other)) if other.tenths > 0 => Some(other),
            _ => primary,
        };
        return Some((model, [single, None, None]));
    }
    // 充電盒沒有新數值時送出 0
    let case = cell(extra & 0x0F, 0x40).filter(|c| c.tenths > 0);
    Some(if status & 0x20 != 0 {
        (model, [primary, other, case])
    } else {
        (model, [other, primary, case])
    })
}

/// 兩則廣播都有的數值是否相符（容許相差一格）。
fn agree(a: Cells, b: Cells) -> bool {
    a.iter().zip(b).all(|(a, b)| match (a, b) {
        (Some(a), Some(b)) => a.tenths.abs_diff(b.tenths) <= 1 && a.charging == b.charging,
        _ => true,
    })
}

/// 判斷目前連接的這個型號的電量；分不出是哪一副或沒有收到時為 `None`。
///
/// `connected` 為這台電腦目前連接中的型號；同一型號連接兩副時無法分辨。
#[must_use]
pub fn decide(model: u16, connected: &[u16], heard: &[Heard], now_ms: u64) -> Option<Reading> {
    if connected.iter().filter(|m| **m == model).count() != 1 {
        return None;
    }
    let age = |at: u64| now_ms.saturating_sub(at);
    let mut messages: Vec<(&Heard, Cells)> = heard
        .iter()
        .filter(|h| h.strength_dbm >= WEAKEST_DBM && age(h.at_ms) <= EXPIRED_MS)
        .filter_map(|h| parse(&h.payload).map(|(id, cells)| (id, h, cells)))
        .filter(|(id, _, _)| *id == model)
        .map(|(_, h, cells)| (h, cells))
        .collect();
    if messages.iter().any(|(h, _)| age(h.at_ms) <= FRESH_MS) {
        messages.retain(|(h, _)| age(h.at_ms) <= FRESH_MS);
    }
    // 每個發送端只看最新的一則
    messages.sort_by_key(|(h, _)| std::cmp::Reverse(h.at_ms));
    let mut latest: Vec<(&Heard, Cells)> = Vec::new();
    for message in messages {
        if latest.iter().all(|(h, _)| h.sender != message.0.sender) {
            latest.push(message);
        }
    }
    latest.sort_by_key(|(h, _)| std::cmp::Reverse(h.strength_dbm));
    let (nearest, mut cells) = latest.first().copied()?;
    for (heard, others) in latest.iter().skip(1) {
        if nearest.strength_dbm.saturating_sub(heard.strength_dbm) > SIMILAR_DB {
            break;
        }
        // 相近的兩個發送端說法不同：可能是別人的耳機
        if !agree(cells, *others) {
            return None;
        }
        if nearest.at_ms.abs_diff(heard.at_ms) <= FRESH_MS {
            for (mine, theirs) in cells.iter_mut().zip(others) {
                *mine = mine.or(*theirs);
            }
        }
    }
    reading(model, cells)
}

fn reading(model: u16, cells: Cells) -> Option<Reading> {
    let (_, name, split) = MODELS.iter().find(|(id, _, _)| *id == model)?;
    let mut reading = if *split {
        let parts = [Left, Right, Case].into_iter().zip(cells);
        Reading::from_parts(
            parts
                .map(|(kind, cell)| {
                    cell.map_or(part(kind, 0xFF, None), |c| {
                        part(kind, c.tenths * 10, Some(c.charging))
                    })
                })
                .collect(),
        )
    } else {
        let cell = cells[0]?;
        Reading::percent(cell.tenths * 10).charging(Some(cell.charging))
    };
    reading.percent?;
    reading.name = Some((*name).to_string());
    Some(reading.estimated())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(model: u16, status: u8, levels: u8, extra: u8) -> Vec<u8> {
        let [low, high] = model.to_le_bytes();
        let mut out = vec![0x07, 0x19, 0x01, low, high, status, levels, extra, 3, 0, 0];
        out.resize(27, 0xEE);
        out
    }

    fn heard(sender: u64, strength_dbm: i16, at_ms: u64, payload: Vec<u8>) -> Heard {
        Heard {
            sender,
            strength_dbm,
            at_ms,
            payload,
        }
    }

    fn levels(reading: &Reading) -> Vec<(Option<u8>, Option<bool>)> {
        reading
            .parts
            .iter()
            .map(|p| (p.percent, p.charging))
            .collect()
    }

    const PRO_2: u16 = 0x2014;

    /// 規格範例。
    #[test]
    fn worked_example_and_its_mirror() {
        let left_primary = message(PRO_2, 0x2B, 0x78, 0x95);
        assert_eq!(
            left_primary[..8],
            [7, 0x19, 1, 0x14, 0x20, 0x2B, 0x78, 0x95]
        );
        let got = decide(PRO_2, &[PRO_2], &[heard(1, -50, 0, left_primary)], 100).expect("讀數");
        assert_eq!(
            levels(&got),
            [
                (Some(80), Some(true)),
                (Some(70), Some(false)),
                (Some(50), Some(false))
            ]
        );
        assert_eq!((got.percent, got.charging), (Some(70), Some(false)));
        assert_eq!(got.name.as_deref(), Some("AirPods Pro 2"));

        let right_primary = message(PRO_2, 0x0B, 0x78, 0x95);
        let got = decide(PRO_2, &[PRO_2], &[heard(1, -50, 0, right_primary)], 100).expect("讀數");
        assert_eq!(
            levels(&got)[..2],
            [(Some(70), Some(false)), (Some(80), Some(true))]
        );
    }

    #[test]
    fn other_records_may_come_first() {
        let mut payload = vec![0x10, 0x02, 0xAA, 0xBB];
        payload.extend(message(PRO_2, 0x20, 0x55, 0x0F));
        let got = decide(PRO_2, &[PRO_2], &[heard(1, -50, 0, payload)], 0).expect("讀數");
        assert_eq!(got.percent, Some(50));
        assert_eq!(got.parts[2].percent, None, "充電盒沒有數值");
    }

    #[test]
    fn strangers_earbuds_are_never_shown() {
        let mine = heard(1, -50, 0, message(PRO_2, 0x20, 0x88, 0x05));
        // 沒有連接、連接的是別的型號、連接兩副相同型號
        assert_eq!(decide(PRO_2, &[], std::slice::from_ref(&mine), 0), None);
        assert_eq!(
            decide(PRO_2, &[0x200E], std::slice::from_ref(&mine), 0),
            None
        );
        assert_eq!(
            decide(PRO_2, &[PRO_2, PRO_2], std::slice::from_ref(&mine), 0),
            None
        );
        // 太弱、太舊
        let weak = heard(1, -91, 0, mine.payload.clone());
        assert_eq!(decide(PRO_2, &[PRO_2], &[weak], 0), None);
        assert_eq!(
            decide(PRO_2, &[PRO_2], std::slice::from_ref(&mine), 60_001),
            None
        );
        // 強度相近而內容不同
        let near = heard(2, -60, 0, message(PRO_2, 0x20, 0x55, 0x05));
        assert_eq!(decide(PRO_2, &[PRO_2], &[mine.clone(), near], 0), None);
        let charging = heard(2, -60, 0, message(PRO_2, 0x20, 0x88, 0x15));
        assert_eq!(decide(PRO_2, &[PRO_2], &[mine.clone(), charging], 0), None);
        // 明顯較遠的另一副不影響
        let far = heard(2, -63, 0, message(PRO_2, 0x20, 0x55, 0x05));
        let got = decide(PRO_2, &[PRO_2], &[mine, far], 0).expect("讀數");
        assert_eq!(got.percent, Some(80));
    }

    #[test]
    fn missing_values_are_filled_from_an_agreeing_message() {
        let right_only = heard(1, -50, 5_000, message(PRO_2, 0x20, 0xF8, 0x0F));
        let with_case = heard(2, -55, 1_000, message(PRO_2, 0x20, 0x77, 0x04));
        let got = decide(PRO_2, &[PRO_2], &[right_only, with_case], 6_000).expect("讀數");
        assert_eq!(
            levels(&got),
            [
                (Some(80), Some(false)),
                (Some(70), Some(false)),
                (Some(40), Some(false))
            ]
        );
    }

    #[test]
    fn single_battery_products() {
        const MAX: u16 = 0x200A;
        let plain = heard(1, -50, 0, message(MAX, 0, 0x06, 0x10));
        let got = decide(MAX, &[MAX], &[plain], 0).expect("讀數");
        assert_eq!((got.percent, got.charging), (Some(60), Some(true)));
        assert_eq!(got.parts.len(), 0);
        let high = heard(1, -50, 0, message(MAX, 0, 0x90, 0x20));
        let got = decide(MAX, &[MAX], &[high], 0).expect("讀數");
        assert_eq!((got.percent, got.charging), (Some(90), Some(true)));
    }

    #[test]
    fn device_paths_name_the_paired_product() {
        let path = r"BTHENUM\{0000110b-0000-1000-8000-00805f9b34fb}_VID&0001004C_PID&2014\7&1A2B&0&A1B2C3D4E5F6_C00000000";
        assert_eq!(paired_product(path), Some((PRO_2, 0xA1B2_C3D4_E5F6)));
        assert_eq!(paired_product(&path.replace("004C", "0075")), None);
        assert_eq!(paired_product(&path.replace("A1B2C3D4E5F6", "0")), None);
        assert_eq!(paired_product(r"BTHENUM\DEV_A1B2C3D4E5F6\7&1"), None);
        assert_eq!(paired_product(""), None);
    }

    #[test]
    fn malformed_messages_are_ignored() {
        let good = message(PRO_2, 0x20, 0x55, 0x05);
        assert_eq!(parse(&good[..20]), None);
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&[7]), None);
        let mut pairing = good.clone();
        pairing[2] = 0x00;
        assert_eq!(parse(&pairing), None);
        assert_eq!(parse(&message(0x2099, 0x20, 0x55, 0x05)), None, "不明型號");
        // 11–14 是無效的格數
        let (_, cells) = parse(&message(PRO_2, 0x20, 0xCB, 0x0D)).expect("訊息");
        assert_eq!(cells, [None; 3]);
        assert_eq!(reading(PRO_2, cells), None);
    }
}
