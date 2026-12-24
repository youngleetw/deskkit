use std::sync::Mutex;

use deskkit_common::ThemeMode;
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources,
};

use super::super::LauncherSheet;
use super::*;

fn request(launcher: bool) -> SheetRequest {
    SheetRequest {
        title: "加入啟動器".to_string(),
        placeholder: "貼上網址".to_string(),
        initial: String::new(),
        confirm: "加入".to_string(),
        max_chars: 200,
        check: None,
        launcher: launcher.then(|| LauncherSheet {
            full: false,
            inspect: Arc::new(|_| Ok(None)),
            pick: Arc::new(|_, _| Some(r"C:\Windows\notepad.exe".into())),
        }),
        theme: ThemeMode::Dark,
    }
}

/// 建立視窗但不顯示（測試不在桌面上開出視窗），處理完排隊的訊息後執行 `f`。
fn with_hidden<R>(
    gpu: &SharedGpuDevice,
    request: SheetRequest,
    f: impl FnOnce(HWND, &Slot<'_>) -> R,
) -> R {
    let slot = new_slot();
    let hwnd = create(gpu, request, None, None, &slot).expect("create");
    let result = f(hwnd, &slot);
    destroy(hwnd, &slot);
    result
}

fn field_of(slot: &Slot<'_>) -> HWND {
    HWND(
        slot.sheet
            .borrow()
            .as_ref()
            .expect("sheet")
            .field
            .hwnd_value() as *mut _,
    )
}

fn type_text(slot: &Slot<'_>, text: &str) {
    let field = field_of(slot);
    // SAFETY: 本執行緒剛建立的 `EDIT`。
    unsafe { SetWindowTextW(field, &HSTRING::from(text)) }.expect("text");
}

fn send(hwnd: HWND, msg: u32, wparam: usize) {
    // SAFETY: 本執行緒的視窗。
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SendMessageW(
            hwnd,
            msg,
            Some(WPARAM(wparam)),
            Some(LPARAM(0)),
        );
    }
}

/// 兩個測試都看整個行程的物件數，不能同時跑。
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

#[test]
fn typing_enables_the_button_and_enter_returns_the_text() {
    let _guard = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let gpu = SharedGpuDevice::new().expect("gpu");
    with_hidden(&gpu, request(false), |hwnd, slot| {
        send(hwnd, WM_APP_INLINE_KEY, usize::from(VK_RETURN.0));
        assert!(!slot.done.get(), "空白時 Enter 沒有反應");
        type_text(slot, " 買牛奶 ");
        send(hwnd, WM_APP_INLINE_KEY, usize::from(VK_RETURN.0));
        assert!(slot.done.get());
        assert_eq!(slot.answer.take().as_deref(), Some("買牛奶"));
    });
    with_hidden(&gpu, request(false), |hwnd, slot| {
        type_text(slot, "x");
        send(hwnd, WM_APP_INLINE_KEY, usize::from(VK_ESCAPE.0));
        assert!(slot.done.get() && slot.answer.take().is_none());
    });
    // 選好檔案：路徑填進欄位，名稱自動帶出
    with_hidden(&gpu, request(true), |hwnd, slot| {
        send(hwnd, WM_APP_PICK, 0);
        let guard = slot.sheet.borrow();
        let sheet = guard.as_ref().expect("sheet");
        assert_eq!(sheet.field.text(), r"C:\Windows\notepad.exe");
        assert_eq!(
            sheet.name.as_ref().map(InlineTextField::text),
            Some(sheet.model.name.clone())
        );
        assert_ne!(sheet.model.name, "");
        assert_eq!(sheet.model.focus, Control::Confirm);
    });
}

#[test]
fn closing_while_the_picker_is_open_waits_for_it() {
    let _guard = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let gpu = SharedGpuDevice::new().expect("gpu");
    let mut req = request(true);
    if let Some(launcher) = req.launcher.as_mut() {
        // 選擇視窗開著時收到關閉（卡片被移除）：回傳的路徑不採用
        launcher.pick = Arc::new(|owner, _| {
            send(HWND(owner as *mut _), WM_CLOSE, 0);
            Some(r"C:\Windows\notepad.exe".into())
        });
    }
    with_hidden(&gpu, req, |hwnd, slot| {
        send(hwnd, WM_APP_PICK, 0);
        assert!(slot.done.get() && slot.answer.take().is_none());
    });
}

#[test]
fn opening_and_closing_many_times_leaves_nothing_behind() {
    let _guard = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let gpu = SharedGpuDevice::new().expect("gpu");
    // SAFETY: 只查詢本行程的物件數。
    let count = || unsafe {
        [GR_GDIOBJECTS, GR_USEROBJECTS].map(|kind| GetGuiResources(GetCurrentProcess(), kind))
    };
    for _ in 0..3 {
        with_hidden(&gpu, request(true), |_, _| ());
    }
    let before = count();
    for _ in 0..200 {
        with_hidden(&gpu, request(true), |_, slot| {
            type_text(slot, "https://a.tw/");
        });
    }
    let after = count();
    // 其他測試也可能在同一行程建立少量物件
    for (b, a) in before.into_iter().zip(after) {
        assert!(a <= b + 20, "{before:?} -> {after:?}");
    }
}
