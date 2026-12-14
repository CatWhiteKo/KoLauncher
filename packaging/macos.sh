#!/usr/bin/env bash
# 在本机架构编译 Qt 应用包。若需同时覆盖 Intel 与 Apple Silicon，应分别在两类主机上构建。
set -euo pipefail
qt="$(brew --prefix qtbase)"
svg="$(brew --prefix qtsvg)"
keychain="$(brew --prefix qtkeychain)"
# Homebrew 的 libarchive 使用独立前缀，从该目录读取配套头文件和动态库。
archive="$(brew --prefix libarchive)"
build="${1:-build-macos}"
bundle="$build/KoLauncher.app"
exe="$bundle/Contents/MacOS/KoLauncher"
cmake -S . -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_PREFIX_PATH="$qt;$svg;$keychain;$archive" -DKO_CLIENT_ID="${KO_CLIENT_ID:-}"
cmake --build "$build" --parallel

# 先把系统密钥环桥接库放进应用，再交给 macdeployqt 处理 Qt Framework 和平台插件。
dest="$bundle/Contents/Frameworks"
docs="$bundle/Contents/Resources/MultiMC"
mkdir -p "$dest" "$docs" dist
cp third_party/mmc/{COPYING.md,LICENSE,NOTICE.md} "$docs/"
linked="$(otool -L "$exe" | awk '/libqt6keychain.*dylib/ {print $1; exit}')"
if [[ -n "$linked" ]]; then
    name="$(basename "$linked")"
    cp -L "$keychain/lib/$name" "$dest/$name"
    chmod u+w "$dest/$name"
    ref="@executable_path/../Frameworks/$name"
    install_name_tool -id "$ref" "$dest/$name"
    if [[ "$linked" != "$ref" ]]; then
        install_name_tool -change "$linked" "$ref" "$exe"
    fi
fi

# 本地开发包使用临时签名，不包含 Apple 开发者证书和公证信息。
"$qt/bin/macdeployqt" "$bundle" -always-overwrite -no-translations -libpath="$keychain/lib" -libpath="$archive/lib"
codesign --force --deep --sign - "$bundle"
codesign --verify --deep --strict "$bundle"
ditto -c -k --keepParent "$bundle" "dist/KoLauncher-macOS-$(uname -m).zip"
