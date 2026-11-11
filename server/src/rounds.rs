//! 任务轮次投影。
//!
//! 轮次与验收退回次数是同一个计量：第 N 轮表示已经退回 N-1 次，第 2 轮就是退回
//! 过一次，第 3 轮就是退回两次。轮次不是作业计数：执行作业失败（进程失败、超时、
//! 结果缺失或不合协议、人工停止）属于所在轮次内的失败尝试，可以任意多次，不推进
//! 轮次；只有把任务退回执行的验收结论才开启下一轮。
//!
//! 投影只读作业记录，不写入：执行作业归入当前轮，验收作业归入其
//! `execution_job_id` 所指执行作业的轮次，因此同一轮可以有多次验收尝试（重试、
//! 重新验收）。没有可关联执行作业的验收作业不占轮次，投影为 0。

use std::collections::HashMap;

use crate::models::{JOB_ROLE_EXECUTOR, JOB_ROLE_VERIFIER, JOB_STATUS_SUCCEEDED};

/// 参与投影的作业最小字段。
pub struct RoundJob<'a> {
    pub id: &'a str,
    pub role: &'a str,
    pub status: &'a str,
    pub execution_job_id: Option<&'a str>,
    pub result: Option<&'a str>,
    pub created_at: &'a str,
}

/// 单个作业在任务历史中的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoundPosition {
    /// 所属轮次，从 1 开始；0 表示没有可关联的执行作业。
    pub round: i64,
    /// 本轮第几次执行派发，从 1 开始；验收作业与未关联记录为 0。
    pub dispatch: i64,
}

/// 按创建顺序重放作业，得到每个作业的轮次与轮内派发序号。
pub fn project(jobs: &[RoundJob<'_>]) -> HashMap<String, RoundPosition> {
    let mut ordered: Vec<&RoundJob<'_>> = jobs.iter().collect();
    ordered.sort_by(|left, right| (left.created_at, left.id).cmp(&(right.created_at, right.id)));
    let mut positions = HashMap::new();
    let mut executor_round: HashMap<&str, i64> = HashMap::new();
    let mut deferred: Vec<&RoundJob<'_>> = Vec::new();
    let mut round = 1_i64;
    let mut dispatch = 0_i64;
    for job in ordered {
        match job.role {
            JOB_ROLE_EXECUTOR => {
                dispatch += 1;
                executor_round.insert(job.id, round);
                positions.insert(job.id.to_string(), RoundPosition { round, dispatch });
            }
            JOB_ROLE_VERIFIER => {
                let Some(owner) = job
                    .execution_job_id
                    .and_then(|id| executor_round.get(id).copied())
                else {
                    // 执行作业尚未出现时先暂存，重放结束后按显式关联补齐。
                    deferred.push(job);
                    continue;
                };
                positions.insert(
                    job.id.to_string(),
                    RoundPosition {
                        round: owner,
                        dispatch: 0,
                    },
                );
                // 只有当前轮的验收把任务退回执行才开启下一轮；对旧轮的重新验收
                // 不改变当前轮次。
                if owner == round && is_rejection(job) {
                    round += 1;
                    dispatch = 0;
                }
            }
            _ => {}
        }
    }
    for job in deferred {
        let owner = job
            .execution_job_id
            .and_then(|id| executor_round.get(id).copied())
            .unwrap_or(0);
        positions.insert(
            job.id.to_string(),
            RoundPosition {
                round: owner,
                dispatch: 0,
            },
        );
    }
    positions
}

/// 验收结论是否把任务退回执行，也就是计入验收退回次数。
///
/// 只有 `result=execute` 计入；`pass` 完成任务，`request`（请求上级决策）与
/// `wait`（等待验收条件）停在验收阶段，都不计退回次数，因此也不开启新轮。
pub fn is_rejection(job: &RoundJob<'_>) -> bool {
    rejection_result(job.status, job.result)
}

fn rejection_result(status: &str, result: Option<&str>) -> bool {
    if status != JOB_STATUS_SUCCEEDED {
        return false;
    }
    result
        .and_then(crate::domain::extract_json)
        .is_some_and(|value| value.get("result").and_then(|item| item.as_str()) == Some("execute"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job<'a>(
        id: &'a str,
        role: &'a str,
        status: &'a str,
        execution: Option<&'a str>,
        result: Option<&'a str>,
        at: &'a str,
    ) -> RoundJob<'a> {
        RoundJob {
            id,
            role,
            status,
            execution_job_id: execution,
            result,
            created_at: at,
        }
    }

    const EXECUTE: Option<&str> = Some(r#"{"result": "execute"}"#);
    const PASS: Option<&str> = Some(r#"{"result": "pass"}"#);

    fn rounds(projected: &HashMap<String, RoundPosition>) -> Vec<(String, i64, i64)> {
        let mut values: Vec<(String, i64, i64)> = projected
            .iter()
            .map(|(id, position)| (id.clone(), position.round, position.dispatch))
            .collect();
        values.sort_by(|left, right| left.0.cmp(&right.0));
        values
    }

    #[test]
    fn failed_executions_stay_in_the_open_round() {
        let jobs = vec![
            job("e1", JOB_ROLE_EXECUTOR, "failed", None, None, "t1"),
            job("e2", JOB_ROLE_EXECUTOR, "failed", None, None, "t2"),
            job(
                "e3",
                JOB_ROLE_EXECUTOR,
                JOB_STATUS_SUCCEEDED,
                None,
                None,
                "t3",
            ),
            job("v1", JOB_ROLE_VERIFIER, "failed", Some("e3"), None, "t4"),
            job(
                "v2",
                JOB_ROLE_VERIFIER,
                JOB_STATUS_SUCCEEDED,
                Some("e3"),
                PASS,
                "t5",
            ),
        ];
        assert_eq!(
            rounds(&project(&jobs)),
            vec![
                ("e1".into(), 1, 1),
                ("e2".into(), 1, 2),
                ("e3".into(), 1, 3),
                ("v1".into(), 1, 0),
                ("v2".into(), 1, 0),
            ]
        );
    }

    #[test]
    fn rejection_opens_the_next_round_and_resets_dispatch() {
        let jobs = vec![
            job(
                "e1",
                JOB_ROLE_EXECUTOR,
                JOB_STATUS_SUCCEEDED,
                None,
                None,
                "t1",
            ),
            job(
                "v1",
                JOB_ROLE_VERIFIER,
                JOB_STATUS_SUCCEEDED,
                Some("e1"),
                EXECUTE,
                "t2",
            ),
            job(
                "e2",
                JOB_ROLE_EXECUTOR,
                JOB_STATUS_SUCCEEDED,
                None,
                None,
                "t3",
            ),
            job(
                "v2",
                JOB_ROLE_VERIFIER,
                JOB_STATUS_SUCCEEDED,
                Some("e2"),
                PASS,
                "t4",
            ),
            job(
                "e3",
                JOB_ROLE_EXECUTOR,
                JOB_STATUS_SUCCEEDED,
                None,
                None,
                "t5",
            ),
        ];
        assert_eq!(
            rounds(&project(&jobs)),
            vec![
                ("e1".into(), 1, 1),
                ("e2".into(), 2, 1),
                ("e3".into(), 2, 2),
                ("v1".into(), 1, 0),
                ("v2".into(), 2, 0),
            ]
        );
    }

    #[test]
    fn failed_execution_after_rejection_belongs_to_the_new_round() {
        let jobs = vec![
            job(
                "e1",
                JOB_ROLE_EXECUTOR,
                JOB_STATUS_SUCCEEDED,
                None,
                None,
                "t1",
            ),
            job(
                "v1",
                JOB_ROLE_VERIFIER,
                JOB_STATUS_SUCCEEDED,
                Some("e1"),
                EXECUTE,
                "t2",
            ),
            job("e2", JOB_ROLE_EXECUTOR, "failed", None, None, "t3"),
            job("e3", JOB_ROLE_EXECUTOR, "failed", None, None, "t4"),
            job(
                "e4",
                JOB_ROLE_EXECUTOR,
                JOB_STATUS_SUCCEEDED,
                None,
                None,
                "t5",
            ),
        ];
        assert_eq!(
            rounds(&project(&jobs)),
            vec![
                ("e1".into(), 1, 1),
                ("e2".into(), 2, 1),
                ("e3".into(), 2, 2),
                ("e4".into(), 2, 3),
                ("v1".into(), 1, 0),
            ]
        );
    }

    #[test]
    fn pass_and_request_do_not_open_a_round() {
        let jobs = vec![
            job(
                "e1",
                JOB_ROLE_EXECUTOR,
                JOB_STATUS_SUCCEEDED,
                None,
                None,
                "t1",
            ),
            job(
                "v1",
                JOB_ROLE_VERIFIER,
                JOB_STATUS_SUCCEEDED,
                Some("e1"),
                PASS,
                "t2",
            ),
            job(
                "e2",
                JOB_ROLE_EXECUTOR,
                JOB_STATUS_SUCCEEDED,
                None,
                None,
                "t3",
            ),
            job(
                "v2",
                JOB_ROLE_VERIFIER,
                JOB_STATUS_SUCCEEDED,
                Some("e2"),
                Some(r#"{"result": "request"}"#),
                "t4",
            ),
            job(
                "e3",
                JOB_ROLE_EXECUTOR,
                JOB_STATUS_SUCCEEDED,
                None,
                None,
                "t5",
            ),
        ];
        assert_eq!(
            rounds(&project(&jobs)),
            vec![
                ("e1".into(), 1, 1),
                ("e2".into(), 1, 2),
                ("e3".into(), 1, 3),
                ("v1".into(), 1, 0),
                ("v2".into(), 1, 0),
            ]
        );
    }

    #[test]
    fn repeated_verifications_stay_in_their_round() {
        let jobs = vec![
            job(
                "e1",
                JOB_ROLE_EXECUTOR,
                JOB_STATUS_SUCCEEDED,
                None,
                None,
                "t1",
            ),
            job(
                "v1",
                JOB_ROLE_VERIFIER,
                JOB_STATUS_SUCCEEDED,
                Some("e1"),
                EXECUTE,
                "t2",
            ),
            job("v2", JOB_ROLE_VERIFIER, "failed", Some("e1"), None, "t3"),
            job(
                "v3",
                JOB_ROLE_VERIFIER,
                JOB_STATUS_SUCCEEDED,
                Some("e1"),
                EXECUTE,
                "t4",
            ),
        ];
        assert_eq!(
            rounds(&project(&jobs)),
            vec![
                ("e1".into(), 1, 1),
                ("v1".into(), 1, 0),
                ("v2".into(), 1, 0),
                ("v3".into(), 1, 0),
            ]
        );
    }

    #[test]
    fn verifiers_without_an_execution_keep_no_round() {
        let jobs = vec![
            job(
                "e1",
                JOB_ROLE_EXECUTOR,
                JOB_STATUS_SUCCEEDED,
                None,
                None,
                "t2",
            ),
            job(
                "v0",
                JOB_ROLE_VERIFIER,
                JOB_STATUS_SUCCEEDED,
                None,
                PASS,
                "t1",
            ),
            job(
                "v9",
                JOB_ROLE_VERIFIER,
                JOB_STATUS_SUCCEEDED,
                Some("gone"),
                EXECUTE,
                "t3",
            ),
        ];
        assert_eq!(
            rounds(&project(&jobs)),
            vec![
                ("e1".into(), 1, 1),
                ("v0".into(), 0, 0),
                ("v9".into(), 0, 0),
            ]
        );
    }
}
