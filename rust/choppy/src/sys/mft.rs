//! An NTFS drive read straight from the disk (Size up, as administrator): the drive opened as a whole, NTFS's own
//! numbers for it (where its table of files starts, how big an entry is), and reads at any place on it.

use core::ffi::c_void;

use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle, ReadFile};
use windows::Win32::System::IO::{DeviceIoControl, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::CreateEventW;

use super::{Handle, create_file, win32_code};
use crate::wstr::WString;

const FSCTL_GET_NTFS_VOLUME_DATA: u32 = 0x0009_0064;
const GENERIC_READ: u32 = 0x8000_0000;
const SHARE_ALL: u32 = 7;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;

/// NTFS's numbers for a drive (NTFS_VOLUME_DATA_BUFFER).
#[derive(Clone, Copy, Debug, Default)]
pub struct NtfsData {
    pub bytes_per_sector: u32,
    pub bytes_per_cluster: u32,
    /// the size of one entry of the table (1024 bytes, 4096 on some drives)
    pub record_size: u32,
    /// how much of the table is in use (bytes)
    pub mft_valid: u64,
    /// the cluster the table starts at
    pub mft_start_lcn: u64,
}

/// The drive `letter` opened for reading as a whole ("\\.\C:"); needs administrator rights. `direct` = no copy in
/// Windows' cache (reads must then start and end on sectors, into page-aligned memory), and several reads at once
/// through the one handle: each drive handle that is opened costs a pause in every program writing to that drive.
pub fn open_volume(letter: char, direct: bool) -> Result<Handle, u32> {
    let path = WString::from(format!(r"\\.\{}:", letter.to_ascii_uppercase()));
    let flags = if direct { FILE_FLAG_NO_BUFFERING | FILE_FLAG_OVERLAPPED } else { FILE_FLAG_SEQUENTIAL_SCAN };
    create_file(&path, GENERIC_READ, SHARE_ALL, OPEN_EXISTING, flags)
}

/// FSCTL_GET_NTFS_VOLUME_DATA. Err = the Win32 error (1 = not NTFS).
pub fn ntfs_data(h: &Handle) -> Result<NtfsData, u32> {
    let mut b = [0u64; 16];
    let mut got = 0u32;
    unsafe { DeviceIoControl(h.0, FSCTL_GET_NTFS_VOLUME_DATA, None, 0, Some(b.as_mut_ptr() as *mut c_void), 128, Some(&mut got), None) }
        .map_err(|e| win32_code(&e))?;
    // VolumeSerialNumber, NumberSectors, TotalClusters, FreeClusters, TotalReserved (8 bytes each), then
    // BytesPerSector, BytesPerCluster, BytesPerFileRecordSegment, ClustersPerFileRecordSegment (4 bytes each), then
    // MftValidDataLength, MftStartLcn, ...
    let u32_at = |i: usize| (b[5 + i / 2] >> (32 * (i % 2))) as u32;
    Ok(NtfsData {
        bytes_per_sector: u32_at(0),
        bytes_per_cluster: u32_at(1),
        record_size: u32_at(2),
        mft_valid: b[7],
        mft_start_lcn: b[8],
    })
}

/// Reads `buf.len()` bytes at `offset` of the drive and waits for them; several threads can read at once through one
/// handle (`direct` handles are opened for that). Ok = the bytes read.
pub fn read_at(h: &Handle, offset: u64, buf: &mut [u8]) -> Result<usize, u32> {
    const ERROR_IO_PENDING: u32 = 997;
    let ev = unsafe { CreateEventW(None, true, false, None) }.map_err(|e| win32_code(&e))?;
    let ev = Handle(ev);
    let mut ov = OVERLAPPED::default();
    ov.Anonymous.Anonymous.Offset = offset as u32;
    ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
    ov.hEvent = ev.0;
    if let Err(e) = unsafe { ReadFile(h.0, Some(buf), None, Some(&mut ov)) } {
        let code = win32_code(&e);
        if code != ERROR_IO_PENDING {
            return Err(code);
        }
    }
    let mut n = 0u32;
    unsafe { GetOverlappedResult(h.0, &ov, &mut n, true) }.map_err(|e| win32_code(&e))?;
    Ok(n as usize)
}

/// Where `path` is on its drive, the link itself when it is one: (the drive's serial number, its file id = entry
/// number + sequence number << 48, its attributes). None = it can't be opened.
pub fn file_id(path: &WString) -> Option<(u32, u64, u32)> {
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let h = create_file(path, FILE_READ_ATTRIBUTES, SHARE_ALL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).ok()?;
    let mut i = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(h.0, &mut i) }.ok()?;
    Some((i.dwVolumeSerialNumber, ((i.nFileIndexHigh as u64) << 32) | i.nFileIndexLow as u64, i.dwFileAttributes))
}
