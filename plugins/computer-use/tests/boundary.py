"""DogO 本地协议回归。模拟模型和桌面收发，运行真实 Rust 服务，不启动 GUI 或驱动。"""
import argparse
import json
import os
import select
import sqlite3
import subprocess
import tempfile
import threading
import time
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

BINARY = Path(__file__).resolve().parents[3] / "target/desktop-build/Contents/MacOS/dogoharness"
FRAME = ("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0l"
         "EQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
DRIVER = {"computer_tools", "computer_call"}
MODES = ["manual", "full", "workspace"]


def disable_supervisor(root):
    # 此测试逐次校验驱动请求。调度/复盘由独立的 supervisor_flow 覆盖。
    policy = Path(root) / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nenabled: false\n---\nfixture\n")



def call(label, method):
    args = {"name": method, "arguments": {"pid": 123, "window_id": 456}}
    if method == "click":
        args["arguments"]["element_token"] = "sf1234567:3"
    return {"tool_calls": [dict(index=0, type="function", id=label,
            function=dict(name="computer_call", arguments=json.dumps(args)))]}


class Model(BaseHTTPRequestHandler):
    """用用户输入标记场景，回执按模型实际收到的字段校验。"""
    def log_message(self, *_):
        pass

    def respond(self, body):
        messages = body["messages"]
        tools = {d["function"]["name"] for d in body.get("tools", [])}
        label = next(m["content"] for m in reversed(messages)
                     if m["role"] == "user" and isinstance(m["content"], str))
        scenario = label.split("-")[0]
        last = next((m["content"] for m in reversed(messages) if m["role"] == "tool"), None)
        if scenario == "parallel" and label.split("-")[-1].isdigit():
            expected = "eyes" if int(label.split("-")[-1]) % 2 else "blind"
            assert body["model"] == expected, (label, body["model"])
        if scenario in ("readonly", "denied", "downgrade"):
            if scenario == "readonly":
                assert tools.isdisjoint(DRIVER)
            if last is None:
                return call(label, "click")
            assert "not_executed" in last
            if scenario == "downgrade":
                assert tools.isdisjoint(DRIVER)
        elif scenario == "off":
            assert tools.isdisjoint(DRIVER) and "base64," not in str(messages)
            assert "private/" not in str(messages)
        elif scenario == "pause" and "断点恢复" in str(messages):
            # 只接受按实际执行状态生成的摘要，既不重发 click，也不应看到旧参数、窗口原文和截图。
            receipt = {"pending": "not_executed", "claimed": "completed", "revoked": "completed",
                       "error": "failed"}[label.split("-")[1]]
            assert "click=" + receipt in str(messages), (label, messages)
            assert not any(secret in str(messages) for secret in ("private/", "sf1234567:3", "base64,"))
            assert tools.isdisjoint(DRIVER) == (label == "pause-revoked")
        elif scenario == "batch":
            assert body["model"] == "eyes"
            if last is None:
                batch = call("observe", "get_window_state")
                click, = call("act", "click")["tool_calls"]
                batch["tool_calls"].append(dict(click, index=1))
                return batch
            assert [m["content"] for m in messages if m["role"] == "tool"] == ["before", "after"]
            assert "base64," not in str(messages), "stale frame from before the click"
        elif last is None:
            assert DRIVER <= tools and "computer_click" not in tools, tools
            return call(label, "click" if scenario in ("unknown", "pause") else "get_window_state")
        elif scenario == "revoke":
            assert tools.isdisjoint(DRIVER)
            assert "not_executed" in last
        elif scenario == "unknown" and '"unknown"' in last:
            return call("confirm", "get_window_state")
        elif scenario == "stable":
            n = sum(m["role"] == "tool" for m in messages)
            if n < 10:
                return call(f"read{n}", "get_window_state")
        else:
            assert last == "private/" + label, (label, last[:100])
            expected = scenario in ("parallel", "large") and body["model"] == "eyes"
            assert str(messages).count(FRAME) == int(expected), (label, body["model"])
            assert ("base64," in str(messages)) == expected
        return {"content": "ok/" + label}

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        try:
            delta = self.respond(body)
        except Exception as error:
            import traceback
            self.server.errors.append(traceback.format_exc())
            delta = {"content": str(error)}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(b"data: " + json.dumps({"choices": [{"delta": delta}]}).encode()
                         + b"\n\ndata: [DONE]\n\n")


class Harness:
    def __init__(self, proc, errors):
        self.proc = proc
        self.errors = errors
        self.count = Counter()
        index = self.send("agents")
        self.identity = index["default_agent_id"]
        assert index["agents"] == [dict(id=self.identity, name="DogO", model="blind")]

    def send(self, path, method="GET", *, reject=False, **payload):
        self.proc.stdin.write(json.dumps(dict(path=path, method=method, body=payload)) + "\n")
        self.proc.stdin.flush()
        assert select.select([self.proc.stdout], [], [], 8)[0], path
        result = json.loads(self.proc.stdout.readline())
        assert ("error" in result) == reject, (path, result)
        return result

    def enable(self, enabled):
        path = f"agents/{self.identity}/tools"
        self.send(path, "PUT", **dict(self.send(path), computer_use=enabled))
        assert self.send(path)["computer_use"] == enabled

    def start(self, label, model="blind", mode="full", chat=None):
        if chat is None:
            chat = self.send("conversations", "POST")["id"]
        run = self.send(f"conversations/{chat}/turns", "POST", permission_mode=mode, inference={"model":model}, message=label)["run_id"]
        return chat, run

    def wait(self, job, terminal=None, *, or_step=False):
        chat, run = job
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            turns = self.send(f"conversations/{chat}/progress")["turns"]
            if not turns:
                assert not self.errors, self.errors[:2]
                r, = self.send(f"conversations/{chat}/runs?run_id={run}&limit=50")["runs"]
                assert r["status"] == terminal, (job, r["status"], terminal, r.get("error"))
                return r
            if (or_step or not terminal) and turns[0].get("computer_step"):
                return turns[0]["computer_step"]
            time.sleep(.005)
        raise TimeoutError((job, terminal, turns))

    def reply(self, job, step, action="claim", *, reject=None, text="", **payload):
        chat, run = job
        result = self.send(f"conversations/{chat}/turns/{run}/window", "POST",
                           step=step, action=action, text=text, reject=bool(reject), **payload)
        self.count[reject or action] += 1
        return result

    def parallel(self, waves, width):
        for wave in range(waves):
            labels = [f"parallel-{wave}-{i}" for i in range(width)]
            jobs = [self.start(label, "eyes" if i % 2 else "blind", MODES[(i + wave) % len(MODES)])
                    for i, label in enumerate(labels)]
            # 不同会话、模型及权限组合同时请求操作桌面。一次只允许一个运行暴露可领取的步骤。
            remaining = set(range(width))
            steps = set()
            while remaining:
                deadline = time.monotonic() + 12
                while True:
                    states = {i: self.send(f"conversations/{jobs[i][0]}/progress")["turns"][0]
                              for i in remaining}
                    ready = [i for i, s in states.items() if s.get("computer_step")]
                    if ready:
                        assert len(ready) == 1, ready
                        break
                    assert time.monotonic() < deadline, states
                    time.sleep(.005)
                i, = ready
                remaining.remove(i)
                job, step = jobs[i], states[i]["computer_step"]
                assert step not in steps
                steps.add(step)
                other_chat, other_run = jobs[i - 1]
                self.reply(job, step + 1, reject="wrong_step")
                self.reply((job[0], other_run), step, reject="wrong_run")
                self.reply((other_chat, job[1]), step, reject="wrong_chat")
                self.reply(job, step, "done", reject="before_claim", text="bad")
                claim = self.reply(job, step)
                assert claim["agent_id"] == self.identity
                assert claim["arguments"]["name"] == "get_window_state"
                self.reply(job, step, reject="duplicate_claim")
                for j in remaining:
                    current = self.send(f"conversations/{jobs[j][0]}/progress")["turns"]
                    assert not current[0].get("computer_step"), current
                self.reply(job, step, "done", text="private/" + labels[i], frame=FRAME)
                self.reply(job, step, "done", reject="duplicate_result", text="bad")
            for job in jobs:
                self.wait(job, "succeeded")
        print("parallel", waves, "x", width, dict(self.count), flush=True)

    def ownership(self):
        a = self.start("batch", "eyes")
        observe = self.wait(a)
        self.reply(a, observe)
        b = self.start("parallel-wait")
        c = self.start("parallel-cancel")
        for job in (b,c):
            for _ in range(100):
                turn, = self.send(f"conversations/{job[0]}/progress")["turns"]
                assert "computer_step" not in turn
                if turn.get("computer_waiting"):
                    break
                time.sleep(.01)
            assert turn.get("computer_waiting")
        self.send(f"conversations/{c[0]}/turns/{c[1]}", "DELETE")
        self.wait(c, "cancelled")
        self.reply(a, observe, "done", text="before")
        click = self.wait(a)
        assert self.reply(a, click)["arguments"]["name"] == "click"
        assert not self.send(f"conversations/{b[0]}/progress")["turns"][0].get("computer_step")
        self.reply(a, click, "done", text="after")
        self.wait(a, "succeeded")
        step = self.wait(b)
        self.reply(b, step)
        self.reply(b, step, "done", text="private/parallel-wait")
        self.wait(b, "succeeded")
        print("PASS desktop serial handoff, grouped actions and waiting cancellation")

    def permissions(self):
        self.wait(self.start("readonly", "eyes", mode="read_only"), "succeeded")
        for mode in ("manual", "workspace"):
            job = self.start("denied-" + mode, "eyes", mode=mode)
            path = f"conversations/{job[0]}"
            for _ in range(300):
                turn, = self.send(path + "/progress")["turns"]
                assert not turn.get("computer_step"), turn
                if turn.get("command"):
                    break
                time.sleep(.01)
            card = turn["command"]
            assert card["tool"] == "computer_call" and card["once"] and card["pending"]
            assert json.loads(card["arguments"])["name"] == "click"
            self.send(f'{path}/turns/{job[1]}/commands/{card["id"]}', "POST", allow=False)
            self.wait(job, "succeeded")
        job = self.start("downgrade")
        step = self.wait(job)
        self.send(f"conversations/{job[0]}/turns/{job[1]}/permission", "POST", mode="read_only")
        self.reply(job, step, reject="revoked_before_claim")
        self.wait(job, "succeeded")
        print("PASS read-only, denied desktop actions and live permission downgrade")

    def edges(self):
        job = self.start("revoke")
        step = self.wait(job)
        self.enable(False)
        self.reply(job, step, reject="revoked")
        self.wait(job, "succeeded")
        self.enable(True)

        job = self.start("unknown")
        step = self.wait(job)
        assert self.reply(job, step)["arguments"]["name"] == "click"
        self.reply(job, step, "unknown")
        check = self.wait(job)
        assert check != step
        assert self.reply(job, check)["arguments"]["name"] == "get_window_state"
        self.reply(job, check, "done", text="private/unknown")
        assert self.wait(job, "succeeded")["stats"]["unknown"] == 1

        for claimed in (False, True):
            job = self.start("cancel")
            step = self.wait(job)
            if claimed:
                self.reply(job, step)
            self.send(f"conversations/{job[0]}/turns/{job[1]}", "DELETE")
            self.wait(job, "cancelled")
            self.reply(job, step, "done" if claimed else "claim", reject="cancelled", text="late")

        for case in ("pending", "claimed", "unknown", "error", "revoked"):
            job = self.start("pause-" + case, "eyes")
            step = self.wait(job)
            if case != "pending":
                assert self.reply(job, step)["arguments"]["name"] == "click"
            path = f"conversations/{job[0]}/runs/{job[1]}"
            self.send(path + "/pause", "POST")
            if case != "pending":
                action = case if case in ("error", "unknown") else "done"
                self.reply(job, step, action, text="private/pause-" + case, frame=FRAME)
            self.wait(job, "paused")
            self.reply(job, step, reject="paused")
            if case == "unknown":
                assert "结果未知" in self.send(path + "/resume", "POST", reject=True)["error"]
                continue
            if case == "revoked":
                self.enable(False)
            assert self.send(path + "/resume", "POST")["run_id"] == job[1]
            resumed = self.wait(job, "succeeded", or_step=True)
            assert isinstance(resumed, dict), ("unexpected repeated click", case, resumed)
            if case == "revoked":
                self.enable(True)

        # 同批先观察后点击，点击无图时不能把旧截图当成操作后的窗口。
        job = self.start("batch", "eyes")
        observe = self.wait(job)
        assert self.reply(job, observe)["arguments"]["name"] == "get_window_state"
        self.reply(job, observe, "done", text="before", frame=FRAME)
        click = self.wait(job)
        assert click != observe and self.reply(job, click)["arguments"]["name"] == "click"
        self.reply(job, click, "done", text="after")
        assert self.wait(job, "succeeded")["stats"]["calls"] == 2

        job = self.start("large", "eyes")
        step = self.wait(job)
        self.reply(job, step)
        self.reply(job, step, "done", text="x" * (128 * 1024 + 1), reject="oversized")
        self.reply(job, step, "done", text="private/large", frame=FRAME)
        self.wait(job, "succeeded")
        self.enable(False)
        self.wait(self.start("off", "eyes", chat=job[0]), "succeeded")
        print("PASS revoke, unknown→read, cancel, pause/resume, batch frame expiry, oversize, private history")

        self.enable(True)
        job = self.start("stable")
        reads = 0
        for _ in range(10):
            step = self.wait(job, "paused", or_step=True)
            if isinstance(step, dict):
                assert step["stats"]["loop_pause"]
                break
            reads += 1
            self.reply(job, step)
            self.reply(job, step, "done", text="unchanging window")
        assert reads == 7, reads
        print("PASS identical get_window_state reads pause safely after", reads)


def independent_process(owner, binary, env, errors):
    # 同一登录桌面下，不同数据库、不同服务和相同的本地运行编号也必须互斥。
    with tempfile.TemporaryDirectory() as folder:
        disable_supervisor(folder)
        other = dict(env, HOME=folder, DOGO_DB_PATH=str(Path(folder) / 'other.db'),
                     DOGO_DEFAULT_WORKSPACE=folder, TMPDIR=folder)
        with subprocess.Popen([str(binary.resolve()), "--stdio"], cwd=folder, env=other, text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
            try:
                peer = Harness(proc, errors)
                peer.enable(True)
                first = owner.start("parallel-first")
                step = owner.wait(first)
                owner.reply(first, step)
                second = peer.start("parallel-second", mode="manual")
                for _ in range(100):
                    turn, = peer.send(f"conversations/{second[0]}/progress")["turns"]
                    assert "computer_step" not in turn
                    if turn.get("computer_waiting"):
                        break
                    time.sleep(.01)
                assert turn.get("computer_waiting")
                owner.reply(first, step, "done", text="private/parallel-first")
                owner.wait(first, "succeeded")
                next_step = peer.wait(second)
                peer.reply(second, next_step)
                peer.reply(second, next_step, "done", text="private/parallel-second")
                peer.wait(second, "succeeded")
                print("PASS global desktop serialization across application instances")
            finally:
                proc.stdin.close()
                proc.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=BINARY)
    parser.add_argument("--waves", type=int, default=16)
    parser.add_argument("--width", type=int, default=8, choices=range(2, 33))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        server.errors = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        disable_supervisor(tmp)
        db = str(Path(tmp) / "test.db")
        env = dict(HOME=tmp, PATH=os.defpath, TMPDIR=tmp, DOGO_DB_PATH=db, DOGO_DEFAULT_WORKSPACE=tmp,
                   DOGO_DESKTOP_CUA="1", DOGO_RUN_SLOTS=str(args.width), DOGO_MAX_MODEL_CONCURRENCY="4",
                   DOGO_MAX_UNFINISHED_TURNS=str(args.width), DOGO_VISION_MODELS="eyes",
                   LLM_API_URL=f"http://127.0.0.1:{server.server_port}/chat/completions",
                   LLM_MODEL="blind", LLM_MODELS="eyes", LLM_API_KEY="fake")
        with subprocess.Popen([str(args.binary.resolve()), "--stdio"], cwd=tmp, env=env, text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
            try:
                h = Harness(proc, server.errors)
                h.enable(True)
                h.permissions()
                h.parallel(args.waves, args.width)
                if args.width >= 3:
                    h.ownership()
                h.edges()
                independent_process(h, args.binary, env, server.errors)
            finally:
                proc.stdin.close()
                try:
                    assert proc.wait(timeout=10) == 0
                except subprocess.TimeoutExpired:
                    proc.kill()
                    raise
                server.shutdown()
            assert not server.errors, server.errors[:2]
        with sqlite3.connect(db) as con:
            for table, col in [("messages", "payload"), ("run_checkpoints", "exchange"),
                               ("run_steps", "result"), ("step_outputs", "output")]:
                assert con.execute(f"SELECT count(*) FROM {table} WHERE {col} LIKE '%base64,%'").fetchone()[0] == 0
            print("PASS no persisted frames. Run totals:", dict(con.execute("SELECT status, count(*) FROM runs GROUP BY status")))


if __name__ == "__main__":
    main()
