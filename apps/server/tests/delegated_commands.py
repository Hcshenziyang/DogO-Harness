"""用运行中的讨论派发前台命令，检查用户审批、撤权和一次性副本边界。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading

from agent_dispatch import Dispatch, PRIMARY, SIDE, reply, wait_discussion
from minimal_acceptance import Model, backend, call, say, wait_for


QUESTION = "Check the selected sources in a separate workspace"
PROBE = "test ! -e primary && cat src/input && printf changed > src/input && touch transient"
RECHECK = "test ! -e transient && cat src/input"


class Commands(Dispatch):
    workspace_id = None

    def discuss(self, body, data):
        if data["phase"] == "agent_result":
            result, = data["agent_results"]
            assert not result.get("staged") and not result.get("merged"), result
            if self.case == "revoke":
                assert result["status"] == "failed", result
            elif self.case == "deny":
                assert result["status"] == "blocked", result
                assert result["evidence"][0]["tools"][0]["status"] == "not_executed", result
            else:
                assert result["status"] == "completed", result
                if self.case == "allow":
                    assert result["workspace_id"] == self.workspace_id
                    assert [batch["tools"] for batch in result["evidence"]] == [
                        [dict(tool=name, status="completed")]
                        for name in ("run_command", "read_file", "run_command")
                    ], result
            return reply(self.case)
        assert data["phase"] != "action_result", data.get("receipt")
        assert "run_command" in data["directory"]["workspace"]["tools"]
        assert "run_command" not in data["directory"]["read_only"]["tools"]
        options = {} if self.case == "implicit" else {
            "groups": {"tools": {"replace": ["read_file", "run_command"]}}
        }
        return [call("spawn_agent", "check", mode="workspace", batches=4,
                     message="Verify the isolated tree", reason="independent validation",
                     workspace=dict(kind="isolated", paths=["src"]), **options)]

    def independent(self, body):
        self.side_calls += 1
        tools = {t["name"]: t for t in body["tools"]}
        if self.case == "implicit":
            assert "run_command" not in tools and "read_file" in tools
            return say("No shell requested")
        assert set(tools) == {"read_file", "run_command"}, tools
        assert "host_access" not in tools["run_command"]["parameters"]["properties"]
        if self.side_calls == 1:
            # 创建命令副本时仍需包含此前没有单独读取过的文件。
            return [call("run_command", "probe", command=PROBE)]
        last = body["input"][-1]
        assert last["type"] == "function_call_output", last
        if self.case == "deny":
            assert json.loads(last["output"])["status"] == "not_executed"
            return say(json.dumps(dict(status="blocked", report="Approval declined")))
        assert self.case == "allow"
        if self.side_calls == 3:
            assert last["call_id"] == "baseline" and last["output"] == SIDE
            return [call("run_command", "recheck", command=RECHECK)]
        result = json.loads(last["output"])
        assert result["success"] and result["stdout"] == SIDE, result
        if self.side_calls == 2:
            return [call("read_file", "baseline", path="src/input")]
        assert self.side_calls == 4 and last["call_id"] == "recheck"
        return say(json.dumps(dict(report="Verified on two independent copies", evidence_batches=[1, 3])))


def trial(binary, server, root, case):
    state = server.scenario = Commands(case)
    project = root / "project"
    (project / "src").mkdir(parents=True)
    (project / "primary").write_text(PRIMARY)
    (project / "src/input").write_text(SIDE)
    (root / "supervisor").mkdir()
    (root / "supervisor/POLICY.md").write_text("---\nreflection: false\n---\nVerify the requested files")
    policy = root / "rules.json"
    policy.write_text(json.dumps({"default": "allow", "rules": [
        dict(id="confirm-command", tool="run_command", action="ask")
    ]}))
    with backend(binary, root, server.server_port, "minimal", supervisor=True, concurrency=3,
                 model_env=dict(DOGO_TOOL_POLICY_PATH=str(policy))) as (_, send):
        agent = f"agents/{send('agents')['default_agent_id']}"
        route = agent + "/tools"
        send(route, "PUT", dict(send(route), read_file=True, write_file=True, run_command=True))
        pid = send("projects", "POST", dict(name="trial", workspace_root=str(project)))["id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        run = send(chat + "/turns", "POST", dict(message="Inspect primary", permission_mode="workspace"))["run_id"]
        endpoint = f"{chat}/turns/{run}"
        commands = {"implicit": [], "allow": [PROBE, RECHECK]}.get(case, [PROBE])
        try:
            assert state.a_running.wait(8), state.errors
            send(endpoint + "/discuss", "POST", dict(message=QUESTION))
            for command in commands:
                progress = wait_for(send, chat, lambda p: state.errors or
                                    (p["turns"] and p["turns"][0].get("command", {}).get("pending")))
                assert not state.errors, state.errors
                turn, = progress["turns"]
                card = turn["command"]
                worker, = turn["discussions"][0]["agents"]
                assert card["origin"] == "assignment" and card["worker_step"] > 0, card
                assert card["discussion_agent_id"] == worker["id"] and worker["workspace_kind"] == "isolated"
                assert card["workspace_id"].startswith("ws-") and card["workspace_id"] in card["target"]
                if state.workspace_id:
                    assert card["workspace_id"] == state.workspace_id, "二次验证必须使用同一具名工作区"
                assert card["command"] == command and card["once"] and card["isolated"], card
                assert not card["host_access"] and not card["background"] and card["effective_mode"] == "workspace"
                state.workspace_id = card["workspace_id"]
                action = endpoint + f"/commands/{card['id']}"
                send(action, "POST", dict(allow=True, scope="workspace"), error=True)
                if case == "revoke":
                    send(route, "PUT", dict(send(route), run_command=False))
                send(action, "POST", dict(allow=case != "deny", scope="once"))
            row = wait_discussion(send, chat, QUESTION, lambda item: item["status"] != "pending")
            assert not state.errors, state.errors
            assert row.get("answer") == case and state.phases == ["start"], row
        finally:
            state.release_main.set()
        wait_for(send, chat, lambda p: not p["turns"])
        assert not state.errors, state.errors
        record, = send(chat + "/runs")["runs"]
        assert record["status"] == "succeeded" and not record["has_changes"], record["error"]
        steps = [s for s in record["steps"] if s["name"] == "run_command"]
        assert len(steps) == len(commands), steps
        for step in steps:
            detail = json.loads(step["detail"])
            assert detail["disposable"] and detail["workspace_id"] == state.workspace_id
            assert step["status"] == ("completed" if case == "allow" else "not_executed"), step
        assert not send(agent + "/execution")["grants"]
        assert (project / "src/input").read_text() == SIDE and not (project / "transient").exists()
        assert send(chat + "/messages")["messages"][-1]["content"] == "main delivered"
        print("PASS delegated command", case, flush=True)


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for case in ("implicit", "allow", "deny", "revoke"):
                with tempfile.TemporaryDirectory(prefix="dogo-command-") as temp:
                    trial(Path(sys.argv[1]).resolve(), server, Path(temp).resolve(), case)
        finally:
            server.shutdown()
