//! Drag and drop to Choppy, the Windows side (explorer/drag_hook.rs decides): a window taking the mouse (an OLE drag
//! starting or ending: WinEvents, no hook in the way of anything), the low-level mouse hook that is in only while
//! Explorer drags files, the mouse handed back with SendInput, the invisible drop target that takes the dragged files
//! under the cursor, the item of an Explorer view under the cursor (UI Automation), and the effect Windows' own drop
//! would have there (the folder's own shell drop target, asked and let go).

use std::cell::RefCell;
use std::sync::OnceLock;

use windows::Win32::Foundation::{GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, POINTL, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl, OleInitialize, RegisterDragDrop, ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, HWINEVENTHOOK, IUIAutomation, IUIAutomation2, IUIAutomationElement, SetWinEventHook, UIA_CONTROLTYPE_ID,
    UIA_DataItemControlTypeId, UIA_EditControlTypeId, UIA_GroupControlTypeId, UIA_ImageControlTypeId, UIA_ListControlTypeId,
    UIA_ListItemControlTypeId, UIA_TextControlTypeId, UnhookWinEvent,
};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP, IShellFolder, SHBindToParent, SHParseDisplayName};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW, GA_ROOT, GUITHREADINFO, GetAncestor,
    GetGUIThreadInfo, GetMenuItemCount, GetMenuItemID, GetMenuState, GetMenuStringW, GetSubMenu, GetSystemMetrics,
    GetWindowRect, GetWindowThreadProcessId, HHOOK, HMENU, HWND_TOPMOST, IsWindow, IsWindowVisible, KBDLLHOOKSTRUCT,
    LoadMenuW, MF_BYPOSITION, MSG, MSLLHOOKSTRUCT, MenuItemFromPoint, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW,
    PostMessageW, PostQuitMessage, QS_ALLINPUT, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SMTO_ABORTIFHUNG, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SendMessageTimeoutW,
    SetLayeredWindowAttributes, SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WINDOW_EX_STYLE, WM_QUIT, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WindowFromPoint, LWA_ALPHA,
};
use windows::core::{Interface, PCWSTR, Ref, implement, w};

use crate::wstr::WString;

// ---------- the thread ----------

/// The calling thread works in the screen's own pixels on every monitor (the hook's points, WindowFromPoint,
/// SendInput and UI Automation all agree then).
pub fn thread_per_monitor_dpi() {
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// OleInitialize: this thread can be a drop target (an STA).
pub fn ole_init() -> bool {
    unsafe { OleInitialize(None).is_ok() }
}

// ---------- a window taking the mouse (WinEvents) ----------

/// What the WinEvent hook says: (started: true = a window took the mouse, false = let it go; that window).
pub type CaptureFn = fn(bool, isize);
static CAPTURE_FN: OnceLock<CaptureFn> = OnceLock::new();

const EVENT_SYSTEM_CAPTURESTART: u32 = 0x0008;
const EVENT_SYSTEM_CAPTUREEND: u32 = 0x0009;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;

unsafe extern "system" fn capture_proc(_h: HWINEVENTHOOK, event: u32, hwnd: HWND, _obj: i32, _child: i32, _thread: u32, _time: u32) {
    if let Some(f) = CAPTURE_FN.get() {
        let started = event == EVENT_SYSTEM_CAPTURESTART;
        let _ = std::panic::catch_unwind(|| f(started, hwnd.0 as isize));
    }
}

/// SetWinEventHook(capture start / end), out of context: the calls come in this thread's message loop. 0 = failed.
pub fn capture_events_set(f: CaptureFn) -> isize {
    let _ = CAPTURE_FN.set(f);
    unsafe {
        SetWinEventHook(EVENT_SYSTEM_CAPTURESTART, EVENT_SYSTEM_CAPTUREEND, None, Some(capture_proc), 0, 0, WINEVENT_SKIPOWNPROCESS).0
            as isize
    }
}

pub fn capture_events_remove(h: isize) {
    unsafe {
        let _ = UnhookWinEvent(HWINEVENTHOOK(h as *mut _));
    }
}

// ---------- the low-level mouse hook ----------

/// What the hook does with a mouse message (message, x, y, dwExtraInfo): true = Choppy takes it.
pub type MouseFn = fn(u32, i32, i32, usize) -> bool;
static MOUSE_FN: OnceLock<MouseFn> = OnceLock::new();

extern "system" fn mouse_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0
        && let Some(f) = MOUSE_FN.get()
    {
        let m = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
        let (x, y, extra) = (m.pt.x, m.pt.y, m.dwExtraInfo);
        if std::panic::catch_unwind(|| f(w.0 as u32, x, y, extra)).unwrap_or(false) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

/// SetWindowsHookEx(WH_MOUSE_LL) for this thread's message loop. Err = the Win32 error.
pub fn mouse_hook_set(f: MouseFn) -> Result<isize, u32> {
    let _ = MOUSE_FN.set(f);
    unsafe {
        let module = GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).ok();
        match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0) {
            Ok(h) => Ok(h.0 as isize),
            Err(_) => Err(GetLastError().0),
        }
    }
}

pub fn mouse_hook_remove(h: isize) -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(HHOOK(h as *mut _)).is_ok() }
}

// ---------- what is where ----------

/// The window that has the mouse captured in `h`'s thread (an OLE drag: OLE's own window, class CLIPBRDWNDCLASS).
pub fn capture_in_thread_of(h: isize) -> Option<isize> {
    unsafe {
        let tid = GetWindowThreadProcessId(HWND(h as *mut _), None);
        let mut gti = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        GetGUIThreadInfo(tid, &mut gti).ok()?;
        (!gti.hwndCapture.0.is_null()).then_some(gti.hwndCapture.0 as isize)
    }
}

pub fn window_at(x: i32, y: i32) -> isize {
    unsafe { WindowFromPoint(POINT { x, y }).0 as isize }
}

pub fn root_window(h: isize) -> isize {
    unsafe { GetAncestor(HWND(h as *mut _), GA_ROOT).0 as isize }
}

// ---------- the mouse handed back ----------

/// Moves the mouse to (x, y) (screen pixels), the left button let go there when `up`; marked with `extra` so the hook
/// lets it through. True = Windows took it.
pub fn send_mouse(x: i32, y: i32, up: bool, extra: usize) -> bool {
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2),
        )
    };
    // the middle of the pixel in 0..65535 across the whole desktop
    let nx = (((x - vx) as i64 * 65536 + 32768) / vw as i64).clamp(0, 65535) as i32;
    let ny = (((y - vy) as i64 * 65536 + 32768) / vh as i64).clamp(0, 65535) as i32;
    let mut flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    if up {
        flags |= MOUSEEVENTF_LEFTUP;
    }
    let i = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: nx, dy: ny, mouseData: 0, dwFlags: MOUSE_EVENT_FLAGS(flags.0), time: 0, dwExtraInfo: extra } },
    };
    unsafe { SendInput(&[i], size_of::<INPUT>() as i32) == 1 }
}

/// The right button let go where the mouse is, marked with `extra`. True = Windows took it.
pub fn send_right_up(extra: usize) -> bool {
    let i = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: MOUSEEVENTF_RIGHTUP, time: 0, dwExtraInfo: extra } },
    };
    unsafe { SendInput(&[i], size_of::<INPUT>() as i32) == 1 }
}

/// Closes another program's pop-up menu as Esc does (posted to the menu's window: no key typed on the desktop), so
/// its program does nothing. True = posted.
pub fn close_menu(menu_window: isize) -> bool {
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_KEYUP: u32 = 0x0101;
    const VK_ESCAPE: usize = 0x1B;
    let h = HWND(menu_window as *mut _);
    unsafe {
        PostMessageW(Some(h), WM_KEYDOWN, WPARAM(VK_ESCAPE), LPARAM(0x0001_0001)).is_ok()
            && PostMessageW(Some(h), WM_KEYUP, WPARAM(VK_ESCAPE), LPARAM(0xC001_0001u32 as isize)).is_ok()
    }
}

// ---------- the low-level keyboard hook (while Explorer's drop menu is up) ----------

/// What the hook does with a key (vk, message, dwExtraInfo): true = Choppy takes it.
pub type KeyFn = fn(u32, u32, usize) -> bool;
static KEY_FN: OnceLock<KeyFn> = OnceLock::new();

extern "system" fn key_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0
        && let Some(f) = KEY_FN.get()
    {
        let k = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
        let (vk, extra) = (k.vkCode, k.dwExtraInfo);
        if std::panic::catch_unwind(|| f(vk, w.0 as u32, extra)).unwrap_or(false) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

/// SetWindowsHookEx(WH_KEYBOARD_LL) for this thread's message loop (apart from the Ctrl+V hook's). Err = the Win32
/// error.
pub fn key_hook_set(f: KeyFn) -> Result<isize, u32> {
    let _ = KEY_FN.set(f);
    unsafe {
        let module = GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).ok();
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_proc), module, 0) {
            Ok(h) => Ok(h.0 as isize),
            Err(_) => Err(GetLastError().0),
        }
    }
}

pub fn key_hook_remove(h: isize) -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(HHOOK(h as *mut _)).is_ok() }
}

// ---------- pop-up menus (Explorer's menu after a drop with the right button) ----------

/// What the menu WinEvent hook says: (started: a pop-up menu opened / closed; its window).
pub type MenuFn = fn(bool, isize);
static MENU_FN: OnceLock<MenuFn> = OnceLock::new();

const EVENT_SYSTEM_MENUPOPUPSTART: u32 = 0x0006;
const EVENT_SYSTEM_MENUPOPUPEND: u32 = 0x0007;

unsafe extern "system" fn menu_proc(_h: HWINEVENTHOOK, event: u32, hwnd: HWND, _obj: i32, _child: i32, _thread: u32, _time: u32) {
    if let Some(f) = MENU_FN.get() {
        let started = event == EVENT_SYSTEM_MENUPOPUPSTART;
        let _ = std::panic::catch_unwind(|| f(started, hwnd.0 as isize));
    }
}

/// SetWinEventHook(pop-up menu opened / closed), out of context, other programs only. 0 = failed.
pub fn menu_events_set(f: MenuFn) -> isize {
    let _ = MENU_FN.set(f);
    unsafe {
        SetWinEventHook(EVENT_SYSTEM_MENUPOPUPSTART, EVENT_SYSTEM_MENUPOPUPEND, None, Some(menu_proc), 0, 0, WINEVENT_SKIPOWNPROCESS).0
            as isize
    }
}

/// The menu a pop-up menu window shows (MN_GETHMENU; any program's, asked for 300 ms at most). None = no answer.
pub fn menu_of(menu_window: isize) -> Option<isize> {
    const MN_GETHMENU: u32 = 0x01E1;
    let mut r: usize = 0;
    unsafe {
        let ok = SendMessageTimeoutW(HWND(menu_window as *mut _), MN_GETHMENU, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 300, Some(&mut r));
        (ok.0 != 0 && r != 0).then_some(r as isize)
    }
}

/// A menu's items, top to bottom: (id, text with its & marks); a separator's text is empty.
pub fn menu_items(menu: isize) -> Vec<(u32, String)> {
    let m = HMENU(menu as *mut _);
    let mut out = Vec::new();
    unsafe {
        let n = GetMenuItemCount(Some(m)).clamp(0, 200);
        for i in 0..n {
            let mut buf = [0u16; 160];
            let got = GetMenuStringW(m, i as u32, Some(&mut buf), MF_BYPOSITION).clamp(0, 159) as usize;
            out.push((GetMenuItemID(m, i), String::from_utf16_lossy(&buf[..got])));
        }
    }
    out
}

/// The item of a shown menu under the screen point (its place, top = 0); None = none.
pub fn menu_item_at(menu_window: isize, menu: isize, x: i32, y: i32) -> Option<u32> {
    let i = unsafe { MenuItemFromPoint(Some(HWND(menu_window as *mut _)), HMENU(menu as *mut _), POINT { x, y }) };
    (i >= 0).then_some(i as u32)
}

/// The item at this place is highlighted (the keys or the mouse are on it).
pub fn menu_item_lit(menu: isize, pos: u32) -> bool {
    const MF_HILITE: u32 = 0x80;
    let s = unsafe { GetMenuState(HMENU(menu as *mut _), pos, MF_BYPOSITION) };
    s != u32::MAX && s & MF_HILITE != 0
}

/// Windows' own words for "Copy here" and "Move here" in its menu after a drop with the right button (shell32's
/// menu, in the language Windows shows), & marks kept.
pub fn shell_drop_words() -> (String, String) {
    const DROP_MENU: usize = 200;
    const COPY: u32 = 1;
    const MOVE: u32 = 2;
    let mut words = ("&Copy here".to_string(), "&Move here".to_string());
    unsafe {
        let Ok(shell) = GetModuleHandleW(w!("shell32.dll")) else { return words };
        let Ok(m) = LoadMenuW(Some(HINSTANCE(shell.0)), PCWSTR(DROP_MENU as *const u16)) else { return words };
        let sub = GetSubMenu(m, 0);
        if !sub.0.is_null() {
            for (id, t) in menu_items(sub.0 as isize) {
                if t.is_empty() {
                    continue;
                }
                if id == COPY {
                    words.0 = t;
                } else if id == MOVE {
                    words.1 = t;
                }
            }
        }
        let _ = DestroyMenu(m);
    }
    words
}

/// The thread a window belongs to.
pub fn window_thread(h: isize) -> u32 {
    unsafe { GetWindowThreadProcessId(HWND(h as *mut _), None) }
}

/// The window is there and shown.
pub fn window_shown(h: isize) -> bool {
    unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() && IsWindowVisible(HWND(h as *mut _)).as_bool() }
}

/// A window's place on the screen: left, top, right, bottom.
pub fn window_rect(h: isize) -> Option<(i32, i32, i32, i32)> {
    let mut r = windows::Win32::Foundation::RECT::default();
    unsafe { GetWindowRect(HWND(h as *mut _), &mut r).ok()? };
    Some((r.left, r.top, r.right, r.bottom))
}

// ---------- the drop target ----------

/// What came to the drop target (on its own thread, which pumps while it waits).
#[derive(Default)]
pub struct DropState {
    /// DragEnter: the files (CF_HDROP), the effects the source allows, the keys and buttons held, the data itself
    pub entered: Option<(Vec<WString>, u32, u32, IDataObject)>,
    /// Drop: the keys and buttons held
    pub dropped: Option<u32>,
    /// the effect shown while the files are over it
    pub show: u32,
}

thread_local! {
    static STATE: RefCell<DropState> = RefCell::new(DropState::default());
}

/// Runs `f` on this thread's drop state.
pub fn drop_state<R>(f: impl FnOnce(&mut DropState) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

#[implement(IDropTarget)]
struct Target;

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        let allowed = if effect.is_null() { 0 } else { unsafe { (*effect).0 } };
        let files = data.as_ref().map(hdrop_files).unwrap_or_default();
        let show = drop_state(|s| {
            if let Some(d) = data.as_ref() {
                s.entered = Some((files, allowed, keys.0, d.clone()));
            }
            s.show
        });
        if !effect.is_null() {
            unsafe { *effect = DROPEFFECT(show & allowed) };
        }
        Ok(())
    }

    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        let show = drop_state(|s| s.show);
        if !effect.is_null() {
            unsafe { *effect = DROPEFFECT(show & (*effect).0) };
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        Ok(())
    }

    /// The files are Choppy's: nothing for the source to do (a move's originals stay until Choppy has copied them).
    fn Drop(&self, _data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        drop_state(|s| s.dropped = Some(keys.0));
        if !effect.is_null() {
            unsafe { *effect = DROPEFFECT_NONE };
        }
        Ok(())
    }
}

const CF_HDROP: u16 = 15;

/// The paths in the data's file list (CF_HDROP); none = it has no list (a zip's insides, a phone, a mail's attachment).
fn hdrop_files(d: &IDataObject) -> Vec<WString> {
    let fmt = FORMATETC { cfFormat: CF_HDROP, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
    let mut out = Vec::new();
    unsafe {
        let Ok(mut m) = d.GetData(&fmt) else { return out };
        if m.tymed == TYMED_HGLOBAL.0 as u32 {
            let drop = HDROP(m.u.hGlobal.0);
            let n = DragQueryFileW(drop, u32::MAX, None);
            for i in 0..n.min(1_000_000) {
                let len = DragQueryFileW(drop, i, None);
                let mut buf = vec![0u16; len as usize + 1];
                let got = DragQueryFileW(drop, i, Some(&mut buf));
                out.push(WString::from_units(buf[..got as usize].to_vec()));
            }
        }
        ReleaseStgMedium(&mut m);
    }
    out
}

extern "system" fn zone_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, msg, w, l) }
}

/// The invisible window the drop goes to: topmost, never active, see-through (1/255), a drop target. On the calling
/// thread (an OLE thread that pumps).
pub struct DropZone(isize);

impl DropZone {
    pub fn create() -> Option<DropZone> {
        unsafe {
            let inst = GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).ok()?;
            let wc = WNDCLASSW { lpfnWndProc: Some(zone_proc), hInstance: inst, lpszClassName: w!("ChoppyDropZone"), ..Default::default() };
            RegisterClassW(&wc);
            let ex = WINDOW_EX_STYLE(WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0 | WS_EX_NOACTIVATE.0);
            let h = CreateWindowExW(ex, w!("ChoppyDropZone"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None).ok()?;
            let _ = SetLayeredWindowAttributes(h, windows::Win32::Foundation::COLORREF(0), 1, LWA_ALPHA);
            let t: IDropTarget = Target.into();
            if RegisterDragDrop(h, &t).is_err() {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(h);
                return None;
            }
            Some(DropZone(h.0 as isize))
        }
    }

    pub fn win(&self) -> isize {
        self.0
    }

    /// Under the cursor at (x, y): 40 x 40 pixels around it.
    pub fn show_at(&self, x: i32, y: i32) {
        unsafe {
            let _ = SetWindowPos(HWND(self.0 as *mut _), Some(HWND_TOPMOST), x - 20, y - 20, 40, 40, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(HWND(self.0 as *mut _), SW_HIDE);
        }
    }
}

/// Runs this thread's messages (COM's calls into the drop target come as messages) until `done` or `ms` have passed.
/// True = done. A WM_QUIT is put back for the thread's own loop.
pub fn pump_until(ms: u32, mut done: impl FnMut() -> bool) -> bool {
    let t0 = std::time::Instant::now();
    loop {
        if done() {
            return true;
        }
        let left = ms.saturating_sub(t0.elapsed().as_millis() as u32);
        if left == 0 {
            return false;
        }
        unsafe {
            MsgWaitForMultipleObjects(None, false, left, QS_ALLINPUT);
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT {
                    PostQuitMessage(m.wParam.0 as i32);
                    return done();
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}

// ---------- what is under the cursor in an Explorer view (UI Automation) ----------

/// What the cursor is over in a folder's view.
#[derive(Debug, PartialEq)]
pub enum AtPoint {
    /// the view's empty space: the folder the window shows
    Background,
    /// an item (its name as the view shows it)
    Item(WString),
    /// something else (a column header, a scroll bar...): Windows' business
    Other(i32),
}

thread_local! {
    static UIA: RefCell<Option<IUIAutomation>> = const { RefCell::new(None) };
}

fn uia() -> Option<IUIAutomation> {
    UIA.with(|u| {
        if u.borrow().is_none() {
            let a: Option<IUIAutomation> = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() };
            if let Some(a2) = a.as_ref().and_then(|a| a.cast::<IUIAutomation2>().ok()) {
                // never long behind a busy Explorer
                unsafe {
                    let _ = a2.SetConnectionTimeout(1000);
                    let _ = a2.SetTransactionTimeout(1000);
                }
            }
            *u.borrow_mut() = a;
        }
        u.borrow().clone()
    })
}

/// The item under (x, y), walked up from what UI Automation finds there (an item's name or icon is inside the item);
/// None = UI Automation didn't answer.
pub fn item_at(x: i32, y: i32) -> Option<AtPoint> {
    let a = uia()?;
    unsafe {
        let mut el: IUIAutomationElement = a.ElementFromPoint(POINT { x, y }).ok()?;
        let walker = a.RawViewWalker().ok()?;
        for _ in 0..8 {
            let ct: UIA_CONTROLTYPE_ID = el.CurrentControlType().ok()?;
            if ct == UIA_ListItemControlTypeId {
                let name = el.CurrentName().ok()?;
                return Some(AtPoint::Item(WString::from_units(name.to_vec())));
            }
            if ct == UIA_ListControlTypeId {
                return Some(AtPoint::Background);
            }
            // inside an item (its name, its icon, a detail's cell) or a group of items: look further up
            if ct != UIA_TextControlTypeId
                && ct != UIA_ImageControlTypeId
                && ct != UIA_EditControlTypeId
                && ct != UIA_DataItemControlTypeId
                && ct != UIA_GroupControlTypeId
            {
                return Some(AtPoint::Other(ct.0));
            }
            el = walker.GetParentElement(&el).ok()?;
        }
        Some(AtPoint::Other(0))
    }
}

// ---------- what Windows' own drop would do ----------

/// The effect the folder's own drop target picks for this data and these keys (Windows' rules: same drive = move,
/// another = copy, Ctrl / Shift, programs make shortcuts...): asked, then let go. None = the folder can't be asked.
pub fn shell_drop_effect(folder: &WString, data: &IDataObject, keys: u32, x: i32, y: i32, allowed: u32, owner: isize) -> Option<u32> {
    unsafe {
        let path = folder.to_wide_z();
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        SHParseDisplayName(PCWSTR(path.as_ptr()), None, &mut pidl, 0, None).ok()?;
        let r = (|| {
            let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
            let parent: IShellFolder = SHBindToParent(pidl, Some(&mut child)).ok()?;
            let dt: IDropTarget = parent.GetUIObjectOf(HWND(owner as *mut _), &[child as *const _], None).ok()?;
            let mut effect = DROPEFFECT(allowed);
            let ok = dt.DragEnter(data, MODIFIERKEYS_FLAGS(keys), POINTL { x, y }, &mut effect).is_ok();
            let _ = dt.DragLeave();
            ok.then_some(effect.0)
        })();
        CoTaskMemFree(Some(pidl as *const _));
        r
    }
}
