#!/bin/sh
# Make a disk image with an EFI system partition holding GVWin for bare-metal PCs, to write to
# a USB stick or disk (dd, Raspberry Pi Imager, balenaEtcher, ...). The partition fills the
# image: give the size of the stick to use all of it.
#
#   ./make-esp.sh [IMAGE] [SIZE-MB]          (defaults: gvwin-esp.img, 2048)
#
# GVWin unpacks gvwin-data.tar.xz into \GVWIN on its first boot.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
image=${1:-gvwin-esp.img}
size=${2:-2048}
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64 | Linux-amd64) tool=gvesp-linux-x86_64 ;;
  Darwin-*) tool=gvesp-macos ;;
  *) echo "make-esp.sh: no gvesp for $(uname -s) $(uname -m); copy EFI and gvwin-data.tar.xz onto a FAT32 partition instead" >&2; exit 1 ;;
esac
"$here/tools/$tool" --out "$image" --size "$size" --add "$here/EFI" --add "$here/gvwin-data.tar.xz"
cat <<MSG

Write $image to the whole disk (not a partition), for example:
  Linux:  sudo dd if=$image of=/dev/sdX bs=4M conv=fsync status=progress
  macOS:  diskutil unmountDisk /dev/diskN && sudo dd if=$image of=/dev/rdiskN bs=4m
then boot the PC from it (Secure Boot off).
MSG
