"""回环调度和临时工作区。区分显式恢复旧断点与用普通新发言接续历史任务。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading

from agent_dispatch import reply, wait_discussion
from minimal_acceptance import Model, backend, call, control, coordinator_data, say, wait_for


OLD = "Inspect the first project"
REASON = "Waiting for the selected directory"
CANCEL = "Stop this unrelated question before the first token"
FRESH = "A separate question"
SECOND = "Another pending goal"
FOLLOW = "Use the newly selected directory"
STALE = "Try to select the original task again"


class Scenario:
    def __init__(self):
        self.errors = []
        self.entered = threading.Event()
        self.release = threading.Event()
        self.stale_attempts = 0
        self.executor_calls = 0

    def respond(self, body):
        if "DOGO_TASK_COORDINATOR" not in body["instructions"]:
            # 原轮只读，即使本次请求 full 也不能带回写工具。工作区则沿用本次明确选择。
            self.executor_calls += 1
            tools = {t["name"] for t in body["tools"]}
            assert "read_file" in tools and not tools.intersection({"write_file", "run_command"}), tools
            if self.executor_calls == 1:
                return [call("read_file", "verify", path="marker")]
            last = body["input"][-1]
            assert self.executor_calls == 2 and last["call_id"] == "verify" and last["output"] == "selected", last
            return say("verified")

        data = coordinator_data(body)
        context, phase = data["task_context"], data["phase"]
        goal = context["goal"]
        choices = {item["run_id"]: item for item in data.get("continuable_tasks", [])}
        if choices:
            tool, = [t for t in body["tools"] if t["name"] == "continue_task"]
            assert phase == "start" and set(tool["parameters"]["properties"]["run_id"]["enum"]) == choices.keys()
        if goal == OLD and phase == "resume":
            assert context["round"] == 1 and not context.get("continued_from") and not choices
            assert not any(t in json.dumps(body["input"]) for t in (CANCEL, FRESH))
            return say("original checkpoint resumed")
        if goal == OLD + "\n" + FOLLOW:
            origin = context["continued_from"]
            assert context["round"] == 2 and origin["run_id"] == self.old and not choices, context
            assert origin["workspace_changed"] and "actions" not in origin, origin
            assert data["permission"] == "read_only", data
            if phase == "resume":
                return control("execute_agent", message="verify the current directory", supervision="simple")
            assert phase == "delivery" and data["result"] == "verified", data
            return say("linked and verified")

        assert phase == "start" and context["round"] == 1 and not context.get("continued_from"), context
        if goal == OLD:
            assert not choices
            return control("pause_task", message=REASON)
        if goal == STALE:
            # 伪造已接续的旧编号，宿主应拒绝，并允许在独立的新任务内纠正。
            assert self.old not in choices and self.second in choices, choices
            self.stale_attempts += 1
            if self.stale_attempts == 1:
                return [call("continue_task", "stale", run_id=self.old, reason="already linked")]
            assert self.stale_attempts == 2
            return say("no repeated link")

        old = choices[self.old]
        assert old["status"] == "paused" and old["goal"] == OLD and old["paused_for"] == REASON, old
        assert old["workspace_changed"] == (goal == FOLLOW), old
        if goal == CANCEL:
            self.entered.set()
            assert self.release.wait(12)
            return say("discard this reply")
        assert self.cancelled not in choices, choices
        if goal == FRESH:
            return say("independent answer")
        if goal == SECOND:
            assert any(row["goal"] == FRESH and row["status"] == "succeeded" for row in choices.values())
            return control("pause_task", message="Waiting for a different decision")
        assert goal == FOLLOW and data["permission"] == "full", data
        assert self.old < self.second and choices[self.second]["status"] == "paused", choices
        return [call("continue_task", "choose-earliest", run_id=self.old, reason="directory supplied")]


def timeline(send, chat, expected):
    page = send(chat + "/messages?timeline=true")
    questions = [m for m in page["messages"] if m["role"] == "user"]
    assert [(m["trace_id"], m["content"]) for m in questions] == expected, questions
    return {m["trace_id"]: m for m in questions}


def exercise(send, chat, state, first, selected, explicit):
    def submit(message, workspace=first, mode="read_only", status="succeeded"):
        run = send(chat + "/turns", "POST", dict(message=message, workspace_id=workspace,
                                                  permission_mode=mode))["run_id"]
        if status == "cancelled":
            try:
                assert state.entered.wait(6), state.errors
                send(f"{chat}/turns/{run}", "DELETE")
            finally:
                state.release.set()
        wait_for(send, chat, lambda p: not p["turns"])
        assert not state.errors, state.errors
        record = send(chat + "/runs")["runs"][-1]
        assert record["id"] == run and record["status"] == status, record
        return run

    state.old = submit(OLD, status="paused")
    state.cancelled = submit(CANCEL, status="cancelled")
    expected = [(state.old, OLD), (state.cancelled, CANCEL)]
    rows = timeline(send, chat, expected)
    assert rows[state.old]["paused_turn"]["task"]["pause_reason"] == REASON
    assert rows[state.old]["paused_turn"]["can_resume"] is True
    stopped = send(chat + "/messages?timeline=true")["messages"][-1]
    assert stopped["status"] == "cancelled" and stopped["content"] == "", stopped
    fresh = submit(FRESH)
    expected.append((fresh, FRESH))
    rows = timeline(send, chat, expected)
    assert rows[state.old]["paused_turn"]["can_resume"] and not rows[fresh].get("continued_from")
    assert send(chat + "/messages")["latest_task"]["id"] == fresh
    resume = f"{chat}/runs/{state.old}/resume"
    if explicit:
        # 真正恢复原编号。后面的消息不能进入旧上下文，公开记录仍保留在原位置。
        assert send(resume, "POST")["run_id"] == state.old
        wait_for(send, chat, lambda p: not p["turns"])
        assert not state.errors, state.errors
        rows = timeline(send, chat, expected[1:] + [expected[0]])
        assert all(rows[r]["question_position"] == pos for r, pos in ((state.cancelled, 0), (fresh, 2)))
        assert not rows[state.old].get("paused_turn") and state.executor_calls == 0
        assert send(chat + "/messages")["messages"][-1]["content"] == "original checkpoint resumed"
        return

    state.second = submit(SECOND, status="paused")
    follow = submit(FOLLOW, selected, "full")
    expected.extend([(state.second, SECOND), (follow, FOLLOW)])
    rows = timeline(send, chat, expected)
    old = rows[state.old]["paused_turn"]
    assert old["continued_by"] == follow and old["task"]["pause_reason"] == REASON, old
    assert not old["can_resume"] and rows[state.second]["paused_turn"]["can_resume"]
    assert rows[follow]["continued_from"] == state.old and state.executor_calls == 2
    task = send(chat + "/messages")["latest_task"]
    assert task["id"] == state.old and task["run"] == follow and task["round"] == 2, task
    assert task["permission_mode"] == task["effective_mode"] == "read_only", task
    send(resume, "POST", error=True)
    stale = submit(STALE, selected)
    assert state.stale_attempts == 2 and send(chat + "/messages")["latest_task"]["id"] == stale
    rows = timeline(send, chat, expected + [(stale, STALE)])
    assert rows[state.old]["paused_turn"]["continued_by"] == follow and not rows[stale].get("continued_from")


class ConcurrentDiscussion(Scenario):
    def respond(self, body):
        prompt = body["instructions"]
        if "DOGO_DISCUSSION_AGENT" in prompt:
            return say(json.dumps(dict(report="checked", blocked=False)))
        if "DOGO_SUPERVISOR_DISCUSSION" in prompt:
            data = json.loads(body["input"][-1]["content"])
            if data["phase"] == "agent_result":
                assert data["agent_results"][0]["status"] == "completed"
                return reply("done")
            assert data["phase"] != "action_result", data
            return [call("spawn_agent", "check", message="check separately", reason="independent review")]
        data = coordinator_data(body)
        if data["task_context"]["goal"] == "current only":
            assert "continuable_tasks" not in data and OLD not in json.dumps(body["input"])
            return say("no prior data")
        if data["task_context"]["goal"] == OLD:
            return control("pause_task", message=REASON)
        assert data["phase"] == "start" and data["task_context"]["round"] == 1
        if not self.entered.is_set():
            assert data["continuable_tasks"][0]["run_id"] == self.old
            self.entered.set()
            assert self.release.wait(12)
            return control("continue_task", run_id=self.old)
        assert not data.get("continuable_tasks")
        assert data["task_context"]["discussions"][-1]["answer"] == "done"
        return say("reconsidered")


def discussion_during_selection(send, chat, state):
    # 第一轮调度给出接续选择时，讨论已在本轮独立完成。应刷新调度，不能用过期选择改掉任务归属。
    def submit(text):
        return send(chat + "/turns", "POST", dict(message=text, permission_mode="read_only"))["run_id"]

    state.old = submit(OLD)
    wait_for(send, chat, lambda p: not p["turns"])
    new = submit(FOLLOW)
    try:
        assert state.entered.wait(6), state.errors
        send(f"{chat}/turns/{new}/discuss", "POST", dict(message="another question"))
        wait_discussion(send, chat, "another question", lambda item: item["status"] == "answered")
    finally:
        state.release.set()
    wait_for(send, chat, lambda p: not p["turns"])
    assert not state.errors, state.errors
    page = send(chat + "/messages?timeline=true")
    assert page["latest_task"]["id"] == new and page["messages"][-1]["content"] == "reconsidered", page
    assert page["messages"][0]["paused_turn"]["can_resume"]


def trial(binary, root, server):
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nPaused task fixture")
    for name in ("first", "selected"):
        (root / name).mkdir()
        (root / name / "marker").write_text(name)
    with backend(binary, root, server.server_port, "minimal", supervisor=True) as (_, send):
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True, write_file=True))
        pid = send("projects", "POST", dict(name="fixture", workspace_root=str(root / "first")))["id"]
        spaces = f"projects/{pid}/workspaces"
        first = send(spaces)["default_workspace_id"]
        selected = send(spaces, "POST", dict(root=str(root / "selected")))["id"]
        for explicit in (True, False):
            server.scenario = state = Scenario()
            chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
            try:
                exercise(send, chat, state, first, selected, explicit)
            finally:
                state.release.set()
                assert not state.errors, state.errors
        server.scenario = state = ConcurrentDiscussion()
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        discussion_during_selection(send, chat, state)
        agent = tools.removesuffix("/tools")
        current = send(agent)
        send(agent, "PUT", dict(current, preferences=dict(current["preferences"], history_mode="current")))
        send(chat + "/turns", "POST", dict(message="current only", permission_mode="read_only"))
        wait_for(send, chat, lambda p: not p["turns"])
        assert not state.errors, state.errors
        assert send(chat + "/messages")["messages"][-1]["content"] == "no prior data"
    print("PASS paused history, isolated resume, selected continuation, permissions and stale target")


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            with tempfile.TemporaryDirectory(prefix="dogo-paused-") as folder:
                trial(Path(sys.argv[1]).resolve(), Path(folder).resolve(), server)
        finally:
            server.shutdown()
