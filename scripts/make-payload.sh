#!/bin/sh
# Pack a GVWin installation made by build-disk.sh into the archive the packaged apps carry
# (src/frontend/userdata.rs): a tar of the directory, without the build's work files, OUTLOAD
# and SPOOL, compressed with xz at its strongest settings (LZMA2 preset 9e; the disk is
# big-endian 16-bit words, so pb=1 lp=1 align the literal and position contexts to words).
#
#   scripts/make-payload.sh GVWIN-DIR OUT.tar.xz
#
# Works with GNU tar (gtar or a GNU tar) and with bsdtar (macOS's tar): bsdtar has no --mode,
# so it is given an mtree manifest carrying the same fixed owner and mode.
set -eu
src=$1
out=$2
[ -f "$src/config.toml" ] || [ -f "$src/GVWIN.INI" ] || { echo "$src: no config.toml (run scripts/build-disk.sh first)" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
list=$work/list
(cd "$src" && find . -type f ! -path './.work/*' ! -path './SPOOL/*' ! -iname 'OUTLOAD*' ! -name gvwin.lock ! -name '*.log' ! -name '*.png' \
  | sed 's|^\./||' | LC_ALL=C sort) > "$list"
count=$(wc -l < "$list" | tr -d ' ')
[ "$count" -gt 0 ] || { echo "$src: no files to pack" >&2; exit 1; }

gnutar=
for t in gtar tar; do
  if command -v "$t" >/dev/null 2>&1 && "$t" --version 2>/dev/null | head -1 | grep -q 'GNU tar'; then
    gnutar=$t
    break
  fi
done

# fixed owner and mode: the archive does not depend on who built it
mkdir -p "$(dirname "$out")"
if [ -n "$gnutar" ]; then
  tar_cmd() { "$gnutar" -C "$src" --owner=0 --group=0 --numeric-owner --mode=u=rw,go=r -cf - -T "$list"; }
else
  # bsdtar / libarchive: an mtree spec with the attributes and each file's contents path
  # (names escaped as mtree wants: octal for space, tab, newline, '#' and backslash)
  spec=$work/spec.mtree
  {
    echo '#mtree'
    echo '/set type=file uid=0 gid=0 mode=0644'
    while IFS= read -r f; do
      e=$(printf '%s' "$f" | sed -e 's/\\/\\134/g' -e 's/ /\\040/g' -e 's/	/\\011/g' -e 's/#/\\043/g')
      printf '%s contents=%s\n' "$e" "$e"
    done < "$list"
  } > "$spec"
  tar_cmd() { (cd "$src" && tar --numeric-owner -cf - "@$spec"); }
fi

# a pipe would hide tar's failure (POSIX sh has no pipefail): record its status
status=$work/status
{ if tar_cmd; then echo 0 > "$status"; else echo $? > "$status"; fi; } \
  | xz -c --format=xz --check=crc64 --lzma2=preset=9e,dict=128MiB,pb=1,lp=1,nice=273 > "$out.part"
[ "$(cat "$status" 2>/dev/null)" = 0 ] || { rm -f "$out.part"; echo "make-payload: tar failed" >&2; exit 1; }
# and check the archive holds every file
got=$(xz -dc "$out.part" | tar -tf - | grep -vc '/$' || true)
[ "$got" = "$count" ] || { rm -f "$out.part"; echo "make-payload: archive has $got of $count files" >&2; exit 1; }
mv "$out.part" "$out"
echo "$out: $(wc -c < "$out") bytes from $count files"
