#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
out=${MIXWORK_OUTPUT_DIR:-output/desktop-v0.20}
mkdir -p "$out"
staging=$(mktemp -d "${TMPDIR:-/tmp}/mixwork-mac.XXXXXXXX")
trap 'rm -rf "$staging"' EXIT
targets="${CARGO_TARGET_DIR:-src-tauri/target}"
case "${1:-}" in
  --universal)
    for cpu in aarch64 x86_64; do
      cargo build --release --locked --manifest-path src-tauri/Cargo.toml --target "$cpu-apple-darwin"
    done
    binary="$targets/universal-mixwork"
    lipo -create "$targets/aarch64-apple-darwin/release/mixwork" "$targets/x86_64-apple-darwin/release/mixwork" -output "$binary"
    ;;
  --package-only) binary="${MIXWORK_MAC_BINARY:-$targets/release/mixwork}" ;;
  "") cargo build --release --locked --manifest-path src-tauri/Cargo.toml
      binary="$targets/release/mixwork" ;;
  *) echo "Usage: $0 [--universal | --package-only]" >&2; exit 2 ;;
esac
arch=$(lipo -archs "$binary")
if [[ $arch == *" "* ]]; then arch=universal; fi
app="$staging/MixWork.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$binary" "$app/Contents/MacOS/MixWork"
cp src-tauri/icons/icon.icns "$app/Contents/Resources/MixWork.icns"
cp web/lucide-LICENSE.txt "$app/Contents/Resources/"
version=$(plutil -extract version raw -o - src-tauri/tauri.conf.json)
identifier=$(plutil -extract identifier raw -o - src-tauri/tauri.conf.json)
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>MixWork</string>
<key>CFBundleIconFile</key><string>MixWork.icns</string>
<key>CFBundleName</key><string>MixWork</string>
<key>CFBundleDisplayName</key><string>MixWork</string>
<key>CFBundleIdentifier</key><string>$identifier</string>
<key>CFBundleVersion</key><string>$version</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
<key>CFBundleDevelopmentRegion</key><string>zh_CN</string>
<key>NSHighResolutionCapable</key><true/>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSPrincipalClass</key><string>NSApplication</string>
<key>NSDownloadsFolderUsageDescription</key><string>将你选择的成果副本和操作记录保存到下载目录。</string>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign "${MIXWORK_SIGN_IDENTITY:--}" "$app"
codesign --verify --strict "$app"
ditto "$app" "$out/MixWork.app"
if [[ "${MIXWORK_SKIP_DMG:-}" != 1 ]]; then
  ln -s /Applications "$staging/Applications"
  hdiutil create -quiet -ov -fs HFS+ -volname MixWork -srcfolder "$staging" -format UDZO "$out/MixWork-macOS-$arch.dmg"
  hdiutil verify -quiet "$out/MixWork-macOS-$arch.dmg"
fi
