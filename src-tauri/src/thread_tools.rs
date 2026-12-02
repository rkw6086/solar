use super::RunContext;
use crate::{engine::Engine, model::Conversation};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use solar_agent_core::ToolDefinition;
use solar_tools::ToolOutput;

pub(super) fn definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "thread_list".into(),
            description: "Find conversations you participate in, newest first. Includes direct, group and routine run threads. Filter with a routine ID from routine_list. Use nextOffset for more results.".into(),
            input_schema: json!({"type":"object","properties":{
                "routineId":{"type":"string"},"offset":{"type":"integer","minimum":0}
            },"additionalProperties":false}),
        },
        ToolDefinition {
            name: "thread_read".into(),
            description: "Review saved messages in a conversation from thread_list. Returns the newest page in chronological order, with message excerpts and tool names. Pass nextBefore as before to read earlier messages. Pass messageId for the text of an individual message including recorded tool output. Continue from nextCharacterOffset for longer messages.".into(),
            input_schema: json!({"type":"object","properties":{
                "conversationId":{"type":"string"},"before":{"type":"integer","minimum":1}, "messageId":{"type":"string"}, "characterOffset":{"type":"integer","minimum":0}
            },"required":["conversationId"],"additionalProperties":false}),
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
    before: Option<i64>,
    message_id: Option<String>,
    character_offset: Option<u32>,
}

fn parse<T: DeserializeOwned>(args: &Value) -> Result<T, String> {
    serde_json::from_value(args.clone()).map_err(|e| format!("Invalid thread arguments: {e}"))
}

impl Engine {
    pub(super) fn execute_thread_tool(
        &self,
        ctx: &RunContext,
        name: &str,
        args: &Value,
    ) -> Result<ToolOutput, String> {
        let projects = self.accessible_projects(ctx)?;
        // Tool results are written into the current conversation. Its whole
        // audience must be allowed to see the thread, including delegated work.
        let visible = |c: &Conversation| {
            ctx.conversation
                .orbit_ids
                .iter()
                .chain(&ctx.ancestry)
                .all(|id| c.orbit_ids.contains(id))
                && c.project_id
                    .as_ref()
                    .is_none_or(|id| projects.iter().any(|p| p.id == *id))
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
                    b.created_at
                        .cmp(&a.created_at)
                        .then_with(|| a.id.cmp(&b.id))
                });
                let end = args.offset.saturating_add(PAGE);
                let page: Vec<_> = threads.iter().skip(args.offset).take(PAGE).map(|c| {
                    let kind = if c.is_routine() { "routine" } else if c.orbit_ids.len() > 1 { "group" } else { "direct" };
                    json!({"conversationId":c.id,"title":c.title,"kind":kind,"routineId":c.routine_id,"createdAt":c.created_at})
                }).collect();
                Ok(ToolOutput::json(
                    json!({"threads":page,"nextOffset":(end < threads.len()).then_some(end)}),
                ))
            }
            "thread_read" => {
                const PAGE: usize = 12;
                let args: ReadArgs = parse(args)?;
                if args.before.is_some_and(|n| n < 1) {
                    return Err("Invalid thread cursor".into());
                }
                let conversation = self
                    .store
                    .get::<Conversation>("conversations", &args.conversation_id)?
                    .filter(visible)
                    .ok_or("Thread not found or unavailable to this conversation")?;
                if let Some(message_id) = args.message_id {
                    if args.before.is_some() {
                        return Err("Use before only when paging through messages".into());
                    }
                    let offset = args.character_offset.unwrap_or(0);
                    let (text, length) = self
                        .store
                        .thread_message_text(&conversation.id, &message_id, offset)?
                        .ok_or("Message not found in this thread")?;
                    let end = u64::from(offset) + text.chars().count() as u64;
                    return Ok(ToolOutput::json(
                        json!({"conversationId":conversation.id,"title":conversation.title,
                        "messageId":message_id,"text":text,"nextCharacterOffset":(end < length).then_some(end)}),
                    ));
                }
                if args.character_offset.is_some() {
                    return Err("Supply messageId to continue an individual message".into());
                }
                let mut rows =
                    self.store
                        .thread_excerpts(&conversation.id, args.before, PAGE + 1)?;
                let more = rows.len() > PAGE;
                rows.truncate(PAGE);
                let before = rows.last().filter(|_| more).map(|(cursor, _)| *cursor);
                let messages: Vec<_> = rows.into_iter().rev().map(|(_, message)| message).collect();
                Ok(ToolOutput::json(
                    json!({"conversationId":conversation.id,"title":conversation.title,"messages":messages,"nextBefore":before}),
                ))
            }
            _ => Err("Unknown thread tool".into()),
        }
    }
}
