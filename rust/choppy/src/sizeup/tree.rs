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
/// "My Computer": the drives scanned together (no folder of its own).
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

/// Where a tree stood (Tree::mark): its arrays' lengths, its generation and its extensions.
pub struct Mark {
    at: (usize, usize, usize, usize, u64),
    ext_ids: HashMap<u128, u16>,
}

/// A graft made ready away from the tree (Tree::prepare_graft), for Tree::apply_graft.
pub struct Graft {
    d: u32,
    at: (usize, usize, usize, usize, u64),
    dirs: Vec<Dir>,
    files: Vec<File>,
    names: Vec<u16>,
    new_exts: Vec<u128>,
    root: Dir,
}

/// The arrays a graft replaced (Tree::apply_graft): dropped once the tree's lock is let go.
pub type Spent = (Vec<Dir>, Vec<File>, Vec<u16>);

/// What remove_dir / remove_file took out of the tree, kept so Tree::put_back can put it back (an undo).
#[derive(Clone)]
pub enum Removed {
    /// the folder, and each folder of its branch as it was: (folder, own, total, files, flags)
    Dir { d: u32, was: Vec<(u32, Sums, Sums, (u32, u32), u8)> },
    File { fi: usize, file: File },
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
    /// One root folder (`name` = how it shows: "C:\", "D:\Photos"), or "My Computer" for several drives.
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

    /// A folder's full path ("C:\Users\me"); "My Computer" for the virtual root.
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

    /// Folder `d` and everything below it, as a tree of its own (named by `d`'s path).
    pub fn extract(&self, d: u32) -> Tree {
        let mut t = Tree::new(&self.path(d), false);
        let order = self.subtree(d);
        let mut map: HashMap<u32, u32> = HashMap::with_capacity(order.len());
        map.insert(d, 0);
        let r = &self.dirs[d as usize];
        t.dirs[0].own = r.own;
        t.dirs[0].total = r.total;
        t.dirs[0].newest = r.newest;
        t.dirs[0].flags = r.flags & !VIRTUAL;
        for &x in &order[1..] {
            let s = &self.dirs[x as usize];
            let id = t.dirs.len() as u32;
            let parent = map[&s.parent];
            map.insert(x, id);
            let name = t.add_name(self.name(s.name));
            t.dirs.push(Dir { parent, name, files: (0, 0), children: Vec::new(), own: s.own, total: s.total, newest: s.newest, flags: s.flags });
            t.dirs[parent as usize].children.push(id);
        }
        let mut ext_map: HashMap<u16, u16> = HashMap::new();
        for &x in &order {
            let first = t.files.len() as u32;
            for fi in self.files_of(x) {
                let f = &self.files[fi];
                let ext = *ext_map.entry(f.ext).or_insert_with(|| {
                    let mut n: Vec<u16> = vec![b'x' as u16, b'.' as u16];
                    n.extend_from_slice(self.exts[f.ext as usize].units());
                    t.ext_id(if f.ext == 0 { None } else { ext_key(&n) })
                });
                let (at, len) = t.add_name(&self.names[f.name_at as usize..f.name_at as usize + f.name_len as usize]);
                t.files.push(File { name_at: at, name_len: len, dir: map[&x], ext, ..*f });
            }
            t.dirs[map[&x] as usize].files = (first, t.files.len() as u32 - first);
        }
        t
    }

    /// Takes a folder out of the totals (it was deleted): everything above it shrinks, it stays empty. What it was is
    /// returned, for put_back.
    pub fn remove_dir(&mut self, d: u32) -> Removed {
        let was: Vec<(u32, Sums, Sums, (u32, u32), u8)> =
            self.subtree(d).into_iter().map(|x| (x, self.dirs[x as usize].own, self.dirs[x as usize].total, self.dirs[x as usize].files, self.dirs[x as usize].flags)).collect();
        self.take_dir(d);
        Removed::Dir { d, was }
    }

    fn take_dir(&mut self, d: u32) {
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

    /// Puts back what remove_dir / remove_file took out (it came back from the Recycle Bin), as it was: the totals
    /// above it grow again. False: the tree changed around it meanwhile (its folder is gone, or was read again) - it
    /// is left out.
    pub fn put_back(&mut self, r: &Removed) -> bool {
        match r {
            Removed::Dir { d, was } => {
                let d = *d;
                let Some(dir) = self.dirs.get(d as usize) else { return false };
                let parent = dir.parent;
                if dir.flags & GONE == 0 || parent == NONE || self.dirs[parent as usize].flags & GONE != 0 {
                    return false;
                }
                for &(x, own, total, files, flags) in was {
                    let dir = &mut self.dirs[x as usize];
                    dir.own = own;
                    dir.total = total;
                    dir.files = files;
                    dir.flags = flags;
                }
                let mut up = self.dirs[d as usize].total;
                up.dirs += 1;
                let p = &mut self.dirs[parent as usize];
                p.children.push(d);
                p.own.dirs += 1;
                let mut at = parent;
                while at != NONE {
                    self.dirs[at as usize].total.add(&up);
                    at = self.dirs[at as usize].parent;
                }
            }
            Removed::File { fi, file } => {
                let (fi, f) = (*fi, *file);
                let Some(now) = self.files.get(fi) else { return false };
                let Some(dir) = self.dirs.get(f.dir as usize) else { return false };
                let (start, count) = dir.files;
                // still in its folder's own files (a fresh read of the folder moves them)
                if now.dir != NONE || dir.flags & GONE != 0 || !(start as usize..(start + count) as usize).contains(&fi) {
                    return false;
                }
                self.files[fi] = f;
                let s = Sums { bytes: f.size, alloc: f.alloc, files: 1, dirs: 0 };
                self.dirs[f.dir as usize].own.add(&s);
                let mut at = f.dir;
                while at != NONE {
                    self.dirs[at as usize].total.add(&s);
                    at = self.dirs[at as usize].parent;
                }
            }
        }
        self.generation += 1;
        true
    }

    /// Takes one file out (it was deleted). What it was is returned, for put_back.
    pub fn remove_file(&mut self, fi: usize) -> Removed {
        let f = self.files[fi];
        let removed = Removed::File { fi, file: f };
        if f.dir == NONE {
            return removed;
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
        removed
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

    /// Where the tree stands, for a graft made ready away from its lock (prepare_graft).
    pub fn mark(&self) -> Mark {
        Mark {
            at: (self.dirs.len(), self.files.len(), self.names.len(), self.exts.len(), self.generation),
            ext_ids: self.ext_ids.clone(),
        }
    }

    /// graft's work, done without the tree (a whole drive's branch takes a tenth of a second or more, and the window
    /// draws from the tree): the tree's arrays with the new folders, files and names after them, as graft would add
    /// them to a tree still where `mark` saw it. The tree's own part is left blank, written once all the same, so the
    /// memory is in hand: Windows hands a fresh array's pages out on first touch, tens of thousands for a drive.
    pub fn prepare_graft(mark: Mark, d: u32, sub: &Tree) -> Graft {
        let (dirs_at, files_at, names_at, exts_at, _) = mark.at;
        let (base, file_base, name_base) = (dirs_at as u32, files_at as u32, names_at as u32);
        let map = |i: u32| if i == 0 { d } else if i == NONE { NONE } else { base + i - 1 };
        // the extensions by the tree's ids; new ones numbered after the tree's, as ext_id numbers them
        let mut ext_map = vec![0u16; sub.exts.len()];
        let mut new_exts: Vec<u128> = Vec::new();
        let mut new_ids: HashMap<u128, u16> = HashMap::new();
        for (i, e) in sub.exts.iter().enumerate().skip(1) {
            let mut n: Vec<u16> = vec![b'x' as u16, b'.' as u16];
            n.extend_from_slice(e.units());
            let Some(k) = ext_key(&n) else { continue };
            ext_map[i] = if let Some(&id) = mark.ext_ids.get(&k).or_else(|| new_ids.get(&k)) {
                id
            } else if exts_at + new_exts.len() >= u16::MAX as usize {
                0
            } else {
                let id = (exts_at + new_exts.len()) as u16;
                new_exts.push(k);
                new_ids.insert(k, id);
                id
            };
        }
        let blank = || Dir { parent: NONE, name: (0, 0), files: (0, 0), children: Vec::new(), own: Sums::default(), total: Sums::default(), newest: 0, flags: 0 };
        let mut dirs = Vec::with_capacity(dirs_at + sub.dirs.len().saturating_sub(1));
        dirs.resize_with(dirs_at, blank);
        dirs.extend(sub.dirs.iter().skip(1).map(|sd| Dir {
            parent: map(sd.parent),
            name: (sd.name.0 + name_base, sd.name.1),
            files: (sd.files.0 + file_base, sd.files.1),
            children: sd.children.iter().map(|&c| map(c)).collect(),
            own: sd.own,
            total: sd.total,
            newest: sd.newest,
            flags: sd.flags,
        }));
        let mut files = Vec::with_capacity(files_at + sub.files.len());
        files.resize(files_at, File { size: 0, alloc: 0, mtime: 0, name_at: 0, dir: NONE, name_len: 0, ext: 0 });
        files.extend(sub.files.iter().map(|f| File { name_at: f.name_at + name_base, dir: map(f.dir), ext: ext_map[f.ext as usize], ..*f }));
        // the names in one piece: each folder's and file's sits where it sat in `sub`, moved along
        let mut names = Vec::with_capacity(names_at + sub.names.len());
        names.resize(names_at, 0u16);
        names.extend_from_slice(&sub.names);
        let r = &sub.dirs[0];
        let root = Dir {
            parent: NONE,
            name: (0, 0),
            files: (r.files.0 + file_base, r.files.1),
            children: r.children.iter().map(|&c| map(c)).collect(),
            own: r.own,
            total: r.total,
            newest: r.newest,
            flags: r.flags,
        };
        Graft { d, at: mark.at, dirs, files, names, new_exts, root }
    }

    /// Puts a graft made ready by prepare_graft in place (what graft does), when the tree hasn't changed since its
    /// mark (Err gives it back otherwise): only the tree's own part is copied in front of the new one. The arrays it
    /// replaced come back, to be let go once the tree's lock is.
    pub fn apply_graft(&mut self, mut g: Graft) -> Result<Spent, Graft> {
        if (self.dirs.len(), self.files.len(), self.names.len(), self.exts.len(), self.generation) != g.at {
            return Err(g);
        }
        for &k in &g.new_exts {
            self.ext_id(Some(k));
        }
        g.files[..self.files.len()].copy_from_slice(&self.files);
        g.names[..self.names.len()].copy_from_slice(&self.names);
        for (to, from) in g.dirs.iter_mut().zip(self.dirs.iter_mut()) {
            std::mem::swap(to, from);
        }
        let spent = (std::mem::replace(&mut self.dirs, g.dirs), std::mem::replace(&mut self.files, g.files), std::mem::replace(&mut self.names, g.names));
        // then as graft: what was below the folder is dropped, the new branch linked, the folders above follow
        let d = g.d;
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
        let r = g.root;
        let me = &mut self.dirs[d as usize];
        me.children = r.children;
        me.files = r.files;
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
        Ok(spent)
    }

    /// A folder's own files that are still there (indexes into `files`).
    pub fn files_of(&self, d: u32) -> impl Iterator<Item = usize> + '_ {
        let (start, count) = self.dirs[d as usize].files;
        (start as usize..(start + count) as usize).filter(|&i| self.files[i].dir != NONE)
    }

    /// The tree as bytes: how a Choppy started as administrator hands over a drive it read (from_bytes takes it back).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(48 + self.names.len() * 2 + self.dirs.len() * 92 + self.files.len() * 36);
        b.extend_from_slice(MAGIC);
        for n in [self.dirs.len(), self.files.len(), self.names.len(), self.exts.len()] {
            b.extend_from_slice(&(n as u64).to_le_bytes());
        }
        for e in &self.exts {
            b.extend_from_slice(&(e.units().len() as u16).to_le_bytes());
            e.units().iter().for_each(|c| b.extend_from_slice(&c.to_le_bytes()));
        }
        self.names.iter().for_each(|c| b.extend_from_slice(&c.to_le_bytes()));
        for d in &self.dirs {
            b.extend_from_slice(&d.parent.to_le_bytes());
            b.extend_from_slice(&d.name.0.to_le_bytes());
            b.extend_from_slice(&d.name.1.to_le_bytes());
            b.extend_from_slice(&[d.flags, 0]);
            b.extend_from_slice(&d.files.0.to_le_bytes());
            b.extend_from_slice(&d.files.1.to_le_bytes());
            for s in [&d.own, &d.total] {
                for v in [s.bytes, s.alloc, s.files, s.dirs] {
                    b.extend_from_slice(&v.to_le_bytes());
                }
            }
            b.extend_from_slice(&d.newest.to_le_bytes());
        }
        for f in &self.files {
            b.extend_from_slice(&f.size.to_le_bytes());
            b.extend_from_slice(&f.alloc.to_le_bytes());
            b.extend_from_slice(&f.mtime.to_le_bytes());
            b.extend_from_slice(&f.name_at.to_le_bytes());
            b.extend_from_slice(&f.dir.to_le_bytes());
            b.extend_from_slice(&f.name_len.to_le_bytes());
            b.extend_from_slice(&f.ext.to_le_bytes());
        }
        b
    }

    /// A tree back from to_bytes; None = not one (cut short, another format).
    pub fn from_bytes(b: &[u8]) -> Option<Tree> {
        let mut r = Reader { b, at: 0 };
        if r.take(8)? != MAGIC {
            return None;
        }
        let (nd, nf, nn, ne) = (r.u64()? as usize, r.u64()? as usize, r.u64()? as usize, r.u64()? as usize);
        // what the counts promise must be there (a broken file can't make it reserve the world)
        if nn.checked_mul(2)?.checked_add(nd.checked_mul(92)?)?.checked_add(nf.checked_mul(36)?)? > b.len() || ne > u16::MAX as usize + 1 {
            return None;
        }
        let mut t = Tree { dirs: Vec::with_capacity(nd), files: Vec::with_capacity(nf), names: Vec::with_capacity(nn), exts: Vec::new(), ext_ids: HashMap::new(), generation: 0 };
        for i in 0..ne {
            let len = r.u16()? as usize;
            let e: Vec<u16> = (0..len).map(|_| r.u16()).collect::<Option<_>>()?;
            if i > 0 {
                let mut n: Vec<u16> = vec![b'x' as u16, b'.' as u16];
                n.extend_from_slice(&e);
                if let Some(k) = ext_key(&n) {
                    t.ext_ids.insert(k, i as u16);
                }
            }
            t.exts.push(WString::from_units(e));
        }
        let names = r.take(nn * 2)?;
        t.names.extend(names.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)));
        for _ in 0..nd {
            let parent = r.u32()?;
            let name = (r.u32()?, r.u16()?);
            let flags = r.take(2)?[0];
            let files = (r.u32()?, r.u32()?);
            let mut s = [0u64; 8];
            for v in &mut s {
                *v = r.u64()?;
            }
            let newest = r.u64()? as i64;
            t.dirs.push(Dir {
                parent,
                name,
                files,
                children: Vec::new(),
                own: Sums { bytes: s[0], alloc: s[1], files: s[2], dirs: s[3] },
                total: Sums { bytes: s[4], alloc: s[5], files: s[6], dirs: s[7] },
                newest,
                flags,
            });
        }
        for _ in 0..nf {
            let (size, alloc, mtime) = (r.u64()?, r.u64()?, r.u64()? as i64);
            let (name_at, dir, name_len, ext) = (r.u32()?, r.u32()?, r.u16()?, r.u16()?);
            t.files.push(File { size, alloc, mtime, name_at, dir, name_len, ext });
        }
        // every reference must point inside the tree (a folder's parent comes before it)
        let ok_name = |at: u32, len: u16| (at as usize).checked_add(len as usize).is_some_and(|e| e <= t.names.len());
        for (i, d) in t.dirs.iter().enumerate() {
            let parent_ok = if i == 0 { d.parent == NONE } else { (d.parent as usize) < i };
            if !parent_ok || !ok_name(d.name.0, d.name.1) || (d.files.0 as usize).checked_add(d.files.1 as usize)? > t.files.len() {
                return None;
            }
        }
        for f in &t.files {
            if !ok_name(f.name_at, f.name_len) || (f.dir != NONE && f.dir as usize >= t.dirs.len()) || f.ext as usize >= t.exts.len().max(1) {
                return None;
            }
        }
        for i in 1..t.dirs.len() {
            let p = t.dirs[i].parent as usize;
            t.dirs[p].children.push(i as u32);
        }
        if t.dirs.is_empty() {
            return None;
        }
        Some(t)
    }
}

const MAGIC: &[u8; 8] = b"CHSZTRE1";

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|s| u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|s| u32::from_le_bytes(s.try_into().unwrap()))
    }
    fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|s| u64::from_le_bytes(s.try_into().unwrap()))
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
        let file = t.remove_file(0);
        assert_eq!(t.dirs[0].total, Sums { bytes: 0, alloc: 0, files: 0, dirs: 1 });
        let dir = t.remove_dir(1);
        assert_eq!(t.dirs[0].total, Sums::default());
        assert!(t.dirs[0].children.is_empty());
        assert_eq!(t.dirs[1].flags & GONE, GONE);
        // undone in turn (the folder first, then its file): back as it was
        assert!(!t.put_back(&file), "its folder is gone");
        assert!(t.put_back(&dir));
        assert_eq!(t.dirs[0].total, Sums { bytes: 0, alloc: 0, files: 0, dirs: 1 });
        assert_eq!((t.dirs[0].children.clone(), t.dirs[1].flags), (vec![1], LISTED));
        assert!(!t.put_back(&dir), "it is back already");
        assert!(t.put_back(&file));
        assert_eq!(t.dirs[0].total, Sums { bytes: 100, alloc: 4096, files: 1, dirs: 1 });
        assert_eq!(t.dirs[1].own, Sums { bytes: 100, alloc: 4096, files: 1, dirs: 0 });
        assert_eq!(t.files_of(1).collect::<Vec<_>>(), vec![0]);
        assert!(!t.put_back(&file), "it is back already");
    }

    /// A folder deleted from deep in a branch, then a fresh read of its parent: putting it back still adds up; a
    /// file whose folder was read again meanwhile is left out.
    #[test]
    fn put_back_after_a_fresh_read() {
        let mut t = Tree::new(&WString::from(r"C:\"), false);
        let s = |b: u64, f: u64, d: u64| Sums { bytes: b, alloc: b, files: f, dirs: d };
        for (name, parent) in [("a", 0u32), ("b", 1), ("c", 2)] {
            let n = t.add_name(&w(name));
            let id = t.dirs.len() as u32;
            t.dirs.push(Dir { parent, name: n, files: (0, 0), children: vec![], own: Sums::default(), total: Sums::default(), newest: 0, flags: LISTED });
            t.dirs[parent as usize].children.push(id);
            t.dirs[parent as usize].own.dirs = 1;
        }
        let fname = t.add_name(&w("x.bin"));
        t.files.push(File { size: 10, alloc: 10, mtime: 0, name_at: fname.0, dir: 3, name_len: fname.1, ext: 0 });
        t.files.push(File { size: 5, alloc: 5, mtime: 0, name_at: fname.0, dir: 1, name_len: fname.1, ext: 0 });
        t.dirs[3].files = (0, 1);
        t.dirs[1].files = (1, 1);
        t.dirs[3].own = s(10, 1, 0);
        t.dirs[3].total = s(10, 1, 0);
        t.dirs[2].total = s(10, 1, 1);
        t.dirs[1].own = s(5, 1, 1);
        t.dirs[1].total = s(15, 2, 2);
        t.dirs[0].total = s(15, 2, 3);
        let before = t.dirs[0].total;
        let b = t.remove_dir(2);
        let f = t.remove_file(1);
        assert_eq!(t.dirs[0].total, s(0, 0, 1));
        // "a" read again: nothing in it now
        let mut fresh = Tree::new(&WString::from(r"C:\a"), false);
        fresh.dirs[0].flags = LISTED;
        t.graft(1, &fresh);
        assert!(!t.put_back(&f), "its folder was read again");
        assert!(t.put_back(&b));
        assert_eq!(t.dirs[0].total, s(10, 1, 3));
        assert_eq!(t.dirs[1].total, s(10, 1, 2));
        assert_eq!(t.path(3).to_string_lossy(), r"C:\a\b\c");
        assert_ne!(t.dirs[0].total, before);
    }

    /// A tree handed over as bytes comes back the same; a cut or changed one doesn't come back.
    #[test]
    fn bytes_round_trip() {
        let mut t = Tree::new(&WString::from(r"C:\"), false);
        let n = t.add_name(&w("Users"));
        t.dirs.push(Dir { parent: 0, name: n, files: (0, 2), children: vec![], own: Sums { bytes: 150, alloc: 8192, files: 2, dirs: 0 }, total: Sums { bytes: 150, alloc: 8192, files: 2, dirs: 0 }, newest: 77, flags: LISTED | LINK });
        t.dirs[0].children.push(1);
        t.dirs[0].own.dirs = 1;
        t.dirs[0].total = Sums { bytes: 150, alloc: 8192, files: 2, dirs: 1 };
        for (name, size) in [("a.MP4", 100u64), ("b.txt", 50)] {
            let (at, len) = t.add_name(&w(name));
            let ext = t.ext_id(ext_key(&w(name)));
            t.files.push(File { size, alloc: 4096, mtime: 5, name_at: at, dir: 1, name_len: len, ext });
        }
        let b = t.to_bytes();
        let u = Tree::from_bytes(&b).unwrap();
        assert_eq!(u.dirs.len(), 2);
        assert_eq!(u.dirs[0].children, vec![1]);
        assert_eq!(u.dirs[0].total, t.dirs[0].total);
        assert_eq!((u.dirs[1].flags, u.dirs[1].newest, u.dirs[1].files), (LISTED | LINK, 77, (0, 2)));
        assert_eq!(u.file_path(&u.files[0]).to_string_lossy(), r"C:\Users\a.MP4");
        assert_eq!(u.exts[u.files[0].ext as usize].to_string_lossy(), "mp4");
        let mut u = u;
        assert_eq!(u.ext_id(ext_key(&w("c.mp4"))), u.files[0].ext, "the extensions are known again");
        assert!(Tree::from_bytes(&b[..b.len() - 1]).is_none(), "cut short");
        let mut bad = b.clone();
        let at = b.len() - 36 + 28; // the last file's folder
        bad[at..at + 4].copy_from_slice(&9u32.to_le_bytes());
        assert!(Tree::from_bytes(&bad).is_none(), "a file in a folder that isn't there");
    }

    /// A folder taken out as a tree of its own keeps its folders, files and totals.
    #[test]
    fn extract_a_folder() {
        let mut t = Tree::new(&WString::from(r"C:\"), false);
        let n = t.add_name(&w("Users"));
        t.dirs.push(Dir { parent: 0, name: n, files: (0, 0), children: vec![], own: Sums::default(), total: Sums::default(), newest: 0, flags: LISTED });
        t.dirs[0].children.push(1);
        let n = t.add_name(&w("me"));
        t.dirs.push(Dir { parent: 1, name: n, files: (0, 2), children: vec![], own: Sums { bytes: 150, alloc: 8192, files: 2, dirs: 0 }, total: Sums { bytes: 150, alloc: 8192, files: 2, dirs: 0 }, newest: 9, flags: LISTED });
        t.dirs[1].children.push(2);
        t.dirs[1].own.dirs = 1;
        t.dirs[1].total = Sums { bytes: 150, alloc: 8192, files: 2, dirs: 1 };
        for (name, size) in [("a.MP4", 100u64), ("b", 50)] {
            let (at, len) = t.add_name(&w(name));
            let ext = t.ext_id(ext_key(&w(name)));
            t.files.push(File { size, alloc: 4096, mtime: 5, name_at: at, dir: 2, name_len: len, ext });
        }
        let u = t.extract(1);
        assert_eq!(u.path(0).to_string_lossy(), r"C:\Users");
        assert_eq!((u.dirs.len(), u.dirs[0].children.clone(), u.dirs[0].total), (2, vec![1], t.dirs[1].total));
        let mut files: Vec<String> = u.files.iter().map(|f| u.file_path(f).to_string_lossy()).collect();
        files.sort();
        assert_eq!(files, vec![r"C:\Users\me\a.MP4".to_string(), r"C:\Users\me\b".to_string()]);
        assert_eq!((u.exts[u.files[0].ext as usize].to_string_lossy(), u.files[1].ext), ("mp4".to_string(), 0));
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

    /// A graft made ready beside the tree comes out as graft's own; it is given back when the tree changed meanwhile.
    #[test]
    fn prepared_graft_is_graft() {
        let root = std::env::temp_dir().join(format!("choppy-graft2-{}", std::process::id()));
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
        let t = scan(&root);
        let big = t.dirs[0].children.iter().copied().find(|&c| t.dir_name(c).to_string_lossy() == "big").unwrap();
        std::fs::remove_dir_all(root.join("big").join("inner")).unwrap();
        std::fs::create_dir_all(root.join("big").join("more")).unwrap();
        std::fs::write(root.join("big").join("new.zip"), vec![0u8; 7]).unwrap();
        std::fs::write(root.join("big").join("README"), vec![0u8; 3]).unwrap();
        std::fs::write(root.join("big").join("more").join("d.MKV"), vec![0u8; 20]).unwrap();
        let sub = scan(&root.join("big"));
        let (mut a, mut b) = (Tree::from_bytes(&t.to_bytes()).unwrap(), Tree::from_bytes(&t.to_bytes()).unwrap());
        a.graft(big, &sub);
        let g = Tree::prepare_graft(b.mark(), big, &sub);
        assert!(b.apply_graft(g).is_ok());
        let look = |t: &Tree| {
            let dirs: Vec<String> = (0..t.dirs.len() as u32)
                .map(|i| {
                    let d = &t.dirs[i as usize];
                    format!("{} {} {:?} {:?} {:?} {:?} {} {}", t.path(i).to_string_lossy(), d.parent, d.files, d.children, d.own, d.total, d.newest, d.flags)
                })
                .collect();
            let files: Vec<String> = t.files.iter().map(|f| format!("{} {} {} {} {} {}", t.file_name(f).to_string_lossy(), f.size, f.alloc, f.mtime, f.dir, t.exts[f.ext as usize].to_string_lossy())).collect();
            let exts: Vec<String> = t.exts.iter().map(|e| e.to_string_lossy()).collect();
            (dirs, files, exts, t.generation)
        };
        assert_eq!(look(&a), look(&b));
        assert_eq!(b.dirs[0].total.files, 5);
        // the tree changed after its mark: the graft comes back, the tree as it was
        let g = Tree::prepare_graft(b.mark(), big, &sub);
        b.add_name(&w("x"));
        assert!(b.apply_graft(g).is_err());
        assert_eq!(look(&a).0, look(&b).0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
