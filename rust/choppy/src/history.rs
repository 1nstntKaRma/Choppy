//! Copy history (Settings > History): one small record per finished copy in <data>\History, the newest 100 kept.
//! A record is written on a thread of its own after the copy has ended, so no copy ever waits for it; a record that
//! can't be read is left out of the list.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;

use crate::engine::copy_job::CopyJob;
use crate::engine::model::{ConflictPolicy, FileItem, JobPhase, JobSpec, OpKind};
use crate::engine::settings::app_paths;
use crate::wstr::WString;

/// How many copies the history keeps (the oldest goes first).
const KEEP: usize = 100;
/// A record names at most this many failed files (Retry copies those again).
const MAX_FAILED: usize = 100_000;

pub fn dir() -> PathBuf {
    app_paths::data_dir().join("History")
}

/// One copy as the history shows it (the failed files themselves are read only for a Retry).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub file: PathBuf,
    pub op: OpKind,
    pub dest: WString,
    pub sources: Vec<WString>,
    /// files the copy was given one by one (a Retry: "Copy 3 files again")
    pub given: i32,
    /// FILETIME (UTC)
    pub finished: i64,
    pub seconds: f64,
    pub phase: String,
    pub files: i32,
    pub total_files: i32,
    pub bytes: i64,
    pub skipped: i32,
    pub failed: i32,
    pub verify: bool,
    pub policy: ConflictPolicy,
}

impl Entry {
    pub fn done(&self) -> bool {
        self.phase == JobPhase::Done.name()
    }
    pub fn canceled(&self) -> bool {
        self.phase == JobPhase::Canceled.name()
    }
}

/// Keeps a finished copy in the history (in the background); `written` runs once it is on the disk.
pub fn record(job: &Arc<CopyJob>, written: impl FnOnce() + Send + 'static) {
    let s = &job.spec;
    if s.elevated {
        return; // an administrator copy's part: the user's own copy has it
    }
    let e = Entry {
        file: PathBuf::new(),
        op: s.op,
        dest: s.dest.clone(),
        sources: s.sources.clone(),
        given: s.explicit_items.as_ref().map_or(0, |v| v.len() as i32),
        finished: job.finished_at(),
        seconds: job.clock.elapsed().as_secs_f64(),
        phase: job.phase().name().into(),
        files: job.done_files.load(SeqCst),
        total_files: job.total_files.load(SeqCst),
        bytes: job.copied_bytes.load(SeqCst),
        skipped: job.skipped_files.load(SeqCst),
        failed: job.failed_files.load(SeqCst),
        verify: job.spec_verify(),
        policy: job.policy(),
    };
    let failed: Vec<(WString, WString, i64)> = crate::engine::lock(&job.failed_items).iter().take(MAX_FAILED).map(|f| (f.src.clone(), f.rel.clone(), f.size())).collect();
    let name = format!("{:020}-{}.txt", e.finished.max(0), s.id);
    let _ = std::thread::Builder::new().name("history".into()).spawn(move || {
        let d = dir();
        if std::fs::create_dir_all(&d).is_ok() {
            let _ = std::fs::write(d.join(name), text(&e, &failed));
            prune(&d);
        }
        written();
    });
}

fn text(e: &Entry, failed: &[(WString, WString, i64)]) -> String {
    let mut sb = String::new();
    let mut line = |l: String| {
        sb.push_str(&l);
        sb.push_str("\r\n");
    };
    line(format!("op={}", e.op.name()));
    line(format!("dest={}", e.dest));
    for s in &e.sources {
        line(format!("src={s}"));
    }
    if e.given > 0 {
        line(format!("given={}", e.given));
    }
    line(format!("finished={}", e.finished));
    line(format!("seconds={:.1}", e.seconds));
    line(format!("phase={}", e.phase));
    line(format!("files={}", e.files));
    line(format!("total={}", e.total_files));
    line(format!("bytes={}", e.bytes));
    line(format!("skipped={}", e.skipped));
    line(format!("failed={}", e.failed));
    line(format!("verify={}", if e.verify { 1 } else { 0 }));
    line(format!("policy={}", e.policy.name()));
    for (src, rel, size) in failed {
        line(format!("fail={src}\t{rel}\t{size}"));
    }
    sb
}

/// The records, oldest name first (the name starts with the time it ended).
fn files(d: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(d)
        .map(|r| r.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("txt"))).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn prune(d: &Path) {
    let all = files(d);
    if all.len() > KEEP {
        for f in &all[..all.len() - KEEP] {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// The history, newest first.
pub fn load() -> Vec<Entry> {
    files(&dir()).into_iter().rev().filter_map(|f| read(&f, false).map(|(e, _)| e)).collect()
}

/// A record (with its failed files when `fails`); None when it can't be read or holds no copy.
fn read(f: &Path, fails: bool) -> Option<(Entry, Vec<FileItem>)> {
    let fh = std::fs::File::open(f).ok()?;
    let mut e = Entry { file: f.to_path_buf(), ..Default::default() };
    let mut items = Vec::new();
    for line in std::io::BufReader::new(fh).lines() {
        let line = line.ok()?;
        let Some((k, v)) = line.split_once('=') else { continue };
        match k {
            "op" => e.op = if v == "Move" { OpKind::Move } else { OpKind::Copy },
            "dest" => e.dest = WString::from(v),
            "src" => e.sources.push(WString::from(v)),
            "given" => e.given = v.parse().unwrap_or(0),
            "finished" => e.finished = v.parse().unwrap_or(0),
            "seconds" => e.seconds = v.parse().unwrap_or(0.0),
            "phase" => e.phase = v.to_string(),
            "files" => e.files = v.parse().unwrap_or(0),
            "total" => e.total_files = v.parse().unwrap_or(0),
            "bytes" => e.bytes = v.parse().unwrap_or(0),
            "skipped" => e.skipped = v.parse().unwrap_or(0),
            "failed" => e.failed = v.parse().unwrap_or(0),
            "verify" => e.verify = v == "1",
            "policy" => e.policy = ConflictPolicy::parse(v).unwrap_or_default(),
            "fail" => {
                if !fails {
                    break; // the failed files come last
                }
                let mut p = v.split('\t');
                if let (Some(src), Some(rel)) = (p.next(), p.next())
                    && !src.is_empty()
                    && !rel.is_empty()
                {
                    let size = p.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                    items.push(FileItem::new(WString::from(src), WString::from(rel), size));
                }
            }
            _ => {}
        }
    }
    (!e.dest.is_empty()).then_some((e, items))
}

/// The failed files of a copy in the history, copied again (as the copy window's "Retry failed" does).
pub fn retry_spec(e: &Entry) -> Option<JobSpec> {
    let (e, items) = read(&e.file, true)?;
    if items.is_empty() {
        return None;
    }
    Some(JobSpec {
        op: e.op,
        dest: e.dest,
        verify: e.verify,
        policy: e.policy,
        origin: "Retry".into(),
        explicit_items: Some(items),
        sources: e.sources,
        ..Default::default()
    })
}

/// Forgets every copy.
pub fn clear() {
    for f in files(&dir()) {
        let _ = std::fs::remove_file(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_read_back() {
        let d = std::env::temp_dir().join(format!("choppy-history-test-{}", crate::engine::model::new_id()));
        std::fs::create_dir_all(&d).unwrap();
        let e = Entry {
            op: OpKind::Move,
            dest: WString::from(r"X:\backup"),
            sources: vec![WString::from(r"D:\photos"), WString::from(r"D:\תמונות\a.jpg")],
            finished: 134_000_000_000_000_000,
            seconds: 12.5,
            phase: "Done".into(),
            files: 10,
            total_files: 12,
            bytes: 1_234_567,
            skipped: 0,
            failed: 2,
            verify: true,
            policy: ConflictPolicy::KeepBoth,
            ..Default::default()
        };
        let fails = vec![
            (WString::from(r"D:\photos\x.jpg"), WString::from(r"photos\x.jpg"), 5),
            (WString::from(r"D:\photos\y.jpg"), WString::from(r"photos\y.jpg"), 7),
        ];
        let f = d.join("00000000000000000001-a.txt");
        std::fs::write(&f, text(&e, &fails)).unwrap();
        let (back, items) = read(&f, true).unwrap();
        assert_eq!(back, Entry { file: f.clone(), ..e.clone() });
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].src, fails[1].0);
        assert_eq!(items[1].rel, fails[1].1);
        assert_eq!(items[1].size(), 7);
        let spec = retry_spec(&back).unwrap();
        assert_eq!((spec.op, spec.policy, spec.verify, spec.origin.as_str()), (OpKind::Move, ConflictPolicy::KeepBoth, true, "Retry"));
        assert_eq!(spec.explicit_items.as_ref().map(|v| v.len()), Some(2));
        // the newest 100 stay
        for i in 2..=105 {
            std::fs::write(d.join(format!("{i:020}-b.txt")), text(&e, &[])).unwrap();
        }
        prune(&d);
        let left = files(&d);
        assert_eq!(left.len(), KEEP);
        assert!(left[0].ends_with(format!("{:020}-b.txt", 6)));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
