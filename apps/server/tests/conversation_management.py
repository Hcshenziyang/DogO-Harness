"""用临时数据库与本地模拟模型验证会话排序、归档和 Markdown 导出。"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import sys
import tempfile
import threading

from minimal_acceptance import Fixture, StreamingModel, backend, turn, wait_for


def verify(binary, root, server):
    def ids(query=""):
        return [row["id"] for row in send("conversations" + query)["conversations"]]

    ordinary = root / "ordinary"
    ordinary.mkdir()
    (ordinary / "shared.txt").write_text("可见结果")
    with backend(binary, root, server.server_port, "minimal") as (_, send):
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True))
        first = send("conversations", "POST")["id"]
        chat = f"conversations/{first}"
        assert turn(send, chat, "read") == "可见结果"
        second = send("conversations", "POST")["id"]
        send(chat, "PATCH", dict(pinned=True))
        assert ids() == [first, second]
        send(chat, "PATCH", dict(project_id=-1), error=True)
        send(chat + "/turns", "POST", dict(message="hold"))
        try:
            assert server.scenario.hold_entered.wait(5)
            send(chat, "PATCH", dict(archived=True), error=True)
        finally:
            server.scenario.hold_release.set()
        wait_for(send, chat, lambda progress: not progress["turns"])
        send(chat, "PATCH", dict(archived=True))
        assert ids() == [second]
        assert ids("?search=read") == []
        send(chat + "/turns", "POST", dict(message="unexpected"), error=True)
    with backend(binary, root, server.server_port, "minimal") as (_, send):
        assert ids("?archived=true&search=read") == [first]
        doc = send(chat + "/markdown")["markdown"]
        assert "## 用户" in doc and "可见结果" in doc and "reply:hold" in doc
        assert all(hidden not in doc for hidden in ("shared.txt", "read_file", "function_call", str(ordinary)))
        assert send(chat, "PATCH", dict(archived=False))["pinned"]
        assert turn(send, f"conversations/{second}", "later") == "reply:later"
        assert ids() == [first, second]
        send(chat, "PATCH", dict(pinned=False))
        assert ids() == [second, first]
        assert turn(send, chat, "继续") == "reply:继续"
        agent = send("agents", "POST", dict(name="额外助手", model="lead"))["id"]
        project = send("projects", "POST", dict(name="侧栏项目"))["id"]
        folder = send("conversations", "POST", dict(project_id=project, agent_id=agent))["id"]
        plain = send("conversations", "POST", dict(agent_id=agent))["id"]
        for item in (plain, folder):
            send(f"conversations/{item}", "PATCH", dict(title="tree-test"))
        assert set(ids()) == {first, second}
        assert set(ids("?all_scopes=true&search=tree-test")) == {plain, folder}
        assert ids("?ordinary=true&search=tree-test") == [plain]
        send(f"conversations/{folder}", "PATCH", dict(archived=True))
        assert ids("?all_scopes=true&search=tree-test") == [plain]
        assert ids("?all_scopes=true&archived=true&search=tree-test") == [folder]


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-chat-") as folder:
        with ThreadingHTTPServer(("127.0.0.1", 0), StreamingModel) as model:
            model.scenario = Fixture()
            threading.Thread(target=model.serve_forever, daemon=True).start()
            try:
                verify(Path(sys.argv[1]).resolve(), Path(folder).resolve(), model)
                assert not model.scenario.errors, model.scenario.errors
            finally:
                model.shutdown()
    print("PASS conversation management")
