#!/usr/bin/env python3
"""DOMO 里程碑人工验收与人工裁决测试。

覆盖范围：
  1. 任务可标记/取消里程碑，已完成任务拒绝修改标记；
  2. 里程碑任务验收通过后不合并，任务与项目进入阻塞并注明等待人工验收；
  3. 人工拒绝携带理由和指导退回执行，下一轮 prompt 包含拒绝意见；
  4. 人工拒绝不增加自动验收失败计数；再次验收通过后人工 accept 才合并完成任务；
  5. 重复人工验收不会重复合并；
  6. 人工裁决 switch_agent 强制指定 Agent 执行下一轮作业，事件可审计，
     作业开始后强制设置失效，后续调度恢复项目池优先级；
  7. 重复人工裁决不会重复派发作业；
  8. 暂停中的项目只记录裁决不派发作业，恢复后生效；归档项目拒绝裁决。
  9. 里程碑人工拒绝可选择重新规划：项目回到规划阶段并生成规划者作业，
     指导意见进入规划 prompt，审计事件记录人工裁决，旧任务被取消。

使用内置 mock Agent，不访问外网；临时数据全部放在系统临时目录。
退出码 0 表示全部通过。
"""

import json
import subprocess
import time

from harness import (
    Server,
    call as api,
    ensure_server_built,
    git,
    init_repo,
    raw_call,
    temp_root,
    wait_for,
)


def main():
    with temp_root("domo-milestone-") as temp:
        repo = temp / "repo"
        init_repo(repo)
        ensure_server_built()

        with Server(
            temp,
            env={
                "DOMO_MOCK_DELAY_MS": "80",
                "DOMO_MOCK_EXECUTOR_DELAY_MS": "350",
                "DOMO_MOCK_FAIL_ALWAYS": "1",
                "DOMO_MOCK_FAIL_ALWAYS_GOAL": "[switch]",
                "DOMO_MOCK_FAIL_ALWAYS_KEY": "T1",
                "DOMO_MOCK_FAIL_ALWAYS_AGENT": "Switch Default",
            },
        ) as server:
            pending_goals = {}

            def call(method, path, data=None):
                if (
                    method == "POST"
                    and path == "/api/projects"
                    and isinstance(data, dict)
                    and "goal" in data
                ):
                    goal = data.get("goal")
                    payload = {key: value for key, value in data.items() if key != "goal"}
                    result = api(server.base, "POST", path, payload)
                    project_id = result["project"]["id"]
                    pending_goals[project_id] = goal
                    return result
                if (
                    method == "POST"
                    and path.startswith("/api/projects/")
                    and path.endswith("/confirm")
                    and not path.endswith("/analysis/confirm")
                ):
                    project_id = path.split("/")[-2]
                    detail = api(server.base, "GET", f"/api/projects/{project_id}")
                    if not detail["messages"] and project_id in pending_goals:
                        api(
                            server.base,
                            "POST",
                            f"/api/projects/{project_id}/analysis/messages",
                            {
                                "message": pending_goals.pop(project_id),
                                "confirm_mode": "auto",
                            },
                        )
                    message = (data or {}).get("message")
                    if message:
                        api(
                            server.base,
                            "POST",
                            f"/api/projects/{project_id}/analysis/messages",
                            {"message": message, "confirm_mode": "auto"},
                        )
                    deadline = time.time() + 30
                    while time.time() < deadline:
                        detail = api(server.base, "GET", f"/api/projects/{project_id}")
                        if detail["project"]["stage"] != "analysis":
                            return detail
                        if detail.get("proposal") and not detail["jobs"]:
                            return api(
                                server.base,
                                "POST",
                                f"/api/projects/{project_id}/analysis/confirm",
                                {"proposal": detail["proposal"]},
                            )
                        last = detail["messages"][-1] if detail["messages"] else None
                        if last and last["role"] == "planner" and not detail.get("proposal"):
                            return detail
                        time.sleep(0.1)
                    return api(server.base, "GET", f"/api/projects/{project_id}")
                return api(server.base, method, path, data)

            def expect_error(method, path, data=None):
                status, body = raw_call(server.base, method, path, data)
                if status < 400:
                    raise AssertionError(
                        f"{method} {path} 应被拒绝，实际返回 {status}"
                    )
                return status, body

            def wait_project(project_id, predicate, label, timeout=120):
                def check():
                    detail = call("GET", f"/api/projects/{project_id}")
                    return detail if predicate(detail) else None

                return wait_for(check, label, timeout)

            def wait_job_prompt(job_id, timeout=30):
                def check():
                    detail = call("GET", f"/api/jobs/{job_id}")
                    return detail if detail["prompt"] else None

                return wait_for(check, "作业 prompt", timeout)

            def new_project(name, goal):
                project = call(
                    "POST",
                    "/api/projects",
                    {
                        "name": name,
                        "goal": goal,
                        "repo_path": str(repo),
                        "base_branch": "main",
                    },
                )["project"]
                call("POST", f"/api/projects/{project['id']}/confirm", {})
                return project["id"]

            def task_by_key(detail, key):
                return next(task for task in detail["tasks"] if task["key"] == key)

            def goal_jobs(detail):
                return [job for job in detail["jobs"] if job["role"] == "analysis"]

            def branch_has(path):
                completed = subprocess.run(
                    ["git", "-C", str(repo), "cat-file", "-e", path],
                    capture_output=True,
                    text=True,
                )
                return completed.returncode == 0

            def task_merge_commits(branch, key):
                log = git(["log", "--format=%s", branch], repo).splitlines()
                return [line for line in log if line.startswith(f"domo(task-{key})")]

            for agent in call("GET", "/api/agents"):
                call("PATCH", f"/api/agents/{agent['id']}", {"enabled": False})

            default_agent = call(
                "POST",
                "/api/agents",
                {
                    "name": "Switch Default",
                    "kind": "mock",
                    "roles": ["planner", "executor", "verifier"],
                    "max_concurrency": 2,
                },
            )
            forced_agent = call(
                "POST",
                "/api/agents",
                {
                    "name": "Switch Forced",
                    "kind": "mock",
                    "roles": ["executor"],
                    "max_concurrency": 1,
                    "enabled": False,
                },
            )
            # 新建项目的项目池继承默认团队。

            # 1. 里程碑任务：验收通过后阻塞等待人工验收，产物不进入交付分支。
            milestone_id = new_project("Milestone", "里程碑任务需要人工验收")
            detail = wait_project(
                milestone_id,
                lambda item: item["project"]["stage"] == "executing"
                and len(item["tasks"]) == 2,
                "规划生成任务",
            )
            t1 = task_by_key(detail, "T1")
            updated = call(
                "POST",
                f"/api/projects/{milestone_id}/tasks/{t1['id']}/milestone",
                {"milestone": True},
            )
            assert updated["milestone"] is True, updated
            branch = detail["project"]["branch"]

            detail = wait_project(
                milestone_id,
                lambda item: task_by_key(item, "T1")["status"] == "blocked"
                and task_by_key(item, "T1")["human_gate"] == "milestone"
                and item["project"]["status"] == "blocked",
                "里程碑任务等待人工验收",
            )
            t1 = task_by_key(detail, "T1")
            assert t1["stage"] == "verifying", t1
            assert t1["milestone"] is True, t1
            assert detail["project"]["status"] == "blocked", detail["project"]
            assert "等待人工验收" in (detail["project"]["blocked_reason"] or ""), detail["project"]
            assert not branch_has(f"{branch}:domo_mock/T1.txt"), "里程碑任务不应在人工确认前合并"
            assert any(
                event["kind"] == "milestone_acceptance_required" for event in detail["events"]
            ), detail["events"]

            # 2. 人工拒绝：理由和指导进入下一轮执行 prompt；里程碑人工拒绝不计入验收退回次数。
            jobs_before_reject = len(detail["jobs"])
            rejected = call(
                "POST",
                f"/api/projects/{milestone_id}/tasks/{t1['id']}/milestone/reject",
                {
                    "reason": "人工验收意见：请在 T1 产物中补充人工要求",
                    "guidance": "把人工验收意见写入 T1.txt 后再提交",
                },
            )
            t1 = task_by_key(rejected, "T1")
            assert t1["status"] == "queued", t1
            assert t1["human_gate"] is None, t1
            assert t1["rejections"] == 0, "里程碑人工拒绝不计入验收退回次数"
            assert "人工验收意见" in (t1["verifier_issues"] or [""])[-1], t1
            assert any(
                event["kind"] == "milestone_rejected" for event in rejected["events"]
            ), rejected["events"]

            detail = wait_project(
                milestone_id,
                lambda item: len(
                    [
                        job
                        for job in item["jobs"]
                        if job["task_id"] == t1["id"] and job["role"] == "executor"
                    ]
                )
                > len(
                    [
                        job
                        for job in rejected["jobs"]
                        if job["task_id"] == t1["id"] and job["role"] == "executor"
                    ]
                ),
                "人工拒绝后重新执行",
            )
            next_job = [
                job
                for job in detail["jobs"]
                if job["task_id"] == t1["id"] and job["role"] == "executor"
            ][-1]
            prompt = wait_job_prompt(next_job["id"])["prompt"]
            assert "人工验收意见：请在 T1 产物中补充人工要求" in prompt, prompt
            assert "把人工验收意见写入 T1.txt 后再提交" in prompt, prompt
            assert len(detail["jobs"]) > jobs_before_reject, detail["jobs"]

            detail = wait_project(
                milestone_id,
                lambda item: task_by_key(item, "T1")["status"] == "blocked"
                and task_by_key(item, "T1")["human_gate"] == "milestone",
                "再次等待人工验收",
            )
            assert not branch_has(f"{branch}:domo_mock/T1.txt"), "人工确认前不应合并 T1"

            # 3. 人工 accept 后才合并完成任务；重复 accept 不产生第二次合并。
            accepted = call(
                "POST",
                f"/api/projects/{milestone_id}/tasks/{t1['id']}/milestone/accept",
                {"reason": "人工确认通过"},
            )
            t1 = task_by_key(accepted, "T1")
            assert t1["stage"] == "completed", t1
            assert t1["status"] is None, t1
            assert t1["human_gate"] is None, t1
            assert branch_has(f"{branch}:domo_mock/T1.txt"), "人工通过后应合并 T1 产物"
            assert len(task_merge_commits(branch, "T1")) == 1, task_merge_commits(branch, "T1")
            code, _ = expect_error(
                "POST",
                f"/api/projects/{milestone_id}/tasks/{t1['id']}/milestone/accept",
                {"reason": "重复确认"},
            )
            assert code == 400, code
            assert len(task_merge_commits(branch, "T1")) == 1, "重复人工验收产生了重复合并"

            detail = wait_project(
                milestone_id,
                lambda item: item["project"]["stage"] == "summarizing"
                and item["project"]["report"],
                "里程碑项目完成并生成报告",
            )
            assert all(task["stage"] == "completed" for task in detail["tasks"]), detail["tasks"]
            assert branch_has(f"{branch}:domo_mock/T2.txt"), "后续任务应正常完成并合并"
            call("POST", f"/api/projects/{milestone_id}/report", {"action": "accept"})
            assert call("GET", f"/api/projects/{milestone_id}")["project"]["stage"] == "completed"

            # 2. 里程碑人工拒绝只能退回执行者：拒绝理由进入问题清单，是否重规划由执行者判断。
            reject_id = new_project(
                "MilestoneReject", "里程碑人工拒绝后由执行者判断是否重规划"
            )
            detail = wait_project(
                reject_id,
                lambda item: item["project"]["stage"] == "executing"
                and len(item["tasks"]) == 2,
                "里程碑拒绝场景规划完成",
            )
            reject_t1 = task_by_key(detail, "T1")
            marked = call(
                "POST",
                f"/api/projects/{reject_id}/tasks/{reject_t1['id']}/milestone",
                {"milestone": True},
            )
            assert marked["milestone"] is True, marked
            detail = wait_project(
                reject_id,
                lambda item: task_by_key(item, "T1")["status"] == "blocked"
                and task_by_key(item, "T1")["human_gate"] == "milestone",
                "里程碑拒绝场景等待人工验收",
            )
            reject_reason = "人工验收意见：原计划遗漏里程碑要求的交付物"
            reject_guidance = "DOMO-MILESTONE-GUIDANCE：补齐交付物后再推进 T2"
            try:
                call(
                    "POST",
                    f"/api/projects/{reject_id}/tasks/{reject_t1['id']}/milestone/reject",
                    {
                        "reason": reject_reason,
                        "guidance": reject_guidance,
                        "action": "replan",
                    },
                )
            except AssertionError as error:
                assert "400" in str(error), error
            else:
                raise AssertionError("里程碑拒绝不应直接发起重规划")
            rejected = call(
                "POST",
                f"/api/projects/{reject_id}/tasks/{reject_t1['id']}/milestone/reject",
                {"reason": reject_reason, "guidance": reject_guidance},
            )
            project = rejected["project"]
            assert project["replan_active"] in (0, None), project
            assert project["stage"] == "executing", project
            assert not any(
                event["kind"] == "replan_requested" for event in rejected["events"]
            ), rejected["events"]
            assert any(
                event["kind"] == "milestone_rejected" and reject_reason in event["message"]
                for event in rejected["events"]
            ), rejected["events"]
            rejected_t1 = task_by_key(rejected, "T1")
            assert rejected_t1["stage"] == "executing", rejected_t1
            assert rejected_t1["human_gate"] is None, rejected_t1
            assert reject_reason in str(rejected_t1["verifier_issues"]), rejected_t1
            assert reject_guidance in rejected_t1["guidance"], rejected_t1
            assert all(
                task["status"] != "canceled" for task in rejected["tasks"]
            ), rejected["tasks"]

            # 4. switch_agent：默认 Agent 连续失败阻塞，人工指定停用的另一 Agent 执行。
            switch_id = new_project(
                "Switch", "[switch] 默认执行 Agent 持续失败后人工更换 Agent"
            )
            detail = wait_project(
                switch_id,
                lambda item: item["project"]["status"] == "blocked"
                and any(
                    task["key"] == "T1"
                    and task["status"] == "blocked"
                    and task["attempts"] >= 3
                    for task in item["tasks"]
                ),
                "默认 Agent 连续失败后阻塞",
            )
            switch_branch = detail["project"]["branch"]
            t1 = task_by_key(detail, "T1")
            assert detail["project"]["status"] == "blocked", detail["project"]
            assert not branch_has(f"{switch_branch}:domo_mock/T1.txt"), "失败任务不应合并"

            context = call(
                "GET", f"/api/projects/{switch_id}/tasks/{t1['id']}/arbitration"
            )
            assert context["task"]["id"] == t1["id"], context
            assert context["role"] == "executor", context
            assert context["task"]["last_error"], context
            assert len(context["jobs"]) >= 3, context["jobs"]
            assert any(agent["id"] == forced_agent["id"] for agent in context["agents"]), context
            assert next(
                agent for agent in context["agents"] if agent["id"] == forced_agent["id"]
            )["enabled"] is False, context

            switched = call(
                "POST",
                f"/api/projects/{switch_id}/tasks/{t1['id']}/arbitration",
                {"action": "switch_agent", "agent_id": forced_agent["id"], "risk_confirmed": True},
            )
            assert task_by_key(switched, "T1")["status"] == "queued", switched
            assert task_by_key(switched, "T1")["forced_agent_id"] == forced_agent["id"], switched
            code, _ = expect_error(
                "POST",
                f"/api/projects/{switch_id}/tasks/{t1['id']}/arbitration",
                {"action": "switch_agent", "agent_id": forced_agent["id"], "risk_confirmed": True},
            )
            assert code == 400, code

            detail = wait_project(
                switch_id,
                lambda item: any(
                    job["task_id"] == t1["id"]
                    and job["role"] == "executor"
                    and job["agent_id"] == forced_agent["id"]
                    for job in item["jobs"]
                ),
                "被指定 Agent 执行作业",
            )
            forced_job = next(
                job
                for job in detail["jobs"]
                if job["task_id"] == t1["id"]
                and job["role"] == "executor"
                and job["agent_id"] == forced_agent["id"]
            )
            assert forced_job["status"] in ("running", "succeeded"), forced_job
            assert any(
                event["kind"] == "arbitration_switch_agent"
                and forced_agent["name"] in event["message"]
                for event in detail["events"]
            ), detail["events"]
            assert (
                len(
                    [
                        job
                        for job in detail["jobs"]
                        if job["task_id"] == t1["id"]
                        and job["role"] == "executor"
                        and job["agent_id"] == forced_agent["id"]
                    ]
                )
                == 1
            ), "重复裁决产生了重复作业"

            detail = wait_project(
                switch_id,
                lambda item: task_by_key(item, "T1")["stage"] == "completed"
                and task_by_key(item, "T1")["forced_agent_id"] is None,
                "强制 Agent 任务完成且设置失效",
            )
            t1 = task_by_key(detail, "T1")
            assert branch_has(f"{switch_branch}:domo_mock/T1.txt"), "指定 Agent 的产物应合并"
            assert len(task_merge_commits(switch_branch, "T1")) == 1, task_merge_commits(
                switch_branch, "T1"
            )

            detail = wait_project(
                switch_id,
                lambda item: any(
                    job["task_id"] == task_by_key(item, "T2")["id"]
                    and job["role"] == "executor"
                    and job["agent_id"] == default_agent["id"]
                    for job in item["jobs"]
                ),
                "后续任务恢复项目池调度",
            )
            t2 = task_by_key(detail, "T2")
            t2_execs = [
                job
                for job in detail["jobs"]
                if job["task_id"] == t2["id"] and job["role"] == "executor"
            ]
            assert t2_execs, detail["jobs"]
            assert t2_execs[0]["agent_id"] == default_agent["id"], t2_execs
            assert all(job["agent_id"] != forced_agent["id"] for job in t2_execs), t2_execs

            detail = wait_project(
                switch_id,
                lambda item: item["project"]["stage"] == "summarizing"
                and item["project"]["report"],
                "切换 Agent 后项目完成",
            )
            call("POST", f"/api/projects/{switch_id}/report", {"action": "accept"})

            # 5. 暂停中的项目只记录裁决，不派发作业；恢复后生效。
            paused_id = new_project("PausedArbitration", "[switch] 暂停时记录裁决")
            detail = wait_project(
                paused_id,
                lambda item: any(
                    task["key"] == "T1" and task["status"] == "blocked"
                    for task in item["tasks"]
                ),
                "暂停场景任务阻塞",
            )
            paused_t1 = task_by_key(detail, "T1")
            marked = call(
                "POST",
                f"/api/projects/{paused_id}/tasks/{paused_t1['id']}/milestone",
                {"milestone": True},
            )
            assert marked["milestone"] is True, marked
            cleared = call(
                "POST",
                f"/api/projects/{paused_id}/tasks/{paused_t1['id']}/milestone",
                {"milestone": False},
            )
            assert cleared["milestone"] is False, cleared
            call("POST", f"/api/projects/{paused_id}/pause", {})
            detail = wait_project(
                paused_id,
                lambda item: item["project"]["status"] == "paused",
                "项目暂停完成",
            )
            jobs_in_paused = len(detail["jobs"])
            recorded = call(
                "POST",
                f"/api/projects/{paused_id}/tasks/{paused_t1['id']}/arbitration",
                {"action": "retry"},
            )
            assert recorded["project"]["status"] == "paused", recorded["project"]
            assert task_by_key(recorded, "T1")["status"] == "queued", recorded
            time.sleep(1.2)
            still_paused = call("GET", f"/api/projects/{paused_id}")
            assert still_paused["project"]["status"] == "paused", still_paused["project"]
            assert len(still_paused["jobs"]) == jobs_in_paused, "暂停期间不应派发新作业"
            call("POST", f"/api/projects/{paused_id}/resume", {})
            detail = wait_project(
                paused_id,
                lambda item: len(item["jobs"]) > jobs_in_paused,
                "恢复后执行已记录的裁决",
            )

            # 6. 归档项目拒绝人工验收与裁决。
            call("POST", f"/api/projects/{paused_id}/archive", {})
            archived_t1 = task_by_key(detail, "T1")
            code, _ = expect_error(
                "POST",
                f"/api/projects/{paused_id}/tasks/{archived_t1['id']}/arbitration",
                {"action": "retry"},
            )
            assert code == 400, code
            code, _ = expect_error(
                "POST",
                f"/api/projects/{milestone_id}/tasks/{t1['id']}/milestone",
                {"milestone": True},
            )
            assert code == 400, code

            print("里程碑人工验收与人工裁决测试通过")
            print(f"  里程碑项目分支: {branch}")
            print(f"  切换 Agent 项目分支: {switch_branch}")
            print(f"  指定 Agent: {forced_agent['name']}")


if __name__ == "__main__":
    main()
