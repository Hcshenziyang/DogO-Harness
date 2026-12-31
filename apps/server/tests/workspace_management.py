"""本地回环。主执行保持在途，调度 Agent 分别选择共享、快照和本地提交基准。"""
from contextlib import closing
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading

from agent_dispatch import Dispatch, PRIMARY, QUESTION, SIDE, reply, wait_discussion
from minimal_acceptance import Model, backend, call, say, wait_for


TOOLS = {"list_workspaces", "create_workspace", "inspect_workspace", "diff_workspace",
         "refresh_workspace", "merge_workspace", "release_workspace"}
RELEASE = "release the active view"


def sql(name):
    return f"create function sample.{name}() returns int;\n-- {SIDE}"


def git(root, *args):
    env = dict(HOME=str(root.parent), PATH=os.defpath, GIT_CONFIG_NOSYSTEM="1",
               GIT_CONFIG_GLOBAL=os.devnull, GIT_TERMINAL_PROMPT="0")
    return subprocess.check_output(
        ["git", "--no-optional-locks", "-c", f"core.hooksPath={os.devnull}", *args],
        cwd=root, env=env, text=True, timeout=15).strip()


def repo_state(root):
    return tuple(git(root, *cmd) for cmd in (
        ("rev-parse", "HEAD"), ("worktree", "list", "--porcelain"),
        ("diff", "--cached"), ("diff",), ("status", "--porcelain")))


class Management(Dispatch):
    def __init__(self, case, project):
        super().__init__(case)
        self.project = project
        self.workspace = "shared"
        self.expected = "alpha"
        self.round = 0
        self.flow = self.steps()

    def discuss(self, body, data):
        assert TOOLS <= {t["name"] for t in body["tools"]}
        if data["message"] == RELEASE:
            view = next(w for w in data["workspaces"] if w["id"] == self.workspace)
            assert view["active"] == 1
            if data["phase"] == "action_result":
                assert data["receipt"]["status"] == "rejected", data
                return reply("still in use")
            return [call("release_workspace", "release-active", workspace_id=self.workspace, discard=True)]
        assert data["message"] == QUESTION and data["task_context"]["revision"] == 0
        shared = next(w for w in data["workspaces"] if w["id"] == "shared")
        assert shared["git"] == (self.case == "worktree"), shared
        self.round += 1
        return next(self.flow) if self.round == 1 else self.flow.send(data)

    def action(self, operation, status="completed", **kwargs):
        data = yield [call(operation, f"op-{self.round}", **kwargs)]
        assert data["phase"] == "action_result", data
        receipt = data["receipt"]
        assert receipt["operation"] == operation and receipt["status"] == status, receipt
        return receipt

    def dispatch(self, symbol, freshness):
        self.expected = symbol
        data = yield [call("spawn_agent", f"check-{symbol}", message="inspect functions", mode="read_only",
                           reason="read chosen source", workspace_id=self.workspace)]
        assert data["phase"] == "agent_result", data
        result = data["agent_results"][-1]
        assert result["workspace_id"] == self.workspace and result["freshness"] == freshness, result
        assert result["status"] == "completed" and not result["blocked"] and not result["staged"], result
        assert result["report"] == "matched one declaration" and result["items"] == [symbol], result
        assert SIDE not in json.dumps(result), result
        if freshness == "changed":
            assert result["drift"]["paths"] == ["incidental.txt"] and not result["drift"]["queries"], result
        self.agent_results += 1

    def steps(self):
        if self.case == "shared":
            # 模型可以自行决定保留有更改标记的查询结果，不必强制重新分派。
            yield from self.dispatch("alpha", "changed")
            yield reply("reference only")
            return
        initial = yield from self.action("list_workspaces")
        assert [w["id"] for w in initial["workspaces"]] == ["shared"], initial
        args = dict(kind=self.case, paths=["query.sql", "incidental.txt", "restricted.sql"])
        if self.case == "worktree":
            args["revision"] = "HEAD"
        receipt = yield from self.action("create_workspace", **args)
        self.workspace = receipt["workspace_id"]
        assert self.workspace and self.workspace != "shared"
        info = yield from self.action("inspect_workspace", workspace_id=self.workspace)
        assert info["kind"] == self.case and info["files"] == 2 and info["active"] == 0, info
        if self.case == "snapshot":
            # 在创建后、首次读之前改原件，确保是创建时的快照而非首次读取时的副本。
            (self.project / "query.sql").write_text(sql("beta"))
            yield from self.dispatch("alpha", "snapshot")
            yield from self.action("refresh_workspace", workspace_id=self.workspace)
            yield from self.dispatch("beta", "snapshot")
        else:
            assert info["commit"] == git(self.project, "rev-parse", "HEAD")
            yield from self.dispatch("committed", "snapshot")
        yield from self.action("release_workspace", workspace_id=self.workspace)
        yield from self.action("inspect_workspace", "rejected", workspace_id=self.workspace)
        yield reply("version verified")

    def independent(self, body):
        assert PRIMARY not in json.dumps(body)
        assert {t["name"] for t in body["tools"]} <= {"read_file", "search_files", "load_skill"}
        self.side_calls += 1
        if self.side_calls % 2 == 1:
            return [call("read_file", "inspect", path="query.sql"),
                    call("read_file", "incidental", path="incidental.txt"),
                    call("search_files", "lookup", path=".", query="function sample.")]
        outputs = {row.get("call_id"): row["output"] for row in body["input"] if "output" in row}
        matches = json.loads(outputs.pop("lookup"))["matches"]
        expected_paths = {"query.sql", "excluded.sql"} if self.case == "shared" else {"query.sql"}
        assert {Path(m["path"]).as_posix() for m in matches} == expected_paths, matches
        assert any(self.expected + "()" in m["text"] for m in matches), matches
        assert outputs == {"inspect": sql(self.expected), "incidental": "unchanged"}, outputs
        if self.case == "shared":
            (self.project / "incidental.txt").write_text("changed during independent read")
        elif self.case == "snapshot" and self.expected == "alpha":
            self.b_running.set()
            assert self.release_side.wait(16)
        return say(json.dumps(dict(report="matched one declaration", blocked=False, items=[self.expected])))


def trial(binary, root, server, case):
    project = root / "project"
    project.mkdir()
    state = server.scenario = Management(case, project)
    (project / "primary").write_text(PRIMARY)
    (project / "incidental.txt").write_text("unchanged")
    (project / "excluded.sql").write_text(sql("outside"))
    if case != "shared":
        # 明确要求收录但被文件策略拒绝。快照内的搜索也不能返回其文本。
        (project / "restricted.sql").write_text(sql("undisclosed"))
    query = project / "query.sql"
    if case == "worktree":
        git(project, "init", "-q", "--template=")
        query.write_text(sql("committed"))
        git(project, "add", "--", "query.sql", "incidental.txt", "excluded.sql", "restricted.sql")
        git(project, "-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit",
            "--no-gpg-sign", "-q", "-m", "baseline")
        query.write_text(sql("staged"))
        git(project, "add", "--", "query.sql")
    query.write_text(sql("alpha"))
    if case == "worktree":
        before = repo_state(project)
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nWorkspace selection")
    rules = root / "rules.json"
    rules.write_text(json.dumps({"default": "allow", "rules": [
        dict(id="restricted", tool="read_file", action="deny", when={"/path": "restricted.sql"})]}))
    with backend(binary, root, server.server_port, "minimal", supervisor=True, concurrency=3,
                 model_env=dict(DOGO_TOOL_POLICY_PATH=str(rules))) as (_, send):
        route = f"agents/{send('agents')['default_agent_id']}/tools"
        send(route, "PUT", dict(send(route), read_file=True))
        pid = send("projects", "POST", dict(name="project", workspace_root=str(project)))["id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        run = send(chat + "/turns", "POST", dict(message="Inspect the primary file", permission_mode="read_only"))["run_id"]
        try:
            assert state.a_running.wait(8), state.errors
            send(f"{chat}/turns/{run}/discuss", "POST", dict(message=QUESTION))
            if case == "snapshot":
                # 使用期间即使指定 discard 也不能销毁正在读取的快照。
                assert state.b_running.wait(8), state.errors
                send(f"{chat}/turns/{run}/discuss", "POST", dict(message=RELEASE))
                busy = wait_discussion(send, chat, RELEASE, lambda item: item["status"] != "pending")
                assert busy["answer"] == "still in use", busy
                state.release_side.set()
            row = wait_discussion(send, chat, QUESTION, lambda item: item["status"] != "pending")
            assert not state.errors, state.errors
            assert row["status"] == "answered", row
            assert row["answer"] == ("reference only" if case == "shared" else "version verified")
            expected = 2 if case == "snapshot" else 1
            assert len(row["agents"]) == state.agent_results == expected
            assert state.side_calls == 2 * expected
            for worker in row["agents"]:
                assert worker["workspace_explicit"] and worker["workspace_kind"] == case, worker
                assert worker["freshness"] == ("changed" if case == "shared" else "snapshot")
                assert worker["staged"] is False
        finally:
            state.release_main.set()
            state.release_side.set()
        wait_for(send, chat, lambda progress: not progress["turns"])
        assert state.main_calls == 2 and state.phases == ["start", "delivery"]
        with closing(sqlite3.connect((root / "state.db").as_uri() + "?mode=ro", uri=True)) as db:
            assert db.execute("SELECT status FROM runs").fetchall() == [("succeeded",)]
            assert not db.execute("SELECT 1 FROM run_steering").fetchone()
            assert not db.execute("SELECT 1 FROM run_steps WHERE kind='model' AND status!='completed'").fetchone()
        if case == "worktree":
            assert repo_state(project) == before
        assert query.read_text() == sql("beta" if case == "snapshot" else "alpha")
        print("PASS workspace management", case, flush=True)


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for case in ("shared", "snapshot", "worktree"):
                if case == "worktree" and not shutil.which("git"):
                    print("SKIP worktree: no local git")
                    continue
                with tempfile.TemporaryDirectory(prefix="dogo-workspaces-") as folder:
                    try:
                        trial(Path(sys.argv[1]).resolve(), Path(folder).resolve(), server, case)
                    finally:
                        assert not server.scenario.errors, server.scenario.errors
        finally:
            server.shutdown()
