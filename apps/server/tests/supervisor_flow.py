"""只使用临时数据和模拟模型，检查在线调度、独立复核及结束后的策略复盘。"""
from http.server import ThreadingHTTPServer
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time

from minimal_acceptance import Model, backend, call, history, say, turn, wait_for


NEXT_POLICY = """---
reflection: false
---
edited-scheduling-policy
"""


def reply(**fields):
    return say(json.dumps(fields))


def body_text(body):
    return json.dumps(body, ensure_ascii=False)


class Scenario:
    def __init__(self, root):
        self.root = root
        self.policy = root / "supervisor" / "POLICY.md"
        self.errors = []
        self.trace = []

    def respond(self, body):
        instructions = body.get("instructions", "")
        items = body["input"]
        last = items[-1]
        tools = {t["name"] for t in body.get("tools", [])}
        if "DOGO_SUPERVISOR_DECISION" in instructions:
            assert not tools and len(items) == 1, body
            wake = json.loads(last["content"])
            cause = wake["cause"]
            self.trace.append((cause, wake["batch"]))
            # 文件名、工具结果、调用 ID、用户原话、执行者指令以及将交付的答案均不能直达调度者。
            assert "private-" not in body_text(body), body
            assert all(set(t) == {"batch", "tool", "status"} for t in wake["tools"]), wake
            assert wake["tools"][-1]["tool"] == "read_file", wake
            assert wake["tools"][-1]["status"] == "completed", wake
            if "edited-scheduling-policy" in instructions:
                assert cause in ("first_tools", "scheduled_steps", "finish")
                return reply(action="continue", reason="normal", wake={"steps": 2})
            if cause == "first_tools":
                return reply(action="continue", reason="watch delivery", wake={"event":"finish"})
            if cause == "review_report":
                assert wake["report"]["progress"] == "verified-progress"
                return reply(action="continue", reason="reviewed")
            if cause == "requested_report":
                assert wake["report"]["progress"] == "reported-progress", wake
                return reply(action="review", message="verify evidence", reason="cross-check", batches=9)
            assert cause == "finish", wake
            if self.trace.count(("finish", 1)) == 1:
                return reply(action="ask", message="show progress", reason="check status")
            return reply(action="accept", reason="evidence checked")
        if "DOGO_EXECUTOR_REPORT" in instructions:
            self.trace.append("report")
            assert not tools and "show progress" in body_text(items), body
            assert "private-file-content" in body_text(items), body
            assert "private-prior" not in body_text(body), body
            return reply(progress="reported-progress", evidence="read ok", next="finish")
        if "DOGO_INDEPENDENT_REVIEW" in instructions:
            self.trace.append("review")
            assert "read_file" in tools and tools <= {"read_file", "search_files"}, tools
            assert "private-goal" in body_text(items) and "verify evidence" in body_text(items)
            for marker in ("private-prior", "private-profile", "private-file-content",
                           "private-draft", "private-call"):
                assert marker not in body_text(body), body
            if last["type"] == "function_call_output":
                assert last["output"] == "review-only-content", last
                return reply(progress="verified-progress", evidence="checked", next="deliver")
            return [call("read_file", "review-read", path="review.txt")]
        if "DOGO_SUPERVISOR_REFLECTION" in instructions:
            self.trace.append("reflection")
            with sqlite3.connect(self.root / "state.db") as db:
                assert db.execute("SELECT status FROM runs ORDER BY id DESC LIMIT 1").fetchone() == ("succeeded",)
            assert not tools and "private-goal" in body_text(items), body
            assert "private-answer" in body_text(items) and "private-prior" not in body_text(body)
            assert "private-profile" not in body_text(body), body
            return reply(candidate="verify-before-delivery")
        self.trace.append("executor")
        if last["type"] == "function_call_output":
            label = last["call_id"]
            if label == "private-call":
                assert last["output"] == "private-file-content", last
                assert "review-only-content" not in body_text(body), body
                assert "verified-progress" not in instructions
                return say("private-answer" if "verified-progress" in body_text(items) else "private-draft")
            if label in ("batch-1", "batch-2"):
                n = int(label[-1]) + 1
                return [call("read_file", f"batch-{n}", path=f"batch-{n}.txt")]
            return say("done")
        message = last["content"]
        if message == "private-goal":
            # 在第一次模型请求时手改，当前轮继续使用原快照，下一轮采用新策略。
            self.policy.write_text(NEXT_POLICY)
            return [call("read_file", "private-call", path="private-file.txt")]
        if message == "three reads":
            return [call("read_file", "batch-1", path="batch-1.txt")]
        return say("chat")


def check(binary, root, server):
    scenario = server.scenario
    project = root / "project"
    project.mkdir()
    (project / "private-file.txt").write_text("private-file-content")
    (project / "review.txt").write_text("review-only-content")
    for n in range(1, 4):
        (project / f"batch-{n}.txt").write_text(str(n))
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True) as (proc, send):
        agent = send("agents")["default_agent_id"]
        path = f"agents/{agent}"
        send(path, "PUT", dict(send(path), instructions="private-profile"))
        tools = path + "/tools"
        send(tools, "PUT", dict(send(tools), read_file=True))
        pid = send("projects", "POST", dict(name="project", workspace_root=str(project)))["id"]
        chat = "conversations/" + str(send("conversations", "POST",
                                            dict(project_id=pid))["id"])
        assert scenario.policy.is_file()
        assert turn(send, chat, "private-prior") == "chat"
        assert scenario.trace == ["executor"], scenario.trace
        scenario.trace.clear()
        assert turn(send, chat, "private-goal") == "private-answer", (scenario.trace, scenario.errors)
        assert history(send, chat)[-2:] == [("user", "private-goal"), ("assistant", "private-answer")]
        end = time.monotonic() + 8
        while time.monotonic() < end and not scenario.errors:
            candidates = list((scenario.policy.parent / "candidates").glob("*.md"))
            if candidates:
                break
            time.sleep(.025)
        assert not scenario.errors, scenario.errors
        assert scenario.trace == ["executor", ("first_tools", 1), "executor", ("finish", 1), "report",
                                  ("requested_report", 1), "review", "review", ("review_report",1), "executor",
                                  ("finish", 1), "reflection"], scenario.trace
        assert len(candidates) == 1 and "verify-before-delivery" in candidates[0].read_text()
        assert scenario.policy.read_text() == NEXT_POLICY and not (project / "supervisor").exists()
        scenario.trace.clear()
        assert turn(send, chat, "three reads") == "done"
        assert scenario.trace == ["executor", ("first_tools", 1), "executor", "executor",
                                  ("scheduled_steps", 3), "executor", ("finish",3)], (scenario.trace, scenario.errors)
        # 备份不复制个人策略和运行快照。模拟包含其他机器策略的导入，恢复仍保留本机文件。
        output = root / "exports"
        output.mkdir()
        archive = Path(send("local-data/backup", "POST", dict(directory=str(output)))["directory"])
        database = archive / "dogoharness.sqlite3"
        assert not (archive / "supervisor").exists() and b"edited-scheduling-policy" not in database.read_bytes()
        with sqlite3.connect(root / "state.db") as live:
            assert live.execute("SELECT count(*) FROM supervisor_states").fetchone()[0] > 0
        live.close()
        with sqlite3.connect(database) as db:
            assert db.execute("SELECT count(*) FROM supervisor_states").fetchone() == (0,)
            assert db.execute("SELECT count(*) FROM supervisor_events").fetchone()[0] > 0
            db.execute("INSERT INTO supervisor_states SELECT max(id), ? FROM runs",
                       (json.dumps({"policy": {"text": "external-policy"}}),))
        db.close()
        manifest = archive / "DogO-backup.json"
        index = json.loads(manifest.read_text())
        index["files"][database.name] = list(hashlib.sha256(database.read_bytes()).digest())
        manifest.write_text(json.dumps(index))
        send("local-data/restore", "POST", dict(directory=str(archive), confirm=True))
        assert proc.wait(timeout=10) == 0
        with sqlite3.connect(root / "state.db") as restored:
            assert restored.execute("SELECT count(*) FROM supervisor_states").fetchone() == (0,)
        restored.close()
        assert scenario.policy.read_text() == NEXT_POLICY
    assert not scenario.errors, scenario.errors
    print("PASS 调度唤醒、在线隔离、应询汇报、独立只读复核、结束复盘和手改策略")


class Interruptions:
    def __init__(self):
        self.errors = []
        self.entered = threading.Event()
        self.release = threading.Event()
        self.decisions = []
        self.mode = None
        self.invalid = 0

    def respond(self, body):
        instructions = body.get("instructions", "")
        last = body["input"][-1]
        if "DOGO_SUPERVISOR_DECISION" in instructions:
            wake = json.loads(last["content"])
            assert "private-" not in body_text(body)
            self.decisions.append(wake["cause"])
            if wake["cause"] == "first_tools":
                return reply(action="continue", reason="watch", wake={"event":"finish"})
            if self.mode == "copied-report":
                return reply(action="ask",message="progress",reason="check")
            if self.mode == "forbidden-review":
                return reply(action="review",message="verify",reason="check", batches=1)
            if self.mode == "steer":
                self.entered.set()
                assert self.release.wait(10)
                return reply(action="redirect", reason="stale", message="stale-direction")
            if self.mode == "pause":
                return reply(action="pause", reason="needs verification")
            if self.mode == "malformed":
                return reply(action="approve", reason="invalid")
            if self.mode == "event" and wake["cause"] != "finish":
                if wake["cause"] == "executor_report":
                    assert wake["report"]["progress"] == "need help" and not wake["tools"]
                    return reply(action="continue", reason="watch", wake={"event": "failure"})
                assert wake["cause"] == "scheduled_event", wake
                return reply(action="redirect", reason="failed", message="stop-retrying")
            return reply(action="accept", reason="done")
        if "DOGO_SUPERVISOR_REFLECTION" in instructions:
            assert self.mode == "yield"
            self.entered.set()
            assert self.release.wait(10)
            return reply(candidate="should-never-be-written")
        if "DOGO_EXECUTOR_REPORT" in instructions:
            assert self.mode == "copied-report"
            return reply(progress="private-result", evidence="read", next="retry")
        if "DOGO_INDEPENDENT_REVIEW" in instructions:
            assert self.mode == "forbidden-review"
            return [call("write_file", "forbidden", path="private.txt", content="modified")]
        if self.mode == "invalid":
            self.invalid += 1
            assert self.invalid <= 3
            messages = [call("supervisor_report", f"bad-{self.invalid}", progress="private-input" if self.invalid != 1 else "private-condition",
                             evidence="none", next="retry", blocked=True)]
            if self.invalid == 2:
                messages.append(call("read_file", "not-executed", path="private.txt"))
            return messages
        assert "stale-direction" not in instructions
        if last.get("role") == "user":
            if last["content"] == "private-update":
                return say("latest")
            if last["content"] == "urgent":
                return say("ready")
            if self.mode == "event":
                return [call("supervisor_report", "feedback", progress="need help",
                             evidence="none", next="test", blocked=True)]
            return [call("read_file", "read", path="private.txt")]
        if last.get("call_id") == "feedback":
            return [call("read_file", "missing", path="private-missing")]
        if self.mode == "event":
            assert "stop-retrying" in instructions and last["call_id"] == "missing"
        return say("private-complete")


def interruptions(binary, root, server):
    root.mkdir()
    project = root / "project"
    project.mkdir()
    (project / "private.txt").write_text("private-result")
    scenario = server.scenario = Interruptions()
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True) as (_, send):
        agent = send("agents")["default_agent_id"]
        tools = f"agents/{agent}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True))
        pid = send("projects", "POST", dict(name="project", workspace_root=str(project)))["id"]
        def chat():
            return "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        policy = root / "supervisor" / "POLICY.md"
        policy.write_text("---\nreflection: false\n---\nObserve events")
        scenario.mode = "event"
        assert turn(send, chat(), "private-test") == "private-complete"
        assert scenario.decisions == ["executor_report", "scheduled_event", "finish"], scenario.decisions
        policy.write_text("---\nreflection: false\n---\nCheck completion")
        scenario.mode = "invalid"
        c = chat()
        run = send(c + "/turns", "POST", dict(message="private-input", acceptance="private-condition"))["run_id"]
        wait_for(send, c, lambda p: not p["turns"])
        assert send(c + "/runs")["runs"][0]["status"] == "failed" and scenario.invalid == 3
        with sqlite3.connect(root / "state.db") as db:
            assert db.execute("SELECT count(*) FROM run_steps WHERE run_id=? AND kind != 'model'", (run,)).fetchone() == (0,)
        for mode in ("copied-report", "forbidden-review"):
            scenario.mode = mode
            count = len(scenario.decisions)
            assert turn(send, chat(), "private-test") == "private-complete"
            assert scenario.decisions[count:] == ["first_tools", "finish"]
        assert (project / "private.txt").read_text() == "private-result"
        scenario.mode = "malformed"
        assert turn(send, chat(), "private-test") == "private-complete"
        assert scenario.decisions[-1] == "finish"
        scenario.mode = "steer"
        c = chat()
        run = send(c + "/turns", "POST", dict(message="private-task"))["run_id"]
        assert scenario.entered.wait(8)
        try:
            send(c + f"/turns/{run}/steer", "POST", dict(message="private-update"))
        finally:
            scenario.release.set()
        wait_for(send, c, lambda p: not p["turns"])
        assert history(send, c)[-1:] == [("assistant", "latest")], (scenario.errors, history(send, c), send(c + "/runs"))
        scenario.mode = "pause"
        c = chat()
        run = send(c + "/turns", "POST", dict(message="private-pause"))["run_id"]
        wait_for(send, c, lambda p: not p["turns"])
        assert send(c + "/runs")["runs"][0]["status"] == "paused"
        scenario.mode = "resume"
        policy.write_text("---\nenabled: false\n---\nDisabled for new runs")
        count = len(scenario.decisions)
        send(c + f"/runs/{run}/resume", "POST")
        wait_for(send, c, lambda p: not p["turns"])
        assert history(send, c)[-1] == ("assistant", "private-complete")
        assert len(scenario.decisions) == count + 1
        with sqlite3.connect(root / "state.db") as db:
            assert db.execute("SELECT COUNT(*) FROM run_steps WHERE run_id=? AND name='read_file'",
                              (run,)).fetchone()[0] == 1
        scenario.mode = "yield"
        scenario.entered.clear()
        scenario.release.clear()
        policy.write_text("---\nreflection: true\n---\nIdle only")
        c = chat()
        assert turn(send, c, "private-review") == "private-complete"
        assert scenario.entered.wait(8)
        try:
            assert turn(send, c, "urgent") == "ready"
        finally:
            scenario.release.set()
        assert not list((policy.parent / "candidates").glob("*.md"))
        with sqlite3.connect(root / "state.db") as db:
            assert db.execute("SELECT status FROM run_steps WHERE name='supervisor_reflection'").fetchall() == [("interrupted",)]
        assert not scenario.errors, scenario.errors
    print("PASS 单并发、主动报告、事件预约、异常降级、改口、暂停恢复和复盘让位")


class Delivery:
    def __init__(self):
        self.errors = []
        self.begin("")

    def begin(self, case):
        self.case = case
        self.round = 0
        self.checks = 0
        self.wakes = []

    def respond(self, body):
        instructions = body["instructions"]
        last = body["input"][-1]
        if "DOGO_EXECUTOR_VERIFICATION" in instructions:
            self.checks += 1
            assert not body.get("tools")
            request = json.loads(last["content"])
            assert "private-goal" in body_text(request["goals"])
            assert request["acceptance"] == "private-criteria"
            batch, = request["receipts"]
            assert batch["batch"] == 2 and batch["tool"] == "read_file"
            assert "private-draft" not in body_text(body)
            if self.case == "malformed":
                return say("private-secret")
            if self.case == "forged":
                return reply(status="passed", evidence_batches=[9999])
            if self.case == "failed":
                assert batch["status"] == "failed"
                return reply(status="failed", evidence_batches=[2])
            if self.case == "false-pass":
                assert batch["status"] == "failed"
            else:
                assert batch["output"] == "private-result"
            return reply(status="passed", evidence_batches=[2])
        if "DOGO_SUPERVISOR_DECISION" in instructions:
            assert not body.get("tools") and "private-" not in body_text(body)
            wake = json.loads(last["content"])
            self.wakes.append(wake)
            cause = wake["cause"]
            if self.case == "runaway":
                return say("malformed")
            if self.case in ("pause", "recall") and wake["repeat"] >= 8:
                return reply(action="pause", reason="still no progress")
            if self.case == "redirect" and cause == "failures" and wake["failures"] >= 4:
                return reply(action="redirect", reason="alternate route", message="alternate-plan")
            if cause != "finish":
                schedule = {"steps": 1} if self.case == "quota" else {"event": "tools_changed"}
                return reply(action="continue", reason="watch", wake=schedule)
            if self.case == "recheck" and wake["verification"]["status"] == "unverified":
                return reply(action="redirect", reason="missing evidence", message="please-read-back", wake={"event":"tools_changed"})
            return reply(action="accept", reason="finish")

        self.round += 1
        assert self.round <= 14, self.case
        if self.case in ("runaway", "redirect", "pause"):
            if self.case == "redirect" and self.round == 5:
                assert "alternate-plan" in instructions and "检测到连续停滞" not in instructions
                return say("blocked")
            path = "seed.txt" if self.case == "pause" else "missing.txt"
            return [call("read_file", f"check-{self.round}", path=path)]
        if self.case == "recall":
            return [call("recall_history", f"recall-{self.round}", record=1, offset=0)]
        if self.case == "chatter":
            return [call("supervisor_report", f"feedback-{self.round}", progress=f"waiting-{self.round}",
                         evidence="none", next="test", blocked=True)]
        if self.case == "quota":
            if self.round > 9:
                return say("passed")
            return [call("read_file", f"check-{self.round}", path=f"quota-{self.round}")]
        if self.case == "no-tools":
            return say("no checks")
        if self.round == 1:
            assert "private-criteria" in body_text(last) and "private-criteria" not in instructions
            return [call("write_file", "private-write", path=self.case, content="private-result")]
        if last["call_id"] == "private-write":
            if self.case == "write-only" or (self.case == "recheck" and "please-read-back" not in instructions):
                return say("private-draft")
            path = "missing.txt" if self.case in ("failed", "false-pass") else self.case
            return [call("read_file", "private-read", path=path)]
        return say("checked")


def delivery(binary, root, server):
    scenario = server.scenario = Delivery()
    project = root / "project"
    project.mkdir(parents=True)
    (project / "seed.txt").write_text("seed")
    for n in range(1, 10):
        (project / f"quota-{n}").write_text(str(n))
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True) as (_, send):
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True, write_file=True))
        pid = send("projects", "POST", dict(name="delivery", workspace_root=str(project)))["id"]
        policy = root / "supervisor" / "POLICY.md"
        for case, status in [("passed","passed"), ("forged","unverified"), ("write-only","unverified"),
                              ("failed","failed"), ("malformed","unverified"), ("false-pass","unverified"),
                              ("no-tools","unverified"), ("recheck","passed"), ("redirect",None),
                              ("runaway",None), ("pause",None), ("recall",None), ("chatter",None), ("quota",None)]:
            scenario.begin(case)
            policy.write_text("---\nreflection: false\n---\nTurn checks")
            chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
            task = dict(message="private-goal",permission_mode="workspace")
            if status:
                task["acceptance"] = "private-criteria"
            run = send(chat+"/turns", "POST", task)["run_id"]
            wait_for(send, chat, lambda p: not p["turns"])
            assert not scenario.errors, (case,scenario.errors)
            result = send(chat+"/runs")["runs"][0]
            with sqlite3.connect(root / "state.db") as db:
                events = [json.loads(text) for (text,) in db.execute(
                    "SELECT event FROM supervisor_events WHERE run_id=? ORDER BY id",(run,))]
                state = json.loads(db.execute("SELECT state FROM supervisor_states WHERE run_id=?",(run,)).fetchone()[0])
            assert "private-" not in body_text([events, state]), case
            causes = [w["cause"] for w in scenario.wakes]
            if case in ("pause", "recall", "runaway", "chatter"):
                assert result["status"] == "paused", (case, result)
                assert events[-1]["action"] == "pause"
                if case in ("pause", "recall"):
                    assert scenario.round == 9 and events[-1]["event"] == "decision"
                    assert [w["repeat"] for w in scenario.wakes] == [0,1,2,4,8]
                elif case == "runaway":
                    assert scenario.round == 12 and events[-1]["event"] == "guard"
                    assert events[-1]["observation"]["batch"] == scenario.round
                    assert [w["failures"] for w in scenario.wakes] == [1,2,4,8]
                    samples = [e["observation"] for e in events if e["event"] == "observation"]
                    assert [s["failures"] for s in samples] == [3,5,6,7,9,10,11], events
                else:
                    assert causes == ["executor_report"] * 12
                    assert events[-1]["observation"]["cause"] == "stalled"
                    continue
                tool = "recall_history" if case == "recall" else "read_file"
                assert all(w["tools"][-1]["tool"] == tool for w in scenario.wakes)
                assert sum(s["name"] == tool for s in result["steps"]) == scenario.round
                continue
            assert result["status"] == "succeeded", (case, result)
            if case == "redirect":
                assert causes == ["failures"] * 3 + ["finish"]
                continue
            if case == "quota":
                assert causes == ["first_tools"] + ["scheduled_steps"] * 8 + ["finish"]
                continue
            assert scenario.checks == (0 if case in ("write-only","no-tools") else 1)
            expected = [] if case == "no-tools" else ["first_tools"]
            if case == "recheck":
                expected.append("finish")
            if case not in ("no-tools","write-only"):
                expected.append("tools_changed")
            assert causes == expected + ["finish"], (case, causes)
            verified = [e for e in events if e["event"] == "verification"]
            assert verified[-1]["status"] == status, (case, events)
            assert verified[-1]["evidence_batches"] == ([2] if status != "unverified" else [])
            assert state["state"]["verification"] == scenario.wakes[-1]["verification"]
            assert result["task"]["verification"] == state["state"]["verification"]
            assert result["task"]["experience"]["verified_after_intervention"] == (case == "recheck")
            if case == "recheck":
                assert [v["status"] for v in verified] == ["unverified", "passed"]
                assert history(send,chat)[-1] == ("assistant","checked")
                assert sum(s["name"] == "write_file" for s in result["steps"]) == 1
    print("PASS 自定唤醒、交付证据、拒绝伪造、补验不重写、失败纠偏、暂停与汇报空转保护")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-supervisor-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            root = Path(tmp).resolve()
            server.scenario = Scenario(root)
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                check(Path(sys.argv[1]).resolve(), root, server)
                interruptions(Path(sys.argv[1]).resolve(), root / "interruptions", server)
                delivery(Path(sys.argv[1]).resolve(), root / "delivery", server)
            finally:
                server.shutdown()
