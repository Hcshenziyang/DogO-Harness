"""隔离验证历史分支、正常入队、备份损坏保护和恢复后的重启。"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import os
import shutil
import sys
import tempfile
import threading

from minimal_acceptance import Fixture, StreamingModel, backend, turn, wait_for


def check(binary, root, parent, model):
    def connect():
        return backend(binary, root, model.server_port, "minimal")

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
        request = dict(position=question["question_position"], original="repeat", agent_id=agent)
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
        assert not (snap / ".env").exists() and not (snap / "ordinary").exists()
        assert (snap.stat().st_mode & 0o077) == 0
        send(path, "PUT", dict(send(path), instructions="New instructions"))
        send(original, "DELETE")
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
    before = Path(restore(snap)["directory"])
    assert before.is_dir()
    with connect() as (_, send):
        assert send(path)["instructions"] == "Old instructions"
        assert send(original + "/messages")["messages"][-1]["content"] == "reply:hold"
        assert turn(send, original, "again") == "reply:again"
    assert '"old"' in draft.read_text() and external.read_text() == "changed"
    restore(before)
    with connect() as (_, send):
        assert send(path)["instructions"] == "New instructions"
        send(original + "/messages", error=True)
    assert '"new"' in draft.read_text() and external.read_text() == "changed"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-replay-") as folder:
        with ThreadingHTTPServer(("127.0.0.1", 0), StreamingModel) as server:
            server.scenario = Fixture()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                parent = Path(folder).resolve()
                root = parent / "local"
                root.mkdir()
                check(Path(sys.argv[1]).resolve(), root, parent, server)
                assert not server.scenario.errors, server.scenario.errors
            finally:
                server.scenario.hold_release.set()
                server.shutdown()
