"""通过真实 HTTP 服务验证按参数拦截、审批状态、撤权和实际发出的 MCP 请求。"""
import json
import os
from pathlib import Path
import subprocess
import threading
import time
import unittest
from urllib.request import Request, urlopen

import web_flow as web


class ToolPolicyTests(web.WebFixture):
    name = "mcp__remote__notes"

    def request(self, path, method="GET", body=None, headers=None):
        if headers is None and "DOGO_WEB_ADMIN_TOKEN" in self.env:
            headers = {"Authorization": "Bearer " + self.env["DOGO_WEB_ADMIN_TOKEN"]}
        return super().request(path, method, body, headers)

    def configured(self, managed=True):
        self.stop_app()
        policy = Path(self.temp.name) / "tool-policy.json"
        policy.write_text(json.dumps({"default": "allow", "rules": [
            {"id": "remove", "source": "mcp", "tool": self.name,
             "when": {"/change/op": "delete"}, "action": "deny"},
            {"id": "modify", "source": "mcp", "tool": self.name,
             "when": {"/change/op": "update"}, "action": "ask"},
        ]}))
        self.env["DOGO_TOOL_POLICY_PATH"] = str(policy)
        if managed:
            self.env["DOGO_WEB_ADMIN_TOKEN"] = "local-policy-" + "z" * 40
        self.start_app()
        self.connect_test_tools({"notes": True}, None, cap=1)

    def test_missing_or_invalid_policy_stops_startup(self):
        self.stop_app()
        path = Path(self.temp.name) / "missing.json"
        for content in (None, "{", '{"default":"allow","rules":[{"id":"x","action":"alow"}]}'):
            if content is not None:
                path.write_text(content)
            run = subprocess.run([web.BINARY], env=dict(self.env, DOGO_TOOL_POLICY_PATH=str(path)),
                                 capture_output=True, timeout=5)
            self.assertNotEqual(run.returncode, 0)
            self.assertIn(b"DOGO_TOOL_POLICY_PATH", run.stderr)

    def test_unmanaged_and_synchronous_asks_fail_closed(self):
        for managed in (False, True):
            self.configured(managed)
            names, results = self.invoke_tools(1, [
                (self.name, {"change": {"op": op}}) for op in ("delete", "update", "read")
            ])
            self.assertIn(self.name, names)
            self.assertEqual([json.loads(r)["status"] for r in results[:2]], ["not_executed"] * 2)
            self.assertIn("remove", json.loads(results[0])["error"])
            self.assertIn("审批通道", json.loads(results[1])["error"])
            self.assertEqual(results[2], "HTTP-TEST-RESULT")
            self.assertEqual(self.server.state.pop("mcp_calls"), [
                {"name": "notes", "arguments": {"change": {"op": "read"}}}
            ])
            self.assertEqual(self.request(self.binding("remote")[0], "DELETE")[0], 200)

    def pending(self, payload, note=None, *, chat=None):
        def model(req):
            if req["input"][-1].get("role") == "user":
                return (web.model_text(note) if note else []) + web.model_call(self.name, "modify-id", json.dumps(payload))
            return web.model_text("审批流程结束")

        self.server.state["model_output"] = model
        chat = chat or self.new_conversation()
        path = chat.removesuffix("messages") + "turns"
        self.assertEqual(self.request(path, "POST", {"message": "编辑笔记"})[0], 202)
        state = self.wait_progress(chat, lambda p: p["turns"] and p["turns"][0].get("command", {}).get("pending"))
        turn, = state["turns"]
        card = turn["command"]
        self.assertTrue(card["once"])
        self.assertEqual((card["kind"], card["source"], card["tool"], card["rule"]),
                         ("tool", "mcp", self.name, "modify"))
        self.assertEqual(json.loads(card["arguments"]), payload)
        self.assertEqual(self.binding("remote")[1]["active_calls"], 0)
        self.assertNotIn("mcp_calls", self.server.state)
        return chat, f'{path}/{turn["id"]}/commands/{card["id"]}'

    def command_service(self, terminal):
        self.stop_app()
        self.env.update(DOGO_WEB_ADMIN_TOKEN="terminal-test-" + "x" * 40,
                        DOGO_FEATURES="minimal", DOGO_FEATURE_TERMINAL="1" if terminal else "0")
        self.start_app()
        path = "/api/agents/1/tools"
        policy = self.request(path)[1]
        self.assertEqual(self.request(path, "PUT", dict(policy, run_command=True))[0], 200)

    def test_http_cannot_request_desktop_permission_modes(self):
        self.command_service(False)
        turns = self.new_conversation().removesuffix("messages") + "turns"
        self.assertEqual(self.request(turns, "POST", {"message": "test", "permission_mode": "full"})[0], 400)

    def test_shell_without_terminal(self):
        self.command_service(False)
        self.assertEqual(self.request("/api/processes")[1], {"sessions": []})
        for prefix in ("/api", "/api/projects/1"):
            path = prefix + "/terminals"
            self.assertEqual(self.request(path)[0], 404)
            self.assertEqual(self.request(path, "POST", {"agent_id": 1, "command": "pwd"})[0], 404)
            self.assertEqual(self.request(path + "/id", "POST", {"action": "input"})[0], 404)
            self.assertEqual(self.request(prefix + "/processes", "POST", {"command": "pwd"})[0], 405)

        root = Path(self.env["DOGO_DEFAULT_WORKSPACE"]).resolve()
        for decision in ("allow", "deny", "cancel"):
            command = "printf approved" if decision == "allow" else "touch forbidden"
            self.server.state["model_output"] = lambda req: (
                web.model_call("run_command", decision, json.dumps({"command": command}))
                if req["input"][-1].get("role") == "user" else web.model_text())
            chat = self.new_conversation()
            turns = chat.removesuffix("messages") + "turns"
            self.assertEqual(self.request(turns, "POST", {"message": decision})[0], 202)
            state = self.wait_progress(chat, lambda p: p["turns"] and p["turns"][0].get("command"))
            turn, = state["turns"]
            tools = {t["name"] for t in self.server.state["requests"][-1]["tools"]}
            self.assertIn("run_command", tools)
            self.assertFalse({"start_service", "service_output", "stop_service"} & tools)
            self.assertEqual(turn["command"]["directory"], str(root))
            path = f'{turns}/{turn["id"]}'
            approval = f'{path}/commands/{turn["command"]["id"]}'
            if decision == "cancel":
                self.assertEqual(self.request(path, "DELETE")[0], 204)
            else:
                self.assertEqual(self.request(approval, "POST", {"allow": decision == "allow"})[0], 204)
            self.wait_progress(chat, lambda p: not p["turns"])
            run, = self.request(chat.removesuffix("messages") + "runs")[1]["runs"]
            step, = [s for s in run["steps"] if s["name"] == "run_command"]
            if decision == "allow":
                self.assertEqual(json.loads(step["result"])["stdout"], "approved")
            else:
                self.assertEqual(step["status"], "not_executed")
                self.assertFalse((root / "forbidden").exists())
            if decision == "cancel":
                self.assertEqual(run["status"], "cancelled")

    def test_process_control_and_terminal_shutdown(self):
        self.command_service(True)
        self.assertEqual(self.request("/api/terminals", headers={})[0], 401)
        self.assertEqual(self.request("/api/processes", headers={})[0], 401)
        for stop in (True, False):
            status, session = self.request("/api/terminals", "POST",
                                           {"agent_id": 1, "command": "echo $$; exec sleep 30"})
            self.assertEqual(status, 200, session)
            key = session["id"]
            path = "/api/processes/" + key
            self.assertIn(key, [s["id"] for s in self.request("/api/processes")[1]["sessions"]])
            self.assertEqual(self.request(path, "POST", {"action": "input", "input": "blocked"})[0], 422)
            self.assertEqual(self.request(path, "POST", {"action": "input"})[0], 400)
            self.assertEqual(self.request("/api/projects/1/processes/" + key, "POST", {"action": "read"})[0], 400)
            for _ in range(100):
                result = self.request(path, "POST", {"action": "read"})[1]
                if result["output"].strip():
                    break
                time.sleep(.02)
            pid = int(result["output"].strip())
            os.kill(pid, 0)
            if stop:
                self.assertEqual(self.request(path, "POST", {"action": "stop"})[0], 200)
                for _ in range(100):
                    result = self.request(path, "POST", {"action": "read"})[1]
                    if result["status"] == "stopped":
                        break
                    time.sleep(.02)
                self.assertEqual(result["status"], "stopped")
                self.assertEqual(self.request(path, "POST", {"action": "forget"})[0], 200)
                self.assertEqual(self.request("/api/processes")[1]["sessions"], [])
            else:
                self.stop_app()
            with self.assertRaises(ProcessLookupError):
                os.kill(pid, 0)

    def test_approval_and_activity_without_monitor(self):
        self.env["DOGO_FEATURE_MONITOR"] = "0"
        self.configured()
        self.assertEqual(self.request("/api/monitor")[0], 404)
        chat = self.new_conversation()
        auth = {"Authorization": "Bearer " + self.env["DOGO_WEB_ADMIN_TOKEN"]}
        events = self.base + chat.removesuffix("messages") + "events"
        with urlopen(Request(events, headers=auth), timeout=5) as stream:
            updates = (json.loads(line[5:])["progress"]["turns"]
                       for line in stream if line.startswith(b"data:"))
            self.assertEqual(next(updates), [])
            _, approval = self.pending({"change": {"op": "update", "text": "待处理"}}, chat=chat)
            task, = self.request("/api/activity")[1]["tasks"]
            self.assertTrue(task["pending"])
            self.assertTrue(any(turns and turns[0].get("command", {}).get("pending") for turns in updates))
        # 断开事件流不能取消审批，仍由原会话完成决定。
        self.assertEqual(self.request(approval, "POST", {"allow": False})[0], 204)
        self.wait_progress(chat, lambda p: not p["turns"])
        self.assertEqual(self.request("/api/activity")[1]["tasks"], [])
        self.assertNotIn("mcp_calls", self.server.state)

    def test_steering_supersedes_pending_approval_without_sending_mcp(self):
        self.configured()
        chat, approval = self.pending({"change": {"op": "update", "text": "old"}})
        self.server.state["model_output"] = lambda req: web.model_text("仅查阅")
        steer = approval.split("/commands/")[0] + "/steer"
        self.assertEqual(self.request(steer, "POST", {"message": "不要修改"})[0], 202)
        self.assertEqual(self.request(approval, "POST", {"allow": True})[0], 409)
        status = self.wait_progress(chat, lambda p: not p["turns"])
        self.assertIsNone(status["last_failure"])
        self.assertNotIn("mcp_calls", self.server.state)
        _, call, output, instruction = self.server.state["requests"][-1]["input"]
        self.assertEqual(output["call_id"], call["call_id"])
        self.assertIn("未执行", output["output"])
        self.assertEqual(json.loads(output["output"])["status"], "not_executed")
        run, = self.request(chat.removesuffix("messages") + "runs")[1]["runs"]
        tool, = [item for item in run["steps"] if item["name"] == self.name]
        self.assertEqual(tool["status"], "not_executed")
        self.assertEqual(instruction["content"], "不要修改")
        self.assertEqual(self.request(chat)[1]["messages"][-1]["content"], "仅查阅")

    def test_mcp_decision_is_bound_to_one_request_and_original_connection(self):
        self.configured()
        for operation in ("reject", "revoke", "replace", "accept"):
            payload = {"change": {"op": "update", "text": "unlogged-" + operation}}
            chat, url = self.pending(payload)
            self.assertEqual(self.request(url, "POST", {"allow": True, "scope": "project"})[0], 400)
            self.assertEqual(self.request(url, "POST", {"allow": True, "scope": "workspace"})[0], 409)
            self.assertGreaterEqual(self.request(url, "POST", {"allow": True, "arguments": {}})[0], 400)
            path, server = self.binding("remote")
            if operation == "revoke":
                self.assertEqual(self.request(path + "/tools", "PATCH", {
                    "revision": server["revision"], "tools": {self.name: False}})[0], 200)
            elif operation == "replace":
                self.assertEqual(self.request(path, "DELETE")[0], 200)
                self.connect_test_tools({"notes": True}, None, cap=1)
            self.assertEqual(self.request(url, "POST", {"allow": operation != "reject"})[0], 204)
            self.assertEqual(self.request(url, "POST", {"allow": True})[0], 409)
            self.wait_progress(chat, lambda p: not p["turns"])
            output = self.server.state["requests"][-1]["input"][-1]
            self.assertEqual(output["call_id"], "modify-id")
            run, = self.request(chat.removesuffix("messages") + "runs")[1]["runs"]
            step, = [s for s in run["steps"] if s["name"] == self.name]
            self.assertNotIn("unlogged-", step["detail"])
            self.assertEqual(json.loads(step["detail"])["policy"]["rule"], "modify")
            if operation == "accept":
                self.assertEqual(output["output"], "HTTP-TEST-RESULT")
                self.assertEqual(step["status"], "completed")
                self.assertEqual(self.server.state["mcp_calls"], [{"name": "notes", "arguments": payload}])
            else:
                self.assertIn("error", json.loads(output["output"]))
                self.assertEqual(step["status"], "not_executed")
                self.assertEqual(json.loads(output["output"])["status"], step["status"])
                self.assertNotIn("mcp_calls", self.server.state)
            if operation == "revoke":
                self.grant_all("remote")

    def test_retry_after_lost_write_requires_fresh_approval(self):
        """断线保护仅限原参数。嵌套值变化可写，换键序和调用 ID 仍需确认原操作。"""
        self.stop_app()
        self.env["DOGO_WEB_ADMIN_TOKEN"] = "local-policy-" + "z" * 40
        self.start_app()
        entered, release = threading.Event(), threading.Event()
        original = {"id": 7, "change": {"op": "update", "lines": [{"text": "first"}]}}
        other = {"id": 7, "change": {"op": "update", "lines": [{"text": "other"}]}}
        reordered = {"change": {"lines": [{"text": "first"}], "op": "update"}, "id": 7}
        # 原调用断线，其他写入成功后原调用仍需审批。审批并成功后相同请求正常执行。
        writes = [original, other, reordered, original]

        def tool(name):
            entered.set()
            self.assertTrue(release.wait(8))
            return {"content": [{"type": "text", "text": "updated"}]}

        def model(req):
            results = [m for m in req["input"] if m.get("type") == "function_call_output"]
            if len(results) < len(writes):
                return web.model_call(self.name, f"write-{len(results)}", json.dumps(writes[len(results)]))
            return web.model_text()

        self.connect_test_tools({"notes": False}, tool)
        self.server.state["model_output"] = model
        chat = self.new_conversation()
        path = chat.removesuffix("messages") + "turns"
        self.assertEqual(self.request(path, "POST", {"message": "更新笔记"})[0], 202)
        try:
            self.assertTrue(entered.wait(5))
            self.assertEqual(self.request(self.binding("remote")[0] + "/reconnect", "POST")[0], 200)
        finally:
            release.set()
        status = self.wait_progress(chat, lambda p: p["turns"] and p["turns"][0].get("command", {}).get("pending"))
        turn, = status["turns"]
        card = turn["command"]
        self.assertTrue(card["once"])
        self.assertIn("未知", card["rule"])
        self.assertEqual(json.loads(card["arguments"]), original)
        self.assertEqual([call["arguments"] for call in self.server.state["mcp_calls"]], [original, other])
        approval = f'{path}/{turn["id"]}/commands/{card["id"]}'
        self.assertEqual(self.request(approval, "POST", {"allow": True})[0], 204)
        self.wait_progress(chat, lambda p: not p["turns"])
        self.assertEqual([call["arguments"] for call in self.server.state["mcp_calls"]], writes)
        results = [m for m in self.server.state["requests"][-1]["input"]
                   if m.get("type") == "function_call_output"]
        self.assertEqual([m["call_id"] for m in results], [f"write-{i}" for i in range(len(writes))])
        self.assertEqual(json.loads(results[0]["output"])["status"], "unknown")
        self.assertEqual([m["output"] for m in results[1:]], ["updated"] * 3)

    def test_parallel_approvals_preserve_ids_and_results(self):
        self.configured()
        payloads = [{"change": {"op": "update", "text": text}} for text in ("first", "second")]

        def model(req):
            if req["input"][-1].get("role") == "user":
                return [web.model_call(self.name, f"edit-{i}", json.dumps(item))[0]
                        for i, item in enumerate(payloads)]
            return web.model_text()

        self.server.state["model_output"] = model
        chat = self.new_conversation()
        path = chat.removesuffix("messages") + "turns"
        self.assertEqual(self.request(path, "POST", {"message": "两份笔记"})[0], 202)
        previous = None
        for payload, allow in zip(payloads, (False, True)):
            progress = self.wait_progress(chat, lambda p: p["turns"] and
                                          p["turns"][0].get("command", {}).get("pending"))
            turn, = progress["turns"]
            card = turn["command"]
            self.assertNotEqual(previous, card["id"])
            self.assertEqual(json.loads(card["arguments"]), payload)
            self.assertNotIn("mcp_calls", self.server.state)
            previous = card["id"]
            url = f'{path}/{turn["id"]}/commands/{previous}'
            self.assertEqual(self.request(url, "POST", {"allow": allow})[0], 204)
        self.wait_progress(chat, lambda p: not p["turns"])
        self.assertEqual(self.server.state["mcp_calls"], [{"name": "notes", "arguments": payloads[1]}])
        first, second = self.server.state["requests"][-1]["input"][-2:]
        self.assertEqual([first["call_id"], second["call_id"]], ["edit-0", "edit-1"])
        self.assertIn("error", json.loads(first["output"]))
        self.assertEqual(second["output"], "HTTP-TEST-RESULT")

    @unittest.skipUnless(os.environ.get("DOGO_BROWSER_TESTS") == "1", "按需运行工具审批界面回归")
    def test_single_agent_approval_in_browser(self):
        public = Path(self.temp.name) / "public"
        web.build_web(public, profile="full")
        site = web.WebServer(0, public)
        self.addCleanup(site.server_close)
        origin = self.env["DOGO_WEB_ORIGINS"] = f"http://127.0.0.1:{site.server_port}"
        self.configured()
        payload = {"change": {"op": "update", "text": "<b>only-text</b>"}}
        chat, _ = self.pending(payload, "我会先核对笔记，再更新内容。")
        (public / "config.json").write_text(json.dumps({"apiBaseUrl": self.base + "/api"}))
        site.configure()
        threading.Thread(target=site.serve_forever, daemon=True).start()
        self.addCleanup(site.shutdown)
        subprocess.run(["node", str(web.ROOT / "apps/web/tests/tool_approval.cjs"),
                        origin + "/?conversation=" + chat.split("/")[-2], self.env["DOGO_WEB_ADMIN_TOKEN"]],
                       cwd=web.ROOT, check=True, timeout=35)
        self.wait_progress(chat, lambda p: not p["turns"])
        self.assertEqual(self.server.state["mcp_calls"], [{"name": "notes", "arguments": payload}])


if __name__ == "__main__":
    unittest.main()
