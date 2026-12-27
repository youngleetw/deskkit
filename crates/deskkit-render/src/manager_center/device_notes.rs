//! 裝置電量設定頁中「認得、但沒有讀到電量」的裝置與原因，以及「列出偵測到的裝置」。
//!
//! 內容來自宿主最近一輪的結果（[`POWER_UNREAD`]、[`POWER_UNKNOWN`]），這裡不詢問任何裝置。
//! 「開始讀取」就是打開「嘗試讀取未實測的裝置」這個共用設定。

#![allow(unsafe_code)]

use deskkit_common::host_options::{
    POWER_RECEIVER, POWER_UNKNOWN, POWER_UNREAD, RECEIVER_REFUSED, RECEIVER_SILENT, UNREAD_WAITING,
};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use super::{
    ButtonKind, CARD_PAD, GROUP_GAP, HitId, HitZone, ManagerHostEvent, ManagerUiState, PageCtx,
    ROW_H_CAPTION, WindowRuntime, draw_ui_paragraph_top, draw_ui_text, measure_wrapped_lines,
    shared_fields,
};
use crate::RenderError;

/// 「嘗試讀取未實測的裝置」的設定鍵；頁面上有這項設定才顯示這一區。
pub const TRY_UNVERIFIED_KEY: &str = "host:try_unverified_batteries";

/// PMO 接收器的讀取方式：`off`、`read` 或 `full`。
pub const RECEIVER_KEY: &str = "host:pmo_receiver";

const START_LABEL: &str = "開始讀取";
const START_TITLE: &str = "讀取還沒有人實測過的裝置";
const START_NOTE: &str = "適用於所有裝置。只送出讀取電量的指令，隨時可以關閉";
const READING: &str = "正在讀取…";
const LIST_TITLE: &str = "列出偵測到的裝置";
const COPY_LABEL: &str = "複製";

/// 這一區的按鈕。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum DeviceHit {
    /// 開始讀取
    Start,
    /// 複製清單
    Copy,
    /// 是 PMO 鍵盤，開始讀取
    Pmo,
    /// 改用完整方式
    Full,
    /// 停止讀取這個接收器
    Stop,
}

impl DeviceHit {
    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Copy => "copy",
            Self::Pmo => "pmo",
            Self::Full => "full",
            Self::Stop => "stop",
        }
    }
}

/// 名稱與原因。
type Row = (String, String);

/// 這一頁要顯示的內容；不是裝置電量的設定頁，或宿主還沒有結果時為 `None`。
struct Notes {
    /// 等著使用者開啟讀取的裝置
    waiting: Vec<Row>,
    /// 其他沒有讀數的裝置
    others: Vec<Row>,
    /// 不認得或對不上的裝置有幾部
    unknown: usize,
}

fn notes(ui: &ManagerUiState, w_idx: usize) -> Option<Notes> {
    let on = ui
        .widgets
        .get(w_idx)?
        .config_values
        .get(TRY_UNVERIFIED_KEY)?
        == "true";
    let unread = ui.host_options.list(POWER_UNREAD)?;
    let (mut waiting, mut others) = (Vec::new(), Vec::new());
    for option in &unread.options {
        let why = option.extra.detail.clone();
        match (option.value == UNREAD_WAITING, on) {
            (true, false) => waiting.push((option.label.clone(), why)),
            // 剛打開：宿主下一輪的結果還沒到
            (true, true) => others.push((option.label.clone(), READING.to_string())),
            (false, _) => others.push((option.label.clone(), why)),
        }
    }
    let unknown = ui.host_options.list(POWER_UNKNOWN);
    Some(Notes {
        waiting,
        others,
        unknown: unknown.map_or(0, |list| list.options.len()),
    })
}

fn list_note(unknown: usize) -> String {
    if unknown == 0 {
        "沒有同廠牌、但還不認得或讀不到的裝置".to_string()
    } else {
        format!("{unknown} 個裝置還不認得或讀不到。只複製型號、通道與回答，不會送出")
    }
}

/// 頁面最上方：等著使用者開啟讀取的裝置與「開始讀取」。沒有時不佔位置。
///
/// # Safety
/// 呼叫端確保位於有效的 Direct2D 繪製階段。
pub(super) unsafe fn paint_waiting(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    y: f32,
) -> Result<f32, RenderError> {
    let rows = notes(ui, w_idx).map(|n| n.waiting).unwrap_or_default();
    if rows.is_empty() {
        return Ok(y);
    }
    let button = (START_TITLE, START_NOTE, START_LABEL, DeviceHit::Start);
    // SAFETY: 由呼叫端保證。
    unsafe { paint_card(page, ui, w_idx, &rows, button, y) }
}

/// PMO 接收器的那一列：同一個位置，依目前的情形換內容。
#[derive(Debug, PartialEq, Eq)]
struct ReceiverRow {
    title: &'static str,
    note: String,
    /// 由右到左
    buttons: &'static [(&'static str, DeviceHit)],
}

const STOP: (&str, DeviceHit) = ("停止讀取", DeviceHit::Stop);

/// 沒有插著也沒有開啟過時為 `None`。
fn receiver_row(ui: &ManagerUiState, w_idx: usize) -> Option<ReceiverRow> {
    let mode = ui.widgets.get(w_idx)?.config_values.get(RECEIVER_KEY)?;
    let found = ui.host_options.list(POWER_RECEIVER)?.options.first();
    if mode == "off" {
        return found.map(|_| ReceiverRow {
            title: "這是 PMO 鍵盤嗎？",
            note: "偵測到接收器「Wireless 2.4G Dongle」，其他品牌的鍵盤也用同一種。\
                   不確定時請不要開啟；確認之前不會向它送出任何東西。"
                .to_string(),
            buttons: &[("是，讀取電量", DeviceHit::Pmo)],
        });
    }
    // 剛改變選擇：宿主下一輪的結果還沒到
    let fresh = found.filter(|row| row.label == *mode);
    let refused = fresh.is_some_and(|row| row.value == RECEIVER_REFUSED);
    if mode == "read" && refused {
        return Some(ReceiverRow {
            title: "接收器要先開啟讀取階段才肯回答",
            note: "會先送出開始、再送出結束指令。結束時鍵盤會把尚未儲存的設定一併存入；\
                   使用 PMO HUB 或調整燈光時請先關閉。沒有發現因此卡住的回報，但這款沒有官方說明。"
                .to_string(),
            buttons: &[("改用完整方式讀取", DeviceHit::Full), STOP],
        });
    }
    if mode == "read" && fresh.is_some_and(|row| row.value == RECEIVER_SILENT) {
        return Some(ReceiverRow {
            title: "PMO 鍵盤（2.4G）沒有回應",
            note: "先確認鍵盤沒有接著線，按幾個鍵喚醒它，再等一分鐘。還是沒有時可以改用完整方式：\
                   會多送開始與結束指令，結束時鍵盤會把尚未儲存的設定一併存入，\
                   請先關閉 PMO HUB 與調整燈光的程式。"
                .to_string(),
            buttons: &[("改用完整方式讀取", DeviceHit::Full), STOP],
        });
    }
    let state = match (found, fresh) {
        (None, _) => "接收器沒有插上",
        (Some(_), None) => READING,
        (_, Some(row)) if row.extra.detail.is_empty() => "已開啟讀取",
        (_, Some(row)) => row.extra.detail.as_str(),
    };
    let note = if mode == "full" {
        format!("{state}。完整方式，最多每 30 分鐘讀取一次；使用 PMO HUB 或調整燈光時請先停止")
    } else {
        state.to_string()
    };
    Some(ReceiverRow {
        title: "PMO 鍵盤（2.4G）",
        note,
        buttons: &[STOP],
    })
}

/// 頁面上方：PMO 接收器的問題與目前的讀取方式。沒有這種接收器時不佔位置。
///
/// # Safety
/// 呼叫端確保位於有效的 Direct2D 繪製階段。
pub(super) unsafe fn paint_receiver(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    y: f32,
) -> Result<f32, RenderError> {
    const LINE: f32 = 17.0;
    let Some(row) = receiver_row(ui, w_idx) else {
        return Ok(y);
    };
    let left = page.x0 + CARD_PAD;
    let edge = page.x1 - CARD_PAD;
    // 只有一個按鈕時放在文字右邊，兩個時放在文字下面
    let below = row.buttons.len() > 1;
    let widest = row.buttons.iter().map(|(label, _)| label);
    let beside = widest.map(|label| super::button_width(page.dwrite(), label));
    let right = if below {
        edge
    } else {
        edge - beside.fold(0.0, f32::max) - 16.0
    };
    let lines = measure_wrapped_lines(page.dwrite(), &row.note, 12.0, 400, right - left);
    let lines = f32::from(u16::try_from(lines.max(1)).unwrap_or(1));
    let text_h = 14.0 + 20.0 + lines * LINE + 12.0;
    let height = if below { text_h + 40.0 } else { text_h }.max(ROW_H_CAPTION);
    let area = |top, bottom| D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    };
    // SAFETY: 由呼叫端保證。
    unsafe {
        page.card(y, height)?;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            row.title,
            13.0,
            500,
            area(y + 12.0, y + 32.0),
            page.colors.text_primary,
            0,
        )?;
        draw_ui_paragraph_top(
            page.ctx,
            page.dwrite(),
            &row.note,
            12.0,
            area(y + 34.0, y + 36.0 + lines * LINE),
            page.colors.text_secondary,
        )?;
        let (button_y, button_h) = if below {
            (y + text_h - 6.0, 36.0)
        } else {
            (y, height)
        };
        let mut button_right = edge;
        for (label, hit) in row.buttons {
            let kind = if *hit == DeviceHit::Stop {
                ButtonKind::Normal
            } else {
                ButtonKind::Primary
            };
            let id = HitId::Device(w_idx, *hit);
            let hovered = ui.hovered.as_ref() == Some(&id);
            let rect = page.button_right(button_right, button_y, button_h, label, kind, hovered)?;
            button_right = rect.left - 10.0;
            ui.hits.push(HitZone { id, rect });
        }
    }
    Ok(y + height + GROUP_GAP)
}

/// 設定下方：其他沒有讀數的裝置與原因，最後一列為「列出偵測到的裝置」。
///
/// # Safety
/// 呼叫端確保位於有效的 Direct2D 繪製階段。
pub(super) unsafe fn paint_unread(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    mut y: f32,
) -> Result<f32, RenderError> {
    let Some(notes) = notes(ui, w_idx) else {
        return Ok(y);
    };
    let asks = receiver_row(ui, w_idx).is_some_and(|row| row.buttons[0].1 == DeviceHit::Pmo);
    let note = list_note(notes.unknown);
    // 沒有東西可以複製時不放按鈕
    let label = if notes.unknown == 0 { "" } else { COPY_LABEL };
    // SAFETY: 由呼叫端保證。
    unsafe {
        if !notes.others.is_empty() || asks {
            y = page.group_header("沒有讀到電量的裝置", y)?;
        }
        // 頁面很長：還沒回答時，在找「為什麼沒有電量」的地方也問一次
        if asks {
            y = paint_receiver(page, ui, w_idx, y)?;
        }
        let button = (LIST_TITLE, note.as_str(), label, DeviceHit::Copy);
        paint_card(page, ui, w_idx, &notes.others, button, y)
    }
}

/// 一張卡片：每部裝置一列，最後一列為說明與按鈕（標籤為空字串時沒有按鈕）。
///
/// # Safety
/// 呼叫端確保位於有效的 Direct2D 繪製階段。
unsafe fn paint_card(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    rows: &[Row],
    (title, note, label, hit): (&str, &str, &str, DeviceHit),
    mut y: f32,
) -> Result<f32, RenderError> {
    let color = page.colors.text_secondary;
    let right = page.x1 - CARD_PAD;
    // SAFETY: 由呼叫端保證。
    unsafe {
        #[allow(clippy::cast_precision_loss)]
        page.card(y, ROW_H_CAPTION * (rows.len() + 1) as f32)?;
        for (name, why) in rows {
            page.row_label(y, ROW_H_CAPTION, right, name, why, color)?;
            y += ROW_H_CAPTION;
            page.divider(y)?;
        }
        let mut label_right = right;
        if !label.is_empty() {
            let kind = match hit {
                DeviceHit::Start => ButtonKind::Primary,
                _ => ButtonKind::Normal,
            };
            let id = HitId::Device(w_idx, hit);
            let hovered = ui.hovered.as_ref() == Some(&id);
            let rect = page.button_right(right, y, ROW_H_CAPTION, label, kind, hovered)?;
            label_right = rect.left - 12.0;
            ui.hits.push(HitZone { id, rect });
        }
        page.row_label(y, ROW_H_CAPTION, label_right, title, note, color)?;
    }
    Ok(y + ROW_H_CAPTION + GROUP_GAP)
}

/// 按鈕的無障礙名稱與說明：連同是哪些裝置一起唸出來。
pub(super) fn describe(ui: &ManagerUiState, w_idx: usize, hit: DeviceHit) -> (String, String) {
    let notes = notes(ui, w_idx);
    match hit {
        DeviceHit::Start => {
            let rows = notes.map(|n| n.waiting).unwrap_or_default();
            let names: Vec<String> = rows.into_iter().map(|(name, _)| name).collect();
            let help = format!("{}。{START_NOTE}", names.join("、"));
            (START_LABEL.to_string(), help)
        }
        DeviceHit::Copy => (
            format!("{LIST_TITLE}：{COPY_LABEL}"),
            list_note(notes.map_or(0, |n| n.unknown)),
        ),
        DeviceHit::Pmo | DeviceHit::Full | DeviceHit::Stop => {
            let Some(row) = receiver_row(ui, w_idx) else {
                return (String::new(), String::new());
            };
            let label = row.buttons.iter().find(|(_, own)| *own == hit);
            let label = label.map_or("", |(label, _)| *label);
            (label.to_string(), format!("{}。{}", row.title, row.note))
        }
    }
}

impl WindowRuntime<'_, '_> {
    /// 寫入共用設定並說明；頁面沒有這項設定時不做任何事。
    fn choose(&mut self, w_idx: usize, key: &str, value: &str, said: &str) -> bool {
        let values = self.ui.widgets.get_mut(w_idx).map(|w| &mut w.config_values);
        let Some(setting) = values.and_then(|v| v.get_mut(key)) else {
            return false;
        };
        *setting = value.to_string();
        shared_fields::spread(&mut self.ui.widgets, w_idx, key);
        self.ui.status_banner = Some(said.to_string());
        self.ui.animating = true;
        true
    }

    /// 按下這一區的按鈕；回傳設定是否改變。
    pub(super) fn handle_device_click(&mut self, w_idx: usize, hit: DeviceHit) -> bool {
        match hit {
            DeviceHit::Start => {
                self.choose(w_idx, TRY_UNVERIFIED_KEY, "true", "已開始讀取，幾秒後更新")
            }
            DeviceHit::Pmo => self.choose(w_idx, RECEIVER_KEY, "read", "已開始讀取，幾秒後更新"),
            DeviceHit::Full => {
                self.choose(w_idx, RECEIVER_KEY, "full", "已改用完整方式，幾秒後更新")
            }
            DeviceHit::Stop => self.choose(w_idx, RECEIVER_KEY, "off", "已停止讀取這個接收器"),
            DeviceHit::Copy => {
                let mut copied = None;
                let _ = (self.on_event)(ManagerHostEvent::CopyDeviceList(&mut copied));
                let text = match copied {
                    Some(count) => format!("已複製 {count} 個裝置的資訊"),
                    None => "現在無法複製，請再試一次".to_string(),
                };
                self.ui.status_banner = Some(text);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use deskkit_common::host_options::{power_receiver, power_unknown, power_unread};
    use windows::Win32::Foundation::HWND;

    use super::super::tests::{form_ui, with_runtime};
    use super::*;

    fn lists(waiting: bool, unknown: usize) -> Vec<deskkit_common::host_options::HostOptionList> {
        let items = [
            ("PMO P75", "認得，但還沒有人實測過", waiting),
            ("雷柏 VT9 Pro", "沒有回應（關機或睡眠）", false),
        ];
        let items = items.into_iter().map(|(n, w, on)| (n.to_string(), w, on));
        vec![power_unread(items), power_unknown(unknown)]
    }

    fn device_hits(ui: &ManagerUiState) -> Vec<DeviceHit> {
        let hit = |zone: &HitZone| match zone.id {
            HitId::Device(_, hit) => Some(hit),
            _ => None,
        };
        ui.hits.iter().filter_map(hit).collect()
    }

    /// 「開始讀取」就是打開共用的開關；打開之後按鈕消失，裝置先寫「正在讀取…」。
    #[test]
    fn one_button_turns_the_shared_switch_on() {
        let copies = RefCell::new(0);
        let on_event = &mut |event: ManagerHostEvent<'_>| {
            if let ManagerHostEvent::CopyDeviceList(copied) = event {
                *copies.borrow_mut() += 1;
                *copied = Some(3);
            }
            false
        };
        let mut ui = form_ui(&[(TRY_UNVERIFIED_KEY, "false")]);
        ui.set_host_options(lists(true, 3));
        with_runtime(ui, on_event, |rt| {
            assert_eq!(device_hits(&rt.ui), [DeviceHit::Start, DeviceHit::Copy]);
            let (_, help) = describe(&rt.ui, 0, DeviceHit::Start);
            assert!(help.starts_with("PMO P75。"), "{help}");

            assert!(rt.handle_device_click(0, DeviceHit::Start));
            assert_eq!(
                rt.ui.to_result().shared_settings[TRY_UNVERIFIED_KEY],
                "true"
            );
            let now = notes(&rt.ui, 0).expect("內容");
            assert_eq!(now.waiting.len(), 0);
            assert_eq!(now.others[0].1, READING);

            rt.handle_click(HWND::default(), HitId::Device(0, DeviceHit::Copy));
            assert_eq!(*copies.borrow(), 1);
            let banner = rt.ui.status_banner.clone().unwrap_or_default();
            assert!(banner.contains("3 個"), "{banner}");
        });
    }

    /// 同一列依序換成：問題、讀取中、拒絕後的說明、完整方式；每一步都要按下按鈕，也都能停止。
    #[test]
    fn the_receiver_row_changes_with_every_choice() {
        let on_event = &mut |_: ManagerHostEvent<'_>| false;
        let mut ui = form_ui(&[(TRY_UNVERIFIED_KEY, "true"), (RECEIVER_KEY, "off")]);
        let no_rows = std::iter::empty();
        let asks = power_receiver(Some(("off", "原因", "")));
        ui.set_host_options(vec![power_unread(no_rows), asks]);
        with_runtime(ui, on_event, |rt| {
            let title = |rt: &WindowRuntime<'_, '_>| receiver_row(&rt.ui, 0).map(|r| r.title);
            let note = |rt: &WindowRuntime<'_, '_>| receiver_row(&rt.ui, 0).expect("列").note;
            assert_eq!(title(rt), Some("這是 PMO 鍵盤嗎？"));
            // 最上面與「沒有讀到電量的裝置」各一個
            assert_eq!(device_hits(&rt.ui), [DeviceHit::Pmo, DeviceHit::Pmo]);
            assert!(rt.handle_device_click(0, DeviceHit::Pmo));
            assert_eq!(rt.ui.to_result().shared_settings[RECEIVER_KEY], "read");
            assert_eq!(note(rt), READING, "結果還是先前的");

            let refused = |mode| vec![power_receiver(Some((mode, "拒絕", RECEIVER_REFUSED)))];
            rt.ui
                .set_host_options(vec![power_receiver(Some(("read", "", RECEIVER_SILENT)))]);
            assert_eq!(title(rt), Some("PMO 鍵盤（2.4G）沒有回應"));
            let buttons = receiver_row(&rt.ui, 0).expect("列").buttons;
            assert_eq!(buttons.len(), 2, "完整方式與停止");
            rt.ui.set_host_options(refused("read"));
            assert_eq!(title(rt), Some("接收器要先開啟讀取階段才肯回答"));
            let (label, help) = describe(&rt.ui, 0, DeviceHit::Full);
            assert_eq!(label, "改用完整方式讀取");
            assert!(help.contains("結束時鍵盤會把尚未儲存的設定一併存入"));
            assert!(rt.handle_device_click(0, DeviceHit::Full));
            assert_eq!(rt.ui.to_result().shared_settings[RECEIVER_KEY], "full");
            assert!(note(rt).starts_with(READING));
            rt.ui.set_host_options(refused("full"));
            assert!(note(rt).starts_with("拒絕。完整方式"));

            // 拔掉之後仍然可以停止；停止後整列消失
            rt.ui.set_host_options(vec![power_receiver(None)]);
            assert!(note(rt).starts_with("接收器沒有插上"));
            assert!(rt.handle_device_click(0, DeviceHit::Stop));
            assert_eq!(rt.ui.to_result().shared_settings[RECEIVER_KEY], "off");
            assert_eq!(title(rt), None);
        });
    }

    /// 沒有這項設定的小工具不顯示；沒有東西可以複製時沒有按鈕。
    #[test]
    fn other_widgets_and_empty_lists_have_no_buttons() {
        let on_event = &mut |_: ManagerHostEvent<'_>| false;
        let mut other = form_ui(&[]);
        other.set_host_options(lists(true, 3));
        with_runtime(other, on_event, |rt| assert_eq!(device_hits(&rt.ui), []));
        let mut empty = form_ui(&[(TRY_UNVERIFIED_KEY, "false")]);
        empty.set_host_options(lists(false, 0));
        with_runtime(empty, on_event, |rt| assert_eq!(device_hits(&rt.ui), []));
    }
}
