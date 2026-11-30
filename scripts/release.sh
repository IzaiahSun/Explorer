#!/bin/zsh
# Builds WinExplorer.app, signs it with the Developer ID certificate (hardened runtime),
# notarizes and staples it, zips it, and publishes it as GitHub release v<version>.
# The in-app updater downloads that zip.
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
[[ -n $sign_id ]] || { echo "No Developer ID Application certificate found" >&2; exit 1; }

cargo build --release
rm -rf dist && mkdir -p dist
target/release/winexplorer --bundle "$app" >/dev/null

echo "Signing with: $sign_id"
codesign --force --deep --options runtime --timestamp \
  --entitlements scripts/entitlements.plist -s "$sign_id" "$app"
codesign --verify --strict --deep "$app"

echo "Notarizing (profile $profile)…"
ditto -c -k --keepParent "$app" dist/notarize.zip
xcrun notarytool submit dist/notarize.zip --keychain-profile "$profile" --wait
xcrun stapler staple "$app"
spctl --assess --type execute -vv "$app"

rm -f dist/notarize.zip
ditto -c -k --keepParent "$app" "$zip"
echo "built $zip"

[[ ${1:-} == --dry-run ]] && exit 0
if gh release view "v${version}" >/dev/null 2>&1; then
  gh release upload "v${version}" "$zip" --clobber
else
  gh release create "v${version}" "$zip" --title "WinExplorer ${version}" --generate-notes
fi
