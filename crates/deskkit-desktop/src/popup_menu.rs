//! 在專用執行緒上顯示系統選單（小工具右鍵選單與系統匣選單共用）。
//!
//! `TrackPopupMenuEx` 會自己跑訊息迴圈，直到使用者選好才返回。在 UI 執行緒上呼叫時，選單開著多久，
//! 桌面小工具與管理中心就停多久，而且無法在借用宿主狀態時呼叫。這裡每次開選單才建立一條執行緒與一個
//! 隱藏的擁有者視窗，選單關閉就一起結束：UI 執行緒照常運作，沒有開選單時沒有任何成本。
//!
//! 同時只有一個選單：開新的會先關掉舊的，結束或登出時由 [`cancel_open_menu`] 關閉。

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, GetForegroundWindow, HMENU,
    PostMessageW, RegisterClassExW, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TRACK_POPUP_MENU_FLAGS, TrackPopupMenuEx, WM_CANCELMODE, WNDCLASSEXW, WS_EX_TOOLWINDOW,
    WS_POPUP,
};
use windows::core::{PCWSTR, w};

const MENU_OWNER_CLASS: PCWSTR = w!("DeskKitMenuOwnerWindowClass");

/// 開著的選單的擁有者視窗（`HWND` 數值；0 = 沒有選單）。
static MENU_OWNER: AtomicIsize = AtomicIsize::new(0);
/// 選單一次一個：新的等舊的完全關閉（含把焦點還回去）才顯示。
static MENU_GATE: Mutex<()> = Mutex::new(());
/// 最新一次要求的編號：排隊等候期間又有新的要求時，舊的選單不再顯示。
static MENU_REQUEST: AtomicU64 = AtomicU64::new(0);

/// 選單的位置與關閉後的焦點。
#[derive(Debug, Clone, Copy)]
pub(crate) struct MenuPlacement {
    /// 對齊方式（`TPM_LEFTALIGN` 等）
    pub align: TRACK_POPUP_MENU_FLAGS,
    /// 螢幕座標（實體像素）
    pub at: (i32, i32),
    /// 選單關閉後取回焦點的視窗；使用者點了別的程式時不搶回來
    pub focus_after: HWND,
}

/// 在專用執行緒上顯示選單。`build` 在該執行緒建立選單；`done` 收到選擇的指令 ID（沒有選擇為 0），
/// 同樣在該執行緒呼叫。執行緒無法建立時回傳 `false`，`done` 不會被呼叫。
pub(crate) fn show(
    placement: MenuPlacement,
    build: impl FnOnce() -> Option<HMENU> + Send + 'static,
    done: impl FnOnce(usize) + Send + 'static,
) -> bool {
    let request = MENU_REQUEST.fetch_add(1, Ordering::AcqRel) + 1;
    cancel_open_menu();
    let MenuPlacement {
        align,
        at,
        focus_after,
    } = placement;
    // `HWND` 不是 `Send`：以整數帶過去
    let focus_after = focus_after.0 as isize;
    std::thread::Builder::new()
        .name("deskkit-menu".to_string())
        .spawn(move || {
            let chosen = {
                let _one_at_a_time = MENU_GATE.lock().unwrap_or_else(PoisonError::into_inner);
                if MENU_REQUEST.load(Ordering::Acquire) == request {
                    track(align, at, focus_after, build)
                } else {
                    0
                }
            };
            done(chosen);
        })
        .inspect_err(|err| tracing::warn!(error = %err, "無法建立選單執行緒"))
        .is_ok()
}

/// 關閉目前開著的選單（沒有選擇任何項目）；沒有選單時不做事。
pub(crate) fn cancel_open_menu() {
    let owner = MENU_OWNER.load(Ordering::Acquire);
    if owner != 0 {
        // SAFETY: `PostMessageW` 可從任何執行緒呼叫；視窗剛好已銷毀時只回傳錯誤。
        // 系統的預設處理收到 `WM_CANCELMODE` 會結束該執行緒的選單。
        unsafe {
            let _ = PostMessageW(
                Some(HWND(owner as *mut _)),
                WM_CANCELMODE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// 建立擁有者視窗與選單並等使用者選擇；返回時兩者都已銷毀。
fn track(
    align: TRACK_POPUP_MENU_FLAGS,
    (x, y): (i32, i32),
    focus_after: isize,
    build: impl FnOnce() -> Option<HMENU>,
) -> usize {
    // SAFETY: 視窗與選單都由本執行緒建立並在返回前銷毀；`TrackPopupMenuEx` 以 `TPM_RETURNCMD` 同步
    // 回傳選擇。`SetForegroundWindow` 是 `TrackPopupMenu` 文件要求的步驟（否則點選單外不會關閉選單）。
    unsafe {
        let Some(menu) = build() else {
            return 0;
        };
        let Some(owner) = create_owner() else {
            let _ = DestroyMenu(menu);
            return 0;
        };
        MENU_OWNER.store(owner.0 as isize, Ordering::Release);
        let _ = SetForegroundWindow(owner);
        let chosen = TrackPopupMenuEx(
            menu,
            (align | TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
            x,
            y,
            owner,
            None,
        );
        MENU_OWNER.store(0, Ordering::Release);
        // 焦點還給開選單的視窗（卡片在選單關閉後可以按 Ctrl+Z）；使用者點到別的程式時不搶
        if GetForegroundWindow() == owner {
            let _ = SetForegroundWindow(HWND(focus_after as *mut _));
        }
        let _ = DestroyMenu(menu);
        let _ = DestroyWindow(owner);
        usize::try_from(chosen.0).unwrap_or(0)
    }
}

/// 從不顯示的擁有者視窗。
fn create_owner() -> Option<HWND> {
    // SAFETY: 以靜態類別名稱與視窗程序註冊（重複註冊只回傳錯誤），再建立一個不顯示的視窗。
    unsafe {
        let instance = GetModuleHandleW(PCWSTR::null()).ok()?;
        let class = WNDCLASSEXW {
            cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
            lpfnWndProc: Some(owner_wnd_proc),
            hInstance: instance.into(),
            lpszClassName: MENU_OWNER_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&raw const class);
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            MENU_OWNER_CLASS,
            w!("DeskKit Menu"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()
        .filter(|hwnd| !hwnd.0.is_null())
    }
}

unsafe extern "system" fn owner_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 轉交系統預設處理。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;
    use windows::Win32::UI::WindowsAndMessaging::TPM_LEFTALIGN;

    #[test]
    fn a_menu_that_cannot_be_built_reports_no_choice_from_its_own_thread() {
        let (tx, rx) = mpsc::channel();
        let ui_thread = std::thread::current().id();
        let started = show(
            MenuPlacement {
                align: TPM_LEFTALIGN,
                at: (0, 0),
                focus_after: HWND::default(),
            },
            || None,
            move |chosen| {
                let _ = tx.send((chosen, std::thread::current().id()));
            },
        );
        assert!(started, "呼叫端立即返回，選單在另一條執行緒");
        let (chosen, menu_thread) = rx.recv_timeout(Duration::from_secs(5)).expect("result");
        assert_eq!(chosen, 0);
        assert_ne!(menu_thread, ui_thread);
        // 沒有開著的選單：取消什麼都不做
        cancel_open_menu();
        assert_eq!(MENU_OWNER.load(Ordering::Acquire), 0);
    }

    #[test]
    fn the_owner_window_is_never_visible() {
        use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
        let owner = create_owner().expect("owner window");
        // SAFETY: 剛建立的有效視窗；查詢後立即銷毀。
        unsafe {
            assert!(!IsWindowVisible(owner).as_bool());
            let _ = DestroyWindow(owner);
        }
    }
}
