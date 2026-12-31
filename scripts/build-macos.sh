#!/usr/bin/env bash
# Builds the macOS client for Apple silicon and Intel.
#   MPX_BUILD_DIR      work folder. codesign refuses files in folders that iCloud
#                      or a similar service keeps in sync. (default: build/)
#   MPX_SIGN_IDENTITY  a code signing identity (default: ad-hoc)
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD version=$(sed -n 's/^version = "\([0-9.]*\)".*/\1/p' Cargo.toml) build=$(awk -F. '{print $1*10000+$2*100+$3}' <<< "$version") identity=${MPX_SIGN_IDENTITY:--}
work=${MPX_BUILD_DIR:-$root/build}/macos; mkdir -p "$work" dist
rsync -a --delete --exclude build --exclude .dart_tool --exclude ephemeral client/ "$work/client/"
for arch in arm64 amd64; do ./scripts/build-core.sh darwin $arch "$work/core-$arch"; done
(cd "$work/client" && flutter build macos --release --build-name="$version" --build-number="$build" --dart-define=MPX_VERSION="$version")
rm -rf "$work/stage"; mkdir -p "$work/stage"
app="$work/stage/MPX Fleet.app"
ditto "$work/client/build/macos/Build/Products/Release/MPX Fleet.app" "$app"
lipo -create "$work/core-arm64/mpx-fleet" "$work/core-amd64/mpx-fleet" -output "$app/Contents/Resources/mpx-fleet"
cp LICENSE "$app/Contents/Resources/LICENSE.txt"
strip -S "$app/Contents/MacOS/MPX Fleet" # debug symbols hold the paths of this computer
xattr -cr "$app"
sign=(codesign --force --sign "$identity")
[[ $identity != "Developer ID"* ]] || sign+=(--options runtime --timestamp)
"${sign[@]}" "$app/Contents/Resources/mpx-fleet"
"${sign[@]}" --deep --entitlements client/macos/Runner/Release.entitlements "$app"
codesign --verify --deep --strict "$app"
ln -s /Applications "$work/stage/Applications"
dmg=$root/dist/MPX-Fleet-$version-macOS.dmg
hdiutil create -quiet -ov -volname "MPX Fleet" -srcfolder "$work/stage" -format UDZO "$dmg"
hdiutil verify -quiet "$dmg"
ls -l "$dmg"
