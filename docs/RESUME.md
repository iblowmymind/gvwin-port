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
1. Post-install run: fonts saved; the logoff with EXIT + FINISH QUEUES did not finish in the
   first attempt (no disk writes for 15 min after Start) - rerun in /home/user/work/out2 with
   GVWIN_LIVE_SHOT to see the screen.
2. Quick restart test in /home/user/work/qr1 (logoff with the default "Exit with Quick
   Restart" must write OUTLOAD and stop; the next start must resume).
3. Host services RE: a Sonnet reader is documenting WNDCTRL (0x6c, Pilot connects at boot),
   CUTPASTE, LAUNCHER, DRAGDROP, INSTALAG, GVDDE, GDIPRT, PCFILACC into
   /home/user/re/svc/PROTOCOLS.md; verify against the listings, then implement natively in
   src/hostsvc and document in docs/hostsvc-re.md.
4. LaserJet path: capture a real print job (GVWIN_KEEP_PCL=1 keeps SPOOL/last-job.pcl) and
   check pcl2pdf against it.
5. Four-bit-plane COLORBLT (0x1bb36) - optional, Mode 1 is shown in byte colour.

## Debugging aids (env vars)
GVWIN_TRACE_DISK, GVWIN_TRACE_AGENTS, GVWIN_TRACE_MP, GVWIN_TRACE_CLT, GVWIN_TRACE_STREAM,
GVWIN_LIVE_SHOT=file.png (headless: screenshot every 15 s), GVWIN_KEEP_PCL, WINHELP_DEBUG;
in crates/mesa/tests/germ_agents.rs: GVWIN_SAMPLE, GVWIN_UNTIL_MP / GVWIN_RING_FROM.
MP 0915 = Pilot gave up and waits for a remote debugger.
