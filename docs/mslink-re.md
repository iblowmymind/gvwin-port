# MSLINK.EXE ("MastersoftLink for Guam") and the W4W filters — reverse-engineering notes

MSLINK.EXE (GVWin 2.1 CD, 16-bit NE, 17 KB code) is GlobalView's document-conversion service:
it accepts stream connections on **server 0x67**, receives a PC document from Pilot, converts
it with the Mastersoft Word-For-Word (W4W) filter DLLs and sends the result back. Addresses are
offsets in its code segment 1; `DS:` is its data segment.

## Stream API
STREAM.DLL is loaded with LoadLibrary and its entry points taken with GetProcAddress into
DS:0xf74 StrAppRegister, 0xf80 StrAppUnregister, 0xf84 StrAccept, 0xf7c StrEndAccept,
0xf78 StrDelete, 0xf70 StrPut, 0x640 StrGet, 0xf68 StrSetSST, 0xf6c StrSendNow. Window
messages 0x2855 (station up) / 0x2859 restart the state machine, 0x2858 runs it, 0x2857 quits.

* receive (0xe84): StrGet(handle DS:0x646, DS:0x654 + pos, wanted, flags 2, &info DS:0x64e),
  retried up to 10 times while the result is "would block"; info bit 2 = stream ended (error);
  DS:0x650 = bytes copied; a record is complete at end-of-record (info == 2) or when all bytes
  wanted have arrived.
* send (0x1a4e): StrPut(handle, buffer, length, endRecord) followed by StrSendNow.

## Record encoding
Requests and replies are sequences of 4-byte slots, little-endian (0x177a reads a 16-bit value
and skips 4 bytes, 0x17ca a 32-bit value; 0x188a / 0x18e8 write them). Strings (0x1962,
0x19c6) are their bytes padded with zeros to a multiple of 4.

GlobalView's requests as seen on the stream: room check `{0x2d, file length}` (8 bytes),
recognition `{0x2f, sample length}` (8 bytes; GlobalView sends the first 4095 bytes of the
file), conversion `{0x2e, file length, 0, source filter length, its options length, target
filter length, its options length}` (28 bytes). Each request is one record; each job is its
own connection, except that a room check is followed by the conversion on the same stream.

## State machine (DS:0xf63, dispatch 0xa2e, table 0xa42)
| state | code | action |
|---|---|---|
| 1 | 0x56c | StrAccept(0x67); then expect a request of up to 28 bytes (state 2; the read ends early at the end of a record) |
| 2 | 0x5a3 | read the request; its first value is the job: 0x2d → 3, 0x2e → 5, 0x2f → 13 |
| 3 | 0x616 | set the working directory (0xc40), reply status (state 4) |
| 4 | 0x629 | send the reply; back to state 2 for the next request |
| 5 | 0x7fb | conversion: working directory (0xc40); request = file length (32-bit) and the lengths of 4 strings (0xb8e → DS:0xf53, DS:0xf57..0xf5d); expect the file (length rounded up to 4), opened as `<dir>\w4wSrc` |
| 6 | 0x8a1 | receive file data into w4wSrc; then expect the 4 strings |
| 7 | 0x922 | the strings: source filter, its options, target filter, its options (lengths below 9, 20, 9, 20); run the conversion (0x2212 → 0x2114); result 0 or 0xc → state 8, send w4wTar (0x1018), else status reply |
| 8 | 0x9c4 | send the converted file; at the end delete it |
| 9 | 0xa07 | send the status reply |
| 13 | 0x695 | recognition: expect the file, written as `<dir>\w4wSrc` (state 14) |
| 14 | 0x717 | recognize it (0x1e6e) and reply with the filter base name |
| 12 / 11 | 0x7b3 / 0x7d7 | send the reply |

A status reply (0xa6e) is one 16-bit value; errors include 0x65 (bad drive), 0x68 (no entry
point), 0xca (format not recognized), 0x3e8.

## Conversion (0x2114 → 0x1fee, twice)
1. LoadLibrary(`<source filter>.dll`) (e.g. `w4w49f`), GetProcAddress("w4wf"), call it with
   (callback 0x1b56 in MSLINK, the source options, `<dir>\w4wSrc`, `<dir>\w4wInt`): foreign
   format → W4W intermediate.
2. LoadLibrary(`<target filter>.dll`), GetProcAddress("w4wt"), same with `w4wInt` → `w4wTar`.
A library is searched (0x1d12) in the current directory, the Windows and system directories,
MSLINK's own directory and PATH.

## Recognition (0x1e6e)
LoadLibrary("autorec.dll"), GetProcAddress("autorec"), `autorec(&result, 0, path)`: the return
value is the W4W format number (-3 → error 8, -2 → 2, -1 → 1, 0 → 0xca "not recognized");
the reply is {0, name length} and the source filter's name: `w4w`, the number (at least two
digits) and `f` (e.g. `w4w49f`).

## Filters
56 DLLs W4WnnF.DLL (from format nn) / W4WnnT.DLL (to format nn) plus AUTOREC.DLL, 16-bit NE.
Exports: W4WF / W4WT (ordinal 1), FILTERRUN, WFWFROM / WFWTO, ... Imports: KERNEL memory
(Global*, Local*), files (_lopen, _lread, _lwrite, _llseek, _lclose, _lcreat, DOS3Call),
Catch/Throw, LoadLibrary/GetProcAddress, USER LoadString, KEYBOARD GetKBCodePage; the WinWord
filters also GDI CreateFont / GetCharWidth / SelectObject with USER GetDC.

## Port
`src/hostsvc/mslink.rs` serves 0x67 with the same requests and replies; the filters (copied
by gvbuild next to the disk as `W4W*.DLL` and `AUTOREC.DLL`, as Setup installed them) run in
`crates/win16`, with a scratch directory as drive C: holding w4wSrc / w4wInt / w4wTar. The
machine loads the NE DLLs (relocations, imports as API thunks, exports' `mov ax, ds` prologue
patched to the data selector as Windows' loader did), runs their initialization and calls
the entry points; their local heaps live inside their data segments as in Windows (the C
runtime copies its data segment, heap included, into a new global block). Checked with the
real filters: ASCII -> intermediate -> Word for Windows 6.0 (W4W49T, an OLE2 .doc),
recognized by AUTOREC as format 49, read back with W4W49F and W4W01T to the same text.
