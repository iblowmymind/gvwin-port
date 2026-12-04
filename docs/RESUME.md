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
1. COLORBLT for 4-bit/8-bit displays (GVWMAIN 0x1bb36 / 0x1c08e) and colour display formats.
2. Rust disk builder (pilotfs) replicating NATIVINS byte for byte (compare with the Unicorn
   reference), all 2.1 packages + 2.2 upgrade, printer fonts, WorkstationProfile flags.
3. Stream agent / host services, parallel port -> PCL -> PDF (LaserJet path), WinHelp.
