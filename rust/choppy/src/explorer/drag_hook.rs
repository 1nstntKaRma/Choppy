//! Drag and drop in Explorer -> Choppy (Default file manager on), with no add-on inside Explorer and nothing in the
//! way of anything else:
//!
//! - A WinEvent says when a window takes the mouse. When Explorer starts dragging (OLE's own window takes it), a
//!   low-level mouse hook goes in; when the drag ends it comes out again. No hook runs the rest of the time.
//! - When the button is let go over a folder's view in Explorer or on the desktop, the hook keeps that one message
//!   (the drag goes on), and the "Drop" thread looks: which folder is under the cursor (the window's folder, or the
//!   folder item under the cursor). An invisible drop target under the cursor then receives the dragged files (the
//!   mouse moved a pixel and back so the drag looks again), Windows' own drop target for that folder is asked what it
//!   would do (move on the same drive, copy to another, a shortcut for a program, Ctrl / Shift), and only a plain copy
//!   or move of files on disks is Choppy's: the button goes up over Choppy's drop target and Choppy copies them.
//! - Anything else - another program's drag, a zip's insides, the Recycle Bin, a drop where the files already are, a
//!   shortcut, a place that isn't a folder, an Explorer slow to answer - is let go where it was: Windows does it. A
//!   watchdog lets go of a drop held longer than 3 s.
//! - A drag with the right button: the let-go is held the same way and the files are read the same way; then it goes
//!   back to Windows, so Explorer shows its own menu (with every entry other programs add to it). While that menu is
//!   up, a click (or Enter, or its letter) on "Copy here" / "Move here" is Choppy's: the menu is closed as Esc closes
//!   it (Windows does nothing) and Choppy copies or moves the files. Every other entry stays Windows'.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::{paste_log, shell_location};
use crate::engine::paths;
use crate::sys::drag::{self as d, AtPoint, DropZone};
use crate::sys::{self, Folder};
use crate::wstr::WString;

const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_KEYUP: u32 = 0x0101;
const WM_SYSKEYUP: u32 = 0x0105;
const WM_APP_DROP: u32 = 0x8000 + 0x44;
const VK_RETURN: u32 = 0x0D;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
/// how long a right drop Choppy can do waits for Explorer's menu
const MENU_WAIT_MS: u128 = 4000;
/// marks the mouse Choppy hands back (dwExtraInfo)
const OWN_MOUSE: usize = 0x4368_5044;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;
/// how long a held drop may wait for the Drop thread before Windows gets it (and with Choppy's drop target up)
const HOLD_MS: u64 = 3000;
const HOLD_ZONE_MS: u64 = 8000;

/// The two threads: Some while they run; each says when it ended.
static THREADS: Mutex<Option<(mpsc::Receiver<()>, mpsc::Receiver<()>)>> = Mutex::new(None);
static WATCH_TID: AtomicU32 = AtomicU32::new(0);
static DROP_TID: AtomicU32 = AtomicU32::new(0);
static EVENTS: AtomicIsize = AtomicIsize::new(0);
static MOUSE: AtomicIsize = AtomicIsize::new(0);
/// OLE's window of the Explorer drag going on (0 = none)
static DRAG: AtomicIsize = AtomicIsize::new(0);
/// a let-go held for the Drop thread: where, since when (µs since EPOCH)
static HELD: AtomicBool = AtomicBool::new(false);
static HELD_X: AtomicI32 = AtomicI32::new(0);
static HELD_Y: AtomicI32 = AtomicI32::new(0);
static HELD_AT: AtomicU64 = AtomicU64::new(0);
/// Choppy's drop target is under the cursor
static ZONE_UP: AtomicBool = AtomicBool::new(false);
static EPOCH: OnceLock<Instant> = OnceLock::new();
/// What a drop taken runs on the UI thread: (the files, the folder, a move)
static ON_DROP: Mutex<Option<fn(Vec<WString>, WString, bool)>> = Mutex::new(None);
/// the held let-go is the right button's
static HELD_RIGHT: AtomicBool = AtomicBool::new(false);

// ---- a drop with the right button: Explorer's menu
/// The files and the folder of a right drop Choppy can do, while Explorer's menu is awaited and while it is up.
struct Armed {
    files: Vec<WString>,
    dest: WString,
    /// the thread of the window dropped on (its menu comes from it)
    tid: u32,
    at: Instant,
}
/// Explorer's menu after the drop: its window, its menu, where "Copy here" and "Move here" are, and their letters
/// (virtual keys; 0 = none, or not theirs alone).
struct Live {
    win: isize,
    menu: isize,
    copy: Option<u32>,
    mv: Option<u32>,
    copy_vk: u32,
    move_vk: u32,
}
static ARMED: Mutex<Option<Armed>> = Mutex::new(None);
/// waiting for Explorer's menu
static WAITING: AtomicBool = AtomicBool::new(false);
static LIVE: Mutex<Option<Live>> = Mutex::new(None);
/// Explorer's menu is up and its Copy here / Move here are Choppy's
static IN_MENU: AtomicBool = AtomicBool::new(false);
/// the menu's choice Choppy took (1 = Copy here, 2 = Move here), for the Drop thread
static PICKED: AtomicU32 = AtomicU32::new(0);
/// the button let go (WM_xBUTTONUP) / key let go (its virtual key) of a press Choppy took
static EAT_UP: AtomicU32 = AtomicU32::new(0);
static EAT_KEY: AtomicU32 = AtomicU32::new(0);
/// when that press was taken (µs since EPOCH)
static EAT_AT: AtomicU64 = AtomicU64::new(0);
static KEYS: AtomicIsize = AtomicIsize::new(0);
static MENU_EVENTS: AtomicIsize = AtomicIsize::new(0);
/// Windows' own words for "Copy here" / "Move here" (its language)
static WORDS: OnceLock<(String, String)> = OnceLock::new();

/// Drops Choppy took and ones it left to Windows (the tests read them).
pub static TAKEN: AtomicI32 = AtomicI32::new(0);
pub static LEFT: AtomicI32 = AtomicI32::new(0);

fn micros() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_micros() as u64
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn running() -> bool {
    lock(&THREADS).is_some() && EVENTS.load(SeqCst) != 0
}

/// Starts watching for drags (Default file manager on). True = it is watching.
pub fn start(on_drop: fn(Vec<WString>, WString, bool)) -> bool {
    *lock(&ON_DROP) = Some(on_drop);
    let mut t = lock(&THREADS);
    if t.is_some() {
        return EVENTS.load(SeqCst) != 0;
    }
    EPOCH.get_or_init(Instant::now);
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let (drop_ready_tx, drop_ready_rx) = mpsc::channel::<()>();
    let (drop_done_tx, drop_done_rx) = mpsc::channel::<()>();
    let ok = std::thread::Builder::new()
        .name("Drop".into())
        .spawn(move || {
            let _ = std::panic::catch_unwind(move || drop_thread(drop_ready_tx));
            let _ = drop_done_tx.send(());
        })
        .is_ok()
        && std::thread::Builder::new()
            .name("Drag watch".into())
            .spawn(move || {
                sys::set_thread_priority_highest();
                let _ = std::panic::catch_unwind(move || watch_thread(ready_tx));
                let _ = done_tx.send(());
            })
            .is_ok();
    if !ok {
        return false;
    }
    *t = Some((done_rx, drop_done_rx));
    drop(t);
    let _ = drop_ready_rx.recv_timeout(Duration::from_millis(5000));
    let _ = ready_rx.recv_timeout(Duration::from_millis(5000));
    EVENTS.load(SeqCst) != 0
}

pub fn stop() {
    let Some((done, drop_done)) = lock(&THREADS).take() else { return };
    sys::post_quit_to(WATCH_TID.load(SeqCst));
    let _ = done.recv_timeout(Duration::from_millis(3000));
    sys::post_quit_to(DROP_TID.load(SeqCst));
    let _ = drop_done.recv_timeout(Duration::from_millis(3000));
}

// ================= the watch thread: drags starting and ending, the mouse hook while one goes on =================

fn watch_thread(ready: mpsc::Sender<()>) {
    d::thread_per_monitor_dpi();
    WATCH_TID.store(sys::current_thread_id(), SeqCst);
    let ev = d::capture_events_set(on_capture);
    EVENTS.store(ev, SeqCst);
    if ev == 0 {
        paste_log::write("Drag and drop: Choppy couldn't watch for drags (it tries again in a moment).");
    }
    WORDS.get_or_init(d::shell_drop_words);
    MENU_EVENTS.store(d::menu_events_set(on_menu), SeqCst);
    let timer = sys::thread_timer(250);
    let _ = ready.send(());
    sys::thread_message_loop(tick);
    sys::thread_timer_kill(timer);
    mouse_hook(false);
    key_hook(false);
    for h in [EVENTS.swap(0, SeqCst), MENU_EVENTS.swap(0, SeqCst)] {
        if h != 0 {
            d::capture_events_remove(h);
        }
    }
}

/// The keyboard hook, only while Explorer's menu after a right drop is up.
fn key_hook(on: bool) {
    if on && KEYS.load(SeqCst) == 0 {
        match d::key_hook_set(on_key) {
            Ok(h) => KEYS.store(h, SeqCst),
            Err(e) => paste_log::write(&format!("Drag and drop: the keyboard hook couldn't start (error {e}); the menu's keys stay Windows'.")),
        }
    } else if !on {
        let h = KEYS.swap(0, SeqCst);
        if h != 0 {
            d::key_hook_remove(h);
        }
    }
}

/// A right drop's menu is awaited or up: the mouse hook stays in after the drag.
fn menu_time() -> bool {
    WAITING.load(SeqCst) || IN_MENU.load(SeqCst)
}

/// A pop-up menu opened or closed somewhere (on the watch thread). The one Explorer opens after a right drop Choppy
/// can do: its "Copy here" / "Move here" are Choppy's while it is up.
fn on_menu(started: bool, h: isize) {
    if started {
        if !WAITING.load(SeqCst) {
            return; // nothing awaited (or a submenu of the menu up)
        }
        let tid = match lock(&ARMED).as_ref() {
            Some(a) if a.at.elapsed().as_millis() < MENU_WAIT_MS => a.tid,
            _ => return,
        };
        if d::window_thread(h) != tid {
            return; // another program's menu
        }
        WAITING.store(false, SeqCst);
        let Some(menu) = d::menu_of(h) else {
            disarm("Explorer's menu couldn't be read");
            return;
        };
        let items = d::menu_items(menu);
        let (copy_w, move_w) = WORDS.get_or_init(d::shell_drop_words);
        let at = |w: &str| items.iter().position(|(_, t)| t == w).map(|p| p as u32);
        let (copy, mv) = (at(copy_w), at(move_w));
        if copy.is_none() && mv.is_none() {
            disarm("Explorer's menu has no Copy here / Move here");
            return;
        }
        let key = |p: Option<u32>| p.map_or(0, |p| letter_key(&items, p as usize));
        *lock(&LIVE) = Some(Live { win: h, menu, copy, mv, copy_vk: key(copy), move_vk: key(mv) });
        IN_MENU.store(true, SeqCst);
        mouse_hook(true);
        key_hook(true);
    } else if lock(&LIVE).as_ref().is_some_and(|l| l.win == h) {
        // the menu closed: Windows did what was picked there (or nothing), unless Choppy took it
        let picked = PICKED.load(SeqCst) != 0;
        end_menu();
        if !picked {
            note_left("right-click drop: another choice in Explorer's menu (or none)");
        }
    }
}

/// The letter that picks item `i` of the menu ("&Copy here": C) as a virtual key; 0 = none, or another item has it too.
fn letter_key(items: &[(u32, String)], i: usize) -> u32 {
    fn letter(t: &str) -> Option<char> {
        let mut it = t.chars();
        while let Some(c) = it.next() {
            if c == '&' {
                match it.next() {
                    Some('&') => continue,
                    Some(c) => return Some(c.to_ascii_uppercase()),
                    None => return None,
                }
            }
        }
        None
    }
    let Some(c) = items.get(i).and_then(|(_, t)| letter(t)).filter(|c| c.is_ascii_alphanumeric()) else { return 0 };
    if items.iter().enumerate().any(|(k, (_, t))| k != i && letter(t) == Some(c)) {
        return 0;
    }
    c as u32
}

/// The right drop is Windows' after all: forgotten.
fn disarm(why: &str) {
    WAITING.store(false, SeqCst);
    IN_MENU.store(false, SeqCst);
    *lock(&ARMED) = None;
    *lock(&LIVE) = None;
    note_left(why);
}

/// Explorer's menu is gone: the hooks come out once no drag goes on and the let-go of a press Choppy took came.
fn end_menu() {
    IN_MENU.store(false, SeqCst);
    *lock(&LIVE) = None;
    if PICKED.swap(0, SeqCst) == 0 {
        *lock(&ARMED) = None;
    }
    hooks_out_if_idle();
}

/// The keyboard hook out once no key let-go is awaited; the mouse hook once no drag, held drop, awaited menu or
/// let-go is left (a let-go never seen is given up after 10 s).
fn hooks_out_if_idle() {
    if EAT_UP.load(SeqCst) != 0 || EAT_KEY.load(SeqCst) != 0 {
        if micros().saturating_sub(EAT_AT.load(SeqCst)) < 10_000_000 {
            if EAT_KEY.load(SeqCst) == 0 && !IN_MENU.load(SeqCst) {
                key_hook(false);
            }
            return;
        }
        EAT_UP.store(0, SeqCst);
        EAT_KEY.store(0, SeqCst);
    }
    if !IN_MENU.load(SeqCst) {
        key_hook(false);
    }
    if DRAG.load(SeqCst) == 0 && !HELD.load(SeqCst) && !menu_time() {
        mouse_hook(false);
    }
}

/// A press in Explorer's menu (the mouse hook, while it is up): on "Copy here" / "Move here", Choppy's.
fn menu_press(msg: u32, x: i32, y: i32) -> bool {
    let pick = {
        let l = lock(&LIVE);
        let Some(l) = l.as_ref() else { return false };
        let Some((left, top, right, bottom)) = d::window_rect(l.win) else { return false };
        if x < left || x >= right || y < top || y >= bottom {
            return false;
        }
        match d::menu_item_at(l.win, l.menu, x, y) {
            Some(p) if Some(p) == l.copy => 1,
            Some(p) if Some(p) == l.mv => 2,
            _ => return false,
        }
    };
    take(pick, if msg == WM_LBUTTONDOWN { WM_LBUTTONUP } else { WM_RBUTTONUP }, 0)
}

/// The keyboard hook (while Explorer's menu is up): Enter on "Copy here" / "Move here", or their letter, is Choppy's.
fn on_key(vk: u32, msg: u32, extra: usize) -> bool {
    if extra == OWN_MOUSE {
        return false;
    }
    if msg == WM_KEYUP || msg == WM_SYSKEYUP {
        return EAT_KEY.compare_exchange(vk, 0, SeqCst, SeqCst).is_ok();
    }
    if vk != 0 && EAT_KEY.load(SeqCst) == vk {
        return true; // the key Choppy took, repeating
    }
    if !IN_MENU.load(SeqCst) || sys::async_key_down(VK_CONTROL) {
        return false;
    }
    let pick = {
        let l = lock(&LIVE);
        let Some(l) = l.as_ref() else { return false };
        let lit = |p: Option<u32>| p.is_some_and(|p| d::menu_item_lit(l.menu, p));
        if vk == VK_RETURN {
            if lit(l.copy) {
                1
            } else if lit(l.mv) {
                2
            } else {
                return false;
            }
        } else if vk == l.copy_vk && vk != 0 {
            1
        } else if vk == l.move_vk && vk != 0 {
            2
        } else {
            return false;
        }
    };
    take(pick, 0, vk)
}

/// Copy here (1) / Move here (2) picked: the press (and its let-go) never reach the menu; the Drop thread closes the
/// menu and hands Choppy the files.
fn take(pick: u32, up: u32, key: u32) -> bool {
    if PICKED.compare_exchange(0, pick, SeqCst, SeqCst).is_err() {
        return true; // taken already
    }
    IN_MENU.store(false, SeqCst);
    EAT_AT.store(micros(), SeqCst);
    if up != 0 {
        EAT_UP.store(up, SeqCst);
    }
    if key != 0 {
        EAT_KEY.store(key, SeqCst);
    }
    if !sys::post_thread_message(DROP_TID.load(SeqCst), WM_APP_DROP) {
        PICKED.store(0, SeqCst);
        EAT_UP.store(0, SeqCst);
        EAT_KEY.store(0, SeqCst);
        IN_MENU.store(true, SeqCst);
        return false;
    }
    true
}

fn mouse_hook(on: bool) {
    if on && MOUSE.load(SeqCst) == 0 {
        match d::mouse_hook_set(on_mouse) {
            Ok(h) => MOUSE.store(h, SeqCst),
            Err(e) => paste_log::write(&format!("Drag and drop: the mouse hook couldn't start (error {e}); this drag stays Windows'.")),
        }
    } else if !on {
        let h = MOUSE.swap(0, SeqCst);
        if h != 0 {
            d::mouse_hook_remove(h);
        }
    }
}

/// The class name in `buf` is `name` (compared without allocating).
fn is(buf: &[u16; 64], n: usize, name: &str) -> bool {
    let mut it = buf[..n].iter();
    name.encode_utf16().all(|c| it.next() == Some(&c)) && it.next().is_none()
}

fn class_is(h: isize, names: &[&str]) -> bool {
    let mut b = [0u16; 64];
    let n = sys::class_name(h, &mut b);
    names.iter().any(|name| is(&b, n, name))
}

const EXPLORER: [&str; 4] = ["CabinetWClass", "ExploreWClass", "Progman", "WorkerW"];

/// A window took the mouse or let it go (on the watch thread). OLE's own window taking it in the thread of the
/// Explorer window in front = Explorer drags something: the mouse hook goes in until it lets go.
fn on_capture(started: bool, h: isize) {
    if started {
        if !class_is(h, &["CLIPBRDWNDCLASS"]) {
            return;
        }
        let fg = sys::foreground_window();
        if fg != 0 && class_is(fg, &EXPLORER) && d::capture_in_thread_of(fg) == Some(h) {
            DRAG.store(h, SeqCst);
            mouse_hook(true);
        }
    } else if h != 0 && DRAG.load(SeqCst) == h {
        DRAG.store(0, SeqCst);
        if !HELD.load(SeqCst) {
            hooks_out_if_idle();
        }
    }
}

/// Every 250 ms: the watchdog, a hook left in after its drag (or its menu), the WinEvent hooks if they couldn't start.
fn tick() {
    if HELD.load(SeqCst) {
        let held = micros().saturating_sub(HELD_AT.load(SeqCst)) / 1000;
        let limit = if ZONE_UP.load(SeqCst) { HOLD_ZONE_MS } else { HOLD_MS };
        if held > limit && give_back() {
            note_left("Choppy took too long to look at it");
        }
        return;
    }
    // a right drop's menu that never came, or that went without its WinEvent
    if WAITING.load(SeqCst) && lock(&ARMED).as_ref().is_none_or(|a| a.at.elapsed().as_millis() >= MENU_WAIT_MS) {
        disarm("Explorer's menu didn't come");
    }
    if lock(&LIVE).as_ref().is_some_and(|l| !d::window_shown(l.win)) {
        end_menu();
    }
    if MOUSE.load(SeqCst) != 0 || KEYS.load(SeqCst) != 0 {
        let drag = DRAG.load(SeqCst);
        if drag != 0 && d::capture_in_thread_of(sys::foreground_window()) != Some(drag) {
            DRAG.store(0, SeqCst);
        }
        hooks_out_if_idle();
    }
    if EVENTS.load(SeqCst) == 0 {
        EVENTS.store(d::capture_events_set(on_capture), SeqCst);
    }
    if MENU_EVENTS.load(SeqCst) == 0 {
        MENU_EVENTS.store(d::menu_events_set(on_menu), SeqCst);
    }
}

/// The mouse hook's answer (on the watch thread, only while Explorer drags or its menu after a right drop is up).
/// Takes only the real button let go over a folder's view in Explorer or on the desktop (a button typed by another
/// program too: remote control, a script; only Choppy's own hand-back is left alone), and a press on the menu's
/// "Copy here" / "Move here".
fn on_mouse(msg: u32, x: i32, y: i32, extra: usize) -> bool {
    if extra == OWN_MOUSE {
        return false;
    }
    // the let-go of a press Choppy took in Explorer's menu
    if (msg == WM_LBUTTONUP || msg == WM_RBUTTONUP) && EAT_UP.compare_exchange(msg, 0, SeqCst, SeqCst).is_ok() {
        return true;
    }
    if (msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN) && IN_MENU.load(SeqCst) {
        return menu_press(msg, x, y);
    }
    if (msg != WM_LBUTTONUP && msg != WM_RBUTTONUP) || HELD.load(SeqCst) {
        return false;
    }
    let drag = DRAG.load(SeqCst);
    if drag == 0 || d::capture_in_thread_of(sys::foreground_window()) != Some(drag) {
        return false;
    }
    if sys::async_key_down(VK_MENU) {
        return false; // Alt: a shortcut
    }
    let under = d::window_at(x, y);
    if !class_is(under, &["DirectUIHWND", "SysListView32"]) || !class_is(sys::parent_window(under), &["SHELLDLL_DefView"]) {
        return false;
    }
    if !class_is(d::root_window(under), &EXPLORER) {
        return false; // a file dialog of another program
    }
    if sys::win::ui_hung() {
        paste_log::write("Drag and drop left to Windows: Choppy isn't answering at the moment");
        return false;
    }
    HELD_X.store(x, SeqCst);
    HELD_Y.store(y, SeqCst);
    HELD_AT.store(micros(), SeqCst);
    HELD_RIGHT.store(msg == WM_RBUTTONUP, SeqCst);
    HELD.store(true, SeqCst);
    if !sys::post_thread_message(DROP_TID.load(SeqCst), WM_APP_DROP) {
        HELD.store(false, SeqCst);
        return false;
    }
    true
}

/// The held let-go goes to Windows (where the cursor is). False = it already went (the Drop thread or the watchdog).
fn give_back() -> bool {
    if HELD.compare_exchange(true, false, SeqCst, SeqCst).is_err() {
        return false;
    }
    let (x, y) = (HELD_X.load(SeqCst), HELD_Y.load(SeqCst));
    if HELD_RIGHT.load(SeqCst) {
        d::send_mouse(x, y, false, OWN_MOUSE);
        d::send_right_up(OWN_MOUSE);
    } else {
        d::send_mouse(x, y, true, OWN_MOUSE);
    }
    true
}

fn note_left(why: &str) {
    LEFT.fetch_add(1, SeqCst);
    paste_log::write(&format!("Drag and drop left to Windows: {why}"));
}

// ================= the Drop thread: what is under the cursor, the files, the drop =================

fn drop_thread(ready: mpsc::Sender<()>) {
    d::thread_per_monitor_dpi();
    d::ole_init();
    DROP_TID.store(sys::current_thread_id(), SeqCst);
    let zone = DropZone::create();
    if zone.is_none() {
        paste_log::write("Drag and drop: Choppy's drop target couldn't start; drags stay Windows'.");
    }
    let _ = ready.send(());
    sys::thread_message_loop_with(WM_APP_DROP, || match &zone {
        // "Copy here" / "Move here" picked in Explorer's menu after a right drop
        _ if PICKED.load(SeqCst) != 0 && !HELD.load(SeqCst) => menu_pick(),
        Some(z) => {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(z))).is_err() {
                z.hide();
                ZONE_UP.store(false, SeqCst);
                if give_back() {
                    note_left("an error in Choppy");
                }
            }
        }
        None => {
            if give_back() {
                note_left("Choppy's drop target isn't there");
            }
        }
    });
}

fn handle(zone: &DropZone) {
    let (x, y) = (HELD_X.load(SeqCst), HELD_Y.load(SeqCst));
    let t0 = Instant::now();
    // the thread of the window dropped on: with the right button, its menu comes from it
    let tid = d::window_thread(d::window_at(x, y));
    let (dest, desktop) = match target(x, y) {
        Ok(t) => t,
        Err(why) => {
            if give_back() {
                note_left(&why);
            }
            return;
        }
    };
    if !HELD.load(SeqCst) {
        return; // the watchdog let it go
    }
    // the files: Choppy's drop target under the cursor, the mouse a pixel off and back so the drag looks again
    d::drop_state(|s| {
        s.entered = None;
        s.dropped = None;
        s.show = DROPEFFECT_COPY;
    });
    ZONE_UP.store(true, SeqCst);
    zone.show_at(x, y);
    d::send_mouse(x + 1, y, false, OWN_MOUSE);
    d::send_mouse(x, y, false, OWN_MOUSE);
    d::pump_until(700, || d::drop_state(|s| s.entered.is_some()));
    let Some((files, allowed, keys, data)) = d::drop_state(|s| s.entered.take()) else {
        hide(zone);
        if give_back() {
            note_left("the dragged files didn't come to Choppy");
        }
        return;
    };
    if HELD_RIGHT.load(SeqCst) {
        right_drop(zone, files, dest, desktop, tid, x, y);
        return;
    }
    let op = check(&files, &dest, desktop).and_then(|()| {
        match d::shell_drop_effect(&dest, &data, keys, x, y, allowed, zone.win()) {
            Some(e) if e == DROPEFFECT_MOVE => Ok(true),
            Some(e) if e == DROPEFFECT_COPY => Ok(false),
            Some(0) => Err("Windows wouldn't drop them there".to_string()),
            Some(e) if e & 4 != 0 => Err("Windows would make shortcuts".to_string()),
            Some(e) => Err(format!("Windows would drop them with effect {e}")),
            None => Err("Windows didn't say what the drop would do".to_string()),
        }
    });
    let is_move = match op {
        Ok(m) => m,
        Err(why) => {
            hide(zone);
            if give_back() {
                note_left(&why);
            }
            return;
        }
    };
    // Choppy's: the button goes up over its drop target
    d::drop_state(|s| s.show = if is_move { DROPEFFECT_MOVE } else { DROPEFFECT_COPY });
    if HELD.compare_exchange(true, false, SeqCst, SeqCst).is_err() {
        hide(zone);
        return;
    }
    d::send_mouse(x, y, true, OWN_MOUSE);
    let dropped = d::pump_until(1500, || d::drop_state(|s| s.dropped.is_some()));
    hide(zone);
    drop(data);
    let n = files.len();
    if !dropped {
        LEFT.fetch_add(1, SeqCst);
        paste_log::write("Drag and drop: the files went somewhere else (the mouse moved before the drop)");
        return;
    }
    TAKEN.fetch_add(1, SeqCst);
    paste_log::write(&format!(
        "Choppy: {}{n}{} to {} (drag and drop, {} ms)",
        if is_move { "move " } else { "copy " },
        if n == 1 { " item" } else { " items" },
        dest,
        t0.elapsed().as_millis()
    ));
    if let Some(f) = *lock(&ON_DROP) {
        sys::win::post(Box::new(move || f(files, dest, is_move)));
    }
}

/// A drop with the right button, the files known: Windows' own menu comes up as always (the let-go goes back to
/// Explorer's window); when the files are Choppy's to copy there, its "Copy here" / "Move here" are Choppy's.
fn right_drop(zone: &DropZone, files: Vec<WString>, dest: WString, desktop: bool, tid: u32, x: i32, y: i32) {
    hide(zone);
    if let Err(why) = check(&files, &dest, desktop) {
        if give_back() {
            note_left(&format!("right-click drop: {why}"));
        }
        return;
    }
    *lock(&ARMED) = Some(Armed { files, dest, tid, at: Instant::now() });
    WAITING.store(true, SeqCst);
    // the drag looks at Explorer's window again (Choppy's drop target is gone), then the button goes up there
    d::send_mouse(x + 1, y, false, OWN_MOUSE);
    d::send_mouse(x, y, false, OWN_MOUSE);
    give_back();
}

/// "Copy here" / "Move here" picked in Explorer's menu (on the Drop thread): the menu closes as with Esc (Windows does
/// nothing) and Choppy copies or moves the files.
fn menu_pick() {
    let is_move = PICKED.load(SeqCst) == 2;
    let armed = lock(&ARMED).take();
    let win = lock(&LIVE).as_ref().map(|l| l.win);
    if let Some(w) = win {
        d::close_menu(w);
    }
    let Some(a) = armed else { return };
    let n = a.files.len();
    TAKEN.fetch_add(1, SeqCst);
    paste_log::write(&format!(
        "Choppy: {}{n}{} to {} (right-click drag, {} in Explorer's menu)",
        if is_move { "move " } else { "copy " },
        if n == 1 { " item" } else { " items" },
        a.dest,
        if is_move { "Move here" } else { "Copy here" }
    ));
    if let Some(f) = *lock(&ON_DROP) {
        sys::win::post(Box::new(move || f(a.files, a.dest, is_move)));
    }
}

fn hide(zone: &DropZone) {
    zone.hide();
    ZONE_UP.store(false, SeqCst);
}

/// The folder under (x, y): the window's own folder (its empty space) or a folder item in it. Err = why Windows does it.
fn target(x: i32, y: i32) -> Result<(WString, bool), String> {
    let root = d::root_window(d::window_at(x, y));
    let desktop = class_is(root, &["Progman", "WorkerW"]);
    let folder = match shell_location::folder_of(root) {
        (Some(f), _) if !f.is_empty() => f,
        (_, true) => return Err("the window shows a place that isn't a folder (This PC, a library, a zip...)".into()),
        _ => return Err("Explorer didn't say which folder the window shows".into()),
    };
    match d::item_at(x, y) {
        None => Err("Windows didn't say what is under the cursor".into()),
        Some(AtPoint::Background) => Ok((folder, desktop)),
        Some(AtPoint::Item(name)) => {
            let p = paths::combine(&folder, &name);
            if !name.is_empty() && !name.contains_char('\\') && paths::dir_exists(&paths::to_long(&p)) {
                Ok((p, desktop))
            } else {
                Err("dropped on a file, or an item that isn't a folder on a disk".into())
            }
        }
        Some(AtPoint::Other(t)) => Err(format!("dropped on part of the window that isn't a folder (UI Automation type {t})")),
    }
}

/// Files Choppy can copy there. Err = why Windows does it.
fn check(files: &[WString], dest: &WString, desktop: bool) -> Result<(), String> {
    if files.is_empty() {
        return Err("no files on a disk in the drag (a zip's insides, a phone, an attachment...)".into());
    }
    let public = if desktop { sys::known_folder(Folder::PublicDesktop) } else { WString::new() };
    for f in files {
        let drive = f.len() >= 3 && f.at(1) == b':' as u16 && f.at(2) == b'\\' as u16;
        if !(drive || f.starts_with(r"\\")) || f.starts_with(r"\\?\") || f.starts_with(r"\\.\") {
            return Err("a dragged item isn't a file on a disk".into());
        }
        let up = f.to_upper_invariant().to_string_lossy();
        if up.contains(r"\$RECYCLE.BIN\") {
            return Err("files from the Recycle Bin".into());
        }
        let Some(parent) = paths::parent(f) else {
            return Err("a drive is dragged".into());
        };
        if paths::is_same_or_inside(dest, f) {
            return Err("a folder dropped into itself".into());
        }
        if paths::same_path(&parent, dest) {
            return Err("dropped where they already are".into());
        }
        if !public.is_empty() && paths::same_path(&parent, &public) {
            return Err("icons of the shared desktop moved around".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_stays_windows() {
        let w = |s: &str| WString::from(s);
        let dest = w(r"D:\dst");
        assert!(check(&[w(r"C:\a\x.txt"), w(r"C:\a\folder")], &dest, false).is_ok());
        assert!(check(&[w(r"\\nas\share\x.txt")], &dest, false).is_ok());
        assert!(check(&[], &dest, false).is_err());
        assert!(check(&[w(r"D:\dst\x.txt")], &dest, false).is_err(), "already there");
        assert!(check(&[w(r"d:\DST\x.txt")], &dest, false).is_err(), "already there, other case");
        assert!(check(&[w(r"D:\")], &dest, false).is_err(), "a drive");
        assert!(check(&[w(r"D:\dst")], &w(r"D:\dst\sub"), false).is_err(), "into itself");
        assert!(check(&[w(r"D:\dst")], &dest, false).is_err(), "onto itself");
        assert!(check(&[w(r"C:\$Recycle.Bin\S-1-5-21\$RABC.txt")], &dest, false).is_err());
        assert!(check(&[w(r"::{20D04FE0-3AEA-1069-A2D8-08002B30309D}")], &dest, false).is_err());
        assert!(check(&[w(r"x.txt")], &dest, false).is_err());
    }
}
