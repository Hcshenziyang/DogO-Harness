"""验证编译期插件装配：空清单可启动，测试组件只注册一次，未知插件拒绝启动。"""
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

BINARY = sys.argv[1]


def start(env):
    proc = subprocess.Popen(
        [BINARY],
        cwd=env["DOGO_DEFAULT_WORKSPACE"],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    port = None
    deadline = time.time() + 8
    while time.time() < deadline:
        line = proc.stdout.readline()
        if "http://127.0.0.1:" in line:
            port = int(line.rsplit(":", 1)[1])
            break
        if proc.poll() is not None:
            break
    return proc, port


def request(port, path, token):
    req = Request(
        f"http://127.0.0.1:{port}{path}",
        headers={"Authorization": "Bearer " + token},
    )
    try:
        with urlopen(req, timeout=5) as response:
            return response.status, json.loads(response.read())
    except HTTPError as error:
        body = error.read()
        try:
            body = json.loads(body)
        except json.JSONDecodeError:
            body = {"error": body.decode()}
        return error.code, body


def stop(proc):
    proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)


with tempfile.TemporaryDirectory(prefix="dogo-plugins-") as folder:
    root = Path(folder)
    token = "plugin-test-" + "p" * 40
    base = dict(
        os.environ,
        LLM_API_KEY="model-secret",
        LLM_MODEL="model",
        LLM_API_URL="http://127.0.0.1:9/v1/responses",
        DOGO_API_PORT="0",
        DOGO_WEB_ADMIN_TOKEN=token,
        DOGO_DB_PATH=str(root / "plugins.sqlite3"),
        DOGO_DEFAULT_WORKSPACE=str(root / "workspace"),
        DOGO_FEATURES="minimal",
        NO_PROXY="127.0.0.1",
    )
    Path(base["DOGO_DEFAULT_WORKSPACE"]).mkdir()

    env = dict(base)
    env.pop("DOGO_PLUGINS", None)
    proc, port = start(env)
    try:
        assert port, proc.stderr.read()
        status, caps = request(port, "/api/capabilities", token)
        assert status == 200, caps
        assert caps.get("plugins") == []
        assert request(port, "/api/plugins/probe", token)[0] == 404
    finally:
        stop(proc)

    # 普通构建与发布包都不能用环境变量挂载测试路由。
    rejected = ["missing"]
    if "--probe" in sys.argv[2:]:
        env = dict(base, DOGO_PLUGINS="probe")
        proc, port = start(env)
        try:
            assert port, proc.stderr.read()
            status, caps = request(port, "/api/capabilities", token)
            assert status == 200, caps
            assert caps.get("plugins") == ["probe"]
            status, body = request(port, "/api/plugins/probe", token)
            assert status == 200, body
            assert body["started"] is True
            time.sleep(0.2)
            status, later = request(port, "/api/plugins/probe", token)
            assert later["ticks"] > body["ticks"]
        finally:
            stop(proc)

        print("PASS test-only probe lifecycle")
    else:
        rejected.append("probe")
    for plugin in rejected:
        db = root / f"rejected-{plugin}.sqlite3"
        env = dict(base, DOGO_PLUGINS=plugin, DOGO_DB_PATH=str(db))
        proc, port = start(env)
        if port or proc.poll() is None:
            stop(proc)
            raise AssertionError(f"未构建插件 {plugin} 应当拒绝启动")
        assert f"未构建的插件 {plugin}" in proc.stderr.read()
        assert not db.exists(), "插件装配失败前不应创建数据库"
    print("PASS empty registry and unavailable plugin rejection before database creation")
