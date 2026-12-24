#!/usr/bin/env bash
# 在 Linux 发布任务内复用同一份原生程序，交由 Arch 官方容器中的 makepkg 创建 pacman 包。
set -euo pipefail
build="${1:?请提供 Release 构建目录}"
version=$(sed -n 's/^CMAKE_PROJECT_VERSION:STATIC=//p' "$build/CMakeCache.txt")
[[ "$(uname -sm)" == "Linux x86_64" && "$version" =~ ^[0-9]+[.][0-9]+[.][0-9]+$ ]]
# 正式版本首次打包使用修订号 1。仅修改依赖时可传入第二个参数递增修订号，
# 例如 bash packaging/archlinux.sh build-ci 2，单独输出本地包，保留已签名的发行文件。
pkgrel="${2:-1}"
[[ "$pkgrel" =~ ^[1-9][0-9]*$ ]]
output=dist
if [[ "$pkgrel" != 1 ]]; then
    output=dist/archlinux
fi
stage=$(mktemp -d "$(realpath "$build")/arch-package.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
mkdir -p "$stage/input" "$stage/payload" "$output"

# 只把安装清单和本平台许可交给隔离容器，不挂载源码、凭据或宿主机的 Docker 套接字。
cmake --install "$build" --prefix "$stage/payload/usr"
install -m644 PRIVACY.md THIRD_PARTY.md "$stage/payload/"
install -m644 "${KO_NOTICES:?缺少 Linux 许可文件}" "$stage/payload/THIRD_PARTY_NOTICES.txt"
tar -cf "$stage/input/payload.tar" -C "$stage/payload" usr PRIVACY.md THIRD_PARTY.md THIRD_PARTY_NOTICES.txt
digest=$(sha256sum "$stage/input/payload.tar" | cut -d' ' -f1)
sed -e "s/@VERSION@/$version/g" -e "s/@PKGREL@/$pkgrel/g" -e "s/@SHA256@/$digest/g" \
    packaging/PKGBUILD > "$stage/input/PKGBUILD"

# 使用普通用户离线打包。只归档现成的程序，无需在构建容器内安装桌面运行依赖。
# 诊断写入标准错误，标准输出只传回 pacman 已经检查过的二进制包。
name="kolauncher-$version-$pkgrel-x86_64.pkg.tar.zst"
docker run --rm --network none --user nobody --env HOME=/tmp --env "PACKAGE=$name" \
    --mount "type=bind,src=$stage/input,dst=/input,readonly" \
    archlinux:base-devel bash -euo pipefail -c '
        cd "$(mktemp -d /tmp/ko.XXXXXXXX)"
        cp /input/PKGBUILD /input/payload.tar .
        makepkg --nodeps --noconfirm >&2
        pacman -Qip "$PACKAGE" >&2
        # 离线构建不会安装桌面依赖，检查最终包的必需依赖字段，避免误写成可选依赖。
        metadata=$(bsdtar -xOf "$PACKAGE" .PKGINFO)
        # 同时核对启动器使用的 Vulkan 和游戏使用的 OpenGL，防止只验证到登录界面。
        for dependency in vulkan-swrast noto-fonts-cjk mesa libglvnd libxtst libxrandr libxcursor fontconfig alsa-lib libpulse flite; do
            grep -Fxq "depend = $dependency" <<< "$metadata"
        done
        files=$(pacman -Qlpq "$PACKAGE" | sed "s|^/||")
        for file in bin/kolauncher share/applications/kolauncher.desktop share/icons/hicolor/scalable/apps/kolauncher.svg share/doc/kolauncher/{LICENSE,LICENSING.md,THIRD_PARTY_NOTICES.txt}; do
            grep -Fxq "usr/$file" <<< "$files"
        done
        cat "$PACKAGE"
    ' > "$stage/$name"

# 核对压缩流完整性及主程序字节，任何一项失败都不将该文件加入发布目录。
zstd -t "$stage/$name"
tar --zstd -xOf "$stage/$name" usr/bin/kolauncher | cmp - "$build/kolauncher"
mv "$stage/$name" "$output/$name"
