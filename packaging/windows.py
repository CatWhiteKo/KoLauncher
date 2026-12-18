"""为 Rust MSVC 构建生成带版本号的 Windows x64 便携包。"""

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile
from pathlib import Path


def latest_version(directory: Path) -> Path | None:
    """按工具集版本中的数字比较目录，避免把 Debug_NonRedist 等目录当作发布运行库。"""
    versions = [
        path for path in directory.glob("*")
        if path.is_dir() and re.fullmatch(r"[0-9]+(?:\.[0-9]+)+", path.name)
    ]
    return max(versions, key=lambda path: tuple(map(int, path.name.split("."))), default=None)


def find_tools() -> tuple[list[str], Path | None]:
    """先尊重开发者命令行环境。普通 Git Bash 和 Windows CI 通过 VS 安装器定位工具。"""
    dumpbin = shutil.which("dumpbin")
    redist = Path(os.environ["VCToolsRedistDir"]) if os.getenv("VCToolsRedistDir") else None
    # 不从工作目录搜索 VS 安装器，只读取注册了 x64 工具链的正式安装实例。
    vswhere = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
    if (not dumpbin or not redist) and vswhere.is_file():
        installation = subprocess.check_output([
            vswhere, "-latest", "-products", "*", "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath", "-utf8",
        ], encoding="utf-8").strip()
        if installation:
            vc = Path(installation) / "VC"
            # 编译器与再分发组件的最后几位版本可能不同，分别核对它们的实际安装目录。
            tools = latest_version(vc / "Tools/MSVC")
            if not dumpbin and tools:
                candidate = tools / "bin/Hostx64/x64/dumpbin.exe"
                if candidate.is_file():
                    dumpbin = str(candidate)
            redist = redist or latest_version(vc / "Redist/MSVC")
    if dumpbin:
        return [dumpbin, "/NOLOGO", "/DEPENDENTS"], redist
    if objdump := shutil.which("objdump"):
        return [objdump, "-p"], redist
    raise SystemExit("未找到 dumpbin 或 objdump，无法核对程序实际使用的运行库。")


# 只接受本次构建的主程序路径。可直接使用 Cargo 输出，也可指向本机预览目录。
parser = argparse.ArgumentParser()
parser.add_argument("binary", type=Path, help="要分发的 kolauncher.exe 路径")
args = parser.parse_args()
binary = args.binary.resolve(strict=True)
root = Path(__file__).resolve().parents[1]

# 与 Cargo 编译的主程序使用同一版本来源。点号属于版本，不能通过替换后缀构造文件名。
with (root / "Cargo.toml").open("rb") as manifest:
    version = tomllib.load(manifest)["package"]["version"]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
    parser.error("发布版本应为三段数字。")
target = root / "dist" / f"KoLauncher-{version}-Windows-x86_64.zip"

# 仅从 MSVC 提供的 x64 可再分发目录取文件，系统目录和本地预览目录中的 DLL 不参与打包。
inspect, redist = find_tools()
runtime = {}
if redist:
    for path in sorted(redist.glob("x64/Microsoft.VC*.CRT/*.dll")):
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
    parser.error("缺少 x64 MSVC 可再分发运行库：" + ", ".join(sorted(missing)))

# CI 复用本平台已经生成的许可全文。独立运行脚本时，在本次临时目录生成相同文档。
target.parent.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory(dir=target.parent) as stage:
    if path := os.getenv("KO_NOTICES"):
        notices = Path(path)
    else:
        notices = Path(stage) / "THIRD_PARTY_NOTICES.txt"
        subprocess.run([sys.executable, root / "packaging/notices.py", notices], cwd=root, check=True)
    if not notices.is_file() or not notices.stat().st_size:
        parser.error("第三方许可全文缺失或为空。")
    selected["THIRD_PARTY_NOTICES.txt"] = notices
    for name in ("PRIVACY.md", "THIRD_PARTY.md"):
        selected[name] = root / name

    # 只归档明确列入清单的文件。ZIP 完成写入后再替换同版本输出，避免留下残缺压缩包。
    pending_zip = Path(stage) / target.name
    with zipfile.ZipFile(pending_zip, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, path in sorted(selected.items()):
            archive.write(path, f"KoLauncher/{name}")
    pending_zip.replace(target)
print("已生成", target)
