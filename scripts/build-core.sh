#!/usr/bin/env bash
# Builds the programs of a device for one system:
#   build-core.sh <windows|darwin|linux|android> <amd64|arm64|arm> <output folder>
# MPX_CLIENT_KEY is the key official clients sign with (docs/BUILD.zh-CN.md);
# without it, or the file ~/.mpx-fleet-client-key, the client cannot read any
# subscription.
# Android needs ANDROID_NDK_HOME, because looking up names there needs cgo.
set -euo pipefail
os=$1 arch=$2; mkdir -p "$3"; out=$(cd "$3" && pwd)
cd "$(dirname "$0")/../engine"
version=$(cat ../VERSION)
commit=$(git describe --always --dirty --abbrev=12 --exclude='*' 2>/dev/null || echo unknown)
[[ -n ${MPX_CLIENT_KEY:-} || ! -r ~/.mpx-fleet-client-key ]] || MPX_CLIENT_KEY=$(cat ~/.mpx-fleet-client-key)
if [[ -n ${MPX_CLIENT_KEY:-} ]]; then key=$(GOOS= GOARCH= MPX_CLIENT_KEY=$MPX_CLIENT_KEY go run ./cmd/mpx-ask halves)
else key=; echo "warning: no client key, this client cannot read subscriptions" >&2; fi
export GOOS=$os GOARCH=$arch CGO_ENABLED=0
ext='' gui=''
case $os in
    windows) ext=.exe gui='-H windowsgui' ;; # no console window
    darwin) export CGO_ENABLED=1; [[ $arch = amd64 ]] && export CC="clang -arch x86_64 -mmacosx-version-min=12.0" || export CC="clang -arch arm64 -mmacosx-version-min=12.0" ;;
    android)
        case $arch in arm64) target=aarch64-linux-android24 ;; amd64) target=x86_64-linux-android24 ;; arm) target=armv7a-linux-androideabi24; export GOARM=7 ;; esac
        CC=$(echo "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin/$target-clang)
        export CGO_ENABLED=1 CC
        ;;
esac
# An Android app may only run files with a name like a library.
go build -trimpath -buildvcs=false -ldflags "-s -w $gui $key -X github.com/Dsd1001/mpx-fleet/engine/multipath.Version=$version -X github.com/Dsd1001/mpx-fleet/engine/multipath.SourceID=$commit" -o "$out/$([[ $os = android ]] && echo libmpxfleet.so || echo "mpx-fleet$ext")" ./cmd/mpx-fleet
