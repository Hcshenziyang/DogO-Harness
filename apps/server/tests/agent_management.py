"""用临时数据库和模拟模型测试助手管理。参数为本地服务可执行文件。"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import sys
import tempfile
import threading

from minimal_acceptance import Fixture, StreamingModel, backend, turn, wait_for


def check(binary, root, server):
    with backend(binary, root, server.server_port, "minimal") as (_, send):
        first = send("agents")["default_agent_id"]
        original = f"agents/{first}"
        send(original, "DELETE", error=True)
        profile = send(original)
        send(original, "PUT", dict(profile, name="原助手", instructions="答复请简洁",
                                   preferences=dict(profile["preferences"], role="编辑")))
        tools = original + "/tools"
        send(tools, "PUT", dict(send(tools), read_file=True, run_command=True))
        chat = "conversations/" + str(send("conversations", "POST")["id"])
        second = send(original + "/copy", "POST")
        assert second["id"] != first and second["instructions"] == "答复请简洁"
        assert second["preferences"]["role"] == "编辑" and not second["memory"]
        copy = f"agents/{second['id']}"
        assert not send(copy + "/tools")["read_file"] and not send(copy + "/tools")["run_command"]
        send(copy, "PUT", dict(second, instructions="新指令"))
        assert send(original)["instructions"] == "答复请简洁"
        assert send(copy + "/default", "PUT")["default_agent_id"] == second["id"]
        assert send(chat + "/messages")["conversation"]["default_agent_id"] == first
        send(chat + "/turns", "POST", {"message": "hold"})
        assert server.scenario.hold_entered.wait(10)
        try:
            send(original, "DELETE", error=True)
        finally:
            server.scenario.hold_release.set()
        wait_for(send, chat, lambda progress: not progress["turns"])
    with backend(binary, root, server.server_port, "minimal") as (_, send):
        assert send("conversations", "POST")["default_agent_id"] == second["id"]
        index = send(original, "DELETE")
        assert index["deleted_agent_names"][str(first)] == "原助手"
        assert [a["id"] for a in index["agents"]] == [second["id"]]
        send(original, error=True)
        send(original + "/default", "PUT", error=True)
        send(copy, "DELETE", error=True)
        page = send(chat + "/messages")
        assert page["conversation"]["default_agent_id"] == second["id"]
        assert page["messages"][-1]["agent_id"] == first
        assert page["messages"][-1]["content"] == "reply:hold"
        assert turn(send, chat, "接续") == "reply:接续"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-assistants-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), StreamingModel) as model:
            model.scenario = Fixture()
            threading.Thread(target=model.serve_forever, daemon=True).start()
            try:
                check(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), model)
                assert not model.scenario.errors, model.scenario.errors
            finally:
                model.scenario.hold_release.set()
                model.shutdown()
