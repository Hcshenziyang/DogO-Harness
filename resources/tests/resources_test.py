"""扩展在构建时只贡献 Markdown，停用或替换不要求更改两个客户端。"""
import json
import os
from unittest.mock import patch
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "resources"))
from build_assets import WEB_PLUGINS, build, collect


class Assets(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for folder in ["resources/templates", "resources/vendor", "apps/web/public"]:
            if (ROOT / folder).is_dir():
                shutil.copytree(ROOT / folder, self.root / folder)
        self.folder = self.root / "extensions/demo"
        self.folder.mkdir(parents=True)
        self.entry = dict(id="demo", title="示例", file="SKILL.md")
        self.body = self.folder / "SKILL.md"
        self.body.write_text("# 示例\n", encoding="utf-8")
        self.register()
        (self.folder / "local.txt").write_text("本地文件", encoding="utf-8")

    def register(self, **fields):
        entry = {**self.entry, **fields}
        (self.folder / "extension.json").write_text(json.dumps({"entries": [entry]}))

    def test_add_then_remove_without_client_changes(self):
        for enabled in [True, False]:
            if not enabled:
                shutil.rmtree(self.folder)
            output = self.root / str(enabled)
            build(output / "desktop", root=self.root)
            build(output / "web", web=True, root=self.root)
            desktop, web = output / "desktop", output / "web/templates"
            files = lambda folder: {f.relative_to(folder): f.read_bytes()
                                    for f in folder.rglob("*") if f.is_file()}
            self.assertEqual(files(desktop), files(web))
            catalog = json.loads((web / "catalog.json").read_text())
            ids = [e["id"] for e in catalog["entries"]]
            self.assertEqual("demo" in ids, enabled)
            self.assertEqual((web / "demo/SKILL.md").exists(), enabled)
            self.assertFalse(list(output.rglob("local.txt")))
            self.assertIn(catalog["initial"], ids)
            self.assertTrue((output / "web/vendor/markdown-it.min.js").is_file())

    def test_web_plugins_follow_the_source_tree(self):
        for ids in [(), ("usage",), ("scheduler",), ("usage", "scheduler"), ("monitor",),
                    ("terminal",), ("memory",), ("change_review",), ("change_review", "monitor", "usage", "scheduler", "terminal", "memory")]:
            with self.subTest(plugins=ids):
                plugins = self.root / "plugins"
                if plugins.exists():
                    shutil.rmtree(plugins)
                for name in ids:
                    folder = plugins / name / "web"
                    folder.mkdir(parents=True)
                    (folder / (name + ".js")).write_text("export const enabled = true;")
                    if name == "monitor":
                        (folder / "monitor.css").write_text(".monitor-metrics { display: flex; }")
                output = self.root / ("web-" + "-".join(ids))
                build(output, web=True, root=self.root, profile="auto")
                self.assertEqual({p.stem for p in (output / "plugins").glob("*.js")}, set(ids))
                self.assertEqual((output / "plugins/monitor.css").is_file(), "monitor" in ids)
                self.assertTrue((output / "app.js").is_file())

    def test_web_profiles(self):
        with self.assertRaisesRegex(ValueError, "缺少 Web 插件"):
            build(self.root / "missing", web=True, root=self.root, profile="full")
        self.assertFalse((self.root / "missing").exists())
        for plugin in WEB_PLUGINS:
            folder = self.root / "plugins" / plugin / "web"
            folder.mkdir(parents=True)
            (folder / (plugin + ".js")).write_text("export const enabled = true;")
        with patch.dict(os.environ, {}, clear=True):
            default = self.root / "default"
            build(default, web=True, root=self.root)
            self.assertFalse((default / "plugins").exists())
            self.assertIn("const packaged = [];", (default / "plugins.js").read_text())
        for profile in ("minimal", "full"):
            output = self.root / profile
            build(output, web=True, root=self.root, profile=profile)
            files = {p.stem for p in (output / "plugins").glob("*.js")}
            self.assertEqual(files, WEB_PLUGINS if profile == "full" else set())
            registry = (output / "plugins.js").read_text()
            self.assertIn(f"const packaged = {json.dumps(sorted(files))};", registry)

    def test_only_builtin_sources(self):
        shutil.rmtree(self.root / "extensions")
        catalog, bodies = collect(self.root)
        self.assertEqual(set(bodies), {"basic", "role", "review"})
        self.assertEqual(catalog["initial"], "basic")

    def test_reject_unsafe_or_ambiguous_manifest(self):
        for fields in [dict(file="../local.txt"), dict(id="BASIC"), dict(id="../outside"),
                       dict(title=" "), dict(suggestName=1), dict(command="ignored")]:
            self.register(**fields)
            with self.subTest(fields=fields), self.assertRaises(ValueError):
                collect(self.root)

    def test_no_external_links_or_oversized_files(self):
        self.body.write_bytes(b"a" * 65537)
        with self.assertRaises(ValueError):
            collect(self.root)
        self.body.unlink()
        self.body.symlink_to(self.folder / "local.txt")
        with self.assertRaises(ValueError):
            collect(self.root)
        destination = self.root / "outside"
        self.folder.rename(destination)
        self.folder.symlink_to(destination, target_is_directory=True)
        with self.assertRaises(ValueError):
            collect(self.root)


if __name__ == "__main__":
    unittest.main()
