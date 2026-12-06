# GVWin host services (PC side of the stream agent)

Each host service of GVWin 2.x is a small 16-bit Windows program started from GVWIN.INI
`[AutoRun]`. It registers with STREAM.DLL (StrAppRegister) and accepts the connections Pilot
opens to its server ID (StrAccept), or opens streams to Pilot itself (StrCreate). Transport:
docs/stream-re.md. The port replaces each program by a native
`mesa::agents::StreamService` that the front end's `Host::stream_service(server)` creates.

## Server IDs (StrAccept argument, from each program's data segment)
| server | program | service | port |
|---|---|---|---|
| 0x01 | PCFILACC.EXE | PC File Access (PC directories as GlobalView file drawers, long names) | src/hostsvc/pcfile.rs |
| 0x65 | CUTPASTE.EXE | Cut & Paste with the Windows clipboard | src/hostsvc/cutpaste.rs (host clipboard) |
| 0x69 | GVWHELP.EXE | On-line help, Quick Tour, About box | src/hostsvc/help.rs (bundled WinHelp viewer) |
| 0x6b | DRAGDROP.EXE | Drag & drop of Windows files onto the desktop | src/hostsvc/dragdrop.rs; host drops in src/frontend/hostdrop.rs |
| 0x6c | WNDCTRL.EXE | Window control (Pilot connects at every boot: queries 0xa and 0xc, then closes); the close box and size changes are notified on the connection or on a stream to server 0x6a | src/hostsvc/window.rs |
| 0x6e | BOOTSTR.EXE | Boot stream (GV Admin, docs/gvadmin-re.md) | src/hostsvc/admin.rs |
| 0x6f | INSTALAG.EXE | Install agent | src/hostsvc/install.rs |
| 0xc8 | LAUNCHER.EXE | Launcher (ShellExecute of a PC file, reports when the program ends) | src/hostsvc/launcher.rs (GVWIN.INI [Drives] maps DOS drives) |
| (create 0x20) | GVDDE.EXE | DDE server "CUSPDDE" | src/hostsvc/dde.rs; the DDEML server in src/frontend/hostdde.rs (Windows) |

PSLINK.EXE and MSLINK.EXE do not import STREAM.DLL. GDIPRT.EXE (GDI printing) does; the port
prints through the LaserJet path instead (crates/pcl2pdf).

Host-side drops are implemented for X11 (XDND, through an XdndProxy window; examples/xdnd_send.rs
is a test sender), Windows (WM_DROPFILES, by subclassing the window) and macOS (an NSWindow
dragging destination added at run time). The X11 path is verified in GlobalView; the Windows
and macOS drops and the DDEML server are only compiled, not yet run.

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
