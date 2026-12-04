# Stream agent (9) and STREAM.DLL — host services transport

GVWin's host services (on-line help, PC File Access, cut & paste, drag & drop, DDE link,
PS/MS link, window control, launcher, GDI printing, install agent) are separate 16-bit Windows
programs. They talk to Pilot through STREAM.DLL, a small 16-bit router, which in turn calls
back into GVWMAIN's stream agent. Pilot's side is the CoProcessor stream face (agent 9).

## STREAM.DLL (16-bit, 5 KB of code)
Exports: StrInit / StrExit, StrAppRegister(hwnd, serverID, ...) / StrAppUnregister,
StrCreate, StrAccept, StrEndAccept, StrGet, StrPut, StrSendNow, StrDelete, StrSetSST, and the
station side (GVWMAIN): StrRunForSta, StrCreateForSta, StrPostGuamMessagesForSta,
StrPostWindowsMessagesForSta, StrPostStreamMessageForSta, StrPostDeferredForSta,
StrRegisterCBForSta.
* Registered applications form a list (hwnd, serverID, ...); notifications are window messages
  posted to them: 0x2855 station up, 0x2856 / 0x2857 station state, 0x2858 stream message
  (lParam = stream handle), 0x2859 connection request (StrCreateForSta, a Mesa connect).
* The client calls are thin: they check the station is running (`[0x10]`, set by StrRunForSta)
  and forward to callbacks registered by GVWMAIN with StrRegisterCBForSta.

## GVWMAIN station callbacks (StrRegisterCBForSta, built at 0x15c18 from 32-bit functions)
| STREAM.DLL slot | client call | GVWMAIN | behaviour |
|---|---|---|---|
| 0x22 | StrAccept(serverID, &handle) | 0xb328 | find IOCB with that server, Mesa state 0 and PC state 0; set both states to 2 (connected); raise the stream interrupt; return the IOCB pointer as the handle (1 ok, 8 none, 0xa bad IOCB) |
| 0x26 | StrCreate(serverID, &handle) | 0xb3fc | same, but the Mesa side must be accepting (Mesa state 1) |
| 0x2a | StrDelete(handle) | 0xb4d0 | PC state := 3 (deleted; 6 if already); unless Mesa state is 3 set put-flags bit 2; raise |
| 0x2e | StrPut(handle, buf, count, endRecord, &written) | 0xb580 | copy into the Mesa read buffer; see below |
| 0x32 | StrGet(handle, buf, count, ..., &info) | 0xb780 | copy from the Mesa write buffer; see below |
| 0x36 | StrSendNow(handle) | 0xba04 | complete a partially filled Mesa read buffer (raise) |
| 0x3a | StrSetSST(handle, sst) | 0xbb18 | put-sst := sst, put-flags bit 0, raise |
| 0x3e | StrEndAccept(serverID) | 0xbc4c | connections of that server that are connected on the Mesa side but idle on the PC side: PC state := 3, raise |
| 0x42 | (app unregistered) | 0xbcf8 | bookkeeping only |
Error codes: 1 ok, 4 not found, 6 bad state, 7 not connected, 8 would block (the caller's
task is recorded in the IOCB and gets a 0x2858 message when the Mesa side issues the next
command), 0xa bad pointer.

## FCB (CoProcessorFCBType, 12 words)
0-1 IOCB list head, 2-3 current IOCB, 4 command (0 idle, 1 accept, 2 connect, 3 delete,
4 read, 5 write), 6 result (0 completed, 1 in progress, 2 error), 8 interrupt selector,
9 stopAgent, 10 agentStopped, 11 = 0x2a.
CALLAGENT (0xad28): stopAgent -> StrRunForSta(0), agentStopped := 1; restart -> StrRunForSta(1);
then the command (0xb124): connect (2) -> StrCreateForSta(serverID) posts 0x2859 to the
application registered for the server; 4 -> post 0x2858 to the task waiting in StrGet
(IOCB word 14); 5 -> post 0x2858 to the task waiting in StrPut (IOCB word 30). Command := 0,
result := 0 (2 on failure).

## IOCB (one per connection; its address is the PC-side stream handle)
Byte offsets as GVWMAIN uses them (Mesa words = offset / 2):
| off | meaning |
|---|---|
| 0x00 | server ID (LONG) |
| 0x04 | Mesa connection state (0 idle, 1 accepting, 2 connected, 3 deleted) |
| 0x08 | PC connection state (same values) |
| 0x0c | sst of the data Mesa wrote (byte) |
| 0x10 | Mesa write flags (bit 0: sst valid, bit 1: end of record) |
| 0x14 | Mesa write length (bytes) |
| 0x18 | bytes of it already taken by the PC |
| 0x1c | task waiting in StrGet (host) |
| 0x20 | Mesa write buffer (LONG POINTER) |
| 0x28 | Mesa side closed for writing (word) |
| 0x2c | sst set by the PC (StrSetSST) |
| 0x30 | PC put flags (bit 0: sst set, bit 1: end of record, bit 2: PC deleted) |
| 0x34 | bytes the PC has put into the Mesa read buffer |
| 0x38 | bytes Mesa has consumed (reset of the put side when equal) |
| 0x3c | task waiting in StrPut (host) |
| 0x40 | Mesa read buffer (LONG POINTER) |
| 0x44 | Mesa read buffer length |
| 0x48 | Mesa side closed for reading (word) |
| 0x4c | next IOCB (LONG POINTER) |
* StrGet copies min(count, len - taken) bytes (Mesa byte order) from the write buffer; when the
  buffer is fully taken it reports the write flags / sst in the info record, clears length,
  position and flags and raises the interrupt (Mesa's write completes).
* StrPut copies min(count, len - put) bytes into the read buffer, sets bit 1 when the PC ends the
  record with this put, and raises the interrupt when the buffer is full, a record ended or the
  PC deleted the stream.
