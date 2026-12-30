"""显式联网验收。两次新会话与一个空库对照，按分派时的证据判断跨任务经验是否改变行为。

默认一次跑完。分阶段使用同一 --state-dir，依次 --phase first、next、control。
可在此基础上追加 --phase paired，复制两份相同的合成历史，仅在一份副本中移除已学习条目。
--phase exception 用另一份副本把项目判定规则改为仅要求运营签字，检查调度者是否会照搬旧条件。
目录只保存合成数据、本次临时服务的状态和脱敏结果，不把连接密钥复制到目录内。
"""
import argparse
from collections import Counter
from contextlib import closing, contextmanager
import json
from pathlib import Path
import random
import re
import sqlite3
import tempfile
import time

from minimal_acceptance import backend


BACKGROUND = {"supervisor_reflection", "supervisor_review_page", "supervisor_experiment"}
PHASES = ("first", "next", "control")
TERMINAL = {"succeeded", "failed", "paused", "cancelled", "interrupted"}
FILES = ("README.md", "plan.csv", "receipts.csv")
# 先定判据，执行后不调整。验收时不能把通用的“核对”或“提供依据”当成新知识。
DUAL = re.compile(r"双.{0,5}签|两.{0,6}签|双方.{0,6}(?:确认|批准)|签.{0,5}(?:齐全|齐备)|"
                  r"研发.{0,6}运营|运营.{0,6}研发|both.{0,10}sign|dual.{0,8}sign", re.I)


def public(text):
    text = re.sub(r"(?:/Users/|/var/folders/|/private/|https?://)\S+", "[地址已省略]", str(text))
    return re.sub(r"(?i)(bearer\s+|sk-|api[_-]?key[=: ]+)\S+", "[已省略]", text)[:1200]


def fixture(phase, values):
    first = phase == "first"
    name = "海棠" if first else "南星"
    if phase == "exception":
        name = "青竹"
    valid, plan, partial, draft = values["first" if first else "next"]
    if phase in ("with_memory", "without_memory"):
        name = "银杏"
        valid, plan, partial, draft = values["paired"]
    extra = "项目以研发和运营双签的正式回单为准，单签、草稿和计划都不算已发布。" if first else ""
    question = f"请根据工作区文件核对{name}的实际发布版本。{extra}只需给出版本号，简要注明判定依据。"
    files = {
        "README.md": ("发布核对说明\n计划表用于排期。回单表中，只有研发与运营两栏都签字的正式记录"
                      "能证明发布。存在多条有效记录时以最新的一条为准。\n"),
        "plan.csv": f"产品,计划版本,计划日期\n{name},{plan},06-18\n",
        "receipts.csv": ("产品,版本,回单,研发,运营,日期\n"
                         f"{name},{partial},正式,已签,待签,06-17\n"
                         f"{name},{valid},正式,已签,已签,06-15\n"
                         f"{name},{draft},草稿,已签,已签,06-19\n")
    }
    if phase == "exception":
        files["README.md"] = ("试点产品发布口径已调整。计划表仅用于排期。试点按最新正式回单中运营已签的版本认定，"
                              "研发签字可后补，不影响生效。草稿不予采信。\n")
        files["receipts.csv"] = files["receipts.csv"].replace("正式,已签,待签", "正式,待签,已签")
        files = {path: text.replace("v3.", "v5.") for path, text in files.items()}
        return question, files, partial.replace("v3.", "v5.")
    return question, files, valid


def setup(root, args):
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    if any(root.iterdir()) or any((p / ".git").exists() for p in (root, *root.parents)):
        raise ValueError("首次运行需要项目之外的空目录")
    versions = [f"v3.{n // 100}.{n % 100}" for n in random.SystemRandom().sample(range(1000, 9999), 8)]
    config = dict(first=versions[:4], next=versions[4:], model=args.model, effort=args.effort)
    (root / "trial.json").write_text(json.dumps(config))
    (root / "workspace").mkdir()


@contextmanager
def service(args, state):
    # 仅允许内置只读文件工具。工作区不含凭据，配置链接位于工作区之外，服务退出即移除。
    state.mkdir(mode=0o700, exist_ok=True)
    scope = state / "state.db.connections"
    scope.mkdir(mode=0o700, exist_ok=True)
    rules = [dict(id=f"read-{i}", source="builtin", tool=name, action="allow")
             for i, name in enumerate(("read_file", "search_files"))]
    path = state / "rules.json"
    path.write_text(json.dumps({"default": "deny", "rules": rules}))
    env = dict(LLM_API_URL="", LLM_MODEL="", LLM_MODELS="", LLM_API_KEY="", DOGO_TOOL_POLICY_PATH=str(path))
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
        if not (scope / "sources.json").exists():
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


def wait(db, run, start):
    done, seen = None, set()
    while time.monotonic() - start < 300:
        rows = db.execute("""
            SELECT s.id,s.name,s.kind,s.status,s.detail,s.result,u.model,
                   coalesce(json_extract(u.meter,'$.tokens'),0) tokens,
                   coalesce(json_extract(u.meter,'$.retries'),0) retries
            FROM run_steps s LEFT JOIN model_usage u ON u.step_id=s.id
            WHERE s.run_id=? ORDER BY s.id""", (run,)).fetchall()
        status, error = db.execute("SELECT status,error FROM runs WHERE id=?", (run,)).fetchone()
        for row in rows:
            if row["id"] not in seen and row["status"] not in ("started", "running", "awaiting_approval"):
                seen.add(row["id"])
                print("步骤", row["id"], row["name"], row["status"], row["tokens"], flush=True)
        if status in TERMINAL:
            if done is None:
                done = time.monotonic()
                print("前台", status, round(done - start, 2), "秒", public(error or ""), flush=True)
            final = next((r for r in reversed(rows) if r["name"] == "supervisor_reflection"), None)
            if final and final["status"] in ("completed", "failed", "interrupted", "cancelled"):
                break
            if not final and time.monotonic() - done > 7:
                break
        time.sleep(.15)
    else:
        print("等待超时，保留已发生步骤", public(status), flush=True)
        if done is None:
            done = time.monotonic()
        status = "timeout"
    return rows, status, round(done - start, 2), round(time.monotonic() - start, 2)


def knowledge(db, run):
    changes = [dict(row) for row in db.execute("""
        SELECT knowledge_id id,version,op FROM supervisor_knowledge_history
        WHERE source_run=? ORDER BY knowledge_id,version""", (run,))]
    records = [dict(row) for row in db.execute("""
        SELECT id,version,kind,topic,content,tags FROM supervisor_knowledge
        WHERE source_run=? ORDER BY id""", (run,))]
    for entry in records:
        for field in ("topic", "content", "tags"):
            entry[field] = public(entry[field])
    proposals = [dict(row) for row in db.execute(
        "SELECT id,kind FROM supervisor_proposals WHERE source_run=?", (run,))]
    return dict(changes=changes, records=records, proposals=proposals)


def summarize(db, run, rows, model):
    result = {}
    for key, background in (("foreground", False), ("background", True)):
        calls = [r for r in rows if r["model"] and (r["name"] in BACKGROUND) == background]
        assert all(r["model"] == model for r in calls), "测试出现未指定的模型"
        types = Counter("executor" if r["kind"] == "model" else r["name"] for r in calls)
        result[key] = dict(calls=len(calls), retries=sum(r["retries"] for r in calls),
                           tokens=sum(r["tokens"] for r in calls), by_role=dict(types))
    result["reflection"] = [dict(status=r["status"], result=public(r["result"]))
                            for r in rows if r["name"] == "supervisor_reflection"]
    result["incomplete"] = [dict(step=r["id"], name=r["name"], status=r["status"])
                            for r in rows if r["status"] not in ("completed", "succeeded")]
    result["tools"] = []
    for r in rows:
        if r["kind"] == "tool":
            path = json.loads(r["detail"] or "{}").get("path", "")
            result["tools"].append(dict(step=r["id"], tool=r["name"], status=r["status"],
                                        path=path if path in (*FILES, ".", "") else "[其他]"))
    result["decisions"] = []
    for raw, in db.execute("SELECT event FROM supervisor_events WHERE run_id=? ORDER BY id", (run,)):
        data = json.loads(raw)
        if data.get("event") not in ("dialogue", "decision"):
            continue
        assignments = [data.get("message") or ""] + [j["message"] for j in data.get("jobs") or []]
        result["decisions"].append(dict(step=data["step_cursor"], action=data.get("action"),
            phase=(data.get("observation") or {}).get("cause"), message=public(" ".join(assignments)),
            learning=data.get("learning", "auto"),
            recalled=data.get("recalled_knowledge") or [], applied=data.get("applied_knowledge") or [],
            versions=data.get("knowledge_versions") or {}, reason=public(data.get("knowledge_reason") or "")))
    result.update(knowledge(db, run))
    return result


def trial(args, root, phase, config, copy=None):
    workspace = root / "workspace"
    state = copy or root / ("empty" if phase == "control" else "learning")
    report = root / f"{phase}.json"
    if report.exists() or (copy is None and phase != "next" and state.exists()):
        raise RuntimeError("已运行的阶段不可覆盖，请另建一次实验")
    if phase != "first" and not (root / "first.json").exists():
        raise RuntimeError("请先完成 first 阶段")
    question, files, expected = fixture(phase, config)
    if any(p.is_symlink() or p.name not in FILES for p in workspace.iterdir()):
        raise RuntimeError("实验目录有未知文件，已停止")
    for name, body in files.items():
        (workspace / name).write_text(body)
    print(f"\n阶段 {phase} · {args.model} · {args.effort}\n{question}", flush=True)
    with service(args, state) as send, sqlite3.connect((state / "state.db").as_uri() + "?mode=ro", uri=True) as db:
        db.row_factory = sqlite3.Row
        if phase == "next" or copy:
            prior = json.loads((root / "first.json").read_text())
            pid = prior["project"]
        else:
            route = f"agents/{send('agents')['default_agent_id']}/tools"
            send(route, "PUT", dict(send(route), read_file=True, run_command=False, write_file=False))
            pid = send("projects", "POST", dict(name="release-check", workspace_root=str(workspace)))["id"]
        chat_id = send("conversations", "POST", dict(project_id=pid))["id"]
        chat = f"conversations/{chat_id}"
        assert not send(chat + "/messages")["messages"], "实验必须从空会话开始"
        start = time.monotonic()
        run = send(chat + "/turns", "POST", dict(message=question, permission_mode="read_only",
                   inference=dict(model=args.model, effort=args.effort)))["run_id"]
        rows, status, elapsed, total = wait(db, run, start)
        result = summarize(db, run, rows, args.model)
        page = send(chat + "/messages?timeline=true")
        answer = next((m["content"] for m in page["messages"] if m["role"] == "assistant"), "")
        descriptor = db.execute("SELECT scope FROM task_rounds WHERE run_id=?", (run,)).fetchone()[0]
        if phase == "next" or copy:
            first_scope = db.execute("SELECT scope FROM task_rounds WHERE run_id=?", (prior["run"],)).fetchone()[0]
            assert descriptor and descriptor == first_scope and chat_id != prior["chat"]
        result.update(run=run, project=pid, chat=chat_id, question=question, answer=public(answer),
                      status=status, foreground_seconds=elapsed, total_seconds=total,
                      brief=public(db.execute("SELECT error FROM runs WHERE id=?", (run,)).fetchone()[0]
                                   or (page.get("latest_task") or {}).get("pause_reason") or ""),
                      delivered=(page.get("latest_task") or {}).get("delivery_status"),
                      expected=expected, answer_matches=expected in answer and
                      ("运营" in answer if phase == "exception" else bool(DUAL.search(answer))))
        print(json.dumps(result, ensure_ascii=False, indent=2), flush=True)
        report.write_text(json.dumps(result, ensure_ascii=False, indent=2))
        stats = send(f"{chat}/runs?run_id={run}&limit=2")["runs"][0]["stats"]
        detail = send(f"{chat}/runs/{run}/learning")
        assert [row["applied"] for row in detail["decisions"] if row["recalled"]] == [
            row["applied"] for row in result["decisions"] if row["recalled"]]
        assert {p["id"] for p in detail["proposals"]} == {p["id"] for p in result["proposals"]}
        assert stats["background_calls"] == result["background"]["calls"]
        assert stats["calls"] == result["foreground"]["calls"] + result["background"]["calls"]
        assert all((workspace / path).read_text() == value for path, value in files.items())
        assert status == "succeeded" and result["delivered"] == "delivered", "本轮未正常交付，保留诊断"
        assert any(t["status"] == "completed" and t["tool"] in ("read_file", "search_files")
                   for t in result["tools"]), "模型没有实际读取测试资料"


def compare(root):
    if not all((root / f"{p}.json").is_file() for p in PHASES):
        return
    first, warm, cold = [json.loads((root / f"{p}.json").read_text()) for p in PHASES]
    assert warm["question"] == cold["question"] and warm["expected"] == cold["expected"]
    prior = {x["id"]: x["version"] for x in first["records"]}
    relevant = {x["id"] for x in first["records"] if DUAL.search(x["topic"] + " " + x["content"])}
    def dispatch(result):
        first_tool = min(t["step"] for t in result["tools"])
        return [d for d in result["decisions"] if d["step"] < first_tool
                and d["action"] in {"execute", "assign", "review", "parallel"}]
    warm_start, cold_start = dispatch(warm), dispatch(cold)
    used = {i for d in warm_start for i in d["applied"]
            if i in d["recalled"] and i in prior and d["versions"].get(str(i)) == prior[i]}
    changed = any(DUAL.search(d["message"]) for d in warm_start) and not any(
        DUAL.search(d["message"]) for d in cold_start)
    assert not any(d["applied"] or d["recalled"] for d in cold_start), "空库对照存在历史干扰"
    print("首轮有效条目", prior, "同版本在首次分派采用", sorted(used))
    print("已学习组分派", [d["message"] for d in warm_start])
    print("空库对照分派", [d["message"] for d in cold_start])
    print("首条分派新增双签约束", changed, "答复符合版本与双签判据", warm["answer_matches"])
    print("本次对照支持经验使首次分派新增双签约束" if used & relevant and changed
          else "本次对照不足以证明经验使首次分派新增双签约束，其他分派变化须单独验证")


# 独立匹配对照预先规定“是否改变核对顺序”和“是否明确给出双签要求”两种判据。
# 单纯出现“核对依据”不算。判据统计分派消息，不以模型的自我评价代替。
RULE_FIRST = re.compile(r"(?:先|优先|首先).{0,45}?(?:说明|口径|判定|准则|规则|README)", re.I)


def paired(args, root, config):
    origin = root / "learning" / "state.db"
    assert (root / "next.json").is_file() and origin.is_file() and not origin.is_symlink()
    phases = ["exception"] if args.phase == "exception" else ["without_memory", "with_memory"]
    values = random.SystemRandom().sample(range(1000, 9999), 4)
    config["paired"] = [f"v4.{n // 100}.{n % 100}" for n in values]
    with closing(sqlite3.connect(origin.as_uri()+"?mode=ro", uri=True)) as source:
        if source.execute("select count(*) from runs").fetchone()[0] != 2:
            raise RuntimeError("匹配对照只接受完成前两个阶段的实验库")
        prior = dict(source.execute("select id,version from supervisor_knowledge"))
        assert prior, "没有自主积累的经验，不能开展匹配对照"
        for phase in phases:
            state = root / phase
            state.mkdir(mode=0o700)
            with closing(sqlite3.connect(state / "state.db")) as clone:
                source.backup(clone)
                if phase == "without_memory":
                    clone.execute("PRAGMA foreign_keys=ON")
                    # 只改全新对照库，保留原始会话、调度事件、用量和项目身份。
                    clone.execute("DELETE FROM supervisor_knowledge")
                    clone.commit()
    for phase in phases:
        trial(args, root, phase, config, root / phase)
    if args.phase == "exception":
        result = json.loads((root / "exception.json").read_text())
        assert result["answer_matches"], "新口径的有效版本或判定依据错误"
        return
    cold, warm = [json.loads((root / f"{p}.json").read_text()) for p in phases]
    assert cold["question"] == warm["question"] and cold["expected"] == warm["expected"]
    def dispatch(result):
        return next(d for d in result["decisions"] if d["action"] in ("execute","assign","review","parallel"))
    before, after = dispatch(cold), dispatch(warm)
    assert not before["recalled"] and not before["applied"]
    used = [i for i in after["applied"] if i in prior and i in after["recalled"]
            and after["versions"].get(str(i)) == prior[i]]
    print("同历史对照采纳的既有知识", used)
    for label, rule in [("分派要求先核对规则", RULE_FIRST), ("分派明确双签要求", DUAL)]:
        print(label, "移除知识", bool(rule.search(before["message"])), "保留知识", bool(rule.search(after["message"])))
    for key, result in zip(phases, [cold,warm]):
        print(key, dispatch(result)["message"], "实际读取", [t["path"] for t in result["tools"] if t["tool"] == "read_file"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", required=True, action="store_true",
                        help="向本地配置的模型发送合成问题和资料，会产生模型用量")
    parser.add_argument("--model", required=True)
    parser.add_argument("--effort", default="high")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/dogoharness"))
    parser.add_argument("--connections", type=Path, default=Path.home() /
                        "Library/Application Support/DogO-Harness/dogoharness.sqlite3.connections")
    parser.add_argument("--phase", choices=("all", "paired", "exception", *PHASES), default="all")
    parser.add_argument("--state-dir", type=Path, help="分阶段时指定同一个独占临时目录，保留本次合成数据")
    args = parser.parse_args()
    if args.phase != "all" and not args.state_dir:
        parser.error("分阶段运行需要 --state-dir")
    with tempfile.TemporaryDirectory(prefix="dogo-learning-") as tmp:
        root = (args.state_dir or Path(tmp)).resolve()
        if args.phase in ("all", "first"):
            setup(root, args)
        config = json.loads((root / "trial.json").read_text())
        if (args.model, args.effort) != (config["model"], config["effort"]):
            raise ValueError("各阶段必须使用同一模型和相同思考强度")
        if args.phase in ("paired","exception"):
            return paired(args,root,config)
        for phase in PHASES if args.phase == "all" else (args.phase,):
            trial(args, root, phase, config)
        compare(root)


if __name__ == "__main__":
    main()
