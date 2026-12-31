#!/usr/bin/env bash
# Builds the packages with the programs for other clients: one archive for each
# system, with docs/INTEGRATION.zh-CN.md. Android and macOS are built on a Mac.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\([0-9.]*\)".*/\1/p' Cargo.toml); work=$(mktemp -d); trap 'rm -rf "$work"' EXIT; mkdir -p dist
pack() { # name, then os arch folder ...
    local name=mpx-fleet-core-$version-$1 dir; shift
    dir=$work/$name; mkdir -p "$dir"
    while (($#)); do ./scripts/build-core.sh "$1" "$2" "$dir/$3"; shift 3; done
    cp docs/INTEGRATION.zh-CN.md LICENSE THIRD_PARTY_NOTICES.txt "$dir/"
    rm -f "$PWD/dist/$name".*
    case $name in *linux) COPYFILE_DISABLE=1 tar -C "$work" -czf "dist/$name.tar.gz" "$name" ;; *) (cd "$work" && zip -qrX "$OLDPWD/dist/$name.zip" "$name") ;; esac
}
pack linux linux amd64 amd64 linux arm64 arm64
pack windows windows amd64 amd64 windows arm64 arm64
if [[ $(uname) == Darwin ]]; then
    pack macos darwin arm64 arm64 darwin amd64 amd64
    pack android android arm64 jniLibs/arm64-v8a android arm jniLibs/armeabi-v7a android amd64 jniLibs/x86_64
fi
