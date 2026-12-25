"""Manual local test for Cua 0.85.0. Only the two self-built fixtures are targets."""
import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import time

CLI = '/Applications/CuaDriver.app/Contents/MacOS/cua-driver'
ENV = dict(os.environ, DO_NOT_TRACK='1')


def driver(*args):
    return subprocess.run([CLI, *args], capture_output=True, text=True, env=ENV, timeout=5)


def fixture_pid(stage, role):
    exe = str(stage / f'DogO Cua {role}.app' / 'Contents/MacOS/fixture')
    rows = subprocess.check_output(['/bin/ps', '-ax', '-o', 'pid=,command='], text=True)
    pids = [int(parts[0]) for row in rows.splitlines()
            if len(parts := row.strip().split(None, 1)) == 2 and parts[1] == exe]
    if len(pids) != 1:
        raise RuntimeError(f'Expected one exact {role} fixture process, found {len(pids)}')
    return pids[0]


class MCP:
    def __init__(self, proc):
        self.proc, self.buffer, self.serial = proc, b'', 0

    def request(self, method, params, *, notify=False):
        self.serial += 1
        msg = dict(jsonrpc='2.0', method=method, params=params)
        if not notify:
            msg['id'] = self.serial
        self.proc.stdin.write((json.dumps(msg) + '\n').encode())
        if notify:
            return
        end = time.monotonic() + 4
        while time.monotonic() < end:
            while b'\n' in self.buffer:
                line, self.buffer = self.buffer.split(b'\n', 1)
                msg = json.loads(line)
                if msg.get('id') == self.serial:
                    if 'error' in msg:
                        raise RuntimeError(f'{method}: {msg["error"].get("code")}')
                    return msg['result']
            if not select.select([self.proc.stdout], [], [], max(0, end - time.monotonic()))[0]:
                break
            chunk = os.read(self.proc.stdout.fileno(), 65536)
            if not chunk:
                break
            self.buffer += chunk
        raise TimeoutError(method)

    def call(self, name, **args):
        rsp = self.request('tools/call', dict(name=name, arguments=dict(args, session='dogo-cua-parallel-p0')))
        data = rsp.get('structuredContent') or {}
        if rsp.get('isError'):
            raise RuntimeError(f'{name}: {data.get("refusal", {}).get("code", "tool_error")}')
        if any(block.get('type') != 'text' for block in rsp.get('content', [])):
            raise RuntimeError(f'{name}: non-text result')
        return data


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def counters(state):
    match = re.search(r'Fixture clicks: (\d+)\s*\|\s*Test value matched: (yes|no)\s*\|\s*Became key: (\d+)',
                      state['tree_markdown'])
    require(match, 'Missing target counters')
    return int(match[1]), match[2], int(match[3])


def element(state, role, label):
    snap = state['snapshot_id']
    rows = [row for row in state['elements'] if row.get('role') == role and row.get('label') == label
            and row.get('parent_index') == 0 and row.get('enabled') is True]
    require(len(rows) == 1 and re.fullmatch(r's[0-9a-f]{8}', snap), 'Missing or ambiguous target element')
    token = rows[0].get('element_token', '')
    require(re.fullmatch(re.escape(snap) + r':\d+', token), 'Wrong-snapshot element token')
    return token


def run(stage, *, wait):
    foreground = fixture_pid(stage, 'foreground')
    target = fixture_pid(stage, 'target')
    path = stage / 'foreground-metrics.json'

    def metrics():
        try:
            datum = json.loads(path.read_text())
        except FileNotFoundError:
            return None
        return datum if datum.get('pid') == foreground else None

    def check(metric, arm):
        require(metric and metric['arm'] == arm, 'Foreground watcher stopped or was rearmed')
        require(metric['sequence_intact'] and metric['focus_losses'] == 0 and metric['clipboard_unchanged']
                and metric['input_focused'], 'Foreground sequence, focus or clipboard changed; stopping writes')
        return metric

    def wait_for_input(arm, initial, seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            data = metrics()
            if arm is not None:
                check(data, arm)
            if data and data['length'] > initial:
                return check(data, data['arm'] if arm is None else arm)
            time.sleep(.025)
        return None

    status = driver('status')
    require('daemon is not running' in status.stdout + status.stderr, 'Preexisting Cua daemon; not touching it')
    initial = metrics()
    print('Waiting for a fresh arm and live input in the foreground fixture.', flush=True)
    end = time.monotonic() + wait
    while time.monotonic() < end:
        first = metrics()
        if first and first['arm'] > (initial['arm'] if initial else 0) and first['length'] >= 4:
            check(first, first['arm'])
            break
        time.sleep(.025)
    else:
        print('NOT RUN: no fresh arm with live foreground input; no driver started and no writes issued.')
        return 2
    arm = first['arm']
    proc = subprocess.Popen([CLI, 'mcp', '--text-only'], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            bufsize=0, env=ENV)
    try:
        mcp = MCP(proc)
        info = mcp.request('initialize', dict(protocolVersion='2025-06-18', capabilities={},
                           clientInfo=dict(name='DogO fixture test', version='0')))['serverInfo']
        require(info['version'] == '0.85.0', 'Unexpected Cua version')
        mcp.request('notifications/initialized', {}, notify=True)
        for _ in range(5):
            try:
                perms = mcp.call('check_permissions', prompt=False)
                require(perms.get('accessibility') and perms.get('screen_recording'), 'Missing required permissions')
                break
            except RuntimeError as error:
                if 'permissions_pending' not in str(error):
                    raise
                time.sleep(.6)
        else:
            raise RuntimeError('Cua permissions gate not ready')
        def window(pid, role):
            require(fixture_pid(stage, role.lower()) == pid, f'{role} process changed')
            windows = mcp.call('list_windows', pid=pid).get('windows', [])
            exact = [w for w in windows if w.get('pid', pid) == pid and w.get('title') == f'DogO Cua · {role}']
            require(len(exact) == 1 and exact[0].get('is_on_screen'), f'{role} window identity or visibility does not match')
            return exact[0]

        back, front = window(target, 'Target'), window(foreground, 'Foreground')
        require(back.get('bounds') and back['bounds'] == front.get('bounds'), 'Fixture windows no longer overlap exactly')
        wid = back.get('window_id') or back.get('id')
        require(isinstance(wid, int) and wid > 0 and wid != (front.get('window_id') or front.get('id')),
                'Invalid target window ID')

        def snapshot():
            require(fixture_pid(stage, 'target') == target, 'Target process changed')
            state = mcp.call('get_window_state', pid=target, window_id=wid, tree_format='both', include_screenshot=False)
            require(state.get('pid') == target and state.get('window_id') == wid and state.get('window_title') == 'DogO Cua · Target',
                    'Snapshot is not from the target fixture')
            return state

        state = snapshot()
        require(counters(state) == (0, 'no', 0), 'Restart the target fixture before a new run')
        overlaps = 0
        for n in range(1, 4):
            require(wait_for_input(arm, check(metrics(), arm)['length'], 2), 'No recent input; stopping before click')
            require(fixture_pid(stage, 'target') == target, 'Target process changed')
            clicked = mcp.call('click', element_token=element(state, 'AXButton', 'Fixture Test Click'),
                               scope='window', delivery_mode='background')
            check(metrics(), arm)
            state = snapshot()
            require(counters(state) == (n, 'no', 0), 'Target click count or focus unexpected')
            require(wait_for_input(arm, check(metrics(), arm)['length'], 2), 'No recent input; stopping before fill')
            require(fixture_pid(stage, 'target') == target, 'Target process changed')
            pre = check(metrics(), arm)['length']
            filled = mcp.call('set_value', element_token=element(state, 'AXTextField', 'Fixture Test Field'),
                              value=f'dogo-cua-p0-{n}')
            post = check(metrics(), arm)['length']
            overlaps += post > pre
            state = snapshot()
            require(counters(state) == (n, 'yes', 0), 'Target fill or focus unexpected')
            print(f'Round {n}: routes {clicked.get("route")}/{filled.get("route")}, '
                  f'foreground chars during fill request: {post - pre}', flush=True)
        time.sleep(.35)  # allow foreground fixture to sample the pasteboard again
        check(metrics(), arm)
        if overlaps == 0:
            print('INCONCLUSIVE: no foreground input observed during a fill request.')
            return 2
        print(f'PASS: three verified target writes; foreground input overlapped {overlaps}/3 fill requests; '
              'sequence intact, no focus losses, clipboard unchanged.')
        return 0
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
        driver('stop')


if __name__ == '__main__':
    if len(sys.argv) not in (2, 3):
        sys.exit('Usage: python3 cua_parallel.py FIXTURE_STAGE [WAIT_SECONDS]')
    try:
        sys.exit(run(Path(sys.argv[1]).resolve(), wait=int(sys.argv[2]) if len(sys.argv) == 3 else 25))
    except (RuntimeError, TimeoutError) as exc:
        sys.exit(f'STOP: {exc}')
