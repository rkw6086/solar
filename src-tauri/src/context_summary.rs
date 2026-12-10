//! Run a Rig summary request through a Solar provider without writing a chat message.
use futures::StreamExt;
use solar_agent_core::{
    AgentEvent, AgentRuntime, StopReason, TurnCommand, TurnRequest, turn_control,
};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub(crate) async fn summarize(
    runtime: &Arc<dyn AgentRuntime>,
    request: TurnRequest,
    cancel: &CancellationToken,
) -> Option<String> {
    collect_text(
        runtime,
        request,
        cancel,
        Duration::from_secs(60 * 60),
        usize::MAX,
    )
    .await
}

pub(crate) async fn collect_text(
    runtime: &Arc<dyn AgentRuntime>,
    request: TurnRequest,
    cancel: &CancellationToken,
    limit: Duration,
    byte_limit: usize,
) -> Option<String> {
    let (commands, control) = turn_control();
    let operation = async {
        let mut events = tokio::time::timeout(
            Duration::from_secs(120),
            runtime.start_turn(request, control),
        )
        .await
        .ok()?
        .ok()?;
        let mut text = String::new();
        while let Some(event) = tokio::time::timeout(Duration::from_secs(120), events.next())
            .await
            .ok()?
        {
            match event.ok()? {
                AgentEvent::TextDelta { text: delta } => {
                    if text.len().saturating_add(delta.len()) > byte_limit {
                        return None;
                    }
                    text.push_str(&delta);
                }
                AgentEvent::TurnStopped {
                    reason: StopReason::Completed,
                } => return (!text.trim().is_empty()).then(|| text.trim().to_owned()),
                AgentEvent::TurnStopped { .. }
                | AgentEvent::Tool { .. }
                | AgentEvent::ToolCallProgress { .. } => return None,
                _ => {}
            }
        }
        None
    };
    let summary = tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        result = tokio::time::timeout(limit, operation) => result.ok().flatten(),
    };
    if summary.is_none() {
        let _ = commands.try_send(TurnCommand::Cancel);
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use solar_agent_core::{
        AgentError, AgentEventStream, RuntimeCapabilities, RuntimeDescriptor, RuntimeKind,
        TurnControl,
    };

    struct RecordedProvider {
        descriptor: RuntimeDescriptor,
        events: Vec<AgentEvent>,
    }

    #[async_trait::async_trait]
    impl AgentRuntime for RecordedProvider {
        fn descriptor(&self) -> &RuntimeDescriptor {
            &self.descriptor
        }

        async fn start_turn(
            &self,
            request: TurnRequest,
            _: TurnControl,
        ) -> Result<AgentEventStream, AgentError> {
            assert!(request.tools.is_empty() && request.conversation_id.is_none());
            Ok(Box::pin(futures::stream::iter(
                self.events.clone().into_iter().map(Ok),
            )))
        }
    }

    fn fixture(events: Vec<AgentEvent>) -> Arc<dyn AgentRuntime> {
        Arc::new(RecordedProvider {
            descriptor: RuntimeDescriptor {
                id: "fixture".into(),
                display_name: "Fixture".into(),
                kind: RuntimeKind::Provider,
                capabilities: RuntimeCapabilities::provider(),
            },
            events,
        })
    }

    fn text(s: &str) -> AgentEvent {
        AgentEvent::TextDelta { text: s.into() }
    }

    fn stop(reason: StopReason) -> AgentEvent {
        AgentEvent::TurnStopped { reason }
    }

    #[tokio::test]
    async fn complete_rig_markdown_is_preserved() {
        let summary = summarize(
            &fixture(vec![
                text("## Goal\n"),
                text("Keep the disk."),
                stop(StopReason::Completed),
            ]),
            TurnRequest::new("fixture", vec![]),
            &CancellationToken::new(),
        )
        .await;
        assert_eq!(summary.as_deref(), Some("## Goal\nKeep the disk."));
    }

    #[tokio::test]
    async fn unfinished_empty_or_tool_using_summaries_are_rejected() {
        for events in [
            vec![text("unfinished")],
            vec![text("unfinished"), stop(StopReason::MaxTokens)],
            vec![text("  "), stop(StopReason::Completed)],
            vec![
                text("before tool"),
                AgentEvent::ToolCallProgress {
                    call_id: "t".into(),
                    name: None,
                    arguments_bytes: 1,
                },
                stop(StopReason::Completed),
            ],
        ] {
            assert!(
                summarize(
                    &fixture(events),
                    TurnRequest::new("fixture", vec![]),
                    &CancellationToken::new(),
                )
                .await
                .is_none()
            );
        }
    }
}
