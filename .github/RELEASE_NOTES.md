## Choppy v2.50

⚡ Windows 10 / 11 - fast, clear file copier ⚡ Everything that matters in one plain, dark window.

### What's in v2.50
- **Chopping Trees:** the view that shows what fills a drive, a folder or the whole PC now goes by the name *Chopping Trees* - in its window, on its start page and in its messages.
- **SizeUp Folder and SizeUp Drive:** the right-click entries are now *SizeUp Folder* on folders (and inside a folder) and *SizeUp Drive* on drives, each with Choppy's icon.
- **Folders another program keeps to itself:** when a program keeps some folders to itself, so what is in them can't be counted, Chopping Trees names the program once the scan ends and offers to close it and read those folders - or to skip. Skipped, it isn't asked again while the window is open; clicking *N folders not read* brings the choice back. Only that program is closed, and anything unsaved in it is lost, as the message says.
- **Drive scans start sooner:** where Windows lets Choppy run as administrator without asking, the helper that reads a drive's file table gets going as the window opens, so the reading starts a moment sooner. It ends by itself when it isn't needed.
- **Clearer while it starts:** while the first part of a drive's file table is read, the window says *Reading the drive table...* instead of showing 0 %.
- **Read as administrator, when you choose:** on PCs where Windows asks for an administrator's OK, a small *Read as administrator* link next to *N folders not read* lists the folders closed to your account. Windows asks only when you click it - nothing is asked on its own.
- **On disk adds up the same either way:** small files kept inside the drive's file table now count the same room on the disk whether a folder is read from the table or listed, so the *On disk* totals agree.
- **Everything carries over:** your settings and unfinished copies (*Resume*) stay as they are.

### Install / Update
Choppy updates itself: click **Update to v2.50** in the tray icon's menu or at the top of Settings. To install it fresh:
1. Download **Choppy-v2.50.zip** and extract all files (or use the PowerShell one-liner from the README).
2. Double-click **Activate Choppy.cmd** (or run `build.ps1` and choose **[1]**).
3. Remove at any time with **Revert to Windows Copy.cmd**.
