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
            tasks = self.stages
            if self.mode == "bad-plan":
                tasks = [dict(tasks[0], agent_id=1)]
            if self.mode == "missing-fields":
                tasks = [dict(agent_id=tasks[0]["agent_id"], task="no read_only or parallel")]
            return [call("plan_tasks", "plan", tasks=tasks)]
        if who == "lead":
            assert "block_merge" not in tools
            if self.mode == "delegates" and last.get("role") == "user":
                return [call("delegate_task", f"delegate-{i}", agent_id=t["agent_id"], task=t["task"])
                        for i, t in enumerate(self.stages[:2])]
            self.final = body
            return say("verified")
        assert "block_merge" in tools
        assert not tools.intersection({"delegate_task", "memory_update", "run_command"})
        if who == "review":
            assert not tools.intersection({"write_file", "edit_file"})
            if last.get("role") == "user":
                assert last["content"].index("left-done") < last["content"].index("right-done")
                return [call("read_file", "review-merged", path="source.py")]
            assert last["output"] == merged, last
            assert (self.root / "source.py").read_text() == original
            self.saw_review = True
            if self.mode == "review-block":
                return [call("block_merge", "blocked", reason="missing regression test")]
            return [] if self.mode == "review-failure" else say("review-done")
        assert who in ("left", "right")
        if last.get("role") == "user":
            with self.active:
                self.arrivals.add(who)
                if len(self.arrivals) == 2:
                    self.entered.set()
            if self.mode != "one-slot":
                assert self.release.wait(8), "sibling never entered"
            return [call("read_file", who+"-read", path="source.py")]
        if last["call_id"].endswith("-read"):
            assert last["output"] == original
            if self.mode == "failure" and who == "right":
                return []
            pos = "a" if who == "left" or self.mode in ("conflict", "same") else "b"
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


def run(binary, base, server, slots, cases):
    number = str(slots)
    work = base / ("work"+number)
    work.mkdir()
    env = dict(PATH=os.defpath, HOME=str(base), NO_PROXY="127.0.0.1",
               LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/responses",
               LLM_API_KEY="fixture", LLM_MODEL="lead", LLM_MODELS="left,right,review",
               DOGO_DB_PATH=str(base / ("db"+number)), DOGO_MAX_MODEL_CONCURRENCY=number)
    with subprocess.Popen([binary, "--stdio"], cwd=base, env=env, text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        def api(path, method="GET", body=None):
            print(json.dumps(dict(path=path, method=method, body=body or {})), file=proc.stdin, flush=True)
            assert select.select([proc.stdout], [], [], 10)[0], path
            result = json.loads(proc.stdout.readline())
            assert "error" not in result, (path, result)
            return result

        try:
            policy = dict(revision=0, read_file=True, write_file=True, echo=False, memory_update=True,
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
                plan = stages if mode in ("auto", "ordered", "one-slot", "review-failure", "review-block") else stages[:2]
                prefs = dict(teammates=agents, auto_split=automatic, workflow=[] if automatic else plan)
                api("agents/1", "PUT", dict(current, preferences=prefs))
                assert next(a for a in api("agents")["agents"] if a["id"]==1)["has_workflow"]
                state = server.scenario = Scenario(mode, plan, work)
                chat = api("conversations", "POST", dict(agent_id=1, project_id=project["id"]))["id"]
                path = f"conversations/{chat}"
                api(path+"/turns","POST",dict(message="make two changes", workflow=mode!="delegates"))
                if mode not in ("one-slot","bad-plan","missing-fields"):
                    assert state.entered.wait(5), (mode, state.arrivals, state.errors, api(path+"/progress"))
                    tasks = api("activity")["tasks"]
                    assert sorted(tasks[0]["participants"]) == sorted(agents[:2]), tasks
                    run = api(path+"/runs")["runs"][-1]
                    roots = [Path(json.loads(s["detail"])["workspace"]) for s in run["steps"] if s["name"]=="workflow_stage"]
                    assert len(set(roots)) == 2 and work not in roots
                    assert all((r/"source.py").read_text()==original and not (r/".env").exists() for r in roots)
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
                    if not api(path+"/progress")["turns"]:
                        break
                    time.sleep(.02)
                else:
                    raise AssertionError((mode, "turn stalled"))
                run = api(path+"/runs")["runs"][-1]
                assert not state.errors, (mode,state.errors)
                for step in run["steps"]:
                    if step["name"]=="workflow_stage":
                        assert not Path(json.loads(step["detail"])["workspace"]).exists()
                if mode in ("conflict","failure","external","cancel","bad-plan","missing-fields",
                            "revoked","detached","review-failure","review-block"):
                    assert run["status"]==("cancelled" if mode=="cancel" else "failed"), (mode,run)
                    assert (work/"source.py").read_text()==("editor change\n" if mode=="external" else original)
                    assert not any((work/f).exists() for f in ("left.txt","right.txt"))
                    assert state.final is None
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
                    assert (work/"source.py").read_text()==(original.replace("a = 0","a = 1") if mode=="same" else merged)
                    assert all((work/(f+".txt")).read_text()==f for f in ("left","right"))
                    assert "left-done" in str(state.final) and "right-done" in str(state.final)
                    if len(plan)==3:
                        assert state.saw_review and "review-done" in str(state.final)
                    if mode=="delegates":
                        assert [v["call_id"] for v in state.final["input"][-2:]]==["delegate-0","delegate-1"]
                    assert len(api(path+"/messages")["children"])==len(plan)
                print("PASS",mode,flush=True)
        finally:
            if hasattr(server, "scenario"):
                server.scenario.release.set()
                server.scenario.finish.set()
            proc.stdin.close()


with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1",0), Model) as server:
    threading.Thread(target=server.serve_forever,daemon=True).start()
    binary = str(Path(sys.argv[1]).resolve())
    run(binary, Path(folder).resolve(),server,2,
        ["ordered","auto","delegates","conflict","same","failure","external","bad-plan",
         "missing-fields","review-failure","review-block","revoked","detached","cancel"])
    run(binary, Path(folder).resolve(),server,1,["one-slot"])
    server.shutdown()
