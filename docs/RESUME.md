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
1. **Pilot error during font processing** (blocks the post-install and LaserJet tests): after
   Font Loader > Save Font Directory, logoff processes the printer fonts and Pilot posts the MP
   error cycle 9999, 8049, 223 1919 2021 606 86 0 200, 223 1919 2021 606 85 1 0 (installation
   guide: 80xx = problem after startup); the report process is PSB 85 (module gfi 0x198), woken
   right after PSB 155 (font processing, module 0x154) does REQ + MW. The same report appears
   when LP LJ4 Printing converts fonts on a disk damaged by killed sessions. On a fresh disk the
   LJ4 conversion instead hit "running process not on the ready queue" (dequeue guard) after
   17.7 G instructions. GVWIN_CHECK_READY=1 + GVWIN_RING=N now catch the first instruction that
   leaves the running process off the ready queue; a run is in /home/user/work/pr1 (Xvfb :7,
   driver $SCRATCH/gv.sh). GVWMAIN's REQ/SPP/save/load/fault were compared and match.
2. LaserJet test (after 1): run LP LJ4 Printing, copy a document to the LJ4 printer icon,
   GVWIN_KEEP_PCL=1 keeps SPOOL/last-job.pcl, check pcl2pdf.
3. Host services left: DRAGDROP (needs host file drop support), INSTALAG, GVDDE (DDE).
4. Four-bit-plane COLORBLT (0x1bb36) - optional.

## Verified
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
