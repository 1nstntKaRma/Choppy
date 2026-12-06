//! What the Size up window shows, worked out from the tree: the rows of the folder tree as far as it is opened, the
//! rings around a folder, a folder's kinds of files and its biggest files. Each is redone only when what it shows
//! changed (the window keeps the last one).

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashSet};

use super::kinds::{KINDS, KindMap};
use super::tree::{self, NONE, Sums, Tree};
use crate::sys::gfx::Argb;

/// One thing in the tree: a folder, a file (its index in Tree::files), or a folder's own files together (the rings).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Item {
    Dir(u32),
    File(u32),
    Files(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortBy {
    Size,
    Name,
    Files,
    Modified,
}

/// A row of the folder tree.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub item: Item,
    pub depth: u16,
    pub open: bool,
    /// a folder with something in it (it has a chevron)
    pub kids: bool,
}

/// The size shown: the files' sizes, or the room they take on the disk.
pub fn amount(s: &Sums, on_disk: bool) -> u64 {
    if on_disk { s.alloc } else { s.bytes }
}

pub fn item_amount(t: &Tree, it: Item, on_disk: bool) -> u64 {
    match it {
        Item::Dir(d) => amount(&t.dirs[d as usize].total, on_disk),
        Item::File(f) => {
            let f = &t.files[f as usize];
            if on_disk { f.alloc } else { f.size }
        }
        Item::Files(d) => amount(&t.dirs[d as usize].own, on_disk),
    }
}

/// The folder an item is in (a folder: its parent).
pub fn parent_of(t: &Tree, it: Item) -> u32 {
    match it {
        Item::Dir(d) => t.dirs[d as usize].parent,
        Item::File(f) => t.files[f as usize].dir,
        Item::Files(d) => d,
    }
}

/// The folder the rings and the kinds are about when this item is picked: the folder itself, or a file's folder.
pub fn folder_of(t: &Tree, it: Item) -> u32 {
    match it {
        Item::Dir(d) | Item::Files(d) => d,
        Item::File(f) => t.files[f as usize].dir,
    }
}

pub fn name_of(t: &Tree, it: Item) -> &[u16] {
    match it {
        Item::Dir(d) | Item::Files(d) => t.name(t.dirs[d as usize].name),
        Item::File(f) => {
            let f = &t.files[f as usize];
            &t.names[f.name_at as usize..f.name_at as usize + f.name_len as usize]
        }
    }
}

pub fn alive(t: &Tree, it: Item) -> bool {
    match it {
        Item::Dir(d) | Item::Files(d) => (d as usize) < t.dirs.len() && t.dirs[d as usize].flags & tree::GONE == 0,
        Item::File(f) => {
            (f as usize) < t.files.len() && t.files[f as usize].dir != NONE && t.dirs[t.files[f as usize].dir as usize].flags & tree::GONE == 0
        }
    }
}

/// Case-insensitive name order (Explorer's, without its number rules).
pub fn cmp_names(a: &[u16], b: &[u16]) -> Ordering {
    let low = |c: u16| -> u32 {
        if (b'A' as u16..=b'Z' as u16).contains(&c) {
            (c + 32) as u32
        } else if c < 0x80 {
            c as u32
        } else {
            char::from_u32(c as u32).and_then(|ch| ch.to_lowercase().next()).map(|ch| ch as u32).unwrap_or(c as u32)
        }
    };
    for (x, y) in a.iter().zip(b.iter()) {
        let (x, y) = (low(*x), low(*y));
        if x != y {
            return x.cmp(&y);
        }
    }
    a.len().cmp(&b.len())
}

/// A folder's folders and files, in the order asked for (biggest first, A to Z, ...; `desc` turns it around).
pub fn children(t: &Tree, d: u32, sort: SortBy, desc: bool, on_disk: bool) -> Vec<Item> {
    let dir = &t.dirs[d as usize];
    let mut v: Vec<Item> = dir.children.iter().filter(|&&c| t.dirs[c as usize].flags & tree::GONE == 0).map(|&c| Item::Dir(c)).collect();
    v.extend(t.files_of(d).map(|f| Item::File(f as u32)));
    let key_files = |it: &Item| match *it {
        Item::Dir(c) => t.dirs[c as usize].total.files,
        _ => 0,
    };
    let key_time = |it: &Item| match *it {
        Item::Dir(c) => t.dirs[c as usize].newest,
        Item::File(f) => t.files[f as usize].mtime,
        Item::Files(_) => 0,
    };
    let by_name = |a: &Item, b: &Item| cmp_names(name_of(t, *a), name_of(t, *b));
    match sort {
        SortBy::Size => v.sort_by(|a, b| item_amount(t, *b, on_disk).cmp(&item_amount(t, *a, on_disk)).then_with(|| by_name(a, b))),
        SortBy::Name => v.sort_by(|a, b| matches!(b, Item::Dir(_)).cmp(&matches!(a, Item::Dir(_))).then_with(|| by_name(a, b))),
        SortBy::Files => v.sort_by(|a, b| key_files(b).cmp(&key_files(a)).then_with(|| item_amount(t, *b, on_disk).cmp(&item_amount(t, *a, on_disk)))),
        SortBy::Modified => v.sort_by(|a, b| key_time(b).cmp(&key_time(a)).then_with(|| by_name(a, b))),
    }
    if desc {
        v.reverse();
    }
    v
}

fn has_kids(t: &Tree, d: u32) -> bool {
    let dir = &t.dirs[d as usize];
    dir.children.iter().any(|&c| t.dirs[c as usize].flags & tree::GONE == 0) || t.files_of(d).next().is_some()
}

/// The rows of the tree from `root` down, as far as folders are open.
pub fn rows(t: &Tree, root: u32, open: &HashSet<u32>, sort: SortBy, desc: bool, on_disk: bool) -> Vec<Row> {
    let mut out = Vec::new();
    if root as usize >= t.dirs.len() {
        return out;
    }
    let root_open = open.contains(&root);
    out.push(Row { item: Item::Dir(root), depth: 0, open: root_open, kids: has_kids(t, root) });
    if !root_open {
        return out;
    }
    let mut stack: Vec<(Vec<Item>, usize, u16)> = vec![(children(t, root, sort, desc, on_disk), 0, 1)];
    while let Some(top) = stack.last_mut() {
        if top.1 >= top.0.len() {
            stack.pop();
            continue;
        }
        let it = top.0[top.1];
        top.1 += 1;
        let depth = top.2;
        match it {
            Item::Dir(d) => {
                let kids = has_kids(t, d);
                let is_open = kids && open.contains(&d);
                out.push(Row { item: it, depth, open: is_open, kids });
                if is_open {
                    stack.push((children(t, d, sort, desc, on_disk), 0, depth + 1));
                }
            }
            _ => out.push(Row { item: it, depth, open: false, kids: false }),
        }
    }
    out
}

// ---------- rings ----------

/// A piece of a ring: `ring` 0 = the innermost; angles in degrees, clockwise from the top.
#[derive(Clone, Copy, Debug)]
pub struct Seg {
    pub ring: u8,
    pub a0: f64,
    pub a1: f64,
    pub item: Item,
    pub color: Argb,
}

/// The rings' colors: one for each folder of the inner ring, shaded further out.
pub const RING_COLORS: [Argb; 8] = [0xFF5AC8FA, 0xFFC4A7FF, 0xFF4CC38A, 0xFFF2C46D, 0xFFE8708A, 0xFF6FD6C6, 0xFFF29A5A, 0xFF8C9EFF];
/// A folder's own files together.
pub const FILES_COLOR: Argb = 0xFF59616C;
/// The smallest piece drawn (degrees): anything smaller leaves a gap.
const MIN_SWEEP: f64 = 1.0;

/// `c` mixed with `to` (0 = c, 1 = to).
pub fn mix(c: Argb, to: Argb, k: f64) -> Argb {
    let ch = |s: u32| -> u32 {
        let a = ((c >> s) & 0xFF) as f64;
        let b = ((to >> s) & 0xFF) as f64;
        (a + (b - a) * k).round().clamp(0.0, 255.0) as u32
    };
    0xFF00_0000 | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// The rings around folder `center`, `depth` rings deep.
pub fn rings(t: &Tree, center: u32, depth: u8, on_disk: bool) -> Vec<Seg> {
    let mut segs = Vec::new();
    if center as usize >= t.dirs.len() {
        return segs;
    }
    let total = amount(&t.dirs[center as usize].total, on_disk);
    if total == 0 {
        return segs;
    }
    // (folder, ring, start, sweep, color)
    let mut work: Vec<(u32, u8, f64, f64, Option<Argb>)> = vec![(center, 0, 0.0, 360.0, None)];
    while let Some((d, ring, a0, span, color)) = work.pop() {
        let dir = &t.dirs[d as usize];
        let size = amount(&dir.total, on_disk);
        if size == 0 {
            continue;
        }
        let mut kids: Vec<u32> = dir.children.iter().copied().filter(|&c| t.dirs[c as usize].flags & tree::GONE == 0).collect();
        kids.sort_by_key(|&c| Reverse(amount(&t.dirs[c as usize].total, on_disk)));
        let mut a = a0;
        for (i, &c) in kids.iter().enumerate() {
            let v = amount(&t.dirs[c as usize].total, on_disk);
            let sweep = span * v as f64 / size as f64;
            if sweep < MIN_SWEEP {
                break; // sorted: the rest are smaller still
            }
            let col = match color {
                None => RING_COLORS[i % RING_COLORS.len()],
                // further out: a little darker, every other one a little lighter, so neighbors stand apart
                Some(p) => {
                    let base = mix(p, 0xFF1B1F25, 0.16);
                    if i % 2 == 1 { mix(base, 0xFFFFFFFF, 0.10) } else { base }
                }
            };
            segs.push(Seg { ring, a0: a, a1: a + sweep, item: Item::Dir(c), color: col });
            if ring + 1 < depth {
                work.push((c, ring + 1, a, sweep, Some(col)));
            }
            a += sweep;
        }
        // the folder's own files: one piece after its folders
        let own = amount(&dir.own, on_disk);
        let sweep = span * own as f64 / size as f64;
        if sweep >= MIN_SWEEP {
            let a = a0 + span - sweep;
            segs.push(Seg { ring, a0: a, a1: a + sweep, item: Item::Files(d), color: FILES_COLOR });
        }
    }
    segs
}

/// The piece at a point: `dist` from the center as a fraction of the rings' width (0 = the inner edge), `angle`
/// clockwise from the top.
pub fn seg_at(segs: &[Seg], ring: u8, angle: f64) -> Option<usize> {
    let a = angle.rem_euclid(360.0);
    segs.iter().position(|s| s.ring == ring && a >= s.a0 && a < s.a1)
}

// ---------- kinds and biggest files ----------

#[derive(Clone, Copy, Default, Debug)]
pub struct KindSum {
    pub bytes: u64,
    pub alloc: u64,
    pub files: u64,
}

pub struct Summary {
    pub kinds: Vec<KindSum>,
    /// each kind's biggest extensions: (extension id, bytes)
    pub top_exts: Vec<Vec<(u16, u64)>>,
    /// the biggest files, biggest first (indexes into Tree::files)
    pub biggest: Vec<u32>,
}

/// How many biggest files are kept.
pub const BIGGEST: usize = 100;

/// What kinds of files fill folder `d` (everything below it) and its biggest files.
pub fn summary(t: &Tree, d: u32, km: &KindMap, on_disk: bool) -> Summary {
    let n = KINDS.len();
    let mut kinds = vec![KindSum::default(); n];
    let mut per_ext: Vec<(u64, u64)> = vec![(0, 0); t.exts.len()];
    let mut heap: BinaryHeap<Reverse<(u64, u32)>> = BinaryHeap::with_capacity(BIGGEST + 1);
    if (d as usize) < t.dirs.len() {
        for x in t.subtree(d) {
            let dir = &t.dirs[x as usize];
            if dir.flags & tree::GONE != 0 {
                continue;
            }
            let (start, count) = dir.files;
            for i in start..start + count {
                let f = &t.files[i as usize];
                if f.dir == NONE {
                    continue;
                }
                let k = km.of(f.ext) as usize;
                let ks = &mut kinds[k];
                ks.bytes += f.size;
                ks.alloc += f.alloc;
                ks.files += 1;
                if let Some(e) = per_ext.get_mut(f.ext as usize) {
                    e.0 += f.size;
                    e.1 += f.alloc;
                }
                let v = if on_disk { f.alloc } else { f.size };
                if heap.len() < BIGGEST {
                    heap.push(Reverse((v, i)));
                } else if let Some(Reverse((min, _))) = heap.peek()
                    && v > *min
                {
                    heap.pop();
                    heap.push(Reverse((v, i)));
                }
            }
        }
    }
    let mut top_exts: Vec<Vec<(u16, u64)>> = vec![Vec::new(); n];
    for (id, &(b, a)) in per_ext.iter().enumerate().skip(1) {
        let v = if on_disk { a } else { b };
        if v > 0 {
            top_exts[km.of(id as u16) as usize].push((id as u16, v));
        }
    }
    for v in top_exts.iter_mut() {
        v.sort_by_key(|e| Reverse(e.1));
        v.truncate(4);
    }
    let mut biggest: Vec<(u64, u32)> = heap.into_iter().map(|Reverse(x)| x).collect();
    biggest.sort_by_key(|x| Reverse(*x));
    Summary { kinds, top_exts, biggest: biggest.into_iter().map(|x| x.1).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sizeup::tree::{Dir, File, LISTED};
    use crate::wstr::WString;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// C:\ with a (300: x.mp4 200 + y.txt 100) and b (50: z.mp3), and r.bin (10) at the top.
    fn sample() -> Tree {
        let mut t = Tree::new(&WString::from(r"C:\"), false);
        let add_dir = |t: &mut Tree, parent: u32, name: &str| {
            let n = t.add_name(&w(name));
            let id = t.dirs.len() as u32;
            t.dirs.push(Dir { parent, name: n, files: (0, 0), children: vec![], own: Sums::default(), total: Sums::default(), newest: 0, flags: LISTED });
            t.dirs[parent as usize].children.push(id);
            id
        };
        let a = add_dir(&mut t, 0, "a");
        let b = add_dir(&mut t, 0, "b");
        let files = |t: &mut Tree, d: u32, list: &[(&str, u64)]| {
            let start = t.files.len() as u32;
            for (name, size) in list {
                let n = t.add_name(&w(name));
                let ext = t.ext_id(tree::ext_key(&w(name)));
                t.files.push(File { size: *size, alloc: *size, mtime: 0, name_at: n.0, dir: d, name_len: n.1, ext });
                let s = Sums { bytes: *size, alloc: *size, files: 1, dirs: 0 };
                t.dirs[d as usize].own.add(&s);
                for x in t.ancestors(d).collect::<Vec<_>>() {
                    t.dirs[x as usize].total.add(&s);
                }
            }
            t.dirs[d as usize].files = (start, list.len() as u32);
        };
        files(&mut t, a, &[("x.mp4", 200), ("y.txt", 100)]);
        files(&mut t, b, &[("z.mp3", 50)]);
        files(&mut t, 0, &[("r.bin", 10)]);
        t
    }

    #[test]
    fn rows_and_sorting() {
        let t = sample();
        let mut open = HashSet::new();
        open.insert(0);
        let r = rows(&t, 0, &open, SortBy::Size, false, false);
        let names: Vec<String> = r.iter().map(|r| String::from_utf16_lossy(name_of(&t, r.item))).collect();
        assert_eq!(names, ["C:\\", "a", "b", "r.bin"]);
        open.insert(1);
        let r = rows(&t, 0, &open, SortBy::Size, false, false);
        let names: Vec<String> = r.iter().map(|r| String::from_utf16_lossy(name_of(&t, r.item))).collect();
        assert_eq!(names, ["C:\\", "a", "x.mp4", "y.txt", "b", "r.bin"]);
        assert_eq!(r[2].depth, 2);
        let r = rows(&t, 0, &open, SortBy::Name, true, false);
        let names: Vec<String> = r.iter().map(|r| String::from_utf16_lossy(name_of(&t, r.item))).collect();
        assert_eq!(names, ["C:\\", "r.bin", "b", "a", "y.txt", "x.mp4"], "Z to A, files after folders turned around");
    }

    #[test]
    fn rings_and_summary() {
        let t = sample();
        let segs = rings(&t, 0, 3, false);
        // ring 0: a (300 of 360), b (50), the top's own files (10)
        let r0: Vec<&Seg> = segs.iter().filter(|s| s.ring == 0).collect();
        assert_eq!(r0.len(), 3);
        assert!((r0[0].a1 - r0[0].a0 - 300.0).abs() < 1e-9);
        assert!(r0.iter().any(|s| matches!(s.item, Item::Files(0))));
        // ring 1: a's own files, b's own files
        assert_eq!(segs.iter().filter(|s| s.ring == 1).count(), 2);
        assert_eq!(seg_at(&segs, 0, 10.0).map(|i| segs[i].item), Some(Item::Dir(1)));
        let mut km = KindMap::default();
        km.update(&t.exts);
        let s = summary(&t, 0, &km, false);
        let named = |n: &str| KINDS.iter().position(|k| k.name == n).unwrap();
        assert_eq!(s.kinds[named("Videos")].bytes, 200);
        assert_eq!(s.kinds[named("Documents")].bytes, 100);
        assert_eq!(s.kinds[named("Music")].bytes, 50);
        assert_eq!(s.kinds[named("Disk images")].bytes, 10);
        let big: Vec<u64> = s.biggest.iter().map(|&f| t.files[f as usize].size).collect();
        assert_eq!(big, [200, 100, 50, 10]);
    }

    #[test]
    fn names_in_order() {
        assert_eq!(cmp_names(&w("abc"), &w("ABD")), Ordering::Less);
        assert_eq!(cmp_names(&w("Zeta"), &w("alpha")), Ordering::Greater);
        assert_eq!(cmp_names(&w("a"), &w("A")), Ordering::Equal);
    }
}
