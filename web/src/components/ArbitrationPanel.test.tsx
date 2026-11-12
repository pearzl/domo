import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../api";
import type { ArbitrationContext, Task } from "../types";
import { ArbitrationPanel } from "./ArbitrationPanel";

vi.mock("../api", async (original) => {
  const actual = await original<typeof import("../api")>();
  return { ...actual, api: { ...actual.api, getTaskArbitration: vi.fn() } };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let rendered: ReactTestRenderer | null = null;
afterEach(async () => {
  await act(async () => rendered?.unmount());
  rendered = null;
  vi.restoreAllMocks();
});

async function renderDecision(state: string, actions: string[]) {
  vi.mocked(api.getTaskArbitration).mockResolvedValue({
    project: { id: "project", name: "项目", stage: "executing", status: "running", blocked_reason: null },
    role: "executor", task: { id: "child", key: "T1.1", title: "子任务", stage: "executing", status: "blocked",
      attempts: 0, rejections: 0, last_error: null, failure_summary: null, milestone: false,
      human_gate: null, forced_agent_id: null, forced_agent_role: null },
    agents: [], jobs: [], actions,
    replan_request: { state, reason: "输入不一致" },
  } satisfies ArbitrationContext);
  await act(async () => {
    rendered = create(<ArbitrationPanel projectId="project"
      task={{ id: "child", stage: "executing", status: "blocked" } as Task}
      onRefresh={async () => {}} disabled={false} onLegacyRetry={() => {}} />);
  });
  return rendered!;
}

describe("重规划决策呈现", () => {
  it("等待条件先展示阻塞原因与执行指导，不要求先读原始错误", async () => {
    vi.mocked(api.getTaskArbitration).mockResolvedValue({
      project: { id: "project", name: "项目", stage: "executing", status: "blocked", blocked_reason: null },
      role: "executor", task: { id: "task", key: "T1", title: "验证", stage: "executing", status: "blocked",
        attempts: 0, rejections: 0, last_error: "长篇完整技术记录", failure_summary: null, milestone: false,
        human_gate: null, forced_agent_id: null, forced_agent_role: null },
      agents: [], jobs: [], actions: ["retry", "guide"], agent_guidance: "重跑完整矩阵", decision_reason: "真实设备不可达",
      replan_request: { state: "waiting", reason: "原始请求" },
    });
    await act(async () => {
      rendered = create(<ArbitrationPanel projectId="project" task={{ id: "task", status: "blocked", stage: "executing" } as Task}
        onRefresh={async () => {}} disabled={false} onLegacyRetry={() => {}} />);
    });
    expect(rendered!.root.findByType("h3").children).toEqual(["需要补充条件"]);
    const text = JSON.stringify(rendered!.toJSON());
    expect(text).toContain("真实设备不可达");
    expect(text).toContain("重跑完整矩阵");
    for (const detail of rendered!.root.findAllByType("details")) expect(detail.props.open).not.toBe(true);
  });
  it("阻塞原因只展示摘要，原始错误折叠收起", async () => {
    const raw = `Agent 进程退出码 Some(1): ${"x".repeat(5000)}`;
    vi.mocked(api.getTaskArbitration).mockResolvedValue({
      project: { id: "project", name: "项目", stage: "executing", status: "blocked", blocked_reason: "T5：等待人工选择" },
      role: "executor", task: { id: "task", key: "T5", title: "事件脚本", stage: "executing", status: "blocked",
        attempts: 1, rejections: 0, last_error: raw,
        failure_summary: {
          kind: "rate_limit",
          message: "You've reached your 5-hour usage limit.",
          status: 429,
          retry_after_ms: 3_600_000,
          source: "mechanical",
          ai_state: "none",
          ai_category: null,
          mechanical_kind: null,
        },
        milestone: false, human_gate: null, forced_agent_id: null, forced_agent_role: null },
      agents: [], jobs: [], actions: ["retry", "guide"], decision_reason: raw, replan_request: null,
    } satisfies ArbitrationContext);
    await act(async () => {
      rendered = create(<ArbitrationPanel projectId="project" task={{ id: "task", status: "blocked", stage: "executing" } as Task}
        onRefresh={async () => {}} disabled={false} onLegacyRetry={() => {}} />);
    });
    const text = JSON.stringify(rendered!.toJSON());
    expect(text).toContain("You've reached your 5-hour usage limit.");
    expect(text).toContain("限流");
    expect(text).toContain("HTTP 429");
    const fold = rendered!.root.findAllByType("summary")
      .find((node) => JSON.stringify(node.props.children).includes("查看原始错误"));
    expect(fold).toBeTruthy();
    expect(fold!.children.join("")).toContain(`${raw.length}`);
    for (const detail of rendered!.root.findAllByType("details")) expect(detail.props.open).not.toBe(true);
  });
  it("验收等待提供重新验收入口，不把阻塞统一描述为执行失败", async () => {
    vi.mocked(api.getTaskArbitration).mockResolvedValue({
      project: { id: "project", name: "项目", stage: "executing", status: "blocked", blocked_reason: null },
      role: "verifier", task: { id: "task", key: "T1", title: "报告", stage: "verifying", status: "blocked",
        attempts: 0, rejections: 0, last_error: "用户补齐设备后重新验收", failure_summary: null, milestone: false,
        human_gate: null, forced_agent_id: null, forced_agent_role: null },
      agents: [], jobs: [], actions: ["retry", "guide"], replan_request: null,
    });
    await act(async () => {
      rendered = create(<ArbitrationPanel projectId="project"
        task={{ id: "task", stage: "verifying", status: "blocked" } as Task}
        onRefresh={async () => {}} disabled={false} onLegacyRetry={() => {}} />);
    });
    expect(rendered!.root.findByType("h3").children).toEqual(["验收条件与处置"]);
    const retry = rendered!.root.findAllByType("button").find(button => button.children.includes("条件已补齐，重新验收"));
    expect(retry?.props.disabled).toBe(false);
  });
  it("模型判定后标注来源，并保留机械分类用于对照", async () => {
    vi.mocked(api.getTaskArbitration).mockResolvedValue({
      project: { id: "project", name: "项目", stage: "executing", status: "blocked", blocked_reason: null },
      role: "executor", task: { id: "task", key: "T5", title: "事件脚本", stage: "executing", status: "blocked",
        attempts: 1, rejections: 0, last_error: "Agent 进程退出码 Some(1): quota",
        failure_summary: {
          kind: "permanent",
          message: "You've reached your monthly usage limit.",
          status: 429,
          retry_after_ms: null,
          source: "ai",
          ai_state: "done",
          ai_category: "quota",
          mechanical_kind: "rate_limit",
        },
        milestone: false, human_gate: null, forced_agent_id: null, forced_agent_role: null },
      agents: [], jobs: [], actions: ["retry", "guide"], replan_request: null,
    } satisfies ArbitrationContext);
    await act(async () => {
      rendered = create(<ArbitrationPanel projectId="project" task={{ id: "task", status: "blocked", stage: "executing" } as Task}
        onRefresh={async () => {}} disabled={false} onLegacyRetry={() => {}} />);
    });
    const text = JSON.stringify(rendered!.toJSON());
    expect(text).toContain("配置错误（AI）");
    expect(text).toContain("机械分类原判");
    expect(text).toContain("模型判定为");
  });

  it("判定进行中先按机械结论处理，并说明模型正在分析", async () => {
    vi.mocked(api.getTaskArbitration).mockResolvedValue({
      project: { id: "project", name: "项目", stage: "executing", status: "blocked", blocked_reason: null },
      role: "executor", task: { id: "task", key: "T5", title: "事件脚本", stage: "executing", status: "blocked",
        attempts: 1, rejections: 0, last_error: "Agent 进程退出码 Some(1): quota",
        failure_summary: {
          kind: "rate_limit",
          message: "You've reached your monthly usage limit.",
          status: 429,
          retry_after_ms: null,
          source: "mechanical",
          ai_state: "pending",
          ai_category: null,
          mechanical_kind: "rate_limit",
        },
        milestone: false, human_gate: null, forced_agent_id: null, forced_agent_role: null },
      agents: [], jobs: [], actions: ["retry", "guide"], replan_request: null,
    } satisfies ArbitrationContext);
    await act(async () => {
      rendered = create(<ArbitrationPanel projectId="project" task={{ id: "task", status: "blocked", stage: "executing" } as Task}
        onRefresh={async () => {}} disabled={false} onLegacyRetry={() => {}} />);
    });
    const text = JSON.stringify(rendered!.toJSON());
    expect(text).toContain("限流（AI 分析中）");
    expect(text).toContain("模型正在判定");
  });

  it("决策进行中不允许重试或人工换人绕过上级决策", async () => {
    const view = await renderDecision("running", []);
    expect(view.root.findByType("h3").children).toEqual(["上级决策"]);
    const buttons = view.root.findAllByType("button");
    for (const label of ["重新决策", "记录指导并继续"]) {
      expect(buttons.find((button) => button.children.includes(label))?.props.disabled).toBe(true);
    }
    expect(view.root.findAllByType("select")).toHaveLength(0);
  });

  it("等待条件时允许重新决策和指导，不提供换 Agent 执行入口", async () => {
    const view = await renderDecision("waiting", ["retry", "guide"]);
    const retry = view.root.findAllByType("button").find((button) => button.children.includes("重新决策"));
    expect(retry?.props.disabled).toBe(false);
    expect(view.root.findAllByType("select")).toHaveLength(0);
  });
});
