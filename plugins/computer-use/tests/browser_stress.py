"""在仓库根目录运行。两个独立 Edge 配置、离线 HTML、回环模型，真实桌面驱动。
需要辅助功能和录屏权限。命令行可选 --rounds、--edge、--binary 和 --artifacts。
"""
import argparse
import base64
import collections
import contextlib
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess as sp
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BASE = Path(__file__).resolve().parents[1]
EDGE_SIGN = 'anchor apple generic and identifier "com.microsoft.edgemac" and certificate leaf[subject.OU] = "UBF8T346G9"'


def require(ok, why):
    if not ok:
        raise RuntimeError(why)


def pid_for(binary, profile):
    rows = sp.check_output(["ps", "-ax", "-o", "pid=,command="], text=True)
    matches = [int(row.split()[0]) for row in rows.splitlines()
               if row.lstrip().split(" ", 1)[-1].lstrip().startswith(str(binary) + " ") and
               "--user-data-dir=" + str(profile) + " " in row]
    require(len(matches) <= 1, "Ambiguous isolated browser")
    return matches[0] if matches else None


@contextlib.contextmanager
def fresh_edge(app, root, slot):
    profile = root / ("profile-" + slot)
    exe = app / "Contents/MacOS/Microsoft Edge"
    url = (BASE / "tests/browser_fixture.html").as_uri() + "#" + slot
    sp.run(["open", "-g", "-n", str(app), "--args", "--user-data-dir=" + str(profile),
            "--no-first-run", "--no-default-browser-check", "--disable-background-networking",
            "--disable-extensions", "--disable-component-update", "--disable-sync", "--disable-background-mode",
            "--proxy-server=http://127.0.0.1:9", "--force-renderer-accessibility", "--window-size=760,550",
            "--window-position=" + ("60,90" if slot == "A" else "280,140"), "--new-window", url], check=True)
    for _ in range(30):
        pid = pid_for(exe, profile)
        if pid:
            break
        time.sleep(.15)
    require(pid, "No isolated browser process")
    try:
        yield pid
    finally:
        if pid_for(exe, profile) == pid:
            os.kill(pid, 15)
            for _ in range(30):
                if pid_for(exe, profile) != pid:
                    break
                time.sleep(.1)


def structured(raw, field):
    # Swift 会把结构化块放在正文前或后，单独解析每个完整块。
    for line in reversed(raw.split("\n")):
        if not line.lstrip().startswith("{"):
            continue
        try:
            detail = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(detail, dict) and isinstance(detail.get(field), list):
            return detail
    return None


def token(raw, label, detail):
    role = {"DogO Field": "AXTextField", "DogO Apply": "AXButton"}[label]
    if detail is not None:
        tokens = [e.get("element_token") for e in detail["elements"]
                  if e.get("role") == role and e.get("enabled") is not False
                  and label in (e.get("label"), e.get("description"), e.get("title"))]
        snapshot = detail.get("snapshot_id")
        if snapshot:
            tokens = [t for t in tokens if t and t.startswith(snapshot + ":")]
    else:
        # 窗口树过大时插件只保留 token、角色和标签。不要靠模糊匹配点击同名项。
        tokens = re.findall(r"^(s[0-9a-f]+:\d+) " + role + " " + re.escape(label) + "$", raw, re.M)
    if len(tokens) == 1 and re.fullmatch(r"s[0-9a-f]+:\d+", tokens[0] or ""):
        return tokens[0]
    return None


def observe(view, expected, label=None):
    # 仅重读原窗口。截断或拿不到唯一目标时缩小查询，绝不重放写入。
    request = view
    for attempt, delay in enumerate((0, .15, .35, .7, 1.0)):
        if delay:
            time.sleep(delay)
        raw, image = yield "get_window_state", request
        detail = structured(raw, "elements")
        if detail is not None:
            for key in ("pid", "window_id"):
                require(str(detail.get(key)) == str(view[key]), "Wrong target " + key)
        # Swift JSONSerialization 默认转义斜杠。
        raw = raw.replace(r"\/", "/")
        matches = set(re.findall(r"check/[AB]/[0-9]+/(?:-|QA-[AB]-[0-9]+|other)/(?:-|QA-[AB]-[0-9]+|other)(?![\w-])", raw))
        control = token(raw, label, detail) if label else None
        if matches == {expected} and (not label or control) and (not view["include_screenshot"] or image):
            if attempt:
                print("Settled after extra reads:", attempt, expected, flush=True)
            return control, image, raw
        if not matches or (label and not control) or "已截断" in raw:
            request = dict(view, query="DogO Field|DogO Apply|check/")
    focus = set(re.findall(r"focus/(field|button|body|other)", raw))
    page = set(re.findall(r"page/(on|off)", raw))
    raise RuntimeError(f"Unverified state: expected {expected}, observed {matches}, "
                       f"focus={focus}, page={page}, unique token={bool(control)}, screenshot={bool(image)}")


def ready_window(raw, slot, pid):
    detail = structured(raw, "windows")
    if not detail:
        return None
    rows = []
    for window in detail["windows"]:
        bounds = window.get("bounds") or {}
        wid = str(window.get("window_id"))
        if (window.get("pid") == pid and wid.isdecimal() and int(wid) > 0
                and (bounds.get("width") or 0) > 0 and (bounds.get("height") or 0) > 0
                and window.get("kind") not in ("window_sharing_indicator", "passive_popup")
                and re.search(r"\bDogO-WEB-" + slot + r"\b", window.get("title") or "")):
            rows.append(int(wid))
    return rows[0] if len(rows) == 1 else None


def steps(pids, options):
    targets = {}
    for slot, pid in pids.items():
        for _ in range(10):
            raw, _ = yield "list_windows", {"pid":pid}
            wid = ready_window(raw, slot, pid)
            if wid:
                break
            time.sleep(.35)
        require(wid, f"No unique nonempty window for {slot}")
        targets[slot] = dict(pid=pid, window_id=wid)
    for iteration in range(1, options.rounds + 1):
        for slot, window in targets.items():
            old = f"QA-{slot}-{iteration-1:03d}" if iteration > 1 else "-"
            new = f"QA-{slot}-{iteration:03d}"
            view = dict(window, tree_format="both", include_screenshot=False)
            field, _, _ = yield from observe(view, f"check/{slot}/{iteration-1}/{old}/{old}", "DogO Field")
            reply, _ = yield "set_value", dict(window, element_token=field, value=new)
            if options.verbose:
                print("set_value", slot, reply.splitlines()[0][:500], flush=True)
            button, _, typed = yield from observe(view, f"check/{slot}/{iteration-1}/{new}/{old}", "DogO Apply")
            if "input/" + new not in typed:
                print(f"NOTE {slot} #{iteration} DOM value confirmed, input event not confirmed", flush=True)
            reply, _ = yield "click", dict(window, element_token=button, delivery_mode="background")
            if options.verbose:
                print("click", slot, reply.splitlines()[0][:300], flush=True)
            capture = iteration in (1, options.rounds)
            _, image, _ = yield from observe(dict(view, include_screenshot=capture, max_image_dimension=1024),
                                             f"check/{slot}/{iteration}/{new}/{new}")
            if capture:
                require(image, "Missing requested screenshot")
                if options.artifacts:
                    prefix, data = image.split(",", 1)
                    ext = ".png" if "png" in prefix else ".jpg"
                    options.artifacts.mkdir(parents=True, exist_ok=True)
                    (options.artifacts / f"edge-{slot}-{iteration}{ext}").write_bytes(base64.b64decode(data))
            print(f"PASS {slot} #{iteration} confirmed", flush=True)


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def respond(self, body):
        host = self.server
        tools = {d["function"]["name"] for d in body.get("tools", [])}
        messages = body["messages"]
        if messages[-1]["content"] == "disabled":
            require("computer_call" not in tools and "base64," not in str(messages), "Disabled tool leaked")
            host.disabled += 1
            return {"content":"ok"}
        require("computer_call" in tools, "Missing driver")
        last = next((m["content"] for m in reversed(messages)
                     if m["role"] == "tool" and m.get("tool_call_id") == f"cua{host.n}"), "")
        require(not host.n or last, "Missing current tool receipt")
        image = None
        if isinstance(messages[-1]["content"], list):
            image = next((p["image_url"]["url"] for p in messages[-1]["content"] if p["type"] == "image_url"), None)
        if last.startswith('{"error"'):
            raise RuntimeError("Driver returned " + last[:250])
        try:
            name, args = host.plan.send((last, image) if host.n else None)
        except StopIteration:
            host.done = True
            return {"content":"verified"}
        host.calls[name] += 1
        host.n += 1
        return {"tool_calls":[dict(index=0,type="function",id=f"cua{host.n}",
            function=dict(name="computer_call",arguments=json.dumps(dict(name=name, arguments=args))))]}

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        try:
            delta = self.respond(body)
        except Exception as exc:
            import traceback
            traceback.print_exc()
            self.server.error = exc
            delta = {"content":"fixture halted"}
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(b"data: " + json.dumps({"choices":[{"delta":delta}]}).encode() + b"\n\ndata: [DONE]\n\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--verbose", action="store_true")
    parser.add_argument("--edge", type=Path, default=Path("/Applications/Microsoft Edge.app"))
    parser.add_argument("--binary", type=Path, default=Path("target/desktop-build/Contents/MacOS"))
    parser.add_argument("--artifacts", type=Path)
    options = parser.parse_args()
    require(options.rounds > 0, "Missing rounds")
    with tempfile.TemporaryDirectory(prefix="dogo-browser-") as tmp:
        root = Path(tmp).resolve()
        # 夹具逐次核对浏览器工具回执，隔离调度对话与空闲复盘的模型请求。
        (root / "supervisor").mkdir()
        (root / "supervisor/POLICY.md").write_text("---\nenabled: false\n---\nfixture\n")
        binary = options.binary.resolve()
        edge = root / "Microsoft Edge.app"
        sp.run(["ditto", "--noextattr", "--norsrc", options.edge, edge], check=True)
        sp.run(["codesign","--verify","--strict","--deep","-R="+EDGE_SIGN,edge], check=True)
        for tool in ("cua-driver", "cua-guard"):
            (root / tool).symlink_to(binary / tool)
        exe = root / "smoke"
        core = Path("apps/desktop/Sources/Core")
        sp.run(["swiftc","-D","DOGO_CUA","-module-cache-path","target/desktop-swift-cache",
                core/"Service.swift", core/"PipeTransport.swift",core/"Models.swift",*BASE.glob("*.swift"),
                BASE/"tests/Smoke.swift","-o",exe], check=True)
        with fresh_edge(edge,root,"A") as a, fresh_edge(edge,root,"B") as b:
            require(a != b, "Shared process")
            time.sleep(9)
            with ThreadingHTTPServer(("127.0.0.1",0),Model) as host:
                host.calls = collections.Counter()
                host.n = host.disabled = 0
                host.error = host.done = None
                host.plan = steps({"A":a,"B":b},options)
                threading.Thread(target=host.serve_forever,daemon=True).start()
                proc = sp.run([exe, root, binary/"dogoharness", str(host.server_port)],timeout=65)
                host.shutdown()
            print(host.calls)
            if host.error:
                raise host.error
            proc.check_returncode()
            require(host.done and host.disabled == 2, "Incomplete run")
            with sqlite3.connect(root / "smoke.db") as db:
                require(not db.execute("select 1 from messages where payload like '%base64,%'").fetchall(),
                        "Screenshot persisted")


if __name__ == "__main__":
    main()
