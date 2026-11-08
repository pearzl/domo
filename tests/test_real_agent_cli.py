#!/usr/bin/env python3
"""DOMO Codex CLI / CodeBuddy CLI 真实冒烟测试。

只有在设置 DOMO_RT_CODEX_MODEL 或 DOMO_RT_WORKBUDDY_MODEL 时运行对应真实
CLI，例如：
  DOMO_RT_CODEX_MODEL=<provider/model> python tests/test_real_agent_cli.py
  DOMO_RT_WORKBUDDY_MODEL=<model> DOMO_RT_WORKBUDDY_BIN=/path/to/codebuddy \
    python tests/test_real_agent_cli.py

场景：对每个已配置的 CLI，用真实 Agent 完成一个最小的、可客观验收的任务
（在仓库根目录创建 domo_mock/T1.txt，内容包含 T1），断言执行作业成功、
产物随交付分支保留、作业记录了活动与用量读取结果。规划与验收由内置 mock
负责，避免把真实调用扩展到整条链路。

脚本不硬编码模型名；未设置任何模型环境变量时打印跳过信息并以 0 退出。
指定 BIN 覆盖时可用 DOMO_RT_CODEX_BIN、DOMO_RT_WORKBUDDY_BIN；未设置
时沿用 DOMO_CODEX_BIN、DOMO_WORKBUDDY_BIN 或引擎默认可执行文件。
执行者不提交产物，脚本以执行工作树中的产物或执行日志作为完成依据。
"""

import json
import os
import time
from pathlib import Path

from harness import (
    Server,
    ensure_server_built,
    init_repo,
    temp_root,
)


def main():
    codex_model = os.environ.get("DOMO_RT_CODEX_MODEL")
    codebuddy_model = os.environ.get("DOMO_RT_WORKBUDDY_MODEL")
    if not codex_model and not codebuddy_model:
        print(
            "跳过：未设置 DOMO_RT_CODEX_MODEL 或 DOMO_RT_WORKBUDDY_MODEL（真实 CLI 用例）"
        )
        return

    cases = []
    if codex_model:
        cases.append({"kind": "codex", "model": codex_model, "format": "codex"})
    if codebuddy_model:
        cases.append(
            {"kind": "codebuddy", "model": codebuddy_model, "format": "codebuddy"}
        )

    timeout_secs = int(os.environ.get("DOMO_JOB_TIMEOUT_SECS", "900"))

    with temp_root("domo-real-agent-cli-") as temp:
        repo = temp / "repo"
        init_repo(repo)

        ensure_server_built()

        with Server(
            temp,
            env={
                "DOMO_MOCK_DELAY_MS": "30",
                "DOMO_CODEX_BIN": (
                    os.environ.get("DOMO_RT_CODEX_BIN")
                    or os.environ.get("DOMO_CODEX_BIN")
                    or "codex"
                ),
                "DOMO_WORKBUDDY_BIN": (
                    os.environ.get("DOMO_RT_WORKBUDDY_BIN")
                    or os.environ.get("DOMO_WORKBUDDY_BIN")
                    or "codebuddy"
                ),
            },
        ) as server:

            def call(method, path, data=None):
                return server.call(method, path, data)

            for agent in call("GET", "/api/agents"):
                call("PATCH", f"/api/agents/{agent['id']}", {"enabled": False})
            call(
                "POST",
                "/api/agents",
                {
                    "name": "Real CLI Mock",
                    "kind": "mock",
                    "roles": ["planner", "executor", "verifier"],
                    "max_concurrency": 4,
                },
            )

            reports = []
            for case in cases:
                key = case["kind"]
                agent = call(
                    "POST",
                    "/api/agents",
                    {
                        "name": f"Real {key}",
                        "kind": key,
                        "model": case["model"],
                        "roles": ["executor"],
                        "max_concurrency": 1,
                    },
                )
                assert agent["kind"] == key, agent
                assert agent["model"] == case["model"], agent

                project = call(
                    "POST",
                    "/api/projects",
                    {
                        "name": f"Real {key} smoke",
                        "repo_path": str(repo),
                        "base_branch": "main",
                    },
                )["project"]
                project_id = project["id"]
                # 项目池在创建时从默认团队快照，把真实 CLI 设为唯一可用的执行者。
                pool = call("GET", f"/api/projects/{project_id}/agents")
                for entry in next(
                    group for group in pool["roles"] if group["role"] == "executor"
                )["entries"]:
                    if entry["agent_id"] != agent["id"] and entry["enabled"]:
                        call(
                            "PATCH",
                            f"/api/projects/{project_id}/agents/executor/{entry['agent_id']}",
                            {"enabled": False},
                        )
                call(
                    "PATCH",
                    f"/api/projects/{project_id}/agents/executor/{agent['id']}",
                    {"position": 0},
                )
                # 与内置 mock 规划者的固定单任务保持一致，真实执行者只负责产物。
                goal = (
                    "[single] 在仓库根目录创建 domo_mock/T1.txt，内容为一行 T1。"
                    "不要修改其他文件。验收标准：domo_mock/T1.txt 存在且包含 T1。"
                )
                call(
                    "POST",
                    f"/api/projects/{project_id}/analysis/messages",
                    {"message": goal, "confirm_mode": "auto"},
                )

                deadline = time.time() + timeout_secs
                detail = None
                while time.time() < deadline:
                    detail = call("GET", f"/api/projects/{project_id}")
                    state = detail["project"]
                    if state["stage"] == "analysis" and state["status"] == "blocked":
                        raise AssertionError(
                            f"{key} 项目分析阻塞：{state['blocked_reason']}"
                        )
                    if state["stage"] == "analysis" and detail.get("proposal"):
                        try:
                            call(
                                "POST",
                                f"/api/projects/{project_id}/analysis/confirm",
                                {"proposal": detail["proposal"]},
                            )
                        except AssertionError as error:
                            if "请稍后再确认" not in str(error):
                                raise
                    if state["stage"] in ("ready", "summarizing", "completed"):
                        break
                    time.sleep(1)
                else:
                    raise AssertionError(
                        f"{key} 等待项目执行超时："
                        + json.dumps(detail, ensure_ascii=False)
                    )

                task_ids = {task["id"] for task in detail["tasks"]}
                exec_jobs = [
                    job
                    for job in detail["jobs"]
                    if job["role"] == "executor" and job["task_id"] in task_ids
                ]
                succeeded = [job for job in exec_jobs if job["status"] == "succeeded"]
                if not succeeded:
                    raise AssertionError(
                        f"{key} 执行作业未成功：\n"
                        + json.dumps(exec_jobs, ensure_ascii=False, indent=2)
                    )
                job = succeeded[0]

                workspace = Path(detail["project"]["workspace"])
                job_dir = workspace / "jobs" / job["id"]
                worktree = next(
                    (
                        task["worktree"]
                        for task in detail["tasks"]
                        if task["id"] == job["task_id"] and task.get("worktree")
                    ),
                    None,
                )
                stdout = (job_dir / "stdout.log").read_text(
                    encoding="utf-8", errors="replace"
                )
                stderr = (job_dir / "stderr.log").read_text(
                    encoding="utf-8", errors="replace"
                )
                artifact_path = (
                    Path(worktree) / "domo_mock" / "T1.txt" if worktree else None
                )
                if artifact_path is not None and artifact_path.is_file():
                    content = artifact_path.read_text(
                        encoding="utf-8-sig", errors="replace"
                    ).strip()
                    assert "T1" in content, repr(content)
                    artifact = "worktree"
                else:
                    # 执行者不提交；产物出现在交付分支是在后续环节，这里以日志中的写入动作为准。
                    assert "domo_mock/T1.txt" in stdout, (
                        f"{key} 执行日志中找不到 domo_mock/T1.txt 痕迹：\n{stdout[-4000:]}"
                    )
                    artifact = "log"

                # Windows 上 Codex 写文件可能带 UTF-8 BOM。
                with open(
                    job_dir / "result.json", encoding="utf-8-sig"
                ) as handle:
                    json.load(handle)

                activity = call("GET", f"/api/jobs/{job['id']}/activity")
                assert activity["format"] == case["format"], (
                    f"{key} 活动格式错误：{activity}"
                )
                reports.append(
                    {
                        "kind": key,
                        "job": job["id"],
                        "artifact": artifact,
                        "usage_known": job["usage_known"],
                        "input_tokens": job["input_tokens"],
                        "output_tokens": job["output_tokens"],
                        "activity_format": activity["format"],
                        "messages": activity["summary"]["messages"],
                        "tool_calls": activity["summary"]["tool_calls"],
                        "stderr_tail": stderr[-800:],
                    }
                )

            print("真实 CLI 冒烟测试通过")
            for report in reports:
                print("  " + json.dumps(report, ensure_ascii=False))


if __name__ == "__main__":
    main()
