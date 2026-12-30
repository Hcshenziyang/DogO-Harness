"""在隔离数据库下用真实管道验证用户对话、分派和私有上下文。模型只访问本地测试端点。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time

from autonomous_resources import FRAME
from minimal_acceptance import Model, backend, call, history, say, turn, wait_for


def response(**fields):
    return say(json.dumps(fields))


class Coordinator:
    def __init__(self):
        self.errors = []
        self.dialogues = []
        self.lanes = []
        self.calls = []
        self.blocked = threading.Event()
        self.release = threading.Event()
        self.steered = threading.Event()
        self.retry_delivery = False
        self.rework_failed = False

    def respond(self, body):
        prompt = body["instructions"]
        model = body["model"]
        items = body["input"]
        raw = json.dumps(items)
        if "DOGO_TASK_COORDINATOR" in prompt:
            assert not body["tools"]
            assert "hidden-receipt" not in raw and "worker-draft" not in raw
            assert "work-plan-private" not in json.dumps(items[:-1])
            data = json.loads(items[-1]["content"])
            goal, phase = data["goal"], data["phase"]
            self.dialogues.append((phase, model))
            if phase == "steer":
                assert data["supplements"] == ["stop before writing"]
                self.steered.set()
                return response(action="reply", message="no write sent")
            assert phase in {"start", "report", "delivery", "resume"}, data
            if goal == "slow direct answer":
                assert phase == "start"
                time.sleep(66)
                return response(action="reply", message="delayed answer")
            if goal == "just talk":
                assert phase == "start" and model == "second"
                return response(action="reply", message="user-visible context")
            if goal == "run requested job":
                assert "user-visible context" in raw
                if phase == "start":
                    assert model == "second" and data["initial_model"] == "second"
                    return response(action="execute", message="work-plan-private", resources={"model": "lead"})
                assert phase == "delivery" and model == "second"
                assert data["result"] == "result-for-coordinator"
                return response(action="reply", message="published outcome")
            if goal == "follow up":
                assert "published outcome" in raw and "result-for-coordinator" not in raw
                return response(action="reply", message="still here")
            if goal in ("first picture", "compare both"):
                assert "base64," not in raw and data["image_count"] == 1
                assert data["available_history_images"] == int(goal == "compare both")
                if phase == "start":
                    return response(action="execute", message="compare authorized pictures")
                assert phase == "delivery" and data["result"] == "pictures inspected"
                return response(action="reply", message="picture answer")
            if goal == "split":
                if phase == "start":
                    assert model == "lead"
                    jobs = [dict(id=k, message=k, mode="read_only", model=m, batches=1)
                            for k, m in [("left", "lead"), ("right", "second")]]
                    return response(action="parallel", jobs=jobs, parallelism=2, controller_model="second")
                assert phase == "report" and model == "second"
                assert data["report"]["progress"] == "left=done right=done"
                assert [(d["id"], d["report"]["evidence"]) for d in data["reports"]] == [
                    ("left", "left-checked"), ("right", "right-checked")]
                return response(action="reply", message="combined")
            if goal == "check only":
                if phase == "start":
                    return response(action="review", message="independent", batches=1)
                assert phase == "report" and data["report"]["progress"] == "checked"
                return response(action="reply", message="check returned")
            if goal == "bad plan":
                return response(action="parallel", parallelism=2,
                                jobs=[dict(id=k, message=k, mode="read_only", model=m, batches=1)
                                      for k, m in [("valid", "lead"), ("invalid", "unlisted")]])
            if goal == "bad tool":
                return [call("write_file", "forged", path="unexpected", content="bad")]
            if goal == "hold":
                assert phase == "start"
                return response(action="execute", message="wait for result")
            if goal == "deliver again":
                if phase == "start":
                    return response(action="execute", message="original assignment")
                assert phase == "delivery" and data["result"] == "only one execution"
                if not self.retry_delivery:
                    self.retry_delivery = True
                    return say("interrupted protocol")
                return response(action="reply", message="delivered on retry")
            if goal == "revision":
                if phase == "start":
                    return response(action="execute", message="first assignment")
                if phase == "delivery":
                    if data["result"] == "old result":
                        return response(action="review", message="review in between", batches=1)
                    assert data["result"] == "verified correction"
                    return response(action="reply", message="new delivery")
                assert phase in ("report", "resume")
                if phase == "resume":
                    assert self.rework_failed and not data["result"]
                return response(action="execute", message="new assignment")
            if goal == "pause":
                if phase == "start":
                    return response(action="pause", message="waiting for permission")
                assert phase == "resume"
                return response(action="reply", message="completed after resume")
            raise AssertionError(("unexpected control", goal, phase))
        if "DOGO_TEMPORARY_EXECUTOR" in prompt or "DOGO_INDEPENDENT_REVIEW" in prompt:
            task = json.loads(items[0]["content"])
            assert "user-visible context" not in raw
            self.lanes.append((task["check"].splitlines()[0], model))
            return response(progress="checked", evidence={"left":"left-checked","right":"right-checked"}.get(task["check"].splitlines()[0],"confirmed"), next="none")
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            data = json.loads(items[-1]["content"])
            assert "hidden-receipt" not in raw and "worker-draft" not in raw
            assert data["cause"] in ("first_tools", "finish")
            return response(action="continue" if data["cause"] == "first_tools" else "accept", reason="fixture")
        self.calls.append(model)
        assert "user-visible context" not in raw and "just talk" not in raw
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


def suite(binary, root, server):
    fixture = server.scenario
    project = root / "project"
    project.mkdir()
    (project / "source").write_text("hidden-receipt")
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nController fixture")
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True,
                 model_env=dict(DOGO_VISION_MODELS="lead,second")) as (_, send):
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True, write_file=True))
        pid = send("projects", "POST", dict(name="single", workspace_root=str(project)))["id"]

        def new_chat():
            return "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])

        chat = new_chat()
        options = dict(inference=dict(model="second"), permission_mode="read_only")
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
        split = new_chat()
        assert turn(send, split, "split", permission_mode="read_only") == "combined"
        assert send(split+"/messages")["latest_task"]["experience"]["decisions"] == 1
        assert sorted(fixture.lanes) == [("left", "lead"), ("right", "second")]
        assert turn(send, new_chat(), "check only", permission_mode="read_only") == "check returned"
        assert fixture.lanes[-1] == ("independent", "lead")
        assert len(fixture.calls) == 2
        for invalid in ("bad plan", "bad tool"):
            blocked = new_chat()
            send(blocked+"/turns", "POST", dict(message=invalid, permission_mode="workspace"))
            wait_for(send, blocked, lambda p: not p["turns"])
            assert send(blocked+"/runs")["runs"][0]["status"] == "failed"
            assert len(fixture.lanes) == 3 and len(fixture.calls) == 2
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
