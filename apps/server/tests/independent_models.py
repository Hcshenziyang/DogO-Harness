"""本地 Responses 回环。三个网关提供同名模型，按实际 HTTP 路径核对每个角色使用的连接。"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import sqlite3
from pathlib import Path
import sys
import tempfile
import threading

from autonomous_resources import FRAME
from minimal_acceptance import backend, call, control, coordinator_data, say, turn


BLUE = "gateway/blue/lead"
GREEN = "gateway/green/lead"
HIDDEN = "omlx/disabled"
CLI = "cli/workbuddy"
SINGLE = {
    "assign-direct": ("assign_agent", BLUE),
    "assign-resources": ("assign_agent", GREEN),
    "review-direct": ("review_agent", GREEN),
    "review-resources": ("review_agent", BLUE),
    "image-direct": ("assign_agent", GREEN),
    "text-direct": ("review_agent", CLI),
}
REJECT = ("controller-cross-source", "controller-same-source", "hidden-worker", "hidden-main", "image-main")
MAIN = ("main-cross-source", "main-switch", "main-text")


class Gateway(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        scenario = self.server.scenario
        try:
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            route, key = {
                "/v1/responses": ("lead", "fixture"),
                "/blue/responses": (BLUE, "blue-fixture"),
                "/green/responses": (GREEN, "green-fixture"),
            }[self.path]
            assert self.headers.get("Authorization") == "Bearer " + key, self.path
            assert body["model"] == "lead", (self.path, body["model"])
            output = scenario.respond(route, body)
        except Exception as error:
            scenario.errors.append(repr(error))
            output = []
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps({"output": output}).encode())


class Scenario:
    def __init__(self, case):
        self.case = case
        self.errors = []
        self.phases = []
        self.workers = []
        self.main = []

    def plan(self):
        if self.case in SINGLE:
            tool, model = SINGLE[self.case]
            options = dict(model=model) if self.case.endswith("-direct") else dict(resources=dict(model=model))
            if tool == "assign_agent":
                options["mode"] = "read_only"
            return control(tool, message=self.case, batches=1, **options)
        if self.case == "parallel":
            jobs = [dict(id=name, message=name, model=model, mode="read_only", batches=1)
                    for name, model in (("left", BLUE), ("right", GREEN))]
            return control("parallel_agents", jobs=jobs, parallelism=2)
        if self.case in MAIN:
            target = CLI if self.case == "main-text" else BLUE
            supervision = "supervised" if self.case == "main-switch" else "simple"
            return control("execute_agent", message=self.case, resources=dict(model=target), supervision=supervision)
        if self.case in ("hidden-main", "image-main"):
            return control("execute_agent", message="must not execute",
                           resources=dict(model=HIDDEN if self.case == "hidden-main" else GREEN))
        if self.case in ("controller-cross-source", "controller-same-source"):
            return control("execute_agent", message="must not execute",
                           controller_model=GREEN if self.case == "controller-cross-source" else "second")
        assert self.case == "hidden-worker"
        return control("assign_agent", message="must not execute", model=HIDDEN, mode="read_only", batches=1)

    def coordinate(self, body):
        data = coordinator_data(body)
        phase = data["phase"]
        self.phases.append(phase)
        if self.case == "main-cross-source":
            assert "private-notice" in json.dumps(data["notifications"])
        resources = data["resources"]
        assert data["initial_model"] == "lead" and "controller_model" not in data, data
        assert "controller_model" not in body["instructions"] and "controller_model" not in json.dumps(body["tools"])
        assert "old-private-result" not in json.dumps(body)
        expected = {"main-cross-source": BLUE, "main-switch": GREEN, "main-text": CLI}
        assert resources["model"] == (expected.get(self.case, "lead") if phase == "delivery" else "lead"), data
        primary = {choice["model"] for choice in resources["choices"]}
        independent = {choice["model"] for choice in resources["independent_choices"]}
        if self.case in ("image-direct", "image-main"):
            assert primary == {"lead"}, primary
        else:
            assert primary == independent, primary
        assert {BLUE, GREEN, CLI} <= independent and HIDDEN not in independent, independent
        assert next(c for c in resources["independent_choices"] if c["model"] == CLI)["tools"] is False
        if phase == "start":
            if body["input"][-1]["type"] == "function_call_output":
                # 调度工具参数被拒绝会返回一次纠错机会，不能已经发出了执行请求。
                receipt = json.loads(body["input"][-1]["output"])
                assert self.case in REJECT and receipt["status"] == "failed", (self.case, receipt)
                assert receipt["executed"] is False and receipt["error"], receipt
                return say("rejected")
            return self.plan()
        assert self.case not in REJECT, (self.case, phase)
        if phase == "report":
            if self.case == "parallel":
                assert {r["id"]: r["status"] for r in data["reports"]} == {"left": "done", "right": "done"}
            else:
                assert data["report"]["progress"] == "checked", data["report"]
            # 不再显式选择主执行模型，验证上一分工的选择不会写入主线。
            return control("execute_agent", message="confirm on the main executor")
        assert phase == "delivery" and data["result"] == "confirmed", data
        return say("delivered")

    def respond(self, route, body):
        if route != "lead":
            assert "private-notice" not in json.dumps(body)
        prompt = body["instructions"]
        if "DOGO_TEMPORARY_EXECUTOR" in prompt or "DOGO_INDEPENDENT_REVIEW" in prompt:
            assert "base64," not in json.dumps(body) and "dogo_images" not in json.dumps(body)
            task = json.loads(body["input"][0]["content"])["check"].splitlines()[0]
            kind = "review_agent" if "DOGO_INDEPENDENT_REVIEW" in prompt else "assign_agent"
            self.workers.append((task, kind, route))
            return say(json.dumps(dict(progress="checked", evidence="complete", next="none")))
        if "DOGO_TASK_COORDINATOR" in prompt:
            assert route == "lead", (self.case, route)
            return self.coordinate(body)
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            assert self.case == "main-switch" and route == "lead"
            wake = json.loads(body["input"][-1]["content"])
            assert "old-private-result" not in json.dumps(body)
            if wake["cause"] == "first_tools":
                return say(json.dumps(dict(action="continue", reason="change provider", resources=dict(model=GREEN))))
            assert wake["cause"] == "finish", wake
            return say(json.dumps(dict(action="accept", reason="done")))
        if self.case == "main-switch" and route == BLUE:
            assert not self.main
            self.main.append(route)
            return [call("read_file", "private-call", path="private-input")]
        if self.case == "main-switch":
            assert route == GREEN and self.main == [BLUE], route
            raw = json.dumps(body)
            assert "main-switch" in raw and "old-private-result" not in raw and "private-call" not in raw
            assert all(m.get("type") not in ("function_call", "function_call_output") for m in body["input"])
        else:
            assert route == (BLUE if self.case == "main-cross-source" else "lead"), (self.case,route)
        if self.case == "image-direct":
            assert FRAME in json.dumps(body), "主线的图片仍应送到原模型"
        self.main.append(route)
        return say("confirmed")

    def verify(self, run):
        assert not self.errors, self.errors
        if self.case in REJECT:
            assert self.phases == ["start", "start"] and not self.main and not self.workers
            expected = []
        elif self.case in MAIN:
            routes = {"main-cross-source": [BLUE], "main-switch": [BLUE, GREEN], "main-text": []}
            assert self.phases == ["start", "delivery"] and self.main == routes[self.case], (self.phases,self.main)
            assert {s["usage"]["model"] for s in run["steps"] if s["name"] == "supervisor_dialogue"} == {"lead"}
            assert [s["usage"]["model"] for s in run["steps"] if s["kind"] == "model"] == (self.main or [CLI])
            expected = []
        else:
            assert self.phases == ["start", "report", "delivery"] and self.main == ["lead"], self.phases
            expected = ([("left", "assign_agent", BLUE), ("right", "assign_agent", GREEN)]
                        if self.case == "parallel" else [(self.case, *SINGLE[self.case])])
        assert sorted(self.workers) == [item for item in expected if item[2] != CLI], self.workers
        charged = [s["usage"]["model"] for s in run["steps"]
                   if s["name"] in ("supervisor_assignment", "supervisor_review")]
        assert sorted(charged) == sorted(item[2] for item in expected), charged
        print("PASS independent models", self.case, flush=True)


def check(binary, root, server):
    policy = root / "supervisor/POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nLocal routing test")
    port = server.server_port
    cli = root / "text-only"
    cli.write_text("""#!/usr/bin/env python3
import json, sys
if sys.argv[1:] == ["--help"]:
    sys.exit(0)
assert sys.argv[sys.argv.index("--tools") + 1] == ""
prompt = sys.stdin.read()
if "DOGO_INDEPENDENT_REVIEW" in prompt:
    assert "text-direct" in prompt
    result = "checked"
else:
    assert "main-text" in prompt and "DOGO_TASK_COORDINATOR" not in prompt
    result = "confirmed"
print(json.dumps(dict(result=result, is_error=False)))
""")
    cli.chmod(0o700)
    env = dict(LLM_PROVIDERS="Blue,Green", DOGO_VISION_MODELS=f"lead,{GREEN}",
               DOGO_OMLX_MODEL="disabled", DOGO_OMLX_PORT=str(port), DOGO_WORKBUDDY_CLI=str(cli))
    for name in ("blue", "green"):
        prefix = "LLM_" + name.upper()
        env[prefix + "_API_KEY"] = name + "-fixture"
        env[prefix + "_API_URL"] = f"http://127.0.0.1:{port}/{name}/responses"
        env[prefix + "_MODELS"] = "lead"
    with backend(binary, root, port, "minimal", supervisor=True, model_env=env) as (_, send):
        agent = "agents/" + str(send("agents")["default_agent_id"])
        send(agent, "PUT", dict(send(agent), model="lead"))
        assert HIDDEN in {m["id"] for m in send("models")["models"]}
        send("model-sources", "PUT", dict(id="omlx", exposed=[]))
        assert HIDDEN not in {m["id"] for m in send("models")["models"]}
        send(agent+"/tools", "PUT", dict(send(agent+"/tools"), read_file=True))
        folder = root/"project"
        folder.mkdir()
        (folder/"private-input").write_text("old-private-result")
        pid = send("projects","POST",dict(name="testing",workspace_root=str(folder)))["id"]
        for case in (*SINGLE, "parallel", *MAIN, *REJECT):
            server.scenario = scenario = Scenario(case)
            chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
            if case == "main-cross-source":
                # 即使未编入自动计划插件，也能检查已授权给原会话的通知边界。
                with sqlite3.connect(root / "state.db") as db:
                    db.execute("""INSERT INTO session_deliveries
                        (source,stable_key,request_hash,chat,project,agent,body,state)
                        VALUES('test','notice',X'00',?,?,?,'private-notice','pending')""",
                        (int(chat.split("/")[-1]), pid, send("agents")["default_agent_id"]))
            try:
                options = dict(images=[FRAME.split(",")[1]]) if case in ("image-direct","image-main") else {}
                result = turn(send, chat, case, permission_mode="read_only", **options)
            finally:
                assert not scenario.errors, (case, scenario.errors)
            assert result == ("rejected" if case in REJECT else "delivered"), (case, result)
            assert send(agent)["model"] == "lead"
            trace = send(chat + "/runs")["runs"][0]
            if case == "main-switch":
                assert any(s.get("call_id") == "private-call" and s["status"] == "completed" for s in trace["steps"])
            scenario.verify(trace)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-independent-models-") as temp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Gateway) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                check(Path(sys.argv[1]).resolve(), Path(temp).resolve(), server)
            finally:
                server.shutdown()
