//! 兩種模式共用的識別碼、模式判斷、輸出裝置清單與音量拖曳載荷解析。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, FONT_BODY_MIN_DIP, FlatNodeKind, FlatUiNode,
    SemanticColor, UiNode, host_open_uri,
};

/// 套件識別碼。
pub const PACKAGE_ID: &str = "com.deskkit.media";

/// 目前顯示的模式（`mode` 設定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaMode {
    /// 媒體正在播放（預設）
    #[default]
    NowPlaying,
    /// 音量與混音器
    VolumeMixer,
}

impl MediaMode {
    /// 從設定字串取出模式：沒有 `mode` 行時回傳 `None`（宿主只推送部分設定時維持原模式），
    /// 無法辨識的值一律視為第一個模式。
    #[must_use]
    pub fn from_config(config: &str) -> Option<Self> {
        config
            .lines()
            .filter_map(|line| line.split_once('='))
            .find(|(key, _)| key.trim() == "mode")
            .map(|(_, value)| match value.trim() {
                "volume-mixer" => Self::VolumeMixer,
                _ => Self::NowPlaying,
            })
    }
}

/// 輸出裝置的種類（決定圖示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeviceKind {
    /// 喇叭或其他
    #[default]
    Speaker,
    /// 耳機類：Windows 回報，或名稱看得出來
    Headset,
    /// 螢幕或電視：只依 Windows 回報，不從名稱猜測
    Display,
}

/// 音訊輸出裝置（宿主經 `audio_devices_state` 注入）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixerDevice {
    /// 宿主的裝置代碼
    pub id: String,
    /// 卡面顯示的名稱（見 [`short_device_name`]）
    pub name: String,
    /// 裝置種類
    pub kind: DeviceKind,
    /// 音量（0–100）
    pub volume_pct: u8,
    /// 是否靜音
    pub muted: bool,
    /// 是否為 Windows 預設輸出
    pub is_default: bool,
}

impl MixerDevice {
    /// 裝置種類的圖示：耳機、螢幕或喇叭。
    #[must_use]
    pub const fn kind_icon(&self) -> &'static str {
        match self.kind {
            DeviceKind::Speaker => "speaker",
            DeviceKind::Headset => "headset",
            DeviceKind::Display => "monitor",
        }
    }

    /// 裝置列的圖示：靜音時為劃線喇叭，否則為裝置種類。
    #[must_use]
    pub const fn icon(&self) -> &'static str {
        if self.muted {
            return "speaker_mute";
        }
        self.kind_icon()
    }

    /// 音量文字；靜音時仍是原本的音量，看得出解除之後會多大聲。
    #[must_use]
    pub fn value_text(&self) -> String {
        format!("{}%", self.volume_pct)
    }

    /// 音量條比例；靜音時同樣留在原位，只換顏色。
    #[must_use]
    pub fn ratio(&self) -> f32 {
        f32::from(self.volume_pct) / 100.0
    }
}

/// 音量數字的顏色：靜音時淡一階。
#[must_use]
pub const fn volume_color(muted: bool) -> SemanticColor {
    if muted {
        SemanticColor::Secondary
    } else {
        SemanticColor::Primary
    }
}

/// 解析 `{id}|{名稱}|{音量}|{靜音}|{預設}`（後面可以再有 `|{種類}`）以分號分隔的裝置清單，並決定要換成哪份清單。
///
/// 空字串是宿主明確的「目前沒有輸出裝置」，回傳空清單；有內容但沒有任何有效條目時回傳 `None`，
/// 由呼叫端保留舊清單，避免畫面閃爍。
#[must_use]
pub fn parse_devices(raw: &str) -> Option<Vec<MixerDevice>> {
    if raw.trim().is_empty() {
        return Some(Vec::new());
    }
    let mut parsed: Vec<MixerDevice> = raw.split(';').filter_map(parse_device).collect();
    // 縮短後同名的裝置（例如同一張音效卡的喇叭與耳機孔）保留完整名稱，才分得出來
    let short: Vec<String> = parsed.iter().map(|d| short_device_name(&d.name)).collect();
    for (device, name) in parsed.iter_mut().zip(&short) {
        if short.iter().filter(|other| *other == name).count() == 1 {
            device.name.clone_from(name);
        }
    }
    (!parsed.is_empty()).then_some(parsed)
}

/// 以宿主推送的清單更新 `devices`，並讓主音量 `live`（音量、靜音）與預設裝置一致。
///
/// 清單中的音量是上次掃描的值：預設裝置沒有換過時沿用較新的即時主音量；換了或全部拔除時，
/// 舊的主音量已不適用，改以清單為準。
pub fn apply_device_push(devices: &mut Vec<MixerDevice>, raw: &str, live: &mut Option<(u8, bool)>) {
    let Some(parsed) = parse_devices(raw) else {
        return;
    };
    let previous = devices.iter().find(|d| d.is_default).map(|d| d.id.clone());
    *devices = parsed;
    let current = devices.iter().find(|d| d.is_default);
    if previous.is_some() && previous.as_deref() != current.map(|d| d.id.as_str()) {
        *live = None;
    }
    if let Some((volume_pct, muted)) = *live {
        sync_default_device(devices, volume_pct, muted);
    } else {
        *live = current.map(|d| (d.volume_pct, d.muted));
    }
}

/// 主音量就是 Windows 預設裝置的音量：讓裝置列與主音量一致。
pub fn sync_default_device(devices: &mut [MixerDevice], volume_pct: u8, muted: bool) {
    if let Some(device) = devices.iter_mut().find(|d| d.is_default) {
        device.volume_pct = volume_pct;
        device.muted = muted;
    }
}

/// 處理清單上單一裝置的 `vol_up:<序>`、`vol_down:<序>` 與 `toggle_mute:<序>`；
/// 回傳是否需要重繪。不認得的動作或已經不在的裝置不處理。
pub fn adjust_listed_device(devices: &mut [MixerDevice], action_id: &str, step: u8) -> bool {
    let Some((action, idx)) = action_id.split_once(':') else {
        return false;
    };
    let Some(device) = idx.parse().ok().and_then(|i: usize| devices.get_mut(i)) else {
        return false;
    };
    let uri = match action {
        "vol_up" => {
            device.volume_pct = device.volume_pct.saturating_add(step).min(100);
            device.muted = false;
            format!("device-adjust?{step}|{}", device.id)
        }
        "vol_down" => {
            device.volume_pct = device.volume_pct.saturating_sub(step);
            format!("device-adjust?-{step}|{}", device.id)
        }
        "toggle_mute" => {
            device.muted = !device.muted;
            format!("device-mute?{}", device.id)
        }
        _ => return false,
    };
    let _ = host_open_uri(&format!("deskkit-action://audio/{uri}"));
    true
}

fn parse_device(entry: &str) -> Option<MixerDevice> {
    let mut parts = entry.split('|');
    let id = parts.next()?.trim().to_string();
    let name = clean_device_name(parts.next()?);
    let volume_pct = parts.next()?.trim().parse::<u8>().ok()?.min(100);
    let muted = parts.next()?.trim() == "1";
    let is_default = parts.next().is_some_and(|s| s.trim() == "1");
    let kind = match parts.next().map(str::trim) {
        Some("display") => DeviceKind::Display,
        Some("headphones") => DeviceKind::Headset,
        _ if is_headset(&name) => DeviceKind::Headset,
        _ => DeviceKind::Speaker,
    };
    (!id.is_empty() && !name.is_empty()).then_some(MixerDevice {
        id,
        name,
        kind,
        volume_pct,
        muted,
        is_default,
    })
}

/// 名稱是否像耳機。
fn is_headset(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "headphone",
        "headset",
        "airpods",
        "earphone",
        "earbud",
        "buds",
        "耳機",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

/// Windows 的裝置名稱為「類型 (型號)」；類型是通稱時只留型號，否則只留類型，
/// 並去掉藍牙設定檔字樣。例：「耳機 (WH-1000XM5 Stereo)」→「WH-1000XM5」、
/// 「LG OLED55C3 (NVIDIA High Definition Audio)」→「LG OLED55C3」。
#[must_use]
pub fn short_device_name(name: &str) -> String {
    let Some((kind, model)) = name
        .strip_suffix(')')
        .and_then(|rest| rest.split_once(" ("))
        .map(|(kind, model)| (kind.trim(), model.trim()))
        .filter(|(kind, model)| !kind.is_empty() && !model.is_empty())
    else {
        return name.to_string();
    };
    let generic = [
        "喇叭",
        "揚聲器",
        "耳機",
        "頭戴式耳機",
        "耳機式麥克風",
        "speakers",
        "speaker",
        "headphones",
        "headphone",
        "headset",
        "headset earphone",
    ];
    if !generic.contains(&kind.to_lowercase().as_str()) {
        return kind.to_string();
    }
    let model = [" Hands-Free AG Audio", " Hands-Free", " Stereo"]
        .iter()
        .find_map(|suffix| model.strip_suffix(suffix))
        .unwrap_or(model);
    // 同型號的第二個 USB 裝置會帶「2- 」編號
    let unnumbered = model
        .split_once("- ")
        .filter(|(number, _)| !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()))
        .map_or(model, |(_, rest)| rest);
    unnumbered.to_string()
}

/// 去掉裝置名稱中的「(R)」「(TM)」「®」等商標字樣，並收合多餘空白。
#[must_use]
pub fn clean_device_name(raw: &str) -> String {
    let mut name = raw.to_string();
    for mark in [
        "(R)", "(r)", "(TM)", "(tm)", "(Tm)", "(C)", "(c)", "®", "™", "©",
    ] {
        name = name.replace(mark, "");
    }
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 解析拖曳載荷 `pos:<rx>:<ry>`（游標在控制項矩形內的相對位置），水平軸即音量（0–100）。
#[must_use]
pub fn volume_from_payload(payload: Option<&str>) -> Option<u8> {
    let (rx, _ry) = payload?.strip_prefix("pos:")?.split_once(':')?;
    let rx = rx.parse::<f32>().ok().filter(|rx| rx.is_finite())?;
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    let pct = (rx.clamp(0.0, 1.0) * 100.0).round() as u8;
    Some(pct)
}

/// 展開成扁平節點，並讓所有橫列與直欄只佔內容大小。
///
/// 引擎預設讓每個巢狀容器平分剩餘空間；這裡改為只有 `Spacer` 與明確以 `with_flex_share`
/// 指定份數的容器才伸展，列距因此固定。
#[must_use]
pub fn flatten(root: &UiNode) -> Vec<FlatUiNode> {
    let mut flat = root.to_flat_nodes();
    for node in &mut flat {
        let container = matches!(node.kind, FlatNodeKind::VStack | FlatNodeKind::HStack);
        if container && !node.style.flex_basis_zero {
            node.style.flex_grow = 0.0;
        }
    }
    flat
}

/// 直欄。
#[must_use]
pub fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 橫列。
#[must_use]
pub fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 卡片根直欄（標準內距）。
#[must_use]
pub fn card(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: CARD_PADDING_DIP,
        children,
    }
}

/// 1×2 與 2×1 的卡片根直欄（較窄的內距）。
#[must_use]
pub fn slim_card(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: CARD_PADDING_SLIM_DIP,
        children,
    }
}

/// 水平置中的單一節點。
#[must_use]
pub fn centered(node: UiNode) -> UiNode {
    row(0.0, vec![UiNode::Spacer, node, UiNode::Spacer])
}

/// 名稱類文字：過長時由排版引擎依實際寬度省略。
#[must_use]
pub fn label(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 即時數值：等寬數字、不省略。
#[must_use]
pub fn value(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: false,
    }
}

/// 純圖示鍵。
#[must_use]
pub fn icon_button(action_id: impl Into<String>, icon: &str) -> UiNode {
    UiNode::Button {
        action_id: action_id.into(),
        label: String::new(),
        icon: Some(icon.to_string()),
    }
}

/// 主音量滑桿（`volume_set`）：在整條滑桿上拖曳或點擊即設定音量；靜音時停在原位並變灰。
#[must_use]
pub fn volume_slider(volume_pct: Option<u8>, muted: bool) -> UiNode {
    // 沒有音量可調：只有空的軌道，不把滑桿停在 0
    let Some(volume_pct) = volume_pct else {
        return column(
            0.0,
            vec![UiNode::ProgressBar {
                label: String::new(),
                ratio: 0.0,
                value_text: String::new(),
                color: SemanticColor::Tertiary,
            }],
        );
    };
    UiNode::Slider {
        action_id: "volume_set".to_string(),
        label: "音量".to_string(),
        ratio: f32::from(volume_pct) / 100.0,
        color: if muted {
            SemanticColor::Tertiary
        } else {
            SemanticColor::Accent
        },
    }
}

/// 靠右對齊、欄寬固定的數值：數字變動時旁邊的滑桿或進度條長度不變。
#[must_use]
pub fn trailing_value(node: UiNode, width_dip: f32) -> UiNode {
    row(0.0, vec![UiNode::Spacer, node]).with_width(width_dip)
}

/// 估算 `text` 以 `size` 字級能否放進 `width_dip`：全形以 1.02 em、半形以 0.6 em 計，略寬於實際。
#[must_use]
pub fn text_fits(text: &str, width_dip: f32, size: f32) -> bool {
    let ems: f32 = text
        .chars()
        .map(|ch| if ch.is_ascii() { 0.6 } else { 1.02 })
        .sum();
    ems * size <= width_dip
}

/// 估計單行文字的寬度 (DIP)：小工具量不到實際字寬，依字元種類以略寬的比例計算。
fn text_width(text: &str, size: f32) -> f32 {
    let ems: f32 = text
        .chars()
        .map(|ch| match ch {
            _ if u32::from(ch) >= 0x2E80 => 1.0,
            'M' | 'W' | 'm' | 'w' => 0.92,
            'A'..='Z' => 0.7,
            ' ' | '-' | '.' | '\'' => 0.35,
            'a'..='z' => 0.53,
            _ => 0.56,
        })
        .sum();
    ems * size
}

/// 較接近實際的單行寬度 (DIP)，用來決定換行：估錯時排版引擎仍會省略，不影響內容。
fn title_width(text: &str, size: f32) -> f32 {
    let ems: f32 = text
        .chars()
        .map(|ch| match ch {
            _ if u32::from(ch) >= 0x2E80 => 1.0,
            'M' | 'W' | 'm' | 'w' => 0.9,
            'A'..='Z' => 0.68,
            'i' | 'j' | 'l' | ' ' | '-' | '.' | ',' | '\'' => 0.3,
            'f' | 'r' | 't' => 0.4,
            _ => 0.59,
        })
        .sum();
    ems * size
}

/// 把 `name` 縮短到與 `suffix` 合起來放得進 `width_dip`，讓接在名稱後面的 `suffix` 一定看得見。
/// 用在名稱與數值共用一個文字欄位的按鈕：排版引擎只會省略整串文字的尾端，也就是數值。
#[must_use]
pub fn name_with_suffix(name: &str, suffix: &str, width_dip: f32, size: f32) -> String {
    // 只有名稱：交給宿主依實際字寬省略
    if suffix.is_empty() {
        return name.to_string();
    }
    let full = format!("{name} {suffix}");
    if text_width(&full, size) <= width_dip {
        return full;
    }
    let room = width_dip - text_width(&format!("… {suffix}"), size);
    let mut kept = String::new();
    for ch in name.chars() {
        kept.push(ch);
        if text_width(&kept, size) > room {
            kept.pop();
            break;
        }
    }
    format!("{}… {suffix}", kept.trim_end())
}

/// 把 `text` 分成最多 `max_lines` 行：英文在空白處、中文在任何字之間換行，標點不放在行首，
/// 開括號不留在行尾。最後一行放剩下的全部文字，過長時由排版引擎省略。
#[must_use]
pub fn wrap_lines(text: &str, width_dip: f32, size: f32, max_lines: usize) -> Vec<String> {
    // 字寬是估計值，自訂字型又可能略寬：留一點餘裕，前幾行才不會多出省略號
    let room = width_dip * 0.96;
    let mut rest = text.trim();
    let mut lines = Vec::new();
    while lines.len() + 1 < max_lines && title_width(rest, size) > room {
        let chars: Vec<(usize, char)> = rest.char_indices().collect();
        let mut width = 0.0;
        let mut at = None;
        for pair in chars.windows(2) {
            let [(_, ch), (next_at, next)] = pair else {
                continue;
            };
            width += title_width(ch.encode_utf8(&mut [0; 4]), size);
            if width > room {
                break;
            }
            let wide = |c: char| u32::from(c) >= 0x2E80;
            let splits = next.is_whitespace() || wide(*ch) || wide(*next);
            if splits && !"，。、：；！？）」』》】…".contains(*next) && !"（「『《【".contains(*ch)
            {
                at = Some(*next_at);
            }
        }
        // 第一個英文字就比一行長：自己一行，由排版引擎省略
        let Some(at) = at.or_else(|| rest.find(char::is_whitespace)) else {
            break;
        };
        let (line, after) = rest.split_at(at);
        lines.push(line.trim_end().to_string());
        rest = after.trim_start();
    }
    lines.push(rest.to_string());
    lines
}

/// 用最少的行數放下整個 `text`，再取其中最大的字級（`sizes` 由大到小）；
/// 到 `max_lines` 行仍放不下時用最小的字級，最後一行由排版引擎省略。
#[must_use]
pub fn wrap_title(
    text: &str,
    width_dip: f32,
    sizes: &[f32],
    max_lines: usize,
) -> (f32, Vec<String>) {
    let fits = |lines: &[String], size: f32| {
        let room = width_dip * 0.96;
        lines.iter().all(|line| title_width(line, size) <= room)
    };
    let found = (1..=max_lines)
        .flat_map(|count| sizes.iter().map(move |&size| (count, size)))
        .map(|(count, size)| (size, wrap_lines(text, width_dip, size, count)))
        .find(|(size, lines)| fits(lines, *size));
    if let Some((size, lines)) = found {
        return (size, even_lines(text, width_dip, size, lines));
    }
    let size = sizes.last().copied().unwrap_or(FONT_BODY_MIN_DIP);
    (size, wrap_lines(text, width_dip, size, max_lines))
}

/// 最後一行太短（例如只剩一個字）時收窄前幾行，讓各行長度接近；行數不變。
fn even_lines(text: &str, width_dip: f32, size: f32, lines: Vec<String>) -> Vec<String> {
    let short = |lines: &[String]| match lines {
        [first, .., last] => title_width(last, size) < title_width(first, size) * 0.5,
        _ => false,
    };
    let (mut best, mut room) = (lines, width_dip);
    while short(&best) {
        room -= size * 0.5;
        let next = wrap_lines(text, room, size, best.len());
        let whole = next
            .iter()
            .all(|line| title_width(line, size) <= width_dip * 0.96);
        if room <= size || next.len() != best.len() || !whole {
            break;
        }
        best = next;
    }
    best
}

/// 從 `sizes`（由大到小）挑出能讓 `text` 放進 `width_dip` 的最大字級；都放不下時用最小的，
/// 剩下的交給排版引擎省略。
#[must_use]
pub fn fit_font_size(text: &str, width_dip: f32, sizes: &[f32]) -> f32 {
    sizes
        .iter()
        .copied()
        .find(|size| text_fits(text, width_dip, *size))
        .or_else(|| sizes.last().copied())
        .unwrap_or(FONT_BODY_MIN_DIP)
}

#[cfg(test)]
mod tests;
