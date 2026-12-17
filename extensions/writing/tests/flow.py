"""Run both bundled workflows against the server with a deterministic model."""
from pathlib import Path
import json
import sys
import tempfile

writing = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(writing.parents[1] / "apps/server/tests"))
from hybrid_flow import Hybrid, hybrid_session
from parallel_flow import call, say


class Writing(Hybrid):
    def answer(self, body):
        if self.mode == "bundled-noop" and "改稿编辑" in body.get("instructions", ""):
            return say("声称已经修改，但没有写文件")
        tools = {tool["name"] for tool in body.get("tools", [])}
        last = body["input"][-1]
        if self.mode == "bounds" and "write_file" in tools:
            if last.get("call_id"):
                _, expected = self.probes.pop(0)
                assert json.loads(last["output"])["check_passed"] == expected, last
            if not self.probes:
                return say("WRITER_ONLY")
            return [call("write_file", f"sample-{len(self.probes)}", path="正文.md", content=self.probes[0][0])]
        return template_reply(body, tools, last)


def template_reply(body, tools, last):
    """Exercise actual bundled files and counts with deterministic data, without judging prose."""
    instructions = body.get("instructions", "")
    temporary = "独立临时助手" in instructions
    path = "正文.md"
    if temporary and not tools:
        return say("PLANNING_ONLY")
    if "write_file" in tools:
        if last.get("call_id") == "save":
            assert json.loads(last["output"])["check_passed"]
            return say("WRITER_ONLY")
        if "开篇作者" in instructions:
            return [call("write_file", "save", path=path, content="# 初稿\n第一场景校验\n"+"甲"*1100+"\n开场结束")]
        if last.get("call_id") != "base":
            return [call("read_file", "base", path=path)]
        changes = {
            "中段作者": ("开场结束", "开场结束\n"+"乙"*1000+"\n中段结束"),
            "收尾作者": ("中段结束", "中段结束\n"+"丙"*1100+"\n最后一段"),
            "文字编辑": ("# 初稿", "# 编辑稿"),
            "改稿编辑": ("最后一段", "改稿完成"),
        }
        before, after = next(edit for role, edit in changes.items() if role in instructions)
        assert before in last["output"]
        return [call("edit_file", "save", path=path, old_text=before, new_text=after)]
    if temporary:
        assert "WRITER_ONLY" not in str(body) and "PLANNING_ONLY" not in str(body)
    if "review_changes" in tools:
        assert last.get("call_id") == "inspect" and last["output"].startswith("# ")
        return [call("review_changes", "signoff", verdict="approve", summary="DELIVERED")]
    assert "read_file" in tools
    return [call("read_file", "inspect", path=path)]


def run(binary):
    fixture = Writing()
    templates = binary.parent.parent / "Resources/templates" if binary.parent.name == "MacOS" else writing
    with tempfile.TemporaryDirectory() as tmp:
        with hybrid_session(binary, Path(tmp).resolve(), fixture) as session:
            root, api, setup, chat, wait, skill, _ = session
            setup()
            output = root / "正文.md"
            boundaries = []
            for key, count, ending in [("novel-chapter", 8, "最后一段"), ("novel-revise", 3, "改稿完成")]:
                template = templates / key / "SKILL.md"
                skill(key, template.read_text().replace("\n", "\r\n"))
                route = chat()
                api(route+"/turns", "POST", dict(message=f"${key} 验证交付"))
                page = wait(route)
                run = api(route+"/runs")["runs"][-1]
                assert run["status"] == "succeeded", (run.get("error"), fixture.errors)
                assert page["messages"][0]["collaboration"]["done"] == count
                assert page["messages"][-1]["content"] == "DELIVERED"
                names = [s["name"] for s in run["steps"] if s["status"] == "completed"]
                assert names.count("review_changes") == 3, names
                instructions = fixture.requests[-1]["instructions"]
                assert "dogo-workflow" not in instructions
                if key == "novel-chapter":
                    assert "核心助手负责最后核对" in instructions
                nodes = api(route+f'/runs/{run["id"]}/graph')["nodes"]
                assert nodes[-1]["dependencies"] == nodes[-2]["dependencies"]
                assert count - 2 in nodes[-1]["dependencies"]
                for node in nodes[-2:]:
                    stage = node["stage"]
                    assert stage["read_only"] and stage["temporary"]["independent_review"]
                    names = [s["name"] for s in node["history"][-1]["steps"] if s["kind"] in ("tool", "review")]
                    assert names == ["read_file", "review_changes"], names
                checks = [node["stage"]["check"] for node in nodes[:-2] if node["stage"].get("check")]
                assert checks[-1]["review_revisions"] == 2
                limits = [1000, 2000, 3150, 3000] if count == 8 else [3000]
                assert len(checks) == len(limits)
                boundaries.extend(zip(checks, limits))
                text = output.read_text()
                assert text.startswith("# 编辑稿\n") and text.endswith(ending)
                assert [text.count(ch) for ch in "甲乙丙"] == [1100, 1000, 1100]
            print("PASS bundled 8-stage chapter and 3-stage revision with actual file checks and independent review")

            fixture.mode = "bundled-noop"
            route = chat()
            api(route+"/turns", "POST", dict(message="$novel-revise 请改指定一处"))
            wait(route)
            run = api(route+"/runs")["runs"][-1]
            assert run["status"] == "failed" and "基线相同" in run["error"], (run["status"], run.get("error"), fixture.errors)
            assert output.read_text() == text
            assert not any(step["name"] == "review_changes" for step in run["steps"])
            print("PASS unchanged revision rejected before independent review or writeback")

            # Probe the server with the checks it actually parsed from each template.
            fixture.mode = "bounds"
            for check, minimum in boundaries:
                output.unlink(missing_ok=True)
                setup(workflow=[dict(temporary=dict(role="校验员"), task="核对交付", read_only=False, check=check)])
                fixture.probes = [
                    (f"# 标题\n{'字' * (minimum - 1)}。42 abc", False),
                    (f"# 标题\n{'字' * minimum}", True),
                ]
                if minimum == 3000:
                    fixture.probes.extend([
                        ("字" * 3000, False),
                        ("# 标题\n" + "字" * 3501, False),
                        ("# 标题\n" + "字" * 3500, True),
                    ])
                route = chat()
                api(route+"/turns", "POST", dict(message="核对交付", workflow=True))
                wait(route)
                run = api(route+"/runs")["runs"][-1]
                assert run["status"] == "succeeded" and not fixture.probes, run.get("error")
            print("PASS bundled heading and length boundaries for each handoff")


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve())
