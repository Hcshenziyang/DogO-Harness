"""隔离验证历史分支、辅助计量、正常入队、备份损坏保护和恢复后的重启。"""
from contextlib import closing
from http.server import ThreadingHTTPServer
from pathlib import Path
import hashlib
import json
import os
import sqlite3
import shutil
import subprocess
import sys
import tempfile
import threading
import time

from minimal_acceptance import Fixture, StreamingModel, backend, coordinator_reply, say, turn, wait_for


class BranchModel(StreamingModel):
    """仅在指定分支请求中替换上游原始回包。"""

    def do_POST(self):
        reply = getattr(self.server, "branch_reply", None)
        if reply is None:
            return super().do_POST()
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.scenario.calls.append(body)
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(reply).encode())


def auxiliary_usage(database):
    with closing(sqlite3.connect(database)) as db:
        return db.execute("SELECT model,requests,tokens,estimated,usd FROM auxiliary_usage").fetchall()


def run_counts(database):
    with closing(sqlite3.connect(database)) as db:
        return db.execute("SELECT (SELECT count(*) FROM runs), (SELECT count(*) FROM run_steps), "
                          "(SELECT count(*) FROM model_usage)").fetchone()


class SwiftBranches(Fixture):
    """只在 Swift 回归中阻塞真实总结，收到另一会话的停止确认后由客户端释放。"""

    def __init__(self, folder):
        super().__init__()
        self.root = folder
        self.phases = []

    def respond(self, body):
        text = body["input"][-1].get("content", "")
        if "DOGO_TASK_COORDINATOR" in body["instructions"]:
            assert not body.get("tools")
            data = json.loads(text)
            self.phases.append(data["phase"])
            return say(coordinator_reply(data))
        if text == "hold":
            (self.root / "hold-started").touch()
        if text.startswith("[{"):
            records = json.loads(text)
            if len(records) == 1 and "messages" in records[0]:
                (self.root / "summary-started").touch()
                deadline = time.monotonic() + 8
                while not (self.root / "release-summary").exists():
                    assert time.monotonic() < deadline, "总结阻塞了停止请求"
                    time.sleep(.005)
                self.hold_release.set()
        return super().respond(body)


def check(binary, root, parent, model):
    def connect():
        return backend(binary, root, model.server_port, "minimal", branches=True)

    def restore(folder, error=False):
        with connect() as (proc, send):
            response = send("local-data/restore", "POST", dict(directory=str(folder), confirm=True), error=error)
            assert proc.wait(timeout=10) == 0
            return response

    workspace = root / "ordinary"
    workspace.mkdir()
    external = workspace / "shared.txt"
    external.write_text("result")
    draft = root / "window-main.json"
    draft.write_text('{"draft":"old"}')
    (root / ".env").write_text("FAKE_PASSWORD=never-export")
    with connect() as (_, send):
        agent = send("agents")["default_agent_id"]
        path = f"agents/{agent}"
        send(path, "PUT", dict(send(path), instructions="Old instructions"))
        tools = path + "/tools"
        send(tools, "PUT", dict(send(tools), read_file=True))
        original = "conversations/" + str(send("conversations", "POST")["id"])
        assert turn(send, original, "read") == "result"
        turn(send, original, "repeat")
        turn(send, original, "later")
        page = send(original + "/messages?limit=2")
        question = page["messages"][0]
        request = dict(position=question["question_position"], original="repeat")
        send(original + "/fork", "POST", dict(request, position=-1), error=True)
        send(original + "/fork", "POST", dict(request, original="stale"), error=True)
        send(original + "/fork", "POST", dict(request, project_id=100), error=True)
        for text in ("repeat", "edited"):
            new = send(original + "/fork", "POST", request)
            branch = f"conversations/{new['id']}"
            assert turn(send, branch, text) == "reply:" + text
            inputs = model.scenario.calls[-1]["input"]
            assert [m["content"] for m in inputs if m.get("role") in ("user", "assistant")] == ["read", "result", text], inputs
            assert not any(m.get("type", "").startswith("function") for m in inputs)
        assert send(original + "/messages?limit=2") == page
        # 复制到指定回答为止，不带后续讨论和调用细节。
        fork = dict(request, branch=True, after=True, title="alternative")
        child = send(original + "/fork", "POST", fork)
        assert child["branch_parent_id"] == int(original.split("/")[-1])
        assert child["branch_position"] == request["position"] and child["branch_start"] == 4
        side = f"conversations/{child['id']}"
        def contents(chat):
            return [m["content"] for m in send(chat + "/messages")["messages"]]
        prefix = ["read", "result", "repeat", "reply:repeat"]
        assert contents(side) == prefix
        send(side + "/branch-summary", "POST", error=True)
        turn(send, side, "keep")
        keep = dict(fork, position=4, original="keep", prune=True, title="discarded")
        send(side + "/fork", "POST", keep, error=True)
        turn(send, side, "wrong")
        send(side + "/fork", "POST", dict(fork, prune=True), error=True)
        sibling = send(side + "/fork", "POST", dict(fork, position=2))
        nested = send(side + "/fork", "POST", dict(fork, position=6, original="wrong"))
        main = send(side + "/fork", "POST", keep)
        assert main["branch_parent_id"] == child["branch_parent_id"] and main["title"] == "alternative"
        family = {c["id"]: c for c in send("conversations")["conversations"]}
        assert family[sibling["id"]]["branch_parent_id"] == main["id"]
        assert family[nested["id"]]["branch_parent_id"] == child["id"]
        current = f"conversations/{main['id']}"
        assert contents(current) == prefix + ["keep", "reply:keep"]
        old = send(side + "/messages")["conversation"]
        assert old["archived"] and old["branch_parent_id"] == main["id"] and old["branch_position"] == 4
        state = root / "state.db"
        assert not auxiliary_usage(state)
        before = run_counts(state)
        assert "wrong" in send(side + "/branch-summary", "POST")["text"]
        call = model.scenario.calls[-1]
        assert not call.get("tools") and "keep" not in str(call["input"]) and "read" not in str(call["input"])
        assert contents(side)[-1] == "reply:wrong" and contents(current)[-1] == "reply:keep"
        compare = current + "/compare"
        pair = [main["id"], child["id"]]
        for ids in ([pair[0]], pair[:1] * 2, [pair[0], new["id"]], pair + [nested["id"]]):
            send(compare, "POST", dict(branches=ids), error=True)
        result = send(compare, "POST", dict(branches=pair))["text"]
        assert "keep" in result and "wrong" in result and "read" not in result, result
        assert not model.scenario.calls[-1].get("tools")
        (name, requests, tokens, estimated, usd), = auxiliary_usage(state)
        assert name == "lead" and requests == estimated == 2 and tokens > 0 and usd is None
        # 生成后校验失败仍计量。失败回包只采纳已知用量，不估算、不把部分正文当作结论。
        message = dict(type="message", role="assistant", content="private reply")
        for reply, charged in [
            (dict(output=[message, message], usage=dict(total_tokens=5)), 5),
            (dict(output=[dict(message, refusal="declined")], usage=dict(total_tokens=7)), 7),
            (dict(output=[message, dict(type="function_call")], usage=dict(total_tokens=4)), 4),
            (dict(status="incomplete", output=[message], incomplete_details=dict(reason="max_output_tokens"),
                  usage=dict(input_tokens=11, output_tokens=13)), 24),
            (dict(status="failed", error=dict(message="failed"), usage=dict(total_tokens=15)), 15),
            (dict(status="failed", error=dict(message="failed without usage")), None),
        ]:
            model.branch_reply = reply
            send(side + "/branch-summary", "POST", error=True)
            if charged is not None:
                requests += 1
                tokens += charged
            totals = [(name, requests, tokens, 2, None)]
            assert auxiliary_usage(state) == totals, reply
        model.branch_reply = None
        assert run_counts(state) == before
        assert contents(current)[-1] == "reply:keep" and contents(side)[-1] == "reply:wrong"
        turn(send, current, "continue")
        assert "wrong" not in str(model.scenario.calls[-1]["input"])
        assert not send(side, "PATCH", dict(archived=False))["archived"]
        assert contents(original)[-1] == "reply:later"
        send(tools, "PUT", dict(send(tools), write_file=True, read_file=True))
        turn(send, original, "checkpoint")
        run = send(original + "/runs?limit=40")["runs"][-1]
        assert external.read_text() == "changed by tool" and run["has_changes"], run
        changes = original + f"/runs/{run['id']}/changes"
        entry, = send(changes)["changes"]
        detail = send(changes + f"?id={entry['id']}")
        assert detail["before"] == "result" and detail["after"] == "changed by tool"
        pick = dict(id=entry["id"], revision=entry["revision"], keep=[])
        action = dict(confirm=True, picks=[pick])
        send(changes, "POST", dict(action, confirm=False), error=True)
        external.write_text("manual")
        send(changes, "POST", action, error=True)
        assert external.read_text() == "manual"
        external.write_text("changed by tool")
        assert send(changes, "POST", action)["updated"] == 1
        assert external.read_text() == "result"
        send(changes, "POST", action, error=True)
        pick.update(revision=pick["revision"] + 1, keep=detail["keep"])
        assert send(changes, "POST", action)["updated"] == 1
        assert external.read_text() == "changed by tool"
        pick.update(revision=pick["revision"] + 1, keep=[])
        assert send(changes, "POST", action)["updated"] == 1
        assert external.read_text() == "result"
        send(original + "/turns", "POST", dict(message="hold"))
        try:
            assert model.scenario.hold_entered.wait(7)
            send(original + "/fork", "POST", request, error=True)
            send("local-data/backup", "POST", dict(directory=str(parent)), error=True)
            send("local-data/restore", "POST", dict(directory=str(parent), confirm=True), error=True)
        finally:
            model.scenario.hold_release.set()
        wait_for(send, original, lambda progress: not progress["turns"])
        send("local-data/restore", "POST", dict(directory=str(parent)), error=True)
        send("local-data/backup", "POST", dict(directory=str(root / "docs")), error=True)
        snap = Path(send("local-data/backup", "POST", dict(directory=str(parent)))["directory"])
        assert auxiliary_usage(snap / "dogoharness.sqlite3") == totals
        assert not (snap / ".env").exists() and not (snap / "ordinary").exists()
        assert (snap.stat().st_mode & 0o077) == 0
        send(path, "PUT", dict(send(path), instructions="New instructions"))
        send(original, "DELETE")
        assert not send(current + "/messages")["conversation"].get("branch_parent_id")
        assert contents(current)[-1] == "reply:continue"
    external.write_text("changed")
    draft.write_text('{"draft":"new"}')
    damaged = parent / "broken"
    shutil.copytree(snap, damaged)
    (damaged / "dogoharness.sqlite3").write_bytes(b"bad")
    restore(damaged, error=True)
    os.symlink(external, damaged / "docs" / "link")
    restore(damaged, error=True)
    with connect() as (_, send):
        assert send(path)["instructions"] == "New instructions"
        send(original + "/messages", error=True)
    # 将测试快照还原为引入版本号、搜索投影及预览列之前的结构。只升级恢复区的副本。
    old = parent / "pre-version"
    shutil.copytree(snap, old)
    database = old / "dogoharness.sqlite3"
    with sqlite3.connect(database) as db:
        db.executescript("""
            DROP TRIGGER search_change;
            DROP TRIGGER search_remove;
            DROP TRIGGER search_insert;
            DROP VIEW visible_message_parts;
            DROP TABLE message_search;
            DROP INDEX messages_questions;
            DROP INDEX messages_stopped;
            DROP INDEX conversations_sidebar;
            ALTER TABLE conversation_images DROP COLUMN preview;
            DROP TABLE auxiliary_usage;
            PRAGMA user_version = 0;
        """)
    db.close()
    checksum = hashlib.sha256(database.read_bytes()).digest()
    manifest = old / "DogO-backup.json"
    index = json.loads(manifest.read_text())
    index["files"][database.name] = list(checksum)
    manifest.write_text(json.dumps(index))
    previous = Path(restore(old)["directory"])
    assert not auxiliary_usage(state)
    assert hashlib.sha256(database.read_bytes()).digest() == checksum
    with connect() as (_, send):
        assert send("conversations?all_scopes=true&search=reply%3Ahold")["conversations"]
        assert send(original + "/messages")["messages"][-1]["content"] == "reply:hold"
    restore(previous)
    assert auxiliary_usage(state) == totals
    before = Path(restore(snap)["directory"])
    assert before.is_dir()
    with connect() as (_, send):
        assert send(path)["instructions"] == "Old instructions"
        assert auxiliary_usage(state) == totals
        assert send(original + "/messages")["messages"][-1]["content"] == "reply:hold"
        assert send(current + "/messages")["conversation"]["branch_parent_id"] == child["branch_parent_id"]
        assert turn(send, original, "again") == "reply:again"
    assert '"old"' in draft.read_text() and external.read_text() == "changed"
    restore(before)
    with connect() as (_, send):
        assert send(path)["instructions"] == "New instructions"
        send(original + "/messages", error=True)
    assert '"new"' in draft.read_text() and external.read_text() == "changed"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-replay-") as folder:
        with ThreadingHTTPServer(("127.0.0.1", 0), BranchModel) as server:
            server.scenario = Fixture()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                parent = Path(folder).resolve()
                root = parent / "local"
                root.mkdir()
                if len(sys.argv) == 3:
                    server.scenario = SwiftBranches(root)
                    env = dict(HOME=str(root), PATH=os.defpath, NO_PROXY="127.0.0.1",
                               LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/responses",
                               LLM_MODEL="lead", LLM_API_KEY="fixture", DOGO_FEATURES="minimal",
                               DOGO_DB_PATH=str(root / "state.db"), DOGO_BRANCH_FIXTURE=str(root),
                               DOGO_DEFAULT_WORKSPACE=str(root / "ordinary"),
                               DOGO_TEST_SERVICE=str(Path(sys.argv[1]).resolve()))
                    subprocess.run([str(Path(sys.argv[2]).resolve())], env=env, check=True, timeout=30)
                    # 两轮建树，一次取消，最后三轮检查显式续办和新建任务。
                    assert server.scenario.phases == ["start", "delivery"] * 2 + ["start"] + ["start", "delivery"] * 3
                else:
                    check(Path(sys.argv[1]).resolve(), root, parent, server)
                assert not server.scenario.errors, server.scenario.errors
            finally:
                server.scenario.hold_release.set()
                server.shutdown()
