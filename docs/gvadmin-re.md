# GV Admin (GVWADMIN.EXE) and its helpers — reverse engineering notes

Scope: the "GV Admin" program of GlobalView for Windows and everything it drives:
GVWADMIN.EXE 2.1 (16-bit NE), GVEXTRA2.DLL (script runner and TTY feeder), TTD.DLL (TTY
relay), BOOTSTR.EXE (boot stream server), and the GVWMAIN command-line options it uses.
INSTALAG.EXE (install agent, stream server 0x6f) is already in docs/hostsvc-protocols.md §5.

Conventions: `seg1:0xNNNN` is a code offset in segment 1 of the named 16-bit module and
`DS:0xNNNN` an offset in its data segment (segment 2). GVWMAIN addresses are in the 32-bit MQ
image that /home/user/re/gvdis.py loads by default (the 2.2 GVWMAIN.EX_). NATIVINS function
bodies are from the 2.2 NATIVINS image that /home/user/re/nvdis.py loads. "GM 0xNN" is the
GMESSAGE.DLL string with that ID (LoadGuamMessageString, GMESSAGE ord 1). **(unverified)** marks
inferences that were not traced to the end.

GMESSAGE exports used below: 1 LoadGuamMessageString(id, buf, len), 6 GetGVWinDirectory()
(WIN.INI `[GVWin] path`, default `c:\GVWIN`, always ends in `\`), 8 GetGVWinProfileString
(GVWIN.INI), 9 WriteGVWinProfileString, 10 UserDisplayWinExecError.

Port status: `gvwin --admin` (src/frontend/adminui.rs, src/hostsvc/admin.rs) offers the
options of GVWADMIN's main dialog. Extended Language Printing on/off is verified end to end (the
Installer ran the script; switch `f` set and cleared in the User volume's boot switches). The
Error Recovery deletions and File Check end with the Installer rebooting into another volume
(File Check boots the Scavenger), which the port does not do yet. Reserved Disk Administration
is not needed: the disk is created at the largest size GVWMAIN can address.

---------------------------------------------------------------------------------------------

## 1. BOOTSTR.EXE — boot stream server (server 110 = 0x6e)

BOOTSTR is the generic host-service stream skeleton (the same one as the other host services)
plus three small application routines. It is a pure sequential file pump. There are **no
request records**: the germ connects and reads. BOOTSTR never calls StrGet in this flow. Its
read path (seg1:0x836) exists in the skeleton, but no connection is ever put in the "get"
state.

### Data segment
| DS | value | meaning |
|---|---|---|
| 0x10 | 0x006e | server ID passed to StrAccept / StrEndAccept |
| 0x12 | 0 | multi-connection flag (0 = accept only while no connection exists) |
| 0x14 | 0 | "create own window" flag: 0, so no window class is registered and no window is created; hwnd DS:[0x32] stays 0 |
| 0x16 | "BOOTSTR" | class name (unused because DS:[0x14] = 0) |
| 0x1e | | LZ file handle |
| 0x20 | "/f=" | command-line option |
| 0x24 | "NSInstlr.dat" | file name appended to the GVWin directory |
| 0x38 | 0 | near pointer to the StrAppRegister message-range table (DS:0 = {0,0,…}) |
| 0x3a | | connection list head (LocalAlloc'd 0x18-byte records) |
| 0x432 | | 0x800-byte transfer buffer |
| 0x328 | | file name buffer (0x81 bytes) |

### Start-up (WinMain seg1:0x2f2)
1. If hPrevInstance != 0, return 0 (only one instance runs).
2. Open the file (seg1:0x3c):
   * `strstr(lpCmdLine, "/f=")`. If found, the name after it (up to white space, at most
     0x81 characters) is tried with `LZOpenFile(name, &of, OF_READ)` (LZEXPAND ord 2).
   * Otherwise, or if that fails: GM 0x191 = `NSInstlr.dat` through LZOpenFile, which uses
     the standard OpenFile search: current directory, Windows, System, the directory of
     the .EXE, PATH.
   * Otherwise `GetGVWinDirectory() + "NSInstlr.dat"`.
   * If all three fail, WinMain returns 0 and the program exits with no message.
   Because LZOpenFile is used, an SZDD-compressed file would be expanded on the fly. The shipped
   NSINSTLR.DAT (635392 bytes = 1241 pages) is not compressed (no `SZDD` magic).
3. `StrAppRegister(DS:[0x38] -> {0,0,…}, hwnd 0, GetCurrentTask())`. A non-1 result makes
   WinMain return -1.
4. Message loop (seg1:0x460): GetMessage / TranslateMessage. Messages are dispatched by calling
   the window procedure seg1:0x4d4 directly (hwnd is 0, so this is a task queue). Task messages
   with hwnd 0 and a number in 0x28B8..0x2CB7 get 0x28B8 subtracted first. This is the
   window-message forwarding range of the skeleton; BOOTSTR does not use it.

### Message handling (seg1:0x4d4)
| msg | action |
|---|---|
| 0x2855 (station up), 0x2859 (connection request) | seg1:0x5c4 accept |
| 0x2856 / 0x2857 (station state, down) | seg1:0xbf4(wParam): terminate |
| 0x2858 (stream event, lParam = handle) | seg1:0x6f6: find the connection; state 1 → retry the pending StrPut (seg1:0xa30); state 0 → StrGet (never happens) |
| WM_DESTROY of the own window | terminate (no window here) |

Accept (seg1:0x5c4): when DS:[0x10] != 0 and (msg == 0x2855, or the multi flag is set, or no
connection exists yet), call `StrAccept(110, &handle)`. On result 1, LocalAlloc a 0x18-byte
connection record {next, state=2, handle (dword), buf ptr, count, pos, eor, callback,
extra}, link it, and immediately call the start routine seg1:0x1a8.

### Transfer (app routines)
* seg1:0x1a8 (start) and seg1:0x230 (put-complete callback) are the same loop body:
  `n = LZRead(hFile, DS:0x432, 0x800)` (LZEXPAND ord 5), then
  * n == 0x800: `put(conn, buf, n, endOfRecord=0, callback=0x230)`
  * n != 0x800: `put(conn, buf, n, endOfRecord=1, callback=0x2b2)`
  The file goes out as **one stream record** of raw bytes in 2048-byte StrPut calls. The last
  call is the short one (it is 0 bytes when the file length is a multiple of 2048) and carries
  end-of-record. No SST is set, no header is added, and there are no offsets or lengths. The
  bytes are passed unchanged; the agent's byte-order convention applies (docs/stream-re.md).
* put (seg1:0xb44 → seg1:0xa30): `StrPut(handle, buf + pos, count - pos, eor, &written)`.
  * result 1: state 2, call the callback.
  * result 8 (would block): pos += written; wait for 0x2858, then retry the remainder.
  * result 7 (not connected): seg1:0x780 removes the connection (LZClose of the file,
    StrDelete, LocalFree). BOOTSTR does not exit in that case.

  Result 1 is taken to mean *all* bytes were accepted; `written` is not checked. The port's
  StrPut must therefore return 8, not 1, for a partial copy.
* seg1:0x2b2 (last put completed) → seg1:0xbf4(0).

### Exit (seg1:0xbf4, once)
StrDelete every connection (seg1:0x7fa → 0x780, which also LZCloses the file),
`StrEndAccept(110)`, DestroyWindow if a window exists, `StrAppUnregister(hwnd, task)`,
`PostQuitMessage(code)`. BOOTSTR therefore exits right after the final StrPut returns 1, that is
once the data has been copied into the Mesa read buffer. The port must still deliver
already-copied data to the germ after the PC side has deleted the stream. It also exits on
0x2856/0x2857.

GMESSAGE strings used: only 0x191 (`NSInstlr.dat`) and GetGVWinDirectory.

---------------------------------------------------------------------------------------------

## 2. GVEXTRA2.DLL — script runner (TTY feeder)

Exports: 1 GV2START 0x7c, 2 GV2STARTAPP 0x586, 3 GV2WAIT 0x62a, 4 GV2END 0x720,
5 GV2OPENSCRIPT 0x48c, 6 GV2CLOSESCRIPT 0x6e6, 7 GV2STARTADMIN 0x28c, 9 SUBWNDPROC 0x1576,
11 WNDPROC 0xe78.

### State (DS)
| DS | meaning |
|---|---|
| 0x10 | status dialog hwnd (template `STATUS_DLG`: 101 Cancel button, 103 status text, 102 progress frame) |
| 0x12 | parent hwnd (subclassed) |
| 0x14 / 0x16 / 0x18 | blue brush RGB(0,0,255) (CreateSolidBrush 0xff0000) / white brush / black pen |
| 0x1a | error / abort mode |
| 0x1c | "data command pending" (see `fetch`, below) |
| 0x1e | TTY agent up (set by 0x2855, cleared by 0x2857) |
| 0x20 | GV2END called |
| 0x22 | end of script reached |
| 0x24 | 1 until ESC (0x1b) is received from Mesa |
| 0x26 | first line not yet sent (set by GV2OPENSCRIPT) |
| 0x28:0x2a | bytes of script consumed; 0xac:0xae = total size (+2) |
| 0x2c | admin mode (GV2STARTADMIN) |
| 0x2e | length of the current line buffer |
| 0x30 | index of the next character to send / error-text length |
| 0x32 | line number (non-comment and comment lines both count) |
| 0x34 | percent complete |
| 0x36:0x38 | parent's original window procedure |
| 0x3a | timer window (GV2START only) |
| 0x4e0 | script path; later the file name captured from a data command (lower-cased) |
| 0x962 | current line buffer (0x100) |
| 0xa62 | error text (0x100) |
| 0x960 | FILE* of the script |

### GV2STARTADMIN(hwndParent) seg1:0x28c
* `0x962 = GM 0x1d3 "Initialization Error"`; `[0x2e] = strlen` of it. If the TTY drops before
  any line is read, the error text is "Initialization Error".
* RegisterClass "StatusDlg" (WNDPROC 0xe78, DLGWINDOWEXTRA). `[0x2c] = 1`. The modeless status
  dialog is `CreateDialog(hInst, "STATUS_DLG", hwndParent)`, with title "GVWin Administration"
  (DS:0x66, via wsprintf), button 101 = GM 0x1c4 "Cancel", and status 103 = GM 0x1c5
  "Initializing...".
* Creates the brushes and pen. `SetWindowLong(hwndParent, GWL_WNDPROC, SUBWNDPROC)`.
* `TTDREGISTERAPP(statusDlg)`; a result of 0 makes the function return 2.
* `[0x20]=0, [0x22]=0, [0x24]=1, [0x1a]=0`; return 0.
* GV2START (the "GVWin Part 2 Installation" variant) is the same, with title GM 0x1c2, no admin
  flag, and `SetTimer(dlg, 0x26ad, 5000)`. On WM_TIMER it alternates status 103 between two
  Shift-JIS strings at DS:0xb0 / DS:0xca. GV Admin does not use it.

### GV2OPENSCRIPT(lpPath) seg1:0x48c
Resets all counters (`[0x26] = 1`, everything else 0) and paints progress 0. Copies the path
to DS:0x4e0 and calls `fopen(path, "r")`. If that fails and `path[1] != ':'`, it retries with
`GetGVWinDirectory() + path`. Returns 0 on success, 2 on failure.

### GV2STARTAPP(lpCmdLine, nCmdShow) seg1:0x586
If `cmd[1] != ':'` the GVWin directory is prefixed. Then `WinExec(cmd, nCmdShow)`. A result
below 32 calls `UserDisplayWinExecError(1, rc, cmd)` (GMESSAGE ord 10) and returns 2.
Otherwise it returns 0.

### GV2WAIT(lpBuf) seg1:0x62a — one wait cycle
1. seg1:0x822 (feed). Pseudocode:
   ```
   if !end_of_script: read_next_line()          // seg1:0x8ae
   if error_mode:                               // [0x1a] (e.g. empty script)
       TTDMOREDATAISAVAILABLE(0); report_error() // posts WM_QUIT(2)
   elif !end_of_script && !data_pending:
       if percent == 0: status 103 := GM 0x1c6 "Please wait..."
       TTDMOREDATAISAVAILABLE(1)
   ```
2. `while GetMessage(&msg, 0, 0, 0): DispatchMessage(&msg)` (no TranslateMessage). The loop
   pumps every window of the calling task, so GV Admin's own dialogs keep running.
3. `rc = msg.wParam` of WM_QUIT. rc 1 → copy DS:0x4e0 (≤ 0x80 bytes, the captured file name)
   into lpBuf. rc 2 → copy DS:0xa62 (≤ 0x100 bytes, the error text). KillTimer of the GV2START
   timer. Return rc.

WM_QUIT is produced by seg1:0x12d0: `PostMessage(statusDlg, WM_QUIT, rc, 0)`.
**Return codes:** 0 = script finished successfully, 1 = a data command (`data`/`rename`/
`DECODERENAME`/`fetch`) is about to be sent (call GV2WAIT again), 2 = error or user abort.
There is **no timeout** in admin mode; GV2WAIT blocks until one of the events below.

### Reading a script line (seg1:0x8ae)
* If `[0x1c]` (a data command is pending): clear it and return. The already-parsed line stays
  in the buffer with index 0, and step 1 above now announces it.
* If the FILE's EOF flag is set: `[0x22] = 1`, percent = 100, return.
* First call (`[0x26]`): total = file size (fseek/ftell). If size == 0: `[0x2e] = 0`,
  `[0x1a] = 1` (error) and return. Loads the data-command keywords GM 0x1af `"data "`,
  0x1b0 `"rename "`, 0x1b2 `"DECODERENAME "` and 0x1b1 `"fetch "`.
* percent = consumed × 100 / total.
* Loop:
  * Line reader seg1:0x1660 = fgets(buf, 0x100, f). CR, LF and CR LF all end a line and are
    stored as a single `'\n'`. A final line without a terminator is returned without `'\n'`.
  * While `[0x26]` is set, the buffer is first set to `" \x03"` (space, Ctrl-C; DS:0x89) and the
    line is read *after* it. Total += 2 to compensate.
  * End of file → `[0x22] = 1`, percent 100, return.
  * `[0x32]++`; `[0x2e] = strlen(0x962)` (the prefix included); consumed += that.
  * Lines whose text (after the prefix) starts with `--` or `COMMENT` (case-insensitive
    `_strnicmp`, seg1:0x2d4c) are skipped. Empty lines are **not** skipped; they are sent as a
    bare CR. The scripts rely on this ("Must have one blank line after Boot User").
  * `[0x26] = 0` after the first non-comment line. Only the first real command line therefore
    carries the `" ^C"` prefix.
* Data commands (case-insensitive prefixes) set `[0x1c] = 1` and copy one white-space-delimited
  token, lower-cased, into DS:0x4e0:
  | prefix | token captured |
  |---|---|
  | `data ` | 2nd word after the keyword |
  | `rename ` | 3rd word |
  | `DECODERENAME ` | 4th word |
  | `fetch ` | 2nd word (e.g. `Fetch Scavenger ScavGuam.boo` → `scavguam.boo`) |
  Any other line: `[0x1c] = 0`.
* `[0x30] = 0` (start sending at the beginning of the buffer).

### Feeding characters: TTD 0x285d with wParam = 1 (seg1:0x1254)
lParam points at TTD's 3-byte record {byte char; word more} (TTD DS:0x170). If
`[0x30] < [0x2e]`: `char = buf[[0x30]]`, with `'\n'` sent as **CR (0x0d)**; `[0x30]++`; and
`more = ([0x30] < [0x2e]) ? 1 : 0`. Otherwise `more = 0` and the char byte is left unchanged.
Each line therefore goes out as its characters followed by CR. The last character, the CR,
goes with `more = 0`. TTD then clears its own data-available flag, so further Mesa reads get
char 0 with more 0 until GVEXTRA2 calls TTDMOREDATAISAVAILABLE(1) again.

### Characters from Mesa: TTD 0x285d with wParam = 0, lParam = char (seg1:0x10c4)
| char | action |
|---|---|
| 0x00 NUL | Error mode: append `'\n'` to the error text. Otherwise, if the current line has **not** been fully sent (`[0x30] != [0x2e]`), enter error mode: TTDMOREDATAISAVAILABLE(0) and report the error. Otherwise feed the next line (seg1:0x822). NUL is the installer's "line taken, ready for the next" signal. |
| 0x07 BEL | Error: `[0x1a] = 1`, TTDMOREDATAISAVAILABLE(0), report the error (the text is the current script line). |
| 0x17 ^W | Error mode: terminate the collected text and report the error. Otherwise repaint progress; if `[0x1c]` → WM_QUIT(1); else if end of script → WM_QUIT(0). |
| 0x1a ^Z | If percent == 0: status 103 := GM 0x1c7 "GVWin TTY connection established." |
| 0x1b ESC | `[0x24] = 0`, progress 100, TTDMOREDATAISAVAILABLE(0), WM_QUIT(0). Success, even in error mode. |
| any other | First such character: enter error mode (`[0x1a] = 1`, TTDMOREDATAISAVAILABLE(0), `[0x30] = 0`). Append the character to the error text (≤ 0xfe characters). |

So output text is **not displayed**: in admin mode the installer is expected to be silent, and
any printable output is collected as an error message.

report_error (seg1:0x1304) does:
1. `wsprintf(0xa62, GM 0x1d2 "Error on line: %u\n", [0x32])`
2. `strncat(0xa62, 0x962, [0x2e])` — the collected text or the current line
3. WM_QUIT(2)

The relative order in which NSINSTLR emits NUL and ^W after a command was not traced on the
Mesa side **(unverified)**. Reproducing this state machine exactly makes the order irrelevant
to the port.

### Other status-window events (WNDPROC seg1:0xe78)
* 0x2855: `[0x1e] = 1`.
* 0x2857 (TTY down): `[0x1e] = 0`. If GV2END was not called and no ESC was received:
  `[0x1a] = 1` and report the error (GV2WAIT returns 2).
* Cancel (WM_COMMAND 101), Escape key (WM_KEYDOWN / WM_SYSKEYDOWN VK_ESCAPE), and WM_CLOSE
  while not ended all show the abort box:
  * Admin mode (seg1:0x1502): `MessageBox(0, DS:0xe6, DS:0x112 "GVWin Administration",
    0x2131)`. DS:0xe6 is a **Shift-JIS Japanese** text ("GV Win アドミニストレーションを中断します。"),
    even in the US build.
  * Otherwise (seg1:0x1492): GM 0x1c8 / caption GM 0x1d1 "User Abort".
  * IDOK → TTDMOREDATAISAVAILABLE(0), WM_QUIT(2). The error buffer then holds whatever it held
    before.
* WM_PAINT: progress repaint, then DefDlgProc.
* WM_ACTIVATE: `SendMessage(parent, WM_NCACTIVATE, wParam, 0)`.
* Progress (seg1:0x1360): static 103 := `wsprintf(GM 0x1c3 "%u%% Complete.", pct)`. The bar is
  the dialog-unit rectangle (12,34)-(12+151·pct/100, 46), filled blue. When pct is 0 the full
  rectangle (12..163) is filled white.

SUBWNDPROC (seg1:0x1576, on the parent):
* WM_KEYDOWN / WM_SYSKEYDOWN are re-posted to the status dialog and swallowed.
* WM_KEYUP / WM_SYSKEYUP are swallowed.
* WM_ACTIVATE also sends WM_NCACTIVATE to the status dialog.
* Everything else goes to CallWindowProc(old).

### GV2END seg1:0x720 and GV2CLOSESCRIPT seg1:0x6e6
GV2END sets `[0x20] = 1`. If the TTY is up and no ESC was received, it sends
`FindWindow(GM 0x83 "GlobalView", GM 0x84 "GlobalView")` → `PostMessage(hwnd, 0x285a, 0, 0)`.
GVWMAIN handles 0x285a at 0xe454 by setting byte 0x27768 = 1, the stop flag polled by its
host-event routine 0xd440 (exact effect **unverified**, probably "terminate"). GV2END then
calls TTDUNREGISTERAPP, DestroyWindow, UnregisterClass("StatusDlg") and deletes the GDI
objects. GV2CLOSESCRIPT closes the FILE. **GVWADMIN 2.1 imports neither** (only ordinals 2, 3,
5, 7): the status window lives until GV Admin exits, and GVWMAIN is not told to stop.

### TTD.DLL behaviour as used here (confirmed)
* TTDREGISTERAPP(hwnd) seg1:0x240: stores the app window. If the TTY callbacks are already
  registered, it sends 0x2855 at once. Returns 1, or 0 on failure.
* TTDREGISTERCBFORTTY(cbRecv, cbMore) seg1:0x7c is called by GVWMAIN.
  * Both callbacks non-null: TTY up, `SendMessage(app, 0x2855)`, then `cbMore(dataAvail)`.
  * Both null: TTY down, `SendMessage(app, 0x2857)`.
* TTDMESATRANSMIT(c) seg1:0x202 → `SendMessage(app, 0x285d, 0, (long)(signed char)c)`.
* TTDMESARECEIVE seg1:0x170 (Mesa wants a character):
  ```
  if dataAvail && app:
      SendMessage(app, 0x285d, 1, &rec)        // rec = {char, more}
      if dataAvail: dataAvail = rec.more       // still set after the call
      else:         rec.more = 0               // app cleared it during the call
  else:
      rec.char = 0; dataAvail = 0
  cbRecv(dataAvail, rec.char)                  // GVWMAIN 0xc0bd stores char + more
  ```
* TTDMOREDATAISAVAILABLE(f) seg1:0x2d8: `dataAvail = f; cbMore(f)` (when GVWMAIN is
  registered).

---------------------------------------------------------------------------------------------

## 3. GVWADMIN.EXE 2.1

### Process start and main dialog (dialog 200, GVADMINMAINPROC seg1:0x2d6)
WinMain (seg1:0x10) creates a hidden main window (class at DS:0x1272) and runs DialogBox 200.
The main window's WM_DESTROY posts the quit message. Every terminal path below ends with
`EndDialog`s plus `SendMessage(GetFocus(), WM_DESTROY, …)`, which closes the whole program.

WM_INITDIALOG:
1. Centre the dialog (seg1:0x33ca).
2. If a task whose module file name is `gvwmain.exe` is running (seg1:0x3ee0: TOOLHELP
   TaskFirst/TaskNext + GetModuleFileName, `lstrcmpi` of the base name), post 0x176.
   0x176 shows `MessageBox(GM 0x32 "Access Denied to System File. You must EXIT GlobalView…",
   GM 0x22f "GV Administration", MB_ICONHAND)` and exits the program.
3. If `<WIN.INI [GVWin] path>\OUTLOAD` exists (seg1:0x3fbc, `_lopen`), post 0x177.
   0x177 shows GM 0x244 "Please do not logoff GVWin with the Quick Restart option…" and exits.
4. **Rewrite GVADMIN.INI defaults**: with `ini = <WIN.INI [GVWin] path> + "\" + GM 0x238
   "GVADMIN.INI"`, WritePrivateProfileString:
   * `[DelWorkSpace] WorkSpace=delallsw.nss`
   * `[DelBasicApp] BasicApplication=delbasic.nss`
   * `[DelUserDefinedApp] UserDefined=delbylst.nss`
   * `[FileCheck] RunFileCheck=filechk.nss`
   * `[EXTENDED_LANG_EN] EXTENDENABLE=elprton.nss`
   * `[EXTENDED_LANG_DS] EXTENDDISABLE=elprtoff.nss`

   User edits of these keys are therefore overwritten on every start.

Radio buttons: 206 GV Installer, 207 Error Recovery, 404 Extended Language, 209 Boot Switches,
210 Reserved Disk.

"Continue" (211) checks the buttons in the order 206, 207, 404, 209, 210. Before opening each
sub-dialog it repeats the gvwmain.exe check (post 0x176 if it is running).
* 206 → dialog 100
* 207 → dialog 300
* 404 → dialog 600
* 209 → dialog 500
* 210 → dialog 1100
* none → GM 0x22d "ERROR: Option not selected."

### The script runner (seg1:0x3434, argument: script path)
```
dir = GetProfileString("GVWIN", "Path", "<none>")              // WIN.INI
GV2STARTADMIN(GetFocus())          // the calling sub-dialog becomes the parent
GV2OPENSCRIPT(script)
GV2STARTAPP(dir + "\BOOTSTR.EXE", 6)                  // SW_MINIMIZE
GV2STARTAPP(dir + "\INSTALAG.EXE /p=" + dir, 6)
GV2STARTAPP(dir + "\GVWMAIN.EXE " + DS:0x1626, 5)     // SW_SHOW
DS:[0x50] = 1
do rc = GV2WAIT(buf) while rc != 0 && rc != 2
return rc                                             // the error text in buf is discarded
```
The results of the GV2START* / GV2OPENSCRIPT calls are ignored. All callers set
`DS:0x1626 = GM 0xaf "/l=" + GM 0xc6 "stream"`, so GVWMAIN boots the NS Installer
(NSINSTLR.DAT) over the boot stream. A one-shot guard DS:[0x3e] prevents a second run in the
same process.

### GV Installer (dialog 100, GVINSTALLERPROC seg1:0x954)
* Init: edit 105 := first character, upper-cased, of GVWIN.INI `[Floppy] BootDrive` (GM 0x9d /
  0x9e).
* Floppy radio (103) checked → focus the edit.
* OK, with `dir = WIN.INI [GVWin] path` (default "<none>"):
  | radio | action |
  |---|---|
  | 102 Currently Installed GVWin Directory | `GV2STARTAPP(dir\BOOTSTR.EXE, 6)`, `GV2STARTAPP(dir\INSTALAG.EXE /p=dir, 6)`, `WinExec(dir\GVWMAIN.EXE /l=stream /s=u, SW_SHOW)` |
  | 104 Xerox Network Server | `WinExec(dir\GVWMAIN.EXE /l=net, SW_SHOW)` |
  | 103 Floppy Drive | requires edit 105 non-empty; its text is **not used** (GVWMAIN takes the drive from GVWIN.INI [Floppy] BootDrive). `WinExec(dir\GVWMAIN.EXE /l=floppy, SW_SHOW)` |
  | none / empty floppy edit | GM 0x22d, caption GM 0x23b "GV Installer" |
* The dialog stays open after launching (OK does not call EndDialog); Cancel closes it.
* No script and no GVEXTRA2 status/TTY: GV Admin registers no TTD app in this path. The `u`
  boot switch is set in the request (see §4).

### Error Recovery (dialog 300 GVERRORRECOVERYPROC seg1:0xe96; 900 GVERRORRECCONFPROC seg1:0x1100; 1300 GVERRORRECCONF2PROC seg1:0x1428)
Radio buttons; the first checked one wins:
| radio | flag | confirmation | GVADMIN.INI key | default script |
|---|---|---|---|---|
| 302 Delete all GV workspace software and applications | DS:[0x44] | dialog 900 | `[DelWorkSpace] WorkSpace` | delallsw.nss |
| 303 Delete GV workspace software and basic applications | DS:[0x46] | dialog 900 | `[DelBasicApp] BasicApplication` | delbasic.nss |
| 304 Delete user-defined GV applications | DS:[0x48] | dialog 900 | `[DelUserDefinedApp] UserDefined` | delbylst.nss |
| 305 Install and run GV File Check | — | dialog 1300 | `[FileCheck] RunFileCheck` | filechk.nss |

None checked → GM 0x22d, caption GM 0x230.

On OK in 900 / 1300:
* `ini = dir\GVADMIN.INI` (GM 0x238).
* `name = GetPrivateProfileString(section, key, "<none>", ini)`.
* `script = dir + "\" + name`.
* `DS:0x1626 = "/l=stream"`; run the runner (seg1:0x3434).
* Close everything: EndDialog on the grand-parent, the parent and self, then WM_DESTROY.

The runner's result is not checked and no completion message is shown. Cancel in 900 clears
the three flags.

### Boot Switches (dialog 500, GVBOOTSWITCHESPROC seg1:0x16a6)
* Init: edit 519 := DS:0x284 `Oy{|}\346\347\350\377`. This is literal text; the backslash-
  octal escapes are decoded by GVWMAIN.
* Checkbox 505 toggled on → focus the edit.
* OK builds `DS:0x1626 = "/s="` (GM 0xb0), then appends:
  | checkbox | appended |
  |---|---|
  | 502 Disable Auto-Run On All Applications | `N` (DS:0x29a) |
  | 503 Network System With Remote Debugging | `d` (DS:0x29c) |
  | 504 Create New Basic Icons | `l` (DS:0x29e) |
  | 505 Other Switches checked | the edit text (if non-empty) |
  | 505 unchecked | the default `Oy{|}\346\347\350\377` (DS:0x2a0) |

  So the default switch set is always included unless 505 is checked and the edit changed.
  With none of 502..505 checked → GM 0x22d, caption GM 0x23c "Boot Switches".
* Then `WinExec(dir + "\gvwmain.exe " + "/l=" + "disk" + " " + DS:0x1626, SW_SHOW)`.
  Example: `C:\GVWIN\gvwmain.exe /l=disk /s=NdlOy{|}\346\347\350\377`.
* Exit GV Admin.
* No script and no stream: the switches only affect this boot, as the dialog's CAUTION text
  says.

### Extended Language Printing (dialog 600, GVEXTENDEDLANGUAGEPROC seg1:0x1b14)
* 601 Enable → `[EXTENDED_LANG_EN] EXTENDENABLE` (elprton.nss).
* 602 Disable → `[EXTENDED_LANG_DS] EXTENDDISABLE` (elprtoff.nss).
* None → GM 0x22d, caption GM 0x231 "Enhancements".
* Runs the script with `/l=stream`. If the runner returned 0 →
  `MessageBox(GM 0x23e "Task Complete.  You may now reboot GlobalView.", GM 0x22f)`.
* Exit GV Admin. This is the only caller that looks at the runner's result.

### Illustrator PRO2500..PRO7000
GVWADMIN 2.1 has **no** code, strings or dialog for the `[PRO2500]`…`[PRO7000]` sections:
* Its data segment contains no "PRO" keys; it never writes or reads them.
* GM 0x234 "WARNING: Pro Illustrator Performance Enhancement will be activated." exists in
  GMESSAGE but is not referenced.

The sections in GVADMIN.INI and the illenh*.nss scripts (installed by GVSETUP.INF; for example
`SUBTRACT User {|} Y` / `ADD User {| Y`, which sets the backing-store switches) are leftovers
of an older GV Admin.

### Reserved Disk Administration (dialog 1100 GVRESERVEDDISKPROC seg1:0x1ed2; progress dialog 800 proc seg1:0x29b8; result dialog 400 proc seg1:0x32d2)
NATIVINS is called through `Win386LibEntry`: seg1:0x42f4 does `LoadLibrary("NATIVINS.DLL")`
and GetProcAddress into DS:[0x34]. The call shape is `Win386LibEntry(args…, code)`. Thunks:
* 0x4384 = 1 MakeVolume
* 0x43cc = 2 InstallInit
* 0x43fc = 3 InstallFile
* 0x442c = 4 InstallEnd
* 0x448e = 6 FetchInit
* 0x4626 = 0xa FetchPagesFree
* 0x4454 = 0xe InstallCleanUp
* 0x454c = 0xf FetchAbort
* 0x464e = 0x10
* 0x468c = 0x11
* 0x4474 = 0x12

(4 thunks also exist for 7, 8, 9, 0xb, 0xc, 0xd.) The function list is in
docs/nativins-re.md. Codes 0x10..0x12 are the export functions:
* **0x10** (`0x663c` → 0x6748; arguments dir, oldDisk, out): opens the old volume and writes
  `<dir>\GVWBase.dat` (opened "wb"). It also sets up the chunk name template `GVyy0000.dat`.
  It returns the base-file path in `out`.
* **0x11** (`0x6448`; arguments oldDisk, out): writes the next chunk file of the old volume's
  contents and returns its path, or "" when done.
* **0x12** (`0x6630`): abort / clean-up of the export.

The chunk format matches what InstallFile consumes; its internals were not analysed
**(unverified)**.

**Init (WM_INITDIALOG):**
* `path = GVWIN.INI [Disk] DiskPath` (GM 0x124/0x125), copied to DS:0x12f2.
* free = free MB on the drive of `path[0]` (seg1:0x3694: _dos_getdiskfree, bytes/1024/1024,
  truncated) → DS:[0x12a6].
* size = MB of the disk file (seg1:0x3588: `_llseek(h, 0, 2)` / 2^20, rounded to nearest)
  → DS:[0x35e]. 0 → GM 0x260 "Unable to locate GVWin Reserved Disk File." and close.
* volFree = `FetchInit(path) == 0 ? FetchPagesFree() · 512 / 2^20 : 0` (seg1:0x3750; FetchInit
  is not closed afterwards).
* used = size − volFree → DS:[0x40]; it is later shifted left by 10 (KB) for the progress
  calculation.
* min = max(used + 2, 20); max = max(free − 8, 0).
* Statics:
  * 1108 = size
  * 1121 = free
  * 1122 = max
  * 1113 = min
  * 1104 (old location) and 1117 (new location) = the directory part of `path` ("X:\" kept
    for the root)
* `min > max` or `max == 0` → GM 0x23f (not enough space), MB_ICONASTERISK.

**Browse (1115):** GetOpenFileName with hook FILEOPENHOOKPROC (seg1:0x4082) and template 1116
(a directory chooser, title GM 0x2bd "Choose Directory"). The chosen directory goes to 1117,
and free/max are recomputed for its drive. A root path gets `"Junk"` (DS:0x323) appended
internally (dummy file name; not shown).

**OK:**
1. gvwmain.exe running → 0x176 (Access Denied) and exit.
2. Read min / max / new size (edit 1112, DS:[0x1726]) and the new directory (1117 →
   DS:0x13f2).
   * min > max → GM 0x23f.
   * size outside [min, max] → GM 0x240, select the edit and stay.
3. 32-bit disk access check. Only if the new directory is not a drive root
   (`DS:[0x13f5] != 0`, i.e. longer than "X:\"):
   * `GetPrivateProfileString("386Enh", "32BitDiskAccess", "", buf, "system.ini")`.
   * If it equals "on" (case-insensitive): MB_OKCANCEL GM 0x225.
     * Cancel → the new location is reset to `"X:\"` of the same drive; stay in the dialog.
     * OK → DS:[0x4a] = 1 (warning shown at the end).
4. The old directory (from 1104) goes to DS:0x12f2 and the new one to DS:0xe20. Hide and
   repaint, then EndDialog(1100) and its parent, then run dialog 800.

**Progress dialog 800 (seg1:0x29b8):** static 802 := GM 0x22e "Please wait..."; the bar is
static 801, filled blue by seg1:0x3800. Steps, driven by posted WM_COMMANDs 0x173 / 0x174 /
0x175 / IDOK:
1. `oldDisk = oldDir + "\" + GM 0x126 "GVWIN001.DSK"` (DS:[0x126e]). The file name is fixed,
   whatever DiskPath's own file name was.
   `newDir` = DS:0xe20 without a trailing "\".
   `tmpDisk = newDir + "\" + GM 0x243 "GVWINTMP.DSK"` (DS:[0x1048]).
   A malloc failure → error 6.
2. `rc = NATIVINS 0x10(newDir, oldDisk, base)`. The base file's size (0 → rc 0x66) gives
   done = size/1024 KB.
3. `rc = MakeVolume(tmpDisk, base, newSizeMB, 0, 1)`. Delete the base file.
4. `rc = InstallInit(tmpDisk)` (on failure: InstallCleanUp).
5. Loop 0x174:
   ```
   rc = NATIVINS 0x11(oldDisk, chunk)
   if rc == 0 and chunk == "":
       rc = InstallEnd(); progress 100%; post IDOK
   elif rc == 0:
       rc = InstallFile(chunk)
       done += chunkSize/1024; delete chunk; repaint; post 0x174
   else:
       NATIVINS 0x12; error
   ```
   InstallFile errors also call 0x12.
6. Error (0x175): `MessageBox(wsprintf(GM 0x241 "Error %d occurred creating the new reserved
   disk file. Your old one should still be intact. Delete the file %s and try again.", rc,
   tmpDisk))`, free everything, FreeLibrary, exit GV Admin.
7. IDOK (seg1:0x30ef): FreeLibrary(NATIVINS), then seg1:0x392e:
   * Find the first free `GVWIN001.NNN` (NNN = 000..999, zero-padded; fopen "r" probe) in the
     old directory and `rename(oldDisk, oldDir\GVWIN001.NNN)`.
   * `rename(tmpDisk, newDir\GVWIN001.DSK)`.
   * Error codes: no free number → 0x176; rename failure → 0x89. Either shows GM 0x242 and
     exits.
   * Then `WriteGVWinProfileString("Disk", "DiskPath", newDir\GVWIN001.DSK)`.
8. Result dialog 400:
   * 403 = new path
   * 406 = renamed old path
   * 402 = GM 0x223 "WARNING: Make sure that 32 Bit Disk Access is turned off before booting
     GVWin!" if DS:[0x4a], else GM 0x224 "You may exit GV Admin and reboot GVWin now."
   * OK → exit.

The OUTLOAD file is not touched here; it is only checked at GV Admin start (§3, main dialog
init). The error-code table at seg1:0x3d3e (`ERROR: …` strings DS:0x3f0..0x5bf for codes
1, 3, 6, 0xb, 0x19, 0x29, 0x65, 0x66, 0x89, otherwise "Error %d") has no direct `call`
anywhere in segment 1, so it is probably dead code.

---------------------------------------------------------------------------------------------

## 4. GVWMAIN command line

GVWIN.EXE (the launcher, 8 KB) passes its own command line through: when no "GlobalView"
window exists it runs `WinExec("GVWMain " + args)`; otherwise it restores or activates the
existing window.

GVWMAIN WinMain (0xd6c) calls the parser **0x2c7c(cmdline)** at 0xdf4. A result of 0 →
`GM 0xa4 "Invalid command line switch."` and exit. All option names are GMESSAGE strings,
searched with `strstr` anywhere in the line, lower-case form first, then upper-case:

| option | strings | effect |
|---|---|---|
| `/l=` `/L=` | GM 0xaf / 0xc8 | boot source. The value token runs until space, `'t'` (0x74, sic — a bug; `'\t'` was probably meant) or `/`. It is compared case-insensitively over the *token length* (`strnicmp`, 0xdbaf) with GM 0xb1 `disk` → mode 0, 0xb2 `floppy` → 1, 0xb3 `net` → 2, 0xc6 `stream` → 3; this sets `[0x274e8] = 1` and `[0x8afd4] = mode`. Because of the `'t'` stop, "stream" is matched as "s" and "net" as "ne"; prefixes like `/l=f` work, and an empty token matches `disk`. Unknown value → parser returns 0 (invalid). |
| `/s=` `/S=` | GM 0xb0 / 0xc9 | boot switches. If the character after `=` is not NUL/space/tab: `[0x274ea] = 1` and up to 0x401 characters (until space/tab/NUL) are copied to 0x8b012. |
| `/d=` `/D=` | GM 0xcc / 0xcd | debug flags: a single digit 1..3 → `[0x274e6]`. Used in 0xcd03 (the processor start). Bit 0 skips the call 0xef54 (handler installation); bit 1 calls 0x18a91 before and 0x18a93 after the run **(meaning unverified)**. |

* Empty command line → returns 1, no options.
* A non-empty line with none of the three options → returns 0 (invalid).
* Each option is searched in the *whole* string, so text after one option is still scanned
  for the others.

### Switch string decoding (0x2f34)
For each character of 0x8b012:
* `\` → the next 3 characters are taken as an **octal** number (strtol base 8);
* otherwise the character code is used.

A value v < 0xFF sets bit `15 − (v & 15)` of word `v >> 4` in the Boot.Request switch
array at 0x8afb4. That is word 14 of the 30-word request at 0x8af98: a 256-bit
`PACKED ARRAY CHAR OF BOOLEAN`, Mesa bit order. The bits are ORed into the request template;
none are cleared, and v = 0xFF (`\377`) is ignored.

### Boot request by mode (jump table at 0xd5c)
0x2f34 is applied after building each request when `[0x274ea]` is set.
| mode | code | request |
|---|---|---|
| no `/l=` | 0xeef | DialogBox "BootBox" (proc 0x2161; title GM 0x71 "Start GVWin", choices GM 0x74 "Boot GVWin from Rigid Disk" / 0x76 "Boot Installer from Floppy" / 0x78 "Boot Installer from Network") builds the request itself, applying `/s=` too. Cancel → exit. |
| 0 disk | 0x10c4 | only if no OutLoad snapshot was restored (`[0x2747c] == 0`): version 0x72e, action 2 (bootPhysicalVolume), device 0x40 (anyPilotDisk), ordinal 0 |
| 1 floppy | 0xf91 → 0x2794 | GVWIN.INI `[Floppy] BootDrive` (GM 0x9d/0x9e, default GM 0xb4 "a") must be A or B (else GM 0xa3); action 0 (inLoad), device type 0x11, ordinal = drive index; reads the boot floppy through BIOS int 13h |
| 2 net | 0xfbd | network check 0x2be4 (else GM 0xca); action 0, device 6 (ethernet), boot file 0x0000_aa00_0e60, net 0, host broadcast, socket 10 |
| 3 stream | 0x107c | action 0 (inLoad), device 4000 (stream: the boot stream agent, PC server 110 = BOOTSTR) |

In modes 1–3 a restored OutLoad snapshot is discarded (0x18c). Correction to
docs/gvwmain-re.md: mode 1 is the floppy boot, not ethernet; only mode 2 is ethernet.

### GV Admin command lines (summary)
| feature | GVWMAIN command line |
|---|---|
| scripts (Error Recovery, File Check, Extended Language) | `<dir>\GVWMAIN.EXE /l=stream` (+ BOOTSTR, INSTALAG `/p=<dir>`, GVEXTRA2 TTY feeding) |
| GV Installer, installed directory | `<dir>\GVWMAIN.EXE /l=stream /s=u` (+ BOOTSTR, INSTALAG; no TTY feeding) |
| GV Installer, network | `<dir>\GVWMAIN.EXE /l=net` |
| GV Installer, floppy | `<dir>\GVWMAIN.EXE /l=floppy` |
| Boot Switches | `<dir>\gvwmain.exe /l=disk /s=[N][d][l](edit text \| Oy{|}\346\347\350\377)` |

---------------------------------------------------------------------------------------------

## 5. Port checklist (behaviour that matters for faithful emulation)
* BOOTSTR: accept server 110 on station-up or connect, then stream the (LZ-expanded) file as
  one record of 2048-byte puts with end-of-record on the last (possibly empty) put, then exit.
  StrPut must return 8 on a partial copy.
* GVEXTRA2 line protocol:
  * comment (`--` / `COMMENT`) lines are skipped; blank lines are sent; `'\n'` goes out as CR;
    the first line is prefixed with `" \x03"`.
  * Mesa NUL = next line; ^W = checkpoint (finish / data command); ESC = success; BEL or any
    printable text = error.
  * Return codes 0 / 1 / 2 as in §2.
* GV Admin overwrites the GVADMIN.INI keys at start, refuses to run while gvwmain.exe is
  running or OUTLOAD exists, and passes boot switches only through `/s=` on a `/l=disk` boot.
