"""Isolated desktop AX test. Run with DOGO_WINDOW_AX=1 in check-desktop.zsh."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import json
import re
import subprocess
import sys
import threading

seen = []
window = None


class FixtureModel(BaseHTTPRequestHandler):
    def do_POST(self):
        global window
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        tools = {tool["function"]["name"] for tool in body["tools"]}
        assert {"computer_read_window", "computer_click"} <= tools
        message = body["messages"][-1]
        content = message["content"]
        if not seen:
            assert content == "window-fixture"
            name, args = "computer_list_windows", {"app":"DogO Cua target"}
        elif len(seen) == 1:
            window = re.search(r"([a-fA-F0-9-]{36}) · [^\n]*DogO Cua · Target", content)[1]
            name, args = "computer_read_window", {"window":window}
        elif len(seen) == 2:
            assert "Fixture clicks: 1" in content, content[:300]
            field = re.search(r"可输入控件编号：(\d+)", content)
            name, args = "computer_type", {"window":window,"control":int(field[1]),"text":"dogo-cua-p0-2"}
        elif len(seen) in (3, 5):
            name, args = "computer_read_window", {"window":window}
        elif len(seen) == 4:
            assert "dogo-cua-p0-2" in content
            button = re.search(r"\[(\d+)\] Fixture Test Click", content)
            name, args = "computer_click", {"window":window,"control":int(button[1])}
        elif len(seen) == 6:
            assert "Fixture clicks: 2" in content
            name, args = "computer_open", {"app":"DogO Cua target","background":True}
        else:
            assert "已接收打开请求" in content
            name = "finished"
        seen.append(name)
        reply = {"content": "fixture-ok"} if name == "finished" else {
            "tool_calls": [{"index": 0, "type": "function", "id": name + str(len(seen)),
                            "function": {"name": name, "arguments": json.dumps(args)}}]}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(b"data: " + json.dumps({"choices": [{"delta": reply}]}).encode() + b"\n\ndata: [DONE]\n\n")


with ThreadingHTTPServer(("127.0.0.1", 0), FixtureModel) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    stage = subprocess.check_output(["zsh", "apps/desktop/tests/build-cua-fixture.zsh"], text=True).strip()
    subprocess.run(["target/window-chat-smoke", stage, str(Path(sys.argv[1]).resolve()), str(server.server_port)],
                   timeout=40, check=True)
    if seen:
        assert seen == ["computer_list_windows", "computer_read_window", "computer_type",
                        "computer_read_window", "computer_click", "computer_read_window", "computer_open", "finished"]
