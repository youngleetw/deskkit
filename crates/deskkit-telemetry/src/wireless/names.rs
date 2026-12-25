//! 由 Windows 顯示的名稱判斷裝置種類，並去掉藍牙名稱後面的服務名稱。
//!
//! 只在裝置本身沒有說明種類時使用；看不出來就是 `Other`，不猜測。

#![forbid(unsafe_code)]

use deskkit_battery::{merge, registry};
use deskkit_common::WirelessDeviceKind::{self, Gamepad, Headset, Keyboard, Mouse, Other};

/// 說明種類的一般用詞。英文要整個單字相同；中文不以空格分詞，出現在名稱裡就算。
/// 遙控器不屬於任何一種，列出來是為了讓「Remote Controller」不被當成手把。
const WORDS: &[(WirelessDeviceKind, &[&str])] = &[
    (
        Mouse,
        &["mouse", "trackball", "滑鼠", "鼠标", "軌跡球", "轨迹球"],
    ),
    (Keyboard, &["keyboard", "keypad", "鍵盤", "键盘"]),
    (
        Headset,
        &[
            "headset",
            "headphone",
            "headphones",
            "earphone",
            "earphones",
            "earbud",
            "earbuds",
            "buds",
            "speaker",
            "soundbar",
            "耳機",
            "耳机",
            "耳麥",
            "耳麦",
            "喇叭",
            "音響",
            "音响",
            "音箱",
        ],
    ),
    (
        Gamepad,
        &[
            "gamepad",
            "joystick",
            "controller",
            "手把",
            "手柄",
            "控制器",
        ],
    ),
    (Other, &["remote", "遙控", "遥控"]),
];

/// 名稱裡沒有一般用詞、對照表也沒有的產品系列，取自廠商的產品頁；比對名稱的開頭。
const FAMILIES: &[(&str, WirelessDeviceKind)] = &[
    ("airpods", Headset),
    ("beats ", Headset),
    ("linkbuds", Headset),
    ("wf-1000x", Headset),
    ("wh-1000x", Headset),
    ("mx keys", Keyboard),
];

/// Windows 的藍牙驅動程式加在裝置名稱後面的服務名稱。
const SERVICES: &[&str] = &[
    "Hands-Free",
    "Hands-Free AG",
    "Hands-Free AG Audio",
    "Hands-Free HF",
    "Hands-Free HF Audio",
    "A2DP SNK",
    "Avrcp Transport",
];

/// 沒有品牌的產品名稱至少要這麼多個字母與數字；「M3」這類短名稱說明不了什麼。
const TELLING: usize = 6;

/// 由名稱判斷種類。依序看一般用詞、產品系列與電量對照表中的產品。
pub fn classify_device_kind(name: &str) -> WirelessDeviceKind {
    let name = name.trim().to_lowercase();
    let words = words_of(&name);
    let says = |word: &&str| {
        if word.is_ascii() {
            words.contains(word)
        } else {
            name.contains(*word)
        }
    };
    let said = WORDS.iter().filter(|(_, list)| list.iter().any(says));
    if let Some(kind) = agreed(said.map(|(kind, _)| *kind)) {
        return kind;
    }
    FAMILIES
        .iter()
        .find(|(family, _)| name.starts_with(family))
        .map_or_else(|| listed_kind(&name), |(_, kind)| *kind)
}

/// 對照表中名稱完全相同的產品；同名的產品種類不同時不採用。
fn listed_kind(name: &str) -> WirelessDeviceKind {
    // 「for Mac」「for Business」是同一款產品的不同版本
    let name = name.split(" for ").next().unwrap_or(name);
    let name = words_of(name);
    let alone = name.iter().map(|word| word.chars().count()).sum::<usize>() >= TELLING;
    let same = registry::entries().iter().filter(|entry| {
        let brand = entry.brand.to_lowercase();
        let product = entry.name.to_lowercase();
        let (brand, product) = (words_of(&brand), words_of(&product));
        !product.is_empty()
            && match name.strip_prefix(brand.as_slice()) {
                Some(rest) if !brand.is_empty() => rest == product,
                _ => alone && name == product,
            }
    });
    agreed(same.map(|entry| entry.kind)).unwrap_or(Other)
}

/// 全部相同時就是那一種，互相矛盾時為 `Other`；一個都沒有時為 `None`。
fn agreed(mut kinds: impl Iterator<Item = WirelessDeviceKind>) -> Option<WirelessDeviceKind> {
    let first = kinds.next()?;
    Some(if kinds.all(|kind| kind == first) {
        first
    } else {
        Other
    })
}

fn words_of(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect()
}

/// 去掉 Windows 加上的服務名稱。只剩服務名稱時保留原樣，沒有名稱時為「藍牙裝置」。
pub fn clean_bluetooth_device_name(raw: &str) -> String {
    let mut name = raw.trim();
    while let Some(shorter) = SERVICES.iter().find_map(|service| without(name, service)) {
        name = shorter;
    }
    let name = merge::short_name(name);
    if name.is_empty() {
        "藍牙裝置".to_string()
    } else {
        name
    }
}

/// `name` 以空白加上 `service` 結尾時，回傳前面不是空的部分。
fn without<'a>(name: &'a str, service: &str) -> Option<&'a str> {
    let (rest, tail) = name.split_at_checked(name.len().checked_sub(service.len())?)?;
    let device = rest.trim_end();
    let separate = device.len() < rest.len();
    (separate && !device.is_empty() && tail.eq_ignore_ascii_case(service)).then_some(device)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(kind: WirelessDeviceKind, names: &[&str]) {
        for name in names {
            assert_eq!(classify_device_kind(name), kind, "{name}");
        }
    }

    #[test]
    fn general_words_tell_the_kind() {
        check(Mouse, &["Contoso Travel MOUSE", "辦公室的滑鼠", "蓝牙鼠标"]);
        check(Keyboard, &["Desk Keyboard 5", "小鍵盤", "机械键盘 87"]);
        check(
            Headset,
            &["Contoso Buds 2", "Kitchen Speaker", "運動耳機", "桌上音箱"],
        );
        check(
            Gamepad,
            &["Wireless Controller", "無線控制器", "客廳手把", "游戏手柄"],
        );
    }

    #[test]
    fn short_words_inside_other_words_do_not_count() {
        check(
            Other,
            &["Budsworth Lamp", "Mousepad Light", "Loudspeakerless"],
        );
    }

    #[test]
    fn unknown_or_contradictory_names_are_other() {
        check(
            Other,
            &[
                "",
                "   ",
                "Contoso 1234",
                "Young 的手機",
                "Keyboard and Mouse",
                "鍵盤滑鼠組",
                "TV Remote Controller",
                "冷氣遙控器",
            ],
        );
    }

    #[test]
    fn product_families_are_known_by_the_start_of_the_name() {
        check(
            Headset,
            &["AirPods Pro", "Beats Flex", "LinkBuds S", "WH-1000XM5"],
        );
        check(Keyboard, &["MX Keys", "MX KEYS B"]);
        check(Other, &["Beatsmith Drum", "My WH-1000", "Heartbeats Band"]);
    }

    #[test]
    fn listed_products_need_the_same_name() {
        check(Mouse, &["MX Master 3S", "Logitech MX Master 3S for Mac"]);
        check(Mouse, &["Lenovo Legion M7"]);
        check(Keyboard, &["Pebble Keys 2"]);
        check(Gamepad, &["DualSense", "Sony DualSense Edge"]);
        // 太短、只有一部分相同，或同名的滑鼠與耳機都有
        check(
            Other,
            &["M7", "MX Master 3S Case", "Logitech", "Logitech G Pro"],
        );
    }

    #[test]
    fn service_names_are_removed_from_the_end() {
        for (raw, clean) in [
            ("Contoso Buds Hands-Free AG", "Contoso Buds"),
            ("  Contoso Buds hands-free hf audio ", "Contoso Buds"),
            ("耳機 Avrcp Transport", "耳機"),
            ("車用耳機 A2DP SNK Hands-Free", "車用耳機"),
            ("Contoso Buds", "Contoso Buds"),
            // 名稱的一部分，不是 Windows 加上的
            ("MyHands-Free", "MyHands-Free"),
            ("Hands-Free Kit", "Hands-Free Kit"),
        ] {
            assert_eq!(clean_bluetooth_device_name(raw), clean, "{raw}");
        }
    }

    #[test]
    fn a_very_long_bluetooth_name_is_cut() {
        let cleaned = clean_bluetooth_device_name(&"n".repeat(5_000));
        assert_eq!(cleaned.chars().count(), merge::MAX_NAME_CHARS);
        assert_eq!(clean_bluetooth_device_name("\0\u{1}"), "藍牙裝置");
    }

    #[test]
    fn a_cleaned_name_is_never_empty() {
        assert_eq!(
            clean_bluetooth_device_name(" Hands-Free AG "),
            "Hands-Free AG"
        );
        for raw in ["", " \t"] {
            assert_eq!(clean_bluetooth_device_name(raw), "藍牙裝置");
        }
    }
}
