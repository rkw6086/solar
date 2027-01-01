//! Dispatch on Solar's envelope before asking either Rig release to decode
//! its own state. Recover old effects locally; no providers or tools are run.
use super::*;
use rig_agent_041::agent::run::{AgentRun as OldRun, AgentRunStep as OldStep};
use rig_agent_047::run::AgentRun as Rig047Run;
use rig_core_041::message::UserContent;
use serde_json::Value;

#[path = "legacy_message.rs"]
mod message;

#[derive(Deserialize)]
pub(super) struct Envelope {
    format_version: u8,
    id: String,
    rig_run: Value,
    #[serde(default)]
    prior_turns: usize,
    #[serde(default)]
    prior_usage: Usage,
    #[serde(default)]
    effects: Vec<Value>,
    #[serde(default)]
    awaiting_model: bool,
    #[serde(default)]
    advance_pending: bool,
    #[serde(default)]
    interruption: Option<String>,
}

#[derive(Deserialize)]
struct OldEffect {
    call: ToolCall,
    started: bool,
    result: Option<ToolResult>,
    preresolved: Option<UserContent>,
}

impl TryFrom<Envelope> for RigOrbitRun {
    type Error = String;
    fn try_from(wire: Envelope) -> Result<Self, String> {
        match wire.format_version {
            FORMAT_VERSION if wire.rig_run.get("format").and_then(Value::as_u64) == Some(7) => {
                migrate_047(wire)
            }
            FORMAT_VERSION => Ok(Self {
                format_version: FORMAT_VERSION,
                id: wire.id,
                rig_run: serde_json::from_value(wire.rig_run).map_err(|e| e.to_string())?,
                prior_turns: wire.prior_turns,
                prior_usage: wire.prior_usage,
                awaiting_model: wire.awaiting_model,
                advance_pending: wire.advance_pending,
                interruption: wire.interruption,
                effects: wire
                    .effects
                    .into_iter()
                    .map(serde_json::from_value)
                    .collect::<Result<_, _>>()
                    .map_err(|e| e.to_string())?,
            }),
            1 => migrate(wire),
            version => Err(format!(
                "Unsupported Solar Rig run checkpoint version {version}"
            )),
        }
    }
}

fn migrate_047(wire: Envelope) -> Result<RigOrbitRun, String> {
    let max_turns = wire.rig_run["max_turns"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or("Missing Rig 0.47 run turn limit")?;
    let ready = wire.rig_run["state"]
        .as_object()
        .is_some_and(|state| state.contains_key("PreparingRequest"))
        && !wire.awaiting_model
        && !wire.advance_pending
        && wire.effects.is_empty()
        && wire.interruption.is_none();
    let run: Rig047Run = serde_json::from_value(wire.rig_run).map_err(|e| e.to_string())?;
    let history_json = serde_json::to_value(run.full_history()).map_err(|e| e.to_string())?;
    let history: Vec<Message> = serde_json::from_value(history_json).map_err(|e| e.to_string())?;
    let converted = rig_messages_to_solar(&history).map_err(|e| e.to_string())?;
    let mut messages = solar_messages_to_rig(converted).map_err(|e| e.to_string())?;
    let tail = messages.pop().ok_or("Empty Rig 0.47 run history")?;
    let remaining = max_turns.saturating_sub(run.turn());
    let prior_turns = wire.prior_turns.saturating_add(run.turn());
    let old = run.usage();
    let usage = Usage {
        input_tokens: old
            .input_tokens
            .unwrap_or(0)
            .saturating_sub(old.cached_input_tokens.unwrap_or(0))
            .saturating_sub(old.cache_creation_input_tokens.unwrap_or(0)),
        output_tokens: old.output_tokens.unwrap_or(0),
        cached_input_tokens: old.cached_input_tokens.unwrap_or(0),
        cache_creation_input_tokens: old.cache_creation_input_tokens.unwrap_or(0),
    };
    Ok(RigOrbitRun {
        format_version: FORMAT_VERSION,
        id: wire.id,
        rig_run: AgentRun::new(tail)
            .with_history(messages)
            .max_turns(remaining),
        prior_turns,
        prior_usage: combined_usage(&wire.prior_usage, usage),
        effects: Vec::new(),
        awaiting_model: false,
        advance_pending: false,
        interruption: wire
            .interruption
            .or_else(|| (!ready).then(|| "Solar restarted during this run.".into())),
    })
}

fn migrate(wire: Envelope) -> Result<RigOrbitRun, String> {
    let max_turns = wire.rig_run["max_turns"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or("Missing v1 run turn limit")?;
    let ready = wire.rig_run["state"] == "PreparingRequest"
        && !wire.awaiting_model
        && !wire.advance_pending
        && wire.effects.is_empty()
        && wire.interruption.is_none();
    let mut run: OldRun = serde_json::from_value(wire.rig_run).map_err(|e| e.to_string())?;
    let mut effects: Vec<OldEffect> = wire
        .effects
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    if wire.advance_pending && wire.interruption.is_none() {
        if !effects.is_empty() {
            return Err("Conflicting pending effects in v1 checkpoint".into());
        }
        if let OldStep::CallTools { calls } = run.next_step().map_err(|e| e.to_string())? {
            effects = calls
                .into_iter()
                .map(|pending| {
                    let call = message::rig_tool_call_to_solar(&pending.tool_call);
                    let result = (!call.arguments.is_object()).then(|| {
                        denied_result(
                            &call.id,
                            "Tool arguments must be a JSON object; no action was executed",
                        )
                    });
                    OldEffect {
                        call,
                        started: false,
                        result,
                        preresolved: pending.preresolved_result,
                    }
                })
                .collect();
        }
    }
    if !effects.is_empty() {
        let answers = effects
            .into_iter()
            .map(|effect| {
                if let Some(answer) = effect.preresolved {
                    return Ok(answer);
                }
                let result = effect
                    .result
                    .unwrap_or_else(|| stopped_effect(&effect.call.id, effect.started));
                if result.call_id != effect.call.id {
                    return Err("Mismatched v1 tool receipt".into());
                }
                message::solar_tool_result_to_rig(result).map_err(|e| e.to_string())
            })
            .collect::<Result<Vec<_>, String>>()?;
        run.tool_results(answers).map_err(|e| e.to_string())?;
    }
    let converted =
        message::rig_messages_to_solar(&run.full_history()).map_err(|e| e.to_string())?;
    let mut history = solar_messages_to_rig(converted).map_err(|e| e.to_string())?;
    let tail = history.pop().ok_or("Empty v1 run history")?;
    // An idle v1 checkpoint can continue under its original remaining budget.
    // All other phases are converted to recovered history, with no effects
    // or partially accepted provider response offered for dispatch.
    let remaining = max_turns.saturating_sub(run.turn());
    let prior_turns = wire.prior_turns.saturating_add(run.turn());
    let old = run.usage();
    let total_input = if old.total_tokens > 0 && old.total_tokens >= old.output_tokens {
        old.total_tokens - old.output_tokens
    } else {
        old.input_tokens
            .saturating_add(old.cached_input_tokens)
            .saturating_add(old.cache_creation_input_tokens)
    };
    let usage = Usage {
        input_tokens: total_input
            .saturating_sub(old.cached_input_tokens)
            .saturating_sub(old.cache_creation_input_tokens),
        output_tokens: old.output_tokens,
        cached_input_tokens: old.cached_input_tokens,
        cache_creation_input_tokens: old.cache_creation_input_tokens,
    };
    Ok(RigOrbitRun {
        format_version: FORMAT_VERSION,
        id: wire.id,
        rig_run: AgentRun::new(tail)
            .with_history(history)
            .max_turns(remaining),
        prior_turns,
        prior_usage: combined_usage(&wire.prior_usage, usage),
        effects: Vec::new(),
        awaiting_model: false,
        advance_pending: false,
        interruption: wire
            .interruption
            .or_else(|| (!ready).then(|| "Solar restarted during this run.".into())),
    })
}
