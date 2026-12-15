"""Upgrade an isolated, in-flight fixed-agent workflow from a real older binary.

Usage: python3 apps/server/tests/upgrade_flow.py /path/to/old/dogoharness target/debug/dogoharness [--checked]
Use --checked for an older build that already supported per-file checks.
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
               DOGO_DB_PATH=str(directory/"state.db"), DOGO_DOCUMENTS_DIR=str(directory/"notes"))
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


def upgrade(old, new, root, server, checked):
    fixture = server.scenario
    work = root/"project"
    work.mkdir()
    with open_backend(old, root, server.server_port) as (proc, send):
        policy = send("agents/1/tools")
        send("agents/1/tools", "PUT", dict(policy, delegate_task=True, read_file=True))
        members = [send("agents", "POST", dict(name=name, model=name))["id"]
                   for name in ("first", "middle", "last")]
        stages = [dict(agent_id=m, task=f"inspect {m}", read_only=True) for m in members]
        if checked:
            (work/"report.md").write_text("# Generated\n测试完成")
            stages[0].update(read_only=False, check=dict(path="report.md", heading=True, min_han=2,
                                                        max_han=5, draft_min_han=3, max_revisions=1))
            for agent_id in (1, *members):
                url = f"agents/{agent_id}/tools"
                send(url, "PUT", dict(send(url), read_file=True, write_file=True))
        prefs = dict(teammates=members, workflow=stages, history_mode="current", step_limit=18)
        send("agents/1", "PUT", dict(send("agents/1"), memory="retained", preferences=prefs))
        project = send("projects", "POST", dict(name="old", workspace_root=str(work)))["id"]
        chat = send("conversations", "POST", dict(agent_id=1, project_id=project))["id"]
        path = f"conversations/{chat}"
        send(path, "PATCH", dict(title="before upgrade"))
        send(path+"/messages", "POST", dict(message="first turn"))
        job = send("tasks", "POST", dict(chat=chat, agent_id=1, message="later",
                                         start=int(time.time()) + 86400, repeat=600))["id"]
        run = send(path+"/turns", "POST", dict(message="two receipts", workflow=True))["run_id"]
        assert fixture.entered.wait(8), (fixture.calls, fixture.errors, send(path+"/runs"))
        proc.kill()  # only this fixture's disposable old backend, in the middle of a model call
        proc.wait()
        fixture.release.set()
    with open_backend(new, root, server.server_port) as (_, send):
        agent = send("agents/1")
        assert agent["memory"] == "retained"
        restored = agent["preferences"]["workflow"]
        if checked:
            assert restored[1:] == stages[1:]
            check = restored[0]["check"]
            assert "min_han" not in check and check["path"] == "report.md"
            title, length = check["validators"]
            assert title["kind"] == "markdown_heading" and length["kind"] == "text_length"
            assert length["min"] == 2 and length["max"] == 5 and length["handoff_min"] == 3
            print("PASS legacy file check migrated with threshold, heading and handoff constraints")
        else:
            assert restored == stages
        assert not agent["preferences"]["allow_temporary"]
        assert send("agents/1/tools")["delegate_task"]
        assert send("monitor?section=schedules")["rows"][0]["id"] == job
        failed = send("monitor?section=failed")["rows"]
        assert failed[0]["chat"]["title"] == "before upgrade" and failed[0]["status"] == "interrupted"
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

        # A changed file or worker setting must never be mistaken for a harmless upgrade.
        before = list(fixture.calls)
        marker = work / "external.txt"
        marker.write_text("edited outside")
        changed = resume()
        assert changed["status"]=="failed" and "基线" in changed["error"] and fixture.calls==before, changed
        marker.unlink()
        worker = "agents/"+str(members[0])
        instructions = send(worker)["instructions"]
        send(worker,"PUT",dict(send(worker),instructions="changed after upgrade"))
        changed = resume()
        assert changed["status"]=="failed" and "助手设置" in changed["error"] and fixture.calls==before, changed
        send(worker,"PUT",dict(send(worker),instructions=instructions))
        print("PASS old receipts reject changed workspaces and changed worker instructions")
        current = resume()
        assert current["status"] == "succeeded", (current.get("error"), fixture.errors, fixture.calls)
        assert fixture.calls == ["lead", "first", "middle", "last", "last", "lead"], fixture.calls
        assert [n["attempt"] for n in send(route+"/graph")["nodes"]] == [1, 1, 2]
        assert [m["content"] for m in send(path+"/messages")["messages"]] == [
            "first turn", "lead-result", "two receipts", "lead-result"]
        print("PASS upgraded database, fixed workflow, memory, project, schedule, history and two reused receipts")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old", type=Path)
    parser.add_argument("new", type=Path)
    parser.add_argument("--checked", action="store_true", help="Include a legacy file check on the first step")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="dogo-upgrade-") as temp, ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        server.scenario = Fixture()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            upgrade(args.old.resolve(), args.new.resolve(), Path(temp).resolve(), server, args.checked)
        finally:
            server.scenario.release.set()
            server.shutdown()
