//! Force delete's Windows calls (ported from the user's ChocoPlus ForceDelete.cs): files and folders opened by the
//! NT API relative to their folder (no path length limit, odd names like "nul" or "name." work, links are never
//! followed, cloud files are never downloaded), deleted the POSIX way (the name goes at once even while another program
//! still has it open); taking ownership; the programs that hold a file and closing their handles on it; deleting at
//! the next restart.

use core::ffi::c_void;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::Foundation::HANDLE;

use crate::wstr::WString;

pub type Status = i32;

pub const NO_MORE_FILES: Status = 0x8000_0006u32 as i32;
pub const BUFFER_OVERFLOW: Status = 0x8000_0005u32 as i32;
pub const INVALID_INFO_CLASS: Status = 0xC000_0003u32 as i32;
pub const INFO_LENGTH_MISMATCH: Status = 0xC000_0004u32 as i32;
pub const INVALID_PARAMETER: Status = 0xC000_000Du32 as i32;
pub const NO_SUCH_FILE: Status = 0xC000_000Fu32 as i32;
pub const INVALID_DEVICE_REQUEST: Status = 0xC000_0010u32 as i32;
pub const ACCESS_DENIED: Status = 0xC000_0022u32 as i32;
pub const DISK_CORRUPT: Status = 0xC000_0032u32 as i32;
pub const NAME_INVALID: Status = 0xC000_0033u32 as i32;
pub const NAME_NOT_FOUND: Status = 0xC000_0034u32 as i32;
pub const PATH_NOT_FOUND: Status = 0xC000_003Au32 as i32;
pub const SHARING_VIOLATION: Status = 0xC000_0043u32 as i32;
pub const DELETE_PENDING: Status = 0xC000_0056u32 as i32;
pub const WRITE_PROTECTED: Status = 0xC000_00A2u32 as i32;
pub const NOT_SUPPORTED: Status = 0xC000_00BBu32 as i32;
pub const DIRECTORY_NOT_EMPTY: Status = 0xC000_0101u32 as i32;
pub const FILE_CORRUPT: Status = 0xC000_0102u32 as i32;
pub const NAME_TOO_LONG: Status = 0xC000_0106u32 as i32;
pub const CANNOT_DELETE: Status = 0xC000_0121u32 as i32;
pub const FILE_DELETED: Status = 0xC000_0123u32 as i32;

// access
pub const DELETE: u32 = 0x10000;
pub const READ_CONTROL: u32 = 0x20000;
pub const WRITE_DAC: u32 = 0x40000;
pub const WRITE_OWNER: u32 = 0x80000;
pub const SYNCHRONIZE: u32 = 0x100000;
pub const LIST: u32 = 0x1;
pub const ADD_FILE: u32 = 0x2;
pub const ADD_SUBDIR: u32 = 0x4;
pub const TRAVERSE: u32 = 0x20;
pub const READ_ATTR: u32 = 0x80;
pub const WRITE_ATTR: u32 = 0x100;
// options
pub const O_DIR: u32 = 0x1;
pub const O_SYNC: u32 = 0x20;
pub const O_BACKUP: u32 = 0x4000;
pub const O_REPARSE: u32 = 0x200000;
pub const O_NORECALL: u32 = 0x400000;
/// ignore permissions (with the backup / restore rights), never follow links, never download cloud files
pub const OPTS: u32 = O_SYNC | O_BACKUP | O_REPARSE | O_NORECALL;
// attributes
pub const A_HIDDEN: u32 = 0x2;
pub const A_SYSTEM: u32 = 0x4;
pub const A_DIR: u32 = 0x10;
pub const A_REPARSE: u32 = 0x400;
pub const A_NORMAL: u32 = 0x80;

#[repr(C)]
struct UnicodeString {
    len: u16,
    max: u16,
    buf: *const u16,
}

#[repr(C)]
struct ObjectAttributes {
    len: u32,
    root: isize,
    name: *const UnicodeString,
    attrs: u32,
    sd: *const c_void,
    qos: *const c_void,
}

#[repr(C)]
struct IoStatusBlock {
    status: isize,
    info: usize,
}

#[repr(C, packed(4))]
struct TokenPrivileges {
    count: u32,
    luid: i64,
    attrs: u32,
}

#[repr(C)]
struct ByHandleFileInformation {
    attrs: u32,
    times: [u32; 6],
    volume: u32,
    size_high: u32,
    size_low: u32,
    links: u32,
    index_high: u32,
    index_low: u32,
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtCreateFile(h: *mut isize, access: u32, oa: *const ObjectAttributes, io: *mut IoStatusBlock, alloc: *const i64, attrs: u32, share: u32, disposition: u32, options: u32, ea: *const c_void, ea_len: u32) -> Status;
    fn NtClose(h: isize) -> Status;
    // declared as sys::io declares them (one declaration per name)
    fn NtSetInformationFile(h: HANDLE, iosb: *mut [usize; 2], info: *const c_void, len: u32, class: i32) -> i32;
    fn NtQueryInformationFile(h: HANDLE, iosb: *mut [usize; 2], info: *mut c_void, len: u32, class: i32) -> i32;
    fn NtQueryDirectoryFile(h: isize, ev: isize, apc: *const c_void, ctx: *const c_void, io: *mut IoStatusBlock, buf: *mut c_void, len: u32, class: i32, single: u8, name: *const UnicodeString, restart: u8) -> Status;
    fn NtSetSecurityObject(h: isize, info: u32, sd: *const c_void) -> Status;
    fn NtQuerySystemInformation(class: i32, buf: *mut c_void, len: u32, need: *mut u32) -> Status;
    fn NtQueryObject(h: isize, class: i32, buf: *mut c_void, len: u32, need: *mut u32) -> Status;
    fn NtFsControlFile(h: isize, ev: isize, apc: *const c_void, ctx: *const c_void, io: *mut IoStatusBlock, code: u32, inb: *const c_void, in_len: u32, outb: *mut c_void, out_len: u32) -> Status;
    fn RtlNtStatusToDosError(st: Status) -> u32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn GetCurrentProcessId() -> u32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn CloseHandle(h: isize) -> i32;
    fn TerminateProcess(h: isize, code: u32) -> i32;
    fn WaitForSingleObject(h: isize, ms: u32) -> u32;
    fn QueryFullProcessImageNameW(h: isize, flags: u32, buf: *mut u16, size: *mut u32) -> i32;
    fn DuplicateHandle(src_proc: isize, src: isize, dst_proc: isize, dst: *mut isize, access: u32, inherit: i32, options: u32) -> i32;
    fn GetFileType(h: isize) -> u32;
    fn GetFileInformationByHandle(h: isize, info: *mut ByHandleFileInformation) -> i32;
    fn GetFinalPathNameByHandleW(h: isize, buf: *mut u16, len: u32, flags: u32) -> u32;
    fn GetVolumePathNamesForVolumeNameW(vol: *const u16, buf: *mut u16, len: u32, ret: *mut u32) -> i32;
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    fn LocalFree(h: *mut c_void) -> *mut c_void;
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *const c_void, disposition: u32, flags: u32, template: isize) -> isize;
    fn CreateEventW(sa: *const c_void, manual: i32, initial: i32, name: *const u16) -> isize;
}

#[link(name = "advapi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn OpenProcessToken(proc: isize, access: u32, token: *mut isize) -> i32;
    fn LookupPrivilegeValueW(system: *const u16, name: *const u16, luid: *mut i64) -> i32;
    fn AdjustTokenPrivileges(token: isize, disable_all: i32, new: *const TokenPrivileges, len: u32, prev: *mut c_void, ret: *mut u32) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl: *const u16, rev: u32, sd: *mut *mut c_void, size: *mut u32) -> i32;
}

/// An open NT handle (closed when dropped).
pub struct NtHandle(isize);

unsafe impl Send for NtHandle {}
unsafe impl Sync for NtHandle {}

impl Drop for NtHandle {
    fn drop(&mut self) {
        if self.0 != 0 && self.0 != -1 {
            unsafe {
                NtClose(self.0);
            }
        }
    }
}

/// One entry of a folder.
pub struct NtEntry {
    pub name: Vec<u16>,
    pub attrs: u32,
    pub tag: u32,
    pub size: u64,
}

impl NtEntry {
    pub fn is_dir(&self) -> bool {
        self.attrs & A_DIR != 0
    }
    /// A junction / symbolic link / mount point: only the link itself goes, never what it points to.
    pub fn is_link(&self) -> bool {
        is_link(self.attrs, self.tag)
    }
}

pub fn is_link(attrs: u32, tag: u32) -> bool {
    attrs & A_REPARSE != 0 && tag & 0x2000_0000 != 0
}

/// A link itself (a junction, a folder symbolic link, a mount point): what it is and where it leads.
#[derive(Clone, Debug)]
pub struct LinkInfo {
    pub attrs: u32,
    /// "C:\ProgramData"; a mount point: its drive ("E:\"), or "a drive without a letter"; None: it couldn't be read
    pub target: Option<String>,
}

impl LinkInfo {
    /// One of Windows' own links ("C:\Users\All Users" to C:\ProgramData, "Default User", "My Documents",
    /// "Application Data"...): Windows makes them hidden and system, and programs still find their files through them.
    pub fn windows_own(&self) -> bool {
        self.attrs & (A_HIDDEN | A_SYSTEM) == A_HIDDEN | A_SYSTEM
    }
}

/// Reads the link at `path` itself, never what it leads to. None: it isn't there, or it isn't a link. Opened without
/// SYNCHRONIZE: Windows' own links deny that to everyone, so programs that open them as folders can't list through
/// them.
pub fn link_info(path: &str) -> Option<LinkInfo> {
    let h = open_path(path, READ_ATTR, O_BACKUP | O_REPARSE).ok()?;
    // FILE_ATTRIBUTE_TAG_INFORMATION: its attributes and its reparse tag
    let mut info = [0u32; 2];
    let mut io = [0usize; 2];
    let st = unsafe { NtQueryInformationFile(HANDLE(h.0 as *mut c_void), &mut io, info.as_mut_ptr() as *mut c_void, 8, 35) };
    if st < 0 || !is_link(info[0], info[1]) {
        return None;
    }
    let target = reparse_data(&h).and_then(|b| link_target(&b, path));
    Some(LinkInfo { attrs: info[0], target })
}

/// The reparse data of an open link (FSCTL_GET_REPARSE_POINT).
fn reparse_data(h: &NtHandle) -> Option<Vec<u8>> {
    const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
    const PENDING: Status = 0x103;
    const MAX: usize = 16 * 1024;
    // the handle isn't synchronous (no SYNCHRONIZE): an event tells when the answer is there
    let ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if ev == 0 {
        return None;
    }
    let mut buf = vec![0u64; MAX / 8];
    let mut io = IoStatusBlock { status: 0, info: 0 };
    let mut st = unsafe {
        NtFsControlFile(h.0, ev, std::ptr::null(), std::ptr::null(), &mut io, FSCTL_GET_REPARSE_POINT, std::ptr::null(), 0, buf.as_mut_ptr() as *mut c_void, MAX as u32)
    };
    if st == PENDING {
        // until it is answered: the buffer must outlive the call
        unsafe { WaitForSingleObject(ev, u32::MAX) };
        st = io.status as Status;
    }
    unsafe { CloseHandle(ev) };
    if st < 0 {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, io.info.min(MAX)) };
    Some(bytes.to_vec())
}

/// Where a link's reparse data (REPARSE_DATA_BUFFER) leads, as a path to show. `link` = the link's own path (a
/// relative symbolic link leads from its folder).
pub fn link_target(b: &[u8], link: &str) -> Option<String> {
    let u32_at = |at: usize| b.get(at..at + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    let u16_at = |at: usize| b.get(at..at + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as usize);
    // a junction / mount point, or a symbolic link (its flags: 1 = relative); the names follow
    let (base, relative) = match u32_at(0)? {
        0xA000_0003 => (16, false),
        0xA000_000C => (20, u32_at(16)? & 1 != 0),
        _ => return None,
    };
    let name = |off: usize, len: usize| -> Option<String> {
        let s = b.get(base + off..base + off + len)?;
        let w: Vec<u16> = s.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        Some(String::from_utf16_lossy(&w))
    };
    let sub = name(u16_at(8)?, u16_at(10)?)?;
    let print = name(u16_at(12)?, u16_at(14)?)?;
    let t = if print.is_empty() { sub } else { print };
    if t.is_empty() {
        return None;
    }
    if relative {
        let link = link.strip_prefix(r"\\?\").unwrap_or(link);
        let joined = if t.starts_with('\\') {
            // "\x": from the root of the link's own drive
            format!("{}{t}", link.get(..2)?)
        } else {
            format!(r"{}\{t}", link.trim_end_matches('\\').rsplit_once('\\').map(|(p, _)| p)?)
        };
        // ".." and "." worked out, as Windows does when it follows the link (never above the drive or the share)
        let (prefix, rest, keep) = match joined.strip_prefix(r"\\") {
            Some(r) => (r"\\", r, 2),
            None => ("", joined.as_str(), 1),
        };
        let mut parts: Vec<&str> = Vec::new();
        for part in rest.split('\\') {
            match part {
                "" | "." => {}
                ".." => {
                    if parts.len() > keep {
                        parts.pop();
                    }
                }
                p => parts.push(p),
            }
        }
        let s = format!("{prefix}{}", parts.join(r"\"));
        return Some(if s.len() == 2 && s.ends_with(':') { s + r"\" } else { s });
    }
    let t = if let Some(r) = t.strip_prefix(r"\??\UNC\") {
        format!(r"\\{r}")
    } else if let Some(r) = t.strip_prefix(r"\??\").or_else(|| t.strip_prefix(r"\\?\")) {
        r.to_string()
    } else {
        t
    };
    // a mount point of a whole drive: "Volume{...}\"
    if t.starts_with("Volume{") {
        let vol = format!(r"\\?\{}", if t.ends_with('\\') { t.clone() } else { format!(r"{t}\") });
        return Some(letter_of(&vol).unwrap_or_else(|| "a drive without a letter".into()));
    }
    let keep = if t.len() == 3 && t.as_bytes()[1] == b':' { 3 } else { 1 };
    let mut t = t;
    while t.len() > keep && t.ends_with('\\') {
        t.pop();
    }
    Some(t)
}

/// Already gone (deleted meanwhile, or never there).
pub fn gone(st: Status) -> bool {
    matches!(st, NAME_NOT_FOUND | PATH_NOT_FOUND | DELETE_PENDING | FILE_DELETED | NO_SUCH_FILE)
}

/// The text Windows has for an NT status.
pub fn message(st: Status) -> String {
    let code = unsafe { RtlNtStatusToDosError(st) };
    super::win32_message(code)
}

/// "C:\x" / "\\?\C:\x" / "\\server\share\x" as the NT API names it ("\??\C:\x", "\??\UNC\server\share\x").
pub fn nt_path(p: &str) -> String {
    if let Some(r) = p.strip_prefix(r"\\?\UNC\") {
        return format!(r"\??\UNC\{r}");
    }
    if let Some(r) = p.strip_prefix(r"\\?\") {
        return format!(r"\??\{r}");
    }
    if let Some(r) = p.strip_prefix(r"\\") {
        return format!(r"\??\UNC\{r}");
    }
    format!(r"\??\{p}")
}

/// Opens (disposition 1) or creates (2 / 3) `name` under the open folder `root` (None: `name` is a whole NT path).
pub fn create(root: Option<&NtHandle>, name: &[u16], access: u32, options: u32, disposition: u32, attrs: u32, sd: *const c_void) -> Result<NtHandle, Status> {
    if name.is_empty() || name.len() > 32_000 {
        return Err(NAME_INVALID);
    }
    // "no recall" is for files only (a folder: invalid parameter)
    let options = if options & O_DIR != 0 { options & !O_NORECALL } else { options };
    let us = UnicodeString { len: (name.len() * 2) as u16, max: (name.len() * 2) as u16, buf: name.as_ptr() };
    let oa = ObjectAttributes {
        len: size_of::<ObjectAttributes>() as u32,
        root: root.map(|r| r.0).unwrap_or(0),
        name: &us,
        attrs: 0x40, // OBJ_CASE_INSENSITIVE
        sd,
        qos: std::ptr::null(),
    };
    let mut io = IoStatusBlock { status: 0, info: 0 };
    let mut h: isize = 0;
    let st = unsafe { NtCreateFile(&mut h, access, &oa, &mut io, std::ptr::null(), attrs, 7, disposition, options, std::ptr::null(), 0) };
    if st < 0 { Err(st) } else { Ok(NtHandle(h)) }
}

pub fn open(root: Option<&NtHandle>, name: &[u16], access: u32, options: u32) -> Result<NtHandle, Status> {
    create(root, name, access, options, 1, 0, std::ptr::null())
}

/// Opens a whole path (C:\x, \\?\C:\x, \\server\share\x).
pub fn open_path(path: &str, access: u32, options: u32) -> Result<NtHandle, Status> {
    let w: Vec<u16> = nt_path(path).encode_utf16().collect();
    open(None, &w, access, options)
}

fn set_info(h: &NtHandle, class: i32, data: &[u8]) -> Status {
    let mut io = [0usize; 2];
    // 8-byte aligned (the structures hold handles and 64-bit numbers)
    let mut buf = vec![0u64; data.len().div_ceil(8).max(1)];
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), buf.as_mut_ptr() as *mut u8, data.len());
        NtSetInformationFile(HANDLE(h.0 as *mut c_void), &mut io, buf.as_ptr() as *const c_void, data.len() as u32, class)
    }
}

/// FILE_BASIC_INFORMATION with the times left as they are.
pub fn set_attributes(h: &NtHandle, attrs: u32) -> Status {
    let mut b = [0u8; 40];
    b[32..36].copy_from_slice(&(if attrs == 0 { A_NORMAL } else { attrs }).to_le_bytes());
    set_info(h, 4, &b)
}

pub fn query_attr_tag(h: &NtHandle) -> Option<(u32, u32)> {
    let mut io = [0usize; 2];
    let mut b = [0u32; 2];
    let st = unsafe { NtQueryInformationFile(HANDLE(h.0 as *mut c_void), &mut io, b.as_mut_ptr() as *mut c_void, 8, 35) };
    (st >= 0).then_some((b[0], b[1]))
}

pub fn query_size(h: &NtHandle) -> u64 {
    let mut io = [0usize; 2];
    let mut b = [0i64; 3];
    let st = unsafe { NtQueryInformationFile(HANDLE(h.0 as *mut c_void), &mut io, b.as_mut_ptr() as *mut c_void, 24, 5) };
    if st >= 0 { b[1].max(0) as u64 } else { 0 }
}

fn unsupported(st: Status) -> bool {
    matches!(st, INVALID_PARAMETER | INVALID_INFO_CLASS | NOT_SUPPORTED | INVALID_DEVICE_REQUEST)
}

fn dispose_once(h: &NtHandle) -> Status {
    // DELETE | POSIX_SEMANTICS | IGNORE_READONLY (Windows 10 1809+), then without IGNORE_READONLY (1607 - 1803), then
    // the old way (FAT, exFAT, network drives)
    let st = set_info(h, 64, &(0x1u32 | 0x2 | 0x10).to_le_bytes());
    if !unsupported(st) {
        return st;
    }
    let st = set_info(h, 64, &(0x1u32 | 0x2).to_le_bytes());
    if !unsupported(st) {
        return st;
    }
    set_info(h, 13, &[1u8])
}

/// Deletes the open item (opened with DELETE access); read-only / system items lose those attributes first.
pub fn dispose(h: &NtHandle) -> Status {
    let st = dispose_once(h);
    if (st == CANNOT_DELETE || st == ACCESS_DENIED) && set_attributes(h, A_NORMAL) >= 0 {
        return dispose_once(h);
    }
    st
}

/// Renames the open item: into the open folder `new_root` (same drive), or in place (None + a plain name).
pub fn rename(h: &NtHandle, new_root: Option<&NtHandle>, new_name: &[u16], replace: bool) -> Status {
    // FILE_RENAME_INFORMATION (x64): ReplaceIfExists at 0, RootDirectory at 8, FileNameLength at 16, FileName at 20
    let mut b = vec![0u8; 20 + new_name.len() * 2 + 2];
    b[0] = replace as u8;
    b[8..16].copy_from_slice(&(new_root.map(|r| r.0).unwrap_or(0) as i64).to_le_bytes());
    b[16..20].copy_from_slice(&((new_name.len() * 2) as u32).to_le_bytes());
    for (i, c) in new_name.iter().enumerate() {
        b[20 + i * 2..22 + i * 2].copy_from_slice(&c.to_le_bytes());
    }
    set_info(h, 10, &b)
}

/// Every entry of an open folder (opened with LIST access) except "." and "..".
pub fn list(dir: &NtHandle, out: &mut Vec<NtEntry>) -> Status {
    const SIZE: usize = 128 * 1024;
    let mut buf = vec![0u64; SIZE / 8];
    let mut restart = 1u8;
    loop {
        let mut io = IoStatusBlock { status: 0, info: 0 };
        let st = unsafe { NtQueryDirectoryFile(dir.0, 0, std::ptr::null(), std::ptr::null(), &mut io, buf.as_mut_ptr() as *mut c_void, SIZE as u32, 2, 0, std::ptr::null(), restart) };
        restart = 0;
        if st == NO_MORE_FILES || st == NO_SUCH_FILE {
            return 0;
        }
        if st < 0 {
            return st;
        }
        let base = buf.as_ptr() as *const u8;
        let mut off = 0usize;
        loop {
            if off + 68 > SIZE {
                break;
            }
            let rd32 = |at: usize| unsafe { std::ptr::read_unaligned(base.add(off + at) as *const u32) };
            let next = rd32(0) as usize;
            let name_bytes = rd32(60) as usize;
            if off + 68 + name_bytes > SIZE {
                break;
            }
            let name = unsafe { std::slice::from_raw_parts(base.add(off + 68) as *const u16, name_bytes / 2) };
            if name != [b'.' as u16] && name != [b'.' as u16, b'.' as u16] {
                let attrs = rd32(56);
                let size = unsafe { std::ptr::read_unaligned(base.add(off + 40) as *const i64) }.max(0) as u64;
                out.push(NtEntry { name: name.to_vec(), attrs, tag: if attrs & A_REPARSE != 0 { rd32(64) } else { 0 }, size });
            }
            if next == 0 {
                break;
            }
            off += next;
        }
    }
}

/// A security descriptor from its SDDL text (freed when dropped).
pub struct Sd(*mut c_void);

impl Sd {
    pub fn new(sddl: &str) -> Option<Sd> {
        let w: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sd: *mut c_void = std::ptr::null_mut();
        let ok = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w.as_ptr(), 1, &mut sd, std::ptr::null_mut()) };
        (ok != 0 && !sd.is_null()).then_some(Sd(sd))
    }
    pub fn ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for Sd {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

/// Owner = Administrators, full control for Administrators and SYSTEM only (SYSTEM removes it at restart): what
/// Windows' own rules allowed to hold it back goes. Needs the handle opened with WRITE_DAC | WRITE_OWNER.
pub fn set_for_delete(h: &NtHandle, is_dir: bool) -> bool {
    let sddl = if is_dir { "O:BAD:P(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)" } else { "O:BAD:P(A;;FA;;;BA)(A;;FA;;;SY)" };
    let Some(sd) = Sd::new(sddl) else { return false };
    // OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION
    unsafe { NtSetSecurityObject(h.0, 1 | 4, sd.ptr()) >= 0 }
}

/// "\\?\Volume{guid}\" of the drive an open item is on.
pub fn volume_of(h: &NtHandle) -> Option<String> {
    let mut buf = vec![0u16; 2048];
    // VOLUME_NAME_GUID | FILE_NAME_OPENED
    let mut n = unsafe { GetFinalPathNameByHandleW(h.0, buf.as_mut_ptr(), buf.len() as u32, 0x9) } as usize;
    if n == 0 || n >= buf.len() {
        buf = vec![0u16; 33000];
        n = unsafe { GetFinalPathNameByHandleW(h.0, buf.as_mut_ptr(), buf.len() as u32, 0x1) } as usize;
    }
    if n == 0 || n >= buf.len() {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..n]);
    let i = s.find("}\\")?;
    Some(s[..i + 2].to_string())
}

/// "C:\" for a volume, when it has a letter.
pub fn letter_of(volume: &str) -> Option<String> {
    let v: Vec<u16> = volume.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 1024];
    let mut ret = 0u32;
    if unsafe { GetVolumePathNamesForVolumeNameW(v.as_ptr(), buf.as_mut_ptr(), buf.len() as u32, &mut ret) } == 0 {
        return None;
    }
    String::from_utf16_lossy(&buf[..(ret as usize).min(buf.len())]).split('\0').find(|s| s.len() == 3 && s.as_bytes()[1] == b':').map(|s| s.to_string())
}

/// Windows deletes it at the next restart (MOVEFILE_DELAY_UNTIL_REBOOT; administrators only).
pub fn delete_at_restart(long_path: &str) -> bool {
    let w: Vec<u16> = long_path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { MoveFileExW(w.as_ptr(), std::ptr::null(), 4) != 0 }
}

/// The backup, restore, take-ownership, security and debug rights of an administrator, switched on for this process
/// (nothing happens without them).
pub fn enable_privileges() {
    unsafe {
        let mut tok: isize = 0;
        // TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY
        if OpenProcessToken(GetCurrentProcess(), 0x28, &mut tok) == 0 {
            return;
        }
        for name in ["SeBackupPrivilege", "SeRestorePrivilege", "SeTakeOwnershipPrivilege", "SeSecurityPrivilege", "SeDebugPrivilege"] {
            let w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let mut luid = 0i64;
            if LookupPrivilegeValueW(std::ptr::null(), w.as_ptr(), &mut luid) == 0 {
                continue;
            }
            let tp = TokenPrivileges { count: 1, luid, attrs: 2 };
            AdjustTokenPrivileges(tok, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut());
        }
        CloseHandle(tok);
    }
}

// ---------- programs ----------

pub fn own_pid() -> u32 {
    unsafe { GetCurrentProcessId() }
}

/// A process's .exe (None when Windows doesn't say).
pub fn image_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(0x1000, 0, pid); // PROCESS_QUERY_LIMITED_INFORMATION
        if h == 0 {
            return None;
        }
        let mut buf = vec![0u16; 32768];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0;
        CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// Every process (but this one): its id and its .exe's name.
pub fn processes() -> Vec<(u32, String)> {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    let mut out = Vec::new();
    let me = own_pid();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            if e.th32ProcessID > 4 && e.th32ProcessID != me {
                out.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    out
}

pub fn process_name(pid: u32) -> String {
    processes().into_iter().find(|p| p.0 == pid).map(|p| p.1).unwrap_or_else(|| format!("PID {pid}"))
}

/// Ends a process and waits up to 8 s for it to be gone.
pub fn kill(pid: u32) -> bool {
    unsafe {
        let h = OpenProcess(0x1 | 0x100000, 0, pid); // PROCESS_TERMINATE | SYNCHRONIZE
        if h == 0 {
            return false;
        }
        TerminateProcess(h, 1);
        let ok = WaitForSingleObject(h, 8000) == 0;
        CloseHandle(h);
        ok
    }
}

/// The processes that have this file or folder open (FileProcessIdsUsingFileInformation).
pub fn pids_using(h: &NtHandle) -> Vec<u32> {
    let me = own_pid();
    let mut size = 8192usize;
    for _ in 0..6 {
        let mut buf = vec![0u64; size / 8];
        let mut io = [0usize; 2];
        let st = unsafe { NtQueryInformationFile(HANDLE(h.0 as *mut c_void), &mut io, buf.as_mut_ptr() as *mut c_void, size as u32, 47) };
        if st == INFO_LENGTH_MISMATCH || st == BUFFER_OVERFLOW {
            size *= 4;
            continue;
        }
        if st < 0 {
            return Vec::new();
        }
        // x64: the count at 0, then 8-byte process ids from 8
        let n = (buf[0] & 0xFFFF_FFFF) as usize;
        return buf.iter().skip(1).take(n.min(buf.len() - 1)).map(|&p| p as u32).filter(|&p| p > 0 && p != me).collect();
    }
    Vec::new()
}

pub fn pids_using_path(path: &str) -> Vec<u32> {
    match open_path(path, READ_ATTR | SYNCHRONIZE, OPTS) {
        Ok(h) => pids_using(&h),
        Err(_) => Vec::new(),
    }
}

/// The same file = the same drive + file id.
fn file_key(h: isize) -> Option<String> {
    let mut i = ByHandleFileInformation { attrs: 0, times: [0; 6], volume: 0, size_high: 0, size_low: 0, links: 0, index_high: 0, index_low: 0 };
    (unsafe { GetFileInformationByHandle(h, &mut i) } != 0).then(|| format!("{:08X}:{:08X}{:08X}", i.volume, i.index_high, i.index_low))
}

/// A handle opened without "read attributes" (a program's current folder) only gives its name.
fn name_key(h: isize) -> Option<String> {
    let mut buf = vec![0u64; 70000 / 8];
    let mut ret = 0u32;
    if unsafe { NtQueryObject(h, 1, buf.as_mut_ptr() as *mut c_void, 70000, &mut ret) } < 0 {
        return None;
    }
    // OBJECT_NAME_INFORMATION: a UNICODE_STRING (length at 0, the buffer pointer at 8)
    let len = (buf[0] & 0xFFFF) as usize;
    let ptr = buf[1] as *const u16;
    if ptr.is_null() || len == 0 {
        return None;
    }
    let s = unsafe { std::slice::from_raw_parts(ptr, len / 2) };
    Some(format!("N:{}", String::from_utf16_lossy(s).to_lowercase()))
}

/// The keys (file id, name) an item that is held is found by in other programs' handles.
pub fn keys_of(h: &NtHandle) -> Vec<String> {
    [file_key(h.0), name_key(h.0)].into_iter().flatten().collect()
}

/// Reading a file id from another program's handle can hang on some pipes: it runs on a thread of its own with a
/// time limit; a thread that hangs is left behind.
struct KeyWorker {
    tx: mpsc::Sender<isize>,
    rx: mpsc::Receiver<Option<String>>,
}

impl KeyWorker {
    fn new() -> KeyWorker {
        let (tx, wrx) = mpsc::channel::<isize>();
        let (wtx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(h) = wrx.recv() {
                // FILE_TYPE_DISK only
                let k = if unsafe { GetFileType(h) } == 1 { file_key(h).or_else(|| name_key(h)) } else { None };
                if wtx.send(k).is_err() {
                    return;
                }
            }
        });
        KeyWorker { tx, rx }
    }

    /// None + stuck = true when it took too long.
    fn key(&self, h: isize, ms: u64) -> (Option<String>, bool) {
        if self.tx.send(h).is_err() {
            return (None, true);
        }
        match self.rx.recv_timeout(Duration::from_millis(ms)) {
            Ok(k) => (k, false),
            Err(_) => (None, true),
        }
    }
}

/// Windows' own core processes: a handle closed in them can crash Windows - what they hold goes at restart.
pub fn critical(exe: &str) -> bool {
    const CRITICAL: [&str; 13] = ["system", "registry", "smss", "csrss", "wininit", "winlogon", "services", "lsass", "lsaiso", "memcompression", "fontdrvhost", "dwm", "svchost"];
    let n = exe.to_lowercase();
    let n = n.strip_suffix(".exe").unwrap_or(&n);
    CRITICAL.contains(&n)
}

/// Closes the handles the processes `pids` hold on the items with these keys (the programs keep running). What it
/// did, a line each.
pub fn close_handles(keys: &HashSet<String>, pids: &HashSet<u32>) -> Vec<String> {
    let mut log = Vec::new();
    enable_privileges();
    let names: HashMap<u32, String> = processes().into_iter().collect();
    let name_of = |pid: u32| names.get(&pid).cloned().unwrap_or_else(|| format!("PID {pid}"));
    let mut pids: HashSet<u32> = pids.clone();
    for pid in pids.clone() {
        let n = name_of(pid);
        if pid <= 4 || critical(&n) {
            pids.remove(&pid);
            log.push(format!("Held by Windows ({n}) - not touched"));
        }
    }
    if pids.is_empty() || keys.is_empty() {
        return log;
    }
    // SystemExtendedHandleInformation: the count at 0, entries of 40 bytes from 16: object 0, pid 8, handle 16,
    // access 24, back trace 28, type 30, attributes 32
    let mut len = 4usize << 20;
    let buf = loop {
        let mut b = vec![0u64; len / 8];
        let mut need = 0u32;
        let st = unsafe { NtQuerySystemInformation(64, b.as_mut_ptr() as *mut c_void, len as u32, &mut need) };
        if st >= 0 {
            break b;
        }
        if st != INFO_LENGTH_MISMATCH || len > (512 << 20) {
            return log;
        }
        len = (len * 2).max(need as usize + (1 << 20));
    };
    let base = buf.as_ptr() as *const u8;
    let count = buf[0] as usize;
    let entry = |i: usize, at: usize| -> u64 { unsafe { std::ptr::read_unaligned(base.add(16 + i * 40 + at) as *const u64) } };
    let entry16 = |i: usize, at: usize| -> u16 { unsafe { std::ptr::read_unaligned(base.add(16 + i * 40 + at) as *const u16) } };
    let max = (buf.len() * 8).saturating_sub(16) / 40;
    let count = count.min(max);
    // the type of a file handle: Choppy's own exe opened, its handle found in the list
    let me = own_pid() as u64;
    let mut file_type: Option<u16> = None;
    let exe = std::env::current_exe().ok().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let ew: Vec<u16> = exe.encode_utf16().chain(std::iter::once(0)).collect();
    let own = unsafe { CreateFileW(ew.as_ptr(), 0x8000_0000, 7, std::ptr::null(), 3, 0, 0) };
    if own != -1 && own != 0 {
        for i in 0..count {
            if entry(i, 8) == me && entry(i, 16) == own as u64 {
                file_type = Some(entry16(i, 30));
                break;
            }
        }
    }
    let mut procs: HashMap<u32, isize> = HashMap::new();
    let mut closed: HashMap<u32, u32> = HashMap::new();
    let mut failed: HashSet<u32> = HashSet::new();
    let mut w = KeyWorker::new();
    for i in 0..count {
        let pid = entry(i, 8) as u32;
        if !pids.contains(&pid) {
            continue;
        }
        if let Some(t) = file_type
            && entry16(i, 30) != t
        {
            continue;
        }
        let hv = entry(i, 16) as isize;
        let hp = *procs.entry(pid).or_insert_with(|| unsafe { OpenProcess(0x40, 0, pid) }); // PROCESS_DUP_HANDLE
        if hp == 0 {
            failed.insert(pid);
            continue;
        }
        let mut dup: isize = 0;
        // DUPLICATE_SAME_ACCESS
        if unsafe { DuplicateHandle(hp, hv, GetCurrentProcess(), &mut dup, 0, 0, 2) } == 0 {
            continue;
        }
        let (k, stuck) = w.key(dup, 400);
        if stuck {
            // a pipe that hangs: it (and its copy) are left alone
            w = KeyWorker::new();
            continue;
        }
        unsafe {
            CloseHandle(dup);
        }
        let Some(k) = k else { continue };
        if !keys.contains(&k) {
            continue;
        }
        let mut none: isize = 0;
        // DUPLICATE_CLOSE_SOURCE: closed in that process
        if unsafe { DuplicateHandle(hp, hv, 0, &mut none, 0, 0, 1) } != 0 {
            *closed.entry(pid).or_insert(0) += 1;
        } else {
            failed.insert(pid);
        }
    }
    for hp in procs.values() {
        if *hp != 0 {
            unsafe {
                CloseHandle(*hp);
            }
        }
    }
    if own != -1 && own != 0 {
        unsafe {
            CloseHandle(own);
        }
    }
    for (pid, n) in &closed {
        log.push(format!("Unlocked in {} ({n} {})", name_of(*pid), if *n == 1 { "handle" } else { "handles" }));
    }
    for pid in failed {
        if !closed.contains_key(&pid) {
            log.push(format!("Couldn't unlock in {} (protected by Windows)", name_of(pid)));
        }
    }
    log
}

/// Explorer is told the item is gone (SHCNE_DELETE / SHCNE_RMDIR).
pub fn notify_deleted(path: &WString, dir: bool) {
    use windows::Win32::UI::Shell::{SHCNE_DELETE, SHCNE_RMDIR, SHCNF_FLAGS, SHChangeNotify};
    let p = path.to_wide_z();
    unsafe { SHChangeNotify(if dir { SHCNE_RMDIR } else { SHCNE_DELETE }, SHCNF_FLAGS(0x0005 | 0x2000), Some(p.as_ptr() as *const _), None) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nt_paths() {
        assert_eq!(nt_path(r"C:\x"), r"\??\C:\x");
        assert_eq!(nt_path(r"\\?\C:\x"), r"\??\C:\x");
        assert_eq!(nt_path(r"\\srv\share\x"), r"\??\UNC\srv\share\x");
        assert_eq!(nt_path(r"\\?\UNC\srv\share"), r"\??\UNC\srv\share");
        assert!(critical("csrss.exe") && critical("svchost") && !critical("notepad.exe"));
    }

    /// REPARSE_DATA_BUFFER: tag, its names (substitute, print) and, for a symbolic link, its flags.
    fn reparse(tag: u32, sub: &str, print: &str, flags: Option<u32>) -> Vec<u8> {
        let (s, p): (Vec<u16>, Vec<u16>) = (sub.encode_utf16().collect(), print.encode_utf16().collect());
        let mut names: Vec<u8> = Vec::new();
        for u in s.iter().chain([0u16].iter()).chain(p.iter()).chain([0u16].iter()) {
            names.extend_from_slice(&u.to_le_bytes());
        }
        let mut b = Vec::new();
        b.extend_from_slice(&tag.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        for v in [0, s.len() * 2, s.len() * 2 + 2, p.len() * 2] {
            b.extend_from_slice(&(v as u16).to_le_bytes());
        }
        if let Some(f) = flags {
            b.extend_from_slice(&f.to_le_bytes());
        }
        b.extend_from_slice(&names);
        b
    }

    #[test]
    fn link_targets() {
        let junction = 0xA000_0003;
        let symlink = 0xA000_000C;
        let t = |b: Vec<u8>, link: &str| link_target(&b, link);
        assert_eq!(t(reparse(junction, r"\??\C:\Users\Default", "", None), r"C:\Users\Default User").as_deref(), Some(r"C:\Users\Default"));
        assert_eq!(t(reparse(symlink, r"\??\C:\ProgramData", r"C:\ProgramData", Some(0)), r"C:\Users\All Users").as_deref(), Some(r"C:\ProgramData"));
        assert_eq!(t(reparse(junction, r"\??\D:\", "", None), r"C:\d").as_deref(), Some(r"D:\"));
        assert_eq!(t(reparse(symlink, r"\??\UNC\srv\share\x", "", Some(0)), r"C:\n").as_deref(), Some(r"\\srv\share\x"));
        // relative symbolic links lead from the link's folder
        assert_eq!(t(reparse(symlink, r"..\b\c", r"..\b\c", Some(1)), r"C:\x\y\link").as_deref(), Some(r"C:\x\b\c"));
        assert_eq!(t(reparse(symlink, r"..\..\..\..", "", Some(1)), r"C:\x\link").as_deref(), Some(r"C:\"));
        assert_eq!(t(reparse(symlink, r"\top", "", Some(1)), r"\\?\E:\a\link").as_deref(), Some(r"E:\top"));
        assert_eq!(t(reparse(symlink, r"..\..\..", "", Some(1)), r"\\srv\share\a\link").as_deref(), Some(r"\\srv\share"));
        // a mount point of a drive that isn't there: still said in words
        assert_eq!(t(reparse(junction, r"\??\Volume{00000000-0000-0000-0000-000000000000}\", "", None), r"C:\m").as_deref(), Some("a drive without a letter"));
        // not a link, or cut short
        assert_eq!(t(reparse(0x9000_001A, "x", "x", None), r"C:\c"), None);
        assert_eq!(t(reparse(junction, r"\??\C:\x", "", None)[..12].to_vec(), r"C:\j"), None);
    }

    /// A real junction: read as a link (never followed), with its target; Windows' own "All Users" when it is there.
    #[test]
    fn reads_links() {
        let root = std::env::temp_dir().join(format!("choppy-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("target")).unwrap();
        let link = root.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", &link.display().to_string(), &root.join("target").display().to_string()])
            .output()
            .is_ok_and(|o| o.status.success());
        if made {
            let l = link_info(&link.to_string_lossy()).expect("a junction is a link");
            assert_eq!(l.target.as_deref(), Some(root.join("target").to_string_lossy().as_ref()));
            assert!(!l.windows_own());
        }
        assert!(link_info(&root.join("target").to_string_lossy()).is_none(), "a folder isn't a link");
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&root);
        if let Some(l) = link_info(r"C:\Users\All Users") {
            assert!(l.windows_own());
            assert_eq!(l.target.as_deref(), Some(r"C:\ProgramData"));
        }
        if let Some(l) = link_info(r"C:\Users\Default User") {
            assert!(l.windows_own());
            assert_eq!(l.target.as_deref(), Some(r"C:\Users\Default"));
        }
    }

    /// Deletes a test folder with odd names, a read-only file and a file kept open, the POSIX way.
    #[test]
    fn deletes_odd_things() {
        let root = std::env::temp_dir().join(format!("choppy-force-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("a").join("b")).unwrap();
        std::fs::write(root.join("a").join("b").join("x.txt"), b"x").unwrap();
        let ro = root.join("a").join("ro.txt");
        std::fs::write(&ro, b"r").unwrap();
        let mut p = std::fs::metadata(&ro).unwrap().permissions();
        p.set_readonly(true);
        std::fs::set_permissions(&ro, p).unwrap();
        // "name." can't be made or deleted with ordinary paths
        let dir = open_path(&root.join("a").to_string_lossy(), LIST | SYNCHRONIZE, OPTS | O_DIR).unwrap();
        let odd: Vec<u16> = "odd.".encode_utf16().collect();
        let f = create(Some(&dir), &odd, DELETE | SYNCHRONIZE, OPTS, 2, A_NORMAL, std::ptr::null()).unwrap();
        drop(f);
        let mut kids = Vec::new();
        assert_eq!(list(&dir, &mut kids), 0);
        let mut names: Vec<String> = kids.iter().map(|k| String::from_utf16_lossy(&k.name)).collect();
        names.sort();
        assert_eq!(names, ["b", "odd.", "ro.txt"]);
        drop(dir);
        // depth first, each through its folder's handle
        fn rm(parent: Option<&NtHandle>, name: &[u16]) -> Status {
            let h = match open(parent, name, DELETE | SYNCHRONIZE | READ_ATTR | WRITE_ATTR | LIST, OPTS | O_DIR) {
                Ok(h) => h,
                Err(st) => return st,
            };
            let mut kids = Vec::new();
            list(&h, &mut kids);
            for k in kids {
                let st = if k.is_dir() { rm(Some(&h), &k.name) } else { open(Some(&h), &k.name, DELETE | SYNCHRONIZE | READ_ATTR | WRITE_ATTR, OPTS).map(|f| dispose(&f)).unwrap_or_else(|e| e) };
                assert!(st >= 0, "{} {st:X}", String::from_utf16_lossy(&k.name));
            }
            dispose(&h)
        }
        let whole: Vec<u16> = nt_path(&root.to_string_lossy()).encode_utf16().collect();
        assert!(rm(None, &whole) >= 0);
        assert!(!root.exists());
    }
}
