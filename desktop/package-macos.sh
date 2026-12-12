#!/bin/bash
# Standalone build, deliberately independent of the Companion installation.
set -euo pipefail
cd "$(dirname "$0")/../.."
[[ "$(uname -s)" == Darwin ]] || { echo "Requires macOS" >&2; exit 1; }
node scripts/version-lockstep.mjs --check
version="$(node -p "require('./companion/package.json').version")"
arch="$(uname -m)"
cargo build --locked --release --manifest-path rust/desktop/Cargo.toml --bin cmspark-native --target-dir rust/desktop/target
mkdir -p dist-package
out="$(mktemp -d "$PWD/dist-package/Native-$version-$arch.XXXXXX")"
app="$out/CMspark Native.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 rust/desktop/target/release/cmspark-native "$app/Contents/MacOS/CMsparkNative"
iconutil -c icns chrome-extension/assets/CMspark.iconset -o "$app/Contents/Resources/CMspark.icns"
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>CMspark Native</string>
<key>CFBundleDisplayName</key><string>CMspark Native</string>
<key>CFBundleIdentifier</key><string>io.cmspark.native</string>
<key>CFBundleExecutable</key><string>CMsparkNative</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>CFBundleIconFile</key><string>CMspark</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSPrincipalClass</key><string>NSApplication</string>
</dict></plist>
EOF
plutil -lint "$app/Contents/Info.plist"
lipo "$app/Contents/MacOS/CMsparkNative" -verify_arch "$arch"
codesign --force --sign - --options runtime "$app"
codesign --verify --strict --deep "$app"
archive="$out/CMspark-Native-v$version-$arch.zip"
ditto -c -k --keepParent "$app" "$archive"
unzip -tq "$archive"
shasum -a 256 "$archive"
echo "$out"
