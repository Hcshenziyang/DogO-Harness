"""用隔离桌面管道测试提议跨会话汇总、人工标记及失效后的访问边界。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading
from urllib.parse import urlencode

from minimal_acceptance import Model, backend, control, coordinator_data, turn


ROUTE = "supervisor/proposals"
KINDS = ("new_tool", "builtin_tool", "harness_core")


class Proposals:
    def __init__(self):
        self.calls = 0
        self.errors = []

    def respond(self, body):
        self.calls += 1
        assert "DOGO_TASK_COORDINATOR" in body["instructions"]
        data = coordinator_data(body)
        assert not data["knowledge"] and "manual-only" not in json.dumps(body)
        selected = KINDS[:2] if self.calls == 1 else KINDS[2:]
        changes = [dict(op="propose", kind=kind, topic="回执与审计",
                        content=f"manual-only {kind}") for kind in selected]
        return control("remember_and_reply", answer="ok", learning="skip", changes=changes)


def suite(binary, root, server):
    model = server.scenario = Proposals()
    args = binary, root, server.server_port, "minimal"
    with backend(*args, supervisor=True) as (_, send):
        assert send(ROUTE) == dict(items=[], total=0, counts=dict(pending=0, accepted=0, declined=0))
        project = root / "project"
        project.mkdir()
        pid = send("projects", "POST", dict(name="图纸项目", workspace_root=str(project)))["id"]
        chat = send("conversations", "POST", dict(project_id=pid))["id"]
        first = f"conversations/{chat}"
        assert turn(send, first, "first case", permission_mode="read_only") == "ok"
        send(first, "PATCH", dict(title="会话 A"))
        old = send(ROUTE)["items"]
        assert len(old) == 2 and all(item["conversation_id"] == chat for item in old)
        assert all(item["run_at"] > 0 and item["project_name"] == "图纸项目" for item in old)
        chosen = next(p for p in old if p["kind"] == "builtin_tool")
        run = chosen["source_run"]
        path = f"{ROUTE}/{chosen['id']}"
        status = dict(source_run=run, status="accepted")
        assert send(path, "PUT", status) == {"ok": True}
        assert send(path, "PUT", status) == {"ok": True}

        # 再次调用同作用域的调度 Agent，已采纳的提议也不能被召回或触发执行。
        second = send("conversations", "POST", dict(project_id=pid))["id"]
        assert turn(send, f"conversations/{second}", "second case", permission_mode="read_only") == "ok"
        all_rows = send(ROUTE)
        items = all_rows["items"]
        assert {i["kind"] for i in items} == set(KINDS) and all_rows["total"] == 3
        assert items[0]["conversation_id"] == second
        assert send(ROUTE + "?limit=1&offset=1")["items"] == items[1:2]
        assert send(ROUTE + "?limit=100&offset=3")["items"] == []
        for query, count in ((" 会话 A ", 2), ("图纸", 3), ("回执", 3), ("BUILTIN", 1), ("不存在", 0)):
            assert send(ROUTE + "?" + urlencode(dict(q=query)))["total"] == count
        read = send(ROUTE + "?status=accepted")
        assert read["total"] == 1 and read["counts"] == dict(pending=2, accepted=1, declined=0)
        assert read["items"][0]["id"] == chosen["id"]
        assert send(ROUTE + "?kind=builtin_tool&status=pending")["counts"]["accepted"] == 1
        assert send(ROUTE + "?kind=harness_core&status=accepted")["total"] == 0
        for query in ("status=done", "kind=agent", "limit=0", "limit=101", "offset=-1",
                      "offset=18446744073709551615", "q=" + "x" * 129, "q=%00", "other=true"):
            send(ROUTE + "?" + query, error=True)
        for invalid in (dict(status="accepted"), dict(status="", source_run=run),
                        dict(status="execute", source_run=run), dict(status, execute=True),
                        dict(status, source_run=items[0]["source_run"])):
            send(path, "PUT", invalid, error=True)
        send(path, "DELETE", error=True)
        assert send(ROUTE) == all_rows
        assert send(path, "PUT", dict(status, status="declined")) == {"ok": True}

    with backend(*args, supervisor=True) as (_, send):
        assert send(ROUTE + "?status=declined")["items"][0]["id"] == chosen["id"]
        detail = send(f"{first}/runs/{run}/learning")
        assert next(p for p in detail["proposals"] if p["id"] == chosen["id"])["status"] == "declined"
        assert send(path, "PUT", dict(status, status="pending")) == {"ok": True}
        assert send(ROUTE)["counts"]["pending"] == 3
        agent = f"agents/{send('agents')['default_agent_id']}"
        current = send(agent)
        send(agent, "PUT", dict(current, preferences=dict(current["preferences"], history_mode="current")))
        assert send(ROUTE)["total"] == 0
        send(path, "PUT", status, error=True)
        send(agent, "PUT", dict(send(agent), preferences=current["preferences"]))
        assert send(ROUTE)["counts"]["pending"] == 3
        send(first, "DELETE")
        send(path, "PUT", status, error=True)
        assert send(ROUTE)["total"] == 1
        assert model.calls == 2 and not model.errors, model.errors
    print("PASS 全局提议、来源同步、筛选和分页、人工标记、持久化、失效与模型隔离")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-proposals-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                suite(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), server)
            finally:
                server.shutdown()
