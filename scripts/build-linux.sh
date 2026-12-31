#!/usr/bin/env bash
# Builds everything that runs on Linux into dist/, for amd64 and arm64: the
# exit, MPX Provision, the client, and the two install scripts.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p dist; version=$(sed -n 's/^version = "\([0-9.]*\)".*/\1/p' Cargo.toml)
sum() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }
for arch in amd64 arm64; do
    for p in mpx-fleet mpx-exit mpx-provision; do
        ./scripts/build-core.sh linux "$arch" dist/core $p; mv dist/core/$p "dist/$p-linux-$arch"
    done
    rmdir dist/core
done
for name in exit provision; do
    python3 - "$name" "$version" "$(sum dist/mpx-$name-linux-amd64 | cut -d' ' -f1)" "$(sum dist/mpx-$name-linux-arm64 | cut -d' ' -f1)" <<'P'
import sys
name, version, amd64, arm64 = sys.argv[1:]
common = open("scripts/common.sh").read().split("\n", 1)[1].strip("\n")
s = open(f"scripts/install-{name}.sh").read()
for a, b in (("@@COMMON@@", common), ("@@VERSION@@", version), ("@@SHA256_amd64@@", amd64), ("@@SHA256_arm64@@", arm64)):
    s = s.replace(a, b)
assert "@@" not in s
open(f"dist/install-{name}.sh", "w").write(s)
P
    bash -n "dist/install-$name.sh"; chmod +x "dist/install-$name.sh"
done
ls -l dist
