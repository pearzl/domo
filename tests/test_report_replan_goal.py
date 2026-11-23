#!/usr/bin/env python3
"""报告驳回后方案的目标锁定测试。

覆盖：驳回报告 -> 规划者返回方案但复述目标措辞不同 -> 沿用锁定目标进入
项目分析阶段，不再逐字比对把方案判为修改目标。

使用内置 mock Agent，不访问外网；退出码 0 表示全部通过。
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import Server, ensure_server_built, init_repo, temp_root, wait_for
from test_report_question import create_running_project, prepare_agents, wait_for_report


GOAL = "[single] 驳回报告后方案沿用锁定目标"
FEEDBACK = "继续完成首要目标"


def make_server(temp):
    temp.mkdir(parents=True, exist_ok=True)
    return Server(
        temp,
        env={
            "DOMO_MOCK_DELAY_MS": "200",
            "DOMO_MOCK_SUMMARY_REPLAN": "1",
        },
    )


def wait_for_replan(call, project_id, timeout=90):
    def check():
        detail = call("GET", f"/api/projects/{project_id}")
        project = detail["project"]
        if project["stage"] == "analysis" and project.get("replan_active"):
            return detail
        return None

    return wait_for(check, "报告驳回后进入重规划", timeout)


def main():
    with temp_root("domo-report-replan-goal-") as temp:
        repo = temp / "repo"
        init_repo(repo)
        ensure_server_built()
        with make_server(temp / "case") as server:
            call = server.call
            prepare_agents(call)
            project_id = create_running_project(call, repo, GOAL)
            wait_for_report(call, project_id)

            call(
                "POST",
                f"/api/projects/{project_id}/report",
                {"action": "reject", "feedback": FEEDBACK},
            )
            detail = wait_for_replan(call, project_id)

            project = detail["project"]
            assert project["goal"].strip() == GOAL, project
            assert project["replan_source"] == "report_reject", project
            kinds = [event["kind"] for event in detail["events"]]
            assert "report_rejected" in kinds, kinds
            assert "report_replan_prepared" in kinds, kinds

            # 方案的目标必须是锁定目标，不带 mock 复述的措辞差异。
            proposal = detail.get("proposal") or {}
            assert proposal.get("goal", "").strip() == GOAL, proposal

            # 不应再有总结作业因目标差异反复失败。
            summary_jobs = [job for job in detail["jobs"] if job["role"] == "summary"]
            assert not any(
                job["status"] == "failed"
                and "已确认目标" in (job.get("error") or "")
                for job in summary_jobs
            ), summary_jobs

    print("report replan goal: ok")


if __name__ == "__main__":
    main()
