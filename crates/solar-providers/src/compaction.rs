//! Rig's context policy over Solar's saved model history.

use rig_core::catalog::ModelSpec;
use rig_core::completion::{CompletionRequest, ToolDefinition as RigToolDefinition};
use rig_core::conversation::{Conversation, Entry};
use rig_core::message::Message;
use rig_core::providers::registry::ProviderId;
use rig_memory::{
    CompactionPreparation, CompactionSettings, SummaryState, find_cut_point, merge_split_turn,
    no_history, prepare_compaction_at, request_tokens, summarized_prefix, summary_author,
    summary_request, turn_prefix_request,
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
        let mut conversation = Conversation::new();
        if let Some(summary) = render_context_summary(summary) {
            conversation.push(Entry::new(Message::user(summary)).by(summary_author()));
        }
        for message in solar_messages_to_rig(history.to_vec()).map_err(|error| error.to_string())? {
            conversation.push(message);
        }
        let spec = match profile.catalog_model_spec(model) {
            Some(spec) => spec,
            None => ModelSpec::new(
                ProviderId::declare("solar").map_err(|error| error.to_string())?,
                model,
            ),
        };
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
        let cut = find_cut_point(
            messages,
            (start, messages.len()),
            defaults.keep_recent_tokens,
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
        })
    }
}

pub struct RigCompactionPlan {
    prepared: CompactionPreparation,
    folded: usize,
    model: ModelSpec,
    model_id: String,
    accepts_max_output_tokens: bool,
}

impl RigCompactionPlan {
    pub fn messages_folded(&self) -> usize {
        self.folded
    }

    pub fn history_request(&self) -> Result<Option<TurnRequest>, String> {
        if self.prepared.to_summarize.is_empty() {
            return Ok(None);
        }
        let request = summary_request(
            &self.prepared.to_summarize,
            (self.prepared.previous.as_ref(), ""),
            &self.model,
            None,
        );
        self.turn_request(request.map_err(|error| error.to_string())?)
            .map(Some)
    }

    pub fn turn_prefix_request(&self) -> Result<Option<TurnRequest>, String> {
        if self.prepared.turn_prefix.is_empty() {
            return Ok(None);
        }
        let request = turn_prefix_request(&self.prepared.turn_prefix, "", &self.model, None);
        self.turn_request(request.map_err(|error| error.to_string())?)
            .map(Some)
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
        turn.max_output_tokens = request
            .max_tokens
            .filter(|_| self.accepts_max_output_tokens);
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
        let request = plan.history_request().unwrap().unwrap();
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
        assert!(plan.history_request().unwrap().is_none());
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
}
