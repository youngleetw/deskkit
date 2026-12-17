//! 非常駐「DeskKit 管理中心」視窗（透過右下角系統匣左鍵或右鍵選單按需開啟，關閉即銷毀，零常駐記憶體）。
//!
//! 嚴格遵守 `ENGINEERING_STANDARDS.md` 第 4.4 節：
//! 桌面卡片維持 macOS 極致簡約設計，所有進階控制選項（外觀主題、小工具顯示開關、時鐘農曆/秒數、
//! 網路單位/隱私/複製 IP、磁碟顯示模式、番茄鐘模式/重置、便條新增/清除、多螢幕排版重設與系統快捷動作）
//! 皆收容於本標準 Win32 控制項視窗，用完即關不佔用常駐記憶體與 GDI/USER 物件。

#![allow(unsafe_code)]

use std::ffi::c_void;

use deskkit_common::ThemeMode;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{DEFAULT_GUI_FONT, GetStockObject};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_GROUPBOX, BS_PUSHBUTTON,
    CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, GWLP_USERDATA, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HMENU, MSG, RegisterClassExW,
    SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL, SendMessageW, SetForegroundWindow, SetWindowLongPtrW,
    ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_NCCREATE,
    WM_SETFONT, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_CLIENTEDGE, WS_POPUPWINDOW,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::layout_store::WidgetPreferences;

pub(crate) const MANAGER_WINDOW_CLASS: PCWSTR = w!("DeskKitManagerWindowClass");
/// 舊版管理對話框視窗的類別名稱（前景判斷用，見 `occlusion::classify_foreground`）。
pub const MANAGER_DIALOG_CLASS_NAME: &str = "DeskKitManagerWindowClass";
const BST_CHECKED_VAL: usize = 1;

const ID_COMBO_THEME: usize = 3001;
const ID_CHK_LOCKED: usize = 3002;
const ID_CHK_HIDDEN: usize = 3003;
const ID_BTN_RESET_LAYOUT: usize = 3004;

const ID_CHK_WIDGET_BASE: usize = 3100; // 3100..3107 for 8 official widgets

const ID_CHK_CLOCK_24H: usize = 3201;
const ID_CHK_CLOCK_SECONDS: usize = 3202;
const ID_CHK_CLOCK_LUNAR: usize = 3203;
const ID_CHK_NET_DECIMAL: usize = 3204;
const ID_CHK_NET_PRIVACY: usize = 3205;
const ID_BTN_COPY_IP: usize = 3206;
const ID_CHK_STORAGE_FREE: usize = 3207;
const ID_COMBO_POMODORO: usize = 3208;
const ID_BTN_POMODORO_RESET: usize = 3209;

const ID_EDIT_NOTE: usize = 3301;
const ID_BTN_NOTE_ADD: usize = 3302;
const ID_BTN_NOTE_CLEAR: usize = 3303;
const ID_BTN_TASKMGR: usize = 3304;
const ID_BTN_LOCK_PC: usize = 3305;

const ID_BTN_APPLY: usize = 1; // IDOK
const ID_BTN_CANCEL: usize = 2; // IDCANCEL

/// 8 個官方小工具的固定清單（stem + 繁體中文顯示名稱）。
pub const MANAGER_WIDGET_ITEMS: [(&str, &str); 8] = [
    ("widget_system_usage", "系統使用量 (CPU / RAM)"),
    ("widget_network_status", "網路狀態 (上下傳速率)"),
    ("widget_storage", "磁碟儲存空間"),
    ("widget_battery", "電池與健康狀態"),
    ("widget_clock", "時鐘 / 農曆與世界時鐘"),
    ("widget_pomodoro", "專注番茄鐘"),
    ("widget_notes", "快速便條與待辦"),
    ("widget_quick_actions", "音量與系統控制"),
];

/// 開啟管理中心時傳入的目前狀態快照。
#[derive(Debug, Clone)]
pub struct ManagerDialogInput {
    /// 目前主題模式
    pub theme: ThemeMode,
    /// 是否鎖定小工具拖移
    pub locked: bool,
    /// 是否暫時隱藏全部小工具
    pub hidden_all: bool,
    /// 目前已啟用的小工具 stem 清單
    pub enabled_stems: Vec<String>,
    /// 各小工具細項偏好
    pub prefs: WidgetPreferences,
    /// 多螢幕拓撲與解析度摘要文字
    pub topology_summary: String,
    /// 本機內網 IPv4（若有，供管理頁面一鍵複製）
    pub local_ipv4: Option<String>,
}

/// 使用者於管理中心確認套用後回傳之更新狀態與一次性操作請求。
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct ManagerDialogResult {
    /// 選定的主題
    pub theme: ThemeMode,
    /// 是否鎖定位置
    pub locked: bool,
    /// 是否隱藏全部小工具
    pub hidden_all: bool,
    /// 勾選啟用的小工具 stem 清單（至少保留 1 個）
    pub enabled_stems: Vec<String>,
    /// 更新後的小工具偏好
    pub prefs: WidgetPreferences,
    /// 是否要求重設所有螢幕的預設排版
    pub reset_layout: bool,
    /// 是否要求重置番茄鐘計時
    pub reset_pomodoro: bool,
    /// 是否要求清除已完成待辦項目
    pub clear_done_notes: bool,
    /// 透過管理頁輸入框新增的待辦文字清單
    pub added_notes: Vec<String>,
}

#[allow(clippy::struct_excessive_bools)]
struct ManagerState {
    theme_combo: HWND,
    chk_locked: HWND,
    chk_hidden: HWND,
    widget_chks: [HWND; 8],
    chk_clock_24h: HWND,
    chk_clock_sec: HWND,
    chk_clock_lunar: HWND,
    chk_net_decimal: HWND,
    chk_net_privacy: HWND,
    chk_storage_free: HWND,
    combo_pomodoro: HWND,
    edit_note: HWND,
    local_ipv4: Option<String>,
    reset_layout: bool,
    reset_pomodoro: bool,
    clear_done_notes: bool,
    added_notes: Vec<String>,
    accepted: bool,
    done: bool,
}

/// 按需顯示非常駐「DeskKit 管理中心」視窗；使用者按「套用並關閉」回傳 `Some(ManagerDialogResult)`，按取消或關閉回傳 `None`。
///
/// 關閉前保證呼叫 `DestroyWindow` 與釋放全部狀態，零常駐記憶體與控制代碼洩漏。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn show_manager_dialog(input: &ManagerDialogInput) -> Option<ManagerDialogResult> {
    // SAFETY: 所有 Win32 視窗控制項皆於本函式結束前 `DestroyWindow`，`state_ptr` 嚴格成對釋放。
    unsafe {
        let hinstance = GetModuleHandleW(PCWSTR::null()).ok()?;
        let wc = WNDCLASSEXW {
            cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
            lpfnWndProc: Some(manager_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: MANAGER_WINDOW_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&raw const wc);

        let state = Box::new(ManagerState {
            theme_combo: HWND::default(),
            chk_locked: HWND::default(),
            chk_hidden: HWND::default(),
            widget_chks: [HWND::default(); 8],
            chk_clock_24h: HWND::default(),
            chk_clock_sec: HWND::default(),
            chk_clock_lunar: HWND::default(),
            chk_net_decimal: HWND::default(),
            chk_net_privacy: HWND::default(),
            chk_storage_free: HWND::default(),
            combo_pomodoro: HWND::default(),
            edit_note: HWND::default(),
            local_ipv4: input.local_ipv4.clone(),
            reset_layout: false,
            reset_pomodoro: false,
            clear_done_notes: false,
            added_notes: Vec::new(),
            accepted: false,
            done: false,
        });
        let state_ptr = Box::into_raw(state);

        let dlg_w = 560;
        let dlg_h = 590;
        let x = ((GetSystemMetrics(SM_CXSCREEN) - dlg_w) / 2).max(20);
        let y = ((GetSystemMetrics(SM_CYSCREEN) - dlg_h) / 2).max(20);

        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            MANAGER_WINDOW_CLASS,
            w!("DeskKit 管理中心 — 小工具與多螢幕設定"),
            WS_POPUPWINDOW | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x,
            y,
            dlg_w,
            dlg_h,
            None,
            None,
            Some(hinstance.into()),
            Some(state_ptr.cast::<c_void>()),
        ) {
            Ok(h) if !h.0.is_null() => h,
            _ => {
                drop(Box::from_raw(state_ptr));
                return None;
            }
        };

        let font = GetStockObject(DEFAULT_GUI_FONT);
        let hinst_opt = Some(hinstance.into());

        // ─── 區塊 1：外觀與多螢幕佈局 ───
        create_group(hwnd, hinst_opt, font, "外觀與多螢幕佈局", 14, 10, 516, 118);
        create_label(
            hwnd,
            hinst_opt,
            font,
            &input.topology_summary,
            28,
            32,
            488,
            20,
        );
        create_label(hwnd, hinst_opt, font, "卡片主題：", 28, 60, 74, 22);

        let theme_combo = create_combo(hwnd, hinst_opt, font, ID_COMBO_THEME, 104, 56, 210, 140);
        for item in [
            deskkit_common::ui_copy::theme_mode_label(ThemeMode::Dark),
            deskkit_common::ui_copy::theme_mode_label(ThemeMode::Light),
            deskkit_common::ui_copy::theme_mode_label(ThemeMode::Tinted),
            deskkit_common::ui_copy::theme_mode_label(ThemeMode::HighContrast),
        ] {
            let w_item = HSTRING::from(item);
            let _ = SendMessageW(
                theme_combo,
                CB_ADDSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(w_item.as_ptr() as isize)),
            );
        }
        let theme_idx = match input.theme {
            ThemeMode::Dark => 0,
            ThemeMode::Light => 1,
            ThemeMode::Tinted => 2,
            ThemeMode::HighContrast => 3,
        };
        let _ = SendMessageW(
            theme_combo,
            CB_SETCURSEL,
            Some(WPARAM(theme_idx)),
            Some(LPARAM(0)),
        );
        (*state_ptr).theme_combo = theme_combo;

        create_button(
            hwnd,
            hinst_opt,
            font,
            ID_BTN_RESET_LAYOUT,
            "重設多螢幕排版",
            340,
            55,
            174,
            26,
            false,
        );

        let chk_locked = create_checkbox(
            hwnd,
            hinst_opt,
            font,
            ID_CHK_LOCKED,
            "鎖定小工具位置（防止誤拖）",
            28,
            92,
            230,
            22,
            input.locked,
        );
        let chk_hidden = create_checkbox(
            hwnd,
            hinst_opt,
            font,
            ID_CHK_HIDDEN,
            "暫時隱藏所有小工具 (Ctrl+Alt+H)",
            274,
            92,
            242,
            22,
            input.hidden_all,
        );
        (*state_ptr).chk_locked = chk_locked;
        (*state_ptr).chk_hidden = chk_hidden;

        // ─── 區塊 2：桌面顯示的小工具（自由開關） ───
        create_group(
            hwnd,
            hinst_opt,
            font,
            "顯示於桌面的小工具（簡約 macOS 風格）",
            14,
            136,
            516,
            128,
        );
        for (idx, &(stem, label)) in MANAGER_WIDGET_ITEMS.iter().enumerate() {
            let col = i32::try_from(idx % 2).unwrap_or(0);
            let row = i32::try_from(idx / 2).unwrap_or(0);
            let checked =
                input.enabled_stems.is_empty() || input.enabled_stems.iter().any(|s| s == stem);
            let chk = create_checkbox(
                hwnd,
                hinst_opt,
                font,
                ID_CHK_WIDGET_BASE + idx,
                label,
                28 + col * 248,
                160 + row * 24,
                236,
                22,
                checked,
            );
            (*state_ptr).widget_chks[idx] = chk;
        }

        // ─── 區塊 3：各小工具細項控制（自桌面卡片移入集中管理） ───
        create_group(
            hwnd,
            hinst_opt,
            font,
            "小工具細項設定與進階控制",
            14,
            272,
            516,
            134,
        );
        (*state_ptr).chk_clock_24h = create_checkbox(
            hwnd,
            hinst_opt,
            font,
            ID_CHK_CLOCK_24H,
            "時鐘：24 小時制",
            28,
            296,
            148,
            22,
            input.prefs.clock_use_24h,
        );
        (*state_ptr).chk_clock_sec = create_checkbox(
            hwnd,
            hinst_opt,
            font,
            ID_CHK_CLOCK_SECONDS,
            "時鐘：顯示秒數",
            188,
            296,
            148,
            22,
            input.prefs.clock_show_seconds,
        );
        (*state_ptr).chk_clock_lunar = create_checkbox(
            hwnd,
            hinst_opt,
            font,
            ID_CHK_CLOCK_LUNAR,
            "時鐘：顯示農曆干支",
            348,
            296,
            166,
            22,
            input.prefs.clock_show_lunar,
        );

        (*state_ptr).chk_net_decimal = create_checkbox(
            hwnd,
            hinst_opt,
            font,
            ID_CHK_NET_DECIMAL,
            "網路：Mbps 單位",
            28,
            326,
            148,
            22,
            input.prefs.network_decimal_bits,
        );
        (*state_ptr).chk_net_privacy = create_checkbox(
            hwnd,
            hinst_opt,
            font,
            ID_CHK_NET_PRIVACY,
            "網路：隱私遮罩",
            188,
            326,
            148,
            22,
            input.prefs.network_privacy_mask,
        );
        create_button(
            hwnd,
            hinst_opt,
            font,
            ID_BTN_COPY_IP,
            "複製內網 IP",
            348,
            323,
            166,
            25,
            false,
        );

        (*state_ptr).chk_storage_free = create_checkbox(
            hwnd,
            hinst_opt,
            font,
            ID_CHK_STORAGE_FREE,
            "磁碟：顯示剩餘空間",
            28,
            360,
            160,
            22,
            input.prefs.storage_show_free,
        );
        create_label(hwnd, hinst_opt, font, "番茄鐘：", 196, 362, 58, 20);
        let combo_pomo = create_combo(hwnd, hinst_opt, font, ID_COMBO_POMODORO, 256, 358, 128, 110);
        for phase_label in ["專注 25 分", "短休 5 分", "長休 15 分"] {
            let w_p = HSTRING::from(phase_label);
            let _ = SendMessageW(
                combo_pomo,
                CB_ADDSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(w_p.as_ptr() as isize)),
            );
        }
        let _ = SendMessageW(
            combo_pomo,
            CB_SETCURSEL,
            Some(WPARAM(usize::from(input.prefs.pomodoro_phase.min(2)))),
            Some(LPARAM(0)),
        );
        (*state_ptr).combo_pomodoro = combo_pomo;
        create_button(
            hwnd,
            hinst_opt,
            font,
            ID_BTN_POMODORO_RESET,
            "重置番茄鐘",
            394,
            357,
            120,
            25,
            false,
        );

        // ─── 區塊 4：待辦便條輸入與系統工具 ───
        create_group(
            hwnd,
            hinst_opt,
            font,
            "待辦便條管理與系統快捷工具",
            14,
            414,
            516,
            86,
        );
        let edit_note = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            w!("EDIT"),
            PCWSTR::null(),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_TABSTOP
                | WINDOW_STYLE(u32::try_from(ES_AUTOHSCROLL).unwrap_or(0)),
            28,
            438,
            262,
            25,
            Some(hwnd),
            Some(HMENU(ID_EDIT_NOTE as *mut c_void)),
            hinst_opt,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            edit_note,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        (*state_ptr).edit_note = edit_note;

        create_button(
            hwnd,
            hinst_opt,
            font,
            ID_BTN_NOTE_ADD,
            "+ 新增待辦",
            298,
            437,
            102,
            26,
            false,
        );
        create_button(
            hwnd,
            hinst_opt,
            font,
            ID_BTN_NOTE_CLEAR,
            "清除已完成",
            408,
            437,
            106,
            26,
            false,
        );

        create_button(
            hwnd,
            hinst_opt,
            font,
            ID_BTN_TASKMGR,
            "開啟工作管理員",
            28,
            469,
            136,
            24,
            false,
        );
        create_button(
            hwnd,
            hinst_opt,
            font,
            ID_BTN_LOCK_PC,
            "立即鎖定螢幕",
            174,
            469,
            126,
            24,
            false,
        );

        // ─── 底部動作按鈕 ───
        create_button(
            hwnd,
            hinst_opt,
            font,
            ID_BTN_APPLY,
            "套用並關閉",
            316,
            512,
            106,
            30,
            true,
        );
        create_button(
            hwnd,
            hinst_opt,
            font,
            ID_BTN_CANCEL,
            "取消",
            432,
            512,
            98,
            30,
            false,
        );

        let _ = EnableWindow(hwnd, true);
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(edit_note));

        let mut msg = MSG::default();
        while !(*state_ptr).done && GetMessageW(&raw mut msg, None, 0, 0).as_bool() {
            const WM_KEYDOWN: u32 = 0x0100;
            const VK_ESCAPE: usize = 0x1B;
            if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_ESCAPE {
                let _ = SendMessageW(
                    hwnd,
                    WM_COMMAND,
                    Some(WPARAM(ID_BTN_CANCEL)),
                    Some(LPARAM(0)),
                );
                continue;
            }
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }

        let out = if (*state_ptr).accepted {
            Some(collect_dialog_result(&*state_ptr))
        } else {
            None
        };

        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
        drop(Box::from_raw(state_ptr));
        out
    }
}

unsafe fn collect_dialog_result(state: &ManagerState) -> ManagerDialogResult {
    // SAFETY: 所有控制項 HWND 於 `DestroyWindow` 呼叫前皆有效。
    unsafe {
        let theme_sel = SendMessageW(
            state.theme_combo,
            CB_GETCURSEL,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        )
        .0;
        let theme = match theme_sel {
            1 => ThemeMode::Light,
            2 => ThemeMode::Tinted,
            3 => ThemeMode::HighContrast,
            _ => ThemeMode::Dark,
        };

        let mut enabled_stems = Vec::new();
        for (idx, &(stem, _)) in MANAGER_WIDGET_ITEMS.iter().enumerate() {
            if is_checked(state.widget_chks[idx]) {
                enabled_stems.push(stem.to_string());
            }
        }
        if enabled_stems.is_empty() {
            enabled_stems.push("widget_clock".to_string());
        }

        let pomo_sel = SendMessageW(
            state.combo_pomodoro,
            CB_GETCURSEL,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        )
        .0;
        let pomodoro_phase = u8::try_from(pomo_sel.clamp(0, 2)).unwrap_or(0);

        let mut added_notes = state.added_notes.clone();
        if let Some(pending) = read_edit_text(state.edit_note) {
            added_notes.push(pending);
        }

        ManagerDialogResult {
            theme,
            locked: is_checked(state.chk_locked),
            hidden_all: is_checked(state.chk_hidden),
            enabled_stems,
            prefs: WidgetPreferences {
                clock_use_24h: is_checked(state.chk_clock_24h),
                clock_show_seconds: is_checked(state.chk_clock_sec),
                clock_show_lunar: is_checked(state.chk_clock_lunar),
                network_decimal_bits: is_checked(state.chk_net_decimal),
                network_privacy_mask: is_checked(state.chk_net_privacy),
                storage_show_free: is_checked(state.chk_storage_free),
                pomodoro_phase,
            },
            reset_layout: state.reset_layout,
            reset_pomodoro: state.reset_pomodoro,
            clear_done_notes: state.clear_done_notes,
            added_notes,
        }
    }
}

unsafe fn is_checked(hwnd: HWND) -> bool {
    // SAFETY: 傳入有效 Win32 CHECKBOX HWND。
    unsafe {
        usize::try_from(SendMessageW(hwnd, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))).0)
            .unwrap_or(0)
            == BST_CHECKED_VAL
    }
}

unsafe fn read_edit_text(edit: HWND) -> Option<String> {
    // SAFETY: 傳入有效 Win32 EDIT HWND。
    unsafe {
        let len = GetWindowTextLengthW(edit);
        if len <= 0 {
            return None;
        }
        let cap = usize::try_from(len).unwrap_or(0).saturating_add(1);
        let mut buf = vec![0u16; cap];
        let copied = GetWindowTextW(edit, &mut buf);
        let text = String::from_utf16_lossy(&buf[..usize::try_from(copied).unwrap_or(0)])
            .trim()
            .to_string();
        (!text.is_empty()).then_some(text)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_group(
    parent: HWND,
    hinst: Option<windows::Win32::Foundation::HINSTANCE>,
    font: windows::Win32::Graphics::Gdi::HGDIOBJ,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let w_text = HSTRING::from(text);
    // SAFETY: 建立標準 Win32 `BUTTON (BS_GROUPBOX)` 子控制項。
    unsafe {
        if let Ok(ctrl) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            PCWSTR(w_text.as_ptr()),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(u32::try_from(BS_GROUPBOX).unwrap_or(7)),
            x,
            y,
            w,
            h,
            Some(parent),
            None,
            hinst,
            None,
        ) {
            let _ = SendMessageW(
                ctrl,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_label(
    parent: HWND,
    hinst: Option<windows::Win32::Foundation::HINSTANCE>,
    font: windows::Win32::Graphics::Gdi::HGDIOBJ,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    let w_text = HSTRING::from(text);
    // SAFETY: 建立標準 Win32 `STATIC` 子控制項。
    unsafe {
        if let Ok(ctrl) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            PCWSTR(w_text.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            x,
            y,
            w,
            h,
            Some(parent),
            None,
            hinst,
            None,
        ) {
            let _ = SendMessageW(
                ctrl,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_checkbox(
    parent: HWND,
    hinst: Option<windows::Win32::Foundation::HINSTANCE>,
    font: windows::Win32::Graphics::Gdi::HGDIOBJ,
    id: usize,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    checked: bool,
) -> HWND {
    let w_text = HSTRING::from(text);
    // SAFETY: 建立標準 Win32 `BS_AUTOCHECKBOX` 控制項。
    unsafe {
        let ctrl = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            PCWSTR(w_text.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WINDOW_STYLE(u32::try_from(BS_AUTOCHECKBOX).unwrap_or(3)),
            x,
            y,
            w,
            h,
            Some(parent),
            Some(HMENU(id as *mut c_void)),
            hinst,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            ctrl,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        if checked {
            let _ = SendMessageW(
                ctrl,
                BM_SETCHECK,
                Some(WPARAM(BST_CHECKED_VAL)),
                Some(LPARAM(0)),
            );
        }
        ctrl
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_combo(
    parent: HWND,
    hinst: Option<windows::Win32::Foundation::HINSTANCE>,
    font: windows::Win32::Graphics::Gdi::HGDIOBJ,
    id: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> HWND {
    // SAFETY: 建立標準 Win32 `COMBOBOX (CBS_DROPDOWNLIST)` 控制項。
    unsafe {
        let ctrl = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("COMBOBOX"),
            PCWSTR::null(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WINDOW_STYLE(u32::try_from(CBS_DROPDOWNLIST).unwrap_or(3)),
            x,
            y,
            w,
            h,
            Some(parent),
            Some(HMENU(id as *mut c_void)),
            hinst,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            ctrl,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        ctrl
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_button(
    parent: HWND,
    hinst: Option<windows::Win32::Foundation::HINSTANCE>,
    font: windows::Win32::Graphics::Gdi::HGDIOBJ,
    id: usize,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    is_default: bool,
) {
    let w_text = HSTRING::from(text);
    let style = if is_default {
        u32::try_from(BS_DEFPUSHBUTTON).unwrap_or(1)
    } else {
        u32::try_from(BS_PUSHBUTTON).unwrap_or(0)
    };
    // SAFETY: 建立標準 Win32 `BUTTON` 子控制項。
    unsafe {
        if let Ok(ctrl) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            PCWSTR(w_text.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(style),
            x,
            y,
            w,
            h,
            Some(parent),
            Some(HMENU(id as *mut c_void)),
            hinst,
            None,
        ) {
            let _ = SendMessageW(
                ctrl,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
    }
}

unsafe extern "system" fn manager_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 所有指標均驗證非空並與 `show_manager_dialog` 生命週期一致。
    unsafe {
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            if !cs.is_null() && !(*cs).lpCreateParams.is_null() {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
            }
        }

        let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ManagerState;
        if !state_ptr.is_null() {
            let state = &mut *state_ptr;
            match msg {
                WM_COMMAND => {
                    let cmd_id = wparam.0 & 0xFFFF;
                    match cmd_id {
                        ID_BTN_APPLY => {
                            state.accepted = true;
                            state.done = true;
                            return LRESULT(0);
                        }
                        ID_BTN_CANCEL => {
                            state.done = true;
                            return LRESULT(0);
                        }
                        ID_BTN_RESET_LAYOUT => {
                            state.reset_layout = true;
                            return LRESULT(0);
                        }
                        ID_BTN_POMODORO_RESET => {
                            state.reset_pomodoro = true;
                            return LRESULT(0);
                        }
                        ID_BTN_COPY_IP => {
                            if let Some(ref ip) = state.local_ipv4 {
                                let _ = crate::actions::write_clipboard_text(ip);
                            }
                            return LRESULT(0);
                        }
                        ID_BTN_NOTE_ADD => {
                            if let Some(text) = read_edit_text(state.edit_note) {
                                state.added_notes.push(text);
                                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(
                                    state.edit_note,
                                    w!(""),
                                );
                            }
                            return LRESULT(0);
                        }
                        ID_BTN_NOTE_CLEAR => {
                            state.clear_done_notes = true;
                            return LRESULT(0);
                        }
                        ID_BTN_TASKMGR => {
                            let _ = crate::actions::open_task_manager();
                            return LRESULT(0);
                        }
                        ID_BTN_LOCK_PC => {
                            let _ = crate::actions::lock_workstation();
                            return LRESULT(0);
                        }
                        _ => {}
                    }
                }
                WM_CLOSE => {
                    state.done = true;
                    return LRESULT(0);
                }
                _ => {}
            }
        }

        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}
