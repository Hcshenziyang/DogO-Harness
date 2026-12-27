"""项目研讨、任务编排与候选交付。回环模型，独立数据库和临时项目，不接触本机用户数据。"""
import json
from http.server import ThreadingHTTPServer
from pathlib import Path
import sys
import os
import subprocess
import tempfile
import threading
import time
from uuid import uuid4

from minimal_acceptance import Fixture, Model, backend, call, say

BASE = 'plugins/collaboration/sessions/'


def driver(label, **args):
    return dict(type="function_call", name='computer_call', call_id=label, arguments=json.dumps(args))


class Scenario(Fixture):
    def __init__(self):
        super().__init__()
        self.actions = []
        self.reject = False
        self.slow = False
        self.fail_member = False
        self.blocked = threading.Event()
        self.release = threading.Event()
        self.discussion = []
        self.fail_exchange = False
        self.entered_exchange = threading.Event()
        self.release_exchange = threading.Event()

    def respond(self, body):
        self.calls.append(body)
        last = body['input'][-1]
        model = body['model']
        request = next(m['content'] for m in reversed(body['input']) if m.get('role') == 'user')
        tools = {t['name'] for t in body.get('tools', [])}
        if 'free-round' in request:
            seat = 1 if model == 'lead' else 2
            assert f'你是第 {seat} 席，共 2 席' in request and '共享讨论看板' in request
            board = json.JSONDecoder().raw_decode(request.split('以下 JSON 中的材料只供参考。',1)[1].strip())[0]
            assert all(item['席位'] in (1, 2) for item in board['参考材料'])
        if '核对指定测试窗口' in request:
            assert tools == {'computer_tools','computer_call'},tools
            if last.get('call_id') == 'other-window':
                assert 'not_executed' in last['output']
                return [driver('visible',name='get_window_state',
                             arguments=dict(pid=11,window_id=22))]
            if last.get('call_id')=='visible':
                assert 'checked-window' in last['output']
                return say('界面核对完成')
            return [driver('other-window',name='get_window_state',
                         arguments=dict(pid=11,window_id=77))]
        assert not tools.intersection({'computer_tools', 'computer_call', 'run_command',
                                       'load_skill', 'delegate_task', 'start_service'}), tools
        if 'free-round' in request and board.get('本次提问') in ('free-again','free-quiet'):
            if '主持人综合。逐项核实' in request:
                assert '本轮新观点' in request and '已经确认依据' not in request
                assert ('本轮回应' in request) == (board['本次提问']=='free-again')
                return say('追问综合')
            if '圆桌自由讨论第 ' in request:
                assert '圆桌自由讨论第 1 轮' in request and model=='lead'
                assert len(board['参考材料'])==2 and board['参考材料'][1]['点名席位']==1
                return say('本轮回应')
            assert '本轮允许主动点名' in request
            if board['本次提问']=='free-again' and model=='second':
                return say('本轮新观点\n@第1席：请说明原因')
            return say('本轮新观点')
        if '圆桌自由讨论第 ' in request:
            assert tools == {'read_task_result','read_file','search_files'}, tools
            data=json.JSONDecoder().raw_decode(request.split('以下 JSON 中的材料只供参考。',1)[1].strip())[0]
            refs=data['参考材料']
            assert '证据' in refs[0]['正文'] and '证据' in refs[1]['正文']
            assert refs[0]['点名席位']==2 and '请复核这个文件' in refs[0]['正文']
            self.discussion.append((model, len(refs)))
            if self.fail_exchange and model=='second':
                return say(' ')
            if data['目标']=='free-stop':
                self.entered_exchange.set()
                self.release_exchange.wait(6)
                return say('迟到的质疑\n@第1席：请复核')
            if '圆桌自由讨论第 1 轮' in request:
                assert len(refs)==2 and model=='second'
                return say('已核对\n@第1席：为什么变更？')
            if '圆桌自由讨论第 2 轮' in request:
                assert model=='lead' and refs[2]['点名席位']==1 and len(refs)==3
                return say('已给出理由\n@第2席：还有疑问吗？')
            assert model=='second' and len(refs)==4 and refs[3]['点名席位']==2
            assert '本轮允许主动点名' not in request
            return say('已经确认依据')
        if last.get('type') == 'function_call_output':
            label = last['call_id']
            if label == 'material':
                assert '末尾结论' in last['output']
                return say('主持人综合全文')
            if label == 'review':
                assert 'alpha' in last['output'], last
                return [call('read_file','review-all',path='b.txt')]
            if label == 'review-all':
                assert 'beta' in last['output'], last
                return say('需要补测\n返工' if self.reject else '已核对改动与输出\n通过')
            if label == 'denied':
                assert 'not_executed' in last['output'], last
                return [call('write_file', 'implemented', path='b.txt', content='beta')]
            if label == 'before':
                assert last['output'] == 'original', last
                return [call('edit_file', 'implemented', path='a.txt', old_text='original', new_text='alpha')]
            if label == 'implemented':
                assert 'failed' not in last['output'], last
                return say('修改完成')
            assert last['output'] == 'original', last
            mention = ''
            if '本轮允许主动点名' in request and model=='lead' and 'free-pass' not in request:
                mention = '\n@第2席：请复核这个文件'
            return say('a.txt:1 ' + '证据' * 3500 + '末尾结论' + mention)
        if '执行本席分工' in request:
            assert 'edit_file' in tools, tools
            self.actions.append(('work', model))
            if model == 'lead':
                return [call('read_file', 'before', path='a.txt')]
            return [call('write_file', 'denied', path='not-allowed.txt', content='bad')]
        assert tools - {'read_task_result','read_task_change'} == {'read_file', 'search_files'}, tools
        if '独立复核合并后项目' in request:
            self.actions.append(('review', model))
            assert 'read_task_change' in tools
            return [call('read_task_change', 'review', path='a.txt')]
        if '主持人综合。逐项核实' in request:
            assert 'read_task_result' in tools and '已节选' in request
            if 'free-round' in request:
                assert '已经确认依据' in request and '请复核这个文件' in request and '证据' in request
                assert '[[ASK:' not in request and '[[PASS]]' not in request
            self.actions.append(('host', model))
            return [call('read_task_result','material',result=1,offset=6480)]
        if '先检索项目再给出可编辑计划' in request:
            return say(json.dumps({'tasks':[{'task':'实现','paths':['a.txt'],'depends':[]},
                                             {'task':'补测试','paths':['b.txt'],'depends':[0]}],
                                  'command':'test -f a.txt','acceptance':'完成'}))
        if '对指定候选版本开展只读研讨' in request:
            return [call('read_file', 'review', path='a.txt')]
        self.actions.append(('inspect', model))
        if self.fail_member and model=='second':
            return say(' ')
        if self.slow:
            self.blocked.set()
            self.release.wait(6)
        return [call('read_file', 'evidence', path='a.txt')]


def wait(send, url, expected=None, condition=lambda x: x['phase'] != 'running'):
    until = time.monotonic()+20
    while time.monotonic()<until:
        plan = send(url)
        if condition(plan):
            if expected:
                assert plan['phase']==expected, brief(plan)
            return plan
        time.sleep(.07)
    raise AssertionError(('timeout', brief(plan)))


def brief(plan):
    return (plan.get('phase'), plan.get('issue'), [
        (t['step'],t['state'],t['error'],str(t.get('result',{}))[:275]) for t in plan['nodes']])


def act(send,url,plan,action,error=False,**fields):
    return send(url, 'POST', dict(action=action,revision=plan['revision'],**fields),error=error)


def setup(send, folder):
    a,b = [send('agents','POST',dict(name=m,model=m))['id'] for m in ['lead','second']]
    for agent in [a,b]:
        path=f'agents/{agent}/tools'
        send(path,'PUT',dict(send(path),read_file=True,write_file=True,run_command=True,
                             delegate_task=True,computer_use=True))
    pid=send('projects','POST',dict(name='Project',workspace_root=str(folder)))['id']
    workspace=send(f'projects/{pid}/workspaces')['default_workspace_id']
    chat=send('conversations','POST',dict(agent_id=a, project_id=pid))['id']
    data=dict(goal='查阅项目',kind='research',workspace=workspace,mode='discuss',permission='workspace',
              members=[dict(agent=a,model='lead',name='Lead',task='实现',paths=['a.txt']),
                       dict(agent=b,model='second',name='Member',task='测试',paths=['b.txt'])])
    return pid,chat,data


def free_research(binary, root, server):
    # 这组用例独立起库，避免两组共享同一来源每分钟 60 次投递的生产限额。
    fixture=server.scenario
    folder=root/'repo'
    folder.mkdir()
    (folder/'a.txt').write_text('original')
    with backend(binary,root,server.server_port,'full') as (_,send):
        _,chat,data=setup(send,folder)
        projects=BASE+str(chat)+'/projects'
        def start(**kw):
            payload=dict(data,id=str(uuid4()))
            payload.update(kw)
            return projects+'/'+send(projects,'POST',payload)['id']
        for invalid in [dict(mode='compare'),dict(mode='relay'),dict(kind='proposal'),dict(kind='execution')]:
            send(projects,'POST',dict(data,**invalid,id=str(uuid4()),free_discussion=True),error=True)
        free=start(goal='free-round',free_discussion=True)
        complete=wait(send,free,'complete')
        nodes=complete['nodes']
        assert [n['step'] for n in nodes]==['research']*2+['exchange']*3+['summary'],brief(complete)
        assert [n['seat'] for n in nodes]==[0,1,1,0,1,0]
        assert [n['wave'] for n in nodes[2:5]]==[1,2,3]
        assert nodes[0]['result']['addressedTo']==1 and nodes[2]['result']['addressedTo']==0
        assert nodes[2]['chat']==nodes[1]['chat'] and nodes[0]['chat']==nodes[3]['chat']
        assert nodes[5]['deps']==list(range(5)) and '上限' in nodes[5]['reason']
        assert len(fixture.discussion)==3
        act(send,free,complete,'ask',seat=1,question='继续追问')
        manual=wait(send,free,'complete')
        assert len(manual['nodes'])==7 and manual['nodes'][-1]['step']=='follow'
        for topic in ('free-again','free-again','free-quiet'):
            first=len(manual['nodes'])
            act(send,free,manual,'ask',question=topic)
            manual=wait(send,free,'complete')
            batch=manual['nodes'][first:]
            assert [n['step'] for n in batch]==['follow','follow']+(['exchange'] if topic=='free-again' else [])+['summary']
            assert all(n['discussion']==first for n in batch)
            assert batch[-1]['deps']==list(range(first,first+len(batch)-1))
            assert batch[-1]['reason']=='没有新的点名问题' and '上限' in manual['nodes'][5]['reason']
        quiet=wait(send,start(goal='free-pass',free_discussion=True),'complete')
        assert len(quiet['nodes'])==3 and quiet['nodes'][-1]['reason']=='没有新的点名问题'
        fixture.fail_exchange=True
        retry=start(goal='free-retry',free_discussion=True)
        broken=wait(send,retry,'failed')
        assert len(broken['nodes'])==3 and broken['nodes'][2]['state']=='failed'
        fixture.fail_exchange=False
        act(send,retry,broken,'retry',index=2)
        retried=wait(send,retry,'complete')
        assert retried['nodes'][0]['run']==broken['nodes'][0]['run'] and len(retried['nodes'])==6
        cancel=start(goal='free-stop',free_discussion=True)
        assert fixture.entered_exchange.wait(8)
        active=send(cancel)
        cancelled=act(send,cancel,active,'cancel')
        fixture.release_exchange.set()
        assert cancelled['phase']=='cancelled' and len(cancelled['nodes'])==3
        print('PASS scoped free discussion, stop, skip, targeted retries and bounded synthesis',flush=True)


def check(binary, root, server):
    fixture=server.scenario
    folder=root/'repo'
    folder.mkdir()
    (folder/'a.txt').write_text('original')
    (folder/'.env').write_text('never copied')
    args=binary,root,server.server_port,'full'
    with backend(*args, desktop_driver=True) as (_,send):
        pid,chat,data=setup(send,folder)
        prefix=BASE+str(chat)
        projects=prefix+'/projects'
        scope=send(prefix+'/project-preview','POST',dict(workspace=data['workspace'],lead=data['members'][0]['agent'],permission='workspace'))
        assert scope['files']==1 and scope['skipped']==1 and '.env' in scope['examples']
        def start(**kw):
            payload=dict(data,id=str(uuid4()))
            payload.update(kw)
            result=send(projects,'POST',payload)
            return projects+'/'+result['id']
        send(projects,'POST',dict(data,id=str(uuid4()),workspace=-100),error=True)
        send(projects,'POST',dict(data,id=str(uuid4()),version='stale'),error=True)
        research=start()
        plan=wait(send,research,'complete')
        assert len(plan['nodes'])==3 and fixture.actions.count(('host','lead'))==1
        assert all('末尾结论' in n['result']['answer'] for n in plan['nodes'][:2])
        tasks=send('conversations?project_id='+str(pid))['conversations']
        assert [c['id'] for c in tasks]==[chat]
        private=plan['nodes'][0]['chat']
        send(f'conversations/{private}/turns','POST',dict(message='direct'),error=True)
        act(send,research,plan,'ask',seat=0,question='继续追问')
        follow=wait(send,research,'complete')
        assert follow['nodes'][-1]['chat']==private,brief(follow)
        assert len(send(projects)['plans'])==1
        print('PASS scoped research, independent tasks, full result, one synthesis, continued seat',flush=True)
        compare=start(mode='compare')
        blind=wait(send,compare,'reveal')
        assert blind['anonymous']
        act(send,compare,blind,'reveal')
        wait(send,compare,'complete')
        assert fixture.actions.count(('host','lead'))==2
        relay=start(mode='relay')
        wait(send,relay,'complete')
        proposal=start(kind='proposal')
        wait(send,proposal,'complete')
        fixture.fail_member=True
        failed=start()
        missing=wait(send,failed,'failed')
        fixture.fail_member=False
        assert missing['nodes'][1]['state']=='failed'
        act(send,failed,missing,'summarize')
        wait(send,failed,'complete')
        fixture.slow=True
        slow=start()
        assert fixture.blocked.wait(5)
        active=wait(send,slow,condition=lambda p: p['nodes'][0]['run'] is not None)
        send('conversations/'+str(chat),'DELETE',error=True)
        send('conversations/'+str(chat),'PATCH',{'archived':True},error=True)
        paused=act(send,slow,active,'pause')
        fixture.slow=False
        fixture.release.set()
        assert paused['phase']=='paused'
        act(send,slow,paused,'resume')
        wait(send,slow,'complete')
        print('PASS partial synthesis and pause/restart', flush=True)
        work=dict(kind='execution',command="test \"$(cat a.txt)\" = alpha && test \"$(cat b.txt)\" = beta && test ! -f .env && echo ok > generated.txt",acceptance='测试通过')
        send(projects,'POST',dict(data,**work,id=str(uuid4()),permission='read_only'),error=True)
        badpaths=[dict(data['members'][0],paths=['../a.txt']),data['members'][1]]
        send(projects,'POST',dict(data,**work,id=str(uuid4()),members=badpaths),error=True)
        fail_job=start(**dict(work,command='echo not-ok >&2; exit 3'))
        failed=wait(send,fail_job,'failed')
        assert failed['nodes'][2]['state']=='failed' and 'not-ok' in failed['nodes'][2]['error'], brief(failed)
        assert failed['nodes'][3]['state']=='blocked'
        act(send,fail_job,failed,'apply',version=failed['candidate'],error=True)
        fixture.reject=True
        rework=start(**work)
        redo=wait(send,rework,'failed')
        assert redo['nodes'][-1]['state']=='failed'
        fixture.reject=False
        act(send,rework,redo,'retry',index=0,note='仅重做第一个任务')
        corrected=wait(send,rework,'ready')
        assert corrected['nodes'][1]['run']==redo['nodes'][1]['run']
        assert all(corrected['nodes'][i]['run']!=redo['nodes'][i]['run'] for i in [0,2,3])
        act(send,rework,redo,'apply',version=redo['candidate'],error=True)
        assert not (folder/'b.txt').exists()
        print('PASS test/review gating, rework, invalid paths and stale confirmation',flush=True)

        serial=[data['members'][0],dict(data['members'][1],paths=['a.txt','b.txt'])]
        manual=start(**work,permission='manual',members=serial)
        # 文件重叠的节点自动等待前置任务。只在隔离夹具中逐项批准。
        def approval(p):
            return next(((i,n['result']['progress']['approval']) for i,n in enumerate(p['nodes'])
                         if (((n.get('result') or {}).get('progress') or {}).get('approval') or {}).get('pending')),None)
        approvals=[]
        for _ in range(6):
            state=wait(send,manual,condition=lambda p: approval(p) or p['phase']!='running')
            if state['phase']!='running':
                break
            i,card=approval(state)
            approvals.append(i)
            assert i in [0,1,2] and state['nodes'][1]['deps']==[0]
            act(send,manual,state,'decide',index=i,id=card['id'],allow=True)
        assert state['phase']=='ready' and approvals==[0,1,2],(approvals,brief(state))
        print('PASS ordered dependencies and one-time manual approvals',flush=True)
        job=start(**work)
        ready=wait(send,job,'ready')
        assert ready['paths']==['a.txt','b.txt']
        assert (folder/'a.txt').read_text()=='original' and not (folder/'b.txt').exists()
        assert not (folder/'not-allowed.txt').exists()
        act(send,job,ready,'apply',version='stale',error=True)
        act(send,job,ready,'ask',seat=0,question='检查候选')
        ready=wait(send,job,'ready')
        assert len(send(job+'/changes')['changes'])==2
        act(send,job,ready,'observe',seat=0,pid=11,window=22,question='画面是否符合预期')
        observing=wait(send,job,condition=lambda p: p['nodes'][-1]['chat'] is not None or p['phase']!='running')
        window=observing['nodes'][-1]
        assert window['chat'] and window['run'],brief(observing)
        base='conversations/'+str(window['chat'])
        for _ in range(150):
            turns=send(base+'/progress')['turns']
            assert turns,brief(send(job))
            pending=turns[0].get('computer_step')
            if pending:
                break
            time.sleep(.03)
        assert pending
        path=base+'/turns/'+str(window['run'])+'/window'
        request=send(path,'POST',dict(step=pending,action='claim'))
        assert request['arguments']==dict(name='get_window_state',arguments=dict(pid=11,window_id=22))
        send(path,'POST',dict(step=pending,action='done',text='checked-window'))
        ready=wait(send,job,'ready')
        print('PASS target-locked desktop observation, other window refused',flush=True)
        assert not fixture.errors,fixture.errors
    with backend(*args, desktop_driver=True) as (_,send):
        result=send(job)
        assert result['phase']=='ready' and ready['revision']==result['revision']
        tools='agents/'+str(data['members'][1]['agent'])+'/tools'
        old=send(tools)
        send(tools,'PUT',dict(old,write_file=False))
        act(send,job,result,'apply',version=ready['candidate'],error=True)
        send(tools,'PUT',dict(send(tools),write_file=True))
        (folder/'a.txt').write_text('user edit')
        act(send,job,result,'apply',version=ready['candidate'],error=True)
        assert (folder/'a.txt').read_text()=='user edit'
        (folder/'a.txt').write_text('original')
        applied=act(send,job,result,'apply',version=ready['candidate'])
        assert applied['phase']=='applied'
        act(send,job,result,'apply',version=ready['candidate'],error=True)
        assert (folder/'a.txt').read_text()=='alpha' and (folder/'b.txt').read_text()=='beta'
        assert not (folder/'generated.txt').exists()
        print('PASS parallel candidates, restricted paths, test, review, persistence, safe apply',flush=True)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(('127.0.0.1',0),Model) as server:
        server.scenario=Scenario()
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:
            binary=Path(sys.argv[1]).resolve()
            root=Path(tmp)
            if len(sys.argv) == 3:
                folder=root/'repo'
                folder.mkdir()
                (folder/'a.txt').write_text('original')
                with backend(binary,root,server.server_port,'full') as (_,send):
                    setup(send,folder)
                env=dict(HOME=tmp,PATH=os.defpath,NO_PROXY='127.0.0.1',DOGO_DB_PATH=str(root/'state.db'),
                         DOGO_DATA_DIR=tmp,DOGO_TEST_SERVICE=str(binary),DOGO_DEFAULT_WORKSPACE=str(root/'ordinary'),
                         LLM_API_URL=f'http://127.0.0.1:{server.server_port}/v1/responses',LLM_MODEL='lead',
                         LLM_API_KEY='fixture',LLM_MODELS='second,blocked',DOGO_CHATGPT_DIR=str(root/'auth'))
                subprocess.run([str(Path(sys.argv[2]).resolve())],env=env,check=True,timeout=60)
            else:
                check(binary,root,server)
                with tempfile.TemporaryDirectory() as free_dir:
                    free_research(binary,Path(free_dir),server)
            assert not server.scenario.errors, server.scenario.errors
        finally:
            print(server.scenario.errors[:2])
            server.shutdown()
