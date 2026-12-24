//! 混音器模式（`volume-mixer`）：主音量與多輸出裝置（Apple 控制中心風格）。
//!
//! 嚴格受 `manifest.toml` 權限控管：讀取 `audio.volume`（開機時間屬於系統資訊，不在音量卡面上顯示），
//! 並透過授權 `open_uri` 派發白名單內部音訊控制動作（拖曳音量條直接設定主音量、
//! 調整特定輸出裝置音量、靜音切換、鎖定螢幕、工作管理員）。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_PADDING_DIP, DataWait, FlatUiNode, FrameContext, MaskedTelemetryBatch, SemanticColor,
    UiNode, Widget, WidgetSize, host_open_uri,
};

use crate::outputs::{self, OutputPicker};
use crate::shared::{
    MixerDevice, PACKAGE_ID, apply_device_push, card, column, fit_font_size, flatten, icon_button,
    label, row, sync_default_device, value, volume_from_payload, volume_slider, volume_text,
};

/// 音量與多輸出裝置混音器小工具。
#[derive(Debug)]
pub struct VolumeMixerMode {
    volume_pct: Option<u8>,
    muted: bool,
    devices: Vec<MixerDevice>,
    /// 宿主明確回報目前沒有任何輸出裝置
    no_devices: bool,
    wait: DataWait,
    selected_idx: usize,
    volume_step: u8,
    outputs: OutputPicker,
}

impl Default for VolumeMixerMode {
    fn default() -> Self {
        Self {
            volume_pct: None,
            muted: false,
            devices: Vec::new(),
            no_devices: false,
            wait: DataWait::default(),
            selected_idx: 0,
            volume_step: 5,
            outputs: OutputPicker::default(),
        }
    }
}

impl VolumeMixerMode {
    /// 關閉卡片內的裝置清單。
    pub fn close_outputs(&mut self) {
        self.outputs.close();
    }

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
    /// 選取一律跟隨 Windows 預設裝置：在卡片上改用別的裝置就是改變預設裝置，
    /// 「選取≡預設」是唯一的不變量（見 `active_output`）。
    fn parse_devices_state(&mut self, raw: &str) {
        let (raw, failed) = outputs::split_failed(raw);
        let mut live = self.volume_pct.map(|pct| (pct, self.muted));
        apply_device_push(&mut self.devices, raw, &mut live);
        self.no_devices = raw.trim().is_empty();
        self.selected_idx = self.devices.iter().position(|d| d.is_default).unwrap_or(0);
        self.volume_pct = live.map(|(pct, _)| pct);
        if let Some((_, muted)) = live {
            self.muted = muted;
        }
        self.outputs.on_devices(&self.devices, failed);
    }

    /// 卡片上調整過的是預設裝置時，主音量跟著更新，之後重推的舊清單才不會把它改回去。
    fn follow_default_device(&mut self) {
        if let Some(dev) = self.devices.iter().find(|d| d.is_default) {
            self.volume_pct = Some(dev.volume_pct);
            self.muted = dev.muted;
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
                self.follow_default_device();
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
                self.follow_default_device();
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
        let Some(pct) = volume_from_payload(payload) else {
            return false;
        };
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
            self.follow_default_device();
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

impl Widget for VolumeMixerMode {
    fn id(&self) -> &'static str {
        PACKAGE_ID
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
                sync_default_device(&mut self.devices, audio.volume_pct, audio.muted);
                changed = true;
            }
        }
        // 開機時間屬於系統資訊，不在音量卡面上顯示，因此不因它重繪
        let has_data = self.volume_pct.is_some() || self.no_devices || !self.devices.is_empty();
        let notice = self.outputs.tick(batch.timestamp_ms);
        self.wait.observe(batch.timestamp_ms, has_data) || changed || notice
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        if let Some(changed) = self.outputs.on_action(action_id, &mut self.devices) {
            self.selected_idx = self.devices.iter().position(|d| d.is_default).unwrap_or(0);
            self.follow_default_device();
            return changed;
        }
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

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = flatten(&self.on_render(ctx));
        outputs::name_buttons(&mut flat, &self.devices);
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        if self.outputs.is_open(&self.devices) {
            return self.outputs.render(ctx, &self.devices);
        }
        let width = ctx.width_dip - 2.0 * CARD_PADDING_DIP;
        match ctx.size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => self.render_small(width),
            WidgetSize::Medium4x2 => self.render_medium(width),
            WidgetSize::Large4x4 => self.render_large(width),
            WidgetSize::XLarge6x4 => self.render_xlarge(width),
        }
    }
}

/// 靜音鍵圖示反映目前狀態：未靜音為喇叭、已靜音為喇叭加斜線。
const fn mute_state_icon(muted: bool) -> &'static str {
    if muted { "speaker_mute" } else { "speaker" }
}

/// 目前作用中輸出（Windows 預設裝置，或沒有裝置清單時的系統主輸出）的顯示狀態。
struct ActiveOutput {
    name: String,
    volume_pct: Option<u8>,
    muted: bool,
}

impl ActiveOutput {
    /// 大數字：百分比或「靜音」；沒有資料時留空，不以 0 或符號代替。
    fn value_text(&self) -> String {
        self.volume_pct
            .map_or_else(String::new, |pct| volume_text(pct, self.muted))
    }

    fn slider(&self) -> UiNode {
        volume_slider(self.volume_pct, self.muted)
    }

    /// 裝置名稱：主色；沒有資料時為次要色的說明。依寬度縮小字級，過長時由排版引擎省略。
    fn name_node(&self, width: f32, sizes: &[f32]) -> UiNode {
        label(
            &self.name,
            fit_font_size(&self.name, width, sizes),
            500,
            if self.volume_pct.is_some() {
                SemanticColor::Primary
            } else {
                SemanticColor::Secondary
            },
        )
    }
}

impl VolumeMixerMode {
    fn active_output(&self) -> ActiveOutput {
        if let Some(dev) = self.selected_device() {
            return ActiveOutput {
                name: dev.name.clone(),
                volume_pct: Some(dev.volume_pct),
                muted: dev.muted,
            };
        }
        let name = match self.volume_pct {
            Some(_) => "主輸出",
            None if self.no_devices => "沒有輸出裝置",
            None => self.wait.label(),
        };
        ActiveOutput {
            name: name.to_string(),
            volume_pct: self.volume_pct,
            muted: self.muted,
        }
    }

    /// 2×2 與 4×2 的裝置名稱：有其他裝置可選時是打開清單的按鈕，否則只是文字。
    fn device_name(&self, out: &ActiveOutput, width: f32) -> UiNode {
        if self.devices.len() > 1 {
            outputs::name_button(&out.name, width, NAME_KEY_DIP)
        } else {
            out.name_node(width, &[13.0, 12.0])
        }
    }

    fn title() -> UiNode {
        label("音量", 13.0, 600, SemanticColor::Secondary)
    }

    /// 音量大數字（卡片焦點）。
    fn hero(out: &ActiveOutput, size: f32) -> UiNode {
        value(out.value_text(), size, 500, SemanticColor::Primary)
    }

    /// 「− / 靜音 / +」；`mute` 為 `None` 時只有加減鍵（靜音鍵在裝置列上）。
    /// 每顆等寬並佔滿所在橫列。
    fn volume_keys(mute: Option<&ActiveOutput>) -> Vec<UiNode> {
        // 沒有可調的輸出：三顆鍵變淡且不能按
        let enabled = mute.is_none_or(|out| out.volume_pct.is_some());
        let key = |action: &str, icon: &str| {
            if enabled {
                icon_button(action, icon).with_flex_share(1.0)
            } else {
                icon_button(action, &format!("{icon}:disabled")).with_flex_share(1.0)
            }
        };
        let mut keys = vec![key("vol_down", "vol_down")];
        if let Some(out) = mute {
            keys.push(key("toggle_mute", mute_state_icon(out.muted)));
        }
        keys.push(key("vol_up", "vol_up"));
        keys
    }

    /// 2×2：裝置名稱、大數字、滑桿與「− / 靜音 / +」。
    fn render_small(&self, width: f32) -> UiNode {
        let out = self.active_output();
        card(
            0.0,
            vec![
                self.device_name(&out, width),
                UiNode::Spacer,
                Self::hero(&out, 32.0),
                out.slider(),
                UiNode::Spacer,
                row(8.0, Self::volume_keys(Some(&out))),
            ],
        )
    }

    /// 4×2：標題與裝置名稱貼頂，大數字、按鍵與全寬滑桿貼底。
    fn render_medium(&self, width: f32) -> UiNode {
        let out = self.active_output();
        // 「靜音」兩字的行高比數字高，縮小一級滑桿才不會超出下緣內距
        let hero_size = if out.muted { 36.0 } else { 40.0 };
        // 名稱是按鈕時和標題同一列，下方的大數字與滑桿位置不變
        let header = if self.devices.len() > 1 {
            row(
                8.0,
                vec![
                    Self::title(),
                    UiNode::Spacer,
                    self.device_name(&out, width - TITLE_WIDTH),
                ],
            )
        } else {
            column(2.0, vec![Self::title(), self.device_name(&out, width)])
        };
        card(
            2.0,
            vec![
                header,
                UiNode::Spacer,
                row(
                    0.0,
                    vec![
                        Self::hero(&out, hero_size),
                        UiNode::Spacer,
                        row(8.0, Self::volume_keys(Some(&out))).with_width(KEYS_WIDTH),
                    ],
                ),
                out.slider(),
            ],
        )
    }

    /// 4×4：上半部為主音量（大數字、按鍵、全寬滑桿），下半部為輸出裝置清單。
    /// 只有一台裝置時沒有清單，主音量置中。
    fn render_large(&self, width: f32) -> UiNode {
        let out = self.active_output();
        if self.devices.len() <= 1 {
            return card(
                8.0,
                vec![
                    Self::title(),
                    out.name_node(width, &[15.0, 13.0, 12.0]),
                    UiNode::Spacer,
                    Self::hero(&out, 72.0),
                    out.slider(),
                    UiNode::Spacer,
                    row(10.0, Self::volume_keys(Some(&out))),
                ],
            );
        }
        card(
            2.0,
            vec![
                Self::title(),
                row(
                    0.0,
                    vec![
                        Self::hero(&out, 40.0),
                        UiNode::Spacer,
                        row(8.0, Self::volume_keys(None)).with_width(STEP_KEYS_WIDTH),
                    ],
                ),
                out.slider(),
                UiNode::Spacer,
                self.device_list(
                    LARGE_DEVICE_ROWS,
                    width,
                    if self.devices.len() > 3 { 5.0 } else { 10.0 },
                ),
            ],
        )
    }

    /// 6×4：左欄為主音量，右欄為輸出裝置清單；只有一台裝置時主音量用滿整張卡片。
    fn render_xlarge(&self, width: f32) -> UiNode {
        let out = self.active_output();
        if self.devices.len() <= 1 {
            return card(
                8.0,
                vec![
                    Self::title(),
                    out.name_node(width, &[15.0, 13.0]),
                    UiNode::Spacer,
                    Self::hero(&out, 88.0),
                    out.slider(),
                    UiNode::Spacer,
                    row(10.0, Self::volume_keys(Some(&out))),
                ],
            );
        }
        let list_width = width - WIDE_MASTER_WIDTH - 2.0 * WIDE_COLUMN_GAP - 1.0;
        let gap = match self.devices.len() {
            0..=3 => 22.0,
            4 => 16.0,
            _ => 10.0,
        };
        UiNode::HStack {
            gap: WIDE_COLUMN_GAP,
            padding: CARD_PADDING_DIP,
            children: vec![
                column(
                    8.0,
                    vec![
                        Self::title(),
                        UiNode::Spacer,
                        Self::hero(&out, 64.0),
                        out.slider(),
                        UiNode::Spacer,
                        row(10.0, Self::volume_keys(None)),
                    ],
                )
                .with_width(WIDE_MASTER_WIDTH),
                UiNode::v_divider(),
                column(
                    0.0,
                    vec![self.device_list(WIDE_DEVICE_ROWS, list_width, gap)],
                )
                .with_width(list_width),
            ],
        }
    }

    /// 「輸出裝置」小標與裝置列；超過 `max_rows` 台時最後一列是「其他 N 台」，打開完整的清單。
    fn device_list(&self, max_rows: usize, width: f32, gap: f32) -> UiNode {
        let overflow = self.devices.len() > max_rows;
        let shown = outputs::shown_devices(&self.devices, max_rows - usize::from(overflow));
        let mut rows: Vec<UiNode> = shown
            .iter()
            .filter_map(|&idx| Some(Self::device_row(idx, self.devices.get(idx)?, width)))
            .collect();
        if overflow {
            rows.push(
                UiNode::Button {
                    action_id: outputs::OPEN.to_string(),
                    label: format!("其他 {} 台裝置", self.devices.len() - shown.len()),
                    icon: Some("more".to_string()),
                }
                .with_size_hint(outputs::TALL_ROW_DIP)
                .with_width(width - MUTE_KEY_WIDTH - ROW_GAP),
            );
        }
        column(10.0, vec![self.outputs.title(), column(gap, rows)])
    }

    /// 單一裝置列：整顆按鈕改用這個裝置，旁邊是它自己的靜音鍵。
    fn device_row(idx: usize, dev: &MixerDevice, width: f32) -> UiNode {
        row(
            ROW_GAP,
            vec![
                outputs::device_button(
                    dev,
                    width - MUTE_KEY_WIDTH - ROW_GAP,
                    outputs::TALL_ROW_DIP,
                    true,
                ),
                icon_button(
                    format!("toggle_mute:{idx}"),
                    &format!("{}:plain", mute_state_icon(dev.muted)),
                )
                .with_width(MUTE_KEY_WIDTH),
            ],
        )
    }
}

/// 4×2 標題「音量」與間距的寬度 (DIP)。
const TITLE_WIDTH: f32 = 48.0;
/// 2×2 與 4×2 裝置名稱按鈕的高度 (DIP)。
const NAME_KEY_DIP: f32 = 24.0;
/// 4×2「− / 靜音 / +」整組寬度 (DIP)。
const KEYS_WIDTH: f32 = 160.0;
/// 4×4「− / +」整組寬度 (DIP)。
const STEP_KEYS_WIDTH: f32 = 112.0;
/// 4×4 最多列出的裝置數。
const LARGE_DEVICE_ROWS: usize = 4;
/// 6×4 最多列出的裝置數。
const WIDE_DEVICE_ROWS: usize = 6;
/// 6×4 左欄主音量寬度 (DIP)。
const WIDE_MASTER_WIDTH: f32 = 184.0;
/// 6×4 欄距 (DIP)。
const WIDE_COLUMN_GAP: f32 = 20.0;
/// 裝置列靜音鍵寬度 (DIP)。
const MUTE_KEY_WIDTH: f32 = 40.0;
/// 裝置列內容與靜音鍵的間距 (DIP)。
const ROW_GAP: f32 = 8.0;

#[cfg(test)]
mod tests;
