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

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::{paste_log, shell_location};
use crate::engine::paths;
use crate::sys::drag::{self as d, AtPoint, DropZone};
use crate::sys::{self, Folder};
use crate::wstr::WString;

const WM_LBUTTONUP: u32 = 0x0202;
const WM_APP_DROP: u32 = 0x8000 + 0x44;
const VK_MENU: u32 = 0x12;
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
    let timer = sys::thread_timer(250);
    let _ = ready.send(());
    sys::thread_message_loop(tick);
    sys::thread_timer_kill(timer);
    mouse_hook(false);
    let ev = EVENTS.swap(0, SeqCst);
    if ev != 0 {
        d::capture_events_remove(ev);
    }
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
            mouse_hook(false);
        }
    }
}

/// Every 250 ms: the watchdog, a hook left in after its drag, the WinEvent hook if it couldn't start.
fn tick() {
    if HELD.load(SeqCst) {
        let held = micros().saturating_sub(HELD_AT.load(SeqCst)) / 1000;
        let limit = if ZONE_UP.load(SeqCst) { HOLD_ZONE_MS } else { HOLD_MS };
        if held > limit && give_back() {
            note_left("Choppy took too long to look at it");
        }
        return;
    }
    if MOUSE.load(SeqCst) != 0 {
        let drag = DRAG.load(SeqCst);
        let fg = sys::foreground_window();
        if drag == 0 || d::capture_in_thread_of(fg) != Some(drag) {
            DRAG.store(0, SeqCst);
            mouse_hook(false);
        }
    }
    if EVENTS.load(SeqCst) == 0 {
        EVENTS.store(d::capture_events_set(on_capture), SeqCst);
    }
}

/// The mouse hook's answer (on the watch thread, only while Explorer drags). Takes only the real button let go over a
/// folder's view in Explorer or on the desktop (a button typed by another program too: remote control, a script;
/// only Choppy's own hand-back is left alone).
fn on_mouse(msg: u32, x: i32, y: i32, extra: usize) -> bool {
    if msg != WM_LBUTTONUP || extra == OWN_MOUSE || HELD.load(SeqCst) {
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
    d::send_mouse(HELD_X.load(SeqCst), HELD_Y.load(SeqCst), true, OWN_MOUSE);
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
