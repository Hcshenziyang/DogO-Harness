"""隔离的端到端交接。在线判断只能读索引，任务对话与执行者按各自的授权读取正文。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import Model, TaskScenario, backend, call, history, say, turn, wait_for
from supervisor_flow import body_text, reply


class Scenario(TaskScenario):
    def __init__(self, case):
        super().__init__()
        self.case = case
        self.wakes = []
        self.main = 0
        self.workers = 0

    def decision(self, body):
        assert "private-" not in body_text(body) and not body["tools"], body
        data = json.loads(body["input"][0]["content"])
        cause = data["cause"]
        self.wakes.append(cause)
        meter = data["resources"]["meter"]
        assert meter["requests"] > 0 and meter["tokens"] > 0 and meter["usd"] is None
        if cause == "finish":
            return reply(action="accept", reason="done")
        if self.case == "mixed":
            return reply(action="replace", reason="invalid", message="discard") + [call("read_file", "invalid")]
        if self.case == "stale":
            return reply(action="replace", reason="isolate", message="check",
                         materials=[data["materials"][0]["id"]], wake=dict(event="finish"))
        if self.case == "bad":
            return reply(action="replace", message="discard", reason="bad-ref", materials=[999999],
                         groups=dict(tools=dict(replace=[])), resources=dict(effort="high"))
        if self.case == "worker-budget":
            if cause == "first_tools":
                return reply(action="assign", mode="read_only", message="verify", reason="test",
                             batches=4, resources=dict(targets=dict(tokens=1)))
            assert cause == "assignment_report" and data["report"]["blocked"]
            assert data["resources"]["available_slots"] == 1
            return reply(action="continue", reason="no more work", resources=dict(targets={}))
        if self.case == "budget":
            if cause == "first_tools":
                return reply(action="continue", reason="limit", resources=dict(targets=dict(tokens=1)))
            assert cause == "budget" and data["resources"]["remaining"]["tokens"] == 0
            return reply(action="continue", reason="within")
        if self.case == "stage":
            if cause == "first_tools":
                return reply(action="verify", message="test first stage", reason="phase")
            assert cause == "stage_report" and data["verification"] is None
            assert data["stage"]["status"] == "passed" and data["stage"]["evidence_batches"] == [1]
            return reply(action="continue", reason="checked")
        if cause == "first_tools":
            assert all(x["source"] == "read_file" for x in data["materials"])
            assert len(data["materials"]) == 2
            self.chosen, self.withheld = [x["id"] for x in data["materials"]]
            return reply(action="ask", message="collect observations", reason="prepare", include_history=True)
        if cause == "requested_report":
            items = data["report"]["entries"]
            assert [e["kind"] for e in items] == ["observation", "hypothesis"]
            assert self.prior in [x["id"] for x in data["materials"]]
            if self.case == "branch":
                return reply(action="review", message="check independently", batches=2, reason="audit",
                             materials=[self.chosen, self.prior])
            return reply(action="replace", reason="new context", message="new check",
                         materials=[self.chosen], wake=dict(steps=1))
        if self.case == "resume" and cause == "scheduled_steps":
            return reply(action="pause", reason="restart")
        if cause == "review_report":
            return reply(action="continue", reason="reviewed")
        if cause == "failures":
            return reply(action="redirect", reason="more", message="another record", materials=[self.withheld])
        raise AssertionError(self.wakes)

    def respond_run(self, body):
        instructions = body.get("instructions", "")
        items = body["input"]
        raw = body_text(items)
        tools = {d["name"] for d in body["tools"]}
        if "DOGO_SUPERVISOR_DECISION" in instructions:
            return self.decision(body)
        if "DOGO_EXECUTOR_VERIFICATION" in instructions:
            check = json.loads(items[0]["content"])
            assert not tools and "private-target" in raw and "private-first" in raw
            assert check["stage"] == "test first stage" and self.case == "stage"
            return reply(status="passed", evidence_batches=[1])
        if "DOGO_EXECUTOR_REPORT" in instructions:
            data = json.loads(items[0]["content"])
            records = data["records"]
            self.prior = next(r["id"] for r in records if r["excerpt"] == "private-earlier")
            return reply(progress="复现成功", evidence="读到两次记录", next="独立核对",
                         entries=[dict(kind="observation", note="首次失败", records=[self.chosen, self.prior]),
                                  dict(kind="hypothesis", note="缓存待查", records=[self.withheld])])
        if "DOGO_INDEPENDENT_REVIEW" in instructions:
            self.workers += 1
            assert "private-target" in raw and "private-first" in raw and "private-earlier" in raw
            assert "private-guess" not in raw and "private-arg" not in raw and "private-call" not in raw
            return reply(progress="独立复现", evidence="只读核对", next="回主线")
        if items[-1].get("content") == "private-earlier":
            return say("private-past")
        self.main += 1
        if self.main == 1:
            assert "private-target" in raw and "private-earlier" not in raw and "private-past" not in raw
            return [call("read_file", "private-call", path="private-arg"),
                    call("read_file", "private-call-2", path="private-other")]
        if self.case == "branch":
            assert "独立复现" in raw
        elif self.case == "stale":
            note = next(m["content"] for m in items if "交接记录仅作证据" in m.get("content", ""))
            if self.main == 2:
                assert '"stale":false' in note, note
                return [call("write_file", "make-change", path="changed.txt", content="update")]
            assert self.main == 3 and '"stale":true' in note and '"tool":"write_file"' in note
        elif self.case in ("mixed", "bad"):
            assert "read_file" in tools and "private-guess" in raw and "discard" not in instructions
        elif self.case == "budget" and self.main <= 3:
            return [call("read_file", "check-" + str(self.main), path="more-" + str(self.main))]
        elif self.case in ("resume", "replace"):
            if self.case == "resume":
                assert "private-target" in raw and "private-earlier" not in raw and "private-guess" not in raw
                assert "private-first" in raw and (self.main == 4 or "private-tail" not in raw)
                if self.main == 2:
                    return [call("read_file", "after-replacement", path="more-2")]
                if self.main == 3:
                    props = next(t for t in body["tools"] if t["name"]=="recall_history")["parameters"]["properties"]
                    assert "handoff" in props["scope"]["enum"]
                    return [call("recall_history", "get-authorized", record=self.chosen, scope="handoff", offset=2200)]
                assert self.main == 4 and "private-tail" in items[-1]["output"]
                return say("complete")
            assert "private-target" in raw and "private-earlier" not in raw and "private-past" not in raw
            assert "private-call" not in raw and "private-arg" not in raw and "last_step" in raw
            if self.main == 2:
                assert "new check" in instructions and "private-first" in raw and "private-guess" not in raw
                return [call("recall_history", "recall", record=self.withheld)]
            assert self.main == 3 and "another record" in instructions and "private-guess" in raw
            assert "private-first" not in raw and "没有可见的原文" in items[-1]["output"]
        assert self.main <= 4
        return say("complete")


def check(binary, root, server):
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nHandoff")
    project = root / "project"
    project.mkdir()
    for name, body in [("private-arg", "private-first" + ("x" * 2400) + "private-tail"), ("private-other", "private-guess"),
                       ("more-2", "two"), ("more-3", "three")]:
        (project / name).write_text(body)
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True) as (_, send):
        path = f"agents/{send('agents')['default_agent_id']}/tools"
        send(path, "PUT", dict(send(path), read_file=True, write_file=True))
        pid = send("projects", "POST", dict(name="project", workspace_root=str(project)))["id"]
        for case, expected in [
            ("replace", ["first_tools", "requested_report", "failures", "finish"]),
            ("resume", ["first_tools", "requested_report", "scheduled_steps", "finish"]),
            ("branch", ["first_tools", "requested_report", "review_report", "finish"]),
            ("bad", ["first_tools", "finish"]),
            ("mixed", ["first_tools", "finish"]),
            ("stale", ["first_tools", "finish"]),
            ("stage", ["first_tools", "stage_report", "finish"]),
            ("budget", ["first_tools", "budget", "finish"]),
            ("worker-budget", ["first_tools", "assignment_report", "finish"]),
        ]:
            scenario = server.scenario = Scenario(case)
            chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
            try:
                assert turn(send, chat, "private-earlier") == "private-past"
                if case == "resume":
                    run = send(chat + "/turns", "POST", dict(message="private-target", permission_mode="workspace"))["run_id"]
                    wait_for(send, chat, lambda p: not p["turns"])
                    result = next(r for r in send(chat + "/runs")["runs"] if r["id"] == run)
                    assert result["status"] == "paused", (result["status"], result.get("error"), scenario.wakes, scenario.main)
                    send(chat + f"/runs/{run}/resume", "POST")
                    wait_for(send, chat, lambda p: not p["turns"])
                else:
                    assert turn(send, chat, "private-target", permission_mode="workspace") == "complete"
            finally:
                assert not scenario.errors, (case, scenario.errors, scenario.wakes)
            assert scenario.wakes == expected, (case, scenario.wakes)
            assert scenario.phases == ["start", "delivery", "start"] + (["resume"] if case == "resume" else []) + ["delivery"]
            assert scenario.workers == int(case == "branch")
            assert history(send, chat)[-2:] == [("user", "private-target"), ("assistant", "complete")]
            with sqlite3.connect(root / "state.db") as db:
                state = db.execute("SELECT state FROM supervisor_states ORDER BY run_id DESC LIMIT 1").fetchone()[0]
                assert "private-" not in state
                assert json.loads(state)["state"]["handoff"]["generation"] == int(case in ("replace", "resume", "stale"))
            print("PASS", case)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-handoff-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                check(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), server)
            finally:
                server.shutdown()
