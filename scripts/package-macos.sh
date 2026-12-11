#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

usage() {
    echo 'Usage: scripts/package-macos.sh [--dmg [--target aarch64-apple-darwin|x86_64-apple-darwin]]'
}
fail() { echo "$*" >&2; exit 1; }

dmg=false
target=
while (($#)); do
    case "$1" in
        --dmg) [[ $dmg == false ]] || { usage >&2; exit 2; }; dmg=true ;;
        --target)
            [[ -z $target && $# -ge 2 && $2 != -* ]] || { usage >&2; exit 2; }
            target=$2
            shift ;;
        --help|-h) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
    shift
done
[[ $dmg == true || -z $target ]] || { usage >&2; exit 2; }
[[ $(uname -s) == Darwin ]] || fail '此脚本需要 macOS。'
if [[ -z $target ]]; then
    target=$(rustc -vV | awk '$1 == "host:" {print $2}')
fi
case "$target" in
    aarch64-apple-darwin) arch=arm64 ;;
    x86_64-apple-darwin) arch=x86_64 ;;
    *) fail "不支持的 macOS 构建目标 $target" ;;
esac

export MACOSX_DEPLOYMENT_TARGET=13.0
version=$(awk -F '"' '/^\[/{pkg=($0=="[package]")} pkg && /^version[[:space:]]*=/ {print $2; exit}' Cargo.toml)
[[ -n $version ]] || fail 'Cargo.toml 缺少软件版本。'
cargo build --locked --release --bin sweeper --target-dir "$PWD/target" --target "$target"
binary="$PWD/target/$target/release/sweeper"

if [[ $dmg == true ]]; then
    output="$PWD/target/dist"
    name="Sweeper-$version-macos-$arch.dmg"
else
    output="$PWD/target/release"
    name=Sweeper.app
fi
mkdir -p "$output"
dest="$output/$name"
stage=$(mktemp -d "$output/.sweeper-package.XXXXXXXX")
mountpoint="$stage/mounted"
mounted=false
cleanup() {
    if [[ $mounted == true ]]; then
        /usr/bin/hdiutil detach "$mountpoint" >/dev/null || {
            echo "无法卸载镜像，临时目录已保留 $stage" >&2
            return 1
        }
    fi
    if [[ $dmg == false && -d "$stage/previous.app" && ! -e $dest && ! -L $dest ]]; then
        /bin/mv "$stage/previous.app" "$dest" || {
            echo "无法还原旧应用，原件已保留 $stage/previous.app" >&2
            return 1
        }
    fi
    /bin/rm -rf "$stage"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

bundle="$stage/payload/Sweeper.app"
contents="$bundle/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
install -m 755 "$binary" "$contents/MacOS/sweeper"
install -m 644 assets/macos/Sweeper.icns "$contents/Resources/Sweeper.icns"
install -m 644 LICENSE "$contents/Resources/LICENSE"
python3 scripts/third-party-notices.py "$target" "$contents/Resources/ThirdPartyNotices.txt"
install -m 644 assets/macos/Info.plist "$contents/Info.plist"
# Bundle version properties accept numeric components; the DMG retains the full Cargo version.
bundle_version=${version%%[-+]*}
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $bundle_version" "$contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $bundle_version" "$contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :LSMinimumSystemVersion $MACOSX_DEPLOYMENT_TARGET" "$contents/Info.plist"
/usr/bin/plutil -lint "$contents/Info.plist"
if [[ -n ${MACOS_SIGNING_IDENTITY:-} ]]; then
    /usr/bin/codesign --force --options runtime --timestamp --sign "$MACOS_SIGNING_IDENTITY" "$bundle"
else
    /usr/bin/codesign --force --sign - --timestamp=none "$bundle"
fi

verify_bundle() {
    local app=$1 executable="$1/Contents/MacOS/sweeper" actual minimum
    /usr/bin/codesign --verify --deep --strict --verbose=2 "$app"
    actual=$(/usr/bin/lipo -archs "$executable")
    [[ $actual == "$arch" ]] || fail "可执行文件架构应为 $arch，实际为 $actual"
    minimum=$(/usr/bin/otool -l "$executable" | awk '$1=="cmd" {build=($2=="LC_BUILD_VERSION")} build && $1=="minos" {print $2}')
    [[ $minimum == "$MACOSX_DEPLOYMENT_TARGET" || $minimum == "$MACOSX_DEPLOYMENT_TARGET.0" ]] ||
        fail "可执行文件最低系统版本应为 $MACOSX_DEPLOYMENT_TARGET，实际为 $minimum"
}
verify_bundle "$bundle"

detach_volume() {
    local target=$1
    for _ in 1 2 3 4 5; do
        if /usr/bin/hdiutil detach -quiet "$target" >/dev/null 2>&1; then
            return 0
        fi
        sleep 1
    done
    /usr/bin/hdiutil detach -quiet -force "$target" >/dev/null
}

if [[ $dmg == true ]]; then
    writable="$stage/writable.dmg"
    app_mb=$(/usr/bin/du -sm "$bundle" | awk '{print $1}')
    size_mb=$((app_mb + 16))
    /usr/bin/hdiutil create -quiet -fs HFS+ -volname Sweeper -size "${size_mb}m" "$writable"
    mkdir -p "$mountpoint"
    /usr/bin/hdiutil attach -quiet -readwrite -noverify -noautoopen -nobrowse \
        -mountpoint "$mountpoint" "$writable" >/dev/null
    mounted=true
    /usr/bin/ditto "$bundle" "$mountpoint/Sweeper.app"
    ln -s /Applications "$mountpoint/Applications"
    python3 scripts/configure-dmg.py "$mountpoint" Sweeper Sweeper.app \
        "$bundle/Contents/Resources/Sweeper.icns"
    detach_volume "$mountpoint"
    mounted=false
    /usr/bin/hdiutil resize -quiet -sectors min "$writable"
    # Native LZMA compression is readable on macOS 10.15 and later.
    /usr/bin/hdiutil convert -quiet -format ULMO -o "$stage/$name" "$writable"
    /usr/bin/hdiutil verify "$stage/$name"
    /usr/bin/hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$mountpoint" "$stage/$name" >/dev/null
    mounted=true
    verify_bundle "$mountpoint/Sweeper.app"
    [[ -L "$mountpoint/Applications" && $(readlink "$mountpoint/Applications") == /Applications ]] ||
        fail '镜像缺少指向 /Applications 的安装快捷方式。'
    [[ -f "$mountpoint/.DS_Store" && -f "$mountpoint/.background/background.tiff" && -f "$mountpoint/.VolumeIcon.icns" ]] ||
        fail '镜像缺少窗口布局、背景图或卷图标资源。'
    detach_volume "$mountpoint"
    mounted=false
    if [[ -n ${MACOS_SIGNING_IDENTITY:-} ]]; then
        /usr/bin/codesign --force --timestamp --sign "$MACOS_SIGNING_IDENTITY" "$stage/$name"
        if [[ -n ${APPLE_API_KEY_PATH:-} && -n ${APPLE_API_KEY_ID:-} && -n ${APPLE_API_ISSUER_ID:-} ]]; then
            /usr/bin/xcrun notarytool submit "$stage/$name" \
                --key "$APPLE_API_KEY_PATH" \
                --key-id "$APPLE_API_KEY_ID" \
                --issuer "$APPLE_API_ISSUER_ID" \
                --wait
            /usr/bin/xcrun stapler staple "$stage/$name"
            /usr/bin/xcrun stapler validate "$stage/$name"
            /usr/sbin/spctl -a -vv -t open --context context:primary-signature "$stage/$name"
            /usr/bin/hdiutil verify "$stage/$name"
        fi
    fi
    [[ ! -L $dest && ( ! -e $dest || -f $dest ) ]] || fail "镜像输出位置已被其他内容占用 $dest"
    /bin/mv -fh "$stage/$name" "$dest"
else
    # Keep the previous bundle intact until its verified replacement is in place.
    if [[ -e $dest || -L $dest ]]; then
        [[ ! -L $dest && -d $dest &&
            $(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$dest/Contents/Info.plist") == dev.sweeper.desktop ]] ||
            fail "应用输出位置已被其他内容占用 $dest"
        /bin/mv "$dest" "$stage/previous.app"
    fi
    /bin/mv "$bundle" "$dest"
fi
echo "$dest"
