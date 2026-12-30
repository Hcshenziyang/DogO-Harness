"""调度策略实验仅在临时数据目录运行。分离真实任务、空闲复盘与两个合成策略分支。"""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time

from minimal_acceptance import Model, TaskScenario, backend, call, say, turn


def reply(**value):
    return say(json.dumps(value))


class Experiment(TaskScenario):
    def __init__(self):
        super().__init__({"ordinary": "direct"})
        self.observations = {"baseline": [], "candidate": []}
        self.reviews = 0
        self.hold = threading.Event()
        self.release = threading.Event()

    def respond_run(self, body):
        prompt = body["instructions"]
        item = body["input"][-1]
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            assert not body.get("tools") and len(body["input"]) == 1
            wake = json.loads(item["content"])
            if wake["resources"]["model"] != "fixture":
                self.decision_data(body)
                assert "experiment-b" not in prompt
                return reply(action="continue", reason="observe")
            # 实验使用合成任务，不能读取实际用户目标。
            assert "private-" not in json.dumps(body)
            if "experiment-incomplete" in prompt:
                return dict(status="incomplete", output=reply(action="accept", reason="private-ignored"),
                            usage=dict(total_tokens=9117))
            if "experiment-delay" in prompt or "experiment-edit" in prompt:
                self.hold.set()
                self.release.wait(timeout=10)
                return reply(action="continue", reason="interrupted")
            candidate = "experiment-b" in prompt
            if not self.observations["baseline"]:
                # 第一次请求发出前，归档和同名进度文件均已创建。
                [initial] = self.lab.glob("*.json")
                seed = json.loads(initial.read_text())
                assert seed["complete"] is False and seed["run"] and seed["baseline_version"]
                assert seed["baseline"]["requests"] == seed["candidate"]["requests"] == 0
                assert "已返回" in seed["metering"]
            if candidate and len(self.observations["candidate"]) == 2:
                # 退回动作已计量，但模拟回读的结果仍未返回。
                [current] = self.lab.glob("*.json")
                data = json.loads(current.read_text())
                arm = data["candidate"]
                assert not data["complete"] and arm["requests"] == 2 and arm["rework"] == 1
                assert arm["cases"][-1] == {"case": "missing_evidence", "actions": ["redirect"], "passed": None}
            self.observations["candidate" if candidate else "baseline"].append(wake)
            if wake["cause"] == "executor_report":
                if not candidate:
                    # 实验时即使模型强行输出工具调用也不会得到执行。
                    return [call("write_file", "not-allowed", path="unexpected", content="unsafe")]
                return reply(action="pause", reason="wait for user")
            if wake["verification"]["status"] == "unverified":
                if not candidate:
                    # 动作名正确但引用的交接材料不存在，不能触发下一步模拟，更不能通过。
                    return reply(action="redirect", reason="evidence", message="retry", materials=[9000])
                return reply(action="redirect", reason="missing evidence", message="read it back")
            return reply(action="accept", reason="deliver")
        if "DOGO_SUPERVISOR_REFLECTION" in prompt:
            self.reviews += 1
            if getattr(self, "incomplete", False):
                return dict(status="failed", output=reply(candidate="private-ignored"),
                            usage=dict(total_tokens=9116))
            snapshot = json.loads(item["content"])
            assert not body.get("tools")
            assert snapshot["obstacles"]["failed"] == 2, snapshot
            assert len(snapshot["experience"]) >= 2, snapshot
            assert all(len(x["groups_key"]) == 24 for x in snapshot["experience"]), snapshot
            return reply(candidate=None, gap={"kind": "skill", "suggestion": "standardize validation"})
        if item.get("type") == "function_call_output":
            if item["call_id"] == "first":
                return [call("read_file", "second", path="private-absent-two")]
            return say("private-result")
        assert item["content"].startswith("private-"), item
        return [call("read_file", "first", path="private-absent-one")]


def check(binary, root, server):
    scenario = server.scenario
    project = root / "project"
    project.mkdir()
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True) as (_, send):
        agent = send("agents")["default_agent_id"]
        tools = f"agents/{agent}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True, write_file=True))
        pid = send("projects", "POST", dict(name="project", workspace_root=str(project)))["id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        folder = root / "supervisor"
        policy = (folder / "POLICY.md").read_bytes()
        lab = folder / "experiments"
        lab.mkdir(exist_ok=True)
        scenario.lab = lab
        request = lab / "NEXT.md"
        request.write_text("experiment-b")
        assert turn(send, chat, "ordinary") == "direct"
        assert scenario.phases == ["start"] and not scenario.errors
        assert request.is_file() and not scenario.reviews
        assert turn(send, chat, "private-task") == "private-result", scenario.errors
        assert scenario.phases == ["start", "start", "delivery"]
        end = time.monotonic() + 10
        while time.monotonic() < end and not scenario.errors:
            if any(json.loads(p.read_text())["complete"] for p in lab.glob("*.json")):
                break
            time.sleep(.025)
        assert not scenario.errors, scenario.errors
        [report] = lab.glob("*.json")
        assert not request.exists() and report.with_suffix(".md").read_text() == "experiment-b"
        assert "private-" not in report.read_text()
        result = json.loads(report.read_text())
        a, b = result["baseline"], result["candidate"]
        assert result["complete"] and a["passed"] == 1 and b["passed"] == 3, result
        assert a["requests"] == 3 and b["requests"] == 4 and b["rework"] == 1, result
        assert a["cases"][1]["actions"] == [None] and not a["cases"][1]["passed"]
        assert a["cases"][2]["actions"] == [None] and not a["cases"][2]["passed"]
        assert a["tokens"] > 0 and b["estimated"] and a["usd"] is None
        assert scenario.observations["baseline"] == [
            scenario.observations["candidate"][i] for i in (0, 1, 3)]
        assert not (project / "unexpected").exists() and not (project / "supervisor").exists()
        [gap] = (folder / "candidates").glob("*.md")
        assert "Skill 建议" in gap.read_text() and "standardize validation" in gap.read_text()
        assert (folder / "POLICY.md").read_bytes() == policy
        with sqlite3.connect(root / "state.db") as db:
            assert db.execute("SELECT count(*) FROM run_steps WHERE kind='tool'").fetchone() == (2,)
            assert db.execute("""SELECT count(*) FROM model_usage m JOIN run_steps s ON s.id=m.step_id
                                 WHERE s.name='supervisor_experiment'""").fetchone() == (7,)
            assert "experiment-b" not in str(db.execute("SELECT * FROM supervisor_states").fetchall())
        # 新任务抢占慢速实验，已经领取的文件保留归档，避免下一轮再次触发收费。
        request.write_text("experiment-delay")
        assert turn(send, chat, "private-second") == "private-result"
        assert scenario.hold.wait(10), scenario.errors
        try:
            [partial] = [p for p in lab.glob("*.json") if p != report]
            saved = partial.read_bytes()
            progress = json.loads(saved)
            assert progress["complete"] is False and progress["run"] != result["run"]
            assert progress["baseline"]["requests"] == 1 and progress["candidate"]["requests"] == 0
            assert progress["baseline"]["passed"] == 1 and progress["baseline"]["tokens"] > 0
            assert partial.with_suffix(".md").read_text() == "experiment-delay"
            assert turn(send, chat, "ordinary") == "direct"
            assert not request.exists()
            assert len(list(lab.glob("*.json"))) == 2 and len(list(lab.glob("*.md"))) == 2
            assert partial.read_bytes() == saved
            with sqlite3.connect(root / "state.db") as db:
                assert db.execute("""SELECT status FROM run_steps WHERE name='supervisor_experiment'
                                     ORDER BY id DESC LIMIT 1""").fetchone() == ("interrupted",)
                [meter] = db.execute("""SELECT meter FROM model_usage m JOIN run_steps s ON s.id=m.step_id
                                        WHERE s.run_id=? AND name='supervisor_experiment'""",
                                     (progress["run"],)).fetchall()
                assert json.loads(meter[0])["tokens"] == progress["baseline"]["tokens"]
        finally:
            scenario.release.set()
        assert not scenario.errors, scenario.errors
    # 使用同一份临时库重启，已领取但被打断的实验不得在新的空闲复盘中自行恢复。
    with backend(binary, root, server.server_port, "minimal", concurrency=1, supervisor=True) as (_, send):
        assert turn(send, chat, "private-third") == "private-result"
        end = time.monotonic() + 10
        while time.monotonic() < end and not scenario.errors:
            with sqlite3.connect(root / "state.db") as db:
                if db.execute("""SELECT count(*) FROM run_steps WHERE name='supervisor_reflection'
                                 AND status='completed'""").fetchone() == (3,):
                    break
            time.sleep(.025)
        assert scenario.reviews == 3 and not scenario.errors, scenario.errors
        with sqlite3.connect(root / "state.db") as db:
            assert db.execute("SELECT count(*) FROM run_steps WHERE name='supervisor_experiment'").fetchone() == (9,)
        assert len(list(lab.glob("*.json"))) == 2 and not request.exists()
        assert partial.read_bytes() == saved

        # 候选请求尚在途中时用户编辑了报告。保留用户原件并停止本次实验。
        scenario.hold.clear()
        scenario.release.clear()
        request.write_text("experiment-edit")
        assert turn(send, chat, "private-fourth") == "private-result"
        assert scenario.hold.wait(10), scenario.errors
        try:
            [edited] = [p for p in lab.glob("*.json") if p not in (report, partial)]
            run = json.loads(edited.read_text())["run"]
            edited.write_text("user text")
        finally:
            scenario.release.set()
        end = time.monotonic() + 10
        while time.monotonic() < end and not scenario.errors:
            with sqlite3.connect(root / "state.db") as db:
                steps = db.execute("""SELECT status FROM run_steps WHERE name='supervisor_experiment'
                                      AND run_id=? ORDER BY id""", (run,)).fetchall()
                if steps == [("completed",), ("failed",)]:
                    break
            time.sleep(.025)
        assert not scenario.errors and steps == [("completed",), ("failed",)], (scenario.errors, steps)
        assert edited.read_text() == "user text" and partial.read_bytes() == saved

        # 未完成的回复也会消耗额度。复盘不采纳正文，实验仅更新用量，不执行候选动作。
        scenario.incomplete = True
        request.write_text("experiment-incomplete")
        assert turn(send, chat, "private-fifth") == "private-result"
        last = send(chat + "/runs")["runs"][-1]["id"]
        end = time.monotonic() + 10
        while time.monotonic() < end and not scenario.errors:
            with sqlite3.connect(root / "state.db") as db:
                failed = db.execute("""SELECT name,status,json_extract(m.meter,'$.tokens')
                      FROM run_steps s LEFT JOIN model_usage m ON s.id=m.step_id
                      WHERE run_id=? AND name IN ('supervisor_reflection','supervisor_experiment')
                      ORDER BY s.id""", (last,)).fetchall()
            if len(failed) == 3 and failed[-1][1] == "failed":
                break
            time.sleep(.025)
        assert not scenario.errors and len(failed) == 3, (scenario.errors, failed)
        assert failed[0] == ("supervisor_reflection", "failed", 9116), failed
        assert failed[1][1] == "completed" and failed[2] == ("supervisor_experiment", "failed", 9117), failed
        [incomplete] = [p for p in lab.glob("*.json") if p not in (report, partial, edited)]
        data = json.loads(incomplete.read_text())
        arm = data["candidate"]
        assert not data["complete"] and arm["requests"] == 1 and arm["tokens"] == 9117, arm
        assert arm["passed"] == 0 and not arm["cases"] and "private-ignored" not in str(data)
        assert (folder / "POLICY.md").read_bytes() == policy
        print("PASS incomplete reflection and experiment only account for reported usage")
    print("PASS 双策略隔离验收、逐请求计量、拒绝执行工具、能力缺口候选、抢占及重启后不重放、保留外部修改")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-experiments-") as temp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            server.scenario = Experiment()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                check(Path(sys.argv[1]).resolve(), Path(temp).resolve(), server)
            finally:
                server.scenario.release.set()
                server.shutdown()
