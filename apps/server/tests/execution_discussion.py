"""回环模型同步控制执行、讨论和交付的先后顺序，不使用真实连接。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import Model, backend, call, control, coordinator_data, say, turn, wait_for


IDEA = "architectural tangent"
DECIDE = "approved change"
FOLLOW = "another thought"
UPDATE = "apply a lower batch limit"
INITIAL = {"implementation": [{"id": "worker-1", "topic": "single file"}]}
NOTES = {"自定议题": {"open": ["idea-only"], "linked": ["worker-1"]}}
ANSWER = "tradeoffs, not adopted"


class Scenario:
    def __init__(self, case):
        self.case = case
        self.errors = []
        self.phases = []
        self.questions = []
        self.executions = 0
        self.revisits = 0
        self.started = threading.Event()
        self.release = threading.Event()
        self.in_discussion = threading.Event()
        self.release_discussion = threading.Event()
        self.replanned = threading.Event()

    def discuss(self, body, data):
        message = data["message"]
        context = data["task_context"]
        assert context["goal"] == self.case and "private-read" not in json.dumps(body)
        assert {"respond_to_discussion", "spawn_agent"} <= {tool["name"] for tool in body["tools"]}
        self.questions.append(message)
        if self.case == "invalid":
            assert context["board"] == INITIAL
            if message == IDEA:
                return [call("respond_to_discussion", "rogue", answer="rogue", reason="invalid",
                             instruction="unauthorized", board={"overwritten": True}),
                        call("write_file", "forged", path="unexpected", content="do not publish")]
            assert message == FOLLOW
            # 正文里碰巧包含 instruction 参数也不能转成操作。
            return say(json.dumps(dict(instruction="unauthorized")))
        if message == IDEA:
            assert context["board"] == INITIAL, context
            options = {"revisit_after": 1} if self.case == "revisit" else {}
            return [call("respond_to_discussion", "chat-1", answer=ANSWER,
                         reason="alternative only", board=NOTES, **options)]
        if self.case not in ("delivery-race", "direct-priority"):
            assert context["board"] == NOTES, context
            assert IDEA in json.dumps(data) and ANSWER in json.dumps(data)
        if message == FOLLOW:
            return [call("respond_to_discussion", "chat-2", answer="still considering",
                         reason="nothing to change")]
        assert message == DECIDE
        self.in_discussion.set()
        if self.case == "direct-priority":
            assert self.release_discussion.wait(12)
        return [call("respond_to_discussion", "chat-3", answer="updating plan",
                     reason="user has decided", instruction=UPDATE)]

    def coordinate(self, data):
        context, phase = data["task_context"], data["phase"]
        self.phases.append(phase)
        if context["round"] == 2:
            assert context["goal"] == "conversation\nreorganize" and not context["supplements"]
            if phase == "start":
                assert context["board"] == NOTES
                return control("organize_task", board={"decision-log": ["new note"]})
            assert phase == "report" and context["board"] == {"decision-log": ["new note"]}
            return control("organize_task", board={"later": [1, 2]}, answer="reorganized")
        if context["goal"] == "unrelated":
            assert "board" not in context and context["round"] == 1
            return say("independent")
        if context["round"] == 3:
            assert context["board"] == {"later": [1, 2]}
            return control("organize_task", board={}, answer="cleared")
        if phase == "start":
            return control("execute_agent", message="read once", board=INITIAL)
        if phase == "steer":
            wanted = "latest direction" if self.case == "direct-priority" else UPDATE
            assert len(context["supplements"]) == 1 and wanted in context["supplements"][0], context
            self.replanned.set()
            assert context["revision"] == 1 and data["result"] is None
            return control("execute_agent", message="use updated limit")
        if phase == "resume":
            assert self.case == "restart"
            assert context["board"] == NOTES and context["revision"] == 0, context
            return say("recovered")
        assert phase == "delivery", data
        if self.case == "delivery-race" and self.phases == ["start", "delivery"]:
            self.started.set()
            assert self.release.wait(12)
            return say("obsolete delivery")
        if self.case == "invalid":
            assert context["board"] == INITIAL and not context["supplements"] and context["revision"] == 0
            return say("original task completed")
        if self.case in ("conversation", "revisit"):
            assert context["revision"] == 0 and context["supplements"] == []
            assert context["board"] == NOTES, context
            return say("unchanged delivery")
        if self.case == "restart":
            assert context["board"] == NOTES
            return say("recovered")
        assert data["result"] == "corrected" and context["revision"] == 1
        return say("updated delivery")

    def respond(self, body):
        prompt = body["instructions"]
        if "DOGO_SUPERVISOR_DISCUSSION" in prompt:
            user = next(item for item in reversed(body["input"]) if item.get("role") == "user")
            return self.discuss(body, json.loads(user["content"]))
        if "DOGO_TASK_COORDINATOR" in prompt:
            return self.coordinate(coordinator_data(body))
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            wake = json.loads(body["input"][-1]["content"])
            assert self.case == "revisit" and wake["cause"] == "discussion_due", wake
            assert self.release.is_set() and self.executions == 2 and wake["batch"] == 2
            assert wake["tools"][-1]["tool"] == "read_file" and wake["tools"][-1]["status"] == "completed"
            context = wake["task_context"]
            assert context["board"] == NOTES and not context["supplements"] and context["revision"] == 0
            topic, = context["discussions"]
            assert topic["message"] == IDEA and topic["answer"] == ANSWER
            assert context["revisit_ids"] == [topic["id"]] and topic["deadline_batch"] == 2
            self.revisits += 1
            return say(json.dumps(dict(action="continue", reason="no change after the second read")))
        # 严格检查发送给执行模型的整个请求，包含系统提示与业务历史。
        assert not any(value in json.dumps(body) for value in (IDEA, ANSWER, DECIDE, FOLLOW, "idea-only")), body
        self.executions += 1
        if "use updated limit" in prompt:
            return say("corrected")
        last = body["input"][-1]
        if self.executions == 1:
            return [call("read_file", "once", path="source")]
        if self.case == "revisit" and self.executions == 3:
            assert self.revisits == 1 and last["call_id"] == "next" and last["output"] == "private-read-next"
            return say("submitted")
        assert last["type"] == "function_call_output" and last["output"] == "private-read"
        if self.case != "delivery-race":
            self.started.set()
            assert self.release.wait(12)
        if self.case == "revisit":
            assert not self.revisits
            return [call("read_file", "next", path="source-next")]
        if self.case in ("intervene", "direct-priority"):
            # 旧执行者在新指令后才返回，不能启动下一步。
            return [call("read_file", "late", path="forbidden")]
        return say("submitted")


def settled(send, chat, n):
    def received(progress):
        rows = progress["turns"][0].get("discussions", []) if progress["turns"] else []
        return len(rows) == n and all(row["status"] == "answered" for row in rows)
    return wait_for(send, chat, received)["turns"][0]["discussions"]


def exercise(send, state, chat, run):
    path = f"{chat}/turns/{run}"
    discuss = path + "/discuss"
    assert state.started.wait(8), state.errors
    active, = send(chat + "/progress")["turns"]
    assert active["id"] == run and active["can_discuss"]
    first = dict(message=IDEA, request_id="q-1")
    change = dict(message=DECIDE, request_id="q-2")
    if state.case in ("delivery-race", "direct-priority"):
        assert not send(discuss, "POST", change)["duplicate"]
        if state.case == "direct-priority":
            assert state.in_discussion.wait(8), state.errors
            send(path + "/steer", "POST", dict(message="latest direction"))
            state.release_discussion.set()
        return
    assert not send(discuss, "POST", first)["duplicate"]
    assert send(discuss, "POST", first)["duplicate"]
    send(discuss, "POST", dict(message=FOLLOW, request_id="q-1"), error=True)
    send(path + "/steer", "POST", first, error=True)
    send(discuss, "POST", dict(message="  "), error=True)
    send(discuss, "POST", dict(message=FOLLOW, images=["image"]), error=True)
    if state.case == "invalid":
        send(discuss, "POST", dict(message=FOLLOW))
        progress = wait_for(send, chat, lambda p: [row["status"] for row in
                            p["turns"][0].get("discussions", [])] == ["failed", "answered"])
        assert not progress["turns"][0].get("steering")
        return
    note, = settled(send, chat, 1)
    assert note["message"] == IDEA and note["answer"] == ANSWER and not note.get("instruction")
    assert not send(chat + "/progress")["turns"][0].get("steering")
    assert state.phases == ["start"] and state.executions == 2
    if state.case == "revisit":
        assert note["revisit_after"] == 1 and note["deadline_batch"] == 2, note
        assert not state.revisits
        return
    if state.case == "restart":
        send(f"{chat}/runs/{run}/pause", "POST")
        send(discuss, "POST", change, error=True)
    elif state.case == "conversation":
        send(discuss, "POST", dict(message=FOLLOW))
        notes = settled(send, chat, 2)
        assert notes[0] == note and notes[1]["answer"] == "still considering"
    else:
        assert not send(discuss, "POST", change)["duplicate"]
        # 旧推理保持阻塞，调度者仍应能够处理新目标并作废迟到的工具调用。
        assert state.replanned.wait(8), state.errors


def verify(send, state, chat, run, root):
    page = send(chat + "/messages?timeline=true")
    expected = {"conversation": "unchanged delivery", "revisit": "unchanged delivery", "restart": "recovered",
                "invalid": "original task completed"}
    assert page["messages"][-1]["content"] == expected.get(state.case, "updated delivery"), page
    notes = page["messages"][0]["discussions"]
    assert [n["message"] for n in notes] == state.questions
    assert "obsolete delivery" not in json.dumps(page["messages"])
    key = "q-1" if state.questions[0] == IDEA else "q-2"
    assert send(f"{chat}/turns/{run}/discuss", "POST", dict(message=state.questions[0], request_id=key))["duplicate"]
    send(f"{chat}/turns/{run}/discuss", "POST", dict(message="late"), error=True)
    with sqlite3.connect(root / "state.db") as db:
        assert db.execute("SELECT count(*) FROM runs").fetchone()[0] == 1
        records = db.execute("SELECT name,status FROM run_steps WHERE kind='tool'").fetchall()
        expected_reads = 2 if state.case == "revisit" else 1
        assert records == [("read_file", "completed")] * expected_reads, records
        if state.case == "revisit":
            # 不能提前唤醒，第二次读取落地后才能复查，而且不能触发引导、重派或重复检查。
            names = [r[0] for r in db.execute("SELECT name FROM run_steps ORDER BY id")
                     if r[0] in ("read_file", "supervisor_discussion", "supervisor_decision")]
            assert names == ["read_file", "supervisor_discussion", "read_file", "supervisor_decision"], names
        directives = db.execute("SELECT message FROM run_steering ORDER BY ordinal").fetchall()
    if state.case == "conversation":
        assert state.phases == ["start", "delivery"] and state.executions == 2
        assert state.questions == [IDEA, FOLLOW] and not directives
        # 续办只带原始任务目标，不把讨论当成执行要求。组织结构可随时替换、清空。
        assert turn(send, chat, "reorganize", task_id=run, previous_run=run) == "reorganized"
        prior = send(chat + "/messages")["latest_task"]
        assert turn(send, chat, "clear", task_id=run, previous_run=prior["run"]) == "cleared"
        assert turn(send, chat, "unrelated") == "independent"
        assert state.executions == 2
    elif state.case == "revisit":
        assert state.phases == ["start", "delivery"] and state.executions == 3 and state.revisits == 1
        assert state.questions == [IDEA] and not directives
    elif state.case == "invalid":
        assert state.phases == ["start", "delivery"] and state.executions == 2
        assert not directives and not (root / "project" / "unexpected").exists()
        assert [n["status"] for n in notes] == ["failed", "answered"]
        assert "rogue" not in notes[0]["answer"] and "unauthorized" in notes[1]["answer"]
    elif state.case == "restart":
        assert state.questions == [IDEA] and state.executions == 2 and not directives
        assert notes[0]["answer"] == ANSWER
    elif state.case == "direct-priority":
        assert directives == [("latest direction",)], directives
        assert not notes[0].get("instruction"), notes
    else:
        assert state.phases.count("steer") == 1 and state.executions == 3, state.phases
        assert len(directives) == 1 and UPDATE in directives[0][0] and UPDATE in notes[-1]["instruction"], notes
    print("PASS", state.case, state.phases, state.questions)


def trial(binary, root, server, case):
    state = server.scenario = Scenario(case)
    project = root / "project"
    project.mkdir()
    (project / "source").write_text("private-read")
    (project / "source-next").write_text("private-read-next")
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nDiscussion test")

    def serve():
        return backend(binary, root, server.server_port, "minimal", concurrency=2, supervisor=True)

    with serve() as (_, send):
        route = f"agents/{send('agents')['default_agent_id']}/tools"
        send(route, "PUT", dict(send(route), read_file=True, write_file=False))
        pid = send("projects", "POST", dict(name="data", workspace_root=str(project)))["id"]
        cid = send("conversations", "POST", dict(project_id=pid))["id"]
        chat = f"conversations/{cid}"
        run = send(chat + "/turns", "POST", dict(message=case, permission_mode="read_only"))["run_id"]
        try:
            exercise(send, state, chat, run)
        finally:
            state.release_discussion.set()
            state.release.set()
        wait_for(send, chat, lambda p: not p["turns"])
        assert not state.errors, state.errors
        if case != "restart":
            return verify(send, state, chat, run, root)
        assert send(chat + "/runs")["runs"][0]["status"] == "paused"
    with serve() as (_, send):
        send(f"{chat}/runs/{run}/resume", "POST")
        wait_for(send, chat, lambda p: not p["turns"])
        assert not state.errors, state.errors
        verify(send, state, chat, run, root)


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as model:
        threading.Thread(target=model.serve_forever, daemon=True).start()
        try:
            cases = ("conversation", "intervene", "delivery-race", "restart", "direct-priority", "invalid", "revisit")
            for case in cases:
                with tempfile.TemporaryDirectory(prefix="dogo-discussion-") as folder:
                    try:
                        trial(Path(sys.argv[1]).resolve(), Path(folder).resolve(), model, case)
                    finally:
                        assert not model.scenario.errors, model.scenario.errors
        finally:
            model.shutdown()
