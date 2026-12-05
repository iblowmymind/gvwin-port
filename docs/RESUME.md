# Where work stopped (resume notes)

Primary source is reverse engineering of the GVWin 2.2 binaries (GVWMAIN.EXE, NATIVINS.DLL,
STREAM.DLL and the host-service programs); Dwarf / mesa-emulator-unix are secondary
cross-checks only. RE findings: docs/gvwmain-re.md, docs/nativins-re.md, docs/stream-re.md,
docs/hostsvc-re.md. RE tools (not in the repository, /home/user/re): mq.py (Watcom MQ loader),
gvdis.py (GVWMAIN disassembler with relocations), nvdis.py (NATIVINS), ne.py / ne16.py / g16.py
(16-bit NE modules), nvrun.py / nvinstall.py (Unicorn harness running the real NATIVINS install
code, used as the oracle for gvbuild), listings *.lst, svc/*.lst (host-service programs).
Media: /home/user/media/{cd21,cd22,x21,x22,gv21.iso,gv22.iso}. If the container was recycled:
re-download the ISOs (scripts/build-disk.sh does it) and recreate the tools from the docs.

## Status
* crates/mesa: complete Mesa CPU (PrincOps 4.0 + Guam ESCs), BitBlt core and byte COLORBLT
  ported from GVWMAIN, all agents (disk, display mono/byte colour, keyboard, mouse, beep,
  parallel = LaserJet print job, processor, stream with a native host-services hub, tty,
  network stub, floppy not-ready), SUSPEND / quick restart (snapshot.rs, file OUTLOAD).
* crates/pilotfs: Pilot volume creation and the NATIVINS install/fetch code run in an x86-32
  interpreter (x86.rs, nativins.rs); dynamic disk container GVWDSK (page.rs).
* crates/pcl2pdf: LaserJet PCL (Xerox soft fonts, raster, rules) -> PDF.
* crates/winhelp: WinHelp 3.x reader (topics, phrases, links, contexts, keywords, fonts,
  bitmaps, metafile screen shots).
* src/bin: gvwin (front end, window or headless + scripts), gvbuild (disk builder: 2.1 + 2.2
  + all packages + printer fonts + developer flags; installs Xerox TrueType fonts), gvhelp
  (help viewer), gvdisk (raw <-> dynamic), gvexpand (SZDD).
* src/hostsvc: help service (server 0x69) verified with GlobalView's Help menu.
* scripts/build-disk.sh + scripts/postinstall.gvs: full unattended build. The post-install
  run (Font Loader > Save Font Directory, logoff) is being verified (see below).

## In progress
1. **Logoff "Processing fonts" never finishes with too many contour fonts at once.**
   Bisected (gvbuild --printer-fonts LIST, headless post-install): all 93 .PF_ fonts OK, all 55
   .PP_ ("-PS") fonts stall, each half of those OK, 16 MB real memory doesn't help, and two
   batches (28 + 27) on the same disk both catalog. Still stalls (idle, 0% CPU, after Start on
   the logoff sheet) with the process-switch fix (dfa93d5). Root cause undetermined;
   build-disk.sh installs the fonts in batches of 25, which works (the user approved batches).
   **CJK batch / LJ4 font processing deadlock at 4 MB real memory** (nRealPages=8192): the
   font converter (a priority-0 process) executes DI and then BLT (pc 0x500, global frame
   0x4eedc) from an MDS page Pilot's swapper has evicted. The page fault cannot complete with
   wakeups disabled (the disk completion interrupt is held), other processes run with WDC=1,
   Reschedule finds nothing runnable -> RescheduleError trap in a process that is on no ready
   queue -> its next fault loops forever in `dequeue` (or "no state vector for priority 0").
   GVWMAIN's DI, BLT and Reschedule (0x19986: WDC != 0 -> RescheduleError) match ours, so this
   is Pilot behaviour under memory pressure, timing-dependent. With nRealPages=32768 (16 MB,
   a value Setup's Advanced Config allows) the batch passes; gvbuild now writes 32768 by
   default (`--real-pages N`). With 16 MB the batch then stops at logoff with a cycling MP
   error report (Pilot's alternative to MP 915 when no debugger is attached: the codes
   encode the failing process, procedure, address and stack; seen e.g. 0085, 0223, 2021):
   very likely GlobalView's own far-east bug, not debugged. build-disk.sh leaves the CHIN*
   and JPN* printer fonts out. Diagnostic patch (event ring, per-instruction trace) kept in the
   session scratchpad as diag-wdc.patch, not committed.
2. Host services: all implemented (src/hostsvc). Host-side drops: X11 (XDND via an
   XdndProxy window; test sender examples/xdnd_send.rs, verified), Windows (WM_DROPFILES by
   subclassing the window) and macOS (NSWindow dragging destination added at run time); the
   Windows DDEML server "CUSPDDE" (src/frontend/hostdde.rs). Windows and macOS code is
   type-checked only (cargo check --target x86_64-pc-windows-gnu; the macOS module alone for
   aarch64-apple-darwin, minifb's Objective-C does not build here), not run.
   GV Admin (docs/gvadmin-re.md, src/hostsvc/admin.rs, src/frontend/adminui.rs): verified
   elo-on / elo-off end to end (the Installer ran the script; switch f set and cleared in the
   User volume's boot switches). Error Recovery tasks and File Check not yet run.
3. Four-bit-plane COLORBLT (16 colours): dropped; [Display] Mode 1 shows in byte colour.

## Verified
* LaserJet desktop printing end to end: LP LJ4 Printing loaded, a Classic document printed on
  the Local (LJ4 Mode) printer -> PCL -> PDF (needs the Modern fonts too: a Blank Document's
  default font; without them GlobalView says "Required fonts are not available"). Print to a
  copy of the Local printer on the desktop (or pick it with the document's Print button):
  copying a document onto the "Local" entry inside Workstation > Local Devices gives the plain
  print sheet and fails with "Courier error: noCourierAtRemoteSite" (GlobalView behaviour,
  same with older builds of the emulator).
* XDE-VP (GV Win): the user's serialized application (made on 2.3) copied in through PC File
  Access, copied into the Loader and Run on a 2.2 disk: the XDE 15.0VP window opens, the
  workspace menu's XDE entry and Cover desktop show the Tajo world (herald, Window Mgr and root
  menus). The herald's "Time not set! Create no files!" is XDE's own check (current date
  outside the bootfile's time frame, see Dwarf's xdeNoBlinkWorkAround), not an emulator bug.
* Host file drop (X11): a text file dropped on the desktop became a GlobalView document with
  its contents (icon named with the DOS path, as DRAGDROP.EXE sends full paths).
* Cut & Paste both ways (window clipboard menu); long file names both ways (GlobalView sends
  the 8.3 and the long name when copying to the PC; the long one is created).
* PC File Access: listing with GlobalView names (serialized files, LZ-expanded), copying CD
  fonts to the desktop deserializes them; all commands as PCFILACC (docs/hostsvc-audit.md).
* Quick restart: Logoff > Exit with Quick Restart > Start, click YES in the attention window ->
  SUSPEND -> OUTLOAD; the next start resumes from it (logon sheet, no boot).
* MP code as cursor (GVWMAIN 0x20cd0), Courier New 13 ppem digits.
* Help menu -> help service -> gvhelp; window control boot exchange.

## Debugging aids (env vars)
GVWIN_TRACE_DISK, GVWIN_TRACE_AGENTS, GVWIN_TRACE_MP, GVWIN_TRACE_CLT, GVWIN_TRACE_STREAM,
GVWIN_LIVE_SHOT=file.png (headless: screenshot every 15 s), GVWIN_KEEP_PCL, WINHELP_DEBUG,
GVWIN_RING=N (instruction ring dumped at MP 8888/9999), GVWIN_CHECK_READY, GVWIN_TRACE_SV,
GVWIN_STATS;
in crates/mesa/tests/germ_agents.rs: GVWIN_SAMPLE, GVWIN_UNTIL_MP / GVWIN_RING_FROM.
MP 0915 = Pilot gave up and waits for a remote debugger.
