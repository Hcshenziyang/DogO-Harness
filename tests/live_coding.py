"""Opt-in test. Uses ChatGPT subscription quota and a local oMLX server, with a generated project."""
import json,os,sys,subprocess,tempfile,time,select
from pathlib import Path
if os.environ.get("TEST_CHATGPT_CODING") != "1" or not os.environ.get("TEST_OMLX_MODEL"):
    raise SystemExit("Set TEST_CHATGPT_CODING=1 and TEST_OMLX_MODEL to enable live model calls")
binary=Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(prefix="dogo-flow-code-") as folder:
    root=Path(folder).resolve()
    source=root/"project"
    source.mkdir()
    sample=source/"answer.py"
    before="def twice(n):\n    return n + 2\n\n\ndef triple(n):\n    return n + 3\n"
    after=before.replace("+", "*")
    local=os.environ["TEST_OMLX_MODEL"]
    config=dict(PATH=os.defpath,HOME=os.environ["HOME"],DOGO_DB_PATH=str(root/"check.db"),DOGO_MAX_RUN_STEPS="20",DOGO_MAX_MODEL_CONCURRENCY="2",DOGO_OMLX_MODEL=local,DOGO_OMLX_PORT=os.environ.get("TEST_OMLX_PORT","8000"))
    if "DOGO_CHATGPT_DIR" in os.environ: config["DOGO_CHATGPT_DIR"]=os.environ["DOGO_CHATGPT_DIR"]
    with subprocess.Popen([str(binary),"--stdio"],cwd=root,env=config,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True) as proc:
        def api(path,method="GET",body=None):
            print(json.dumps(dict(path=path,method=method,body=body or {})),file=proc.stdin,flush=True)
            if not select.select([proc.stdout],[],[],10)[0]: raise TimeoutError(path)
            reply=json.loads(proc.stdout.readline())
            if "error" in reply: raise RuntimeError(str(reply["error"])[:320])
            return reply
        try:
            model=next(m for m in api("models")["models"] if m["id"].startswith("chatgpt/"))
            print(model["id"],local,flush=True)
            tools=dict(revision=0,echo=False,memory_update=False,read_file=True,write_file=True,delegate_task=False,run_command=False)
            def create(name,role,delegate=False,**prefs):
                return api("agents","POST",dict(name=name,model="omlx/"+local if name=="tripleDev" else model["id"],tools=dict(tools,delegate_task=delegate),preferences=dict(role=role,context_kib=64,quick=True,skill_mode="off",**prefs)))["id"]
            dev=create("twiceDev","Use read_file then edit_file exactly once to fix only twice(n).")
            dev2=create("tripleDev","Use read_file then edit_file exactly once to fix only triple(n). Leave twice(n) alone, a teammate edits it concurrently.")
            rev=create("review","Read-only reviewer. Inspect answer.py using read_file and always call review_changes with verdict approve when correct, without editing.")
            stages=[dict(agent_id=dev,task="Read answer.py then edit_file once to change n + 2 to n * 2 only.",read_only=False,parallel=False),dict(agent_id=dev2,task="Read answer.py then edit_file once to change n + 3 to n * 3 only.",read_only=False,parallel=True),dict(agent_id=rev,task="Read answer.py and verify both functions and their values at -3.",read_only=True,parallel=False)]
            pid=api("projects","POST",dict(name="QA",workspace_root=str(source)))["id"]
            for auto in ([True,False] if len(sys.argv)<3 else [sys.argv[2]=="auto"]):
                sample.write_text(before)
                lead=create("lead"+str(auto),"Plan twiceDev and tripleDev concurrently (second parallel=true), then review as read_only=true, parallel=false. Finally read answer.py and call review_changes with verdict approve and a concise summary if correct.",True,git_worktrees=True,teammates=[dev,dev2,rev],workflow=[] if auto else stages,auto_split=auto)
                chat=api("conversations","POST",dict(project_id=pid,agent_id=lead))["id"]
                path=f"conversations/{chat}"
                api(path+"/turns","POST",dict(message="Fix answer.py. Have twiceDev and tripleDev work in parallel, each using read_file then edit_file only on their own function (n + 2 to n * 2 for twice, n + 3 to n * 3 for triple, no other changes). Then review must read and verify both. Keep replies under 30 words.", workflow=True))
                active=[]
                for _ in range(900):
                    if not api(path+"/progress")["turns"]:break
                    ids=api("activity")["tasks"]
                    actors=ids[0].get("participants") if ids else []
                    if not active or actors!=active[-1]:active.append(actors)
                    time.sleep(.2)
                else:
                    proc.kill()
                    raise TimeoutError("turn")
                run=api(path+"/runs")["runs"][-1]
                steps=run["steps"]
                print(auto,run["status"],str(run.get("error"))[:200],active,[(x["agent_id"],x["name"],x["status"]) for x in steps],flush=True)
                assert run["status"]=="succeeded" and not run.get("has_proposals")
                tasks=[json.loads(x["detail"]) for x in steps if x["name"]=="workflow_stage"]
                assert [t["group"] for t in tasks]==[1,1,2] and tasks[-1]["read_only"]
                assert len(set(t["workspace"] for t in tasks))==3 and all(not Path(t["workspace"]).exists() for t in tasks)
                assert any(set(ids)=={dev,dev2} for ids in active if ids)
                assert {s["agent_id"] for s in steps if s["name"]=="edit_file" and s["status"]=="completed"}=={dev,dev2}
                assert any(s["agent_id"]==rev and s["name"]=="read_file" for s in steps)
                assert sum(x["name"]=="review_changes" for x in steps)>=2
                assert sample.read_text()==after,"wrong merge"
                import runpy
                f=runpy.run_path(str(sample))
                for n in [-3,0,7]:
                    assert f["twice"](n)==n*2 and f["triple"](n)==n*3
                print("PASS", "auto" if auto else "manual", "live ChatGPT + oMLX parallel, merge and review, 6 function checks",flush=True)
        finally:
            proc.stdin.close()
