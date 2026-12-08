//! `--sizeup-scan <folder or drive>... [--threads n] [--twice] [--list] [--mft] [--out file]` (2.07): scans as the
//! Size up window does and prints how long it took, what it found and the biggest folders at the top - for timing
//! the scanner. `--list` lists whole drives folder by folder even when they could be read from their tables; `--mft`
//! reads each drive's table right here (administrator only); `--out` writes the report to a file (a Choppy started
//! as administrator has no console to print to).
#![deny(unsafe_code)]

use std::fmt::Write as _;
use std::time::Instant;

use crate::sizeup::mft;
use crate::sizeup::scan::{self, Scan, lock};
use crate::sizeup::tree::Tree;
use crate::ui::format;
use crate::wstr::WString;

fn report(out: &mut String, run: usize, t: &Tree, secs: f64, how: &str, unread: u64) {
    let root = &t.dirs[0];
    let _ = writeln!(out, "run {}: {} in {:.3} s {}", run + 1, t.path(0).to_string_lossy(), secs, how);
    let _ = writeln!(
        out,
        "  {} files, {} folders, {} ({} on the disk), {} folders not read, {} names, {} extensions",
        format::count(root.total.files as i64),
        format::count(root.total.dirs as i64),
        format::size(root.total.bytes as i64),
        format::size(root.total.alloc as i64),
        unread,
        format::count(t.names.len() as i64),
        t.exts.len()
    );
    let _ = writeln!(out, "  exact: {} files {} folders {} bytes {} on disk", root.total.files, root.total.dirs, root.total.bytes, root.total.alloc);
    let mut kids: Vec<u32> = root.children.clone();
    kids.sort_by_key(|&k| std::cmp::Reverse(t.dirs[k as usize].total.bytes));
    for k in kids.iter().take(8) {
        let d = &t.dirs[*k as usize];
        let _ = writeln!(out, "  {:>10}  {:>9} files  {}", format::size(d.total.bytes as i64), d.total.files, t.dir_name(*k).to_string_lossy());
    }
}

pub fn sizeup_scan(args: &[WString]) -> i32 {
    let mut roots = Vec::new();
    let mut threads = 0usize;
    let mut runs = 1;
    let mut direct = false;
    let mut to: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        let a = args[i].to_string_lossy();
        if (a == "--threads" || a == "--out") && i + 1 < args.len() {
            let v = args[i + 1].to_string_lossy();
            if a == "--out" {
                to = Some(v);
            } else {
                threads = v.parse().unwrap_or(0);
            }
            i += 2;
            continue;
        }
        match a.as_str() {
            "--twice" => runs = 2,
            "--mft" => direct = true,
            "--list" => crate::sys::set_env_var("CHOPPY_SIZEUP_TABLE", "0"),
            _ => roots.push(args[i].clone()),
        }
        i += 1;
    }
    if roots.is_empty() {
        eprintln!("--sizeup-scan <folder or drive>... [--threads n] [--twice] [--mft] [--out file]");
        return 1;
    }
    let mut out = String::new();
    for run in 0..runs {
        if direct {
            for r in &roots {
                let letter = r.to_string_lossy().chars().next().unwrap_or('C');
                let slow = crate::engine::volume_probe::probe(&crate::engine::paths::to_long(r)).is_slow_seek();
                let p = mft::Progress::default();
                let t0 = Instant::now();
                match mft::read_drive(letter, r, slow, None, &p) {
                    Ok(t) => {
                        let how = format!(
                            "from its table ({} MB read, {} ms + tree {} ms)",
                            p.read.load(std::sync::atomic::Ordering::Relaxed) >> 20,
                            p.read_ms.load(std::sync::atomic::Ordering::Relaxed),
                            p.build_ms.load(std::sync::atomic::Ordering::Relaxed)
                        );
                        report(&mut out, run, &t, t0.elapsed().as_secs_f64(), &how, 0)
                    }
                    Err(e) => {
                        let _ = writeln!(out, "run {}: {} - {}", run + 1, r.to_string_lossy(), e);
                    }
                }
            }
            continue;
        }
        let n = if threads > 0 { threads } else { scan::threads_for(&roots[0]) };
        let s = Scan::start(&roots, n);
        s.wait();
        let t = lock(&s.tree);
        let how = match s.table_places() {
            0 => format!("with {} threads", s.threads()),
            n => format!("with {} threads, {n} of {} from the drive's table", s.threads(), s.roots.len()),
        };
        report(&mut out, run, &t, s.elapsed().as_secs_f64(), &how, s.unread());
    }
    match to {
        Some(f) => {
            let _ = std::fs::write(f, out);
        }
        None => print!("{out}"),
    }
    0
}
