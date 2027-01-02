use super::RunContext;
use crate::{
    engine::Engine,
    model::{Conversation, Orbit},
    store::ModelContext,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use solar_agent_core::{
    ContentPart, ConversationMessage, MessageContent, MessageRole, ToolDefinition,
};
use solar_tools::ToolOutput;
use std::collections::HashMap;

pub(super) fn definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "thread_list".into(),
            description: "Find conversations you participate in. Main threads are pinned first, followed by direct chats, teams and routine run threads, newest first. Filter with a routine ID from routine_list. Use nextOffset for more results.".into(),
            input_schema: json!({"type":"object","properties":{
                "routineId":{"type":"string"},"offset":{"type":"integer","minimum":0}
            },"additionalProperties":false}),
        },
        ToolDefinition {
            name: "thread_read".into(),
            description: "Read retained model context from a thread you participate in. Older details are available in Solar’s chat UI. The newest page is in chronological order. Private threads include a separate rolling summary when available. Use nextBefore as before for the preceding page. Use a returned message id as messageId and nextCharacterOffset for exact text chunks. If a cursor expires, request a new page.".into(),
            input_schema: json!({"type":"object","properties":{
                "conversationId":{"type":"string"},"before":{"type":"string"}, "messageId":{"type":"string"}, "characterOffset":{"type":"integer","minimum":0}
            },"required":["conversationId"],"additionalProperties":false}),
        },
        ToolDefinition {
            name: "thread_rename".into(),
            description: "Rename a secondary thread visible to the current conversation with the same participants. Use a conversationId from thread_list and a short single-line title. The pinned main thread follows the Orbit's name.".into(),
            input_schema: json!({"type":"object","properties":{
                "conversationId":{"type":"string"},"title":{"type":"string","minLength":1,"maxLength":200}
            },"required":["conversationId","title"],"additionalProperties":false}),
        },
    ]
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListArgs {
    routine_id: Option<String>,
    #[serde(default)]
    offset: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadArgs {
    conversation_id: String,
    before: Option<String>,
    message_id: Option<String>,
    character_offset: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RenameArgs {
    conversation_id: String,
    title: String,
}

fn parse<T: DeserializeOwned>(args: &Value) -> Result<T, String> {
    serde_json::from_value(args.clone()).map_err(|e| format!("Invalid thread arguments: {e}"))
}

struct ThreadItem {
    id: String,
    role: &'static str,
    text: String,
}

pub(super) fn exposed_text(text: &str) -> Option<&str> {
    // Runtime shutdown markers and document extraction envelopes are private protocol additions.
    if text.starts_with("[Solar task state]")
        || text.starts_with("[Solar conversation summary — historical reference]\n")
    {
        return None;
    }
    let text = if text.starts_with("Document attached by the user: ") {
        text.split_once("\n<attached_document>\n")
            .map_or(text, |(label, _)| label)
    } else {
        text
    };
    (!text.is_empty()).then_some(text)
}

fn thread_items(
    conversation: &Conversation,
    context: &ModelContext,
    shared: bool,
) -> Vec<ThreadItem> {
    // Only the lead's accepted checkpoints contain the conversation presented to the group.
    let mut items = Vec::new();
    let mut calls = HashMap::new();
    let mut push = |role: &'static str, text: String| {
        if text.is_empty() {
            return;
        }
        let mut hash = Sha256::new();
        hash.update(conversation.id.as_bytes());
        hash.update([0]);
        hash.update(context.summary_version.as_bytes());
        hash.update([0]);
        hash.update((items.len() as u64).to_be_bytes());
        hash.update(role.as_bytes());
        hash.update([0]);
        hash.update(text.as_bytes());
        let id = format!("{:x}", hash.finalize());
        items.push(ThreadItem { id, role, text });
    };
    for ConversationMessage { role, content } in &context.messages {
        let role = match role {
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
        };
        match content {
            MessageContent::Text(text) => {
                if let Some(text) = exposed_text(text) {
                    push(role, text.to_owned());
                }
            }
            MessageContent::ToolUse {
                tool_use_id, name, ..
            } => {
                calls.insert(tool_use_id.as_str(), name.as_str());
                push("tool", name.clone());
            }
            MessageContent::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => {
                if let Some(name) = calls.get(tool_use_id.as_str()) {
                    push(
                        "tool",
                        exposed_tool_result(name, content, *is_error, shared),
                    );
                }
            }
            MessageContent::MultiPart(parts) => {
                let tool_result_batch = role == "user"
                    && parts
                        .iter()
                        .any(|part| matches!(part, ContentPart::ToolResult { .. }));
                for part in parts {
                    match part {
                        ContentPart::Text(text) => {
                            if !tool_result_batch && let Some(text) = exposed_text(text) {
                                push(role, text.to_owned());
                            }
                        }
                        ContentPart::ToolUse {
                            tool_use_id, name, ..
                        } => {
                            calls.insert(tool_use_id.as_str(), name.as_str());
                            push("tool", name.clone());
                        }
                        ContentPart::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => {
                            if let Some(name) = calls.get(tool_use_id.as_str()) {
                                push(
                                    "tool",
                                    exposed_tool_result(name, content, *is_error, shared),
                                );
                            }
                        }
                        ContentPart::Reasoning { .. } | ContentPart::Image { .. } => {}
                    }
                }
            }
        }
    }
    items
}

fn exposed_tool_result(name: &str, content: &str, is_error: bool, shared: bool) -> String {
    let shell = if super::is_shell(name) && !is_error {
        serde_json::from_str::<Value>(content).ok()
    } else {
        None
    };
    let failed = is_error
        || shell.as_ref().is_some_and(|value| {
            value["success"].as_bool() == Some(false)
                || value["exitCode"].as_i64().is_some_and(|code| code != 0)
                || value["terminationSignal"].as_i64().is_some()
        });
    let status = if failed { "failed" } else { "completed" };
    let mut result = format!("{name}: {status}");
    // Keep only the shell streams displayed by the private chat's tool card.
    // Group reads expose tool names and outcomes. Arguments, memory, opaque MCP
    // results and approval details never become content for another participant.
    if !shared && let Some(value) = shell {
        result.push('\n');
        result.push_str(value["stdout"].as_str().unwrap_or(""));
        result.push_str(value["stderr"].as_str().unwrap_or(""));
    }
    result
}

fn read_context(
    conversation: &Conversation,
    context: &ModelContext,
    args: &ReadArgs,
) -> Result<ToolOutput, String> {
    const PAGE: usize = 12;
    const EXCERPT: usize = 2000;
    let shared = conversation
        .orbit_ids
        .iter()
        .any(|id| id != &conversation.lead_orbit_id);
    let items = thread_items(conversation, context, shared);
    if let Some(id) = &args.message_id {
        if args.before.is_some() {
            return Err("Use before only when paging through messages".into());
        }
        let item = items
            .iter()
            .find(|item| &item.id == id)
            .ok_or("Message is no longer in the retained context of this thread")?;
        let offset = args.character_offset.unwrap_or(0) as usize;
        let mut chars = item.text.chars().skip(offset);
        let text: String = chars.by_ref().take(8000).collect();
        let next = chars.next().map(|_| offset + 8000);
        return Ok(ToolOutput::json(
            json!({"conversationId":conversation.id,"title":conversation.title,
            "messageId":id,"text":text,"nextCharacterOffset":next}),
        ));
    }
    if args.character_offset.is_some() {
        return Err("Supply messageId to continue an individual message".into());
    }
    let end = match &args.before {
        Some(cursor) => items
            .iter()
            .position(|item| &item.id == cursor)
            .ok_or("Thread context has changed. Request the newest page again.")?,
        None => items.len(),
    };
    let start = end.saturating_sub(PAGE);
    let messages: Vec<Value> = items[start..end]
        .iter()
        .map(|item| {
            let mut chars = item.text.chars();
            let text: String = chars.by_ref().take(EXCERPT).collect();
            json!({"id":item.id, "role":item.role, "text":text, "truncated":chars.next().is_some()})
        })
        .collect();
    let next = if start > 0 {
        Some(&items[start].id)
    } else {
        None
    };
    let summary = (!shared && !context.summary.is_empty()).then_some(&context.summary);
    Ok(ToolOutput::json(
        json!({"conversationId":conversation.id,"title":conversation.title,
        "summary":summary,"messages":messages,"nextBefore":next,
        "history":"Open Solar’s chat UI for messages older than this retained context."}),
    ))
}

impl Engine {
    pub(super) fn execute_thread_tool(
        &self,
        ctx: &RunContext,
        name: &str,
        args: &Value,
    ) -> Result<ToolOutput, String> {
        let projects = self.accessible_projects(ctx)?;
        let members = self.store.list::<Orbit>("orbits")?;
        // Tool results are written into the current conversation. Its whole
        // audience must be allowed to see the thread, including delegated work.
        let visible = |c: &Conversation| {
            ctx.conversation
                .orbit_ids
                .iter()
                .chain(&ctx.ancestry)
                .all(|id| c.orbit_ids.contains(id))
                && c.project_id.as_ref().is_none_or(|id| {
                    projects.iter().any(|p| p.id == *id)
                        && ctx.conversation.orbit_ids.iter().all(|member_id| {
                            members
                                .iter()
                                .any(|m| &m.id == member_id && m.project_ids.contains(id))
                        })
                })
        };
        match name {
            "thread_list" => {
                const PAGE: usize = 30;
                let args: ListArgs = parse(args)?;
                let mut threads = self.store.list::<Conversation>("conversations")?;
                threads.retain(|c| {
                    visible(c)
                        && args
                            .routine_id
                            .as_ref()
                            .is_none_or(|id| c.routine_id.as_ref() == Some(id))
                });
                threads.sort_by(|a, b| {
                    b.main_thread
                        .cmp(&a.main_thread)
                        .then_with(|| b.created_at.cmp(&a.created_at))
                        .then_with(|| a.id.cmp(&b.id))
                });
                let end = args.offset.saturating_add(PAGE);
                let page: Vec<_> = threads.iter().skip(args.offset).take(PAGE).map(|c| {
                    let kind = if !c.delegation_ancestry.is_empty() { "task" } else if c.is_routine() { "routine" } else if c.is_team() { "team" } else { "direct" };
                    json!({"conversationId":c.id,"title":c.title,"mainThread":c.main_thread,"kind":kind,"routineId":c.routine_id,"createdAt":c.created_at})
                }).collect();
                Ok(ToolOutput::json(
                    json!({"threads":page,"nextOffset":(end < threads.len()).then_some(end)}),
                ))
            }
            "thread_read" => {
                let args: ReadArgs = parse(args)?;
                let conversation = self
                    .store
                    .get::<Conversation>("conversations", &args.conversation_id)?
                    .filter(visible)
                    .ok_or("Thread not found or unavailable to this conversation")?;
                let context = self
                    .store
                    .model_context(&conversation.id, &conversation.lead_orbit_id)?;
                read_context(&conversation, &context, &args)
            }
            "thread_rename" => {
                let args: RenameArgs = parse(args)?;
                self.ensure_running()?;
                let thread = self
                    .store
                    .rename_thread(&args.conversation_id, &args.title, |c| {
                        visible(c)
                            && c.orbit_ids
                                .iter()
                                .all(|id| ctx.conversation.orbit_ids.contains(id))
                    })?;
                self.changed();
                Ok(ToolOutput::json(
                    json!({"conversationId":thread.id,"title":thread.title}),
                ))
            }
            _ => Err("Unknown thread tool".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_results_follow_command_exit_status_and_group_visibility() {
        let content = json!({"exitCode": 5, "stdout":"stdout\n", "stderr":"stderr"}).to_string();
        assert_eq!(
            exposed_tool_result("shell_run", &content, false, true),
            "shell_run: failed"
        );
        assert_eq!(
            exposed_tool_result("shell_run", &content, false, false),
            "shell_run: failed\nstdout\nstderr"
        );
    }

    #[test]
    fn shared_thread_exposes_text_and_tool_names_without_private_provider_payloads() {
        let conversation = Conversation {
            latest_assistant_at: None,
            id: "group".into(),
            title: "Group".into(),
            objective: String::new(),
            orbit_ids: vec!["a".into(), "b".into()],
            lead_orbit_id: "a".into(),
            project_id: None,
            created_at: String::new(),
            routine_id: None,
            routine_run: false,
            main_thread: false,
            parent_conversation_id: None,
            parent_item_id: None,
            delegation_ancestry: Vec::new(),
            archived: false,
        };
        let parts = vec![
            ContentPart::Text("Visible answer".into()),
            ContentPart::Reasoning {text: "secret reasoning".into(), signature: Some("secret signature".into())},
            ContentPart::Image { data: vec![1,2,3], mime_type: "image/png".into() },
            ContentPart::ToolUse {tool_use_id: "c".into(), name: "browser_type".into(), input: json!({"text":"secret password"})},
            ContentPart::ToolResult {tool_use_id:"c".into(), content:"secret protocol details".into(), is_error: false},
            ContentPart::Text("Document attached by the user: README\n<attached_document>\nsecret attachment\n</attached_document>".into()),
        ];
        let saved = ModelContext {
            summary: "secret summary from lead's private memory".into(),
            messages: vec![
                ConversationMessage {
                    role: MessageRole::Assistant,
                    content: MessageContent::MultiPart(parts),
                },
                ConversationMessage {
                    role: MessageRole::User,
                    content: MessageContent::Text(
                        "[Solar task state] secret internal marker".into(),
                    ),
                },
                ConversationMessage {
                    role: MessageRole::User,
                    content: MessageContent::MultiPart(vec![
                        ContentPart::ToolResult {
                            tool_use_id: "c".into(),
                            content: "secret protocol details".into(),
                            is_error: false,
                        },
                        ContentPart::Text("Images returned by tool call secretCallId:".into()),
                    ]),
                },
            ],
            ..Default::default()
        };
        let args = ReadArgs {
            conversation_id: conversation.id.clone(),
            before: None,
            message_id: None,
            character_offset: None,
        };
        let result = read_context(&conversation, &saved, &args).unwrap().content;
        assert!(result.contains("Visible answer") && result.contains("browser_type: completed"));
        assert!(!result.contains("secret") && !result.contains("image/png"));
        assert!(serde_json::from_str::<Value>(&result).unwrap()["summary"].is_null());
    }
}
