"""Interact only with the temporary application and its private backend."""
from pathlib import Path
import subprocess, os, json, uuid, shutil, tempfile, plistlib, time, sys
import threading
from contextlib import contextmanager
from http.server import ThreadingHTTPServer
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "server/tests"))
from minimal_acceptance import Model, TaskScenario, call, say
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
    env=dict(DOGO_DATA_DIR=str(root),PATH=os.defpath,HOME=str(root),LLM_API_URL="http://127.0.0.1:9/v1/responses",LLM_API_KEY="test",LLM_MODEL="gpt-5-qa",DOGO_DB_PATH=str(root/"qa.db"),DOGO_CHATGPT_DIR=str(root/"auth"))
    env["DOGO_DEFAULT_WORKSPACE"]=str(root/"default")
    # 用测试目录内的 open 模拟浏览器无回调，绝不触发系统授权。
    opener=root/"open"
    opener.write_text("#!/bin/sh\necho waiting >> browser-opened\n")
    opener.chmod(0o700)
    env["PATH"]=str(root)+":"+os.defpath
    (root/".env").write_text("\n".join(f"{k}={v}" for k,v in env.items()))
    (root/"supervisor").mkdir()
    (root/"supervisor/POLICY.md").write_text("---\nreflection: false\n---\n原生界面追踪测试\n")
    def respond(body):
        last = body["input"][-1]
        if "DOGO_SUPERVISOR_DECISION" in body.get("instructions", ""):
            observed=json.loads(last["content"])
            assert not body.get("tools")
            assert "可审阅的内容" not in last["content"] and "创建审阅样例" not in last["content"]
            assert observed["resources"]["context_limit"] > 0
            if observed["cause"] == "first_tools":
                assert observed["resources"]["effort"] == "low"
                return say(json.dumps(dict(action="continue", reason="核对写入", resources=dict(effort="high"),
                                           wake=dict(event="finish"))))
            assert observed["cause"] == "finish" and observed["resources"]["effort"] == "high"
            assert observed["verification"]["status"] == "unverified"
            return say(json.dumps(dict(action="accept", reason="样例写入成功")))
        if last.get("content") == "创建审阅样例":
            assert body["reasoning"]["effort"] == "low"
            return [call("write_file", "qa_change", path="审阅.txt", content="可审阅的内容")]
        if last.get("call_id") == "qa_change":
            assert body["reasoning"]["effort"] == "high"
            return say("已创建样例")
        raise AssertionError("意外的执行请求")
    report = "# 交付记录\n\n| 模块 | 结论 |\n|---|---|\n| 预览 | 通过 |\n\n~~~swift\nprint(42)\n~~~\n\n~~~html\n<h1>HTML验证完成</h1><script>document.querySelector('h1').textContent='本页脚本已启用'</script>\n~~~"
    server=ThreadingHTTPServer(("127.0.0.1",0),Model)
    server.scenario = TaskScenario({"给我看任务结果": report})
    server.scenario.respond_run = respond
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
        assert len(api("agents")["agents"]) == 1
        policy=api("agents/1/tools")
        api("agents/1/tools","PUT",dict(policy,read_file=True,write_file=True))
        ordinary = api("conversations", "POST", {})
        api(f"conversations/{ordinary['id']}", "PATCH", {"title":"普通会话样例"})
        second = api("projects", "POST", dict(name="另一项目"))
        other = api("conversations", "POST", dict(project_id=second["id"]))
        api(f"conversations/{other['id']}", "PATCH", {"title":"另一项目内的记录"})
        workspace=root/"sample"
        workspace.mkdir()
        project=api("projects","POST",dict(name="权限样例",workspace_root=str(workspace)))
        chat=api("conversations","POST",dict(project_id=project["id"]))
        api("conversations/"+str(chat["id"]),"PATCH",{"title":"阅读样例"})
        (workspace/"样例.md").write_text("样例数据")
        preset = dict(model=env["LLM_MODEL"], effort="low")
        api(f"conversations/{chat['id']}/messages","POST",dict(message="创建审阅样例",inference=preset))
        assert (workspace/"审阅.txt").read_text() == "可审阅的内容"
        api(f"conversations/{chat['id']}/messages","POST",dict(message="给我看任务结果"))
        records = api(f"conversations/{chat['id']}/runs")["runs"]
        assert server.scenario.phases == ["start", "delivery", "start"]
        direct = next(record for record in records if record["message"] == "给我看任务结果")
        assert [s["name"] for s in direct["steps"]] == ["supervisor_dialogue"]
        decisions = [s for run in records for s in run["steps"] if s["name"] == "supervisor_decision"]
        assert [s["detail"] for s in decisions] == ["first_tools", "finish"], (decisions,server.scenario.errors)
        assert all(s["status"] == "completed" for s in decisions), server.scenario.errors
        written = next(record["task"] for record in records if record["message"] == "创建审阅样例")
        assert written["verification"]["status"] == "unverified"
        assert written["experience"]["decisions"] == 2 and written["experience"]["extra_calls"] == 4
        assert written["resources"]["effort"] == "high" and written["resources"]["context_tokens"] > 0
        assert api("agents/1")["preferences"]["effort"] == ""
        assert not server.scenario.errors,server.scenario.errors
    server.shutdown()
    server.server_close()
    with subprocess.Popen([str(exe/"DogO")],env=env,cwd=root) as appProcess:
        try:
            marker=root/"browser-opened"
            subprocess.run([str(Path("target/dogo-flow-ax").resolve()),str(appProcess.pid),str(marker)],check=True,timeout=150)
            assert (workspace/"审阅.txt").read_text() == "可审阅的内容"
            assert marker.read_text().splitlines()==["waiting","waiting"]
            skill = (root/"skills/global-demo/SKILL.md").read_text()
            template = (copy/"Contents/Resources/templates/role/SKILL.md").read_text()
            assert "kind: role" in skill and skill.strip() == template.strip()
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
        print("PASS native execution settings persisted")
