//! Solar's durable effect receipts around Rig's agent state machine.
//!
//! Rig owns turn advancement, tool-call validation, canonical conversation
//! history, usage, and completion. Solar records only the host-side execution
//! facts needed to avoid replaying an interrupted action.

use std::collections::BTreeSet;

use rig_agent::completion::PromptError;
use rig_agent::run::{
    AgentRun, AgentRunStep, InvalidToolCallAction, ModelTurn, ModelTurnOutcome, PendingToolCall,
    RetryRequest, TurnPolicy,
};
use rig_core::message::{AssistantContent, AssistantMessage, Message};
use serde::{Deserialize, Serialize};
use solar_agent_core::{
    CompletedModelTurn, ContentPart, ConversationMessage, MessageContent, MessageRole, ToolCall,
    ToolResult, ToolResultStatus, Usage,
};

use crate::rig_conversion::{
    rig_messages_to_solar, rig_tool_call_to_solar, rig_usage_to_solar, solar_messages_to_rig,
    solar_tool_result_output, solar_usage_to_rig,
};

mod legacy;
const FORMAT_VERSION: u8 = 2;

#[derive(Clone, Debug)]
pub enum OrbitStep {
    Model {
        messages: Vec<ConversationMessage>,
        turn: usize,
    },
    Tools {
        calls: Vec<ToolCall>,
    },
    Done {
        text: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EffectReceipt {
    call: ToolCall,
    started: bool,
    result: Option<ToolResult>,
    /// Rig ties each tool answer to the issuing turn and position.
    pending: PendingToolCall,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(try_from = "legacy::Envelope")]
pub struct RigOrbitRun {
    format_version: u8,
    id: String,
    rig_run: AgentRun,
    // Rig starts each new user prompt at turn one. Keep the host run's
    // numbering and token accounting continuous across steering messages.
    #[serde(default)]
    prior_turns: usize,
    #[serde(default)]
    prior_usage: Usage,
    #[serde(default)]
    effects: Vec<EffectReceipt>,
    #[serde(default)]
    awaiting_model: bool,
    #[serde(default)]
    advance_pending: bool,
    #[serde(default)]
    interruption: Option<String>,
}

impl RigOrbitRun {
    pub fn new(
        id: String,
        history: Vec<ConversationMessage>,
        max_turns: Option<usize>,
    ) -> Result<Self, String> {
        let mut messages = solar_messages_to_rig(history).map_err(|e| e.to_string())?;
        let prompt = messages.pop().ok_or("An Orbit run needs a user message")?;
        if !matches!(prompt, Message::User { .. }) {
            return Err("An Orbit run must begin with a user message".into());
        }
        Ok(Self {
            format_version: FORMAT_VERSION,
            id,
            // Rig requires a numeric budget and counts turns with a usize. For
            // an unlimited run, allow every turn that its counter can represent.
            rig_run: AgentRun::new(prompt)
                .with_history(messages)
                .max_turns(max_turns.unwrap_or(usize::MAX)),
            prior_turns: 0,
            prior_usage: Usage::default(),
            effects: Vec::new(),
            awaiting_model: false,
            advance_pending: false,
            interruption: None,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn turn(&self) -> usize {
        self.prior_turns.saturating_add(self.rig_run.turn())
    }

    pub fn usage(&self) -> Usage {
        let current = rig_usage_to_solar(self.rig_run.usage());
        combined_usage(&self.prior_usage, current)
    }

    /// Start a fresh Rig prompt inside this Solar task, keeping the exact settled
    /// Rig messages (including tool receipts) and the task's original turn budget.
    pub fn steer(
        &mut self,
        inputs: Vec<ConversationMessage>,
        total_limit: Option<usize>,
    ) -> Result<(), String> {
        self.ensure_active()?;
        if self.awaiting_model || self.advance_pending || !self.effects.is_empty() {
            return Err(
                "Steering must wait for the current model response and tool calls to settle."
                    .into(),
            );
        }
        if inputs.is_empty()
            || inputs.iter().any(|message| {
                message.role != MessageRole::User
                    || match &message.content {
                        MessageContent::Text(_) => false,
                        MessageContent::MultiPart(parts) => {
                            parts.is_empty()
                                || !parts.iter().all(|part| {
                                    matches!(part, ContentPart::Text(_) | ContentPart::Image { .. })
                                })
                        }
                        MessageContent::ToolUse { .. } | MessageContent::ToolResult { .. } => true,
                    }
            })
        {
            return Err("Steering requires a user message.".into());
        }
        let mut additions = solar_messages_to_rig(inputs).map_err(|e| e.to_string())?;
        let prompt = additions.pop().ok_or("Steering requires a user message.")?;
        let mut history = self.rig_run.full_history();
        history.extend(additions);
        let consumed = self.turn();
        let usage = self.usage();
        let remaining = total_limit.unwrap_or(usize::MAX).saturating_sub(consumed);
        self.rig_run = AgentRun::new(prompt)
            .with_history(history)
            .max_turns(remaining);
        self.prior_turns = consumed;
        self.prior_usage = usage;
        Ok(())
    }

    pub fn is_terminal(&self) -> bool {
        self.interruption.is_some() || self.rig_run.is_done()
    }

    pub fn interruption(&self) -> Option<&str> {
        self.interruption.as_deref()
    }

    pub fn history(&self) -> Result<Vec<ConversationMessage>, String> {
        self.ensure_format()?;
        rig_messages_to_solar(&self.rig_run.full_history()).map_err(|e| e.to_string())
    }

    pub fn next_step(&mut self) -> Result<OrbitStep, String> {
        self.ensure_active()?;
        if !self.effects.is_empty() {
            return Ok(OrbitStep::Tools {
                calls: self
                    .effects
                    .iter()
                    .filter(|effect| effect.result.is_none())
                    .map(|effect| effect.call.clone())
                    .collect(),
            });
        }
        if self.awaiting_model {
            return Err("PromptCancelled: a model response is pending".into());
        }
        let step = self.rig_run.next_step().map_err(|error| match error {
            PromptError::MaxTurns { max_turns, .. } => format!(
                "Reached the {}-turn limit. To continue without this limit, select Unlimited in Settings → Work and connections → Model turns per run, then send a follow-up in this thread.", self.prior_turns.saturating_add(max_turns)
            ),
            other => other.to_string(),
        })?;
        self.advance_pending = false;
        match step {
            AgentRunStep::CallModel {
                prompt,
                mut history,
                turn,
            } => {
                history.push(prompt);
                self.awaiting_model = true;
                Ok(OrbitStep::Model {
                    messages: rig_messages_to_solar(&history).map_err(|e| e.to_string())?,
                    turn: self.prior_turns.saturating_add(turn),
                })
            }
            AgentRunStep::CallTools { calls } => {
                self.effects = calls
                    .into_iter()
                    .map(|pending| {
                        let (call, result) = match &pending {
                            PendingToolCall::Execute(exec) => {
                                (rig_tool_call_to_solar(exec.tool_call()), None)
                            }
                            PendingToolCall::Malformed(bad) => {
                                let id = bad.id().wire().into_owned();
                                let result = denied_result(
                                    &id,
                                    "Tool arguments must be a JSON object; no action was executed",
                                );
                                (
                                    ToolCall {
                                        id,
                                        name: bad.name().as_str().to_owned(),
                                        arguments: serde_json::Value::String(
                                            bad.raw_arguments().to_owned(),
                                        ),
                                    },
                                    Some(result),
                                )
                            }
                            _ => return Err("Unsupported Rig pending tool call".to_owned()),
                        };
                        Ok(EffectReceipt {
                            call,
                            started: false,
                            result,
                            pending,
                        })
                    })
                    .collect::<Result<_, String>>()?;
                Ok(OrbitStep::Tools {
                    calls: self
                        .effects
                        .iter()
                        .filter(|effect| effect.result.is_none())
                        .map(|effect| effect.call.clone())
                        .collect(),
                })
            }
            AgentRunStep::Done(response) => Ok(OrbitStep::Done {
                text: response.output(),
            }),
        }
    }

    pub fn accept_model_turn(&mut self, turn: CompletedModelTurn) -> Result<(), String> {
        self.ensure_active()?;
        if !self.awaiting_model {
            return Err("No Orbit model call is awaiting a response".into());
        }
        // Reject ambiguous correlation atomically before changing Rig history.
        let mut ids = BTreeSet::new();
        for call in &turn.tool_calls {
            if call.id.trim().is_empty() || !ids.insert(call.id.clone()) {
                return Err("The model returned an empty or duplicate tool-call ID".into());
            }
        }
        if turn.assistant_content.iter().any(|part| {
            matches!(
                part,
                ContentPart::ToolUse { .. } | ContentPart::ToolResult { .. }
            )
        }) {
            return Err("Tool calls must be supplied separately from assistant content".into());
        }
        let mut parts = turn.assistant_content;
        parts.extend(
            turn.tool_calls
                .into_iter()
                .map(|call| ContentPart::ToolUse {
                    tool_use_id: call.id,
                    name: call.name,
                    input: call.arguments,
                }),
        );
        let choice = if parts.is_empty() {
            vec![AssistantContent::text("")]
        } else {
            let converted = solar_messages_to_rig(vec![ConversationMessage {
                role: MessageRole::Assistant,
                content: MessageContent::MultiPart(parts),
            }])
            .map_err(|e| e.to_string())?;
            let Message::Assistant(message) = converted.into_iter().next().unwrap() else {
                return Err("Expected an assistant response".into());
            };
            message.content
        };
        let mut candidate = self.rig_run.clone();
        let mut outcome = candidate
            .model_response(ModelTurn::new(
                AssistantMessage::default(),
                choice,
                solar_usage_to_rig(&turn.usage),
                TurnPolicy::new(turn.advertised_tools.into_iter().collect(), None, None)
                    .map_err(|e| e.to_string())?,
                serde_json::Value::Null,
            ))
            .map_err(|e| e.to_string())?;
        while let ModelTurnOutcome::NeedsResolution(context) = outcome {
            outcome = candidate
                .resolve_invalid_tool_call(InvalidToolCallAction::skip(format!(
                    "[ERROR] Tool '{}' was not advertised for this request; no action was executed",
                    context.tool_name
                )))
                .map_err(|e| e.to_string())?;
        }
        self.rig_run = candidate;
        self.awaiting_model = false;
        self.advance_pending = true;
        Ok(())
    }

    /// Continue an accepted tool-free response using the remaining model-call budget.
    pub fn continue_with_feedback(&mut self, feedback: String) -> Result<(), String> {
        self.rig_run
            .retry_model_turn(RetryRequest::Feedback(feedback))
            .map_err(|error| error.to_string())?;
        self.advance_pending = false;
        Ok(())
    }

    pub fn record_tool_started(&mut self, call_id: &str) -> Result<(), String> {
        self.ensure_active()?;
        let effect = self.effect_mut(call_id)?;
        if effect.started || effect.result.is_some() {
            return Err("This tool call was already started or settled".into());
        }
        effect.started = true;
        Ok(())
    }

    pub fn record_tool_result(&mut self, result: ToolResult) -> Result<(), String> {
        self.ensure_active()?;
        let effect = self.effect_mut(&result.call_id)?;
        if effect.result.is_some() {
            return Err("This tool call already has a result".into());
        }
        if !effect.started
            && !matches!(
                result.status,
                ToolResultStatus::Denied | ToolResultStatus::Cancelled
            )
        {
            return Err(
                "A tool must have a start receipt before recording its execution result".into(),
            );
        }
        effect.result = Some(result);
        Ok(())
    }

    pub fn commit_tool_batch(&mut self) -> Result<(), String> {
        self.ensure_active()?;
        if self.effects.is_empty() {
            return Err("No Orbit tool batch is awaiting results".into());
        }
        let results = self
            .effects
            .iter()
            .map(|effect| {
                let result = effect
                    .result
                    .clone()
                    .ok_or("An Orbit tool call is still awaiting its result")?;
                if result.call_id != effect.call.id {
                    return Err("Mismatched tool receipt in Orbit run checkpoint".into());
                }
                Ok::<_, String>(match effect.pending.clone() {
                    PendingToolCall::Execute(exec)
                        if exec.id().wire().as_ref() == effect.call.id.as_str()
                            && exec.name().as_str() == effect.call.name =>
                    {
                        exec.answer(solar_tool_result_output(result))
                    }
                    PendingToolCall::Malformed(bad)
                        if bad.id().wire().as_ref() == effect.call.id.as_str()
                            && bad.name().as_str() == effect.call.name =>
                    {
                        bad.answer(Some(InvalidToolCallAction::skip(result.content)))
                    }
                    _ => return Err("Unsupported or mismatched pending Rig tool call".to_owned()),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut candidate = self.rig_run.clone();
        candidate.answer_all(results).map_err(|e| e.to_string())?;
        self.rig_run = candidate;
        self.effects.clear();
        Ok(())
    }

    /// Stop without replaying host effects. Completed results remain exact;
    /// started effects without a receipt have an explicitly unknown outcome.
    pub fn interrupt(&mut self, reason: impl Into<String>) -> Result<(), String> {
        self.ensure_format()?;
        if self.interruption.is_some() {
            return Ok(());
        }
        if self.advance_pending {
            // Materialize the accepted assistant response and its pending calls.
            // This advances only Rig state; no provider or tool is invoked.
            let _ = self.next_step()?;
        }
        for effect in &mut self.effects {
            if effect.result.is_none() {
                effect.result = Some(stopped_effect(&effect.call.id, effect.started));
            }
        }
        if !self.effects.is_empty() {
            self.commit_tool_batch()?;
        }
        self.interruption = Some(reason.into());
        Ok(())
    }

    fn effect_mut(&mut self, call_id: &str) -> Result<&mut EffectReceipt, String> {
        self.effects
            .iter_mut()
            .find(|effect| effect.call.id == call_id)
            .ok_or_else(|| "Tool result does not match a pending Orbit call".into())
    }

    fn ensure_format(&self) -> Result<(), String> {
        if self.format_version != FORMAT_VERSION {
            return Err("Unsupported Solar Rig run checkpoint version".into());
        }
        Ok(())
    }

    fn ensure_active(&self) -> Result<(), String> {
        self.ensure_format()?;
        if let Some(reason) = &self.interruption {
            return Err(reason.clone());
        }
        Ok(())
    }
}

fn combined_usage(prior: &Usage, current: Usage) -> Usage {
    Usage {
        input_tokens: prior.input_tokens.saturating_add(current.input_tokens),
        output_tokens: prior.output_tokens.saturating_add(current.output_tokens),
        cached_input_tokens: prior
            .cached_input_tokens
            .saturating_add(current.cached_input_tokens),
        cache_creation_input_tokens: prior
            .cache_creation_input_tokens
            .saturating_add(current.cache_creation_input_tokens),
    }
}

fn stopped_effect(id: &str, started: bool) -> ToolResult {
    ToolResult {
                    call_id: id.to_owned(),
                    content: if started {
                        "The task stopped after this action started. Its outcome is unknown; it was not replayed."
                    } else {
                        "The task stopped before this action was executed. It was not replayed."
                    }
                    .into(),
                    status: if started {
                        ToolResultStatus::Error
                    } else {
                        ToolResultStatus::Cancelled
                    },
                    images: Vec::new(),
    }
}

fn denied_result(call_id: &str, message: &str) -> ToolResult {
    ToolResult {
        call_id: call_id.into(),
        content: message.into(),
        status: ToolResultStatus::Denied,
        images: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use solar_agent_core::StopReason;

    fn run_with_limit(max_turns: Option<usize>) -> RigOrbitRun {
        RigOrbitRun::new(
            "run-1".into(),
            vec![ConversationMessage {
                role: MessageRole::User,
                content: MessageContent::Text("Read my notes".into()),
            }],
            max_turns,
        )
        .unwrap()
    }

    fn run(max_turns: usize) -> RigOrbitRun {
        run_with_limit(Some(max_turns))
    }

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: json!({"path":"notes.txt"}),
        }
    }

    fn turn(calls: Vec<ToolCall>, text: &str) -> CompletedModelTurn {
        CompletedModelTurn {
            assistant_content: if text.is_empty() {
                vec![]
            } else {
                vec![ContentPart::Text(text.into())]
            },
            tool_calls: calls,
            usage: Usage {
                input_tokens: 10,
                output_tokens: 2,
                ..Default::default()
            },
            stop_reason: StopReason::Completed,
            advertised_tools: ["files_read".into()].into_iter().collect(),
        }
    }

    fn result(id: &str, text: &str) -> ToolResult {
        ToolResult {
            call_id: id.into(),
            content: text.into(),
            status: ToolResultStatus::Success,
            images: vec![],
        }
    }

    fn history_json(run: &RigOrbitRun) -> String {
        serde_json::to_string(&run.history().unwrap()).unwrap()
    }

    fn user(text: &str) -> ConversationMessage {
        ConversationMessage {
            role: MessageRole::User,
            content: MessageContent::Text(text.into()),
        }
    }

    #[test]
    fn steering_keeps_settled_receipts_images_and_total_turn_budget_across_checkpoints() {
        let mut run = run(3);
        run.next_step().unwrap();
        run.accept_model_turn(turn(vec![call("read", "files_read")], ""))
            .unwrap();
        run.next_step().unwrap();
        run.record_tool_started("read").unwrap();
        assert!(run.steer(vec![user("too early")], Some(3)).is_err());
        run.record_tool_result(result("read", "resolved contents"))
            .unwrap();
        run.commit_tool_batch().unwrap();
        let rich = ConversationMessage {
            role: MessageRole::User,
            content: MessageContent::MultiPart(vec![
                ContentPart::Text("see diagram".into()),
                ContentPart::Image {
                    data: vec![1, 2, 3],
                    mime_type: "image/png".into(),
                },
            ]),
        };
        run.steer(vec![user("use this instead"), rich.clone()], Some(3))
            .unwrap();
        let mut run: RigOrbitRun =
            serde_json::from_value(serde_json::to_value(run).unwrap()).unwrap();
        let OrbitStep::Model { messages, turn: 2 } = run.next_step().unwrap() else {
            panic!("steering should use turn two")
        };
        assert_eq!(messages.last(), Some(&rich));
        assert_eq!(messages[messages.len() - 2], user("use this instead"));
        assert_eq!(history_json(&run).matches("resolved contents").count(), 1);
        assert!(!history_json(&run).contains("too early"));
        run.accept_model_turn(turn(vec![], "answer to correction"))
            .unwrap();
        assert!(matches!(run.next_step().unwrap(), OrbitStep::Done { .. }));
        run.steer(vec![user("one more instruction")], Some(3))
            .unwrap();
        assert!(matches!(
            run.next_step().unwrap(),
            OrbitStep::Model { turn: 3, .. }
        ));
        run.accept_model_turn(turn(vec![], "last answer")).unwrap();
        run.next_step().unwrap();
        run.steer(vec![user("at the turn limit")], Some(3)).unwrap();
        assert!(run.next_step().unwrap_err().contains("3-turn limit"));
        assert!(history_json(&run).contains("at the turn limit"));
        assert_eq!(run.turn(), 3);
        assert_eq!(run.usage().input_tokens, 30);
        assert_eq!(run.usage().output_tokens, 6);
    }

    #[test]
    fn steering_cannot_fake_a_tool_receipt_or_revive_a_stopped_run() {
        let mut run = run(4);
        let invalid = ConversationMessage {
            role: MessageRole::User,
            content: MessageContent::ToolResult {
                tool_use_id: "injected".into(),
                content: "not a real result".into(),
                is_error: false,
            },
        };
        let before = serde_json::to_value(&run).unwrap();
        assert!(run.steer(vec![invalid], Some(4)).is_err());
        assert_eq!(serde_json::to_value(&run).unwrap(), before);
        assert!(matches!(run.next_step().unwrap(), OrbitStep::Model { .. }));
        assert!(run.steer(vec![user("out of order")], Some(4)).is_err());
        run.interrupt("Stopped by user").unwrap();
        assert_eq!(
            run.steer(vec![user("restart")], Some(4)).unwrap_err(),
            "Stopped by user"
        );
    }

    #[test]
    fn rig_drives_tool_result_followup_and_final_response() {
        let mut run = run(3);
        assert!(matches!(
            run.next_step().unwrap(),
            OrbitStep::Model { turn: 1, .. }
        ));
        run.accept_model_turn(turn(vec![call("read-1", "files_read")], "Checking"))
            .unwrap();
        let OrbitStep::Tools { calls } = run.next_step().unwrap() else {
            panic!("expected tool step")
        };
        assert_eq!(calls.len(), 1);
        run.record_tool_started("read-1").unwrap();
        run.record_tool_result(result("read-1", "notes contents"))
            .unwrap();
        run.commit_tool_batch().unwrap();
        let OrbitStep::Model { messages, turn: 2 } = run.next_step().unwrap() else {
            panic!("expected followup")
        };
        assert!(
            serde_json::to_string(&messages)
                .unwrap()
                .contains("notes contents")
        );
        run.accept_model_turn(turn(vec![], "Here are your notes"))
            .unwrap();
        let OrbitStep::Done { text } = run.next_step().unwrap() else {
            panic!("expected final response")
        };
        assert_eq!(text, "Here are your notes");
        assert!(run.is_terminal());
        assert_eq!(run.usage().input_tokens, 20);
        assert_eq!(run.usage().output_tokens, 4);
    }

    #[test]
    fn unknown_tools_and_their_peers_are_settled_without_execution() {
        let mut run = run(3);
        run.next_step().unwrap();
        run.accept_model_turn(turn(
            vec![call("known", "files_read"), call("unknown", "shell_delete")],
            "",
        ))
        .unwrap();
        // Rig 0.47 settles a fully skipped batch without calling out to the
        // host and immediately requests the next model turn.
        assert!(matches!(
            run.next_step().unwrap(),
            OrbitStep::Model { turn: 2, .. }
        ));
        assert!(run.record_tool_started("unknown").is_err());
        let history = history_json(&run);
        assert!(history.contains("unknown"));
        assert!(history.contains("not advertised"));
        assert!(history.contains("known"));
        assert!(history.contains("not executed"));
    }

    #[test]
    fn malformed_arguments_are_correlated_denials() {
        let mut run = run(3);
        run.next_step().unwrap();
        let mut malformed = call("bad-arguments", "files_read");
        malformed.arguments = json!(["notes.txt"]);
        run.accept_model_turn(turn(vec![malformed], "")).unwrap();
        assert!(matches!(run.next_step().unwrap(), OrbitStep::Tools { calls } if calls.is_empty()));
        run.commit_tool_batch().unwrap();
        assert!(matches!(&run.history().unwrap().last().unwrap().content,
            MessageContent::ToolResult { tool_use_id, content, is_error: true }
            if tool_use_id == "bad-arguments" && content.contains("Tool arguments must be a JSON object")));
    }

    #[test]
    fn duplicate_or_empty_ids_are_rejected_atomically() {
        for calls in [
            vec![
                call("duplicate", "files_read"),
                call("duplicate", "files_read"),
            ],
            vec![call("", "files_read")],
        ] {
            let mut run = run(3);
            run.next_step().unwrap();
            let before = serde_json::to_value(&run).unwrap();
            assert!(run.accept_model_turn(turn(calls, "")).is_err());
            assert_eq!(serde_json::to_value(&run).unwrap(), before);
        }
    }

    #[test]
    fn interruption_preserves_receipts_and_does_not_replay_uncertain_tools() {
        let mut run = run(4);
        run.next_step().unwrap();
        run.accept_model_turn(turn(
            vec![
                call("finished", "files_read"),
                call("started", "files_read"),
                call("waiting", "files_read"),
            ],
            "",
        ))
        .unwrap();
        run.next_step().unwrap();
        run.record_tool_started("finished").unwrap();
        run.record_tool_result(result("finished", "saved receipt"))
            .unwrap();
        run.record_tool_started("started").unwrap();
        let bytes = serde_json::to_vec(&run).unwrap();
        let mut restored: RigOrbitRun = serde_json::from_slice(&bytes).unwrap();
        restored.interrupt("Solar restarted").unwrap();
        assert_eq!(restored.interruption(), Some("Solar restarted"));
        assert!(restored.next_step().is_err());
        let history = history_json(&restored);
        assert!(history.contains("saved receipt"));
        assert!(history.contains("outcome is unknown"));
        assert!(history.contains("before this action was executed"));
        let after = serde_json::to_value(&restored).unwrap();
        restored.interrupt("again").unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), after);
    }

    #[test]
    fn checkpoint_receipt_cannot_settle_a_different_rig_call() {
        let mut current = run(2);
        current.next_step().unwrap();
        current
            .accept_model_turn(turn(vec![call("read", "files_read")], ""))
            .unwrap();
        current.next_step().unwrap();
        current.record_tool_started("read").unwrap();
        current.record_tool_result(result("read", "saved")).unwrap();
        let mut stored = serde_json::to_value(current).unwrap();
        stored["effects"][0]["result"]["call_id"] = "wrong-id".into();
        let mut restored: RigOrbitRun = serde_json::from_value(stored).unwrap();
        assert!(
            restored
                .commit_tool_batch()
                .unwrap_err()
                .contains("Mismatched tool receipt")
        );
    }

    #[test]
    fn interruption_materializes_accepted_partial_text_and_unstarted_calls() {
        let mut run = run(2);
        run.next_step().unwrap();
        run.accept_model_turn(turn(vec![call("pending", "files_read")], "Partial answer"))
            .unwrap();
        run.interrupt("Output limit").unwrap();
        let history = history_json(&run);
        assert!(history.contains("Partial answer"));
        assert!(history.contains("pending"));
        assert!(history.contains("before this action was executed"));
    }

    #[test]
    fn rig_enforces_turn_budget_and_results_must_match_pending_calls() {
        let mut run = run(1);
        run.next_step().unwrap();
        run.accept_model_turn(turn(vec![call("read-1", "files_read")], ""))
            .unwrap();
        run.next_step().unwrap();
        assert!(run.record_tool_result(result("other", "wrong")).is_err());
        assert!(run.commit_tool_batch().is_err());
        run.record_tool_started("read-1").unwrap();
        run.record_tool_result(result("read-1", "contents"))
            .unwrap();
        assert!(run.record_tool_result(result("read-1", "again")).is_err());
        run.commit_tool_batch().unwrap();
        assert!(run.next_step().is_err());
        run.interrupt("Turn budget reached").unwrap();
        assert!(run.is_terminal());
        assert!(history_json(&run).contains("contents"));
    }

    #[test]
    fn unlimited_run_continues_after_tools_feedback_and_checkpoint_restore() {
        let mut run = run_with_limit(None);
        assert_eq!(
            serde_json::to_value(&run).unwrap()["rig_run"]["max_turns"],
            json!(usize::MAX)
        );
        for expected_turn in 1..=129 {
            assert!(matches!(
                run.next_step().unwrap(), OrbitStep::Model { turn, .. } if turn == expected_turn
            ));
            if expected_turn % 2 == 1 {
                let id = format!("read-{expected_turn}");
                run.accept_model_turn(turn(vec![call(&id, "files_read")], ""))
                    .unwrap();
                assert!(
                    matches!(run.next_step().unwrap(), OrbitStep::Tools { calls } if calls.len() == 1)
                );
                run.record_tool_started(&id).unwrap();
                run.record_tool_result(result(&id, "contents")).unwrap();
                run.commit_tool_batch().unwrap();
            } else {
                run.accept_model_turn(turn(vec![], "Current progress"))
                    .unwrap();
                run.continue_with_feedback("Continue".into()).unwrap();
            }
            if expected_turn == 64 {
                run = serde_json::from_slice(&serde_json::to_vec(&run).unwrap()).unwrap();
            }
        }
        let mut stopped = run.clone();
        stopped.interrupt("Cancelled by user").unwrap();
        assert_eq!(stopped.next_step().unwrap_err(), "Cancelled by user");
        assert!(matches!(
            run.next_step().unwrap(),
            OrbitStep::Model { turn: 130, .. }
        ));
        run.accept_model_turn(turn(vec![], "Finished")).unwrap();
        assert!(matches!(run.next_step().unwrap(), OrbitStep::Done { text } if text == "Finished"));
        assert_eq!(run.usage().input_tokens, 1300);
    }

    #[test]
    fn live_v1_tool_receipts_migrate_without_replaying_any_call() {
        // Serialized by Solar's actual Rig 0.41 runner after three proposals,
        // one completed receipt and a second start receipt.
        let mut recovered: RigOrbitRun =
            serde_json::from_str(include_str!("orbit_run/fixtures/v1-partial-tools.json")).unwrap();
        assert_eq!(recovered.id(), "rig-v1-run");
        assert_eq!(
            (
                recovered.turn(),
                recovered.usage().input_tokens,
                recovered.usage().output_tokens
            ),
            (1, 17, 4)
        );
        assert!(recovered.is_terminal());
        assert!(recovered.next_step().is_err());
        recovered.interrupt("Restarted").unwrap();
        let history = recovered.history().unwrap();
        let encoded = serde_json::to_string(&history).unwrap();
        for label in [
            "receipt from v1",
            "Its outcome is unknown",
            "before this action was executed",
        ] {
            assert_eq!(encoded.matches(label).count(), 1, "{encoded}");
        }
        let json = serde_json::to_value(&recovered).unwrap();
        assert_eq!(json["format_version"], 2);
        let restored: RigOrbitRun = serde_json::from_value(json).unwrap();
        assert_eq!(restored.history().unwrap(), history);
        assert!(restored.is_terminal());
    }

    #[test]
    fn accepted_v1_proposals_get_cancelled_receipts_before_migration() {
        let mut old: RigOrbitRun =
            serde_json::from_str(include_str!("orbit_run/fixtures/v1-accepted-tools.json"))
                .unwrap();
        assert!(old.is_terminal() && old.next_step().is_err());
        let archive = history_json(&old);
        assert_eq!(
            archive.matches("before this action was executed").count(),
            3
        );
        assert!(!archive.contains("Its outcome is unknown"));
    }

    #[test]
    fn zero_budget_and_finite_v1_checkpoints_keep_their_limits() {
        let mut zero = run_with_limit(Some(0));
        assert!(
            zero.next_step()
                .unwrap_err()
                .starts_with("Reached the 0-turn limit.")
        );
        assert_eq!(zero.turn(), 0);

        // Original v1 wire shape. A restored finite run must use its recorded
        // cap even if this installation now creates unlimited runs.
        let fixture = json!({
            "format_version": 1, "id": "legacy", "effects": [],
            "awaiting_model": false, "advance_pending": false, "interruption": null,
            "rig_run": {
                "max_turns": 1, "max_invalid_tool_call_retries": 0, "tool_choice": null,
                "chat_history": [], "new_messages": [
                    {"role":"user","content":[{"type":"text","text":"Read my notes"}]}
                ],
                "current_turn": 0, "completion_calls": [], "completion_call_index": 0,
                "usage": {
                    "input_tokens": 0, "output_tokens": 0, "total_tokens": 0,
                    "cached_input_tokens": 0, "cache_creation_input_tokens": 0,
                    "reasoning_tokens": 0
                },
                "invalid_tool_call_retries": 0, "state": "PreparingRequest"
            }
        });
        let mut legacy: RigOrbitRun = serde_json::from_value(fixture).unwrap();
        assert!(matches!(
            legacy.next_step().unwrap(),
            OrbitStep::Model { turn: 1, .. }
        ));
        legacy
            .accept_model_turn(turn(vec![], "In progress"))
            .unwrap();
        legacy.continue_with_feedback("Continue".into()).unwrap();
        assert_eq!(
            legacy.next_step().unwrap_err(),
            "Reached the 1-turn limit. To continue without this limit, select Unlimited in Settings → Work and connections → Model turns per run, then send a follow-up in this thread."
        );
        assert_eq!(legacy.turn(), 1);
    }

    #[test]
    fn idle_rig_047_checkpoint_continues_without_replaying_tools() {
        let mut recovered: RigOrbitRun =
            serde_json::from_str(include_str!("orbit_run/fixtures/v2-rig047-idle.json")).unwrap();
        assert_eq!(recovered.id(), "rig-047-run");
        assert!(!recovered.is_terminal());
        assert!(matches!(
            recovered.next_step().unwrap(),
            OrbitStep::Model { turn: 1, .. }
        ));
        let json = serde_json::to_value(&recovered).unwrap();
        assert_eq!(json["rig_run"]["format"], 8);
        let restored: RigOrbitRun = serde_json::from_value(json).unwrap();
        assert_eq!(restored.history().unwrap(), recovered.history().unwrap());
    }

    #[test]
    fn protocol_errors_are_not_reported_as_a_turn_limit() {
        let mut run = run(1);
        run.next_step().unwrap();
        let error = run.next_step().unwrap_err();
        assert!(error.starts_with("PromptCancelled:"));
        assert!(error.contains("model response is pending"));
    }
}
