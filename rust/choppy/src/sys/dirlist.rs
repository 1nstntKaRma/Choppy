//! A folder's entries in big batches (Size up's scanner). A folder is opened once - a subfolder relative to its
//! parent's open handle (NtOpenFile), so Windows doesn't walk the whole path again for each - and read with
//! GetFileInformationByHandleEx(FileFullDirectoryInfo) into a large buffer: each entry with its size, its size on
//! the disk, its last write time and attributes, a few hundred entries per call.

use core::ffi::c_void;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_CREATION_DISPOSITION, FILE_FLAGS_AND_ATTRIBUTES, FILE_INFO_BY_HANDLE_CLASS, FILE_SHARE_MODE,
    FileFullDirectoryInfo, FileFullDirectoryRestartInfo, GetFileInformationByHandleEx,
};
use windows::core::PCWSTR;

use super::file::Handle;

const FILE_LIST_DIRECTORY: u32 = 0x0001;
const SYNCHRONIZE: u32 = 0x0010_0000;
const FILE_SHARE_ALL: u32 = 0x7;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const ERROR_NO_MORE_FILES: u32 = 18;
// NtOpenFile options
const FILE_DIRECTORY_FILE: u32 = 0x0001;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0020;
const FILE_OPEN_FOR_BACKUP_INTENT: u32 = 0x4000;
const OBJ_CASE_INSENSITIVE: u32 = 0x40;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// A folder that is a link to another place: a reparse point that stands for another name (a junction, a folder
/// symbolic link, a mount point). Other reparse points (a folder a cloud storage app keeps in sync...) are folders like
/// any, as the drive's table reads them.
pub fn is_link(attrs: u32, tag: u32) -> bool {
    attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 && tag & 0x2000_0000 != 0
}

#[repr(C)]
struct UnicodeString {
    len: u16,
    max: u16,
    buf: *const u16,
}

#[repr(C)]
struct ObjectAttributes {
    len: u32,
    root: HANDLE,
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

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtOpenFile(h: *mut HANDLE, access: u32, oa: *const ObjectAttributes, io: *mut IoStatusBlock, share: u32, options: u32) -> i32;
    fn RtlNtStatusToDosError(status: i32) -> u32;
}

/// One entry of a folder (its name only lives until the next entry).
pub struct DirEntry<'a> {
    pub name: &'a [u16],
    pub attrs: u32,
    /// a reparse point's tag (0 for the rest)
    pub tag: u32,
    pub size: u64,
    pub alloc: u64,
    pub mtime: i64,
}

/// The listing buffer, reused for every folder a thread reads (8-byte aligned, as the entries need).
pub struct ListBuf(Vec<u64>);

impl ListBuf {
    pub fn new(bytes: usize) -> ListBuf {
        ListBuf(vec![0u64; bytes.div_ceil(8).max(512)])
    }
}

/// An open folder, ready to be read (and to open its subfolders from).
pub struct DirHandle(Handle);

/// Opens a folder by its path (`path_z` NUL-terminated, a \\?\ path). Err = the Win32 error (5 = access denied).
pub fn open(path_z: &[u16]) -> Result<DirHandle, u32> {
    debug_assert_eq!(path_z.last(), Some(&0));
    unsafe {
        CreateFileW(
            PCWSTR(path_z.as_ptr()),
            FILE_LIST_DIRECTORY | SYNCHRONIZE,
            FILE_SHARE_MODE(FILE_SHARE_ALL),
            None,
            FILE_CREATION_DISPOSITION(OPEN_EXISTING),
            FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_BACKUP_SEMANTICS),
            None,
        )
    }
    .map(|h| DirHandle(Handle(h)))
    .map_err(|e| super::win32_code(&e))
}

/// Opens the subfolder `name` of an open folder. Err = the Win32 error.
pub fn open_child(parent: &DirHandle, name: &[u16]) -> Result<DirHandle, u32> {
    if name.is_empty() || name.len() * 2 > u16::MAX as usize - 2 {
        return Err(123); // ERROR_INVALID_NAME
    }
    let us = UnicodeString { len: (name.len() * 2) as u16, max: (name.len() * 2) as u16, buf: name.as_ptr() };
    let oa = ObjectAttributes {
        len: size_of::<ObjectAttributes>() as u32,
        root: (parent.0).0,
        name: &us,
        attrs: OBJ_CASE_INSENSITIVE,
        sd: std::ptr::null(),
        qos: std::ptr::null(),
    };
    let mut io = IoStatusBlock { status: 0, info: 0 };
    let mut h = HANDLE::default();
    let st = unsafe {
        NtOpenFile(
            &mut h,
            FILE_LIST_DIRECTORY | SYNCHRONIZE,
            &oa,
            &mut io,
            FILE_SHARE_ALL,
            FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
        )
    };
    if st < 0 {
        return Err(unsafe { RtlNtStatusToDosError(st) });
    }
    Ok(DirHandle(Handle(h)))
}

/// Reads every entry of the folder except "." and "..". Err = the Win32 error of reading it.
pub fn read(h: &DirHandle, buf: &mut ListBuf, mut each: impl FnMut(&DirEntry)) -> Result<(), u32> {
    let bytes = buf.0.len() * 8;
    let mut class: FILE_INFO_BY_HANDLE_CLASS = FileFullDirectoryRestartInfo;
    loop {
        let ok = unsafe { GetFileInformationByHandleEx((h.0).0, class, buf.0.as_mut_ptr() as *mut c_void, bytes as u32) };
        if let Err(e) = ok {
            let code = super::win32_code(&e);
            return if code == ERROR_NO_MORE_FILES { Ok(()) } else { Err(code) };
        }
        class = FileFullDirectoryInfo;
        let base = buf.0.as_ptr() as *const u8;
        let mut off = 0usize;
        loop {
            // FILE_FULL_DIR_INFO: NextEntryOffset 0, FileIndex 4, times 8..40 (LastWriteTime 24), EndOfFile 40,
            // AllocationSize 48, FileAttributes 56, FileNameLength 60 (bytes), EaSize 64 (a reparse point: its tag),
            // FileName 68
            if off + 68 > bytes {
                break;
            }
            let rd32 = |at: usize| unsafe { std::ptr::read_unaligned(base.add(off + at) as *const u32) };
            let rd64 = |at: usize| unsafe { std::ptr::read_unaligned(base.add(off + at) as *const i64) };
            let next = rd32(0) as usize;
            let name_bytes = rd32(60) as usize;
            if off + 68 + name_bytes > bytes {
                break;
            }
            let name = unsafe { std::slice::from_raw_parts(base.add(off + 68) as *const u16, name_bytes / 2) };
            let dots = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
            if !dots {
                let attrs = rd32(56);
                each(&DirEntry {
                    name,
                    attrs,
                    tag: if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 { rd32(64) } else { 0 },
                    size: rd64(40).max(0) as u64,
                    alloc: rd64(48).max(0) as u64,
                    mtime: rd64(24),
                });
            }
            if next == 0 {
                break;
            }
            off += next;
        }
    }
}
