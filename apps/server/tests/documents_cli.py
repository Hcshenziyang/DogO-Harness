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
             DOGO_CHATGPT_DIR=str(root/"chatgpt"),LLM_API_URL="http://127.0.0.1:1/v1/responses",
             LLM_API_KEY="must-not-be-inherited",LLM_MODEL="placeholder")
    for cli in ["workbuddy","grok"]:
        test=root/cli
        test.write_text("""#!/usr/bin/env python3
import os,sys,json,pathlib
assert "LLM_API_KEY" not in os.environ
assert "--tools" in sys.argv and "--output-format" in sys.argv
assert "user-check" not in str(sys.argv)
grok="--prompt-file" in sys.argv
s=pathlib.Path("input.txt").read_text() if grok else sys.stdin.read()
assert "user-check" in s and "private-index" in s and "new-guideline" in s
assert "other-secret" not in s and "detail-not-loaded" not in s
if "simulate-failed" in s:
    print(json.dumps(dict(type="result",is_error=True,result="not signed in")))
else:
    print(json.dumps(dict(text="grok-ok",stopReason="EndTurn") if grok else dict(result="workbuddy-ok",is_error=False)))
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
    with start() as p:
        old=request("agents/1")
        request("agents/1","PUT",dict(old,memory="original",instructions="guideline"))
        project=request("projects","POST",dict(name="sample"))
        notes="projects/%d/notes"%project["id"]
        request(notes,"PUT",dict(revision=0,body="original note"))
        p.stdin.close()
    env["DOGO_DOCUMENTS_DIR"]=str(docs)
    with start() as p:
        assert len([m for m in request("models")["models"] if m["id"].startswith("cli/")])==2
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
        p.stdin.close()
    print("PASS Markdown migration, external changes, stale write rejection, CLI input and structured errors")
