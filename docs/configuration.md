# GVWIN.INI configuration

Edit `GVWIN.INI` in your GVWin data directory **while GlobalView is closed**.
Use `gvwin --dir PATH` to select a different directory. A build without an
installation archive uses the current directory unless you pass `--dir`.

| Packaged app | Default data directory |
| --- | --- |
| macOS | `~/Library/Application Support/gvwin-port` |
| Windows | `%APPDATA%\gvwin-port` |
| Linux | `$XDG_DATA_HOME/gvwin-port`, or `~/.local/share/gvwin-port` if unset or not absolute |

Set `GVWIN_DATA_DIR` to override the packaged app's default. On first launch
without `--dir`, the app copies the INI and other installation files from its
data archive. It tries to restore missing files if the INI or its disk is
missing, but does not overwrite an existing INI. See [Packaging](packaging.md).
For a source installation, `scripts/build-disk.sh` runs `gvbuild`, which
creates a missing INI from the original installation template if available
and sets every supported setting below to its default. If a GVWin directory
has its germ file but no INI, the runtime creates one with the same complete
defaults. Legacy settings already present in the installation template are
kept, but existing INI files are never rewritten except for the window state
saved on a normal windowed exit.

## Syntax

Use plain text with `[Section]` headers and one `Key=Value` per line.
Section and key names are case-insensitive; the last duplicate wins when
reading. Surrounding spaces are ignored. A line beginning with `;` is a
comment, and a space before `;` starts an inline comment. Do not quote path
values; quotes would become part of the value. Booleans accept `TRUE`,
`YES`, `ON`, `1` or `FALSE`, `NO`, `OFF`, `0` (case-insensitive).
Integers are decimal unless stated otherwise. Unknown keys have no effect.

The defaults below apply when a key is absent; your installed file may
already set a value. Unrecognized booleans and malformed integers use their
defaults, except for the memory settings below. Corresponding command-line
options take precedence.

## Memory, media, and display

| Section | Key | Type and allowed values | Default and effect |
| --- | --- | --- | --- |
| `[GVWin]` | `nRealPages` | Decimal digits (use 256–65536), or `-1` for the default | `32768` (16 MiB). Guest RAM in 512-byte pages. The effective range is 256–65536 pages, not exceeding virtual memory. |
| `[GVWin]` | `nVirtualPages` | Decimal digits; at least `32768` | `131072` (64 MiB). Guest virtual memory in 512-byte pages. Values above `4194304` are capped. Invalid memory settings can prevent startup. |
| `[Disk]` | `DiskPath` | Virtual disk filename or host path | `GVWIN001.DSK`. The disk attached to the guest; overridden by `--disk`. For packaged apps use a filename in the data directory or an existing absolute path written with forward slashes. Old DOS paths fall back to their filename in the data directory. |
| `[Floppy]` | `Image` | Raw floppy image path; relative to the data directory or absolute | Unset or empty. Mounts the image in guest drive A:; overridden by `--floppy`. Supported sizes in KiB: 160, 180, 320, 360, 720, 1200, 1440, 1680, and 2880. A read-only image is write-protected. |
| `[Display]` | `Mode` | Integer: `0` monochrome; `-1`, `1`, `2` (or any other nonzero value) 256 colors | `-1`; the installation builder writes `2`. The port does not have a separate 16-color mode. |
| `[Display]` | `ColorDepth` | Literal `1` for monochrome; any other nonempty value for 256 colors | Unset or empty; uses `Mode`. When nonempty it overrides `Mode`. `--mono` or `--color` overrides both. |
| `[Display]` | `Scale` | Integer, at least 1 | `1`. Host pixels per guest pixel along each axis; smaller values become 1. Overridden by `--scale`. |
| `[Window]` | `WorkspaceWidth`, `WorkspaceHeight` | Integers in guest pixels, minimum 64 per axis | `1024` × `768` unless the fallback keys below are set. Sets the emulated workspace, not the host window size. Overridden by `--size WxH`. |
| `[Window]` | `Width`, `Height` | Same as `WorkspaceWidth` and `WorkspaceHeight` | `1024` and `768`. Fallbacks when the corresponding workspace setting is missing or not an integer. |
| `[Window]` | `FullScreen` | Boolean | `FALSE`. Starts a borderless, non-resizable window and ignores saved window geometry. `--fullscreen` enables it too. |
| `[Window]` | `TitleBar` | Boolean | `TRUE`. Set to false for a borderless, non-resizable window even when `FullScreen` is false. |
| `[Window]` | `Window` | Comma-separated integers: `left,top,width,height,state` | Unset or empty. By default the host places a window sized to the scaled workspace. Saved position is used when not fullscreen (each coordinate is clamped to at least −8). Saved size is used only for a titled, non-fullscreen window if both dimensions are at least 64, and is capped at the scaled workspace size. The `state` field is ignored. |

Keep workspace dimensions within 16-bit range (at most 65535 per axis);
large workspaces also need more display memory.

On normal windowed exit, gvwin saves `[Window] Window` (with state `0`) and
`FullScreen`. The latter is saved as true if fullscreen was requested at
startup or if the guest window-control state is maximized.

## Networking and host file access

| Section | Key | Type and allowed values | Default and effect |
| --- | --- | --- | --- |
| `[Network]` | `Network_Type` | `None` (or empty), `NetHub`, or `PCap`; legacy `NDIS`, `ODI`, and `XNS` are aliases for `PCap` | `None`. Chooses the guest Ethernet backend. An unknown type or an unavailable backend leaves it offline. See [Networking](network.md). |
| `[Network]` | `NetHubHost` | Hostname or IP address | `localhost`. Address of the NetHub server when using `NetHub`. |
| `[Network]` | `NetHubPort` | TCP port number, 1–65535 | `3333`. Port of the NetHub server. |
| `[Network]` | `Device` | PCap/Npcap interface name | Unset or empty: selects the first interface that is up and not loopback. Used only with `PCap` or its aliases. |
| `[Processor]` | `ID` | 48-bit hexadecimal ID, normally 12 digits; non-hex separators are ignored | `0200AA001234` if missing or unparseable. The guest's processor ID and Ethernet address; give each workstation on a shared network a unique ID. |
| `[Drives]` | `A`–`Z` | One drive letter per key, without the colon; value is a host directory (prefer an absolute path) | On macOS/Linux, an unset or empty `C` defaults to your home directory and an unset or empty `Z` to `/`; other drives start unmapped. Used to translate DOS paths in host file services. Windows uses native paths instead. Mapping `A` is separate from mounting a floppy image. |
| `[DragDrop]` | `DefaultPath` | DOS directory path on a mapped or native drive | Unset or empty: uses the host's Desktop as a DOS path, if available. Destination for files dragged out of GlobalView; if no destination is available, dragging out is refused. |
| `[AddPackage]` | `Path` | DOS directory path on a mapped or native drive | `A:\`. Where the installer service looks for relative package filenames during normal operation. GV Admin and stream boot use the GVWin data directory instead (falling back to `C:\` if it has no DOS mapping). |

Network type names are case-insensitive.

## Printing and help

| Section | Key | Type and allowed values | Default and effect |
| --- | --- | --- | --- |
| `[Print]` | `Mode` | `dialog` or empty; `file`, `fileonly`, or `none`; `direct` or `default`; printer name or `printer:NAME` | `dialog`. All LaserJet jobs are saved as PDFs. `dialog` hands the PDF to the host print UI; `file` and its aliases only save it; `direct` and `default` submit it to the host default printer. A name selects a particular printer. Mode words are case-insensitive; use lowercase for the `printer:` prefix. |
| `[Print]` | `SpoolDir` | Host directory path | Unset or empty: `SPOOL` inside the GVWin data directory. Custom relative paths are relative to the process's working directory; use an absolute path to avoid ambiguity. |
| `[Print]` | `Paper` | `Letter`, `Legal`, `A4`, `A5`, `A3`, or `Executive` (case-insensitive) | `Letter` if unset or unknown. Default paper for LaserJet jobs that do not specify a size. |
| `[Help]` | `HelpFile` | WinHelp `.hlp` filename or host path | `gvwin.hlp`. Main help and context topics. A local filename is looked up case-insensitively in the data directory if needed. |
| `[Help]` | `HelpSystemMessageFile` | WinHelp `.hlp` filename or host path | `gvsysmsg.hlp`. System-message reference, found the same way as the main help file. |
| `[Tutorial]` | `TutorialCmdLine` | Host executable followed by optional whitespace-separated arguments | Unset or empty: no tutorial launcher. Runs when the guest requests the Quick Tour. No shell, quoting, or Windows-program emulation is provided; the executable must run on the host. |

## Legacy settings the port does not use

Original installation files can contain the following settings. They have
no runtime effect in the port and can be left in place.

| Section | Ignored keys | What to use instead |
| --- | --- | --- |
| `[Floppy]` | `BootDrive` | Use `Image` to mount a floppy. Booting from a floppy is not supported. |
| `[PSPrint]` | `Banner` | The PostScript companion is not supported; configure LaserJet printing under `[Print]`. |
| `[TimeZone]` | `TimeZoneTable`, `TimeZoneIndex` | The packaged installer sets the disk's time zone from the host. Use `gvdisk timezone DISK host\|TZ` to change it later. |
| `[AutoRun]` | All `CommandLine*` keys, including `CommandLineHlp`, `CommandLinePcFilAcc`, `CommandLineDragDrop`, `CommandLineCut&Paste`, `CommandLinePSL`, `CommandLineMSL`, `CommandLineWWC`, `CommandLineLinkToVisualRecall`, `CommandLineGDIPrint`, `CommandLineLauncher`, and `CommandLineDatabaseAccess` | The port uses built-in host services in place of the original companion programs where supported. |
| `[PCPC]` | Registration codes, including `WORKSPLS`, `INTSUPP`, and `FNTSUPP` | Not read by the runtime. |
| `[GVWin]` | `Path` (legacy installation path) | Select the data directory with `--dir` or `GVWIN_DATA_DIR` as described above. |

## Example

```ini
[Disk]
DiskPath=GVWIN001.DSK

[Window]
WorkspaceWidth=1280
WorkspaceHeight=900
FullScreen=FALSE

[Display]
Mode=2
Scale=1

[Print]
Mode=file
Paper=A4
```
