//! The command line (Cli.cs), split by command: --usb + --plan-dump (step 1), --cli + --selftest (step 2; step 1's
//! checks are in already), --benchcopy (step 3: the C# Benchmark's child), --benchmark + --shellcopy (step 4),
//! --where (step 5); --install (2.06: the install winget runs).
//! Exit code: 0 = all done, 2 = some files failed/skipped (self-test: a check failed), 3 = canceled, 1 = error.
#![deny(unsafe_code)]

mod bench_checks;
mod bench_cli;
mod bench_copy;
mod diag;
mod install;
mod job;
mod plan_dump;
mod sizeup_scan;
pub mod selftest;
mod usb;
mod where_;

use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::wstr::WString;

pub fn run(args: &[WString]) -> i32 {
    let r = catch_unwind(AssertUnwindSafe(|| {
        let first = args.first().map(|a| a.to_string_lossy()).unwrap_or_default();
        match first.as_str() {
            "--selftest" => selftest::self_test(args.get(1)),
            "--cli" => job::run(args),
            "--usb" => usb::usb(args.get(1)),
            "--plan-dump" => plan_dump::plan_dump(args),
            "--benchcopy" => bench_copy::child(args.get(1)), // step 3: the C# Benchmark's child (Bench/EngineChild.cs)
            "--benchmark" => bench_cli::bench_cli(args),
            "--shellcopy" if args.len() >= 2 => crate::bench::shell_copy::child(&args[1].to_string_lossy()),
            "--where" => where_::where_(args.get(1)),
            "--diag" => diag::diag(args),
            "--install" => install::install(),
            "--sizeup-scan" => sizeup_scan::sizeup_scan(args),
            "--force-delete" => crate::sizeup::force::cli(args),
            "--sizeup-table" => crate::sizeup::table::cli(args),
            _ => {
                eprintln!("not ported yet: {first}");
                1
            }
        }
    }));
    match r {
        Ok(code) => code,
        Err(e) => {
            // as the C# catch: the error goes to %TEMP%\choppy-cli-error.txt
            let text = e
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "panic".into());
            let _ = std::fs::write(std::env::temp_dir().join("choppy-cli-error.txt"), text);
            1
        }
    }
}

/// File.WriteAllText(path, text) (UTF-8 without a byte order mark), or with Encoding.UTF8 (with one).
fn write_all_text(path: &WString, text: &str, bom: bool) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(text.len() + 3);
    if bom {
        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    bytes.extend_from_slice(text.as_bytes());
    std::fs::write(path.to_os(), bytes)
}

/// StringBuilder.AppendLine: the line and "\r\n".
fn append_line(sb: &mut String, line: &str) {
    sb.push_str(line);
    sb.push_str("\r\n");
}

/// The drive roots in use, "A:\" to "Z:\" (DriveInfo.GetDrives).
pub fn drive_roots() -> Vec<WString> {
    let mask = crate::sys::get_logical_drives();
    (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| WString::from(format!("{}:\\", (b'A' + i) as char))).collect()
}
