## Choppy v2.06

⚡ Windows 10 / 11 - fast, clear file copier ⚡ Everything that matters in one plain, dark window.

### What's in v2.06
- **Size up:** right-click a folder or a drive → *Size up with Choppy* (or open Choppy and pick a drive, the whole PC or a folder) to see what fills it - folders biggest first, rings, kinds of files and the biggest files, by size or by room on the disk.
- **Clean up from there:** *Del* sends to the Recycle Bin, *Shift+Del* deletes for good, and *Force delete* (as administrator) also deals with programs holding on to it. Windows' own folders, Program Files and your profile's main folders are never deleted.
- **Quick on NTFS drives:** where Windows lets Choppy run as administrator without asking, a whole drive is read from its own file table, and folders closed to your account are counted too. Elsewhere the folders are listed as usual - nothing is asked.
- **Drag and drop uses Choppy:** with *Default file manager* on, files dragged onto a folder in Explorer or on the desktop are copied or moved by Choppy - the same move or copy Windows would pick (Ctrl / Shift too). A right-button drag, Alt and drops on other programs stay Windows' own.
- **Copies side by side:** copies that share no drive now run at the same time, each in its own window. A copy on the same disk still waits its turn.
- **Shut down when done:** a small *Shut down* toggle in the extended view turns the PC off once every copy is done, after a 30 s countdown you can cancel.
- **History:** *Settings → History* lists the last 100 copies - what, where to, when, how each ended - with *Retry* for a copy's failed files.
- **Lighter while it waits:** Choppy's windows are now drawn without the graphics card, so the Choppy waiting in the tray no longer loads the graphics driver. It keeps much less memory and fewer threads while it waits, and stays small after copies too.
- **Quicker first window:** when Choppy isn't running yet, its copy window opens sooner.
- **Looks and runs as before:** texts and backgrounds already drawn are reused, so the windows look the same and a running copy window takes no more CPU than before.
- **Hebrew and Arabic folder names in the right order:** in the *FROM* / *TO* rows, a path with right-to-left folder names now shows its folders in the path's own order. Before, neighbouring right-to-left folders - or a folder like *2026* next to them - could swap places.
- **Same copy engine:** each copy is copied as in v2.04 and v2.05.
- **Everything carries over:** your settings and unfinished copies (*Resume*) stay as they are.

### Install / Update
Choppy updates itself: click **Update to v2.06** in the tray icon's menu or at the top of Settings. To install it fresh:
1. Download **Choppy-v2.06.zip** and extract all files (or use the PowerShell one-liner from the README).
2. Double-click **Activate Choppy.cmd** (or run `build.ps1` and choose **[1]**).
3. Remove at any time with **Revert to Windows Copy.cmd**.
