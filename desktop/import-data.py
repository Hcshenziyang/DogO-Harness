"""One-time, consistent copy into a new private directory. The source stays untouched."""
from pathlib import Path
import os
import sqlite3
import shutil
import sys
import tempfile


def migrate(source, target):
    if not source.is_dir() or target.exists() or target.is_symlink():
        raise SystemExit("来源无效或目标数据目录已存在。未覆盖任何内容。")
    target.parent.mkdir(parents=True, exist_ok=True)
    os.umask(0o077)
    stage = Path(tempfile.mkdtemp(dir=target.parent, prefix=".dogo-import-"))
    try:
        database = source / "dogoharness.sqlite3"
        if database.is_file() and not database.is_symlink():
            with sqlite3.connect(database.as_uri() + "?mode=ro", uri=True) as old, \
                    sqlite3.connect(stage / database.name) as new:
                old.backup(new)
                if new.execute("PRAGMA quick_check").fetchone() != ("ok",):
                    raise SystemExit("数据库检查失败")
                if new.execute("SELECT 1 FROM sqlite_master WHERE name='runs'").fetchone() and new.execute(
                    "SELECT 1 FROM runs WHERE status IN ('running','queued','stopping') LIMIT 1"
                ).fetchone():
                    raise SystemExit("仍有任务进行中，请稍后再迁移。")
            new.close()
            old.close()
        env = source / ".env"
        if env.is_file() and not env.is_symlink():
            if any(line.strip().startswith(("DOGO_DB_PATH=", "DOGO_DATA_DIR=")) for line in env.read_text().splitlines()):
                raise SystemExit("发现自定义数据路径，请先核对来源目录。")
            shutil.copyfile(env, stage / env.name)
        configs = source / (database.name + ".connections")
        if configs.is_dir() and not configs.is_symlink():
            for item in configs.iterdir():
                if item.is_file() and not item.is_symlink() and item.suffix == ".json":
                    (stage / configs.name).mkdir(exist_ok=True)
                    shutil.copyfile(item, stage / configs.name / item.name)
        if target.exists() or target.is_symlink():
            raise SystemExit("目标已经创建，未覆盖")
        stage.rename(target)
    finally:
        if stage.exists():
            shutil.rmtree(stage)


if __name__ == "__main__":
    migrate(Path(sys.argv[1]).absolute(), Path(sys.argv[2]).absolute())
