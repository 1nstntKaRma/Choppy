//! Size up's fast way through a whole NTFS drive (as administrator): NTFS's own table of the drive's files (the MFT)
//! read straight from the disk in big pieces by a few threads, each entry taken apart right where it was read, then
//! the tree put together from what each entry says its folder is. It takes about as long as reading the table (a
//! drive of a million files: a second or two) whatever Windows still has in memory - listing folder by folder needs
//! a seek on a hard disk for each folder Windows doesn't remember.
//!
//! What it counts is what a listing would show: each name of a file (a file with two hard links is in two folders),
//! the size of its data and the room that takes on the disk (nothing for a small file kept inside its entry), its
//! last-write time. NTFS's own files ($MFT, $LogFile, ... and everything in $Extend) aren't counted; folders that
//! are links to other places (junctions, folder symlinks, mount points) are empty, as in a listing.
#![deny(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

use super::scan::lock;
use super::tree::{self, Dir, File, NONE, Sums, Tree};
use crate::sys::{self, Memory, mft as vol};
use crate::wstr::WString;

/// How far a reading is (bytes of the table read, of all); `cancel` stops it.
#[derive(Default)]
pub struct Progress {
    pub read: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
    /// how long its parts took (ms): reading and taking the entries apart, putting the tree together
    pub read_ms: AtomicU64,
    pub build_ms: AtomicU64,
}

/// The root folder's entry; entries below 16 are NTFS's own files ($Extend, 11, holds the rest of them).
const ROOT: u32 = 5;
const FIRST_USER: u32 = 16;
/// The table is read in pieces of this many bytes.
const CHUNK: u64 = 4 << 20;

const FILE: u8 = 1;
const FOLDER: u8 = 2;
/// An extension entry: more of the attributes of the entry it belongs to.
const EXTENSION: u8 = 3;

/// What one entry of the table says.
#[derive(Clone, Copy, Default)]
struct Rec {
    /// its number (an extension entry: the number of the entry it belongs to)
    frn: u32,
    seq: u16,
    kind: u8,
    has_data: bool,
    attrs: u32,
    reparse: u32,
    mtime: i64,
    size: u64,
    alloc: u64,
}

/// A name an entry has in a folder.
#[derive(Clone, Copy)]
struct Name {
    frn: u32,
    parent: u32,
    parent_seq: u16,
    len: u16,
    /// where its characters are in its piece's `text`
    at: u32,
}

#[derive(Default)]
struct Piece {
    recs: Vec<Rec>,
    names: Vec<Name>,
    text: Vec<u16>,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

/// Puts back the two bytes NTFS keeps at the end of each 512 bytes of an entry (its check that the entry was written
/// whole). False = it wasn't: the entry is skipped.
fn fixup(r: &mut [u8]) -> bool {
    if r.len() < 48 {
        return false;
    }
    let off = u16_at(r, 4) as usize;
    let n = u16_at(r, 6) as usize;
    if n < 2 || off + 2 * n > r.len() || (n - 1) * 512 > r.len() {
        return false;
    }
    let check = [r[off], r[off + 1]];
    for i in 1..n {
        let end = i * 512 - 2;
        if r[end..end + 2] != check {
            return false;
        }
        r[end] = r[off + 2 * i];
        r[end + 1] = r[off + 2 * i + 1];
    }
    true
}

/// A resident attribute's value.
fn value(a: &[u8]) -> Option<&[u8]> {
    if a.len() < 24 {
        return None;
    }
    let len = u32_at(a, 16) as usize;
    let off = u16_at(a, 20) as usize;
    a.get(off..off.checked_add(len)?)
}

/// Each attribute of an entry whose fixups are done: (type, the attribute's bytes).
fn attributes(r: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    let used = (u32_at(r, 24) as usize).min(r.len());
    let mut off = u16_at(r, 20) as usize;
    std::iter::from_fn(move || {
        if off + 16 > used {
            return None;
        }
        let ty = u32_at(r, off);
        let len = u32_at(r, off + 4) as usize;
        if ty == 0xFFFF_FFFF || len < 16 || off + len > used {
            return None;
        }
        let a = &r[off..off + len];
        off += len;
        Some((ty, a))
    })
}

/// A data run list: (first cluster of the stream, cluster on the volume, clusters); holes (sparse runs) left out.
fn runs(a: &[u8]) -> Option<Vec<(u64, u64, u64)>> {
    if a.len() < 64 || a[8] == 0 {
        return None;
    }
    let mut vcn = u64_at(a, 16);
    let mut i = u16_at(a, 32) as usize;
    let mut lcn: i64 = 0;
    let mut out = Vec::new();
    while i < a.len() && a[i] != 0 {
        let ls = (a[i] & 15) as usize;
        let os = (a[i] >> 4) as usize;
        if ls == 0 || ls > 8 || os > 8 || i + 1 + ls + os > a.len() {
            return None;
        }
        let mut len = 0u64;
        for k in 0..ls {
            len |= (a[i + 1 + k] as u64) << (8 * k);
        }
        if os > 0 {
            let mut d: i64 = 0;
            for k in 0..os {
                d |= (a[i + 1 + ls + k] as i64) << (8 * k);
            }
            if a[i + ls + os] & 0x80 != 0 && os < 8 {
                d |= -1i64 << (8 * os); // negative: sign-extend
            }
            lcn += d;
            if lcn < 0 {
                return None;
            }
            out.push((vcn, lcn as u64, len));
        }
        vcn += len;
        i += 1 + ls + os;
    }
    Some(out)
}

/// Takes one entry apart (its fixups already done) into `out`.
fn parse(r: &[u8], frn: u32, out: &mut Piece) {
    let flags = u16_at(r, 22);
    if flags & 1 == 0 {
        return; // not in use
    }
    let base = u64_at(r, 32) & 0xFFFF_FFFF_FFFF;
    let mut rec = Rec {
        frn: if base != 0 { base as u32 } else { frn },
        seq: u16_at(r, 16),
        kind: if base != 0 {
            EXTENSION
        } else if flags & 2 != 0 {
            FOLDER
        } else {
            FILE
        },
        ..Default::default()
    };
    for (ty, a) in attributes(r) {
        let resident = a[8] == 0;
        match ty {
            // $STANDARD_INFORMATION: the times, the attributes
            0x10 if resident => {
                if let Some(v) = value(a)
                    && v.len() >= 36
                {
                    rec.mtime = u64_at(v, 8) as i64;
                    rec.attrs = u32_at(v, 32);
                }
            }
            // $FILE_NAME: a name in a folder (its 8.3 short name left out)
            0x30 if resident => {
                if let Some(v) = value(a)
                    && v.len() >= 66
                {
                    let n = v[64] as usize;
                    if v[65] != 2 && v.len() >= 66 + 2 * n {
                        let p = u64_at(v, 0);
                        let at = out.text.len() as u32;
                        out.text.extend((0..n).map(|i| u16_at(v, 66 + 2 * i)));
                        // a folder number past what fits matches no entry: the name is dropped
                        let parent = (p & 0xFFFF_FFFF_FFFF).min(u32::MAX as u64) as u32;
                        out.names.push(Name { frn: rec.frn, parent, parent_seq: (p >> 48) as u16, len: n as u16, at });
                    }
                }
            }
            // the file's (unnamed) data: its size and the room it takes
            0x80 if a[9] == 0 => {
                if resident {
                    if let Some(v) = value(a) {
                        rec.size = v.len() as u64;
                        // kept in the record itself: a listing says its size rounded up to 8 bytes, so this does too
                        rec.alloc = (rec.size + 7) & !7;
                        rec.has_data = true;
                    }
                } else if a.len() >= 64 && u64_at(a, 16) == 0 {
                    rec.size = u64_at(a, 48);
                    // compressed or sparse: what it really takes (its "compressed size")
                    rec.alloc = if u16_at(a, 32) >= 72 && a.len() >= 72 { u64_at(a, 64) } else { u64_at(a, 40) };
                    rec.has_data = true;
                }
            }
            // $REPARSE_POINT: what kind of link (if any)
            0xC0 => {
                rec.reparse = value(a).filter(|v| resident && v.len() >= 4).map(|v| u32_at(v, 0)).unwrap_or(1);
            }
            _ => {}
        }
    }
    out.recs.push(rec);
}

/// A folder that is a link to another place: a reparse point that stands for another name (a junction, a folder
/// symlink, a mount point); others (files kept online by OneDrive...) are folders like any.
fn is_link(reparse: u32) -> bool {
    reparse != 0 && (reparse == 1 || reparse & 0x2000_0000 != 0)
}

/// The volume's bytes [at, at + buf.len()) of the table's stream (both whole clusters), read where its extents put
/// them.
fn read_stream(h: &sys::Handle, extents: &[(u64, u64, u64)], bpc: u64, at: u64, buf: &mut [u8]) -> Result<(), u32> {
    let end = at + buf.len() as u64;
    for &(vcn, lcn, len) in extents {
        let (es, ee) = (vcn * bpc, (vcn + len) * bpc);
        let (s, e) = (at.max(es), end.min(ee));
        if s >= e {
            continue;
        }
        let mut done = 0usize;
        let want = (e - s) as usize;
        let dst = &mut buf[(s - at) as usize..(e - at) as usize];
        while done < want {
            // a few MB at most per read
            let n = (want - done).min(8 << 20);
            let got = vol::read_at(h, lcn * bpc + (s - es) + done as u64, &mut dst[done..done + n])?;
            if got == 0 {
                return Err(38); // ERROR_HANDLE_EOF
            }
            done += got;
        }
    }
    Ok(())
}

fn round_up(x: u64, to: u64) -> u64 {
    x.div_ceil(to) * to
}

/// Where the table is on the volume (its extents: first cluster of the stream, cluster on the volume, clusters),
/// from its entry 0 and the entries its attribute list points to when it is in that many pieces; and its bitmap (one
/// bit an entry: in use), when it can be read.
fn table_layout(h: &sys::Handle, nd: &vol::NtfsData) -> Result<(Vec<(u64, u64, u64)>, Option<Vec<u8>>), String> {
    let bpc = nd.bytes_per_cluster as u64;
    let rs = nd.record_size as usize;
    let span = round_up(rs as u64, bpc.max(4096)) as usize;
    let mut m = Memory::commit(span).ok_or("no memory")?;
    vol::read_at(h, nd.mft_start_lcn * bpc, m.bytes_mut()).map_err(sys::win32_message)?;
    let r = &mut m.bytes_mut()[..rs];
    if &r[0..4] != b"FILE" || !fixup(r) {
        return Err("the drive's table of files doesn't start as NTFS's does".into());
    }
    let mut ext = Vec::new();
    let mut list: Option<Vec<u8>> = None;
    let mut bitmap: Option<(Option<Vec<u8>>, Vec<(u64, u64, u64)>, u64)> = None;
    for (ty, a) in attributes(r) {
        match ty {
            0x80 if a[9] == 0 => ext.extend(runs(a).ok_or("the table's own extents can't be read")?),
            0x20 => list = if a[8] == 0 { value(a).map(|v| v.to_vec()) } else { None },
            0xB0 if a[9] == 0 => {
                bitmap = if a[8] == 0 {
                    value(a).map(|v| (Some(v.to_vec()), Vec::new(), v.len() as u64))
                } else {
                    runs(a).filter(|_| a.len() >= 56 && u64_at(a, 16) == 0).map(|r| (None, r, u64_at(a, 48)))
                }
            }
            _ => {}
        }
    }
    // in many pieces: the rest of its data attribute is in other entries
    if let Some(l) = list {
        let mut i = 0;
        while i + 26 <= l.len() {
            let (ty, len, nlen) = (u32_at(&l, i), u16_at(&l, i + 4) as usize, l[i + 6]);
            let frn = u64_at(&l, i + 16) & 0xFFFF_FFFF_FFFF;
            if len == 0 {
                break;
            }
            if ty == 0x80 && nlen == 0 && frn != 0 && u64_at(&l, i + 8) != 0 {
                let at = frn * rs as u64;
                let from = at / bpc * bpc;
                let n = round_up(at + rs as u64, bpc) - from;
                let mut b = Memory::commit(round_up(n, 4096) as usize).ok_or("no memory")?;
                read_stream(h, &ext, bpc, from, &mut b.bytes_mut()[..n as usize]).map_err(sys::win32_message)?;
                let o = (at - from) as usize;
                let r = &mut b.bytes_mut()[o..o + rs];
                if fixup(r) {
                    for (ty, a) in attributes(r) {
                        if ty == 0x80 && a[9] == 0 {
                            ext.extend(runs(a).ok_or("the table's own extents can't be read")?);
                        }
                    }
                }
            }
            i += len;
        }
    }
    ext.sort_by_key(|e| e.0);
    if ext.is_empty() || ext[0].0 != 0 {
        return Err("the table's own extents can't be read".into());
    }
    // the bitmap (small: a bit an entry); without it every entry is read
    let bits = match bitmap {
        Some((Some(v), _, _)) => Some(v),
        Some((None, runs, size)) if size > 0 && size < 1 << 30 => {
            let bytes = round_up(size, bpc.max(4096));
            Memory::commit(bytes as usize).and_then(|mut b| {
                read_stream(h, &runs, bpc, 0, &mut b.bytes_mut()[..bytes as usize]).ok()?;
                Some(b.bytes()[..size as usize].to_vec())
            })
        }
        _ => None,
    };
    Ok((ext, bits))
}

/// What to read of a table of `total` bytes: the parts holding entries in use (by the bitmap), a gap of less than
/// `gap` bytes read through (on a hard disk that is quicker than the seek around it), each part on `align` bytes
/// and in pieces of `chunk` bytes at most.
fn plan(total: u64, rs: u64, align: u64, bits: Option<&[u8]>, gap: u64, chunk: u64) -> Vec<(u64, u64)> {
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    let mut add = |s: u64, e: u64| {
        let (s, e) = (s / align * align, round_up(e, align).min(round_up(total, align)));
        match ranges.last_mut() {
            Some(last) if s <= last.1 + gap => last.1 = last.1.max(e),
            _ => ranges.push((s, e)),
        }
    };
    match bits {
        None => add(0, total),
        Some(b) => {
            let n = total / rs;
            let mut r = 0u64;
            while r < n {
                let byte = b.get((r / 8) as usize).copied().unwrap_or(0xFF);
                if r.is_multiple_of(8) && (byte == 0 || byte == 0xFF) {
                    let to = (r + 8).min(n);
                    if byte == 0xFF {
                        add(r * rs, to * rs);
                    }
                    r = to;
                    continue;
                }
                if byte & (1 << (r % 8)) != 0 {
                    add(r * rs, (r + 1) * rs);
                }
                r += 1;
            }
        }
    }
    let mut out = Vec::new();
    for (s, e) in ranges {
        let mut at = s;
        while at < e {
            let len = (e - at).min(chunk);
            out.push((at, len));
            at += len;
        }
    }
    out
}

/// Reads drive `letter`'s table and puts the tree together - of the whole drive, or of the folder whose file id
/// (entry + sequence << 48) is `folder`; `shown` = the root's name, `slow_seek` = a hard disk (two reads at once, gaps
/// read through) - else eight at once. Err = why it couldn't (not NTFS, no administrator rights, a read failed, the
/// folder isn't there any more: the caller lists the place instead).
pub fn read_drive(letter: char, shown: &WString, slow_seek: bool, folder: Option<u64>, p: &Progress) -> Result<Tree, String> {
    let t0 = std::time::Instant::now();
    let h = vol::open_volume(letter, true).map_err(sys::win32_message)?;
    let nd = vol::ntfs_data(&h).map_err(|_| "not an NTFS drive".to_string())?;
    let bpc = nd.bytes_per_cluster as u64;
    let rs = nd.record_size as u64;
    if !(512..=65536).contains(&rs) || !rs.is_power_of_two() || bpc == 0 || !bpc.is_power_of_two() || nd.bytes_per_sector == 0 {
        return Err("the drive's numbers look wrong".into());
    }
    let (extents, bits) = table_layout(&h, &nd)?;
    let mut total = nd.mft_valid.min(extents.iter().map(|e| (e.0 + e.2) * bpc).max().unwrap_or(0));
    total -= total % rs;
    let n_records = (total / rs) as usize;
    if n_records > u32::MAX as usize - 1 {
        return Err("too many entries".into());
    }
    let align = bpc.max(rs).max(nd.bytes_per_sector as u64).max(4096);
    let chunk = round_up(CHUNK, align);
    let (threads, gap) = if slow_seek { (2, 2 << 20) } else { (8, 64 << 10) };
    let parts = plan(total, rs, align, bits.as_deref(), gap, chunk);
    p.total.store(parts.iter().map(|x| x.1).sum(), Relaxed);
    let next = AtomicUsize::new(0);
    let failed: Mutex<Option<String>> = Mutex::new(None);
    let pieces: Vec<Mutex<Option<Piece>>> = (0..parts.len()).map(|_| Mutex::new(None)).collect();
    std::thread::scope(|sc| {
        for t in 0..threads.min(parts.len().max(1)) {
            let (next, failed, pieces, extents, parts, h0) = (&next, &failed, &pieces, &extents, &parts, &h);
            sc.spawn(move || {
                let own;
                let h = if t == 0 {
                    h0
                } else {
                    match vol::open_volume(letter, true) {
                        Ok(x) => {
                            own = x;
                            &own
                        }
                        Err(e) => {
                            *lock(failed) = Some(sys::win32_message(e));
                            return;
                        }
                    }
                };
                let Some(mut mem) = Memory::commit(chunk as usize) else {
                    *lock(failed) = Some("no memory".into());
                    return;
                };
                loop {
                    let i = next.fetch_add(1, Relaxed);
                    if i >= parts.len() || p.cancel.load(Relaxed) || lock(failed).is_some() {
                        return;
                    }
                    let (at, len) = parts[i];
                    let buf = &mut mem.bytes_mut()[..len as usize];
                    if let Err(e) = read_stream(h, extents, bpc, at, buf) {
                        *lock(failed) = Some(sys::win32_message(e));
                        return;
                    }
                    let mut piece = Piece::default();
                    let first = (at / rs) as u32;
                    let count = (len.min(total.saturating_sub(at)) / rs) as usize;
                    for k in 0..count {
                        let r = &mut buf[k * rs as usize..(k + 1) * rs as usize];
                        if &r[0..4] == b"FILE" && fixup(r) {
                            parse(r, first + k as u32, &mut piece);
                        }
                    }
                    *lock(&pieces[i]) = Some(piece);
                    p.read.fetch_add(len, Relaxed);
                }
            });
        }
    });
    if let Some(e) = lock(&failed).take() {
        return Err(e);
    }
    if p.cancel.load(Relaxed) {
        return Err("stopped".into());
    }
    let pieces: Vec<Piece> = pieces.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()).unwrap_or_default()).collect();
    p.read_ms.store(t0.elapsed().as_millis() as u64, Relaxed);
    let t1 = std::time::Instant::now();
    let t = build(shown, n_records, pieces, folder)?;
    p.build_ms.store(t1.elapsed().as_millis() as u64, Relaxed);
    Ok(t)
}

/// The tree from every entry's parts.
fn build(shown: &WString, n_records: usize, pieces: Vec<Piece>, folder: Option<u64>) -> Result<Tree, String> {
    // the entries in use, each at its number; extension entries' sizes and links go to the entry they belong to
    let mut pos = vec![NONE; n_records];
    let mut recs: Vec<Rec> = Vec::with_capacity(pieces.iter().map(|p| p.recs.len()).sum());
    for p in &pieces {
        for r in p.recs.iter().filter(|r| r.kind != EXTENSION) {
            if (r.frn as usize) < n_records {
                pos[r.frn as usize] = recs.len() as u32;
                recs.push(*r);
            }
        }
    }
    for p in &pieces {
        for e in p.recs.iter().filter(|r| r.kind == EXTENSION) {
            if let Some(&i) = pos.get(e.frn as usize)
                && i != NONE
            {
                let r = &mut recs[i as usize];
                if e.has_data && !r.has_data {
                    (r.size, r.alloc, r.has_data) = (e.size, e.alloc, true);
                }
                if e.reparse != 0 && r.reparse == 0 {
                    r.reparse = e.reparse;
                }
            }
        }
    }
    let rec = |frn: u32| pos.get(frn as usize).filter(|&&i| i != NONE).map(|&i| &recs[i as usize]);
    // whether a name's folder is the entry it says (and not an older one, deleted, whose number was used again)
    let parent_ok = |n: &Name| rec(n.parent).is_some_and(|p| p.kind == FOLDER && p.seq == n.parent_seq);

    // folders: one name each (the first), grouped by their folder
    let mut edges: Vec<(u32, u32, u32)> = Vec::new(); // (its folder, the folder, its name in edge_name)
    let mut named = vec![false; n_records];
    let mut edge_name: Vec<(u32, u32)> = Vec::new();
    for (pi, p) in pieces.iter().enumerate() {
        for (ni, n) in p.names.iter().enumerate() {
            if n.frn < FIRST_USER || named[n.frn as usize] || !rec(n.frn).is_some_and(|r| r.kind == FOLDER) || !parent_ok(n) {
                continue;
            }
            named[n.frn as usize] = true;
            edges.push((n.parent, n.frn, edge_name.len() as u32));
            edge_name.push((pi as u32, ni as u32));
        }
    }
    edges.sort_unstable_by_key(|e| e.0);
    let kids_of = |frn: u32| {
        let s = edges.partition_point(|e| e.0 < frn);
        let e = edges.partition_point(|e| e.0 <= frn);
        &edges[s..e]
    };

    let late = sys::now_file_time() + 864_000_000_000;
    let mut t = Tree::new(shown, false);
    t.dirs[0].flags = tree::LISTED;
    let mut tid = vec![NONE; n_records];
    // the root: the drive's, or the folder asked for (still the same folder: its entry wasn't used again since)
    let root = match folder {
        None => ROOT,
        Some(id) => {
            let frn = (id & 0xFFFF_FFFF_FFFF).min(u32::MAX as u64) as u32;
            if !rec(frn).is_some_and(|r| r.kind == FOLDER && r.seq == (id >> 48) as u16 && !is_link(r.reparse)) {
                return Err("the folder isn't in the drive's table any more".into());
            }
            frn
        }
    };
    let mut frn_of: Vec<u32> = vec![root];
    if (root as usize) < n_records {
        tid[root as usize] = 0;
    }
    // breadth first: a folder's number is always above its parent's
    let mut i = 0;
    while i < frn_of.len() {
        let pf = frn_of[i];
        let link = rec(pf).is_some_and(|r| is_link(r.reparse));
        if !link || i == 0 {
            for &(_, cf, en) in kids_of(pf) {
                if tid[cf as usize] != NONE {
                    continue;
                }
                let (pi, ni) = edge_name[en as usize];
                let n = &pieces[pi as usize].names[ni as usize];
                let r = rec(cf).copied().unwrap_or_default();
                let name = t.add_name(&pieces[pi as usize].text[n.at as usize..n.at as usize + n.len as usize]);
                let id = t.dirs.len() as u32;
                tid[cf as usize] = id;
                t.dirs.push(Dir {
                    parent: i as u32,
                    name,
                    files: (0, 0),
                    children: Vec::new(),
                    own: Sums::default(),
                    total: Sums::default(),
                    newest: if r.mtime <= late { r.mtime } else { 0 },
                    flags: tree::LISTED | if is_link(r.reparse) { tree::LINK } else { 0 },
                });
                t.dirs[i].children.push(id);
                frn_of.push(cf);
            }
        }
        i += 1;
    }

    // files: each name in a folder of the tree, grouped by folder
    let mut files: Vec<(u32, u32, u32)> = Vec::new(); // (folder, piece, name index)
    for (pi, p) in pieces.iter().enumerate() {
        for (ni, n) in p.names.iter().enumerate() {
            if n.frn < FIRST_USER || (n.parent as usize) >= n_records {
                continue;
            }
            let d = tid[n.parent as usize];
            if d == NONE || !rec(n.frn).is_some_and(|r| r.kind == FILE) || !parent_ok(n) {
                continue;
            }
            files.push((d, pi as u32, ni as u32));
        }
    }
    files.sort_by_key(|f| f.0);
    t.files.reserve(files.len());
    for (k, &(d, pi, ni)) in files.iter().enumerate() {
        let p = &pieces[pi as usize];
        let n = &p.names[ni as usize];
        let r = rec(n.frn).copied().unwrap_or_default();
        let text = &p.text[n.at as usize..n.at as usize + n.len as usize];
        let (at, len) = t.add_name(text);
        let ext = t.ext_id(tree::ext_key(text));
        let dir = &mut t.dirs[d as usize];
        if dir.files.1 == 0 {
            dir.files.0 = k as u32;
        }
        dir.files.1 += 1;
        dir.own.files += 1;
        dir.own.bytes += r.size;
        dir.own.alloc += r.alloc;
        if r.mtime <= late {
            dir.newest = dir.newest.max(r.mtime);
        }
        t.files.push(File { size: r.size, alloc: r.alloc, mtime: r.mtime, name_at: at, dir: d, name_len: len, ext });
    }
    // the totals, from the deepest folders up (each folder's total already has its subfolders' in it)
    for d in (0..t.dirs.len()).rev() {
        let dir = &mut t.dirs[d];
        dir.own.dirs = dir.children.len() as u64;
        let own = dir.own;
        dir.total.add(&own);
        let (tot, newest, parent) = (dir.total, dir.newest, dir.parent);
        if parent != NONE {
            let p = &mut t.dirs[parent as usize];
            p.total.add(&tot);
            p.newest = p.newest.max(newest);
        }
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_lists() {
        // a run list: 0x21 = 1 length byte, 2 offset bytes; 0x18 clusters at 0x5634; then 0x31: 0x10 clusters 0x-100
        // further back (negative)
        let mut a = vec![0u8; 64];
        a[8] = 1; // non-resident
        a[32] = 64; // the runs start here
        a.extend_from_slice(&[0x21, 0x18, 0x34, 0x56, 0x21, 0x10, 0x00, 0xFF, 0x01, 0x05, 0x00]);
        let r = runs(&a).unwrap();
        assert_eq!(r, vec![(0, 0x5634, 0x18), (0x18, 0x5534, 0x10)], "a hole (no offset) is left out");
    }

    fn resident(ty: u32, v: &[u8]) -> Vec<u8> {
        let len = (24 + v.len()).div_ceil(8) * 8;
        let mut a = vec![0u8; len];
        a[0..4].copy_from_slice(&ty.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[16..20].copy_from_slice(&(v.len() as u32).to_le_bytes());
        a[20..22].copy_from_slice(&24u16.to_le_bytes());
        a[24..24 + v.len()].copy_from_slice(v);
        a
    }

    fn name(parent: u32, parent_seq: u16, n: &str, ns: u8) -> Vec<u8> {
        let u: Vec<u16> = n.encode_utf16().collect();
        let mut v = vec![0u8; 66 + 2 * u.len()];
        v[0..8].copy_from_slice(&(parent as u64 | (parent_seq as u64) << 48).to_le_bytes());
        v[64] = u.len() as u8;
        v[65] = ns;
        for (i, c) in u.iter().enumerate() {
            v[66 + 2 * i..68 + 2 * i].copy_from_slice(&c.to_le_bytes());
        }
        resident(0x30, &v)
    }

    fn data(size: u64, alloc: u64) -> Vec<u8> {
        let mut a = vec![0u8; 72];
        a[0..4].copy_from_slice(&0x80u32.to_le_bytes());
        a[4..8].copy_from_slice(&72u32.to_le_bytes());
        a[8] = 1;
        a[32..34].copy_from_slice(&64u16.to_le_bytes());
        a[40..48].copy_from_slice(&alloc.to_le_bytes());
        a[48..56].copy_from_slice(&size.to_le_bytes());
        a[64..69].copy_from_slice(&[0x21, 0x02, 0x00, 0x10, 0x00]);
        a
    }

    fn info(mtime: i64) -> Vec<u8> {
        let mut v = vec![0u8; 72];
        v[8..16].copy_from_slice(&mtime.to_le_bytes());
        resident(0x10, &v)
    }

    /// An entry as NTFS writes it (its fixups in place), taken apart into `piece`.
    fn entry(piece: &mut Piece, frn: u32, seq: u16, folder: bool, attrs: &[Vec<u8>]) {
        let mut r = vec![0u8; 1024];
        r[0..4].copy_from_slice(b"FILE");
        r[4..6].copy_from_slice(&48u16.to_le_bytes());
        r[6..8].copy_from_slice(&3u16.to_le_bytes());
        r[16..18].copy_from_slice(&seq.to_le_bytes());
        r[20..22].copy_from_slice(&56u16.to_le_bytes());
        r[22..24].copy_from_slice(&(1u16 | if folder { 2 } else { 0 }).to_le_bytes());
        let mut at = 56;
        for a in attrs {
            r[at..at + a.len()].copy_from_slice(a);
            at += a.len();
        }
        r[at..at + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        r[24..28].copy_from_slice(&((at + 8) as u32).to_le_bytes());
        r[28..32].copy_from_slice(&1024u32.to_le_bytes());
        // the fixups: the last two bytes of each 512 kept in the update sequence, a check value in their place
        r[48..50].copy_from_slice(&[0x55, 0x66]);
        let (a, b) = ([r[510], r[511]], [r[1022], r[1023]]);
        r[50..52].copy_from_slice(&a);
        r[52..54].copy_from_slice(&b);
        r[510..512].copy_from_slice(&[0x55, 0x66]);
        r[1022..1024].copy_from_slice(&[0x55, 0x66]);
        assert!(fixup(&mut r));
        parse(&r, frn, piece);
    }

    /// Entries taken apart and the tree put together: folders under their folder, every name of a file (not its
    /// short 8.3 name), small files kept inside their entry, NTFS's own files left out, a name whose folder entry was
    /// used again for something else dropped.
    #[test]
    fn entries_make_the_tree() {
        let t = build(&WString::from(r"T:\"), 20, vec![sample()], None).unwrap();
        assert_eq!(t.dirs.len(), 2);
        assert_eq!(t.dir_name(1).to_string_lossy(), "Docs");
        let mut files: Vec<(String, u64, u64)> = (0..t.files.len()).map(|i| (t.file_path(&t.files[i]).to_string_lossy(), t.files[i].size, t.files[i].alloc)).collect();
        files.sort();
        assert_eq!(
            files,
            vec![(r"T:\Docs\a.txt".into(), 5000, 8192), (r"T:\link.txt".into(), 5000, 8192), (r"T:\s.ini".into(), 10, 16)]
        );
        assert_eq!(t.dirs[0].total, Sums { bytes: 10010, alloc: 16400, files: 3, dirs: 1 });
        assert_eq!(t.dirs[0].own, Sums { bytes: 5010, alloc: 8208, files: 2, dirs: 1 });
        assert_eq!(t.dirs[1].newest, 300, "a folder is as new as what is in it");
        assert_eq!(t.exts[t.files[t.files_of(1).next().unwrap()].ext as usize].to_string_lossy(), "txt");

        // one folder of the drive: by its file id (entry 16, sequence 2)
        let t = build(&WString::from(r"T:\Docs"), 20, vec![sample()], Some(16 | 2 << 48)).unwrap();
        assert_eq!((t.dirs.len(), t.files.len()), (1, 1));
        assert_eq!(t.file_path(&t.files[0]).to_string_lossy(), r"T:\Docs\a.txt");
        assert_eq!(t.dirs[0].total, Sums { bytes: 5000, alloc: 8192, files: 1, dirs: 0 });
        assert!(build(&WString::from(r"T:\Docs"), 20, vec![sample()], Some(16 | 1 << 48)).is_err(), "an entry used again since");
        assert!(build(&WString::from(r"T:\s.ini"), 20, vec![sample()], Some(18 | 1 << 48)).is_err(), "not a folder");
    }

    /// A drive: Docs (16) with a.txt (17, also linked at the root), s.ini (18, resident), and old.bin (19) whose
    /// parent is an earlier entry 16.
    fn sample() -> Piece {
        let mut p = Piece::default();
        entry(&mut p, 5, 5, true, &[info(1), name(5, 5, ".", 3)]);
        entry(&mut p, 3, 3, false, &[info(1), name(5, 5, "$Volume", 3), data(4096, 4096)]);
        entry(&mut p, 16, 2, true, &[info(100), name(5, 5, "Docs", 1), name(5, 5, "DOCS~1", 2)]);
        entry(&mut p, 17, 1, false, &[info(300), name(16, 2, "a.txt", 1), name(16, 2, "A~1.TXT", 2), name(5, 5, "link.txt", 1), data(5000, 8192)]);
        entry(&mut p, 18, 1, false, &[info(200), name(5, 5, "s.ini", 3), resident(0x80, &[7u8; 10])]);
        entry(&mut p, 19, 1, false, &[info(900), name(16, 1, "old.bin", 3), data(1 << 20, 1 << 20)]);
        p
    }

    #[test]
    fn fixups() {
        let mut r = vec![0u8; 1024];
        r[0..4].copy_from_slice(b"FILE");
        r[4] = 48; // update sequence at 48, 3 entries
        r[6] = 3;
        r[48] = 0xAB;
        r[49] = 0xCD;
        r[50] = 1;
        r[51] = 2;
        r[52] = 3;
        r[53] = 4;
        r[510] = 0xAB;
        r[511] = 0xCD;
        r[1022] = 0xAB;
        r[1023] = 0xCD;
        assert!(fixup(&mut r));
        assert_eq!((r[510], r[511], r[1022], r[1023]), (1, 2, 3, 4));
        r[510] = 9;
        r[1022] = 0xAB;
        r[1023] = 0xCD;
        assert!(!fixup(&mut r), "a torn entry");
    }
}
