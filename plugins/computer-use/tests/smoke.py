"""在仓库根目录运行。只操作本次启动的夹具，不修改系统授权，不连接远端模型。"""
import argparse
import json
import os
import sqlite3
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

base = Path(__file__).resolve().parents[1]
binary = Path("target/desktop-build/Contents/MacOS").resolve()
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, default=binary / "dogoharness")
server = parser.parse_args().binary.resolve()
history = []
errors = []
target = {}


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def respond(self, body):
        tools = {d["function"]["name"] for d in body.get("tools", [])}
        messages = body["messages"]
        if messages[-1]["content"] in ("disabled", "readonly"):
            assert "computer_call" not in tools and "computer_tools" not in tools
            assert "Fixture Test Click" not in str(messages) and "base64," not in str(messages)
            history.append(messages[-1]["content"])
            return {"content": "ok"}
        assert {"computer_call", "computer_tools"} <= tools
        step = len(history)
        last = next((m["content"] for m in reversed(messages) if m["role"] == "tool"), "")
        name, args = "computer_tools", {}
        if step == 1:
            pass
        elif step == 2:
            assert "browser_cdp" in last and "get_window_state" in last and "run_steps" in last
            args = {"name": "get_window_state"}
        elif step == 3:
            assert "inputSchema" in last
            name, args = "computer_call", {"name": "list_windows", "arguments": {"pid": fixture.pid}}
        elif step in (4, 6):
            if step == 4:
                result = json.loads(last.splitlines()[-1])
                windows = [w for w in result["windows"] if w.get("title") == "DogO Cua · Target"]
                assert len(windows) == 1
                target.update(pid=fixture.pid, window_id=windows[0]["window_id"])
            name, args = "computer_call", {"name": "get_window_state", "arguments":
                dict(target, tree_format="both", include_screenshot=True, max_image_dimension=800)}
        elif step in (5, 7):
            assert any("base64," in str(m) for m in messages if m["role"] == "user")
            snapshot = json.loads(last.splitlines()[-1])
            assert snapshot["pid"] == fixture.pid and fixture.poll() is None
            if step == 7:
                assert "Fixture clicks: 1" in last
                history.append("verified")
                return {"content":"done"}
            time.sleep(1)  # allow the local preview to deliver a frame
            assert "Fixture clicks: 0" in last
            token, = [e["element_token"] for e in snapshot["elements"] if e.get("label") == "Fixture Test Click"]
            name, args = "computer_call", {"name":"click", "arguments":dict(target, element_token=token)}
        else:
            raise AssertionError("unexpected step")
        history.append(args.get("name", name))
        return {"tool_calls":[dict(index=0, type="function", id=f"call{step}",
                function=dict(name=name, arguments=json.dumps(args)))]}

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        try:
            delta = self.respond(body)
        except Exception as e:
            import traceback
            traceback.print_exc()
            errors.append(type(e).__name__)
            delta = {"content":"test failed"}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(b"data: " + json.dumps({"choices":[{"delta":delta}]}).encode() + b"\n\ndata: [DONE]\n\n")


with tempfile.TemporaryDirectory(dir="target") as tmp:
    root = Path(tmp).resolve()
    exe = root / "smoke"
    (root / "supervisor").mkdir()
    (root / "supervisor/POLICY.md").write_text("---\nenabled: false\n---\nfixture\n")
    (root / "cua-driver").symlink_to(binary / "cua-driver")
    (root / "cua-guard").symlink_to(binary / "cua-guard")
    core = Path("apps/desktop/Sources/Core")
    subprocess.run(["swiftc", "-D", "DOGO_CUA", "-module-cache-path", "target/desktop-swift-cache",
                    core/"Service.swift", core/"PipeTransport.swift", core/"Models.swift", *base.glob("*.swift"),
                    base/"tests/Smoke.swift", "-o", exe], check=True)
    stage = Path(subprocess.check_output(["zsh", "apps/desktop/tests/build-cua-fixture.zsh"], text=True).strip())
    fixture = subprocess.Popen([stage/"DogO Cua target.app/Contents/MacOS/fixture"])
    try:
        time.sleep(1)
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as http:
            threading.Thread(target=http.serve_forever, daemon=True).start()
            env = {k: v for k, v in os.environ.items() if not k.startswith(("DOGO_", "LLM_"))}
            subprocess.run([exe, root, server, str(http.server_port), str(fixture.pid)],
                           env=env, timeout=65, check=True)
            http.shutdown()
        print(history)
        assert not errors and history[-3:] == ["verified", "readonly", "disabled"]
        with sqlite3.connect(root/"smoke.db") as db:
            assert not db.execute("select 1 from messages where payload like '%base64,%'").fetchall()
        print("PASS: task limits, driver discovery, screenshot, approved click, readback, private history")
    finally:
        fixture.terminate()
        fixture.wait(timeout=5)
