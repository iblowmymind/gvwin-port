#!/bin/sh
# Build a ready-to-run GVWin 2.2 installation (bootable GVWIN001.DSK + runtime files).
#
#   scripts/build-disk.sh [GV21.iso|GV21.iso.gz|dir] [GV22.iso|dir] [output-dir]
#
# Without arguments the two CD images are downloaded from bitsavers (mirrorservice.org).
# Steps:
#   1. gvbuild: create a disk of the maximum size GVWMAIN can address (1020 MB), install
#      every GVWin 2.1 package and module, fetch all printer fonts, apply the 2.2 upgrade
#      (US English), set System and Application Loader developer mode in the
#      WorkstationProfile, and copy germ / KEYBD.DAT / help files / GVWIN.INI next to it;
#   2. gvwin (headless, scripted): log on once, catalog the printer fonts in the Font
#      Loader (Show Printer Fonts > Edit Font Directory > Save Font Directory), log off
#      with Exit, leaving GVWIN001.DSK ready to boot.
set -e
here=$(cd "$(dirname "$0")/.." && pwd)
out=${3:-gvwin-2.2}
mirror=https://www.mirrorservice.org/sites/www.bitsavers.org/bits/Xerox/XSoft/GVWin
cd21=$1
cd22=$2
mkdir -p "$out/.work"
if [ -z "$cd21" ]; then
  cd21="$out/.work/300E57640_GVWin_2.1.iso.gz"
  [ -f "$cd21" ] || curl -fL -o "$cd21" "$mirror/300E57640_GVWin_2.1.iso.gz"
fi
if [ -z "$cd22" ]; then
  cd22="$out/.work/301E57641_GVWin_2.2.iso"
  [ -f "$cd22" ] || curl -fL -o "$cd22" "$mirror/301E57641_GVWin_2.2.iso"
fi
(cd "$here" && cargo build --release --bin gvbuild --bin gvwin --bin gvhelp)
"$here/target/release/gvbuild" --cd "$cd21" --upgrade "$cd22" --lang US \
  --out "$out/GVWIN001.DSK" --work "$out/.work"
"$here/target/release/gvwin" --dir "$out" --headless --mono --size 1024x768 \
  --seconds 14400 --script "$here/scripts/postinstall.gvs" --screenshot "$out/.work/final.png"
echo "GVWin is ready: $here/target/release/gvwin --dir $out"
