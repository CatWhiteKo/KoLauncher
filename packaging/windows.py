"""为 Rust MSVC 构建生成 Windows x64 分发包，仅收录程序和它实际导入的运行库。"""

import argparse
import os
import pathlib
import re
import shutil
import subprocess
import zipfile

# 只接受本次构建的主程序路径。可直接使用 Cargo 输出，也可指向本机预览目录。
parser = argparse.ArgumentParser()
parser.add_argument("binary", type=pathlib.Path, help="要分发的 kolauncher.exe 路径")
args = parser.parse_args()
binary = args.binary.resolve(strict=True)
root = pathlib.Path(__file__).resolve().parents[1]
target = root / "dist" / "KoLauncher-Windows-x64"

# 优先使用 Visual Studio 开发者命令行的工具，也允许直接在项目已有的 Git Bash 环境中运行。
if tool := shutil.which("dumpbin"):
    inspect = [tool, "/NOLOGO", "/DEPENDENTS"]
elif tool := shutil.which("objdump"):
    inspect = [tool, "-p"]
else:
    parser.error("未找到 dumpbin 或 objdump，无法核对程序实际使用的运行库。")

# 仅从 MSVC 提供的 x64 可再分发目录取文件，系统目录和本地预览目录中的 DLL 不参与打包。
runtime = {}
if redist := os.getenv("VCToolsRedistDir"):
    for path in sorted(pathlib.Path(redist).glob("x64/Microsoft.VC*.CRT/*.dll")):
        runtime[path.name.lower()] = path

# 两种工具都逐行列出导入项，objdump 额外带有 DLL Name 前缀。
# 使用小写键递归去重，避免运行库互相引用时反复检查同一个文件。
selected = {"KoLauncher.exe": binary}
pending = [binary]
missing = set()
while pending:
    pe = subprocess.check_output([*inspect, str(pending.pop())], encoding="utf-8", errors="replace")
    for name in re.findall(r"^\s*(?:DLL Name:\s*)?(\S+\.dll)\s*$", pe, re.I | re.M):
        key = name.lower()
        if key in runtime and key not in selected:
            selected[key] = runtime[key]
            pending.append(runtime[key])
        elif key not in runtime and key.startswith(("vcruntime", "msvcp1", "concrt1")):
            missing.add(key)
if missing:
    print("未提供", ", ".join(sorted(missing)), "，目标系统需已安装 x64 Microsoft Visual C++ 运行库。")

# 按清单直接写入 ZIP，无需复制暂存目录，也不会带入上次分发残留的文件。
target.parent.mkdir(parents=True, exist_ok=True)
with zipfile.ZipFile(target.with_suffix(".zip"), "w", zipfile.ZIP_DEFLATED) as archive:
    for name, path in sorted(selected.items()):
        archive.write(path, f"{target.name}/{name}")
print("已生成", target.with_suffix(".zip"))
