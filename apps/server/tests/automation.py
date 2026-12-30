"""桌面管道、临时 SQLite 和本地模型，覆盖自动投递及重启对账。"""
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer
from minimal_acceptance import Fixture, StreamingModel, backend, call, history, turn, wait_for


def eventually(fn):
    for _ in range(120):
        value = fn()
        if value:
            return value
        time.sleep(.05)
    raise AssertionError('等待回传超时')


class AutomationModel(StreamingModel):
    def do_POST(self):
        if self.path != "/pinned/responses":
            return super().do_POST()
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.pinned.append(body["model"])
        self.send_error(429)


class AutomationFixture(Fixture):
    def respond(self, body):
        if body["input"][-1].get("content", "").endswith("\ncheck-directory"):
            self.calls.append(body)
            return [call("read_file", "directory", path="shared.txt")]
        if body["input"][-1].get("content", "").endswith("\ndaily"):
            self.hold_entered.set()
            if not self.hold_release.wait(12):
                raise AssertionError("自动任务的权限核对超时")
        return super().respond(body)


def plan_bindings(binary, root, server):
    root.mkdir()
    fixture = server.scenario = AutomationFixture()
    args = binary, root, server.server_port, sys.argv[2]
    ordinary, selected = root / "A", root / "B"
    for directory in (ordinary, selected):
        directory.mkdir()
        (directory / "shared.txt").write_text(directory.name)
    with backend(*args) as (_, send):
        send("automation/permissions", "PUT", {"global": "workspace"})
        policy = f"agents/{send('agents')['default_agent_id']}/tools"
        send(policy, "PUT", dict(send(policy), read_file=True))
        project = send("projects", "POST", dict(name="test", workspace_root=str(ordinary)))["id"]
        spaces = f"projects/{project}/workspaces"
        bound = send(spaces, "POST", dict(root=str(selected)))["id"]
        chat = send("conversations", "POST", dict(project_id=project))["id"]
        url = f"conversations/{chat}"
        target = dict(type="existing", conversation_id=chat)
        base = dict(source="greeting", project=project, text="check-directory",
                    destination=dict(target=target, action="run"))
        plan = dict(base, inference=dict(model="second"), workspace_id=bound)
        for invalid in (dict(plan, inference=dict(model="missing")),
                        dict(plan, inference=dict(model="second", effort="invalid")),
                        dict(plan, workspace_id=-1), dict(plan, destination=dict(target=target))):
            send("automation", "POST", invalid, error=True)
        key = send("automation", "POST", plan)["id"]
        row, = send("automation")["plans"]
        assert row["workspace_root"] == str(selected.resolve()) and row["model"] == "second", row
        send("automation/open", "POST", dict(date="20270201"))
        wait_for(send, url, lambda p: not p["turns"])
        assert history(send, url)[-1] == ("assistant", "B"), fixture.errors
        assert all(c["model"] == "second" for c in fixture.calls)
    # 重启后解除绑定，不允许静默改到默认目录 A。
    with backend(*args) as (_, send):
        send("automation/permissions", "PUT", {"global": "workspace"})
        before = len(fixture.calls)
        send(f"{spaces}/{bound}", "DELETE")
        send("automation/open", "POST", dict(date="20270202"))
        row, = send("automation")["plans"]
        assert row["due"] == 0 and "工作目录" in row["error"]
        assert len(fixture.calls) == before and len(send("automation")["recent"]) == 1
        send(f"automation/{key}", "DELETE")
        key = send("automation", "POST", base)["id"]
        row, = send("automation")["plans"]
        assert row["workspace_root"] == str(ordinary.resolve()) and row["model"] == "lead", row
        # 未指定模型或目录的计划在触发时使用最新的默认值。
        send(f"projects/{project}/default-workspace", "PUT", dict(root=str(selected)))
        send("automation/open", "POST", dict(date="20270203"))
        wait_for(send, url, lambda p: not p["turns"])
        assert len(fixture.calls) > before and fixture.calls[-1]["model"] == "lead"
        assert history(send, url)[-1] == ("assistant", "B")
        assert not fixture.errors, fixture.errors

        # 固定模型不可用时只重试原模型。删除连接后，下次触发停用计划并给出原因。
        send(f"automation/{key}", "DELETE")
        provider = dict(name="Demo", url=f"http://127.0.0.1:{server.server_port}/pinned/responses",
                        api_key="fixture", models=["busy", "ready"])
        public = send("providers", "PUT", provider)["providers"][0]
        send("automation", "POST", dict(base, inference=dict(model="gateway/demo/busy")))
        server.pinned = []
        send("automation/open", "POST", dict(date="20270204"))
        wait_for(send, url, lambda p: not p["turns"])
        assert server.pinned == ["busy"] * 3, server.pinned
        before = len(send("automation")["recent"])
        send("providers", "DELETE", public)
        send("automation/open", "POST", dict(date="20270205"))
        row, = send("automation")["plans"]
        assert row["due"] == 0 and "模型" in row["error"]
        assert len(send("automation")["recent"]) == before


def automatic_limits(binary, root, server):
    root.mkdir()
    fixture = server.scenario = AutomationFixture()
    with backend(binary, root, server.server_port, sys.argv[2]) as (_, send):
        agent = send("agents")["default_agent_id"]
        policy = f"agents/{agent}/tools"
        send(policy, "PUT", dict(send(policy), read_file=True, write_file=True, run_command=True))
        chat = send("conversations", "POST")["id"]
        target = dict(type="existing", conversation_id=chat)
        url = f"conversations/{chat}"

        def sync(mode):
            # 普通任务使用独立的会话选择，自动任务同时受全局上限限制。
            send("automation/permissions", "PUT", {"global": mode, "conversations": {str(chat): "full"}})

        def modes():
            return [r["permission_mode"] for r in send(url + "/progress")["turns"]]

        sync("full")
        send("automation", "POST", dict(source="greeting", text="daily",
             destination=dict(target=target, action="run")))
        send("automation/open", "POST", dict(date="20270101"))
        try:
            assert fixture.hold_entered.wait(8)
            send("automation/open", "POST", dict(date="20270102"))
            send(url + "/turns", "POST", dict(message="regular"))
            assert modes() == ["full", "full", "full"]
            sync("read_only")
            assert modes() == ["read_only", "read_only", "full"]
            sync("full")
            assert modes() == ["read_only", "read_only", "full"]
        finally:
            fixture.hold_release.set()
        eventually(lambda: not modes())
        assert not fixture.errors, fixture.errors
        assert len(fixture.calls) == 3
        assert "write_file" not in {t["name"] for t in fixture.calls[1]["tools"]}
        assert "write_file" in {t["name"] for t in fixture.calls[2]["tools"]}


def test(binary, root, server):
    args = binary, root, server.server_port, sys.argv[2]
    fixture = server.scenario
    with backend(*args) as (_, send):
        send("automation/permissions", "PUT", {"global":"workspace"})
        agent = send('agents')['default_agent_id']
        chat = send('conversations', 'POST')['id']
        url = f'conversations/{chat}'
        existing = dict(type='existing', conversation_id=chat)
        new = dict(type='new', title='独立会话')
        opened = dict(date='20270101')
        for target, text, readable in [(existing, 'visible-only', False),
                                        (existing, 'read-once', True),
                                        (new, 'alert', False)]:
            send('automation', 'POST', dict(source='greeting', text=text,
                 destination=dict(target=target, model_readable=readable)))
        send('automation/open', 'POST', opened)
        send('automation/open', 'POST', opened)
        assert len(send('automation')['recent']) == 3
        assert not fixture.calls
        timeline = send(url + '/messages?timeline=true&limit=30')
        assert len(timeline['notifications']) == 2, timeline
        assert turn(send, url, 'hello') == 'reply:hello'
        history = json.dumps(fixture.calls[-1]['input'])
        assert 'read-once' in history and 'visible-only' not in history, history
        turn(send, url, 'again')
        assert 'read-once' not in json.dumps(fixture.calls[-1]['input'])
        send('automation', 'PUT', dict(source='*', enabled=False))
        send('automation/open', 'POST', dict(date='20270102'))
        assert len(send('automation')['recent']) == 3
        send('automation', 'PUT', dict(source='*', enabled=True))
        send('automation', 'POST', dict(source='scheduler', due=int(time.time())-7200,
             period=3600, text='report', destination=dict(target=new, action='run'),
             on_finish=dict(target=existing)))
        eventually(lambda: any(r['returned'] for r in send('automation')['recent']))
        recent = send('automation')['recent']
        assert len(recent) == 5 and 'reply:' in recent[0]['text'], recent
        policy = f"agents/{agent}/tools"
        send(policy, "PUT", dict(send(policy), read_file=True, write_file=True, run_command=True))
        send("automation/permissions", "PUT", {"global": "full", "conversations": {str(chat): "read_only"}})
        send('automation', 'POST', dict(source='greeting', text='daily',
             destination=dict(target=existing, action='run')))
        send('automation/open', 'POST', opened)
        try:
            assert fixture.hold_entered.wait(8)
            active, = send(url + '/progress')['turns']
            assert active['permission_mode'] == 'read_only'
            # 当前上限取自启动时的会话只读。之后放宽默认值，也不能提升已启动的自动任务。
            send('automation/permissions', 'PUT', {'global': 'full'})
            rejected = send(url + f"/turns/{active['id']}/permission", 'POST', {'mode': 'full'}, error=True)
            assert '自动任务' in rejected['error'], rejected
            assert send(url + '/progress')['turns'][0]['permission_mode'] == 'read_only'
        finally:
            fixture.hold_release.set()
        eventually(lambda: send('automation')['recent'][0]['status'] == 'succeeded')
        names = {tool['name'] for tool in fixture.calls[-1]['tools']}
        assert 'read_file' in names and 'write_file' not in names and 'run_command' not in names, names
    with backend(*args) as (_, send):
        send("automation/permissions", "PUT", {"global":"workspace"})
        send('automation/open', 'POST', opened)
        assert len(send('automation')['recent']) == 6
        # 即使客户端自行构造投递，也不能切换执行身份。
        send('automation', 'POST', dict(source='greeting', text='blocked',
             destination=dict(target=dict(new, agent_id=agent+1))), error=True)
        send('automation', 'POST', dict(source='greeting', text='blocked',
             destination=dict(target=existing, action='run'),
             on_finish=dict(target=dict(existing, agent_id=agent+1))), error=True)
        send('automation', 'POST', dict(source='greeting', text='blocked',
             destination=dict(target=existing, action='run'),
             on_finish=dict(target=new, action='run')), error=True)
        send('automation', 'PUT', dict(source='delegation', enabled=True), error=True)
        assert not fixture.errors, fixture.errors
        before = len(send('automation')['recent'])
    # 在停机的临时库构造两个崩溃切点：完成但没发送，已发送却未登记回执。
    def unacknowledged(remove):
        with sqlite3.connect(root / 'state.db') as db:
            run, receipt = db.execute("SELECT run,receipt FROM run_returns ORDER BY run LIMIT 1").fetchone()
            assert receipt
            if remove:
                db.execute("DELETE FROM session_deliveries WHERE id=?", (receipt,))
            db.execute("UPDATE run_returns SET receipt=NULL,due=0 WHERE run=?", (run,))
            return run, receipt

    for remove in (True, False):
        run, old = unacknowledged(remove)
        with backend(*args) as (_, send):
            send('automation/permissions', 'PUT', {'global': 'workspace'})
            def returned():
                return next(r['returned'] for r in send('automation')['recent'] if r['run'] == run)
            receipt = eventually(returned)
            assert (receipt != old) == remove
            assert len(send('automation')['recent']) == before

    # 已完成的计划任务在回传前撤权，原会话不得收到新的通知。
    with sqlite3.connect(root / 'state.db') as db:
        run, receipt = db.execute("SELECT run,receipt FROM run_returns ORDER BY run DESC LIMIT 1").fetchone()
        db.execute("DELETE FROM session_deliveries WHERE id=?", (receipt,))
        db.execute("UPDATE run_returns SET receipt=NULL,due=0 WHERE run=?", (run,))
    with backend(*args) as (_, send):
        send('automation', 'PUT', dict(source='scheduler', enabled=False))
        send('automation/permissions', 'PUT', {'global': 'workspace'})
        eventually(lambda: any(r['run'] == run and r['return_error'] for r in send('automation')['recent']))
        assert len(send('automation')['recent']) == before - 1


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(('127.0.0.1', 0), AutomationModel) as server:
        server.scenario = AutomationFixture()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            test(Path(sys.argv[1]).resolve(), Path(folder), server)
            automatic_limits(Path(sys.argv[1]).resolve(), Path(folder) / "limits", server)
            plan_bindings(Path(sys.argv[1]).resolve(), Path(folder) / "bindings", server)
        finally:
            server.shutdown()
