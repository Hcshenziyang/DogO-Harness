"""Interact only with the temporary application and its private backend."""
from pathlib import Path
import subprocess, os, json, uuid, shutil, tempfile, plistlib, time, sys
import threading
from contextlib import contextmanager
from http.server import ThreadingHTTPServer
from types import SimpleNamespace
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "server/tests"))
from parallel_flow import Model, call, say
if os.environ.get("DOGO_NATIVE_AX") != "1":
    raise SystemExit("Set DOGO_NATIVE_AX=1 to run the macOS Accessibility smoke test")
app=Path("target/desktop-build").resolve()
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
    env=dict(DOGO_DATA_DIR=str(root),PATH=os.defpath,HOME=str(root),LLM_API_URL="http://127.0.0.1:9/v1/responses",LLM_API_KEY="test",LLM_MODEL="test",DOGO_DB_PATH=str(root/"qa.db"),DOGO_CHATGPT_DIR=str(root/"auth"),DOGO_FEATURES="full")
    env["DOGO_DEFAULT_WORKSPACE"]=str(root/"default")
    # 用测试目录内的 open 模拟浏览器无回调，绝不触发系统授权。
    opener=root/"open"
    opener.write_text("#!/bin/sh\necho waiting >> browser-opened\n")
    opener.chmod(0o700)
    env["PATH"]=str(root)+":"+os.defpath
    (root/".env").write_text("\n".join(f"{k}={v}" for k,v in env.items()))
    def respond(body):
        last = body["input"][-1]
        if last.get("content") == "创建审阅样例":
            return [call("write_file", "qa_change", path="审阅.txt", content="可审阅的内容")]
        if last.get("call_id") == "qa_change":
            return say("已创建样例")
        if "独立临时助手" in body.get("instructions", ""):
            if body["input"][-1]["type"] != "function_call_output":
                return [call("read_file","qa_read",path="样例.md")]
            assert "样例数据" in body["input"][-1]["output"]
            return say("已核对文件")
        if "你的任务：核对格式" in body["input"][-1].get("content",""):
            return say("已核对格式")
        return say("# 交付记录\n\n| 模块 | 结论 |\n|---|---|\n| 预览 | 通过 |\n\n~~~swift\nprint(42)\n~~~\n\n~~~html\n<h1>HTML验证完成</h1><script>document.querySelector('h1').textContent='本页脚本已启用'</script>\n~~~")
    server=ThreadingHTTPServer(("127.0.0.1",0),Model)
    server.scenario=SimpleNamespace(errors=[],respond=respond)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    initial_env=dict(env,LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/responses")
    @contextmanager
    def backend_api(config):
        with subprocess.Popen([str(exe/"dogoharness"),"--stdio"],cwd=root,env=config,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True) as proc:
            def request(path,method="GET",body=None):
                print(json.dumps(dict(path=path,method=method,body=body or {})),file=proc.stdin,flush=True)
                reply=json.loads(proc.stdout.readline())
                assert "error" not in reply,(reply,server.scenario.errors)
                return reply
            yield request

    with backend_api(initial_env) as api:
        ids=[api("agents","POST",dict(name=name,model="test"))["id"] for name in ("左手","右手")]
        policy=api("agents/1/tools")
        api("agents/1/tools","PUT",dict(policy,delegate_task=True,read_file=True,write_file=True))
        stages=[dict(agent_id=idx,task="任务"+str(idx),read_only=False) for idx in ids]
        api("agents/1","PUT",dict(api("agents/1"),preferences=dict(teammates=ids,workflow=stages)))
        ordinary = api("conversations", "POST", dict(agent_id=ids[1]))
        api(f"conversations/{ordinary['id']}", "PATCH", {"title":"跨助手普通样例"})
        second = api("projects", "POST", dict(name="另一项目"))
        other = api("conversations", "POST", dict(agent_id=ids[0], project_id=second["id"]))
        api(f"conversations/{other['id']}", "PATCH", {"title":"另一项目内的记录"})
        workspace=root/"sample"
        workspace.mkdir()
        project=api("projects","POST",dict(name="权限样例",workspace_root=str(workspace)))
        chat=api("conversations","POST",dict(agent_id=1,project_id=project["id"]))
        api("conversations/"+str(chat["id"]),"PATCH",{"title":"阅读样例"})
        (workspace/"样例.md").write_text("样例数据")
        api(f"conversations/{chat['id']}/messages","POST",dict(message="创建审阅样例"))
        assert (workspace/"审阅.txt").read_text() == "可审阅的内容"
        temporary=dict(temporary=dict(role="样例检查"),task="核对文件",read_only=True)
        fixed=dict(agent_id=ids[0],task="核对格式",read_only=True,parallel=True)
        api("agents/1","PUT",dict(api("agents/1"),preferences=dict(teammates=ids,allow_temporary=True,workflow=[temporary,fixed])))
        api(f"conversations/{chat['id']}/messages","POST",dict(message="给我看任务结果",workflow=True))
        assert not server.scenario.errors,server.scenario.errors
        api("agents/1","PUT",dict(api("agents/1"),preferences=dict(teammates=ids,workflow=stages)))
    server.shutdown()
    server.server_close()
    import sqlite3
    with subprocess.Popen([str(exe/"DogO")],env=env,cwd=root) as appProcess:
        try:
            marker=root/"browser-opened"
            subprocess.run([str(Path("target/dogo-flow-ax").resolve()),str(appProcess.pid),str(marker)],check=True,timeout=120)
            assert (workspace/"审阅.txt").read_text() == "可审阅的内容"
            assert marker.read_text().splitlines()==["waiting","waiting"]
            skill = (root/"skills/global-demo/SKILL.md").read_text()
            template = (copy/"Contents/Resources/templates/review/SKILL.md").read_text()
            assert "dogo-workflow" in skill and skill.strip() == template.strip()
            with sqlite3.connect(root/"qa.db") as db:
                assert db.execute("SELECT count(*) FROM promoted_roles").fetchone()[0]==1
                print("PASS native folded mixed collaboration, promotion and conversation scope")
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
    with backend_api(env) as api:
        assert api("agents/1/execution")["rules"]["sandbox"] is True
        print("PASS native assistant execution settings persisted")
