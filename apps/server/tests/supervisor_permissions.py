"""隔离测试主任务权限、临时执行与调度终止。只用本地模拟端点。"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import json
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import Model, TaskScenario, backend, call, history, say, turn, wait_for


def reply(**fields):
    return say(json.dumps(fields))


class Management(TaskScenario):
    def __init__(self):
        super().__init__()
        self.wakes = []
        self.workers = 0
        self.case = ""
        self.waiting = threading.Event()
        self.release = threading.Event()

    def respond_run(self, body):
        instructions = body.get("instructions", "")
        tools = {tool["name"] for tool in body.get("tools", [])}
        items = body["input"]
        last = items[-1]
        raw = json.dumps(body)
        if "DOGO_SUPERVISOR_DECISION" in instructions:
            wake = self.decision_data(body, "secret-")
            self.wakes.append(wake)
            assert body["model"] == "lead"
            if self.case.startswith("finish-") and wake["cause"] == "first_tools":
                return reply(action="continue", reason="await delivery")
            if wake["cause"] == "finish" and (not self.case.startswith("finish-") or wake["previous_decision"] == "work"):
                return reply(action="accept", reason="done")
            if self.case == "bad-model":
                return reply(action="limit", mode="read_only", reason="invalid",
                             resources={"model":"unknown-model"})
            if self.case == "tighten":
                return reply(action="limit", mode="read_only", reason="preserve")
            if self.case == "resume-limit":
                return reply(action="limit", mode="workspace", reason="scope", message="check-scope",
                             groups={"tools":{"replace":["read_file", "write_file"]}})
            if self.case == "inherit":
                assert wake["limit"] == wake["effective_mode"] == "read_only"
                assert wake["batch"] == 1 and wake["previous_decision"] == ""
                return reply(action="continue", reason="checked")
            if self.case == "limit":
                assert wake["user_ceiling"] == "workspace"
                if wake["batch"] == 1:
                    assert wake["effective_mode"] == "workspace"
                    return reply(action="limit", mode="read_only", reason="inspect", wake={"steps":1})
                assert wake["limit"] == wake["effective_mode"] == "read_only"
                return reply(action="restore", reason="ready")
            if self.case == "stop":
                return reply(action="stop", reason="end")
            if wake["cause"] == "assignment_report":
                assert wake["report"]["progress"] == "worker-finished", wake
                assert wake["tools"][-1]["tool"] == "write_file"
                assert wake["tools"][-1]["status"] == ("not_executed" if self.case == "revoke" else "completed")
                if self.case == "finish-invalid":
                    return say("malformed")
                if self.case == "finish-verify":
                    return reply(action="verify", message="verify", reason="must return to main")
                if self.case == "finish-repeat":
                    return reply(action="assign", mode="workspace", message="repeat", reason="blocked", batches=1)
                return reply(action="continue", reason="ok")
            if self.case == "long":
                assert "second" in [choice["model"] for choice in wake["resources"]["choices"]]
                return reply(action="assign", message="perform check", reason="work", mode="workspace",
                             batches=10, resources={"model":"second"})
            mode = {"invalid": "full", "revoke": "manual", "readonly": "read_only"}.get(self.case, "workspace")
            return reply(action="assign", message="perform check", reason="work", mode=mode, batches=1)
        if "DOGO_TEMPORARY_EXECUTOR" in instructions:
            self.workers += 1
            assert "$qa secret-goal" in raw and "secret-main" not in raw and "secret-result" not in raw
            assert "secret-rules" in instructions and "secret-skill-body" in instructions
            assert not tools.intersection({"start_service","supervisor_report","computer_call","computer_click"})
            if self.case == "over-budget":
                if self.workers == 1:
                    return [call("read_file", "budget-read", path="probe-1")]
                assert not tools
                return [call("write_file", "too-late", path="over-budget.txt", content="forbidden")]
            if self.case == "long":
                assert body["model"] == "second"
                if self.workers <= 9:
                    assert "read_file" in tools
                    return [call("read_file", f"probe-{self.workers}", path=f"probe-{self.workers}")]
            if last["type"] == "function_call_output" and last["call_id"] == "secret-worker":
                assert not tools
                if self.case in ("pause", "steer"):
                    self.waiting.set()
                    assert self.release.wait(10)
                return reply(progress="worker-finished", evidence="step", next="report")
            if self.case == "readonly":
                assert "write_file" not in tools and "run_command" not in tools
            else:
                assert "write_file" in tools
            return [call("write_file","secret-worker",path=self.case + ".txt",content="secret-change")]
        assert "secret-worker" not in raw and "secret-change" not in raw
        if self.case == "over-budget" and self.workers:
            assert "临时执行未返回可靠报告" in instructions
        if self.case in ("pause", "steer") and self.workers:
            assert "临时执行可能已经产生更改" in instructions, instructions
            return say("checked without repeating")
        if last.get("role") == "user":
            if self.case == "inherit":
                assert "write_file" not in tools and "run_command" not in tools
            elif self.case == "new":
                assert "write_file" in tools
            return [call("read_file", "secret-main", path="main.txt")]
        if self.case.startswith("finish-") and "worker-finished" not in raw:
            return say("obsolete draft")
        if self.case == "resume-limit":
            if not self.waiting.is_set():
                assert "write_file" in tools
                self.waiting.set()
                assert self.release.wait(10)
                return say("obsolete")
            self.resumed = (instructions, tools)
            return say("complete")
        if self.case == "limit" and last["call_id"] == "secret-main":
            assert "write_file" not in tools and "run_command" not in tools and "computer_click" not in tools
            return [call("read_file", "second-read", path="main.txt")]
        if self.case in ("limit", "bad-model"):
            assert "write_file" in tools and "run_command" in tools
            assert body["model"] == "lead"
        if self.case in ("assign", "revoke", "long"):
            assert "worker-finished" in raw
        if self.case == "long":
            assert body["model"] == "lead", "独立选模不能覆盖主执行模型"
        if self.case in ("invalid", "revoke"):
            assert "write_file" not in tools
        assert self.case != "stop"
        return say("complete")


def check(binary, root, server, scenario):
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nChecks")
    project = root / "project"
    project.mkdir()
    (project / "main.txt").write_text("secret-result")
    for n in range(1, 10):
        (project / f"probe-{n}").write_text(str(n))
    skill = project / ".agents/skills/qa"
    skill.mkdir(parents=True)
    (skill / "SKILL.md").write_text("---\nname: qa\ndescription: test\n---\nsecret-skill-body\n")
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True) as (_, send):
        agent = send("agents")["default_agent_id"]
        tools = f"agents/{agent}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True, write_file=True, run_command=True))
        profile = send(f"agents/{agent}")
        send(f"agents/{agent}", "PUT", dict(profile, instructions="secret-rules"))
        pid = send("projects", "POST", dict(name="example", workspace_root=str(project)))["id"]

        def chat(case):
            scenario.case = case
            scenario.dialogue.clear()
            scenario.wakes.clear()
            scenario.workers = 0
            return "conversations/" + str(send("conversations","POST",dict(project_id=pid))["id"])

        for case in ("limit", "invalid", "readonly", "bad-model", "over-budget", "assign", "long"):
            c = chat(case)
            mode = "read_only" if case == "invalid" else "workspace"
            assert turn(send, c, "$qa secret-goal", permission_mode=mode) == "complete", scenario.errors
            assert not scenario.errors, scenario.errors
            assert scenario.phases == ["start", "delivery"], (case, scenario.phases)
            assert history(send, c) == [("user","$qa secret-goal"),("assistant","complete")]
            assert scenario.workers == {"assign":2,"readonly":1,"over-budget":2,"long":11}.get(case,0)
            assert len(scenario.wakes) == (3 if case in ("limit","assign","long") else 2)
            if case == "limit":
                restored = send(c + "/messages")["latest_task"]
                assert restored["limit"] is None and not restored.get("supervisor_reason")
            assert (project / (case + ".txt")).exists() == (case in ("assign","long"))
        assert (project / "assign.txt").read_text() == "secret-change"
        with sqlite3.connect(root / "state.db") as db:
            decisions = [json.loads(row[0]) for row in db.execute(
                "SELECT event FROM supervisor_events WHERE run_id=(SELECT max(id) FROM runs) "
                "AND json_extract(event,'$.event')='decision' ORDER BY id")]
        assert [d["observation"]["resources"]["model"] for d in decisions] == ["lead", "lead", "lead"]
        assert decisions[0]["assignment_model"] == "second"
        for d in decisions:
            view = d["observation"]
            assert len(view["tools"]) <= 1 and not {"choices", "independent_choices"}.intersection(view["resources"])
            assert "materials" not in view and "report" not in view

        c = chat("revoke")
        run = send(c+"/turns","POST",dict(message="$qa secret-goal", permission_mode="full"))["run_id"]
        state = wait_for(send,c,lambda p: p["turns"] and p["turns"][0].get("command",{}).get("pending"))
        card = state["turns"][0]["command"]
        assert card["tool"] == "write_file" and state["turns"][0]["permission_mode"] == "full"
        assert card["origin"] == "assignment" and card["worker_step"] > 0 and card["effective_mode"] == "manual"
        path = c + f"/turns/{run}"
        send(path + "/permission", "POST", dict(mode="read_only"))
        send(path + "/commands/" + str(card["id"]), "POST", dict(allow=True,scope="once"))
        wait_for(send,c,lambda p: not p["turns"])
        assert not scenario.errors and scenario.workers == 2 and len(scenario.wakes) == 3, scenario.errors
        assert not (project / "revoke.txt").exists()
        with sqlite3.connect(root / "state.db") as db:
            assert db.execute("select status from run_steps where name='write_file' and run_id=?", (run,)).fetchall() == [("not_executed",)]
        for options, expected in [({}, "read_only"), ({"permission_mode": "full"}, "workspace")]:
            scenario.waiting.clear()
            scenario.release.clear()
            scenario.resumed = None
            c = chat("resume-limit")
            run = send(c+"/turns", "POST", dict(message="$qa secret-goal", permission_mode="full"))["run_id"]
            try:
                assert scenario.waiting.wait(8), scenario.errors
                send(c + f"/turns/{run}/permission", "POST", dict(mode="read_only"))
                send(c + f"/runs/{run}/pause", "POST")
            finally:
                scenario.release.set()
            wait_for(send, c, lambda p: not p["turns"])
            send(c + f"/runs/{run}/resume", "POST", options)
            wait_for(send, c, lambda p: not p["turns"])
            assert not scenario.errors and scenario.resumed, scenario.errors
            assert scenario.phases == ["start", "resume", "delivery"], scenario.phases
            instructions, tools = scenario.resumed
            assert "read_file" in tools and ("write_file" in tools) == (expected == "workspace")
            assert "run_command" not in tools
            assert send(c + "/messages")["latest_task"]["effective_mode"] == expected
            assert scenario.wakes[-1]["effective_mode"] == expected
            assert "check-scope" in instructions and f"本批执行权限为 {expected}" in instructions, instructions[-160:]
        for case in ("steer", "pause"):
            scenario.waiting.clear()
            scenario.release.clear()
            c = chat(case)
            run = send(c+"/turns", "POST", dict(message="$qa secret-goal", permission_mode="workspace"))["run_id"]
            try:
                assert scenario.waiting.wait(8), scenario.errors
                assert (project / (case + ".txt")).read_text() == "secret-change"
                if case == "steer":
                    send(c + f"/turns/{run}/steer","POST",dict(message="updated"))
                else:
                    send(c + f"/runs/{run}/pause","POST")
            finally:
                scenario.release.set()
            wait_for(send,c,lambda p: not p["turns"])
            if case == "pause":
                assert send(c+"/runs")["runs"][0]["status"] == "paused"
                send(c + f"/runs/{run}/resume","POST")
                wait_for(send,c,lambda p: not p["turns"])
            assert not scenario.errors, scenario.errors
            assert history(send,c)[-1] == ("assistant","checked without repeating")
            assert scenario.phases == ["start", "resume" if case == "pause" else "steer", "delivery"], scenario.phases
            assert scenario.workers == 2
            steps = send(c+"/runs")["runs"][0]["steps"]
            assert sum(step["name"] == "write_file" for step in steps) == 1, steps
        policy.write_text("---\nreflection: false\n---\nDelivery checks")
        for case in ("finish-invalid","finish-repeat","finish-verify"):
            c = chat(case)
            assert turn(send,c,"$qa secret-goal",permission_mode="workspace") == "complete"
            assert scenario.workers == 2 and not scenario.errors, (scenario.errors,scenario.wakes)
            assert (project / (case + ".txt")).read_text() == "secret-change"
            assert [w["cause"] for w in scenario.wakes] == ["first_tools","finish","assignment_report","finish"]
        policy.write_text("---\nreflection: false\n---\nStop")
        c = chat("stop")
        send(c+"/turns","POST",dict(message="$qa secret-goal", permission_mode="workspace"))
        wait_for(send,c,lambda p: not p["turns"])
        assert send(c+"/runs")["runs"][0]["status"] == "cancelled"
        assert scenario.phases == ["start"]
        c = chat("tighten")
        assert turn(send, c, "$qa secret-goal", permission_mode="workspace") == "complete"
        initial = send(c+"/messages")["latest_task"]
        assert initial["limit"] == "read_only" and initial["supervisor_reason"] == "preserve"
        policy.write_text("---\nenabled: false\n---\nOff for new tasks")
        scenario.case = "inherit"
        assert turn(send, c, "continued", permission_mode="workspace", task_id=initial["id"],
                    previous_run=initial["run"]) == "complete"
        inherited = send(c+"/messages")["latest_task"]
        assert inherited["supervisor_enabled"] and inherited["policy_version"] == initial["policy_version"]
        assert inherited["limit"] == "read_only" and len(scenario.wakes) == 4
        assert inherited["supervisor_reason"] == "preserve"
        # 明确续办可以看到上轮限权决策，当前轮的工具批次和检查仍须重新计算。
        for snapshot in (scenario.dialogue[2], scenario.wakes[2]):
            context = snapshot["task_context"]
            assert context["goal"] == "$qa secret-goal\ncontinued" and context["round"] == 2
            assert any(event["kind"] == "decision" and event["round"] == 1 and
                       event.get("reason") == "preserve" for event in context["history"]), context
        scenario.case = "new"
        assert turn(send,c,"fresh",permission_mode="workspace") == "complete"
        assert not send(c+"/messages")["latest_task"]["supervisor_enabled"]
        assert scenario.phases == ["start", "delivery", "start", "delivery"]
        assert len(scenario.wakes) == 4
        assert not scenario.errors, scenario.errors
    print("PASS 调度收权与恢复、模型切换、十批分工、预算和越权拦截、在线隔离、审批期间降权、中断恢复、交付核对及终止")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-limits-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            server.scenario = Management()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                check(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), server, server.scenario)
            finally:
                server.shutdown()
