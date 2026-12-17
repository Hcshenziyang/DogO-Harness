"""Optional writing extension evaluation using a local oMLX model."""
from difflib import SequenceMatcher
import os
from pathlib import Path
import sys
import tempfile

writing = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(writing.parents[1] / "apps/server/tests"))
from live_hybrid import check_stages, live_session


def run(binary, model, folder, cases):
    assert cases and cases.issubset({"chapter", "revise"})
    templates = binary.parent.parent / "Resources/templates" if binary.parent.name == "MacOS" else writing
    with live_session(binary, model, folder, timeout=1800) as session:
        workspace, _, turn, skill, *_ = session

        def starter(name):
            skill(name, (templates / name / "SKILL.md").read_text())

        def verify_text(name, minimum, maximum):
            content = (workspace / name).read_text()
            count = sum("\u4e00" <= c <= "\u9fff" for c in content.split("\n", 1)[1])
            assert content.startswith("# ") and minimum <= count <= maximum, count
            print(f"{name}, body {count} Han characters", flush=True)
            return content

        if "chapter" in cases:
            starter("novel-chapter")
            nodes = turn("$novel-chapter 写一章独立完结的现实题材小说。小镇雨夜，送奶员周禾最后一次走这条路，在歇业的照相馆遇到旧友。她来取回一张二十年前的合影，却在底片边缘看见了自己当年不肯承认的细节。第三人称限知，克制，结尾让选择通过动作呈现，避免说教。按流程核验后交付 正文.md。")
            assert len(nodes) == 8 and all(n["status"] == "completed" for n in nodes)
            assert nodes[-1]["dependencies"] == nodes[-2]["dependencies"]
            print("attempts", [n["attempt"] for n in nodes], flush=True)
            check_stages(nodes[2:6], {"check_output"})
            content = verify_text("正文.md", 3000, 3500)
            check_stages(nodes[-2:], {"read_file", "review_changes"})
            paragraphs = [s.strip() for s in content.splitlines() if len(s.strip()) > 25]
            assert all(term in content for term in ("周禾","照相馆","底片")) and len(paragraphs) >= 8
            assert len(set(paragraphs)) == len(paragraphs), "duplicated paragraphs"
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
                         protected_file=(workspace / "正文.md", source))
            assert original.read_text() == source
            assert [n["dependencies"] for n in nodes] == [[], [1], [1]]
            check_stages(nodes[:1], {"read_file", "check_output"})
            edits = [step["name"] for attempt in nodes[0]["history"] for step in attempt["steps"]
                     if step["status"] == "completed" and step["name"] in {"edit_file", "edit_range"}]
            assert edits, "no successful targeted edit"
            print("edits", edits, flush=True)
            content = verify_text("正文.md", 3000, 3500)
            check_stages(nodes[1:], {"read_file", "review_changes"})
            ratio = SequenceMatcher(None, source, content, autojunk=False).ratio()
            print("attempts", [n["attempt"] for n in nodes], "similarity", round(ratio, 3), flush=True)
            assert content.strip() != source.strip() and content.startswith(source[:60]) and ratio >= .70
            if os.getenv("TEST_REVISION_OUTPUT"):
                with Path(os.environ["TEST_REVISION_OUTPUT"]).open("x") as result:
                    result.write(content)
            print("PASS partial edits, retained opening, two independent reviews and one reply", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(sys.argv[1]).resolve(), os.environ["TEST_OMLX_MODEL"], Path(tmp).resolve(), set(sys.argv[2:]))
