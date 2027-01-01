"""在隔离数据库下用真实管道验证用户对话、分派和私有上下文。模型只访问本地测试端点。"""
from collections import Counter
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time
from unittest.mock import patch

from autonomous_resources import FRAME
from live_branch_query import git_state, occupied_workspace
from minimal_acceptance import Model, backend, call, control, coordinator_data, history, say, turn, wait_for


def response(**fields):
    return say(json.dumps(fields))


SAMPLE_JSON = '{"action":"execute","message":"sample text only"}'


class Coordinator:
    def __init__(self):
        self.errors = []
        self.dialogues = []
        self.lanes = []
        self.calls = []
        self.blocked = threading.Event()
        self.release = threading.Event()
        self.steered = threading.Event()
        self.invalid = Counter()
        self.retry_delivery = False
        self.rework_failed = False

    def respond(self, body):
        prompt = body["instructions"]
        model = body["model"]
        items = body["input"]
        raw = json.dumps(items)
        if "DOGO_TASK_COORDINATOR" in prompt:
            assert "hidden-receipt" not in raw and "worker-draft" not in raw
            data = coordinator_data(body)
            goal, phase = data["task_context"]["goal"], data["phase"]
            self.dialogues.append((phase, model))
            if phase == "start":
                assert "work-plan-private" not in json.dumps(items[:-1])
            if phase == "steer":
                assert data["task_context"]["supplements"] == ["stop before writing"]
                self.steered.set()
                return say("no write sent")
            assert phase in {"start", "report", "delivery", "resume"}, data
            if goal == "clarify applicability":
                if phase == "start":
                    return control("execute_agent", message="check current version")
                if data["result"] == "version 82":
                    assert not data.get("earlier_findings")
                    return control("execute_agent", message="check applicability only")
                assert data["result"] == "scope unknown"
                assert data["earlier_findings"] == [dict(generation=0, finding="version 82", truncated=False)]
                return say("82 if applicable")
            if goal == "slow direct answer":
                assert phase == "start"
                time.sleep(66)
                return say("delayed answer")
            if goal == "just talk":
                assert phase == "start" and model == "second"
                return say("user-visible context")
            if goal == "show a JSON example":
                assert phase == "start"
                return say(SAMPLE_JSON)
            if goal == "run requested job":
                assert "user-visible context" in raw
                if phase == "start":
                    assert model == "second" and data["initial_model"] == "second"
                    return control("execute_agent", message="work-plan-private", supervision="supervised", resources={"model": "lead"})
                assert phase == "delivery" and model == "second"
                assert data["result"] == "result-for-coordinator"
                return say("published outcome")
            if goal == "follow up":
                assert "published outcome" in raw and "result-for-coordinator" not in raw
                return say("still here")
            if goal in ("first picture", "compare both"):
                assert "base64," not in raw and data["image_count"] == 1
                assert data["available_history_images"] == int(goal == "compare both")
                if phase == "start":
                    return control("execute_agent", message="compare authorized pictures")
                assert phase == "delivery" and data["result"] == "pictures inspected"
                return say("picture answer")
            if goal == "split":
                if phase == "start":
                    assert model == "lead"
                    jobs = [dict(id=k, message=k, mode="read_only", model=m, batches=1)
                            for k, m in [("left", "lead"), ("right", "second")]]
                    return control("parallel_agents", jobs=jobs, parallelism=2)
                assert phase == "report" and model == "lead"
                assert data["report"]["progress"] == "left=done right=done"
                assert [(d["id"], d["report"]["evidence"]) for d in data["reports"]] == [
                    ("left", "left-checked"), ("right", "right-checked")]
                return say("combined")
            if goal == "check only":
                if phase == "start":
                    return control("review_agent", message="independent", batches=1)
                assert phase == "report" and data["report"]["progress"] == "checked"
                return say("check returned")
            if goal == "adjust first":
                if phase == "start":
                    return control("adjust_resources", resources={"targets": {"tokens": 12345}},
                                   mode="read_only", reason="limit this inspection")
                assert phase == "report" and data["permission"] == "read_only", data
                assert data["resources"]["targets"]["tokens"] == 12345
                previous, result = items[-3:-1]
                assert previous["name"] == "adjust_resources" and result["type"] == "function_call_output"
                assert previous["call_id"] == result["call_id"] and result["output"]
                return say("Budget and permissions updated.")
            if goal == "correct unknown":
                self.invalid[goal] += 1
                assert phase == "start"
                if self.invalid[goal] == 1:
                    return [call("write_file", "forged", path="unexpected", content="bad")]
                assert "上次请求了未声明的工具" in prompt and "unexpected" not in raw
                return say("no action taken")
            if goal in ("fix arguments", "bad plan", "bad tool", "multiple controls", "missing id"):
                assert phase == "start" or (goal == "fix arguments" and phase == "delivery")
                if phase == "delivery":
                    assert data["result"] == "inspected"
                    return say("The requested inspection is complete.")
                self.invalid[goal] += 1
                if items[-1]["type"] == "function_call_output":
                    assert self.invalid[goal] == 2 and goal in ("fix arguments", "bad plan")
                    attempted, receipt = items[-2:]
                    assert attempted["type"] == "function_call"
                    assert receipt["call_id"] == attempted["call_id"]
                    error = json.loads(receipt["output"])
                    assert error["status"] == "failed" and error["error"] and error["executed"] is False, receipt
                    if goal == "fix arguments":
                        assert attempted["name"] == "execute_agent"
                        return control("execute_agent", message="inspect corrected request")
                if goal == "fix arguments":
                    invalid = call("execute_agent", "malformed")
                    invalid["arguments"] = '{"message":'
                    return [invalid]
                if goal == "bad plan":
                    return control("parallel_agents", parallelism=2,
                                   jobs=[dict(id=k, message=k, mode="read_only", model=m, batches=1)
                                         for k, m in [("valid", "lead"), ("invalid", "unlisted")]])
                if goal == "multiple controls":
                    return [call("execute_agent", "first", message="unexpected"),
                            call("execute_agent", "second", message="unexpected")]
                if goal == "missing id":
                    return [call("execute_agent", "", message="unexpected")]
                return [call("write_file", "forged", path="unexpected", content="bad")]
            if goal == "hold":
                assert phase == "start"
                return control("execute_agent", message="wait for result")
            if goal == "deliver again":
                if phase == "start":
                    return control("execute_agent", message="original assignment")
                assert phase == "delivery" and data["result"] == "only one execution"
                if not self.retry_delivery:
                    self.retry_delivery = True
                    return [call("write_file", "wrong-delivery", path="unexpected", content="bad")]
                return say("delivered on retry")
            if goal == "revision":
                if phase == "start":
                    return control("execute_agent", message="first assignment")
                if phase == "delivery":
                    if data["result"] == "old result":
                        return control("review_agent", message="review in between", batches=1)
                    assert data["result"] == "verified correction"
                    return say("new delivery")
                assert phase in ("report", "resume")
                if phase == "resume":
                    assert self.rework_failed and not data["result"]
                return control("execute_agent", message="new assignment")
            if goal == "pause":
                if phase == "start":
                    return control("pause_task", message="waiting for permission")
                assert phase == "resume"
                return say("completed after resume")
            raise AssertionError(("unexpected control", goal, phase))
        if "DOGO_TEMPORARY_EXECUTOR" in prompt or "DOGO_INDEPENDENT_REVIEW" in prompt:
            task = json.loads(items[0]["content"])
            assert "user-visible context" not in raw
            self.lanes.append((task["check"].splitlines()[0], model))
            return response(progress="checked", evidence={"left":"left-checked","right":"right-checked"}.get(task["check"].splitlines()[0],"confirmed"), next="none")
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            data = json.loads(items[-1]["content"])
            assert "hidden-receipt" not in raw and "worker-draft" not in raw
            assert data.get("assignment") != "inspect corrected request", "successful read woke process supervision"
            assert data["cause"] in ("first_tools", "finish")
            return response(action="continue" if data["cause"] == "first_tools" else "accept", reason="fixture")
        self.calls.append(model)
        if "check current version" in prompt:
            return say("version 82")
        if "check applicability only" in prompt:
            assert "version 82" not in raw
            return say("scope unknown")
        assert "user-visible context" not in raw and "just talk" not in raw
        if "inspect corrected request" in prompt:
            if items[-1]["type"] == "function_call_output":
                assert items[-1]["output"] == "hidden-receipt"
                return say("inspected")
            assert items[-1]["content"] == "fix arguments"
            return [call("read_file", "checked", path="source")]
        if "compare authorized pictures" in prompt:
            assert raw.count("base64,") == (2 if "compare both" in raw else 1)
            assert "picture answer" not in raw
            return say("pictures inspected")
        if items[-1].get("content") == "deliver again":
            return say("only one execution")
        if items[0].get("content") == "revision":
            if "first assignment" in prompt:
                return say("old result")
            assert "old result" not in raw and "new assignment" in prompt
            if not self.rework_failed:
                self.rework_failed = True
                return []
            return say("verified correction")
        if items[-1].get("content") == "hold":
            self.blocked.set()
            assert self.release.wait(10)
            return [call("write_file", "late", path="unexpected", content="too late")]
        assert "work-plan-private" in prompt and model == "lead"
        if items[-1]["type"] == "function_call_output":
            assert "hidden-receipt" in raw
            return say("result-for-coordinator")
        assert items[-1]["content"] == "run requested job"
        return say("worker-draft") + [call("read_file", "inspect", path="source")]


class OccupiedBranch:
    """复现切换被 Git 拒绝、前后状态完全相同的场景，普通失败仍单独走监督流程。"""

    def __init__(self):
        self.errors = []

    def respond(self, body):
        if "DOGO_TASK_COORDINATOR" in body["instructions"]:
            data = coordinator_data(body)
            if data["phase"] == "start":
                return control("execute_agent", message="switch to feat/occupied safely")
            assert data["phase"] == "delivery" and data["result"] == "occupied elsewhere"
            assert "fatal:" not in json.dumps(body)
            return say("Cannot switch. Another worktree uses feat/occupied.")
        assert "run_command" in {tool["name"] for tool in body["tools"]}, body["instructions"]
        last = body["input"][-1]
        if last.get("role") == "user":
            return [call("run_command", "before", command="git status -sb")]
        receipt = json.loads(last["output"])
        if last["call_id"] == "switch":
            assert receipt["status"] == "failed"
            error = json.loads(receipt["error"])
            assert error["exit_code"] == 128 and "feat/occupied" in error["stderr"]
            return [call("run_command", "after", command="git status -sb")]
        assert receipt["success"] and "## main" in receipt["stdout"] and "?? libs/" in receipt["stdout"]
        if last["call_id"] == "before":
            return [call("run_command", "switch", command="git switch feat/occupied")]
        assert last["call_id"] == "after"
        return say("occupied elsewhere")


def check_occupied_branch(send, root, server, tools):
    # 让真实 Git 产生失败回执。临时工作树不继承开发者的索引、钩子或仓库位置。
    root.mkdir()
    git_env = dict(HOME=str(root), PATH=os.defpath, GIT_CONFIG_NOSYSTEM="1")
    with patch.dict(os.environ, git_env, clear=True):
        repo = occupied_workspace(root, "main", "feat/occupied")
        initial = git_state(repo)
    send(tools, "PUT", dict(send(tools), run_command=True, read_file=False, write_file=False))
    pid = send("projects", "POST", dict(name="occupied", workspace_root=str(repo)))["id"]
    chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
    fixture = OccupiedBranch()
    with patch.object(server, "scenario", fixture):
        try:
            answer = turn(send, chat, "switch to feat/occupied", permission_mode="full")
        finally:
            assert not fixture.errors, fixture.errors
    assert "Cannot switch" in answer
    steps = send(chat + "/runs")["runs"][0]["steps"]
    assert [(s["name"], s["detail"]) for s in steps if s["kind"] == "control"] == [
        ("supervisor_dialogue", "start"), ("supervisor_dialogue", "delivery")]
    assert [(s["call_id"], s["status"]) for s in steps if s["kind"] == "tool"] == [
        ("before", "completed"), ("switch", "failed"), ("after", "completed")]
    assert sum(s["kind"] == "model" for s in steps) == 4
    assert send(chat + "/messages")["latest_task"]["delivery_status"] == "delivered"
    with patch.dict(os.environ, git_env, clear=True):
        assert git_state(repo) == initial and (repo / "libs/sentinel").read_text() == "preserve\n"
    print("PASS occupied branch, identical status before/after, no pause or extra supervision")


def suite(binary, root, server):
    fixture = server.scenario
    project = root / "project"
    project.mkdir()
    (project / "source").write_text("hidden-receipt")
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nController fixture")
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True,
                 model_env=dict(DOGO_VISION_MODELS="lead,second", LANG="C")) as (_, send):
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True, write_file=True))
        pid = send("projects", "POST", dict(name="single", workspace_root=str(project)))["id"]

        def new_chat():
            return "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])

        chat = new_chat()
        agent = tools.removesuffix("/tools")
        send(agent, "PUT", dict(send(agent), model="second"))
        options = dict(permission_mode="read_only")
        assert turn(send, chat, "just talk", **options) == "user-visible context"
        assert send(chat+"/messages")["latest_task"]["experience"]["decisions"] == 0
        assert not fixture.calls and fixture.dialogues == [("start", "second")]
        assert turn(send, chat, "run requested job", **options) == "published outcome"
        assert fixture.calls == ["lead", "lead"]
        assert fixture.dialogues[-2:] == [("start", "second"), ("delivery", "second")]
        assert history(send, chat)[-2:] == [("user", "run requested job"), ("assistant", "published outcome")]
        assert turn(send, chat, "follow up") == "still here"
        with sqlite3.connect(root / "state.db") as db:
            published = str(db.execute("SELECT payload FROM messages").fetchall())
            assert "hidden-receipt" not in published and "worker-draft" not in published
            assert "result-for-coordinator" not in published and "published outcome" in published
            assert db.execute("SELECT count(*) FROM agent_traces WHERE payload LIKE '%hidden-receipt%'").fetchone()[0] == 1
        send(agent, "PUT", dict(send(agent), model="lead"))
        # 用户要求的 JSON 应原样交付，即使里面包含旧的 action 字段。
        assert turn(send, new_chat(), "show a JSON example") == SAMPLE_JSON
        assert len(fixture.calls) == 2
        split = new_chat()
        assert turn(send, split, "split", permission_mode="read_only") == "combined"
        assert send(split+"/messages")["latest_task"]["experience"]["decisions"] == 1
        assert sorted(fixture.lanes) == [("left", "lead"), ("right", "second")]
        assert turn(send, new_chat(), "check only", permission_mode="read_only") == "check returned"
        assert fixture.lanes[-1] == ("independent", "lead")
        assert len(fixture.calls) == 2
        for invalid in ("bad plan", "bad tool", "multiple controls", "missing id"):
            blocked = new_chat()
            send(blocked+"/turns", "POST", dict(message=invalid, permission_mode="workspace"))
            wait_for(send, blocked, lambda p: not p["turns"])
            assert send(blocked+"/runs")["runs"][0]["status"] == "failed"
            assert len(fixture.lanes) == 3 and len(fixture.calls) == 2
        assert fixture.invalid == {"bad plan": 2, "bad tool": 2, "multiple controls": 1, "missing id": 1}
        assert turn(send, new_chat(), "correct unknown") == "no action taken"
        assert fixture.invalid["correct unknown"] == 2 and not (project / "unexpected").exists()
        fixed = new_chat()
        assert turn(send, fixed, "fix arguments", permission_mode="read_only") == "The requested inspection is complete."
        assert fixture.invalid["fix arguments"] == 2
        steps = send(fixed + "/runs")["runs"][0]["steps"]
        controls = [s for s in steps if s["name"] == "supervisor_dialogue"]
        assert [s["status"] for s in controls] == ["failed", "completed", "completed"]
        assert all(s["usage"]["tokens"] > 0 for s in controls)
        assert sum(s["kind"] == "tool" and s["name"] == "read_file" for s in steps) == 1
        assert not any(s["name"] == "supervisor_decision" for s in steps), steps
        assert history(send, fixed) == [("user", "fix arguments"), ("assistant", "The requested inspection is complete.")]
        old_calls = len(fixture.calls)
        assert turn(send, new_chat(), "adjust first", permission_mode="workspace") == "Budget and permissions updated."
        assert len(fixture.calls) == old_calls
        paused = new_chat()
        run = send(paused+"/turns", "POST", dict(message="pause"))["run_id"]
        wait_for(send, paused, lambda p: not p["turns"])
        assert send(paused+"/runs")["runs"][0]["status"] == "paused"
        task = send(paused+"/messages")["latest_task"]
        assert task["pause_reason"] == "waiting for permission" and task["experience"]["decisions"] == 1
        send(paused+f"/runs/{run}/resume", "POST")
        wait_for(send, paused, lambda p: not p["turns"])
        assert history(send, paused)[-1] == ("assistant", "completed after resume")
        assert send(paused+"/messages")["latest_task"]["pause_reason"] is None
        followup = new_chat()
        assert turn(send, followup, "clarify applicability", permission_mode="read_only") == "82 if applicable"
        assert history(send, followup) == [("user","clarify applicability"),("assistant","82 if applicable")]
        for goal, expected, attempts in [("deliver again","delivered on retry",1), ("revision","new delivery",3)]:
            retry = new_chat()
            old_count = len(fixture.calls)
            run = send(retry+"/turns", "POST", dict(message=goal, permission_mode="read_only"))["run_id"]
            wait_for(send, retry, lambda p: not p["turns"])
            assert send(retry+"/runs")["runs"][0]["status"] == "failed", fixture.errors
            assert "old result" not in json.dumps(send(retry+"/messages?timeline=true"))
            send(retry+f"/runs/{run}/resume", "POST")
            wait_for(send, retry, lambda p: not p["turns"])
            assert history(send, retry)[-1] == ("assistant", expected), fixture.errors
            assert len(fixture.calls)-old_count == attempts
        images = new_chat()
        for command in ("first picture", "compare both"):
            assert turn(send, images, command, images=[FRAME.split(",")[1]]) == "picture answer"
        active = new_chat()
        run = send(active+"/turns", "POST", dict(message="hold", permission_mode="workspace"))["run_id"]
        assert fixture.blocked.wait(5), fixture.errors
        try:
            send(active+f"/turns/{run}/steer", "POST", dict(message="stop before writing"))
            # 单推理名额也必须在旧模型返回之前完成改口，迟到的工具不得启动。
            assert fixture.steered.wait(5), fixture.errors
        finally:
            fixture.release.set()
        wait_for(send, active, lambda p: not p["turns"])
        assert history(send, active) == [("user", "hold"), ("user", "stop before writing"),
                                         ("assistant", "no write sent")]
        assert not (project / "unexpected").exists()
        if "--slow" in sys.argv[2:]:
            # 用真实传输等待跨过内部判断的 60 秒时限，仅在显式慢测试中运行。
            slow = new_chat()
            send(slow+"/turns", "POST", dict(message="slow direct answer"))
            time.sleep(65)
            wait_for(send, slow, lambda p: not p["turns"])
            assert history(send, slow) == [("user", "slow direct answer"), ("assistant", "delayed answer")]
            print("PASS direct answer beyond 60 seconds")
        check_occupied_branch(send, root / "occupied", server, tools)
        assert not fixture.errors, fixture.errors
        print("PASS coordinator direct/execute/parallel/review, model selection, history isolation, resume and steer")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-coordinator-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as model:
            model.scenario = Coordinator()
            threading.Thread(target=model.serve_forever, daemon=True).start()
            try:
                suite(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), model)
            finally:
                model.scenario.release.set()
                model.shutdown()
                assert not model.scenario.errors, model.scenario.errors
