#!/usr/bin/env bash
# Builds build/Carapace.app from Blood binaries and signs it with Developer ID
# (or a local signing certificate) so macOS TCC permission grants carry over.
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
  blood build carapace_cli.main --release --lto=thin --opt=s -o build/carapace
  blood build carapace_daemon.main --release --lto=thin --opt=s -o build/carapace-daemon
else
  blood build carapace_cli.main --dev -o build/carapace
  blood build carapace_daemon.main --dev -o build/carapace-daemon
fi

APP=build/Carapace.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp build/carapace "$APP/Contents/MacOS/carapace"
cp build/carapace-daemon "$APP/Contents/MacOS/carapace-daemon"
cp Resources/Info.plist "$APP/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$VERSION" "$APP/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$BUILD" "$APP/Contents/Info.plist"

ICON_OUT="$(mktemp -d)"
trap 'rm -rf "$ICON_OUT"' EXIT
xcrun actool "$PWD/Resources/Carapace.icon" --compile "$ICON_OUT" --platform macosx --minimum-deployment-target "$MACOSX_DEPLOYMENT_TARGET" \
  --app-icon Carapace --include-all-app-icons --output-partial-info-plist "$ICON_OUT/partial.plist" >/dev/null
cp "$ICON_OUT/Assets.car" "$ICON_OUT/Carapace.icns" "$APP/Contents/Resources/"
if [[ -f Resources/carapace-relic.png ]]; then
  cp Resources/carapace-relic.png "$APP/Contents/Resources/carapace-relic.png"
fi
if [[ -f Resources/carapace-splash-bg.jpg ]]; then
  cp Resources/carapace-splash-bg.jpg "$APP/Contents/Resources/carapace-splash-bg.jpg"
fi
if [[ -d Resources/Fonts ]]; then
  cp -R Resources/Fonts "$APP/Contents/Resources/Fonts"
fi
plutil -replace CFBundleIconFile -string Carapace "$APP/Contents/Info.plist"
plutil -replace CFBundleIconName -string Carapace "$APP/Contents/Info.plist"

sign() { codesign --force --options runtime "$TIMESTAMP" --sign "$IDENTITY" "${@:2}" "$1"; }
sign "$APP/Contents/MacOS/carapace" --identifier "$BUNDLE_ID.cli"
sign "$APP"
echo "built $APP ($CONFIG, $VERSION build $BUILD)"
