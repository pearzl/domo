#!/usr/bin/env python3
"""重规划等待旧作业静默与 Git 交接测试。"""

import json
from harness import Server, ensure_server_built, git, init_repo, run, temp_root, wait_for


def main():
    with temp_root("domo-safe-replan-handoff-") as temp:
        repo = temp / "repo"
        init_repo(repo)
        ensure_server_built()
        env = {"DOMO_MOCK_DELAY_MS": "450"}
        with Server(temp, env=env) as server:
            call = server.call
            for agent in call("GET", "/api/agents"):
                call("PATCH", f"/api/agents/{agent['id']}", {"enabled": False})
            call(
                "POST",
                "/api/agents",
                {
                    "name": "Replan Handoff Mock",
                    "kind": "mock",
                    "roles": ["planner", "executor", "verifier"],
                    "max_concurrency": 2,
                },
            )

            def wait_project(project_id, predicate, label, timeout=120):
                def check():
                    detail = call("GET", f"/api/projects/{project_id}")
                    return detail if predicate(detail) else None

                return wait_for(check, label, timeout)

            def new_project(name, goal):
                project = call(
                    "POST",
                    "/api/projects",
                    {"name": name, "repo_path": str(repo), "base_branch": "main"},
                )["project"]
                call(
                    "POST",
                    f"/api/projects/{project['id']}/analysis/messages",
                    {"message": goal, "confirm_mode": "auto"},
                )
                return project["id"]

            def running_role(project_id, role):
                return wait_project(
                    project_id,
                    lambda detail: any(
                        job["role"] == role and job["status"] == "running"
                        for job in detail["jobs"]
                    ),
                    f"{role} 在途",
                )

            def request_replan(project_id, reason):
                return call(
                    "POST",
                    f"/api/projects/{project_id}/replan",
                    {"reason": reason},
                )

            def wait_applied(project_id, label="重规划自动应用"):
                predicate = lambda detail: detail["project"]["stage"] == "executing" and any(
                    event["kind"] == "replan_applied" for event in detail["events"]
                ) and not any(
                    job["role"] == "analysis" and job["status"] == "running"
                    for job in detail["jobs"]
                )
                try:
                    return wait_project(project_id, predicate, label)
                except AssertionError:
                    detail = call("GET", f"/api/projects/{project_id}")
                    print(
                        json.dumps(
                            {
                                "project": {k: detail["project"][k] for k in ("stage", "status", "blocked_reason")},
                                "tasks": [{k: task[k] for k in ("key", "stage", "status")} for task in detail["tasks"]],
                                "jobs": [{k: job[k] for k in ("role", "status", "error")} for job in detail["jobs"]],
                                "events": [event["kind"] for event in detail["events"]][-12:],
                            },
                            ensure_ascii=False,
                        ),
                        flush=True,
                    )
                    raise

            # verifier 的 Git 合并和作业结算先于自动应用，保留范围与交付分支一致。
            verifier_id = new_project("VerifierHandoff", "[single] 旧验收合并交接")
            running_role(verifier_id, "verifier")
            before = call("GET", f"/api/projects/{verifier_id}")
            analysis_before = len(
                [job for job in before["jobs"] if job["role"] == "analysis"]
            )
            request_replan(verifier_id, "旧 verifier 完成后重新规划")
            detail = wait_applied(verifier_id, "verifier 交接后自动应用")
            verifier = next(
                job for job in detail["jobs"] if job["role"] == "verifier"
            )
            assert verifier["status"] == "succeeded", verifier
            analysis_jobs = [job for job in detail["jobs"] if job["role"] == "analysis"]
            assert len(analysis_jobs) == analysis_before + 1, analysis_jobs
            old = next(task for task in detail["tasks"] if task["key"] == "T1")
            assert old["stage"] == "completed" and old["status"] != "canceled", old
            branch = detail["project"]["branch"]
            assert "T1" in git(["show", f"{branch}:domo_mock/T1.txt"], repo)
            assert any(
                event["kind"] == "plan_superseded" for event in detail["events"]
            )

            print("旧作业静默与 Git 交接测试通过")


if __name__ == "__main__":
    main()
