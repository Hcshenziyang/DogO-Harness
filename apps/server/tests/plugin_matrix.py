"""隔离构建代表性或全部服务端插件组合，用桌面管道验证编译、挂载和关闭。"""
import argparse
from itertools import combinations
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[3]
PLUGINS = ("change_review", "collaboration", "delivery", "experience", "memory",
           "monitor", "scheduler", "terminal", "usage") + (("vision",) if os.uname().sysname == "Darwin" else ())


def combinations_for(exhaustive):
    # 默认覆盖零、一、两项、逐项缺失及全量，包含协作与交付的全部四种状态。
    sizes = range(len(PLUGINS) + 1) if exhaustive else (0, 1, 2, len(PLUGINS) - 1, len(PLUGINS))
    return [set(group) for size in sizes for group in combinations(PLUGINS, size)]


def check(binary, data, built, enabled):
    data.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith(("DOGO_", "LLM_"))}
    env.update(LLM_API_URL="http://127.0.0.1:9/v1/responses", LLM_API_KEY="fixture",
               LLM_MODEL="test", DOGO_DB_PATH=str(data / "history.sqlite3"),
               DOGO_DEFAULT_WORKSPACE=str(data), DOGO_DOCUMENTS_DIR=str(data / "docs"), DOGO_CHATGPT_DIR=str(data / "auth"))
    for name in enabled:
        env["DOGO_FEATURE_" + name.upper()] = "1"

    calls = [("capabilities", "GET", {}), ("usage", "GET", {}),
             ("monitor?section=active", "GET", {}),
             ("conversations", "POST", {}), ("tasks", "POST", {
                 "chat": 1, "agent_id": 1, "message": "test", "start": 1}),
             ("conversations/1/progress", "GET", {}), ("activity", "GET", {}),
             ("terminals", "GET", {}), ("processes", "GET", {}),
             ("processes", "POST", {"agent_id": 1, "command": "pwd"}),
             ("projects", "POST", {"name": "matrix"}),
             ("projects/1/notes", "GET", {}),
             ("conversations/1/runs/1/changes", "GET", {}),
             ("conversations/1/runs/1/changes", "POST", {"files": []}),
             ("conversations/1/runs/1/skill", "GET", {}),
             ("conversations/1/runs/1/graph", "GET", {}),
             ("conversations/1/runs/1/graph", "POST", {"id": 1, "action": "stop"}),
             ("conversations/1/runs/1/graph/1/promote", "POST", {"name": "test", "revision": 1}),
             ("delivery/check", "POST", {"text": "sample", "check": {
                 "path": "reply.md", "validators": [{"kind": "non_empty"}]}})]
    payload = "".join(json.dumps(dict(path=p, method=m, body=b)) + "\n" for p, m, b in calls)
    result = subprocess.run([binary, "--stdio"], cwd=data, env=env, text=True,
                            input=payload, capture_output=True, timeout=15)
    if not enabled <= built:
        assert result.returncode and "未构建的插件" in result.stderr, result
        return
    assert result.returncode == 0, result.stderr
    (caps, usage, monitor, chat, job, progress, activity, terminal, processes, launch,
     project, notes, changes, selection, skill, graph, action, promotion, delivery) = map(
         json.loads, result.stdout.splitlines())
    # 新会话没有运行记录。已挂载接口返回业务错误，路由缺失才会得到管道的数字状态码。
    assert graph.get("error") and not graph["error"].startswith(("404", "405")), graph
    if "collaboration" in enabled:
        assert action.get("error") and not action["error"].startswith(("404", "405")), action
        assert "已关闭" not in action["error"], action
    else:
        assert action["error"].startswith("405"), action
    if "experience" in enabled:
        assert skill["error"] == "仅可从成功任务生成技能", skill
        assert promotion["error"] == graph["error"], promotion
    else:
        assert skill["error"].startswith("404"), skill
        assert promotion["error"].startswith("404"), promotion
    if "delivery" in enabled:
        assert delivery["passed"] is True and isinstance(delivery["report"], str), delivery
    else:
        assert delivery["error"].startswith("404"), delivery
    assert changes == {"changes": []}, changes
    # 空选择由核心拒绝。未挂载时应只有 GET，无法到达写回事务。
    if "change_review" in enabled:
        assert selection["error"] == "请选择变更", selection
    else:
        assert selection["error"].startswith("405"), selection
    assert project["id"] == 1, project
    assert (data / "docs/agents/1/INSTRUCTIONS.md").is_file()
    assert (data / "docs/agents/1/MEMORY.md").is_file() == ("memory" in enabled)
    if "memory" in enabled:
        assert notes["body"] == "", notes
    else:
        assert notes["error"].startswith("404"), notes
    assert processes["sessions"] == [] and launch["error"].startswith("405"), (processes, launch)
    if "terminal" in enabled:
        assert terminal["sessions"] == [], terminal
    else:
        assert terminal["error"].startswith("404"), terminal
    assert "turns" in progress and "tasks" in activity, (progress, activity)
    if "monitor" in enabled:
        assert monitor["rows"] == [] and monitor["slots"] > 0, monitor
    assert set(caps["features"]) == set(caps["plugins"]) == enabled, caps
    assert chat["id"] == 1, chat
    assert ("usage" in usage) == ("usage" in enabled), usage
    assert ("id" in job) == ("scheduler" in enabled), job
    for key, response in [("monitor", monitor), ("usage", usage), ("scheduler", job)]:
        if key not in enabled:
            assert response["error"].startswith(("404", "405")), response


def verify(binary, root, built, configurations):
    for enabled in configurations:
        with tempfile.TemporaryDirectory(dir=root) as data:
            try:
                check(binary, Path(data) / "data", built, enabled)
            except Exception:
                print("FAIL built", sorted(built), "enabled", sorted(enabled), flush=True)
                raise
    print("PASS", sorted(built), "×", len(configurations), "runtime configurations", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--exhaustive", action="store_true", help="对全部构建与启动配置")
    mode.add_argument("--binary", type=Path, help="只检查给定 Full 可执行文件的全部启动配置")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="dogo-matrix-") as tmp:
        root = Path(tmp)
        if args.binary:
            verify(args.binary.resolve(strict=True), root, set(PLUGINS), combinations_for(True))
            return
        configurations = combinations_for(args.exhaustive)
        for name in ["Cargo.toml", "Cargo.lock"]:
            shutil.copy2(ROOT / name, root)
        for folder in ["crates", "apps/server"]:
            shutil.copytree(ROOT / folder, root / folder)
        for built in configurations:
            for name in PLUGINS:
                path = root / "plugins" / name
                if name in built and not path.exists():
                    shutil.copytree(ROOT / "plugins" / name, path)
                if name not in built and path.exists():
                    shutil.rmtree(path)
            command = ["cargo", "build", "--locked", "--offline", "-p", "dogoharness",
                       "--target-dir", str(root / "target"), "--no-default-features"]
            if built:
                command.extend(["--features", ",".join(sorted(built))])
            subprocess.run(command, cwd=root, check=True)
            verify(root / "target/debug/dogoharness", root, built, configurations)


if __name__ == "__main__":
    main()
