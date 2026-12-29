#!/bin/sh
# Packs the plugin for the upload page of Xboard.
set -eu
cd "$(dirname "$0")"; mkdir -p ../dist
out=../dist/mpx-fleet-xboard-$(sed -n 's/.*"version": "\([0-9.]*\)",.*/\1/p' MpxFleet/config.json | head -1).zip
rm -f "$out"; zip -qrX "$out" MpxFleet -x '*.DS_Store'; echo "$out"
