"""主线程预设、主动压缩、模型拒窗和并发名额释放，使用隔离的单槽后端和本地协议夹具。"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading

from minimal_acceptance import backend, call, coordinator_data, coordinator_reply, decision_data, say, turn, wait_for


FRAME = ("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0l"
         "EQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def unfinished(self, streamed, usage):
        response = dict(status="incomplete", incomplete_details=dict(reason="max_output_tokens"),
                        output=[call("write_file", "incomplete", path="must-not-exist", content="private-error-body")])
        if usage:
            response["usage"] = dict(input_tokens=8400, output_tokens=600, total_tokens=9000)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream" if streamed else "application/json")
        self.end_headers()
        if streamed:
            event = dict(type="response.incomplete", response=response)
            self.wfile.write(("data: " + json.dumps(event) + "\n\n").encode())
        else:
            self.wfile.write(json.dumps(response).encode())

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        scenario = self.server.scenario
        if "DOGO_TASK_COORDINATOR" in body["instructions"]:
            data = coordinator_data(body)
            assert body["model"] == "gpt-5-qa" and "controller_model" not in data
            scenario["dialogue"].append(data["phase"])
            assert FRAME not in json.dumps(body) and "private-receipt-" not in json.dumps(body)
            # 模型不可用本身应唤醒调度；回退后的无工具直答走简化路径。
            supervision = "simple" if scenario["case"] in ("route", "reject_route") else "supervised"
            response = coordinator_reply(data, supervision=supervision)
        elif "DOGO_SUPERVISOR_DECISION" in body["instructions"]:
            scenario["online"].append(body)
            wake = json.loads(body["input"][-1]["content"])
            cause = wake["cause"]
            if cause != "model_unavailable":
                decision_data(body, dict(goal="private-query", supplements=[], acceptance=None))
            else:
                assert set(wake) == {"cause", "resources"}, wake
                assert "Proceed" not in json.dumps(body)
            scenario["wakes"].append(wake)
            if scenario["case"] == "control-incomplete" and cause == "first_tools":
                return self.unfinished(True, True)
            decision = dict(action="continue", reason="fixture")
            if cause == "model_unavailable":
                decision["resources"] = dict(model="second" if scenario["case"] == "route" else "forbidden")
            elif cause == "finish":
                decision["action"] = "accept"
            elif cause in ("context_pressure", "context_overflow") or scenario["case"] == "proactive":
                decision["resources"] = dict(effort="high", compression=dict(mode="tools", target_tokens=1000))
            elif scenario["case"] in ("approval", "frame") and cause == "first_tools":
                decision["resources"] = dict(model="second")
            elif scenario["case"] == "queued-budget":
                if cause == "first_tools":
                    # 开场对话、主执行、在线判断各 10 tokens，再给三条分工共用一个请求的额度。
                    jobs = [dict(id=name, message=name, mode="read_only", batches=1) for name in "abc"]
                    decision.update(action="parallel", parallelism=3, jobs=jobs,
                                    resources=dict(targets=dict(tokens=40)))
                else:
                    decision["resources"] = dict(targets={})
            elif scenario["case"] == "bad_effort":
                decision["resources"] = dict(effort="bogus", compression=dict(mode="summary"))
            response = say(json.dumps(decision))
            if scenario["case"] == "refusal" and cause == "first_tools":
                action = json.dumps(dict(action="stop", reason="ignored"))
                response = say([dict(type="refusal", refusal=action)])
        elif "DOGO_TEMPORARY_EXECUTOR" in body["instructions"]:
            scenario["workers"].append(body)
            response = say(json.dumps(dict(progress="ok", evidence="one", next="done")))
        else:
            assert not body["instructions"].startswith("DOGO_TASK_"), body["instructions"]
            calls = scenario["executor"]
            calls.append(body)
            if scenario["case"] in ("json-incomplete", "stream-incomplete", "no-meter"):
                return self.unfinished(scenario["case"] == "stream-incomplete", scenario["case"] != "no-meter")
            if scenario["case"] in ("route", "reject_route"):
                if body["model"] == "gpt-5-qa":
                    self.send_response(429)
                    self.end_headers()
                    return
                response = say("done")
            elif scenario["case"] == "frame" and len(calls) == 1:
                response = [call("computer_read_window", "observe", window="fixture")]
            elif len(calls) == 1:
                response = [call("read_file", "private-identifier", path="private-data.txt")]
                if scenario["case"] == "pressure":
                    response.extend(call("read_file", f"more-{i}", path="private-data.txt") for i in range(5))
            elif scenario["case"] == "approval" and len(calls) == 2:
                response = [call("run_command", "requested", command="printf test")]
            elif scenario["case"] == "auto" and len(calls) == 2:
                response = [call("recall_history", "recall", record=3, offset=4000)]
            elif (scenario["case"] in ("rejected", "unrelated", "twice")
                  and (len(calls) == 2 or scenario["case"] == "twice")):
                self.send_response(400)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                code = "invalid_request" if scenario["case"] == "unrelated" else "context_length_exceeded"
                self.wfile.write(json.dumps({"error": dict(code=code, message="private-error-body")}).encode())
                return
            else:
                response = say("done")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        data = {"output": response}
        if scenario["case"] == "queued-budget":
            data["usage"] = dict(total_tokens=10)
        self.wfile.write(json.dumps(data).encode())


def check(binary, root, server):
    doc = root / "supervisor" / "POLICY.md"
    doc.parent.mkdir()
    doc.write_text("---\nenabled: true\nreflection: false\n---\nQA\n")
    project = root / "project"
    project.mkdir()
    env = dict(LLM_MODEL="gpt-5-qa", DOGO_REMOTE_CONTEXT_TOKENS="8192",
               DOGO_VISION_MODELS="gpt-5-qa,second")
    with backend(binary, root, server.server_port, sys.argv[2], concurrency=1,
                 supervisor=True, model_env=env) as (_, send):
        agent_path = "agents/" + str(send("agents")["default_agent_id"])
        profile = send(agent_path)
        prefs = profile["preferences"]
        assert set(prefs) == {"effort", "history_mode", "skill_mode", "skills"}
        for removed in [dict(history_turns=2), dict(summarize=True), dict(context_kib=32), dict(skill_mode="pinned")]:
            send(agent_path, "PUT", dict(profile, preferences=dict(prefs, **removed)), error=True)
        tools = agent_path + "/tools"
        send(tools, "PUT", dict(send(tools), read_file=True, run_command=True))
        pid = send("projects", "POST", dict(name="qa", workspace_root=str(project)))["id"]
        for case in ["json-incomplete", "stream-incomplete", "no-meter", "control-incomplete",
                     "approval", "route", "reject_route", "proactive", "pressure", "rejected",
                     "bad_effort", "unrelated", "twice", "queued-budget", "frame", "refusal", "auto"]:
            if case == "auto":
                doc.write_text("---\nenabled: false\n---\nQA\n")
            private = "private-receipt-" + "x" * 4600 + "middle-witness" + "z" * 6000
            (project / "private-data.txt").write_text(private)
            server.scenario = s = dict(dialogue=[], executor=[], online=[], wakes=[], workers=[], case=case)
            chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
            preset = dict(model="gpt-5-qa", effort="low")
            if case == "frame":
                # 仅模拟桌面协议。第一张截图还在暂存时调度决定换模型，也不能转交它。
                send(tools, "PUT", dict(send(tools), computer_use=True))
                run_id = send(chat + "/turns", "POST", dict(message="private-query", inference=preset,
                                                           permission_mode="workspace"))["run_id"]
                state = wait_for(send, chat, lambda p: p["turns"] and p["turns"][0].get("computer_step"))
                step = state["turns"][0]["computer_step"]
                window = f"{chat}/turns/{run_id}/window"
                assert send(window, "POST", dict(step=step, action="claim"))["name"] == "computer_read_window"
                send(window, "POST", dict(step=step, action="done", text="private-window", frame=FRAME))
                wait_for(send, chat, lambda p: not p["turns"])
                send(tools, "PUT", dict(send(tools), computer_use=False))
                assert send(chat + "/runs")["runs"][0]["status"] == "succeeded"
                assert s["dialogue"] == ["start", "delivery"], s["dialogue"]
                assert s["wakes"][0]["cause"] == "first_tools"
                models = [v["model"] for v in s["wakes"][0]["resources"]["choices"]]
                assert models == ["gpt-5-qa"], models
                assert [b["model"] for b in s["executor"]] == ["gpt-5-qa", "gpt-5-qa"]
                assert json.dumps(s["executor"][1]).count(FRAME) == 1
                assert FRAME not in json.dumps(s["online"])
                print("PASS pending frame stays with its execution model")
                continue
            if case == "approval":
                run_id = send(chat + "/turns", "POST", dict(message="private-query", inference=preset, permission_mode="manual"))["run_id"]
                progress = wait_for(send, chat, lambda p: p["turns"] and p["turns"][0].get("command"))
                active = progress["turns"][0]
                card = active["command"]
                assert active["running_model"] == card["model"] == "second"
                assert card["effective_mode"] == "manual" and card["origin"] == "main"
                send(f'{chat}/turns/{run_id}/commands/{card["id"]}', "POST", dict(allow=False))
                wait_for(send, chat, lambda p: not p["turns"])
                assert s["dialogue"] == ["start", "delivery"], s["dialogue"]
                assert send(agent_path)["preferences"] == prefs
                print("PASS approval card uses current execution model and user permissions")
                continue
            if case in ("json-incomplete", "stream-incomplete", "no-meter"):
                send(chat + "/turns", "POST", dict(message="private-query", inference=preset))
                wait_for(send, chat, lambda p: not p["turns"])
                run, = send(chat + "/runs")["runs"]
                assert run["status"] == "failed" and len(s["executor"]) == 1, run
                assert s["dialogue"] == ["start"], s["dialogue"]
                step, = [step for step in run["steps"] if step["kind"] == "model"]
                assert step["status"] == "failed" and "private-error-body" not in json.dumps(run)
                assert not (project / "must-not-exist").exists()
                if case == "no-meter":
                    assert step["usage"] is None
                else:
                    assert step["usage"] and step["usage"]["tokens"] == 9000, step
                    assert not step["usage"]["estimated"] and step["usage"]["output"] == 600
                assert not [step for step in run["steps"] if step["kind"] == "tool"]
                print("PASS", case)
                continue
            if case in ("unrelated", "twice", "reject_route"):
                send(chat + "/turns", "POST", dict(message="private-query", inference=preset))
                wait_for(send, chat, lambda p: not p["turns"])
            else:
                assert turn(send, chat, "private-query", inference=preset) == "done"
            run, = send(chat + "/runs")["runs"]
            assert "private-error-body" not in json.dumps(run)
            expected = [] if case == "auto" else ["start"]
            if case not in ("auto", "unrelated", "twice", "reject_route"):
                expected.append("delivery")
            assert s["dialogue"] == expected, (case, s["dialogue"])
            if case in ("route", "reject_route"):
                assert [w["cause"] for w in s["wakes"]] == ["model_unavailable"], s["wakes"]
                assert "private-query" not in json.dumps(s["online"])
                assert "task_context" not in s["wakes"][0]
                assert [b["model"] for b in s["online"]] == ["gpt-5-qa"]
                assert [b["model"] for b in s["executor"]] == ["gpt-5-qa"] * 3 + (["second"] if case == "route" else [])
                if case == "route":
                    assert run["task"]["resources"]["model"] == "second"
                    assert not run["task"]["resources"]["effort"]
                else:
                    assert run["status"] == "failed"
                print("PASS", case)
                continue
            assert sum(step["name"] == "read_file" for step in run["steps"]) == (6 if case == "pressure" else 1)
            calls = s["executor"]
            causes = [w["cause"] for w in s["wakes"]]
            assert calls[0]["reasoning"]["effort"] == "low"
            if case == "control-incomplete":
                decisions = [step for step in run["steps"] if step["name"] == "supervisor_decision"]
                assert [step["status"] for step in decisions] == ["failed", "completed"]
                assert decisions[0]["usage"]["tokens"] == 9000
                assert s["wakes"][-1]["resources"]["meter"]["tokens"] >= 9000
                assert not (project / "must-not-exist").exists()
                print("PASS incomplete control is metered and ignored")
                continue
            if case == "refusal":
                assert causes == ["first_tools", "finish"] and len(calls) == 2
                decisions = [step for step in run["steps"] if step["name"] == "supervisor_decision"]
                assert [step["status"] for step in decisions] == ["failed", "completed"]
                assert decisions[0]["usage"]["tokens"] > 0
                print("PASS refused control response is accounted for and ignored")
                continue
            if case == "queued-budget":
                assert causes == ["first_tools", "assignment_report", "finish"], causes
                report = s["wakes"][1]
                assert len(s["workers"]) == 1, len(s["workers"])
                assert report["report"]["blocked"] and report["report"]["progress"].count("=blocked") == 2
                assert report["resources"]["meter"]["tokens"] == 40
                assert report["resources"]["meter"]["requests"] == 4
                assert report["resources"]["available_slots"] == 1
                dialogue = [s for s in run["steps"] if s["name"] == "supervisor_dialogue"]
                assert [step["usage"]["tokens"] for step in dialogue] == [10, 10]
                assignments = [step for step in run["steps"] if step["name"] == "supervisor_assignment"]
                assert sum(step["status"] == "completed" for step in assignments) == 1
                for step in assignments:
                    assert step["status"] in ("not_executed", "completed")
                    assert bool(step["usage"]) == (step["status"] == "completed")
                print("PASS queued workers recheck targets before sending")
                continue
            if case == "auto":
                assert not causes and len(calls) == 3
                short = calls[1]["input"][-1]["output"]
                assert "middle-witness" not in short and "recall_history" in short and len(short) < 5000
                assert "middle-witness" in calls[2]["input"][-1]["output"]
                assert run["task"]["resources"]["auto_reads"] == 1
                print("PASS automatic tool compaction with supervisor disabled, exact recall")
                continue
            assert s["wakes"][0]["resources"]["growth_tokens"] > 1000, causes
            assert s["wakes"][0]["resources"]["auto_reads"] == (6 if case == "pressure" else 1)
            assert send(agent_path)["preferences"] == prefs
            if case in ("unrelated", "twice"):
                assert run["status"] == "failed" and len(calls) == (3 if case == "twice" else 2)
                assert causes.count("context_overflow") == int(case == "twice")
                continue
            expected = ["context_pressure"] if case == "pressure" else ["first_tools"]
            if case == "rejected":
                expected.append("context_overflow")
            assert causes == expected + ["finish"], causes
            assert len(calls) == (3 if case == "rejected" else 2)
            state = run["task"]["resources"]
            if case == "bad_effort":
                assert state["effort"] == "low" and state["compression"]["mode"] == "keep"
                assert 3000 < len(calls[-1]["input"][-1]["output"]) < 5000
                continue
            assert state["effort"] == calls[-1]["reasoning"]["effort"] == "high"
            assert state["compression"]["mode"] == "tools" and state["compactions"] == (2 if case == "rejected" else 1), state
            assert state["context_tokens"] < state["context_limit"]
            assert len(calls[-1]["input"][-1]["output"]) < 1024
            assert "private-identifier" in [m.get("call_id") for m in calls[-1]["input"]]
            assert not any(step["name"] == "context_fallback" for step in run["steps"])
            print("PASS", case, causes, state["context_tokens"])


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as scratch, ThreadingHTTPServer(("127.0.0.1", 0), Handler) as http:
        threading.Thread(target=http.serve_forever, daemon=True).start()
        try:
            check(Path(sys.argv[1]).resolve(), Path(scratch).resolve(), http)
        finally:
            http.shutdown()
