#!/usr/bin/env bash
# Builds the Android client. Needs flutter, the Android SDK and ANDROID_NDK_HOME.
#   MPX_BUILD_DIR     work folder (default: build/)
#   MPX_KEYSTORE      PKCS12 file with the key "mpx-fleet"; without it the debug key
#   MPX_KEY_PASSWORD  its password
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD version=$(sed -n 's/^version = "\([0-9.]*\)".*/\1/p' Cargo.toml) build=$(awk -F. '{print $1*10000+$2*100+$3}' <<< "$version")
work=${MPX_BUILD_DIR:-$root/build}/android; mkdir -p "$work" dist
rsync -a --delete --exclude build --exclude .dart_tool --exclude .gradle --exclude local.properties --exclude ephemeral client/ "$work/client/"
for t in arm64:arm64-v8a arm:armeabi-v7a amd64:x86_64; do
    ./scripts/build-core.sh android "${t%:*}" "$work/core"
    mkdir -p "$work/client/android/app/src/main/jniLibs/${t#*:}"
    mv "$work/core/libmpxfleet.so" "$work/client/android/app/src/main/jniLibs/${t#*:}/"
done
cd "$work/client"
flutter build apk --release --split-per-abi --target-platform android-arm64,android-arm,android-x64 --build-name="$version" --build-number="$build" --dart-define=MPX_VERSION="$version"
for abi in arm64-v8a armeabi-v7a x86_64; do
    cp "build/app/outputs/flutter-apk/app-$abi-release.apk" "$root/dist/MPX-Fleet-$version-Android-$abi.apk"
done
"$(ls -d "$ANDROID_HOME"/build-tools/* | tail -1)/apksigner" verify --print-certs "$root/dist/MPX-Fleet-$version-Android-arm64-v8a.apk" | head -2
ls -l "$root"/dist/*.apk
