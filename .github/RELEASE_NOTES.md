## Choppy v2.06

⚡ Windows 10 / 11 - fast, clear file copier ⚡ Everything that matters in one plain, dark window.

### What's in v2.06
- **Lighter while it waits:** Choppy's windows are now drawn without the graphics card, so the Choppy waiting in the tray no longer loads the graphics driver. It keeps much less memory and fewer threads while it waits, and stays small after copies too.
- **Quicker first window:** when Choppy isn't running yet, its copy window opens sooner.
- **Looks and runs as before:** texts and backgrounds already drawn are reused, so the windows look the same and a running copy window takes no more CPU than before.
- **Hebrew and Arabic folder names in the right order:** in the *FROM* / *TO* rows, a path with right-to-left folder names now shows its folders in the path's own order. Before, neighbouring right-to-left folders - or a folder like *2026* next to them - could swap places.
- **Copies as before:** the copy engine is the same as in v2.04 and v2.05.
- **Everything carries over:** your settings and unfinished copies (*Resume*) stay as they are.

### Install / Update
Choppy updates itself: click **Update to v2.06** in the tray icon's menu or at the top of Settings. To install it fresh:
1. Download **Choppy-v2.06.zip** and extract all files (or use the PowerShell one-liner from the README).
2. Double-click **Activate Choppy.cmd** (or run `build.ps1` and choose **[1]**).
3. Remove at any time with **Revert to Windows Copy.cmd**.
