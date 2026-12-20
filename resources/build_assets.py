"""把通用资源和已安装扩展打成静态文件。扩展只贡献清单中声明的 Markdown。"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parent.parent
ID = re.compile(r"[A-Za-z0-9_-]{1,64}")
LIMIT = 65536


def read_text(path):
    if path.is_symlink() or not path.is_file() or path.stat().st_nlink != 1:
        raise ValueError(f"需要普通文件 {path}")
    with path.open("rb") as file:
        body = file.read(LIMIT + 1)
    if len(body) > LIMIT or b"\0" in body or not body.decode("utf-8").strip():
        raise ValueError(f"文件为空、含空字符或超过 64 KiB {path}")
    return body.decode("utf-8")


def collect(root=ROOT):
    """先校验全部来源。扩展不能覆盖默认模板、声明执行脚本或要求目录权限。"""
    base = root / "resources/templates"
    manifests = [base / "catalog.json"]
    extensions = root / "extensions"
    if extensions.is_symlink():
        raise ValueError("扩展根目录不可为符号链接")
    if extensions.exists():
        for directory in sorted(extensions.iterdir()):
            if directory.name.startswith("."):
                continue
            if directory.is_symlink():
                raise ValueError(f"扩展目录不可为符号链接 {directory}")
            manifest = directory / "extension.json"
            if manifest.exists() or manifest.is_symlink():
                manifests.append(manifest)

    entries, bodies, ids = [], {}, set()
    for path in manifests:
        data = json.loads(read_text(path))
        builtin = path.parent == base
        keys = {"entries", "initial"} if builtin else {"entries"}
        if (not isinstance(data, dict) or data.keys() != keys
                or not isinstance(data["entries"], list) or not data["entries"]):
            raise ValueError(f"清单格式错误 {path}")
        for entry in data["entries"]:
            if not isinstance(entry, dict) or entry.keys() - {"id", "title", "suggestName", "file"}:
                raise ValueError(f"清单包含未知字段 {path}")
            name, title = entry.get("id"), entry.get("title")
            if (not isinstance(name, str) or not ID.fullmatch(name)
                    or name.lower() in ids or not isinstance(title, str) or not title.strip()
                    or not isinstance(entry.get("suggestName", False), bool)):
                raise ValueError(f"模板无效或名称重复 {name!r} 于 {path}")
            ids.add(name.lower())
            # 仅允许两种固定布局，禁止经由任意相对路径或链接读取其他目录。
            filename = entry.get("file", f"{name}/SKILL.md")
            if filename not in ("SKILL.md", f"{name}/SKILL.md"):
                raise ValueError(f"模板路径无效 {path}")
            source = path.parent / filename
            if source.parent.is_symlink():
                raise ValueError(f"模板目录不可为符号链接 {source.parent}")
            bodies[name] = read_text(source)
            entries.append({key: value for key, value in entry.items() if key != "file"})
        if builtin:
            initial = data["initial"]
            if not isinstance(initial, str) or initial not in bodies:
                raise ValueError(f"默认模板无效 {path}")
    return {"initial": initial, "entries": entries}, bodies


WEB_PLUGINS = {"change_review", "collaboration", "delivery", "experience", "memory",
               "monitor", "scheduler", "terminal", "usage"}


def build(destination, *, web=False, root=ROOT, profile=None):
    """只发布校验后的结果。目标必须是新目录或空目录，避免旧扩展残留。"""
    catalog, bodies = collect(root)
    destination = Path(destination)
    if destination.is_symlink() or (destination.exists() and any(destination.iterdir())):
        raise ValueError(f"输出目录必须为空 {destination}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=destination.parent) as scratch:
        stage = Path(scratch) / "site"
        if web:
            shutil.copytree(root / "apps/web/public", stage)
            shutil.copytree(root / "resources/vendor", stage / "vendor")
            plugins = root / "plugins"
            mode = profile if profile is not None else (os.environ.get("DOGO_BUILD") or "minimal")
            if mode not in {"auto", "full", "minimal"}:
                raise ValueError("DOGO_BUILD 需要 auto、full 或 minimal")
            available = []
            if mode != "minimal" and plugins.is_dir():
                target = stage / "plugins"
                target.mkdir()
                for directory in sorted(plugins.iterdir()):
                    source = directory / "web"
                    if directory.is_dir() and source.is_dir():
                        for extension in ("js", "css"):
                            file = source / f"{directory.name}.{extension}"
                            if file.is_file():
                                shutil.copy2(file, target / file.name)
                                if extension == "js":
                                    available.append(directory.name)
            missing = WEB_PLUGINS.difference(available)
            if mode == "full" and missing:
                raise ValueError("缺少 Web 插件 " + ", ".join(sorted(missing)))
            registry = stage / "plugins.js"
            source = registry.read_text(encoding="utf-8")
            registry.write_text(source.replace("const packaged = [];", f"const packaged = {json.dumps(available)};"),
                                encoding="utf-8")
            templates = stage / "templates"
        else:
            templates = stage
        templates.mkdir()
        (templates / "catalog.json").write_text(
            json.dumps(catalog, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        for name, body in bodies.items():
            folder = templates / name
            folder.mkdir()
            (folder / "SKILL.md").write_bytes(body.encode("utf-8"))
        stage.replace(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kind", choices=("templates", "web"))
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    build(args.destination, web=args.kind == "web")
