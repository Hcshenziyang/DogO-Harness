#!/usr/bin/python3
"""以体验配置启动 DogO 会话和协作室，保持已安装版本及其数据不变。"""
import fcntl
import http.client
import json
import os
from pathlib import Path
import subprocess
import tempfile


def local_models(port):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        connection.request("GET", "/v1/models")
        response = connection.getresponse()
        if response.status != 200:
            return []
        rows = json.load(response)["data"]
        return list(dict.fromkeys(row["id"] for row in rows if isinstance(row.get("id"), str)
                                  and row["id"] and not any(c in row["id"] for c in ",\n\r\0")))
    except (OSError, http.client.HTTPException, ValueError, KeyError, TypeError, AttributeError):
        return []
    finally:
        connection.close()


def build_if_needed(source, output):
    app = output / "Contents/MacOS/DogO"
    stamp = app.stat().st_mtime_ns if app.is_file() else 0
    sources = ("plugins/collaboration", "apps/desktop/Sources", "apps/server/src", "crates")
    files = ("Cargo.toml", "Cargo.lock", "apps/server/Cargo.toml", "apps/desktop/build.sh", "apps/desktop/Info.plist")
    if not stamp or any((source / name).stat().st_mtime_ns > stamp for name in files) or any(
        f.stat().st_mtime_ns > stamp for directory in sources for f in (source / directory).rglob("*")
        if f.suffix in (".rs", ".swift", ".toml", ".svg", ".js")
    ):
        path = f"/opt/homebrew/bin:/usr/local/bin:{Path.home()}/.cargo/bin:{os.defpath}"
        subprocess.run(["zsh", "apps/desktop/build.sh"], cwd=source,
                       env=dict(os.environ, DOGO_BUILD="room", PATH=path), check=True)
    subprocess.run(["codesign", "--verify", "--deep", "--strict", output], check=True)


def main():
    os.umask(0o077)
    source = Path(__file__).resolve().parent
    output = source / "target/room-build"
    data = Path.home() / "Library/Application Support/DogO-Collaboration"
    data.mkdir(parents=True, exist_ok=True)
    lock = (data / "preview.lock").open("a")
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        print("协作室已在运行。")
        return
    build_if_needed(source, output)
    try:
        port = int(os.environ.get("DOGO_OMLX_PORT", "8000"))
        if not 1 <= port <= 65535:
            raise ValueError
    except ValueError:
        raise SystemExit("请将 DOGO_OMLX_PORT 设为有效端口。")
    models = local_models(port)
    preferred = os.environ.get("DOGO_OMLX_MODEL")
    if preferred in models:
        models.insert(0, models.pop(models.index(preferred)))
    if not models:
        print("本机 oMLX 没有返回模型。可以先查看历史，启动模型服务后重新打开体验版。")
    # 正式版的连接、会话、密钥和运行队列均不参与独立体验。
    env = {k: v for k, v in os.environ.items() if not k.startswith(("DOGO_", "LLM_"))}
    env.update(DOGO_ROOM_PREVIEW="1", DOGO_FEATURES="minimal", DOGO_FEATURE_COLLABORATION="1",
               DOGO_DATA_DIR=str(data), DOGO_DB_PATH=str(data / "dogoharness.sqlite3"),
               DOGO_DEFAULT_WORKSPACE=str(data / "workspace"), DOGO_CHATGPT_DIR=str(data / "auth"),
               DOGO_OMLX_PORT=str(port), DOGO_OMLX_MODEL=next(iter(models), ""),
               DOGO_OMLX_MODELS=",".join(models[1:]), DOGO_MAX_MODEL_CONCURRENCY="1",
               DOGO_MODEL_CAPABILITIES=str(source / "model-capabilities.json"))
    with tempfile.TemporaryDirectory(prefix="dogo-collaboration-") as temp:
        app = Path(temp) / "DogO 协作室.app"
        subprocess.run(["ditto", output, app], check=True)
        subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
        print("请在 DogO 会话右上角进入「协作室」。关闭窗口后会清理临时应用。体验数据保存在", data, flush=True)
        subprocess.run([app / "Contents/MacOS/DogO"], cwd=data, env=env, check=True)


if __name__ == "__main__":
    main()
