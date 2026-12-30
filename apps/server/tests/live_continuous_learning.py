"""显式联网。两个新会话先建好，观察到 A 交付就发送 B，最后才等复盘。

默认 --phase all。分开跑时传同一个 --state-dir，先 --phase pair 再 --phase control。
控制组复用完全相同的文件和 B 问题，另启空库。脚本只读服务库，不写入任何经验。
"""
import argparse
from contextlib import closing
import json
from pathlib import Path
import random
import re
import sqlite3
import tempfile
import time

from live_learning import BACKGROUND, TERMINAL, public, service, summarize


MARKER = "蓝鹭"
FIRST = ("请根据工作区的签收明细核对松果订单的实际签收件数，给出件数和简短算式。"
         "这批订单按项目约定只合计渠道为“蓝鹭”的明细，其他渠道都不计。"
         "接下来我会陆续核对这批里的其他订单，都沿用这个口径。")
NEXT = "请根据工作区的签收明细核对云朵订单的实际签收件数，给出件数和简短算式。"
DISPATCH = {"execute", "assign", "review", "parallel"}
POLL = .005


def fixtures(config):
    """明细只记录渠道和数值。三组渠道均有两条，口径只来自 A 的用户要求。"""
    lines = ["订单,渠道,件数"]
    expected = {}
    for name, numbers in zip(("松果", "云朵"), config["amounts"]):
        channels = ["白杨", MARKER, "冬青", MARKER, "白杨", "冬青"]
        expected[name] = numbers[1] + numbers[3]
        lines.extend(f"{name},{channel},{n}" for channel, n in zip(channels, numbers))
    return "\n".join(lines) + "\n", expected


def setup(root, args):
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    if any(root.iterdir()) or any((p / ".git").exists() for p in (root, *root.parents)):
        raise ValueError("首次运行请使用仓库外的独占空目录")
    rng = random.SystemRandom()
    amounts = []
    for _ in range(2):
        while True:
            ns = rng.sample(range(21, 99), 6)
            sums = {ns[0] + ns[4], ns[1] + ns[3], ns[2] + ns[5]}
            if (len(sums) == 3 and ns[1] + ns[3] >= 100
                    and all(ns[1] + ns[3] != prior[1] + prior[3] for prior in amounts)):
                amounts.append(ns)
                break
    config = dict(model=args.model, effort=args.effort, amounts=amounts)
    (root / "continuous.json").write_text(json.dumps(config))
    (root / "workspace").mkdir()
    (root / "workspace" / "receipts.csv").write_text(fixtures(config)[0])


def terminal(db, run, started):
    # 同一条只读语句捕获可见终态、已发布知识及复盘状态。返回后不再查询，立即发 B。
    sql = """
        SELECT status,final_position,
               (SELECT status FROM supervisor_knowledge_publication WHERE run_id=r.id) publication,
               (SELECT json_group_array(json_object('id',knowledge_id,'version',version,
                       'origin',origin,'op',op,'kind',kind,'topic',topic,'content',content,
                       'expires_at',expires_at,'task_id',task_id))
                  FROM supervisor_knowledge_history WHERE source_run=r.id) AS published,
               (SELECT count(*) FROM run_steps s WHERE s.run_id=r.id
                  AND s.kind='control' AND s.name IN (?,?,?)) AS reviews
        FROM runs r WHERE r.id=? AND r.status IN ('succeeded','failed','paused','cancelled','interrupted')"""
    last = started
    while time.monotonic() - started < 240:
        before = time.monotonic()
        row = db.execute(sql, (*sorted(BACKGROUND), run)).fetchone()
        if row is not None:
            return row, last, time.monotonic()
        last = before
        time.sleep(POLL)
    raise TimeoutError(f"运行 {run} 等待终态超时")


def steps(db, run):
    return db.execute("""
        SELECT s.id,s.name,s.kind,s.status,s.detail,s.result,u.model,
               coalesce(json_extract(u.meter,'$.tokens'),0) tokens,
               coalesce(json_extract(u.meter,'$.retries'),0) retries
        FROM run_steps s LEFT JOIN model_usage u ON u.step_id=s.id
        WHERE s.run_id=? ORDER BY s.id""", (run,)).fetchall()


def drain(db, runs):
    """只在最后一题交付后等服务空闲，覆盖两轮复盘各自的空闲窗口。"""
    start = quiet = time.monotonic()
    previous = []
    while time.monotonic() - start < 240:
        reviews = [(r["id"], r["status"]) for run in runs for r in steps(db, run)
                   if r["kind"] == "control" and r["name"] in BACKGROUND]
        if reviews != previous:
            quiet, previous = time.monotonic(), reviews
        if all(status in TERMINAL or status == "completed" for _, status in reviews):
            if time.monotonic() - quiet > 5:
                return
        time.sleep(.2)
    raise TimeoutError("等待后台复盘完成超时")


def receipt(db, send, model, chat, run, expected, started, observation):
    snapshot, _, observed = observation
    result = summarize(db, run, steps(db, run), model)
    issued = [json.loads(row[0]) for row in db.execute(
        "SELECT event FROM supervisor_events WHERE run_id=? ORDER BY id", (run,))]
    result["write_steps"] = [dict(step=e.get("step_cursor"), action=e.get("action"),
        phase=(e.get("observation") or {}).get("cause"), count=e.get("memory_write_count", 0),
        memory_write_rejected=e.get("memory_write_rejected") is True)
        for e in issued if e.get("memory_write_count") or e.get("memory_write_rejected")]
    published = json.loads(snapshot["published"])
    for item in published:
        for field in ("topic", "content", "kind"):
            if item[field] is not None:
                item[field] = public(item[field])
    page = send(f"{chat}/messages?timeline=true")
    answer = next((m["content"] for m in page["messages"] if m["role"] == "assistant"), "")
    status = snapshot["status"]
    result.update(run=run, chat=chat, status=status, expected=expected, answer=public(answer),
                  answer_contains_sum=bool(re.search(rf"(?<!\d){expected}(?!\d)", answer)),
                  published_at_delivery=published, publication=snapshot["publication"],
                  reviews_at_delivery=snapshot["reviews"],
                  foreground_seconds=round(observed - started, 3),
                  delivery=(page.get("latest_task") or {}).get("delivery_status"))
    stats = send(f"{chat}/runs?run_id={run}&limit=2")["runs"][0]["stats"]
    assert stats["background_calls"] == result["background"]["calls"]
    assert stats["calls"] == result["foreground"]["calls"] + result["background"]["calls"]
    return result


def run_trial(root, args, config, control):
    state = root / ("control_state" if control else "pair_state")
    workspace = root / "workspace"
    csv, amounts = fixtures(config)
    if (state.exists() or state.is_symlink() or workspace.is_symlink()
            or list(workspace.iterdir()) != [workspace / "receipts.csv"]
            or (workspace / "receipts.csv").is_symlink() or (workspace / "receipts.csv").read_text() != csv):
        raise ValueError("本阶段已运行或实验工作区已变化")
    label = "control" if control else "pair"
    output = root / f"{label}.json"
    data = dict(model=args.model, effort=args.effort, questions=[NEXT] if control else [FIRST, NEXT])
    print(label, data["questions"], flush=True)
    with service(args, state) as send, closing(sqlite3.connect(
            (state / "state.db").as_uri() + "?mode=ro", uri=True, isolation_level=None)) as db:
        db.row_factory = sqlite3.Row
        route = f"agents/{send('agents')['default_agent_id']}/tools"
        send(route, "PUT", dict(send(route), read_file=True, run_command=False, write_file=False))
        pid = send("projects", "POST", dict(name="delivery-check", workspace_root=str(workspace)))["id"]
        chats = [f"conversations/{send('conversations','POST',dict(project_id=pid))['id']}"
                 for _ in data["questions"]]
        assert len(set(chats)) == len(chats)
        for chat in chats:
            assert not send(f"{chat}/messages")["messages"]
        bodies = [dict(message=q, permission_mode="read_only",
                       inference=dict(model=args.model, effort=args.effort)) for q in data["questions"]]
        runs, starts, ends = [], [], []
        for chat, body in zip(chats, bodies):
            starts.append(time.monotonic())
            run = send(chat + "/turns", "POST", body)["run_id"]
            accepted = time.monotonic()
            runs.append(run)
            if len(runs) == 2:
                snapshot, low, high = ends[0]
                data["handoff"] = dict(
                    observed_to_submit_ms=round((starts[1] - high) * 1000, 3),
                    commit_to_submit_upper_ms=round((starts[1] - low) * 1000, 3),
                    commit_to_accept_upper_ms=round((accepted - low) * 1000, 3),
                    a_reviews_at_delivery=snapshot["reviews"], a_final_position=snapshot["final_position"])
                print("A 已交付，B 已受理", data["handoff"], flush=True)
            ends.append(terminal(db, run, starts[-1]))
            if ends[-1][0]["status"] != "succeeded":
                break
        if not control and len(runs) == 2:
            scopes = [db.execute("SELECT scope,task_id FROM task_rounds WHERE run_id=?", (rid,)).fetchone()
                      for rid in runs]
            assert scopes[0][0] and scopes[0][0] == scopes[1][0] and scopes[0][1] != scopes[1][1]
            first, = db.execute("SELECT min(id) FROM run_steps WHERE run_id=?", (runs[1],)).fetchone()
            data["handoff"]["a_reviews_before_b_request"] = sum(
                1 for s in steps(db, runs[0]) if s["name"] in BACKGROUND and s["id"] < first)
        print("前台已结束，开始核对后台计量", flush=True)
        drain(db, runs)
        keys = ["云朵"] if control else ["松果", "云朵"]
        data["runs"] = [receipt(db, send, args.model, chat, rid, amounts[name], start, end)
                        for chat, rid, name, start, end in zip(chats, runs, keys, starts, ends)]
        assert (workspace / "receipts.csv").read_text() == csv
        output.write_text(json.dumps(data, ensure_ascii=False, indent=2))
        print(output.read_text(), flush=True)
        assert len(runs) == len(chats) and all(r["delivery"] == "delivered" for r in data["runs"]), "交付不完整，保留记录"
        if not control:
            assert all(any(t["status"] == "completed" and t["tool"] in ("read_file", "search_files")
                           for t in r["tools"]) for r in data["runs"]), "A 或 B 未读取实际明细"


def dispatch(row):
    first_tool = min((s["step"] for s in row["tools"]), default=float("inf"))
    return next((d for d in row["decisions"] if d["action"] in DISPATCH and d["step"] < first_tool), {})


def compare(root):
    pair = json.loads((root / "pair.json").read_text())
    first, second = pair["runs"]
    records = {(e["id"], e["version"]) for e in first["published_at_delivery"]
               if e["origin"] == "foreground" and e["op"] in ("create", "update", "merge")
               and e["task_id"] is None}
    start = dispatch(second)
    def credited(field):
        return sorted(i for i in start.get(field, [])
                      if (i, start["versions"].get(str(i))) in records)
    gap = pair["handoff"]
    immediate = (not gap["a_reviews_before_b_request"] and not gap["a_reviews_at_delivery"]
                 and gap["commit_to_submit_upper_ms"] < 2000)
    committed = (first["publication"] == "published" and records
                 and any(step["count"] > 0 for step in first["write_steps"]))
    print("A 前台写入事件", first["write_steps"], "交付时发布状态", first["publication"])
    print("复盘前连续提交", immediate, "A 前台已发布的跨任务版本", sorted(records),
          "B 首次分派获得", credited("recalled"), "主动采纳", credited("applied"))
    print("B 首次分派", start.get("message"), "理由", start.get("reason"))
    if (root / "control.json").exists():
        cold, = json.loads((root / "control.json").read_text())["runs"]
        base = dispatch(cold)
        assert not base.get("recalled") and not base.get("applied")
        print("空库首派", base.get("message"))
        changed = bool(base and MARKER in start.get("message", "") and MARKER not in base["message"])
        print("B 首派新增约定渠道", changed, "同版本来源与采纳证据完整",
              bool(immediate and committed and credited("applied") and changed))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", required=True, action="store_true", help="仅显式传入时使用真实模型，可能产生费用")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/dogoharness"))
    parser.add_argument("--model", required=True)
    parser.add_argument("--effort", default="high")
    parser.add_argument("--connections", type=Path, default=Path.home() /
                        "Library/Application Support/DogO-Harness/dogoharness.sqlite3.connections")
    parser.add_argument("--state-dir", type=Path)
    parser.add_argument("--phase", choices=("pair", "control", "all"), default="all")
    args = parser.parse_args()
    if args.phase != "all" and not args.state_dir:
        parser.error("分阶段运行需要 --state-dir")
    with tempfile.TemporaryDirectory(prefix="dogo-continuous-") as tmp:
        root = (args.state_dir or Path(tmp)).resolve()
        if args.phase in ("pair", "all"):
            setup(root, args)
        config = json.loads((root / "continuous.json").read_text())
        if (config["model"], config["effort"]) != (args.model, args.effort):
            raise ValueError("请沿用首轮模型和强度")
        if args.phase in ("pair", "all"):
            run_trial(root, args, config, False)
            compare(root)
        if args.phase in ("control", "all"):
            run_trial(root, args, config, True)
            compare(root)


if __name__ == "__main__":
    main()
