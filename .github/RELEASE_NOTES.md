## Choppy v2.04

⚡ Windows 10 / 11 - fast, clear file copier ⚡ Everything that matters in one plain, dark window.

### What's in v2.04
- **Small files onto a hard disk go straight to the disk:** before, they went into Windows' memory first, and the disk then had to write them back one by one, each with its own trip to the file system's log - most of the time went by after the copy said done. Now Choppy writes them past that memory, 4 at once, and the copy is done when the files are really on the disk - which now comes much sooner. On the test PC, until everything was on the disk: 1,000 small files from the NVMe to a hard disk **3.6 s** instead of 5.1 s, 2,000 tiny files **2.9 s** instead of 5.3 s, 1,000 small files within one hard disk **6.6 s** instead of 8.4 s, 300 small files from a NAS onto a hard disk **1.3 s** instead of 1.9 s.
- **Small files from a hard disk:** 32 reads wait at the disk instead of 4 - small files lie all over a disk that has been in use, and with more of them waiting the disk picks the nearest one next. 1,000 small files from a hard disk to the NVMe: **3.5 s** instead of 4.0 s.
- **Between two hard disks:** small files go in batches of 256, so one batch is read from the first disk while the last one is written to the other. 1,000 small files from one hard disk to another: **6.1 s** instead of 10.3 s.
- **Within a USB SSD:** small files are read several at once and written 8 at once. 1,000 small files within each of two 10 Gbps USB SSDs: **0.7 s** instead of 1.2 s and **0.9 s** instead of 1.3 s; a mixed folder 13-19% less time.
- **Everything else as before:** big files already went at the speed of the drives, and copies between SSDs or onto a network share keep their way.
- **Just as careful:** every kind of copy and move was checked against v2.03 file by file - contents, dates, attributes, extra streams, conflicts, *Resume*, *Check every copy* - with the same results. A file still gets its real name, or loses its unfinished mark, only once it is complete.
- **Everything carries over:** your settings and unfinished copies (*Resume*) stay as they are.

### Install / Update
Choppy updates itself: click **Update to v2.04** in the tray icon's menu or at the top of Settings. To install it fresh:
1. Download **Choppy-v2.04.zip** and extract all files (or use the PowerShell one-liner from the README).
2. Double-click **Activate Choppy.cmd** (or run `build.ps1` and choose **[1]**).
3. Remove at any time with **Revert to Windows Copy.cmd**.
