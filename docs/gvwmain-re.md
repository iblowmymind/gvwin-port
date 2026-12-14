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
Everything else in the ESC space (notably 0x2c TXTBLT, 0xc1 WRITEPIXEL) traps to software via
the ETT. 0xc0 COLORBLT has 0x1b351 in the static table, but display initialisation (0x1b494)
patches its exec slot (0x29c28) with `[0x2a304 + 4*displayType]`: mono 0x1b51a, 4-bit 0x1bb36,
8-bit 0x1c08e, so COLORBLT is always handled natively.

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
| 0xc0 | COLORBLT | patched | see above; mono handler 0x1b51a |
| 0xc2 | BITBLTX | 0x1b4fb | BitBlt core on a record already pushed onto the stack |

## GVWin 2.3 display flush and IME ESC opcodes
GVWin 2.3 adds these entries (addresses in the 2.3 flat image):
| code | handler | behaviour |
|------|---------|-----------|
| 0x8c | 0x297eb | pop three LONGs: caret position, conversion-area origin and conversion-area extent; pass the end (`origin + extent` as one dword) to `IMECMD.DLL!ImeMoveConvertWin`; push its WORD status |
| 0xc5 | 0x29774 | flush the deferred host display copy (0x1c010); no operands/results |
| 0xc6 | 0x29799 | replace the byte at 0x3198c with the low byte of TOS and return the previous byte in place (0x1cd50); mode 2 suppresses automatic flushes, mode 3 both automatic and explicit flushes, invalid values flush once and leave all flush flags clear |
| 0xc7 | 0x297c3 | push the current mode byte (0x1ca48) |

`ImeMoveConvertWin` (16-bit `IMECMD.DLL`, ordinal 5) does more than forward the Mesa
coordinates. It unpacks the three POINT longs as signed 16-bit coordinates, subtracts
GVWMAIN's workspace scroll position, and uses the window DC's `tmAveCharWidth` and
`tmAscent` (cached by `IMECREATE`) to compute a `COMPOSITIONFORM` for
`IGNIME32.DLL!SetGVWinConvertRegion32`:
```
point.x = position.x - scroll.x + aveWidth
point.y = position.y - scroll.y - ascent + 3
rect.left   = max(0, origin.x - scroll.x)
rect.top    = max(0, origin.y - scroll.y - ascent)
rect.right  = min(end.x - scroll.x - 10, client.right), then max(0, ...)
rect.bottom = min(end.y - scroll.y - 10, client.bottom), then max(0, ...)
```
A non-positive caret position or a point outside the client rectangle selects `CFS_DEFAULT`
with all coordinates zero. Otherwise the rectangle is accepted only if the adjusted caret is
inside it according to `point.y + ascent <= bottom`, `point.y >= top`, `point.x >= left` and
`point.x + aveWidth/2 <= right`; success uses `CFS_RECT`. `SetGVWinConvertRegion32` zero-extends
the packed coordinates into `COMPOSITIONFORM` and returns 1 when the window has an input
context, ignoring `ImmSetCompositionWindow`'s return value. If GVWMAIN's keyboard/IME
integration was not activated, its `ImeMoveConvertWin` entry point returns 1 without loading or
calling `IMECMD.DLL`.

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

## BitBlt (ESC 0x2b BITBLT 0x1b4dd, ESC 0xc0 COLORBLT/mono 0x1b51a, ESC 0xc2 BITBLTX 0x1b4fb; core 0x1cddf)
* Record (on the evaluation stack, gs:0..0x1b, while the core runs): 0-1 dst.word, 2 dst.bit,
  3 dstBpl, 4-5 src.word, 6 src.bit, 7 srcBpl or GrayParm, 8 width, 9 height, 10 flags,
  11..13 scratch.
* BITBLT: depth 1 (MDS pointer) -> 0x1ccd7 copies 14 words to the stack (pointer relative to the
  MDS), flags &= 0x9e00; depth 14 = restart; other depths -> trap 2 (stack error).
* COLORBLT on a mono display (0x1b51a): depth 1 -> copy, word13 = word9, normalise both bit
  addresses (word += bit asr 4, bit &= 15), flags &= 0xfe00, negate both Bpl when backward;
  depth 14 = restart; otherwise stack error.
* BITBLTX (0x1b4fb): runs the core directly on whatever is on the stack, without any depth check
  or flag masking (Pilot's software ColorBlt pushes the 11-word record and executes 0xc2).
* All three empty the stack when the core returns.
* Core: width (unsigned) 0 or height (unsigned) 0 -> nothing. It works on 32-bit host dwords:
  a pair of Mesa words at an even address, lower word in the low half. Odd word addresses are
  aligned down with bit += 16 (source only when not gray/constant). Per line it checks every
  page of the destination range (vacant -> page fault, protected -> write-protect fault, else
  marks referenced/dirty) and of the source range (vacant -> page fault) before touching it, so
  a fault never leaves a half-written line; after every line it rewrites dst/src word+bit
  (aligned word, bit 0..31), the remaining height (word 9), toggles flags bit 0, and for gray
  advances the pattern (src.word += 1, wrapping; GrayParm high byte := pattern index). A fault
  restarts the instruction at the next line.
* Flag bits: 0x8000 backward, 0x4000 source and 0x2000 destination in "display format" (each
  word byte-swapped: the bits form a plain MSB-first byte stream, i.e. a Windows DIB row; the
  display bitmap is always in this format), 0x1000 gray, 0x0800 complement source, 0x0600
  destination function (replace/and/or/xor), 0x00c0 constant source (all ones), 0x0020 and
  0x0010 checkerboard masks (0xaaaaaaaa, inverted when bit 0x0001 is set; both inverted after
  every line). With d4 = the 0x20 mask and d8 = the 0x10 mask, replace stores
  `s ^ (s & d4) ^ (~s & d8)`, and/or/xor additionally XOR `~s & d4` / `s & d4` / `s & d4`. The
  masks act on the first and last dword of each line, and on all dwords of gray/constant blits
  and of forward memory-to-display blits (src normal, dst display format); the other middle
  loops ignore them.
* Gray/constant source: a table of one dword per brick line is built before the first line from
  the words at src.word - yOffset (yOffset = GrayParm bits 8..11, line count = (GrayParm &
  0xff) + 1, one word wide). Each entry is the word doubled; for a display-format destination
  it is byte-rotated (rol 8) and, when GrayParm bit 12 is set, replaced by its low byte
  replicated (8-bit display) or all ones if non-zero (other display types); then XORed with the
  complement mask. Constant source: a single all-ones entry. Per line the entry is rotated left
  by (src.bit - dst.bit) & 31 (in host byte order) and applied to every dword of the line.
* Forward lines merge source dwords with SHLD by (src.bit - dst.bit) & 31; backward lines (only
  when the line spans more than one dword) go right to left with SHRD by
  (dstLastBit - srcLastBit) & 31. The middle-dword loops of backward blits convert the source
  with the destination's format (they assume both formats are equal), and with a zero shift they
  copy raw dwords without any format conversion.
* After a BitBlt whose destination intersects the mapped display GVWMAIN computes the touched
  scan lines to schedule the host window refresh (host optimisation, not Mesa-visible).

## COLORBLT on a byte-colour display (0x1c08e)
* Depth 1: copy the record, word13 = word9, flags &= 0xfe00, negate both Bpl when backward;
  when (flags without 0x8000) >= 0x6000 (source and destination both 8-bit pixmaps) multiply
  dst.bit, src.bit, dstBpl, width and (unless gray) srcBpl by 8 (16-bit shifts). Depth 14 =
  restart; other depths -> stack error. For 8-bit pixmap operands the "bit" field counts pixels
  (bytes) and Bpl is in pixels; scan lines are (width + 511) & ~511 bytes.
* Destination mono (flags 0x2000 clear): normalise dst; source 8-bit (0x4000) -> 0x1c89e
  (byte -> mono: a source pixel is 1 when non-zero; replace/and/or/xor on the bits; the
  complement flag is ignored); else normalise src and run the BitBlt core.
* Destination 8-bit: normalise src; source mono -> 0x1c27a (mono -> byte: background colour =
  low byte of word 11, foreground = low byte of word 12; replace stores fg/bg, and stores 0 where
  the source is 0, or stores fg where it is 1, xor XORs fg where it is 1; complement applies to
  the source; gray sources use a doubled-word pattern table, yOffset = whole GrayParm high
  byte); both 8-bit -> normalise dst and run the core on the x8-scaled record (the core's
  display-format rules apply; gray fills with GrayParm bit 12 replicate the pattern word's low
  byte = a colour index). GVWMAIN compares the function with 0x600 after scaling it to 0..12, so
  its intended "xor: fg ^= bg" never happens.
* Line advance for 8-bit operands: pixel offset + Bpl, word += offset asr 1, offset &= 1 (the
  record's pixel field becomes 0/1 with the word advanced).
* Display set-up (0x16cd8): bytes per line = (width + 0x1ff) & ~0x1ff, bitmap filled with 0xff,
  CLT entry 0 = white, all others black (count 2). The 4-bit mode (0x16a18, COLORBLT 0x1bb36)
  uses four bit planes of size (bytesPerLine/2)*height words each.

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
* GVWIN.INI `[GVWin] nRealPages` (default "4096") and `nVirtualPages` (default "65536"), digits only, are read in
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

## Agents
Pilot's `GuamInputOutput.AgentDeviceIndex`: null 0, disk 1, floppy 2, network 3, parallel 4,
keyboard 5, beep 6, mouse 7, processor 8, stream 9, serial 10, tty 11, display 12, reserved
13..15. The IORegion begins with `fcbPtrs: ARRAY AgentDeviceIndex OF LONG POINTER`.
GVWMAIN's agent table (0x275dc, 16 x 0x18 bytes: id, call, poll, transition, extra, registered,
lastResult) is filled by `AgtRegisterDevice` (0x111d0). Registrations (call / poll / transition /
extra handler):

| agent | call | poll | transition | extra |
|-------|------|------|------------|-------|
| 1 disk | 0x4540 | 0x464c | 0x46e8 | - |
| 2 floppy | 0x584c | 0x5968 | 0x5a34 | - |
| 3 network | 0x72a8 | 0x7430 | 0x7020 | - |
| 4 parallel | 0x8ae8 | - | 0x8624 | 0x8528 |
| 5 keyboard | - | - | 0x9208 | 0x9884 |
| 6 beep | 0xa0d0 | 0xa144 | 0xa030 | - |
| 7 mouse | 0xa5dc | - | 0xa1c8 | 0xa2f8 |
| 8 processor | 0xa7fc | - | 0xa7b4 | 0xa8a0 |
| 9 stream | 0xad28 | - | 0xae14 | 0xb094 |
| 11 tty | 0xc000 | - | 0xbe78 | - |
| 12 display | 0xc600 | - | 0xc544 | 0xc160 |
Serial (10) is not registered. CALLAGENT of an unregistered agent returns 2, which ends the
emulator loop. Poll handlers run from the host-event routine (0xd440) when the transfer budget
(2000 control transfers, global 0x8b4b4) expires; agents raise interrupts with 0xd37a
(`WP |= mask`).

### FCB allocation (AgtAllocateFCB 0x112a0)
Agents allocate their FCB during the "initialise" transition: size rounded up to 4 bytes, taken
sequentially from the IORegion free pointer (global 0x2775c), recorded in
`IORegion.fcbPtrs[agent]` (the region starts with 16 LONG POINTERs). The IORegion page count is
the space used, rounded up to pages.

### Processor agent (8)
FCB = ProcessorIOFaceGuam.ProcessorFCBType (14 words). Initialised (0xa8c0) with
processorID = 48-bit value parsed from a hex string in the configuration (GMESSAGE keys
0x105/0x106, i.e. the network section's address), microsecondsPerHundredPulses = 80,
millisecondsPerTick = 20, realMemoryPageCount = nRealPages, virtualMemoryPageCount =
nVirtualPages, command = noop, status = success. CALLAGENT (0xa7fc):
noop -> refresh virtualMemoryPageCount; readGMT -> gmt := host Unix time + 2177452800 (Pilot
epoch 1 Jan 1901); writeGMT -> sets the host-side clock offset; unknown -> status failure.
The timeout tick: a Windows timer (WM_TIMER 0x113) handled by the processor agent's message hook
(0xa8a0) raises WP bit 15 (0x8000), which makes the engine run the PrincOps timeout scan
(PTC += 1, end-around). millisecondsPerTick tells Pilot the tick is 20 ms.

### Disk agent (1) — dskagent.c / nbdisk.c
* FCB = DiskIOFaceGuam.DiskFCBType with exactly one DCB (FCB 0x20 bytes): numberOfDCBs = 1;
  DCB: deviceType = 0x40, numberOfCylinders = (size of GVWIN001.DSK in bytes) >> 14,
  numberOfHeads = 2, sectorsPerTrack = 16; agentDeviceData holds the host file handle.
  The DSK file path is `[Disk] DiskPath` (default C:\GVWIN001.DSK).
* A DiskAddress maps to file offset `512 * (((cylinder * 2 + head) * 16) + sector)`;
  the virtual disk is a flat array of 512-byte pages without labels.
* **Maximum disk size**: numberOfCylinders is a 16-bit CARDINAL, so the largest virtual disk
  GVWMAIN can describe is 65535 cylinders * 32 pages = 2,097,120 pages = 1,073,725,440 bytes.
* CALLAGENT walks the IOCB chain from FCB.nextIOCB; an IOCB whose status is not inProgress is
  skipped. deviceIndex > 1 -> error. Commands: noOp -> immediate completion; read, write,
  verify, format -> transfer min(pageCount, chunk) pages at a time (format is treated like a
  read); readHeader / readHeaderAndData -> error status. incrementDataPtr advances dataPtr by
  256 words per page. Completion sets IOCB.status (goodCompletion = 1) and raises the FCB's
  interruptSelector in WP. stopAgent -> pending I/O is finished, agentStopped := TRUE.

### Display agent (12) — display.c, da*.c
* FCB = DisplayIOFaceGuam.DisplayFCBType (40 words, FCB 0x50 bytes).
* Initialisation (0xc1cc): displayWidth/displayHeight (words 38/39) = size of the GVWin window's
  client area (full screen or the [Window] Width/Height; the setup UI capped them at 1280x1024);
  displayType (word 37) from GVWIN.INI `[Display] Mode` (default 0xffff = "like hardware",
  resolved from the Windows screen colour depth): 0 monochrome, 1 fourBitPlaneColor (16 colours),
  2 byteColor (256 colours).
* CALLAGENT dispatches FCB.command 1..7 (nop does nothing): setCLTEntry 0x16ff0,
  getCLTEntry 0x1714c, setBackground 0x17220, setCursorPattern 0x172a0, updateRectangle
  0x176b0, copyRectangle 0x180c0, patternFillRectangle 0x182b8; other values -> status
  generalFailure. Pilot itself draws into display memory mapped with MAPDISPLAY and tells the
  agent which rectangles changed (updateRectangle) — the host only repaints those.
* FCB layout (words): 0 command (1-based), 1 status, 2-3 display memory, 4-5 colour as a
  Windows PALETTEENTRY (red, green / blue, flags), 6-7 pattern colour map, 8-11 rectangle x, y,
  width, height (signed), 12-13 source x, y, 14-29 cursor bitmap, 30-33 fill pattern, 34 fill
  mode, 35 background complemented, 36 CLT index, 37 displayType, 38 width, 39 height.
* setCLTEntry: displayType != 2 -> status 3; index > 255 -> 2; else stores the entry, builds
  and realizes a Windows palette (status 0, or 1 if that fails). getCLTEntry: index above
  1 / 15 / 255 (mono / 4-bit / 8-bit) -> 2; else returns the entry, status 0.
* setBackground: rebuilds the cursor (as setCursorPattern) and invalidates the window; status 0.
* setCursorPattern: builds a 16x16 Windows cursor with hot spot (0,0) from words 14-29
  (inverted when word 35 is set on a mono display); does not write the status word; rate-limited
  host side.
* updateRectangle / copyRectangle / patternFillRectangle: rectangle outside the display
  (x < 0, y < 0, w <= 0, h <= 0, x+w > width, y+h > height) -> status 4. They only repaint the
  host window: copyRectangle is updateRectangle, patternFill (mode > 3 -> status 1) paints a
  pattern brush straight onto the window when the pattern is uniform, else repaints. Display
  memory is never written by the agent (Pilot has already changed it).
* Display memory is in DIB byte order: the bytes of a scan line form a plain stream (the first
  byte of a Mesa word is its low byte); see BitBlt "display format".

### Mouse agent (7) — 0xa5dc, message hook 0xa268, init 0xa528
* FCB words: 0-1 position, 2-3 cursor offset (written by Pilot), 4-5 new position, 6 command.
* The position is the Windows pointer (client coordinates) minus the cursor offset, updated on
  mouse-move messages. setPosition (1): if words 4-5 differ from 0-1, copy them and move the
  Windows pointer to position + offset; 2: move the Windows pointer to position + offset. No
  status word. Buttons are keys: WM_xBUTTONDOWN/UP are fed into the keyboard path as virtual
  keys 1 (left), 2 (right), 4 (middle) and mapped through KEYBD.DAT (Point 13, Adjust 14, Menu 15).

### Keyboard agent (5) — no CALLAGENT; init 0x9208, message hook 0x9884
* FCB = 7 words of active-low key states (level-V key numbers, bit 15 - n%16 of word n/16),
  initialised to all ones.
* WM_KEYDOWN/UP (0x100/0x101, 0x104/0x105) go through 0x92dc: the KEYBD.DAT entry for the
  virtual key gives key / extended key; entries flagged "use scan code" look up the scan code
  (lParam bits 16-23, extended bit 24) instead; toggle keys report down while their lock state
  is on. The transition is put into a 100-entry queue; each WM_TIMER (20 ms) applies one queued
  transition (0x9560). Releasing either shift key (57 / 76) releases both.

### Disk agent notes
* **Byte order**: GVWIN001.DSK (and GVWBASE.DAT) store each 16-bit word little-endian —
  GVWMAIN reads pages directly into its x86 little-endian Mesa memory. The germ file
  GVWIN.GRM, in contrast, is big-endian and is byte-swapped while loading.
* Disk **verify** (command 3, GVWMAIN 0x494c + completion 0x539c) is inverted relative to its
  name: pages are compared with memory using memcmp and the loop stops at the first page that
  is *equal*; the IOCB then completes with status 8. If no page matches, verify succeeds.

### Disk size limits
* GVWMAIN: cylinders = file size >> 14 in a 16-bit field, so at most 65535 * 32 pages =
  1,073,725,440 bytes are addressable.
* NATIVINS MakeVolume(MB) creates MB * 2048 pages plus ~7520 pages (GVWBASE.DAT roots, the
  7500-page Scavenger LV, markers), rounded up to 32 pages; the largest request that stays
  within GVWMAIN's limit is therefore 1020 MB (2,096,480 pages).
* NATIVINS's page-buffer allocator (0x8960) rejects buffers above 1500 pages with error 5 (a
  host-memory guard). InstallInit reads a buffer that grows with the volume, so the original
  Setup cannot install onto reserved disks larger than about 240 MB; the on-disk format has no
  such limit (a 1020 MB volume installed with the guard lifted is accepted).

### Configuration keys read by GVWMAIN (GMESSAGE string table)
* `[Processor] ID` (strings 0x105/0x106): the 48-bit processor ID as hex digits.
* GVWIN.INI template (GVWININI.TE_): `[Window] WorkspaceWidth/WorkspaceHeight`, `[Display] Mode`
  (default 1), `[Disk] DiskPath`, `[GVWin] nRealPages/nVirtualPages`, `[TimeZone]`, `[Help]`,
  `[AutoRun] CommandLine*` (helper programs started with GVWin).

### Maintenance panel code as the cursor (WRMP, ESC 0x77 -> 0x20cd0)
GVWMAIN has no panel window: a non-zero MP code becomes the mouse cursor. It creates two 32x32
monochrome masks (GetSystemMetrics SM_CXCURSOR/SM_CYCURSOR), clears them with BLACKNESS and
WHITENESS (a white square), prints `sprintf("%04d", mp)` with DrawText in "Courier New",
shrinking the font until DT_CALCRECT fits (13 pixels per em for four Courier New digits: 8-pixel
advances), draws the text black from (0,0) into the XOR mask (the AND mask is all 0), creates the
cursor with its hotspot at the centre (cx/2, cy/2), and sets it as the class cursor. MP 0 restores the
normal cursor (0x172a0); the next cursor pattern from Pilot (display agent) replaces it, which is
why 8000 shows briefly at the end of booting. Port: DisplayAgent::mp_cursor,
frontend::display::draw_mp_cursor with the Windows rendering of Courier New's digits at 13 ppem
(extracted from Microsoft's cour.ttf 2.82 with hinted monochrome rasterization).
