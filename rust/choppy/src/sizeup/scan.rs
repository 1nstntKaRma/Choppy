//! Size up's scanner: every folder under the places scanned, read by several threads at once. Each thread takes a
//! folder, reads all its entries in big batches (sys::dirlist) without holding anything, then adds them to the tree
//! in one short step - its files, its subfolders (handed to whichever thread is free next) and their sizes added to
//! every folder above it, so the totals grow while the scan runs. Links to other places (junctions, folder symlinks,
//! mount points) are not followed.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::tree::{self, Dir, File, NONE, Sums, Tree};
use crate::engine::paths;
use crate::sys::dirlist::{self, DirHandle, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, ListBuf};
use crate::wstr::WString;

const ERROR_ACCESS_DENIED: u32 = 5;
/// The listing buffer of each thread.
const LIST_BUF: usize = 256 * 1024;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Task {
    dir: u32,
    from: From,
}

/// Where a folder is opened from: its path (a place scanned), or its name in its parent, open already (Windows then
/// doesn't walk the whole path again; the parent stays open until its last subfolder is opened).
enum From {
    Path(Vec<u16>),
    Parent(Arc<DirHandle>, Vec<u16>),
}

pub struct Scan {
    pub tree: Mutex<Tree>,
    queue: Mutex<Vec<Task>>,
    wake: Condvar,
    /// folders handed out and not finished yet
    outstanding: AtomicUsize,
    workers: AtomicUsize,
    canceled: AtomicBool,
    pub files: AtomicU64,
    pub folders: AtomicU64,
    pub bytes: AtomicU64,
    /// folders Windows wouldn't list
    pub unread: AtomicU64,
    started: Instant,
    /// the scan's time in µs once every thread has ended (0 = running)
    ended_us: AtomicU64,
    pub threads: usize,
    /// what was scanned (as asked)
    pub roots: Vec<WString>,
    /// a day from now (FILETIME): a file dated later (a wrong clock, a tool's placeholder) doesn't make its folders
    /// look changed in the future
    late: i64,
}

/// One entry read, waiting to go into the tree.
struct Seen {
    name: (u32, u16),
    attrs: u32,
    size: u64,
    alloc: u64,
    mtime: i64,
    ext: Option<u128>,
}

impl Scan {
    /// Starts scanning these folders / drives (several = "This PC" above them) with `threads` threads.
    pub fn start(roots: &[WString], threads: usize) -> Arc<Scan> {
        let threads = threads.clamp(1, 64);
        let several = roots.len() > 1;
        let shown = |r: &WString| paths::to_short(&paths::to_long(r));
        let mut tree = Tree::new(&if several { WString::from("This PC") } else { shown(&roots[0]) }, several);
        let mut tasks = Vec::new();
        if several {
            for r in roots {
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
                tasks.push(Task { dir: id, from: From::Path(paths::to_long(r).units().to_vec()) });
            }
        } else {
            tasks.push(Task { dir: 0, from: From::Path(paths::to_long(&roots[0]).units().to_vec()) });
        }
        let scan = Arc::new(Scan {
            tree: Mutex::new(tree),
            outstanding: AtomicUsize::new(tasks.len()),
            queue: Mutex::new(tasks),
            wake: Condvar::new(),
            workers: AtomicUsize::new(threads),
            canceled: AtomicBool::new(false),
            files: AtomicU64::new(0),
            folders: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            unread: AtomicU64::new(0),
            started: Instant::now(),
            ended_us: AtomicU64::new(0),
            threads,
            roots: roots.to_vec(),
            late: crate::sys::now_file_time() + 864_000_000_000,
        });
        for i in 0..threads {
            let s = scan.clone();
            let ok = std::thread::Builder::new().name(format!("Size up {i}")).spawn(move || s.worker()).is_ok();
            if !ok {
                scan.worker_ended();
            }
        }
        scan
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
            let children = catch_unwind(AssertUnwindSafe(|| self.read(&task, &mut buf, &mut seen, &mut names))).unwrap_or_default();
            if !children.is_empty() && !self.canceled() {
                self.outstanding.fetch_add(children.len(), SeqCst);
                let mut q = lock(&self.queue);
                let n = children.len();
                q.extend(children);
                if n == 1 {
                    self.wake.notify_one();
                } else {
                    self.wake.notify_all();
                }
            }
            if self.outstanding.fetch_sub(1, SeqCst) == 1 {
                let _q = lock(&self.queue);
                self.wake.notify_all();
            }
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
        {
            let mut t = lock(&self.tree);
            let first_file = t.files.len() as u32;
            for s in seen.iter() {
                let name = &names[s.name.0 as usize..s.name.0 as usize + s.name.1 as usize];
                if s.mtime <= self.late {
                    newest = newest.max(s.mtime);
                }
                if s.attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
                    let link = s.attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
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
                        next.push(Task { dir: id, from: From::Parent(h.clone(), name.to_vec()) });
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
        }
        if r.is_err() {
            self.unread.fetch_add(1, Relaxed);
        }
        self.files.fetch_add(own.files, Relaxed);
        self.folders.fetch_add(own.dirs, Relaxed);
        self.bytes.fetch_add(own.bytes, Relaxed);
        next
    }
}

/// How many threads read a place at once: many on an SSD or a network share (they wait on the device, not the
/// CPU), fewer on a hard disk (its head moves for each).
pub fn threads_for(root: &WString) -> usize {
    if let Ok(v) = std::env::var("CHOPPY_SIZEUP_THREADS")
        && let Ok(n) = v.trim().parse::<usize>()
        && n > 0
    {
        return n;
    }
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let v = crate::engine::volume_probe::probe(&paths::to_long(root));
    if v.is_network() {
        16
    } else if v.is_slow_seek() {
        8
    } else {
        (cpus * 2).clamp(8, 32)
    }
}
