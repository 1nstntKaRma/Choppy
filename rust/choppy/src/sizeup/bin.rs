//! Undo for a delete to the Recycle Bin: what Chopping Trees moved there is found again and put back where it was.
//! Windows keeps each item in <drive>\$Recycle.Bin\<the user's SID>\ as "$R<id><ext>", with "$I<id><ext>" beside it
//! saying where it came from and when it went (version 2: version, size, the time it was deleted, the path's length
//! in characters, the path; version 1: the path in 520 bytes after the time). Putting it back is what Explorer's
//! Restore does: the item is moved back by name, its "$I" goes, and Explorer is told.

use std::path::Path;

use crate::sizeup::force;
use crate::sys;
use crate::wstr::WString;

/// An item moved to the Recycle Bin from Chopping Trees.
#[derive(Clone, Debug, PartialEq)]
pub struct Binned {
    /// where it was ("C:\x\old")
    pub path: String,
    /// it, in the Recycle Bin ("C:\$Recycle.Bin\S-1-5-21-...\$RAB12CD")
    pub item: String,
    /// its "$I" file beside it
    pub info: String,
    pub dir: bool,
}

/// What a "$I" file says: where the item was, and when it went (FILETIME).
pub fn parse_info(b: &[u8]) -> Option<(String, i64)> {
    let i64_at = |at: usize| b.get(at..at + 8).map(|s| i64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]));
    let deleted = i64_at(16)?;
    let raw = match i64_at(0)? {
        1 => b.get(24..24 + 520)?,
        2 => {
            let n = b.get(24..28).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize)?;
            b.get(28..28 + n.checked_mul(2)?)?
        }
        _ => return None,
    };
    let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&c| c != 0).collect();
    let path = String::from_utf16(&units).ok()?;
    (!path.is_empty()).then_some((path, deleted))
}

/// The same path, told apart from others as Windows does (case, \\?\, a backslash at the end).
fn same_path(a: &str, b: &str) -> bool {
    let k = |p: &str| p.strip_prefix(r"\\?\").unwrap_or(p).trim_end_matches('\\').to_lowercase();
    k(a) == k(b)
}

/// Finds `path` in the Recycle Bin, put there at `since` (FILETIME, taken just before) or later: the newest one with
/// that path. None: it isn't there (Windows deleted it for good: too big, a network drive...).
pub fn find(path: &str, dir: bool, since: i64) -> Option<Binned> {
    // from its folder: it is gone itself
    let parent = Path::new(path).parent()?.to_string_lossy().to_string();
    let root = sys::volume_root(&WString::from(parent.as_str()))?.to_string_lossy();
    let bin = format!(r"{root}$Recycle.Bin\{}", sys::user_sid()?);
    // a few seconds' leeway: the "$I" file is stamped from the same clock, at the moment the item went
    let from = since - 5 * 10_000_000;
    let mut best: Option<(i64, String)> = None;
    for e in std::fs::read_dir(force::long_path(&bin)).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with("$I") {
            continue;
        }
        let Ok(bytes) = std::fs::read(e.path()) else { continue };
        let Some((was, when)) = parse_info(&bytes) else { continue };
        if when >= from && same_path(&was, path) && best.as_ref().is_none_or(|(t, _)| when > *t) {
            best = Some((when, name));
        }
    }
    let (_, name) = best?;
    Some(Binned { path: path.to_string(), item: format!(r"{bin}\$R{}", &name[2..]), info: format!(r"{bin}\{name}"), dir })
}

/// Puts it back where it was. Err: why not, in words.
pub fn restore(b: &Binned) -> Result<(), String> {
    let name = b.path.rsplit('\\').next().unwrap_or(&b.path).to_string();
    if !force::exists(&b.item) {
        return Err(format!("{name} isn't in the Recycle Bin any more."));
    }
    if force::exists(&b.path) {
        return Err(format!("Something named {name} is there again."));
    }
    // its folder, if that went meanwhile (as Explorer's Restore does)
    if let Some(parent) = Path::new(&b.path).parent() {
        let _ = std::fs::create_dir_all(force::long_path(&parent.to_string_lossy()));
    }
    // never over anything that came meanwhile (no "replace")
    let (from, to) = (WString::from(force::long_path(&b.item)), WString::from(force::long_path(&b.path)));
    if let Err(code) = sys::move_file_ex(&from, &to, 0) {
        return Err(format!("{name} couldn't be put back: {}", sys::win32_message(code)));
    }
    let _ = std::fs::remove_file(force::long_path(&b.info));
    // Explorer: it is back, and the Recycle Bin has one item less
    sys::notify_restored(&WString::from(b.path.as_str()), &WString::from(b.item.as_str()), b.dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(version: i64, path: &str, when: i64) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&version.to_le_bytes());
        b.extend_from_slice(&1234i64.to_le_bytes());
        b.extend_from_slice(&when.to_le_bytes());
        let w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        if version == 2 {
            b.extend_from_slice(&(w.len() as u32).to_le_bytes());
        }
        for u in &w {
            b.extend_from_slice(&u.to_le_bytes());
        }
        if version == 1 {
            b.resize(24 + 520, 0);
        }
        b
    }

    #[test]
    fn info_files() {
        assert_eq!(parse_info(&info(2, r"C:\x\old folder", 77)), Some((r"C:\x\old folder".to_string(), 77)));
        assert_eq!(parse_info(&info(1, r"D:\a.txt", 5)), Some((r"D:\a.txt".to_string(), 5)));
        assert_eq!(parse_info(&info(3, r"C:\x", 1)), None);
        assert_eq!(parse_info(&info(2, r"C:\x", 1)[..30]), None, "cut short");
        assert!(same_path(r"\\?\C:\Users\A\", r"c:\users\a") && !same_path(r"C:\a", r"C:\ab"));
        assert_eq!(sys::volume_root(&WString::from(r"C:\Windows")).map(|w| w.to_string_lossy()).as_deref(), Some(r"C:\"));
    }

    /// The whole way: a folder and a junction go to the Recycle Bin as Chopping Trees sends them, are found there and
    /// come back as they were (the junction still a junction, what it leads to untouched).
    #[test]
    fn to_the_recycle_bin_and_back() {
        let root = std::env::temp_dir().join(format!("choppy-bin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("gone").join("sub")).unwrap();
        std::fs::write(root.join("gone").join("sub").join("a.txt"), b"back").unwrap();
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::write(root.join("target").join("keep.txt"), b"keep").unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", &root.join("link").display().to_string(), &root.join("target").display().to_string()])
            .output()
            .is_ok_and(|o| o.status.success());
        let mut items = vec![root.join("gone").to_string_lossy().to_string()];
        if made {
            items.push(root.join("link").to_string_lossy().to_string());
        }
        for p in &items {
            let since = sys::now_file_time();
            sys::recycle(0, &[WString::from(p.as_str())]).unwrap();
            assert!(!force::exists(p), "{p} went to the Recycle Bin");
            let b = find(p, true, since).expect("found in the Recycle Bin");
            assert!(force::exists(&b.item) && force::exists(&b.info));
            restore(&b).unwrap();
            assert!(force::exists(p) && !force::exists(&b.item) && !force::exists(&b.info));
            assert_eq!(restore(&b), Err(format!("{} isn't in the Recycle Bin any more.", p.rsplit('\\').next().unwrap())));
        }
        assert_eq!(std::fs::read(root.join("gone").join("sub").join("a.txt")).unwrap(), b"back");
        if made {
            assert!(sys::force::link_info(&root.join("link").to_string_lossy()).is_some(), "still a junction");
        }
        assert_eq!(std::fs::read(root.join("target").join("keep.txt")).unwrap(), b"keep");
        let _ = std::fs::remove_dir(root.join("link"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
