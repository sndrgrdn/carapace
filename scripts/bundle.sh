#!/usr/bin/env bash
# Builds build/GaryWM.app from Blood binaries and signs it with the same
# certificate policy as Rust Gary WM so macOS TCC permission grants carry over.
# Usage: scripts/bundle.sh [--debug]
set -euo pipefail
cd "$(dirname "$0")/.."

developer_id() {
  security find-identity -v -p codesigning 2>/dev/null \
    | awk -F'"' '/"Developer ID Application: / && !found { print $2; found = 1 }' || true
}

VERSION="${VERSION:-0.1}"
BUILD="${BUILD:-1}"
IDENTITY="${IDENTITY:-$(developer_id)}"
IDENTITY="${IDENTITY:-Sander Local Signing}"
TIMESTAMP="${TIMESTAMP:---timestamp=none}"
CONFIG=release
[[ "${1:-}" == "--debug" ]] && CONFIG=debug

MACOSX_DEPLOYMENT_TARGET="$(plutil -extract LSMinimumSystemVersion raw -o - Resources/Info.plist)"
BUNDLE_ID="$(plutil -extract CFBundleIdentifier raw -o - Resources/Info.plist)"
export MACOSX_DEPLOYMENT_TARGET

mkdir -p build
if [[ "$CONFIG" == release ]]; then
  blood build gary_wm_cli.main --release --lto=thin --opt=s -o build/gary-wm
  blood build gary_wm_daemon.main --release --lto=thin --opt=s -o build/gary-wm-daemon
else
  blood build gary_wm_cli.main --dev -o build/gary-wm
  blood build gary_wm_daemon.main --dev -o build/gary-wm-daemon
fi

APP=build/GaryWM.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp build/gary-wm "$APP/Contents/MacOS/gary-wm"
cp build/gary-wm-daemon "$APP/Contents/MacOS/gary-wm-daemon"
cp Resources/Info.plist "$APP/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$VERSION" "$APP/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$BUILD" "$APP/Contents/Info.plist"

ICON_OUT="$(mktemp -d)"
trap 'rm -rf "$ICON_OUT"' EXIT
xcrun actool "$PWD/Resources/GaryWM.icon" --compile "$ICON_OUT" --platform macosx --minimum-deployment-target "$MACOSX_DEPLOYMENT_TARGET" \
  --app-icon GaryWM --include-all-app-icons --output-partial-info-plist "$ICON_OUT/partial.plist" >/dev/null
cp "$ICON_OUT/Assets.car" "$ICON_OUT/GaryWM.icns" "$APP/Contents/Resources/"
plutil -replace CFBundleIconFile -string GaryWM "$APP/Contents/Info.plist"
plutil -replace CFBundleIconName -string GaryWM "$APP/Contents/Info.plist"

sign() { codesign --force --options runtime "$TIMESTAMP" --sign "$IDENTITY" "${@:2}" "$1"; }
sign "$APP/Contents/MacOS/gary-wm" --identifier "$BUNDLE_ID.cli"
sign "$APP"
echo "built $APP ($CONFIG, $VERSION build $BUILD)"
