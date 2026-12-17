"""Run selected cases against local oMLX using an isolated stdio instance and workspace."""
import ast
from difflib import SequenceMatcher
import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys
import tempfile
import time


def main(binary, model, folder, cases):
    assert cases.issubset({"direct", "adhoc", "review", "write", "plan", "code", "mcp", "evidence", "chapter", "revise"})
    workspace = folder / "work"
    workspace.mkdir()
    timeout = 1800 if cases & {"chapter", "revise"} else 480
    config = dict(HOME=str(folder), PATH=os.defpath, NO_PROXY="127.0.0.1",
                  DOGO_DEFAULT_WORKSPACE=str(folder / "ordinary"),
                  DOGO_OMLX_PORT=os.getenv("TEST_OMLX_PORT", "8000"), DOGO_OMLX_MODEL=model,
                  DOGO_DB_PATH=str(folder / "test.db"), DOGO_CHATGPT_DIR=str(folder / "auth"),
                  DOGO_RUN_TIMEOUT_SECONDS=str(timeout))
    with subprocess.Popen([str(binary), "--stdio"], cwd=folder, env=config, text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        def api(path, method="GET", body=None):
            print(json.dumps(dict(path=path, method=method, body=body or {})), file=proc.stdin, flush=True)
            if not select.select([proc.stdout], [], [], 15)[0]:
                raise TimeoutError(path)
            reply = json.loads(proc.stdout.readline())
            assert "error" not in reply, reply
            return reply

        def turn(message, *, collaborate=True, check_run=None, protected_draft=None, **kwargs):
            start = time.monotonic()
            chat = api("conversations", "POST", dict(project_id=pid, agent_id=lead))["id"]
            path = f"conversations/{chat}"
            api(path + "/turns", "POST", dict(message=message, **kwargs))
            previous = None
            while turns := api(path + "/progress")["turns"]:
                active = turns[0]
                run_path = path + f'/runs/{active["id"]}'
                summary = active.get("collaboration", {})
                if summary.get("question"):
                    graph = api(run_path + "/graph")
                    raise AssertionError([n["question"] for n in graph["nodes"] if n.get("question")])
                if time.monotonic() - start > timeout + 20:
                    raise TimeoutError("turn")
                if summary and summary["done"] != previous:
                    previous = summary["done"]
                    print(f'{time.monotonic() - start:.1f}s {previous}/{summary["total"]}', flush=True)
                    for node in api(run_path + "/graph")["nodes"]:
                        if node["status"] == "completed" and node["history"]:
                            for step in node["history"][-1]["steps"]:
                                if step["kind"] == "check":
                                    print(node["name"], step["status"], step["report"], flush=True)
                time.sleep(.5)
            run = api(path + "/runs")["runs"][-1]
            nodes = api(path + f'/runs/{run["id"]}/graph')["nodes"]
            page = api(path + "/messages?limit=1")
            print(round(time.monotonic() - start, 1), run["status"], run.get("error"),
                  [(s["name"], s["status"]) for s in run["steps"]], flush=True)
            print([m["content"][:200] for m in page["messages"]], flush=True)
            for step in run["steps"]:
                if step["name"] in ("check_output", "review_changes"):
                    print(step["name"], step["status"], (step.get("result") or "")[:280], flush=True)
            if run["status"] != "succeeded" and protected_draft is not None:
                assert (workspace / "正文.md").read_text() == protected_draft, "unapproved revisions were published"
                print("Verified failed turn left original workspace copy untouched", flush=True)
            assert run["status"] == "succeeded"
            assert [m["role"] for m in page["messages"]] == ["user", "assistant"]
            if any(n["stage"].get("check") for n in nodes):
                checked = [s["name"] for s in run["steps"]
                           if not s.get("worker_name") and s["status"] == "completed"
                           and s["name"] in ("read_file", "review_changes")]
                assert checked and checked[0] == "read_file" and checked[-1] == "review_changes", checked
            if collaborate:
                assert nodes and len(nodes) == page["messages"][0]["collaboration"]["done"]
            else:
                assert not nodes and not page["children"] and "collaboration" not in page["messages"][0]
                assert len(run["steps"]) == 1 and run["steps"][0]["kind"] == "model"
            assert page["messages"][-1]["agent_id"] == lead
            assert api("agents")["agents"][-1]["id"] == lead
            if check_run:
                check_run(run["steps"], page["messages"][-1]["content"])
            return nodes

        def skill(name, body):
            target = workspace / ".agents" / "skills" / name
            target.mkdir(parents=True)
            (target / "SKILL.md").write_text(body)

        def starter(name):
            if binary.parent.name == "MacOS":
                template = binary.parent.parent / "Resources" / (name + ".md")
            else:
                template = Path(__file__).resolve().parents[3] / "extensions/writing" / name / "SKILL.md"
            skill(name, template.read_text())

        def flow(name, description, *tasks):
            data = json.dumps(dict(tasks=tasks), ensure_ascii=False)
            skill(name, f"---\ndescription: {description}\n---\n```dogo-workflow\n{data}\n```\n")

        def verify_text(name, minimum, maximum):
            content = (workspace / name).read_text()
            count = sum("\u4e00" <= c <= "\u9fff" for c in content.split("\n", 1)[1])
            assert content.startswith("# ") and minimum <= count <= maximum, count
            print(f"{name}, body {count} Han characters", flush=True)
            return content

        def check_stages(nodes, required):
            for node in nodes:
                completed = {s["name"] for s in node["history"][-1]["steps"] if s["status"] == "completed"}
                assert required <= completed, (node["name"], required - completed)

        def check_reviewers(nodes, content):
            check_stages(nodes, {"read_file", "record_evidence", "review_changes"})
            for node in nodes:
                report = node["history"][-1]["answer"].split("已核对引文 · ", 1)[-1].split("\n模型判断 · ", 1)[0]
                evidence = re.findall(r"\[\d+\.\d+\]『([^』]+)』", report)
                assert evidence and all(p in content for p in evidence), (node["name"], report)

        try:
            policy = dict(revision=0, read_file=True, write_file=True, memory_update=False, delegate_task=True, run_command=False)
            profile = dict(model="omlx/" + model)
            prefs = dict(effort="off", history_mode="current")
            fixed = api("agents", "POST", dict(profile, name="情节编辑", preferences=dict(prefs, role="查找逻辑反例", skill_mode="off"),
                                               tools=dict(policy, write_file=False, delegate_task=False)))["id"]
            members = [fixed]
            if "mcp" in cases:
                verifier = api("agents", "POST", dict(profile, name="数据核对", instructions="任务所需数据在上游交接中。逐字符核实标识，按要求原样输出，无需工具。",
                                                     preferences=dict(prefs, role="核对标识和转录数据", skill_mode="off"),
                                                     tools=dict(policy, read_file=False, write_file=False, delegate_task=False)))["id"]
                members.append(verifier)
            lead = api("agents", "POST", dict(profile, name="核心助手", instructions="用中文简答。收到协作结果后核实并总结，不要重复工作。",
                                              tools=policy, preferences=dict(prefs, teammates=members, allow_temporary=True, auto_split=True)))["id"]
            pid = api("projects", "POST", dict(name="local-only", workspace_root=str(workspace)))["id"]

            if "direct" in cases:
                turn("你好，今天想和你聊聊。请用一句话打个招呼。", collaborate=False)
                print("PASS ordinary conversation, one request without delegation", flush=True)
            if "chapter" in cases:
                starter("novel-chapter")
                nodes = turn("$novel-chapter 写一章独立完结的现实题材小说。小镇雨夜，送奶员周禾最后一次走这条路，在歇业的照相馆遇到旧友。她来取回一张二十年前的合影，却在底片边缘看见了自己当年不肯承认的细节。第三人称限知，克制，结尾让选择通过动作呈现，避免说教。按流程核验后交付 正文.md。")
                assert len(nodes) == 8 and all(n["status"] == "completed" for n in nodes)
                assert nodes[-1]["dependencies"] == nodes[-2]["dependencies"]
                print("attempts", [n["attempt"] for n in nodes], flush=True)
                check_stages(nodes[2:6], {"check_output"})
                content = verify_text("正文.md", 3000, 3500)
                check_reviewers(nodes[-2:], content)
                paragraphs = [s.strip() for s in content.splitlines() if len(s.strip()) > 25]
                assert all(term in content for term in ("周禾","照相馆","底片")) and len(paragraphs) >= 8
                assert len(set(paragraphs)) == len(paragraphs), "duplicated paragraphs"
                # A previous draft passed two reviews but replaced the meeting with a flashback.
                # These checks catch a missing review of the event. Inspect the scene itself too.
                report = nodes[-2]["history"][-1]["answer"]
                assert any(term in report for term in ("旧友","相遇","碰面","重逢","相见","见面")), report
                excerpts = re.findall(r"『([^』]+)』", report)
                assert any(len(q) >= 4 and q in content for q in excerpts), report
                if os.getenv("TEST_CHAPTER_OUTPUT"):
                    with Path(os.environ["TEST_CHAPTER_OUTPUT"]).open("x") as result:
                        result.write(content)
                print("PASS chapter, file, count, both reviewers and one final answer", flush=True)
            if "revise" in cases:
                original = Path(os.environ["TEST_REVISION_INPUT"])
                source = original.read_text()
                feedback = os.environ["TEST_REVISION_FEEDBACK"].strip()
                assert feedback and source.startswith("# ")
                (workspace / "正文.md").write_text(source)
                starter("novel-revise")
                nodes = turn("$novel-revise 请按以下意见局部修改现有 正文.md，保留标题、开头和未涉及的段落。\n" + feedback,
                             protected_draft=source)
                assert original.read_text() == source
                assert [n["dependencies"] for n in nodes] == [[], [1], [1]]
                check_stages(nodes[:1], {"read_file", "check_output"})
                edits = [step["name"] for attempt in nodes[0]["history"] for step in attempt["steps"]
                         if step["status"] == "completed" and step["name"] in {"edit_file", "edit_range"}]
                assert edits, "no successful targeted edit"
                print("edits", edits, flush=True)
                content = verify_text("正文.md", 3000, 3500)
                check_reviewers(nodes[1:], content)
                ratio = SequenceMatcher(None, source, content, autojunk=False).ratio()
                print("attempts", [n["attempt"] for n in nodes], "similarity", round(ratio, 3), flush=True)
                assert content.strip() != source.strip() and content.startswith(source[:60]) and ratio >= .70
                if os.getenv("TEST_REVISION_OUTPUT"):
                    with Path(os.environ["TEST_REVISION_OUTPUT"]).open("x") as result:
                        result.write(content)
                print("PASS partial edits, retained opening, two independent reviews and one reply", flush=True)
            if cases & {"plan", "review", "adhoc"}:
                skill("voice", "---\nkind: role\ndescription: 文字风格评审\n---\n仅检查叙事视角是否统一。用标记「声线Q7」开头，给出一句理由，不用工具。")
            if "adhoc" in cases:
                nodes = turn("请并行委派两位助手独立校读这句话：「李莉独自在屋里，她断定楼道里没有人。我在门外屏住呼吸。」固定助手情节编辑只检查逻辑，创建一位临时视角编辑加载 voice 技能只检查叙述视角。两人均只读，不查看项目文件，每人一句。等两人交接后汇总意见。")
                print("on demand", [n["stage"] for n in nodes], flush=True)
                assert len(nodes) == 2 and all(n["stage"]["read_only"] and not n["dependencies"] for n in nodes)
                assert any(n["stage"].get("agent_id") == fixed for n in nodes)
                owner = next(n for n in nodes if "temporary" in n["stage"])
                assert "voice" in owner["stage"]["temporary"]["skills"]
                assert "声线Q7" in owner["history"][-1]["answer"]
                print("PASS on-demand team within an ordinary conversation", flush=True)
            if "plan" in cases:
                nodes = turn("请自动拆成两个并行的只读任务，不修改文件。固定助手情节编辑指出故事的因果漏洞，临时助手视角编辑检查叙述视角并加载 voice 技能。每人一句。故事为「她独自在家，断电了。她断定全市都停电了。我按亮了楼道的灯。」最后汇总两人的发现。", workflow=True)
                print("planned", [n["stage"] for n in nodes], flush=True)
                assert len(nodes) == 2 and all(n["stage"]["read_only"] for n in nodes)
                assert any(n["stage"].get("agent_id") == fixed for n in nodes)
                assert any("voice" in n["stage"].get("temporary", {}).get("skills", []) for n in nodes)
                assert not nodes[1]["dependencies"]
                print("PASS local automatic mixed planning", flush=True)
            if "review" in cases:
                flow("story", "两个角度独立核对短篇",
                     dict(temporary=dict(role="文风编辑", skills=["voice"]), task="用指定技能评估文风，30 字内", read_only=True),
                     dict(member="情节编辑", task="只列出一条能推翻推断的反例，30 字内，不用工具", parallel=True, read_only=True))
                nodes = turn("$story 独立审查这段话并汇总。许棠把牛奶塞进信箱。后来她发现信箱里多了一封信，锁完好。她坚信信只能从箱内放入。")
                assert len(nodes) == 2 and nodes[1]["stage"]["agent_id"] == fixed
                answers = [n["history"][-1]["answer"] for n in nodes]
                print("review", answers, flush=True)
                assert "声线Q7" in answers[0] and "声线Q7" not in answers[1]
                print("PASS local fixed and temporary review, skill scope", flush=True)
            if "evidence" in cases:
                flow("release-notes", "核对发布说明",
                     dict(temporary=dict(role="记录员"),
                          task="用 write_file 写入 release.md。只写两行，第一行 # 更新记录，第二行 新增本地预览功能。保存后交接。",
                          read_only=False, check=dict(path="release.md", max_revisions=1, validators=[
                              dict(kind="markdown_heading"), dict(kind="text_length",unit="lines",min=2,max=2),
                              dict(kind="pattern",pattern="新增本地预览功能")])),
                     dict(temporary=dict(role="独立核对员",independent_review=True), read_only=True, depends_on=[1],
                          task="读取 release.md 全文。核对是否提到了新增本地预览功能，取证时引用该短语并核对片段编号，确认相符才通过。"))
                nodes = turn("$release-notes 生成两行 Markdown 发布说明 release.md。第一行一级标题，第二行写新增本地预览功能。按原文核验后交付。")
                content = (workspace / "release.md").read_text()
                assert content.startswith("# ") and len(content.splitlines()) == 2
                assert "新增本地预览功能" in content and nodes[1]["dependencies"] == [1]
                check_stages(nodes[:1], {"write_file","check_output"})
                check_reviewers(nodes[1:],content)
                print("PASS local Markdown, line and pattern rules, independent evidence and lead signoff", flush=True)
            if "write" in cases:
                flow("postcard", "写作与字数核验",
                     dict(temporary=dict(role="短篇作者"), task="调用 write_file 创建 雨夜.md。文件首行是 # 雨夜，第二行起写 100 个汉字左右的中文短篇。不要输出代码，不要调用命令。保存后回复已写。",
                          read_only=False, check=dict(path="雨夜.md", validators=[dict(kind="markdown_heading"),dict(kind="text_length", filter=r"\p{Han}",skip_first_line=True,min=50,max=220)], max_revisions=1)))
                nodes = turn("$postcard 请写一个深夜送牛奶的人在暴雨里偶遇老友的故事，核对文件后审核通过再交付。")
                verify_text("雨夜.md", 50, 220)
                assert any(s["name"] == "check_output" and s["status"] == "completed" for s in nodes[0]["history"][-1]["steps"])
                print("PASS local writing, file and count checks, one reply", flush=True)
            if "code" in cases:
                # Give each worker a bug and a requirement, never the solution.
                files = {
                    "add.py": ("def add(a, b):\n    return a - b\n", "返回两个整数之和",
                               ["def add(a, b): return a + b", "def add(a, b): return b + a"]),
                    "square.py": ("def square(n):\n    return n ** 3\n", "返回整数的平方",
                                  ["def square(n): return n * n", "def square(n): return n ** 2"]),
                }
                tasks = []
                for name, (source, requirement, _) in files.items():
                    (workspace / name).write_text(source)
                    tasks.append(dict(temporary=dict(role=name + " 开发"), read_only=False, parallel=bool(tasks),
                                      task=f"先用 read_file 读 {name}，修复函数使它{requirement}。只用 edit_file 修改这个文件的返回表达式，保留签名。完成后用一句话交接。"))
                tasks.append(dict(temporary=dict(role="代码审查"), task="分别读取 add.py 和 square.py，核对函数签名和实现。使用 review_changes 提交结论。", read_only=True))
                flow("math", "并行实现与代码审查", *tasks)
                nodes = turn("$math 请并行修复两个模块中加法与平方的错误，用审查过的版本交付。")
                assert [n["dependencies"] for n in nodes] == [[], [], [1, 2]]
                for node in nodes:
                    tools = [s["name"] for s in node["history"][-1]["steps"] if s["status"] == "completed"]
                    if node["stage"]["read_only"]:
                        assert tools.count("read_file") >= 2 and "review_changes" in tools, tools
                    else:
                        assert tools.index("read_file") < tools.index("edit_file"), tools
                validated = []
                for name, (_, _, expected) in files.items():
                    actual = ast.parse((workspace / name).read_text())
                    # Only run the canonical source of exact, pre-approved ASTs.
                    if ast.dump(actual) not in {ast.dump(ast.parse(source)) for source in expected}:
                        raise AssertionError(ast.dump(actual))
                    validated.append(ast.unparse(actual))
                program = "\n".join(validated + [
                    "for a in range(-10, 11):",
                    "    for b in range(-10, 11):",
                    "        assert add(a, b) == a + b",
                    "        assert square(add(a, b)) == (a + b) ** 2",
                    "        assert add(square(a), b) == a ** 2 + b",
                ])
                subprocess.run([sys.executable, "-I", "-S", "-c", program],
                               check=True, env={"PATH": os.defpath}, cwd=folder, timeout=5)
                print("PASS parallel bug fixes, reviewer, merged Python AST, 441 input pairs and one reply", flush=True)
            if "mcp" in cases:
                servers = f"agents/{lead}/mcp/servers"
                demo = Path(__file__).resolve().parents[3] / "crates/dogo-mcp/examples/mcp_demo.py"
                binding = api(servers, "POST", dict(name="local", type="stdio", command=sys.executable,
                                                   profile_key="a"*32, args=[str(demo)]))["servers"][0]
                tool = "mcp__local__demo_code"
                api(f'{servers}/{binding["id"]}/tools', "PATCH", dict(revision=binding["revision"], tools={tool: True}))
                execution = f"agents/{lead}/execution"
                api(execution, "PUT", dict(api(execution)["rules"], child_mcp=True))
                skill("lookup", "---\nkind: role\ndescription: 在本地查询暗号\n---\n调用一次 mcp__local__demo_code 工具，参数为空对象。只把返回的原文交给下一位，不读写文件。")
                flow("handoff", "临时助手查值，固定助手提取",
                     dict(temporary=dict(role="取数员", skills=["lookup"], mcp=True), read_only=False,
                          task="按 lookup 技能查询并原样交接本机测试暗号。"),
                     dict(member="数据核对", read_only=True, context_only=True, task="暗号用连字符分隔。逐字符复制上游暗号最后一个连字符后面的整段数字，保持原顺序，不能补零或删字符。只交接这段原文，不用工具。"))

                def verify_mcp(steps, answer):
                    calls = [(s.get("worker_name"), s["status"]) for s in steps if s["name"] == tool]
                    assert calls == [("取数员", "completed")], calls
                    assert answer.strip() == "7264", answer
                    assert not any(s["name"] in ("write_file", "edit_file", "edit_range", "run_command") for s in steps)

                nodes = turn("$handoff 按流程从本机 MCP 获取一次测试暗号，交给下一位复制最后一个连字符后的完整数字串。核心助手只回复这段原文，不要再次调用工具。", check_run=verify_mcp)
                assert nodes[1]["dependencies"] == [1] and nodes[1]["stage"]["agent_id"] == verifier
                assert "dogo-mcp-7264" in nodes[0]["history"][-1]["answer"]
                extracted = nodes[1]["history"][-1]["answer"]
                assert set(re.findall(r"\d+", extracted)) == {"7264"}, extracted
                print("PASS one temporary MCP call from role Skill, fixed extraction, core answer", flush=True)
        finally:
            proc.stdin.close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        main(Path(sys.argv[1]).resolve(), os.environ["TEST_OMLX_MODEL"], Path(folder).resolve(),
             set(sys.argv[2:] or ["direct", "adhoc", "review", "write", "plan", "code"]))
