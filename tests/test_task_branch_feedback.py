#!/usr/bin/env python3
"""当前验收反馈：多轮拒绝替换反馈、通过清空、空清单拒绝保留原因、
历史证据可查。使用脚本化 CLI 与 mock，不调用真实模型或外网。
"""
import sys
from pathlib import Path

from harness import MERGE_HELPER, Server, init_repo, temp_root, wait_for


SCRIPT = r'''
import json, os, pathlib, subprocess, sys, time
control = pathlib.Path(sys.argv[1])
prompt = sys.stdin.read()
job_dir = pathlib.Path(os.environ["DOMO_JOB_DIR"])
context = json.loads((job_dir / "context.json").read_text(encoding="utf-8"))
task = context["task"]
key = task["key"]
role = context["role"]
feedback = "feedback" in context["project"]["goal"]

def gate(name):
    deadline = time.monotonic() + 90
    while not (control / name).exists():
        assert time.monotonic() < deadline, name
        print("waiting " + name, flush=True)
        time.sleep(0.1)

def save(result):
    (job_dir / "result.json").write_text(json.dumps(result), encoding="utf-8")

def deliver():
    if not pathlib.Path(".git").exists():
        return
    subprocess.run(["git", "add", "-A"], check=True)
    if subprocess.run(["git", "diff", "--cached", "--quiet"]).returncode != 0:
        subprocess.run(
            ["git", "-c", "user.name=test", "-c", "user.email=test@example.com",
             "commit", "-q", "-m", "deliver " + key],
            check=True,
        )

out = pathlib.Path("domo_mock")
out.mkdir(exist_ok=True)
if feedback:
    n = task["rejections"]
    empty = "empty" in context["project"]["goal"]
    expected = [] if n == 0 else (["EMPTY_REASON"] if empty else
        (["OLD", "KEEP"] if n == 1 else ["KEEP", "NEW"]))
    assert context["verifier_issues"] == expected, context["verifier_issues"]
    if role == "executor":
        if n and not empty:
            gate("feedback-" + str(n))
        if n == 2:
            assert "OLD" not in prompt
        assert "逐项修复并给出对应验证证据" in prompt
        (out / "T1.txt").write_text("T1", encoding="utf-8")
        deliver()
        save({"kind": "done", "summary": "T1", "commit_files": ["domo_mock/T1.txt"]})
    else:
        assert "本轮确认仍未解决的完整缺口" in prompt
        passed = n >= (1 if empty else 2)
        issues = [] if passed or empty else (["OLD", "KEEP"] if n == 0 else ["KEEP", "NEW"])
        reason = "EMPTY_REASON" if empty and not passed else "KEEP"
        result = {
            "result": "pass" if passed else "execute",
            "issues": [] if passed else (issues or [reason]),
        }
        merge = domo_merge_candidate(context) if passed else None
        if merge:
            result["merge"] = merge
        result["evidence"] = {
            "contract_id": context["contract"]["id"],
            "artifact_version": context["artifact_version"],
            "artifacts": ["domo_mock/T1.txt"], "risks": [], "human_checks": [],
            "criteria": [{"criterion": criterion, "passed": passed,
                "checks": [{"method": "read domo_mock/T1.txt", "result": (out / "T1.txt").read_text()}]}
                for criterion in task["acceptance"]],
        }
        save(result)
else:
    raise SystemExit("unexpected non-feedback run")
'''


def configure(server, script, control):
    call = server.call
    for agent in call("GET", "/api/agents"):
        call("PATCH", f"/api/agents/{agent['id']}", {"enabled": False})
    call("POST", "/api/agents", {"name": "planner", "kind": "mock", "roles": ["planner"]})
    return call("POST", "/api/agents", {
        "name": "script", "kind": "cli", "roles": ["executor", "verifier"],
        "command": [sys.executable, str(script), str(control)], "max_concurrency": 2,
        "enabled": True,
    })


def task(detail, key):
    return next(t for t in detail["tasks"] if t["key"] == key)


def current(server, base, predicate, label):
    def check():
        d = server.call("GET", base)
        return d if predicate(d) else None
    try:
        return wait_for(check, label, 45)
    except AssertionError:
        d = server.call("GET", base)
        print([(t["key"], t["stage"], t["status"], t["last_error"]) for t in d["tasks"]])
        print([(j["role"], j["status"], j["error"]) for j in d["jobs"]])
        raise


def create(server, repo, goal, workspace_type="git"):
    p = server.call("POST", "/api/projects", {
        "name": goal, "goal": "[single] " + goal, "repo_path": str(repo),
        "base_branch": "main", "workspace_type": workspace_type, "confirm_mode": "auto",
    })["project"]
    return f"/api/projects/{p['id']}"


def test_feedback(root, script):
    root.mkdir()
    repo = root / "repo"
    init_repo(repo)
    with Server(root, env={"DOMO_MOCK_DELAY_MS": "30"}) as server:
        configure(server, script, root)
        base = create(server, repo, "feedback")
        d = current(server, base, lambda d: bool(d["tasks"]) and task(d, "T1")["rejections"] == 1, "first feedback")
        assert task(d, "T1")["verifier_issues"] == ["OLD", "KEEP"]
        (root / "feedback-1").write_text("1")
        d = current(server, base, lambda d: task(d, "T1")["rejections"] == 2, "replacement feedback")
        assert task(d, "T1")["verifier_issues"] == ["KEEP", "NEW"]
        (root / "feedback-2").write_text("1")
        d = current(server, base, lambda d: bool(d["project"]["report"]), "passing clears issues")
        t = task(d, "T1")
        assert t["verifier_issues"] == []
        history = server.call("GET", f"{base}/tasks/{t['id']}/verifications")["verifications"]
        assert [v["issues"] for v in history] == [["OLD", "KEEP"], ["KEEP", "NEW"], []]
        assert all(v["evidence"] for v in history)
        base = create(server, repo, "feedback empty")
        d = current(server, base, lambda d: bool(d["project"]["report"]), "empty rejection reason stays actionable")
        assert task(d, "T1")["rejections"] == 1
        assert task(d, "T1")["verifier_issues"] == []
        # The same feedback lifecycle applies to a non-software/plain delivery.
        delivery = root / "research-report"
        delivery.mkdir()
        (delivery / "source.txt").write_text("original research input", encoding="utf-8")
        base = create(server, delivery, "feedback 调研报告", workspace_type="plain")
        d = current(server, base, lambda d: bool(d["project"]["report"]), "plain report feedback converges")
        t = task(d, "T1")
        assert t["rejections"] == 2 and t["verifier_issues"] == []
        history = server.call("GET", f"{base}/tasks/{t['id']}/verifications")["verifications"]
        assert [v["issues"] for v in history] == [["OLD", "KEEP"], ["KEEP", "NEW"], []]
        assert (delivery / "source.txt").read_text(encoding="utf-8") == "original research input"
        assert not (delivery / ".git").exists()


def main():
    with temp_root("domo-branch-feedback-") as root:
        script = root / "agent.py"
        script.write_text(MERGE_HELPER + SCRIPT, encoding="utf-8")
        test_feedback(root / "feedback", script)
        print("当前验收反馈与历史审计通过")


if __name__ == "__main__":
    main()
