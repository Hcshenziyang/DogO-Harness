"""混发知识检索与派工、历史回读与普通工具时，整批不执行并限制纠错次数。"""
from contextlib import closing
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import Model, backend, call, control, coordinator_data, say, turn, wait_for


class Mixed:
    def __init__(self, case):
        self.case = case
        self.errors = []
        self.starts = self.worker = self.deliveries = 0

    def respond(self, body):
        prompt = body["instructions"]
        items = body["input"]
        raw = json.dumps(body, ensure_ascii=False)
        assert "forbidden-file-payload" not in raw
        if "DOGO_TASK_COORDINATOR" in prompt:
            data = coordinator_data(body)
            if data["task_context"]["goal"] == "earlier question":
                return say("earlier-answer-private")
            assert "earlier-answer-private" in raw
            assert "rejected-assignment" not in raw and "rejected-query" not in raw
            if data["phase"] == "delivery":
                self.deliveries += 1
                assert data["result"] == "checked"
                return say("verified")
            assert data["phase"] == "start", data["phase"]
            self.starts += 1
            if self.case.startswith("dispatch"):
                if self.starts == 2:
                    assert "全部未执行" in prompt and "单独调用 manage_knowledge" in prompt
                if self.starts == 1 or self.case.endswith("again"):
                    return [call("manage_knowledge", "query", query="rejected-query"),
                            call("execute_agent", "wrong", message="rejected-assignment")]
            return control("execute_agent", message="approved-assignment", learning="skip")

        # 隔离的执行上下文不应收到前一轮问答或被拒的调度参数。
        assert "earlier-answer-private" not in raw and "earlier question" not in raw
        assert "approved-assignment" in prompt and "rejected-assignment" not in raw
        self.worker += 1
        names = {t["name"] for t in body["tools"]}
        if self.case.startswith("recall"):
            # 首次没有旧记录可回读。收到拒绝回执后已有本轮上下文，即使工具开放也不得混发。
            assert ("recall_history" in names) == (self.worker > 1)
            if self.worker == 2:
                receipts = [i for i in items if i["type"] == "function_call_output"]
                assert [i["call_id"] for i in receipts] == ["history-1", "denied-1"], receipts
                for item in receipts:
                    reply = json.loads(item["output"])
                    assert reply["status"] == "not_executed" and "单独" in reply["error"], reply
                    assert set(reply) == {"status", "error"}
            if self.worker == 1 or self.case.endswith("again"):
                assert self.worker <= 2 and "read_file" in names
                return [call("recall_history", f"history-{self.worker}", record=1),
                        call("read_file", f"denied-{self.worker}", path="denied.txt")]
        if items[-1].get("call_id") == "allowed":
            assert "safe-file-payload" in items[-1]["output"]
            return say("checked")
        return [call("read_file", "allowed", path="safe.txt")]


def check(binary, root, server, case):
    fixture = server.scenario = Mixed(case)
    project = root / "project"
    project.mkdir()
    (project / "denied.txt").write_text("forbidden-file-payload")
    (project / "safe.txt").write_text("safe-file-payload")
    with backend(binary, root, server.server_port, "full", supervisor=True) as (_, send):
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True, write_file=False, run_command=False))
        pid = send("projects", "POST", dict(name="sandbox", workspace_root=str(project)))["id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        assert turn(send, chat, "earlier question") == "earlier-answer-private"
        run = send(chat + "/turns", "POST", dict(message=case, permission_mode="read_only"))["run_id"]
        wait_for(send, chat, lambda p: not p["turns"])
        assert not fixture.errors, (case, fixture.errors)
        stop = case.endswith("again")
        assert fixture.starts == (2 if case.startswith("dispatch") else 1)
        assert fixture.worker == {"dispatch": 2, "dispatch-again": 0, "recall": 3, "recall-again": 2}[case]
        assert fixture.deliveries == int(not stop)
        with closing(sqlite3.connect((root / "state.db").as_uri() + "?mode=ro", uri=True)) as db:
            status, = db.execute("SELECT status FROM runs WHERE id=?", (run,)).fetchone()
            assert status == ("failed" if stop else "succeeded"), status
            if case.startswith("dispatch"):
                stages = [s for s, in db.execute(
                    "SELECT status FROM run_steps WHERE run_id=? AND name='supervisor_dialogue' ORDER BY id", (run,))]
                assert stages == (["failed", "failed"] if stop else ["failed", "completed", "completed"]), stages
            # 只允许纠正后的那次普通读取。拒绝的文件与回读不能创建工具执行记录。
            rows = db.execute("""SELECT name,call_id,status FROM run_steps WHERE run_id=?
                                 AND (kind='tool' OR name='recall_history') ORDER BY id""",
                              (run,)).fetchall()
            assert rows == ([] if stop else [("read_file", "allowed", "completed")]), rows
            events = [json.loads(raw) for raw, in db.execute(
                "SELECT event FROM supervisor_events WHERE run_id=? ORDER BY id", (run,))]
            issued = [e for e in events if e.get("event") == "dialogue" and e.get("action") != "reply"]
            assert [e["action"] for e in issued] == ([] if case == "dispatch-again" else ["execute"]), issued
            assert "rejected-" not in json.dumps(events)
        if not stop:
            page = send(chat + "/messages")
            assert page["messages"][-1]["content"] == "verified"
            assert page["latest_task"]["delivery_status"] == "delivered"
    print("PASS mixed controls", case, flush=True)


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for case in ("dispatch", "dispatch-again", "recall", "recall-again"):
                with tempfile.TemporaryDirectory(prefix="dogo-sync-controls-") as tmp:
                    check(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), server, case)
        finally:
            server.shutdown()
