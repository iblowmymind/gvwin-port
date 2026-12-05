#!/bin/sh
# Pack a GVWin installation made by build-disk.sh into the archive the packaged apps carry
# (src/frontend/userdata.rs): a tar of the directory, without the build's work files, OUTLOAD
# and SPOOL, compressed with xz at its strongest settings (LZMA2 preset 9e; the disk is
# big-endian 16-bit words, so pb=1 lp=1 align the literal and position contexts to words).
#
#   scripts/make-payload.sh GVWIN-DIR OUT.tar.xz
set -eu
src=$1
out=$2
[ -f "$src/GVWIN.INI" ] || { echo "$src: no GVWIN.INI (run scripts/build-disk.sh first)" >&2; exit 1; }
list=$(mktemp)
trap 'rm -f "$list"' EXIT
(cd "$src" && find . -type f ! -path './.work/*' ! -path './SPOOL/*' ! -iname 'OUTLOAD*' ! -name gvwin.lock ! -name '*.log' ! -name '*.png' \
  | sed 's|^\./||' | LC_ALL=C sort) > "$list"
mkdir -p "$(dirname "$out")"
# fixed owner and mode: the archive does not depend on who built it
tar -C "$src" --owner=0 --group=0 --numeric-owner --mode=u=rw,go=r -cf - -T "$list" \
  | xz -c --format=xz --check=crc64 --lzma2=preset=9e,dict=128MiB,pb=1,lp=1,nice=273 > "$out.part"
mv "$out.part" "$out"
echo "$out: $(wc -c < "$out") bytes from $(cat "$list" | wc -l) files"
