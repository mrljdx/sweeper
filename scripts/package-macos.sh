#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

[[ $(uname -s) == Darwin ]] || { echo '此脚本需要 macOS。' >&2; exit 1; }
output="$PWD/target/release"
cargo build --locked --release --bin sweeper --target-dir "$PWD/target"
version=$(awk -F '"' '/^version = "/ {print $2; exit}' Cargo.toml)
[[ -n "$version" ]] || { echo 'Cargo.toml 缺少软件版本。' >&2; exit 1; }

stage=$(mktemp -d "$output/.sweeper-package.XXXXXXXX")
dest="$output/Sweeper.app"
cleanup() {
    if [[ -d "$stage/previous.app" && ! -e "$dest" ]]; then
        mv "$stage/previous.app" "$dest" || return 1
    fi
    rm -rf "$stage"
}
trap cleanup EXIT
bundle="$stage/Sweeper.app"
contents="$bundle/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
install -m 755 "$output/sweeper" "$contents/MacOS/sweeper"
install -m 644 assets/macos/Sweeper.icns "$contents/Resources/Sweeper.icns"
install -m 644 assets/macos/Info.plist "$contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $version" "$contents/Info.plist"
plutil -lint "$contents/Info.plist"
codesign --force --sign - --timestamp=none "$bundle"
codesign --verify --strict --verbose=2 "$bundle"

# ditto can leave old resources in a previously generated (signed) bundle.
# Publish the complete verified directory, rolling back if the final rename fails.
if [[ -e "$dest" || -L "$dest" ]]; then
    if [[ -L "$dest" || $(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$dest/Contents/Info.plist") != dev.sweeper.desktop ]]; then
        echo "目标位置已被其他内容占用 $dest" >&2
        exit 1
    fi
    mv "$dest" "$stage/previous.app"
fi
mv "$bundle" "$dest"
echo "$dest"
