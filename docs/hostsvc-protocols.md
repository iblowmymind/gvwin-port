# Host-service wire protocols (detailed RE notes)

Read from the disassembly of each service program (listings: /home/user/re/svc/*.lst).
Status in the port: GVWHELP (0x69), WNDCTRL (0x6c/0x6a), CUTPASTE (0x65) and LAUNCHER (0xc8) are
implemented in src/hostsvc; the WNDCTRL boot exchange and the GVWHELP Help-menu requests were
verified against GlobalView. The rest is documented but not yet implemented.


Conventions. All services share one small C skeleton (MSC, cdecl internal calls, args pushed right to left;
Windows/STREAM calls are Pascal). Addresses are `offset` in the single code segment of each listing ("segment 1");
`DS:xxxx` = data segment (last segment). Words are little-endian. A "record" below is one stream record
(StrPut with endRecord=1).

## Shared skeleton (identical in WNDCTRL; check other services for deviations)
* Init at 0x8ca: optional own window (only if DS:0x14 != 0), then app-specific init (call 0x10 in WNDCTRL),
  `StrAppRegister(far DS:[0x2c], hwnd=DS:[0x26], GetCurrentTask())`, then a message loop
  GetMessage(108) / TranslateMessage(113) / direct call of the window procedure 0xa8a (the program calls its WndProc itself
  with the MSG fields; DispatchMessage is not used). Exit code = wParam of WM_QUIT.
* WndProc 0xa8a: first calls the app hook DS:[0x2a] (hwnd,msg,wParam,lParam) -> if it returns non-zero the message is consumed.
  Then: 0x2855 (station up) and 0x2859 (connect request) -> 0xb7a (accept); 0x2858 -> 0xcac (find connection whose
  stream handle == lParam; state 0 -> continue read 0xdec, state 1 -> continue write 0xfe6); 0x2856/0x2857 and WM_DESTROY
  (2, when hwnd == DS:[0x26]) -> 0x11aa shutdown (delete all streams 0xdb0, StrEndAccept(server), DestroyWindow if own window,
  StrAppUnregister(task,hwnd), PostQuitMessage(wParam)); everything else DefWindowProc (USER 107).
* Accept 0xb7a: if station-up msg (0x2855), or DS:[0x12] != 0 (multi-connection allowed), or the connection list DS:[0x2e] is empty:
  `StrAccept(serverID=DS:[0x10], &handle)`; on result 1 allocate a 0x18-byte LocalAlloc(LMEM_ZEROINIT 0x40) connection record
  {+0 next, +2 state (0 reading, 1 writing, 2 idle), +4/+6 stream handle, +8/+10 buffer far ptr, +12 count, +14 done,
  +16 end-of-record flag, +18 completion callback, +20/+22 callback arg}, link it at DS:0x2e and call the app's
  "new connection" routine (WNDCTRL: 0xb8, which stores the connection in DS:[0x1e] and posts the first read).
  So services with DS:[0x12]==0 are single-connection.
* Async read 0xf40(conn, buf, count, callback, arg) -> 0xdec: `StrGet(handle, buf+done, count-done, flags=2, &info)`;
  info = {byte flags (bit1 = end of record), byte sst, word count}. Result 1: done += count; (if done==0 retry);
  callback(conn, result(dword), eorFlag, bufFar, done, argFar) is called with whatever has been read (it is NOT held until
  end of record). Result 7 (deleted) -> connection deleted 0xd36 (StrDelete + LocalFree + unlink). Result 8 (would block) -> wait for 0x2858.
* Async write 0x10fa(conn, buf, count, callback, arg, eor) -> 0xfe6: `StrPut(handle, buf+done, count-done, eor, &written)`, same result handling.
* StrCreate wrapper 0xc1a(server, a, b) calls `StrCreate(b, a, &handle, server)`; only if DS:[0x12]==0 and no connection exists.

## 1. WNDCTRL.EXE  (server 0x6c accepted; server 0x6a created)
Data: DS:0x10 = 0x6c (server id), DS:0x12 = 0, DS:0x14 = 0 (so NO window of its own: hwnd=DS:[0x26]=0, STREAM posts to the thread
queue, which is why the loop calls the WndProc directly), class/name string "WNDCTRL" at DS:0x16.
App init 0x10: sets hook DS:[0x2a]=0x254, StrAppRegister table at DS:0x21a = {5, 0x10, 0} (0x10 = DS offset of server id; meaning of 5 unknown),
loads GMESSAGE ids 0x83 and 0x84 into two buffers (0x40 chars) and `FindWindow(str(0x83), str(0x84))` -> DS:[0x20] (the GVWin main window;
0x83 = class name, 0x84 = window title, assumed), then `GetWindowLong(hwnd, 0)` (USER 135, fairly sure) -> far pointer DS:[0x22]
to a state record owned by the main window (only +2 word and +4 word are read). Fails (init returns 0) if window or pointer is null.

Accepting: StrAccept(0x6c) at station up / connect request (single connection). The accepted stream becomes the "current connection"
DS:[0x1e]; a 16-byte read is posted immediately (0x222 -> 0xf40(conn, DS:0x220, 0x10, handler 0xf4)). The request buffer and the reply
buffer are the SAME area, DS:0x220 (code), 0x224 (length), 0x228 (status), 0x22c (value); handlers read request fields before overwriting.

### Request (Pilot -> PC), little-endian dwords, up to 0x10 bytes read; handler 0xf4 (dispatch 0x177..)
Request record = {cmd dword @0, length dword @4, arg dword @8, arg2 dword @0xc}. If fewer than 0xc bytes arrive -> reply {8,0xc,1}.
| cmd | handler | action | reply |
|---|---|---|---|
| 2 | 0x2b4 | hello | {3, 0x10, 0, 0x00010000} (4th dword = 0x10000, probably version 1.0) |
| 5 | 0x13f/0x7ae | arg@8: 0 -> if state->+2 == 7: MessageBox(hwnd DS:[0x20], GMESSAGE(0x1aa) as text, GMESSAGE(0x1ab) as caption, MB_OK) (USER ord 1); 4 -> PostMessage(DS:[0x20], WM_SYSCOMMAND 0x112, 0xE000, 0); other args nothing | {8, 0xc, 0} |
| 6 | 0x52a | arg2@0xc selects window action by posting WM_SIZE(5) to DS:[0x20] with lParam 0: arg2 0 -> wParam 1 (SIZE_MINIMIZED), 1 -> wParam 0 (SIZE_RESTORED), 2 -> wParam 2 (SIZE_MAXIMIZED); other -> status 2 | {7, 0xc, status 0 or 2} |
| 7 | 0x150 | no action | {8, 0xc, 0} |
| 8 | 0x370 | close the stream | {9, 0xc, 0}, then after the put completes StrDelete (0x3ce -> 0xd36) |
| 9 | 0x3ce | StrDelete immediately | none |
| 0xa | 0x624 | query | {0xb, 0x10, 0, v}, v = (state->+4 == 0) ? 1 : 0 |
| 0xc | 0x6a0 | query window state: state->+2 in {1,2,3} -> 2; 7 -> 0; 6 -> 1; {4,5} -> 3; other: reply {8,0xc,1} | {0xd, 0x10, 0, v} |
| 0xe | 0x854 | PostMessage(DS:[0x20], WM_SYSCOMMAND 0x112, 0xE000, 0) | {0xf, 0xc, 0} |
| other | 0x162 | - | {8, 0xc, 2} |
After every reply except 8->..., the callback re-arms a read of 0x10 bytes (0x222). Reply code 8 is the generic "ack/error" reply with status.
Interpretation (guess, labelled): 4 and 6 are PC-initiated notifications, and Pilot's 5 / 7 are its answers to them (5 = what to do about a close request, 7 = ack of a size notification).

### Unsolicited records (PC -> Pilot) on a stream the PC creates: `StrCreate(2, 0x1000, &h, serverID 0x6a)` (the first two params' meaning unknown; call 0xc1a)
Created lazily by the hook 0x254, only when DS:[0x1e]==0 (no connection yet; the new stream becomes DS:[0x1e], and a following read is posted so Pilot's reply 5/7/8 is processed by the same dispatcher):
* WM_CLOSE (0x10) delivered to the thread queue: 0x3ea -> record {4, 0xc, 0}. The message is "consumed" (hook returns 1) whether or not connection existed.
* WM_SIZE (5, wParam in [bp+8]): 0x464 maps wParam 2 -> 3, 1 -> 0, 0 -> 1 (other wParam: ignored) and sends {6, 0x10, 0, mapped}; i.e. value 3 = maximized, 0 = minimized, 1 = restored.
   (Who posts WM_SIZE/WM_CLOSE to this windowless task is not visible here; presumably GVWMAIN or another helper via PostAppMessage — unknown.)
The put is followed by the re-arm read (callback 0x222).

Uncertain: meaning of state->+2 values; GMESSAGE ids' text; StrCreate params 1-2; why notifications are suppressed while Pilot's own stream is open.

## 2. CUTPASTE.EXE  (server 0x65 accepted; no stream created)
Same skeleton as WNDCTRL but data offsets shifted: DS:0x1a = 0x65 (server id), DS:0x1c = 0 (single connection), DS:0x1e = 0 (no own window; hwnd DS:[0x26]=0,
so OpenClipboard(0) is used), current connection DS:[0x24], class string "CUTPASTE" at DS:0x10. No GMESSAGE / INI use. App init (0x10) just returns 1.
Accept at 0x1ae4 (station up / connect request); new connection handler 0x28 stores DS:[0x24] and posts a read (0x164): `Get(conn, DS:0x21a, 0x15 bytes, cb 0x64)`.
Request buffer = reply header buffer = DS:0x21a (code @0x21a, length @0x21e, status @0x222, then fields @0x226, @0x22a); big data buffer DS:0x23a (chunks up to 0x8000);
the global-memory pointer of the current transfer is in DS:[0x232:0x234], hMem DS:[0x230], remaining/size DS:[0x236:0x238].
All fields are little-endian dwords (the upper words are tested as 0).

### Requests (dispatch 0x64; needs >= 0xc bytes else reply {code unchanged, 0xc, 1}):
| cmd | handler | meaning | reply |
|---|---|---|---|
| 2 | 0x1f4 | hello | {3, 0x10, 0, 0x00010000} |
| 4 | 0x418 / 0x466 | PC clipboard -> Pilot ("get clipboard"). Request {4, len, x, format@0xc, maxLen@0x10} (needs >= 0x14 bytes, else status 1) | header+data, see below |
| 6 | 0x12c8 | Pilot -> PC clipboard ("put clipboard"). Request {6, len, x, format@0xc, dataLen@0x10, data...@0x14}, record is read in pieces (first Get is 0x15 bytes = header + 1 data byte, then chunks of <= 0x8000 via callback 0x144c until dataLen bytes were received) | {7, 0xc, status} |
| 8 | 0x17d6 | close | {9, 0xc, 0}, then StrDelete (cb 0x17ba -> 0x1ca0) |
| other | 0x196 | - | {cmd, 0xc, 2} |
Reply status values: 0 ok; 1 = general failure (short request, GlobalAlloc/Lock failed, no clipboard data); 2 = unknown command; 4 = data too large (> maxLen if maxLen != 0, or DIB size overflow / dimensions > 0x705f);
5 = unsupported/incompatible format; 6 = format not available on clipboard (IsClipboardFormatAvailable false); 7 = OpenClipboard failed (clipboard busy).

### cmd 4 (get): reply = ONE stream record, header 0x14 bytes {code 5, totalLength = dataLen+0x14, status 0, format (echo of requested 1/2/8), dataLen} followed by dataLen bytes,
sent with StrPut eor=0 for header and all but the last chunk (0x10b2, 0x11d4; data is first hmemcpy'd (KERNEL 348) into DS:0x23a and sent in chunks of <= 0x8000). Errors are the short record {5, 0xc, status}.
Flow 0x466: IsClipboardFormatAvailable(fmt) (USER 193) -> 6; OpenClipboard(DS:[0x26]) (USER 137) -> 7; then per format:
* format 1 (CF_TEXT) (0xee7): GetClipboardData(1) (USER 142), GlobalLock (KERNEL 18); dataLen = strlen (0x25e, scans to NUL, NUL not sent); raw bytes, **no character-set conversion** here. Rejected with 4 if maxLen!=0 and dataLen > maxLen.
* format 8 (CF_DIB) (0xba5): GetClipboardData(8); sends the packed DIB as is. Size computed by 0x25e: 0x28 + 4*colors + biSizeImage where colors = biClrUsed (offset 0x20) or by biBitCount(offset 0xe): 1->2, 4->16, 8->256, else 0. Checks: biCompression (offset 0x10) must be 0 else 4... (reply status 5 at 0xd7b: compression !=0), width/height in 1..0x705f, size < 0xFFFFFFFB else 4.
* format 2 (CF_BITMAP) (0x58a): GetClipboardData(2) -> hBitmap; GetClipboardData(9 CF_PALETTE) or GetStockObject(DEFAULT_PALETTE=0xf) (GDI 87); GetObject (GDI 82, 14 bytes BITMAP); GetDC(0) (USER 66); builds a BITMAPINFOHEADER (biSize 0x28, w, h, planes 1, bitcount rounded up to 1/4/8/24 from planes*bpp, BI_RGB), rejects with status 5 when bpp != 1 and bpp != GetDeviceCaps(BITSPIXEL) (GDI 80), size check as above (status 4), GlobalAlloc(0x42) (KERNEL 15), SelectPalette/RealizePalette (USER 282/283), GetDIBits(hdc,hbm,0,h,bits,bi,DIB_RGB_COLORS) (GDI 441) and sends the resulting **DIB** (format field echoes 2). Pilot therefore always receives DIB-style data: rows DWORD-aligned, bottom-up (standard Windows DIB), colour table of RGBQUAD (B,G,R,0).
* other format -> status 5.
CloseClipboard (USER 138) in all paths.

### cmd 6 (put): format 1 = text: GlobalAlloc(0x42, dataLen+1) (NUL terminated), data raw (no translation), then OpenClipboard, EmptyClipboard (USER 139), SetClipboardData(CF_TEXT) (USER 141), CloseClipboard.
format 2 = DIB: data stored with SetClipboardData(CF_DIB=8); additionally (0x1563..0x1774) if biBitCount (offset 0xe) is 1 or 8 a logical palette (version 0x300, RGBQUAD -> PALETTEENTRY R,G,B,0) is built (CreatePalette GDI 360), and a device bitmap is made with CreateDIBitmap(hdc, hdr, CBM_INIT=4, bits, bi, 0) (GDI 442) -> SetClipboardData(CF_BITMAP=2) and SetClipboardData(CF_PALETTE=9). Other formats: status 5, memory freed. Success reply {7, 0xc, 0}.
Note the DIB data header inside the wire record is used as-is with offsets bits = +0x28 + 4*colors.
Unclear: exact handling of palette for 4-bit DIBs (no palette made for 4 bpp); meaning of record word 2 (@8, ignored by all handlers).

## 3. LAUNCHER.EXE  (server 0xc8 accepted; no stream created)
Different code base from the three above (not the DS-based skeleton; 0x16-byte records, big-endian wire format).
Windows: main class "Object Linker" (DS:0x24; WndProc 0x154, hidden overlapped window created in WinMain at 0x0; ShowWindow(…,0)), and a second class
"Object Lander" (DS:0x16; WndProc 0x2f0, cbWndExtra 4) used for per-launch watcher windows. Timer id DS:[0x10]=1, interval DS:[0x12]=0x3e8 (1000 ms).
WM_CREATE (0x1bc): MakeProcInstance (KERNEL 51) of two enum callbacks (0x332: SendMessage(child, WM_TIMER 0x113); 0x356: SendMessage(child, WM_CLOSE 0x10)),
SetTimer(hwnd, 1, 1000, NULL) (USER 10), `StrAppRegister(NULL, hwnd, GetCurrentTask())` (no server table; fails -> WM_CREATE returns -1).
Window messages: 0x2855 -> `StrAccept(0xc8,&h)` result ignored (0x284; **note**: this call discards the handle, so it probably serves only to arm accepting; real accept is on 0x2859);
0x2859 -> 0x37a: StrAccept(0xc8) (result 1) -> allocate conn record (LocalAlloc 0x40,0x16 + 0x200-byte buffer): {+0 next, +2 hwnd, +4 state (0 idle,1 put,2 get), +6/+8 stream handle,
+0xa put count, +0xc get count, +0xe "needs StrSendNow", +0x10 put length, +0x12 close-after-reply, +0x14 -> buffer}; list head DS:[0x14]; then StrGet loop (0x492).
0x2858 -> 0x43e: find conn by handle (lParam) and continue its pending Get (state 2, 0x492) or Put (state 1, 0x520); 0x2856 -> PostMessage(hwnd, WM_CLOSE) (0x29c);
0x2857 ignored; WM_TIMER (0x113) and 0x1e -> EnumChildWindows(hwnd, cb 0x332) = tick all watcher children; WM_CLOSE (0x10) -> KillTimer + EnumChildWindows with the WM_CLOSE callback, DefWindowProc;
WM_DESTROY -> delete all streams (0x634: StrDelete each, StrEndAccept(0xc8)), StrAppUnregister, PostQuitMessage; WM_QUERYOPEN (0x13) returns 0.

### Request (Pilot -> PC): ONE record, max 0x200 bytes, **big-endian** (Mesa order) words; the get loop (0x492) reads with StrGet(h, buf+done, 0x200-done, 2, &info) until end-of-record (info byte bit 1) or buffer full, then 0x7e6 handles it.
Layout (offsets in bytes; bytes 0-3 are not examined by the PC):
| off | size | content |
|---|---|---|
| 0 | 4 | not checked (unknown; probably length/sequence) |
| 4 | dword BE | must be 0x00002000 (checked at 0x672; otherwise reply error 0x23) |
| 8 | word BE | must be 1 |
| 0xa | word BE | must be 1 (a "launch" operation code; any other value after a good header = ignored silently, 0x90d) |
| 0xc | string A | **file** (lpFile) |
| next | string B | **parameters** (lpParameters) |
| next | string C | **directory** (lpDirectory) |
| next | string D | **operation** (lpOperation, e.g. "open"); empty string -> NULL |
| next | word BE | **nShowCmd**; DS-initialised default 5 (SW_SHOW) if absent |
String encoding (0x6d6): BE word length n, n bytes, and the byte following the n bytes must be 0 (NUL; the parser consumes only n+2 bytes so that NUL acts as the high byte of the next length word, i.e. strings are effectively NUL-terminated with the 0 lying where the next length's high byte sits). n=0 -> NULL pointer, 2 bytes consumed. Total record must be <= 0x200 else error 0x23; a bad string -> 0x22. (the exact padding rule for odd lengths is unverified.)
Action (0x7e6 -> 0x99a): `ShellExecute(hwnd, D, A, B, C, nShow)` (SHELL ord 20, 10 words as pushed) with hwnd = the "Object Linker" window. Return <=0x20 -> that value is the error code. Otherwise find the new task: TOOLHELP TaskFirst/TaskNext (ords 63/64; assumed names) for a TASKENTRY with hInst == ShellExecute result and hTaskParent == GetCurrentTask (KERNEL 36); on Windows reporting a version other than 3.x (major > 3 or minor == 0x5f, i.e. Win95-style) falls back to the first task entry; else error 0x21.
If found, a hidden child window of class "Object Lander" is created (CreateWindow USER 41, WS_CHILD 0x40000000; GetWindowWord(-6) = hInstance), window words: [0] = hTask, [2] = conn; ShowWindow(0). Failure to create -> error 0x27.
### Reply (PC -> Pilot) 0x752: record of 4 bytes, BE: {word 0x0002, word code}; put with StrPut(endRecord=0) and then StrSendNow (flag +0xe) — i.e. the end-of-record is made by SendNow, not by the endRecord flag.
* Errors are sent immediately (conn then closed: flag +0x12 -> StrDelete): 0x21 task not found, 0x22 string parse error, 0x23 bad header/too long, 0x27 window creation failed, 1..0x20 = ShellExecute error code (e.g. 2 file not found, 3 path not found, 8 out of memory...).
* Success: NO immediate reply. Each second the watcher window (WM_TIMER 0x113 -> 0xa44) tests IsTask(hTask) (KERNEL 320, assumed name); when the launched program has ended it sends code **1** and closes the stream, destroying the watcher. So code 1 = "program finished".
After a reply the conn goes to state 2 (get); the next request read is triggered by the next 0x2858.
Unclear: what Pilot places in the first 4 bytes of the request; the odd-length string rule; whether the mid-run Pilot-side StrDelete cancels the watcher (the conn deletion 0x5ce removes the record but the watcher window keeps window word [2] pointing at it — apparent dangling pointer, not verified).

## 4. DRAGDROP.EXE  (server 0x6b accepted; server 0x68 created)
Skeleton as in the others but with its own hidden window: DS:0x5e = 0x6b (accepted server id), DS:0x60 = 0 (single connection), DS:0x62 = 1 (create own window; class "DRAGDROP" at DS:0x64, hidden, hwnd DS:[0x80]),
DS:[0x82] hInstance, DS:[0x6e] current connection, list DS:[0x88], app hook DS:[0x84]=0x3da, StrAppRegister table DS:0x444 = {0x233, 0x233, 0}
(0x233 = WM_DROPFILES; for WNDCTRL the same table is {5, 0x10, 0} = WM_SIZE..WM_CLOSE, so the table looks like a window-message range {first,last,?} that STREAM.DLL/the host forwards to the app — a guess).
Strings: cursors "DRPFIL_NOTALLOWED" (DS:0x2e), "DRPFIL_SINGLE" (0x40), "DRPFIL_MULTIPLE" (0x4e) loaded with LoadCursor (USER 173) into DS:[0x436],[0x2f6],[0x2f8]; INI-ish names "DRAGDROP" (0x10), "DefaultPath" (0x19), "DragDrop" (0x25).
Init 0x10: GMESSAGE ids 0x83/0x84 (len 0x14) -> FindWindow of the GVWin main window DS:[0x76]; GetWindowLong(hwnd,0) -> far ptr DS:[0x78:0x7a] to the main-window state record (words at +0x12 and +0x14 = client origin x/y used to offset drop points);
then default path: GMESSAGE ord 6 (args "DragDrop","DefaultPath","DRAGDROP" — probably GVWIN.INI [DRAGDROP/DragDrop] DefaultPath; ord 6 meaning unsure) followed by GMESSAGE ord 8 into DS:0x328 (0x80 bytes); a trailing '\' is removed. This directory is later offered to Pilot (record 7).
Accept 0x101a (0x2855 / 0x2859). New connection 0x162: stores DS:[0x6e], posts a read: `Get(conn, DS:0x3a8, 0x8e, cb 0x1c6)`. Request and reply share DS:0x3a8 (code dword @0x3a8, length dword @0x3ac, then @0x3b0 x / status, @0x3b2 y, @0x3b4 count, @0x3b6 data).

### Requests Pilot -> PC (dispatch 0x1c6, needs >= 8 bytes {cmd dword, length dword}; shorter -> reply {0xa,0xc,1}):
| cmd | handler | meaning | reply |
|---|---|---|---|
| 2 | 0xad6 | hello | {3, 0x10, 0, 0x00010000} |
| 5 | 0x1ed -> 0xb40 | acknowledge (no other action; status forced 0) | {0xa, 0xc, 0} |
| 6 | 0x20b | "start drag": SetCapture(DS:[0x80]) (USER 18), DS:[0x72]=1, post next read. No reply | none (mouse events follow, see below) |
| 8 | 0x220 | "drop files here": request {8, len, ?, ?, count word @0xc? (DS:[0x3b4]), names: count slots of 0x80 bytes starting @0x3b6}; if len > 0x8e the remaining ((count-1)*0x80 bytes) are fetched with another Get (cb 0x6cc) into a GlobalAlloc'd block (KERNEL 15, flags 0x42, size count<<7). Then 0x6ec builds a Windows DROPFILES-like hDrop (GlobalAlloc 0x2042: word 8, POINT at cursor, fNC) with every name appended (0xc86) — names with ':' in position 1 are used as is, else DefaultPath + '\' + name — and PostMessage(targetWnd, WM_DROPFILES 0x233, hDrop, 0) where targetWnd = WindowFromPoint(GetCursorPos) (USER 30/17); a SendMessage(WM_NCHITTEST 0x84) is used to check client area | {9, 0xc, 0} ok, {9,0xc,1} failure (0xa1a / 0xa78) |
| 0xa | 0xb92 | close | {0xb, 0xc, 0} then StrDelete (cb 0xbf0 -> 0x11d6) |
| 0xb | 0xbf0 | StrDelete immediately | none |
| other | 0x318 | - | {0xa, 0xc, 2} |
Delete of the stream also re-enables drop acceptance: 0x17c does DragAcceptFiles(main,TRUE) (SHELL 9), ReleaseCapture if capturing, DS:[0x74]=0.

### Unsolicited records PC -> Pilot
* **Files dropped on the GVWin main window** (WM_DROPFILES 0x233 arrives through the hook 0x3da -> 0x3eb): if DS:[0x74] (drop pending) or DS:[0x72] (drag active): GMESSAGE ord 4 (ids 0x286 / 0x287, probably a "busy" message box; ord 4 unsure) and the drop is ignored. Otherwise `StrCreate(2, 0x1000, &h, serverID 0x68)` (0x10ba) , DragQueryFile(hDrop,0xFFFF,0,0) (SHELL 11) = count -> DS:[0x3b4]; DragAcceptFiles(main, FALSE) (SHELL 9); DS:[0x74]=1; DragQueryPoint (SHELL 13) -> x,y in DS:[0x3b0],[0x3b2], each added to state->+0x12/+0x14;
 record (0x89a): header 0xe bytes {code dword = 4, length dword = total length, x word, y word, count word} followed by count file names (DragQueryFile(h,i,buf,0x80)), each NUL-terminated and one more NUL at the end; sent with eor=1 (cb 0x9ea); DragFinish (SHELL 12). If no memory/zero files: DragFinish only.
* **Mouse handling while a Pilot-initiated drag is active** (DS:[0x72]=1, after request 6), via messages delivered to the hook:
  WM_MOUSEMOVE (0x200): GetCursorPos, WindowFromPoint; if that window (or an ancestor) has WS_EX_ACCEPTFILES (GetWindowLong(-20) & 0x10) the cursor is SINGLE/MULTIPLE depending on count DS:[0x70] > 1, else NOTALLOWED; if the window is the GVWin main window the mouse message is forwarded to it (PostMessage).
  Button up/down (0x201,0x202,0x204,0x205) (0x588): ReleaseCapture; if the target did not accept files -> post WM_KEYDOWN/WM_KEYUP VK_ESCAPE (0x100/0x101, 0x1b) to the main window (cancels the Pilot-side drag) and send {0xa, 0xc, 4} (status 4 = invalid drop); if the target is the main window -> forward the button message and send {0xa,0xc,0};
  otherwise (a Windows window under the cursor) DragAcceptFiles(main,FALSE) and send **{7, 0x8e, ...}**: 0x8e-byte record whose bytes 0xe..0x8d are the DefaultPath string (strcpy DS:0x3b6 <- DS:0x328): Pilot is expected to answer with request 8 (file names) to complete the drop.
Unclear: bytes 8..0xd of record 7 are stale (not set); exact request-8 field layout before the names (x,y vs count) — reads of DS:[0x3b4] as count and [0x3ac:0x3ae] > 0x8e as multi-file test are certain; the meaning of GMESSAGE ord 4/6 ids.

## 5. INSTALAG.EXE  (server 0x6f accepted, multi-connection; no stream created)
Install agent: lets Pilot read files (including Microsoft LZ-compressed `NAME.EX_` files, transparently expanded) from a PC directory. Different, older skeleton (conn list DS:[0x4c], server id DS:[0x16]=0x6f, multi flag DS:[0x18]=1, class "INSTALAG" at DS:0x1c, hwnd DS:[0x44], quit flag DS:[0x4e]).
Imports LZEXPAND ordinals: 2 = LZOpenFile(path, OFSTRUCT, OF_READ), 4 = LZSeek(h, off, origin), 5 = LZRead(h, buf, n), 6 = LZClose(h) (names inferred from argument shapes; ordinal-to-name mapping is from memory, fairly sure).
Startup (0x10): searches the command line (DS:[0x1080:0x1082]) for "/p=" (DS:0x10) and copies the following token (no whitespace, <= 0x80 chars) to DS:0xf4a as **default (source) directory**, appending '\' if missing. Always starts even if absent.
Accept at 0x165e (0x2855 / 0x2859), several connections allowed; each new conn gets a read posted: `Get(conn, DS:0x6c0, 0x83, cb 0x17c)`; 0x122 re-arms all idle connections. After each reply the put callback (0xf66 = 0x91e-style) re-arms the read.
State: one open LZ file handle DS:[0x26] and its expanded size DS:[0x46e:0x470] (global to all connections).

### Request: record = {byte cmd @0, word len @1 (LE), path bytes @3 (<= 0x80)} ; read size 0x83. Jump table at 0x214 -> handler; cmd > 7 -> error 0x17d.
Path resolution (0x22a ...): len > 0x80 -> error 0x17e; if byte@4 == ':' (absolute with drive; drive letter uppercased must be 'A'..'Z' else 0x17e) used as is; otherwise DefaultDir + path.
| cmd | handler | action |
|---|---|---|
| 0 | 0x22a | open for read. Error 0x182 if a file is already open. Looks for the file with _dos_findfirst(path, attr 0x21) (helper 0x21b9); if not found it tries the LZ-compressed spelling: last char of the extension replaced by '_' (if no extension ".\_" appended; if ext length != 3 "_" appended) and remembers the original char (DS:0x628) and how many chars to restore (DS:0x629); not found -> error 0x17f. LZOpenFile fails -> 0x180. On success size = LZ-expanded size (LZSeek to end, 0x1264) and replies {byte 0}. |
| 1 | 0x4d6 | file info of the open file (needs open else 0x183): reply **info record** below. |
| 2 | 0x590 | read the whole file from the start: LZSeek(0), LZRead up to 0x800; reply {byte 1, dword size, data}; if size > 0x800 the same record continues in 0x800-byte chunks (StrPut eor=0 each, callback 0xf80) and ends with eor=1 on a short read. |
| 3 | 0x666 | read next block: LZRead(h, buf, 0x200); reply {byte 1, dword n, n bytes} (n may be 0 at EOF). |
| 4 | 0x6e8 | **directory lookup**: path/mask in the request (len 0 -> "*.*"); split into dir/mask; if the name contains '*' or '?' -> wildcard enumeration (0xc0e/0xd1c, with _dos_findfirst/_dos_findnext 0x21b9/0x21ae, attr 0x21 [read-only|archive]; also a second pass over the compressed spellings `*.xx_`), one **info record** per match, each as its own record (eor=1) chained by put callbacks 0x1000/0x1104, and finally a record {byte 0} (0x91e). Without wildcard 0x9b8: a single info record (or {0} if not found, also trying the '_' spelling). |
| 5 | 0x852 | close the open file (LZClose), reply {byte 0} (error 0x183 if none) |
| 6 | 0x896 | reply {byte 0}, then close this connection (0x181a) |
| 7 | 0x8d0 | close file if open, reply {byte 0}, then terminate the whole program (0x1c8e -> StrEndAccept, PostQuitMessage) |
### Replies (first byte = type)
* {0}: 1 byte, OK / end-of-list / not found.
* {1, dword n, data[n]}: data record (n+5 bytes).
* {2,...} info record, length 0x16 + namelen: byte 2; dword 0; dword T1; dword T2; dword size (expanded size); word 0; byte 0; word namelen; name[namelen] (the *spelling the caller should use*: the original (uncompressed) name with the saved extension char restored; with default dir prepended if the request path was not absolute... the code appends DS:0x592 (probably "\" or empty) — details unverified).
  T1 = T2 = file time from the DOS find buffer (wr_date/wr_time, at find_t+0x18/+0x16, 0x12c4): fields decoded as tm {sec=2*(t&0x1f), min, hour, mday, mon-1, year+80}; converted with the C runtime mktime-like helper 0x1ebc using the program's default TZ "PST"/"PDT" (DS 0x21c "TZ" default 8h), DST hour corrected, then 0xFE1D7B00 (= -366 days = -31622400 s) added; 0xFFFFFFFF -> 0. Epoch of the C library value is not determined here (likely 1900-based MSC value shifted to a Mesa-style epoch — guess).
* {0xff, word msgId, word msgLen, text[0x100]}: error, always 0x105 bytes; text = GMESSAGE ord 1 (msgId, buf, 0x100). Ids: 0x17d unknown command, 0x17e bad path, 0x17f file not found, 0x180 cannot open (LZOpenFile), 0x182 file already open, 0x183 no file open.
Unclear: DS:0x592 string (suffix added to names), exact condition for the second (compressed) enumeration pass, the time epoch.

## 6. GVDDE.EXE  (DDE server "CUSPDDE" on the PC; PC *creates* stream server 0x20; accepts nothing)
Same family of skeleton (own hidden window, class and DDE service name "CUSPDDE" at DS:0x1a; StrAppRegister(NULL table, hwnd DS:[0x214], task) so only stream messages are delivered), but the conversation is initiated from the Windows side.
Imports DDEML (16-bit DDEML.DLL). Ordinal -> API mapping was inferred from the argument shapes (names are my reconstruction; marked where unsure):
 2 DdeInitialize(&idInst DS:[0x16:0x18], callback 0xc26 (MakeProcInstance, KERNEL 51), afCmd 0x180000 = CBF_SKIP_REGISTRATIONS|CBF_SKIP_UNREGISTRATIONS, 0); 3 DdeUninitialize;
 21 DdeCreateStringHandle(idInst, "CUSPDDE", 0) -> DS:[0x216:0x218]; 27 DdeNameService(idInst, hsz, 0, 1=DNS_REGISTER / 2=DNS_UNREGISTER); 22 DdeFreeStringHandle;
 23 DdeQueryString(idInst, hsz, psz, cchMax, CP 0x3ec=CP_WINANSI) (10 uses); 14 DdeCreateDataHandle(idInst, NULL,0,0, hszItem, CF_TEXT, 0); 15 DdeAddData(hData, src, cb, off); 16 DdeGetData(hData, dst, cbMax, off).
Startup: WM_USER 0x401 is sent to the own window after creation (handler 0x282) which registers the service name. Messages 0x2856/0x2857/WM_DESTROY (2): unregister name, StrDelete the open stream, PostQuitMessage; 0x2858 -> 0x468 (look up the single conn DS:[0x10] by handle and continue its Get (state 0/1: 0x6c0 put side, 2: 0x51c get side)); WM_QUERYOPEN (0x13) -> 0.
DDEML callback 0xc26 handles (wType in [bp+0x20]): 0x1062 XTYP_CONNECT -> TRUE (accepts any service/topic); 0x20b0 XTYP_REQUEST -> 0xf48; 0x4050 XTYP_EXECUTE -> 0xd14; 0x4090 XTYP_POKE -> 0x121a; ADVSTART/ADVREQ/ADVSTOP/DISCONNECT etc. -> 0 (advise loops not supported).
All three handlers: return DDE_FBUSY (0x4000) if a transaction is already in progress (DS:[0x22]); REQUEST and POKE require wFmt == CF_TEXT (1) else return 0; the topic (and item, for REQUEST/POKE) strings are fetched with DdeQueryString into LocalAlloc buffers DS:[0x210] (topic), DS:[0x212] (item); total names must satisfy strlen(topic)+strlen(item)+8 < 0x1000 (0x9e4); execute/poke data (hData) is limited to 0xFFFB bytes.
Then `StrCreate(0, 0, &h, 0x20)` (0x3ba; result 1 = ok, 8 = would block -> fail) creates the stream to Pilot's server 0x20 (a 0x1021-byte LocalAlloc'd conn record with a 0x1000-byte buffer at +0x11; fields: +0 state, +2 reply mode, +3 kind, +5/+7 handle, +9 put length, +0xb put done, +0xd get done, +0xf eor, +0x1011 hData, +0x1015 data size, +0x1017 data sent, +0x1019 hszItem, +0x101d data received offset, +0x101f has-data flag), sends the request (0xa3c) and then **blocks inside the DDE callback in a private message loop** (PeekMessage(0x2854..0x285d), TranslateMessage, direct WndProc call) until Pilot closes the conversation.
### Record PC -> Pilot (little-endian words), one record (eor on last chunk; further chunks of the data are put with eor=0 and the callback 0x716 re-enters 0xa3c):
 `word kind` (0 = REQUEST, 1 = EXECUTE, 2 = POKE) | `word topicLen` | topic bytes (ANSI, no NUL) | `word itemLen` | item bytes (empty for EXECUTE) | `word dataLen` ([conn+0x1015]) | data bytes (EXECUTE: the command string; POKE: the item data; none for REQUEST). Total limited to the 0x1000 buffer per chunk; remaining data follows in later chunks of the same record via DdeGetData(hData, buf, 0x1000-used, offset).
### Records Pilot -> PC (read into the same buffer at +0x11; dispatch 0x61a on the first byte):
 * type 1 (reply, handler 0x7e6): `byte 1 | word status | word hasData | data...` (data starts at +5; further chunks of the same record are appended). status 0 = success. For REQUEST with status 0 the data is accumulated into a DDE data handle created with DdeCreateDataHandle(…, hszItem, CF_TEXT) / DdeAddData and returned from the callback as the data handle; for EXECUTE/POKE status 0 gives DDE_FACK (0x8000), non-zero or any failure gives 0 (DDE_FNOTPROCESSED). When the reply record ends the PC sends back a 2-byte record {word 0} (ack).
 * type 2: Pilot ends the conversation: the PC does StrDelete(handle), frees the conn record and the callback returns (0x9ca -> 0x686).
 * Pilot may also StrDelete the stream (Get result 7 -> 0x686), which ends the transaction with failure.
Unclear: meaning of the 'hasData' word (it gates DdeAddData; value semantic unverified), why status is initialised to 0xFF (error until a type-1 record arrives), what Pilot does with the ack; DDEML ordinals above are not verified against a reference.

## 7. GDIPRT.EXE  (MFC "GVWin: LP Windows Printing" app) -- INCOMPLETE
Only structure could be established; the stream/command code is not recognisable in the listing (MFC 16-bit code, STREAM calls are linked through relocations that the listing does not annotate: no `STREAM` call sites appear, unlike the other programs).
Facts: MFC classes CMainFrame / CGdiprtDoc / CGdiprtView; STREAM imports are only STRAPPREGISTER, STRACCEPT, STRGET, STRDELETE, STRAPPUNREGISTER, STRENDACCEPT (import-name table in segment 4) -- **no StrPut and no StrCreate**, so GDIPRT is a pure sink: it accepts a stream from Pilot and only reads (print data), never replies. Server id: NOT determined (unknown; accepted id is passed to StrAccept at an unannotated call).
Files/INI: "gdiprt.fnt", "gdiprt.tbl" (font/character translation tables, in the install directory, default "c:\gvwin" from [GVWIN] Path in gvwin.ini), debug file "gdiprt.dbg" with key "DebugLevel" (section "GDIPrint"/"Debug"); window title "GVWin: LP Windows Printing"; "User cancel the Print Setup." message.
Debug format strings in the code segment show what the Pilot print stream carries: command code of first record ("1st cmdCode=[%d]"), SmplBlk (sample black/white block bitmap: min/max scale and fraction, word count; "CrtBmp(B/W)"), SmplClr (colour sample, ClrRGB[r,g,b], Gray[n]), XfrBmp (transfer bitmap: minSF/maxSF scale factors, width/height), BltBmp (stretch blit with scale [x,y], dst/src scale factors, src w/h), FrBmp (free bitmap), PutCh0/1/2 (draw character at XY with char code, font set and "tmpNm"/convert table, using gdiprt.fnt/.tbl), DrwPgram(6 ints) (draw parallelogram), PtBox=(l,t,r,b) (set clipping/page box), StFnt (set font: name "%s_%s%c", size), GGet = read from stream ("++In GGet-(NO_CONNECT)" when the stream is not connected), "BkgdP'ing..rCnt" (background printing, record count), pre-/post-RestDC (RestoreDC).
Imports annotated in the listing: USER 85/196/185, GDI 33/38/103/104/351 (names not looked up; presumably printer-DC / StretchDIBits-type calls).
NOT documented: record layout, command codes, any reply; a proper analysis needs the MFC-aware code segments (the listing's code segments 1-3 contain mostly MFC library code).

## 8. PCFILACC.EXE  ("Guam File Server"; server id 1 accepted; multi-connection) -- request dispatch and reply formats; some handlers only roughly characterised

**Superseded:** this first pass got several commands wrong (cmd 5 is a listing, 6 deletes, 7 opens for reading, 0xa creates). The verified tables are in docs/hostsvc-audit.md.
Window class / name "Guam File Server" (DS:0x102). INI: GMESSAGE ord 8 reads key "Path" in section "GVWIN" (DS:0x19/0x1e; default "C:\GVWNT", DS:0x10) = base directory. Optional Win32s long-filename support: if loading **PCFILE.DLL** (DS:0x26) via LoadLibraryEx32W (KERNEL ord from import names) succeeds DS:[0x116] != 0 and the exported 32-bit functions are fetched with GetProcAddress32W and invoked with _CallProcEx32W (flag 0x8000.. as pushed): MyLZClose, MyLZOpen, MyLZSeek, MyFind, MyNext, MyLZRead, MyLZWrite, Mychdir, Mygetstats, MyremoveDir, MySetModTime, MyLClose, MyGetSize, MySupportLFN (DS:0x31..0xad). Without it (DS:[0x116]==0) the program uses 8.3 DOS calls: _dos_findfirst/_dos_findnext (0x7167/0x715c), LZEXPAND LZOpenFile/LZSeek/LZRead/LZClose (ords 2/4/5/6, as in INSTALAG so it also reads `.xx_` compressed files) and KERNEL OpenFile(74), _lwrite(86, presumably), etc. Names "c:\windows\win386.swp" appear in DS (0x174-0x19x), probably special-cased/hidden entries; unverified.
Accept 0x1890 (StrAccept at 0x18aa); connections in a list DS:[0x114]; server id 1 (StrEndAccept(1) at 0x1a99).
Per-connection record (LocalAlloc'd, > 0x13a6 bytes; offsets): +0x1e DOS find buffer (find_t), +0x2c.. 32-bit find data (LFN mode; +0x3c = 32-bit size, +0x40 long name), +0x144 time source for conversion, +0x156/+0x158 find handle, +0x162/+0x164 32-bit file handle (LFN mode), +0x16a 16-bit/LZ file handle, +0x166 file time to set at close, +0x278 dword total bytes of the current read/write, +0x27c dword transferred, +0x280 state (0 put done, 1/2/3 puts of file info/data, 4 reading, 5 idle), +0x282 byte "command in progress" (8 = multi-chunk read, 0xb = multi-chunk write), +0x283/+0x284 reply queue (head/count) with up to 8 queued status codes at +0x285, +0x28d next conn, +0x28f/+0x291 stream handle, +0x293 dword reply length, +0x297 put offset, +0x299 get count, +0x29b eor flag, **+0x29d record buffer (0x1000 bytes)**, +0x129d current directory string, +0x13a1/+0x13a3 DOS time/date words, +0x13a5 byte open mode (2 = opened for write).
Request read 0x1aa6: `StrGet(h, conn+0x29d+got, 0x1000-got, 2, &info)`; once end-of-record arrives 0x1bae dispatches on byte 0 of the record ([conn+0x282] if a multi-record command is in progress).
### Command byte (offset 0 of the request) and handler
(6/7 corrected from the handlers' LZOpenFile style words: GlobalView copies a PC file with 7, then 8, 0xd.)
| cmd | handler | what it does (confidence) |
|---|---|---|
| 1 | 0x2c7c | set **absolute** directory: record {1, word len @1, path @3}; path must contain a drive ("X:..."), else status/error 0x22; drive letter uppercased, 'A'-'Z' else 0x13; drive validity test (0x6dfc) -> 0x13; chdir via Mychdir/DOS -> 0x14 on failure; stores it in conn+0x129d; queues status 0x25 (reply byte 1) if the result ends with '\' |
| 2 | 0x2e98 | change to a **relative** subdirectory (error 0x21 if a drive letter is present); combined with the connection's directory by 0x29d2; errors 0x23 (bad drive), 0x14 |
| 3 | 0x3096 | go to the **parent** directory (error 0x1c if already at a root ending in '\'); errors 0x23, 0xb, 0x14 |
| 4 | 0x328e | **enumerate directory**: request {4, word len, pattern (default `*.*`, DS:0x16b)}; attribute mask 0x31 (read-only|dir|archive); sends one **entry record** (type 4) per match (0x2242) then the final {0}; uses MyFind/MyNext or _dos_findfirst/_findnext |
| 5 | 0x4974 | single file/dir **info** lookup (find first only) -> one entry record built by 0x24ce, then {0} |
| 6 | 0x4c2a | **delete** a file: request is an *entry record* {6, dword @1, dword time @5, dword size @9, byte attr @0xd, byte nameLen @0xe, name @0xf}; LZOpenFile(name, OF_DELETE\|OF_SHARE_EXCLUSIVE 0x210) (or the PCFILE.DLL equivalent); errors 0x16 (not found), 0xb (access), 0x23 |
| 7 | 0x50f2 | open an existing file for **read** (same entry-record request): LZOpenFile(name, OF_READ 0), so SZDD-compressed files are read expanded; conn+0x278 = LZSeek(h, 0, 2) = expanded size (0x2af6); errors 0x11 (file already open), 0x13, 0x16 (not found), 0x1d |
| 8 | 0x5502 | **read data** from the open file: no open file -> 0x12; first reply record {5, dword total=conn+0x278, data...} sent in chunks of up to 0x1000-5/0x1000 bytes with eor only on the last chunk; read error 0x10, premature EOF 0x17 |
| 9 | 0x577e | **info of the open file**: entry record {4, 0, 0, size, attr 0, nameLen, name} (type 4) then {0} |
| 0xa | 0x5980 | open/create file for write with replace logic: OpenFile(path, OF_CREATE|OF_WRITE 0x1001); compares existing size/time (long compares 0x9414/0x9422); errors 0x11, 0x13, 0x1d, 0xb, 0xa, 0xe, 0x23; may reply status 2 (queue code 0x26) — probably "file exists/unchanged"; **uncertain** |
| 0xb | 0x5fe0 | **write data**: record {0xb, dword count(?) @1, data @5} ; written with _lwrite (KERNEL 86) / MyLZWrite; multi-chunk via conn+0x282=0xb until eor; short write -> 0xf; no open file -> 0x12; success final {0} |
| 0xc | 0x617a | no-op, replies {0} (ping) |
| 0xd | 0x61a2 | **close** open file: if opened for write (+0x13a5 == 2) set modification time from conn+0x166 (MySetModTime / 0x71da), then MyLClose/LZClose; reply {0}; no open file -> 0x12 |
| 0xff | 0x6376 | reply {0}, then close this connection (0x1d0c: StrDelete, free) |
| other | 0x1c8c | ignored (no reply, connection kept) |

GVWin 2.3's Japanese `FIL.EXE` keeps this command family and adds three commands (2.3 offsets):
| cmd | handler | action |
|---|---|---|
| 0xe | 0x3ec2 | release the temporary drive alias assigned to a `\\` path (0x193a clears conn+0x15d6/0x15d7), then {0} |
| 0x64 | 0x3ef2 | reply {0x64, dword freeBytes} for the drive containing the current directory; inaccessible/zero is not an error |
| 0x65 | 0x3fce | request byte 1 is a GetDriveType mask (bit0 fixed/type 3, bit1 remote/type 4, bit2 removable/type 2); reply is a type-5 data record {5, dword count, ASCII drive letters}, then {0} |

### Reply records (PC -> Pilot) — queued: every handler pushes codes with 0x1f74 into an 8-slot queue; 0x1fbc sends them one by one as separate records, terminated by 0x27 (final status 0). Codes 1..0x24 are errors (0x2110), 0x25/0x26/0x27 are 1-byte statuses (0x21d4).
* status record: 1 byte: code 0x25 -> {1}, 0x26 -> {2}, 0x27 (or anything else) -> {0}. Every command ends with {0} unless it errored (an error record is followed by the final {0} too, since 0x27 is queued unconditionally).
* error record: {0xff, word code, word msgLen, text} (text = GMESSAGE ord 1 with id = 0x14 + code, i.e. ids 0x15..0x38 for codes 1..0x24; see DS:0xba table), length 5 + msgLen. (same format as INSTALAG).
* entry record (type 4), length 15+nameLen: byte 4 | dword @1 (zero or the file's 32-bit field conn+0x15a) | dword @5 = file time | dword @9 = size | byte @0xd = attribute byte (converted by 0x2840/0x289e from DOS attribs) | byte @0xe = name length | name bytes @0xf (long name in LFN mode, else DOS name).
  Time: DOS date/time of the find buffer converted via mktime-like 0x699a, then **+0xFE1D7B00 (i.e. -366 days)** added (same constant as INSTALAG; 0xFFFFFFFF -> 0) — epoch unknown/guess as in INSTALAG.
* data record (cmd 8): {5, dword total, bytes...}.
Unclear / not examined: exact request layout of cmds 5, 6, 7, 0xa beyond the entry-record shape, attribute-byte bit assignments, the semantics of the queued status 1/2, whether 'dword @1' of the entry is a creation time, and what Pilot does with partial chunks; hence this table is a map for further work rather than a spec.
