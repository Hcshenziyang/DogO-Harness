"""用临时数据库与本地模拟模型验证会话排序、归档和 Markdown 导出。"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import sys
import tempfile
import threading

from minimal_acceptance import Fixture, StreamingModel, backend, turn, wait_for


def default_workspace_startup(binary, root, server):
    """禁止在首页或项目任务中访问普通会话的文稿目录。"""
    root.mkdir()
    docs = root / "Documents"
    # 用普通文件模拟不可用的系统目录，避免真的触碰用户的 macOS 权限。
    docs.write_text("unavailable")
    with backend(binary, root, server.server_port, "minimal",
                 model_env={"DOGO_DEFAULT_WORKSPACE": ""}) as (_, send):
        assert send("agents")["default_agent_id"]
        assert send("projects")["projects"] == []
        send("automation/permissions", "PUT", {"global": "read_only"})
        assert send("models")["models"]
        project = send("projects", "POST", {"name": "unrelated"})["id"]
        other = send("conversations", "POST", {"project_id": project})["id"]
        assert turn(send, f"conversations/{other}", "hello") == "reply:hello"
        chat = "conversations/" + str(send("conversations", "POST")["id"])
        send(chat+"/turns", "POST", {"message": "blocked"})
        wait_for(send, chat, lambda p: not p["turns"])
        failed = send(chat+"/runs")["runs"][0]
        assert failed["status"] == "failed" and "默认工作目录" in failed["error"], failed
        assert docs.read_text() == "unavailable"
        docs.unlink()
        send(f"{chat}/runs/{failed['id']}/resume", "POST")
        wait_for(send, chat, lambda p: not p["turns"])
        assert send(chat+"/messages")["messages"][-1]["content"] == "reply:blocked"
        assert (docs / "DogO").is_dir()
    with backend(binary, root, server.server_port, "minimal",
                 model_env={"DOGO_DEFAULT_WORKSPACE": ""}) as (_, send):
        assert turn(send, chat, "again") == "reply:again"
        runs = send(chat+"/runs")["runs"]
        assert len(runs) == 2
    print("PASS default workspace deferred until first ordinary task and recoverable after denial")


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
        project = send("projects", "POST", dict(name="侧栏项目"))["id"]
        folder = send("conversations", "POST", dict(project_id=project))["id"]
        plain = send("conversations", "POST")["id"]
        for item in (plain, folder):
            send(f"conversations/{item}", "PATCH", dict(title="tree-test"))
        assert set(ids()) == {first, second, plain, folder}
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
                binary = Path(sys.argv[1]).resolve()
                root = Path(folder).resolve()
                default_workspace_startup(binary, root / "deferred", model)
                verify(binary, root, model)
                assert not model.scenario.errors, model.scenario.errors
            finally:
                model.shutdown()
    print("PASS conversation management")
