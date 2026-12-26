#!/bin/bash
# macOS package: a universal (Apple Silicon + Intel) GlobalView.app carrying the GVWin
# installation archive (Contents/Resources/gvwin-data.tar.xz, from scripts/make-payload.sh),
# unpacked into ~/Library/Application Support/gvwin-port on first run (docs/packaging.md).
#
#   scripts/package-macos.sh [PAYLOAD] [LABEL]
#
# PAYLOAD defaults to dist/gvwin-data.tar.xz, LABEL (the version in the file name) to the
# version in Cargo.toml.
set -euo pipefail
cd "$(dirname "$0")/.."
payload=${1:-dist/gvwin-data.tar.xz}
[ -s "$payload" ] || { echo "$payload: missing (scripts/build-disk.sh, then scripts/make-payload.sh)" >&2; exit 1; }
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"
for target in aarch64-apple-darwin x86_64-apple-darwin; do
  rustup target add "$target"
  cargo build --locked --release --target "$target" --bin gvwin
done
version=$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "gvwin"))')
label=${2:-$version}
app="$PWD/dist/GlobalView.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create target/aarch64-apple-darwin/release/gvwin target/x86_64-apple-darwin/release/gvwin -output "$app/Contents/MacOS/gvwin"
cp packaging/icon.icns "$app/Contents/Resources/icon.icns"
cp "$payload" "$app/Contents/Resources/gvwin-data.tar.xz"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>gvwin</string>
<key>CFBundleIdentifier</key><string>io.iblowmymind.gvwin-port</string>
<key>CFBundleName</key><string>GlobalView</string>
<key>CFBundleDisplayName</key><string>GlobalView</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>CFBundleIconFile</key><string>icon.icns</string>
<key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
# tar keeps the executable mode and bundle layout through CI artifact downloads
tar -czf "dist/gvwin-$label-macos-universal.tar.gz" -C dist GlobalView.app
echo "Built $app"
