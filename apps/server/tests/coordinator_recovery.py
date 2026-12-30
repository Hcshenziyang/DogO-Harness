"""通过真实服务管道检查调度恢复时的稿件、授权和公开历史。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import unittest

from coordinator import response
from minimal_acceptance import Model, backend, call, history, say, wait_for


class Scenario:
    def __init__(self, goal):
        self.goal = goal
        self.errors = []
        self.waiting = threading.Event()
        self.release = threading.Event()
        self.resuming = False
        self.initial_requests = 0
        self.writes = 0

    def respond(self, body):
        prompt = body["instructions"]
        last = body["input"][-1]
        if "DOGO_TASK_COORDINATOR" in prompt:
            data = json.loads(last["content"])
            assert data["goal"] == self.goal
            phase = data["phase"]
            if self.resuming:
                if self.goal == "controller":
                    assert phase == "delivery" and data["result"] == "original result"
                    assert [m["model"] for m in data["resources"]["choices"]] == ["lead"]
                    assert body["model"] == data["controller_model"] == "lead", body["model"]
                else:
                    assert phase in ("resume", "steer") and data["result"] is None, (phase, data["result"])
                    if self.goal == "steer":
                        assert data["supplements"] == ["drop the draft"]
                    else:
                        writes = [a for a in data["actions"] if a["tool"] == "write_file"]
                        assert len(writes) == 1 and writes[0]["status"] == "completed"
                        assert writes[0]["count"] == 1
                return response(action="reply", message="after recovery")
            if phase == "start":
                if self.goal == "invalid child":
                    return response(action="assign", mode="workspace", batches=1, message="inspect")
                plan = {"controller_model": "second"} if self.goal == "controller" else {}
                return response(action="execute", message="inspect", **plan)
            if phase == "steer":
                assert self.goal == "steer" and data["supplements"] == ["drop the draft"]
                assert data["result"] is None
                return response(action="pause", message="wait for confirmation")
            assert phase == "delivery" and data["result"] == "original result"
            if self.goal == "steer":
                self.waiting.set()
                assert self.release.wait(10)
                return response(action="reply", message="obsolete")
            if self.goal == "assign":
                return response(action="assign", mode="workspace", batches=1, message="save")
            assert self.goal == "controller" and body["model"] == "second"
            return response(action="pause", message="pause here")
        if self.goal in ("invalid role", "invalid child"):
            assert ("DOGO_TEMPORARY_EXECUTOR" in prompt) == (self.goal == "invalid child")
            self.initial_requests += 1
            return [dict(type="message", role="user", content="private worker text"),
                    call("write_file", "invalid", path="unexpected", content="bad")]
        if "DOGO_TEMPORARY_EXECUTOR" in prompt:
            assert self.goal == "assign"
            if last["type"] == "function_call_output":
                assert last["call_id"] == "save"
                return say("malformed report")
            self.writes += 1
            return [call("write_file", "save", path="saved.txt", content="saved once")]
        self.initial_requests += 1
        return say("original result")


class ParallelRecheck(Scenario):
    """收到初稿后，调度者安排并行修改，再派新执行者回读合并后的文件。"""

    def respond(self, body):
        prompt, items = body["instructions"], body["input"]
        last = items[-1]
        if "DOGO_TASK_COORDINATOR" in prompt:
            data = json.loads(last["content"])
            if data["phase"] == "start":
                return response(action="execute", message="inspect")
            if data["phase"] == "report":
                assert data["result"] is None and data["verification"] is None
                assert data["report"]["progress"] == "update=merged check=done"
                return response(action="execute", message="verify merged file")
            assert data["phase"] == "delivery"
            if data["result"] == "original result":
                assert not self.writes
                jobs = [dict(id="update", message="update file", mode="workspace", batches=2),
                        dict(id="check", message="check scope", mode="read_only", batches=1)]
                return response(action="parallel", jobs=jobs, parallelism=2)
            assert data["result"] == "checked merge" and data["verification"]["status"] == "passed"
            return response(action="reply", message="verified delivery")
        if "DOGO_TEMPORARY_EXECUTOR" in prompt:
            if json.loads(items[0]["content"])["check"].startswith("check scope"):
                return response(progress="checked", evidence="scope", next="none")
            if last["type"] != "function_call_output":
                return [call("read_file", "before", path="target.txt")]
            if last["call_id"] == "before":
                assert "initial content" in last["output"]
                self.writes += 1
                return [call("write_file", "save", path="target.txt", content="updated content")]
            assert last["call_id"] == "save"
            return response(progress="staged", evidence="two", next="check")
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            cause = json.loads(last["content"])["cause"]
            assert cause in ("first_tools", "finish")
            return response(action="accept" if cause == "finish" else "continue", reason="check")
        if "DOGO_EXECUTOR_VERIFICATION" in prompt:
            receipt, = json.loads(last["content"])["receipts"]
            assert receipt["tool"] == "read_file" and "updated content" in receipt["output"]
            return response(status="passed", evidence_batches=[receipt["batch"]])
        if not self.writes:
            self.initial_requests += 1
            return say("original result")
        assert "verify merged file" in prompt and "original result" not in json.dumps(items)
        if last["type"] != "function_call_output":
            return [call("read_file", "after", path="target.txt")]
        assert last["call_id"] == "after" and "updated content" in last["output"]
        return say("checked merge")


class Recovery(unittest.TestCase):
    def start(self, goal, expected):
        tmp = tempfile.TemporaryDirectory(prefix="dogo-recovery-")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.project = self.root / "project"
        self.project.mkdir()
        policy = self.root / "supervisor" / "POLICY.md"
        policy.parent.mkdir()
        policy.write_text("---\nreflection: false\n---\nRecovery fixture")
        self.model = ThreadingHTTPServer(("127.0.0.1", 0), Model)
        self.addCleanup(self.model.server_close)
        if goal == "parallel":
            (self.project / "target.txt").write_text("initial content")
            self.scenario = ParallelRecheck(goal)
        else:
            self.scenario = Scenario(goal)
        self.model.scenario = self.scenario
        threading.Thread(target=self.model.serve_forever, daemon=True).start()
        self.addCleanup(self.model.shutdown)
        with self.backend("lead,second") as (_, send):
            tools = f"agents/{send('agents')['default_agent_id']}/tools"
            send(tools, "PUT", dict(send(tools), read_file=True, write_file=True))
            pid = send("projects", "POST", dict(name="test", workspace_root=str(self.project)))["id"]
            cid = send("conversations", "POST", dict(project_id=pid))["id"]
            self.chat = f"conversations/{cid}"
            self.run_id = send(self.chat + "/turns", "POST",
                               dict(message=goal, permission_mode="workspace"))["run_id"]
            if goal == "steer":
                try:
                    self.assertTrue(self.scenario.waiting.wait(5), self.scenario.errors)
                    send(f"{self.chat}/turns/{self.run_id}/steer", "POST",
                         dict(message="drop the draft"))
                finally:
                    self.scenario.release.set()
            self.check_status(send, expected)
            if expected == "succeeded":
                self.assertEqual(history(send, self.chat), [("user", goal), ("assistant", "verified delivery")])
            else:
                self.assertEqual(history(send, self.chat), [])

    def backend(self, vision_models):
        slots = 2 if self.scenario.goal == "parallel" else 1
        return backend(BINARY, self.root, self.model.server_port, "minimal", concurrency=slots,
                       supervisor=True, model_env=dict(DOGO_VISION_MODELS=vision_models))

    def check_status(self, send, expected):
        wait_for(send, self.chat, lambda p: not p["turns"])
        self.assertFalse(self.scenario.errors, self.scenario.errors)
        self.assertEqual(send(self.chat + "/runs")["runs"][0]["status"], expected)
        self.assertEqual(self.scenario.initial_requests, 1)

    def resume(self, vision_models="lead,second"):
        # 重启后只能从持久化断点恢复，不能依赖上一次执行的内存状态。
        self.scenario.resuming = True
        with self.backend(vision_models) as (_, send):
            send(f"{self.chat}/runs/{self.run_id}/resume", "POST")
            self.check_status(send, "succeeded")
            expected = [("user", self.scenario.goal)]
            if self.scenario.goal == "steer":
                expected.append(("user", "drop the draft"))
            self.assertEqual(history(send, self.chat), expected + [("assistant", "after recovery")])

    def test_steer_then_pause_invalidates_submission(self):
        self.start("steer", "paused")
        self.resume()

    def test_write_before_lost_report_invalidates_submission(self):
        self.start("assign", "failed")
        self.assertEqual((self.project / "saved.txt").read_text(), "saved once")
        self.resume()
        self.assertEqual(self.scenario.writes, 1)

    def test_parallel_write_requires_fresh_evidence(self):
        self.start("parallel", "succeeded")
        self.assertEqual((self.project / "target.txt").read_text(), "updated content")
        self.assertEqual(self.scenario.writes, 1)

    def test_controller_falls_back_when_choices_shrink(self):
        self.start("controller", "paused")
        self.resume(vision_models="lead")

    def check_invalid_worker(self, goal):
        self.start(goal, "failed")
        self.assertFalse((self.project / "unexpected").exists())
        with sqlite3.connect(self.root / "state.db") as db:
            leaked = db.execute("SELECT count(*) FROM agent_traces WHERE payload LIKE '%private worker text%'")
            self.assertEqual(leaked.fetchone()[0], 0)

    def test_worker_cannot_supply_user_messages(self):
        self.check_invalid_worker("invalid role")

    def test_independent_worker_cannot_supply_user_messages(self):
        self.check_invalid_worker("invalid child")


if __name__ == "__main__":
    BINARY = Path(sys.argv[1]).resolve()
    unittest.main(argv=sys.argv[:1])
