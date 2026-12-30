#!/usr/bin/env bash
# 在 Ubuntu x86_64 上构建原生 deb，使用系统的 D-Bus 和图形驱动。
set -euo pipefail
build="${1:?请提供 Release 构建目录}"

# 先更新主程序与安装清单，避免从复用的构建目录中安装旧依赖。
cmake --build "$build" --parallel

# WSL 可指定支持 Linux 权限的暂存根目录。独立子目录只收录本轮安装的文件，
# 脚本退出时仅清理 mktemp 创建的副本，保留自定义根目录的其他内容。
stage_root="${KO_DEB_STAGE:-$build/ubuntu-package}"
mkdir -p "$stage_root"
stage=$(mktemp -d "$stage_root/kolauncher.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
# mktemp 默认创建私有目录。归档根目录使用标准权限，让普通用户能进入安装后的目录。
chmod 0755 "$stage"
mkdir -p "$stage/DEBIAN" dist

# 按系统标准布局安装主程序、图标和启动菜单，直接取用 CMake 配置中的版本号。
cmake --install "$build" --prefix "$stage/usr" --strip
version=$(sed -n 's/^CMAKE_PROJECT_VERSION:STATIC=//p' "$build/CMakeCache.txt")
[[ "$version" =~ ^[0-9]+[.][0-9]+[.][0-9]+$ ]]

# Debian 系统包的说明和许可统一放在文档目录，不在程序目录留下额外文件。
docs="$stage/usr/share/doc/kolauncher"
install -d "$docs"
install -m 0644 PRIVACY.md THIRD_PARTY.md "$docs/"
notices="$docs/THIRD_PARTY_NOTICES.txt"
if [[ -n "${KO_NOTICES:-}" ]]; then
    install -m 0644 "$KO_NOTICES" "$notices"
else
    # 直接运行维护脚本时，按当前构建平台解析所需依赖。
    python3 packaging/notices.py "$notices"
fi
test -s "$notices"

# 从最终 ELF 导入的版本符号确定最低 glibc 版本，避免在旧系统上安装后才报缺少符号。
test -x "$stage/usr/bin/kolauncher"
glibc=$(LC_ALL=C readelf --version-info "$stage/usr/bin/kolauncher" |
    grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' | cut -d_ -f2 | sort -Vu | tail -1)
test -n "$glibc"
cat > "$stage/DEBIAN/control" <<CONTROL
Package: kolauncher
Version: $version
Section: games
Priority: optional
Architecture: amd64
Maintainer: KoLauncher
Depends: libc6 (>= $glibc), libgcc-s1, libdbus-1-3, libxkbcommon0, libvulkan1, ca-certificates
Recommends: fonts-noto-cjk, xdg-utils, xdg-desktop-portal, pkexec | policykit-1, libwayland-client0, libx11-6, libx11-xcb1, libxkbcommon-x11-0
Description: Native Minecraft Java Edition instance manager
 Manage independent Minecraft instances, modpacks and Java runtimes.
CONTROL

# root 属主仅写入归档，不需要管理员权限。游戏与 JRE 不在安装包内。
deb="dist/KoLauncher-$version-Linux-x86_64.deb"
dpkg-deb --root-owner-group --build "$stage" "$deb"

# 确认最终归档中的架构、版本、入口、图标与许可，遗漏任意一项都不交给发布任务。
[[ "$(dpkg-deb -f "$deb" Version)" == "$version" && "$(dpkg-deb -f "$deb" Architecture)" == amd64 ]]
files=$(dpkg-deb --fsys-tarfile "$deb" | tar -tf -)
for file in bin/kolauncher share/applications/kolauncher.desktop share/icons/hicolor/scalable/apps/kolauncher.svg share/doc/kolauncher/{LICENSE,LICENSING.md,THIRD_PARTY_NOTICES.txt}; do
    grep -Fxq "./usr/$file" <<< "$files"
done
