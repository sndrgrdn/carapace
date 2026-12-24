#!/usr/bin/env bash
# Builds, Developer-ID signs (with secure timestamp), notarizes, staples, and verifies a
# shipping Carapace-<version>.zip, its .sha256, and the Homebrew cask under dist/.
# Usage: scripts/package-release.sh <version>
set -euo pipefail
cd "$(dirname "$0")/.."

version="${1:?usage: scripts/package-release.sh <version>}"
version="${version#v}"
profile="${NOTARYTOOL_PROFILE:-CarapaceNotary}"
identity="${DEVELOPER_ID_APPLICATION:-$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application:[^"]*\)".*/\1/p' | head -1)}"
[[ -n "$identity" ]] || { echo "no Developer ID Application identity; set DEVELOPER_ID_APPLICATION" >&2; exit 1; }
team_id="${DEVELOPER_TEAM_ID:-$(printf '%s' "$identity" | sed -n 's/.*(\([A-Z0-9]\{10\}\))$/\1/p')}"
[[ -n "$team_id" ]] || { echo "could not extract 10-character Apple Team ID from '$identity'; set DEVELOPER_TEAM_ID" >&2; exit 1; }
bundle_id="$(plutil -extract CFBundleIdentifier raw -o - Resources/Info.plist)"
build="$(git rev-list --count HEAD)"
APP=build/Carapace.app
zip="Carapace-$version.zip"

echo "==> Building and signing Carapace $version ($build) with $identity"
VERSION="$version" BUILD="$build" IDENTITY="$identity" TIMESTAMP=--timestamp scripts/bundle.sh
codesign --verify --deep --strict "$APP"

mkdir -p dist
rm -f dist/Carapace-*.zip dist/Carapace-*.zip.sha256 dist/carapace.rb
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
echo "==> Notarizing with profile $profile"
ditto -c -k --keepParent "$APP" "$tmp/upload.zip"
xcrun notarytool submit "$tmp/upload.zip" --keychain-profile "$profile" --wait --output-format json >"$tmp/result.json"
id="$(plutil -extract id raw -o - "$tmp/result.json")"
if [[ "$(plutil -extract status raw -o - "$tmp/result.json")" != Accepted ]]; then
    xcrun notarytool log "$id" --keychain-profile "$profile" >&2 || true
    echo "Apple did not accept submission $id" >&2
    exit 1
fi
xcrun stapler staple "$APP"

ditto -c -k --keepParent "$APP" "dist/$zip"
(cd dist && shasum -a 256 "$zip" >"$zip.sha256")
sed -e "s/@VERSION@/$version/" -e "s/@SHA256@/$(cut -d ' ' -f 1 "dist/$zip.sha256")/" scripts/carapace.rb.template >dist/carapace.rb
! grep -q '@[A-Z0-9_]*@' dist/carapace.rb || { echo "dist/carapace.rb has an unfilled placeholder" >&2; exit 1; }

echo "==> Checking the shipping zip"
ditto -x -k "dist/$zip" "$tmp/unpacked"
shipped="$tmp/unpacked/Carapace.app"
codesign --verify --deep --strict -R="anchor apple generic and certificate leaf[subject.OU] = \"$team_id\" and identifier \"$bundle_id\"" "$shipped"
[[ "$(spctl --assess --type execute --verbose=2 "$shipped" 2>&1)" == *"source=Notarized Developer ID"* ]] || { echo "Gatekeeper does not see a notarized Developer ID app in dist/$zip" >&2; exit 1; }
[[ "$("$shipped/Contents/MacOS/carapace" --version)" == "carapace $version ($build)" ]] || { echo "the carapace in dist/$zip does not report version $version ($build)" >&2; exit 1; }
echo "==> dist/$zip ($(du -h "dist/$zip" | cut -f 1)), Carapace $version build $build"
