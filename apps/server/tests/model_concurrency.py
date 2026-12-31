"""通过真实 stdio 进程和本机 HTTP 端点验证模型请求的准入顺序。"""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from queue import Empty, Queue
import sys
import tempfile
import threading

from minimal_acceptance import backend, say, wait_for


LIMITS = "model-concurrency"
ALT = "gateway/alt/lead"
LOCAL = "omlx/local"


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        local = "messages" in body
        label = body["messages" if local else "input"][-1]["content"]
        self.server.arrivals.put((label, self.path, body["model"]))
        if not self.server.release[label].wait(30):
            self.send_error(504)
            return
        result = ({"choices": [{"message": {"role": "assistant", "content": label}}]}
                  if local else {"output": say(label)})
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(result).encode())


class Requests:
    """每个标签独占一个会话，直到测试明确放行才结束 HTTP 响应。"""
    def __init__(self, send, server):
        self.send = send
        self.server = server
        self.chats = {}
        self.expected = {}

    def start(self, label, model="lead", project=None):
        path = {ALT: "/alt/responses", LOCAL: "/v1/chat/completions"}.get(model, "/v1/responses")
        self.expected[label] = (label, path, model.split("/")[-1])
        self.server.release[label] = threading.Event()
        cid = self.send("conversations", "POST", dict(project_id=project))["id"]
        chat = self.chats[label] = f"conversations/{cid}"
        self.send(chat + "/turns", "POST", dict(message=label, inference=dict(model=model)))
        # 排除回合还在会话队列中的情况。真正的模型准入以 HTTP 到达为准。
        wait_for(self.send, chat, lambda p: p["turns"] and p["turns"][0].get("running_model") == model)

    def expect(self, label):
        try:
            actual = self.server.arrivals.get(timeout=6)
        except Empty:
            raise AssertionError(("模型请求未到达", label, self.send("activity"))) from None
        assert actual == self.expected.pop(label), (label, actual)

    def blocked(self):
        try:
            unexpected = self.server.arrivals.get(timeout=.2)
        except Empty:
            return
        raise AssertionError(("模型请求提前发出", unexpected))

    def finish(self, label):
        self.server.release[label].set()
        chat = self.chats.pop(label)
        wait_for(self.send, chat, lambda p: not p["turns"])
        run, = self.send(chat + "/runs")["runs"]
        assert run["status"] == "succeeded", run


@contextmanager
def service(binary, root, server, concurrency):
    port = server.server_port
    env = dict(LLM_PROVIDERS="Alt", LLM_ALT_API_KEY="fixture", LLM_ALT_MODELS="lead",
               LLM_ALT_API_URL=f"http://127.0.0.1:{port}/alt/responses",
               DOGO_OMLX_MODEL="local", DOGO_OMLX_PORT=str(port))
    with backend(binary, root, port, "minimal", concurrency=concurrency, model_env=env) as (_, send):
        requests = Requests(send, server)
        try:
            yield send, requests
            assert not requests.expected, requests.expected
            for label in list(requests.chats):
                requests.finish(label)
            assert server.arrivals.empty(), "模型请求重复发送"
        finally:
            for event in server.release.values():
                event.set()


def verify(binary, root, server):
    # 不注入环境变量，验证全局 10、本地 1、每个 API 连接 5 的实际请求数。
    with service(binary, root, server, None) as (send, calls):
        sources = {s["id"]: 1 if s["id"] == "omlx" else 5 for s in send("model-sources")["sources"]}
        limits = {"global": 10, "sources": sources}
        assert send(LIMITS) == limits
        for invalid in ({"global": 0}, {"global": 257}, {"sources": {"omlx": 0}},
                        {"sources": {"gateway:missing": 1}},
                        {"global": 3, "sources": {"gateway": 257}}):
            send(LIMITS, "PUT", invalid, error=True)
            assert send(LIMITS) == limits

        # 默认网关的两个模型共享 5 个名额，后来的 oMLX 和同名模型的另一网关仍能进入。
        for i in range(5):
            calls.start(f"main-{i}", "second" if i % 2 else "lead")
            calls.expect(f"main-{i}")
        calls.start("main-5", "second")
        calls.start("local-1", LOCAL)
        calls.expect("local-1")
        calls.start("local-2", LOCAL)
        for i in range(1, 5):
            calls.start(f"alt-{i}", ALT)
            calls.expect(f"alt-{i}")
        calls.start("alt-5", ALT)
        calls.blocked()

        # 全局扩容立刻唤醒可进入的来源。缩容保留在途请求，低于新上限后再补位。
        limits["global"] = 11
        assert send(LIMITS, "PUT", {"global": 11}) == limits
        calls.expect("alt-5")
        limits["global"] = 10
        sources["gateway"] = 6
        assert send(LIMITS, "PUT", {"global": 10, "sources": {"gateway": 6}}) == limits
        calls.finish("alt-1")
        calls.blocked()
        calls.finish("alt-2")
        calls.expect("main-5")
        calls.finish("local-1")
        calls.expect("local-2")
        sources["gateway"] = 1
        assert send(LIMITS, "PUT", {"sources": {"gateway": 1}}) == limits

    # 已保存的全局值优先于环境值。重启后用同一来源的实际请求验证保存的来源上限。
    with service(binary, root, server, 2) as (send, calls):
        assert send(LIMITS) == limits
        projects = {}
        for name in ("low", "high"):
            workspace = root / name
            workspace.mkdir()
            projects[name] = send("projects", "POST", dict(name=name, workspace_root=str(workspace)))["id"]
        assert send("tasks/priorities") == {}
        calls.start("holder")
        calls.expect("holder")
        calls.start("low", project=projects["low"])
        calls.start("ordinary")
        calls.start("high", project=projects["high"])
        calls.blocked()
        # 三个请求均已进入运行中的会话，此时调优先级也应改变下一次准入顺序。
        send("tasks", "PUT", dict(project=projects["low"], priority=0))
        send("tasks", "PUT", dict(project=projects["high"], priority=5))
        assert send("tasks/priorities") == {str(projects["low"]): 0, str(projects["high"]): 5}
        for current, following in (("holder", "high"), ("high", "ordinary"), ("ordinary", "low")):
            calls.finish(current)
            calls.expect(following)

    with service(binary, root, server, 2) as (send, calls):
        assert send("tasks/priorities") == {str(projects["low"]): 0, str(projects["high"]): 5}
        calls.start("restart")
        calls.expect("restart")
        calls.start("low2", project=projects["low"])
        calls.start("high2", project=projects["high"])
        calls.blocked()
        calls.finish("restart")
        calls.expect("high2")
        calls.finish("high2")
        calls.expect("low2")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-concurrency-") as temp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            server.arrivals = Queue()
            server.release = {}
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                verify(Path(sys.argv[1]).resolve(), Path(temp).resolve(), server)
            finally:
                server.shutdown()
    print("PASS model concurrency, source limits, project priority and persistence")
