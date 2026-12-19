"""临时数据库及两个离线 CLI 替身，验证实际 stdio、记忆版本冲突与文本适配路径。"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

with tempfile.TemporaryDirectory() as temp:
    root=Path(temp).resolve()
    docs=root/"memory"
    env=dict(HOME=str(root), PATH=os.defpath, DOGO_DB_PATH=str(root/"qa.db"),
             DOGO_CHATGPT_DIR=str(root/"chatgpt"),DOGO_FEATURES="full",LLM_API_URL="http://127.0.0.1:1/v1/responses",
             LLM_API_KEY="must-not-be-inherited",LLM_MODEL="placeholder")
    for cli in ["workbuddy","grok"]:
        test=root/cli
        test.write_text(r"""#!/usr/bin/env python3
import os,sys,json,pathlib
root=pathlib.Path(__file__).resolve().parent
grok=pathlib.Path(__file__).name=="grok"
assert "LLM_API_KEY" not in os.environ and "DOGO_DB_PATH" not in os.environ
if sys.argv[1:]==["--help"]:
    with (root/"help-calls").open("a") as log:
        print(pathlib.Path(__file__).name,file=log)
    help_file=root/"workbuddy-help"
    print(help_file.read_text() if not grok and help_file.exists() else "Usage: cli [options]")
    sys.exit(0)
with (root/"calls.jsonl").open("a") as log:
    print(json.dumps(sys.argv[1:]),file=log)
assert pathlib.Path.cwd()!=root
assert "--tools" in sys.argv and "--output-format" in sys.argv
assert "user-check" not in str(sys.argv)
assert grok==("--prompt-file" in sys.argv)
assert not any(a.startswith("--model=") for a in sys.argv)
assert sys.argv.count("--model") <= (0 if grok else 1)
model=sys.argv[sys.argv.index("--model")+1] if "--model" in sys.argv else None
if not grok:
    assert sys.argv[sys.argv.index("--tools")+1]==""
    assert "--strict-mcp-config" in sys.argv and "--no-session-persistence" in sys.argv
s=pathlib.Path("input.txt").read_text() if grok else sys.stdin.read()
assert "user-check" in s and "private-index" in s and "new-guideline" in s
assert "other-secret" not in s and "detail-not-loaded" not in s
if model=="bar":
    print("cli-private-stderr",file=sys.stderr)
    print(json.dumps(dict(type="result",is_error=True,result="Model unavailable for this account. Authorization: Bearer cli-private-secret")))
elif "simulate-failed" in s:
    print(json.dumps(dict(type="result",is_error=True,result="not signed in")))
else:
    print(json.dumps(dict(text="grok-ok",stopReason="EndTurn") if grok else dict(result=model or "workbuddy-ok",is_error=False)))
""")
        test.chmod(0o700)
        env["DOGO_"+cli.upper()+"_CLI"]=str(test)
    def start():
        return subprocess.Popen([str(Path(sys.argv[1]).resolve()),"--stdio"],cwd=root,env=env,
                                stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True)
    def request(path,method="GET",body=None,fail=False):
        print(json.dumps(dict(path=path,method=method,body=body or {})),file=p.stdin,flush=True)
        result=json.loads(p.stdout.readline())
        assert ("error" in result)==fail, result
        return result

    def cli_models():
        models=[m for m in request("models")["models"] if m["id"].startswith("cli/")]
        assert len({m["id"] for m in models})==len(models),models
        return {m["id"]:m for m in models}

    with start() as p:
        # 老版 CLI 即使不声明模型列表也保留跟随默认的入口。
        assert set(cli_models())=={"cli/workbuddy","cli/grok"}
        old=request("agents/1")
        request("agents/1","PUT",dict(old,memory="original",instructions="guideline"))
        project=request("projects","POST",dict(name="sample"))
        notes="projects/%d/notes"%project["id"]
        request(notes,"PUT",dict(revision=0,body="original note"))
        p.stdin.close()
    assert (root/"help-calls").read_text().splitlines()==["workbuddy"]
    env["DOGO_DOCUMENTS_DIR"]=str(docs)
    (root/"workbuddy-help").write_text(
        "  --model <model>    Model for the current session. Please provide the model ID. "
        "Currently supported: (foo, deepseek-v4.1-flash, bar)\n")
    with start() as p:
        models=cli_models()
        default="cli/workbuddy"
        named=default+"/foo"
        temporary=default+"/deepseek-v4.1-flash"
        denied=default+"/bar"
        assert set(models)=={default,"cli/grok",named,temporary,denied},models
        assert models[temporary]["efforts"]==[]
        assert not (root/"calls.jsonl").exists()
        old=request("agents/1")
        memory=docs/"agents/1/MEMORY.md"
        assert memory.read_text()=="original"
        memory.write_text("manual change")
        request("agents/1","PUT",dict(old,memory="stale"),True)
        assert memory.read_text()=="manual change"
        fresh=request("agents/1")
        assert fresh["memory"]=="manual change" and fresh["revision"]>old["revision"]
        request("agents/1","PUT",dict(fresh,memory="client change"))
        assert memory.read_text()=="client change"
        index=docs/"projects"/str(project["id"])/"NOTES.md"
        assert index.read_text()=="original note"
        index.write_text("manual note")
        request(notes,"PUT",dict(revision=1,body="stale"),True)
        assert request(notes)["body"]=="manual note"
        (docs/"personal/MEMORY.md").write_text("other-secret")
        for kind in ["workbuddy","grok"]:
            actor=request("agents","POST",dict(name=kind,model="cli/"+kind,memory="private-index"))
            directory=docs/"agents"/str(actor["id"])
            (directory/"INSTRUCTIONS.md").write_text("new-guideline")
            (directory/"extra.md").write_text("detail-not-loaded")
            chat=request("conversations","POST",dict(agent_id=actor["id"]))
            path="conversations/%d/messages"%chat["id"]
            result=request(path,"POST",dict(message="user-check"))
            assert result["messages"][-1]["content"]==kind+"-ok",result
            request(path,"POST",dict(message="simulate-failed"),True)
            if kind=="workbuddy":
                # 按助手持久化模型，临时覆盖仅作用于本轮。
                agent="agents/%d"%actor["id"]
                request(agent,"PUT",dict(request(agent),model=named))
                assert request(agent)["model"]==named
                def ask(override=None,fail=False):
                    body=dict(message="user-check")
                    if override:
                        body["inference"]=dict(model=override)
                    reply=request(path,"POST",body,fail)
                    return reply["error"] if fail else reply["messages"][-1]["content"]
                assert ask()=="foo"
                assert ask(temporary)=="deepseek-v4.1-flash"
                assert ask()=="foo"
                assert request(agent)["model"]==named
                # CLI 可在退出码为 0 时返回结构化错误。不能切回默认或泄露原始诊断。
                error=ask(denied,True)
                assert "bar" in error and "不可用" in error and "cli-private" not in error,error
                assert "cli-private" not in str(request(path.removesuffix("/messages")+"/runs"))
                calls=[json.loads(line) for line in (root/"calls.jsonl").read_text().splitlines()]
                selected=[args[args.index("--model")+1] if "--model" in args else None for args in calls]
                assert selected==[None,None,"foo","deepseek-v4.1-flash","foo","bar"],selected
        p.stdin.close()
    assert (root/"help-calls").read_text().splitlines()==["workbuddy","workbuddy"]
    print("PASS Markdown migration, external changes, stale write rejection, CLI model discovery, selection and structured errors")
