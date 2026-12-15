"""为 Rust 主程序和 MSYS2 UCRT64 构建的 MMC 生成 Windows x64 分发包。"""

import argparse
import os
import pathlib
import re
import shutil
import subprocess
import zipfile

# 从仓库根目录调用，参数可直接指向 MSYS2 的 ucrt64 目录和 CMake 生成的程序。
parser = argparse.ArgumentParser()
parser.add_argument("prefix", type=pathlib.Path)
parser.add_argument("binary", type=pathlib.Path)
args = parser.parse_args()
root = pathlib.Path(__file__).resolve().parents[1]
sdk = args.prefix.resolve()
target = root / "dist" / "KoLauncher-Windows-x64"
target.mkdir(parents=True, exist_ok=True)

# 主程序负责原生绘制和网络。只复制 MMC 及其 Qt Core 运行依赖，无需 Qt 图形和网络插件。
binary = args.binary.resolve(strict=True)
bridge = binary.with_name("ko_mmc.dll").resolve(strict=True)
jobs = [(binary, pathlib.Path("KoLauncher.exe")), (bridge, pathlib.Path("ko_mmc.dll"))]

# 按二进制导入表递归解析 UCRT64 依赖。若构建环境提供了可再分发的 MSVC 运行库，也一并收录。
programs = {path.name.lower(): path for path in (sdk / "bin").glob("*.dll")}
if redist := os.getenv("VCToolsRedistDir"):
    for path in sorted(pathlib.Path(redist).glob("x64/Microsoft.VC*.CRT/*.dll")):
        programs[path.name.lower()] = path
if "vcruntime140.dll" not in programs:
    print("未指定 MSVC 可再分发目录，目标系统需已安装 x64 Microsoft Visual C++ 运行库。")
seen = set()
selected = []
while jobs:
    src, name = jobs.pop()
    if name in seen:
        continue
    seen.add(name)
    dest = target / name
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(src, dest)
    selected.append(dest)
    pe = subprocess.check_output(["objdump", "-p", str(src)], encoding="utf-8", errors="replace")
    for dep in re.findall(r"DLL Name:\s+(\S+)", pe):
        lib = programs.get(dep.lower())
        if lib:
            jobs.append((lib, pathlib.Path(lib.name)))

# 将 MMC 使用的 Qt Core 运行目录限定为程序所在目录，保持本机与分发目录的结构一致。
config = target / "qt.conf"
config.write_text("[Paths]\nPrefix=.\nPlugins=.\n", encoding="utf-8")
selected.append(config)
for folder, section in [(sdk / "share/licenses", "MSYS2"), (root / "third_party/mmc", "MultiMC")]:
    for source in folder.rglob("*"):
        if not source.is_file() or (section == "MultiMC" and source.parent != folder):
            continue
        dest = target / "licenses" / section / source.relative_to(folder)
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, dest)
        selected.append(dest)

# 只收录本次确认的依赖，避免重复打包时把无关文件或配置一起分发。
with zipfile.ZipFile(target.with_suffix(".zip"), "w", zipfile.ZIP_DEFLATED) as archive:
    for path in sorted(selected):
        archive.write(path, path.relative_to(target.parent))
print("已生成", target.with_suffix(".zip"))
