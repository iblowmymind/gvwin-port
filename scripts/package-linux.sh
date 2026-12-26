#!/bin/bash
# Linux package: an AppImage of gvwin carrying the GVWin installation archive
# (usr/share/gvwin-port/gvwin-data.tar.xz, from scripts/make-payload.sh), unpacked into
# $XDG_DATA_HOME/gvwin-port on first run (docs/packaging.md).
#
#   scripts/package-linux.sh [PAYLOAD] [LABEL]
#
# PAYLOAD defaults to dist/gvwin-data.tar.xz, LABEL (the version in the file name) to the
# version in Cargo.toml.
set -euo pipefail
cd "$(dirname "$0")/.."
payload=${1:-dist/gvwin-data.tar.xz}
[ -s "$payload" ] || { echo "$payload: missing (scripts/build-disk.sh, then scripts/make-payload.sh)" >&2; exit 1; }
arch=$(uname -m)
case "$arch" in x86_64|aarch64) ;; *) echo "Unsupported AppImage architecture: $arch" >&2; exit 1;; esac
cargo build --locked --release --bin gvwin
version=$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "gvwin"))')
label=${2:-$version}
mkdir -p dist target/packaging
appdir="$PWD/target/packaging/AppDir-$arch"
rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/gvwin-port"
cp target/release/gvwin "$appdir/usr/bin/gvwin"
cp "$payload" "$appdir/usr/share/gvwin-port/gvwin-data.tar.xz"
cp packaging/gvwin.desktop "$appdir/gvwin.desktop"
# linuxdeploy takes icons up to 512 px
cp packaging/icon-512.png "$appdir/gvwin.png"
tool="${LINUXDEPLOY:-$PWD/target/packaging/linuxdeploy-$arch.AppImage}"
if [ ! -f "$tool" ]; then
  curl --fail --location --retry 3 "https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-$arch.AppImage" -o "$tool"
fi
chmod +x "$tool"
export ARCH="$arch" VERSION="$version" OUTPUT="$PWD/dist/gvwin-$label-$arch.AppImage"
# No FUSE or privileged mounts are needed on CI.
export APPIMAGE_EXTRACT_AND_RUN=1
"$tool" --appdir "$appdir" --executable "$appdir/usr/bin/gvwin" --desktop-file "$appdir/gvwin.desktop" --icon-file "$appdir/gvwin.png" --output appimage
test -s "$OUTPUT"
chmod +x "$OUTPUT"
echo "Built $OUTPUT"
