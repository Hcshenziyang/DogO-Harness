"""桌面协议端到端验证。真实的会话队列、并发上限、恢复点与 SQLite，模型只走回环地址。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading
import time

from minimal_acceptance import Fixture, StreamingModel, backend, say, turn, history, wait_for, call


class Scenario(Fixture):
    def __init__(self):
        super().__init__()
        self.pair = threading.Barrier(2)

    def respond(self, body):
        last = body['input'][-1]
        text = last.get('content', '')
        if last.get('call_id') == 'checked':
            self.calls.append(body)
            return say("read-evidence:" + last["output"])
        if '本轮独立复核' in body.get('instructions', ''):
            self.calls.append(body)
            args = json.loads(text)
            assert len(body['input']) == 1 and 'private-history' not in text
            names = {d['name'] for d in body.get('tools', [])}
            assert not names.intersection({'run_command','write_file','edit_file','delegate_task',
                                           'computer_call','computer_tools','ask_user'}), names
            if args['原问题'] == 'both':
                self.pair.wait(timeout=5)
                if body['model'] == 'second':
                    assert 'read_file' in names, names
                    return [call('read_file', 'checked', path='proof.txt')]
                assert '临时审稿' in body['instructions'] and 'lead-secret' not in body['instructions']
            if args['你的分工'] == 'wait':
                self.worker_entered.set()
                assert self.worker_release.wait(10)
            if args['你的分工'] == 'fail':
                return []
            return say('opinion-' + args['你的分工'])
        if any('本轮协助资料' in str(m) for m in body['input']):
            self.calls.append(body)
            return say('one-summary')
        return super().respond(body)


def check(binary, root, server):
    args = binary, root, server.server_port, sys.argv[2]
    fixture = server.scenario
    (root / 'proof.txt').write_text('visible-proof')
    with backend(*args, desktop_driver=True) as (_, send):
        lead = send('agents', 'POST', dict(name='main', model='lead', instructions='lead-secret'))['id']
        worker = send('agents', 'POST', dict(name='reviewer', model='second'))['id']
        project = send('projects','POST',dict(name='test', workspace_root=str(root)))['id']
        chat = 'conversations/' + str(send('conversations','POST',dict(agent_id=lead,project_id=project))['id'])
        path = f'agents/{lead}'
        tools = path + '/tools'
        child = f'agents/{worker}/tools'
        fixed = dict(agent_id=worker, model='second', task='inspect')
        temporary = dict(role='临时审稿',task='review')
        group = dict(members=[fixed,temporary])
        submit = chat + '/turns'
        def records():
            return send(chat+'/messages?timeline=true&limit=60')['messages']
        def idle():
            wait_for(send,chat,lambda p:not p['turns'])

        send(tools,'PUT',dict(send(tools), delegate_task=False, read_file=True))
        send(submit,'POST',dict(message='deny',assistance=group),error=True)
        send(tools,'PUT',dict(send(tools), delegate_task=True))
        send(child,'PUT',dict(send(child), read_file=True, write_file=True, delegate_task=True,
                              computer_use=True,run_command=True))
        send(submit,'POST',dict(message='deny-temp',assistance=group),error=True)
        profile = send(path)
        send(path,'PUT',dict(profile,preferences=dict(profile['preferences'],teammates=[worker],
                                                      allow_temporary=True,temporary_models=['second'])))
        for member in [dict(temporary,model='blocked'),dict(fixed,model='lead'),
                       dict(agent_id=lead,model='lead'),dict(temporary,commands=True)]:
            send(submit,'POST',dict(message='invalid',assistance=dict(members=[member])),error=True)
        send(submit,'POST',dict(message='readonly', permission_mode='read_only',assistance=group),error=True)
        assert not history(send,chat)
        turn(send,chat,'private-history')
        n = len(fixture.calls)
        assert turn(send,chat,'both',assistance=group,request_id='batch') == 'one-summary', fixture.errors
        assert len(fixture.calls)-n == 4, (fixture.calls[n:],fixture.errors)
        body = json.dumps(fixture.calls[-1]['input'],ensure_ascii=False)
        assert 'visible-proof' in body and 'opinion-review' in body, (body,fixture.errors)
        replay = send(submit,'POST',dict(message='both',assistance=group,request_id='batch'))
        assert replay['duplicate']
        send(submit,'POST',dict(message='both',assistance=dict(members=[fixed]),request_id='batch'),error=True)
        assert len(records()) == 4 and [r['status'] for r in records()[-2]['assistance']] == ['succeeded']*2
        assert turn(send,chat,'later') == 'reply:later'
        assert 'opinion-review' not in json.dumps(fixture.calls[-1])
        print('PASS concurrent fixed and temporary assistance, read-only tools, one summary, no history leak')

        run = send(submit,'POST',dict(message='hold'))['run_id']
        assert fixture.hold_entered.wait(4)
        steer = f'{submit}/{run}/steer'
        request = dict(message='also review', request_id='more',
                       assistance=dict(members=[dict(temporary, task='wait', model='second')]))
        send(steer,'POST',request)
        assert fixture.worker_entered.wait(4), fixture.errors
        assert send(steer,'POST',request)['duplicate']
        send(steer,'POST',dict(request,assistance=group),error=True)
        fixture.hold_release.set()
        fixture.worker_release.set()
        idle()
        assert history(send,chat)[-3:] == [('user','hold'),('user','also review'),('assistant','one-summary')]
        assert 'opinion-wait' in json.dumps(fixture.calls[-1]['input'])
        send(steer,'POST',dict(request,request_id='late'),error=True)
        print('PASS add member during inference, late steering rejected')

        fixture.hold_entered.clear()
        fixture.hold_release.clear()
        fixture.worker_entered.clear()
        fixture.worker_release.clear()
        before = len(fixture.calls)
        run = send(submit,'POST',dict(message='hold'))['run_id']
        assert fixture.hold_entered.wait(5)
        steer = f'{submit}/{run}/steer'
        direct = dict(message='helper-only',request_id='detached',assistance=dict(
            members=[dict(fixed,task='wait')], background=True))
        send(steer,'POST',direct)
        assert fixture.worker_entered.wait(5)
        assert send(steer,'POST',direct)['duplicate']
        send(steer,'POST',dict(direct,message='not-the-same'),error=True)
        assert 'helper-only' in fixture.calls[-1]['input'][-1]['content']
        fixture.worker_release.set()
        wait_for(send,chat,lambda p:p['turns'][0]['assistance'][0]['status']=='succeeded')
        fixture.hold_release.set()
        idle()
        assert len(fixture.calls) == before + 2
        assert history(send,chat)[-2:] == [('user','hold'),('assistant','reply:hold')]
        assert records()[-2]['assistance'][0]['supplement']=='helper-only'
        assert send(steer,'POST',direct)['duplicate']
        print('PASS add background member without interrupting or redirecting the main request')

        fixture.hold_entered.clear()
        fixture.hold_release.clear()
        fixture.worker_entered.clear()
        fixture.worker_release.clear()
        resumed = send(submit,'POST',dict(message='hold'))['run_id']
        assert fixture.hold_entered.wait(5)
        send(f'{submit}/{resumed}/steer','POST',direct)
        assert fixture.worker_entered.wait(5)
        send(f'{submit}/{resumed}','DELETE')
        idle()
        fixture.worker_release.set()
        fixture.hold_release.set()
        send(f'{chat}/runs/{resumed}/resume','POST')
        idle()
        for _ in range(100):
            if records()[-2]['assistance'][0]['status'] == 'succeeded':
                break
            time.sleep(.03)
        assert records()[-2]['assistance'][0]['answer'] == 'opinion-wait'
        assert history(send,chat)[-2:] == [('user','hold'),('assistant','reply:hold')]
        print('PASS restore a background-only invitation with no steering messages')

        fixture.worker_entered.clear()
        fixture.worker_release.clear()
        before = len(fixture.calls)
        first = dict(members=[dict(fixed,task='wait')])
        growing = send(submit,'POST',dict(message='growing',assistance=first))['run_id']
        assert fixture.worker_entered.wait(5)
        send(f'{submit}/{growing}/steer','POST',dict(message='more',assistance=dict(members=[temporary])))
        wait_for(send,chat,lambda p:any(m['status']=='succeeded' for m in p['turns'][0]['assistance']))
        fixture.worker_release.set()
        idle()
        assert len(fixture.calls) == before + 3, fixture.calls[before:]
        combined = json.dumps(fixture.calls[-1]['input'])
        assert 'opinion-wait' in combined and 'opinion-review' in combined
        print('PASS invitation added while waiting goes into the first and only summary')

        fixture.worker_entered.clear()
        fixture.worker_release.clear()
        background = dict(members=[dict(fixed,task='wait')],background=True)
        assert turn(send,chat,'background',assistance=background) == 'reply:background'
        assert fixture.worker_entered.wait(5)
        assert turn(send,chat,'free') == 'reply:free'
        assert records()[-4]['assistance'][0]['status'] == 'running'
        fixture.worker_release.set()
        for _ in range(100):
            entry = records()[-4]['assistance'][0]
            if entry['status'] == 'succeeded':
                break
            time.sleep(.03)
        assert entry['answer'] == 'opinion-wait', entry
        assert history(send,chat)[-1] == ('assistant','reply:free')
        print('PASS background opinions do not block a new turn or create additional answers')

        failed = dict(members=[fixed,dict(temporary,task='fail')])
        assert turn(send,chat,'partial',assistance=failed) == 'one-summary'
        results = records()[-2]['assistance']
        assert [m['status'] for m in results] == ['succeeded','failed'] and results[1]['error'], results
        summary = json.dumps(fixture.calls[-1]['input'],ensure_ascii=False)
        assert 'opinion-inspect' in summary and '没有可用意见' in summary
        print('PASS failed member does not suppress other opinions')

        fixture.worker_entered.clear()
        fixture.worker_release.clear()
        waiting = dict(members=background['members'])
        paused = send(submit,'POST',dict(message='pause',assistance=waiting))['run_id']
        assert fixture.worker_entered.wait(5)
        send(f'{chat}/runs/{paused}/pause','POST')
        fixture.worker_release.set()
        idle()
        assert next(r for r in send(chat+'/runs')['runs'] if r['id'] == paused)['status'] == 'paused'
        before = len(fixture.calls)
        send(f'{chat}/runs/{paused}/resume','POST')
        idle()
        assert len(fixture.calls) == before + 1 and history(send,chat)[-1] == ('assistant','one-summary')
        assert 'opinion-wait' in json.dumps(fixture.calls[-1])
        print('PASS resume reuses completed opinions without repeating requests')

        fixture.worker_entered.clear()
        fixture.worker_release.clear()
        send(submit,'POST',dict(message='revoke',assistance=waiting))
        assert fixture.worker_entered.wait(5)
        send(tools,'PUT',dict(send(tools),delegate_task=False))
        fixture.worker_release.set()
        idle()
        assert records()[-2]['assistance'][0]['status'] == 'failed'
        assert 'opinion-wait' not in json.dumps(fixture.calls[-1]['input'])
        send(tools,'PUT',dict(send(tools),delegate_task=True))
        print('PASS revocation during an in-flight request suppresses the response')

        fixture.worker_entered.clear()
        fixture.worker_release.clear()
        detached = send(submit,'POST',dict(message='stop-background',assistance=background))['run_id']
        idle()
        assert fixture.worker_entered.wait(5)
        send(f'{submit}/{detached}','DELETE')
        for _ in range(100):
            if records()[-2]['assistance'][0]['status'] == 'interrupted':
                break
            time.sleep(.03)
        assert records()[-2]['assistance'][0]['status'] == 'interrupted'
        assert history(send,chat)[-1] == ('assistant','reply:stop-background')
        fixture.worker_release.set()
        print('PASS stopping a detached opinion preserves the main answer')

        fixture.worker_entered.clear()
        fixture.worker_release.clear()
        stopped = send(submit,'POST',dict(message='stop',assistance=dict(members=background['members'])))['run_id']
        assert fixture.worker_entered.wait(5)
        send(f'{submit}/{stopped}','DELETE')
        idle()
        fixture.worker_release.set()
        assert next(r for r in send(chat+'/runs')['runs'] if r['id'] == stopped)['status'] == 'cancelled'
        assert not fixture.errors, fixture.errors
    with backend(*args, concurrency=1) as (_, send):
        assert any(r.get('assistance') and r['content']=='both' for r in records())
        assert turn(send,chat,'single-slot',assistance=group) == 'one-summary'
        assert all(member['status']=='succeeded' for member in records()[-2]['assistance'])
        print('PASS cancellation, persistence and single model slot')
        assert not fixture.errors, fixture.errors


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as directory, ThreadingHTTPServer(('127.0.0.1',0),StreamingModel) as server:
        server.scenario = Scenario()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(sys.argv[1]).resolve(),Path(directory), server)
        finally:
            server.shutdown()
