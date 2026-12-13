#!/bin/bash
# Standalone build, deliberately independent of the Companion installation.
set -euo pipefail
cd "$(dirname "$0")/../.."
[[ "$(uname -s)" == Darwin ]] || { echo "Requires macOS" >&2; exit 1; }
if [[ $# -gt 1 || ($# == 1 && "$1" != --dmg) ]]; then
  echo "Usage: bash rust/desktop/package-macos.sh [--dmg]" >&2
  exit 2
fi
node scripts/version-lockstep.mjs --check
version="$(node -p "require('./companion/package.json').version")"
arch="$(uname -m)"
# whisper-rs-sys builds whisper.cpp, ggml and its embedded Metal library
# from the locked crate. CMake is only needed on the build machine.
if ! "${CMAKE:-cmake}" --version 2>/dev/null | awk '
    NR == 1 { split($3, v, "."); ok = v[1] == 3 && v[2] >= 25 }
    END { exit !ok }
'; then
  command -v uv >/dev/null || { echo "Install CMake 3.25–3.x or uv" >&2; exit 1; }
  cmake_bin="$(uv run --no-project --with 'cmake>=3.25,<4' python -c 'import cmake; print(cmake.CMAKE_BIN_DIR)')"
  export PATH="$cmake_bin:$PATH"
  export CMAKE="$cmake_bin/cmake"
fi
CMSPARK_NATIVE_VERSION="$version" cargo build --locked --release --features standalone --manifest-path rust/desktop/Cargo.toml --bin cmspark-native --target-dir rust/desktop/target
mkdir -p dist-package
out="$(mktemp -d "$PWD/dist-package/Native-$version-$arch.XXXXXX")"
app="$out/CMspark Native.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 rust/desktop/target/release/cmspark-native "$app/Contents/MacOS/CMsparkNative"
install -m 644 rust/desktop/whisper-licenses.txt "$app/Contents/Resources/whisper-licenses.txt"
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
<key>NSSpeechRecognitionUsageDescription</key><string>选择系统语音识别后，CMspark 在本机将你提交的语音转换为文字。</string>
<key>NSMicrophoneUsageDescription</key><string>CMspark 使用麦克风录制并转写你开始的会议。</string>
<key>NSAudioCaptureUsageDescription</key><string>CMspark 录制并转写你选择的会议声音。</string>
<key>NSScreenCaptureUsageDescription</key><string>CMspark 录制你为视频会议选择的窗口或屏幕。</string>
</dict></plist>
EOF
plutil -lint "$app/Contents/Info.plist" rust/desktop/macos.entitlements
lipo "$app/Contents/MacOS/CMsparkNative" -verify_arch "$arch"
libraries="$(otool -L "$app/Contents/MacOS/CMsparkNative")"
if ! awk 'NR > 1 { n++; if ($1 !~ /^\/(System\/Library|usr\/lib)\// || $1 ~ /\/\.\.\//) { print "Unexpected library: " $1; bad=1 } } END { exit (bad || !n) }' <<< "$libraries" >&2; then
  echo "The standalone binary must link only macOS system libraries" >&2
  exit 1
fi
codesign --force --sign - --options runtime --entitlements rust/desktop/macos.entitlements "$app"
codesign --verify --strict --deep "$app"
if [[ "$(codesign -d --entitlements - --xml "$app" | plutil -extract 'com\.apple\.security\.device\.audio-input' raw -expect bool -)" != true ]]; then
  echo "Signed app is missing the audio input entitlement" >&2
  exit 1
fi
archive="$out/CMspark-Native-v$version-$arch.zip"
# The bundle has no resource forks. Exclude per-machine AppleDouble entries
# so the desktop updater can require a closed set of signed bundle paths.
ditto -c -k --norsrc --keepParent "$app" "$archive"
unzip -tq "$archive"
(cd "$out" && shasum -a 256 "${archive##*/}" | tee "${archive##*/}.sha256")
if [[ $# == 1 ]]; then
  stage="$out/disk"
  image="$out/CMspark-Native-v$version-$arch.dmg"
  mkdir "$stage"
  ditto "$app" "$stage/CMspark Native.app"
  ln -s /Applications "$stage/Applications"
  hdiutil create -volname "CMspark Native" -srcfolder "$stage" -format UDZO "$image"
  hdiutil verify "$image"
  shasum -a 256 "$image"
fi
echo "$out"
