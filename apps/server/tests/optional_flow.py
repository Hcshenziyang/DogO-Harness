"""隔离验证协作与交付的四种开关组合，以及从普通任务生成技能草稿。"""
from contextlib import contextmanager
from http.server import ThreadingHTTPServer
from pathlib import Path
import json
import os
import select
import subprocess
import sys
import tempfile
import threading

from parallel_flow import Model, call, say


class Fixture:
    def __init__(self):
        self.requests = []
        self.errors = []

    def respond(self, body):
        self.requests.append(body)
        last = body["input"][-1]
        if last.get("content") == "consult":
            return [call("delegate_task", "consult-left", agent_id=self.consultant, task="consult only")]
        if last.get("content") == "double":
            return [call("delegate_task", label, agent_id=self.consultant, task="read only")
                    for label in ("one", "two")]
        if last.get("content") == "consult only" and body["model"] == "left":
            return [call("write_file", "denied-write", path="forbidden.txt", content="forbidden")]
        if last.get("call_id") == "denied-write":
            assert "error" in json.loads(last["output"]), last
        if last.get("call_id") == "consult-left":
            assert "left-PRIVATE_RESULT" in last["output"], last
        if last.get("content") == "$plain USER_PRIVATE":
            return [call("read_file", "read-private", path="PRIVATE_PATH.txt")]
        if last.get("call_id") == "read-private":
            assert "FILE_PRIVATE" in last["output"], last
        return say(body["model"] + "-PRIVATE_RESULT")


@contextmanager
def backend(binary, root, server, enabled, **settings):
    env = dict(PATH=os.defpath, HOME=str(root), NO_PROXY="127.0.0.1",
               DOGO_DEFAULT_WORKSPACE=str(root / "ordinary"),
               DOGO_DB_PATH=str(root / "test.sqlite"), DOGO_DOCUMENTS_DIR=str(root / "docs"),
               DOGO_CHATGPT_DIR=str(root / "auth"), DOGO_FEATURES="minimal",
               LLM_API_URL=f"http://127.0.0.1:{server.server_port}/v1/responses",
               LLM_API_KEY="MODEL_PRIVATE", LLM_MODEL="lead", LLM_MODELS="left,right")
    env.update(settings)
    for name in enabled:
        env["DOGO_FEATURE_" + name.upper()] = "1"
    with subprocess.Popen([binary, "--stdio"], cwd=root, env=env, text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        def api(path, method="GET", body=None, *, reject=False):
            print(json.dumps(dict(path=path, method=method, body=body or {})), file=proc.stdin, flush=True)
            assert select.select([proc.stdout], [], [], 15)[0], path
            reply = json.loads(proc.stdout.readline())
            assert not server.scenario.errors, server.scenario.errors
            assert ("error" in reply) == reject, (enabled, path, reply)
            return reply
        try:
            assert set(api("capabilities")["plugins"]) == enabled
            yield api
        finally:
            proc.stdin.close()


def run(binary, base, server, enabled):
    root = base / ("-".join(sorted(enabled)) or "minimal")
    work = root / "project"
    work.mkdir(parents=True)
    (work / "PRIVATE_PATH.txt").write_text("FILE_PRIVATE")
    flow = dict(tasks=[dict(member="left", task="read", read_only=True)])
    for name, text in [("plain", "ORDINARY_SKILL_BODY"),
                       ("team", "FLOW_ONLY_BODY\n```dogo-workflow\n" + json.dumps(flow) + "\n```\n")]:
        folder = work / ".agents" / "skills" / name
        folder.mkdir(parents=True)
        (folder / "SKILL.md").write_text(text)
    fixture = server.scenario = Fixture()

    with backend(binary, root, server, enabled) as api:
        grants = dict(revision=0, read_file=True, write_file=True, delegate_task=True, memory_update=False, run_command=False)
        api("agents/1/tools", "PUT", grants)
        members = [api("agents", "POST", dict(name=name, model=name, tools=grants))["id"]
                   for name in ("left", "right")]
        pid = api("projects", "POST", dict(name="test", workspace_root=str(work)))["id"]

        def chat():
            return "conversations/" + str(api("conversations", "POST", dict(project_id=pid, agent_id=1))["id"])

        def setup(stages):
            prefs = dict(teammates=members, allow_temporary=True, workflow=stages)
            api("agents/1", "PUT", dict(api("agents/1"), preferences=prefs))

        def blocked(message, feature, workflow=True):
            before = len(fixture.requests)
            files = {p: p.read_bytes() for p in work.rglob("*") if p.is_file()}
            result = api(chat() + "/messages", "POST", dict(message=message, workflow=workflow), reject=True)
            assert feature in result["error"], result
            assert len(fixture.requests) == before, fixture.requests[before:]
            assert files == {p: p.read_bytes() for p in work.rglob("*") if p.is_file()}

        plain = chat()
        api(plain + "/messages", "POST", dict(message="$plain USER_PRIVATE"))
        assert len(fixture.requests) == 2
        first = fixture.requests[0]
        assert "ORDINARY_SKILL_BODY" in first["instructions"] and "FLOW_ONLY_BODY" not in first["instructions"]
        if "collaboration" not in enabled:
            names = {t["name"] for t in first["tools"]}
            assert "delegate_task" in names and not {"plan_tasks", "review_changes"} & names
        run_id = api(plain + "/runs")["runs"][-1]["id"]
        draft = plain + f"/runs/{run_id}/skill"
        assert api(draft, reject=True)["error"].startswith("404")
        check = dict(path="reply.md", validators=[dict(kind="non_empty")])
        if "delivery" in enabled:
            for text, passed in [("reply", True), ("", False)]:
                result = api("delivery/check", "POST", dict(text=text, check=check))
                assert result["passed"] is passed and result["report"], result
            for kind in ("file_exists", "file_changed"):
                rule = dict(check, validators=[dict(kind=kind)])
                error = api("delivery/check", "POST", dict(text="reply", check=rule), reject=True)
                assert "纯文本" in error["error"], error
            rule = dict(check, review_revisions=1)
            error = api("delivery/check", "POST", dict(text="reply", check=rule), reject=True)
            assert "collaboration" in error["error"], error
        else:
            assert api("delivery/check", "POST", dict(text="reply", check=check), reject=True)["error"].startswith("404")
        assert len(fixture.requests) == 2
        plan = [dict(agent_id=member, task="read only", read_only=True) for member in members]
        setup(plan)
        if "collaboration" not in enabled:
            blocked("team", "collaboration")
            blocked("$team do work", "collaboration", workflow=False)
        else:
            team = chat()
            api(team + "/messages", "POST", dict(message="team", workflow=True))
            requests = fixture.requests[2:]
            assert [r["model"] for r in requests] == ["left", "right", "lead"], requests
            for request in requests[:2]:
                assert not {"write_file", "edit_file", "delete_file", "run_command"} & {t["name"] for t in request["tools"]}
            if "delivery" not in enabled:
                writer = dict(plan[0], read_only=False)
                checked = dict(writer, check=check)
                reviewer = dict(temporary=dict(role="review", independent_review=True), task="verify", read_only=True)
                for stages in ([writer], [checked], [reviewer], [checked, reviewer]):
                    setup(stages)
                    blocked("requires delivery", "delivery")
        # 即使双方都授权写入、旧设置允许临时角色，基础咨询也不得创建任务图或获得写权限。
        if not {"collaboration", "delivery"} <= enabled:
            prefs = dict(teammates=members[:1], allow_temporary="collaboration" not in enabled)
            api("agents/1", "PUT", dict(api("agents/1"), preferences=prefs))
            fixture.consultant = members[0]
            start = len(fixture.requests)
            conversation = chat()
            result = api(conversation + "/messages", "POST", dict(message="consult"))
            consult = fixture.requests[start:]
            assert [r["model"] for r in consult] == ["lead", "left", "left", "lead"], consult
            tool, = [t for t in consult[0]["tools"] if t["name"] == "delegate_task"]
            assert tool["parameters"]["properties"]["agent_id"]["enum"] == members[:1]
            assert "plan_tasks" not in {t["name"] for t in consult[0]["tools"]}
            names = {t["name"] for t in consult[1]["tools"]}
            assert "read_file" in names and not names.intersection({
                "write_file", "edit_file", "delete_file", "run_command", "delegate_task", "memory_update"})
            assert not (work / "forbidden.txt").exists()
            assert len(result["children"]) == 1
            run_id = api(conversation + "/runs")["runs"][-1]["id"]
            assert not api(conversation + f"/runs/{run_id}/graph")["nodes"]
            start = len(fixture.requests)
            api(chat() + "/messages", "POST", dict(message="double"))
            assert [r["model"] for r in fixture.requests[start:]] == ["lead", "lead"]
            assert all("error" in json.loads(out["output"]) for out in fixture.requests[-1]["input"][-2:])

    if not enabled:
        with backend(binary, root, server, {"experience"}) as api:
            skill = api(draft)
            assert "read_file" in skill["body"] and "PRIVATE" not in skill["body"], skill
            assert api(draft, "POST", {}, reject=True)["error"].startswith("405")
            assert not (work / ".agents" / "skills" / skill["name"]).exists()
        with backend(binary, root, server, set()) as api:
            assert api(draft, reject=True)["error"].startswith("404")
            assert api(plain + "/messages")["messages"][-1]["content"] == "lead-PRIVATE_RESULT"
    print("PASS", sorted(enabled), flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for plugins in (set(), {"delivery"}, {"collaboration"}, {"collaboration", "delivery"}):
                run(str(Path(sys.argv[1]).resolve()), Path(folder).resolve(), server, plugins)
        finally:
            server.shutdown()
