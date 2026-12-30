"""回环测试。独立工作区可保留修改，只有调度 Agent 明确选择合并时才能影响主线。"""
from contextlib import closing
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import Model, backend, call, control, coordinator_data, say, wait_for


PRIMARY = "primary-new"
SECONDARY = "secondary-new"
ADDITIONAL = "new content"
BATCHES = ("batches", "batch-conflict")
PARTIAL = ("selected", *BATCHES)
MERGE = ("merge", "late", *PARTIAL)
OLD = "obsolete outcome"


class Writes:
    def __init__(self, case, project):
        self.case = case
        self.project = project
        self.errors = []
        self.phases = []
        self.checks = []
        self.workspace_id = None
        self.actions = []
        self.worker_calls = self.primary_calls = self.rechecks = self.side_checks = 0
        self.primary_read = threading.Event()
        self.primary_checked = threading.Event()
        self.staged = threading.Event()
        self.stale_delivery = threading.Event()
        self.write_primary = threading.Event()
        self.publish = threading.Event()
        self.before_merge = threading.Event()
        self.decide_merge = threading.Event()
        self.submit = threading.Event()
        self.deliver = threading.Event()

    def final_secondary(self):
        if self.case in ("conflict", "batch-conflict"):
            return "external edit"
        return SECONDARY if self.case in MERGE else "secondary-before"

    def rechecked_contents(self):
        files = {PRIMARY, self.final_secondary()}
        if self.case == "batches":
            files.add(ADDITIONAL)
        return files

    def controller(self, data):
        phase = data["phase"]
        self.phases.append(phase)
        assert not data["task_context"]["supplements"] and data["task_context"]["revision"] == 0
        if phase == "start":
            return control("execute_agent", message="change the primary")
        if phase == "report":
            assert self.case in MERGE and data["result"] is None and data["verification"] is None, data
            assert any(item["kind"] == "merge" for item in data["reports"]), data
            return control("execute_agent", message="verify merged files", mode="read_only")
        assert phase == "delivery" and data["verification"]["status"] == "passed", data
        if self.case == "late" and len(self.phases) == 2:
            assert data["result"] == OLD
            self.stale_delivery.set()
            assert self.deliver.wait(16)
            return say("unexpected stale decision")
        assert data["result"] == ("verified both" if self.case in MERGE else OLD), data
        return say("fresh delivery")

    def discussion(self, body):
        data = json.loads(body["input"][-1]["content"])
        if data["phase"] == "action_result":
            receipt = data["receipt"]
            self.actions.append(receipt["operation"])
            if receipt["operation"] == "diff_workspace":
                assert receipt["status"] == "completed" and "secondary" in receipt["paths"], receipt
                assert SECONDARY not in json.dumps(receipt)
                return self.discard()
            if receipt["operation"] == "merge_workspace":
                if self.case == "batch-conflict" and self.actions.count("merge_workspace") == 2:
                    assert receipt["status"] == "rejected" and not (self.project / "additional").exists(), receipt
                    assert (self.project / "secondary").read_text() == "external edit"
                    return self.discard()
                if self.case in MERGE:
                    assert receipt["status"] == "completed" and receipt["published"], receipt
                    assert (self.project / "secondary").read_text() == SECONDARY
                    if self.case in BATCHES:
                        assert receipt["files"] == 1
                        if self.actions.count("merge_workspace") == 1:
                            assert not (self.project / "additional").exists()
                            if self.case == "batch-conflict":
                                # 只有前一批发布的版本仍在，才能承认已合并路径的旧读取凭据。
                                (self.project / "secondary").write_text("external edit")
                            return [call("merge_workspace", "merge-more", workspace_id=self.workspace_id,
                                         paths=["additional"])]
                        assert (self.project / "additional").read_text() == ADDITIONAL
                    if self.case == "selected":
                        assert receipt["files"] == 1
                        assert (self.project / "additional").read_text() == "untouched"
                        return [call("release_workspace", "unsafe-release", workspace_id=self.workspace_id)]
                    return self.answer("side committed")
                assert self.case in ("conflict", "dependency", "revoke-merge") and receipt["status"] == "rejected", receipt
                return self.discard()
            if self.case == "selected" and self.actions.count("release_workspace") == 1:
                assert receipt["operation"] == "release_workspace" and receipt["status"] == "rejected", receipt
                return self.discard()
            assert receipt["operation"] == "release_workspace" and receipt["status"] == "completed", receipt
            if self.case == "batch-conflict":
                return self.answer("second merge refused")
            if self.case == "selected":
                return self.answer("side committed")
            return self.answer("side discarded" if self.case == "discard" else "side failed")
        if data["phase"] == "agent_result":
            result = data["agent_results"][-1]
            expected = "external edit" if self.case == "conflict" else "secondary-before"
            assert (self.project / "secondary").read_text() == expected, "独立执行报告本身不应合并文件"
            assert not result.get("merged"), result
            if self.case == "discard" and self.workspace_id:
                assert result["workspace_id"] == self.workspace_id and result["status"] == "completed", result
                assert len(data["agent_results"]) == 2 and self.side_checks == 2
                return [call("diff_workspace", "diff", workspace_id=self.workspace_id)]
            if self.case == "revoke":
                assert result["status"] == "failed" and not result.get("staged"), result
                return self.answer("side failed")
            assert result["status"] == "completed" and result["staged"], result
            self.workspace_id = result["workspace_id"]
            assert self.workspace_id and self.workspace_id != "shared"
            if self.case == "discard":
                return [call("spawn_agent", "review", workspace_id=self.workspace_id, mode="read_only",
                             message="review staged work", reason="verify without publishing")]
            if self.case == "revoke-merge":
                self.before_merge.set()
                assert self.decide_merge.wait(16)
            options = dict(paths=["secondary"]) if self.case in PARTIAL else {}
            return [call("merge_workspace", "merge", workspace_id=self.workspace_id, target_id="shared", **options)]
        assert self.worker_calls == 0
        return [call("spawn_agent", "new", message="change the secondary", mode="workspace",
                     workspace={"kind": "isolated"}, batches=6, reason="edit a distinct file")]

    def discard(self):
        return [call("release_workspace", "release", workspace_id=self.workspace_id, discard=True)]

    @staticmethod
    def answer(text):
        return [call("respond_to_discussion", "answer", answer=text, reason="checked result")]

    def worker(self, body):
        tools = {t["name"] for t in body["tools"]}
        if self.case == "discard" and self.workspace_id:
            self.side_checks += 1
            assert "write_file" not in tools
            if self.side_checks == 1:
                return [call("read_file", "staged-check", path="secondary")]
            assert self.side_checks == 2 and body["input"][-1]["output"] == SECONDARY
            return say(json.dumps(dict(report="change verified privately", blocked=False)))
        self.worker_calls += 1
        assert "write_file" in tools and not tools.intersection({"run_command", "start_service", "move_file"})
        items = body["input"]
        assert PRIMARY not in json.dumps(items) or self.case == "late"
        if self.worker_calls == 1:
            inspect = [call("read_file", "side-read", path="secondary")]
            if self.case == "dependency":
                inspect.append(call("read_file", "dep", path="primary"))
            if self.case == "selected":
                inspect.append(call("read_file", "extra", path="additional"))
            return inspect
        if self.worker_calls == 2:
            assert "secondary-before" in json.dumps(items)
            if self.case == "dependency":
                assert "primary-before" in json.dumps(items)
            edits = [call("write_file", "side-edit", path="secondary", content=SECONDARY)]
            if self.case == "selected":
                edits.insert(0, call("write_file", "other-edit", path="additional", content="kept private"))
            if self.case in BATCHES:
                edits.insert(0, call("write_file", "create", path="additional", content=ADDITIONAL))
            return edits
        assert self.worker_calls == 3 and items[-1]["call_id"] == "side-edit", items
        self.staged.set()
        assert self.publish.wait(16)
        return say(json.dumps(dict(report="prepared an isolated change", blocked=False)))

    def primary(self, body):
        if "verify merged files" in body["instructions"]:
            self.rechecks += 1
            assert "write_file" not in {t["name"] for t in body["tools"]}
            if self.rechecks == 1:
                checks = [call("read_file", "new-a", path="primary"), call("read_file", "new-b", path="secondary")]
                if self.case == "batches":
                    checks.append(call("read_file", "new-c", path="additional"))
                return checks
            files = self.rechecked_contents()
            assert {m.get("output") for m in body["input"][-len(files):]} == files
            return say("verified both")
        self.primary_calls += 1
        assert SECONDARY not in json.dumps(body)
        if self.primary_calls == 1:
            return [call("read_file", "main-read", path="primary")]
        if self.primary_calls == 2:
            assert body["input"][-1]["output"] == "primary-before"
            self.primary_read.set()
            assert self.write_primary.wait(16)
            return [call("write_file", "main-edit", path="primary", content=PRIMARY)]
        if self.primary_calls == 3:
            return [call("read_file", "main-check", path="primary")]
        assert self.primary_calls == 4 and body["input"][-1]["output"] == PRIMARY
        self.primary_checked.set()
        assert self.submit.wait(16)
        return say(OLD)

    def respond(self, body):
        prompt = body["instructions"]
        if "DOGO_TASK_COORDINATOR" in prompt:
            return self.controller(coordinator_data(body))
        if "DOGO_SUPERVISOR_DISCUSSION" in prompt:
            return self.discussion(body)
        if "DOGO_DISCUSSION_AGENT" in prompt:
            return self.worker(body)
        if "DOGO_EXECUTOR_VERIFICATION" in prompt:
            receipts = json.loads(body["input"][-1]["content"])["receipts"]
            self.checks.append({r["output"] for r in receipts})
            return say(json.dumps(dict(status="passed", evidence_batches=[receipts[-1]["batch"]])))
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            wake = json.loads(body["input"][-1]["content"])
            return say(json.dumps(dict(action="accept" if wake["cause"] == "finish" else "continue",
                                       reason="checked")))
        return self.primary(body)


def exercise(state, project, send, chat, run, db):
    endpoint = f"{chat}/turns/{run}"
    assert state.primary_read.wait(8), state.errors
    if state.case == "late":
        state.write_primary.set()
        state.submit.set()
        assert state.stale_delivery.wait(8), state.errors
    send(endpoint + "/discuss", "POST", dict(message="change the secondary"))
    assert state.staged.wait(8), state.errors
    assert (project / "secondary").read_text() == "secondary-before"
    staged = db.execute("""SELECT status,json_extract(detail,'$.staged') FROM run_steps
                           WHERE name='write_file' AND worker_step IS NOT NULL""").fetchall()
    assert staged == [("completed", 1)] * (2 if state.case in PARTIAL else 1), staged
    if state.case in BATCHES:
        assert not (project / "additional").exists()
    state.write_primary.set()
    assert state.primary_checked.wait(8), state.errors
    assert (project / "primary").read_text() == PRIMARY
    assert (project / "secondary").read_text() == "secondary-before"
    if state.case == "conflict":
        (project / "secondary").write_text("external edit")
    if state.case == "revoke":
        send(endpoint + "/permission", "POST", dict(mode="read_only"))
    state.publish.set()
    if state.case == "revoke-merge":
        assert state.before_merge.wait(8), state.errors
        send(endpoint + "/permission", "POST", dict(mode="read_only"))
        state.decide_merge.set()
    wait_for(send, chat, lambda progress: progress["turns"] and
             progress["turns"][0].get("discussions", [{}])[0].get("status") in ("answered", "failed"))
    actual = (project / "secondary").read_text()
    expected = state.final_secondary()
    assert actual == expected, (actual, expected)


def verify(state, project, send, chat, db):
    assert not state.errors, state.errors
    assert db.execute("SELECT status FROM runs").fetchall() == [("succeeded",)]
    assert not db.execute("SELECT 1 FROM run_steering").fetchone()
    assert not db.execute("SELECT 1 FROM run_steps WHERE kind='model' AND status!='completed'").fetchone()
    page = send(chat + "/messages?timeline=true")
    assert page["messages"][-1]["content"] == "fresh delivery"
    assert state.primary_calls == 4 and state.worker_calls == 3
    assert (project / "primary").read_text() == PRIMARY
    question, = page["messages"][0]["discussions"]
    merged = state.case in MERGE
    expected = {"discard": "side discarded", "batch-conflict": "second merge refused"}.get(
        state.case, "side committed" if merged else "side failed")
    assert question["answer"] == expected, question
    assert question["agents"][0]["status"] == ("failed" if state.case == "revoke" else "completed")
    if state.case == "revoke":
        actions = []
    elif state.case == "discard":
        actions = ["diff_workspace", "release_workspace"]
    elif state.case == "selected":
        actions = ["merge_workspace", "release_workspace", "release_workspace"]
        assert (project / "additional").read_text() == "untouched"
    elif state.case == "batches":
        actions = ["merge_workspace", "merge_workspace"]
        assert (project / "additional").read_text() == ADDITIONAL
    elif state.case == "batch-conflict":
        actions = ["merge_workspace", "merge_workspace", "release_workspace"]
        assert not (project / "additional").exists()
    else:
        actions = ["merge_workspace"] if merged else ["merge_workspace", "release_workspace"]
    assert state.actions == actions, state.actions
    assert state.checks[0] == {PRIMARY}, state.checks
    merges = db.execute("SELECT id FROM run_steps WHERE name='supervisor_merge' AND status='completed' ORDER BY id").fetchall()
    assert len(merges) == (2 if state.case == "batches" else int(merged)), merges
    if merged:
        files = state.rechecked_contents()
        assert state.rechecks == 2 and state.checks == [{PRIMARY}, files], state.checks
        assert state.phases[-2:] == ["report", "delivery"], state.phases
        assert page["latest_task"]["verification"]["status"] == "passed"
        assert db.execute("SELECT count(*) FROM run_steps WHERE name='read_file' AND id>?",
                          (merges[-1][0],)).fetchone()[0] == len(files)
    else:
        assert state.rechecks == 0 and state.phases == ["start", "delivery"]
    assert (project / "secondary").read_text() == state.final_secondary()
    print("PASS isolated writes", state.case, state.phases, flush=True)


def trial(binary, root, server, case):
    project = root / "workspace"
    state = server.scenario = Writes(case, project)
    project.mkdir()
    (project / "primary").write_text("primary-before")
    (project / "secondary").write_text("secondary-before")
    if case == "selected":
        (project / "additional").write_text("untouched")
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nFresh verification")
    with backend(binary, root, server.server_port, "minimal", supervisor=True, concurrency=3) as (_, send):
        route = f"agents/{send('agents')['default_agent_id']}/tools"
        send(route, "PUT", dict(send(route), read_file=True, write_file=True))
        pid = send("projects", "POST", dict(name="workspace", workspace_root=str(project)))["id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        run = send(chat + "/turns", "POST", dict(message="change primary", permission_mode="workspace"))["run_id"]
        with closing(sqlite3.connect((root / "state.db").as_uri() + "?mode=ro", uri=True, isolation_level=None)) as db:
            try:
                exercise(state, project, send, chat, run, db)
            finally:
                for event in (state.write_primary, state.publish, state.submit, state.deliver, state.decide_merge):
                    event.set()
            wait_for(send, chat, lambda p: not p["turns"])
            verify(state, project, send, chat, db)


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for case in (*MERGE, "conflict", "dependency", "revoke", "revoke-merge", "discard"):
                with tempfile.TemporaryDirectory(prefix="dogo-write-") as folder:
                    try:
                        trial(Path(sys.argv[1]).resolve(), Path(folder).resolve(), server, case)
                    finally:
                        assert not server.scenario.errors, server.scenario.errors
        finally:
            server.shutdown()
