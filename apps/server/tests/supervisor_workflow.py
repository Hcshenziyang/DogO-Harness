"""用一个任务串起分组、并行修改、换人、过期标注、反例检查和交付验收。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import Model, TaskScenario, backend, call, say, turn, wait_for
from supervisor_flow import body_text, reply


class Workflow(TaskScenario):
    def __init__(self):
        super().__init__()
        self.steps = []
        self.barrier = threading.Barrier(2, timeout=8)
        self.main = 0

    def decide(self, body):
        assert "private-" not in body_text(body) and not body["tools"]
        wake = json.loads(body["input"][0]["content"])
        cause = wake["cause"]
        self.steps.append(cause)
        if cause == "first_tools":
            self.selected, self.excluded = [r["id"] for r in wake["materials"]]
            return reply(action="ask", message="分开现象与推测", reason="准备独立排查")
        if cause == "requested_report":
            assert [e["kind"] for e in wake["report"]["entries"]] == ["observation", "hypothesis"]
            jobs = [dict(id=key, mode="workspace", batches=1, message="update-" + key,
                         materials=[self.selected] if key == "theme" else [],
                         groups=dict(tools=dict(replace=["read_file", "write_file"]), skills=dict(replace=[])))
                    for key in ["theme", "example"]]
            jobs.append(dict(id="qa", mode="read_only", depends_on=["theme", "example"], batches=1,
                             message="check-pair", groups=dict(tools=dict(replace=["read_file"]))))
            return reply(action="parallel", parallelism=2, jobs=jobs, reason="独立实现与验收")
        if cause == "assignment_report":
            assert wake["report"]["progress"] == "theme=merged example=merged qa=done", wake["report"]
            assert all(r["stale"] for r in wake["materials"])
            return reply(action="replace", message="重新核对交付", materials=[self.selected],
                         reason="独立验收", groups=dict(tools=dict(replace=["read_file"])), wake=dict(steps=1))
        if cause == "scheduled_steps":
            return reply(action="verify", message="排除只修复了一份配置的情况", reason="反例检查")
        if cause == "stage_report":
            assert wake["stage"]["status"] == "passed" and wake["verification"] is None
            return reply(action="continue", reason="等待最终验收")
        assert cause == "finish" and wake["verification"]["status"] == "passed"
        return reply(action="accept", reason="确认两项符合要求")

    def respond_run(self, body):
        prompt = body["instructions"]
        items = body["input"]
        raw = body_text(items)
        tools = {t["name"] for t in body["tools"]}
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            return self.decide(body)
        if "DOGO_EXECUTOR_REPORT" in prompt:
            return reply(progress="设置未同步", evidence="两条来源", next="分别检查", entries=[
                dict(kind="observation", note="首次显示异常", records=[self.selected]),
                dict(kind="hypothesis", note="缓存猜测", records=[self.excluded])])
        if "DOGO_TEMPORARY_EXECUTOR" in prompt:
            assert "private-guess" not in raw
            task = json.loads(items[0]["content"])
            assert "private-goal" in raw and "private-standard" in raw
            check = task["check"].splitlines()[0]
            if items[-1]["type"] == "function_call_output":
                if check == "check-pair":
                    assert [v["output"] for v in items[-2:]] == ["private-dark", "private-dark"]
                return reply(progress="完成" if check != "check-pair" else "确认一致", evidence="1", next="汇报")
            if check == "check-pair":
                assert tools == {"read_file"}
                return [call("read_file", "qa-" + f, path=f) for f in ["theme", "example"]]
            assert tools == {"read_file", "write_file"}
            key = check.removeprefix("update-")
            assert ("private-first-render" in raw) == (key == "theme")
            self.barrier.wait()
            return [call("write_file", key, path=key, content="private-dark")]
        if "DOGO_EXECUTOR_VERIFICATION" in prompt:
            data = json.loads(items[0]["content"])
            assert len(data["receipts"]) == 2
            assert all(x["output"] == "private-dark" for x in data["receipts"])
            self.steps.append("stage-check" if data["stage"] else "delivery-check")
            return reply(status="passed", evidence_batches=[2])
        self.main += 1
        if self.main == 1:
            return [call("read_file", "hint-" + f, path=f) for f in ["observed", "guess"]]
        assert "private-guess" not in raw and "private-first-render" in raw
        assert "write_file" not in tools
        note = next(v["content"] for v in items if "交接记录仅作证据" in v.get("content", ""))
        assert '"stale":true' in note and '"staged":true' in note and "supervisor_merge" in note, note
        if self.main == 2:
            return [call("read_file", "fresh-" + f, path=f) for f in ["theme", "example"]]
        assert self.main == 3
        return say("verified")


class Reassignment(TaskScenario):
    """重读交接分页，再重读这份副本。换材料后保留接手者自己的回执。"""

    def __init__(self, case):
        self.case = case
        super().__init__()
        self.steps = []
        self.main = 0
        self.waiting = threading.Event()
        self.release = threading.Event()

    def decide(self, body):
        assert "private-" not in body_text(body)
        wake = json.loads(body["input"][0]["content"])
        cause = wake["cause"]
        self.steps.append(cause)
        if cause == "first_tools":
            self.first, self.second = [r["id"] for r in wake["materials"]]
            return reply(action="replace", message="接手", materials=[self.first],
                         reason="复核", wake=dict(steps=3))
        if cause == "scheduled_steps":
            if self.case == "steer":
                self.waiting.set()
                assert self.release.wait(8)
                return reply(action="continue", reason="过时决定")
            if self.case == "restrict":
                return reply(action="continue", reason="收紧工具", groups=dict(tools=dict(replace=[])))
            return reply(action="redirect", reason="重新分配", message="核对新范围",
                         materials=[self.second] if self.case == "redirect" else [])
        if cause == "failures":
            if self.steps.count(cause) == 1:
                return reply(action="ask", message="复核进展", reason="范围变动", include_history=True)
            return reply(action="continue", reason="核对结束")
        if cause == "requested_report":
            return reply(action="pause", reason="等待确认")
        assert cause == "finish"
        return reply(action="accept", reason="已确认")

    def respond_run(self, body):
        prompt = body["instructions"]
        items = body["input"]
        raw = body_text(items)
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            return self.decide(body)
        if "DOGO_EXECUTOR_REPORT" in prompt:
            assert "private-page" not in raw and "private-first" not in raw
            assert "private-new-work" in raw
            return reply(progress="完成核对", evidence="已查看", next="等待")
        self.main += 1
        if self.main == 1:
            return [call("read_file", f, path=f) for f in ("first", "second")]
        if self.main == 2:
            assert "private-first" in raw and "private-page" not in raw
            return [call("recall_history", "same", scope="handoff", record=self.first, offset=2300)]
        if self.main == 3:
            assert "private-page" in items[-1]["output"]
            return [call("recall_history", "same", record=3)]
        if self.main == 4:
            assert "private-page" in items[-1]["output"]
            return [call("read_file", "same", path="fresh")]
        assert "private-first" not in raw and "private-page" not in raw, (self.case, self.main)
        assert "private-new-work" in raw
        assert ("private-second" in raw) == (self.case == "redirect")
        assert ("private-correction" in raw) == (self.case == "steer")
        if self.main == 5:
            return [call("recall_history", "same", record=5)]
        if self.main == 6:
            return [call("recall_history", "same", scope="handoff", record=self.first)]
        assert self.main == 7 and "没有可见的原文" in items[-1]["output"]
        return say("complete")


def reassignment(send, server, root, project, pid):
    (project / "first").write_text("private-first" + "a" * 2400 + "private-page")
    (project / "second").write_text("private-second")
    (project / "fresh").write_text("private-new-work")
    for case in ("redirect", "clear", "restrict", "steer"):
        scenario = server.scenario = Reassignment(case)
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        run = send(chat + "/turns", "POST", dict(message="private-goal", permission_mode="workspace"))["run_id"]
        if case == "steer":
            try:
                assert scenario.waiting.wait(8)
                send(chat + f"/turns/{run}/steer", "POST", dict(message="private-correction"))
            finally:
                scenario.release.set()
        wait_for(send, chat, lambda p: not p["turns"])
        assert not scenario.errors, (case, scenario.errors, scenario.steps)
        assert send(chat + "/messages")["paused"]["id"] == run
        with sqlite3.connect(root / "state.db") as db:
            saved = db.execute("SELECT exchange FROM run_checkpoints WHERE run_id=?", (run,)).fetchone()[0]
            assert saved.count("private-page") == 3
        send(chat + f"/runs/{run}/resume", "POST")
        wait_for(send, chat, lambda p: not p["turns"])
        assert not scenario.errors, (case, scenario.errors, scenario.steps)
        assert scenario.steps == ["first_tools", "scheduled_steps", "failures", "requested_report",
                                  "failures", "finish"], scenario.steps
        phases = ["start", "steer"] if case == "steer" else ["start"]
        assert scenario.phases == phases + ["resume", "delivery"], scenario.phases
        assert send(chat + "/messages")["messages"][-1]["content"] == "complete"
        print("PASS 交接范围、重读副本、简报和断点", case)


class InterruptedRevision(TaskScenario):
    """验收通过后调度要求再修改，两次写入之间中断进程。"""

    def __init__(self):
        super().__init__()
        self.verdicts = []
        self.main = 0

    def respond_run(self, body):
        instructions = body["instructions"]
        items = body["input"]
        if "DOGO_SUPERVISOR_DECISION" in instructions:
            wake = json.loads(items[0]["content"])
            if wake["cause"] == "first_tools":
                return reply(action="continue", reason="检查当前结果")
            assert wake["cause"] == "finish"
            self.verdicts.append(wake["verification"]["status"])
            if len(self.verdicts) == 1:
                return reply(action="redirect", reason="追加修改", message="revise")
            assert not wake["verification"]["evidence_batches"]
            return reply(action="accept", reason="保留未核验状态")
        if "DOGO_EXECUTOR_VERIFICATION" in instructions:
            assert self.main == 2 and "private-original" in body_text(items)
            return reply(status="passed", evidence_batches=[1])
        self.main += 1
        if self.main == 1:
            return [call("read_file", "read", path="source")]
        if self.main == 2:
            return say("first draft")
        if self.main == 3:
            assert "revise" in instructions
            return [call("write_file", "executed", path="source", content="private-updated"),
                    call("write_file", "waiting", path="pending", content="not submitted")]
        assert self.main == 4 and "断点" in instructions
        assert items[-2]["call_id"] == "executed" and "not_executed" not in items[-2]["output"]
        assert items[-1]["call_id"] == "waiting" and "not_executed" in items[-1]["output"]
        return say("unverified")


def interrupted_revision(binary, root, server, *, lose_receipt=False):
    scenario = server.scenario = InterruptedRevision()
    project = root / "workspace"
    project.mkdir(parents=True)
    (project / "source").write_text("private-original")
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nRevision")
    with backend(binary, root, server.server_port, "minimal", supervisor=True) as (proc, send):
        path = f"agents/{send('agents')['default_agent_id']}/tools"
        send(path, "PUT", dict(send(path), read_file=True, write_file=True))
        pid = send("projects", "POST", dict(name="revision", workspace_root=str(project)))["id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        run = send(chat + "/turns", "POST", dict(message="private-goal", acceptance="private-criteria",
                                                   permission_mode="manual"))["run_id"]

        def approval(previous=None):
            def ready(progress):
                assert not scenario.errors, scenario.errors
                card = progress["turns"][0].get("command", {}) if progress["turns"] else {}
                return card.get("pending") and card["id"] != previous
            return wait_for(send, chat, ready)["turns"][0]

        first = approval()["command"]
        assert first["tool"] == "write_file" and scenario.verdicts == ["passed"]
        if lose_receipt:
            # 只在临时库中模拟写入成功后回执事务失败。
            with sqlite3.connect(root / "state.db") as db:
                db.execute("""CREATE TRIGGER lose_receipt BEFORE INSERT ON step_outputs
                              WHEN NEW.step_id = (SELECT id FROM run_steps WHERE call_id='executed')
                              BEGIN SELECT RAISE(ABORT, 'fixture receipt lost'); END""")
        send(chat + f"/turns/{run}/commands/{first['id']}", "POST", dict(allow=True, scope="once"))
        if lose_receipt:
            wait_for(send, chat, lambda p: not p["turns"])
            result = send(chat + "/runs")["runs"][0]
            assert result["status"] == "failed" and (project / "source").read_text() == "private-updated"
            assert [s["status"] for s in result["steps"] if s["name"] == "write_file"] == ["unknown"]
            assert result["task"]["verification"] is None and not result["task"]["can_continue"]
            assert send(chat + "/messages")["latest_task"]["verification"] is None
            send(chat + f"/runs/{run}/resume", "POST", error=True)
            assert not scenario.errors and scenario.main == 3
            print("PASS 返工写入后丢失回执，结果未知、不沿用旧通过、拒绝续跑")
            return
        second = approval(first["id"])
        assert (project / "source").read_text() == "private-updated"
        # 仅终止本测试启动的临时子进程，保留未配对的工具批次给重启恢复。
        proc.kill()
        proc.wait(timeout=5)
        assert second["task"]["verification"] is None, second["task"]
    with backend(binary, root, server.server_port, "minimal", supervisor=True) as (_, send):
        interrupted = send(chat + "/messages")["latest_task"]
        assert interrupted["status"] == "interrupted" and interrupted["verification"] is None
        send(chat + f"/runs/{run}/resume", "POST")
        wait_for(send, chat, lambda p: not p["turns"])
        assert not scenario.errors and scenario.verdicts == ["passed", "unverified"], (scenario.errors, scenario.verdicts)
        assert scenario.phases == ["start", "resume", "delivery"], scenario.phases
        result = send(chat + "/runs")["runs"][0]
        assert result["status"] == "succeeded" and not (project / "pending").exists()
        assert [s["status"] for s in result["steps"] if s["name"] == "write_file"] == ["completed", "not_executed"]
        verdict = result["task"]["verification"]
        assert verdict["status"] == "unverified" and send(chat + "/messages")["latest_task"]["verification"] == verdict
        with sqlite3.connect(root / "state.db") as db:
            row = db.execute("SELECT state FROM supervisor_states WHERE run_id=?", (run,)).fetchone()[0]
            assert json.loads(row)["state"]["verification"] == verdict
    print("PASS 通过验收后返工，中断恢复不沿用旧通过、不重放写入")


def check(binary):
    with tempfile.TemporaryDirectory(prefix="dogo-workflow-") as tmp:
        root = Path(tmp).resolve()
        policy = root / "supervisor" / "POLICY.md"
        policy.parent.mkdir()
        policy.write_text("---\nreflection: false\n---\nWorkflow")
        project = root / "workspace"
        project.mkdir()
        (project / "observed").write_text("private-first-render")
        (project / "guess").write_text("private-guess")
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            scenario = server.scenario = Workflow()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                with backend(binary, root, server.server_port, "minimal", concurrency=2, supervisor=True) as (_, send):
                    path = f"agents/{send('agents')['default_agent_id']}/tools"
                    send(path, "PUT", dict(send(path), read_file=True, write_file=True))
                    pid = send("projects", "POST", dict(name="theme", workspace_root=str(project)))["id"]
                    chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
                    result = turn(send, chat, "private-goal", acceptance="private-standard", permission_mode="workspace")
                    assert result == "verified"
                    assert all((project / f).read_text() == "private-dark" for f in ["theme", "example"])
                    assert send(chat+"/messages")["latest_task"]["verification"]["status"] == "passed"
                    assert scenario.phases == ["start", "delivery"]
                    assert scenario.dialogue[-1]["result"] == "verified"
                    assert scenario.steps == ["first_tools", "requested_report", "assignment_report", "scheduled_steps",
                                              "stage-check", "stage_report", "delivery-check", "finish"], scenario.steps
                    with sqlite3.connect(root / "state.db") as db:
                        assert all("private-" not in row[0] for row in db.execute("SELECT event FROM supervisor_events"))
                        assert db.execute("SELECT count(*) FROM file_changes").fetchone()[0] == 2
                        assert db.execute("SELECT count(*) FROM run_steps WHERE name='supervisor_merge' "
                                          "AND status='completed'").fetchone()[0] == 1
                    reassignment(send, server, root, project, pid)
                interrupted_revision(binary, root / "interrupted", server)
                interrupted_revision(binary, root / "unknown", server, lose_receipt=True)
            finally:
                server.shutdown()
                assert not scenario.errors, (scenario.errors, scenario.steps)
    print("PASS 选择证据 → 两支并行写入 → 依赖只读复核 → 更换主线 → 阶段与交付分别核验")


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve())
