# Host-service audit (verified against the original programs)

Round 1 (command tables, data-loss findings) and round 2 (long-file-name mode, conversions, remaining specs). Fixes from both rounds are applied in src/hostsvc and crates/mesa/src/agents/stream.rs.

## Round 1: Host-service audit: GVWin 2.2 originals vs the Rust port

I only read files. Nothing in the repo was edited, and nothing under /home/user/media or /home/user/work was touched.

**What I checked against:**
* The listings in /home/user/re/svc.
* The PCFILACC listing stops at 0x63a5, before the C runtime. I disassembled the runtime helpers myself from the expanded binary in the scratchpad (scratchpad/xcd22/US/PCFILACC.EX_, which is already an MZ file). The scripts are in scratchpad/audit_tools.
* Helpers identified this way:
  * 0x6fba stat, 0x6da8 rmdir (int 21h AH=3Ah), 0x6d8b chdir (3Bh), 0x6dfc _chdrive, 0x6e38 getcwd.
  * 0x7167 / 0x715c _dos_findfirst / _dos_findnext, 0x71da _dos_setftime (AX=5701h).
  * 0x699a mktime: MSC 7, epoch 1899-12-31 local time, year range -1..0x7f4.
  * 0x68c6 localtime, 0x6836 strncmp, 0x6870 sprintf, 0x6c3a _splitpath, 0x6740 fopen, 0x9414 / 0x9422 fileno / filelength.
* GVWMAIN disk code: disassembled with gvdis from scratchpad/xcd22/US/GVWMAIN.EX_.

## 0. Your recent fix
The fix is correct. Dispatch 0x1bae (cmp chain at 0x1c92) maps:
* 1→0x2c7c, 2→0x2e98, 3→0x3096, 4→0x328e, 5→0x4974
* 6→0x4c2a: delete
* 7→0x50f2: open for read
* 8→0x5502, 9→0x577e
* 0xa→0x5980: create for write
* 0xb→0x5fe0, 0xc→0x617a, 0xd→0x61a2, 0xff→0x6376
* anything else → 0x1c8c (does nothing)

Evidence:
* **cmd 6:** LZOpenFile(path, ofs, 0x210) at 0x4fd2.
* **cmd 7:** LZOpenFile(path, ofs, 0) at 0x5447, then 0x2af6 = LZSeek(h,0,1) / LZSeek(h,0,2) / LZSeek back.
* **cmd 0xa:** OpenFile(path, ofs, 0x1001) (KERNEL ord 74) at 0x5eb0.

However, the new cmd 6 still lacks a safety check the original has (see A-1). The `docs/hostsvc-protocols.md` row for cmd 5 is also still wrong.

## 1. PCFILACC (server 1, multi-connection) vs src/hostsvc/pcfile.rs

### How the original reads requests and sends replies
**Reading (0x1aa6):**
* It calls StrGet(h, buf + got, 0x1000 - got, 2, &info) and dispatches 0x1bae on every chunk, not only at end of record.
* info bit 1 (end of record) is saved in conn+0x29b.
* Only cmd 0xb uses the chunking (multi-chunk writes).

**Replies (0x1f74 / 0x1fbc):**
* Handlers push codes into an 8-slot queue. 0x1fbc sends them one record each, then posts the next read.
* Codes 1..0x24 are error records: {0xff, word code, word len, text}. The text is GMESSAGE ord 1 with id = 0x14 + code (table at DS:0xba). Its length is strlen.
* Code 0x25 sends {1}, 0x26 sends {2}, and 0x27 or anything else sends {0}.
* Every handler queues 0x27 last. So an error is followed by {0}, and the port does the same.

**Initial state:** a new connection's record is zero-filled, so the current directory is "" until cmd 1. The port starts at C:\.

**Name joining (0x29d2):** this is how the original combines the current directory and a request name:
* A name with a drive (`X:...`) is used as is, with the drive uppercased.
* A name starting with `\` becomes current drive + name.
* Otherwise: current directory + `\` + name.

The port's `join()` always concatenates.

**Time format:**
* DOS date/time → tm → MSC 7 mktime, then + 0xFE1D7B00 (-366 days), giving seconds since 1901-01-01. -1 becomes 0.
* mktime uses the TZ setting; without TZ the MSC runtime assumes PST8PDT.
* The reverse conversion is 0x276e (Pilot time → localtime → DOS date/time).
* The port uses true UTC. Round trips are consistent, but times can differ by the timezone offset (cosmetic).

**Attribute byte (0x2840, LFN variant 0x289e):**
* DOS 0x20 → 0x20, 0x01 → 0x01, 0x10 → 0x08.
* Hidden, system and volume bits are dropped.
* The port always sets 0x20 on files (cosmetic).

**Entry record (0x2242 for cmd 4, 0x24ce for cmd 5):** {4, dword type-or-0, dword time, dword size, byte attr, byte nameLen, name}.

### Command table

| cmd | handler | original behaviour (verified) | port | verdict |
|---|---|---|---|---|
| 1 | 0x2c7c | {1,w n,path}. path[1]!=':' → 0x22. Drive not A–Z → 0x13. _chdrive fails → 0x13. chdir(path+2) fails → 0x14. cwd := getcwd() (path itself if getcwd fails). cwd ends '\' → {1}. Then {0}. | same codes. No getcwd normalisation. "C:" alone → root + {1} (original: chdir("") → 0x14). | minor |
| 2 | 0x2e98 | name[1]==':' → 0x21. path = 0x29d2(cwd,name). _chdrive fails → **0x23**. chdir fails → 0x14. cwd := getcwd (so ".." is normalised). Root → {1}. | trims '\' from the name, so "\X" is treated as relative. ".." stays in cwd (e.g. "C:\A\.."), which breaks cmd 3 and the {1} root flag. Unmapped drive → 0x13. | wrong behaviour (low) |
| 3 | 0x3096 | cwd ends '\' → 0x1c. Else chdir(cwd\..). _chdrive fails → 0x23. chdir fails → **0xb**. cwd := getcwd. Root → {1}. | same apart from error codes | minor |
| 4 | 0x328e | {4,w n,pattern}; empty → "*.*". Pattern is joined with 0x29d2 (may contain a path). findfirst/findnext with attr **0x31**: hidden and system files are excluded; "." and ".." are **not** filtered. Collects everything, then **sorts directories first, then strcmp by name** (0x458a). Per entry, 0x3f80 runs the GlobalView-header check described below this table. Unopenable file → queues **0x16** (sent at the end). One entry record per put, then {0}. Nothing found or bad directory → just {0}. | No header recognition (type always 0, plain name). Hides dot-files. Case-insensitive sort, directories not first. Unreadable directory → error 0x14. Pattern cannot contain a path. | **wrong behaviour (important)** |
| 5 | 0x4974 | **Not a single-file lookup.** Unsorted streaming listing: {5,w n,pattern}, "*.*" if empty (DS:0x1a0). findfirst/findnext attr 0x31. One 0x24ce entry per match (dword @1 = 0, no header sniffing), then {0}. No match → **just {0}, no error**. | one stat(). Not found → error 0x16. No wildcards. | **wrong behaviour** |
| 6 | 0x4c2a | Entry-record request; the original's checks are listed in full below this table. Deletes only if the request's time and size match the file (0x291a); a directory is removed with rmdir. | No time/size check: deletes any file with that name. Directory → 0x16. | **data loss (missing guard)** |
| 7 | 0x50f2 | File already open → 0x11. Drive → 0x13. Open mode := 1. stat fails → 0x16. Directory → 0x1d. **Same 0x291a time/size check** (0x18/0x17). LZOpenFile(path, OF_READ) fails → 0x16. Size = expanded LZSeek size. Name for cmd 9 = _splitpath fname+ext of the request name. Then {0}. | No time/size check. Otherwise matches (SZDD expansion ✓). | low |
| 8 | 0x5502 | No handle → 0x12. ONE record {5, dword total (expanded size), data}: first put ≤ 0xFFB data bytes, later puts 0x1000, end-of-record only when sent == total. Then {0}. LZRead < 0 → 0x10. EOF before total → 0x17 (lands inside the unfinished record). **Empty file:** the {5,0} header is never sent, only {0}. | {5,len,data}, {0}. Empty file → {5,0,0,0,0} then {0}. File open for writing → 0x12 (original: read fails → 0x10). | minor |
| 9 | 0x577e | **No open-file check.** {4, 0, **time 0**, size = conn+0x278 (stale after 0xa), **attr 0**, request name without its directory}, then {0}. | real mtime and attributes, on-disk name, 0x12 if nothing open | cosmetic / minor |
| 0xa | 0x5980 | Full step-by-step behaviour is listed below this table. In short: replacing an existing file truncates it first and answers **{2}** then {0}; a new file answers {0}; the attribute byte is never applied. | File::create (truncates ✓). No {2}. Read-only existing file → 0xe (original 0xb). No free-space check. Second LFN name ignored. | **wrong behaviour** |
| 0xb | 0x5fe0 | No handle → 0x12 (open mode not checked). First chunk: data from offset 5 (**dword @1 ignored**). Later chunks from offset 0. _lwrite per StrGet chunk. Only the chunk carrying end-of-record checks for failure (-1 or short → 0xf). {0} after end of record. Never 0xa. | whole record; 0xa on ENOSPC, else 0xf; file open for reading → 0x12 (original 0xf) | minor |
| 0xc | 0x617a | {0} | {0} | ✓ |
| 0xd | 0x61a2 | No handle → 0x12. If open mode==2: _dos_setftime(handle, saved date, saved time). If no error: LZClose. Then {0}. **No attributes are set.** | sets mtime ✓, but **also makes the file read-only if attr&1** | wrong behaviour |
| 0xff | 0x6376 | {0}, then StrDelete and free. An open file is LZClosed without setting its time. | same | ✓ |
| other | 0x1c8c | no reply. Also no new read is posted, so the connection stops reading. | ignored, keeps reading | benign |

**cmd 4, header check (0x3f80):**
* Applies when the entry is not a directory, size ≥ 0x82, and it is not C:\WINDOWS\WIN386.SWP.
* The file is opened with LZOpenFile(cwd\name, OF_READ) and 0x82 bytes are read with LZRead.
* The bytes are compared with the 5-byte DS:0x156 value (17 EE 00 01 B0) using strncmp. strncmp stops at the 00, so effectively only the first 3 bytes (17 EE 00) are checked.
* On a match the file is a GlobalView document stored on the PC:
  * entry dword @1 := **big-endian dword at header 0x0C** (the file type);
  * name := sprintf("%s?%s", dosName, header[0x1C .. 0x1C + header[0x81]]).

**cmd 6, the original's checks in order:**
1. Drive letter in the name not A–Z → 0x13.
2. stat fails → 0x16.
3. **Directory** → rmdir (int 21h 3Ah, empty directories only). Errors: EACCES → 0xb, ENOENT → 0x16, other → 0x23.
4. Read-only (no S_IWRITE) → 0xb.
5. **0x291a guard:** the request time is round-tripped to DOS time and must equal st_mtime, else **0x18**; the request size must equal st_size, else **0x17**.
6. Only then LZOpenFile(path, 0x210). DOS error mapping: 2/3/0xf/0x35/0x37/0x43 → 0x16; 5/6/0xc/0x20/0x21/0x41/0x46/0x47 → 0xb; other → 0x23.
7. {0}.

**cmd 0xa, step by step:**
1. File already open → 0x11. Drive → 0x13.
2. LFN mode only: the request may carry a second name {byte m, name[m]} after the first. It is used if MySupportLFN(path) is true.
3. stat: existing directory → 0x1d; existing read-only → 0xb; existing file → exists = 1.
4. **If it exists: OpenFile(path, 0x1001) + close.** This truncates the file to 0 before any other check, e.g. even when the next step fails with disk full.
5. Free space on the **current directory's** drive < size@9 → 0xa.
6. OpenFile(path, 0x1001). Failure → 0x23 if the file existed, else 0xe.
7. Open mode := 2. DOS date/time from time@5 is saved for close. **attr@0xd is ignored.**
8. Existing file replaced → **{2}** then {0}. New file → {0}.

**Other PCFILACC differences:**
* The original's 0x29d2 join (drive-absolute and root-relative names) is not implemented. For cmds 6/7/0xa a name like `\FOO` acts on cwd\FOO, which is a different file than the original. A name like `D:\X` resolves to a nonexistent path.
* **`dospath.rs`: ".." pops past the mapped drive root.** The `p.pop()` in `Drives::host` can escape `[Drives]` C=/home/me, e.g. `..\..\etc\x` with cmds 6 or 0xa. DOS stops at the root.
* Name encoding: non-LFN mode uses raw bytes. In LFN mode names are converted between XCCS and ANSI (0x10 on the way in, 0x8d0 on the way out). The port uses cp1252. I did not check what Pilot actually sends.
* LFN vs 8.3 mode: the original uses LFN mode when PCFILE.DLL loads (Win95/NT) and 8.3 mode otherwise. The port behaves like LFN mode with UTF-8/long names.

## 2. Other implemented services

### CUTPASTE (0x65) vs cutpaste.rs
Dispatch is at 0x64. The original first reads 0x15 bytes. A request under 0xc bytes gets {cmd unchanged, 0xc, 1}.

| cmd | handler | original behaviour | port | verdict |
|---|---|---|---|---|
| 2 | 0x1f4 | {3,0x10,0,0x10000} | same | ✓ |
| 4 | 0x418→0x466 | Reply code 5. Under 0x14 bytes → status 1. Format not on the clipboard → 6. Clipboard cannot be opened → 7. Text (format 1): strlen, raw ANSI. Format 2 and 8: a DIB. maxLen≠0 && len>maxLen → 4 (text and DIB). Width or height outside 1..0x705f → 4. Compressed DIB → 5. Other format → 5. Success: one record, header {5, 0x14+n, 0, format echoed, n} + n bytes. | same | ✓ |
| 6 | 0x12c8 | Reply code always 7. First chunk under 0x15 bytes (so 0 data bytes) → 1. **Accepts only format 1 (CF_TEXT) and 2 (sets CF_DIB, CF_BITMAP and CF_PALETTE)**. Format 8 and others → 5. | accepts 8 as a DIB; empty data accepted | minor (port more permissive) |
| 8 | 0x17d6 | {9,0xc,0}, then StrDelete | same | ✓ |
| other | 0x196 | {cmd,0xc,2} | same | ✓ |

### LAUNCHER (0xc8) vs launcher.rs
* **Read loop (0x492):** reads until end of record or 0x200 bytes.
* **Header check (0x672):** Mesa big-endian. Dword @4 == 0x2000, word @8 == 1 **and word @0xa == 1** are checked together; any failure → 0x23. The redundant re-check of @0xa at 0x842 is unreachable on failure.
* **Strings (0x6d6):**
  * Big-endian length n. n == 0 gives a NULL pointer and consumes 2 bytes.
  * Otherwise the byte at offset n must be 0, or 0x22. That 0 doubles as the high byte of the next length word.
  * n + 2 > 0x200 → 0x22. Total > 0x200 → 0x23.
* **Show command:** 0x728 always reads the show word, which is passed to ShellExecute.
* **Launch:** ShellExecute(hwnd, op, file, params, dir, show) at 0x9ce. Results ≤ 0x20 are sent as the error code. No task found → 0x21. Watcher window cannot be created → 0x27.
* **Replies (0x752):** {BE word 2, BE word code}, put without end of record, then StrSendNow. Errors close the stream. Success sends nothing now; the 1 s watcher (0xa44) sends code **1** when IsTask turns false, then closes.

Port differences:
* (a) word @0xa ≠ 1: the port returns nothing and keeps the stream open. The original replies {2, 0x23} and closes. Low.
* (b) The NUL-after-string rule (0x22) is not checked. Low.
* (c) nShowCmd is ignored, the empty operation is not NULL, and params are split on whitespace (quotes are lost). Cosmetic.
* (d) The original stops reading after a successful launch until it sends code 1; the port keeps reading. Benign.

### WNDCTRL (0x6c accepted / 0x6a created) vs window.rs
Requests are verified at 0x177 and following. The reply codes and lengths match the port:
* 2→{3,0x10,0,0x10000}; under 0xc bytes → {8,0xc,1}; unknown → {8,0xc,2}.
* 5 (0x7ae): arg 0 with window state 7 (minimized) → MessageBox(GMESSAGE 0x1aa / 0x1ab); arg 4 → WM_SYSCOMMAND 0xE000. Reply {8,0xc,0}.
* 6 (0x52a): arg2 0/1/2 → WM_SIZE with wParam 1/0/2. Reply {7,0xc,0}; any other arg2 → status 2.
* 7 → {8,0xc,0}. 8 → {9,0xc,0}, then delete. 9 → delete at once.
* 0xe → WM_SYSCOMMAND 0xE000, then {0xf,0xc,0}.

Mismatches:
* **Unsolicited records sent on Pilot's own 0x6c connection.**
  * Original: the hook at 0x254 sends a notification only when **no connection exists** (DS:[0x1e]==0). WM_SIZE → 0x464 creates a 0x6a stream and sends {6,0x10,0,v}. WM_CLOSE → 0x3ea creates a 0x6a stream and sends {4,0xc,0}. While any connection is open the message is dropped (WM_CLOSE is consumed).
  * Port: `WinCtl.notes` is drained by `poll()` of whichever WindowService exists, including Pilot's 0x6c connection.
  * Consequence: after Pilot's cmd 6, gvwin.rs:656 `size_changed` queues a {6,…} record that is pushed onto the 0x6c stream right after the {7} reply. Pilot reads it as the reply to its next request.
  * The user's close button with a 0x6c connection open also injects {4}.
  * Also, `size_changed` never creates the 0x6a stream when there is no connection; notes stay queued and become stale.
  * Verdict: wrong behaviour (medium).
* **cmd 0xa:** the original answers v = (state+4 == 0) ? 1 : 0; the port always answers 1.
* **cmd 0xc:** state words 1/2/3 → 2, 7 → 0, 6 → 1, 4/5 → 3, anything else → {8,0xc,1}. The port never returns 2 or the error.
* I did not establish what state words 1–5 (+2) and +4 mean.

### GVWHELP (0x69) vs help.rs
Everything matches:
* Hello: {3,0xc,0x100}.
* Topic table at DS:0x1a: topic 1→0xc002, 2→0xc003 (but topic 2 returns status 1 before WinHelp), 3→0xc014, 4→sysmsg index, 5→0xc004.
* Empty help file → 2; WinHelp fails → 1.
* Tutorial: empty → 3; WinExec < 0x20 → 1.
* About (DialogBox "GuamAboutBox" == -1) → 1.
* 0xa → {0xb,0xc,0} then delete. Anything else → {1,0xc,1}.

## 3. Services not implemented yet (command tables)
None of these three writes or deletes PC files:
* INSTALAG imports only LocalAlloc/LocalFree/GetCurrentTask plus LZEXPAND, and all 6 LZOpenFile calls use flag 0 (OF_READ).
* DRAGDROP and GVDDE import no OpenFile, _lcreat or _lwrite.

### DRAGDROP (accepts 0x6b, single connection; creates 0x68 with StrCreate(0x68,&h,0x1000,2))
Requests are little-endian. The first read is 0x8e bytes into DS:0x3a8: {dword cmd @0, dword len @4, word @8, word @0xa, word count @0xc, name slots of 0x80 bytes @0xe}. Under 8 bytes → {0xa,0xc,1}. Dispatch is at 0x1c6.

| cmd | handler | what it does | reply |
|---|---|---|---|
| 2 | 0xad6 | hello | {3,0x10,0,0x10000} |
| 5 | 0x1ed→0xb40 | acknowledge | {0xa,0xc,0} |
| 6 | 0x20b | SetCapture(own window); drag mode on (DS:0x72=1); next read | none |
| 8 | 0x220 | Drop files: count = word @0xc. If len > 0x8e the remaining (count-1)*0x80 bytes are read into a GlobalAlloc block. 0x6ec builds an HDROP (GlobalAlloc 0x2042, cursor point) and PostMessage(WindowFromPoint(cursor), WM_DROPFILES). Names with ':' at position 1 are used as is; others get DefaultPath + '\' prepended (DefaultPath via GMESSAGE ords 6/8 [DragDrop] DefaultPath; the exact prefix rule is unverified). The receiving Windows app may copy or move the files. | {9,0xc,0}; failure {9,0xc,1} |
| 0xa | 0xb92 | close | {0xb,0xc,0}, then StrDelete |
| 0xb | 0xbf0 | StrDelete at once | none |
| other | 0x318 | — | {0xa,0xc,2} |

**PC → Pilot records (sent on the created 0x68 stream):**
* **Files dropped on GVWin:** {dword 4, dword totalLen, word x, word y, word count} followed by NUL-terminated names and a final NUL.
  * Sent only when no drop and no drag are pending; otherwise a GMESSAGE ord 4 box is shown and the drop is ignored.
  * x and y are DragQueryPoint plus the main window state's +0x12 / +0x14.
* **During a Pilot drag (after cmd 6):**
  * Mouse-up over no drop target → ESC key down/up posted to the main window, then {0xa,0xc,4}.
  * Over the GVWin window → the mouse message is forwarded, then {0xa,0xc,0}.
  * Over another app → {7, 0x8e, …} with DefaultPath at 0xe; Pilot answers with cmd 8.
* Deleting the stream re-enables DragAcceptFiles and releases the capture.

### INSTALAG (accepts 0x6f, multi-connection; read-only)
* Startup argument "/p=DIR" sets the default directory (a '\' is appended).
* Request: {byte cmd, word len (little-endian), path}, read size 0x83. Jump table at 0x214 for cmds 0..7; cmd > 7 → error 0x17d.
* Path: len > 0x80 → 0x17e. `X:` = absolute; otherwise the default directory + path.

| cmd | handler | action |
|---|---|---|
| 0 | 0x22a | Open for read. 0x182 if a file is already open. If findfirst(attr 0x21) misses, it retries the `.xx_` compressed spelling; still missing → 0x17f. LZOpenFile(OF_READ) fails → 0x180. Size = expanded size. Reply {0}. |
| 1 | 0x4d6 | Info of the open file (0x183 if none): info record {2, dword 0, dword T, dword T, dword size, word 0, byte 0, word nameLen, name}. |
| 2 | 0x590 | Whole file from the start: {1, dword size, data}, sent in 0x800 chunks within one record. |
| 3 | 0x666 | Next block: {1, dword n, n bytes}, n ≤ 0x200 (0 at EOF). |
| 4 | 0x6e8 | Directory lookup. With wildcards: one info record per match (attr 0x21, then a second pass over `*.xx_` names), then {0}. Without: one record, or {0} if missing. |
| 5 | 0x852 | LZClose, {0} (0x183 if nothing is open) |
| 6 | 0x896 | {0}, then close the connection |
| 7 | 0x8d0 | close the file, {0}, **then terminate the program** (StrEndAccept + PostQuitMessage). In a port, end the service rather than the emulator. |

* Error record: {0xff, word id, word len, text}, always 0x105 bytes.
* T = DOS time converted with the same mktime + 0xFE1D7B00 as PCFILACC.
* The info-record name rule (suffix DS:0x592, restoring the original extension character) is from the earlier notes; I did not re-verify it.
* There is one global open file shared by all connections.

### GVDDE (DDE server "CUSPDDE"; **creates** stream to server 0x20 with StrCreate(0x20,&h,0,0); accepts nothing)
* DDEML ordinals are consistent with DDEML.DEF (from memory, not looked up): 2 Initialize, 3 Uninitialize, 14 CreateDataHandle, 15 AddData, 16 GetData, 21 / 22 / 23 Create / Free / Query StringHandle, 27 NameService.
* The callback 0xc26 handles CONNECT (always accepted), REQUEST 0xf48, EXECUTE 0xd14 and POKE 0x121a. Advise loops are not supported.
* A second transaction while one is in progress gets DDE_FBUSY. REQUEST and POKE need CF_TEXT.

**PC → Pilot record (0xa3c, verified):** {word kind (0 request / 1 execute / 2 poke), word topicLen, topic, word itemLen, item, word dataLen, data}.
* Little-endian, no NULs.
* topic + item + 8 must be under 0x1000 (0x9e4).
* Data longer than one buffer continues with DdeGetData in further puts of the same record; end of record comes with the last chunk.

**Pilot → PC:**
* Dispatch is at 0x61a on byte 0.
* Type 1 (reply, 0x7e6): {byte 1, word status, word hasData, data}. Status 0 → DDE_FACK, or a data handle for REQUEST.
* After the reply the PC sends a 2-byte ack record. My reading of 0x98f–0x9bd is that it is {word 0}; I did not fully verify the put length.
* Type 2: Pilot ends the conversation (StrDelete).
* While waiting, the callback blocks in a private PeekMessage loop.
* The exact meaning of the hasData word is unverified.

## 4. Transport and disk agent
**Stream hub (crates/mesa/src/agents/stream.rs):**
* **The 32 MB forced split is a data-safety bug.** `c.input.len() >= 0x200_0000` hands a partial record to `receive()`. For PCFILACC the rest of a large {0xb,…} write record then arrives as a new record, so its first data byte is taken as a command: 6 = delete, 0xa = create/truncate, 0xff = close, with a "name" built from file data. The original handles arbitrarily long 0xb records chunk by chunk.
* The hub also ends a record when only write-flag bit 0 (SST valid) is set (`flags & 3`). The services only look at end of record (info bit 1). Low.

I did not re-check GVWMAIN StrGet 0xb780 / StrPut 0xb580 instruction by instruction.

**Disk agent (devices.rs):**
* Dispatch 0x4dd4 (jump table at 0x4e0c): cmd 0 completes at once; 1 / 2 / 3 / 4 share the transfer path; 5 / 6 → error.
* LBA = ((cyl*2 + head)*16 + sector), with head = high byte and sector = low byte of word 15. Matches the port ✓.
* Write goes through 0x12c04 and read through 0x12af0. In completion 0x539c: cmd 1 copies into memory, cmd 3 verifies (0x494c), cmd 4 (format) reads and does not copy into memory (no disk write). Matches the port ✓.
* Difference: 0x12af0 and 0x12c04 check (first page + count)*512 against the file size **before** any transfer and fail the whole IOCB. The port writes page by page, and `RawDisk::write_page` has no bounds check, so a write past the end extends GVWIN001.DSK. Low (Pilot should never address past numberOfCylinders).
* Verify-inverted semantics come from docs/gvwmain-re.md; I did not re-verify 0x494c.

## 5. Prioritised fixes
1. **[data loss] PCFILACC cmd 6:** before deleting, check the request time@5 and size@9 against the file. Time ≠ the time the port reports in entry records → 0x18; size ≠ on-disk length → 0x17; only then delete. Same check for cmd 7. Also do rmdir for empty directories.
2. **[data loss risk] dospath.rs:** clamp ".." at the drive's mapped root instead of popping above it.
3. **[data loss risk] stream hub 32 MB split:** do not hand partial records to services as new records. Either never split, or give PcFileService a "continuing 0xb record" state like the original's conn+0x282 = 0xb.
4. **[data loss risk] Implement the 0x29d2 name join:** `X:` absolute, leading `\` = root of the current drive. Use it for cmds 4 / 5 / 6 / 7 / 0xa.
5. **[wrong behaviour] cmd 4:** detect GlobalView-header files (first bytes 17 EE 00, size ≥ 0x82, read through SZDD expansion). Set dword @1 to the big-endian type at 0x0C and the name to "DOSNAME?LongName" from 0x1C with length byte 0x81. Sort directories first, then names. Return {0}, not 0x14, on an unreadable directory. Decide whether to send "." and "..".
6. **[wrong behaviour] cmd 5:** make it an unsorted wildcard listing (empty pattern = *.*); no match → just {0}.
7. **[wrong behaviour] cmd 0xa:** send {2} before {0} when an existing file is replaced. Existing read-only file → 0xb.
8. **[wrong behaviour] cmd 0xd:** stop applying the read-only attribute at close.
9. **[wrong behaviour] WNDCTRL:** never push notifications onto an existing connection. Send {4} / {6} only by creating a 0x6a stream when no connection exists, and drop them otherwise. Don't generate {6} for Pilot-initiated SetState while connected.
10. **[minor] cmd 2 / 3:** normalise the current directory (resolve ".."); error codes 0x23 / 0xb.
11. **[minor] cmd 8:** an empty file → only {0}.
12. **[minor] cmd 9:** time 0, attr 0, no 0x12.
13. **[minor] cmd 0xb / 8 on a wrongly-moded handle:** 0xf / 0x10.
14. **[minor] LAUNCHER:** word @0xa ≠ 1 → reply 0x23 and close; enforce the NUL after each string; honour nShowCmd.
15. **[minor] CUTPASTE put:** format 8 → 5; under 0x15 bytes → 1.
16. **[minor] RawDisk:** bounds-check writes like 0x12c04.
17. **Docs:** fix the cmd 5 row in docs/hostsvc-protocols.md (and PROTOCOLS.md §8). Also correct the LAUNCHER "@0xa ≠ 1 silently ignored" note, which is actually error 0x23.

## Unverified
* What Pilot sends in cmds 6/7 for header files ("DOS?Long" vs the DOS name).
* Whether Pilot sends the second (LFN) name in cmd 0xa.
* XCCS name encoding.
* The TZ that GVWin ran with.
* WNDCTRL state words +2 / +4.
* INSTALAG info-record name suffix.
* GVDDE hasData semantics.
* Disk verify at 0x494c.
* StrGet/StrPut at the instruction level.

## Round 2: Host-service audit, round 2

Read-only. Nothing in the repo, /home/user/media or /home/user/work was changed.
Scratchpad = /tmp/claude-0/s/208992492579/scratchpad. New sources used:
* PCFILE.DLL: /tmp/claude-0/s/208992492579/scratchpad/xcd22/US/PCFILE.DL_ (already expanded PE32;
  also /home/user/media/cd22/<lang>/PCFILE.DL_). Disassembler: /tmp/claude-0/s/208992492579/scratchpad/a2/pe.py,
  output /tmp/claude-0/s/208992492579/scratchpad/a2/pcfile32.lst.
* PCFILACC runtime: /tmp/claude-0/s/208992492579/scratchpad/a2/crt.lst (0x63a5-0x94a2).
* Conversion tables: unicorn emulation of 0x10 / 0x8d0, /tmp/claude-0/s/208992492579/scratchpad/a2/emu.py (+ tab3.py, rt.py).
* GlobalView-side PC File Access (Mesa bcd): /tmp/claude-0/s/208992492579/scratchpad/xcd22/US/GVWORKS/PCFILACC.ES_,
  raw bytecode in /tmp/claude-0/s/208992492579/scratchpad/audit_tools/m*_*.dis (not decoded, see 2).
* GVWMAIN window-state code: /tmp/claude-0/s/208992492579/scratchpad/a2/gvwm_state.lst.

## 1. Re-check of the applied fixes (current tree, HEAD 619b487)

Verdict: the data-loss items from round 1 are fixed (cmd 6 time/size guard, rmdir, 0x29d2 join,
'..' clamp, no forced 32 MB split, no read-only at close, {2} on replace). Remaining differences,
most important first:

### 1.1 Could still delete/overwrite a different file than the user sees (port-only, Unix hosts)
* **Host names that are not DOS names are listed verbatim** (`find()` in pcfile.rs only drops
  dot-files). A Unix file whose name contains `\`, has `:` as its second character, or contains `?` or `*`
  is listed under that name, and when Pilot echoes it back the port re-parses it:
  * `a\b` -> `Drives::host` splits on `\` -> acts on `a/b` (a different file). cmd 6 is still
    guarded by time+size, **cmd 0xa (create = truncate) is not**: it truncates/creates `a/b`.
  * `\etc` -> `join()` treats a leading `\` as root-relative -> `C:\etc` = `<C root>/etc`.
  * `x:y` -> `has_drive()` -> drive X: (if mapped, `X:\y`; else 0x13).
  The original never meets this (Win32/DOS forbid `\ / : * ? " < > |` in names).
  Fix: in listings skip (or never emit) names containing any of `\ / : * ? " < > |` or bytes < 0x20;
  in cmds 6/7/0xa reject a final component containing `? *` (original: stat/OpenFile fail ->
  0x16 for 6/7, 0xe for 0xa).
* **Case-insensitive lookup picks an arbitrary twin** (`dospath.rs find_case_insensitive`): if
  `a.txt` and `A.TXT` both exist and Pilot sends `a.TXT`, the first `read_dir` hit is used.
  cmd 6 is guarded by time/size; cmd 0xa truncates whichever is found first. Low (needs two
  names differing only in case); fix: prefer an exact match, else refuse (0xe) when more than
  one case-insensitive match exists.
* The "DOS?Long" names of GlobalView documents: if Pilot ever sends the composite name back,
  the port looks up a file literally called `NAME.EXT?Long` -> not found -> 0x16 (6/7) - safe.
  For cmd 0xa it would **create** a file with `?` in its name on Unix (original: 0xe). Covered
  by the `?` rejection above. (What Pilot sends: see 2.1.)

### 1.2 pcfile.rs vs PCFILACC (non-dangerous)
* cmd 0xa second name: the port uses it whenever it is non-empty and joins it to the
  *directory part of the first name*; the original (LFN mode only) joins it to the current
  directory with 0x29d2 (0x5aae) and uses it only if MySupportLFN(joined path) (0x5ae7) is
  true; an empty second name is not filtered by the original (it resolves to the directory ->
  0x1d). Same result when the first name has no directory part.
* cmd 0xa: no free-space check (spec in 4.1).
* cmd 4/5 in LFN mode (which the user wants as default) list hidden and system files (MyFind =
  MSVC `_findfirst`, attribute argument ignored, 0x100012a0); the port hides dot-files. Decide
  per policy; not a safety issue.
* cmd 4 type dword: the original computes it in 16 bits (0x441c-0x4476):
  `t = (hdr[0xE] << 8) + (int8)hdr[0xF]` (CBW sign-extends hdr[0xF]), then CWD sign-extends to
  32 bits; bytes 0x0C/0x0D are shifted out. The port uses the full big-endian dword. Equal only
  when hdr[0xC]=hdr[0xD]=0 and hdr[0xE],hdr[0xF] < 0x80.
* GlobalView name length is `(int8)hdr[0x81]` in the original (>= 0x80 would crash it); the
  port clamps to 0x65. Fine.
* cmd 1 in LFN mode never sends {1} for a root (root test only on the 8.3 getcwd branch,
  0x2e42); cmds 2/3 do in both modes (0x3041, 0x3238). Port sends {1} in all three.
* cmd 9 size after cmd 0xa: original reports conn+0x278 (stale); port keeps the last read size.
* Time guard: port compares `time/2`; original 8.3 mode compares DOS-rounded times (same
  result), LFN mode compares exact seconds (request + 0x01E28500 vs mktime(localtime(st_mtime)),
  0x2945/0x4e2d). Equivalent for values Pilot got from a listing.
* Attributes: LFN-mode listings take attr from the Win32 attribute (0x289e: 0x20 only if the
  archive bit is set); the port always sets 0x20 on files. Cosmetic.
* Names: requests decoded with `latin1`, listings encoded with `to_ansi` (cp1252): bytes
  0x80-0x9F never round-trip -> not found (safe). Original LFN conversions: see 3.4.

### 1.3 window.rs vs WNDCTRL
* Notifications fixed (only when no connection is open). Residual: the port queues the note
  and the front end creates the 0x6a stream later; two notes queued before that creates two
  streams (original: StrCreate at once sets DS:0x1e, the second message is dropped). Also a note
  waits in `pending` until Pilot accepts on 0x6a; the original sends only if StrCreate succeeds
  at that moment (0x407/0x4cc), else nothing. A late {4} could pop the Logoff sheet long after
  the click. Low.
* cmd 0xa: original `v = (state+4 == 0)` (0x647); port always 1. cmd 0xc: original returns 2
  for GVWMAIN modes 1/2/3 (maximized, workspace fits, no scroll bars - the FullScreen=TRUE
  default), port never returns 2 (see 2.5).

### 1.4 launcher.rs vs LAUNCHER
* Header, string and NUL rules now match 0x672/0x6d6/0x914. Show word: parsed but ignored (see
  4.2). The port defaults it to 5 when absent; the original reads whatever follows (no
  length check beyond the 0x200 total).
* ShellExecute result 0 (out of memory) is an error code 0 in the original (`<= 0x20`,
  0x9d5); the port never produces it. Fine.

### 1.5 cutpaste.rs vs CUTPASTE
* Matches the round-1 table after the fix. `set_text` decodes with latin1 instead of cp1252
  (0x80-0x9F differ). Cosmetic.

### 1.6 stream.rs
* The 32 MB split is gone; records are handed over whole; over 1 GB a record is dropped
  without a reply (Pilot would wait; harmless, unreachable on a 1 GB volume).
* Still ends a record on write-flag bit 0 (SST valid) alone (`flags & 3`). If Pilot ever set an
  SST inside a long cmd 0xb record, the tail would be parsed as a new command (data bytes 6 /
  0xa / 0xff = delete / create / close). PCFILACC itself ignores SST and dispatches by chunks,
  so the original is immune. Recommend ending records on bit 1 only (keep the SST for the next
  record). Low probability, high impact.

## 2. The "Still unverified" items

The GlobalView side is the Mesa bcd `xcd22/US/GVWORKS/PCFILACC.ES_` (CoProcFileAccess: modules
Impl, MessageFileImpl, PSheetImpl, ShellImpl, SourceImplA/B, StreamImplA/B, DOSFileNameImpl,
PCTransImpl; raw bytecode in `audit_tools/m*_*.dis`). It has no symbols and I could not decode
which bytes it puts into requests. Everything about "what Pilot sends" below is therefore
**unverified on the Mesa side**; where the PC side forces a conclusion I say so.

### 2.1 Name Pilot sends in cmd 6/7 for "DOS?Long" entries - unverified (Mesa), strong PC-side inference
PCFILACC never splits a name at `?`: cmd 6 (0x4c2a) and cmd 7 (0x50f2) take the request name
(n bytes at +0xF), in LFN mode convert it with 0x10, join it with 0x29d2 and stat it. A
composite `NAME.EXT?Long` would always fail stat (0x16) - GlobalView documents stored on the PC
could then never be deleted or copied back. So the shipping GlobalView must send the PC-name
part only (the bytes before `?`). The port handles both safely (composite -> 0x16).

### 2.2 Second (long) name in cmd 0xa - unverified (Mesa), strong PC-side inference
In LFN mode 0x5a7b reads `m = byte[0xF+n]` and the name at `0x10+n` **without checking the
record length**; the 0x1000 record buffer is reused, so if Pilot omitted the field PCFILACC
would read stale bytes from the previous record. An empty second name (`m = 0`) resolves to the
current directory (stat -> directory -> 0x1d). Both would break every copy to the PC on
Win95/NT, so GlobalView 2.2 must always send `{m >= 1, longName}` after the first name. In 8.3
mode the field is ignored. GlobalView cannot know which mode is active (2.7/3.5).

### 2.3 Name encoding
PC side (verified):
* 8.3 mode: no conversion anywhere (raw bytes both ways).
* LFN mode: listing names (cmds 4 and 5) go ANSI->XCCS through 0x8d0 (0x389f, 0x3d78, 0x4abc,
  0x4bb7), but only the PC-name part: the GlobalView name after `?` is copied raw from the file
  header. cmds 6/7 convert XCCS->ANSI through 0x10 (0x4d1b, 0x521f). **cmd 0xa converts
  neither name** (0x5a71-0x5b55 call 0x29d2 directly). cmds 1/2/3 do not convert (directory
  paths are raw ANSI). cmd 9 answers the _splitpath name of the converted (ANSI) path, raw.
* Tables: 3.4.
Pilot side: unverified. XCCS charset 0 equals ASCII for 0x20-0x7E, so plain ASCII names are
identical in all modes.

### 2.4 TZ GVWin effectively used - verified on the PC side
* PCFILACC's MSC 7 runtime `tzset` (0x821a) reads env `TZ` (DS:0x402): 3-letter name, optional
  `-`, hours, optional `:mm`, optional `:ss`, then any non-zero char turns DST on and the next
  3 chars are the DST name. The DST rule is the hard-coded US rule of the MSC runtime (0x830a,
  `_isindst`: first Sunday in April to last Sunday in October, years >= 1967); the `,M...`
  rules are ignored. Without `TZ`: timezone 28800 (DS:0x406), daylight 1, "PST"/"PDT"
  (DS:0x44b/0x44f) = PST8PDT.
* GVWin Setup sets it: GVSETUP.MS_ `SysFilesUpdated` calls `SetTimeZone(gS2$, AUTOBAT$, ...)`
  in GVEXTRAS.DLL, whose strings are `"SET TZ"` and `"="`, with the entry chosen at install from
  TIMEZONE.TXT (`515=INS_TZ_PACIFIC_STD=PST+08:00DST+07:00:00,M4.1.0/02:00,M10.5.0/02:00`, etc.),
  i.e. AUTOEXEC.BAT gets `SET TZ=<entry>` (the exact line written is unverified; strings only).
  Parsed by the MSC rules above, that is "offset of the chosen zone, US DST rules if the entry
  has a DST part". GVWIN.INI `[TimeZone] TimeZoneIndex` (template value 5) is the Pilot-side
  zone (`SetMesaTimeParameters`).
* LFN mode adds the Win32 side: PCFILE.DLL's MSVC `localtime` (0x10001510, identified by its use) honours the same
  `TZ` variable, else `GetTimeZoneInformation`.
* Net effect: file times on the wire are true GMT seconds since 1901 whenever the installed TZ
  matches the machine's clock zone. The port's UTC arithmetic is that ideal case; no change
  needed. (Round 1's "+0xFE1D7B00 = -366 days" is confirmed by the LFN path, which adds
  0x01E28500 = +366 days the other way: 0x2945, 0x5f32.)

### 2.5 WNDCTRL state words (cmds 0xa / 0xc) - verified in GVWMAIN, except the name of +4
WNDCTRL init (0x10) does `FindWindow(GMESSAGE 0x84 class, 0x83 title)` and
`GetWindowLong(hwnd, 0)` -> DS:0x22 = far pointer to GVWMAIN's window-state record. GVWMAIN
stores it at 32-bit 0x1d4d (`SetWindowLong(hwnd, 0, [0x8af80])`); the 32-bit code addresses it
as `[0x8c718]`:
* +0 previous mode, **+2 current mode**, +4 flag (below), +6/+8 apparently workspace
  width/height (compared with the screen metrics), +0x12/+0x14 apparently workspace scroll
  offsets (DRAGDROP adds them to drop points).
* Mode values (writers in GVWMAIN 0x14200-0x14e5f, chosen from workspace size vs the
  maximized client area [0x8c714]/[0x8c712] and caption height [0x8c710]):
  * 1: maximized, workspace exactly the screen size, no style change (0x14345).
  * 2: WS_POPUP|WS_MAXIMIZE full screen without title bar; only if +4 == 0 and workspace height
    = screen + caption (0x143b8).
  * 3: maximized with caption/frame, no scroll bars - workspace fits (0x144ad, 0x14c74).
  * 4 / 5: maximized, workspace larger than the screen; 5 sets WS_HSCROLL|WS_VSCROLL
    (0x145cf, 0x145f8).
  * 6: normal (restored) window with scroll bars (0x14878, 0x148e3, 0x14a69, 0x14bf4).
  * 7: minimized (ShowWindow, 0x14785, 0x14800).
* WNDCTRL cmd 0xc (0x6a0) -> v: modes 1/2/3 -> **2 ("full screen, no scroll bars")**, 7 -> 0
  (minimized), 6 -> 1 (normal), 4/5 -> 3 (maximized with scroll bars), else {8,0xc,1}. The size
  notification (0x464) uses the same codes from WM_SIZE: SIZE_MAXIMIZED -> 3, SIZE_MINIMIZED ->
  0, SIZE_RESTORED -> 1, others none.
* WNDCTRL cmd 0xa (0x624): v = 1 iff word +4 == 0. GVWMAIN only lets mode 2 (title-less popup)
  happen when +4 == 0, so +4 behaves like "keep the title bar" (GVWIN.INI `[Window] TitleBar`);
  that name is **inferred** - I did not find the writer of +4.
* Port impact: at boot the original with the default FullScreen=TRUE is in mode 1/2/3 and answers
  cmd 0xc with 2, and (if +4 is the title-bar flag) cmd 0xa with 0 when the title bar is kept;
  the port answers 1 and 1. What Pilot does with these values is unverified.

### 2.6 GVDDE "hasData" - verified
Reply record type 1 (0x7e6): `{byte 1, word status, word hasData, data...}`. On the first chunk:
status -> DS:0x20e, hasData -> ctx+0x101f, data starts at offset 5. For a REQUEST (kind 0) with
status 0 and an item string handle, `DdeCreateDataHandle(idInst, NULL, 0, 0, hszItem, CF_TEXT,
0)` (0x8b1); if **hasData == 0 the handle gets one NUL byte** (`DdeAddData(h, &zero, 1, 0)`,
0x8e9) = empty string; if **hasData != 0 every following byte of the record (all chunks)** is
appended with `DdeAddData` at a running offset (0x94c). No NUL is added, so Pilot must include
one if the client needs it. Full spec in 4.5.

### 2.7 Does GlobalView learn that LFN mode is on? (PC side verified)
No. DS:0x116 only selects code paths inside PCFILACC; no command, reply code or record field
depends on it. All Pilot can observe is: long (XCCS-converted) names in listings, hidden/system
files listed, cmd 1 never answering {1}, exact-second times. The decision long-vs-8.3 for a new
file is made by PCFILACC per drive at create time (MySupportLFN). How GlobalView's option sheet
("When Copying/Moving to PC: USE FORMER PC FILE NAME / GV NAME / CN Format", "GV Format / PC
Format") builds the two names: unverified (Mesa).

## 3. PCFILACC in long-file-name mode

### 3.1 When it is on
* 0x14c9: `GetWinFlags() & 0x7000` must be non-zero (KERNEL ord 132), else 8.3 mode.
* 0x14f0: `GetProfileString("GVWIN", "Path", "C:\GVWNT", buf, 0x20)` (WIN.INI), append `\`
  if missing, append `PCFILE.dll`, `LoadLibraryEx32W`. Failure -> DS:0x116 = 0 (0x1702).
* 14 entry points via `GetProcAddress32W`, called through `_CallProcEx32W`:
  0x11e MyLZClose, 0x126 MyLZOpen, 0x122 MyLZSeek, 0x12a MyFind, 0x12e MyNext, 0x132 MyLZRead,
  0x136 MyLZWrite, 0x13a Mychdir, 0x13e Mygetstats, 0x142 MyremoveDir, 0x146 MySetModTime,
  0x14a MyLClose, 0x14e MyGetSize, 0x152 MySupportLFN.
* PCFILE.DLL (= `xcd22/US/PCFILE.DL_`, PE32, image base 0x10000000, MSVC runtime):

| export | addr | what it does |
|---|---|---|
| MyFind(pattern, attr, buf) | 0x100012a0 | `buf[0]=attr`, then MSVC `_findfirst` (0x10002210 -> FindFirstFileA), which **overwrites attrib** with dwFileAttributes (0x80 -> 0). No attribute filtering. Then 9 words of `localtime(time_write)` at buf+0x118 |
| MyNext(h, buf) | 0x10001250 | `_findnext` + same localtime |
| Mygetstats(path, buf) | 0x10001060 | MSVC `_stat`; buf+0xe = st_size, buf+4 = st_mode, buf+0x1e = 9 words of `localtime(st_mtime)` |
| Mychdir(path, out) | 0x10001030 | `SetCurrentDirectoryA(path)` then `GetCurrentDirectoryA(0x103, out)` |
| MyremoveDir(path) | 0x10001220 | `RemoveDirectoryA` |
| MyLZOpen(path, ofs, mode) | 0x100012f0 | `_splitpath`; `SetCurrentDirectoryA(drive+dir)`; then `LZOpenFileA(fname+ext, ofs, mode)` if `(mode & 0xF) == 0`, else `OpenFile(fname+ext, ofs, mode)` |
| MyLZRead / MyLZSeek / MyLZClose | 0x100013f0 / 0x10001430 / 0x10001020 | LZRead / LZSeek / LZClose |
| MyLZWrite(h, buf, n) | 0x10001410 | `_lwrite` |
| MyLClose(h) | 0x10001010 | `_lclose` |
| MySetModTime(h, tm) | 0x100010e0 | SYSTEMTIME{tm_year+1900, tm_mon+1, ..}, `SystemTimeToFileTime`, `LocalFileTimeToFileTime`, `SetFileTime(h, NULL, NULL, &ft)` (last-write only) |
| MyGetSize(path) | 0x100011e0 | `_open` / `_filelength` / `_close` |
| MySupportLFN(path) | 0x10001170 | `GetVolumeInformationA("X:\")` with X = path[0]; true iff it succeeds and max component length >= 0x7E |

  Unused exports: Mygetdir, MyGetTime, MyGetAttribute, MyGetName.
* **Original hazard (do not copy):** MyLZOpen opens by bare `fname.ext` after changing the
  process directory. OpenFile/LZOpenFile search a bare name (application directory first, then
  current directory, system dirs, PATH), so cmd 7 (OF_READ), cmd 6 (0x210 = OF_DELETE |
  OF_SHARE_EXCLUSIVE, via LZOpenFileA) and the cmd 4 header probe could hit a same-named file in
  another directory. I did not test this; the stat/time/size checks are done on the full path,
  so it needs a same-named twin. A port should always use the full path.

### 3.2 Per command (only what differs from 8.3 mode)
* **cmd 1** (0x2d6c): `Mychdir(fullPath, buf)`; failure -> 0x14; cwd := buf. **No {1} at a root**
  (the root test is only on the 8.3 branch). cmds 2/3 keep the {1} in both modes (0x3041/0x3238).
* **cmd 4** (0x339c-0x3990 first entry, 0x3c69 continuation):
  * Pass 1 counts with MyFind/MyNext (attr 0x31 passed but ignored); pass 2 copies each entry
    into a 0x52-byte record: +0x2c near pointer to a LocalAlloc'd copy of the long name, +0x2e
    its length, +0x30 Win32 attributes (dword), +0x34 size (dword, nFileSizeLow), +0x38 9-word tm
    (local time of last write). **Hidden and system files, "." and ".." are all included.**
  * Sort 0x458a: directories first (attr & 0x10), then `strcmp` of the raw ANSI long names
    (0x67c6), i.e. case-sensitive byte order.
  * GlobalView check 0x3f80, LFN branch: not a directory, size >= 0x82, not C:\WINDOWS\WIN386.SWP;
    `MyLZOpen(cwd\name, ofs, 0)`, `MyLZRead(h, buf, 0x82)` must return 0x82, first 3 bytes
    17 EE 00, then same type/name extraction as 8.3 mode (type quirk in 1.2).
  * Per entry sent: name := **0x8d0(longName)** (LocalAlloc(len*2+2), strcpy into conn+0x40 -
    a 260-byte field, so > 259 converted bytes overflow it); entry record built by 0x2242:
    `{4, dword type-or-0, dword time, dword size, byte attr, byte nameLen, name}` with
    time = `mktime(tm) + 0xFE1D7B00` (mktime -1 -> 0), attr = 0x289e(Win32 attr):
    0x20->0x20, 0x01->0x01, 0x10->0x08, size = nFileSizeLow; GlobalView documents:
    `sprintf("%s?%s", XCCS(longName), headerName)`; nameLen = `strlen & 0xFF`.
* **cmd 5** (0x4974): same MyFind/MyNext stream, unsorted, no header check, names through 0x8d0
  (0x4abc/0x4bb7).
* **cmd 6** (0x4ce4): name -> 0x10 (XCCS->ANSI) into LocalAlloc(n+10) -> 0x29d2 join ->
  Mygetstats; st_mtime := 16-bit `mktime(tm)` (0x4e2d); directory -> MyremoveDir; guard 0x291a
  compares `requestTime + 0x01E28500` with that st_mtime exactly (no 2-second rounding);
  delete = `MyLZOpen(path, ofs, 0x210)` (LZOpenFileA OF_DELETE), error mapping on ofs.nErrCode
  (conn+0x16e) as in 8.3 mode.
* **cmd 7** (0x51e8): name -> 0x10, join, Mygetstats, directory -> 0x1d, guard as cmd 6,
  `MyLZOpen(path, ofs, 0)`, size via MyLZSeek; the cmd 9 name is `_splitpath` of the ANSI path.
* **cmd 8 / 0xb**: MyLZRead / MyLZWrite instead of LZRead / _lwrite; same records.
* **cmd 0xa** (0x5a71): see 2.2. Second name joined with 0x29d2 (current directory, or as is if it
  has a drive), `MySupportLFN(joined)` true -> use it, else re-join the first name. No XCCS
  conversion of either name. stat via Mygetstats; existing file -> `MyLZOpen(path, 0x1001)` +
  `MyLClose` (truncate); `MyGetSize` replaces fopen/filelength in the free-space adjustment (4.1);
  create with `MyLZOpen(path, ofs, 0x1001)` (OF_CREATE|OF_WRITE via OpenFile); saved close time
  = `requestTime + 0x01E28500` (conn+0x166, 0x5f32).
* **cmd 0xd** (0x6205): `tm = localtime(conn+0x166)`; if tm_isdst: tm_hour -= 1, or if the hour
  is 0, `localtime(t - 3600)`; `MySetModTime(h, &tm)`; `MyLClose`. Attributes never set.

### 3.3 Name-length limits (LFN mode)
* Request names: n and m are bytes (<= 255 each); the request buffer is 0x1000.
* Joined path buffer DS:0x764, joins capped at 0x220 bytes (0x29d2's size argument).
* Current directory conn+0x129d: 0x104 bytes; Mychdir uses GetCurrentDirectoryA(0x103).
* MyFind names: MAX_PATH (260) incl. NUL; MySupportLFN requires max component length >= 126.
* Listing: XCCS conversion can double a name (accents become 2 bytes; dagger/double dagger
  become 5: FF EF 30 FF 00); the result is strcpy'd into a 260-byte field and the length byte is
  `strlen & 0xFF`. Faithful-and-safe port rule: skip (or truncate) entries whose converted name
  plus `?GVname` exceeds 255 bytes.

### 3.4 XCCS <-> ANSI tables (derived by emulating 0x10 and 0x8d0 with unicorn, a2/emu.py)
**0x8d0, ANSI -> XCCS (listings).** Bytes not listed pass through unchanged:
| ANSI | XCCS | | ANSI | XCCS |
|---|---|---|---|---|
| 86 † | FF EF 30 FF 00 | | C6 Æ | E1 |
| 87 ‡ | FF EF 31 FF 00 | | D1 Ñ | C4 4E |
| 88 ˆ | C3 | | DD Ý | C2 59 |
| 8C Œ | EA | | DF ß | FB |
| 98 ˜ | C4 | | E6 æ | F1 |
| 99 ™ | D4 | | F1 ñ | C4 6E |
| 9C œ | FA | | F7 ÷ | B8 |
| 9F Ÿ | C8 59 | | FD ý | C2 79 |
| A8 ¨ | C8 | | FF ÿ | C8 79 |
| A9 © | D3 | | AE ® | D2 |
| B4 ´ | C2 | | | |
Accented vowels become {diacritic, base}: grave C1, acute C2, circumflex C3, tilde C4,
diaeresis C8, ring CA. C1-C5 -> C2/C3/C4/C8/CA + 'A'; C8-CB -> C1/C2/C3/C8 + 'E'; CC-CF -> +'I';
D2-D6 -> C1/C2/C3/C4/C8 + 'O'; D9-DC -> C1/C2/C3/C8 + 'U'; E1-E5 -> C2/C3/C4/C8/CA + 'a';
E8-EB +'e'; EC-EF +'i'; F2-F6 +'o'; F9-FC +'u'. **Bug: C0 À -> C1 'a' and E0 à -> C1 'A'
(swapped).** Not converted (sent raw, meaning other XCCS characters): 80-85, 89-8B, 8D-97,
9A, 9B, 9D, 9E, A0-A7, AA-AD, AF-B3, B5-BF, C7 Ç, D0, D7, D8, DE, E7 ç, F0, F8, FE.

**0x10, XCCS -> ANSI (cmds 6/7).** State: multiplier 1; `FF 01` or `FF xx` (xx != EF) -> 1,
`FF EF` -> 0xEF; the key is `byte * multiplier` (16-bit). Charset 0 singles: 89 -> 09, B8 -> F7,
D2 -> AE, D3 -> A9, D4 -> 99, E1 -> C6, EA -> 8C, F1 -> E6, FA -> 9C, FB -> DF; charset EF:
30 -> 86, 31 -> 87. Diacritic + base:
* C1 grave: A->E0 (bug, should be C0), a->C0 (bug), E C8, I CC, O D2, U D9, e E8, i EC, o F2,
  u F9; other bases: diacritic dropped, base kept.
* C2 acute: A C1, E C9, I CD, O D3, U DA, Y DD, a E1, e E9, i ED, o F3, u FA, y FD; other: B4
  and **the base is dropped**.
* C3 circumflex: A C2, E CA, I CE, O D4, U DB, a E2, e EA, i EE, o F4, u FB; other: 88, base
  dropped.
* C4 tilde: A C3, N D1, O D5, a E3, n F1, o F5; other: 98, base dropped.
* C8 diaeresis: A C4, E CB, I CF, O D6, U DC, Y 9F, a E4, e EB, i EF, o F6, u FC, y FF; other:
  A8, base dropped.
* CA ring: A C5, a E5; other: ring dropped, base kept.
* Other charsets are read as if charset 0; 16-bit XCCS (FF FF) is not handled.
* Round trip 0x10(0x8d0(x)) fails for 88, 89, 98, A8, B4, B8 (and for a stand-alone
  diacritic followed by a vowel); such files give 0x16 on delete/open.

### 3.5 GlobalView side in LFN mode
Unverified (Mesa not decoded). From the PC side: GlobalView cannot be told (2.7). It sees long
names as XCCS text. "USE FORMER PC FILE NAME" and the other copy options are GlobalView
choices of what to put into the two cmd 0xa names; their exact rules are unverified.

### 3.6 What a faithful LFN-by-default port should do
* Listing: host long name -> cp1252 -> 0x8d0 table; include hidden files; "." and ".." in
  subdirectories; sort dirs first then by raw ANSI bytes; GlobalView documents
  `XCCS(name) + "?" + headerName`; skip names that are illegal on Windows (1.1) or > 255 bytes.
* cmds 6/7: 0x10 table, then the existing guards; exact-second time compare is fine.
* cmd 0xa: use the second name when present and non-empty (joined with cwd as 0x29d2), else the
  first; no conversion (treat bytes as cp1252); free-space check per 4.1.
* cmd 1: no {1} at a root (or keep sending it - Pilot apparently copes in 8.3 mode; unverified
  which is better).
* Time/attribute handling as now.

## 4. Specs

### 4.1 PCFILACC cmd 0xa free-space check (0x5bec-0x5e19)
1. `need := dword @9` of the request (the file size Pilot announces), 0x5bec.
2. If the file exists (stat succeeded, even if a 0x1d/0xb error was queued): it is truncated
   (`OpenFile(path, 0x1001)` + close; LFN: MyLZOpen + MyLClose). Then the old size is measured
   **after** the truncation - 8.3: `fopen(path, "r")`, `filelength(fileno(f))`, fclose
   (0x5d43-0x5db2); LFN: `MyGetSize(path)` - and if `oldSize <= need`, `need -= oldSize`. The
   size is always 0 by then, so `need` is unchanged. (LFN path bug: it subtracts
   `filelength(fileno(<uninitialised FILE*>))` at 0x5d2a, normally -1, i.e. need+1.)
3. Drive: `d = toupper(cwd[0]) - 0x40` (conn+0x129d, 0x5db8) - **the current directory's drive,
   not the drive of the target path** (a request name `D:\X` with cwd on C: checks C:). With
   no cwd yet (no cmd 1) d = -0x40 -> the call fails -> free 0.
4. Free bytes (0x2c1e): `_dos_getdiskfree(d)` (0x71fe: int 21h AH=36h, DL=d; under Windows via
   KERNEL ord 102 DOS3Call): `avail_clusters * sectors_per_cluster * bytes_per_sector`, 32-bit
   (two 32-bit multiplies, 0x723c); on error (AX=FFFFh) returns 0.
5. `free < need` (unsigned 32-bit) -> queue error 0xa (Disk is Full) (0x5dfa-0x5e16); the file was
   already truncated if it existed. Equal is accepted.
6. Then create, {2}/{0} as before.
Port note: on a host the same rule is `statvfs(dir of cwd).f_bavail * f_frsize < size` ->
0xa (cap at 0xFFFFFFFF to mimic the 32-bit value). Do the check before truncating to be safer
than the original, or after to be identical.

### 4.2 LAUNCHER show command (verified)
* Request (one record <= 0x200 bytes, Mesa byte order, read loop 0x492): bytes 0-3 not checked;
  0x672 byte-swaps and requires dword @4 = 0x00002000, word @8 = 1, word @0xA = 1, else 0x23.
* 0x914 parses from offset 0xC, in this order: file, parameters, directory, operation (0x6d6
  each: BE length n; n = 0 -> NULL pointer, consumes 2; n + 2 > 0x200 or byte[after the n
  text bytes] != 0 -> 0x22; consumes n + 2, so the NUL is the high byte of the next length),
  then **show = the next big-endian word** (0x728, consumes 2, no check of its value). Total
  consumed > 0x200 -> 0x23. The default 5 at 0x811 is always overwritten.
* 0x99a: `ShellExecute(hwnd, operation, file, parameters, directory, show)` (SHELL ord 20) - the
  word goes straight into nShowCmd (0 hide, 1 normal, 2 minimized, 3 maximized, 4 no-activate,
  5 show, 6 minimize, 7 min-no-activate, 8 show-na, 9 restore).
* Result <= 0x20 -> that value is the reply code (incl. 0). Otherwise TaskFirst/TaskNext
  (TOOLHELP 63/64) for a task with hInst == result and parent == GetCurrentTask(); if none and
  GetVersion is > 3.x or 3.95, the first task is taken; else 0x21. Watcher window
  (CreateWindow) failure -> 0x27. SetWindowWord(w, 0, hTask), (w, 2, stream ctx); a 1 s timer
  sends {BE 2, BE 1} when IsTask turns false.
* Reply 0x752: `{BE word 2, BE word code}`, length 4, put without end of record + StrSendNow;
  errors also set ctx+0x12 = 1 and the stream is closed.
* Port mapping suggestion: Windows `start` /min (2, 6, 7) /max (3), else normal; 0 = hidden.

### 4.3 DRAGDROP (no file I/O; posts WM_DROPFILES to other programs)
**Streams.** Accepts server 0x6b (single connection, DS:[0x6e] = current stream). For a drop
onto GVWin it creates a stream to server 0x68 (`0x10ba(0x68, 0x1000, 2)`, 0x41f). The record
buffer is DS:0x3a8, read size 0x8e (0x3a8: `StrGet` into 0x3a8, callback 0x1c6). All fields
little-endian: dword cmd @0, dword len @4, word @8, word @0xA, word count @0xC, names @0xE.
At startup it finds GVWMAIN (`FindWindow`, GetWindowLong(hwnd, 0) -> the state record of 2.5,
DS:0x78) and loads cursors DRPFIL_NOTALLOWED/SINGLE/MULTIPLE. DefaultPath (DS:0x328, 0x80
bytes): GMESSAGE ord 8 = `[DragDrop] DefaultPath` with a default built from GMESSAGE ord 6
(exact default unverified); a trailing `\` is removed (0xf4-0x118).

**Pilot -> PC (dispatch 0x1c6; under 8 bytes -> {0xa, 0xc, 1}):**
| cmd | handler | action | reply |
|---|---|---|---|
| 2 | 0xad6 | hello | {3, 0x10, 0, 0x10000} |
| 5 | 0x1ed -> 0xb40 | acknowledge | {0xa, 0xc, 0} |
| 6 | 0x20b | `SetCapture(own window)`, drag mode DS:0x72 = 1, next read | none |
| 8 | 0x220 | drop these files on the window under the saved point (below) | {9, 0xc, 0}; any failure {9, 0xc, 1} |
| 0xa | 0xb92 | close | {0xb, 0xc, 0}, then delete |
| 0xb | 0xbf0 | delete at once | none |
| other | 0x318 | | {0xa, 0xc, 2} |
cmd 8: count = word @0xC (DS:0x70). Names are **NUL-terminated and packed**, each at most 0x7F
chars (0x6ec copies 0x80 bytes per name into a scratch buffer, then `p = strchr(p, 0) + 1`).
If len @4 > 0x8E the rest is read: GlobalAlloc(count * 0x80), first 0x80 bytes copied from the
first read, `(count - 1) * 0x80` more bytes read after them (0x250-0x2ed), then 0x6ec on the
block; else 0x6ec on DS:0x3b6. 0x6ec: `hwnd = WindowFromPoint(saved point DS:0x2fc)`;
`inNC = SendMessage(hwnd, WM_NCHITTEST, 0, pt) != HTCLIENT`; `ScreenToClient`; build an HDROP
(0xc0c: GlobalAlloc 0x2042, DRAGFILES header with the point and inNC); for each name: if
`name[1] == ':'` append as is, else append `DefaultPath + "\" + name` (0x7f5-0x82c); count 0 ->
free; else `PostMessage(hwnd, WM_DROPFILES, hDrop, 0)`; reply {9, 0xc, 0}.

**PC -> Pilot:**
* Files dropped on GVWin (WM_DROPFILES hook 0x3eb): refused with GMESSAGE box 0x286 if a drop is
  pending (DS:0x74) or 0x287 if a Pilot drag is active (DS:0x72). Else create the 0x68 stream,
  count = DragQueryFile(-1); 0 -> DragFinish; DragAcceptFiles(GVWMAIN, FALSE), DS:0x74 = 1;
  `DragQueryPoint` + GVWMAIN state +0x12 / +0x14; record (0x89a):
  `{dword 4, dword totalLen, word x, word y, word count, name0 NUL, name1 NUL, ..., NUL}`
  (names from DragQueryFile, at most 0x80 each, full paths), put with end of record; then
  DragFinish and post a read on that stream. Pilot then sends cmds 5/0xa/0xb on it; deleting
  it (0x17c) re-enables DragAcceptFiles and clears DS:0x74.
* During a Pilot drag (after cmd 6), mouse messages to the capture window (0x3da):
  * WM_MOUSEMOVE: target = WindowFromPoint(GetCursorPos); accepting = IsWindow &&
    (GetWindowLong(GWL_EXSTYLE) & WS_EX_ACCEPTFILES); over GVWMAIN: forward the message;
    else SetCursor(count > 1 ? MULTIPLE : SINGLE), or NOTALLOWED if not accepting.
  * Button down/up (0x201/0x202/0x204/0x205): ReleaseCapture, drag off. No accepting target:
    post WM_KEYDOWN/WM_KEYUP VK_ESCAPE to GVWMAIN, reply {0xa, 0xc, 4}. Target is GVWMAIN:
    forward the message, reply {0xa, 0xc, 0}. Another accepting window:
    DragAcceptFiles(GVWMAIN, FALSE) and send `{dword 7, dword 0x8e, 6 stale bytes @8,
    DefaultPath (NUL-terminated) @0xE}` (0x8e bytes, end of record); Pilot is then expected to
    store the files under DefaultPath (presumably through PC File Access - unverified) and
    send cmd 8.
* Who sends cmd 6: GlobalView's Drag And Drop application. The one on the GVWin 2.2 CD is
  still version 2.1 (31-Aug-95), and the GVWin 2.1 release notes say "Dragging an icon out of
  your GlobalView workspace to the Windows environment is not supported." Tested in the port:
  COPY / MOVE with the pointer outside the window (with GVWMAIN-like unclamped positions), a
  click outside, and a press-and-drag of an icon off the window: no cmd 6 is ever sent, so the
  drag-out half of DRAGDROP.EXE 2.2 is unreachable from GlobalView 2.2.
* Side effects to flag: none of its own on files. The application receiving WM_DROPFILES may
  copy, move or open them. A port would need host drag-and-drop (XDND, etc.) or can ignore drags.

### 4.4 INSTALAG (read-only; one global open file for all connections)
* Accepts server 0x6f (DS:0x16), multiple connections; startup argument `/p=DIR` sets the
  default directory DS:0xf4a (`\` appended, DS:0x14).
* Request: `{byte cmd, word len (LE), path}` at DS:0x6c0, read size 0x83; jump table 0x214 for
  0..7; cmd > 7 -> error 0x17d. Error record (0x958): `{0xff, word id, word len, text}`, 0x105
  bytes.
* Path: len > 0x80 -> 0x17e; `X:` = absolute (X must be A-Z, else 0x17e); otherwise default
  directory + path.

| cmd | handler | action / reply |
|---|---|---|
| 0 | 0x22a | open: already open -> 0x182. `_dos_findfirst(path)`; if missing try the compressed spelling: no extension -> append `._` (restore info: char 0, position len-2); 3-char extension -> last char saved, replaced by `_`; shorter extension -> append `_`; still missing -> 0x17f. `LZOpenFile(path, OF_READ)` < 0 -> 0x180. Remember the name: relative -> the found 8.3 name, absolute -> the path; then the char at `strlen - k` (k = 1, or 2 for the `._` case) is set to the uppercased saved char (so `FOO.TX_` -> `FOO.TXT`, `FOO._` -> `FOO`). Size = LZSeek to end (expanded). Reply {0} (0x91e). |
| 1 | 0x4d6 | info (0x183 if nothing open): `{byte 2, dword 0, dword T, dword T, dword size, word 0, byte 0, word nameLen, name}` (T = 0x12c4(find data): DOS date/time -> mktime + 0xFE1D7B00, same TZ rules as PCFILACC) |
| 2 | 0x590 | whole file from offset 0: `{1, dword size, data}` put in 0x800-byte pieces of one record |
| 3 | 0x666 | next block: `{1, dword n, n bytes}`, n <= 0x200, 0 at EOF |
| 4 | 0x6e8 | lookup: empty -> `*.*`; directory prefix kept; attr 0x21; contains `*` or `?` -> 0xc0e (one info record per match, then a pass over the `_`-compressed spellings, then {0}); else 0x9b8 (one info record, or {0} if missing) |
| 5 | 0x852 | LZClose, {0} (0x183 if none) |
| 6 | 0x896 | {0}, then close this connection |
| 7 | 0x8d0 | close the file, {0}, then StrEndAccept + PostQuitMessage (ends INSTALAG; a port should end only the service) |

### 4.5 GVDDE (DDE server "CUSPDDE"; one stream per DDE transaction; no file I/O)
* Init (0x14e-0x313): `DdeInitialize(&idInst DS:0x16, callback 0xc26, 0x00180000 =
  CBF_SKIP_REGISTRATIONS|CBF_SKIP_UNREGISTRATIONS, 0)`; StrAppRegister; DdeCreateStringHandle
  ("CUSPDDE", CP_WINANSI); DdeNameService(DNS_REGISTER). It accepts no Pilot connections.
* Callback 0xc26: XTYP_CONNECT -> TRUE (any topic); XTYP_EXECUTE -> 0xd14; XTYP_REQUEST ->
  0xf48; XTYP_POKE -> 0x121a; ADVSTART/ADVREQ/ADVSTOP/DISCONNECT and others -> 0.
* Per transaction (DS:0x22 = busy): busy -> EXECUTE/POKE return DDE_FBUSY (0x4000), REQUEST
  returns NULL. REQUEST/POKE need CF_TEXT, else 0/NULL. Topic and item strings via
  DdeQueryString(CP_WINANSI); EXECUTE has no item (empty). Data size via DdeGetData(hData,
  NULL, 0, 0) must be <= 0xFFFB. `topicLen + itemLen + 8 >= 0x1000` -> fail (0x9e4).
* Stream: `StrCreate(0x20, &h, 0, 0)` (0x3ba) - **a new stream to Pilot server 0x20 for every
  transaction**; context LocalAlloc(0x1021) (DS:0x10).
* PC -> Pilot request (0xa3c), little-endian, no NULs:
  `{word kind (0 REQUEST, 1 EXECUTE, 2 POKE), word topicLen, topic, word itemLen, item,
  word dataLen, data}`; data (EXECUTE command / POKE value) read with DdeGetData into the rest of
  the 0x1000 buffer; further chunks of up to 0x1000 bytes in later puts of the same record; end
  of record with the last chunk (immediately when there is no data).
* Then it reads (StrGet into ctx+0x11, 0x1000, flags 2). Pilot -> PC, by first byte:
  * 1 = reply (0x7e6): `{byte 1, word status, word hasData, data...}` (2.6). At end of record the
    PC sends the **ack record {0x00, 0x00}** (2 bytes, end of record, 0x98c-0x9bd) and reads
    again.
  * 2 = done (0x9ca): StrDelete + free the context; that ends the wait.
  * anything else: ignored and **no further read is posted** (the transaction would hang).
  * StrGet error 7: delete (0x686).
* Wait: PeekMessage loop restricted to messages 0x2854-0x285d (stream notifications) until the
  context is freed.
* Result: status 0 -> EXECUTE/POKE return DDE_FACK (0x8000), REQUEST returns the data handle;
  status != 0 -> 0 / NULL.

---- PARTIAL NOTES (saved during run; final sections below supersede) ----
* PCFILE.DLL = xcd22/US/PCFILE.DL_ (PE32, base 0x10000000). Exports: MyLClose 0x10001010 (_lclose), MyLZClose 0x10001020 (LZClose), Mychdir 0x10001030 (SetCurrentDirectoryA + GetCurrentDirectoryA(0x103)), Mygetstats 0x10001060 (MSVC _stat + localtime(st_mtime) 9 words at +0x1e), MySetModTime 0x100010e0 (tm->SYSTEMTIME->LocalFileTimeToFileTime->SetFileTime(h,0,0,&ft)), MySupportLFN 0x10001170 (GetVolumeInformationA("X:\\") maxComponentLength >= 0x7e), MyGetSize 0x100011e0 (_open/_filelength/_close), MyremoveDir 0x10001220 (RemoveDirectoryA), MyNext 0x10001250 / MyFind 0x100012a0 (MSVC _findfirst/_findnext + localtime of time_write at +0x118; attribute argument ignored), MyLZOpen 0x100012f0 (_splitpath, SetCurrentDirectoryA(drive+dir), then LZOpenFileA(fname.ext) if (mode&0xf)==0 else OpenFile(fname.ext)), MyLZRead 0x100013f0, MyLZWrite 0x10001410 (_lwrite), MyLZSeek 0x10001430.
* LFN on iff GetWinFlags()&0x7000 (0x14c9) and LoadLibraryEx32W(GetProfileString("GVWIN","Path","C:\\GVWNT")+"\\PCFILE.dll") succeeds (0x14e4..0x1702). DS:0x116 flag.
* 0x10 = XCCS->ANSI (callers: cmd 6 0x4d1b, cmd 7 0x521f, LFN only). 0x8d0 = ANSI->XCCS (callers cmd 4 0x389f/0x3d78, cmd 5 0x4abc/0x4bb7). Tables generated by emulating with unicorn (a2/emu.py).
* TZ: MSC tzset 0x821a reads env TZ (DS:0x402); default timezone 28800 (DS:0x406), daylight 1, "PST"/"PDT". Setup GVSETUP.MS_ writes SET TZ=<TIMEZONE.TXT entry> into AUTOEXEC.BAT (GVEXTRAS.DLL SetTimeZone).
* cmd 0xa free space: 0x5db8: drive = toupper(cwd[0])-0x40; 0x2c1e -> _dos_getdiskfree (int21 AH=36h, 0x71fe) avail*spc*bps, 0 on error; error 0xa iff free < size@9 (unsigned 32-bit). Existing file truncated before (0x5c04..), its measured size (always 0 after truncation) subtracted.
