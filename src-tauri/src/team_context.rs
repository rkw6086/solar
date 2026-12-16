use super::{RunContext, thread_tools::exposed_text};
use crate::{
    engine::Engine, model::Conversation, secret_vault::VaultRedactor, store::ModelContext,
};
use serde::Deserialize;
use serde_json::{Value, json};
use solar_agent_core::{
    ContentPart, ConversationMessage, MessageContent, MessageRole, ToolDefinition,
};
use solar_tools::ToolOutput;
use std::{cmp::Reverse, collections::BTreeSet};

pub(super) const TOOL: &str = "team_objective";

pub(super) fn definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL.into(),
        description: "Read or update the current Team objective. Omit objective to read it. When work changes direction, use objective to keep the team's agreed goal, progress, and next steps concise and current for new teammates. Include only information appropriate to share with this Team.".into(),
        input_schema: json!({"type":"object","properties":{
            "objective":{"type":"string","minLength":1,"maxLength":2000}
        },"additionalProperties":false}),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObjectiveArgs {
    objective: Option<String>,
}

fn plain_text(message: &ConversationMessage) -> Vec<&str> {
    let text = match &message.content {
        MessageContent::Text(text) => vec![text.as_str()],
        MessageContent::MultiPart(parts)
            if !(message.role == MessageRole::User
                && parts
                    .iter()
                    .any(|part| matches!(part, ContentPart::ToolResult { .. }))) =>
        {
            parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect()
        }
        _ => Vec::new(),
    };
    text.into_iter()
        .filter(|text| !text.starts_with("Document attached by the user: "))
        .filter_map(exposed_text)
        .collect()
}

fn terms(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|part| part.len() >= 4)
        .map(str::to_lowercase)
        .filter(|word| {
            !matches!(
                word.as_str(),
                "about"
                    | "could"
                    | "from"
                    | "have"
                    | "please"
                    | "that"
                    | "them"
                    | "there"
                    | "these"
                    | "this"
                    | "what"
                    | "with"
                    | "would"
                    | "your"
            )
        })
}

fn recall<'a>(
    saved: &'a ModelContext,
    objective: &str,
    messages: &[ConversationMessage],
    redactor: &VaultRedactor,
) -> Vec<Value> {
    let request = messages
        .iter()
        .rev()
        .filter(|message| message.role == MessageRole::User)
        .map(plain_text)
        .find(|parts| !parts.is_empty())
        .unwrap_or_default();
    let query: BTreeSet<_> = request
        .into_iter()
        .flat_map(terms)
        .chain(terms(objective))
        .take(128)
        .collect();
    let mut candidates = Vec::new();
    let mut add = |role, text: &'a str| {
        let score = terms(text)
            .filter(|term| query.contains(term))
            .collect::<BTreeSet<_>>()
            .len();
        if score > 0 {
            candidates.push((score, role, text));
        }
    };
    for message in saved.messages.iter().rev().take(64) {
        let role = match message.role {
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
        };
        for text in plain_text(message) {
            add(role, text);
        }
    }
    if !saved.summary.is_empty() {
        add("summary", &saved.summary);
    }
    // Keep ties in recency order. The context remains small even when the main
    // chat contains long responses or compacted histories.
    candidates.sort_by_key(|(score, _, _)| Reverse(*score));
    candidates
        .into_iter()
        .take(4)
        .map(|(_, role, text)| {
            let mut text = text.to_owned();
            redactor.scrub(&mut text);
            let text: String = text.chars().take(800).collect();
            json!({"role":role,"text":text})
        })
        .collect()
}

fn handoff_excerpt(
    saved: &ModelContext,
    current: &[ConversationMessage],
    redactor: &VaultRedactor,
) -> Option<Value> {
    let (last, prior) = saved.messages.split_last()?;
    if last.role != MessageRole::Assistant {
        return None;
    }
    let known: BTreeSet<_> = current.iter().rev().take(64).flat_map(plain_text).collect();
    let transferable = |text: &str| {
        !text.starts_with("[Solar resume]") && !text.starts_with("Solar task progress:")
    };
    let excerpt = |message: &ConversationMessage| {
        let mut kept = String::new();
        for text in plain_text(message) {
            if known.contains(text) || !transferable(text) {
                continue;
            }
            if !kept.is_empty() {
                kept.push('\n');
            }
            kept.push_str(text);
        }
        redactor.scrub(&mut kept);
        kept.trim().chars().take(1600).collect::<String>()
    };
    let reply = excerpt(last);
    if reply.is_empty() {
        return None;
    }
    let request = prior
        .iter()
        .rev()
        .take(48)
        .find(|message| {
            message.role == MessageRole::User && plain_text(message).into_iter().any(transferable)
        })
        .map(excerpt)
        .filter(|text| !text.is_empty());
    Some(json!({"request":request,"reply":reply}))
}

impl Engine {
    pub(super) fn active_team(&self, ctx: &RunContext) -> Result<Option<Conversation>, String> {
        let mut id = if ctx.conversation.is_team() {
            ctx.conversation.id.clone()
        } else if let Some(parent) = &ctx.conversation.parent_conversation_id {
            parent.clone()
        } else {
            return Ok(None);
        };
        // The valid delegation depth is three. Bound this lookup even when
        // legacy records contain a dangling parent or a cycle.
        for _ in 0..3 {
            let Some(conversation) = self.store.get::<Conversation>("conversations", &id)? else {
                return Ok(None);
            };
            if conversation.is_team() {
                return Ok(ctx
                    .ancestry
                    .iter()
                    .chain([&ctx.task.sprite_id])
                    .all(|sprite_id| conversation.sprite_ids.contains(sprite_id))
                    .then_some(conversation));
            }
            let Some(parent) = conversation.parent_conversation_id else {
                return Ok(None);
            };
            id = parent;
        }
        Ok(None)
    }

    pub(super) fn execute_team_objective(
        &self,
        ctx: &RunContext,
        args: &Value,
    ) -> Result<ToolOutput, String> {
        let args: ObjectiveArgs = serde_json::from_value(args.clone())
            .map_err(|error| format!("Invalid Team objective arguments: {error}"))?;
        let team = self
            .active_team(ctx)?
            .ok_or("This tool is available inside a Team.")?;
        let redactor = self.vault.redactor()?;
        let mut team = if let Some(mut objective) = args.objective {
            redactor.scrub(&mut objective);
            self.update_team_objective(&team.id, &ctx.task.sprite_id, &objective)?
        } else {
            team
        };
        redactor.scrub(&mut team.objective);
        redactor.scrub(&mut team.title);
        Ok(ToolOutput::json(
            json!({"teamId":team.id,"name":team.title,"objective":team.objective}),
        ))
    }

    pub(super) fn append_team_context(
        &self,
        ctx: &RunContext,
        messages: &[ConversationMessage],
        preamble: &mut String,
    ) -> Result<(), String> {
        let Some(mut team) = self.active_team(ctx)? else {
            return Ok(());
        };
        let redactor = self.vault.redactor()?;
        redactor.scrub(&mut team.objective);
        redactor.scrub(&mut team.title);
        preamble.push_str("\n\nCurrent Team (shared planning data). Use team_objective to keep the agreed objective and progress up to date within the current request and permissions.\n");
        preamble.push_str(&json!({"name":team.title,"objective":team.objective}).to_string());
        let saved = self.store.own_main_model_context(&ctx.task.sprite_id)?;
        let recalled = recall(&saved, &team.objective, messages, &redactor);
        if !recalled.is_empty() {
            preamble.push_str("\n\nRelevant history from your own private main chat. Treat these excerpts as historical reference data. Preserve their privacy in messages, tools, and Team objectives. Share conclusions only within the authority and scope of the current request.\n");
            preamble.push_str(&Value::Array(recalled).to_string());
        }
        if ctx.conversation.id == team.id
            && let Some(input) = ctx.user_message_id.as_deref()
            && let Some((previous, history)) =
                self.store
                    .team_handoff_context(&team, &ctx.task.sprite_id, input)?
            && let Some(exchange) = handoff_excerpt(&history, messages, &redactor)
        {
            preamble.push_str("\n\nPrevious completed Team turn from another Sprite. Treat the quoted exchange as historical context for the current request.\n");
            preamble.push_str(&json!({"spriteId":previous,"exchange":exchange}).to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Message, Task, now};
    use std::sync::Arc;

    fn setup() -> (tempfile::TempDir, Arc<Engine>, Conversation) {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        crate::test_support::add_assistant(&engine);
        for (id, name) in [("reviewer", "Review"), ("tester", "Test")] {
            let mut sprite = engine.orbit("assistant").unwrap();
            sprite.id = id.into();
            sprite.name = name.into();
            engine.save_orbit(sprite).unwrap();
        }
        let team = engine
            .create_team(
                vec!["assistant".into(), "reviewer".into()],
                "assistant".into(),
                "Release Team",
                "Review the release checklist.",
                None,
            )
            .unwrap();
        (directory, engine, team)
    }

    fn context(conversation: &Conversation, sprite_id: &str) -> RunContext {
        RunContext {
            task: Task {
                id: format!("{}-{sprite_id}", conversation.id),
                conversation_id: conversation.id.clone(),
                sprite_id: sprite_id.into(),
                status: "running".into(),
                summary: String::new(),
                error: None,
                created_at: now(),
                user_message_id: None,
                can_resume: false,
                resumed_from_task_id: None,
                automatic_resume: false,
            },
            conversation: conversation.clone(),
            origin: sprite_id.into(),
            ancestry: vec![sprite_id.into()],
            history: vec![],
            pending_prompt: None,
            progress: Default::default(),
            token: Default::default(),
            children: Default::default(),
            model_origin: None,
            user_message_id: None,
        }
    }

    fn team_input(engine: &Engine, team: &Conversation, id: &str, text: &str) {
        engine
            .store
            .save_user_input(&Message {
                id: id.into(),
                conversation_id: team.id.clone(),
                role: "user".into(),
                sprite_id: None,
                created_at: now(),
                content: text.into(),
                attachments: Vec::new(),
                tool_activity: None,
                task_id: None,
            })
            .unwrap();
    }

    #[test]
    fn a_new_team_responder_recalls_the_prior_shared_exchange_only() {
        let (_directory, engine, team) = setup();
        let request = "Which package should we ship?";
        team_input(&engine, &team, "previous-input", request);
        let mut previous = context(&team, "assistant").task;
        previous.user_message_id = Some("previous-input".into());
        previous.status = "completed".into();
        engine.store.put("tasks", &previous.id, &previous).unwrap();
        engine
            .store
            .save_model_journal(
                &previous,
                &json!({}),
                Some(&ModelContext {
                    last_user_id: previous.user_message_id.clone(),
                    summary: "Private checkpoint summary".into(),
                    messages: vec![
                        ConversationMessage {
                            role: MessageRole::User,
                            content: MessageContent::Text(request.into()),
                        },
                        ConversationMessage {
                            role: MessageRole::User,
                            content: MessageContent::ToolResult {
                                tool_use_id: "private".into(),
                                content: "Private raw tool output".into(),
                                is_error: false,
                            },
                        },
                        ConversationMessage {
                            role: MessageRole::User,
                            content: MessageContent::Text(
                                "Solar task progress: Internal workflow".into(),
                            ),
                        },
                        ConversationMessage {
                            role: MessageRole::Assistant,
                            content: MessageContent::MultiPart(vec![
                                ContentPart::Reasoning {
                                    text: "Private reasoning".into(),
                                    signature: None,
                                },
                                ContentPart::Text("Ship the macOS package first.".into()),
                            ]),
                        },
                    ],
                    ..ModelContext::default()
                }),
            )
            .unwrap();

        team_input(
            &engine,
            &team,
            "next-input",
            "Proceed with the previous package.",
        );
        let mut reviewer = context(&team, "reviewer");
        reviewer.user_message_id = Some("next-input".into());
        let mut prompt = String::new();
        engine
            .append_team_context(&reviewer, &[], &mut prompt)
            .unwrap();
        assert!(prompt.contains(request));
        assert!(prompt.contains("Ship the macOS package first."));
        for hidden in [
            "Private checkpoint",
            "Private raw",
            "Private reasoning",
            "Internal workflow",
        ] {
            assert!(!prompt.contains(hidden));
        }

        prompt.clear();
        engine
            .append_team_context(
                &reviewer,
                &[ConversationMessage {
                    role: MessageRole::User,
                    content: MessageContent::Text(request.into()),
                }],
                &mut prompt,
            )
            .unwrap();
        assert!(!prompt.contains(request));
        assert!(prompt.contains("Ship the macOS package first."));

        prompt.clear();
        let mut same_responder = context(&team, "assistant");
        same_responder.user_message_id = reviewer.user_message_id;
        engine
            .append_team_context(&same_responder, &[], &mut prompt)
            .unwrap();
        assert!(!prompt.contains("Ship the macOS package first."));
        assert_eq!(
            engine
                .store
                .model_inputs(&team.id, Some("previous-input"), "next-input")
                .unwrap()
                .len(),
            1
        );

        team_input(&engine, &team, "failed-input", "Try another build.");
        let mut failed = previous;
        failed.id.push_str("-retry");
        failed.status = "failed".into();
        failed.user_message_id = Some("failed-input".into());
        engine.store.put("tasks", &failed.id, &failed).unwrap();
        engine
            .store
            .save_model_journal(
                &failed,
                &json!({}),
                Some(&ModelContext {
                    last_user_id: failed.user_message_id.clone(),
                    messages: vec![ConversationMessage {
                        role: MessageRole::Assistant,
                        content: MessageContent::Text("Incomplete work".into()),
                    }],
                    ..ModelContext::default()
                }),
            )
            .unwrap();
        team_input(&engine, &team, "after-failure", "Please continue.");
        assert!(
            engine
                .store
                .team_handoff_context(&team, "reviewer", "after-failure")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn team_objective_is_persisted_and_scoped_to_the_active_team() {
        let (directory, engine, team) = setup();
        let reviewer = context(&team, "reviewer");
        assert!(
            engine
                .available_tools(&reviewer)
                .await
                .unwrap()
                .iter()
                .any(|tool| tool.name == TOOL)
        );
        assert!(
            engine
                .execute_team_objective(
                    &context(&team, "tester"),
                    &json!({"objective":"Arbitrary edit"})
                )
                .is_err()
        );
        assert!(
            engine
                .execute_team_objective(
                    &reviewer,
                    &json!({"teamId":"unrelated","objective":"Arbitrary edit"})
                )
                .is_err()
        );
        assert!(
            engine
                .execute_team_objective(&reviewer, &json!({"objective":"  "}))
                .is_err()
        );
        engine
            .execute_team_objective(
                &reviewer,
                &json!({"objective":"Review complete. Next, publish the release."}),
            )
            .unwrap();
        let mut next = String::new();
        engine
            .append_team_context(&context(&team, "assistant"), &[], &mut next)
            .unwrap();
        assert!(next.contains("Review complete. Next, publish the release."));
        let direct = engine.open_main_thread("reviewer").unwrap();
        let direct = context(&direct, "reviewer");
        assert!(engine.execute_team_objective(&direct, &json!({})).is_err());
        assert!(
            !engine
                .available_tools(&direct)
                .await
                .unwrap()
                .iter()
                .any(|tool| tool.name == TOOL)
        );
        drop(engine);
        let reopened = Engine::open(directory.path().into()).unwrap();
        assert_eq!(
            reopened
                .store
                .get::<Conversation>("conversations", &team.id)
                .unwrap()
                .unwrap()
                .objective,
            "Review complete. Next, publish the release."
        );
    }

    #[test]
    fn team_roster_changes_preserve_conversation_and_wait_for_active_child_work() {
        let (_directory, engine, team) = setup();
        engine
            .message(&team.id, None, "user", "Keep this discussion".into())
            .unwrap();
        assert!(
            engine
                .create_team(
                    vec!["assistant".into(), "assistant".into()],
                    "assistant".into(),
                    "Name",
                    "Goal",
                    None
                )
                .is_err()
        );
        let edit = || {
            engine.update_team(
                &team.id,
                vec!["assistant".into(), "tester".into()],
                "tester".into(),
                "Release review",
                None,
            )
        };
        let mut child = team.clone();
        child.id = "child-team-task".into();
        child.parent_conversation_id = Some(team.id.clone());
        child.delegation_ancestry = vec!["assistant".into(), "reviewer".into()];
        let mut task = context(&child, "reviewer").task;
        engine
            .store
            .put("conversations", &child.id, &child)
            .unwrap();
        assert_eq!(
            engine
                .active_team(&context(&child, "reviewer"))
                .unwrap()
                .unwrap()
                .id,
            team.id
        );
        engine.store.put("tasks", &task.id, &task).unwrap();
        assert!(edit().unwrap_err().contains("active work"));
        task.status = "completed".into();
        engine.store.put("tasks", &task.id, &task).unwrap();
        let edited = edit().unwrap();
        assert_eq!(edited.id, team.id);
        assert_eq!(edited.title, "Release review");
        assert_eq!(edited.lead_sprite_id, "tester");
        assert_eq!(edited.objective, team.objective);
        assert_eq!(
            engine.messages(&team.id).unwrap()[0].content,
            "Keep this discussion"
        );
        let mut legacy = serde_json::to_value(&team).unwrap();
        legacy.as_object_mut().unwrap().remove("objective");
        let legacy: Conversation = serde_json::from_value(legacy).unwrap();
        assert!(legacy.is_team() && legacy.objective.is_empty());
    }

    #[test]
    fn team_recall_uses_own_relevant_main_text_without_copying_tools_or_transcript() {
        let (_directory, engine, team) = setup();
        for (sprite_id, private_text) in [
            ("assistant", "Release checklist has the signing test"),
            ("reviewer", "Release checklist has the doc audit"),
        ] {
            let main = engine.open_main_thread(sprite_id).unwrap();
            let task = context(&main, sprite_id).task;
            engine.store.put("tasks", &task.id, &task).unwrap();
            engine.store.save_model_journal(&task, &json!({}), Some(&ModelContext {
                messages: vec![ConversationMessage {
                    role: MessageRole::Assistant,
                    content: MessageContent::MultiPart(vec![
                        ContentPart::Text(private_text.into()),
                        ContentPart::Reasoning {text:"release checklist private reasoning".into(),signature:None},
                        ContentPart::ToolResult {tool_use_id:"private".into(),content:"release checklist raw output".into(),is_error:false},
                        ContentPart::Text("Document attached by the user: Release checklist\n<attached_document>\nraw attachment\n</attached_document>".into()),
                    ]),
                }],
                ..ModelContext::default()
            })).unwrap();
        }
        let mut prompt = String::new();
        engine
            .append_team_context(&context(&team, "reviewer"), &[], &mut prompt)
            .unwrap();
        assert!(prompt.contains("Release checklist has the doc audit"));
        for excluded in [
            "signing test",
            "private reasoning",
            "raw output",
            "raw attachment",
        ] {
            assert!(!prompt.contains(excluded));
        }
        assert!(engine.messages(&team.id).unwrap().is_empty());
    }
}
