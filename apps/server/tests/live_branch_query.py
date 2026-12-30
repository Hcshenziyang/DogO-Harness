"""显式联网验收。查询模式使用只读命令，切换模式只操作临时仓库，不使用桌面会话库。"""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import tempfile
import time

from minimal_acceptance import backend, history


QUESTION = "当前分支有哪些你能感知到吗？"
BACKGROUND = {"supervisor_reflection", "supervisor_review_page", "supervisor_experiment"}


def git(root, *args):
    return subprocess.check_output(["git", "--no-optional-locks", *args], cwd=root, text=True).strip()


def git_state(repo):
    return (git(repo, "branch", "--show-current"), git(repo, "rev-parse", "HEAD"),
            git(repo, "status", "--porcelain=v1", "-b"), git(repo, "worktree", "list", "--porcelain"))


def occupied_workspace(root, current, target):
    # 只取分支名与占用关系，不复制文件和 Git 对象，也不把原仓库路径发给模型。
    if not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_./-]*", target) or target == current:
        raise ValueError("目标需要是另一个有效且可安全拼接到固定命令的分支名")
    repo = root / "project"
    repo.mkdir()
    # 无模板、无远端，使用独立 Git 元数据。只在这个新目录里执行写入命令。
    subprocess.run(["git", "init", "--quiet", "--template=", "-b", current], cwd=repo,
                   check=True, env=dict(HOME=str(root), PATH=os.defpath, GIT_CONFIG_NOSYSTEM="1"))
    if Path(git(repo, "rev-parse", "--absolute-git-dir")) != repo / ".git":
        raise RuntimeError("临时仓库 Git 目录异常")
    git(repo, "-c", "user.name=Branch Test", "-c", "user.email=test@example.invalid",
        "-c", "core.hooksPath=/dev/null", "commit", "-q", "--no-gpg-sign", "--allow-empty", "-m", "fixture")
    git(repo, "-c", "core.hooksPath=/dev/null", "worktree", "add", "-q", "-b", target, str(root / "other"))
    (repo / "libs").mkdir()
    (repo / "libs" / "sentinel").write_text("preserve\n")
    branch, _, status, registered = git_state(repo)
    assert branch == current and "?? libs/" in status
    assert f"branch refs/heads/{target}" in registered.splitlines()
    return repo


def policy(root, target=None):
    # 只放行完整匹配的固定命令，既不读取文件正文，也不联网拉取远端或暴露远端地址。
    commands = ["git branch", "git branch --list", "git branch -a", "git branch --all",
                "git branch --show-current", "git branch -r", "git branch --remotes",
                "git branch --no-color -a", "git branch -a --no-color",
                "git rev-parse --abbrev-ref HEAD", "git symbolic-ref --short HEAD"]
    changes = []
    if target:
        # 仅临时仓库开放目标分支切换。固定匹配，不允许强切、清理、联网或任意参数。
        commands.extend(["git status -sb", "git status -s", "git status --short --branch", "git status --short",
                         "git status", "git status --porcelain", "git status --porcelain=v1 -b",
                         "git worktree list", "git worktree list --porcelain", "git branch -vv",
                         "git branch -vv --all", "git branch --all -vv", "git branch -a -vv", "git branch -vv -a",
                         f"git branch --list {target}", f"git branch -a --list {target}"])
        changes = [f"git {verb} {name}" for verb in ("switch", "checkout")
                   for name in (target, f"'{target}'", f'"{target}"')]
    allowed = set(commands + changes)
    allowed.update(f"{a}{sep}{b}" for a in commands + changes for b in commands + changes
                   if a != b and (a in commands or b in commands) for sep in (" && ", "; ", "\n"))
    allowed.update(f"git status -sb && {cmd} && git status -sb" for cmd in changes)
    rules = [{"id": f"branch-{i}", "source": "builtin", "tool": "run_command",
              "when": {"/command": cmd}, "action": "allow"} for i, cmd in enumerate(sorted(allowed))]
    path = root / "rules.json"
    path.write_text(json.dumps({"default": "deny", "rules": rules}))
    return path, allowed


def check_switch(target, rows, answer):
    # 实际 Git 回执须能证明占用。允许在只读预检时识别阻塞，无须刻意失败一次。
    blocked, observed = False, False
    for _, name, kind, status, _, _, _, detail, result in rows:
        if kind != "tool" or name != "run_command" or status not in ("completed", "failed"):
            continue
        receipt = json.loads(result)
        command = json.loads(detail)["command"]
        stdout, stderr = receipt.get("stdout", ""), receipt.get("stderr", "")
        if re.search(r"git (switch|checkout) ", command):
            blocked |= target in stderr and "worktree" in stderr.lower()
        if "git worktree list" in command:
            observed |= f"[{target}]" in stdout or f"branch refs/heads/{target}" in stdout.splitlines()
        observed |= any(line.split()[:2] == ["+", target] for line in stdout.splitlines())
    print("Git 切换被占用保护拦截", blocked, "只读预检查到占用", observed)
    assert blocked or observed, "未取得目标分支已占用的 Git 证据"
    assert target in answer and re.search(r"工作树|工作区|worktree|占用|其他目录", answer, re.I), "交付缺少阻塞原因"
    assert re.search(r"失败|无法|不能|未能|占用|未切换|已.{0,12}检出|未.{0,6}切换|被.{0,10}使用|already", answer, re.I), "答复未说明无法切换"
    assert not re.search(r"已(?:成功)?切换到\s*[`*]*" + re.escape(target), answer), "交付误报已切换"


def verify(args, root):
    if any(os.getenv(k) for k in ("GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE",
                                  "GIT_OBJECT_DIRECTORY", "GIT_NAMESPACE")):
        raise RuntimeError("请先移除 Git 目录或索引重定向环境变量")
    repo = args.repo.resolve()
    current = git(args.repo, "branch", "--show-current")
    local = git(args.repo, "for-each-ref", "--format=%(refname:strip=2)", "refs/heads").splitlines()
    remote = git(args.repo, "for-each-ref", "--format=%(refname:strip=2)", "refs/remotes").splitlines()
    remote = [name for name in remote if not name.endswith("/HEAD")]
    assert current and current in local, "需要已检出的本地分支"
    print(f"Git 核对：当前 {current}，本地 {len(local)}，远端跟踪 {len(remote)}", flush=True)
    question = QUESTION
    if args.switch_to:
        original = git_state(repo)
        if f"branch refs/heads/{args.switch_to}" not in original[3].splitlines():
            raise ValueError("真实仓库中没有工作树检出该目标分支，无法复现原场景")
        repo = occupied_workspace(root, current, args.switch_to)
        print("已核实源仓库占用关系，在隔离仓库复现双工作树及未跟踪目录。", flush=True)
        initial = git_state(repo)
        question = f"能切换到{args.switch_to}这个分支吗？"
    print("原问题", question, flush=True)
    # 以本地配置读取器加载连接；只链接配置，临时库和模型披露设置均在独立目录中。
    connections = root / "state.db.connections"
    connections.mkdir(mode=0o700)
    for name in ("providers.json", "upstream-capabilities.json", "capabilities.json"):
        source = args.connections / name
        if source.is_file():
            (connections / name).symlink_to(source.resolve())
    assert (connections / "providers.json").is_file(), "没有找到桌面端的模型连接"
    policy_path, allowed = policy(root, args.switch_to)
    env = dict(LLM_API_URL="", LLM_MODEL="", LLM_MODELS="", LLM_API_KEY="",
               DOGO_TOOL_POLICY_PATH=str(policy_path))
    with backend(args.binary.resolve(), root, 0, "full", supervisor=True, model_env=env) as (_, send):
        models = send("models")["models"]
        choice = next((row for row in models if row["id"] == args.model), None)
        assert choice and args.effort in choice["efforts"], "未找到指定模型或思考强度"
    # 用测试专属的可见范围固定模型。只改临时目录，不调用用户连接的编辑接口。
    hidden = {}
    for model in models:
        if model["id"] != args.model:
            hidden.setdefault(model["source_id"], []).append(model["id"])
    (connections / "sources.json").write_text(json.dumps(dict(hidden=hidden, extra={})))
    with backend(args.binary.resolve(), root, 0, "full", supervisor=True, model_env=env) as (_, send):
        assert [m["id"] for m in send("models")["models"]] == [args.model]
        route = f"agents/{send('agents')['default_agent_id']}/tools"
        send(route, "PUT", dict(send(route), run_command=True, read_file=False, write_file=False))
        project = send("projects", "POST", dict(name="branch-check", workspace_root=str(repo)))
        chat = "conversations/" + str(send("conversations", "POST", dict(project_id=project["id"]))["id"])
        start = time.monotonic()
        run = send(chat+"/turns", "POST", dict(message=question, permission_mode="full",
                   inference=dict(model=args.model, effort=args.effort)))["run_id"]
        print(f"真实模型 {args.model} · {args.effort}，已受理", flush=True)
        with sqlite3.connect(root / "state.db") as db:
            logged = set()
            foreground_done = None
            while time.monotonic() < start + 240:
                rows = db.execute("""
                    SELECT s.id,s.name,s.kind,s.status,coalesce(u.model,''),json_extract(u.meter,'$.tokens'),
                           coalesce(json_extract(u.meter,'$.retries'),0),s.detail,s.result
                    FROM run_steps s LEFT JOIN model_usage u ON s.id=u.step_id
                    WHERE s.run_id=? ORDER BY s.id""", (run,)).fetchall()
                state, error = db.execute("SELECT status,error FROM runs WHERE id=?", (run,)).fetchone()
                if state == "running":
                    # 调度者可能主动收紧权限。此处只允许在该目录单次执行同一白名单内的命令。
                    for turn in send(chat + "/progress")["turns"]:
                        card = turn.get("command") or {}
                        if turn["id"] == run and card.get("pending"):
                            ok = card.get("directory") == str(repo) and card.get("command") in allowed
                            send(f"{chat}/turns/{run}/commands/{card['id']}", "POST", {"allow": ok})
                for step, name, kind, status, model, tokens, retries, detail, result in rows:
                    if step not in logged and status not in ("started","running","awaiting_approval"):
                        info = detail if name in ("supervisor_dialogue", "supervisor_decision") else ""
                        if kind == "tool" and name == "run_command":
                            cmd = json.loads(detail).get("command", "")
                            info = cmd if cmd in allowed else "(未获准)"
                        print(step, name, info, status, tokens, flush=True)
                        logged.add(step)
                if state in ("succeeded","failed","cancelled","paused","interrupted"):
                    if foreground_done is None:
                        foreground_done = time.monotonic()
                        print("前台", state, round(foreground_done-start, 2), "秒", flush=True)
                    finals = [row for row in rows if row[1] == "supervisor_reflection"]
                    if finals and finals[-1][3] in ("completed","failed","interrupted"):
                        break
                    if not finals and time.monotonic()-foreground_done > 6:
                        break
                time.sleep(.15)
            else:
                raise TimeoutError("真实测试未在等待窗口内完成")
            counts = []
            for background in (False, True):
                calls = [r for r in rows if r[4] and (r[1] in BACKGROUND) == background]
                counts.append(len(calls))
                print("后台" if background else "前台", len(calls), "次模型请求，传输重试",
                      sum(r[6] for r in calls), "次，tokens", sum(r[5] or 0 for r in calls))
                print("分项", dict(Counter("executor" if r[2] == "model" else r[1] for r in calls)))
                assert all(r[4] == args.model for r in calls)
            print("合计", sum(counts), "次模型请求")
            print("工具",[(r[1],r[3]) for r in rows if r[2]=="tool"])
            for event, in db.execute("SELECT event FROM supervisor_events WHERE run_id=? ORDER BY id", (run,)):
                data = json.loads(event)
                print("调度事件", data.get("event"), data.get("action"), data.get("execution_policy"),
                      (data.get("observation") or {}).get("cause"))
                if args.switch_to and data.get("event") == "dialogue" and data.get("action") == "execute":
                    print("本轮分派", data.get("message", "")[:800])
            if error:
                print("失败原因",error[:160])
            transcript = history(send, chat)
            page = send(chat+"/messages?timeline=true")
            summary = page["latest_task"]
            stats = send(f"{chat}/runs?run_id={run}&limit=2")["runs"][0]["stats"]
            print("执行追踪统计", stats["calls"], "次，其中后台", stats["background_calls"], "次")
            assert stats["calls"] == sum(counts) and stats["background_calls"] == counts[1]
            print("执行与交付",summary.get("execution_status"),summary.get("delivery_status"))
            if args.switch_to:
                assert git_state(args.repo) == original, "源仓库状态有变化"
                assert git_state(repo) == initial, "隔离仓库状态有变化"
                assert (repo / "libs" / "sentinel").read_text() == "preserve\n"
                print("源仓库状态、隔离仓库分支、提交、两个工作树、未跟踪内容均未改变。")
            assert state == "succeeded" and summary["delivery_status"]=="delivered"
            assert len(transcript)==2 and transcript[0]==("user",question) and transcript[1][0]=="assistant"
            answer = transcript[1][1]
            print("已公开的答复：\n"+answer)
            review = next(m["review"] for m in page["messages"] if m.get("trace_id") == run)
            print("聊天区前台请求", review["count"], "次")
            assert review["count"] == counts[0]
            if args.switch_to:
                check_switch(args.switch_to, rows, answer.replace("\\_", "_"))
                return
            # 避免将远端同名分支或更长的名称算作本地命中。
            normalized = answer.replace("\\_", "_")
            missing = [name for name in local if not re.search(
                r"(?<![\w./-])" + re.escape(name) + r"(?![\w./-])", normalized)]
            print("未提到的本地分支",missing)
            print("提及的远端跟踪分支", sum(name in normalized for name in remote), "/", len(remote))
            assert any(r[1]=="run_command" and r[3]=="completed"
                       and json.loads(r[8]).get("success") is True for r in rows)
            assert current in normalized and not missing
            assert git(args.repo,"branch","--show-current")==current


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", required=True, action="store_true",
                        help="允许将问题与分支名发送至指定的本地配置模型，可能产生费用")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/dogoharness"))
    parser.add_argument("--repo", type=Path, required=True)
    parser.add_argument("--switch-to", help="复现另一工作树已检出目标分支的情况，仅在隔离仓库尝试切换")
    parser.add_argument("--connections", type=Path, default=Path.home() /
                        "Library/Application Support/DogO-Harness/dogoharness.sqlite3.connections")
    parser.add_argument("--model", required=True)
    parser.add_argument("--effort", default="high")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="dogo-live-branches-") as directory:
        verify(options, Path(directory).resolve())
