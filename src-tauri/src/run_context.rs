//! Rig compacts the model-facing context. Its run journal and the visible
//! conversation stay separate so a summary cannot remove chat or tool receipts.
use super::*;
use solar_providers::{ProviderProfile, RigCompactionPlan, RigContext, render_context_summary};

pub(super) const OVERFLOW_MESSAGE: &str = "The model could not fit the current request and available tools. Try a smaller attachment or a model with a larger context window. Your chat history is saved.";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ContextProgress {
    pub(super) summary: String,
    pub(super) version: String,
    folded: usize,
    // Older checkpoints kept the user prompt separately when folding its turn.
    anchor: Option<ConversationMessage>,
}

impl ContextProgress {
    pub(super) fn tail(
        &self,
        history: &[ConversationMessage],
    ) -> Result<Vec<ConversationMessage>, String> {
        let remainder = history
            .get(self.folded..)
            .ok_or("Invalid model context checkpoint")?;
        Ok(self.anchor.iter().chain(remainder).cloned().collect())
    }

    fn apply(&mut self, messages_folded: usize, summary: String) {
        self.folded += messages_folded - usize::from(self.anchor.take().is_some());
        self.summary = summary;
        self.version = id();
    }

    // Rig counts a fresh prompt in the request while protecting the whole
    // batch of new user messages and attachments from the cut.
    fn pending_prompt(&self, index: usize) -> usize {
        index.saturating_sub(self.folded) + usize::from(self.anchor.is_some())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CompactionAttempt {
    Threshold,
    Overflow { rejected_tokens: u64 },
    FitWindow,
    Skip,
}

pub(super) struct PreparedContext {
    pub(super) estimated_tokens: u64,
    pub(super) input_limit: Option<u32>,
    pub(super) compacted: bool,
    pub(super) fits: bool,
}

impl Engine {
    pub(super) async fn prepare_model_context(
        self: &Arc<Self>,
        ctx: &mut RunContext,
        runtime: &Arc<dyn AgentRuntime>,
        profile: &ProviderProfile,
        history: &[ConversationMessage],
        request: &mut TurnRequest,
        attempt: CompactionAttempt,
    ) -> Result<PreparedContext, String> {
        let mut messages = ctx.progress.tail(history)?;
        let model = request.model.as_str();
        let system = request.system_prompt.as_deref().unwrap_or_default();
        let input_limit = Some(self.resolved_context_window(profile, model).await);
        let context = RigContext::with_input_limit(
            profile,
            model,
            &ctx.progress.summary,
            &messages,
            input_limit,
        )?;
        let mut prepared = PreparedContext {
            estimated_tokens: context.estimate(system, &request.tools)?,
            input_limit: context.input_limit(),
            compacted: false,
            fits: true,
        };
        let recovery_limit = match attempt {
            CompactionAttempt::Overflow { rejected_tokens } => {
                // A rejected estimate provides an upper bound even when the
                // gateway has no model metadata or its alias overstates the limit.
                Some((rejected_tokens / 2).min(128_000))
            }
            _ => None,
        };
        let overflow = recovery_limit.is_some()
            || (attempt == CompactionAttempt::FitWindow
                && prepared
                    .input_limit
                    .is_some_and(|limit| prepared.estimated_tokens > u64::from(limit)));
        if attempt != CompactionAttempt::Skip
            && let Some(plan) = context.plan_with_recovery_limit(
                prepared.estimated_tokens,
                ctx.pending_prompt
                    .map(|index| ctx.progress.pending_prompt(index)),
                overflow,
                recovery_limit,
            )
        {
            let folded = plan.messages_folded();
            let summary = self.summarize_context(ctx, runtime, &plan).await;
            if ctx.token.is_cancelled() {
                return Err("Cancelled".into());
            }
            if let Some(summary) = summary {
                let kept = &messages[folded..];
                let next =
                    RigContext::with_input_limit(profile, model, &summary, kept, input_limit)?;
                let tokens = next.estimate(system, &request.tools)?;
                if tokens < prepared.estimated_tokens {
                    ctx.progress.apply(folded, summary);
                    messages.drain(..folded);
                    prepared.estimated_tokens = tokens;
                    prepared.compacted = true;
                    task_event(
                        &ctx.task,
                        "info",
                        "context_compacted",
                        "Rig compacted earlier messages",
                        json!({
                            "messages_folded": folded,
                            "estimated_input_tokens": tokens,
                            "model_input_limit_tokens": prepared.input_limit,
                            "after_provider_rejection": overflow,
                        }),
                    );
                }
            }
            if !prepared.compacted {
                task_event(
                    &ctx.task,
                    "warn",
                    "context_compaction_failed",
                    "Rig compaction did not produce a shorter context",
                    json!({"after_provider_rejection": overflow}),
                );
            }
        }
        prepared.fits = prepared
            .input_limit
            .is_none_or(|limit| prepared.estimated_tokens <= u64::from(limit));
        if overflow && !prepared.compacted && attempt != CompactionAttempt::FitWindow {
            return Err(OVERFLOW_MESSAGE.into());
        }
        if attempt == CompactionAttempt::FitWindow && !prepared.fits {
            return Ok(prepared);
        }

        request.messages = render_context_summary(&ctx.progress.summary)
            .map(|text| ConversationMessage {
                role: MessageRole::User,
                content: MessageContent::Text(text),
            })
            .into_iter()
            .chain(messages)
            .collect();
        Ok(prepared)
    }

    async fn summarize_context(
        self: &Arc<Self>,
        ctx: &RunContext,
        runtime: &Arc<dyn AgentRuntime>,
        plan: &RigCompactionPlan,
    ) -> Option<String> {
        let prefix = plan.turn_prefix_request().ok()?;
        let _slot = self.model_lease(&ctx.token).await.ok()?;
        self.scope_orbits(ctx).ok()?;
        let mut next = 0;
        let mut history = None;
        while let Some((end, request)) = plan.history_request(next, history.as_deref()).ok()? {
            self.scope_orbits(ctx).ok()?;
            history = Some(crate::context_summary::summarize(runtime, request, &ctx.token).await?);
            next = end;
        }
        let prefix = match prefix {
            Some(request) => {
                Some(crate::context_summary::summarize(runtime, request, &ctx.token).await?)
            }
            None => None,
        };
        plan.summary(history, prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(role: MessageRole, text: &str) -> ConversationMessage {
        ConversationMessage {
            role,
            content: MessageContent::Text(text.into()),
        }
    }

    #[test]
    fn a_fold_of_the_legacy_anchor_only_advances_over_original_messages() {
        let mut progress: ContextProgress = serde_json::from_value(json!({
            "summary": "Legacy summary",
            "version": "1",
            "folded": 1,
            "budget": 10,
            "anchor": text(MessageRole::User, "Legacy prompt"),
        }))
        .unwrap();
        let history = [
            text(MessageRole::User, "Stored prefix"),
            text(MessageRole::Assistant, "Old response"),
            text(MessageRole::User, "Current prompt"),
        ];
        assert_eq!(progress.tail(&history).unwrap().len(), 3);
        assert_eq!(progress.pending_prompt(2), 2);
        progress.apply(2, "Rig summary".into());
        assert_eq!(progress.tail(&history).unwrap(), history[2..]);
        assert_eq!(progress.pending_prompt(2), 0);
    }
}
