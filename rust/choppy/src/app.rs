//! App.cs: one Choppy per user. A second start (Explorer paste, right-click, command line) hands its job to the first
//! through a pipe and exits at once, so the window opens instantly in the running copy (instance.rs).
//!   Choppy.exe copy|move <src...> <destDir>   Choppy.exe paste <destDir>   Choppy.exe --tray   Choppy.exe (settings)
//! The UI thread, the job manager's questions from the copy threads (conflicts, low space, administrator rights) as
//! windows, the copy / settings / Benchmark windows, the dialogs list, exiting when nothing is left, the tray (step 4);
//! the commands, the Explorer paste, the takeover, the quick first window, the resume offer, the administrator copy
//! and a crash's revive (step 5).
#![deny(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};

use crate::engine::copy_job::CopyJob;
use crate::engine::handoff;
use crate::engine::model::{ConflictAnswer, ConflictInfo, ConflictPolicy, JobSpec, OpKind};
use crate::engine::paths;
use crate::engine::settings::{Settings, app_paths};
use crate::explorer::{clipboard_files, drag_hook, icon_refresh, paste_hook, paste_log, shell_location, takeover};
use crate::job_manager::JobManager;
use crate::sys::gfx::Gfx;
use crate::sys::win::{self, Win};
use crate::ui::bench_window::{self, BenchWindow};
use crate::ui::conflict_window::{self, ConflictWindow, Incoming};
use crate::ui::dialogs::{self, DialogWindow};
use crate::ui::format;
use crate::ui::history_window::{self, HistoryWindow};
use crate::ui::host::Window;
use crate::ui::main_window::{self, MainWindow};
use crate::ui::settings_window::{self, SettingsWindow};
use crate::ui::sizeup_window::{self, SizeupWindow};
use crate::ui::tray_menu;
use crate::wstr::WString;

pub struct App {
    pub gfx: Rc<Gfx>,
    pub manager: Arc<JobManager>,
    /// The copy windows: the main one first, then one per copy that runs beside another.
    pub mains: Vec<Rc<RefCell<MainWindow>>>,
    pub settings: Option<Rc<RefCell<SettingsWindow>>>,
    pub history: Option<Rc<RefCell<HistoryWindow>>>,
    pub bench: Option<Rc<RefCell<BenchWindow>>>,
    pub sizeup: Option<Rc<RefCell<SizeupWindow>>>,
    pub conflict: Option<Rc<RefCell<ConflictWindow>>>,
    pub dialogs: Vec<Rc<RefCell<DialogWindow>>>,
    pub tray: bool,
    pub resident: bool,
    pub elevated: bool,
    pub hook: Option<crate::testhook::TestHook>,
    pub quit_requested: bool,
    /// a copy window was built in this process: the next ones come up at once (see schedule_warm_up)
    pub window_built: bool,
    pub resume_offered: bool,
    /// work on a thread that ends in a window (a paste being read): Choppy doesn't close meanwhile
    pub waiting: usize,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

static MANAGER: OnceLock<Arc<JobManager>> = OnceLock::new();

/// Runs `f` with the app (UI thread). Keep it short: never call into a window while holding it.
pub fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

pub fn gfx() -> Rc<Gfx> {
    with(|a| a.gfx.clone()).expect("the UI thread's app")
}

pub fn manager() -> Arc<JobManager> {
    MANAGER.get().cloned().expect("the job manager")
}

pub fn elevated() -> bool {
    with(|a| a.elevated).unwrap_or(false)
}

/// The main copy window (the first one).
pub fn main_window() -> Option<Rc<RefCell<MainWindow>>> {
    with(|a| a.mains.first().cloned()).flatten()
}

/// Every copy window, the main one first.
pub fn main_windows() -> Vec<Rc<RefCell<MainWindow>>> {
    with(|a| a.mains.clone()).unwrap_or_default()
}

/// Runs `f` on every copy window (a busy one right after).
pub fn with_mains(f: impl Fn(&mut MainWindow) + 'static) {
    let f = Rc::new(f);
    for w in main_windows() {
        match w.try_borrow_mut() {
            Ok(mut m) => f(&mut m),
            Err(_) => {
                let (f, w) = (f.clone(), Rc::downgrade(&w));
                win::post_local(Box::new(move || {
                    if let Some(w) = w.upgrade()
                        && let Ok(mut m) = w.try_borrow_mut()
                    {
                        f(&mut m);
                    }
                }));
            }
        }
    }
}

/// Runs `f` on the copy window `owner` (or the main one), right after this.
pub fn with_window(owner: Option<Win>, f: impl Fn(&mut MainWindow) + 'static) {
    win::post_local(Box::new(move || {
        let w = main_windows().into_iter().find(|w| w.try_borrow().is_ok_and(|m| Some(m.host.win) == owner)).or_else(main_window);
        if let Some(w) = w
            && let Ok(mut m) = w.try_borrow_mut()
        {
            f(&mut m);
        }
    }));
}

/// The copy window that shows `job` (else the main one).
fn window_of(job: &Arc<CopyJob>) -> Option<Rc<RefCell<MainWindow>>> {
    main_windows().into_iter().find(|w| w.try_borrow().is_ok_and(|m| m.c.shows(job))).or_else(main_window)
}

fn win_of(job: &Arc<CopyJob>) -> Option<Win> {
    window_of(job).and_then(|m| m.try_borrow().ok().map(|m| m.host.win))
}

/// A running copy that no window shows (the caller's own window, busy now, shows `mine`).
pub fn unshown_job(mine: Option<&Arc<CopyJob>>) -> Option<Arc<CopyJob>> {
    let wins = main_windows();
    manager().running().into_iter().filter(|j| !j.is_finished()).find(|j| {
        !mine.is_some_and(|m| Arc::ptr_eq(m, j)) && !wins.iter().any(|w| w.try_borrow().is_ok_and(|m| m.c.shows(j)))
    })
}

/// The copy windows follow the running copies (see place_jobs): once the manager's changes have settled.
fn windows_follow() {
    thread_local! {
        static PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if PENDING.with(|p| p.replace(true)) {
        return;
    }
    win::post_local(Box::new(|| {
        PENDING.with(|p| p.set(false));
        place_jobs();
        with_mains(|w| {
            let Window { host, c } = w;
            c.on_manager_changed(host);
        });
    }));
}

/// Every running copy is on screen: one no window shows goes to a window whose copy ended (and whose report isn't
/// held by its problems); with none, and every window busy with a copy that runs, to a new window beside them. A
/// report held on screen keeps the copy for its "Next copy ›". One copy at a time: the one window goes from copy to
/// copy, as before.
fn place_jobs() {
    for job in manager().running().into_iter().filter(|j| !j.is_finished()) {
        let wins = main_windows();
        if wins.is_empty() || wins.iter().any(|w| w.try_borrow().map(|m| m.c.shows(&job)).unwrap_or(true)) {
            // no window yet (show_main makes the first one), or shown (a busy window is asked again later)
            continue;
        }
        if let Some(w) = wins.iter().find(|w| w.try_borrow().is_ok_and(|m| m.c.free())) {
            if let Ok(mut m) = w.try_borrow_mut() {
                let Window { host, c } = &mut *m;
                c.take(host, job);
            }
            continue;
        }
        if wins.iter().any(|w| w.try_borrow().is_ok_and(|m| m.c.job_finished())) {
            continue;
        }
        let near = wins.last().and_then(|w| w.try_borrow().ok().map(|m| m.host.win));
        let Some(w) = main_window::create_near(manager(), near) else { continue };
        with(|a| a.mains.push(w.clone()));
        let park = crate::testhook::park();
        if let Ok(mut m) = w.try_borrow_mut() {
            let Window { host, c } = &mut *m;
            c.take(host, job);
            c.loaded(host);
            host.paint(c);
            host.win.show_drawn(!park);
        }
    }
}

/// The window of a copy that just started comes up (lift: above every other window for a moment).
fn show_job_window(job: &Arc<CopyJob>, lift: bool) {
    if main_windows().is_empty() {
        return show_main(lift);
    }
    place_jobs();
    let Some(w) = window_of(job) else { return };
    let Ok(mut m) = w.try_borrow_mut() else { return };
    let Window { host, c } = &mut *m;
    bring_up(host, c, lift);
}

/// App.Start: runs this Choppy (instance::claim got the mutex first): the UI thread, the job manager wired to the
/// windows, the pipe, the test hook; then `args`; the message loop. `elevated` = this is the short-lived administrator
/// copy (started by the user's own Choppy for a folder that needs administrator rights): its own mutex and pipe, no
/// keyboard hook, no tray, never touches the Run key, the right-click entries or Ultracopier. It runs its copy in its
/// own window and exits.
pub fn run(args: &[WString], mutex: crate::sys::NamedMutex, pipe_name: &str, elevated: bool) -> i32 {
    crate::testhook::dpi96_if_asked();
    crate::sys::com_init_sta();
    win::init_ui_thread();
    // an error on the UI thread is noted and Choppy goes on; one that ends the process: noted, and a Choppy that
    // watches Ctrl+V starts again in the tray
    win::on_ui_error(|e| note_error(&e, false));
    // signing out or shutting down ends Choppy on purpose: its guard starts nothing
    win::on_session_end(crate::guard::quitting);
    ELEVATED.store(elevated, std::sync::atomic::Ordering::SeqCst);
    crate::sys::on_crash(on_crash);
    let Some(gfx) = Gfx::new() else { return 1 };
    let manager = make_manager();
    let _ = MANAGER.set(manager.clone());
    APP.with(|a| {
        *a.borrow_mut() = Some(App {
            gfx,
            manager,
            mains: Vec::new(),
            settings: None,
            history: None,
            bench: None,
            sizeup: None,
            conflict: None,
            dialogs: Vec::new(),
            tray: false,
            resident: false,
            elevated,
            hook: None,
            quit_requested: false,
            window_built: false,
            resume_offered: false,
            waiting: 0,
        })
    });
    crate::instance::listen(pipe_name, |a| win::post(Box::new(move || handle_args(&a))));
    if let Ok(dir) = std::env::var("CHOPPY_TESTHOOK")
        && !dir.is_empty()
    {
        let h = crate::testhook::TestHook::start(&dir);
        with(|a| a.hook = Some(h));
    }

    // the installer's own steps (--menu, --uninstall...) find the registry entries checked before they run
    let step = args.first().is_some_and(|a| a.starts_with("--"));
    if !elevated && step {
        takeover::refresh();
    }
    // "Default file manager" on: any start of Choppy for a copy, a paste or the settings stays in the tray watching
    // Ctrl+V - a right-click paste brings the takeover back even if the tray copy was closed (not for the installer's
    // own steps like --menu, which wait for it to exit). The copy's window comes first: the tray, the hook and the
    // registry check follow right after it
    let takeover = !elevated && !app_paths::test_mode() && !step && Settings::current().explorer_takeover;
    if takeover {
        with(|a| a.resident = true);
    }
    handle_args(args);
    if !elevated && !step {
        win::idle(Box::new(move || {
            takeover::refresh();
            if takeover {
                apply_takeover();
            }
        }));
    }
    if !elevated {
        win::idle(Box::new(offer_resume));
    }
    // a new icon in this exe: Explorer's icon cache still has the old one (taskbar pins, Start menu)
    if !elevated && !step {
        win::idle(Box::new(|| {
            let _ = std::thread::Builder::new().name("icon refresh".into()).spawn(|| {
                let _ = std::panic::catch_unwind(icon_refresh::if_changed);
            });
        }));
    }
    // test files a benchmark left behind (Choppy closed or the PC went off while it ran)
    if !elevated {
        win::idle(Box::new(|| {
            let _ = std::thread::Builder::new().name("bench leftovers".into()).spawn(|| {
                let _ = std::panic::catch_unwind(crate::bench::files::clean_leftovers);
            });
        }));
    }
    let code = win::run_loop();
    // OnExit: a quit on purpose - the guard (if any) leaves without starting anything
    crate::guard::quitting();
    paste_hook::stop();
    drag_hook::stop();
    // the app (its windows, the test hook's timer) goes now, while the UI thread's other thread-locals are still there:
    // left to the thread's end, it would reach for ones already gone (Rust aborts then: exit code 0xC0000409)
    let app = APP.with(|a| a.borrow_mut().take());
    drop(app);
    win::tray_remove();
    // the taskbar's thread hands that to Explorer (a hung Explorer doesn't keep Choppy from ending)
    win::taskbar_flush(1500);
    mutex.release(); // one Choppy per user until here
    drop(mutex);
    code
}

static ELEVATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// errors.txt in the data folder: DateTime.Now + " " + the error ("(closed) " first when it ended Choppy).
pub fn note_error(text: &str, closed: bool) {
    let now = crate::sys::file_time_to_local(crate::sys::now_file_time()).map(|t| crate::sys::general_date_time(&t)).unwrap_or_default();
    let line = format!("{now} {}{text}\r\n", if closed { "(closed) " } else { "" });
    let path = app_paths::data_dir().join("errors.txt");
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(path) {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

/// OnCrash: an error ended the process. Noted; a Choppy that watched Ctrl+V starts again in the tray (not when it
/// fails right at the start: it would only fail again).
fn on_crash() {
    note_error("the process ended on an error Windows reported", true);
    // the guard starts it again once this process is completely gone
    if crate::guard::running() {
        return;
    }
    let elevated = ELEVATED.load(std::sync::atomic::Ordering::SeqCst);
    if elevated || app_paths::test_mode() || crate::started().elapsed().as_secs() < 30 {
        return;
    }
    // the settings may be held by the thread that failed: not waited for
    let on = match Settings::try_current() {
        Some(s) => s.explorer_takeover,
        None => return,
    };
    if !on {
        return;
    }
    paste_log::write("Choppy closed on an error; started again in the tray.");
    let _ = std::process::Command::new(takeover::exe_path().to_os()).arg("--revive").arg(crate::sys::current_pid().to_string()).spawn();
}

fn make_manager() -> Arc<JobManager> {
    let mut m = JobManager::default();
    m.dispatch = Some(Arc::new(win::post));
    m.on_ui_thread = Some(Arc::new(win::on_ui_thread));
    m.ask = Some(Arc::new(ask_conflict));
    m.ask_low_space = Some(Arc::new(ask_low_space));
    m.ask_elevate = Some(Arc::new(ask_elevate));
    m.job_started = Some(Arc::new(|j: &Arc<CopyJob>| {
        if j.spec.handoff_path.is_some() {
            crate::engine::handoff::report(j); // keeps the user's Choppy up to date
        }
        // a new copy: its window comes up on top
        let j = j.clone();
        win::post(Box::new(move || show_job_window(&j, true)));
    }));
    m.all_done = Some(Arc::new(|last| {
        let last = last.cloned();
        win::post(Box::new(move || {
            crate::update::copies_done(); // an update that waited for the copies
            shut_down_if_asked(last);
            maybe_exit();
        }))
    }));
    let m = Arc::new(m);
    m.on_changed(Arc::new(windows_follow));
    m
}

// ================= commands =================

pub fn handle_args(args: &[WString]) {
    let cmd = args.first().map(|a| a.to_lower_invariant().to_string_lossy()).unwrap_or_default();
    if elevated() {
        // the administrator copy does its one job and nothing else
        if cmd == handoff::ARG && args.len() > 1 {
            let record = std::path::PathBuf::from(args[1].to_os());
            let fp = args.get(2).map(|a| a.to_string_lossy());
            if let Some(hs) = handoff::load(&record, fp.as_deref()) {
                manager().enqueue(hs);
            }
        } else if cmd == "--quit" {
            quit_from_tray();
            return;
        }
        maybe_exit();
        return;
    }
    match cmd.as_str() {
        "--tray" => {
            with(|a| a.resident = true);
            apply_takeover();
        }
        "copy" | "move" => {
            if args.len() < 3 {
                show_settings(None);
            } else if let Some(spec) =
                new_spec(if cmd == "move" { OpKind::Move } else { OpKind::Copy }, &args[1..args.len() - 1], &args[args.len() - 1], "Command line")
            {
                manager().enqueue(spec);
                show_main(true);
            }
        }
        "paste" => paste_into(args.get(1), "Right-click"),
        // Explorer's "SizeUp Folder / Drive" (a folder, a drive, the folder a window shows), "SizeUp My Computer"
        // (--computer: This PC's right-click), or the start page
        "--sizeup" => {
            if args.get(1).is_some_and(|a| a.eq_ignore_case_str("--computer")) {
                show_sizeup_computer();
            } else {
                let roots: Vec<WString> = args[1..].iter().filter(|a| !a.is_white_space()).map(sizeup_root).collect();
                show_sizeup((!roots.is_empty()).then_some(roots));
            }
        }
        "--resume" => offer_resume(),
        "--takeover" => {
            let on = args.get(1).is_some_and(|a| a.eq_ignore_case_str("on"));
            switch_takeover(on, |err| {
                settings_reload();
                if let Some(err) = err {
                    dialogs::show(None, "Couldn't change the Explorer setting", &err, "OK", None, |_| {});
                }
            });
        }
        "--menu" => {
            takeover::ensure_menu();
            icon_refresh::if_changed(); // the installer runs this right after it replaced the exe
        }
        "--uninstall" => {
            takeover::remove_all();
            quit_from_tray();
            return;
        }
        "--quit" => {
            quit_from_tray();
            return;
        }
        // the update script: the new Choppy is in place / what went wrong (either way the tray comes back with
        // Default file manager on)
        "--updated" | "--update-failed" => {
            let takeover = Settings::current().explorer_takeover;
            if takeover {
                apply_takeover();
            }
            let a1 = args.get(1).map(|a| a.to_string_lossy()).unwrap_or_default();
            if cmd == "--updated" {
                crate::update::updated(&a1, args.get(2).is_some_and(|a| a.eq_ignore_case_str("settings")));
            } else {
                crate::update::failed(&a1);
            }
        }
        // Choppy opened by itself (the Start menu, the tray's Show Choppy with no copy): its start page
        _ => show_sizeup(None),
    }
    maybe_exit();
}

/// "C:" (a drive as Explorer's %V can give it) is the drive's top folder, not the current folder on it.
fn sizeup_root(a: &WString) -> WString {
    let t = a.trim().trim_end_char('"');
    let u = t.units();
    if u.len() == 2 && u[1] == b':' as u16 {
        let mut w = t.clone();
        w.push_str("\\");
        return w;
    }
    // a relative path (the command line) from the current folder
    std::path::absolute(t.to_os()).map(|p| WString::from_os(p.as_os_str())).unwrap_or(t)
}

fn new_spec(op: OpKind, sources: &[WString], dest: &WString, origin: &str) -> Option<JobSpec> {
    let s = Settings::current();
    let mut spec = JobSpec {
        op,
        dest: paths::to_long(dest),
        verify: s.verify_copies,
        policy: s.policy,
        origin: origin.into(),
        ..JobSpec::new(op)
    };
    drop(s);
    for src in sources {
        if !src.is_white_space() {
            spec.sources.push(paths::to_long(src));
        }
    }
    (!spec.sources.is_empty() && !spec.dest.is_empty()).then_some(spec)
}

/// Pastes the files on the clipboard into a folder (right-click "Paste with Choppy", Chopping Trees' Ctrl+V). The
/// clipboard is read on a thread (another program can hold it for a moment, and the program that put the files there
/// is asked for them): the UI thread never waits for it.
pub fn paste_into(dest: Option<&WString>, origin: &str) {
    let Some(dest) = dest.filter(|d| !d.is_empty()).cloned() else {
        nothing_to_paste();
        return;
    };
    let origin = origin.to_string();
    off_thread("Paste", clipboard_files::read, move |files| match files {
        Some(f) => {
            paste_files(f, &dest, &origin);
        }
        None => nothing_to_paste(),
    });
}

fn nothing_to_paste() {
    dialogs::show(main_win(), "Nothing to paste", "Copy or cut some files first, then paste them here.", "OK", None, |_| {});
}

/// The files read from the clipboard go to `dest`: the copy starts, its window comes up on top. Files that were cut are
/// pasted once, as in Explorer (the clipboard is emptied unless it changed since).
fn paste_files(f: clipboard_files::Files, dest: &WString, origin: &str) -> bool {
    let Some(spec) = new_spec(if f.moved { OpKind::Move } else { OpKind::Copy }, &f.files, dest, origin) else { return false };
    manager().enqueue(spec);
    show_main(true);
    if f.moved && !app_paths::test_mode() {
        clipboard_files::empty_later(f.seq);
    }
    true
}

/// Runs `work` on a thread named `name`, then `then` with its answer on the UI thread (a panic in `work` = its
/// default). Choppy doesn't close while it waits (maybe_exit).
pub fn off_thread<T: Send + Default + 'static>(name: &str, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(T) + Send + 'static) {
    with(|a| a.waiting += 1);
    // kept here too: when no thread can be had, it runs here after all
    let job = Arc::new(std::sync::Mutex::new(Some((work, then))));
    let j = job.clone();
    let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
        let Some((work, then)) = j.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        let t = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_default();
        win::post(Box::new(move || off_thread_done(then, t)));
    });
    if spawned.is_err()
        && let Some((work, then)) = job.lock().unwrap_or_else(|e| e.into_inner()).take()
    {
        off_thread_done(then, work());
    }
}

fn off_thread_done<T>(then: impl FnOnce(T), t: T) {
    with(|a| a.waiting = a.waiting.saturating_sub(1));
    then(t);
    maybe_exit();
}

/// Files dragged in Explorer and dropped on a folder, Choppy's to copy or move (on the UI thread).
fn on_explorer_drop(files: Vec<WString>, dest: WString, moved: bool) {
    let Some(spec) = new_spec(if moved { OpKind::Move } else { OpKind::Copy }, &files, &dest, "Drag and drop") else { return };
    manager().enqueue(spec);
    show_main(true);
}

/// What the paste thread found for a Ctrl+V in Explorer (see on_explorer_paste).
#[derive(Default)]
enum ExplorerPaste {
    /// Explorer pastes it itself (why, for the log)
    #[default]
    Windows,
    WindowsBecause(&'static str),
    Files(WString, clipboard_files::Files),
}

/// The Ctrl+V hook took a paste in this Explorer window (on the UI thread). Which folder the window shows is asked of
/// Explorer, and the files are read from the clipboard, on a thread of its own: Explorer can be busy for a moment and
/// another program can hold the clipboard - the UI thread never waits for either. Then the copy starts here.
fn on_explorer_paste(explorer_window: isize) {
    off_thread("Explorer paste", move || explorer_paste_lookup(explorer_window), |found| match found {
        ExplorerPaste::Files(dest, f) => {
            let n = f.files.len();
            let what = format!("Choppy: {}{n}{} to {dest}", if f.moved { "move " } else { "copy " }, if n == 1 { " item" } else { " items" });
            if paste_files(f, &dest, "Explorer") {
                paste_log::write(&format!("{what} (window up {} ms after the key)", paste_hook::ms_since_press()));
            } else {
                paste_log::write(&what);
            }
        }
        ExplorerPaste::WindowsBecause(why) => {
            paste_log::write(why);
            paste_hook::replay_paste();
        }
        ExplorerPaste::Windows => {
            paste_log::write("Pasted by Windows: the folder or the files couldn't be read");
            paste_hook::replay_paste();
        }
    });
}

/// On the paste thread: the folder the Explorer window shows (asked of Explorer itself; it can be slow or busy for a
/// moment: asked again), then the files on the clipboard.
fn explorer_paste_lookup(explorer_window: isize) -> ExplorerPaste {
    crate::sys::com_init_sta();
    let mut dest = None;
    let mut is_virtual = false;
    for i in 0..3 {
        if dest.is_some() {
            break;
        }
        if i > 0 {
            crate::sys::sleep_ms(120);
        }
        (dest, is_virtual) = shell_location::folder_of(explorer_window);
        if is_virtual {
            break;
        }
    }
    let Some(dest) = dest else {
        // This PC, Libraries, a zip folder...: Explorer's own paste
        return ExplorerPaste::WindowsBecause(if is_virtual {
            "Pasted by Windows: the window shows a place that isn't a folder (This PC, a library, a zip...)"
        } else {
            "Pasted by Windows: Explorer didn't say which folder the window shows"
        });
    };
    match clipboard_files::read_busy() {
        (Some(f), _) => ExplorerPaste::Files(dest, f),
        (None, true) => ExplorerPaste::WindowsBecause("Pasted by Windows: another program kept the clipboard open"),
        (None, false) => ExplorerPaste::WindowsBecause("Pasted by Windows: no files on the clipboard any more"),
    }
}

// ================= windows =================

/// Shows the copy window. lift = a new copy was started: the window comes up above every other window, then after
/// a moment goes back to normal stacking (it stays in front until the user clicks something else).
pub fn show_main(lift: bool) {
    let park = crate::testhook::park();
    let w = match main_window() {
        Some(w) => w,
        None => {
            with(|a| a.window_built = true);
            let Some(w) = main_window::create(manager()) else { return };
            with(|a| a.mains.push(w.clone()));
            if let Ok(mut m) = w.try_borrow_mut() {
                let Window { host, c } = &mut *m;
                c.loaded(host);
            }
            w
        }
    };
    // the other copy windows (closed to the tray while their copy runs) come back too
    for o in main_windows().iter().skip(1) {
        if let Ok(mut m) = o.try_borrow_mut() {
            let Window { host, c } = &mut *m;
            if !host.win.is_visible() && !c.job_finished() {
                host.paint(c);
                host.win.show_drawn(!park);
            }
        }
    }
    let Ok(mut m) = w.try_borrow_mut() else { return };
    let Window { host, c } = &mut *m;
    bring_up(host, c, lift);
}

fn bring_up(host: &mut crate::ui::host::Host, c: &mut crate::ui::main_window::MainContent, lift: bool) {
    let park = crate::testhook::park();
    if lift && !park {
        host.win.set_topmost(true); // before Show: it appears on top, not behind Explorer
    }
    if !host.win.is_visible() {
        host.paint(c);
        host.win.show_drawn(!park);
    }
    if host.win.is_minimized() {
        host.win.restore();
    }
    if park {
        return;
    }
    // Windows may refuse the focus to a program in the background; on top it is seen at once all the same
    let active = host.win.activate();
    if lift || !active {
        c.lift(host);
    }
}

// ---------- a quick first window ----------

/// The first window of a process is slower to build: Direct2D and DirectWrite set up the window's target, its fonts
/// and text layouts then. A Choppy that waits in the tray builds one off-screen a few seconds after it starts and
/// closes it again, so the first copy's window is as quick as the rest. The Explorer folder lookup is run once too.
fn schedule_warm_up() {
    if with(|a| a.window_built || a.elevated).unwrap_or(true) {
        return;
    }
    win::timer(3000, true, Rc::new(|| win::idle(Box::new(warm_up))));
}

fn warm_up() {
    if with(|a| a.window_built || !a.mains.is_empty()).unwrap_or(true) {
        return;
    }
    with(|a| a.window_built = true);
    main_window::warm_up(manager());
    if !app_paths::test_mode() {
        let _ = shell_location::folder_of(0);
    }
}

pub fn show_settings(owner: Option<Win>) {
    if let Some(s) = with(|a| a.settings.clone()).flatten() {
        if let Ok(s) = s.try_borrow() {
            s.host.win.activate();
        }
        return;
    }
    if let Some(w) = settings_window::create(owner) {
        with(|a| a.settings = Some(w));
    }
    crate::update::start();
}

pub fn settings_win() -> Option<Win> {
    with(|a| a.settings.clone()).flatten().and_then(|s| s.try_borrow().ok().map(|s| s.host.win))
}

/// The settings window paints again (the update label came or went).
pub fn settings_invalidate() {
    if let Some(s) = with(|a| a.settings.clone()).flatten()
        && let Ok(s) = s.try_borrow()
    {
        s.host.invalidate();
    }
}

/// The Benchmark window (one at a time; it isn't owned by the settings, so closing those leaves it open).
pub fn show_benchmark() {
    if let Some(b) = with(|a| a.bench.clone()).flatten() {
        if let Ok(b) = b.try_borrow() {
            if b.host.win.is_minimized() {
                b.host.win.restore();
            }
            b.host.win.activate();
        }
        return;
    }
    if let Some(w) = bench_window::create() {
        with(|a| a.bench = Some(w));
    }
}

/// The settings window shows the settings as they are now (the copy window's quick toggles changed them, or the
/// Default file manager switch finished).
pub fn settings_reload() {
    with_settings(|c, host| {
        let f = host.ui.focus;
        c.reload(f);
        host.invalidate();
    });
}

/// Runs `f` on the settings window (see with_sizeup).
pub fn with_settings(f: impl FnOnce(&mut crate::ui::settings_window::SettingsContent, &mut crate::ui::host::Host) + 'static) {
    thread_local! {
        static LATER: RefCell<Later<crate::ui::settings_window::SettingsContent>> = RefCell::new(Later::default());
    }
    in_order(&LATER, || with(|a| a.settings.clone()).flatten(), Box::new(f));
}

pub fn register_dialog(w: Rc<RefCell<DialogWindow>>) {
    with(|a| a.dialogs.push(w));
}

pub fn dialog_closed() {
    win::post_local(Box::new(|| {
        with(|a| a.dialogs.retain(|d| d.try_borrow().map(|d| !d.host.closed).unwrap_or(true)));
        maybe_exit();
    }));
}

pub fn top_dialog() -> Option<Rc<RefCell<DialogWindow>>> {
    with(|a| a.dialogs.last().cloned()).flatten()
}

pub fn main_closed() {
    win::post_local(Box::new(|| {
        with(|a| a.mains.retain(|w| w.try_borrow().map(|w| !w.host.closed).unwrap_or(true)));
        maybe_exit();
    }));
}
pub fn settings_closed() {
    win::post_local(Box::new(|| {
        with(|a| a.settings = None);
        maybe_exit();
    }));
}
pub fn bench_closed() {
    win::post_local(Box::new(|| {
        with(|a| a.bench = None);
        maybe_exit();
    }));
}

// ================= Size up =================

/// The Size up window: scanning `roots`, or its start page (None). One window: a new scan replaces the last one.
pub fn show_sizeup(roots: Option<Vec<WString>>) {
    open_sizeup(roots, false);
}

/// Explorer's "SizeUp My Computer" (This PC's right-click): every drive My Computer takes in, scanned.
pub fn show_sizeup_computer() {
    open_sizeup(None, true);
}

fn open_sizeup(roots: Option<Vec<WString>>, computer: bool) {
    if let Some(w) = with(|a| a.sizeup.clone()).flatten() {
        if let Ok(mut m) = w.try_borrow_mut() {
            let Window { host, c } = &mut *m;
            if let Some(r) = roots.filter(|r| !r.is_empty()) {
                c.start(host, r);
            } else if computer {
                c.scan_computer(host);
            }
            if host.win.is_minimized() {
                host.win.restore();
            }
            host.win.activate();
            win::foreground(host.win);
        }
        return;
    }
    if let Some(w) = sizeup_window::create(roots, computer) {
        with(|a| a.sizeup = Some(w));
    }
}

pub fn sizeup_closed() {
    win::post_local(Box::new(|| {
        with(|a| a.sizeup = None);
        maybe_exit();
    }));
}

/// Runs `f` on the Chopping Trees window: at once, or - while the window is busy with something of its own - right
/// after it, in the order asked (what its threads found is never lost).
pub fn with_sizeup(f: impl FnOnce(&mut crate::ui::sizeup_window::SizeupContent, &mut crate::ui::host::Host) + 'static) {
    thread_local! {
        static LATER: RefCell<Later<crate::ui::sizeup_window::SizeupContent>> = RefCell::new(Later::default());
    }
    in_order(&LATER, || with(|a| a.sizeup.clone()).flatten(), Box::new(f));
}

/// Work for one window kept in the order it came while the window is busy (see in_order): each for the window that
/// was open when it was asked (a window opened since doesn't get it).
pub struct Later<C> {
    work: std::collections::VecDeque<(usize, Box<dyn FnOnce(&mut C, &mut crate::ui::host::Host)>)>,
    armed: bool,
}

impl<C> Default for Later<C> {
    fn default() -> Self {
        Later { work: Default::default(), armed: false }
    }
}

/// How soon a busy window is tried again (ms).
const BUSY_AGAIN_MS: u32 = 15;

/// Runs `f` on the window `get` finds: at once when the window is free and nothing waits before it, else kept and run
/// (in order) as soon as the window is free - a window is busy only while its own handler runs (a menu or a dialog of
/// its own can be open then), so nothing a thread sends it is dropped. Without the window the work goes.
fn in_order<C: crate::ui::host::Content + 'static>(
    later: &'static std::thread::LocalKey<RefCell<Later<C>>>,
    get: fn() -> Option<Rc<RefCell<Window<C>>>>,
    f: Box<dyn FnOnce(&mut C, &mut crate::ui::host::Host)>,
) {
    let Some(w) = get() else { return };
    later.with(|l| l.borrow_mut().work.push_back((Rc::as_ptr(&w) as usize, f)));
    run_later(later, get);
}

fn run_later<C: crate::ui::host::Content + 'static>(later: &'static std::thread::LocalKey<RefCell<Later<C>>>, get: fn() -> Option<Rc<RefCell<Window<C>>>>) {
    let Some(w) = get() else {
        later.with(|l| l.borrow_mut().work.clear());
        return;
    };
    let this = Rc::as_ptr(&w) as usize;
    loop {
        let Ok(mut m) = w.try_borrow_mut() else {
            // busy: tried again in a moment (once, however much waits)
            if !later.with(|l| std::mem::replace(&mut l.borrow_mut().armed, true)) {
                win::after(
                    BUSY_AGAIN_MS,
                    Box::new(move || {
                        later.with(|l| l.borrow_mut().armed = false);
                        run_later(later, get);
                    }),
                );
            }
            return;
        };
        let Some((at, f)) = later.with(|l| l.borrow_mut().work.pop_front()) else { return };
        let Window { host, c } = &mut *m;
        if at == this && !host.closed {
            f(c, host);
        }
    }
}

// ================= copy history (Settings > Copy history) =================

/// The copy history (Settings > Copy history), over the Settings window when it is open. Its records are read on a
/// thread (the disk can be busy with a copy); the window comes once they are.
pub fn show_history() {
    if let Some(w) = with(|a| a.history.clone()).flatten() {
        if let Ok(w) = w.try_borrow() {
            w.host.win.activate();
        }
        return;
    }
    off_thread("History", crate::history::load, |entries| {
        if with(|a| a.history.is_some()).unwrap_or(false) {
            return;
        }
        if let Some(w) = history_window::create(settings_win(), entries) {
            with(|a| a.history = Some(w));
        }
    });
}

pub fn history_closed() {
    win::post_local(Box::new(|| {
        with(|a| a.history = None);
        maybe_exit();
    }));
}

/// A copy ended (its record is on the disk) or the history was cleared: an open history window shows it (read on a
/// thread).
pub fn history_changed() {
    if with(|a| a.history.is_none()).unwrap_or(true) {
        return;
    }
    off_thread("History", crate::history::load, |entries| {
        if let Some(w) = with(|a| a.history.clone()).flatten()
            && let Ok(mut w) = w.try_borrow_mut()
        {
            let Window { host, c } = &mut *w;
            if !host.closed {
                c.reload(host, entries);
            }
        }
    });
}

/// The history's Retry: the failed files of that copy, copied again.
pub fn retry_from_history(spec: JobSpec) {
    manager().enqueue(spec);
    show_main(true);
}

// ================= "Shut down" when the copies are done =================

thread_local! {
    static SHUT_DOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The copy window's "Shut down" toggle: once every copy is done (none running or waiting), the PC shuts down after
/// 30 s to cancel. Never saved: it is for the copies of this sitting only.
pub fn shut_down_armed() -> bool {
    SHUT_DOWN.with(|s| s.get())
}

pub fn set_shut_down(on: bool) {
    SHUT_DOWN.with(|s| s.set(on));
}

/// All copies are done: with "Shut down" on, the countdown. The toggle goes off either way; a last copy canceled by
/// the user means someone is there, so then nothing more happens.
fn shut_down_if_asked(last: Option<Arc<CopyJob>>) {
    if !shut_down_armed() || manager().busy() {
        return;
    }
    set_shut_down(false);
    with_mains(|w| w.host.invalidate());
    if last.is_some_and(|j| j.phase() == crate::engine::model::JobPhase::Canceled) {
        return;
    }
    paste_log::write("All copies done: shutting down in 30 s (Shut down was on).");
    dialogs::countdown(None, 30, |s| format!("Shutting down in {s} s"), "All copies are done.", "Shut down", "Cancel", |r| {
        if r == 1 || r == dialogs::TIME_UP {
            power_off();
        } else {
            paste_log::write("Shut down canceled.");
        }
    });
}

fn power_off() {
    if let Some(dir) = std::env::var_os("CHOPPY_TESTHOOK").filter(|d| !d.is_empty()) {
        // a test: written down, never done
        crate::testhook::note(std::path::Path::new(&dir), "power off");
        return;
    }
    paste_log::write("Shutting the PC down.");
    if let Err(code) = crate::sys::shut_down() {
        dialogs::show(None, "Couldn't shut down the PC", &crate::sys::error_text(code), "OK", None, |_| {});
    }
}

/// Exits when nothing is left to do (not in tray mode).
pub fn maybe_exit() {
    // no window left: the texts laid out for them go too (a Choppy in the tray waits small)
    if with(|a| a.mains.is_empty() && a.settings.is_none() && a.history.is_none() && a.bench.is_none() && a.sizeup.is_none() && a.dialogs.is_empty() && a.conflict.is_none()).unwrap_or(false) {
        gfx().forget_texts();
    }
    let quit = with(|a| {
        if a.resident || a.manager.busy() || a.waiting > 0 {
            return false;
        }
        if !a.mains.is_empty() || a.settings.is_some() || a.history.is_some() || a.bench.is_some() || a.sizeup.is_some() || !a.dialogs.is_empty() || a.conflict.is_some() {
            return false;
        }
        if a.hook.is_some() && !a.quit_requested {
            return false;
        }
        true
    })
    .unwrap_or(false);
    if quit {
        win::quit(0);
    }
}

// ================= engine questions (from copy threads) =================

/// One question at a time: copies running side by side take turns (a conflict, low space, administrator rights).
static QUESTION: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn question_turn() -> std::sync::MutexGuard<'static, ()> {
    QUESTION.lock().unwrap_or_else(|e| e.into_inner())
}

fn ask_conflict(job: &Arc<CopyJob>, info: &ConflictInfo) -> Option<ConflictAnswer> {
    let _turn = question_turn();
    if job.is_canceled() {
        // canceled while it waited for its turn
        return Some(ConflictAnswer { choice: ConflictPolicy::Skip, apply_to_all: true, cancel_job: true });
    }
    let (tx, rx) = mpsc::channel::<ConflictAnswer>();
    let inc = Incoming {
        incoming_path: info.incoming_path.to_string_lossy(),
        existing_path: info.existing_path.to_string_lossy(),
        incoming_size: info.incoming_size,
        existing_size: info.existing_size,
        incoming_time: info.incoming_time,
        existing_time: info.existing_time,
        remaining: info.remaining,
        op: info.op,
    };
    let job = job.clone();
    win::post(Box::new(move || open_conflict(inc, tx, &job)));
    Some(rx.recv().unwrap_or(ConflictAnswer { choice: ConflictPolicy::Skip, apply_to_all: false, cancel_job: false }))
}

fn open_conflict(inc: Incoming, tx: mpsc::Sender<ConflictAnswer>, job: &Arc<CopyJob>) {
    let owner = win_of(job).filter(|w| w.is_visible());
    if let Some(w) = conflict_window::create(inc, owner, tx) {
        with(|a| a.conflict = Some(w));
    }
}

/// Runs `f` on the open conflict window (its compare and thumbnail threads report through here; see with_sizeup).
pub fn with_conflict(f: impl FnOnce(&mut crate::ui::conflict_window::ConflictContent, &mut crate::ui::host::Host) + 'static) {
    thread_local! {
        static LATER: RefCell<Later<crate::ui::conflict_window::ConflictContent>> = RefCell::new(Later::default());
    }
    in_order(&LATER, || with(|a| a.conflict.clone()).flatten(), Box::new(f));
}

/// Runs `f` on the Benchmark window (its worker and scans report through here; see with_sizeup).
pub fn with_bench(f: impl FnOnce(&mut crate::ui::bench_window::BenchContent, &mut crate::ui::host::Host) + 'static) {
    thread_local! {
        static LATER: RefCell<Later<crate::ui::bench_window::BenchContent>> = RefCell::new(Later::default());
    }
    in_order(&LATER, || with(|a| a.bench.clone()).flatten(), Box::new(f));
}

pub fn conflict_closed() {
    win::post_local(Box::new(|| {
        // only the closed one: the next question (another copy's, or the same copy's next file) may already be open
        with(|a| a.conflict = a.conflict.take().filter(|w| w.try_borrow().map(|w| !w.host.closed).unwrap_or(true)));
        maybe_exit();
    }));
}

fn ask_low_space(job: &Arc<CopyJob>, need: i64, free: i64) -> bool {
    let _turn = question_turn();
    if job.is_canceled() {
        return false;
    }
    let (tx, rx) = mpsc::channel::<bool>();
    let dest = paths::to_short(&job.spec.dest).to_string_lossy();
    let job = job.clone();
    win::post(Box::new(move || {
        show_job_window(&job, false);
        let text = format!(
            "This copy needs {} and {dest} has {} free. Files that replace existing ones need less. Copy anyway?",
            format::size(need),
            format::size(free)
        );
        dialogs::ask(win_of(&job), "Not enough free space", &text, "Copy anyway", "Cancel", move |go| {
            let _ = tx.send(go);
        });
    }));
    rx.recv().unwrap_or(false)
}

/// The destination only lets administrators add files: copy the rest as administrator? (once per copy)
fn ask_elevate(job: &Arc<CopyJob>) -> bool {
    let _turn = question_turn();
    if job.is_canceled() {
        return false;
    }
    let (tx, rx) = mpsc::channel::<bool>();
    let dest = paths::to_short(&job.spec.dest).to_string_lossy();
    let verb = if job.spec.op == OpKind::Move { "Move" } else { "Copy" };
    let job = job.clone();
    win::post(Box::new(move || {
        show_job_window(&job, false);
        let text = format!("{dest}\n{verb} as administrator? The rest of this {} goes on in its own window.", verb.to_lowercase());
        dialogs::ask(win_of(&job), "This folder needs administrator rights", &text, &format!("{verb} as administrator"), "No", move |go| {
            let _ = tx.send(go);
        });
    }));
    rx.recv().unwrap_or(false)
}

fn main_win() -> Option<Win> {
    main_window().and_then(|m| m.try_borrow().ok().map(|m| m.host.win))
}

// ================= resume after a crash =================

/// The unfinished copies (the PC restarted or Choppy was closed) are offered one after another.
fn offer_resume() {
    if with(|a| std::mem::replace(&mut a.resume_offered, true)).unwrap_or(true) {
        return;
    }
    let m = manager();
    let mut known: std::collections::HashSet<String> = m.waiting_snapshot().iter().map(|s| s.id.clone()).collect();
    for c in m.running() {
        known.insert(c.spec.id.clone());
    }
    let list: Vec<JobSpec> =
        crate::engine::settings::journal::load_unfinished().into_iter().filter(|s| !known.contains(&s.id)).collect();
    offer_next(list.into_iter());
}

fn offer_next(mut rest: std::vec::IntoIter<JobSpec>) {
    let Some(mut spec) = rest.next() else {
        maybe_exit();
        return;
    };
    let what = format!("{} to {}", spec.title(), paths::to_short(&spec.dest));
    let text = format!(
        "{what} stopped before it finished (the PC restarted or Choppy was closed). Resuming keeps every file already copied and copies only the rest."
    );
    dialogs::show(main_win(), "Resume the unfinished copy?", &text, "Resume", Some("Forget it"), move |r| {
        if r == 1 {
            spec.resume_mode = true;
            manager().enqueue(spec);
        } else {
            crate::engine::settings::journal::remove(&spec);
        }
        offer_next(rest);
    });
}

// ================= tray =================

pub fn ensure_tray() {
    if crate::testhook::park() || elevated() || with(|a| a.tray).unwrap_or(true) {
        return;
    }
    with(|a| a.tray = true);
    win::tray_add(
        &crate::update::idle_tip(),
        Rc::new(|m| match m {
            // NotifyIcon.MouseClick (left) opens; the right button shows the menu
            0x0202 => win::post_local(Box::new(tray_open)),
            0x0205 => tray_menu::show(),
            _ => {}
        }),
    );
}

pub fn tray_open() {
    if manager().current().is_some() || main_window().is_some() {
        show_main(false);
    } else {
        show_sizeup(None);
    }
}

/// Tray tooltip: progress + speed now (avg) + time left while copying (NotifyIcon.Text: up to 63 characters).
pub fn set_tray_text(text: &str) {
    if !with(|a| a.tray).unwrap_or(false) {
        return;
    }
    // nothing copies: "Choppy", or the update that is out
    let text = if text == "Choppy" { crate::update::idle_tip() } else { text.to_string() };
    let t: String = text.chars().take(63).collect();
    win::tray_tip(&t);
}

pub fn quit_from_tray() {
    let go = || {
        let m = manager();
        // the waiting ones first, so none starts as the running ones end
        for s in m.waiting_snapshot() {
            m.remove(&s);
        }
        m.cancel_all();
        paste_hook::stop();
        drag_hook::stop();
        win::tray_remove();
        with(|a| a.tray = false);
        // the copies stop (5 s at most) while the windows go on answering
        fn quit_once_stopped(deadline: std::time::Instant) {
            if manager().running().iter().any(|c| !c.is_finished()) && std::time::Instant::now() < deadline {
                win::after(50, Box::new(move || quit_once_stopped(deadline)));
            } else {
                win::quit(0);
            }
        }
        quit_once_stopped(std::time::Instant::now() + std::time::Duration::from_secs(5));
    };
    if manager().busy() {
        dialogs::ask(main_win(), "Quit Choppy?", "A copy is still running. Quitting cancels it (files already copied stay).", "Quit", "Keep copying", move |yes| {
            if yes {
                go();
            }
        });
    } else {
        go();
    }
}

/// The test hook's "quit".
pub fn quit_for_test() {
    with(|a| a.quit_requested = true);
    manager().cancel_all();
    win::quit(0);
}

/// Default file manager wanted on (2) / off (1) by a click still being carried out; 0 = none.
static TAKEOVER_ASKED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Default file manager on/off from Settings, the tray's menu or the command line. The switch itself runs on a thread
/// (turning it on asks Ultracopier to quit and waits for it, seconds at worst); then this Choppy follows it (its tray,
/// its Ctrl+V hook) and `then` gets what went wrong (None = it worked), on the UI thread. Quick clicks: the last one
/// decides, the ones before it are left out.
pub fn switch_takeover(on: bool, then: impl FnOnce(Option<String>) + Send + 'static) {
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
    static LATEST: AtomicU64 = AtomicU64::new(0);
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let me = LATEST.fetch_add(1, SeqCst) + 1;
    TAKEOVER_ASKED.store(if on { 2 } else { 1 }, SeqCst);
    off_thread(
        "Takeover",
        move || {
            let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
            if LATEST.load(SeqCst) != me {
                return None;
            }
            takeover::switch(on)
        },
        move |err| {
            if LATEST.load(SeqCst) != me {
                return;
            }
            TAKEOVER_ASKED.store(0, SeqCst);
            if err.is_none() {
                apply_takeover();
            }
            then(err);
        },
    );
}

/// Default file manager as the last click asked, while it is still being carried out.
pub fn takeover_asked() -> Option<bool> {
    match TAKEOVER_ASKED.load(std::sync::atomic::Ordering::SeqCst) {
        2 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

/// Default file manager as the last click asked (while it is still being carried out), else as the settings say.
pub fn takeover_wanted() -> bool {
    takeover_asked().unwrap_or_else(|| Settings::current().explorer_takeover)
}

/// The takeover as the settings say now: on = in the tray watching Ctrl+V (the hook, a quick first window); off = the
/// hook stops, and an idle tray Choppy goes.
pub fn apply_takeover() {
    if elevated() || with(|_| ()).is_none() {
        return;
    }
    let on = Settings::current().explorer_takeover;
    if on {
        with(|a| a.resident = true);
        // a tray Choppy that ends without quitting is started again, once it is completely gone (guard.rs)
        crate::guard::start();
        ensure_tray();
        if !app_paths::test_mode() {
            paste_hook::start(Some(on_explorer_paste), false);
        }
        // drag and drop in Explorer (a test-mode Choppy only when its test asks for it)
        if !app_paths::test_mode() || std::env::var_os("CHOPPY_TEST_DRAG").is_some() {
            drag_hook::start(on_explorer_drop);
        }
        schedule_warm_up();
        crate::update::start();
    } else {
        paste_hook::stop();
        drag_hook::stop();
        let busy = manager().busy();
        let resident = with(|a| a.resident).unwrap_or(false);
        if resident && !busy && with(|a| a.tray).unwrap_or(false) {
            win::tray_remove();
            with(|a| a.tray = false);
        }
        with(|a| a.resident = false);
    }
    maybe_exit();
}
