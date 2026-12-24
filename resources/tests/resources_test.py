"""扩展在构建时只贡献 Markdown，停用或替换不要求更改桌面客户端。"""
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "resources"))
from build_assets import build, collect


class Assets(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for folder in ["resources/templates", "resources/vendor"]:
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
            catalog = json.loads((output / "desktop" / "catalog.json").read_text())
            ids = [e["id"] for e in catalog["entries"]]
            self.assertEqual("demo" in ids, enabled)
            self.assertEqual((output / "desktop" / "demo/SKILL.md").exists(), enabled)
            self.assertFalse(list(output.rglob("local.txt")))
            self.assertIn(catalog["initial"], ids)
    def test_only_builtin_sources(self):
        shutil.rmtree(self.root / "extensions")
        catalog, bodies = collect(self.root)
        self.assertEqual(set(bodies), {"basic", "role"})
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
