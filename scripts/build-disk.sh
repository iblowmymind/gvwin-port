#!/bin/sh
# Build a ready-to-run GVWin 2.2 installation (bootable GVWIN001.DSK + runtime files).
#
#   scripts/build-disk.sh [--printer-fonts] [GV21.iso|GV21.iso.gz|dir] [GV22.iso|dir] [output-dir]
#
# Without arguments the two CD images are downloaded from bitsavers (mirrorservice.org).
# Steps:
#   1. gvbuild: create a disk of the maximum size GVWMAIN can address (1020 MB), install
#      every GVWin 2.1 package and module, apply the 2.2 upgrade
#      (US English), set System and Application Loader developer mode in the
#      WorkstationProfile, and copy germ / KEYBD.DAT / help files / GVWIN.INI next to it;
#   2. only with --printer-fonts (takes about 40 minutes): for each batch of 25 printer fonts: gvbuild --add-fonts puts them on the disk, then
#      gvwin (headless, scripted) logs on, catalogs them in the Font Loader (Show Printer
#      Fonts > Edit Font Directory > Save Font Directory) and logs off with Exit, leaving
#      GVWIN001.DSK ready to boot. Without it the printer fonts are left to the user, who copies
#      them into the Font Loader from the CD through PC File Access as with GVWin.
set -e
fonts=0
while [ $# -gt 0 ]; do
  case $1 in
    --printer-fonts) fonts=1; shift ;;
    --) shift; break ;;
    -*) echo "usage: $0 [--printer-fonts] [GV21] [GV22] [output-dir]" >&2; exit 2 ;;
    *) break ;;
  esac
done
here=$(cd "$(dirname "$0")/.." && pwd)
out=${3:-gvwin-2.2}
mirror=https://www.mirrorservice.org/sites/www.bitsavers.org/bits/Xerox/XSoft/GVWin
cd21=$1
cd22=$2
mkdir -p "$out/.work"
out=$(cd "$out" && pwd)
if [ -z "$cd21" ]; then
  cd21="$out/.work/300E57640_GVWin_2.1.iso.gz"
  [ -f "$cd21" ] || curl -fL -o "$cd21" "$mirror/300E57640_GVWin_2.1.iso.gz"
fi
if [ -z "$cd22" ]; then
  cd22="$out/.work/301E57641_GVWin_2.2.iso"
  [ -f "$cd22" ] || curl -fL -o "$cd22" "$mirror/301E57641_GVWin_2.2.iso"
fi
(cd "$here" && cargo build --release --bin gvbuild --bin gvwin --bin gvhelp)
"$here/target/release/gvbuild" --cd "$cd21" --upgrade "$cd22" --lang US --printer-fonts off \
  --out "$out/GVWIN001.DSK" --work "$out/.work"
if [ "$fonts" = 1 ]; then
  # Printer fonts go in in batches of 25: each batch is cataloged by one post-install run (log
  # on, Font Loader > Save Font Directory, log off). Logging off with the whole set at once never
  # finishes processing the contour fonts; batches of up to ~28 do.
  # The Chinese and Japanese printer fonts (CHIN*, JPN*) are left out: GlobalView stalls while
  # processing them at logoff (install them by hand from the CD if needed).
  "$here/target/release/gvbuild" --cd "$cd21" --work "$out/.work" --list-printer-fonts \
    | grep -v -E '^(CHIN|JPN)' > "$out/.work/fonts.txt"
  rm -f "${out:?}"/.work/fontbatch.*
  split -l 25 "$out/.work/fonts.txt" "$out/.work/fontbatch."
  n=0
  for b in "$out"/.work/fontbatch.*; do
    n=$((n + 1))
    "$here/target/release/gvbuild" --cd "$cd21" --work "$out/.work" --add-fonts "$(paste -sd, "$b")" \
      --out "$out/GVWIN001.DSK"
    # run in .work: the script's own screenshots (fonts-saved.png, logoff.png) land there
    (cd "$out/.work" && "$here/target/release/gvwin" --dir "$out" --headless --mono --size 1024x768 \
      --seconds 3600 --script "$here/scripts/postinstall.gvs" --screenshot "$out/.work/final-$n.png")
  done
fi
echo "GVWin is ready: $here/target/release/gvwin --dir $out"
