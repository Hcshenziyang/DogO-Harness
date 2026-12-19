"""Restart an isolated backend during a fixed-agent workflow and resume its saved work.

Usage: python3 apps/server/tests/restart_flow.py target/debug/dogoharness [--checked]
"""
import argparse
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import threading
import time
from contextlib import contextmanager
from http.server import ThreadingHTTPServer

from parallel_flow import Model, say


class Fixture:
    def __init__(self):
        self.calls = []
        self.errors = []
        self.entered = threading.Event()
        self.release = threading.Event()

    def respond(self, body):
        model = body["model"]
        self.calls.append(model)
        if model == "last" and not self.release.is_set():
            self.entered.set()
            self.release.wait(20)
        return say(model + "-result")


@contextmanager
def open_backend(binary, directory, port):
    env = dict(HOME=str(directory), PATH=os.defpath, NO_PROXY="127.0.0.1",
               LLM_API_URL=f"http://127.0.0.1:{port}/v1/responses", LLM_API_KEY="fixture",
               LLM_MODEL="lead", LLM_MODELS="first,middle,last",
               DOGO_DEFAULT_WORKSPACE=str(directory/"ordinary"),
               DOGO_DB_PATH=str(directory/"state.db"), DOGO_DOCUMENTS_DIR=str(directory/"notes"),
               DOGO_FEATURES="full")
    with subprocess.Popen([binary, "--stdio"], env=env, cwd=directory, text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        def send(path, method="GET", body=None):
            print(json.dumps(dict(path=path, method=method, body=body or {})), file=proc.stdin, flush=True)
            assert select.select([proc.stdout], [], [], 10)[0], path
            reply = json.loads(proc.stdout.readline())
            assert "error" not in reply, (path, reply)
            return reply

        try:
            yield proc, send
        finally:
            proc.stdin.close()


def restart(binary, root, server, checked):
    fixture = server.scenario
    work = root/"project"
    work.mkdir()
    with open_backend(binary, root, server.server_port) as (proc, send):
        policy = send("agents/1/tools")
        send("agents/1/tools", "PUT", dict(policy, delegate_task=True, read_file=True))
        members = [send("agents", "POST", dict(name=name, model=name))["id"]
                   for name in ("first", "middle", "last")]
        stages = [dict(agent_id=m, task=f"inspect {m}", read_only=True) for m in members]
        if checked:
            (work/"report.md").write_text("# Generated\nPASS")
            validators = [
                dict(kind="markdown_heading"),
                dict(kind="text_length", unit="characters", skip_first_line=True,
                     filter="[A-Z]", min=2, max=5, handoff_min=3),
            ]
            stages[0].update(read_only=False, check=dict(path="report.md", validators=validators,
                                                       max_revisions=1, review_revisions=0))
            for agent_id in (1, *members):
                url = f"agents/{agent_id}/tools"
                send(url, "PUT", dict(send(url), read_file=True, write_file=True))
        prefs = dict(teammates=members, workflow=stages, history_mode="current")
        send("agents/1", "PUT", dict(send("agents/1"), memory="retained", preferences=prefs))
        project = send("projects", "POST", dict(name="isolated", workspace_root=str(work)))["id"]
        chat = send("conversations", "POST", dict(agent_id=1, project_id=project))["id"]
        path = f"conversations/{chat}"
        send(path, "PATCH", dict(title="before restart"))
        send(path+"/messages", "POST", dict(message="first turn"))
        job = send("tasks", "POST", dict(chat=chat, agent_id=1, message="later",
                                         start=int(time.time()) + 86400, repeat=600))["id"]
        run = send(path+"/turns", "POST", dict(message="two receipts", workflow=True))["run_id"]
        assert fixture.entered.wait(8), (fixture.calls, fixture.errors, send(path+"/runs"))
        proc.kill()  # interrupt the test backend in the middle of a model call
        proc.wait()
        fixture.release.set()
    with open_backend(binary, root, server.server_port) as (_, send):
        agent = send("agents/1")
        assert agent["memory"] == "retained"
        assert agent["preferences"]["workflow"] == stages
        assert not agent["preferences"]["allow_temporary"]
        assert send("agents/1/tools")["delegate_task"]
        assert send("monitor?section=schedules")["rows"][0]["id"] == job
        failed = send("monitor?section=failed")["rows"]
        assert failed[0]["chat"]["title"] == "before restart" and failed[0]["status"] == "interrupted"
        assert failed[0]["chat"]["project_id"] == project
        route = path+f"/runs/{run}"
        assert [n["status"] for n in send(route+"/graph")["nodes"]] == ["completed", "completed", "interrupted"]
        def resume():
            send(route+"/resume", "POST")
            for _ in range(300):
                if not send(path+"/progress")["turns"]:
                    break
                time.sleep(.025)
            return next(r for r in send(path+"/runs")["runs"] if r["id"] == run)

        # Changed inputs invalidate completed nodes before any new request can run.
        before = list(fixture.calls)
        marker = work / "external.txt"
        marker.write_text("edited outside")
        changed = resume()
        assert changed["status"]=="failed" and "基线" in changed["error"] and fixture.calls==before, changed
        marker.unlink()
        worker = "agents/"+str(members[0])
        instructions = send(worker)["instructions"]
        send(worker,"PUT",dict(send(worker),instructions="changed after restart"))
        changed = resume()
        assert changed["status"]=="failed" and "助手设置" in changed["error"] and fixture.calls==before, changed
        send(worker,"PUT",dict(send(worker),instructions=instructions))
        print("PASS changed workspace or worker instructions prevent reuse")
        current = resume()
        assert current["status"] == "succeeded", (current.get("error"), fixture.errors, fixture.calls)
        assert fixture.calls == ["lead", "first", "middle", "last", "last", "lead"], fixture.calls
        assert [n["attempt"] for n in send(route+"/graph")["nodes"]] == [1, 1, 2]
        assert [m["content"] for m in send(path+"/messages")["messages"]] == [
            "first turn", "lead-result", "two receipts", "lead-result"]
        if checked:
            checks = [step for step in current["steps"] if step["name"] == "check_output"]
            assert len(checks) == 1 and checks[0]["status"] == "completed", checks
            print("PASS delivery checks survive restart and completed work is validated only once")
        print("PASS restart preserves workflow, memory, project, schedule, history and two completed nodes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--checked", action="store_true", help="Validate Markdown heading and text length on the first step")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="dogo-restart-") as temp, ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        server.scenario = Fixture()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            restart(args.binary.resolve(), Path(temp).resolve(), server, args.checked)
        finally:
            server.scenario.release.set()
            server.shutdown()
