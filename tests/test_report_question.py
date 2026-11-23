#!/usr/bin/env python3
"""报告问答链路测试。

覆盖范围：
  1. 提问派发报告作者的续期作业并写回答复消息；
  2. 问答不修改报告、不改变项目验收状态；
  3. 同一时间只允许一个问答，答复完成后可再次提问。

使用内置 mock Agent，不访问外网；退出码 0 表示全部通过。
"""

from harness import Server, ensure_server_built, init_repo, raw_call, temp_root, wait_for


def make_server(temp, env=None):
    temp.mkdir(parents=True, exist_ok=True)
    return Server(temp, env={"DOMO_MOCK_DELAY_MS": "1500", **(env or {})})


def prepare_agents(call):
    for agent in call("GET", "/api/agents"):
        call("PATCH", f"/api/agents/{agent['id']}", {"enabled": False})
    call(
        "POST",
        "/api/agents",
        {
            "name": "Question Mock",
            "kind": "mock",
            "roles": ["planner", "executor", "verifier"],
            "max_concurrency": 2,
        },
    )


def create_running_project(call, repo, goal):
    project = call(
        "POST",
        "/api/projects",
        {"name": "ReportQuestion", "repo_path": str(repo), "base_branch": "main"},
    )["project"]
    call(
        "POST",
        f"/api/projects/{project['id']}/analysis/messages",
        {"message": goal, "confirm_mode": "auto"},
    )
    return project["id"]


def wait_for_report(call, project_id, timeout=120):
    def check():
        detail = call("GET", f"/api/projects/{project_id}")
        if (
            detail["project"]["stage"] == "analysis"
            and (detail.get("proposal") or {}).get("replan_impact")
            and not any(
                job["role"] == "analysis" and job["status"] == "running"
                for job in detail["jobs"]
            )
        ):
            call(
                "POST",
                f"/api/projects/{project_id}/analysis/confirm",
                {"proposal": detail["proposal"]},
            )
            return None
        if (
            detail["project"]["stage"] == "summarizing"
            and detail["project"]["report"]
            and any(event["kind"] == "report_ready" for event in detail["events"])
        ):
            return detail
        return None

    return wait_for(check, "项目报告", timeout)


def wait_for_answer(call, project_id, count, timeout=90):
    def check():
        detail = call("GET", f"/api/projects/{project_id}")
        answers = [message for message in detail["messages"] if message["role"] == "assistant"]
        return detail if len(answers) >= count else None

    return wait_for(check, f"第 {count} 条报告答复", timeout)


def test_question_is_answered_without_changing_report(temp, repo):
    with make_server(temp / "question") as server:
        call = server.call
        prepare_agents(call)
        project_id = create_running_project(call, repo, "[single] 报告提问后由作者会话答复")
        detail = wait_for_report(call, project_id)
        report = detail["project"]["report"]
        status_before = detail["project"]["status"]

        call(
            "POST",
            f"/api/projects/{project_id}/report",
            {"action": "comment", "feedback": "为什么不继续执行直到完成首要目标？"},
        )

        # 第二个提问必须被单问答闸门拒绝，而不是并排再派发一个作业。
        status, body = raw_call(
            server.base,
            "POST",
            f"/api/projects/{project_id}/report",
            {"action": "comment", "feedback": "第二个问题"},
        )
        assert status == 409, (status, body)

        detail = wait_for_answer(call, project_id, 1)
        answer = [m for m in detail["messages"] if m["role"] == "assistant"][0]
        assert "为什么不继续执行" in answer["content"], answer
        assert detail["project"]["report"] == report, "问答不应改写报告"
        assert detail["project"]["stage"] == "summarizing", detail["project"]
        assert detail["project"]["status"] == status_before, detail["project"]
        kinds = [event["kind"] for event in detail["events"]]
        assert "report_answered" in kinds, kinds
        assert any(job["role"] == "summary" for job in detail["jobs"]), detail["jobs"]

        # 答复完成后重新开放提问。
        call(
            "POST",
            f"/api/projects/{project_id}/report",
            {"action": "comment", "feedback": "第二个问题"},
        )
        detail = wait_for_answer(call, project_id, 2)
        answers = [m for m in detail["messages"] if m["role"] == "assistant"]
        assert "第二个问题" in answers[-1]["content"], answers


def main():
    with temp_root("domo-report-question-") as temp:
        repo = temp / "repo"
        init_repo(repo)
        ensure_server_built()
        test_question_is_answered_without_changing_report(temp, repo)
    print("report question: ok")


if __name__ == "__main__":
    main()
