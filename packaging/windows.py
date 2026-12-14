"""用 MSYS2 UCRT64 生成可解压运行的 Windows x64 包，不分发编译器和游戏。"""

import argparse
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

# 复制用户真正需要的 Qt 插件。使用系统自带的 Schannel 证书和 TLS 实现。
jobs = [(args.binary.resolve(), pathlib.Path("KoLauncher.exe"))]
for plugin in ("platforms/qwindows.dll", "tls/qschannelbackend.dll", "imageformats/qjpeg.dll",
               "networkinformation/qnetworklistmanager.dll"):
    jobs.append((sdk / "share/qt6/plugins" / plugin, pathlib.Path(plugin)))

# 二进制导入表递归找依赖，不需要将 SDK 目录加入运行时 PATH。
programs = {path.name.lower(): path for path in (sdk / "bin").glob("*.dll")}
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

# 将 Qt 的搜索路径限定到程序目录，避免用户机器上另一份 Qt 干扰平台插件选择。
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
