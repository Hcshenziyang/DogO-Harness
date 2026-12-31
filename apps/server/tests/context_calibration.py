"""用本地 Responses 模型验证单轮长任务的输入估算、整批整理和原始记录回读。"""
from contextlib import closing
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading

from minimal_acceptance import Model, backend, call, say, wait_for


GOAL = "核对全部记录，完成后回查第一条结果"


def reported_input(index):
    return 4000 + index * 180


class Scenario:
    def __init__(self, root, metered):
        self.database = (root / "state.db").as_uri() + "?mode=ro"
        self.metered = metered
        self.errors = []
        self.removed = []
        self.batches = []
        workspace = root / "ordinary"
        workspace.mkdir()
        for i in range(37 if metered else 20):
            # 每批含推理、两个并行读取和各自回执。短回执不会触发原有的单条预览。
            reasoning = dict(type="reasoning", id=f"rs-{i}", summary=[],
                             encrypted_content="A" * (20 * 1024 if metered else 256))
            requests, results = [], []
            for key in (f"{i}-a", f"{i}-b"):
                text = f"witness-{key}" + ("x" * 512 if not metered else "")
                (workspace / key).write_text(text)
                requests.append(call("read_file", key, path=key))
                results.append(dict(type="function_call_output", call_id=key, output=text))
            self.batches.append([reasoning, *requests, *results])

    def check_batches(self, messages, count, raw=False, after_recall=False):
        assert any(m.get("role") == "user" and m["content"] == GOAL for m in messages), "目标丢失"
        items = [m for m in messages if m["type"] != "message"]
        removed = count - len(items) // 5
        assert 0 <= removed <= count
        if count and not after_recall:
            assert removed < count, ("最近一批丢失", count)
        # 即使整理了早期输入，仍须完整保留最后一批，且不能留下孤立的推理、调用或回执。
        expected = [m for batch in self.batches[removed:count] for m in batch]
        assert items == expected, ("工具批次内容或顺序发生变化", count, removed)
        if raw or self.metered:
            assert removed == 0, ("意外裁剪原始记录或未超限的请求", count, removed)
        return removed

    def respond(self, body):
        items = body["input"]
        index = len(self.removed)
        count = len(self.batches)
        if index <= count:
            self.removed.append(self.check_batches(items, index))
            if index < count:
                output = self.batches[index][:3]
            else:
                if self.removed[-1]:
                    summary = "\n".join(m["content"] for m in items if m.get("role") == "assistant")
                    assert "recall_history" in summary and "[5]" in summary and "[6]" in summary
                    assert "witness-0-" not in summary
                # 成功提交后断点会被清理，趁本次 HTTP 请求未返回核对临时库中的原始内容。
                with closing(sqlite3.connect(self.database, uri=True)) as db:
                    saved, = db.execute("SELECT exchange FROM run_checkpoints").fetchone()
                self.check_batches(json.loads(saved), count, raw=True)
                # 第一条用户记录后是推理、两条调用，因此第一条回执的原始编号是 5。
                output = [call("recall_history", "verify", record=5)]
        else:
            assert index == count + 1
            request, result = items[-2:]
            assert request["type"] == "function_call" and request["call_id"] == "verify"
            assert result["type"] == "function_call_output" and result["call_id"] == "verify"
            recalled = json.loads(result["output"])
            assert recalled["record"] == 5 and recalled["text"] == self.batches[0][3]["output"]
            self.removed.append(self.check_batches(items[:-2], count, after_recall=True))
            output = say("全部核对完成")
        response = {"output": output}
        if self.metered:
            tokens = reported_input(index)
            response["usage"] = dict(input_tokens=tokens, output_tokens=100, total_tokens=tokens + 100)
        return response


def check(binary, root, server, metered):
    server.scenario = scenario = Scenario(root, metered)
    env = dict(DOGO_REMOTE_CONTEXT_TOKENS="256000" if metered else "8192")
    with backend(binary, root, server.server_port, "minimal", model_env=env) as (_, send):
        tools = f"agents/{send('agents')['default_agent_id']}/tools"
        send(tools, "PUT", dict(send(tools), read_file=True))
        chat = "conversations/" + str(send("conversations", "POST")["id"])
        send(chat + "/turns", "POST", dict(message=GOAL))
        wait_for(send, chat, lambda progress: not progress["turns"], timeout=45)
        assert not scenario.errors, scenario.errors
        run, = send(chat + "/runs?limit=200")["runs"]
        assert run["status"] == "succeeded", (run["status"], run["error"], len(scenario.removed))
        assert send(chat + "/messages")["messages"][-1]["content"] == "全部核对完成"
        models = [step for step in run["steps"] if step["kind"] == "model"]
        assert len(models) == len(scenario.removed) == len(scenario.batches) + 2
        details = [json.loads(step["detail"]) for step in models]
        assert [d["compacted_batches"] for d in details] == scenario.removed
        assert all(d["estimated_tokens"] < d["resources"]["context_limit"] for d in details)
        if metered:
            assert not any(step["name"] == "context_fallback" for step in run["steps"])
            assert details[0]["calibrated_input_tokens"] is None
            for index, detail in enumerate(details[1:]):
                previous = reported_input(index)
                assert models[index]["usage"]["input"] == previous
                assert detail["calibrated_input_tokens"] == previous, detail
                growth = detail["input_bytes"] - details[index]["input_bytes"]
                if index < len(scenario.batches):
                    growth -= len(scenario.batches[index][0]["encrypted_content"])
                assert growth > 0 and detail["estimated_tokens"] == previous + (growth + 2) // 3, detail
            # 最后一次完整读入包含超过 37 * 20 KiB 的加密推理，按字节除三必然误报。
            last = details[-2]
            assert last["input_bytes"] > last["resources"]["context_limit"] * 3
        else:
            assert all(d["calibrated_input_tokens"] is None for d in details)
            assert scenario.removed[-2] > 0, scenario.removed
            assert any(step["name"] == "context_fallback" and step["status"] == "completed"
                       for step in run["steps"])
        print("PASS", "usage calibration" if metered else "single-turn batch compaction",
              len(models), "requests, removed", scenario.removed[-2], "batches")


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for metered in (True, False):
                with tempfile.TemporaryDirectory(prefix="dogo-context-") as temp:
                    check(Path(sys.argv[1]).resolve(), Path(temp).resolve(), server, metered)
        finally:
            server.shutdown()
