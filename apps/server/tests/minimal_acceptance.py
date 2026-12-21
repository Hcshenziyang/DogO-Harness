"""在隔离数据中验证 Full → Minimal → Full 的历史、权限和基础运行。

用法: python3 -B apps/server/tests/minimal_acceptance.py MINIMAL_BINARY FULL_BINARY
两份程序均由调用方预先构建。此测试会启动本地模拟模型和临时 MCP 进程。
"""
import argparse
from contextlib import contextmanager
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from urllib.request import Request, urlopen

from parallel_flow import Model, call, say

ROOT = Path(__file__).resolve().parents[3]


class Fixture:
    def __init__(self):
        self.calls = []
        self.errors = []
        self.worker_entered = threading.Event()
        self.worker_release = threading.Event()
        self.hold_entered = threading.Event()
        self.hold_release = threading.Event()
        self.read_entered = threading.Event()
        self.read_release = threading.Event()
        self.stream_entered = threading.Event()
        self.stream_release = threading.Event()
        self.cap_lock = threading.Lock()
        self.cap_entered = threading.Event()
        self.cap_release = threading.Event()
        self.cap_active = 0
        self.cap_peak = 0
        self.cap_calls = 0

    def respond(self, body):
        self.calls.append(body)
        last = body["input"][-1]
        model = body["model"]
        if model == "blocked":
            self.worker_entered.set()
            if not self.worker_release.wait(20):
                raise AssertionError("等待工作流释放超时")
            return say("worker-result")
        if last.get("type") == "function_call_output":
            output = last["output"]
            if last["call_id"] == "conflict-read":
                self.read_entered.set()
                if not self.read_release.wait(15):
                    raise AssertionError("等待文件变更超时")
                return [call("write_file", "conflict-write", path="shared.txt", content="unexpected")]
            return say(output)
        text = last.get("content", "")
        if text == "consult":
            return [call("delegate_task", "basic", agent_id=self.worker, task="read only")]
        if text == "hold":
            self.hold_entered.set()
            if not self.hold_release.wait(15):
                raise AssertionError("等待队列释放超时")
        if text.startswith("cap-"):
            with self.cap_lock:
                self.cap_calls += 1
                self.cap_active += 1
                self.cap_peak = max(self.cap_peak, self.cap_active)
                if self.cap_calls >= 2:
                    self.cap_entered.set()
            try:
                if not self.cap_release.wait(15):
                    raise AssertionError("等待并发测试释放超时")
            finally:
                with self.cap_lock:
                    self.cap_active -= 1
        if text.startswith("CMD "):
            return [call("run_command", "command", command=text[4:])]
        if text == "read":
            return [call("read_file", "read", path="shared.txt")]
        if text == "outside":
            return [call("write_file", "outside", path="../second/shared.txt", content="unexpected")]
        if text == "conflict":
            return [call("read_file", "conflict-read", path="shared.txt")]
        if text == "skill":
            return [dict(type="function_call", name="load_skill", call_id="skill", arguments=json.dumps(dict(name="qa")))]
        if text == "mcp":
            return [call("mcp__qa__demo_code", "mcp")]
        return say("reply:" + text)


class StreamingModel(Model):
    """按 Responses SSE 协议分段返回正文，其他请求沿用真实工具调用夹具。"""

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        state = self.server.scenario
        last = body["input"][-1]
        if last.get("content") in ("stream-show", "stream-first", "stream-cancel"):
            state.calls.append(body)
            prefix = {"stream-show": "stream", "stream-first": "before-steer",
                      "stream-cancel": "before-cancel"}[last["content"]]
            final = prefix + "-done"
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            delta = dict(type="response.output_text.delta", delta=prefix)
            self.wfile.write(("data: " + json.dumps(delta) + "\n\n").encode())
            self.wfile.flush()
            state.stream_entered.set()
            if not state.stream_release.wait(15):
                state.errors.append("等待流式输出释放超时")
                return
            try:
                delta = dict(type="response.output_text.delta", delta="-done")
                self.wfile.write(("data: " + json.dumps(delta) + "\n\n").encode())
                completed = dict(type="response.completed", response=dict(output=say(final)))
                self.wfile.write(("data: " + json.dumps(completed) + "\n\n").encode())
            except (BrokenPipeError, ConnectionResetError):
                pass
            return
        try:
            output = state.respond(body)
        except Exception as exc:
            state.errors.append(repr(exc))
            output = []
        try:
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps({"output": output}).encode())
        except (BrokenPipeError, ConnectionResetError):
            pass


@contextmanager
def backend(binary, root, port, features):
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("DOGO_", "LLM_", "PYTHON"))}
    env.update(
        HOME=str(root), PATH=os.defpath, NO_PROXY="127.0.0.1", no_proxy="127.0.0.1",
        LLM_API_URL=f"http://127.0.0.1:{port}/v1/responses", LLM_API_KEY="fixture",
        LLM_MODEL="lead", LLM_MODELS="second,blocked",
        DOGO_DB_PATH=str(root / "state.db"),
        DOGO_DEFAULT_WORKSPACE=str(root / "ordinary"),
        DOGO_DOCUMENTS_DIR=str(root / "docs"),
        DOGO_CHATGPT_DIR=str(root / "auth"),
        DOGO_FEATURES=features,
        DOGO_MAX_MODEL_CONCURRENCY="2",
    )
    proc = subprocess.Popen([str(binary), "--stdio"], cwd=root, env=env, text=True,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    errors = []
    reader = threading.Thread(target=lambda: errors.extend(proc.stderr), daemon=True)
    reader.start()

    def send(path, method="GET", body=None, *, error=False):
        assert proc.poll() is None, (path, proc.returncode, "".join(errors[-20:]))
        print(json.dumps(dict(path=path, method=method, body=body or {})),
              file=proc.stdin, flush=True)
        assert select.select([proc.stdout], [], [], 15)[0], (path, "".join(errors[-20:]))
        line = proc.stdout.readline()
        assert line, (path, proc.poll(), "".join(errors[-20:]))
        result = json.loads(line)
        assert ("error" in result) == error, (path, result)
        return result

    try:
        yield proc, send
    finally:
        if proc.poll() is None:
            proc.stdin.close()
            try:
                assert proc.wait(timeout=10) == 0, (proc.returncode, "".join(errors[-20:]))
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise
        else:
            proc.stdin.close()
        reader.join(timeout=5)
        proc.stdout.close()
        proc.stderr.close()


def wait_for(send, chat, test, timeout=12):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        progress = send(chat + "/progress")
        if test(progress):
            return progress
        time.sleep(.025)
    raise AssertionError((chat, progress))


def turn(send, chat, text, **options):
    receipt = send(chat + "/turns", "POST", dict(message=text, **options))
    wait_for(send, chat, lambda p: not p["turns"])
    run = next(r for r in send(chat + "/runs")["runs"] if r["id"] == receipt["run_id"])
    assert run["status"] == "succeeded", run
    messages = send(chat + "/messages")["messages"]
    return messages[-1]["content"]


def pending(send, chat, command):
    receipt = send(chat + "/turns", "POST", {"message": "CMD " + command})
    progress = wait_for(send, chat, lambda p: any(
        t["id"] == receipt["run_id"] and t.get("command", {}).get("pending")
        for t in p["turns"]))
    entry = next(t for t in progress["turns"] if t["id"] == receipt["run_id"])
    base = chat + "/turns/" + str(receipt["run_id"])
    return receipt["run_id"], base + "/commands/" + str(entry["command"]["id"])


def history(send, chat):
    return [(m["role"], m["content"]) for m in send(chat + "/messages")["messages"]]


def acceptance(minimal, full, root, server):
    fixture = server.scenario
    first, second = root / "first", root / "second"
    first.mkdir()
    second.mkdir()
    (first / "shared.txt").write_text("first-version")
    (second / "shared.txt").write_text("second-version")
    skill = first / ".agents/skills/qa"
    skill.mkdir(parents=True)
    (skill / "SKILL.md").write_text("---\nname: qa\ndescription: test\n---\nqa-skill-content\n")

    with backend(full, root, server.server_port, "full") as (proc, send):
        agent = send("agents", "POST", {"name": "acceptance", "model": "lead"})["id"]
        worker = send("agents", "POST", {"name": "worker", "model": "blocked"})["id"]
        policy_path = f"agents/{agent}/tools"
        send(policy_path, "PUT", dict(send(policy_path), read_file=True, write_file=True,
                                      run_command=True, delegate_task=True))
        worker_path = f"agents/{worker}/tools"
        send(worker_path, "PUT", dict(send(worker_path), read_file=True))
        agent_path = f"agents/{agent}"
        profile = send(agent_path)
        workflow = [dict(agent_id=worker, task="block until interrupted", read_only=True)]
        prefs = dict(profile["preferences"], teammates=[worker], workflow=workflow,
                     skill_mode="pinned", skills=["qa"])
        send(agent_path, "PUT", dict(profile, preferences=prefs,
                                      memory="private-memory-boundary"))
        projects = [send("projects", "POST", dict(name=name, workspace_root=str(path)))["id"]
                    for name, path in (("first", first), ("second", second))]
        chats = ["conversations/" + str(send("conversations", "POST",
                 dict(agent_id=agent, project_id=pid))["id"]) for pid in projects]
        chat = chats[0]
        assert turn(send, chat, "baseline-one") == "reply:baseline-one"
        assert turn(send, chat, "baseline-two", inference={"model": "second"}) == "reply:baseline-two"
        assert [request["model"] for request in fixture.calls[-2:]] == ["lead", "second"]
        assert send(agent_path)["model"] == "lead"
        assert "private-memory-boundary" in json.dumps(fixture.calls[-1])
        assert history(send, chat) == [
            ("user", "baseline-one"), ("assistant", "reply:baseline-one"),
            ("user", "baseline-two"), ("assistant", "reply:baseline-two")]
        workflow_root = root / "workflow"
        workflow_root.mkdir()
        workflow_project = send("projects", "POST",
                                dict(name="workflow", workspace_root=str(workflow_root)))["id"]
        paused_chat = "conversations/" + str(send("conversations", "POST",
                      dict(agent_id=agent, project_id=workflow_project))["id"])
        paused_workflow = send(paused_chat + "/turns", "POST",
                               dict(message="old paused workflow", workflow=True))["run_id"]
        assert fixture.worker_entered.wait(10), (fixture.errors, fixture.calls)
        send(paused_chat + f"/runs/{paused_workflow}/pause", "POST")
        fixture.worker_release.set()
        wait_for(send, paused_chat, lambda p: not p["turns"])
        paused_record = next(r for r in send(paused_chat + "/runs")["runs"]
                             if r["id"] == paused_workflow)
        assert paused_record["status"] == "paused", paused_record
        paused_graph = send(paused_chat + f"/runs/{paused_workflow}/graph")["nodes"]
        assert len(paused_graph) == 1, paused_graph
        fixture.worker_entered.clear()
        fixture.worker_release.clear()
        job = send("tasks", "POST", dict(chat=int(chat.split("/")[-1]), agent_id=agent,
                                         message="never-trigger", start=int(time.time()) + 3600))["id"]
        workflow_chat = "conversations/" + str(send("conversations", "POST",
                        dict(agent_id=agent, project_id=workflow_project))["id"])
        run = send(workflow_chat + "/turns", "POST",
                   dict(message="old workflow", workflow=True))["run_id"]
        assert fixture.worker_entered.wait(10), (fixture.errors, fixture.calls)
        proc.kill()
        proc.wait(timeout=5)
        fixture.worker_release.set()

    with backend(minimal, root, server.server_port, "minimal") as (_, send):
        caps = send("capabilities")
        assert caps["features"] == [] and caps["plugins"] == [], caps
        assert history(send, chat) == [
            ("user", "baseline-one"), ("assistant", "reply:baseline-one"),
            ("user", "baseline-two"), ("assistant", "reply:baseline-two")]
        assert send(agent_path)["preferences"]["workflow"] == workflow
        old_run = next(r for r in send(workflow_chat + "/runs")["runs"] if r["id"] == run)
        assert old_run["status"] == "interrupted", old_run
        before = len(fixture.calls)
        send(workflow_chat + f"/runs/{run}/resume", "POST", {}, error=True)
        paused_record = next(r for r in send(paused_chat + "/runs")["runs"]
                             if r["id"] == paused_workflow)
        assert paused_record["status"] == "paused", paused_record
        paused_route = paused_chat + f"/runs/{paused_workflow}"
        assert send(paused_route + "/graph")["nodes"] == paused_graph
        agents_before = send("agents")["agents"]
        send(paused_route + "/graph", "POST",
             {"action": "stop", "id": paused_graph[0]["id"], "revision": paused_graph[0]["revision"]},
             error=True)
        send(paused_route + "/skill", error=True)
        send(paused_route + f"/graph/{paused_graph[0]['id']}/promote", "POST",
             {"name": "unauthorized", "revision": paused_graph[0]["revision"]}, error=True)
        assert send("agents")["agents"] == agents_before
        assert any(item["id"] == job for item in send("tasks")["jobs"])
        send(paused_route + "/resume", "POST", {}, error=True)
        send(workflow_chat + "/turns", "POST", {"message": "blocked workflow", "workflow": True}, error=True)
        send("tasks", "POST", dict(chat=int(chat.split("/")[-1]), agent_id=agent,
                                  message="blocked task"), error=True)
        # 在独立测试库中把任务设为已到期，覆盖关闭期间的调度器轮询。
        with sqlite3.connect(root / "state.db") as db:
            db.execute("UPDATE schedules SET due=? WHERE id=?", (int(time.time()) - 1, job))
        time.sleep(1.5)
        assert len(fixture.calls) == before, fixture.calls[before:]
        with sqlite3.connect(root / "state.db") as db:
            assert db.execute("SELECT last_run FROM schedules WHERE id=?", (job,)).fetchone() == (None,)
        assert turn(send, chat, "minimal-next") == "reply:minimal-next"
        assert len(fixture.calls) == before + 1
        assert "private-memory-boundary" not in json.dumps(fixture.calls[-1])
        optional_tools = {"plan_tasks", "review_changes",
                          "memory_update", "read_memory", "write_memory",
                          "start_service", "service_output", "stop_service"}
        assert not (optional_tools & {tool["name"] for tool in fixture.calls[-1]["tools"]})
        assert "delegate_task" in {tool["name"] for tool in fixture.calls[-1]["tools"]}
        fixture.worker = worker
        receipt = json.loads(turn(send, chat, "consult"))
        assert receipt["agent_id"] == worker and receipt["result"] == "worker-result", receipt
        assert [r["model"] for r in fixture.calls[-3:]] == ["lead", "blocked", "lead"]
        assert fixture.calls[-2]["input"][-1]["content"] == "read only"
        print("PASS minimal fixed assistant delegation without workflow plugins", flush=True)
        print("PASS C1 conversation and model switch; old history survives Full → Minimal", flush=True)
        print("PASS C6 old schedule and interrupted or paused workflows do not execute while disabled", flush=True)

        assert turn(send, chats[0], "read") == "first-version"
        assert turn(send, chats[1], "read") == "second-version"
        denied = json.loads(turn(send, chats[0], "outside"))
        assert "error" in denied and (second / "shared.txt").read_text() == "second-version"
        receipt = send(chat + "/turns", "POST", {"message": "conflict"})
        assert fixture.read_entered.wait(10), fixture.errors
        (first / "shared.txt").write_text("external-version")
        fixture.read_release.set()
        wait_for(send, chat, lambda p: not p["turns"])
        current = send(chat + "/runs")["runs"][-1]
        assert current["id"] == receipt["run_id"] and current["status"] == "succeeded", current
        result = json.loads(send(chat + "/messages")["messages"][-1]["content"])
        assert "error" in result and (first / "shared.txt").read_text() == "external-version", result
        print("PASS C3 two project roots, traversal rejection and external edit conflict", flush=True)

        for decision in ("deny", "allow", "revoke"):
            if decision == "revoke":
                command = "printf forbidden >> forbidden.txt"
            elif decision == "allow":
                command = "printf once >> approved.txt"
            else:
                command = "printf forbidden >> forbidden.txt"
            run_id, approval = pending(send, chat, command)
            if decision == "revoke":
                send(policy_path, "PUT", dict(send(policy_path), run_command=False))
            send(approval, "POST", {"allow": decision != "deny"})
            wait_for(send, chat, lambda p: not p["turns"])
            result = json.loads(send(chat + "/messages")["messages"][-1]["content"])
            if decision == "allow":
                assert result.get("success") is True and result.get("exit_code") == 0, result
                assert (first / "approved.txt").read_text() == "once"
            else:
                assert result["status"] == "not_executed", result
                assert not (first / "forbidden.txt").exists()
            steps = next(r for r in send(chat + "/runs")["runs"] if r["id"] == run_id)["steps"]
            command_step, = [step for step in steps if step["name"] == "run_command"]
            assert command_step["status"] == ("completed" if decision == "allow" else "not_executed")
            if decision == "allow":
                assert json.loads(command_step["detail"])["approval"] == "manual"
        print("PASS C2 approval, denial, revocation and one execution", flush=True)

        send(policy_path, "PUT", dict(send(policy_path), run_command=True))
        paused_id, approval = pending(send, chat, "printf once >> paused.txt")
        paused_path = chat + f"/runs/{paused_id}"
        send(paused_path + "/pause", "POST")
        send(approval, "POST", {"allow": True})
        wait_for(send, chat, lambda p: not p["turns"])
        paused = next(r for r in send(chat + "/runs")["runs"] if r["id"] == paused_id)
        assert paused["status"] == "paused", paused
        assert (first / "paused.txt").read_text() == "once"
        send(paused_path + "/resume", "POST")
        wait_for(send, chat, lambda p: not p["turns"])
        resumed = next(r for r in send(chat + "/runs")["runs"] if r["id"] == paused_id)
        assert resumed["status"] == "succeeded", resumed
        assert sum(step["name"] == "run_command" for step in resumed["steps"]) == 1
        assert (first / "paused.txt").read_text() == "once"
        print("PASS C4 pause and resume without repeating an approved command", flush=True)

        assert "qa-skill-content" in turn(send, chat, "skill")
        config = dict(name="qa", type="stdio", command=sys.executable,
                      args=[str(ROOT / "crates/dogo-mcp/examples/mcp_demo.py")])
        binding = send(f"agents/{agent}/mcp/servers", "POST", config)["servers"][0]
        mcp_path = f"agents/{agent}/mcp/servers/{binding['id']}"
        tool = "mcp__qa__demo_code"
        send(mcp_path + "/tools", "PATCH", {"revision": binding["revision"], "tools": {tool: True}})
        assert "dogo-mcp-7264" in turn(send, chat, "mcp")
        server_info = send(f"agents/{agent}/mcp/servers")["servers"][0]
        send(mcp_path + "/tools", "PATCH", {"revision": server_info["revision"], "tools": {tool: False}})
        denied = json.loads(turn(send, chat, "mcp"))
        assert "error" in denied, denied
        assert "qa-skill-content" in turn(send, chat, "skill")
        send(policy_path, "PUT", dict(send(policy_path), read_file=False))
        skill_denied = json.loads(turn(send, chat, "skill"))
        assert "error" in skill_denied, skill_denied
        assert (skill / "SKILL.md").read_text().endswith("qa-skill-content\n")
        send(policy_path, "PUT", dict(send(policy_path), read_file=True))
        assert "qa-skill-content" in turn(send, chat, "skill")
        print("PASS C5 ordinary Skill and MCP authorization with plugins absent", flush=True)

        receipt = send(chat + "/turns", "POST", {"message": "hold"})
        assert fixture.hold_entered.wait(10), fixture.errors
        queued = send(chat + "/turns", "POST", {"message": "queued"})
        progress = wait_for(send, chat, lambda p: len(p["turns"]) == 2)
        assert [t["status"] for t in progress["turns"]] == ["running", "queued"], progress
        assert turn(send, chats[1], "other-chat") == "reply:other-chat"
        send(chat + "/turns/" + str(queued["run_id"]), "DELETE")
        fixture.hold_release.set()
        wait_for(send, chat, lambda p: not p["turns"])
        entries = {r["id"]: r for r in send(chat + "/runs")["runs"]}
        assert entries[receipt["run_id"]]["status"] == "succeeded"
        assert entries[queued["run_id"]]["status"] == "cancelled"
        assert sum(m == ("user", "hold") for m in history(send, chat)) == 1
        print("PASS C4 same-chat queue, cross-chat progress and queued cancellation", flush=True)

        parallel = ["conversations/" + str(send("conversations", "POST",
                    dict(agent_id=agent, project_id=projects[0]))["id"]) for _ in range(3)]
        for number, path in enumerate(parallel):
            send(path + "/turns", "POST", {"message": f"cap-{number}"})
        assert fixture.cap_entered.wait(10), fixture.errors
        time.sleep(.25)
        with fixture.cap_lock:
            assert fixture.cap_calls == fixture.cap_active == fixture.cap_peak == 2, (
                fixture.cap_calls, fixture.cap_active, fixture.cap_peak)
        fixture.cap_release.set()
        for path in parallel:
            wait_for(send, path, lambda p: not p["turns"])
            assert send(path + "/runs")["runs"][-1]["status"] == "succeeded"
        assert fixture.cap_calls == 3 and fixture.cap_peak == 2
        print("PASS C4 cross-chat model concurrency limit", flush=True)

        for message, expected in (("stream-show", "stream"), ("stream-first", "before-steer"),
                                  ("stream-cancel", "before-cancel")):
            fixture.stream_entered.clear()
            fixture.stream_release.clear()
            receipt = send(chat + "/turns", "POST", {"message": message})
            assert fixture.stream_entered.wait(10), fixture.errors
            wait_for(send, chat, lambda p: p["turns"] and p["turns"][0].get("partial") == expected)
            if message == "stream-first":
                redirected = send(chat + f"/turns/{receipt['run_id']}/steer", "POST",
                                  {"message": "steered"})
                assert redirected["run_id"] == receipt["run_id"]
            elif message == "stream-cancel":
                send(chat + f"/turns/{receipt['run_id']}", "DELETE")
            fixture.stream_release.set()
            wait_for(send, chat, lambda p: not p["turns"])
            if message == "stream-show":
                assert history(send, chat)[-2:] == [
                    ("user", "stream-show"), ("assistant", "stream-done")]
            elif message == "stream-first":
                assert history(send, chat)[-3:] == [
                    ("user", "stream-first"), ("user", "steered"), ("assistant", "reply:steered")]
                assert [item["content"] for item in fixture.calls[-1]["input"]
                        if item.get("role") == "user"][-2:] == ["stream-first", "steered"]
            else:
                messages = send(chat + "/messages")["messages"]
                assert messages[-2]["content"] == "stream-cancel"
                assert messages[-1]["content"].startswith("before-cancel")
                assert messages[-1]["status"] == "cancelled", messages[-1]
                cancelled = next(run for run in send(chat + "/runs")["runs"]
                                 if run["id"] == receipt["run_id"])
                assert cancelled["status"] == "cancelled", cancelled
        assert turn(send, chat, "after-cancel") == "reply:after-cancel"
        print("PASS C1 streaming and C4 steering and running cancellation", flush=True)

    # 重新装配完整版后先只读取，不提交恢复。过期一次性计划不能补跑。
    time.sleep(.2)
    before = len(fixture.calls)
    with backend(full, root, server.server_port, "full") as (_, send):
        assert history(send, chat)[-2:] == [
            ("user", "after-cancel"), ("assistant", "reply:after-cancel")]
        assert send(agent_path)["preferences"]["workflow"] == workflow
        old_run = next(r for r in send(workflow_chat + "/runs")["runs"] if r["id"] == run)
        assert old_run["status"] == "interrupted", old_run
        paused_record = next(r for r in send(paused_chat + "/runs")["runs"]
                             if r["id"] == paused_workflow)
        assert paused_record["status"] == "paused", paused_record
        assert send(paused_chat + f"/runs/{paused_workflow}/graph")["nodes"] == paused_graph
        time.sleep(1.2)
        assert len(fixture.calls) == before, fixture.calls[before:]
        with sqlite3.connect(root / "state.db") as db:
            due, last_run, error = db.execute(
                "SELECT due,last_run,error FROM schedules WHERE id=?", (job,)).fetchone()
            assert due == 0 and last_run is None and "过期" in error, (due, last_run, error)
        worker_calls = sum(request["model"] == "blocked" for request in fixture.calls)
        send(paused_chat + f"/runs/{paused_workflow}/resume", "POST")
        wait_for(send, paused_chat, lambda p: not p["turns"])
        resumed = next(r for r in send(paused_chat + "/runs")["runs"]
                       if r["id"] == paused_workflow)
        assert resumed["status"] == "succeeded", resumed
        nodes = send(paused_chat + f"/runs/{paused_workflow}/graph")["nodes"]
        if paused_graph[0]["status"] == "completed":
            assert nodes[0]["attempt"] == paused_graph[0]["attempt"]
            assert sum(request["model"] == "blocked" for request in fixture.calls) == worker_calls
        assert turn(send, chat, "full-again") == "reply:full-again"
        assert send(agent_path)["memory"] == "private-memory-boundary"
        assert "private-memory-boundary" in json.dumps(fixture.calls[-1])
        print("PASS Full → Minimal → Full keeps history and avoids unsolicited execution", flush=True)
    assert not fixture.errors, fixture.errors


def transport_reconnect(binary, root, server):
    """模拟网页订阅断线并重新连接，确认运行中的正文和最终历史可继续读取。"""
    root.mkdir()
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("DOGO_", "LLM_", "PYTHON"))}
    env.update(
        HOME=str(root), PATH=os.defpath, NO_PROXY="127.0.0.1", no_proxy="127.0.0.1",
        LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/responses",
        LLM_API_KEY="fixture", LLM_MODEL="lead", DOGO_FEATURES="minimal",
        DOGO_DB_PATH=str(root / "state.db"), DOGO_DEFAULT_WORKSPACE=str(root / "ordinary"),
        DOGO_CHATGPT_DIR=str(root / "auth"), DOGO_DOCUMENTS_DIR=str(root / "docs"),
        DOGO_API_PORT="0",
    )
    proc = subprocess.Popen([str(binary)], cwd=root, env=env, text=True, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    errors = []
    reader = threading.Thread(target=lambda: errors.extend(proc.stderr), daemon=True)
    reader.start()
    fixture = server.scenario
    fixture.stream_entered.clear()
    fixture.stream_release.clear()
    event_streams = []
    try:
        assert select.select([proc.stdout], [], [], 10)[0], "".join(errors[-20:])
        address = proc.stdout.readline().strip().split()[-1]
        assert address.startswith("http://127.0.0.1:"), address

        def request(path, body=None):
            data = None if body is None else json.dumps(body).encode()
            req = Request(address + "/api/" + path, data=data,
                          headers={"Content-Type": "application/json"})
            with urlopen(req, timeout=10) as response:
                return json.load(response)

        def open_events(path):
            stream = urlopen(address + "/api/" + path + "/events", timeout=10)
            event_streams.append(stream)
            return stream

        def event(stream):
            while True:
                line = stream.readline()
                assert line, "事件流意外关闭"
                if line.startswith(b"data:"):
                    return json.loads(line[5:])

        chat = "conversations/" + str(request("conversations", {"agent_id": 1})["id"])
        first = open_events(chat)
        assert event(first)["progress"]["turns"] == []
        request(chat + "/turns", {"message": "stream-show"})
        assert fixture.stream_entered.wait(10), fixture.errors
        while True:
            current = event(first)
            if current["progress"]["turns"] and current["progress"]["turns"][0].get("partial") == "stream":
                break
        first.close()
        second = open_events(chat)
        restored = event(second)
        assert restored["progress"]["turns"][0]["partial"] == "stream", restored
        fixture.stream_release.set()
        while True:
            finished = event(second)
            if not finished["progress"]["turns"]:
                break
        messages = request(chat + "/messages")["messages"]
        assert [(m["role"], m["content"]) for m in messages] == [
            ("user", "stream-show"), ("assistant", "stream-done")], messages
        print("PASS C4 SSE reconnect restores the live snapshot and final history", flush=True)
    finally:
        fixture.stream_release.set()
        for stream in event_streams:
            stream.close()
        proc.terminate()
        try:
            proc.wait(timeout=8)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=3)
        proc.stdout.close()
        reader.join(timeout=3)
        proc.stderr.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("minimal", type=Path)
    parser.add_argument("full", type=Path)
    args = parser.parse_args()
    for binary in (args.minimal, args.full):
        if not binary.is_file() or not os.access(binary, os.X_OK):
            parser.error(f"不可执行的服务端: {binary}")
    with tempfile.TemporaryDirectory(prefix="dogo-minimal-acceptance-") as temp:
        with ThreadingHTTPServer(("127.0.0.1", 0), StreamingModel) as server:
            server.scenario = Fixture()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                acceptance(args.minimal.resolve(), args.full.resolve(), Path(temp).resolve(), server)
                transport_reconnect(args.minimal.resolve(), Path(temp).resolve() / "http", server)
                assert not server.scenario.errors, server.scenario.errors
            finally:
                server.scenario.worker_release.set()
                server.scenario.hold_release.set()
                server.scenario.read_release.set()
                server.scenario.stream_release.set()
                server.scenario.cap_release.set()
                server.shutdown()


if __name__ == "__main__":
    main()
