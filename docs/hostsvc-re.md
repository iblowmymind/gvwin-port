# GVWin host services (PC side of the stream agent)

Each host service of GVWin 2.x is a small 16-bit Windows program started from GVWIN.INI
`[AutoRun]`. It registers with STREAM.DLL (StrAppRegister) and accepts the connections Pilot
opens to its server ID (StrAccept), or opens streams to Pilot itself (StrCreate). Transport:
docs/stream-re.md. The port replaces each program by a native
`mesa::agents::StreamService` that the front end's `Host::stream_service(server)` creates.

## Server IDs (StrAccept argument, from each program's data segment)
| server | program | service | port status |
|---|---|---|---|
| 0x01 | PCFILACC.EXE | PC File Access (PC directories as GlobalView file drawers) | RE in progress |
| 0x65 | CUTPASTE.EXE | Cut & Paste with the Windows clipboard | RE in progress |
| 0x69 | GVWHELP.EXE | On-line help, Quick Tour, About box | native (src/hostsvc/help.rs) |
| 0x6b | DRAGDROP.EXE | Drag & drop of Windows files onto the desktop | RE in progress |
| 0x6c | WNDCTRL.EXE | Window control (Pilot connects at every boot); notifies Pilot of window size changes on a stream it creates to server 0x6a | RE in progress |
| 0x6f | INSTALAG.EXE | Install agent | RE in progress |
| 0xc8 | LAUNCHER.EXE | Launcher (starting Windows programs) | RE in progress |
| (create) | GVDDE.EXE | DDE link | RE in progress |
PSLINK.EXE and MSLINK.EXE do not import STREAM.DLL. GDIPRT.EXE (GDI printing) does; the port
prints through the LaserJet path instead (crates/pcl2pdf), as required.

## GVWHELP.EXE (server 0x69)
* Start-up (seg 1:0x100-0x200): GMESSAGE ord 8 reads GVWIN.INI `[Help] HelpFile` into
  ds:0x290, `[Tutorial] TutorialCmdLine` into ds:0x2d0, `[Help] HelpSystemMessageFile` into
  ds:0x312 (section/key names are GMESSAGE strings 0xfb-0xfe).
* Window procedure: 0x2855 (station up) -> StrAccept(0x69, &handle ds:0x32); 0x2858 -> read.
* Read loop 0x5fe: StrGet(handle, ds:0x24c + got, 0x40 - got, flags 2 = until end of record,
  &info); 1 -> dispatch (0x6c4), 8 -> wait, 7 -> StrDelete.
* Request: little-endian dwords {command, length, argument}. Reply (0xade): one 12-byte record
  {code, 12, status}, sent with StrPut(..., endRecord = 1) (0x540).

| command | handler | action | reply |
|---|---|---|---|
| 2 | 0x760 | hello | 3, value 0x100 |
| 4 | 0x7c8 | WinHelp (USER 171) on HelpFile: argument 0 HELP_INDEX; 1, 3, 5 HELP_CONTEXT with the context numbers 0xc002, 0xc014, 0xc004 (table ds:0x1a, indexed by argument x 4); 4 HELP_INDEX of HelpSystemMessageFile; 2 status 1; no help file status 2; other status 2 | 5, status (WinHelp failure 1) |
| 6 | 0x94e | WinExec(TutorialCmdLine, SW_SHOW); not configured status 3, failure status 1 | 7 |
| 8 | 0x9d4 | DialogBox "GuamAboutBox" | 9 |
| 0xa | 0xa76 | close: reply, then StrDelete | 0xb |
| other | 0xab6 | | 1, status 1 |

Verified against GlobalView 2.2: Help menu > Topics sends {4, 12, 1}; the context 0xc002 is the
"Topics" topic of GVWIN.HLP; Pilot then sends {0xa, 8} and the service deletes the stream.
The Help menu items map to: Contents 0, Topics 1, Menu Commands 3, System Messages and
Solutions 4, Glossary 5, GlobalView Quick Tour = command 6, About GV Win = command 8.
