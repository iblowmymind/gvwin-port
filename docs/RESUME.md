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
   batches (28 + 27) on the same disk both catalog. A trigger-file process dump (patch kept in
   the session scratchpad, not committed) showed ~80 ended worker processes parked on one
   queue. Root cause (GlobalView limit or emulator) undetermined; build-disk.sh now installs
   the fonts in batches of 25.
2. Host services: all implemented (src/hostsvc). Host-side hooks still missing: real file
   drops onto the window (minifb has no drag and drop; `drop X Y FILE...` in scripts) and a
   Windows DDE server registration for GVDDE (`dde ...` in scripts). XDE-VP check on the
   user's own disk (needs their C.7z unpacked).
3. Four-bit-plane COLORBLT (0x1bb36) - optional.

## Verified
* LaserJet desktop printing end to end: LP LJ4 Printing loaded, a Classic document printed on
  the Local (LJ4 Mode) printer -> PCL -> PDF (needs the Modern fonts too: a Blank Document's
  default font; without them GlobalView says "Required fonts are not available").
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
