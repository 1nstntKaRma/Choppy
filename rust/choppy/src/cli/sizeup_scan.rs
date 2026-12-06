//! `--sizeup-scan <folder or drive>... [--threads n] [--twice]` (2.07): scans as the Size up window does and prints
//! how long it took, what it found and the biggest folders at the top - for timing the scanner.
#![deny(unsafe_code)]

use crate::sizeup::scan::{self, Scan, lock};
use crate::ui::format;
use crate::wstr::WString;

pub fn sizeup_scan(args: &[WString]) -> i32 {
    let mut roots = Vec::new();
    let mut threads = 0usize;
    let mut runs = 1;
    let mut i = 1;
    while i < args.len() {
        let a = args[i].to_string_lossy();
        if a == "--threads" && i + 1 < args.len() {
            threads = args[i + 1].to_string_lossy().parse().unwrap_or(0);
            i += 2;
            continue;
        }
        if a == "--twice" {
            runs = 2;
        } else {
            roots.push(args[i].clone());
        }
        i += 1;
    }
    if roots.is_empty() {
        eprintln!("--sizeup-scan <folder or drive>... [--threads n] [--twice]");
        return 1;
    }
    if threads == 0 {
        threads = scan::threads_for(&roots[0]);
    }
    for run in 0..runs {
        let s = Scan::start(&roots, threads);
        s.wait();
        let t = lock(&s.tree);
        let root = &t.dirs[0];
        println!(
            "run {}: {} in {:.3} s with {} threads",
            run + 1,
            t.path(0).to_string_lossy(),
            s.elapsed().as_secs_f64(),
            s.threads
        );
        println!(
            "  {} files, {} folders, {} ({} on the disk), {} folders not read, {} names, {} extensions",
            format::count(root.total.files as i64),
            format::count(root.total.dirs as i64),
            format::size(root.total.bytes as i64),
            format::size(root.total.alloc as i64),
            s.unread.load(std::sync::atomic::Ordering::SeqCst),
            format::count(t.names.len() as i64),
            t.exts.len()
        );
        let mut kids: Vec<u32> = root.children.clone();
        kids.sort_by_key(|&k| std::cmp::Reverse(t.dirs[k as usize].total.bytes));
        for k in kids.iter().take(8) {
            let d = &t.dirs[*k as usize];
            println!("  {:>10}  {}", format::size(d.total.bytes as i64), t.dir_name(*k).to_string_lossy());
        }
    }
    0
}
