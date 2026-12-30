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
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

requests = []
resume = threading.Event()
repeat_reads = threading.Event()
recover_model = threading.Event()


class Model(BaseHTTPRequestHandler):
    def do_GET(self):
        # 本机 oMLX 的模型目录，供设置面板扫描。
        if self.path != "/v1/models":
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps({"data": [{"id": "local"}, {"id": "scanned-model"}]}).encode())

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append((self.path, self.headers.get("Authorization"), body))
        if self.path == "/v1/responses" and body["input"][-1].get("content") == "bad-json" and len(requests) == 1:
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(b'{"output":"secret-response"}')
            return
        if self.path == "/dynamic/responses":
            if body["model"]=="busy":
                self.send_error(429)
                return
            self.send_response(200)
            self.send_header("Content-Type","text/event-stream")
            self.end_headers()
            for event in [dict(type="response.output_text.delta",delta="ok"),
                          dict(type="response.completed",response=dict(output=[dict(type="message",role="assistant",content="ok")],usage=dict(input_tokens=12,output_tokens=3,total_tokens=15)))]:
                self.wfile.write(("data: "+json.dumps(event)+"\n\n").encode())
            return
        messages = body.get("messages", [])
        if self.path == "/second/chat/completions" and messages:
            probe = messages[-1].get("content")
            if probe in ("decode-after", "decode-always", "broken-body"):
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                if probe == "broken-body":
                    self.send_header("Content-Length", "512")
                self.end_headers()
                if probe == "decode-after":
                    self.wfile.write(b'data: {"choices":[{"delta":{"content":"visible"}}]}\n\n')
                if probe == "broken-body":
                    self.wfile.write(b': heartbeat\n\n')
                else:
                    self.wfile.write(b'data: {"secret-response":\n\n')
                return
            if probe == "drop-before" and len(requests) == 1:
                self.close_connection = True
                return
            if probe in ("drop-before", "drop-after"):
                self.send_response(200)
                self.send_header("Content-Type","text/event-stream")
                self.end_headers()
                self.wfile.write(b'data: {"choices":[{"delta":{"content":"public text","reasoning_content":"hidden"}}]}\n\n')
                if probe == "drop-before":
                    self.wfile.write(b"data: [DONE]\n\n")
                return
        if (not recover_model.is_set() and messages and messages[-1]["role"] == "tool"
                and any(m.get("role") == "user" and m.get("content") == "command:printf journal-proof"
                        for m in messages)):
            self.send_error(503, "simulated failure after command")
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream" if body["stream"] and self.path != "/v1/responses" else "application/json")
        self.end_headers()
        if self.path == "/v1/responses":
            data = {"output": [{"type": "message", "role": "assistant", "content": "ok"}]}
            if body["input"][-1].get("content")=="recall":
                data = dict(output=[dict(type="function_call", name="recall_history",call_id="recalled",arguments='{"record":1}')])
        else:
            if repeat_reads.is_set() and len(requests) <= 14:
                reply = {"tool_calls": [{"index": 0, "type": "function", "id": f"repeat-{len(requests)}",
                         "function": {"name": "read_file", "arguments": '{"path":"note"}'}}]}
            elif messages[-1].get("content") == "window-probe":
                reply = {"tool_calls": [{"index": 0, "type": "function", "id": "read-window",
                         "function": {"name": "computer_read_window", "arguments": '{"window":"fixture"}'}}]}
            elif messages[-1].get("tool_call_id") == "read-window" and "fixture-private" in messages[-1].get("content",""):
                reply = {"tool_calls": [{"index": 0, "type": "function", "id": "click-window",
                         "function": {"name": "computer_click", "arguments": '{"window":"fixture","control":7}'}}]}
            elif messages[-1].get("content") in ("stream-first", "steer-now", "stop-now", "接着说"):
                reply = {"content": "partial-" + messages[-1]["content"]}
            elif (messages[-1]["role"] == "tool"
                  and next((m.get("content") for m in reversed(messages) if m["role"]=="user"), "") == "command:printf live-1"
                  and messages[-1].get("tool_call_id") == "cmd"):
                reply = {"tool_calls": [{"index":0, "type":"function", "id":"second",
                    "function":{"name":"run_command","arguments":json.dumps({"command":"printf live-2"})}}]}
            elif body["messages"][-1]["role"] == "tool":
                reply = {"content": "ok"}
            elif body["messages"][-1]["content"].startswith("command:"):
                command = body["messages"][-1]["content"].split(":", 1)[1]
                arguments = {"command": command}
                # 工作区模式按显式宿主请求审批，命令内容不再触发白名单推断。
                if command == "cat ../outside":
                    arguments["host_access"] = True
                reply = {"tool_calls": [{"index": 0, "type": "function", "id": "cmd",
                         "function": {"name": "run_command", "arguments": json.dumps(arguments)}}]}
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


def choose_model(send, model, **preferences):
    path = f"agents/{send('agents')['default_agent_id']}"
    return send(path, "PUT", dict(send(path), model=model, preferences=preferences))


def check_gateway_retries(send, path, ready_ref):
    # 调度已关闭。模型限流时只重试原请求，仍可显式选择连接中的其他模型。
    requests.clear()
    send(path + "/messages", "POST", {"message": "busy probe"}, expect_error=True)
    assert [body["model"] for _, _, body in requests] == ["busy"] * 3
    failed = send(path + "/runs")["runs"][-1]
    assert failed["status"] == "failed", failed
    errors = json.loads(failed["steps"][0]["detail"])["attempt_errors"]
    assert [e["retrying"] for e in errors] == [True, True, False]
    assert all(e["transport"]["http_status"] == 429 for e in errors)
    reply = send(path + "/messages", "POST",
                 dict(message="ready probe", inference=dict(model=ready_ref)))
    assert reply["messages"][-1]["content"] == "ok"
    assert [body["model"] for _, _, body in requests] == ["busy"] * 3 + ["ready"]
    assert all(auth == "Bearer private-demo" and body["stream"] for _, auth, body in requests)
    usage = send(path + "/runs")["runs"][-1]["steps"][0]["usage"]
    assert usage["tokens"] == 15 and not usage["estimated"]
    assert usage["retries"] == 0 and usage["usd"] == .00006, usage


def check_context(send,project):
    witness = choose_model(send, "remote")
    assert set(witness["preferences"]) == {"effort", "history_mode", "skill_mode", "skills"}
    def new(pid):
        return "conversations/"+str(send("conversations","POST",dict(project_id=pid))["id"])+"/messages"
    chat=new(project["id"])
    requests.clear()
    for message in ("archive-raw","recent","recall"):
        send(chat,"POST",dict(message=message))
    before,after=[req for _,_,req in requests[-2:]]
    assert "archive-raw" not in before["instructions"], before
    assert "archive-raw" in str(before["input"]), before
    assert "archive-raw" in after["input"][-1]["output"]
    latest=send(chat+"?limit=1")
    assert [m["content"] for m in latest["messages"]]==["recall","ok"]
    earlier=send(chat+f'?limit=1&before={latest["earlier"]}')
    assert earlier["messages"][0]["content"]=="recent"
    choose_model(send, "omlx/local")

def check_commands(send, root, chat, policy):
    def wait_until(condition):
        for _ in range(250):
            state = send(chat + "/progress")
            assert not state["last_failure"], state
            if condition(state["turns"]):
                return state["turns"]
            time.sleep(.02)
        raise AssertionError(state)

    def begin(command, **options):
        requests.clear()
        send(chat + "/turns", "POST", {"message": "command:" + command, **options})

    def pending(command, directory=root):
        begin(command)
        turn, = wait_until(lambda turns: turns and turns[0].get("command"))
        assert turn["timeline"][-1]["status"] == "awaiting_approval", turn
        activity = send("activity")["tasks"]
        assert any(task["id"] == turn["id"] and task["pending"] for task in activity)
        prompt = turn["command"]
        assert prompt["pending"] and prompt["directory"] == str(directory) and prompt["command"] == command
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
    assert "run_command" not in {t["function"]["name"] for t in requests[0][2].get("tools", [])}
    enable(True)
    begin("pwd", permission_mode="read_only")
    assert "error" in result()
    assert "run_command" not in {t["function"]["name"] for t in requests[0][2].get("tools", [])}
    begin("printf approved", permission_mode="full")
    assert result()["stdout"] == "approved"
    timeline = send(chat + "/messages?timeline=true")["messages"]
    assert timeline[-2]["timeline"][0]["result"]["stdout"] == "approved", timeline[-3:]
    assert timeline[-2]["timeline"][0]["label"] == "printf approved"
    assert send(chat + "/messages")["messages"][-2]["role"] == "command"
    original = send(policy)
    send(policy, "PUT", dict(original, read_file=True, write_file=True))
    begin("ls -la .", permission_mode="workspace")
    listing = result()
    assert listing.get("success"), listing
    with tempfile.NamedTemporaryFile(dir=root.parent) as outside:
        outside.write(b"outside-secret")
        outside.flush()
        link = root / "outside-link"
        link.symlink_to(outside.name)
        try:
            begin("cat outside-link", permission_mode="workspace")
            blocked = result()
            assert blocked["status"] == "failed" and "outside-secret" not in str(blocked), blocked
        finally:
            link.unlink()
    begin("cat ../outside", permission_mode="workspace")
    turn, = wait_until(lambda turns: turns and turns[0].get("command"))
    send(f'{chat}/turns/{turn["id"]}/commands/{turn["command"]["id"]}', "POST", {"allow": False})
    assert result()["status"] == "not_executed"
    send(policy, "PUT", dict(send(policy), read_file=original["read_file"], write_file=original["write_file"]))
    # 运行中切换：手动审批的回合挂在命令上，切到完全放行后同一回合
    # 的下一步不再询问，已挂起的卡片仍按原规则处理。
    requests.clear()
    send(chat + "/turns", "POST", {
        "message": "command:printf live-1",
        "permission_mode": "manual",
    })
    first, = wait_until(lambda turns: turns and turns[0].get("command"))
    path = f'{chat}/turns/{first["id"]}'
    assert first["command"]["rule"] == "手动审批", first
    assert first["command"]["origin"] == "main" and first["command"]["worker_step"] is None
    assert first["command"]["effective_mode"] == "manual"
    # 切换只作用于后续步骤，挂起的这张卡片保持原样。
    send(f'{path}/permission', "POST", {"mode": "full"})
    active = send(f'{chat}/progress')["turns"][0]
    assert first["permission_mode"] == "manual" and active["permission_mode"] == "full"
    assert active["command"]["rule"] == "手动审批"
    send(f'{path}/commands/{first["command"]["id"]}', "POST", {"allow": True})
    wait_until(lambda turns: not turns)
    timeline = send(chat + "/messages?timeline=true")["messages"]
    executed = [step["label"] for m in timeline if m.get("timeline") for step in m["timeline"]]
    assert any("printf live-1" in label for label in executed), executed
    assert any("printf live-2" in label for label in executed), executed
    assert result()["stdout"] == "live-2"
    send(f'{path}/permission', "POST", {"mode":"manual"}, expect_error=True)
    # 审批成功也不能突破新的只读上限。
    begin("touch dropped-on-revoke", permission_mode="manual")
    first, = wait_until(lambda turns: turns and turns[0].get("command"))
    path = f'{chat}/turns/{first["id"]}'
    send(path + "/permission", "POST", dict(mode="read_only"))
    send(f'{path}/commands/{first["command"]["id"]}', "POST", dict(allow=True))
    assert result()["status"] == "not_executed"
    assert not (root / "dropped-on-revoke").exists()
    print("PASS live permission change preserves prior approvals and enforces revocation")
    print("PASS desktop permission modes and workspace boundary")
    project_chat = chat
    default = root / "ordinary"
    chat = ordinary_chat = 'conversations/' + str(send("conversations", "POST")["id"])
    _, approval = pending("pwd", default)
    send(approval, "POST", {"allow": True})
    assert result()["stdout"].strip() == str(default)
    default_id = send(chat + "/runs")["runs"][-1]["workspace_id"]
    assert default_id and not send(chat + "/messages")["conversation"]["project_id"]
    chat = project_chat

    turn, approval = pending("touch forbidden")
    send(approval, "POST", {"allow": False})
    refused = result()
    assert refused["status"] == "not_executed" and "拒绝" in refused["error"]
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
    failed = result()
    assert failed["status"] == "failed"
    assert json.loads(failed["error"]) == dict(stdout=str(root) + "\n", stderr="err", success=False,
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
    preview = result()
    assert preview["success"] and preview["exit_code"] == 0 and preview["truncated"]
    assert preview["stderr"].endswith("last-line")
    assert all("recall_history" in preview[key] and len(preview[key]) <= 4096 for key in ("stdout", "stderr"))
    run = send(chat + "/runs")["runs"][-1]
    assert run["task"]["resources"]["auto_reads"] >= 1
    step = next(s for s in run["steps"] if s["name"] == "run_command")
    offset, raw = 0, ""
    while offset is not None:
        part = send(f'{chat}/runs/{run["id"]}/steps/{step["step_id"]}/result?offset={offset}')
        raw += part["text"]
        offset = part["next"]
    output = json.loads(raw)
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
    recover_model.clear()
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

    assert cmd["wait_ms"] >= 0 and cmd["duration_ms"] >= 0
    failed = send(chat+"/messages?timeline=true")["messages"][-1]
    assert failed["trace_id"] == run["id"] and failed["retryable"] and failed["status"] == "failed"
    assert failed["review"]["count"] >= 2 and "503" in failed["review"]["failures"][0]["error"]
    assert any(s["name"]=="run_command" for s in failed["timeline"])
    recover_model.set()
    restore = chat + f'/runs/{run["id"]}/resume'
    receipt = send(restore, "POST", {})
    assert receipt["run_id"] == run["id"]
    wait_until(lambda turns: not turns)
    saved = send(chat + "/runs")["runs"][-1]
    assert saved["status"] == "succeeded" and len([s for s in saved["steps"] if s["name"]=="run_command"]) == 1
    restored = [m for m in send(chat+"/messages?timeline=true")["messages"] if m.get("trace_id")==run["id"]]
    assert len(restored)==1 and restored[0]["review"]["failures"]==failed["review"]["failures"]
    assert not restored[0].get("retryable")
    send(restore, "POST", {}, expect_error=True)
    turn, approval = pending("printf pause-proof")
    control = turn.replace("/turns/", "/runs/")
    send(control+"/pause", "POST")
    send(approval, "POST", {"allow": True})
    for _ in range(250):
        if not send(chat + "/progress")["turns"]: break
        time.sleep(.02)
    paused_id = int(control.split("/")[-1])
    paused, = send(chat+f"/runs?run_id={paused_id}")["runs"]
    assert paused["status"] == "paused" and not paused["error"]
    assert send(chat+"/messages")["paused"]["id"] == paused_id and not send(chat+"/progress")["last_failure"]
    assert all(s["offset_ms"] >= 0 and s["span_ms"] >= 0 for s in paused["steps"])
    send(control+"/resume","POST",{})
    wait_until(lambda turns: not turns)
    assert len([s for s in send(chat+"/runs")["runs"][-1]["steps"] if s["name"]=="run_command"])==1
    print("PASS pause, resume and failed-model recovery without duplicate command")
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
    project_id=send(chat+"/messages")["conversation"]["project_id"]
    agent_path = policy.removesuffix("/tools")
    rules_path = agent_path + "/execution"
    settings = send(rules_path)
    assert set(settings) == {"rules", "grants"} and not settings["grants"]
    initial = settings["rules"]
    assert set(initial) == {"revision", "sandbox", "allow_commands", "execution", "transfer"}
    send(f"projects/{project_id}/{agent_path}/permissions", expect_error=True)
    send(rules_path, "PUT", dict(initial, run_command=False), expect_error=True)
    send(rules_path, "PUT", dict(initial, child_commands=True), expect_error=True)
    send(rules_path, "PUT", dict(initial, child_mcp=True), expect_error=True)
    send(rules_path, "PUT", dict(initial, allow_commands=[" printf approved"]), expect_error=True)
    send(rules_path, "PUT", dict(initial, allow_commands=["printf approved"]))
    send(rules_path,"PUT",initial,expect_error=True)
    for chat in (ordinary_chat, project_chat):
        begin("printf approved")
        assert result()["stdout"] == "approved"
        last = next(s for s in send(chat+"/runs")["runs"][-1]["steps"] if s["name"]=="run_command")
        detail = json.loads(last["detail"])
        assert detail["scope"] == "allowlist" and detail["isolated"]
    send(rules_path, "PUT", dict(send(rules_path)["rules"], sandbox=True))
    if sys.platform == "darwin":
        for command in [f"/usr/bin/nc -z -w 2 127.0.0.1 {server.server_port}",
                        f"kill -0 {os.getpid()}"]:
            _,approval=pending(command)
            send(approval,"POST",dict(allow=True))
            denied=result()
            assert denied["status"] == "failed", (command, denied)
            assert json.loads(denied["error"])["success"] is False, (command, denied)
        print("PASS sandbox denies network and external process access")
    _, approval=pending("printf approved-more")
    send(approval,"POST",dict(allow=True,scope="session"))
    assert result()["stdout"]=="approved-more"
    begin("printf approved-more")
    assert result()["stdout"]=="approved-more"
    grant,=send(rules_path)["grants"]
    assert grant["scope"]=="session" and grant["isolated"] and grant["directory"]==str(root)
    send("agents/999/execution/"+str(grant["id"]),"DELETE",expect_error=True)
    assert send(rules_path+"/"+str(grant["id"]),"DELETE")["revoked"]
    _, approval=pending("printf approved-more")
    send(approval,"POST",dict(allow=True,scope="task"))
    assert result()["success"] and not send(rules_path)["grants"]
    _, approval=pending("printf directory-proof")
    send(approval,"POST",dict(allow=True,scope="project"),expect_error=True)
    send(approval,"POST",dict(allow=True,scope="workspace"))
    assert result()["success"]
    grant, = send(rules_path)["grants"]
    assert grant["scope"]=="workspace" and grant["directory"]==str(root)
    chat = ordinary_chat
    _, approval = pending("printf directory-proof", default)
    send(approval,"POST",dict(allow=False))
    assert "拒绝" in result()["error"]
    chat = project_chat
    begin("printf directory-proof")
    assert result()["stdout"] == "directory-proof"
    send(rules_path,"PUT",dict(initial,revision=send(rules_path)["rules"]["revision"]))
    assert not send(rules_path)["grants"]
    def execution(target,files,error=False):
        current=send(rules_path)["rules"]
        send(rules_path,"PUT",dict(current,execution=target,transfer=files,allow_commands=["printf approved"]),expect_error=error)
    execution("ssh:-oBad",[],True)
    execution("vm:dev",[".env"],True)
    execution("ssh:qa",["note"])
    _, approval=pending("printf approved")
    marker=send(chat+"/progress")["turns"][0]["command"]
    assert "ssh:qa" in marker["target"] and "note" in marker["target"]
    send(approval,"POST",dict(allow=False))
    assert "拒绝" in result()["error"]
    if image:=os.environ.get("TEST_DOCKER_IMAGE"):
        execution("docker:"+image,["note"])
        _, approval=pending("test \"$(cat note)\" = example && test ! -f test.db && printf guest && echo change > note")
        send(approval,"POST",dict(allow=True))
        output=result()
        assert output.get("success") and output["stdout"]=="guest" and (root/"note").read_text()=="example",output
        print("PASS Docker guest, explicit file transfer and discarded guest writes")
    execution("",[])
    send(rules_path,"PUT",dict(initial,revision=send(rules_path)["rules"]["revision"]))
    print("PASS agent execution settings across directories, isolated allowlist and task/session/workspace grants")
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


def check_window(send, agent):
    chat = send("conversations", "POST")
    path = f'conversations/{chat["id"]}'
    settings = f"agents/{agent}/tools"

    def wait_for(finished=False):
        for _ in range(250):
            state = send(path + "/progress")
            turns = state["turns"]
            if finished and not turns:
                return
            if not finished and turns and turns[0].get("computer_step"):
                return turns[0]["computer_step"]
            time.sleep(.02)
        raise AssertionError(state)

    def start(mode):
        requests.clear()
        receipt = send(path + "/turns", "POST", dict(message="window-probe", permission_mode=mode))
        return receipt["run_id"]

    def reply(run, step, action, text="", error=False):
        return send(f"{path}/turns/{run}/window", "POST", dict(step=step, action=action, text=text), expect_error=error)

    def enable(value):
        send(settings, "PUT", dict(send(settings), computer_use=value))
        assert send(settings)["computer_use"] is value

    assert not send(settings)["computer_use"]
    send(path + "/turns", "POST", dict(message="bad", window_session=str(uuid.uuid4())), expect_error=True)
    start("full")
    wait_for(True)
    assert "computer_read_window" not in str(requests[0][2].get("tools", []))
    enable(True)
    start("read_only")
    wait_for(True)
    assert all("computer_" not in str(req[2].get("tools", [])) for req in requests)
    for mode in ("manual", "full", "workspace"):
        run = start(mode)
        read = wait_for()
        assert "fixture-private" not in str(requests[0])
        assert "computer_click" in str(requests[0][2]["tools"])
        reply(run, read + 1, "claim", error=True)
        reply(run, read, "done", "forged", error=True)
        assert reply(run, read, "claim")["name"] == "computer_read_window"
        reply(run, read, "claim", error=True)
        reply(run, read, "done", "fixture-private [7] demo")
        # 窗口动作按会话上限执行。即使已开启 Computer Use，只有完全放行可以自动点击。
        if mode != "full":
            for _ in range(250):
                state = send(path + "/progress")["turns"][0]
                assert not state.get("computer_step"), state
                if (card := state.get("command")):
                    break
                time.sleep(.02)
            else:
                raise AssertionError("missing desktop approval")
            assert card["pending"] and card["once"] and card["tool"] == "computer_click", card
            send(f'{path}/turns/{run}/commands/{card["id"]}', "POST", dict(allow=True))
        click = wait_for()
        assert click != read
        reply(run, read, "claim", error=True)
        if mode == "manual":
            enable(False)
            reply(run, click, "claim", error=True)
        else:
            assert reply(run, click, "claim")["arguments"]["control"] == 7
            reply(run, click, "claim", error=True)
            reply(run, click, "unknown" if mode == "workspace" else "done", "clicked")
        wait_for(True)
        enable(True)
        reply(run, click, "claim", error=True)
        page = send(f"{path}/runs?run_id={run}&limit=2")["runs"][0]
        assert page["stats"]["unknown"] == (mode == "workspace"), page
        assert page["stats"]["count"] == 5 and len(page["steps"]) == 2, page
        last = page["steps"][-1]["step_id"]
        delta = send(f"{path}/runs?run_id={run}&limit=2&since={last}")["runs"][0]
        assert len(delta["steps"]) == 1 and delta["stats"] == page["stats"]
    # 窗口操作已入队，桌面领取前用户降权，原步骤不能再被领取。
    run = start("full")
    read = wait_for()
    send(f'{path}/turns/{run}/permission', "POST", dict(mode="read_only"))
    reply(run, read, "claim", error=True)
    wait_for(True)
    assert not send(path + "/progress")["turns"]
    enable(False)
    requests.clear()
    send(path + "/messages", "POST", dict(message="ordinary"))
    assert "computer_click" not in str(requests[0][2].get("tools", [])) and "fixture-private" not in str(requests[0])
    print("PASS desktop permissions, approval, live revocation, duplicates, private context and incremental trace")


def check_turn_control(send, agent):
    """桌面 stdio 经过本地 Chat Completions 的流式响应，验证同一 Run 可变更方向并保留取消内容。"""
    chat = send("conversations", "POST")
    path = f'conversations/{chat["id"]}'
    def wait(pred):
        for _ in range(250):
            progress = send(path + "/progress")
            assert not progress["last_failure"], progress
            if pred(progress["turns"]):
                return
            time.sleep(.02)
        raise AssertionError(progress)
    for action in ("stream-first", "stop-now"):
        resume.clear()
        try:
            receipt = send(path + "/turns", "POST", {"message": action})
            turn = path + f'/turns/{receipt["run_id"]}'
            wait(lambda turns: turns and turns[0].get("partial") == "partial-" + action)
            if action == "stream-first":
                redirect = send(turn + "/steer", "POST", {"message": "steer-now"})
                assert receipt["run_id"] == redirect["run_id"]
                resume.set()
            else:
                send(turn, "DELETE")
            wait(lambda turns: not turns)
        finally:
            resume.set()
        if action == "stream-first":
            assert [m["content"] for m in requests[-1][2]["messages"] if m["role"] == "user"] == [action, "steer-now"]
    items = send(path + "/messages")["messages"]
    assert [m["content"] for m in items] == ["stream-first", "steer-now", "partial-steer-now",
                                             "stop-now", "partial-stop-now"], items
    assert items[-1]["status"] == "cancelled" and items[1]["steering"] == "applied"
    assert [r["status"] for r in send(path + "/runs")["runs"]] == ["succeeded", "cancelled"]
    send(path + "/messages", "POST", {"message": "接着说"})
    previous, stopped, current = requests[-1][2]["messages"][-3:]
    assert (previous["role"], previous["content"]) == ("user", "stop-now")
    assert stopped["role"] == "assistant" and "partial-stop-now" in stopped["content"] and "中断" in stopped["content"]
    assert (current["role"], current["content"]) == ("user", "接着说")
    assert send(path + "/messages")["messages"][:-2] == items
    print("PASS local model steering and stopped-turn context over desktop stdio")


def exercise(proc, root, protocol):
    send = client(proc)
    index = send("agents")
    local = index["default_agent_id"]
    assert index["agents"] == [dict(id=local, name="DogO", model="omlx/local")]
    if protocol == "responses":
        assert len(send("conversations")["conversations"]) == 2
    project = send("projects", "POST", dict(name="test", workspace_root=str(root)))
    policy_path = f"agents/{local}/tools"
    send(policy_path, "PUT", dict(send(policy_path), read_file=True))
    assert "servers" in send(f"agents/{local}/mcp/servers")
    for use_local in (False, True):
        chat = send("conversations", "POST", dict(project_id=project["id"]))
        assert chat["default_agent_id"] == local
        path = f'conversations/{chat["id"]}'
        requests.clear()
        resume.clear()
        request = {"message": "test"}
        if not use_local:
            request["inference"] = {"model": "remote"}
        send(path + "/turns", "POST", request)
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
        assert auth == (None if use_local else "Bearer test")
        if not use_local and protocol == "responses":
            assert route == "/v1/responses" and req["input"][0]["content"] == "test"
        else:
            assert route == "/v1/chat/completions" and len(requests) == 2
            assert req["model"] == ("local" if use_local else "remote")
            assert req["stream"] and resume.is_set()
            assert "read_file" in {tool["function"]["name"] for tool in req["tools"]}
            assert req["messages"][-1]["tool_call_id"] == "call1"
            assert "example" in req["messages"][-1]["content"]


    if protocol == "responses":
        requests.clear()
        repeat_reads.set()
        try:
            run = send(path + "/turns", "POST", {"message":"loop-probe"})["run_id"]
            for _ in range(250):
                if not send(path + "/progress")["turns"]:
                    break
                time.sleep(.02)
            page = send(f"{path}/runs?run_id={run}&limit=3")["runs"][0]
            assert page["status"] == "paused" and page["stats"]["loop_pause"], page
            assert len(requests) == 7, len(requests)
        finally:
            repeat_reads.clear()
        send(f"{path}/runs/{run}/resume", "POST")
        for _ in range(250):
            if not send(path + "/progress")["turns"]:
                break
            time.sleep(.02)
        page = send(f"{path}/runs?run_id={run}&limit=3")["runs"][0]
        assert page["status"] == "succeeded" and len(requests) == 8, page
        print("PASS repeated reads pause after checkpoint and resume without replay")
        check_context(send,project)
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
        page = send(path + "/runs?run_limit=7")
        runs = page["runs"]
        assert len(runs) <= 7 and page.get("earlier_run") == runs[0]["id"]
        while page.get("earlier_run"):
            cursor = page["earlier_run"]
            page = send(f"{path}/runs?run_limit=7&before_run={cursor}")
            assert 0 < len(page["runs"]) <= 7 and page["runs"][-1]["id"] < cursor
            runs = page["runs"] + runs
        assert [r["id"] for r in runs] == sorted(set(r["id"] for r in runs))
        latest = runs[-1]
        assert latest["status"] == "succeeded" and latest["workspace_id"] == second["id"]
        assert [s["kind"] for s in latest["steps"]] == ["model", "tool", "model"]
        assert all(s["status"] == "completed" for s in latest["steps"])
        assert any(run["status"] == "cancelled" for run in runs)
        send(spaces + "/" + str(second["id"]), "DELETE")
        assert len(send(spaces)["workspaces"]) == 1 and (other / "note").is_file()
        check_turn_control(send, local)


with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    root = Path(folder).resolve()
    (root / "note").write_text("example")
    (root / "supervisor").mkdir()
    (root / "supervisor/POLICY.md").write_text("---\nenabled: false\n---\n测试夹具\n")
    isolated_env = {k: v for k, v in os.environ.items() if not k.startswith(("DOGO_", "LLM_"))}

    for protocol in ("chat/completions", "responses"):
        env = dict(isolated_env, HOME=str(root), DOGO_CHATGPT_DIR=str(root / "empty-credentials"),
                   LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/{protocol}",
                   LLM_API_KEY="test", LLM_MODEL="remote", DOGO_OMLX_MODEL="local",
                   DOGO_OMLX_PORT=str(server.server_port), DOGO_DB_PATH=str(root / "test.db"),
                   DOGO_DEFAULT_WORKSPACE=str(root / "ordinary"), NO_PROXY="127.0.0.1",
                   DOGO_FEATURES=sys.argv[2])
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
                 LLM_SECOND_MODELS="remote", DOGO_CHATGPT_DIR=str(root / "empty-credentials"),
                 DOGO_MODEL_CAPABILITIES=str(root / "model-capabilities.json"))
    with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--stdio"], cwd=root, env=extra,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            send = client(proc)
            catalog = send("models")
            assert {m["id"] for m in catalog["models"]} == {"remote", "gateway/second/remote", "omlx/local"}
            assert "second-test-key" not in json.dumps(catalog)
            # 来源面板按订阅与连接分组，模型名、来源和模型选择器分别可读。
            assert {m["id"]: (m["name"], m["source"], m["source_id"]) for m in catalog["models"]} == {
                "remote": ("remote", "默认网关", "gateway"),
                "gateway/second/remote": ("remote", "Second", "gateway:second"),
                "omlx/local": ("local", "oMLX 本地", "omlx"),
            }
            listing = send("model-sources")
            # 命令行助手始终保留入口，未配置路径时是空白卡片。
            assert [s["id"] for s in listing["sources"] if s["kind"] != "cli"] == ["chatgpt", "grok", "omlx", "gateway", "gateway:second"]
            assert {s["id"] for s in listing["sources"] if s["kind"] == "cli"} <= {"cli:workbuddy", "cli:grok"}
            assert all(s["editable"] and s["state"] == "off" and not s["models"]
                       for s in listing["sources"] if s["kind"] == "cli")
            sources = {s["id"]: s for s in listing["sources"]}
            assert sources["chatgpt"]["state"] == "off" and not sources["chatgpt"]["models"]
            assert sources["grok"]["state"] == "off"
            assert sources["omlx"]["state"] == "loaded" and [m["id"] for m in sources["omlx"]["models"]] == ["omlx/local"]
            assert sources["gateway:second"]["editable"] is False and sources["omlx"]["editable"] is True
            # 网关模型由连接决定，未知模型也不能写进披露范围。
            send("model-sources", "PUT", {"id": "gateway", "exposed": []}, expect_error=True)
            send("model-sources", "PUT", {"id": "omlx", "exposed": ["omlx/missing"]}, expect_error=True)
            # 隐藏本机模型后它不再出现在模型选择器。
            hidden = send("model-sources", "PUT", {"id": "omlx", "exposed": []})
            assert next(s for s in hidden["sources"] if s["id"] == "omlx")["state"] == "idle"
            assert {m["id"] for m in send("models")["models"]} == {"remote", "gateway/second/remote"}
            # 扫描本机 oMLX 后可以勾选 .env 未声明的模型。
            assert send("model-sources/local", "POST")["models"] == ["local", "scanned-model"]
            scanned = send("model-sources", "PUT", {"id": "omlx", "exposed": ["omlx/local", "omlx/scanned-model"]})
            assert {m["id"] for m in scanned["sources"][2]["models"]} == {"omlx/local", "omlx/scanned-model"}
            assert {m["id"] for m in send("models")["models"]} == {"remote", "gateway/second/remote", "omlx/local", "omlx/scanned-model"}
            # 恢复为只披露 .env 声明的模型，后续用例沿用原有模型集合。
            send("model-sources", "PUT", {"id": "omlx", "exposed": ["omlx/local"]})
            assert {m["id"] for m in send("models")["models"]} == {"remote", "gateway/second/remote", "omlx/local"}
            # 重新扫描命令行助手：即使路径未配置也返回两个适配器的元数据。
            cli = send("model-sources/cli", "POST")
            assert [(c["id"], c["key"]) for c in cli["cli"]] == [
                ("cli:workbuddy", "DOGO_WORKBUDDY_CLI"), ("cli:grok", "DOGO_GROK_CLI")]
            assert {s["id"] for s in cli["sources"] if s["kind"] == "cli"} <= {"cli:workbuddy", "cli:grok"}
            print("PASS model sources, exposed models and local model scan")
            for ref, route, token in [("remote", "/v1/responses", "test"),
                                      ("gateway/second/remote", "/second/chat/completions", "second-test-key")]:
                agent = choose_model(send, ref)
                chat = send("conversations", "POST")
                requests.clear()
                send(f"conversations/{chat['id']}/messages", "POST", {"message": "probe"})
                assert requests and all(p == route and a == "Bearer " + token and b["model"] == "remote"
                                        for p, a, b in requests)
                if ref == "remote":
                    requests.clear()
                    path = f"conversations/{chat['id']}"
                    assert send(path + "/messages", "POST", {"message": "bad-json"})["messages"][-1]["content"] == "ok"
                    step = send(path + "/runs")["runs"][-1]["steps"][0]
                    assert len(requests) == 2 and step["usage"]["retries"] == 1
                    diagnostic, = json.loads(step["detail"])["attempt_errors"]
                    assert diagnostic["retrying"] and diagnostic["transport"]["http_status"] == 200
                    assert diagnostic["transport"]["streaming"] is False and "字段类型" in diagnostic["cause"]
                    assert "secret-response" not in str(step) and "127.0.0.1" not in str(step)
            check_window(send, agent["id"])
            transient=f"conversations/{chat['id']}"
            requests.clear()
            assert send(transient+"/messages","POST",{"message":"drop-before"})["messages"][-1]["content"]=="public text"
            assert len(requests)==2
            requests.clear()
            send(transient+"/messages","POST",{"message":"drop-after"},expect_error=True)
            assert len(requests)==1
            history=send(transient+"/messages?timeline=true")["messages"]
            failed=history[-1]
            assert failed["status"]=="failed" and failed["content"]=="drop-after"
            assert failed["review"]["failures"][0]["partial"]=="public text"
            assert "hidden" not in str(history) and "second-test-key" not in str(history)
            print("PASS interrupted transport retries only before visible output")
            for probe, attempts in [("decode-after", 1), ("decode-always", 3), ("broken-body", 3)]:
                requests.clear()
                send(transient + "/messages", "POST", {"message": probe}, expect_error=True)
                step = send(transient + "/runs")["runs"][-1]["steps"][0]
                detail = json.loads(step["detail"])
                errors = detail["attempt_errors"]
                assert len(requests) == len(errors) == attempts and detail["input_bytes"] > 0, step
                assert [e["attempt"] for e in errors] == list(range(1, attempts + 1))
                assert [e["retrying"] for e in errors] == [True] * (attempts - 1) + [False]
                assert all(e["partial"] == (probe == "decode-after") for e in errors)
                assert all(e["transport"]["stream_bytes"] > 0 for e in errors)
                assert (errors[-1]["transport"]["first_content_ms"] is not None) == (probe == "decode-after")
                assert all(s not in str(step) for s in ["secret-response", "visible", "second-test-key", "127.0.0.1"])
                if probe != "broken-body":
                    assert "JSON" in step["result"] and "解码失败" in step["result"]
            print("PASS decode retry limit, partial output protection and redacted attempt history")
            sol = "openai/gpt-6.2-sol"
            profile=dict(name="Demo",url=f"http://127.0.0.1:{server.server_port}/dynamic/responses",api_key="private-demo",
                         models=["busy","ready",sol],input_price=2.5,output_price=10)
            presets={p["id"]:p for p in send("providers")["presets"]}
            assert {"opencode-go","opencode-go-responses","openai","deepseek","openrouter"} <= presets.keys()
            assert presets["openai"]["url"].endswith("/responses")
            assert presets["opencode-go"]["public"] and not presets["openai"]["public"]
            send("providers/models","POST",profile,expect_error=True)
            send("providers/models","POST",dict(name="openai",url=presets["openai"]["url"]),expect_error=True)
            send("providers","PUT",dict(profile,url="http://example.org/responses"),expect_error=True)
            public=send("providers","PUT",profile)["providers"][0]
            assert "private-demo" not in str(public)
            assert public["revision"]==1
            send("providers/models","POST",dict(public,url=presets["openai"]["url"]),expect_error=True)
            send("providers","PUT",profile,expect_error=True)
            send("providers","PUT",dict(public,url=profile["url"]+"2/responses"),expect_error=True)
            public=send("providers","PUT",public)["providers"][0]
            assert public["revision"]==2
            sol_ref = "gateway/demo/" + sol
            sol_choice = next(m for m in send("models")["models"] if m["id"] == sol_ref)
            assert sol_choice["efforts"] == ["low", "medium", "high", "xhigh", "max"]
            sol_agent = choose_model(send, sol_ref, effort="xhigh")
            sol_chat = send("conversations", "POST")
            requests.clear()
            send(f"conversations/{sol_chat['id']}/messages", "POST", {"message": "probe"})
            assert len(requests) == 1 and requests[0][2]["model"] == sol
            assert requests[0][2]["reasoning"]["effort"] == "xhigh"

            config_file = Path(send("model-capabilities")["path"])
            assert config_file == root / "model-capabilities.json" and not config_file.exists()
            def editor():
                return send("model-capabilities/editor")
            def save_config(content, document, **options):
                return send("model-capabilities", "PUT", dict(
                    content=content, original=document["content"], exists=document["exists"]), **options)
            original = editor()
            assert Path(original["path"]) == config_file and not original["exists"] and not config_file.exists()
            rules = json.loads(original["content"])
            rules.insert(0, dict(sources=["api"], match=["ready"], efforts=["low", "high"], default_effort="high"))
            content = json.dumps(rules, indent=2) + "\n"
            save_config("[", original, expect_error=True)
            assert not config_file.exists()
            assert save_config(content, original)["rules"] == len(rules)
            assert editor() == dict(path=str(config_file), exists=True, content=content)
            ready_ref = "gateway/demo/ready"
            def ready_choice():
                return next(m for m in send("models")["models"] if m["id"] == ready_ref)
            assert ready_choice()["efforts"] == ["low", "high"]
            assert ready_choice()["default_effort"] == "high"
            stale = editor()
            config_file.write_text("[")
            save_config("[]", stale, expect_error=True)
            assert config_file.read_text() == "["
            send("model-capabilities/reload", "POST", expect_error=True)
            assert send("model-capabilities")["warning"]
            assert ready_choice()["efforts"] == ["low", "high"]
            broken = editor()
            assert broken["exists"] and broken["content"] == "["
            save_config(content, broken)
            assert config_file.read_text() == content and send("model-capabilities")["warning"] is None
            assert send("model-capabilities/reload", "POST")["rules"] == len(rules)
            print("PASS in-app model capabilities editor, live apply, stale draft protection and invalid file recovery")

            agent = choose_model(send, "gateway/demo/busy")
            path="conversations/"+str(send("conversations","POST")["id"])
            check_gateway_retries(send, path, ready_ref)
        finally:
            proc.stdin.close()
    print("PASS global model choices, same-name routing and independent credentials")
    # Simulate an upstream catalog response cached for a specific gateway.
    cache = root / "test.db.connections" / "upstream-capabilities.json"
    cache.write_text(json.dumps({
        sol_ref: dict(efforts=["low", "medium", "high"], reasoning_supported=True),
        ready_ref: dict(reasoning_supported=True),
        "gateway/demo/busy": dict(efforts=[]),
    }))
    replaced = dict(extra, LLM_MODEL="replacement", DOGO_OMLX_MODEL="replacement", LLM_PROVIDERS="")
    with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--stdio"], cwd=root, env=replaced,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            send = client(proc)
            assert send("agents")["agents"] == [dict(id=agent["id"], name="DogO", model="gateway/demo/busy")]
            assert send("providers")["providers"]==[public]
            choices = {m["id"]: m for m in send("models")["models"]}
            assert choices[sol_ref]["efforts"] == ["low", "medium", "high"]
            assert choices[ready_ref]["efforts"] == ["low", "high"]
            assert not choices["gateway/demo/busy"]["efforts"]
            check_gateway_retries(send, path, ready_ref)
            send("providers","DELETE",public)
            assert not any(m["id"].startswith("gateway/demo/") for m in send("models")["models"])
            print("PASS same-model 429 retries, explicit selection, private credentials and provider settings across restart")
            requests.clear()
            chat = send("conversations", "POST")
            for removed in [None, "remote", "omlx/local", "gateway/second/remote"]:
                request = {"message": "probe"}
                if removed:
                    request["inference"] = {"model": removed}
                failure = send(f"conversations/{chat['id']}/messages", "POST", request, expect_error=True)
                reason = "本轮模型或思考档位不可用" if removed else "已从全局配置移除"
                assert reason in failure["error"], (removed, failure)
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
            assert choose_model(send, "omlx/local")["id"]
        finally:
            proc.stdin.close()
    print("PASS unreadable subscription does not block local and gateway choices")
    # A saved subscription exposes only listed models; the panel discloses a subset.
    profile = root / "chatgpt-profile"
    profile.mkdir()
    (profile / "profile.json").write_text(json.dumps({
        "host": "https://chatgpt.com", "client_id": "dogo",
        "session": {"subject": "user", "id_token": "id", "access_token": "token",
                    "refresh_token": "refresh", "scope": "resource.invoke chatgpt.tokens.use.direct",
                    "expires_at": 9999999999},
        "models": [{"slug": "gpt-6.2-sol", "display_name": "GPT-6.2 Sol", "visibility": "list"},
                   {"slug": "gpt-5.4-codex", "visibility": "list"},
                   {"slug": "carrier-hidden", "visibility": "hide"}],
    }))
    subscribed = dict(env, DOGO_CHATGPT_DIR=str(profile), DOGO_DB_PATH=str(root / "subscription.db"))
    with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--stdio"], cwd=root, env=subscribed,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            send = client(proc)
            chatgpt = next(s for s in send("model-sources")["sources"] if s["id"] == "chatgpt")
            assert chatgpt["state"] == "loaded" and chatgpt["name"] == "ChatGPT 订阅", chatgpt
            assert [(m["id"], m["name"], m["exposed"]) for m in chatgpt["models"]] == [
                ("chatgpt/gpt-6.2-sol", "GPT-6.2 Sol", True),
                ("chatgpt/gpt-5.4-codex", "gpt-5.4-codex", True)]
            assert {m["id"]: m["source"] for m in send("models")["models"] if m["id"].startswith("chatgpt/")} == {
                "chatgpt/gpt-6.2-sol": "ChatGPT 订阅", "chatgpt/gpt-5.4-codex": "ChatGPT 订阅"}
            # 只披露一个订阅模型，另一个留在目录里但不再出现在选择器。
            listed = send("model-sources", "PUT", {"id": "chatgpt", "exposed": ["chatgpt/gpt-6.2-sol"]})
            assert [(m["id"], m["exposed"]) for m in
                    next(s for s in listed["sources"] if s["id"] == "chatgpt")["models"]] == [
                ("chatgpt/gpt-6.2-sol", True), ("chatgpt/gpt-5.4-codex", False)]
            assert {m["id"] for m in send("models")["models"]} == {"remote", "omlx/local", "chatgpt/gpt-6.2-sol"}
            send("model-sources", "PUT", {"id": "chatgpt", "exposed": ["chatgpt/carrier-hidden"]}, expect_error=True)
        finally:
            proc.stdin.close()
    print("PASS ChatGPT subscription sources and disclosed models")
    # Kill the desktop service while the first command awaits approval and another run is queued.
    binary = str(Path(sys.argv[1]).resolve())
    def launch():
        return subprocess.Popen([binary, "--stdio"], cwd=root, env=env, stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, text=True)
    with launch() as proc:
        send = client(proc)
        local = choose_model(send, "omlx/local")["id"]
        policy = f"agents/{local}/tools"
        send(policy, "PUT", dict(send(policy), run_command=True))
        project = send("projects", "POST", dict(name="restart", workspace_root=str(root)))
        chat = send("conversations", "POST", {"project_id": project["id"]})
        path = f'conversations/{chat["id"]}'
        send(path + "/turns", "POST", {"message": "command:touch orphan","request_id":"crash-case"})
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
        assert send(path+"/turns","POST",{"message":"command:touch orphan","request_id":"crash-case"}) == {"run_id":runs[0]["id"],"duplicate":True}
        send(path+f'/runs/{runs[0]["id"]}/resume',"POST",{})
        for _ in range(300):
            if not send(path + "/progress")["turns"]: break
            time.sleep(.02)
        restored = send(path + "/runs")["runs"][0]
        assert restored["status"]=="succeeded" and not (root/"orphan").exists(), restored
        proc.stdin.close()
    print("PASS crash recovery, queued runs and pending approvals, exclusive database ownership")
    # 桌面管道使用同一个审批入口。中断的普通工具不能被恢复为已授权。
    rules = root / "policy.json"
    rules.write_text(json.dumps({"default": "allow", "rules": [
        {"id": "confirm-note", "tool": "read_file", "when": {"/path": "note"}, "action": "ask"}
    ]}))
    env.update(DOGO_TOOL_POLICY_PATH=str(rules), DOGO_DB_PATH=str(root / "approval.db"))
    with launch() as proc:
        send = client(proc)
        local = send("agents")["default_agent_id"]
        policy = f"agents/{local}/tools"
        send(policy, "PUT", dict(send(policy), read_file=True))
        project = send("projects", "POST", dict(name="approval", workspace_root=str(root)))
        chat = send("conversations", "POST", {"project_id": project["id"]})
        path = f'conversations/{chat["id"]}'
        for stop in (False, True):
            send(path + "/turns", "POST", {"message":"read-note"})
            for _ in range(250):
                turns = send(path + "/progress")["turns"]
                if turns and turns[0].get("command"):
                    break
                time.sleep(.02)
            else:
                raise AssertionError("read_file never reached approval")
            turn, = turns
            card = turn["command"]
            assert card["kind"] == "tool" and card["once"] and card["rule"] == "confirm-note"
            assert card["source"] == "builtin" and card["tool"] == "read_file"
            assert json.loads(card["arguments"]) == {"path":"note"} and card["directory"] == str(root)
            endpoint = path + f'/turns/{turn["id"]}/commands/{card["id"]}'
            if stop:
                proc.kill()
                break
            send(endpoint, "POST", {"allow":True})
            for _ in range(250):
                if not send(path + "/progress")["turns"]:
                    break
                time.sleep(.02)
            step, = [s for s in send(path + "/runs")["runs"][0]["steps"] if s["name"] == "read_file"]
            assert step["status"] == "completed" and json.loads(step["detail"])["approval"] == "manual"
    with launch() as proc:
        send = client(proc)
        try:
            run = next(r for r in send(path + "/runs")["runs"] if r["id"] == turn["id"])
            assert run["status"] == "interrupted" and run["steps"][-1]["status"] == "not_executed"
            send(endpoint, "POST", {"allow":True}, expect_error=True)
            send(path + "/turns", "POST", {"message":"read-again"})
            for _ in range(250):
                turns = send(path + "/progress")["turns"]
                if turns and turns[0].get("command"):
                    break
                time.sleep(.02)
            else:
                raise AssertionError("new approval missing after restart")
            new, = turns
            assert new["command"]["id"] != card["id"]
            current = path + f'/turns/{new["id"]}/commands/'
            send(current + str(card["id"]), "POST", {"allow":True}, expect_error=True)
            send(current + str(new["command"]["id"]), "POST", {"allow":False})
        finally:
            proc.stdin.close()
    del env["DOGO_TOOL_POLICY_PATH"]
    print("PASS desktop tool approvals, audit and restart while pending")
    server.shutdown()
print("PASS desktop IPC, model routing, shared history, file tool and local streaming")
