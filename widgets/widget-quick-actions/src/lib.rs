//! 官方內建小工具：音量控制與多輸出裝置混音器（Apple 控制中心風格）。
//!
//! 嚴格受 `manifest.toml` 權限控管：讀取 `audio.volume` + `system.uptime`，
//! 並透過授權 `open_uri` 派發白名單內部音訊控制動作（調整主音量、調整特定輸出裝置音量、
//! 切換系統預設音訊輸出裝置、靜音切換、鎖定螢幕、工作管理員）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget, WidgetSize, host_open_uri,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct MixerDevice {
    id: String,
    name: String,
    volume_pct: u8,
    muted: bool,
    is_default: bool,
}

impl MixerDevice {
    fn icon(&self) -> &'static str {
        if self.muted {
            return "speaker_mute";
        }
        let lower = self.name.to_ascii_lowercase();
        if lower.contains("head")
            || lower.contains("airpods")
            || lower.contains("ear")
            || lower.contains("buds")
            || lower.contains("耳機")
        {
            "headset"
        } else {
            "speaker"
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuickStyle {
    ControlCenter,
    MixerFocus,
    PowerDeck,
}

/// 音量與多輸出裝置混音器小工具。
#[derive(Debug)]
pub struct QuickActionsWidget {
    volume_pct: Option<u8>,
    muted: bool,
    uptime_secs: u64,
    devices: Vec<MixerDevice>,
    selected_idx: usize,
    volume_step: u8,
    switch_windows_default: bool,
    style: QuickStyle,
}

impl Default for QuickActionsWidget {
    fn default() -> Self {
        Self {
            volume_pct: None,
            muted: false,
            uptime_secs: 0,
            devices: Vec::new(),
            selected_idx: 0,
            volume_step: 5,
            switch_windows_default: true,
            style: QuickStyle::ControlCenter,
        }
    }
}

impl QuickActionsWidget {
    /// 格式化系統開機運行時間（例如 `已開機 2 天 4 小時` 或 `已開機 3 小時 20 分`）。
    #[must_use]
    pub fn format_uptime(secs: u64) -> String {
        let days = secs / 86_400;
        let hours = (secs % 86_400) / 3_600;
        let mins = (secs % 3_600) / 60;
        if days > 0 {
            format!("已開機 {days} 天 {hours} 小時")
        } else {
            format!("已開機 {hours} 小時 {mins} 分")
        }
    }

    /// 格式化極簡開機時間徽章（例如 `2d 04:15` 或 `6h 00m`）。
    #[must_use]
    pub fn format_uptime_compact(secs: u64) -> String {
        let days = secs / 86_400;
        let hours = (secs % 86_400) / 3_600;
        let mins = (secs % 3_600) / 60;
        if days > 0 {
            format!("{days}d {hours:02}:{mins:02}")
        } else {
            format!("{hours}h {mins:02}m")
        }
    }

    fn apply_config(&mut self, config: &str) {
        let prev_selected_id = self.selected_device().map(|d| d.id.clone());
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "volume_step" => {
                        if let Ok(n) = val.parse::<u8>() {
                            self.volume_step = n.clamp(2, 20);
                        }
                    }
                    "switch_windows_default" => {
                        self.switch_windows_default = val == "true" || val == "1";
                    }
                    "audio_devices_state" => {
                        self.parse_devices_state(val, prev_selected_id.as_deref());
                    }
                    "display_style" => {
                        self.style = match val {
                            "mixer_focus" => QuickStyle::MixerFocus,
                            "power_deck" => QuickStyle::PowerDeck,
                            _ => QuickStyle::ControlCenter,
                        };
                    }
                    _ => {}
                }
            }
        }
    }

    fn parse_devices_state(&mut self, raw: &str, preserve_id: Option<&str>) {
        let parsed: Vec<MixerDevice> = raw
            .split(';')
            .filter_map(|entry| {
                let mut parts = entry.split('|');
                let id = parts.next()?.trim().to_string();
                let name = clean_device_name(parts.next()?);
                let vol = parts.next()?.trim().parse::<u8>().ok()?.min(100);
                let muted = parts.next()?.trim() == "1";
                let is_default = parts.next().is_some_and(|s| s.trim() == "1");
                if id.is_empty() || name.is_empty() {
                    return None;
                }
                Some(MixerDevice {
                    id,
                    name,
                    volume_pct: vol,
                    muted,
                    is_default,
                })
            })
            .collect();

        if !parsed.is_empty() {
            self.devices = parsed;
            if let Some(pid) = preserve_id {
                if let Some(pos) = self.devices.iter().position(|d| d.id == pid) {
                    self.selected_idx = pos;
                    return;
                }
            }
            self.selected_idx = self.devices.iter().position(|d| d.is_default).unwrap_or(0);
        }
    }

    fn selected_device(&self) -> Option<&MixerDevice> {
        self.devices
            .get(self.selected_idx)
            .or_else(|| self.devices.first())
    }

    fn adjust_device(&mut self, idx: Option<usize>, delta: i8) -> bool {
        if let Some(i) = idx.or((!self.devices.is_empty()).then_some(self.selected_idx)) {
            if let Some(dev) = self.devices.get_mut(i) {
                let next = i16::from(dev.volume_pct)
                    .saturating_add(i16::from(delta))
                    .clamp(0, 100);
                dev.volume_pct = u8::try_from(next).unwrap_or(0);
                if delta > 0 {
                    dev.muted = false;
                }
                let id = dev.id.clone();
                let uri = format!("deskkit-action://audio/device-adjust?{delta}|{id}");
                let _ = host_open_uri(&uri);
                return true;
            }
        }
        if let Some(v) = self.volume_pct {
            let next = i16::from(v).saturating_add(i16::from(delta)).clamp(0, 100);
            self.volume_pct = Some(u8::try_from(next).unwrap_or(0));
            if delta > 0 {
                self.muted = false;
            }
        }
        let uri = format!("deskkit-action://audio/device-adjust?{delta}|");
        let _ = host_open_uri(&uri);
        true
    }

    fn toggle_device_mute(&mut self, idx: Option<usize>) -> bool {
        if let Some(i) = idx.or((!self.devices.is_empty()).then_some(self.selected_idx)) {
            if let Some(dev) = self.devices.get_mut(i) {
                dev.muted = !dev.muted;
                let id = dev.id.clone();
                let _ = host_open_uri(&format!("deskkit-action://audio/device-mute?{id}"));
                return true;
            }
        }
        self.muted = !self.muted;
        let _ = host_open_uri("deskkit-action://audio/toggle-mute");
        true
    }
}

impl Widget for QuickActionsWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.quick-actions"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let mut changed = false;
        if let Some(ref audio) = batch.audio {
            if self.volume_pct != Some(audio.volume_pct) || self.muted != audio.muted {
                self.volume_pct = Some(audio.volume_pct);
                self.muted = audio.muted;
                // 若目前清單中有預設裝置，同步更新其即時音量顯示
                if let Some(def) = self.devices.iter_mut().find(|d| d.is_default) {
                    def.volume_pct = audio.volume_pct;
                    def.muted = audio.muted;
                }
                changed = true;
            }
        }
        if let Some(ref sys) = batch.system {
            if self.uptime_secs / 60 != sys.uptime_secs / 60 || self.uptime_secs == 0 {
                self.uptime_secs = sys.uptime_secs;
                changed = true;
            }
        }
        changed
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        let step = i8::try_from(self.volume_step.clamp(2, 20)).unwrap_or(5);
        if let Some(idx_str) = action_id.strip_prefix("vol_down:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                return self.adjust_device(Some(idx), -step);
            }
        }
        if let Some(idx_str) = action_id.strip_prefix("vol_up:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                return self.adjust_device(Some(idx), step);
            }
        }
        if let Some(idx_str) = action_id.strip_prefix("toggle_mute:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                return self.toggle_device_mute(Some(idx));
            }
        }
        if let Some(idx_str) = action_id.strip_prefix("select_device:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                if let Some(dev) = self.devices.get(idx) {
                    self.selected_idx = idx;
                    if self.switch_windows_default {
                        let _ = host_open_uri(&format!(
                            "deskkit-action://audio/set-default?{}",
                            dev.id
                        ));
                    }
                    return true;
                }
            }
        }

        match action_id {
            "toggle_mute" => self.toggle_device_mute(None),
            "vol_down" => self.adjust_device(None, -step),
            "vol_up" => self.adjust_device(None, step),
            "next_device" => {
                if self.devices.len() > 1 {
                    self.selected_idx = (self.selected_idx + 1) % self.devices.len();
                    if self.switch_windows_default {
                        if let Some(dev) = self.devices.get(self.selected_idx) {
                            let _ = host_open_uri(&format!(
                                "deskkit-action://audio/set-default?{}",
                                dev.id
                            ));
                        }
                    }
                    true
                } else {
                    let _ = host_open_uri("deskkit-action://audio/refresh-devices");
                    false
                }
            }
            "refresh_devices" => {
                let _ = host_open_uri("deskkit-action://audio/refresh-devices");
                false
            }
            "lock_pc" => {
                let _ = host_open_uri("deskkit-action://power/lock");
                false
            }
            "open_taskmgr" => {
                let _ = host_open_uri("deskkit-action://system/taskmgr");
                false
            }
            _ => false,
        }
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(),
            WidgetSize::Large4x4 => self.render_large(),
            WidgetSize::XLarge6x4 => self.render_xlarge(),
        }
    }
}

/// 建立純圖示膠囊按鈕。
fn icon_button(action_id: impl Into<String>, icon: &str) -> UiNode {
    UiNode::Button {
        action_id: action_id.into(),
        label: String::new(),
        icon: Some(icon.to_string()),
    }
}

/// 將過長名稱截短為至多 `max_chars` 個字元（含結尾刪節號）。
fn shorten(name: &str, max_chars: usize) -> String {
    if name.chars().count() > max_chars {
        name.chars()
            .take(max_chars.saturating_sub(1))
            .chain(std::iter::once('…'))
            .collect()
    } else {
        name.to_string()
    }
}

/// 去掉裝置名稱中的「(R)」「(TM)」「®」「™」等商標字樣，並收斂多餘空白。
fn clean_device_name(raw: &str) -> String {
    let mut name = raw.to_string();
    for mark in [
        "(R)", "(r)", "(TM)", "(tm)", "(Tm)", "(C)", "(c)", "®", "™", "©",
    ] {
        name = name.replace(mark, "");
    }
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 卡片標題（13 / 600 主文字色）。
fn title_text(content: String) -> UiNode {
    UiNode::Text {
        content,
        size: 13.0,
        weight: 600,
        color: SemanticColor::Primary,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 卡片副標（12 / 次要色）：目前輸出裝置名稱。
fn subtitle_text(content: String) -> UiNode {
    UiNode::caption(content, 12.0, false)
}

/// 「音量」標題 + 目前輸出裝置名稱副標（兩行緊貼為一組）。
///
/// 外層包一層橫列：直欄會參與剩餘高度分配，包起來後標題組只佔內容高度。
fn volume_header(device_name: String) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![title_text("音量".to_string()), subtitle_text(device_name)],
            },
            UiNode::Spacer,
        ],
    }
}

/// 靜音鍵圖示反映目前狀態：未靜音為喇叭、已靜音為喇叭加斜線。
const fn mute_state_icon(muted: bool) -> &'static str {
    if muted { "speaker_mute" } else { "speaker" }
}

/// 目前作用中輸出的顯示狀態（選取的裝置，或無裝置清單時的系統主輸出）。
struct ActiveOutput {
    name: String,
    ratio: f32,
    color: SemanticColor,
    value_text: String,
    mute_icon: &'static str,
}

impl QuickActionsWidget {
    fn active_output(&self) -> ActiveOutput {
        let (vol_pct, muted, name) = if let Some(dev) = self.selected_device() {
            (Some(dev.volume_pct), dev.muted, dev.name.clone())
        } else {
            (self.volume_pct, self.muted, "主輸出".to_string())
        };
        ActiveOutput {
            name,
            ratio: if muted {
                0.0
            } else {
                f32::from(vol_pct.unwrap_or(0)) / 100.0
            },
            color: if muted {
                SemanticColor::Warning
            } else {
                SemanticColor::Accent
            },
            value_text: match vol_pct {
                Some(_) if muted => "靜音".to_string(),
                Some(v) => format!("{v}%"),
                None => "--".to_string(),
            },
            mute_icon: mute_state_icon(muted),
        }
    }

    /// 音量大數字（卡片焦點）：「%」與數字同字級、同色，為同一段文字。
    fn hero_text(out: &ActiveOutput, size: f32) -> UiNode {
        UiNode::Text {
            content: out.value_text.clone(),
            size,
            weight: 500,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 輸出裝置清單：小標「輸出裝置」+ 固定列距由上往下排的裝置列（不拉滿高度，空白留在底部）。
    ///
    /// 列高 30 DIP；不超過 `roomy_rows` 台時列距 56 DIP，更多台時收緊為 40 DIP 以免溢出。
    fn device_list(&self, max_rows: usize, roomy_rows: usize) -> UiNode {
        let shown = self.devices.len().min(max_rows);
        let rows = self
            .devices
            .iter()
            .take(max_rows)
            .enumerate()
            .map(|(idx, dev)| Self::device_row(idx, dev))
            .collect();
        UiNode::VStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::Text {
                    content: "輸出裝置".to_string(),
                    size: 12.0,
                    weight: 500,
                    color: SemanticColor::Secondary,
                    tabular_nums: false,
                    ellipsis: true,
                },
                UiNode::VStack {
                    gap: if shown <= roomy_rows { 26.0 } else { 10.0 },
                    padding: 0.0,
                    children: rows,
                },
            ],
        }
    }

    fn volume_bar(out: &ActiveOutput) -> UiNode {
        UiNode::ProgressBar {
            label: String::new(),
            ratio: out.ratio,
            value_text: String::new(),
            color: out.color,
        }
    }

    /// 作用中輸出的「− / 靜音 / +」純圖示鈕。
    fn volume_buttons(out: &ActiveOutput) -> Vec<UiNode> {
        vec![
            icon_button("vol_down", "vol_down"),
            icon_button("toggle_mute", out.mute_icon),
            icon_button("vol_up", "vol_up"),
        ]
    }

    /// 作用中輸出的「− / +」純圖示鈕（靜音鍵已在該裝置自己的列上）。
    fn step_buttons() -> Vec<UiNode> {
        vec![
            icon_button("vol_down", "vol_down"),
            icon_button("vol_up", "vol_up"),
        ]
    }

    /// 帶圖示與標籤的開機時間小字；尚無資料時回傳 `None`。
    fn uptime_caption(&self) -> Option<UiNode> {
        (self.uptime_secs > 0).then(|| {
            UiNode::caption(
                format!("[uptime] {}", Self::format_uptime(self.uptime_secs)),
                11.0,
                true,
            )
        })
    }

    /// 底部系統列：左側開機時間、右側僅一顆帶文字說明的「鎖定電腦」鈕
    /// （重新整理與工作管理員不上卡面，動作仍由 `on_action` 提供）。
    fn system_row(&self) -> UiNode {
        let mut children = Vec::with_capacity(3);
        children.extend(self.uptime_caption());
        children.push(UiNode::Spacer);
        children.push(UiNode::Button {
            action_id: "lock_pc".to_string(),
            label: "鎖定電腦".to_string(),
            icon: Some("lock".to_string()),
        });
        UiNode::HStack {
            gap: 6.0,
            padding: 0.0,
            children,
        }
    }

    /// 單一輸出裝置列：名稱 + 百分比、音量條，列尾只有一顆靜音鈕（音量以進度條呈現）。
    fn device_row(idx: usize, dev: &MixerDevice) -> UiNode {
        let color = if dev.muted {
            SemanticColor::Warning
        } else if dev.is_default {
            SemanticColor::Accent
        } else {
            SemanticColor::Success
        };
        UiNode::HStack {
            gap: 10.0,
            padding: 0.0,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![UiNode::ProgressBar {
                        label: format!("[{}] {}", dev.icon(), dev.name),
                        ratio: if dev.muted {
                            0.0
                        } else {
                            f32::from(dev.volume_pct) / 100.0
                        },
                        value_text: if dev.muted {
                            "靜音".to_string()
                        } else {
                            format!("{}%", dev.volume_pct)
                        },
                        color,
                    }],
                },
                icon_button(format!("toggle_mute:{idx}"), mute_state_icon(dev.muted)),
            ],
        }
    }

    fn render_small(&self) -> UiNode {
        let out = self.active_output();
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children: vec![
                title_text(out.name.clone()),
                Self::hero_text(&out, 34.0),
                Self::volume_bar(&out),
                UiNode::Spacer,
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: Self::volume_buttons(&out),
                },
            ],
        }
    }

    fn render_medium(&self) -> UiNode {
        let out = self.active_output();
        // 卡面常駐按鈕只留「− / 靜音 / +」三顆；切換輸出裝置不上卡面（動作仍保留）
        let mut hero = vec![Self::hero_text(&out, 34.0), UiNode::Spacer];
        hero.extend(Self::volume_buttons(&out));

        let mut children = vec![
            title_text(shorten(&out.name, 30)),
            UiNode::HStack {
                gap: 6.0,
                padding: 0.0,
                children: hero,
            },
            Self::volume_bar(&out),
        ];
        children.push(UiNode::Spacer);
        children.extend(self.uptime_caption());
        UiNode::VStack {
            gap: 2.0,
            padding: 16.0,
            children,
        }
    }

    fn render_large(&self) -> UiNode {
        let out = self.active_output();
        let mut children = vec![volume_header(out.name.clone())];
        if self.devices.len() <= 1 {
            // 沒有可並列的裝置清單：以弧形儀表撐起卡片，避免單列音量條下方大片留白
            children.push(Self::volume_gauge(&out));
            children.push(Self::centered_volume_buttons(&out));
        } else {
            // 主輸出：大數字 + 「− / +」；各裝置列只留一顆靜音鍵
            let mut hero = vec![Self::hero_text(&out, 34.0), UiNode::Spacer];
            hero.extend(Self::step_buttons());
            children.push(UiNode::HStack {
                gap: 6.0,
                padding: 0.0,
                children: hero,
            });
            // 裝置清單以固定列距由上往下排（清單直欄吸收剩餘高度，空白留在系統列上方）
            children.push(self.device_list(4, 3));
        }
        children.push(self.system_row());
        UiNode::VStack {
            gap: 6.0,
            padding: 16.0,
            children,
        }
    }

    /// 主輸出音量的弧形儀表（中央顯示百分比或「靜音」）。
    fn volume_gauge(out: &ActiveOutput) -> UiNode {
        UiNode::ArcGauge {
            label: String::new(),
            ratio: out.ratio,
            value_text: out.value_text.clone(),
            color: out.color,
        }
    }

    /// 水平置中的「− / 靜音 / +」圖示鈕列。
    fn centered_volume_buttons(out: &ActiveOutput) -> UiNode {
        Self::centered_buttons(Self::volume_buttons(out))
    }

    /// 水平置中的圖示鈕列。
    fn centered_buttons(buttons: Vec<UiNode>) -> UiNode {
        let mut controls = vec![UiNode::Spacer];
        controls.extend(buttons);
        controls.push(UiNode::Spacer);
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: controls,
        }
    }

    fn render_xlarge(&self) -> UiNode {
        let out = self.active_output();
        // 左欄寬度取決於內容：過長的裝置名稱先截短，避免擠壓右欄的裝置清單
        let short_name = shorten(&out.name, 18);
        // 左欄：主輸出的「− / +」置中緊接在儀表正下方（與儀表同一直欄、零間距）；
        // 靜音鍵在右欄各裝置列上（無裝置清單時才放在左欄）。
        // 底部墊一列空白讓儀表區接近正方形：弧形下緣與按鈕之間不留多餘高度，
        // 按鈕也不與右欄底部系統列落在同一基線
        let left = vec![
            volume_header(short_name),
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    Self::volume_gauge(&out),
                    if self.devices.is_empty() {
                        Self::centered_volume_buttons(&out)
                    } else {
                        Self::centered_buttons(Self::step_buttons())
                    },
                ],
            },
            UiNode::caption(" ", 26.0, false),
        ];

        // 右欄：小標「輸出裝置」下方以固定列距排列裝置列（每列只留一顆靜音鍵），
        // 剩餘高度留在清單與底部系統列之間
        let right = vec![
            if self.devices.is_empty() {
                UiNode::Spacer
            } else {
                self.device_list(5, 4)
            },
            self.system_row(),
        ];

        UiNode::HStack {
            gap: 20.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: left,
                },
                UiNode::VStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: right,
                },
            ],
        }
    }
}

deskkit_sdk::export_widget!(QuickActionsWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{AudioSnapshot, SystemSnapshot, ThemeMode};

    use super::*;

    /// 4x4 / 6x4：標題「音量」+ 裝置名稱副標、靜音鍵圖示反映狀態、鎖定鈕帶文字說明。
    fn assert_volume_header_and_mute_icons(w: &mut QuickActionsWidget) {
        // 4x4 / 6x4：標題為「音量」，裝置名稱為 12 DIP 次要色副標；靜音鍵圖示反映狀態
        assert!(w.on_action("toggle_mute:1"));
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let flat = w
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            assert!(matches!(
                flat.iter().find_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Text { content, size, weight, color, .. } =>
                        Some((content.as_str(), *size, *weight, *color)),
                    _ => None,
                }),
                Some(("音量", s, 600, SemanticColor::Primary)) if (s - 13.0).abs() < f32::EPSILON
            ));
            let icon_of = |action: &str| {
                flat.iter().find_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Button {
                        action_id, icon, ..
                    } if action_id == action => icon.clone(),
                    _ => None,
                })
            };
            assert_eq!(icon_of("toggle_mute:0").as_deref(), Some("speaker"));
            assert_eq!(icon_of("toggle_mute:1").as_deref(), Some("speaker_mute"));
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Button { action_id, label, .. }
                    if action_id == "lock_pc" && label == "鎖定電腦"
            )));
        }
    }

    #[test]
    fn updates_volume_mixer_devices_and_handles_quick_actions() {
        let mut w = QuickActionsWidget::default();
        assert!(
            w.on_init(
                "volume_step = 5\naudio_devices_state = d1|Realtek(R) Audio|70|0|1;d2|AirPods Pro|45|0|0"
            )
            .is_ok()
        );

        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            audio: Some(AudioSnapshot {
                volume_pct: 50,
                muted: false,
            }),
            system: Some(SystemSnapshot {
                uptime_secs: 90_060, // 1 day 01:01
            }),
            ..MaskedTelemetryBatch::default()
        };
        assert!(w.on_telemetry(&batch));
        assert!(!w.on_telemetry(&batch));
        assert_eq!(
            QuickActionsWidget::format_uptime(90_060),
            "已開機 1 天 1 小時"
        );

        assert!(w.on_action("next_device"));
        assert!(w.on_action("vol_up"));
        assert!(w.on_action("toggle_mute"));
        assert!(w.on_action("vol_down:0"));
        assert!(!w.on_action("lock_pc"));

        let button_ids = |size: WidgetSize| -> Vec<String> {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            w.on_render(&ctx)
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    deskkit_sdk::FlatNodeKind::Button { action_id, .. } => Some(action_id),
                    _ => None,
                })
                .collect()
        };

        // 小／中尺寸：只有主輸出的 − / 靜音 / + 三顆圖示鈕
        for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
            assert_eq!(button_ids(size), ["vol_down", "toggle_mute", "vol_up"]);
        }

        // 4x4：主輸出 − / +，每個輸出裝置一列只有一顆靜音鍵，底部系統鈕只留鎖定
        assert_eq!(
            button_ids(WidgetSize::Large4x4),
            [
                "vol_down",
                "vol_up",
                "toggle_mute:0",
                "toggle_mute:1",
                "lock_pc"
            ]
        );
        // 6x4：同樣精簡
        assert_eq!(
            button_ids(WidgetSize::XLarge6x4),
            [
                "vol_down",
                "vol_up",
                "toggle_mute:0",
                "toggle_mute:1",
                "lock_pc"
            ]
        );
        // 不在卡面上的動作仍保留行為
        assert!(w.on_action("vol_up:1"));
        assert!(w.on_action("select_device:0"));
        assert!(!w.on_action("refresh_devices"));
        assert!(!w.on_action("open_taskmgr"));

        // 裝置名稱去掉「(R)」「(TM)」等商標字樣
        assert_eq!(clean_device_name(" Realtek(R) Audio "), "Realtek Audio");
        assert_eq!(
            clean_device_name("Intel(R) Display(TM) Audio®"),
            "Intel Display Audio"
        );
        let ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        assert!(
            w.on_render(&ctx)
                .to_flat_nodes()
                .iter()
                .all(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Text { content, .. } => !content.contains("(R)"),
                    deskkit_sdk::FlatNodeKind::ProgressBar { label, .. } => !label.contains("(R)"),
                    _ => true,
                })
        );

        assert_volume_header_and_mute_icons(&mut w);

        // 開機時間必須帶圖示與「已開機」標籤，不使用無說明的縮寫
        let ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        assert!(w.on_render(&ctx).to_flat_nodes().iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, .. }
                if content.starts_with("[uptime] 已開機")
        )));
    }
}
