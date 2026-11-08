#!/usr/bin/env python3
"""逐代际重规划清理在提交后崩溃时恢复，取消任务的脏工作区直接丢弃。"""

import sqlite3
import sys
import time
from pathlib import Path

from harness import Server, ensure_server_built, init_repo, temp_root, wait_for


def wait_crash(server):
    # 崩溃钩子在自动应用之后触发；并行跑测试时应用链路会更慢，留足等待时间。
    deadline = time.time() + 90
    while server.process.poll() is None and time.time() < deadline:
        time.sleep(0.1)
    assert server.process.poll() is not None, "自动应用后的崩溃钩子未触发"


def main():
    with temp_root("domo-replan-cleanup-queue-") as temp:
        repo = temp / "repo"
        init_repo(repo)
        ensure_server_built()
        verifier = temp / "hold_verifier.py"
        # 在途验收只保持一小段时间：既能让重规划等待旧作业结算，又不会永久占住
        # 在途作业让自动应用无法推进。
        verifier.write_text(
            "import time\n"
            "deadline = time.time() + 3\n"
            "while time.time() < deadline:\n"
            "    print('holding verification', flush=True)\n"
            "    time.sleep(0.1)\n",
            encoding="utf-8",
        )
        env = {"DOMO_MOCK_DELAY_MS": "70", "DOMO_MOCK_REPLAN_CRASH_AFTER_APPLY": "1"}
        with Server(temp, env=env) as server:
            call = server.call
            for agent in call("GET", "/api/agents"):
                call("PATCH", f"/api/agents/{agent['id']}", {"enabled": False})
            call(
                "POST",
                "/api/agents",
                {
                    "name": "Cleanup Queue Mock",
                    "kind": "mock",
                    "roles": ["planner", "executor"],
                    "max_concurrency": 2,
                },
            )
            call("POST", "/api/agents", {"name":"Held Verifier", "kind":"cli", "roles":["verifier"],
                "command":[sys.executable, str(verifier)]})
            project = call(
                "POST",
                "/api/projects",
                {"name": "CleanupQueue", "repo_path": str(repo), "base_branch": "main"},
            )["project"]
            pid = project["id"]
            call(
                "POST",
                f"/api/projects/{pid}/analysis/messages",
                {"message": "两轮清理队列测试", "confirm_mode": "auto"},
            )

            def wait_project(predicate, label, timeout=120):
                return wait_for(
                    lambda: (
                        lambda detail: detail if predicate(detail) else None
                    )(call("GET", f"/api/projects/{pid}")),
                    label,
                    timeout,
                )

            def cleanup_rows():
                db = sqlite3.connect(temp / "data" / "domo.db", timeout=30)
                try:
                    return db.execute(
                        "SELECT generation, status FROM replan_cleanup WHERE project_id = ? ORDER BY generation",
                        (pid,),
                    ).fetchall()
                finally:
                    db.close()

            def wait_cleanup(predicate, label, timeout=90):
                return wait_for(
                    lambda: (
                        lambda rows: rows if predicate(rows) else None
                    )(cleanup_rows()),
                    label,
                    timeout,
                )

            detail = wait_project(
                lambda item: any(
                    job["role"] == "verifier" and job["status"] == "running"
                    for job in item["jobs"]
                ),
                "首轮旧任务验收在途",
            )
            running = next(job for job in detail["jobs"] if job["role"] == "verifier" and job["status"] == "running")
            old_task = next(task for task in detail["tasks"] if task["id"] == running["task_id"])
            call("POST", f"/api/projects/{pid}/pause", {"force": True})
            call("POST", f"/api/projects/{pid}/replan", {"reason": "第一轮清理"})
            Path(old_task["worktree"], "dirty-replan-cleanup.txt").write_text("dirty")
            call("POST", f"/api/projects/{pid}/resume", {})

            wait_crash(server)
            server.env.pop("DOMO_MOCK_REPLAN_CRASH_AFTER_APPLY")
            server.restart()
            wait_project(lambda item: item["project"]["stage"] == "executing", "第一轮恢复")
            wait_cleanup(lambda rows: len(rows) == 1 and rows[0][1] == "done", "首轮清理完成")
            assert not Path(old_task["worktree"]).exists()

            server.env["DOMO_MOCK_REPLAN_CRASH_AFTER_APPLY"] = "1"
            server.restart()
            call("POST", f"/api/projects/{pid}/replan", {"reason": "第二轮清理"})
            wait_crash(server)

            rows = wait_cleanup(
                lambda rows: len(rows) == 2 and rows[0][1] == "done" and rows[1][1] == "pending",
                "第二代际清理待恢复",
            )
            assert [status for _, status in rows] == ["done", "pending"], rows
            db = sqlite3.connect(temp / "data" / "domo.db")
            worktrees = [
                row[0]
                for row in db.execute(
                    "SELECT DISTINCT worktree FROM tasks WHERE project_id = ? \
                     AND status = 'canceled' AND worktree IS NOT NULL",
                    (pid,),
                )
            ]
            db.close()
            server.env.pop("DOMO_MOCK_REPLAN_CRASH_AFTER_APPLY")
            server.restart()
            wait_project(lambda item: item["project"]["stage"] == "executing", "第二轮恢复")
            rows = wait_cleanup(
                lambda rows: len(rows) == 2 and all(status == "done" for _, status in rows),
                "两代际清理全部完成",
                timeout=150,
            )
            assert len(rows) == 2, rows
            db = sqlite3.connect(temp / "data" / "domo.db")
            unreleased = db.execute(
                "SELECT COUNT(*) FROM tasks WHERE project_id = ? AND status = 'canceled' \
                 AND worktree IS NOT NULL AND (artifacts_released_at IS NULL \
                 OR artifacts_released_at = 'releasing')",
                (pid,),
            ).fetchone()[0]
            db.close()
            assert unreleased == 0, unreleased
            assert all(not Path(worktree).exists() for worktree in worktrees)
            call("POST", f"/api/projects/{pid}/pause", {"force": True})

            print("两轮应用崩溃后的逐代际恢复与取消工作区丢弃测试通过")


if __name__ == "__main__":
    main()
