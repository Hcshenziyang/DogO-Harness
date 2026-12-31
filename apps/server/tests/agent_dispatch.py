"""回环模型验证运行中独立派工、控制隔离和交付竞态。没有外部模型连接。"""
from contextlib import closing
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time

from minimal_acceptance import Model, backend, call, control, coordinator_data, say, wait_for


QUESTION = "Which functions are defined?"
PRIMARY = "private-main-body"
SIDE = "private-side-body"
ASSIGNMENT = "Inspect function definitions"
RESULT = "alpha, beta"
CHANGE_MAIN = ("main-steer", "direct-steer", "direct-report")


def reply(answer):
    return [call("respond_to_discussion", "answer", answer=answer, reason="separate question")]


class Dispatch:
    def __init__(self, case):
        self.case = case
        self.errors = []
        self.phases = []
        self.main_calls = 0
        self.side_calls = 0
        self.worker = None
        self.a_running = threading.Event()
        self.b_running = threading.Event()
        self.b_resumed = threading.Event()
        self.b_updated = threading.Event()
        self.release_main = threading.Event()
        self.release_side = threading.Event()
        self.returned = threading.Event()
        self.release_report = threading.Event()
        self.agent_results = 0
        self.replanned = threading.Event()

    def discuss(self, body, data):
        tools = {t["name"] for t in body["tools"]}
        assert {"spawn_agent", "respond_to_discussion"} <= tools
        if data["phase"] == "agent_result":
            result, = data["agent_results"]
            if self.case == "forged":
                self.worker = result["id"]
            assert str(result["id"]) == str(self.worker), data
            self.agent_results += 1
            self.returned.set()
            if self.case == "direct-report":
                assert self.release_report.wait(20)
            if self.case == "whole-stop":
                assert result["status"] == "interrupted", result
                return reply("interrupted")
            if self.case in ("control", "forged"):
                assert result["status"] in ("stopped", "failed") or result.get("blocked"), data
                return reply("unavailable")
            assert result["report"] == "two declarations" and result["items"] == ["alpha", "beta"], result
            assert not result["blocked"] and result["status"] == "completed", result
            return reply(RESULT)
        if data["phase"] == "action_result":
            assert data.get("receipt"), data
            if self.case == "forbidden":
                assert data["receipt"]["status"] == "rejected" and data["receipt"]["executed"] is False
                return reply("rejected")
            return reply("received")
        question = data["message"]
        if question == QUESTION:
            assert self.worker is None, data
            mode = "workspace" if self.case == "forbidden" else "read_only"
            return [call("spawn_agent", "new", message=ASSIGNMENT, mode=mode, batches=5,
                         reason="no dependency on the ongoing change")]
        if question == "adjust the main work":
            return [call("update_assignment", "change-main", agent_id="main", message="updated main goal",
                         reason="main task changed", answer="changed only the main goal")]
        if question == "another question":
            return reply("available while both workers run")
        assert question in ("pause_agent", "resume_agent", "update_assignment", "stop_agent",
                            "send_message", "request_report"), question
        assert question in tools, tools
        assert str(self.worker) in json.dumps(data["agents"]), data
        args = dict(agent_id=str(self.worker), reason="directed control")
        if question in ("update_assignment", "send_message"):
            args["message"] = "new constraint" if question == "update_assignment" else "background note"
        return [call(question, "directed", **args)]

    def independent(self, body):
        items = body["input"]
        assert PRIMARY not in json.dumps(body)
        assert {t["name"] for t in body["tools"]} <= {"read_file", "search_files", "load_skill", "git_query"}
        assert json.loads(items[0]["content"])["check"] == ASSIGNMENT, items
        self.side_calls += 1
        if self.case == "forged":
            return [call("write_file", "invalid", path="forbidden", content="no")]
        if self.side_calls == 1:
            return [call("read_file", "side", path="query.sql")]
        updated = "new constraint" in json.dumps(items)
        assert (SIDE in json.dumps(items)) != updated, "执行目标变更后不得重放旧的工具正文"
        if self.side_calls == 2:
            self.b_running.set()
        if self.case == "control" and self.side_calls > 2:
            self.b_resumed.set()
            if updated:
                assert "background note" in json.dumps(items)
                self.b_updated.set()
        assert self.release_side.wait(20), self.case
        return say(json.dumps(dict(report="two declarations", blocked=False, items=["alpha", "beta"])))

    def respond(self, body):
        prompt = body["instructions"]
        if "DOGO_DISCUSSION_AGENT" in prompt:
            return self.independent(body)
        if "DOGO_SUPERVISOR_DISCUSSION" in prompt or "DOGO_TASK_COORDINATOR" in prompt:
            assert PRIMARY not in json.dumps(body) and SIDE not in json.dumps(body)
        if "DOGO_SUPERVISOR_DISCUSSION" in prompt:
            data = json.loads(next(item["content"] for item in reversed(body["input"]) if item["role"] == "user"))
            return self.discuss(body, data)
        if "DOGO_TASK_COORDINATOR" in prompt:
            data = coordinator_data(body)
            self.phases.append(data["phase"])
            if data["phase"] == "start":
                return control("execute_agent", message="check one file")
            if data["phase"] == "resume":
                assert self.case == "whole-stop" and data["result"] is None, data
                return say("main delivered")
            if data["phase"] == "steer":
                assert self.case in CHANGE_MAIN and data["task_context"]["revision"] == 1
                return control("execute_agent", message="revised main assignment")
            assert data["phase"] == "delivery" and data["result"] == "main still intact", data
            assert data["task_context"]["revision"] == int(self.case in CHANGE_MAIN)
            return say("main delivered")
        assert "DOGO_SUPERVISOR_DECISION" not in prompt, prompt
        assert not any(s in json.dumps(body) for s in (SIDE, QUESTION, ASSIGNMENT, "new constraint"))
        self.main_calls += 1
        if self.main_calls == 1:
            return [call("read_file", "main", path="primary")]
        if self.main_calls == 3 and self.case in CHANGE_MAIN:
            assert "revised main assignment" in prompt
            self.replanned.set()
        else:
            assert self.main_calls == 2 and body["input"][-1]["output"] == PRIMARY, body["input"]
            self.a_running.set()
        assert self.release_main.wait(20), self.case
        return say("main still intact")


def wait_discussion(send, chat, text, predicate):
    def visible(progress):
        if not progress["turns"]:
            raise AssertionError("受理的问题尚未答复，任务已提前结束")
        return any(row["message"] == text and predicate(row)
                   for row in progress["turns"][0].get("discussions", []))
    turn = wait_for(send, chat, visible)["turns"][0]
    assert not turn.get("steering"), turn
    return next(row for row in turn["discussions"] if row["message"] == text)


def exercise(send, chat, run, state, db):
    path = f"{chat}/turns/{run}/discuss"

    def post(text):
        send(path, "POST", dict(message=text))
        return wait_discussion(send, chat, text, lambda row: row["status"] == "answered")

    assert state.a_running.wait(8), state.errors
    first = dict(message=QUESTION, request_id="side-request")
    assert not send(path, "POST", first)["duplicate"]
    assert send(path, "POST", first)["duplicate"]
    if state.case in ("forbidden", "forged"):
        wait_discussion(send, chat, QUESTION, lambda row: row["status"] in ("answered", "failed"))
        return
    assert state.b_running.wait(8), state.errors
    item = wait_discussion(send, chat, QUESTION, lambda row: row.get("agents"))
    assert item["status"] == "pending", item
    agent, = item["agents"]
    state.worker = agent["id"]
    assert agent["status"] == "running" and agent["message"] == ASSIGNMENT
    if state.case == "whole-stop":
        send(f"{chat}/turns/{run}", "DELETE")
        wait_for(send, chat, lambda progress: not progress["turns"])
        assert db.execute("SELECT status FROM runs").fetchone()[0] == "cancelled"
        assert db.execute("SELECT status FROM discussion_agents").fetchone()[0] == "interrupted"
        assert not db.execute("SELECT 1 FROM run_steps WHERE status='started'").fetchone()
        assert not state.returned.is_set()
        return
    if state.case in CHANGE_MAIN:
        # 只有主执行目标改变。在途的独立推理和正在整理的独立答复均不能丢失或重复执行。
        if state.case == "main-steer":
            send(path, "POST", dict(message="adjust the main work"))
        else:
            if state.case == "direct-report":
                state.release_side.set()
                assert state.returned.wait(8), state.errors
            target = f"{chat}/turns/{run}/steer"
            change = dict(message="updated main goal", request_id="explicit-change")
            assert not send(target, "POST", change)["duplicate"]
            assert send(target, "POST", change)["duplicate"]
            state.release_report.set()
        assert state.replanned.wait(8), state.errors
        expected = "completed" if state.case == "direct-report" else "running"
        assert db.execute("SELECT status FROM discussion_agents").fetchone()[0] == expected
        state.release_side.set()
        assert state.returned.wait(8), state.errors
        return
    if state.case == "main-first":
        state.release_main.set()
        # 主执行请求完成后仍能提交 B 的结果。若先行发布，讨论会丢失或不得不重跑。
        end = time.monotonic() + 5
        while time.monotonic() < end:
            if db.execute("SELECT count(*) FROM run_steps WHERE kind='model' AND status='completed'").fetchone()[0] == 2:
                break
            time.sleep(.025)
        else:
            raise AssertionError("主线推理未完成")
        assert db.execute("SELECT status FROM runs WHERE id=?", (run,)).fetchone()[0] == "running"
        state.release_side.set()
        return
    if state.case == "control":
        assert post("another question")["answer"] == "available while both workers run"
        post("pause_agent")
        wait_discussion(send, chat, QUESTION, lambda row: row["agents"][0]["status"] == "paused")
        post("request_report")
        post("resume_agent")
        assert state.b_resumed.wait(8), state.errors
        post("send_message")
        post("update_assignment")
        assert state.b_updated.wait(8), state.errors
        post("stop_agent")
    else:
        state.release_side.set()
    row = wait_discussion(send, chat, QUESTION, lambda item: item["status"] == "answered")
    assert row["agents"][0]["status"] == ("stopped" if state.case == "control" else "completed")
    assert not state.release_main.is_set() and state.phases == ["start"]


def verify(send, chat, run, state, db):
    history = send(chat + "/messages?timeline=true")
    assert history["messages"][-1]["content"] == "main delivered", history
    entries = history["messages"][0]["discussions"]
    assert PRIMARY not in json.dumps(history["messages"]) and SIDE not in json.dumps(history["messages"])
    assert entries[0]["message"] == QUESTION and entries[0]["status"] in ("answered", "failed")
    assert db.execute("SELECT count(*) FROM runs").fetchone()[0] == 1
    directives = db.execute("SELECT message FROM run_steering").fetchall()
    interrupted = db.execute("SELECT status FROM run_steps WHERE kind='model' AND status!='completed'").fetchall()
    if state.case in CHANGE_MAIN:
        assert state.side_calls == 2 and state.agent_results == 1, (state.side_calls, state.agent_results)
        if state.case != "main-steer":
            assert directives == [("updated main goal",)]
            assert len(entries) == 1 and not entries[0].get("superseded")
        assert state.phases == ["start", "steer", "delivery"] and state.main_calls == 3
        assert len(directives) == 1 and "updated main goal" in directives[0][0]
        assert interrupted == [("interrupted",)], interrupted
    elif state.case == "whole-stop":
        assert state.phases == ["start", "resume"] and state.main_calls == state.side_calls == 2
        assert not directives and state.agent_results == 1
        assert db.execute("SELECT count(*) FROM run_steps WHERE kind='tool'").fetchone()[0] == 2
    else:
        assert state.phases == ["start", "delivery"] and state.main_calls == 2
        assert not directives and not interrupted
    assert not db.execute("SELECT 1 FROM run_steps WHERE kind='tool' AND name='write_file' AND status='completed'").fetchone()
    if state.case == "forbidden":
        assert not state.side_calls and not entries[0].get("agents"), "低权限任务不应直接获得高权限"
        assert entries[0].get("answer") == "rejected"
        assert not db.execute("SELECT 1 FROM discussion_agents").fetchone()
    elif state.case == "forged":
        assert state.side_calls and entries[0]["agents"][0]["status"] == "failed"
    else:
        worker, = db.execute("SELECT id,status FROM discussion_agents WHERE run_id=?", (run,)).fetchall()
        assert worker[0] == state.worker
        links = db.execute("""SELECT t.name, json_extract(s.detail,'$.agent_id')
                              FROM run_steps t JOIN run_steps s ON t.worker_step=s.id
                              WHERE s.name='supervisor_assignment' AND t.kind='tool'""").fetchall()
        assert len(links) == 1 and links[0][0] == "read_file" and str(links[0][1]) == str(state.worker), links
        if state.case == "control":
            assert worker[1] == "stopped"
        elif state.case == "whole-stop":
            assert worker[1] == "interrupted" and entries[0]["answer"] == "interrupted"
        else:
            assert state.returned.is_set() and worker[1] == "completed" and entries[0]["answer"] == RESULT
    print("PASS same-run dispatch", state.case, flush=True)


def trial(binary, root, server, case):
    state = server.scenario = Dispatch(case)
    workspace = root / "project"
    workspace.mkdir()
    (workspace / "primary").write_text(PRIMARY)
    (workspace / "query.sql").write_text(f"function alpha()\nfunction beta()\n-- {SIDE}")
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nDispatch test")
    with backend(binary, root, server.server_port, "minimal", supervisor=True, concurrency=3) as (_, send):
        route = f"agents/{send('agents')['default_agent_id']}/tools"
        send(route, "PUT", dict(send(route), read_file=True, write_file=True))
        project = send("projects", "POST", dict(name="project", workspace_root=str(workspace)))
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=project["id"]))["id"])
        run = send(chat + "/turns", "POST", dict(message="Inspect the primary file", permission_mode="read_only"))["run_id"]
        with closing(sqlite3.connect((root / "state.db").as_uri() + "?mode=ro", uri=True, isolation_level=None)) as db:
            try:
                exercise(send, chat, run, state, db)
            finally:
                state.release_main.set()
                state.release_side.set()
                state.release_report.set()
            if case == "whole-stop":
                send(f"{chat}/runs/{run}/resume", "POST")
            wait_for(send, chat, lambda progress: not progress["turns"])
            assert not (workspace / "forbidden").exists()
            verify(send, chat, run, state, db)


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for case in ("overlap", "main-first", "control", "main-steer", "direct-steer",
                         "direct-report", "whole-stop", "forbidden", "forged"):
                with tempfile.TemporaryDirectory(prefix="dogo-agents-") as folder:
                    try:
                        trial(Path(sys.argv[1]).resolve(), Path(folder).resolve(), server, case)
                    finally:
                        assert not server.scenario.errors, server.scenario.errors
        finally:
            server.shutdown()
