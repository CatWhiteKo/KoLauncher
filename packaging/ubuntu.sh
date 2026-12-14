#!/usr/bin/env bash
# 在 Ubuntu 26.04 x86_64 上构建原生 deb，使用系统提供的 Qt 和 TLS 插件。
set -euo pipefail
build="${1:?请提供 Release 构建目录}"
# 在 WSL 的 Windows 挂载盘上构建时，可把暂存目录放在支持 Linux 权限的文件系统。
stage="${KO_DEB_STAGE:-$build/ubuntu-package}"
mkdir -p "$stage/DEBIAN" dist

# 保留系统的标准二进制、应用图标、启动菜单以及第三方授权文件布局。
cmake --install "$build" --prefix "$stage/usr" --strip
version=$(sed -n 's/^CMAKE_PROJECT_VERSION:STATIC=//p' "$build/CMakeCache.txt")
test -n "$version"
cat > "$stage/DEBIAN/control" <<CONTROL
Package: kolauncher
Version: $version
Section: games
Priority: optional
Architecture: amd64
Maintainer: KoLauncher
Depends: libc6 (>= 2.34), libstdc++6, libgcc-s1, libarchive13t64, libqt6core6t64 (>= 6.10), libqt6gui6 (>= 6.10), libqt6widgets6 (>= 6.10), libqt6network6 (>= 6.10), libqt6svg6, libqt6keychain1, qt6-qpa-plugins, ca-certificates
Recommends: fonts-noto-cjk, xdg-utils
Description: Native Minecraft Java Edition instance manager
 Lightweight launcher based on MultiMC modules with BMCLAPI mirror support.
CONTROL

# root 属主仅写入归档，不需要管理员权限。游戏与 JRE 不在安装包内。
dpkg-deb --root-owner-group --build "$stage" "dist/KoLauncher-Ubuntu-26.04-amd64.deb"
