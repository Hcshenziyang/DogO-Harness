"""临时项目和本地模型。明确绑定第二个工作树，校验 git_query、授权边界与原目录不变。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading

from agent_dispatch import Dispatch, PRIMARY, QUESTION, reply, wait_discussion
from minimal_acceptance import Model, backend, call, coordinator_data, say, wait_for
from workspace_management import git, repo_state


class GitReview(Dispatch):
    def __init__(self, base, selected, other):
        super().__init__("git")
        self.base, self.selected, self.other = base, selected, other
        self.head = git(selected, "rev-parse", "HEAD")
        self.fork = git(base, "rev-parse", "HEAD")

    def check_catalog(self, data):
        spaces = {w["id"]: w for w in data["workspaces"]}
        assert {k for k in spaces if not k.startswith("ws-")} == {"shared", self.key}, spaces
        current, side = spaces["shared"], spaces[self.key]
        assert current["path"] == str(self.base) and current["head"] == self.fork, current
        assert side["path"] == str(self.selected) and side["git"], side
        assert side["branch"] == "side" and side["head"] == self.head, side
        assert (side["staged"], side["unstaged"], side["untracked"]) == (1, 1, 1), side
        assert str(self.other) not in json.dumps(data)

    def respond(self, body):
        if "DOGO_TASK_COORDINATOR" in body["instructions"]:
            self.check_catalog(coordinator_data(body))
        return super().respond(body)

    def discuss(self, body, data):
        self.check_catalog(data)
        if data["phase"] == "agent_result":
            result = data["agent_results"][-1]
            assert result["status"] == "completed", result
            if result["workspace_id"] == self.key:
                return [call("create_workspace", "freeze", kind="worktree", source_id=self.key,
                             revision="HEAD", paths=["check.txt", "denied.txt"])]
            assert result["workspace_id"] == self.snapshot, result
            return reply("review complete")
        if data["phase"] == "action_result":
            receipt = data["receipt"]
            if receipt["operation"] == "create_workspace":
                assert receipt["status"] == "completed" and receipt["commit"] == self.head, receipt
                assert receipt["files"] == 1 and receipt["skipped"] == 1, receipt
                self.snapshot = receipt["workspace_id"]
                return [call("spawn_agent", "frozen", workspace_id=self.snapshot, mode="read_only",
                             message="inspect the selected snapshot", batches=3)]
            assert receipt["status"] == "rejected", data
            return [call("spawn_agent", "review", workspace_id=self.key, mode="read_only",
                         message="inspect the selected repository", batches=3)]
        return [call("inspect_workspace", "other", workspace_id=self.other_key)]

    def independent(self, body):
        tools = {t["name"] for t in body["tools"]}
        assert not (tools & {"run_command", "write_file", "start_service"}), tools
        self.side_calls += 1
        if hasattr(self, "snapshot"):
            assert "git_query" not in tools and "read_file" in tools, tools
            if self.side_calls == 3:
                return [call("read_file", "before-edits", path="check.txt")]
            assert body["input"][-1]["output"] == "committed\n"
            return say(json.dumps({"report": "已核对版本副本", "blocked": False}))
        assert {"read_file", "git_query"} <= tools
        if self.side_calls == 1:
            return [
                call("git_query", "status", operation="status"),
                call("git_query", "history", operation="history", limit=1),
                call("git_query", "base", operation="base", revision="main"),
                call("git_query", "committed", operation="diff", revision="main"),
                call("git_query", "staged", operation="staged"),
                call("git_query", "unstaged", operation="unstaged"),
                call("git_query", "denied", operation="history", limit=3),
                call("read_file", "working", path="check.txt"),
            ]
        assert self.side_calls == 2
        raw = {i["call_id"]: i["output"] for i in body["input"] if i.get("type") == "function_call_output"}
        assert raw.pop("working") == "working\n", raw
        assert "WITHHELD" not in str(raw) and "denied.txt" not in str(raw)
        answers = {key: json.loads(value) for key, value in raw.items()}
        assert answers["status"]["head"] == self.head and answers["base"]["base"] == self.fork, answers
        assert self.head in answers["history"]["history"] and self.fork not in answers["history"]["history"]
        assert "+committed" in answers["committed"]["diff"]
        assert "+staged" in answers["staged"]["diff"] and "+working" not in answers["staged"]["diff"]
        assert "+working" in answers["unstaged"]["diff"] and "-staged" in answers["unstaged"]["diff"]
        assert answers["unstaged"]["truncated"]
        assert answers["denied"]["status"] == "not_executed", answers
        return say(json.dumps({"report": "已核对所选分支及两类差异", "blocked": False}))


def trial(binary, root, server):
    base, selected, other = [root / name for name in ("current", "secondary", "outside")]
    base.mkdir()
    other.mkdir()
    git(base, "init", "-q", "-b", "main", "--template=")
    (base / "primary").write_text(PRIMARY)
    (base / "check.txt").write_text("initial\n")
    (base / "denied.txt").write_text("private\n")
    (base / "restricted.txt").write_text("private\n")
    git(base, "add", ".")
    commit = ("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "--no-gpg-sign", "-qm")
    git(base, *commit, "initial")
    git(base, "worktree", "add", "-q", "-b", "side", str(selected))
    (selected / "check.txt").write_text("committed\n")
    git(selected, "add", "check.txt")
    git(selected, *commit, "secondary")
    (selected / "check.txt").write_text("staged\n")
    git(selected, "add", "check.txt")
    (selected / "check.txt").write_text("working\n")
    (selected / "denied.txt").write_text("WITHHELD")
    (selected / "restricted.txt").write_text("WITHHELD")
    (selected / "new file.txt").write_text("untracked")
    before = [repo_state(p) for p in (base, selected)]
    server.scenario = state = GitReview(base, selected, other)
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nGit delegation test")
    rules = root / "rules.json"
    rules.write_text(json.dumps({"default": "allow", "rules": [
        dict(id="blocked-file", tool="read_file", action="deny", when={"/path": "denied.txt"}),
        dict(id="blocked-query", tool="git_query", action="deny", when={"/limit": 3}),
        dict(id="blocked-patch", tool="git_query", action="deny", when={"/path": "restricted.txt"}),
    ]}))
    with backend(binary, root, server.server_port, "minimal", supervisor=True, concurrency=3,
                 model_env={"DOGO_TOOL_POLICY_PATH": str(rules)}) as (_, send):
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True))
        pid = send("projects", "POST", dict(name="trial", workspace_root=str(base)))["id"]
        oid = send("projects", "POST", dict(name="other", workspace_root=str(other)))["id"]
        first = send(f"projects/{pid}/workspaces")["default_workspace_id"]
        second = send(f"projects/{pid}/workspaces", "POST", dict(root=str(selected)))["id"]
        state.key = f"project:{second}"
        state.other_key = f"project:{send(f'projects/{oid}/workspaces')['default_workspace_id']}"
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        run = send(chat + "/turns", "POST", dict(message="Inspect primary", permission_mode="read_only",
                                                  workspace_id=first))["run_id"]
        try:
            assert state.a_running.wait(8), state.errors
            send(f"{chat}/turns/{run}/discuss", "POST", dict(message=QUESTION))
            row = wait_discussion(send, chat, QUESTION, lambda r: r["status"] != "pending")
            assert not state.errors, state.errors
            assert row["answer"] == "review complete" and state.side_calls == 4, row
        finally:
            state.release_main.set()
        wait_for(send, chat, lambda p: not p["turns"])
        assert not state.errors, state.errors
        assert send(chat + "/runs")["runs"][-1]["status"] == "succeeded"
    with sqlite3.connect((root / "state.db").as_uri() + "?mode=ro", uri=True) as db:
        steps = db.execute("SELECT status FROM run_steps WHERE name='git_query' AND worker_step IS NOT NULL").fetchall()
        assert steps.count(("completed",)) == 6 and steps.count(("not_executed",)) == 1, steps
    db.close()
    assert [repo_state(p) for p in (base, selected)] == before
    print("PASS delegated Git review on explicitly authorized worktree")


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            with tempfile.TemporaryDirectory(prefix="dogo-git-") as folder:
                trial(Path(sys.argv[1]).resolve(), Path(folder).resolve(), server)
        finally:
            server.shutdown()
