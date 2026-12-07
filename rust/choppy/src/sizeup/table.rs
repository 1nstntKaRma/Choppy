//! Size up's administrator side. Places on NTFS drives can be read from their drive's table (sizeup::mft): in this
//! Choppy when it runs as administrator, else in a Choppy started as administrator when Windows does that without
//! asking (an administrator whose User Account Control is set to "Elevate without prompting"). The same administrator
//! Choppy lists the folders closed to the user's account that a listing came across. The scanner decides when
//! (sizeup::scan) and lists a place itself when this fails.
//!
//! The administrator Choppy gets a record as the force delete's does (`Choppy.exe --sizeup-table <record> <sha256>`),
//! one line for each piece of work (`job=C|<folder's file id, 0 = the whole drive>` or `list=<folder>`), does them at
//! once and leaves each tree next to the record as `<record>.<n>.tree` (or why not as `<record>.<n>.fail`);
//! `<record>.progress` says how far each one is, `<record>.control` = "cancel=0,2" stops those.
//!
//! The Size up window starts one ahead (`warm_up`): a record with `standby=1` and no work, the work coming later in
//! `<record>.work` (or "quit"), so a drive's reading starts without waiting for an administrator Choppy to get going.
//! Only where Windows starts one without asking (any program of the user's could have one then), and it ends by itself
//! when nothing comes (STANDBY_WAIT), when the window closes or when this Choppy is gone.
#![deny(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::mft::{self, Progress};
use super::tree::Tree;
use crate::app_paths;
use crate::engine::{handoff, paths, volume_probe};
use crate::sys;
use crate::wstr::WString;

pub const ARG: &str = "--sizeup-table";

/// One reading: drive `letter`, all of it or (`folder` = its file id there) one folder.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Job {
    pub letter: char,
    pub folder: Option<u64>,
}

/// What the administrator Choppy does: a place read from its drive's table, or a folder closed to the user's account
/// listed (with an administrator's right to read everything).
#[derive(Clone, Debug, PartialEq)]
pub enum Work {
    Table(Job),
    List(WString),
}

pub type Done = Arc<dyn Fn(usize, Result<Tree, String>) + Send + Sync>;

/// How long a standby administrator Choppy waits for work before it ends; used by this side only this long.
const STANDBY_WAIT: Duration = Duration::from_secs(120);
const STANDBY_USE: Duration = Duration::from_secs(110);

/// The administrator Choppy started ahead.
enum Slot {
    Empty,
    Starting,
    Ready { record: PathBuf, proc: sys::Process, at: Instant },
}

static STANDBY: Mutex<Slot> = Mutex::new(Slot::Empty);
static STANDBY_CV: Condvar = Condvar::new();

/// Starts an administrator Choppy ahead (the Size up window opened), where Windows does that without asking.
pub fn warm_up() {
    if sys::is_admin() || !helper_usable() {
        return;
    }
    {
        let mut g = super::scan::lock(&STANDBY);
        match &*g {
            Slot::Starting => return,
            Slot::Ready { proc, at, .. } if !proc.has_exited() && at.elapsed() < STANDBY_USE => return,
            _ => {}
        }
        if let Slot::Ready { record, .. } = std::mem::replace(&mut *g, Slot::Starting) {
            let _ = handoff::write_atomic(&handoff::with_ext(&record, ".work"), "quit");
        }
    }
    std::thread::spawn(|| {
        let started = save_record("standby=1\n").ok().and_then(|record| match launch(&record) {
            Ok(proc) => Some(Slot::Ready { record, proc, at: Instant::now() }),
            Err(_) => {
                clean(&record, 0);
                None
            }
        });
        *super::scan::lock(&STANDBY) = started.unwrap_or(Slot::Empty);
        STANDBY_CV.notify_all();
    });
}

/// Ends the administrator Choppy started ahead, if it is still waiting (the window closed).
pub fn cool_down() {
    let mut g = super::scan::lock(&STANDBY);
    if let Slot::Ready { record, .. } = std::mem::replace(&mut *g, Slot::Empty) {
        let _ = handoff::write_atomic(&handoff::with_ext(&record, ".work"), "quit");
    }
}

/// The administrator Choppy started ahead, still waiting (one starting is waited for), taken for this work.
fn take_standby(work: &[Work]) -> Option<(PathBuf, sys::Process)> {
    let mut g = super::scan::lock(&STANDBY);
    let until = Instant::now() + Duration::from_secs(10);
    while matches!(*g, Slot::Starting) && Instant::now() < until {
        g = STANDBY_CV.wait_timeout(g, Duration::from_millis(200)).map(|r| r.0).unwrap_or_else(|e| e.into_inner().0);
    }
    if !matches!(*g, Slot::Ready { .. }) {
        return None;
    }
    let Slot::Ready { record, proc, at } = std::mem::replace(&mut *g, Slot::Empty) else { return None };
    if proc.has_exited() || at.elapsed() >= STANDBY_USE || handoff::write_atomic(&handoff::with_ext(&record, ".work"), &lines(work)).is_err() {
        let _ = handoff::write_atomic(&handoff::with_ext(&record, ".work"), "quit");
        return None;
    }
    Some((record, proc))
}

/// The administrator Choppy can be used now (this one is, or Windows starts one without asking).
fn helper_usable() -> bool {
    !std::env::var("CHOPPY_SIZEUP_TABLE").is_ok_and(|v| v.trim() == "0") && !forced_prompt() && (sys::is_admin() || sys::elevates_silently())
}

/// Testing: acts as if Windows asked for an administrator's OK (CHOPPY_SIZEUP_PROMPT=1).
fn forced_prompt() -> bool {
    std::env::var("CHOPPY_SIZEUP_PROMPT").is_ok_and(|v| v.trim() == "1")
}

/// Windows asks for an administrator's OK before an administrator Choppy starts: folders closed to the user's account
/// are listed that way only when the user chooses to.
pub fn admin_on_ask() -> bool {
    static ASKS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ASKS.get_or_init(|| {
        !std::env::var("CHOPPY_SIZEUP_TABLE").is_ok_and(|v| v.trim() == "0") && !sys::is_admin() && (forced_prompt() || !sys::elevates_silently())
    })
}

/// A place on a drive of this PC (the administrator Choppy can list its closed folders).
pub fn on_this_pc(root: &WString) -> bool {
    on_letter(root).is_some_and(|(l, _)| local(l))
}

/// `root`'s drive letter and the rest of its path ("\Users"; "" for the drive itself), when it is on a drive letter.
fn on_letter(root: &WString) -> Option<(char, String)> {
    let long = paths::to_long(root).to_string_lossy();
    let s = long.strip_prefix(r"\\?\").unwrap_or(&long);
    let mut c = s.chars();
    let letter = c.next().filter(|l| l.is_ascii_alphabetic())?.to_ascii_uppercase();
    if c.next() != Some(':') {
        return None;
    }
    let rest = c.as_str().trim_end_matches('\\');
    (rest.is_empty() || rest.starts_with('\\')).then(|| (letter, rest.to_string()))
}

/// A drive of this PC (2 removable, 3 fixed).
fn local(letter: char) -> bool {
    matches!(sys::get_drive_type(&WString::from(format!("{letter}:\\"))), 2 | 3)
}

/// Folders closed to the user's account under `root` can be listed by the administrator Choppy (on a drive of this
/// PC: an administrator's Choppy doesn't see the user's network drives).
pub fn closed_listable(root: &WString) -> bool {
    on_letter(root).is_some_and(|(l, _)| local(l)) && helper_usable()
}

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// How `root` (as asked: "C:\", "c:", "\\?\C:\Users") can be read from its drive's table now: a whole NTFS drive of
/// this PC, or a folder on one (not a link: the folder that is really there). None = it is listed.
pub fn usable(root: &WString) -> Option<Job> {
    let (letter, rest) = on_letter(root)?;
    if !local(letter) {
        return None;
    }
    let vol = sys::get_volume_information(&WString::from(format!("{letter}:\\")), false)?;
    if !vol.file_system.to_string_lossy().eq_ignore_ascii_case("NTFS") || !helper_usable() {
        return None;
    }
    if rest.is_empty() {
        return Some(Job { letter, folder: None });
    }
    // a folder: on this drive itself (not behind a mount point or a link to elsewhere), and not a link
    let (serial, id, attrs) = sys::mft::file_id(&paths::to_long(root))?;
    let real_folder = attrs & FILE_ATTRIBUTE_DIRECTORY != 0 && attrs & FILE_ATTRIBUTE_REPARSE_POINT == 0;
    (serial == vol.serial && real_folder).then_some(Job { letter, folder: Some(id) })
}

fn slow_seek(letter: char) -> bool {
    volume_probe::probe(&paths::to_long(&WString::from(format!("{letter}:\\")))).is_slow_seek()
}

fn read_one(j: Job, p: &Progress) -> Result<Tree, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        mft::read_drive(j.letter, &WString::from(format!("{}:\\", j.letter)), slow_seek(j.letter), j.folder, p)
    }))
    .unwrap_or_else(|_| Err("the reading stopped on an error".into()))
}

/// Does this work; `done(n, tree or why not)` once for each (n = its place in `work`), as each one ends, on a thread
/// of its own. `progress` = one for each, in the same order (its `cancel` stops it). Tables are read here when this
/// Choppy is an administrator; closed folders are always listed by another Choppy (the rights that open them stay out
/// of this one, where copies run).
pub fn read(work: Vec<Work>, progress: Vec<Arc<Progress>>, done: Done) {
    let admin = sys::is_admin();
    let (here, there): (Vec<usize>, Vec<usize>) = (0..work.len()).partition(|&n| admin && matches!(work[n], Work::Table(_)));
    for n in here {
        let (Work::Table(j), p, done) = (work[n].clone(), progress[n].clone(), done.clone()) else { continue };
        std::thread::spawn(move || done(n, read_one(j, &p)));
    }
    if !there.is_empty() {
        let w: Vec<Work> = there.iter().map(|&n| work[n].clone()).collect();
        let p: Vec<Arc<Progress>> = there.iter().map(|&n| progress[n].clone()).collect();
        std::thread::spawn(move || elevated(w, p, Arc::new(move |k, r| done(there[k], r))));
    }
}

/// Lists folders closed to the user's account (in the administrator Choppy, its rights switched on): one tree for
/// each, or why not.
fn list_closed(folders: &[WString], progress: &[&Arc<Progress>]) -> Vec<Result<Tree, String>> {
    sys::force::enable_privileges();
    // a plain listing: no table readings or other Choppys from here
    sys::set_env_var("CHOPPY_SIZEUP_TABLE", "0");
    let threads = super::scan::threads_for(&folders[0]).min(16);
    let s = super::scan::Scan::start(folders, threads);
    while !s.done() {
        if progress.iter().all(|p| p.cancel.load(Relaxed)) {
            s.cancel();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if s.canceled() {
        return folders.iter().map(|_| Err("stopped".to_string())).collect();
    }
    let t = super::scan::lock(&s.tree);
    (0..folders.len())
        .map(|k| {
            let d = if folders.len() > 1 { t.dirs[0].children[k] } else { 0 };
            let r = &t.dirs[d as usize];
            if r.flags & (super::tree::DENIED | super::tree::FAILED) != 0 && r.children.is_empty() && r.own.files == 0 {
                Err("closed to an administrator too".to_string())
            } else {
                Ok(t.extract(d))
            }
        })
        .collect()
}

/// A path in a record: its UTF-16 units in hex (any name goes through as it is).
fn hex(p: &WString) -> String {
    p.units().iter().map(|u| format!("{u:04x}")).collect()
}

fn unhex(s: &str) -> Option<WString> {
    if s.is_empty() || !s.len().is_multiple_of(4) || !s.is_ascii() {
        return None;
    }
    let units: Option<Vec<u16>> = (0..s.len() / 4).map(|i| u16::from_str_radix(&s[i * 4..i * 4 + 4], 16).ok()).collect();
    units.map(WString::from_units)
}

/// The record the administrator Choppy reads: who asked, test mode, the work (its lines).
fn save_record(work: &str) -> Result<PathBuf, String> {
    let dir = app_paths::job_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    clean_stale(&dir);
    let path = dir.join(format!("{:016x}-{}.table", sys::now_file_time(), sys::current_pid()));
    let mut text = format!("parent={}\n", sys::current_pid());
    if app_paths::test_mode() {
        text += &format!("testdata={}\n", app_paths::data_dir().to_string_lossy());
    }
    text += work;
    handoff::write_atomic(&path, &text).map_err(|e| e.to_string())?;
    Ok(path)
}

fn out_file(record: &Path, n: usize, ext: &str) -> PathBuf {
    handoff::with_ext(record, &format!(".{n}.{ext}"))
}

fn clean(record: &Path, jobs: usize) {
    for n in 0..jobs {
        for ext in ["tree", "tree.tmp", "fail", "fail.tmp"] {
            let _ = std::fs::remove_file(out_file(record, n, ext));
        }
    }
    for ext in [".progress", ".progress.tmp", ".control", ".control.tmp", ".result", ".result.tmp", ".work", ".work.tmp"] {
        let _ = std::fs::remove_file(handoff::with_ext(record, ext));
    }
    let _ = std::fs::remove_file(record);
}

/// Records (and what came with them) of Choppys that are gone.
fn clean_stale(dir: &Path) {
    let Ok(list) = std::fs::read_dir(dir) else { return };
    for e in list.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(i) = name.find(".table") else { continue };
        let pid = name[..i].rsplit('-').next().and_then(|p| p.parse::<i32>().ok()).unwrap_or(0);
        if pid != sys::current_pid() as i32 && !handoff::alive(pid) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The user's side: starts the administrator Choppy and takes each tree as it comes.
fn elevated(work: Vec<Work>, progress: Vec<Arc<Progress>>, done: Done) {
    let fail = |which: &[usize], why: &str| which.iter().for_each(|&n| done(n, Err(why.to_string())));
    let all: Vec<usize> = (0..work.len()).collect();
    let (record, proc) = match take_standby(&work) {
        Some(x) => x,
        None => {
            let record = match save_record(&lines(&work)) {
                Ok(r) => r,
                Err(e) => return fail(&all, &e),
            };
            match launch(&record) {
                Ok(p) => (record, p),
                Err(code) => {
                    clean(&record, work.len());
                    return fail(&all, &sys::win32_message(code));
                }
            }
        }
    };
    let mut pending = all;
    let mut told: Vec<usize> = Vec::new();
    let mut exited_checks = 0;
    while !pending.is_empty() {
        if let Some(m) = handoff::read_map(&handoff::with_ext(&record, ".progress")) {
            for (n, p) in progress.iter().enumerate() {
                if let Some((r, t)) = m.get(&n.to_string()).and_then(|v| v.split_once('/')) {
                    p.read.store(r.parse().unwrap_or(0), Relaxed);
                    p.total.store(t.parse().unwrap_or(0), Relaxed);
                }
            }
        }
        // readings not wanted any more (the scan stopped, or listing the place won): "cancel=0,2"
        let stop: Vec<usize> = (0..progress.len()).filter(|&n| progress[n].cancel.load(Relaxed)).collect();
        if stop != told {
            let list: Vec<String> = stop.iter().map(|n| n.to_string()).collect();
            let _ = handoff::write_atomic(&handoff::with_ext(&record, ".control"), &format!("cancel={}", list.join(",")));
            told = stop;
        }
        pending.retain(|&n| {
            if let Ok(b) = std::fs::read(out_file(&record, n, "tree")) {
                let _ = std::fs::remove_file(out_file(&record, n, "tree"));
                done(n, Tree::from_bytes(&b).ok_or_else(|| "the administrator Choppy's tree couldn't be read".to_string()));
                return false;
            }
            if let Ok(b) = std::fs::read(out_file(&record, n, "fail")) {
                done(n, Err(String::from_utf8_lossy(&b).trim().to_string()));
                return false;
            }
            true
        });
        if pending.is_empty() {
            break;
        }
        if proc.has_exited() {
            // what it wrote last may land a moment after it ended
            exited_checks += 1;
            if exited_checks > 3 {
                fail(&pending, "the administrator Choppy ended without a result");
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    // its last progress note may still come: the files go once it has ended
    for _ in 0..100 {
        if proc.has_exited() {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    clean(&record, work.len());
}

/// Starts Choppy as administrator on the record. Err = the Win32 error.
fn launch(record: &Path) -> Result<sys::Process, u32> {
    let exe = std::env::current_exe().map_err(|e| e.raw_os_error().unwrap_or(5) as u32)?;
    let fp = handoff::fingerprint(record).map_err(|e| e.raw_os_error().unwrap_or(5) as u32)?;
    let args = WString::from(format!("{ARG} \"{}\" {fp}", record.to_string_lossy()));
    let dir = exe.parent().map(|d| WString::from_os(d.as_os_str())).unwrap_or_default();
    sys::shell_execute_runas(&WString::from_os(exe.as_os_str()), &args, &dir)
}

/// The record's lines for this work: "job=C|<folder's file id, 0 = the whole drive>", "list=<path in hex>".
fn lines(work: &[Work]) -> String {
    work.iter()
        .map(|w| match w {
            Work::Table(j) => format!("job={}|{}\n", j.letter, j.folder.unwrap_or(0)),
            Work::List(p) => format!("list={}\n", hex(p)),
        })
        .collect()
}

/// The record's work, in order (a line it doesn't understand is skipped: the outputs are numbered by the work read).
fn work_in(text: &str) -> Vec<Work> {
    text.lines()
        .filter_map(|l| {
            if let Some(v) = l.strip_prefix("job=") {
                let (l, f) = v.trim().split_once('|')?;
                let letter = l.chars().next().filter(|c| c.is_ascii_alphabetic())?.to_ascii_uppercase();
                let id: u64 = f.parse().ok()?;
                return Some(Work::Table(Job { letter, folder: (id != 0).then_some(id) }));
            }
            l.strip_prefix("list=").and_then(|v| unhex(v.trim())).map(Work::List)
        })
        .collect()
}

/// A standby administrator Choppy waits for its work (None: none came, or "quit", or the Choppy that started it is gone).
fn standby_work(record: &Path, text: &str) -> Option<Vec<Work>> {
    let parent: i32 = text.lines().find_map(|l| l.strip_prefix("parent=")).and_then(|p| p.trim().parse().ok()).unwrap_or(0);
    let file = handoff::with_ext(record, ".work");
    let start = Instant::now();
    let mut n = 0u32;
    while start.elapsed() < STANDBY_WAIT {
        if let Ok(b) = std::fs::read(&file) {
            let t = String::from_utf8_lossy(b.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(&b)).to_string();
            if t.trim() == "quit" {
                return None;
            }
            return Some(work_in(&t));
        }
        n += 1;
        if n.is_multiple_of(50) && !handoff::alive(parent) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

/// `Choppy.exe --sizeup-table <record> <sha256>` (as administrator): does the record's readings, each tree left next
/// to the record. Exit code 0 = all read, 2 = some couldn't be, 1 = not a record this Choppy wrote.
pub fn cli(args: &[WString]) -> i32 {
    let Some(record) = args.get(1).map(|a| PathBuf::from(a.to_os())) else { return 1 };
    if !handoff::genuine(&record, args.get(2).map(|a| a.to_string_lossy())) {
        return 1;
    }
    let Ok(m) = std::fs::read(&record) else { return 1 };
    let text = String::from_utf8_lossy(m.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(&m)).to_string();
    let work = if text.lines().any(|l| l.trim() == "standby=1") {
        match standby_work(&record, &text) {
            Some(w) => w,
            None => {
                clean(&record, 0);
                return 0;
            }
        }
    } else {
        work_in(&text)
    };
    let progress: Vec<Arc<Progress>> = work.iter().map(|_| Arc::new(Progress::default())).collect();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watcher = {
        let (progress, stop, record) = (progress.clone(), stop.clone(), record.clone());
        std::thread::spawn(move || {
            while !stop.load(Relaxed) {
                let s: String = progress.iter().enumerate().map(|(n, p)| format!("{n}={}/{}\n", p.read.load(Relaxed), p.total.load(Relaxed))).collect();
                let _ = handoff::write_atomic(&handoff::with_ext(&record, ".progress"), &s);
                if let Some(m) = handoff::read_map(&handoff::with_ext(&record, ".control"))
                    && let Some(list) = m.get("cancel")
                {
                    for n in list.split(',').filter_map(|x| x.trim().parse::<usize>().ok()) {
                        if let Some(p) = progress.get(n) {
                            p.cancel.store(true, Relaxed);
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    };
    // each output is written then renamed: the user's Choppy never reads half of one
    let put = |n: usize, r: Result<Tree, String>| {
        let (ext, bytes) = match r {
            Ok(t) => ("tree", t.to_bytes()),
            Err(e) => ("fail", e.into_bytes()),
        };
        let (tmp, file) = (out_file(&record, n, &format!("{ext}.tmp")), out_file(&record, n, ext));
        std::fs::write(&tmp, &bytes).is_ok() && std::fs::rename(&tmp, &file).is_ok() && ext == "tree"
    };
    let read_all = std::thread::scope(|sc| {
        let mut hs = Vec::new();
        for (n, w) in work.iter().enumerate() {
            if let Work::Table(j) = *w {
                let (put, p) = (&put, &progress[n]);
                hs.push(sc.spawn(move || put(n, read_one(j, p))));
            }
        }
        let lists: Vec<(usize, WString)> = work.iter().enumerate().filter_map(|(n, w)| if let Work::List(p) = w { Some((n, p.clone())) } else { None }).collect();
        if !lists.is_empty() {
            let (put, progress) = (&put, &progress);
            hs.push(sc.spawn(move || {
                let folders: Vec<WString> = lists.iter().map(|l| l.1.clone()).collect();
                let ps: Vec<&Arc<Progress>> = lists.iter().map(|l| &progress[l.0]).collect();
                let rs = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| list_closed(&folders, &ps)))
                    .unwrap_or_else(|_| folders.iter().map(|_| Err("the listing stopped on an error".to_string())).collect());
                lists.iter().zip(rs).fold(true, |ok, (l, r)| put(l.0, r) && ok)
            }));
        }
        // every one joined (not stopping at the first that failed)
        hs.into_iter().map(|h| h.join().unwrap_or(false)).filter(|ok| !ok).count() == 0
    });
    stop.store(true, Relaxed);
    let _ = watcher.join();
    if read_all { 0 } else { 2 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_places() {
        let work = vec![
            Work::Table(Job { letter: 'C', folder: None }),
            Work::List(WString::from(r"\?\C:\Windows\CSC")),
            Work::Table(Job { letter: 'D', folder: Some(0x0002_0000_0000_1234) }),
            Work::List(WString::from_units(vec![b'C' as u16, b':' as u16, 0xD800, 0x05D0])),
        ];
        assert_eq!(work_in(&format!("parent=1\n{}job=?|5\njob=E|x\nlist=12\n", lines(&work))), work);
        // what is never read from a table: network paths, relative ones, another kind of name
        assert_eq!(usable(&WString::from(r"\\server\share")), None);
        assert_eq!(usable(&WString::from("Users")), None);
        assert_eq!(usable(&WString::from(r"C:x")), None);
    }
}
