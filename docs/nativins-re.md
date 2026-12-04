# NATIVINS.DLL (Setup's Mesa-side installer) — reverse engineering notes

NATIVINS.DLL is a Watcom Win386 DLL (MQ 32-bit image, loader /home/user/re/mq.py). Setup's
16-bit GVEXTRAS.DLL calls one NATIVINS entry (pointer at `[0x10]`) with a function code. All
inner routines use the Watcom register convention (eax, edx, ebx, ecx, then stack) and report
errors through setjmp/longjmp (`[0xeb80]` = jmp_buf, longjmp at 0xb2ab with the code in edx).
Validation oracle: /home/user/re/nvrun.py runs the real routines under Unicorn with stubbed C
runtime calls; /home/user/re/nvinstall.py performs a Setup-equivalent install.

## Function codes (GVEXTRAS -> NATIVINS)
| code | function | entry | inner |
|---|---|---|---|
| 1 | MakeVolume(disk, base, MB, incremental) | 0x2580 | 0x5108 (LV builder 0x5464) |
| 2 | InstallInit(disk) | 0x27b8 | 0x4f80 |
| 3 | InstallFile(file) | 0x2898 | 0x4d44 |
| 4 | InstallEnd | 0x2a00 | 0x4b6c(1), 0x9ef0, 0x9718 |
| 6 | FetchInit(disk) | 0x2ad8 | 0x4980 |
| 7 | FetchFile(file) | 0x2d1c | 0x3bfc(file, 0) |
| 8 | FetchFileRename(file, name) | 0x2e88 | 0x3bfc(file, name) |
| 9 | FetchEnd | 0x303c | 0x41cc, 0x4b6c(0), 0x9ef0, 0x9718 |
| 10 | FetchPagesFree | 0x2c40 | |
| 11 | InstallBootFile(disk, boot) | 0x331c | 0x3434 |
| 12 | SetTimeParameters(disk, dir, zone, min, beginDST, endDST) | 0x3214 | 0x6320 |
| 13 | SetUserSwitches(disk, switches) | 0x3114 | 0x5cac |
| 14 | InstallCleanUp | 0x2764 | |
| 15 | FetchAbort | 0x2cc0 | |

## Errors (longjmp codes seen)
* 5: page buffer request above 1500 pages (allocator 0x8960). A host-memory guard; it makes
  InstallInit fail for reserved disks above ~240 MB. Not a format limit.
* 6: malloc failed. 0x17: disk not a GVWin volume. 0x65: volume check failed. 0x28: input
  file is not a serialized file (seal 0x17ee). 0x29: no room for the file.

## MakeVolume (0x5108 / 0x5464)
* GVWBASE.DAT (10 pages): 2 physical-volume roots (seal 0xa28a), the "Scavenger" LV root
  (0xb2cb), marker (0xd34d), 2 pages (0x6596), the "User" LV root, marker, 2 pages.
* The disk is MB * 2048 pages plus about 7520 pages of overhead, rounded up to 32 pages.
* Scavenger LV: 4000 pages (7500 from 40 MB up), placed at page 10, then a marker page, then
  the User LV. Physical-volume roots are written to pages 0 and 5.
* Local time parameters: PV root offset 0x1f8 = 1 (valid), 0x1fa = LONG packed as
  `((((minutes << 9) + endDST) * 2 + direction) << 4 + zone) << 11 + beginDST`
  (direction 0 = west). MakeVolume's default is PST (zone 8 west, DST days 98..305).
* Setup computes the time parameters from a TZ-style string (GVEXTRAS 0x53cd:
  `[+|-]H[:MM]` then the DST rule) and calls SetTimeParameters (0x6320) on pages 0 and 5.

## Install (pre-built chunks gv0000NN.dat)
* Header: N <= 31 entries of 12 bytes (pageCount, fileID, flags; flag 0x10 = boot file).
  InstallFile allocates and copies the pages; InstallEnd(1) records the boot file location
  (0x768) — calling it with 0 leaves the boot pointer empty (germ reads a zero page).

## Fetch (serialized files from the CD)
* Input: Xerox serialized file, big-endian, header page seal 0x17ee. FetchFile reads the first
  page, swaps it into little-endian words (and LONGs into low-word-first order), optionally
  stores a new name (DecodeRename: up to 100 characters at header +0x1c, length at +0x81).
* Builds a leader page (seal 0xaaaa, version 0x8ae): type from header +0xc, create/write
  times, page count = (byte length + 511) / 512, name length and characters at +0x22,
  then allocates runs (0x44a0) and copies the data pages (0x9210 / 0x9234 / 0x8d14).
* After each file, its file ID is appended as octal text to the fetch list (0x40cc).
* FetchEnd writes that list as a file of type 0x2405 and records it in a root file
  (ID 0x12, seal 0x75d7) referenced from the LV root (+0xc2); GlobalView processes it when it
  starts.

## Disk byte order
GVWIN001.DSK stores each 16-bit word little-endian (GVWMAIN reads pages straight into its
little-endian Mesa memory).
