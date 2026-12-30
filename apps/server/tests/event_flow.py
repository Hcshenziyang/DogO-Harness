"""验证服务级运行事件会唤醒桌面私有管道，且任务不依赖定时轮询。"""
import json
import os
import select
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from minimal_acceptance import COORDINATOR_TOOLS, task_context


class Model(BaseHTTPRequestHandler):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = request["messages"]
        if "DOGO_TASK_COORDINATOR" in messages[0]["content"]:
            data = json.loads(messages[-1]["content"])
            expected_tools = COORDINATOR_TOOLS if "knowledge" in data else COORDINATOR_TOOLS - {"manage_knowledge","remember_and_reply"}
            assert {tool["function"]["name"] for tool in request["tools"]} == expected_tools
            assert task_context(data)["goal"] == "wake"
            self.server.phases.append(data["phase"])
            if data["phase"] == "start":
                message = {"role": "assistant", "content": None, "tool_calls": [{
                    "id": "check-event-flow", "type": "function",
                    "function": {"name": "execute_agent", "arguments": json.dumps({"message": "Proceed"})},
                }]}
            else:
                assert data["phase"] == "delivery" and data["result"] == "ok"
                submitted, result = messages[-3:-1]
                assert submitted["role"] == "assistant"
                previous_call, = submitted["tool_calls"]
                assert previous_call["id"] == "check-event-flow" and previous_call["function"]["name"] == "execute_agent"
                assert json.loads(previous_call["function"]["arguments"]) == {"message": "Proceed"}
                assert result["role"] == "tool" and result["tool_call_id"] == previous_call["id"]
                assert result["content"], result
                message = {"role": "assistant", "content": "ok"}
        else:
            assert messages[-1] == {"role": "user", "content": "wake"}, messages[-1]
            self.server.phases.append("executor")
            self.server.execution = request
            message = {"role": "assistant", "content": "ok"}
        self.server.requests.append(request)
        body = json.dumps({
            "choices": [{
                "finish_reason": "tool_calls" if "tool_calls" in message else "stop",
                "message": message,
            }]
        }).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def client(proc):
    def send(path, method="GET", body=None):
        proc.stdin.write(json.dumps({"method": method, "path": path, "body": body or {}}) + "\n")
        proc.stdin.flush()
        assert select.select([proc.stdout], [], [], 5)[0], path
        result = json.loads(proc.stdout.readline())
        assert "error" not in result, result
        return result

    return send


def run(binary, features):
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder).resolve()
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            server.phases = []
            server.requests = []
            threading.Thread(target=server.serve_forever, daemon=True).start()
            env = {
                key: value
                for key, value in os.environ.items()
                if not key.startswith("DOGO_") and not key.startswith("LLM_")
            }
            env.update({
                "LLM_API_URL": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                "LLM_API_KEY": "test",
                "LLM_MODEL": "remote",
                "DOGO_DB_PATH": str(root / "test.db"),
                "DOGO_DEFAULT_WORKSPACE": str(root / "workspace"),
                "DOGO_CHATGPT_DIR": str(root / "chatgpt"),
                "DOGO_PIPE_EVENTS": "1",
                "DOGO_DOCUMENTS_DIR": str(root / "docs"),

                "NO_PROXY": "127.0.0.1",
            })
            # 比较默认挂载和显式关闭，检查实际到达模型的指令与工具定义。
            if features == "off":
                env["DOGO_FEATURES"] = "minimal"
            folder = root / "docs/agents/1"
            folder.mkdir(parents=True)
            (folder / "INSTRUCTIONS.md").write_text("always-load-instructions")
            (folder / "MEMORY.md").write_text("private-entry-fixture")
            (folder / "detail-fixture.md").write_text("never-eagerly-load")
            proc = subprocess.Popen(
                [binary, "--stdio"],
                cwd=root,
                env=env,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            stderr = []
            reader = threading.Thread(target=lambda: stderr.extend(line.rstrip() for line in proc.stderr))
            reader.start()
            try:
                send = client(proc)
                expected = ["compression"] if features != "off" and sys.argv[4] == "compression" else []
                if features != "off" and sys.argv[3] == "triggers":
                    expected += ["greeting", "scheduler"]
                if features != "off" and sys.argv[6] == "knowledge-sync":
                    expected.append("knowledge-sync")
                caps = send("capabilities")
                assert caps["features"] == caps["plugins"] == expected, caps
                chat = send("conversations", "POST")
                path = f"conversations/{chat['id']}"
                send(path + "/turns", "POST", {"message": "wake"})
                for _ in range(250):
                    if not send(path + "/progress")["turns"]:
                        break
                    time.sleep(.02)
                else:
                    raise AssertionError("运行没有结束")
                deadline = time.time() + 5
                while time.time() < deadline:
                    if f"DOGO_EVENT {chat['id']}" in stderr:
                        break
                    time.sleep(.02)
                else:
                    raise AssertionError(stderr)
                assert send(path + "/runs")["runs"][-1]["status"] == "succeeded"
                assert server.phases == ["start", "executor", "delivery"], server.phases
                assert send(path + "/messages")["messages"][-1]["content"] == "ok"
                assert "always-load-instructions" in json.dumps(server.execution)
                requests = json.dumps(server.requests)
                assert "never-eagerly-load" not in requests
                for marker in ("private-entry-fixture", "detail-fixture.md", "read_memory"):
                    assert marker not in requests, (marker, requests)
                if not expected:
                    assert not (root / "docs/personal/MEMORY.md").exists()
                    assert (folder / "MEMORY.md").read_text() == "private-entry-fixture"
            finally:
                proc.stdin.close()
                try:
                    assert proc.wait(timeout=5) == 0
                except subprocess.TimeoutExpired:
                    proc.kill()
                    raise
                reader.join(timeout=5)
            server.shutdown()
            server.server_close()
    print("PASS event-driven desktop wake-up", features)


if __name__ == "__main__":
    for mode in ("off", "built"):
        run(str(Path(sys.argv[1]).resolve()), mode)
