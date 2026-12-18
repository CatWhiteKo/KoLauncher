"""从本机已编译的 Cargo 依赖生成随包提供的第三方许可清单，不下载外部文件。"""

import argparse
import json
import re
import subprocess
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
# 除 crate 根目录外，字体、嵌入数据和上游内含的第三方代码也可能带有单独的声明。
NOTICE = re.compile(r"(?:^|[_.-])(?:unlicen[cs]e|licen[cs]es?|copying|notice|copyright|patents|ofl|ufl)(?:$|[_.-])", re.I)


def dependencies():
    # 项目打包脚本均原生编译。使用 rustc 宿主三元组，避免混入其他平台的可选项。
    info = subprocess.check_output(["rustc", "-vV"], cwd=ROOT, encoding="utf-8")
    host = next(line.split()[1] for line in info.splitlines() if line.startswith("host:"))
    # 打包紧跟构建，离线读取锁定版本，解析失败时中止，绝不更新锁文件。
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--format-version", "1", "--locked", "--offline",
        "--filter-platform", host,
    ], cwd=ROOT))
    packages = {package["id"]: package for package in metadata["packages"]}
    graph = metadata["resolve"]
    root = graph["root"]
    nodes = {node["id"]: node for node in graph["nodes"]}
    # 只沿生产和构建依赖边遍历。用完整 package ID 去重，同名不同版本始终分开标注。
    pending, seen = [root], {root}
    while pending:
        for edge in nodes[pending.pop()]["deps"]:
            target = edge["pkg"]
            if target not in seen and any(kind["kind"] != "dev" for kind in edge["dep_kinds"]):
                pending.append(target)
                seen.add(target)
    return host, packages[root]["version"], [packages[key] for key in sorted(seen - {root})]


def license_files(package):
    # 查找清单指定的文件和常见许可文件名，Hack 的字体声明使用专有文件名。
    base = Path(package["manifest_path"]).parent.resolve()
    selected = set()
    if package["license_file"]:
        selected.add(base / package["license_file"])
    for path in base.rglob("*"):
        if (NOTICE.search(path.name) or path.name == "Hack-Regular.txt") and path.is_file():
            selected.add(path)
    for path in sorted(selected, key=lambda p: p.as_posix()):
        # 声明必须位于对应的 crate 内。路径越界、文件缺失或无法读取时让打包直接失败。
        relative = path.resolve(strict=True).relative_to(base)
        content = path.read_bytes()
        if b"\0" not in content and content.strip():
            yield relative.as_posix(), content.decode("utf-8-sig").replace("\r\n", "\n")


def render():
    host, version, packages = dependencies()
    # 清单和原文分列。多个组件使用完全相同的原文时，共用一份带编号的正文。
    lines = [f"KoLauncher {version} · {host}", f"第三方运行与构建依赖（{len(packages)} 项）", "",
             "同包 THIRD_PARTY.md 含字体、非 Cargo 资源及部分上游补充声明。",
             "组件名称后列出版本、上游许可表达式、对应源代码和随附声明编号。"]
    documents = {}
    missing = []
    for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
        name, version = package["name"], package["version"]
        license_id = package["license"] or ("见许可文件" if package["license_file"] else "未声明许可")
        lines.extend(["", f"{name} {version} | {license_id}"])
        # crates.io 链接可定位该版本的源码，仓库地址供核对上游未装入 crate 的许可文件。
        if package["source"] == "registry+https://github.com/rust-lang/crates.io-index":
            lines.append(f"https://crates.io/api/v1/crates/{name}/{version}/download")
        if package["repository"]:
            lines.append(package["repository"])
        files = list(license_files(package))
        for filename, text in files:
            number = documents.setdefault(text, len(documents) + 1)
            lines.append(f"  [{number}] {filename}")
        if not files or not (package["license"] or package["license_file"]):
            missing.append(f"{name} {version}")
    # 上游未附带原文的项目明确列出，不从其他组件的相似文件名推断授权。
    if missing:
        lines.extend(["", "缺少声明文件或许可标识，请核对同包补充声明和上游来源：", *missing])
        print("待核对许可来源：", ", ".join(missing))
    for text, number in documents.items():
        lines.extend(["", f"========== [{number}] ==========", text])
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    # 调用方传入当前平台的暂存文件位置。完成全部解析后再写盘，避免留下半份清单。
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="本次发行的第三方许可文本路径")
    output = parser.parse_args().output
    report = render()
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(report.encode("utf-8"))
