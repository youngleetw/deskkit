//! 官方內建小工具：音量控制與多輸出裝置混音器（Apple 控制中心風格）。
//!
//! 嚴格受 `manifest.toml` 權限控管：讀取 `audio.volume`（開機時間屬於系統資訊，不在音量卡面上顯示），
//! 並透過授權 `open_uri` 派發白名單內部音訊控制動作（拖曳音量條直接設定主音量、
//! 調整特定輸出裝置音量、靜音切換、鎖定螢幕、工作管理員）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FlatNodeKind, FlatUiNode, FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget,
    WidgetSize, host_open_uri,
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

/// 音量與多輸出裝置混音器小工具。
#[derive(Debug)]
pub struct QuickActionsWidget {
    volume_pct: Option<u8>,
    muted: bool,
    devices: Vec<MixerDevice>,
    selected_idx: usize,
    volume_step: u8,
}

impl Default for QuickActionsWidget {
    fn default() -> Self {
        Self {
            volume_pct: None,
            muted: false,
            devices: Vec::new(),
            selected_idx: 0,
            volume_step: 5,
        }
    }
}

impl QuickActionsWidget {
    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "volume_step" => {
                        if let Ok(n) = val.parse::<u8>() {
                            self.volume_step = n.clamp(2, 20);
                        }
                    }
                    "audio_devices_state" => {
                        self.parse_devices_state(val);
                    }
                    _ => {}
                }
            }
        }
    }

    /// 解析宿主推送的裝置清單。空字串是宿主明確的「目前沒有任何輸出裝置」推送
    /// （全部拔除／驅動重載）：清除清單並重置選取，避免幽靈裝置殘留；
    /// 格式錯誤的推送（欄位不足）不視為空推送，保留舊清單。
    /// 選取一律跟隨 Windows 預設裝置——卡面沒有獨立的選取 UI，
    /// 「選取≡預設」是唯一的不變量（見 `active_output`）。
    fn parse_devices_state(&mut self, raw: &str) {
        if raw.trim().is_empty() {
            self.devices.clear();
            self.selected_idx = 0;
            return;
        }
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
        let mut changed = false;
        if let Some(v) = self.volume_pct {
            let next = i16::from(v).saturating_add(i16::from(delta)).clamp(0, 100);
            self.volume_pct = Some(u8::try_from(next).unwrap_or(0));
            if delta > 0 {
                self.muted = false;
            }
            changed = true;
        }
        // host action 一律送出（硬體可能真的變化），但只有進入過狀態變更分支
        // 才回報「需要重繪」；完全沒有狀態時回報 false，避免無意義的重繪請求。
        let uri = format!("deskkit-action://audio/device-adjust?{delta}|");
        let _ = host_open_uri(&uri);
        changed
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

    /// 處理音量拖曳／點擊載荷：`pos:<rx>:<ry>`（rx／ry 為游標在 Button 矩形內的位置，
    /// 0.0000–1.0000）。水平條以 rx 為音量軸；同一個值可能在同一幀抵達最多三次
    /// （拖曳取樣、放開與純點擊），此處具冪等性。有裝置清單時直接設定選取
    /// （跟隨 Windows 預設裝置）裝置的音量；無清單時回落系統主輸出。
    fn set_volume_from_payload(&mut self, payload: Option<&str>) -> bool {
        let Some(rest) = payload.and_then(|p| p.strip_prefix("pos:")) else {
            return false;
        };
        let mut fields = rest.split(':');
        let (Some(rx_raw), Some(_ry_raw)) = (fields.next(), fields.next()) else {
            return false;
        };
        let Ok(rx) = rx_raw.parse::<f32>() else {
            return false;
        };
        if !rx.is_finite() {
            return false;
        }
        #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
        let pct = (rx.clamp(0.0, 1.0) * 100.0).round() as u8;
        // 目標裝置與卡面主輸出相同：選取裝置（跟隨 Windows 預設裝置）；
        // 與目前顯示狀態相比，相同的值不再派發（冪等）
        let device_idx = if self.devices.is_empty() {
            None
        } else if self.selected_idx < self.devices.len() {
            Some(self.selected_idx)
        } else {
            Some(0)
        };
        let (cur_pct, cur_muted) = match device_idx {
            Some(i) => {
                let dev = &self.devices[i];
                (Some(dev.volume_pct), dev.muted)
            }
            None => (self.volume_pct, self.muted),
        };
        let changed = cur_pct != Some(pct) || (pct > 0 && cur_muted);
        if !changed {
            return false;
        }
        if let Some(i) = device_idx {
            let dev = &mut self.devices[i];
            dev.volume_pct = pct;
            if pct > 0 {
                dev.muted = false;
            }
        } else {
            self.volume_pct = Some(pct);
            if pct > 0 {
                self.muted = false;
            }
        }
        let _ = host_open_uri(&format!("deskkit-action://audio/set-volume?{pct}"));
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
        // 開機時間屬於系統資訊，不在音量卡面上顯示，因此不因它重繪
        changed
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        let step = i8::try_from(self.volume_step.clamp(2, 20)).unwrap_or(5);
        // vol_down:<idx> / vol_up:<idx>：指定裝置的音量調整。目前卡面沒有對應按鈕
        // （4×4／6×4 的裝置列各只有一顆靜音鍵），保留供未來裝置列的音量按鈕使用。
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
        match action_id {
            "toggle_mute" => self.toggle_device_mute(None),
            "vol_down" => self.adjust_device(None, -step),
            "vol_up" => self.adjust_device(None, step),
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

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        if action_id == "volume_set" {
            return self.set_volume_from_payload(payload);
        }
        self.on_action(action_id)
    }

    /// 6×4：左欄「大數字＋滑桿＋按鈕」一組在標題下方垂直置中（見 [`QuickActionsWidget::tune_xlarge_flat`]）。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        if ctx.size == WidgetSize::XLarge6x4 {
            Self::tune_xlarge_flat(&mut flat);
        }
        flat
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

/// 卡片標題（13 / 600 次要色，Quiet Glass §3.1）。
fn title_text(content: String) -> UiNode {
    UiNode::Text {
        content,
        size: 13.0,
        weight: 600,
        color: SemanticColor::Secondary,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 卡片副標（12 DIP 三級色，比 13 DIP 標題「音量」小一級；過長由引擎以省略號截斷）：
/// 目前輸出裝置名稱。
fn subtitle_text(content: String) -> UiNode {
    UiNode::caption(content, SUBTITLE_SIZE, false)
}

/// 「音量」標題；`device_name` 為 `Some` 時下方緊貼目前輸出裝置名稱副標（兩行為一組）。
///
/// 卡面有裝置清單時不寫副標：目前裝置已在清單中以勾號與主色名稱標示，不重複出現。
/// 外層包一層橫列：直欄會參與剩餘高度分配，包起來後標題組只佔內容高度。
fn volume_header(device_name: Option<String>) -> UiNode {
    let mut lines = vec![title_text("音量".to_string())];
    lines.extend(device_name.map(subtitle_text));
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: lines,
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
        } else if self.volume_pct.is_none() {
            // 無裝置清單且無任何音訊遙測：五態中的「等待資料」——hero 數字仍顯示
            // "--"，不以 0 或空值冒充（與 memory／storage 小工具的典範一致）。
            (None, self.muted, "等待資料".to_string())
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

    /// 輸出裝置清單：小標「輸出裝置」+ 固定列距 [`LARGE_DEVICE_GAP`] 的裝置列（只佔內容高度，
    /// 由呼叫端以彈性間隔決定整組位置）。列高約 31 DIP，四台時仍放得進 4×4。
    fn device_list(&self, max_rows: usize) -> UiNode {
        let rows = self.device_rows(max_rows, true);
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
                    gap: LARGE_DEVICE_GAP,
                    padding: 0.0,
                    children: rows,
                },
            ],
        }
    }

    /// 主輸出的全寬音量滑桿：`volume_set` 拖曳原語，按住拖曳或點擊即直接設定主音量
    /// （0–100%）。靜音時填充色為警示紅；宿主以該 Slider 的矩形收集拖曳取樣
    /// （見 manifest 的 `drag = true`），水平軸 rx 即音量軸（0.0000–1.0000 → 0–100%）。
    fn volume_slider(out: &ActiveOutput) -> UiNode {
        UiNode::Slider {
            action_id: "volume_set".to_string(),
            label: "音量".to_string(),
            ratio: out.ratio,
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

    /// 6×4 右欄：小標「輸出裝置」與裝置列成為一組（小標在第一列上方 8 DIP），
    /// 裝置列以固定列距 [`XLARGE_DEVICE_GAP`]（約 56 DIP 一列）排列；整組上下各一個彈性間隔，
    /// 頂端另墊一行與左欄標題「音量」等高的空白，讓整組在標題以下的高度內垂直置中，
    /// 與左欄同樣置中的「大數字＋滑桿＋按鈕」組平衡。
    fn device_bands(&self, max_rows: usize) -> Vec<UiNode> {
        // 6×4 的主輸出滑桿在左欄，右欄列上的作用中裝置維持進度條（每張卡只有一顆滑桿）
        let rows = self.device_rows(max_rows, false);
        vec![
            title_text(" ".to_string()),
            UiNode::Spacer,
            // 包一層橫列：直欄會參與剩餘高度分配，包起來後小標與裝置列組只佔內容高度
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![UiNode::VStack {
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
                            gap: XLARGE_DEVICE_GAP,
                            padding: 0.0,
                            children: rows,
                        },
                    ],
                }],
            },
            UiNode::Spacer,
        ]
    }

    /// 前 `max_rows` 台裝置列；卡面大數字呈現的那一台不在列上重複百分比。
    /// `hero_draggable` 為真時，卡面大數字呈現的那一台的音量列即為 `volume_set` 滑桿
    /// （見 [`QuickActionsWidget::device_row`]）；為假時該列維持進度條（卡片別處已有滑桿）。
    fn device_rows(&self, max_rows: usize, hero_draggable: bool) -> Vec<UiNode> {
        let hero_idx = if self.selected_idx < self.devices.len() {
            self.selected_idx
        } else {
            0
        };
        self.devices
            .iter()
            .take(max_rows)
            .enumerate()
            .map(|(idx, dev)| {
                Self::device_row(idx, dev, idx != hero_idx, hero_draggable && idx == hero_idx)
            })
            .collect()
    }

    /// 單一輸出裝置列：名稱 + 百分比、音量條，列尾只有一顆靜音鈕。
    ///
    /// 非作用中列的音量條一律強調藍（顏色不拿來區分裝置）；作用中輸出列（`draggable`）
    /// 的音量條為 `volume_set` 滑桿——宿主的 `audio/set-volume` 只作用於預設裝置，
    /// 因此滑桿只放在與卡面主輸出相同的那一台。
    /// 目前使用中的裝置以名稱前的勾號與主色 600 名稱標示，其他裝置名稱為次要色、
    /// 名稱前為裝置類型圖示。靜音時列尾按鈕為 `speaker_mute`、音量文字為警示紅「靜音」，
    /// 未靜音為 `speaker`。`show_value` 為假時（該裝置的音量已是卡面大數字）
    /// 只列名稱、勾號與音量條，不重複百分比。
    fn device_row(idx: usize, dev: &MixerDevice, show_value: bool, draggable: bool) -> UiNode {
        let (marker, marker_color, name_color, name_weight) = if dev.is_default {
            (
                "checkmark",
                SemanticColor::Accent,
                SemanticColor::Primary,
                600,
            )
        } else {
            (
                dev.icon(),
                SemanticColor::Secondary,
                SemanticColor::Secondary,
                500,
            )
        };
        let mut header_children = vec![
            UiNode::Text {
                content: format!("[{marker}]"),
                size: 12.0,
                weight: 600,
                color: marker_color,
                tabular_nums: false,
                ellipsis: false,
            },
            UiNode::Text {
                content: dev.name.clone(),
                size: 12.0,
                weight: name_weight,
                color: name_color,
                tabular_nums: false,
                ellipsis: true,
            },
            UiNode::Spacer,
        ];
        if show_value {
            header_children.push(Self::row_value(dev));
        }
        let header = UiNode::HStack {
            gap: 6.0,
            padding: 0.0,
            children: header_children,
        };
        let bar = if draggable {
            UiNode::Slider {
                action_id: "volume_set".to_string(),
                label: "音量".to_string(),
                ratio: if dev.muted {
                    0.0
                } else {
                    f32::from(dev.volume_pct) / 100.0
                },
                color: if dev.muted {
                    SemanticColor::Warning
                } else {
                    SemanticColor::Accent
                },
            }
        } else {
            UiNode::ProgressBar {
                label: String::new(),
                ratio: if dev.muted {
                    0.0
                } else {
                    f32::from(dev.volume_pct) / 100.0
                },
                value_text: String::new(),
                color: SemanticColor::Accent,
            }
        };
        UiNode::HStack {
            gap: 10.0,
            padding: 0.0,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![header, bar],
                },
                icon_button(format!("toggle_mute:{idx}"), mute_state_icon(dev.muted)),
            ],
        }
    }

    /// 裝置列名稱列尾的音量文字；靜音的裝置改為警示紅「靜音」
    /// （按鈕無法上色，由文字傳達狀態）。
    fn row_value(dev: &MixerDevice) -> UiNode {
        UiNode::Text {
            content: Self::device_value_text(dev),
            size: 12.0,
            weight: 600,
            color: if dev.muted {
                SemanticColor::Danger
            } else {
                SemanticColor::Primary
            },
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 裝置列的音量文字（靜音顯示「靜音」、否則為百分比）；
    /// 同時作為作用中列拖曳條按鈕的標籤。
    fn device_value_text(dev: &MixerDevice) -> String {
        if dev.muted {
            "靜音".to_string()
        } else {
            format!("{}%", dev.volume_pct)
        }
    }

    /// 2×2：標題「音量」、其下一行目前輸出裝置名稱副標，再下為大數字、音量條與「− / 靜音 / +」。
    fn render_small(&self) -> UiNode {
        let out = self.active_output();
        UiNode::VStack {
            gap: 2.0,
            padding: 16.0,
            children: vec![
                volume_header(Some(out.name.clone())),
                Self::hero_text(&out, SMALL_HERO_SIZE),
                Self::volume_slider(&out),
                UiNode::Spacer,
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: Self::volume_buttons(&out),
                },
            ],
        }
    }

    /// 4×2：標題「音量」與裝置名稱副標貼頂，大數字、按鈕與音量條貼底。
    fn render_medium(&self) -> UiNode {
        let out = self.active_output();
        // 卡面常駐按鈕只留「− / 靜音 / +」三顆；主輸出指向哪台裝置由 Windows 預設裝置決定
        let mut hero = vec![Self::hero_text(&out, 40.0), UiNode::Spacer];
        hero.extend(Self::volume_buttons(&out));

        // 標題組貼頂、音量大數字與音量條貼底，中間的彈性間隔吸收剩餘高度
        let children = vec![
            volume_header(Some(out.name.clone())),
            UiNode::Spacer,
            UiNode::HStack {
                gap: 6.0,
                padding: 0.0,
                children: hero,
            },
            Self::volume_slider(&out),
        ];
        UiNode::VStack {
            gap: 2.0,
            padding: 16.0,
            children,
        }
    }

    fn render_large(&self) -> UiNode {
        let out = self.active_output();
        let has_list = self.devices.len() > 1;
        let mut children = vec![volume_header((!has_list).then(|| out.name.clone()))];
        if has_list {
            // 主輸出：大數字 + 「− / +」；各裝置列只留一顆靜音鍵
            let mut hero = vec![Self::hero_text(&out, LARGE_HERO_SIZE), UiNode::Spacer];
            hero.extend(Self::step_buttons());
            children.push(UiNode::HStack {
                gap: 6.0,
                padding: 0.0,
                children: hero,
            });
            // 裝置清單以固定列距 16 DIP 成組，上下各一個彈性間隔：整組在大數字以下的高度內
            // 垂直置中（不再拉開列距、也不把空白全堆在底部）；
            // 開機時間與鎖定電腦不上音量卡面（`lock_pc` 動作仍保留）
            children.push(UiNode::Spacer);
            children.push(UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![self.device_list(4)],
            });
            children.push(UiNode::Spacer);
        } else {
            // 沒有可並列的裝置清單：大數字＋滑桿＋按鈕成組，以兩側彈性間隔垂直置中
            children.push(UiNode::Spacer);
            children.push(Self::hero_text(&out, LARGE_HERO_SIZE));
            children.push(Self::volume_slider(&out));
            children.push(Self::centered_volume_buttons(&out));
            children.push(UiNode::Spacer);
        }
        UiNode::VStack {
            gap: 6.0,
            padding: 16.0,
            children,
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
        // 左欄：標題下為「大數字 + 滑桿 + − / +」一組，整組以上下兩個彈性間隔在標題以下
        // 的高度內垂直置中（間隔的伸展係數由 [`QuickActionsWidget::tune_xlarge_flat`] 設定）。
        // 靜音鍵在右欄各裝置列上（無裝置清單時才放在左欄）。
        let left = vec![
            volume_header(self.devices.is_empty().then_some(short_name)),
            UiNode::Spacer,
            UiNode::VStack {
                gap: SLIDER_GROUP_GAP,
                padding: 0.0,
                children: vec![
                    UiNode::HStack {
                        gap: 0.0,
                        padding: 0.0,
                        children: vec![Self::hero_text(&out, XLARGE_HERO_SIZE)],
                    },
                    Self::volume_slider(&out),
                    if self.devices.is_empty() {
                        Self::centered_volume_buttons(&out)
                    } else {
                        Self::centered_buttons(Self::step_buttons())
                    },
                ],
            },
            UiNode::Spacer,
        ];

        // 右欄：小標「輸出裝置」與裝置列成組垂直置中（每列只留一顆靜音鍵）；
        // 開機時間與鎖定電腦不上音量卡面（`lock_pc` 動作仍保留）
        let right = if self.devices.is_empty() {
            vec![UiNode::Spacer]
        } else {
            self.device_bands(5)
        };

        UiNode::HStack {
            gap: 20.0,
            padding: CARD_PADDING,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: left,
                },
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: right,
                },
            ],
        }
    }

    /// 6×4：左欄上下兩個彈性間隔套用大伸展係數——剩餘高度幾乎全部分給間隔，
    /// 「大數字＋滑桿＋按鈕」組維持內容高度並垂直置中。
    fn tune_xlarge_flat(flat: &mut [FlatUiNode]) {
        let root = flat.first().map(|n| n.id);
        let Some(left) = flat
            .iter()
            .find(|n| root.is_some() && n.parent == root)
            .map(|n| n.id)
        else {
            return;
        };
        for node in flat.iter_mut().filter(|n| n.parent == Some(left)) {
            if matches!(node.kind, FlatNodeKind::Spacer) {
                node.style.flex_grow = SPACER_GROW;
            }
        }
    }
}

/// 卡片內距 (DIP)。
const CARD_PADDING: f32 = 16.0;
/// 標題「音量」下方裝置名稱副標的字級 (DIP)。
const SUBTITLE_SIZE: f32 = 12.0;
/// 6×4 右欄裝置列之間的固定間距 (DIP)：裝置列約 32 DIP 高（名稱列 + 音量條，與 30 DIP
/// 靜音鍵並列），加上此間距約 56 DIP 一列；五台時合計約 256 DIP，仍在標題以下的高度內。
const XLARGE_DEVICE_GAP: f32 = 24.0;
/// 6×4 左欄主輸出音量大數字的字級 (DIP)。
const XLARGE_HERO_SIZE: f32 = 36.0;
/// 6×4 左欄「大數字＋滑桿＋按鈕」組內的固定列距 (DIP)。
const SLIDER_GROUP_GAP: f32 = 10.0;
/// 6×4 左欄上下彈性間隔的伸展係數：遠大於其他元素的 1，剩餘高度幾乎全由間隔分配，
/// 組因此維持內容高度並垂直置中。
const SPACER_GROW: f32 = 1_000.0;

/// 2×2 主輸出音量大數字的字級 (DIP)：標題下多一行裝置名稱副標，字級略收以免擠掉按鈕列。
const SMALL_HERO_SIZE: f32 = 32.0;
/// 4×4／6×4 主輸出音量大數字的字級 (DIP)（Quiet Glass §4 Hero Metric 上限 36）。
const LARGE_HERO_SIZE: f32 = 36.0;
/// 4×4 裝置列之間的固定空白 (DIP)：四台（約 31 DIP 一列）時仍放得進大數字以下的高度。
const LARGE_DEVICE_GAP: f32 = 16.0;

deskkit_sdk::export_widget!(QuickActionsWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{AudioSnapshot, SystemSnapshot, ThemeMode};

    use super::*;

    /// 4x4 / 6x4：標題「音量」（有裝置清單時不帶裝置名稱副標）、靜音鍵圖示反映狀態、沒有鎖定鈕。
    fn assert_volume_header_and_mute_icons(w: &mut QuickActionsWidget) {
        // 呼叫端已用 `toggle_mute` 靜音主輸出（d1，即 Windows 預設裝置）：
        // 先還原 d1、再靜音 d2，驗證各列靜音鍵圖示反映各自裝置的狀態
        assert!(w.on_action("toggle_mute:0"));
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
                Some(("音量", s, 600, SemanticColor::Secondary)) if (s - 13.0).abs() < f32::EPSILON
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
            // 靜音的裝置列：音量文字為警示紅「靜音」；未靜音的百分比維持主色
            let texts: Vec<(&str, SemanticColor)> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Text { content, color, .. } => {
                        Some((content.as_str(), *color))
                    }
                    _ => None,
                })
                .collect();
            assert!(texts.contains(&("靜音", SemanticColor::Danger)), "{size:?}");
            assert!(
                texts
                    .iter()
                    .filter(|t| t.0.ends_with('%'))
                    .all(|t| t.1 == SemanticColor::Primary),
                "{size:?}"
            );
            // 鎖定電腦不在音量卡面上（`lock_pc` 動作仍保留）
            assert!(flat.iter().all(|n| !matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Button { action_id, .. } if action_id == "lock_pc"
            )));
        }
    }

    #[test]
    fn device_rows_share_accent_bars_and_mark_the_active_output() {
        let mut w = QuickActionsWidget::default();
        assert!(
            w.on_init("audio_devices_state = d1|Realtek Audio|82|0|1;d2|AirPods Pro|55|0|0")
                .is_ok()
        );
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let flat = w
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            // 非作用中裝置列的音量條同為強調藍（作用中列的拖曳鈕見後續測試）
            assert!(flat.iter().all(|n| !matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::ProgressBar { color, .. }
                    if *color != SemanticColor::Accent
            )));
            let texts: Vec<(&str, u16, SemanticColor)> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Text {
                        content,
                        weight,
                        color,
                        ..
                    } => Some((content.as_str(), *weight, *color)),
                    _ => None,
                })
                .collect();
            // 使用中的裝置：名稱前為強調色勾號，名稱主色 600；其他裝置名稱為次要色。
            // 標題下不再有裝置名稱副標：使用中的裝置名稱只在清單出現一次
            assert_eq!(
                texts.iter().filter(|t| t.0 == "Realtek Audio").count(),
                1,
                "{size:?}"
            );
            let active = texts.iter().position(|t| t.0 == "Realtek Audio");
            assert_eq!(
                active.map(|i| texts[i - 1]),
                Some(("[checkmark]", 600, SemanticColor::Accent))
            );
            assert_eq!(
                active.map(|i| (texts[i].1, texts[i].2)),
                Some((600, SemanticColor::Primary))
            );
            let other = texts.iter().position(|t| t.0 == "AirPods Pro");
            assert_eq!(other.map(|i| texts[i - 1].0), Some("[headset]"));
            assert_eq!(other.map(|i| texts[i].2), Some(SemanticColor::Secondary));
            // 使用中裝置的音量已是卡面大數字（4×4 與 6×4 相同）：列上不重複 82%，其他裝置照列
            assert_eq!(texts.iter().filter(|t| t.0 == "82%").count(), 1, "{size:?}");
            assert_eq!(texts.iter().filter(|t| t.0 == "55%").count(), 1, "{size:?}");
        }
        // 4x4 裝置列以 16 DIP 列距成組
        let large = w
            .on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        assert!(
            large
                .iter()
                .any(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::VStack)
                    && (n.style.gap - LARGE_DEVICE_GAP).abs() < f32::EPSILON
                    && (LARGE_DEVICE_GAP - 16.0).abs() < f32::EPSILON)
        );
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

        assert!(w.on_action("vol_up"));
        assert!(w.on_action("toggle_mute")); // 靜音主輸出（即 Windows 預設裝置）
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

        // 小尺寸：主輸出音量滑桿 + − / 靜音 / + 三顆圖示鈕（滑桿在按鈕列上方）
        assert_eq!(
            button_ids(WidgetSize::Small2x2),
            ["vol_down", "toggle_mute", "vol_up"]
        );
        // 中尺寸：滑桿與大數字、按鈕列一起貼底
        assert_eq!(
            button_ids(WidgetSize::Medium4x2),
            ["vol_down", "toggle_mute", "vol_up"]
        );

        // 4x4 / 6x4：主輸出 − / +，作用中裝置列的音量滑桿，
        // 每個輸出裝置一列只有一顆靜音鍵；鎖定電腦不上卡面
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert_eq!(
                button_ids(size),
                ["vol_down", "vol_up", "toggle_mute:0", "toggle_mute:1"]
            );
        }
        // 不在卡面上的動作仍保留行為
        assert!(w.on_action("vol_up:1"));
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

        // 開機時間屬於系統資訊：各尺寸的音量卡面都不顯示
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            assert!(w.on_render(&ctx).to_flat_nodes().iter().all(|n| !matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Text { content, .. } if content.contains("已開機")
            )));
        }
    }

    #[test]
    fn small_and_medium_title_is_volume_with_device_subtitle() {
        let mut w = QuickActionsWidget::default();
        assert!(
            w.on_init("audio_devices_state = d1|Realtek Audio|82|0|1;d2|AirPods Pro|55|0|0")
                .is_ok()
        );
        for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
            let flat = w
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            let texts: Vec<(&str, f32, SemanticColor, bool)> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Text {
                        content,
                        size,
                        color,
                        ellipsis,
                        ..
                    } => Some((content.as_str(), *size, *color, *ellipsis)),
                    _ => None,
                })
                .collect();
            // 第一行為標題「音量」（次要色），第二行為 12 DIP 三級色的裝置名稱副標（比標題小，過長以省略號截斷）
            assert_eq!(
                texts.first().copied(),
                Some(("音量", 13.0, SemanticColor::Secondary, true)),
                "{size:?}"
            );
            assert_eq!(
                texts.get(1).copied(),
                Some(("Realtek Audio", 12.0, SemanticColor::Tertiary, true)),
                "{size:?}"
            );
        }
    }

    /// 6×4：左欄為「標題、間隔、組（大數字＋滑桿＋按鈕）、間隔」，上下間隔等高且皆為大伸展係數
    /// （整組垂直置中）；右欄裝置列以固定列距成組，整組上下各一個彈性間隔（垂直置中）。
    #[test]
    fn xlarge_centres_slider_group_and_spreads_device_rows() {
        let mut w = QuickActionsWidget::default();
        assert!(
            w.on_init(
                "audio_devices_state = d1|Realtek Audio|82|0|1;d2|AirPods Pro|55|0|0;d3|DELL U2723QE|40|1|0"
            )
            .is_ok()
        );
        let flat = w.on_render_flat(&FrameContext::for_size(
            WidgetSize::XLarge6x4,
            ThemeMode::Dark,
            1.0,
        ));
        let columns: Vec<u32> = flat
            .iter()
            .filter(|n| n.parent == Some(0))
            .map(|n| n.id)
            .collect();
        assert_eq!(columns.len(), 2);
        let kinds_of = |parent: u32| -> Vec<(&str, f32)> {
            flat.iter()
                .filter(|n| n.parent == Some(parent))
                .map(|n| {
                    let kind = match n.kind {
                        FlatNodeKind::Spacer => "S",
                        FlatNodeKind::HStack => "H",
                        FlatNodeKind::VStack => "V",
                        FlatNodeKind::Text { .. } => "T",
                        _ => "?",
                    };
                    (kind, n.style.flex_grow)
                })
                .collect()
        };
        let left = kinds_of(columns[0]);
        assert_eq!(
            left.iter().map(|k| k.0).collect::<Vec<_>>(),
            ["H", "S", "V", "S"]
        );
        // 上下間隔等高且皆為大伸展係數：剩餘高度幾乎全部分給間隔，組維持內容高度並垂直置中
        assert!((left[1].1 - left[3].1).abs() < f32::EPSILON);
        assert!((left[1].1 - SPACER_GROW).abs() < f32::EPSILON);
        assert!((left[3].1 - SPACER_GROW).abs() < f32::EPSILON);
        // 組內：大數字列、滑桿與按鈕以固定列距相接
        let group_id = flat
            .iter()
            .filter(|n| n.parent == Some(columns[0]))
            .nth(2)
            .map(|n| n.id);
        let group = flat.iter().find(|n| Some(n.id) == group_id);
        assert!(group.is_some_and(|g| (g.style.gap - SLIDER_GROUP_GAP).abs() < f32::EPSILON));
        let right = kinds_of(columns[1]);
        assert_eq!(
            right.iter().map(|k| k.0).collect::<Vec<_>>(),
            ["T", "S", "H", "S"]
        );
        // 頂端為與標題等高的空白（整組因此在標題以下置中），不是貼頂的孤立小標
        assert!(flat.iter().any(|n| n.parent == Some(columns[1])
            && matches!(&n.kind, FlatNodeKind::Text { content, .. } if content.trim().is_empty())));
        // 小標「輸出裝置」與裝置列為同一組（小標在第一列上方 8 DIP）
        let band = flat
            .iter()
            .filter(|n| n.parent == Some(columns[1]))
            .nth(2)
            .map(|n| n.id);
        let group = flat
            .iter()
            .find(|n| n.parent == band && matches!(n.kind, FlatNodeKind::VStack));
        assert!(group.is_some_and(|g| (g.style.gap - 8.0).abs() < f32::EPSILON));
        let group_id = group.map(|g| g.id);
        let caption = flat.iter().find(|n| n.parent == group_id);
        assert!(caption.is_some_and(
            |c| matches!(&c.kind, FlatNodeKind::Text { content, .. } if content == "輸出裝置")
        ));
        // 裝置列組：三列、固定列距（約 56 DIP 一列）
        let rows = flat
            .iter()
            .find(|n| n.parent == group_id && matches!(n.kind, FlatNodeKind::VStack));
        assert!(rows.is_some_and(|r| (r.style.gap - XLARGE_DEVICE_GAP).abs() < f32::EPSILON));
        let row_count = flat
            .iter()
            .filter(|n| rows.is_some_and(|r| n.parent == Some(r.id)))
            .count();
        assert_eq!(row_count, 3);
        // 其他尺寸不調整伸展係數
        let large = w.on_render_flat(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.0,
        ));
        assert!(large.iter().all(|n| n.style.flex_grow <= 1.0));
    }

    #[test]
    fn single_device_keeps_the_device_name_under_the_title() {
        let mut w = QuickActionsWidget::default();
        assert!(
            w.on_init("audio_devices_state = d1|Realtek Audio|82|0|1")
                .is_ok()
        );
        // 4x4 只有一台裝置時沒有清單：裝置名稱留在標題下方的副標
        let flat = w
            .on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, color: SemanticColor::Tertiary, .. }
                if content == "Realtek Audio"
        )));
    }

    /// P2-3 五態：未收到任何音訊遙測且無裝置清單時，卡面以「等待資料」說明狀態，
    /// hero 數字保持 "--"（與 memory／storage 典範一致），不得用 0 或空值冒充。
    #[test]
    fn waiting_state_shows_placeholder_not_zero() {
        let w = QuickActionsWidget::default();
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = w
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            let mut values = Vec::new();
            for n in &flat {
                if let deskkit_sdk::FlatNodeKind::Text { content, .. } = &n.kind {
                    values.push(content.clone());
                }
            }
            assert!(
                values.iter().any(|v| v == "等待資料"),
                "{size:?} 應顯示「等待資料」"
            );
            assert!(values.iter().any(|v| v == "--"), "{size:?} hero 應保持 --");
            assert!(
                !values.iter().any(|v| v == "主輸出"),
                "{size:?} 不得顯示「主輸出」fallback"
            );
        }
    }

    /// P2-4：空字串是宿主明確的「無輸出裝置」推送（全部拔除／驅動重載）——
    /// 清除清單並回落「等待資料」；格式錯誤的推送不視為空推送，保留舊清單。
    #[test]
    fn empty_device_push_clears_list_malformed_push_keeps_it() {
        let mut w = QuickActionsWidget::default();
        assert!(
            w.on_init("audio_devices_state = d1|Realtek Audio|82|0|1;d2|AirPods Pro|55|0|0")
                .is_ok()
        );
        let texts = |w: &QuickActionsWidget| -> Vec<String> {
            w.on_render(&FrameContext::for_size(
                WidgetSize::Small2x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content),
                _ => None,
            })
            .collect()
        };

        // 格式錯誤（欄位不足）：不視為空推送，保留舊清單
        assert!(
            w.on_config_changed("audio_devices_state = broken-entry")
                .is_ok()
        );
        assert!(texts(&w).iter().any(|t| t == "Realtek Audio"));

        // 空推送：所有輸出裝置消失——清除清單，副標回落「等待資料」
        assert!(w.on_config_changed("audio_devices_state = ").is_ok());
        let after = texts(&w);
        assert!(!after.iter().any(|t| t == "Realtek Audio"));
        assert!(!after.iter().any(|t| t == "AirPods Pro"));
        assert!(after.iter().any(|t| t == "等待資料"));
    }

    /// P3-4：卡面沒有獨立的選取 UI——selected 跟隨 Windows 預設裝置；
    /// 清單重推後主輸出與副標跟隨新的預設裝置，不再釘住舊選取。
    #[test]
    fn selection_follows_windows_default_after_repush() {
        let mut w = QuickActionsWidget::default();
        assert!(
            w.on_init("audio_devices_state = d1|Realtek Audio|50|0|1;d2|AirPods Pro|60|0|0")
                .is_ok()
        );
        let texts = |w: &QuickActionsWidget| -> Vec<String> {
            w.on_render(&FrameContext::for_size(
                WidgetSize::Small2x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content),
                _ => None,
            })
            .collect()
        };
        assert!(texts(&w).iter().any(|t| t == "Realtek Audio"));
        assert!(!texts(&w).iter().any(|t| t == "AirPods Pro"));

        // 系統預設裝置從 d1 換到 d2：重推後主輸出跟隨 d2
        assert!(
            w.on_config_changed(
                "audio_devices_state = d1|Realtek Audio|50|0|0;d2|AirPods Pro|60|0|1"
            )
            .is_ok()
        );
        let after = texts(&w);
        assert!(after.iter().any(|t| t == "AirPods Pro"));
        assert!(!after.iter().any(|t| t == "Realtek Audio"));
    }

    /// P3-3：完全沒有狀態（無遙測、無裝置）時，音量調整回報「不需要重繪」（false）；
    /// 收到遙測後才回報 true。靜音切換本身會翻轉狀態，仍回報 true。
    #[test]
    fn volume_adjust_reports_change_only_when_state_exists() {
        let mut w = QuickActionsWidget::default();
        assert!(!w.on_action("vol_up"));
        assert!(!w.on_action("vol_down"));
        assert!(w.on_action("toggle_mute"));

        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1,
            audio: Some(AudioSnapshot {
                volume_pct: 50,
                muted: false,
            }),
            ..MaskedTelemetryBatch::default()
        };
        assert!(w.on_telemetry(&batch));
        assert!(w.on_action("vol_up"));
    }

    /// 音量拖曳載荷：rx 為音量軸（0.0000–1.0000 → 0–100，四捨五入）；有裝置清單時
    /// 直接寫入選取（Windows 預設）裝置，同一取樣重複送達具冪等性；
    /// 靜音時拖曳回音量同時解除靜音。無清單時回落系統主輸出狀態。
    #[test]
    fn volume_set_drag_payload_sets_selected_device_and_is_idempotent() {
        let mut w = QuickActionsWidget::default();
        assert!(
            w.on_init("audio_devices_state = d1|Realtek Audio|82|0|1;d2|AirPods Pro|55|1|0")
                .is_ok()
        );
        // 水平拖曳：rx 為音量軸，寫入選取（預設）裝置 d1，其他裝置不受影響
        assert!(w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
        assert_eq!(w.devices[0].volume_pct, 50);
        assert_eq!(w.devices[1].volume_pct, 55);
        // 同一取樣再次送達（拖曳取樣＋放開、或拖曳＋點擊）不產生狀態變化、不再派發
        assert!(!w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
        // 小數取樣四捨五入至整數百分比
        assert!(w.on_action_with_payload("volume_set", Some("pos:0.4567:0.5")));
        assert_eq!(w.devices[0].volume_pct, 46);
        // 端點：100 與 0
        assert!(w.on_action_with_payload("volume_set", Some("pos:1:1")));
        assert_eq!(w.devices[0].volume_pct, 100);
        assert!(!w.on_action_with_payload("volume_set", Some("pos:1:1")));
        assert!(w.on_action_with_payload("volume_set", Some("pos:0:0")));
        assert_eq!(w.devices[0].volume_pct, 0);
        // 超出範圍的 rx：宿主會鉗制，小工具再鉗制一次（1.5 → 100）
        assert!(w.on_action_with_payload("volume_set", Some("pos:1.5:0")));
        assert_eq!(w.devices[0].volume_pct, 100);
        // 格式錯誤的載荷一律忽略
        for bad in [
            None,
            Some("pos"),
            Some("pos:abc:0.5"),
            Some("pos:1"),
            Some("pos::"),
            Some("volume:0.5:0.5"),
        ] {
            assert!(!w.on_action_with_payload("volume_set", bad), "{bad:?}");
        }
        // 靜音狀態下拖曳回音量（pct > 0 同時解除靜音）
        w.devices[0].volume_pct = 30;
        w.devices[0].muted = true;
        assert!(w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
        assert_eq!(w.devices[0].volume_pct, 50);
        assert!(!w.devices[0].muted);
        // 無裝置清單：回落系統主輸出狀態，同樣具冪等性
        let mut bare = QuickActionsWidget::default();
        assert!(bare.on_action_with_payload("volume_set", Some("pos:0.25:0.5")));
        assert_eq!(bare.volume_pct, Some(25));
        assert!(!bare.on_action_with_payload("volume_set", Some("pos:0.25:0.5")));
    }

    /// 主音量條在所有尺寸都是 `volume_set` 滑桿（填充色為強調藍、靜音時為警示紅）；
    /// 4x4／6x4 只有作用中輸出列的音量條是滑桿，其他列維持進度條。
    #[test]
    fn volume_bar_is_slider_at_all_sizes() {
        let mut w = QuickActionsWidget::default();
        assert!(
            w.on_init("audio_devices_state = d1|Realtek Audio|82|0|1;d2|AirPods Pro|55|0|0")
                .is_ok()
        );
        let sliders = |w: &QuickActionsWidget, size: WidgetSize| -> Vec<(f32, SemanticColor)> {
            w.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    deskkit_sdk::FlatNodeKind::Slider { ratio, color, .. } => Some((ratio, color)),
                    _ => None,
                })
                .collect()
        };
        let sizes = [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ];
        for size in sizes {
            let s = sliders(&w, size);
            assert_eq!(s.len(), 1, "{size:?}");
            assert!((s[0].0 - 0.82).abs() < f32::EPSILON, "{size:?}");
            assert_eq!(s[0].1, SemanticColor::Accent, "{size:?}");
        }
        // 靜音狀態：各尺寸滑桿填充色換成警示紅、比例歸零
        assert!(w.on_action("toggle_mute"));
        for size in sizes {
            let s = sliders(&w, size);
            assert_eq!(s[0].1, SemanticColor::Warning, "{size:?}");
            assert!(s[0].0.abs() < f32::EPSILON, "{size:?}");
        }
        // 4x4：作用中裝置列是滑桿、非作用中列是進度條（進度條 1 條）；
        // 6x4：滑桿在左欄，右欄兩個裝置列都是進度條（進度條 2 條）
        let progress_bars = |w: &QuickActionsWidget, size: WidgetSize| -> usize {
            w.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes()
                .iter()
                .filter(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::ProgressBar { .. }))
                .count()
        };
        assert_eq!(progress_bars(&w, WidgetSize::Large4x4), 1);
        assert_eq!(progress_bars(&w, WidgetSize::XLarge6x4), 2);
    }
}
