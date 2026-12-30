"""真实调度循环和文件工具，隔离目录与本地模型。"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import json
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import Model, TaskScenario, backend, call, control, coordinator_data, say, turn, wait_for


def reply(**kw):
    return say(json.dumps(kw))


def job(name, *previous, read=False, workspace_id=None):
    spec = dict(id=name, message=f"job-{name}", depends_on=previous,
                mode="read_only" if read else "workspace", batches=2)
    if workspace_id:
        spec["workspace_id"] = workspace_id
    elif not read:
        spec["merge"] = True
    return spec


class Scenario(TaskScenario):
    def __init__(self):
        super().__init__()
        self.waiting = threading.Event()
        self.release = threading.Event()

    def begin(self, case, project):
        self.dialogue.clear()
        self.case = case
        self.project = project
        self.progress = ""
        self.started = []
        self.concurrent = threading.Barrier(2, timeout=5)
        self.waiting.clear()
        self.release.clear()
        for name in ("a", "b"):
            (project / name).write_text("original-" + name)

    def plan(self):
        if self.case in ("search-hit", "search-new", "search-unrelated"):
            return [job("scan", read=True), job("gate", read=True),
                    job("a", "gate"), job("b", "scan")]
        if self.case == "reciprocal":
            return [job("a"), job("b")]
        if self.case == "large-read":
            return [job("section", read=True)]
        if self.case == "refill":
            return [job(name, read=True) for name in ("slow", "fast", "last")]
        if self.case == "cycle":
            return [job("a", "b"), job("b", "a")]
        if self.case == "invalid":
            return [job("a")]
        if self.case == "implicit-write":
            spec = job("a")
            del spec["merge"]
            return [spec]
        if self.case == "denied":
            return [dict(job("a"), groups={"tools": {"replace": ["read_file"]}})]
        if self.case == "manual":
            return [dict(job("a"), mode="manual"), job("verify", "a", read=True)]
        if self.case in ("external", "revoke", "steer"):
            return [job("a"), job("verify", "a", read=True)]
        if self.case == "transitive":
            return [job("old", read=True), job("bridge", "old", read=True),
                    job("b", "bridge"), job("verify", "b", read=True)]
        if self.case == "budget":
            return [job("a"), dict(job("old", read=True), batches=1), job("verify", "old", read=True)]
        if self.case == "linked":
            return [job("a")]
        if self.case == "stale":
            return [job("a"), job("old", read=True), job("verify", "old", read=True)]
        return [job("a"), job("b"), job("verify", "a", "b", read=True)]

    def worker(self, body):
        items = body["input"]
        question = json.loads(items[0]["content"])["check"]
        name = question.splitlines()[0].removeprefix("job-")
        tools = {d["name"] for d in body["tools"]}
        assert not tools.intersection({"move_file", "delete_file", "run_command", "start_service"})
        target = "a" if self.case == "collision" or name in ("verify", "old") else name
        last = items[-1]
        if last["type"] != "function_call_output":
            self.started.append(name)
            if name == "section":
                return [call("read_file", "slice", path="large.txt", start_line=70001, end_line=70001)]
            if name == "scan":
                query = {"search-hit":"original-a", "search-new":"private-update-a", "search-unrelated":"private-main"}[self.case]
                return [call("search_files", "lookup", query=query, path=".")]
            if name == "gate":
                return reply(progress="ok", evidence="none", next="wait")
            if self.case == "reciprocal":
                other = "b" if name == "a" else "a"
                return [call("read_file", name + "-other", path=other),
                        call("read_file", name + "-read", path=name)]
            if self.case == "refill":
                # 第一项只有在第三项已启动时才返回。第二项释放空位后必须立刻补位。
                if name == "slow":
                    self.waiting.set()
                    assert self.release.wait(5), "第三项被第一项阻塞"
                elif name == "fast":
                    assert self.waiting.wait(5), "第一项没有启动"
                else:
                    assert name == "last" and self.waiting.is_set()
                    self.release.set()
                summary = {"slow": "alpha", "fast": "beta", "last": "gamma"}[name]
                return reply(progress=summary, evidence="one", next="end")
            if self.case in ("join", "collision") and name in ("a", "b"):
                self.concurrent.wait()
            if name == "verify":
                expected = "original-a" if self.case == "named" else "private-update-a"
                assert (self.project / "a").read_text() == expected
                if self.case == "join":
                    assert "finished-a" in question and "finished-b" in question
                    assert (self.project / "b").read_text() == "private-update-b"
                assert "write_file" not in tools
            if self.case == "denied":
                assert tools == {"read_file"}
                return [call("write_file", "forbidden", path="a", content="wrong")]
            if name == "bridge":
                assert "checked" in question
                return reply(progress="transformed", evidence="two", next="report")
            if self.case == "linked":
                return [call("write_file", "linked", path="link/marker", content="wrong")]
            return [call("read_file", name + "-read", path=target)]
        if last["call_id"] == "slice":
            if "final-line" not in last["output"]:
                return reply(progress="missing", evidence="empty", next="inspect", blocked=True)
            return reply(progress="row ok", evidence="ok", next="done")
        if last["call_id"] == "lookup":
            matches = json.loads(last["output"])["matches"]
            assert bool(matches) == (self.case != "search-new"), last
            return reply(progress="inspected", evidence="one", next="done")
        if last["call_id"].endswith("-read"):
            if name in ("verify", "old"):
                fresh = name == "verify"
                assert ("private-update-a" if fresh else "original-a") in last["output"], last
                return reply(progress="accepted" if name == "verify" else "checked", evidence="one", next="end")
            assert "original-" + target in last["output"]
            return [call("write_file", name + "-write", path=target, content="private-update-" + name)]
        # 即使工具成功，工作区仍然保持原样，只有整批返回后宿主才能合并。
        assert (self.project / target).read_text() == "original-" + target
        if self.case == "external":
            (self.project / target).write_text("human edit")
        if self.case == "transitive":
            assert name == "b" and "transformed" in question
            (self.project / "a").write_text("human edit")
        if self.case in ("revoke", "steer"):
            self.waiting.set()
            assert self.release.wait(8)
        return reply(progress="finished-" + name, evidence="two", next="check")

    def respond_run(self, body):
        prompt = body.get("instructions", "")
        last = body["input"][-1]
        if "DOGO_SUPERVISOR_DECISION" in prompt:
            wake = self.decision_data(body)
            if wake["cause"] == "first_tools":
                return reply(action="parallel", reason="decompose", parallelism=2, jobs=self.plan())
            if wake["cause"] == "assignment_report":
                self.progress = wake["report"]["progress"]
                if self.case == "refill":
                    assert wake["report"]["evidence"] == "slow alpha / fast beta / last gamma"
                return reply(action="continue", reason="recheck")
            if wake["cause"] == "finish":
                return reply(action="accept", reason="end")
            return reply(action="continue", reason="other")
        if "DOGO_TEMPORARY_EXECUTOR" in prompt:
            return self.worker(body)
        if "DOGO_EXECUTOR_VERIFICATION" in prompt:
            return reply(status="unverified", evidence_batches=[])
        if self.case == "steer" and self.started:
            assert "updated" in json.dumps(body)
            return say("complete")
        if last.get("role") == "user":
            return [call("read_file", "private-start", path="seed")]
        if self.progress and last.get("call_id") != "confirm":
            return [call("read_file", "confirm", path="a")]
        return say("complete")


class Named(Scenario):
    """同一写入之后，选择具名工作区的下游看到暂存版本，选择 shared 的下游看到原件。"""

    def respond(self, body):
        if "DOGO_TASK_COORDINATOR" not in body["instructions"]:
            return super().respond(body)
        data = coordinator_data(body)
        self.dialogue.append(data)
        assert (self.project / "a").read_text() == "original-a"
        if data["phase"] == "start":
            return control("create_workspace", kind="isolated", paths=["a"])
        if data["phase"] == "resume":
            # 临时视图不跨暂停恢复。历史报告不能代替新一轮实际可访问的工作区。
            assert self.pause and all(w["id"] != self.target for w in data["workspaces"])
            return control("merge_workspace", workspace_id=self.target)
        if data["phase"] == "workspace":
            receipt = data["workspace_receipt"]
            if receipt["operation"] == "merge_workspace":
                assert self.pause and receipt["status"] == "rejected" and not receipt["executed"]
                return say("expired")
            assert receipt["status"] == "completed", receipt
            if receipt["operation"] == "release_workspace":
                assert all(w["id"] != self.target for w in data["workspaces"])
                return say("discarded")
            assert receipt["operation"] == "create_workspace"
            self.target = receipt["workspace_id"]
            assert self.target and self.target != "shared"
            return control("parallel_agents", parallelism=2, jobs=[
                job("a", workspace_id=self.target),
                job("verify", "a", read=True, workspace_id=self.target),
                job("old", "a", read=True)])
        assert data["phase"] == "report", data
        assert data["report"]["progress"] == "a=staged verify=done old=done", data
        jobs = [(r["id"], r["workspace_id"]) for r in data["reports"] if "id" in r]
        assert jobs == [("a", self.target), ("verify", self.target), ("old", "shared")]
        workspace, = [w for w in data["workspaces"] if w["id"] == self.target]
        assert workspace["staged"] == 1 and workspace["active"] == 0, workspace
        if self.pause:
            return control("pause_task", message="check after pause")
        return control("release_workspace", workspace_id=self.target, discard=True)


class Dependency(Scenario):
    """跨工作区的上游依据发生变化后，延迟合并也必须重验。"""

    def respond(self, body):
        if "DOGO_TASK_COORDINATOR" not in body["instructions"]:
            return super().respond(body)
        data = coordinator_data(body)
        self.dialogue.append(data)
        if data["phase"] == "start":
            return control("create_workspace", kind="isolated", paths=["a", "b"])
        receipt = data.get("workspace_receipt", {})
        if receipt.get("operation") == "create_workspace":
            assert receipt["status"] == "completed", receipt
            self.target = receipt["workspace_id"]
            if self.case == "partial":
                return control("parallel_agents", jobs=[
                    job("a", workspace_id=self.target), job("b", "a", workspace_id=self.target)])
            return control("parallel_agents", jobs=[
                job("old", read=True), job("bridge", "old", read=True),
                job("b", "bridge", workspace_id=self.target)])
        if receipt.get("operation") == "merge_workspace":
            if self.case == "partial" and not self.partial_rejected:
                assert receipt["status"] == "rejected" and not receipt["executed"], receipt
                assert (self.project / "a").read_text() == "original-a"
                assert (self.project / "b").read_text() == "original-b"
                self.partial_rejected = True
                return control("merge_workspace", workspace_id=self.target, paths=["a", "b"])
            if self.case == "changed":
                assert receipt["status"] == "rejected" and not receipt["executed"], receipt
                return say("blocked")
            assert receipt["status"] == "completed" and receipt["published"], receipt
            return say("merged")
        if self.case == "partial":
            assert data["report"]["progress"] == "a=staged b=staged", data
            self.partial_rejected = False
            return control("merge_workspace", workspace_id=self.target, paths=["b"])
        assert data["report"]["progress"] == "old=done bridge=done b=staged", data
        assert (self.project / "b").read_text() == "original-b"
        if self.case == "changed":
            (self.project / "a").write_text("human edit")
        return control("merge_workspace", workspace_id=self.target)


class Aliases(Scenario):
    def plan(self):
        if self.case in ("existing", "new"):
            return [job("upper"), job("lower"), job("b")]
        return [job("old", read=self.case != "copy"), job("gate", read=True),
                job("a", "gate"), job("b", "old")]

    def worker(self, body):
        items = body["input"]
        name = json.loads(items[0]["content"])["check"].splitlines()[0].removeprefix("job-")
        last = items[-1]
        if name == "old" and last["type"] != "function_call_output":
            self.started.append(name)
            if self.case == "search":
                return [call("search_files", "lookup", query="original-a", path="A")]
            return [call("read_file", "old-read", path="A" if self.case == "case" else "./a")]
        if name in ("upper", "lower"):
            path = self.paths[name]
            if self.case == "existing" and last["type"] != "function_call_output":
                return [call("read_file", "inspect", path=path)]
            if last["type"] != "function_call_output" or last["call_id"] == "inspect":
                return [call("write_file", "stage", path=path, content="updated-" + name)]
            return reply(progress="finished-" + name, evidence="one", next="check")
        result = super().worker(body)
        if self.case == "copy" and name == "a" and result[0].get("name") == "write_file":
            return [call("write_file", "a-write", path="./a", content="private-update-a")]
        return result


def check_aliases(send, root, project, pid, scenario):
    same = (project / "A").exists()
    for case in ("relative", "copy", "case", "search", "existing", "new"):
        scenario.begin(case, project)
        if not same:
            (project / "A").write_text("original-a")
        scenario.paths = ({"upper": "A", "lower": "a"} if case == "existing" else
                          {"upper": "Draft/Note", "lower": "draft/note"})
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        assert turn(send, chat, "private-goal", permission_mode="workspace") == "complete"
        assert not scenario.errors, (case, scenario.errors)
        assert scenario.phases == ["start", "delivery"], (case, scenario.phases)
        if case in ("existing", "new"):
            # 别名冲突不得拖累无关的 b，区分大小写的卷则保留两个独立结果。
            progress = "upper=conflict lower=conflict b=merged" if same else "upper=merged lower=merged b=merged"
            expected = {"b": "private-update-b"}
            for name, path in scenario.paths.items():
                if not same:
                    expected[path] = "updated-" + name
                elif case == "existing":
                    assert (project / path).read_text() == "original-a"
                else:
                    assert not (project / path).exists()
        else:
            stale = same or case in ("relative", "copy")
            progress = "old=stale gate=done a=merged b=stale" if stale else "old=done gate=done a=merged b=merged"
            expected = {"a": "private-update-a"}
            if stale:
                assert (project / "b").read_text() == "original-b"
            else:
                expected["b"] = "private-update-b"
        assert scenario.progress == progress, (case, scenario.progress)
        assert all((project / path).read_text() == text for path, text in expected.items())
        with sqlite3.connect(root / "state.db") as db:
            rows = db.execute("SELECT path FROM file_changes WHERE run_id=(SELECT max(id) FROM runs)")
            assert sorted(r[0] for r in rows) == sorted(expected), case
    print("PASS 相对路径、大小写别名、旧读取和新增文件冲突")


def check(binary, root, server, scenario):
    policy = root / "supervisor" / "POLICY.md"
    policy.parent.mkdir()
    policy.write_text("---\nreflection: false\n---\nParallel")
    project = root / "project"
    project.mkdir()
    external = root / "outside"
    external.mkdir()
    (project / "link").symlink_to(external, target_is_directory=True)
    (project / "seed").write_text("private-main")
    (project / "large.txt").write_text("a\n" * 70000 + "final-line\n")
    with backend(binary, root, server.server_port, "minimal", concurrency=2, supervisor=True) as (_, send):
        tools = f'agents/{send("agents")["default_agent_id"]}/tools'
        send(tools, "PUT", dict(send(tools), read_file=True, write_file=True, run_command=True))
        pid = send("projects", "POST", dict(name="parallel", workspace_root=str(project)))["id"]
        for case in ("search-hit", "search-new", "search-unrelated", "reciprocal", "large-read", "refill", "join", "collision", "stale", "external", "revoke", "invalid", "implicit-write", "cycle", "denied",
                     "budget", "transitive", "linked", "manual", "steer"):
            scenario.begin(case, project)
            c = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
            if case == "manual":
                run = send(c + "/turns", "POST", dict(message="private-goal", permission_mode="manual"))["run_id"]
                state = wait_for(send, c, lambda p: p["turns"] and p["turns"][0].get("command", {}).get("pending"))
                card = state["turns"][0]["command"]
                assert card["tool"] == "write_file" and card["effective_mode"] == "manual"
                assert (project / "a").read_text() == "original-a"
                send(c + f"/turns/{run}/commands/{card['id']}", "POST", dict(allow=True, scope="once"))
                wait_for(send, c, lambda p: not p["turns"])
            elif case in ("revoke", "steer"):
                run = send(c + "/turns", "POST", dict(message="private-goal", permission_mode="workspace"))["run_id"]
                try:
                    assert scenario.waiting.wait(8), scenario.errors
                    if case == "steer":
                        send(c + f"/turns/{run}/steer", "POST", dict(message="updated"))
                    else:
                        send(c + f"/turns/{run}/permission", "POST", dict(mode="read_only"))
                finally:
                    scenario.release.set()
                wait_for(send, c, lambda p: not p["turns"])
            else:
                mode = "read_only" if case == "invalid" else "workspace"
                assert turn(send, c, "private-goal", permission_mode=mode) == "complete"
            assert not scenario.errors, (case, scenario.errors)
            expected = ["start", "steer", "delivery"] if case == "steer" else ["start", "delivery"]
            assert scenario.phases == expected, (case, scenario.phases)
            progress = scenario.progress
            if progress:
                steps = send(c + "/runs")["runs"][0]["steps"]
                [summary] = [s for s in steps if s["name"] == "supervisor_parallel_result"]
                assert summary["kind"] == "control" and summary["status"] == "completed"
                states = json.loads(summary["result"])
                assert "private-" not in summary["result"]
                assert " ".join(j["id"] + "=" + j["status"] for j in states["jobs"]) == progress
                assert isinstance(states["uncertain"], bool)
            if case in ("search-hit", "search-new"):
                assert progress == "scan=stale gate=done a=merged b=stale", progress
            elif case == "search-unrelated":
                assert progress == "scan=done gate=done a=merged b=merged", progress
            elif case == "reciprocal":
                assert progress == "a=stale b=stale", progress
            elif case == "large-read":
                assert progress == "section=done", progress
            elif case == "refill":
                assert progress == "slow=done fast=done last=done", progress
                assert len(scenario.started) == 3 and scenario.started[-1] == "last"
            elif case in ("cycle", "invalid", "implicit-write"):
                assert not scenario.started and not progress
            elif case == "join":
                assert progress == "a=merged b=merged verify=done", progress
            elif case == "manual":
                assert progress == "a=merged verify=done", progress
            elif case == "stale":
                assert progress == "a=merged old=stale verify=skipped", progress
                assert scenario.started.count("old") == 1 and scenario.started.count("a") == 1
                assert "verify" not in scenario.started
            elif case == "transitive":
                assert progress == "old=stale bridge=stale b=stale verify=skipped", progress
            elif case == "budget":
                assert progress == "a=merged old=stale verify=skipped", progress
                assert scenario.started.count("old") == 1
            elif case == "collision":
                assert progress == "a=conflict b=conflict verify=skipped", progress
            elif case == "denied":
                assert progress == "a=failed", progress
            else:
                assert "verify" not in scenario.started and "a=merged" not in progress, (case, progress, scenario.started)
            assert (project / "a").read_text() == (
                "private-update-a" if case.startswith("search-") or case in ("join", "stale", "budget", "manual") else
                "human edit" if case in ("external", "transitive") else "original-a")
            assert (project / "b").read_text() == ("private-update-b" if case in ("join","search-unrelated") else "original-b")
            assert not (external / "marker").exists()
            with sqlite3.connect(root / "state.db") as db:
                rows = db.execute("SELECT path FROM file_changes WHERE run_id=(SELECT max(id) FROM runs) ORDER BY path")
                assert [r[0] for r in rows] == (["a", "b"] if case in ("join","search-unrelated") else
                                                ["a"] if case in ("search-hit", "search-new", "stale", "budget", "manual") else []), case
                if case == "collision":
                    count = db.execute("SELECT count(*) FROM run_steps WHERE run_id=(SELECT max(id) FROM runs) "
                                       "AND name='write_file' AND json_extract(detail,'$.staged')=1").fetchone()[0]
                    assert count == 2
        for pause in (False, True):
            server.scenario = named = Named()
            named.begin("named", project)
            named.pause = pause
            chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
            if pause:
                run = send(chat + "/turns", "POST", dict(message="private-goal", permission_mode="workspace"))["run_id"]
                wait_for(send, chat, lambda p: not p["turns"])
                assert send(chat + "/runs")["runs"][0]["status"] == "paused", named.errors
                send(f"{chat}/runs/{run}/resume", "POST")
                wait_for(send, chat, lambda p: not p["turns"])
                assert send(chat + "/runs")["runs"][0]["status"] == "succeeded", named.errors
                assert send(chat + "/messages")["messages"][-1]["content"] == "expired"
            else:
                assert turn(send, chat, "private-goal", permission_mode="workspace") == "discarded", named.errors
            assert not named.errors, named.errors
            assert named.phases == ["start", "workspace", "report"] + (["resume"] if pause else []) + ["workspace"]
            assert sorted(named.started) == ["a", "old", "verify"]
            assert (project / "a").read_text() == "original-a"
            with sqlite3.connect(root / "state.db") as db:
                assert not db.execute("SELECT path FROM file_changes WHERE run_id=(SELECT max(id) FROM runs)").fetchall()
        print("PASS 具名暂存、依赖分工按工作区读取、显式丢弃和暂停失效，主线没有变化")
        for case in ("unchanged", "changed", "partial"):
            server.scenario = dependency = Dependency()
            dependency.begin(case, project)
            chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
            answer = turn(send, chat, "private-goal", permission_mode="workspace")
            assert not dependency.errors, dependency.errors
            assert dependency.started == (["a", "b"] if case == "partial" else ["old", "bridge", "b"])
            assert answer == ("blocked" if case == "changed" else "merged"), answer
            assert (project / "a").read_text() == {
                "changed": "human edit", "unchanged": "original-a", "partial": "private-update-a"}[case]
            assert (project / "b").read_text() == ("original-b" if case == "changed" else "private-update-b")
        print("PASS 合并时复核跨工作区依赖，拒绝过期上游与遗漏上游改动的部分合并")
        server.scenario = Aliases()
        check_aliases(send, root, project, pid, server.scenario)
    print("PASS 并行重叠、工作区隔离、显式合并、冲突、依赖复核、不自动重派、撤权和分组约束")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="dogo-parallel-") as tmp:
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            server.scenario = Scenario()
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                check(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), server, server.scenario)
            finally:
                server.shutdown()
