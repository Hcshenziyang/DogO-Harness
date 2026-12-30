"""回环模型验证即时记录、连续提交、分类/期限及失效记忆不阻断交付。"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import json
import sys
import tempfile
import threading
import time

from minimal_acceptance import Model, backend, control, coordinator_data, say, turn


def create(category, topic, text, ttl, task=False):
    return dict(op="create",kind=category,topic=topic,content=text,ttl_seconds=ttl,task_only=task)


class Scenario:
    def __init__(self):
        self.errors = []
        self.executions = 0
        self.old_id = None
        self.attempts = 0
        self.reviews = 0

    def respond(self, body):
        prompt = body["instructions"]
        if "DOGO_SUPERVISOR_REFLECTION" in prompt:
            self.reviews += 1
            return say('{"changes":[]}')
        if "DOGO_TASK_COORDINATOR" not in prompt:
            self.executions += 1
            assert "临时私记" not in json.dumps(body,ensure_ascii=False)
            return say("checked")
        data = coordinator_data(body)
        goal, phase = data["task_context"]["goal"], data["phase"]
        rows = data["knowledge"]
        assert "人工建议样本" not in json.dumps(body,ensure_ascii=False)
        if goal == "prepare batch":
            if phase == "start":
                assert not rows and not self.executions
                memory = control("manage_knowledge",changes=[
                    create("对账·限时约定","统计基准","依结算日核对明细",7200),
                    create("临时私记","当前任务约束","只看已交付结果",0,True)])
                return memory + control("execute_agent", message="inspect sample")
            assert phase == "delivery" and data["result"] == "checked"
            assert len(rows) == 2, rows
            common = next(row for row in rows if row["kind"] == "对账·限时约定")
            self.old_id = common["id"]
            assert common["expires_at"] and common["version"] == 1
            return control("remember_and_reply",answer="A",changes=[
                dict(op="update",id=self.old_id,version=1,kind="批次规则",topic="统计基准",content="仅依据已完成的收货日",ttl_seconds=0),
                dict(op="propose",kind="builtin_tool",topic="人工建议样本",content="提供更清晰的回执")])
        if goal == "check batch":
            rule, = rows
            assert rule["id"] == self.old_id and rule["kind"] == "批次规则"
            assert rule["version"] == 2 and rule["expires_at"] is None and rule["task_only"] is False
            if phase == "start":
                return control("execute_agent",message="verify settled receipts",learning="skip",
                               applied_knowledge=[self.old_id],knowledge_reason="核对收货日")
            return say("B")
        if goal == "invalid memory":
            self.attempts += 1
            return control("remember_and_reply", answer="valid response",learning="skip",
                           changes=[create("harness_core","invalid","do not save",1)])
        if goal == "review explicitly":
            return control("remember_and_reply", answer="C",learning="review",
                           changes=[create("例外","边界","条件未明时核实来源",3600)])
        raise AssertionError(goal)


def suite(binary, root, server):
    s = server.scenario = Scenario()
    with backend(binary,root,server.server_port,"minimal",concurrency=1,supervisor=True) as (_, send):
        pid = send("projects","POST",dict(name="连续",workspace_root=str(root/"project")))["id"]
        def chat():
            return "conversations/" + str(send("conversations","POST",dict(project_id=pid))["id"])
        a,b,c,d = (chat() for _ in range(4))
        def ask(path,goal):
            return turn(send,path,goal,permission_mode="read_only")
        def details(path):
            rid = send(path + "/runs")["runs"][0]["id"]
            return send(f"{path}/runs/{rid}/learning")
        assert ask(a,"prepare batch") == "A"
        assert ask(b,"check batch") == "B"
        assert s.executions == 2 and s.reviews == 0
        saved = details(a)
        assert saved["memory_publish"] == "published" and len(saved["proposals"]) == 1
        assert [item["memory_write_count"] for item in saved["decisions"]] == [2,2], saved
        assert all(item["origin"] == "foreground" for item in saved["changes"])
        assert any(item["task_only"] is True for item in saved["changes"])
        picked = details(b)
        assert picked["sources"][0]["version"] == 2 and picked["sources"][0]["source_run"] == 1
        assert not picked["proposals"]
        assert ask(c,"invalid memory") == "valid response"
        assert s.attempts == 2 and s.executions == 2
        rejected = details(c)
        assert any(row["memory_write_rejected"] is True for row in rejected["decisions"])
        assert not rejected["changes"] and not rejected["proposals"]
        assert ask(d,"review explicitly") == "C"
        assert details(d)["memory_publish"] == "published"
        end=time.monotonic()+10
        while not s.reviews and time.monotonic() < end:
            time.sleep(.03)
        assert s.reviews == 1 and not s.errors, s.errors
        assert not any(step["name"]=="supervisor_reflection" for step in send(a+"/runs")["runs"][0]["steps"])
    print("PASS 同轮预览、跨任务即时采纳、限时与任务隔离、无效记忆保留答复、显式追加复盘")


if __name__=="__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-immediate-") as tmp:
        root = Path(tmp).resolve()
        (root / "project").mkdir()
        with ThreadingHTTPServer(("127.0.0.1",0),Model) as server:
            threading.Thread(target=server.serve_forever,daemon=True).start()
            try:
                suite(Path(sys.argv[1]).resolve(), root, server)
            finally:
                server.shutdown()
