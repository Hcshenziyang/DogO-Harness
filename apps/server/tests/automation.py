"""桌面管道、临时 SQLite 和本地模型，覆盖自动投递及重启对账。"""
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer
from minimal_acceptance import Fixture, StreamingModel, backend, turn, call


class Scenario(Fixture):
    def respond(self, body):
        if body['input'][-1].get('content') == 'async-consult':
            self.calls.append(body)
            return [call('delegate_task', 'async-1', agent_id=self.worker,
                         task='limited', mode='async_notify')]
        return super().respond(body)


def eventually(fn):
    for _ in range(120):
        value = fn()
        if value:
            return value
        time.sleep(.05)
    raise AssertionError('等待回传超时')


def test(binary, root, server):
    args = binary, root, server.server_port, sys.argv[2]
    fixture = server.scenario
    with backend(*args) as (_, send):
        send("automation/permissions", "PUT", {"global":"workspace"})
        agent = send('agents', 'POST', dict(name='lead', model='lead'))['id']
        chat = send('conversations', 'POST', dict(agent_id=agent))['id']
        url = f'conversations/{chat}'
        existing = dict(type='existing', conversation_id=chat)
        new = dict(type='new', agent_id=agent, title='独立会话')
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
        send('automation', 'POST', dict(source='greeting', text='daily',
             destination=dict(target=existing, action='run')))
        send('automation/open', 'POST', opened)
        eventually(lambda: send('automation')['recent'][0]['status'] == 'succeeded')
    with backend(*args) as (_, send):
        send("automation/permissions", "PUT", {"global":"workspace"})
        send('automation/open', 'POST', opened)
        assert len(send('automation')['recent']) == 6
        worker = fixture.worker = send('agents', 'POST', dict(name='worker', model='second'))['id']
        path = f'agents/{agent}'
        policy = path + '/tools'
        send(policy, 'PUT', dict(send(policy), delegate_task=True))
        profile = send(path)
        send(path, 'PUT', dict(profile, preferences=dict(profile['preferences'], teammates=[worker])))
        result = turn(send, url, 'async-consult')
        assert 'accepted' in result, result
        eventually(lambda: any(r['source'] == 'delegation' and r['returned']
                               for r in send('automation')['recent']))
        child = next(c for c in fixture.calls if c['model'] == 'second')
        assert not {'write_file', 'delegate_task', 'run_command'} & {t['name'] for t in child['tools']}
        assert 'hello' not in json.dumps(child['input'])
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

    # 已完成的委派在回传前撤权，原会话不得收到新的通知。
    with sqlite3.connect(root / 'state.db') as db:
        run, receipt = db.execute("SELECT run,receipt FROM run_returns ORDER BY run DESC LIMIT 1").fetchone()
        db.execute("DELETE FROM session_deliveries WHERE id=?", (receipt,))
        db.execute("UPDATE run_returns SET receipt=NULL,due=0 WHERE run=?", (run,))
    with backend(*args) as (_, send):
        send(policy, 'PUT', dict(send(policy), delegate_task=False))
        send('automation/permissions', 'PUT', {'global': 'workspace'})
        eventually(lambda: any(r['run'] == run and r['return_error'] for r in send('automation')['recent']))
        assert len(send('automation')['recent']) == before - 1


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(('127.0.0.1', 0), StreamingModel) as server:
        server.scenario = Scenario()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            test(Path(sys.argv[1]).resolve(), Path(folder), server)
        finally:
            server.shutdown()
