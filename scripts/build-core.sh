#!/usr/bin/env bash
# Builds a program for one system:
#   build-core.sh <windows|darwin|linux|android> <amd64|arm64|arm> <output folder> [mpx-fleet|mpx-exit|mpx-provision]
# MPX_CLIENT_KEY is the key official clients sign with (docs/BUILD.zh-CN.md);
# without it, or the file ~/.mpx-fleet-client-key, mpx-fleet cannot read any
# subscription.
# Needs the Rust target, for Linux and Windows cargo-zigbuild and zig, and for
# Android ANDROID_NDK_HOME.
set -euo pipefail
os=$1 arch=$2 program=${4:-mpx-fleet}; mkdir -p "$3"; out=$(cd "$3" && pwd)
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
if [[ $program = mpx-fleet ]]; then
    [[ -n ${MPX_CLIENT_KEY:-} || ! -r ~/.mpx-fleet-client-key ]] || MPX_CLIENT_KEY=$(cat ~/.mpx-fleet-client-key)
    if [[ -n ${MPX_CLIENT_KEY:-} ]]; then
        halves=$(MPX_CLIENT_KEY=$MPX_CLIENT_KEY cargo run -q --example ask halves) && export ${halves?}
    else
        unset MPX_CLIENT_KEY_A MPX_CLIENT_KEY_B; echo "warning: no client key, this client cannot read subscriptions" >&2
    fi
fi
case $arch in amd64) cpu=x86_64 ;; arm64) cpu=aarch64 ;; arm) cpu=armv7 ;; esac
ext='' build=build flags="--remap-path-prefix=$HOME=/home --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo" # no paths of this computer inside
case $os in
    linux) target=$cpu-unknown-linux-musl build=zigbuild ;; # static, for every distribution
    darwin) target=$cpu-apple-darwin; export MACOSX_DEPLOYMENT_TARGET=12.0 ;;
    windows)
        ext=.exe build=zigbuild
        [[ $arch = amd64 ]] && target=$cpu-pc-windows-gnu || target=$cpu-pc-windows-gnullvm
        ;;
    android)
        target=$cpu-linux-android; [[ $arch != arm ]] || target=armv7-linux-androideabi
        tools=$(echo "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin)
        cc=$tools/${target/armv7-/armv7a-}24-clang name=${target//-/_}
        export "CC_$name=$cc" "AR_$name=$tools/llvm-ar" "CARGO_TARGET_$(tr a-z A-Z <<< "$name")_LINKER=$cc"
        flags+=" -Clink-arg=-Wl,-z,max-page-size=16384"
        ;;
esac
RUSTFLAGS=$flags cargo "$build" --release --target "$target" $([[ $program = mpx-provision ]] && echo "-p mpx-provision" || echo "--bin $program")
# An Android app may only run files with a name like a library.
cp "$CARGO_TARGET_DIR/$target/release/$program$ext" "$out/$([[ $os = android ]] && echo libmpxfleet.so || echo "$program$ext")"
