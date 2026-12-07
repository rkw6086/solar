//! Rig's context policy over Solar's saved model history.

use rig_core::catalog::ModelSpec;
use rig_core::completion::{CompletionRequest, ToolDefinition as RigToolDefinition};
use rig_core::conversation::{Conversation, Entry};
use rig_core::message::Message;
use rig_core::providers::registry::ProviderId;
use rig_memory::{
    CompactionPreparation, CompactionSettings, SummaryState, find_cut_point, fit_to_model,
    merge_split_turn, no_history, prepare_compaction_at, request_tokens, summarized_prefix,
    summary_author, summary_request, turn_prefix_request,
};
use solar_agent_core::{ConversationMessage, ToolDefinition, TurnRequest};

use crate::{ProviderKind, ProviderProfile, rig_messages_to_solar, solar_messages_to_rig};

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
            Message::system(system).into(),
            Message::user(prompt.into_owned()).into(),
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
        && let [rig_core::message::UserContent::Text(text)] = content.as_slice()
    {
        return Ok((system, &text.text));
    }
    Err("Rig's summary did not have the expected system and text prompts.".into())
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
            Some(rig_memory::SUMMARIZATION_SYSTEM_PROMPT)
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
