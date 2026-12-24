#!/usr/bin/env bash
# 供维护者手动打包或发布流程调用。日常 CMake 构建只同步可直接运行的主程序。
set -euo pipefail
build="${1:-build-macos}"

# 按当前 Mac 的架构构建，沿用本地缓存，并从同一次配置中读取版本号。
cmake -S . -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DKO_CLIENT_ID="${KO_CLIENT_ID:-}"
cmake --build "$build" --parallel
version=$(sed -n 's/^CMAKE_PROJECT_VERSION:STATIC=//p' "$build/CMakeCache.txt")
[[ "$version" =~ ^[0-9]+[.][0-9]+[.][0-9]+$ ]]

# 每次只装入新生成的文件，避免复用构建目录时把旧框架和旧签名带入应用包。
# 退出时仅清理本次 mktemp 创建的暂存副本，构建缓存和上次分发包不受影响。
stage=$(mktemp -d "$build/macos-package.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
bundle="$stage/KoLauncher.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources" dist

# 从 CMake 的安装清单获取本轮主程序，兼容将开发输出目录指向其他位置的构建缓存。
cmake --install "$build" --prefix "$stage"
cp "$stage/bin/kolauncher" "$bundle/Contents/MacOS/KoLauncher"
cp assets/ko.icns "$bundle/Contents/Resources/"

# 将文档放在应用包内，避免移动 .app 后丢失。先写完所有资源，再生成临时签名。
resources="$bundle/Contents/Resources"
cp LICENSE LICENSING.md PRIVACY.md THIRD_PARTY.md "$resources/"
notices="$resources/THIRD_PARTY_NOTICES.txt"
if [[ -n "${KO_NOTICES:-}" ]]; then
    cp "$KO_NOTICES" "$notices"
else
    # 独立打包时从本机锁定的依赖生成许可全文，生成失败则停止归档。
    python3 packaging/notices.py "$notices"
fi
test -s "$notices"

# Finder 通过这份清单定位主程序和图标，显示与 CMake 一致的版本。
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

# 检查应用清单，完成临时签名后验证整个应用包，校验通过才归档。
plutil -lint "$bundle/Contents/Info.plist"
codesign --force --deep --sign - "$bundle"
codesign --verify --deep --strict "$bundle"
ditto -c -k --keepParent "$bundle" "dist/KoLauncher-$version-macOS-$(uname -m).zip"

# ZIP 仍是原有的便携版。安装版加入数据目录标识，重新签署应用后再放入磁盘映像。
# 仅使用本次暂存目录下的应用和 Applications 快捷方式，避免把 CMake 安装树一起写入。
image="$stage/image"
mkdir "$image"
printf '%s\n' "$version" > "$resources/KoLauncher.installed"
codesign --force --deep --sign - "$bundle"
codesign --verify --deep --strict "$bundle"
ditto "$bundle" "$image/KoLauncher.app"
ln -s /Applications "$image/Applications"

# 制作只读压缩映像，校验通过后再替换输出。临时映像随本次暂存目录一起释放。
name="KoLauncher-$version-macOS-$(uname -m).dmg"
hdiutil create -volname KoLauncher -srcfolder "$image" -fs HFS+ -format UDZO "$stage/$name"
hdiutil verify "$stage/$name"
mv "$stage/$name" "dist/$name"
