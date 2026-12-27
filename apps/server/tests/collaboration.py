"""隔离验证协作室管道。只连接回环模型，不读取用户的助手、工作目录或订阅。"""
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer
from pathlib import Path
from uuid import uuid4

from minimal_acceptance import Fixture, Model, backend, history, say, turn

BASE = "plugins/collaboration/sessions/"


def room(chat, people, *, mode="compare", context=None, prompt="试试分支目录"):
    members = [dict(agentID=agent, model=model, perspective="评估") for agent, model in people]
    return dict(id=str(uuid4()), conversationID=chat, mode=mode, members=members, draft="文稿保密",
                context=context or [], order=[1, 0], anonymous=mode == "compare",
                rounds=[dict(step="opening", question=prompt,
                             answers=[dict(seat=i, state="waiting", text="") for i in range(2)])])


def save(send, data, revision=0, error=False):
    path = BASE + str(data["conversationID"]) + "/rooms/" + data["id"]
    answer = send(path, "PUT", dict(revision=revision, record=data), error=error)
    if not error:
        assert answer["revision"] == revision + 1
    return path


def start(send, path, index, turn=0):
    data = dict(id=str(uuid4()), round=turn, answer=index)
    receipt = send(path + "/turns", "POST", data)
    assert receipt["id"] == data["id"]
    return path.split("/rooms/")[0] + "/turns/" + receipt["id"]


def result(send, path, index, turn=0):
    handle = start(send, path, index, turn)
    for _ in range(250):
        state = send(handle)
        if state["state"] != "running":
            send(handle, "DELETE")
            return state
        time.sleep(.02)
    raise AssertionError("协作未结束")


def check(binary, root, server):
    fixture = server.scenario
    with backend(binary, root, server.server_port, "minimal") as (_, send):
        assert "collaboration" not in send("capabilities")["plugins"]
        send(BASE + "1", error=True)
        assert not fixture.calls
    if sys.argv[4] != "collaboration":
        return
    with backend(binary, root, server.server_port, "") as (_, send):
        assert "collaboration" in send("capabilities")["plugins"]
        agent = send("agents", "POST", dict(name="审稿人", model="lead",
                                            instructions="reviewer-identity"))["id"]
        other = send("agents", "POST", dict(name="作者", model="second",
                                            instructions="writer-identity"))["id"]
        a, b = [send("conversations", "POST", {"agent_id": person})["id"] for person in (agent, other)]
        chat = "conversations/" + str(a)
        sa, sb = BASE + str(a), BASE + str(b)
        assert turn(send, chat, "ordinary-private") == "reply:ordinary-private"
        assert turn(send, chat, "explicit-material") == "reply:explicit-material"
        assert turn(send, "conversations/" + str(b), "different-chat") == "reply:different-chat"
        before = history(send, chat)
        count = len(fixture.calls)
        members = [(agent, "blocked"), (other, "second")]
        excerpts = send(sa)["context"]
        assert [v["content"] for v in excerpts] == [x[1] for x in before]
        assert all(set(v) == {"id", "role", "content"} for v in excerpts)
        save(send, room(a, members, context=send(sb)["context"]), error=True)
        save(send, room(a, members, prompt=" "), error=True)
        save(send, room(a, members, prompt="问"*8001), error=True)
        save(send, room(999999, members), error=True)
        data = room(a, members)
        path = save(send, data)
        save(send, data, error=True)
        save(send, dict(data, conversationID=b), error=True)
        save(send, dict(data, context=excerpts), revision=1, error=True)
        save(send, dict(data, revision=123), revision=5, error=True)
        wrong = path.replace(sa, sb)
        send(wrong, error=True)
        send(wrong + "/turns", "POST", dict(id=str(uuid4()), round=0, answer=0), error=True)
        for bad in [dict(id="../escape"), dict(round=-1), dict(answer=3), dict(tools=["run_command"]),
                    dict(model="second"), dict(material="不应共享")]:
            send(path + "/turns", "POST", dict(dict(id=str(uuid4()), round=0, answer=0), **bad), error=True)
        for args in [(agent, "cli/fake"), (agent, "unknown"), (999999, "lead")]:
            state = result(send, save(send, room(a, [args, members[1]])), 0)
            assert state["state"] == "failed" and state["reason"], state
        assert len(fixture.calls) == count
        handle = start(send, path, 0)
        assert fixture.worker_entered.wait(4)
        send(path + "/turns", "POST", dict(id=str(uuid4()), round=0, answer=0), error=True)
        other_handle = handle.replace(sa, sb)
        send(other_handle, error=True)
        send(other_handle, "DELETE")
        assert send(handle)["state"] == "running"
        first = result(send, path, 1)
        assert first["state"] == "done" and first["usage"]["model"] == "second", first
        request = fixture.calls[-1]
        assert not request.get("tools") and "ordinary-private" not in str(request)
        assert "writer-identity" in request["instructions"] and "reviewer-identity" not in str(request)
        body = json.loads(request["input"][-1]["content"])
        assert not body["参考材料"] and not body["原会话摘录"] and not body["本轮分工"]
        assert turn(send, chat, "still-live") == "reply:still-live"
        send(handle, "DELETE")
        send(handle, "DELETE")
        send(handle, error=True)
        fixture.worker_release.set()
        cited = room(a, [(agent, "second"), members[1]], mode="relay", context=excerpts[-2:])
        linked = save(send, cited)
        send(linked + "/turns", "POST", dict(id=str(uuid4()), round=0, answer=1), error=True)
        assert result(send, linked, 0)["state"] == "done"
        request = fixture.calls[-1]
        assert request["model"] == "second" and "reviewer-identity" in request["instructions"]
        assert "writer-identity" not in str(request) and not request.get("tools")
        assert not any(t in str(request) for t in ["ordinary-private", "different-chat", "文稿保密"])
        assert json.loads(request["input"][-1]["content"])["原会话摘录"] == excerpts[-2:]
        assert send("agents/" + str(agent))["model"] == "lead"
        assert history(send, chat) == before + [("user", "still-live"), ("assistant", "reply:still-live")]
        assert send(sb)["rooms"] == [] and len(send(sa)["rooms"]) == 5
        send(chat, "PATCH", {"archived": True})
        send(linked, error=True)
        send(chat, "PATCH", {"archived": False})
        assert send(linked)["record"] == cited
    # 备份和恢复归会话管理。即使恢复时关闭插件，也应保留原会话中的讨论和文稿。
    with tempfile.TemporaryDirectory(prefix="dogo-room-backup-") as folder:
        with backend(binary, root, server.server_port, "") as (_, send):
            assert send(linked)["record"]["draft"] == "文稿保密"
            backup = send("local-data/backup", "POST", {"directory": folder})["directory"]
            send(chat, "DELETE")
            send(linked, error=True)
            assert send(sb)["rooms"] == []
        with backend(binary, root, server.server_port, "minimal") as (proc, send):
            send("local-data/restore", "POST", {"directory": backup, "confirm": True})
            assert proc.wait(timeout=10) == 0
        with backend(binary, root, server.server_port, "") as (_, send):
            assert send(linked)["record"] == cited
            assert history(send, chat) == before + [("user", "still-live"), ("assistant", "reply:still-live")]
            assert send(sb)["rooms"] == []


class DesktopFixture(Fixture):
    def __init__(self):
        super().__init__()
        self.relay = []
        self.free = []

    def respond(self, body):
        assert not body.get("tools")
        assert "draft-private-only" not in str(body)
        model = body["model"]
        data = json.loads(body["input"][-1]["content"])
        question, notes = data["用户问题"], data["参考材料"]
        if question.startswith("free-") or "free-" in notes:
            seat = 1 if model == "lead" else 2
            assert f"你是第 {seat} 席，共 2 席" in body["instructions"]
            assert "共享讨论看板" in body["instructions"]
            assert data["圆桌分工"] == [{"席位": 1, "分工": "主持与建议"}, {"席位": 2, "分工": "质疑与反例"}]
            assert "[[ASK:" not in notes and "[[PASS]]" not in notes
            self.free.append((question,model))
            allowed = "本轮允许主动点名" in body["instructions"]
            if not notes:
                assert allowed
                if model == "lead" and question != "free-pass":
                    return say("lead独立观点\n@第2席：请核对冲突")
                return say(model + "独立观点")
            if question == "free-manual":
                assert seat == 2 and not allowed
                assert "第 1 席 → 第 2 席：lead独立观点" in notes and "第 2 席：second独立观点" in notes
                return say("单独答复\n@第1席：不要投递")
            if question in ("free-again", "free-quiet"):
                assert allowed and "单独答复" in notes
                if question == "free-again" and seat == 2:
                    return say("新观点\n@第1席：这次如何判断？")
                return say("本次独立观点")
            topic = data["本次提问"]
            if topic in ("free-again", "free-quiet"):
                assert "单独答复" in data["此前讨论"]
                assert "lead独立观点" not in notes and "本次独立观点" in notes
            if "综合要求" in data:
                assert model == "lead" and not allowed
                if topic == "free-round":
                    assert "反问的依据" in notes and "已经核实" in notes
                if topic == "free-again":
                    assert "本次接话" in notes
                return say("综合完成")
            assert "圆桌自由讨论" in body["instructions"]
            if topic == "free-stop":
                self.worker_release.wait(10)
                return say("迟到的回答")
            if topic == "free-again":
                assert seat == 1 and "第 1 轮" in body["instructions"] and "这次如何判断" in notes
                return say("本次接话")
            assert topic == "free-round"
            if "第 1 轮" in body["instructions"]:
                assert allowed and seat == 2 and "第 1 席 → 第 2 席" in notes
                return say("反问的依据是什么？\n@第1席：依据在哪里？")
            if "第 2 轮" in body["instructions"]:
                assert allowed and seat == 1 and "反问的依据" in notes
                return say("核对说明\n@审阅助手，能再核实一下吗？")
            assert seat == 2 and not allowed and "核对说明" in notes
            return say("已经核实")
        if question == "independent":
            assert not notes and not data["本轮分工"]
            assert "圆桌分工" not in data and "共享讨论看板" not in body["instructions"]
        elif question == "follow-up":
            assert model == "second" and "lead/independent" in notes and "second/independent" in notes
        elif question == "relay-test":
            assert "圆桌分工" not in data and "共享讨论看板" not in body["instructions"]
            self.relay.append((model, notes))
            if len(self.relay) == 2:
                return []
        elif question == "cancel":
            assert "共享讨论看板" in body["instructions"] and "本轮允许主动点名" not in body["instructions"]
            if model == "blocked":
                self.worker_entered.set()
                self.worker_release.wait(15)
        else:
            assert "主持人" in body["instructions"] and "second/follow-up" in notes
        return say(model + "/" + question)


def desktop(binary, executable, root, server):
    fixture = server.scenario
    env = dict(HOME=str(root), PATH=os.defpath, NO_PROXY="127.0.0.1",
               LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/responses",
               LLM_MODEL="lead", LLM_MODELS="second,blocked", LLM_API_KEY="fixture",
               DOGO_DB_PATH=str(root / "room.db"), DOGO_DATA_DIR=str(root),
               DOGO_CHATGPT_DIR=str(root / "auth"), DOGO_DEFAULT_WORKSPACE=str(root / "workspace"),
               DOGO_TEST_SERVICE=str(binary), DOGO_MAX_MODEL_CONCURRENCY="3")
    subprocess.run([str(executable)], env=env, check=True, timeout=50)
    assert fixture.worker_entered.is_set()
    assert fixture.relay == [("lead", ""), ("second", "lead/relay-test"),
                             ("second", "lead/relay-test"), ("lead", "second/relay-test")], fixture.relay
    assert sum(q.startswith("请综合本次") for q,_ in fixture.free) == 5, fixture.free
    assert sum(q=="free-manual" for q,_ in fixture.free) == 1


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-room-") as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        swift = len(sys.argv) == 3
        server.scenario = DesktopFixture() if swift else Fixture()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            binary = Path(sys.argv[1]).resolve()
            if swift:
                desktop(binary, Path(sys.argv[2]).resolve(), Path(tmp).resolve(), server)
            else:
                check(binary, Path(tmp).resolve(), server)
            assert not server.scenario.errors, server.scenario.errors
            print("PASS collaboration")
        finally:
            server.scenario.worker_release.set()
            server.shutdown()
