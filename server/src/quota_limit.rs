//! Agent 额度/限流提示识别：把额度用尽从普通回复中区分出来，并解析重置时间。
//!
//! 不同 Agent 上报额度错误的方式不同：ACP prompt 通常返回错误，而 Antigravity 会把
//! `RESOURCE_EXHAUSTED / Individual quota reached ... Resets in ...` 当作普通消息文本
//! 输出并正常结束本轮。这里统一做保守识别，避免把模型正常引用额度文案的回复误判。

use chrono::{DateTime, Duration, Utc};

/// 自动续跑前额外留出的缓冲时间，避免刚好卡在重置秒被再次拒绝。
pub const RESET_GRACE_SECS: i64 = 30;

#[derive(Debug, Clone)]
pub struct QuotaNotice {
    pub message: String,
    /// 解析出的重置时间（绝对 UTC；尚未加缓冲，可能为空）。
    pub reset_at: Option<DateTime<Utc>>,
}

/// 识别本轮是否因额度用尽/限流而中断。
///
/// - `error`：Agent 执行错误文本（ACP prompt error / Codex error 等），命中关键词即可；
/// - `output`：Agent 正常输出文本，仅在整体很短且以额度提示开头/明显是额度告警时判定，
///   避免把正常长回复里引用额度说明误判成额度错误。
pub fn classify_turn(
    output: &str,
    error: Option<&str>,
    now: DateTime<Utc>,
) -> Option<QuotaNotice> {
    if let Some(err) = error {
        let trimmed = err.trim();
        if !trimmed.is_empty() && contains_quota_signal(trimmed) {
            return Some(QuotaNotice {
                message: trimmed.chars().take(600).collect(),
                reset_at: parse_reset_at(trimmed, now),
            });
        }
    }
    let trimmed = output.trim();
    if !trimmed.is_empty() && looks_like_quota_output(trimmed) {
        return Some(QuotaNotice {
            message: trimmed.chars().take(600).collect(),
            reset_at: parse_reset_at(trimmed, now),
        });
    }
    None
}

/// 根据解析出的重置时间计算实际自动继续时间（重置于以后才生效，并附加缓冲）。
pub fn effective_resume_at(notice: &QuotaNotice, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    notice
        .reset_at
        .filter(|reset| *reset > now)
        .map(|reset| reset + Duration::seconds(RESET_GRACE_SECS))
}

fn contains_quota_signal(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "individual quota reached",
        "quota_exhausted",
        "resource_exhausted",
        "quota exceeded",
        "usage limit",
        "rate limit",
        "rate_limit",
        "too many requests",
        "exceeded your current quota",
        "insufficient_quota",
        "usage exceeded",
        "billing_hard_limit",
        "you've hit your",
        "you have reached your",
        "limit reached",
        "额度已用完",
        "额度不足",
        "配额已用完",
        "配额不足",
        "请求过于频繁",
        "达到使用上限",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn looks_like_quota_output(text: &str) -> bool {
    if text.chars().count() > 1200 {
        return false;
    }
    let lower = text.to_lowercase();
    let head: String = lower.trim_start().chars().take(240).collect();
    if head.starts_with('⚠')
        || head.starts_with("warning")
        || head.starts_with("error")
        || head.starts_with("429")
    {
        return [
            "quota",
            "limit",
            "resource_exhausted",
            "too many requests",
            "rate limit",
            "额度",
            "配额",
        ]
        .iter()
        .any(|needle| head.contains(needle));
    }
    // 额度提示必须出现在回复开头，避免把正常汇报里引用历史额度文案误判为额度错误。
    [
        "individual quota reached",
        "resource_exhausted",
        "quota_exhausted",
        "quota exceeded",
        "exceeded your current quota",
        "you've hit your",
        "you have reached your",
        "usage limit reached",
        "usage limit exceeded",
        "rate limit exceeded",
        "rate limit reached",
        "too many requests",
        "额度已用完",
        "额度不足",
        "配额已用完",
    ]
    .iter()
    .any(|needle| head.starts_with(needle))
}

/// 从错误/提示文本中解析额度重置时间（绝对 UTC）。
pub fn parse_reset_at(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    // 1) 显式时间戳：quotaResetTimeStamp / resets at ISO8601（要求带 Z 或时区偏移）
    for key in ["quotaresettimestamp", "quota_reset_timestamp", "resets at"] {
        if let Some(pos) = find_ci(text, key) {
            let rest = &text[pos + key.len()..];
            if let Some(token) = take_iso_token(rest) {
                if let Ok(dt) = DateTime::parse_from_rfc3339(&token) {
                    return Some(dt.with_timezone(&Utc));
                }
            }
        }
    }
    // 2) 相对时长：Resets in 1h24m17s / quotaResetDelay / retryDelay
    for key in ["quotaresetdelay", "quota_reset_delay", "retrydelay", "retry_delay", "resets in"] {
        if let Some(pos) = find_ci(text, key) {
            let rest = &text[pos + key.len()..];
            if let Some(ms) = parse_go_duration_ms(rest) {
                if ms > 0.0 {
                    return Some(now + Duration::milliseconds(ms.round() as i64));
                }
            }
        }
    }
    None
}

fn find_ci(text: &str, needle: &str) -> Option<usize> {
    // ASCII 小写不改变 UTF-8 字节长度，可安全复用原串上的字节下标。
    let haystack = text.to_ascii_lowercase();
    let needle = needle.to_ascii_lowercase();
    haystack.find(&needle)
}

fn take_iso_token(rest: &str) -> Option<String> {
    let trimmed = rest.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, ':' | '=' | '"' | '\'' | '{' | '[' | '(')
    });
    let mut token = String::new();
    for ch in trimmed.chars() {
        if ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | '}' | ')' | ']' | ';') {
            break;
        }
        token.push(ch);
    }
    let token = token
        .trim_end_matches(['.', ',', ';', '。'])
        .to_string();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// 解析 Go duration 风格时长（如 `1h24m17s`、`4m42s`、`42s`、`500ms`），返回毫秒。
fn parse_go_duration_ms(text: &str) -> Option<f64> {
    let trimmed = text.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, ':' | '=' | '"' | '\'' | '{' | '[' | '(')
    });
    let mut total = 0.0f64;
    let mut parts = 0usize;
    let mut rest = trimmed;
    loop {
        rest = rest.trim_start();
        let digits_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        if digits_len == 0 {
            break;
        }
        let number_part = &rest[..digits_len];
        let Ok(amount) = number_part.parse::<f64>() else {
            break;
        };
        rest = &rest[digits_len..];
        rest = rest.trim_start();
        let (unit_ms, unit_len) = if rest.starts_with("ms") {
            (1.0, 2)
        } else if rest.starts_with("ns") {
            (1e-6, 2)
        } else if rest.starts_with("us") {
            (1e-3, 2)
        } else if rest.starts_with("µs") {
            (1e-3, "µs".len())
        } else if rest.starts_with("μs") {
            (1e-3, "μs".len())
        } else if rest.starts_with('h') {
            (3_600_000.0, 1)
        } else if rest.starts_with('m') {
            (60_000.0, 1)
        } else if rest.starts_with('s') {
            (1_000.0, 1)
        } else {
            break;
        };
        total += amount * unit_ms;
        parts += 1;
        rest = &rest[unit_len..];
        // 终止于明显标点（保留数字/空格后的下一个时长片段）
        if let Some(first) = rest.chars().next() {
            if !(first.is_ascii_digit() || first.is_whitespace()) {
                break;
            }
        }
    }
    if parts > 0 && total > 0.0 {
        Some(total)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn fixed_now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2027, 1, 1, 4, 0, 0).unwrap()
    }

    #[test]
    fn detects_antigravity_quota_text_with_duration() {
        let now = fixed_now();
        let out = "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 1h13m0s.";
        let notice = classify_turn(out, None, now).expect("should classify");
        assert!(notice.message.contains("Individual quota reached"));
        let reset = notice.reset_at.expect("reset parsed");
        assert_eq!(reset, now + Duration::hours(1) + Duration::minutes(13));
    }

    #[test]
    fn detects_resource_exhausted_error_and_reset_in() {
        let now = fixed_now();
        let err = "ACP prompt 失败: RESOURCE_EXHAUSTED (code 429): Individual quota reached. Resets in 4m42s.";
        let notice = classify_turn("", Some(err), now).expect("should classify");
        assert_eq!(notice.reset_at.unwrap(), now + Duration::minutes(4) + Duration::seconds(42));
    }

    #[test]
    fn parses_explicit_iso_reset_with_timezone() {
        let now = fixed_now();
        let text = "You've hit your 5-hour limit. Resets at 2027-01-01T06:30:00Z.";
        let notice = classify_turn(text, None, now).expect("should classify");
        assert_eq!(
            notice.reset_at.unwrap(),
            Utc.with_ymd_and_hms(2027, 1, 1, 6, 30, 0).unwrap()
        );
    }

    #[test]
    fn parses_retry_delay_and_quota_reset_timestamp() {
        let now = fixed_now();
        let delay = r#"{"error":{"status":"RESOURCE_EXHAUSTED"},"retryDelay":"42s"}"#;
        assert_eq!(
            classify_turn("", Some(delay), now).unwrap().reset_at.unwrap(),
            now + Duration::seconds(42)
        );
        let ts = r#"RESOURCE_EXHAUSTED quotaResetTimeStamp: "2027-01-01T05:10:00Z""#;
        assert_eq!(
            classify_turn("", Some(ts), now).unwrap().reset_at.unwrap(),
            Utc.with_ymd_and_hms(2027, 1, 1, 5, 10, 0).unwrap()
        );
    }

    #[test]
    fn quota_without_reset_time_is_detected_without_reset() {
        let now = fixed_now();
        let out = "⚠ Individual quota reached. Please upgrade your subscription to increase your limits.";
        let notice = classify_turn(out, None, now).expect("should classify");
        assert!(notice.reset_at.is_none());
    }

    #[test]
    fn ignores_normal_reply_quoting_limits_mid_sentence() {
        let now = fixed_now();
        let out = "已完成芒果 v008 的复检并更新 review.md，本轮没有新的额度问题；之前遇到过的 Individual quota reached 提示已经处理。";
        assert!(classify_turn(out, None, now).is_none());
        let long = format!(
            "RESOURCE_EXHAUSTED 是上游额度错误。\n{}",
            "这是一段正常的长回复内容。".repeat(120)
        );
        assert!(classify_turn(&long, None, now).is_none());
    }

    #[test]
    fn effective_resume_adds_grace_and_rejects_past_reset() {
        let now = fixed_now();
        let notice = QuotaNotice {
            message: "q".into(),
            reset_at: Some(now + Duration::minutes(1)),
        };
        assert_eq!(
            effective_resume_at(&notice, now).unwrap(),
            now + Duration::minutes(1) + Duration::seconds(RESET_GRACE_SECS)
        );
        let past = QuotaNotice {
            message: "q".into(),
            reset_at: Some(now - Duration::minutes(1)),
        };
        assert!(effective_resume_at(&past, now).is_none());
    }

    #[test]
    fn parses_multiple_duration_units() {
        assert_eq!(parse_go_duration_ms("1h24m17s."), Some((3600 + 24 * 60 + 17) as f64 * 1000.0));
        assert_eq!(parse_go_duration_ms("42s"), Some(42_000.0));
        assert_eq!(parse_go_duration_ms("500ms"), Some(500.0));
        assert_eq!(parse_go_duration_ms("nope"), None);
    }
}
