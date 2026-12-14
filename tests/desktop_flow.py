"""Exercise the Rust stdio backend with simulated Chat Completions, oMLX and Responses."""
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

requests = []
resume = threading.Event()


class Model(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append((self.path, self.headers.get("Authorization"), body))
        messages = body.get("messages", [])
        if (messages and messages[-1]["role"] == "tool"
                and any(m.get("role") == "user" and m.get("content") == "command:printf journal-proof"
                        for m in messages)):
            self.send_error(503, "simulated failure after command")
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream" if body["stream"] else "application/json")
        self.end_headers()
        if self.path == "/v1/responses":
            data = {"output": [{"type": "message", "role": "assistant", "content": "ok"}]}
        else:
            if messages[0].get("role") == "system" and "flow-fixture" in messages[0]["content"]:
                reply = flow_response(messages)
            elif body["messages"][-1]["role"] == "tool":
                reply = {"content": "ok"}
            elif body["messages"][-1]["content"].startswith("command:"):
                command = body["messages"][-1]["content"].split(":", 1)[1]
                reply = {"tool_calls": [{"index": 0, "type": "function", "id": "cmd",
                         "function": {"name": "run_command", "arguments": json.dumps({"command": command})}}]}
            else:
                reply = {"tool_calls": [{"index": 0, "type": "function", "id": "call1",
                         "function": {"name": "read_file", "arguments": '{"path":"note"}'}}]}
            if body["stream"]:
                event = json.dumps({"choices": [{"delta": reply}]})
                self.wfile.write(f"data: {event}\n\n".encode())
                self.wfile.flush()
                if "content" in reply:
                    resume.wait(5)
                self.wfile.write(b"data: [DONE]\n\n")
                return
            data = {"choices": [{"message": reply}]}
        self.wfile.write(json.dumps(data).encode())


def flow_response(messages):
    def call(name, **kwargs):
        return {"tool_calls": [{"index": 0, "type": "function", "id": "fixture-" + name,
                "function": {"name": name, "arguments": json.dumps(kwargs)}}],
                "reasoning_content": "opaque-for-tool-replay"}
    system = messages[0]["content"]
    last = messages[-1]
    if "implement-flow-fixture" in system:
        if last["role"] == "user":
            return call("read_file", path="code.py", start_line=2, end_line=2)
        if last["tool_call_id"] == "fixture-read_file":
            return call("edit_file", path="code.py", old_text="return 41", new_text="return 42")
        return {"content": "implementation-summary"}
    if "review-flow-fixture" in system:
        if last["role"] == "user":
            return call("write_file", path="blocked", content="must fail")
        return {"content": "review-summary"}
    return {"content": "lead-summary"}


def check_workflow(send, root):
    profile = dict(revision=0, read_file=True, write_file=True, echo=False, memory_update=True,
                   run_command=True, delegate_task=True)
    def agent(name, **prefs):
        return send("agents", "POST", dict(name=name, model="deepseek-v4-pro",
                    instructions=name + "-flow-fixture", preferences=prefs, tools=profile))
    for name in ("python", "private"):
        folder = root / ".agents" / "skills" / name
        folder.mkdir(parents=True)
        (folder / "SKILL.md").write_text(f"# {name}-summary\n{name}-hidden-body")
    project = send("projects", "POST", dict(name="flow", workspace_root=str(root)))
    spaces = f'projects/{project["id"]}/workspaces'
    space, = send(spaces)["workspaces"]
    assert sorted(s["name"] for s in send(f'{spaces}/{space["id"]}/skills')["skills"]) == ["private", "python"]
    source = root / "code.py"
    tail = "# untouched\n" * 8000
    source.write_text("def answer():\n    return 41\n" + tail)
    developer = agent("implement", role="开发", effort="high", skill_mode="pinned", skills=["python"])
    reviewer = agent("review", role="评审", quick=True, skill_mode="off")
    stages = [dict(agent_id=developer["id"], task="modify", read_only=False),
              dict(agent_id=reviewer["id"], task="review", read_only=True)]
    lead = agent("lead", share_dialogue=True, history_turns=1, context_kib=16, effort="low", skill_mode="selected",
                 skills=["python"], teammates=[developer["id"], reviewer["id"]], workflow=stages)
    url = f'agents/{lead["id"]}'
    assert send(url)["preferences"]["workflow"] == stages
    assert next(a for a in send("agents")["agents"] if a["id"] == lead["id"])["has_workflow"]
    stale = send(url + "/tools")
    send(url + "/tools", "PUT", stale)
    send(url, "PUT", dict(lead, tools=stale, name="stale-revision"), expect_error=True)
    assert send(url)["name"] == "lead"
    for invalid in [dict(teammates=[]), dict(history_turns=201), dict(effort="invalid"),
                    dict(teammates=[lead["id"]]), dict(skill_mode="pinned", skills=["../oops"])]:
        send(url, "PUT", dict(lead, preferences=dict(lead["preferences"], **invalid)), expect_error=True)
    chat = send("conversations", "POST", dict(project_id=project["id"], agent_id=lead["id"]))
    path = f'conversations/{chat["id"]}'
    for text in ("turn-one", "turn-two"):
        send(path + "/messages", "POST", {"message": text})
    requests.clear()
    result = send(path + "/messages", "POST", {"message": "implement the answer", "workflow": True})
    assert len(result["children"]) == 2 and len(result["messages"]) == 6
    assert result["messages"][-1]["content"] == "lead-summary"
    assert "opaque-for-tool-replay" not in str(result) and not (root / "blocked").exists()
    assert source.read_text() == "def answer():\n    return 42\n" + tail
    first, replay, commit, review, denied, final = [body for _, _, body in requests]
    assert "turn-two" in str(first) and "turn-one" not in str(first)
    assert first["stream"] and final["stream"]
    assert first["reasoning_effort"] == "high" and first["thinking"]["type"] == "enabled"
    assert "python-hidden-body" in str(first) and "private-summary" not in str(first)
    assert replay["messages"][-2]["reasoning_content"] == "opaque-for-tool-replay"
    assert replay["messages"][-1]["content"] == "    return 41\n"
    assert "已写入" in commit["messages"][-1]["content"]
    assert "implementation-summary" in str(review) and "opaque-for-tool-replay" not in str(review)
    assert review["thinking"]["type"] == "disabled" and "reasoning_effort" not in review
    assert "快速回复" in str(review) and "python-summary" not in str(review)
    assert not {t["function"]["name"] for t in review["tools"]} & {
        "write_file", "edit_file", "load_skill", "memory_update", "run_command", "delegate_task"}
    assert "error" in json.loads(denied["messages"][-1]["content"])
    assert "turn-one" not in str(final) and "turn-two" in str(final)
    assert all(f"{name}-summary" in str(final) for name in ("implementation", "review", "python"))
    assert "python-hidden-body" not in str(final)
    steps = send(path + "/runs")["runs"][-1]["steps"]
    assert [s["agent_id"] for s in steps if s["name"] == "workflow_stage"] == [developer["id"], reviewer["id"]]
    assert json.loads(steps[-1]["detail"])["omitted"] == 2
    change = json.loads(next(step["result"] for step in steps if step["name"] == "edit_file"))
    assert change["first_line"] == 2 and not change["truncated"]
    assert change["before"].strip() == "return 41" and change["after"].strip() == "return 42"
    assert "untouched" not in change["after"]
    assert "implementation-summary" not in str(send(path + "/messages")["messages"])
    for query, count in [("turn-two",1),("LEAD-summary",1),("opaque-for-tool-replay",0),("review-summary",0)]:
        matches = send(f'conversations?project_id={project["id"]}&search={query}')
        assert len(matches["conversations"]) == count
    temporary = dict(model="omlx/local", quick=True)
    resume.set()
    send(path + "/messages", "POST", {"message":"switch","inference":temporary})
    assert requests[-1][2]["model"] == "local" and send(url)["model"] == "deepseek-v4-pro"
    send(path + "/messages", "POST", {"message":"reset"})
    assert requests[-1][2]["model"] == "deepseek-v4-pro"
    assert not any(m.get("role") == "tool" for m in requests[-1][2]["messages"])
    for mode in ("current","dialogue"):
        current = send(url)
        send(url, "PUT", dict(current, preferences=dict(current["preferences"], history_mode=mode)))
        send(path + "/messages", "POST", {"message": mode})
        visible = [m["content"] for m in requests[-1][2]["messages"] if m["role"]=="user"]
        assert visible == (["current"] if mode == "current" else ["current","dialogue"])
    assert len(send(path + "/messages")["messages"]) == 14
    send(path + "/turns", "POST", {"message":"invalid","inference":dict(model="unknown")}, expect_error=True)
    policy = send(url + "/tools")
    send(url + "/tools", "PUT", dict(policy, delegate_task=False))
    send(path + "/turns", "POST", {"message": "blocked", "workflow": True}, expect_error=True)
    print("PASS assistant settings, atomic policy, workflow, skill filters, reasoning replay, read-only review and large edits")


def check_commands(send, root, chat, policy):
    def wait_until(condition):
        for _ in range(250):
            state = send(chat + "/progress")
            assert not state["last_failure"], state
            if condition(state["turns"]):
                return state["turns"]
            time.sleep(.02)
        raise AssertionError(state)

    def begin(command):
        requests.clear()
        send(chat + "/turns", "POST", {"message": "command:" + command})

    def pending(command):
        begin(command)
        turn, = wait_until(lambda turns: turns and turns[0].get("command"))
        activity = send("activity")["tasks"]
        assert any(task["id"] == turn["id"] and task["pending"] for task in activity)
        prompt = turn["command"]
        assert prompt["pending"] and prompt["directory"] == str(root) and prompt["command"] == command
        assert "run_command" in {t["function"]["name"] for t in requests[0][2]["tools"]}
        path = f'{chat}/turns/{turn["id"]}'
        return path, f'{path}/commands/{prompt["id"]}'

    def result():
        wait_until(lambda turns: not turns)
        return json.loads(requests[-1][2]["messages"][-1]["content"])

    def enable(value):
        send(policy, "PUT", dict(send(policy), run_command=value))

    assert send(policy)["run_command"] is False
    begin("touch forbidden")
    assert "error" in result()
    assert "run_command" not in {t["function"]["name"] for t in requests[0][2]["tools"]}
    enable(True)
    project_chat = chat
    chat = 'conversations/' + str(send("conversations", "POST")["id"])
    begin("touch forbidden")
    assert "error" in result()
    assert "run_command" not in {t["function"]["name"] for t in requests[0][2]["tools"]}
    chat = project_chat

    turn, approval = pending("touch forbidden")
    send(approval, "POST", {"allow": False})
    assert "拒绝" in result()["error"]
    send(approval, "POST", {"allow": True}, expect_error=True)

    turn, approval = pending("touch forbidden")
    enable(False)
    send(approval, "POST", {"allow": True})
    assert "关闭" in result()["error"]
    enable(True)
    turn, approval = pending("touch forbidden")
    send(turn, "DELETE")
    wait_until(lambda turns: not turns)
    send(approval, "POST", {"allow": True}, expect_error=True)
    cancelled = send(chat + "/runs")["runs"][-1]
    step = cancelled["steps"][-1]
    assert cancelled["status"] == "cancelled" and step["status"] == "not_executed"
    assert json.loads(step["detail"]) == {"command": "touch forbidden", "cwd": str(root)}

    turn, approval = pending('pwd; printf "%s" "$LLM_API_KEY"; printf err >&2; exit 7')
    send(turn + "/commands/0", "POST", {"allow": True}, expect_error=True)
    send(approval, "POST", {"allow": True, "command": "touch forbidden"}, expect_error=True)
    send(approval, "POST", {"allow": True})
    send(approval, "POST", {"allow": True}, expect_error=True)
    assert result() == dict(stdout=str(root) + "\n", stderr="err", success=False,
                            exit_code=7, truncated=False)
    step = next(s for s in send(chat + "/runs")["runs"][-1]["steps"] if s["kind"] == "tool")
    assert step["call_id"] == "cmd" and step["status"] == "failed"
    assert json.loads(step["result"])["exit_code"] == 7
    assert json.loads(step["result"])["stderr"] == "err"
    assert not (root / "forbidden").exists()
    records = [msg for msg in send(chat + "/messages")["messages"] if msg["role"] == "command"]
    assert records[-1]["result"]["exit_code"] == 7 and records[-1]["result"]["stderr"] == "err"
    assert "拒绝" in records[-3]["result"]["error"]

    _, approval = pending("yes a | head -c 100000; yes b | head -c 100000 >&2; printf last-line >&2")
    send(approval, "POST", {"allow": True})
    output = result()
    assert output["truncated"] and len(output["stdout"]) == len(output["stderr"]) == 32768
    assert output["stderr"].endswith("last-line") and "output omitted" in output["stderr"]

    turn, approval = pending("touch detached")
    space_url = f'projects/{send(chat + "/messages")["conversation"]["project_id"]}/workspaces'
    linked = send(space_url)["workspaces"][0]
    send(space_url + "/" + str(linked["id"]), "DELETE")
    send(approval, "POST", {"allow": True})
    assert "解除关联" in result()["error"] and not (root / "detached").exists()
    send(space_url, "POST", {"root": str(root)})

    turn, approval = pending("touch started; (sleep 1; touch late) & wait")
    assert not (root / "started").exists()
    send(approval, "POST", {"allow": True})
    wait_until(lambda turns: turns and (root / "started").exists() and not turns[0]["command"]["pending"])
    send(turn, "DELETE")
    wait_until(lambda turns: not turns)
    time.sleep(1.1)
    assert not (root / "late").exists()
    # Fail the model only after the command returns. Its audit must survive a failed turn.
    _, approval = pending("printf journal-proof")
    send(approval, "POST", {"allow": True})
    for _ in range(250):
        if not send(chat + "/progress")["turns"]:
            break
        time.sleep(.02)
    run = send(chat + "/runs")["runs"][-1]
    assert run["status"] == "failed" and run["steps"][-1]["status"] == "failed", run
    cmd = next(s for s in run["steps"] if s["name"] == "run_command")
    assert cmd["status"] == "completed" and json.loads(cmd["result"])["stdout"] == "journal-proof"
    assert json.loads(cmd["detail"])["approval"] == "manual"

    assert send(policy)["auto_directory_queries"] is False
    _, approval = pending("pwd")
    send(approval, "POST", {"allow": False})
    assert "拒绝" in result()["error"]
    send(policy, "PUT", dict(send(policy), auto_directory_queries=True))
    for query in ("pwd", "ls", "ls -a", "ls -l", "ls -la", "ls -al"):
        begin(query)
        output = result()
        assert output["success"] and (str(root) if query == "pwd" else "note") in output["stdout"]
        run = send(chat + "/runs")["runs"][-1]
        step = next(s for s in run["steps"] if s["name"] == "run_command")
        assert json.loads(step["detail"])["approval"] == "automatic"
    for query in ("ls ..", "ls | wc -l", "ls > listing.txt"):
        _, approval = pending(query)
        send(approval, "POST", {"allow": False})
        assert "拒绝" in result()["error"]
    assert not (root / "listing.txt").exists()
    enable(False)
    assert send(policy)["auto_directory_queries"] is False
    print("PASS opt-in directory queries, approval audit and manual fallback")
    print("PASS command grants, one-shot approval, denial, revocation, cancellation and process cleanup")


def client(proc):
    def send(path, method="GET", body=None, expect_error=False):
        proc.stdin.write(json.dumps(dict(method=method, path=path, body=body or {})) + "\n")
        proc.stdin.flush()
        assert select.select([proc.stdout], [], [], 5)[0], path
        result = json.loads(proc.stdout.readline())
        assert ("error" in result) == expect_error, result
        return result

    return send


def exercise(proc, root, protocol, budget_test=False):
    send = client(proc)
    local = send("agents")["default_agent_id"]
    assert local != 1
    if budget_test:
        chat = send("conversations", "POST", {"agent_id": 1})
        path = f'conversations/{chat["id"]}'
        send(path + "/messages", "POST", {"message": "test"}, expect_error=True)
        run, = send(path + "/runs")["runs"]
        assert run["status"] == "failed" and "步数上限" in run["error"]
        assert sum(s["kind"] == "model" for s in run["steps"]) == 1
        return
    if protocol == "responses":
        assert len(send("conversations")["conversations"]) == 1
        assert len(send("agents")["agents"]) == 2
    project = send("projects", "POST", dict(name="test", workspace_root=str(root)))
    for agent in (1, local):
        path = f"agents/{agent}/tools"
        policy = send(path)
        send(path, "PUT", dict(policy, read_file=True))
        assert "servers" in send(f"agents/{agent}/mcp/servers")
        body = dict(project_id=project["id"])
        if agent != local:
            body["agent_id"] = agent
        chat = send("conversations", "POST", body)
        assert chat["default_agent_id"] == agent
        path = f'conversations/{chat["id"]}'
        requests.clear()
        resume.clear()
        send(path + "/turns", "POST", {"message": "test"})
        for _ in range(250):
            state = send(path + "/progress")
            assert not state["last_failure"], state
            if not state["turns"]:
                break
            if state["turns"][0].get("partial") == "ok":
                resume.set()
            time.sleep(.02)
        else:
            raise AssertionError("turn timeout")
        assert send(path + "/messages")["messages"][-1]["content"] == "ok"
        route, auth, req = requests[-1]
        assert auth == (None if agent == local else "Bearer test")
        if agent != local and protocol == "responses":
            assert route == "/v1/responses" and req["input"][0]["content"] == "test"
        else:
            assert route == "/v1/chat/completions" and len(requests) == 2
            assert req["model"] == ("local" if agent == local else "remote")
            assert req["stream"] == (agent == local) == resume.is_set()
            assert "read_file" in {tool["function"]["name"] for tool in req["tools"]}
            assert req["messages"][-1]["tool_call_id"] == "call1"
            assert "example" in req["messages"][-1]["content"]


    if protocol == "responses":
        check_commands(send, root, path, f"agents/{local}/tools")
        other = root / "second"
        other.mkdir()
        (other / "note").write_text("second workspace")
        spaces = f"projects/{project['id']}/workspaces"
        second = send(spaces, "POST", {"root": str(other)})
        assert len(send(spaces)["workspaces"]) == 2
        send(path + "/turns", "POST", {"message": "read", "workspace_id": -1}, expect_error=True)
        send(path + "/turns", "POST", {"message": "read", "workspace_id": second["id"]})
        for _ in range(250):
            state = send(path + "/progress")
            assert not state["last_failure"], state
            if not state["turns"]:
                break
            time.sleep(.02)
        assert "second workspace" in requests[-1][2]["messages"][-1]["content"]
        runs = send(path + "/runs")["runs"]
        latest = runs[-1]
        assert latest["status"] == "succeeded" and latest["workspace_id"] == second["id"]
        assert [s["kind"] for s in latest["steps"]] == ["model", "tool", "model"]
        assert all(s["status"] == "completed" for s in latest["steps"])
        assert any(run["status"] == "cancelled" for run in runs)
        send(spaces + "/" + str(second["id"]), "DELETE")
        assert len(send(spaces)["workspaces"]) == 1 and (other / "note").is_file()


with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    root = Path(folder).resolve()
    (root / "note").write_text("example")
    for protocol in ("chat/completions", "responses"):
        env = dict(os.environ, LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/{protocol}",
                   LLM_API_KEY="test", LLM_MODEL="remote", DOGO_OMLX_MODEL="local",
                   DOGO_OMLX_PORT=str(server.server_port), DOGO_DB_PATH=str(root / "test.db"),
                   DOGO_API_PORT="unused", NO_PROXY="127.0.0.1")
        with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--stdio"], cwd=root, env=env,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
            try:
                exercise(proc, root, protocol)
            finally:
                resume.set()
                proc.stdin.close()
                try:
                    assert proc.wait(timeout=5) == 0
                except subprocess.TimeoutExpired:
                    proc.kill()
                    raise
    # Two gateways expose the same upstream model but require distinct protocols and credentials.
    extra = dict(env, LLM_PROVIDERS="Second", LLM_SECOND_API_KEY="second-test-key",
                 LLM_SECOND_API_URL=f"http://127.0.0.1:{server.server_port}/second/chat/completions",
                 LLM_SECOND_MODELS="remote", DOGO_CHATGPT_DIR=str(root / "empty-credentials"))
    with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--stdio"], cwd=root, env=extra,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            send = client(proc)
            catalog = send("models")
            assert {m["id"] for m in catalog["models"]} == {"remote", "gateway/second/remote", "omlx/local"}
            assert "second-test-key" not in json.dumps(catalog)
            for ref, route, token in [("remote", "/v1/responses", "test"),
                                      ("gateway/second/remote", "/second/chat/completions", "second-test-key")]:
                agent = send("agents", "POST", {"name": "provider test", "model": ref})
                chat = send("conversations", "POST", {"agent_id": agent["id"]})
                requests.clear()
                send(f"conversations/{chat['id']}/messages", "POST", {"message": "probe"})
                assert requests and all(p == route and a == "Bearer " + token and b["model"] == "remote"
                                        for p, a, b in requests)
        finally:
            proc.stdin.close()
    print("PASS global model choices, same-name routing and independent credentials")
    replaced = dict(extra, LLM_MODEL="replacement", DOGO_OMLX_MODEL="replacement", LLM_PROVIDERS="")
    with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--stdio"], cwd=root, env=replaced,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            send = client(proc)
            saved = send("agents")["agents"]
            requests.clear()
            for removed in ["remote", "omlx/local", "gateway/second/remote"]:
                old_agent = next(a for a in saved if a["model"] == removed)
                chat = send("conversations", "POST", {"agent_id": old_agent["id"]})
                failure = send(f"conversations/{chat['id']}/messages", "POST",
                               {"message": "probe"}, expect_error=True)
                assert "已从全局配置移除" in failure["error"], failure
            assert not requests
        finally:
            proc.stdin.close()
    print("PASS removed models require reselection before a request")
    broken = root / "bad-profile"
    broken.mkdir()
    (broken / "profile.json").write_text("{invalid")
    isolated = dict(env, DOGO_CHATGPT_DIR=str(broken), DOGO_DB_PATH=str(root / "invalid-profile.db"))
    with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--stdio"], cwd=root, env=isolated,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            send = client(proc)
            catalog = send("models")
            assert "ChatGPT" in catalog["warning"] and len(catalog["models"]) >= 2
            assert send("agents", "POST", dict(name="Available", model="omlx/local"))["id"]
        finally:
            proc.stdin.close()
    print("PASS unreadable subscription does not block local and gateway choices")
    # Kill the scheduler while the first command awaits approval and another run is queued.
    binary = str(Path(sys.argv[1]).resolve())
    def launch():
        return subprocess.Popen([binary, "--stdio"], cwd=root, env=env, stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, text=True)
    with launch() as proc:
        send = client(proc)
        local = send("agents")["default_agent_id"]
        policy = f"agents/{local}/tools"
        send(policy, "PUT", dict(send(policy), run_command=True))
        project = send("projects", "POST", dict(name="restart", workspace_root=str(root)))
        chat = send("conversations", "POST", {"project_id": project["id"]})
        path = f'conversations/{chat["id"]}'
        send(path + "/turns", "POST", {"message": "command:touch orphan"})
        for _ in range(250):
            if send(path + "/progress")["turns"][0].get("command"):
                break
            time.sleep(.02)
        else:
            raise AssertionError("command never reached approval")
        send(path + "/turns", "POST", {"message": "queued"})
        other = subprocess.run([binary, "--stdio"], cwd=root, env=env, input="", text=True,
                               capture_output=True, timeout=5)
        assert other.returncode != 0 and "独占" in other.stderr
        assert [r["status"] for r in send(path + "/runs")["runs"]] == ["running", "queued"]
        proc.kill()
    with launch() as proc:
        send = client(proc)
        runs = send(path + "/runs")["runs"]
        assert [r["status"] for r in runs] == ["interrupted", "interrupted"]
        step = runs[0]["steps"][-1]
        assert step["status"] == "not_executed" and json.loads(step["detail"])["command"] == "touch orphan"
        assert not send(path + "/progress")["turns"] and not (root / "orphan").exists()
        proc.stdin.close()
    print("PASS crash recovery, queued runs and pending approvals, exclusive database ownership")
    env.update(LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
               DOGO_MAX_RUN_STEPS="1", DOGO_DB_PATH=str(root / "budget.db"))
    with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--stdio"], cwd=root, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            exercise(proc, root, "chat/completions", budget_test=True)
        finally:
            proc.stdin.close()
    env.update(LLM_MODEL="deepseek-v4-pro", DOGO_MAX_RUN_STEPS="12", DOGO_DB_PATH=str(root / "workflow.db"),
               DOGO_CHATGPT_DIR=str(root / "empty-credentials"))
    with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--stdio"], cwd=root, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            check_workflow(client(proc), root)
        finally:
            proc.stdin.close()
    server.shutdown()
print("PASS desktop IPC, model routing, shared history, file tool and local streaming")
