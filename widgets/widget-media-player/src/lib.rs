//! 官方內建小工具：媒體正在播放（Apple Music 風格 + Windows 11 原生 SMTC）。
//!
//! 透過 `media.now_playing` 與 `audio.volume` 權限接收 Windows 11 SMTC 播放會話與主音量快照，
//! 並經由授權之 `deskkit-action://media/{prev,play-pause,next}` 與音訊指令控制播放。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    AlignMode, FlatNodeKind, FlatUiNode, FrameContext, MaskedTelemetryBatch, MediaSnapshot,
    SemanticColor, UiNode, Widget, WidgetSize, host_open_uri,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlayerStyle {
    Classic,
    Minimal,
    Studio,
}

/// 音訊輸出裝置條目（宿主經 `audio_devices_state` 設定項注入）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct MixerDevice {
    id: String,
    name: String,
    volume_pct: u8,
    muted: bool,
    is_default: bool,
}

/// 媒體正在播放小工具（支援 2×2 / 4×2 / 4×4 / 6×4）。
#[derive(Debug)]
pub struct MediaPlayerWidget {
    media: Option<MediaSnapshot>,
    volume_pct: u8,
    muted: bool,
    style: PlayerStyle,
    show_source_app: bool,
    show_timeline: bool,
    devices: Vec<MixerDevice>,
}

impl Default for MediaPlayerWidget {
    fn default() -> Self {
        Self {
            media: None,
            volume_pct: 65,
            muted: false,
            style: PlayerStyle::Classic,
            show_source_app: true,
            show_timeline: true,
            devices: Vec::new(),
        }
    }
}

impl MediaPlayerWidget {
    /// 格式化 `mm:ss` 時間文字。
    #[must_use]
    pub fn format_mm_ss(secs: u32) -> String {
        let mins = secs / 60;
        let rem = secs % 60;
        format!("{mins:02}:{rem:02}")
    }

    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "display_style" => {
                        self.style = match val {
                            "minimal" => PlayerStyle::Minimal,
                            "studio" => PlayerStyle::Studio,
                            _ => PlayerStyle::Classic,
                        };
                    }
                    "show_source_app" => {
                        self.show_source_app = val == "true" || val == "1";
                    }
                    "show_timeline" => {
                        self.show_timeline = val == "true" || val == "1";
                    }
                    "audio_devices_state" => {
                        self.parse_devices_state(val);
                    }
                    _ => {}
                }
            }
        }
    }

    fn track_title(&self) -> &str {
        self.media
            .as_ref()
            .map(|m| m.title.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("未在播放")
    }

    /// 演出者（＋專輯）單行文字；無資料時回傳空字串（不以說明文字填補）。
    fn track_artist(&self, with_album: bool) -> String {
        match &self.media {
            Some(m) if !m.artist.is_empty() && !m.album.is_empty() && with_album => {
                format!("{} · {}", m.artist, m.album)
            }
            Some(m) if !m.artist.is_empty() => m.artist.clone(),
            Some(m) if !m.album.is_empty() => m.album.clone(),
            _ => String::new(),
        }
    }

    /// 來源播放器名稱（未開啟顯示或無會話時為空）。
    fn source_name(&self) -> &str {
        if !self.show_source_app {
            return "";
        }
        self.media.as_ref().map_or("", |m| m.source_app.as_str())
    }

    fn is_playing(&self) -> bool {
        self.media.as_ref().is_some_and(|m| m.is_playing)
    }

    fn progress_ratio(&self) -> f32 {
        match &self.media {
            Some(m) if m.duration_secs > 0 => {
                #[allow(clippy::cast_precision_loss)]
                let ratio = m.position_secs as f32 / m.duration_secs as f32;
                ratio.clamp(0.0, 1.0)
            }
            _ => 0.0,
        }
    }

    /// 進度條下方左右兩端的「已播 / 總長」文字。
    fn timeline_ends(&self) -> (String, String) {
        match &self.media {
            Some(m) if m.duration_secs > 0 => (
                Self::format_mm_ss(m.position_secs),
                Self::format_mm_ss(m.duration_secs),
            ),
            Some(m) if m.is_playing => ("LIVE".to_string(), String::new()),
            _ => ("--:--".to_string(), "--:--".to_string()),
        }
    }

    fn timeline_visible(&self) -> bool {
        self.show_timeline && self.style != PlayerStyle::Minimal
    }

    fn icon_button(action: &str, icon: &str) -> UiNode {
        UiNode::Button {
            action_id: action.to_string(),
            label: String::new(),
            icon: Some(icon.to_string()),
        }
    }

    /// 4×2 標頭的封面佔位：[`MEDIUM_COVER_DIP`] 見方的圓角色塊 + 音符圖示（目前無專輯圖片來源）。
    fn medium_cover() -> UiNode {
        UiNode::Image {
            asset_id: format!("icon:music@{MEDIUM_COVER_DIP}"),
            corner_radius: MEDIUM_COVER_RADIUS_DIP,
        }
    }

    /// 放大為主視覺的封面佔位（`@<邊長>` 指定顯示尺寸，DIP）。
    fn hero_cover(side: u16) -> UiNode {
        UiNode::Image {
            asset_id: format!("icon:music@{side}"),
            // 小封面約 12 DIP（與 4×2 相同）、大封面最多 20 DIP，圓角比例接近 Apple 專輯封面
            corner_radius: (f32::from(side) * 0.21).clamp(10.0, 20.0),
        }
    }

    /// 來源播放器與播放狀態（例：`Spotify · 正在播放`）；兩者皆無時為空字串。
    fn source_line(&self) -> String {
        let status = if self.is_playing() {
            "正在播放"
        } else if self.media.is_some() {
            "已暫停"
        } else {
            ""
        };
        let source = self.source_name();
        match (source.is_empty(), status.is_empty()) {
            (false, false) => format!("{source} · {status}"),
            (false, true) => source.to_string(),
            (true, _) => status.to_string(),
        }
    }

    /// 音量純顯示：圖示 + 百分比文字（不畫音量條，避免與播放進度條爭主次；
    /// 卡面常駐按鈕只留三顆傳輸控制，音量調整動作仍由 `on_action` 提供）。
    fn volume_caption(&self, size: f32) -> UiNode {
        UiNode::caption(
            format!("{} {}", self.volume_icon(), self.volume_text()),
            size,
            true,
        )
    }

    fn title_node(&self, size: f32) -> UiNode {
        UiNode::Text {
            content: self.track_title().to_string(),
            size,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 純進度條（不帶標籤與數值文字）。
    fn progress_bar(&self) -> UiNode {
        UiNode::ProgressBar {
            label: String::new(),
            ratio: self.progress_ratio(),
            value_text: String::new(),
            color: SemanticColor::Accent,
        }
    }

    /// 進度區：純進度條，其下左右兩端小字為已播 / 總長。
    fn timeline_nodes(&self) -> [UiNode; 2] {
        let (elapsed, total) = self.timeline_ends();
        [
            self.progress_bar(),
            UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: vec![
                    UiNode::caption(elapsed, 11.0, true),
                    UiNode::Spacer,
                    UiNode::caption(total, 11.0, true),
                ],
            },
        ]
    }

    /// 上一首／播放暫停／下一首；播放暫停為主要動作（`:primary` 強調色實心膠囊），
    /// 上一首／下一首如 Apple「播放中」只有圖示、無底色（`:plain`，懸停才淡淡浮現）。
    fn transport_buttons(&self) -> [UiNode; 3] {
        let play_icon = if self.is_playing() {
            "pause:primary"
        } else {
            "play:primary"
        };
        [
            Self::icon_button("prev", "prev:plain"),
            Self::icon_button("play_pause", play_icon),
            Self::icon_button("next", "next:plain"),
        ]
    }

    /// 傳輸控制列：一律採純圖示按鈕（Apple「播放中」慣例；只有播放鍵有底色）。
    fn transport_row(&self, centered: bool) -> UiNode {
        let controls = self.transport_buttons();
        UiNode::HStack {
            gap: if centered { 12.0 } else { 6.0 },
            padding: 0.0,
            children: if centered {
                let mut row = Vec::with_capacity(5);
                row.push(UiNode::Spacer);
                row.extend(controls);
                row.push(UiNode::Spacer);
                row
            } else {
                controls.into()
            },
        }
    }

    /// 有主次的傳輸控制列（4×4 / 6×4）：播放／暫停為主鍵（標準膠囊），
    /// 上一首／下一首收窄為 [`SIDE_KEY_DIP`] 寬的無底色圖示鍵（懸停時才淡淡浮現底色），
    /// 三鍵在列內水平置中，副鍵與主鍵相距 [`transport_gap`]（約 24 DIP）、左右對稱。
    ///
    /// 按鈕節點無法自訂寬度，因此把副鍵各包進單欄格線（格線在橫列中只取用剩餘寬度的份額），
    /// 列為 `[間隔, 副鍵, 主鍵, 副鍵, 間隔]`；兩端間隔與副鍵格線的伸展比例由
    /// [`MediaPlayerWidget::tune_transport_flat`] 依可用寬度設定，讓副鍵恰為 [`SIDE_KEY_DIP`] 寬。
    fn ranked_transport_row(&self, avail_dip: f32) -> UiNode {
        let [prev, play, next] = self.transport_buttons();
        let side_key = |button: UiNode| UiNode::Grid {
            columns: 1,
            gap: 0.0,
            padding: 0.0,
            children: vec![button],
        };
        UiNode::HStack {
            gap: transport_gap(avail_dip),
            padding: 0.0,
            children: vec![
                UiNode::Spacer,
                side_key(prev),
                play,
                side_key(next),
                UiNode::Spacer,
            ],
        }
    }

    /// 4×4 / 6×4：設定置中傳輸列兩端間隔與副鍵格線的伸展比例。
    ///
    /// 間隔與格線在橫列中皆自零寬起依伸展比例分配剩餘寬度；比例取
    /// 「副鍵寬 : 單側留白寬」，副鍵即恰為 [`SIDE_KEY_DIP`] 寬，三鍵整組置中。
    /// 宿主把小於 1 的伸展比例視為 1，因此較小的一方固定為 1、另一方放大。
    fn tune_transport_flat(flat: &mut [FlatUiNode], avail_dip: f32) {
        let Some(row) = flat
            .iter()
            .find(|n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "prev"))
            .and_then(|n| n.parent)
            .and_then(|grid| flat.iter().find(|n| n.id == grid))
            .and_then(|grid| grid.parent)
        else {
            return;
        };
        let gap = transport_gap(avail_dip);
        let edge = ((avail_dip - MAIN_KEY_DIP - 2.0 * SIDE_KEY_DIP - 4.0 * gap) / 2.0).max(0.5);
        let (spacer_grow, key_grow) = if edge >= SIDE_KEY_DIP {
            (edge / SIDE_KEY_DIP, 1.0)
        } else {
            (1.0, SIDE_KEY_DIP / edge)
        };
        for node in flat.iter_mut().filter(|n| n.parent == Some(row)) {
            match node.kind {
                FlatNodeKind::Spacer => node.style.flex_grow = spacer_grow,
                FlatNodeKind::Grid { .. } => node.style.flex_grow = key_grow,
                _ => {}
            }
        }
    }

    /// 音量圖示（行內圖示文字，依靜音狀態切換）。
    const fn volume_icon(&self) -> &'static str {
        if self.muted {
            "[speaker_mute]"
        } else {
            "[speaker]"
        }
    }

    fn volume_text(&self) -> String {
        if self.muted {
            "靜音".to_string()
        } else {
            format!("{}%", self.volume_pct)
        }
    }

    /// 音量鈕／音量條圖示：靜音時顯示划線喇叭。
    fn volume_button_icon(&self) -> &'static str {
        if self.muted {
            "speaker_mute"
        } else {
            "speaker"
        }
    }

    /// 錄音室混音的全寬音量拖曳條：單欄格線包住 `volume_set` 按鈕，
    /// 宿主以該 Button 的用戶端矩形收集拖曳取樣（見 manifest 的 `drag = true`）。
    fn studio_volume_bar(&self) -> UiNode {
        UiNode::Grid {
            columns: 1,
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Button {
                action_id: "volume_set".to_string(),
                label: self.volume_text(),
                icon: Some(self.volume_button_icon().to_string()),
            }],
        }
    }

    /// 輸出裝置列：每列一個 `set_device:{idx}` 按鈕，點擊設為系統預設輸出。
    fn device_rows(&self) -> Vec<UiNode> {
        self.devices
            .iter()
            .take(DEVICE_ROW_MAX)
            .enumerate()
            .map(|(idx, dev)| Self::device_row(idx, dev))
            .collect()
    }

    /// 單一輸出裝置列：名稱＋音量（靜音顯示「靜音」）＋預設／靜音圖示。
    fn device_row(idx: usize, dev: &MixerDevice) -> UiNode {
        let name = dev.name.as_str();
        let pct = dev.volume_pct;
        let label = if dev.muted {
            format!("{name} 靜音")
        } else {
            format!("{name} {pct}%")
        };
        let icon = if dev.is_default {
            "check"
        } else if dev.muted {
            "speaker_mute"
        } else {
            "speaker"
        };
        UiNode::Grid {
            columns: 1,
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Button {
                action_id: format!("set_device:{idx}"),
                label,
                icon: Some(icon.to_string()),
            }],
        }
    }

    /// 解析 `audio_devices_state` 注入項：`{id}|{名稱}|{音量}|{靜音}|{預設}` 以分號分隔。
    /// 空推送＝裝置全部移除；非空推送但全部條目無效＝保留舊清單（避免閃爍）。
    fn parse_devices_state(&mut self, raw: &str) {
        let parsed: Vec<MixerDevice> = raw
            .split(';')
            .filter_map(|entry| {
                let mut parts = entry.split('|');
                let id = parts.next()?.trim().to_string();
                let name = clean_device_name(parts.next()?);
                let volume_pct = parts.next()?.trim().parse::<u8>().ok()?.min(100);
                let muted = parts.next()?.trim() == "1";
                let is_default = parts.next().is_some_and(|s| s.trim() == "1");
                if id.is_empty() || name.is_empty() {
                    return None;
                }
                Some(MixerDevice {
                    id,
                    name,
                    volume_pct,
                    muted,
                    is_default,
                })
            })
            .collect();
        if raw.is_empty() {
            self.devices.clear();
        }
        if !parsed.is_empty() {
            self.devices = parsed;
        }
    }

    /// 處理音量拖曳／點擊載荷：`pos:<rx>:<ry>`（rx／ry 為游標在 Button 矩形內的位置，0.0000–1.0000）。
    /// 水平條以 rx 為音量軸；同一個值可能在同一幀抵達最多三次（拖曳取樣、放開與純點擊），此處具冪等性。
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
        let changed = self.volume_pct != pct || (pct > 0 && self.muted);
        if !changed {
            return false;
        }
        self.volume_pct = pct;
        if pct > 0 {
            self.muted = false;
        }
        let _ = host_open_uri(&format!("deskkit-action://audio/set-volume?{pct}"));
        true
    }

    /// 2×2：封面（56 DIP）、曲名、演出者，傳輸控制貼底（共四層）。
    fn render_small(&self) -> UiNode {
        let mut items = vec![
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![Self::hero_cover(SMALL_COVER_DIP), UiNode::Spacer],
            },
            self.title_node(13.0),
        ];
        let artist = self.track_artist(false);
        if !artist.is_empty() {
            items.push(UiNode::caption(artist, 11.0, false));
        }
        items.push(UiNode::Spacer);
        items.push(self.transport_row(false));
        UiNode::VStack {
            gap: 2.0,
            padding: 16.0,
            children: items,
        }
    }

    /// 封面 + 曲名 / 演出者的標頭列；`trailing`（來源名稱）放在曲名同一行的右端，
    /// 與曲名底緣對齊、右緣貼齊卡片內距（與進度條、總長同一條右緣）。
    ///
    /// 曲名行與文字欄的伸展、底緣對齊由 [`MediaPlayerWidget::tune_medium_flat`] 設定。
    fn header_row(&self, title_size: f32, trailing: Option<UiNode>) -> UiNode {
        let mut title_line = vec![self.title_node(title_size)];
        if let Some(node) = trailing {
            title_line.push(UiNode::Spacer);
            title_line.push(node);
        }
        let mut text_col = vec![UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: title_line,
        }];
        let artist = self.track_artist(true);
        if !artist.is_empty() {
            text_col.push(UiNode::caption(artist, 12.0, false));
        }
        UiNode::HStack {
            gap: 10.0,
            padding: 0.0,
            children: vec![
                Self::medium_cover(),
                UiNode::VStack {
                    gap: 1.0,
                    padding: 0.0,
                    children: text_col,
                },
            ],
        }
    }

    /// 4×2：標頭文字欄伸展到卡片右側內距（來源名稱才能靠右），曲名行底緣對齊
    /// （曲名與較小字級的來源名稱底緣一致，視覺上落在同一基線）。
    fn tune_medium_flat(flat: &mut [FlatUiNode]) {
        let Some(header) = flat
            .iter()
            .find(|n| matches!(&n.kind, FlatNodeKind::Image { .. }))
            .and_then(|n| n.parent)
        else {
            return;
        };
        let text_col = flat
            .iter()
            .find(|n| n.parent == Some(header) && matches!(n.kind, FlatNodeKind::VStack))
            .map(|n| n.id);
        let Some(text_col) = text_col else {
            return;
        };
        for node in flat.iter_mut() {
            if node.id == text_col {
                node.style.flex_grow = 1.0;
            } else if node.parent == Some(text_col) && matches!(node.kind, FlatNodeKind::HStack) {
                node.style.align = AlignMode::End;
            }
        }
    }

    /// 4×2：56 DIP 封面與曲目資訊並排在上，進度條與控制列貼底。
    ///
    /// 封面放大後卡高放不下獨立的時間列：已播 / 總長改收在控制列兩端（與進度條兩端對齊），
    /// 傳輸鍵維持置中。
    fn render_medium(&self) -> UiNode {
        let source = self.source_name();
        let trailing = (!source.is_empty()).then(|| UiNode::caption(source, 11.0, false));
        let mut items = vec![self.header_row(15.0, trailing), UiNode::Spacer];
        let timeline = self.timeline_visible();
        if timeline {
            items.push(self.progress_bar());
        }
        let (elapsed, total) = self.timeline_ends();
        if self.style == PlayerStyle::Studio {
            // 錄音室混音：傳輸控制靠左，右側為全寬音量拖曳條（水平軸即音量）
            let mut row: Vec<UiNode> = self.transport_buttons().into();
            row.push(self.studio_volume_bar());
            items.push(UiNode::HStack {
                gap: 6.0,
                padding: 0.0,
                children: row,
            });
        } else if timeline {
            let mut row = vec![UiNode::caption(elapsed, 11.0, true), UiNode::Spacer];
            row.extend(self.transport_buttons());
            row.push(UiNode::Spacer);
            row.push(UiNode::caption(total, 11.0, true));
            items.push(UiNode::HStack {
                gap: 12.0,
                padding: 0.0,
                children: row,
            });
        } else {
            items.push(self.transport_row(true));
        }
        UiNode::VStack {
            gap: if self.style == PlayerStyle::Studio {
                2.0
            } else {
                4.0
            },
            padding: 16.0,
            children: items,
        }
    }

    /// 4×4 底部置中的單行：「來源 · 播放狀態 · 音量」（例：`Spotify · 正在播放 · [speaker] 65%`，喇叭為向量圖示），
    /// 與上方置中的曲名、演出者對齊方式一致。
    ///
    /// 行內圖示只能放在文字開頭，音量另成一個文字節點；分隔點為獨立的 11 DIP 次要色節點，
    /// 兩側以 4 DIP 列距排出「 · 」間距；整組由兩端的彈性間隔水平置中。
    fn large_footer(&self) -> UiNode {
        let source = self.source_line();
        let mut children = vec![UiNode::Spacer];
        if !source.is_empty() {
            children.push(UiNode::caption(source, 11.0, false));
            children.push(UiNode::caption("·", 11.0, false));
        }
        children.push(self.volume_caption(11.0));
        children.push(UiNode::Spacer);
        UiNode::HStack {
            gap: 4.0,
            padding: 0.0,
            children,
        }
    }

    /// 4×4：封面置中在上作為主視覺，其下曲目資訊置中、進度與傳輸控制（播放鍵為主鍵），
    /// 底部一行置中的來源、播放狀態與音量（見 [`Self::large_footer`]）；各組之間以彈性間隔均分剩餘高度。
    fn render_large(&self, width_dip: f32) -> UiNode {
        let mut items = vec![
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    UiNode::Spacer,
                    Self::hero_cover(LARGE_COVER_DIP),
                    UiNode::Spacer,
                ],
            },
            UiNode::Spacer,
            UiNode::Text {
                content: format!("[center]{}", self.track_title()),
                size: 20.0,
                weight: 600,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            },
        ];
        let artist = self.track_artist(true);
        if !artist.is_empty() {
            items.push(UiNode::caption(format!("[center]{artist}"), 13.0, false));
        }
        items.push(UiNode::Spacer);
        let studio = self.style == PlayerStyle::Studio;
        let has_devices = !self.devices.is_empty();
        if self.timeline_visible() {
            if has_devices {
                items.push(self.progress_bar());
            } else {
                items.extend(self.timeline_nodes());
            }
        }
        items.push(self.ranked_transport_row(width_dip - 2.0 * CARD_PADDING_DIP));
        if studio {
            items.push(self.studio_volume_bar());
        }
        if has_devices {
            items.extend(self.device_rows());
        }
        if !has_devices || !studio {
            items.push(self.large_footer());
        }
        UiNode::VStack {
            gap: if studio && has_devices { 4.0 } else { 6.0 },
            padding: CARD_PADDING_DIP,
            children: items,
        }
    }

    /// 6×4：左右兩欄等高、頂端同在 16 DIP 內距處，底部同貼卡片下緣內距。
    ///
    /// - 左欄：放大封面（宿主允許的最大邊長 240 DIP）靠頂，封面下方以彈性間隔撐到欄底，
    ///   欄底一行次要色的來源與播放狀態（例：`Spotify · 正在播放`）；
    /// - 右欄：「曲名、演出者、專輯」文字群與「進度條與時間、傳輸控制列」控制群緊貼成一組
    ///   （組間約 18 DIP），上下各一個彈性間隔讓整組在音量列以上垂直置中，空白平均分在上下；
    ///   傳輸控制列在右欄（與進度條同寬）水平置中；
    ///   欄底為音量（靠右，與左欄來源同一基線，兩欄合成一條頁尾列）。
    ///
    /// 橫列中的直欄寬度隨內容伸縮，因此右欄文字先依可用寬度（約 220 DIP）截短，
    /// 避免過長曲名把左欄壓窄而讓封面溢出欄位。
    fn render_xlarge(&self, width_dip: f32) -> UiNode {
        // 封面靠頂；其下空白由彈性間隔吸收，來源列落在欄底與右欄音量同一基線
        let left = vec![
            Self::hero_cover(WIDE_COVER_DIP),
            UiNode::Spacer,
            UiNode::caption(truncate_to_width(&self.source_line(), 18.0), 12.0, false),
        ];

        let mut text_group = vec![UiNode::Text {
            content: truncate_to_width(self.track_title(), 9.0),
            size: 22.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }];
        let (artist, album) = self
            .media
            .as_ref()
            .map_or(("", ""), |m| (m.artist.as_str(), m.album.as_str()));
        if !artist.is_empty() {
            text_group.push(UiNode::Text {
                content: truncate_to_width(artist, 13.5),
                size: 15.0,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            });
        }
        if !album.is_empty() {
            text_group.push(UiNode::caption(truncate_to_width(album, 16.0), 13.0, false));
        }
        let right_width = wide_right_width(width_dip);
        let mut controls = Vec::with_capacity(3);
        if self.timeline_visible() {
            controls.extend(self.timeline_nodes());
        }
        // 控制列與上方進度條同寬，三鍵在右欄水平置中
        controls.push(self.ranked_transport_row(right_width));
        let mut right = vec![
            UiNode::Spacer,
            hug_column(4.0, text_group),
            // 零高度的定寬支撐列：橫列中的直欄寬度隨內容伸縮（剩餘寬度由兩欄均分），
            // 以一段等於右欄應有寬度的欄距把右欄內容寬度撐滿，右欄才會恰為 `right_width`，
            // 傳輸控制列依此寬度計算的鍵寬與間距也才準確（左欄維持封面寬度）；
            // 它前後的欄距合成文字群與控制群之間的組間距
            UiNode::HStack {
                gap: right_width - 1.0,
                padding: 0.0,
                children: vec![UiNode::Spacer, UiNode::Spacer],
            },
            hug_column(6.0, controls),
        ];
        if !self.devices.is_empty() {
            right.push(UiNode::Spacer);
            right.extend(self.device_rows());
        }
        right.push(UiNode::Spacer);
        if self.style == PlayerStyle::Studio {
            right.push(self.studio_volume_bar());
        } else {
            right.push(UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: vec![UiNode::Spacer, self.volume_caption(12.0)],
            });
        }

        // 兩欄皆為直欄：引擎讓兩欄等高（撐滿卡片內距以內的高度）並頂端對齊
        UiNode::HStack {
            gap: WIDE_COLUMN_GAP_DIP,
            padding: CARD_PADDING_DIP,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: left,
                },
                UiNode::VStack {
                    gap: WIDE_GROUP_GAP_DIP / 2.0,
                    padding: 0.0,
                    children: right,
                },
            ],
        }
    }
}

/// 只佔內容高度的直欄：包在橫列內，不參與父直欄的剩餘空間分配。
fn hug_column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![UiNode::VStack {
            gap,
            padding: 0.0,
            children,
        }],
    }
}

/// 2×2 封面佔位邊長 (DIP)。
const SMALL_COVER_DIP: u16 = 56;

/// 4×2 標頭封面佔位邊長 (DIP)：與曲名、演出者兩行並排。
const MEDIUM_COVER_DIP: u16 = 56;

/// 4×2 標頭封面的圓角半徑 (DIP)。
const MEDIUM_COVER_RADIUS_DIP: f32 = 12.0;

/// 6×4 右欄文字群與控制群之間的組間距 (DIP)（由支撐列前後兩段欄距合成）。
const WIDE_GROUP_GAP_DIP: f32 = 18.0;

/// 6×4 左欄封面邊長 (DIP)：宿主圖片節點 `@<邊長>` 允許的上限。
const WIDE_COVER_DIP: u16 = 240;

/// 4×4 置中封面邊長 (DIP)：較原本 120 縮小約 15%，讓下方曲目資訊與控制列不擁擠。
const LARGE_COVER_DIP: u16 = 102;

/// 6×4 左右兩欄間距 (DIP)。
const WIDE_COLUMN_GAP_DIP: f32 = 20.0;

/// 卡片內距 (DIP)。
const CARD_PADDING_DIP: f32 = 16.0;

/// 純圖示主鍵（播放／暫停）的標準寬度 (DIP)。
const MAIN_KEY_DIP: f32 = 44.0;

/// 副鍵（上一首／下一首）寬度 (DIP)：與按鈕高度相同，呈小圓鍵。
const SIDE_KEY_DIP: f32 = 30.0;

/// 主鍵與兩側副鍵之間的目標間距 (DIP)。
const TRANSPORT_GAP_DIP: f32 = 24.0;

/// 輸出裝置列上限：4×4／6×4 在控制群與頁尾之外的剩餘空間最多容納兩列。
const DEVICE_ROW_MAX: usize = 2;

/// 置中傳輸列的鍵距：預設 [`TRANSPORT_GAP_DIP`]，列寬不足時縮小（最少 4 DIP）。
///
/// 排版引擎估算列的內容寬度時，三顆純圖示鍵各以 [`MAIN_KEY_DIP`] 計（副鍵收窄前的量測寬度），
/// 加上 4 段鍵距不可超過列寬：否則 6×4 右欄會被撐寬而把左欄封面擠出欄位（220 DIP 時取 22）。
fn transport_gap(avail_dip: f32) -> f32 {
    ((avail_dip - 3.0 * MAIN_KEY_DIP) / 4.0).clamp(4.0, TRANSPORT_GAP_DIP)
}

/// 6×4 右欄寬度 (DIP)：卡寬扣除兩側內距、左欄封面與欄距。
fn wide_right_width(width_dip: f32) -> f32 {
    width_dip - 2.0 * CARD_PADDING_DIP - f32::from(WIDE_COVER_DIP) - WIDE_COLUMN_GAP_DIP
}

/// 依估算字寬（全形字 1、半形字約 0.56）將文字截短至 `budget` 個全形字寬，超出時以「…」結尾。
fn truncate_to_width(text: &str, budget: f32) -> String {
    let width_of = |ch: char| if ch.is_ascii() { 0.56_f32 } else { 1.0_f32 };
    let total: f32 = text.chars().map(width_of).sum();
    if total <= budget {
        return text.to_string();
    }
    let mut used = 1.0_f32;
    let mut out = String::new();
    for ch in text.chars() {
        used += width_of(ch);
        if used > budget {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

/// 清理裝置名稱：移除 ® 家族與商標標記，並收合多餘空白。
fn clean_device_name(raw: &str) -> String {
    let mut name = raw.to_string();
    for mark in [
        "(R)", "(r)", "(TM)", "(tm)", "(Tm)", "(C)", "(c)", "®", "™", "©",
    ] {
        name = name.replace(mark, "");
    }
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Widget for MediaPlayerWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.media-player"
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
        if self.media != batch.media {
            self.media.clone_from(&batch.media);
            changed = true;
        }
        if let Some(ref audio) = batch.audio {
            if self.volume_pct != audio.volume_pct || self.muted != audio.muted {
                self.volume_pct = audio.volume_pct;
                self.muted = audio.muted;
                changed = true;
            }
        }
        changed
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "play_pause" => {
                // 沒有媒體時，翻轉不影響任何狀態；只有實際存在媒體才回報「畫面會變」
                let changed = if let Some(ref mut m) = self.media {
                    m.is_playing = !m.is_playing;
                    true
                } else {
                    false
                };
                let _ = host_open_uri("deskkit-action://media/play-pause");
                changed
            }
            "prev" => {
                // 曲目變化由 SMTC 遙測送回，on_telemetry 偵測到差異時才重繪
                let _ = host_open_uri("deskkit-action://media/prev");
                false
            }
            "next" => {
                let _ = host_open_uri("deskkit-action://media/next");
                false
            }
            "vol_down" => {
                // 與宿主 AdjustVolumePercent 同步：每次 10%
                self.volume_pct = self.volume_pct.saturating_sub(10);
                let _ = host_open_uri("deskkit-action://audio/vol-down");
                true
            }
            "vol_up" => {
                self.volume_pct = self.volume_pct.saturating_add(10).min(100);
                self.muted = false;
                let _ = host_open_uri("deskkit-action://audio/vol-up");
                true
            }
            "toggle_mute" => {
                self.muted = !self.muted;
                let _ = host_open_uri("deskkit-action://audio/mute");
                true
            }
            "cycle_style" => {
                self.style = match self.style {
                    PlayerStyle::Classic => PlayerStyle::Minimal,
                    PlayerStyle::Minimal => PlayerStyle::Studio,
                    PlayerStyle::Studio => PlayerStyle::Classic,
                };
                true
            }
            "refresh_devices" => {
                let _ = host_open_uri("deskkit-action://audio/refresh-devices");
                // 本地無狀態變化；裝置清單由宿主掃描後重新注入
                false
            }
            id if id.starts_with("set_device:") => {
                let Some(idx) = id
                    .strip_prefix("set_device:")
                    .and_then(|s| s.parse::<usize>().ok())
                else {
                    return false;
                };
                match self.devices.get(idx) {
                    Some(dev) => {
                        let id = dev.id.as_str();
                        let _ = host_open_uri(&format!("deskkit-action://audio/set-default?{id}"));
                        true
                    }
                    None => false,
                }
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

    /// 4×2：標頭文字欄伸展、曲名行底緣對齊（見 [`MediaPlayerWidget::tune_medium_flat`]）；
    /// 4×4 / 6×4：傳輸列三鍵置中（見 [`MediaPlayerWidget::tune_transport_flat`]）。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        match ctx.size {
            WidgetSize::Medium4x2 => Self::tune_medium_flat(&mut flat),
            WidgetSize::Large4x4 => {
                Self::tune_transport_flat(&mut flat, ctx.width_dip - 2.0 * CARD_PADDING_DIP);
            }
            WidgetSize::XLarge6x4 => {
                Self::tune_transport_flat(&mut flat, wide_right_width(ctx.width_dip));
            }
            WidgetSize::Small2x2 => {}
        }
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(),
            WidgetSize::Large4x4 => self.render_large(ctx.width_dip),
            WidgetSize::XLarge6x4 => self.render_xlarge(ctx.width_dip),
        }
    }
}

deskkit_sdk::export_widget!(MediaPlayerWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{AudioSnapshot, FlatNodeKind, ThemeMode};

    use super::*;

    fn assert_large_sizes_use_hero_cover(w: &MediaPlayerWidget) {
        // 4x4 / 6x4：封面放大為主視覺；音量為「圖示 + 百分比」文字，卡面只有一條進度條
        for (size, cover) in [
            (WidgetSize::Large4x4, "icon:music@102"),
            (WidgetSize::XLarge6x4, "icon:music@240"),
        ] {
            let flat = w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.5));
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Image { asset_id, .. } if asset_id == cover
            )));
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, .. } if content == "[speaker] 72%"
            )));
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, .. } if content == "Spotify · 正在播放"
            )));
            let bars = flat
                .iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }))
                .count();
            assert_eq!(bars, 1, "{size:?}");
            // 首個子節點不是置中用的間隔（內容自頂端起排）
            let root_children: Vec<&FlatNodeKind> = flat
                .iter()
                .filter(|n| n.parent == Some(0))
                .map(|n| &n.kind)
                .collect();
            assert!(!matches!(root_children.first(), Some(FlatNodeKind::Spacer)));
            // 主次：上一首／下一首各包在單欄格線內收窄，播放鍵直接置於控制列
            let parent_kind = |action: &str| {
                flat.iter()
                    .find(|n| {
                        matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == action)
                    })
                    .and_then(|n| n.parent)
                    .and_then(|pid| flat.iter().find(|p| p.id == pid))
                    .map(|p| p.kind.clone())
            };
            for side in ["prev", "next"] {
                assert_eq!(
                    parent_kind(side),
                    Some(FlatNodeKind::Grid { columns: 1 }),
                    "{size:?}"
                );
            }
            assert_eq!(parent_kind("play_pause"), Some(FlatNodeKind::HStack));
            assert_transport_centred(&flat, size);
        }
        // 4x4 底部為置中的單行「來源 · 狀態 · 音量」：兩端彈性間隔夾住三個文字節點
        let flat = w.on_render_flat(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.5,
        ));
        let footer = flat
            .iter()
            .rev()
            .find(|n| n.parent == Some(0))
            .map(|n| n.id);
        let row: Vec<String> = flat
            .iter()
            .filter(|n| footer.is_some() && n.parent == footer)
            .map(|n| match &n.kind {
                FlatNodeKind::Spacer => "S".to_string(),
                FlatNodeKind::Text { content, .. } => content.clone(),
                _ => "?".to_string(),
            })
            .collect();
        assert_eq!(row, ["S", "Spotify · 正在播放", "·", "[speaker] 72%", "S"]);
        // 6x4：過長文字先截短，封面欄不被擠壓
        assert_eq!(truncate_to_width("Midnight City", 9.5), "Midnight City");
        assert_eq!(
            truncate_to_width("Hurry Up, We're Dreaming (Deluxe Edition)", 9.5),
            "Hurry Up, We're…"
        );
    }

    /// 4×4 / 6×4：傳輸列為 `[間隔, 副鍵, 主鍵, 副鍵, 間隔]`，鍵距 4×4 為 24、6×4 為 22 DIP
    /// （列的內容寬度估算不超過右欄寬度）；依伸展比例分配剩餘寬度後副鍵恰為 30 DIP、
    /// 兩端留白相等（三鍵整組水平置中）。
    fn assert_transport_centred(flat: &[deskkit_sdk::FlatUiNode], size: WidgetSize) {
        let row = flat
            .iter()
            .find(|n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "play_pause"))
            .and_then(|n| n.parent)
            .and_then(|pid| flat.iter().find(|p| p.id == pid));
        assert!(row.is_some(), "找不到傳輸列 {size:?}");
        let Some(row) = row else {
            return;
        };
        let (avail, gap) = match size {
            WidgetSize::XLarge6x4 => (wide_right_width(512.0), 22.0),
            _ => (336.0 - 2.0 * CARD_PADDING_DIP, 24.0),
        };
        assert!((row.style.gap - gap).abs() < 0.01, "{size:?}");
        assert!(3.0 * MAIN_KEY_DIP + 4.0 * gap <= avail + 0.01, "{size:?}");
        let children: Vec<&deskkit_sdk::FlatUiNode> =
            flat.iter().filter(|n| n.parent == Some(row.id)).collect();
        assert_eq!(children.len(), 5, "{size:?}");
        assert!(matches!(children[0].kind, FlatNodeKind::Spacer));
        assert!(matches!(children[4].kind, FlatNodeKind::Spacer));
        let grows: Vec<f32> = children
            .iter()
            .map(|n| n.style.flex_grow.max(1.0))
            .collect();
        assert!(grows.iter().all(|g| *g >= 1.0));
        let free = avail - MAIN_KEY_DIP - 4.0 * gap;
        let total = grows[0] + grows[1] + grows[3] + grows[4];
        let key_width = free * grows[1] / total;
        assert!(
            (key_width - SIDE_KEY_DIP).abs() < 0.01,
            "{size:?}: {key_width}"
        );
        assert!((grows[0] - grows[4]).abs() < f32::EPSILON);
        assert!((grows[1] - grows[3]).abs() < f32::EPSILON);
    }

    /// 6×4：根橫列直接是兩個等高直欄（不再在下方留整塊空白）；左欄封面在頂、欄底為來源列，
    /// 右欄最後一列為音量，兩欄底部同貼卡片下緣內距。
    fn assert_xlarge_columns_reach_bottom(w: &MediaPlayerWidget) {
        let flat = w.on_render_flat(&FrameContext::for_size(
            WidgetSize::XLarge6x4,
            ThemeMode::Dark,
            1.5,
        ));
        assert!(matches!(flat[0].kind, FlatNodeKind::HStack));
        let children_of = |pid: u32| -> Vec<&deskkit_sdk::FlatUiNode> {
            flat.iter().filter(|n| n.parent == Some(pid)).collect()
        };
        let columns = children_of(flat[0].id);
        assert_eq!(columns.len(), 2);
        assert!(
            columns
                .iter()
                .all(|c| matches!(c.kind, FlatNodeKind::VStack))
        );
        let left = children_of(columns[0].id);
        assert!(matches!(
            &left[0].kind,
            FlatNodeKind::Image { asset_id, .. } if asset_id == "icon:music@240"
        ));
        assert!(matches!(
            left.last().map(|n| &n.kind),
            Some(FlatNodeKind::Text { content, color: SemanticColor::Secondary, .. })
                if content == "Spotify · 正在播放"
        ));
        let right = children_of(columns[1].id);
        let footer = right.last().map(|n| children_of(n.id));
        assert!(footer.is_some_and(|row| row.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, .. } if content == "[speaker] 72%"
        ))));
    }

    /// 依序取出卡面上所有按鈕的圖示名稱。
    fn button_icons(w: &MediaPlayerWidget, size: WidgetSize) -> Vec<String> {
        w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.5))
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Button { icon, .. } => icon,
                _ => None,
            })
            .collect()
    }

    /// 各尺寸（播放中）：播放／暫停為主要動作（強調色實心膠囊），上一首／下一首只有圖示、無底色。
    fn assert_play_pause_is_primary(w: &MediaPlayerWidget) {
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            assert_eq!(
                button_icons(w, size),
                ["prev:plain", "pause:primary", "next:plain"]
            );
        }
    }

    /// 4×2：來源名稱與曲名同一行（同一橫列、曲名在前），該行底緣對齊，
    /// 文字欄伸展到卡片右側內距；演出者與專輯以「 · 」分隔。
    fn assert_medium_source_on_title_line(flat: &[deskkit_sdk::FlatUiNode]) {
        let parent_of = |wanted: &str| {
            flat.iter()
                .find(
                    |n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == wanted),
                )
                .and_then(|n| n.parent)
        };
        let line = parent_of("Spotify");
        assert!(line.is_some());
        assert_eq!(parent_of("Midnight City"), line);
        let line_node = flat.iter().find(|n| Some(n.id) == line);
        assert!(line_node.is_some_and(|n| n.style.align == AlignMode::End));
        let column = line_node.and_then(|n| n.parent);
        assert!(
            flat.iter()
                .any(|n| Some(n.id) == column && (n.style.flex_grow - 1.0).abs() < f32::EPSILON)
        );
        assert!(parent_of("M83 · Hurry Up, We're Dreaming").is_some());
    }

    #[test]
    fn small_cover_is_56_and_wide_groups_are_centred_together() {
        let mut w = MediaPlayerWidget::default();
        assert!(
            w.on_init("display_style = classic\nshow_timeline = true")
                .is_ok()
        );
        assert!(w.on_telemetry(&MaskedTelemetryBatch {
            media: Some(MediaSnapshot {
                title: "Midnight City".to_string(),
                artist: "M83".to_string(),
                album: "Hurry Up, We're Dreaming".to_string(),
                source_app: "Spotify".to_string(),
                is_playing: true,
                position_secs: 98,
                duration_secs: 243,
            }),
            ..MaskedTelemetryBatch::default()
        }));
        // 2x2：封面佔位 56 DIP
        let small = w.on_render_flat(&FrameContext::for_size(
            WidgetSize::Small2x2,
            ThemeMode::Dark,
            1.5,
        ));
        assert!(small.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Image { asset_id, .. } if asset_id == "icon:music@56"
        )));
        // 6x4 右欄：[間隔, 文字群, 支撐列, 控制群, 間隔, 音量列]：文字群與控制群貼成一組垂直置中
        let wide = w.on_render_flat(&FrameContext::for_size(
            WidgetSize::XLarge6x4,
            ThemeMode::Dark,
            1.5,
        ));
        let children_of = |pid: u32| -> Vec<&deskkit_sdk::FlatUiNode> {
            wide.iter().filter(|n| n.parent == Some(pid)).collect()
        };
        let columns = children_of(0);
        let right = children_of(columns[1].id);
        let kinds: Vec<bool> = right
            .iter()
            .map(|n| matches!(n.kind, FlatNodeKind::Spacer))
            .collect();
        assert_eq!(kinds, [true, false, false, false, true, false]);
        // 文字群（曲名、演出者、專輯）與控制群（進度條、時間、傳輸列）各自只佔內容高度
        let group_of = |row: &deskkit_sdk::FlatUiNode| {
            children_of(row.id)
                .first()
                .map_or(0, |col| children_of(col.id).len())
        };
        assert_eq!(group_of(right[1]), 3);
        assert_eq!(group_of(right[3]), 3);
    }

    #[test]
    fn renders_idle_and_playing_states_across_all_sizes() {
        let mut w = MediaPlayerWidget::default();
        assert!(
            w.on_init("display_style = classic\nshow_source_app = true\nshow_timeline = true")
                .is_ok()
        );

        let idle_ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.5);
        assert!(w.on_render_flat(&idle_ctx).len() >= 3);

        let batch = MaskedTelemetryBatch {
            media: Some(MediaSnapshot {
                title: "Midnight City".to_string(),
                artist: "M83".to_string(),
                album: "Hurry Up, We're Dreaming".to_string(),
                source_app: "Spotify".to_string(),
                is_playing: true,
                position_secs: 98,
                duration_secs: 243,
            }),
            audio: Some(AudioSnapshot {
                volume_pct: 72,
                muted: false,
            }),
            ..MaskedTelemetryBatch::default()
        };
        assert!(w.on_telemetry(&batch));
        assert!(!w.on_telemetry(&batch));

        // 各尺寸卡面只留三顆傳輸控制（純圖示鈕）；樣式與音量動作不上卡面
        let actions_of = |size: WidgetSize| -> Vec<String> {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.5);
            w.on_render_flat(&ctx)
                .into_iter()
                .filter_map(|n| match n.kind {
                    FlatNodeKind::Button {
                        action_id,
                        label,
                        icon,
                        ..
                    } => {
                        assert!(label.is_empty() && icon.is_some());
                        Some(action_id)
                    }
                    _ => None,
                })
                .collect()
        };
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            assert_eq!(actions_of(size), ["prev", "play_pause", "next"]);
        }

        assert_large_sizes_use_hero_cover(&w);
        assert_xlarge_columns_reach_bottom(&w);

        // 4x2：56 DIP 圓角 12 的封面佔位與曲名並排；已播 / 總長在控制列兩端、傳輸鍵置中
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.5);
        let flat = w.on_render_flat(&ctx);
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Image { asset_id, corner_radius }
                if asset_id == "icon:music@56" && (*corner_radius - 12.0).abs() < 0.01
        )));
        let controls = flat
            .iter()
            .find(|n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "prev"))
            .and_then(|n| n.parent);
        let row: Vec<&FlatNodeKind> = flat
            .iter()
            .filter(|n| controls.is_some() && n.parent == controls)
            .map(|n| &n.kind)
            .collect();
        assert_eq!(row.len(), 7);
        assert!(matches!(row[0], FlatNodeKind::Text { content, .. } if content == "01:38"));
        assert!(matches!(row[6], FlatNodeKind::Text { content, .. } if content == "04:03"));
        for expected in ["Midnight City", "01:38", "04:03"] {
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, .. } if content == expected
            )));
        }
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::ProgressBar { label, value_text, .. }
                if label.is_empty() && value_text.is_empty()
        )));
        assert_medium_source_on_title_line(&flat);

        assert_play_pause_is_primary(&w);

        assert!(w.on_action("play_pause"));
        assert!(!w.is_playing());
        assert_eq!(
            button_icons(&w, WidgetSize::Medium4x2),
            ["prev:plain", "play:primary", "next:plain"]
        );
        // 不在卡面上的動作仍保留行為
        for action in ["cycle_style", "toggle_mute", "vol_down", "vol_up"] {
            assert!(w.on_action(action));
        }
        assert_eq!(MediaPlayerWidget::format_mm_ss(243), "04:03");
    }

    #[test]
    fn volume_set_parses_drag_payload_and_is_idempotent() {
        let mut w = MediaPlayerWidget::default();
        assert!(
            w.on_init("display_style = studio\nshow_timeline = true")
                .is_ok()
        );
        // 水平拖曳：rx 為音量軸（0.0000–1.0000 → 0–100，四捨五入）
        assert!(w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
        assert_eq!(w.volume_pct, 50);
        // 同一取樣再次送達（拖曳取樣＋放開、或拖曳＋點擊）不產生狀態變化、不再派發
        assert!(!w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
        // 小數取樣四捨五入至整數百分比
        assert!(w.on_action_with_payload("volume_set", Some("pos:0.4567:0.5")));
        assert_eq!(w.volume_pct, 46);
        // 端點：100 與 0
        assert!(w.on_action_with_payload("volume_set", Some("pos:1:1")));
        assert_eq!(w.volume_pct, 100);
        assert!(!w.on_action_with_payload("volume_set", Some("pos:1:1")));
        assert!(w.on_action_with_payload("volume_set", Some("pos:0:0")));
        assert_eq!(w.volume_pct, 0);
        // 超出範圍的 rx：宿主會鉗制，小工具再鉗制一次（1.5 → 100）
        assert!(w.on_action_with_payload("volume_set", Some("pos:1.5:0")));
        assert_eq!(w.volume_pct, 100);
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
        w.volume_pct = 30;
        w.muted = true;
        assert!(w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
        assert_eq!(w.volume_pct, 50);
        assert!(!w.muted);
    }

    #[test]
    fn output_device_rows_render_and_click_sets_default() {
        let mut w = MediaPlayerWidget::default();
        assert!(w
            .on_init(
                "display_style = classic\nshow_timeline = true\naudio_devices_state = spk1|喇叭 (R)|80|0|1;bt2|Headphones|55|1|0"
            )
            .is_ok());
        // 名稱去除 ® 家族標記並收合空白；預設與靜音旗標正確解析
        assert_eq!(w.devices.len(), 2);
        assert_eq!(w.devices[0].name, "喇叭");
        assert_eq!(w.devices[0].volume_pct, 80);
        assert!(w.devices[0].is_default);
        assert!(!w.devices[0].muted);
        assert_eq!(w.devices[1].name, "Headphones");
        assert_eq!(w.devices[1].volume_pct, 55);
        assert!(w.devices[1].muted);
        assert!(!w.devices[1].is_default);

        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let flat = w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.5));
            let buttons: Vec<(&str, String, String)> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::Button {
                        action_id,
                        label,
                        icon,
                        ..
                    } if action_id.starts_with("set_device:") => Some((
                        action_id.as_str(),
                        label.clone(),
                        icon.clone().unwrap_or_default(),
                    )),
                    _ => None,
                })
                .collect();
            let ids: Vec<&str> = buttons.iter().map(|b| b.0).collect();
            assert_eq!(ids, ["set_device:0", "set_device:1"], "{size:?}");
            let labels: Vec<&str> = buttons.iter().map(|b| b.1.as_str()).collect();
            assert_eq!(labels, ["喇叭 80%", "Headphones 靜音"], "{size:?}");
            let icons: Vec<&str> = buttons.iter().map(|b| b.2.as_str()).collect();
            assert_eq!(icons, ["check", "speaker_mute"], "{size:?}");
        }

        // 點擊列 → 既有宿主動作設為預設輸出；無效索引或畸形 id 忽略
        assert!(w.on_action("set_device:1"));
        assert!(!w.on_action("set_device:9"));
        assert!(!w.on_action("set_device:x"));
        assert!(!w.on_action("set_device:"));

        // 無裝置時任何卡面都不出現裝置列
        let empty = MediaPlayerWidget::default();
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = empty.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.5));
            assert!(
                !flat
                    .iter()
                    .any(|n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id.starts_with("set_device:"))),
                "{size:?}"
            );
        }
    }

    #[test]
    fn parse_devices_state_clamps_volume_and_keeps_old_list_on_garbage() {
        let mut w = MediaPlayerWidget::default();
        w.parse_devices_state("spk|Speaker|80|0|1;bad-entry;|no-id|50|0|0;bt|Headphones|250|0|0");
        // 僅兩條合法：超範圍音量鉗制、缺欄位與空 id 的項目跳過
        assert_eq!(w.devices.len(), 2);
        assert_eq!(w.devices[0].name, "Speaker");
        assert_eq!(w.devices[0].volume_pct, 80);
        assert_eq!(w.devices[1].name, "Headphones");
        assert_eq!(w.devices[1].volume_pct, 100);
        // 空推送＝全部拔除：清除清單
        w.parse_devices_state("");
        assert_eq!(w.devices, [] as [MixerDevice; 0]);
        // 非空推送但全部條目無效：保留舊清單
        w.parse_devices_state("spk|Speaker|80|0|1");
        assert_eq!(w.devices.len(), 1);
        w.parse_devices_state("garbage");
        assert_eq!(w.devices.len(), 1);
    }

    #[test]
    fn studio_style_shows_volume_bar_as_drag_button() {
        let mut studio = MediaPlayerWidget::default();
        assert!(
            studio
                .on_init("display_style = studio\nshow_timeline = true")
                .is_ok()
        );
        for size in [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = studio.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.5));
            let bar = flat
                .iter()
                .find(|n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "volume_set"));
            assert!(bar.is_some(), "{size:?}");
            // 音量條按鈕包在單欄格線內（全寬拖曳命中區）
            let parent = bar
                .and_then(|n| n.parent)
                .and_then(|pid| flat.iter().find(|p| p.id == pid));
            assert_eq!(
                parent.map(|p| p.kind.clone()),
                Some(FlatNodeKind::Grid { columns: 1 }),
                "{size:?}"
            );
        }
        // Classic 風格：沒有音量條按鈕（音量維持文字顯示）
        let mut classic = MediaPlayerWidget::default();
        assert!(
            classic
                .on_init("display_style = classic\nshow_timeline = true")
                .is_ok()
        );
        for size in [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = classic.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.5));
            assert!(
                !flat
                    .iter()
                    .any(|n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "volume_set")),
                "{size:?}"
            );
        }
    }

    #[test]
    fn device_rows_interact_with_footer_and_volume_bar() {
        // 4×4 studio＋裝置：頁尾文字列讓位給音量條與裝置列
        let mut studio = MediaPlayerWidget::default();
        assert!(studio
            .on_init(
                "display_style = studio\nshow_timeline = true\naudio_devices_state = spk|Speaker|80|0|1"
            )
            .is_ok());
        let flat = studio.on_render_flat(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.5,
        ));
        assert!(
            flat.iter()
                .any(|n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "volume_set"))
        );
        assert!(!flat.iter().any(
            |n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "[speaker] 65%")
        ));
        // 6×4 classic＋裝置：裝置列與頁尾音量文字并存
        let mut classic = MediaPlayerWidget::default();
        assert!(classic
            .on_init(
                "display_style = classic\nshow_timeline = true\naudio_devices_state = spk|Speaker|80|0|1"
            )
            .is_ok());
        let flat = classic.on_render_flat(&FrameContext::for_size(
            WidgetSize::XLarge6x4,
            ThemeMode::Dark,
            1.5,
        ));
        assert!(flat.iter().any(
            |n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "[speaker] 65%")
        ));
        assert!(
            flat.iter()
                .any(|n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "set_device:0"))
        );
    }
}
