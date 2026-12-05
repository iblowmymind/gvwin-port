# GVWin-RS

A cross-platform re-implementation, in Rust, of Xerox GlobalView for Windows 2.2: the Mesa
"Guam" processor and agents that GVWMAIN.EXE provided, the host services that GVWin's
companion programs provided (on-line help, ...), the Setup program's disk builder, and the
LaserJet desktop-printing path turned into PDF. It needs no host drivers, daemons or Windows
components; the only inputs are the original GVWin 2.1 and 2.2 CDs.

## Building a ready-to-run GlobalView
```bash
scripts/build-disk.sh                     # a few minutes
scripts/build-disk.sh --printer-fonts     # also installs the printer fonts (~40 minutes)
```
downloads the two CD images from bitsavers (or takes them as arguments:
`scripts/build-disk.sh [--printer-fonts] GV21.iso[.gz] GV22.iso OUTDIR`) and produces
`gvwin-2.2/`:

1. `gvbuild` creates the largest volume GVWMAIN can address (1020 MB, stored as a dynamically
   allocated GVWDSK container that grows as pages are written), installs every GVWin 2.1
   package and module exactly as Setup's NATIVINS.DLL does (its x86 code is run by an
   interpreter), applies the 2.2 upgrade (US English), enables System Developer and Loader
   Developer mode in the WorkstationProfile, and copies the germ, keyboard table, help files,
   Xerox TrueType fonts, GV Admin's files and a GVWIN.INI next to the disk. The GVWIN.INI asks
   for 16 MB of real memory (`nRealPages=32768`, `gvbuild --real-pages N`; Setup offered this
   in Advanced Config): with GVWin's default 4 MB, font processing can deadlock Pilot's paging.
   Like Setup, it writes Pilot's time zone into the disk: the host's, or `gvbuild --timezone
   TZ` with a POSIX rule such as `CET-1CEST,M3.5.0,M10.5.0/3` (`gvdisk timezone` changes it
   later).
2. With `--printer-fonts` the printer fonts of the CD go in 25 at a time: `gvbuild
   --add-fonts` puts a batch on the disk, then `gvwin` runs GlobalView unattended
   (scripts/postinstall.gvs): logs on, catalogs the batch in the Font Loader (Save Font
   Directory) and logs off with Exit. (Cataloging all of them in one logoff never finishes;
   batches do.) The Chinese and Japanese printer fonts are left out: GlobalView stops
   processing them at logoff with an error report. Without the option the fonts are installed
   as with GVWin: copied from the CD into the Font Loader through PC File Access.

## Desktop packages
The Package workflow builds a Linux AppImage, a macOS app and a Windows .exe. Each carries the
whole installation (about 16 MB compressed), built in CI from the bitsavers CD images. On the
first run it unpacks into the per-user data directory, then runs from there. That directory is
`%APPDATA%\gvwin-port`, `~/Library/Application Support/gvwin-port` or
`~/.local/share/gvwin-port`. See [docs/packaging.md](docs/packaging.md).

## Running
```bash
target/release/gvwin --dir gvwin-2.2
```
Options (`gvwin --help`): `--size WxH` any workspace size, `--color` / `--mono` (256 colours
work on true-colour hosts too), `--scale n`, `--fullscreen`, `--headless`, `--script FILE`.
GVWIN.INI is read like GVWin did (`[Window] WorkspaceWidth/Height`, `[Display] Mode`,
`[Disk] DiskPath`, `[Help]`, `[Print]`, `[Processor] ID`).
The window can be made smaller than the workspace; it then scrolls as GVWin's did, with scroll
bars on the right and at the bottom (drag the thumb, click the track to page, mouse wheel,
Shift + wheel sideways). Its place and size are kept in `[Window] Window=`.

* Printing: GlobalView's LaserJet desktop printing (Xerox fonts sent as PCL soft fonts) is
  converted to a temporary PDF and handed to the host's print dialog / spooler. GlobalView
  formats for the paper chosen on its print sheet (Letter, Legal, A4) but sends no page size,
  so the printer's default paper decides: set it with `[Print] Paper=A4` (default Letter).
* Help: the Help menu opens `gvhelp`, a WinHelp viewer drawing with the Xerox fonts.
* PC services as GVWin's companion programs provided them: PC File Access (long file names,
  `[Drives] C=/home/me` maps DOS drives on non-Windows hosts), Cut & Paste with the host
  clipboard, window control, launcher, install agent, drag and drop (files dropped on the
  window from the host's file manager: X11, Windows, macOS; DRAGDROP's drag-out protocol is
  there too, with `[DragDrop] DefaultPath`, by default the host's Desktop folder, but GlobalView's
  own Drag And Drop application (GVWin 2.1, also on the 2.2 CD) never starts a drag out: its
  release notes say dragging icons out to Windows is not supported), DDE (on Windows GlobalView is
  the DDE server "CUSPDDE" for other programs, as with GVDDE.EXE).
* GV Admin: `gvwin --dir gvwin-2.2 --admin` opens GVWADMIN's options before GlobalView boots:
  Extended Language Printing Enhancement on/off (larger print-formatter workspace for
  Chinese/Japanese documents, boot switch `f`), Error Recovery (delete workspace software /
  basic / user-defined applications, GV File Check), the GV Installer, and Boot Switches for
  one start. Like GVWADMIN they boot the NS Installer from the boot stream and type the task's
  installer script into it (`gvwin --admin elo-on` etc. runs one task without the menu).
  GVWADMIN's Reserved Disk Administration is not needed: the disk is created at the largest
  size GVWMAIN can address and only grows as it fills (move it with `[Disk] DiskPath`).
* Floppy: a diskette image (raw sectors, 360 KB to 2.88 MB, e.g. a blank 1.44 MB file made
  with `truncate -s 1440k a.img`) is drive A:: `--floppy a.img` or `[Floppy] Image=a.img`, or
  drop a `.img` / `.ima` / `.vfd` / `.flp` file on the window to put it in the drive. Open
  Workstation → Local Devices → Floppy Drive; Props (F12) has Format. A read-only file is a
  write-protected diskette.
* Network: the Ethernet agent attaches to Dodo's NetHub (XNS servers, other emulators) or to a
  real interface through Npcap / libpcap (`[Network] Network_Type=NetHub|PCap`,
  docs/network.md).
* Document conversion (MSLINK): GlobalView's file conversions run the original Word-For-Word
  filter DLLs from the CD in a built-in 16-bit Windows machine (crates/win16).
* Database access (DBA): GlobalView's database queries go to the host's ODBC data sources
  (odbc32 on Windows, unixODBC or iODBC elsewhere); docs/dba-re.md.
* `/l=disk|net|stream` and `/s=SWITCHES` work as on GVWMAIN's command line.
* Exit with Quick Restart (confirm the caution with YES) saves the machine to `OUTLOAD` in the
  GVWin directory; the next start resumes from it, as GVWMAIN did.
* While booting or on errors the maintenance-panel code is shown in place of the cursor.
* `gvdisk info|to-raw|to-dynamic` converts disks between the raw and dynamic formats.

## Layout
`crates/mesa` processor and agents, `crates/pilotfs` volumes and the NATIVINS interpreter,
`crates/pcl2pdf` LaserJet to PDF, `crates/winhelp` WinHelp files, `src/` front end, host
services, help viewer and tools. Reverse-engineering notes are in `docs/`.

Xerox media and binaries are not part of this repository.
