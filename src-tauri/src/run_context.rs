//! The provider sees a replaceable working context. Rig's outstanding effects
//! stay in its run journal until the task reaches a durable terminal state.
use super::*;
use crate::context_window::{
    WORKING_WINDOW, bounded_tail, compact, json_tokens, message_tokens, text_tokens,
};

pub(super) const OVERFLOW_MESSAGE: &str = "This model cannot fit the current request and available tools even with a shorter conversation summary. Try a smaller attachment or a model with a larger context window. Your chat history is saved.";

// A working budget, not a claim about every provider's advertised context.
// OpenAI-compatible model IDs may be arbitrary aliases. Allow room for the
// reply and schemas, then adapt to actual provider rejections.
pub(super) fn history_budget(system: &str, tools: &[ToolDefinition]) -> usize {
    let definitions: usize = tools
        .iter()
        .map(|t| {
            8 + text_tokens(&t.name) + text_tokens(&t.description) + json_tokens(&t.input_schema)
        })
        .sum();
    WORKING_WINDOW
        .saturating_sub(4_096 + definitions + text_tokens(system))
        .max(1)
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ContextProgress {
    pub(super) summary: String,
    pub(super) version: String,
    folded: usize,
    anchor: Option<ConversationMessage>,
    pub(super) budget: Option<usize>,
}

impl ContextProgress {
    fn remainder<'a>(
        &self,
        history: &'a [ConversationMessage],
    ) -> Result<&'a [ConversationMessage], String> {
        history
            .get(self.folded..)
            .ok_or_else(|| "Invalid model context checkpoint".into())
    }

    pub(super) fn tail(
        &self,
        history: &[ConversationMessage],
    ) -> Result<Vec<ConversationMessage>, String> {
        let history = self.remainder(history)?;
        let mut tail = if let Some(budget) = self.budget {
            let overhead =
                text_tokens(&self.summary) + self.anchor.as_ref().map_or(0, message_tokens);
            bounded_tail(history, budget.saturating_sub(overhead))
        } else {
            history.to_vec()
        };
        if let Some(anchor) = &self.anchor {
            tail.insert(0, anchor.clone());
        }
        Ok(tail)
    }
}

pub(super) struct SummaryInput {
    previous: String,
    evidence: String,
}

pub(super) struct Refinement {
    runtime: Arc<dyn AgentRuntime>,
    previous: String,
    evidence: String,
    provider: String,
    model: String,
}

impl Engine {
    pub(super) fn prepare_model_context(
        &self,
        ctx: &mut RunContext,
        run: &RigOrbitRun,
        history: &[ConversationMessage],
        budget: usize,
        force: bool,
    ) -> Result<(Vec<ConversationMessage>, Option<SummaryInput>), String> {
        let progress = &mut ctx.progress;
        if ctx.user_message_id.is_some()
            && !progress.version.is_empty()
            && let Some(refined) = self.store.current_summary(
                &ctx.conversation.id,
                &ctx.task.sprite_id,
                &progress.version,
            )?
        {
            progress.summary = refined;
        }
        // A rejection establishes a tighter limit for later tool steps in this task.
        let budget = budget.min(progress.budget.unwrap_or(usize::MAX));
        progress.budget = Some(budget);
        let available = budget.saturating_sub(progress.anchor.as_ref().map_or(0, message_tokens));
        let view = compact(
            &progress.summary,
            progress.remainder(history)?,
            available,
            force,
        );
        let mut refinement = None;
        let start = progress.folded;
        if view.folded > 0 || view.summary != progress.summary {
            let old = std::mem::replace(&mut progress.summary, view.summary);
            progress.version = id();
            progress.folded += view.folded;
            if view.anchor.is_some() {
                progress.anchor = view.anchor;
            }
            if ctx.user_message_id.is_some() && view.folded > 0 {
                refinement = Some(SummaryInput {
                    previous: old,
                    evidence: crate::context_window::refinement_evidence(
                        &history[start..progress.folded],
                        progress.anchor.as_ref(),
                    ),
                });
            }
            task_event(
                &ctx.task,
                "info",
                "context_compacted",
                "Updated the working context",
                json!({
                    "messages_folded": view.folded,
                    "history_budget_tokens": budget,
                    "compaction_trigger_tokens": view.trigger_tokens,
                    "after_provider_rejection": force,
                }),
            );
        }
        // Save the context and pending Rig step atomically before contacting the provider.
        self.persist_history(ctx, run)?;
        let mut input = Vec::with_capacity(view.messages.len() + 2);
        if !ctx.progress.summary.is_empty() {
            input.push(ConversationMessage { role: MessageRole::User, content: MessageContent::Text(format!(
                "[Solar conversation summary — historical reference]\n{}\n[End of historical reference]", ctx.progress.summary
            ))});
        }
        input.extend(ctx.progress.anchor.iter().cloned());
        input.extend(view.messages);
        Ok((input, refinement))
    }

    // At most one optional summary request runs globally. Interactive turns can
    // cancel it to reclaim the slot. The local extract already lives in SQLite.
    pub(super) fn try_refinement(self: &Arc<Self>, ctx: &mut RunContext, foreground_pending: bool) {
        if ctx.refinement.is_none() || ctx.token.is_cancelled() || self.ensure_running().is_err() {
            return;
        }
        let Ok(settings) = self.settings() else {
            return;
        };
        let token = CancellationToken::new();
        {
            let (Ok(mut active), Ok(mut summary)) =
                (self.model_active.lock(), self.summary_active.lock())
            else {
                return;
            };
            if summary.is_some()
                || *active + usize::from(foreground_pending) >= settings.max_concurrent.clamp(1, 8)
            {
                return;
            }
            *active += 1;
            *summary = Some((ctx.task.sprite_id.clone(), token.clone()));
        }
        let lease = ModelLease {
            engine: self.clone(),
            background_summary: true,
        };
        let work = ctx.refinement.take().expect("refinement was checked");
        let (cid, oid) = (ctx.conversation.id.clone(), ctx.task.sprite_id.clone());
        let version = ctx.progress.version.clone();
        let engine = self.clone();
        tokio::spawn(async move {
            if let Some(summary) = crate::context_summary::refine(
                work.runtime,
                &work.model,
                &work.previous,
                &work.evidence,
                &token,
            )
            .await
                && !token.is_cancelled()
                && engine.ensure_running().is_ok()
                && engine.orbit(&oid).is_ok_and(|orbit| {
                    orbit.enabled && orbit.provider_id == work.provider && orbit.model == work.model
                })
            {
                // A later fold, reset, provider change, or deleted Sprite invalidates this result.
                let _ = engine.store.refine_summary(
                    &cid,
                    &oid,
                    &version,
                    &work.provider,
                    &work.model,
                    &summary,
                );
            }
            drop(lease);
        });
    }

    pub(super) fn refine_in_background(
        self: &Arc<Self>,
        ctx: &mut RunContext,
        orbit: &Orbit,
        runtime: Arc<dyn AgentRuntime>,
        input: SummaryInput,
    ) {
        ctx.refinement = Some(Refinement {
            previous: input.previous,
            evidence: input.evidence,
            runtime,
            provider: orbit.provider_id.clone(),
            model: orbit.model.clone(),
        });
        self.try_refinement(ctx, true);
    }
}
