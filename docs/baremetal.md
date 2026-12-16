# GVWin on bare metal (x86-64 UEFI PCs)

`crates/gvwin-uefi` builds GVWin as a UEFI application. It needs no operating system: the
firmware loads it from the EFI system partition (ESP), it reads the GlobalView files from that
FAT32 partition, keeps the virtual disk there, and runs GlobalView full screen in byte colour
(256-entry colour table, `[Display] Mode=2`), the way GVWMAIN ran it inside Windows.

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
there first, as the desktop packages unpack it into the user's data directory. The virtual
disk is written as a GVWDSK container (only blocks with data take space), and GVWIN.INI's
`[Window] WorkspaceWidth` / `WorkspaceHeight` are cleared so that the workspace fills the
screen. Allow about 150 MB of free space. Files already in `\GVWIN` are kept.

Or make a disk image to write to a whole USB stick or disk, of any size (the partition fills
it): `./make-esp.sh gvwin-esp.img 4096` (Linux, macOS) or `make-esp.ps1 -Image gvwin-esp.img
-SizeMB 4096` (Windows).

## Building

```sh
scripts/build-uefi.sh                                    # target/x86_64-unknown-uefi/release/gvwin-uefi.efi
scripts/build-uefi.sh gvwin-2.2                          # + target/gvwin-esp.img from that GVWin directory
scripts/build-uefi.sh gvwin-2.2 out.img --set Window.WorkspaceWidth= --set Window.WorkspaceHeight=
```

A nightly toolchain with the `rust-src` component is needed (std is built for the
`x86_64-unknown-uefi` target with `-Zbuild-std`). The GVWin directory is what
`scripts/build-disk.sh` makes (or an installed gvwin-port data directory).

`gvesp` (run by the script) writes a GPT disk image with one FAT32 EFI system partition:

```
\EFI\BOOT\BOOTX64.EFI     gvwin-uefi.efi (the removable-media boot path)
\GVWIN\GVWIN.INI          configuration (as GVWin's; [UEFI] below)
\GVWIN\GVWIN.GRM          the germ
\GVWIN\KEYBD.DAT          the keyboard table
\GVWIN\GVWIN001.DSK       the virtual disk ([Disk] DiskPath)
\GVWIN\NSINSTLR.DAT       the NS Installer (only for /l=stream)
```

(plus the `W4W*.DLL` filters, the help files and `FONTS`). `gvesp` options: `--add PATH`
(a file or folder at the root of the partition; with only `--add`s, as make-esp does, no
GVWin directory is needed), `--size MB` (the whole image), `--free MB` (space left on the
partition without `--size`, default 64), `--all` (copy the whole GVWin directory), `--ini
FILE`, `--set Section.Key=Value` (an empty value unsets), `--dynamic` (store the virtual disk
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
display"). `[Window] WorkspaceWidth` / `WorkspaceHeight` ask for another size: the graphics
mode that fits it best (exactly, else the smallest larger one) is chosen and the workspace is
centred. `[Display] Scale=n` enlarges every pixel n times (high-resolution screens).
`[Display] Scale=auto` picks 2 on 4K screens (at least about 1600x900 of workspace per
step). `[UEFI] Screen=WxH` picks the graphics mode directly; the log lists the modes the
firmware offers (`gop: modes ...`). For example `Screen=3840x2160` with `Scale=2` gives a
1920x1080 workspace with every pixel doubled. Only display rows that changed are converted,
about 30 times a second, and only changed pixels are written to the screen; the pointer is
redrawn at up to 60 frames a second, independently of the display refresh. The pointer is Pilot's cursor, or the maintenance-panel code while BWS starts
(see the BWS and Pilot MP code lists in the GVWin operations guide).

## Keyboard and mouse

GlobalView needs every key's press and release, which the firmware's console does not report,
so devices are driven directly where possible:

* USB keyboards and mice in HID boot protocol (practically all of them): the firmware's USB
  keyboard / mouse drivers are disconnected and the interrupt endpoints read through the
  USB I/O protocol;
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
off (`[UEFI] OnExit=Shutdown`), restarted (`Reboot`) or left to the firmware's boot manager
(`Firmware`). While GlobalView runs the virtual disk is written back to the medium about a
second after it stops writing (the firmware's FAT driver caches writes until then).

## Other services

* PC File Access: drive C: is the root of the volume GVWin started from (the ESP). The
  other FAT volumes the firmware can read (partitions, other disks, USB sticks) are numbered
  `FS0:` (the boot volume), `FS1:`, ... as the log lists them (`volume FS1: "LABEL" ...`).
  `[Drives]` maps letters: `D=FS1:` or `D=FS1:\DOCS` (a volume by number), `D=LABEL=DATA` or
  `D=LABEL=DATA\DOCS` (by volume label), `D=\SHARED` (a directory on the boot volume). With
  `[UEFI] AutoDrives=TRUE` (the default) volumes no entry names get the free letters from D:.
* LaserJet printing: each job is converted to PDF in `\GVWIN\SPOOL` (`[Print] SpoolDir`).
* Cut & Paste: a clipboard in memory (there is no other program to exchange with).
* Beeps: the PC speaker.
* XNS directly on the Ethernet card (`[Network] Network_Type=NDIS`, also `ODI`, `XNS`,
  `PCap`, `SNP`): the first network interface's Simple Network Protocol carries GlobalView's
  frames, as GVWin's NDIS driver did (and the desktop builds' PCap). The interface takes the
  workstation's processor ID as its address when it can, else it receives promiscuously;
  without `[Processor] ID` the processor ID is the card's own address, as GVWin did.
* Dodo's NetHub (`[Network] Network_Type=NetHub`, `NetHubHost`, `NetHubPort`): frames go to
  the hub over TCP, through a small IPv4 stack of the program's own (ARP, DHCP, TCP; many
  firmwares, OVMF among them, have no TCP/IP of their own). The address comes from DHCP, or
  from `[UEFI] IPAddress`, `SubnetMask` and `Gateway`. `NetHubHost` must be an IPv4 address
  (there is no name lookup; in QEMU's user network the host is `10.0.2.2`).
* Online help (the Help menu, GVWHELP): the help file opens in the help viewer over the
  workspace, drawn with the Xerox TrueType fonts in `\GVWIN\FONTS`; mouse, arrow keys, Page
  Up/Down, Home/End, Backspace (back), C (contents), S (search), Esc (close).
* Document conversion (MSLINK, the Word-for-Word filters `W4W*.DLL` in `\GVWIN`), with
  scratch files in `\GVWIN\TEMP`.
* Drag and drop, DDE, the launcher, the tutorial and database access need a host operating
  system and are not offered.

## `[UEFI]` settings

| Key          | Default    | Meaning                                                            |
|--------------|------------|--------------------------------------------------------------------|
| `Screen`     | (unset)    | graphics mode `WxH`                                                |
| `Input`      | `Auto`     | `Firmware`: only the firmware's console input                      |
| `PS2`        | `Auto`     | `Force`: use the i8042 even if the firmware lists no PS/2 device; `Off` |
| `MouseSpeed` | `100`      | relative pointer speed in percent                                  |
| `RtcOffset`  | `0`        | minutes the firmware clock is ahead of UTC (`60` for a CET clock)   |
| `OnExit`     | `Shutdown` | `Reboot`, `Firmware`                                                |
| `AutoDrives` | `TRUE`     | give the other FAT volumes PC File Access letters from D:          |
| `IPAddress`  | (DHCP)     | static IPv4 address for NetHub                                     |
| `SubnetMask` | `255.255.255.0` | with `IPAddress`                                              |
| `Gateway`    | (none)     | with `IPAddress`                                                   |

## Diagnostics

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
* Dialogs (the Terminate warning, GlobalView's messages) use the firmware's system font from
  the HII database.
