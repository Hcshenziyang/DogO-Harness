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

from minimal_acceptance import Model, TaskScenario, backend, call, history, say, turn, wait_for


NEXT_POLICY = """---
reflection: false
---
edited-scheduling-policy
"""


def reply(**fields):
    return say(json.dumps(fields))


def body_text(body):
    return json.dumps(body, ensure_ascii=False)


class Scenario(TaskScenario):
    def __init__(self, root):
        super().__init__({"private-prior": "chat", "lesson-probe": "noted"})
        self.root = root
        self.policy = root / "supervisor" / "POLICY.md"
        self.trace = []

    def respond_run(self, body):
        instructions = body.get("instructions", "")
        items = body["input"]
        last = items[-1]
        tools = {t["name"] for t in body.get("tools", [])}
        if "DOGO_SUPERVISOR_DECISION" in instructions:
            wake = self.decision_data(body)
            cause = wake["cause"]
            self.trace.append((cause, wake["batch"]))
            assert all(set(t) == {"batch", "tool", "status"} for t in wake["tools"]), wake
            assert wake["tools"][-1]["tool"] == "read_file", wake
            assert wake["tools"][-1]["status"] == "completed", wake
            if "edited-scheduling-policy" in instructions:
                assert cause in ("first_tools", "scheduled_steps", "finish")
                return reply(action="continue", reason="normal", wake={"steps": 2})
            if cause == "first_tools":
                return reply(action="continue", reason="watch delivery", wake={"event":"finish"})
            if cause == "review_report":
                if self.trace.count(("review_report", 1)) == 1:
                    assert wake["report"]["progress"] == "partial finding"
                    return reply(action="review", message="verify evidence", reason="check second source", batches=9)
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
                if self.trace.count("review") == 2:
                    return say("partial finding")
                return reply(progress="verified-progress", evidence="checked", next="deliver")
            return [call("read_file", "review-read", path="review.txt")]
        if "DOGO_SUPERVISOR_REFLECTION" in instructions:
            self.trace.append("reflection")
            with sqlite3.connect(self.root / "state.db") as db:
                assert db.execute("SELECT status FROM runs ORDER BY id DESC LIMIT 1").fetchone() == ("succeeded",)
            assert not tools and "private-goal" in body_text(items), body
            assert "private-answer" in body_text(items) and "private-prior" not in body_text(body)
            assert "private-profile" not in body_text(body), body
            trajectory = json.loads(last["content"])["trajectory"]
            records = body_text(self.review_pages or trajectory)
            assert "private-file-content" in records and "review-only-content" in records
            assert "private-prior" not in records and "private-profile" not in records
            # 本轮没有触发容量压力，不能将模型杜撰的判断条件作为经验传给下轮。
            return reply(candidate="verify-before-delivery", lessons=[
                dict(cause="start", advice="verify"), dict(cause="context_pressure", advice="resources")])
        self.trace.append("executor")
        assert "private-prior" not in body_text(items), items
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
            assert label == "batch-3", label
            return say("done")
        message = last["content"]
        if message == "private-goal":
            # 在第一次模型请求时手改，当前轮继续使用原快照，下一轮采用新策略。
            self.policy.write_text(NEXT_POLICY)
            return [call("read_file", "private-call", path="private-file.txt")]
        if message == "three reads":
            return [call("read_file", "batch-1", path="batch-1.txt")]
        raise AssertionError(("unexpected executor input", message))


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
        original_policy = scenario.policy.read_text()
        assert turn(send, chat, "private-prior") == "chat"
        assert not scenario.trace and not scenario.errors, (scenario.trace, scenario.errors)
        assert scenario.phases == ["start"]
        direct = send(chat + "/runs")["runs"][0]
        assert [s["name"] for s in direct["steps"]] == ["supervisor_dialogue"], direct
        assert direct["steps"][0]["usage"]["tokens"] > 0
        scenario.dialogue.clear()
        assert turn(send, chat, "private-goal") == "private-answer", (scenario.trace, scenario.errors)
        assert history(send, chat) == [("user", "private-prior"), ("assistant", "chat"),
                                      ("user", "private-goal"), ("assistant", "private-answer")]
        assert scenario.phases == ["start", "delivery"], scenario.dialogue
        assert scenario.dialogue[0]["task_context"]["goal"] == "private-goal"
        assert scenario.dialogue[1]["result"] == "private-answer"
        context = scenario.dialogue[1]["task_context"]
        feedback = [e["progress"] for e in context["history"] if e["kind"] == "report"]
        assert feedback == ["reported-progress", "partial finding", "verified-progress"], feedback
        for marker in ("private-draft", "private-file-content", "private-call", "review-only-content"):
            assert marker not in body_text(scenario.dialogue), marker
        end = time.monotonic() + 8
        while time.monotonic() < end and not scenario.errors:
            candidates = list((scenario.policy.parent / "candidates").glob("*.md"))
            if candidates:
                break
            time.sleep(.025)
        assert not scenario.errors, scenario.errors
        assert scenario.trace == ["executor", ("first_tools", 1), "executor", ("finish", 1), "report",
                                  ("requested_report", 1), "review", "review", ("review_report",1),
                                  "review", "review", ("review_report",1), "executor",
                                  ("finish", 1), "reflection"], scenario.trace
        assert len(candidates) == 1 and "verify-before-delivery" in candidates[0].read_text()
        assert scenario.policy.read_text() == NEXT_POLICY and not (project / "supervisor").exists()
        scenario.trace.clear()
        scenario.dialogue.clear()
        assert turn(send, chat, "three reads") == "done"
        assert scenario.phases == ["start", "delivery"]
        # 同一会话新建任务只沿用公开对话，不继承上次任务的私有调度履历。
        assert scenario.dialogue[0]["task_context"]["history"] == []
        assert scenario.dialogue[0]["lessons"] == []
        assert scenario.trace == ["executor", ("first_tools", 1), "executor", "executor",
                                  ("scheduled_steps", 3), "executor", ("finish",3)], (scenario.trace, scenario.errors)
        # 切回产生候选的版本，在同项目的新会话中只复用统计和固定建议。
        scenario.policy.write_text(original_policy)
        scenario.dialogue.clear()
        scenario.trace.clear()
        probe = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        assert turn(send, probe, "lesson-probe") == "noted"
        assert scenario.phases == ["start"] and not scenario.trace and not scenario.errors
        lessons = scenario.dialogue[0]["lessons"]
        sample, = [item for item in lessons if item["action"] == "execute"]
        assert sample["cause"] == "start" and sample["runs"] == 1
        assert sample["suggestions"] == ["先补充证据"], lessons
        assert "private-" not in body_text(lessons) and "verify-before-delivery" not in body_text(lessons)
        scenario.policy.write_text(NEXT_POLICY)
        # 执行轨迹和策略候选留在本机。导出不携带，外部副本即使包含这些表的记录也不能导回。
        output = root / "exports"
        output.mkdir()
        archive = Path(send("local-data/backup", "POST", dict(directory=str(output)))["directory"])
        database = archive / "dogoharness.sqlite3"
        assert not (archive / "supervisor").exists() and b"edited-scheduling-policy" not in database.read_bytes()
        with sqlite3.connect(root / "state.db") as live:
            assert live.execute("SELECT count(*) FROM supervisor_states").fetchone()[0] > 0
            assert live.execute("SELECT count(*) FROM agent_traces WHERE instr(payload,'private-file-content')>0").fetchone()[0] > 0
            assert live.execute("SELECT count(*) FROM messages WHERE instr(payload,'private-file-content')>0").fetchone() == (0,)
            [(tags,)] = live.execute("SELECT tags FROM supervisor_suggestions").fetchall()
            assert json.loads(tags) == [dict(cause="start", advice="verify")]
        live.close()
        with sqlite3.connect(database) as db:
            assert db.execute("SELECT count(*) FROM supervisor_states").fetchone() == (0,)
            assert db.execute("SELECT count(*) FROM agent_traces").fetchone() == (0,)
            assert db.execute("SELECT count(*) FROM supervisor_suggestions").fetchone() == (0,)
            assert db.execute("SELECT count(*) FROM supervisor_events").fetchone()[0] > 0
            db.execute("INSERT INTO supervisor_states SELECT max(id), ? FROM runs",
                       (json.dumps({"policy": {"text": "external-policy"}}),))
            db.execute("INSERT INTO agent_traces(run_id,lane,step_cursor,event_cursor,payload) "
                       "SELECT max(id),'external',0,0,'[]' FROM runs")
            db.execute("INSERT INTO supervisor_suggestions(run_id,version,tags) "
                       "SELECT max(id),'external','[]' FROM runs")
        db.close()
        manifest = archive / "DogO-backup.json"
        index = json.loads(manifest.read_text())
        index["files"][database.name] = list(hashlib.sha256(database.read_bytes()).digest())
        manifest.write_text(json.dumps(index))
        send("local-data/restore", "POST", dict(directory=str(archive), confirm=True))
        assert proc.wait(timeout=10) == 0
        with sqlite3.connect(root / "state.db") as restored:
            assert restored.execute("SELECT count(*) FROM supervisor_states").fetchone() == (0,)
            assert restored.execute("SELECT count(*) FROM agent_traces").fetchone() == (0,)
            assert restored.execute("SELECT count(*) FROM supervisor_suggestions").fetchone() == (0,)
        restored.close()
        assert scenario.policy.read_text() == NEXT_POLICY
    assert not scenario.errors, scenario.errors
    print("PASS 调度唤醒、在线隔离、应询汇报、独立只读复核、结束复盘和手改策略")


class Interruptions(TaskScenario):
    def __init__(self):
        super().__init__()
        self.entered = threading.Event()
        self.release = threading.Event()
        self.decisions = []
        self.mode = None
        self.invalid = 0

    def respond_run(self, body):
        instructions = body.get("instructions", "")
        last = body["input"][-1]
        if "DOGO_SUPERVISOR_DECISION" in instructions:
            wake = self.decision_data(body)
            self.decisions.append(wake["cause"])
            if wake["cause"] == "first_tools":
                return reply(action="continue", reason="watch", wake={"event":"finish"})
            if self.mode == "sensitive-report":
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
            assert self.mode == "sensitive-report"
            return reply(progress="api_key=private-result", evidence="read", next="retry")
        if "DOGO_INDEPENDENT_REVIEW" in instructions:
            assert self.mode == "forbidden-review"
            return [call("write_file", "forbidden", path="private.txt", content="modified")]
        if self.mode == "invalid":
            self.invalid += 1
            assert self.invalid <= 3
            messages = [call("supervisor_report", f"bad-{self.invalid}", progress="password=private-input" if self.invalid != 1 else "api_key=private-condition",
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
            # 非法汇报不能执行混入的工具，也不能触发交付。仅有首次授权这个控制步骤。
            steps = db.execute("SELECT kind,name,detail,status FROM run_steps WHERE run_id=? AND kind != 'model'",
                               (run,)).fetchall()
            assert steps == [("control", "supervisor_dialogue", "start", "completed")], steps
        for mode in ("sensitive-report", "forbidden-review"):
            scenario.mode = mode
            count = len(scenario.decisions)
            assert turn(send, chat(), "private-test") == "private-complete"
            assert scenario.decisions[count:] == ["first_tools", "finish"]
            if mode == "sensitive-report":
                records = scenario.dialogue[-1]["task_context"]["history"]
                assert any(e["kind"] == "failure" and e["source"] == "report_unavailable" for e in records)
                assert "private-result" not in body_text(records)
        assert (project / "private.txt").read_text() == "private-result"
        scenario.mode = "malformed"
        assert turn(send, chat(), "private-test") == "private-complete"
        assert scenario.decisions[-1] == "finish"
        scenario.mode = "steer"
        scenario.dialogue.clear()
        c = chat()
        run = send(c + "/turns", "POST", dict(message="private-task"))["run_id"]
        assert scenario.entered.wait(8)
        try:
            send(c + f"/turns/{run}/steer", "POST", dict(message="private-update"))
        finally:
            scenario.release.set()
        wait_for(send, c, lambda p: not p["turns"])
        assert history(send, c)[-1:] == [("assistant", "latest")], (scenario.errors, history(send, c), send(c + "/runs"))
        assert scenario.phases == ["start", "steer", "delivery"], scenario.phases
        for decision in scenario.dialogue[1:]:
            context = decision["task_context"]
            assert context["goal"] == "private-task" and context["supplements"] == ["private-update"]
            assert context["revision"] == 1 and "stale-direction" not in body_text(context)
            assert any(item["kind"] == "steer" and item["revision"] == 1 for item in context["history"])
        scenario.mode = "pause"
        scenario.dialogue.clear()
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
        assert scenario.phases == ["start", "resume", "delivery"], scenario.phases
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


class Delivery(TaskScenario):
    def __init__(self):
        super().__init__()
        self.begin("")

    def begin(self, case):
        self.dialogue.clear()
        self.case = case
        self.round = 0
        self.checks = 0
        self.wakes = []

    def respond_run(self, body):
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
            wake = self.decision_data(body)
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
            names = {tool["name"] for tool in body["tools"]}
            if self.round == 1:
                assert "recall_history" not in names
                return [call("read_file", "seed", path="seed.txt")]
            assert "recall_history" in names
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
                assert scenario.phases == ["start"], (case, scenario.phases)
                assert result["status"] == "paused", (case, result)
                assert events[-1]["action"] == "pause"
                if case in ("pause", "recall"):
                    assert scenario.round == (10 if case == "recall" else 9) and events[-1]["event"] == "decision"
                    # 首次回读与初始化的文件读取是两种工具，切换时按预约额外唤醒一次。
                    warmup = [0, 0] if case == "recall" else [0]
                    assert [w["repeat"] for w in scenario.wakes] == warmup + [1,2,4,8]
                    if case == "recall":
                        assert causes[:2] == ["first_tools", "tools_changed"]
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
                start = int(case == "recall")
                if start:
                    assert scenario.wakes[0]["tools"][-1]["tool"] == "read_file"
                assert all(w["tools"][-1]["tool"] == tool for w in scenario.wakes[start:])
                assert sum(s["name"] == tool for s in result["steps"]) == scenario.round - start
                continue
            assert result["status"] == "succeeded", (case, result)
            assert scenario.phases == ["start", "delivery"], (case, scenario.phases)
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


class PagedReview(TaskScenario):
    """单槽运行，复盘第二页可以阻塞，验证下一条前台请求能抢占整个复盘。"""
    def __init__(self, interrupt):
        super().__init__({"other-task": "other-answer", "urgent": "ready"})
        self.interrupt = interrupt
        self.entered = threading.Event()
        self.release = threading.Event()
        self.final = None

    def review_page(self, data):
        index = len(self.review_pages)
        assert data["page"]["page"] == index and data["page"]["pages"] > 1
        assert data["prior"] == ("" if index == 1 else f"through {index - 1}")
        assert "other-task" not in body_text(data) and "fixture-sensitive" not in body_text(data)
        if self.interrupt and index == 2:
            self.entered.set()
            assert self.release.wait(10)
        return dict(output=reply(summary=f"through {index}"), usage=dict(total_tokens=100 + index))

    def respond_run(self, body):
        prompt, last = body["instructions"], body["input"][-1]
        if "DOGO_SUPERVISOR_REFLECTION" in prompt:
            assert not self.interrupt and not body.get("tools")
            self.final = json.loads(last["content"])
            assert "fixture-sensitive" not in body_text(body) and "other-task" not in body_text(body)
            return dict(output=reply(candidate=None), usage=dict(total_tokens=777))
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            cause = json.loads(last["content"])["cause"]
            assert cause in ("first_tools", "finish") and not body.get("tools")
            return reply(action="accept" if cause == "finish" else "continue", reason="normal")
        if last.get("role") == "user":
            assert last["content"] == "long-task"
            return [call("read_file", "large", path="large.txt"), call("read_file", "filtered", path="filtered.txt")]
        assert last["call_id"] == "filtered" and "fixture-sensitive" in last["output"]
        return say("read complete")


def paged_review(binary, root, server):
    project = root / "files"
    project.mkdir(parents=True)
    text = "开头" + "一二三四五六七八九十" * 1500 + "最后一页的证据"
    (project / "large.txt").write_text(text)
    (project / "filtered.txt").write_text("Authorization: Bearer fixture-sensitive")
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True) as (_, send):
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True))
        pid = send("projects", "POST", dict(name="review", workspace_root=str(project)))["id"]
        for interrupt in (False, True):
            scenario = server.scenario = PagedReview(interrupt)
            chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
            assert turn(send, chat, "other-task") == "other-answer"
            assert turn(send, chat, "long-task") == "read complete", scenario.errors
            before = send(chat + "/messages?timeline=true")["messages"][-2]
            run = before["trace_id"]
            assert before["review"]["count"] == 6 and before["review"]["tokens"] > 0, before
            if interrupt:
                try:
                    assert scenario.entered.wait(8), scenario.errors
                    assert turn(send, chat, "urgent") == "ready"
                finally:
                    scenario.release.set()
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline and not scenario.errors:
                steps = next(r for r in send(chat + "/runs")["runs"] if r["id"] == run)["steps"]
                reviews = [s for s in steps if s["name"] == "supervisor_reflection"]
                if reviews and reviews[0]["status"] in ("completed", "interrupted", "failed"):
                    break
                time.sleep(.025)
            else:
                raise AssertionError(("复盘未完成", scenario.errors))
            assert not scenario.errors, scenario.errors
            page_steps = [s for s in steps if s["name"] == "supervisor_review_page"]
            after = send(chat + "/messages?timeline=true")["messages"]
            assert next(m["review"] for m in after if m.get("trace_id") == run) == before["review"]
            assert len(page_steps) == len(scenario.review_pages)
            final, = reviews
            if interrupt:
                assert final["status"] == "interrupted" and scenario.final is None
                assert [s["status"] for s in page_steps] == ["completed", "interrupted"]
                assert page_steps[0]["usage"]["tokens"] == 101 and page_steps[1]["usage"] is None
                assert not list((root / "supervisor/candidates").glob("*.md"))
                continue
            pages = [p["page"] for p in scenario.review_pages]
            assert len(pages) == pages[0]["pages"] and all(p["run_id"] == run for p in pages)
            fragments = [item["fragment"] for page in pages for item in page["records"] if "fragment" in item]
            assert text in "".join(fragments)
            assert pages[-1]["records"][-1]["content"] == "read complete"
            assert scenario.final["trajectory"] == {"pages":len(pages), "summary":f"through {len(pages)}"}
            assert all(s["status"] == "completed" for s in page_steps)
            assert [s["usage"]["tokens"] for s in page_steps] == list(range(101, 101 + len(pages)))
            assert final["status"] == "completed" and final["usage"]["tokens"] == 777
    print("PASS 分段复盘完整读取长回执、独立计量、执行范围与敏感内容隔离和前台抢占")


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
                paged_review(Path(sys.argv[1]).resolve(), root / "paged", server)
            finally:
                server.shutdown()
