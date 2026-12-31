use agentd_domain::{Bot, BotId, ProjectId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The non-sensitive part of a Bot that is needed to resolve a mention.
///
/// A parser should receive this view, or a list of [`Bot`] values from the
/// selected project.  It never needs a provider prompt, memory, or any other
/// Bot configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KnownBot {
    pub id: BotId,
    pub name: String,
}

/// Alias for callers that use the message-domain name for a known target.
pub type MentionBot = KnownBot;
pub type BotMentionTarget = KnownBot;

impl KnownBot {
    pub fn new(id: BotId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
        }
    }
}

impl From<&Bot> for KnownBot {
    fn from(bot: &Bot) -> Self {
        Self::new(bot.id, bot.name.clone())
    }
}

/// A trait for the small Bot view accepted by the mention parser.
///
/// Implementing this trait keeps parsing usable with domain Bots as well as
/// transport-specific Bot summaries without making the parser depend on either
/// representation.
pub trait MentionTarget {
    fn mention_bot_id(&self) -> BotId;
    fn mention_bot_name(&self) -> &str;
}

impl MentionTarget for KnownBot {
    fn mention_bot_id(&self) -> BotId {
        self.id
    }

    fn mention_bot_name(&self) -> &str {
        &self.name
    }
}

impl MentionTarget for Bot {
    fn mention_bot_id(&self) -> BotId {
        self.id
    }

    fn mention_bot_name(&self) -> &str {
        &self.name
    }
}

impl MentionTarget for (BotId, String) {
    fn mention_bot_id(&self) -> BotId {
        self.0
    }

    fn mention_bot_name(&self) -> &str {
        &self.1
    }
}

impl MentionTarget for (BotId, &str) {
    fn mention_bot_id(&self) -> BotId {
        self.0
    }

    fn mention_bot_name(&self) -> &str {
        self.1
    }
}

/// A resolved mention.  `syntax` is the exact `@...` token from the message,
/// while `name` is the canonical name of the known Bot.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BotMention {
    pub bot_id: BotId,
    pub name: String,
    pub syntax: String,
    pub ordinal: usize,
}

/// A safe, serializable representation of a message split into ordinary text
/// and mentions.  Unknown `@...` text remains in a `Text` segment.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MentionSegment {
    Text {
        text: String,
    },
    Mention {
        text: String,
        bot_id: BotId,
        name: String,
        ordinal: usize,
    },
}

/// The result of parsing a message against the known Bot set.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MentionParseResult {
    pub segments: Vec<MentionSegment>,
    pub mentions: Vec<BotMention>,
}

impl MentionParseResult {
    pub fn has_mentions(&self) -> bool {
        !self.mentions.is_empty()
    }
}

#[derive(Debug, Clone)]
struct Candidate {
    id: BotId,
    name: String,
    label: String,
}

/// Parse known Bot names and IDs in `body`.
///
/// Matching is exact and case-sensitive.  A token must be separated from a
/// surrounding Unicode letter, number, or underscore.  The longest matching
/// known label wins, so a Bot called `Review Bot` is checked before a shorter
/// overlapping label.  Duplicate labels are treated as ambiguous and remain
/// ordinary text rather than silently selecting the wrong Bot.
pub fn parse_bot_mentions<T: MentionTarget>(body: &str, bots: &[T]) -> MentionParseResult {
    let candidates = candidates(bots);
    if candidates.is_empty() || !body.contains('@') {
        return MentionParseResult {
            segments: vec![MentionSegment::Text {
                text: body.to_string(),
            }],
            mentions: Vec::new(),
        };
    }

    let mut segments = Vec::new();
    let mut mentions = Vec::new();
    let mut cursor = 0;
    let mut scan_cursor = 0;

    while scan_cursor < body.len() {
        let Some(relative_at) = body[scan_cursor..].find('@') else {
            break;
        };
        let at = scan_cursor + relative_at;
        if !has_left_boundary(body, at) {
            scan_cursor = at + 1;
            continue;
        }

        let matched = candidates.iter().find(|candidate| {
            let end = at + 1 + candidate.label.len();
            body.get(at + 1..end) == Some(candidate.label.as_str()) && has_right_boundary(body, end)
        });
        let Some(candidate) = matched else {
            scan_cursor = at + 1;
            continue;
        };

        let end = at + 1 + candidate.label.len();
        if at > cursor {
            segments.push(MentionSegment::Text {
                text: body[cursor..at].to_string(),
            });
        }
        let syntax = body[at..end].to_string();
        let ordinal = mentions.len();
        mentions.push(BotMention {
            bot_id: candidate.id,
            name: candidate.name.clone(),
            syntax: syntax.clone(),
            ordinal,
        });
        segments.push(MentionSegment::Mention {
            text: syntax,
            bot_id: candidate.id,
            name: candidate.name.clone(),
            ordinal,
        });
        cursor = end;
        scan_cursor = end;
    }

    if cursor < body.len() {
        segments.push(MentionSegment::Text {
            text: body[cursor..].to_string(),
        });
    }
    if segments.is_empty() {
        segments.push(MentionSegment::Text {
            text: body.to_string(),
        });
    }

    MentionParseResult { segments, mentions }
}

/// Parse a message and return only its resolved mentions.
pub fn parse_mentions<T: MentionTarget>(body: &str, bots: &[T]) -> Vec<BotMention> {
    parse_bot_mentions(body, bots).mentions
}

/// Alias useful to message-oriented callers.
pub fn parse_message_mentions<T: MentionTarget>(body: &str, bots: &[T]) -> Vec<BotMention> {
    parse_mentions(body, bots)
}

/// Return the text/mention segments directly when a caller does not need the
/// flattened mention list.
pub fn parse_bot_mention_segments<T: MentionTarget>(body: &str, bots: &[T]) -> Vec<MentionSegment> {
    parse_bot_mentions(body, bots).segments
}

/// Parse only Bots belonging to `project_id` when the caller has a mixed list.
/// The normal parser remains allocation-light for callers that already scoped
/// their Bot list.
pub fn parse_project_bot_mentions(
    body: &str,
    project_id: ProjectId,
    bots: &[Bot],
) -> MentionParseResult {
    let project_bots: Vec<&Bot> = bots
        .iter()
        .filter(|bot| bot.project_id == project_id)
        .collect();
    parse_bot_mentions(body, &project_bots)
}

impl<T: MentionTarget + ?Sized> MentionTarget for &T {
    fn mention_bot_id(&self) -> BotId {
        (*self).mention_bot_id()
    }

    fn mention_bot_name(&self) -> &str {
        (*self).mention_bot_name()
    }
}

fn candidates<T: MentionTarget>(bots: &[T]) -> Vec<Candidate> {
    let mut all = Vec::new();
    for bot in bots {
        let name = bot.mention_bot_name().trim();
        let id = bot.mention_bot_id();
        if !name.is_empty() {
            all.push(Candidate {
                id,
                name: name.to_string(),
                label: name.to_string(),
            });
        }
        let id_label = id.to_string();
        if id_label != name {
            all.push(Candidate {
                id,
                name: name.to_string(),
                label: id_label,
            });
        }
    }

    let mut counts = HashMap::new();
    for candidate in &all {
        *counts.entry(candidate.label.clone()).or_insert(0usize) += 1;
    }
    all.retain(|candidate| counts.get(&candidate.label) == Some(&1));
    all.sort_by(|left, right| {
        right
            .label
            .chars()
            .count()
            .cmp(&left.label.chars().count())
            .then_with(|| left.label.cmp(&right.label))
            .then_with(|| left.id.cmp(&right.id))
    });
    all
}

fn is_token_char(character: char) -> bool {
    character == '_' || character.is_alphanumeric()
}

fn has_left_boundary(body: &str, at: usize) -> bool {
    body[..at]
        .chars()
        .next_back()
        .is_none_or(|character| !is_token_char(character))
}

fn has_right_boundary(body: &str, end: usize) -> bool {
    body[end..]
        .chars()
        .next()
        .is_none_or(|character| !is_token_char(character))
}
