//! Explorer's side (step 5): which folder an Explorer window shows (Takeover.cs ShellLocation, through the shell's own
//! interfaces and the old way by name through IDispatch), Explorer's windows, the shell folders, and telling Explorer
//! that Choppy's icon changed (IconRefresh.cs).

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_SERVER, CLSIDFromProgID, CoCreateInstance, CoTaskMemFree, DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET,
    DISPPARAMS, IDispatch, IServiceProvider,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_ProgramFiles,
    FOLDERID_PublicDesktop, FOLDERID_Programs, FOLDERID_RoamingAppData, FOLDERID_System, FOLDERID_UserProfiles, FOLDERID_Videos, IFolderView,
    IPersistFolder2,
    IShellBrowser, IShellWindows, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNE_UPDATEITEM, SHCNF_FLAGS, SHChangeNotify,
    SHGetKnownFolderPath, SHGetNameFromIDList, SHUpdateImageW, SIGDN_FILESYSPATH, ShellWindows, Shell_GetCachedImageIndexW,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GA_ROOT, GetAncestor};
use windows::core::{BSTR, GUID, HSTRING, Interface, PCWSTR};

use crate::wstr::WString;

const SID_STOP_LEVEL_BROWSER: GUID = GUID::from_u128(0x4c96be40_915c_11cf_99d3_00aa004ae837);
const LOCALE_USER_DEFAULT: u32 = 0x400;

/// FindWindowEx: the next window of that class after `after` (0 = the first) under `parent` (0 = top-level windows).
pub fn find_window(parent: isize, after: isize, class: &str) -> isize {
    let c = HSTRING::from(class);
    unsafe {
        FindWindowExW(
            (parent != 0).then_some(HWND(parent as *mut _)),
            (after != 0).then_some(HWND(after as *mut _)),
            &c,
            PCWSTR::null(),
        )
        .map(|h| h.0 as isize)
        .unwrap_or(0)
    }
}

/// GetClassName as a string (64 characters at most, as the C# StringBuilder(64)).
pub fn class_of(h: isize) -> String {
    let mut buf = [0u16; 64];
    let n = super::class_name(h, &mut buf);
    String::from_utf16_lossy(&buf[..n])
}

/// The window's active tab asked through the shell's own interfaces (ShellLocation.Ask): (the folder's file system
/// path, answered). answered = the window was found and said what it shows (no path then = not a folder on a disk).
pub fn ask_folder(hwnd: isize, active_tab: isize) -> (Option<WString>, bool) {
    unsafe {
        let Ok(windows) = CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_SERVER) else {
            return (None, false);
        };
        let Ok(count) = windows.Count() else { return (None, false) };
        for i in 0..count {
            // C#: any failure on the way to the browser's window = the next one (its catch inside the loop)
            let Ok(w) = windows.Item(&VARIANT::from(i)) else { continue };
            let Ok(sp) = w.cast::<IServiceProvider>() else { continue };
            let Ok(browser) = sp.QueryService::<IShellBrowser>(&SID_STOP_LEVEL_BROWSER) else { continue };
            let Ok(h) = browser.GetWindow() else { continue };
            let h = h.0 as isize;
            // the browser's window is the tab (Windows 11 has several per window; the active one comes first)
            if h != hwnd && GetAncestor(HWND(h as *mut _), GA_ROOT).0 as isize != hwnd {
                continue;
            }
            if active_tab != 0 && h != hwnd && h != active_tab {
                continue;
            }
            let Ok(view) = browser.QueryActiveShellView() else { return (None, false) };
            let Ok(fv) = view.cast::<IFolderView>() else { continue }; // C#'s cast threw: caught, the next one
            let Ok(folder) = fv.GetFolder::<IPersistFolder2>() else { return (None, false) };
            let pidl = match folder.GetCurFolder() {
                Ok(p) if !p.is_null() => p,
                _ => return (None, false),
            };
            let name = SHGetNameFromIDList(pidl, SIGDN_FILESYSPATH); // This PC, a library...: no path
            CoTaskMemFree(Some(pidl as *const _));
            return match name {
                Ok(p) if !p.is_null() => {
                    let s = WString::from_units(p.as_wide().to_vec());
                    CoTaskMemFree(Some(p.0 as *const _));
                    (Some(s), true)
                }
                _ => (None, true),
            };
        }
        (None, false)
    }
}

/// The same through Shell.Application, by name (ShellLocation.AskByName: the way Choppy asked before 1.36): the first
/// window with this handle, or the one whose tab is the active one.
pub fn ask_folder_by_name(hwnd: isize, active_tab: isize) -> (Option<WString>, bool) {
    unsafe {
        let Ok(clsid) = CLSIDFromProgID(&HSTRING::from("Shell.Application")) else { return (None, false) };
        let Ok(shell) = CoCreateInstance::<_, IDispatch>(&clsid, None, CLSCTX_SERVER) else { return (None, false) };
        let Some(list) = call(&shell, "Windows", DISPATCH_METHOD | DISPATCH_PROPERTYGET, vec![]).and_then(|v| IDispatch::try_from(&v).ok())
        else {
            return (None, false);
        };
        let Some(count) = call(&list, "Count", DISPATCH_PROPERTYGET, vec![]).and_then(|v| i32::try_from(&v).ok()) else {
            return (None, false);
        };
        let mut first: Option<WString> = None;
        for i in 0..count {
            let Some(w) = call(&list, "Item", DISPATCH_METHOD | DISPATCH_PROPERTYGET, vec![VARIANT::from(i)])
                .and_then(|v| IDispatch::try_from(&v).ok())
            else {
                continue;
            };
            let Some(h) = call(&w, "HWND", DISPATCH_PROPERTYGET, vec![]).and_then(|v| i64::try_from(&v).ok()) else { continue };
            if h != hwnd as i64 {
                continue;
            }
            let p = path_of(&w);
            if active_tab != 0 && tab_of(&w) == active_tab {
                let answered = p.is_some();
                return (p, answered);
            }
            if first.is_none() {
                first = p;
            }
        }
        let answered = first.is_some();
        (first, answered)
    }
}

/// w.Document.Folder.Self.Path
fn path_of(w: &IDispatch) -> Option<WString> {
    let get = |d: &IDispatch, name: &str| call(d, name, DISPATCH_PROPERTYGET, vec![]).and_then(|v| IDispatch::try_from(&v).ok());
    let doc = get(w, "Document")?;
    let folder = get(&doc, "Folder")?;
    let me = get(&folder, "Self")?;
    let v = call(&me, "Path", DISPATCH_PROPERTYGET, vec![])?;
    let b = BSTR::try_from(&v).ok()?;
    Some(WString::from_units(b.to_vec()))
}

/// The window of the browser behind a ShellWindows item (its tab).
fn tab_of(w: &IDispatch) -> isize {
    unsafe {
        let Ok(sp) = w.cast::<IServiceProvider>() else { return 0 };
        let Ok(b) = sp.QueryService::<IShellBrowser>(&SID_STOP_LEVEL_BROWSER) else { return 0 };
        b.GetWindow().map(|h| h.0 as isize).unwrap_or(0)
    }
}

/// A late-bound call (C#'s `dynamic`): GetIDsOfNames, then Invoke. None = it failed (C# threw).
fn call(d: &IDispatch, name: &str, flags: DISPATCH_FLAGS, mut args: Vec<VARIANT>) -> Option<VARIANT> {
    unsafe {
        let n = HSTRING::from(name);
        let names = [PCWSTR(n.as_ptr())];
        let mut id = 0i32;
        d.GetIDsOfNames(&GUID::zeroed(), names.as_ptr(), 1, LOCALE_USER_DEFAULT, &mut id).ok()?;
        args.reverse(); // DISPPARAMS takes the arguments last first
        let params = DISPPARAMS {
            rgvarg: if args.is_empty() { std::ptr::null_mut() } else { args.as_mut_ptr() },
            rgdispidNamedArgs: std::ptr::null_mut(),
            cArgs: args.len() as u32,
            cNamedArgs: 0,
        };
        let mut result = VARIANT::default();
        d.Invoke(id, &GUID::zeroed(), LOCALE_USER_DEFAULT, flags, &params, Some(&mut result), None, None).ok()?;
        Some(result)
    }
}

/// The shell folders C# took from Environment.GetFolderPath: the desktop, the Start menu's Programs, the roaming
/// AppData, System32, Program Files (64-bit, as the AnyCPU C#). "" when Windows doesn't say (as .NET).
pub enum Folder {
    Desktop,
    /// the desktop's shared icons (C:\Users\Public\Desktop): Explorer shows them on everyone's desktop
    PublicDesktop,
    Programs,
    AppData,
    System,
    ProgramFiles,
    // Chopping Trees' places
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
    /// the user's own folder (C:\Users\name)
    Profile,
    /// every user's folder (C:\Users)
    Users,
}

pub fn known_folder(f: Folder) -> WString {
    let id = match f {
        Folder::Documents => &FOLDERID_Documents,
        Folder::Downloads => &FOLDERID_Downloads,
        Folder::Pictures => &FOLDERID_Pictures,
        Folder::Music => &FOLDERID_Music,
        Folder::Videos => &FOLDERID_Videos,
        Folder::Profile => &FOLDERID_Profile,
        Folder::Users => &FOLDERID_UserProfiles,
        Folder::Desktop => &FOLDERID_Desktop,
        Folder::PublicDesktop => &FOLDERID_PublicDesktop,
        Folder::Programs => &FOLDERID_Programs,
        Folder::AppData => &FOLDERID_RoamingAppData,
        Folder::System => &FOLDERID_System,
        Folder::ProgramFiles => &FOLDERID_ProgramFiles,
    };
    unsafe {
        match SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
            Ok(p) => {
                let s = WString::from_units(p.as_wide().to_vec());
                CoTaskMemFree(Some(p.0 as *const _));
                s
            }
            Err(_) => WString::new(),
        }
    }
}

const SHCNF_PATHW: u32 = 0x0005;
const SHCNF_IDLIST: u32 = 0x0000;
const SHCNF_FLUSHNOWAIT: u32 = 0x3000;

/// The cached picture of the exe's icon is renewed (Shell_GetCachedImageIndexW + SHUpdateImageW).
pub fn update_cached_icon(exe: &WString) {
    let p = exe.to_wide_z();
    unsafe {
        let index = Shell_GetCachedImageIndexW(PCWSTR(p.as_ptr()), 0, 0);
        if index >= 0 {
            SHUpdateImageW(PCWSTR(p.as_ptr()), 0, 0, index);
        }
    }
}

/// SHChangeNotify(SHCNE_UPDATEITEM, SHCNF_PATHW | SHCNF_FLUSHNOWAIT, path)
pub fn notify_item_updated(path: &WString) {
    let p = path.to_wide_z();
    unsafe { SHChangeNotify(SHCNE_UPDATEITEM, SHCNF_FLAGS(SHCNF_PATHW | SHCNF_FLUSHNOWAIT), Some(p.as_ptr() as *const _), None) }
}

/// Explorer is told an item came back from the Recycle Bin: it is at `path` again, and `binned` (its place in the
/// Recycle Bin) is gone; the Recycle Bin's icon shows whether anything is left in it.
pub fn notify_restored(path: &WString, binned: &WString, dir: bool) {
    use windows::Win32::UI::Shell::{SHCNE_CREATE, SHCNE_DELETE, SHCNE_MKDIR, SHCNE_RMDIR};
    #[link(name = "shell32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn SHUpdateRecycleBinIcon();
    }
    let (p, b) = (path.to_wide_z(), binned.to_wide_z());
    let flags = SHCNF_FLAGS(SHCNF_PATHW | SHCNF_FLUSHNOWAIT);
    unsafe {
        SHChangeNotify(if dir { SHCNE_MKDIR } else { SHCNE_CREATE }, flags, Some(p.as_ptr() as *const _), None);
        SHChangeNotify(if dir { SHCNE_RMDIR } else { SHCNE_DELETE }, flags, Some(b.as_ptr() as *const _), None);
        SHUpdateRecycleBinIcon();
    }
}

/// The root of the drive `path` is on: "C:\" (a folder another drive is mounted on: that folder, ending in "\").
pub fn volume_root(path: &WString) -> Option<WString> {
    use windows::Win32::Storage::FileSystem::GetVolumePathNameW;
    let w = path.to_wide_z();
    let mut buf = vec![0u16; 1024];
    unsafe { GetVolumePathNameW(PCWSTR(w.as_ptr()), &mut buf) }.ok()?;
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..n]);
    (!s.is_empty()).then(|| WString::from(if s.ends_with('\\') { s } else { s + r"\" }))
}

/// SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST | SHCNF_FLUSHNOWAIT): Explorer looks at every icon again.
pub fn notify_assoc_changed() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_FLAGS(SHCNF_IDLIST | SHCNF_FLUSHNOWAIT), None, None) }
}

/// Tests: how many windows Explorer lists, asked both ways (the shell's interfaces; Shell.Application by name).
#[cfg(test)]
pub fn shell_window_counts() -> (Option<i32>, Option<i32>) {
    unsafe {
        let a = CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_SERVER).ok().and_then(|w| w.Count().ok());
        let b = CLSIDFromProgID(&HSTRING::from("Shell.Application"))
            .ok()
            .and_then(|c| CoCreateInstance::<_, IDispatch>(&c, None, CLSCTX_SERVER).ok())
            .and_then(|s| call(&s, "Windows", DISPATCH_METHOD | DISPATCH_PROPERTYGET, vec![]))
            .and_then(|v| IDispatch::try_from(&v).ok())
            .and_then(|l| call(&l, "Count", DISPATCH_PROPERTYGET, vec![]))
            .and_then(|v| i32::try_from(&v).ok());
        (a, b)
    }
}

// ---------- Size up's actions ----------

/// The folder picker (IFileOpenDialog with FOS_PICKFOLDERS, modal on `owner`): the folder chosen, None when closed.
pub fn pick_folder(owner: isize, title: &str) -> Option<WString> {
    use windows::Win32::System::Com::CLSCTX_INPROC_SERVER;
    use windows::Win32::UI::Shell::{FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog};
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let o = d.GetOptions().ok()?;
        d.SetOptions(o | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let _ = d.SetTitle(&HSTRING::from(title));
        d.Show((owner != 0).then_some(HWND(owner as *mut _))).ok()?;
        let item = d.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = WString::from_units(p.as_wide().to_vec());
        CoTaskMemFree(Some(p.0 as *const _));
        (!s.is_empty()).then_some(s)
    }
}

/// Explorer's Properties of a file or folder (modeless: it has its own window).
pub fn properties(owner: isize, path: &WString) -> bool {
    use windows::Win32::UI::Shell::{SHOP_FILEPATH, SHObjectProperties};
    let p = path.to_wide_z();
    unsafe { SHObjectProperties((owner != 0).then_some(HWND(owner as *mut _)), SHOP_FILEPATH, PCWSTR(p.as_ptr()), PCWSTR::null()).as_bool() }
}

/// An Explorer window at the item's folder with the item selected (an open one is reused when it shows that
/// folder); explorer.exe /select when the shell can't.
pub fn show_in_explorer(path: &WString) -> bool {
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
    let p = path.to_wide_z();
    let ok = unsafe {
        let pidl = ILCreateFromPathW(PCWSTR(p.as_ptr()));
        if pidl.is_null() {
            false
        } else {
            let r = SHOpenFolderAndSelectItems(pidl, None, 0).is_ok();
            ILFree(Some(pidl));
            r
        }
    };
    ok || crate::sys::win::shell_open("explorer.exe", Some(&format!("/select,\"{}\"", path.to_string_lossy())))
}

/// Several items shown in Explorer: one window for each folder they are in (a few folders at most), the items in it
/// selected together.
pub fn show_many_in_explorer(paths: &[WString]) {
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFindLastID, ILFree, SHOpenFolderAndSelectItems};
    let mut groups: Vec<(String, Vec<&WString>)> = Vec::new();
    for p in paths {
        let s = p.to_string_lossy();
        let t = s.trim_end_matches('\\');
        match t.rfind('\\') {
            // a drive's own folder: on its own
            Some(i) if i > 0 && !t.ends_with(':') => {
                let folder = t[..i].to_string();
                match groups.iter_mut().find(|g| g.0.eq_ignore_ascii_case(&folder)) {
                    Some(g) => g.1.push(p),
                    None => groups.push((folder, vec![p])),
                }
            }
            _ => {
                show_in_explorer(p);
            }
        }
    }
    for (folder, items) in groups.iter().take(8) {
        let f = WString::from(if folder.ends_with(':') { format!("{folder}\\") } else { folder.clone() }.as_str()).to_wide_z();
        unsafe {
            let pf = ILCreateFromPathW(PCWSTR(f.as_ptr()));
            if pf.is_null() {
                continue;
            }
            let kids: Vec<_> = items.iter().map(|p| ILCreateFromPathW(PCWSTR(p.to_wide_z().as_ptr()))).filter(|k| !k.is_null()).collect();
            let rel: Vec<*const _> = kids.iter().map(|&k| ILFindLastID(k) as *const _).collect();
            if !rel.is_empty() {
                let _ = SHOpenFolderAndSelectItems(pf, Some(&rel), 0);
            }
            for k in kids {
                ILFree(Some(k));
            }
            ILFree(Some(pf));
        }
    }
}

/// Explorer's Properties of several items together (their total size, how many): modeless, as Explorer's own.
pub fn properties_of_many(_owner: isize, paths: &[WString]) -> bool {
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::UI::Shell::{BHID_DataObject, ILCreateFromPathW, ILFree, IShellItemArray, SHCreateShellItemArrayFromIDLists, SHMultiFileProperties};
    unsafe {
        let ids: Vec<_> = paths.iter().map(|p| ILCreateFromPathW(PCWSTR(p.to_wide_z().as_ptr()))).filter(|k| !k.is_null()).collect();
        let list: Vec<*const _> = ids.iter().map(|&k| k as *const _).collect();
        let ok = (|| -> windows::core::Result<()> {
            let arr: IShellItemArray = SHCreateShellItemArrayFromIDLists(&list)?;
            let data: IDataObject = arr.BindToHandler(None, &BHID_DataObject)?;
            SHMultiFileProperties(&data, 0)
        })()
        .is_ok();
        for k in ids {
            ILFree(Some(k));
        }
        ok
    }
}

/// The folders force delete never takes (Windows', the programs', every user's profile and main folders): each with
/// what it is.
pub fn protected_folders() -> Vec<(WString, &'static str)> {
    use windows::Win32::UI::Shell::{
        FOLDERID_CommonStartMenu, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_LocalAppData, FOLDERID_Music, FOLDERID_Pictures,
        FOLDERID_ProgramData, FOLDERID_ProgramFilesCommon, FOLDERID_ProgramFilesCommonX86, FOLDERID_ProgramFilesX64, FOLDERID_ProgramFilesX86,
        FOLDERID_Profile, FOLDERID_Public, FOLDERID_StartMenu, FOLDERID_Startup, FOLDERID_UserProfiles, FOLDERID_Videos, FOLDERID_Windows,
    };
    fn get(id: &GUID) -> Option<WString> {
        unsafe {
            let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let s = WString::from_units(p.as_wide().to_vec());
            CoTaskMemFree(Some(p.0 as *const _));
            (!s.is_empty()).then_some(s)
        }
    }
    let mut out: Vec<(WString, &'static str)> = Vec::new();
    let mut add = |p: Option<WString>, why: &'static str| {
        if let Some(p) = p {
            out.push((p, why));
        }
    };
    let win = get(&FOLDERID_Windows);
    add(win.clone(), "Windows itself");
    if let Some(w) = &win {
        for s in [
            "System32", "SysWOW64", "SysArm32", "WinSxS", "SystemApps", "servicing", "Boot", "Fonts", "INF", "assembly", "Microsoft.NET",
            "SystemResources", "ImmersiveControlPanel", "Resources", "ShellExperiences", "PolicyDefinitions", "Globalization", "System",
            "Setup", "bcastdvr", "Containers",
        ] {
            add(Some(crate::engine::paths::combine(w, &WString::from(s))), "a part of Windows");
        }
        if w.len() >= 3 {
            let drive = w.slice(0, 3);
            for s in ["Boot", "Recovery", "EFI"] {
                add(Some(drive.clone() + s), "a part of Windows");
            }
        }
    }
    for id in [&FOLDERID_ProgramFilesX64, &FOLDERID_ProgramFilesX86, &FOLDERID_ProgramFiles] {
        add(get(id), "the Program Files folder");
    }
    for id in [&FOLDERID_ProgramFilesCommon, &FOLDERID_ProgramFilesCommonX86] {
        add(get(id), "a folder every program uses");
    }
    add(get(&FOLDERID_ProgramFilesX64).or_else(|| get(&FOLDERID_ProgramFiles)).map(|p| p + r"\WindowsApps"), "the folder of all Store apps");
    add(get(&FOLDERID_ProgramData), "the ProgramData folder");
    let users = get(&FOLDERID_UserProfiles);
    add(users.clone(), "the folder of all users");
    add(get(&FOLDERID_Public), "a user profile");
    if let Some(u) = &users
        && let Ok(rd) = std::fs::read_dir(u.to_os())
    {
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                add(Some(WString::from_os(e.path().as_os_str())), "a user's whole profile");
            }
        }
    }
    add(get(&FOLDERID_Profile), "a user's whole profile");
    for id in [
        &FOLDERID_Desktop, &FOLDERID_Documents, &FOLDERID_Pictures, &FOLDERID_Music, &FOLDERID_Videos, &FOLDERID_RoamingAppData,
        &FOLDERID_LocalAppData, &FOLDERID_StartMenu, &FOLDERID_Startup, &FOLDERID_CommonStartMenu, &FOLDERID_PublicDesktop, &FOLDERID_Downloads,
    ] {
        add(get(id), "a main Windows folder of the user");
    }
    out
}

/// Sends files and folders to the Recycle Bin, as Explorer's Delete does, without its window: no question, no
/// progress, no error box - only Windows' own warning when something can't go to the Recycle Bin (too big, a network
/// drive) and would be deleted for good. Runs on a thread of its own (COM). Err = the COM error's message.
pub fn recycle(owner: isize, paths: &[WString]) -> Result<(), String> {
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{FILEOPERATION_FLAGS, FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName};
    // FOF_SILENT | FOF_NOCONFIRMATION | FOF_ALLOWUNDO | FOF_NOERRORUI | FOF_WANTNUKEWARNING | FOFX_RECYCLEONDELETE
    const FLAGS: u32 = 0x0004 | 0x0010 | 0x0040 | 0x0400 | 0x4000 | 0x0008_0000;
    let paths: Vec<String> = paths.iter().map(|p| p.to_string_lossy()).collect();
    std::thread::spawn(move || unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let r = (|| -> windows::core::Result<()> {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            op.SetOperationFlags(FILEOPERATION_FLAGS(FLAGS))?;
            if owner != 0 {
                op.SetOwnerWindow(HWND(owner as *mut _))?;
            }
            for p in &paths {
                let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(p.as_str()), None)?;
                op.DeleteItem(&item, None)?;
            }
            op.PerformOperations()
        })();
        if hr.is_ok() {
            CoUninitialize();
        }
        r.map_err(|e| {
            let m = e.message();
            if m.is_empty() { format!("0x{:08X}", e.code().0) } else { m }
        })
    })
    .join()
    .unwrap_or_else(|_| Err("Windows' delete stopped".into()))
}
