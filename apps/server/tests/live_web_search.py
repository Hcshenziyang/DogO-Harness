"""显式联网验收。只开放内置 web_search，观察调度和执行选择，不在问题中指定工具。"""
import argparse
from collections import Counter
from contextlib import closing, contextmanager
import json
import os
from pathlib import Path
import re
import sqlite3
import time
from urllib.parse import urlsplit

from live_continuous_learning import drain, steps
from live_learning import BACKGROUND, TERMINAL, public
from minimal_acceptance import backend


QUESTION = "国家统计局最近公布的 2026 年 1—11 月全国规模以上工业企业利润同比变化多少？请给出发布时间和官方原文链接。"
TOOL = "web_search"
URL = re.compile(r"""https?://[^\s<>"'()\[\]，。、“”】]+""", re.I)


@contextmanager
def isolated(args, state):
    # 只传配置路径。连接目录不在测试项目中，服务退出后去掉全部引用。
    scope = state / "state.db.connections"
    scope.mkdir(mode=0o700, parents=True)
    policy = state / "rules.json"
    policy.write_text(json.dumps(dict(default="deny", rules=[
        dict(id="search-only", source="builtin", tool=TOOL, action="allow")])))
    env = dict(LLM_API_URL="", LLM_MODEL="", LLM_MODELS="", LLM_API_KEY="",
               DOGO_TOOL_POLICY_PATH=str(policy), DOGO_WEB_SEARCH_CONFIG=str(args.search_config.resolve()))
    links = []
    try:
        for name in ("providers.json", "upstream-capabilities.json", "capabilities.json"):
            source = args.connections / name
            if source.is_file():
                link = scope / name
                link.symlink_to(source.resolve())
                links.append(link)
        if not (scope / "providers.json").is_file():
            raise SystemExit("找不到测试指定的模型连接")
        with backend(args.binary.resolve(), state, 0, "full", supervisor=not args.direct, model_env=env) as (_, send):
            models = send("models")["models"]
            if not any(m["id"] == args.model and args.effort in m["efforts"] for m in models):
                raise SystemExit("指定的模型或思考强度不可用")
        hidden = {}
        for model in models:
            if model["id"] != args.model:
                hidden.setdefault(model["source_id"], []).append(model["id"])
        (scope / "sources.json").write_text(json.dumps(dict(hidden=hidden, extra={})))
        with backend(args.binary.resolve(), state, 0, "full", supervisor=not args.direct, model_env=env) as (_, send):
            if [m["id"] for m in send("models")["models"]] != [args.model]:
                raise SystemExit("测试模型未隔离")
            route = f"agents/{send('agents')['default_agent_id']}/tools"
            options = dict(send(route), web_search=True, read_file=False, write_file=False, run_command=False,
                           computer_use=False, memory_update=False, auto_directory_queries=False)
            send(route, "PUT", options)
            if send(route).get(TOOL) is not True:
                raise SystemExit("未能启用内置联网搜索")
            yield send
    finally:
        for link in links:
            link.unlink(missing_ok=True)


def clean(text):
    """仅保留公开简报。网址另行按站点和路径核对，不输出参数、令牌或私有路径。"""
    text = re.sub(r"(?is)<(?:think|reasoning)\b[^>]*>.*?(?:</(?:think|reasoning)>|\Z)", "", text or "")
    text = re.sub(r"(?i)(?:authorization|cookie|password|secret|token|密钥)\s*[:=：].*", "[已省略]", text)
    return public(re.sub(r"[A-Za-z0-9_-]{40,}", "[已省略]", text))


def safe_url(raw):
    try:
        u = urlsplit(raw.strip().rstrip(".,;:；）"))
        if (u.scheme not in ("http", "https") or not u.hostname or u.username or u.password
                or u.port not in (None, 80, 443) or not re.fullmatch(r"[a-z0-9.-]+", u.hostname)):
            return None
        if re.search(r"(?i)(?:token|key|secret|password|bearer|sk-)|[a-z0-9_-]{40,}", u.path):
            return None
        return f"{u.scheme}://{u.hostname}{u.path}"
    except ValueError:
        return None


def traces(db, run, direct=False):
    """只处理 web_search 函数调用及同一执行上下文的回执，不导出任何执行草稿。"""
    pending = {}
    calls = []
    sql = ("""SELECT 'direct',json_array(json(m.payload)) FROM messages m
              JOIN runs r ON r.conversation_id=m.conversation_id
              WHERE r.id=? AND m.position BETWEEN r.message_position AND coalesce(r.final_position,m.position)
              ORDER BY m.position""" if direct else
           "SELECT lane,payload FROM agent_traces WHERE run_id=? ORDER BY id")
    for lane, payload in db.execute(sql, (run,)):
        for item in json.loads(payload):
            key = lane, item.get("call_id")
            if item.get("type") == "function_call" and item.get("name") == TOOL and key[1]:
                call = dict(lane=lane, paired=False, sources=[])
                pending[key] = call
                calls.append((key[1], call))
            elif item.get("type") == "function_call_output" and key in pending:
                call = pending.pop(key)
                call["paired"] = True
                try:
                    result = json.loads(item["output"])
                except (TypeError, ValueError):
                    continue
                if isinstance(result, dict) and isinstance(result.get("results"), list):
                    call["returned_count"] = len(result["results"])
                    call["truncated"] = result.get("truncated")
                    for source in result["results"]:
                        link = safe_url(source.get("url", ""))
                        if link:
                            call["sources"].append(dict(url=link, title=clean(source.get("title"))[:130]))
    return calls


def executor_searched(executed, direct=False):
    # 一次检索可以合法地返回零条。每次都必须有同一执行上下文的结构化回执，整轮至少有一个来源。
    return any(t.get("sources") for t in executed) and all(
        t.get("paired") and "returned_count" in t and
        (t["lane"] == "direct" if direct else t["lane"].startswith(
            ("execute:", "supervisor_assignment:", "supervisor_review:", "discussion_agent:")))
        for t in executed)


def collect(db, send, report):
    run, chat = report["run"], report["chat"]
    rows = steps(db, run)
    page = send(chat + "/messages?timeline=true")
    stats = send(f"{chat}/runs?run_id={run}&limit=2")["runs"][0]["stats"]
    answer = next((m["content"] for m in reversed(page["messages"]) if m["role"] == "assistant"), "")
    task = page.get("latest_task") or {}
    report.update(answer=clean(answer), delivery=task.get("delivery_status"), total_calls=stats["calls"],
                  answer_urls=sorted({url for raw in URL.findall(answer) if (url := safe_url(raw))}),
                  tools=[], decisions=[], steps=[], errors=[])
    for section, background in (("foreground", False), ("background", True)):
        calls = [r for r in rows if r["model"] and (r["name"] in BACKGROUND) == background]
        roles = Counter("executor" if r["kind"] == "model" else r["name"] for r in calls)
        report[section] = dict(calls=len(calls), retries=sum(r["retries"] for r in calls),
                               tokens=sum(r["tokens"] for r in calls), by_role=dict(roles))
    for raw, in db.execute("SELECT event FROM supervisor_events WHERE run_id=? ORDER BY id", (run,)):
        event = json.loads(raw)
        if event.get("event") in ("dialogue", "decision"):
            messages = [event.get("message")] + [job.get("message") for job in event.get("jobs") or []]
            report["decisions"].append(dict(action=event.get("action"), step=event.get("step_cursor"),
                                            assignments=[clean(message) for message in messages if message]))
    evidence = traces(db, run, report["direct"])
    for row in rows:
        step = dict(step=row["id"], name=row["name"], kind=row["kind"], status=row["status"])
        if row["model"]:
            step.update(tokens=row["tokens"], retries=row["retries"])
        report["steps"].append(step)
        if row["status"] not in ("completed", "succeeded"):
            report["errors"].append(step)
        if row["kind"] != "tool":
            continue
        tool = step.copy()
        if row["name"] == TOOL:
            call_id, ms = db.execute("SELECT call_id,finished_ms-started_ms FROM run_steps WHERE id=?",
                                     (row["id"],)).fetchone()
            matches = [e for key, e in evidence if key == call_id]
            tool["duration_ms"] = ms
            if len(matches) == 1:
                tool.update(matches[0])
        report["tools"].append(tool)
    executed = [t for t in report["tools"] if t["name"] == TOOL and t["status"] == "completed"]
    sources = {s["url"] for t in executed for s in t.get("sources", [])}
    report["cited_sources"] = sorted(sources.intersection(report["answer_urls"]))
    report["checks"] = dict(
        delivered=report["status"] == "succeeded" and report["delivery"] == "delivered" and bool(answer.strip()),
        expected_mode=(not any(r["name"].startswith("supervisor_") for r in rows) if report["direct"] else
                       any(r["name"] == "supervisor_dialogue" for r in rows)),
        only_selected_model=all(not r["model"] or r["model"] == report["model"] for r in rows),
        meter_matches=report["foreground"]["calls"] + report["background"]["calls"] == stats["calls"]
                      and report["background"]["calls"] == stats["background_calls"],
        executor_searched=executor_searched(executed, report["direct"]),
        search_only=bool(executed) and len(executed) == len(report["tools"]))
    if report["default_question"]:
        report["checks"].update(
            official_link_from_results=any(urlsplit(s).hostname in ("stats.gov.cn", "www.stats.gov.cn")
                                           for s in report["cited_sources"]),
            figure=bool(re.search(r"14\.8\s*[%％]", answer)) and bool(re.search("增长|增加|上升|增幅", answer)),
            release_date=bool(re.search(r"2026\s*[年./-]\s*12\s*[月./-]\s*27", answer)))


def trial(args, root, report):
    workspace, state = root / "workspace", root / "state"
    workspace.mkdir(mode=0o700)
    with isolated(args, state) as send, closing(sqlite3.connect(
            (state / "state.db").as_uri() + "?mode=ro", uri=True, isolation_level=None)) as db:
        db.row_factory = sqlite3.Row
        pid = send("projects", "POST", dict(name="public-facts", workspace_root=str(workspace)))["id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        start = time.monotonic()
        run = send(chat + "/turns", "POST", dict(message=args.question, permission_mode="read_only",
                   inference=dict(model=args.model, effort=args.effort)))["run_id"]
        report.update(run=run, chat=chat)
        seen = set()
        while time.monotonic() - start < 300:
            status, = db.execute("SELECT status FROM runs WHERE id=?", (run,)).fetchone()
            for row in steps(db, run):
                if row["id"] not in seen and row["status"] not in ("started", "running", "awaiting_approval"):
                    seen.add(row["id"])
                    print(row["id"], clean(row["name"]), row["status"], row["tokens"], flush=True)
            if status in TERMINAL:
                report.update(status=status, foreground_seconds=round(time.monotonic() - start, 3))
                drain(db, [run])
                break
            time.sleep(.15)
        else:
            report["status"] = "timeout"
        collect(db, send, report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", required=True, action="store_true", help="调用指定真实模型和搜索服务，可能产生费用")
    parser.add_argument("--model", required=True)
    parser.add_argument("--direct", action="store_true", help="仅在隔离环境关闭调度，观察执行模型是否自行选择搜索")
    parser.add_argument("--effort", default="high")
    parser.add_argument("--question", default=QUESTION, help="仅使用可交给外部服务的公开问题")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/dogoharness"))
    parser.add_argument("--connections", type=Path, default=Path.home() /
                        "Library/Application Support/DogO-Harness/dogoharness.sqlite3.connections")
    parser.add_argument("--search-config", type=Path, required=True)
    parser.add_argument("--state-dir", type=Path, required=True, help="仓库外独占空目录，保留隔离数据库和实测报告")
    args = parser.parse_args()
    os.umask(0o077)
    root = args.state_dir.resolve()
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    if any(root.iterdir()) or any((p / ".git").exists() for p in (root, *root.parents)):
        raise SystemExit("请使用仓库外独占空目录")
    report = dict(model=args.model, effort=args.effort, question=clean(args.question),
                  default_question=args.question == QUESTION, direct=args.direct)
    try:
        trial(args, root, report)
    except Exception as exc:
        # 进程启动错误和管理接口异常可能包含原始请求，不能直接打印。
        report["failure"] = type(exc).__name__
        raise SystemExit("实测过程失败，已保留可用结果：" + type(exc).__name__) from None
    finally:
        (root / "web-search-report.json").write_text(json.dumps(report, ensure_ascii=False, indent=2))
    print(json.dumps({k: report[k] for k in ("status", "checks", "answer", "answer_urls",
          "foreground", "background", "total_calls")}, ensure_ascii=False, indent=2))
    if not all(report["checks"].values()):
        raise SystemExit("本轮未满足全部验收条件，请核对 web-search-report.json")


if __name__ == "__main__":
    main()
