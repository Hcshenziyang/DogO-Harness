"""用隔离数据库和模拟模型验收项目管理。运行 python3 -B project_management.py MINIMAL_BINARY。"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import sys
import tempfile
import threading

from minimal_acceptance import Fixture, StreamingModel, backend, history, pending, turn, wait_for


def verify(binary, root, server):
    first, second, ordinary = (root / name for name in ("first", "second", "ordinary"))
    for folder in (first, second, ordinary):
        folder.mkdir()
        (folder / "shared.txt").write_text(folder.name)

    with backend(binary, root, server.server_port, "minimal") as (_, send):
        agent = send("agents", "POST", dict(name="项目验收", model="lead"))["id"]
        policy = f"agents/{agent}/tools"
        send(policy, "PUT", dict(send(policy), read_file=True, run_command=True))
        pid = send("projects", "POST", dict(name="初始", workspace_root=str(first)))["id"]
        path = f"projects/{pid}"
        spaces = path + "/workspaces"
        original = send(spaces)["default_workspace_id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(agent_id=agent, project_id=pid))["id"])
        assert turn(send, chat, "read") == "first"
        send(path, "PUT", dict(name="  "), error=True)
        renamed = send(path, "PUT", dict(name="  新名称  "))
        assert renamed == dict(id=pid, name="新名称", workspace_root=str(first))
        assert send(chat + "/messages")["conversation"]["project_id"] == pid
        for invalid in ("relative", str(first / "shared.txt"), str(root / "missing")):
            send(path + "/default-workspace", "PUT", dict(root=invalid), error=True)
        assert send(spaces)["default_workspace_id"] == original
        send(path + "/default-workspace", "PUT", dict(root=str(second)))
        assert turn(send, chat, "read") == "second"
        assert turn(send, chat, "read", workspace_id=original) == "first"
        send(chat + "/turns", "POST", dict(message="read", workspace_id=-1), error=True)
        saved = history(send, chat)

    with backend(binary, root, server.server_port, "minimal") as (_, send):
        assert send("projects")["projects"] == [dict(id=pid, name="新名称", workspace_root=str(second))]
        assert history(send, chat) == saved
        assert turn(send, chat, "read") == "second"
        send(path, "DELETE", dict(confirm=False), error=True)
        send(chat + "/turns", "POST", dict(message="hold"))
        try:
            assert server.scenario.hold_entered.wait(5)
            send(path, "DELETE", dict(confirm=True), error=True)
            send(chat, "PATCH", dict(project_id=None), error=True)
        finally:
            server.scenario.hold_release.set()
        wait_for(send, chat, lambda state: not state["turns"])
        saved = history(send, chat)
        send(chat, "PATCH", dict(project_id=None))
        assert history(send, chat) == saved
        assert turn(send, chat, "read") == "ordinary"
        send(chat + "/turns", "POST", dict(message="read", workspace_id=original), error=True)
        send(chat, "PATCH", dict(project_id=pid))
        assert turn(send, chat, "read") == "second"

        # 即便普通会话与项目恰好绑定同一路径，迁移后也必须再次审批。
        send(path + "/default-workspace", "PUT", dict(root=str(ordinary)))
        command = "printf project-test"
        _, approval = pending(send, chat, command)
        send(approval, "POST", dict(allow=True, scope="workspace"))
        wait_for(send, chat, lambda state: not state["turns"])
        grant, = send(f"agents/{agent}/execution")["grants"]
        assert grant["scope"] == "workspace" and grant["directory"] == str(ordinary)
        saved = history(send, chat)
        send(path, "DELETE", dict(confirm=True))
        assert not send("projects")["projects"]
        assert send(chat + "/messages")["conversation"]["project_id"] is None
        assert history(send, chat) == saved
        _, approval = pending(send, chat, command)
        send(approval, "POST", dict(allow=False))
        wait_for(send, chat, lambda state: not state["turns"])
        assert turn(send, chat, "read") == "ordinary"
        for folder in (first, second, ordinary):
            assert (folder / "shared.txt").read_text() == folder.name


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-projects-") as temp:
        with ThreadingHTTPServer(("127.0.0.1", 0), StreamingModel) as server:
            server.scenario = Fixture()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                verify(Path(sys.argv[1]).resolve(), Path(temp).resolve(), server)
                assert not server.scenario.errors, server.scenario.errors
            finally:
                server.shutdown()
    print("PASS project management, workspace selection, conversation moves and grant isolation")
