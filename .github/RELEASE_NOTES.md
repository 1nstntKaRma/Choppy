## Choppy v2.03

⚡ Windows 10 / 11 - fast, clear file copier ⚡ Everything that matters in one plain, dark window.

### What's in v2.03
- **USB SSDs that don't say what they are now copy as SSDs:** some USB cases never tell Windows whether the drive inside has to seek, and Choppy copied such a drive like a USB stick - one file at a time. Now a USB drive that takes TRIM and calls itself a fixed disk is copied like the SSD it is. On the test PC, 1,000 small files to or from a 10 Gbps USB SSD took about **0.8 s** instead of 1.1-1.2 s, and a mixed folder 20-30% less time. A copy within that drive keeps its old way (it can't read and write at once).
- **Small files from a hard disk, faster:** each batch of small files is read with 4 reads waiting at the disk (it no longer waits for one to end before asking for the next), and into an SSD the batch is written 8 files at once. On the test PC, 1,000 small files from a hard disk to the NVMe took about **2.3 s** instead of 2.9 s; within one hard disk 5-10% less time.
- **Network shares:** many small files go 32 at a time instead of 16 - a NAS spends a fixed time on each file. On the test NAS, many small files took 7-35% less time onto it, off it and within it (250 small files onto it: **8.2 s** instead of 12.5 s). Adaptive mode still tries more on a long copy.
- **Just as careful:** every kind of copy and move was checked against v2.02 file by file - contents, dates, attributes, extra streams, conflicts, *Resume*, *Check every copy* - with the same results.
- **Everything carries over:** your settings and unfinished copies (*Resume*) stay as they are.

### Install / Update
Choppy updates itself: click **Update to v2.03** in the tray icon's menu or at the top of Settings. To install it fresh:
1. Download **Choppy-v2.03.zip** and extract all files (or use the PowerShell one-liner from the README).
2. Double-click **Activate Choppy.cmd** (or run `build.ps1` and choose **[1]**).
3. Remove at any time with **Revert to Windows Copy.cmd**.
