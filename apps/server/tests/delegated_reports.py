"""在临时库复现失败后的补查与长报告。调度者选择工具、格式、重派次数和阅读范围。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading

from agent_dispatch import Dispatch, PRIMARY, QUESTION, SIDE, reply, wait_discussion
from minimal_acceptance import Model, backend, call, say, wait_for

GUIDE = "先给结论再列符号和未解决的问题"
ITEMS = ["SendToUsers", "SendToOrgInputSchema", "requiresUserTarget", {"name": "notSeen", "summary": "待核实"}]
REPORT = "接口保留。src/notify.ts:37 SendToOrgInputSchema 与 requiresUserTarget。" + "已核对可见变更。" * 1200 + "待确认历史。"
CASES = [
    ("services/Notifications/Infrastructure/Adapters/Definitions/Services/notify.proto",
     11, "rpc SendToOrg (SendToOrgRequest) returns (SendResult);"),
    ("services/Organizations/Infrastructure/Repositories/Generated/Queries/org_user.sql",
     12, "SELECT user_id FROM org_user WHERE org_id = ?"),
]
CANARY = "credential-must-stay-private"


class Reports(Dispatch):
    def __init__(self):
        super().__init__("reports")
        self.pages = ""

    def discuss(self, body, data):
        tools = {t["name"]: t["parameters"]["properties"] for t in body["tools"]}
        assert {"groups", "report_instructions"} <= tools["spawn_agent"].keys()
        assert "read_agent_report" in tools
        assert set(data["directory"]) == {"read_only"}
        assert "read_file" in data["directory"]["read_only"]["tools"]
        results = data["agent_results"]
        if data["phase"] == "action_result" and not results:
            assert data["receipt"]["status"] == "rejected" and data["receipt"]["executed"] is False
            assert [w["id"] for w in data["workspaces"]] == ["shared"]
        elif not results:
            # 只读目录没有写工具。预检失败不登记执行者，也不遗留刚创建的副本。
            return [call("spawn_agent", "invalid", message="check", workspace=dict(kind="snapshot"),
                         groups={"tools": {"replace": ["write_file"]}}, reason="check permissions")]
        elif data["phase"] == "action_result":
            receipt = data["receipt"]
            assert receipt["operation"] == "read_agent_report" and receipt["status"] == "completed", receipt
            assert receipt["offset"] == len(self.pages)
            self.pages += receipt["text"]
            if receipt["next_offset"] is not None:
                return [call("read_agent_report", "next", agent_id=results[-1]["id"], offset=receipt["next_offset"])]
            assert self.pages == REPORT
            return [call("spawn_agent", "last", message="check historical availability", reason="resolve remaining issue")]
        if len(results) < 3:
            assert all(a["status"] == "failed" for a in results)
            return [call("spawn_agent", f"job-{len(results)}", message="inspect the schema", batches=2,
                         groups={"tools": {"replace": ["read_file"]}}, report_instructions=GUIDE,
                         reason="verify a different source")]
        if len(results) == 3:
            result = results[-1]
            assert result["status"] == "partial" and not result["blocked"] and result["items"] == ITEMS, result
            assert result["report"] == REPORT[:512] and result["more"] == ["report"]
            assert result["evidence_batches"] == [1, 9] and result["unmatched_batches"] == [9]
            batch, = result["evidence"]
            assert batch["step"] > 0 and batch["batch"] == 1
            assert batch["tools"] == [dict(tool="read_file", status="completed")]
            return [call("read_agent_report", "first", agent_id=result["id"])]
        assert len(results) == 4 and results[-1]["status"] == "blocked"
        assert results[-1]["report"] == "未能确认历史版本"
        return reply("partial review")

    def independent(self, body):
        self.side_calls += 1
        if self.side_calls == 5:
            return say(json.dumps(dict(report="未能确认历史版本", blocked=True, blocker="历史不可用")))
        assert {t["name"] for t in body["tools"]} == {"read_file"}
        assert json.loads(body["input"][0]["content"])["report_instructions"] == GUIDE
        if self.side_calls < 3:
            # 无效调用失败两次，调度者依然有权再次派工。
            return [call("write_file", "forged", path="forbidden", content="no")]
        if self.side_calls == 3:
            return [call("read_file", "source", path="src/notify.ts")]
        assert self.side_calls == 4 and SIDE in json.dumps(body)
        return say(json.dumps(dict(report=REPORT, status="partial", items=ITEMS, evidence_batches=[1, 9],
                                   public_summary="已查到接口", blocker="缺少基线")))


class EvidenceReports(Dispatch):
    """复现两次独立执行误拒。文件名同时出现在分工要求、搜索参数、回执和报告中。"""
    def discuss(self, body, data):
        assert CANARY not in str(body)
        results = data["agent_results"]
        if results and len(results) <= len(CASES):
            path, line, statement = CASES[len(results) - 1]
            result = results[-1]
            assert result["status"] == "completed" and not result["blocked"], result
            assert result["report"] == f"{path}:{line} {statement}", result
            assert result["items"] == [Path(path).name] and result["evidence_batches"] == [1]
        if len(results) < len(CASES):
            name = Path(CASES[len(results)][0]).name
            return [call("spawn_agent", name, message=name, report_instructions="引用文件名和原查询",
                         reason="核实对应语句", batches=1)]
        if len(results) == len(CASES):
            return [call("spawn_agent", "bad", message="sensitive", reason="校验拒绝原因")]
        error = results[-1]
        assert error["status"] == "failed" and "敏感" in error["blocker"], error
        return reply("checked")

    def independent(self, body):
        self.side_calls += 1
        items = body["input"]
        name = json.loads(items[0]["content"])["check"]
        if name == "sensitive":
            assert CANARY not in str(body)
            if self.side_calls == 6:
                assert "敏感" in body["instructions"] and not body["tools"]
            return say(json.dumps({"report": "done", "public_summary": "api_key=" + CANARY}))
        path, line, statement = next(c for c in CASES if Path(c[0]).name == name)
        if len(items) == 1:
            return [call("search_files", "file", query=name, files_only=True),
                    call("search_files", "line", query=statement, path=path)]
        assert json.loads(items[-2]["output"])["matches"] == [dict(path=path)]
        assert json.loads(items[-1]["output"])["matches"] == [dict(path=path, line=line, text=statement)]
        return say(json.dumps(dict(report=f"{path}:{line} {statement}", items=[name],
                                   evidence_batches=[1], public_summary=f"{path}:{line}")))


def trial(binary, root, server, state):
    workspace = root / "project"
    (workspace / "src").mkdir(parents=True)
    (workspace / "primary").write_text(PRIMARY)
    (workspace / "src/notify.ts").write_text(f"const SendToOrgInputSchema = build();\n// {SIDE}\n")
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nReport test")
    server.scenario = state
    for path, line, statement in CASES:
        (workspace / path).parent.mkdir(parents=True, exist_ok=True)
        (workspace / path).write_text("\n" * (line - 1) + statement + "\n")
    with backend(binary, root, server.server_port, "minimal", supervisor=True, concurrency=3) as (_, send):
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True, write_file=True))
        project = send("projects", "POST", dict(name="project", workspace_root=str(workspace)))
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=project["id"]))["id"])
        run = send(chat + "/turns", "POST", dict(message="Inspect primary", permission_mode="read_only"))["run_id"]
        try:
            assert state.a_running.wait(8), state.errors
            send(f"{chat}/turns/{run}/discuss", "POST", dict(message=QUESTION))
            row = wait_discussion(send, chat, QUESTION, lambda r: r["status"] != "pending")
            assert not state.errors, state.errors
            if isinstance(state, EvidenceReports):
                assert row["answer"] == "checked" and state.side_calls == 6, row
                assert [a["status"] for a in row["agents"]] == ["completed", "completed", "failed"]
                assert [a["public_summary"] for a in row["agents"][:2]] == [
                    f"{path}:{line}" for path, line, _ in CASES]
                assert "敏感" in row["agents"][-1]["public_blocker"] and CANARY not in str(row)
            else:
                assert row["answer"] == "partial review" and state.side_calls == 5, row
                assert [a["status"] for a in row["agents"]] == ["failed", "failed", "partial", "blocked"]
                assert row["agents"][-2]["public_summary"] == "已查到接口"
                assert row["agents"][-1]["public_blocker"] == "历史不可用"
                assert "SendToOrgInputSchema" not in str(row) and SIDE not in str(row)
            assert not (workspace / "forbidden").exists()
        finally:
            state.release_main.set()
        wait_for(send, chat, lambda p: not p["turns"])
        assert not state.errors, state.errors
        if isinstance(state, EvidenceReports):
            run, = send(chat + "/runs")["runs"]
            failed = [s["result"] for s in run["steps"]
                      if s["name"] == "supervisor_assignment" and s["status"] == "failed"]
            assert len(failed) == 2 and all("敏感" in reason for reason in failed)
            assert CANARY not in str(run)
    print("PASS independent reports", state.case)


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for state in (Reports(), EvidenceReports("technical evidence")):
                with tempfile.TemporaryDirectory(prefix="dogo-reports-") as folder:
                    trial(Path(sys.argv[1]).resolve(), Path(folder).resolve(), server, state)
        finally:
            server.shutdown()
