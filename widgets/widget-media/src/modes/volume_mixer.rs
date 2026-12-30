//! 混音器模式（`volume-mixer`）：主音量與多輸出裝置（Apple 控制中心風格）。
//!
//! 嚴格受 `manifest.toml` 權限控管：讀取 `audio.volume`（開機時間屬於系統資訊，不在音量卡面上顯示），
//! 並透過授權 `open_uri` 派發白名單內部音訊控制動作（拖曳音量條直接設定主音量、
//! 調整特定輸出裝置音量、靜音切換、鎖定螢幕、工作管理員）。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    DataWait, FlatUiNode, FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget,
    WidgetSize, host_open_uri,
};

use crate::outputs::{self, OutputPicker};
use crate::panel::{ROW_DIP, preset_payload, presets};
use crate::shared::{
    MixerDevice, PACKAGE_ID, apply_device_push, card, column, fit_font_size, flatten, icon_button,
    label, row, sync_default_device, value, volume_color, volume_from_payload, volume_slider,
};

mod compact;
mod large;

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
        if let Some(payload) = preset_payload(action_id) {
            return self.set_volume_from_payload(Some(&payload));
        }
        let step = i8::try_from(self.volume_step.clamp(2, 20)).unwrap_or(5);
        // vol_down:<idx> / vol_up:<idx>：指定裝置的音量調整（4×4 與 6×4 的裝置清單）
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
        // 1×2 與 2×1 放不下清單
        if self.outputs.is_open(&self.devices) && !ctx.size.is_slim() {
            let above = (ctx.height_dip > 200.0).then(|| {
                let out = self.active_output();
                let items = vec![Self::title(), Self::hero(&out), out.slider()];
                (column(2.0, items), MASTER_DIP)
            });
            let below =
                large::has_presets(ctx.size, self.devices.len()).then(|| (presets(), ROW_DIP));
            return self.outputs.render(ctx, &self.devices, above, below);
        }
        let out = self.active_output();
        if out.volume_pct.is_none() {
            return self.render_empty(&out, ctx.size);
        }
        let width = ctx.width_dip - 2.0 * ctx.size.card_padding();
        match ctx.size {
            WidgetSize::Narrow1x2 => self.render_narrow(width),
            WidgetSize::Short2x1 => self.render_short(),
            WidgetSize::Small2x2 => self.render_small(width),
            WidgetSize::Tall2x4 => self.render_tall(width),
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
    /// 大數字：百分比（靜音時是原本的音量）；沒有資料時留空，不以 0 或符號代替。
    fn value_text(&self) -> String {
        self.volume_pct
            .map_or_else(String::new, |pct| format!("{pct}%"))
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

    /// 音量大數字（卡片焦點）；靜音時淡一階，旁邊的喇叭鍵畫上斜線。
    fn hero(out: &ActiveOutput) -> UiNode {
        value(out.value_text(), HERO_DIP, 500, volume_color(out.muted))
    }

    /// 「− / 靜音 / +」；`mute` 為 `false` 時只有加減鍵（靜音鍵在裝置列上）。
    /// 每顆等寬並佔滿所在橫列。
    fn volume_keys(out: &ActiveOutput, mute: bool) -> Vec<UiNode> {
        let key = |action: &str, icon: &str| icon_button(action, icon).with_flex_share(1.0);
        let mut keys = vec![key("vol_down", "vol_down")];
        if mute {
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
                Self::hero(&out),
                out.slider(),
                UiNode::Spacer,
                row(8.0, Self::volume_keys(&out, true)),
            ],
        )
    }

    /// 4×2：標題與裝置名稱貼頂，大數字、按鍵與全寬滑桿貼底。
    fn render_medium(&self, width: f32) -> UiNode {
        let out = self.active_output();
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
                        Self::hero(&out),
                        UiNode::Spacer,
                        row(8.0, Self::volume_keys(&out, true)).with_width(KEYS_WIDTH),
                    ],
                ),
                out.slider(),
            ],
        )
    }
}

/// 音量大數字 (DIP)：各尺寸相同，不隨卡片放大。
const HERO_DIP: f32 = 34.0;
/// 主音量區塊（標題、大數字、滑桿）的高度 (DIP)。
const MASTER_DIP: f32 = 94.0;
/// 4×2 標題「音量」與間距的寬度 (DIP)。
const TITLE_WIDTH: f32 = 48.0;
/// 2×2 與 4×2 裝置名稱按鈕的高度 (DIP)。
const NAME_KEY_DIP: f32 = 24.0;
/// 4×2「− / 靜音 / +」整組寬度 (DIP)。
const KEYS_WIDTH: f32 = 160.0;
#[cfg(test)]
mod tests;
