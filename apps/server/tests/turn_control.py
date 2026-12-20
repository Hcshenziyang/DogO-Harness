"""在可控的模型和工具边界上测试引导、取消、恢复与队列隔离。"""
import json
import os
from pathlib import Path
import subprocess
import threading
import unittest

import web_flow as web


class TurnControl(web.WebFixture):
    def managed(self):
        self.stop_app()
        self.env["DOGO_WEB_ADMIN_TOKEN"] = "local-turns-" + "t" * 40
        self.start_app()

    def request(self, path, method="GET", body=None, headers=None):
        token = self.env.get("DOGO_WEB_ADMIN_TOKEN")
        if token and headers is None:
            headers = {"Authorization": "Bearer " + token}
        return super().request(path, method, body, headers)

    def begin(self, text):
        chat = self.new_conversation()
        turns = chat.removesuffix("messages") + "turns"
        status, receipt = self.request(turns, "POST", {"message": text})
        self.assertEqual(status, 202)
        return chat, turns + "/" + str(receipt["run_id"])

    def finish(self, chat):
        progress = self.wait_progress(chat, lambda p: not p["turns"])
        self.assertIsNone(progress["last_failure"])
        return self.request(chat)[1]["messages"]

    def gate(self):
        release = threading.Event()
        self.addCleanup(release.set)
        return release

    def test_default_workspace_is_pinned_for_undo_and_cannot_access_another_root(self):
        self.managed()
        root = Path(self.env["DOGO_DEFAULT_WORKSPACE"])
        project = self.create_project("project", self.temp.name)
        spaces = self.request(f"/api/projects/{project['id']}/workspaces")[1]["workspaces"]
        chat = self.new_conversation()
        tools = "/api/agents/1/tools"
        policy = self.request(tools)[1]
        self.assertEqual(self.request(tools, "PUT", dict(policy, read_file=True, write_file=True))[0], 200)
        # 普通会话不能指定另一个项目的目录 ID。
        self.assertEqual(self.request(chat, "POST", dict(message="bad", workspace_id=spaces[0]["id"]))[0], 400)
        self.invoke_tools(1, [("write_file", dict(path="draft", content="content"))], chat)
        self.assertEqual((root / "draft").read_text(), "content")
        runs = chat.removesuffix("messages") + "runs"
        run, = self.request(runs)[1]["runs"]
        self.assertIsNotNone(run["workspace_id"])
        self.assertNotEqual(run["workspace_id"], spaces[0]["id"])
        path = f"{runs}/{run['id']}/changes"
        file, = self.request(path)[1]["changes"]
        undo = dict(files=[dict(id=file["id"], revision=file["revision"], keep=[])])
        self.stop_app()
        self.env["DOGO_DEFAULT_WORKSPACE"] = str(root.parent / "changed")
        self.start_app()
        self.assertEqual(self.request(path, "POST", undo)[0], 409)
        self.assertEqual((root / "draft").read_text(), "content")
        self.stop_app()
        self.env["DOGO_DEFAULT_WORKSPACE"] = str(root)
        self.start_app()
        self.assertEqual(self.request(path, "POST", undo), (200, {"updated": 1}))
        self.assertFalse((root / "draft").exists())

    def test_final_answer_is_superseded_and_followup_remains_queued(self):
        release = self.gate()
        state = self.server.state
        state["stream_reply"] = lambda req: ("原答复", release) if req["input"][-1].get("content") == "整个项目" else None
        state["model_output"] = lambda req: web.model_text("已按补充要求处理")
        chat, turn = self.begin("整个项目")
        turns = turn.rsplit("/", 1)[0]
        self.wait_progress(chat, lambda p: p["turns"][0].get("partial") == "原答复")
        queued = self.request(turns, "POST", {"message": "下一轮"})[1]["run_id"]
        body = {"message": "只看登录模块", "request_id": "change-1"}
        url = turn + "/steer"
        other = self.new_conversation().removesuffix("messages")
        self.assertEqual(self.request(other + "turns/" + turn.split("/")[-1] + "/steer", "POST", body)[0], 409)
        self.assertEqual(self.request(f"{turns}/{queued}/steer", "POST", body)[0], 409)
        for invalid in ({"message": "  "}, dict(body, request_id="!"), dict(body, agent_id=1)):
            self.assertIn(self.request(url, "POST", invalid)[0], (400, 422))
        for duplicate in (False, True):
            code, receipt = self.request(url, "POST", body)
            self.assertEqual((code, receipt), (202, {"run_id": int(turn.split("/")[-1]), "duplicate": duplicate}))
        self.assertEqual(self.request(url, "POST", dict(body, message="改掉所有文件"))[0], 409)
        self.assertEqual(self.request(url, "POST", {"message": "仅分析"})[0], 202)
        head, tail = self.request(chat)[1]["progress"]["turns"]
        self.assertEqual([s["message"] for s in head["steering"]], ["只看登录模块", "仅分析"])
        self.assertTrue(all(s["pending"] for s in head["steering"]))
        self.assertEqual(tail["id"], queued)
        self.assertFalse(tail["can_steer"])
        release.set()
        saved = self.finish(chat)
        self.assertEqual([m["content"] for m in saved], ["整个项目", "只看登录模块", "仅分析", "已按补充要求处理", "下一轮", "已按补充要求处理"])
        self.assertEqual([m.get("steering") for m in saved[1:3]], ["applied", "applied"])
        first, redirected, following = state["requests"]
        self.assertEqual([m["content"] for m in redirected["input"]], ["整个项目", "只看登录模块", "仅分析"])
        self.assertEqual(following["input"][-2], web.model_text("已按补充要求处理")[0])
        self.assertEqual(following["input"][-1]["content"], "下一轮")
        self.assertNotIn("dogo_steer", json.dumps(state["requests"]))
        self.assertEqual(self.request(url, "POST", {"message": "过期"})[0], 409)
        self.assertTrue(self.request(url, "POST", body)[1]["duplicate"])
        page = self.request(chat + "?limit=1")[1]
        self.assertEqual(page["messages"], saved[-2:])
        self.assertEqual(self.request(chat + "?limit=1&before=" + str(page["earlier"]))[1]["messages"], saved[:-2])

    def test_superseded_model_cannot_start_tools(self):
        entered, release = threading.Event(), self.gate()
        def model(req):
            if req["input"][-1].get("content") == "更新":
                entered.set()
                release.wait(10)
                return web.model_call("mcp__remote__write", "old")
            return web.model_text("只读")
        self.connect_test_tools({"write": False}, None)
        self.server.state["model_output"] = model
        chat, turn = self.begin("更新")
        self.assertTrue(entered.wait(5))
        self.assertEqual(self.request(turn + "/steer", "POST", {"message": "只读"})[0], 202)
        release.set()
        self.assertEqual(self.finish(chat)[-1]["content"], "只读")
        self.assertNotIn("mcp_calls", self.server.state)
        self.assertEqual(len(self.server.state["requests"]), 2)

    def test_steering_during_a_tool_preserves_call_pairs(self):
        entered, release = threading.Event(), self.gate()
        def read(_):
            entered.set()
            release.wait(10)
            return {"content": [{"type": "text", "text": "原文"}]}
        self.connect_test_tools({"read": True, "write": False}, read)
        def model(req):
            if req["input"][-1].get("content") == "先读":
                return (web.model_call("mcp__remote__read", "call-read")
                        + web.model_call("mcp__remote__write", "call-write"))
            return web.model_text("精简总结")
        self.server.state["model_output"] = model
        chat, turn = self.begin("先读")
        self.assertTrue(entered.wait(5))
        self.assertEqual(self.request(turn + "/steer", "POST", {"message": "只要一句"})[0], 202)
        release.set()
        self.assertEqual([m["content"] for m in self.finish(chat)], ["先读", "只要一句", "精简总结"])
        question, call, write, result, skipped, guidance = self.server.state["requests"][-1]["input"]
        self.assertEqual(write["call_id"], skipped["call_id"])
        self.assertEqual(json.loads(skipped["output"])["status"], "not_executed")
        self.assertEqual([c["name"] for c in self.server.state["mcp_calls"]], ["read"])
        self.assertEqual(call["call_id"], result["call_id"])
        self.assertEqual(result["type"], "function_call_output")
        self.assertEqual(guidance, {"type": "message", "role": "user", "content": "只要一句"})

    def test_stop_while_tool_is_running_keeps_only_the_public_preamble(self):
        entered, release = threading.Event(), self.gate()
        def tool(_):
            entered.set()
            release.wait(10)
            return {"content": [{"type": "text", "text": "内部工具结果"}]}
        self.connect_test_tools({"query": True}, tool)
        ready = self.gate()
        ready.set()
        self.server.state["stream_reply"] = lambda req: (
            "正在查看文件", ready, *web.model_call("mcp__remote__query", "private-call"))
        chat, turn = self.begin("检查")
        self.assertTrue(entered.wait(5))
        self.assertEqual(self.request(turn, "DELETE")[0], 204)
        saved = self.finish(chat)
        release.set()
        self.assertEqual([m["content"] for m in saved], ["检查", "正在查看文件"])
        self.assertEqual(saved[1]["status"], "cancelled")
        self.assertNotIn("private-call", json.dumps(saved))

    def test_continue_after_stop_before_first_token(self):
        """即便停止时没有任何回复，普通的「继续」也要带上前一条提问。"""
        entered, release = threading.Event(), self.gate()
        question = "你刚才调用了什么工具去查时间的？"
        def model(req):
            if req["input"][-1]["content"] == question:
                entered.set()
                release.wait(10)
                return web.model_text("已丢弃的回复")
            return web.model_text("继续回答")
        self.server.state["model_output"] = model
        chat, turn = self.begin(question)
        self.assertTrue(entered.wait(5))
        self.assertEqual(self.request(turn, "DELETE")[0], 204)
        stopped = self.finish(chat)
        release.set()
        self.assertEqual(stopped[-1]["status"], "cancelled")
        self.assertEqual(stopped[-1]["content"], "")
        self.assertEqual(self.request(chat, "POST", {"message": "继续"})[0], 200)
        _, following = self.server.state["requests"]
        original, marker, current = following["input"]
        self.assertEqual((original["role"], original["content"]), ("user", question))
        self.assertEqual(marker["role"], "assistant")
        self.assertIn("用户", marker["content"])
        self.assertIn("中断", marker["content"])
        self.assertNotIn("已丢弃的回复", marker["content"])
        self.assertEqual((current["role"], current["content"]), ("user", "继续"))
        self.assertEqual(self.finish(chat)[:2], stopped)

    def test_followup_after_restart_keeps_tool_result_partial_and_pending_steering(self):
        """通过普通消息接着聊，保留已知结果和未应用的要求，不能重新执行旧工具。"""
        state, release = self.server.state, self.gate()
        self.connect_test_tools({"read": True}, None)
        state["model_output"] = lambda req: web.model_call("mcp__remote__read", "read-once")
        state["stream_reply"] = lambda req: (
            ("读到的第一段", release) if req["input"][-1].get("type") == "function_call_output" else None)
        chat, turn = self.begin("读取文档")
        self.wait_progress(chat, lambda p: p["turns"][0].get("partial") == "读到的第一段")
        self.assertEqual(self.request(turn + "/steer", "POST", {"message": "只看开头"})[0], 202)
        self.assertEqual(self.request(turn, "DELETE")[0], 204)
        stopped = self.finish(chat)
        release.set()
        self.stop_app()
        self.start_app()
        del state["stream_reply"]
        state["model_output"] = lambda req: web.model_text("第一段摘要")
        self.assertEqual(self.request(chat, "POST", {"message": "接着总结一下"})[0], 200)
        _, before_stop, following = state["requests"]
        history = following["input"]
        self.assertEqual([m["content"] for m in history if m.get("role") == "user"],
                         ["读取文档", "只看开头", "接着总结一下"])
        pair = [m for m in history if m.get("call_id") == "read-once"]
        self.assertEqual(pair, before_stop["input"][-2:])
        self.assertEqual(pair[1]["output"], "HTTP-TEST-RESULT")
        self.assertEqual(len(state["mcp_calls"]), 1)
        marker = history[-2]
        self.assertEqual(marker["role"], "assistant")
        self.assertIn("读到的第一段", marker["content"])
        self.assertIn("中断", marker["content"])
        self.assertIn("最后 1 条补充指令当时尚未生效", marker["content"])
        for m in history:
            self.assertTrue({"dogo_steer", "pending", "stopped_run"}.isdisjoint(m), m)
        saved = self.finish(chat)
        self.assertEqual(saved[:-2], stopped)
        self.assertEqual([m["content"] for m in saved[-2:]], ["接着总结一下", "第一段摘要"])
        # 切换助手仍能看到中断过的对话，但不应收到另一个助手的原始工具数据。
        status, other = self.request("/api/agents", "POST", {"name": "复核", "model": "model"})
        self.assertEqual(status, 200, other)
        self.assertEqual(self.request(chat, "POST", {"message": "复核一下", "agent_id": other["id"]})[0], 200)
        shared = json.dumps(state["requests"][-1]["input"], ensure_ascii=False)
        self.assertEqual(shared.count("读到的第一段"), 1)
        self.assertNotIn("read-once", shared)
        self.assertNotIn("HTTP-TEST-RESULT", shared)

    def test_stop_and_resume_replace_the_stopped_snapshot_once(self):
        self.managed()
        release = self.gate()
        state = self.server.state
        state["stream_reply"] = lambda req: ("第一段\n第二段", release) if req["input"][-1].get("content") == "原问题" else None
        state["model_output"] = lambda req: web.model_text("恢复完成")
        chat, turn = self.begin("原问题")
        self.wait_progress(chat, lambda p: p["turns"][0].get("partial") == "第一段\n第二段")
        self.assertEqual(self.request(turn + "/steer", "POST", {"message": "保留一段"})[0], 202)
        self.assertEqual(self.request(turn, "DELETE")[0], 204)
        saved = self.finish(chat)
        release.set()
        self.assertEqual([m["content"] for m in saved], ["原问题", "保留一段", "第一段\n第二段"])
        self.assertEqual(saved[1]["steering"], "unapplied")
        self.assertEqual(saved[2]["status"], "cancelled")
        self.assertEqual(self.request(turn + "/steer", "POST", {"message": "太迟"})[0], 409)
        self.stop_app()
        self.start_app()
        snapshot = self.request(chat + "?limit=1")[1]
        self.assertEqual(snapshot["messages"], saved)
        self.assertEqual(snapshot["conversation"]["title"], "原问题")
        self.assertNotIn("earlier", snapshot)
        self.assertEqual(self.request(turn.replace("/turns/", "/runs/") + "/resume", "POST", {})[0], 202)
        saved = self.finish(chat)
        self.assertEqual([m["content"] for m in saved], ["原问题", "保留一段", "恢复完成"])
        self.assertEqual([m["content"] for m in state["requests"][-1]["input"]], ["原问题", "保留一段"])
        self.assertEqual(saved[1]["steering"], "applied")
        self.assertNotIn("status", saved[-1])
        self.assertEqual(self.request(chat.removesuffix("/messages"), "DELETE")[0], 204)

    def test_restored_checkpoint_never_repeats_steering_or_a_completed_tool(self):
        self.managed()
        state = self.server.state
        first, last = self.gate(), self.gate()
        def stream(req):
            item = req["input"][-1]
            if item.get("content") == "任务":
                return ("初稿", first)
            if item.get("type") == "function_call_output":
                return ("读取后回答", last)
        state["stream_reply"] = stream
        state["model_output"] = lambda req: web.model_call("mcp__remote__read", "once")
        self.connect_test_tools({"read": True}, None)
        chat, turn = self.begin("任务")
        self.wait_progress(chat, lambda p: p["turns"][0].get("partial") == "初稿")
        self.assertEqual(self.request(turn + "/steer", "POST", {"message": "先读取"})[0], 202)
        first.set()
        self.wait_progress(chat, lambda p: p["turns"][0].get("partial") == "读取后回答")
        self.assertEqual(self.request(turn, "DELETE")[0], 204)
        saved = self.finish(chat)
        self.assertEqual(saved[1]["steering"], "applied")
        self.assertEqual(saved[-1]["content"], "读取后回答")
        last.set()
        self.stop_app()
        self.start_app()
        del state["stream_reply"]
        state["model_output"] = lambda req: web.model_text("已恢复")
        self.assertEqual(self.request(turn.replace("/turns/", "/runs/") + "/resume", "POST", {})[0], 202)
        self.assertEqual([m["content"] for m in self.finish(chat)], ["任务", "先读取", "已恢复"])
        self.assertEqual(len(state["mcp_calls"]), 1)
        self.assertEqual([m.get("content") for m in state["requests"][-1]["input"] if m.get("role") == "user"], ["任务", "先读取"])

    def test_failed_resume_does_not_delete_stopped_snapshot(self):
        self.managed()
        release = self.gate()
        state = self.server.state
        state["stream_reply"] = lambda req: ("保留的片段", release)
        chat, turn = self.begin("保留原文")
        self.wait_progress(chat, lambda p: p["turns"][0].get("partial"))
        self.assertEqual(self.request(turn, "DELETE")[0], 204)
        saved = self.finish(chat)
        release.set()
        del state["stream_reply"]
        state["model_output"] = lambda req: []
        resume = turn.replace("/turns/", "/runs/") + "/resume"
        self.assertEqual(self.request(resume, "POST", {})[0], 202)
        self.assertTrue(self.wait_progress(chat, lambda p: not p["turns"])["last_failure"])
        self.assertEqual(self.request(chat)[1]["messages"], saved)
        state["model_output"] = lambda req: web.model_text("最终答案")
        self.assertEqual(self.request(resume, "POST", {})[0], 202)
        self.assertEqual([m["content"] for m in self.finish(chat)], ["保留原文", "最终答案"])
        self.assertNotIn("earlier", self.request(chat + "?limit=1")[1])

    def test_pause_then_resume_applies_pending_steering_once(self):
        self.managed()
        release = self.gate()
        state = self.server.state
        state["stream_reply"] = lambda req: ("过期正文", release)
        chat, turn = self.begin("分析")
        self.wait_progress(chat, lambda p: p["turns"][0].get("partial"))
        control = turn.replace("/turns/", "/runs/")
        self.assertEqual(self.request(turn + "/steer", "POST", {"message": "缩小范围"})[0], 202)
        self.assertEqual(self.request(control + "/pause", "POST", {})[0], 202)
        self.assertFalse(self.request(chat)[1]["progress"]["turns"][0]["can_steer"])
        self.assertTrue(self.request(chat)[1]["progress"]["turns"][0]["pausing"])
        self.assertEqual(self.request(turn + "/steer", "POST", {"message": "已暂停"})[0], 409)
        release.set()
        self.assertIsNone(self.wait_progress(chat, lambda p: not p["turns"])["last_failure"])
        paused = self.request(chat)[1]["paused"]
        self.assertEqual((paused["id"], paused["message"], paused["unknown"]), (int(turn.split("/")[-1]), "分析", False))
        self.assertIsNone(self.request(chat.removesuffix("messages") + "runs")[1]["runs"][-1]["error"])
        del state["stream_reply"]
        state["model_output"] = lambda req: web.model_text("继续")
        self.assertEqual(self.request(control + "/resume", "POST", {})[0], 202)
        self.assertEqual([m["content"] for m in self.finish(chat)], ["分析", "缩小范围", "继续"])
        self.assertEqual([m["content"] for m in state["requests"][-1]["input"]], ["分析", "缩小范围"])

    def test_pause_request_does_not_hide_a_model_protocol_error(self):
        self.managed()
        entered, release = self.gate(), self.gate()
        def model(_):
            entered.set()
            self.assertTrue(release.wait(6))
            return web.model_call("read_file", "same") * 2
        self.server.state["model_output"] = model
        chat, turn = self.begin("检查暂停与模型失败同时发生")
        self.assertTrue(entered.wait(5))
        self.assertEqual(self.request(turn.replace("/turns/", "/runs/") + "/pause", "POST", {})[0], 202)
        release.set()
        progress = self.wait_progress(chat, lambda p: not p["turns"])
        self.assertTrue(progress["last_failure"])
        self.assertNotIn("paused", self.request(chat)[1])
        self.assertEqual(self.request(chat.removesuffix("messages") + "runs")[1]["runs"][-1]["status"], "failed")

    def test_progress_note_survives_model_step_and_trace_stays_in_conversation(self):
        self.managed()
        self.connect_test_tools({"read": True}, None)
        state, release = self.server.state, self.gate()
        note = "正在核对查询结果。"
        state["model_output"] = lambda req: web.model_text(note) + web.model_call("mcp__remote__read", "first")
        state["stream_reply"] = lambda req: (
            ("查完了", release) if req["input"][-1].get("type") == "function_call_output" else None)
        chat, turn = self.begin("查资料")
        progress = self.wait_progress(chat, lambda p: p["turns"][0].get("partial") == "查完了")
        current = progress["turns"][0]
        self.assertEqual(current["commentary"], note)
        self.assertEqual(current["activity"]["kind"], "model")
        self.assertIn("随工具调用", state["requests"][0]["instructions"])
        query = "runs?run_id=" + turn.split("/")[-1]
        trace, = self.request(chat.removesuffix("messages") + query)[1]["runs"]
        self.assertEqual([s["kind"] for s in trace["steps"]], ["model", "tool", "model"])
        self.assertEqual(trace["steps"][0]["offset_ms"], 0)
        self.assertTrue(all(step["span_ms"] >= 0 for step in trace["steps"]))
        other = self.new_conversation()
        self.assertFalse(self.request(other.removesuffix("messages") + query)[1]["runs"])
        release.set()
        self.assertEqual([m["content"] for m in self.finish(chat)], ["查资料", "查完了"])
        self.assertEqual(len(state["requests"]), 2)

    def test_long_turn_keeps_tools_steering_and_metering(self):
        """逐行读取超过 64 次，在同一回合补充要求，并核对所有已完成请求的用量。"""
        self.managed()
        lines = 65
        root = Path(self.env["DOGO_DEFAULT_WORKSPACE"])
        root.mkdir(exist_ok=True)
        (root / "source.txt").write_text("".join(f"item-{n}\n" for n in range(1, lines + 1)))
        tools = "/api/agents/1/tools"
        policy = self.request(tools)[1]
        self.assertEqual(self.request(tools, "PUT", dict(policy, read_file=True))[0], 200)

        release = self.gate()
        state = self.server.state

        def model(req):
            n = len(state["requests"])
            if n <= lines:
                args = dict(path="source.txt", start_line=n, end_line=n)
                return web.model_call("read_file", f"line-{n}", json.dumps(args))
            return web.model_text("已概括")

        state["model_output"] = model
        state["stream_reply"] = lambda req: ("初稿", release) if len(state["requests"]) == lines + 1 else None
        chat, turn = self.begin("逐行读取")
        progress = self.wait_progress(chat, lambda p: not p["turns"] or p["turns"][0].get("partial"))
        self.assertIsNone(progress["last_failure"])
        self.assertTrue(progress["turns"][0]["can_steer"])
        self.assertIn(f"item-{lines}", state["requests"][-1]["input"][-1]["output"])
        self.assertEqual(self.request(turn + "/steer", "POST", {"message": "只概括"})[0], 202)
        release.set()
        self.assertEqual([m["content"] for m in self.finish(chat)], ["逐行读取", "只概括", "已概括"])
        self.assertEqual(state["requests"][-1]["input"][-1]["content"], "只概括")
        run, = self.request(chat.removesuffix("messages") + "runs")[1]["runs"]
        self.assertEqual(sum(s["name"] == "read_file" and s["status"] == "completed" for s in run["steps"]), lines)
        meters = [s["usage"] for s in run["steps"] if s["kind"] == "model"]
        self.assertEqual(len(meters), lines + 2)
        self.assertTrue(all(m["estimated"] and m["tokens"] > 0 for m in meters))
        usage, = self.request("/api/usage")[1]["usage"]
        self.assertEqual(usage["requests"], len(meters))
        self.assertEqual(usage["tokens"], sum(m["tokens"] for m in meters))

    @unittest.skipUnless(os.environ.get("DOGO_BROWSER_TESTS") == "1", "按需运行 Playwright 浏览器回归")
    def test_browser_controls(self):
        public = Path(self.temp.name) / "public"
        web.build_web(public, profile="full")
        site = web.WebServer(0, public)
        self.addCleanup(site.server_close)
        origin = f"http://127.0.0.1:{site.server_port}"
        self.stop_app()
        self.env["DOGO_WEB_ORIGINS"] = origin
        self.start_app()
        (public / "config.json").write_text(json.dumps({"apiBaseUrl": self.base + "/api"}))
        site.configure()
        threading.Thread(target=site.serve_forever, daemon=True).start()
        self.addCleanup(site.shutdown)
        chat = self.new_conversation()
        release = self.gate()
        def model(req):
            text = req["input"][-1]["content"]
            if text == "检查项目":
                self.wait_progress(chat, lambda p: len(p["turns"]) == 2 and p["turns"][0].get("steering"))
                return web.model_text("过期答案")
            return web.model_text("已处理" + text)
        self.server.state["model_output"] = model
        self.server.state["stream_reply"] = lambda req: ("未完成的正文", release) if req["input"][-1]["content"] == "试试停止" else None
        subprocess.run(["node", str(web.ROOT / "apps/web/tests/turn_control.cjs"),
                        origin + "/?conversation=" + chat.split("/")[-2]], cwd=web.ROOT, check=True, timeout=40)
        self.assertEqual([m["content"] for m in self.finish(chat)],
                         ["检查项目", "只查登录", "已处理只查登录", "继续", "已处理继续", "试试停止", "未完成的正文"])


if __name__ == "__main__":
    unittest.main()
