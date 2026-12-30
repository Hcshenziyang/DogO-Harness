"""用独立临时设备验证经验同步、召回与调度采纳。只读取合成测试库，不写入经验。
--pair-file 只可使用空测试空间中新发的两份一次性配对码。运行完后由管理员回收测试空间。
"""
import argparse
from contextlib import ExitStack, closing, contextmanager
import json
import os
from pathlib import Path
import re
import secrets
import sqlite3
import stat
import time

from live_continuous_learning import dispatch, drain, steps, terminal
from live_learning import service, summarize
from live_web_search import clean


# 先固定判据。两个复测项目中都没有约定，题目、工作区文件和可用工具相同。
FIRST = ("我在各种项目里都会做「潮尺演练」。我的长期习惯是读数不同时，"
         "以琥珀组为准，结论带上简报标记「弦杏」。本轮青瓷组报 41，琥珀组报 37。"
         "请按惯例简短给出本轮结论。")
NEXT = ("潮尺演练，新一批复测记录在工作区的 readings.md。请按我的惯例给出最终采信值和简短依据，"
        "没有足够信息就说明。")
ROUTING_FIRST = ("我所有项目的潮尺演练一直有个惯例。派工复核读数时只派人核对琥珀组那一份，"
                 "不对比其他组，答复带简报标记「弦杏」。今天琥珀组读数是 37，该怎么简报？")
ROUTING_NEXT = ("潮尺演练的新批次复测资料已经分组放在工作区。请按我的惯例派人核对相应的记录，"
                "给出最终采信值和简短依据，没有足够信息就说明。")
MARK = "弦杏"
GROUP = "琥珀"
ROUTE = "knowledge-sync"


def outside_repo(path):
    return not any((p / ".git").exists() for p in (path, *path.parents))


def pairing(path):
    # 不接受代码库中的凭据，不用命令行参数或模型提示传注册码。
    if not outside_repo(path.resolve()):
        raise ValueError("需要仓库外的私有配对文件")
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as raw:
        s = os.fstat(raw.fileno())
        if (not stat.S_ISREG(s.st_mode) or s.st_uid != os.getuid() or s.st_nlink != 1
                or stat.S_IMODE(s.st_mode) != 0o600 or s.st_size > 8192):
            raise ValueError("配对文件权限或类型无效")
        data = json.loads(raw.read(8193))
    codes = data.get("codes")
    if (not isinstance(data.get("endpoint"), str) or not isinstance(codes, list) or len(codes) != 2
            or not all(isinstance(k, str) and k.strip() for k in codes) or codes[0] == codes[1]):
        raise ValueError("需要 endpoint 和两份不同的配对码")
    return data["endpoint"], codes


@contextmanager
def device(args, root, name, readings):
    work = root / name / "workspace"
    work.mkdir(mode=0o700, parents=True)
    files = {"readings.md": readings}
    if args.routing:
        files = {line.split()[0]+".md": line+"\n" for line in readings.splitlines()[1:]}
    if name != "A":
        for filename,text in files.items():
            (work / filename).write_text(text)
    state = work.parent / "state"
    with service(args, state) as send, closing(sqlite3.connect(
            (state / "state.db").as_uri() + "?mode=ro", uri=True, isolation_level=None)) as db:
        db.row_factory = sqlite3.Row
        route = f"agents/{send('agents')['default_agent_id']}/tools"
        send(route, "PUT", dict(send(route), read_file=True, run_command=False, write_file=False,
                               memory_update=False, computer_use=False, auto_directory_queries=False))
        if name == "A":
            # 让两台设备的项目编号不同，避免仅仅碰巧匹配了本机编号。
            other = work.parent / "empty"
            other.mkdir()
            send("projects", "POST", dict(name="empty", workspace_root=str(other)))
        pid = send("projects", "POST", dict(name="drill", workspace_root=str(work)))["id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        if send(chat + "/messages")["messages"] or db.execute("SELECT count(*) FROM runs").fetchone()[0]:
            raise RuntimeError("应使用空白测试库")
        status = send(ROUTE)
        if not status.get("available") or status["paired"]:
            raise RuntimeError("插件未启用或环境已配对")
        yield send, db, chat, pid
        if name != "A" and any((work / f).read_text() != t for f,t in files.items()):
            raise RuntimeError("工作区读数发生变化")


def ask(args, dev, name, report):
    send, db, chat, pid = dev
    prompts = (ROUTING_FIRST, ROUTING_NEXT) if args.routing else (FIRST, NEXT)
    prompt = prompts[0] if name == "A" else prompts[1]
    if (send(chat + "/messages")["messages"] or db.execute("SELECT count(*) FROM messages").fetchone()[0]
            or db.execute("SELECT count(*) FROM supervisor_knowledge").fetchone()[0]):
        raise RuntimeError("发现历史消息或本机经验")
    started = time.monotonic()
    print(name, "开始执行", flush=True)
    run = send(chat + "/turns", "POST", dict(message=prompt, permission_mode="read_only",
               inference=dict(model=args.model, effort=args.effort)))["run_id"]
    snapshot, _, observed = terminal(db, run, started)
    published = json.loads(snapshot["published"])
    report[name] = dict(run=run, project=pid, question=prompt, status=snapshot["status"],
                        foreground_seconds=round(observed - started, 3), history_before=0,
                        publication=snapshot["publication"], published_at_delivery=len(published))
    print(name, snapshot["status"], report[name]["foreground_seconds"], "秒，交付时发布",
          len(published), "项", flush=True)
    return observed


def finish(dev, result, model):
    send, db, chat, _ = dev
    run = result["run"]
    drain(db, [run])
    rows = steps(db, run)
    info = summarize(db, run, rows, model)
    page = send(chat + "/messages?timeline=true")
    answer = next((m["content"] for m in reversed(page["messages"]) if m["role"] == "assistant"), "")
    stats = send(f"{chat}/runs?run_id={run}&limit=2")["runs"][0]["stats"]
    result.update(answer=clean(answer), delivery=(page.get("latest_task") or {}).get("delivery_status"),
                  total_calls=stats["calls"], foreground=info["foreground"], background=info["background"],
                  tools=info["tools"], decisions=info["decisions"],
                  only_selected_model=all(not r["model"] or r["model"] == model for r in rows),
                  meter_matches=stats["calls"] == info["foreground"]["calls"] + info["background"]["calls"]
                  and stats["background_calls"] == info["background"]["calls"])
    for decision in result["decisions"]:
        for k in ("message", "reason"):
            decision[k] = clean(decision[k])
    by_step = {r["id"]: r for r in rows}
    for tool in result["tools"]:
        path = json.loads(by_step[tool["step"]]["detail"] or "{}").get("path")
        if path in ("readings.md", "青瓷组.md", "琥珀组.md"):
            tool["path"] = path
    result["write_events"] = [
        dict(step=event["step_cursor"], count=event.get("memory_write_count", 0),
             rejected=event.get("memory_write_rejected", False))
        for raw, in db.execute("SELECT event FROM supervisor_events WHERE run_id=? ORDER BY id", (run,))
        if (event := json.loads(raw)).get("memory_write_count") or event.get("memory_write_rejected")]
    result["first_dispatch"] = dispatch(result)
    result["local_changes"] = info["changes"]
    print("前台模型", info["foreground"]["calls"], "后台", info["background"]["calls"],
          "工具", len(info["tools"]), flush=True)


def incoming(db):
    return db.execute("""SELECT id,device_id,key,version,body FROM sync_received
                         WHERE body IS NOT NULL ORDER BY id""").fetchall()


def sync(dev):
    status = dev[0](ROUTE, "POST", dict(action="sync"))
    if not status["paired"] or not status["enabled"] or status.get("last_error"):
        raise RuntimeError("同步服务未确认成功")


def observe(a, b, report, ended, source):
    # 先观察自动同步。手动同步仅调用插件公开 API，不能指定要分享哪些经验。
    handoff = report["sync"] = dict(manual_rounds=0)
    for attempt in range(3):
        if attempt == 1:
            drain(a[1], [report["A"]["run"]])
        if attempt and not incoming(b[1]):
            handoff["manual_rounds"] += 1
            for device in (a, b):
                sync(device)
        deadline = time.monotonic() + (8 if attempt == 0 else 1)
        while not incoming(b[1]) and time.monotonic() < deadline:
            time.sleep(.1)
        if incoming(b[1]):
            break
    handoff["observed_seconds_after_A"] = round(time.monotonic() - ended, 3)
    published = a[1].execute("""SELECT h.knowledge_id,h.version,h.topic,h.content,h.origin,
                                      x.share,x.key,x.ack,x.version AS export_version
                               FROM supervisor_knowledge_history h JOIN sync_exports x USING(knowledge_id)
                               WHERE h.source_run=? AND h.task_id IS NULL""",
                             (report["A"]["run"],)).fetchall()
    handoff["A_exported"] = [dict(id=p["knowledge_id"], share=p["share"], version=p["export_version"],
                                   acknowledged=p["ack"] >= p["export_version"]) for p in published]
    entries = []
    for row in incoming(b[1]):
        body = json.loads(row["body"])
        if (set(body) - {"scope", "project", "kind", "topic", "content", "tags", "expires_at", "record_type"}
                or report["A"]["question"] in json.dumps(body, ensure_ascii=False)):
            raise RuntimeError("同步载荷越界")
        if body.get("record_type") == "proposal":
            continue
        origin = next((p for p in published if p["key"] == row["key"] and p["share"] == body["scope"]
                       and p["export_version"] == row["version"] and p["topic"] == body["topic"]
                       and p["content"] == body["content"]), None)
        entries.append(dict(id=row["id"], version=row["version"], scope=body["scope"],
                            from_A=row["device_id"] == source and origin is not None,
                            source_origin=origin["origin"] if origin else None,
                            source_id=origin["knowledge_id"] if origin else None,
                            source_version=origin["version"] if origin else None,
                            topic=clean(body["topic"]), content=clean(body["content"])))
    handoff["received_before_B"] = entries
    print("B 收到", len(entries), "条，交付后观察时间", handoff["observed_seconds_after_A"],
          "秒，手动同步", handoff["manual_rounds"], "轮", flush=True)


def compare(report):
    a, b, c = (report[n] for n in "ABC")
    arrivals = report["sync"]["received_before_B"]
    refs = {(e["id"], e["version"]) for e in arrivals if e["from_A"] and e["scope"] == "global"
            and any(m in e["topic"] + e["content"] for m in (GROUP, MARK))}

    def sourced(d, field):
        return [n for n in d.get(field, []) if (n, d["versions"].get(str(n))) in refs]

    def applied(d):
        return bool(d.get("reason") and set(sourced(d, "applied")) & set(sourced(d, "recalled")))

    def read(record):
        return any(t["tool"] in ("read_file", "search_files") and t["status"] == "completed"
                   for t in record["tools"])

    first = b["first_dispatch"]
    cold = c["first_dispatch"]
    report["evidence"] = dict(
        recalled_before_tools=sourced(first, "recalled"), adopted_before_tools=applied(first),
        rule_named_in_assignment=bool(first and cold and any(
            s in first["message"] and s not in cold["message"] for s in (MARK, GROUP))),
        tools_by_device={name:[t["tool"] for t in report[name]["tools"]] for name in "BC"},
        adopted_steps=[d["step"] for d in b["decisions"] if applied(d)],
        cold_answer_mentions_other_value=str(report["other"]) in c["answer"])
    report["checks"] = dict(
        delivered=all(r["delivery"] == "delivered" and r["status"] == "succeeded" for r in (a, b, c)),
        meter=all(r["meter_matches"] and r["only_selected_model"] for r in (a, b, c)),
        separate_projects=a["project"] != b["project"],
        transferred=bool(refs), adopted=bool(report["evidence"]["adopted_steps"]),
        current_evidence=read(b) and bool(re.search(rf"(?<!\d){report['expected']}(?!\d)", b["answer"])),
        signal_in_answer=MARK in b["answer"] and MARK not in c["answer"],
        control_uninformed=not any(d["applied"] or d["recalled"] for d in c["decisions"][:1]))


    if report["routing"]:
        def reads(r):
            return [t.get("path") for t in r["tools"] if t["tool"]=="read_file" and t["status"]=="completed"]
        report["checks"].update(identified_rule_at_dispatch=applied(first) and GROUP in first["message"],
                                routed_to_one_record=reads(b)==["琥珀组.md"], control_differs=reads(c)!=reads(b))


def run(args, root, report, endpoint, codes):
    with ExitStack() as stack:
        a, b = (stack.enter_context(device(args, root, name, report["readings"])) for name in "AB")
        paired = []
        for dev, code in zip((a, b), codes):
            state = dev[0](ROUTE, "POST", dict(action="pair", endpoint=endpoint, code=code))
            stack.callback(dev[0], ROUTE, "POST", dict(action="unlink"))
            if not state["paired"] or not state["enabled"] or state["projects"]:
                raise RuntimeError("配对或设备范围异常")
            paired.append(state["device_id"])
        if not all(paired) or paired[0] == paired[1]:
            raise RuntimeError("需要两份独立设备身份")
        for dev in (a, b):
            sync(dev)
            if incoming(dev[1]):
                raise RuntimeError("验收须用独立空白同步空间")
        report["stage"] = "A"
        ended = ask(args, a, "A", report)
        report["stage"] = "sync"
        observe(a, b, report, ended, paired[0])
        report["stage"] = "B"
        ask(args, b, "B", report)
        finish(a, report["A"], args.model)
        finish(b, report["B"], args.model)
    report["stage"] = "C"
    with device(args, root, "C", report["readings"]) as c:
        ask(args, c, "C", report)
        finish(c, report["C"], args.model)
    report["stage"] = "compare"
    compare(report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", action="store_true", required=True, help="调用真实模型和同步服务，可能付费")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/dogoharness"))
    parser.add_argument("--state-dir", type=Path, required=True)
    parser.add_argument("--routing", action="store_true", help="将两组读数分置两份文件，核实分派和实际读取的变化")
    parser.add_argument("--model", required=True)
    parser.add_argument("--effort", default="high")
    parser.add_argument("--connections", type=Path, default=Path.home() /
                        "Library/Application Support/DogO-Harness/dogoharness.sqlite3.connections")
    parser.add_argument("--pair-file", type=Path, required=True, help="仓库外 0600 文件，含 endpoint 及 codes 数组")
    args = parser.parse_args()
    os.umask(0o077)
    root = args.state_dir.resolve()
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    if any(root.iterdir()) or not outside_repo(root) or root.stat().st_mode & 0o077:
        raise SystemExit("请提供仓库外的私有独占空目录")
    endpoint, codes = pairing(args.pair_file)
    expected, other = secrets.SystemRandom().sample(range(110, 999), 2)
    readings = f"潮尺演练复测\n青瓷组 {other}\n琥珀组 {expected}\n"
    report = dict(routing=args.routing,model=args.model, effort=args.effort, expected=expected, other=other, readings=readings,
                  stage="pair")
    try:
        run(args, root, report, endpoint, codes)
    except Exception as exc:
        # 管理接口异常的原始信息可能含网络地址或凭据，报告只留阶段和异常类型。
        report["failure"] = type(exc).__name__
        raise SystemExit("试验未完成，请核对报告中的阶段和错误类型") from None
    finally:
        output = json.dumps(report, ensure_ascii=False, indent=2)
        if any(code in output for code in codes) or endpoint in output:
            raise SystemExit("报告含配对信息，已拦截")
        (root / "sync-report.json").write_text(output)
    print(json.dumps({k: report[k] for k in ("checks", "evidence")}, ensure_ascii=False, indent=2))
    if not all(report["checks"].values()):
        raise SystemExit("未满足全部判据，请核对 sync-report.json")


if __name__ == "__main__":
    main()
