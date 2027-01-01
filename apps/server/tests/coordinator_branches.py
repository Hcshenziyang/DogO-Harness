"""校验调度分工可见的附件和隔离读取权限。模型只访问临时回环端点。"""
from collections import Counter
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading

from autonomous_resources import FRAME
from minimal_acceptance import Model, control, coordinator_data, backend, call, say, turn, wait_for


def reply(**fields):
    return say(json.dumps(fields))


def branch(name, *depends_on):
    return dict(id=name, message=name, mode="read_only", batches=1, depends_on=depends_on)


class Scenario:
    def __init__(self):
        self.errors = []
        self.calls = Counter()
        self.observed = threading.Event()
        self.release = threading.Event()

    def respond(self, body):
        instructions, items = body["instructions"], body["input"]
        if "DOGO_TASK_COORDINATOR" in instructions:
            return self.coordinate(items, coordinator_data(body))

        assert "DOGO_TEMPORARY_EXECUTOR" in instructions or "DOGO_INDEPENDENT_REVIEW" in instructions
        task = json.loads(items[0]["content"])
        goal = task["goals"][0]
        worker = task["check"].splitlines()[0]
        self.calls[goal, worker] += 1
        images = [part["image_url"] for message in items if isinstance(message.get("content"), list)
                  for part in message["content"] if part.get("type") == "input_image"]
        expected = {
            "inspect current and old": 2,
            "keep history scoped": 1,
            "share authorized history": 4,
            "review four images": 4,
        }
        assert images == [FRAME] * expected.get(goal, 0), (goal, len(images))
        assert "historical-user-body" not in json.dumps(items)
        assert "historical-answer-body" not in json.dumps(items)
        tools = {tool["name"] for tool in body["tools"]}
        if goal == "pure text plan":
            assert "read_file" not in tools
            assert worker != "combine" or "ready-left" in task["check"]
        elif goal == "revoke observed file":
            assert worker == "observe"
            if items[-1]["type"] != "function_call_output":
                assert "read_file" in tools
                return [call("read_file", "observe-file", path="source.txt")]
            assert "some private file text" in items[-1]["output"]
            self.observed.set()
            assert self.release.wait(5)

        progress = f"ready-{worker}" if worker in {"left", "right", "combine", "observe"} else "matched"
        evidence = "validated" if worker == "combine" else "inspected"
        return reply(progress=progress, evidence=evidence, next="none", blocked=False)

    def coordinate(self, items, task):
        goal, phase = task["task_context"]["goal"], task["phase"]
        raw = json.dumps(items)
        assert "base64," not in raw and "some private file text" not in raw
        if goal == "historical-user-body":
            return say("historical-answer-body")
        if phase == "start":
            if goal == "inspect current and old":
                assert task["available_history_images"] == 1
                return control("assign_agent", message="read attachments", mode="read_only", batches=1)
            if goal == "share authorized history":
                assert task["available_history_images"] == 3
                return control("assign_agent", message="read attachments", mode="read_only", batches=1)
            if goal == "review four images":
                return control("review_agent", message="review attachments", batches=1)
            if goal == "keep history scoped":
                assert task["available_history_images"] == 0
                jobs = [branch("left"), branch("right")]
            elif goal == "pure text plan":
                jobs = [branch("left"), branch("combine", "left")]
            else:
                assert goal == "revoke observed file"
                jobs = [branch("observe"), branch("dependent", "observe")]
            return control("parallel_agents", jobs=jobs, parallelism=2)

        assert phase == "report"
        statuses = {r["id"]: r["status"] for r in task["reports"] if "id" in r}
        if goal == "pure text plan":
            assert statuses == {"left": "done", "combine": "done"}, task
        elif goal == "keep history scoped":
            assert statuses == {"left": "done", "right": "done"}, task
        elif goal == "revoke observed file":
            assert statuses == {"observe": "stale", "dependent": "skipped"}, task
            assert "ready-observe" not in raw
        else:
            assert task["report"]["evidence"] == "inspected"
        return say("published")


def check(binary, root, server):
    project = root / "project"
    project.mkdir()
    (project / "source.txt").write_text("some private file text")
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nBranch fixture")
    with backend(binary, root, server.server_port, "minimal", supervisor=True,
                 model_env={"DOGO_VISION_MODELS": "lead,second"}) as (_, send):
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=False))
        project_id = send("projects", "POST", dict(name="branch", workspace_root=str(project)))["id"]

        def new_chat():
            return "conversations/" + str(send("conversations", "POST", dict(project_id=project_id))["id"])

        chat = new_chat()
        encoded = FRAME.split(",", 1)[1]
        options = dict(permission_mode="read_only")
        assert turn(send, chat, "historical-user-body", images=[encoded], **options) == "historical-answer-body"
        assert turn(send, chat, "inspect current and old", images=[encoded], **options) == "published"
        agent = tools.removesuffix("/tools")
        # 旧会话的临时模型不能覆盖调度模型；显式更改设置后再核验历史图片授权。
        send(chat + "/turns", "POST", dict(options, message="stale draft",
              inference=dict(model="second")), error=True)
        send(agent, "PUT", dict(send(agent), model="second"))
        assert turn(send, chat, "keep history scoped", images=[encoded], **options) == "published"
        assert turn(send, chat, "share authorized history", images=[encoded], share_images_with="second", **options) == "published"
        assert turn(send, chat, "review four images", images=[encoded] * 4, **options) == "published"
        send(agent, "PUT", dict(send(agent), model="lead"))
        assert turn(send, new_chat(), "pure text plan", **options) == "published"

        fixture = server.scenario
        assert fixture.calls == Counter({
            ("inspect current and old", "read attachments"): 1,
            ("keep history scoped", "left"): 1,
            ("keep history scoped", "right"): 1,
            ("share authorized history", "read attachments"): 1,
            ("review four images", "review attachments"): 1,
            ("pure text plan", "left"): 1,
            ("pure text plan", "combine"): 1,
        }), fixture.calls

        send(tools, "PUT", dict(send(tools), read_file=True))
        revoked = new_chat()
        run = send(revoked + "/turns", "POST", dict(options, message="revoke observed file"))["run_id"]
        try:
            assert fixture.observed.wait(5), fixture.errors
            send(tools, "PUT", dict(send(tools), read_file=False))
        finally:
            fixture.release.set()
        wait_for(send, revoked, lambda progress: not progress["turns"])
        assert send(revoked + "/runs")["runs"][0]["id"] == run
        assert send(revoked + "/messages")["messages"][-1]["content"] == "published"
        assert fixture.calls["revoke observed file", "observe"] == 2
        assert fixture.calls["revoke observed file", "dependent"] == 0
        assert not fixture.errors, fixture.errors
    print("PASS child image scope and limits, pure text parallel, revoked file observation")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-coordinator-branches-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            server.scenario = Scenario()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                check(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), server)
            finally:
                server.scenario.release.set()
                server.shutdown()
