"""本地回环模拟模型和搜索服务。只在临时目录保存测试数据，不读取本机模型或联网配置。"""
from base64 import b64encode
from contextlib import closing
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import Model, backend, call, control, coordinator_data, say, turn, wait_for
from agent_dispatch import wait_discussion


QUERY = "城市公共交通 开放数据"
ASSIGNMENT = "Check transit data."
PRIVATE = "private-project-context"
EXCERPT = "source-only-excerpt"
SENTINEL = "fixture-service-diagnostic"
URL = "https://www.example.org/transit"
FILTERS = dict(allowed_domains=["example.org"], blocked_domains=["old.example.org"], freshness="d7")
SUCCESS = "One public announcement."
QUESTION = "Check the public bulletin."
REVIEW = {"review", "copied-excerpt", "credential-report"}
DISPATCHED = {"success", "discussion"} | REVIEW
BAD_CONFIG = {"missing", "permissions", "symlink"}
HIDDEN = BAD_CONFIG | {"disabled"}
NO_HTTP = HIDDEN | {"policy", "ask", "invalid", "revoked", "sensitive"}


class Search(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.server.scenario.requests.append(("GET", self.path))
        self.send_error(404)

    def do_POST(self):
        state = self.server.scenario
        state.requests.append(("POST", self.path))
        try:
            assert self.path == "/mcp"
            assert self.headers.get("Authorization") == state.auth
            assert not self.headers.get("Cookie")
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert data["jsonrpc"] == "2.0" and isinstance(data["id"], int)
            assert data["method"] == "tools/call"
            assert data["params"] == dict(name="web_search", arguments=dict(query=QUERY, **FILTERS))
            assert not any(secret in json.dumps(data) for secret in (PRIVATE, state.password, ASSIGNMENT))
            if state.case == "redirect":
                self.send_response(307)
                self.send_header("Location", "/must-not-follow")
                self.end_headers()
                return
            if state.case == "unauthorized":
                self.send_error(401, SENTINEL)
                return
            if state.case == "revoke-result":
                state.ready.set()
                assert state.release.wait(10)
            if state.case == "rpc-error":
                result = dict(isError=True, content=[dict(type="text", text=SENTINEL)])
            elif state.case == "empty":
                result = dict(content=[dict(type="text", text=f'No search results found for query: "{QUERY}"')])
            else:
                # 故意返回跟踪参数、重复链接、黑名单域名以及超出 limit 的条目。
                markdown = (f"# Search Results for {QUERY}\n\n"
                            "## 1. [过期](https://old.example.org/transit)\n\nstale\n\n"
                            f"## 2. [公告]({URL}?utm_source=fixture)\n\n{EXCERPT}\n\n"
                            f"## 3. [副本]({URL})\n\nduplicate\n\n"
                            "## 4. [附表](https://www.example.org/sheet)\n\ndetails\n\n"
                            "## 5. [新闻](https://www.example.org/news)\n\nextra")
                if state.case == "echo":
                    markdown = markdown.replace(EXCERPT, state.password)
                result = dict(content=[dict(type="text", text=markdown)])
            payload = json.dumps(dict(jsonrpc="2.0", id=data["id"], result=result)).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
        except Exception as exc:
            state.errors.append(type(exc).__name__)
            self.send_error(400)


class Scenario:
    def __init__(self, case):
        self.case = case
        self.password = secrets.token_hex(24)
        self.auth = "Basic " + b64encode(f"dogo-search:{self.password}".encode()).decode()
        self.errors, self.requests, self.phases = [], [], []
        self.ready, self.release = threading.Event(), threading.Event()
        self.executor_calls = 0

    def respond(self, body):
        raw = json.dumps(body)
        assert not any(value in raw for value in (self.password, self.auth, SENTINEL))
        names = {t["name"] for t in body.get("tools", [])}
        if "DOGO_SUPERVISOR_DISCUSSION" in body["instructions"]:
            assert "web_search" not in names and EXCERPT not in raw
            data = json.loads(body["input"][-1]["content"])
            if data["phase"] == "agent_result":
                report, = data["agent_results"]
                assert report["status"] == "completed" and URL in report["report"], report
                return [call("respond_to_discussion", "answer", answer=URL, reason="checked independently")]
            assert not data["agent_results"]
            return [call("spawn_agent", "side", message=QUESTION, mode="read_only", reason="independent")]
        if "DOGO_TASK_COORDINATOR" in body["instructions"]:
            data = coordinator_data(body)
            self.phases.append(data["phase"])
            assert "web_search" not in names and EXCERPT not in raw
            if data["phase"] == "start":
                if self.case in REVIEW:
                    return control("review_agent", message=ASSIGNMENT, batches=2)
                return control("execute_agent", message=ASSIGNMENT)
            if self.case in ("review", "copied-excerpt"):
                assert data["phase"] == "report" and data["report"]["evidence"] == URL, data["report"]
                assert data["report"]["progress"] == "checked"
                return say(URL)
            assert data["phase"] == "delivery" and data["result"] == SUCCESS
            return say(SUCCESS)
        if "DOGO_SUPERVISOR_DECISION" in body["instructions"]:
            assert "web_search" not in names and EXCERPT not in raw
            wake = json.loads(body["input"][-1]["content"])
            return say(json.dumps(dict(action="accept" if wake["cause"] == "finish" else "continue",
                                       reason="checked")))
        if self.case == "discussion" and "DOGO_DISCUSSION_AGENT" not in body["instructions"]:
            self.ready.set()
            assert self.release.wait(15)
            return say(SUCCESS)
        self.executor_calls += 1
        if self.case in HIDDEN:
            assert "web_search" not in names
            return say("unavailable")
        if self.executor_calls == 1:
            assert "web_search" in names and "read_file" not in names
            assert (PRIVATE in raw) == (self.case != "discussion")
            if self.case in REVIEW:
                assert "DOGO_INDEPENDENT_REVIEW" in body["instructions"]
            if self.case == "revoked":
                self.ready.set()
                assert self.release.wait(10)
            limit = 6 if self.case == "invalid" else 2
            query = "/Users/fixture/private.txt" if self.case == "sensitive" else QUERY
            return [call("web_search", "query-1", query=query, limit=limit, **FILTERS)]
        if self.case in ("copied-excerpt", "credential-report") and self.executor_calls == 3:
            assert not names and EXCERPT in raw, "只允许用已有证据重写简报"
            corrected = "checked" if self.case == "copied-excerpt" else "api_key=" + PRIVATE
            return say(json.dumps(dict(progress=corrected, evidence=URL, next="none", blocked=False)))
        assert self.executor_calls == 2
        item = body["input"][-1]
        assert item["type"] == "function_call_output" and item["call_id"] == "query-1"
        output = json.loads(item["output"])
        if self.case == "empty":
            assert output["results"] == []
            return say("no matches")
        if self.case in DISPATCHED:
            assert output["truncated"] is True
            first, second = output["results"]
            assert first == dict(url=URL, title="公告", snippet=EXCERPT)
            assert second["url"] == "https://www.example.org/sheet"
            if self.case == "discussion":
                return say(json.dumps(dict(report=f"Verified source: {URL}", blocked=False)))
            if self.case in REVIEW:
                # 允许引用已核实的来源，不能借链接转交完整网页摘录或凭据。
                note = {"copied-excerpt": EXCERPT, "credential-report": "api_key=" + PRIVATE}.get(self.case, "checked")
                return say(json.dumps(dict(progress=note, evidence=URL, next="none", blocked=False)))
            return say(SUCCESS)
        assert output["status"] in ("failed", "not_executed") and "results" not in output
        return say("not searched")


def exercise(binary, root, model, search, case):
    state = model.scenario = search.scenario = Scenario(case)
    config = root / ("web-search.json" if case == "success" else "search.json")
    env = {}
    if case != "missing":
        config.write_text(json.dumps(dict(endpoint=f"http://127.0.0.1:{search.server_port}/mcp",
                                          username="dogo-search", password=state.password)))
        config.chmod(0o600)
        if case == "permissions":
            config.chmod(0o644)
        if case == "symlink":
            original = config.rename(root / "original.json")
            config.symlink_to(original)
        if case != "success":
            env["DOGO_WEB_SEARCH_CONFIG"] = str(config)
    if case in ("policy", "ask"):
        rules = root / "rules.json"
        rules.write_text(json.dumps(dict(default="allow", rules=[
            dict(id="review-query", tool="web_search", source="builtin",
                 action="ask" if case == "ask" else "deny", when={"/query": QUERY})])))
        env["DOGO_TOOL_POLICY_PATH"] = str(rules)
    # 成功路径覆盖真实调度链路，故障路径只考察执行者和工具的回执。
    if case in DISPATCHED:
        policy = root / "supervisor" / "POLICY.md"
        policy.parent.mkdir()
        policy.write_text("---\nreflection: false\n---\nSearch test")
    project = root / "project"
    project.mkdir()
    (project / "private.txt").write_text(PRIVATE)
    with backend(binary, root, model.server_port, "minimal", supervisor=case in DISPATCHED,
                 model_env=env) as (_, send):
        route = f"agents/{send('agents')['default_agent_id']}/tools"
        current = send(route)
        assert current.get("web_search", False) == (case not in BAD_CONFIG)
        assert current.get("web_search_configured", False) == (case not in BAD_CONFIG)
        if case in BAD_CONFIG:
            send(route, "PUT", dict(current, web_search=True), error=True)
        else:
            send(route, "PUT", dict(current, web_search=case != "disabled"))
        assert send(route).get("web_search", False) == (case not in HIDDEN)
        pid = send("projects", "POST", dict(name=PRIVATE, workspace_root=str(project)))["id"]
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=pid))["id"])
        if case == "discussion":
            run = send(chat + "/turns", "POST", dict(message=PRIVATE, permission_mode="read_only"))["run_id"]
            try:
                assert state.ready.wait(8), state.errors
                send(f"{chat}/turns/{run}/discuss", "POST", dict(message=QUESTION))
                answer = wait_discussion(send, chat, QUESTION, lambda r: r["status"] != "pending")
                assert not state.errors and answer["answer"] == URL, (answer, state.errors)
            finally:
                state.release.set()
            wait_for(send, chat, lambda p: not p["turns"])
            assert send(chat + "/messages")["messages"][-1]["content"] == SUCCESS
        elif case == "ask":
            run = send(chat + "/turns", "POST", dict(message=PRIVATE, permission_mode="full"))["run_id"]
            progress = wait_for(send, chat, lambda p: p["turns"] and
                                p["turns"][0].get("command", {}).get("pending"))
            card = progress["turns"][0]["command"]
            assert not state.requests and card["tool"] == "web_search" and card["source"] == "builtin"
            assert card["once"] and json.loads(card["arguments"])["query"] == QUERY
            send(f"{chat}/turns/{run}/commands/{card['id']}", "POST", dict(allow=False))
            wait_for(send, chat, lambda p: not p["turns"])
            assert send(chat + "/messages")["messages"][-1]["content"] == "not searched"
        elif case in ("revoked", "revoke-result"):
            send(chat + "/turns", "POST", dict(message=PRIVATE, permission_mode="read_only"))
            try:
                assert state.ready.wait(8), state.errors
                send(route, "PUT", dict(send(route), web_search=False))
            finally:
                state.release.set()
            wait_for(send, chat, lambda p: not p["turns"])
        elif case == "credential-report":
            send(chat + "/turns", "POST", dict(message=PRIVATE, permission_mode="read_only"))
            wait_for(send, chat, lambda p: not p["turns"])
            assert send(chat + "/runs")["runs"][0]["status"] == "failed"
            assert state.phases == ["start"], state.phases
        else:
            answer = turn(send, chat, PRIVATE, permission_mode="read_only")
            completion = {"success": SUCCESS, "review": URL, "copied-excerpt": URL, "empty": "no matches"}
            expected = "unavailable" if case in HIDDEN else completion.get(case, "not searched")
            assert answer == expected, (answer, state.errors)
        assert not state.errors, state.errors
        assert state.requests == ([] if case in NO_HTTP else [("POST", "/mcp")]), state.requests
        page = send(chat + "/runs")
        public = json.dumps(page, ensure_ascii=False)
        assert not any(v in public for v in (QUERY, EXCERPT, SENTINEL, state.password, state.auth, "api_key=" + PRIVATE))
        with closing(sqlite3.connect((root / "state.db").as_uri() + "?mode=ro", uri=True)) as db:
            tools = db.execute("SELECT status,detail,result FROM run_steps WHERE name='web_search'").fetchall()
            if case in HIDDEN:
                assert not tools
            else:
                (status, detail, result), = tools
                assert not any(v in str(tools) for v in (QUERY, EXCERPT, SENTINEL, state.password, state.auth))
                if case in DISPATCHED:
                    if case != "credential-report":
                        assert state.phases == ["start", "report" if case in REVIEW else "delivery"]
                    if case in ("copied-excerpt", "credential-report"):
                        assert state.executor_calls == 3
                    assert status == "completed"
                    audit = json.loads(detail)
                    assert audit["query_chars"] == len(QUERY) and audit["limit"] == 2
                    lane = "supervisor_review:" if case in REVIEW else (
                        "execute:" if case == "success" else "discussion_agent:")
                    assert db.execute("""
                        SELECT count(*) FROM agent_traces a, json_each(a.payload) j
                        WHERE a.lane LIKE ? AND json_extract(j.value,'$.type')='function_call_output'
                            AND instr(json_extract(j.value,'$.output'),?)""", (lane + "%", EXCERPT)).fetchone()[0] == 1
                elif case == "empty":
                    assert status == "completed"
                elif case in ("policy", "ask", "revoked", "sensitive"):
                    assert status == "not_executed"
                elif case == "revoke-result":
                    # 请求已到达上游。撤权后不交付结果，也不能标为从未执行。
                    assert status == "failed"
                else:
                    assert status in ("not_executed", "failed")
    if case in ("success", "disabled"):
        # 配置暂时缺失时，仍可编辑其他权限。配置恢复后必须保留原来的明确选择。
        without = config.rename(root / "temporarily-unavailable.json")
        with backend(binary, root, model.server_port, "minimal", model_env=env) as (_, send):
            absent = send(route)
            assert not absent.get("web_search_configured") and not absent.get("web_search")
            send(route, "PUT", dict(absent, read_file=True))
            assert send(route)["read_file"]
        without.rename(config)
        with backend(binary, root, model.server_port, "minimal", model_env=env) as (_, send):
            restored = send(route)
            assert restored["web_search_configured"] and restored["read_file"]
            assert restored["web_search"] == (case == "success")
    print("PASS web_search", case, flush=True)


def main():
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as model, ThreadingHTTPServer(("127.0.0.1", 0), Search) as search:
        for server in (model, search):
            threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for case in ("success", "missing", "permissions", "symlink", "disabled", "policy", "ask", "invalid",
                         "sensitive", "revoked", "revoke-result", "redirect", "unauthorized", "rpc-error", "echo",
                         "empty", "review", "discussion", "copied-excerpt", "credential-report"):
                with tempfile.TemporaryDirectory(prefix="dogo-web-search-") as tmp:
                    exercise(Path(sys.argv[1]).resolve(), Path(tmp).resolve(), model, search, case)
        finally:
            search.shutdown()
            model.shutdown()


if __name__ == "__main__":
    main()
