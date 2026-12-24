//! 對話框的視窗：建立、位置、輸入、背景檢查與關閉。
//!
//! 畫面由 [`super::paint`] 畫在 DirectComposition 表面上；上面疊著原生控制項：
//!
//! - 文字欄位是 [`InlineTextField`]（輸入法、選取、剪貼簿由系統處理）；
//! - 每顆按鈕背後有一個完全透明的 `BUTTON`，訊息行背後有一個透明的 `STATIC`：鍵盤焦點、名稱與停用狀態
//!   交給系統的無障礙實作，滑鼠則穿過它們由本視窗處理。
//!
//! 系統的選擇視窗會跑自己的訊息迴圈並再次進入視窗程序，所以任何巢狀迴圈期間都不借用 [`Sheet`]。

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HDC, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    MonitorFromWindow, ScreenToClient, SetBkColor, SetTextColor, ValidateRect,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CLSID_AccPropServices, IAccPropServices, LiveSetting_Property_GUID, NotifyWinEvent, Polite,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, GetKeyState, IsWindowEnabled, ReleaseCapture, SetCapture, SetFocus,
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    BN_CLICKED, CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EN_CHANGE, EN_SETFOCUS, EnumThreadWindows, GW_OWNER, GWLP_USERDATA, GetCursorPos, GetMessageW,
    GetWindow, GetWindowLongPtrW, GetWindowRect, HMENU, HTCAPTION, HTCLIENT, HTTRANSPARENT,
    IDC_ARROW, IDCANCEL, IsWindowVisible, KillTimer, LWA_ALPHA, LoadCursorW, MSG, PostMessageW,
    PostQuitMessage, RegisterClassExW, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow,
    SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, TranslateMessage, WINDOW_STYLE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE,
    WM_COMMAND, WM_CTLCOLOREDIT, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_NCHITTEST, WM_NCRBUTTONUP, WM_PAINT, WM_QUIT,
    WM_SETFOCUS, WM_SYSCOLORCHANGE, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};
use windows::core::{BOOL, HSTRING, PCWSTR, w};
use windows_numerics::Matrix3x2;

use super::super::colors::{HighContrastPalette, ManagerColors};
use super::super::gallery_paint::search_fill;
use super::super::inline_field::{
    InlineTextField, LAYERED_CHILD, WM_APP_INLINE_KEY, inline_edit_text_rect,
};
use super::super::search_field::SearchStyle;
use super::model::{Control, Effect, Layout, Message, Model, PxRect, entrance, place};
use super::paint::{MARGIN, colors_for, layout_for, paint};
use super::{SheetRequest, TargetInspect};
use crate::device::SharedGpuDevice;
use crate::focus::FocusRect;
use crate::painter::WidgetSurface;
use crate::{RenderError, TileImage};

/// 背景檢查有結果了。
const WM_APP_INSPECTED: u32 = WM_APP + 0x0160;
/// 開啟系統的選擇視窗（`wParam` = 1 選資料夾）：離開目前的訊息處理後才開。
const WM_APP_PICK: u32 = WM_APP + 0x0161;
/// `WM_MOUSELEAVE`／`WM_THEMECHANGED`：windows crate 只在未啟用的功能中提供。
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_THEMECHANGED: u32 = 0x031A;
const TIMER_ENTRANCE: usize = 1;
const TIMER_CHECK: usize = 2;
const TIMER_CLOSE_PICKER: usize = 3;
const BUTTON_SUBCLASS: usize = 0x05EC;
const OBJID_CLIENT: i32 = -4;
const EVENT_OBJECT_LIVEREGIONCHANGED: u32 = 0x8019;

/// 對話框執行緒與 UI 執行緒之間的狀態。
#[derive(Default)]
struct Link {
    /// 開著的視窗（`HWND` 數值；0 = 還沒建立或已關閉）
    window: AtomicIsize,
    cancelled: AtomicBool,
}

impl Link {
    /// 視窗已建立。已經要求取消時立即關閉（取消可能比視窗建立還早）。
    fn opened(&self, hwnd: HWND) {
        self.window.store(hwnd.0 as isize, Ordering::SeqCst);
        if self.cancelled.load(Ordering::SeqCst) {
            self.close();
        }
    }

    fn close(&self) {
        let window = self.window.load(Ordering::SeqCst);
        if window != 0 {
            post(HWND(window as *mut _), WM_CLOSE, 0);
        }
    }
}

/// 開著的對話框（在自己的執行緒上）。丟掉它會關閉視窗。
pub struct OpenSheet {
    result: Receiver<Option<String>>,
    link: Arc<Link>,
}

/// [`OpenSheet::poll`] 的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SheetPoll {
    /// 使用者還在輸入
    Open,
    /// 已關閉；取消時為 `None`
    Closed(Option<String>),
}

impl OpenSheet {
    /// 使用者輸入了什麼（不等待）。
    #[must_use]
    pub fn poll(&self) -> SheetPoll {
        match self.result.try_recv() {
            // 取消之後才送出的內容不算
            Ok(text) => {
                SheetPoll::Closed(text.filter(|_| !self.link.cancelled.load(Ordering::SeqCst)))
            }
            Err(TryRecvError::Empty) => SheetPoll::Open,
            Err(TryRecvError::Disconnected) => SheetPoll::Closed(None),
        }
    }

    /// 帶到前景（使用者又要求了一次）。
    pub fn focus(&self) {
        let window = self.link.window.load(Ordering::SeqCst);
        if window != 0 {
            // SAFETY: 本行程的視窗；剛好已銷毀時呼叫失敗並被忽略。
            unsafe {
                let _ = SetForegroundWindow(HWND(window as *mut _));
            }
        }
    }

    /// 關閉（連同開著的檔案選擇視窗），不採用已輸入的內容。不等待。
    pub fn cancel(&self) {
        self.link.cancelled.store(true, Ordering::SeqCst);
        self.link.close();
    }

    /// 測試宿主的處理流程用：不顯示視窗，由傳回的傳送端決定結果。
    #[doc(hidden)]
    #[must_use]
    pub fn scripted() -> (Sender<Option<String>>, Self) {
        let (tx, result) = mpsc::channel();
        (
            tx,
            Self {
                result,
                link: Arc::default(),
            },
        )
    }
}

impl Drop for OpenSheet {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// 在自己的執行緒上開啟對話框並立即返回，置中在 `card`（`HWND` 數值；0 = 滑鼠所在的螢幕）；關閉時呼叫
/// `wake`。不以卡片為擁有者：跨執行緒的擁有者會把兩條執行緒的輸入佇列綁在一起。無法建立執行緒時回傳 `None`。
#[must_use]
pub fn open_sheet(
    request: SheetRequest,
    card: isize,
    wake: impl FnOnce() + Send + 'static,
) -> Option<OpenSheet> {
    let (tx, result) = mpsc::channel();
    let link = Arc::new(Link::default());
    let thread_link = Arc::clone(&link);
    std::thread::Builder::new()
        .name("deskkit-sheet".to_string())
        .spawn(move || {
            let text = {
                let _com = ComApartment::enter();
                SharedGpuDevice::new().and_then(|gpu| {
                    let anchor = as_window(card);
                    run(&gpu, request, None, anchor, Some(&thread_link))
                })
            };
            let text = text.unwrap_or_else(|err| {
                tracing::warn!(error = %err, "無法顯示對話框");
                None
            });
            let _ = tx.send(text);
            wake();
        })
        .inspect_err(|err| tracing::warn!(error = %err, "無法建立對話框執行緒"))
        .ok()?;
    Some(OpenSheet { result, link })
}

/// 以 `owner` 為擁有者顯示對話框並等到關閉（期間 `owner` 不能操作，由它的計時器推進桌面）。
/// 取消或無法顯示時回傳 `None`。
pub(in crate::manager_center) fn show_sheet(
    gpu: &SharedGpuDevice,
    owner: HWND,
    request: SheetRequest,
) -> Option<String> {
    run(gpu, request, Some(owner), Some(owner), None).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "無法顯示對話框");
        None
    })
}

/// 關閉 `owner` 開著的對話框或選擇視窗（沒有就不做事）。選擇視窗上面還有詢問視窗時一次關一層，由呼叫端
/// 重複呼叫直到關完。管理中心的陰影等裝飾視窗也以它為擁有者，但不理會這個訊息。
pub(in crate::manager_center) fn dismiss_popup(owner: HWND) {
    // SAFETY: 只列舉本執行緒的視窗；回呼不展開例外，也不保留參數。
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(dismiss_if_owned),
            LPARAM(owner.0 as isize),
        );
    }
}

unsafe extern "system" fn dismiss_if_owned(hwnd: HWND, owner: LPARAM) -> BOOL {
    // SAFETY: 由系統以有效的視窗代碼呼叫；只查詢視窗關係。
    unsafe {
        if IsWindowVisible(hwnd).as_bool() && IsWindowEnabled(hwnd).as_bool() {
            let mut above = GetWindow(hwnd, GW_OWNER);
            while let Some(window) = above.ok().filter(|w| !w.is_invalid()) {
                if window.0 as isize == owner.0 {
                    post(hwnd, WM_COMMAND, usize::try_from(IDCANCEL.0).unwrap_or(2));
                    break;
                }
                above = GetWindow(window, GW_OWNER);
            }
        }
    }
    true.into()
}

fn post(hwnd: HWND, msg: u32, wparam: usize) {
    // SAFETY: `PostMessageW` 可從任何執行緒呼叫；視窗剛好已銷毀時只回傳錯誤。
    unsafe {
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(wparam), LPARAM(0));
    }
}

fn as_window(hwnd: isize) -> Option<HWND> {
    (hwnd != 0).then_some(HWND(hwnd as *mut _))
}

/// 這條執行緒的 COM（選擇視窗與無障礙名稱需要）。
struct ComApartment(bool);

impl ComApartment {
    fn enter() -> Self {
        // SAFETY: 本執行緒剛建立；成功時在 `Drop` 成對釋放。
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: 與 `enter` 成對；本執行緒的 COM 物件都已釋放。
            unsafe { CoUninitialize() }
        }
    }
}

/// 視窗程序看得到的狀態。
struct Slot<'a> {
    sheet: RefCell<Option<Sheet<'a>>>,
    /// 欄位的 `(EDIT, 文字色, 底色, 筆刷)`：`EDIT` 重畫時可能正借用著 `sheet`
    edit_colors: Cell<[(isize, u32, u32, isize); 2]>,
    /// 選擇視窗開著
    picking: Cell<bool>,
    /// 選擇視窗關閉後就結束
    closing: Cell<bool>,
    done: Cell<bool>,
    answer: RefCell<Option<String>>,
}

impl Slot<'_> {
    fn finish(&self, answer: Option<String>) {
        if !self.done.replace(true) {
            *self.answer.borrow_mut() = answer;
        }
    }
}

type Inspection = (u64, Result<Option<TileImage>, String>);

/// 開著的對話框。
struct Sheet<'a> {
    hwnd: HWND,
    gpu: &'a SharedGpuDevice,
    surface: WidgetSurface,
    model: Model,
    layout: Layout,
    colors: ManagerColors,
    scale: f32,
    field: InlineTextField,
    name: Option<InlineTextField>,
    buttons: Vec<(Control, HWND)>,
    status: HWND,
    /// 進場開始的時間；結束後為 `None`
    entering: Option<Instant>,
    tracking_mouse: bool,
    results: (Sender<Inspection>, Receiver<Inspection>),
}

/// 建立視窗並跑訊息迴圈直到關閉。
fn run(
    gpu: &SharedGpuDevice,
    request: SheetRequest,
    owner: Option<HWND>,
    anchor: Option<HWND>,
    link: Option<&Link>,
) -> Result<Option<String>, RenderError> {
    let slot = new_slot();
    let hwnd = create(gpu, request, owner, anchor, &slot)?;
    if let Some(owner) = owner {
        // SAFETY: 本執行緒的有效視窗；關閉前還原。
        unsafe {
            let _ = EnableWindow(owner, false);
        }
    }
    // SAFETY: `hwnd` 為剛建立的有效視窗。
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
    if let Some(link) = link {
        link.opened(hwnd);
    }
    let mut msg = MSG::default();
    while !slot.done.get() {
        // SAFETY: 標準的訊息迴圈；`msg` 於呼叫期間有效。
        unsafe {
            if !GetMessageW(&raw mut msg, None, 0, 0).as_bool() {
                // 外層迴圈也要收到結束訊息
                if msg.message == WM_QUIT {
                    PostQuitMessage(i32::try_from(msg.wParam.0).unwrap_or(0));
                }
                break;
            }
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
    if let Some(link) = link {
        link.window.store(0, Ordering::SeqCst);
    }
    if let Some(owner) = owner {
        // 先還原擁有者再銷毀，前景才會回到它
        // SAFETY: 同上。
        unsafe {
            let _ = EnableWindow(owner, true);
        }
    }
    destroy(hwnd, &slot);
    Ok(slot.answer.take())
}

const fn new_slot<'a>() -> Slot<'a> {
    Slot {
        sheet: RefCell::new(None),
        edit_colors: Cell::new([(0, 0, 0, 0); 2]),
        picking: Cell::new(false),
        closing: Cell::new(false),
        done: Cell::new(false),
        answer: RefCell::new(None),
    }
}

/// 建立視窗與內容（還不顯示）。`slot` 必須活到 [`destroy`] 之後。
fn create<'a>(
    gpu: &'a SharedGpuDevice,
    request: SheetRequest,
    owner: Option<HWND>,
    anchor: Option<HWND>,
    slot: &Slot<'a>,
) -> Result<HWND, RenderError> {
    let model = Model::new(request);
    let layout = layout_for(&gpu.dwrite_factory, &model);
    let (work, scale) = work_area(anchor);
    let target = anchor.and_then(window_rect).unwrap_or(work);
    let body = (px(layout.width, scale), px(layout.height, scale));
    let (x, y) = place(target, work, body);
    let margin = px(MARGIN, scale);
    let size = (body.0 + margin * 2, body.1 + margin * 2);
    let title = HSTRING::from(model.request.title.as_str());
    let class_name = HSTRING::from(deskkit_common::SHEET_WINDOW_CLASS_NAME);
    // SAFETY: 註冊類別與建立視窗；`slot` 由呼叫端保證活到視窗銷毀之後。
    let (hwnd, instance) = unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)
            .map_err(|e| RenderError::DeviceInit(format!("GetModuleHandleW(sheet): {e}")))?
            .into();
        let class = WNDCLASSEXW {
            cbSize: u32::try_from(size_of::<WNDCLASSEXW>()).unwrap_or(0),
            lpfnWndProc: Some(sheet_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        // 已註冊過時失敗，沿用原本的類別
        let _ = RegisterClassExW(&raw const class);
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            &class_name,
            &title,
            WS_POPUP | WS_CLIPCHILDREN,
            x - margin,
            y - margin,
            size.0,
            size.1,
            owner,
            None,
            Some(instance),
            Some(std::ptr::from_ref(slot).cast()),
        )
        .map_err(|e| RenderError::DeviceInit(format!("CreateWindowExW(sheet): {e}")))?;
        (hwnd, instance)
    };
    let built = Sheet::build(gpu, hwnd, instance, model, layout, scale, size, slot);
    match built {
        Ok(sheet) => {
            *slot.sheet.borrow_mut() = Some(sheet);
            Ok(hwnd)
        }
        Err(err) => {
            destroy(hwnd, slot);
            Err(err)
        }
    }
}

fn destroy(hwnd: HWND, slot: &Slot<'_>) {
    // 子控制項、表面與 GDI 物件先釋放
    let sheet = slot.sheet.borrow_mut().take();
    drop(sheet);
    // SAFETY: 本執行緒建立的視窗；先讓視窗程序不再指向 `slot`。
    unsafe {
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
    }
}

fn px(dip: f32, scale: f32) -> i32 {
    #[allow(clippy::cast_possible_truncation)]
    let px = (dip * scale).round() as i32;
    px
}

fn window_rect(hwnd: HWND) -> Option<PxRect> {
    let mut rc = RECT::default();
    // SAFETY: 視窗可能屬於別的執行緒或剛被銷毀：失敗時回傳 `None`。
    unsafe { GetWindowRect(hwnd, &raw mut rc) }.ok()?;
    Some(PxRect {
        left: rc.left,
        top: rc.top,
        right: rc.right,
        bottom: rc.bottom,
    })
}

/// `anchor`（沒有時為滑鼠）所在螢幕的工作區與縮放。
fn work_area(anchor: Option<HWND>) -> (PxRect, f32) {
    let mut info = MONITORINFO {
        cbSize: u32::try_from(size_of::<MONITORINFO>()).unwrap_or(0),
        ..Default::default()
    };
    let (mut dpi, mut dpi_y) = (96, 96);
    // SAFETY: 只查詢螢幕資訊；輸出指標於呼叫期間有效。
    unsafe {
        let monitor = if let Some(hwnd) = anchor {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        } else {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&raw mut cursor);
            MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
        };
        let _ = GetMonitorInfoW(monitor, &raw mut info);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut dpi, &raw mut dpi_y);
    }
    let work = PxRect {
        left: info.rcWork.left,
        top: info.rcWork.top,
        right: info.rcWork.right,
        bottom: info.rcWork.bottom,
    };
    (work, scale_of(dpi))
}

fn scale_of(dpi: u32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let scale = dpi.max(96) as f32 / 96.0;
    scale
}

/// 看不見的原生控制項（分層視窗，不透明度 0）。
fn hidden_control(
    parent: HWND,
    instance: HINSTANCE,
    class: PCWSTR,
    text: &str,
) -> Result<HWND, RenderError> {
    // SAFETY: `parent` 為本執行緒剛建立的視窗；子視窗隨它銷毀。
    unsafe {
        let hwnd = CreateWindowExW(
            LAYERED_CHILD,
            class,
            &HSTRING::from(text),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(0),
            0,
            0,
            10,
            10,
            Some(parent),
            Some(HMENU::default()),
            Some(instance),
            None,
        )
        .map_err(|e| RenderError::DeviceInit(format!("CreateWindowExW(sheet control): {e}")))?;
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        Ok(hwnd)
    }
}

/// 訊息行改變時請螢幕閱讀器唸出來。
fn mark_live_region(status: HWND) {
    // SAFETY: COM 已由本執行緒初始化（失敗時略過：只少了自動朗讀）。
    unsafe {
        let Ok(services) = CoCreateInstance::<_, IAccPropServices>(
            &CLSID_AccPropServices,
            None,
            CLSCTX_INPROC_SERVER,
        ) else {
            return;
        };
        let _ = services.SetHwndProp(
            status,
            0xFFFF_FFFC,
            0,
            LiveSetting_Property_GUID,
            &VARIANT::from(Polite.0),
        );
    }
}

impl<'a> Sheet<'a> {
    #[allow(clippy::too_many_arguments)]
    fn build(
        gpu: &'a SharedGpuDevice,
        hwnd: HWND,
        instance: HINSTANCE,
        model: Model,
        layout: Layout,
        scale: f32,
        size: (i32, i32),
        slot: &Slot<'a>,
    ) -> Result<Self, RenderError> {
        let no_field = || RenderError::DeviceInit("EDIT(sheet)".to_string());
        let surface = WidgetSurface::attach_behind_children(
            gpu,
            hwnd,
            size.0.unsigned_abs(),
            size.1.unsigned_abs(),
        )?;
        let field = InlineTextField::create(hwnd).ok_or_else(no_field)?;
        field.set_opacity(0);
        field.set_max_chars(model.request.max_chars);
        field.set_placeholder(&model.request.placeholder);
        field.set_accessible_name(&model.request.title);
        field.set_text(&model.text);
        field.select_all();
        let name = if model.is_launcher() {
            use deskkit_common::{launcher::MAX_LABEL_CHARS, ui_copy};
            let name = InlineTextField::create(hwnd).ok_or_else(no_field)?;
            name.set_opacity(0);
            name.set_max_chars(MAX_LABEL_CHARS);
            name.set_placeholder(ui_copy::LAUNCHER_NAME_PLACEHOLDER);
            name.set_accessible_name(ui_copy::LAUNCHER_NAME_LABEL);
            Some(name)
        } else {
            None
        };
        let mut buttons = Vec::with_capacity(layout.buttons.len());
        for (control, _) in &layout.buttons {
            let button = hidden_control(hwnd, instance, w!("BUTTON"), model.label(*control))?;
            // SAFETY: 剛建立的按鈕；子類別化隨視窗銷毀。
            unsafe {
                let _ =
                    SetWindowSubclass(button, Some(button_proc), BUTTON_SUBCLASS, hwnd.0 as usize);
            }
            buttons.push((*control, button));
        }
        let status = hidden_control(hwnd, instance, w!("STATIC"), model.message.text())?;
        mark_live_region(status);
        let colors = colors_for(model.request.theme, &HighContrastPalette::from_system());
        let mut sheet = Self {
            hwnd,
            gpu,
            surface,
            model,
            layout,
            colors,
            scale,
            field,
            name,
            buttons,
            status,
            entering: Some(Instant::now()),
            tracking_mouse: false,
            results: mpsc::channel(),
        };
        sheet.arrange(slot);
        sheet.sync_buttons();
        sheet.draw()?;
        sheet.advance_entrance();
        Ok(sheet)
    }

    /// 依縮放與配色放好原生控制項。
    fn arrange(&mut self, slot: &Slot<'_>) {
        let scale = self.scale;
        let style = SearchStyle {
            font_px: px(13.0, scale),
            background: search_fill(&self.colors),
            text: self.colors.text_primary,
        };
        let on_window = |r: FocusRect| RECT {
            left: px(r.left + MARGIN, scale),
            top: px(r.top + MARGIN, scale),
            right: px(r.right + MARGIN, scale),
            bottom: px(r.bottom + MARGIN, scale),
        };
        let mut colors = [(0, 0, 0, 0); 2];
        let name_rect = self.layout.name.map(|(_, name)| name);
        let fields = [
            Some((&mut self.field, self.layout.field)),
            self.name.as_mut().zip(name_rect),
        ];
        for (entry, field) in colors.iter_mut().zip(fields) {
            let Some((field, rect)) = field else {
                continue;
            };
            field.apply_style(style);
            #[allow(clippy::cast_precision_loss)]
            let line = field.line_px() as f32 / scale;
            field.place(on_window(inline_edit_text_rect(rect, line)));
            *entry = field.color_snapshot();
        }
        slot.edit_colors.set(colors);
        let controls = self
            .buttons
            .iter()
            .filter_map(|(control, hwnd)| {
                let (_, rect) = self.layout.buttons.iter().find(|(c, _)| c == control)?;
                Some((*hwnd, *rect))
            })
            .chain([(self.status, self.layout.message)]);
        for (hwnd, rect) in controls {
            let rc = on_window(rect);
            // SAFETY: 本視窗的子控制項。
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    rc.left,
                    rc.top,
                    rc.right - rc.left,
                    rc.bottom - rc.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }

    fn draw(&self) -> Result<(), RenderError> {
        let dpi = self.scale * 96.0;
        let mut offset = POINT::default();
        // SAFETY: `begin_draw_raw` 與 `end_draw_raw` 成對；裝置內容在結束前釋放。
        unsafe {
            let ctx = self.surface.begin_draw_raw(&raw mut offset)?;
            ctx.SetDpi(dpi, dpi);
            #[allow(clippy::cast_precision_loss)]
            ctx.SetTransform(&Matrix3x2::translation(
                offset.x as f32 / self.scale,
                offset.y as f32 / self.scale,
            ));
            let painted = paint(&ctx, self.gpu, &self.model, &self.layout, &self.colors);
            drop(ctx);
            self.surface.end_draw_raw()?;
            painted?;
        }
        self.gpu.commit()
    }

    /// 狀態改變後：按鈕、訊息行、計時器與畫面跟上。
    fn refresh(&mut self) {
        self.sync_buttons();
        self.sync_message();
        self.arm_check();
        if let Err(err) = self.draw() {
            tracing::warn!(error = %err, "對話框重畫失敗，已關閉");
            post(self.hwnd, WM_CLOSE, 0);
        }
    }

    fn sync_buttons(&self) {
        let usable = self.model.can_confirm();
        for (control, hwnd) in &self.buttons {
            if *control == Control::Confirm {
                // SAFETY: 本視窗的子控制項。
                let lost_focus = unsafe {
                    let _ = EnableWindow(*hwnd, usable);
                    !usable && GetFocus() == *hwnd
                };
                if lost_focus {
                    // 停用的視窗收不到按鍵
                    self.field.focus();
                }
            }
        }
        if !usable && self.model.focus == Control::Confirm {
            self.field.focus();
        }
    }

    fn sync_message(&self) {
        let text = HSTRING::from(self.model.message.text());
        // SAFETY: 本視窗的子控制項；`text` 於呼叫期間有效。
        unsafe {
            let mut now = [0u16; 128];
            let n = windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(self.status, &mut now);
            let n = usize::try_from(n).unwrap_or(0);
            if now.get(..n) == Some(&*text) {
                return;
            }
            let _ = SetWindowTextW(self.status, &text);
            if self.model.message != Message::None {
                NotifyWinEvent(EVENT_OBJECT_LIVEREGIONCHANGED, self.status, OBJID_CLIENT, 0);
            }
        }
    }

    /// 只在有事要等時才有計時器。
    fn arm_check(&self) {
        // SAFETY: 本執行緒的視窗；同一個編號重設只改變間隔。
        unsafe {
            if let Some(due) = self.model.next_due() {
                let wait = due.saturating_duration_since(Instant::now()).as_millis();
                let wait = u32::try_from(wait).unwrap_or(500).max(10);
                let _ = SetTimer(Some(self.hwnd), TIMER_CHECK, wait, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_CHECK);
            }
        }
    }

    /// 進場的下一格；結束後才讓原生欄位顯示出來（它不能跟著縮放）。
    fn advance_entrance(&mut self) {
        let Some(started) = self.entering else {
            return;
        };
        let step = entrance(
            started.elapsed(),
            deskkit_common::system_prefs::reduce_motion(),
        );
        let (opacity, zoom) = step.unwrap_or((1.0, 1.0));
        let (w, h) = self.surface.pixel_size();
        #[allow(clippy::cast_precision_loss)]
        let (cx, cy) = (w as f32 * 0.5, h as f32 * 0.5);
        let transform = Matrix3x2 {
            M11: zoom,
            M12: 0.0,
            M21: 0.0,
            M22: zoom,
            M31: cx * (1.0 - zoom),
            M32: cy * (1.0 - zoom),
        };
        let moved = self
            .surface
            .set_composition_motion(opacity, &transform)
            .and_then(|()| self.gpu.commit());
        // SAFETY: 本執行緒的視窗。
        unsafe {
            if step.is_some() && moved.is_ok() {
                let _ = SetTimer(Some(self.hwnd), TIMER_ENTRANCE, 10, None);
                return;
            }
            let _ = KillTimer(Some(self.hwnd), TIMER_ENTRANCE);
        }
        self.entering = None;
        self.field.set_opacity(255);
        if let Some(name) = &self.name {
            name.set_opacity(255);
        }
    }

    fn set_focus(&mut self, control: Control) {
        self.model.focus = control;
        match control {
            Control::Field => self.field.focus(),
            Control::Name => {
                if let Some(name) = &self.name {
                    name.focus();
                }
            }
            button => {
                if let Some((_, hwnd)) = self.buttons.iter().find(|(c, _)| *c == button) {
                    // SAFETY: 本視窗的子控制項。
                    unsafe {
                        let _ = SetFocus(Some(*hwnd));
                    }
                }
            }
        }
    }

    /// 系統的焦點移到了哪個控制項。
    fn control_of(&self, hwnd: HWND) -> Option<Control> {
        let value = hwnd.0 as isize;
        if self.field.is(value) {
            return Some(Control::Field);
        }
        if self.name.as_ref().is_some_and(|n| n.is(value)) {
            return Some(Control::Name);
        }
        self.buttons
            .iter()
            .find(|(_, b)| *b == hwnd)
            .map(|(c, _)| *c)
    }

    /// 執行狀態要求的動作。
    fn apply(&mut self, effects: Vec<Effect>, slot: &Slot<'_>) {
        for effect in effects {
            match effect {
                Effect::SetName(text) => {
                    if let Some(name) = &self.name {
                        name.set_text(&text);
                    }
                }
                Effect::SelectField => {
                    self.set_focus(Control::Field);
                    self.field.select_all();
                }
                Effect::Inspect(generation, text) => {
                    if let Some(launcher) = &self.model.request.launcher {
                        let inspect = Arc::clone(&launcher.inspect);
                        inspect_in_background(
                            self.hwnd,
                            self.results.0.clone(),
                            inspect,
                            generation,
                            text,
                        );
                    }
                }
                Effect::Submit(text) => slot.finish(Some(text)),
            }
        }
    }

    fn press(&mut self, control: Control, slot: &Slot<'_>) {
        match control {
            Control::Field | Control::Name => {}
            Control::Cancel => slot.finish(None),
            Control::Browse => post(self.hwnd, WM_APP_PICK, 0),
            Control::Folder => post(self.hwnd, WM_APP_PICK, 1),
            Control::Confirm => {
                let effects = self.model.confirm();
                self.apply(effects, slot);
            }
        }
        self.refresh();
    }

    fn key(&mut self, key: u16, back: bool, slot: &Slot<'_>) {
        // SAFETY: 只查詢本執行緒的焦點。
        if let Some(control) = self.control_of(unsafe { GetFocus() }) {
            self.model.focus = control;
        }
        if key == VK_RETURN.0 {
            self.press(self.model.enter_target(), slot);
        } else if key == VK_ESCAPE.0 {
            slot.finish(None);
        } else if key == VK_TAB.0 {
            self.model.ring = true;
            let next = self.model.next_focus(back);
            self.set_focus(next);
            match next {
                Control::Field => self.field.select_all(),
                Control::Name => {
                    if let Some(name) = &self.name {
                        name.select_all();
                    }
                }
                _ => {}
            }
            self.refresh();
        }
    }

    fn command(&mut self, notification: u32, source: HWND, slot: &Slot<'_>) {
        let Some(control) = self.control_of(source) else {
            return;
        };
        match (control, notification) {
            (Control::Field, EN_CHANGE) => {
                let effects = self.model.field_changed(self.field.text(), Instant::now());
                self.apply(effects, slot);
                self.refresh();
            }
            (Control::Name, EN_CHANGE) => {
                if let Some(name) = &self.name {
                    self.model.name_changed(name.text());
                }
                self.refresh();
            }
            (Control::Field | Control::Name, EN_SETFOCUS) if self.model.focus != control => {
                self.model.focus = control;
                self.refresh();
            }
            // 空白鍵或螢幕閱讀器按下
            (button, BN_CLICKED) if !matches!(button, Control::Field | Control::Name) => {
                self.press(button, slot);
            }
            _ => {}
        }
    }

    /// 用戶區座標（像素）換算為面板內的 DIP。
    #[allow(clippy::cast_precision_loss)]
    fn on_body(&self, x: i32, y: i32) -> (f32, f32) {
        (
            x as f32 / self.scale - MARGIN,
            y as f32 / self.scale - MARGIN,
        )
    }

    #[allow(clippy::cast_possible_wrap)]
    fn hit_test(&self, screen: POINT) -> isize {
        let mut p = screen;
        // SAFETY: 本執行緒的視窗；只換算座標。
        unsafe {
            let _ = ScreenToClient(self.hwnd, &raw mut p);
        }
        let (x, y) = self.on_body(p.x, p.y);
        if x < 0.0 || y < 0.0 || x > self.layout.width || y > self.layout.height {
            return HTTRANSPARENT as isize;
        }
        // 標題那一帶可以拖動，看得到被蓋住的內容
        if y < self.layout.field.top - 4.0 {
            HTCAPTION as isize
        } else {
            HTCLIENT as isize
        }
    }

    fn mouse_moved(&mut self, x: i32, y: i32) {
        if !self.tracking_mouse {
            let mut track = TRACKMOUSEEVENT {
                cbSize: u32::try_from(size_of::<TRACKMOUSEEVENT>()).unwrap_or(0),
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: `track` 於呼叫期間有效。
            self.tracking_mouse = unsafe { TrackMouseEvent(&raw mut track) }.is_ok();
        }
        let (x, y) = self.on_body(x, y);
        let hover = self.layout.button_at(x, y);
        if hover != self.model.hover {
            self.model.hover = hover;
            self.refresh();
        }
    }

    fn mouse_down(&mut self, x: i32, y: i32) {
        let (x, y) = self.on_body(x, y);
        self.model.ring = false;
        if let Some(button) = self.layout.button_at(x, y) {
            self.model.pressed = Some(button);
            // SAFETY: 本執行緒的視窗；放開滑鼠時釋放。
            unsafe {
                let _ = SetCapture(self.hwnd);
            }
        } else if self.layout.field.contains(x, y) {
            self.set_focus(Control::Field);
        } else if self
            .layout
            .name
            .is_some_and(|(_, name)| name.contains(x, y))
        {
            self.set_focus(Control::Name);
        }
        self.refresh();
    }

    fn mouse_up(&mut self, x: i32, y: i32, slot: &Slot<'_>) {
        let (x, y) = self.on_body(x, y);
        let Some(pressed) = self.model.pressed.take() else {
            return;
        };
        // SAFETY: 釋放自己在 `mouse_down` 的擷取。
        unsafe {
            let _ = ReleaseCapture();
        }
        if self.layout.button_at(x, y) == Some(pressed) {
            self.press(pressed, slot);
        } else {
            self.refresh();
        }
    }

    /// 移到縮放不同的螢幕：內容依新的縮放重排，不是拉伸。
    fn dpi_changed(&mut self, dpi: u32, at: Option<(i32, i32)>, slot: &Slot<'_>) {
        self.scale = scale_of(dpi);
        let margin = px(MARGIN, self.scale);
        let size = (
            px(self.layout.width, self.scale) + margin * 2,
            px(self.layout.height, self.scale) + margin * 2,
        );
        if let Err(err) =
            self.surface
                .resize(self.gpu, size.0.unsigned_abs(), size.1.unsigned_abs())
        {
            tracing::warn!(error = %err, "對話框無法依新的縮放重畫");
        }
        if let Some((x, y)) = at {
            // SAFETY: 本執行緒的視窗。
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    x,
                    y,
                    size.0,
                    size.1,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        self.arrange(slot);
        self.refresh();
    }

    fn colors_changed(&mut self, slot: &Slot<'_>) {
        self.colors = colors_for(
            self.model.request.theme,
            &HighContrastPalette::from_system(),
        );
        self.arrange(slot);
        self.refresh();
    }

    fn picked(&mut self, path: Option<std::path::PathBuf>, slot: &Slot<'_>) {
        if let Some(path) = path {
            let text = path.to_string_lossy().into_owned();
            self.field.set_text(&text);
            let effects = self.model.field_changed(text, Instant::now());
            self.apply(effects, slot);
            // 停用中的按鈕不能取得焦點：先啟用
            self.sync_buttons();
            self.set_focus(Control::Confirm);
        } else {
            self.set_focus(Control::Field);
        }
        self.refresh();
    }
}

fn inspect_in_background(
    hwnd: HWND,
    tx: Sender<Inspection>,
    inspect: TargetInspect,
    generation: u64,
    text: String,
) {
    let window = hwnd.0 as isize;
    let fallback = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("deskkit-sheet-inspect".to_string())
        .spawn(move || {
            let _ = tx.send((generation, inspect(&text)));
            post(HWND(window as *mut _), WM_APP_INSPECTED, 0);
        });
    if let Err(err) = spawned {
        tracing::warn!(error = %err, "無法建立檢查執行緒");
        let reason = deskkit_common::ui_copy::LAUNCHER_ERR_SHELL.to_string();
        let _ = fallback.send((generation, Err(reason)));
        post(hwnd, WM_APP_INSPECTED, 0);
    }
}

/// 透明的按鈕：滑鼠交給對話框，Enter、Esc、Tab 與欄位走同一條路，其餘（空白鍵）由系統處理。
unsafe extern "system" fn button_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    parent: usize,
) -> LRESULT {
    let ours = [VK_RETURN.0, VK_ESCAPE.0, VK_TAB.0].map(usize::from);
    // SAFETY: 由系統以有效的視窗代碼呼叫；`parent` 為建立時傳入的對話框。
    unsafe {
        match msg {
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            WM_KEYDOWN if ours.contains(&wparam.0) => {
                let back = GetKeyState(i32::from(VK_SHIFT.0)) < 0;
                let _ = PostMessageW(
                    Some(HWND(parent as *mut _)),
                    WM_APP_INLINE_KEY,
                    wparam,
                    LPARAM(isize::from(back)),
                );
                LRESULT(0)
            }
            WM_CHAR if ours.contains(&wparam.0) => LRESULT(0),
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }
}

const fn point_of(lparam: LPARAM) -> (i32, i32) {
    #[allow(clippy::cast_possible_truncation)]
    let (x, y) = (lparam.0 as i16, (lparam.0 >> 16) as i16);
    (x as i32, y as i32)
}

unsafe extern "system" fn sheet_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 由系統以有效參數呼叫；`GWLP_USERDATA` 為 `create` 傳入的 `Slot`，在它失效前由
    // `destroy` 清為 0。`Slot` 只以共用參考存取。
    unsafe {
        if msg == WM_NCCREATE {
            if let Some(cs) = (lparam.0 as *const CREATESTRUCTW).as_ref() {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let Some(slot) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Slot<'_>).as_ref()
        else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                // 內容在 DirectComposition 表面上，不用重畫
                let _ = ValidateRect(Some(hwnd), None);
                return LRESULT(0);
            }
            WM_CTLCOLOREDIT => {
                let entry = slot.edit_colors.get().into_iter().find(|e| e.0 == lparam.0);
                if let Some((_, text, back, brush)) = entry.filter(|e| e.0 != 0 && e.3 != 0) {
                    let hdc = HDC(wparam.0 as *mut _);
                    let _ = SetTextColor(hdc, COLORREF(text));
                    let _ = SetBkColor(hdc, COLORREF(back));
                    return LRESULT(brush);
                }
            }
            WM_CLOSE => {
                close(hwnd, slot);
                return LRESULT(0);
            }
            WM_COMMAND if lparam.0 == 0 => {
                if wparam.0 == usize::try_from(IDCANCEL.0).unwrap_or(2) {
                    close(hwnd, slot);
                }
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER_CLOSE_PICKER => {
                dismiss_popup(hwnd);
                return LRESULT(0);
            }
            WM_APP_PICK => {
                pick(hwnd, wparam.0 == 1, slot);
                return LRESULT(0);
            }
            // 標題那一帶不是真的標題列：不開系統選單
            WM_NCRBUTTONUP => return LRESULT(0),
            _ => {}
        }
        // 自己改變焦點、文字時系統會同步送回通知：狀態已經是新的，略過
        if let Ok(mut guard) = slot.sheet.try_borrow_mut() {
            if let Some(sheet) = guard.as_mut() {
                if let Some(result) = on_message(sheet, slot, msg, wparam, lparam) {
                    return result;
                }
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// 需要對話框狀態的訊息；沒有處理時回傳 `None`。
fn on_message(
    sheet: &mut Sheet<'_>,
    slot: &Slot<'_>,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    let (x, y) = point_of(lparam);
    match msg {
        WM_NCHITTEST => {
            return Some(LRESULT(sheet.hit_test(POINT { x, y })));
        }
        WM_MOUSEMOVE => sheet.mouse_moved(x, y),
        WM_MOUSELEAVE => {
            sheet.tracking_mouse = false;
            sheet.model.hover = None;
            sheet.refresh();
        }
        WM_LBUTTONDOWN => sheet.mouse_down(x, y),
        WM_LBUTTONUP => sheet.mouse_up(x, y, slot),
        WM_CAPTURECHANGED => {
            sheet.model.pressed = None;
            sheet.refresh();
        }
        WM_SETFOCUS => sheet.set_focus(sheet.model.focus),
        WM_APP_INLINE_KEY => {
            let key = u16::try_from(wparam.0).unwrap_or(0);
            sheet.key(key, lparam.0 != 0, slot);
        }
        WM_COMMAND => {
            let notification = u32::try_from((wparam.0 >> 16) & 0xFFFF).unwrap_or(0);
            sheet.command(notification, HWND(lparam.0 as *mut _), slot);
        }
        WM_TIMER if wparam.0 == TIMER_ENTRANCE => sheet.advance_entrance(),
        WM_TIMER if wparam.0 == TIMER_CHECK => {
            let effects = sheet.model.tick(Instant::now());
            sheet.apply(effects, slot);
            sheet.refresh();
        }
        WM_APP_INSPECTED => {
            while let Ok((generation, result)) = sheet.results.1.try_recv() {
                let effects = sheet.model.inspected(generation, result, Instant::now());
                sheet.apply(effects, slot);
            }
            sheet.refresh();
        }
        WM_DPICHANGED => {
            let dpi = u32::try_from(wparam.0 & 0xFFFF).unwrap_or(96);
            // SAFETY: `WM_DPICHANGED` 的 `lParam` 指向系統建議的視窗範圍，於訊息處理期間有效。
            let at = unsafe { (lparam.0 as *const RECT).as_ref() }.map(|r| (r.left, r.top));
            sheet.dpi_changed(dpi, at, slot);
        }
        WM_SYSCOLORCHANGE | WM_THEMECHANGED => sheet.colors_changed(slot),
        _ => return None,
    }
    Some(LRESULT(0))
}

/// 取消。選擇視窗開著時先關掉它：它有自己的訊息迴圈，關閉後才能結束。
fn close(hwnd: HWND, slot: &Slot<'_>) {
    if slot.picking.get() {
        slot.closing.set(true);
        dismiss_popup(hwnd);
        // 選擇視窗可能還沒開好，或上面還有詢問視窗：重複到關完為止
        // SAFETY: 本執行緒的視窗。
        unsafe {
            let _ = SetTimer(Some(hwnd), TIMER_CLOSE_PICKER, 100, None);
        }
    } else {
        slot.finish(None);
    }
}

/// 開啟系統的選擇視窗並填入結果。
fn pick(hwnd: HWND, folder: bool, slot: &Slot<'_>) {
    let pick = {
        let guard = slot.sheet.borrow();
        guard
            .as_ref()
            .and_then(|s| s.model.request.launcher.as_ref())
            .map(|l| Arc::clone(&l.pick))
    };
    let Some(pick) = pick.filter(|_| !slot.picking.get() && !slot.done.get()) else {
        return;
    };
    slot.picking.set(true);
    let path = pick(hwnd.0 as isize, folder);
    slot.picking.set(false);
    if slot.closing.get() {
        slot.finish(None);
        return;
    }
    if let Some(sheet) = slot.sheet.borrow_mut().as_mut() {
        sheet.picked(path, slot);
    }
}

#[cfg(test)]
mod tests;
