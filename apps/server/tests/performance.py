"""隔离的 stdio 基准。只在临时目录造数，服务端使用回环模型，输出毫秒分位数。"""
import argparse
import base64
from contextlib import contextmanager
from http.server import ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import queue
import resource
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import quote

from minimal_acceptance import Fixture, StreamingModel, backend, say


def stats(samples):
    values = sorted(samples)
    return {f"p{p}": round(values[math.ceil(len(values) * p / 100) - 1], 3)
            for p in (50, 95, 99, 100)} | {"n": len(values)}


class Workload(Fixture):
    def __init__(self):
        super().__init__()
        self.analysis = threading.Event()
        self.finish = threading.Event()
        self.writers = self.peak_writers = 0

    def respond(self, body):
        prompt = body["input"][-1].get("content", "")
        if "isolation-probe" in prompt:
            self.analysis.set()
            self.finish.wait(10)
            return say("summary")
        if prompt.startswith("write-"):
            with self.cap_lock:
                self.writers += 1
                self.peak_writers = max(self.peak_writers, self.writers)
            time.sleep(.04)
            with self.cap_lock:
                self.writers -= 1
        return super().respond(body)


def seed(binary, root, port):
    with backend(binary, root, port, "minimal") as (_, send):
        for _ in range(3):
            send("conversations", "POST")
    db = sqlite3.connect(root / "state.db")
    with db:
        def message(i):
            text = ("待核验的历史消息 long public text " * 8) + str(i)
            return json.dumps(dict(type="message", role="assistant" if i % 2 else "user",
                                   content=[dict(type="output_text", text=text)] if i % 2 else text),
                              ensure_ascii=False)
        db.executemany("INSERT INTO messages(conversation_id,agent_id,position,payload) VALUES(1,1,?,?)",
                       ((i, message(i)) for i in range(10000)))
        db.execute("INSERT INTO runs(conversation_id,agent_id,input,status) VALUES(2,1,'trace','succeeded')")
        db.executemany("INSERT INTO run_steps(run_id,agent_id,kind,name,status,created_ms) "
                       "VALUES(1,1,'tool','read_file','succeeded',?)", ((i,) for i in range(10000)))
        db.executemany("INSERT INTO runs(conversation_id,agent_id,input,status,message_position) "
                       "VALUES(1,1,'history','succeeded',?)", ((i,) for i in range(0, 10000, 2)))
        db.executemany("INSERT INTO conversations(title,default_agent_id) VALUES(?,1)",
                       ((f"sidebar-{i}",) for i in range(1000)))
        db.execute("UPDATE conversations SET branch_parent_id=1,branch_start=0,branch_group='probe' WHERE id=3")
        db.execute("INSERT INTO messages(conversation_id,agent_id,position,payload) VALUES(3,1,0,?)",
                   (json.dumps(dict(type="message", role="user", content="isolation-probe")),))
        db.execute("INSERT INTO conversation_images(conversation_id,digest,body) VALUES(1,?,zeroblob(8388608))",
                   ("a" * 64,))
    db.close()


@contextmanager
def service(binary, root, port, legacy=False, probe=False):
    env = dict(HOME=str(root), PATH=os.defpath, NO_PROXY="127.0.0.1",
               LLM_API_URL=f"http://127.0.0.1:{port}/v1/responses", LLM_API_KEY="fixture",
               LLM_MODEL="lead", DOGO_FEATURES="minimal", DOGO_DESKTOP_BRANCHES="1",
               DOGO_MAX_MODEL_CONCURRENCY="6", DOGO_RUN_SLOTS="4", DOGO_MAX_UNFINISHED_TURNS="64",
               DOGO_DIAGNOSTICS="1", DOGO_DB_PATH=str(root / "state.db"),
               DOGO_DOCUMENTS_DIR=str(root / "docs"), DOGO_DEFAULT_WORKSPACE=str(root / "ordinary"))
    if probe:
        env["DOGO_PLUGINS"] = "probe"
    proc = subprocess.Popen([str(binary), "--stdio"], cwd=root, env=env,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    replies, metrics = queue.Queue(), []

    def read():
        for line in proc.stdout:
            replies.put(json.loads(line))
        replies.put(None)

    def observe():
        for line in proc.stderr:
            if line.startswith(b"DOGO_DB "):
                metrics.append(dict(field.split("=", 1) for field in line.decode().split()[1:]))
            elif line.startswith(b"DOGO_API "):
                proc.api = dict(field.split("=", 1) for field in line.decode().split()[1:])
            elif not line.startswith((b"DOGO_ENCODE ", b"DOGO_EVENT ")):
                print(line.decode().strip(), flush=True)

    threads = [threading.Thread(target=fn, daemon=True) for fn in (read, observe)]
    for worker in threads:
        worker.start()
    serial = 0

    def submit(path, method="GET", body=None, **options):
        nonlocal serial
        serial += 1
        request = dict(path=path, method=method, body=body or {}, **options)
        if not legacy:
            request["request_id"] = serial
        proc.stdin.write((json.dumps(request) + "\n").encode())
        proc.stdin.flush()
        return serial

    def receive():
        frame = replies.get(timeout=15)
        assert frame is not None, proc.poll()
        return (None, frame) if legacy else (frame["request_id"], frame.get("response", frame))

    def send(*args):
        number = submit(*args)
        response_id, value = receive()
        assert (legacy or number == response_id) and "error" not in value, (args, value)
        return value

    try:
        yield proc, send, submit, receive, metrics
    finally:
        proc.stdin.close()
        try:
            assert proc.wait(timeout=15) == 0
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
            raise
        for worker in threads:
            worker.join(timeout=2)
        proc.stdout.close()
        proc.stderr.close()


def run(binary, root, model, args):
    seed(binary, root, model.server_port)
    with service(binary, root, model.server_port, args.legacy) as (proc, send, submit, receive, metrics):
        def measure(label, path, check, n=args.samples):
            times = []
            for _ in range(n):
                start = time.perf_counter()
                result = send(path)
                times.append(1000 * (time.perf_counter() - start))
                assert check(result), label
            print(label, stats(times), flush=True)

        def process_stats():
            rss = subprocess.check_output(["ps", "-o", "rss=", "-p", str(proc.pid)], text=True)
            threads = subprocess.check_output(["ps", "-M" if sys.platform == "darwin" else "-L",
                                               "-o", "pid=", "-p", str(proc.pid)], text=True)
            return int(rss), len(threads.splitlines()) - int(sys.platform == "darwin")

        send("capabilities")
        measure("history", "conversations/1/messages?limit=30&timeline=true",
                lambda r: len(r["messages"]) == 60 and r["earlier"] == 9940)
        if not args.legacy:
            measure("history-page", "conversations/1/messages?limit=100&before=9800&timeline=true",
                    lambda r: r["earlier"] == 9600 and len(r["messages"]) == 200 and
                    all(m["trace_id"] == 4802 + i and m["timeline"] == [] and m["review"]["count"] == 0
                        for i, m in enumerate(r["messages"][::2])))
        measure("steps", "conversations/2/runs?limit=40&run_id=1",
                lambda r: len(r["runs"][0]["steps"]) == 40 and r["runs"][0]["stats"]["count"] == 10000)
        listing = "conversations?all_scopes=true" + ("" if args.legacy else "&limit=80")
        measure("sidebar", listing, lambda r: len(r["conversations"]) == (1003 if args.legacy else 80))
        missing = listing + "&search=" + quote("完全没有这个关键词")
        measure("miss", missing, lambda r: not r["conversations"])
        measure("late-hit", listing + "&search=text%209999", lambda r: len(r["conversations"]) == 1)
        measure("short", listing + "&search=" + quote("验"), lambda r: len(r["conversations"]) == 1)
        print("rss_kib/threads before image", process_stats(), flush=True)
        image = "conversations/1/images/" + "a" * 64
        transfers = []
        for _ in range(6):
            offset = 0
            start = time.perf_counter()
            while offset < 8388608:
                part = send(image if args.legacy else image + f"?offset={offset}")
                size = len(base64.b64decode(part["data"], validate=True))
                if not args.legacy:
                    assert part["total"] == 8388608 and size <= 768 * 1024
                assert size > 0
                offset += size
            assert offset == 8388608
            transfers.append(1000 * (time.perf_counter() - start))
        print("image", stats(transfers), flush=True)
        print("rss_kib/threads after image", process_stats(), flush=True)

        chat = "conversations/" + str(send("conversations", "POST")["id"])
        run_id = send(chat + "/turns", "POST", dict(message="hold"))["run_id"]
        assert model.scenario.hold_entered.wait(5)
        slow = submit("conversations/3/branch-summary", "POST")
        assert model.scenario.analysis.wait(5)
        timer = threading.Timer(1, model.scenario.finish.set)
        timer.start()
        start = time.perf_counter()
        control = submit(chat + "/turns/" + str(run_id), "DELETE")
        first, result = receive()
        if args.legacy or first == slow:
            assert result.get("text") == "summary", result
            first, result = receive()
            assert args.legacy or first == control
        else:
            assert first == control
        print("stop_ms", round(1000 * (time.perf_counter() - start), 3), flush=True)
        assert "error" not in result, result
        model.scenario.finish.set()
        model.scenario.hold_release.set()
        timer.cancel()
        if not args.legacy:
            assert receive() == (slow, {"text": "summary"})
        chats = ["conversations/" + str(send("conversations", "POST")["id"]) for _ in range(4)]
        metrics.clear()
        for index in range(10):
            for conversation in chats:
                send(conversation + "/turns", "POST", dict(message=f"write-{index}"))
        times, search = [], []
        deadline = time.monotonic() + 30
        while True:
            start = time.perf_counter()
            assert not send(missing)["conversations"]
            search.append(1000 * (time.perf_counter() - start))
            start = time.perf_counter()
            tasks = send("activity")["tasks"]
            times.append(1000 * (time.perf_counter() - start))
            if not tasks:
                break
            assert time.monotonic() < deadline
            time.sleep(.01)
        for conversation in chats:
            runs = send(conversation + "/runs")["runs"]
            assert len(runs) == 10 and all(r["status"] == "succeeded" for r in runs), runs
        assert model.scenario.peak_writers == 4, model.scenario.peak_writers
        print("peak_writers", model.scenario.peak_writers, "activity", stats(times),
              "concurrent-search", stats(search), flush=True)
        if metrics:
            for field in ["wait_us", "hold_us", "sql_us"]:
                print(field, stats([int(row[field]) for row in metrics]), flush=True)
        started = time.monotonic()
        for i in range(args.soak):
            send("activity" if i % 20 else missing)
            if args.delay:
                time.sleep(args.delay)
            if (i+1) % 1000 == 0 or i+1 == args.soak:
                print("seconds/requests/rss_kib/threads/tasks", round(time.monotonic()-started, 2),
                      i+1, *process_stats(), getattr(proc, "api", {}).get("tasks"), flush=True)
                metrics.clear()
        assert not model.scenario.errors, model.scenario.errors
    maximum = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
    print("max child RSS KiB", maximum // 1024 if sys.platform == "darwin" else maximum, flush=True)
    if args.client:
        env = dict(HOME=str(root), PATH=os.defpath, NO_PROXY="127.0.0.1",
                   LLM_API_URL=f"http://127.0.0.1:{model.server_port}/v1/responses",
                   LLM_MODEL="lead", LLM_API_KEY="fixture", DOGO_FEATURES="minimal",
                   DOGO_DB_PATH=str(root / "state.db"), DOGO_DATA_DIR=str(root),
                   DOGO_DEFAULT_WORKSPACE=str(root / "ordinary"), DOGO_TEST_SERVICE=str(binary))
        subprocess.run([str(args.client.resolve())], env=env, cwd=root, check=True, timeout=30)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--legacy", action="store_true", help="对照旧版串行管道")
    parser.add_argument("--samples", type=int, default=30)
    parser.add_argument("--soak", type=int, default=0, help="额外的连续请求数，每 20 次穿插一次搜索")
    parser.add_argument("--delay", type=float, default=0, help="连续请求之间的间隔秒数")
    parser.add_argument("--client", type=Path, help="可选的 SwiftUI 基准程序")
    arguments = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="dogo-bench-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), StreamingModel) as server:
            server.scenario = Workload()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                run(arguments.binary.resolve(), Path(tmp).resolve(), server, arguments)
            finally:
                server.scenario.finish.set()
                server.scenario.hold_release.set()
                server.shutdown()
