//! Rig's context policy over Solar's saved model history.
//!
//! Rig 0.48 removed the split-turn and file-list compaction helpers Solar used
//! in 0.47. The planning, summary prompts, and stored summary format stay here
//! so existing checkpoints and long chats keep the same compaction behavior.

use std::borrow::Borrow;
use std::collections::BTreeSet;
use std::sync::Arc;

use rig_core::catalog::ModelSpec;
use rig_core::completion::{
    CacheRetention, CompletionRequest, Reasoning, ToolDefinition as RigToolDefinition,
    UnsupportedOption,
};
use rig_core::conversation::{Conversation, Entry};
use rig_core::message::{AssistantContent, Message, ToolResultContent, UserContent};
use rig_core::providers::registry::ProviderId;
use rig_memory::{CompactionSettings, summarized_prefix, summary_author};
use solar_agent_core::{ConversationMessage, ToolDefinition, TurnRequest};

use crate::{ProviderKind, ProviderProfile, rig_messages_to_solar, solar_messages_to_rig};

const OPENS: &str = "The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
const CLOSES: &str = "\n</summary>";
const ESTIMATED_IMAGE_CHARS: u64 = 4_800;
const TOOL_RESULT_MAX_CHARS: usize = 2_000;

/// The system prompt of every summary request.
pub const SUMMARIZATION_SYSTEM_PROMPT: &str = "You are a context summarization assistant. Your task is to read a conversation between a user and an AI assistant, then produce a structured summary following the exact format specified.

Do NOT continue the conversation. Do NOT respond to any questions in the conversation. ONLY output the structured summary.";

const SUMMARIZATION_PROMPT: &str = "The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work.

Use this EXACT format:

## Goal
[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]

## Constraints & Preferences
- [Any constraints, preferences, or requirements mentioned by user]
- [Or \"(none)\" if none were mentioned]

## Progress
### Done
- [x] [Completed tasks/changes]

### In Progress
- [ ] [Current work]

### Blocked
- [Issues preventing progress, if any]

## Key Decisions
- **[Decision]**: [Brief rationale]

## Next Steps
1. [Ordered list of what should happen next]

## Critical Context
- [Any data, examples, or references needed to continue]
- [Or \"(none)\" if not applicable]

Keep each section concise. Preserve exact file paths, function names, and error messages.";

const UPDATE_SUMMARIZATION_PROMPT: &str = "The messages above are NEW conversation messages to incorporate into the existing summary provided in <previous-summary> tags.

Update the existing structured summary with new information. RULES:
- PRESERVE all existing information from the previous summary
- ADD new progress, decisions, and context from the new messages
- UPDATE the Progress section: move items from \"In Progress\" to \"Done\" when completed
- UPDATE \"Next Steps\" based on what was accomplished
- PRESERVE exact file paths, function names, and error messages
- If something is no longer relevant, you may remove it

Use this EXACT format:

## Goal
[Preserve existing goals, add new ones if the task expanded]

## Constraints & Preferences
- [Preserve existing, add new ones discovered]

## Progress
### Done
- [x] [Include previously done items AND newly completed items]

### In Progress
- [ ] [Current work - update based on progress]

### Blocked
- [Current blockers - remove if resolved]

## Key Decisions
- **[Decision]**: [Brief rationale] (preserve all previous, add new)

## Next Steps
1. [Update based on current state]

## Critical Context
- [Preserve important context, add new if needed]

Keep each section concise. Preserve exact file paths, function names, and error messages.";

const TURN_PREFIX_SUMMARIZATION_PROMPT: &str = "The messages above are earlier context from an ongoing conversation. Later messages are stored separately and do not need to be reconstructed.

Create a concise checkpoint of the user's request and the progress shown above. This checkpoint will be placed before the later messages so the conversation can continue with the necessary context.

## Original Request
[What did the user ask for?]

## Progress So Far
- [Key decisions and work completed in these messages]

## Context Needed to Continue
- [Information from these messages needed to understand the later work]

Only summarize information explicitly present above. Do not infer or recreate later messages.";

/// A compaction's summary and the files listed after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SummaryState {
    pub summary: String,
    pub read_files: Vec<String>,
    pub modified_files: Vec<String>,
}

impl SummaryState {
    pub fn previous_summary(&self) -> Option<String> {
        Some(self.with_files()).filter(|text| !text.is_empty())
    }

    pub fn message(&self) -> Option<String> {
        self.previous_summary().map(|_| self.wrapped())
    }

    pub fn read(text: &str) -> Self {
        let framed = text.strip_prefix(OPENS);
        let Some(body) = framed.and_then(|text| text.strip_suffix(CLOSES)) else {
            return Self {
                summary: text.to_owned(),
                ..Self::default()
            };
        };
        let (body, modified_files) = take_file_list(body, "modified-files");
        let (summary, read_files) = take_file_list(body, "read-files");
        Self {
            summary: summary.to_owned(),
            read_files,
            modified_files,
        }
    }

    fn with_files(&self) -> String {
        let files = format_file_operations(&self.read_files, &self.modified_files);
        format!("{}{files}", without_file_lists(&self.summary))
    }

    fn wrapped(&self) -> String {
        format!("{OPENS}{}{CLOSES}", self.with_files())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FileLists {
    read_files: Vec<String>,
    modified_files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct CompactionPreparation {
    to_summarize: Vec<Arc<Message>>,
    turn_prefix: Vec<Arc<Message>>,
    previous: Option<SummaryState>,
    files: FileLists,
}

/// Convert a saved summary to the user message text Rig would put in the model history.
pub fn render_context_summary(summary: &str) -> Option<String> {
    SummaryState::read(summary).message()
}

pub struct RigContext {
    conversation: Conversation,
    model: ModelSpec,
    model_id: String,
    accepts_max_output_tokens: bool,
}

impl RigContext {
    pub fn new(
        profile: &ProviderProfile,
        model: &str,
        summary: &str,
        history: &[ConversationMessage],
    ) -> Result<Self, String> {
        Self::with_input_limit(profile, model, summary, history, None)
    }

    pub fn with_input_limit(
        profile: &ProviderProfile,
        model: &str,
        summary: &str,
        history: &[ConversationMessage],
        input_limit: Option<u32>,
    ) -> Result<Self, String> {
        let mut conversation = Conversation::new();
        if let Some(summary) = render_context_summary(summary) {
            conversation.push(Entry::new(Message::user(summary)).by(summary_author()));
        }
        for message in solar_messages_to_rig(history.to_vec()).map_err(|error| error.to_string())? {
            conversation.push(message);
        }
        let mut spec = match profile.catalog_model_spec(model) {
            Some(spec) => spec,
            None => ModelSpec::new(
                ProviderId::declare("solar").map_err(|error| error.to_string())?,
                model,
            ),
        };
        if let Some(limit) = input_limit.filter(|&limit| limit > 0) {
            spec = spec.with_max_input_tokens(limit);
        }
        Ok(Self {
            conversation,
            model: spec,
            model_id: model.to_owned(),
            // The Codex subscription endpoint does not accept a caller-supplied output cap.
            accepts_max_output_tokens: profile.kind != ProviderKind::ChatGpt,
        })
    }

    pub fn estimate(&self, system: &str, tools: &[ToolDefinition]) -> Result<u64, String> {
        let tools = tools
            .iter()
            .map(|tool| {
                crate::request::tool_name(&tool.name).map(|name| {
                    RigToolDefinition::new(name, &tool.description, tool.input_schema.clone())
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        let tools = (!tools.is_empty())
            .then(|| serde_json::to_string(&tools))
            .transpose()
            .map_err(|error| error.to_string())?;
        Ok(request_tokens(
            (Some(system), tools.as_deref()),
            self.conversation.messages(),
            None,
        ))
    }

    pub fn input_limit(&self) -> Option<u32> {
        self.model.input_limit()
    }

    pub fn plan(
        &self,
        tokens: u64,
        pending_prompt: Option<usize>,
        overflow: bool,
    ) -> Option<RigCompactionPlan> {
        self.plan_with_recovery_limit(tokens, pending_prompt, overflow, None)
    }

    pub fn plan_with_recovery_limit(
        &self,
        tokens: u64,
        pending_prompt: Option<usize>,
        overflow: bool,
        recovery_limit: Option<u64>,
    ) -> Option<RigCompactionPlan> {
        let defaults = CompactionSettings::default();
        if !overflow
            && !self
                .input_limit()
                .is_some_and(|limit| defaults.should_compact(tokens, u64::from(limit)))
        {
            return None;
        }
        let start = summarized_prefix(&self.conversation);
        let messages = self.conversation.messages();
        let input_limit = self.input_limit().map(u64::from);
        let summary_limit = match (input_limit, recovery_limit) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let keep_recent_tokens = summary_limit.map_or(defaults.keep_recent_tokens, |limit| {
            defaults.keep_recent_tokens.min(limit / 2)
        });
        let cut = find_cut_point(
            messages,
            (start, messages.len()),
            keep_recent_tokens,
            overflow,
        );
        // An unsent prompt, including its attachments, must still be delivered in full.
        let cut = pending_prompt.map_or(cut, |prompt| cut.min(start.saturating_add(prompt)));
        let prepared = prepare_compaction_at(&self.conversation, cut)?;
        Some(RigCompactionPlan {
            prepared,
            folded: cut - start,
            model: self.model.clone(),
            model_id: self.model_id.clone(),
            accepts_max_output_tokens: self.accepts_max_output_tokens,
            summary_limit,
        })
    }
}

pub struct RigCompactionPlan {
    prepared: CompactionPreparation,
    folded: usize,
    model: ModelSpec,
    model_id: String,
    accepts_max_output_tokens: bool,
    summary_limit: Option<u64>,
}

impl RigCompactionPlan {
    pub fn messages_folded(&self) -> usize {
        self.folded
    }

    /// Build the next section of a history summary that fits the selected model.
    /// A large saved conversation can come from a route with a much bigger limit.
    pub fn history_request(
        &self,
        start: usize,
        summary: Option<&str>,
    ) -> Result<Option<(usize, TurnRequest)>, String> {
        let end = self.prepared.to_summarize.len();
        if start >= end {
            return Ok(None);
        }
        let updated = summary.map(|summary| SummaryState {
            summary: summary.to_owned(),
            ..self.prepared.previous.clone().unwrap_or_default()
        });
        let previous = updated.as_ref().or(self.prepared.previous.as_ref());
        let build = |end| {
            summary_request(
                &self.prepared.to_summarize[start..end],
                (previous, ""),
                &self.model,
                None,
            )
            .map_err(|error| error.to_string())
        };
        let mut request = build(end)?;
        let Some(limit) = self.summary_input_budget() else {
            return Ok(Some((end, self.turn_request(request)?)));
        };
        if summary_tokens(&request) <= limit {
            return Ok(Some((end, self.turn_request(request)?)));
        }

        // Find the longest older range that fits. Pass its summary into the
        // next request using Rig's existing progressive-update prompt.
        let mut low = start + 1;
        let mut high = end;
        while low < high {
            let middle = low + (high - low) / 2;
            if summary_tokens(&build(middle)?) <= limit {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let end = (low - 1).max(start + 1);
        request = self.fit_summary_request(build(end)?)?;
        Ok(Some((end, self.turn_request(request)?)))
    }

    pub fn turn_prefix_request(&self) -> Result<Option<TurnRequest>, String> {
        if self.prepared.turn_prefix.is_empty() {
            return Ok(None);
        }
        let request = turn_prefix_request(&self.prepared.turn_prefix, "", &self.model, None);
        let request = self.fit_summary_request(request.map_err(|error| error.to_string())?)?;
        self.turn_request(request).map(Some)
    }

    fn summary_input_budget(&self) -> Option<u64> {
        self.summary_limit.map(|limit| limit.saturating_mul(3) / 4)
    }

    fn fit_summary_request(
        &self,
        mut request: CompletionRequest,
    ) -> Result<CompletionRequest, String> {
        let Some(limit) = self.summary_input_budget() else {
            return Ok(request);
        };
        if summary_tokens(&request) <= limit {
            return Ok(request);
        }
        let (system, prompt) = summary_parts(&request)?;
        let tighter = self.model.clone().with_max_input_tokens(limit as u32);
        let (prompt, _) = fit_to_model(prompt, &tighter, 4096);
        request.chat_history = vec![
            Arc::new(Message::system(system)),
            Arc::new(Message::user(prompt.into_owned())),
        ];
        if summary_tokens(&request) > limit {
            return Err("Rig could not fit the summary input in the model's context.".into());
        }
        Ok(request)
    }

    fn turn_request(&self, request: CompletionRequest) -> Result<TurnRequest, String> {
        let Some((system, messages)) = request.chat_history.split_first() else {
            return Err("Rig produced an empty compaction request.".into());
        };
        let Message::System { content } = system.as_ref() else {
            return Err("Rig's compaction request did not include a system prompt.".into());
        };
        let messages = rig_messages_to_solar(messages).map_err(|error| error.to_string())?;
        let mut turn = TurnRequest::new(self.model_id.clone(), messages);
        turn.system_prompt = Some(content.clone());
        turn.max_output_tokens = if !self.accepts_max_output_tokens {
            None
        } else if let Some(limit) = self.summary_limit {
            let cap = (limit / 8).clamp(1, 4096);
            Some(request.max_tokens.map_or(cap, |tokens| tokens.min(cap)))
        } else {
            request.max_tokens
        };
        Ok(turn)
    }

    pub fn summary(&self, history: Option<String>, prefix: Option<String>) -> Option<String> {
        let text = if self.prepared.to_summarize.is_empty() {
            no_history(self.prepared.previous.as_ref())
        } else {
            history.filter(|text| !text.trim().is_empty())?
        };
        let text = if self.prepared.turn_prefix.is_empty() {
            text
        } else {
            let prefix = prefix.filter(|text| !text.trim().is_empty())?;
            merge_split_turn(&text, &prefix)
        };
        SummaryState {
            summary: text,
            read_files: self.prepared.files.read_files.clone(),
            modified_files: self.prepared.files.modified_files.clone(),
        }
        .message()
    }
}

fn summary_tokens(request: &CompletionRequest) -> u64 {
    request_tokens((None, None), &request.chat_history, None)
}

fn summary_parts(request: &CompletionRequest) -> Result<(&str, &str), String> {
    if let [system, user] = request.chat_history.as_slice()
        && let Message::System { content: system } = system.as_ref()
        && let Message::User { content } = user.as_ref()
        && let [UserContent::Text(text)] = content.as_slice()
    {
        return Ok((system, &text.text));
    }
    Err("Rig's summary did not have the expected system and text prompts.".into())
}

fn chars(text: &str) -> u64 {
    text.encode_utf16().count() as u64
}

fn result_chars(content: &[ToolResultContent]) -> u64 {
    content
        .iter()
        .map(|part| match part {
            ToolResultContent::Text(text) => chars(&text.text),
            ToolResultContent::Image(_) => ESTIMATED_IMAGE_CHARS,
            ToolResultContent::Json { value } => chars(&value.to_string()),
        })
        .fold(0, u64::saturating_add)
}

fn message_chars(message: &Message) -> Vec<u64> {
    match message {
        Message::System { content } => vec![chars(content)],
        Message::User { content } => {
            let mut parts = Vec::new();
            let mut rest = None::<u64>;
            for item in content {
                match item {
                    UserContent::ToolResult(result) => parts.push(result_chars(&result.content)),
                    UserContent::Text(text) => {
                        rest = Some(rest.unwrap_or(0).saturating_add(chars(&text.text)));
                    }
                    UserContent::Image(_) => {
                        rest = Some(rest.unwrap_or(0).saturating_add(ESTIMATED_IMAGE_CHARS));
                    }
                    _ => rest = Some(rest.unwrap_or(0)),
                }
            }
            parts.extend(rest);
            parts
        }
        Message::Assistant(reply) => vec![
            reply
                .content
                .iter()
                .map(|item| match item {
                    AssistantContent::Text(text) => chars(&text.text),
                    AssistantContent::Reasoning(reasoning) => chars(&reasoning.text),
                    AssistantContent::ToolCall(call) => chars(call.function.name.as_str())
                        .saturating_add(chars(
                            &serde_json::to_string(&call.function.arguments).unwrap_or_default(),
                        )),
                    _ => 0,
                })
                .fold(0, u64::saturating_add),
        ],
    }
}

fn estimate_message_tokens(message: &Message) -> u64 {
    message_chars(message)
        .into_iter()
        .map(|chars| chars.div_ceil(4))
        .fold(0, u64::saturating_add)
}

fn provider_tokens(chars: u64) -> u64 {
    chars.saturating_mul(2).div_ceil(7)
}

fn request_tokens(
    (system, tools): (Option<&str>, Option<&str>),
    messages: &[impl Borrow<Message>],
    anchor: Option<(u64, usize)>,
) -> u64 {
    let estimate = |messages: &[_]| {
        messages
            .iter()
            .flat_map(|message: &_| message_chars(Borrow::<Message>::borrow(message)))
            .map(provider_tokens)
            .fold(0, u64::saturating_add)
    };
    if let Some((tokens, at)) = anchor {
        let after = messages.get(at.saturating_add(1)..).unwrap_or_default();
        return tokens.saturating_add(estimate(after));
    }
    let system = system.map_or(0, |text| provider_tokens(chars(text)));
    let tools = tools.map_or(0, |json| provider_tokens(chars(json)));
    system
        .saturating_add(tools)
        .saturating_add(estimate(messages))
}

fn is_tool_result(message: &Message) -> bool {
    matches!(message, Message::User { content } if content.iter().any(|item| matches!(item, UserContent::ToolResult(_))))
}

fn is_turn_start(message: &Message) -> bool {
    !matches!(message, Message::Assistant(_)) && !is_tool_result(message)
}

fn cut_points(messages: &[Arc<Message>]) -> Vec<bool> {
    let mut allowed: Vec<bool> = messages
        .iter()
        .map(|message| !is_tool_result(message))
        .collect();
    let mut calls: Vec<(usize, &rig_core::message::CallId)> = Vec::new();
    for (at, message) in messages.iter().enumerate() {
        match &**message {
            Message::Assistant(reply) => {
                calls.extend(reply.tool_calls().map(|call| (at, &call.id)))
            }
            Message::User { content } => {
                for result in content.iter().filter_map(UserContent::as_tool_result) {
                    let made = calls.iter().rev().find(|(_, id)| **id == result.call);
                    if let Some(&(made, _)) = made {
                        for inside in allowed.iter_mut().take(at.saturating_add(1)).skip(made + 1) {
                            *inside = false;
                        }
                    }
                }
            }
            Message::System { .. } => {}
        }
    }
    allowed
}

fn may_keep_from(messages: &[Arc<Message>], at: usize) -> bool {
    at == messages.len() || cut_points(messages).get(at) == Some(&true)
}

fn find_cut_point(
    messages: &[Arc<Message>],
    (start, end): (usize, usize),
    keep_recent_tokens: u64,
    overflowed: bool,
) -> usize {
    let end = end.min(messages.len());
    let allowed = cut_points(messages);
    let cut_points: Vec<usize> = (start..end)
        .filter(|&at| allowed.get(at).copied().unwrap_or(false))
        .collect();
    let Some(&first) = cut_points.first() else {
        return start;
    };
    let mut cut = first;
    let mut accumulated = 0u64;
    for at in (start..end).rev() {
        let tokens = messages
            .get(at)
            .map_or(0, |message| estimate_message_tokens(message));
        if tokens == 0 {
            continue;
        }
        accumulated = accumulated.saturating_add(tokens);
        if accumulated >= keep_recent_tokens {
            cut = cut_points
                .iter()
                .copied()
                .find(|&candidate| candidate >= at)
                .or(cut_points.last().copied())
                .unwrap_or(first);
            if overflowed && cut.saturating_add(1) == end {
                cut = end;
            }
            break;
        }
    }
    cut
}

fn split_turn_start(messages: &[Arc<Message>], start: usize, first_kept: usize) -> Option<usize> {
    let starts = |at: usize| messages.get(at).is_some_and(|it| is_turn_start(it));
    let last = messages.len().checked_sub(1)?;
    (!starts(first_kept)).then(|| (start..=first_kept.min(last)).rev().find(|&at| starts(at)))?
}

fn summary_state(conversation: &Conversation) -> SummaryState {
    let at = summarized_prefix(conversation).saturating_sub(1);
    conversation
        .messages()
        .get(at)
        .and_then(|message| message.rag_text())
        .map(|text| SummaryState::read(&text))
        .unwrap_or_default()
}

fn prepare_compaction_at(
    conversation: &Conversation,
    first_kept: usize,
) -> Option<CompactionPreparation> {
    let messages = conversation.messages();
    let start = summarized_prefix(conversation);
    if first_kept <= start || !may_keep_from(messages, first_kept) {
        return None;
    }
    let turn_start = split_turn_start(messages, start, first_kept);
    let to_summarize = messages.get(start..turn_start.unwrap_or(first_kept))?;
    let turn_prefix = turn_start.and_then(|turn_start| messages.get(turn_start..first_kept));
    let turn_prefix = turn_prefix.unwrap_or_default();
    let previous = (start > 0).then(|| summary_state(conversation));
    let mut ops = FileOperations::default();
    if let Some(state) = &previous {
        ops.read.extend(state.read_files.iter().cloned());
        ops.edited.extend(state.modified_files.iter().cloned());
    }
    for message in to_summarize.iter().chain(turn_prefix) {
        ops.extract(message);
    }
    Some(CompactionPreparation {
        to_summarize: to_summarize.to_vec(),
        turn_prefix: turn_prefix.to_vec(),
        previous,
        files: ops.lists(),
    })
}

#[derive(Default)]
struct FileOperations {
    read: BTreeSet<String>,
    written: BTreeSet<String>,
    edited: BTreeSet<String>,
}

impl FileOperations {
    fn extract(&mut self, message: &Message) {
        let Message::Assistant(reply) = message else {
            return;
        };
        for call in reply.tool_calls() {
            let Some(path) = call
                .function
                .arguments
                .get("path")
                .and_then(|path| path.as_str())
                .filter(|path| is_listed(path))
            else {
                continue;
            };
            let set = match call.function.name.as_str() {
                "read" => &mut self.read,
                "write" => &mut self.written,
                "edit" => &mut self.edited,
                _ => continue,
            };
            set.insert(path.to_owned());
        }
    }

    fn lists(&self) -> FileLists {
        let modified: BTreeSet<&String> = self.edited.iter().chain(&self.written).collect();
        FileLists {
            read_files: self
                .read
                .iter()
                .filter(|path| !modified.contains(path))
                .cloned()
                .collect(),
            modified_files: modified.into_iter().cloned().collect(),
        }
    }
}

fn is_listed(path: &str) -> bool {
    !path.is_empty() && !path.contains('\n')
}

fn format_file_operations(read_files: &[String], modified_files: &[String]) -> String {
    let lists = [
        ("read-files", read_files),
        ("modified-files", modified_files),
    ];
    let mut text = String::new();
    for (tag, files) in lists {
        let files: Vec<&str> = files
            .iter()
            .map(String::as_str)
            .filter(|path| is_listed(path))
            .collect();
        if !files.is_empty() {
            text.push_str(&format!("\n\n<{tag}>\n{}\n</{tag}>", files.join("\n")));
        }
    }
    text
}

fn take_file_list<'t>(body: &'t str, tag: &str) -> (&'t str, Vec<String>) {
    let (open, close) = (format!("\n\n<{tag}>\n"), format!("\n</{tag}>"));
    let listed = body.strip_suffix(close.as_str());
    match listed.and_then(|listed| listed.rsplit_once(open.as_str())) {
        Some((rest, files)) => (rest, files.split('\n').map(str::to_owned).collect()),
        None => (body, Vec::new()),
    }
}

fn without_file_lists(summary: &str) -> &str {
    let mut text = summary;
    loop {
        let end = text.trim_end();
        let tagged = ["read-files", "modified-files"]
            .into_iter()
            .find_map(|tag| {
                let listed = end.strip_suffix(&format!("</{tag}>"))?;
                listed.rfind(&format!("<{tag}>"))
            });
        match tagged.and_then(|at| end.get(..at)) {
            Some(before) => text = before.trim_end(),
            None => return text,
        }
    }
}

fn truncate_for_summary(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max_chars).collect();
    format!("{kept}…")
}

fn serialize_conversation(messages: &[impl Borrow<Message>]) -> String {
    let mut parts = Vec::new();
    for message in messages {
        match message.borrow() {
            Message::System { content } if !content.is_empty() => {
                parts.push(format!("[User]: {content}"));
            }
            Message::System { .. } => {}
            Message::User { content } => {
                for result in content.iter().filter_map(UserContent::as_tool_result) {
                    let text: String = result.content.iter().map(|part| part.to_text("")).collect();
                    if !text.is_empty() {
                        parts.push(format!(
                            "[Tool result]: {}",
                            truncate_for_summary(&text, TOOL_RESULT_MAX_CHARS)
                        ));
                    }
                }
                let text: String = content
                    .iter()
                    .filter_map(|item| match item {
                        UserContent::Text(text) => Some(text.text.as_str()),
                        _ => None,
                    })
                    .collect();
                if !text.is_empty() {
                    parts.push(format!("[User]: {text}"));
                }
            }
            Message::Assistant(reply) => {
                let calls: Vec<String> = reply
                    .tool_calls()
                    .map(|call| {
                        let arguments: Vec<String> = call
                            .function
                            .arguments
                            .iter()
                            .map(|(key, value)| format!("{key}={value}"))
                            .collect();
                        format!("{}({})", call.function.name.as_str(), arguments.join(", "))
                    })
                    .collect();
                let texts: Vec<&str> = reply
                    .content
                    .iter()
                    .filter_map(AssistantContent::as_text)
                    .collect();
                if !texts.is_empty() {
                    parts.push(format!("[Assistant]: {}", texts.join("\n")));
                }
                if !calls.is_empty() {
                    parts.push(format!("[Assistant tool calls]: {}", calls.join("; ")));
                }
            }
        }
    }
    parts.join("\n\n")
}

fn fit_to_model<'t>(
    text: &'t str,
    spec: &ModelSpec,
    summary_tokens: u64,
) -> (std::borrow::Cow<'t, str>, Option<u64>) {
    let chars = |tokens: u64| usize::try_from(tokens.saturating_mul(3)).unwrap_or(usize::MAX);
    let most = spec
        .output_limit()
        .map_or(summary_tokens, |limit| summary_tokens.min(u64::from(limit)));
    let (most, budget) = match spec.input_limit().map(u64::from) {
        None => (most, 400_000),
        Some(limit) => {
            let room = limit.saturating_sub(16_384).max(limit / 2);
            let most = most.min(room / 2);
            let least = chars(16_384u64.min(limit / 8));
            (most, chars(room.saturating_sub(most)).max(least))
        }
    };
    let known = spec.max_output_tokens.is_some() || spec.context_window.is_some();
    let most = known.then_some(most);
    let left_out = text.chars().count().saturating_sub(budget);
    if left_out == 0 {
        return (std::borrow::Cow::Borrowed(text), most);
    }
    let start = text
        .char_indices()
        .nth(left_out)
        .map_or(text.len(), |(start, _)| start);
    let rest = text.get(start..).unwrap_or_default();
    let cut = format!("[\u{2026} {left_out} earlier characters left out]\n{rest}");
    (std::borrow::Cow::Owned(cut), most)
}

const CONTEXT_SAFETY_TOKENS: u64 = 4_096;
const CONTEXT_SAFETY_PERCENT: u64 = 15;
const MIN_OUTPUT_WITH_RATIO_MARGIN: u64 = 32_768;

fn clamp_max_tokens(spec: &ModelSpec, input_tokens: u64, max_tokens: u64) -> u64 {
    let Some(window) = spec
        .context_window
        .map(u64::from)
        .filter(|&window| window > 0)
    else {
        return max_tokens.max(1);
    };
    let ratio = input_tokens
        .saturating_mul(CONTEXT_SAFETY_PERCENT)
        .div_ceil(100);
    let margin = CONTEXT_SAFETY_TOKENS.max(ratio);
    let mut room = window.saturating_sub(input_tokens).saturating_sub(margin);
    if room < MIN_OUTPUT_WITH_RATIO_MARGIN {
        let fixed = window
            .saturating_sub(input_tokens)
            .saturating_sub(CONTEXT_SAFETY_TOKENS);
        room = MIN_OUTPUT_WITH_RATIO_MARGIN.min(fixed);
    }
    max_tokens.min(room.max(1))
}

fn summarization_request(
    (system, prompt): (&str, String),
    spec: &ModelSpec,
    reasoning: Option<Reasoning>,
    max_output: Option<u64>,
) -> Result<CompletionRequest, UnsupportedOption> {
    let mut options = spec.default_options(reasoning);
    options.cache = None;
    if reasoning.is_some() && spec.validate(&options).is_err() {
        options.reasoning = None;
    }
    spec.validate(&options)?;
    if spec.default_options(None).cache.is_some() {
        options.cache = Some(CacheRetention::None);
    }
    let input = request_tokens(
        (Some(system), None),
        &[Message::user(prompt.as_str())],
        None,
    );
    let request = CompletionRequest::new(Message::user(prompt))
        .preamble(system.to_owned())
        .options(options);
    let most = match max_output {
        Some(exact) => Some(exact),
        None => spec
            .output_limit()
            .map(|most| clamp_max_tokens(spec, input, u64::from(most))),
    };
    Ok(match most {
        Some(most) => request.max_tokens(most),
        None => request,
    })
}

fn with_focus(prompt: &str, instructions: &str) -> String {
    let instructions = instructions.trim();
    if instructions.is_empty() {
        prompt.to_owned()
    } else {
        format!("{prompt}\n\nAdditional focus: {instructions}")
    }
}

fn summary_request(
    messages: &[impl Borrow<Message>],
    (previous, instructions): (Option<&SummaryState>, &str),
    spec: &ModelSpec,
    reasoning: Option<Reasoning>,
) -> Result<CompletionRequest, UnsupportedOption> {
    let previous = previous.and_then(SummaryState::previous_summary);
    let base = match previous {
        Some(_) => UPDATE_SUMMARIZATION_PROMPT,
        None => SUMMARIZATION_PROMPT,
    };
    let mut prompt = format!(
        "<conversation>\n{}\n</conversation>\n\n",
        serialize_conversation(messages)
    );
    if let Some(previous) = previous {
        prompt.push_str(&format!(
            "<previous-summary>\n{previous}\n</previous-summary>\n\n"
        ));
    }
    prompt.push_str(&with_focus(base, instructions));
    summarization_request((SUMMARIZATION_SYSTEM_PROMPT, prompt), spec, reasoning, None)
}

fn turn_prefix_request(
    messages: &[impl Borrow<Message>],
    instructions: &str,
    spec: &ModelSpec,
    reasoning: Option<Reasoning>,
) -> Result<CompletionRequest, UnsupportedOption> {
    let prompt = format!(
        "# Conversation\n{}\n\n# Instructions\n{TURN_PREFIX_SUMMARIZATION_PROMPT}",
        serialize_conversation(messages)
    );
    let prompt = with_focus(&prompt, instructions);
    summarization_request((SUMMARIZATION_SYSTEM_PROMPT, prompt), spec, reasoning, None)
}

fn no_history(previous: Option<&SummaryState>) -> String {
    previous
        .map_or("No prior history.", |state| &state.summary)
        .to_owned()
}

fn merge_split_turn(history: &str, prefix: &str) -> String {
    let history = without_file_lists(history);
    format!("{history}\n\n---\n\n**Turn Context (split turn):**\n\n{prefix}")
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use solar_agent_core::{MessageContent, MessageRole};

    use super::*;

    fn provider(kind: ProviderKind) -> ProviderProfile {
        ProviderProfile {
            id: "test".into(),
            name: "Test".into(),
            kind,
            base_url: String::new(),
            models: Vec::new(),
            experimental: false,
        }
    }

    fn user(text: impl Into<String>) -> ConversationMessage {
        ConversationMessage {
            role: MessageRole::User,
            content: MessageContent::Text(text.into()),
        }
    }

    #[test]
    fn a_smaller_fallback_window_compacts_before_the_request_is_sent() {
        let history = [user("Earlier request"), user("x".repeat(80_000))];
        let wide = RigContext::with_input_limit(
            &provider(ProviderKind::OpenAi),
            "unknown-wide",
            "",
            &history,
            Some(128_000),
        )
        .unwrap();
        let narrow = RigContext::with_input_limit(
            &provider(ProviderKind::OpenAi),
            "unknown-narrow",
            "",
            &history,
            Some(8_000),
        )
        .unwrap();
        let tokens = wide.estimate("system", &[]).unwrap();
        assert!(wide.plan(tokens, Some(1), false).is_none());
        assert!(narrow.plan(tokens, Some(1), true).is_some());
    }

    #[test]
    fn known_models_compact_at_rigs_input_limit_and_preserve_the_pending_prompt() {
        let history = [user("Earlier request"), user("x".repeat(80_000))];
        let context = RigContext::new(
            &provider(ProviderKind::ChatGpt),
            "gpt-6.2-sol",
            "Previous checkpoint",
            &history,
        )
        .unwrap();
        assert_eq!(context.input_limit(), Some(922_000));
        let threshold = 922_000 - CompactionSettings::default().reserve_tokens;
        assert!(context.plan(threshold, Some(1), false).is_none());
        let plan = context.plan(threshold + 1, Some(1), false).unwrap();
        assert_eq!(plan.messages_folded(), 1);
        let (_, request) = plan.history_request(0, None).unwrap().unwrap();
        assert!(request.tools.is_empty());
        assert_eq!(
            request.system_prompt.as_deref(),
            Some(SUMMARIZATION_SYSTEM_PROMPT)
        );
        assert_eq!(request.max_output_tokens, None);
        let MessageContent::Text(text) = &request.messages[0].content else {
            panic!("expected the Rig summary prompt");
        };
        assert!(text.contains("Previous checkpoint"));
        assert!(text.contains("Earlier request"));
        assert!(!text.contains("xxxxxxxx"));
        let summary = plan.summary(Some("New checkpoint".into()), None).unwrap();
        assert_eq!(SummaryState::read(&summary).summary, "New checkpoint");
        assert_eq!(
            render_context_summary(&summary).as_deref(),
            Some(summary.as_str())
        );
    }

    #[test]
    fn overflow_with_an_unknown_limit_keeps_tool_results_with_their_calls() {
        let history = [
            user("Starting prompt"),
            ConversationMessage {
                role: MessageRole::Assistant,
                content: MessageContent::ToolUse {
                    tool_use_id: "call-1".into(),
                    name: "read".into(),
                    input: json!({"path": "report.txt"}),
                },
            },
            ConversationMessage {
                role: MessageRole::User,
                content: MessageContent::ToolResult {
                    tool_use_id: "call-1".into(),
                    content: "result".repeat(16_000),
                    is_error: false,
                },
            },
        ];
        let context = RigContext::new(
            &provider(ProviderKind::LiteLlm),
            "custom-alias",
            "Existing summary",
            &history,
        )
        .unwrap();
        assert_eq!(context.input_limit(), None);
        assert!(context.plan(u64::MAX, None, false).is_none());
        let plan = context.plan(u64::MAX, None, true).unwrap();
        assert_eq!(plan.messages_folded(), 1);
        assert!(plan.history_request(0, None).unwrap().is_none());
        let request = plan.turn_prefix_request().unwrap().unwrap();
        assert_eq!(request.model.as_str(), "custom-alias");
        assert!(plan.summary(None, None).is_none());
        let summary = plan
            .summary(None, Some("Earlier part of this turn".into()))
            .unwrap();
        let text = SummaryState::read(&summary).summary;
        assert!(text.contains("Existing summary"));
        assert!(text.contains("Turn Context (split turn)"));
        assert!(text.contains("Earlier part of this turn"));
    }

    #[test]
    fn an_oversized_pending_prompt_is_never_replaced_with_a_summary() {
        let history = [user("x".repeat(80_000))];
        let context =
            RigContext::new(&provider(ProviderKind::LiteLlm), "alias", "", &history).unwrap();
        assert!(context.plan(u64::MAX, Some(0), true).is_none());
    }

    #[test]
    fn a_smaller_gateway_summarizes_old_history_in_ordered_requests() {
        let history = [
            user(format!("First old request {}", "a".repeat(25_000))),
            user(format!("Second old request {}", "b".repeat(25_000))),
            user(format!("Most recent history {}", "c".repeat(25_000))),
            user("Current request with its attachments"),
        ];
        let context = RigContext::with_input_limit(
            &provider(ProviderKind::LiteLlm),
            "smaller-model",
            "Existing checkpoint",
            &history,
            Some(12_000),
        )
        .unwrap();
        let estimate = context.estimate("System prompt", &[]).unwrap();
        assert!(estimate > 12_000);
        let plan = context.plan(estimate, Some(3), false).unwrap();
        assert_eq!(plan.messages_folded(), 2);
        let (next, first) = plan.history_request(0, None).unwrap().unwrap();
        assert_eq!(next, 1);
        let (end, second) = plan
            .history_request(next, Some("Summary of the first request"))
            .unwrap()
            .unwrap();
        assert_eq!(end, 2);
        assert!(plan.history_request(end, None).unwrap().is_none());

        let text = |turn: TurnRequest| {
            let MessageContent::Text(text) = &turn.messages[0].content else {
                panic!("expected a summary prompt");
            };
            text.clone()
        };
        let first = text(first);
        assert!(first.contains("First old request"));
        assert!(first.contains("Existing checkpoint"));
        assert!(!first.contains("Second old request"));
        let second = text(second);
        assert!(second.contains("Second old request"));
        assert!(second.contains("Summary of the first request"));
        assert!(!second.contains("Current request"));
    }
}
