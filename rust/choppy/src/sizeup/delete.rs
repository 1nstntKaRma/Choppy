//! A delete from the Size up window (or a rescan of one folder), on a thread of its own: to the Recycle Bin (Windows'
//! own delete, as Explorer's), permanently (Choppy's own delete, as the user) or forced (as administrator: in this
//! Choppy when it is one, else in a Choppy started as administrator). When it ends, what is still there is scanned
//! again, so the window can put the fresh numbers in place.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::bin;
use super::force::{self, Failure, Outcome, Progress};
use super::scan::{self, Scan};
use super::tree::Tree;
use crate::sys;
use crate::wstr::WString;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Way {
    Recycle,
    Permanent,
    Force,
    /// nothing deleted: the folder is only scanned again
    Rescan,
}

#[derive(Clone)]
pub struct Target {
    pub path: String,
    pub dir: bool,
}

pub struct Finished {
    pub outcome: Outcome,
    /// for each target: it is gone now
    pub gone: Vec<bool>,
    /// for each target still there that is a folder: a fresh scan of it
    pub fresh: Vec<Option<Tree>>,
    /// what went wrong before anything could be done (the administrator prompt answered No...)
    pub error: Option<String>,
    /// to the Recycle Bin: for each target, where it is in the Recycle Bin now (for Undo)
    pub binned: Vec<Option<bin::Binned>>,
}

pub struct Run {
    pub way: Way,
    pub progress: Arc<Progress>,
    result: Mutex<Option<Finished>>,
}

impl Run {
    /// Starts it; `owner` = the window Windows' own questions belong to.
    pub fn start(way: Way, targets: Vec<Target>, owner: isize) -> Arc<Run> {
        let run = Arc::new(Run { way, progress: Arc::new(Progress::default()), result: Mutex::new(None) });
        let r = run.clone();
        std::thread::spawn(move || {
            let f = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(way, &targets, owner, &r.progress))).unwrap_or_else(|_| Finished {
                outcome: Outcome::default(),
                gone: vec![false; targets.len()],
                fresh: targets.iter().map(|_| None).collect(),
                error: Some("The delete stopped on an error".into()),
                binned: targets.iter().map(|_| None).collect(),
            });
            *scan::lock(&r.result) = Some(f);
        });
        run
    }

    /// The result, once (None while it runs).
    pub fn take(&self) -> Option<Finished> {
        scan::lock(&self.result).take()
    }

    pub fn cancel(&self) {
        self.progress.cancel.store(true, Relaxed);
    }
}

fn work(way: Way, targets: &[Target], owner: isize, p: &Progress) -> Finished {
    let paths: Vec<String> = targets.iter().map(|t| t.path.clone()).collect();
    let mut error = None;
    // when it went to the Recycle Bin: it is found there by its path and this time (for Undo)
    let since = sys::now_file_time();
    let mut outcome = match way {
        Way::Recycle => {
            p.set_phase("Moving to the Recycle Bin");
            let ws: Vec<WString> = paths.iter().map(|x| WString::from(x.as_str())).collect();
            if let Err(e) = sys::recycle(owner, &ws) {
                error = Some(e);
            }
            Outcome::default()
        }
        Way::Permanent => {
            p.set_phase("Deleting");
            force::run(&paths, false, 0, p)
        }
        Way::Force if sys::is_admin() => {
            p.set_phase("Force deleting");
            force::run(&paths, true, 0, p)
        }
        Way::Force => elevated(&paths, p, &mut error),
        Way::Rescan => Outcome::default(),
    };
    p.set_phase(if way == Way::Rescan { "Scanning" } else { "Updating" });
    p.set_current("");
    let gone: Vec<bool> = paths.iter().map(|x| !force::exists(x)).collect();
    if way == Way::Recycle {
        for (t, g) in targets.iter().zip(&gone) {
            if !g {
                let why = error.clone().unwrap_or_else(|| "Windows didn't move it to the Recycle Bin".into());
                outcome.failures.push(Failure { path: t.path.clone(), is_dir: t.dir, status: 0, why });
            }
        }
        error = None;
    }
    let fresh = targets.iter().zip(&gone).map(|(t, g)| (!g && t.dir).then(|| rescan(&t.path))).collect();
    let binned = targets.iter().zip(&gone).map(|(t, &g)| (way == Way::Recycle && g).then(|| bin::find(&t.path, t.dir, since)).flatten()).collect();
    Finished { outcome, gone, fresh, error, binned }
}

/// One folder scanned on its own.
pub fn rescan(path: &str) -> Tree {
    let roots = [WString::from(path)];
    let s = Scan::start(&roots, scan::threads_for(&roots[0]));
    s.wait();
    std::mem::replace(&mut *scan::lock(&s.tree), Tree::new(&WString::new(), false))
}

/// The force delete of a Choppy that isn't administrator: a Choppy started as administrator does it.
fn elevated(paths: &[String], p: &Progress, error: &mut Option<String>) -> Outcome {
    p.set_phase("Waiting for the administrator prompt");
    let record = match force::save_record(paths) {
        Ok(r) => r,
        Err(e) => {
            *error = Some(e);
            return Outcome::default();
        }
    };
    let proc = match force::launch(&record) {
        Ok(x) => x,
        Err(code) => {
            force::clean(&record, true);
            *error = Some(if code == sys::ERROR_CANCELLED { "Nothing was deleted: the administrator prompt was answered No.".into() } else { sys::win32_message(code) });
            return Outcome { canceled: code == sys::ERROR_CANCELLED, ..Default::default() };
        }
    };
    p.set_phase("Force deleting");
    let mut told = false;
    loop {
        force::read_progress(&record, p);
        if p.cancel.load(Relaxed) && !told {
            force::cancel(&record);
            told = true;
        }
        if let Some(o) = force::read_result(&record) {
            force::clean(&record, true);
            return o;
        }
        if proc.has_exited() {
            std::thread::sleep(Duration::from_millis(100));
            let o = force::read_result(&record);
            force::clean(&record, true);
            return o.unwrap_or_else(|| {
                *error = Some("The administrator Choppy ended without saying how it went.".into());
                Outcome::default()
            });
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}
