#!/bin/sh
# Packs the plugin for the upload page of Xboard.
set -eu
cd "$(dirname "$0")"; mkdir -p ../dist
out=../dist/mpx-fleet-xboard-$(sed -n 's/.*"version": "\([0-9.]*\)",.*/\1/p' MpxFleet/config.json | head -1).zip
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
cp -R MpxFleet "$work/"; cp ../LICENSE "$work/MpxFleet/"
rm -f "$out"; (cd "$work" && zip -qrX plugin.zip MpxFleet -x '*.DS_Store'); mv "$work/plugin.zip" "$out"; echo "$out"
