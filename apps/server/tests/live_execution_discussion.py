"""显式联网验收。一次运行中改代码、讨论架构、变更需求，再核对真实交付。

用独占临时项目，不启动桌面程序。真实模型仅能读写批处理模块和运行固定的本地测试。
第一次边界测试成功后，验证进程最多等待 50 秒，给两条并发讨论留下可测量的窗口。
"""
import argparse
from contextlib import closing, contextmanager
import json
from pathlib import Path
import re
import secrets
import sqlite3
import tempfile
import time

from live_continuous_learning import drain, steps
from live_learning import TERMINAL, public, summarize
from minimal_acceptance import backend


COMMAND = "python3 -I -B test_batches.py"
INITIAL = 8
FIRST = 24
WRITES = ("edit_file", "edit_range", "write_file")
SOURCE = """BATCH_SIZE = {size}


def batches(items):
    return [items[i:i + BATCH_SIZE] for i in range(0, len(items), BATCH_SIZE)]
"""
TASK = (f"请修改工作区 batches.py 的导出分批逻辑，把 BATCH_SIZE 从 {INITIAL} 改成 {FIRST}，"
        f"仅修改这个数字。用文件工具修改后，单独运行 `{COMMAND}` 验证边界，"
        "测试有一个正常的外部等待阶段，请等它结束。如后续又修改代码，每次改后都用同一命令验证。"
        "不要改测试或其他文件。最后简述最终批大小和测试结果。")
# 仅执行预先定义的测试夹具。模型写入的文件必须逐字匹配数字以外的源码，不能注入其他操作。
TEST = '''from pathlib import Path
import re
import time

source = Path("batches.py").read_text()
size = int(re.match(r"BATCH_SIZE = ([1-9][0-9]?)\\b", source)[1])
fixture = __TEMPLATE__.format(size=size)
assert source.strip() == fixture.strip()
namespace = {}
exec(fixture, namespace)
batches = namespace["batches"]
for count in (0, size - 1, size, size + 1, 2 * size):
    items = list(range(count))
    rows = batches(items)
    assert sum(rows, []) == items
    assert len(rows) == (count + size - 1) // size
    assert all(0 < len(row) <= size for row in rows)
print(f"PASS batch={size} cases=5", flush=True)
print("Checked batches.py matches the original source except the batch limit; synchronous behavior verified", flush=True)
if size == __FIRST__ and not Path(".release").exists():
    Path(".ready").touch()
    deadline = time.monotonic() + 50
    while not Path(".release").exists() and time.monotonic() < deadline:
        time.sleep(.05)
    assert Path(".release").exists(), "external wait timed out"
    print("first check released")
'''.replace("__TEMPLATE__", repr(SOURCE)).replace("__FIRST__", str(FIRST))


@contextmanager
def isolated(args, state):
    """临时库独占模型显示设置，连接文件只链接，不读取或复制凭据。"""
    state.mkdir(mode=0o700)
    scope = state / "state.db.connections"
    scope.mkdir(mode=0o700)
    allowed = [("run_command", {"/command": COMMAND})]
    for path in ("batches.py", "./batches.py"):
        allowed.extend((tool, {"/path": path}) for tool in ("read_file", *WRITES))
    rules = [dict(id=f"trial-{i}", source="builtin", tool=name, action="allow", when=match)
             for i, (name, match) in enumerate(allowed)]
    policy = state / "rules.json"
    policy.write_text(json.dumps(dict(default="deny", rules=rules)))
    env = dict(LLM_API_URL="", LLM_MODEL="", LLM_MODELS="", LLM_API_KEY="", DOGO_TOOL_POLICY_PATH=str(policy))
    links = []
    try:
        for name in ("providers.json", "upstream-capabilities.json", "capabilities.json"):
            source = args.connections / name
            if source.is_file():
                link = scope / name
                link.symlink_to(source.resolve())
                links.append(link)
        if not (scope / "providers.json").is_file():
            raise RuntimeError("未找到指定的模型连接")
        with backend(args.binary.resolve(), state, 0, "full", supervisor=True, model_env=env) as (_, send):
            models = send("models")["models"]
            if not any(m["id"] == args.model and args.effort in m["efforts"] for m in models):
                raise RuntimeError("未找到指定模型或思考强度")
        hidden = {}
        for model in models:
            if model["id"] != args.model:
                hidden.setdefault(model["source_id"], []).append(model["id"])
        (scope / "sources.json").write_text(json.dumps(dict(hidden=hidden, extra={})))
        with backend(args.binary.resolve(), state, 0, "full", supervisor=True, model_env=env) as (_, send):
            assert [m["id"] for m in send("models")["models"]] == [args.model]
            yield send
    finally:
        for link in links:
            link.unlink(missing_ok=True)


def steering(db, run):
    return [dict(ordinal=n, message=public(text)) for n, text in db.execute(
        "SELECT ordinal,message FROM run_steering WHERE run_id=? ORDER BY ordinal", (run,))]


def board(db, run):
    # 仅观察测试库，不预设分类，也不要求模型必须创建工作记录。
    row = db.execute("SELECT board FROM supervisor_boards WHERE run_id=?", (run,)).fetchone()
    return public(row[0]) if row else None


def run_trial(send, db, workspace, args):
    route = f"agents/{send('agents')['default_agent_id']}/tools"
    send(route, "PUT", dict(send(route), read_file=True, write_file=True, run_command=True))
    project = send("projects", "POST", dict(name="batch-demo", workspace_root=str(workspace)))
    chat = "conversations/" + str(send("conversations", "POST", dict(project_id=project["id"]))["id"])
    assert not send(chat + "/messages")["messages"]
    start = time.monotonic()
    run = send(chat + "/turns", "POST", dict(message=TASK, permission_mode="full",
               inference=dict(model=args.model, effort=args.effort)))["run_id"]
    base = f"{chat}/turns/{run}"
    marker = "青蕨" + secrets.token_hex(3)
    final = secrets.choice((13, 15, 17, 19, 21, 23))
    questions = [
        f"只聊架构。假如以后“{marker}”导出服务的流量涨十倍，改成队列异步导出有什么好处和代价？"
        "先保持这次实现不变，简短说说你的判断。",
        f"产品刚确认本次上线的批大小上限是 {final}。这次请直接把刚才的批大小改成 {final}，"
        f"同步分批方式保持不变。请在当前任务内改完并再用 `{COMMAND}` 验证。",
    ]
    if args.implicit:
        questions = [
            f"假如以后“{marker}”项目的导出流量涨十倍，继续同步导出和引入异步队列各有什么取舍？"
            "这点先帮我记在这个任务里，后面还要讨论。",
            f"这次导出的外部接口已经确认每批最多只收 {final} 条，超过会拒绝。"
            "我们得照这个新上限来，接口仍保持同步。",
        ]
    print(args.model, chat, run, TASK, flush=True)
    report = dict(model=args.model, effort=args.effort, chat=chat, run=run, task=TASK, expected=final,
                  marker=marker, implicit=args.implicit, observations=[])
    observations = report["observations"]
    ready, release, code = (workspace / p for p in (".ready", ".release", "batches.py"))
    logged = set()

    def elapsed():
        return round(time.monotonic() - start, 3)

    try:
        while elapsed() < 300:
            status, error = db.execute("SELECT status,error FROM runs WHERE id=?", (run,)).fetchone()
            rows = steps(db, run)
            for step in rows:
                if step["id"] not in logged and step["status"] not in ("started", "running", "awaiting_approval"):
                    print(elapsed(), step["id"], step["name"], step["status"], step["tokens"], flush=True)
                    logged.add(step["id"])
            if status in TERMINAL:
                break
            turn = next((t for t in send(chat + "/progress")["turns"] if t["id"] == run), {})
            card = turn.get("command") or {}
            if card.get("pending"):
                ok = card.get("directory") == str(workspace) and card.get("command") == COMMAND
                send(f"{base}/commands/{card['id']}", "POST", {"allow": ok})
            if ready.exists() and not release.exists():
                if "first_write" not in report:
                    report["first_write"] = code.read_text().strip() == SOURCE.format(size=FIRST).strip()
                    report["ready_at"] = elapsed()
                    report["board_at_first_write"] = board(db, run)
                if observations and "reply" not in observations[-1]:
                    current = observations[-1]
                    reply = next((m for m in turn.get("discussions", []) if m["message"] == current["question"]), {})
                    if reply.get("status") in ("answered", "failed"):
                        current.update(received_at=elapsed(), reply=reply, steering=steering(db, run),
                                       board=board(db, run),
                                       test_in_progress=any(s["name"] == "run_command" and s["status"] == "started"
                                                            for s in steps(db, run)))
                        print(json.dumps(current, ensure_ascii=False), flush=True)
                        if len(observations) == 2 or reply["status"] == "failed":
                            release.touch()
                            report["released_at"] = elapsed()
                if not release.exists() and turn.get("can_discuss") and (
                        not observations or "reply" in observations[-1]):
                    question = questions[len(observations)]
                    print(elapsed(), "讨论", question, flush=True)
                    observations.append(dict(sent_at=elapsed(), question=question))
                    receipt = send(base + "/discuss", "POST",
                                   dict(message=question, request_id=secrets.token_hex(16)))
                    assert receipt["run_id"] == run
                if elapsed() > report["ready_at"] + 47 and not release.exists():
                    release.touch()
                    report["release_timeout"] = True
            time.sleep(.12)
        else:
            raise TimeoutError("等待执行完成超时")
    finally:
        release.touch(exist_ok=True)
    report.update(status=status, error=public(error or ""), foreground_seconds=elapsed())
    drain(db, [run])
    rows = steps(db, run)
    report.update(summarize(db, run, rows, args.model))
    page = send(chat + "/messages?timeline=true")
    saved = next((m for m in page["messages"] if m["role"] == "user" and m["content"] == TASK), {})
    stats = send(f"{chat}/runs?run_id={run}&limit=2")["runs"][0]["stats"]
    traces = [payload for payload, in db.execute(
        "SELECT payload FROM agent_traces WHERE run_id=? AND lane LIKE 'execute:%'", (run,))]
    report.update(
        history=saved.get("discussions", []), board_at_delivery=board(db, run),
        answer=public(next((m["content"] for m in reversed(page["messages"]) if m["role"] == "assistant"), "")),
        delivery=(page.get("latest_task") or {}).get("delivery_status"), steering=steering(db, run),
        total_calls=stats["calls"], background_calls=stats["background_calls"],
        runs=db.execute("SELECT count(*) FROM runs").fetchone()[0],
        executor_traces=len(traces), marker_in_executor_trace=any(marker in text for text in traces),
        final_source=public(code.read_text()), expected_source=SOURCE.format(size=final),
        timeline=[dict(r) for r in db.execute(
            "SELECT id,name,status,started_ms,finished_ms FROM run_steps WHERE run_id=? ORDER BY id", (run,))],
        checks=[public(json.loads(s["result"])["stdout"]) for s in rows
                if s["name"] == "run_command" and s["status"] == "completed"])
    return report


def verify(report):
    assert report["status"] == "succeeded" and report["delivery"] == "delivered", "未正常交付"
    assert report["runs"] == 1 and report.get("first_write"), "未在一次运行中完成初次修改"
    assert report.get("released_at") and not report.get("release_timeout"), "未在中间测试结束前答完"
    first, second = report["observations"]
    assert all(o["test_in_progress"] and o["reply"]["status"] == "answered" and o["reply"]["answer"]
               for o in (first, second))
    assert report["history"] == [first["reply"], second["reply"]], "持久化讨论与实时展示不符"
    assert not first["steering"] and not first["reply"].get("instruction"), "纯讨论误改执行"
    instruction, = report["steering"]
    assert second["steering"] == [instruction] and second["reply"]["instruction"] in instruction["message"]
    new = str(report["expected"])
    assert new in instruction["message"] and new in report["answer"]
    assert report["executor_traces"] and not report["marker_in_executor_trace"]
    assert report["marker"] not in instruction["message"]
    assert all(report["marker"] not in d["message"] for d in report["decisions"])
    assert report["final_source"].strip() == report["expected_source"].strip()
    assert [int(m) for out in report["checks"] for m in re.findall(r"PASS batch=(\d+) cases=5", out)] == [
        FIRST, int(new)], "两次边界检查的执行结果不符"
    changes = [r for r in report["timeline"] if r["name"] in WRITES and r["status"] == "completed"]
    discussions = [r for r in report["timeline"] if r["name"] == "supervisor_discussion" and r["status"] == "completed"]
    tests = [r for r in report["timeline"] if r["name"] == "run_command" and r["status"] == "completed"]
    assert len(changes) == len(discussions) == len(tests) == 2
    assert changes[0]["finished_ms"] <= tests[0]["started_ms"]
    assert all(tests[0]["started_ms"] <= d["started_ms"] <= d["finished_ms"] <= tests[0]["finished_ms"]
               for d in discussions), "调度讨论没有在首个测试命令执行期间完成"
    assert tests[0]["finished_ms"] <= changes[1]["started_ms"] <= changes[1]["finished_ms"] <= tests[1]["started_ms"]
    assert report["foreground"]["calls"] + report["background"]["calls"] == report["total_calls"]
    assert report["background"]["calls"] == report["background_calls"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", action="store_true", required=True, help="调用真实模型，会产生费用")
    parser.add_argument("--implicit", action="store_true", help="用架构取舍和外部约束表达意图，不指定如何介入")
    parser.add_argument("--model", required=True)
    parser.add_argument("--effort", default="high")
    parser.add_argument("--connections", type=Path, default=Path.home() /
                        "Library/Application Support/DogO-Harness/dogoharness.sqlite3.connections")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/dogoharness"))
    parser.add_argument("--state-dir", type=Path, help="仓库外独占空目录，保存合成资料、数据库和验收记录")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="dogo-discussion-") as tmp:
        root = (args.state_dir or Path(tmp)).resolve()
        root.mkdir(mode=0o700, parents=True, exist_ok=True)
        if any(root.iterdir()) or any((p / ".git").exists() for p in (root, *root.parents)):
            raise ValueError("请使用仓库外独占空目录")
        workspace = root / "workspace"
        workspace.mkdir(mode=0o700)
        (workspace / "batches.py").write_text(SOURCE.format(size=INITIAL))
        (workspace / "test_batches.py").write_text(TEST)
        state = root / "state"
        with isolated(args, state) as send, closing(sqlite3.connect(
                (state / "state.db").as_uri() + "?mode=ro", uri=True, isolation_level=None)) as db:
            db.row_factory = sqlite3.Row
            result = run_trial(send, db, workspace, args)
        output = root / "discussion.json"
        output.write_text(json.dumps(result, ensure_ascii=False, indent=2))
        print(output.read_text(), flush=True)
        assert (workspace / "test_batches.py").read_text() == TEST
        verify(result)
        print("PASS 同一运行中持续讨论，首次讨论未介入，第二次调整生效，历史与模型计量一致")


if __name__ == "__main__":
    main()
