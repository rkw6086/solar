use super::{RunContext, SpriteRunLock};
use crate::{
    engine::{Engine, validate_text},
    model::{AppEvent, Conversation, Message, Task, now},
};
use serde::Deserialize;
use serde_json::{Value, json};
use solar_agent_core::ToolDefinition;
use solar_tools::ToolOutput;
use std::{sync::Arc, time::Duration};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Args {
    item_id: String,
    sprite_id: Option<String>,
    brief: Option<String>,
}

pub(super) fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "task_delegate".into(),
        description: "Work on one saved checklist item in its own thread and return its result to this conversation. Use an itemId from task_checklist. Defaults to yourself; a group teammate can be selected with spriteId. Provide a focused brief if the title needs more context. A retry returns the existing thread without starting a second job. Evaluate the result and update the parent task_checklist.".into(),
        input_schema: json!({"type":"object","properties":{
            "itemId":{"type":"string"},"spriteId":{"type":"string"},"brief":{"type":"string","maxLength":16000}
        },"required":["itemId"],"additionalProperties":false}),
    }
}

impl Engine {
    pub(super) async fn delegate_checklist_item(
        self: &Arc<Self>,
        ctx: &RunContext,
        args: &Value,
    ) -> Result<ToolOutput, String> {
        let args: Args = serde_json::from_value(args.clone())
            .map_err(|e| format!("Invalid checklist delegation: {e}"))?;
        let owner = &ctx.task.sprite_id;
        let target = args.sprite_id.as_deref().unwrap_or(owner);
        if !ctx.conversation.sprite_ids.iter().any(|id| id == target) {
            return Err("Choose yourself or a Sprite already in this conversation.".into());
        }
        if ctx.ancestry.len() >= 3
            || (target != owner && ctx.ancestry.iter().any(|id| id == target))
        {
            return Err("This delegation would create a cycle or exceed the depth limit.".into());
        }
        let scope = self.scope_orbits(ctx)?;
        let actor = self.orbit(target)?;
        if !actor.enabled
            || ctx
                .conversation
                .project_id
                .as_ref()
                .is_some_and(|p| !actor.project_ids.contains(p))
        {
            return Err(
                "Choose an enabled Sprite with access to the parent thread’s project.".into(),
            );
        }
        if let Some(brief) = &args.brief {
            validate_text(brief, "Task brief", 16_000)?;
        }
        if ctx.token.is_cancelled() {
            return Err("Cancelled".into());
        }
        let (child_id, title) = self.store.reserve_checklist_thread(
            &ctx.conversation.id,
            owner,
            &args.item_id,
            target,
        )?;
        let created_at = now();
        let mut ancestry = ctx.ancestry.clone();
        ancestry.push(target.into());
        let conversation = Conversation {
            id: child_id.clone(),
            title: title.clone(),
            sprite_ids: ctx.conversation.sprite_ids.clone(),
            lead_sprite_id: target.into(),
            project_id: ctx.conversation.project_id.clone(),
            created_at: created_at.clone(),
            main_thread: false,
            parent_conversation_id: Some(ctx.conversation.id.clone()),
            parent_item_id: Some(args.item_id),
            delegation_ancestry: ancestry.clone(),
            routine_id: None,
            routine_run: false,
        };
        let source = scope.last().ok_or("Delegating Sprite is unavailable")?;
        let mut content = format!("{} delegated this checklist item: {title}", source.name);
        if let Some(brief) = args.brief {
            content.push_str("\n\n");
            content.push_str(&brief);
        }
        let message = Message {
            id: format!("brief-{child_id}"),
            conversation_id: child_id.clone(),
            sprite_id: Some(owner.clone()),
            role: "system".into(),
            content,
            created_at: created_at.clone(),
            attachments: vec![],
            tool_activity: None,
        };
        let mut task = Task {
            id: format!("item-{child_id}"),
            conversation_id: child_id.clone(),
            sprite_id: target.into(),
            status: "queued".into(),
            summary: format!("Delegated to {}", actor.name),
            error: None,
            created_at,
            user_message_id: Some(message.id.clone()),
        };
        let token = ctx.token.child_token();
        {
            let mut active = self.active.lock().map_err(|_| "Task lock unavailable")?;
            let claimed = self
                .store
                .claim_task_thread(&conversation, &task)
                .inspect_err(|_| {
                    let _ = self
                        .store
                        .recover_unclaimed_checklist_threads(Some((owner, &child_id)));
                })?;
            if let Some(previous) = claimed {
                return Ok(ToolOutput::json(
                    json!({"conversationId":child_id,"taskId":previous.id,"status":previous.status,
                    "existing":true,"next":"Use thread_read to review the existing work. Update the checklist only after evaluating the result."}),
                ));
            }
            if token.is_cancelled() {
                drop(active);
                self.finish_task(&mut task, Err("Cancelled".into()), false, Duration::ZERO)?;
                return Err("Cancelled".into());
            }
            if let Err(error) = self.store.save_delegated_brief(&message) {
                drop(active);
                self.finish_task(&mut task, Err(error.clone()), false, Duration::ZERO)?;
                return Err(error);
            }
            active.insert(task.id.clone(), token.clone());
        }
        let _ = self.events.send(AppEvent::Message(message.clone()));
        let _ = self.events.send(AppEvent::Task(task.clone()));
        self.changed();
        // The parent's run is suspended at this tool call and retains the Sprite lock.
        // A teammate uses the ordinary nonblocking specialist lock to avoid cycles.
        let mode = if target == owner {
            SpriteRunLock::HeldByParent
        } else {
            SpriteRunLock::TrySpecialist
        };
        let task_id = task.id.clone();
        let result = self
            .clone()
            .run_agent_locked(
                RunContext {
                    task,
                    conversation,
                    origin: ctx.origin.clone(),
                    ancestry,
                    history: vec![],
                    progress: Default::default(),
                    refinement: None,
                    token,
                    user_message_id: Some(message.id),
                    model_origin: None,
                },
                mode,
            )
            .await;
        if target != owner {
            let _ = self.stop_screen_share(target).await;
        }
        let (status, result) = match result {
            Ok(text) => ("completed", text),
            Err(error) => ("blocked", error),
        };
        Ok(ToolOutput::json(
            json!({"conversationId":child_id,"taskId":task_id,"status":status,
            "result":result.chars().take(16_000).collect::<String>(),
            "next":"Evaluate the result for this item. If verified, mark it completed using task_checklist. If the work needs input, mark it blocked and explain what is needed."}),
        ))
    }

    pub(crate) fn block_interrupted_checklist_item(&self, task: &Task) -> Result<(), String> {
        if !matches!(task.status.as_str(), "cancelled" | "interrupted" | "failed")
            || task.id.strip_prefix("item-") != Some(&task.conversation_id)
        {
            return Ok(());
        }
        let Some(child) = self
            .store
            .get::<Conversation>("conversations", &task.conversation_id)?
        else {
            return Ok(());
        };
        let (Some(parent), Some(item), [.., owner, _target]) = (
            child.parent_conversation_id,
            child.parent_item_id,
            child.delegation_ancestry.as_slice(),
        ) else {
            return Ok(());
        };
        if self
            .store
            .block_checklist_thread(&parent, owner, &item, &child.id)?
        {
            self.message(&parent,Some(task.sprite_id.clone()),"system",
                format!("Checklist task “{}” {}. Open its task thread to review the work before continuing.",child.title,task.status))?;
            self.changed();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::add_assistant;

    #[test]
    fn restarting_an_unclaimed_checklist_item_restores_its_status_and_reuses_its_id() {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().into()).unwrap();
        add_assistant(&engine);
        let main = engine.open_main_thread("assistant").unwrap();
        engine
            .execute_checklist(
                &main.id,
                "assistant",
                &json!({"steps":[{"title":"Inspect chart"}]}),
            )
            .unwrap();
        let item = engine.get_thread_tasks(&main.id).unwrap().remove(0);
        let (reserved, _) = engine
            .store
            .reserve_checklist_thread(&main.id, "assistant", &item.id, "assistant")
            .unwrap();
        drop(engine);
        let engine = Engine::open(root.path().into()).unwrap();
        let recovered = engine.get_thread_tasks(&main.id).unwrap().remove(0);
        assert_eq!(recovered.status, "pending");
        assert_eq!(recovered.thread_id.as_deref(), Some(reserved.as_str()));
        assert_eq!(
            engine
                .store
                .reserve_checklist_thread(&main.id, "assistant", &item.id, "assistant")
                .unwrap()
                .0,
            reserved
        );
        assert_eq!(
            engine.get_thread_tasks(&main.id).unwrap()[0].status,
            "in_progress"
        );
        assert!(engine.bootstrap().unwrap().tasks.is_empty());
    }
}
