"""同一主任务跨轮、重放、拒绝过期继续、暂停恢复及历史隔离。仅使用临时服务与本地模型夹具。"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import Fixture, StreamingModel, backend, turn, wait_for


def inspect(send, chat):
    history = send(chat + "/messages")
    latest = history["latest_task"]
    assert latest == send(chat + "/runs")["runs"][-1]["task"]
    return latest


def suite(binary, root, server):
    fx = server.scenario
    with backend(binary, root, server.server_port, "minimal") as (_, send):
        chat = "conversations/" + str(send("conversations", "POST")["id"])
        other = "conversations/" + str(send("conversations", "POST")["id"])
        assert send(chat + "/messages").get("latest_task") is None
        for bad in ({"previous_run": 1}, {"task_id": 1}, {"correction": True},
                    {"acceptance": " "}, {"acceptance": "x" * 1001}):
            send(chat + "/turns", "POST", dict(message="bad", **bad), error=True)
        turn(send, chat, "prepare", acceptance="output must contain 42",
             permission_mode="read_only", request_id="root")
        first = inspect(send, chat)
        assert first["round"] == 1 and first["id"] == first["run"] and first["can_continue"]
        assert first["goal"] == "prepare" and first["acceptance"] == "output must contain 42"
        assert first["supervisor_enabled"] is False and first["supervisor_reason"]
        assert len(fx.calls) == 1 and "output must contain 42" in fx.calls[-1]["input"][-1]["content"]
        assert "output must contain 42" not in fx.calls[-1].get("instructions", "")
        assert send(chat + "/messages")["messages"][0]["content"] == "prepare"
        link = dict(task_id=first["id"], previous_run=first["run"])
        for path, options in [(other, {}), (chat, {"acceptance": "replace"}),
                              (chat, {"inference": {"model": "second"}})]:
            send(path + "/turns", "POST", dict(message="bad", **link, **options), error=True)
        options = dict(request_id="next", permission_mode="workspace", correction=True, **link)
        continued = dict(message="correct this result", **options)
        assert "prepare" in turn(send, chat, continued["message"], **options)
        second = inspect(send, chat)
        assert second["round"] == 2 and second["id"] == first["id"] and second["run"] != first["run"]
        assert second["effective_mode"] == second["permission_mode"] == "read_only"
        assert send(chat + "/turns", "POST", continued)["duplicate"]
        send(chat + "/turns", "POST", dict(continued, request_id="stale"), error=True)
        assert len(fx.calls) == 2
    with backend(binary, root, server.server_port, "minimal") as (_, send):
        assert inspect(send, chat) == second
        reply = turn(send, chat, "new step", task_id=second["id"], previous_run=second["run"])
        assert all(t in reply for t in ["prepare", "output must contain 42", "correct this result", "new step"])
        assert inspect(send, chat)["round"] == 3
        assert turn(send, chat, "fresh") == "reply:fresh"
        fresh = inspect(send, chat)
        assert fresh["id"] != first["id"] and fresh["round"] == 1 and not fresh["acceptance"]
        assert len(fx.calls) == 4
        rec = send(chat + "/turns", "POST", dict(message="hold", permission_mode="read_only"))
        base = chat + "/runs/" + str(rec["run_id"])
        assert fx.hold_entered.wait(5)
        progress = send(chat + "/progress")["turns"][0]["task"]
        assert progress["effective_mode"] == "read_only" and not progress["can_continue"]
        send(base + "/pause", "POST")
        fx.hold_release.set()
        wait_for(send, chat, lambda p: not p["turns"])
        paused = send(chat + "/messages")["paused"]["task"]
        assert paused["id"] == rec["run_id"] and paused["status"] == "paused"
        send(base + "/resume", "POST", dict(permission_mode="manual"))
        wait_for(send, chat, lambda p: not p["turns"])
        restored = inspect(send, chat)
        assert restored["id"] == progress["id"] and restored["round"] == 1
        assert restored["status"] == "succeeded" and restored["permission_mode"] == "manual", restored
        # 续办前核对 UTF-8 字节、换行与实际去掉首尾空白后的内容。拒收不留失败记录。
        seed = "茶" * 16380
        assert turn(send, other, seed) == "reply:" + seed
        prior = inspect(send, other)
        link = dict(task_id=prior["id"], previous_run=prior["run"], request_id="same-key")
        with sqlite3.connect(root / "state.db") as db:
            db.execute("INSERT INTO run_steering(run_id,ordinal,message) VALUES(?,?,?)",
                       (prior["run"], 1, "补"))
        before = len(fx.calls)
        error = send(other + "/turns", "POST", dict(message="目标ab", **link), error=True)
        assert "48 KiB" in error["error"] and len(fx.calls) == before
        assert inspect(send, other)["run"] == prior["run"] and len(send(other + "/runs")["runs"]) == 1
        response = turn(send, other, "  目标a  ", **link)
        assert "目标a" in response and "补" in response and inspect(send, other)["round"] == 2
        assert send(other + "/turns", "POST", dict(message="  目标a  ", **link))["duplicate"]
        send(other, "DELETE")
        assert not fx.errors, fx.errors
        send(chat, "DELETE")
    with sqlite3.connect(root / "state.db") as db:
        assert db.execute("SELECT count(*) FROM task_rounds").fetchone() == (0,)
        assert db.execute("PRAGMA foreign_key_check").fetchall() == []
    print("PASS task continuity, user acceptance, effective ceiling, restart, stale requests and explicit resume")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-tasks-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), StreamingModel) as server:
            server.scenario = Fixture()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                suite(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), server)
            finally:
                server.scenario.hold_release.set()
                server.shutdown()
