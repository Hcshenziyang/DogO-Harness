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
recover_model = threading.Event()


class Model(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append((self.path, self.headers.get("Authorization"), body))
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
            if messages[0].get("role") == "system" and "flow-fixture" in messages[0]["content"]:
                reply = flow_response(messages)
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


def flow_response(messages):
    def call(name, /, **kwargs):
        return {"tool_calls": [{"index": 0, "type": "function", "id": "fixture-" + name,
                "function": {"name": name, "arguments": json.dumps(kwargs)}}],
                "reasoning_content": "opaque-for-tool-replay"}
    system = messages[0]["content"]
    last = messages[-1]
    if last["role"] == "user" and last["content"] == "load-global":
        return call("load_skill", name="global/python")
    if last["role"] == "user" and last["content"] == "load-detail":
        return call("read_memory", name="personal/detail.md")
    if last["role"] == "user" and last["content"] == "save-detail":
        return call("write_memory", name="written.md", body="assistant-note")
    if "implement-flow-fixture" in system:
        if last["role"] == "user":
            return call("read_file", path="code.py", start_line=2, end_line=2)
        if last["tool_call_id"] == "fixture-read_file":
            return call("edit_file", path="code.py", old_text="return 41", new_text="return 42")
        return {"content": "implementation-summary"}
    if "review-flow-fixture" in system:
        if last["role"] == "user":
            return call("write_file", path="blocked", content="must fail")
        return call("review_changes",verdict="approve",summary="review-summary")
    if "review_changes" in system:
        return call("review_changes",verdict="approve",summary="lead-summary")
    return {"content": "lead-summary"}


def check_workflow(send, root):
    profile = dict(revision=0, read_file=True, write_file=True, memory_update=True,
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
    catalog=f'{spaces}/{space["id"]}/skills'
    def skill(name, version, needs=""):
        return f"---\nname: {name}\nversion: {version}\nrequires: {needs}\n---\n# use {name}"
    def install(name, version="1", deps="", error=False):
        return send(catalog,"POST",dict(name=name,action="install",body=skill(name,version,deps)),expect_error=error)
    def meta(name):
        return next(s for s in send(catalog+"?name="+name)["skills"] if s["name"]==name)
    install("dependent",deps="base@1",error=True)
    install("base")
    install("dependent",deps="base@1")
    assert meta("dependent")["requires"]==["base@1"]
    revision=meta("base")["revision"]
    send(catalog,"POST",dict(action="update",name="base",body=skill("base","2"),revision=revision),expect_error=True)
    send(catalog,"POST",dict(action="update",name="base",body=skill("base","1","dependent"),revision=revision),expect_error=True)
    send(catalog,"POST",dict(action="remove",name="base",revision=revision),expect_error=True)
    send(catalog,"POST",dict(action="remove",name="dependent",revision=meta("dependent")["revision"]))
    send(catalog,"POST",dict(action="update",name="base",body=skill("base","2"),revision=revision))
    send(catalog,"POST",dict(action="remove",name="base",revision=revision),expect_error=True)
    assert meta("base")["version"]=="2"
    send(catalog,"POST",dict(action="remove",name="base",revision=meta("base")["revision"]))
    print("PASS Skill install, version pin, dependencies, cycle and stale update guard")
    # 两个来源同名时，显式全局绑定不会跟着项目切换或退化成项目技能。
    global_skill = dict(action="install", name="python", body="# private-global\nglobal-only-body")
    send("skills", "POST", global_skill)
    item = send("skills?name=python")["skills"][0]
    assert item["body"] == global_skill["body"] and item["path"] == "skills/python/SKILL.md"
    assert meta("python")["body"].endswith("python-hidden-body")
    def probe(owner, project_id=None, prompt="probe"):
        chat = send("conversations", "POST", dict(agent_id=owner["id"], project_id=project_id))
        requests.clear()
        send(f'conversations/{chat["id"]}/messages', "POST", dict(message=prompt))
        send(f'conversations/{chat["id"]}', "DELETE")
        return [r[2] for r in requests]

    bound = agent("bound", skill_mode="pinned", skills=["global/python"])
    for pid in (None, project["id"]):
        req, = probe(bound, pid)
        assert "global-only-body" in str(req) and "python-hidden-body" not in str(req)
        assert "read_file" in {t["function"]["name"] for t in req["tools"]}
    unbound = agent("unbound")
    assert "private-global" not in str(probe(unbound, project["id"], "$global/python"))
    selected = agent("selected", skill_mode="auto", skills=["global/python"])
    req, = probe(selected, project["id"], "$global/python $python")
    assert "global-only-body" in str(req) and "python-hidden-body" in str(req)
    req, replay = probe(selected, None, "load-global")
    assert "global-only-body" not in str(req) and "global-only-body" in replay["messages"][-1]["content"]
    tools = f'agents/{selected["id"]}/tools'
    send(tools, "PUT", dict(send(tools), read_file=False))
    assert "private-global" not in str(probe(selected))
    send("skills", "POST", dict(action="remove", name=item["name"], revision=item["revision"]))
    assert "private-global" not in str(probe(bound, project["id"]))
    print("PASS global skills: explicit agent binding, project isolation, load_skill, revocation and uninstall")
    docs = root / "markdown"
    (docs/"personal/MEMORY.md").write_text("shared-entry")
    (docs/"personal/detail.md").write_text("shared-detail")
    current = agent("notes", personal_notes=True, project_notes=True)
    send(f'projects/{project["id"]}/notes')
    project_docs = docs / "projects" / str(project["id"])
    (project_docs/"NOTES.md").write_text("project-entry")
    (project_docs/"scope.md").write_text("project-detail")
    req, = probe(unbound, project["id"])
    assert all(tag not in str(req) for tag in ["shared-entry","detail.md","project-entry","scope.md"])
    req, replay = probe(current, None, "load-detail")
    assert "shared-entry" in str(req) and "personal/detail.md" in str(req)
    assert "project-entry" not in str(req) and "scope.md" not in str(req)
    assert "shared-detail" not in str(req) and "shared-detail" in replay["messages"][-1]["content"]
    req, replay = probe(current, project["id"], "save-detail")
    assert "project-entry" in str(req) and "project/scope.md" in str(req) and "project-detail" not in str(req)
    assert (docs/"agents"/str(current["id"])/"written.md").read_text()=="assistant-note"
    # 同助手切项目及同项目切助手，文件索引与正文都不得扩大作用域。
    other_root = root / "other-notes"
    other_root.mkdir()
    other = send("projects", "POST", dict(name="other-notes", workspace_root=str(other_root)))
    req, = probe(current, other["id"])
    assert "project-entry" not in str(req) and "scope.md" not in str(req)
    assert "agent/written.md" in str(req)
    req, = probe(unbound, project["id"])
    assert "agent/written.md" not in str(req) and "assistant-note" not in str(req)
    policy = f'agents/{current["id"]}/tools'
    send(policy, "PUT", dict(send(policy), read_file=False, memory_update=False))
    req, = probe(current, project["id"])
    assert "project-entry" not in str(req) and "scope.md" not in str(req)
    assert "write_memory" not in {t["function"]["name"] for t in req["tools"]}
    print("PASS opt-in personal and project Markdown, lazy loading, private write and revocation")
    external = send("agents","POST",dict(name="external-only",model="cli/grok"))
    req, = probe(unbound)
    assert "external-only" not in str(req)
    approved = agent("approved", teammates=[external["id"]])
    req, = probe(approved)
    assert "external-only" in str(req)
    print("PASS command-line assistants require explicit team membership")
    source = root / "code.py"
    tail = "# untouched\n" * 8000
    source.write_text("def answer():\n    return 41\n" + tail)
    developer = agent("implement", role="开发", effort="high", skill_mode="pinned", skills=["python"])
    reviewer = agent("review", role="评审", quick=True, effort="high", skill_mode="off")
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
    assert review["thinking"]["type"] == "enabled" and review["reasoning_effort"] == "high"
    assert "快速回复" not in str(review) and "python-summary" not in str(review)
    assert not {t["function"]["name"] for t in review["tools"]} & {
        "write_file", "edit_file", "edit_range", "load_skill", "memory_update", "run_command", "delegate_task"}
    assert "error" in json.loads(denied["messages"][-1]["content"])
    assert "turn-one" not in str(final) and "turn-two" in str(final)
    assert all(f"{name}-summary" in str(final) for name in ("implementation", "review", "python"))
    assert "python-hidden-body" not in str(final)
    task=send(path+"/runs")["runs"][-1]
    draft=send(path+f'/runs/{task["id"]}/skill')
    assert "edit_file" in draft["body"] and "opaque-for-tool-replay" not in draft["body"]
    assert not (root/".agents"/"skills"/draft["name"]).exists()
    steps = task["steps"]
    assert [s["agent_id"] for s in steps if s["name"] == "workflow_stage"] == [developer["id"], reviewer["id"]]
    assert json.loads([s for s in steps if s["kind"]=="model"][-1]["detail"])["omitted"] == 2
    assert steps[-1]["name"]=="publish_files" and steps[-1]["status"]=="completed"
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


def check_jobs(send,project,root,local):
    pid=project["id"]
    def new(agent,project_id=pid):
        return send("conversations","POST",dict(project_id=project_id,agent_id=agent))["id"]
    def wait(condition):
        for _ in range(300):
            if condition(): return
            time.sleep(.02)
        raise AssertionError(send("tasks"))
    send("tasks","PUT",dict(project=pid,priority=4))
    send("tasks","PUT",dict(project=pid,priority=6),expect_error=True)
    assert send("tasks")["priorities"][str(pid)] == 4
    a,b,c=new(local),new(1),new(1,None)
    # A 等待流结束。B 属于同一项目，C 未绑定项目，两者都可以先完成。
    # A 自己的下一条消息仍须等当前回合结束。
    resume.clear()
    def status(chat):
        return next(r["status"] for r in send("tasks")["runs"] if r["chat"]["id"]==chat)
    try:
        for chat in (a,a,b,c):
            send(f"conversations/{chat}/turns","POST",dict(message="work"))
        wait(lambda:status(b)=="succeeded" and status(c)=="succeeded")
        monitor = send("monitor")
        assert monitor["running"] == 1 and monitor["queued"] == 1
        assert {item["status"] for item in monitor["rows"]} == {"running","queued"}
        for item in monitor["rows"]:
            assert item["chat"]["id"] == a and item["chat"]["project_id"] == pid
            assert item["project"] == project["name"]
            assert "message" not in item and "error" not in item
        assert send("monitor?section=recent")["month"]["tokens"] > 0
        send("monitor?section=other", expect_error=True)
        send("monitor", "POST", {}, expect_error=True)
    finally:
        resume.set()
    wait(lambda: not send(f"conversations/{a}/progress")["turns"])
    assert [r["status"] for r in send(f"conversations/{a}/runs")["runs"]] == ["succeeded"] * 2
    target=new(1)
    spec=dict(chat=target,agent_id=1,message="scheduled")
    send("tasks","POST",dict(spec,repeat=1),expect_error=True)
    send("tasks","POST",dict(spec,watch="../escape"),expect_error=True)
    first=send("tasks","POST",spec)["id"]
    def job(id):
        return next(j for j in send("tasks")["jobs"] if j["id"]==id)
    wait(lambda:job(first)["last_run"] and status(target)=="succeeded")
    assert job(first)["due"]==0
    assert first not in [j["id"] for j in send("monitor?section=schedules")["rows"]]
    watched=root/"trigger.txt"
    watched.write_text("first")
    event=send("tasks","POST",dict(spec,watch=watched.name))["id"]
    timers = send("monitor?section=schedules")
    assert timers["schedules"] == 1 and timers["rows"][0]["watch"]
    assert timers["rows"][0]["chat"]["id"] == target and "spec" not in timers["rows"][0]
    watched.write_text("second")
    wait(lambda:job(event)["last_run"] and status(target)=="succeeded")
    assert len(send(f"conversations/{target}/runs")["runs"])==2
    for job_id in (event,first):send(f"tasks/{job_id}","DELETE")
    assert not send("tasks")["jobs"]
    print("PASS project priority, concurrent chats, per-chat ordering, durable timer, event and removal")

def check_context(send,project):
    notes=f'projects/{project["id"]}/notes'
    note=dict(revision=0,body="shared-knowledge-fixture")
    assert send(notes,"PUT",note)["revision"]==1
    send(notes,"PUT",note,expect_error=True)
    assert send(notes)["body"]==note["body"]
    policy=send("agents/1/tools")
    witness=send("agents","POST",dict(name="reader",model="remote",preferences=dict(history_turns=1,summarize=True,project_notes=True),tools=dict(policy,revision=0,read_file=True)))
    def new(pid):
        return "conversations/"+str(send("conversations","POST",dict(agent_id=witness["id"],project_id=pid))["id"])+"/messages"
    chat=new(project["id"])
    requests.clear()
    for message in ("archive-raw","recent","recall"):
        send(chat,"POST",dict(message=message))
    before,after=[req for _,_,req in requests[-2:]]
    assert "archive-raw" in before["instructions"] and "archive-raw" not in str(before["input"]),before
    assert "archive-raw" in after["input"][-1]["output"]
    latest=send(chat+"?limit=1")
    assert [m["content"] for m in latest["messages"]]==["recall","ok"]
    earlier=send(chat+f'?limit=1&before={latest["earlier"]}')
    assert earlier["messages"][0]["content"]=="recent"
    for pid in (project["id"],None):
        send(new(pid),"POST",dict(message="scope"))
        assert (note["body"] in requests[-1][2].get("instructions","")) == bool(pid)
    print("PASS paginated history, summaries, raw recall and project-scoped notes")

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
        inbox = send("monitor?section=attention")
        assert inbox["attention"] >= 1 and any(r["id"] == turn["id"] and r["pending"] for r in inbox["rows"])
        assert command not in json.dumps(inbox, ensure_ascii=False)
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
    print("PASS live permission switch keeps the pending card and applies afterwards")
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
    recover_model.set()
    restore = chat + f'/runs/{run["id"]}/resume'
    receipt = send(restore, "POST", {})
    assert receipt["run_id"] == run["id"]
    wait_until(lambda turns: not turns)
    saved = send(chat + "/runs")["runs"][-1]
    assert saved["status"] == "succeeded" and len([s for s in saved["steps"] if s["name"]=="run_command"]) == 1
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
    assert set(initial) == {"revision", "sandbox", "child_commands", "child_mcp", "allow_commands", "execution", "transfer"}
    send(f"projects/{project_id}/{agent_path}/permissions", expect_error=True)
    send(rules_path, "PUT", dict(initial, run_command=False), expect_error=True)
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
    assert not send("agents/1/execution/"+str(grant["id"]),"DELETE")["revoked"]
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
    terminals=f"projects/{project_id}/terminals"
    workspace=send(space_url)["workspaces"][0]["id"]
    agent_id=int(policy.split("/")[1])
    def launch_terminal(cmd):
        data=send(terminals,"POST",dict(workspace_id=workspace,agent_id=agent_id,command=cmd))
        return terminals+"/"+data["id"]
    def await_session(handle,condition):
        for _ in range(250):
            state=send(handle,"POST",dict(action="read"))
            if condition(state):return state
            time.sleep(.02)
        raise AssertionError(state)
    send("terminals","POST",dict(workspace_id=workspace,agent_id=agent_id,command="pwd"),expect_error=True)
    send(terminals,"POST",dict(workspace_id=default_id,agent_id=agent_id,command="pwd"),expect_error=True)
    session = send("terminals","POST",dict(agent_id=agent_id,command="pwd"))
    assert session["workspace_id"] == default_id and session["root"] == str(default)
    assert send("terminals")["sessions"][0]["id"] == session["id"] and not send(terminals)["sessions"]
    send(terminals+"/"+session["id"],"POST",dict(action="read"),expect_error=True)
    handle = "terminals/"+session["id"]
    assert await_session(handle,lambda s:s["status"]=="exited")["output"].strip() == str(default)
    send(handle,"POST",dict(action="forget"))
    handle=launch_terminal("test -t 0 && printf prompt && read value && printf 'echo=%s' \"$value\"")
    await_session(handle,lambda s:"prompt" in s["output"])
    send(f"projects/{project_id}","DELETE",dict(confirm=True),expect_error=True)
    send(handle,"POST",dict(action="input",input="passed\n"))
    state=await_session(handle,lambda s:s["status"]=="exited")
    assert "echo=passed" in state["output"] and state["exit_code"]==0
    send(handle,"POST",dict(action="forget"))
    assert send(terminals)["sessions"]==[]
    handle=launch_terminal("printf ready; sleep 8; touch orphan-terminal")
    await_session(handle,lambda s:"ready" in s["output"])
    send(handle,"POST",dict(action="stop"))
    await_session(handle,lambda s:s["status"]=="stopped")
    handle=launch_terminal("sleep 10")
    enable(False)
    await_session(handle,lambda s:s["status"]=="revoked")
    send(terminals,"POST",dict(workspace_id=workspace,agent_id=agent_id,command="pwd"),expect_error=True)
    assert not (root/"orphan-terminal").exists()
    print("PASS PTY input, streamed output, stop and policy revocation")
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


def check_turn_control(send, agent):
    """桌面 stdio 经过本地 Chat Completions 的流式响应，验证同一 Run 可变更方向并保留取消内容。"""
    chat = send("conversations", "POST", {"agent_id": agent})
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
    local = send("agents")["default_agent_id"]
    assert local != 1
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
            assert req["stream"] and resume.is_set()
            assert "read_file" in {tool["function"]["name"] for tool in req["tools"]}
            assert req["messages"][-1]["tool_call_id"] == "call1"
            assert "example" in req["messages"][-1]["content"]


    if protocol == "responses":
        check_context(send,project)
        check_jobs(send,project,root,local)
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
        check_turn_control(send, local)


with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    root = Path(folder).resolve()
    (root / "note").write_text("example")
    for protocol in ("chat/completions", "responses"):
        env = dict(os.environ, LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/{protocol}",
                   LLM_API_KEY="test", LLM_MODEL="remote", DOGO_OMLX_MODEL="local",
                   DOGO_OMLX_PORT=str(server.server_port), DOGO_DB_PATH=str(root / "test.db"),
                   DOGO_DEFAULT_WORKSPACE=str(root / "ordinary"), DOGO_API_PORT="unused", NO_PROXY="127.0.0.1",
                   DOGO_FEATURES="full")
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
            profile=dict(name="Demo",url=f"http://127.0.0.1:{server.server_port}/dynamic/responses",api_key="private-demo",
                         models=["busy","ready"],fallback="ready",input_price=2.5,output_price=10)
            send("providers","PUT",dict(profile,url="http://example.org/responses"),expect_error=True)
            public=send("providers","PUT",profile)["providers"][0]
            assert "private-demo" not in str(public)
            assert public["revision"]==1
            send("providers","PUT",profile,expect_error=True)
            send("providers","PUT",dict(public,url=profile["url"]+"2/responses"),expect_error=True)
            public=send("providers","PUT",public)["providers"][0]
            assert public["revision"]==2
            agent=send("agents","POST",dict(name="dynamic",model="gateway/demo/busy"))
            path="conversations/"+str(send("conversations","POST",dict(agent_id=agent["id"]))["id"])
            requests.clear()
            reply=send(path+"/messages","POST",{"message":"go"})
            assert reply["messages"][-1]["content"]=="ok"
            assert [b["model"] for _,_,b in requests]==["busy","busy","ready"]
            assert all(a=="Bearer private-demo" and b["stream"] for _,a,b in requests)
            usage=send(path+"/runs")["runs"][0]["steps"][0]["usage"]
            assert usage["tokens"]==15 and not usage["estimated"] and usage["retries"]==2 and usage["usd"]==.00006, usage
        finally:
            proc.stdin.close()
    print("PASS global model choices, same-name routing and independent credentials")
    replaced = dict(extra, LLM_MODEL="replacement", DOGO_OMLX_MODEL="replacement", LLM_PROVIDERS="")
    with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--stdio"], cwd=root, env=replaced,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            send = client(proc)
            saved = send("agents")["agents"]
            assert send("providers")["providers"]==[public]
            reply=send(path+"/messages","POST",{"message":"again"})
            assert reply["messages"][-1]["content"]=="ok"
            assert [b["model"] for _,_,b in requests]==["busy","busy","ready"]*2
            demo, = [u for u in send("usage")["usage"] if u["provider"]=="demo"]
            assert demo["requests"]==2 and demo["tokens"]==30 and demo["estimated"]==0, demo
            assert demo["usd"]==.00012, demo
            assert all(a=="Bearer private-demo" for _,a,_ in requests)
            send("providers","DELETE",public)
            assert not any(m["id"].startswith("gateway/demo/") for m in send("models")["models"])
            print("PASS private credentials, 429 backoff, streaming fallback, cumulative usage and costs across restart")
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
    env.update(LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
               LLM_MODEL="deepseek-v4-pro", DOGO_DB_PATH=str(root / "workflow.db"),
               DOGO_DOCUMENTS_DIR=str(root / "markdown"), DOGO_GROK_CLI="/usr/bin/true",
               DOGO_CHATGPT_DIR=str(root / "empty-credentials"))
    with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "--stdio"], cwd=root, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            check_workflow(client(proc), root)
        finally:
            proc.stdin.close()
    server.shutdown()
print("PASS desktop IPC, model routing, shared history, file tool and local streaming")
