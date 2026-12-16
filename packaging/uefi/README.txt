gvwin-port for bare-metal
=========================

Runs as an EFI program, reads data from the EFI System Partition. Currently only targets x86-64 UEFI PCs (gvwin-port)

Setting up an existing ESP (or any FAT32 partition or USB stick)
----------------------------------------------------------------
Copy the EFI folder and gvwin-data.tar.xz to the root of the partition.
On its first boot gvwin-port unpacks the archive into \GVWIN (allow about 150 MB of free space).
To keep another system's boot loader as the default, put BOOTX64.EFI somewhere else (e.g. \EFI\GVWIN\GVWIN.EFI) and add a boot entry for it in the firmware setup.

Making a bootable image instead
-------------------------------
  Linux / macOS:  ./make-esp.sh gvwin-esp.img 4096
  Windows:        powershell -ExecutionPolicy Bypass -File make-esp.ps1 -Image gvwin-esp.img -SizeMB 4096
then write the image to a whole USB stick or disk. The size (in MB) is up to you as the partition will fill the image.

Booting
-------
Secure Boot must be off.
Any graphics mode works.
USB and PS/2 keyboards and mice are used directly.
System will shutdown when you exit GlobalView.
Settings are in \GVWIN\config.toml: [uefi] (screen, input, what happens at the end), [drives] for PC File Access (C: defaults to the ESP, other FAT volumes get D:, E:, ...), [network] (type = "ethernet": XNS directly on the Ethernet card; "nethub": Dodo's NetHub over TCP/IP, by DHCP or network.address).