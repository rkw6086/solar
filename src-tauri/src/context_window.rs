//! Model-facing context. The original transcript stays intact in the conversation store.
use solar_agent_core::{ContentPart, ConversationMessage, MessageContent, MessageRole};
use std::collections::{HashMap, HashSet, VecDeque};

pub(crate) const WORKING_WINDOW: usize = 32_768;

pub(crate) struct CompactedContext {
    pub(crate) summary: String,
    pub(crate) trigger_tokens: usize,
    /// Most recent user request if the cut passed it during a long tool loop.
    pub(crate) anchor: Option<ConversationMessage>,
    pub(crate) messages: Vec<ConversationMessage>,
    /// Cursor advances by original messages, including a separately retained anchor.
    pub(crate) folded: usize,
}

// Approximate independently of tokenizer/provider. Using UTF-8 bytes accounts for
// non-Latin scripts and compact command output better than dividing character counts.
pub(crate) fn text_tokens(text: &str) -> usize {
    text.len().div_ceil(3)
}

pub(crate) fn json_tokens(value: &serde_json::Value) -> usize {
    use serde_json::Value;
    match value {
        Value::Null | Value::Bool(_) => 1,
        Value::Number(number) => text_tokens(&number.to_string()),
        Value::String(text) => 2 + text_tokens(text),
        Value::Array(items) => {
            2 + items
                .iter()
                .map(|item| 1 + json_tokens(item))
                .sum::<usize>()
        }
        Value::Object(map) => {
            2 + map
                .iter()
                .map(|(key, value)| 3 + text_tokens(key) + json_tokens(value))
                .sum::<usize>()
        }
    }
}

fn call_cost(id: &str, name: &str, input: &serde_json::Value) -> usize {
    6 + text_tokens(id) + text_tokens(name) + json_tokens(input)
}

// Return fixed cost and result payload cost separately so several large tool
// results can share the remaining budget without losing their protocol IDs.
fn costs(message: &ConversationMessage) -> (usize, usize, usize) {
    let mut fixed = 5;
    let mut output = 0;
    let mut results = 0;
    let mut result = |id: &str, content: &str| {
        output += text_tokens(content);
        results += 1;
        5 + text_tokens(id)
    };
    fixed += match &message.content {
        MessageContent::Text(t) => text_tokens(t),
        MessageContent::ToolUse {
            tool_use_id,
            name,
            input,
        } => call_cost(tool_use_id, name, input),
        MessageContent::ToolResult {
            tool_use_id,
            content,
            ..
        } => result(tool_use_id, content),
        MessageContent::MultiPart(parts) => parts
            .iter()
            .map(|part| {
                1 + match part {
                    ContentPart::Text(t) => text_tokens(t),
                    ContentPart::Reasoning { text, signature } => {
                        text_tokens(text) + signature.as_deref().map_or(0, text_tokens)
                    }
                    // Providers price images by tiles/resolution, not their base64 transport size.
                    ContentPart::Image { .. } => 2_048,
                    ContentPart::ToolUse {
                        tool_use_id,
                        name,
                        input,
                    } => call_cost(tool_use_id, name, input),
                    ContentPart::ToolResult {
                        tool_use_id,
                        content,
                        ..
                    } => result(tool_use_id, content),
                }
            })
            .sum(),
    };
    (fixed, output, results)
}

pub(crate) fn message_tokens(message: &ConversationMessage) -> usize {
    let (fixed, output, _) = costs(message);
    fixed + output
}

fn user_prompt(message: &ConversationMessage) -> bool {
    message.role == MessageRole::User
        && match &message.content {
            MessageContent::Text(_) => true,
            MessageContent::MultiPart(parts) => {
                parts
                    .iter()
                    .any(|p| matches!(p, ContentPart::Text(_) | ContentPart::Image { .. }))
                    && !parts
                        .iter()
                        .any(|p| matches!(p, ContentPart::ToolResult { .. }))
            }
            _ => false,
        }
}

fn track_tools<'a>(message: &'a ConversationMessage, pending: &mut HashSet<&'a str>) {
    match &message.content {
        MessageContent::ToolUse { tool_use_id, .. } => {
            pending.insert(tool_use_id);
        }
        MessageContent::ToolResult { tool_use_id, .. } => {
            pending.remove(tool_use_id.as_str());
        }
        MessageContent::MultiPart(parts) => {
            for part in parts {
                match part {
                    ContentPart::ToolUse { tool_use_id, .. } => {
                        pending.insert(tool_use_id);
                    }
                    ContentPart::ToolResult { tool_use_id, .. } => {
                        pending.remove(tool_use_id.as_str());
                    }
                    _ => {}
                }
            }
        }
        MessageContent::Text(_) => {}
    }
}

fn choose_cut(
    messages: &[ConversationMessage],
    user: Option<usize>,
    mut remaining: usize,
    target: usize,
) -> usize {
    let mut pending = HashSet::new();
    let user_cost = user.map_or(0, |index| message_tokens(&messages[index]));
    let mut cut = 0;
    for (i, message) in messages
        .iter()
        .enumerate()
        .take(messages.len().saturating_sub(1))
    {
        remaining = remaining.saturating_sub(message_tokens(message));
        track_tools(message, &mut pending);
        if !pending.is_empty() {
            continue;
        }
        let next = i + 1;
        // Folding only the current request and putting it back as an anchor
        // cannot release context and needlessly disturbs its placement.
        if user == Some(i) {
            continue;
        }
        cut = next;
        let anchor = if user.is_some_and(|index| index < next) {
            user_cost
        } else {
            0
        };
        if remaining.saturating_add(anchor) <= target {
            break;
        }
    }
    cut
}

pub(crate) fn compact(
    previous_summary: &str,
    messages: &[ConversationMessage],
    available_tokens: usize,
    force: bool,
) -> CompactedContext {
    let summary_bytes = available_tokens
        .saturating_mul(3)
        .saturating_div(8)
        .min(4_096);
    let cost = messages.iter().map(message_tokens).sum::<usize>();
    let user = messages.iter().rposition(user_prompt);
    let trigger = available_tokens.saturating_mul(3) / 4;
    let target = if force {
        (available_tokens / 3).min(cost / 2)
    } else {
        available_tokens / 2
    };
    let folded = if force || cost.saturating_add(text_tokens(previous_summary)) > trigger {
        choose_cut(
            messages,
            user,
            cost,
            target.saturating_sub(summary_bytes.div_ceil(3)),
        )
    } else {
        0
    };
    let anchor = user
        .filter(|index| *index < folded)
        .map(|index| messages[index].clone());
    let summary = if folded > 0 {
        roll_summary(
            previous_summary,
            &messages[..folded],
            user.filter(|index| *index < folded),
            summary_bytes,
            280,
        )
    } else {
        bounded(previous_summary, summary_bytes).to_owned()
    };
    let reserved = text_tokens(&summary) + anchor.as_ref().map_or(0, message_tokens);
    let tail = bounded_tail(
        &messages[folded..],
        available_tokens.saturating_sub(reserved),
    );
    CompactedContext {
        summary,
        trigger_tokens: trigger,
        anchor,
        messages: tail,
        folded,
    }
}

/// Retain every protocol record and bound only the payloads of tool results.
pub(crate) fn bounded_tail(
    messages: &[ConversationMessage],
    available_tokens: usize,
) -> Vec<ConversationMessage> {
    let mut tail = messages.to_vec();
    let budget = u32::try_from(available_tokens).unwrap_or(u32::MAX);
    for message in &mut tail {
        message.truncate_tool_results_for_provider_request_with_context(Some(budget));
    }
    let mut fixed = 0;
    let mut output = 0;
    let mut results = 0;
    for message in &tail {
        let (base, payload, count) = costs(message);
        fixed += base;
        output += payload;
        results += count;
    }
    let remaining = available_tokens.saturating_sub(fixed);
    if results > 0 && output > remaining {
        // The existing helper allocates 3/4 chars per supplied token. Even
        // four-byte characters now fit within our bytes/3 estimate.
        let per_output = u32::try_from(remaining / results).unwrap_or(u32::MAX);
        for message in &mut tail {
            message.truncate_tool_results_for_provider_request_with_context(Some(per_output));
        }
    }
    tail
}

fn bounded(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes.min(text.len()))]
}

// Elide long encoded/binary spans before extracting a bounded quote from historical text.
// Images and private reasoning are never converted to text for memory.
fn excerpt(text: &str, max: usize) -> String {
    use std::sync::LazyLock;
    static ENCODED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)data:[^\s,]{0,100};base64,[a-z0-9+/=_-]*|[A-Za-z0-9+/=_-]{64,}")
            .unwrap()
    });
    let clean = |s: &str| {
        let redacted = ENCODED.replace_all(s, "[encoded data omitted]");
        redacted.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    // Limit work on large logs: take extra bytes on either side so a base64
    // span crossing the sampling boundary is still recognized.
    let sample = max.saturating_add(128);
    if text.len() <= sample * 2 {
        let value = clean(text);
        return bounded(&value, max).to_owned();
    }
    let head = clean(bounded(text, sample));
    let tail = clean(&text[text.ceil_char_boundary(text.len() - sample)..]);
    let left = max.saturating_sub(7) * 2 / 3;
    let right = max.saturating_sub(7 + left);
    let tail = &tail[tail.ceil_char_boundary(tail.len().saturating_sub(right))..];
    format!("{} … {}", bounded(&head, left), tail)
}

/// The background model can use longer source excerpts than the fallback
/// checkpoint. Both views omit private reasoning and encoded image payloads.
pub(crate) fn refinement_evidence(
    folded: &[ConversationMessage],
    omitted_anchor: Option<&ConversationMessage>,
) -> String {
    let anchor =
        omitted_anchor.and_then(|anchor| folded.iter().rposition(|message| message == anchor));
    roll_summary(
        "",
        folded,
        anchor,
        crate::context_summary::MAX_EVIDENCE_BYTES,
        2048,
    )
}

fn roll_summary(
    previous: &str,
    messages: &[ConversationMessage],
    anchor: Option<usize>,
    limit: usize,
    max_excerpt: usize,
) -> String {
    if limit == 0 {
        return String::new();
    }
    let line_limit = (limit / 6).clamp(32, max_excerpt);
    let mut first_goal = None;
    let mut latest_goal = None;
    let mut latest_decision = None;
    let mut recent = VecDeque::new();
    let mut recent_bytes = 0;
    let mut add = |label: &str, text: &str| {
        let quote = excerpt(text, line_limit);
        if quote.is_empty() {
            return;
        }
        let line = format!("{label}: {quote}");
        if label == "User" && first_goal.is_none() {
            first_goal = Some(line);
        } else {
            if label == "User" {
                latest_goal = Some(line.clone());
            } else if label == "Assistant" {
                latest_decision = Some(line.clone());
            }
            recent_bytes += line.len() + 1;
            recent.push_back(line);
            while recent_bytes > limit && recent.len() > 1 {
                recent_bytes -= recent.pop_front().unwrap().len() + 1;
            }
        }
    };
    // Preserve the oldest goal and carry enough recent context from the last
    // checkpoint even if hundreds of new tool messages arrive.
    let mut prior = String::new();
    if !previous.is_empty() {
        let (first, remainder) = previous.split_once('\n').unwrap_or((previous, ""));
        let max = (limit / 3).max(1);
        prior = excerpt(first, max);
        if !remainder.is_empty() && prior.len() + 2 < max {
            let rest = excerpt(remainder, max - prior.len() - 1);
            prior.push('\n');
            prior.push_str(&rest);
        }
    }

    let mut tools = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        if Some(index) == anchor {
            continue;
        }
        let label = match message.role {
            MessageRole::User => "User",
            MessageRole::Assistant => "Assistant",
        };
        match &message.content {
            MessageContent::Text(text) => add(label, text),
            MessageContent::ToolUse {
                name, tool_use_id, ..
            } => {
                tools.insert(tool_use_id.as_str(), name.as_str());
                add("Assistant requested tool", name);
            }
            MessageContent::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => {
                add(&result_label(&tools, tool_use_id, *is_error), content);
            }
            MessageContent::MultiPart(parts) => {
                for part in parts {
                    match part {
                        ContentPart::Text(text) => add(label, text),
                        ContentPart::Image { .. } => add(label, "[image attachment]"),
                        ContentPart::Reasoning { .. } => {}
                        ContentPart::ToolUse {
                            name, tool_use_id, ..
                        } => {
                            tools.insert(tool_use_id.as_str(), name.as_str());
                            add("Assistant requested tool", name);
                        }
                        ContentPart::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => {
                            add(&result_label(&tools, tool_use_id, *is_error), content);
                        }
                    }
                }
            }
        }
    }
    let mut summary = prior;
    for line in [first_goal, latest_goal, latest_decision]
        .into_iter()
        .flatten()
    {
        if !summary.is_empty() {
            summary.push('\n');
        }
        summary.push_str(&line);
        if let Some(index) = recent.iter().rposition(|entry| entry == &line) {
            recent.remove(index);
            recent_bytes -= line.len() + 1;
        }
    }
    summary.truncate(summary.floor_char_boundary(limit.min(summary.len())));
    while recent_bytes > limit.saturating_sub(summary.len()) {
        let Some(line) = recent.pop_front() else {
            break;
        };
        recent_bytes -= line.len() + 1;
    }
    for line in recent {
        if !summary.is_empty() {
            summary.push('\n');
        }
        summary.push_str(&line);
    }
    summary
}

fn result_label(names: &HashMap<&str, &str>, id: &str, failed: bool) -> String {
    let name = excerpt(names.get(id).copied().unwrap_or("tool"), 64);
    format!("Tool {name} {}", if failed { "error" } else { "result" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(role: MessageRole, text: &str) -> ConversationMessage {
        ConversationMessage {
            role,
            content: MessageContent::Text(text.to_owned()),
        }
    }
    fn calls(ids: &[&str]) -> ConversationMessage {
        ConversationMessage {
            role: MessageRole::Assistant,
            content: MessageContent::MultiPart(
                ids.iter()
                    .map(|id| ContentPart::ToolUse {
                        tool_use_id: (*id).into(),
                        name: "shell".into(),
                        input: json!({"command":"pwd"}),
                    })
                    .collect(),
            ),
        }
    }
    fn result(id: &str, text: &str) -> ConversationMessage {
        ConversationMessage {
            role: MessageRole::User,
            content: MessageContent::ToolResult {
                tool_use_id: id.into(),
                content: text.into(),
                is_error: false,
            },
        }
    }

    #[test]
    fn small_history_is_verbatim_and_force_saves_the_new_request() {
        let input = vec![
            text(MessageRole::User, "First goal"),
            text(MessageRole::Assistant, "Confirmed detail"),
            text(MessageRole::User, "Current goal"),
        ];
        let full = compact("", &input, 8_000, false);
        assert_eq!(full.folded, 0);
        assert_eq!(full.messages, input);
        let retry = compact("", &input, 8_000, true);
        assert!(retry.folded > 0 && retry.summary.contains("User: First goal"));
        assert_eq!(retry.messages.last(), input.last());
        assert!(retry.anchor.is_none());
    }

    #[test]
    fn protects_complete_latest_parallel_tool_batch_and_current_user_when_old_rounds_fold() {
        let mut input = vec![text(MessageRole::User, "Inspect 磁盘 without changing it")];
        for _ in 0..24 {
            input.extend([
                calls(&["x"]),
                result("x", "head\nline\nlast".repeat(100).as_str()),
            ]);
        }
        input.extend([
            calls(&["y", "z"]),
            result("y", "y passed"),
            result("z", "z failed"),
        ]);
        let packed = compact("User: Previous setup", &input, 450, false);
        assert_eq!(packed.anchor.as_ref(), input.first());
        assert!(packed.summary.contains("Previous setup"));
        assert!(packed.summary.contains("Tool shell result"));
        assert!(!packed.summary.contains("without changing it"));
        assert_eq!(packed.messages, input[packed.folded..]);
        assert_eq!(
            packed.messages[packed.messages.len() - 3..],
            input[input.len() - 3..]
        );
        assert!(
            text_tokens(&packed.summary)
                + message_tokens(packed.anchor.as_ref().unwrap())
                + packed.messages.iter().map(message_tokens).sum::<usize>()
                <= 450
        );
    }

    #[test]
    fn retained_parallel_results_share_budget_and_preserve_ids_and_originals() {
        let ids = ["a", "b", "c", "d", "e", "f", "g", "h"];
        let blob = "🌔".repeat(4000);
        let mut input = vec![text(MessageRole::User, "Keep this prompt"), calls(&ids)];
        input.extend(ids.iter().map(|id| result(id, &blob)));
        let packed = compact("", &input, 700, false);
        assert_eq!(packed.folded, 0);
        assert_eq!(packed.messages[..2], input[..2]);
        assert!(packed.messages.iter().map(message_tokens).sum::<usize>() <= 700);
        for (i, id) in ids.iter().enumerate() {
            let MessageContent::ToolResult {
                tool_use_id,
                content,
                ..
            } = &packed.messages[i + 2].content
            else {
                panic!("expected tool result")
            };
            assert_eq!(tool_use_id, id);
            assert!(content.contains("truncated") && content.len() < blob.len());
            assert_eq!(input[i + 2], result(id, &blob));
        }
    }

    #[test]
    fn summary_preserves_goals_decisions_and_outcomes_without_image_data_or_reasoning() {
        let binary = "AQID".repeat(800);
        let input = vec![
            text(MessageRole::User, "開始 — keep original files"),
            ConversationMessage {
                role: MessageRole::Assistant,
                content: MessageContent::MultiPart(vec![
                    ContentPart::Reasoning {
                        text: "hidden thoughts".into(),
                        signature: Some("private".into()),
                    },
                    ContentPart::Text("Selected path: src/engine.rs".into()),
                ]),
            },
            ConversationMessage {
                role: MessageRole::User,
                content: MessageContent::MultiPart(vec![
                    ContentPart::Image {
                        mime_type: "image/png".into(),
                        data: vec![97; 3000],
                    },
                    ContentPart::Text("Keep backups".into()),
                ]),
            },
            calls(&["9"]),
            result("9", &format!("exit 0 {binary} 3 files ready")),
        ];
        let summary = roll_summary("User: previous objective", &input, None, 1600, 280);
        for expected in [
            "previous objective",
            "User: 開始",
            "User: Keep backups",
            "Assistant: Selected path",
            "Tool shell result",
            "exit 0",
            "3 files ready",
        ] {
            assert!(
                summary.contains(expected),
                "missing {expected} in {summary}"
            );
        }
        assert!(
            !summary.contains("AQIDAQID")
                && !summary.contains("hidden thoughts")
                && !summary.contains("private")
        );
        for limit in [5, 20, 100, 500] {
            let next = roll_summary(&summary, &input, None, limit, 280);
            assert!(next.len() <= limit);
        }
    }
    #[test]
    fn refinement_samples_more_evidence_and_excludes_the_active_request() {
        let goal = text(MessageRole::User, "Keep the first decision.");
        let anchor = text(MessageRole::User, "This is the active request.");
        let mut folded = vec![goal, anchor.clone()];
        for i in 0..24 {
            folded.push(calls(&["c"]));
            folded.push(result(
                "c",
                &format!("{} tool result {i}.", "log detail ".repeat(120)),
            ));
        }
        let evidence = refinement_evidence(&folded, Some(&anchor));
        assert!(
            evidence.len() > 4096 && evidence.len() <= crate::context_summary::MAX_EVIDENCE_BYTES
        );
        assert!(
            evidence.contains("Keep the first decision.") && evidence.contains("tool result 23.")
        );
        assert!(!evidence.contains("active request"));
    }
}
