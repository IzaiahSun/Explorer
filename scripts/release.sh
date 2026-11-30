#!/bin/zsh
# Builds WinExplorer.app, signs it with the Developer ID certificate (hardened runtime),
# packs it into a DMG (drag to Applications) that is signed, notarized and stapled, and
# publishes the DMG plus a zip of the stapled app as GitHub release v<version>.
# People install from the DMG; the in-app updater downloads the zip.
#
#   scripts/release.sh             # everything
#   scripts/release.sh --dry-run   # build, sign and notarize, but don't publish
#
# Notarization reads saved credentials (once per Mac):
#   xcrun notarytool store-credentials explorer-notary --apple-id <id> --team-id 898238CZ9M
# Override with NOTARY_PROFILE=<name>, the certificate with SIGN_ID="Developer ID Application: …".
set -euo pipefail
cd "${0:A:h}/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m); [[ $arch == arm64 ]] && arch=aarch64
sign_id=${SIGN_ID:-$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -1)}
profile=${NOTARY_PROFILE:-explorer-notary}
app=dist/WinExplorer.app
zip="dist/WinExplorer-${version}-macos-${arch}.zip"
dmg="dist/WinExplorer-${version}-macos-${arch}.dmg"
[[ -n $sign_id ]] || { echo "No Developer ID Application certificate found" >&2; exit 1; }

cargo build --release
rm -rf dist && mkdir -p dist
target/release/winexplorer --bundle "$app" >/dev/null

echo "Signing with: $sign_id"
codesign --force --deep --options runtime --timestamp \
  --entitlements scripts/entitlements.plist -s "$sign_id" "$app"
codesign --verify --strict --deep "$app"

# The DMG: the app next to a link to /Applications.
stage=dist/dmg
mkdir -p "$stage"
ditto "$app" "$stage/WinExplorer.app"
ln -s /Applications "$stage/Applications"
hdiutil create -volname "WinExplorer ${version}" -srcfolder "$stage" -fs HFS+ -format UDZO -ov "$dmg" >/dev/null
rm -rf "$stage"
codesign --force --timestamp -s "$sign_id" "$dmg"

# Notarizing the DMG also covers the app inside, so both can be stapled.
echo "Notarizing (profile $profile)…"
xcrun notarytool submit "$dmg" --keychain-profile "$profile" --wait
xcrun stapler staple "$dmg"
xcrun stapler staple "$app"
spctl --assess --type open --context context:primary-signature -vv "$dmg"
spctl --assess --type execute -vv "$app"

ditto -c -k --keepParent "$app" "$zip"
echo "built $dmg"
echo "built $zip"

[[ ${1:-} == --dry-run ]] && exit 0
if gh release view "v${version}" >/dev/null 2>&1; then
  gh release upload "v${version}" "$dmg" "$zip" --clobber
else
  gh release create "v${version}" "$dmg" "$zip" --title "WinExplorer ${version}" --generate-notes
fi
