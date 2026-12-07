//! Deleting from Size up (ported from the user's ChocoPlus ForceDelete). Delete permanently (Shift+Del) is Choppy's
//! own delete as the user: every file and folder opened by the NT API relative to its folder and deleted the POSIX way.
//! Force delete runs as administrator and goes further, a step at a time and only when the one before wasn't enough:
//! programs running from inside are closed, ownership is taken, other programs' handles on what's left are closed,
//! and what is still held is moved aside (or left in place) to go at the next restart.
//!
//! The force delete of a Choppy that isn't administrator runs in a short-lived Choppy started as administrator
//! (`Choppy.exe --force-delete <record> <sha256>`), like a copy's handoff: the record lists what to delete, next to it
//! the administrator copy keeps "<record>.progress" up to date, reads "<record>.control" (cancel) and leaves
//! "<record>.result" when it ends.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::engine::handoff;
use crate::engine::settings::app_paths;
use crate::sys;
use crate::sys::force::{self as nt, NtHandle, Status};
use crate::wstr::WString;

pub const ARG: &str = "--force-delete";
/// <drive>\$ChoppyForceDelete: held items wait here (hidden, administrators and SYSTEM only) until the restart.
const TRASH: &str = "$ChoppyForceDelete";
/// NTFS can't open anything past 32,767 characters: deeper branches are moved up first.
const LIFT_AT: usize = 24000;

/// What a delete is doing, read by the window while it runs.
#[derive(Default)]
pub struct Progress {
    pub deleted: AtomicU64,
    pub bytes: AtomicU64,
    pub cancel: AtomicBool,
    current: Mutex<String>,
    phase: Mutex<String>,
}

impl Progress {
    pub fn current(&self) -> String {
        crate::sizeup::scan::lock(&self.current).clone()
    }
    pub fn phase(&self) -> String {
        crate::sizeup::scan::lock(&self.phase).clone()
    }
    pub fn set_current(&self, s: &str) {
        *crate::sizeup::scan::lock(&self.current) = s.to_string();
    }
    pub fn set_phase(&self, s: &str) {
        *crate::sizeup::scan::lock(&self.phase) = s.to_string();
    }
}

#[derive(Clone, Debug)]
pub struct Failure {
    pub path: String,
    pub is_dir: bool,
    pub status: Status,
    pub why: String,
}

#[derive(Default, Debug)]
pub struct Outcome {
    pub deleted: u64,
    pub bytes: u64,
    pub failures: Vec<Failure>,
    /// held so hard they go at the next restart
    pub at_restart: Vec<String>,
    /// what was done on the way (programs closed, handles closed)
    pub notes: Vec<String>,
    pub canceled: bool,
}

// ---------------- paths ----------------

fn plain(p: &str) -> &str {
    p.strip_prefix(r"\\?\").unwrap_or(p)
}

/// "C:\x" as a long path, for the calls that take one.
pub fn long_path(p: &str) -> String {
    long(p)
}

/// "C:\x" as a long path for the calls that take one (\\?\C:\x, \\?\UNC\server\share\x).
fn long(p: &str) -> String {
    if p.starts_with(r"\\?\") {
        p.to_string()
    } else if let Some(r) = p.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{r}")
    } else {
        format!(r"\\?\{p}")
    }
}

/// Lowercase, without \\?\ and the backslash at the end (a drive keeps it: "c:\").
fn key(p: &str) -> String {
    let mut s = plain(&p.replace('/', r"\")).to_lowercase();
    if let Some(r) = s.strip_prefix(r"unc\") {
        s = format!(r"\\{r}");
    }
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// A full path as shown ("C:\x\y"): forward slashes, "..", a relative path or a \\?\ prefix made plain.
pub fn full(p: &str) -> String {
    use crate::engine::paths;
    paths::to_short(&paths::to_long(&WString::from(p))).to_string_lossy()
}

fn same_or_inside(inner: &str, outer: &str) -> bool {
    let (a, b) = (key(inner), key(outer));
    a == b || a.strip_prefix(b.trim_end_matches('\\')).is_some_and(|r| r.starts_with('\\'))
}

fn is_unc(p: &str) -> bool {
    p.starts_with(r"\\?\UNC\") || (p.starts_with(r"\\") && !p.starts_with(r"\\?\"))
}

pub fn is_network(p: &str) -> bool {
    if is_unc(p) {
        return true;
    }
    let s = plain(p);
    s.len() >= 2 && s.as_bytes()[1] == b':' && sys::get_drive_type(&WString::from(format!(r"{}\", &s[..2]))) == 4
}

/// A whole drive: "C:", "C:\", "\\server\share".
fn is_root(p: &str) -> bool {
    let k = key(p);
    if k.len() <= 3 && k.as_bytes().get(1) == Some(&b':') {
        return true;
    }
    k.strip_prefix(r"\\").is_some_and(|r| r.trim_end_matches('\\').split('\\').count() <= 2)
}

/// It is there (or can't be told apart from being there: no access, held).
pub fn exists(p: &str) -> bool {
    match nt::open_path(p, nt::READ_ATTR | nt::SYNCHRONIZE, nt::OPTS) {
        Ok(_) => true,
        Err(st) => !nt::gone(st) && st != nt::NAME_INVALID,
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

// ---------------- what is never deleted ----------------

fn protected() -> &'static HashMap<String, &'static str> {
    static LIST: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut m = HashMap::new();
        for (p, why) in sys::protected_folders() {
            m.entry(key(&p.to_string_lossy())).or_insert(why);
        }
        m
    })
}

/// None = it may be deleted, else what it is ("a whole drive", "the Program Files folder").
pub fn blocked(path: &str) -> Option<String> {
    if is_root(path) {
        return Some("a whole drive".into());
    }
    let k = key(path);
    if let Some(why) = protected().get(&k) {
        return Some((*why).into());
    }
    // C:\Users\All Users (to C:\ProgramData), Default User, My Documents, Application Data...: Windows' own links
    if let Some(l) = nt::link_info(path)
        && l.windows_own()
    {
        return Some(match l.target {
            Some(t) => format!("a link Windows itself keeps, to {t} - programs still find their files through it"),
            None => "a link Windows itself keeps - programs still find their files through it".into(),
        });
    }
    if let Some(i) = k.rfind('\\') {
        let (parent, name) = (&k[..i], &k[i + 1..]);
        if is_root(parent) {
            if name == "system volume information" {
                return Some("a Windows folder every drive has".into());
            }
            if ["pagefile.sys", "hiberfil.sys", "swapfile.sys", "bootmgr", "bootnxt", "dumpstack.log.tmp"].contains(&name) {
                return Some("a Windows system file".into());
            }
            if name == TRASH.to_lowercase() {
                return Some("where force delete keeps what goes at the next restart".into());
            }
        }
    }
    // Choppy itself runs from there: a force delete would close it and move its files away
    if let Ok(exe) = std::env::current_exe()
        && same_or_inside(&exe.to_string_lossy(), path)
    {
        return Some("where Choppy itself runs from".into());
    }
    None
}

/// A word of warning for the question before a delete.
pub fn warning(path: &str) -> Option<&'static str> {
    let win = std::env::var("SystemRoot").or_else(|_| std::env::var("windir")).ok()?;
    same_or_inside(path, &win).then_some("It's inside Windows - deleting the wrong thing here can break Windows.")
}

// ---------------- the delete ----------------

struct Frame {
    h: NtHandle,
    path: String,
    kids: Vec<nt::NtEntry>,
    i: usize,
    /// the folder itself couldn't be opened for deleting (held / denied): still emptied
    del: Status,
    list_failed: bool,
}

struct Job<'a> {
    roots: Vec<String>,
    force: bool,
    /// the user's own Choppy that asked: never closed, its handles never closed
    keep_pid: u32,
    p: &'a Progress,
    /// 0 = first pass, 1 = after unlocking, 2 = last pass: whatever is still held goes at restart
    level: u8,
    /// emptying an old trash folder: nothing is moved again
    purging: bool,
    trash: HashMap<String, Option<NtHandle>>,
    failures: Vec<Failure>,
    at_restart: Vec<String>,
    notes: Vec<String>,
    lift_noted: bool,
    seq: u64,
}

/// Deletes `roots` (full paths, as shown). `force` = the administrator's force delete; else the user's own
/// permanent delete (no programs closed, nothing taken over, nothing left for the restart).
pub fn run(roots: &[String], force: bool, keep_pid: u32, p: &Progress) -> Outcome {
    let roots: Vec<String> = roots.iter().map(|r| full(r)).collect();
    let mut j = Job::new(&roots, force, keep_pid, p);
    j.go();
    Outcome {
        deleted: p.deleted.load(Relaxed),
        bytes: p.bytes.load(Relaxed),
        failures: j.failures,
        at_restart: j.at_restart,
        notes: j.notes,
        canceled: p.cancel.load(Relaxed),
    }
}

impl<'a> Job<'a> {
    fn new(roots: &[String], force: bool, keep_pid: u32, p: &'a Progress) -> Job<'a> {
        Job {
            roots: roots.to_vec(),
            force,
            keep_pid,
            p,
            level: 0,
            purging: false,
            trash: HashMap::new(),
            failures: Vec::new(),
            at_restart: Vec::new(),
            notes: Vec::new(),
            lift_noted: false,
            seq: 0,
        }
    }

    fn cancelled(&self) -> bool {
        self.p.cancel.load(Relaxed)
    }

    fn go(&mut self) {
        if self.force {
            nt::enable_privileges();
            self.purge_old_trash();
            self.p.set_phase("Closing programs");
            for (pid, name) in self.programs_inside() {
                let ok = nt::kill(pid);
                self.notes.push(format!("{} {name} (it runs from here)", if ok { "Closed" } else { "Couldn't close" }));
            }
        }
        self.p.set_phase("Deleting");
        self.pass(0);
        if self.force && !self.failures.is_empty() && !self.cancelled() {
            let held: Vec<String> =
                self.failures.iter().filter(|f| f.status == nt::SHARING_VIOLATION || f.status == nt::DIRECTORY_NOT_EMPTY).map(|f| f.path.clone()).collect();
            if !held.is_empty() {
                self.p.set_phase("Unlocking");
                let log = unlock(&held, self.keep_pid);
                self.notes.extend(log);
            }
            self.p.set_phase("Deleting");
            self.pass(1);
        }
        if self.force && !self.failures.is_empty() && !self.cancelled() {
            self.pass(2);
        }
        self.empty_trash();
        for r in &self.roots {
            if !exists(r) {
                let w = WString::from(r.as_str());
                nt::notify_deleted(&w, false);
                nt::notify_deleted(&w, true);
            }
        }
        // a folder that stayed only because something inside it did: what's inside is told, not the folder
        let all: Vec<String> = self.failures.iter().map(|f| key(&f.path)).collect();
        self.failures.retain(|f| {
            let k = key(&f.path) + r"\";
            f.status != nt::DIRECTORY_NOT_EMPTY || !all.iter().any(|o| o.starts_with(&k))
        });
        let force = self.force;
        let keep = self.keep_pid;
        for f in &mut self.failures {
            f.why = explain(f, force, keep);
        }
        self.p.set_current("");
    }

    /// Programs whose .exe is inside what gets deleted (Windows' own never).
    fn programs_inside(&self) -> Vec<(u32, String)> {
        nt::processes()
            .into_iter()
            .filter(|(pid, name)| *pid != self.keep_pid && !nt::critical(name))
            .filter(|(pid, _)| nt::image_path(*pid).is_some_and(|img| self.roots.iter().any(|r| same_or_inside(&img, r))))
            .collect()
    }

    fn pass(&mut self, level: u8) {
        self.level = level;
        self.failures.clear();
        for r in self.roots.clone() {
            if self.cancelled() {
                break;
            }
            self.delete_root(&r);
        }
    }

    fn fail(&mut self, path: &str, is_dir: bool, st: Status) {
        if self.failures.iter().any(|f| f.path == path) {
            return;
        }
        self.failures.push(Failure { path: path.to_string(), is_dir, status: st, why: String::new() });
    }

    fn delete_root(&mut self, path: &str) {
        let ntp = wide(&nt::nt_path(plain(path)));
        let h = match nt::open(None, &ntp, nt::READ_ATTR | nt::SYNCHRONIZE, nt::OPTS) {
            Ok(h) => h,
            Err(st) if nt::gone(st) => return,
            Err(st) => {
                self.fail(path, false, st);
                return;
            }
        };
        let (attrs, tag) = nt::query_attr_tag(&h).unwrap_or((0, 0));
        let is_dir = attrs & nt::A_DIR != 0;
        let size = if is_dir { 0 } else { nt::query_size(&h) };
        drop(h);
        if is_dir && !nt::is_link(attrs, tag) {
            self.tree(&ntp, path);
        } else {
            self.leaf(None, &ntp, path, is_dir, size);
        }
    }

    /// Ownership taken and full control for administrators (force delete only).
    fn fix_for_delete(&self, parent: Option<&NtHandle>, name: &[u16], is_dir: bool) -> bool {
        if !self.force {
            return false;
        }
        match nt::open(parent, name, nt::WRITE_DAC | nt::WRITE_OWNER | nt::READ_CONTROL | nt::SYNCHRONIZE, nt::OPTS) {
            Ok(h) => nt::set_for_delete(&h, is_dir),
            Err(_) => false,
        }
    }

    fn open_for_delete(&self, parent: Option<&NtHandle>, name: &[u16], is_dir: bool, list: bool) -> Result<NtHandle, Status> {
        let access = nt::DELETE | nt::SYNCHRONIZE | nt::READ_ATTR | nt::WRITE_ATTR | if list { nt::LIST } else { 0 };
        let options = nt::OPTS | if list { nt::O_DIR } else { 0 };
        match nt::open(parent, name, access, options) {
            Err(nt::ACCESS_DENIED) if self.fix_for_delete(parent, name, is_dir) => nt::open(parent, name, access, options),
            r => r,
        }
    }

    fn leaf(&mut self, parent: Option<&NtHandle>, name: &[u16], path: &str, is_dir: bool, size: u64) {
        self.p.set_current(path);
        let h = match self.open_for_delete(parent, name, is_dir, false) {
            Ok(h) => h,
            Err(st) if nt::gone(st) => return,
            Err(st) => {
                if self.level == 2 && self.at_restart_in_place(path, is_dir) {
                    return;
                }
                self.fail(path, is_dir, st);
                return;
            }
        };
        let st = nt::dispose(&h);
        if st >= 0 {
            self.p.deleted.fetch_add(1, Relaxed);
            self.p.bytes.fetch_add(size, Relaxed);
            return;
        }
        if nt::gone(st) {
            return;
        }
        if !self.purging && (st == nt::CANNOT_DELETE || self.level == 2) {
            // a running program, a loaded file, held: out of the folder now, gone at restart
            if self.move_to_trash(&h, path, is_dir) {
                return;
            }
            if self.level == 2 && self.at_restart_in_place(path, is_dir) {
                return;
            }
        }
        self.fail(path, is_dir, st);
    }

    fn open_dir(&mut self, parent: Option<&NtHandle>, name: &[u16], path: &str) -> Option<Frame> {
        self.p.set_current(path);
        let mut del = 0;
        let mut r = self.open_for_delete(parent, name, true, true);
        if let Err(st) = r
            && (st == nt::SHARING_VIOLATION || st == nt::ACCESS_DENIED)
        {
            // the folder itself is held: still empty it
            del = st;
            r = nt::open(parent, name, nt::LIST | nt::SYNCHRONIZE | nt::READ_ATTR, nt::OPTS | nt::O_DIR);
        }
        match r {
            Err(st) if nt::gone(st) => None,
            Err(st) => {
                if !(self.level == 2 && self.at_restart_in_place(path, true)) {
                    self.fail(path, true, st);
                }
                None
            }
            Ok(h) => {
                let mut kids = Vec::new();
                let ls = nt::list(&h, &mut kids);
                if ls < 0 {
                    self.fail(path, true, ls);
                }
                Some(Frame { h, path: path.to_string(), kids, i: 0, del, list_failed: ls < 0 })
            }
        }
    }

    fn tree(&mut self, nt_root: &[u16], root_path: &str) {
        let mut stack: Vec<Frame> = Vec::new();
        let Some(first) = self.open_dir(None, nt_root, root_path) else { return };
        stack.push(first);
        while !stack.is_empty() {
            if self.cancelled() {
                return;
            }
            let top = stack.len() - 1;
            if stack[top].i < stack[top].kids.len() {
                let k = stack[top].i;
                stack[top].i += 1;
                let f = &stack[top];
                let e = &f.kids[k];
                let p = format!(r"{}\{}", f.path, String::from_utf16_lossy(&e.name));
                if e.is_dir() && !e.is_link() {
                    let deep = self.force && p.len() > LIFT_AT && p.encode_utf16().count() > LIFT_AT;
                    let mut c = if deep { self.lift(f, &e.name) } else { None };
                    if c.is_none() {
                        c = self.open_dir(Some(&f.h), &e.name, &p);
                    }
                    if let Some(c) = c {
                        stack.push(c);
                    }
                } else {
                    let (is_dir, size) = (e.is_dir(), e.size);
                    self.leaf(Some(&f.h), &e.name, &p, is_dir, size);
                }
                continue;
            }
            if let Some(f) = stack.pop() {
                self.finish_dir(&f);
            }
        }
    }

    fn finish_dir(&mut self, f: &Frame) {
        self.p.set_current(&f.path);
        let mut st = f.del;
        if st >= 0 {
            st = nt::dispose(&f.h);
            if st >= 0 {
                self.p.deleted.fetch_add(1, Relaxed);
                return;
            }
            if nt::gone(st) {
                return;
            }
        }
        if self.level == 2 {
            if f.del >= 0 && st != nt::DIRECTORY_NOT_EMPTY && self.move_to_trash(&f.h, &f.path, true) {
                return;
            }
            if self.at_restart_in_place(&f.path, true) {
                return;
            }
        }
        if !f.list_failed {
            self.fail(&f.path, true, st);
        }
    }

    fn unique(&mut self) -> String {
        self.seq += 1;
        format!("{:016x}{:08x}{:08x}", sys::now_file_time(), sys::current_pid(), self.seq)
    }

    /// <drive>\$ChoppyForceDelete of the drive the open item is on (made hidden, administrators + SYSTEM only): its
    /// volume ("\\?\Volume{...}\"), with the folder open in `trash`.
    fn trash_for(&mut self, h: &NtHandle) -> Option<String> {
        let vol = nt::volume_of(h)?;
        if !self.trash.contains_key(&vol) {
            let sd = nt::Sd::new("O:BAG:SYD:P(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)");
            let name = wide(&format!(r"\??\{}{TRASH}", &vol[4..]));
            let access = nt::LIST | nt::ADD_FILE | nt::ADD_SUBDIR | nt::TRAVERSE | nt::READ_ATTR | nt::SYNCHRONIZE;
            let sdp = sd.as_ref().map(|s| s.ptr()).unwrap_or(std::ptr::null());
            let td = nt::create(None, &name, access, nt::O_DIR | nt::O_SYNC | nt::O_BACKUP, 3, nt::A_HIDDEN | nt::A_SYSTEM, sdp).ok();
            self.trash.insert(vol.clone(), td);
        }
        self.trash.get(&vol)?.as_ref()?;
        Some(vol)
    }

    /// Moves a held item out of its folder into <drive>\$ChoppyForceDelete (same drive, instant): removed at restart.
    fn move_to_trash(&mut self, h: &NtHandle, path: &str, is_dir: bool) -> bool {
        if !self.force || is_network(path) {
            return false;
        }
        let Some(vol) = self.trash_for(h) else { return false };
        let nn = self.unique();
        let nw = wide(&nn);
        let Some(Some(td)) = self.trash.get(&vol) else { return false };
        if nt::rename(h, Some(td), &nw, false) < 0 {
            return false;
        }
        nt::set_attributes(h, nt::A_NORMAL);
        if let Ok(s) = nt::open(Some(td), &nw, nt::WRITE_DAC | nt::WRITE_OWNER | nt::READ_CONTROL | nt::SYNCHRONIZE, nt::OPTS) {
            nt::set_for_delete(&s, is_dir);
        }
        nt::delete_at_restart(&format!(r"{}\{nn}", trash_path(&vol)));
        self.at_restart.push(path.to_string());
        true
    }

    /// Held so hard it can't even be moved: Windows removes it at the next restart, before anything can hold it.
    fn at_restart_in_place(&mut self, path: &str, is_dir: bool) -> bool {
        if !self.force || is_network(path) {
            return false;
        }
        if let Ok(h) = nt::open_path(plain(path), nt::WRITE_DAC | nt::WRITE_OWNER | nt::READ_CONTROL | nt::WRITE_ATTR | nt::SYNCHRONIZE, nt::OPTS) {
            nt::set_for_delete(&h, is_dir);
            nt::set_attributes(&h, nt::A_NORMAL);
        }
        if !nt::delete_at_restart(&long(path)) {
            return false;
        }
        self.at_restart.push(path.to_string());
        true
    }

    /// A branch deeper than Windows can open: moved up into the trash folder (same drive, instant) and deleted from there.
    fn lift(&mut self, f: &Frame, name: &[u16]) -> Option<Frame> {
        let h = match self.open_for_delete(Some(&f.h), name, true, true) {
            Ok(h) => h,
            Err(st) => {
                self.lift_failed(st, "open");
                return None;
            }
        };
        let Some(vol) = self.trash_for(&h) else {
            self.lift_failed(nt::NOT_SUPPORTED, "trash");
            return None;
        };
        let nn = format!("fd-deep-{}", self.unique());
        let nw = wide(&nn);
        let Some(Some(td)) = self.trash.get(&vol) else { return None };
        let mut st = nt::rename(&h, Some(td), &nw, false);
        if st == nt::NAME_INVALID {
            st = nt::rename(&h, Some(td), &nw, false); // the first move of a very deep folder fails once, the second works
        }
        if st < 0 {
            self.lift_failed(st, "move");
            return None;
        }
        let path = format!(r"{}{TRASH}\{nn}", nt::letter_of(&vol).unwrap_or(vol));
        let mut kids = Vec::new();
        let ls = nt::list(&h, &mut kids);
        if ls < 0 {
            self.fail(&path, true, ls);
        }
        Some(Frame { h, path, kids, i: 0, del: 0, list_failed: ls < 0 })
    }

    fn lift_failed(&mut self, st: Status, step: &str) {
        if !self.lift_noted {
            self.lift_noted = true;
            self.notes.push(format!("Couldn't move a very deep branch up ({step}): {} (0x{:08X})", nt::message(st), st as u32));
        }
    }

    /// The trash folders made by this delete go now if they are empty, else at the restart after what's inside.
    fn empty_trash(&mut self) {
        let vols: Vec<String> = self.trash.iter().filter(|(_, h)| h.is_some()).map(|(v, _)| v.clone()).collect();
        self.trash.clear();
        for vol in vols {
            let name = wide(&format!(r"\??\{}{TRASH}", &vol[4..]));
            let st = match nt::open(None, &name, nt::DELETE | nt::SYNCHRONIZE, nt::OPTS | nt::O_DIR) {
                Ok(t) => nt::dispose(&t),
                Err(st) => st,
            };
            if st < 0 {
                nt::delete_at_restart(&trash_path(&vol));
            }
        }
    }

    /// Leftovers of earlier force deletes that couldn't go then (they are also set to go at restart).
    fn purge_old_trash(&mut self) {
        let mut seen = HashSet::new();
        for r in self.roots.clone() {
            let s = plain(&r);
            if is_network(&r) || s.len() < 3 || s.as_bytes()[1] != b':' {
                continue;
            }
            let t = format!("{}{TRASH}", &s[..3]);
            if !seen.insert(t.to_lowercase()) || !exists(&t) {
                continue;
            }
            let p = Progress::default();
            let mut old = Job::new(std::slice::from_ref(&t), true, self.keep_pid, &p);
            old.purging = true;
            old.delete_root(&t);
        }
    }
}

fn trash_path(vol: &str) -> String {
    match nt::letter_of(vol) {
        Some(l) => format!(r"\\?\{l}{TRASH}"),
        None => format!("{vol}{TRASH}"),
    }
}

/// Closes the handles other programs hold on these files and folders (the programs keep running).
fn unlock(paths: &[String], keep_pid: u32) -> Vec<String> {
    let mut keys = HashSet::new();
    let mut pids = HashSet::new();
    for p in paths {
        let Ok(h) = nt::open_path(plain(p), nt::READ_ATTR | nt::SYNCHRONIZE, nt::OPTS) else { continue };
        let k = nt::keys_of(&h);
        let who: Vec<u32> = nt::pids_using(&h).into_iter().filter(|&pid| pid != keep_pid).collect();
        if k.is_empty() || who.is_empty() {
            continue;
        }
        keys.extend(k);
        pids.extend(who);
    }
    if keys.is_empty() || pids.is_empty() {
        return Vec::new();
    }
    nt::close_handles(&keys, &pids)
}

fn who(path: &str, keep_pid: u32) -> String {
    let mut names: Vec<String> = Vec::new();
    for pid in nt::pids_using_path(plain(path)) {
        let n = if pid == keep_pid { "Choppy.exe".to_string() } else { nt::process_name(pid) };
        if !names.iter().any(|x| x.eq_ignore_ascii_case(&n)) {
            names.push(n);
        }
    }
    names.join(", ")
}

fn explain(f: &Failure, force: bool, keep_pid: u32) -> String {
    match f.status {
        nt::SHARING_VIOLATION => {
            let w = who(&f.path, keep_pid);
            if w.is_empty() { "In use by another program".into() } else { format!("In use by {w}") }
        }
        nt::CANNOT_DELETE => "In use (a running program or a loaded file)".into(),
        nt::ACCESS_DENIED if force => "Access denied even for an administrator (security software, or the drive)".into(),
        nt::ACCESS_DENIED => "Access denied - Force delete can take it".into(),
        nt::DIRECTORY_NOT_EMPTY => "Something inside couldn't be deleted".into(),
        nt::WRITE_PROTECTED => "The drive is write-protected".into(),
        nt::FILE_CORRUPT | nt::DISK_CORRUPT => "The drive has errors here - repair the drive first (chkdsk)".into(),
        nt::NAME_INVALID => "Windows can't open this name".into(),
        nt::NAME_TOO_LONG => "Too deep for Windows to open".into(),
        st => format!("{} (0x{:08X})", nt::message(st), st as u32),
    }
}

// ---------------- the user's side of an administrator force delete ----------------

/// Writes the record of a force delete for the administrator copy. Err = why it couldn't.
pub fn save_record(roots: &[String]) -> Result<PathBuf, String> {
    let dir = app_paths::job_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{:016x}-{}.force", sys::now_file_time(), sys::current_pid()));
    let mut text = format!("parent={}\n", sys::current_pid());
    if app_paths::test_mode() {
        text += &format!("testdata={}\n", app_paths::data_dir().to_string_lossy());
        if let Some(park) = std::env::var_os("CHOPPY_PARK").filter(|p| !p.is_empty()) {
            text += &format!("testpark={}\n", park.to_string_lossy());
        }
    }
    for r in roots {
        text += &format!("root={r}\n");
    }
    handoff::write_atomic(&path, &text).map_err(|e| e.to_string())?;
    clean(&path, false);
    Ok(path)
}

/// Starts Choppy as administrator on the record. Err = the Win32 error (1223 when the user says no).
pub fn launch(record: &Path) -> Result<sys::Process, u32> {
    let exe = std::env::current_exe().map_err(|e| e.raw_os_error().unwrap_or(5) as u32)?;
    let fp = handoff::fingerprint(record).map_err(|e| e.raw_os_error().unwrap_or(5) as u32)?;
    let args = WString::from(format!("{ARG} \"{}\" {fp}", record.to_string_lossy()));
    let dir = exe.parent().map(|d| WString::from_os(d.as_os_str())).unwrap_or_default();
    sys::shell_execute_runas(&WString::from_os(exe.as_os_str()), &args, &dir)
}

pub fn cancel(record: &Path) {
    let _ = handoff::write_atomic(&handoff::with_ext(record, ".control"), "cancel");
}

/// The administrator copy's progress into `p`.
pub fn read_progress(record: &Path, p: &Progress) {
    let Some(m) = handoff::read_map(&handoff::with_ext(record, ".progress")) else { return };
    if let Some(v) = m.get("phase") {
        p.set_phase(v);
    }
    if let Some(v) = m.get("current") {
        p.set_current(v);
    }
    p.deleted.store(m.get("deleted").and_then(|v| v.parse().ok()).unwrap_or(0), Relaxed);
    p.bytes.store(m.get("bytes").and_then(|v| v.parse().ok()).unwrap_or(0), Relaxed);
}

/// What the administrator copy left in "<record>.result" (None while it is still being written).
pub fn read_result(record: &Path) -> Option<Outcome> {
    let bytes = std::fs::read(handoff::with_ext(record, ".result")).ok()?;
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(&bytes);
    let text = String::from_utf8_lossy(b);
    let lines: Vec<&str> = text.lines().collect();
    if lines.last() != Some(&"end") {
        return None;
    }
    let mut o = Outcome::default();
    for line in lines {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k {
            "deleted" => o.deleted = v.parse().unwrap_or(0),
            "bytes" => o.bytes = v.parse().unwrap_or(0),
            "canceled" => o.canceled = v == "1",
            "restart" => o.at_restart.push(v.to_string()),
            "note" => o.notes.push(v.to_string()),
            "fail" => {
                let p: Vec<&str> = v.splitn(4, '\t').collect();
                if p.len() == 4 {
                    let status = u32::from_str_radix(p[1], 16).unwrap_or(0) as i32;
                    o.failures.push(Failure { path: p[3].to_string(), is_dir: p[0] == "1", status, why: p[2].to_string() });
                }
            }
            _ => {}
        }
    }
    Some(o)
}

pub fn clean(record: &Path, with_record: bool) {
    for ext in [".progress", ".result", ".control", ".progress.tmp", ".result.tmp", ".control.tmp"] {
        let _ = std::fs::remove_file(handoff::with_ext(record, ext));
    }
    if with_record {
        let _ = std::fs::remove_file(record);
    }
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n', '\t'], " ")
}

fn result_text(o: &Outcome) -> String {
    let mut s = format!("deleted={}\nbytes={}\ncanceled={}\n", o.deleted, o.bytes, o.canceled as u8);
    for r in &o.at_restart {
        s += &format!("restart={}\n", one_line(r));
    }
    for n in &o.notes {
        s += &format!("note={}\n", one_line(n));
    }
    for f in &o.failures {
        s += &format!("fail={}\t{:08X}\t{}\t{}\n", f.is_dir as u8, f.status as u32, one_line(&f.why), one_line(&f.path));
    }
    s + "end\n"
}

// ---------------- the administrator copy ----------------

/// `Choppy.exe --force-delete <record> <sha256>`: runs the record's force delete and leaves its result. Exit code 0 =
/// all gone (or set to go at restart), 2 = some couldn't, 1 = not a record this Choppy wrote.
pub fn cli(args: &[WString]) -> i32 {
    let Some(record) = args.get(1).map(|a| PathBuf::from(a.to_os())) else { return 1 };
    if !handoff::genuine(&record, args.get(2).map(|a| a.to_string_lossy())) {
        return 1;
    }
    let Ok(text) = std::fs::read(&record) else { return 1 };
    let text = String::from_utf8_lossy(text.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(&text)).to_string();
    let mut roots = Vec::new();
    let mut parent = 0u32;
    for line in text.lines() {
        match line.split_once('=') {
            Some(("root", v)) if !v.is_empty() => roots.push(v.to_string()),
            Some(("parent", v)) => parent = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    let mut skipped = Vec::new();
    roots.retain(|r| match blocked(r) {
        Some(why) => {
            skipped.push(Failure { path: r.clone(), is_dir: true, status: nt::ACCESS_DENIED, why: format!("Not deleted: it's {why}") });
            false
        }
        None => true,
    });
    let p = Arc::new(Progress::default());
    let stop = Arc::new(AtomicBool::new(false));
    let watcher = {
        let (p, stop, record) = (p.clone(), stop.clone(), record.clone());
        std::thread::spawn(move || {
            while !stop.load(Relaxed) {
                let s = format!(
                    "phase={}\ncurrent={}\ndeleted={}\nbytes={}\n",
                    one_line(&p.phase()),
                    one_line(&p.current()),
                    p.deleted.load(Relaxed),
                    p.bytes.load(Relaxed)
                );
                let _ = handoff::write_atomic(&handoff::with_ext(&record, ".progress"), &s);
                if std::fs::read(handoff::with_ext(&record, ".control")).is_ok_and(|c| String::from_utf8_lossy(&c).contains("cancel")) {
                    p.cancel.store(true, Relaxed);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        })
    };
    let mut o = run(&roots, true, parent, &p);
    stop.store(true, Relaxed);
    let _ = watcher.join();
    o.failures.extend(skipped);
    let _ = handoff::write_atomic(&handoff::with_ext(&record, ".result"), &result_text(&o));
    if o.failures.is_empty() { 0 } else { 2 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_guard() {
        assert!(is_root(r"C:\") && is_root("C:") && is_root(r"\\?\C:\") && is_root(r"\\server\share") && is_root(r"\\server\share\"));
        assert!(!is_root(r"C:\x") && !is_root(r"\\server\share\x"));
        assert!(same_or_inside(r"C:\A\b", r"c:\a") && same_or_inside(r"C:\a", r"C:\A\") && !same_or_inside(r"C:\ab", r"C:\a"));
        assert_eq!(long(r"C:\x"), r"\\?\C:\x");
        assert_eq!(long(r"\\srv\s\x"), r"\\?\UNC\srv\s\x");
        assert_eq!(blocked(r"C:\").as_deref(), Some("a whole drive"));
        assert!(blocked(r"C:\pagefile.sys").is_some());
        assert!(blocked(r"C:\System Volume Information").is_some());
        let win = std::env::var("SystemRoot").unwrap();
        assert!(blocked(&win).is_some());
        assert!(blocked(&format!(r"{win}\System32")).is_some());
        assert!(blocked(&format!(r"{win}\Temp")).is_none());
        assert!(warning(&format!(r"{win}\Temp")).is_some());
        let exe = std::env::current_exe().unwrap();
        assert!(blocked(&exe.parent().unwrap().to_string_lossy()).is_some(), "Choppy's own folder");
        let profile = std::env::var("USERPROFILE").unwrap();
        assert!(blocked(&profile).is_some());
        assert!(blocked(&format!(r"{profile}\Documents")).is_some());
        assert!(blocked(&format!(r"{profile}\Documents\x")).is_none());
        assert!(warning(&format!(r"{profile}\Documents\x")).is_none());
        // Windows' own links, where this PC has them
        for l in [r"C:\Users\All Users".to_string(), r"C:\Users\Default User".into(), format!(r"{profile}\My Documents"), format!(r"{profile}\Application Data")] {
            if nt::link_info(&l).is_some() {
                let why = blocked(&l).unwrap_or_default();
                assert!(why.starts_with("a link Windows itself keeps"), "{l}: {why}");
            }
        }
    }

    /// A junction is deleted as itself - what it leads to stays - alone or inside a folder deleted; one made by the
    /// user (not hidden + system) isn't kept from deleting.
    #[test]
    fn links_go_alone() {
        let root = std::env::temp_dir().join(format!("choppy-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let target = root.join("target");
        std::fs::create_dir_all(target.join("sub")).unwrap();
        std::fs::write(target.join("sub").join("keep.txt"), b"keep").unwrap();
        std::fs::create_dir_all(root.join("box")).unwrap();
        let junction = |at: &Path| {
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J", &at.display().to_string(), &target.display().to_string()])
                .output()
                .is_ok_and(|o| o.status.success())
        };
        if !junction(&root.join("link")) || !junction(&root.join("box").join("inner")) {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let link = root.join("link").to_string_lossy().to_string();
        assert_eq!(blocked(&link), None, "a link the user made");
        let p = Progress::default();
        let o = run(std::slice::from_ref(&link), false, 0, &p);
        assert!(o.failures.is_empty(), "{:?}", o.failures);
        assert!(!root.join("link").exists());
        let o = run(&[root.join("box").to_string_lossy().to_string()], false, 0, &p);
        assert!(o.failures.is_empty(), "{:?}", o.failures);
        assert!(!root.join("box").exists());
        assert_eq!(std::fs::read(target.join("sub").join("keep.txt")).unwrap(), b"keep", "what the links lead to stays");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn make_tree(root: &Path) {
        let _ = std::fs::remove_dir_all(root);
        std::fs::create_dir_all(root.join("a").join("b").join("c")).unwrap();
        std::fs::write(root.join("a").join("b").join("c").join("x.bin"), vec![1u8; 5000]).unwrap();
        std::fs::write(root.join("a").join("y.txt"), b"yy").unwrap();
        let ro = root.join("ro.txt");
        std::fs::write(&ro, b"r").unwrap();
        let mut p = std::fs::metadata(&ro).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(&ro, p).unwrap();
    }

    #[test]
    fn permanent_delete() {
        let root = std::env::temp_dir().join(format!("choppy-del-{}", std::process::id()));
        make_tree(&root);
        let p = Progress::default();
        let o = run(&[root.to_string_lossy().to_string()], false, 0, &p);
        assert!(o.failures.is_empty(), "{:?}", o.failures);
        assert_eq!(o.deleted, 7, "3 files + 4 folders");
        assert_eq!(o.bytes, 5003);
        assert!(!root.exists());
    }

    #[test]
    fn held_file_fails_as_the_user() {
        let root = std::env::temp_dir().join(format!("choppy-held-{}", std::process::id()));
        make_tree(&root);
        // held without delete sharing
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(root.join("a").join("y.txt")).unwrap();
        let p = Progress::default();
        let o = run(&[root.to_string_lossy().to_string()], false, 0, &p);
        let names: Vec<&str> = o.failures.iter().map(|f| f.path.rsplit('\\').next().unwrap()).collect();
        assert!(names.contains(&"y.txt"), "{:?}", o.failures);
        let y = o.failures.iter().find(|f| f.path.ends_with("y.txt")).unwrap();
        assert!(y.why.starts_with("In use by"), "{}", y.why);
        drop(held);
        let o = run(&[root.to_string_lossy().to_string()], false, 0, &p);
        assert!(o.failures.is_empty() && !root.exists());
    }

    #[test]
    fn result_round_trip() {
        let dir = std::env::temp_dir().join(format!("choppy-rec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rec = dir.join("x.force");
        let o = Outcome {
            deleted: 5,
            bytes: 77,
            failures: vec![Failure { path: r"C:\t\a b".into(), is_dir: false, status: nt::SHARING_VIOLATION, why: "In use by x.exe".into() }],
            at_restart: vec![r"C:\t\q".into()],
            notes: vec!["Closed y.exe (it runs from here)".into()],
            canceled: false,
        };
        handoff::write_atomic(&handoff::with_ext(&rec, ".result"), &result_text(&o)).unwrap();
        let r = read_result(&rec).unwrap();
        assert_eq!((r.deleted, r.bytes, r.at_restart.len(), r.notes.len()), (5, 77, 1, 1));
        assert_eq!(r.failures[0].path, r"C:\t\a b");
        assert_eq!(r.failures[0].status, nt::SHARING_VIOLATION);
        assert_eq!(r.failures[0].why, "In use by x.exe");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
