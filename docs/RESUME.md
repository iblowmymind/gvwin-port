# Where work stopped (resume notes)

Primary source is reverse engineering of GVWMAIN.EXE (2.2); Dwarf / mesa-emulator-unix are
secondary cross-checks only. RE findings: docs/gvwmain-re.md. RE tools (not in repo):
/home/user/re/mq.py (Watcom MQ loader), gvdis.py (GVWMAIN disassembler with relocations),
nvdis.py (NATIVINS), g16.py + ne.py (GVEXTRAS 16-bit), nvrun.py / nvinstall.py (Unicorn harness
that runs the real NATIVINS install code), listings handlers.lst, fast.lst, optable.txt,
nativins_app.lst, bbcore.lst. Media: /home/user/media/{cd21,cd22,x21,x22}.
(If the container was recycled: re-download ISOs (URLs in the original request), re-extract with
`cargo run --bin gvexpand`, recreate the RE tools from the descriptions in docs/gvwmain-re.md.)

## Status
- crates/mesa: complete CPU (all opcodes/ESCs, XFER, traps, faults, scheduler, timer), boot,
  agents (processor, disk, display, keyboard, mouse, beep, parallel, network stub, stream stub,
  tty, floppy not-ready), BitBlt core ported from GVWMAIN (randomised reference test).
- A disk made by running the real NATIVINS install code (Workspace Essentials, 20 MB:
  /home/user/work/ref1/GVWIN001.DSK) boots through the germ and Pilot to **MP 8000** and shows
  the GlobalView Logon Option Sheet (test: crates/mesa/tests/germ_agents.rs with
  GVWIN_DISK=..., GVWIN_SECONDS=45, GVWIN_SCREENSHOT=out.pgm). Booting writes to the disk: test
  on a copy.

- Front end `gvwin` (src/bin/gvwin.rs, minifb): boots, shows the display, mouse/keyboard work;
  logging on (Start twice without a network) reaches the GlobalView desktop. Headless mode
  (`--headless --seconds N --screenshot x.png`, GVWIN_TEST_KEYS=k1,k2 injects level-V keys).
  Interactive testing in this container: Xvfb :7 + xdotool (installed with apt).

## Debugging aids (env vars)
GVWIN_TRACE_DISK, GVWIN_TRACE_AGENTS, GVWIN_TRACE_MP; in germ_agents.rs: GVWIN_SAMPLE (PC
histogram + opcode trace), GVWIN_UNTIL_MP=<code> with GVWIN_RING_FROM=<insn> (ring buffer of the
last 3000 instructions before an MP code). MP 0915 = Pilot gave up and waits for a remote
debugger (the code before it, e.g. 0938, is set by the crash path).

## Next steps (in order)
1. Boot the full 2.1 install (/home/user/work/full21, 1020 MB, built by the Unicorn oracle with
   NV_NO_PAGE_LIMIT=1: `python3 /home/user/re/nvinstall.py /home/user/media/x21/GVWORKS <dir>
   1020 all`) and see how GlobalView processes the fetched packages; then the 2.2 upgrade.
2. Capture a real LP LJ2/LJ4 print job (GVWIN_KEEP_PCL=1 keeps SPOOL/last-job.pcl) and check
   pcl2pdf against it.
3. Rust disk builder (pilotfs) replicating NATIVINS (MakeVolume 0x5108/0x5464, Install*, Fetch*),
   validated byte for byte against the oracle; printer fonts; WorkstationProfile Developer flags;
   build script.
4. Four-bit-plane COLORBLT (0x1bb36), stream agent / host services, WinHelp.
