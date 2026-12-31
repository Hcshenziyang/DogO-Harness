from contextlib import contextmanager
from http.server import ThreadingHTTPServer
import json
from itertools import count
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import threading
import time

from http.server import BaseHTTPRequestHandler

def call(name, label, **args):
    return dict(type="function_call", name=name, call_id=label, arguments=json.dumps(args))


def say(content):
    return [dict(type="message", role="assistant", content=content)]


COORDINATOR_TOOLS = {
    "create_workspace", "list_workspaces", "inspect_workspace", "diff_workspace",
    "refresh_workspace", "merge_workspace", "release_workspace",
    "execute_agent", "assign_agent", "review_agent", "parallel_agents", "pause_task", "adjust_resources",
    "manage_knowledge", "remember_and_reply", "organize_task",
}
_control_ids = count(1)


def control(name, **arguments):
    assert name in COORDINATOR_TOOLS or name == "continue_task", name
    return [call(name, f"control-{next(_control_ids)}", **arguments)]


def coordinator_data(body):
    tools = {tool["name"] for tool in body["tools"]}
    # 参数纠错会在请求后追加调用与回执，原用户消息继续承载本次调度输入。
    user = next(item for item in reversed(body["input"]) if item.get("role") == "user")
    data = json.loads(user["content"])
    expected = COORDINATOR_TOOLS if "knowledge" in data else COORDINATOR_TOOLS - {"manage_knowledge","remember_and_reply"}
    if data.get("continuable_tasks"):
        assert data["phase"] == "start"
        expected = expected | {"continue_task"}
    assert tools == expected, tools
    assert data["phase"] and task_context(data)["goal"], data
    return data


def task_context(data):
    context = data["task_context"]
    for field in ("goal", "supplements", "acceptance", "round", "revision", "history"):
        assert field in context and field not in data, field
    assert isinstance(context["supplements"], list), context
    assert isinstance(context["history"], list), context
    return context


def decision_data(body, task, private_marker="private-"):
    """只允许本次用户输入出现在调度上下文对应字段。其余请求仍不得带入执行侧私有数据。"""
    assert not body.get("tools") and len(body["input"]) == 1, body
    item = body["input"][0]
    wake = json.loads(item["content"])
    context = task_context(wake)
    for key in ("goal", "supplements", "acceptance"):
        assert context[key] == task[key], (key, context, task)
    remaining = {k: v for k, v in context.items() if k not in ("goal", "supplements", "acceptance")}
    inspected = dict(item, content=dict(wake, task_context=remaining))
    assert private_marker not in json.dumps(dict(body, input=[inspected])), body
    return wake


def coordinator_reply(data, direct_replies=None, *, supervision="supervised"):
    """这些用例从调度者发起一次执行，再由调度者交付。未知阶段必须失败。"""
    phase = data["phase"]
    if phase == "start":
        goal = data["task_context"]["goal"]
        assert isinstance(goal, str) and goal, data
        if direct_replies and goal in direct_replies:
            return say(direct_replies[goal])
    if phase in ("start", "steer", "resume"):
        return control("execute_agent", message="Proceed", supervision=supervision)
    if phase == "delivery":
        result = data["result"]
        assert isinstance(result, str) and result, data
        return say(result)
    raise AssertionError(("unexpected coordinator request", data))


class TaskScenario:
    """独立记录面向用户的对话和长任务复盘，不计入执行者或在线判断的调用序列。"""

    def __init__(self, direct_replies=None):
        self.errors = []
        self.direct_replies = direct_replies
        self.dialogue = []
        self.review_pages = []

    @property
    def phases(self):
        return [item["phase"] for item in self.dialogue]

    def decision_data(self, body, private_marker="private-"):
        return decision_data(body, self.dialogue[-1]["task_context"], private_marker)

    def review_page(self, data):
        return say(json.dumps(dict(summary="verified work")))

    def respond(self, body):
        prompt = body["instructions"]
        if "DOGO_TASK_COORDINATOR" in prompt:
            data = coordinator_data(body)
            self.dialogue.append(data)
            return coordinator_reply(data, self.direct_replies)
        if "DOGO_TASK_REVIEW_PAGE" in prompt:
            assert not body.get("tools")
            data = json.loads(body["input"][-1]["content"])
            self.review_pages.append(data)
            return self.review_page(data)
        assert not prompt.startswith("DOGO_TASK_"), prompt
        assert self.dialogue, "调度开启时，第一条请求应由调度者处理"
        return self.respond_run(body)


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        state = self.server.scenario
        try:
            output = state.respond(body)
        except Exception as exc:
            state.errors.append(repr(exc))
            output = []
        try:
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            # 普通夹具返回输出项列表。协议边界测试可直接提供有状态和用量的完整回包。
            payload = output if isinstance(output, dict) else {"output": output}
            self.wfile.write(json.dumps(payload).encode())
        except (BrokenPipeError, ConnectionResetError):
            pass




ROOT = Path(__file__).resolve().parents[3]


class Fixture:
    def __init__(self):
        self.calls = []
        self.errors = []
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
        if last.get("type") == "function_call_output":
            output = last["output"]
            if last["call_id"] == "checkpoint-read":
                return [call("write_file", "checkpoint-write", path="shared.txt", content="changed by tool")]
            if last["call_id"] == "conflict-read":
                self.read_entered.set()
                if not self.read_release.wait(15):
                    raise AssertionError("等待文件变更超时")
                return [call("write_file", "conflict-write", path="shared.txt", content="unexpected")]
            return say(output)
        text = last.get("content", "")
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
        if text == "checkpoint":
            return [call("read_file", "checkpoint-read", path="shared.txt")]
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
            # 普通夹具返回输出项列表。协议边界测试可直接提供有状态和用量的完整回包。
            payload = output if isinstance(output, dict) else {"output": output}
            self.wfile.write(json.dumps(payload).encode())
        except (BrokenPipeError, ConnectionResetError):
            pass


@contextmanager
def backend(binary, root, port, features, *, branches=False, desktop_driver=False, concurrency=2, supervisor=False, model_env=None):
    # 单轮、命令等测试断言模拟模型的精确调用次数。调度测试使用全新的目录并显式开启。
    policy = root / "supervisor" / "POLICY.md"
    if not supervisor and not policy.exists():
        policy.parent.mkdir(exist_ok=True)
        policy.write_text("---\nenabled: false\n---\n测试夹具\n")

    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("DOGO_", "LLM_", "PYTHON"))}
    env.update(
        HOME=str(root), PATH=os.defpath, NO_PROXY="127.0.0.1", no_proxy="127.0.0.1",
        LLM_API_URL=f"http://127.0.0.1:{port}/v1/responses", LLM_API_KEY="fixture",
        LLM_MODEL="lead", LLM_MODELS="second",
        DOGO_DB_PATH=str(root / "state.db"),
        DOGO_DEFAULT_WORKSPACE=str(root / "ordinary"),
        DOGO_DOCUMENTS_DIR=str(root / "docs"),
        DOGO_CHATGPT_DIR=str(root / "auth"),
        DOGO_FEATURES=features,
        DOGO_DESKTOP_BRANCHES="1" if branches else "0",
        DOGO_DESKTOP_CUA="1" if desktop_driver else "0",
    )
    if concurrency is not None:
        env["DOGO_MAX_MODEL_CONCURRENCY"] = str(concurrency)
    env.update(model_env or {})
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


def acceptance(binary, root, server):
    fixture = server.scenario
    first, second = root / "first", root / "second"
    first.mkdir()
    second.mkdir()
    (first / "shared.txt").write_text("first-version")
    (second / "shared.txt").write_text("second-version")
    skill = first / ".agents/skills/qa"
    skill.mkdir(parents=True)
    (skill / "SKILL.md").write_text("---\nname: qa\ndescription: test\n---\nqa-skill-content\n")

    with backend(binary, root, server.server_port, sys.argv[2]) as (proc, send):
        agent = send("agents")["default_agent_id"]
        policy_path = f"agents/{agent}/tools"
        send(policy_path, "PUT", dict(send(policy_path), read_file=True, write_file=True,
                                      run_command=True))
        agent_path = f"agents/{agent}"
        profile = send(agent_path)
        prefs = dict(profile["preferences"], skill_mode="selected", skills=["qa"])
        send(agent_path, "PUT", dict(profile, preferences=prefs,
                                      memory="private-memory-boundary"))
        projects = [send("projects", "POST", dict(name=name, workspace_root=str(path)))["id"]
                    for name, path in (("first", first), ("second", second))]
        chats = ["conversations/" + str(send("conversations", "POST",
                 dict(project_id=pid))["id"]) for pid in projects]
        # 写作扩展走普通技能的安装与读取路径，无需独立工作流。
        spaces = f"projects/{projects[0]}/workspaces"
        catalog = f"{spaces}/{send(spaces)['default_workspace_id']}/skills"
        retired = '```dogo-workflow\n{"tasks":[{"member":"DogO","task":"review"}]}\n```'
        send(catalog, "POST", dict(name="retired", action="install", body=retired), error=True)
        for name in ("novel-chapter", "novel-revise"):
            source = ROOT / "extensions" / "writing" / name / "SKILL.md"
            body = source.read_text()
            send(catalog, "POST", dict(name=name, action="install", body=body))
            current = next(s for s in send(f"{catalog}?name={name}")["skills"] if s["name"] == name)
            assert current["kind"] == "skill" and not current["issue"] and current["body"] == body
        chat = chats[0]
        assert turn(send, chat, "baseline-one") == "reply:baseline-one"
        assert turn(send, chat, "baseline-two", inference={"model": "second"}) == "reply:baseline-two"
        assert [request["model"] for request in fixture.calls[-2:]] == ["lead", "second"]
        assert send(agent_path)["model"] == "lead"
        assert "private-memory-boundary" not in json.dumps(fixture.calls[-1])
        assert history(send, chat) == [
            ("user", "baseline-one"), ("assistant", "reply:baseline-one"),
            ("user", "baseline-two"), ("assistant", "reply:baseline-two")]
    with backend(binary, root, server.server_port, "minimal") as (_, send):
        caps = send("capabilities")
        assert caps["features"] == [] and caps["plugins"] == [], caps
        assert history(send, chat) == [
            ("user", "baseline-one"), ("assistant", "reply:baseline-one"),
            ("user", "baseline-two"), ("assistant", "reply:baseline-two")]
        before = len(fixture.calls)
        assert turn(send, chat, "minimal-next") == "reply:minimal-next"
        assert len(fixture.calls) == before + 1
        assert "private-memory-boundary" not in json.dumps(fixture.calls[-1])
        optional_tools = {"delegate_task", "plan_tasks", "review_changes",
                          "memory_update", "read_memory", "write_memory",
                          "start_service", "service_output", "stop_service"}
        assert not (optional_tools & {tool["name"] for tool in fixture.calls[-1]["tools"]})
        print("PASS C1 conversation and model switch; old history survives restart", flush=True)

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
        before = len(fixture.calls)
        denied = json.loads(turn(send, chat, "mcp", permission_mode="read_only"))
        assert "error" in denied, denied
        assert tool not in {item["name"] for item in fixture.calls[before].get("tools", [])}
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
                    dict(project_id=projects[0]))["id"]) for _ in range(3)]
        cap_start = len(fixture.calls)
        receipts = [send(path + "/turns", "POST", {"message": f"cap-{number}"})
                    for number, path in enumerate(parallel)]
        assert fixture.cap_entered.wait(10), fixture.errors
        time.sleep(.25)
        with fixture.cap_lock:
            assert fixture.cap_calls == fixture.cap_active == fixture.cap_peak == 2, (
                fixture.cap_calls, fixture.cap_active, fixture.cap_peak)
        # 三个运行都已启动，只有两个模型名额。给等待者追加要求，不允许先发送过期请求。
        busy = {body["input"][-1]["content"] for body in fixture.calls[cap_start:]}
        waiting, = [i for i in range(3) if f"cap-{i}" not in busy]
        path, run = parallel[waiting], receipts[waiting]["run_id"]
        assert send(path + "/progress")["turns"][0]["status"] == "running"
        for change in ["clarify", "cap-updated"]:
            send(f"{path}/turns/{run}/steer", "POST", {"message": change})
        # 另一个任务只在等待名额，暂停不应等到前两次推理结束。
        paused_chat = "conversations/" + str(send("conversations", "POST")["id"])
        paused_run = send(paused_chat + "/turns", "POST", {"message": "wait-for-slot"})["run_id"]
        wait_for(send, paused_chat, lambda p: p["turns"] and p["turns"][0].get("running_model"))
        time.sleep(.08)
        paused_path = f"{paused_chat}/runs/{paused_run}"
        try:
            send(paused_path + "/pause", "POST")
            wait_for(send, paused_chat, lambda p: not p["turns"], timeout=2)
            [saved] = send(paused_chat + "/runs")["runs"]
            assert saved["status"] == "paused" and not saved["steps"], saved
            assert len(fixture.calls) - cap_start == 2
        finally:
            fixture.cap_release.set()
        for path in parallel:
            wait_for(send, path, lambda p: not p["turns"])
            assert send(path + "/runs")["runs"][-1]["status"] == "succeeded"
        sent = [[m["content"] for m in req["input"] if m.get("role") == "user"]
                for req in fixture.calls[cap_start:]]
        assert fixture.cap_calls == 3 and fixture.cap_peak == 2 and len(sent) == 3, sent
        assert sent[-1] == [f"cap-{waiting}", "clarify", "cap-updated"], sent
        assert history(send, parallel[waiting])[-1] == ("assistant", "reply:cap-updated")
        send(paused_path + "/resume", "POST")
        wait_for(send, paused_chat, lambda p: not p["turns"])
        assert history(send, paused_chat)[-1] == ("assistant", "reply:wait-for-slot")
        assert len(fixture.calls) - cap_start == 4
        print("PASS C4 cross-chat concurrency, steering, pause and resume before acquiring a model slot", flush=True)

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

def main():
    with tempfile.TemporaryDirectory(prefix="dogo-minimal-acceptance-") as temp:
        with ThreadingHTTPServer(("127.0.0.1", 0), StreamingModel) as server:
            server.scenario = Fixture()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                acceptance(Path(sys.argv[1]).resolve(), Path(temp).resolve(), server)
                assert not server.scenario.errors, server.scenario.errors
            finally:
                server.scenario.hold_release.set()
                server.scenario.read_release.set()
                server.scenario.stream_release.set()
                server.scenario.cap_release.set()
                server.shutdown()


if __name__ == "__main__":
    main()
