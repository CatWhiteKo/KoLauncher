#!/usr/bin/env bash
# 仅供维护者手动生成分发包。日常 CMake 构建只产生可执行文件和 MMC 动态库。
set -euo pipefail
qt="$(brew --prefix qtbase)"
build="${1:-build-macos}"
bundle="$build/KoLauncher.app"
exe="$bundle/Contents/MacOS/KoLauncher"
dest="$bundle/Contents/Frameworks"
resources="$bundle/Contents/Resources"

# Rust 使用宿主架构编译，CMake 用同一架构的 Homebrew Qt Core 构建原版 MMC。
cmake -S . -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_PREFIX_PATH="$qt" -DKO_CLIENT_ID="${KO_CLIENT_ID:-}" \
    -DKO_CURSEFORGE_PROXY_URL="${KO_CURSEFORGE_PROXY_URL:-}"
cmake --build "$build" --parallel
version=$(sed -n 's/^CMAKE_PROJECT_VERSION:STATIC=//p' "$build/CMakeCache.txt")
test -n "$version"

# 主程序已内嵌窗口资源。应用图标和原版 MMC 的授权说明仍需放进系统资源目录。
mkdir -p "$dest" "$resources/MultiMC" "$bundle/Contents/MacOS" dist
cp "$build/kolauncher" "$exe"
cp "$build/libko_mmc.dylib" "$dest/libko_mmc.dylib"
cp assets/ko.icns "$resources/"
cp third_party/mmc/{COPYING.md,LICENSE,NOTICE.md} "$resources/MultiMC/"
cat > "$bundle/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>KoLauncher</string>
    <key>CFBundleIdentifier</key><string>org.kolauncher.desktop</string>
    <key>CFBundleName</key><string>KoLauncher</string>
    <key>CFBundleIconFile</key><string>ko.icns</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# 只从桥接库解析 Qt 依赖。渲染、网络、凭据和文件对话框均由 Rust 侧提供。
plutil -lint "$bundle/Contents/Info.plist"
"$qt/bin/macdeployqt" "$bundle" -executable="$dest/libko_mmc.dylib" -always-overwrite -no-plugins -no-translations
codesign --force --deep --sign - "$bundle"
codesign --verify --deep --strict "$bundle"
ditto -c -k --keepParent "$bundle" "dist/KoLauncher-macOS-$(uname -m).zip"
