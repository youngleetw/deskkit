//! 資料夾設定列（`presentation = "folder"`）：路徑（過長時省略中間）與「選擇資料夾…」。

#![allow(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;

use deskkit_common::photo_folder::{
    FOLDER_REJECTED, SCAN_NOTE_KEY, elide_middle, is_rejected_folder, scan_note,
};
use deskkit_common::{ConfigPresentation, WidgetConfigField};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use super::{
    ButtonKind, CAPTION_LINE_H, CARD_PAD, FieldRow, HitId, HitZone, WindowRuntime, ManagerUiState,
    PageCtx, TEXT_VALUE_MAX_W, button_width, draw_ui_text, measure_ui_text,
};
use crate::RenderError;

const PICK_LABEL: &str = "選擇資料夾…";
const NOT_SET: &str = "尚未選擇";

/// 這個設定是不是資料夾。
pub(super) fn is_folder(ui: &ManagerUiState, w_idx: usize, key: &str) -> bool {
    ui.widgets
        .get(w_idx)
        .and_then(|e| e.manifest.config.iter().find(|f| f.key == key))
        .is_some_and(|f| f.effective_presentation() == ConfigPresentation::Folder)
}

/// 顯示的路徑：放不下時省略中間。
fn shown_path(page: &PageCtx<'_>, value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        return NOT_SET.to_string();
    }
    elide_middle(value, |text| {
        measure_ui_text(page.dwrite(), text, 13.0, 400) + 2.0 <= TEXT_VALUE_MAX_W
    })
}

/// 補充說明與右側控制項的寬度。
pub(super) fn measure(
    page: &PageCtx<'_>,
    values: &BTreeMap<String, String>,
    value: &str,
) -> (Option<String>, f32) {
    let note = values
        .get(SCAN_NOTE_KEY)
        .filter(|_| !value.trim().is_empty())
        .and_then(|v| scan_note(v));
    let path = measure_ui_text(page.dwrite(), &shown_path(page, value), 13.0, 400) + 2.0;
    (note, button_width(page.dwrite(), PICK_LABEL) + 10.0 + path)
}

/// 畫出整列。
///
/// # Safety
/// 呼叫端確保位於有效的 Direct2D 繪製階段。
pub(super) unsafe fn paint(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    (row, y): (&FieldRow<'_>, f32),
    value: &str,
    note: Option<&str>,
) -> Result<(), RenderError> {
    let field: &WidgetConfigField = row.field;
    let right = page.x1 - CARD_PAD;
    let label_row = FieldRow {
        field,
        control: row.control.clone(),
        label_right: row.label_right,
        caption_lines: row.caption_lines,
        height: row.height - if note.is_some() { CAPTION_LINE_H } else { 0.0 },
    };
    // SAFETY: 由呼叫端保證。
    unsafe {
        let id = HitId::ConfigTextEdit(w_idx, field.key.clone());
        let hovered = ui.hovered.as_ref() == Some(&id);
        let button = page.button_right(
            right,
            y,
            row.height,
            PICK_LABEL,
            ButtonKind::Normal,
            hovered,
        )?;
        page.field_label(y, &label_row, &field.label)?;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &shown_path(page, value),
            13.0,
            400,
            D2D_RECT_F {
                left: row.label_right + 12.0,
                top: y,
                right: button.left - 10.0,
                bottom: y + row.height,
            },
            page.colors.text_secondary,
            2,
        )?;
        if let Some(note) = note {
            let top = y + label_row.height - 7.0;
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                note,
                12.0,
                400,
                D2D_RECT_F {
                    left: page.x0 + CARD_PAD,
                    top,
                    right: row.label_right,
                    bottom: top + CAPTION_LINE_H,
                },
                page.colors.text_secondary,
                0,
            )?;
        }
        ui.hits.push(HitZone { id, rect: button });
    }
    Ok(())
}

impl WindowRuntime<'_, '_> {
    /// 選好資料夾：寫入設定；不能用的資料夾只顯示說明。回傳設定是否改變。
    pub(super) fn config_folder_picked(&mut self, w_idx: usize, key: &str, path: &Path) -> bool {
        if is_rejected_folder(path) {
            self.ui.status_banner = Some(FOLDER_REJECTED.to_string());
            return false;
        }
        let Some(entry) = self.ui.widgets.get_mut(w_idx) else {
            return false;
        };
        let value = path.to_string_lossy().into_owned();
        entry.config_values.remove(SCAN_NOTE_KEY);
        entry.config_values.insert(key.to_string(), value);
        self.ui
            .config_dirty_widgets
            .insert(entry.instance_key.clone());
        self.ui.status_banner = Some("已更新設定".to_string());
        true
    }
}
