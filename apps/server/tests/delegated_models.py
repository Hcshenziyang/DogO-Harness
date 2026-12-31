"""主线请求保持在途。用回环网关和模拟 oMLX 验证运行中讨论的模型目录与真实派单。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading

from agent_dispatch import Dispatch, PRIMARY, reply, wait_discussion
from minimal_acceptance import Model, backend, call, coordinator_data, say, wait_for


ALT = "gateway/audit/lead"  # 与主线同名，只有抵达第二个端口才算选对来源。
CHECKER = "gateway/audit/checker"
LOCAL = "omlx/local"
HIDDEN = "omlx/hidden"
ENABLED = {"lead", "second", ALT, CHECKER, LOCAL}
JOBS = {
    "single": [ALT],
    "parallel": [CHECKER, LOCAL],
    "disabled": [HIDDEN],
    "forged": ["gateway/audit/missing"],
    "invalid group": [ALT, HIDDEN],
    "switch": ["lead"],
    "queued": [LOCAL, LOCAL],
}


class Delegation(Dispatch):
    def respond(self, body):
        assert body["model"] == "lead"
        if "DOGO_DISCUSSION_AGENT" in body["instructions"]:
            self.side_calls += 1
            if self.side_calls == 1:
                return [call("read_file", "before-switch", path="primary")]
            assert self.side_calls == 2 and PRIMARY in json.dumps(body)
            self.b_running.set()
            assert self.release_side.wait(8)
            return say("obsolete")
        if "DOGO_TASK_COORDINATOR" in body["instructions"]:
            data = coordinator_data(body)
            assert data["initial_model"] == data["controller_model"] == data["resources"]["model"] == "lead"
            # second 与主模型视觉能力不同。原主线和调度者不能随独立分工扩大选择范围。
            assert {c["model"] for c in data["resources"]["choices"]} == {"lead"}, data["resources"]
        return super().respond(body)

    def discuss(self, body, data):
        resources = data["resources"]
        assert resources["model"] == "lead"
        assert {c["model"] for c in resources["main_choices"]} == {"lead"}, resources
        question = data["message"]
        revoked = question == "queued" and data["phase"] == "agent_result"
        enabled = ENABLED - {LOCAL} if revoked else ENABLED
        assert {c["model"] for c in resources["choices"]} == enabled, resources
        tools = {t["name"]: t["parameters"]["properties"] for t in body["tools"]}
        assert set(tools["spawn_agent"]["model"]["enum"]) == enabled
        job_fields = tools["parallel_agents"]["jobs"]["items"]["properties"]
        assert set(job_fields["model"]["enum"]) == enabled
        if question in ("move worker", "move main"):
            if data["phase"] == "action_result":
                assert question == "move main" and data["receipt"]["status"] == "rejected"
                return reply("rejected")
            if question == "move main":
                return [call("adjust_resources", "bad", agent_id="main", model=ALT, reason="out of scope")]
            return [call("adjust_resources", "switch", agent_id=str(self.worker), model=ALT,
                         reason="another review", answer="changed")]
        models = JOBS[question]
        if data["phase"] == "action_result":
            receipt = data["receipt"]
            assert not data["agent_results"] and not ENABLED.issuperset(models), data
            assert receipt["status"] == "rejected" and receipt["executed"] is False, receipt
            return reply("rejected")
        if data["phase"] == "agent_result":
            results = data["agent_results"]
            assert ENABLED.issuperset(models) and len(results) == len(models), results
            if revoked:
                assert sorted(r["status"] for r in results) == ["completed", "failed"], results
                return reply("revoked before dispatch")
            assert all(r["status"] == "completed" and not r["blocked"] for r in results), results
            if question == "switch":
                assert results[0]["model"] == ALT and not results[0]["evidence"], results
                assert next(a for a in data["agents"] if a["id"] == self.worker)["model"] == ALT
            assert {r["report"] for r in results} == {"checked " + m.split("/")[-1] for m in models}
            return reply("complete")
        jobs = [dict(message=f"{question} check {i}", model=model) for i, model in enumerate(models)]
        if len(jobs) == 1:
            return [call("spawn_agent", "one", reason="independent review", **jobs[0])]
        return [call("parallel_agents", "group", jobs=jobs)]


class Workers:
    def __init__(self):
        self.errors = []
        self.calls = []
        self.occupied = threading.Event()
        self.release = threading.Event()

    def respond(self, body):
        assert PRIMARY not in json.dumps(body)
        local = "messages" in body
        if local:
            system, task = body["messages"]
            prompt = system["content"]
        else:
            task = body["input"][0]
            assert all(row.get("role") == "user" for row in body["input"])
            assert "before-switch" not in json.dumps(body)
            prompt = body["instructions"]
        assert "DOGO_DISCUSSION_AGENT" in prompt and task["role"] == "user"
        model = body["model"]
        assignment = json.loads(task["content"])["check"]
        self.calls.append((assignment.split()[0] if assignment.startswith("queued ") else assignment, model, local))
        if assignment.startswith("queued "):
            self.occupied.set()
            assert self.release.wait(8)
        report = json.dumps(dict(report="checked " + model, blocked=False))
        if local:
            return {"choices": [{"message": {"role": "assistant", "content": report}}]}
        return say(report)


def trial(binary, root, main, side):
    state = main.scenario = Delegation("models")
    workers = side.scenario = Workers()
    env = dict(LLM_PROVIDERS="Audit", LLM_AUDIT_API_KEY="audit-fixture", LLM_AUDIT_MODELS="lead,checker",
               LLM_AUDIT_API_URL=f"http://127.0.0.1:{side.server_port}/v1/responses",
               DOGO_OMLX_MODEL="local", DOGO_OMLX_MODELS="hidden", DOGO_OMLX_PORT=str(side.server_port),
               DOGO_VISION_MODELS=f"second,{CHECKER}")
    workspace = root / "project"
    workspace.mkdir()
    (workspace / "primary").write_text(PRIMARY)
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nModel delegation test")
    with backend(binary, root, main.server_port, "minimal", supervisor=True, concurrency=4,
                 model_env=env) as (_, send):
        assert {m["id"] for m in send("models")["models"]} == ENABLED | {HIDDEN}
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True))
        pid = send("projects", "POST", dict(name="trial", workspace_root=str(workspace)))["id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        run = send(chat + "/turns", "POST", dict(message="Inspect primary", permission_mode="read_only",
                                                  inference=dict(model="lead")))["run_id"]
        try:
            assert state.a_running.wait(8), state.errors
            # 主线启动后再隐藏，确保讨论候选和派工校验都读取最新设置。
            send("model-sources", "PUT", dict(id="omlx", exposed=[LOCAL]))
            assert {m["id"] for m in send("models")["models"]} == ENABLED
            endpoint = f"{chat}/turns/{run}/discuss"
            send(endpoint, "POST", dict(message="move main"))
            assert wait_discussion(send, chat, "move main", lambda r: r["status"] == "answered")["answer"] == "rejected"
            for question, models in JOBS.items():
                if question == "queued":
                    send("model-concurrency", "PUT", {"sources": {"omlx": 1}})
                send(endpoint, "POST", dict(message=question))
                if question == "switch":
                    assert state.b_running.wait(6), state.errors
                    state.worker = wait_discussion(send, chat, question, lambda r: r.get("agents"))["agents"][0]["id"]
                    send(endpoint, "POST", dict(message="move worker"))
                    assert wait_discussion(send, chat, "move worker", lambda r: r["status"] == "answered")["answer"] == "changed"
                if question == "queued":
                    # 两项分工都已登记，同一来源只有一个名额。第二项等待时撤销披露。
                    assert workers.occupied.wait(6), (workers.calls, state.errors)
                    wait_discussion(send, chat, question, lambda r: len(r.get("agents", [])) == 2)
                    send("model-sources", "PUT", dict(id="omlx", exposed=[]))
                    workers.release.set()
                row = wait_discussion(send, chat, question, lambda r: r["status"] != "pending")
                assert not state.errors and not workers.errors, (state.errors, workers.errors)
                valid = ENABLED.issuperset(models)
                expected = "revoked before dispatch" if question == "queued" else ("complete" if valid else "rejected")
                assert row["answer"] == expected, row
                assert len(row.get("agents", [])) == (len(models) if valid else 0), row
                assert send(chat + "/progress")["turns"][0]["running_model"] == "lead"
        finally:
            workers.release.set()
            state.release_side.set()
            state.release_main.set()
        wait_for(send, chat, lambda p: not p["turns"])
        assert not state.errors and not workers.errors, (state.errors, workers.errors)
        assert state.phases == ["start", "delivery"] and state.main_calls == 2
        assert send(chat + "/runs")["runs"][-1]["status"] == "succeeded"
        assert send(chat + "/messages")["messages"][-1]["content"] == "main delivered"
        assert sorted(workers.calls) == [
            ("parallel check 0", "checker", False),
            ("parallel check 1", "local", True),
            ("queued", "local", True),
            ("single check 0", "lead", False),
            ("switch check 0", "lead", False),
        ], workers.calls
    print("PASS independent model selection, atomic rejection and unchanged primary route")


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as main, ThreadingHTTPServer(("127.0.0.1", 0), Model) as side:
        for server in (main, side):
            threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            with tempfile.TemporaryDirectory(prefix="dogo-delegated-models-") as folder:
                trial(Path(sys.argv[1]).resolve(), Path(folder).resolve(), main, side)
        finally:
            main.shutdown()
            side.shutdown()
