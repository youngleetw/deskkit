//! Quiet Glass 共享設計系統常數、同心圓角幾何公式與硬體裝置名稱清洗工具。
//!
//! 本模組為純數學與字串處理，不依賴任何 Win32 API，可於宿主、渲染層與 WASM 小工具共用。

#![forbid(unsafe_code)]

/// Quiet Glass 基準間距網格單位（4 DIP / 4px 網格）。
pub const SPACING_UNIT_DIP: f32 = 4.0;

/// 卡片標準內邊距（DIP，對齊 4px 網格）。
pub const CARD_PADDING_DIP: f32 = 16.0;

/// 緊湊型卡片內邊距（DIP，適用於 `2x2` 等精簡尺寸）。
pub const CARD_PADDING_COMPACT_DIP: f32 = 16.0;

/// 舒展型卡片內邊距（DIP，適用於 `4x2` / `4x4` / `6x4` 寬鬆呼吸版面；標準內距範圍 16–18 的上限）。
pub const CARD_PADDING_RELAXED_DIP: f32 = 18.0;

/// 只有一格寬或一格高的卡片（`1x2`、`2x1`）的內邊距（DIP）：與 24 DIP 圓角同心時內圓角為 14 DIP。
pub const CARD_PADDING_SLIM_DIP: f32 = 10.0;

/// 正文字級下限（DIP）。
pub const FONT_BODY_MIN_DIP: f32 = 13.0;

/// 次要資訊字級下限（DIP）。
pub const FONT_SECONDARY_MIN_DIP: f32 = 12.0;

/// 輔助標註字級下限（DIP）；小工具內任何文字都不得小於此值。
pub const FONT_CAPTION_MIN_DIP: f32 = 11.5;

/// 暗色卡面次要文字的不透明度下限。
pub const DARK_TEXT_SECONDARY_MIN_ALPHA: f32 = 0.68;

/// 暗色卡面第三級文字的不透明度下限。
pub const DARK_TEXT_TERTIARY_MIN_ALPHA: f32 = 0.48;

/// 緊密子項目間距（DIP，1×4px）。
pub const CARD_GAP_TIGHT_DIP: f32 = 4.0;

/// 緊湊子項目間距（DIP，2×4px）。
pub const CARD_GAP_COMPACT_DIP: f32 = 8.0;

/// 標準子項目間距（DIP，3×4px）。
pub const CARD_GAP_DIP: f32 = 12.0;

/// 同心內圓角最小半徑（DIP，避免內嵌元素圓角過小而顯得尖銳）。
pub const CARD_INNER_MIN_RADIUS_DIP: f32 = 8.0;

/// 依 Quiet Glass 同心圓角公式計算內嵌元件圓角半徑：`max(8.0, outer - inset)`。
///
/// - 當 `outer <= 0.0`、`outer` 非有限數或 `inset` 為 `NaN` 時安全回傳 `0.0`。
/// - 負值 `inset` 視為 `0.0`，避免內圓角超過外圓角。
#[must_use]
pub const fn concentric_radius(outer: f32, inset: f32) -> f32 {
    if !outer.is_finite() || outer <= 0.0 || inset.is_nan() {
        return 0.0;
    }
    let clamped_inset = if inset < 0.0 { 0.0 } else { inset };
    let diff = outer - clamped_inset;
    if diff > CARD_INNER_MIN_RADIUS_DIP {
        diff
    } else {
        CARD_INNER_MIN_RADIUS_DIP
    }
}

/// 將任意 DIP 數值四捨五入對齊至最接近的 4px（[`SPACING_UNIT_DIP`]）倍數。
///
/// 非有限數（`NaN`、`±∞`）安全回傳 `0.0`，並將 `-0.0` 正規化為 `0.0`。
#[must_use]
pub fn snap_to_4px(value: f32) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    let snapped = (value / SPACING_UNIT_DIP).round() * SPACING_UNIT_DIP;
    if snapped == 0.0 { 0.0 } else { snapped }
}

/// 清洗硬體與音訊／無線週邊裝置顯示名稱，保留簡潔主名稱。
///
/// 處理規則：
/// 1. 移除常見商標記號：`(R)`、`(TM)`、`(C)`、`®`、`™`、`©`（不分大小寫）。
/// 2. 移除括號內（`(...)` 與全形 `（...）`）的硬體連線、協定與驅動贅詞
///    （如 `(USB cable)`、`(USB)`、`(USB-C)`、`(Bluetooth)`、`(BLE)`、`(2.4G)`、`(2.4GHz)`、
///    `(Wireless)`、`(Wired)`、`(Dongle)`、`(Receiver)`、`(HID)`、`(Realtek ...)`、
///    `(High Definition Audio ...)`、`(USB Audio ...)` 等）。
/// 3. 移除以 ` - ` / ` – ` / ` — ` 連接的尾部連線贅詞。
/// 4. 合併連續空白並去除前後空白；若清洗後為空字串，安全退回原始 `raw.trim()`。
#[must_use]
pub fn clean_hardware_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let without_trademarks = strip_trademark_markers(trimmed);
    let without_parens = strip_noise_parentheses(&without_trademarks);
    let without_suffix = strip_trailing_noise_suffix(&without_parens);
    let collapsed = collapse_whitespace(&without_suffix);

    if collapsed.is_empty() {
        trimmed.to_string()
    } else {
        collapsed
    }
}

/// 移除商標符號（`®`、`™`、`©`）及括號商標標記（`(R)`、`(TM)`、`(C)`，支援全形括號與不分大小寫）。
fn strip_trademark_markers(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(ch) = rest.chars().next() {
        if matches!(ch, '®' | '™' | '©') {
            rest = &rest[ch.len_utf8()..];
            continue;
        }
        if matches!(ch, '(' | '（') {
            if let Some(after_marker) = consume_trademark_paren(rest) {
                rest = after_marker;
                continue;
            }
        }
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }

    out
}

/// 若 `s` 以 `(R)` / `(TM)` / `(C)`（或全形括號對應形式）開頭，回傳其後的切片。
fn consume_trademark_paren(s: &str) -> Option<&str> {
    let open = s.chars().next()?;
    if !matches!(open, '(' | '（') {
        return None;
    }
    let after_open = &s[open.len_utf8()..];
    let mut end_idx = None;
    for (idx, ch) in after_open.char_indices() {
        if matches!(ch, ')' | '）') {
            end_idx = Some((idx, ch.len_utf8()));
            break;
        }
        if matches!(ch, '(' | '（') || idx > 8 {
            return None;
        }
    }
    let (close_idx, close_len) = end_idx?;
    let inner = after_open[..close_idx].trim();
    if inner.eq_ignore_ascii_case("r")
        || inner.eq_ignore_ascii_case("tm")
        || inner.eq_ignore_ascii_case("c")
    {
        Some(&after_open[close_idx + close_len..])
    } else {
        None
    }
}

/// 移除成對括號中屬於連線方式、驅動程式或音訊端點贅詞的片段（支援巢狀括號與全形括號）。
fn strip_noise_parentheses(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(ch) = rest.chars().next() {
        if matches!(ch, '(' | '（') {
            if let Some((inner, after_close)) = split_balanced_paren(rest) {
                if is_hardware_noise_phrase(inner) {
                    if !out.ends_with(char::is_whitespace) && !out.is_empty() {
                        out.push(' ');
                    }
                    rest = after_close;
                    continue;
                }
                let full_len = rest.len() - after_close.len();
                out.push_str(&rest[..full_len]);
                rest = after_close;
                continue;
            }
        }
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }

    out
}

/// 從以 `'('` 或 `'（'` 開頭的字串中找出對應閉括號，回傳 `(括號內部內容, 閉括號後剩餘切片)`。
fn split_balanced_paren(s: &str) -> Option<(&str, &str)> {
    let open = s.chars().next()?;
    if !matches!(open, '(' | '（') {
        return None;
    }
    let open_len = open.len_utf8();
    let mut depth: u32 = 1;

    for (idx, ch) in s[open_len..].char_indices() {
        match ch {
            '(' | '（' => depth = depth.saturating_add(1),
            ')' | '）' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let inner = &s[open_len..open_len + idx];
                    let after = &s[open_len + idx + ch.len_utf8()..];
                    return Some((inner, after));
                }
            }
            _ => {}
        }
    }
    None
}

/// 移除尾部以 ` - `、` – `、` — ` 分隔的連線／驅動贅詞。
fn strip_trailing_noise_suffix(input: &str) -> String {
    const SEPARATORS: &[&str] = &[" - ", " – ", " — "];
    let mut current = input.trim();

    loop {
        let mut stripped = false;
        for sep in SEPARATORS {
            if let Some((head, tail)) = current.rsplit_once(sep) {
                if !tail.trim().is_empty() && is_hardware_noise_phrase(tail) {
                    current = head.trim();
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            break;
        }
    }

    current.to_string()
}

/// 判斷片語是否屬於硬體連線、協定、音訊端點或驅動贅詞。
fn is_hardware_noise_phrase(inner: &str) -> bool {
    const NOISE_SUBSTRINGS: &[&str] = &[
        "realtek",
        "high definition audio",
        "hd audio",
        "usb audio",
        "usb-c audio",
        "usb pnp sound",
        "usb pnp audio",
        "display audio",
        "hands-free",
        "bluetooth",
        "unifying receiver",
        "bolt receiver",
        "lightspeed",
    ];

    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return true;
    }

    let stripped = strip_windows_enum_prefix(trimmed);
    let lower = stripped.to_ascii_lowercase();

    if NOISE_SUBSTRINGS.iter().any(|pat| lower.contains(pat)) {
        return true;
    }

    let mut had_token = false;
    for tok in lower.split(|c: char| c.is_whitespace() || matches!(c, '/' | ',' | '+' | '|' | '&'))
    {
        if tok.is_empty() {
            continue;
        }
        had_token = true;
        if !is_connection_noise_token(tok) {
            return false;
        }
    }

    had_token
}

/// 移除 Windows 重插裝置時的編號前綴（例如 `"2- Realtek Audio"` → `"Realtek Audio"`）。
fn strip_windows_enum_prefix(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 {
        return s;
    }
    while i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
        let space_start = i;
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        if i > space_start {
            return &s[i..];
        }
    }
    s
}

/// 單一詞彙是否為硬體連線／協定贅詞。
fn is_connection_noise_token(tok: &str) -> bool {
    matches!(
        tok,
        "usb"
            | "usb-c"
            | "usbc"
            | "usb-a"
            | "usba"
            | "type-c"
            | "typec"
            | "cable"
            | "bt"
            | "ble"
            | "le"
            | "2.4g"
            | "2.4ghz"
            | "2.4"
            | "ghz"
            | "wireless"
            | "wired"
            | "corded"
            | "dongle"
            | "receiver"
            | "adapter"
            | "hid"
            | "gatt"
            | "hogp"
            | "rf"
            | "audio"
            | "device"
            | "mode"
            | "藍牙"
            | "無線"
            | "有線"
            | "接收器"
            | "連接線"
            | "傳輸線"
    )
}

/// 合併多餘空白並去除首尾空白。
fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for (idx, part) in input.split_whitespace().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CARD_CORNER_RADIUS_DIP;

    #[test]
    fn concentric_radius_matches_quiet_glass_formula_and_handles_edge_cases() {
        // 確認 const fn 可於編譯期常數中使用
        const INNER_STD: f32 = concentric_radius(CARD_CORNER_RADIUS_DIP, CARD_PADDING_DIP);
        assert_eq!(INNER_STD, 8.0);

        assert_eq!(concentric_radius(CARD_CORNER_RADIUS_DIP, 16.0), 8.0);
        assert_eq!(concentric_radius(24.0, 12.0), 12.0);
        assert_eq!(concentric_radius(24.0, 8.0), 16.0);
        assert_eq!(concentric_radius(24.0, 20.0), CARD_INNER_MIN_RADIUS_DIP);
        assert_eq!(concentric_radius(24.0, 40.0), CARD_INNER_MIN_RADIUS_DIP);
        assert_eq!(concentric_radius(24.0, 0.0), 24.0);
        assert_eq!(concentric_radius(24.0, -6.0), 24.0);

        // 安全邊界：outer <= 0 或 NaN / 非有限值一律回傳 0.0
        assert_eq!(concentric_radius(0.0, 8.0), 0.0);
        assert_eq!(concentric_radius(-12.0, 4.0), 0.0);
        assert_eq!(concentric_radius(f32::NAN, 8.0), 0.0);
        assert_eq!(concentric_radius(f32::INFINITY, 8.0), 0.0);
        assert_eq!(concentric_radius(f32::NEG_INFINITY, 8.0), 0.0);
        assert_eq!(concentric_radius(24.0, f32::NAN), 0.0);
        assert_eq!(concentric_radius(24.0, f32::INFINITY), 8.0);
    }

    #[test]
    fn snap_to_4px_rounds_to_grid_and_guards_non_finite() {
        assert_eq!(snap_to_4px(0.0), 0.0);
        assert_eq!(snap_to_4px(1.9), 0.0);
        assert_eq!(snap_to_4px(2.0), 4.0);
        assert_eq!(snap_to_4px(5.0), 4.0);
        assert_eq!(snap_to_4px(6.0), 8.0);
        assert_eq!(snap_to_4px(14.0), 16.0);
        assert_eq!(snap_to_4px(16.0), 16.0);
        assert_eq!(snap_to_4px(18.5), 20.0);
        assert_eq!(snap_to_4px(-6.0), -8.0);

        // 避免 -0.0
        assert_eq!(snap_to_4px(-1.0).to_bits(), 0.0_f32.to_bits());

        assert_eq!(snap_to_4px(f32::NAN), 0.0);
        assert_eq!(snap_to_4px(f32::INFINITY), 0.0);
        assert_eq!(snap_to_4px(f32::NEG_INFINITY), 0.0);
    }

    #[test]
    fn clean_hardware_name_strips_connection_driver_and_trademark_noise() {
        assert_eq!(
            clean_hardware_name("Rapoo VT9 PRO (USB cable)"),
            "Rapoo VT9 PRO"
        );
        assert_eq!(
            clean_hardware_name("Xbox Wireless Controller (Bluetooth)"),
            "Xbox Wireless Controller"
        );
        assert_eq!(clean_hardware_name("耳機 (Realtek(R) Audio)"), "耳機");
        assert_eq!(
            clean_hardware_name("Speakers (Realtek High Definition Audio)"),
            "Speakers"
        );
        assert_eq!(clean_hardware_name("Keychron Q1 (2.4GHz)"), "Keychron Q1");
        assert_eq!(clean_hardware_name("MX Master 3S (BLE)"), "MX Master 3S");
        assert_eq!(
            clean_hardware_name("Logitech G Pro (USB-C)"),
            "Logitech G Pro"
        );
        assert_eq!(
            clean_hardware_name("Headset (2- USB Audio Device)"),
            "Headset"
        );
        assert_eq!(
            clean_hardware_name("Keychron K2 (2.4G) (Receiver)"),
            "Keychron K2"
        );
        assert_eq!(clean_hardware_name("Mouse (Wired) (HID)"), "Mouse");
        assert_eq!(clean_hardware_name("Mouse (Dongle)"), "Mouse");
        assert_eq!(
            clean_hardware_name("Intel(R) Core(TM) i7-14700K"),
            "Intel Core i7-14700K"
        );
        assert_eq!(
            clean_hardware_name("NVIDIA® GeForce™ RTX 4070©"),
            "NVIDIA GeForce RTX 4070"
        );
        assert_eq!(
            clean_hardware_name("Rapoo VT9 PRO - USB cable"),
            "Rapoo VT9 PRO"
        );
        assert_eq!(
            clean_hardware_name("MX Master 3S - Bluetooth"),
            "MX Master 3S"
        );
    }

    #[test]
    fn clean_hardware_name_handles_chinese_boundaries_and_preserves_meaningful_parens() {
        // 中文裝置名稱與全形括號
        assert_eq!(clean_hardware_name("藍牙耳機 (Bluetooth)"), "藍牙耳機");
        assert_eq!(clean_hardware_name("羅技滑鼠（藍牙）"), "羅技滑鼠");
        assert_eq!(clean_hardware_name("無線鍵盤"), "無線鍵盤");

        // 保留有意義的世代／型號括號
        assert_eq!(
            clean_hardware_name("AirPods Pro (2nd generation)"),
            "AirPods Pro (2nd generation)"
        );
        assert_eq!(clean_hardware_name("Keychron K2 (V2)"), "Keychron K2 (V2)");

        // 空字串與空白
        assert_eq!(clean_hardware_name(""), "");
        assert_eq!(clean_hardware_name("   \t  "), "");

        // 純括號贅詞：清洗後為空時安全退回原始 trim 字串
        assert_eq!(clean_hardware_name("(Bluetooth)"), "(Bluetooth)");
        assert_eq!(clean_hardware_name("  (USB cable)  "), "(USB cable)");
        assert_eq!(
            clean_hardware_name("(Realtek(R) Audio)"),
            "(Realtek(R) Audio)"
        );

        // 不成對括號不崩潰
        assert_eq!(clean_hardware_name("Mouse (USB"), "Mouse (USB");
    }
}
