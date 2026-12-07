## Choppy v2.51

⚡ Windows 10 / 11 - fast, clear file copier ⚡ Everything that matters in one plain, dark window.

### What's in v2.51
- **Links look like links:** in Chopping Trees, a link to another folder (a junction or a symbolic link) now has its own icon and says where it leads - *Link to C:\ProgramData* - where the size used to be, so it is easy to tell apart from a folder or a file. Pointing at it tells more.
- **Windows' own links are left alone:** the links Windows keeps for programs that still use older folder names - such as *All Users* and *Default User* in C:\Users - aren't deleted from Chopping Trees; it says why instead.
- **Deleting a link deletes only the link:** the question says so, and the folder it leads to stays as it is.
- **Undo:** what Chopping Trees moved to the Recycle Bin can be put back where it was with *Undo* beside the message, or Ctrl+Z - the last one first.
- **Clearer before deleting for good:** Shift+Del and Force delete now say plainly that the item won't go to the Recycle Bin and that this can't be undone.
- **Cloud folders counted:** folders that cloud storage apps keep in sync are now counted in folder scans instead of being passed over as links.
- **Everything carries over:** your settings and unfinished copies (*Resume*) stay as they are.

### Install / Update
Choppy updates itself: click **Update to v2.51** in the tray icon's menu or at the top of Settings. To install it fresh:
1. Download **Choppy-v2.51.zip** and extract all files (or use the PowerShell one-liner from the README).
2. Double-click **Activate Choppy.cmd** (or run `build.ps1` and choose **[1]**).
3. Remove at any time with **Revert to Windows Copy.cmd**.
