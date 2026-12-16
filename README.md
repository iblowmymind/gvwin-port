# GVWin Port

A cross-platform re-implementation of Xerox GlobalView for Windows in Rust.

## Quick start

You may get a prebuilt release from the Releases page.

## Building from source

Use one of these commands to build the distribution:
```bash
scripts/build-disk.sh                     # a few minutes
scripts/build-disk.sh --printer-fonts     # also installs the printer fonts (~40 minutes)
```

and then:
```bash
target/release/gvwin --dir gvwin-2.2
```

to run from that directory.

### Bare metal (x86-64 UEFI PCs)

GVWin also runs without an operating system, booted by the PC's UEFI firmware from a FAT32
EFI system partition holding the GlobalView files:
```bash
scripts/build-uefi.sh gvwin-2.2           # target/gvwin-esp.img: a bootable GPT disk image
scripts/run-qemu.sh                       # try it in QEMU with OVMF, or dd the image to a USB stick
```
See [docs/baremetal.md](docs/baremetal.md).

## Options and features

Use `gvwin --help` to list all the command-line options. See the
[`config.toml` reference](docs/configuration.md) for the settings file.

Use `gvwin --dir gvwin-2.2 --admin` to open the GV Admin menu.

### Keyboard shortcuts

The default keyboard mapping is for a US English keyboard.

| PC key        | GlobalView key |
|---------------|----------------|
| F1            | CENTER         |
| F2            | BOLD           |
| F3            | ITALIC         |
| F4            | CASE           |
| F5            | STRIKEOUT      |
| F6            | UNDERLINE      |
| F7            | SUPER/SUB      |
| F8            | SMALLER        |
| F9            | MARGINS        |
| F10           | FONT           |
| F11           | KEYBOARD       |
| F12           | PROPS          |
| Page Up       | COPY           |
| Page Down     | MOVE           |
| End           | FIND           |
| Home          | SAME           |
| Left          | DEF/EXP        |
| Up            | OPEN           |
| Right         | NEXT           |
| Down          | UNDO           |
| Insert        | AGAIN          |
| Delete        | DELETE         |
| Esc           | STOP           |
| Scroll Lock   | HELP           |
| Caps Lock     | LOCK           |
| Enter         | NEW PARAGRAPH  |
| Tab           | PARA TAB       |
| Mouse left    | POINT          |
| Mouse right   | ADJUST         |
| Mouse middle  | MENU           |

### Printing

GlobalView's LaserJet IV Desktop Printing (using Xerox Interpress fonts) is emulated and connected to the host printer dialog. You will have to run the "LP LJ4 Printing" application from the Loader and copy in the Printing Fonts into the loader from a GVWIN 2.1 CD (PRNTFONT). To change paper size, change setting in printer inside GlobalView and set it in config.toml, i.e.: `[print]` `paper = "A4"` (default: Letter).

### Help

The Help menu opens GlobalView's Windows Help documents in a window.

### Integration features

PC File Access (Use `[drives]` `C = "/home/me"` in config.toml to map DOS drives on non-Windows hosts), host clipboard integration, window control, launcher, DDE (on Windows), floppy drive emulation, networking (via Npcap or `devhawala/dodo` NetHub, see docs/network.md), WfW document conversion, Database Access (via host ODBC data sources), Quick Restart are supported.

## Documentation

`crates/mesa` processor and agents, `crates/pilotfs` volumes and the NATIVINS interpreter,
`crates/pcl2pdf` LaserJet to PDF, `crates/winhelp` WinHelp files, `src/` front end, host
services, help viewer and tools. Reverse-engineering notes are in `docs/`.

## License

The emulation and the custom code in this repository is licensed under the MIT license, see [LICENSE](/LICENSE).

Xerox GlobalView for Windows is proprietary software, © Xerox Corporation and XSoft. "Xerox", "XSoft" and "GlobalView" are trademarks of Xerox Corporation. This project is not affiliated with or endorsed by Xerox.
