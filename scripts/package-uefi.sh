#!/bin/sh
# Package GVWin for bare-metal x86-64 UEFI PCs: dist/gvwin-LABEL-bm-x86_64-uefi.zip with
#
#   EFI/BOOT/BOOTX64.EFI     the program (scripts/build-uefi.sh)
#   gvwin-data.tar.xz        the installation archive (scripts/make-payload.sh), unpacked into
#                            \GVWIN on the first boot
#   README.txt, make-esp.sh, make-esp.ps1, tools/gvesp-*   (making a bootable disk image)
#
#   scripts/package-uefi.sh [PAYLOAD] [GVESP-DIR] [LABEL]
#
# PAYLOAD defaults to dist/gvwin-data.tar.xz. GVESP-DIR holds gvesp-linux-x86_64,
# gvesp-macos and gvesp-windows-x86_64.exe (CI builds them on each platform); without it only
# this host's gvesp goes in. LABEL is the version in the file name, by default the one in
# Cargo.toml. Needs a nightly toolchain with rust-src, zip and python3.
set -eu
payload=${1:-dist/gvwin-data.tar.xz}
tools=${2:-}
[ -f "$payload" ] || { echo "package-uefi: $payload not found" >&2; exit 1; }
version=$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "gvwin"))')
label=${3:-$version}
scripts/build-uefi.sh
name=gvwin-$label-bm-x86_64-uefi
stage=$PWD/target/packaging/uefi
rm -rf "$stage"
mkdir -p "$stage/EFI/BOOT" "$stage/tools" dist
cp target/x86_64-unknown-uefi/release/gvwin-uefi.efi "$stage/EFI/BOOT/BOOTX64.EFI"
cp "$payload" "$stage/gvwin-data.tar.xz"
cp packaging/uefi/README.txt packaging/uefi/make-esp.sh packaging/uefi/make-esp.ps1 "$stage/"
if [ -n "$tools" ]; then
  cp "$tools"/gvesp-* "$stage/tools/"
else
  cargo build --release --bin gvesp
  case "$(uname -s)" in
    Linux) cp target/release/gvesp "$stage/tools/gvesp-linux-x86_64" ;;
    Darwin) cp target/release/gvesp "$stage/tools/gvesp-macos" ;;
    *) cp target/release/gvesp.exe "$stage/tools/gvesp-windows-x86_64.exe" ;;
  esac
fi
chmod +x "$stage/make-esp.sh" "$stage"/tools/gvesp-linux-x86_64 "$stage"/tools/gvesp-macos 2>/dev/null || true
out=$PWD/dist/$name.zip
rm -f "$out"
# the archive is compressed already: stored as it is
(cd "$stage" && zip -q -X -r -n .xz "$out" EFI gvwin-data.tar.xz README.txt make-esp.sh make-esp.ps1 tools)
echo "$out: $(wc -c < "$out") bytes"
