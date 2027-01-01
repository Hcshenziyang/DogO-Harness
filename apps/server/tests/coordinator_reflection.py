"""用临时数据库和本地模型验证复盘撤权、原文保护及无工具分工的经验复用。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time

from minimal_acceptance import Model, control, coordinator_data, backend, call, say, turn, wait_for


def reply(**fields):
    return say(json.dumps(fields))


RAW = "归档时须单独保留的连续原始样本摘录"
SUMMARY = "仅在第一个中间摘要出现的连续文字"


class Scenario:
    def __init__(self, case):
        self.case = case
        self.errors = []
        self.entered = threading.Event()
        self.release = threading.Event()
        self.pages = 0
        self.finals = 0

    def respond(self, body):
        prompt = body["instructions"]
        last = body["input"][-1]
        if any(marker in prompt for marker in ("DOGO_TASK_COORDINATOR", "DOGO_TASK_REVIEW_PAGE", "DOGO_SUPERVISOR_REFLECTION")):
            assert body["model"] == "second", body["model"]
        if "DOGO_TASK_COORDINATOR" in prompt:
            data = coordinator_data(body)
            if data["task_context"]["goal"] == "下一项分析":
                assert any(row["action"] == "review" and "先补充证据" in row["suggestions"]
                           for row in data["lessons"]), data
                return say("已应用建议")
            if self.case == "direct":
                return say("已处理")
            if self.case == "pause":
                if data["phase"] == "start":
                    return control("pause_task", message="请确认后再继续")
                assert data["phase"] == "resume"
                return say("已处理")
            if data["phase"] == "start":
                if self.case == "learn":
                    return control("review_agent", message="从另一角度推导", model="lead", batches=1)
                return control("execute_agent", message="核对源材料", supervision="supervised")
            assert data["phase"] in ("delivery", "report")
            return say("已处理")
        if "DOGO_INDEPENDENT_REVIEW" in prompt:
            assert body["model"] == "lead", body["model"]
            return reply(progress="推导完毕", evidence="两种计算得到相同数值", next="可交付")
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            cause = json.loads(last["content"])["cause"]
            return reply(action="accept" if cause == "finish" else "continue", reason="按计划")
        if "DOGO_TASK_REVIEW_PAGE" in prompt:
            self.pages += 1
            page = json.loads(last["content"])["page"]
            assert page["page"] == self.pages and page["pages"] > 1
            if self.pages == 1 and self.case in ("mode", "move", "delete", "model"):
                self.entered.set()
                assert self.release.wait(10)
            return reply(summary=SUMMARY if self.pages == 1 else "累计检查完毕")
        if "DOGO_SUPERVISOR_REFLECTION" in prompt:
            self.finals += 1
            if self.case == "direct":
                self.entered.set()
            if self.case == "final":
                self.entered.set()
                assert self.release.wait(10)
            if self.case in ("raw", "summary"):
                assert self.pages > 1
                return reply(candidate="保留 " + (RAW if self.case == "raw" else SUMMARY))
            return reply(candidate="遇到边界不清的分工应对照独立证据",
                         lessons=[dict(cause="start", advice="verify")])
        if last.get("role") == "user":
            return [call("read_file", "read", path="large.txt")]
        assert last["type"] == "function_call_output"
        return say("核对完毕")


def review_status(db, run):
    return db.execute("SELECT status FROM run_steps WHERE run_id=? AND name='supervisor_reflection'",
                      (run,)).fetchone()


def suite(binary, root, server):
    project = root / "project"
    project.mkdir()
    (project / "large.txt").write_text("记录" * 2300 + RAW + "补充" * 2300)
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True) as (_, send):
        agent = "agents/" + str(send("agents")["default_agent_id"])
        # 配置的调度模型区别于服务默认模型和独立执行者，分段摘要和最终复盘必须沿用调度模型。
        send(agent, "PUT", dict(send(agent), model="second"))
        tools = agent + "/tools"
        send(tools, "PUT", dict(send(tools), read_file=True))
        pid = send("projects", "POST", dict(name="复盘测试", workspace_root=str(project)))["id"]

        def change_history(mode):
            current = send(agent)
            send(agent, "PUT", dict(current, preferences=dict(current["preferences"], history_mode=mode)))

        def chat():
            return "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])

        with sqlite3.connect(root / "state.db") as db:
            for case in ("direct", "pause", "learn", "raw", "summary", "mode", "move", "delete", "model", "final"):
                scenario = server.scenario = Scenario(case)
                current = chat()
                if case == "pause":
                    receipt = send(current+"/turns", "POST", dict(message="本次推导"))
                    wait_for(send, current, lambda p: not p["turns"])
                    assert send(current+"/runs")["runs"][0]["status"] == "paused"
                    send(f"{current}/runs/{receipt['run_id']}/resume", "POST")
                    wait_for(send, current, lambda p: not p["turns"])
                    assert send(current+"/runs")["runs"][0]["status"] == "succeeded"
                else:
                    assert turn(send, current, "本次推导", permission_mode="read_only") == "已处理"
                run = send(current+"/runs")["runs"][0]["id"]
                if case == "direct":
                    # 等过空闲调度器的领取窗口，确认直答没有产生后台请求。
                    assert not scenario.entered.wait(2.5)
                    assert review_status(db, run) is None and scenario.finals == 0
                    continue
                if case in ("mode", "move", "delete", "model", "final"):
                    try:
                        assert scenario.entered.wait(10), (case, scenario.errors)
                        if case == "move":
                            send(current, "PATCH", dict(project_id=None))
                        elif case == "delete":
                            send(current, "DELETE")
                        elif case == "model":
                            send(agent, "PUT", dict(send(agent), model="lead"))
                        else:
                            change_history("current")
                        state = review_status(db, run)
                        assert state == (None if case == "delete" else ("interrupted",)), (case, state)
                    finally:
                        scenario.release.set()
                    if case != "final":
                        assert scenario.pages == 1 and scenario.finals == 0
                    if case in ("mode", "final"):
                        change_history("same")
                    if case == "model":
                        send(agent, "PUT", dict(send(agent), model="second"))
                else:
                    deadline = time.monotonic() + 12
                    while time.monotonic() < deadline:
                        if review_status(db, run) in (("completed",), ("failed",)):
                            break
                        time.sleep(.03)
                    assert review_status(db, run) == (("completed",) if case in ("learn","pause") else ("failed",)), (
                        case, scenario.errors, review_status(db, run))
                rows = db.execute("SELECT tags FROM supervisor_suggestions WHERE run_id=?", (run,)).fetchall()
                files = list((root / "supervisor/candidates").glob(f"{run}-*.md"))
                if case in ("pause", "learn"):
                    assert rows and len(files) == 1 and scenario.finals == 1
                if case == "learn":
                    assert turn(send, chat(), "下一项分析") == "已应用建议"
                elif case != "pause":
                    assert rows == [] and files == [], case
                assert not scenario.errors, (case, scenario.errors)
    print("PASS 无工具分析后的经验复用、逐页及最终撤权、轨迹原文与中间摘要防复制")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-reflection-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as model:
            threading.Thread(target=model.serve_forever, daemon=True).start()
            try:
                suite(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), model)
            finally:
                model.shutdown()
