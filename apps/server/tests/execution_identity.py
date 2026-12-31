"""用临时数据库和模拟模型测试单一执行身份与权限边界。参数为本地服务可执行文件。"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import Fixture, StreamingModel, backend, turn, wait_for


def policy_switches(send, path, original):
    route = "supervisor/policy"
    backup = path.read_bytes()
    customized = ("---\r\n# preserve: reflection\r\n  enabled :  true  \r\n\r\n---\r\n"
                  "private-policy-example\r\nreflection: true")
    initial = customized.encode()
    path.write_bytes(initial)
    current = send(route)
    assert current["enabled"] and current["reflection"] and not current["warning"]
    assert "private-policy-example" not in str(current)
    version = current["version"]
    for payload in (dict(enabled=False), dict(version=version),
                    dict(version=version, reflection="false"), dict(version=version, reflection=0),
                    dict(version=version, enabled=None, reflection=False),
                    dict(version=version, reflection=False, text="replace")):
        send(route, "PUT", payload, error=True)
        assert path.read_bytes() == initial
    updated = send(route, "PUT", dict(version=version, reflection=False))
    assert set(updated) == set(original) and "private-policy-example" not in str(updated)
    assert updated["enabled"] and not updated["reflection"] and updated["version"] != version
    after = customized.replace("\r\n---\r\n", "\r\nreflection: false\r\n---\r\n").encode()
    assert path.read_bytes() == after and send(route) == updated
    assert (path.parent / "history" / "last-valid.md").read_bytes() == after
    send(route, "PUT", dict(version=version, enabled=False), error=True)
    assert path.read_bytes() == after
    off = send(route, "PUT", dict(version=updated["version"], enabled=False))
    assert not off["enabled"] and not off["reflection"]
    assert path.read_bytes() == after.replace(b"enabled :  true", b"enabled :  false")
    send(route, "PUT", dict(version=off["version"], reflection=True), error=True)
    assert send(route) == off
    both = send(route, "PUT", dict(version=off["version"], enabled=True, reflection=True))
    assert both["enabled"] and both["reflection"]
    off = send(route, "PUT", dict(version=both["version"], enabled=False))
    assert not off["enabled"] and off["reflection"]  # 停用调度仅暂停复盘，保留偏好
    assert send(route, "PUT", dict(version=off["version"], enabled=True)) == both

    # 文件被外部编辑后，客户端即使拿到上次有效版本，也不能覆盖未完成的编辑。
    bad = b"---\nunknown-private: true\n---\nprivate-policy-example"
    path.write_bytes(bad)
    fallback = send(route)
    assert fallback["version"] == both["version"] and fallback["warning"]
    refusal = send(route, "PUT", dict(version=fallback["version"], enabled=False), error=True)
    assert path.read_bytes() == bad and "private" not in str([fallback, refusal])
    path.write_bytes(backup)
    assert send(route) == original


def check(binary, root, server):
    with backend(binary, root, server.server_port, sys.argv[2]) as (_, send):
        status = send("supervisor/policy")
        assert set(status) == {"enabled", "version", "reflection", "warning"}
        assert not status["enabled"] and status["version"] and status["warning"] is None
        policy_file = root / "supervisor/POLICY.md"
        policy_switches(send, policy_file, status)
        valid = policy_file.read_text()
        policy_file.write_text("broken-private-policy")
        fallback = send("supervisor/policy")
        assert fallback["version"] == status["version"] and fallback["warning"]
        assert "broken-private-policy" not in str(fallback)
        policy_file.write_text(valid)
        assert send("supervisor/policy") == status
        index = send("agents")
        current = index["default_agent_id"]
        assert index["agents"] == [dict(id=current, name="DogO", model="lead")]
        profile_path = f"agents/{current}"
        profile = send(profile_path)
        assert "name" not in profile
        send(profile_path, "PUT", dict(profile, name="other"), error=True)
        send("conversations", "POST", dict(agent_id=current), error=True)
        assert "teammates" not in profile["preferences"] and "workflow" not in profile["preferences"]
        send("agents", "POST", dict(name="other", model="lead"), error=True)
        send(profile_path + "/copy", "POST", error=True)
        send(profile_path + "/default", "PUT", error=True)
        send(profile_path, "DELETE", error=True)
        tools = profile_path + "/tools"
        assert "delegate_task" not in send(tools)
        policy = send(tools, "PUT", dict(send(tools), read_file=True, run_command=True))
        send(tools, "PUT", dict(policy, delegate_task=True), error=True)
        send(profile_path, "PUT", dict(profile, tools=dict(policy, delegate_task=True)), error=True)
        for unsupported in (dict(role="编辑"), dict(teammates=[999]), dict(auto_split=True),
                            dict(allow_temporary=True), dict(workflow=[dict(agent_id=999, task="review")])):
            send(profile_path, "PUT", dict(profile, preferences=unsupported), error=True)
        assert send(tools) == policy and send(profile_path) == profile
        saved = send(profile_path, "PUT", dict(profile, model="second", instructions="答复请简洁"))
        send(profile_path, "PUT", profile, error=True)
        assert saved["model"] == "second" and saved["revision"] > profile["revision"]
        chat_id = send("conversations", "POST")["id"]
        chat = f"conversations/{chat_id}"
        send(chat + "/turns", "POST", dict(message="blocked", agent_id=current), error=True)
        assert "collaboration" not in send("capabilities")["plugins"]
        send(f"plugins/collaboration/sessions/{chat_id}", error=True)
        receipt = send(chat + "/turns", "POST", dict(message="hold"))
        assert server.scenario.hold_entered.wait(10)
        try:
            # 已经在直连模型上执行的任务，切换调度设置也不能重新派工。
            changed = send("supervisor/policy", "PUT", dict(version=status["version"], enabled=True))
            assert changed["enabled"]
            assert send("supervisor/policy", "PUT", dict(version=changed["version"], enabled=False)) == status
            send(chat + f"/turns/{receipt['run_id']}/steer", "POST",
                 dict(message="blocked", assistance=[dict(agent_id=999)]), error=True)
        finally:
            server.scenario.hold_release.set()
        wait_for(send, chat, lambda progress: not progress["turns"])
        for endpoint in ("graph", "proposals"):
            send(chat + f"/runs/{receipt['run_id']}/{endpoint}", error=True)
    # 新库拒绝第二个活动身份，已停用的历史身份无法执行。
    other = current + 1
    with sqlite3.connect(root / "state.db") as db:
        try:
            db.execute("INSERT INTO agents(id, model) VALUES (?, 'lead')", (other,))
        except sqlite3.IntegrityError:
            pass
        else:
            raise AssertionError("unexpected second active identity")
        db.execute("INSERT INTO agents(id, model, deleted) VALUES (?, 'lead', 1)", (other,))
        old = db.execute("INSERT INTO conversations(default_agent_id, title) VALUES (?, 'old')", (other,)).lastrowid
    with backend(binary, root, server.server_port, "minimal") as (_, send):
        assert [a["id"] for a in send("agents")["agents"]] == [current]
        assert send(profile_path) == saved and send(tools) == policy
        for suffix in ("", "/tools", "/execution", "/mcp/servers"):
            send(f"agents/{other}" + suffix, error=True)
        send(f"agents/{other}", "PUT", profile, error=True)
        send("conversations", "POST", dict(agent_id=other), error=True)
        assert send(f"conversations/{old}/messages")["conversation"]["title"] == "old"
        for endpoint in ("messages", "turns"):
            send(f"conversations/{old}/{endpoint}", "POST", dict(message="blocked"), error=True)
        send(chat, "PATCH", dict(default_agent_id=other), error=True)
        send(chat + "/turns", "POST", dict(message="blocked", agent_id=other), error=True)
        send(chat + "/turns", "POST", dict(message="blocked", assistance=[dict(agent_id=other)]), error=True)
        page = send(chat + "/messages")
        assert page["conversation"]["default_agent_id"] == current
        assert page["messages"][-1]["content"] == "reply:hold"
        assert turn(send, chat, "接续") == "reply:接续"
        assert [c["model"] for c in server.scenario.calls] == ["second", "second"]


def permission_limits(binary, root, server):
    root.mkdir()
    fixture = server.scenario = Fixture()
    args = binary, root, server.server_port, "minimal"
    with backend(*args) as (_, send):
        current = send("agents")["default_agent_id"]
        path = f"agents/{current}/tools"
        send(path, "PUT", dict(send(path), read_file=True, write_file=True, run_command=True))
        chat_id = send("conversations", "POST")["id"]
        chat = f"conversations/{chat_id}"
        send("automation/permissions", "PUT", {
            "global": "workspace", "conversations": {str(chat_id): "read_only"}})
        # 省略本轮模式也受已同步的会话权限约束。
        turn(send, chat, "fallback")
        assert "write_file" not in {t["name"] for t in fixture.calls[-1]["tools"]}
        submitted = dict(message="hold", permission_mode="manual", request_id="dedup")
        run = send(chat + "/turns", "POST", submitted)["run_id"]
        assert fixture.hold_entered.wait(8)
        try:
            assert "write_file" in {t["name"] for t in fixture.calls[-1]["tools"]}
            send(chat + f"/turns/{run}/permission", "POST", dict(mode="read_only"))
            assert send(chat + "/turns", "POST", submitted)["duplicate"]
            assert send(chat + "/progress")["turns"][0]["permission_mode"] == "read_only"
            send(chat + f"/runs/{run}/pause", "POST")
        finally:
            fixture.hold_release.set()
        wait_for(send, chat, lambda p: not p["turns"])
        assert send(chat + f"/runs?run_id={run}")["runs"][0]["status"] == "paused"
    # 重启后默认权限更宽，恢复仍遵守运行中已收紧的上限。
    with backend(*args) as (_, send):
        send("automation/permissions", "PUT", {"global": "full"})
        fixture.hold_entered.clear()
        fixture.hold_release.clear()
        send(chat + f"/runs/{run}/resume", "POST")
        try:
            assert fixture.hold_entered.wait(8)
            assert send(chat + "/progress")["turns"][0]["permission_mode"] == "read_only"
            names = {t["name"] for t in fixture.calls[-1]["tools"]}
            assert "write_file" not in names and "run_command" not in names
        finally:
            fixture.hold_release.set()
        wait_for(send, chat, lambda p: not p["turns"])
        assert send(chat + f"/runs?run_id={run}")["runs"][0]["status"] == "succeeded"
    assert not fixture.errors, fixture.errors


def queue_limits(binary, root, server):
    root.mkdir()
    fixture = server.scenario = Fixture()
    with backend(binary, root, server.server_port, "minimal") as (_, send):
        current = send("agents")["default_agent_id"]
        path = f"agents/{current}/tools"
        send(path, "PUT", dict(send(path), read_file=True, write_file=True, run_command=True))
        chat_id = send("conversations", "POST")["id"]
        other = send("conversations", "POST")["id"]
        chat = f"conversations/{chat_id}"

        def sync(mode, **others):
            send("automation/permissions", "PUT", {
                "global": "full", "conversations": {str(chat_id): mode, **others}})

        def modes():
            return [t.get("permission_mode") for t in send(chat + "/progress")["turns"]]

        for source in ("before_sync", "turn", "defaults"):
            first = dict(message="hold")
            if source != "before_sync":
                sync("workspace")
                first["permission_mode"] = "full"
            fixture.hold_entered.clear()
            fixture.hold_release.clear()
            run = send(chat + "/turns", "POST", first)["run_id"]
            try:
                assert fixture.hold_entered.wait(8)
                request = dict(message="queued", request_id=source)
                next_run = send(chat + "/turns", "POST", request)["run_id"]
                if source == "before_sync":
                    # 尚未同步时沿用工具基础规则，不能自动获得工作区或完全放行。
                    assert modes() == [None, None]
                    sync("full")
                    assert modes() == [None, None]
                else:
                    # 同步其他会话的权限不覆盖当前任务的明确选择。
                    sync("workspace", **{str(other): "read_only"})
                    assert modes() == ["full", "workspace"]
                if source != "defaults":
                    send(chat + f"/turns/{run}/permission", "POST", dict(mode="read_only"))
                else:
                    sync("read_only")
                assert modes() == ["read_only", "read_only"]
                sync("full")
                assert modes() == ["read_only", "read_only"]
                assert send(chat + "/turns", "POST", request)["duplicate"]
                with sqlite3.connect(root / "state.db") as db:
                    assert db.execute("SELECT resume_mode FROM run_requests WHERE run_id=?",
                                      (next_run,)).fetchone() == ("read_only",)
            finally:
                fixture.hold_release.set()
            wait_for(send, chat, lambda p: not p["turns"])
            assert fixture.calls[-1]["input"][-1]["content"] == "queued"
            tools = {t["name"] for t in fixture.calls[-1]["tools"]}
            assert "read_file" in tools and not {"write_file", "run_command"} & tools, tools
    assert not fixture.errors, fixture.errors


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-identity-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), StreamingModel) as model:
            model.scenario = Fixture()
            threading.Thread(target=model.serve_forever, daemon=True).start()
            try:
                check(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), model)
                assert not model.scenario.errors, model.scenario.errors
                permission_limits(Path(sys.argv[1]).resolve(), Path(tmp).resolve() / "limits", model)
                queue_limits(Path(sys.argv[1]).resolve(), Path(tmp).resolve() / "queue", model)
            finally:
                model.scenario.hold_release.set()
                model.shutdown()
