//! 轮次异常输出识别：把 Agent 以普通文本返回的明确异常（例如上游请求超时）
//! 从业务回复中区分出来，交给调度器按异常类型自动恢复。
//!
//! 与 `quota_limit` 一样，识别必须保守：只在整体输出很短、以告警/错误开头或
//! 命中锚定错误模板，且本轮没有工具调用时判定，避免把正常汇报里引用错误文案误判。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalyKind {
    RequestTimeout,
}

impl AnomalyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RequestTimeout => "request_timeout",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::RequestTimeout => "请求超时",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AnomalyNotice {
    pub kind: AnomalyKind,
    pub message: String,
}

/// 识别本轮是否以 Agent 异常输出结束。
///
/// - `error`：ACP 执行错误文本，命中超时信号即判定；
/// - `output`：正常输出文本，仅在内容很短、整体像告警、且本轮没有工具调用时判定。
pub fn classify_turn(
    output: &str,
    error: Option<&str>,
    had_tool_calls: bool,
) -> Option<AnomalyNotice> {
    if let Some(err) = error {
        let trimmed = err.trim();
        if !trimmed.is_empty() && contains_timeout_signal(trimmed) {
            return Some(AnomalyNotice {
                kind: AnomalyKind::RequestTimeout,
                message: trimmed.chars().take(600).collect(),
            });
        }
    }
    if had_tool_calls {
        return None;
    }
    let trimmed = output.trim();
    if !trimmed.is_empty() && looks_like_timeout_output(trimmed) {
        return Some(AnomalyNotice {
            kind: AnomalyKind::RequestTimeout,
            message: trimmed.chars().take(600).collect(),
        });
    }
    None
}

fn contains_timeout_signal(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "timed out",
        "timeout",
        "deadline exceeded",
        "deadline_exceeded",
        "etimedout",
        "请求超时",
        "响应超时",
        "连接超时",
        "执行超时",
        "超时",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn looks_like_timeout_output(text: &str) -> bool {
    if text.chars().count() > 800 {
        return false;
    }
    let lower = text.to_lowercase();
    let head: String = lower.trim_start().chars().take(240).collect();
    if head.starts_with('⚠')
        || head.starts_with("warning")
        || head.starts_with("error")
        || head.starts_with("timeout")
        || head.starts_with("timed out")
        || head.starts_with("the request timed out")
        || head.starts_with("request timed out")
        || head.starts_with("operation timed out")
    {
        return contains_timeout_signal(&head);
    }
    [
        "the request timed out",
        "request timed out",
        "timed out waiting",
        "operation timed out",
        "the operation timed out",
        "upstream request timeout",
        "请求超时",
        "响应超时",
        "连接超时",
        "执行超时",
    ]
    .iter()
    .any(|needle| head.starts_with(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_antigravity_timeout_warning_as_anomaly() {
        let out = "⚠ The request timed out waiting for a response from the server. Please try again.";
        let notice = classify_turn(out, None, false).expect("should classify timeout output");
        assert_eq!(notice.kind, AnomalyKind::RequestTimeout);
        assert!(notice.message.contains("request timed out"));
    }

    #[test]
    fn detects_timeout_error_text() {
        let err = "ACP prompt 失败: request timed out after 300s";
        let notice = classify_turn("", Some(err), true).expect("should classify timeout error");
        assert_eq!(notice.kind, AnomalyKind::RequestTimeout);
    }

    #[test]
    fn ignores_normal_report_quoting_timeout_mid_sentence() {
        let out = "已完成写实质检并更新 output/qa/review.md；本轮没有新的超时问题，之前遇到过的请求超时提示已经处理。";
        assert!(classify_turn(out, None, false).is_none());
        let long = format!(
            "⚠ 写实质检报告：本轮对超时问题做了排查。\n{}",
            "这是一段正常的评审正文内容。".repeat(80)
        );
        assert!(classify_turn(&long, None, false).is_none());
    }

    #[test]
    fn ignores_short_warning_when_tools_were_called() {
        let out = "⚠ The request timed out waiting for a response from the server. Please try again.";
        assert!(classify_turn(out, None, true).is_none());
    }
}
