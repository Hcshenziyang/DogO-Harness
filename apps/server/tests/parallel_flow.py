"""Run the real stdio backend against a synchronized multi-agent model fixture."""
import json
import os
import select
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


def call(name, label, **args):
    return dict(type="function_call", name=name, call_id=label, arguments=json.dumps(args))


def say(content):
    return [dict(type="message", role="assistant", content=content)]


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
            self.wfile.write(json.dumps({"output": output}).encode())
        except (BrokenPipeError, ConnectionResetError):
            pass


class Scenario:
    def __init__(self, mode, stages, root):
        self.mode, self.stages, self.root = mode, stages, root
        self.arrivals = set()
        self.entered = threading.Event()
        self.release = threading.Event()
        self.writers = set()
        self.edited = threading.Event()
        self.finish = threading.Event()
        self.errors = []
        self.saw_review = False
        self.final = None
        self.active = threading.Lock()

    def respond(self, body):
        who = body["model"]
        last = body["input"][-1]
        tools = {t["name"] for t in body["tools"]}
        if "plan_tasks" in tools:
            assert tools == {"plan_tasks"}
            tasks = [dict(agent_id=s["agent_id"], task=s["task"], read_only=s["read_only"],
                          depends_on=[] if i < 2 else [1,2]) for i,s in enumerate(self.stages)]
            if self.mode == "bad-plan":
                tasks = [dict(tasks[0], agent_id=1)]
            if self.mode == "missing-fields":
                tasks = [dict(agent_id=tasks[0]["agent_id"], task="no read_only or depends_on")]
            return [call("plan_tasks", "plan", tasks=tasks)]
        if who == "lead":
            if self.mode == "delegates" and last.get("role") == "user":
                return [call("delegate_task", f"delegate-{i}", agent_id=t["agent_id"], task=t["task"])
                        for i, t in enumerate(self.stages[:2])]
            self.final = body
            assert "review_changes" in tools and not tools.intersection({"write_file","edit_file","edit_range"})
            if self.mode != "external":
                assert (self.root / "source.py").read_text() == original
            if self.mode == "lead-failure":
                return []
            if self.mode == "lead-text":
                return say("Do not merge.")
            return [call("review_changes","lead-signoff", verdict="approve",summary="verified")]
        if self.mode=="nested" and who=="review":
            assert not tools.intersection({"write_file","run_command","delegate_task"})
            return say("advice-only")
        if self.mode=="resolve" and who=="review":
            if last.get("role")=="user":
                assert "incoming" in last["content"]
                return [call("read_file","take",path="source.py")]
            if last["call_id"]=="take":
                return [call("write_file","fix",path="source.py",content=merged)]
            return say("resolved")
        assert "block_merge" in tools
        if self.mode=="nested" and who=="left":
            assert "delegate_task" in tools
        elif self.mode=="child-command" and who=="left":
            assert "run_command" in tools
        else:
            assert not tools.intersection({"delegate_task", "memory_update", "run_command"})
        if who == "review":
            assert not tools.intersection({"write_file", "edit_file", "edit_range"})
            if self.mode=="dag":
                assert "left-done" in last["content"] and "right-done" not in last["content"]
                assert "supplement" in str(body)
                self.saw_review=True
                self.finish.set()
                return [call("review_changes","early",verdict="approve",summary="review-done")]
            if last.get("role") == "user":
                assert last["content"].index("left-done") < last["content"].index("right-done")
                return [call("read_file", "review-merged", path="source.py")]
            assert last["output"] == merged, last
            assert (self.root / "source.py").read_text() == original
            self.saw_review = True
            if self.mode == "review-block":
                return [call("block_merge", "blocked", reason="missing regression test")]
            if self.mode == "review-text":
                return say("审查不通过，请勿合并。")
            if self.mode == "review-failure":
                return []
            verdict = {"review-reject":"reject", "review-revise":"request_changes"}.get(self.mode,"approve")
            return [call("review_changes","review-signoff",verdict=verdict,summary="review-done")]
        assert who in ("left", "right")
        if last.get("role") == "user":
            with self.active:
                self.arrivals.add(who)
                if len(self.arrivals) == 2:
                    self.entered.set()
            if self.mode != "one-slot":
                assert self.release.wait(8), "sibling never entered"
            if who=="left" and self.mode=="child-mcp":
                assert "mcp__local__demo_code" in tools
                return [call("mcp__local__demo_code","ask")]
            if who=="left" and self.mode=="question":
                return [call("ask_coordinator","ask",question="which file?")]
            if who=="left" and self.mode=="nested":
                return [call("delegate_task","ask",agent_id=self.advisor,task="Please review")]
            if who=="left" and self.mode=="child-command":
                return [call("run_command","ask",command="grep -q 'a = 0' source.py && touch child-scratch")]
            if self.mode=="dag" and who=="right":
                assert self.finish.wait(6), "unrelated sibling blocked dependent"
            return [call("read_file", who+"-read", path="source.py")]
        if last["call_id"]=="ask":
            if self.mode=="child-mcp":assert "dogo-mcp-7264" in last["output"]
            if self.mode=="question":assert last["output"]=="source.py"
            if self.mode=="nested":assert "advice-only" in last["output"], last
            if self.mode=="child-command":assert json.loads(last["output"])["success"], last
            return [call("read_file",who+"-read",path="source.py")]
        if last["call_id"].endswith("-read"):
            assert last["output"] == original
            if self.mode == "failure" and who == "right":
                return []
            pos = "a" if who == "left" or self.mode in ("conflict", "same","resolve") else "b"
            value = 1 if who == "left" or self.mode == "same" else 2
            return [call("edit_file", who+"-edit", path="source.py", old_text=f"{pos} = 0", new_text=f"{pos} = {value}")]
        if last["call_id"].endswith("-edit"):
            assert "已写入" in last["output"], last
            return [call("write_file", who+"-new", path=who+".txt", content=who)]
        assert "已写入" in last["output"], last
        if self.mode in ("revoked", "detached"):
            with self.active:
                self.writers.add(who)
                if len(self.writers) == 2:
                    self.edited.set()
            assert self.finish.wait(8)
        if who == "left" and self.mode != "one-slot":
            time.sleep(.05)
        return say(who+"-done")


original = "# local uncommitted\na = 0\nb = 0\n"
merged = "# local uncommitted\na = 1\nb = 2\n"


def reopen_preview(binary, base, env, work, path, listed, selection):
    """同一个数据库在最小配置、仅审阅和再次关闭之间切换，只有显式选择可写回。"""
    source = next(f for f in listed if f["path"] == "source.py")
    detail = path + "?id=" + str(source["id"])
    for enabled, applied in [(False, False), (True, False), (False, True)]:
        config = dict(env, DOGO_FEATURES="minimal", DOGO_FEATURE_CHANGE_REVIEW=str(int(enabled)))
        calls = [(path, "GET", {}), (detail, "GET", {}), (path, "POST", selection)]
        payload = "".join(json.dumps(dict(path=p, method=m, body=b)) + "\n" for p, m, b in calls)
        result = subprocess.run([binary, "--stdio"], cwd=base, env=config, text=True,
                                input=payload, capture_output=True, timeout=15, check=True)
        records, diff, action = map(json.loads, result.stdout.splitlines())
        if not applied:
            assert records["changes"] == listed
        assert diff["before"] == original and diff["after"] == merged
        assert diff["keep"] == ([0] if applied else [])
        if enabled:
            assert action == {"updated": 3}, action
        else:
            assert action["error"].startswith("405"), action
        published = enabled or applied
        assert (work/"source.py").read_text() == (merged if published else original)
        assert all((work/name).exists() == published for name in ("left.txt", "right.txt"))
    print("PASS preview isolation, read-only restart and explicit review-only publication", flush=True)


def run(binary, base, server, slots, cases, *, review=True):
    number = str(slots)
    work = base / ("work"+number)
    work.mkdir()
    env = dict(PATH=os.defpath, HOME=str(base), NO_PROXY="127.0.0.1",
               LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/responses",
               LLM_API_KEY="fixture", LLM_MODEL="lead", LLM_MODELS="left,right,review",
               DOGO_DEFAULT_WORKSPACE=str(base / ("ordinary"+number)),
               DOGO_DB_PATH=str(base / ("db"+number)), DOGO_MAX_MODEL_CONCURRENCY=number,
               DOGO_FEATURES="full")
    if not review:
        assert cases == ["preview"]
        env.update(DOGO_FEATURES="minimal", DOGO_FEATURE_COLLABORATION="1", DOGO_FEATURE_DELIVERY="1")
    with subprocess.Popen([binary, "--stdio"], cwd=base, env=env, text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        def api(path, method="GET", body=None, error=False):
            print(json.dumps(dict(path=path, method=method, body=body or {})), file=proc.stdin, flush=True)
            assert select.select([proc.stdout], [], [], 10)[0], path
            result = json.loads(proc.stdout.readline())
            assert ("error" in result) == error, (path, result)
            return result

        try:
            policy = dict(revision=0, read_file=True, write_file=True, memory_update=True,
                          run_command=True, delegate_task=True)
            agents = [api("agents","POST",dict(name=name, model=name, tools=policy))["id"]
                      for name in ("left","right","review")]
            stages = [dict(agent_id=a, task="work-"+str(i), parallel=i == 1, read_only=i == 2)
                      for i, a in enumerate(agents)]
            api("agents/1/tools","PUT",policy)
            project = api("projects","POST",dict(name="parallel",workspace_root=str(work)))
            for mode in cases:
                for name in ("left.txt", "right.txt"):
                    (work/name).unlink(missing_ok=True)
                (work/"source.py").write_text(original)
                (work/".env").write_text("never copy")
                current = api("agents/1")
                automatic = mode in ("auto", "bad-plan", "missing-fields")
                plan = stages if mode.startswith("review-") or mode in ("auto", "ordered", "one-slot","lead-failure") else stages[:2]
                prefs = dict(teammates=agents, auto_split=automatic, workflow=[] if automatic else plan)
                if mode=="resolve":
                    prefs.update(resolver=agents[2],verification="grep -q 'b = 2' source.py")
                if mode=="nested":
                    prefs.update(max_depth=2)
                    url=f"agents/{agents[0]}"
                    api(url,"PUT",dict(api(url),preferences=dict(max_depth=2,teammates=[agents[2]])))
                if mode=="child-mcp":
                    servers=f"agents/{agents[0]}/mcp/servers"
                    config={"type":"stdio","command":sys.executable,"args":[str(Path(__file__).resolve().parents[3]/"crates/dogo-mcp/examples/mcp_demo.py")],"max_concurrency":2,"auto_reconnect":True}
                    binding=api(servers,"POST",dict(config,name="local",profile_key="a"*32))["servers"][0]
                    handle=servers+"/"+str(binding["id"])
                    assert binding["max_concurrency"]==2 and binding["profile_key"]=="a"*32
                    api(handle,"PUT",dict(config,expected_revision=99,profile_key="b"*32),error=True)
                    api(handle,"PUT",dict(config,max_concurrency=0,profile_key="b"*32),error=True)
                    assert api(servers)["servers"][0]["profile_key"]=="a"*32
                    assert not api(handle+"/health","POST")["changed"]
                    binding=api(handle,"PUT",dict(config,expected_revision=binding["revision"],profile_key="b"*32))["servers"][0]
                    assert binding["profile_key"]=="b"*32
                    api(handle+"/tools","PATCH",dict(revision=binding["revision"],tools={"mcp__local__demo_code":True}))
                if mode in ("child-command","child-mcp"):
                    for agent in [1,agents[0]]:
                        url=f"agents/{agent}/execution"
                        api(url,"PUT",dict(api(url)["rules"],child_commands=mode=="child-command",child_mcp=mode=="child-mcp"))
                if mode.startswith("multi"):
                    other=base/"another"
                    other.mkdir(exist_ok=True)
                    (other/"source.py").write_text(original)
                    url=f'projects/{project["id"]}/workspaces'
                    main=next(space["id"] for space in api(url)["workspaces"] if space["root"]==str(work))
                    additional=api(url,"POST",dict(root=str(other)))["id"]
                    plan=[stages[0],dict(stages[1],workspace_id=additional)]
                    prefs.update(workflow=plan)
                if mode=="git":
                    prefs["git_worktrees"]=True
                if mode == "preview":
                    prefs["preview_only"]=True
                if mode.startswith("verify-"):
                    import shlex
                    sentinel = work.parent / "sentinel"
                    sentinel.write_text("private")
                    outside = work.parent / "outside"
                    check = ("test -f left.txt && test -f right.txt && grep -q 'b = 2' source.py"
                             " && test -z \"$LLM_API_KEY\" && ! cat " + shlex.quote(str(sentinel)) +
                             " && ! touch " + shlex.quote(str(outside)) + " && touch scratch-only")
                    prefs["verification"] = "exit 17" if mode=="verify-fail" else check
                api("agents/1", "PUT", dict(current, preferences=prefs))
                assert next(a for a in api("agents")["agents"] if a["id"]==1)["has_workflow"]
                state = server.scenario = Scenario(mode, plan, work)
                chat = api("conversations", "POST", dict(agent_id=1, project_id=project["id"]))["id"]
                path = f"conversations/{chat}"
                payload=dict(message="make two changes", workflow=mode!="delegates", request_id="qa-123")
                state.advisor=agents[2]
                if mode.startswith("multi"):payload["workspace_id"]=main
                receipt=api(path+"/turns","POST",payload)
                assert not receipt["duplicate"]
                api(path+"/turns","POST",dict(payload,message="reused for different work"),error=True)
                assert api(path+"/turns","POST",payload)==dict(receipt,duplicate=True)
                if mode not in ("one-slot","bad-plan","missing-fields"):
                    assert state.entered.wait(5), (mode, state.arrivals, state.errors, api(path+"/progress"))
                    tasks = api("activity")["tasks"]
                    assert sorted(tasks[0]["participants"]) == sorted(agents[:2]), tasks
                    run = api(path+"/runs")["runs"][-1]
                    roots = [Path(json.loads(s["detail"])["workspace"]) for s in run["steps"] if s["name"]=="workflow_stage"]
                    assert len(set(roots)) == 2 and work not in roots
                    assert all((r/"source.py").read_text()==original and not (r/".env").exists() for r in roots)
                    graph=path+f'/runs/{run["id"]}/graph'
                    if mode=="git":
                        assert all((r/".git").is_file() for r in roots)
                        assert not (work/".git").exists()
                        def task_git(root, *args):
                            return subprocess.check_output(["git", "-C", str(root), *args], text=True).strip()
                        branches = {task_git(r, "symbolic-ref", "--short", "HEAD") for r in roots}
                        assert branches == {"codex/task-1", "codex/task-2"}, branches
                        assert len({task_git(r, "rev-parse", "HEAD^") for r in roots}) == 1
                        assert all(task_git(r, "ls-tree", "HEAD^") == "" for r in roots)
                    if mode=="dag":
                        spec=dict(stages[2],depends_on=[1])
                        api(graph,"POST",dict(action="append",id=3,stage=dict(spec,depends_on=[3])),error=True)
                        data=api(graph,"POST",dict(action="append",id=3,stage=spec))
                        third=data["nodes"][2]
                        assert third["waiting_for"]==[1] and third["status"]=="waiting"
                        data=api(graph,"POST",dict(action="edit",id=3,stage=dict(spec,task="early-review"),revision=third["revision"]))
                        api(graph,"POST",dict(action="feedback",id=3,feedback="supplement",revision=data["nodes"][2]["revision"]))
                        plan=stages
                    if mode=="multi-external":(other/"source.py").write_text("external")
                    if mode=="stop-node":
                        second=api(graph)["nodes"][1]
                        api(graph,"POST",dict(action="stop",id=2,revision=second["revision"]))
                        time.sleep(.15)
                    if mode == "external":
                        (work/"source.py").write_text("editor change\n")
                    if mode == "cancel":
                        api(path+f'/turns/{run["id"]}',"DELETE")
                    state.release.set()
                    if mode in ("revoked", "detached"):
                        assert state.edited.wait(5)
                        if mode == "revoked":
                            url = f"agents/{agents[0]}/tools"
                            api(url,"PUT",dict(api(url),write_file=False))
                        else:
                            url = f'projects/{project["id"]}/workspaces'
                            space, = api(url)["workspaces"]
                            api(url+"/"+str(space["id"]),"DELETE")
                        state.finish.set()
                for _ in range(500):
                    active=api(path+"/progress")["turns"]
                    if mode=="question" and active:
                        first=api(graph)["nodes"][0]
                        if first.get("question"):
                            assert first["question"]=="which file?"
                            api(graph,"POST",dict(action="feedback",id=1,revision=first["revision"],feedback="source.py"))
                    if active and active[0].get("command",{}).get("pending"):
                        command=active[0]["command"]
                        assert (mode.startswith("verify-") or mode in ("resolve","child-command")) and Path(command["directory"])!=work
                        if mode!="child-command":assert command["command"]==prefs["verification"]
                        api(path+f'/turns/{receipt["run_id"]}/commands/{command["id"]}',"POST",dict(allow=mode!="verify-deny"))
                    if not active:
                        break
                    time.sleep(.02)
                else:
                    raise AssertionError((mode, "turn stalled"))
                run = api(path+"/runs")["runs"][-1]
                if mode=="git":
                    assert all("codex/task-" in s["result"] for s in run["steps"] if s["name"]=="workflow_stage")
                if mode=="stop-node":
                    first,second=api(graph)["nodes"]
                    assert first["status"]=="completed" and second["status"]=="stopped", (first,second)
                    assert (work/"source.py").read_text()==original
                    api(path+f'/runs/{run["id"]}/resume',"POST")
                    for _ in range(500):
                        if not api(path+"/progress")["turns"]:break
                        time.sleep(.02)
                    first,second=api(graph)["nodes"]
                    assert len(first["history"])==1 and len(second["history"])==2
                    assert second["status"]=="completed"
                    run=api(path+"/runs")["runs"][-1]
                assert api(path+"/turns","POST",payload)==dict(receipt,duplicate=True)
                assert len(api(path+"/runs")["runs"])==1
                assert not state.errors, (mode,state.errors)
                if mode.startswith("multi"):
                    if mode=="multi-external":
                        assert run["status"]=="failed",run
                        assert (work/"source.py").read_text()==original and (other/"source.py").read_text()=="external"
                        assert not (work/"left.txt").exists() and not (other/"right.txt").exists()
                    else:
                        assert run["status"]=="succeeded",run
                        assert (work/"source.py").read_text()==original.replace("a = 0","a = 1")
                        assert (other/"source.py").read_text()==original.replace("b = 0","b = 2")
                        changes=path+f'/runs/{run["id"]}/changes'
                        listed=api(changes)["changes"]
                        assert len(listed)==4 and (other/"right.txt").exists() and not (work/"right.txt").exists()
                        api(changes,"POST",dict(files=[dict(id=f["id"],revision=f["revision"],keep=[]) for f in listed]))
                        assert all((folder/"source.py").read_text()==original for folder in (work,other))
                        assert not (work/"left.txt").exists() and not (other/"right.txt").exists()
                    api(url+"/"+str(additional),"DELETE")
                    print("PASS",mode,flush=True)
                    continue
                assert not (work/"child-scratch").exists()
                if mode.startswith("verify-"):
                    assert not outside.exists() and not (work/"scratch-only").exists()
                    cmd,=[s for s in run["steps"] if s["name"]=="run_command"]
                    if mode=="verify-pass":
                        assert cmd["status"]=="completed",cmd
                    elif mode=="verify-fail":
                        assert json.loads(cmd["result"])["exit_code"]==17
                for step in run["steps"]:
                    if step["name"]=="workflow_stage":
                        assert not Path(json.loads(step["detail"])["workspace"]).exists()
                if mode in ("conflict","failure","external","cancel","bad-plan","missing-fields",
                            "revoked","detached","review-failure","review-block","review-text",
                            "review-reject","review-revise","lead-failure","lead-text","verify-fail","verify-deny"):
                    assert run["status"]==("cancelled" if mode=="cancel" else "failed"), (mode,run)
                    assert (work/"source.py").read_text()==("editor change\n" if mode=="external" else original)
                    assert not any((work/f).exists() for f in ("left.txt","right.txt"))
                    if mode not in ("external","lead-failure","lead-text"):
                        assert state.final is None
                    if mode.startswith(("lead-", "review-", "verify-")):
                        assert run["has_proposals"], run
                        assert not any(s["name"]=="publish_files" for s in run["steps"])
                    if mode in ("revoked","detached"):
                        assert run["has_proposals"] and "未发布" in run["error"], run
                        if mode=="revoked":
                            api(url,"PUT",dict(api(url),write_file=True))
                        else:
                            api(url,"POST",dict(root=str(work)))
                    if mode=="review-block":
                        assert "missing regression test" in run["error"]
                    if mode in ("review-failure","review-block"):
                        assert state.saw_review and run["has_proposals"]
                    if mode in ("bad-plan","missing-fields"):
                        assert not state.arrivals
                        plans = [s["status"] for s in run["steps"] if s["name"] == "plan_tasks"]
                        assert plans == ["failed"] * (1 if mode=="bad-plan" else 2), plans
                    if mode=="conflict":
                        assert "source.py" in run["error"] and run["has_proposals"]
                        proposals = path+f'/runs/{run["id"]}/proposals'
                        index = api(proposals)["proposals"]
                        assert len(index)==4 and all(p["proposed"] is None for p in index)
                        versions = [api(proposals+"?id="+str(p["id"]))["proposals"][0]
                                    for p in index if p["path"]=="source.py"]
                        assert all(v["base"]==original for v in versions)
                        assert len({v["proposed"] for v in versions})==2
                else:
                    assert run["status"]=="succeeded" and not run["has_proposals"], (mode,run)
                    changes=path+f'/runs/{run["id"]}/changes'
                    listed=api(changes)["changes"]
                    assert run["has_changes"] and len(listed)==3
                    def choose(items,apply):
                        return {"files":[dict(id=f["id"],revision=f["revision"],keep=[0] if apply else []) for f in items]}
                    if mode=="preview":
                        assert all(f["origin"]=="preview" and f["original"] for f in listed)
                        assert (work/"source.py").read_text()==original
                        assert not (work/"left.txt").exists()
                        if not review:
                            selection = choose(listed, True)
                            rejected = api(changes, "POST", selection, error=True)
                            assert rejected["error"].startswith("405"), rejected
                            assert api(changes)["changes"] == listed
                            assert (work/"source.py").read_text() == original
                            assert not any((work/name).exists() for name in ("left.txt", "right.txt"))
                            continue
                        api(changes,"POST",choose(listed,True))
                        api(changes,"POST",choose(listed,True),error=True)
                    assert (work/"source.py").read_text()==(original.replace("a = 0","a = 1") if mode=="same" else merged)
                    assert all((work/(f+".txt")).read_text()==f for f in ("left","right"))
                    assert "left-done" in str(state.final) and "right-done" in str(state.final)
                    if len(plan)==3:
                        assert state.saw_review and "review-done" in str(state.final)
                    if mode=="delegates":
                        assert [v["call_id"] for v in state.final["input"][-2:]]==["delegate-0","delegate-1"]
                    assert len(api(path+"/messages")["children"])==len(plan)+(1 if mode in ("nested","resolve") else 0)
                    if mode in ("ordered","preview"):
                        listed=api(changes)["changes"]
                        source=next(f for f in listed if f["path"]=="source.py")
                        detail=api(changes+"?id="+str(source["id"]))
                        assert detail["before"]==original and detail["after"]==merged and detail["keep"]==[0]
                        (work/"source.py").write_text("external save")
                        api(changes,"POST",choose(listed,False),error=True)
                        assert (work/"source.py").read_text()=="external save"
                        assert (work/"left.txt").read_text()=="left"
                        (work/"source.py").write_text(merged)
                        api(changes,"POST",choose(listed,False))
                        assert (work/"source.py").read_text()==original and not (work/"left.txt").exists()
                        assert not (work/"right.txt").exists()
                        api(changes,"POST",choose(listed,False),error=True)
                print("PASS",mode,flush=True)
        finally:
            if hasattr(server, "scenario"):
                server.scenario.release.set()
                server.scenario.finish.set()
            proc.stdin.close()
    if not review:
        reopen_preview(binary, base, env, work, changes, listed, selection)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1",0), Model) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        binary = str(Path(sys.argv[1]).resolve())
        run(binary, Path(folder).resolve(),server,2,
            ["ordered","auto","delegates","conflict","same","failure","external","bad-plan",
             "missing-fields","review-failure","review-block","revoked","detached","cancel",
             "review-text","review-reject","review-revise","lead-failure","lead-text",
             "verify-pass","verify-fail","verify-deny","preview","git","dag","stop-node","question","nested","resolve","multi","multi-external","child-mcp","child-command"])
        run(binary, Path(folder).resolve(),server,1,["one-slot"])
        run(binary, Path(folder).resolve(),server,3,["preview"],review=False)
        server.shutdown()
