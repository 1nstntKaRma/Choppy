//! Runs jobs in the order they came in (JobManager.cs), and side by side when they share no drive: two copies
//! fighting over the same disk or line are slower than one after the other, two on different disks are not. A job
//! waits while an earlier one shares a drive with it (running or waiting), so the copies on any one drive still go
//! one at a time in their order. Every queued job is on disk until it ends, so a crash can be resumed.
#![deny(unsafe_code)]

use std::sync::{Arc, Mutex, Weak};

use crate::engine::copy_job::CopyJob;
use crate::engine::lock;
use crate::engine::model::{ConflictAnswer, ConflictInfo, ConflictPolicy, FileItem, JobPhase, JobSpec};
use crate::engine::paths;
use crate::engine::settings::{Settings, journal};
use crate::engine::volume_probe::{self, Device};
use crate::wstr::WString;

pub type AskFn = Arc<dyn Fn(&Arc<CopyJob>, &ConflictInfo) -> Option<ConflictAnswer> + Send + Sync>;
pub type AskLowSpaceFn = Arc<dyn Fn(&Arc<CopyJob>, i64, i64) -> bool + Send + Sync>;
pub type AskElevateFn = Arc<dyn Fn(&Arc<CopyJob>) -> bool + Send + Sync>;
pub type JobFn = Arc<dyn Fn(&Arc<CopyJob>) + Send + Sync>;
pub type AllDoneFn = Arc<dyn Fn(Option<&Arc<CopyJob>>) + Send + Sync>;
/// Runs a piece of work on the UI thread (C#: Application.Current.Dispatcher.BeginInvoke).
pub type DispatchFn = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;

/// The devices a job reads from and writes to (see volume_probe::Device).
#[derive(Debug, Default)]
pub struct Devices(Vec<Device>);

impl Devices {
    /// The devices of the sources (each folder they sit in, once) and of the destination.
    pub fn of(spec: &JobSpec) -> Devices {
        let mut folders: Vec<WString> = Vec::new();
        for s in spec.sources.iter() {
            let f = paths::parent(s).unwrap_or_else(|| s.clone());
            if !folders.iter().any(|g| g.eq_ignore_case(&f)) {
                folders.push(f);
            }
        }
        folders.push(spec.dest.clone());
        let mut d: Vec<Device> = Vec::new();
        for f in folders.iter() {
            let dev = volume_probe::device_of(f);
            if !d.contains(&dev) {
                d.push(dev);
            }
        }
        Devices(d)
    }

    pub fn shares_with(&self, o: &Devices) -> bool {
        self.0.iter().any(|a| o.0.iter().any(|b| a.shares_with(b)))
    }
}

/// Unknown devices (still being found) share with everything.
fn apart(a: &Option<Arc<Devices>>, b: &Option<Arc<Devices>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => !a.shares_with(b),
        _ => false,
    }
}

/// CHOPPY_SERIAL=1 (tests): one job at a time, as before 2.06.
fn serial() -> bool {
    std::env::var_os("CHOPPY_SERIAL").is_some_and(|v| v == "1")
}

struct Waiting {
    spec: Arc<JobSpec>,
    devices: Option<Arc<Devices>>,
}

struct Running {
    job: Arc<CopyJob>,
    devices: Option<Arc<Devices>>,
}

#[derive(Default)]
struct State {
    waiting: Vec<Waiting>,
    /// The jobs started and not yet ended, oldest first.
    running: Vec<Running>,
    finished: Vec<Arc<CopyJob>>,
    last_finished: Option<Arc<CopyJob>>,
}

#[derive(Default)]
pub struct JobManager {
    gate: Mutex<State>,
    changed: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
    /// Conflict questions go to the UI thread (set by App).
    pub ask: Option<AskFn>,
    pub ask_low_space: Option<AskLowSpaceFn>,
    pub ask_elevate: Option<AskElevateFn>,
    pub job_started: Option<JobFn>,
    pub all_done: Option<AllDoneFn>,
    /// The UI thread (step 4/5 sets it); None = everything runs right where it is (C#: no Application).
    pub dispatch: Option<DispatchFn>,
    /// True on the UI thread itself (C#'s Dispatcher.CheckAccess): Changed then runs at once instead of later.
    pub on_ui_thread: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl JobManager {
    /// The oldest job that is running (the copy window's job when only one runs).
    pub fn current(&self) -> Option<Arc<CopyJob>> {
        lock(&self.gate).running.first().map(|r| r.job.clone())
    }
    /// Every job running now, oldest first.
    pub fn running(&self) -> Vec<Arc<CopyJob>> {
        lock(&self.gate).running.iter().map(|r| r.job.clone()).collect()
    }
    pub fn last_finished(&self) -> Option<Arc<CopyJob>> {
        lock(&self.gate).last_finished.clone()
    }
    /// Runs `f` whenever the queue or a job changes (C#'s Changed event; on the UI thread when there is one).
    pub fn on_changed(&self, f: Arc<dyn Fn() + Send + Sync>) {
        lock(&self.changed).push(f);
    }

    pub fn waiting_count(&self) -> usize {
        lock(&self.gate).waiting.len()
    }
    pub fn has_waiting(&self) -> bool {
        self.waiting_count() > 0
    }
    pub fn busy(&self) -> bool {
        let g = lock(&self.gate);
        g.running.iter().any(|r| !r.job.is_finished()) || !g.waiting.is_empty()
    }
    pub fn waiting_snapshot(&self) -> Vec<Arc<JobSpec>> {
        lock(&self.gate).waiting.iter().map(|w| w.spec.clone()).collect()
    }
    /// The last 8 finished, the newest first.
    pub fn finished_snapshot(&self) -> Vec<Arc<CopyJob>> {
        lock(&self.gate).finished.iter().rev().take(8).cloned().collect()
    }

    pub fn enqueue(self: &Arc<Self>, mut spec: JobSpec) {
        {
            let s = Settings::current();
            if spec.speed_limit_mbps <= 0.0 {
                spec.speed_limit_mbps = s.speed_limit_mbps;
            }
        }
        journal::save_soon(&mut spec);
        let spec = Arc::new(spec);
        lock(&self.gate).waiting.push(Waiting { spec: spec.clone(), devices: None });
        self.find_devices(spec);
        self.schedule();
    }

    pub fn remove(self: &Arc<Self>, spec: &Arc<JobSpec>) {
        lock(&self.gate).waiting.retain(|w| !Arc::ptr_eq(&w.spec, spec));
        journal::remove(spec);
        // a job that waited behind it may go now
        self.schedule();
    }

    /// Cancels every running job (quitting Choppy).
    pub fn cancel_all(&self) {
        for j in self.running() {
            if !j.is_finished() {
                j.cancel();
            }
        }
    }

    pub fn retry_failed(self: &Arc<Self>, job: &Arc<CopyJob>) {
        let policy = job.policy();
        let spec = JobSpec {
            op: job.spec.op,
            dest: job.spec.dest.clone(),
            verify: job.spec_verify(), // Spec.Verify: the copy window's quick toggle changes it
            policy: if policy == ConflictPolicy::Ask { ConflictPolicy::Ask } else { policy },
            origin: "Retry".into(),
            explicit_items: Some(
                lock(&job.failed_items).iter().map(|f| FileItem::new(f.src.clone(), f.rel.clone(), f.size())).collect(),
            ),
            sources: job.spec.sources.clone(),
            ..Default::default()
        };
        self.enqueue(spec);
    }

    /// Speed limit changes apply to the running copies at once.
    pub fn apply_live_settings(&self) {
        let mbps = Settings::current().speed_limit_mbps;
        for j in self.running() {
            if !j.is_finished() {
                j.set_speed_limit(mbps);
            }
        }
    }

    /// The devices of a new job are found on a thread of their own (a drive that answers slowly holds up nothing);
    /// until then the job counts as sharing with every other one.
    fn find_devices(self: &Arc<Self>, spec: Arc<JobSpec>) {
        if serial() {
            return;
        }
        let me = Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("devices".into()).spawn(move || {
            let d = Arc::new(Devices::of(&spec));
            let Some(m) = me.upgrade() else { return };
            match m.dispatch.clone() {
                Some(dispatch) => dispatch(Box::new(move || m.devices_found(&spec, d))),
                None => m.devices_found(&spec, d),
            }
        });
    }

    fn devices_found(self: &Arc<Self>, spec: &Arc<JobSpec>, d: Arc<Devices>) {
        {
            let mut g = lock(&self.gate);
            if let Some(w) = g.waiting.iter_mut().find(|w| Arc::ptr_eq(&w.spec, spec)) {
                w.devices = Some(d);
            } else if let Some(r) = g.running.iter_mut().find(|r| Arc::ptr_eq(&r.job.spec, spec)) {
                r.devices = Some(d);
            } else {
                return;
            }
        }
        self.schedule();
    }

    /// Starts every waiting job that may start now: nothing runs (the first in line goes at once), or it shares no
    /// device with a running job nor with a job waiting before it. Returns true when nothing is left to do.
    fn schedule(self: &Arc<Self>) -> bool {
        let mut started = Vec::new();
        let idle;
        {
            let mut g = lock(&self.gate);
            let mut i = 0;
            while i < g.waiting.len() {
                let w = &g.waiting[i];
                let go = (i == 0 && g.running.is_empty())
                    || (g.running.iter().all(|r| apart(&r.devices, &w.devices)) && g.waiting[..i].iter().all(|e| apart(&e.devices, &w.devices)));
                if go {
                    let w = g.waiting.remove(i);
                    let job = self.make_job(w.spec);
                    g.running.push(Running { job: job.clone(), devices: w.devices });
                    started.push(job);
                } else {
                    i += 1;
                }
            }
            idle = g.running.is_empty() && g.waiting.is_empty();
        }
        for job in started.iter() {
            if let Some(st) = &self.job_started {
                st(job);
            }
            job.start();
        }
        self.raise();
        idle
    }

    fn make_job(self: &Arc<Self>, spec: Arc<JobSpec>) -> Arc<CopyJob> {
        let mut job = CopyJob::new(spec);
        let me: Weak<JobManager> = Arc::downgrade(self);
        let m = me.clone();
        job.ask_conflict = Some(Box::new(move |j, info| {
            match m.upgrade().and_then(|m| m.ask.clone()) {
                Some(ask) => ask(j, info),
                None => Some(ConflictAnswer { choice: ConflictPolicy::Skip, apply_to_all: false, cancel_job: false }),
            }
        }));
        let m = me.clone();
        job.ask_low_space = Some(Box::new(move |j, need, free| match m.upgrade().and_then(|m| m.ask_low_space.clone()) {
            Some(ask) => ask(j, need, free),
            None => true,
        }));
        let m = me.clone();
        job.ask_elevate = Some(Box::new(move |j| m.upgrade().and_then(|m| m.ask_elevate.clone()).is_some_and(|ask| ask(j))));
        let job = Arc::new(job);
        let m = me.clone();
        job.on_phase_changed(Arc::new(move |_| {
            if let Some(m) = m.upgrade() {
                m.raise();
            }
        }));
        let m = me;
        job.on_finished(Arc::new(move |j| {
            if let Some(m) = m.upgrade() {
                m.on_finished(j);
            }
        }));
        job
    }

    fn on_finished(self: &Arc<Self>, job: &Arc<CopyJob>) {
        // canceled by the user or done = nothing to resume. A hard failure (destination gone) keeps its record.
        if job.phase() != JobPhase::Failed {
            journal::remove(&job.spec);
        }
        let d = self.dispatch.clone();
        crate::history::record(job, move || {
            if let Some(d) = d {
                d(Box::new(crate::app::history_changed));
            }
        });
        {
            let mut g = lock(&self.gate);
            g.finished.push(job.clone());
            g.last_finished = Some(job.clone());
            g.running.retain(|r| !Arc::ptr_eq(&r.job, job));
        }
        let me = self.clone();
        let next = move || {
            if me.schedule()
                && let Some(h) = &me.all_done
            {
                h(me.last_finished().as_ref());
            }
        };
        match &self.dispatch {
            Some(d) => d(Box::new(next)),
            None => next(),
        }
    }

    fn raise(&self) {
        let hs: Vec<Arc<dyn Fn() + Send + Sync>> = lock(&self.changed).clone();
        if hs.is_empty() {
            return;
        }
        let here = self.on_ui_thread.as_ref().is_some_and(|f| f()); // unknown = posted, as from any other thread
        match &self.dispatch {
            Some(d) if !here => d(Box::new(move || {
                for h in &hs {
                    h();
                }
            })),
            _ => {
                for h in &hs {
                    h();
                }
            }
        }
    }
}
