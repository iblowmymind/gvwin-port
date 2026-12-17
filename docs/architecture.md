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
* `crates/mesa`    – the Mesa CPU (PrincOps 4.0 plus the Guam ESC opcodes), the BitBlt core
                     and byte-colour COLORBLT ported from GVWMAIN, and the agents: disk, display
                     (monochrome and byte colour), keyboard, mouse, beep, parallel (the LaserJet
                     print job), processor, stream (with a native host-services hub), TTY,
                     network, floppy (a diskette image as drive A:). SUSPEND / quick restart writes
                     the machine to `OUTLOAD` (snapshot.rs). Primary source: docs/gvwmain-re.md.
* `crates/pilotfs` – what Setup's GVEXTRAS.DLL / NATIVINS.DLL did: Pilot volume creation, and
                     the NATIVINS install and fetch code run in an x86-32 interpreter (x86.rs,
                     nativins.rs; docs/nativins-re.md); the dynamic disk container GVWDSK
                     (page.rs).
* `crates/pcl2pdf` – LaserJet PCL (Xerox soft fonts, raster graphics, rules) to PDF.
* `crates/win16`   – a 16-bit Windows machine (286 CPU with the 386 operand-size extensions,
                     x87 FPU, NE loader, KERNEL / USER / GDI / KEYBOARD functions, DOS INT 21h)
                     that runs the Word-For-Word document filter DLLs for the MSLINK service.
* `crates/winhelp` – WinHelp 3.x reader (topics, phrases, links, contexts, keywords, fonts,
                     bitmaps, metafile screen shots).
* `crates/gvwin-uefi` – GVWin on bare-metal x86-64 UEFI PCs: the files on the EFI system
                     partition, the screen through GOP, USB / PS/2 input driven directly, SNP
                     Ethernet (docs/baremetal.md). It uses the root crate's library, which leaves
                     out its hosted-only modules on the UEFI target.
* root crate:
  * `src/hostsvc`  – the companion programs' stream services (docs/hostsvc-re.md) and GV Admin's
                     boot stream and script feeder (docs/gvadmin-re.md);
  * `src/frontend` – configuration (config.toml, converted from GVWIN.INI once), window, keyboard, display conversion, host
                     printing, host drag and drop and DDE, GV Admin's menu, scripted input,
                     the packaged-build data directory (docs/packaging.md);
  * `src/helpview` – the help viewer drawn with the Xerox TrueType fonts;
  * binaries: `gvwin` (GVWMAIN: window or headless), `gvbuild` (Setup's disk builder),
    `gvdisk` (raw <-> dynamic disks), `gvexpand` (SZDD files). The WinHelp viewer is drawn
    in GVWin's main window and receives input while open.

## Reverse-engineering sources and tools
The primary source is reverse engineering of the GVWin 2.2 binaries (GVWMAIN.EXE, NATIVINS.DLL,
STREAM.DLL, GVWADMIN.EXE and the host-service programs); Dwarf and mesa-emulator-unix are only
cross-checks. The findings are in docs/*-re.md and docs/hostsvc-*.md. The tools used are not in
the repository: a Watcom MQ loader and a GVWMAIN disassembler with relocations, a NATIVINS
disassembler, 16-bit NE module disassemblers, and a Unicorn harness that runs the real NATIVINS
install code (the oracle gvbuild was checked against). The CD images come from bitsavers
(scripts/fetch-cds.sh).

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

## Window, pointer and scroll bars
The window may be smaller than the workspace; it then scrolls (GVWMAIN 0x13bf4). The scroll
bars are the host's own where the front end can put them on the window: Windows' window scroll
bars (SetScrollInfo, WM_HSCROLL / WM_VSCROLL in the subclassed window procedure, as GVWMAIN
had them) and AppKit NSScrollers along the content view's edges on macOS (the knob is dragged;
the wheel scrolls). X11 has no scroll bar of its own (toolkits draw theirs), so there the
viewport (`src/frontend/viewport.rs`) draws and handles them.

The pointer is not captured: over the workspace Pilot's cursor replaces the host cursor. Where
the platform backend can create one it is a native host cursor, as in GVWMAIN; otherwise the host
cursor is hidden and Pilot's cursor is drawn into the presented frame. When the pointer leaves
the workspace (title bar, scroll bars, other windows) the host cursor shows normally, Pilot's
cursor is not drawn and Pilot's pointer stays where it was, much like a virtual machine with
pointer integration. Pilot's pointer warps (mouse agent setPosition) move the host cursor only
while it is over the window.

## Display
Pilot is told the display geometry by the display agent; any width/height is accepted
(the original capped the workspace at 1280x1024). Monochrome (1 bpp) and 8-bit colour
(256-entry LUT of 24-bit RGB) are supported; the host window can additionally scale.
`[Display] Mode=1` (four bit planes, 16 colours) is shown in byte colour: the four-plane
COLORBLT of GVWMAIN is not ported, and Pilot runs the same in either mode.

## Developer modes / printer fonts
* WorkstationProfile contains `[Application Loader] Developer: FALSE` and `[System]
  Developer: FALSE`; the disk builder flips both to TRUE in every copy: the embedded
  `GV000009.DAT` profile, `1WRKSTAT.PRO`, and serialized files DecodeRename-fetched as
  "WorkstationProfile" (notably the Chinese/Japanese `1USELWSP.FIL`, the copy that wins in
  a full installation).
* Printer fonts (PRNTFONT/*.PF*, Xerox names like `Xerox.XC1-3-3.Classic`) are normally
  installed by the user: Loader > Show Printer Fonts > Edit Font Directory > move fonts >
  Save Font Directory (which catalogs them).
* GlobalView catalogs new printer fonts while logging off ("Processing fonts"). With more than
  about 30 contour fonts at once it never finishes (all 93 `.PF_` fonts together are fine; all
  55 `.PP_` "-PS" fonts together stall, idle, after Start on the logoff sheet; either half of
  them, and two batches of 28 and 27 on the same disk, catalog). The cause was not found, so
  `build-disk.sh --printer-fonts` installs the fonts in batches of 25.
* With GVWin's default 4 MB of real memory (`nRealPages=8192`) font processing can deadlock
  Pilot's paging: the font converter (a priority-0 process) runs DI and then BLT from an MDS
  page the swapper has evicted. The page fault cannot complete while wakeups are disabled (the
  disk completion interrupt is held), the other processes run with WDC=1, Reschedule finds
  nothing runnable and traps with RescheduleError in a process that is on no ready queue; its
  next fault loops in `dequeue`. GVWMAIN's DI, BLT and Reschedule (0x19986: WDC != 0 ->
  RescheduleError) behave the same, so this is Pilot's behaviour under memory pressure.
  The port's default is 31 MB (`machine.memory_mb`, the most Pilot runs with; see "Memory
  limits"), which keeps all of the VM resident.
* The Chinese and Japanese printer fonts then stop at logoff with a cycling MP error report
  (Pilot's alternative to MP 0915 when no debugger is attached: the codes encode the failing
  process, procedure, address and stack), most likely GlobalView's own far-east bug.
  build-disk.sh leaves the `CHIN*` and `JPN*` printer fonts out.

## Memory limits
Measured with GlobalView's VM Stats (the menu at the top right of the screen, also at the logon
sheet) and the emulator's page map, booting a full 2.2 disk:
* **Virtual memory**: Pilot uses at most 65536 pages (32 MB) of the virtual memory the
  processor agent reports. With 64, 128 or 256 MB offered, VM Stats shows the same total of
  65536 pages (about 58600 allocated, 6900 free at the logon sheet), and no page above
  0x10000 is ever mapped. Pilot reads `virtualMemoryPageCount` as a long and keeps it, so
  the limit is in its VM allocator, not in the agent; lifting it would mean changing Pilot.
  Below 32 MB GlobalView does not finish starting (it allocates almost 60000 pages).
* **Real memory**: up to 31 MB (63488 pages). With 32 MB (65536 pages) Pilot stops at MP 915
  (it counts real pages in 16 bits). The germ maps pages just above real memory, so virtual
  memory must be larger than real memory (equal sizes fail in the germ with SM at
  vp = nRealPages). With 31 MB every page of the 32 MB VM can stay resident.

## Verified in GlobalView
* LaserJet desktop printing: LP LJ4 Printing loaded, Classic and graphics-heavy sample
  documents printed on the Local (LJ4 Mode) printer to PDF, on Letter and A4. A Blank
  Document's default font is Modern, so the Modern printer fonts are needed too (otherwise
  "Required fonts are not available"). Print to a copy of the Local printer on the desktop:
  copying a document onto the "Local" entry inside Workstation > Local Devices fails with
  "Courier error: noCourierAtRemoteSite", as GlobalView does.
* XDE-VP: a serialized XDE application copied in through PC File Access, loaded and run: the
  XDE window opens and the Tajo world comes up. Its herald's "Time not set! Create no files!"
  is XDE's own check (the date is outside its boot file's time frame), not an emulator fault.
* Host services: Help menu to the help viewer, Cut & Paste both ways, PC File Access (listing,
  serialized files, long names both ways), files dropped from the host file manager (X11)
  becoming GlobalView documents, window control at boot, GV Admin's ELO on/off.
* Quick restart: Logoff > Exit with Quick Restart > Start, YES in the attention window ->
  OUTLOAD; the next start resumes at the logon sheet without booting.
* The maintenance-panel code is drawn in place of the cursor (GVWMAIN 0x20cd0).

## Debugging switches (environment variables)
`GVWIN_TRACE_DISK`, `GVWIN_TRACE_AGENTS`, `GVWIN_TRACE_MP`, `GVWIN_TRACE_CLT`,
`GVWIN_TRACE_STREAM`, `GVWIN_TRACE_SV`, `GVWIN_CHECK_READY`, `GVWIN_STATS`, `GVWIN_RING=N`
(instruction ring dumped at MP 8888/9999), `GVWIN_LIVE_SHOT=file.png` (headless: a screenshot
every 15 s), `GVWIN_KEEP_PCL`, `WINHELP_DEBUG`; in crates/mesa/tests/germ_agents.rs
`GVWIN_SAMPLE`, `GVWIN_UNTIL_MP`, `GVWIN_RING_FROM`. MP 0915 means Pilot gave up and waits for
a remote debugger.

## Differences from GVWin still open
What GVWin 2.2 does that the port does not, found by going through GVWMAIN's string table,
its Windows calls and the companion programs:
* **Booting from a floppy** (`[Floppy] BootDrive`, `/l=floppy`): the floppy agent reads and
  writes diskette images, but the port does not boot from one.
* **PostScript printing** (PSLINK.EXE, stream server 0x66 "IP2PS Link": the Interpress master
  is converted to PostScript by IP2PS.DLL with the IPproc.ps prolog and printed on the Windows
  printer; `[PSPrint] Banner`): not implemented; printing works through the LaserJet path.
* **LP Windows printing** (GDIPRT.EXE, Windows printer drivers with the Xerox TrueType fonts):
  not implemented.
* **GlobalView Quick Tour** (TBOOK.EXE gvwinqt.tbk, a ToolBook book): the help service runs
  `[Tutorial] TutorialCmdLine`, which only works where that program can run.
* **The boot-option dialog** GVWMAIN shows without `/l=` ("Boot GVWin from Rigid Disk / Boot
  Installer from Floppy / from Network"): the port boots from the disk (the GlobalView icon's
  command line was `gvwin.exe /l=disk`).
* The Control menu's Help and Terminate items exist on Windows only (X11 and macOS windows have
  no such menu; Terminate follows from closing the window when GlobalView does not answer).

## Floppy agent (GVWMAIN fpyagent.c)
GVWMAIN drove the PC's floppy drives through the BIOS (INT 13h) with a DMA buffer
(0x5a34 transition, 0x584c call, 0x5d6c start, 0x6008 completion). The FCB (0x2c bytes) holds
the next IOCB, interrupt selector, stop / stopped words, the number of drives (from the BIOS)
and a 16-byte DCB per drive: device type from INT 13h AH=8 (0x13; 80 cylinders with 15 / 18 /
36 sectors: 0x15 / 0x17 / 0x16), cylinders, heads, sectors per track, ready 1, changed 0, two
sided 1, tries 1. An IOCB: device, function (0 nop, 1 read, 2 write, 3 write deleted, 4 read
ID, 5 format), cylinder, head / sector, data pointer, increment flag (bit 15), count, density,
sector length (words), sectors per track, status, next IOCB.
* nop reads cylinder 1 sector 1 and writes it back: the status tells a missing, changed or
  write-protected diskette.
* read / write move up to the DMA buffer's worth of sectors per BIOS call; each sector's first
  `sector length` words are copied with their bytes swapped (big-endian words on the diskette),
  so GlobalView's 128-byte track-0 sectors are the first 128 bytes of 512-byte PC sectors. The
  address then advances by sector, head and cylinder, the data pointer by the sector length.
* format formats every track of the diskette, whatever the IOCB asks, then leaves the address
  `count` tracks on.
* BIOS status → FloppyDiskFace.Status: 0 good (1), 2 / 4 / 0xa record not found (6), 3 write
  protected (10, writeFault), 5 / 0x20 / 0x40 / 0x80 / other not ready (3), 6 disk change (2),
  0xb cylinder error (4), 0xc header error (7), 0x10 CRC data error (8); a device above 2: 14.

The port (`FloppyAgent` in crates/mesa/src/agents/devices.rs) does the same on a raw sector
image (360 KB to 2.88 MB, geometry from its size) as drive A:; a read-only file is a
write-protected diskette. Write-deleted and read-ID requests, which GVWMAIN never completes,
get invalidOperation. Checked in GlobalView: Floppy Disk Properties → Format on a blank 1.44 MB
image, a document copied onto it and back, the volume read again after a restart.
