//! What a Size up scan found: every folder and file under the place scanned, kept compact (a folder ~100 bytes, a
//! file 40 bytes + its name) so a whole drive with millions of files fits. Folders know their own files and the
//! totals of everything below them; those totals grow while the scan runs.

use std::collections::HashMap;

use crate::wstr::WString;

pub const NONE: u32 = u32::MAX;

/// Folder flags.
pub const LISTED: u8 = 1;
/// Windows refused to list it (no access): its size is unknown.
pub const DENIED: u8 = 2;
/// A link to another place (a junction, a folder symlink, a mount point): not followed, counted as nothing.
pub const LINK: u8 = 4;
/// It couldn't be read for another reason.
pub const FAILED: u8 = 8;
/// Deleted from Size up: it stays in the tree with nothing in it until the next scan.
pub const GONE: u8 = 16;
/// "This PC": the drives scanned together (no folder of its own).
pub const VIRTUAL: u8 = 32;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Sums {
    pub bytes: u64,
    pub alloc: u64,
    pub files: u64,
    pub dirs: u64,
}

impl Sums {
    pub fn add(&mut self, o: &Sums) {
        self.bytes += o.bytes;
        self.alloc += o.alloc;
        self.files += o.files;
        self.dirs += o.dirs;
    }

    pub fn sub(&mut self, o: &Sums) {
        self.bytes = self.bytes.saturating_sub(o.bytes);
        self.alloc = self.alloc.saturating_sub(o.alloc);
        self.files = self.files.saturating_sub(o.files);
        self.dirs = self.dirs.saturating_sub(o.dirs);
    }
}

pub struct Dir {
    pub parent: u32,
    pub name: (u32, u16),
    /// its own files: Tree::files[start..start + count]
    pub files: (u32, u32),
    pub children: Vec<u32>,
    /// its own files; `dirs` = its direct subfolders
    pub own: Sums,
    /// everything below it, its own files included
    pub total: Sums,
    /// the newest last-write time of anything below it (FILETIME)
    pub newest: i64,
    pub flags: u8,
}

/// A file (40 bytes; its name in Tree::names).
#[derive(Clone, Copy)]
pub struct File {
    pub size: u64,
    pub alloc: u64,
    pub mtime: i64,
    pub name_at: u32,
    pub dir: u32,
    pub name_len: u16,
    pub ext: u16,
}

pub struct Tree {
    pub dirs: Vec<Dir>,
    pub files: Vec<File>,
    pub names: Vec<u16>,
    /// extension id -> ".mp4" (lowercase, without the dot; id 0 = no extension)
    pub exts: Vec<WString>,
    ext_ids: HashMap<u128, u16>,
    /// bumped by every change after the scan (a delete): what was worked out from the tree is redone
    pub generation: u64,
}

/// An extension as a number: 7 bits a character, up to 18 printable ASCII characters, lowercase (None = no
/// extension, or one Size up doesn't group).
pub fn ext_key(name: &[u16]) -> Option<u128> {
    let dot = name.iter().rposition(|&c| c == b'.' as u16)?;
    let ext = &name[dot + 1..];
    if ext.is_empty() || ext.len() > 18 || dot == 0 {
        return None;
    }
    let mut k: u128 = 0;
    for &c in ext {
        if !(0x21..0x7F).contains(&c) {
            return None;
        }
        k = (k << 7) | (c as u8).to_ascii_lowercase() as u128;
    }
    Some(k)
}

/// The extension back from its number (its characters are never 0, so the groups of 7 bits end it).
fn ext_text(mut k: u128) -> WString {
    let mut v = Vec::new();
    while k != 0 {
        v.push((k & 0x7F) as u16);
        k >>= 7;
    }
    v.reverse();
    WString::from_units(v)
}

impl Tree {
    /// One root folder (`name` = how it shows: "C:\", "D:\Photos"), or "This PC" for several drives.
    pub fn new(name: &WString, virtual_root: bool) -> Tree {
        let mut t = Tree {
            dirs: Vec::new(),
            files: Vec::new(),
            names: Vec::new(),
            exts: vec![WString::new()],
            ext_ids: HashMap::new(),
            generation: 0,
        };
        let n = t.add_name(name.units());
        t.dirs.push(Dir {
            parent: NONE,
            name: n,
            files: (0, 0),
            children: Vec::new(),
            own: Sums::default(),
            total: Sums::default(),
            newest: 0,
            flags: if virtual_root { VIRTUAL | LISTED } else { 0 },
        });
        t
    }

    pub fn add_name(&mut self, name: &[u16]) -> (u32, u16) {
        let at = self.names.len() as u32;
        let len = name.len().min(u16::MAX as usize);
        self.names.extend_from_slice(&name[..len]);
        (at, len as u16)
    }

    pub fn name(&self, n: (u32, u16)) -> &[u16] {
        &self.names[n.0 as usize..n.0 as usize + n.1 as usize]
    }

    pub fn dir_name(&self, d: u32) -> WString {
        WString::from_units(self.name(self.dirs[d as usize].name).to_vec())
    }

    pub fn file_name(&self, f: &File) -> WString {
        WString::from_units(self.names[f.name_at as usize..f.name_at as usize + f.name_len as usize].to_vec())
    }

    /// The extension id for this key (added the first time).
    pub fn ext_id(&mut self, key: Option<u128>) -> u16 {
        let Some(k) = key else { return 0 };
        if let Some(&id) = self.ext_ids.get(&k) {
            return id;
        }
        if self.exts.len() >= u16::MAX as usize {
            return 0;
        }
        let id = self.exts.len() as u16;
        self.exts.push(ext_text(k));
        self.ext_ids.insert(k, id);
        id
    }

    /// A folder's full path ("C:\Users\me"); "This PC" for the virtual root.
    pub fn path(&self, d: u32) -> WString {
        let mut parts: Vec<&[u16]> = Vec::new();
        let mut at = d;
        while at != NONE {
            let dir = &self.dirs[at as usize];
            if dir.flags & VIRTUAL != 0 && at != d {
                break;
            }
            parts.push(self.name(dir.name));
            at = dir.parent;
        }
        let mut out: Vec<u16> = Vec::new();
        for p in parts.iter().rev() {
            if !out.is_empty() && out.last() != Some(&(b'\\' as u16)) {
                out.push(b'\\' as u16);
            }
            out.extend_from_slice(p);
        }
        WString::from_units(out)
    }

    pub fn file_path(&self, f: &File) -> WString {
        crate::engine::paths::combine(&self.path(f.dir), &self.file_name(f))
    }

    /// `d` and everything above it.
    pub fn ancestors(&self, d: u32) -> impl Iterator<Item = u32> + '_ {
        let mut at = d;
        std::iter::from_fn(move || {
            if at == NONE {
                return None;
            }
            let r = at;
            at = self.dirs[at as usize].parent;
            Some(r)
        })
    }

    /// Every folder below `d` (and `d` itself), depth first.
    pub fn subtree(&self, d: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack = vec![d];
        while let Some(x) = stack.pop() {
            out.push(x);
            stack.extend(self.dirs[x as usize].children.iter().copied());
        }
        out
    }

    /// Takes a folder out of the totals (it was deleted): everything above it shrinks, it stays empty.
    pub fn remove_dir(&mut self, d: u32) {
        let gone = self.dirs[d as usize].total;
        let mut up = gone;
        up.dirs += 1; // the folder itself
        let parent = self.dirs[d as usize].parent;
        let mut at = parent;
        while at != NONE {
            self.dirs[at as usize].total.sub(&up);
            at = self.dirs[at as usize].parent;
        }
        if parent != NONE {
            let p = &mut self.dirs[parent as usize];
            p.children.retain(|&c| c != d);
            p.own.dirs = p.own.dirs.saturating_sub(1);
        }
        for x in self.subtree(d) {
            let dir = &mut self.dirs[x as usize];
            dir.flags |= GONE;
            dir.total = Sums::default();
            dir.own = Sums::default();
            dir.files = (dir.files.0, 0);
        }
        self.generation += 1;
    }

    /// Takes one file out (it was deleted).
    pub fn remove_file(&mut self, fi: usize) {
        let f = self.files[fi];
        if f.dir == NONE {
            return;
        }
        let s = Sums { bytes: f.size, alloc: f.alloc, files: 1, dirs: 0 };
        self.dirs[f.dir as usize].own.sub(&s);
        let mut at = f.dir;
        while at != NONE {
            self.dirs[at as usize].total.sub(&s);
            at = self.dirs[at as usize].parent;
        }
        self.files[fi].dir = NONE;
        self.files[fi].size = 0;
        self.files[fi].alloc = 0;
        self.generation += 1;
    }

    /// Puts a fresh scan of folder `d` (`sub`, scanned on its own) in place of what the tree had for it: what was below
    /// it is dropped, the new folders and files are added, and the folders above it follow the difference.
    pub fn graft(&mut self, d: u32, sub: &Tree) {
        let old = self.dirs[d as usize].total;
        for c in std::mem::take(&mut self.dirs[d as usize].children) {
            for x in self.subtree(c) {
                let dir = &mut self.dirs[x as usize];
                dir.flags |= GONE;
                dir.total = Sums::default();
                dir.own = Sums::default();
                dir.files = (dir.files.0, 0);
            }
        }
        let (start, count) = self.dirs[d as usize].files;
        for f in &mut self.files[start as usize..(start + count) as usize] {
            f.dir = NONE;
        }
        let base = self.dirs.len() as u32;
        let file_base = self.files.len() as u32;
        let map = |i: u32| if i == 0 { d } else if i == NONE { NONE } else { base + i - 1 };
        let mut ext_map = vec![0u16; sub.exts.len()];
        for (i, e) in sub.exts.iter().enumerate().skip(1) {
            let mut n: Vec<u16> = vec![b'x' as u16, b'.' as u16];
            n.extend_from_slice(e.units());
            ext_map[i] = self.ext_id(ext_key(&n));
        }
        for sd in sub.dirs.iter().skip(1) {
            let name = self.add_name(sub.name(sd.name));
            self.dirs.push(Dir {
                parent: map(sd.parent),
                name,
                files: (sd.files.0 + file_base, sd.files.1),
                children: sd.children.iter().map(|&c| map(c)).collect(),
                own: sd.own,
                total: sd.total,
                newest: sd.newest,
                flags: sd.flags,
            });
        }
        for f in &sub.files {
            let (at, len) = self.add_name(&sub.names[f.name_at as usize..f.name_at as usize + f.name_len as usize]);
            self.files.push(File { name_at: at, name_len: len, dir: map(f.dir), ext: ext_map[f.ext as usize], ..*f });
        }
        let r = &sub.dirs[0];
        let me = &mut self.dirs[d as usize];
        me.children = r.children.iter().map(|&c| map(c)).collect();
        me.files = (r.files.0 + file_base, r.files.1);
        me.own = r.own;
        me.total = r.total;
        me.newest = r.newest;
        me.flags = (me.flags & !(DENIED | FAILED)) | (r.flags & (DENIED | FAILED | LISTED));
        let new = me.total;
        let mut at = me.parent;
        while at != NONE {
            let t = &mut self.dirs[at as usize].total;
            t.sub(&old);
            t.add(&new);
            at = self.dirs[at as usize].parent;
        }
        self.generation += 1;
    }

    /// A folder's own files that are still there (indexes into `files`).
    pub fn files_of(&self, d: u32) -> impl Iterator<Item = usize> + '_ {
        let (start, count) = self.dirs[d as usize].files;
        (start as usize..(start + count) as usize).filter(|&i| self.files[i].dir != NONE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn extensions() {
        let k = ext_key(&w("Movie.MKV")).unwrap();
        assert_eq!(ext_text(k).to_string_lossy(), "mkv");
        assert_eq!(ext_key(&w("a.mkv")), Some(k));
        assert_eq!(ext_key(&w(".gitignore")), None, "a dot file has no extension");
        assert_eq!(ext_key(&w("README")), None);
        assert_eq!(ext_key(&w("x.")), None);
        assert_eq!(ext_key(&w("x.תמונה")), None, "not ASCII");
        assert_eq!(ext_text(ext_key(&w("x.crdownload")).unwrap()).to_string_lossy(), "crdownload");
        assert_eq!(ext_text(ext_key(&w("x.abcdefghijklmnopqr")).unwrap()).to_string_lossy(), "abcdefghijklmnopqr");
        assert_eq!(ext_key(&w("x.abcdefghijklmnopqrs")), None, "19 characters");
        let mut t = Tree::new(&WString::from(r"C:\"), false);
        let a = t.ext_id(ext_key(&w("a.mp4")));
        assert_eq!(t.ext_id(ext_key(&w("b.MP4"))), a);
        assert_ne!(t.ext_id(ext_key(&w("c.mp3"))), a);
        assert_eq!(t.ext_id(None), 0);
    }

    #[test]
    fn paths_and_removal() {
        let mut t = Tree::new(&WString::from(r"C:\"), false);
        let n = t.add_name(&w("Users"));
        t.dirs.push(Dir { parent: 0, name: n, files: (0, 1), children: vec![], own: Sums::default(), total: Sums::default(), newest: 0, flags: LISTED });
        t.dirs[0].children.push(1);
        t.dirs[0].own.dirs = 1;
        let fname = t.add_name(&w("a.bin"));
        t.files.push(File { size: 100, alloc: 4096, mtime: 0, name_at: fname.0, dir: 1, name_len: fname.1, ext: 0 });
        t.dirs[1].own = Sums { bytes: 100, alloc: 4096, files: 1, dirs: 0 };
        t.dirs[1].total = t.dirs[1].own;
        t.dirs[0].total = Sums { bytes: 100, alloc: 4096, files: 1, dirs: 1 };
        assert_eq!(t.path(1).to_string_lossy(), r"C:\Users");
        assert_eq!(t.file_path(&t.files[0]).to_string_lossy(), r"C:\Users\a.bin");
        t.remove_file(0);
        assert_eq!(t.dirs[0].total, Sums { bytes: 0, alloc: 0, files: 0, dirs: 1 });
        t.remove_dir(1);
        assert_eq!(t.dirs[0].total, Sums::default());
        assert!(t.dirs[0].children.is_empty());
        assert_eq!(t.dirs[1].flags & GONE, GONE);
    }

    /// A folder scanned again on its own replaces what the tree had for it.
    #[test]
    fn graft_replaces_a_folder() {
        let root = std::env::temp_dir().join(format!("choppy-graft-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("keep")).unwrap();
        std::fs::create_dir_all(root.join("big").join("inner")).unwrap();
        std::fs::write(root.join("keep").join("k.txt"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("big").join("a.mp4"), vec![0u8; 1000]).unwrap();
        std::fs::write(root.join("big").join("inner").join("b.mp4"), vec![0u8; 500]).unwrap();
        let scan = |p: &std::path::Path| {
            let s = crate::sizeup::scan::Scan::start(&[WString::from_os(p.as_os_str())], 4);
            s.wait();
            std::mem::replace(&mut *crate::sizeup::scan::lock(&s.tree), Tree::new(&WString::new(), false))
        };
        let mut t = scan(&root);
        assert_eq!((t.dirs[0].total.bytes, t.dirs[0].total.files, t.dirs[0].total.dirs), (1510, 3, 3));
        let big = t.dirs[0].children.iter().copied().find(|&c| t.dir_name(c).to_string_lossy() == "big").unwrap();
        // half of it goes, something new comes
        std::fs::remove_dir_all(root.join("big").join("inner")).unwrap();
        std::fs::write(root.join("big").join("new.zip"), vec![0u8; 7]).unwrap();
        let sub = scan(&root.join("big"));
        t.graft(big, &sub);
        assert_eq!((t.dirs[0].total.bytes, t.dirs[0].total.files, t.dirs[0].total.dirs), (1017, 3, 2));
        assert_eq!(t.dirs[big as usize].total.bytes, 1007);
        assert!(t.dirs[big as usize].children.is_empty());
        let names: Vec<String> = t.files_of(big).map(|i| t.file_name(&t.files[i]).to_string_lossy()).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"new.zip".to_string()));
        let zip = t.files_of(big).find(|&i| t.file_name(&t.files[i]).to_string_lossy() == "new.zip").unwrap();
        assert_eq!(t.exts[t.files[zip].ext as usize].to_string_lossy(), "zip");
        assert_eq!(t.file_path(&t.files[zip]).to_string_lossy(), root.join("big").join("new.zip").to_string_lossy());
        let _ = std::fs::remove_dir_all(&root);
    }
}
