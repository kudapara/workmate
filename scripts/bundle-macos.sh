#!/bin/sh
# Builds Workmate.app: the release binary with computer use and voice, plus the Pi agent, in one bundle.
#
# A bundle gives macOS something to name. Accessibility, Screen Recording and keychain access are
# then granted to "Workmate" alone, not to whichever terminal happened to launch the binary.
#
# Usage: scripts/bundle-macos.sh [output-dir]     (default: dist)
# Needs: the pinned Rust toolchain on PATH, and `cd pi && npm install --ignore-scripts` done once.
#
# Signing: with CODESIGN_IDENTITY set to a certificate name, the app is signed with it and macOS
# keeps its permissions across rebuilds. Without one it is signed ad hoc: it runs, but every
# rebuild is a new app to macOS, and the permissions must be granted again.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-"$root/dist"}
app="$out/Workmate.app"
version=$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)

[ -f "$root/pi/node_modules/.bin/pi" ] || { echo "Pi is not installed: run (cd pi && npm install --ignore-scripts) first." >&2; exit 1; }

(cd "$root" && cargo build --release -p workmate --features computer-use,voice)

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/pi"
cp "$root/target/release/workmate" "$app/Contents/MacOS/workmate"
# The agent, without its tests or the prebuilt helpers for other systems.
cp -R "$root/pi/node_modules" "$root/pi/package.json" "$app/Contents/Resources/pi/"
find "$app/Contents/Resources/pi/node_modules" -type d \( -name win32 -o -name linux \) -path '*/native/*' -prune -exec rm -rf {} +

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Workmate</string>
  <key>CFBundleDisplayName</key><string>Workmate</string>
  <key>CFBundleIdentifier</key><string>dev.workmate.app</string>
  <key>CFBundleExecutable</key><string>workmate</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version:-0.1.0}</string>
  <key>CFBundleVersion</key><string>${version:-0.1.0}</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Workmate listens while you hold the talk key or it sits in on a meeting, and turns what is said into text on this Mac.</string>
  <key>NSAudioCaptureUsageDescription</key><string>Workmate hears the other people on a call through the sound this Mac plays, to write down what they say. No audio is saved.</string>
  <key>NSCalendarsFullAccessUsageDescription</key><string>Workmate reads your calendar to offer to take notes as a meeting starts. It changes nothing.</string>
  <key>NSCalendarsUsageDescription</key><string>Workmate reads your calendar to offer to take notes as a meeting starts. It changes nothing.</string>
  <key>NSAppleEventsUsageDescription</key><string>Workmate's agent controls other apps when you ask it to.</string>
</dict>
</plist>
PLIST

# Code inside the bundle is signed first, then the bundle itself.
identity=${CODESIGN_IDENTITY:--}
find "$app/Contents/Resources" -type f \( -name '*.node' -o -name '*.dylib' \) -exec codesign --force --sign "$identity" {} \;
codesign --force --sign "$identity" --identifier dev.workmate.app "$app"
codesign --verify --strict "$app"

echo "Built $app"
[ "$identity" != "-" ] || echo "Signed ad hoc: grant Accessibility and Screen Recording again after each rebuild."
