"""Conversation-scoped teams. No personal database, model credentials or project files."""
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from http.server import ThreadingHTTPServer

from parallel_flow import Model, call, say


class HybridModel(Model):
    def do_POST(self):
        if self.path != "/v1/chat/completions":
            return super().do_POST()
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.scenario.local.append(body)
        last = body["messages"][-1]
        if self.server.scenario.mode == "local-evidence":
            names = {tool["function"]["name"] for tool in body.get("tools", [])}

            def invoke(name, **args):
                tool = dict(id=name, type="function", function=dict(name=name, arguments=json.dumps(args)))
                return dict(message=dict(tool_calls=[tool]), finish_reason="tool_calls")

            if "record_evidence" in names:
                if last["role"] == "tool" or self.server.scenario.empty_reply == "always":
                    choice = dict(message=dict(role="assistant"), finish_reason="stop")
                else:
                    choice = invoke("record_evidence", references=[dict(id="1.2", quote="第一场景校验")],
                                    finding="verified", inconsistent=False)
            elif "review_changes" in names:
                choice = invoke("review_changes", verdict="approve", summary="reviewed")
            else:
                choice = invoke("read_file", path="正文.md")
        elif last["role"] == "tool":
            choice = dict(message=dict(content="APPROVED"), finish_reason="stop")
        else:
            repair = "上次回复因长度被截断" in last["content"] or "上次回复为空" in last["content"]
            data = dict(path="local.md" if repair else "discard.md", content="# 标题\n一二三四五六七八")
            write = dict(id="local-write", type="function", function=dict(name="write_file", arguments=json.dumps(data)))
            choice = dict(message=dict(tool_calls=[write]), finish_reason="tool_calls" if repair else "length")
            if self.server.scenario.empty_reply and (not repair or self.server.scenario.empty_reply == "always"):
                choice = dict(message=dict(role="assistant"), finish_reason="stop")
        self.send_response(200)
        self.send_header("Content-Type","application/json")
        self.end_headers()
        self.wfile.write(json.dumps(dict(choices=[choice])).encode())


def template_reply(body, tools, last):
    """Exercise actual bundled files and counts with deterministic data, without judging prose."""
    instructions = body.get("instructions", "")
    temporary = "独立临时助手" in instructions
    path = "正文.md"
    if temporary and not tools:
        return say("PLANNING_ONLY")
    if "write_file" in tools:
        if last.get("call_id") == "save":
            assert json.loads(last["output"])["check_passed"]
            return say("WRITER_ONLY")
        if "开篇作者" in instructions:
            return [call("write_file", "save", path=path, content="# 初稿\n第一场景校验\n"+"甲"*1100+"\n开场结束")]
        if last.get("call_id") != "base":
            return [call("read_file", "base", path=path)]
        changes = {
            "中段作者": ("开场结束", "开场结束\n"+"乙"*1000+"\n中段结束"),
            "收尾作者": ("中段结束", "中段结束\n"+"丙"*1100+"\n最后一段"),
            "文字编辑": ("# 初稿", "# 编辑稿"),
            "改稿编辑": ("最后一段", "改稿完成"),
            "初次编辑": ("改稿完成", "第一次调整"),
            "还原编辑": ("第一次调整", "改稿完成"),
        }
        before, after = next(edit for role, edit in changes.items() if role in instructions)
        assert before in last["output"]
        return [call("edit_file", "save", path=path, old_text=before, new_text=after)]
    if temporary:
        assert "WRITER_ONLY" not in str(body) and "PLANNING_ONLY" not in str(body)
    if "record_evidence" in tools:
        assert temporary and "第一场景校验" in last["output"]
        return [call("record_evidence", "proof", references=[dict(id="1.2", quote="第一场景校验")],
                     finding="verified", inconsistent=False)]
    if "review_changes" in tools:
        assert last.get("call_id") == ("proof" if temporary else "inspect")
        return [call("review_changes", "signoff", verdict="approve", summary="DELIVERED")]
    assert "read_file" in tools
    return [call("read_file", "inspect", path=path)]


class Hybrid:
    def __init__(self):
        self.errors = []
        self.local = []
        self.empty_reply = None
        self.requests = []
        self.hold = threading.Event()
        self.started = threading.Event()
        self.mode = ""
        self.stages = []
        self.fixed_calls = 0

    def respond(self, body):
        self.requests.append(body)
        try:
            return self.answer(body)
        except Exception:
            self.errors.append(traceback.format_exc())
            return []

    def answer(self, body):
        tools = {t["name"] for t in body.get("tools", [])}
        last = body["input"][-1]
        if self.mode == "bundled-noop" and "改稿编辑" in body.get("instructions", ""):
            return say("声称已经修改，但没有写文件")
        if self.mode in {"bundled", "bundled-noop", "local-evidence"}:
            return template_reply(body, tools, last)
        name = body["model"]
        text = json.dumps(body, ensure_ascii=False)
        if name == "member":
            self.fixed_calls += 1
            if self.mode in ("fixed_context", "fixed_invented"):
                assert not tools
                if self.mode=="fixed_invented":
                    return [call("read_file","invented",path="secret.txt")]
                return say("FIXED_RESULT")
            assert "LEAD_PRIVATE" not in text and "MEMBER_CONTEXT" in text
            assert not tools.intersection({"write_file", "run_command", "delegate_task"})
            return say("FIXED_RESULT")
        if "独立临时助手" in body.get("instructions", ""):
            assert "LEAD_PRIVATE" not in text and "MEMBER_CONTEXT" not in text
            if self.mode=="tools":
                assert {"mcp__local__demo_code","run_command"} <= tools
                assert not {"delegate_task","read_memory","start_service","plan_tasks"} & tools
                if last.get("role")=="user":
                    return [call("mcp__local__demo_code","code")]
                if last.get("call_id")=="code":
                    assert "dogo-mcp-7264" in last["output"]
                    return [call("run_command","print",command="printf temporary-check")]
                assert json.loads(last["output"])["stdout"]=="temporary-check"
                return say("TEMP_RESULT")
            assert not {"read_memory", "write_memory", "memory_update", "delegate_task", "plan_tasks", "run_command", "start_service"} & tools
            assert "mcp__local__demo_code" not in tools
            assert ("ask_coordinator" in tools) == (self.mode=="interview")
            if self.mode=="context":
                assert not tools and "SKILL_BODY" in text
                return say("TEMP_RESULT")
            if self.mode=="limit":
                if last.get("role")=="user":
                    assert "read_file" in tools
                    return [call("read_file","limited",path="budget.txt")]
                assert "budget-data" in last["output"] and not tools
                return say("TEMP_RESULT")
            if self.mode=="no-tools":
                return say("TEMP_RESULT")
            if self.mode in ("blocked", "mixed_receipt"):
                assert "submit_result" in tools and "block_merge" not in tools
                if self.mode=="blocked":
                    return [call("submit_result","block", status="blocked",summary="NEED_CHANGES")]
                return [call("write_file","write",path="mixed.md",content="no"),
                        call("submit_result","early",status="completed",summary="TOO_EARLY")]
            if self.mode=="interview":
                if last.get("role") == "user":
                    return [call("ask_coordinator","prompt",question="主角姓名？")]
                assert "周禾" in last["output"]
                return say("TEMP_RESULT")
            if self.mode in ("hold", "revoked"):
                self.started.set()
                assert self.hold.wait(6)
                return [call("write_file","write",path="forbidden.md",content="no")]
            if "审查员" in body["instructions"]:
                assert name == "lead"
                independent = self.mode in ("auto-blind", "auto-conflict", "auto-fake")
                if independent:
                    assert "$chapter 复审" in text and "独立审查" in text
                    assert all(key not in text for key in ("FIXED_RESULT", "WRITTEN", "REVISED", "前序工作（参考资料）"))
                else:
                    assert "FIXED_RESULT" in text and "8 个匹配字符" in text
                assert "write_file" not in tools and "submit_result" not in tools
                revised = ("你上轮的审查记录" if independent else "REVISED") in text
                if self.mode.startswith("auto-") and revised:
                    assert "你上轮的审查记录" in text
                    if "复审查员" in body["instructions"]:
                        assert "APPROVED" in text and "CHANGE_TITLE" not in text and "SECOND_TITLE" not in text
                    elif self.mode == "auto-two" and "SECOND_TITLE" in text:
                        assert "CHANGE_TITLE" not in text
                    else:
                        assert "CHANGE_TITLE" in text and "APPROVED" not in text
                if "record_evidence" in tools:
                    assert independent and tools == {"record_evidence"}
                    if last.get("call_id")=="inspect":
                        assert "一二三四，五六七八！" in last["output"]
                        assert ("新标题" in last["output"]) == revised
                        if self.mode in ("auto-blind","auto-fake"):
                            ref = "1.1" if self.mode=="auto-blind" else "1.789"
                            return [call("record_evidence","misquote",references=[dict(id=ref,quote="一二三四")],finding="x",inconsistent=False)]
                    else:
                        if self.mode=="auto-fake":
                            assert "未找到原文编号" in last["output"]
                            return [call("record_evidence","fake-"+str(len(self.requests)),references=[dict(id="1.789",quote="不存在")],finding="x",inconsistent=False)]
                        assert "编号和引文不匹配" in last["output"] and "标题" in last["output"]
                    conflict = "复审查员" not in body["instructions"] and not revised
                    assert "[1.2] 一二三四，五六七八！" in text
                    return [call("record_evidence","quotes",references=[dict(id="1.2",quote="一二三四")],finding="TITLE_REVIEW",inconsistent=conflict)]
                if "review_changes" not in tools:
                    assert "待审文件" in body["instructions"] and "read_file" in tools
                    if self.mode=="unread" or last.get("call_id")=="title-only":
                        return [call("review_changes","blind",verdict="approve",summary="unverified")]
                    if self.mode=="partial":
                        return [call("read_file","title-only",path="正文.md",start_line=1,end_line=1)]
                    return [call("read_file","inspect",path="正文.md")]
                if independent:
                    assert last.get("call_id")=="quotes" and "『一二三四，五六七八！』" in last["output"]
                    assert json.loads(last["output"])["quotes_matched"] is True
                    verdicts = body["tools"][0]["parameters"]["properties"]["verdict"]["enum"]
                    if "复审查员" not in body["instructions"] and not revised:
                        assert "approve" not in verdicts
                        if self.mode=="auto-conflict":
                            return [call("review_changes","bad",verdict="approve",summary="APPROVED")]
                    else:
                        assert "approve" in verdicts
                else:
                    assert last.get("call_id")=="inspect" and "一二三四，五六七八！" in last["output"]
                if self.mode == "rework" and "REWORK_NOW" not in text:
                    return [call("review_changes","reject",verdict="request_changes",summary="add detail")]
                if self.mode.startswith("auto-") and "复审查员" not in body["instructions"]:
                    if self.mode == "auto-deny":
                        return [call("review_changes","stop",verdict="reject",summary="要求修改 · no")]
                    if self.mode == "auto-two" and "# 新标题" in last["output"]:
                        return [call("review_changes","revise2",verdict="request_changes",summary="SECOND_TITLE")]
                    if self.mode=="auto-limit" or not revised:
                        return [call("review_changes","revise",verdict="request_changes",summary="CHANGE_TITLE")]
                return [call("review_changes","ok",verdict="approve",summary="APPROVED")]
            if self.mode in ("manual", "planner", "adhoc", "mixed_plan", "simple-worker", "named_retry", "dual_retry"):
                assert name == "lead" and "write_file" not in tools
                assert "SKILL_BODY" in text and "BASE_BODY" in text
                return say("TEMP_RESULT")
            assert name == "writer" and "SKILL_BODY" in text and "BASE_BODY" in text and "EXTRA_PRIVATE" not in text
            assert "write_file" in tools
            if self.mode.startswith("auto-") and "本版审查意见" in text:
                assert "CHANGE_TITLE" not in body["instructions"] and "SECOND_TITLE" not in body["instructions"]
                prompt = next(m["content"] for m in body["input"] if m.get("role")=="user")
                assert prompt.endswith("用户原始要求：$chapter 复审"), prompt
                assert ("CHANGE_TITLE" in prompt) != ("SECOND_TITLE" in prompt)
                if last.get("role")=="user":
                    if self.mode=="auto-pause" and not self.hold.is_set():
                        self.started.set()
                        assert self.hold.wait(6)
                    return [call("read_file","previous",path="正文.md")]
                if last.get("call_id")=="previous":
                    assert "一二三四，五六七八！" in last["output"], last
                    if "SECOND_TITLE" in prompt:
                        assert "# 新标题" in last["output"]
                        return [call("edit_file","revision",path="正文.md",old_text="# 新标题",new_text="# 终稿")]
                    if self.mode!="auto-no-edit":
                        return [call("edit_range","revision",path="正文.md",start_text="# 标",end_text="题",new_text="# 新标题")]
                if last.get("call_id")=="revision":
                    assert json.loads(last["output"])["check_passed"] is True
                return [call("submit_result","revised",status="completed",summary="REVISED")]
            if last.get("role") == "user":
                if "程序检查未通过" in last["content"]:
                    assert "2 个匹配字符" in last["content"]
                    return [call("read_file","read",path="正文.md")]
                return [call("write_file","draft",path="正文.md",content="# 八个字的书名不计数\n不够。")]
            if last.get("call_id") == "read":
                content = "# 标题\n一二三四，五六七八！" if self.mode != "short" else "# 标题\n不足"
                return [call("write_file","repair",path="正文.md",content=content)]
            assert "已写入" in last["output"], last
            if last.get("call_id")=="draft":
                data=json.loads(last["output"])
                assert "还差 6 个匹配字符" in data["check"] and "不够。" in data["old_text"]
                if self.mode == "last-edit":
                    submit = next(t for t in body["tools"] if t["name"] == "submit_result")
                    assert submit["parameters"]["properties"]["status"]["enum"] == ["blocked"]
                    assert "edit_file" in tools and "还有 1 次工具操作机会" in body["instructions"]
                    # An uncooperative model may still claim it is finished.
                    return say("WRITTEN")
            assert "submit_result" in tools and "block_merge" not in tools
            return [call("submit_result","handoff", status="completed", summary="REWORK_NOW" if "REWORK_NOW" in text else "WRITTEN")]
        assert name == "lead" and "LEAD_PRIVATE" in text
        if self.mode == "direct":
            return say("HELLO")
        if self.mode=="fixed_context":
            assert not tools and "FIXED_RESULT" in text
            return say("DELIVERED")
        if self.mode in ("planner", "adhoc", "mixed_plan", "invalid_plan", "bad", "named_retry", "named_wrong", "dual_retry", "dual_wrong"):
            if "plan_tasks" in tools:
                assert "delegate_task" not in tools
                assert "use the writer" in text and "member" in text
                if self.mode == "planner":
                    assert tools == {"plan_tasks"} and "SKILL_BODY" in text
                if self.mode in ("mixed_plan","invalid_plan"):
                    if "上次请求未执行" not in text or self.mode == "invalid_plan":
                        return [call("write_file","stray",path="discard.md",content="must not run"),
                                call("plan_tasks","split",tasks=self.stages)]
                    assert tools == {"plan_tasks"}
                if self.mode in ("named_retry", "named_wrong"):
                    if "上次请求未执行" not in text or self.mode=="named_wrong":
                        substitute = dict(self.stages[0],temporary=dict(role="member"))
                        return [call("plan_tasks","wrong",tasks=[self.stages[0],substitute])]
                    assert "计划遗漏" in text and tools=={"plan_tasks"}
                if self.mode in ("dual_retry", "dual_wrong"):
                    if "上次请求未执行" not in text or self.mode=="dual_wrong":
                        ambiguous = dict(self.stages[0], agent_id=self.stages[1]["agent_id"])
                        return [call("plan_tasks","dual",tasks=[ambiguous,self.stages[1]])]
                    assert "删除 agent_id 字段" in text and tools=={"plan_tasks"}
                return [call("plan_tasks", "plan", tasks=self.stages)]
        if self.mode in ("named_retry", "dual_retry"):
            assert "member（固定助手）" in text and "作者（临时助手）" in text
            return say("DELIVERED")
        if self.mode in ("manual", "planner", "adhoc", "mixed_plan", "simple-worker", "interview", "context", "limit", "tools", "no-tools"):
            assert "TEMP_RESULT" in text
            assert not tools, tools
            if self.mode == "tools":
                user = next(m["content"] for m in reversed(body["input"]) if m.get("role") == "user")
                assert "TEMP_RESULT" in user and user.endswith("\ntools"), user
                if last.get("call_id") != "outside":
                    return [call("mcp__local__demo_code","repeat"),call("write_file","outside",path="outside.md",content="no")]
                assert "本批操作未执行" in last["output"]
            return say("DELIVERED")
        assert "APPROVED" in text
        if "review_changes" not in tools:
            assert "待审文件" in body["instructions"] and "read_file" in tools
            if self.mode=="unread-lead":
                return [call("review_changes","blind",verdict="approve",summary="unverified")]
            return [call("read_file","inspect-final",path="local.md" if self.mode=="local" else "正文.md")]
        assert last.get("call_id")=="inspect-final" and "一二三四" in last["output"]
        if self.mode=="revoke_before_publish":
            self.started.set()
            assert self.hold.wait(6)
        return [call("review_changes", "accept", verdict="approve", summary="DELIVERED")]


def run(binary, base, server, fixture):
    root = base / "project"
    root.mkdir()
    env = dict(PATH=os.defpath, HOME=str(base), NO_PROXY="127.0.0.1", DOGO_MAX_RUN_STEPS="36",
               DOGO_DEFAULT_WORKSPACE=str(base/"ordinary"),
               DOGO_OMLX_MODEL="local", DOGO_OMLX_PORT=str(server.server_port),
               DOGO_DB_PATH=str(base/"local.sqlite"), DOGO_DOCUMENTS_DIR=str(base/"docs"),
               LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/responses", LLM_API_KEY="test",
               LLM_MODEL="lead", LLM_MODELS="writer,member")
    with subprocess.Popen([binary, "--stdio"], cwd=base, env=env, text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        def api(path, method="GET", body=None, fail=False):
            print(json.dumps(dict(path=path,method=method,body=body or {})),file=proc.stdin,flush=True)
            assert select.select([proc.stdout], [], [], 10)[0], path
            value = json.loads(proc.stdout.readline())
            assert ("error" in value) == fail, (path, value, fixture.errors)
            return value

        def setup(**prefs):
            lead = api("agents/1")
            options = dict(allow_temporary=True, temporary_models=["writer"], teammates=[member])
            options.update(prefs)
            api("agents/1", "PUT", dict(lead, memory="LEAD_PRIVATE", preferences=options))

        def chat():
            c = api("conversations", "POST", dict(agent_id=1, project_id=pid))
            return f'conversations/{c["id"]}'

        def wait(path):
            for _ in range(250):
                page = api(path+"/messages")
                if not page["progress"]["turns"]:
                    assert not fixture.errors, fixture.errors
                    return page
                time.sleep(.025)
            raise AssertionError((path, page["progress"]))

        def skill(key, text):
            location = root/".agents"/"skills"/key
            location.mkdir(parents=True,exist_ok=True)
            (location/"SKILL.md").write_text(text)

        def install_steps(steps, key="chapter"):
            data=json.dumps(dict(tasks=steps),ensure_ascii=False)
            skill(key, "Write a chapter\n```dogo-workflow\n"+data+"\n```\n")

        try:
            policy = dict(revision=0, read_file=True,write_file=True,delegate_task=True,run_command=True,memory_update=True)
            api("agents/1/tools","PUT",policy)
            member=api("agents","POST",dict(name="member",model="member",instructions="MEMBER_CONTEXT",tools=policy))["id"]
            count_before=len(api("agents")["agents"])
            pid=api("projects","POST",dict(name="hybrid",workspace_root=str(root)))["id"]
            (base/"docs"/"agents"/"1"/"secret.md").write_text("EXTRA_PRIVATE")
            skill("base","BASE_BODY")
            skill("writer","---\nkind: role\ndescription: use the writer\nrequires: [base]\n---\nSKILL_BODY")
            skill("other","EXTRA_PRIVATE")
            role=dict(role="作者",skills=["writer"])
            single=dict(temporary=role, task="work", read_only=True, parallel=False)
            peer=dict(agent_id=member, task="assess",read_only=True,parallel=True)
            author=dict(temporary=dict(role,model="writer"),task="write",read_only=False,
                        check=dict(path="正文.md",heading=True,min_han=8,max_han=8,max_revisions=1))
            stages=[author,dict(member="member",task="assess",read_only=True,parallel=True),
                    dict(temporary=dict(role="审查员"),task="review",read_only=True)]
            setup(teammates=[])
            fixture.mode="direct"
            path=chat()
            assert api(path+"/messages","POST",dict(message="hey"))["messages"][-1]["content"]=="HELLO"
            assert len(fixture.requests)==1
            assert not api(path+"/messages")["children"]
            assert "固定助手分工格式示例" not in fixture.requests[0]["instructions"]
            for cap in (1,2):
                setup(step_limit=cap,auto_split=True)
                fixture.requests.clear()
                direct=chat()
                page=api(direct+"/messages","POST",dict(message="normal"))
                assert len(fixture.requests)==1 and not page["children"]
                assert not {"plan_tasks","delegate_task"} & {t["name"] for t in fixture.requests[0]["tools"]}
                assert len(api(direct+"/runs")["runs"][0]["steps"])==1
            setup(step_limit=2,workflow=[single,peer])
            fixture.requests.clear()
            limited=chat()
            api(limited+"/messages","POST",dict(message="not enough budget",workflow=True),fail=True)
            assert not fixture.requests
            print("PASS one-request default, low-budget solo answer and pre-dispatch budget floor")
            fixture.mode="simple-worker"
            setup(teammates=[],workflow=[single])
            api(path+"/messages","POST",dict(message="single role",workflow=True))
            assert len(api("agents")["agents"])==count_before
            for mode in ("manual","planner","adhoc"):
                fixture.mode=mode
                fixture.stages=[single,peer]
                if mode!="manual":
                    fixture.stages=[dict({k:v for k,v in s.items() if k!="parallel"},depends_on=[]) for s in fixture.stages]
                setup(auto_split=mode=="planner",workflow=fixture.stages if mode=="manual" else [])
                result=api(path+"/messages","POST",dict(message="$writer same",workflow=mode!="adhoc"))
                assert not fixture.errors,fixture.errors
                assert [m["content"] for m in result["messages"]][-2:]==["$writer same","DELIVERED"]
                assert result["messages"][-2]["collaboration"]["temporary"] == 1
                assert "纯讨论不报告文件状态" in fixture.requests[-1]["instructions"]
                assert all(s["name"] != "merge_group" for s in api(path+"/runs")["runs"][-1]["steps"])
                assert len(api("agents")["agents"])==count_before
            last=api(path+"/messages?limit=1")
            prev=api(path+f'/messages?limit=1&before={last["earlier"]}')
            assert last["messages"][0]["collaboration"]["id"]!=prev["messages"][0]["collaboration"]["id"]
            print("PASS direct, temporary only, manual, planner, ad hoc, repeated prompts and history pages")
            assert {child["worker_name"] for child in last["children"]} == {"作者","member"}
            # Drafting cannot mutate files, copy child answers or grant access.
            rid=last["messages"][0]["collaboration"]["id"]
            draft=api(path+f"/runs/{rid}/skill?format=workflow")
            body=draft["body"]
            assert all(value not in body for value in ["LEAD_PRIVATE","MEMBER_CONTEXT","TEMP_RESULT","FIXED_RESULT","SKILL_BODY"])
            tasks=json.loads(body.split("```dogo-workflow")[1].split("```")[0])["tasks"]
            assert tasks[0]["temporary"]==role and tasks[1]["member"]=="member" and tasks[1]["depends_on"]==[]
            assert "agent_id" not in tasks[1] and "workspace_id" not in tasks[1]
            assert not (root/".agents"/"skills"/draft["name"]).exists()
            api(chat()+f"/runs/{rid}/skill?format=workflow",fail=True)
            skill("replay",body)
            fixture.mode="manual"
            replay=chat()
            assert api(replay+"/messages","POST",dict(message="$replay"))["messages"][-1]["content"]=="DELIVERED"
            setup(teammates=[])
            rejected=chat()
            previous=len(fixture.requests)
            api(rejected+"/messages","POST",dict(message="$replay"),fail=True)
            assert len(fixture.requests)==previous
            print("PASS successful graph extracts a reusable workflow draft, rechecks member access on replay")
            for mode in ("fixed_context","fixed_invented"):
                fixture.mode=mode
                setup(workflow=[dict(peer,parallel=False,context_only=True)])
                only=chat()
                api(only+"/turns","POST",dict(message="inspect message",workflow=True))
                page=wait(only)
                if mode=="fixed_context":
                    assert page["messages"][-1]["content"]=="DELIVERED"
                else:
                    assert "禁止工具调用" in page["progress"]["last_failure"]["error"]
                    run=api(only+"/runs")["runs"][-1]
                    assert not any(step["name"]=="read_file" for step in run["steps"])
                    api(only+f'/runs/{run["id"]}/skill?format=workflow',fail=True)
            setup()
            print("PASS context-only fixed workers receive no tools and cannot fabricate file calls")
            for mode in ("mixed_plan","invalid_plan"):
                path=chat()
                fixture.mode=mode
                fixture.requests.clear()
                api(path+"/turns","POST",dict(message="$writer 混合工具校验"))
                page=wait(path)
                steps=api(path+"/runs")["runs"][-1]["steps"]
                assert [s["name"] for s in steps].count("replan") == 1
                assert not (root/"discard.md").exists() and all(s["name"]!="write_file" for s in steps)
                if mode=="mixed_plan":
                    assert len(page["messages"])==2 and len(page["children"])==2
                else:
                    assert len(fixture.requests)==2 and page["progress"]["last_failure"] and not page["children"]
            print("PASS one bounded planning retry, mixed batch never executes")
            for automatic in (False,True):
                setup(auto_split=automatic)
                for mode in ("named_retry","named_wrong","dual_retry","dual_wrong"):
                    path=chat()
                    fixture.mode=mode
                    fixture.requests.clear()
                    api(path+"/turns","POST",dict(message="请固定助手「member」负责核对，另请临时作者处理文风",workflow=automatic))
                    page=wait(path)
                    planned=[b for b in fixture.requests if any(t["name"]=="plan_tasks" for t in b["tools"])]
                    assert len(planned)==2, (automatic,mode,len(planned))
                    if mode.endswith("_wrong"):
                        assert page["progress"]["last_failure"] and not page["children"] and len(fixture.requests)==2
                    else:
                        assert page["messages"][-1]["content"]=="DELIVERED"
                        assert {c["worker_name"] for c in page["children"]}=={"member","作者"}
            print("PASS explicit fixed assignment cannot be replaced by a temporary namesake in either planning mode")
            print("PASS both planners correct conflicting fixed and temporary fields once before dispatch")
            setup()
            install_steps([single],"one")
            install_steps([single],"another")
            fixture.mode="direct"
            path=chat()
            api(path+"/messages","POST",dict(message="只解释文档中的 $one"))
            assert not api(path+"/messages")["children"]
            fixture.mode="simple-worker"
            setup(workflow=[dict(peer,parallel=False)])
            api(path+"/messages","POST",dict(message="$one 帮忙",workflow=True))
            assert api(path+"/messages")["messages"][-2]["collaboration"]["temporary"]==1
            path=chat()
            api(path+"/turns","POST",dict(message="$one $another"))
            assert "只指定一个" in wait(path)["progress"]["last_failure"]["error"]
            fixture.mode="interview"
            path=chat()
            setup(workflow=[dict(single,temporary=dict(role,ask_user=True))])
            api(path+"/turns","POST",dict(message="请采访我",workflow=True))
            for _ in range(150):
                active=api(path+"/progress")["turns"]
                if active and active[0].get("collaboration",{}).get("question"):
                    break
                time.sleep(.02)
            else:
                raise AssertionError(fixture.errors)
            route=path+f'/runs/{active[0]["id"]}/graph'
            node=api(route)["nodes"][0]
            assert node["question"]=="主角姓名？"
            inbox = api("monitor?section=attention")
            live = next(item for item in inbox["rows"] if item["id"] == active[0]["id"])
            assert live["workers"] == ["作者"] and live["question"] and not live["pending"]
            assert "主角姓名" not in json.dumps(inbox, ensure_ascii=False)
            api(route,"POST",dict(action="feedback",id=1,revision=node["revision"],feedback="周禾"))
            assert wait(path)["messages"][-1]["content"]=="DELIVERED"
            print("PASS explicit workflow priority, conflicting workflows, quoted names, opt-in interview")
            (root/"budget.txt").write_text("budget-data")
            for mode,cap in [("context",1),("limit",2)]:
                fixture.mode=mode
                setup(workflow=[dict(single,temporary=dict(role,step_limit=cap,context_only=mode=="context"))])
                path=chat()
                api(path+"/turns","POST",dict(message="bounded",workflow=True))
                page=wait(path)
                assert page["messages"][-1]["content"]=="DELIVERED",page
                steps=api(path+"/runs")["runs"][-1]["steps"]
                assert len([s for s in steps if s.get("worker_name")=="作者" and s["kind"]=="model"])==cap
                stage=next(json.loads(s["detail"]) for s in steps if s["name"]=="workflow_stage")
                assert bool(stage.get("workspace")) == (mode=="limit")
            print("PASS context only, scoped skills and role step budget")
            fixture.mode = "last-edit"
            setup(workflow=[dict(author, temporary=dict(author["temporary"], step_limit=3))])
            path = chat()
            api(path+"/turns","POST",dict(message="minimum", workflow=True))
            page = wait(path)
            assert "还差 6 个匹配字符" in page["recovery"]["error"] and not (root/"正文.md").exists()
            steps = api(path+"/runs")["runs"][-1]["steps"]
            assert len([s for s in steps if s["kind"]=="model"]) == 2
            assert [s["status"] for s in steps if s["name"]=="check_output"] == ["failed"]
            print("PASS last edit warns before a short delivery and skips an unusable final request")
            for mode,reason in [("blocked","NEED_CHANGES"),("mixed_receipt","单独交接")]:
                fixture.mode=mode
                setup(workflow=[dict(single,read_only=False)])
                path=chat()
                api(path+"/turns","POST",dict(message="handoff",workflow=True))
                page=wait(path)
                assert reason in page["recovery"]["error"] and not (root/"mixed.md").exists()
                assert all(s["name"]!="write_file" for s in api(path+"/runs")["runs"][-1]["steps"])
            print("PASS blocked or mixed handoffs do not publish or invoke other tools")
            # A Skill can require the lead's verification, never install an executable or grant itself access.
            fixture.mode="chapter"
            validators = [dict(kind="markdown_heading"),
                          dict(kind="text_length",filter=r"\p{Han}",skip_first_line=True,min=8,max=8),
                          dict(kind="command")]
            checked = dict(author,check=dict(path="正文.md", validators=validators, max_revisions=1))
            install_steps([checked, *stages[1:]])
            for mode in ("unconfigured", "unauthorized", "denied", "failed", "approved"):
                (root/"正文.md").unlink(missing_ok=True)
                command = "exit 9" if mode=="failed" else "grep -q '一二三四' 正文.md && printf changed > 正文.md"
                setup(verification="" if mode=="unconfigured" else command)
                if mode=="unauthorized":
                    api("agents/1/tools","PUT",dict(api("agents/1/tools"),run_command=False))
                path=chat()
                previous=len(fixture.requests)
                api(path+"/turns","POST",dict(message="$chapter 开始写作"))
                if mode in ("unconfigured", "unauthorized"):
                    page=wait(path)
                    assert "命令验收" in page["progress"]["last_failure"]["error"], page
                    assert len(fixture.requests)==previous and not (root/"正文.md").exists()
                    if mode=="unauthorized":
                        api("agents/1/tools","PUT",dict(api("agents/1/tools"),run_command=True))
                    continue
                for _ in range(250):
                    active = api(path+"/progress")["turns"]
                    if active and active[0].get("command",{}).get("pending"):
                        break
                    time.sleep(.02)
                else:
                    raise AssertionError((api(path+"/runs"),fixture.errors))
                prompt=active[0]["command"]
                assert prompt["command"] == command and prompt["agent_id"]==1 and prompt["isolated"]
                assert not (root/"正文.md").exists()
                api(path+f'/turns/{active[0]["id"]}/commands/{prompt["id"]}',"POST",dict(allow=mode!="denied"))
                page=wait(path)
                run=api(path+"/runs")["runs"][-1]
                assert sum(s["name"]=="run_command" for s in run["steps"])==1
                if mode=="approved":
                    assert run["status"]=="succeeded" and (root/"正文.md").read_text()=="# 标题\n一二三四，五六七八！"
                else:
                    assert run["status"]=="failed" and not (root/"正文.md").exists()
            print("PASS declarative command validation requires permission and approval, no verification side effects published")
            for mode in ("chapter","short","rework","unread","partial","unread-lead"):
                fixture.mode=mode
                setup()
                install_steps(stages)
                path=chat()
                (root/"正文.md").unlink(missing_ok=True)
                api(path+"/turns","POST",dict(message="$chapter 开始写作"))
                page=wait(path)
                run=api(path+"/runs")["runs"][-1]
                route=path+f'/runs/{run["id"]}'
                graph=api(route+"/graph")
                assert len(graph["nodes"])==3,(graph,run)
                assert all(s["worker_name"]=="作者" for s in run["steps"] if s["name"]=="check_output")
                assert [step["status"] for step in run["steps"] if step["name"]=="check_output"]==["failed","failed" if mode=="short" else "completed"],run
                assert all(step["name"]!="run_command" for step in run["steps"])
                if mode in ("unread","partial","unread-lead"):
                    assert "尚未完整读取待审文件" in page["recovery"]["error"] and not (root/"正文.md").exists(),run
                    assert graph["nodes"][2]["status"]==("completed" if mode=="unread-lead" else "failed")
                    continue
                if mode=="short":
                    assert page["recovery"]["status"]=="failed" and not (root/"正文.md").exists()
                    assert graph["nodes"][2]["status"]=="blocked"
                    continue
                if mode=="rework":
                    assert page["recovery"]["status"]=="failed" and not (root/"正文.md").exists()
                    count=fixture.fixed_calls
                    retry=dict(id=1,revision=graph["nodes"][0]["revision"],feedback="REWORK_NOW")
                    api(route+"/resume","POST",dict(rework=dict(retry,revision=-1)),fail=True)
                    api(route+"/resume","POST",dict(rework=retry))
                    page=wait(path)
                    updated=api(route+"/graph")
                    assert [n["attempt"] for n in updated["nodes"]]==[2,1,2],updated
                    assert fixture.fixed_calls==count
                assert page["messages"][-1]["content"]=="DELIVERED", page
                assert page["messages"][0]["collaboration"]["temporary"]==2
                assert (root/"正文.md").read_text()=="# 标题\n一二三四，五六七八！"
                if mode=="chapter":
                    draft=api(route+"/skill?format=workflow")
                    assert "validators" in draft["body"] and "min_han" not in draft["body"]
                    assert "一二三四" not in draft["body"]
                    promote=route+"/graph/1/promote"
                    data=dict(name="Saved writer",revision=graph["nodes"][0]["revision"])
                    api(route+"/graph/2/promote","POST",data,fail=True)
                    api(chat()+f'/runs/{run["id"]}/graph/1/promote',"POST",data,fail=True)
                    agent=api(promote,"POST",data)
                    assert api(promote,"POST",data)["id"]==agent["id"]
                    assert agent["model"]=="writer" and not agent["memory"] and not agent["instructions"]
                    assert agent["preferences"]["skills"]==["base","writer"]
                    assert agent["preferences"]["skill_mode"]=="pinned"
                    assert not api("agents/"+str(agent["id"])+"/tools")["read_file"]
                    assert len(api("agents")["agents"])==count_before+1
            print("PASS skill workflow, title/length, bounded revision, targeted rework, promotion")
            print("PASS each reviewer and the lead must read the complete checked file before approval")
            for mode in ("auto-pass","auto-two","auto-blind","auto-conflict","auto-fake","auto-limit","auto-deny","auto-no-edit","auto-pause"):
                fixture.mode=mode
                setup(git_worktrees=mode=="auto-pass")
                checked=dict(author,check=dict(author["check"],review_revisions=2 if mode=="auto-two" else 1))
                independent = mode in ("auto-blind","auto-conflict","auto-fake")
                first = dict(stages[2],temporary=dict(role="审查员", independent_review=independent))
                other = dict(stages[2],temporary=dict(role="复审查员", independent_review=independent),parallel=True)
                install_steps([checked,stages[1],first,other])
                path=chat()
                (root/"正文.md").unlink(missing_ok=True)
                api(path+"/turns","POST",dict(message="$chapter 复审"))
                if mode=="auto-pause":
                    assert fixture.started.wait(6),fixture.errors
                    summary=api(path+"/progress")["turns"][0]["collaboration"]
                    assert summary["revising"] and not (root/"正文.md").exists()
                    route=path+f'/runs/{summary["id"]}'
                    api(route+"/pause","POST",{})
                    fixture.hold.set()
                    assert wait(path)["recovery"]["status"]=="paused"
                    api(route+"/resume","POST",{})
                page=wait(path)
                fixture.hold.clear()
                fixture.started.clear()
                run=api(path+"/runs")["runs"][-1]
                graph=api(path+f'/runs/{run["id"]}/graph')["nodes"]
                attempts=[n["attempt"] for n in graph]
                veto = mode in ("auto-deny","auto-conflict","auto-fake")
                expected=[1,1,1,1] if veto else {"auto-no-edit":[2,1,1,1],"auto-pause":[3,1,2,2],"auto-two":[3,1,3,3]}.get(mode,[2,1,2,2])
                assert attempts==expected,(mode,attempts,run.get("error"))
                assert not graph[0]["feedback"], graph[0]["feedback"]
                rounds = 0 if veto else 2 if mode=="auto-two" else 1
                assert sum(s["name"]=="revise_and_review" for s in run["steps"])==rounds
                if mode=="auto-blind":
                    assert all("『一二三四，五六七八！』" in n["history"][-1]["answer"] for n in graph[2:])
                if mode=="auto-fake":
                    assert "未找到原文编号" in run["error"]
                    assert sum(s["name"]=="record_evidence" for s in run["steps"])==6
                if mode=="auto-conflict":
                    assert "独立审查已记录冲突" in run["error"]
                if mode in ("auto-pass","auto-blind","auto-pause","auto-two"):
                    assert run["status"]=="succeeded" and len(page["messages"])==2,run.get("error")
                    title = "终稿" if mode=="auto-two" else "新标题"
                    assert (root/"正文.md").read_text()==f"# {title}\n一二三四，五六七八！"
                else:
                    assert page["recovery"] and not (root/"正文.md").exists()
            print("PASS review-driven edit, draft retention, independent branch reuse, double review, explicit veto and retry limits")
            print("PASS only current review advice follows its draft, separate from instructions and user feedback")
            print("PASS independent reviewers see the file and own prior verdict without upstream answers")
            print("PASS check literal evidence, bound quote retries, and refuse approval despite reported conflicts")
            install_steps(stages)
            fixture.mode = "local"
            for empty, limit in [(None,0), (None,1), ("once",0), ("once",1), ("always",1)]:
                fixture.local.clear()
                fixture.empty_reply = empty
                (root/"local.md").unlink(missing_ok=True)
                local = dict(author,temporary=dict(role="本机作者",model="omlx/local"),
                             check=dict(author["check"],path="local.md",max_revisions=limit))
                setup(temporary_models=["omlx/local"],workflow=[local])
                path=chat()
                api(path+"/turns","POST",dict(message="local truncation",workflow=True))
                page=wait(path)
                assert not (root/"discard.md").exists()
                if limit and empty != "always":
                    assert (root/"local.md").exists() and len(fixture.local)==3, page
                    report=json.loads(fixture.local[-1]["messages"][-1]["content"])
                    assert report["check_passed"] and "8 个匹配字符" in report["check"]
                    assert len(page["messages"])==2 and page["messages"][-1]["content"]=="DELIVERED"
                else:
                    assert len(fixture.local)==limit+1 and not (root/"local.md").exists()
                    assert ("模型没有返回" if empty else "length") in page["recovery"]["error"]
            fixture.empty_reply = None
            print("PASS discard empty or truncated oMLX calls, enforce revision budget and return actual counts")
            fixture.mode="revoke_before_publish"
            setup()
            path=chat()
            (root/"正文.md").unlink(missing_ok=True)
            api(path+"/turns","POST",dict(message="$chapter 合并前撤销"))
            assert fixture.started.wait(6), fixture.errors
            setup(skill_mode="selected",skills=["chapter","base"])
            fixture.hold.set()
            assert wait(path)["progress"]["last_failure"] and not (root/"正文.md").exists()
            fixture.started.clear()
            fixture.hold.clear()
            print("PASS role skill revoked at publication")
            setup()
            fixture.mode="bad"
            install_steps([single], "nested")
            skill("indirect","---\nrequires: [nested]\n---\nrole")
            for bad in [dict(single,agent_id=member),dict(single,temporary=dict(role,model="member")),
                        dict(single,temporary=dict(role,skills=["nested"])),
                        dict(single,temporary=dict(role,skills=["indirect"])),
                        dict(author,temporary=dict(role,step_limit=1)),
                        dict(author,check=dict(author["check"],review_revisions=3)),
                        dict(author,temporary=dict(role,mcp=True),check=dict(author["check"],review_revisions=1)),
                        dict(single,temporary=dict(role,skills=["missing"])),dict(single,temporary=dict(role,mcp=True)),
                        dict(single,temporary=dict(role,commands=True)),dict(single,temporary=dict(role,independent_review=True)),
                        dict(author,check=dict(path="../secret")),
                        dict(single,depends_on=[2]),dict(member="absent",task="x",read_only=True),dict(single,workspace_id=99)]:
                fixture.requests.clear()
                install_steps([dict(peer,parallel=False),bad])
                path=chat()
                api(path+"/turns","POST",dict(message="$chapter"))
                assert wait(path)["progress"]["last_failure"] and not fixture.requests, (bad,fixture.requests)
            member_tools=f"agents/{member}/tools"
            api(member_tools,"PUT",dict(api(member_tools),read_file=False,write_file=False,run_command=False))
            for reviewer,reason in [
                (dict(peer,parallel=False),"读取待审文件的权限"),
                (dict(single,temporary=dict(role="终审",step_limit=1)),"提交裁决两步"),
                (dict(single,temporary=dict(role="终审",step_limit=2,independent_review=True)),"取证和裁决三步"),
            ]:
                install_steps([author,dict(single,temporary=dict(role="传递",context_only=True)),reviewer])
                path=chat()
                api(path+"/turns","POST",dict(message="$chapter"))
                assert wait(path)["progress"]["last_failure"] and not fixture.requests
                assert reason in api(path+"/runs")["runs"][-1]["error"]
            print("PASS reviewer permissions and step limits checked before any model request")
            install_steps([single])
            setup(allow_temporary=False)
            path=chat()
            api(path+"/turns","POST",dict(message="$chapter"))
            assert wait(path)["progress"]["last_failure"] and not fixture.requests
            setup(skill_mode="selected",skills=["chapter"])
            path=chat()
            api(path+"/turns","POST",dict(message="$chapter"))
            assert wait(path)["progress"]["last_failure"] and not fixture.requests
            print("PASS plan preflight, forbidden skill/model/role/commands/MCP, invalid dependencies")
            servers="agents/1/mcp/servers"
            config=dict(type="stdio",command=sys.executable,profile_key="a"*32,
                        args=[str(Path(__file__).resolve().parents[3]/"crates/dogo-mcp/examples/mcp_demo.py")])
            binding=api(servers,"POST",dict(config,name="local"))["servers"][0]
            handle=servers+"/"+str(binding["id"])
            api(handle+"/tools","PATCH",dict(revision=binding["revision"],tools={"mcp__local__demo_code":True}))
            execution="agents/1/execution"
            for agent_opt,role_opt in [(False,True),(True,False),(True,True)]:
                api(execution,"PUT",dict(api(execution)["rules"],child_mcp=agent_opt,child_commands=agent_opt))
                fixture.mode="tools" if agent_opt and role_opt else "no-tools"
                path=chat()
                setup(workflow=[dict(single,temporary=dict(role,mcp=role_opt,commands=role_opt,model="writer"),read_only=False)])
                api(path+"/turns","POST",dict(message="tools",workflow=True))
                if fixture.mode=="tools":
                    for _ in range(220):
                        active=api(path+"/progress")["turns"]
                        if active and active[0].get("command",{}).get("pending"):
                            break
                        time.sleep(.02)
                    else:
                        raise AssertionError((fixture.errors,active))
                    cmd=active[0]["command"]
                    assert cmd["command"]=="printf temporary-check" and cmd["isolated"]
                    assert cmd["agent_id"]==1 and cmd["temporary_role"]=="作者" and cmd["model"]=="writer"
                    assert api("activity")["tasks"][0]["pending"]
                    api(path+f'/turns/{active[0]["id"]}/commands/{cmd["id"]}',"POST",dict(allow=True,scope="once"))
                assert wait(path)["messages"][-1]["content"]=="DELIVERED"
                if fixture.mode=="tools":
                    steps = api(path+"/runs")["runs"][-1]["steps"]
                    assert [s["status"] for s in steps if s["name"]=="summary_blocked"] == ["not_executed"]
                    assert sum(s["name"]=="mcp__local__demo_code" for s in steps) == 1
                    assert not (root/"outside.md").exists() and not any(s["name"]=="write_file" for s in steps)
            print("PASS MCP and sandbox command require both grants, approval shows the temporary actor and model")
            print("PASS summary blocks a repeated MCP call and an out-of-scope write in the same batch")
            fixture.mode="revoked"
            setup(workflow=[dict(single,read_only=False)])
            path=chat()
            api(path+"/turns","POST",dict(message="revocation",workflow=True))
            assert fixture.started.wait(6)
            assert api(path+"/progress")["turns"][0]["collaboration"]["temporary"]==1
            setup(allow_temporary=False)
            fixture.hold.set()
            assert wait(path)["progress"]["last_failure"] and not (root/"forbidden.md").exists()
            print("PASS role revocation during inference")

            setup(step_limit=60)
            fixture.mode = "bundled"
            output = root/"正文.md"
            output.unlink(missing_ok=True)
            writing = Path(__file__).resolve().parents[3] / "extensions/writing"
            if (writing / "extension.json").is_file():
                for key, count, ending in [("novel-chapter", 8, "最后一段"), ("novel-revise", 3, "改稿完成")]:
                    template = writing / key / "SKILL.md"
                    skill(key, template.read_text())
                    route = chat()
                    api(route+"/turns", "POST", dict(message=f"${key} 验证交付"))
                    page = wait(route)
                    run = api(route+"/runs")["runs"][-1]
                    assert run["status"] == "succeeded", (run.get("error"), fixture.errors)
                    assert page["messages"][0]["collaboration"]["done"] == count
                    assert page["messages"][-1]["content"] == "DELIVERED"
                    names = [s["name"] for s in run["steps"] if s["status"] == "completed"]
                    assert names.count("record_evidence") == 2 and names.count("review_changes") == 3, names
                    text = output.read_text()
                    assert text.startswith("# 编辑稿\n") and text.endswith(ending)
                    assert [text.count(ch) for ch in "甲乙丙"] == [1100, 1000, 1100]
                print("PASS bundled 8-stage chapter and 3-stage revision with actual file checks and independent evidence")

                fixture.mode = "bundled-noop"
                route = chat()
                api(route+"/turns", "POST", dict(message="$novel-revise 请改指定一处"))
                wait(route)
                run = api(route+"/runs")["runs"][-1]
                assert run["status"] == "failed" and "基线相同" in run["error"], (run["status"], run.get("error"), fixture.errors)
                assert output.read_text() == text
                assert not any(step["name"] == "record_evidence" for step in run["steps"])
                print("PASS unchanged revision rejected before independent evidence or writeback")
            else:
                print("SKIP optional writing templates (extension not bundled)")

            # The generic file_changed test also runs without any optional templates.
            text = "# 测试稿\n改稿完成"
            output.write_text(text)
            # Both stages change their own inputs, but the second cancels the first.
            fixture.mode = "bundled"
            install_steps([dict(temporary=dict(role=name), task="edit", read_only=False,
                                check=dict(path="正文.md", validators=[dict(kind="file_changed")]))
                           for name in ["初次编辑", "还原编辑"]], key="reverted")
            route = chat()
            api(route+"/turns", "POST", dict(message="$reverted 测试最终检查"))
            wait(route)
            run = api(route+"/runs")["runs"][-1]
            assert run["status"] == "failed" and "合并后检查未通过" in run["error"], (run.get("error"), fixture.errors)
            assert "基线相同" in run["error"] and output.read_text() == text
            assert sum(s["name"] == "check_output" and s["status"] == "completed" for s in run["steps"]) == 2
            print("PASS final file_changed rejects a later step reverting an accepted edit")

            fixture.mode = "local-evidence"
            for empty, limit, total, expected in [
                ("once", 4, 16, 4), ("always", 6, 16, 3),
                ("once", 3, 16, 2), ("once", 6, 6, 2),
            ]:
                fixture.local.clear()
                fixture.empty_reply = empty
                output.unlink(missing_ok=True)
                writer = dict(temporary=dict(role="开篇作者"), task="write", read_only=False,
                              check=dict(path="正文.md"))
                reviewer = dict(temporary=dict(role="复核", model="omlx/local", step_limit=limit,
                                               independent_review=True), task="review", read_only=True)
                setup(temporary_models=["omlx/local"], workflow=[writer, reviewer], step_limit=total)
                route = chat()
                api(route+"/turns", "POST", dict(message="复核前文", workflow=True))
                wait(route)
                run = api(route+"/runs")["runs"][-1]
                assert len(fixture.local) == expected, (run.get("error"), len(fixture.local), fixture.errors)
                if expected == 4:
                    assert "上次取证" in fixture.local[2]["messages"][-1]["content"]
                    assert run["status"] == "succeeded" and output.exists(), (run.get("error"), fixture.errors)
                    assert sum(s["name"] == "record_evidence" and s["status"] == "completed" for s in run["steps"]) == 1
                else:
                    assert run["status"] == "failed" and "模型没有返回" in run["error"] and not output.exists()
            print("PASS local evidence recovery retains the verdict slot, retries once at most and never assumes approval")
        finally:
            fixture.hold.set()
            proc.stdin.close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1",0), HybridModel) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        server.scenario=Hybrid()
        run(str(Path(sys.argv[1]).resolve()),Path(tmp).resolve(),server,server.scenario)
        server.shutdown()
