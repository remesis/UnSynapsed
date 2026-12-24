#!/bin/bash
# Wrap the release executable and its widgets in an app bundle.
# Usage: macos/bundle.sh [OUTPUT.app]
# Run `cargo build --release` first. Needs only the Xcode Command Line Tools.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
app=${1:-$root/target/release/UnSynapsed.app}
binary=${UNSYNAPSED_BINARY:-$root/target/release/UnSynapsed}
version=$(sed -n '/^name = "unsynapsed"$/,/^version/s/^version = "\(.*\)"/\1/p' "$root/Cargo.toml")
identifier=${UNSYNAPSED_BUNDLE_ID:-io.github.remesis.UnSynapsed}
arch=$(lipo -archs "$binary")
widgets=PlugIns/UnSynapsedWidgets.appex

if [[ -e "$app" ]]; then
  echo "$app already exists. Move it first." >&2
  exit 1
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
contents="$work/UnSynapsed.app/Contents"
mkdir -p "$contents"/{MacOS,Resources} "$contents/$widgets/Contents/MacOS" "$work/AppIcon.iconset"

cp "$binary" "$contents/MacOS/UnSynapsed"
cp "$root/LICENSE" "$contents/Resources/"
for size in 16 32 128 256; do
  sips -z $size $size "$root/assets/sidewinder.png" \
    --out "$work/AppIcon.iconset/icon_${size}x${size}.png" >/dev/null
done
cp "$work/AppIcon.iconset/icon_32x32.png" "$work/AppIcon.iconset/icon_16x16@2x.png"
cp "$work/AppIcon.iconset/icon_256x256.png" "$work/AppIcon.iconset/icon_128x128@2x.png"
iconutil -c icns "$work/AppIcon.iconset" -o "$contents/Resources/AppIcon.icns"

xcrun swiftc -O -target "$arch-apple-macos14.0" -parse-as-library -application-extension \
  -module-name UnSynapsedWidgets "$root/macos/Widgets.swift" \
  -Xlinker -e -Xlinker _NSExtensionMain \
  -o "$contents/$widgets/Contents/MacOS/UnSynapsedWidgets"

plist() {
  cat <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
	<key>CFBundleName</key><string>UnSynapsed</string>
	<key>CFBundleExecutable</key><string>$1</string>
	<key>CFBundleIdentifier</key><string>$2</string>
	<key>CFBundlePackageType</key><string>$3</string>
	<key>CFBundleShortVersionString</key><string>$version</string>
	<key>CFBundleVersion</key><string>${UNSYNAPSED_BUILD:-1}</string>
	<key>CFBundleSupportedPlatforms</key><array><string>MacOSX</string></array>
$4
</dict>
</plist>
PLIST
}
plist UnSynapsed "$identifier" APPL "	<key>CFBundleIconFile</key><string>AppIcon</string>
	<key>NSHighResolutionCapable</key><true/>" >"$contents/Info.plist"
plist UnSynapsedWidgets "$identifier.widgets" 'XPC!' "	<key>LSMinimumSystemVersion</key><string>14.0</string>
	<key>NSExtension</key><dict>
		<key>NSExtensionPointIdentifier</key><string>com.apple.widgetkit-extension</string>
	</dict>" >"$contents/$widgets/Contents/Info.plist"
plutil -lint "$contents/Info.plist" "$contents/$widgets/Contents/Info.plist"

# Ad-hoc signatures run on this Mac. Sign from the inside out.
sign=${UNSYNAPSED_SIGN_IDENTITY:--}
codesign --force --sign "$sign" --entitlements "$root/macos/Widgets.entitlements" "$contents/$widgets"
codesign --force --sign "$sign" "$work/UnSynapsed.app"
codesign --verify --deep --strict "$work/UnSynapsed.app"
mkdir -p "$(dirname "$app")"
mv "$work/UnSynapsed.app" "$app"
echo "Built $app"
