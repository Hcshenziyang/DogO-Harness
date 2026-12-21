"""真实 macOS Vision 和桌面管道；使用回环模型核对两种输入，不发往网络。"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import base64
import json
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import struct
import zlib

from optional_flow import backend
from parallel_flow import Model, call, say


def fixture():
    # 字符足够大，便于跨 macOS OCR 版本稳定识别。
    encoded = subprocess.check_output(["swift", "-e", """
import AppKit
let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 1000, pixelsHigh: 240,
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
    bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
NSColor.white.setFill()
NSRect(x:0,y:0,width:1000,height:240).fill()
("VISION 2026" as NSString).draw(at: NSPoint(x:60,y:50),
    withAttributes: [.font:NSFont.boldSystemFont(ofSize:110),.foregroundColor:NSColor.black])
print(bitmap.representation(using:.png,properties:[:])!.base64EncodedString())
"""], text=True).strip()
    # 添加有效 PNG 辅助块，覆盖原先 128 KiB 的消息上限。
    png = base64.b64decode(encoded)
    padding = b"tEXtComment\0" + b"a" * 150000
    chunk = struct.pack(">I", len(padding)-4) + padding + struct.pack(">I", zlib.crc32(padding))
    return base64.b64encode(png[:-12] + chunk + png[-12:]).decode()


class Scenario:
    def __init__(self, data):
        self.data = data
        self.errors = []
        self.stop = threading.Event()
        self.release = threading.Event()
        self.read = False
        self.native = False

    def respond(self, body):
        assert "dogo_images" not in json.dumps(body)
        last = body["input"][-1]
        tools = {t["name"] for t in body["tools"]}
        if last.get("content") == "wait for image":
            self.stop.set()
            self.release.wait(10)
            return say("obsolete")
        if body["model"] == "right" and isinstance(last.get("content"), list) and last["content"][0]["text"] == "look":
            assert last["content"][1]["image_url"] == "data:image/png;base64," + self.data
            return say("guided")
        if body["model"] == "right" and last.get("content") == "private":
            assert self.data not in json.dumps(body)
            return say("private")
        if body["model"] == "right":
            assert "ocr" not in tools
            parts = body["input"][0]["content"]
            assert parts[0]["type"] == "input_text"
            assert parts[1]["type"] == "input_image"
            assert parts[1]["image_url"] == "data:image/png;base64," + self.data
            self.native = True
            return say("image")
        assert self.data not in json.dumps(body)
        assert "ocr" in tools
        if last.get("call_id") == "wrong":
            assert "不在本次上下文" in last["output"]
            return [call("ocr", "read", image=1)]
        if last.get("call_id") == "read":
            assert "2026" in last["output"], last["output"]
            self.read = True
            return say("text")
        if last["content"].startswith("stop"):
            self.stop.set()
            self.release.wait(10)
            return say("late")
        assert "图片 1" in last["content"]
        return [call("ocr", "wrong", image=2)]


def check(binary, root, server):
    data = fixture()
    scenario = server.scenario = Scenario(data)
    config = dict(DOGO_VISION_MODELS="right")
    with backend(binary, root, server, {"vision"}, **config) as api:
        chat = "conversations/" + str(api("conversations", "POST")["id"])
        models = {m["id"]:m["image_mode"] for m in api("models")["models"]}
        assert models["lead"] == "ocr" and models["right"] == "native"
        for invalid in [["!"], ["AAAA"], [data] * 5]:
            api(chat + "/turns", "POST", dict(message="bad", images=invalid), reject=True)
        body = dict(request_id="same", images=[data], message="read")
        page = api(chat + "/messages", "POST", body)
        assert scenario.read and page["messages"][-1]["content"] == "text"
        timeline = api(chat + "/messages?timeline=true")["messages"][0]
        assert [step["name"] for step in timeline["timeline"]] == ["ocr", "ocr"], timeline
        assert "timeline" not in api(chat + "/messages")["messages"][0]
        assert api(chat + "/turns", "POST", body)["duplicate"]
        assert data not in json.dumps(page)
        key, = page["messages"][0]["images"]
        assert api(chat + "/images/" + key)["data"] == data
        other = "conversations/" + str(api("conversations", "POST")["id"])
        api(other + "/images/" + key, reject=True)
        run = api(other + "/turns", "POST", dict(message="stop", images=[data]))
        assert scenario.stop.wait(5)
        assert api(other + "/progress")["turns"][0]["images"] == [key]
        api(other + "/turns/" + str(run["run_id"]), "DELETE")
        scenario.release.set()
        for _ in range(100):
            if not api(other + "/progress")["turns"]:
                break
            time.sleep(.03)
        assert api(other + "/messages")["messages"][0]["images"] == [key]

    with backend(binary, root, server, set(), **config) as api:
        api(chat + "/turns", "POST", dict(message="no", images=[data]), reject=True)
        api(chat + "/messages", "POST", dict(message="private", inference={"model":"right"}, share_images_with="lead"))
        for path in (chat, other):
            scenario.native = False
            page = api(path + "/messages", "POST", dict(message="again", inference={"model":"right"}, share_images_with="right"))
            assert scenario.native and page["messages"][-1]["content"] == "image"
        last = api(chat + "/messages")["messages"][-2]
        branch = api(chat + "/fork", "POST", dict(position=last["question_position"], original="again", agent_id=1))
        assert api(f"conversations/{branch['id']}/images/{key}")["data"] == data
        assert "branch_group" not in branch
        grouped = api(chat + "/fork", "POST", dict(position=last["question_position"], original="again", agent_id=1, branch=True))
        assert grouped["branch_group"] == api(chat + "/messages")["conversation"]["branch_group"]
        scenario.stop.clear()
        scenario.release.clear()
        live = "conversations/" + str(api("conversations", "POST")["id"])
        run = api(live + "/turns", "POST", dict(message="wait for image", inference={"model":"right"}))
        assert scenario.stop.wait(5)
        assert api(live + "/progress")["turns"][0]["running_model"] == "right"
        steer = live + "/turns/" + str(run["run_id"]) + "/steer"
        action = dict(request_id="guidance", message="look", images=[data])
        assert not api(steer, "POST", action)["duplicate"]
        assert api(steer, "POST", action)["duplicate"]
        api(steer, "POST", dict(request_id="guidance", message="look"), reject=True)
        assert api(live + "/progress")["turns"][0]["steering"][0]["images"] == [key]
        scenario.release.set()
        for _ in range(150):
            if not api(live + "/progress")["turns"]:
                break
            time.sleep(.03)
        messages = api(live + "/messages")["messages"]
        assert messages[-1]["content"] == "guided" and messages[-2]["images"] == [key], messages
        api(chat, "DELETE")
        with sqlite3.connect(root / "test.sqlite") as db:
            assert not db.execute("SELECT 1 FROM conversation_images WHERE conversation_id=?", (int(chat.split("/")[-1]),)).fetchone()
            assert db.execute("SELECT body FROM conversation_images LIMIT 1").fetchone()[0] == base64.b64decode(data)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(str(Path(sys.argv[1]).resolve()), Path(folder).resolve(), server)
        finally:
            server.shutdown()
