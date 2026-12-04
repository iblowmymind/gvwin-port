# Where work stopped (resume notes)

Primary source is reverse engineering of GVWMAIN.EXE (2.2); Dwarf / mesa-emulator-unix are
secondary cross-checks only. RE findings: docs/gvwmain-re.md. RE tools (not in repo):
/home/user/re/mq.py (Watcom MQ loader), /home/user/re/gvdis.py (disassembler w/ relocs),
/home/user/re/handlers.lst, fast.lst, optable.txt. Media: /home/user/media/{cd21,cd22,x21,x22}.
(If the container was recycled: re-download ISOs (URLs in the original request), re-extract with
`cargo run --bin gvexpand`, recreate the RE tools from the descriptions in docs/gvwmain-re.md.)

## Done
- Front end modules (INI, KEYBD.DAT keyboard, display conversion, host print, config), ISO/SZDD.
- RE: engine, all main+ESC opcodes, XFER, traps/faults, scheduler, timer tick, VMFIND, BitBlt
  entry/quirks, boot (germ load, Boot.Request modes), memory layout, agent table, processor,
  disk (incl. max disk size 65535 cyl * 32 pages = 1,073,725,440 bytes), display FCB.
- crates/mesa: consts.rs, mem.rs (tested), machine.rs (traps, faults, XFER, frames, processes,
  interrupts/timeouts) — compiles.

## Next steps (in order)
1. crates/mesa/src/ops.rs (WIP, not in lib.rs): add `pending_opcode: Option<u8>` to Machine and
   make `step()` use it (BRK); implement `esc()` (ESC table in docs), `vmfind()` (algorithm in
   docs), BLT family (restartable: update stack in place), `check_xfer_trap_pub`, process ESCs
   (MW MR NC BC REQ SPP AF FF PI PO POR DI EI XE XF DSK LSK), FP ops (f32; traps via ETT),
   BITBLT/BITBLTX (bitblt.rs), Guam ESCs (0x81,0x82,0x87,0x89,0x8a,0x8b,0x8d).
2. run loop + germ loader + Boot.Request (docs "Start-up and boot"); port Dwarf unit tests.
3. RE remaining agents (keyboard 5, mouse 7, beep 6, stream 9, floppy 2, network 3,
   parallel 4 (LaserJet path!), tty 11, display commands) and implement them.
4. Disk builder (RE NATIVINS.DLL MQ image at 0x1c9a8), PCL->PDF, WinHelp, host services,
   front-end window loop, build-disk script, boot test.
