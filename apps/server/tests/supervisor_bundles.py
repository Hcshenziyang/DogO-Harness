"""主线、临时线各自组装能力，校验真实路由、正文隔离、依赖和审计。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import ROOT, Model, TaskScenario, backend, call, say, turn

MCP = "mcp__qa__demo_code"
CONTROL = {"recall_history", "supervisor_report"}


def reply(**fields):
    return say(json.dumps(fields))


def load(name, label):
    return [dict(type="function_call", name="load_skill", call_id=label,
                 arguments=json.dumps(dict(name=name)))]


class Scenario(TaskScenario):
    def __init__(self):
        super().__init__()
        self.wakes = []
        self.main = 0
        self.worker = 0

    def decide(self, body):
        raw = json.dumps(body)
        wake = self.decision_data(body, "secret-")
        assert "dogo-mcp-7264" not in raw
        directory = wake["directory"]
        assert directory["tools"][MCP]["source"] == "mcp"
        assert directory["tools"][MCP]["purpose"] == "查询本机 MCP 测试暗号"
        assert "mcp__unassigned__" not in raw and "unauthorized" not in raw
        assert directory["skills"]["qa"]["requires"] == ["base"]
        assert directory["skills"]["qa"]["purpose"] == "verify"
        assert directory["skills"]["side"]["purpose"] == ""
        assert "broken" in directory["blocked"] and "broken" not in directory["skills"]
        assert "parameters" not in raw
        self.wakes.append(wake["cause"])
        if wake["cause"] == "finish":
            return reply(action="accept", reason="done")
        if wake["cause"] == "assignment_report":
            return reply(action="continue", reason="main")
        if self.main == 1:
            return reply(action="continue", reason="start", wake=dict(steps=1), groups=dict(
                tools=dict(replace=["read_file", "load_skill"]), skills=dict(replace=["base", "qa"])))
        if self.main == 2:
            return reply(action="continue", reason="update", wake=dict(steps=1), groups=dict(
                tools=dict(add=[MCP], remove=["read_file"]), skills=dict(remove=["base"])))
        if self.main == 3:
            assert directory["blocked"]["qa"] == "dependency_excluded"
            return reply(action="continue", reason="clear", wake=dict(steps=1), groups=dict(
                tools=dict(replace=[]), skills=dict(replace=[])))
        if self.main == 4:
            assert directory["current"] == {"tools": [], "skills": []}
            return reply(action="assign", reason="delegate", message="check", batches=1, mode="read_only",
                         groups=dict(tools=dict(replace=["load_skill"]), skills=dict(replace=["side"])))
        raise AssertionError(self.wakes)

    def respond_run(self, body):
        instructions = body.get("instructions", "")
        tools = {tool["name"]: tool for tool in body.get("tools", [])}
        last = body["input"][-1]
        if "DOGO_SUPERVISOR_DECISION" in instructions:
            return self.decide(body)
        if "DOGO_TEMPORARY_EXECUTOR" in instructions:
            self.worker += 1
            assert "secret-side" in instructions and "secret-base" not in instructions
            if self.worker == 1:
                assert set(tools) == {"load_skill"}
                assert tools["load_skill"]["parameters"]["properties"]["name"]["enum"] == ["side"]
                return load("side", "worker")
            assert not tools and "secret-side" in last["output"]
            return reply(progress="ok", evidence="1", next="end")
        self.main += 1
        names = set(tools)
        if self.main == 1:
            assert {"read_file", "write_file", "load_skill", "supervisor_report", MCP} <= names
            assert "recall_history" not in names
            return [call("read_file", "start", path="input.txt")]
        assert CONTROL <= names, names
        if self.main == 2:
            assert names == CONTROL | {"read_file", "load_skill"}
            assert all(t in instructions for t in ["secret-qa", "secret-base"])
            assert "secret-side" not in instructions
            assert tools["load_skill"]["parameters"]["properties"]["name"]["enum"] == ["base", "qa"]
            return load("qa", "compound")
        if self.main == 3:
            assert "secret-base" in last["output"] and "secret-qa" in last["output"]
            assert names == CONTROL | {MCP}
            assert "secret-" not in instructions
            return [call(MCP, "lookup")]
        if self.main == 4:
            assert names == CONTROL and "dogo-mcp-7264" in last["output"]
            return [call("write_file", "guessed", path="forbidden.txt", content="no")]
        assert self.main == 5 and self.worker == 2 and names == CONTROL, (self.main, self.worker, names)
        assert "secret-" not in instructions and "not_executed" in last["output"]
        return say("complete")


def check(binary, root, server):
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nGroups")
    project = root / "project"
    for name, text in [
        ("qa", "---\ndescription: verify\nrequires: base\n---\nsecret-qa"),
        ("base", "# secret-base"),
        ("side", "# secret-side"),
        ("broken", "---\nrequires: secret-missing\n---\nsecret-unavailable"),
        ("unauthorized", "---\ndescription: off\n---\nsecret-hidden"),
    ]:
        folder = project / ".agents/skills" / name
        folder.mkdir(parents=True)
        (folder / "SKILL.md").write_text(text)
    (project / "input.txt").write_text("secret-receipt")
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True) as (_, send):
        agent = send("agents")["default_agent_id"]
        tools = f"agents/{agent}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True, write_file=True))
        profile = send(f"agents/{agent}")
        prefs = dict(profile["preferences"], skill_mode="selected", skills=["qa", "base", "side", "broken"])
        send(f"agents/{agent}", "PUT", dict(profile, preferences=prefs))
        config = dict(name="qa", type="stdio", command=sys.executable,
                      args=[str(ROOT / "crates/dogo-mcp/examples/mcp_demo.py")])
        binding = send(f"agents/{agent}/mcp/servers", "POST", config)["servers"][0]
        path = f"agents/{agent}/mcp/servers/{binding['id']}"
        send(path + "/tools", "PATCH", dict(revision=binding["revision"], tools={MCP: True}))
        send(f"agents/{agent}/mcp/servers", "POST", dict(config, name="unassigned"))
        pid = send("projects", "POST", dict(name="test", workspace_root=str(project)))["id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        scenario = server.scenario
        try:
            assert turn(send, chat, "$qa $side secret-input", permission_mode="workspace") == "complete"
        finally:
            assert not scenario.errors, (scenario.errors, scenario.wakes, scenario.main, scenario.worker)
        assert scenario.phases == ["start", "delivery"]
        assert "dogo-mcp-7264" not in json.dumps(scenario.dialogue)
        assert scenario.wakes[-2:] == ["assignment_report", "finish"]
        assert not (project / "forbidden.txt").exists()
        with sqlite3.connect(root / "state.db") as db:
            rows = [json.loads(r[0]) for r in db.execute(
                "SELECT event FROM supervisor_events WHERE json_extract(event,'$.event')='decision' ORDER BY id")]
            assert "secret-" not in json.dumps(rows)
            assert rows[0]["reason"] == "start" and "groups" in rows[0]
            assert db.execute("SELECT status FROM run_steps WHERE name='write_file'").fetchall() == [("not_executed",)]
    print("PASS 临时线与主线工具和技能组、依赖撤回、空组防越权、MCP、正文隔离及调度追踪")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-bundles-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as service:
            service.scenario = Scenario()
            threading.Thread(target=service.serve_forever, daemon=True).start()
            try:
                check(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), service)
            finally:
                service.shutdown()
