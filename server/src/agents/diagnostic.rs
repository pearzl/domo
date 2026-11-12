//! Provider formats stop at the adapter boundary. Unknown evidence is useful
//! to a human, but never authorizes automatic resumption.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::AgentRun;

/// 一条失败事件里保留的正文字数上限。
const MAX_MESSAGE_CHARS: usize = crate::failure::MAX_MESSAGE_CHARS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    Completed,
    Timeout,
    Stalled,
    ProcessExit,
    ServiceInterrupted,
    UserStopped,
    LaunchError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Network,
    ProviderTransient,
    RateLimit,
    Authentication,
    Quota,
    Configuration,
    SessionUnavailable,
    ContextLimit,
    Cli,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    Supervisor,
    Structured,
    Text,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnosis {
    pub stop: StopReason,
    pub kind: ErrorKind,
    pub evidence: Evidence,
    pub status: Option<i64>,
    pub code: Option<String>,
    pub retry_after_ms: Option<i64>,
    pub message: String,
    /// 进程是否已经产出会话输出。用来区分“还没进入会话就失败”（命令、参数、
    /// 密钥、工作目录）和“跑起来后只留下无法识别的文本”，只有后者需要模型补判。
    /// 旧的中断记录没有这个字段，按“没有会话输出”读入即可。
    #[serde(default)]
    pub session_started: bool,
}

impl Diagnosis {
    /// Scheduling's coarse categories are separate from the detailed diagnosis.
    /// A provider quota failure is not evidence of a short-lived rate limit.
    pub fn failure_kind(&self) -> Option<crate::domain::FailureKind> {
        use crate::domain::FailureKind;
        if self.evidence != Evidence::Structured {
            return None;
        }
        match self.kind {
            ErrorKind::RateLimit => Some(FailureKind::RateLimit),
            // 额度耗尽只有给出恢复时间才值得等，否则视为长期不可用。
            ErrorKind::Quota => Some(if self.retry_after_ms.is_some() {
                FailureKind::RateLimit
            } else {
                FailureKind::Permanent
            }),
            ErrorKind::Network | ErrorKind::ProviderTransient | ErrorKind::Cli => {
                Some(FailureKind::Transient)
            }
            ErrorKind::Authentication
            | ErrorKind::Configuration
            | ErrorKind::SessionUnavailable
            | ErrorKind::ContextLimit => Some(FailureKind::Permanent),
            ErrorKind::Unknown => None,
        }
    }
    pub fn stopped(stop: StopReason) -> Self {
        Self {
            stop,
            kind: ErrorKind::Unknown,
            evidence: Evidence::Supervisor,
            status: None,
            code: None,
            retry_after_ms: None,
            message: String::new(),
            session_started: false,
        }
    }

    /// 需要模型补判吗？只回答“系统能不能自己定下来”：
    ///
    /// - 结构化事件且类别明确、额度类还带恢复时间：已经确定，不用问。
    /// - 结构化事件但归不了类，或额度类没有恢复时间：还差一个判断。
    /// - 只有文本：会话跑起来过，说明只是格式没认出来，要问；没跑起来就是
    ///   本地启动失败，属于确定结论。
    /// - 超时、卡死、被外部终止、什么都没输出：监督者亲眼所见，不用问。
    pub fn needs_model_judgement(&self) -> bool {
        match self.evidence {
            Evidence::Structured => match self.kind {
                ErrorKind::Unknown => true,
                // 额度与限流都会给 429：分不清是短时限流还是额度窗口，而恢复
                // 时间直接决定冷却多久。事件里带了重试时间就不必再问。
                ErrorKind::Quota | ErrorKind::RateLimit => self.retry_after_ms.is_none(),
                _ => false,
            },
            Evidence::Text => self.session_started,
            Evidence::Supervisor | Evidence::Unknown => false,
        }
    }
    pub fn automatic(&self) -> bool {
        (self.stop == StopReason::Timeout
            && matches!(
                self.kind,
                ErrorKind::Unknown | ErrorKind::Network | ErrorKind::ProviderTransient
            ))
            || (self.stop == StopReason::ProcessExit
                && self.evidence == Evidence::Structured
                && matches!(self.kind, ErrorKind::Network | ErrorKind::ProviderTransient))
    }
    pub fn session_unavailable(&self) -> bool {
        self.evidence == Evidence::Structured
            && matches!(
                self.kind,
                ErrorKind::SessionUnavailable | ErrorKind::ContextLimit
            )
    }

    /// 存库与展示用的失败文本。这是失败细节离开适配层的唯一形态：
    /// 结构化错误事件写成一行 JSON（只有类别、状态码、说明、重试时间），
    /// 其余情况（超时、卡死、没有错误事件的退出）写成一行文本。
    /// 上层不再接触任何 Agent 的输出格式。
    pub fn stored_text(&self) -> String {
        if self.evidence != Evidence::Structured {
            return self.message.clone();
        }
        let mut record = serde_json::Map::new();
        if let Some(code) = self.code.as_deref() {
            record.insert("type".into(), Value::String(code.to_string()));
        }
        if let Some(status) = self.status {
            record.insert("status".into(), Value::from(status));
        }
        if let Some(retry) = self.retry_after_ms {
            record.insert("retry_after_ms".into(), Value::from(retry));
        }
        record.insert("message".into(), Value::String(self.message.clone()));
        Value::Object(record).to_string()
    }
}

#[derive(Clone, Copy)]
pub(super) enum Protocol {
    Generic,
    Codex,
    Codebuddy,
    Opencode,
}

impl Protocol {
    /// 这类适配器正常运行一定会在标准输出上留下事件流。标准输出为空就说明
    /// 进程还没进入会话：那是命令、参数、密钥或工作目录的问题。自定义命令
    /// 没有这个约定，只能当作“已经跑过，但不知道发生了什么”。
    fn emits_session_events(self) -> bool {
        matches!(
            self,
            Protocol::Opencode | Protocol::Codex | Protocol::Codebuddy
        )
    }
}

fn error_event(protocol: Protocol, v: &Value) -> bool {
    match protocol {
        Protocol::Codex => matches!(v["type"].as_str(), Some("error" | "turn.failed")),
        Protocol::Codebuddy => {
            v["type"] == "error" || (v["type"] == "result" && v["is_error"] == true)
        }
        Protocol::Opencode => v["type"] == "error" || v["type"] == "error.event",
        Protocol::Generic => {
            v["type"] == "error" || (v["type"].is_null() && v.get("error").is_some())
        }
    }
}

/// 错误信息在各家输出里可能被包在 error/data/response/body 之下，CodeBuddy
/// 还会把它放进出错列表（`errors_info`），所以下钻要同时覆盖对象与数组。
fn field<'a>(v: &'a Value, names: &[&str]) -> Option<&'a Value> {
    for name in names {
        if let Some(value) = v.get(name) {
            return Some(value);
        }
    }
    for name in ERROR_CONTAINERS {
        if let Some(child) = v.get(name) {
            if let Some(value) = field(child, names) {
                return Some(value);
            }
        }
    }
    if let Value::Array(items) = v {
        for item in items {
            if let Some(value) = field(item, names) {
                return Some(value);
            }
        }
    }
    None
}

/// 错误对象常见的外层键名。
const ERROR_CONTAINERS: [&str; 7] = [
    "error",
    "errors",
    "errors_info",
    "data",
    "cause",
    "response",
    "body",
];

fn classify(text: &str, status: Option<i64>) -> ErrorKind {
    let text = text.to_lowercase();
    if [
        "session_not_found",
        "session not found",
        "invalid_session",
        "invalid session",
        "session_expired",
        "session expired",
        "thread_not_found",
    ]
    .iter()
    .any(|s| text.contains(s))
    {
        ErrorKind::SessionUnavailable
    } else if [
        "context_length_exceeded",
        "context window exceeded",
        "context_limit",
        "maximum context length",
    ]
    .iter()
    .any(|s| text.contains(s))
    {
        ErrorKind::ContextLimit
    } else if [
        "insufficient_quota",
        "insufficient quota",
        "insufficient balance",
        "quota_exceeded",
        "billing",
        "credit balance",
    ]
    .iter()
    .any(|s| text.contains(s))
    {
        ErrorKind::Quota
    } else if matches!(status, Some(401 | 403))
        || [
            "unauthorized",
            "invalid api key",
            "invalid_api_key",
            "authentication",
        ]
        .iter()
        .any(|s| text.contains(s))
    {
        ErrorKind::Authentication
    } else if status == Some(429)
        || text.contains("rate_limit")
        || text.contains("too many requests")
    {
        ErrorKind::RateLimit
    } else if [
        "model_not_found",
        "invalid model",
        "invalid argument",
        "configuration_error",
    ]
    .iter()
    .any(|s| text.contains(s))
    {
        ErrorKind::Configuration
    } else if ["cli_error", "internal_cli_error"]
        .iter()
        .any(|s| text.contains(s))
    {
        ErrorKind::Cli
    } else if matches!(status, Some(500 | 502..=504)) {
        ErrorKind::ProviderTransient
    } else if [
        "connection reset",
        "connection timed out",
        "network unreachable",
        "socket hang up",
        "network_error",
    ]
    .iter()
    .any(|s| text.contains(s))
    {
        ErrorKind::Network
    } else {
        ErrorKind::Unknown
    }
}

pub(super) fn diagnose(protocol: Protocol, run: &AgentRun) -> Diagnosis {
    let stop = if run.stalled {
        StopReason::Stalled
    } else if run.timed_out {
        StopReason::Timeout
    } else if run.exit_code == Some(0) {
        StopReason::Completed
    } else {
        StopReason::ProcessExit
    };
    let mut diagnostic = Diagnosis::stopped(stop);
    diagnostic.session_started = !run.stdout.trim().is_empty() || !protocol.emits_session_events();
    if !matches!(stop, StopReason::Timeout | StopReason::Stalled) {
        diagnostic.evidence = Evidence::Unknown;
    }
    // A CLI may recover intermediate provider errors and complete successfully.
    if stop == StopReason::Completed {
        return diagnostic;
    }
    for v in run
        .stdout
        .lines()
        .chain(run.stderr.lines())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        if !error_event(protocol, &v) {
            continue;
        }
        let status = field(&v, &["statusCode", "status_code", "http_status", "status"])
            .and_then(|s| s.as_i64().or_else(|| s.as_str()?.parse().ok()));
        let code = field(&v, &["code", "error_type"])
            .and_then(Value::as_str)
            // OpenCode 与 AI SDK 把错误类别放在 error.type（provider.quota 等），
            // 它是判断"额度还是限流"的关键线索，随失败文本一起保留。
            .or_else(|| {
                v.get("error")
                    .and_then(|error| error.get("type"))
                    .and_then(Value::as_str)
            })
            .map(str::to_string);
        let message = event_message(&v);
        let text = match code.as_deref() {
            Some(code) => format!("{code} {message}"),
            None => message.clone(),
        };
        diagnostic = Diagnosis {
            stop,
            kind: classify(&text, status),
            evidence: Evidence::Structured,
            status,
            code,
            retry_after_ms: field(&v, &["retry_after_ms", "retryAfterMs"]).and_then(Value::as_i64),
            message: crate::failure::one_line(&message, MAX_MESSAGE_CHARS),
            session_started: diagnostic.session_started,
        };
    }
    // 没有可识别的错误事件，但留下了输出：可能是 CLI 不用结构化事件、输出
    // 被截断，或者事件形状变了。有 stderr 就按它写存库文本；只有 stdout 时
    // 存库文本保持简洁，证据由分类作业从作业输出里取，交给模型判断。
    if stop == StopReason::ProcessExit && diagnostic.evidence != Evidence::Structured {
        if !run.stderr.trim().is_empty() {
            diagnostic.kind = classify(&run.stderr, None);
            diagnostic.evidence = Evidence::Text;
            diagnostic.message = crate::failure::one_line(&tail(&run.stderr, 5), MAX_MESSAGE_CHARS);
        } else if diagnostic.session_started {
            diagnostic.kind = classify(&run.stdout, None);
            diagnostic.evidence = Evidence::Text;
        }
    }
    diagnostic
}

/// 错误事件里给人看的那句话。各家的信封不同，但说明总落在 message/detail
/// 一类字段上；`response.body` 常是被序列化过的 JSON 字符串，需要再解一层。
fn event_message(value: &Value) -> String {
    message_in(value).unwrap_or_else(|| value.to_string())
}

fn message_in(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            for key in [
                "message",
                "detail",
                "details",
                "reason",
                "error_description",
                "description",
            ] {
                if let Some(text) = map.get(key).and_then(Value::as_str) {
                    let text = text.trim();
                    if !text.is_empty() {
                        return Some(text.to_string());
                    }
                }
            }
            for key in ERROR_CONTAINERS {
                if let Some(text) = map.get(key).and_then(message_in) {
                    return Some(text);
                }
            }
            None
        }
        Value::String(text) => serde_json::from_str::<Value>(text.trim())
            .ok()
            .and_then(|parsed| message_in(&parsed)),
        Value::Array(items) => items.iter().find_map(message_in),
        _ => None,
    }
}

fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    all[start..].join("\n")
}

pub(super) fn session(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|v| {
            ["sessionID", "session_id", "thread_id"]
                .iter()
                .find_map(|key| {
                    v.get(key)
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                })
        })
        .next_back()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(stdout: &str, stderr: &str, exit: i64) -> AgentRun {
        AgentRun {
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit_code: Some(exit),
            timed_out: false,
            stalled: false,
            session_id: None,
            usage: None,
            reported_error: None,
        }
    }
    /// 启动前失败：会话没跑起来，只是本地命令/参数/密钥的问题，规则能定。
    #[test]
    fn local_startup_failure_does_not_need_a_model_verdict() {
        let d = diagnose(
            Protocol::Opencode,
            &run("", "Error: missing ANTHROPIC_API_KEY", 1),
        );
        assert_eq!(d.evidence, Evidence::Text);
        assert!(!d.session_started);
        assert!(!d.needs_model_judgement());
    }

    /// 会话跑过、但只留下无法识别的文本：系统定不下来，交给模型。
    #[test]
    fn unrecognized_session_error_needs_a_model_verdict() {
        let stdout = "{\"type\":\"step_start\",\"timestamp\":1}\n";
        let d = diagnose(
            Protocol::Opencode,
            &run(stdout, "upstream service blew up", 1),
        );
        assert_eq!(d.evidence, Evidence::Text);
        assert!(d.session_started);
        assert!(d.needs_model_judgement());
        // 自定义命令没有事件流约定，同样只能问模型。
        let custom = diagnose(Protocol::Generic, &run("", "boom", 1));
        assert!(custom.needs_model_judgement());
    }

    /// 结构化事件里缺信息的才问：额度类没给恢复时间、或类别认不出。
    #[test]
    fn only_undetermined_structured_errors_need_a_model_verdict() {
        // 429 只说明“被限制了”，是短时频率还是 5 小时额度要模型来分。
        let quota = r#"{"type":"error","error":{"type":"provider.quota","message":"You've reached your 5-hour usage limit","status":429}}"#;
        let d = diagnose(Protocol::Opencode, &run(quota, "", 1));
        assert_eq!(d.kind, ErrorKind::RateLimit);
        assert!(d.needs_model_judgement());

        // 事件自带恢复时间：机械规则就能定，不用再问。
        let with_window = r#"{"type":"error","error":{"type":"provider.quota","message":"quota","status":429,"retryAfterMs":10800000}}"#;
        let d = diagnose(Protocol::Opencode, &run(with_window, "", 1));
        assert_eq!(d.retry_after_ms, Some(10_800_000));
        assert!(!d.needs_model_judgement());

        // 认得出事件、但类别和恢复时间都没有：需要补判。
        let unknown = r#"{"type":"error","error":{"type":"provider.weird","message":"something odd","status":418}}"#;
        let d = diagnose(Protocol::Opencode, &run(unknown, "", 1));
        assert_eq!(d.kind, ErrorKind::Unknown);
        assert!(d.needs_model_judgement());

        let auth = r#"{"type":"error","error":{"type":"invalid_api_key","message":"unauthorized","status":401}}"#;
        let d = diagnose(Protocol::Opencode, &run(auth, "", 1));
        assert_eq!(d.kind, ErrorKind::Authentication);
        assert!(!d.needs_model_judgement());
    }

    /// 输出被截断或事件形状变了：只有标准输出、没有可识别的错误事件。
    #[test]
    fn truncated_stream_needs_a_model_verdict_without_noisy_stored_text() {
        let partial =
            "{\"type\":\"step_start\",\"timestamp\":1}\n{\"type\":\"error\",\"error\":{\"typ";
        let d = diagnose(Protocol::Opencode, &run(partial, "", 1));
        assert_eq!(d.evidence, Evidence::Text);
        assert!(d.session_started);
        assert!(d.needs_model_judgement());
        // 存库文本不塞活动记录与半行 JSON，上层用固定说明占位。
        assert!(d.stored_text().is_empty());
    }

    /// 超时、卡死、被杀、什么都没输出：监督者亲眼所见，不值得再问模型。
    #[test]
    fn supervisor_observed_failures_never_need_a_model_verdict() {
        let mut timeout = run("", "", 1);
        timeout.timed_out = true;
        assert!(!diagnose(Protocol::Opencode, &timeout).needs_model_judgement());

        let killed = diagnose(Protocol::Opencode, &run("", "", 1073807364));
        assert_eq!(killed.evidence, Evidence::Unknown);
        assert!(!killed.needs_model_judgement());
    }

    #[test]
    fn stored_text_keeps_only_the_error_event() {
        let mut stdout = String::new();
        for _ in 0..30 {
            stdout
                .push_str("{\"type\":\"step_start\",\"timestamp\":1793430854011,\"size\":2403}\n");
        }
        stdout.push_str(
            r#"{"type":"error","error":{"type":"provider.quota","message":"You've reached your 5-hour usage limit","status":429}}"#,
        );
        let d = diagnose(Protocol::Opencode, &run(&stdout, "", 1));
        assert_eq!(d.evidence, Evidence::Structured);
        assert_eq!(d.message, "You've reached your 5-hour usage limit");
        let stored = d.stored_text();
        assert!(!stored.contains("step_start"));
        assert!(stored.len() < 300, "存库文本必须是一条错误: {stored}");
        assert!(stored.contains("\"status\":429"));
        assert!(stored.contains("provider.quota"));
        assert!(stored.contains("You've reached your 5-hour usage limit"));
        // 视图侧的摘要直接读这条文本，不需要再解析输出流。
        let summary = crate::failure::summarize(Some(&stored)).expect("可以摘要");
        assert_eq!(summary.kind, crate::failure::KIND_RATE_LIMIT);
        assert_eq!(summary.status, Some(429));
        assert_eq!(summary.message, "You've reached your 5-hour usage limit");
    }

    #[test]
    fn stored_text_reads_the_message_through_nested_provider_bodies() {
        let stdout = r#"{"type":"error","error":{"name":"AI_APICallError","statusCode":429,"response":{"body":"{\"error\":{\"type\":\"exceeded_current_quota_error\",\"message\":\"You've reached your 5-hour usage limit\"}}"}}}"#;
        let d = diagnose(Protocol::Opencode, &run(stdout, "", 1));
        assert_eq!(d.status, Some(429));
        assert_eq!(d.message, "You've reached your 5-hour usage limit");
    }

    #[test]
    fn stored_text_reads_codebuddy_error_lists() {
        let stdout = concat!(
            r#"{"type":"system","subtype":"init","session_id":"s"}"#,
            "\n",
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["429 您的使用量已超出频率限制…"],"errors_info":[{"status":429,"details":"429 您的使用量已超出频率限制…"}]}"#
        );
        let d = diagnose(Protocol::Codebuddy, &run(stdout, "", 1));
        assert_eq!(d.status, Some(429));
        assert_eq!(d.message, "429 您的使用量已超出频率限制…");
    }

    #[test]
    fn stored_text_falls_back_to_the_tail_of_plain_output() {
        let mut stderr = String::new();
        for index in 0..40 {
            stderr.push_str(&format!("line {index}\n"));
        }
        let d = diagnose(Protocol::Generic, &run("", &stderr, 1));
        assert_eq!(d.evidence, Evidence::Text);
        assert_eq!(d.message, "line 35 line 36 line 37 line 38 line 39");
        assert_eq!(d.stored_text(), d.message);
    }

    #[test]
    fn protocols_normalize_errors_without_promoting_tool_output() {
        for (protocol, text) in [
            (
                Protocol::Codex,
                r#"{"type":"turn.failed","error":{"status":503,"message":"unavailable"}}"#,
            ),
            (
                Protocol::Codebuddy,
                r#"{"type":"result","is_error":true,"error":{"status_code":503}}"#,
            ),
            (
                Protocol::Opencode,
                r#"{"type":"error","error":{"data":{"statusCode":503}}}"#,
            ),
            (Protocol::Generic, r#"{"error":{"status":503}}"#),
        ] {
            let d = diagnose(protocol, &run(text, "", 1));
            assert_eq!(d.kind, ErrorKind::ProviderTransient);
            assert!(d.automatic());
            assert!(!diagnose(protocol, &run(text, "", 0)).automatic());
            assert!(!diagnose(
                protocol,
                &run(
                    r#"{"type":"tool","result":"HTTP 503 invalid session"}"#,
                    "",
                    1
                )
            )
            .automatic());
        }
    }
    #[test]
    fn ambiguity_stays_manual_and_structured_session_errors_are_terminal() {
        let unknown = diagnose(Protocol::Generic, &run("", "HTTP 503 connection reset", 1));
        assert!(!unknown.automatic());
        assert_eq!(unknown.evidence, Evidence::Text);
        for (code, kind) in [
            ("invalid_api_key", ErrorKind::Authentication),
            ("insufficient_quota", ErrorKind::Quota),
            ("rate_limit", ErrorKind::RateLimit),
            ("model_not_found", ErrorKind::Configuration),
            ("session_not_found", ErrorKind::SessionUnavailable),
            ("context_length_exceeded", ErrorKind::ContextLimit),
        ] {
            let text = format!(r#"{{"type":"error","error":{{"code":"{code}"}}}}"#);
            let d = diagnose(Protocol::Generic, &run(&text, "", 1));
            assert_eq!(d.kind, kind);
            assert!(!d.automatic());
            assert_eq!(
                d.session_unavailable(),
                matches!(
                    kind,
                    ErrorKind::SessionUnavailable | ErrorKind::ContextLimit
                )
            );
        }
        assert!(!diagnose(Protocol::Generic, &run("", "invalid session", 1)).session_unavailable());
    }
}
