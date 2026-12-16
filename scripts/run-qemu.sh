#!/bin/sh
# Boot a bare-metal GVWin disk image (scripts/build-uefi.sh) in QEMU with OVMF firmware.
#
#   scripts/run-qemu.sh [image] [--usb] [qemu options...]
#
# The PC has a PS/2 keyboard and mouse (click into the window to grab the mouse; Ctrl+Alt+G
# releases it); --usb adds a USB keyboard and mouse on an xHCI controller instead. The serial
# port (GVWin's log) goes to the terminal. OVMF is looked for where QEMU, Homebrew and the
# Linux distributions install it; OVMF_CODE / OVMF_VARS override.
set -e
here=$(cd "$(dirname "$0")/.." && pwd)
image=$here/target/gvwin-esp.img
case $1 in
  ""|-*) ;;
  *) image=$1; shift ;;
esac
usb=
if [ "$1" = --usb ]; then
  usb="-device qemu-xhci -device usb-kbd -device usb-mouse"
  shift
fi
for c in "$OVMF_CODE" /opt/homebrew/share/qemu/edk2-x86_64-code.fd /usr/local/share/qemu/edk2-x86_64-code.fd \
         /usr/share/qemu/edk2-x86_64-code.fd /usr/share/OVMF/OVMF_CODE.fd /usr/share/OVMF/OVMF_CODE_4M.fd \
         /usr/share/edk2/x64/OVMF_CODE.fd /usr/share/edk2/ovmf/OVMF_CODE.fd; do
  [ -n "$c" ] && [ -f "$c" ] && { code=$c; break; }
done
[ -n "$code" ] || { echo "OVMF firmware not found (set OVMF_CODE)" >&2; exit 1; }
vars=$here/target/ovmf-vars.fd
if [ ! -f "$vars" ]; then
  for v in "$OVMF_VARS" "$(dirname "$code")/edk2-i386-vars.fd" "$(dirname "$code")/OVMF_VARS.fd" "$(dirname "$code")/OVMF_VARS_4M.fd"; do
    [ -n "$v" ] && [ -f "$v" ] && { cp "$v" "$vars"; break; }
  done
fi
[ -f "$vars" ] || { echo "OVMF variable store not found (set OVMF_VARS)" >&2; exit 1; }
exec qemu-system-x86_64 -machine q35 -m 1024 \
  -drive if=pflash,format=raw,readonly=on,file="$code" -drive if=pflash,format=raw,file="$vars" \
  -drive format=raw,file="$image" $usb -serial stdio "$@"
