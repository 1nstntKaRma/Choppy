//! The opt-in test driver (TestHook.cs, CHOPPY_TESTHOOK=<dir>): reads <dir>\cmd.txt, runs the lines, appends results
//! to out.txt. Never moves the real mouse or keyboard: buttons are pressed in code, pictures are drawn off-screen.
//! CHOPPY_PARK=1 keeps every window off-screen with no taskbar button. The same commands and answers as the C#:
//!   shot main|conflict|settings|dialog|benchmark|unithelp file.png     press pause|skip|cancel|verify|unit|queue|retry
//!   conflict replace|skip|keepboth|compare [all]   dialog 1|2   about   settings open|close   set key value
//!   benchmark ...   state file.json   enqueue copy|move|paste ...args separated by |   quit
//!   update state|fake vX|click tray|settings|done|updated vX settings|tray|failed text (2.02)
//!   shot trayicon file.png [px]   shot traymenu file.png
#![deny(unsafe_code)]

use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::Duration;

use crate::sys::win;
use crate::ui::host::Window;

/// With the test hook, CHOPPY_DPI96=1 makes the UI thread DPI-unaware before any window exists: every window at
/// 96 DPI (100 %), as the C# test hook on the rust branch does, for the step-4 pictures at 100 %.
pub fn dpi96_if_asked() {
    if std::env::var("CHOPPY_DPI96").as_deref() == Ok("1") && std::env::var("CHOPPY_TESTHOOK").is_ok_and(|d| !d.is_empty()) {
        win::thread_dpi_unaware();
    }
}

pub fn park() -> bool {
    std::env::var("CHOPPY_PARK").as_deref() == Ok("1")
}

pub struct TestHook {
    stop: Arc<AtomicBool>,
}

/// The pictures are drawn at 1.5 x (144 DPI), like the C#'s RenderTargetBitmap.
const SHOT_DPI: f64 = 144.0;

impl TestHook {
    pub fn start(dir: &str) -> TestHook {
        let dir = PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        let now = crate::ui::format::When::from_local_file_time(crate::sys::now_local_file_time());
        let ms = (crate::sys::now_local_file_time() / 10_000) % 1000;
        let sec = (crate::sys::now_local_file_time() / 10_000_000) % 60;
        append(&dir.join("out.txt"), &format!("ready {:02}:{:02}:{:02}.{:03}\r\n", now.hour, now.minute, sec, ms));
        // the files are read and written on a thread of its own (a busy disk never holds the UI thread up); the
        // commands run on the UI thread
        let stop = Arc::new(AtomicBool::new(false));
        let (d, s) = (dir.clone(), stop.clone());
        let _ = std::thread::Builder::new().name("Test hook".into()).spawn(move || {
            while !s.load(SeqCst) {
                std::thread::sleep(Duration::from_millis(40));
                poll(&d, &s);
            }
        });
        TestHook { stop }
    }
}

impl Drop for TestHook {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
    }
}

/// The copy window number `n` (1 = the main one).
fn nth_main(n: &str) -> Option<Rc<std::cell::RefCell<crate::ui::main_window::MainWindow>>> {
    let i = n.trim().parse::<usize>().ok()?.checked_sub(1)?;
    crate::app::main_windows().get(i).cloned()
}

/// A line for the tests in <dir>\out.txt (what the app would have done: "power off").
pub fn note(dir: &Path, line: &str) {
    append(&dir.join("out.txt"), &format!("{line}\r\n"));
}

fn append(f: &Path, text: &str) {
    if let Ok(mut fh) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
        let _ = fh.write_all(text.as_bytes());
    }
}

/// On the hook's thread: the commands in cmd.txt, each run on the UI thread in turn, its answer written here.
fn poll(dir: &Path, stop: &AtomicBool) {
    let f = dir.join("cmd.txt");
    if !f.exists() {
        return;
    }
    // File.ReadAllLines (UTF-8, a BOM skipped), then the file goes
    let Ok(bytes) = std::fs::read(&f) else { return };
    if std::fs::remove_file(&f).is_err() {
        return;
    }
    let text = String::from_utf8_lossy(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes)).to_string();
    let out = dir.join("out.txt");
    for raw in text.split('\n') {
        let line = raw.trim().to_string();
        if line.is_empty() {
            continue;
        }
        let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
        let o = out.clone();
        win::post(Box::new(move || {
            let result = match catch_unwind(AssertUnwindSafe(|| run(&line))) {
                Ok(r) => r,
                Err(e) => format!("error {}", crate::engine::panic_message(e.as_ref())),
            };
            let text = format!("{line} => {result}\r\n");
            if line == "quit" {
                // the process ends right after this: written now
                append(&o, &text);
                let _ = tx.send(None);
            } else {
                let _ = tx.send(Some(text));
            }
        }));
        let answer = loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(a) => break a,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !stop.load(SeqCst) => {}
                Err(_) => return,
            }
        };
        if let Some(text) = answer {
            append(&out, &text);
        }
    }
}

fn run(line: &str) -> String {
    let (cmd, arg) = match line.split_once(' ') {
        Some((c, a)) => (c, a),
        None => (line, ""),
    };
    match cmd {
        "shot" => {
            let (what, file) = arg.split_once(' ').unwrap_or((arg, ""));
            let file = PathBuf::from(file);
            // the settings' "?" card is a pop-up of its own: "set unithelp 1", then "shot unithelp file.png"
            if what == "trayicon" {
                let (f, px) = file.to_str().unwrap_or("").rsplit_once(' ').and_then(|(f, n)| n.parse::<i32>().ok().map(|n| (f.to_string(), n))).unwrap_or((file.display().to_string(), 0));
                return if crate::ui::tray_menu::shot_icon(Path::new(&f), px) { "ok".into() } else { "failed".into() };
            }
            if what == "traymenu" {
                return if crate::ui::tray_menu::shot(&file) { "ok".into() } else { "failed".into() };
            }
            if what == "unithelp" {
                let Some(s) = crate::app::with(|a| a.settings.clone()).flatten() else { return "settings not open".into() };
                let Ok(s) = s.try_borrow() else { return "busy".into() };
                s.c.shot_unit_help(&s.host, &file);
                return "ok".into();
            }
            let ok = match what {
                "conflict" => shot(crate::app::with(|a| a.conflict.clone()).flatten(), &file),
                "settings" => shot(crate::app::with(|a| a.settings.clone()).flatten(), &file),
                "history" => shot(crate::app::with(|a| a.history.clone()).flatten(), &file),
                "dialog" => shot(crate::app::top_dialog(), &file),
                "benchmark" => shot(crate::app::with(|a| a.bench.clone()).flatten(), &file),
                "sizeup" => shot(crate::app::with(|a| a.sizeup.clone()).flatten(), &file),
                "menu" => crate::ui::popup_menu::shot(&file),
                // "main#2": the second copy window (a copy beside another)
                w if w.starts_with("main#") => shot(nth_main(&w[5..]), &file),
                _ => shot(crate::app::main_window(), &file),
            };
            if ok { "ok".into() } else { "no window".into() }
        }
        "press" => {
            // "press #2 pause": in the second copy window
            let (m, what) = match arg.trim().strip_prefix('#').and_then(|r| r.split_once(' ')) {
                Some((n, what)) => (nth_main(n), what),
                None => (crate::app::main_window(), arg.trim()),
            };
            let Some(m) = m else { return "no main window".into() };
            let Ok(mut m) = m.try_borrow_mut() else { return "busy".into() };
            let Window { host, c } = &mut *m;
            c.press_for_test(host, what.trim());
            "ok".into()
        }
        "windows" => {
            // the copy windows and what each shows: "2 | Copying 41% D:\x | Copying 12% X:\y"
            let ws = crate::app::main_windows();
            let mut out = ws.len().to_string();
            for w in ws.iter() {
                out += &match w.try_borrow() {
                    Ok(m) => format!(" | {}", m.c.summary_for_test(&m.host)),
                    Err(_) => " | busy".into(),
                };
            }
            out
        }
        "conflict" => {
            let Some(w) = crate::app::with(|a| a.conflict.clone()).flatten() else { return "no conflict window".into() };
            let Ok(mut w) = w.try_borrow_mut() else { return "busy".into() };
            let Window { host, c } = &mut *w;
            let p: Vec<&str> = arg.split(' ').collect();
            c.press_for_test(host, p[0], p.len() > 1 && p[1] == "all");
            "ok".into()
        }
        "dialog" => {
            let Some(d) = crate::app::top_dialog() else { return "no dialog".into() };
            let Ok(mut d) = d.try_borrow_mut() else { return "busy".into() };
            let Window { host, c } = &mut *d;
            match arg.trim().parse::<i32>() {
                Ok(r) => {
                    c.answer(host, r);
                    "ok".into()
                }
                Err(_) => "error Input string was not in a correct format.".into(),
            }
        }
        "about" => {
            // modal: opened after this command returns, so the hook keeps answering ("dialog 1" closes it)
            win::post_local(Box::new(|| {
                let owner = crate::app::with(|a| a.settings.clone())
                    .flatten()
                    .and_then(|s| s.try_borrow().ok().map(|s| s.host.win))
                    .or_else(|| crate::app::main_window().and_then(|m| m.try_borrow().ok().map(|m| m.host.win)));
                crate::ui::dialogs::about(owner);
            }));
            "ok".into()
        }
        "settings" => {
            if arg.trim() == "open" {
                let owner = crate::app::main_window().and_then(|m| m.try_borrow().ok().map(|m| m.host.win));
                crate::app::show_settings(owner);
            } else if let Some(s) = crate::app::with(|a| a.settings.clone()).flatten()
                && let Ok(mut s) = s.try_borrow_mut()
            {
                s.host.close();
            }
            "ok".into()
        }
        "history" => {
            // "history open" (from Settings), "history list", "history press retry 2|clear", "history close"
            let a = arg.trim();
            if a == "open" {
                crate::app::show_history();
                return "ok".into();
            }
            let Some(w) = crate::app::with(|a| a.history.clone()).flatten() else { return "history not open".into() };
            let Ok(mut w) = w.try_borrow_mut() else { return "busy".into() };
            let Window { host, c } = &mut *w;
            if a == "list" {
                return c.summary_for_test();
            }
            if a == "close" {
                host.close();
                return "ok".into();
            }
            if let Some(what) = a.strip_prefix("press ") {
                c.press_for_test(host, what.trim());
                return "ok".into();
            }
            "unknown history command".into()
        }
        "sizeup" => {
            // "sizeup open [C:\x|D:\]" (the start page without places), then "sizeup state|rows|click ...|key 28|menu|scan ...|home|close"
            let a = arg.trim();
            if a == "open computer" {
                // Explorer's "SizeUp My Computer"
                crate::app::show_sizeup_computer();
                return "ok".into();
            }
            if a == "open" || a.starts_with("open ") {
                let roots: Vec<crate::wstr::WString> = a[4..].split('|').map(|s| crate::wstr::WString::from(s.trim())).filter(|s| !s.is_empty()).collect();
                crate::app::show_sizeup((!roots.is_empty()).then_some(roots));
                return "ok".into();
            }
            let Some(w) = crate::app::with(|a| a.sizeup.clone()).flatten() else { return "sizeup not open".into() };
            let Ok(mut w) = w.try_borrow_mut() else { return "busy".into() };
            let Window { host, c } = &mut *w;
            if a == "close" {
                host.close();
                return "ok".into();
            }
            c.for_test(host, a)
        }
        "menu" => {
            // the right-click menu: "menu items", "menu pick Copy path"
            let a = arg.trim();
            if let Some(l) = a.strip_prefix("pick ") {
                return crate::ui::popup_menu::pick_for_test(l.trim());
            }
            crate::ui::popup_menu::items_for_test()
        }
        "benchmark" => {
            if arg.trim() == "open" {
                crate::app::show_benchmark();
                return "ok".into();
            }
            let Some(b) = crate::app::with(|a| a.bench.clone()).flatten() else { return "benchmark not open".into() };
            let Ok(mut b) = b.try_borrow_mut() else { return "busy".into() };
            let Window { host, c } = &mut *b;
            if arg.trim() == "close" {
                c.close_for_test(host);
                return "ok".into();
            }
            c.for_test(host, arg)
        }
        "set" => {
            let Some(s) = crate::app::with(|a| a.settings.clone()).flatten() else { return "settings not open".into() };
            let Ok(mut s) = s.try_borrow_mut() else { return "busy".into() };
            let Window { host, c } = &mut *s;
            let (k, v) = arg.split_once(' ').unwrap_or((arg, ""));
            c.set_for_test(host, k, v);
            "ok".into()
        }
        "state" => {
            let json = match crate::app::main_window() {
                Some(m) => match m.try_borrow() {
                    Ok(m) => m.c.state_for_test(&m.host),
                    Err(_) => "{\"phase\":\"busy\"}".into(),
                },
                None => "{\"phase\":\"no window\"}".into(),
            };
            // File.WriteAllText(..., Encoding.UTF8): with a byte order mark
            let mut b = vec![0xEF, 0xBB, 0xBF];
            b.extend_from_slice(json.as_bytes());
            match std::fs::write(arg.trim(), b) {
                Ok(_) => "ok".into(),
                Err(e) => format!("error {e}"),
            }
        }
        "enqueue" => {
            let args: Vec<crate::wstr::WString> = arg.split('|').map(|s| crate::wstr::WString::from(s.trim())).collect();
            crate::app::handle_args(&args);
            "ok".into()
        }
        "update" => crate::update::for_test(arg),
        "drag" => {
            // drag and drop in Explorer: is it watching, drops taken, drops left to Windows
            use crate::explorer::drag_hook as d;
            use std::sync::atomic::Ordering::SeqCst;
            format!("running={} taken={} left={}", d::running() as i32, d::TAKEN.load(SeqCst), d::LEFT.load(SeqCst))
        }
        "quit" => {
            crate::app::quit_for_test();
            "ok".into()
        }
        _ => "unknown command".into(),
    }
}

fn shot<C: crate::ui::host::Content>(w: Option<std::rc::Rc<std::cell::RefCell<Window<C>>>>, file: &Path) -> bool {
    let Some(w) = w else { return false };
    let Ok(mut w) = w.try_borrow_mut() else { return false };
    let Window { host, c } = &mut *w;
    host.shot(c, file, SHOT_DPI)
}
