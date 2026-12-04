# GVWin-RS architecture and reverse-engineering notes

## What the original product is
GlobalView for Windows (GVWin) 2.1 (1996) / 2.2 (1997) is Xerox Pilot + GlobalView (the Star /
ViewPoint successor) running on **GVWMAIN.EXE**, a software implementation of the Mesa "Guam"
processor (Watcom Win386 32-bit code inside a Win16 NE wrapper). Pilot reaches the PC through
Guam *agents* (disk, floppy, network, parallel, serial, TTY, keyboard, mouse, beep, display,
processor, reserved, stream). The stream ("CoProcessor") agent carries byte streams between
Mesa clients and Windows companion programs identified by server IDs:

| ID  | service                                   | original companion          |
|-----|-------------------------------------------|-----------------------------|
| 1   | PC File Access (DOS file service)         | PCFILACC.EXE (+PCFILE.DLL in 2.2) |
| 21  | TCP stream                                 | GVWMAIN/NET                 |
| 101 | Cut & Paste with the Windows clipboard     | CUTPASTE.EXE                |
| 102 | Interpress -> PostScript printing          | PSLINK.EXE + IP2PS.DLL      |
| 103 | Document conversion (Mastersoft W4W)       | MSLINK.EXE + W4W*.DLL       |
| 104/107 | Drag & drop GV <-> Windows             | DRAGDROP.EXE                |
| 105 | Online help (WinHelp: GVWIN.HLP, GVSYSMSG.HLP) | GVWHELP.EXE             |
| 106/108 | Workspace window control               | WNDCTRL.EXE                 |
| 109/110/111 | installer TTY / boot loader / installer streams | INSTALAG.EXE, BOOTSTR.EXE |

GDI printing (GDIPRT.EXE, TrueType), Link to Visual Recall (GVDDE.EXE), database access (DBA.EXE)
and the Launcher are further companions started from the `[AutoRun]` section of GVWIN.INI.

## Rust workspace
* `crates/mesa`    – Mesa CPU + agents (port of Dwarf/Duchess engine, cross-checked with
                     mesa-emulator-unix and the GVWMAIN binary).
* `crates/pilotfs` – what Setup's GVEXTRAS.DLL/NATIVINS.DLL did: MakeVolume from GVWBASE.DAT,
                     InstallBootFile, InstallFile, FetchFile(Rename), time parameters, boot
                     switches; PACKDESC.TXT interpreter (see docs/disk-format.md).
* `crates/hostsvc` – stream-agent services (see docs/host-integration.md).
* `crates/winhelp` – WinHelp 3.1 engine and viewer used for the Online Help service.
* `crates/pcl2pdf` – PCL (LaserJet) -> PDF for Desktop Printing.
* root crate       – front end (`gvwin` binary), `gvmkdisk` disk builder, ISO/SZDD media readers.

## Setup / installation (from GVSETUP.MST, SUBR.INC, GVEXTRAS.INC)
1. Copy PC files (`pcdata <inf-section> <dir>` lines) to C:\GVWIN etc. (help files, KEYBD.DAT,
   GVWIN.GRM germ, fonts for PS/GDI printing, ...).
2. `MakeVolume(disk, gvwbase.dat, sizeMB, 0, guam=1)`; sizes from VDISK.TXT.
3. `InstallBootFile(disk, BWSGUAM.BOO)` (from `Fetch User BWSGUAM.BOO` + `SET BOOT User <switches> Y`).
4. `InstallInit/InstallFile/InstallEnd` for `installfile gv0000NN.dat`.
5. `FetchInit/FetchFile/FetchFileRename/FetchEnd` for `Data User X` and
   `DecodeRename Fetch User X LongName`.
6. Write GVWIN.INI (`WriteGVWinIni`), time zone (`SetMesaTimeParameters`).
The 2.2 CD contains only changed files and is applied with the same machinery on top of 2.1.

## Keyboard
GVWMAIN maps Windows key events through KEYBD.DAT (`src/frontend/keyboard.rs` documents the
format: VK entries, then scan-code fallback; column 3 = key for "extended" events).

## Display
Pilot is told the display geometry by the display agent; any width/height is accepted
(the original capped the workspace at 1280x1024). Monochrome (1 bpp) and 8-bit colour
(256-entry LUT of 24-bit RGB) are supported; the host window can additionally scale.

## Developer modes / printer fonts
* WorkstationProfile (`1WRKSTAT.PRO` -> "WorkstationProfile") contains `[Application Loader]
  Developer: FALSE` and `[System] Developer: FALSE`; the disk builder flips both to TRUE.
* Printer fonts (PRNTFONT/*.PF*, Xerox names like `Xerox.XC1-3-3.Classic`) are normally
  installed by the user: Loader > Show Printer Fonts > Edit Font Directory > move fonts >
  Save Font Directory (which catalogs them).
