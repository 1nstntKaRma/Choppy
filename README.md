<h1 align="center">Choppy</h1>

<img src="screenshots/icon.png" width="96" align="right" alt="Choppy">

> ⚡ Windows 10 / 11 - fast, clear file copier, and a quick look at what fills your drives<br>
> ⚡ Everything that matters in one plain, dark window.

[![Version](https://img.shields.io/github/v/release/1nstntKaRma/Choppy?label=version&color=blue)](https://github.com/1nstntKaRma/Choppy/releases/latest)
![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D6)
![Rust](https://img.shields.io/badge/built%20with-Rust-B7410E)
![License](https://img.shields.io/badge/license-MIT-green)

**Choppy** copies and moves files and shows everything that matters in one dark window: from where to where, how far along it is, the speed now and on average, the time elapsed and remaining, and the file in flight. It can take over **Ctrl+V** and drag and drop in Explorer, or stay on the right-click menu only. Its **Chopping Trees** view shows what fills your PC, a drive or a folder.

<p align="center">
  <picture><img src="screenshots/choppy-preview.webp" width="576" alt="Choppy - compact view, extended view and settings"></picture>
</p>

<p align="center">
  <picture><img src="screenshots/benchmark-preview.webp" width="760" alt="Choppy - Benchmark window and its report"></picture>
</p>

<p align="center">
  <picture><img src="screenshots/trees-preview.webp" width="760" alt="Chopping Trees - a scan with its rings and file types, the start page with its drives, the biggest files"></picture>
</p>



---

## Highlights

- **Adaptive transfer:** Choppy picks how to copy by the drives at both ends. Big files between local drives are read and written at the same time, in large pieces, with the next reads already queued at the disk, so another program using that disk (a torrent client, an indexer) gets in the way less. Many small files go several at once. A move within one drive is a rename.
- **Everything in one window:** a compact view, or an extended one with a speed graph, the current file, the largest files, quick toggles and the queue. One color per number: blue = speed right now, lavender = average, green = done, peach = total, amber = time elapsed, pink = time remaining.
- **Careful with your files:** a file only counts as copied once it is complete (and checked, with Verify on) - until then it is either under a temporary name or marked as unfinished. A move deletes the original only after its copy is on the disk. After a cancel, a crash or a power cut, the next start offers **Resume**.
- **Quick:** with Choppy in the tray, its window opens in a fraction of a second after Ctrl+V or a right-click paste.
- **Checks your drives:** the drive's name on both sides of every copy, and a USB drive held back by its port, cable or hub is flagged beside its name (*⚠ USB 2.0, can do 5 Gbps*).
- **Chopping Trees:** right-click a folder, a drive or *This PC* → **SizeUp** to see what fills it - big rings, file types and the biggest files - then copy, paste or delete what you don't need, right there.
- **Built-in Benchmark:** *Settings → Benchmark* runs Choppy VS Windows on every drive and saves a report with both times per route.
- **One-click updates:** a new version puts a green dot on the tray icon and a glowing *Update to vX* at the top of Settings. One click installs it - your settings stay. *Check now* asks whenever you like.
- **Zero dependencies:** one `Choppy.exe` (about 5.4 MB) with everything inside - nothing else to install. Installs per user - no administrator rights.

---

## Download & Quick Start

### Option 1: PowerShell One-Liner

Paste and run in PowerShell (any stock Windows 10/11 PC, no `git` needed):

```powershell
$ProgressPreference='SilentlyContinue'; $d="$env:TEMP\Choppy"; $z="$d.zip"; Remove-Item $d,$z -Recurse -Force -EA 0; try { [Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; Invoke-WebRequest https://github.com/1nstntKaRma/Choppy/archive/refs/heads/main.zip -OutFile $z -UseBasicParsing; Expand-Archive $z $d -Force; Set-ExecutionPolicy Bypass -Scope Process -Force; & "$d\Choppy-main\build.ps1" } finally { Remove-Item $d,$z -Recurse -Force -EA 0 }
```

| Choice | Result |
|---|---|
| **`[1] Install + Default file manager`** | Ctrl+V of files in Explorer opens Choppy (default). |
| **`[2] Install - right-click only`** | Windows' copy stays the default; right-click inside a folder → **Paste with Choppy**. |
| **`[3] Remove Choppy`** | Removes everything it added. |
| **`[4] Cancel`** | Changes nothing. |

Non-interactive: `-Shell Apply`, `-Shell RightClick`, `-Shell Revert` or `-Shell Cancel`.

### Option 2: Download Pre-Built Release

1. Download **`Choppy-v<version>.zip`** from the **[latest release](https://github.com/1nstntKaRma/Choppy/releases/latest)** and extract it.
2. Double-click **`Activate Choppy.cmd`**. To remove it, double-click **`Revert to Windows Copy.cmd`**.

> **Windows SmartScreen:** the exe isn't signed with a commercial certificate, so Windows may show *"Windows protected your PC"* on first run (*More info* -> *Run anyway*). Releases are built by GitHub Actions and list SHA-256 checksums (`SHA256SUMS.txt`).

---

## Choppy VS Windows

*Settings → Benchmark* times Choppy against Windows' own copy engine - the one Explorer uses - on every drive of your PC: one big file and many small files (plus a mixed folder in *Thorough*), from the system drive to each drive, back, and within each. Both copy the same files, take turns, and are timed until the copies are on the disk. Less than 4% apart is a **Marginal Tie**. The report is saved in `%LOCALAPPDATA%\Choppy\Logs`.

## The Window

- **Compact** or **Extended** - Choppy remembers your choice.
- **Quick toggles** (extended view): **Close at completion**, **Verify files** and **Speed limit**, for the copy that is running, and **Shut down** - the PC turns off once every copy is done (30 s to cancel).
- **File already there:** both files side by side - **Compare**, **Skip**, **Keep both** or **Replace**, with *Apply to all*. Or set one answer for every copy in Settings.
- **Side by side or queued:** copies that share no drive run at the same time, each in its own window; a copy on the same disk waits its turn. At the end, **Retry failed**, **Log** and **Open folder**.
- **History** (Settings): the last 100 copies - what, where to, when and how each ended - with **Retry** for a copy's failed files.

## Chopping Trees

See what fills your PC, a drive or a folder: right-click a folder → **SizeUp Folder**, a drive → **SizeUp Drive**, or *This PC* → **SizeUp My Computer**. Opening Choppy from the Start menu shows its start page.

- **Start page:** your PC down the left side, as in a file window - My Computer, every drive and its folders, Desktop, Downloads, Documents and more - and a card for each drive, grouped as drives, network drives and cloud drives, with a bar that turns from green to yellow, orange and red as it fills. **Network & Cloud @ My Computer** counts those drives in My Computer too; **Percent shows** what is used or what is free.
- **While it scans:** folders biggest first, rings around the folder you pick - one color per folder, names along their pieces - and beside them its **File Type** (videos, pictures, programs...) or **File Size** (its biggest files), by **Size** or **On disk**.
- **The whole path above the rings:** from My Computer down to the folder in the middle. Click a folder inside the scan to show it in the middle, or My Computer, a drive or a folder above the scan to scan it.
- **Quick on NTFS drives:** where Windows lets Choppy run as administrator without asking, a whole drive is read from its own file table, and folders Windows keeps closed to your account are counted too. Elsewhere the folders are listed as usual, and a *Read as administrator* link lists the folders closed to your account - Windows asks for an administrator's OK only when you click it.
- **Folders another program keeps to itself:** Choppy names the program and offers to close it and read them, or to skip.
- **Work right there:** pick several rows with Ctrl / Shift, as in Explorer. Right-click to open, show in Explorer, see Properties or copy paths. **Ctrl+C** copies files and folders, **Ctrl+V** on a folder pastes them there with Choppy.
- **Del** sends it to the Recycle Bin (**Undo** or Ctrl+Z puts it back), **Shift+Del** deletes it for good. **Force delete** (as administrator) closes programs running from inside, takes ownership, releases other programs' hold on it, and leaves what Windows still holds for the next restart.
- A link shows where it leads (*Link to C:\ProgramData*), and deleting it removes only the link. Windows' own folders and links, Program Files and your profile's main folders are left alone.
- Drag the lines between the panes to size them - Chopping Trees remembers its size and layout.

## Default File Manager

**On:** Ctrl+V of files in an Explorer window or on the desktop opens Choppy, and so does dragging files onto a folder there - moved or copied as Windows would pick (same drive = move, Ctrl / Shift too). A right-button drag shows Windows' own menu as usual: **Copy here** and **Move here** go to Choppy, its other entries stay as they are. Pasting text (renaming a file, the address bar, search), Alt (shortcuts) and drops on other programs stay Windows' own.

**Off:** Windows is left alone - right-click inside a folder → **Paste with Choppy**. (While it's on, that entry isn't there: every paste is Choppy's already.)

Switch it in Settings or from the tray icon. If Choppy in the tray ever closes without being quit, it starts itself again once it is fully closed - a Choppy that is only busy is left alone.

## Adaptive Engine

| Situation | What Choppy does |
|---|---|
| Move within one drive | Renames in place - nothing is copied |
| SSD / NVMe | Several files at once; big files read and written at the same time |
| Hard disk | Small files read in batches, in the order they lie on the disk; big files in large pieces with reads queued ahead |
| Both ends on one hard disk | Big files read in large blocks, then written, so the heads don't run back and forth |
| SSD in a USB case | Small files several at once; big files in one stream with little in flight, so the case keeps up |
| USB stick | One file at a time, in order |
| Network share / NAS | Many small files in flight, big files one at a time |

The badge in the window shows the choice: *Adaptive · 1 stream*.

## Careful With Your Files

- Big files are written as `<name>.chpart` and renamed when complete. Small new files go straight to their name, marked as unfinished (and hidden) until their last byte is written, so a copy that gets cut off is still recognized and redone.
- A move deletes an original only after its copy is flushed to the disk - and with **Verify** (xxHash64) on, only after the copy matches.
- **Resume:** after a crash or a power cut, the next start offers to finish the copy; files already there are kept, and a file the crash left unfinished is copied again.
- A dropped network is waited for, a file in use is tried again, a full destination pauses the copy. What still fails is listed for **Retry failed**.
- Dates, attributes and paths longer than 260 characters are kept.

## What It Changes On The PC

Everything is per user:

- `%LOCALAPPDATA%\Programs\Choppy\Choppy.exe` (and `build.ps1`, which removes it) + a Start menu shortcut
- An entry in Windows' list of apps (`HKCU\...\Uninstall\Choppy`)
- `HKCU\Software\Choppy` (settings) and `%LOCALAPPDATA%\Choppy` (logs, Benchmark reports)
- `HKCU\Software\Classes\{Directory, Directory\Background, Drive}\shell\ChoppySizeUp` (right-click *SizeUp Folder* / *SizeUp Drive*)
- `HKCU\Software\Classes\CLSID\{20D04FE0-3AEA-1069-A2D8-08002B30309D}\shell\ChoppySizeUp` (right-click *SizeUp My Computer* on *This PC*)
- Default file manager off only: `HKCU\Software\Classes\Directory\Background\shell\ChoppyPaste` (right-click *Paste with Choppy* inside a folder)
- Default file manager only: `HKCU\...\Run\Choppy` (tray at sign-in)

`Revert to Windows Copy.cmd` - or *Uninstall* in *Settings → Apps* - removes all of it (logs stay).

## License

[MIT](LICENSE) - by 1nstntKaRma. No telemetry. *Check for updates* (Settings: at startup, some seconds after it or every few days, or off) only asks GitHub which version is the latest; the link in *About* opens your browser only when you click it.
