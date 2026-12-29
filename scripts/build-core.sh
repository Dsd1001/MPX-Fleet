#!/usr/bin/env bash
# Builds the programs of a device for one system:
#   build-core.sh <windows|darwin|linux|android> <amd64|arm64|arm> <output folder>
# Android needs ANDROID_NDK_HOME, because looking up names there needs cgo.
set -euo pipefail
os=$1 arch=$2; mkdir -p "$3"; out=$(cd "$3" && pwd)
cd "$(dirname "$0")/../engine"
version=$(cat ../VERSION)
commit=$(git describe --always --dirty --abbrev=12 --exclude='*' 2>/dev/null || echo unknown)
export GOOS=$os GOARCH=$arch CGO_ENABLED=0
pre='' ext='' gui=''
case $os in
    windows) ext=.exe gui='-H windowsgui' ;; # no console window
    darwin) export CGO_ENABLED=1; [[ $arch = amd64 ]] && export CC="clang -arch x86_64 -mmacosx-version-min=12.0" || export CC="clang -arch arm64 -mmacosx-version-min=12.0" ;;
    android)
        case $arch in arm64) target=aarch64-linux-android24 ;; amd64) target=x86_64-linux-android24 ;; arm) target=armv7a-linux-androideabi24; export GOARM=7 ;; esac
        CC=$(echo "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin/$target-clang)
        export CGO_ENABLED=1 CC
        pre=lib ext=.so ;; # an app may only run files with such a name
esac
name() { [[ $os = android ]] && echo "$pre${1//-/}$ext" || echo "$1$ext"; }
for program in mpx-fleet mpx-client; do
    go build -trimpath -buildvcs=false -ldflags "-s -w $gui -X github.com/Dsd1001/mpx-fleet/engine/multipath.Version=$version -X github.com/Dsd1001/mpx-fleet/engine/multipath.SourceID=$commit" -o "$out/$(name $program)" ./cmd/$program
done
