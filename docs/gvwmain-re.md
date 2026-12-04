# GVWMAIN.EXE reverse-engineering notes (primary source for crates/mesa)

Binary: GVWMAIN.EXE from the GVWin 2.2 CD (`US/GVWMAIN.EX_`, 704116 bytes); the 2.1 build differs
in ~11k bytes (same layout). It is a Watcom Win386 program: a Win16 NE stub plus a 32-bit
flat image in Watcom "MQ" format at file offset 0x1af18 (MZ-like header: `last=0x15c`,
`pages=0x488`, `nreloc=0x199c`, `hdrparas=0x669`, relocation table at +0x1e; every relocation is a
32-bit entry `0x80000000 | imageOffset`, fixing a flat 32-bit pointer). The flat image
(0x8a8cc bytes) starts at file offset 0x215a8. All addresses below are image offsets.

Embedded source names (from `$Workfile` strings): gvwmain.c, xition.c, init.c, dskagent.c,
fpyagent.c, ethagent.c, printer.c, beep.c, mouseagt.c, sta.c/stacb.c (stream agent), display.c,
events.c, wndproc.c, memseg.c, register.c, allocfcb.c, nbdisk.c, fpyops.c, da*.c (display
adapter: filter, xform, alloc, clt, video, cursor, update, move, fill, palette, maint),
initiate.c, idle.c, update.c, MVMACCES.C. The Mesa processor itself is hand-written assembly.

## Execution engine (threaded code)
* Dispatch tables: main opcodes at 0x28e28, ESC opcodes at 0x29628; each entry is a pair
  `(exec, decode)` of 32-bit code addresses (8 bytes per opcode).
* Code is pre-decoded into a slot cache: `slot[i]` (dword array at 0x2a8a8) holds the exec
  address of the instruction starting at code byte i, the following slots hold pre-decoded
  operand bytes/words; word array at 0x6a8b0 holds per-slot tags (code page id; bit 15 marks the
  end of a decoded run). Decoders: 0x1b18c = no operand, 0x1b238 = one byte operand,
  0x1b2de/0x1b2d3/0x1b263/0x1b24c = other operand forms, 0x1b2e8 = instruction ends a decoded run
  (jumps, xfers, traps), 0x1b280 = ESC prefix (looks up the ESC pair table).
* Register use inside handlers:
  - `bx`  : slot index of the current instruction (PC = bx - [0x2a32c], the slot of CB+0).
  - `esi` : host address of the local frame (LF word 0); `[0x2a320]` = LF as Mesa long pointer.
  - `gs:ebp`: evaluation stack pointer (words, grows upward; TOS at gs:[ebp-2]).
  - `fs:`  : page map base. Translating virtual address `va`:
            `e = fs:[(va >> 8) * 4]; host = (va ^ e) * 2`; if bit 30 of `(va ^ e)` is set the slow
            path (0x194b0 read, 0x19547 write) handles referenced/dirty bookkeeping, write-protect
            (bitmap at `[0x2a334]`, "write protected array") and vacant pages (bit 29 -> page fault
            at 0x192b9).
  - `[0x2a338]` saved host ESP for unwinding on trap.
* Traps: 0x1afba (no parameter), 0x1afc3 (one parameter in ecx), 0x1afd2 (two parameters),
  with `ax` = SD index; 0x1afe1 = ESC trap via ETT. The trap path stores PC into LF[-1],
  reads the control link at MDS+0x200+2*index and enters XFER at 0x1a88a.
* Unimplemented main opcodes (0x00, 0x3e, 0x3f, 0x7d, 0x7e, 0x7f, 0xde, 0xfe, 0xff) raise
  sOpcodeTrap(5) with the opcode as parameter (0x1b379..). 168 ESC codes use the ESC trap
  handler 0x1b351 (software emulation by Pilot), see table below.

## ESC opcodes implemented by GVWMAIN 2.2
Standard PrincOps ESC codes implemented in microcode: 02 MW, 03 MR, 04 NC, 05 BC, 06 REQ, 07 SM,
08 SMF, 09 GMF, 0a AF, 0b FF, 0c PI, 0d PO, 0e POR, 0f SPP, 10 DI, 11 EI, 12 XOR, 13 DAND, 14 DIOR,
15 DXOR, 16 ROTATE, 17 DSHIFT, 18 LINT, 19 JS, 1a RCFS, 1b RC, 1c UDIV, 1d LUDIV, 1e ROB, 1f WOB,
20 DSK, 21 XE, 22 XF, 23 LSK, 24 BNDCKL, 25 NILCK, 26 NILCKL, 27 BLTLR, 28 BLEL, 29 BLECL,
2a CKSUM, 2b BITBLT, 2d BYTBLT, 2e BYTBLTR, 2f VERSION, 30 DMUL, 31 SDIV, 32 SDDIV, 33 UDDIV,
40..4f floating point (FADD FSUB FMUL FDIV FCOMP FIX FLOAT FIXI FIXC FSTICKY FREM FROUND FROUNDI
FROUNDC FSQRT FSC), 70..7e register instructions (WRPSB WRMDS WRWP WRWDC WRPTC WRIT WRXTS WRMP,
RRPSB RRMDS RRWP RRWDC RRPTC RRIT RRXTS).
Everything else in the ESC space (notably 0x2c TXTBLT, 0xc0 COLORBLT, 0xc1 WRITEPIXEL) traps to
software via the ETT.

Guam-specific:
| code | name | handler | behaviour |
|------|------|---------|-----------|
| 0x81 | (host call) | 0xd38d | pop word -> [0x28dc8]; call 0x18a40; push 32-bit result |
| 0x82 | (host setting) | 0x1b46e | flush pending (0x1b6c1 if [0x29e50]); pop word -> [0x29e54] |
| 0x87 | BYTESWAP | 0x25428 | TOS = rotate-left-8(TOS) |
| 0x89 | CALLAGENT | 0x25444 | pop agent index; call agent dispatcher 0x20a80; nonzero result leaves the emulator loop (0xcf25) |
| 0x8a | MAPDISPLAY | 0x256cc | maps display pages into the page map (see below) |
| 0x8b | STOPEMULATOR | 0x25474 | leave emulator loop via 0xcf25; exit code = (LONG TOS == 0) |
| 0x8d | SUSPEND | 0x18a98 | save engine registers, idle in host, push result word |
| 0xc2 | BITBLTX | 0x1b4fb | BitBlt with extended argument record |

## Engine state (globals in the flat image)
| address | register |
|---------|----------|
| 0x2a31e | GFI (word) |
| 0x2a320 | LF as long pointer (high word 0x2a322 = MDS >> 16; WRMDS/RRMDS access 0x2a322) |
| 0x2a324 | GF32 (long pointer of the global frame) |
| 0x2a328 | CB (code base long pointer); 0x2a32c = CB*2 (byte address, slot base) |
| 0x2a344 | PSB (handle, i.e. PDA offset) |
| 0x2a346 | PTC |
| 0x2a348 | WDC (wakeup disable counter; DI traps when the low byte would overflow, EI traps on underflow, both via 0x253db) |
| 0x2a34a | WP (wakeups pending; polled at every control transfer) |
| 0x2a34c | XTS |
| 0x2a350 | break byte (BRK) |
| 0x2a352 | source link for the current XFER |
| 0x28e0c/0x28e10 | trap parameter count / parameter |
The evaluation stack lives at gs:0 (empty stack <=> ebp == 0): MW/MR/NC/BC/REQ/SPP raise
sStackError (SD 2, via 0x1913f) if anything remains on the stack after popping their arguments.

## Instruction-level results (main opcodes)
All main opcodes 0x01..0xfd were compared with PrincOps 4.0 + post-4.0 changes; GVWMAIN agrees
with the specification. Points worth noting for an exact re-implementation:
* Doubleword operands are stored low word at the lower address (LLDn/SLDn move a 32-bit
  little-endian dword); a doubleword straddling a page boundary is handled word by word.
* Jumps are relative to the first byte of the jump instruction (J2..J8 add 2..8; JB/JW add the
  signed operand; JEP/JNEP jump by (pair & 0xF) + 4 and compare against pair >> 4; JS (ESC 0x19)
  jumps to the absolute PC on the stack).
* BNDCK/BNDCKL trap (sBoundsTrap) when index >= limit (unsigned); NILCK/NILCKL trap
  (sPointerTrap) on 0.
* Interrupts, timeouts and host events are only examined at control transfers (the common
  re-dispatch routine 0x1b0a4 decrements an instruction-block budget at 0x8b4b4 and checks the
  host-event flag 0x2a310 and WP 0x2a34a). Straight-line code is never interrupted.
* 0x3d BRK: if the break byte is 0 -> sBreakTrap, else executes the saved opcode and clears it.
* 0xbf VMFIND (Guam extension, not in PrincOps 4.0): binary search in a Pilot VM run table;
  see "VMFIND" below.
* XFER traps (XTS): after an XFER, if XTS bit 0 is set and the destination global frame has
  TrapXfers, GVWMAIN raises sXferTrap (SD 4) **without parameters** (Dwarf writes dst/type into
  the new frame; GVWMAIN does not). XTS is shifted right by one in either case.

## ESC opcode details
* VERSION (0x2f) pushes 0x8002 then 0x8482.
* WRIT (0x75) only pops its LONG argument: the interval timer cannot be set by Pilot.
  RRIT (0x7d) asks the host (0xfa60) for the current time.
* WRMP (0x77) passes the maintenance-panel code to the host (0x20cd0).
* Floating point (0x40..0x4f): IEEE single precision via x87; rounding control word at 0x2a884
  (nearest) and 0x2a886 (truncate, for FIX/FIXI/FIXC); an exception enabled in the mask at
  0x2a888 makes the instruction trap through the ETT (software emulation) instead of
  completing; the inexact condition sets the sticky flag 0x2a88c. FSTICKY swaps the sticky
  word: returns old sticky (+0x8000 if inexact traps were enabled), new trap mask = 0x1f |
  (0x20 if bit 15 of the argument is set).
* FIXI/FIXC/FROUNDI/FROUNDC trap through the ETT when the result does not fit 16 bits.
* CKSUM (0x2a): s = s + w with end-around carry, then rotate left 1; a final 0xFFFF becomes 0.
* BYTBLT/BYTBLTR: byte moves, page-wise, forward/backward.
* UDIV/LUDIV/SDIV/SDDIV/UDDIV: divide by zero -> sDivZeroTrap; LUDIV with high word >= divisor
  -> sDivCheckTrap.

## VMFIND (main opcode 0xbf, handler 0x26150)
Stack on entry (TOS last): `page: LONG CARDINAL`, `runBase: LONG POINTER`, `limit: PRun` (word
offset of the last used Run entry). Run entries are 14 words (VMDataInternal.Run:
`interval.page` LONG at +0, `interval.count` LONG at +2, ...); the first real entry is at
offset 14 (`pRunFirst`). GVWMAIN keeps a one-entry hint `h` (global 0x2a894, initially 0):
```
low := 14; high := limit
if h < 14 or h > high: h := 14
e := run[h]
if page < e.page: high := h
else: low := h; if page < e.page + e.count: return (found=TRUE, pRun=h)
while high >= low:
    mid := 14 * ((low/14 + high/14) div 2)        -- computed as ((low+high)>>2 [-3 if bit1]) << 1
    p := run[mid].page
    if p > page: high := mid - 14
    elif p = page: return (TRUE, mid)
    else: low := mid + 14
if low = 14: return (FALSE, 14)
e := run[high]
if page < e.page + e.count: return (TRUE, high) else return (FALSE, high + 14)
```
The 5 argument words are replaced by 2 result words: `found` (BOOLEAN, lower) and `pRun`
(TOS). Every return also stores pRun into the hint.

## BITBLT / BITBLTX (ESC 0x2b handler 0x1b4dd, ESC 0xc2 handler 0x1b51a; core 0x1cddf)
* Entry with exactly one word on the stack (MDS pointer to a BitBltArg): the 14-word record is
  copied to the evaluation stack (gs:0..0x1b) and the instruction runs from there; with 14 words
  already on the stack it is a restart of an interrupted BitBlt; any other depth -> sStackError.
  On completion the stack is emptied.
* Record words: 0-1 dst.word, 2 dst.bit, 3 dstBpl, 4-5 src.word, 6 src.bit, 7 srcBpl (or
  GrayParm), 8 width, 9 height, 10 flags, 11..13 extra (BITBLTX copies word 9 to word 13).
* BITBLT masks flags with 0x9e00 (direction 0x8000, gray 0x1000, srcFunc complement 0x0800,
  dstFunc 0x0600: null/and/or/xor). BITBLTX keeps 0xfe00 (also 0x4000/0x2000 = source /
  destination is a display-format pixmap, used for GVWin colour mode), normalises both bit
  addresses (word += bit asr 4, bit &= 15) and negates both Bpl values for backward blits.
* Width 0 or height <= 0: no-op. Odd word addresses are aligned down with bit += 16.
* Gray: srcBpl is GrayParm; GVWMAIN supports one-word-wide bricks only: pattern line count =
  (GrayParm & 0xFF) + 1, start = src.word - yOffset (GrayParm bits 8..11); per output line the
  pattern line advances and wraps, and yOffset in the record (byte at gs:0xf) is updated so a
  restarted BitBlt continues correctly. srcFunc complement inverts the pattern.
* In 8-bit colour mode (display type 2, global 0x2a2f4), patterns applied to the display are
  byte-replicated; for display type 1 any non-zero pattern word becomes all ones.
* After each BitBlt whose destination intersects the mapped display (flag 0x2000 tracking,
  globals 0x29e6c/0x2a2ec/0x2a2f0), GVWMAIN computes the touched scan lines to schedule the
  host window refresh (this is a host optimisation, not Mesa-visible).

## Start-up and boot (gvwmain.c / init.c)
* If the GVWin directory contains `OutLoad` (a world-swap snapshot written when GVWin exits
  with "save", restored at 0x10..0x188: 0x2c-byte header, 0x70 bytes machine data (engine
  registers incl. stack), real memory, write-protect bitmap, VM map, Mesa stack), the machine
  resumes from it and the file is deleted afterwards (0x18c). Setup deletes `outload` too.
* Otherwise a fresh boot (0x1189..):
  1. 0x2548: configuration (GVWIN.INI via GMESSAGE.DLL helpers GetGVWinProfileInt/String).
  2. 0x1f94: load the germ file `<GVWinDir>\<GMESSAGE string 0x87>` (= GVWIN.GRM). The first
     512-byte page is written to virtual 0x20000 (page 512, the GFT page), the following pages
     to virtual page 1, 2, ...; words are big-endian in the file.
  3. 0x3b1c: write the 30-word Boot.Request (built at 0x8af98) to MDS 0x3a0 = SD[sFirstGermRequest
     = 0xd0]. Request: basicVersion 1838 (0x72e), action, location.deviceType, deviceOrdinal,
     location data ..., extension fields. The `/l=` boot mode index (global 0x8afd4) selects:
       - 0 (default, 0x10c4): action 2 (bootPhysicalVolume), device 0x40 (anyPilotDisk),
         ordinal 0, switches kept from the request template;
       - 1 (0xf91), 2 (0xfbd): action 0 (inLoad) from ethernet (device 6, boot file number
         0x0000_aa00_0e60, net 0, broadcast host, socket 10);
       - 3 (0x107c): action 0 (inLoad), device 4000 (stream: the boot stream agent, server 110,
         used by the installer / "load from PC" path).
  4. 0xcd54: reset engine registers (WP=0, XTS=0, break=0, PSB=0, LF=GF=CB=0, GFI=0, PTC=0,
     WDC=1), then 0xce44 starts the processor with the boot XFER through SD[sBoot].

## Memory (MVMACCES.C, init.c)
* GVWIN.INI `[GVWin] nRealPages` (default 8192) and `nVirtualPages` (default 65536) are read in
  0x2548; nVirtualPages below 0x8000 is rejected (message 0x9c); nVirtualPages >= nRealPages is
  asserted in 0x35c4.
* Page map: nVirtualPages dwords, initialised to 0xf0000000 (vacant). Write-protect bitmap: one
  bit per virtual page.
* Initial mapping (0x3824): the IORegion occupies the last N pages of the first 64K-word segment
  (virtual pages 0x100-N .. 0xFF) backed by real pages 0..N-1; virtual pages 0 .. 0xFF-N use real
  pages N..0xFF; virtual pages 0x100 .. nRealPages-1 are identity mapped; the rest is vacant.
  N (global 0x27530) is computed from the agents' FCB space (0x3a88 asserts the first I/O page
  <= 0x100).
* Display memory is separate host memory that MAPDISPLAY (ESC 0x8a) maps into the page map.
