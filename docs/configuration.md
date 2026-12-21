# config.toml

GVWin's settings are in `config.toml` in the GVWin directory. Edit it **while GlobalView is
closed**. Use `gvwin --dir PATH` to select a different directory. A build without an
installation archive uses the current directory unless you pass `--dir`.

| Where | GVWin directory |
| --- | --- |
| macOS (packaged) | `~/Library/Application Support/gvwin-port` |
| Windows (packaged) | `%APPDATA%\gvwin-port` |
| Linux (packaged) | `$XDG_DATA_HOME/gvwin-port`, or `~/.local/share/gvwin-port` if unset or not absolute |
| Bare metal (UEFI) | `\GVWIN` on the EFI system partition ([Bare metal](baremetal.md)) |

`GVWIN_DATA_DIR` overrides the packaged apps' default. On the first launch the packaged apps
unpack the installation, `config.toml` included, from their data archive; an existing
`config.toml` is never overwritten ([Packaging](packaging.md)). `scripts/build-disk.sh`
(through `gvbuild`) writes a `config.toml` with the defaults, and so does gvwin when its
directory has none.

gvwin never changes `config.toml` itself. Where the window goes and how large it is are left to
the host's window manager.

## Syntax and errors

The file is [TOML](https://toml.io): `[section]` headers, then `key = value` lines. Text is in
quotes (`"A4"`; in a path, `\\` is one backslash, or use single quotes: `'C:\GVWIN'`),
numbers and `true` / `false` are not. `#` starts a comment. Every key is optional: a missing
key, or a missing file, means the default below.

A value of the wrong type or an unknown choice (`memory_mb = "lots"`, `type = "pigeon"`) stops
gvwin with the file name and the line. A key gvwin does not know is only reported as a warning
(on the terminal, or in `GVWIN.LOG` on bare metal), so a file written for a newer version
still works. The command-line options (`--size`, `--disk`, `--mono`, `--scale`,
`--fullscreen`, `--floppy`, `/s=`, ...) override the file.

## Settings

### `[machine]`

| Key | Default | Meaning |
| --- | --- | --- |
| `disk` | `"GVWIN001.DSK"` | The virtual disk: a file in the GVWin directory, or a path. `--disk` overrides it. |
| `memory_mb` | `31` | Real memory, 1–31 MB. 1 MB = 2048 of GVWin's 512-byte pages (`nRealPages`). 31 MB holds all of GlobalView's virtual memory, so nothing is paged to the disk; 32 MB and more stop Pilot at MP 915. With less than 16 MB, processing printer fonts can deadlock Pilot's paging ([Architecture](architecture.md)). |
| `virtual_memory_mb` | `64` | Virtual memory, 32–2048 MB (`nVirtualPages`). Pilot uses at most 32 MB (65536 pages) of it, whatever is offered (GlobalView's VM Stats shows 65536 pages in all); with less than 32 MB GlobalView does not finish starting. It must be more than `memory_mb`. |
| `processor_id` | `"0200AA001234"` | The 48-bit processor ID: the workstation's XNS host and Ethernet address, 12 hex digits. Give every workstation on a network its own. On bare metal with the Ethernet network and no ID, the card's own address is used, as GVWin did. |

### `[display]`

| Key | Default | Meaning |
| --- | --- | --- |
| `color` | `true` | 256 colours; `false` is monochrome. `--color` / `--mono` override it. (GVWin's 16-colour mode is shown in 256 colours.) |
| `width`, `height` | 1024 × 768 on the desktop, the screen's size on bare metal | The workspace in pixels (64–8192 each; GVWin's limit was 1280 × 1024). `--size WxH` overrides it. |
| `scale` | `1` | Host pixels per workspace pixel, a whole number 1–16 (`--scale`), or `"auto"`: on bare metal 2 on 4K screens, 1 in a window. |

### `[window]` (desktop)

| Key | Default | Meaning |
| --- | --- | --- |
| `fullscreen` | `false` | Start in the host's full screen mode (on macOS its own full screen space), as GlobalView's "Workspace in full screen" does. `--fullscreen` too. |

### `[floppy]`

| Key | Default | Meaning |
| --- | --- | --- |
| `image` | unset | A raw diskette image for drive A:, in the GVWin directory or a path (`--floppy`). Sizes: 160, 180, 320, 360, 720, 1200, 1440, 1680 and 2880 KB. A read-only file is a write-protected diskette. |

### `[network]`

| Key | Default | Meaning |
| --- | --- | --- |
| `type` | `"none"` | `"none"`; `"nethub"`: Dodo's NetHub over TCP; `"ethernet"`: XNS frames directly on an Ethernet interface (pcap / Npcap on the desktop, the card's UEFI driver on bare metal), as GVWin's NDIS / ODI drivers did. See [Networking](network.md). A network that cannot be opened is reported and GlobalView runs without one. |
| `nethub` | `"localhost:3333"` | The hub, `"host:port"`. On bare metal the host must be an IPv4 address (QEMU's user network: `"10.0.2.2:3333"`). |
| `device` | unset | Desktop, `ethernet`: the pcap interface (default: the first that is up and not a loopback; on Windows a name like `\Device\NPF_{...}`). |
| `address` | unset (DHCP) | Bare metal, `nethub`: a static IPv4 address with its prefix length, `"192.168.1.50/24"`. |
| `gateway` | unset | Bare metal, with `address`: the router. |

### `[drives]` (PC File Access)

DOS drive letters for PC File Access and the other PC services, one key per letter:

```toml
[drives]
C = "/home/me"            # desktop: a host directory
D = 'C:\Data'             # Windows uses DOS paths as they are, so this is rarely needed there
```

On macOS and Linux an unset `C` is `/` and an unset `Z` is your home directory; the other
letters are unmapped. On bare metal C: is the EFI system partition, and a letter can name a
FAT volume: `"FS1:"` or `"FS1:\\DOCS"` (by number, as GVWIN.LOG lists them), `"LABEL=DATA"`
or `"LABEL=DATA\\DOCS"` (by label), or `"\\SHARED"` (a directory on the ESP).

| Key | Default | Meaning |
| --- | --- | --- |
| `auto` | `true` | Bare metal: the FAT volumes no letter names get the free letters from D: on. |

### `[files]`

| Key | Default | Meaning |
| --- | --- | --- |
| `drop_dir` | the host's Desktop | Where icons dragged out of GlobalView go, a DOS path on a mapped drive (DRAGDROP's DefaultPath). Without one, dragging out is refused. |
| `package_dir` | `"A:\\"` | Where the install agent looks for packages (GVWin's Add Package path). GV Admin and the stream boot use the GVWin directory. |
| `keep_deleted` | `true` | PC files that GlobalView deletes (Delete, or Move out of a PC folder) go to `DELETED/<date>` in the GVWin directory, and files it replaces are copied there first; if that fails, the file is left alone and GlobalView gets an error. `false`: they are deleted for good, as in GVWin. Either way each one is a line of `DELETED/LOG.TXT` (UTC). Nothing empties the directory: remove what you don't need. |

### `[print]` (LaserJet desktop printing)

Every LaserJet job becomes a PDF in the spool directory.

| Key | Default | Meaning |
| --- | --- | --- |
| `mode` | `"dialog"` | `"dialog"`: hand the PDF to the host's print dialog; `"direct"`: print it on the default printer (or `printer`); `"file"`: only keep the PDF. Bare metal keeps the PDF, except with `"direct"` and a network printer (below). |
| `printer` | unset | With `"direct"`: the host printer to use. On bare metal, with `network.type = "nethub"`: a printer on the network, `ipp://a.b.c.d[:631]/printers/NAME` (a CUPS queue; `/ipp/print` and other paths for a printer's own IPP) or `socket://a.b.c.d[:9100]` (JetDirect, raw port 9100); `?format=pdf` or `?format=pcl` chooses what is sent (IPP: PDF; socket: PCL). |
| `paper` | `"Letter"` | `Letter`, `Legal`, `A4`, `A5`, `A3` or `Executive`: the paper for jobs that do not name one (GlobalView formats for the size on its print sheet but sends none). |
| `spool_dir` | `SPOOL` in the GVWin directory | Where the PDFs go. |

### `[help]`

| Key | Default | Meaning |
| --- | --- | --- |
| `tutorial` | unset | The command line run for the GlobalView Quick Tour (GVWin's ToolBook tutorial): a host program and its arguments, without shell quoting. The help files themselves (`GVWIN.HLP`, `GVSYSMSG.HLP`) are always those in the GVWin directory. |

### `[uefi]` (bare metal)

| Key | Default | Meaning |
| --- | --- | --- |
| `screen` | the firmware's mode | The graphics mode, `"1920x1080"`; GVWIN.LOG lists the modes there are. |
| `input` | `"auto"` | `"auto"`: USB and PS/2 keyboards and mice directly, the firmware's console otherwise; `"firmware"`: the firmware's console only. |
| `usb` | `"auto"` | With `input = "auto"`, USB keyboards and mice are driven directly. `"async"`: their reports arrive by asynchronous interrupt transfers; `"poll"`: the program polls them by synchronous interrupt transfers, and asks them to repeat their reports every 8 ms so that a read never waits long; `"poll-on-change"`: polled without that request (for a device that does not take it well); `"auto"`: polling on Insyde firmware (whose asynchronous transfers freeze the machine when the callback is not the firmware's own), asynchronous elsewhere; `"off"` leaves them to the firmware (diagnostic). |
| `checkpoints` | `false` | `true` draws freeze diagnostics in the screen's top-left corner: the main loop's and the USB driver's checkpoint codes, a count of USB reports, and a watchdog (docs/baremetal.md). |
| `ps2` | `"auto"` | `"auto"`: the PS/2 controller when the firmware lists a PS/2 device; `"force"`; `"off"`. |
| `mouse_speed` | `100` | Relative pointer speed in percent, 10–1000. |
| `rtc_offset_minutes` | `0` | Minutes the PC's clock is ahead of UTC (`60` for a clock on Central European Time). |
| `on_exit` | `"shutdown"` | When GlobalView ends: `"shutdown"`, `"reboot"`, or `"firmware"` (back to the boot manager or shell). |

## Example

```toml
[machine]
memory_mb = 32

[display]
width = 1280
height = 900
scale = 2

[network]
type = "nethub"
nethub = "192.168.1.10:3333"

[drives]
C = "/Users/me/GlobalView files"

[print]
mode = "file"
paper = "A4"
```

## From GVWIN.INI

Earlier versions used Setup's `GVWIN.INI`. When the GVWin directory has a `GVWIN.INI` but no
`config.toml`, gvwin writes `config.toml` from it once and leaves `GVWIN.INI` as it was (it is
not read again).

| GVWIN.INI | config.toml |
| --- | --- |
| `[GVWin] nRealPages`, `nVirtualPages` | `machine.memory_mb`, `virtual_memory_mb` (2048 pages per MB) |
| `[Disk] DiskPath` | `machine.disk` (a DOS path like `C:\GVWIN001.DSK` becomes the file name) |
| `[Processor] ID` | `machine.processor_id` |
| `[Display] Mode`, `ColorDepth` | `display.color` (Mode 0 or ColorDepth 1: `false`) |
| `[Window] WorkspaceWidth`, `WorkspaceHeight` (or `Width`, `Height`) | `display.width`, `height` |
| `[Display] Scale` | `display.scale` |
| `[Window] FullScreen` | `window.fullscreen` |
| `[Window] TitleBar`, `Window` | dropped: the host's window manager decides |
| `[Floppy] Image` | `floppy.image` |
| `[Network] Network_Type` | `network.type`: `NetHub` → `"nethub"`; `PCap`, `NDIS`, `ODI`, `XNS`, `SNP` → `"ethernet"` |
| `[Network] NetHubHost`, `NetHubPort` | `network.nethub = "host:port"` |
| `[Network] Device` | `network.device` |
| `[UEFI] IPAddress`, `SubnetMask`, `Gateway` | `network.address = "a.b.c.d/n"`, `network.gateway` |
| `[Drives] A`–`Z` | `drives.A`–`Z` |
| `[UEFI] AutoDrives` | `drives.auto` |
| `[DragDrop] DefaultPath` | `files.drop_dir` |
| `[AddPackage] Path` | `files.package_dir` |
| `[Print] Mode` | `print.mode`; `printer:NAME` or a printer name → `mode = "direct"`, `printer = "NAME"` |
| `[Print] Paper`, `SpoolDir` | `print.paper`, `spool_dir` |
| `[Tutorial] TutorialCmdLine` | `help.tutorial` |
| `[Help] HelpFile`, `HelpSystemMessageFile` | dropped: the bundled help files are used |
| `[UEFI] Screen`, `Input`, `PS2`, `MouseSpeed`, `RtcOffset`, `OnExit` | `uefi.screen`, `input`, `ps2`, `mouse_speed`, `rtc_offset_minutes`, `on_exit` |
| `[AutoRun]`, `[PCPC]`, `[PSPrint]`, `[TimeZone]`, `[Floppy] BootDrive`, `[GVWin] Path` | dropped: the port never read them (the disk's time zone is set at installation; `gvdisk timezone DISK host\|TZ` changes it) |
