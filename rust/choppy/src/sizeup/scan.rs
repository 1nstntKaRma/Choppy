//! Size up's scanner: every folder under the places scanned, read by several threads at once. Each thread takes a
//! folder, reads all its entries in big batches (sys::dirlist) without holding anything, then adds them to the tree
//! in one short step - its files, its subfolders (handed to whichever thread is free next) and their sizes added to
//! every folder above it, so the totals grow while the scan runs. Links to other places (junctions, folder symlinks,
//! mount points) are not followed.
//!
//! A place on an NTFS drive can also be read from the drive's table when Size up can (sizeup::table): a whole drive is
//! read from its table first, and listed as well when that seems stuck; a folder on a hard disk is listed first, and
//! read from the table when listing takes over a second (the listing waits meanwhile, so the two don't fight over the
//! disk's head: the table is read straight through, the listing jumps around). The first to end is kept and the
//! other one stopped. A folder on an SSD is only listed: its table is read as fast as the drive goes, and a listing at
//! the same time would wait behind it. Folders the listing couldn't open (closed to the user's account) are listed by
//! the administrator Choppy then, when there is one.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

use super::mft::Progress;
use super::table::{self, Job, Work};
use super::tree::{self, Dir, File, NONE, Sums, Tree};
use crate::engine::{paths, volume_probe};
use crate::sys::dirlist::{self, DirHandle, FILE_ATTRIBUTE_DIRECTORY, ListBuf};
use crate::wstr::WString;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_SHARING_VIOLATION: u32 = 32;
/// The listing buffer of each thread.
const LIST_BUF: usize = 256 * 1024;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Task {
    /// the place scanned it is in (`Scan::places`)
    place: u16,
    dir: u32,
    from: From,
}

/// Where a folder is opened from: its path (a place scanned), or its name in its parent, open already (Windows then
/// doesn't walk the whole path again; the parent stays open until its last subfolder is opened).
enum From {
    Path(Vec<u16>),
    Parent(Arc<DirHandle>, Vec<u16>),
}

// who a place's result comes from
const OPEN: u8 = 0;
const LISTING: u8 = 1;
const TABLE: u8 = 2;
// its table reading
const NEVER: u8 = 0;
const RUNNING: u8 = 1;
const ENDED: u8 = 2;
/// A folder on a hard disk still being listed after this long (s) is read from its drive's table.
const FOLDER_WAIT: f64 = 1.0;
/// A hard disk's listing waits for its table this long at most (s).
const HOLD_MAX: f64 = 10.0;
/// A whole drive's table reading looks stuck, so the drive is listed as well: not done after this long (s). A
/// reading that fails lists the drive at once; any sooner than this and the two only make each other wait on the
/// drive (the administrator Choppy can take a second or two to get going).
const TABLE_STUCK: f64 = 8.0;

/// Places whose drives answer within this long start together (their tables read in one go); a drive that answers
/// later starts on its own once it does.
const LOOK_WAIT: Duration = Duration::from_millis(1500);

/// What a place's drive is like: looked at once the scan has started, on a thread (see Scan::start_soon).
#[derive(Clone, Copy, Default)]
struct Kind {
    /// how its drive's table can read it (None = it is only listed)
    job: Option<Job>,
    slow_seek: bool,
    /// the administrator Choppy can list its folders closed to the user's account
    ask: bool,
    /// on a drive of this PC
    local: bool,
    /// how many threads its drive wants (threads_of)
    threads: usize,
}

/// One place scanned (one of the folders / drives asked for).
struct Place {
    /// its folder in the tree
    dir: u32,
    path: Vec<u16>,
    /// its drive, once looked at (until then: nothing known, nothing started)
    kind: OnceLock<Kind>,
    /// when it started being read (ms after the scan started: once its drive answered)
    launched_at: AtomicU64,
    listing: AtomicBool,
    /// its folders being listed or waiting for a thread
    list_left: AtomicUsize,
    /// the listing has ended
    listed: AtomicBool,
    reading: AtomicU8,
    /// when the reading started (ms after the scan did)
    reading_at: AtomicU64,
    /// the listing waits while the table is read (a hard disk)
    hold: AtomicBool,
    winner: AtomicU8,
    progress: Arc<Progress>,
    /// its folders Windows wouldn't list
    unread: AtomicU64,
    /// its folders closed to the user's account, and whether the administrator Choppy was asked to list them
    closed: Mutex<Vec<u32>>,
    asked: AtomicBool,
    closed_progress: Arc<Progress>,
    /// its folders another program keeps to itself (the listing failed with a sharing violation)
    held: Mutex<Vec<u32>>,
}

impl Place {
    fn kind(&self) -> Kind {
        self.kind.get().copied().unwrap_or_default()
    }
    fn job(&self) -> Option<Job> {
        self.kind.get().and_then(|k| k.job)
    }
}

pub struct Scan {
    pub tree: Mutex<Tree>,
    /// the scan's own changes to the tree: a listing's folders go in sharing it, a drive's table result alone (put_in)
    edit: RwLock<()>,
    queue: Mutex<Vec<Task>>,
    wake: Condvar,
    /// folders handed out and not finished yet, and places without their result yet
    outstanding: AtomicUsize,
    workers: AtomicUsize,
    canceled: AtomicBool,
    started: Instant,
    /// the scan's time in µs once every thread has ended (0 = running)
    ended_us: AtomicU64,
    /// threads started (see threads())
    threads: AtomicUsize,
    /// the referee watches the places read from their drives' tables
    refereed: AtomicBool,
    /// what was scanned (as asked)
    pub roots: Vec<WString>,
    places: Vec<Place>,
    /// a day from now (FILETIME): a file dated later (a wrong clock, a tool's placeholder) doesn't make its folders
    /// look changed in the future
    late: i64,
}

/// One entry read, waiting to go into the tree.
struct Seen {
    name: (u32, u16),
    attrs: u32,
    link: bool,
    size: u64,
    alloc: u64,
    mtime: i64,
    ext: Option<u128>,
}

impl Scan {
    /// Starts scanning these folders / drives (several = "My Computer" above them) with `threads` threads, the drives
    /// looked at here first (the command line, the administrator Choppy, a rescan after a delete: not the UI thread).
    pub fn start(roots: &[WString], threads: usize) -> Arc<Scan> {
        let scan = Self::new(roots);
        scan.begin(Some(threads.clamp(1, 64)));
        scan
    }

    /// The window's: returns at once (the scan shows its places), the drives are looked at and the scan started on a
    /// thread of its own - a network drive asleep or gone, or a hard disk spinning up, can take seconds to answer.
    pub fn start_soon(roots: &[WString]) -> Arc<Scan> {
        let scan = Self::new(roots);
        let s = scan.clone();
        if std::thread::Builder::new().name("Size up start".into()).spawn(move || s.begin(None)).is_err() {
            scan.begin(None);
        }
        scan
    }

    fn new(roots: &[WString]) -> Arc<Scan> {
        let several = roots.len() > 1;
        let shown = |r: &WString| paths::to_short(&paths::to_long(r));
        let mut tree = Tree::new(&if several { WString::from("My Computer") } else { shown(&roots[0]) }, several);
        let mut places = Vec::new();
        for r in roots {
            let dir = if several {
                let n = tree.add_name(shown(r).units());
                let id = tree.dirs.len() as u32;
                tree.dirs.push(Dir {
                    parent: 0,
                    name: n,
                    files: (0, 0),
                    children: Vec::new(),
                    own: Sums::default(),
                    total: Sums::default(),
                    newest: 0,
                    flags: 0,
                });
                tree.dirs[0].children.push(id);
                tree.dirs[0].own.dirs += 1;
                tree.dirs[0].total.dirs += 1;
                id
            } else {
                0
            };
            places.push(Place {
                dir,
                path: paths::to_long(r).units().to_vec(),
                kind: OnceLock::new(),
                launched_at: AtomicU64::new(0),
                listing: AtomicBool::new(false),
                list_left: AtomicUsize::new(0),
                listed: AtomicBool::new(false),
                reading: AtomicU8::new(NEVER),
                reading_at: AtomicU64::new(0),
                hold: AtomicBool::new(false),
                winner: AtomicU8::new(OPEN),
                progress: Arc::new(Progress::default()),
                unread: AtomicU64::new(0),
                closed: Mutex::new(Vec::new()),
                asked: AtomicBool::new(false),
                closed_progress: Arc::new(Progress::default()),
                held: Mutex::new(Vec::new()),
            });
        }
        Arc::new(Scan {
            tree: Mutex::new(tree),
            edit: RwLock::new(()),
            outstanding: AtomicUsize::new(places.len()),
            queue: Mutex::new(Vec::new()),
            wake: Condvar::new(),
            workers: AtomicUsize::new(0),
            canceled: AtomicBool::new(false),
            started: Instant::now(),
            ended_us: AtomicU64::new(0),
            threads: AtomicUsize::new(0),
            refereed: AtomicBool::new(false),
            roots: roots.to_vec(),
            places,
            late: crate::sys::now_file_time() + 864_000_000_000,
        })
    }

    /// Looks at each place's drive, then starts reading the places: the ones that answer within a moment together
    /// (their drives' tables read in one go), one that answers later on its own as soon as it does. `threads` = how
    /// many threads read (None: as many as the places' drives want).
    fn begin(self: &Arc<Self>, threads: Option<usize>) {
        let n = self.places.len();
        let (tx, rx) = std::sync::mpsc::channel::<usize>();
        if n == 1 {
            self.look_at(0);
            let _ = tx.send(0);
        } else {
            // each drive on a thread of its own: one slow to answer doesn't hold the others up
            for i in 0..n {
                let (s, t) = (self.clone(), tx.clone());
                let looked = std::thread::Builder::new()
                    .name(format!("Size up look {i}"))
                    .spawn(move || {
                        s.look_at(i);
                        let _ = t.send(i);
                    })
                    .is_ok();
                if !looked {
                    self.look_at(i);
                    let _ = tx.send(i);
                }
            }
        }
        drop(tx);
        let mut ready = Vec::new();
        let until = Instant::now() + LOOK_WAIT;
        while ready.len() < n {
            match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(i) => ready.push(i),
                Err(_) => break,
            }
        }
        let want = |list: &[usize]| list.iter().map(|&i| self.places[i].kind().threads).max().filter(|&t| t > 0);
        let first = threads.unwrap_or_else(|| want(&ready).unwrap_or_else(default_threads));
        self.add_workers(first);
        self.launch(&ready);
        // the rest as each answers (a network drive may want more threads than the drives before it)
        for i in rx {
            if self.canceled() {
                break;
            }
            if threads.is_none() {
                let more = self.places[i].kind().threads.min(64).saturating_sub(self.threads.load(SeqCst));
                if more > 0 {
                    self.add_workers(more);
                }
            }
            self.launch(&[i]);
        }
    }

    /// What place `i`'s drive is like (see Kind).
    fn look_at(&self, i: usize) {
        let r = &self.roots[i];
        let k = catch_unwind(AssertUnwindSafe(|| {
            let v = volume_probe::probe(&paths::to_long(r));
            let job = table::usable(r);
            Kind { job, slow_seek: job.is_some() && v.is_slow_seek(), ask: table::closed_listable(r), local: table::on_this_pc(r), threads: threads_of(&v) }
        }))
        .unwrap_or(Kind { threads: default_threads(), ..Kind::default() });
        let _ = self.places[i].kind.set(k);
    }

    /// `k` more threads read.
    fn add_workers(self: &Arc<Self>, k: usize) {
        let first = self.threads.fetch_add(k, SeqCst);
        self.workers.fetch_add(k, SeqCst);
        for i in first..first + k {
            let s = self.clone();
            let ok = std::thread::Builder::new().name(format!("Size up {i}")).spawn(move || s.worker()).is_ok();
            if !ok {
                self.worker_ended();
            }
        }
    }

    /// Starts reading these places (their drives looked at): whole drives from their tables first (all in one go),
    /// the rest listed first.
    fn launch(self: &Arc<Self>, list: &[usize]) {
        if self.canceled() || list.is_empty() {
            return;
        }
        let at = self.started.elapsed().as_millis() as u64;
        for &i in list {
            self.places[i].launched_at.store(at, SeqCst);
        }
        let drives: Vec<usize> = list.iter().copied().filter(|&i| self.places[i].job().is_some_and(|j| j.folder.is_none())).collect();
        self.start_reading(&drives);
        for &i in list {
            if !drives.contains(&i) {
                self.start_listing(i);
            }
        }
        if list.iter().any(|&i| self.places[i].job().is_some()) && !self.refereed.swap(true, SeqCst) {
            let s = self.clone();
            if std::thread::Builder::new().name("Size up referee".into()).spawn(move || s.referee()).is_err() {
                // without it: these places are listed (a reading still running can win)
                self.refereed.store(false, SeqCst);
                list.iter().for_each(|&i| self.start_listing(i));
            }
        }
    }

    /// How many threads read now (more can join for a place whose drive answered late).
    pub fn threads(&self) -> usize {
        self.threads.load(SeqCst)
    }

    fn start_listing(&self, i: usize) {
        let p = &self.places[i];
        if p.listing.swap(true, SeqCst) {
            return;
        }
        p.list_left.fetch_add(1, SeqCst);
        self.outstanding.fetch_add(1, SeqCst);
        let mut q = lock(&self.queue);
        q.push(Task { place: i as u16, dir: p.dir, from: From::Path(p.path.clone()) });
        self.wake.notify_one();
    }

    /// Starts reading these places from their drives' tables (the ones that can be and aren't yet).
    fn start_reading(self: &Arc<Self>, which: &[usize]) {
        let which: Vec<usize> =
            which.iter().copied().filter(|&i| self.places[i].job().is_some() && self.places[i].reading.compare_exchange(NEVER, RUNNING, SeqCst, SeqCst).is_ok()).collect();
        if which.is_empty() {
            return;
        }
        let at = self.started.elapsed().as_millis() as u64;
        let mut jobs = Vec::new();
        let mut progress = Vec::new();
        for &i in &which {
            let p = &self.places[i];
            p.reading_at.store(at, SeqCst);
            if p.kind().slow_seek && p.job().is_some_and(|j| j.folder.is_some()) && !p.listed.load(SeqCst) {
                p.hold.store(true, SeqCst);
            }
            jobs.extend(p.job());
            progress.push(p.progress.clone());
        }
        let s = self.clone();
        table::read(jobs.into_iter().map(Work::Table).collect(), progress, Arc::new(move |n, r| s.table_done(which[n], r)));
    }

    /// Watches the places that can be read from their drive's table and starts the other way when one is slow.
    fn referee(self: Arc<Self>) {
        while !self.canceled() && self.places.iter().any(|p| p.winner.load(SeqCst) == OPEN) {
            std::thread::sleep(Duration::from_millis(25));
            let now = self.started.elapsed().as_secs_f64();
            for (i, p) in self.places.iter().enumerate() {
                let Some(job) = p.job() else { continue };
                if p.winner.load(SeqCst) != OPEN {
                    continue;
                }
                let reading = p.reading.load(SeqCst);
                let since = now - p.reading_at.load(SeqCst) as f64 / 1000.0;
                // how long the place has been read (it starts once its drive has answered)
                let e = now - p.launched_at.load(SeqCst) as f64 / 1000.0;
                if job.folder.is_none() {
                    if reading == RUNNING && !p.listing.load(SeqCst) && e >= TABLE_STUCK {
                        self.start_listing(i);
                    }
                } else {
                    if p.kind().slow_seek && reading == NEVER && e >= FOLDER_WAIT && !p.listed.load(SeqCst) {
                        self.start_reading(&[i]);
                    }
                    if reading == RUNNING && since > HOLD_MAX {
                        p.hold.store(false, SeqCst);
                    }
                }
            }
        }
    }

    /// A place read from its table: its tree goes in place when the listing hasn't ended first (or, when the reading
    /// failed, the place is listed after all).
    fn table_done(&self, i: usize, r: Result<Tree, String>) {
        let p = &self.places[i];
        p.reading.store(ENDED, SeqCst);
        p.hold.store(false, SeqCst);
        if self.canceled() {
            return;
        }
        match r {
            Ok(sub) => {
                if p.winner.compare_exchange(OPEN, TABLE, SeqCst, SeqCst).is_err() {
                    return;
                }
                p.closed_progress.cancel.store(true, SeqCst);
                self.put_in(p.dir, sub);
                self.finish_one();
            }
            Err(_) => {
                if !p.listing.load(SeqCst) {
                    self.start_listing(i);
                } else if p.listed.load(SeqCst) {
                    self.settle_listing(i);
                }
            }
        }
    }

    /// A place read from its drive's table goes in place of folder `d`. The tree is held only for a moment, even for a
    /// whole drive (the window draws from it): the graft is made ready beside it while the other places' listings wait
    /// (`edit`), made ready again when the tree changed all the same (a delete), and done holding the tree only as a
    /// last resort.
    fn put_in(&self, d: u32, sub: Tree) {
        let _edit = self.edit.write().unwrap_or_else(|e| e.into_inner());
        {
            let mut t = lock(&self.tree);
            if d == 0 && t.dirs.len() == 1 && t.files.is_empty() {
                // the whole tree: it takes the place's in one go (keeping the name the root was asked by)
                let name = t.name(t.dirs[0].name).to_vec();
                let generation = t.generation + 1;
                let was = std::mem::replace(&mut *t, sub);
                t.dirs[0].name = t.add_name(&name);
                t.generation = generation;
                drop(t);
                drop(was);
                return;
            }
        }
        for _ in 0..3 {
            let mark = lock(&self.tree).mark();
            let g = Tree::prepare_graft(mark, d, &sub);
            // what it replaced (or the graft, when the tree changed) is let go after the tree is
            let r = lock(&self.tree).apply_graft(g);
            if r.is_ok() {
                return;
            }
        }
        lock(&self.tree).graft(d, &sub);
    }

    /// The place's listing is its result: its table reading stops.
    fn settle_listing(&self, i: usize) {
        let p = &self.places[i];
        if p.winner.compare_exchange(OPEN, LISTING, SeqCst, SeqCst).is_ok() {
            p.progress.cancel.store(true, SeqCst);
            p.hold.store(false, SeqCst);
            self.finish_one();
        }
    }

    /// A folder of place `i` listed (or dropped), or its closed folders.
    fn listed_one(self: &Arc<Self>, i: usize) {
        let p = &self.places[i];
        if p.list_left.fetch_sub(1, SeqCst) == 1 {
            let dirs = if p.kind().ask && !self.canceled() && p.winner.load(SeqCst) == OPEN && !p.asked.swap(true, SeqCst) {
                std::mem::take(&mut *lock(&p.closed))
            } else {
                Vec::new()
            };
            if dirs.is_empty() {
                p.listed.store(true, SeqCst);
                self.settle_listing(i);
            } else {
                self.ask_closed(i, dirs);
            }
        }
        self.finish_one();
    }

    /// Has the administrator Choppy list these folders of place `i` (closed to the user's account); the listing ends
    /// once they are in.
    fn ask_closed(self: &Arc<Self>, i: usize, dirs: Vec<u32>) {
        let p = &self.places[i];
        let paths: Vec<WString> = {
            let t = lock(&self.tree);
            dirs.iter().map(|&d| paths::to_long(&t.path(d))).collect()
        };
        p.list_left.fetch_add(1, SeqCst);
        self.outstanding.fetch_add(1, SeqCst);
        let left = Arc::new(AtomicUsize::new(dirs.len()));
        let progress = vec![p.closed_progress.clone(); dirs.len()];
        let s = self.clone();
        table::read(paths.into_iter().map(Work::List).collect(), progress, Arc::new(move |k, r| s.closed_done(i, dirs[k], r, &left)));
    }

    /// A closed folder listed by the administrator Choppy: it goes in place of the empty one.
    fn closed_done(self: &Arc<Self>, i: usize, dir: u32, r: Result<Tree, String>, left: &AtomicUsize) {
        let p = &self.places[i];
        if let Ok(sub) = r
            && !self.canceled()
        {
            let _edit = self.edit.read().unwrap_or_else(|e| e.into_inner());
            let mut t = lock(&self.tree);
            if p.winner.load(SeqCst) != TABLE {
                let still = sub.dirs.iter().filter(|d| d.flags & (tree::DENIED | tree::FAILED) != 0).count() as u64;
                t.graft(dir, &sub);
                p.unread.fetch_add(still, SeqCst);
                p.unread.fetch_sub(1, SeqCst);
            }
        }
        if left.fetch_sub(1, SeqCst) == 1 {
            self.listed_one(i);
        }
    }

    fn finish_one(&self) {
        if self.outstanding.fetch_sub(1, SeqCst) == 1 {
            let _q = lock(&self.queue);
            self.wake.notify_all();
        }
    }

    /// While places are being read from their drives' tables: how far that is (0-100).
    pub fn table_percent(&self) -> Option<u32> {
        let mut any = false;
        let (mut r, mut t) = (0u64, 0u64);
        for p in self.places.iter().filter(|p| p.reading.load(SeqCst) == RUNNING && p.winner.load(SeqCst) == OPEN) {
            any = true;
            r += p.progress.read.load(Relaxed);
            t += p.progress.total.load(Relaxed);
        }
        any.then(|| (r * 100).checked_div(t).unwrap_or(0).min(100) as u32)
    }

    /// Folders Windows wouldn't list (in places not read from their table).
    pub fn unread(&self) -> u64 {
        self.places.iter().filter(|p| p.winner.load(SeqCst) != TABLE).map(|p| p.unread.load(Relaxed)).sum()
    }

    /// Folders another program keeps to itself (in places not read from their table), still not read.
    pub fn held(&self) -> Vec<u32> {
        self.places.iter().filter(|p| p.winner.load(SeqCst) != TABLE).flat_map(|p| lock(&p.held).clone()).collect()
    }

    /// Folders closed to the user's account the administrator Choppy wasn't asked to list (on drives of this PC, in
    /// places not read from their table).
    pub fn closed(&self) -> Vec<u32> {
        self.places.iter().filter(|p| p.kind().local && !p.asked.load(SeqCst) && p.winner.load(SeqCst) != TABLE).flat_map(|p| lock(&p.closed).clone()).collect()
    }

    /// A held folder listed again: it goes in place of the empty one. Whether it could be read this time.
    pub fn held_read(&self, dir: u32, sub: &Tree) -> bool {
        self.read_again(dir, sub, |p| &p.held)
    }

    /// A closed folder listed by the administrator Choppy (the user chose to): it goes in place of the empty one.
    pub fn closed_read(&self, dir: u32, sub: &Tree) -> bool {
        self.read_again(dir, sub, |p| &p.closed)
    }

    fn read_again(&self, dir: u32, sub: &Tree, list: impl Fn(&Place) -> &Mutex<Vec<u32>>) -> bool {
        let ok = sub.dirs[0].flags & (tree::DENIED | tree::FAILED) == 0;
        let mut t = lock(&self.tree);
        for p in self.places.iter().filter(|p| p.winner.load(SeqCst) != TABLE) {
            let mut held = lock(list(p));
            let Some(k) = held.iter().position(|&d| d == dir) else { continue };
            let still = sub.dirs.iter().filter(|d| d.flags & (tree::DENIED | tree::FAILED) != 0).count() as u64;
            t.graft(dir, sub);
            p.unread.fetch_add(still, SeqCst);
            p.unread.fetch_sub(1, SeqCst);
            if ok {
                held.remove(k);
            }
            return ok;
        }
        false
    }

    /// How many places were read from their drive's table.
    pub fn table_places(&self) -> usize {
        self.places.iter().filter(|p| p.winner.load(SeqCst) == TABLE).count()
    }

    pub fn done(&self) -> bool {
        self.ended_us.load(SeqCst) != 0
    }

    /// How long it took (so far, while it runs).
    pub fn elapsed(&self) -> Duration {
        match self.ended_us.load(SeqCst) {
            0 => self.started.elapsed(),
            us => Duration::from_micros(us),
        }
    }

    pub fn cancel(&self) {
        self.canceled.store(true, SeqCst);
        for p in &self.places {
            p.progress.cancel.store(true, SeqCst);
            p.closed_progress.cancel.store(true, SeqCst);
        }
        let _q = lock(&self.queue);
        self.wake.notify_all();
    }

    pub fn canceled(&self) -> bool {
        self.canceled.load(SeqCst)
    }

    /// Waits until every thread has ended (the command line; the window never waits).
    pub fn wait(&self) {
        let mut q = lock(&self.queue);
        while !self.done() {
            q = self.wake.wait_timeout(q, Duration::from_millis(50)).map(|r| r.0).unwrap_or_else(|e| e.into_inner().0);
        }
    }

    fn worker_ended(&self) {
        if self.workers.fetch_sub(1, SeqCst) == 1 {
            let us = self.started.elapsed().as_micros().max(1) as u64;
            self.ended_us.store(us, SeqCst);
            let _q = lock(&self.queue);
            self.wake.notify_all();
        }
    }

    fn worker(self: Arc<Self>) {
        let mut buf = ListBuf::new(LIST_BUF);
        let mut seen: Vec<Seen> = Vec::new();
        let mut names: Vec<u16> = Vec::new();
        loop {
            let task = {
                let mut q = lock(&self.queue);
                loop {
                    if self.canceled() {
                        break None;
                    }
                    if let Some(t) = q.pop() {
                        break Some(t);
                    }
                    if self.outstanding.load(SeqCst) == 0 {
                        break None;
                    }
                    q = self.wake.wait(q).unwrap_or_else(|e| e.into_inner());
                }
            };
            let Some(task) = task else { break };
            let i = task.place as usize;
            let p = &self.places[i];
            while p.hold.load(SeqCst) && p.winner.load(SeqCst) == OPEN && !self.canceled() {
                std::thread::sleep(Duration::from_millis(20));
            }
            let children = if p.winner.load(SeqCst) == TABLE || self.canceled() {
                Vec::new()
            } else {
                catch_unwind(AssertUnwindSafe(|| self.read(&task, &mut buf, &mut seen, &mut names))).unwrap_or_default()
            };
            if !children.is_empty() && !self.canceled() {
                let n = children.len();
                p.list_left.fetch_add(n, SeqCst);
                self.outstanding.fetch_add(n, SeqCst);
                let mut q = lock(&self.queue);
                q.extend(children);
                if n == 1 {
                    self.wake.notify_one();
                } else {
                    self.wake.notify_all();
                }
            }
            self.listed_one(i);
        }
        self.worker_ended();
    }

    /// Reads one folder into the tree; its subfolders to read next.
    fn read(&self, task: &Task, buf: &mut ListBuf, seen: &mut Vec<Seen>, names: &mut Vec<u16>) -> Vec<Task> {
        seen.clear();
        names.clear();
        let opened = match &task.from {
            From::Path(p) => {
                let mut z = Vec::with_capacity(p.len() + 1);
                z.extend_from_slice(p);
                z.push(0);
                dirlist::open(&z)
            }
            From::Parent(parent, name) => dirlist::open_child(parent, name),
        };
        let (handle, r) = match opened {
            Err(e) => (None, Err(e)),
            Ok(h) => {
                let r = dirlist::read(&h, buf, |e| {
                    let at = names.len() as u32;
                    let len = e.name.len().min(u16::MAX as usize);
                    names.extend_from_slice(&e.name[..len]);
                    let dir = e.attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
                    seen.push(Seen {
                        name: (at, len as u16),
                        attrs: e.attrs,
                        link: dir && dirlist::is_link(e.attrs, e.tag),
                        size: if dir { 0 } else { e.size },
                        alloc: if dir { 0 } else { e.alloc },
                        mtime: e.mtime,
                        ext: if dir { None } else { tree::ext_key(&e.name[..len]) },
                    });
                });
                (Some(Arc::new(h)), r)
            }
        };
        let mut next = Vec::new();
        let mut own = Sums::default();
        let mut newest = 0i64;
        let place = &self.places[task.place as usize];
        {
            let _edit = self.edit.read().unwrap_or_else(|e| e.into_inner());
            let mut t = lock(&self.tree);
            // its table came first: what was listed of this place is gone already
            if place.winner.load(SeqCst) == TABLE {
                return Vec::new();
            }
            let first_file = t.files.len() as u32;
            for s in seen.iter() {
                let name = &names[s.name.0 as usize..s.name.0 as usize + s.name.1 as usize];
                if s.mtime <= self.late {
                    newest = newest.max(s.mtime);
                }
                if s.attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
                    let link = s.link;
                    let n = t.add_name(name);
                    let id = t.dirs.len() as u32;
                    t.dirs.push(Dir {
                        parent: task.dir,
                        name: n,
                        files: (0, 0),
                        children: Vec::new(),
                        own: Sums::default(),
                        total: Sums::default(),
                        newest: if s.mtime <= self.late { s.mtime } else { 0 },
                        flags: if link { tree::LINK | tree::LISTED } else { 0 },
                    });
                    t.dirs[task.dir as usize].children.push(id);
                    own.dirs += 1;
                    if !link && let Some(h) = &handle {
                        next.push(Task { place: task.place, dir: id, from: From::Parent(h.clone(), name.to_vec()) });
                    }
                } else {
                    let n = t.add_name(name);
                    let ext = t.ext_id(s.ext);
                    t.files.push(File {
                        size: s.size,
                        alloc: s.alloc,
                        mtime: s.mtime,
                        name_at: n.0,
                        dir: task.dir,
                        name_len: n.1,
                        ext,
                    });
                    own.bytes += s.size;
                    own.alloc += s.alloc;
                    own.files += 1;
                }
            }
            let count = t.files.len() as u32 - first_file;
            let d = &mut t.dirs[task.dir as usize];
            d.files = (first_file, count);
            d.own = own;
            d.flags |= tree::LISTED;
            match r {
                Ok(()) => {}
                Err(ERROR_ACCESS_DENIED) => d.flags |= tree::DENIED,
                Err(_) => d.flags |= tree::FAILED,
            }
            let mut at = task.dir;
            while at != NONE {
                let a = &mut t.dirs[at as usize];
                a.total.add(&own);
                a.newest = a.newest.max(newest);
                at = a.parent;
            }
            if r.is_err() {
                place.unread.fetch_add(1, SeqCst);
            }
            if r == Err(ERROR_ACCESS_DENIED) {
                lock(&place.closed).push(task.dir);
            }
            if r == Err(ERROR_SHARING_VIOLATION) {
                lock(&place.held).push(task.dir);
            }

        }
        next
    }
}

/// How many threads read a place at once: many on an SSD or a network share (they wait on the device, not the
/// CPU), fewer on a hard disk (its head moves for each).
pub fn threads_for(root: &WString) -> usize {
    threads_of(&volume_probe::probe(&paths::to_long(root)))
}

fn threads_of(v: &volume_probe::VolumeInfo) -> usize {
    if let Some(n) = threads_asked() {
        n
    } else if v.is_network() {
        16
    } else if v.is_slow_seek() {
        8
    } else {
        default_threads()
    }
}

/// An SSD's (and a drive's whose kind couldn't be told).
fn default_threads() -> usize {
    threads_asked().unwrap_or_else(|| (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) * 2).clamp(8, 32))
}

/// CHOPPY_SIZEUP_THREADS (tests)
fn threads_asked() -> Option<usize> {
    std::env::var("CHOPPY_SIZEUP_THREADS").ok().and_then(|v| v.trim().parse::<usize>().ok()).filter(|&n| n > 0)
}
