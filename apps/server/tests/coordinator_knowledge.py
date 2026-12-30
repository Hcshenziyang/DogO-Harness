"""用回环模型核对自主学习、首轮采纳、版本留痕与人工提议的隔离。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time

from minimal_acceptance import Model, backend, control, coordinator_data, say, turn


class Learning:
    def __init__(self):
        self.errors = []
        self.valid_id = None
        self.stage = "create"
        self.dispatched = 0
        self.proposals = ("new_tool", "builtin_tool", "harness_core")

    def respond(self, body):
        prompt = body["instructions"]
        items = body["input"]
        # 改进建议不应被当作调度知识、分派或下一次复盘的依据。
        assert "proposal-only" not in json.dumps(items), "人工提议回流到了模型"
        if "DOGO_SUPERVISOR_REFLECTION" in prompt:
            assert not body.get("tools"), "复盘获得了业务执行能力"
            task = json.loads(items[-1]["content"])
            assert task["knowledge_enabled"]
            if self.stage == "create":
                assert not task["knowledge"]
                changes = [dict(op="create", kind="交叉核对/清单", topic="核对顺序", ttl_seconds=86400,
                                content="先对照两份独立凭据", tags=["核对"])]
                changes += [dict(op="propose", kind=kind, topic="人工评估",
                                 content=f"proposal-only {kind}") for kind in self.proposals]
            else:
                item, = task["knowledge"]
                assert item["id"] == self.valid_id
                if self.stage == "update":
                    assert any(event.get("applied_knowledge") == [self.valid_id]
                               for event in task["events"]), task["events"]
                    changes = [dict(op="update", id=self.valid_id, version=1, ttl_seconds=0, kind="争议核对",
                                    topic="核对顺序", content="发现分歧后需要独立核查")]
                elif self.stage == "forget":
                    changes = [dict(op="forget", id=self.valid_id, version=2)]
                else:
                    raise AssertionError("不应在 skip 后复盘")
            return say(json.dumps(dict(changes=changes), ensure_ascii=False))

        if "DOGO_TASK_COORDINATOR" in prompt:
            data = coordinator_data(body)
            phase = data["phase"]
            if self.stage == "create":
                assert not data["knowledge"]
                if phase == "start":
                    return control("manage_knowledge", learning="review")
                assert phase == "knowledge"
            elif self.stage == "update":
                row, = data["knowledge"]
                assert row["version"] == 1 and row["id"] == self.valid_id
                if phase == "start":
                    return control("manage_knowledge", query="核对")
                if phase == "knowledge":
                    assert row["match"] == "keyword"
                    return control("execute_agent", message="请分别核对两项证据", learning="review",
                                   applied_knowledge=[row["id"]], knowledge_reason="从抽查改为交叉核对")
                assert phase == "delivery"
            elif self.stage == "forget":
                row, = data["knowledge"]
                assert row["version"] == 2 and row["content"] == "发现分歧后需要独立核查"
                if phase == "start":
                    return control("manage_knowledge", learning="review")
            elif self.stage == "skip":
                assert not data["knowledge"]
                if phase == "start":
                    return control("execute_agent", message="请给出简短结论", learning="skip")
                assert phase == "delivery"
            return say("已回复")
        self.dispatched += 1
        assert self.stage in ("skip", "update")
        if self.stage == "update":
            assert "请分别核对两项证据" in prompt
            assert "先对照两份独立凭据" not in json.dumps(body, ensure_ascii=False)
        return say("已核对")


def suite(binary, root, server):
    case = server.scenario = Learning()
    with backend(binary, root, server.server_port, "minimal", supervisor=True) as (_, send):
        pid = send("projects", "POST", dict(name="复盘验收", workspace_root=str(root / "project")))["id"]
        first = None
        with sqlite3.connect(root / "state.db") as db:
            for stage in ("create", "update", "forget", "skip"):
                case.stage = stage
                chat = f"conversations/{send('conversations', 'POST', dict(project_id=pid))['id']}"
                assert turn(send, chat, "核对" + stage, permission_mode="read_only") == "已回复"
                run = send(chat + "/runs")["runs"][0]["id"]
                path = f"{chat}/runs/{run}/learning"
                def status():
                    return db.execute("SELECT status,result FROM run_steps WHERE run_id=? AND name='supervisor_reflection'", (run,)).fetchone()
                if stage == "skip":
                    time.sleep(2.5)
                    assert not status()
                    assert send(path)["decisions"][0]["learning"] == "skip"
                    break
                end = time.monotonic() + 12
                while time.monotonic() < end and (not status() or status()[0] == "started"):
                    time.sleep(.03)
                assert status() and status()[0] == "completed", (status(), case.errors)
                record = send(path)
                change, = record["changes"]
                assert change["op"] == stage
                if stage == "create":
                    first = path
                    case.valid_id = change["id"]
                    assert change["kind"] == "交叉核对/清单" and change["expires_at"] > time.time()
                    assert set(p["kind"] for p in record["proposals"]) == set(case.proposals)
                    inbox = send("supervisor/proposals")
                    assert inbox["total"] == inbox["counts"]["pending"] == len(case.proposals)
                    assert {p["id"] for p in inbox["items"]} == {p["id"] for p in record["proposals"]}
                    assert all(p["source_run"] == run for p in inbox["items"])
                    assert record["decisions"][0]["learning"] == "review"
                    assert case.dispatched == 0
                elif stage == "update":
                    send(f"{chat}/runs/1/learning", error=True)
                    used, = [d for d in record["decisions"] if d["applied"]]
                    assert used["action"] == "execute" and used["recalled"] == used["applied"] == [case.valid_id]
                    assert used["versions"] == {str(case.valid_id): 1}
                    assert used["reason"] == "从抽查改为交叉核对"
                    source, = record["sources"]
                    assert source["version"] == 1 and source["content"] == "先对照两份独立凭据"
                    assert change["version"] == 2 and change["content"] != source["content"]
                    assert change["kind"] == "争议核对" and change.get("expires_at") is None
                    updated = path
                    assert not record["proposals"]
                elif stage == "forget":
                    assert not change["content"] and not send(first)["changes"]
                    assert not send(updated)["sources"]
                    assert len(send(first)["proposals"]) == 3
            assert case.dispatched == 2 and not case.errors, case.errors
            assert not db.execute("SELECT 1 FROM run_steps WHERE name='supervisor_experiment' OR kind='tool'").fetchone()
    print("PASS 自主知识检索、版本化采纳、更新、遗忘、跳过复盘和人工提议隔离")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-knowledge-") as tmp:
        root = Path(tmp).resolve()
        (root / "project").mkdir()
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                suite(Path(sys.argv[1]).resolve(), root, server)
            finally:
                server.shutdown()
