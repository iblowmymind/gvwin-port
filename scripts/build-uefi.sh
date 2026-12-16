#!/bin/sh
# Build GVWin for bare-metal x86-64 UEFI PCs, and optionally a bootable disk image.
#
#   scripts/build-uefi.sh                          the program: target/x86_64-unknown-uefi/release/gvwin-uefi.efi
#   scripts/build-uefi.sh <gvwin-dir> [image] [gvesp options...]
#                                                  also a GPT disk image with an EFI system
#                                                  partition holding the program and the GVWin
#                                                  files (default image: target/gvwin-esp.img)
#
# Needs a nightly toolchain with the rust-src component (std is built for the UEFI target).
# The image boots in QEMU (scripts/run-qemu.sh) and can be written to a USB stick. See
# docs/baremetal.md.
set -e
here=$(cd "$(dirname "$0")/.." && pwd)
cd "$here"
toolchain=
if ! rustc --version | grep -q nightly; then
  toolchain=+nightly
fi
cargo $toolchain build -p gvwin-uefi --release --target x86_64-unknown-uefi -Zbuild-std=std,panic_abort
efi="$here/target/x86_64-unknown-uefi/release/gvwin-uefi.efi"
echo "UEFI program: $efi"
[ $# -ge 1 ] || exit 0
dir=$1
image=${2:-$here/target/gvwin-esp.img}
[ $# -ge 2 ] && shift 2 || shift 1
cargo build --release --bin gvesp
"$here/target/release/gvesp" --efi "$efi" --dir "$dir" --out "$image" "$@"
