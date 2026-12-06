//! `--install` (2.06): the install a package manager runs - winget extracts the release zip and starts its
//! bin\Choppy.exe --install. It runs the zip's own build.ps1 -NoBuild -Shell Update: the same install as "Activate
//! Choppy.cmd" and Choppy's own updates, with no window and no question (a first install turns Default file manager
//! on, an update keeps the user's choices; started elevated, build.ps1 still installs for the signed-in user).
//! Exit code: build.ps1's (0 = installed, 1 = it failed: %TEMP%\Choppy-setup.log says why).
#![deny(unsafe_code)]

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn install() -> i32 {
    let Some(script) = std::env::current_exe().ok().as_deref().and_then(script_for) else {
        eprintln!("--install: build.ps1 isn't beside the bin folder - run it from the release zip");
        return 1;
    };
    let status = Command::new(windows_powershell())
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .args(["-NoBuild", "-Shell", "Update"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    match status {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => {
            eprintln!("--install: PowerShell didn't start ({e})");
            1
        }
    }
}

/// <zip>\build.ps1 for <zip>\bin\Choppy.exe; None when it isn't there.
fn script_for(exe: &Path) -> Option<PathBuf> {
    let p = exe.parent()?.parent()?.join("build.ps1");
    p.is_file().then_some(p)
}

/// Windows PowerShell itself (never a powershell.exe that happens to be first on PATH).
fn windows_powershell() -> PathBuf {
    let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_zips_script() {
        let dir = std::env::temp_dir().join(format!("choppy-install-test-{}", std::process::id()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("Choppy.exe");
        assert_eq!(script_for(&exe), None, "no build.ps1 yet");
        std::fs::write(dir.join("build.ps1"), "").unwrap();
        assert_eq!(script_for(&exe), Some(dir.join("build.ps1")));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(windows_powershell().ends_with(r"WindowsPowerShell\v1.0\powershell.exe"));
    }
}
