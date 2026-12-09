#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

scratch=$(mktemp -d "${TMPDIR:-/tmp}/sweeper-icon.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
iconset="$scratch/Sweeper.iconset"
mkdir "$iconset"
swift -module-cache-path "$scratch/swift-cache" scripts/render-icon.swift "$iconset"
iconutil -c icns "$iconset" -o "$scratch/Sweeper.icns"
install -m 644 "$iconset/icon_128x128.png" assets/macos/Sweeper-128.png
install -m 644 "$iconset/icon_512x512@2x.png" assets/macos/Sweeper-1024.png
install -m 644 "$scratch/Sweeper.icns" assets/macos/Sweeper.icns
