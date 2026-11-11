import { describe, expect, it } from "vitest";
import type { JobSummary, VerificationHistory, VerificationRecord } from "../types";
import {
  HISTORY_VERDICT_LABELS,
  TASK_HISTORY_ALIGNED_LABEL,
  TASK_HISTORY_FILTER_LABEL,
  TASK_HISTORY_JOBS_LABEL,
  TASK_HISTORY_UNLINKED_VERIFIERS,
  alignHistory,
  filterFailedRounds,
  groupExecutionRounds,
  roundAnchorId,
  taskHistory,
  unlinkedVerifiersLabel,
} from "./taskHistory";

function at(minute: number): string {
  return `2026-01-10T10:${String(minute).padStart(2, "0")}:00Z`;
}

function beforeFirst(minute: number): string {
  return `2026-01-10T09:${String(minute).padStart(2, "0")}:00Z`;
}

function job(overrides: Partial<JobSummary> & { id: string }): JobSummary {
  return {
    execution_job_id: overrides.role === "verifier" ? "e1" : null,
    project_id: "p1",
    task_id: "t1",
    role: "executor",
    agent_id: null,
    agent_name: "执行者",
    status: "succeeded",
    attempt: 1,
    round: 1,
    error: null,
    exit_code: 0,
    failure_kind: null,
    failure_summary: null,
    input_tokens: 10,
    output_tokens: 20,
    cache_read_tokens: null,
    cache_write_tokens: null,
    reasoning_tokens: null,
    cost: 0.01,
    duration_ms: 60_000,
    usage_known: true,
    started_at: at(0),
    finished_at: at(1),
    created_at: at(0),
    ...overrides,
  };
}

function record(
  overrides: Partial<VerificationRecord> & { id: string; round: number },
): VerificationRecord {
  return {
    attempt: 1,
    execution_job_id: "e1",
    status: "succeeded",
    passed: true,
    reason: "符合验收标准",
    issues: [],
    parsed: true,
    parse_error: null,
    raw_excerpt: null,
    agent_id: null,
    agent_name: "验收者",
    started_at: null,
    finished_at: null,
    usage_known: true,
    ...overrides,
  };
}

function history(verifications: VerificationRecord[], truncated = false): VerificationHistory {
  return {
    project_id: "p1",
    task_id: "t1",
    total: verifications.length,
    limit: 50,
    truncated,
    verifications,
  };
}

const executor1 = job({ id: "e1", attempt: 1, created_at: at(0) });
const executor2 = job({ id: "e2", attempt: 1, round: 2, created_at: at(10) });
const executor3 = job({ id: "e3", attempt: 1, round: 3, created_at: at(20) });
const verifier1 = job({
  id: "v1",
  role: "verifier",
  attempt: 1,
  created_at: at(5),
  agent_name: "验收者一",
});
const verifier2 = job({
  id: "v2",
  execution_job_id: "e2",
  role: "verifier",
  round: 2,
  attempt: 1,
  created_at: at(15),
  agent_name: "验收者二",
});

describe("按服务端下发的轮号聚合验收尝试", () => {
  it("等待验证与上级决策保留原执行轮，不增加失败次数", () => {
    for (const action of ["wait", "review"] as const) {
      const result = alignHistory([executor1, verifier1], history([
        record({ id: "v1", round: 1, passed: false, next_action: action }),
      ]));
      expect(result[0].verdict).toBe(action === "wait" ? "waiting" : "review");
      expect(result[0].verifierAttempts.failed).toBe(0);
    }
  });

  it("轮号相同的执行作业归入同一轮，不看时间先后", () => {
    const retried = job({ id: "e2", attempt: 2, round: 1, created_at: at(5) });
    const verifier = job({ id: "v1", role: "verifier", created_at: at(6) });
    const result = groupExecutionRounds([executor1, retried], [verifier]);
    expect(result.rounds).toHaveLength(1);
    expect(result.rounds[0].round).toBe(1);
    expect(result.rounds[0].executors.map((entry) => entry.id)).toEqual(["e1", "e2"]);
    expect(result.rounds[0].verifiers.map((entry) => entry.id)).toEqual(["v1"]);
  });

  it("1 次执行 + 3 次验收（2 次失败）只产生 1 轮并汇总为 3 次尝试、2 次失败", () => {
    const rejected = job({ id: "v1", role: "verifier", created_at: at(5) });
    const crashed = job({
      id: "v2",
      role: "verifier",
      created_at: at(6),
      status: "failed",
      error: "验收进程异常退出",
    });
    const passed = job({ id: "v3", role: "verifier", created_at: at(7) });
    const result = taskHistory(
      [executor1, rejected, crashed, passed],
      history([
        record({ id: "v1", round: 1, passed: false, reason: "缺少测试" }),
        record({ id: "v3", round: 1, passed: true, reason: "符合验收标准" }),
      ]),
      "ready",
    );
    expect(result.rounds).toHaveLength(1);
    expect(result.rounds[0].round).toBe(1);
    expect(result.rounds[0].executor?.id).toBe("e1");
    expect(result.rounds[0].verifiers.map((entry) => entry.id)).toEqual([
      "v1",
      "v2",
      "v3",
    ]);
    expect(result.rounds[0].verifierAttempts.total).toBe(3);
    expect(result.rounds[0].verifierAttempts.failed).toBe(2);
    expect(result.rounds[0].verifierAttempts.latest?.id).toBe("v3");
    expect(result.rounds[0].verdict).toBe("passed");
    expect(result.rounds[0].closed).toBe(true);
    // 轮内两次失败尝试属于同一轮，最终通过，不算问题轮。
    expect(result.rounds[0].failed).toBe(false);
  });

  it("同一轮的重新验收合并到该轮，汇总 2 次尝试", () => {
    const rejected = job({ id: "v1", role: "verifier", created_at: at(5) });
    const retry = job({ id: "v2", role: "verifier", created_at: at(6) });
    const rounds = alignHistory(
      [executor1, rejected, retry],
      history([
        record({ id: "v1", round: 1, passed: false, reason: "缺少测试" }),
        record({ id: "v2", round: 1, passed: true, reason: "补充测试后通过" }),
      ]),
    );
    expect(rounds).toHaveLength(1);
    expect(rounds[0].verifiers.map((entry) => entry.id)).toEqual(["v1", "v2"]);
    expect(rounds[0].verifierAttempts).toMatchObject({ total: 2, failed: 1 });
    expect(rounds[0].verifierAttempts.latest?.id).toBe("v2");
    expect(rounds[0].verdict).toBe("passed");
  });

  it("执行作业失败后重新派发不推进轮次，未闭合轮仍只有一轮", () => {
    const failed = job({ id: "e1", attempt: 1, status: "failed", error: "进程异常退出" });
    const retry = job({ id: "e2", attempt: 2, created_at: at(5) });
    const verifier = job({
      id: "v1",
      role: "verifier",
      execution_job_id: "e2",
      status: "running",
      created_at: at(6),
    });
    const rounds = alignHistory([failed, retry, verifier], history([]));
    expect(rounds).toHaveLength(1);
    expect(rounds[0].round).toBe(1);
    expect(rounds[0].executors.map((entry) => entry.id)).toEqual(["e1", "e2"]);
    expect(rounds[0].closed).toBe(false);
    expect(rounds[0].failed).toBe(true);
  });

  it("从未成功执行就被阻塞的任务只有未闭合的第 1 轮", () => {
    const rounds = alignHistory([
      job({ id: "e1", attempt: 1, status: "failed", error: "进程启动失败" }),
      job({ id: "e2", attempt: 2, status: "canceled", error: "人工停止" }),
    ]);
    expect(rounds).toHaveLength(1);
    expect(rounds[0].round).toBe(1);
    expect(rounds[0].closed).toBe(false);
    expect(rounds[0].failed).toBe(true);
    expect(rounds[0].verifier).toBeNull();
  });

  it("轮内失败后重新执行并通过只闭合一轮", () => {
    const failed = job({ id: "e1", status: "failed", error: "boom" });
    const retry = job({ id: "e2", created_at: at(5) });
    const passed = job({
      id: "v1",
      role: "verifier",
      execution_job_id: "e2",
      created_at: at(6),
    });
    const rounds = alignHistory(
      [failed, retry, passed],
      history([record({ id: "v1", round: 1 })]),
    );
    expect(rounds).toHaveLength(1);
    expect(rounds[0].closed).toBe(true);
    expect(rounds[0].verdict).toBe("passed");
    expect(rounds[0].failed).toBe(false);
  });

  it("退回后的执行作业按轮号进入第 2 轮，验收各归其轮", () => {
    const result = taskHistory(
      [executor1, verifier1, executor2, verifier2],
      history([
        record({ id: "v1", round: 1, passed: false, reason: "缺少测试" }),
        record({ id: "v2", round: 2 }),
      ]),
      "ready",
    );
    expect(result.rounds.map((round) => round.round)).toEqual([1, 2]);
    expect(result.rounds[0].executor?.id).toBe("e1");
    expect(result.rounds[0].verifiers.map((entry) => entry.id)).toEqual(["v1"]);
    expect(result.rounds[0].verdict).toBe("rejected");
    expect(result.rounds[0].verifierAttempts).toMatchObject({ total: 1, failed: 1 });
    expect(result.rounds[1].executor?.id).toBe("e2");
    expect(result.rounds[1].verifiers.map((entry) => entry.id)).toEqual(["v2"]);
    expect(result.rounds[1].verdict).toBe("passed");
  });

  it("尚未验收的最新轮次照常显示并标注未闭合", () => {
    const result = taskHistory(
      [executor1, verifier1, executor2, verifier2, executor3],
      history([
        record({ id: "v1", round: 1, passed: false }),
        record({ id: "v2", round: 2 }),
      ]),
      "ready",
    );
    expect(result.rounds.map((round) => round.round)).toEqual([1, 2, 3]);
    expect(result.rounds[2].closed).toBe(false);
    expect(result.rounds[2].verifier).toBeNull();
    expect(result.rounds[2].verdict).toBe("none");
    expect(result.rounds[2].verifierAttempts).toEqual({
      total: 0,
      failed: 0,
      latest: null,
    });
  });

  it("退回后尚未重新派发时补一个空的当前轮，轮号等于退回次数加一", () => {
    const result = taskHistory(
      [executor1, verifier1],
      history([record({ id: "v1", round: 1, passed: false, reason: "缺少测试" })]),
      "ready",
      2,
    );
    expect(result.rounds.map((round) => round.round)).toEqual([1, 2]);
    expect(result.rounds[0].verdict).toBe("rejected");
    expect(result.rounds[1].executor).toBeNull();
    expect(result.rounds[1].closed).toBe(false);
    expect(result.rounds[1].verdict).toBe("none");
  });

  it("历史只保留轮次与作业元信息，不携带结果或原因长文本", () => {
    const rounds = alignHistory([executor1]);
    expect("resultLine" in rounds[0]).toBe(false);
    expect("resultText" in rounds[0]).toBe(false);
    expect("reason" in rounds[0]).toBe(false);
    expect(rounds[0].executor?.id).toBe("e1");
    expect(rounds[0].executor?.statusLabel).toBe("成功");
    expect(rounds[0].executor?.durationKnown).toBe(true);
    expect(rounds[0].executor?.usageKnown).toBe(true);

    const withRecord = alignHistory(
      [executor1, verifier1],
      history([record({ id: "v1", round: 1, passed: false, reason: "缺少测试" })]),
    );
    expect(withRecord[0].verifiers[0].verdict).toBe("rejected");
    expect("resultLine" in withRecord[0].verifiers[0]).toBe(false);
    expect("reason" in withRecord[0]).toBe(false);
  });
});

describe("未关联执行的验收作业", () => {
  it("轮号为 0 的验收作业计入 unlinked，不占用轮次", () => {
    const early = job({
      id: "v0",
      execution_job_id: null,
      role: "verifier",
      round: 0,
      created_at: beforeFirst(59),
    });
    const unanchored = job({
      id: "v1",
      role: "verifier",
      execution_job_id: null,
      round: 0,
      created_at: at(5),
    });
    const result = taskHistory(
      [executor1, early, unanchored],
      history([record({ id: "v1", round: 0 })]),
      "ready",
    );
    expect(result.rounds).toHaveLength(1);
    expect(result.rounds[0].verifiers).toEqual([]);
    expect(result.unlinkedVerifiers).toBe(2);
  });

  it("没有验收作业时 unlinked 为零，筛选后为空", () => {
    const result = taskHistory([executor1], null, "loading");
    expect(result.rounds).toHaveLength(1);
    expect(result.unlinkedVerifiers).toBe(0);
    expect(filterFailedRounds(result.rounds, true)).toEqual([]);
  });

  it("未关联提示文案固定", () => {
    expect(TASK_HISTORY_UNLINKED_VERIFIERS).toBe(
      "有 {count} 次验收作业没有可关联的执行轮",
    );
    expect(unlinkedVerifiersLabel(2)).toBe("有 2 次验收作业没有可关联的执行轮");
  });
});

describe("验收结论", () => {
  it("验收作业全部失败且无结论时判为验收异常", () => {
    const rounds = alignHistory([
      executor1,
      job({ id: "v1", role: "verifier", created_at: at(5), status: "failed", error: "第一次异常" }),
      job({ id: "v2", role: "verifier", created_at: at(6), status: "failed", error: "第二次异常" }),
    ]);
    expect(rounds).toHaveLength(1);
    expect(rounds[0].verdict).toBe("error");
    expect(HISTORY_VERDICT_LABELS.error).toBe("验收异常");
    expect(rounds[0].failed).toBe(true);
    expect(rounds[0].verifierAttempts).toMatchObject({ total: 2, failed: 2 });
  });

  it("验收尚未结束时待验收，不计为失败", () => {
    const rounds = alignHistory([
      executor1,
      job({ id: "v1", role: "verifier", created_at: at(5), status: "running" }),
    ]);
    expect(rounds[0].verdict).toBe("pending");
    expect(rounds[0].failed).toBe(false);
    expect(rounds[0].running).toBe(true);
    expect(rounds[0].verifierAttempts).toMatchObject({ total: 1, failed: 0 });
  });

  it("最近一次有结论的验收决定本轮结论", () => {
    const rounds = alignHistory(
      [
        executor1,
        job({ id: "v1", role: "verifier", created_at: at(5) }),
        job({ id: "v2", role: "verifier", created_at: at(6), status: "running" }),
      ],
      history([record({ id: "v1", round: 1 })]),
    );
    expect(rounds[0].verdict).toBe("passed");
    expect(rounds[0].running).toBe(true);
  });

  it("执行失败的轮次计入问题轮", () => {
    const rounds = alignHistory([
      job({ id: "e1", status: "failed", error: "boom" }),
      job({ id: "v1", role: "verifier", created_at: at(5) }),
    ]);
    expect(rounds[0].verdict).toBe("pending");
    expect(rounds[0].failed).toBe(true);
  });
});

describe("乱序、截断与筛选", () => {
  const ordered = [executor1, verifier1, executor2, verifier2, executor3];
  const historyInput = history([
    record({ id: "v1", round: 1, passed: false }),
    record({ id: "v2", round: 2 }),
  ]);

  it("同一组作业任意顺序得到同一组轮次与尝试汇总", () => {
    const expected = alignHistory(ordered, historyInput);
    const permutations = [
      [...ordered].reverse(),
      [verifier2, executor3, verifier1, executor1, executor2],
      [executor2, executor1, executor3, verifier2, verifier1],
    ];
    for (const input of permutations) {
      const rounds = alignHistory(input, historyInput);
      expect(
        rounds.map((round) => [
          round.round,
          round.executor?.id,
          round.verifiers.map((entry) => entry.id),
          round.verifierAttempts.total,
        ]),
      ).toEqual(
        expected.map((round) => [
          round.round,
          round.executor?.id,
          round.verifiers.map((entry) => entry.id),
          round.verifierAttempts.total,
        ]),
      );
    }
  });

  it("验收记录截断时仍按作业轮号归轮，不重新编号", () => {
    const roundOne = job({ id: "v1", role: "verifier", execution_job_id: "e1", created_at: at(5) });
    const roundTwo = job({ id: "v2", role: "verifier", execution_job_id: "e2", round: 2, created_at: at(15) });
    const lateVerifier = job({ id: "v3", role: "verifier", execution_job_id: "e3", round: 3, created_at: at(25) });
    const rounds = alignHistory(
      [executor1, roundOne, executor2, roundTwo, executor3, lateVerifier],
      history([record({ id: "v3", round: 3 })], true),
    );
    expect(rounds.map((round) => round.round)).toEqual([1, 2, 3]);
    expect(rounds[0].verifiers.map((entry) => entry.id)).toEqual(["v1"]);
    expect(rounds[2].verifiers.map((entry) => entry.id)).toEqual(["v3"]);
  });

  it("执行作业被截断时保留服务端轮号，不从头重排", () => {
    const lateExecutor1 = job({ id: "e3", round: 3, created_at: at(20) });
    const lateExecutor2 = job({ id: "e4", round: 4, created_at: at(30) });
    const lateVerifier1 = job({
      id: "v3",
      execution_job_id: "e3",
      role: "verifier",
      round: 3,
      created_at: at(25),
    });
    const lateVerifier2 = job({
      id: "v4",
      execution_job_id: "e4",
      role: "verifier",
      round: 4,
      created_at: at(35),
    });
    const rounds = alignHistory(
      [lateExecutor1, lateVerifier1, lateExecutor2, lateVerifier2],
      history([record({ id: "v3", round: 3 }), record({ id: "v4", round: 4, passed: false })], true),
    );
    expect(rounds.map((round) => round.round)).toEqual([3, 4]);
    expect(rounds[0].executor?.id).toBe("e3");
    expect(rounds[0].verifiers.map((entry) => entry.id)).toEqual(["v3"]);
    expect(rounds[1].executor?.id).toBe("e4");
    expect(rounds[1].verifiers.map((entry) => entry.id)).toEqual(["v4"]);
  });

  it("分组纯函数只按轮号归轮，轮号为 0 的验收归入未关联", () => {
    const grouping = groupExecutionRounds(
      [executor1, executor2],
      [verifier1, job({ id: "v9", role: "verifier", round: 0 })],
    );
    expect(grouping.rounds.map((entry) => entry.round)).toEqual([1, 2]);
    expect(grouping.rounds[0].verifiers.map((entry) => entry.id)).toEqual(["v1"]);
    expect(grouping.unlinked.map((entry) => entry.id)).toEqual(["v9"]);

    const onlyVerifier = groupExecutionRounds([], [job({ id: "v8", role: "verifier", round: 0 })]);
    expect(onlyVerifier.rounds).toEqual([]);
    expect(onlyVerifier.unlinked.map((entry) => entry.id)).toEqual(["v8"]);
  });

  it("非任务作业（规划、总结）不进入历史", () => {
    const rounds = alignHistory([
      executor1,
      job({ id: "p1", role: "planner", round: 0, created_at: at(0) }),
      job({ id: "s1", role: "summary", round: 0, created_at: at(9) }),
    ]);
    expect(rounds).toHaveLength(1);
    expect(rounds[0].executors.map((entry) => entry.id)).toEqual(["e1"]);
  });

  it("没有作业时来源为空", () => {
    const result = taskHistory([], null, "loading");
    expect(result.rounds).toEqual([]);
    expect(result.unlinkedVerifiers).toBe(0);
    expect(result.source).toBe("empty");
    expect(result.sourceLabel).toBe("");
  });

  it("来源标注区分接口对齐与仅作业记录", () => {
    const aligned = taskHistory(
      [executor1, verifier1],
      history([record({ id: "v1", round: 1 })]),
      "ready",
    );
    expect(aligned.source).toBe("aligned");
    expect(aligned.sourceLabel).toBe(TASK_HISTORY_ALIGNED_LABEL);

    const jobsOnly = taskHistory([executor1, verifier1], null, "loading");
    expect(jobsOnly.source).toBe("jobs-only");
    expect(jobsOnly.sourceLabel).toBe(TASK_HISTORY_JOBS_LABEL);
  });

  it("只看问题轮筛选保留执行失败、验收拒绝与验收尝试失败的轮次", () => {
    const rounds = alignHistory(ordered, historyInput);
    expect(filterFailedRounds(rounds, false)).toBe(rounds);
    expect(filterFailedRounds(rounds, true).map((round) => round.round)).toEqual([1]);
    expect(TASK_HISTORY_FILTER_LABEL).toBe("只看问题轮");
  });

  it("轮次锚点固定可定位", () => {
    expect(roundAnchorId(3)).toBe("task-round-3");
  });
});
