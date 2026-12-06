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

## Options and features

Use `gvwin --help` to list all the command line options. See the GVWIN.INI file for configuration.

Use `gvwin --dir gvwin-2.2 --admin` to open the GV Admin menu.

### Printing

GlobalView's LaserJet III Desktop Printing (using Xerox Interpress fonts) is emulated and connected to the host printer dialog. To change paper size, change setting in printer inside GlobalView and set on GVWIN.INI, i.e.: `[Print] Paper=A4` (default Letter).

### Help

The Help menu opens GlobalView's Windows Help documents in a floating panel inside the
main window. Drag the title bar to move it or the bottom-right grip to resize it. Scroll
with the mouse wheel or Page Up and Page Down, follow links or use the navigation buttons,
and return to the workspace with Close or Escape.

### Integration features
PC File Access (Use `[Drives] C=/home/me` to map DOS drives on non-Windows hosts), host clipboard integration, window control, launcher, DDE (on Windows), floppy drive emulation, networking (via Npcap or `devhawala/dodo` NetHub, see docs/network.md), WfW document conversion, Database Access (via host ODBC data sources), Quick Restart are supported.

## Documentation
`crates/mesa` processor and agents, `crates/pilotfs` volumes and the NATIVINS interpreter,
`crates/pcl2pdf` LaserJet to PDF, `crates/winhelp` WinHelp files, `src/` front end, host
services, help viewer and tools. Reverse-engineering notes are in `docs/`.

## License

The emulation and the custom code in this repository is licensed under the MIT license, see [LICENSE](/LICENSE).

Xerox GlobalView for Windows is proprietary software, © Xerox Corporation and XSoft. "Xerox", "XSoft" and "GlobalView" are trademarks of Xerox Corporation. This project is not affiliated with or endorsed by Xerox.