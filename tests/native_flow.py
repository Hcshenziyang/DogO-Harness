"""Interact only with the temporary application and its private backend."""
from pathlib import Path
import subprocess, os, json, uuid, shutil, tempfile, plistlib, time
if os.environ.get("DOGO_NATIVE_AX") != "1":
    raise SystemExit("Set DOGO_NATIVE_AX=1 to run the macOS Accessibility smoke test")
app=Path("DogO.app").resolve()
with tempfile.TemporaryDirectory(prefix="dogo-flow-gui-") as folder:
    root=Path(folder).resolve()
    copy=root/"DogO.app"
    shutil.copytree(app,copy)
    info=copy/"Contents/Info.plist"
    data=plistlib.loads(info.read_bytes())
    data["CFBundleIdentifier"]="dev.dogoharness.qa.a"+uuid.uuid4().hex
    info.write_bytes(plistlib.dumps(data))
    subprocess.run(["codesign","--force","--sign","-",str(copy)],check=True)
    exe=copy/"Contents/MacOS"
    env=dict(DOGO_DATA_DIR=str(root),PATH=os.defpath,HOME=str(root),LLM_API_URL="http://127.0.0.1:9/v1/responses",LLM_API_KEY="test",LLM_MODEL="test",DOGO_DB_PATH=str(root/"qa.db"),DOGO_CHATGPT_DIR=str(root/"auth"))
    # 用测试目录内的 open 模拟浏览器无回调，绝不触发系统授权。
    opener=root/"open"
    opener.write_text("#!/bin/sh\necho waiting >> browser-opened\n")
    opener.chmod(0o700)
    env["PATH"]=str(root)+":"+os.defpath
    (root/".env").write_text("\n".join(f"{k}={v}" for k,v in env.items()))
    with subprocess.Popen([str(exe/"dogoharness"),"--stdio"],cwd=root,env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True) as proc:
        def api(path,method="GET",body=None):
            print(json.dumps(dict(path=path,method=method,body=body or {})),file=proc.stdin,flush=True)
            reply=json.loads(proc.stdout.readline())
            assert "error" not in reply,reply
            return reply
        ids=[api("agents","POST",dict(name=name,model="test"))["id"] for name in ("左手","右手")]
        policy=api("agents/1/tools")
        api("agents/1/tools","PUT",dict(policy,delegate_task=True))
        stages=[dict(agent_id=idx,task="任务"+str(idx),read_only=False) for idx in ids]
        api("agents/1","PUT",dict(api("agents/1"),preferences=dict(teammates=ids,workflow=stages)))
        workspace=root/"sample"
        workspace.mkdir()
        project=api("projects","POST",dict(name="权限样例",workspace_root=str(workspace)))
        chat=api("conversations","POST",dict(agent_id=1,project_id=project["id"]))
        api("conversations/"+str(chat["id"]),"PATCH",{"title":"阅读样例"})
        proc.stdin.close()
    import sqlite3
    with sqlite3.connect(root/"qa.db") as db:
        for i,(role,body) in enumerate([("user","给我看任务结果"),("assistant","# 交付记录\n\n| 模块 | 结论 |\n|---|---|\n| 预览 | 通过 |\n\n~~~swift\nprint(42)\n~~~\n\n~~~html\n<h1>HTML验证完成</h1><script>document.querySelector('h1').textContent='本页脚本已启用'</script>\n~~~")]):
            db.execute("INSERT INTO messages(conversation_id,agent_id,position,payload) VALUES(?,?,?,?)",(chat["id"],1,i,json.dumps(dict(role=role,content=body,type="message"))))

        run=db.execute("INSERT INTO runs(conversation_id,agent_id,input,status) VALUES(?,1,'检查文档','succeeded')",(chat["id"],)).lastrowid
        db.execute("INSERT INTO run_steps(run_id,agent_id,kind,name,status) VALUES(?,1,'model','test','completed')",(run,))
        db.execute("INSERT INTO run_steps(run_id,agent_id,kind,name,status) VALUES(?,1,'tool','read_file','completed')",(run,))
    with subprocess.Popen([str(exe/"DogO")],env=env,cwd=root) as appProcess:
        try:
            subprocess.run([str(Path("target/dogo-flow-ax").resolve()),str(appProcess.pid)],check=True,timeout=90)
            assert (root/"browser-opened").read_text().splitlines()==["waiting","waiting"]
            assert (root/"skills/global-demo/SKILL.md").is_file()
            with sqlite3.connect(root/"qa.db") as db:
                rules=db.execute("SELECT rules FROM project_rules WHERE project_id=? AND agent_id=1",(project["id"],)).fetchone()
                assert rules and json.loads(rules[0])["sandbox"] is True
                print("PASS native project permission persisted")
            def backend():
                r=subprocess.run(["pgrep","-P",str(appProcess.pid),"-x","dogoharness"],text=True,capture_output=True)
                return int(r.stdout.strip()) if r.stdout.strip() else None
            initial=backend()
            assert initial
            import signal
            os.kill(initial,signal.SIGTERM)
            for _ in range(60):
                time.sleep(.25)
                if backend() not in (None,initial):break
            assert backend() not in (None,initial)
            time.sleep(1)
            assert backend()
            print("PASS restarted isolated service after disconnect")
        finally:
            appProcess.terminate()
            try:appProcess.wait(timeout=4)
            except subprocess.TimeoutExpired:appProcess.kill()
