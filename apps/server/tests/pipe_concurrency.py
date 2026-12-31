"""同一条真实 stdio 上验证回执、乱序分发、过载、取消、维护互斥及 EOF。"""
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time

from minimal_acceptance import StreamingModel, backend, pending, wait_for
from performance import Workload, service


def shutdown_queue(binary, root, server):
    """EOF 会取消两个运行中的会话，等待模型和排在队尾的任务都不能发起推理。"""
    scenario = server.scenario
    scenario.hold_entered.clear()
    scenario.hold_release.clear()
    before = len(scenario.calls)
    try:
        with backend(binary, root, server.server_port, "minimal", concurrency=1) as (proc, send):
            a, b = ["conversations/" + str(send("conversations", "POST")["id"]) for _ in range(2)]
            active = send(a + "/turns", "POST", dict(message="hold"))["run_id"]
            assert scenario.hold_entered.wait(5)
            waiting = send(b + "/turns", "POST", dict(message="waiting"))["run_id"]
            wait_for(send, b, lambda p: p["turns"] and p["turns"][0].get("running_model"))
            queued = [send(path + "/turns", "POST", dict(message=label))["run_id"]
                      for path, label in [(a, "later"), (b, "other")]]
            for path in (a, b):
                assert [t["status"] for t in send(path + "/progress")["turns"]] == ["running", "queued"]
            proc.stdin.close()
            assert proc.wait(timeout=4) == 0
    finally:
        scenario.hold_release.set()
    assert len(scenario.calls) == before + 1, "服务退出时启动了排队任务"
    # 在重启修复遗留记录之前核对持久状态。
    with sqlite3.connect(root / "state.db") as db:
        statuses = dict(db.execute("SELECT id,status FROM runs WHERE id>=?", (active,)))
        assert statuses == {active: "cancelled", waiting: "cancelled", **dict.fromkeys(queued, "interrupted")}, statuses
        assert not db.execute("SELECT 1 FROM run_steps WHERE run_id IN (?,?,?)", [waiting, *queued]).fetchone()
    db.close()
    with backend(binary, root, server.server_port, "minimal") as (_, send):
        assert not send(a + "/progress")["turns"] and not send(b + "/progress")["turns"]
        assert all(row.get("content") != "other" for row in send(b + "/messages")["messages"])
        question, = [row for row in send(b + "/messages?timeline=true")["messages"]
                     if row.get("trace_id") == queued[1]]
        assert question["content"] == "other" and question["retryable"]
        assert send(b + "/runs")["runs"][-1]["status"] == "interrupted"
        assert len(scenario.calls) == before + 1
        send(f"{b}/runs/{queued[1]}/resume", "POST", {})
        wait_for(send, b, lambda p: not p["turns"])
        assert send(b + "/runs")["runs"][-1]["status"] == "succeeded"
        assert len(scenario.calls) == before + 2
    print("PASS EOF interrupts queued turns until explicit resume")


def check(binary, root, server):
    port = server.server_port
    with backend(binary, root, port, "minimal") as (_, send):
        for _ in range(3):
            send("conversations", "POST")
    with sqlite3.connect(root / "state.db") as db:
        db.execute("UPDATE conversations SET branch_parent_id=1,branch_start=0 WHERE id=2")
        db.execute("INSERT INTO messages(conversation_id,agent_id,position,payload) VALUES(2,1,0,?)",
                   (json.dumps(dict(type="message", role="user", content="isolation-probe")),))
        db.execute("INSERT INTO conversation_images(conversation_id,digest,body) VALUES(2,?,zeroblob(10485760))",
                   ("a" * 64,))
        text = "工具回执" * 20000 + "结尾"
        run = db.execute("INSERT INTO runs(conversation_id,agent_id,input,status) "
                         "VALUES(2,1,'work','succeeded')").lastrowid
        step = db.execute("INSERT INTO run_steps(run_id,agent_id,kind,name,status,result) "
                          "VALUES(?,1,'tool','test','completed',?)", (run, text)).lastrowid
    db.close()

    summary = "conversations/2/branch-summary"
    chat = "conversations/3"
    scenario = server.scenario
    probe = "probe" in sys.argv[2:]
    with service(binary, root, port, probe=probe) as (proc, send, submit, receive, metrics):
        def cancel(number):
            print_frame = json.dumps({"cancel": number}) + "\n"
            proc.stdin.write(print_frame.encode())
            proc.stdin.flush()

        if probe:
            status = send("plugins/probe")
            assert status["started"]
            deadline = time.monotonic() + 3
            while send("plugins/probe")["ticks"] <= status["ticks"]:
                assert time.monotonic() < deadline
                time.sleep(.02)
        entry, = send("conversations/2/runs")["runs"][0]["steps"]
        assert entry["result"] is None and entry["result_bytes"] == len(text.encode())
        result_path = f"/runs/{run}/steps/{step}/result"
        offset, received = 0, ""
        while offset is not None:
            part = send("conversations/2" + result_path + f"?offset={offset}")
            assert len(part["text"].encode()) <= 65536 and part["total"] == entry["result_bytes"]
            received += part["text"]
            offset = part["next"]
            assert offset is None or offset == len(received.encode())
        assert received == text
        wrong = submit("conversations/1" + result_path)
        number, result = receive()
        assert wrong == number and "error" in result
        # 让真实的 MCP 子进程接收握手但不回答。取消后不能留下连接记录或孤立进程。
        marker = root / "mcp.started"
        helper = root / "waiting_mcp.py"
        helper.write_text("""import os, sys, pathlib, time
sys.stdin.readline()
pathlib.Path(sys.argv[1]).write_text(str(os.getpid()))
time.sleep(12)
""")
        servers = "agents/1/mcp/servers"
        mcp = submit(servers, "POST", dict(name="waiting", type="stdio", command=sys.executable,
                                          args=[str(helper), str(marker)]), background=True)
        assert receive() == (mcp, {"request_id": mcp, "task_id": mcp})
        deadline = time.monotonic() + 5
        while not marker.exists() or not marker.stat().st_size:
            assert time.monotonic() < deadline, "未发起 MCP 握手"
            time.sleep(.01)
        pid = int(marker.read_text())
        assert "plugins" in send("capabilities")
        cancel(mcp)
        number, result = receive()
        assert number == mcp and "取消" in result["error"]
        assert not send(servers)["servers"]
        deadline = time.monotonic() + 4
        while True:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                break
            assert time.monotonic() < deadline, "MCP 握手取消后子进程仍然存活"
            time.sleep(.02)

        policy = "agents/1/tools"
        send(policy, "PUT", dict(send(policy), run_command=True))
        _, approve = pending(send, "conversations/1", "printf forbidden > blocked.txt")
        rid = send(chat + "/turns", "POST", {"message": "hold"})["run_id"]
        assert scenario.hold_entered.wait(5)
        # 四个正在等待远端的模型和四个已排队的任务。第九个必须快速拒绝。
        waiting = set()
        for _ in range(8):
            slow = submit(summary, "POST", background=True)
            assert receive() == (slow, {"request_id": slow, "task_id": slow})
            waiting.add(slow)
        assert scenario.analysis.wait(3)
        rejected = submit(summary, "POST", background=True)
        number, result = receive()
        assert number == rejected and "过多" in result["error"]
        assert not scenario.finish.is_set()
        start = time.monotonic()
        send(chat + "/turns/" + str(rid), "DELETE")
        assert time.monotonic() - start < 3 and not scenario.finish.is_set()
        assert "plugins" in send("capabilities")
        assert not send("grok", "POST", {"action": "cancel"})["pending"]
        send(approve, "POST", {"allow": False})
        wait_for(send, "conversations/1", lambda progress: not progress["turns"])
        assert not (root / "ordinary" / "blocked.txt").exists()
        assert not scenario.finish.is_set()
        for operation in ("backup", "restore"):
            number = submit("local-data/" + operation, "POST", dict(directory=str(root.parent), confirm=True))
            returned, result = receive()
            assert returned == number and "独占" in result["error"]
        for number in sorted(waiting, reverse=True):
            cancel(number)
        for _ in range(len(waiting)):
            number, result = receive()
            assert "取消" in result["error"]
            waiting.remove(number)
        scenario.hold_release.set()
        wait_for(send, chat, lambda progress: not progress["turns"])
        timeout = submit(summary, "POST", timeout_ms=70)
        number, result = receive()
        assert timeout == number and "超时" in result["error"] and proc.poll() is None
        cancel(timeout)  # 已结束的请求不能打断后续读写
        too_large = submit("conversations/2/images/" + "a" * 64)
        number, result = receive()
        assert number == too_large and "过大" in result["error"]
        assert "plugins" in send("capabilities")
        # 同一组短请求可以无序结束，备份一定在先前修改之后执行。
        changed = submit(chat, "PATCH", {"title": "snapshot"})
        backup = submit("local-data/backup", "POST", dict(directory=str(root.parent)))
        number, result = receive()
        assert number == changed and result["title"] == "snapshot"
        number, result = receive()
        assert number == backup and "directory" in result, result
        snapshot = Path(result["directory"])
        with sqlite3.connect(snapshot / "dogoharness.sqlite3") as db:
            assert db.execute("SELECT title FROM conversations WHERE id=3").fetchone() == ("snapshot",)
        db.close()
        send(chat, "PATCH", {"title": "after"})
        restored = submit("local-data/restore", "POST", dict(directory=str(snapshot), confirm=True))
        number, result = receive()
        assert number == restored and "directory" in result
        assert proc.wait(timeout=10) == 0
        assert metrics
    with service(binary, root, port) as (proc, send, submit, receive, _):
        assert send(chat + "/messages")["conversation"]["title"] == "snapshot"
        scenario.analysis.clear()
        last = submit(summary, "POST", background=True)
        assert receive()[0] == last
        assert scenario.analysis.wait(3)
        # 模型不返回，关闭输入仍须取消路由并释放独占锁。
        proc.stdin.close()
        assert proc.wait(timeout=4) == 0
    with backend(binary, root, port, "minimal") as (_, send):
        send("capabilities")
    # 分支总结都在收到回包前取消、超时或退出，不能凭请求内容估算用量。
    with sqlite3.connect(root / "state.db") as db:
        assert not db.execute("SELECT 1 FROM auxiliary_usage").fetchone()
    db.close()
    shutdown_queue(binary, root, server)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-pipe-") as directory:
        with ThreadingHTTPServer(("127.0.0.1", 0), StreamingModel) as model:
            model.scenario = Workload()
            threading.Thread(target=model.serve_forever, daemon=True).start()
            try:
                root = Path(directory).resolve() / "user"
                root.mkdir()
                check(Path(sys.argv[1]).resolve(), root, model)
                assert not model.scenario.errors, model.scenario.errors
            finally:
                model.scenario.hold_release.set()
                model.scenario.finish.set()
                model.shutdown()
