#!/usr/bin/env bash
# 只归档已完成的 Linux x86_64 原生构建。解压后的程序和用户数据都在用户可写目录内。
set -euo pipefail
build="${1:?请提供 Release 构建目录}"

# 发布文件名必须对应当前平台和本次构建版本，避免误把其他平台的程序放入更新清单。
[[ "$(uname -s)" == Linux && "$(uname -m)" == x86_64 ]]
version=$(sed -n 's/^CMAKE_PROJECT_VERSION:STATIC=//p' "$build/CMakeCache.txt")
[[ "$version" =~ ^[0-9]+[.][0-9]+[.][0-9]+$ ]]
test -x "$build/kolauncher"

# 只在全新的临时目录内汇集发布清单中的文件，构建树、实例和用户配置均不参与归档。
mkdir -p dist
stage=$(mktemp -d "$build/linux-package.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
bundle="$stage/KoLauncher"
install -d "$bundle"
install -m 0755 "$build/kolauncher" "$bundle/kolauncher"
install -m 0644 LICENSE LICENSING.md PRIVACY.md THIRD_PARTY.md "$bundle/"

# CI 提供该平台依赖的许可全文。独立打包时使用同一生成器，不允许发布空白许可文件。
notices="$bundle/THIRD_PARTY_NOTICES.txt"
if [[ -n "${KO_NOTICES:-}" ]]; then
    install -m 0644 "$KO_NOTICES" "$notices"
else
    python3 packaging/notices.py "$notices"
fi
test -s "$notices"

# 在归档内使用统一属主和固定顶层目录，避免包含制作机器的用户名和路径。
tar --owner=0 --group=0 --numeric-owner -czf "dist/KoLauncher-$version-Linux-x86_64.tar.gz" \
    -C "$stage" KoLauncher
