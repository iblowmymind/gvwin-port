#!/bin/sh
# Download the two GVWin CD images from bitsavers, trying its mirrors in turn, and check them.
#
#   scripts/fetch-cds.sh [dir]        (default: cds)
#
# Writes dir/300E57640_GVWin_2.1.iso.gz and dir/301E57641_GVWin_2.2.iso; files already there
# with the right checksum are kept. GVWIN_MIRRORS (space separated base URLs, each holding
# Xerox/XSoft/GVWin/) replaces the mirror list.
set -eu
dir=${1:-cds}
mirrors=${GVWIN_MIRRORS:-"https://bitsavers.org/bits http://bitsavers.trailing-edge.com/bits https://www.mirrorservice.org/sites/www.bitsavers.org/bits http://bitsavers.informatik.uni-stuttgart.de/bits https://bitsavers.computerhistory.org/bits"}
mkdir -p "$dir"
sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}
fetch() {
  name=$1 sum=$2
  if [ -f "$dir/$name" ] && [ "$(sha256 "$dir/$name")" = "$sum" ]; then
    echo "$name: present"
    return 0
  fi
  for m in $mirrors; do
    url="$m/Xerox/XSoft/GVWin/$name"
    echo "$name: trying $url"
    if curl -fL --retry 2 --connect-timeout 20 -o "$dir/$name.part" "$url"; then
      if [ "$(sha256 "$dir/$name.part")" = "$sum" ]; then
        mv "$dir/$name.part" "$dir/$name"
        echo "$name: ok"
        return 0
      fi
      echo "$name: checksum mismatch from $m" >&2
    fi
    rm -f "$dir/$name.part"
  done
  echo "$name: no mirror had it" >&2
  return 1
}
fetch 300E57640_GVWin_2.1.iso.gz cdb31ecf162b908ef3744dffb5aeb63320670379d9bcdebd9b233697c824fce6
fetch 301E57641_GVWin_2.2.iso ca348c5a0f71f128f1f935a9363b282806280b6f68ac4bfec779f7ebc574b5be
