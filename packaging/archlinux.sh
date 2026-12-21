#!/usr/bin/env bash
# 在 Linux 发布任务内复用同一份原生程序，交由 Arch 官方容器中的 makepkg 创建 pacman 包。
set -euo pipefail
build="${1:?请提供 Release 构建目录}"
version=$(sed -n 's/^CMAKE_PROJECT_VERSION:STATIC=//p' "$build/CMakeCache.txt")
[[ "$(uname -sm)" == "Linux x86_64" && "$version" =~ ^[0-9]+[.][0-9]+[.][0-9]+$ ]]
stage=$(mktemp -d "$(realpath "$build")/arch-package.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
mkdir -p "$stage/input" "$stage/payload" dist

# 只把安装清单和本平台许可交给隔离容器，不挂载源码、凭据或宿主机的 Docker 套接字。
cmake --install "$build" --prefix "$stage/payload/usr"
install -m644 PRIVACY.md THIRD_PARTY.md "$stage/payload/"
install -m644 "${KO_NOTICES:?缺少 Linux 许可文件}" "$stage/payload/THIRD_PARTY_NOTICES.txt"
tar -cf "$stage/input/payload.tar" -C "$stage/payload" usr PRIVACY.md THIRD_PARTY.md THIRD_PARTY_NOTICES.txt
digest=$(sha256sum "$stage/input/payload.tar" | cut -d' ' -f1)
sed -e "s/@VERSION@/$version/g" -e "s/@SHA256@/$digest/g" packaging/PKGBUILD > "$stage/input/PKGBUILD"

# 使用普通用户离线打包。只归档现成的程序，无需在构建容器内安装桌面运行依赖。
# 诊断写入标准错误，标准输出只传回 pacman 已经检查过的二进制包。
name="kolauncher-$version-1-x86_64.pkg.tar.zst"
docker run --rm --network none --user nobody --env HOME=/tmp --env "PACKAGE=$name" \
    --mount "type=bind,src=$stage/input,dst=/input,readonly" \
    archlinux:base-devel bash -euo pipefail -c '
        cd "$(mktemp -d /tmp/ko.XXXXXXXX)"
        cp /input/PKGBUILD /input/payload.tar .
        makepkg --nodeps --noconfirm >&2
        pacman -Qip "$PACKAGE" >&2
        files=$(pacman -Qlpq "$PACKAGE" | sed "s|^/||")
        for file in bin/kolauncher share/applications/kolauncher.desktop share/icons/hicolor/scalable/apps/kolauncher.svg share/doc/kolauncher/THIRD_PARTY_NOTICES.txt; do
            grep -Fxq "usr/$file" <<< "$files"
        done
        cat "$PACKAGE"
    ' > "$stage/$name"

# 核对压缩流完整性及主程序字节，任何一项失败都不将该文件加入发布目录。
zstd -t "$stage/$name"
tar --zstd -xOf "$stage/$name" usr/bin/kolauncher | cmp - "$build/kolauncher"
mv "$stage/$name" "dist/$name"
