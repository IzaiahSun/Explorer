#!/bin/zsh
# Builds WinExplorer.app for this Mac's CPU, zips it, and publishes a GitHub release
# tagged with the version in Cargo.toml. The in-app updater downloads that zip.
#
#   scripts/release.sh            # build + create release v<version>
#   scripts/release.sh --dry-run  # only build the zip into dist/
set -euo pipefail
cd "${0:A:h}/.."

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m); [[ $arch == arm64 ]] && arch=aarch64
zip="dist/WinExplorer-${version}-macos-${arch}.zip"

cargo build --release
rm -rf dist && mkdir -p dist
target/release/winexplorer --bundle dist/WinExplorer.app >/dev/null
codesign --force --deep -s - dist/WinExplorer.app
ditto -c -k --keepParent dist/WinExplorer.app "$zip"
echo "built $zip"

[[ ${1:-} == --dry-run ]] && exit 0
gh release create "v${version}" "$zip" --title "WinExplorer ${version}" --generate-notes
