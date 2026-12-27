//! 提示词模板：统一放在 `server/prompts/` 下，按 `{{key}}` 占位符渲染，并对外提供版本标识。
//! 版本号由全部模板内容的 FNV-1a 哈希得到，写入用量 meta 便于追溯行为变化。

use std::sync::OnceLock;

pub const SCHEDULER_INSTRUCTIONS: &str =
    include_str!("../prompts/scheduler/instructions.md");
pub const SCHEDULER_PROMPT: &str = include_str!("../prompts/scheduler/prompt.md");
pub const ASSISTANT_GUIDE: &str = include_str!("../prompts/scheduler/assistant_guide.md");
pub const MEMBER_GUIDE: &str = include_str!("../prompts/scheduler/member_guide.md");
pub const SCHEDULED_GUIDE: &str = include_str!("../prompts/scheduler/scheduled_guide.md");
pub const STALL_CHECK_GUIDE: &str = include_str!("../prompts/scheduler/stall_check_guide.md");
pub const CLOSING_ASSISTANT: &str = include_str!("../prompts/scheduler/closing_assistant.md");
pub const CLOSING_SCHEDULED_MEMBER: &str =
    include_str!("../prompts/scheduler/closing_scheduled_member.md");
pub const CLOSING_MEMBER: &str = include_str!("../prompts/scheduler/closing_member.md");
pub const PROMPT_CLOSING_ASSISTANT: &str =
    include_str!("../prompts/scheduler/prompt_closing_assistant.md");
pub const PROMPT_CLOSING_SCHEDULED: &str =
    include_str!("../prompts/scheduler/prompt_closing_scheduled.md");
pub const PROMPT_CLOSING_MEMBER: &str =
    include_str!("../prompts/scheduler/prompt_closing_member.md");
pub const DOMO_SYSTEM: &str = include_str!("../prompts/domo/system.md");
pub const DOMO_MODE_PROJECT_FORM: &str = include_str!("../prompts/domo/mode_project_form.md");
pub const DOMO_MODE_CHAT: &str = include_str!("../prompts/domo/mode_chat.md");

const ALL_TEMPLATES: &[(&str, &str)] = &[
    ("scheduler/instructions", SCHEDULER_INSTRUCTIONS),
    ("scheduler/prompt", SCHEDULER_PROMPT),
    ("scheduler/assistant_guide", ASSISTANT_GUIDE),
    ("scheduler/member_guide", MEMBER_GUIDE),
    ("scheduler/scheduled_guide", SCHEDULED_GUIDE),
    ("scheduler/stall_check_guide", STALL_CHECK_GUIDE),
    ("scheduler/closing_assistant", CLOSING_ASSISTANT),
    ("scheduler/closing_scheduled_member", CLOSING_SCHEDULED_MEMBER),
    ("scheduler/closing_member", CLOSING_MEMBER),
    ("scheduler/prompt_closing_assistant", PROMPT_CLOSING_ASSISTANT),
    ("scheduler/prompt_closing_scheduled", PROMPT_CLOSING_SCHEDULED),
    ("scheduler/prompt_closing_member", PROMPT_CLOSING_MEMBER),
    ("domo/system", DOMO_SYSTEM),
    ("domo/mode_project_form", DOMO_MODE_PROJECT_FORM),
    ("domo/mode_chat", DOMO_MODE_CHAT),
];

/// 使用 `{{key}}` 占位符渲染模板；未提供的占位符保持原样。
pub fn render(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (key, value) in vars {
        out = out.replace(&format!("{{{{{key}}}}}"), value);
    }
    out
}

/// 当前提示词模板集合的版本标识（模板内容变化时会随之变化）。
pub fn version() -> &'static str {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for (name, template) in ALL_TEMPLATES {
            for byte in name.bytes().chain(template.bytes()) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        format!("p1-{hash:016x}")
    })
}
