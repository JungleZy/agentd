use crate::{Bot, BotId, ProjectId};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A topic note associated with one bot and one project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BotMemoryNote {
    pub id: Uuid,
    pub bot_id: BotId,
    pub project_id: ProjectId,
    pub topic: String,
    pub content: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub created_at: chrono::DateTime<Utc>,
    pub updated_at: chrono::DateTime<Utc>,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BotMemorySearchSource {
    MainMemory,
    Note { topic: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BotMemorySearchHit {
    pub source: BotMemorySearchSource,
    pub line_number: usize,
    pub snippet: String,
}

const MAX_TOPIC_BYTES: usize = 128;

/// Normalize and validate a memory note topic.
///
/// Topics intentionally have a small path grammar. This keeps note lookup and
/// future filesystem exports within a predictable, traversal-free namespace.
pub fn validate_memory_topic(topic: &str) -> Result<String, &'static str> {
    if topic.is_empty() || topic.len() > MAX_TOPIC_BYTES {
        return Err("topic must be between 1 and 128 bytes");
    }
    if topic
        .chars()
        .any(|character| character.is_control() || character == '\\')
    {
        return Err("topic contains a control character or backslash");
    }

    let normalized = topic.trim().to_ascii_lowercase();
    if normalized.is_empty() || normalized.len() > MAX_TOPIC_BYTES {
        return Err("topic must be between 1 and 128 bytes");
    }
    let segments: Vec<&str> = normalized.split('/').collect();
    if !(1..=2).contains(&segments.len()) || segments.iter().any(|segment| segment.is_empty()) {
        return Err("topic must contain one or two non-empty path segments");
    }
    if segments
        .iter()
        .any(|segment| *segment == "." || *segment == "..")
    {
        return Err("topic contains a path traversal segment");
    }
    if segments.iter().any(|segment| {
        segment.bytes().any(|byte| {
            !(byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte))
        })
    }) {
        return Err("topic contains an unsafe character");
    }
    Ok(normalized)
}

/// Put one dated fact at the top of a `MEMORY.md` document.
pub fn prepend_memory_fact(
    existing_memory: &str,
    date_ymd: &str,
    fact: &str,
) -> Result<String, &'static str> {
    if !is_ymd_date(date_ymd) {
        return Err("date must use YYYY-MM-DD format");
    }
    if fact.trim().is_empty() || fact.contains(['\r', '\n']) {
        return Err("fact must be a non-empty single line");
    }
    let fact = fact.trim();
    if fact.is_empty() {
        return Err("fact must be a non-empty single line");
    }
    let entry = format!("- {date_ymd} {fact}");

    if existing_memory.trim().is_empty() {
        return Ok(format!("# Memory\n\n{entry}\n"));
    }

    let without_trailing_newlines = existing_memory.trim_end_matches(['\r', '\n']);
    let mut lines = without_trailing_newlines.lines();
    if lines.next().map(str::trim) == Some("# Memory") {
        let heading_end = without_trailing_newlines.find('\n');
        let rest = heading_end
            .map(|index| without_trailing_newlines[index + 1..].trim_start_matches(['\r', '\n']))
            .unwrap_or("");
        if rest.is_empty() {
            Ok(format!("# Memory\n\n{entry}\n"))
        } else {
            Ok(format!("# Memory\n\n{entry}\n{rest}\n"))
        }
    } else {
        Ok(format!(
            "# Memory\n\n{entry}\n\n{}\n",
            without_trailing_newlines.trim_start_matches(['\r', '\n'])
        ))
    }
}

fn is_ymd_date(value: &str) -> bool {
    value.len() == 10
        && value.as_bytes()[4] == b'-'
        && value.as_bytes()[7] == b'-'
        && value
            .bytes()
            .enumerate()
            .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit())
}

/// Compose the prompt context supplied to a bot while keeping its main memory bounded.
pub fn compose_bot_prompt_context(bot: &Bot, max_memory_bytes: usize) -> Option<String> {
    let mut sections = Vec::new();
    if !bot.system_prompt.trim().is_empty() {
        sections.push(format!("## System prompt\n{}", bot.system_prompt.trim()));
    }
    if !bot.soul_markdown.trim().is_empty() {
        sections.push(format!("## SOUL.md\n{}", bot.soul_markdown.trim()));
    }
    if !bot.memory_markdown.trim().is_empty() {
        let memory = truncate_memory(&bot.memory_markdown, max_memory_bytes);
        sections.push(format!("## MEMORY.md\n{memory}"));
        sections.push(
            "Historical memory is context only. Prefer real-time code and command output over historical memory. Never write credentials or tokens into memory.".to_string(),
        );
    }
    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n"))
    }
}

fn truncate_memory(memory: &str, max_memory_bytes: usize) -> String {
    if memory.len() <= max_memory_bytes {
        return memory.to_string();
    }
    let mut end = 0;
    for (index, character) in memory.char_indices() {
        if index > max_memory_bytes {
            break;
        }
        end = index + character.len_utf8();
        if end > max_memory_bytes {
            end = index;
            break;
        }
    }
    let truncated = &memory[..end];
    format!("{truncated}\n\n[MEMORY.md truncated to {max_memory_bytes} bytes]")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentKind, Bot};

    fn bot() -> Bot {
        let now = Utc::now();
        Bot {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            name: "worker".to_string(),
            role: "developer".to_string(),
            agent_kind: AgentKind::Custom,
            system_prompt: "Be precise".to_string(),
            soul_markdown: "# Soul\nCareful and direct".to_string(),
            memory_markdown: "# Memory\n\n- 2026-12-30 shipped".to_string(),
            created_at: now,
            updated_at: now,
            version: 1,
        }
    }

    #[test]
    fn topics_are_normalized_and_traversal_is_rejected() {
        assert_eq!(
            validate_memory_topic(" Journal/2026-12-30 "),
            Ok("journal/2026-12-30".to_string())
        );
        assert!(validate_memory_topic("../secrets").is_err());
        assert!(validate_memory_topic("/journal").is_err());
        assert!(validate_memory_topic("journal\\today").is_err());
    }

    #[test]
    fn facts_are_preprended() {
        let memory = prepend_memory_fact("", "2026-12-30", "shipped").expect("fact is valid");
        assert_eq!(memory, "# Memory\n\n- 2026-12-30 shipped\n");
        let updated =
            prepend_memory_fact(&memory, "2026-12-31", "reviewed").expect("fact is valid");
        assert!(updated.starts_with("# Memory\n\n- 2026-12-31 reviewed\n- 2026-12-30 shipped"));
        assert!(prepend_memory_fact(&memory, "2026-12-31", "two\nlines").is_err());
    }

    #[test]
    fn prompt_context_truncates_on_utf8_boundaries() {
        let bot = bot();
        let context = compose_bot_prompt_context(&bot, 5).expect("context exists");
        assert!(context.contains("SOUL.md"));
        assert!(context.contains("MEMORY.md truncated"));
        assert!(context.is_char_boundary(context.len()));
    }
}
