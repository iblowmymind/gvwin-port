# GVWin on bare metal (x86-64 UEFI PCs)

`crates/gvwin-uefi` builds GVWin as a UEFI application. It needs no operating system: the
firmware loads it from the EFI system partition (ESP), it reads the GlobalView files from that
FAT32 partition, keeps the virtual disk there, and runs GlobalView full screen in byte colour
(256-entry colour table), the way GVWMAIN ran it inside Windows.

It uses the firmware's boot services throughout (it never calls ExitBootServices): the FAT
driver for files, the Graphics Output Protocol for the screen, the USB stack for USB devices,
the Simple Network Protocol for Ethernet.

## The release zip

Releases include `gvwin-VERSION-bm-x86_64-uefi.zip` (`scripts/package-uefi.sh`):

```
EFI/BOOT/BOOTX64.EFI     the program
gvwin-data.tar.xz        the GVWin installation (the same archive the desktop packages carry)
README.txt
make-esp.sh, make-esp.ps1, tools/gvesp-*   making a bootable disk image
```

Copy `EFI` and `gvwin-data.tar.xz` to the root of an ESP (or any FAT32 partition or USB stick)
and boot it: when there is no installation in `\GVWIN` yet, the program unpacks the archive
there first (a damaged or incomplete archive stops with a message instead of leaving a partial
installation; files already unpacked are kept, so copying the archive again and rebooting
finishes the job; `\GVWIN\UNPACKING.TXT` marks an installation still being unpacked), as the desktop packages unpack it into the user's data directory. The virtual
disk is written as a GVWDSK container (only blocks with data take space), and `display.width` / `height` are
left unset in config.toml so that the workspace fills the screen. Allow about 150 MB of free space. Files already in `\GVWIN` are kept.

Or make a disk image to write to a whole USB stick or disk, of any size (the partition fills
it): `./make-esp.sh gvwin-esp.img 4096` (Linux, macOS) or `make-esp.ps1 -Image gvwin-esp.img
-SizeMB 4096` (Windows).

## Building

```sh
scripts/build-uefi.sh                                    # target/x86_64-unknown-uefi/release/gvwin-uefi.efi
scripts/build-uefi.sh gvwin-2.2                          # + target/gvwin-esp.img from that GVWin directory
scripts/build-uefi.sh gvwin-2.2 out.img --set display.width= --set display.height= --set network.type=nethub
```

A nightly toolchain with the `rust-src` component is needed (std is built for the
`x86_64-unknown-uefi` target with `-Zbuild-std`). The GVWin directory is what
`scripts/build-disk.sh` makes (or an installed gvwin-port data directory).

`gvesp` (run by the script) writes a GPT disk image with one FAT32 EFI system partition:

```
\EFI\BOOT\BOOTX64.EFI     gvwin-uefi.efi (the removable-media boot path)
\GVWIN\config.toml        the settings (docs/configuration.md)
\GVWIN\GVWIN.GRM          the germ
\GVWIN\KEYBD.DAT          the keyboard table
\GVWIN\GVWIN001.DSK       the virtual disk ([Disk] DiskPath)
\GVWIN\NSINSTLR.DAT       the NS Installer (only for /l=stream)
```

(plus the `W4W*.DLL` filters, the help files and `FONTS`). `gvesp` options: `--add PATH`
(a file or folder at the root of the partition; with only `--add`s, as make-esp does, no
GVWin directory is needed), `--size MB` (the whole image), `--free MB` (space left on the
partition without `--size`, default 64), `--all` (copy the whole GVWin directory), `--config
FILE` (the settings to use), `--set section.key=value` (an empty value restores the default), `--dynamic` (store the virtual disk
as a GVWDSK container holding only written blocks), `--no-gpt` (a bare FAT32 volume).

Write the image to a USB stick (`dd if=target/gvwin-esp.img of=/dev/sdX bs=4M`) and boot it
with Secure Boot off, or copy `\EFI\BOOT\BOOTX64.EFI` and `\GVWIN` onto an existing ESP (any
FAT volume the firmware can read works; the program looks for `\GVWIN`, then its own directory,
then the root). From the UEFI shell it also takes GVWin's command line: `bootx64.efi --dir
\GVWIN /s=Oy{|\350N`.

## Testing in QEMU

```sh
scripts/run-qemu.sh                    # target/gvwin-esp.img, PS/2 keyboard and mouse
scripts/run-qemu.sh my.img --usb       # USB keyboard and mouse (HID boot protocol) on xHCI
```

The script finds OVMF where QEMU, Homebrew or the Linux distributions install it
(`OVMF_CODE` / `OVMF_VARS` override), keeps a writable variable store in
`target/ovmf-vars.fd` and sends the serial port (the log) to the terminal. Under emulation
(TCG, e.g. on an ARM Mac) GlobalView takes several minutes to boot.

## Screen

The workspace is the screen's size, as GVWin's default was ("the size of the primary physical
display"). `display.width` / `height` ask for another size: the graphics
mode that fits it best (exactly, else the smallest larger one) is chosen and the workspace is
centred. `display.scale = n` enlarges every pixel n times (high-resolution screens);
`scale = "auto"` picks 2 on 4K screens (at least about 1600x900 of workspace per
step). `uefi.screen = "WxH"` picks the graphics mode directly; the log lists the modes the
firmware offers (`gop: modes ...`). For example `screen = "3840x2160"` with `scale = 2` gives a
1920x1080 workspace with every pixel doubled. Only display rows that changed are converted,
about 30 times a second, and only changed pixels are written to the screen; the pointer is
redrawn at up to 60 frames a second, independently of the display refresh. The pointer is Pilot's cursor, or the maintenance-panel code while BWS starts
(see the BWS and Pilot MP code lists in the GVWin operations guide).

## Keyboard and mouse

GlobalView needs every key's press and release, which the firmware's console does not report,
so devices are driven directly where possible:

* USB keyboards and mice in HID boot protocol (practically all of them): the program installs
  a UEFI driver of its own for them and binds it in place of the firmware's USB keyboard /
  mouse drivers, reading the interrupt endpoints through the USB I/O protocol (devices plugged
  in later are taken too, mice included, which firmware such as OVMF connects no driver to
  on its own; unplugging is handled). Reports arrive by asynchronous interrupt transfers, or,
  on Insyde firmware (`[uefi] usb = "auto"`, the default), are polled from the main loop by
  synchronous interrupt transfers. Insyde runs asynchronous transfers in SMM and calls their
  callbacks from there; a callback of a program (rather than of the firmware's own drivers)
  freezes the machine at the first key press. `usb = "async"` or `"poll"` chooses either way
  on any firmware. A polled read blocks until the device answers or its polling interval has
  passed, so the program reads each device as often as its use calls for (a moving mouse and
  a keyboard being typed on in every pass of the main loop, idle devices about sixty times a
  second, devices never touched a few times a second) and leaves the bus alone for about half
  of the time. It also asks the devices to repeat their report every 8 ms (HID SET_IDLE):
  one that does always has a report ready, which makes its reads short and keeps a report
  from arriving just as a read gives up (the firmware then drops it); `usb =
  "poll-on-change"` polls without that request. GVWIN.LOG says how polling went: a line per
  device after ten seconds, then every minute and at the end (polls, reports, repeats, idle
  reads, errors, how long a read took, the longest pause between reads), each failed read
  at first, and every report rescued from a read that had given up. While it polls, the
  program switches off the SMI that the xHCI controller raises for its events, if the BIOS
  has it on: Insyde's SMM code would otherwise take the answer that the poll is waiting for
  off the controller's event ring, which loses the report or holds the program up for
  5 seconds. GVWIN.LOG shows the controller's state at the start, each poll that got stuck
  (after three, the SMI is left on) and, on recent Intel processors, the number of SMIs;
* the PS/2 controller (i8042) when the firmware describes a PS/2 keyboard or mouse (QEMU,
  older PCs, many laptops' built-in keyboards): polled, scan code set 1;
* otherwise the firmware's console: keys are pressed and released at once (Shift, Ctrl, Alt
  as the firmware reports them), and its pointer (Simple or Absolute Pointer, e.g. a tablet).

Keys go through KEYBD.DAT exactly as under Windows (the README's key table applies). Caps
Lock is GlobalView's LOCK and its light follows it. The window's Close and Terminate commands
are keyboard shortcuts:

| Keys               | Action                                                          |
|--------------------|-----------------------------------------------------------------|
| Alt+F4             | Close: GlobalView's Logoff option sheet (as GVWin's Close)      |
| Ctrl+Alt+Delete    | Terminate, after the GVWin Terminate Warning                     |

Left, right and middle buttons are POINT, ADJUST and MENU. The devices are given back to the
firmware when GVWin ends.

## Ending

Logging off with Exit (or Exit with Quick Restart, which writes `\GVWIN\OUTLOAD` and resumes
from it next time) ends the program; the virtual disk is flushed and the machine is switched
off (`uefi.on_exit = "shutdown"`), restarted (`"reboot"`) or left to the firmware's boot
manager (`"firmware"`). While GlobalView runs the virtual disk is written back to the medium about a
second after it stops writing (the firmware's FAT driver caches writes until then).

## Other services

* PC File Access: drive C: is the root of the volume GVWin started from (the ESP). The
  other FAT volumes the firmware can read (partitions, other disks, USB sticks) are numbered
  `FS0:` (the boot volume), `FS1:`, ... as the log lists them (`volume FS1: "LABEL" ...`).
  `[drives]` maps letters: `D = "FS1:"` or `D = "FS1:\\DOCS"` (a volume by number),
  `D = "LABEL=DATA"` or `D = "LABEL=DATA\\DOCS"` (by volume label), `D = "\\SHARED"` (a
  directory on the boot volume). With `auto = true` (the default) the volumes no letter names
  get the free letters from D:.
* LaserJet printing: each job is converted to PDF in `\GVWIN\SPOOL` (`print.spool_dir`).
  With NetHub (below) the jobs can go to a printer on the network instead: `print.mode =
  "direct"` and `print.printer` an address (there is no name lookup):
  * `ipp://a.b.c.d/printers/NAME`: IPP (Print-Job over HTTP, port 631) to a CUPS queue, or
    `ipp://a.b.c.d/ipp/print` to a printer's own IPP. The PDF is sent; CUPS converts it for
    the printer. `?format=pcl` sends GlobalView's PCL as it is (as
    `application/octet-stream`, which CUPS and printers recognise) for a PCL printer.
    `ipps://` (TLS) is not supported: use plain IPP (CUPS shares a queue on 631 without TLS).
  * `socket://a.b.c.d` (`jetdirect://`, `raw://`): the PCL, between PJL `ENTER LANGUAGE`
    commands, to port 9100, as Windows' Standard TCP/IP port does: for printers that speak
    PCL 5 (LaserJet 4 and most office LaserJets). `?format=pdf` sends the PDF for printers
    that print PDF directly.

  The jobs are sent in the background while GlobalView runs; on leaving, the ones still under
  way are finished first (up to two minutes, shown on the console). A job the printer
  refuses or cannot be reached for is saved as a PDF in the spool directory, and a message
  says why. GDI printers that take only PCLm or URF raster, such as the LaserJet Pro
  M130/M130a/M130nw (whose port 9100 refuses PCL 5 and PostScript; the M130a has USB only),
  need a computer to convert: share it as a CUPS queue (hplip's `hpcups` driver) and print
  with `ipp://`. `BOOTX64.EFI --printtest URI` (from the UEFI shell) gets an address by DHCP and
  prints a test page there (`--printtest URI FILE.PCL`: that file), then tells whether the
  printer took it.
* Cut & Paste: a clipboard in memory (there is no other program to exchange with).
* Beeps: the PC speaker.
* XNS directly on the Ethernet card (`network.type = "ethernet"`): the first network interface's Simple Network Protocol carries GlobalView's
  frames, as GVWin's NDIS driver did (and the desktop builds' PCap). The interface with a link
  is preferred when there are several; when there is none, the firmware's drivers are first
  connected to the PCI network controllers (a fast boot leaves cards it does not boot from
  without them); the firmware's own network stack (PXE / HTTP boot) is
  detached from it while GVWin runs and reattached afterwards. The interface takes the
  workstation's processor ID as its address when it can, else it receives promiscuously;
  without `machine.processor_id` the processor ID is the card's own address, as GVWin did.
* Dodo's NetHub (`network.type = "nethub"`, `nethub = "host:port"`): frames go to
  the hub over TCP, through a small IPv4 stack of the program's own (ARP, DHCP, TCP; many
  firmwares, OVMF among them, have no TCP/IP of their own). The address comes from DHCP, or
  from `network.address = "a.b.c.d/n"` and `gateway`; a DHCP lease is renewed at half its
  time. The hub's host must be an IPv4 address (there is no name lookup; in QEMU's user
  network the host is `10.0.2.2`). When the hub stops answering (about a minute without
  acknowledgements) or closes the connection, it is connected again every five seconds.
* Online help (the Help menu, GVWHELP): the help file opens in the help viewer over the
  workspace, drawn with the Xerox TrueType fonts in `\GVWIN\FONTS`; its scroll bar (arrows,
  track, draggable thumb), the mouse wheel (USB mice, PS/2 IntelliMouse wheels, the firmware's
  pointer), arrow keys, Page Up/Down, Home/End, Backspace (back), C (contents), S (search),
  Esc (close).
* Document conversion (MSLINK, the Word-for-Word filters `W4W*.DLL` in `\GVWIN`), with
  scratch files in `\GVWIN\TEMP`.
* Drag and drop, DDE, the launcher, the tutorial and database access need a host operating
  system and are not offered.

## Settings

Bare metal reads the same `config.toml` as the desktop builds (docs/configuration.md); the
`[uefi]` section is its own: `screen`, `input`, `ps2`, `mouse_speed`, `rtc_offset_minutes`,
`on_exit`. An ESP set up with an older version (`\GVWIN\GVWIN.INI`) is converted on the next
boot.

## Diagnostics

`BOOTX64.EFI --inputtest` (from the UEFI shell) opens the keyboards and mice as GlobalView
would and shows every event (key, motion, button, wheel) on the console, with the freeze
diagnostics below switched on; Esc three times ends it. It needs no GlobalView files.

`BOOTX64.EFI --nettest a.b.c.d:port` opens the Ethernet interface as GlobalView would,
gets an address by DHCP, connects to the NetHub at that address, sends it a frame every
second and counts the frames that come back for five seconds (`--nettest a.b.c.d:port 60`: a
minute), then gives the interface back to the firmware (without an address: the interface
only).

`scripts/uefi-matrix.py` runs these in QEMU across many machines: USB host controllers
(xHCI, EHCI, UHCI, OHCI), asynchronous and polled, hubs, several keyboards and mice,
hot-plugging, event floods, held keys and rollover, a mouse moved while keys are typed,
processors, memory sizes and display adapters; network cards, a link going down, a hub that
drops the connection; first boot from complete, truncated and damaged archives; printing to
a CUPS server of its own (a raw and a filtering queue) and to a JetDirect port (also a slow
one and one that hangs up). It needs QEMU, OVMF, the iPXE EFI ROMs, mtools and dosfstools,
and CUPS for the IPP cases (`--list` shows the cases, `--only` picks some).

The UEFI shell variables `GVWIN_USB` (`async`, `poll`, `poll-on-change`: that way whatever
the firmware and the configuration) and `GVWIN_USBTRACE` (any value: every polled read in the
log, with its time, result and bytes) and `GVWIN_USBSMI` (`keep`: the xHCI controller's SMI
stays on during polls) are for testing: `set GVWIN_USBTRACE 1` before
`BOOTX64.EFI --inputtest`.

`[uefi] checkpoints = true` draws, in the screen's top-left corner: the main loop's
checkpoint code, the USB driver's (`0c00` idle; `0c01` Start, `0c02` Stop, `0c03` recovering a
failed transfer, `0c04` resubmitting it, `0c05` setting the keyboard lights), the number of USB
report callbacks received (asynchronous mode), a green square that blinks while the firmware's timer runs, and a red
square when the main loop has not come round for two seconds. On a frozen screen: red and
still blinking means the program is stuck in the section the first code names; no longer
blinking means the processor is stuck inside the firmware (or SMM) with interrupts off, or
crashed. While starting, the code is the stage reached (`0001` graphics … `0009` input
open), and the log is written at each stage. `usb = "off"` and `ps2 = "off"` take each kind
of device out of the picture. The timer and the USB driver draw straight into the frame
buffer of every graphics output that has one (the console's own may be the firmware's
splitter, which has none), never through the graphics driver (which they may have
interrupted); with no frame buffer at all (virtio-gpu) only the main loop's code is shown.
The log's first line names the commit the program was built from.

`BOOTX64.EFI --selftest` (from the UEFI shell) checks document conversion (the Word-for-Word
filters in the 16-bit Windows machine), LaserJet printing to PDF and the help viewer on the
machine itself, logs the results and returns to the shell.

Everything the program and GlobalView's agents log goes to the first serial port (when there
is one) and to `\GVWIN\GVWIN.LOG`; the `GVWIN_TRACE_*` switches of docs/architecture.md are
read from the UEFI shell's environment. A failure before the workspace is up, or a crash,
is shown on the firmware's console.

## Implementation notes

* std for UEFI provides files (relative paths resolve on the boot volume), the time of day
  and the allocator. Its `Instant` needs the Timestamp protocol or CPUID leaf 0x15, which
  OVMF and AMD processors lack, so `mesa::clock` uses the TSC calibrated against Stall().
  Its hash maps want an RNG protocol or RDRAND; when there is neither, a stand-in RNG
  protocol is installed (rng.rs). std's `wcslen` is provided by the program.
* ConOut and StdErr in the system table point at a text-output protocol of the program's
  while it runs (log.rs), so std's output does not draw over the workspace.
* The boot manager's five-minute watchdog is switched off.
* Whatever the firmware calls into in the program's image (the USB driver binding and
  transfer callbacks, timers) is removed before the program ends, also after a panic or when
  memory runs out: otherwise the next key press would run freed memory.
* Dialogs (the Terminate warning, GlobalView's messages) use the firmware's system font from
  the HII database.
