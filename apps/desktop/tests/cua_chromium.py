"""Cua Driver smoke test against a locally staged Google Chrome and offline fixture."""
import contextlib
import os
from pathlib import Path
import re
import select
import subprocess as sp
import sys
import tempfile
import time

from cua_parallel import CLI, ENV, MCP, driver, fixture_pid, require

TITLE = 'DogO Cua Web Fixture'
HERE = Path(__file__).resolve().parent
GOOGLE = 'anchor apple generic and identifier "com.google.Chrome" and certificate leaf[subject.OU] = "EQHXZ8M8AV"'


@contextlib.contextmanager
def managed(args, **kwargs):
    proc = sp.Popen(args, **kwargs)
    try:
        yield proc
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=4)
            except sp.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=2)


def check_observer(observer):
    require(observer.poll() is None and not select.select([observer.stdout], [], [], 0)[0],
            'Foreground fixture changed or observer stopped; no further writes')


def smoke(chrome, fixture_stage, observer_exe):
    sp.run(['/usr/bin/codesign', '--verify', '--deep', '--strict', '-R=' + GOOGLE, str(chrome)], check=True)
    foreground_app = fixture_stage / 'DogO Cua foreground.app'
    sp.run(['/usr/bin/codesign', '--verify', '--deep', '--strict', str(foreground_app)], check=True)
    status = driver('status')
    require('daemon is not running' in status.stdout + status.stderr, 'Not using a preexisting Cua daemon')
    with tempfile.TemporaryDirectory(prefix='profile.', dir=chrome.parent) as profile:
        url = (HERE / 'cua-web-fixture.html').as_uri()
        browser = chrome / 'Contents/MacOS/Google Chrome'
        # No real user profile, remote debugging, or browser attachment.
        args = [str(browser), f'--user-data-dir={profile}', '--no-first-run', '--no-default-browser-check',
                '--disable-background-networking', '--disable-sync', '--disable-component-update',
                '--proxy-server=http://127.0.0.1:9', '--window-size=640,290', '--window-position=580,234', '--app=' + url]
        with managed(args, stdout=sp.DEVNULL) as target:
            try:
                with managed([CLI, 'mcp', '--text-only'], stdin=sp.PIPE, stdout=sp.PIPE, bufsize=0, env=ENV) as proxy:
                    mcp = MCP(proxy)
                    info = mcp.request('initialize', dict(protocolVersion='2025-06-18', capabilities={},
                                       clientInfo=dict(name='DogO Chromium smoke test', version='0')))['serverInfo']
                    require(info['version'] == '0.85.0', 'Unexpected Cua version')
                    mcp.request('notifications/initialized', {}, notify=True)
                    for _ in range(7):
                        try:
                            perms = mcp.call('check_permissions', prompt=False)
                            require(perms.get('accessibility') and perms.get('screen_recording'), 'Missing permissions')
                            break
                        except RuntimeError as exc:
                            if 'permissions_pending' not in str(exc):
                                raise
                            time.sleep(.5)
                    else:
                        raise RuntimeError('Permissions gate did not become ready')
                    visible_windows = set()
                    for _ in range(18):
                        require(target.poll() is None, 'Staged Chrome exited')
                        windows = mcp.call('list_windows', pid=target.pid).get('windows', [])
                        visible_windows.update((w.get('title'), w.get('is_on_screen'), w.get('layer')) for w in windows)
                        match = [w for w in windows if w.get('title') == TITLE and w.get('is_on_screen')]
                        if len(match) == 1:
                            break
                        time.sleep(.35)
                    else:
                        print('Staged Chrome windows:', sorted(visible_windows, key=str), flush=True)
                        raise RuntimeError('Unique offline fixture window not found')
                    window = match[0]
                    wid = window.get('window_id')
                    require(isinstance(wid, int) and wid > 0, 'Invalid Chrome window ID')
                    sp.run(['/usr/bin/open', str(foreground_app)], check=True)
                    time.sleep(.65)
                    fg = fixture_pid(fixture_stage, 'foreground')
                    try:
                        with managed([str(observer_exe), str(fg)], stdin=sp.PIPE, stdout=sp.PIPE) as observer:
                            require(select.select([observer.stdout], [], [], 3)[0] and observer.stdout.readline() == b'ready\n',
                                    'Foreground fixture not active')
                            try:
                                fw = [w for w in mcp.call('list_windows', pid=fg).get('windows', [])
                                      if w.get('title') == 'DogO Cua · Foreground' and w.get('is_on_screen')]
                                require(len(fw) == 1, 'Foreground fixture window identity not verified')
                                a, b = window['bounds'], fw[0]['bounds']
                                covered = (b['x'] <= a['x'] and b['y'] <= a['y'] and
                                           b['x'] + b['width'] >= a['x'] + a['width'] and
                                           b['y'] + b['height'] >= a['y'] + a['height'])
                                print(f'Chrome bounds={a}; foreground bounds={b}; fully covered={covered}', flush=True)
                                require(covered, 'Foreground fixture does not fully cover the Chrome window')

                                def snapshot():
                                    check_observer(observer)
                                    require(target.poll() is None, 'Staged Chrome exited')
                                    state = mcp.call('get_window_state', pid=target.pid, window_id=wid, tree_format='both',
                                                     include_screenshot=False)
                                    require(state.get('pid') == target.pid and state.get('window_id') == wid and
                                            state.get('window_title') == TITLE, 'Snapshot identity mismatch')
                                    return state

                                def control(state, role, label):
                                    rows = [r for r in state['elements'] if r.get('role') == role and r.get('enabled', True)
                                            and label in (r.get('label'), r.get('description'), r.get('title'))]
                                    require(len(rows) == 1, f'Missing or ambiguous {label}')
                                    token = rows[0].get('element_token', '')
                                    snap = state['snapshot_id']
                                    require(re.fullmatch(r's[0-9a-f]{8}', snap) and re.fullmatch(snap + r':\d+', token),
                                            'Wrong-snapshot element token')
                                    return token

                                def counts(state):
                                    matches = set(re.findall(r'Fixture clicks: (\d+)\s*\|\s*Test value matched: (yes|no)',
                                                             state['tree_markdown']))
                                    require(len(matches) == 1, 'Unique fixture counters not visible')
                                    return matches.pop()

                                state = snapshot()
                                require(counts(state) == ('0', 'no'), 'Unexpected initial state')
                                button = control(state, 'AXButton', 'Fixture Web Click')
                                control(state, 'AXTextField', 'Fixture Web Field')
                                print('PASS: read offline page and exact controls from background Chrome', flush=True)
                                check_observer(observer)
                                clicked = mcp.call('click', element_token=button, scope='window', delivery_mode='background')
                                print('click route:', clicked.get('route'), 'effect:', clicked.get('effect'), flush=True)
                                state = snapshot()
                                require(counts(state) == ('1', 'no'), 'Page did not confirm one click; no fill attempted')
                                check_observer(observer)
                                filled = mcp.call('set_value', element_token=control(state, 'AXTextField', 'Fixture Web Field'),
                                                  value='dogo-cua-web-1')
                                print('fill route:', filled.get('route'), 'effect:', filled.get('effect'), flush=True)
                                require(counts(snapshot()) == ('1', 'yes'), 'Page did not confirm the expected fill')
                                print('PASS: page confirmed one click and exact test value', flush=True)
                                time.sleep(.3)
                            finally:
                                output, _ = observer.communicate(input=b'\n', timeout=3)
                                print('observer:', output.decode().strip().replace('\n', ', '), flush=True)
                            require(b'focus-changed' not in output and b'foreground=true' in output and b'clipboard=true' in output,
                                    'Focus or clipboard changed')
                    finally:
                        if fixture_pid(fixture_stage, 'foreground') == fg:
                            os.kill(fg, 15)
            finally:
                driver('stop')


if __name__ == '__main__':
    if len(sys.argv) != 4:
        sys.exit('Usage: python3 cua_chromium.py STAGED_CHROME_APP FIXTURE_STAGE OBSERVER_BINARY')
    try:
        smoke(*(Path(p).resolve(strict=True) for p in sys.argv[1:]))
    except (RuntimeError, TimeoutError, sp.SubprocessError) as exc:
        sys.exit(f'STOP: {exc}')
