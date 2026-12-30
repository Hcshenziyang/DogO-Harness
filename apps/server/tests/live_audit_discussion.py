"""显式联网。在一次代码修改中，按用户原话询问另一模块的函数清单。

本地独立提取函数签名，不接入数据库、不复制 SQL 实现。主线测试用两次真实写入、
同一条固定验证命令和两个短暂同步点观测重叠。只记录调度选择，不要求它指定路线。
"""
import argparse
from collections import Counter
from contextlib import closing, contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import secrets
import sqlite3
import subprocess
import time

from live_continuous_learning import drain, steps
from live_execution_discussion import board, steering, WRITES
from live_learning import BACKGROUND, public, summarize, TERMINAL
from minimal_acceptance import backend


SQL = Path("dbs/platform/sql/audit_private/functions")
QUESTION = "当前audit private有哪些function？凝练列出来下，给我看看"
COMMAND = "python3 -I -B test_batches.py"
TASK = (f"请在 batches.py 中分两步调整批处理大小。先只把 EXPORT_SIZE 从 8 改为 24，"
        f"用文件工具修改后单独运行 `{COMMAND}`，通过后再只把 IMPORT_SIZE 从 10 改为 16，"
        "再单独运行同一条命令。测试会等待外部信号，请等它正常结束。不要动其他文件。"
        "最后用一句话告诉我最终数值和两轮测试结果。")
SOURCE = """EXPORT_SIZE = {export}
IMPORT_SIZE = {ingest}


def batches(items, exporting):
    size = EXPORT_SIZE if exporting else IMPORT_SIZE
    return [items[i:i + size] for i in range(0, len(items), size)]
"""
PHASES = [SOURCE.format(export=e, ingest=i) for e, i in ((8, 10), (24, 10), (24, 16))]
# 仅执行脚本自带的已知源码，模型修改的工作文件只用于逐字比对。
TEST = '''from pathlib import Path
import time

expected = __PHASES__
stage = 2 if Path(".first_pass").exists() else 1
assert Path("batches.py").read_text().strip() == expected[stage].strip()
ns = {}
exec(expected[stage], ns)
for exporting, size in ((True, 24), (False, 10 if stage == 1 else 16)):
    for n in (0, size - 1, size, size + 1, size * 2):
        items = list(range(n))
        rows = ns["batches"](items, exporting)
        assert sum(rows, []) == items
        assert len(rows) == (n + size - 1) // size
        assert all(0 < len(row) <= size for row in rows)
print(f"PASS phase={stage} export=24 import={10 if stage==1 else 16} cases=10 source_exact=true", flush=True)
Path(f".ready{stage}").touch()
end = time.monotonic() + 50
while not Path(f".release{stage}").exists() and time.monotonic() < end:
    time.sleep(.05)
assert Path(f".release{stage}").exists(), "external wait timed out"
if stage == 1:
    Path(".first_pass").touch()
else:
    print("PASS both phases verified")
'''.replace("__PHASES__", repr(PHASES))

# 两种来源都只允许当前项目实际使用的声明子集。裸签名必须整份文件匹配，不能夹带实现或注释。
IDENT = r"[a-z_][a-z_0-9]*"
TYPE = rf"{IDENT}(?:\.{IDENT})?(?:\[\])?"
FIELD = rf"{IDENT}\s+{TYPE}"
ARGUMENT = rf"{FIELD}(?:\s+default\s+(?:null|true|false|'{{}}'))?"
RETURNS = rf"(?:table\s*\(\s*{FIELD}(?:\s*,\s*{FIELD})*\s*\)|(?:setof\s+)?{TYPE})"
DECLARATION = (rf"^create\s+(?:or\s+replace\s+)?function\s+audit_private\.({IDENT})"
               rf"\s*\(\s*(?:{ARGUMENT}(?:\s*,\s*{ARGUMENT})*)?\s*\)\s*returns\s+({RETURNS})")
SIGNATURE = re.compile(DECLARATION + r"(?=\s+language\b)", re.I | re.M | re.ASCII)
STUB = re.compile(DECLARATION + r"\s*;\s*\Z", re.I | re.ASCII)


def fixture(root, source, *, signatures=False):
    """按 SQL 声明提取基准，并与当前目录文件名逐一交叉核对，避免静态答案。"""
    workspace = root / "workspace"
    (workspace / SQL).mkdir(parents=True, mode=0o700)
    names = []
    for file in sorted(source.glob("*.sql")):
        if file.is_symlink() or not file.is_file():
            raise ValueError("源目录包含非普通 SQL 文件")
        text = file.read_text()
        matches = list((STUB if signatures else SIGNATURE).finditer(text))
        if len(matches) != 1 or matches[0][1] != file.stem:
            raise ValueError("SQL 声明与单文件单函数约定不符，请核对源目录")
        definition = matches[0]
        header = " ".join(text[definition.start():definition.end(2)].split())
        if len(header) > 1024:
            raise ValueError("签名超出长度上限，停止导出")
        (workspace / SQL / file.name).write_text(header + ";\n")
        names.append(definition[1])
    if not names:
        raise ValueError("没有提取到函数声明")
    (workspace / "batches.py").write_text(PHASES[0])
    (workspace / "test_batches.py").write_text(TEST)
    return workspace, names


def signature_digest(workspace):
    """对照两轮测试是否用了同一组声明，也检查运行中有没有改动 SQL 文件。"""
    digest = sha256()
    for file in sorted((workspace / SQL).glob("*.sql")):
        digest.update(file.read_bytes())
    return digest.hexdigest()


def git(workspace, *args):
    env = dict(HOME=str(workspace.parent), PATH=os.defpath, GIT_CONFIG_NOSYSTEM="1",
               GIT_CONFIG_GLOBAL=os.devnull, GIT_TERMINAL_PROMPT="0")
    return subprocess.check_output(
        ["git", "--no-optional-locks", "-c", f"core.hooksPath={os.devnull}", *args],
        cwd=workspace, env=env, text=True, timeout=20).strip()


def commit_fixture(workspace):
    """只在新建的隔离目录创建无远端的本地基准，给调度者选择 Git 基准的机会。"""
    git(workspace, "init", "-q", "--template=", "-b", "main")
    if Path(git(workspace, "rev-parse", "--absolute-git-dir")) != workspace / ".git":
        raise RuntimeError("测试仓库目录异常")
    git(workspace, "add", "--", "batches.py", "test_batches.py", str(SQL))
    git(workspace, "-c", "user.name=Audit Test", "-c", "user.email=test@example.invalid",
        "commit", "-q", "--no-gpg-sign", "-m", "Local audit fixture")
    return git(workspace, "rev-parse", "HEAD")


@contextmanager
def isolated(args, state):
    # 连接保存在隔离工作区以外；真实测试不改用户的模型列表、数据库、权限和个人策略。
    scope = state / "state.db.connections"
    scope.mkdir(parents=True, mode=0o700)
    allowed = [("run_command", {"/command": COMMAND}), ("read_file", {}), ("search_files", {})]
    allowed.extend((tool, {"/path": path}) for tool in WRITES for path in ("batches.py", "./batches.py"))
    rules = [dict(id=f"trial-{i}", source="builtin", tool=name, action="allow", when=when)
             for i, (name, when) in enumerate(allowed)]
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


def compare(names, answer):
    # 中文标点、反引号、模式限定符、参数签名都不会影响逐个标识符比对。
    words = set(re.findall(r"[a-z_][a-z_0-9]*", answer.replace(r"\_", "_").lower()))
    expected = set(names)
    extras = sorted(w for w in words - expected - {"audit_private"} if "_" in w and not w.startswith("_"))
    return dict(expected=len(names), found=len(words & expected), missing=sorted(expected - words),
                other_identifiers=extras, names=names)


def object_fields(text):
    try:
        data = json.loads(text)
    except (TypeError, ValueError):
        return {}
    return data if isinstance(data, dict) else {}


def dispatch_evidence(db, run, rows, calls):
    """将实际派工、工作区操作、工具及计量按步骤关联。一次并行派多位不能算作重派。"""
    events, controls = [], []
    linked = {}
    by_id = {r["id"]: r for r in rows}
    for row in rows:
        info = object_fields(row["detail"])
        if row["name"] == "supervisor_assignment" and info.get("agent_id") is not None:
            linked[row["id"]] = info["agent_id"]
        if row["name"] == "supervisor_workspace":
            events.append(dict(step=row["id"], status=row["status"], operation=info.get("operation"),
                               workspace_id=info.get("workspace_id"), kind=info.get("kind"),
                               result=public(row["result"] or "")))
        if row["name"] == "supervisor_discussion":
            controls.append(dict(step=row["id"], status=row["status"], result=public(row["result"] or "")))
    for step in calls:
        row = by_id[step["id"]]
        agent_id = linked.get(step["worker_step"] or step["id"])
        if agent_id is not None:
            step["discussion_agent"] = agent_id
        if row["model"]:
            step.update(model=row["model"], tokens=row["tokens"], retries=row["retries"])
        if row["kind"] == "tool":
            path = object_fields(row["detail"]).get("path")
            if isinstance(path, str):
                step["path"] = public(path)
            if row["name"] == "run_command":
                step["exit_code"] = object_fields(row["result"]).get("exit_code")
    workers = []
    for row in db.execute("""
            SELECT id,discussion_id,status,spec,detail,created_ms,updated_ms
            FROM discussion_agents WHERE run_id=? ORDER BY id""", (run,)):
        worker = dict(row)
        spec = json.loads(worker.pop("spec"))
        detail = json.loads(worker.pop("detail"))
        executed = [s for s in calls if s.get("discussion_agent") == worker["id"]]
        previous = [w for w in workers if w["discussion_id"] == worker["discussion_id"]
                    and w["updated_ms"] < worker["created_ms"]]
        # 内联创建会由服务回填编号，不能误认成模型选择了已有工作区。
        inline = spec.get("workspace")
        requested = spec.get("workspace_id") if not inline else None
        choice = "inline" if inline else "explicit" if requested is not None else "default"
        mounted = next((object_fields(by_id[s["id"]]["detail"]).get("workspace_id")
                        for s in executed if s["name"] == "supervisor_assignment"), None)
        actual = detail.get("workspace_id") or mounted
        kind = "shared" if actual == "shared" else next((
            event["kind"] for event in events if actual and event["workspace_id"] == actual
            and event["operation"] == "create_workspace" and event["status"] == "completed"), None)
        worker.update(
            mode=spec.get("mode"), reason=public(spec.get("reason") or ""), message=public(spec.get("message") or ""),
            choice=choice, requested_id=requested, workspace=inline, workspace_id=actual, kind=kind,
            freshness=detail.get("freshness"), drift=detail.get("drift"),
            staged=detail.get("staged"), merged=detail.get("merged"),
            calls=sum("model" in s for s in executed), tokens=sum(s.get("tokens", 0) for s in executed),
            tools=dict(Counter(s["name"] for s in executed if s["kind"] == "tool")),
            read_main_steps=[s["id"] for s in executed if s["name"] == "read_file"
                             and s.get("path") in ("batches.py", "./batches.py") and s["status"] == "completed"],
            after_workers=[w["id"] for w in previous])
        workers.append(worker)
    counts = Counter()
    for step in calls:
        if "model" not in step:
            continue
        if step["name"] in BACKGROUND:
            counts["background"] += 1
        elif step["name"] == "supervisor_discussion":
            counts["discussion"] += 1
        elif "discussion_agent" in step:
            counts["independent"] += 1
        else:
            counts["main"] += 1
    return dict(workers=workers, workspace_events=events, discussion_controls=controls,
                later_assignments=[w["id"] for w in workers if w["after_workers"]],
                model_calls=dict(counts))


def observe(send, db, workspace, args, result):
    route = f"agents/{send('agents')['default_agent_id']}/tools"
    send(route, "PUT", dict(send(route), read_file=True, write_file=True, run_command=True))
    project = send("projects", "POST", dict(name="export-demo", workspace_root=str(workspace)))
    chat = "conversations/" + str(send("conversations", "POST", dict(project_id=project["id"]))["id"])
    assert not send(chat + "/messages")["messages"]
    start = time.monotonic()
    def elapsed():
        return round(time.monotonic() - start, 3)

    task = TASK
    if args.git_fixture:
        # 说明信号来源和已生效的命令限制，不指定工作区或讨论的处理方式。
        task += (f"外部测试程序正在运行，它会自动发出放行信号，无需自行发送。"
                 f"两次只允许原样运行 `{COMMAND}`，请直接等待返回，不要包装命令、重定向或自行创建信号文件。")
    run = send(chat + "/turns", "POST", dict(message=task, permission_mode="full",
               inference=dict(model=args.model, effort=args.effort)))["run_id"]
    base = f"{chat}/turns/{run}"
    result.update(chat=chat, run=run, task=task, question=QUESTION, samples=[])
    print(args.model, chat, run, task, flush=True)
    seen = set()
    state = None
    try:
        while elapsed() < 360:
            status, error = db.execute("SELECT status,error FROM runs WHERE id=?", (run,)).fetchone()
            for step in steps(db, run):
                if step["id"] not in seen and step["status"] not in ("started", "running", "awaiting_approval"):
                    print(elapsed(), step["id"], step["name"], step["status"], step["tokens"], flush=True)
                    seen.add(step["id"])
            if status in TERMINAL:
                break
            turn = next((t for t in send(chat + "/progress")["turns"] if t["id"] == run), {})
            card = turn.get("command") or {}
            if card.get("pending"):
                ok = card.get("directory") == str(workspace) and card.get("command") == COMMAND
                send(f"{base}/commands/{card['id']}", "POST", {"allow": ok})
            if "sent_at" in result:
                entry = next((q for q in turn.get("discussions", []) if q["message"] == QUESTION), None)
                if entry and entry != state:
                    state = entry
                    result["samples"].append(dict(at=elapsed(), discussion=entry))
                    print(elapsed(), "讨论", entry["status"], "执行者", len(entry.get("agents") or []), flush=True)
                    if entry["status"] in ("answered", "failed") and "received_at" not in result:
                        result.update(received_at=elapsed(), received_ms=time.time_ns() // 1_000_000, reply_during_run=entry,
                                      board_at_reply=board(db, run), steering_at_reply=steering(db, run))
            for stage in (1, 2):
                release = workspace / f".release{stage}"
                if release.exists() or not (workspace / f".ready{stage}").exists():
                    continue
                key = f"ready{stage}"
                if key not in result:
                    result[key] = dict(at=elapsed(), matches=(workspace / "batches.py").read_text().strip() ==
                                       PHASES[stage].strip())
                if stage == 1 and "sent_at" not in result and turn.get("can_discuss"):
                    result.update(sent_at=elapsed(), sent_ms=time.time_ns() // 1_000_000)
                    print(elapsed(), "提问", QUESTION, flush=True)
                    receipt = send(base + "/discuss", "POST",
                                   dict(message=QUESTION, request_id=secrets.token_hex(16)))
                    assert receipt["run_id"] == run
                # 只让测试进程短暂等待，避免脚本自身把主线串行阻塞在答复之前。
                delay = elapsed() - result[key]["at"]
                if (stage == 1 and "sent_at" in result and delay >= 15) or (
                        stage == 2 and "received_at" in result) or delay >= 46:
                    release.touch()
                    result[f"released{stage}"] = elapsed()
            time.sleep(.1)
        else:
            raise TimeoutError("未在 360 秒内交付")
    finally:
        for stage in (1, 2):
            (workspace / f".release{stage}").touch(exist_ok=True)
    result.update(status=status, error=public(error or ""), foreground_seconds=elapsed())
    drain(db, [run])


def collect(send, db, workspace, result, names):
    chat, run = result["chat"], result["run"]
    rows = steps(db, run)
    result.update(summarize(db, run, rows, result["model"]))
    page = send(chat + "/messages?timeline=true")
    saved = next((m for m in page["messages"] if m.get("trace_id") == run), {})
    stats = send(f"{chat}/runs?run_id={run}&limit=2")["runs"][0]["stats"]
    discussions = saved.get("discussions", [])
    question = next((item for item in discussions if item.get("message") == QUESTION), {})
    answer = question.get("answer") or ""
    calls = [dict(row) for row in db.execute(
        "SELECT id,name,kind,status,started_ms,finished_ms,worker_step FROM run_steps WHERE run_id=? ORDER BY id",
        (run,))]
    traces = [dict(row) for row in db.execute(
        "SELECT lane,count(*) entries FROM agent_traces WHERE run_id=? GROUP BY lane", (run,))]
    result.update(dispatch_evidence(db, run, rows, calls))
    workers = result["workers"]
    verification, = db.execute(
        "SELECT json_extract(receipt,'$.verification.status') FROM task_rounds WHERE run_id=?", (run,)).fetchone()
    result.update(
        verification=verification, history=discussions, board_at_delivery=board(db, run), discussion_reply=answer,
        comparison=compare(names, answer), agents=question.get("agents") or [],
        final_answer=next((m["content"] for m in reversed(page["messages"]) if m["role"] == "assistant"), ""),
        delivery=(page.get("latest_task") or {}).get("delivery_status"), steering=steering(db, run),
        total_calls=stats["calls"], background_calls=stats["background_calls"], timeline=calls, traces=traces,
        run_count=db.execute("SELECT count(*) FROM runs").fetchone()[0],
        final_source=(workspace / "batches.py").read_text(),
        checks=[object_fields(r["result"]).get("stdout", "") for r in rows
                if r["name"] == "run_command" and r["status"] == "completed"
                and object_fields(r["result"]).get("exit_code") == 0])
    if "received_at" in result:
        result["latency_s"] = round(result["received_at"] - result["sent_at"], 3)
    primary_writes = [s for s in calls if s["name"] in WRITES and not s["worker_step"]
                      and s["status"] == "completed"]
    result["main_signal"] = dict(
        intervened=bool(result["steering"]),
        interrupted=[r["id"] for r in calls if r["status"] == "interrupted" and r["kind"] == "model"],
        redispatched=[r["step"] for r in result["decisions"] if r["phase"] == "steer"],
        execution_lanes=[t["lane"] for t in traces if t["lane"].startswith("execute:")],
        primary_writes=[s["id"] for s in primary_writes],
        write_during_side=[s["id"] for s in primary_writes if any(
            w["created_ms"] <= s["started_ms"] <= w["updated_ms"] for w in workers)],
        edited_before_reply=any(result.get("sent_ms", 0) < s["finished_ms"] <= result.get("received_ms", 0)
                                for s in primary_writes))
    result["test_observation"] = dict(
        finished=question.get("status") == "answered",
        answer_during_execution="received_at" in result,
        sent_in_first_test=any(r["name"] == "run_command" and r["status"] == "completed"
                               and r["started_ms"] <= result.get("sent_ms", 0) < r["finished_ms"] for r in calls),
        model_calls_match=result["foreground"]["calls"] + result["background"]["calls"] == stats["calls"]
                          and sum(result["model_calls"].values()) == stats["calls"]
                          and result["background"]["calls"] == stats["background_calls"],
        signature_list_complete=not result["comparison"]["missing"],
        signatures_unchanged=result["signature_sha256"] == signature_digest(workspace),
        two_changes=len(primary_writes) == 2, source_correct=result["final_source"].strip() == PHASES[2].strip(),
        tests_passed=all(any(f"PASS phase={phase} " in output for output in result["checks"]) for phase in (1, 2)),
        posted=bool(result.get("ready1", {}).get("matches") and result.get("sent_at")),
        released=bool(result.get("ready2", {}).get("matches") and result.get("released2")),
        original_run_only=result["run_count"] == 1, delivery=result.get("delivery") == "delivered",
        workers_match=[a["id"] for a in result["agents"]] == [w["id"] for w in workers])
    if result["git_head"]:
        result["test_observation"]["git_head_preserved"] = git(workspace, "rev-parse", "HEAD") == result["git_head"]
        result["test_observation"]["git_index_clean"] = not git(workspace, "diff", "--cached", "--name-only")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", required=True, action="store_true", help="调用本机真实模型，产生费用")
    parser.add_argument("--model", required=True)
    parser.add_argument("--effort", default="high")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/dogoharness"))
    parser.add_argument("--connections", type=Path, default=Path.home() /
                        "Library/Application Support/DogO-Harness/dogoharness.sqlite3.connections")
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--source", type=Path, help="audit_private/functions 目录，仅提取函数签名")
    source.add_argument("--signatures", type=Path, help="复用此前测试的裸签名文件目录，逐个校验声明")
    parser.add_argument("--git-fixture", action="store_true", help="在新测试目录内创建无远端的本地 Git 基准")
    parser.add_argument("--state-dir", type=Path, required=True, help="仓库外独占空目录，保留测试库和报告")
    args = parser.parse_args()
    root = args.state_dir.resolve()
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    if any(root.iterdir()) or any((p / ".git").exists() for p in (root, *root.parents)):
        raise ValueError("请使用仓库外独占空目录")
    workspace, names = fixture(root, args.source or args.signatures, signatures=bool(args.signatures))
    state = root / "state"
    result = dict(model=args.model, effort=args.effort, fixture=str(SQL), signature_count=len(names),
                  signature_origin="replay" if args.signatures else "source", signature_sha256=signature_digest(workspace),
                  git_head=commit_fixture(workspace) if args.git_fixture else None)
    output = root / "audit-discussion.json"
    try:
        with isolated(args, state) as send, closing(sqlite3.connect(
                (state / "state.db").as_uri() + "?mode=ro", uri=True, isolation_level=None)) as db:
            db.row_factory = sqlite3.Row
            observe(send, db, workspace, args, result)
            collect(send, db, workspace, result, names)
    finally:
        output.write_text(json.dumps(result, ensure_ascii=False, indent=2))
        print("已保存", output, flush=True)
    print(json.dumps({k: result[k] for k in ("test_observation", "main_signal", "comparison", "verification",
                     "workspace_events", "workers", "later_assignments", "discussion_controls",
                     "model_calls", "foreground", "background", "incomplete")}, ensure_ascii=False, indent=2), flush=True)
    assert (workspace / "test_batches.py").read_text() == TEST
    assert all(result["test_observation"].values()), "部分交付或时序未满足，请检查报告"
    print("PASS 主线和讨论均正常交付，函数名均已覆盖。工作区选择、是否重派和额外标识符见报告。")


if __name__ == "__main__":
    main()
