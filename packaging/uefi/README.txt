GlobalView for bare-metal x86-64 UEFI PCs (gvwin-port)
======================================================

GVWin runs here without an operating system: the PC's UEFI firmware starts it from the EFI
system partition (ESP), and it keeps GlobalView's files and virtual disk on that partition.

Setting up an existing ESP (or any FAT32 partition or USB stick)
----------------------------------------------------------------
Copy the EFI folder and gvwin-data.tar.xz to the root of the partition. On its first boot GVWin
unpacks the archive into \GVWIN (allow about 150 MB of free space plus what GlobalView
writes). To keep another system's boot loader as the default, put BOOTX64.EFI somewhere else
(e.g. \EFI\GVWIN\GVWIN.EFI) and add a boot entry for it in the firmware setup.

Making a bootable image instead
-------------------------------
  Linux / macOS:  ./make-esp.sh gvwin-esp.img 4096
  Windows:        powershell -ExecutionPolicy Bypass -File make-esp.ps1 -Image gvwin-esp.img -SizeMB 4096
then write the image to a whole USB stick or disk. The size (in MB) is up to you; the partition
fills the image.

Booting
-------
Secure Boot must be off. Any graphics mode works; the workspace fills the screen in colour.
USB and PS/2 keyboards and mice are used directly. Alt+F4 brings up GlobalView's Logoff sheet,
Ctrl+Alt+Delete is Terminate; ending GlobalView switches the PC off.

Settings are in \GVWIN\GVWIN.INI: the [UEFI] section (screen, input, network address, what
happens at the end), [Drives] for PC File Access (C: is this partition, other FAT volumes get
D:, E:, ...), [Network] (NDIS = XNS directly on the Ethernet card, NetHub = Dodo's NetHub over
TCP/IP). Diagnostics go to \GVWIN\GVWIN.LOG and the first serial port.

Full documentation: https://github.com/iblowmymind/gvwin-port/blob/main/docs/baremetal.md
